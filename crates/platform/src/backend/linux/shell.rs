//! The app in the Linux desktop shell, over the session bus: the tray icon,
//! an `org.kde.StatusNotifierItem` with its menu served as
//! `com.canonical.dbusmenu`; and the badge on its launcher, the count a
//! `com.canonical.Unity.LauncherEntry` reports to docks.
//!
//! A background thread owns the bus connection, started by the first tray
//! or badge the app shows, so the UI thread never waits on the bus: each
//! change is a message to that thread, and each click or pick comes back as
//! a wake of the event loop. The item registers with the
//! `StatusNotifierWatcher`, and again whenever a watcher appears (the panel
//! restarted, or started after the app). Where no desktop component hosts
//! items or reads launcher counts, nothing shows.

use std::sync::{Arc, Mutex, mpsc};

use super::translate::{TrayMenu, TrayNode, TrayNodeKind, launcher_uri, tray_pixmaps};
use super::{Wake, Waker};
use crate::dbus::{Connection, Fault, Match, Object, Value};
use crate::shell::{AppBadge, Tray, TrayEvent};

const ITEM_PATH: &str = "/StatusNotifierItem";
const ITEM_INTERFACE: &str = "org.kde.StatusNotifierItem";
const MENU_PATH: &str = "/MenuBar";
const MENU_INTERFACE: &str = "com.canonical.dbusmenu";
const WATCHER: &str = "org.kde.StatusNotifierWatcher";
const WATCHER_PATH: &str = "/StatusNotifierWatcher";
const LAUNCHER_PATH: &str = "/com/canonical/unity/launcherentry/viso";
const LAUNCHER_INTERFACE: &str = "com.canonical.Unity.LauncherEntry";

/// The app's side of the bus thread.
pub(crate) struct Shell {
    waker: Waker,
    /// The bus thread's inbox, once a tray or badge started it.
    tx: Option<mpsc::Sender<Ask>>,
    /// Whether a tray is shown, so removing none sends nothing.
    shown: bool,
    /// The launcher count shown.
    count: Option<u32>,
}

/// Work for the bus thread.
enum Ask {
    /// Show this tray, or remove the one shown.
    Tray(Option<Tray>),
    /// Show this count on the launcher, or none.
    Count(Option<u32>),
    /// A watcher appeared: register the item with it.
    Register,
}

impl Shell {
    pub(crate) fn new(waker: Waker) -> Shell {
        Shell {
            waker,
            tx: None,
            shown: false,
            count: None,
        }
    }

    pub(crate) fn set_tray(&mut self, tray: Option<&Tray>) {
        if tray.is_none() && !self.shown {
            return;
        }
        self.shown = tray.is_some();
        self.send(Ask::Tray(tray.cloned()));
    }

    /// Docks show counts alone: a label that holds no number shows none.
    pub(crate) fn set_badge(&mut self, badge: Option<&AppBadge>) {
        let count = badge.and_then(AppBadge::count);
        if count == self.count {
            return;
        }
        self.count = count;
        self.send(Ask::Count(count));
    }

    fn send(&mut self, ask: Ask) {
        let tx = self.tx.get_or_insert_with(|| {
            let (tx, rx) = mpsc::channel();
            let waker = self.waker.clone();
            let again = tx.clone();
            let _ = std::thread::Builder::new()
                .name("viso-shell".into())
                .spawn(move || serve(&rx, &again, &waker));
            tx
        });
        let _ = tx.send(ask);
    }
}

/// The bus thread: connects, then applies each ask until the app goes.
fn serve(rx: &mpsc::Receiver<Ask>, again: &mpsc::Sender<Ask>, waker: &Waker) {
    let Ok(conn) = Connection::session() else {
        return;
    };
    let name = format!("{ITEM_INTERFACE}-{}-1", std::process::id());
    let mut served: Option<(Arc<Item>, Arc<DbusMenu>)> = None;
    let mut watching = false;
    let mut launcher: Option<Arc<LauncherEntry>> = None;
    while let Ok(ask) = rx.recv() {
        match ask {
            Ask::Tray(Some(tray)) => match &served {
                Some((item, menu)) => update(&conn, item, menu, &tray),
                None => {
                    if let Some(objects) = show(&conn, &name, &tray, waker) {
                        served = Some(objects);
                        if !watching {
                            follow_watcher(&conn, again.clone());
                            watching = true;
                        }
                        register(&conn, &name);
                    }
                }
            },
            Ask::Tray(None) => {
                if served.take().is_some() {
                    let _ = conn.release_name(&name);
                    conn.unserve(ITEM_PATH);
                    conn.unserve(MENU_PATH);
                }
            }
            Ask::Count(count) => {
                let entry = launcher.get_or_insert_with(|| {
                    let entry = Arc::new(LauncherEntry {
                        uri: app_uri(),
                        count: Mutex::new(count),
                    });
                    conn.serve(LAUNCHER_PATH, entry.clone());
                    entry
                });
                *crate::thread::lock(&entry.count) = count;
                let body = vec![Value::str(entry.uri.clone()), launcher_props(count)];
                let _ = conn.emit(LAUNCHER_PATH, LAUNCHER_INTERFACE, "Update", body);
            }
            Ask::Register => {
                if served.is_some() {
                    register(&conn, &name);
                }
            }
        }
    }
}

/// Serves `tray` and takes the item's name; `None` when the bus refused.
fn show(
    conn: &Connection,
    name: &str,
    tray: &Tray,
    waker: &Waker,
) -> Option<(Arc<Item>, Arc<DbusMenu>)> {
    let item = Arc::new(Item {
        look: Mutex::new(Look::of(tray)),
        waker: waker.clone(),
    });
    let menu = Arc::new(DbusMenu {
        state: Mutex::new((TrayMenu::build(&tray.menu), 1)),
        waker: waker.clone(),
    });
    conn.serve(ITEM_PATH, item.clone());
    conn.serve(MENU_PATH, menu.clone());
    if conn.request_name(name).unwrap_or(false) {
        Some((item, menu))
    } else {
        conn.unserve(ITEM_PATH);
        conn.unserve(MENU_PATH);
        None
    }
}

/// Shows `tray` in place of the item's look, telling hosts what changed.
fn update(conn: &Connection, item: &Item, menu: &DbusMenu, tray: &Tray) {
    let look = Look::of(tray);
    let old = std::mem::replace(&mut *crate::thread::lock(&item.look), look.clone());
    // A changed `ItemIsMenu` has no signal of its own; hosts read every
    // property again on a new icon.
    if old.pixmaps != look.pixmaps || old.item_is_menu != look.item_is_menu {
        let _ = conn.emit(ITEM_PATH, ITEM_INTERFACE, "NewIcon", vec![]);
    }
    if old.tooltip != look.tooltip {
        let _ = conn.emit(ITEM_PATH, ITEM_INTERFACE, "NewToolTip", vec![]);
        let _ = conn.emit(ITEM_PATH, ITEM_INTERFACE, "NewTitle", vec![]);
    }
    let laid = TrayMenu::build(&tray.menu);
    let revision = {
        let mut state = crate::thread::lock(&menu.state);
        if state.0 == laid {
            return;
        }
        state.0 = laid;
        state.1 = state.1.wrapping_add(1);
        state.1
    };
    let _ = conn.emit(
        MENU_PATH,
        MENU_INTERFACE,
        "LayoutUpdated",
        vec![Value::U32(revision), Value::I32(0)],
    );
}

/// Tells the watcher, if one runs, the item is on the bus.
fn register(conn: &Connection, name: &str) {
    let _ = conn.call(
        Some(WATCHER),
        WATCHER_PATH,
        Some(WATCHER),
        "RegisterStatusNotifierItem",
        vec![Value::str(name)],
    );
}

/// Asks for a registration each time a watcher takes its name.
fn follow_watcher(conn: &Connection, again: mpsc::Sender<Ask>) {
    let Ok(changes) = conn.subscribe(Match {
        sender: Some("org.freedesktop.DBus".into()),
        interface: Some("org.freedesktop.DBus".into()),
        member: Some("NameOwnerChanged".into()),
        arg0: Some(WATCHER.into()),
        ..Match::default()
    }) else {
        return;
    };
    let _ = std::thread::Builder::new()
        .name("viso-tray-watch".into())
        .spawn(move || {
            for message in changes {
                let owner = message
                    .body
                    .get(2)
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                if !owner.is_empty() && again.send(Ask::Register).is_err() {
                    return;
                }
            }
        });
}

/// An icon at one size: `(width, height, ARGB32 in network byte order)`.
type Pixmap = (i32, i32, Vec<u8>);

fn pixmaps(pixmaps: &[Pixmap]) -> Value {
    Value::Array(
        "(iiay)".into(),
        pixmaps
            .iter()
            .map(|(w, h, bytes)| {
                Value::Struct(vec![
                    Value::I32(*w),
                    Value::I32(*h),
                    Value::Array("y".into(), bytes.iter().map(|&b| Value::Byte(b)).collect()),
                ])
            })
            .collect(),
    )
}

/// What the item shows, as its properties carry it.
#[derive(Clone, PartialEq)]
struct Look {
    pixmaps: Vec<Pixmap>,
    tooltip: String,
    item_is_menu: bool,
}

impl Look {
    fn of(tray: &Tray) -> Look {
        Look {
            pixmaps: tray_pixmaps(&tray.icon),
            tooltip: tray.tooltip.clone(),
            item_is_menu: tray.menu_on_click && !tray.menu.is_empty(),
        }
    }
}

/// The `org.kde.StatusNotifierItem` object.
struct Item {
    look: Mutex<Look>,
    waker: Waker,
}

const ITEM_PROPERTIES: &[&str] = &[
    "Category",
    "Id",
    "Title",
    "Status",
    "WindowId",
    "IconName",
    "IconThemePath",
    "IconPixmap",
    "OverlayIconName",
    "OverlayIconPixmap",
    "AttentionIconName",
    "AttentionIconPixmap",
    "AttentionMovieName",
    "ToolTip",
    "ItemIsMenu",
    "Menu",
];

impl Object for Item {
    fn introspection(&self, _path: &str) -> Option<String> {
        Some(concat!(
            "<interface name=\"org.kde.StatusNotifierItem\">",
            "<method name=\"Activate\"><arg type=\"i\" direction=\"in\"/><arg type=\"i\" direction=\"in\"/></method>",
            "<method name=\"SecondaryActivate\"><arg type=\"i\" direction=\"in\"/><arg type=\"i\" direction=\"in\"/></method>",
            "<method name=\"ContextMenu\"><arg type=\"i\" direction=\"in\"/><arg type=\"i\" direction=\"in\"/></method>",
            "<method name=\"Scroll\"><arg type=\"i\" direction=\"in\"/><arg type=\"s\" direction=\"in\"/></method>",
            "<property name=\"Category\" type=\"s\" access=\"read\"/>",
            "<property name=\"Id\" type=\"s\" access=\"read\"/>",
            "<property name=\"Title\" type=\"s\" access=\"read\"/>",
            "<property name=\"Status\" type=\"s\" access=\"read\"/>",
            "<property name=\"WindowId\" type=\"i\" access=\"read\"/>",
            "<property name=\"IconName\" type=\"s\" access=\"read\"/>",
            "<property name=\"IconThemePath\" type=\"s\" access=\"read\"/>",
            "<property name=\"IconPixmap\" type=\"a(iiay)\" access=\"read\"/>",
            "<property name=\"OverlayIconName\" type=\"s\" access=\"read\"/>",
            "<property name=\"OverlayIconPixmap\" type=\"a(iiay)\" access=\"read\"/>",
            "<property name=\"AttentionIconName\" type=\"s\" access=\"read\"/>",
            "<property name=\"AttentionIconPixmap\" type=\"a(iiay)\" access=\"read\"/>",
            "<property name=\"AttentionMovieName\" type=\"s\" access=\"read\"/>",
            "<property name=\"ToolTip\" type=\"(sa(iiay)ss)\" access=\"read\"/>",
            "<property name=\"ItemIsMenu\" type=\"b\" access=\"read\"/>",
            "<property name=\"Menu\" type=\"o\" access=\"read\"/>",
            "<signal name=\"NewTitle\"/><signal name=\"NewIcon\"/><signal name=\"NewToolTip\"/>",
            "<signal name=\"NewStatus\"><arg type=\"s\"/></signal>",
            "</interface>\n"
        ).to_owned())
    }

    fn call(
        &self,
        _path: &str,
        interface: &str,
        member: &str,
        _args: &[Value],
    ) -> Result<Vec<Value>, Fault> {
        if interface != ITEM_INTERFACE && !interface.is_empty() {
            return Err(Fault::unknown_method(format!("no interface {interface}")));
        }
        match member {
            // A primary click on the item, which hosts send only when it is
            // not a menu.
            "Activate" => {
                if !crate::thread::lock(&self.look).item_is_menu {
                    self.waker.send(Wake::Tray(TrayEvent::Click));
                }
            }
            // The host shows the menu itself, from the `Menu` property.
            "SecondaryActivate" | "ContextMenu" | "Scroll" => {}
            _ => return Err(Fault::unknown_method(member.to_owned())),
        }
        Ok(vec![])
    }

    fn property(&self, _path: &str, interface: &str, name: &str) -> Option<Value> {
        if interface != ITEM_INTERFACE {
            return None;
        }
        let look = crate::thread::lock(&self.look);
        let none = || pixmaps(&[]);
        Some(match name {
            "Category" => Value::str("ApplicationStatus"),
            "Id" => Value::str(app_id()),
            "Title" => Value::str(if look.tooltip.is_empty() {
                app_id()
            } else {
                look.tooltip.clone()
            }),
            "Status" => Value::str("Active"),
            "WindowId" => Value::I32(0),
            "IconName" | "IconThemePath" | "OverlayIconName" | "AttentionIconName"
            | "AttentionMovieName" => Value::str(""),
            "IconPixmap" => pixmaps(&look.pixmaps),
            "OverlayIconPixmap" | "AttentionIconPixmap" => none(),
            "ToolTip" => Value::Struct(vec![
                Value::str(""),
                none(),
                Value::str(look.tooltip.clone()),
                Value::str(""),
            ]),
            "ItemIsMenu" => Value::Bool(look.item_is_menu),
            "Menu" => Value::path(MENU_PATH),
            _ => return None,
        })
    }

    fn properties(&self, path: &str, interface: &str) -> Vec<(String, Value)> {
        ITEM_PROPERTIES
            .iter()
            .filter_map(|&n| Some((n.to_owned(), self.property(path, interface, n)?)))
            .collect()
    }
}

/// The name hosts show for the app when the tray has no tooltip: the
/// Flatpak id, or the executable's name.
fn app_id() -> String {
    std::env::var("FLATPAK_ID")
        .ok()
        .filter(|id| !id.is_empty())
        .or_else(|| {
            std::env::current_exe()
                .ok()?
                .file_stem()?
                .to_str()
                .map(str::to_owned)
        })
        .unwrap_or_else(|| "viso".into())
}

/// The `com.canonical.dbusmenu` object: the menu and its revision.
struct DbusMenu {
    state: Mutex<(TrayMenu, u32)>,
    waker: Waker,
}

/// The names asked for, from an `as` argument.
fn names(arg: Option<&Value>) -> Vec<String> {
    arg.and_then(Value::items)
        .unwrap_or_default()
        .iter()
        .filter_map(|v| v.as_str().map(str::to_owned))
        .collect()
}

impl DbusMenu {
    fn props(node: &TrayNode, names: &[String]) -> Vec<(String, Value)> {
        let mut props = Vec::new();
        let mut put = |name: &str, value: Value| {
            if names.is_empty() || names.iter().any(|n| n == name) {
                props.push((name.to_owned(), value));
            }
        };
        match node.kind {
            TrayNodeKind::Root => put("children-display", Value::str("submenu")),
            TrayNodeKind::Separator => put("type", Value::str("separator")),
            TrayNodeKind::Item | TrayNodeKind::Submenu => {
                put("label", Value::str(node.label.clone()));
                if !node.enabled {
                    put("enabled", Value::Bool(false));
                }
                if node.kind == TrayNodeKind::Submenu {
                    put("children-display", Value::str("submenu"));
                }
            }
        }
        props
    }

    /// An entry laid out with its children: `(ia{sv}av)`.
    fn layout(menu: &TrayMenu, id: i32, depth: i32, names: &[String]) -> Option<Value> {
        let node = menu.node(id)?;
        let children = if depth == 0 {
            Vec::new()
        } else {
            node.children
                .iter()
                .filter_map(|&child| Self::layout(menu, child, depth - 1, names))
                .map(Value::variant)
                .collect()
        };
        Some(Value::Struct(vec![
            Value::I32(id),
            Value::dict_sv(Self::props(node, names)),
            Value::Array("v".into(), children),
        ]))
    }

    fn clicked(&self, menu: &TrayMenu, id: i32, event: &str) {
        if event == "clicked"
            && let Some(action) = menu.action(id)
        {
            self.waker.send(Wake::Menu(action));
        }
    }
}

impl Object for DbusMenu {
    fn introspection(&self, _path: &str) -> Option<String> {
        Some(concat!(
            "<interface name=\"com.canonical.dbusmenu\">",
            "<method name=\"GetLayout\"><arg type=\"i\" direction=\"in\"/><arg type=\"i\" direction=\"in\"/><arg type=\"as\" direction=\"in\"/><arg name=\"revision\" type=\"u\" direction=\"out\"/><arg name=\"layout\" type=\"(ia{sv}av)\" direction=\"out\"/></method>",
            "<method name=\"GetGroupProperties\"><arg type=\"ai\" direction=\"in\"/><arg type=\"as\" direction=\"in\"/><arg type=\"a(ia{sv})\" direction=\"out\"/></method>",
            "<method name=\"GetProperty\"><arg type=\"i\" direction=\"in\"/><arg type=\"s\" direction=\"in\"/><arg type=\"v\" direction=\"out\"/></method>",
            "<method name=\"Event\"><arg type=\"i\" direction=\"in\"/><arg type=\"s\" direction=\"in\"/><arg type=\"v\" direction=\"in\"/><arg type=\"u\" direction=\"in\"/></method>",
            "<method name=\"EventGroup\"><arg type=\"a(isvu)\" direction=\"in\"/><arg type=\"ai\" direction=\"out\"/></method>",
            "<method name=\"AboutToShow\"><arg type=\"i\" direction=\"in\"/><arg type=\"b\" direction=\"out\"/></method>",
            "<method name=\"AboutToShowGroup\"><arg type=\"ai\" direction=\"in\"/><arg name=\"updates_needed\" type=\"ai\" direction=\"out\"/><arg name=\"id_errors\" type=\"ai\" direction=\"out\"/></method>",
            "<property name=\"Version\" type=\"u\" access=\"read\"/>",
            "<property name=\"TextDirection\" type=\"s\" access=\"read\"/>",
            "<property name=\"Status\" type=\"s\" access=\"read\"/>",
            "<property name=\"IconThemePath\" type=\"as\" access=\"read\"/>",
            "<signal name=\"ItemsPropertiesUpdated\"><arg type=\"a(ia{sv})\"/><arg type=\"a(ias)\"/></signal>",
            "<signal name=\"LayoutUpdated\"><arg type=\"u\"/><arg type=\"i\"/></signal>",
            "<signal name=\"ItemActivationRequested\"><arg type=\"i\"/><arg type=\"u\"/></signal>",
            "</interface>\n"
        ).to_owned())
    }

    fn call(
        &self,
        _path: &str,
        interface: &str,
        member: &str,
        args: &[Value],
    ) -> Result<Vec<Value>, Fault> {
        if interface != MENU_INTERFACE && !interface.is_empty() {
            return Err(Fault::unknown_method(format!("no interface {interface}")));
        }
        let state = crate::thread::lock(&self.state);
        let (menu, revision) = (&state.0, state.1);
        let int = |i: usize| args.get(i).and_then(Value::as_i32);
        let ids = |i: usize| -> Vec<i32> {
            args.get(i)
                .and_then(Value::items)
                .unwrap_or_default()
                .iter()
                .filter_map(Value::as_i32)
                .collect()
        };
        match member {
            "GetLayout" => {
                let parent = int(0).unwrap_or(0);
                let layout = Self::layout(menu, parent, int(1).unwrap_or(-1), &names(args.get(2)))
                    .ok_or_else(|| Fault::invalid_args(format!("no entry {parent}")))?;
                Ok(vec![Value::U32(revision), layout])
            }
            "GetGroupProperties" => {
                let wanted = names(args.get(1));
                let entries = ids(0)
                    .into_iter()
                    .filter_map(|id| {
                        let props = Self::props(menu.node(id)?, &wanted);
                        Some(Value::Struct(vec![Value::I32(id), Value::dict_sv(props)]))
                    })
                    .collect();
                Ok(vec![Value::Array("(ia{sv})".into(), entries)])
            }
            "GetProperty" => {
                let id = int(0).unwrap_or(-1);
                let name = args
                    .get(1)
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned();
                menu.node(id)
                    .and_then(|node| {
                        Self::props(node, std::slice::from_ref(&name))
                            .into_iter()
                            .next()
                    })
                    .map(|(_, value)| vec![Value::variant(value)])
                    .ok_or_else(|| Fault::invalid_args(format!("no `{name}` on {id}")))
            }
            "Event" => {
                let event = args.get(1).and_then(Value::as_str).unwrap_or_default();
                self.clicked(menu, int(0).unwrap_or(-1), event);
                Ok(vec![])
            }
            "EventGroup" => {
                let mut missing = Vec::new();
                for event in args.first().and_then(Value::items).unwrap_or_default() {
                    let fields = event.items().unwrap_or_default();
                    let id = fields.first().and_then(Value::as_i32).unwrap_or(-1);
                    let name = fields.get(1).and_then(Value::as_str).unwrap_or_default();
                    if menu.node(id).is_some() {
                        self.clicked(menu, id, name);
                    } else {
                        missing.push(Value::I32(id));
                    }
                }
                Ok(vec![Value::Array("i".into(), missing)])
            }
            // The menu is laid out ahead; nothing changes on opening.
            "AboutToShow" => Ok(vec![Value::Bool(false)]),
            "AboutToShowGroup" => {
                let missing = ids(0)
                    .into_iter()
                    .filter(|&id| menu.node(id).is_none())
                    .map(Value::I32)
                    .collect();
                Ok(vec![
                    Value::Array("i".into(), Vec::new()),
                    Value::Array("i".into(), missing),
                ])
            }
            _ => Err(Fault::unknown_method(member.to_owned())),
        }
    }

    fn property(&self, _path: &str, interface: &str, name: &str) -> Option<Value> {
        if interface != MENU_INTERFACE {
            return None;
        }
        Some(match name {
            "Version" => Value::U32(3),
            "TextDirection" => Value::str("ltr"),
            "Status" => Value::str("normal"),
            "IconThemePath" => Value::Array("s".into(), Vec::new()),
            _ => return None,
        })
    }

    fn properties(&self, path: &str, interface: &str) -> Vec<(String, Value)> {
        ["Version", "TextDirection", "Status", "IconThemePath"]
            .iter()
            .filter_map(|&n| Some((n.to_owned(), self.property(path, interface, n)?)))
            .collect()
    }
}

/// The `com.canonical.Unity.LauncherEntry` object: the count docks show
/// on the app's launcher.
struct LauncherEntry {
    uri: String,
    count: Mutex<Option<u32>>,
}

/// The launcher's properties for `count`: `a{sv}`.
fn launcher_props(count: Option<u32>) -> Value {
    Value::dict_sv([
        (
            "count".to_owned(),
            Value::I64(i64::from(count.unwrap_or(0))),
        ),
        ("count-visible".to_owned(), Value::Bool(count.is_some())),
    ])
}

fn app_uri() -> String {
    let launched = std::env::var("GIO_LAUNCHED_DESKTOP_FILE").ok();
    let flatpak = std::env::var("FLATPAK_ID").ok();
    let exe = std::env::current_exe().ok();
    let stem = exe.as_ref().and_then(|e| e.file_stem()?.to_str());
    launcher_uri(launched.as_deref(), flatpak.as_deref(), stem)
}

impl Object for LauncherEntry {
    fn introspection(&self, _path: &str) -> Option<String> {
        Some(concat!(
            "<interface name=\"com.canonical.Unity.LauncherEntry\">",
            "<method name=\"Query\"><arg name=\"app_uri\" type=\"s\" direction=\"out\"/><arg name=\"properties\" type=\"a{sv}\" direction=\"out\"/></method>",
            "<signal name=\"Update\"><arg type=\"s\"/><arg type=\"a{sv}\"/></signal>",
            "</interface>\n"
        ).to_owned())
    }

    /// `Query`: what a dock that starts after the app asks for.
    fn call(
        &self,
        _path: &str,
        _interface: &str,
        member: &str,
        _args: &[Value],
    ) -> Result<Vec<Value>, Fault> {
        match member {
            "Query" => Ok(vec![
                Value::str(self.uri.clone()),
                launcher_props(*crate::thread::lock(&self.count)),
            ]),
            _ => Err(Fault::unknown_method(member.to_owned())),
        }
    }

    fn property(&self, _path: &str, _interface: &str, _name: &str) -> Option<Value> {
        None
    }

    fn properties(&self, _path: &str, _interface: &str) -> Vec<(String, Value)> {
        Vec::new()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    use super::super::{Wake, wake_channel};
    use super::{
        ITEM_INTERFACE, ITEM_PATH, LAUNCHER_INTERFACE, LAUNCHER_PATH, MENU_INTERFACE, MENU_PATH,
        Shell, WATCHER,
    };
    use crate::dbus::{Connection, Fault, Match, Object, Value};
    use crate::menu::{Menu, MenuCommandId, SystemAction};
    use crate::shell::{AppBadge, IconImage, Tray, TrayEvent};

    /// A stand-in panel: records each item that registers.
    struct Watcher(Arc<Mutex<Vec<String>>>);

    impl Object for Watcher {
        fn introspection(&self, _: &str) -> Option<String> {
            None
        }

        fn call(
            &self,
            _: &str,
            _: &str,
            member: &str,
            args: &[Value],
        ) -> Result<Vec<Value>, Fault> {
            if member == "RegisterStatusNotifierItem" {
                let service = args[0].as_str().unwrap().to_owned();
                self.0.lock().unwrap().push(service);
            }
            Ok(vec![])
        }

        fn property(&self, _: &str, _: &str, _: &str) -> Option<Value> {
            None
        }

        fn properties(&self, _: &str, _: &str) -> Vec<(String, Value)> {
            Vec::new()
        }
    }

    fn until(what: &str, mut done: impl FnMut() -> bool) {
        let end = Instant::now() + Duration::from_secs(5);
        while !done() {
            assert!(Instant::now() < end, "timed out waiting for {what}");
            std::thread::yield_now();
        }
    }

    fn property(bus: &Connection, name: &str, path: &str, iface: &str, prop: &str) -> Value {
        bus.get_property(name, path, iface, prop)
            .unwrap_or_else(|e| panic!("{prop}: {e}"))
            .unwrapped()
            .clone()
    }

    #[test]
    #[ignore = "needs a D-Bus session bus (run under dbus-run-session)"]
    fn the_tray_is_served_on_the_session_bus() {
        let panel = Connection::session().unwrap();
        let registered = Arc::new(Mutex::new(Vec::new()));
        panel.serve(
            "/StatusNotifierWatcher",
            Arc::new(Watcher(registered.clone())),
        );
        assert!(panel.request_name(WATCHER).unwrap());

        let (waker, wakes) = wake_channel().unwrap();
        let mut shell = Shell::new(waker);
        let icon = IconImage::from_rgba(2, 1, vec![255, 0, 0, 255, 0, 0, 255, 128]).unwrap();
        let tray = Tray {
            tooltip: "Hello".into(),
            menu: vec![
                Menu::item_plain("Say_hi", MenuCommandId(7)),
                Menu::sub("More", [Menu::system(SystemAction::Quit)]),
            ],
            ..Tray::new(icon)
        };
        shell.set_tray(Some(&tray));
        let name = format!("{ITEM_INTERFACE}-{}-1", std::process::id());
        until("registration", || {
            registered.lock().unwrap().contains(&name)
        });

        let pixmaps = property(&panel, &name, ITEM_PATH, ITEM_INTERFACE, "IconPixmap");
        assert_eq!(
            pixmaps,
            super::pixmaps(&[(2, 1, vec![255, 255, 0, 0, 128, 0, 0, 255])])
        );
        let tip = property(&panel, &name, ITEM_PATH, ITEM_INTERFACE, "ToolTip");
        assert_eq!(tip.items().unwrap()[2].as_str(), Some("Hello"));
        let is_menu = property(&panel, &name, ITEM_PATH, ITEM_INTERFACE, "ItemIsMenu");
        assert_eq!(is_menu.as_bool(), Some(false));
        let menu = property(&panel, &name, ITEM_PATH, ITEM_INTERFACE, "Menu");
        assert_eq!(menu, Value::path(MENU_PATH));

        let reply = panel
            .call(
                Some(name.as_str()),
                MENU_PATH,
                Some(MENU_INTERFACE),
                "GetLayout",
                vec![
                    Value::I32(0),
                    Value::I32(-1),
                    Value::strs(Vec::<String>::new()),
                ],
            )
            .unwrap();
        assert_eq!(
            crate::dbus::Value::Struct(reply.clone()).signature(),
            "(u(ia{sv}av))"
        );
        assert_eq!(reply[0].as_u32(), Some(1));
        let root = reply[1].items().unwrap();
        assert_eq!(root[0].as_i32(), Some(0));
        let children = root[2].items().unwrap();
        assert_eq!(children.len(), 2);
        let first = children[0].items().unwrap();
        assert_eq!(first[0].as_i32(), Some(1));
        let label = first[1]
            .entries()
            .unwrap()
            .iter()
            .find(|(k, _)| k.as_str() == Some("label"))
            .map(|(_, v)| v.as_str().unwrap().to_owned());
        assert_eq!(label.as_deref(), Some("Say__hi"));

        panel
            .call(
                Some(name.as_str()),
                MENU_PATH,
                Some(MENU_INTERFACE),
                "Event",
                vec![
                    Value::I32(1),
                    Value::str("clicked"),
                    Value::variant(Value::I32(0)),
                    Value::U32(0),
                ],
            )
            .unwrap();
        let wake = wakes.rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(
            matches!(
                wake,
                Wake::Menu(super::super::MenuAction::Command(MenuCommandId(7)))
            ),
            "{wake:?}"
        );
        panel
            .call(
                Some(name.as_str()),
                ITEM_PATH,
                Some(ITEM_INTERFACE),
                "Activate",
                vec![Value::I32(0), Value::I32(0)],
            )
            .unwrap();
        let wake = wakes.rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(matches!(wake, Wake::Tray(TrayEvent::Click)), "{wake:?}");

        shell.set_tray(Some(&Tray {
            tooltip: "Changed".into(),
            ..tray.clone()
        }));
        until("the new tooltip", || {
            let tip = property(&panel, &name, ITEM_PATH, ITEM_INTERFACE, "ToolTip");
            tip.items().unwrap()[2].as_str() == Some("Changed")
        });

        shell.set_tray(None);
        until("the item to leave the bus", || {
            !panel.name_has_owner(&name).unwrap()
        });
    }

    #[test]
    #[ignore = "needs a D-Bus session bus (run under dbus-run-session)"]
    fn the_badge_count_reaches_docks_on_the_session_bus() {
        let dock = Connection::session().unwrap();
        let updates = dock
            .subscribe(Match {
                interface: Some(LAUNCHER_INTERFACE.into()),
                member: Some("Update".into()),
                ..Match::default()
            })
            .unwrap();

        let (waker, _wakes) = wake_channel().unwrap();
        let mut shell = Shell::new(waker);
        shell.set_badge(Some(&AppBadge::Count(5)));
        let next_update = || {
            let message = updates.recv_timeout(Duration::from_secs(5)).unwrap();
            let uri = message.body[0].as_str().unwrap().to_owned();
            let props = message.body[1].entries().unwrap();
            let get = |key: &str| {
                props
                    .iter()
                    .find(|(k, _)| k.as_str() == Some(key))
                    .map(|(_, v)| v.clone())
                    .unwrap()
            };
            (
                uri,
                get("count").as_i64().unwrap(),
                get("count-visible").as_bool().unwrap(),
                message.sender.unwrap(),
            )
        };
        let (uri, count, visible, sender) = next_update();
        assert!(
            uri.starts_with("application://") && uri.ends_with(".desktop"),
            "{uri}"
        );
        assert_eq!((count, visible), (5, true));
        shell.set_badge(Some(&AppBadge::Label("new".into())));
        assert!(!next_update().2, "a label that is no count shows none");

        let reply = dock
            .call(
                Some(&sender),
                LAUNCHER_PATH,
                Some(LAUNCHER_INTERFACE),
                "Query",
                vec![],
            )
            .expect("the launcher entry answers a query");
        assert_eq!(reply[0].as_str(), Some(uri.as_str()));
    }
}
