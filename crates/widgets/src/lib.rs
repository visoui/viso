//! `viso-widgets` — the official UI kit.
//!
//! Primitive controls, layout containers, navigation, overlays, adaptive UI,
//! desktop shell, and theme defaults. Each widget is built natively on the viso
//! Component/Node/State/Layout/Input/Paint/Semantics model: a widget is a
//! [`viso_ui::Component`] that declares its subtree into a `BuildCx`, mapping to
//! retained nodes — never an `Rc<RefCell<dyn Widget>>` object.
//!
//! The primitive presentational controls are layout [`containers`] (View),
//! [`text`] (Label), [`image`] (Image), and [`icon`] (Icon). The interactive
//! controls live under [`controls`] (Button, CheckBox, Toggle, RadioGroup,
//! Slider, TextInput, Splitter, and more). The layout structures are
//! [`scroll`] (Scroll), the virtualized [`list`] (VirtualList),
//! the two-dimensional track [`grid`] (Grid), the draggable-pane Splitter, and
//! the pan-and-zoom [`interactive_viewer`] (InteractiveViewer), and the
//! [`swipe_row`] (SwipeRow) whose content slides aside to show its actions.

#![forbid(unsafe_op_in_unsafe_fn)]

pub mod avatar;
pub mod badge;
pub mod camera_view;
pub mod commands;
pub mod containers;
pub mod controls;
pub mod document;
pub mod drag_drop;
pub mod grid;
pub mod icon;
pub mod image;
pub mod interactive_viewer;
pub mod lazy_grid;
pub mod list;
pub mod meter;
pub mod pager;
pub mod progress;
pub mod qr_code;
pub mod reorder_handle;
pub mod scroll;
pub mod skeleton;
pub mod swipe_row;
pub mod text;
pub mod video;

/// Forgets what the widgets keep on this thread between builds, so a later
/// run on it starts as the first did.
#[doc(hidden)]
pub fn end_run() {
    controls::tooltip::end_run();
}

pub use avatar::{Avatar, avatar};
pub use badge::{Badge, badge, dot_badge};
pub use camera_view::{CameraView, camera_view};
pub use commands::{
    Command, CommandKeys, CommandMatch, CommandPalette, CommandPaletteHandle, CommandPaletteStyle,
    Commands, Conflict, LoadError, command, command_keys, command_palette, platform_reserved,
    shortcut_of,
};
pub use containers::{View, ViewStyle, blur_view, view};
pub use controls::{Accordion, AccordionStyle, accordion};
pub use controls::{
    AdaptiveNavigation, AdaptiveNavigationStyle, AdaptiveSplit, AdaptiveSplitStyle,
    DestinationHandle, NavigationLayout, SplitHandle, SplitPane, adaptive_navigation,
    adaptive_split,
};
pub use controls::{Banner, EmptyState, Tone, banner, empty_state};
pub use controls::{Breadcrumb, BreadcrumbStyle, breadcrumb};
pub use controls::{
    Button, ButtonStyle, CaptionBar, CaptionBarStyle, CheckBox, CheckBoxStyle, Dock, DockHandle,
    DockNode, DockStyle, DockTree, DropPart, FileTree, FileTreeHandle, FileTreeStyle, Floating,
    Labelled, Modal, ModalHandle, ModalStyle, NavHandle, NavigationStack, NavigationStackStyle,
    NodeKey, NumberField, OnDockChange, PanelContent, PanelKey, Popup, PopupArrow, PopupHandle,
    PopupStyle, RadioGroup, RadioStyle, RangeSlider, SelectMode, SelectOp, Sheet, SheetDetent,
    SheetEdge, SheetHandle, SheetStyle, Slider, SliderStyle, SplitAt, Splitter, SplitterStyle,
    Tabs, TabsStyle, TextInput, TextInputStyle, Toast, ToastEdge, ToastHandle, ToastStyle, Toggle,
    ToggleStyle, TreeNode, button, caption_bar, checkbox, dock, file_tree, knob, labelled, modal,
    navigation_stack, number_field, popover, popup, radio_group, range_slider, sheet, slider,
    splitter, tabs, text_input, toast, toggle,
};
pub use controls::{Calendar, CalendarStyle, DateNames, RangeCalendar, calendar, range_calendar};
pub use controls::{
    CellBuilder, CellText, DataGrid, DataGridHandle, DataGridStyle, GridColumn, GridRange,
    GridSelect, GridSelection, data_grid, grid_column,
};
pub use controls::{Chip, ChipStyle, chip};
pub use controls::{CodeField, CodeFieldHandle, CodeFieldStyle, code_field};
pub use controls::{ColorPicker, ColorPickerLabels, ColorPickerStyle, color_picker};
pub use controls::{ComboBox, ComboBoxHandle, ComboBoxStyle, combo_box};
pub use controls::{
    ContextMenu, Menu, MenuBar, MenuBarHandle, MenuBarStyle, MenuEntry, MenuHandle, MenuItem,
    MenuStyle, Shortcut, context_menu, menu, menu_bar, menu_item, separator,
};
pub use controls::{DatePicker, DatePickerStyle, DateRangePicker, date_picker, date_range_picker};
pub use controls::{DialogLook, DialogRoom, DialogStyle, ShownDialog};
pub use controls::{EventState, Timeline, TimelineEvent, TimelineStyle, timeline};
pub use controls::{
    Field, FieldValue, Fieldset, Form, FormControl, FormStyle, OnSubmit, OnValue, field, fieldset,
};
pub use controls::{HotkeyEditor, hotkey_editor};
pub use controls::{MultiSelect, multi_select};
pub use controls::{Pagination, PaginationStyle, pagination};
pub use controls::{PropertyInspector, PropertyValue, property_inspector};
pub use controls::{
    RADIAL_SWEEP, RadialItem, RadialMenu, RadialMenuHandle, RadialMenuStyle, radial_item,
    radial_menu,
};
pub use controls::{Rating, RatingStyle, rating};
pub use controls::{SearchField, SearchFieldHandle, SearchFieldStyle, search_field};
pub use controls::{SegmentedControl, SegmentedStyle, segmented_control};
pub use controls::{
    Select, SelectHandle, SelectKind, SelectOption, SelectStyle, select, select_option,
};
pub use controls::{SpeedDial, speed_dial};
pub use controls::{SplitButton, split_button};
pub use controls::{Stepper, StepperStyle, stepper};
pub use controls::{TOOLTIP_GRACE, TOOLTIP_LINGER, TOOLTIP_TOUCH, Tooltip, TooltipStyle, tooltip};
pub use controls::{TagField, tag_field};
pub use controls::{TimeNames, TimePicker, TimePickerStyle, time_picker};
pub use controls::{
    Toolbar, ToolbarHandle, ToolbarItem, ToolbarStyle, give_way, toolbar, toolbar_item,
};
pub use controls::{Tour, TourStep, tour};
pub use controls::{Transfer, transfer};
pub use controls::{TreeSelect, tree_select};
pub use controls::{WheelPicker, WheelPickerStyle, wheel_picker};
pub use document::{
    Document, DocumentStyle, DocumentText, MathTypesetter, TypesetMath, html, markdown,
};
pub use drag_drop::{Draggable, DraggableStyle, DropZone, DropZoneStyle, draggable, drop_zone};
pub use grid::{Grid, GridViewStyle, grid};
pub use icon::{Icon, IconStyle, icon};
pub use image::{Image, ImageStyle, image, image_asset};
pub use interactive_viewer::{
    InteractiveViewer, InteractiveViewerStyle, ViewerHandle, interactive_viewer,
};
pub use lazy_grid::{LazyGrid, LazyGridStyle, lazy_grid};
pub use list::{VirtualList, VirtualListViewStyle, virtual_list};
pub use meter::{
    LevelMeter, METER_INK, NeedleMeter, VoiceWave, Waveform, level_meter, needle_meter, voice_wave,
    waveform,
};
pub use pager::{Carousel, CarouselStyle, Pager, PagerStyle, carousel, pager};
pub use progress::{ProgressIndicator, Spinner, progress_bar, progress_ring, spinner};
pub use qr_code::{QrCodeHandle, QrCodeView, qr_code};
pub use reorder_handle::{ReorderHandle, ReorderHandleStyle, reorder_handle};
pub use scroll::{Scroll, ScrollViewStyle, scroll};
pub use skeleton::{
    Placeholder, Skeleton, SkeletonStyle, placeholder, skeleton_circle, skeleton_rect,
    skeleton_text,
};
pub use swipe_row::{
    SwipeAction, SwipeRow, SwipeRowHandle, SwipeRowStyle, swipe_action, swipe_row,
};
pub use text::{Label, LabelStyle, label, link_label, rich_text};
pub use video::{Video, VideoHandle, video};
