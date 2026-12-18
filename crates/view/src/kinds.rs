//! Each kind of control as what delivering to a node of the kind runs beyond
//! what every node's delivery does: building the parts the framework draws
//! inside it, and showing its state. A view `view!` embeds links the kinds
//! it holds alone, so an app links the code of just the controls it uses;
//! a view loaded at run time, or reloaded, links [`ALL`].
#![allow(non_upper_case_globals)]

use crate::control::ControlKind;
use crate::values::{self, Deliver};

/// What delivering to a node of one kind of control runs.
pub struct Kind {
    pub(crate) kind: ControlKind,
    /// Builds the parts inside it, before its look shows.
    pub(crate) parts: Option<Deliver>,
    /// Shows its state, once its look has.
    pub(crate) state: Option<Deliver>,
}

macro_rules! kinds {
    ($($kind:ident: $parts:expr, $state:expr;)*) => {
        $(
            #[doc = concat!("A `", stringify!($kind), "`.")]
            pub static $kind: Kind = Kind {
                kind: ControlKind::$kind,
                parts: $parts,
                state: $state,
            };
        )*
        /// Every kind.
        pub static ALL: &[&Kind] = &[$(&$kind),*];
    };
}

kinds! {
    Plain: None, None;
    Glass: None, None;
    Dialog: None, None;
    Sheet: None, None;
    Toast: None, None;
    Rust: None, None;
    ColorPicker: Some(values::picker_parts), None;
    ComboBox: Some(values::combo_parts), None;
    SelectField: Some(values::select_parts), None;
    MultiSelect: Some(values::multi_select_parts), None;
    TagField: Some(values::tag_field_parts), None;
    Calendar: Some(values::calendar_parts), None;
    DatePicker: Some(values::date_picker_parts), None;
    TimePicker: Some(values::time_picker_parts), None;
    WheelPicker: Some(values::wheel_picker_parts), None;
    RangeCalendar: Some(values::range_calendar_parts), None;
    DateRangePicker: Some(values::date_range_picker_parts), None;
    RangeSlider: Some(values::range_slider_parts), None;
    Rating: Some(values::rating_parts), None;
    Pagination: Some(values::pagination_parts), None;
    Breadcrumb: Some(values::breadcrumb_parts), None;
    Skeleton: Some(values::skeleton_parts), None;
    Placeholder: None, Some(values::placeholder);
    Banner: Some(values::banner_parts), None;
    EmptyState: Some(values::empty_state_parts), None;
    Timeline: Some(values::timeline_parts), None;
    SplitButton: Some(values::menus::split_button_parts), None;
    SpeedDial: Some(values::speed_dial_parts), None;
    Toolbar: Some(values::toolbar_parts), None;
    SearchField: Some(values::search_parts), None;
    CodeField: Some(values::code_parts), None;
    Tooltip: Some(values::tooltip_parts), None;
    Popup: None, Some(values::popup);
    Menu: None, Some(values::menus::menu_root);
    ContextMenu: None, Some(values::menus::context_root);
    RadialMenu: Some(values::radial_parts), None;
    MenuPanel: None, Some(values::menus::menu_panel);
    MenuItem: Some(values::menus::menu_item), None;
    MenuTitle: Some(values::menus::menu_title), None;
    Separator: None, Some(values::menus::separator);
    MenuBar: None, Some(values::menus::bar_root);
    Router: Some(values::router_parts), None;
    Video: Some(values::video_parts), Some(values::video);
    Viewer: None, Some(values::viewer);
    SwipeRow: None, Some(values::swipe_row);
    DragPreview: None, Some(values::drag_preview);
    SwipeActions: None, Some(values::swipe_actions);
    ReorderHandle: None, Some(values::reorder_handle);
    Pages: None, Some(values::pages);
    Shader: None, Some(values::shader);
    Asset: None, Some(values::asset);
    Camera: None, Some(values::camera);
    Label: None, Some(values::label);
    Button: None, Some(values::label);
    TextInput: None, Some(values::text_input);
    Number: None, Some(values::number);
    Check: None, Some(values::check);
    Switch: None, Some(values::check);
    Chip: None, Some(values::chip);
    Stepper: None, Some(values::stepper);
    Slider: None, Some(values::slider);
    Knob: None, Some(values::slider);
    Progress: None, Some(values::progress);
    Ring: None, Some(values::progress);
    Spinner: None, Some(values::spinner);
    Badge: None, Some(values::badge);
    Avatar: None, Some(values::avatar);
    Select: None, Some(values::select_state);
    Segmented: None, Some(values::segmented);
    Disclosure: None, Some(values::disclosure);
    Accordion: None, None;
    Section: None, Some(values::section);
    Tour: None, Some(values::tour);
    TourStep: Some(values::tour_step_parts), None;
    Splitter: None, None;
    SplitBar: Some(values::split_bar_parts), None;
    AdaptiveSplit: None, None;
    PaneDivider: Some(values::pane_divider_parts), None;
    AdaptiveNavigation: None, None;
    NavStrip: Some(values::nav_strip_parts), None;
    Dock: Some(values::dock_parts), None;
    DockPanel: Some(values::dock_panel_parts), None;
    Shortcut: None, Some(values::shortcut);
    Scope: None, Some(values::focus_scope);
    Meter: None, Some(values::meter);
    Needle: None, Some(values::meter);
    QrCode: None, Some(values::qr_code);
    Icon: None, Some(values::icon);
    WindowDrag: None, Some(values::window_drag);
    WindowButtons: None, Some(values::window_buttons);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_kind_is_listed_once() {
        for kind in ControlKind::ALL {
            let listed = ALL.iter().filter(|k| k.kind == kind).count();
            assert_eq!(listed, 1, "{kind:?}");
        }
        assert_eq!(ALL.len(), ControlKind::ALL.len());
    }
}
