//! The Linux accessibility bridge: Viso's own AT-SPI adapter over its own
//! D-Bus client, shared by the X11 and Wayland backends, folding each
//! [`SemanticsDelta`] into a [`TreeMirror`] per window.
//!
//! One bridge thread per process follows `org.a11y.Status.IsEnabled` on the
//! session bus. When assistive technology turns on, it connects to the
//! accessibility bus (`AT_SPI_BUS_ADDRESS`, else `org.a11y.Bus.GetAddress`),
//! serves the application root and every node under
//! `/org/a11y/atspi/accessible/`, embeds the root in the registry's desktop
//! and asks each window for its tree (`AccessRequest::Activated`); when it
//! turns off, the windows are told (`Deactivated`) and the connection goes.
//!
//! Calls from assistive technology run on the connection's reader thread
//! against the mirrors; what they ask of the app (an action, the focus)
//! reaches the loop through the window's [`Waker`]. Each delta the app sends
//! is diffed against the mirror it replaces into AT-SPI events: children
//! added and removed, names, descriptions and values changed, states
//! flipped, the focus moved, live regions announced.
//!
//! Node `n` of window `w` lives at `/org/a11y/atspi/accessible/w<w>_<n>`.
//! Bounds are physical pixels in the window. Screen coordinates add the
//! window's place on screen where the backend knows it (X11 tells it);
//! Wayland does not say, and there screen and window coordinates agree.

use std::sync::{Arc, Mutex, OnceLock, Weak};

use super::{Wake, Waker};
use crate::access_mirror::TreeMirror;
use crate::accessibility::{
    AccessAction, AccessNode, AccessRequest, SemanticsDelta, SemanticsId, SemanticsLive,
    SemanticsRect, SemanticsRole,
};
use crate::control::WindowId;
use crate::dbus::{Connection, Fault, Match, Object, Value};

const PREFIX: &str = "/org/a11y/atspi/accessible";
const ROOT: &str = "/org/a11y/atspi/accessible/root";
const NULL: &str = "/org/a11y/atspi/null";
const ACCESSIBLE: &str = "org.a11y.atspi.Accessible";
const APPLICATION: &str = "org.a11y.atspi.Application";
const COMPONENT: &str = "org.a11y.atspi.Component";
const ACTION: &str = "org.a11y.atspi.Action";
const VALUE: &str = "org.a11y.atspi.Value";
const TEXT: &str = "org.a11y.atspi.Text";
const CACHE: &str = "org.a11y.atspi.Cache";
const EVENT_OBJECT: &str = "org.a11y.atspi.Event.Object";
const EVENT_WINDOW: &str = "org.a11y.atspi.Event.Window";

/// One window's side of the bridge.
pub(crate) struct LinuxAccess {
    window: WindowId,
    bridge: Arc<Bridge>,
}

impl LinuxAccess {
    pub(crate) fn attach(window: WindowId, waker: &Waker) -> Self {
        let bridge = Bridge::get();
        let active = {
            let mut state = crate::thread::lock(&bridge.state);
            state.windows.push(WindowTree {
                window,
                waker: waker.clone(),
                mirror: TreeMirror::new(),
                focused: false,
                origin: (0.0, 0.0),
            });
            state.bus.is_some()
        };
        if active {
            waker.send(Wake::Access {
                window,
                request: AccessRequest::Activated,
            });
        }
        Self { window, bridge }
    }

    /// Fold `delta` in and tell assistive technology what changed, if it
    /// listens.
    pub(crate) fn update(&mut self, delta: SemanticsDelta) {
        let mut state = crate::thread::lock(&self.bridge.state);
        let Some(bus) = state.bus.clone() else {
            return;
        };
        let Some(tree) = state.windows.iter_mut().find(|w| w.window == self.window) else {
            return;
        };
        let events = tree.apply(delta);
        let window = self.window;
        drop(state);
        let sender = bus.unique_name();
        for event in events {
            event.emit(&bus, &sender, window);
        }
    }

    /// Where the window's content sits on screen, in physical pixels, for
    /// what asks in screen coordinates.
    pub(crate) fn set_origin(&mut self, x: f32, y: f32) {
        let mut state = crate::thread::lock(&self.bridge.state);
        if let Some(tree) = state.windows.iter_mut().find(|w| w.window == self.window) {
            tree.origin = (x, y);
        }
    }

    /// Whether the window has keyboard focus: its frame is the active one.
    pub(crate) fn set_focused(&mut self, focused: bool) {
        let mut state = crate::thread::lock(&self.bridge.state);
        let bus = state.bus.clone();
        let Some(tree) = state.windows.iter_mut().find(|w| w.window == self.window) else {
            return;
        };
        if tree.focused == focused {
            return;
        }
        tree.focused = focused;
        let root = tree.mirror.root();
        let name = root
            .and_then(|r| tree.mirror.get(r))
            .and_then(|n| n.label.clone())
            .unwrap_or_default();
        drop(state);
        if let (Some(bus), Some(root)) = (bus, root) {
            let path = node_path(self.window, root);
            let member = if focused { "Activate" } else { "Deactivate" };
            let _ = bus.emit(
                &path,
                EVENT_WINDOW,
                member,
                body("", 0, 0, Value::str(name)),
            );
            let _ = bus.emit(
                &path,
                EVENT_OBJECT,
                "StateChanged",
                body("active", i32::from(focused), 0, Value::I32(0)),
            );
        }
    }
}

impl Drop for LinuxAccess {
    fn drop(&mut self) {
        let mut state = crate::thread::lock(&self.bridge.state);
        let bus = state.bus.clone();
        let root = state
            .windows
            .iter()
            .find(|w| w.window == self.window)
            .and_then(|w| w.mirror.root());
        state.windows.retain(|w| w.window != self.window);
        drop(state);
        if let (Some(bus), Some(root)) = (bus, root) {
            let child = address(&bus.unique_name(), &node_path(self.window, root));
            let _ = bus.emit(
                ROOT,
                EVENT_OBJECT,
                "ChildrenChanged",
                body("remove", -1, 0, child),
            );
        }
    }
}

/// The process's bridge: every window's mirror and the accessibility bus
/// while assistive technology listens.
struct Bridge {
    state: Mutex<State>,
}

struct State {
    windows: Vec<WindowTree>,
    /// The accessibility bus, while assistive technology listens.
    bus: Option<Connection>,
    /// The registry's desktop, the application root's parent.
    desktop: (String, String),
    /// The id the registry gave the application.
    id: i32,
}

struct WindowTree {
    window: WindowId,
    waker: Waker,
    mirror: TreeMirror,
    focused: bool,
    /// The window's content origin on screen, physical pixels.
    origin: (f32, f32),
}

impl Bridge {
    fn get() -> Arc<Bridge> {
        static BRIDGE: OnceLock<Arc<Bridge>> = OnceLock::new();
        BRIDGE
            .get_or_init(|| {
                let bridge = Arc::new(Bridge {
                    state: Mutex::new(State {
                        windows: Vec::new(),
                        bus: None,
                        desktop: (String::new(), NULL.to_owned()),
                        id: 0,
                    }),
                });
                let weak = Arc::downgrade(&bridge);
                let _ = std::thread::Builder::new()
                    .name("viso-atspi".into())
                    .stack_size(256 * 1024)
                    .spawn(move || follow(&weak));
                bridge
            })
            .clone()
    }

    /// Tells every window `request`.
    fn tell(&self, request: AccessRequest) {
        let state = crate::thread::lock(&self.state);
        for w in &state.windows {
            w.waker.send(Wake::Access {
                window: w.window,
                request,
            });
        }
    }
}

/// The bridge thread: turns on and off with `IsEnabled`.
fn follow(bridge: &Weak<Bridge>) {
    let Ok(session) = Connection::session() else {
        return;
    };
    let changes = session
        .subscribe(Match {
            path: Some("/org/a11y/bus".into()),
            interface: Some("org.freedesktop.DBus.Properties".into()),
            member: Some("PropertiesChanged".into()),
            ..Match::default()
        })
        .ok();
    let enabled = || {
        std::env::var_os("AT_SPI_BUS_ADDRESS").is_some()
            || session
                .get_property(
                    "org.a11y.Bus",
                    "/org/a11y/bus",
                    "org.a11y.Status",
                    "IsEnabled",
                )
                .ok()
                .and_then(|v| v.as_bool())
                .unwrap_or(false)
    };
    let mut on = false;
    loop {
        let now = enabled();
        if now != on {
            let Some(bridge) = bridge.upgrade() else {
                return;
            };
            if now {
                on = activate(&bridge, &session);
            } else {
                deactivate(&bridge);
                on = false;
            }
        }
        match &changes {
            Some(changes) => {
                if changes.recv().is_err() {
                    return;
                }
            }
            None => return,
        }
    }
}

fn activate(bridge: &Arc<Bridge>, session: &Connection) -> bool {
    let address = std::env::var("AT_SPI_BUS_ADDRESS")
        .ok()
        .filter(|a| !a.is_empty())
        .or_else(|| {
            session
                .call(
                    Some("org.a11y.Bus"),
                    "/org/a11y/bus",
                    Some("org.a11y.Bus"),
                    "GetAddress",
                    vec![],
                )
                .ok()?
                .first()?
                .as_str()
                .map(str::to_owned)
        });
    let Some(bus) = address.and_then(|a| Connection::open(&a).ok()) else {
        return false;
    };
    bus.serve_subtree(PREFIX, Arc::new(Tree(Arc::downgrade(bridge))));
    bus.serve("/org/a11y/atspi/cache", Arc::new(Cache));
    // The registry reads the root while it embeds it: the bus is in place
    // first, the windows' mirrors empty until they send their trees.
    {
        let mut state = crate::thread::lock(&bridge.state);
        state.bus = Some(bus.clone());
        for w in &mut state.windows {
            w.mirror = TreeMirror::new();
        }
    }
    let embedded = bus.call(
        Some("org.a11y.atspi.Registry"),
        ROOT,
        Some("org.a11y.atspi.Socket"),
        "Embed",
        vec![Value::Struct(vec![
            Value::str(bus.unique_name()),
            Value::path(ROOT),
        ])],
    );
    let desktop = embedded
        .ok()
        .and_then(|reply| {
            let [name, path] = reply.first()?.items()? else {
                return None;
            };
            Some((name.as_str()?.to_owned(), path.as_str()?.to_owned()))
        })
        .unwrap_or_else(|| ("org.a11y.atspi.Registry".to_owned(), ROOT.to_owned()));
    crate::thread::lock(&bridge.state).desktop = desktop;
    bridge.tell(AccessRequest::Activated);
    true
}

fn deactivate(bridge: &Arc<Bridge>) {
    crate::thread::lock(&bridge.state).bus = None;
    bridge.tell(AccessRequest::Deactivated);
}

/// What a node is at a path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum At {
    Root,
    Node(WindowId, SemanticsId),
}

fn node_path(window: WindowId, id: SemanticsId) -> String {
    format!("{PREFIX}/w{}_{}", window.0, id.0)
}

fn parse_path(path: &str) -> Option<At> {
    if path == ROOT {
        return Some(At::Root);
    }
    let rest = path.strip_prefix(PREFIX)?.strip_prefix("/w")?;
    let (window, id) = rest.split_once('_')?;
    Some(At::Node(
        WindowId(window.parse().ok()?),
        SemanticsId(id.parse().ok()?),
    ))
}

/// An object reference: `(so)`.
fn address(bus: &str, path: &str) -> Value {
    Value::Struct(vec![Value::str(bus), Value::path(path)])
}

/// An event body: `(siiva{sv})`.
fn body(kind: &str, detail1: i32, detail2: i32, any: Value) -> Vec<Value> {
    vec![
        Value::str(kind),
        Value::I32(detail1),
        Value::I32(detail2),
        Value::variant(any),
        Value::dict_sv([]),
    ]
}

/// AT-SPI's roles, by number.
mod role {
    pub const ALERT: u32 = 2;
    pub const CHECK_BOX: u32 = 7;
    pub const CHECK_MENU_ITEM: u32 = 8;
    pub const COLUMN_HEADER: u32 = 10;
    pub const COMBO_BOX: u32 = 11;
    pub const DIALOG: u32 = 16;
    pub const FRAME: u32 = 23;
    pub const IMAGE: u32 = 27;
    pub const LABEL: u32 = 29;
    pub const LIST: u32 = 31;
    pub const LIST_ITEM: u32 = 32;
    pub const MENU: u32 = 33;
    pub const MENU_BAR: u32 = 34;
    pub const MENU_ITEM: u32 = 35;
    pub const PAGE_TAB: u32 = 37;
    pub const PAGE_TAB_LIST: u32 = 38;
    pub const PANEL: u32 = 39;
    pub const PASSWORD_TEXT: u32 = 40;
    pub const PROGRESS_BAR: u32 = 42;
    pub const BUTTON: u32 = 43;
    pub const RADIO_BUTTON: u32 = 44;
    pub const RADIO_MENU_ITEM: u32 = 45;
    pub const SEPARATOR: u32 = 50;
    pub const SLIDER: u32 = 51;
    pub const SPIN_BUTTON: u32 = 52;
    pub const STATUS_BAR: u32 = 54;
    pub const TABLE: u32 = 55;
    pub const TABLE_CELL: u32 = 56;
    pub const TOOL_TIP: u32 = 64;
    pub const TREE: u32 = 65;
    pub const APPLICATION: u32 = 75;
    pub const ENTRY: u32 = 79;
    pub const HEADING: u32 = 83;
    pub const SECTION: u32 = 85;
    pub const LINK: u32 = 88;
    pub const TABLE_ROW: u32 = 90;
    pub const TREE_ITEM: u32 = 91;
    pub const LIST_BOX: u32 = 98;
    pub const LANDMARK: u32 = 110;
}

fn role_of(role: SemanticsRole) -> u32 {
    use SemanticsRole as R;
    match role {
        R::Window => role::FRAME,
        R::Container => role::SECTION,
        R::Group | R::Region | R::TabPanel => role::PANEL,
        R::Button => role::BUTTON,
        R::CheckBox => role::CHECK_BOX,
        R::Slider => role::SLIDER,
        R::Radio => role::RADIO_BUTTON,
        R::Label => role::LABEL,
        R::Image => role::IMAGE,
        R::TextField | R::SearchField => role::ENTRY,
        R::SecureField => role::PASSWORD_TEXT,
        R::SpinButton => role::SPIN_BUTTON,
        R::Menu => role::MENU,
        R::MenuItem => role::MENU_ITEM,
        R::MenuItemCheckBox => role::CHECK_MENU_ITEM,
        R::MenuItemRadio => role::RADIO_MENU_ITEM,
        R::MenuBar => role::MENU_BAR,
        R::Tab => role::PAGE_TAB,
        R::TabList => role::PAGE_TAB_LIST,
        R::Navigation => role::LANDMARK,
        R::Dialog => role::DIALOG,
        R::AlertDialog => role::ALERT,
        R::Status => role::STATUS_BAR,
        R::Tree => role::TREE,
        R::TreeItem => role::TREE_ITEM,
        R::Heading => role::HEADING,
        R::List => role::LIST,
        R::ListItem | R::ListOption => role::LIST_ITEM,
        R::Link => role::LINK,
        R::Separator => role::SEPARATOR,
        R::ListBox => role::LIST_BOX,
        R::ComboBox | R::EditableComboBox => role::COMBO_BOX,
        R::Tooltip => role::TOOL_TIP,
        R::Table | R::Grid => role::TABLE,
        R::Row => role::TABLE_ROW,
        R::Cell | R::GridCell => role::TABLE_CELL,
        R::ColumnHeader => role::COLUMN_HEADER,
        R::ProgressIndicator => role::PROGRESS_BAR,
    }
}

fn role_name(role: u32) -> &'static str {
    match role {
        role::CHECK_BOX => "check box",
        role::CHECK_MENU_ITEM => "check menu item",
        role::COLUMN_HEADER => "column header",
        role::COMBO_BOX => "combo box",
        role::DIALOG => "dialog",
        role::FRAME => "frame",
        role::IMAGE => "image",
        role::LABEL => "label",
        role::LIST => "list",
        role::LIST_ITEM => "list item",
        role::MENU => "menu",
        role::MENU_BAR => "menu bar",
        role::MENU_ITEM => "menu item",
        role::PAGE_TAB => "page tab",
        role::PAGE_TAB_LIST => "page tab list",
        role::PANEL => "panel",
        role::PASSWORD_TEXT => "password text",
        role::PROGRESS_BAR => "progress bar",
        role::BUTTON => "push button",
        role::RADIO_BUTTON => "radio button",
        role::RADIO_MENU_ITEM => "radio menu item",
        role::SEPARATOR => "separator",
        role::SLIDER => "slider",
        role::SPIN_BUTTON => "spin button",
        role::STATUS_BAR => "status bar",
        role::TABLE => "table",
        role::TABLE_CELL => "table cell",
        role::TOOL_TIP => "tool tip",
        role::TREE => "tree",
        role::APPLICATION => "application",
        role::ENTRY => "entry",
        role::HEADING => "heading",
        role::SECTION => "section",
        role::LINK => "link",
        role::TABLE_ROW => "table row",
        role::TREE_ITEM => "tree item",
        role::LIST_BOX => "list box",
        role::LANDMARK => "landmark",
        _ => "unknown",
    }
}

/// AT-SPI's states, by bit, and the names their change events carry.
mod state {
    pub const ACTIVE: u32 = 1;
    pub const CHECKED: u32 = 4;
    pub const COLLAPSED: u32 = 5;
    pub const EDITABLE: u32 = 7;
    pub const ENABLED: u32 = 8;
    pub const EXPANDABLE: u32 = 9;
    pub const EXPANDED: u32 = 10;
    pub const FOCUSABLE: u32 = 11;
    pub const FOCUSED: u32 = 12;
    pub const HORIZONTAL: u32 = 14;
    pub const PRESSED: u32 = 20;
    pub const SELECTABLE: u32 = 22;
    pub const SELECTED: u32 = 23;
    pub const SENSITIVE: u32 = 24;
    pub const SHOWING: u32 = 25;
    pub const SINGLE_LINE: u32 = 26;
    pub const VERTICAL: u32 = 29;
    pub const VISIBLE: u32 = 30;
    pub const INDETERMINATE: u32 = 32;
    pub const REQUIRED: u32 = 33;
    pub const INVALID_ENTRY: u32 = 36;
    pub const SELECTABLE_TEXT: u32 = 38;
    pub const CHECKABLE: u32 = 41;

    /// The states whose change is announced, with their event names.
    pub const ANNOUNCED: &[(u32, &str)] = &[
        (CHECKED, "checked"),
        (EXPANDED, "expanded"),
        (SELECTED, "selected"),
        (ENABLED, "enabled"),
        (SENSITIVE, "sensitive"),
        (PRESSED, "pressed"),
        (INDETERMINATE, "indeterminate"),
        (REQUIRED, "required"),
        (INVALID_ENTRY, "invalid-entry"),
    ];
}

fn is_text(role: SemanticsRole) -> bool {
    matches!(
        role,
        SemanticsRole::TextField
            | SemanticsRole::SecureField
            | SemanticsRole::SearchField
            | SemanticsRole::EditableComboBox
    )
}

/// The node's AT-SPI states, as a bit set.
fn states(node: &AccessNode, focus: SemanticsId, window_focused: bool, is_root: bool) -> u64 {
    let mut bits = 0u64;
    let mut set = |bit: u32| bits |= 1 << bit;
    set(state::VISIBLE);
    set(state::SHOWING);
    let s = &node.state;
    if !s.disabled {
        set(state::ENABLED);
        set(state::SENSITIVE);
    }
    if is_root && window_focused {
        set(state::ACTIVE);
    }
    if node.actions.contains(AccessAction::Focus) {
        set(state::FOCUSABLE);
    }
    if node.id == focus && window_focused {
        set(state::FOCUSED);
    }
    if is_text(node.role) {
        set(state::EDITABLE);
        set(state::SELECTABLE_TEXT);
        set(state::SINGLE_LINE);
    }
    if let Some(on) = s.toggled {
        if matches!(node.role, SemanticsRole::Button) {
            if on {
                set(state::PRESSED);
            }
        } else {
            set(state::CHECKABLE);
            if on {
                set(state::CHECKED);
            }
        }
    }
    if let Some(open) = s.expanded {
        set(state::EXPANDABLE);
        set(if open {
            state::EXPANDED
        } else {
            state::COLLAPSED
        });
    }
    if let Some(selected) = s.selected {
        if !s.disabled {
            set(state::SELECTABLE);
        }
        if selected {
            set(state::SELECTED);
        }
    }
    if s.required {
        set(state::REQUIRED);
    }
    if s.invalid {
        set(state::INVALID_ENTRY);
    }
    if node.role == SemanticsRole::ProgressIndicator && s.numeric_value.is_none() {
        set(state::INDETERMINATE);
    }
    if node.role == SemanticsRole::Slider {
        set(state::HORIZONTAL);
    }
    if matches!(node.role, SemanticsRole::Separator) {
        set(state::VERTICAL);
    }
    bits
}

/// The actions a node offers, in the order `DoAction` numbers them.
fn actions(node: &AccessNode) -> Vec<AccessAction> {
    node.actions
        .iter()
        .filter(|a| !matches!(a, AccessAction::Focus | AccessAction::ScrollIntoView))
        .collect()
}

fn action_name(action: AccessAction) -> &'static str {
    match action {
        AccessAction::Click => "click",
        AccessAction::Focus => "focus",
        AccessAction::Increment => "increment",
        AccessAction::Decrement => "decrement",
        AccessAction::Refresh => "refresh",
        AccessAction::Remove => "remove",
        AccessAction::ScrollUp => "scroll up",
        AccessAction::ScrollDown => "scroll down",
        AccessAction::ScrollLeft => "scroll left",
        AccessAction::ScrollRight => "scroll right",
        AccessAction::ScrollIntoView => "scroll into view",
    }
}

/// The text a text interface reads: the value of a field, the label of the
/// rest.
fn text_of(node: &AccessNode) -> String {
    if is_text(node.role) {
        node.value.clone().unwrap_or_default()
    } else {
        node.label.clone().unwrap_or_default()
    }
}

fn interfaces(node: &AccessNode) -> Vec<&'static str> {
    let mut out = vec![ACCESSIBLE, COMPONENT];
    if !actions(node).is_empty() {
        out.push(ACTION);
    }
    if node.state.numeric_value.is_some() {
        out.push(VALUE);
    }
    if is_text(node.role) || node.role == SemanticsRole::Label {
        out.push(TEXT);
    }
    out
}

/// An event to emit once the bridge's lock is let go.
enum Event {
    Children {
        parent: SemanticsId,
        added: bool,
        index: i32,
        child: SemanticsId,
    },
    Property {
        node: SemanticsId,
        kind: &'static str,
        value: Value,
    },
    State {
        node: SemanticsId,
        kind: &'static str,
        on: bool,
    },
    Announce {
        node: SemanticsId,
        text: String,
        assertive: bool,
    },
    /// A window's first tree: the root's child joined the application.
    Joined(SemanticsId),
}

impl Event {
    fn emit(self, bus: &Connection, sender: &str, window: WindowId) {
        let path = |id| node_path(window, id);
        let _ = match self {
            Event::Children {
                parent,
                added,
                index,
                child,
            } => bus.emit(
                &path(parent),
                EVENT_OBJECT,
                "ChildrenChanged",
                body(
                    if added { "add" } else { "remove" },
                    index,
                    0,
                    address(sender, &path(child)),
                ),
            ),
            Event::Property { node, kind, value } => bus.emit(
                &path(node),
                EVENT_OBJECT,
                "PropertyChange",
                body(kind, 0, 0, value),
            ),
            Event::State { node, kind, on } => bus.emit(
                &path(node),
                EVENT_OBJECT,
                "StateChanged",
                body(kind, i32::from(on), 0, Value::I32(0)),
            ),
            Event::Announce {
                node,
                text,
                assertive,
            } => bus.emit(
                &path(node),
                EVENT_OBJECT,
                "Announcement",
                body("", if assertive { 2 } else { 1 }, 0, Value::str(text)),
            ),
            Event::Joined(root) => bus.emit(
                ROOT,
                EVENT_OBJECT,
                "ChildrenChanged",
                body("add", -1, 0, address(sender, &path(root))),
            ),
        };
    }
}

impl WindowTree {
    /// Folds `delta` in; the events that tell what changed.
    fn apply(&mut self, delta: SemanticsDelta) -> Vec<Event> {
        let had_root = self.mirror.root();
        let old_focus = self.mirror.focus();
        let before: Vec<Option<AccessNode>> = delta
            .nodes
            .iter()
            .map(|n| self.mirror.get(n.id).cloned())
            .collect();
        let ids: Vec<SemanticsId> = delta.nodes.iter().map(|n| n.id).collect();
        let changes = self.mirror.apply(delta);
        let mut events = Vec::new();
        if had_root.is_none()
            && let Some(root) = self.mirror.root()
        {
            events.push(Event::Joined(root));
        }
        let focus = self.mirror.focus();
        for (id, old) in ids.into_iter().zip(before) {
            let (Some(new), Some(old)) = (self.mirror.get(id), old) else {
                continue;
            };
            if new.children != old.children {
                for (index, &child) in new.children.iter().enumerate() {
                    if !old.children.contains(&child) {
                        events.push(Event::Children {
                            parent: id,
                            added: true,
                            index: index as i32,
                            child,
                        });
                    }
                }
                for &child in &old.children {
                    if !new.children.contains(&child) {
                        events.push(Event::Children {
                            parent: id,
                            added: false,
                            index: -1,
                            child,
                        });
                    }
                }
            }
            if new.label != old.label {
                let text = new.label.clone().unwrap_or_default();
                if new.live != SemanticsLive::Off && !text.is_empty() {
                    events.push(Event::Announce {
                        node: id,
                        text: text.clone(),
                        assertive: new.live == SemanticsLive::Assertive,
                    });
                }
                events.push(Event::Property {
                    node: id,
                    kind: "accessible-name",
                    value: Value::str(text),
                });
            }
            if new.description != old.description {
                events.push(Event::Property {
                    node: id,
                    kind: "accessible-description",
                    value: Value::str(new.description.clone().unwrap_or_default()),
                });
            }
            if new.state.numeric_value != old.state.numeric_value
                && let Some(v) = new.state.numeric_value
            {
                events.push(Event::Property {
                    node: id,
                    kind: "accessible-value",
                    value: Value::F64(f64::from(v)),
                });
            }
            let is_root = Some(id) == self.mirror.root();
            let was = states(&old, focus, self.focused, is_root);
            let now = states(new, focus, self.focused, is_root);
            for &(bit, kind) in state::ANNOUNCED {
                let (a, b) = (was >> bit & 1 == 1, now >> bit & 1 == 1);
                if a != b {
                    events.push(Event::State {
                        node: id,
                        kind,
                        on: b,
                    });
                }
            }
        }
        if changes.focus_moved && self.focused {
            if self.mirror.get(old_focus).is_some() {
                events.push(Event::State {
                    node: old_focus,
                    kind: "focused",
                    on: false,
                });
            }
            if self.mirror.get(focus).is_some() {
                events.push(Event::State {
                    node: focus,
                    kind: "focused",
                    on: true,
                });
            }
        }
        events
    }
}

/// Every node of every window, as the accessibility bus asks for them.
struct Tree(Weak<Bridge>);

/// What a call reads under the bridge's lock.
struct View<'a> {
    state: &'a State,
    sender: String,
}

impl View<'_> {
    fn window(&self, window: WindowId) -> Option<&WindowTree> {
        self.state.windows.iter().find(|w| w.window == window)
    }

    fn node(&self, at: At) -> Option<(&WindowTree, &AccessNode)> {
        let At::Node(window, id) = at else {
            return None;
        };
        let tree = self.window(window)?;
        Some((tree, tree.mirror.get(id)?))
    }

    fn reference(&self, at: At) -> Value {
        match at {
            At::Root => address(&self.sender, ROOT),
            At::Node(w, id) => address(&self.sender, &node_path(w, id)),
        }
    }

    fn null(&self) -> Value {
        address("", NULL)
    }

    /// The application's children: each window's root.
    fn roots(&self) -> Vec<At> {
        self.state
            .windows
            .iter()
            .filter_map(|w| Some(At::Node(w.window, w.mirror.root()?)))
            .collect()
    }

    fn children(&self, at: At) -> Vec<At> {
        match at {
            At::Root => self.roots(),
            At::Node(w, _) => self
                .node(at)
                .map(|(_, n)| n.children.iter().map(|&c| At::Node(w, c)).collect())
                .unwrap_or_default(),
        }
    }

    fn parent(&self, at: At) -> Option<At> {
        let At::Node(w, id) = at else {
            return None;
        };
        let tree = self.window(w)?;
        Some(match tree.mirror.parent(id) {
            Some(parent) => At::Node(w, parent),
            None => At::Root,
        })
    }

    /// `at`'s bounds in the window, physical pixels.
    fn extents(&self, at: At) -> SemanticsRect {
        match self.node(at) {
            Some((tree, node)) => tree.mirror.placed(node.id).rect(node.bounds),
            None => SemanticsRect::default(),
        }
    }

    /// What a point or box in `coord_type` adds to one in the window: the
    /// window's place for screen coordinates (0), nothing for window ones.
    fn offset(&self, at: At, coord_type: u32) -> (f32, f32) {
        match (coord_type, at) {
            (0, At::Node(window, _)) => self.window(window).map_or((0.0, 0.0), |w| w.origin),
            _ => (0.0, 0.0),
        }
    }

    /// `at`'s bounds in `coord_type`.
    fn extents_in(&self, at: At, coord_type: u32) -> SemanticsRect {
        let mut r = self.extents(at);
        let (dx, dy) = self.offset(at, coord_type);
        r.x += dx;
        r.y += dy;
        r
    }

    fn deepest_at(&self, at: At, x: f32, y: f32) -> Option<At> {
        let inside =
            |r: SemanticsRect| x >= r.x && y >= r.y && x < r.x + r.width && y < r.y + r.height;
        let mut found = None;
        for child in self.children(at).into_iter().rev() {
            if inside(self.extents(child)) {
                found = Some(self.deepest_at(child, x, y).unwrap_or(child));
                break;
            }
        }
        found
    }
}

impl Tree {
    fn with<T>(&self, f: impl FnOnce(&View<'_>) -> T) -> Option<T> {
        let bridge = self.0.upgrade()?;
        let state = crate::thread::lock(&bridge.state);
        let sender = state.bus.as_ref()?.unique_name();
        Some(f(&View {
            state: &state,
            sender,
        }))
    }

    fn ask(&self, window: WindowId, request: AccessRequest) -> bool {
        self.with(|v| {
            v.window(window)
                .map(|w| w.waker.send(Wake::Access { window, request }))
        })
        .flatten()
        .unwrap_or(false)
    }
}

/// The coordinate type argument at `i`: 0 screen, 1 window, 2 parent.
fn coord(args: &[Value], i: usize) -> u32 {
    args.get(i).and_then(Value::as_u32).unwrap_or(1)
}

fn point(args: &[Value]) -> (f32, f32) {
    let n = |i: usize| args.get(i).and_then(Value::as_i32).unwrap_or(0) as f32;
    (n(0), n(1))
}

/// The cache a client may prefetch the tree from: empty, so it asks node
/// by node, as the tree changes under it between frames.
struct Cache;

impl Object for Cache {
    fn introspection(&self, _path: &str) -> Option<String> {
        Some(format!("<interface name=\"{CACHE}\"/>\n"))
    }

    fn call(
        &self,
        _path: &str,
        interface: &str,
        member: &str,
        _args: &[Value],
    ) -> Result<Vec<Value>, Fault> {
        match (interface, member) {
            (CACHE, "GetItems") => Ok(vec![Value::Array(
                "((so)(so)(so)iiassusau)".into(),
                Vec::new(),
            )]),
            _ => Err(Fault::unknown_method(format!("{interface}.{member}"))),
        }
    }

    fn property(&self, _path: &str, _interface: &str, _name: &str) -> Option<Value> {
        None
    }

    fn properties(&self, _path: &str, _interface: &str) -> Vec<(String, Value)> {
        Vec::new()
    }
}

impl Object for Tree {
    fn introspection(&self, path: &str) -> Option<String> {
        let at = parse_path(path)?;
        let names: Vec<&str> = match at {
            At::Root => vec![ACCESSIBLE, APPLICATION],
            node => self.with(|v| v.node(node).map(|(_, n)| interfaces(n)))??,
        };
        Some(
            names
                .iter()
                .map(|name| format!("<interface name=\"{name}\"/>\n"))
                .collect(),
        )
    }

    fn call(
        &self,
        path: &str,
        interface: &str,
        member: &str,
        args: &[Value],
    ) -> Result<Vec<Value>, Fault> {
        let at =
            parse_path(path).ok_or_else(|| Fault::invalid_args(format!("no object {path}")))?;
        // Requests that reach the app run outside the lock.
        if let At::Node(window, id) = at {
            let request = match (interface, member) {
                (COMPONENT, "GrabFocus") => Some(AccessAction::Focus),
                (COMPONENT, "ScrollTo") => Some(AccessAction::ScrollIntoView),
                (ACTION, "DoAction") => {
                    let index = args.first().and_then(Value::as_i32).unwrap_or(-1);
                    let action = self
                        .with(|v| {
                            let (_, node) = v.node(at)?;
                            actions(node).get(usize::try_from(index).ok()?).copied()
                        })
                        .flatten();
                    match action {
                        Some(a) => Some(a),
                        None => return Ok(vec![Value::Bool(false)]),
                    }
                }
                _ => None,
            };
            if let Some(action) = request {
                let sent = self.ask(window, AccessRequest::Action { target: id, action });
                return Ok(vec![Value::Bool(sent)]);
            }
        }
        self.with(|v| answer(v, at, interface, member, args))
            .unwrap_or_else(|| Err(Fault::invalid_args("assistive technology is off")))
    }

    fn property(&self, path: &str, interface: &str, name: &str) -> Option<Value> {
        let at = parse_path(path)?;
        self.with(|v| property(v, at, interface, name)).flatten()
    }

    fn properties(&self, path: &str, interface: &str) -> Vec<(String, Value)> {
        let names: &[&str] = match interface {
            ACCESSIBLE => &[
                "Name",
                "Description",
                "Parent",
                "ChildCount",
                "Locale",
                "AccessibleId",
                "HelpText",
            ],
            APPLICATION => &["ToolkitName", "Version", "AtspiVersion", "Id"],
            ACTION => &["NActions"],
            VALUE => &[
                "MinimumValue",
                "MaximumValue",
                "MinimumIncrement",
                "CurrentValue",
                "Text",
            ],
            TEXT => &["CharacterCount", "CaretOffset"],
            _ => &[],
        };
        names
            .iter()
            .filter_map(|&n| Some((n.to_owned(), self.property(path, interface, n)?)))
            .collect()
    }

    fn set_property(&self, path: &str, interface: &str, name: &str, value: &Value) -> bool {
        if parse_path(path) != Some(At::Root) || interface != APPLICATION || name != "Id" {
            return false;
        }
        let Some(bridge) = self.0.upgrade() else {
            return false;
        };
        crate::thread::lock(&bridge.state).id = value.as_i32().unwrap_or(0);
        true
    }
}

fn property(v: &View<'_>, at: At, interface: &str, name: &str) -> Option<Value> {
    if at == At::Root {
        return Some(match (interface, name) {
            (ACCESSIBLE, "Name") => Value::str(app_name()),
            (ACCESSIBLE, "Description" | "Locale" | "AccessibleId" | "HelpText") => Value::str(""),
            (ACCESSIBLE, "Parent") => {
                let (bus, path) = &v.state.desktop;
                address(bus, path)
            }
            (ACCESSIBLE, "ChildCount") => Value::I32(v.roots().len() as i32),
            (APPLICATION, "ToolkitName") => Value::str("Viso"),
            (APPLICATION, "Version") => Value::str(env!("CARGO_PKG_VERSION")),
            (APPLICATION, "AtspiVersion") => Value::str("2.1"),
            (APPLICATION, "Id") => Value::I32(v.state.id),
            _ => return None,
        });
    }
    let (_, node) = v.node(at)?;
    let s = &node.state;
    Some(match (interface, name) {
        (ACCESSIBLE, "Name") => Value::str(node.label.clone().unwrap_or_default()),
        (ACCESSIBLE, "Description") => Value::str(node.description.clone().unwrap_or_default()),
        (ACCESSIBLE, "Parent") => v.reference(v.parent(at)?),
        (ACCESSIBLE, "ChildCount") => Value::I32(node.children.len() as i32),
        (ACCESSIBLE, "Locale" | "HelpText") => Value::str(""),
        (ACCESSIBLE, "AccessibleId") => Value::str(node.id.0.to_string()),
        (ACTION, "NActions") => Value::I32(actions(node).len() as i32),
        (VALUE, "CurrentValue") => Value::F64(f64::from(s.numeric_value?)),
        (VALUE, "MinimumValue") => Value::F64(f64::from(s.numeric_range.map_or(0.0, |r| r.0))),
        (VALUE, "MaximumValue") => Value::F64(f64::from(s.numeric_range.map_or(0.0, |r| r.1))),
        (VALUE, "MinimumIncrement") => Value::F64(0.0),
        (VALUE, "Text") => Value::str(node.value.clone().unwrap_or_default()),
        (TEXT, "CharacterCount") => Value::I32(text_of(node).chars().count() as i32),
        (TEXT, "CaretOffset") => Value::I32(-1),
        _ => return None,
    })
}

/// The executable's name, as the application root names the app.
fn app_name() -> String {
    std::env::current_exe()
        .ok()
        .and_then(|p| Some(p.file_name()?.to_string_lossy().into_owned()))
        .unwrap_or_else(|| "viso".into())
}

fn answer(
    v: &View<'_>,
    at: At,
    interface: &str,
    member: &str,
    args: &[Value],
) -> Result<Vec<Value>, Fault> {
    let index = || args.first().and_then(Value::as_i32).unwrap_or(-1);
    let node = v.node(at);
    let missing = || Fault::invalid_args("the node is gone");
    Ok(match (interface, member) {
        (ACCESSIBLE, "GetChildAtIndex") => {
            let child = usize::try_from(index())
                .ok()
                .and_then(|i| v.children(at).get(i).copied());
            vec![child.map_or_else(|| v.null(), |c| v.reference(c))]
        }
        (ACCESSIBLE, "GetChildren") => vec![Value::Array(
            "(so)".into(),
            v.children(at).into_iter().map(|c| v.reference(c)).collect(),
        )],
        (ACCESSIBLE, "GetIndexInParent") => {
            let index = v
                .parent(at)
                .and_then(|p| v.children(p).iter().position(|&c| c == at))
                .map_or(-1, |i| i as i32);
            vec![Value::I32(index)]
        }
        (ACCESSIBLE, "GetRelationSet") => {
            let mut relations = Vec::new();
            if let (Some((_, n)), At::Node(w, _)) = (node, at) {
                // LABELLED_BY is 2, ERROR_MESSAGE 21.
                for (kind, target) in [(2u32, n.labelled_by), (21, n.error_message)] {
                    if let Some(target) = target {
                        relations.push(Value::Struct(vec![
                            Value::U32(kind),
                            Value::Array("(so)".into(), vec![v.reference(At::Node(w, target))]),
                        ]));
                    }
                }
            }
            vec![Value::Array("(ua(so))".into(), relations)]
        }
        (ACCESSIBLE, "GetRole") => vec![Value::U32(match node {
            Some((_, n)) => role_of(n.role),
            None => role::APPLICATION,
        })],
        (ACCESSIBLE, "GetRoleName" | "GetLocalizedRoleName") => {
            let role = node.map_or(role::APPLICATION, |(_, n)| role_of(n.role));
            vec![Value::str(role_name(role))]
        }
        (ACCESSIBLE, "GetState") => {
            let bits = match node {
                Some((tree, n)) => {
                    let is_root = tree.mirror.root() == Some(n.id);
                    states(n, tree.mirror.focus(), tree.focused, is_root)
                }
                None => 0,
            };
            vec![Value::Array(
                "u".into(),
                vec![Value::U32(bits as u32), Value::U32((bits >> 32) as u32)],
            )]
        }
        (ACCESSIBLE, "GetAttributes") => {
            let mut attrs = Vec::new();
            if let Some((_, n)) = node {
                if let Some(level) = n.level {
                    attrs.push((Value::str("level"), Value::str(level.to_string())));
                }
                if let Some((at, of)) = n.state.position {
                    attrs.push((Value::str("posinset"), Value::str(at.to_string())));
                    attrs.push((Value::str("setsize"), Value::str(of.to_string())));
                }
                if let Some(key) = n.access_key {
                    attrs.push((Value::str("keyshortcuts"), Value::str(format!("Alt+{key}"))));
                }
            }
            vec![Value::Dict("s".into(), "s".into(), attrs)]
        }
        (ACCESSIBLE, "GetApplication") => vec![v.reference(At::Root)],
        (ACCESSIBLE, "GetInterfaces") => {
            let names = match node {
                Some((_, n)) => interfaces(n),
                None => vec![ACCESSIBLE, APPLICATION],
            };
            vec![Value::strs(names)]
        }
        (COMPONENT, "GetExtents") => {
            let r = v.extents_in(at, coord(args, 0));
            vec![Value::Struct(vec![
                Value::I32(r.x as i32),
                Value::I32(r.y as i32),
                Value::I32(r.width as i32),
                Value::I32(r.height as i32),
            ])]
        }
        (COMPONENT, "GetPosition") => {
            let r = v.extents_in(at, coord(args, 0));
            vec![Value::I32(r.x as i32), Value::I32(r.y as i32)]
        }
        (COMPONENT, "GetSize") => {
            let r = v.extents(at);
            vec![Value::I32(r.width as i32), Value::I32(r.height as i32)]
        }
        (COMPONENT, "Contains") => {
            let (x, y) = point(args);
            let r = v.extents_in(at, coord(args, 2));
            vec![Value::Bool(
                x >= r.x && y >= r.y && x < r.x + r.width && y < r.y + r.height,
            )]
        }
        (COMPONENT, "GetAccessibleAtPoint") => {
            let (x, y) = point(args);
            let (dx, dy) = v.offset(at, coord(args, 2));
            let (x, y) = (x - dx, y - dy);
            vec![
                v.deepest_at(at, x, y)
                    .map_or_else(|| v.null(), |c| v.reference(c)),
            ]
        }
        // WINDOW is 7, WIDGET 3.
        (COMPONENT, "GetLayer") => vec![Value::U32(match node {
            Some((tree, n)) if tree.mirror.root() == Some(n.id) => 7,
            _ => 3,
        })],
        (COMPONENT, "GetMDIZOrder") => vec![Value::I16(-1)],
        (COMPONENT, "GetAlpha") => vec![Value::F64(1.0)],
        (COMPONENT, "ScrollToPoint" | "SetExtents" | "SetPosition" | "SetSize") => {
            vec![Value::Bool(false)]
        }
        (ACTION, "GetName" | "GetLocalizedName" | "GetDescription") => {
            let (_, n) = node.ok_or_else(missing)?;
            let name = usize::try_from(index())
                .ok()
                .and_then(|i| actions(n).get(i).copied())
                .map_or("", action_name);
            vec![Value::str(name)]
        }
        (ACTION, "GetKeyBinding") => vec![Value::str("")],
        (ACTION, "GetActions") => {
            let (_, n) = node.ok_or_else(missing)?;
            vec![Value::Array(
                "(sss)".into(),
                actions(n)
                    .into_iter()
                    .map(|a| {
                        Value::Struct(vec![
                            Value::str(action_name(a)),
                            Value::str(action_name(a)),
                            Value::str(""),
                        ])
                    })
                    .collect(),
            )]
        }
        (TEXT, "GetText") => {
            let (_, n) = node.ok_or_else(missing)?;
            let text = text_of(n);
            let start = args.first().and_then(Value::as_i32).unwrap_or(0).max(0) as usize;
            let end = args.get(1).and_then(Value::as_i32).unwrap_or(-1);
            let chars: Vec<char> = text.chars().collect();
            let end = if end < 0 {
                chars.len()
            } else {
                (end as usize).min(chars.len())
            };
            vec![Value::str(
                chars[start.min(end)..end].iter().collect::<String>(),
            )]
        }
        (TEXT, "GetCharacterAtOffset") => {
            let (_, n) = node.ok_or_else(missing)?;
            let c = usize::try_from(index())
                .ok()
                .and_then(|i| text_of(n).chars().nth(i));
            vec![Value::I32(c.map_or(0, |c| c as i32))]
        }
        (TEXT, "GetStringAtOffset") => {
            // The whole text, whatever the granularity: lines, words and
            // sentences are not laid out on this side.
            let (_, n) = node.ok_or_else(missing)?;
            let text = text_of(n);
            let len = text.chars().count() as i32;
            vec![Value::str(text), Value::I32(0), Value::I32(len)]
        }
        (TEXT, "GetNSelections") => vec![Value::I32(0)],
        (TEXT, "GetSelection") => vec![Value::I32(0), Value::I32(0)],
        (TEXT, "GetAttributeRun") => {
            let (_, n) = node.ok_or_else(missing)?;
            let len = text_of(n).chars().count() as i32;
            vec![
                Value::Dict("s".into(), "s".into(), Vec::new()),
                Value::I32(0),
                Value::I32(len),
            ]
        }
        (TEXT, "GetAttributes") => {
            let (_, n) = node.ok_or_else(missing)?;
            let len = text_of(n).chars().count() as i32;
            vec![
                Value::Dict("s".into(), "s".into(), Vec::new()),
                Value::I32(0),
                Value::I32(len),
            ]
        }
        (TEXT, "GetDefaultAttributes" | "GetDefaultAttributeSet") => {
            vec![Value::Dict("s".into(), "s".into(), Vec::new())]
        }
        (TEXT, "GetOffsetAtPoint") => vec![Value::I32(-1)],
        (TEXT, "GetCharacterExtents" | "GetRangeExtents") => {
            vec![Value::I32(0), Value::I32(0), Value::I32(0), Value::I32(0)]
        }
        (VALUE, "SetCurrentValue") => vec![],
        _ => return Err(Fault::unknown_method(format!("{interface}.{member}"))),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::accessibility::{AccessActions, SemanticsState};

    fn node(id: u64, role: SemanticsRole, label: &str, children: &[u64]) -> AccessNode {
        AccessNode {
            id: SemanticsId(id),
            role,
            label: Some(label.into()),
            children: children.iter().map(|&c| SemanticsId(c)).collect(),
            ..AccessNode::default()
        }
    }

    fn tree() -> WindowTree {
        let (waker, _) = super::super::wake_channel().unwrap();
        WindowTree {
            window: WindowId(1),
            waker,
            mirror: TreeMirror::new(),
            focused: true,
            origin: (0.0, 0.0),
        }
    }

    #[test]
    fn a_path_names_its_window_and_node() {
        let path = node_path(WindowId(3), SemanticsId(17));
        assert_eq!(path, "/org/a11y/atspi/accessible/w3_17");
        assert_eq!(
            parse_path(&path),
            Some(At::Node(WindowId(3), SemanticsId(17)))
        );
        assert_eq!(parse_path(ROOT), Some(At::Root));
        assert_eq!(parse_path("/org/a11y/atspi/accessible/x"), None);
    }

    #[test]
    fn a_delta_becomes_the_events_that_describe_it() {
        let mut t = tree();
        let first = t.apply(SemanticsDelta {
            root: Some(SemanticsId(1)),
            nodes: vec![
                node(1, SemanticsRole::Window, "App", &[2]),
                node(2, SemanticsRole::Button, "Save", &[]),
            ],
            focus: SemanticsId(2),
        });
        // The first tree joins, and its focus is announced as a screen
        // reader's first read.
        assert!(matches!(
            first[..],
            [
                Event::Joined(SemanticsId(1)),
                Event::State {
                    node: SemanticsId(2),
                    kind: "focused",
                    on: true
                }
            ]
        ));

        let mut check = node(3, SemanticsRole::CheckBox, "Wrap", &[]);
        check.state.toggled = Some(true);
        let events = t.apply(SemanticsDelta {
            root: None,
            nodes: vec![
                node(1, SemanticsRole::Window, "App", &[2, 3]),
                node(2, SemanticsRole::Button, "Saved", &[]),
                check,
            ],
            focus: SemanticsId(3),
        });
        let kinds: Vec<String> = events
            .iter()
            .map(|e| match e {
                Event::Children { added, child, .. } => format!("child {added} {}", child.0),
                Event::Property { node, kind, .. } => format!("{kind} {}", node.0),
                Event::State { node, kind, on } => format!("{kind} {on} {}", node.0),
                Event::Announce { text, .. } => format!("announce {text}"),
                Event::Joined(_) => "joined".into(),
            })
            .collect();
        assert_eq!(
            kinds,
            [
                "child true 3",
                "accessible-name 2",
                "focused false 2",
                "focused true 3"
            ]
        );
    }

    #[test]
    fn states_follow_the_node() {
        let mut n = node(5, SemanticsRole::CheckBox, "Wrap", &[]);
        n.state = SemanticsState {
            toggled: Some(true),
            disabled: true,
            ..SemanticsState::default()
        };
        n.actions = AccessActions::NONE
            .with(AccessAction::Focus)
            .with(AccessAction::Click);
        let bits = states(&n, SemanticsId(5), true, false);
        let has = |bit: u32| bits >> bit & 1 == 1;
        assert!(has(state::CHECKED) && has(state::CHECKABLE) && has(state::FOCUSED));
        assert!(has(state::FOCUSABLE) && !has(state::ENABLED) && !has(state::SENSITIVE));
        assert_eq!(actions(&n), [AccessAction::Click]);
        assert_eq!(interfaces(&n), [ACCESSIBLE, COMPONENT, ACTION]);
        assert_eq!(role_of(n.role), role::CHECK_BOX);
    }

    /// What libatspi, the library screen readers read through, finds of
    /// the app: under `dbus-run-session`, with `at-spi-bus-launcher`
    /// running and `org.a11y.Status.IsEnabled` set.
    #[test]
    #[ignore = "needs the accessibility bus (dbus-run-session, at-spi-bus-launcher, IsEnabled)"]
    fn a_screen_reader_reads_the_tree_through_the_registry() {
        use std::time::Duration;
        let (waker, wakes) = super::super::wake_channel().unwrap();
        let mut access = LinuxAccess::attach(WindowId(1), &waker);
        loop {
            match wakes.rx.recv_timeout(Duration::from_secs(10)) {
                Ok(Wake::Access {
                    request: AccessRequest::Activated,
                    ..
                }) => break,
                Ok(_) => {}
                Err(_) => panic!("the bridge did not come up on the accessibility bus"),
            }
        }
        access.update(SemanticsDelta {
            root: Some(SemanticsId(1)),
            nodes: vec![
                node(1, SemanticsRole::Window, "Notes", &[2, 3]),
                node(2, SemanticsRole::Button, "Save", &[]),
                node(3, SemanticsRole::CheckBox, "Wrap", &[]),
            ],
            focus: SemanticsId(2),
        });
        access.set_focused(true);
        const READER: &str = r#"
import sys, gi
gi.require_version("Atspi", "2.0")
from gi.repository import Atspi
desktop = Atspi.get_desktop(0)
def walk(node, depth):
    print("  " * depth + node.get_role_name() + " " + (node.get_name() or ""))
    for i in range(node.get_child_count()):
        walk(node.get_child_at_index(i), depth + 1)
for i in range(desktop.get_child_count()):
    app = desktop.get_child_at_index(i)
    if app is not None and app.get_name() == sys.argv[1]:
        walk(app, 0)
"#;
        let out = std::process::Command::new("python3")
            .args(["-c", READER, &app_name()])
            .output()
            .expect("python3 with libatspi");
        let text = String::from_utf8_lossy(&out.stdout);
        let said = String::from_utf8_lossy(&out.stderr);
        assert!(!said.contains("WARNING"), "libatspi warned: {said}");
        for line in [
            "application ",
            "frame Notes",
            "button Save",
            "check box Wrap",
        ] {
            assert!(text.contains(line), "`{line}` in:\n{text}\n{said}");
        }
    }
}
