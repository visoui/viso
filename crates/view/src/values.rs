//! Delivering the values a view's nodes show: a label's text, a text field's
//! seeded buffer, a control's value and range as its semantic state, a check's
//! caption, an image's asset (its bytes offered to the store the first time it
//! shows), any node's look (its `background` and `opacity`), whether it shows
//! and takes focus, a text's color, size and wrapping, and its role and
//! accessible name. A text field is seeded with its style, placeholder and
//! masking; with no `value` its text is what its user types. A field's
//! placeholder is its hint where it has none, and a secure field is a
//! [`Role::SecureField`] that tells no value.
//!
//! A look value with a `transition.*` entry moves to each new value over the
//! transition that entry evaluates to when the value changes; the first value
//! a node shows shows at once, as the store shows every value under reduced
//! motion with an `instant` transition. The cells a transition reads are no
//! dependencies: changing one changes only the next move. A first delivery to
//! a node already moving, as a hot reload's is, heads the move to its value
//! rather than cutting it.
//!
//! A node's value is a pure entry of the view's handler table. It is evaluated
//! when the node mounts and again only when a cell it reads changes, and a value
//! equal to the one the node shows delivers nothing, so a frame that changes
//! nothing it reads never touches the node. A hot reload that mounts the
//! values of a node again keeps what it shows: only a value the reload changed
//! is delivered, as a first delivery.

use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::time::Duration;
use viso_ui::ColorToken;
use viso_ui::semantics::Validity;

use viso_behavior::{Fault, FaultKind, Value};
use viso_schema::glyph::Glyph;
use viso_schema::view::route::EventRoute;
use viso_ui::backdrop::Backdrop;
use viso_ui::background::FillLayer;
use viso_ui::banner::{Tone, banner, empty_state};
use viso_ui::breadcrumb::{BreadcrumbStyle, breadcrumb};
use viso_ui::calendar::{
    Date, DateRange, NO_DATE, NO_TIME, Time, calendar as month_calendar, date_picker,
    date_range_picker, range_calendar, time_picker,
};
use viso_ui::code_field::{CodeParts, CodeSpec, Report as CodeReport};
use viso_ui::color_picker::{
    ColorPickerParts, ColorPickerStyle, DEFAULT_COLOR, PickSink, PickerSpec,
};
use viso_ui::color_plane::rgba32;
use viso_ui::combo_box::{ComboOption, ComboParts, ComboSpec, Commit, Pick};
use viso_ui::content::Content;
use viso_ui::event_timeline::{EventState, TimelineEvent, timeline};
use viso_ui::meter::{Meter, MeterInk, MeterKind};
use viso_ui::multi_select::{ChosenChange, MultiSelectParts, MultiSelectSpec};
use viso_ui::pagination::{PaginationParts, pagination};
use viso_ui::plate::{BADGE_FILL, BADGE_INK, avatar_fill, badge_count, initials};
use viso_ui::range_slider::{RangeSliderParts, range_slider};
use viso_ui::rating::{RatingParts, RatingStyle, rating};
use viso_ui::resource::{ResourceId, ResourceRevision};
use viso_ui::search_field::{Report as SearchReport, SearchParts, SearchSpec};
use viso_ui::segments::Segments;
use viso_ui::select::{Change as SelectChange, SelectOption, SelectParts, SelectSpec};
use viso_ui::shader::BrushProgram;
use viso_ui::skeleton::{show_loading, skeleton_circle, skeleton_lines, skeleton_rect};
use viso_ui::slider::{Slider as SliderMark, SliderRange, SliderShape, SliderStyle};
use viso_ui::speed_dial::speed_dial;
use viso_ui::tag_field::{TagFieldParts, TagFieldSpec, TagsChange};
use viso_ui::text_shadow::TextShadow;
use viso_ui::toolbar::{toolbar, toolbar_item};
use viso_ui::tooltip::{TooltipParts, TooltipStyle};
use viso_ui::tour::{TourActions, TourBubble, TourStepShown};
use viso_ui::video_controls::{VideoControls, VideoControlsStyle, VideoLabels};
use viso_ui::wheel_picker::{WheelParts, wheel_picker};
use viso_ui::{
    Alignment2D, BoundSize, Camera, CameraFacing, FontWeight, LayoutValue, LengthTerms, Playback,
    VideoSource,
};
use viso_ui::{
    AssetFit, Autofill, Border, BorderAlign, BorderLook, BorderStyle, BuildCx, CheckMark,
    CheckShape, CornerShape, CursorIcon, Easing, FieldLook, FieldSeed, FontSize, InputKind,
    LiveRegion, LookValue, NodeId, NodeStore, NumberFormat, PageTransition, ProgressShape, QrCode,
    QrEcc, Rgba, Role, SemanticState, Semantics, Shadow, SpanStyle, Spinner, SpinnerLook, StateId,
    StructureCx, TextOutline, TextRequest, TextSpan, TextStyle, Timing, Vec2, focus_node,
    number_kind,
};
use viso_ui::{AssetOrigin, AssetSource, Length, Sizing};

use crate::control::{
    Control, ControlInput, ControlKind, Holds, LayoutSlot, Switched, When, field,
};
use crate::host::ViewHost;
use crate::input::BackSink;
use crate::kinds::Kind;
use crate::layout_values::{alignment, corners, layout_value, length};
use crate::scope::Scope;
use crate::shaders::{encode_paint, encode_shader};
use crate::text_style::text_style;
use crate::widget::{Built, WidgetEvents};

/// The font size of a text whose node resolves none, in logical pixels.
const FONT_SIZE: f32 = 14.0;

/// The wash a dialog or a sheet with no `background` dims the scene behind
/// it with.
const SCRIM: Rgba = ColorToken::Scrim.rgba();

/// The color of a text whose node binds no `color`.
const COLOR: Rgba = ColorToken::Foreground.rgba();

/// The ink of a link label that binds no `color`.
const LINK: Rgba = ColorToken::Primary.rgba();

/// The fill of a progress indicator or spinner that binds no `tint`.
const ACCENT: Rgba = ColorToken::Primary.rgba();

/// The size a progress bar, a progress ring and a spinner measure to where
/// their layout gives none, in logical pixels.
const BAR: Vec2 = Vec2 { x: 160.0, y: 4.0 };
const RING: Vec2 = Vec2 { x: 32.0, y: 32.0 };

/// The size a level meter running along a row or up a column and a needle
/// meter measure to where their layout gives none, in logical pixels.
const LEVEL: Vec2 = Vec2 { x: 160.0, y: 8.0 };
const UPRIGHT: Vec2 = Vec2 { x: 8.0, y: 120.0 };
const DIAL: Vec2 = Vec2 { x: 120.0, y: 96.0 };

/// What a QR code with no `label` is named.
const QR_NAME: &str = "QR code";

/// A slider's track and thumb.
const SLIDER_TRACK: Rgba = ColorToken::Muted.alpha(0.32);
const SLIDER_THUMB: Rgba = Rgba {
    r: 1.0,
    g: 1.0,
    b: 1.0,
    a: 1.0,
};
const SPINNER: f32 = 20.0;

/// Delivers the value each node of `nodes` shows, then registers one structure
/// hook that re-delivers, on a frame changing cells they read, the values of
/// exactly the nodes reading them. `nodes` are static nodes of the view `host`
/// runs, whose entries run in the empty scope.
///
/// Mounting again, as a hot reload does, replaces the hook the view's previous
/// mount registered: a view keeps one. A node that mounted before with the
/// same kind of control keeps what it shows, so only the values that changed
/// are delivered.
pub fn mount_values(
    cx: &mut StructureCx<'_>,
    host: &Rc<RefCell<ViewHost>>,
    nodes: &[(NodeId, Control)],
) {
    let nodes: Vec<(NodeId, Arc<Control>)> = nodes
        .iter()
        .map(|(node, control)| (*node, Arc::new(control.clone())))
        .collect();
    mount_shared_values(cx, host, &nodes);
}

/// [`mount_values`] of controls shared with the handlers of their nodes.
pub(crate) fn mount_shared_values(
    cx: &mut StructureCx<'_>,
    host: &Rc<RefCell<ViewHost>>,
    nodes: &[(NodeId, Arc<Control>)],
) {
    let Ok(mut view) = host.try_borrow_mut() else {
        return;
    };
    let prior = std::mem::take(&mut view.shown);
    let mut shown: Vec<Shown> = nodes
        .iter()
        .map(|(node, control)| {
            let mut shown = Shown::new(*node, Arc::clone(control), Scope::EMPTY, &view, cx);
            if let Some(before) = prior
                .iter()
                .find(|before| before.node == *node && before.control.kind == control.kind)
            {
                shown.shows = before.shows.clone();
                shown.program = before.program.clone();
                shown.parts = before.parts.clone();
                shown.seeded = true;
            }
            shown
        })
        .collect();
    for node in &mut shown {
        node.deliver(cx, &mut view, None);
    }
    // A node that showed values before and is given no entry now shows each
    // property's default once, as a kept node's dropped entry does.
    let kept: HashSet<NodeId> = nodes.iter().map(|(node, _)| *node).collect();
    for before in &prior {
        let (false, true, Some(shows)) = (
            kept.contains(&before.node),
            cx.store.arena().is_live(before.node),
            &before.shows,
        ) else {
            continue;
        };
        let control = Arc::new(Control::new(before.control.kind));
        let mut reset = Shown::new(before.node, control, Scope::EMPTY, &view, cx);
        reset.shows = Some(shows.clone());
        reset.seeded = true;
        reset.deliver(cx, &mut view, None);
    }
    if let Some(prior) = view.replace_values_hook(None) {
        cx.store.remove_structure_hook(prior);
    }
    let deps: Vec<StateId> = shown
        .iter()
        .flat_map(|node| node.deps.iter().copied())
        .collect();
    view.shown = shown;
    if deps.is_empty() {
        return;
    }
    let owner = view.hook_owner(cx.store);
    drop(view);
    let keep = Rc::clone(host);
    let hook = cx
        .store
        .add_structure_hook(owner, deps, move |cx, changed| {
            let Ok(mut view) = keep.try_borrow_mut() else {
                return;
            };
            let mut shown = std::mem::take(&mut view.shown);
            for node in &mut shown {
                if node.reads_any(changed, cx.store) {
                    node.heard(changed, &view);
                    node.deliver(cx, &mut view, Some(changed));
                }
            }
            view.shown = shown;
        });
    host.borrow_mut().replace_values_hook(Some(hook));
}

/// [`mount_values`] for the nodes a macro expansion built, run over the stores
/// of that build: `nodes[i]` is the node `controls[i]` drives, `None` for one
/// the expansion did not record.
#[doc(hidden)]
pub fn __mount_values(
    cx: &mut BuildCx<'_>,
    root: NodeId,
    host: &Rc<RefCell<ViewHost>>,
    nodes: &[Option<NodeId>],
    controls: &[Control],
) {
    let nodes: Vec<(NodeId, Arc<Control>)> = nodes
        .iter()
        .zip(controls)
        .filter_map(|(node, control)| Some(((*node)?, Arc::new(control.clone()))))
        .collect();
    if let Ok(mut view) = host.try_borrow_mut() {
        view.set_root(root);
    }
    cx.structure(|cx| mount_shared_values(cx, host, &nodes));
}

/// Appends the cells the entries `control` delivers read in `scope` to `out`.
/// A control whose styles follow interaction states reads the store's
/// interaction cell besides, which the caller adds. Returns whether an entry
/// calls a closure value and so reads every cell of the view: a dynamic
/// fallback.
pub(crate) fn control_cells(
    control: &Control,
    scope: &Scope,
    host: &ViewHost,
    out: &mut Vec<StateId>,
) -> bool {
    let mut fallback = false;
    let look = control.look;
    let arms = control.arms.iter().flat_map(|arm| {
        let when = arm.when.iter().filter_map(|w| match *w {
            When::Entry(entry) => Some(entry),
            _ => None,
        });
        when.chain([arm.entry])
    });
    let semantics = control.semantics;
    for entry in [
        control.value,
        control.min,
        control.max,
        control.fit,
        control.tint,
        look.background,
        look.opacity,
        look.corner_radius,
        look.border,
        look.shadow,
        look.backdrop,
        look.ripple,
        look.text_shadow,
        look.glass_merge,
        look.corner_shape,
        look.rasterize,
        look.concentric,
        look.adaptive_ink,
        look.rotation_x,
        look.rotation_y,
        look.perspective,
        look.backface_visible,
        look.text_outline,
        semantics.label,
        semantics.hint,
        semantics.value,
        semantics.hidden,
        semantics.heading_level,
        control.node.visible,
        control.node.focusable,
        control.node.enabled,
        control.node.autofocus,
        control.node.clip,
    ]
    .into_iter()
    .chain(control.text.all())
    .chain([
        control.placeholder,
        control.secure,
        control.multiline,
        control.input_kind,
        control.autofill,
        control.max_length,
        control.step,
        control.precision,
        control.caption,
        look.translate,
        look.scale,
        look.rotation,
        look.transform_origin,
        control.node.cursor,
        control.node.refreshing,
        control.node.sticky,
        control.page_transition,
        control.node.hero,
        control.node.focus_ring,
        control.node.access_key,
        control.node.drag_axis,
        control.pan_margin,
        control.node.drag,
        control.node.drag_kind,
        control.node.drop_accepts,
        control.node.drop_operation,
        control.url,
        control.removable,
        control.wrap,
        control.fill_origin,
        control.marks,
        control.axis,
        control.alpha,
        control.wheel,
        control.options,
        control.free_text,
        control.empty_text,
        control.debounce,
        control.animate,
        control.playing,
        control.looping,
        control.muted,
        control.volume,
        control.rate,
        control.controls,
        control.fullscreen,
        control.mirror,
        control.invalid,
        control.ticks,
        control.ecc,
        control.quiet,
        control.themed,
        control.paint,
    ])
    .flatten()
    .chain(arms)
    .chain(control.layout.iter().map(|&(_, entry)| entry))
    .chain(
        control
            .rust
            .iter()
            .flat_map(|r| r.properties.iter().map(|&(_, e)| e)),
    ) {
        fallback |= host.entry_cells(entry, scope, out);
    }
    fallback
}

/// How many values a node shows: its value, the two entries beside it (a
/// slider's bounds, an image's fit and tint), its look's background,
/// opacity, corner radius and border, its `semantics.label`, `hint`,
/// `value`, `hidden` and `heading_level`, its `visible`, `focusable`,
/// `enabled`, `autofocus` and `clip`, and its text's `color`, `soft_wrap`,
/// `font_weight`, `font_family`, `line_height`, `max_lines`, `overflow` and
/// `align`, a field's `placeholder`, `secure`, `multiline`, `input`, `autofill` and
/// `max_length`, a number field's `step` and `precision` and a check's
/// caption, its `translate`, `scale`, `rotation` and `transform_origin`, and
/// its `cursor`, its text's `font_style`, `spans` and `selectable`, its
/// `shadow`, a refreshable viewport's `refreshing`, its `sticky`, and a
/// navigation stack's `page_transition`, its `hero`, its `focus_ring`, its
/// `access_key`, its `drag_axis`, a viewer's `pan_margin`, and its `drag`,
/// `drag_kind`, `drop_accepts` and `drop_operation`, a link label's `url`
/// a chip's `removable`, a stepper's `wrap`, a slider's `origin`, `marks`
/// and `axis`, a colour picker's `alpha` and `wheel`, and a combo box's
/// `options`, `free_text` and `empty_text` — a search field's `suggestions`
/// are its `options` — a search field's `debounce`, an image's `animate`,
/// a video's `playing`, `looping`, `muted`, `volume`, `rate`, `controls`
/// and `fullscreen`, a camera view's `mirror`, its `backdrop` and
/// `ripple`, its text's `text_shadow`, a field's `invalid`, a level meter's
/// `segments` or a needle meter's `ticks`, a QR code's `ecc`, `quiet` and
/// `themed`, its `glass_merge`, `corner_shape`, `rasterize`, `concentric`
/// and `adaptive_ink`, its
/// `rotation_x`, `rotation_y`, `perspective` and `backface_visible`, its
/// text's `text_outline`, and its `paint`.
const SHOWN: usize = 98;

/// The input of each value a node shows, in order.
const SHOWN_INPUTS: [ControlInput; SHOWN] = [
    ControlInput::Value,
    ControlInput::Min,
    ControlInput::Max,
    ControlInput::Fit,
    ControlInput::Tint,
    ControlInput::Background,
    ControlInput::Opacity,
    ControlInput::CornerRadius,
    ControlInput::Border,
    ControlInput::Label,
    ControlInput::Hint,
    ControlInput::SpokenValue,
    ControlInput::Hidden,
    ControlInput::HeadingLevel,
    ControlInput::Visible,
    ControlInput::Focusable,
    ControlInput::Enabled,
    ControlInput::Autofocus,
    ControlInput::Clip,
    ControlInput::TextColor,
    ControlInput::SoftWrap,
    ControlInput::FontWeight,
    ControlInput::FontFamily,
    ControlInput::LineHeight,
    ControlInput::MaxLines,
    ControlInput::Overflow,
    ControlInput::TextAlign,
    ControlInput::Placeholder,
    ControlInput::Secure,
    ControlInput::Multiline,
    ControlInput::InputKind,
    ControlInput::Autofill,
    ControlInput::MaxLength,
    ControlInput::Step,
    ControlInput::Precision,
    ControlInput::Caption,
    ControlInput::Translate,
    ControlInput::Scale,
    ControlInput::Rotation,
    ControlInput::TransformOrigin,
    ControlInput::Cursor,
    ControlInput::FontStyle,
    ControlInput::Spans,
    ControlInput::Selectable,
    ControlInput::Shadow,
    ControlInput::Refreshing,
    ControlInput::Sticky,
    ControlInput::PageTransition,
    ControlInput::Hero,
    ControlInput::FocusRing,
    ControlInput::AccessKey,
    ControlInput::DragAxis,
    ControlInput::PanMargin,
    ControlInput::Drag,
    ControlInput::DragKind,
    ControlInput::DropAccepts,
    ControlInput::DropOperation,
    ControlInput::Url,
    ControlInput::Removable,
    ControlInput::Wrap,
    ControlInput::FillOrigin,
    ControlInput::Marks,
    ControlInput::Axis,
    ControlInput::Alpha,
    ControlInput::Wheel,
    ControlInput::Options,
    ControlInput::FreeText,
    ControlInput::EmptyText,
    ControlInput::Debounce,
    ControlInput::Animate,
    ControlInput::Playing,
    ControlInput::Looping,
    ControlInput::Muted,
    ControlInput::Volume,
    ControlInput::Rate,
    ControlInput::Controls,
    ControlInput::Fullscreen,
    ControlInput::Mirror,
    ControlInput::Backdrop,
    ControlInput::Ripple,
    ControlInput::TextShadow,
    ControlInput::GlassMerge,
    ControlInput::CornerShape,
    ControlInput::Rasterize,
    ControlInput::Concentric,
    ControlInput::AdaptiveInk,
    ControlInput::Invalid,
    ControlInput::Ticks,
    ControlInput::Ecc,
    ControlInput::Quiet,
    ControlInput::Themed,
    ControlInput::RotationX,
    ControlInput::RotationY,
    ControlInput::Perspective,
    ControlInput::BackfaceVisible,
    ControlInput::TextOutline,
    ControlInput::Chord,
    ControlInput::Paint,
];

/// Where `input`'s value sits among the values a node shows.
const fn at(input: ControlInput) -> usize {
    let mut at = 0;
    while SHOWN_INPUTS[at] as u8 != input as u8 {
        at += 1;
    }
    at
}

/// The values `showing` shows for each input named, in order.
macro_rules! shown {
    ($showing:expr, $($input:ident),+ $(,)?) => {
        [$(&$showing.values[const { at(ControlInput::$input) }]),+]
    };
}

/// Where its value sits among the values a node shows.
const VALUE: usize = at(ControlInput::Value);

/// Where a video's `controls` and `fullscreen` sit among the values a node
/// shows.
const CONTROLS: usize = at(ControlInput::Controls);
const FULLSCREEN: usize = at(ControlInput::Fullscreen);

/// Where its `backdrop` and `ripple` sit among the values a node shows.
const BACKDROP: usize = at(ControlInput::Backdrop);
const RIPPLE: usize = at(ControlInput::Ripple);

/// Where its text's `text_shadow` sits among the values a node shows.
const TEXT_SHADOW: usize = at(ControlInput::TextShadow);

/// Where its `glass_merge` sits among the values a node shows.
const GLASS_MERGE: usize = at(ControlInput::GlassMerge);

/// Where its `corner_shape` sits among the values a node shows.
const CORNER_SHAPE: usize = at(ControlInput::CornerShape);

/// Where its `rasterize` sits among the values a node shows.
const RASTERIZE: usize = at(ControlInput::Rasterize);

/// Where its `concentric` sits among the values a node shows.
const CONCENTRIC: usize = at(ControlInput::Concentric);

/// Where its `adaptive_ink` sits among the values a node shows.
const ADAPTIVE_INK: usize = at(ControlInput::AdaptiveInk);

/// Where its `rotation_x`, `rotation_y`, `perspective` and
/// `backface_visible` sit among the values a node shows.
const TILT: usize = at(ControlInput::RotationX);
const _: () = assert!(at(ControlInput::BackfaceVisible) == TILT + 3);

/// Where its `paint` sits among the values a node shows: the last, so the
/// values its kind shows end before it.
const PAINT: usize = at(ControlInput::Paint);
const _: () = assert!(PAINT == SHOWN - 1);

/// Where a QR code's `ecc`, `quiet` and `themed` sit among the values a node
/// shows.
const QR: [usize; 3] = [
    at(ControlInput::Ecc),
    at(ControlInput::Quiet),
    at(ControlInput::Themed),
];

/// Where its `translate` sits among the values a node shows.
const TRANSLATE: usize = at(ControlInput::Translate);

/// Where its `scale`, `rotation` and `transform_origin` sit among the values
/// a node shows.
const TURN: usize = at(ControlInput::Scale);

/// Where its `cursor` sits among the values a node shows.
const CURSOR: usize = at(ControlInput::Cursor);

/// Where its text's `font_style` and `spans` sit among the values a node
/// shows.
const PIECES: usize = at(ControlInput::FontStyle);

/// Where its `shadow` sits among the values a node shows.
const SHADOW: usize = at(ControlInput::Shadow);

/// Where a refreshable viewport's `refreshing` sits among the values a node
/// shows.
const REFRESHING: usize = at(ControlInput::Refreshing);

/// Where its `sticky` sits among the values a node shows.
const STICKY: usize = at(ControlInput::Sticky);

/// Where its `hero` sits among the values a node shows.
const HERO: usize = at(ControlInput::Hero);

/// Where its `focus_ring` sits among the values a node shows.
const FOCUS_RING: usize = at(ControlInput::FocusRing);

/// Where its `drag_axis` sits among the values a node shows.
const DRAG_AXIS: usize = at(ControlInput::DragAxis);

/// Where its `access_key` sits among the values a node shows.
const ACCESS_KEY: usize = at(ControlInput::AccessKey);

/// Where a viewer's `pan_margin` sits among the values a node shows.
const PAN_MARGIN: usize = at(ControlInput::PanMargin);

/// Where a link label's `url` sits among the values a node shows.
const URL: usize = at(ControlInput::Url);

/// Where a chip's `removable` sits among the values a node shows.
const REMOVABLE: usize = at(ControlInput::Removable);

/// Where a stepper's `wrap` sits among the values a node shows.
const WRAP: usize = at(ControlInput::Wrap);

/// Where a slider's `origin`, `marks` and `axis` sit among the values a
/// node shows.
const SLIDE: usize = at(ControlInput::FillOrigin);

/// Where a combo box's `options`, `free_text` and `empty_text` and a search
/// field's `debounce` sit among the values a node shows.
const LISTED: usize = at(ControlInput::Options);

/// Where its `drag`, `drag_kind`, `drop_accepts` and `drop_operation` sit
/// among the values a node shows.
const CARRY: usize = at(ControlInput::Drag);

/// Where its background, opacity, corner radius and border sit among the
/// values a node shows.
const LOOK: usize = at(ControlInput::Background);

/// Where its `semantics.*` values start among the values a node shows.
const SEMANTICS: usize = at(ControlInput::Label);

/// Where its `visible`, `focusable`, `enabled`, `autofocus` and `clip` sit
/// among the values a node shows.
const NODE: usize = at(ControlInput::Visible);

/// Where its text's style starts among the values a node shows.
const TEXT: usize = at(ControlInput::TextColor);

/// Where a field's placeholder, masking, lines, kind and length, a number
/// field's step and precision and a check's caption sit among the values a
/// node shows.
const FIELD: usize = at(ControlInput::Placeholder);

/// Where a check's or a field's `caption` sits among the values a node
/// shows.
const CAPTION: usize = at(ControlInput::Caption);

// The inputs read at an offset from the first of their group lie together.
const _: () = {
    assert!(LOOK + 3 == at(ControlInput::Border));
    assert!(SEMANTICS + 4 == at(ControlInput::HeadingLevel));
    assert!(NODE + 4 == at(ControlInput::Clip));
    assert!(TEXT + 2 == at(ControlInput::FontWeight));
    assert!(TURN + 2 == at(ControlInput::TransformOrigin));
    assert!(PIECES + 1 == at(ControlInput::Spans));
    assert!(CARRY + 3 == at(ControlInput::DropOperation));
    assert!(SLIDE + 2 == at(ControlInput::Axis));
    assert!(LISTED + 3 == at(ControlInput::Debounce));
};

/// A node showing a value of the view.
pub(crate) struct Shown {
    node: NodeId,
    control: Arc<Control>,
    /// The store's interaction cell, when its styles follow interaction
    /// states.
    interaction: Option<StateId>,
    /// The scope its entries run in.
    scope: Scope,
    /// The cells its entries read, ascending.
    deps: Box<[StateId]>,
    /// The value, lower bound, upper bound, fit, tint, look, `semantics.*`,
    /// presence, text style, field and caption values it
    /// shows, `None` before the first delivery.
    shows: Option<Shows>,
    /// Whether [`shows`](Self::shows) is what the node showed before a hot
    /// reload mounted it again: the next delivery skips the values equal to
    /// it and delivers the others as a first delivery.
    seeded: bool,
    /// The program a shader view paints with, as last delivered: a reload
    /// that changes it repaints the node even when its parameters hold.
    program: Option<Arc<BrushProgram>>,
    /// The program it is drawn through by its `paint`, as last delivered.
    paint_program: Option<Arc<BrushProgram>>,
    /// The values of its layout entries it lays out by, `None` before the
    /// first delivery and after a hot reload, which restyles the node from
    /// its constants and so wants each of them again.
    laid: Option<Box<[Value]>>,
    /// The parts the framework builds inside it, once built.
    parts: Option<Parts>,
    /// What delivering to a node of its kind runs.
    kind: &'static Kind,
    /// Where in [`SHOWN_INPUTS`] the inputs an entry or an arm gives lie:
    /// every other value it shows is the default.
    inputs: Box<[u8]>,
    /// The same, a bit each.
    given: u128,
}

impl Shown {
    /// Node `node`, showing the values of `control`'s entries in `scope`.
    pub(crate) fn new(
        node: NodeId,
        control: Arc<Control>,
        scope: Scope,
        host: &ViewHost,
        cx: &mut StructureCx<'_>,
    ) -> Shown {
        let interaction = control
            .reads_state()
            .then(|| cx.store.interaction_cell(cx.states));
        let kind = host.kind(control.kind);
        let inputs = (0..SHOWN as u8)
            .filter(|&at| {
                let input = SHOWN_INPUTS[at as usize];
                control.entry(input).is_some()
                    || control
                        .arms
                        .iter()
                        .any(|arm| arm.target == Switched::Input(input))
            })
            .collect::<Box<[u8]>>();
        let given = inputs.iter().fold(0u128, |mask, &at| mask | 1 << at);
        let mut shown = Shown {
            node,
            control,
            inputs,
            given,
            interaction,
            scope: Scope::EMPTY,
            deps: Box::default(),
            shows: None,
            seeded: false,
            program: None,
            paint_program: None,
            laid: None,
            parts: None,
            kind,
        };
        if shown.rescope(scope, host) {
            cx.bindings.counters().record_dynamic_fallback();
        }
        shown
    }

    /// Moves it into `scope`, as a region mount whose bindings changed does.
    /// It keeps the values it shows, so the next delivery skips equal ones.
    /// Returns whether an entry reads every cell, a dynamic fallback.
    pub(crate) fn rescope(&mut self, scope: Scope, host: &ViewHost) -> bool {
        let mut deps = Vec::new();
        let fallback = control_cells(&self.control, &scope, host, &mut deps);
        deps.extend(self.interaction);
        deps.sort_unstable_by_key(|id| (id.index(), id.generation()));
        deps.dedup();
        if let Some(Parts::Rust(built)) = &self.parts
            && let Some(rust) = &self.control.rust
        {
            built.borrow().events.route(&rust.events, &scope);
        }
        self.scope = scope;
        self.deps = deps.into();
        fallback
    }

    /// The cells its entries read, ascending, the interaction cell among
    /// them when it has one.
    pub(crate) fn cells(&self) -> &[StateId] {
        &self.deps
    }

    /// The store's interaction cell, when its styles follow interaction
    /// states.
    pub(crate) fn interaction(&self) -> Option<StateId> {
        self.interaction
    }

    /// Whether a cell of `changed` is one its entries read. The interaction
    /// cell counts only when the move it stands for reached the node.
    pub(crate) fn reads_any(&self, changed: &[StateId], store: &NodeStore) -> bool {
        changed.iter().any(|&id| {
            self.deps
                .binary_search_by_key(&(id.index(), id.generation()), |d| {
                    (d.index(), d.generation())
                })
                .is_ok()
                && (self.interaction != Some(id) || store.interaction_reaches(self.node))
        })
    }

    /// Takes what its control last reported holding, an edit of its own, as
    /// the value it shows once a write of `changed` reaches its value: the
    /// handlers that heard the edit may turn the value back to the one shown
    /// before, which then shows again.
    pub(crate) fn heard(&mut self, changed: &[StateId], host: &ViewHost) {
        let (Some(entry), Some(held), Some(shows)) =
            (self.control.value, host.typed(self.node), &mut self.shows)
        else {
            return;
        };
        let mut cells = Vec::new();
        host.entry_cells(entry, &self.scope, &mut cells);
        if cells.iter().any(|cell| changed.contains(cell)) {
            shows.put(VALUE, held.clone());
        }
    }

    /// Evaluates its value and range against the current states and delivers
    /// them unless the node already shows them; a Rust widget's properties
    /// that read none of `changed`, when given, it leaves as they are. A
    /// fault is kept as the host's [`last_fault`](ViewHost::last_fault) and
    /// leaves the node as it is.
    pub(crate) fn deliver(
        &mut self,
        cx: &mut StructureCx<'_>,
        host: &mut ViewHost,
        changed: Option<&[StateId]>,
    ) {
        let reload = self.seeded;
        if self.seeded {
            self.laid = None;
        }
        if !self.lay_out(cx, host) {
            return;
        }
        if self.control.kind == ControlKind::Rust {
            self.show_rust(cx, host, reload, changed);
        }
        let mut entries = [None; SHOWN];
        for &at in &self.inputs {
            entries[at as usize] = self.control.entry(SHOWN_INPUTS[at as usize]);
        }
        if !self.control.arms.is_empty() {
            for &at in &self.inputs {
                let at = at as usize;
                match self.pick(Switched::Input(SHOWN_INPUTS[at]), entries[at], cx, host) {
                    Ok(entry) => entries[at] = entry,
                    Err(()) => return,
                }
            }
        }
        let control = &self.control;
        let look = control.look;
        let semantics = control.semantics;
        let mut shows: [Value; SHOWN] = std::array::from_fn(|_| Value::default());
        for &at in &self.inputs {
            let Some(entry) = entries[at as usize] else {
                continue;
            };
            match host.evaluate(entry, &self.scope, None, &*cx.states) {
                Ok(evaluated) => shows[at as usize] = evaluated,
                Err(fault) => {
                    host.record_fault(fault);
                    return;
                }
            }
        }
        let program = match control.kind {
            ControlKind::Shader => control.shader.and_then(|at| host.shader(at)).cloned(),
            _ => None,
        };
        let repaint = swapped(&program, &self.program);
        // The program its `paint` draws it through: a reload that changes it
        // draws the node through the new one even when its parameters hold.
        let paint_program = control.paint_shader.and_then(|at| host.shader(at)).cloned();
        let repainted = swapped(&paint_program, &self.paint_program);
        let prior = self.shows.as_ref().map(Shows::unpack);
        let prior = prior.as_ref();
        let first = prior.is_none() || std::mem::take(&mut self.seeded);
        // Outside its inputs both are the default, unless the values came
        // from the node a reload replaced.
        let same = prior.is_some_and(|prior| match reload {
            true => *prior == shows,
            false => self
                .inputs
                .iter()
                .all(|&at| prior[at as usize] == shows[at as usize]),
        });
        // A dock looks over its panels after a remount, which may have added
        // or dropped some while its values held.
        let regather = reload && control.kind == ControlKind::Dock;
        if same && !repaint && !repainted && !regather {
            return;
        }
        // A look value shows when an entry or an arm gives it; with arms and no
        // entry, no arm holding shows the property's default. A value shown
        // before that a reload gives no entry shows the default too: it is
        // the one value that changes with no entry.
        let held = prior.is_some();
        let showing = Showing {
            control,
            values: &shows,
            prior,
            first,
            given: self.given,
            reload,
        };
        let given = |at: usize| showing.given(at);
        // Whether the value at `at` shows: it is given, or it showed before.
        let shown = |at: usize| held || given(at);
        let dialog = control.kind == ControlKind::Dialog;
        let sheet = control.kind == ControlKind::Sheet;
        let shown_background = (shown(LOOK) || dialog || sheet).then_some(());
        let shown_opacity = shown(LOOK + 1).then_some(());
        let shown_radius = shown(LOOK + 2);
        let shown_border = shown(LOOK + 3);
        let [
            value,
            min,
            max,
            background,
            opacity,
            corner_radius,
            border,
            label,
            hint,
            spoken,
            hidden,
            level,
            visible,
            focusable,
            enabled,
            autofocus,
            clip,
            text_color,
            placeholder,
            secure,
            caption,
            translate,
            scale,
            rotation,
            origin,
            cursor,
            pieces,
            shadow,
            refreshing,
            sticky,
            hero,
            focus_ring,
            access_key,
            drag_axis,
            drag,
            drag_kind,
            drop_accepts,
            drop_operation,
            backdrop,
            ripple,
            text_shadow,
            glass_merge,
            corner_shape,
            rasterize,
            concentric,
            adaptive_ink,
            rotation_x,
            rotation_y,
            perspective,
            backface_visible,
        ] = shown!(
            showing,
            Value,
            Min,
            Max,
            Background,
            Opacity,
            CornerRadius,
            Border,
            Label,
            Hint,
            SpokenValue,
            Hidden,
            HeadingLevel,
            Visible,
            Focusable,
            Enabled,
            Autofocus,
            Clip,
            TextColor,
            Placeholder,
            Secure,
            Caption,
            Translate,
            Scale,
            Rotation,
            TransformOrigin,
            Cursor,
            Spans,
            Shadow,
            Refreshing,
            Sticky,
            Hero,
            FocusRing,
            AccessKey,
            DragAxis,
            Drag,
            DragKind,
            DropAccepts,
            DropOperation,
            Backdrop,
            Ripple,
            TextShadow,
            GlassMerge,
            CornerShape,
            Rasterize,
            Concentric,
            AdaptiveInk,
            RotationX,
            RotationY,
            Perspective,
            BackfaceVisible,
        );
        let access_key = access_key.as_str().and_then(|key| key.chars().next());
        let spanned = crate::text_style::spans(pieces);
        let changed = |at: usize| showing.changed(at);
        let secure = truth(secure, false);
        if semantics.says_anything()
            && ((SEMANTICS..NODE).any(changed)
                || (FIELD..TRANSLATE).any(changed)
                || (matches!(control.kind, ControlKind::Label | ControlKind::Button)
                    && (changed(0) || changed(PIECES + 1)))
                || (control.kind == ControlKind::Badge && (changed(0) || changed(2)))
                || (control.kind == ControlKind::QrCode && changed(0)))
        {
            let counted = (control.kind == ControlKind::Badge)
                .then(|| {
                    value
                        .as_int()
                        .map(|c| badge_count(c, max.as_int().unwrap_or(99)))
                })
                .flatten();
            let name = match (label.as_str(), control.kind) {
                (Some(label), _) => Some(label),
                (None, ControlKind::Label | ControlKind::Button) => match &spanned {
                    Some((text, _)) => Some(text.as_str()),
                    None => value.as_str(),
                },
                (None, ControlKind::Badge) => caption
                    .as_str()
                    .filter(|c| !c.is_empty())
                    .or(counted.as_deref()),
                (
                    None,
                    ControlKind::Check
                    | ControlKind::Switch
                    | ControlKind::Chip
                    | ControlKind::Stepper
                    | ControlKind::Progress
                    | ControlKind::Ring
                    | ControlKind::Spinner
                    | ControlKind::Avatar
                    | ControlKind::ColorPicker
                    | ControlKind::Meter
                    | ControlKind::Needle,
                ) => caption.as_str(),
                (None, ControlKind::QrCode) => Some(
                    caption
                        .as_str()
                        .filter(|c| !c.is_empty())
                        .unwrap_or(QR_NAME),
                ),
                (None, _) => None,
            };
            let role = match semantics.role.unwrap_or_default() {
                Role::TextField if secure => Role::SecureField,
                // A chip that does not select is a button.
                Role::CheckBox if control.kind == ControlKind::Chip && control.value.is_none() => {
                    Role::Button
                }
                role => role,
            };
            let said = Said {
                role,
                live: semantics.live,
                merged: semantics.merged,
                name,
                hint: hint
                    .as_str()
                    .or_else(|| placeholder.as_str().filter(|p| !p.is_empty())),
                value: match control.kind {
                    // A QR code reads out the text it holds.
                    ControlKind::QrCode => spoken.as_str().or(value.as_str()),
                    // A label named apart from its text reads the text as
                    // its value.
                    ControlKind::Label if label.as_str().is_some() => {
                        spoken.as_str().or(match &spanned {
                            Some((text, _)) => Some(text.as_str()),
                            None => value.as_str(),
                        })
                    }
                    _ => spoken.as_str().filter(|_| role != Role::SecureField),
                },
                hidden: hidden.as_int().is_some_and(|v| v != 0),
                heading_level: level.as_int().and_then(|v| u8::try_from(v).ok()),
            };
            describe_node(cx.store, self.node, &said);
        }
        // How a changed value moves in: over its transition after the first
        // delivery, else at once.
        let mut move_of = |at: usize, transition: Option<u32>| {
            let transition = transition.filter(|_| !first && changed(at))?;
            match host.evaluate(transition, &self.scope, None, &*cx.states) {
                Ok(spec) => Some(timing(&spec)),
                Err(fault) => {
                    host.record_fault(fault);
                    None
                }
            }
        };
        let moves = [
            shown_background.and_then(|_| move_of(LOOK, look.background_transition)),
            shown_opacity.and_then(|_| move_of(LOOK + 1, look.opacity_transition)),
        ];
        let radius_move = move_of(LOOK + 2, look.corner_radius_transition);
        let translate_move = move_of(TRANSLATE, look.translate_transition);
        let turn_moves = [
            move_of(TURN, look.scale_transition),
            move_of(TURN + 1, look.rotation_transition),
        ];
        let tilt_moves = [
            move_of(TILT, look.rotation_x_transition),
            move_of(TILT + 1, look.rotation_y_transition),
        ];
        let color_move = match control.kind {
            ControlKind::Label
            | ControlKind::Button
            | ControlKind::TextInput
            | ControlKind::Number => move_of(TEXT, look.color_transition.filter(|_| given(TEXT))),
            _ => None,
        };
        let mut delivery = Delivery {
            node: self.node,
            showing,
            spanned,
            program: &program,
            parts: &mut self.parts,
            scope: &self.scope,
            cx,
            host,
        };
        if let Some(parts) = self.kind.parts {
            parts(&mut delivery);
        }
        let store = &mut *delivery.cx.store;
        // A dialog or a toast is a layer that shows while open; a dialog
        // traps the focus meanwhile, and a toast's own box lets the pointer
        // through.
        if matches!(control.kind, ControlKind::Dialog | ControlKind::Toast) {
            if first {
                store.set_layer(self.node, true);
                store.set_hittable(self.node, dialog);
            }
            if first || changed(0) || changed(NODE) {
                let open = truth(value, false) && truth(visible, true);
                store.set_hidden(self.node, !open);
                if dialog {
                    store.trap_focus(self.node, open);
                }
            }
        } else if sheet {
            // A sheet heads for its detent, and springs in while open and
            // out once not.
            if (first || changed(1))
                && let Some(detent) = min.as_int().and_then(|v| usize::try_from(v).ok())
            {
                store.set_sheet_detent(self.node, detent);
            }
            if first || changed(0) || changed(NODE) {
                let open = truth(value, false) && truth(visible, true);
                store.present_sheet(self.node, open);
            }
        } else if shown(NODE) && changed(NODE) {
            store.set_hidden(self.node, !truth(visible, true));
        }
        if given(NODE + 1) && changed(NODE + 1) {
            store.set_focusable(self.node, truth(focusable, false));
        }
        if shown(NODE + 2) && changed(NODE + 2) {
            store.set_enabled(self.node, truth(enabled, true));
        }
        if shown(NODE + 4) && changed(NODE + 4) {
            store.set_clip(self.node, truth(clip, false));
        }
        if shown(CURSOR) && changed(CURSOR) {
            store.set_cursor(self.node, cursor_of(cursor));
        }
        // A bound `refreshing` makes the viewport's refreshes its owner's.
        if given(REFRESHING) && changed(REFRESHING) {
            store.set_refresh_controlled(self.node, true);
            store.set_refreshing(self.node, truth(refreshing, false));
        }
        // A list row's root heads a section through its list instead.
        if shown(STICKY)
            && changed(STICKY)
            && !store
                .arena()
                .parent(self.node)
                .is_some_and(|host| store.is_positioned_row(host))
        {
            store.set_sticky(self.node, truth(sticky, false));
        }
        if shown(HERO) && changed(HERO) {
            store.set_hero(self.node, hero.as_str());
        }
        if shown(FOCUS_RING) && changed(FOCUS_RING) {
            store.set_focus_ring(self.node, truth(focus_ring, true));
        }
        if shown(ACCESS_KEY) && changed(ACCESS_KEY) {
            store.set_access_key(self.node, access_key);
        }
        if shown(DRAG_AXIS) && changed(DRAG_AXIS) {
            let axis = match drag_axis {
                Value::Int(0) => Some(viso_ui::Axis::Row),
                Value::Int(_) => Some(viso_ui::Axis::Column),
                _ => None,
            };
            store.set_drag_axis(self.node, axis);
        }
        // A node carrying text is a drag source; one listing kinds, a drop
        // target taking them.
        if (shown(CARRY) || shown(CARRY + 1)) && (changed(CARRY) || changed(CARRY + 1)) {
            store.set_drag_source(self.node, drag_data(drag, drag_kind));
        }
        if (shown(CARRY + 2) || shown(CARRY + 3)) && (changed(CARRY + 2) || changed(CARRY + 3)) {
            store.set_drop_target(self.node, drop_target(drop_accepts, drop_operation));
        }
        // An autofocus node takes the focus as it mounts, unless something
        // already holds it.
        if prior.is_none() && truth(autofocus, false) && store.focused().is_none() {
            focus_node(store, self.node);
        }
        if shown_radius && changed(LOOK + 2) {
            let radius = corners(corner_radius).unwrap_or_default();
            match radius_move {
                Some(timing) => store.transition_corner_radius(self.node, radius, timing),
                None => store.set_corner_radius(self.node, radius),
            }
        }
        if shown(TRANSLATE) && changed(TRANSLATE) {
            let [x, y] = offset(translate);
            store.set_translate_terms(self.node, x, y, translate_move);
        }
        if shown(TURN + 2) && changed(TURN + 2) {
            let origin = alignment(origin).unwrap_or(Alignment2D::Center);
            store.set_transform_origin(self.node, origin);
        }
        for (at, value) in [
            (TURN, LookValue::Scale(float(scale, 1.0))),
            (
                TURN + 1,
                LookValue::Rotation(float(rotation, 0.0).to_radians()),
            ),
        ] {
            if !shown(at) || !changed(at) {
                continue;
            }
            match turn_moves[at - TURN] {
                Some(timing) => store.transition(self.node, value, timing),
                None if first => store.present(self.node, value),
                None => store.transition(self.node, value, Timing::default()),
            }
        }
        if (shown(TILT + 2) || shown(TILT + 3)) && (first || changed(TILT + 2) || changed(TILT + 3))
        {
            let back = truth(backface_visible, true);
            store.set_perspective(self.node, dp(perspective).max(0.0), !back);
        }
        for (at, value) in [
            (
                TILT,
                LookValue::RotationX(float(rotation_x, 0.0).to_radians()),
            ),
            (
                TILT + 1,
                LookValue::RotationY(float(rotation_y, 0.0).to_radians()),
            ),
        ] {
            if !shown(at) || !changed(at) {
                continue;
            }
            match tilt_moves[at - TILT] {
                Some(timing) => store.transition(self.node, value, timing),
                None if first => store.present(self.node, value),
                None => store.transition(self.node, value, Timing::default()),
            }
        }
        if let Some(timing) = color_move {
            store.transition(self.node, LookValue::TextColor(color(text_color)), timing);
        }
        if shown_border && changed(LOOK + 3) {
            store.set_border(self.node, stroke(border));
            store.set_border_look(self.node, border_look(border));
        }
        if shown(SHADOW) && changed(SHADOW) {
            store.set_shadows(self.node, &casts(shadow));
        }
        if shown(TEXT_SHADOW) && changed(TEXT_SHADOW) {
            store.set_text_shadows(self.node, &text_shadows(text_shadow));
        }
        // A background's first color is the box's fill, the one a
        // transition moves; the layers past it paint over it.
        let (base, layers) = fills(background);
        if shown_background.is_some() && changed(LOOK) && !sheet {
            // An image layer's packaged bytes go to the table as an
            // `Image`'s do, so a picture shown only as a fill loads too.
            for layer in &layers {
                if let FillLayer::Image { resource, .. } = layer {
                    offer(store, delivery.host, *resource);
                }
            }
            store.set_background_layers(self.node, layers);
        }
        // A `BlurView` without a backdrop of its own is the standard glass.
        let glass = control.kind == ControlKind::Glass;
        if (shown(BACKDROP) || glass) && (first || changed(BACKDROP)) {
            let backdrop = match backdrop {
                Value::Nil if glass => Some(Backdrop::GLASS),
                given => frost(given),
            };
            store.set_backdrop(self.node, backdrop);
        }
        if shown(GLASS_MERGE) && (first || changed(GLASS_MERGE)) {
            store.set_glass_merge(self.node, dp(glass_merge).max(0.0));
        }
        if shown(CORNER_SHAPE) && (first || changed(CORNER_SHAPE)) {
            store.set_corner_shape(self.node, curve(corner_shape));
        }
        if shown(RASTERIZE) && (first || changed(RASTERIZE)) {
            store.set_rasterized(self.node, truth(rasterize, false));
        }
        if shown(CONCENTRIC) && (first || changed(CONCENTRIC)) {
            store.set_concentric(self.node, truth(concentric, false));
        }
        if shown(ADAPTIVE_INK) && (first || changed(ADAPTIVE_INK)) {
            store.set_adaptive_ink(self.node, truth(adaptive_ink, false));
        }
        // A press ripples a button or a chip the platform's way, unless its
        // `ripple` says otherwise.
        let rippled = ripples_natively(control.kind);
        if (shown(RIPPLE) || rippled) && (first || changed(RIPPLE)) {
            store.set_ripple(self.node, truth(ripple, rippled));
        }
        // Its `paint` draws it and its subtree through the program, which
        // samples what they drew; a value that is not the program's
        // parameters, or a program sampling other than one texture, draws
        // it as it is. A parameter change under the program it is drawn
        // through replaces only the parameters.
        if shown(PAINT) && (first || changed(PAINT) || repainted) {
            let drawn = paint_program
                .as_ref()
                .and_then(|program| Some((program, encode_paint(&program.layout, &shows[PAINT])?)));
            match drawn {
                Some((program, params)) if !repainted => {
                    store.set_paint_program_params(self.node, params);
                    self.paint_program = Some(Arc::clone(program));
                }
                Some((program, params)) => {
                    store.set_paint_program(self.node, program, params);
                    self.paint_program = Some(Arc::clone(program));
                }
                None => {
                    store.clear_paint_program(self.node);
                    self.paint_program = None;
                }
            }
        }
        for (at, entry, value) in [
            (
                LOOK,
                shown_background,
                LookValue::Fill(match base {
                    None if (dialog || sheet) && no_fills(background) => SCRIM,
                    base => base.unwrap_or(Rgba::TRANSPARENT),
                }),
            ),
            (
                LOOK + 1,
                shown_opacity,
                LookValue::Opacity(float(opacity, 1.0)),
            ),
        ] {
            if entry.is_none() || !changed(at) {
                continue;
            }
            // A sheet's background is its scrim, dimmed as it shows.
            if let (true, LookValue::Fill(fill)) = (sheet, value) {
                store.set_sheet_scrim(self.node, fill);
                continue;
            }
            match (moves[at - LOOK], value) {
                (Some(timing), value) => store.transition(self.node, value, timing),
                (None, value) if first => store.present(self.node, value),
                (None, LookValue::Fill(fill)) => store.set_fill(self.node, fill),
                (None, LookValue::Opacity(opacity)) => store.set_opacity(self.node, opacity),
                (None, value) => store.present(self.node, value),
            }
        }
        if prior.is_some()
            && (0..LOOK)
                .chain(TEXT..TRANSLATE)
                .chain(PIECES..SHADOW)
                .chain([ACCESS_KEY, PAN_MARGIN, URL, REMOVABLE, WRAP])
                .chain(SLIDE..PAINT)
                .all(|at| !changed(at))
            && !repaint
        {
            Shows::keep(&mut self.shows, &shows, self.given);
            return;
        }
        if let Some(state) = self.kind.state {
            state(&mut delivery);
        }
        Shows::keep(&mut self.shows, &shows, self.given);
        self.program = program;
    }
}

/// What delivering to a node gives the code of its kind of control.
pub(crate) struct Delivery<'d, 'c> {
    node: NodeId,
    showing: Showing<'d>,
    /// A label's text as its `pieces` span it.
    spanned: Option<(String, Vec<TextSpan>)>,
    program: &'d Option<Arc<BrushProgram>>,
    parts: &'d mut Option<Parts>,
    /// The scope its entries run in.
    scope: &'d Scope,
    cx: &'d mut StructureCx<'c>,
    host: &'d mut ViewHost,
}

/// The code a kind of control runs on a delivery.
pub(crate) type Deliver = fn(&mut Delivery<'_, '_>);

/// The values a node showed, each one besides the default at its place: a
/// node shows a few of the [`SHOWN`] values, so it keeps those alone.
#[derive(Clone)]
pub(crate) struct Shows(Box<[(u8, Value)]>);

impl Shows {
    /// Every value, the default where none is kept.
    fn unpack(&self) -> [Value; SHOWN] {
        let mut out: [Value; SHOWN] = std::array::from_fn(|_| Value::default());
        for (at, value) in &self.0 {
            out[*at as usize] = value.clone();
        }
        out
    }

    /// Puts `value` in place of the one kept at `at`, when one is.
    fn put(&mut self, at: usize, value: Value) {
        if let Some((_, kept)) = self.0.iter_mut().find(|(kept, _)| *kept as usize == at) {
            *kept = value;
        }
    }

    /// Keeps `values` in `shows`: those `given` marks, a bit each, and any
    /// other besides the default. A node's given values stay the same, so a
    /// delivery after the first writes them where they are.
    fn keep(shows: &mut Option<Shows>, values: &[Value; SHOWN], given: u128) {
        let set = || {
            values
                .iter()
                .enumerate()
                .filter(move |&(at, value)| given & 1 << at != 0 || !matches!(value, Value::Nil))
        };
        let count = set().count();
        match shows {
            Some(Shows(kept)) if kept.len() == count => {
                for (slot, (at, value)) in kept.iter_mut().zip(set()) {
                    *slot = (at as u8, value.clone());
                }
            }
            _ => {
                *shows = Some(Shows(
                    set().map(|(at, value)| (at as u8, value.clone())).collect(),
                ));
            }
        }
    }
}

/// The values a node shows, as one delivery sees them.
#[derive(Clone, Copy)]
struct Showing<'d> {
    control: &'d Control,
    values: &'d [Value; SHOWN],
    /// What it showed before, `None` before its first delivery.
    prior: Option<&'d [Value; SHOWN]>,
    /// Whether the delivery shows every value anew.
    first: bool,
    /// The values an entry or an arm gives, a bit each.
    given: u128,
    /// Whether `prior` is what the node a reload replaced showed.
    reload: bool,
}

impl Showing<'_> {
    /// Whether the value at `at` is given, by an entry or an arm.
    fn given(&self, at: usize) -> bool {
        self.given & 1 << at != 0
    }

    /// Whether the value at `at` differs from the one shown before. One no
    /// entry or arm gives is the default both times, unless a reload
    /// replaced the node that showed it.
    fn changed(&self, at: usize) -> bool {
        self.prior
            .is_none_or(|prior| (self.reload || self.given(at)) && prior[at] != self.values[at])
    }

    /// The first character of its `access_key`.
    fn access_key(&self) -> Option<char> {
        let [key] = shown!(self, AccessKey);
        key.as_str().and_then(|key| key.chars().next())
    }

    /// The request showing `shown` in its text style.
    fn text(&self, shown: &Value) -> TextRequest {
        let [
            text_color,
            soft_wrap,
            font_weight,
            font_style,
            font_family,
            line_height,
            max_lines,
            overflow,
            align,
            outline,
        ] = shown!(
            self,
            TextColor,
            SoftWrap,
            FontWeight,
            FontStyle,
            FontFamily,
            LineHeight,
            MaxLines,
            Overflow,
            TextAlign,
            TextOutline,
        );
        TextRequest {
            spans: Vec::new(),
            text: shown.as_str().unwrap_or_default().to_owned(),
            font_size: FontSize::Inherited,
            color: if self.given(TEXT) {
                color(text_color)
            } else {
                COLOR
            },
            soft_wrap: truth(soft_wrap, false),
            locale: None,
            style: TextStyle {
                outline: text_outline(outline),
                ..text_style([
                    font_weight,
                    font_style,
                    font_family,
                    line_height,
                    max_lines,
                    overflow,
                    align,
                ])
            },
        }
    }
}

pub(crate) fn picker_parts(d: &mut Delivery<'_, '_>) {
    let [value, alpha, wheel] = shown!(d.showing, Value, Alpha, Wheel);
    let (alpha, wheel) = (truth(alpha, true), truth(wheel, false));
    show_picker(d.parts, d.node, d.cx, d.host, value, alpha, wheel);
}

pub(crate) fn combo_parts(d: &mut Delivery<'_, '_>) {
    let s = d.showing;
    let [value, placeholder, caption, options, free_text, empty_text] =
        shown!(s, Value, Placeholder, Caption, Options, FreeText, EmptyText);
    // Its parts are built again when what they are built from changes.
    let stale = [FIELD, CAPTION]
        .into_iter()
        .chain(LISTED..LISTED + 3)
        .any(|at| s.changed(at));
    let spec = ComboSpec {
        options: labels(options).into_iter().map(ComboOption::new).collect(),
        free: truth(free_text, false),
        placeholder: placeholder.as_str().unwrap_or_default().to_owned(),
        empty: empty_text
            .as_str()
            .map_or_else(|| ComboSpec::default().empty, str::to_owned),
        label: caption.as_str().map(str::to_owned),
        ..ComboSpec::default()
    };
    show_combo(d.parts, d.node, d.cx, d.host, spec, stale, value);
}

/// A select builds its parts inside its node from its `options`,
/// `placeholder` and `label` the first time it shows, once they are gone, or
/// again when one of those changes, and shows its `selected` option unless
/// it shows it already. Each choice runs the node's `selected_changed`
/// routes with the option's index.
pub(crate) fn select_parts(d: &mut Delivery<'_, '_>) {
    let s = d.showing;
    let [value, options, placeholder, caption] = shown!(s, Value, Options, Placeholder, Caption);
    let stale = [
        ControlInput::Options,
        ControlInput::Placeholder,
        ControlInput::Caption,
    ]
    .into_iter()
    .any(|input| s.changed(at(input)));
    let chosen = value.as_int().and_then(|i| usize::try_from(i).ok());
    let built = match d
        .parts
        .as_ref()
        .filter(|p| !stale && p.live(d.node, d.cx.store))
    {
        Some(Parts::Select(built)) => built.clone(),
        _ => {
            unbuild(d.parts, d.node, d.cx);
            d.host.prune_sinks(|n| d.cx.store.arena().is_live(n));
            let (this, node) = (d.host.this.clone(), d.node);
            let change: SelectChange = Rc::new(RefCell::new(
                move |ev: &mut viso_ui::EventCx<'_>, at: usize| {
                    let Some(host) = this.upgrade() else { return };
                    let Ok(mut host) = host.try_borrow_mut() else {
                        return;
                    };
                    let at = Value::Int(at as i64);
                    host.fire(node, EventRoute::SelectedChanged, field(at), ev);
                },
            ));
            let spec = SelectSpec {
                options: labels(options).into_iter().map(SelectOption::new).collect(),
                selected: chosen,
                placeholder: placeholder.as_str().map(str::to_owned),
                label: caption.as_str().map(str::to_owned),
                size: parts_size(d.cx.store, d.node),
                ..SelectSpec::default()
            };
            let mut build = BuildCx::with_parent(d.cx.store, d.cx.states, d.cx.bindings, d.node);
            let built = SelectParts::build(&mut build, &spec, None, Some(change));
            *d.parts = Some(Parts::Select(built));
            return;
        }
    };
    if built.selected() != chosen {
        built.select(d.cx, chosen);
    }
}

pub(crate) fn multi_select_parts(d: &mut Delivery<'_, '_>) {
    let s = d.showing;
    let [value, options, placeholder, caption, after] =
        shown!(s, Value, Options, Placeholder, Caption, Max);
    let stale = [
        ControlInput::Options,
        ControlInput::Placeholder,
        ControlInput::Caption,
        ControlInput::Max,
    ]
    .into_iter()
    .any(|input| s.changed(at(input)));
    let chosen = indices(value);
    let built = match d
        .parts
        .as_ref()
        .filter(|p| !stale && p.live(d.node, d.cx.store))
    {
        Some(Parts::MultiSelect(built)) => built.clone(),
        _ => {
            unbuild(d.parts, d.node, d.cx);
            d.host.prune_sinks(|n| d.cx.store.arena().is_live(n));
            let (this, node) = (d.host.this.clone(), d.node);
            let change: ChosenChange = Rc::new(RefCell::new(
                move |ev: &mut viso_ui::EventCx<'_>, chosen: &[usize]| {
                    let Some(host) = this.upgrade() else { return };
                    let Ok(mut host) = host.try_borrow_mut() else {
                        return;
                    };
                    let chosen = chosen.iter().map(|&i| Value::Int(i as i64)).collect();
                    host.fire(
                        node,
                        EventRoute::Changed,
                        field(Value::List(Rc::new(chosen))),
                        ev,
                    );
                },
            ));
            let spec = MultiSelectSpec {
                options: labels(options).into_iter().map(SelectOption::new).collect(),
                chosen,
                placeholder: placeholder.as_str().map(str::to_owned),
                label: caption.as_str().map(str::to_owned),
                summary_after: after
                    .as_int()
                    .and_then(|n| usize::try_from(n).ok())
                    .unwrap_or(3),
                size: parts_size(d.cx.store, d.node),
                ..MultiSelectSpec::default()
            };
            let mut build = BuildCx::with_parent(d.cx.store, d.cx.states, d.cx.bindings, d.node);
            let built = MultiSelectParts::build(&mut build, &spec, Some(change));
            *d.parts = Some(Parts::MultiSelect(built));
            return;
        }
    };
    if built.chosen() != chosen {
        built.choose(d.cx, &chosen);
    }
}

pub(crate) fn tag_field_parts(d: &mut Delivery<'_, '_>) {
    let s = d.showing;
    let [value, placeholder, caption, separator, max] =
        shown!(s, Value, Placeholder, Caption, Chord, Max);
    let stale = [
        ControlInput::Placeholder,
        ControlInput::Caption,
        ControlInput::Chord,
        ControlInput::Max,
    ]
    .into_iter()
    .any(|input| s.changed(at(input)));
    let tags = labels(value);
    let built = match d
        .parts
        .as_ref()
        .filter(|p| !stale && p.live(d.node, d.cx.store))
    {
        Some(Parts::Tags(built)) => built.clone(),
        _ => {
            unbuild(d.parts, d.node, d.cx);
            d.host.prune_sinks(|n| d.cx.store.arena().is_live(n));
            let (this, node) = (d.host.this.clone(), d.node);
            let change: TagsChange = Rc::new(RefCell::new(
                move |ev: &mut viso_ui::EventCx<'_>, tags: &[String]| {
                    let Some(host) = this.upgrade() else { return };
                    let Ok(mut host) = host.try_borrow_mut() else {
                        return;
                    };
                    let tags = tags.iter().map(|t| Value::str(t.as_str())).collect();
                    host.fire(
                        node,
                        EventRoute::Changed,
                        field(Value::List(Rc::new(tags))),
                        ev,
                    );
                },
            ));
            let spec = TagFieldSpec {
                tags,
                label: caption.as_str().unwrap_or_default().to_owned(),
                placeholder: placeholder.as_str().unwrap_or_default().to_owned(),
                separator: separator
                    .as_str()
                    .and_then(|s| s.chars().next())
                    .unwrap_or(','),
                max: max
                    .as_int()
                    .and_then(|n| usize::try_from(n).ok())
                    .filter(|&n| n > 0),
                size: parts_size(d.cx.store, d.node),
            };
            let mut build = BuildCx::with_parent(d.cx.store, d.cx.states, d.cx.bindings, d.node);
            let built = TagFieldParts::build(&mut build, &spec, Some(change));
            *d.parts = Some(Parts::Tags(built));
            return;
        }
    };
    if built.tags() != tags {
        built.set_tags(d.cx, &tags);
    }
}

/// Which picker of a date or a time a node is.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Dated {
    Calendar,
    DatePicker,
    TimePicker,
    RangeCalendar,
    DateRangePicker,
}

pub(crate) fn calendar_parts(d: &mut Delivery<'_, '_>) {
    dated(d, Dated::Calendar);
}

pub(crate) fn date_picker_parts(d: &mut Delivery<'_, '_>) {
    dated(d, Dated::DatePicker);
}

pub(crate) fn time_picker_parts(d: &mut Delivery<'_, '_>) {
    dated(d, Dated::TimePicker);
}

pub(crate) fn range_calendar_parts(d: &mut Delivery<'_, '_>) {
    dated(d, Dated::RangeCalendar);
}

pub(crate) fn date_range_picker_parts(d: &mut Delivery<'_, '_>) {
    dated(d, Dated::DateRangePicker);
}

/// The range a `DateRange` record holds.
fn range_of(value: &Value) -> Option<DateRange> {
    let [start, end] = value.fields()? else {
        return None;
    };
    Some(DateRange::new(date_of(start)?, date_of(end)?))
}

/// A range as a `DateRange` record.
fn range_value(range: DateRange) -> Value {
    Value::record([date_value(range.start), date_value(range.end)])
}

/// The date a `Date` record holds.
pub(crate) fn date_of(value: &Value) -> Option<Date> {
    let [year, month, day] = value.fields()? else {
        return None;
    };
    let int = |v: &Value| v.as_int();
    Date::new(
        i32::try_from(int(year)?).ok()?,
        u32::try_from(int(month)?).ok()?,
        u32::try_from(int(day)?).ok()?,
    )
}

/// The time a `Time` record holds.
pub(crate) fn time_of(value: &Value) -> Option<Time> {
    let [hour, minute, second] = value.fields()? else {
        return None;
    };
    let int = |v: &Value| v.as_int().and_then(|n| u32::try_from(n).ok());
    Time::new(int(hour)?, int(minute)?, int(second)?)
}

/// A date as a `Date` record.
fn date_value(date: Date) -> Value {
    Value::record([
        Value::Int(i64::from(date.year())),
        Value::Int(i64::from(date.month())),
        Value::Int(i64::from(date.day())),
    ])
}

/// A time as a `Time` record.
fn time_value(time: Time) -> Value {
    Value::record([
        Value::Int(i64::from(time.hour())),
        Value::Int(i64::from(time.minute())),
        Value::Int(i64::from(time.second())),
    ])
}

/// A calendar, a date picker, a time picker, a range calendar or a date
/// range picker: its date, time or range lives in cells of its parts, which
/// a new value writes; its other inputs build it again.
fn dated(d: &mut Delivery<'_, '_>, kind: Dated) {
    use viso_ui::Component;
    let s = d.showing;
    let [
        value,
        min,
        max,
        marks,
        caption,
        placeholder,
        precision,
        step,
        most,
    ] = shown!(
        s,
        Value,
        Min,
        Max,
        Marks,
        Caption,
        Placeholder,
        Precision,
        Step,
        MaxLength
    );
    let stale = [
        ControlInput::Min,
        ControlInput::Max,
        ControlInput::Marks,
        ControlInput::Caption,
        ControlInput::Placeholder,
        ControlInput::Precision,
        ControlInput::Step,
        ControlInput::MaxLength,
    ]
    .into_iter()
    .any(|input| s.changed(at(input)));
    let no_date = viso_ui::StateValue::Int(NO_DATE);
    let ranged = matches!(kind, Dated::RangeCalendar | Dated::DateRangePicker);
    let (held, held_end) = match kind {
        Dated::TimePicker => (
            time_of(value).map_or(viso_ui::StateValue::Int(NO_TIME), Time::to_state),
            None,
        ),
        _ if ranged => match range_of(value) {
            Some(r) => (r.start.to_state(), Some(r.end.to_state())),
            None => (no_date, Some(no_date)),
        },
        _ => (date_of(value).map_or(no_date, Date::to_state), None),
    };
    if let Some(Parts::Dated { cell, end, .. }) = d
        .parts
        .as_ref()
        .filter(|p| !stale && p.live(d.node, d.cx.store))
    {
        let (cell, end) = (*cell, *end);
        if d.cx.states.get(cell) != Some(held) {
            d.cx.states.set(cell, held);
        }
        if let (Some(end), Some(held)) = (end, held_end)
            && d.cx.states.get(end) != Some(held)
        {
            d.cx.states.set(end, held);
        }
        return;
    }
    unbuild(d.parts, d.node, d.cx);
    d.host.prune_sinks(|n| d.cx.store.arena().is_live(n));
    let (this, node) = (d.host.this.clone(), d.node);
    let fire = move |ev: &mut viso_ui::EventCx<'_>, value: Value| {
        let Some(host) = this.upgrade() else { return };
        let Ok(mut host) = host.try_borrow_mut() else {
            return;
        };
        host.fire(node, EventRoute::Changed, field(value), ev);
    };
    let label = caption.as_str().unwrap_or_default().to_owned();
    let mut build = BuildCx::with_parent(d.cx.store, d.cx.states, d.cx.bindings, d.node);
    let cell = build.state(held);
    let end = held_end.map(|held| build.state(held));
    let days = |v: &Value| {
        v.as_int()
            .and_then(|n| u32::try_from(n).ok())
            .filter(|&n| n > 0)
    };
    match kind {
        Dated::RangeCalendar | Dated::DateRangePicker => {
            let end = end.expect("a range's end");
            let on = move |ev: &mut viso_ui::EventCx<'_>, range: DateRange| {
                fire(ev, range_value(range));
            };
            let (min, max) = (date_of(min), date_of(max));
            if kind == Dated::RangeCalendar {
                let mut month = range_calendar(label)
                    .bind(cell, end)
                    .week_numbers(truth(marks, false))
                    .min_days(days(step).unwrap_or(1));
                if let Some(most) = days(most) {
                    month = month.max_days(most);
                }
                if let Some(min) = min {
                    month = month.min(min);
                }
                if let Some(max) = max {
                    month = month.max(max);
                }
                month.on_change(on).build(&mut build);
            } else {
                let mut picker = date_range_picker(label)
                    .bind(cell, end)
                    .week_numbers(truth(marks, false))
                    .min_days(days(step).unwrap_or(1));
                if let Some(most) = days(most) {
                    picker = picker.max_days(most);
                }
                if let Some(text) = placeholder.as_str() {
                    picker = picker.placeholder(text);
                }
                if let Some(min) = min {
                    picker = picker.min(min);
                }
                if let Some(max) = max {
                    picker = picker.max(max);
                }
                picker.on_change(on).build(&mut build);
            }
        }
        Dated::Calendar | Dated::DatePicker => {
            let on = move |ev: &mut viso_ui::EventCx<'_>, date: Date| fire(ev, date_value(date));
            let (min, max) = (date_of(min), date_of(max));
            if kind == Dated::Calendar {
                let mut month = month_calendar(label)
                    .bind(cell)
                    .week_numbers(truth(marks, false));
                if let Some(min) = min {
                    month = month.min(min);
                }
                if let Some(max) = max {
                    month = month.max(max);
                }
                month.on_change(on).build(&mut build);
            } else {
                let mut picker = date_picker(label)
                    .bind(cell)
                    .week_numbers(truth(marks, false));
                if let Some(text) = placeholder.as_str() {
                    picker = picker.placeholder(text);
                }
                if let Some(min) = min {
                    picker = picker.min(min);
                }
                if let Some(max) = max {
                    picker = picker.max(max);
                }
                picker.on_change(on).build(&mut build);
            }
        }
        Dated::TimePicker => {
            let mut picker = time_picker(label)
                .bind(cell)
                .seconds(truth(precision, false))
                .minute_step(
                    step.as_int()
                        .and_then(|n| u32::try_from(n).ok())
                        .filter(|&n| n > 0)
                        .unwrap_or(1),
                );
            if let Some(min) = time_of(min) {
                picker = picker.min(min);
            }
            if let Some(max) = time_of(max) {
                picker = picker.max(max);
            }
            picker
                .on_change(move |ev, time| fire(ev, time_value(time)))
                .build(&mut build);
        }
    }
    if let Some(root) = d.cx.store.arena().children(d.node).last() {
        *d.parts = Some(Parts::Dated { root, cell, end });
    }
}

pub(crate) fn wheel_picker_parts(d: &mut Delivery<'_, '_>) {
    let s = d.showing;
    let [value, options, caption] = shown!(s, Value, Options, Caption);
    let stale = [ControlInput::Options, ControlInput::Caption]
        .into_iter()
        .any(|input| s.changed(at(input)));
    let at = value
        .as_int()
        .and_then(|i| usize::try_from(i).ok())
        .unwrap_or(0);
    if let Some(Parts::Wheel(built)) = d
        .parts
        .as_ref()
        .filter(|p| !stale && p.live(d.node, d.cx.store))
    {
        let built = *built;
        if built.chosen(d.cx) != at {
            built.choose(d.cx, at);
        }
        return;
    }
    unbuild(d.parts, d.node, d.cx);
    d.host.prune_sinks(|n| d.cx.store.arena().is_live(n));
    let (this, node) = (d.host.this.clone(), d.node);
    let mut wheel = wheel_picker(labels(options))
        .chosen(at)
        .on_change(move |ev, at| {
            let Some(host) = this.upgrade() else { return };
            let Ok(mut host) = host.try_borrow_mut() else {
                return;
            };
            let at = Value::Int(at as i64);
            host.fire(node, EventRoute::SelectedChanged, field(at), ev);
        });
    if let Some(label) = caption.as_str().filter(|l| !l.is_empty()) {
        wheel = wheel.label(label);
    }
    let mut build = BuildCx::with_parent(d.cx.store, d.cx.states, d.cx.bindings, d.node);
    let built = wheel.build_parts(&mut build);
    *d.parts = Some(Parts::Wheel(built));
}

/// The bounds a `ValueRange` record holds, low first.
fn value_range(value: &Value) -> Option<(f32, f32)> {
    let [low, high] = value.fields()? else {
        return None;
    };
    let (low, high) = (low.as_float()? as f32, high.as_float()? as f32);
    Some((low.min(high), high.max(low)))
}

/// A range slider's two thumbs on its track, bound to the cells its bounds
/// live in; each change reports both as a `ValueRange`.
pub(crate) fn range_slider_parts(d: &mut Delivery<'_, '_>) {
    let s = d.showing;
    let [
        value,
        min,
        max,
        step,
        gap,
        marks,
        axis,
        names,
        caption,
        tint,
    ] = shown!(
        s, Value, Min, Max, Step, FillOrigin, Marks, Axis, Options, Caption, Tint
    );
    let stale = [
        ControlInput::Min,
        ControlInput::Max,
        ControlInput::Step,
        ControlInput::FillOrigin,
        ControlInput::Marks,
        ControlInput::Axis,
        ControlInput::Options,
        ControlInput::Caption,
        ControlInput::Tint,
    ]
    .into_iter()
    .any(|input| s.changed(at(input)));
    let (lo, hi) = (float(min, 0.0), float(max, 1.0));
    let (low, high) = value_range(value).unwrap_or((lo, hi));
    if let Some(Parts::Range(built)) = d
        .parts
        .as_ref()
        .filter(|p| !stale && p.live(d.node, d.cx.store))
    {
        let built = *built;
        if built.bounds(&*d.cx) != (low, high) {
            built.set_bounds(d.cx, low, high);
        }
        return;
    }
    unbuild(d.parts, d.node, d.cx);
    d.host.prune_sinks(|n| d.cx.store.arena().is_live(n));
    let (this, node) = (d.host.this.clone(), d.node);
    let mut slider = range_slider(caption.as_str().unwrap_or_default())
        .range(lo, hi)
        .values(low, high)
        .min_gap(float(gap, 0.0))
        .marks(truth(marks, false))
        .on_change(move |ev, low, high| {
            let Some(host) = this.upgrade() else { return };
            let Ok(mut host) = host.try_borrow_mut() else {
                return;
            };
            let value =
                Value::record([Value::Float(f64::from(low)), Value::Float(f64::from(high))]);
            host.fire(node, EventRoute::Changed, field(value), ev);
        });
    if let Some(step) = step.as_float().filter(|s| *s > 0.0) {
        slider = slider.step(step as f32);
    }
    if let [low_name, high_name] = labels(names).as_slice() {
        slider = slider.thumb_labels(low_name.clone(), high_name.clone());
    }
    if axis.as_int() == Some(1) {
        slider = slider.vertical();
    }
    // An axis the node sizes the track fills; one it fits takes the
    // slider's own length.
    let fit = Sizing {
        width: Length::Fit,
        height: Length::Fit,
    };
    let own = d.cx.store.size_request(d.node).unwrap_or(fit);
    let follow = |l: Length| match l {
        Length::Fit => Length::Fit,
        _ => Length::Fill { weight: 1.0 },
    };
    let mut style = SliderStyle {
        size: Sizing {
            width: follow(own.width),
            height: follow(own.height),
        },
        ..Default::default()
    };
    if tint.as_int().is_some() {
        style.fill = color(tint);
    }
    let mut build = BuildCx::with_parent(d.cx.store, d.cx.states, d.cx.bindings, d.node);
    let built = slider.style(style).build_parts(&mut build);
    *d.parts = Some(Parts::Range(built));
}

/// A count a value holds: a non-negative int, `or` for any other.
fn count(value: &Value, or: u32) -> u32 {
    value
        .as_int()
        .and_then(|n| u32::try_from(n).ok())
        .unwrap_or(or)
}

/// Whether the parts inside the node may stay, none of the inputs they were
/// built from having changed.
fn kept(d: &Delivery<'_, '_>, built_from: &[ControlInput]) -> bool {
    !built_from.iter().any(|&input| d.showing.changed(at(input)))
        && d.parts.as_ref().is_some_and(|p| p.live(d.node, d.cx.store))
}

/// Takes down the parts inside the node, and the event sinks they held.
fn clear(d: &mut Delivery<'_, '_>) {
    unbuild(d.parts, d.node, d.cx);
    d.host.prune_sinks(|n| d.cx.store.arena().is_live(n));
}

/// What fires the node's `route` event with `value`.
fn firing(
    d: &Delivery<'_, '_>,
    route: EventRoute,
) -> impl Fn(&mut viso_ui::EventCx<'_>, Value) + 'static {
    let (this, node) = (d.host.this.clone(), d.node);
    move |ev, value| {
        let Some(host) = this.upgrade() else { return };
        let Ok(mut host) = host.try_borrow_mut() else {
            return;
        };
        host.fire(node, route, field(value), ev);
    }
}

/// A rating's stars, its score in a cell of its own; each score chosen is
/// reported.
pub(crate) fn rating_parts(d: &mut Delivery<'_, '_>) {
    let [value, max, clearable, read_only, caption, tint] =
        shown!(d.showing, Value, Max, Wrap, FreeText, Caption, Tint);
    let score = count(value, 0);
    let from = [
        ControlInput::Max,
        ControlInput::Wrap,
        ControlInput::FreeText,
        ControlInput::Caption,
        ControlInput::Tint,
    ];
    if kept(d, &from)
        && let Some(Parts::Rating(built)) = d.parts.as_ref()
    {
        let built = *built;
        if built.score(&*d.cx) != score {
            built.set_score(d.cx, score);
        }
        return;
    }
    let mut stars = rating(score)
        .max(count(max, 5))
        .clearable(truth(clearable, false))
        .read_only(truth(read_only, false));
    if let Some(label) = caption.as_str().filter(|l| !l.is_empty()) {
        stars = stars.label(label);
    }
    if tint.as_int().is_some() {
        stars = stars.style(RatingStyle {
            on: color(tint),
            ..RatingStyle::default()
        });
    }
    clear(d);
    let fire = firing(d, EventRoute::Changed);
    let stars = stars.on_change(move |ev, n| fire(ev, Value::Int(i64::from(n))));
    let mut build = BuildCx::with_parent(d.cx.store, d.cx.states, d.cx.bindings, d.node);
    let built = stars.build_parts(&mut build);
    *d.parts = Some(Parts::Rating(built));
}

/// A pagination's buttons, its page in a cell of its own; each page gone to
/// is reported.
pub(crate) fn pagination_parts(d: &mut Delivery<'_, '_>) {
    let [current, total, siblings] = shown!(d.showing, Value, Max, Step);
    let page = count(current, 1).max(1);
    if kept(d, &[ControlInput::Max, ControlInput::Step])
        && let Some(Parts::Pagination(built)) = d.parts.as_ref()
    {
        let built = *built;
        if built.page(&*d.cx) != page {
            built.set_page(d.cx, page);
        }
        return;
    }
    clear(d);
    let fire = firing(d, EventRoute::CurrentChanged);
    let pages = pagination(count(total, 1))
        .page(page)
        .siblings(count(siblings, 1))
        .on_change(move |ev, n| fire(ev, Value::Int(i64::from(n))));
    let mut build = BuildCx::with_parent(d.cx.store, d.cx.states, d.cx.bindings, d.node);
    let built = pages.build_parts(&mut build);
    *d.parts = Some(Parts::Pagination(built));
}

/// A breadcrumb's steps, built again as they change; each earlier step
/// chosen is reported by its index.
pub(crate) fn breadcrumb_parts(d: &mut Delivery<'_, '_>) {
    let [steps, most, separator] = shown!(d.showing, Options, Max, Chord);
    let from = [
        ControlInput::Options,
        ControlInput::Max,
        ControlInput::Chord,
    ];
    if kept(d, &from) {
        return;
    }
    let mut path = breadcrumb(labels(steps));
    if let Some(most) = most
        .as_int()
        .and_then(|n| usize::try_from(n).ok())
        .filter(|&n| n > 0)
    {
        path = path.max_shown(most);
    }
    if let Some(separator) = separator.as_str().filter(|s| !s.is_empty()) {
        path = path.style(BreadcrumbStyle {
            separator: separator.to_owned(),
            ..BreadcrumbStyle::default()
        });
    }
    clear(d);
    let fire = firing(d, EventRoute::SelectedChanged);
    let path = path.on_select(move |ev, at| fire(ev, Value::Int(at as i64)));
    let mut build = BuildCx::with_parent(d.cx.store, d.cx.states, d.cx.bindings, d.node);
    let root = path.build_parts(&mut build);
    *d.parts = Some(Parts::Built(root));
}

/// A speed dial's main button and actions, built again as its label or
/// actions change; the action picked is reported by its index.
pub(crate) fn speed_dial_parts(d: &mut Delivery<'_, '_>) {
    let [label, actions] = shown!(d.showing, Caption, Options);
    if kept(d, &[ControlInput::Caption, ControlInput::Options]) {
        return;
    }
    clear(d);
    let mut dial = speed_dial(label.as_str().unwrap_or_default());
    for (at, caption) in labels(actions).into_iter().enumerate() {
        let fire = firing(d, EventRoute::SelectedChanged);
        dial = dial.action(caption, move |ev| fire(ev, Value::Int(at as i64)));
    }
    let mut build = BuildCx::with_parent(d.cx.store, d.cx.states, d.cx.bindings, d.node);
    let root = dial.build_parts(&mut build);
    *d.parts = Some(Parts::Built(root));
}

/// A radial menu's ring, built again as its items or name change, inside the
/// node a secondary or a long press on which opens it; the item picked is
/// reported by its place.
pub(crate) fn radial_parts(d: &mut Delivery<'_, '_>) {
    use viso_ui::radial_menu::{RadialMenuStyle, RadialParts, radial_item};
    let [items, label] = shown!(d.showing, Options, Caption);
    // A reload attaches the node again, which forgets its long press.
    d.cx.store.set_long_pressable(d.node, true);
    if kept(d, &[ControlInput::Options, ControlInput::Caption]) {
        return;
    }
    clear(d);
    let mut choices = Vec::new();
    if let Value::List(items) = items {
        for (at, item) in items.iter().enumerate() {
            let Value::Agg(item) = item else { continue };
            let text = item
                .fields
                .first()
                .and_then(Value::as_str)
                .unwrap_or_default();
            let fire = firing(d, EventRoute::SelectedChanged);
            let mut choice = radial_item(text).on_pick(move |ev| fire(ev, Value::Int(at as i64)));
            if !truth(item.fields.get(1).unwrap_or(&Value::Nil), true) {
                choice = choice.disabled();
            }
            choices.push(choice);
        }
    }
    let label = label.as_str().filter(|l| !l.is_empty());
    let node = d.node;
    let mut build = BuildCx::with_parent(d.cx.store, d.cx.states, d.cx.bindings, node);
    let parts = RadialParts::build(
        &mut build,
        node,
        &choices,
        &RadialMenuStyle::default(),
        label,
    );
    d.host.set_radial(node, parts.clone());
    *d.parts = Some(Parts::Built(parts.ring()));
}

/// A toolbar's tools, built again as its tools or names change, as wide as
/// the node; the tool pressed, in the row or the more list, is reported by
/// its index.
pub(crate) fn toolbar_parts(d: &mut Delivery<'_, '_>) {
    let [tools, label, more] = shown!(d.showing, Options, Caption, Placeholder);
    let from = [
        ControlInput::Options,
        ControlInput::Caption,
        ControlInput::Placeholder,
    ];
    if kept(d, &from) {
        return;
    }
    clear(d);
    let mut bar = toolbar().size(parts_size(d.cx.store, d.node));
    if let Some(label) = label.as_str().filter(|l| !l.is_empty()) {
        bar = bar.label(label);
    }
    if let Some(more) = more.as_str().filter(|l| !l.is_empty()) {
        bar = bar.more_label(more);
    }
    if let Value::List(tools) = tools {
        for (at, tool) in tools.iter().enumerate() {
            let Value::Agg(tool) = tool else { continue };
            let label = tool
                .fields
                .first()
                .and_then(Value::as_str)
                .unwrap_or_default();
            let priority = tool.fields.get(1).and_then(Value::as_int).unwrap_or(0);
            let fire = firing(d, EventRoute::SelectedChanged);
            let mut item = toolbar_item(label)
                .priority(i32::try_from(priority).unwrap_or(0))
                .on_press(move |ev| fire(ev, Value::Int(at as i64)));
            if !truth(tool.fields.get(2).unwrap_or(&Value::Nil), true) {
                item = item.disabled();
            }
            bar = bar.item(item);
        }
    }
    let mut build = BuildCx::with_parent(d.cx.store, d.cx.states, d.cx.bindings, d.node);
    let root = bar.build_parts(&mut build);
    *d.parts = Some(Parts::Built(root));
}

/// What fires the node's `route` signal, which carries nothing.
fn signalling(
    d: &Delivery<'_, '_>,
    route: EventRoute,
) -> impl Fn(&mut viso_ui::EventCx<'_>) + 'static {
    let (this, node) = (d.host.this.clone(), d.node);
    move |ev| {
        let Some(host) = this.upgrade() else { return };
        let Ok(mut host) = host.try_borrow_mut() else {
            return;
        };
        host.fire(node, route, Value::Nil, ev);
    }
}

/// The size the node asks for, `Fit` on an axis it does not size.
fn own_size(d: &Delivery<'_, '_>) -> Sizing {
    d.cx.store.size_request(d.node).unwrap_or(Sizing {
        width: Length::Fit,
        height: Length::Fit,
    })
}

/// `l`, or `fit` where it fits its content: parts filling an axis the node
/// sizes, and taking their own length on one it fits.
fn sized_or(l: Length, fit: f32) -> Length {
    match l {
        Length::Fit => Length::Fixed(fit),
        _ => Length::fill(),
    }
}

/// A skeleton's block, circle or lines, shimmering; built again as its
/// shape changes.
pub(crate) fn skeleton_parts(d: &mut Delivery<'_, '_>) {
    let [shape, lines, look] = shown!(d.showing, Value, Max, Fit);
    let from = [ControlInput::Value, ControlInput::Max, ControlInput::Fit];
    if kept(d, &from) {
        return;
    }
    let own = own_size(d);
    let block = match shape.as_int() {
        Some(1) => {
            let side = match own.width {
                Length::Fixed(side) => side,
                _ => 40.0,
            };
            skeleton_circle(side)
        }
        Some(2) => skeleton_lines(count(lines, 3).max(1), sized_or(own.width, 200.0)),
        _ => skeleton_rect(Sizing {
            width: sized_or(own.width, 120.0),
            height: sized_or(own.height, 16.0),
        }),
    };
    let block = block.look(match look.as_int() {
        Some(1) => viso_ui::ShimmerLook::Pulse,
        _ => viso_ui::ShimmerLook::Wave,
    });
    clear(d);
    let mut build = BuildCx::with_parent(d.cx.store, d.cx.states, d.cx.bindings, d.node);
    viso_ui::Component::build(&block, &mut build);
    let root = d.cx.store.arena().children(d.node).next();
    *d.parts = root.map(Parts::Built);
}

/// A placeholder shows its first child, the skeleton, named by its label
/// while it loads, and its second, the content, fading in once loaded.
pub(crate) fn placeholder(d: &mut Delivery<'_, '_>) {
    let [loading, caption] = shown!(d.showing, Value, Caption);
    let mut kids = d.cx.store.arena().children(d.node);
    let (Some(skeleton), Some(content)) = (kids.next(), kids.next()) else {
        return;
    };
    let on = truth(loading, false);
    show_loading(d.cx, on, skeleton, content, !d.showing.first);
    if d.showing.first || d.showing.changed(at(ControlInput::Caption)) {
        let label = caption
            .as_str()
            .filter(|l| !l.is_empty())
            .unwrap_or("Loading");
        let semantics =
            viso_ui::Semantics::role(viso_ui::Role::ProgressIndicator).with_label(label);
        d.cx.store.set_semantics(skeleton, semantics);
    }
}

/// A banner's strip, built again as what it shows changes; its action and
/// its close button are reported.
pub(crate) fn banner_parts(d: &mut Delivery<'_, '_>) {
    let [title, message, tone, action, dismissible] =
        shown!(d.showing, Caption, EmptyText, Value, Placeholder, Removable);
    let from = [
        ControlInput::Caption,
        ControlInput::EmptyText,
        ControlInput::Value,
        ControlInput::Placeholder,
        ControlInput::Removable,
    ];
    if kept(d, &from) {
        return;
    }
    let tone = match tone.as_int() {
        Some(1) => Tone::Success,
        Some(2) => Tone::Warning,
        Some(3) => Tone::Error,
        _ => Tone::Info,
    };
    let mut strip = banner(tone, title.as_str().unwrap_or_default());
    if let Some(message) = message.as_str().filter(|m| !m.is_empty()) {
        strip = strip.message(message);
    }
    clear(d);
    if let Some(action) = action.as_str().filter(|a| !a.is_empty()) {
        let fire = signalling(d, EventRoute::Triggered);
        strip = strip.action(action, move |ev| fire(ev));
    }
    if truth(dismissible, false) {
        let fire = signalling(d, EventRoute::Removed);
        strip = strip.dismiss_button(move |ev| fire(ev));
    }
    let mut build = BuildCx::with_parent(d.cx.store, d.cx.states, d.cx.bindings, d.node);
    let root = strip.build_parts(&mut build);
    *d.parts = Some(Parts::Built(root));
}

/// An empty state's column, built again as what it shows changes; its
/// action is reported.
pub(crate) fn empty_state_parts(d: &mut Delivery<'_, '_>) {
    let [title, message, glyph, action] = shown!(d.showing, Caption, EmptyText, Chord, Placeholder);
    let from = [
        ControlInput::Caption,
        ControlInput::EmptyText,
        ControlInput::Chord,
        ControlInput::Placeholder,
    ];
    if kept(d, &from) {
        return;
    }
    let mut empty = empty_state(title.as_str().unwrap_or_default());
    if let Some(message) = message.as_str().filter(|m| !m.is_empty()) {
        empty = empty.message(message);
    }
    if let Some(glyph) = glyph.as_str().filter(|g| !g.is_empty()) {
        empty = empty.glyph(glyph);
    }
    clear(d);
    if let Some(action) = action.as_str().filter(|a| !a.is_empty()) {
        let fire = signalling(d, EventRoute::Triggered);
        empty = empty.action(action, move |ev| fire(ev));
    }
    let mut build = BuildCx::with_parent(d.cx.store, d.cx.states, d.cx.bindings, d.node);
    let root = empty.build_parts(&mut build);
    *d.parts = Some(Parts::Built(root));
}

/// A timeline's rail of its entries, built again as they change.
pub(crate) fn timeline_parts(d: &mut Delivery<'_, '_>) {
    let [events] = shown!(d.showing, Options);
    if kept(d, &[ControlInput::Options]) {
        return;
    }
    let mut rail = timeline();
    if let Value::List(entries) = events {
        for entry in entries.iter() {
            let Value::Agg(entry) = entry else { continue };
            let text = |at: usize| {
                entry
                    .fields
                    .get(at)
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
            };
            let state = match entry.fields.get(3).and_then(Value::as_int) {
                Some(0) => EventState::Done,
                Some(1) => EventState::Current,
                _ => EventState::Pending,
            };
            let mut event = TimelineEvent::new(text(0).unwrap_or_default(), state);
            if let Some(time) = text(1) {
                event = event.time(time);
            }
            if let Some(detail) = text(2) {
                event = event.detail(detail);
            }
            rail = rail.event(event);
        }
    }
    clear(d);
    let mut build = BuildCx::with_parent(d.cx.store, d.cx.states, d.cx.bindings, d.node);
    let root = rail.build_parts(&mut build);
    *d.parts = Some(Parts::Built(root));
}

/// The indices a list of ints holds, ascending, each once.
fn indices(list: &Value) -> Vec<usize> {
    let mut at: Vec<usize> = match list {
        Value::List(items) => items
            .iter()
            .filter_map(|item| item.as_int().and_then(|i| usize::try_from(i).ok()))
            .collect(),
        _ => Vec::new(),
    };
    at.sort_unstable();
    at.dedup();
    at
}

pub(crate) fn router_parts(d: &mut Delivery<'_, '_>) {
    let [value] = shown!(d.showing, Value);
    show_router(d.parts, d.node, d.cx, d.host, value);
}

pub(crate) fn video_parts(d: &mut Delivery<'_, '_>) {
    let s = d.showing;
    if s.first || s.changed(CONTROLS) {
        let [controls] = shown!(s, Controls);
        show_video_controls(d.parts, d.node, d.cx, truth(controls, false));
    }
}

pub(crate) fn search_parts(d: &mut Delivery<'_, '_>) {
    let s = d.showing;
    let [value, placeholder, caption, options, debounce] =
        shown!(s, Value, Placeholder, Caption, Options, Debounce);
    let stale = [FIELD, CAPTION, LISTED + 3]
        .into_iter()
        .any(|at| s.changed(at));
    let spec = SearchSpec {
        placeholder: placeholder
            .as_str()
            .map_or_else(|| SearchSpec::default().placeholder, str::to_owned),
        label: caption.as_str().map(str::to_owned),
        debounce: debounce
            .as_float()
            .and_then(|s| Duration::try_from_secs_f64(s).ok())
            .unwrap_or_default(),
        ..SearchSpec::default()
    };
    let suggestions = s.changed(LISTED).then(|| labels(options));
    show_search(
        d.parts,
        d.node,
        d.cx,
        d.host,
        spec,
        stale,
        value,
        suggestions,
    );
}

pub(crate) fn code_parts(d: &mut Delivery<'_, '_>) {
    let s = d.showing;
    let [
        value,
        length,
        input_kind,
        secure,
        autofill,
        invalid,
        caption,
    ] = shown!(
        s, Value, MaxLength, InputKind, Secure, Autofill, Invalid, Caption
    );
    let stale = [
        FIELD + 1,
        at(ControlInput::InputKind),
        at(ControlInput::Autofill),
        at(ControlInput::MaxLength),
        CAPTION,
    ]
    .into_iter()
    .any(|at| s.changed(at));
    let given = |input| s.given(at(input));
    let spec = CodeSpec {
        length: length
            .as_int()
            .and_then(|n| usize::try_from(n).ok())
            .unwrap_or(CodeSpec::default().length),
        kind: if given(ControlInput::InputKind) {
            input_kind_of(input_kind)
        } else {
            InputKind::Digits
        },
        secure: truth(secure, false),
        autofill: if given(ControlInput::Autofill) {
            autofill_of(autofill)
        } else {
            CodeSpec::default().autofill
        },
        label: caption
            .as_str()
            .map_or_else(|| CodeSpec::default().label, str::to_owned),
        ..CodeSpec::default()
    };
    show_code(
        d.parts,
        d.node,
        d.cx,
        d.host,
        spec,
        stale,
        value,
        truth(invalid, false),
    );
}

/// A viewer clips its content unless its `clip` says, and keeps the content
/// within its limits as they change.
pub(crate) fn viewer(d: &mut Delivery<'_, '_>) {
    let s = d.showing;
    let [min, max, pan_margin] = shown!(s, Min, Max, PanMargin);
    let store = &mut *d.cx.store;
    if s.first && !s.given(NODE + 4) {
        store.set_clip(d.node, true);
    }
    let limits = viso_ui::ViewerLimits {
        min_scale: float(min, 1.0),
        max_scale: float(max, 4.0),
        margin: dp(pan_margin),
    };
    store.set_viewer(d.node, Some(limits));
}

/// A swipe row takes its panels among its children, clipping them past its
/// edges unless its `clip` says; a full swipe runs on the edges its
/// `full_swipe` names, the trailing one unless set.
pub(crate) fn swipe_row(d: &mut Delivery<'_, '_>) {
    let s = d.showing;
    let [value] = shown!(s, Value);
    let store = &mut *d.cx.store;
    if s.first && !s.given(NODE + 4) {
        store.set_clip(d.node, true);
    }
    let full = value.as_int().unwrap_or(2);
    store.set_swipe_row_of_children(d.node, Some((full & 1 != 0, full & 2 != 0)));
}

/// A preview is a layer its parent, a drag source, shows as it is carried.
pub(crate) fn drag_preview(d: &mut Delivery<'_, '_>) {
    let store = &mut *d.cx.store;
    if d.showing.first {
        store.set_layer(d.node, true);
        if let Some(source) = store.arena().parent(d.node) {
            store.set_drag_preview(source, Some(d.node));
        }
    }
}

/// A row's panel of actions waits past the edge it names.
pub(crate) fn swipe_actions(d: &mut Delivery<'_, '_>) {
    let [value] = shown!(d.showing, Value);
    let edge = match value.as_int() {
        Some(0) => viso_ui::SwipeEdge::Leading,
        _ => viso_ui::SwipeEdge::Trailing,
    };
    d.cx.store.set_swipe_panel(d.node, Some(edge));
}

/// A key shortcut hears keys in the scope its value names, out of layout,
/// paint and the semantics tree whatever its look says.
pub(crate) fn shortcut(d: &mut Delivery<'_, '_>) {
    let [value] = shown!(d.showing, Value);
    let scope = match value.as_int() {
        Some(1) => viso_ui::ShortcutScope::Window,
        _ => viso_ui::ShortcutScope::Parent,
    };
    let store = &mut *d.cx.store;
    store.set_hidden(d.node, true);
    store.set_shortcut(d.node, Some(scope));
}

/// A focus scope keeps Tab inside it while its `trap` holds, and gives the
/// focus back when it goes away unless its `restore_focus` says not to.
pub(crate) fn focus_scope(d: &mut Delivery<'_, '_>) {
    let [trap, restore] = shown!(d.showing, Value, Wrap);
    let (trap, restore) = (truth(trap, false), truth(restore, true));
    d.cx.store.scope_focus(d.node, trap, restore);
}

/// A window drag area is a band the platform drags the window by.
pub(crate) fn window_drag(d: &mut Delivery<'_, '_>) {
    d.cx.store.push_draggable_region(d.node);
}

/// The room the system's window buttons take is as wide as they are and,
/// where its height is fixed or fits its content, as tall as the bar that
/// centres them, following the window as it goes full screen and back;
/// nothing where the window has none over its content.
pub(crate) fn window_buttons(d: &mut Delivery<'_, '_>) {
    d.cx.store.keep_buttons_room(d.node);
}

/// A handle carries the reorderable row it lies in, the pointer showing a
/// grab over it unless its `cursor` says.
pub(crate) fn reorder_handle(d: &mut Delivery<'_, '_>) {
    let s = d.showing;
    let store = &mut *d.cx.store;
    if s.first && !s.given(CURSOR) {
        store.set_cursor(d.node, Some(CursorIcon::Grab));
    }
    store.set_reorder_handle(d.node, true);
}

/// A navigation stack shows its current page, clipping the pages as they
/// trade places unless its `clip` says.
pub(crate) fn pages(d: &mut Delivery<'_, '_>) {
    let s = d.showing;
    let [value, paging] = shown!(s, Value, PageTransition);
    let store = &mut *d.cx.store;
    if s.first && !s.given(NODE + 4) {
        store.set_clip(d.node, true);
    }
    let page = value.as_int().and_then(|v| usize::try_from(v).ok());
    store.set_page(d.node, page, page_transition(paging));
}

/// A shader the view's table lacks, or a value that is not its parameters,
/// leaves the node as it is.
pub(crate) fn shader(d: &mut Delivery<'_, '_>) {
    let [value] = shown!(d.showing, Value);
    let (store, host) = (&mut *d.cx.store, &*d.host);
    if let Some(program) = d.program
        && let Some((params, images)) = encode_shader(&program.layout, value)
    {
        for &image in &images {
            offer(store, host, image);
        }
        store.set_shader(d.node, program, params, &images);
    }
}

/// A `url` shows in place of the `source`; an unbound source shows nothing.
pub(crate) fn asset(d: &mut Delivery<'_, '_>) {
    let [value, fit, tint, url, animate] = shown!(d.showing, Value, Fit, Tint, Url, Animate);
    let (store, host) = (&mut *d.cx.store, &*d.host);
    let fetched = url.as_str().filter(|url| !url.is_empty()).map(|url| {
        let asset = viso_ui::Asset::url(url);
        if let AssetSource::Url(url) = asset.source {
            store.assets_mut().locate(asset.id, AssetOrigin::Url(url));
        }
        asset.id
    });
    if let Some(resource) = fetched.or_else(|| {
        let resource = resource(value)?;
        offer(store, host, resource);
        Some(resource)
    }) {
        let tint = tint.as_int().map(|_| color(tint));
        store.set_asset(d.node, resource, asset_fit(fit), tint);
        store.set_asset_still(d.node, !truth(animate, true));
    }
}

/// A `url` plays in place of the `source`; with neither, it shows nothing.
pub(crate) fn video(d: &mut Delivery<'_, '_>) {
    let s = d.showing;
    let [
        value,
        fit,
        tint,
        url,
        playing,
        looping,
        muted,
        volume,
        rate,
        fullscreen,
    ] = shown!(
        s, Value, Fit, Tint, Url, Playing, Looping, Muted, Volume, Rate, Fullscreen
    );
    let store = &mut *d.cx.store;
    let source = match url.as_str().filter(|url| !url.is_empty()) {
        Some(url) if url.contains("://") => Some(VideoSource::url(url)),
        Some(url) if let Some(name) = url.strip_prefix("live:") => Some(VideoSource::live(name)),
        Some(path) => Some(VideoSource::file(path)),
        None => resource(value)
            .and_then(|resource| d.host.asset_bytes(resource))
            .map(|bytes| VideoSource::Bytes(bytes.clone())),
    };
    if let Some(source) = source {
        let tint = tint.as_int().map(|_| color(tint));
        store.set_video(d.node, &source, asset_fit(fit), tint);
        let playback = Playback {
            playing: truth(playing, false),
            looping: truth(looping, false),
            muted: truth(muted, false),
            volume: float(volume, 1.0).clamp(0.0, 1.0),
            rate: float(rate, 1.0),
        };
        store.declare_playback(d.node, playback);
    }
    if s.changed(FULLSCREEN) {
        store.set_fullscreen(d.node, truth(fullscreen, false));
    }
}

/// A camera view captures unless its `playing` says otherwise, from the
/// camera its `device` names, else the first its `facing` names, else the
/// default.
pub(crate) fn camera(d: &mut Delivery<'_, '_>) {
    let [value, fit, tint, url, playing, mirror] =
        shown!(d.showing, Value, Fit, Tint, Url, Playing, Mirror);
    let store = &mut *d.cx.store;
    let device = url.as_str().filter(|device| !device.is_empty());
    let camera = match (device, value.as_int()) {
        (Some(device), _) => Camera::id(device),
        (None, Some(facing)) => Camera::facing(match facing {
            0 => CameraFacing::Front,
            1 => CameraFacing::Back,
            _ => CameraFacing::External,
        }),
        (None, None) => Camera::default(),
    };
    let tint = tint.as_int().map(|_| color(tint));
    store.set_video(
        d.node,
        &VideoSource::Camera(camera),
        asset_fit_or(fit, AssetFit::Cover),
        tint,
    );
    store.set_video_mirror(d.node, mirror.as_int().map(|on| on != 0));
    let playback = Playback {
        playing: truth(playing, true),
        muted: true,
        ..Playback::default()
    };
    store.declare_playback(d.node, playback);
}

pub(crate) fn label(d: &mut Delivery<'_, '_>) {
    let s = d.showing;
    let [value, url, selectable] = shown!(s, Value, Url, Selectable);
    let (node, store) = (d.node, &mut *d.cx.store);
    // A link label's text is one link, in the link blue.
    let linked = url.as_str().filter(|url| !url.is_empty()).map(|url| {
        let shown = value.as_str().unwrap_or_default().to_owned();
        let mut style = SpanStyle::default().link(url);
        if !s.given(TEXT) {
            style = style.color(LINK);
        }
        let span = TextSpan {
            range: 0..shown.len(),
            style,
        };
        (shown, vec![span])
    });
    let mut request = match linked.or(d.spanned.take()) {
        Some((shown, spans)) => TextRequest {
            text: shown,
            spans,
            ..s.text(&Value::Nil)
        },
        None => s.text(value),
    };
    // A text shows its access key's cue.
    if let Some(key) = s.access_key() {
        request.cue(key);
    }
    // A radio group's option that is one caption draws the circle that fills
    // with its selection, and a segmented control's is a segment centred over
    // its thumb; a composed one draws its own.
    if s.first
        && store.arena().first_child(node).is_none()
        && store.check_mark(node).is_none()
        && store.semantics(node).is_some_and(|s| s.role == Role::Radio)
    {
        let checked = store
            .semantic_state(node)
            .and_then(|s| s.checked.or(s.selected))
            .unwrap_or(false);
        let segment = store
            .arena()
            .parent(node)
            .is_some_and(|parent| store.segments(parent).is_some());
        let shape = if segment {
            CheckShape::Segment
        } else {
            CheckShape::Radio
        };
        store.set_check_mark(node, Some(CheckMark { shape, checked }));
    }
    let selectable = truth(selectable, false);
    let was = store.field_marks(node).is_some();
    // A text takes the focus while it is selectable, unless its `focusable`
    // says.
    if selectable != was && !s.given(NODE + 1) {
        store.set_focusable(node, selectable);
    }
    if selectable {
        let multiline = request.soft_wrap;
        let seed = FieldSeed {
            request,
            valued: true,
            look: FieldLook {
                multiline,
                read_only: true,
                ..FieldLook::default()
            },
        };
        store.seed_text(node, seed);
    } else {
        if was {
            store.unmake_field(node);
        }
        store.set_text_request(node, request);
    }
}

pub(crate) fn text_input(d: &mut Delivery<'_, '_>) {
    let s = d.showing;
    let [
        value,
        placeholder,
        secure,
        multiline,
        input_kind,
        autofill,
        max_length,
        invalid,
    ] = shown!(
        s,
        Value,
        Placeholder,
        Secure,
        Multiline,
        InputKind,
        Autofill,
        MaxLength,
        Invalid
    );
    let valued = s.control.value.is_some() && (s.first || s.changed(VALUE)) && !echoes(d, value);
    let seed = FieldSeed {
        request: s.text(value),
        valued,
        look: FieldLook {
            placeholder: placeholder.as_str().unwrap_or_default().to_owned(),
            secure: truth(secure, false),
            multiline: truth(multiline, false),
            kind: input_kind_of(input_kind),
            autofill: autofill_of(autofill),
            max_length: max_length.as_int().and_then(|v| u32::try_from(v).ok()),
            filter: None,
            number: None,
            read_only: false,
        },
    };
    if valued {
        d.host.seeded_typed(d.node, d.cx.store);
    }
    let store = &mut *d.cx.store;
    store.seed_text(d.node, seed);
    let validity = store.validity(d.node);
    store.set_validity(
        d.node,
        Validity {
            invalid: truth(invalid, false),
            ..validity
        },
    );
}

/// Whether the text field `d` delivers to holds a text it reported that
/// shows as `value` through its `bind`'s converter: the text typed stands, as
/// `1.` does for the `1` it makes.
fn echoes(d: &mut Delivery<'_, '_>, value: &Value) -> bool {
    let (Some(entry), Some(shown)) = (d.showing.control.echo, value.as_str()) else {
        return false;
    };
    let Some(typed) = d.host.typed(d.node).cloned() else {
        return false;
    };
    match d.host.evaluate(entry, d.scope, Some(&typed), &*d.cx.states) {
        Ok(echo) => echo.as_str() == Some(shown),
        Err(fault) => {
            d.host.record_fault(fault);
            false
        }
    }
}

pub(crate) fn number(d: &mut Delivery<'_, '_>) {
    let s = d.showing;
    let [value, min, max, step, precision] = shown!(s, Value, Min, Max, Step, Precision);
    let format = number_format(min, max, step, precision);
    let number = format.settle(value.as_float().unwrap_or(format.origin()));
    let shown = Value::str(format.show(number));
    let seed = FieldSeed {
        request: s.text(&shown),
        valued: true,
        look: FieldLook {
            kind: number_kind(&format),
            number: Some(format),
            ..FieldLook::default()
        },
    };
    let store = &mut *d.cx.store;
    store.seed_text(d.node, seed);
    store.set_semantic_state(
        d.node,
        SemanticState::number(number, format.min, format.max),
    );
}

pub(crate) fn check(d: &mut Delivery<'_, '_>) {
    let s = d.showing;
    let [value, caption] = shown!(s, Value, Caption);
    let store = &mut *d.cx.store;
    let checked = value.as_int().is_some_and(|v| v != 0);
    store.set_semantic_state(d.node, SemanticState::checked(checked));
    let shape = match s.control.kind {
        ControlKind::Switch => CheckShape::Switch,
        _ => CheckShape::Box,
    };
    store.set_check_mark(d.node, Some(CheckMark { shape, checked }));
    // A check with no caption still shapes an empty one, which sizes and inks
    // its mark.
    captioned(s, store, d.node, caption);
}

/// A chip shows its caption on its body, selected or not when it selects,
/// with a cross when removable.
pub(crate) fn chip(d: &mut Delivery<'_, '_>) {
    let s = d.showing;
    let [value, caption, removable] = shown!(s, Value, Caption, Removable);
    let store = &mut *d.cx.store;
    let checked = value.as_int().is_some_and(|v| v != 0);
    if s.control.value.is_some() {
        store.set_semantic_state(d.node, SemanticState::checked(checked));
    }
    let shape = CheckShape::Chip {
        removable: truth(removable, false),
    };
    store.set_check_mark(d.node, Some(CheckMark { shape, checked }));
    captioned(s, store, d.node, caption);
}

/// Shapes a check's or a chip's `caption` as it first shows and as it or its
/// access key changes.
fn captioned(s: Showing<'_>, store: &mut NodeStore, node: NodeId, caption: &Value) {
    if s.first || (s.given(CAPTION) && s.changed(CAPTION)) || s.changed(ACCESS_KEY) {
        let mut request = s.text(caption);
        if let Some(key) = s.access_key() {
            request.cue(key);
        }
        store.set_text_request(node, request);
    }
}

/// A stepper inked its tint, or the text color, dims a half that can step no
/// further and reports its number within its bounds.
pub(crate) fn stepper(d: &mut Delivery<'_, '_>) {
    let s = d.showing;
    let [value, min, max, tint, wrap] = shown!(s, Value, Min, Max, Tint, Wrap);
    let store = &mut *d.cx.store;
    if s.first || s.changed(4) {
        let ink = tint.as_int().map_or(COLOR, |_| color(tint));
        let fill = viso_ui::fade(ink, 0.08);
        let stepper = viso_ui::stepper::Stepper::new(ink, fill);
        store.set_content_payload(d.node, Content::Stepper(stepper));
    }
    let at = value.as_float().unwrap_or(0.0);
    let (lo, hi) = (min.as_float(), max.as_float());
    let (lower, upper) = viso_ui::stepper::can_step(at, lo, hi, truth(wrap, false));
    store.show_stepper(d.node, lower, upper);
    let state = SemanticState::number(
        at,
        lo.unwrap_or(f64::NEG_INFINITY),
        hi.unwrap_or(f64::INFINITY),
    );
    store.set_semantic_state(d.node, state);
}

/// A slider fills its tint, or the accent, from its start or its origin,
/// along its axis or round a knob, its thumb easing to its value.
pub(crate) fn slider(d: &mut Delivery<'_, '_>) {
    let s = d.showing;
    let [value, min, max, tint, step, fill_origin, marks, axis] =
        shown!(s, Value, Min, Max, Tint, Step, FillOrigin, Marks, Axis);
    let (lo, hi) = (float(min, 0.0), float(max, 1.0));
    let grid = SliderRange::new(
        f64::from(lo),
        f64::from(hi),
        step.as_float().filter(|s| *s > 0.0),
    );
    let at = f64::from(float(value, lo));
    let shape = match (s.control.kind, axis) {
        (ControlKind::Knob, _) => SliderShape::Knob,
        (_, Value::Int(1)) => SliderShape::Bar(viso_ui::Axis::Column),
        _ => SliderShape::Bar(viso_ui::Axis::Row),
    };
    let fill = tint.as_int().map_or(ACCENT, |_| color(tint));
    let slider = SliderMark::new(shape, SLIDER_TRACK, fill, SLIDER_THUMB, grid.fraction(at))
        .with_origin(fill_origin.as_float().map(|o| grid.fraction(o)))
        .with_marks(if truth(marks, false) { grid.steps() } else { 0 });
    let store = &mut *d.cx.store;
    // A new slider stands at its value; one shown eases there.
    store.set_slider(d.node, slider);
    let state = SemanticState {
        value: Some(at as f32),
        range: Some((lo, hi)),
        ..SemanticState::default()
    };
    store.set_semantic_state(d.node, state);
}

/// A progress indicator with no value runs; one with a value shows its
/// fraction of `min..=max`.
pub(crate) fn progress(d: &mut Delivery<'_, '_>) {
    let s = d.showing;
    let [value, min, max, tint] = shown!(s, Value, Min, Max, Tint);
    let store = &mut *d.cx.store;
    let (lo, hi) = (float(min, 0.0), float(max, 1.0));
    let at = value
        .as_float()
        .map(|v| (v as f32).clamp(lo.min(hi), hi.max(lo)));
    let state = SemanticState {
        value: at,
        range: at.map(|_| (lo, hi)),
        ..SemanticState::default()
    };
    store.set_semantic_state(d.node, state);
    let fraction = at.map(|v| if hi > lo { (v - lo) / (hi - lo) } else { 0.0 });
    let (shape, natural) = match s.control.kind {
        ControlKind::Progress => (ProgressShape::Bar, BAR),
        _ => (ProgressShape::Ring, RING),
    };
    let ink = tint.as_int().map_or(ACCENT, |_| color(tint));
    store.set_progress(d.node, shape, natural, ink, fraction);
}

/// A level meter fills along its axis as far as its value stands in
/// `min..=max`, in its segments, rising at once and falling slowly; a needle
/// meter turns its needle there over its dial of ticks. Each reports the
/// value and the range.
pub(crate) fn meter(d: &mut Delivery<'_, '_>) {
    let s = d.showing;
    let [value, min, max, tint, ticks, axis] = shown!(s, Value, Min, Max, Tint, Ticks, Axis);
    let needle = s.control.kind == ControlKind::Needle;
    let (lo, hi) = (
        float(min, 0.0),
        float(max, if needle { 100.0 } else { 1.0 }),
    );
    let at = float(value, lo).clamp(lo.min(hi), hi.max(lo));
    let fraction = if hi > lo { (at - lo) / (hi - lo) } else { 0.0 };
    let count = |default: u16| {
        ticks
            .as_int()
            .map_or(default, |n| n.clamp(0, i64::from(u16::MAX)) as u16)
    };
    let mut ink = MeterInk::THEME;
    let tinted = tint.as_int().is_some().then(|| color(tint));
    let upright = axis.as_int() == Some(1);
    let mut meter = if needle {
        ink.needle = tinted.unwrap_or(ink.needle);
        Meter::needle(ink, DIAL, fraction)
    } else {
        ink.fill = tinted.unwrap_or(ink.fill);
        Meter::level(ink, if upright { UPRIGHT } else { LEVEL }, fraction)
    };
    match &mut meter.kind {
        MeterKind::Level {
            vertical, segments, ..
        } => {
            *vertical = upright;
            *segments = count(*segments);
        }
        MeterKind::Needle { ticks, .. } => *ticks = count(*ticks).max(2),
        _ => {}
    }
    let store = &mut *d.cx.store;
    store.set_meter(d.node, meter);
    let state = SemanticState::number(f64::from(at), f64::from(lo), f64::from(hi));
    store.set_semantic_state(d.node, state);
}

/// A QR code draws its text encoded at its error correction, black on white
/// or in the theme's foreground on its background, with its quiet zone; a
/// text too long for any symbol draws the light square alone.
pub(crate) fn qr_code(d: &mut Delivery<'_, '_>) {
    let s = d.showing;
    if !(s.first || s.changed(0) || QR.into_iter().any(|at| s.changed(at))) {
        return;
    }
    let [value, ecc, quiet, themed] = shown!(s, Value, Ecc, Quiet, Themed);
    let ecc = match ecc.as_int() {
        Some(0) => QrEcc::Low,
        Some(2) => QrEcc::Quartile,
        Some(3) => QrEcc::High,
        _ => QrEcc::Medium,
    };
    let quiet = quiet.as_int().map_or(4, |q| q.clamp(0, 64) as usize);
    let store = &mut *d.cx.store;
    let (dark, light) = match truth(themed, false) {
        true => {
            let palette = store.palette();
            (
                palette.resolve(ColorToken::Foreground.rgba()),
                palette.resolve(ColorToken::Background.rgba()),
            )
        }
        false => (Rgba::new(0.0, 0.0, 0.0, 1.0), Rgba::new(1.0, 1.0, 1.0, 1.0)),
    };
    let drawing = match QrCode::encode(value.as_str().unwrap_or_default(), ecc) {
        Ok(code) => code.drawing(dark, light, quiet),
        Err(_) => viso_ui::qr::blank_drawing(light),
    };
    store.set_drawing(d.node, drawing);
}

/// An icon draws its glyph to fill its box, in its tint or the theme's
/// foreground.
pub(crate) fn icon(d: &mut Delivery<'_, '_>) {
    let [name, tint] = shown!(d.showing, Value, Tint);
    let ink = tint
        .as_int()
        .map_or(ColorToken::Foreground.rgba(), |_| color(tint));
    let Some(glyph) = name.as_int().and_then(Glyph::at) else {
        return;
    };
    let drawing = viso_ui::glyphs::glyph_drawing(glyph, ink);
    let store = &mut *d.cx.store;
    store.set_content_payload(d.node, Content::Drawing(Box::new(drawing)));
}

/// A spinner turns while it shows.
pub(crate) fn spinner(d: &mut Delivery<'_, '_>) {
    let [tint] = shown!(d.showing, Tint);
    let store = &mut *d.cx.store;
    let ink = tint.as_int().map_or(ACCENT, |_| color(tint));
    if store.spinner(d.node).is_none() {
        let spinner = Spinner::new(SpinnerLook::native(), SPINNER, ink);
        store.set_content_payload(d.node, Content::Spinner(spinner));
        store.set_transform_origin(d.node, Alignment2D::Center);
        store.set_spinning(d.node, true);
    } else {
        store.set_spinner_color(d.node, ink);
    }
}

/// A badge shows its count up to its most centred on its pill, white on the
/// error red unless styled; with no count, a dot.
pub(crate) fn badge(d: &mut Delivery<'_, '_>) {
    let s = d.showing;
    let [value, max, tint] = shown!(s, Value, Max, Tint);
    let store = &mut *d.cx.store;
    let shown = value
        .as_int()
        .map_or_else(String::new, |c| badge_count(c, max.as_int().unwrap_or(99)));
    let mut request = s.text(&Value::str(shown));
    if !s.given(TEXT) {
        request.color = BADGE_INK;
    }
    if !s.given(TEXT + 2) {
        request.style.weight = FontWeight(500);
    }
    store.set_text_request(d.node, request);
    plate(store, d.node, s.first && !s.given(LOOK + 2));
    if (s.first || s.changed(4)) && !s.given(LOOK) {
        let fill = tint.as_int().map_or(BADGE_FILL, |_| color(tint));
        store.set_fill(d.node, fill);
    }
}

/// An avatar shows its picture cropped to its circle, or its name's
/// initials, white on the color the name picks unless styled.
pub(crate) fn avatar(d: &mut Delivery<'_, '_>) {
    let s = d.showing;
    let [value, tint, caption] = shown!(s, Value, Tint, Caption);
    let (store, host) = (&mut *d.cx.store, &*d.host);
    let name = caption.as_str().unwrap_or_default();
    if (s.first || s.changed(4) || s.changed(CAPTION)) && !s.given(LOOK) {
        let fill = tint
            .as_int()
            .map_or_else(|| avatar_fill(name), |_| color(tint));
        store.set_fill(d.node, fill);
    }
    match resource(value) {
        Some(picture) => {
            offer(store, host, picture);
            store.set_check_mark(d.node, None);
            store.set_asset(d.node, picture, AssetFit::Cover, None);
            if s.first && !s.given(LOOK + 2) {
                store.set_corner_radius(d.node, ROUND);
            }
        }
        None => {
            let mut request = s.text(&Value::str(initials(name)));
            if !s.given(TEXT) {
                request.color = BADGE_INK;
            }
            if !s.given(TEXT + 2) {
                request.style.weight = FontWeight(500);
            }
            store.set_text_request(d.node, request);
            plate(store, d.node, s.first && !s.given(LOOK + 2));
        }
    }
}

pub(crate) fn select_state(d: &mut Delivery<'_, '_>) {
    let [value] = shown!(d.showing, Value);
    select(d.cx.store, d.node, value.as_int().unwrap_or(0));
}

/// A segmented control's track, inked its tint or the text color, draws the
/// thumb under its selected segment; its caption items are segments, a
/// composed one draws its own.
pub(crate) fn segmented(d: &mut Delivery<'_, '_>) {
    let s = d.showing;
    let [value, tint] = shown!(s, Value, Tint);
    let (node, store) = (d.node, &mut *d.cx.store);
    let at = value.as_int().unwrap_or(0);
    if s.first || s.changed(4) {
        let ink = tint.as_int().map_or(COLOR, |_| color(tint));
        let faded = |a: f32| viso_ui::fade(ink, a);
        let shown = u32::try_from(at).ok();
        let segments = Segments::new(faded(0.24), faded(0.2), shown);
        store.set_content_payload(node, Content::Segments(segments));
        if !s.given(LOOK) {
            store.set_fill(node, faded(0.1));
        }
        if s.first && !s.given(LOOK + 2) {
            store.set_corner_radius(node, SEGMENTED_RADIUS);
        }
        let mut child = store.arena().first_child(node);
        while let Some(id) = child {
            child = store.arena().next_sibling(id);
            if let Some(mark) = store.check_mark(id)
                && mark.shape == CheckShape::Radio
            {
                let segment = CheckMark {
                    shape: CheckShape::Segment,
                    ..mark
                };
                store.set_check_mark(id, Some(segment));
            }
        }
    }
    select(store, node, at);
    store.select_segment(node, u32::try_from(at).ok());
}

pub(crate) fn disclosure(d: &mut Delivery<'_, '_>) {
    let [value] = shown!(d.showing, Value);
    let expanded = value.as_int().is_some_and(|v| v != 0);
    unfold(d.cx.store, d.node, expanded, d.showing.first, None);
}

/// A section of an accordion folds as a disclosure does, open while its
/// accordion's `open` names its place among the sections, and takes the
/// focus; its header says which of how many it is.
pub(crate) fn section(d: &mut Delivery<'_, '_>) {
    let [value] = shown!(d.showing, Value);
    let (store, node) = (&mut *d.cx.store, d.node);
    let Some(accordion) = store.arena().parent(node) else {
        return;
    };
    let (mut at, mut count) = (0, 0);
    for (i, id) in store.arena().children(accordion).enumerate() {
        if id == node {
            at = i as u32;
        }
        count += 1;
    }
    let expanded = value.as_int() == Some(i64::from(at));
    if d.showing.first {
        store.set_focusable(node, true);
    }
    unfold(
        store,
        node,
        expanded,
        d.showing.first,
        Some((at + 1, count)),
    );
}

/// Folds disclosure `node`'s body unless `expanded`, and says so of its
/// header, which stands `position` among its kind when one is given.
fn unfold(
    store: &mut NodeStore,
    node: NodeId,
    expanded: bool,
    first: bool,
    position: Option<(u32, u32)>,
) {
    store.set_folded(node, !expanded);
    let Some(header) = store.arena().first_child(node) else {
        return;
    };
    // A header that is one caption draws the chevron that turns with it; a
    // composed one, or a check, draws its own.
    let own = store
        .check_mark(header)
        .is_some_and(|mark| mark.shape != CheckShape::Chevron);
    if first && !own {
        let caption = store.arena().first_child(header).is_none();
        let chevron = CheckMark {
            shape: CheckShape::Chevron,
            checked: expanded,
        };
        store.set_check_mark(header, caption.then_some(chevron));
    }
    let state = SemanticState {
        expanded: Some(expanded),
        position,
        ..SemanticState::default()
    };
    store.set_semantic_state(header, state);
}

impl Shown {
    /// Evaluates its layout entries and lays the node out by each value that
    /// changed. `false` after a fault, which the host keeps and which leaves
    /// the node as it is.
    fn lay_out(&mut self, cx: &mut StructureCx<'_>, host: &mut ViewHost) -> bool {
        if self.control.layout.is_empty() {
            return true;
        }
        let mut laid = Vec::with_capacity(self.control.layout.len());
        for &(slot, base) in self.control.layout.iter() {
            let Ok(Some(entry)) = self.pick(Switched::Layout(slot), Some(base), cx, host) else {
                return false;
            };
            match host.evaluate(entry, &self.scope, None, &*cx.states) {
                Ok(value) => laid.push(value),
                Err(fault) => {
                    host.record_fault(fault);
                    return false;
                }
            }
        }
        let env = cx.store.length_env();
        let font = cx.store.resolved_font_size(self.node).unwrap_or(FONT_SIZE);
        let look = self.control.look;
        for (at, &(slot, _)) in self.control.layout.iter().enumerate() {
            if self
                .laid
                .as_ref()
                .is_some_and(|prior| prior[at] == laid[at])
            {
                continue;
            }
            // A fixed size moves in over its transition after the first
            // delivery.
            let transition = match slot {
                LayoutSlot::Width => look.width_transition,
                LayoutSlot::Height => look.height_transition,
                _ => None,
            }
            .filter(|_| self.laid.is_some());
            let timing = match transition.map(|t| host.evaluate(t, &self.scope, None, &*cx.states))
            {
                Some(Ok(spec)) => Some(timing(&spec)),
                Some(Err(fault)) => {
                    host.record_fault(fault);
                    None
                }
                None => None,
            };
            match (layout_value(slot, &laid[at], &env, font), timing) {
                (Ok(LayoutValue::Width(BoundSize::Fixed(terms))), Some(timing)) => {
                    cx.store.transition_size(self.node, true, terms, timing)
                }
                (Ok(LayoutValue::Height(BoundSize::Fixed(terms))), Some(timing)) => {
                    cx.store.transition_size(self.node, false, terms, timing)
                }
                (Ok(value), _) => cx.store.set_layout_value(self.node, value),
                (Err(message), _) => host.record_fault(Fault {
                    kind: FaultKind::Unsupported,
                    at: None,
                    message,
                }),
            }
        }
        self.laid = Some(laid.into());
        true
    }

    /// A Rust widget builds inside the node the first time it shows, or
    /// again once a reload names another widget, and is given each own
    /// property's value it does not hold. After a `reload` its events run
    /// the handlers the reload lowered.
    fn show_rust(
        &mut self,
        cx: &mut StructureCx<'_>,
        host: &mut ViewHost,
        reload: bool,
        changed: Option<&[StateId]>,
    ) {
        let Some(rust) = self.control.rust.as_deref() else {
            return;
        };
        let mut given = false;
        let built = match &self.parts {
            Some(Parts::Rust(built)) if built.borrow().name == &*rust.widget => {
                if reload {
                    built.borrow().events.route(&rust.events, &self.scope);
                }
                Rc::clone(built)
            }
            _ => {
                let Some(made) = host.widget(&rust.widget) else {
                    host.record_fault(Fault {
                        kind: FaultKind::Unsupported,
                        at: None,
                        message: format!(
                            "the Rust widget `{}` is not linked: the view is not given its package's widgets",
                            rust.widget
                        ),
                    });
                    return;
                };
                // A widget a reload replaced leaves its content behind.
                unbuild(&mut self.parts, self.node, cx);
                let events = WidgetEvents::new(host.this.clone());
                events.route(&rust.events, &self.scope);
                let mut widget = (made.new)();
                // Lent the lists, so a widget may build a virtual list.
                let mut build = BuildCx::with_parent(cx.store, cx.states, cx.bindings, self.node)
                    .with_lists(cx.lists);
                widget.build(&mut build, self.node, &events);
                let built = Rc::new(RefCell::new(Built {
                    name: made.name,
                    widget,
                    events,
                    shows: Vec::with_capacity(rust.properties.len()),
                    programs: Vec::new(),
                }));
                self.parts = Some(Parts::Rust(Rc::clone(&built)));
                given = true;
                built
            }
        };
        let mut built = built.borrow_mut();
        let built = &mut *built;
        // A widget just built or reloaded takes every value; else only those
        // whose entries read a cell that changed.
        let changed = changed.filter(|_| !given && !reload);
        let mut reads = Vec::new();
        for &(place, entry) in &rust.properties {
            if let Some(changed) = changed {
                reads.clear();
                host.entry_cells(entry, &self.scope, &mut reads);
                if !reads.iter().any(|cell| changed.contains(cell)) {
                    continue;
                }
            }
            let value = match host.evaluate(entry, &self.scope, None, &*cx.states) {
                Ok(value) => value,
                Err(fault) => {
                    host.record_fault(fault);
                    continue;
                }
            };
            let program = rust
                .shaders
                .binary_search_by_key(&place, |&(at, _)| at)
                .ok()
                .map(|k| host.shader(rust.shaders[k].1).cloned());
            // A shader the view's table lacks leaves the widget as it is.
            if let Some(None) = program {
                continue;
            }
            let program = program.flatten();
            let same_program = match (
                &program,
                built.programs.iter_mut().find(|(at, _)| *at == place),
            ) {
                (Some(next), Some((_, held))) => {
                    let same = Arc::ptr_eq(next, held);
                    *held = Arc::clone(next);
                    same
                }
                (Some(next), None) => {
                    built.programs.push((place, Arc::clone(next)));
                    false
                }
                (None, _) => true,
            };
            match built.shows.iter_mut().find(|(at, _)| *at == place) {
                Some((_, held)) if *held == value && same_program => continue,
                Some((_, held)) => *held = value.clone(),
                None => built.shows.push((place, value.clone())),
            }
            match &program {
                Some(program) => built
                    .widget
                    .set_shader(cx, usize::from(place), program, &value),
                None => built.widget.set(cx, usize::from(place), &value),
            }
            given = true;
        }
        if given {
            built.widget.settled(cx);
        }
    }

    /// The entry `input` shows now: that of the first of its arms whose
    /// condition holds, else `base`. `Err` after a fault, which the host
    /// keeps.
    fn pick(
        &self,
        target: Switched,
        base: Option<u32>,
        cx: &StructureCx<'_>,
        host: &mut ViewHost,
    ) -> Result<Option<u32>, ()> {
        for arm in self.control.arms.iter().filter(|arm| arm.target == target) {
            match arm.holds(self.node, cx.store, host, &self.scope, &*cx.states) {
                Ok(true) => return Ok(Some(arm.entry)),
                Ok(false) => {}
                Err(fault) => {
                    host.record_fault(fault);
                    return Err(());
                }
            }
        }
        Ok(base)
    }
}

/// What a node tells assistive technology, as its values evaluate.
struct Said<'a> {
    role: Role,
    live: LiveRegion,
    merged: bool,
    name: Option<&'a str>,
    hint: Option<&'a str>,
    value: Option<&'a str>,
    hidden: bool,
    heading_level: Option<u8>,
}

/// Gives `node` the semantics `said` says, unless it has them. An image
/// without a name is decoration: a mute group.
fn describe_node(store: &mut NodeStore, node: NodeId, said: &Said<'_>) {
    let role = match (said.role, said.name) {
        (Role::Image, None) => Role::Group,
        (role, _) => role,
    };
    let unchanged = store.semantics(node).is_some_and(|s| {
        s.role == role
            && s.label.as_deref() == said.name
            && s.hint.as_deref() == said.hint
            && s.value.as_deref() == said.value
            && s.live == said.live
            && s.hidden == said.hidden
            && s.heading_level == said.heading_level
            && s.merged == said.merged
    });
    if unchanged {
        return;
    }
    store.set_semantics(
        node,
        Semantics {
            role,
            label: said.name.map(str::to_owned),
            hint: said.hint.map(str::to_owned),
            value: said.value.map(str::to_owned),
            live: said.live,
            hidden: said.hidden,
            heading_level: said.heading_level,
            merged: said.merged,
        },
    );
}

/// A corner radius of half the shorter side: a pill, or a circle.
const ROUND: LengthTerms = LengthTerms {
    pct: 0.5,
    ..LengthTerms::ZERO
};

/// A segmented control's track's corner radius unless styled.
const SEGMENTED_RADIUS: LengthTerms = LengthTerms {
    dp: 8.0,
    ..LengthTerms::ZERO
};

/// Makes `node` a plate, its caption centred on its background, rounding it
/// to a pill when `round`.
fn plate(store: &mut NodeStore, node: NodeId, round: bool) {
    let plate = CheckMark {
        shape: CheckShape::Plate,
        checked: false,
    };
    store.set_check_mark(node, Some(plate));
    if round {
        store.set_corner_radius(node, ROUND);
    }
}

/// Marks the child of `node` at `selected` selected and each other child not.
fn select(store: &mut NodeStore, node: NodeId, selected: i64) {
    let links = |store: &NodeStore, id| store.arena().links(id);
    let mut child = links(store, node).and_then(|l| l.first_child);
    let mut index = 0;
    while let Some(id) = child {
        child = links(store, id).and_then(|l| l.next_sibling);
        let state = SemanticState {
            selected: Some(index == selected),
            ..SemanticState::default()
        };
        store.set_semantic_state(id, state);
        index += 1;
    }
}

/// The resource an `ImageAsset` or `SvgAsset` value names.
pub(crate) fn resource(value: &Value) -> Option<ResourceId> {
    let Value::Agg(asset) = value else {
        return None;
    };
    let id = asset.fields.first()?.as_int()?;
    Some(ResourceId(id.cast_unsigned()))
}

/// A colour picker builds its parts inside node `node` the first time it
/// shows, or again once they are gone, takes an opacity as `alpha` says and
/// a wheel as `wheel` says, and shows its `value` — a packed sRGB colour —
/// unless the colour it holds already reads as it. Each colour picked runs
/// the node's `changed` routes in `host`.
fn show_picker(
    parts: &mut Option<Parts>,
    node: NodeId,
    cx: &mut StructureCx<'_>,
    host: &mut ViewHost,
    value: &Value,
    alpha: bool,
    wheel: bool,
) {
    let held = value.as_int();
    let at = Rgba::from_packed;
    let built = match parts.as_ref().filter(|p| p.live(node, cx.store)) {
        Some(Parts::Picker(built)) => {
            built.configure(cx, alpha, wheel);
            built.clone()
        }
        _ => {
            host.prune_sinks(|n| cx.store.arena().is_live(n));
            host.seeded_typed(node, cx.store);
            let this = host.this.clone();
            let sink: PickSink = Box::new(move |ev, color| {
                let Some(host) = this.upgrade() else { return };
                let Ok(mut host) = host.try_borrow_mut() else {
                    return;
                };
                let color = Value::Int(i64::from(rgba32(color)));
                host.note_typed(node, color.clone());
                host.fire(node, EventRoute::Changed, field(color), ev);
            });
            // Unsized, it is the picker's own width; sized, its parts fill
            // it, the plane as tall as a fixed width asks.
            let mut style = ColorPickerStyle::default();
            let fill = match cx.store.layout_input(node).size().width {
                viso_ui::Length::Fixed(width) => {
                    style.width = width;
                    true
                }
                viso_ui::Length::Fit => false,
                _ => true,
            };
            let spec = PickerSpec {
                value: held.map_or(DEFAULT_COLOR.to_rgba(1.0), at),
                alpha,
                wheel,
                fill,
                style,
                ..PickerSpec::default()
            };
            let mut build = BuildCx::with_parent(cx.store, cx.states, cx.bindings, node);
            let built = ColorPickerParts::build(&mut build, spec, Some(sink));
            *parts = Some(Parts::Picker(built.clone()));
            built
        }
    };
    if let Some(held) = held
        && built.color(cx).to_packed() != held
    {
        host.seeded_typed(node, cx.store);
        built.show_color(cx, at(held));
    }
}

/// A router view node places the Rust router view its `navigator` — a
/// navigator handle `host` was given — inside node `node`, once: a node
/// replacing it in a reload takes the one it showed. A system
/// back action runs the node's `back_requested` routes first, and keeps the
/// page when one of them prevents its default.
fn show_router(
    parts: &mut Option<Parts>,
    node: NodeId,
    cx: &mut StructureCx<'_>,
    host: &mut ViewHost,
    navigator: &Value,
) {
    if parts.as_ref().is_some_and(|p| p.live(node, cx.store)) {
        return;
    }
    *parts = None;
    let Some(routes) = host.navigator(navigator) else {
        return;
    };
    let this = host.this.clone();
    let on_back: BackSink = Box::new(move |ev, request| {
        let Some(host) = this.upgrade() else { return };
        let Ok(mut host) = host.try_borrow_mut() else {
            return;
        };
        host.fire(node, EventRoute::BackRequested, Value::record([]), ev);
        if host.take_event_asks().prevent_default {
            request.prevent_default();
        }
    });
    if routes.place(cx, node, on_back)
        && let Some(root) = routes.placed(cx.store)
    {
        *parts = Some(Parts::Router(root));
    }
}

/// The parts the framework builds inside a node.
#[derive(Clone)]
enum Parts {
    Picker(ColorPickerParts),
    Combo(ComboParts),
    Select(SelectParts),
    MultiSelect(MultiSelectParts),
    Tags(TagFieldParts),
    /// A calendar's, a date picker's, a time picker's or a range's root,
    /// the cell its date, time or range's first day lives in, and a range's
    /// last.
    Dated {
        root: NodeId,
        cell: viso_ui::StateId,
        end: Option<viso_ui::StateId>,
    },
    Wheel(WheelParts),
    Range(RangeSliderParts),
    Rating(RatingParts),
    Pagination(PaginationParts),
    /// The root of parts that hold no state of their own.
    Built(NodeId),
    Search(SearchParts),
    Code(CodeParts),
    Tip(TooltipParts),
    /// What a popup keeps: its arrow, and where the focus was as it opened.
    Popup(Rc<PopupParts>),
    Video(VideoControls),
    /// The root of a placed router view.
    Router(NodeId),
    /// The row or title a menu item builds inside it.
    Menu(NodeId),
    /// A Rust widget, its content the node's children.
    Rust(Rc<RefCell<Built>>),
    /// A tour step's bubble, and where the step stands.
    Tour(Rc<TourParts>),
    /// A splitter's bar, wired on the bar node itself.
    Split(viso_ui::splitter::SplitBar),
    /// An adaptive split's panes, wired on its divider.
    Panes(viso_ui::adaptive_split::PaneSplit),
    /// Adaptive navigation's destinations, their list built inside its
    /// strip.
    Nav(viso_ui::adaptive_navigation::Destinations, NodeId),
    /// A dock's handle and the frame built inside it, which its panels moved
    /// into.
    Dock(viso_ui::dock::DockHandle, NodeId),
}

/// What a tour step keeps: its bubble, and where it stands.
pub(crate) struct TourParts {
    bubble: TourBubble,
    place: Place,
}

/// The tour round a step, the step's place among the tour's steps and how
/// many there are, as it last showed; its bubble's buttons read it.
type Place = Rc<std::cell::Cell<Option<(NodeId, usize, usize)>>>;

impl Parts {
    /// Their column; none for a Rust widget, whose content is the node's
    /// children.
    fn root(&self) -> Option<NodeId> {
        match self {
            Parts::Picker(parts) => Some(parts.column().id()),
            Parts::Combo(parts) => Some(parts.root().id()),
            Parts::Select(parts) => Some(parts.root()),
            Parts::MultiSelect(parts) => Some(parts.root()),
            Parts::Tags(parts) => Some(parts.root()),
            Parts::Dated { root, .. } => Some(*root),
            Parts::Wheel(parts) => Some(parts.root()),
            Parts::Range(parts) => Some(parts.root()),
            Parts::Rating(parts) => Some(parts.root()),
            Parts::Pagination(parts) => Some(parts.root()),
            Parts::Search(parts) => Some(parts.root().id()),
            Parts::Code(parts) => Some(parts.root().id()),
            Parts::Tip(parts) => Some(parts.bubble()),
            Parts::Tour(parts) => Some(parts.bubble.node()),
            Parts::Popup(parts) => parts.arrow.get(),
            Parts::Video(parts) => Some(parts.root()),
            Parts::Router(root)
            | Parts::Menu(root)
            | Parts::Built(root)
            | Parts::Nav(_, root)
            | Parts::Dock(_, root) => Some(*root),
            Parts::Rust(_) | Parts::Split(_) | Parts::Panes(_) => None,
        }
    }

    /// Whether they still stand inside node `node`.
    fn live(&self, node: NodeId, store: &NodeStore) -> bool {
        match self.root() {
            Some(root) => store.arena().is_live(root) && store.parent(root) == Some(node),
            None => store.arena().is_live(node),
        }
    }
}

/// What a popup keeps across its deliveries.
#[derive(Default)]
pub(crate) struct PopupParts {
    /// The arrow from its content to its anchor, once it has had one.
    arrow: std::cell::Cell<Option<NodeId>>,
    /// Where the focus was as it opened, which it goes back to as it closes.
    returns: std::cell::Cell<Option<NodeId>>,
}

/// How a popup's content or a tooltip sits against what it hangs off, as
/// a `Placement` variant says: the side, then where along it they line up.
fn placement(value: &Value, arrow: bool) -> viso_ui::Anchoring {
    use viso_ui::{AnchorAlign, Anchoring, Side};
    let at = value.as_int().unwrap_or(0);
    let side = match at / 3 {
        1 => Side::Top,
        2 => Side::Start,
        3 => Side::End,
        _ => Side::Bottom,
    };
    let align = match at % 3 {
        1 => AnchorAlign::Start,
        2 => AnchorAlign::End,
        _ => AnchorAlign::Center,
    };
    Anchoring {
        side,
        align,
        gap: if arrow { POPUP_ARROW * 0.75 } else { 6.0 },
        arrow_inset: if arrow { 8.0 + POPUP_ARROW * 0.75 } else { 0.0 },
        ..Anchoring::default()
    }
}

/// The side of a popup's arrow, a square turned to a diamond.
const POPUP_ARROW: f32 = 12.0;

/// Whether node `id` is `root` or lies under it.
fn within(store: &NodeStore, id: NodeId, root: NodeId) -> bool {
    let mut at = Some(id);
    while let Some(node) = at {
        if node == root {
            return true;
        }
        at = store.parent(node);
    }
    false
}

/// A popup's first child is its anchor and the rest its content, each an
/// anchored layer against the anchor where its `placement` says, shown
/// while it is `open`, and closed by a press outside it or Escape unless it
/// is not `dismissible`, which its own response reports. Opening takes the
/// focus into the content and closing gives it back. An `arrow` colour
/// draws a diamond from the content to the anchor's middle.
pub(crate) fn popup(d: &mut Delivery<'_, '_>) {
    let s = d.showing;
    let [value, place, arrow, dismissible, matched, visible] =
        shown!(s, Value, Axis, Tint, Wrap, FreeText, Visible);
    let parts = match d.parts {
        Some(Parts::Popup(parts)) => Rc::clone(parts),
        _ => {
            let parts = Rc::new(PopupParts::default());
            *d.parts = Some(Parts::Popup(Rc::clone(&parts)));
            parts
        }
    };
    let node = d.node;
    let built = parts.arrow.get().filter(|&a| d.cx.store.arena().is_live(a));
    let kids: Vec<NodeId> =
        d.cx.store
            .arena()
            .children(node)
            .filter(|&kid| Some(kid) != built)
            .collect();
    let Some((&anchor, content)) = kids.split_first() else {
        return;
    };
    let ink = (!matches!(arrow, Value::Nil)).then(|| color(arrow));
    let arrow = match (ink, built) {
        (Some(ink), Some(arrow)) => {
            d.cx.store.set_fill(arrow, ink);
            Some(arrow)
        }
        (Some(ink), None) => {
            let mut build = BuildCx::with_parent(d.cx.store, d.cx.states, d.cx.bindings, node);
            let arrow = build
                .leaf(viso_ui::LeafStyle {
                    size: viso_ui::Sizing::fixed(POPUP_ARROW, POPUP_ARROW),
                    style: viso_ui::BoxStyle::solid(ink),
                })
                .id();
            let store = &mut *d.cx.store;
            // It paints under the content, met before it in the tree.
            store.arena_detach(arrow);
            store.arena_insert_before(node, arrow, Some(anchor));
            // A layer of its own size against the anchor, which the
            // content's placement moves to where it points from.
            store.set_anchor(arrow, Some((anchor, viso_ui::Anchoring::default())));
            store.set_hittable(arrow, false);
            store.set_turn(
                arrow,
                viso_ui::Turn {
                    rotation: std::f32::consts::FRAC_PI_4,
                    ..viso_ui::Turn::NONE
                },
            );
            parts.arrow.set(Some(arrow));
            Some(arrow)
        }
        (None, Some(arrow)) => {
            d.cx.store.set_hidden(arrow, true);
            None
        }
        (None, None) => None,
    };
    let store = &mut *d.cx.store;
    let how = viso_ui::Anchoring {
        match_anchor: truth(matched, false),
        ..placement(place, arrow.is_some())
    };
    let open = truth(value, false) && truth(visible, true);
    let light = truth(dismissible, true);
    for &layer in content {
        store.set_anchor(layer, Some((anchor, how)));
        store.set_light_dismiss(layer, light);
        store.set_dismiss_to(layer, Some(node));
    }
    if let Some(&front) = content.first() {
        store.set_anchor_arrow(front, arrow);
    }
    if let Some(arrow) = arrow {
        store.set_hidden(arrow, !open);
    }
    if !(s.first || s.changed(VALUE) || s.changed(NODE)) {
        return;
    }
    for &layer in content {
        store.set_hidden(layer, !open);
    }
    let Some(&front) = content.first() else {
        return;
    };
    if s.first {
        store.set_focusable(front, true);
        store.set_focus_ring(front, false);
    } else if open {
        parts.returns.set(store.focused());
        focus_node(store, front);
    } else if store
        .focused()
        .is_none_or(|f| content.iter().any(|&layer| within(store, f, layer)))
        && let Some(back) = parts.returns.take()
    {
        focus_node(store, back);
    }
}

/// A tooltip builds its bubble inside node `node` the first time it shows,
/// or again when where it sits or how long it waits changed, and says its
/// `text`; the node hands the bubble its samples and takes a long press.
pub(crate) fn tooltip_parts(d: &mut Delivery<'_, '_>) {
    let s = d.showing;
    let [text, place, delay] = shown!(s, Value, Axis, Debounce);
    let stale = s.changed(const { at(ControlInput::Axis) })
        || s.changed(const { at(ControlInput::Debounce) });
    let text = text.as_str().unwrap_or_default();
    let node = d.node;
    if let Some(Parts::Tip(built)) = d
        .parts
        .as_ref()
        .filter(|p| !stale && p.live(node, d.cx.store))
    {
        if s.changed(VALUE) {
            built.set_text(d.cx, text);
        }
        return;
    }
    unbuild(d.parts, node, d.cx);
    d.host.prune_sinks(|n| d.cx.store.arena().is_live(n));
    let mut style = TooltipStyle {
        placement: viso_ui::Anchoring {
            margin: 4.0,
            ..placement(place, false)
        },
        ..TooltipStyle::default()
    };
    if let Some(delay) = delay
        .as_float()
        .and_then(|s| Duration::try_from_secs_f64(s).ok())
    {
        style.delay = delay;
    }
    let mut build = BuildCx::with_parent(d.cx.store, d.cx.states, d.cx.bindings, node);
    let built = TooltipParts::build(&mut build, node, text, &style);
    d.cx.store.set_long_pressable(node, true);
    d.host.set_tip(node, built.clone());
    *d.parts = Some(Parts::Tip(built));
}

/// A tour keeps itself among the view's tours, by which its steps find it.
pub(crate) fn tour(d: &mut Delivery<'_, '_>) {
    if d.showing.first {
        d.host.tours.add_tour(d.cx.store, d.node);
    }
}

/// A tour step builds its bubble inside it the first time it shows, or
/// again once it is gone, beside what it holds, and shows it while its
/// tour's `step` names the step's place among the tour's steps. The
/// bubble's buttons and keys report on the tour: the step before or after,
/// none as Skip, Escape or Done stops the walk, and `ended` as Done ends it.
pub(crate) fn tour_step_parts(d: &mut Delivery<'_, '_>) {
    let [value, title, text] = shown!(d.showing, Value, Caption, EmptyText);
    let node = d.node;
    d.host.tours.add_step(d.cx.store, node);
    let built = match d.parts.as_ref().filter(|p| p.live(node, d.cx.store)) {
        Some(Parts::Tour(built)) => Rc::clone(built),
        _ => {
            unbuild(d.parts, node, d.cx);
            let place: Place = Rc::new(std::cell::Cell::new(None));
            let (this, shared) = (d.host.this.clone(), Rc::clone(&place));
            let go = move |to: Step| {
                let (this, place) = (this.clone(), Rc::clone(&shared));
                viso_ui::press::action(move |ev: &mut viso_ui::EventCx<'_>| {
                    let Some((tour, at, count)) = place.get() else {
                        return;
                    };
                    let Some(host) = this.upgrade() else { return };
                    let Ok(mut host) = host.try_borrow_mut() else {
                        return;
                    };
                    let next = match to {
                        Step::Skip => None,
                        Step::Back if at == 0 => return,
                        Step::Back => Some(at - 1),
                        Step::Next => Some(at + 1).filter(|&n| n < count),
                    };
                    let step = next.map_or(Value::Nil, |n| Value::Int(n as i64));
                    host.fire(tour, EventRoute::Changed, field(step), ev);
                    if to == Step::Next && next.is_none() {
                        host.fire(tour, EventRoute::Ended, Value::Nil, ev);
                    }
                })
            };
            let actions = TourActions {
                skip: go(Step::Skip),
                back: go(Step::Back),
                next: go(Step::Next),
            };
            let mut build = BuildCx::with_parent(d.cx.store, d.cx.states, d.cx.bindings, node);
            let bubble =
                TourBubble::build(&mut build, node, viso_ui::Anchoring::default(), actions);
            let built = Rc::new(TourParts { bubble, place });
            *d.parts = Some(Parts::Tour(Rc::clone(&built)));
            built
        }
    };
    let place = d.host.tours.place(d.cx.store, node);
    built.place.set(place);
    let shown = place.filter(|&(_, at, _)| value.as_int() == Some(at as i64));
    let (title, text) = (
        title.as_str().unwrap_or_default(),
        text.as_str().unwrap_or_default(),
    );
    let step = shown.map(|(_, at, count)| TourStepShown {
        title,
        text,
        at,
        count,
        target: node,
    });
    built.bubble.show(d.cx.store, step);
}

/// Where a `SplitAt` stands: a share, or the leading or the trailing pane's
/// extent; an even share for anything else.
fn split_at(value: &Value) -> viso_ui::splitter::SplitAt {
    use viso_ui::splitter::SplitAt;
    let (Value::Agg(agg), Some(v)) = (value, value.fields().and_then(|f| f.first())) else {
        return SplitAt::default();
    };
    let v = v.as_float().unwrap_or(0.5) as f32;
    match agg.tag {
        1 => SplitAt::Start(v),
        2 => SplitAt::End(v),
        _ => SplitAt::Fraction(v),
    }
}

/// A `SplitAt` as the view holds it.
fn split_value(at: viso_ui::splitter::SplitAt) -> Value {
    use viso_ui::splitter::SplitAt;
    let tag = match at {
        SplitAt::Fraction(_) => 0,
        SplitAt::Start(_) => 1,
        SplitAt::End(_) => 2,
    };
    Value::variant(tag, [Value::Float(f64::from(at.value()))])
}

/// A splitter's bar: it moves between the panes either side of it, inside
/// its splitter, which reports each move.
pub(crate) fn split_bar_parts(d: &mut Delivery<'_, '_>) {
    use viso_ui::splitter::{SplitBar, SplitNodes, SplitterStyle};
    let [value, axis, min, max, label] = shown!(d.showing, Value, Axis, Min, Max, Caption);
    let at = split_at(value);
    let axis = match axis {
        Value::Int(1) => viso_ui::Axis::Column,
        _ => viso_ui::Axis::Row,
    };
    let dp = |v: &Value| v.as_float().unwrap_or(0.0) as f32;
    let min = (dp(min), dp(max));
    let label = label.as_str().unwrap_or_default();
    let bar = d.node;
    if let Some(Parts::Split(built)) = d.parts.as_ref().filter(|p| p.live(bar, d.cx.store)) {
        let built = built.clone();
        built.set(d.cx.states, at);
        built.set_min(min);
        built.set_axis(d.cx.store, axis, at);
        built.set_label(d.cx.store, label);
        return;
    }
    let store = &*d.cx.store;
    let Some(root) = store.parent(bar) else {
        return;
    };
    let panes: Vec<NodeId> = store.arena().children(root).collect();
    let Some(i) = panes.iter().position(|&n| n == bar) else {
        return;
    };
    let (Some(&lead), Some(&trail)) = (
        i.checked_sub(1).and_then(|j| panes.get(j)),
        panes.get(i + 1),
    ) else {
        return;
    };
    let this = d.host.this.clone();
    let on_split = Rc::new(move |ev: &mut viso_ui::EventCx<'_>, at| {
        let Some(host) = this.upgrade() else { return };
        let Ok(mut host) = host.try_borrow_mut() else {
            return;
        };
        host.fire(root, EventRoute::Changed, field(split_value(at)), ev);
    });
    let style = SplitterStyle {
        axis,
        ..SplitterStyle::default()
    };
    let mut build = BuildCx::with_parent(d.cx.store, d.cx.states, d.cx.bindings, root);
    let built = SplitBar::attach(
        &mut build,
        SplitNodes {
            root,
            lead,
            bar,
            trail,
        },
        &style,
        label,
        min,
        at,
        on_split,
    );
    *d.parts = Some(Parts::Split(built));
}

/// An adaptive split's divider: it arranges the panes either side of it,
/// side by side or one in front of the other in the stack after them, and
/// its split reports a back gesture returning to the list.
pub(crate) fn pane_divider_parts(d: &mut Delivery<'_, '_>) {
    use viso_ui::adaptive::SizeClass;
    use viso_ui::adaptive_split::{PaneNodes, PaneSplit, PaneStyle, SplitPane};
    let [value, side, width, transition] = shown!(d.showing, Value, Fit, Min, PageTransition);
    let pane = if value.as_int().is_some_and(|v| v != 0) {
        SplitPane::Detail
    } else {
        SplitPane::List
    };
    let defaults = PaneStyle::default();
    let style = PaneStyle {
        list_width: width
            .as_float()
            .map_or(defaults.list_width, |w| w.max(0.0) as f32),
        side_by_side: match side.as_int() {
            Some(0) => SizeClass::Compact,
            Some(1) => SizeClass::Medium,
            _ => SizeClass::Expanded,
        },
        transition: page_transition(transition),
    };
    let divider = d.node;
    if let Some(Parts::Panes(built)) = d.parts.as_ref().filter(|p| p.live(divider, d.cx.store)) {
        let built = built.clone();
        built.set(d.cx.states, pane);
        built.set_style(d.cx.store, d.cx.states, style);
        return;
    }
    let arena = d.cx.store.arena();
    let (Some(root), Some(list), Some(detail)) = (
        arena.parent(divider),
        arena.prev_sibling(divider),
        arena.next_sibling(divider),
    ) else {
        return;
    };
    let Some(stack) = arena.next_sibling(detail) else {
        return;
    };
    let this = d.host.this.clone();
    let on_change = Rc::new(move |ev: &mut viso_ui::EventCx<'_>, pane| {
        let Some(host) = this.upgrade() else { return };
        let Ok(mut host) = host.try_borrow_mut() else {
            return;
        };
        let shown = Value::bool(pane == SplitPane::Detail);
        host.fire(root, EventRoute::Changed, field(shown), ev);
    });
    let mut build = BuildCx::with_parent(d.cx.store, d.cx.states, d.cx.bindings, root);
    let built = PaneSplit::attach(
        &mut build,
        PaneNodes {
            root,
            list,
            divider,
            detail,
            stack,
        },
        style,
        ColorToken::Outline.rgba(),
        pane,
        on_change,
    );
    *d.parts = Some(Parts::Panes(built));
}

/// Adaptive navigation's strip: the list of its destinations, built again
/// as they change, a bar, a rail or a sidebar by the size class at it, and
/// the page of the one selected shown beside it.
pub(crate) fn nav_strip_parts(d: &mut Delivery<'_, '_>) {
    use viso_ui::adaptive_navigation::{
        AdaptiveNavigationStyle, Destinations, NavNodes, NavigationButton,
    };
    let [value, destinations, transition] = shown!(d.showing, Value, Options, PageTransition);
    let selected = usize::try_from(value.as_int().unwrap_or(0)).ok();
    let transition = page_transition(transition);
    if kept(d, &[ControlInput::Options]) {
        if let Some(Parts::Nav(built, _)) = d.parts.as_ref() {
            let built = built.clone();
            built.set(d.cx.states, selected);
            built.set_transition(transition);
        }
        return;
    }
    if let Some(Parts::Nav(built, _)) = d.parts.as_ref() {
        built.release(d.cx.states);
    }
    clear(d);
    let strip = d.node;
    let store = &*d.cx.store;
    let Some(root) = store.parent(strip) else {
        return;
    };
    let Some(content) = store.arena().children(root).find(|&n| n != strip) else {
        return;
    };
    let style = AdaptiveNavigationStyle {
        transition,
        ..AdaptiveNavigationStyle::default()
    };
    let items: Vec<(String, Option<Glyph>)> = match destinations {
        Value::List(items) => items
            .iter()
            .map(|item| match item {
                Value::Agg(item) => (
                    item.fields
                        .first()
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned(),
                    item.fields
                        .get(1)
                        .and_then(Value::as_int)
                        .and_then(Glyph::at),
                ),
                _ => (String::new(), None),
            })
            .collect(),
        _ => Vec::new(),
    };
    let ink = style.caption;
    let icon = |g: Glyph| {
        move |cx: &mut BuildCx<'_>| {
            viso_ui::glyphs::glyph(cx, g, ink);
        }
    };
    let icons: Vec<_> = items.iter().map(|&(_, g)| g.map(icon)).collect();
    let buttons: Vec<NavigationButton<'_>> = items
        .iter()
        .zip(&icons)
        .map(|((caption, _), icon)| NavigationButton {
            caption,
            icon: icon.as_ref().map(|f| f as &dyn Fn(&mut BuildCx<'_>)),
        })
        .collect();
    let mut build = BuildCx::with_parent(d.cx.store, d.cx.states, d.cx.bindings, strip);
    let (list, nodes) = Destinations::list(&mut build, &style, &buttons, selected);
    let labelled: Vec<(NodeId, &str)> = nodes
        .iter()
        .zip(&items)
        .map(|(&n, (caption, _))| (n, caption.as_str()))
        .collect();
    let this = d.host.this.clone();
    let on_change = Rc::new(move |ev: &mut viso_ui::EventCx<'_>, to: usize| {
        let Some(host) = this.upgrade() else { return };
        let Ok(mut host) = host.try_borrow_mut() else {
            return;
        };
        host.fire(
            root,
            EventRoute::SelectedChanged,
            field(Value::Int(to as i64)),
            ev,
        );
    });
    let built = Destinations::attach(
        &mut build,
        NavNodes {
            root,
            strip,
            list,
            content,
        },
        &labelled,
        style,
        selected,
        on_change,
    );
    *d.parts = Some(Parts::Nav(built, list));
}

/// A dock: its panels, the nodes the view built inside it, move into the
/// splits and tab groups its `layout` says, which dragging a tab or a bar
/// changes and the dock reports. A layout handed back after such a change
/// is the one the dock stands in, which it keeps.
pub(crate) fn dock_parts(d: &mut Delivery<'_, '_>) {
    use viso_ui::dock::{DockTree, PanelKey};
    let [value, label] = shown!(d.showing, Value, Caption);
    let label = label.as_str().unwrap_or_default().to_owned();
    let node = d.node;
    if let Some(&Parts::Dock(handle, frame)) = d.parts.as_ref().filter(|p| p.live(node, d.cx.store))
    {
        // A panel a reload put in the dock stands beside its frame: it joins,
        // and a panel the reload dropped leaves.
        let held = handle.panels(&*d.cx.states).unwrap_or_default();
        let arena = d.cx.store.arena();
        let joined: Vec<NodeId> = arena.children(node).filter(|&n| n != frame).collect();
        if !joined.is_empty() || held.iter().any(|&(_, host)| !arena.is_live(host)) {
            let next = held.iter().map(|&(key, _)| key.0 + 1).max().unwrap_or(0);
            let mut panels: Vec<(PanelKey, NodeId)> = held
                .into_iter()
                .filter(|&(_, host)| arena.is_live(host))
                .collect();
            panels.extend((next..).map(PanelKey).zip(joined));
            handle.set_panels(d.cx.states, &panels);
        }
        if d.showing.changed(VALUE) {
            handle.set_tree(d.cx.states, DockTree::new(dock_node(value)));
        }
        label_dock(d.cx.store, frame, &label);
        return;
    }
    let panels: Vec<NodeId> = d.cx.store.arena().children(node).collect();
    let this = d.host.this.clone();
    let mut dock = viso_ui::dock::dock(DockTree::new(dock_node(value))).on_change(
        move |ev: &mut viso_ui::EventCx<'_>, tree: &DockTree| {
            let Some(host) = this.upgrade() else { return };
            let Ok(mut host) = host.try_borrow_mut() else {
                return;
            };
            host.fire(node, EventRoute::Changed, field(dock_value(&tree.root)), ev);
        },
    );
    for (i, &panel) in panels.iter().enumerate() {
        dock = dock.adopt(PanelKey(i as u32), "", panel);
    }
    let mut build = BuildCx::with_parent(d.cx.store, d.cx.states, d.cx.bindings, node);
    let handle = dock.build(&mut build);
    let Some(frame) = d.cx.store.arena().children(node).last() else {
        return;
    };
    label_dock(d.cx.store, frame, &label);
    *d.parts = Some(Parts::Dock(handle, frame));
}

/// Names the dock whose frame is `frame` `label`, its own name without one.
fn label_dock(store: &mut NodeStore, frame: NodeId, label: &str) {
    let Some(semantics) = store.semantics(frame).cloned() else {
        return;
    };
    let label = (!label.is_empty()).then(|| label.to_owned());
    if semantics.label != label {
        store.set_semantics(frame, viso_ui::Semantics { label, ..semantics });
    }
}

/// A dock's panel: its title shows on its tab and names it.
pub(crate) fn dock_panel_parts(d: &mut Delivery<'_, '_>) {
    let [title] = shown!(d.showing, Value);
    viso_ui::dock::retitle(d.cx.store, d.node, title.as_str().unwrap_or_default());
}

/// A `DockLayout` as the dock arranges by it: every group shows its strip,
/// so each panel's tab can be dragged.
fn dock_node(value: &Value) -> viso_ui::dock::DockNode {
    use viso_ui::dock::{DockNode, PanelKey};
    let fields = value.fields().unwrap_or_default();
    let tag = match value {
        Value::Agg(agg) => agg.tag,
        _ => 0,
    };
    if tag == 1 {
        let axis = match fields.first().and_then(Value::as_int) {
            Some(1) => viso_ui::Axis::Column,
            _ => viso_ui::Axis::Row,
        };
        let at = fields.get(1).and_then(Value::as_float).unwrap_or(0.5) as f32;
        let side = |i: usize| dock_node(fields.get(i).unwrap_or(&Value::Nil));
        return DockNode::split(
            axis,
            if at.is_finite() { at } else { 0.5 },
            side(2),
            side(3),
        );
    }
    let panels: Vec<PanelKey> = match fields.first() {
        Some(Value::List(items)) => items
            .iter()
            .filter_map(|item| item.as_int().and_then(|k| u32::try_from(k).ok()))
            .map(PanelKey)
            .collect(),
        _ => Vec::new(),
    };
    let selected = fields
        .get(1)
        .and_then(Value::as_int)
        .and_then(|v| usize::try_from(v).ok())
        .unwrap_or(0)
        .min(panels.len().saturating_sub(1));
    DockNode::Tabs {
        panels,
        selected,
        strip: true,
    }
}

/// The `DockLayout` a dock stands in.
fn dock_value(node: &viso_ui::dock::DockNode) -> Value {
    use viso_ui::dock::DockNode;
    match node {
        DockNode::Tabs {
            panels, selected, ..
        } => Value::variant(
            0,
            [
                Value::List(Rc::new(
                    panels.iter().map(|k| Value::Int(i64::from(k.0))).collect(),
                )),
                Value::Int(*selected as i64),
            ],
        ),
        DockNode::Split {
            axis,
            fraction,
            a,
            b,
        } => Value::variant(
            1,
            [
                Value::Int(i64::from(*axis == viso_ui::Axis::Column)),
                Value::Float(f64::from(*fraction)),
                dock_value(a),
                dock_value(b),
            ],
        ),
    }
}

/// Where a tour bubble's button goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Step {
    Skip,
    Back,
    Next,
}

/// The strings of a list of them, those not strings left out.
fn labels(list: &Value) -> Vec<String> {
    match list {
        Value::List(items) => items
            .iter()
            .filter_map(|item| item.as_str().map(str::to_owned))
            .collect(),
        _ => Vec::new(),
    }
}

/// How wide the parts built inside node `node` are: as wide as they ask
/// while it is unsized, else as wide as it is.
fn parts_size(store: &NodeStore, node: NodeId) -> viso_ui::Sizing {
    let width = match store.layout_input(node).size().width {
        viso_ui::Length::Fit => viso_ui::Length::Fit,
        _ => viso_ui::Length::Fill { weight: 1.0 },
    };
    viso_ui::Sizing {
        width,
        height: viso_ui::Length::Fit,
    }
}

/// Drops the parts inside node `node` so they are built again: their column
/// and what it holds go, and the routes their reports ran.
fn unbuild(parts: &mut Option<Parts>, node: NodeId, cx: &mut StructureCx<'_>) {
    let Some(old) = parts.take().filter(|p| p.live(node, cx.store)) else {
        return;
    };
    let mut scratch = Vec::new();
    match old.root() {
        Some(root) => {
            cx.store.free_tree(root, cx.effects, &mut scratch);
        }
        None => {
            let children: Vec<NodeId> = cx.store.arena().children(node).collect();
            for child in children {
                cx.store.free_tree(child, cx.effects, &mut scratch);
            }
        }
    }
}

/// A video shows the framework's controls over its picture while `shown`,
/// built inside node `node` once and dropped when it no longer shows them.
fn show_video_controls(
    parts: &mut Option<Parts>,
    node: NodeId,
    cx: &mut StructureCx<'_>,
    shown: bool,
) {
    let built = parts.as_ref().is_some_and(|p| p.live(node, cx.store));
    if !shown {
        unbuild(parts, node, cx);
    } else if !built {
        let mut build = BuildCx::with_parent(cx.store, cx.states, cx.bindings, node);
        let controls = VideoControls::build(
            &mut build,
            node,
            node,
            VideoControlsStyle::default(),
            VideoLabels::default(),
        );
        *parts = Some(Parts::Video(controls));
    }
}

/// A combo box builds its parts inside node `node` from `spec` the first
/// time it shows, once they are gone, or again when they are `stale`, and
/// shows its `value` — the chosen option's label, or with free text any
/// text — unless it holds it already. Each value it takes runs the node's
/// `changed` routes in `host`: an option chosen, or free text taken.
fn show_combo(
    parts: &mut Option<Parts>,
    node: NodeId,
    cx: &mut StructureCx<'_>,
    host: &mut ViewHost,
    mut spec: ComboSpec,
    stale: bool,
    value: &Value,
) {
    let held = value.as_str();
    let built = match parts.as_ref().filter(|p| !stale && p.live(node, cx.store)) {
        Some(Parts::Combo(built)) => built.clone(),
        _ => {
            unbuild(parts, node, cx);
            host.prune_sinks(|n| cx.store.arena().is_live(n));
            host.seeded_typed(node, cx.store);
            let report = |host: Weak<RefCell<ViewHost>>| {
                move |ev: &mut viso_ui::EventCx<'_>, text: &str| {
                    let Some(host) = host.upgrade() else { return };
                    let Ok(mut host) = host.try_borrow_mut() else {
                        return;
                    };
                    host.note_typed(node, Value::str(text));
                    host.fire(node, EventRoute::Changed, field(Value::str(text)), ev);
                }
            };
            let (pick, commit): (Option<Pick>, Option<Commit>) = if spec.free {
                (None, Some(Box::new(report(host.this.clone()))))
            } else {
                let labels: Vec<String> = spec.options.iter().map(|o| o.label.clone()).collect();
                let report = report(host.this.clone());
                let pick: Pick = Box::new(move |ev, at| report(ev, &labels[at]));
                (Some(pick), None)
            };
            let text = held.unwrap_or_default();
            spec.selected = spec.options.iter().position(|o| o.label == text);
            spec.text = text.to_owned();
            spec.size = parts_size(cx.store, node);
            let mut build = BuildCx::with_parent(cx.store, cx.states, cx.bindings, node);
            let built = ComboParts::build(&mut build, &spec, pick, commit);
            *parts = Some(Parts::Combo(built.clone()));
            return;
        }
    };
    if let Some(held) = held
        && built.text() != held
    {
        host.seeded_typed(node, cx.store);
        if spec.free {
            built.set_text(cx, held);
        } else {
            let at = spec.options.iter().position(|o| o.label == held);
            built.select(cx, at);
        }
    }
}

/// A search field builds its parts inside node `node` from `spec` the first
/// time it shows, once they are gone, or again when they are `stale`; shows
/// its `value`, its query, unless it holds it already, and `suggestions`
/// when they changed. Each query it reports runs the node's `changed`
/// routes in `host`, and each search submitted its `submitted` routes.
#[allow(clippy::too_many_arguments)]
fn show_search(
    parts: &mut Option<Parts>,
    node: NodeId,
    cx: &mut StructureCx<'_>,
    host: &mut ViewHost,
    mut spec: SearchSpec,
    stale: bool,
    value: &Value,
    suggestions: Option<Vec<String>>,
) {
    let held = value.as_str();
    let built = match parts.as_ref().filter(|p| !stale && p.live(node, cx.store)) {
        Some(Parts::Search(built)) => built.clone(),
        _ => {
            unbuild(parts, node, cx);
            host.prune_sinks(|n| cx.store.arena().is_live(n));
            host.seeded_typed(node, cx.store);
            let this = host.this.clone();
            let change: SearchReport = Box::new(move |ev, text| {
                let Some(host) = this.upgrade() else { return };
                let Ok(mut host) = host.try_borrow_mut() else {
                    return;
                };
                host.note_typed(node, Value::str(text));
                host.fire(node, EventRoute::Changed, field(Value::str(text)), ev);
            });
            let this = host.this.clone();
            let submit: SearchReport = Box::new(move |ev, _| {
                let Some(host) = this.upgrade() else { return };
                let Ok(mut host) = host.try_borrow_mut() else {
                    return;
                };
                host.fire(node, EventRoute::Submitted, Value::Nil, ev);
            });
            spec.text = held.unwrap_or_default().to_owned();
            spec.size = parts_size(cx.store, node);
            let mut build = BuildCx::with_parent(cx.store, cx.states, cx.bindings, node);
            let built = SearchParts::build(&mut build, &spec, Some(change), Some(submit));
            *parts = Some(Parts::Search(built.clone()));
            built.set_suggestions(cx, suggestions.unwrap_or_default());
            return;
        }
    };
    if let Some(held) = held
        && built.text() != held
    {
        host.seeded_typed(node, cx.store);
        built.set_text(cx, held);
    }
    if let Some(suggestions) = suggestions {
        built.set_suggestions(cx, suggestions);
    }
}

/// A code field builds its parts inside node `node` from `spec` the first
/// time it shows, once they are gone, or again when they are `stale`; shows
/// its `value`, its code, unless it holds it already, and whether it is
/// `invalid`. Each edit runs the node's `changed` routes in `host`, and the
/// code complete its `submitted` routes.
#[allow(clippy::too_many_arguments)]
fn show_code(
    parts: &mut Option<Parts>,
    node: NodeId,
    cx: &mut StructureCx<'_>,
    host: &mut ViewHost,
    mut spec: CodeSpec,
    stale: bool,
    value: &Value,
    invalid: bool,
) {
    let held = value.as_str();
    let built = match parts.as_ref().filter(|p| !stale && p.live(node, cx.store)) {
        Some(Parts::Code(built)) => built.clone(),
        _ => {
            unbuild(parts, node, cx);
            host.prune_sinks(|n| cx.store.arena().is_live(n));
            host.seeded_typed(node, cx.store);
            let this = host.this.clone();
            let change: CodeReport = Box::new(move |ev, text| {
                let Some(host) = this.upgrade() else { return };
                let Ok(mut host) = host.try_borrow_mut() else {
                    return;
                };
                host.note_typed(node, Value::str(text));
                host.fire(node, EventRoute::Changed, field(Value::str(text)), ev);
            });
            let this = host.this.clone();
            let complete: CodeReport = Box::new(move |ev, _| {
                let Some(host) = this.upgrade() else { return };
                let Ok(mut host) = host.try_borrow_mut() else {
                    return;
                };
                host.fire(node, EventRoute::Submitted, Value::Nil, ev);
            });
            spec.text = held.unwrap_or_default().to_owned();
            spec.invalid = invalid;
            spec.size = parts_size(cx.store, node);
            let mut build = BuildCx::with_parent(cx.store, cx.states, cx.bindings, node);
            let built = CodeParts::build(&mut build, &spec, Some(change), Some(complete));
            *parts = Some(Parts::Code(built.clone()));
            return;
        }
    };
    if let Some(held) = held
        && built.text() != held
    {
        host.seeded_typed(node, cx.store);
        built.set_text(cx, held);
    }
    built.set_invalid(cx, invalid);
}

/// Offers `resource`'s bytes to the store the first time a node shows it:
/// those the view embeds, else, for an asset a reload named, the app's.
fn offer(store: &mut NodeStore, host: &ViewHost, resource: ResourceId) {
    if store.assets().knows(resource) {
        return;
    }
    match host.asset_bytes(resource) {
        Some(bytes) => {
            store
                .assets_mut()
                .offer(resource, ResourceRevision::default(), bytes.clone());
        }
        None => store.assets_mut().want(resource),
    }
}

/// How a number field bounded by `min` and `max`, stepping by `step` and
/// showing `precision` places reads and shows its number: an absent bound
/// is none, an absent step `1`, an absent precision as many places as the
/// step has.
pub(crate) fn number_format(
    min: &Value,
    max: &Value,
    step: &Value,
    precision: &Value,
) -> NumberFormat {
    let format = NumberFormat::new(
        min.as_float().unwrap_or(f64::NEG_INFINITY),
        max.as_float().unwrap_or(f64::INFINITY),
        step.as_float().unwrap_or(1.0),
    );
    match precision.as_int().and_then(|p| u8::try_from(p).ok()) {
        Some(places) => format.with_precision(places),
        None => format,
    }
}

/// An `Option<Autofill>` value as the hint it names, `None` for none.
fn autofill_of(value: &Value) -> Option<Autofill> {
    let tag = usize::try_from(value.as_int()?).ok()?;
    Autofill::ALL.get(tag).copied()
}

/// An `InputKind` value as the kind it names, `text` for any other.
fn input_kind_of(value: &Value) -> InputKind {
    match value.as_int() {
        Some(1) => InputKind::Digits,
        Some(2) => InputKind::Integer,
        Some(3) => InputKind::Decimal,
        Some(4) => InputKind::Phone,
        Some(5) => InputKind::Email,
        Some(6) => InputKind::Url,
        Some(7) => InputKind::Search,
        _ => InputKind::Text,
    }
}

/// What a node carrying `text` as `kind` offers a drag: plain text, a link
/// (and its text), files one path a line, or a value of the kind the app
/// names holding the text as a `String`; none without text.
fn drag_data(text: &Value, kind: &Value) -> Option<viso_ui::DragData> {
    use viso_ui::{DragData, DragItem, DragKind};
    let text = text.as_str()?;
    Some(match kind.as_str().unwrap_or("text") {
        "text" => DragData::text(text),
        "uri" => DragData::new()
            .with(DragItem::Uri(text.into()))
            .with(DragItem::Text(text.into())),
        "files" => DragData::new().with(DragItem::Files(
            text.lines()
                .filter(|l| !l.is_empty())
                .map(std::path::PathBuf::from)
                .collect(),
        )),
        named => DragData::new().with(DragItem::Value(
            DragKind::named(named),
            Rc::new(text.to_owned()),
        )),
    })
}

/// The drop target a node listing the kinds `kinds` is, a drop on it doing
/// `operation`; none listing none.
fn drop_target(kinds: &Value, operation: &Value) -> Option<viso_ui::DropTarget> {
    use viso_ui::{DragAccept, DragKind, DropOperation, DropTarget};
    let Value::List(kinds) = kinds else {
        return None;
    };
    let accepts: Vec<DragAccept> = kinds
        .iter()
        .filter_map(Value::as_str)
        .map(|kind| match kind {
            "text" => DragAccept::Text,
            "uri" => DragAccept::Uri,
            "files" => DragAccept::Files,
            named => DragAccept::Value(DragKind::named(named)),
        })
        .collect();
    if accepts.is_empty() {
        return None;
    }
    let operation = match operation.as_int() {
        Some(1) => DropOperation::Copy,
        Some(2) => DropOperation::Link,
        _ => DropOperation::Move,
    };
    Some(DropTarget { accepts, operation })
}

/// A `Cursor` value as the pointer shape it names, none for any other.
fn cursor_of(value: &Value) -> Option<CursorIcon> {
    const CURSORS: [CursorIcon; 24] = [
        CursorIcon::Default,
        CursorIcon::Pointer,
        CursorIcon::Text,
        CursorIcon::VerticalText,
        CursorIcon::Crosshair,
        CursorIcon::Move,
        CursorIcon::Grab,
        CursorIcon::Grabbing,
        CursorIcon::NotAllowed,
        CursorIcon::Wait,
        CursorIcon::Progress,
        CursorIcon::Help,
        CursorIcon::ContextMenu,
        CursorIcon::Copy,
        CursorIcon::Alias,
        CursorIcon::ZoomIn,
        CursorIcon::ZoomOut,
        CursorIcon::ResizeEw,
        CursorIcon::ResizeNs,
        CursorIcon::ResizeNesw,
        CursorIcon::ResizeNwse,
        CursorIcon::ResizeCol,
        CursorIcon::ResizeRow,
        CursorIcon::Hidden,
    ];
    let at = usize::try_from(value.as_int()?).ok()?;
    CURSORS.get(at).copied()
}

/// A `PageTransition` value as the transition it names, `native` for any
/// other.
fn page_transition(value: &Value) -> PageTransition {
    match value.as_int() {
        Some(1) => PageTransition::Slide,
        Some(2) => PageTransition::SharedAxis,
        Some(3) => PageTransition::Fade,
        Some(4) => PageTransition::None,
        _ => PageTransition::Native,
    }
}

/// An `ImageFit` value as the fit it names, `contain` for any other.
fn asset_fit(value: &Value) -> AssetFit {
    asset_fit_or(value, AssetFit::Contain)
}

/// An `ImageFit` value as the fit it names, `unset` where none is given.
fn asset_fit_or(value: &Value, unset: AssetFit) -> AssetFit {
    match value.as_int() {
        Some(0) => AssetFit::Contain,
        Some(1) => AssetFit::Cover,
        Some(2) => AssetFit::Fill,
        Some(3) => AssetFit::Tile,
        _ => unset,
    }
}

/// A `Border` value as the stroke it draws, none for `None`.
fn stroke(value: &Value) -> Border {
    let Value::Agg(border) = value else {
        return Border::NONE;
    };
    match &border.fields[..] {
        [width, paint, ..] => Border {
            width: dp(width).max(0.0),
            color: color(paint),
        },
        _ => Border::NONE,
    }
}

/// A `CornerShape`: round, unless it names another.
fn curve(value: &Value) -> CornerShape {
    match value {
        Value::Int(1) => CornerShape::SQUIRCLE,
        Value::Int(2) => CornerShape::BEVEL,
        Value::Int(3) => CornerShape::SCOOP,
        Value::Int(4) => CornerShape::SQUARE,
        Value::Int(5) => CornerShape::NOTCH,
        Value::Int(7) => CornerShape::SMOOTH,
        // `superellipse(k)`.
        Value::Agg(shape) if shape.tag == 6 => {
            CornerShape::superellipse(shape.fields.first().map_or(1.0, |k| float(k, 1.0)))
        }
        _ => CornerShape::ROUND,
    }
}

/// What a `Border` value draws past its width and color: its style, its
/// alignment, its sides' own widths and colors (top, end, bottom, start;
/// fewer repeat as CSS's do), its dashes and their phase, and the gradient
/// painting it. Plain for `None`.
fn border_look(value: &Value) -> Option<BorderLook> {
    let Value::Agg(border) = value else {
        return None;
    };
    let at = |i: usize| border.fields.get(i).unwrap_or(&Value::Nil);
    let list = |v: &Value| match v {
        Value::List(list) => list.to_vec(),
        _ => Vec::new(),
    };
    let colors: Vec<Rgba> = list(at(5)).iter().map(color).collect();
    let dash: Vec<f32> = list(at(6)).iter().map(|v| dp(v).max(0.0)).collect();
    Some(BorderLook {
        style: match at(2).as_int() {
            Some(1) => BorderStyle::Dashed,
            Some(2) => BorderStyle::Dotted,
            _ => BorderStyle::Solid,
        },
        align: match at(3).as_int() {
            Some(1) => BorderAlign::Center,
            Some(2) => BorderAlign::Outside,
            _ => BorderAlign::Inside,
        },
        widths: match at(4) {
            Value::Nil => None,
            given => {
                let w = edge_insets(given);
                Some(viso_ui::Inset {
                    left: w.left.max(0.0),
                    top: w.top.max(0.0),
                    right: w.right.max(0.0),
                    bottom: w.bottom.max(0.0),
                })
            }
        },
        colors: match colors[..] {
            [] => None,
            [all] => Some([all; 4]),
            [block, inline] => Some([block, inline, block, inline]),
            [top, inline, bottom] => Some([top, inline, bottom, inline]),
            [top, end, bottom, start, ..] => Some([top, end, bottom, start]),
        },
        dash: match dash[..] {
            [] => None,
            [both] => Some([both, both]),
            [on, off, ..] => Some([on, off]),
        },
        phase: dp(at(7)),
        paint: fill_layer(at(8)),
    })
}

/// A `List<Shadow>` value (or one `Shadow`) as the shadows a node casts.
fn casts(value: &Value) -> Vec<Shadow> {
    match value {
        Value::List(list) => list.iter().filter_map(cast).collect(),
        one => cast(one).into_iter().collect(),
    }
}

/// A `List<TextShadow>` value (or one `TextShadow`) as the shadows a text
/// casts.
fn text_shadows(value: &Value) -> Vec<TextShadow> {
    let one = |value: &Value| {
        let Value::Agg(shadow) = value else {
            return None;
        };
        match &shadow.fields[..] {
            [x, y, blur, paint, inset] => Some(TextShadow {
                color: color(paint),
                offset: Vec2 { x: dp(x), y: dp(y) },
                blur: dp(blur).max(0.0),
                inset: truth(inset, false),
            }),
            _ => None,
        }
    };
    match value {
        Value::List(list) => list.iter().filter_map(one).collect(),
        single => one(single).into_iter().collect(),
    }
}

/// An `Option<TextOutline>` value as the line round a text's glyphs.
fn text_outline(value: &Value) -> Option<TextOutline> {
    let Value::Agg(outline) = value else {
        return None;
    };
    match &outline.fields[..] {
        [width, paint] => Some(TextOutline {
            width: dp(width).max(0.0),
            color: color(paint),
        }),
        _ => None,
    }
}

/// Whether a `background` value gives no layer at all.
fn no_fills(value: &Value) -> bool {
    match value {
        Value::Nil => true,
        Value::List(list) => list.is_empty(),
        _ => false,
    }
}

/// A `List<Fill>` value (or one `Fill` or `Color`) as the box's fill, its
/// first layer when that is a color, and the layers over it.
fn fills(value: &Value) -> (Option<Rgba>, Vec<FillLayer>) {
    let one = std::slice::from_ref(value);
    let all = match value {
        Value::Nil => &[][..],
        Value::List(list) => &list[..],
        _ => one,
    };
    let mut layers: Vec<FillLayer> = all.iter().filter_map(fill_layer).collect();
    let base = match layers.first() {
        Some(FillLayer::Color(color)) => Some(*color),
        _ => None,
    };
    if base.is_some() {
        layers.remove(0);
    }
    (base, layers)
}

/// A `Fill` value (or a `Color`) as one layer of a background.
fn fill_layer(value: &Value) -> Option<FillLayer> {
    const COLOR: u32 = 0;
    const LINEAR: u32 = 1;
    const RADIAL: u32 = 2;
    const IMAGE: u32 = 3;
    const MESH: u32 = 4;
    const CONIC: u32 = 5;
    let Value::Agg(fill) = value else {
        return value.as_int().map(|_| FillLayer::Color(color(value)));
    };
    let stops = |colors: &Value, at: &Value| {
        let list = |v: &Value| match v {
            Value::List(list) => list.to_vec(),
            _ => Vec::new(),
        };
        let colors: Vec<Rgba> = list(colors).iter().map(color).collect();
        let at: Vec<f32> = list(at).iter().map(|v| float(v, 0.0)).collect();
        FillLayer::stops(&colors, &at)
    };
    Some(match (fill.tag, &fill.fields[..]) {
        (COLOR, [paint]) => FillLayer::Color(color(paint)),
        (LINEAR, [angle, colors, at, inset]) => FillLayer::Linear {
            angle: float(angle, 180.0).to_radians(),
            stops: stops(colors, at),
            inset: edge_insets(inset),
        },
        (RADIAL, [x, y, colors, at, inset]) => FillLayer::Radial {
            center: Vec2 {
                x: float(x, 0.5),
                y: float(y, 0.5),
            },
            stops: stops(colors, at),
            inset: edge_insets(inset),
        },
        (CONIC, [x, y, angle, colors, at, inset]) => FillLayer::Conic {
            center: Vec2 {
                x: float(x, 0.5),
                y: float(y, 0.5),
            },
            angle: float(angle, 0.0).to_radians(),
            stops: stops(colors, at),
            inset: edge_insets(inset),
        },
        (IMAGE, [asset, fit, opacity, inset]) => FillLayer::Image {
            resource: resource(asset)?,
            fit: asset_fit_or(fit, AssetFit::Cover),
            opacity: float(opacity, 1.0),
            inset: edge_insets(inset),
        },
        (MESH, [columns, rows, points, colors, smooth, inset]) => {
            let count = |v: &Value| v.as_int().unwrap_or(2).clamp(2, i64::from(u16::MAX)) as u16;
            let (columns, rows) = (count(columns), count(rows));
            let list = |v: &Value| match v {
                Value::List(list) => list.to_vec(),
                _ => Vec::new(),
            };
            // An even grid unless every place has its point.
            let given: Vec<viso_ui::Point> = list(points)
                .iter()
                .filter_map(|p| match p {
                    Value::Agg(p) => match &p.fields[..] {
                        [x, y] => Some(viso_ui::Point::new(float(x, 0.5), float(y, 0.5))),
                        _ => None,
                    },
                    _ => None,
                })
                .collect();
            let points = if given.len() == usize::from(columns) * usize::from(rows) {
                given.into()
            } else {
                FillLayer::even_points(columns, rows)
            };
            FillLayer::Mesh {
                columns,
                rows,
                points,
                colors: list(colors).iter().map(color).collect(),
                smooth: smooth.as_int().is_none_or(|b| b != 0),
                inset: edge_insets(inset),
            }
        }
        _ => return None,
    })
}

/// An `EdgeInsets` value's edges in dp, its start on the left.
fn edge_insets(value: &Value) -> viso_ui::Inset {
    let Value::Agg(edges) = value else {
        return viso_ui::Inset::default();
    };
    match &edges.fields[..] {
        [top, end, bottom, start] => viso_ui::Inset {
            left: dp(start),
            top: dp(top),
            right: dp(end),
            bottom: dp(bottom),
        },
        _ => viso_ui::Inset::default(),
    }
}

/// A `Shadow` value as the shadow the node casts, none for `None`.
pub(crate) fn cast(value: &Value) -> Option<Shadow> {
    let Value::Agg(shadow) = value else {
        return None;
    };
    match &shadow.fields[..] {
        [x, y, blur, spread, paint, inset] => Some(Shadow {
            color: color(paint),
            offset: Vec2 { x: dp(x), y: dp(y) },
            blur: dp(blur).max(0.0),
            spread: dp(spread),
            inset: truth(inset, false),
        }),
        _ => None,
    }
}

/// A `Backdrop` value as the glass a box is, none for `None`.
fn frost(value: &Value) -> Option<Backdrop> {
    let Value::Agg(backdrop) = value else {
        return None;
    };
    match &backdrop.fields[..] {
        [
            blur,
            saturation,
            tint,
            noise,
            luminosity,
            refraction,
            bevel,
            dispersion,
            highlight,
            light,
            adaptive,
            fallback,
            interactive,
        ] => Some(Backdrop {
            blur: dp(blur).max(0.0),
            saturation: float(saturation, 1.0),
            tint: color(tint),
            noise: float(noise, 0.0),
            luminosity: float(luminosity, 0.0),
            refraction: dp(refraction).max(0.0),
            bevel: dp(bevel).max(0.0),
            dispersion: float(dispersion, 0.0),
            highlight: float(highlight, 0.0),
            light: float(light, 315.0).to_radians(),
            adaptive: truth(adaptive, false),
            fallback: match fallback {
                Value::Nil => None,
                given => Some(color(given)),
            },
            interactive: truth(interactive, false),
        }),
        _ => None,
    }
}

/// A `Dp` value in dp, zero for none.
fn dp(value: &Value) -> f32 {
    value
        .as_float()
        .or_else(|| length(value).map(|terms| f64::from(terms.dp)))
        .map_or(0.0, |v| v as f32)
}

/// A `Color` value (sRGB `0xRRGGBBAA`, or one past sRGB packed wide) as a
/// fill, transparent for `None`.
pub(crate) fn color(value: &Value) -> Rgba {
    match value.as_int() {
        Some(packed) => Rgba::from_packed(packed),
        None => Rgba::TRANSPARENT,
    }
}

/// The timing of a `Transition` value (`duration`, `delay`, `easing`,
/// `reduced`). A negative or non-finite time is zero.
pub(crate) fn timing(spec: &Value) -> Timing {
    let Value::Agg(spec) = spec else {
        return Timing::default();
    };
    let field = |at: usize| spec.fields.get(at);
    let time = |at: usize| {
        let seconds = field(at).and_then(Value::as_float).unwrap_or(0.0);
        std::time::Duration::try_from_secs_f64(seconds).unwrap_or_default()
    };
    let tag = |at: usize| field(at).and_then(Value::as_int).unwrap_or(0);
    let pace = match field(2) {
        Some(Value::Agg(spring)) if spring.tag == SPRING => {
            let at = |i: usize| float(spring.fields.get(i).unwrap_or(&Value::Nil), 0.0);
            viso_ui::Pace::Spring(viso_ui::Spring::new(at(0), at(1), at(2)))
        }
        Some(Value::Agg(spring)) if spring.tag == SPRING_RESPONSE => {
            let at = |i: usize| float(spring.fields.get(i).unwrap_or(&Value::Nil), 0.0);
            viso_ui::Pace::Spring(viso_ui::Spring::with_bounce(at(0), at(1)))
        }
        Some(value) => viso_ui::Pace::Eased {
            duration: time(0),
            easing: easing(value),
        },
        None => viso_ui::Pace::Eased {
            duration: time(0),
            easing: Easing::default(),
        },
    };
    Timing {
        delay: time(1),
        pace,
        reduced: reduced(tag(3)),
    }
}

/// A `ReducedMotion` by its tag.
fn reduced(tag: i64) -> viso_ui::ReducedMotion {
    if tag == 1 {
        viso_ui::ReducedMotion::Keep
    } else {
        viso_ui::ReducedMotion::Instant
    }
}

/// The tag of an `Easing`'s `spring`, past its named curves and its
/// `cubic_bezier`.
const SPRING: u32 = Easing::NAMED + 1;

/// The tag of an `Easing`'s `spring_response`, past its `spring`.
const SPRING_RESPONSE: u32 = SPRING + 1;

/// A `Keyframes` value (`stops`, `duration`, `delay`, `repeat`, `direction`,
/// `reduced`), its stops' values folded at `node`. A negative or non-finite
/// time is zero.
pub(crate) fn keyframes(
    store: &NodeStore,
    node: NodeId,
    spec: &Value,
) -> Option<viso_ui::Keyframes> {
    use viso_ui::{Keyframe, PlayDirection, Repeat};
    let Value::Agg(spec) = spec else {
        return None;
    };
    let field = |at: usize| spec.fields.get(at);
    let time = |at: usize| {
        let seconds = field(at).and_then(Value::as_float).unwrap_or(0.0);
        std::time::Duration::try_from_secs_f64(seconds).unwrap_or_default()
    };
    let tag = |at: usize| field(at).and_then(Value::as_int).unwrap_or(0);
    let Some(Value::List(items)) = field(0) else {
        return None;
    };
    let stops = items.iter().filter_map(|stop| {
        let Value::Agg(stop) = stop else {
            return None;
        };
        let value = crate::route::look_of(store, node, stop.fields.get(1)?)?;
        Some(Keyframe {
            at: float(stop.fields.first()?, f32::NAN),
            value,
            easing: stop.fields.get(2).map_or(Easing::Linear, easing),
        })
    });
    let repeat = match field(3) {
        Some(Value::Agg(times)) => Repeat::Times(
            times
                .fields
                .first()
                .and_then(Value::as_int)
                .and_then(|n| u32::try_from(n).ok())
                .unwrap_or(0),
        ),
        Some(Value::Int(1)) => Repeat::Forever,
        _ => Repeat::Times(1),
    };
    let direction = match tag(4) {
        1 => PlayDirection::Reverse,
        2 => PlayDirection::Alternate,
        3 => PlayDirection::AlternateReverse,
        _ => PlayDirection::Normal,
    };
    Some(
        viso_ui::Keyframes::new(time(1), stops)
            .after(time(2))
            .repeat(repeat)
            .direction(direction)
            .reduced(reduced(tag(5))),
    )
}

/// An `Easing` value: a named curve by its tag, or a `cubic_bezier` by its
/// control points.
pub(crate) fn easing(value: &Value) -> Easing {
    match value {
        Value::Agg(bezier) if bezier.tag == Easing::NAMED => {
            let at = |i: usize| float(bezier.fields.get(i).unwrap_or(&Value::Nil), 0.0);
            Easing::CubicBezier(viso_ui::CubicBezier::new(at(0), at(1), at(2), at(3)))
        }
        _ => value
            .as_int()
            .and_then(|tag| u32::try_from(tag).ok())
            .and_then(Easing::named)
            .unwrap_or_default(),
    }
}

/// Whether `next` is another program than `prior`, or one where there was
/// none or none where there was one.
fn swapped(next: &Option<Arc<BrushProgram>>, prior: &Option<Arc<BrushProgram>>) -> bool {
    match (next, prior) {
        (Some(next), Some(prior)) => !Arc::ptr_eq(next, prior),
        (next, prior) => next.is_some() != prior.is_some(),
    }
}

/// A `Bool` value, `default` when it is none.
fn truth(value: &Value, default: bool) -> bool {
    value.as_int().map_or(default, |v| v != 0)
}

/// Whether a press on a node of `kind` ripples when its `ripple` says
/// nothing: a button's or a chip's, where the platform's presses do.
fn ripples_natively(kind: ControlKind) -> bool {
    viso_ui::feedback::NATIVE_RIPPLE && matches!(kind, ControlKind::Button | ControlKind::Chip)
}

/// An `Offset`'s `x` and `y` terms; zero for a value that is none.
fn offset(value: &Value) -> [LengthTerms; 2] {
    let Value::Agg(agg) = value else {
        return [LengthTerms::default(); 2];
    };
    let term = |at: usize| agg.fields.get(at).and_then(length).unwrap_or_default();
    [term(0), term(1)]
}

/// A `Float` value as `f32`, `default` for any other.
fn float(value: &Value, default: f32) -> f32 {
    value.as_float().map_or(default, |v| v as f32)
}

pub(crate) mod menus;
