//! The kinds of node a `.vs` view builds, one marker per standard widget:
//! the type parameter of the [`Handle`](crate::Handle) a `view!` or
//! `component!` hands out for a named node (`Handle<kind::Button>`), so a
//! handle of one kind is not taken for another.

macro_rules! kinds {
    ($($name:ident),+ $(,)?) => {
        $(
            #[doc = concat!("A `", stringify!($name), "` node.")]
            #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
            pub enum $name {}
        )+

        /// The widget names the markers are for.
        #[cfg(test)]
        const NAMES: &[&str] = &[$(stringify!($name)),+];
    };
}

kinds! {
    Row, Column, Flex, AdaptiveScope, SafeArea, KeyboardAvoiding, BlurView, Wrap, Grid, Stack,
    Absolute, Island, InteractiveViewer, SwipeRow, SwipeActions, DragPreview, ReorderHandle, Scroll,
    Fragment,
    Text, LinkLabel, Markdown, Html, FileTree, DataGrid, CommandPalette, HotkeyEditor, TreeSelect, Transfer, PropertyInspector, Waveform, VoiceWave, TextInput, NumberField, Button, SplitButton, SpeedDial, Toolbar, Toggle, CheckBox, Chip, Stepper, Slider,
    Knob, RangeSlider, Rating, Pagination, Breadcrumb, ComboBox, Select, MultiSelect, TagField, Calendar, DatePicker, TimePicker, WheelPicker,
    RangeCalendar, DateRangePicker,
    SearchField, CodeField, ColorPicker, RouterView, Image, Svg, Icon, Video, CameraView,
    ProgressBar, ProgressRing, Spinner, Skeleton, Placeholder, Banner, EmptyState, Timeline, Badge, Avatar, LevelMeter, NeedleMeter, QrCode, ShaderView, Tabs,
    NavigationStack, Disclosure, Accordion, Splitter, AdaptiveSplit, AdaptiveNavigation, Dock, DockPanel, Modal, Sheet, Toast, Popup, Tooltip, Tour, TourStep, Menu, ContextMenu, RadialMenu, MenuItem,
    Separator, MenuBar, RadioGroup, SegmentedControl, FocusScope,
    KeyShortcut, SystemButtonsRoom, WindowDragArea, VirtualList,
}

#[cfg(test)]
mod tests {
    #[test]
    fn every_standard_widget_has_a_kind() {
        let widgets: Vec<&str> = viso_schema::widgets::STANDARD
            .iter()
            .map(|w| w.name)
            .filter(|&name| name != viso_schema::widgets::COMPONENT.name)
            .collect();
        assert_eq!(widgets, super::NAMES);
    }
}
