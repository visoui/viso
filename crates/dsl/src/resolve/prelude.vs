// The standard types every module sees without an import: input geometry and state,
// the payloads of the standard events, the payloads of the built-in widget events and
// the adaptive environment a view reads as `env`.
// A module's own declarations and its imports shadow these names.

export record Point { x: Dp; y: Dp }
// A point of a box as fractions of it: `(0, 0)` its top-left corner,
// `(1, 1)` its bottom-right.
export record UnitPoint { x: F32 = 0.5; y: F32 = 0.5 }
export record Offset { x: MixedLength = 0dp; y: MixedLength = 0dp }
impl Offset {
    fn zero() -> Offset { Offset {} }
}
export record SizeDp { width: Dp; height: Dp }

export record Modifiers { shift: Bool; control: Bool; alt: Bool; logo: Bool }

export enum PointerButton { primary; secondary; middle }
export record PointerButtons { primary: Bool; secondary: Bool; middle: Bool }
export enum PointerKind { mouse; touch; pen }

export enum Key {
    char(Char)
    enter
    escape
    tab
    backspace
    delete
    space
    arrow_up
    arrow_down
    arrow_left
    arrow_right
    home
    end
    page_up
    page_down
    function(U8)
    unidentified
}

export record KeyChord {
    key: Key
    primary: Bool = false
    shift: Bool = false
    alt: Bool = false
    control: Bool = false
}
export enum ShortcutScope { parent; window }

export record ClickEvent { position: Option<Point>; modifiers: Modifiers }
export record TapEvent { position: Point; pointer_kind: PointerKind }
export record LongPressEvent { position: Point; pointer_kind: PointerKind }
// `velocity` is how fast the pointer moves, per second; at `drag_end`, how
// fast it lifted.
export record DragEvent { position: Point; delta: Offset; total: Offset; velocity: Offset }
export enum SwipeDirection { left; right; up; down }
export record SwipeEvent { direction: SwipeDirection; position: Point; velocity: Offset }
// `scale` and `rotation` (clockwise) since the fingers landed, `*_delta` and
// `pan` (the focal point's travel) since the last sample.
export record PinchEvent {
    position: Point
    scale: F32
    rotation: Angle
    scale_delta: F32
    rotation_delta: Angle
    pan: Offset
}
export record PointerEvent {
    position: Point
    button: PointerButton
    buttons: PointerButtons
    pointer_kind: PointerKind
    modifiers: Modifiers
}
export record HoverEvent { position: Point; pointer_kind: PointerKind }
export record ScrollEvent { delta: Offset; modifiers: Modifiers }
export record KeyEvent { key: Key; repeat: Bool; modifiers: Modifiers }
export record FocusEvent { focus_visible: Bool }
export record ScrollChanged { offset: Offset; viewport: SizeDp; content: SizeDp }
export record ZoomChanged { scale: F32; pan: Offset }
export record VisibleRange { first: U64; last: U64; count: U64 }
// An edge of a `SwipeRow`, the way it reads, and which edges a full swipe
// runs the first action of.
export enum SwipeEdge { leading; trailing }
export enum FullSwipe { none; leading; trailing; both }
export record FullSwipeEvent { edge: SwipeEdge }
export record ReorderEvent { from: U32; to: U32 }
// The edge of the surface a `Sheet` slides in from.
export enum SheetEdge { bottom; top; leading; trailing }
// Where a `Popup`'s content or a `Tooltip` sits against what it hangs off:
// the side, then where along it the two line up, the middle unless named.
export enum Placement {
    bottom; bottom_start; bottom_end
    top; top_start; top_end
    leading; leading_start; leading_end
    trailing; trailing_start; trailing_end
}
// What a drop does with the data it takes. A `DropEvent`'s `kind` is the
// index among the target's `drop_accepts` of the kind it takes the data as;
// `text` is that kind's text, `files` the paths of `"files"`.
export enum DropOperation { move; copy; link }
export record DropEvent {
    position: Point
    kind: U32
    text: String
    files: List<String>
    operation: DropOperation
}
// How a drag of a node's data ended: what the target it was dropped on did,
// none for data put back.
export record DropEnd { operation: Option<DropOperation> }
// Where a `Video` is, how long it plays (none for a live stream or before it
// is ready), whether it plays and whether it waits for data to play on.
export record VideoProgress {
    position: Duration
    duration: Option<Duration>
    playing: Bool
    waiting: Bool
}

// How a move's progress follows its time: Penner's curves accelerating
// (`in_*`), decelerating (`out_*`) or both, `ease_*` the cubic ones, a CSS
// cubic Bézier through two control points, and a spring of stiffness,
// damping and mass, which takes the time it takes in place of the duration;
// `spring_response` is that spring by the seconds it would swing once
// undamped and how much it bounces, `0` none, up toward `1` more, below `0`
// creeping.
export enum Easing {
    linear
    ease_in
    ease_out
    ease_in_out
    in_quad
    out_quad
    in_out_quad
    in_cubic
    out_cubic
    in_out_cubic
    in_quart
    out_quart
    in_out_quart
    in_quint
    out_quint
    in_out_quint
    in_sine
    out_sine
    in_out_sine
    in_expo
    out_expo
    in_out_expo
    in_circ
    out_circ
    in_out_circ
    in_back
    out_back
    in_out_back
    in_elastic
    out_elastic
    in_out_elastic
    in_bounce
    out_bounce
    in_out_bounce
    cubic_bezier(F32, F32, F32, F32)
    spring(F32, F32, F32)
    spring_response(F32, F32)
}
export enum ReducedMotion { instant; keep }
export record Transition {
    duration: Duration = 200ms
    delay: Duration = 0ms
    easing: Easing = Easing::ease_out
    reduced: ReducedMotion = ReducedMotion::instant
}
export enum Animate { translate(Offset); scale(F32); rotation(Angle); opacity(F32) }
// A stop of a `Keyframes` track: the value it reaches `at` this share of a
// cycle, eased in from the stop before.
export record Keyframe { at: F32; value: Animate; easing: Easing = Easing::linear }
export enum Repeat { times(U32); forever }
export enum PlayDirection { normal; reverse; alternate; alternate_reverse }
export record Keyframes {
    stops: List<Keyframe>
    duration: Duration = 200ms
    delay: Duration = 0ms
    repeat: Repeat = Repeat::times(1)
    direction: PlayDirection = PlayDirection::normal
    reduced: ReducedMotion = ReducedMotion::instant
}
export record AnimationEnd { target: Animate; finished: Bool }

export record ToggleChanged { value: Bool }
export record SliderChanged { value: F32 }
export record ColorChanged { value: Color }
export record TextChanged { value: String }
export record NumberChanged { value: F64 }
export record LinkEvent { url: String }
// A link the app was asked to open: a URL of a scheme or an `https` link of a
// host `[package.links]` declares.
export record OpenUrlEvent { url: String }
// Files of a document type `[[package.documents]]` declares that the app was
// asked to open, by absolute path.
export record OpenFilesEvent { paths: List<String> }
// A shortcut beside the app's icon the user picked, by the id
// `viso::shell::set_app_shortcuts` gave it.
export record AppShortcutEvent { id: String }
// What `viso::dialog::alert` shows: a title, a message under it and its
// button, the system's "OK" when `action` is empty.
export record AlertDialog { title: String; message: String = ""; action: String = "" }
// What `viso::dialog::confirm` asks: its action is the system's "OK" and its
// way out "Cancel" when empty; `destructive` marks an action that destroys.
export record ConfirmDialog {
    title: String
    message: String = ""
    action: String = ""
    cancel: String = ""
    destructive: Bool = false
}
// What `viso::dialog::action_sheet` offers: `destructive` is the index of an
// option that destroys.
export record ActionSheet {
    options: List<String>
    title: String = ""
    message: String = ""
    destructive: Option<I64> = None
    cancel: String = ""
}
export record SelectionChanged { value: U32 }
export record ChoiceChanged { value: Option<U32> }
export record ChosenChanged { value: List<U32> }
export record TagsChanged { value: List<String> }
export record DateChanged { value: Date }
export record TimeChanged { value: Time }
export record DateRangeChanged { value: DateRange }
export record ValueRangeChanged { value: ValueRange }
export record SplitChanged { value: SplitAt }
export record DockChanged { value: DockLayout }
// A system back action about to pop a `RouterView`'s page.
export record BackRequest {}

export record Rect { x: Dp; y: Dp; width: Dp; height: Dp }
export record Insets { top: Dp; right: Dp; bottom: Dp; left: Dp }

// A box's insets: `start` and `end` are the edges a line begins and ends at in
// the layout direction. A length where an `EdgeInsets` is wanted is `all` of it.
export record EdgeInsets {
    top: MixedLength = 0dp
    end: MixedLength = 0dp
    bottom: MixedLength = 0dp
    start: MixedLength = 0dp
}
impl EdgeInsets {
    fn zero() -> EdgeInsets { EdgeInsets {} }
    fn all(v: MixedLength) -> EdgeInsets { EdgeInsets { top: v, end: v, bottom: v, start: v } }
    fn axes(inline: MixedLength, block: MixedLength) -> EdgeInsets {
        EdgeInsets { top: block, end: inline, bottom: block, start: inline }
    }
}

// A box's corner radii: `start` and `end` are the sides a line begins and
// ends at in the layout direction. A length where a `CornerRadius` is wanted
// is `all` of it; a corner left out is sharp.
export record CornerRadius {
    top_start: MixedLength = 0dp
    top_end: MixedLength = 0dp
    bottom_end: MixedLength = 0dp
    bottom_start: MixedLength = 0dp
}
impl CornerRadius {
    fn all(v: MixedLength) -> CornerRadius {
        CornerRadius { top_start: v, top_end: v, bottom_end: v, bottom_start: v }
    }
    fn top(v: MixedLength) -> CornerRadius { CornerRadius { top_start: v, top_end: v } }
    fn bottom(v: MixedLength) -> CornerRadius { CornerRadius { bottom_end: v, bottom_start: v } }
    fn start(v: MixedLength) -> CornerRadius { CornerRadius { top_start: v, bottom_start: v } }
    fn end(v: MixedLength) -> CornerRadius { CornerRadius { top_end: v, bottom_end: v } }
}

export record WindowMetrics { logical_size: SizeDp; scale_factor: F32 }
export record LocalConstraints {
    min_width: Dp
    max_width: Option<Dp>
    min_height: Dp
    max_height: Option<Dp>
}
export enum SizeClass { Compact; Medium; Expanded }
export enum Orientation { Portrait; Landscape }
export record KeyboardInset { height: Dp }
export enum DisplayFeature {
    Hinge { bounds: Rect }
    Fold { bounds: Rect }
    Cutout { bounds: Rect }
}
export enum PointerPrecision { fine; coarse; unavailable }
export record InputCapabilities {
    primary_pointer_precision: PointerPrecision
    hover_available: Bool
    keyboard_available: Bool
    touch_available: Bool
    pen_available: Bool
    gamepad_available: Bool
}
export enum LayoutDirection { ltr; rtl }
// The scheme a window draws in: light surfaces with dark text, or the reverse.
export enum ColorScheme { light; dark }
export record Locale { tag: String }
// A day of the Gregorian calendar, a time of day, and the two together: what
// a message's `{d, date}` and `{t, time}` write in the reader's locale.
export record Date { year: I32; month: U32; day: U32 }
export record Time { hour: U32 = 0; minute: U32 = 0; second: U32 = 0 }
export record DateTime { date: Date; time: Time }
// The days from `start` to `end`, both held.
export record DateRange { start: Date; end: Date }
// The stretch from `low` to `high` a `RangeSlider` picks.
export record ValueRange { low: F32; high: F32 }
// Where a `Splitter`'s bar stands: the leading pane's share of the room the
// panes divide, or the leading or the trailing pane's extent, kept as the
// splitter resizes.
export enum SplitAt { fraction(F32); start(Dp); end(Dp) }
// How a `Dock`'s panels stand: a group of them as tabs, by their places
// among the dock's panels, the one at `selected` shown; or two arrangements
// along `axis`, the first taking `at` of the room. The empty group, the
// default, holds every panel.
export enum DockLayout {
    tabs { panels: List<U32> = []; selected: U32 = 0 }
    split { axis: Axis = Axis::row; at: F32 = 0.5; first: DockLayout; second: DockLayout }
}

// Assets: only `asset("…")` makes an `ImageAsset` (a raster), which an `Image`
// shows, an `SvgAsset`, which an `Svg` shows, a `VideoAsset` (MP4,
// QuickTime, WebM, Matroska), which a `Video` plays, a `ModelAsset` (glTF),
// which a game's entity is drawn as, a `SoundAsset` (WAV), which a game
// plays, or a `LookAsset` (a `.cube` colour table), which a game's picture
// is graded through.
export record ImageAsset { resource: I64 }
export record SvgAsset { resource: I64 }
export record VideoAsset { resource: I64 }
export record ModelAsset { resource: I64 }
export record SoundAsset { resource: I64 }
export record LookAsset { resource: I64 }
export enum ImageFit { contain; cover; fill; tile }
// Which way a `CameraView`'s camera faces: toward the user, away, or
// wherever it is put.
export enum CameraFacing { front; back; external }
// How much of a `QrCode` may be lost and it still reads: about 7%, 15%,
// 25% or 30%.
export enum QrEcc { low; medium; quartile; high }
// What a `Banner` tells: something to know, something that went well,
// something that needs care, something that went wrong.
export enum Tone { info; success; warning; error }
// What a `Skeleton` stands for: a block, a circle, or lines of text.
export enum SkeletonShape { rect; circle; text }
// A built-in glyph an `Icon` draws.
export enum IconName {
    check; cross; plus; minus
    chevron_up; chevron_down; chevron_start; chevron_end; chevrons_up_down
    search; calendar; dot; menu; more
}
// Where a timeline's entry stands: it happened, it is happening, or it is
// still to come.
export enum TimelineState { done; current; pending }
export record TimelineEntry {
    title: String
    time: String = ""
    detail: String = ""
    state: TimelineState = TimelineState::pending
}
// A command round a `RadialMenu`'s ring: its label, and whether it can be
// picked.
export record RadialChoice {
    label: String
    enabled: Bool = true
}
// A toolbar's tool: its label, how long it stays as room runs short
// (higher stays longer), and whether it runs.
export record ToolbarTool {
    label: String
    priority: I32 = 0
    enabled: Bool = true
}
// A column of a `DataGrid`: its header's title, its width, whether a press
// on its header sorts by it, and where its cells' text sits.
export record GridColumn {
    title: String
    width: Dp = 120dp
    sortable: Bool = false
    align: TextAlign = TextAlign::start
}
// How a `DataGrid` is sorted: by the column at `column`, and which way.
export record GridSort { column: U32; descending: Bool = false }
// A cell of a `DataGrid`: its row among the grid's rows, and its column.
export record GridCell { row: I64; column: I64 }
// A command of a `CommandPalette`: the id its `triggered` carries, its
// title, the category shown before it, the chord that runs it anywhere in
// the window, and whether it can run (a disabled one is not listed).
export record PaletteCommand {
    id: String
    title: String
    category: String = ""
    shortcut: Option<KeyChord> = None
    enabled: Bool = true
}
// What a `PropertyInspector` property holds, which picks its editor: a
// toggle, a number field within `min..=max` stepping by `step`, a text
// field, a select of `options`, a color picker.
export enum PropertyValue {
    flag(Bool)
    number { value: F64; min: F64 = 0.0; max: F64 = 100.0; step: F64 = 1.0 }
    text(String)
    choice { options: List<String>; chosen: U32 = 0 }
    color(Color)
}
// A property of a `PropertyInspector`: the key its edits carry, the name
// its row shows, what it holds, and the group it is headed under (a run of
// properties of one group shares a heading; none for `""`).
export record InspectorProperty {
    key: String
    name: String
    value: PropertyValue
    group: String = ""
}
// An edit of a `PropertyInspector`: the property's key and its new value.
export record PropertyEdit { key: String; value: PropertyValue }
// An entry of a `FileTree`: its key, what its row shows, the folder it
// stands in (`None` for a root), whether it is a folder, and, for a folder
// with no entries yet, whether they come only when it first opens (`load`).
export record TreeEntry {
    key: I64
    label: String
    parent: Option<I64> = None
    folder: Bool = false
    loaded: Bool = true
}
// A destination of an `AdaptiveNavigation`: its caption, and the icon
// above or beside it.
export record NavigationDestination {
    label: String
    icon: Option<IconName> = None
}
// How a `Skeleton` moves: a band of light sweeping across, or a fade.
export enum ShimmerLook { wave; pulse }

// The layout schema: an axis's sizing (a length stands for `fixed` of it),
// a grid's tracks and a box's border.
export enum Sizing {
    fixed(MixedLength)
    fill { weight: F32 = 1.0 }
    fit
    min_content
    max_content
}
export enum Track {
    fixed(MixedLength)
    fr(F32)
    auto
    minmax(MixedLength, TrackMax)
    fit_content(MixedLength)
}
export enum TrackMax { length(MixedLength); fr(F32) }
export enum AutoRepeat { fill; fit }
export record AdaptiveColumns {
    mode: AutoRepeat = AutoRepeat::fill
    min: MixedLength
    max: TrackMax = TrackMax::fr(1.0)
}
// The curve a box's corners take, which its fill, border, background,
// shadows, clip and focus ring all follow: `round` a quarter ellipse;
// `squircle` a superellipse in the same square, so squarer than `round`,
// flatter at its ends, its curvature unbroken where it meets the sides;
// `bevel` a straight cut; `scoop` a concave quarter ellipse;
// `square` a square corner; `notch` a square cut out of it; and
// `superellipse(k)` any of them, 1 round, 2 a squircle, 0 a bevel, -1 a
// scoop, squarer as it grows and concave below 0; `smooth` a corner as large
// as a round one of its radius whose curvature rises from nothing along the
// sides, its turn spread 1.6 times as far along them.
export enum CornerShape { round; squircle; bevel; scoop; square; notch; superellipse(F32); smooth }
// How a border's line runs: unbroken, in dashes with one on each corner, or
// in round dots as wide as the line.
export enum BorderStyle { solid; dashed; dotted }
// Where a border lies against its box's edge: inside it, astride it, or
// outside it, taking nothing from the box (an outline).
export enum BorderAlign { inside; center; outside }
// A box's border: `width` and `color` on every side, or each side's own from
// `widths` and `colors` (top, end, bottom, start; fewer repeat as CSS's
// do), two colors parting on a corner's diagonal; its line unbroken, in
// dashes (`dash` the dash and gap lengths, fitted to each side) or in dots
// (`dash`'s sum apart), `phase` how far they have moved clockwise; laid
// inside, astride or outside the edge; painted by a gradient `paint` laid
// over the box in place of its colors.
export record Border {
    width: Dp = 1dp
    color: Color
    style: BorderStyle = BorderStyle::solid
    align: BorderAlign = BorderAlign::inside
    widths: Option<EdgeInsets> = None
    colors: List<Color> = []
    dash: List<Dp> = []
    phase: Dp = 0dp
    paint: Option<Fill> = None
}
export record Shadow {
    x: Dp = 0dp
    y: Dp = 2dp
    blur: Dp = 8dp
    spread: Dp = 0dp
    color: Color
    inset: Bool = false
}
// One layer of a box's background, painted bottom-up under its border: a
// color, a gradient (a linear one along a CSS angle, a radial one from a
// point of its area out to the farthest corner, a conic one turning about a
// point from a CSS angle; its `stops` place the colors, evenly spread when
// empty), an image, or a mesh gradient (a grid of `columns` × `rows`
// colored points, row by row from the top-left, placed by `points` or
// evenly when empty, the colors blending smoothly between them). A layer
// covers the box less its `inset`, its corners rounded inside the box's.
export enum Fill {
    color(Color)
    linear {
        angle: Angle = 180deg
        colors: List<Color>
        stops: List<F32> = []
        inset: EdgeInsets = 0dp
    }
    radial {
        x: F32 = 0.5
        y: F32 = 0.5
        colors: List<Color>
        stops: List<F32> = []
        inset: EdgeInsets = 0dp
    }
    image {
        asset: ImageAsset
        fit: ImageFit = ImageFit::cover
        opacity: F32 = 1.0
        inset: EdgeInsets = 0dp
    }
    mesh {
        columns: U32 = 2
        rows: U32 = 2
        points: List<UnitPoint> = []
        colors: List<Color>
        smooth: Bool = true
        inset: EdgeInsets = 0dp
    }
    conic {
        x: F32 = 0.5
        y: F32 = 0.5
        angle: Angle = 0deg
        colors: List<Color>
        stops: List<F32> = []
        inset: EdgeInsets = 0dp
    }
}
// A soft copy of a text's glyphs: under them, or inside them when `inset`.
export record TextShadow {
    x: Dp = 0dp
    y: Dp = 1dp
    blur: Dp = 2dp
    color: Color
    inset: Bool = false
}
// A line round a text's glyphs, under them, reaching `width` past their
// edge: a halo that keeps the text legible over whatever lies behind it.
export record TextOutline {
    width: Dp = 1dp
    color: Color
}
// What a box does to the content behind it, as glass: blurs it by `blur`
// (as CSS's blur radius), scales its saturation by `saturation`, lays
// `tint` over it by the tint's alpha, and adds a grain of `noise` (0..1).
// `luminosity` (0..1) evens the backdrop's light toward the tint's, as
// acrylic does. Liquid glass bends what lies behind it inward by
// `refraction` at the edge, across a rounded `bevel` at the rim, splits the
// bend's colors by `dispersion` (0..1), and catches a thin `highlight`
// (0..1) on the walls along the `light` angle. `adaptive` glass follows what
// lies behind it — its tint's tone dark over dark content and light over
// light — and thickens with its size. Where no glass is drawn (the system
// saving power, a device drawing on the CPU) it is `fallback`, solid, or
// its tint made all but opaque. `interactive` glass lights from within
// where it is pressed, a glow that spreads through it. Glass comes and goes
// by its bend and frost, and a box with `glass_merge` melts the glass of
// its children into one surface where they come within that distance.
export record Backdrop {
    blur: Dp = 30dp
    saturation: F32 = 1.8
    tint: Color = #ffffff40
    noise: F32 = 0.0
    luminosity: F32 = 0.0
    refraction: Dp = 0dp
    bevel: Dp = 20dp
    dispersion: F32 = 0.0
    highlight: F32 = 0.0
    light: Angle = 315deg
    adaptive: Bool = false
    fallback: Option<Color> = Option::None
    interactive: Bool = false
}
impl Backdrop {
    // Liquid glass that follows what lies behind it: the one to reach for.
    fn regular() -> Backdrop {
        Backdrop {
            blur: 6dp, saturation: 1.6, tint: #ffffff59, refraction: 12dp, bevel: 16dp,
            dispersion: 0.08, highlight: 0.8, adaptive: true
        }
    }
    // Liquid glass that shows more of what lies behind it, dimmed so bright
    // symbols on it read; it does not adapt.
    fn clear() -> Backdrop {
        Backdrop {
            blur: 2dp, saturation: 1.3, tint: #00000040, refraction: 12dp, bevel: 16dp,
            dispersion: 0.08, highlight: 0.9
        }
    }
}

// The values of the standard widgets' enum properties.
export enum Axis { row; column }
export enum Snap { start; center; end; pages }
// How a navigation stack's pages trade places: `native` as this platform's
// own navigation does.
export enum PageTransition { native; slide; shared_axis; fade; none }
export enum Justify { start; center; end }
export enum Align { start; center; end; stretch }
export enum GridAlign { stretch; start; center; end }
export enum Alignment2D {
    top_start
    top
    top_end
    start
    center
    end
    bottom_start
    bottom
    bottom_end
}
export enum FontWeight { thin; light; regular; medium; semibold; bold; heavy }
export enum FontFamily { system_ui; serif; monospace; named(String) }
export enum TextOverflow { clip; ellipsis }
export enum TextAlign { start; center; end }
export enum FontStyle { normal; italic }
export record Span {
    text: String
    color: Option<Color> = None
    background: Option<Color> = None
    font_weight: Option<FontWeight> = None
    font_style: Option<FontStyle> = None
    font_family: Option<FontFamily> = None
    font_size: Option<MixedLength> = None
    raise: Option<MixedLength> = None
    underline: Bool = false
    strikethrough: Bool = false
    link: Option<String> = None
}

export enum LiveRegion { off; polite; assertive }
export enum InputKind { text; digits; integer; decimal; phone; email; url; search }
export enum Autofill {
    username
    password
    new_password
    one_time_code
    email
    name
    given_name
    family_name
    phone
    street_address
    postal_code
    city
    country
    card_number
    card_expiry
    card_security_code
    birth_date
    url
}
export enum Cursor {
    default
    pointer
    text
    vertical_text
    crosshair
    move
    grab
    grabbing
    not_allowed
    wait
    progress
    help
    context_menu
    copy
    alias
    zoom_in
    zoom_out
    resize_ew
    resize_ns
    resize_nesw
    resize_nwse
    resize_col
    resize_row
    hidden
}
export enum Role {
    group
    button
    check_box
    slider
    radio
    label
    image
    text_field
    tab
    tab_list
    navigation
    dialog
    status
    region
    tree
    tree_item
    heading
    list
    list_item
    secure_field
    spin_button
    menu
    menu_item
    link
    menu_item_check_box
    menu_item_radio
    menu_bar
    separator
    list_box
    list_option
    combo_box
    tooltip
    table
    row
    cell
    column_header
    editable_combo_box
    progress_indicator
    search_field
}

export record Environment {
    window: WindowMetrics
    constraints: LocalConstraints
    size_class: SizeClass
    safe_area: Insets
    keyboard_inset: KeyboardInset
    display_features: List<DisplayFeature>
    input: InputCapabilities
    text_scale: F32
    reduced_motion: Bool
    orientation: Orientation
    layout_direction: LayoutDirection
    locale: Locale
    reduced_transparency: Bool
    high_contrast: Bool
    color_scheme: ColorScheme
}

// The standard theme schema a view reads as `theme`.
export record ColorPalette {
    background: Color
    foreground: Color
    surface: Color
    on_surface: Color
    primary: Color
    on_primary: Color
    primary_hover: Color
    accent: Color
    muted: Color
    outline: Color
    error: Color
    on_error: Color
    focus_ring: Color
    scrim: Color
}
export record TypographyScale {
    base_size: Sp = 14sp
    caption_size: Em = 0.85em
    title_size: Em = 1.25em
    headline_size: Em = 1.6em
    family: FontFamily = FontFamily::system_ui
}
export record SpacingScale {
    xsmall: Dp = 2dp
    small: Dp = 4dp
    medium: Dp = 8dp
    large: Dp = 16dp
    xlarge: Dp = 24dp
}
export record RadiusScale { small: Dp = 4dp; medium: Dp = 8dp; large: Dp = 12dp }
export record ElevationScale { low: Shadow; medium: Shadow; high: Shadow }
export record MotionScale {
    short: Duration = 100ms
    medium: Duration = 200ms
    long: Duration = 350ms
    standard: Easing = Easing::ease_out
    emphasized: Easing = Easing::ease_in_out
}
export record Theme {
    colors: ColorPalette
    typography: TypographyScale = TypographyScale {}
    spacing: SpacingScale = SpacingScale {}
    radius: RadiusScale = RadiusScale {}
    elevation: ElevationScale
    motion: MotionScale = MotionScale {}
}

// The traits the compiler implements for every type its rule admits (§79):
// every value is `Clone`; every value but a function or a trait object is
// `Eq`; what is `Eq` and holds no float is `Hash`.
export trait Clone {}
export trait Eq {}
export trait Hash {}

// What `bind .. using C` converts through (§51): `to_view` shows the model's
// value, and `to_model` reads back what the view holds, rejecting the update
// with `None`.
export trait TwoWayConverter<Model, View> {
    fn to_view(model: Model) -> View
    fn to_model(view: View) -> Option<Model>
}
