//! The standard widget library `viso::widgets`: the layout containers, text, the
//! interactive controls, images, the shader view, focus and shortcut scopes, a
//! self-drawn title bar's pieces and the virtual list, with the common layout,
//! transform, focus, semantics and transition properties and the standard input
//! events every layout node takes.

use crate::carry::MigratableState;
use crate::widget::{
    FlexAxis, NativeWidget, PropertyGroup, SlotCardinality, WidgetEvent, WidgetNode,
    WidgetProperty, WidgetSlot,
};

const fn prop(name: &'static str, ty: &'static str) -> WidgetProperty {
    WidgetProperty::new(name, ty)
}

const fn based(name: &'static str, ty: &'static str) -> WidgetProperty {
    WidgetProperty::new(name, ty).based()
}

const fn two_way(name: &'static str, ty: &'static str) -> WidgetProperty {
    WidgetProperty::new(name, ty).two_way()
}

/// A property a style may bind.
const fn look(name: &'static str, ty: &'static str) -> WidgetProperty {
    WidgetProperty::new(name, ty).styleable()
}

/// A property a style may bind that resolves a `Percent` against a basis.
const fn based_look(name: &'static str, ty: &'static str) -> WidgetProperty {
    WidgetProperty::new(name, ty).based().styleable()
}

/// Layout properties every node but `Fragment` takes.
const LAYOUT: &[WidgetProperty] = &[
    based_look("width", "Sizing"),
    based_look("height", "Sizing"),
    based_look("min_width", "MixedLength"),
    based_look("min_height", "MixedLength"),
    based_look("max_width", "Option<MixedLength>"),
    based_look("max_height", "Option<MixedLength>"),
    based_look("padding", "EdgeInsets"),
    based_look("margin", "EdgeInsets"),
    based_look("corner_radius", "CornerRadius"),
    look("corner_shape", "CornerShape"),
    look("concentric", "Bool"),
    look("adaptive_ink", "Bool"),
    look("rasterize", "Bool"),
    look("background", "List<Fill>"),
    look("border", "Option<Border>"),
    look("shadow", "List<Shadow>"),
    look("backdrop", "Option<Backdrop>"),
    look("ripple", "Bool"),
    look("glass_merge", "Dp"),
    prop("styles", "List<StyleRef<T>>"),
];

/// Transform, opacity and clip properties every node but `Fragment` takes,
/// and `paint`: the parameters of a brush shader the node and its subtree are
/// drawn through, the shader sampling what they drew.
const TRANSFORM: &[WidgetProperty] = &[
    look("translate", "Offset"),
    look("scale", "F32"),
    look("rotation", "Angle"),
    look("rotation_x", "Angle"),
    look("rotation_y", "Angle"),
    look("perspective", "Dp"),
    look("backface_visible", "Bool"),
    look("transform_origin", "Alignment2D"),
    look("opacity", "F32"),
    look("clip", "Bool"),
    look("visible", "Bool"),
    prop("sticky", "Bool"),
    prop("hero", "Option<String>"),
    prop("paint", "Shader"),
];

/// Focus, pointer and drag-and-drop properties every node but `Fragment`
/// takes: `drag` makes a node a drag source carrying that text as its
/// `drag_kind` (`"text"`, `"uri"`, `"files"` one path a line, or a kind the
/// app names), and `drop_accepts` a drop target taking the kinds it lists.
const FOCUS: &[WidgetProperty] = &[
    prop("focusable", "Bool"),
    prop("autofocus", "Bool"),
    prop("focus_ring", "Bool"),
    prop("access_key", "String"),
    prop("drag_axis", "Option<Axis>"),
    prop("cursor", "Cursor"),
    prop("enabled", "Bool"),
    prop("drag", "Option<String>"),
    prop("drag_kind", "String"),
    prop("drop_accepts", "List<String>"),
    prop("drop_operation", "DropOperation"),
];

/// The `semantics.*` group.
static SEMANTICS: PropertyGroup = PropertyGroup {
    prefix: "semantics",
    members: &[
        prop("role", "Role"),
        prop("label", "Option<String>").localizable(),
        prop("hint", "Option<String>").localizable(),
        prop("value", "Option<String>"),
        prop("live", "LiveRegion"),
        prop("hidden", "Bool"),
        prop("heading_level", "Option<U8>"),
        prop("merge", "Bool"),
    ],
};

/// The `transition.*` group: one entry per animatable property.
static TRANSITION: PropertyGroup = PropertyGroup {
    prefix: "transition",
    members: &[
        look("translate", "Transition"),
        look("scale", "Transition"),
        look("rotation", "Transition"),
        look("rotation_x", "Transition"),
        look("rotation_y", "Transition"),
        look("opacity", "Transition"),
        look("background", "Transition"),
        look("color", "Transition"),
        look("corner_radius", "Transition"),
        look("width", "Transition"),
        look("height", "Transition"),
    ],
};

/// The groups every node but `Fragment` takes.
const GROUPS: &[&PropertyGroup] = &[&SEMANTICS, &TRANSITION];

const FLEX: &[WidgetProperty] = &[
    based_look("gap", "MixedLength"),
    look("justify", "Justify"),
    look("align", "Align"),
];

const FLEX_AXIS: &[WidgetProperty] = &[prop("axis", "Axis")];

const WRAP: &[WidgetProperty] = &[based_look("row_gap", "MixedLength")];

const GRID: &[WidgetProperty] = &[
    based("columns", "List<Track>"),
    based("rows", "List<Track>"),
    based("auto_rows", "Track"),
    based_look("column_gap", "MixedLength"),
    based_look("row_gap", "MixedLength"),
    look("align_items", "GridAlign"),
    prop("areas", "List<String>"),
    based("adaptive_columns", "Option<AdaptiveColumns>"),
];

const STACK: &[WidgetProperty] = &[look("content_align", "Alignment2D")];

const SCROLL: &[WidgetProperty] = &[
    prop("axis", "Axis"),
    prop("across", "Bool"),
    prop("scroll_bars", "Bool"),
    prop("tail", "Bool"),
    prop("refreshing", "Bool"),
    prop("snap", "Snap"),
    prop("snap_inset", "MixedLength"),
    prop("page_dots", "Bool"),
];

/// Text style properties `Text` and `TextInput` share.
const TEXT_STYLE: &[WidgetProperty] = &[
    based_look("font_size", "MixedLength"),
    look("font_weight", "FontWeight"),
    look("font_style", "FontStyle"),
    look("font_family", "Option<FontFamily>"),
    based_look("line_height", "Option<MixedLength>"),
    look("color", "Color"),
    look("text_shadow", "List<TextShadow>"),
    look("text_outline", "Option<TextOutline>"),
    look("soft_wrap", "Bool"),
    look("max_lines", "Option<U32>"),
    look("overflow", "TextOverflow"),
    look("align", "TextAlign"),
    prop("selectable", "Bool"),
    prop("locale", "Option<Locale>"),
];

const TEXT: &[WidgetProperty] = &[prop("text", "String").localizable().primary()];

/// A `Toolbar`'s `tools`, its `label` and what its more button is named.
const TOOLBAR: &[WidgetProperty] = &[
    prop("tools", "List<ToolbarTool>"),
    prop("label", "String").localizable(),
    prop("more_label", "String").localizable(),
];

/// A `SpeedDial`'s `label`, what its main button is named, and the
/// `actions` it opens above it, top to bottom.
const SPEED_DIAL: &[WidgetProperty] = &[
    prop("label", "String").localizable().primary(),
    prop("actions", "List<String>"),
];

/// A `Text`'s pieces drawn each its own way, which replace its `text`, a
/// span's `%` of the text's font size, and whether its text can be selected
/// and copied.
const SPANS: &[WidgetProperty] = &[based("spans", "List<Span>"), prop("selectable", "Bool")];

/// A `LinkLabel`'s `url`: where its text leads.
const LINK: &[WidgetProperty] = &[prop("url", "String")];

const TEXT_INPUT: &[WidgetProperty] = &[
    two_way("value", "String"),
    prop("placeholder", "String").localizable(),
    prop("secure", "Bool"),
    prop("multiline", "Bool"),
    prop("input", "InputKind"),
    prop("autofill", "Option<Autofill>"),
    prop("max_length", "Option<U32>"),
    prop("invalid", "Bool"),
];

/// A `NumberField`'s number, its bounds, its step and the decimal places
/// it shows, as many as `step` has when it gives none.
const NUMBER_FIELD: &[WidgetProperty] = &[
    two_way("value", "F64"),
    prop("min", "Option<F64>"),
    prop("max", "Option<F64>"),
    prop("step", "F64"),
    prop("precision", "Option<U8>"),
];

const CHECK: &[WidgetProperty] = &[
    two_way("checked", "Bool"),
    prop("label", "String").localizable().primary(),
];

/// A `Chip`'s `selected`, none for a chip that does not select, whether it
/// is `removable`, and its `label`.
const CHIP: &[WidgetProperty] = &[
    two_way("selected", "Bool"),
    prop("removable", "Bool"),
    prop("label", "String").localizable(),
];

/// A `Stepper`'s `value`, kept within `min..=max` and stepped by `step`,
/// whether a step past a bound `wrap`s round to the other, its ink `tint`
/// and the `label` it is named by.
const STEPPER: &[WidgetProperty] = &[
    two_way("value", "F64"),
    prop("min", "Option<F64>"),
    prop("max", "Option<F64>"),
    prop("step", "F64"),
    prop("wrap", "Bool"),
    look("tint", "Option<Color>"),
    prop("label", "String").localizable(),
];

/// A `Slider`'s `value` within `min..=max`, on a grid of `step` when it
/// has one; the value its fill runs `origin` from, whether it `marks` each
/// step, the `axis` it runs along and the `tint` it fills with.
const SLIDER: &[WidgetProperty] = &[
    two_way("value", "F32"),
    prop("min", "F32"),
    prop("max", "F32"),
    prop("step", "Option<F32>"),
    prop("origin", "Option<F32>"),
    prop("marks", "Bool"),
    prop("axis", "Axis"),
    look("tint", "Option<Color>"),
];

/// A `RangeSlider`'s picked `value` stretch within `min..=max`, on a grid
/// of `step` when it has one; how far apart its thumbs stay (`min_gap`),
/// whether it `marks` each step, the `axis` it runs along, the names of its
/// two thumbs, the `label` that names it and the `tint` it fills with.
const RANGE_SLIDER: &[WidgetProperty] = &[
    two_way("value", "ValueRange"),
    prop("min", "F32"),
    prop("max", "F32"),
    prop("step", "Option<F32>"),
    prop("min_gap", "F32"),
    prop("marks", "Bool"),
    prop("axis", "Axis"),
    prop("thumb_labels", "List<String>"),
    prop("label", "String").localizable(),
    look("tint", "Option<Color>"),
];

/// A `Rating`'s score `value` out of `max` stars, whether a press on the
/// score clears it (`clearable`), whether it only shows the score
/// (`read_only`), the `label` that names it and the `tint` its filled stars
/// take.
const RATING: &[WidgetProperty] = &[
    two_way("value", "U32"),
    prop("max", "U32"),
    prop("clearable", "Bool"),
    prop("read_only", "Bool"),
    prop("label", "String").localizable(),
    look("tint", "Option<Color>"),
];

/// A `Pagination`'s `current` page of `count`, counted from one, and how
/// many pages show either side of it (`siblings`).
const PAGINATION: &[WidgetProperty] = &[
    two_way("current", "U32"),
    prop("count", "U32"),
    prop("siblings", "U32"),
];

/// A `Breadcrumb`'s `steps`, the last the current place, how many show
/// before the middle folds (`max_shown`, none when `0`) and what lies
/// between them (`separator`).
const BREADCRUMB: &[WidgetProperty] = &[
    prop("steps", "List<String>"),
    prop("max_shown", "U32"),
    prop("separator", "String"),
];

/// A `Knob`'s `value` within `min..=max`, on a grid of `step` when it has
/// one; the value its ring fills `origin` from and the `tint` it fills with.
const KNOB: &[WidgetProperty] = &[
    two_way("value", "F32"),
    prop("min", "F32"),
    prop("max", "F32"),
    prop("step", "Option<F32>"),
    prop("origin", "Option<F32>"),
    look("tint", "Option<Color>"),
];

/// A `ColorPicker`'s `value`, whether it picks an opacity (`alpha`), whether
/// its hue goes round a ring (`wheel`), and the `label` that names it.
const ROUTER: &[WidgetProperty] = &[prop("navigator", "viso::nav::Navigator")];

const COLOR_PICKER: &[WidgetProperty] = &[
    two_way("value", "Color"),
    prop("alpha", "Bool"),
    prop("wheel", "Bool"),
    prop("label", "String").localizable(),
];

/// A `ComboBox`'s `value` — the chosen option's label, or with `free_text`
/// any text — its `options`, what it shows while empty and when nothing
/// matches, and the `label` that names it.
const COMBO_BOX: &[WidgetProperty] = &[
    two_way("value", "String"),
    prop("options", "List<String>"),
    prop("free_text", "Bool"),
    prop("placeholder", "String").localizable(),
    prop("empty_text", "String").localizable(),
    prop("label", "String").localizable(),
];

/// A `Select`'s `selected` option — its index among `options`, or none —
/// what it shows while none is, and the `label` that names it.
const SELECT: &[WidgetProperty] = &[
    two_way("selected", "Option<U32>"),
    prop("options", "List<String>"),
    prop("placeholder", "String").localizable(),
    prop("label", "String").localizable(),
];

/// A `MultiSelect`'s `chosen` options — their indices among `options`,
/// ascending — what it shows while none is, the `label` that names it, and
/// how many it names before it counts them (`summary_after`).
const MULTI_SELECT: &[WidgetProperty] = &[
    two_way("chosen", "List<U32>"),
    prop("options", "List<String>"),
    prop("placeholder", "String").localizable(),
    prop("label", "String").localizable(),
    prop("summary_after", "U32"),
];

/// A `TagField`'s `tags`, what its field shows while nothing is typed, the
/// `label` that names it, the `separator` typed text splits at (a comma
/// when empty) and the most tags it holds (`max`, none when `0`).
const TAG_FIELD: &[WidgetProperty] = &[
    two_way("tags", "List<String>"),
    prop("placeholder", "String").localizable(),
    prop("label", "String").localizable(),
    prop("separator", "String"),
    prop("max", "U32"),
];

/// A `Calendar`'s picked `value` date, the first and last it lets be
/// picked, whether ISO week numbers lead its weeks, and the `label` that
/// names it.
const CALENDAR: &[WidgetProperty] = &[
    two_way("value", "Option<Date>"),
    prop("min", "Option<Date>"),
    prop("max", "Option<Date>"),
    prop("week_numbers", "Bool"),
    prop("label", "String").localizable(),
];

/// A `DatePicker`'s calendar's, and what its field shows before a date is
/// picked.
const DATE_PICKER: &[WidgetProperty] = &[
    two_way("value", "Option<Date>"),
    prop("min", "Option<Date>"),
    prop("max", "Option<Date>"),
    prop("week_numbers", "Bool"),
    prop("placeholder", "String").localizable(),
    prop("label", "String").localizable(),
];

/// A `TimePicker`'s `value` time, the earliest and latest it holds, whether
/// it sets seconds, the step of its minutes and the `label` that names it.
const TIME_PICKER: &[WidgetProperty] = &[
    two_way("value", "Option<Time>"),
    prop("min", "Option<Time>"),
    prop("max", "Option<Time>"),
    prop("seconds", "Bool"),
    prop("minute_step", "U32"),
    prop("label", "String").localizable(),
];

/// A `WheelPicker`'s `selected` option — its index among `options` — and
/// the `label` that names it.
const WHEEL_PICKER: &[WidgetProperty] = &[
    two_way("selected", "U32"),
    prop("options", "List<String>"),
    prop("label", "String").localizable(),
];

/// A `RangeCalendar`'s picked `value` range, the first and last days it
/// lets be picked, the fewest and most days a range holds, whether ISO week
/// numbers lead its weeks, and the `label` that names it.
const RANGE_CALENDAR: &[WidgetProperty] = &[
    two_way("value", "Option<DateRange>"),
    prop("min", "Option<Date>"),
    prop("max", "Option<Date>"),
    prop("min_days", "U32"),
    prop("max_days", "U32"),
    prop("week_numbers", "Bool"),
    prop("label", "String").localizable(),
];

/// A `DateRangePicker`'s range calendar's, and what its field shows before
/// a range is picked.
const DATE_RANGE_PICKER: &[WidgetProperty] = &[
    two_way("value", "Option<DateRange>"),
    prop("min", "Option<Date>"),
    prop("max", "Option<Date>"),
    prop("min_days", "U32"),
    prop("max_days", "U32"),
    prop("week_numbers", "Bool"),
    prop("placeholder", "String").localizable(),
    prop("label", "String").localizable(),
];

/// A `SearchField`'s `value` — its query — the `suggestions` it shows, how
/// long the typing rests before the query is reported (`debounce`), what it
/// shows while empty, and the `label` that names it.
const SEARCH_FIELD: &[WidgetProperty] = &[
    two_way("value", "String"),
    prop("suggestions", "List<String>"),
    prop("debounce", "Duration"),
    prop("placeholder", "String").localizable(),
    prop("label", "String").localizable(),
];

/// A `CodeField`'s `value` — the code typed so far — how many characters
/// it has (`length`, a cell each), what it takes (`input`: `digits`, or
/// `text` for letters and digits), whether its cells draw dots (`secure`),
/// whether the app found it wrong (`invalid`), and the `label` that names
/// it; it asks the system for a one-time code unless its `autofill` names
/// another hint or none, as a PIN's does.
const CODE_FIELD: &[WidgetProperty] = &[
    two_way("value", "String"),
    prop("length", "U32"),
    prop("input", "InputKind"),
    prop("secure", "Bool"),
    prop("autofill", "Option<Autofill>"),
    prop("invalid", "Bool"),
    prop("label", "String").localizable(),
];

/// A `ProgressBar`'s or `ProgressRing`'s `value` within `min..=max`, none
/// while work of unknown length runs; its fill's `tint` and the `label` it is
/// named by.
const PROGRESS: &[WidgetProperty] = &[
    prop("value", "Option<F32>"),
    prop("min", "F32"),
    prop("max", "F32"),
    look("tint", "Option<Color>"),
    prop("label", "String").localizable(),
];

/// A `Badge`'s `count`, none for a dot, shown up to `max` and as `max`
/// and a plus past it; its pill's `tint` and the `label` it is named by in
/// place of its count.
const BADGE: &[WidgetProperty] = &[
    prop("count", "Option<I32>"),
    prop("max", "I32"),
    look("tint", "Option<Color>"),
    prop("label", "String").localizable(),
];

/// An `Avatar`'s person's `name`, the picture `image` shows in place of
/// their initials, and the `tint` in place of the color the name picks.
const AVATAR: &[WidgetProperty] = &[
    prop("name", "String").localizable(),
    prop("image", "Option<ImageAsset>"),
    look("tint", "Option<Color>"),
];

/// A `LevelMeter`'s `value` within `min..=max`, the `axis` it fills along,
/// the `segments` it is drawn in (none for a continuous fill), its fill's
/// `tint` and the `label` it is named by.
const LEVEL_METER: &[WidgetProperty] = &[
    prop("value", "F32"),
    prop("min", "F32"),
    prop("max", "F32"),
    prop("axis", "Axis"),
    prop("segments", "U16"),
    look("tint", "Option<Color>"),
    prop("label", "String").localizable(),
];

/// A `NeedleMeter`'s `value` within `min..=max`, the major `ticks` on its
/// dial, its needle's `tint` and the `label` it is named by.
const NEEDLE_METER: &[WidgetProperty] = &[
    prop("value", "F32"),
    prop("min", "F32"),
    prop("max", "F32"),
    prop("ticks", "U16"),
    look("tint", "Option<Color>"),
    prop("label", "String").localizable(),
];

/// A `QrCode`'s `text`, the error correction `ecc` it is encoded at, the
/// modules of `quiet` zone round it, whether it draws in the theme's colors
/// (`themed`) and the `label` it is named by.
const QR_CODE: &[WidgetProperty] = &[
    prop("text", "String").primary(),
    prop("ecc", "QrEcc"),
    prop("quiet", "U16"),
    prop("themed", "Bool"),
    prop("label", "String").localizable(),
];

/// A `Spinner`'s `tint` and the `label` it is named by.
/// A `Skeleton`'s `shape`, the `lines` of text it stands for and how it
/// moves (`look`).
const SKELETON: &[WidgetProperty] = &[
    prop("shape", "SkeletonShape"),
    prop("lines", "U32"),
    prop("look", "ShimmerLook"),
];

/// Whether a `Placeholder` is `loading`, its skeleton showing, and the
/// `label` that names the skeleton meanwhile.
const PLACEHOLDER: &[WidgetProperty] = &[
    prop("loading", "Bool"),
    prop("label", "String").localizable(),
];

/// A `Banner`'s `title`, its `message`, its `tone`, the caption of its
/// action (`action`, none when empty) and whether it has a close button
/// (`dismissible`).
const BANNER: &[WidgetProperty] = &[
    prop("title", "String").localizable().primary(),
    prop("message", "String").localizable(),
    prop("tone", "Tone"),
    prop("action", "String").localizable(),
    prop("dismissible", "Bool"),
];

/// An `EmptyState`'s `title`, its `message`, the large `glyph` above them
/// and the caption of its action (`action`, none when empty).
const EMPTY_STATE: &[WidgetProperty] = &[
    prop("title", "String").localizable().primary(),
    prop("message", "String").localizable(),
    prop("glyph", "String"),
    prop("action", "String").localizable(),
];

/// A `Timeline`'s `events`, top to bottom.
const TIMELINE: &[WidgetProperty] = &[prop("events", "List<TimelineEntry>")];

const SPINNER: &[WidgetProperty] = &[
    look("tint", "Option<Color>"),
    prop("label", "String").localizable(),
];

/// The parameters of the brush shader painting a `ShaderView`'s box.
const SHADER_VIEW: &[WidgetProperty] = &[prop("shader", "Shader")];

/// The rig a `GameViewport` sees the World through; the stage's camera
/// without one.
/// An `Image`'s raster, from `asset("…")`, or the `url` the app's image
/// loader fetches in its place, how it fills the box, and whether an
/// animated one plays.
const IMAGE: &[WidgetProperty] = &[
    prop("source", "ImageAsset").primary(),
    prop("url", "String"),
    look("fit", "ImageFit"),
    look("tint", "Option<Color>"),
    prop("animate", "Bool"),
];

/// A `Video`'s video, from `asset("…")`, or the `url` the platform's player
/// fetches in its place — a file, `https://`, an HLS playlist — how it fills
/// the box, and how it plays: paused unless `playing`, at full `volume` and
/// its own speed (`rate` 1) unless they say otherwise.
const VIDEO: &[WidgetProperty] = &[
    prop("source", "Option<VideoAsset>").primary(),
    prop("url", "String"),
    look("fit", "ImageFit"),
    look("tint", "Option<Color>"),
    two_way("playing", "Bool"),
    prop("looping", "Bool"),
    prop("muted", "Bool"),
    prop("volume", "F32"),
    prop("rate", "F32"),
    prop("controls", "Bool"),
    two_way("fullscreen", "Bool"),
];

/// A `CameraView`'s camera — the first facing as `facing` says, or the one
/// the platform names `device` — how it fills the box, whether it captures
/// (from the start unless `playing` says otherwise), and whether its picture
/// shows mirrored (a camera facing the user unless `mirror` says).
const CAMERA_VIEW: &[WidgetProperty] = &[
    prop("facing", "Option<CameraFacing>"),
    prop("device", "String"),
    look("fit", "ImageFit"),
    look("tint", "Option<Color>"),
    two_way("playing", "Bool"),
    prop("mirror", "Option<Bool>"),
];

/// An `Svg`'s scene, from `asset("…")`, and how it fills the box.
const SVG: &[WidgetProperty] = &[
    prop("source", "SvgAsset").primary(),
    look("fit", "ImageFit"),
    look("tint", "Option<Color>"),
];

/// An `Icon`'s glyph, by `name`, and the `tint` it is drawn in.
const ICON: &[WidgetProperty] = &[
    prop("name", "IconName").primary(),
    look("tint", "Option<Color>"),
];

const SELECTED: &[WidgetProperty] = &[two_way("selected", "U32")];

/// A `SegmentedControl`'s `selected` segment and the `tint` its track,
/// thumb and hairlines are inked with.
const SEGMENTED: &[WidgetProperty] = &[two_way("selected", "U32"), look("tint", "Option<Color>")];

/// Whether a `Disclosure` shows its body.
const DISCLOSURE: &[WidgetProperty] = &[two_way("expanded", "Bool")];

/// Which of an `Accordion`'s sections is open, by its place among them, or
/// none.
const ACCORDION: &[WidgetProperty] = &[two_way("open", "Option<U32>")];

/// A `Splitter`'s bar: where it stands (`at`), the `axis` its panes are laid
/// along, the `label` that names it, and the least each pane keeps across.
const SPLITTER: &[WidgetProperty] = &[
    two_way("at", "SplitAt"),
    prop("axis", "Axis"),
    prop("label", "String").localizable(),
    prop("min_lead", "Dp"),
    prop("min_trail", "Dp"),
];

/// Whether an `AdaptiveSplit` shows its detail, in front while its panes
/// stack; the narrowest size class they stand side by side at; the list's
/// width beside the detail; and how the stacked panes trade places.
const ADAPTIVE_SPLIT: &[WidgetProperty] = &[
    two_way("detail", "Bool"),
    prop("side_by_side", "SizeClass"),
    prop("list_width", "Dp"),
    look("page_transition", "PageTransition"),
];

/// The destination an `AdaptiveNavigation` shows the page of, the
/// destinations it offers, and how its pages trade places.
const ADAPTIVE_NAVIGATION: &[WidgetProperty] = &[
    two_way("selected", "U32"),
    prop("destinations", "List<NavigationDestination>"),
    look("page_transition", "PageTransition"),
];

/// How a `Dock`'s panels stand, which dragging a tab or a bar changes, and
/// the `label` that names it.
const DOCK: &[WidgetProperty] = &[
    two_way("layout", "DockLayout"),
    prop("label", "String").localizable(),
];

/// A `DockPanel`'s title: what its tab shows and what names it.
const DOCK_PANEL: &[WidgetProperty] = &[prop("title", "String").localizable().primary()];
const OPEN: &[WidgetProperty] = &[two_way("open", "Bool")];

/// Whether a `Toast` shows: it never closes itself, so its owner says.
const TOAST: &[WidgetProperty] = &[prop("open", "Bool")];

/// Whether a `Sheet` shows, the detent it rests at among its `detents`
/// (none for all of its panel), the edge it slides in from, and whether a
/// drag past its least detent dismisses it.
const SHEET: &[WidgetProperty] = &[
    two_way("open", "Bool"),
    two_way("detent", "U32"),
    based("detents", "List<MixedLength>"),
    prop("edge", "SheetEdge"),
    prop("dismissible", "Bool"),
];

/// Whether a `Popup` shows its content — its children after the first, the
/// anchor it hangs off — where against the anchor it sits (`placement`),
/// the colour of an arrow from it to the anchor's middle, none without
/// one, whether a press outside it or Escape closes it (`dismissible`), and
/// whether it is at least as wide as the anchor (`match_anchor`).
const POPUP: &[WidgetProperty] = &[
    two_way("open", "Bool"),
    prop("placement", "Placement"),
    look("arrow", "Option<Color>"),
    prop("dismissible", "Bool"),
    prop("match_anchor", "Bool"),
];

/// Which of a `Tour`'s steps shows, by its place among them, or none while
/// the walk is not running.
const TOUR: &[WidgetProperty] = &[two_way("step", "Option<U32>")];

/// A `TourStep`'s title, its bubble's name, and what it says of what it
/// holds.
const TOUR_STEP: &[WidgetProperty] = &[
    prop("title", "String").localizable().primary(),
    prop("text", "String").localizable(),
];

/// What a `Tooltip` says of its content, where it sits against it, and how
/// long the pointer rests on the content before it shows.
const TOOLTIP: &[WidgetProperty] = &[
    prop("text", "String").localizable().primary(),
    prop("placement", "Placement"),
    prop("delay", "Duration"),
];

/// Where a `Menu`'s panel sits against what it hangs off.
const MENU: &[WidgetProperty] = &[prop("placement", "Placement")];

/// A `RadialMenu`'s commands round its ring, clockwise from the top, and
/// the `label` that names the ring.
const RADIAL_MENU: &[WidgetProperty] = &[
    prop("items", "List<RadialChoice>"),
    prop("label", "String").localizable(),
];

/// What a `MenuItem` says and does: its `text`, an `&` marking its access
/// key; the `shortcut` it shows; whether a check or radio item is
/// `checked`; and whether it is a `radio` item, one of its section's.
const MENU_ITEM: &[WidgetProperty] = &[
    prop("text", "String").localizable().primary(),
    prop("shortcut", "KeyChord"),
    two_way("checked", "Bool"),
    prop("radio", "Bool"),
    prop("enabled", "Bool"),
];

/// The page a `NavigationStack` shows, and how its pages trade places.
const CURRENT: &[WidgetProperty] = &[
    two_way("current", "U32"),
    look("page_transition", "PageTransition"),
];

/// The constant width an `AdaptiveScope` classifies instead of the width its
/// parent gives it, and the direction its subtree's lines run in instead of
/// its parent's.
const ADAPTIVE_SCOPE: &[WidgetProperty] = &[
    prop("basis", "Option<MixedLength>"),
    prop("layout_direction", "Option<LayoutDirection>"),
];

/// How far an `InteractiveViewer`'s content may scale and move past its
/// bounds, and the scale a double tap zooms to (none for `None`).
const VIEWER: &[WidgetProperty] = &[
    prop("min_scale", "F32"),
    prop("max_scale", "F32"),
    prop("pan_margin", "MixedLength"),
    prop("double_tap", "Option<F32>"),
];

/// Which edges of a `SwipeRow` a full swipe runs the first action of.
const SWIPE_ROW: &[WidgetProperty] = &[prop("full_swipe", "FullSwipe")];

/// The edge of its `SwipeRow` a `SwipeActions` panel waits past.
const SWIPE_ACTIONS: &[WidgetProperty] = &[prop("edge", "SwipeEdge")];

const FOCUS_SCOPE: &[WidgetProperty] = &[prop("trap", "Bool"), prop("restore_focus", "Bool")];

const KEY_SHORTCUT: &[WidgetProperty] =
    &[prop("chord", "KeyChord"), prop("scope", "ShortcutScope")];

const VIRTUAL_LIST: &[WidgetProperty] = &[
    prop("axis", "Axis"),
    prop("estimated_extent", "MixedLength"),
    prop("overscan", "U32"),
    prop("across", "Bool"),
    prop("scroll_bars", "Bool"),
    prop("tail", "Bool"),
    prop("refreshing", "Bool"),
    prop("snap", "Snap"),
    prop("snap_inset", "MixedLength"),
    prop("page_dots", "Bool"),
    prop("pages", "Bool"),
    prop("columns", "U16"),
    prop("min_column", "MixedLength"),
    prop("masonry", "Bool"),
    prop("gap", "MixedLength"),
    prop("column_gap", "MixedLength"),
];

/// The `list.*` group a `VirtualList` provides to its rows.
static LIST_CHILD: PropertyGroup = PropertyGroup {
    prefix: "list",
    members: &[prop("full_line", "Bool")],
};

/// The `grid.*` group a `Grid` provides to its children.
static GRID_CHILD: PropertyGroup = PropertyGroup {
    prefix: "grid",
    members: &[
        prop("column", "Option<U16>"),
        prop("row", "Option<U16>"),
        prop("column_span", "U16"),
        prop("row_span", "U16"),
        prop("area", "Option<String>"),
    ],
};

/// The `stack.*` group a `Stack` provides to its children.
static STACK_CHILD: PropertyGroup = PropertyGroup {
    prefix: "stack",
    members: &[prop("align", "Option<Alignment2D>"), prop("layer", "I32")],
};

/// The `absolute.*` group an `Absolute` provides to its children.
static ABSOLUTE_CHILD: PropertyGroup = PropertyGroup {
    prefix: "absolute",
    members: &[
        based("top", "Option<MixedLength>"),
        based("bottom", "Option<MixedLength>"),
        based("start", "Option<MixedLength>"),
        based("end", "Option<MixedLength>"),
    ],
};

/// The input events every layout node takes, the end of an animation it
/// plays, and the links and files the app is asked to open.
const STANDARD_EVENTS: &[WidgetEvent] = &[
    WidgetEvent::routed("click", "ClickEvent"),
    WidgetEvent::routed("tap", "TapEvent"),
    WidgetEvent::routed("double_tap", "TapEvent"),
    WidgetEvent::routed("swipe", "SwipeEvent"),
    WidgetEvent::routed("pinch_start", "PinchEvent"),
    WidgetEvent::routed("pinch_move", "PinchEvent"),
    WidgetEvent::routed("pinch_end", "PinchEvent"),
    WidgetEvent::routed("long_press", "LongPressEvent"),
    WidgetEvent::routed("drag_start", "DragEvent"),
    WidgetEvent::routed("drag_move", "DragEvent"),
    WidgetEvent::routed("drag_end", "DragEvent"),
    WidgetEvent::routed("pointer_down", "PointerEvent"),
    WidgetEvent::routed("pointer_move", "PointerEvent"),
    WidgetEvent::routed("pointer_up", "PointerEvent"),
    WidgetEvent::routed("pointer_cancel", "PointerEvent"),
    WidgetEvent::new("hover_enter", "HoverEvent"),
    WidgetEvent::new("hover_leave", "HoverEvent"),
    WidgetEvent::routed("scroll", "ScrollEvent"),
    WidgetEvent::routed("key_down", "KeyEvent"),
    WidgetEvent::routed("key_up", "KeyEvent"),
    WidgetEvent::new("focus", "FocusEvent"),
    WidgetEvent::new("blur", "FocusEvent"),
    WidgetEvent::new("animation_end", "AnimationEnd"),
    WidgetEvent::routed("link", "LinkEvent"),
    WidgetEvent::routed("drop", "DropEvent"),
    WidgetEvent::routed("drop_enter", "DropEvent"),
    WidgetEvent::routed("drop_leave", "DropEvent"),
    WidgetEvent::routed("drop_end", "DropEnd"),
    WidgetEvent::new("open_url", "OpenUrlEvent"),
    WidgetEvent::new("open_files", "OpenFilesEvent"),
    WidgetEvent::new("app_shortcut", "AppShortcutEvent"),
];

const TOGGLE_EVENTS: &[WidgetEvent] = &[WidgetEvent::new("changed", "ToggleChanged")];
const CHIP_EVENTS: &[WidgetEvent] = &[
    WidgetEvent::new("changed", "ToggleChanged"),
    WidgetEvent::signal("removed"),
];
const SLIDER_EVENTS: &[WidgetEvent] = &[WidgetEvent::new("changed", "SliderChanged")];
const SELECTION_EVENTS: &[WidgetEvent] = &[WidgetEvent::new("changed", "SelectionChanged")];
const VALUE_RANGE_EVENTS: &[WidgetEvent] = &[WidgetEvent::new("changed", "ValueRangeChanged")];
const COLOR_EVENTS: &[WidgetEvent] = &[WidgetEvent::new("changed", "ColorChanged")];
const ROUTER_EVENTS: &[WidgetEvent] = &[WidgetEvent::new("back_requested", "BackRequest")];
const TEXT_EVENTS: &[WidgetEvent] = &[WidgetEvent::new("changed", "TextChanged")];
const NUMBER_EVENTS: &[WidgetEvent] = &[WidgetEvent::new("changed", "NumberChanged")];
const TEXT_INPUT_EVENTS: &[WidgetEvent] = &[
    WidgetEvent::new("changed", "TextChanged"),
    WidgetEvent::signal("submitted"),
];
const SELECTED_EVENTS: &[WidgetEvent] = &[WidgetEvent::new("selected_changed", "SelectionChanged")];
const CHOICE_EVENTS: &[WidgetEvent] = &[WidgetEvent::new("selected_changed", "ChoiceChanged")];
const OPENED_EVENTS: &[WidgetEvent] = &[WidgetEvent::new("changed", "ChoiceChanged")];
const SPLIT_EVENTS: &[WidgetEvent] = &[WidgetEvent::new("changed", "SplitChanged")];
const DOCK_EVENTS: &[WidgetEvent] = &[WidgetEvent::new("changed", "DockChanged")];

/// A `Markdown` or `Html` document: its `source`, which a task box it
/// toggles writes back, whether its text is `selectable`, and its body's
/// `font_size` and `color`, the theme's by default.
const DOCUMENT: &[WidgetProperty] = &[
    two_way("source", "String").primary(),
    prop("selectable", "Bool"),
    prop("font_size", "MixedLength"),
    prop("color", "Color"),
];
/// A Rust widget's change event carries its new value: the whole source.
const DOCUMENT_EVENTS: &[WidgetEvent] = &[WidgetEvent::new("changed", "String")];
/// A file tree's own: its entries, flat, each naming its folder; the keys
/// selected and the folders open, written back as the user changes them;
/// whether several can be selected; its name.
const FILE_TREE: &[WidgetProperty] = &[
    prop("entries", "List<TreeEntry>").primary(),
    two_way("selected", "List<I64>"),
    two_way("open", "List<I64>"),
    prop("multi", "Bool"),
    prop("label", "String"),
];
/// A data grid's own: its rows, each its cells' text, under its columns;
/// the rows selected, written back as the user changes them; its name.
const DATA_GRID: &[WidgetProperty] = &[
    prop("rows", "List<List<String>>").primary(),
    prop("columns", "List<GridColumn>"),
    two_way("selected", "List<I64>"),
    prop("label", "String"),
];
/// Each carries its value: the rows selected, the sort a header asked for,
/// the cell activated.
const DATA_GRID_EVENTS: &[WidgetEvent] = &[
    WidgetEvent::new("selected_changed", "List<I64>"),
    WidgetEvent::new("sorted", "GridSort"),
    WidgetEvent::new("activated", "GridCell"),
];
/// A command palette's own: its commands, whether it shows, written back
/// as it closes itself; what its empty field shows; its name.
const COMMAND_PALETTE: &[WidgetProperty] = &[
    prop("commands", "List<PaletteCommand>"),
    two_way("open", "Bool"),
    prop("placeholder", "String").localizable(),
    prop("label", "String").localizable(),
];
/// Whether it shows, as it closes itself; the id of the command run.
const COMMAND_PALETTE_EVENTS: &[WidgetEvent] = &[
    WidgetEvent::new("open_changed", "Bool"),
    WidgetEvent::new("triggered", "String"),
];
/// A hotkey editor's own: the chord it holds, written back as the user
/// records one; its name.
const HOTKEY_EDITOR: &[WidgetProperty] = &[
    two_way("chord", "Option<KeyChord>"),
    prop("label", "String").localizable(),
];
/// The chord recorded, `None` once cleared.
const HOTKEY_EDITOR_EVENTS: &[WidgetEvent] =
    &[WidgetEvent::new("chord_changed", "Option<KeyChord>")];
/// A tree select's own: its entries, flat as a file tree's; the leaf
/// chosen, written back as the user chooses one; what it shows with none;
/// its name.
const TREE_SELECT: &[WidgetProperty] = &[
    prop("entries", "List<TreeEntry>"),
    two_way("selected", "Option<I64>"),
    prop("placeholder", "String").localizable(),
    prop("label", "String").localizable(),
];
/// The key of the leaf chosen.
const TREE_SELECT_EVENTS: &[WidgetEvent] = &[WidgetEvent::new("selected_changed", "Option<I64>")];
/// A transfer's own: its items; those on the right, by their place among
/// the items, written back as the user moves them; its lists' titles.
const TRANSFER: &[WidgetProperty] = &[
    prop("items", "List<String>").primary(),
    two_way("right", "List<I64>"),
    prop("left_title", "String").localizable(),
    prop("right_title", "String").localizable(),
];
/// The items on the right after a move.
const TRANSFER_EVENTS: &[WidgetEvent] = &[WidgetEvent::new("right_changed", "List<I64>")];
/// A property inspector's own: its properties, written back as each is
/// edited; the width of its names' column.
const PROPERTY_INSPECTOR: &[WidgetProperty] = &[
    two_way("properties", "List<InspectorProperty>"),
    prop("name_width", "Dp"),
];
/// The properties after an edit, and the edit alone.
const PROPERTY_INSPECTOR_EVENTS: &[WidgetEvent] = &[
    WidgetEvent::new("properties_changed", "List<InspectorProperty>"),
    WidgetEvent::new("edited", "PropertyEdit"),
];
/// A waveform's own: the samples it draws the envelope of; how much has
/// played, written back as the user seeks; whether a press or a key
/// seeks; its bars' width and gap (none for a filled envelope); its
/// played part's tint; its name.
const WAVEFORM: &[WidgetProperty] = &[
    prop("samples", "List<F32>").primary(),
    two_way("played", "F32"),
    prop("seekable", "Bool"),
    prop("bar", "Dp"),
    prop("gap", "Dp"),
    prop("tint", "Option<Color>"),
    prop("label", "String").localizable(),
];
/// Where a seek went, `0` to `1`.
const WAVEFORM_EVENTS: &[WidgetEvent] = &[WidgetEvent::new("played_changed", "F32")];
/// A voice wave's own: the level it hears, `0` to `1`; its bars; their
/// tint; its name.
const VOICE_WAVE: &[WidgetProperty] = &[
    prop("level", "F32").primary(),
    prop("bars", "U16"),
    prop("tint", "Option<Color>"),
    prop("label", "String").localizable(),
];
/// Each carries its new value: the keys selected, the folders open, the
/// file opened, the folder whose entries are asked for.
const FILE_TREE_EVENTS: &[WidgetEvent] = &[
    WidgetEvent::new("selected_changed", "List<I64>"),
    WidgetEvent::new("open_changed", "List<I64>"),
    WidgetEvent::new("activated", "I64"),
    WidgetEvent::new("load", "I64"),
];
const TOUR_EVENTS: &[WidgetEvent] = &[
    WidgetEvent::new("changed", "ChoiceChanged"),
    WidgetEvent::signal("ended"),
];
const CHOSEN_EVENTS: &[WidgetEvent] = &[WidgetEvent::new("changed", "ChosenChanged")];
const TAGS_EVENTS: &[WidgetEvent] = &[WidgetEvent::new("changed", "TagsChanged")];
const DATE_EVENTS: &[WidgetEvent] = &[WidgetEvent::new("changed", "DateChanged")];
const TIME_EVENTS: &[WidgetEvent] = &[WidgetEvent::new("changed", "TimeChanged")];
const RANGE_EVENTS: &[WidgetEvent] = &[WidgetEvent::new("changed", "DateRangeChanged")];
const CURRENT_EVENTS: &[WidgetEvent] = &[WidgetEvent::new("current_changed", "SelectionChanged")];
const SHEET_EVENTS: &[WidgetEvent] = &[
    WidgetEvent::new("changed", "ToggleChanged"),
    WidgetEvent::new("detent_changed", "SelectionChanged"),
];
/// A viewer's: its content zoomed or panned.
const VIEWER_EVENTS: &[WidgetEvent] = &[WidgetEvent::new("zoom_changed", "ZoomChanged")];
const SCROLL_EVENTS: &[WidgetEvent] = &[
    WidgetEvent::new("scroll_changed", "ScrollChanged"),
    WidgetEvent::signal("refresh"),
    WidgetEvent::new("snap_changed", "SelectionChanged"),
    WidgetEvent::new("reordered", "ReorderEvent"),
];
const VIRTUAL_LIST_EVENTS: &[WidgetEvent] = &[
    WidgetEvent::new("visible_range_changed", "VisibleRange"),
    WidgetEvent::signal("refresh"),
    WidgetEvent::new("snap_changed", "SelectionChanged"),
    WidgetEvent::new("reordered", "ReorderEvent"),
];
/// A flex list's rows carried elsewhere by their handles.
const REORDER_EVENTS: &[WidgetEvent] = &[WidgetEvent::new("reordered", "ReorderEvent")];
const SWIPE_ROW_EVENTS: &[WidgetEvent] = &[WidgetEvent::new("full_swiped", "FullSwipeEvent")];
const KEY_SHORTCUT_EVENTS: &[WidgetEvent] = &[WidgetEvent::signal("triggered")];
/// An empty state's or a split button's: its action was pressed.
const ACTION_EVENTS: &[WidgetEvent] = &[WidgetEvent::signal("triggered")];
/// A banner's: its action was pressed, or its close button.
const NOTICE_EVENTS: &[WidgetEvent] = &[
    WidgetEvent::signal("triggered"),
    WidgetEvent::signal("removed"),
];
/// A menu item's: it was picked, and a check or radio item's new state.
const MENU_ITEM_EVENTS: &[WidgetEvent] = &[
    WidgetEvent::signal("triggered"),
    WidgetEvent::new("changed", "ToggleChanged"),
];
/// An image's source loading.
const LOAD_EVENTS: &[WidgetEvent] = &[
    WidgetEvent::new("loaded", "SizeDp"),
    WidgetEvent::signal("failed"),
];

/// A video's: its playing stopped at its end or started again, where it is
/// as it plays, and its end.
const VIDEO_EVENTS: &[WidgetEvent] = &[
    WidgetEvent::new("playing_changed", "Bool"),
    WidgetEvent::new("fullscreen_changed", "Bool"),
    WidgetEvent::new("progress", "VideoProgress"),
    WidgetEvent::signal("ended"),
];

/// A camera view's: its capturing stopped or started.
const CAMERA_EVENTS: &[WidgetEvent] = &[WidgetEvent::new("playing_changed", "Bool")];

/// Any number of children, in the default slot `children`.
const CHILDREN: &[WidgetSlot] = &[WidgetSlot::default("children", SlotCardinality::Many)];

/// At most one child, in the default slot `content`.
const CONTENT: &[WidgetSlot] = &[WidgetSlot::default("content", SlotCardinality::Optional)];

/// A layout node with `own` properties, the common ones and the standard
/// events.
const fn layout(
    name: &'static str,
    node: WidgetNode,
    properties: &'static [&'static [WidgetProperty]],
) -> NativeWidget {
    NativeWidget::new(name, node)
        .properties(properties)
        .groups(GROUPS)
        .events(&[STANDARD_EVENTS])
        .migratable(MigratableState::FOCUS.with(MigratableState::ANIMATION))
}

/// The box a Rust widget is besides its own properties and events: a node's
/// layout, transform, focus and drag properties, its `semantics.*` and
/// `transition.*` groups and the standard events.
pub static RUST_BOX: NativeWidget = layout("", WidgetNode::Stack, &[LAYOUT, TRANSFORM, FOCUS]);

const ROW: WidgetNode = WidgetNode::Flex(FlexAxis::Row);
const COLUMN: WidgetNode = WidgetNode::Flex(FlexAxis::Column);
const FLEX_NODE: WidgetNode = WidgetNode::Flex(FlexAxis::Property);

/// What every user-component node takes on top of its inputs, events and
/// slots: the common properties and groups and the standard events.
pub static COMPONENT: NativeWidget =
    layout("Component", WidgetNode::Leaf, &[LAYOUT, TRANSFORM, FOCUS]);

/// The standard widgets, in declaration order.
pub const STANDARD: &[NativeWidget] = &[
    layout("Row", ROW, &[FLEX, LAYOUT, TRANSFORM, FOCUS])
        .events(&[REORDER_EVENTS, STANDARD_EVENTS])
        .slots(CHILDREN),
    layout("Column", COLUMN, &[FLEX, LAYOUT, TRANSFORM, FOCUS])
        .events(&[REORDER_EVENTS, STANDARD_EVENTS])
        .slots(CHILDREN),
    layout(
        "Flex",
        FLEX_NODE,
        &[FLEX, FLEX_AXIS, LAYOUT, TRANSFORM, FOCUS],
    )
    .slots(CHILDREN),
    layout(
        "AdaptiveScope",
        WidgetNode::AdaptiveScope,
        &[ADAPTIVE_SCOPE, FLEX, LAYOUT, TRANSFORM, FOCUS],
    )
    .slots(CHILDREN),
    layout(
        "SafeArea",
        WidgetNode::SafeArea,
        &[FLEX, LAYOUT, TRANSFORM, FOCUS],
    )
    .slots(CHILDREN),
    layout(
        "KeyboardAvoiding",
        WidgetNode::KeyboardAvoiding,
        &[FLEX, LAYOUT, TRANSFORM, FOCUS],
    )
    .slots(CHILDREN),
    layout("BlurView", COLUMN, &[FLEX, LAYOUT, TRANSFORM, FOCUS]).slots(CHILDREN),
    layout(
        "Wrap",
        WidgetNode::Wrap,
        &[FLEX, WRAP, LAYOUT, TRANSFORM, FOCUS],
    )
    .slots(CHILDREN),
    layout("Grid", WidgetNode::Grid, &[GRID, LAYOUT, TRANSFORM, FOCUS])
        .provides(&GRID_CHILD)
        .slots(CHILDREN),
    layout(
        "Stack",
        WidgetNode::Stack,
        &[STACK, LAYOUT, TRANSFORM, FOCUS],
    )
    .provides(&STACK_CHILD)
    .slots(CHILDREN),
    layout(
        "Absolute",
        WidgetNode::Absolute,
        &[LAYOUT, TRANSFORM, FOCUS],
    )
    .provides(&ABSOLUTE_CHILD)
    .slots(CHILDREN),
    // A component the GPU renderer draws where a target splits the view
    // between the page's DOM and the renderer (`web-hybrid`); a stack of
    // that one child everywhere else.
    layout(
        "Island",
        WidgetNode::Stack,
        &[STACK, LAYOUT, TRANSFORM, FOCUS],
    )
    .provides(&STACK_CHILD)
    .slots(CONTENT),
    layout(
        "InteractiveViewer",
        WidgetNode::Stack,
        &[VIEWER, LAYOUT, TRANSFORM, FOCUS],
    )
    .events(&[VIEWER_EVENTS, STANDARD_EVENTS])
    .slots(CONTENT)
    .interactive(),
    layout(
        "SwipeRow",
        WidgetNode::Stack,
        &[SWIPE_ROW, LAYOUT, TRANSFORM, FOCUS],
    )
    .events(&[SWIPE_ROW_EVENTS, STANDARD_EVENTS])
    .slots(CHILDREN),
    layout(
        "SwipeActions",
        ROW,
        &[SWIPE_ACTIONS, FLEX, LAYOUT, TRANSFORM, FOCUS],
    )
    .slots(CHILDREN),
    layout(
        "DragPreview",
        WidgetNode::Stack,
        &[STACK, LAYOUT, TRANSFORM, FOCUS],
    )
    .provides(&STACK_CHILD)
    .slots(CHILDREN),
    layout(
        "ReorderHandle",
        WidgetNode::Stack,
        &[STACK, LAYOUT, TRANSFORM, FOCUS],
    )
    .provides(&STACK_CHILD)
    .slots(CHILDREN)
    .interactive(),
    layout(
        "Scroll",
        WidgetNode::Scroll,
        &[SCROLL, LAYOUT, TRANSFORM, FOCUS],
    )
    .events(&[SCROLL_EVENTS, STANDARD_EVENTS])
    .slots(CONTENT)
    .migratable(MigratableState::SCROLL),
    NativeWidget::new("Fragment", WidgetNode::Fragment).slots(CHILDREN),
    layout(
        "Text",
        WidgetNode::Leaf,
        &[TEXT, SPANS, TEXT_STYLE, LAYOUT, TRANSFORM, FOCUS],
    ),
    layout(
        "LinkLabel",
        WidgetNode::Leaf,
        &[TEXT, LINK, TEXT_STYLE, LAYOUT, TRANSFORM, FOCUS],
    ),
    // Built in Rust: the facade implements them.
    NativeWidget::rust("Markdown")
        .properties(&[DOCUMENT])
        .events(&[DOCUMENT_EVENTS]),
    NativeWidget::rust("Html")
        .properties(&[DOCUMENT])
        .events(&[DOCUMENT_EVENTS]),
    NativeWidget::rust("FileTree")
        .properties(&[FILE_TREE])
        .events(&[FILE_TREE_EVENTS]),
    NativeWidget::rust("DataGrid")
        .properties(&[DATA_GRID])
        .events(&[DATA_GRID_EVENTS]),
    NativeWidget::rust("CommandPalette")
        .properties(&[COMMAND_PALETTE])
        .events(&[COMMAND_PALETTE_EVENTS]),
    NativeWidget::rust("HotkeyEditor")
        .properties(&[HOTKEY_EDITOR])
        .events(&[HOTKEY_EDITOR_EVENTS]),
    NativeWidget::rust("TreeSelect")
        .properties(&[TREE_SELECT])
        .events(&[TREE_SELECT_EVENTS]),
    NativeWidget::rust("Transfer")
        .properties(&[TRANSFER])
        .events(&[TRANSFER_EVENTS]),
    NativeWidget::rust("PropertyInspector")
        .properties(&[PROPERTY_INSPECTOR])
        .events(&[PROPERTY_INSPECTOR_EVENTS]),
    NativeWidget::rust("Waveform")
        .properties(&[WAVEFORM])
        .events(&[WAVEFORM_EVENTS]),
    NativeWidget::rust("VoiceWave").properties(&[VOICE_WAVE]),
    layout(
        "TextInput",
        WidgetNode::Leaf,
        &[TEXT_INPUT, TEXT_STYLE, LAYOUT, TRANSFORM, FOCUS],
    )
    .events(&[TEXT_INPUT_EVENTS, STANDARD_EVENTS])
    .migratable(MigratableState::SELECTION)
    .interactive(),
    layout(
        "NumberField",
        WidgetNode::Leaf,
        &[NUMBER_FIELD, TEXT_STYLE, LAYOUT, TRANSFORM, FOCUS],
    )
    .events(&[NUMBER_EVENTS, STANDARD_EVENTS])
    .migratable(MigratableState::SELECTION)
    .interactive(),
    layout(
        "Button",
        WidgetNode::Leaf,
        &[TEXT, TEXT_STYLE, LAYOUT, TRANSFORM, FOCUS],
    )
    .interactive(),
    // A split button's `MenuItem`s and `Separator`s are the menu its
    // chevron opens; its parts are the framework's.
    layout(
        "SplitButton",
        WidgetNode::Stack,
        &[TEXT, LAYOUT, TRANSFORM, FOCUS],
    )
    .events(&[ACTION_EVENTS, STANDARD_EVENTS])
    .slots(CHILDREN)
    .interactive(),
    layout("SpeedDial", COLUMN, &[SPEED_DIAL, LAYOUT, TRANSFORM, FOCUS])
        .events(&[SELECTED_EVENTS, STANDARD_EVENTS])
        .interactive(),
    layout("Toolbar", COLUMN, &[TOOLBAR, LAYOUT, TRANSFORM, FOCUS])
        .events(&[SELECTED_EVENTS, STANDARD_EVENTS])
        .interactive(),
    layout(
        "Toggle",
        WidgetNode::Leaf,
        &[CHECK, LAYOUT, TRANSFORM, FOCUS],
    )
    .events(&[TOGGLE_EVENTS, STANDARD_EVENTS])
    .interactive(),
    layout(
        "CheckBox",
        WidgetNode::Leaf,
        &[CHECK, LAYOUT, TRANSFORM, FOCUS],
    )
    .events(&[TOGGLE_EVENTS, STANDARD_EVENTS])
    .interactive(),
    layout(
        "Chip",
        WidgetNode::Leaf,
        &[CHIP, TEXT_STYLE, LAYOUT, TRANSFORM, FOCUS],
    )
    .events(&[CHIP_EVENTS, STANDARD_EVENTS])
    .interactive(),
    layout(
        "Stepper",
        WidgetNode::Leaf,
        &[STEPPER, LAYOUT, TRANSFORM, FOCUS],
    )
    .events(&[NUMBER_EVENTS, STANDARD_EVENTS])
    .interactive(),
    layout(
        "Slider",
        WidgetNode::Leaf,
        &[SLIDER, LAYOUT, TRANSFORM, FOCUS],
    )
    .events(&[SLIDER_EVENTS, STANDARD_EVENTS])
    .interactive(),
    layout("Knob", WidgetNode::Leaf, &[KNOB, LAYOUT, TRANSFORM, FOCUS])
        .events(&[SLIDER_EVENTS, STANDARD_EVENTS])
        .interactive(),
    // Their parts are the framework's: they take no children.
    layout(
        "RangeSlider",
        COLUMN,
        &[RANGE_SLIDER, LAYOUT, TRANSFORM, FOCUS],
    )
    .events(&[VALUE_RANGE_EVENTS, STANDARD_EVENTS])
    .interactive(),
    layout("Rating", COLUMN, &[RATING, LAYOUT, TRANSFORM, FOCUS])
        .events(&[SELECTION_EVENTS, STANDARD_EVENTS])
        .interactive(),
    layout(
        "Pagination",
        COLUMN,
        &[PAGINATION, LAYOUT, TRANSFORM, FOCUS],
    )
    .events(&[CURRENT_EVENTS, STANDARD_EVENTS])
    .interactive(),
    layout(
        "Breadcrumb",
        COLUMN,
        &[BREADCRUMB, LAYOUT, TRANSFORM, FOCUS],
    )
    .events(&[SELECTED_EVENTS, STANDARD_EVENTS])
    .interactive(),
    layout("ComboBox", COLUMN, &[COMBO_BOX, LAYOUT, TRANSFORM, FOCUS])
        .events(&[TEXT_EVENTS, STANDARD_EVENTS])
        .interactive(),
    layout("Select", COLUMN, &[SELECT, LAYOUT, TRANSFORM, FOCUS])
        .events(&[CHOICE_EVENTS, STANDARD_EVENTS])
        .interactive(),
    layout(
        "MultiSelect",
        COLUMN,
        &[MULTI_SELECT, LAYOUT, TRANSFORM, FOCUS],
    )
    .events(&[CHOSEN_EVENTS, STANDARD_EVENTS])
    .interactive(),
    layout("TagField", COLUMN, &[TAG_FIELD, LAYOUT, TRANSFORM, FOCUS])
        .events(&[TAGS_EVENTS, STANDARD_EVENTS])
        .interactive(),
    layout("Calendar", COLUMN, &[CALENDAR, LAYOUT, TRANSFORM, FOCUS])
        .events(&[DATE_EVENTS, STANDARD_EVENTS])
        .interactive(),
    layout(
        "DatePicker",
        COLUMN,
        &[DATE_PICKER, LAYOUT, TRANSFORM, FOCUS],
    )
    .events(&[DATE_EVENTS, STANDARD_EVENTS])
    .interactive(),
    layout(
        "TimePicker",
        COLUMN,
        &[TIME_PICKER, LAYOUT, TRANSFORM, FOCUS],
    )
    .events(&[TIME_EVENTS, STANDARD_EVENTS])
    .interactive(),
    layout(
        "WheelPicker",
        COLUMN,
        &[WHEEL_PICKER, LAYOUT, TRANSFORM, FOCUS],
    )
    .events(&[SELECTED_EVENTS, STANDARD_EVENTS])
    .interactive(),
    layout(
        "RangeCalendar",
        COLUMN,
        &[RANGE_CALENDAR, LAYOUT, TRANSFORM, FOCUS],
    )
    .events(&[RANGE_EVENTS, STANDARD_EVENTS])
    .interactive(),
    layout(
        "DateRangePicker",
        COLUMN,
        &[DATE_RANGE_PICKER, LAYOUT, TRANSFORM, FOCUS],
    )
    .events(&[RANGE_EVENTS, STANDARD_EVENTS])
    .interactive(),
    layout(
        "SearchField",
        COLUMN,
        &[SEARCH_FIELD, LAYOUT, TRANSFORM, FOCUS],
    )
    .events(&[TEXT_INPUT_EVENTS, STANDARD_EVENTS])
    .interactive(),
    layout("CodeField", COLUMN, &[CODE_FIELD, LAYOUT, TRANSFORM, FOCUS])
        .events(&[TEXT_INPUT_EVENTS, STANDARD_EVENTS])
        .interactive(),
    layout(
        "ColorPicker",
        COLUMN,
        &[COLOR_PICKER, LAYOUT, TRANSFORM, FOCUS],
    )
    .events(&[COLOR_EVENTS, STANDARD_EVENTS])
    .interactive(),
    layout("RouterView", COLUMN, &[ROUTER, LAYOUT, TRANSFORM, FOCUS])
        .fills()
        .events(&[ROUTER_EVENTS, STANDARD_EVENTS]),
    layout(
        "Image",
        WidgetNode::Leaf,
        &[IMAGE, LAYOUT, TRANSFORM, FOCUS],
    )
    .events(&[LOAD_EVENTS, STANDARD_EVENTS]),
    layout("Svg", WidgetNode::Leaf, &[SVG, LAYOUT, TRANSFORM, FOCUS])
        .events(&[LOAD_EVENTS, STANDARD_EVENTS]),
    layout("Icon", WidgetNode::Leaf, &[ICON, LAYOUT, TRANSFORM, FOCUS]),
    layout(
        "Video",
        WidgetNode::Leaf,
        &[VIDEO, LAYOUT, TRANSFORM, FOCUS],
    )
    .events(&[VIDEO_EVENTS, LOAD_EVENTS, STANDARD_EVENTS]),
    layout(
        "CameraView",
        WidgetNode::Leaf,
        &[CAMERA_VIEW, LAYOUT, TRANSFORM, FOCUS],
    )
    .events(&[CAMERA_EVENTS, LOAD_EVENTS, STANDARD_EVENTS]),
    layout(
        "ProgressBar",
        WidgetNode::Leaf,
        &[PROGRESS, LAYOUT, TRANSFORM, FOCUS],
    ),
    layout(
        "ProgressRing",
        WidgetNode::Leaf,
        &[PROGRESS, LAYOUT, TRANSFORM, FOCUS],
    ),
    layout(
        "Spinner",
        WidgetNode::Leaf,
        &[SPINNER, LAYOUT, TRANSFORM, FOCUS],
    ),
    layout("Skeleton", COLUMN, &[SKELETON, LAYOUT, TRANSFORM]),
    layout(
        "Placeholder",
        WidgetNode::Stack,
        &[PLACEHOLDER, LAYOUT, TRANSFORM],
    )
    .events(&[STANDARD_EVENTS])
    .slots(CHILDREN),
    layout("Banner", COLUMN, &[BANNER, LAYOUT, TRANSFORM, FOCUS])
        .events(&[NOTICE_EVENTS, STANDARD_EVENTS]),
    layout(
        "EmptyState",
        COLUMN,
        &[EMPTY_STATE, LAYOUT, TRANSFORM, FOCUS],
    )
    .events(&[ACTION_EVENTS, STANDARD_EVENTS]),
    layout("Timeline", COLUMN, &[TIMELINE, LAYOUT, TRANSFORM, FOCUS]),
    layout(
        "Badge",
        WidgetNode::Leaf,
        &[BADGE, TEXT_STYLE, LAYOUT, TRANSFORM, FOCUS],
    ),
    layout(
        "Avatar",
        WidgetNode::Leaf,
        &[AVATAR, TEXT_STYLE, LAYOUT, TRANSFORM, FOCUS],
    ),
    layout(
        "LevelMeter",
        WidgetNode::Leaf,
        &[LEVEL_METER, LAYOUT, TRANSFORM, FOCUS],
    ),
    layout(
        "NeedleMeter",
        WidgetNode::Leaf,
        &[NEEDLE_METER, LAYOUT, TRANSFORM, FOCUS],
    ),
    layout(
        "QrCode",
        WidgetNode::Leaf,
        &[QR_CODE, LAYOUT, TRANSFORM, FOCUS],
    ),
    layout(
        "ShaderView",
        WidgetNode::Leaf,
        &[SHADER_VIEW, LAYOUT, TRANSFORM, FOCUS],
    ),
    layout("Tabs", ROW, &[SELECTED, LAYOUT, TRANSFORM, FOCUS])
        .events(&[SELECTED_EVENTS, STANDARD_EVENTS])
        .slots(CHILDREN)
        .migratable(
            MigratableState::FOCUS
                .with(MigratableState::ANIMATION)
                .with(MigratableState::ACTIVE_CHILD),
        )
        .interactive(),
    layout(
        "NavigationStack",
        WidgetNode::Stack,
        &[CURRENT, STACK, LAYOUT, TRANSFORM, FOCUS],
    )
    .provides(&STACK_CHILD)
    .events(&[CURRENT_EVENTS, STANDARD_EVENTS])
    .slots(CHILDREN)
    .migratable(
        MigratableState::FOCUS
            .with(MigratableState::ANIMATION)
            .with(MigratableState::ACTIVE_CHILD),
    )
    .interactive(),
    layout(
        "Disclosure",
        COLUMN,
        &[DISCLOSURE, FLEX, LAYOUT, TRANSFORM, FOCUS],
    )
    .events(&[TOGGLE_EVENTS, STANDARD_EVENTS])
    .slots(CHILDREN)
    .interactive(),
    layout(
        "Accordion",
        COLUMN,
        &[ACCORDION, FLEX, LAYOUT, TRANSFORM, FOCUS],
    )
    .events(&[OPENED_EVENTS, STANDARD_EVENTS])
    .slots(CHILDREN)
    .interactive(),
    layout("Splitter", ROW, &[SPLITTER, LAYOUT, TRANSFORM, FOCUS])
        .events(&[SPLIT_EVENTS, STANDARD_EVENTS])
        .slots(CHILDREN)
        .interactive(),
    layout(
        "AdaptiveSplit",
        ROW,
        &[ADAPTIVE_SPLIT, LAYOUT, TRANSFORM, FOCUS],
    )
    .events(&[TOGGLE_EVENTS, STANDARD_EVENTS])
    .slots(CHILDREN)
    .interactive(),
    layout(
        "AdaptiveNavigation",
        COLUMN,
        &[ADAPTIVE_NAVIGATION, LAYOUT, TRANSFORM, FOCUS],
    )
    .events(&[SELECTED_EVENTS, STANDARD_EVENTS])
    .slots(CHILDREN)
    .interactive(),
    layout("Dock", WidgetNode::Stack, &[DOCK, LAYOUT, TRANSFORM, FOCUS])
        .events(&[DOCK_EVENTS, STANDARD_EVENTS])
        .slots(CHILDREN)
        .interactive(),
    layout("DockPanel", COLUMN, &[DOCK_PANEL, FLEX, LAYOUT, TRANSFORM])
        .events(&[STANDARD_EVENTS])
        .slots(CHILDREN),
    layout(
        "Modal",
        WidgetNode::Stack,
        &[OPEN, STACK, LAYOUT, TRANSFORM, FOCUS],
    )
    .provides(&STACK_CHILD)
    .events(&[TOGGLE_EVENTS, STANDARD_EVENTS])
    .slots(CHILDREN)
    .interactive(),
    layout(
        "Sheet",
        WidgetNode::Stack,
        &[SHEET, STACK, LAYOUT, TRANSFORM, FOCUS],
    )
    .provides(&STACK_CHILD)
    .events(&[SHEET_EVENTS, STANDARD_EVENTS])
    .slots(CHILDREN)
    .interactive(),
    layout(
        "Toast",
        WidgetNode::Stack,
        &[TOAST, STACK, LAYOUT, TRANSFORM, FOCUS],
    )
    .provides(&STACK_CHILD)
    .events(&[STANDARD_EVENTS])
    .slots(CHILDREN),
    layout(
        "Popup",
        WidgetNode::Stack,
        &[POPUP, LAYOUT, TRANSFORM, FOCUS],
    )
    .events(&[TOGGLE_EVENTS, STANDARD_EVENTS])
    .slots(CHILDREN),
    layout("Tooltip", WidgetNode::Stack, &[TOOLTIP, LAYOUT, TRANSFORM])
        .events(&[STANDARD_EVENTS])
        .slots(CHILDREN),
    layout("Tour", COLUMN, &[TOUR, FLEX, LAYOUT, TRANSFORM])
        .events(&[TOUR_EVENTS, STANDARD_EVENTS])
        .slots(CHILDREN),
    layout(
        "TourStep",
        WidgetNode::Stack,
        &[TOUR_STEP, LAYOUT, TRANSFORM],
    )
    .events(&[STANDARD_EVENTS])
    .slots(CHILDREN),
    // Menus: what a `Menu` or `ContextMenu` holds besides its `MenuItem`s
    // and `Separator`s is what it opens on; an item's own items are its
    // submenu, and a `MenuBar`'s items are its titles.
    layout("Menu", WidgetNode::Stack, &[MENU, LAYOUT, TRANSFORM])
        .events(&[STANDARD_EVENTS])
        .slots(CHILDREN),
    layout("ContextMenu", WidgetNode::Stack, &[LAYOUT, TRANSFORM])
        .events(&[STANDARD_EVENTS])
        .slots(CHILDREN),
    // A `RadialMenu`'s children are what a secondary or a long press opens
    // its ring on; the command picked is reported by its place.
    layout(
        "RadialMenu",
        WidgetNode::Stack,
        &[RADIAL_MENU, LAYOUT, TRANSFORM],
    )
    .events(&[SELECTED_EVENTS, STANDARD_EVENTS])
    .slots(CHILDREN),
    layout("MenuItem", WidgetNode::Stack, &[MENU_ITEM])
        .events(&[MENU_ITEM_EVENTS])
        .slots(CHILDREN),
    layout("Separator", WidgetNode::Leaf, &[]),
    layout("MenuBar", ROW, &[LAYOUT, TRANSFORM])
        .events(&[STANDARD_EVENTS])
        .slots(CHILDREN),
    layout(
        "RadioGroup",
        COLUMN,
        &[SELECTED, FLEX, LAYOUT, TRANSFORM, FOCUS],
    )
    .events(&[SELECTED_EVENTS, STANDARD_EVENTS])
    .slots(CHILDREN)
    .interactive(),
    layout(
        "SegmentedControl",
        ROW,
        &[SEGMENTED, LAYOUT, TRANSFORM, FOCUS],
    )
    .events(&[SELECTED_EVENTS, STANDARD_EVENTS])
    .slots(CHILDREN)
    .interactive(),
    layout(
        "FocusScope",
        COLUMN,
        &[FOCUS_SCOPE, LAYOUT, TRANSFORM, FOCUS],
    )
    .events(&[])
    .slots(CHILDREN),
    layout(
        "KeyShortcut",
        WidgetNode::Leaf,
        &[KEY_SHORTCUT, LAYOUT, TRANSFORM, FOCUS],
    )
    .events(&[KEY_SHORTCUT_EVENTS]),
    // A self-drawn title bar's pieces: the room the system's window buttons
    // take, and a band that drags the window.
    layout(
        "SystemButtonsRoom",
        WidgetNode::Leaf,
        &[LAYOUT, TRANSFORM, FOCUS],
    ),
    layout(
        "WindowDragArea",
        WidgetNode::Leaf,
        &[LAYOUT, TRANSFORM, FOCUS],
    )
    .fills(),
    layout(
        "VirtualList",
        WidgetNode::VirtualList,
        &[VIRTUAL_LIST, LAYOUT, TRANSFORM, FOCUS],
    )
    .provides(&LIST_CHILD)
    .events(&[VIRTUAL_LIST_EVENTS, STANDARD_EVENTS])
    .slots(CHILDREN),
];
