//! A native node whose displayed value the view drives: the built-in response of
//! a control — a toggle flipping, a slider following the pointer, a tab strip
//! selecting a child, a text field editing — with the change event it reports,
//! and a label showing its text.
//!
//! A node reads its current value and range from pure entries of the view's
//! handler table, evaluated against the states when a sample arrives, so the
//! change a control reports is always relative to what the view holds.
//!
//! A node's role and accessible name are its semantics: the role its
//! `semantics.role` names, else its widget's; the name its `semantics.label`
//! gives, else the text it shows.

use viso_behavior::{Fault, FaultKind, Value};

use viso_ui::{
    Access, DispatchPhase, EventCx, FieldEvent, Haptic, Key, KeyEvent, Modifiers, NodeId,
    NodeStore, PointerButtons, PointerPhase, field_input, number_input,
    slider::{SliderInput, SliderRange, Thumb, slider_input},
    stepper::stepper_input,
};

use crate::host::ViewHost;
use crate::route::EventRoute;
use crate::scope::Scope;

pub use viso_schema::view::control::{
    Control, ControlInput, ControlKind, LayoutSlot, Look, LookArm, NodeEntries, RustEntries,
    SOURCE_ROLES, SemanticEntries, Switched, TextEntries, When, source_live, source_name,
    source_role, widget_role,
};

/// The deepest condition a [`LookArm`] evaluates.
const WHEN_DEPTH: u32 = 64;

/// A control's response at run time; what it is, is schema data.
pub(crate) trait Drive {
    /// Runs the control's response to the sample under dispatch and returns
    /// the change it reports, if any.
    fn drive(
        &self,
        host: &mut ViewHost,
        scope: &Scope,
        cx: &mut EventCx<'_>,
    ) -> Option<(EventRoute, Value)>;
}

impl Drive for Control {
    /// Runs the control's response to the sample under dispatch and returns the
    /// change it reports, if any. A control responds on the target and bubble
    /// legs of the walk: its own samples, and a tab strip's from its children.
    fn drive(
        &self,
        host: &mut ViewHost,
        scope: &Scope,
        cx: &mut EventCx<'_>,
    ) -> Option<(EventRoute, Value)> {
        if cx.phase() == DispatchPhase::Capture {
            return None;
        }
        let change = match self.kind {
            ControlKind::Check | ControlKind::Switch => toggle(self, host, scope, cx),
            ControlKind::Chip => chip(self, host, scope, cx),
            ControlKind::Shortcut => shortcut(self, host, scope, cx),
            ControlKind::Stepper => stepper(self, host, scope, cx),
            ControlKind::Disclosure => disclose(self, host, scope, cx),
            ControlKind::Accordion => accordion(self, host, scope, cx),
            ControlKind::Button => click(cx),
            ControlKind::Dialog => dismiss(self, host, scope, cx),
            ControlKind::Sheet => sheet(self, host, scope, cx),
            ControlKind::Popup => popup(self, host, scope, cx),
            ControlKind::Tooltip => {
                if let Some(tip) = cx.node().and_then(|node| host.tip(node)) {
                    match cx.pointer() {
                        Some(_) => tip.pointer(cx),
                        None => tip.key(cx),
                    }
                }
                None
            }
            ControlKind::Slider | ControlKind::Knob => slider(self, host, scope, cx),
            // Its parts respond, and report through the host.
            ControlKind::ColorPicker
            | ControlKind::ComboBox
            | ControlKind::SelectField
            | ControlKind::MultiSelect
            | ControlKind::TagField
            | ControlKind::Calendar
            | ControlKind::DatePicker
            | ControlKind::TimePicker
            | ControlKind::WheelPicker
            | ControlKind::RangeCalendar
            | ControlKind::DateRangePicker
            | ControlKind::RangeSlider
            | ControlKind::Rating
            | ControlKind::Pagination
            | ControlKind::Breadcrumb
            | ControlKind::Skeleton
            | ControlKind::Placeholder
            | ControlKind::Banner
            | ControlKind::EmptyState
            | ControlKind::Timeline
            | ControlKind::Icon
            | ControlKind::SplitButton
            | ControlKind::SpeedDial
            | ControlKind::Toolbar
            | ControlKind::Section
            | ControlKind::Tour
            | ControlKind::TourStep
            | ControlKind::Splitter
            | ControlKind::SplitBar
            | ControlKind::AdaptiveSplit
            | ControlKind::PaneDivider
            | ControlKind::AdaptiveNavigation
            | ControlKind::NavStrip
            | ControlKind::Dock
            | ControlKind::DockPanel
            | ControlKind::SearchField
            | ControlKind::CodeField
            | ControlKind::Router
            | ControlKind::MenuItem
            | ControlKind::MenuTitle
            | ControlKind::Separator
            | ControlKind::Rust => None,
            // Its ring opens on what asks it for a context menu.
            ControlKind::RadialMenu => {
                if let Some(menu) = cx.node().and_then(|node| host.radial(node)) {
                    match cx.pointer() {
                        Some(_) => menu.pointer(cx),
                        None => menu.key(cx),
                    }
                }
                None
            }
            ControlKind::Menu | ControlKind::ContextMenu => {
                let context = self.kind == ControlKind::ContextMenu;
                crate::values::menus::drive_root(host, cx, context);
                None
            }
            ControlKind::MenuPanel => {
                crate::values::menus::drive_panel(host, cx);
                None
            }
            ControlKind::MenuBar => {
                crate::values::menus::drive_bar(host, cx);
                None
            }
            ControlKind::Select | ControlKind::Segmented => select(self, host, scope, cx),
            ControlKind::Pages => pages(self, host, scope, cx),
            ControlKind::TextInput => text_input(self, host, scope, cx),
            ControlKind::Number => number(self, host, scope, cx),
            ControlKind::Viewer => double_tap(self, host, scope, cx),
            ControlKind::Label => {
                let selectable = read(host, self.text.selectable, scope, cx);
                if selectable.as_int().is_some_and(|v| v != 0) {
                    let multiline = read(host, self.text.soft_wrap, scope, cx);
                    field_input(cx, multiline.as_int().is_some_and(|v| v != 0));
                }
                None
            }
            ControlKind::Plain
            | ControlKind::Glass
            | ControlKind::Asset
            | ControlKind::Video
            | ControlKind::Camera
            | ControlKind::Shader
            | ControlKind::Toast
            | ControlKind::SwipeRow
            | ControlKind::SwipeActions
            | ControlKind::ReorderHandle
            | ControlKind::DragPreview
            | ControlKind::Progress
            | ControlKind::Ring
            | ControlKind::Spinner
            | ControlKind::Badge
            | ControlKind::Avatar
            | ControlKind::Meter
            | ControlKind::Needle
            | ControlKind::QrCode
            | ControlKind::WindowDrag
            | ControlKind::WindowButtons
            | ControlKind::Scope => None,
        };
        if let Some(haptic) = change
            .as_ref()
            .and_then(|&(route, _)| feel(self.kind, route))
        {
            cx.feedback(haptic);
        }
        change
    }
}

/// The haptic a finger feels as a control of `kind` reports `route`: a tick
/// as a selection moves. A slider's
/// ticks are its own, as only a stepped one has detents to tick at.
fn feel(kind: ControlKind, route: EventRoute) -> Option<Haptic> {
    match (kind, route) {
        (
            ControlKind::Check | ControlKind::Switch | ControlKind::Chip | ControlKind::Stepper,
            EventRoute::Changed,
        )
        | (ControlKind::Select | ControlKind::Segmented, EventRoute::SelectedChanged) => {
            Some(Haptic::Selection)
        }
        _ => None,
    }
}

/// A look arm's condition at run time.
pub(crate) trait Holds {
    /// Whether its condition holds for `node`: its entries evaluated in
    /// `scope`, its states read from `store`.
    fn holds(
        &self,
        node: NodeId,
        store: &NodeStore,
        host: &mut ViewHost,
        scope: &Scope,
        cells: &dyn crate::host::StateCells,
    ) -> Result<bool, Fault>;
}

impl Holds for LookArm {
    /// Whether its condition holds for `node`: its entries evaluated in
    /// `scope`, its states read from `store`.
    fn holds(
        &self,
        node: NodeId,
        store: &NodeStore,
        host: &mut ViewHost,
        scope: &Scope,
        cells: &dyn crate::host::StateCells,
    ) -> Result<bool, Fault> {
        // A stack of booleans, one bit each.
        let (mut stack, mut depth) = (0u64, 0u32);
        let malformed = || Fault {
            kind: FaultKind::Internal,
            at: None,
            message: "a style condition is malformed".to_owned(),
        };
        for step in self.when.iter() {
            let value = match *step {
                When::State(state) => store.in_state(node, state),
                When::Entry(entry) => {
                    let value = host.evaluate(entry, scope, None, cells)?;
                    value.as_int().is_some_and(|v| v != 0)
                }
                When::Not | When::And | When::Or => {
                    let arity = if *step == When::Not { 1 } else { 2 };
                    if depth < arity {
                        return Err(malformed());
                    }
                    let top = stack & 1 != 0;
                    let value = match step {
                        When::Not => !top,
                        When::And => top && (stack >> 1) & 1 != 0,
                        _ => top || (stack >> 1) & 1 != 0,
                    };
                    stack >>= arity;
                    depth -= arity;
                    value
                }
            };
            if depth == WHEN_DEPTH {
                return Err(malformed());
            }
            stack = (stack << 1) | u64::from(value);
            depth += 1;
        }
        if depth != 1 {
            return Err(malformed());
        }
        Ok(stack & 1 != 0)
    }
}

fn toggle(
    control: &Control,
    host: &mut ViewHost,
    scope: &Scope,
    cx: &mut EventCx<'_>,
) -> Option<(EventRoute, Value)> {
    let flips = match (cx.pointer(), cx.key()) {
        (Some(p), _) => p.phase == PointerPhase::Up && p.buttons.contains(PointerButtons::PRIMARY),
        (_, Some(k)) => activates(k),
        _ => cx.access() == Some(Access::Key),
    };
    if !flips {
        return None;
    }
    take_key(cx);
    let checked = read(host, control.value, scope, cx).as_int().unwrap_or(0) != 0;
    Some((EventRoute::Changed, field(Value::bool(!checked))))
}

/// A chip's response: a release on its cross, or Delete or Backspace on a
/// removable one, reports `removed`; any other release, Space or Enter, or
/// its access key flips a selecting chip's `selected` as a toggle does, and
/// clicks one that does not select as a button does.
fn chip(
    control: &Control,
    host: &mut ViewHost,
    scope: &Scope,
    cx: &mut EventCx<'_>,
) -> Option<(EventRoute, Value)> {
    if cx.phase() != DispatchPhase::Target {
        return None;
    }
    let removes = match (cx.pointer(), cx.key()) {
        (Some(p), _) if p.released(PointerButtons::PRIMARY) => cx.removes_at(p.x, p.y),
        (Some(_), _) => return None,
        (_, Some(k)) if k.pressed && !k.repeat && matches!(k.key, Key::Delete | Key::Backspace) => {
            if read(host, control.removable, scope, cx)
                .as_int()
                .unwrap_or(0)
                == 0
            {
                return None;
            }
            true
        }
        _ => false,
    };
    if removes {
        take_key(cx);
        return Some((EventRoute::Removed, Value::Nil));
    }
    if control.value.is_some() {
        return toggle(control, host, scope, cx);
    }
    if cx.pointer().is_some() {
        return None;
    }
    click(cx)
}

/// A stepper's response: a press on a half steps it and holds it down, a
/// held half steps on, the keys step it; each reports the number it steps
/// to within its bounds.
fn stepper(
    control: &Control,
    host: &mut ViewHost,
    scope: &Scope,
    cx: &mut EventCx<'_>,
) -> Option<(EventRoute, Value)> {
    if cx.phase() != DispatchPhase::Target {
        return None;
    }
    let input = stepper_input(cx, cx.node()?)?;
    let value = read(host, control.value, scope, cx)
        .as_float()
        .unwrap_or(0.0);
    let min = read(host, control.min, scope, cx).as_float();
    let max = read(host, control.max, scope, cx).as_float();
    let step = read(host, control.step, scope, cx)
        .as_float()
        .unwrap_or(1.0);
    let wrap = read(host, control.wrap, scope, cx).as_int().unwrap_or(0) != 0;
    let next = input.apply(value, step, min, max, wrap)?;
    Some((EventRoute::Changed, field(Value::Float(next))))
}

/// A key shortcut's response: a press that is its chord goes no further, and
/// reports `triggered` unless the key is held repeating.
fn shortcut(
    control: &Control,
    host: &mut ViewHost,
    scope: &Scope,
    cx: &mut EventCx<'_>,
) -> Option<(EventRoute, Value)> {
    let k = *cx.key().filter(|k| k.pressed)?;
    let chord = read(host, control.chord, scope, cx);
    if !crate::route::chord_hears(&chord, &k) {
        return None;
    }
    cx.stop_propagation();
    (!k.repeat).then_some((EventRoute::Triggered, Value::Nil))
}

/// A button's response: Space or Enter on it, or its access key, reports a
/// click, as a release on it does.
fn click(cx: &mut EventCx<'_>) -> Option<(EventRoute, Value)> {
    if cx.phase() != DispatchPhase::Target {
        return None;
    }
    let held = match (cx.key(), cx.access()) {
        (Some(k), _) if activates(k) => k.modifiers,
        (_, Some(Access::Key)) => Modifiers::default(),
        _ => return None,
    };
    cx.stop_propagation();
    Some((EventRoute::Click, crate::route::key_click(cx, held)))
}

/// A viewer's response: the second press of a double tap zooms it to its
/// `double_tap` scale about where it lands, or back once zoomed in; a viewer
/// whose `double_tap` is `None` lets it be. Its pans and zooms are the
/// store's.
fn double_tap(
    control: &Control,
    host: &mut ViewHost,
    scope: &Scope,
    cx: &mut EventCx<'_>,
) -> Option<(EventRoute, Value)> {
    let p = cx.pointer().copied()?;
    if p.phase != PointerPhase::Down || cx.clicks() != 2 {
        return None;
    }
    let scale = match control.value {
        None => DOUBLE_TAP,
        entry => read(host, entry, scope, cx).as_float()? as f32,
    };
    let node = cx.node()?;
    cx.move_viewer(
        node,
        viso_ui::ViewerMove::Toggle {
            scale,
            at: viso_ui::Vec2::new(p.x, p.y),
        },
    );
    None
}

/// The scale a viewer's double tap zooms to when its `double_tap` is not
/// given.
const DOUBLE_TAP: f32 = 2.5;

/// A disclosure's response: a release on its header, its first child, or a
/// fresh Space/Enter on it or its header flips `expanded`.
fn disclose(
    control: &Control,
    host: &mut ViewHost,
    scope: &Scope,
    cx: &mut EventCx<'_>,
) -> Option<(EventRoute, Value)> {
    let on_header = cx.phase() == DispatchPhase::Bubble && cx.child_index() == Some(0);
    let flips = match (cx.pointer(), cx.key()) {
        (Some(p), _) => p.released(PointerButtons::PRIMARY) && on_header,
        (_, Some(k)) => activates(k) && (on_header || cx.phase() == DispatchPhase::Target),
        _ => false,
    };
    if !flips {
        return None;
    }
    take_key(cx);
    let expanded = read(host, control.value, scope, cx).as_int().unwrap_or(0) != 0;
    Some((EventRoute::Changed, field(Value::bool(!expanded))))
}

/// An accordion's response, for its sections: a release on a section's
/// header, or Enter or Space on the section focused, opens it, or shuts it
/// when it is the one open; Up and Down move the focus to the next section
/// or the one before, Home and End to the first and the last.
fn accordion(
    control: &Control,
    host: &mut ViewHost,
    scope: &Scope,
    cx: &mut EventCx<'_>,
) -> Option<(EventRoute, Value)> {
    if cx.phase() != DispatchPhase::Bubble {
        return None;
    }
    let (node, at) = (cx.node()?, cx.child_index()?);
    let section = cx.child_of(node, at)?;
    let flips = match (cx.pointer().copied(), cx.key()) {
        (Some(p), _) => {
            let header = cx.child_of(section, 0)?;
            p.released(PointerButtons::PRIMARY)
                && cx.rect_of(header).is_some_and(|r| r.contains(p.x, p.y))
        }
        (_, Some(k)) if cx.focused() == Some(section) => {
            if !activates(k) {
                let last = cx.child_count().saturating_sub(1);
                let to = match k.key {
                    _ if !k.pressed => return None,
                    Key::Down => (at + 1).min(last),
                    Key::Up => at.saturating_sub(1),
                    Key::Home => 0,
                    Key::End => last,
                    _ => return None,
                };
                cx.stop_propagation();
                if let Some(to) = cx.child_of(node, to) {
                    cx.request_focus(to);
                }
                return None;
            }
            true
        }
        _ => false,
    };
    if !flips {
        return None;
    }
    take_key(cx);
    let open = read(host, control.value, scope, cx).as_int();
    let next = match open == Some(i64::from(at)) {
        true => Value::Nil,
        false => Value::Int(i64::from(at)),
    };
    Some((EventRoute::Changed, field(next)))
}

/// A dialog's response: it swallows the pointer on its scrim, its own box
/// outside its content, and a press there or a fresh Escape inside it asks
/// an open dialog to close.
fn dismiss(
    control: &Control,
    host: &mut ViewHost,
    scope: &Scope,
    cx: &mut EventCx<'_>,
) -> Option<(EventRoute, Value)> {
    let escape = cx
        .key()
        .is_some_and(|k| k.pressed && !k.repeat && matches!(k.key, Key::Escape | Key::Back));
    let closes = match cx.pointer().map(|p| p.phase) {
        Some(phase) if cx.phase() == DispatchPhase::Target => {
            cx.stop_propagation();
            // The rest of the press stays with the dialog, so its release
            // reaches nothing the dialog uncovers as it closes.
            if phase == PointerPhase::Down
                && let Some(node) = cx.node()
            {
                cx.capture_pointer(node);
            }
            phase == PointerPhase::Down
        }
        _ if escape => {
            cx.stop_propagation();
            true
        }
        _ => false,
    };
    if !closes || read(host, control.value, scope, cx).as_int().unwrap_or(0) == 0 {
        return None;
    }
    Some((EventRoute::Changed, field(Value::bool(false))))
}

/// An open popup's response: a press outside its content, Escape no one
/// took, or Escape within it close it, unless it is not dismissible.
fn popup(
    control: &Control,
    host: &mut ViewHost,
    scope: &Scope,
    cx: &mut EventCx<'_>,
) -> Option<(EventRoute, Value)> {
    let escape = cx
        .key()
        .is_some_and(|k| k.pressed && !k.repeat && matches!(k.key, Key::Escape | Key::Back));
    if !(cx.dismissed() || escape)
        || read(host, control.value, scope, cx).as_int().unwrap_or(0) == 0
        || read(host, control.wrap, scope, cx)
            .as_int()
            .is_some_and(|v| v == 0)
    {
        return None;
    }
    cx.stop_propagation();
    Some((EventRoute::Changed, field(Value::bool(false))))
}

/// A sheet's response: the detent a drag let go at brought it to, and a
/// drag off, Escape or a press on its scrim close it as a dialog's do.
fn sheet(
    control: &Control,
    host: &mut ViewHost,
    scope: &Scope,
    cx: &mut EventCx<'_>,
) -> Option<(EventRoute, Value)> {
    if let Some(detent) = cx.sheet_detent() {
        let held = read(host, control.min, scope, cx).as_int();
        let detent = i64::try_from(detent).ok()?;
        return (held != Some(detent))
            .then(|| (EventRoute::DetentChanged, field(Value::Int(detent))));
    }
    if cx.dismissed() {
        let open = read(host, control.value, scope, cx).as_int().unwrap_or(0) != 0;
        return open.then(|| (EventRoute::Changed, field(Value::bool(false))));
    }
    dismiss(control, host, scope, cx)
}

fn slider(
    control: &Control,
    host: &mut ViewHost,
    scope: &Scope,
    cx: &mut EventCx<'_>,
) -> Option<(EventRoute, Value)> {
    if cx.phase() != DispatchPhase::Target {
        return None;
    }
    let node = cx.node()?;
    if cx.pointer().is_some_and(|p| {
        p.phase == PointerPhase::Down && p.buttons.contains(PointerButtons::PRIMARY)
    }) {
        cx.request_focus(node);
    }
    let input = slider_input(cx, node, Thumb::High)?;
    let step = read(host, control.step, scope, cx).as_float();
    let grid = SliderRange::new(
        read(host, control.min, scope, cx).as_float().unwrap_or(0.0),
        read(host, control.max, scope, cx).as_float().unwrap_or(1.0),
        step,
    );
    let current = read(host, control.value, scope, cx)
        .as_float()
        .unwrap_or(grid.min);
    let next = match input {
        // A double click goes back to the origin it fills from.
        SliderInput::Reset => read(host, control.fill_origin, scope, cx)
            .as_float()
            .map(|o| grid.snap(o))
            .filter(|o| *o != current),
        input => input.apply(current, &grid, Thumb::High),
    }?;
    if step.is_some() {
        cx.feedback(Haptic::Selection);
    }
    Some((EventRoute::Changed, field(Value::Float(next))))
}

fn select(
    control: &Control,
    host: &mut ViewHost,
    scope: &Scope,
    cx: &mut EventCx<'_>,
) -> Option<(EventRoute, Value)> {
    if let Some(p) = cx.pointer() {
        if p.phase != PointerPhase::Up {
            return None;
        }
    } else if !cx.key().is_some_and(|k| k.pressed) || cx.phase() != DispatchPhase::Target {
        return None;
    }
    let count = cx.child_count();
    if count == 0 {
        return None;
    }
    let current = read(host, control.value, scope, cx).as_int().unwrap_or(0);
    let next = if cx.pointer().is_some() {
        i64::from(cx.child_index()?)
    } else {
        let k = cx.key()?;
        let last = i64::from(count - 1);
        let next = match k.key {
            Key::Right | Key::Down => (current + 1).min(last),
            Key::Left | Key::Up => (current - 1).max(0),
            Key::Home => 0,
            Key::End => last,
            _ => return None,
        };
        cx.stop_propagation();
        next
    };
    (next != current).then(|| (EventRoute::SelectedChanged, field(Value::Int(next))))
}

/// A navigation stack's response: a back gesture — Escape or Backspace
/// while the stack itself is focused, or the system back action from
/// anywhere in it — past its first page asks for the page before.
fn pages(
    control: &Control,
    host: &mut ViewHost,
    scope: &Scope,
    cx: &mut EventCx<'_>,
) -> Option<(EventRoute, Value)> {
    let k = cx.key()?;
    let back = k.pressed
        && !k.repeat
        && match k.key {
            Key::Back => true,
            Key::Escape | Key::Backspace => cx.phase() == DispatchPhase::Target,
            _ => false,
        };
    if !back {
        return None;
    }
    let current = read(host, control.value, scope, cx).as_int().unwrap_or(0);
    if current <= 0 {
        return None;
    }
    cx.stop_propagation();
    Some((EventRoute::CurrentChanged, field(Value::Int(current - 1))))
}

/// A text field's response: the edits its input asks for, and the settled
/// text or a submission it reports.
fn text_input(
    control: &Control,
    host: &mut ViewHost,
    scope: &Scope,
    cx: &mut EventCx<'_>,
) -> Option<(EventRoute, Value)> {
    if cx.phase() != DispatchPhase::Target {
        return None;
    }
    if let Some(text) = cx.text_change() {
        if control.value.is_some()
            && let Some(node) = cx.node()
        {
            host.note_typed(node, Value::str(text));
        }
        return Some((EventRoute::Changed, field(Value::str(text))));
    }
    let multiline = read(host, control.multiline, scope, cx)
        .as_int()
        .is_some_and(|v| v != 0);
    match field_input(cx, multiline)? {
        FieldEvent::Submitted => Some((EventRoute::Submitted, Value::Nil)),
    }
}

/// A number field's response: the edits its input asks for, and each new
/// number in its range its text comes to read as.
fn number(
    control: &Control,
    host: &mut ViewHost,
    scope: &Scope,
    cx: &mut EventCx<'_>,
) -> Option<(EventRoute, Value)> {
    if cx.phase() != DispatchPhase::Target {
        return None;
    }
    let Some(text) = cx.text_change() else {
        number_input(cx);
        return None;
    };
    let format = crate::values::number_format(
        &read(host, control.min, scope, cx),
        &read(host, control.max, scope, cx),
        &read(host, control.step, scope, cx),
        &read(host, control.precision, scope, cx),
    );
    let next = format.read(text).filter(|&v| format.holds(v))?;
    let current = read(host, control.value, scope, cx).as_float();
    (current != Some(next)).then(|| (EventRoute::Changed, field(Value::Float(next))))
}

/// A key sample under dispatch, when it is one, taken: what the framework
/// does with it by default — scrolling on Space — does not run.
fn take_key(cx: &mut EventCx<'_>) {
    if cx.key().is_some() {
        cx.stop_propagation();
    }
}

/// Whether a key sample activates a toggle: a fresh Space or Enter press.
fn activates(k: &KeyEvent) -> bool {
    k.pressed && !k.repeat && matches!(k.key, Key::Space | Key::Enter)
}

/// The value of entry `entry`, `Nil` for an absent entry or one that faults.
fn read(host: &mut ViewHost, entry: Option<u32>, scope: &Scope, cx: &EventCx<'_>) -> Value {
    entry
        .and_then(|entry| host.evaluate(entry, scope, None, cx).ok())
        .unwrap_or(Value::Nil)
}

/// A widget change payload: a record of the one field `value`.
pub(crate) fn field(value: Value) -> Value {
    Value::Agg(viso_behavior::Agg::new(
        0,
        viso_behavior::Fields::from([value]),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_slider_snaps_to_its_step_within_its_range() {
        let range = SliderRange::new(0.0, 10.0, Some(2.5));
        assert_eq!(range.snap(3.6), 2.5);
        assert_eq!(range.snap(3.8), 5.0);
        assert_eq!(range.snap(12.0), 10.0);
        assert_eq!(range.snap(-1.0), 0.0);
    }
}
