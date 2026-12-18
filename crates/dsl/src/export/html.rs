//! A view lowered to HTML and CSS: each node an element with the semantics of
//! its widget and role, its layout as flexbox or grid, and each value the
//! interpreter fixes written in place. What can change becomes a wire the
//! page script drives — a property, a handler, a region — so a static page
//! and a scripted one come from one walk.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use viso_behavior::Value;
use viso_schema::glyph::Glyph;
use viso_schema::layout::SheetDetent;
use viso_schema::number::NumberFormat;
use viso_schema::view::{Control, ControlKind, EventRoute};
use viso_schema::{Align, Justify, LiveRegion, Role};

use super::css::{self, Sheet, Token};
use super::eval::Eval;
use super::{Finding, Need};
use crate::assets::{AssetUse, ResourceId};
use crate::behavior::ir::Site;
use crate::ir::binding_ir::NodeKey;
use crate::ir::ui_ir::{
    Alignment2D, AotSnap, AxisIr, InsetIr, LengthIr, NodeKind, Placement, TermsIr, UiItem, UiNode,
    UiTree,
};
use crate::syntax::TextRange;
use crate::view_behavior::{ViewBehavior, ViewIsland, When};

/// The text color a view shows where it sets none: the runtime's default,
/// in sRGB.
pub(super) const TEXT_COLOR: &str = "#3f3f45";

/// A stretch of the page shown as one: the static view, or an arm of a
/// region the script mounts.
#[derive(Debug, Default)]
pub(super) struct Content {
    pub(super) nodes: Vec<Piece>,
    /// The elements the script wires, in document order: in HTML each carries
    /// a `data-v` attribute.
    pub(super) marks: Vec<Mark>,
    /// The component instances it mounts, each where its view first appears:
    /// each mount of the content keeps their states, runs their effects and
    /// owns the tasks they start.
    pub(super) instances: Vec<u32>,
}

/// A node of the lowered tree.
#[derive(Debug)]
pub(super) enum Piece {
    Element {
        el: Box<Element>,
        children: Vec<Piece>,
        /// Its index among the content's marks, when the script wires it.
        mark: Option<usize>,
    },
    /// Where region `region` mounts its content.
    Region { region: u32 },
}

/// An element the script wires.
#[derive(Debug)]
pub(super) struct Mark {
    pub(super) wires: Vec<Wire>,
}

/// What the script does to a marked element.
#[derive(Debug)]
pub(super) enum Wire {
    /// Shows the value of handler-table entry `entry` as `prop`.
    Prop { entry: u32, prop: Prop },
    /// Runs handler `handler` on `route`.
    On {
        route: EventRoute,
        handler: u32,
        capture: bool,
        kind: ControlKind,
    },
    /// Shows a control's current value again after its own event, from
    /// `entry` (its default without one): the view, not the browser, decides
    /// what a control shows.
    Sync {
        kind: ControlKind,
        entry: Option<u32>,
    },
    /// Mounts region `region` before the element, a `<template>` anchor.
    Region(u32),
    /// Follows the `env` fields instance `instance` reads that depend on
    /// where it sits: the element is its root.
    Anchor(u32),
    /// Makes the element a viewer of its child: it pans and zooms it.
    Viewer,
    /// Makes the element a swipe row: a drag across slides its content
    /// aside to show its panels.
    SwipeRow,
    /// Makes the element a code field: its cells show what its input holds.
    CodeField,
    /// Makes the element a popup: its children after the first are
    /// popovers placed against the first while open.
    Popup,
    /// Makes the element a multi-select: its field opens its panel of check
    /// boxes and names what they check.
    MultiSelect,
    /// Makes the element a tag field: typing and its chips' crosses add and
    /// remove its tags.
    TagField,
    /// Makes the element a calendar: the script draws its month and takes
    /// the picks.
    Calendar,
    /// Makes the element a wheel picker: its options scroll and snap under
    /// its band.
    WheelPicker,
    /// Makes the element a range slider: its two range inputs keep their
    /// gap and fill the track between them.
    RangeSlider,
    /// Makes the element a rating: its stars take presses and the arrows.
    Rating,
    /// Makes the element a pagination: the script lays out its page buttons.
    Pagination,
    /// Makes the element a breadcrumb: its earlier steps report, its
    /// ellipsis unfolds the path.
    Breadcrumb,
    /// Makes the element a placeholder: its first child is announced as
    /// the progress it stands for.
    Placeholder,
    /// Makes the element a speed dial: its main button opens and shuts its
    /// actions, which report.
    SpeedDial,
    /// Makes the element a toolbar: its tools fold by priority into its
    /// more list as its width runs short, and report.
    Toolbar,
    /// Makes the element an accordion: its sections open one at a time,
    /// report the one open, and its headers take the arrow keys.
    Accordion,
    /// Makes the element a tour: its steps show their bubbles one at a
    /// time, whose buttons and keys report the step to show.
    Tour,
    /// Makes the element a document: the page script renders its source.
    Document,
    /// Makes the element a splitter's bar: the pointer and the keys move it
    /// between the panes either side, which it sizes, and its splitter
    /// reports where it stands.
    Splitter,
    /// Makes the element an adaptive split: its panes stand side by side or
    /// one in front of the other by the size class at it.
    Adaptive,
    /// Makes the element a file tree, showing first what the view fixes:
    /// each property's name and its value as script.
    Tree(Vec<(&'static str, String)>),
    /// Makes the element a data grid, showing first what the view fixes.
    Grid(Vec<(&'static str, String)>),
    /// Makes the element a command palette, showing first what the view
    /// fixes.
    Palette(Vec<(&'static str, String)>),
    /// Makes the element the standard Rust widget the script's set names (a
    /// hotkey editor, a tree select, …), showing first what the view fixes.
    Kit(&'static str, Vec<(&'static str, String)>),
    /// Makes the element a dock, showing first the layout the view fixes:
    /// its panels in splits and tab groups that tabs and bars rearrange.
    Dock(Vec<(&'static str, String)>),
    /// Makes the element adaptive navigation: its destinations' strip a
    /// bar, a rail or a sidebar by the size class at it, beside the page of
    /// the one selected.
    Navigation,
    /// Makes the element a menu, a context menu or a menu bar: its panels
    /// open as popovers against what they hang off, and its items take the
    /// pointer and the keys.
    Menu,
    /// Makes the element a sheet: its panel slides in from its edge to its
    /// detent while open, and a drag carries it between them or off.
    Sheet,
    /// Has the page carry drags of `data-drag` elements to `data-drop-accepts`
    /// ones.
    DragDrop,
    /// Makes the element a camera view: it shows the stream of the camera
    /// its `data-vx-facing` or `data-vx-device` names.
    Camera,
    /// Keeps a text field's typed text while it shows as the value it is
    /// given: entry `entry` gives what a text shows as through the field's
    /// converter.
    Echo { entry: u32 },
    /// The element is island `island`, whose component the renderer draws:
    /// each `(slot, entry)` of `inputs` gives one of its inputs.
    Island {
        island: u32,
        inputs: Vec<(u32, u32)>,
    },
}

/// The style of a sticky element: held at its scroller's start edge, over
/// the siblings that pass under it.
const STICKY: &str = "position: sticky; inset-block-start: 0; inset-inline-start: 0; z-index: 1";

/// A property a wire shows.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum Prop {
    Text,
    TextColor,
    SoftWrap,
    Visible,
    Focusable,
    /// Whether it and its subtree take input and focus.
    Enabled,
    /// Whether it takes the focus as it mounts.
    Autofocus,
    /// Whether its children show only inside its box.
    Clip,
    /// Whether it stays at its scroller's start edge while its parent
    /// passes under it, as `position: sticky`.
    Sticky,
    /// The pointer shape over it, as its CSS `cursor`.
    Cursor,
    /// Its text's `font-weight`.
    FontWeight,
    /// Whether its text is italic.
    FontStyle,
    /// A text's pieces, each a `<span>` styled its own way.
    Spans,
    /// Whether a text can be selected, as its `vx-selectable` class.
    Selectable,
    /// The accessible name: `alt` of an image, else `aria-label`.
    Label {
        alt: bool,
    },
    Hint,
    Spoken,
    Hidden,
    HeadingLevel,
    Checked,
    /// A disclosure's `expanded`, its `<details>`' `open`.
    Open,
    /// Whether a layer shows: a dialog's `<dialog>` open as a modal one, a
    /// toast not `hidden`.
    Layer {
        dialog: bool,
    },
    /// A slider's `value`, `min`, `max` or `step`.
    Range(&'static str),
    /// A link label's `url`, its `<a>`'s `href`.
    Href,
    /// A chip's `selected`, its `aria-pressed`.
    Pressed,
    /// A stepper's `value`, `min`, `max`, `step`, `wrap` or `tint`, which
    /// the script steps by and shows.
    Stepper(&'static str),
    /// A colour picker's `value` or `alpha`: its colour input's colour and
    /// its opacity range's value, or whether the range shows.
    Picker(&'static str),
    /// A combo box's or a search field's `value`, `options`, `placeholder`
    /// or `label`, a combo box's `free_text` or a search field's
    /// `debounce`: its input's text, placeholder or name, the labels its
    /// list offers, whether it takes any text, or how long it waits.
    Listed(&'static str),
    /// A select's `selected`, `options`, `placeholder` or `label`: the
    /// `<select>`'s chosen option, the options after its placeholder's, the
    /// placeholder's text and its name.
    Choice(&'static str),
    /// A multi-select's `chosen`, `options`, `placeholder`, `label` or
    /// `summary_after`: its check boxes' marks, the options they stand for,
    /// what its field shows while none is checked, its name, and how many
    /// it names before it counts them.
    Chosen(&'static str),
    /// A tag field's `tags`, `placeholder`, `label`, `separator` or `max`:
    /// its chips, its input's placeholder, its name, the character typing
    /// splits at and the most tags it holds.
    Tags(&'static str),
    /// A calendar's, a date picker's or a time picker's `value`, `min`,
    /// `max`, `week_numbers`, `seconds`, `minute_step` or `label`: the date
    /// or time it shows, its bounds, its week numbers, its step and its
    /// name.
    Dated(&'static str),
    /// A wheel picker's `selected`, `options` or `label`: the option resting
    /// in its band, the options and its name.
    Wheel(&'static str),
    /// A range slider's `value`, `min`, `max`, `step`, `min_gap`,
    /// `thumb_labels` or `label`: where its thumbs stand, its bounds, its
    /// step, how far apart its thumbs stay, their names and its name.
    Ranged(&'static str),
    /// A rating's `value`, `max`, `clearable`, `read_only` or `label`.
    Rated(&'static str),
    /// A pagination's `current`, `count` or `siblings`.
    Paged(&'static str),
    /// A breadcrumb's `steps`, `max_shown` or `separator`.
    Crumbs(&'static str),
    /// A speed dial's `label` or `actions`.
    Dial(&'static str),
    /// A toolbar's `tools`, `label` or `more_label`.
    Tools(&'static str),
    /// Which of an accordion's sections is open.
    Sections,
    /// Which of a tour's steps shows.
    TourAt,
    /// A tour step's `title` or `text`.
    TourText(&'static str),
    /// A splitter bar's `at`, `axis`, `label`, `min_lead` or `min_trail`.
    Split(&'static str),
    /// One of an adaptive split's: whether it shows its detail, where its
    /// panes stand side by side, or the list's width.
    Adaptive(&'static str),
    /// One of an adaptive navigation's: the destination selected, or the
    /// destinations it offers.
    Nav(&'static str),
    /// One of a file tree's: its entries, the keys selected, the folders
    /// open, whether several can be selected, or its name.
    Tree(&'static str),
    /// One of a data grid's: its rows, its columns, the rows selected, or
    /// its name.
    Grid(&'static str),
    /// One of a command palette's: its commands, whether it shows, what its
    /// empty field shows, or its name.
    Palette(&'static str),
    /// One of the own properties of the standard Rust widget the script's
    /// set (the first) names.
    Kit(&'static str, &'static str),
    /// A dock's `layout` or `label`.
    Dock(&'static str),
    /// A dock panel's title.
    DockTitle,
    /// A document's `source`, `selectable`, `font_size` or `color`.
    Document(&'static str),
    /// A skeleton's `shape`, `lines` or `look`.
    Skeleton(&'static str),
    /// A placeholder's `loading` or `label`.
    Loading(&'static str),
    /// A banner's or an empty state's `title`, `message`, `tone`, `glyph`,
    /// `action` or `dismissible`.
    Notice(&'static str),
    /// A timeline's `events`.
    Timeline,
    /// An icon's `name`.
    Icon,
    /// A code field's `value`, `length`, `input`, `secure`, `invalid` or
    /// `label`: its input's text, its cells, what it takes, whether its cells
    /// draw dots, whether it is invalid (shaking as it turns so) and its name.
    Code(&'static str),
    /// A popup's `open`, `placement`, `arrow`, `dismissible` or
    /// `match_anchor`: whether its content shows, where against its anchor,
    /// the colour of its arrow, whether a press outside or Escape closes it,
    /// and whether its content is as wide as its anchor.
    Popup(&'static str),
    /// A menu's `placement`, or a menu item's or title's `text` or
    /// `checked`: where its panel opens against its anchor, its label, and
    /// whether its mark shows.
    Menu(&'static str),
    /// A badge's `count` or `max`, which the script shows as its text.
    Badge(&'static str),
    /// An avatar's `name` or `image`, which the script shows as its
    /// initials, fill and name, or its picture.
    Avatar(&'static str),
    /// A progress indicator's `value`, `min` or `max`: its `aria-value*`,
    /// and the fraction `--vx-at` its fill shows; with no value it runs.
    Progress(&'static str),
    InputValue,
    /// A text field's `placeholder` attribute.
    Placeholder,
    /// Whether a text field is a password one.
    Secure,
    /// What a text field holds: its `inputmode` and, for a number, the
    /// `pattern` it holds to.
    InputKind,
    /// What the browser may fill a text field with: its `autocomplete`.
    Autofill,
    /// A text field's `maxlength`.
    MaxLength,
    /// Whether a text field's value is refused: its `aria-invalid`.
    Invalid,
    /// A number field's number, kept while its text reads as it.
    Number,
    Selected {
        radio: bool,
    },
    /// The page a navigation stack shows.
    Page,
    /// The tag a node flies between a navigation stack's pages by.
    Hero,
    /// Whether it wears the browser's focus outline.
    FocusRing,
    /// The letter that, with the browser's access-key modifiers, reaches it.
    AccessKey,
    /// The axis it drags along alone, if any.
    DragAxis,
    /// A `data-` attribute the script reads: a viewer's limit or double-tap
    /// scale, a swipe row's full swipe, a swipe panel's edge.
    Data(&'static str),
    /// How a navigation stack's pages trade places.
    Turn,
    /// What a video plays and how: its `url`, `playing`, `looping`,
    /// `muted`, `volume` or `rate`, which the script gives its element.
    Media(&'static str),
    /// An asset's source, as an image, a mask or a pattern.
    Source {
        shown: Showing,
    },
    Fit {
        shown: Showing,
    },
    /// A custom property of the element that its own rules read.
    Var {
        name: String,
        token: VarToken,
    },
    /// A class of the element its own rules select by.
    Class(String),
}

/// What a custom property holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum VarToken {
    Color,
    /// A `List<Fill>`, as a `background`: its layers top first, its first
    /// color the bottom layer's color.
    Background,
    /// A `List<TextShadow>`, as a `text-shadow`.
    TextShadow,
    /// An `Option<TextOutline>`, as a `-webkit-text-stroke` twice its width:
    /// drawn under the glyphs by `paint-order`, its outer half shows.
    TextOutline,
    Opacity,
    /// A corner radius, one length or a `CornerRadius`, as `border-radius`.
    Radius,
    /// A `CornerShape`, as `corner-shape`.
    CornerShape,
    /// An `Option<Border>`, as an inset `box-shadow` in `--vx-border`: it
    /// strokes inside the box without moving its content.
    Border,
    /// A `List<Shadow>`, as the `box-shadow` list in `--vx-shadow`.
    Shadow,
    /// An `Option<Backdrop>`, as the `backdrop-filter` in the variable named
    /// and its tint in its `-tint` twin.
    Backdrop,
    /// An `Offset`, as `translate`.
    Translate,
    /// An `F32`, as `scale`.
    Scale,
    /// An `Angle` in degrees, as `rotate`.
    Rotation,
    /// A `Dp`, as the distance `perspective()` sees from: `none` at zero.
    Distance,
    /// An `Alignment2D`, as `transform-origin`: the variable named and its
    /// `-rtl` twin, which the right-to-left rule reads.
    Origin,
    /// A `Transition` for the CSS property named.
    Transition(&'static str),
}

/// A region the script mounts.
#[derive(Debug)]
pub(super) struct Region {
    pub(super) kind: RegionKind,
    /// The name a `for` binds each item to.
    pub(super) binding: Option<String>,
    pub(super) arms: Vec<Content>,
    pub(super) preserve: Vec<bool>,
}

/// What decides a region's content, by handler-table entry.
#[derive(Debug, Clone, Copy)]
pub(super) enum RegionKind {
    If { select: u32 },
    Match { scrutinee: u32, select: u32 },
    For { items: u32, key: Option<u32> },
}

/// The view as a page.
#[derive(Debug, Default)]
pub(super) struct Lowered {
    pub(super) root: Content,
    pub(super) regions: Vec<Region>,
    pub(super) sheet: Sheet,
    /// Every asset an element shows, by resource id: its path under
    /// `assets/`.
    pub(super) assets: BTreeMap<u64, String>,
    /// Whether a length has a device-pixel term.
    pub(super) device: bool,
    /// The instance each island's component is inlined as, in view order.
    pub(super) islands: Vec<u32>,
}

/// The range a progress indicator or a meter reads in when it says none,
/// `0..=max`, and whether with no value it rests at its minimum rather than
/// running.
#[derive(Debug, Clone, Copy)]
struct Range {
    max: f64,
    rests: bool,
}

/// Where a node sits, which decides how its size reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Parent {
    /// The view's root, which the window sizes.
    Root,
    Flex(AxisIr),
    /// A row whose children wrap onto further lines.
    Flow,
    Grid,
    /// A stack, and where it puts a child that does not align itself.
    Stack(Alignment2D),
    Absolute,
    Scroll(AxisIr),
}

/// The walk.
pub(super) struct Lower<'v, 'e, 'a> {
    vb: Option<&'v ViewBehavior>,
    eval: Option<&'e mut Eval<'a>>,
    uses: &'v [AssetUse],
    static_only: bool,
    /// Whether the page's script calls the VM, which computes in the page
    /// what the export cannot: a native of the app's packages.
    on_vm: bool,
    /// Whether an `Island` is drawn apart, by the renderer, in place of its
    /// content: a `web-hybrid` page.
    split: bool,
    pub(super) findings: Vec<Finding>,
    pub(super) out: Lowered,
    /// The next node key, counting every node in pre-order as the behavior
    /// table does.
    key: u32,
    /// The instances a region's content mounts that a content claimed.
    claimed: BTreeSet<u32>,
    /// The instances whose root element was lowered.
    rooted: BTreeSet<u32>,
    /// Whether the view reads `env` fields that depend on where their reader
    /// sits, which the page measures from what its elements say of their
    /// layout.
    anchors: bool,
    /// Whether the flex container being lowered stretches its children.
    stretch: bool,
    /// Whether the container being lowered is a segmented control, whose
    /// caption items are its segments.
    segmented: bool,
    /// Whether the node being lowered is a disclosure's header, its first
    /// child: the `<summary>` of its `<details>`.
    summary: bool,
    /// Whether the node lowered next is an accordion's section that its
    /// accordion opens.
    unfolded: bool,
    /// Whether the node being lowered is a page its navigation stack folds
    /// away: not the one it shows.
    away: bool,
    /// The tree being lowered, whose spans of other files' components it
    /// reports where the page's source places them.
    tree: Option<&'v UiTree>,
    /// What the walk may inline and nest.
    budget: super::ExportBudget,
    /// Nodes inlined so far.
    inlined: u32,
    /// How many nodes the node being lowered sits in.
    nesting: u32,
    /// Whether the walk went past the budget, which it reported once.
    over: bool,
}

/// An element [`Lower::open_node`] opened, which its children are lowered
/// into before it closes.
struct Opened {
    el: Element,
    mark: Option<usize>,
    /// What the content held before the element, put back as it closes.
    siblings: Vec<Piece>,
    /// How the element places its children; `None` for an element whose
    /// children are left out.
    child_parent: Option<Parent>,
    /// The role each child takes, and which of them is the selected one.
    item_role: Option<Role>,
    selected: Option<i64>,
    kind: ControlKind,
    /// The walk's flags before the element, put back as it closes.
    segmented: bool,
    stretch: bool,
}

impl<'v, 'e, 'a> Lower<'v, 'e, 'a> {
    pub(super) fn new(
        vb: Option<&'v ViewBehavior>,
        eval: Option<&'e mut Eval<'a>>,
        uses: &'v [AssetUse],
        static_only: bool,
    ) -> Self {
        Lower {
            vb,
            eval,
            uses,
            static_only,
            on_vm: false,
            split: false,
            findings: Vec::new(),
            out: Lowered::default(),
            key: 0,
            claimed: BTreeSet::new(),
            rooted: BTreeSet::new(),
            anchors: false,
            stretch: false,
            segmented: false,
            summary: false,
            unfolded: false,
            away: false,
            tree: None,
            budget: super::ExportBudget::default(),
            inlined: 0,
            nesting: 0,
            over: false,
        }
    }

    /// Whether `node` is past the budget: reported once, where it went
    /// past, and its subtree counted and left out.
    fn past_budget(&mut self, node: &UiNode) -> bool {
        self.inlined += 1;
        let limit = if self.nesting >= self.budget.depth {
            Some(format!("nest deeper than {} nodes", self.budget.depth))
        } else if self.inlined > self.budget.nodes {
            Some(format!("inline more than {} nodes", self.budget.nodes))
        } else {
            None
        };
        let Some(limit) = limit.or(self.over.then(String::new)) else {
            return false;
        };
        if !self.over {
            self.over = true;
            self.need(
                Need::Budget,
                self.own(node.instance, node.origin),
                format!("the exported view would {limit} here"),
                vec!["split the view into components the page does not inline everywhere, or flatten this nesting".to_owned()],
            );
        }
        self.key += 1;
        for child in &node.children {
            self.skip(child);
        }
        true
    }

    /// Lowers for a page whose script calls the VM.
    pub(super) fn on_vm(mut self) -> Self {
        self.on_vm = true;
        self
    }

    /// Lowers each `Island` as the element the renderer draws its component
    /// in, its content left out.
    pub(super) fn split(mut self) -> Self {
        self.split = true;
        self
    }

    /// The island the node of key `key` is, when islands are drawn apart.
    fn island(&self, node: &UiNode, key: u32) -> Option<(u32, &'v ViewIsland)> {
        if !self.split || node.type_name != crate::view_regions::ISLAND {
            return None;
        }
        let islands = &self.vb?.islands;
        let at = islands.iter().position(|i| i.node == NodeKey(key))?;
        Some((at as u32, &islands[at]))
    }

    /// `at`, a span of instance `instance`'s view, as the page's source has
    /// it.
    fn own(&self, instance: u32, at: TextRange) -> TextRange {
        self.tree.map_or(at, |tree| tree.own_span(instance, at))
    }

    /// Lowers the view's root items.
    pub(super) fn view(&mut self, tree: &'v UiTree) {
        self.tree = Some(tree);
        let items = &tree.items[..];
        self.anchors = !self.static_only
            && (adapts(items)
                || self
                    .eval
                    .as_deref()
                    .is_some_and(|eval| eval.layout.env.iter().any(|e| e.field.anchored())));
        let mut root = Content::default();
        for item in items {
            match item {
                UiItem::Node(node) => self.node(node, Parent::Root, None, 0, false, &mut root),
                _ => self.skip(item),
            }
        }
        self.out.root = root;
        // What an island's component and the components in it do runs where
        // the renderer draws it.
        if let Some(eval) = self.eval.as_deref_mut() {
            for id in 1..=tree.instances.len() as u32 {
                let mut chain = id;
                while chain != 0 && !self.out.islands.contains(&chain) {
                    chain = tree.instance(chain).map_or(0, |i| i.parent);
                }
                if chain != 0 {
                    eval.apart.insert(id);
                }
            }
        }
        // Evaluation past the budget is reported once, at the entry that
        // went past it.
        let over = self.eval.as_deref().and_then(|eval| eval.over.clone());
        if let Some((entry, limit)) = over {
            let at = self.site(entry).unwrap_or(TextRange::empty(0.into()));
            self.need(
                Need::Budget,
                at,
                format!("the exported view's evaluation would {limit} here"),
                vec![
                    "compute less as the page opens, or let the page's script compute it"
                        .to_owned(),
                ],
            );
        }
    }

    fn need(&mut self, need: Need, at: TextRange, message: impl Into<String>, notes: Vec<String>) {
        self.findings.push(Finding {
            need,
            at,
            message: message.into(),
            notes,
        });
    }

    /// Counts the nodes of an item no element shows past.
    fn skip(&mut self, item: &UiItem) {
        // An explicit stack: a skipped subtree may nest past what the call
        // stack holds.
        let mut stack = vec![item];
        while let Some(item) = stack.pop() {
            match item {
                UiItem::Node(node) => {
                    self.key += 1;
                    stack.extend(node.children.iter().rev());
                }
                _ => {
                    let arms = crate::view_regions::arms(item);
                    for items in arms.into_iter().rev() {
                        stack.extend(items.iter().rev());
                    }
                }
            }
        }
    }

    /// The source span of handler-table entry `entry`.
    fn site(&self, entry: u32) -> Option<TextRange> {
        let eval = self.eval.as_deref()?;
        let (Site { at, instance, .. }, _) = eval.layout.handlers.get(entry as usize)?;
        Some(self.own(*instance, *at))
    }

    /// What `entry` shows here: its value when it never changes, else
    /// `None`, a wire for the script — which a static export refuses.
    /// Whether the constant entry `entry` holds; `None` when it changes.
    fn constant_truth(&mut self, entry: u32) -> Option<bool> {
        let eval = self.eval.as_deref_mut()?;
        if !eval.constant(entry) {
            return None;
        }
        let value = eval.value(entry, &[]).ok()?;
        Some(value.as_int().is_some_and(|v| v != 0))
    }

    /// The text a changing entry `entry` shows as the page opens, written
    /// into the page for a reader, or a crawler, whose script has not run;
    /// `None` for an entry that takes a region's binding, reads the locale
    /// the reader's browser decides, or faults.
    fn first_text(&mut self, entry: u32) -> Option<String> {
        let eval = self.eval.as_deref_mut()?;
        if eval.program.function(eval.func(entry)).params != 0 || eval.reads_locale(entry) {
            return None;
        }
        let value = eval.value(entry, &[]).ok()?;
        Some(text_of(&value))
    }

    fn fixed(&mut self, entry: u32, what: &str, fallback: TextRange) -> Fixed {
        let at = self.site(entry).unwrap_or(fallback);
        let Some(eval) = self.eval.as_deref_mut() else {
            return Fixed::Changes;
        };
        if eval.constant(entry) {
            if let Some(path) = eval.theme_path(entry)
                && let Some((name, token)) = css::theme_var(&path)
                && token == Token::Color
            {
                return Fixed::Theme(name);
            }
            return match eval.value(entry, &[]) {
                Ok(value) => Fixed::Value(value),
                // The VM computes it in the page as it opens.
                Err(_) if self.on_vm => Fixed::Changes,
                Err(fault) => {
                    self.need(
                        Need::Unsupported,
                        at,
                        format!("{what} faults as it is evaluated: {}", fault.message),
                        Vec::new(),
                    );
                    Fixed::Changes
                }
            };
        }
        if self.static_only {
            self.need(
                Need::Dynamic,
                at,
                format!("{what} changes while the page is open"),
                vec!["it reads state, or a region's binding, which a page without JavaScript cannot follow".to_owned()],
            );
        }
        Fixed::Changes
    }

    /// Lowers `node`, `depth` regions deep, unless it is past the budget.
    #[allow(clippy::too_many_arguments)]
    fn node(
        &mut self,
        node: &UiNode,
        parent: Parent,
        item: Option<(Role, Option<bool>)>,
        depth: u32,
        templated: bool,
        out: &mut Content,
    ) {
        if self.past_budget(node) {
            return;
        }
        self.nesting += 1;
        self.lower_node(node, parent, item, depth, templated, out);
        self.nesting -= 1;
    }

    /// What lowering `node` within the budget writes before its children:
    /// `None` when it lowers none. Apart from the walk over the children,
    /// so its frame is not on the stack while they are lowered.
    #[allow(clippy::too_many_arguments)]
    #[inline(never)]
    fn open_node(
        &mut self,
        node: &UiNode,
        parent: Parent,
        item: Option<(Role, Option<bool>)>,
        depth: u32,
        templated: bool,
        out: &mut Content,
    ) -> Option<Box<Opened>> {
        let key = self.key;
        self.key += 1;
        self.claim(node.instance, out);
        let control = self.vb.and_then(|vb| vb.control(NodeKey(key)));
        let routes: Vec<_> = self
            .vb
            .map(|vb| vb.routes(NodeKey(key)).to_vec())
            .unwrap_or_default();
        let kind = node.control;
        // A node drawn through a shader exports drawn as it is.
        if node.control_reads.iter().any(|(p, ..)| p == "paint") {
            self.need(
                Need::GpuOnly,
                self.own(node.instance, node.origin),
                format!(
                    "a `{}` is drawn through a shader by its `paint`, which no HTML element runs",
                    node.type_name
                ),
                vec![
                    "build for the browser with the Viso renderer: `viso build web-gpu`, or with DOM and GPU islands: `viso build web-hybrid`".to_owned(),
                    "or drop the `paint`".to_owned(),
                ],
            );
        }
        match (node.kind, kind) {
            (_, ControlKind::Shader) => {
                let what = "paints with a shader";
                self.need(
                    Need::GpuOnly,
                    self.own(node.instance, node.origin),
                    format!(
                        "a `{}` {what}, which no HTML element runs",
                        node.type_name
                    ),
                    vec![
                        "build for the browser with the Viso renderer: `viso build web-gpu`, or with DOM and GPU islands: `viso build web-hybrid`".to_owned(),
                        "or rewrite the node with widgets HTML has".to_owned(),
                    ],
                );
                for child in &node.children {
                    self.skip(child);
                }
                return None;
            }
            (_, ControlKind::Rust) if document_format(node).is_some() || standard_rust(node) => {}
            (NodeKind::Component, _) | (_, ControlKind::Router | ControlKind::Rust) => {
                self.need(
                    Need::Unsupported,
                    self.own(node.instance, node.origin),
                    if kind == ControlKind::Router {
                        format!(
                            "a `{}` shows pages a Rust router builds, which only the Viso runtime mounts",
                            node.type_name
                        )
                    } else if kind == ControlKind::Rust {
                        format!(
                            "`{}` is a Rust widget, which only the Viso runtime mounts",
                            node.type_name
                        )
                    } else {
                        format!(
                            "`{}` is a Rust component, which only the Viso runtime mounts",
                            node.type_name
                        )
                    },
                    Vec::new(),
                );
                for child in &node.children {
                    self.skip(child);
                }
                return None;
            }
            _ => {}
        }

        let mut el = Element::default();
        let widget = viso_schema::view::widget_role(&node.type_name);
        let role = match item {
            // A list's row is an item unless it says what else it is.
            Some((Role::ListItem, _)) => node.role.or(widget).or(Some(Role::ListItem)),
            item => node.role.or(item.map(|(role, _)| role)).or(widget),
        };
        let masked = control.as_ref().is_some_and(|c| c.tint.is_some());
        // An image tiled for good is a pattern its element's background or
        // mask repeats; an `<img>` repeats nothing.
        let tiled = matches!(node.type_name.as_str(), "Image" | "Svg")
            && control.as_ref().and_then(|c| c.fit).is_some_and(|fit| {
                let at = self.own(node.instance, node.origin);
                matches!(self.fixed(fit, "the fit", at), Fixed::Value(v) if v.as_int() == Some(3))
            });
        // A field that holds lines is a `<textarea>`, which one that turns
        // multi-line on the open page cannot become. A secure field holds
        // one line.
        let field = control
            .as_ref()
            .filter(|c| c.kind == ControlKind::TextInput);
        let secure = field
            .and_then(|c| c.secure)
            .is_some_and(|entry| self.constant_truth(entry) == Some(true));
        let lines = match field.and_then(|c| c.multiline).filter(|_| !secure) {
            Some(entry) => self.constant_truth(entry).unwrap_or_else(|| {
                let at = self.site(entry).unwrap_or(self.own(node.instance, node.origin));
                self.need(
                    Need::Unsupported,
                    at,
                    "whether the field holds lines changes while the page is open".to_owned(),
                    vec!["HTML holds lines in a `<textarea>` and one line in an `<input>`; give `multiline` a constant".to_owned()],
                );
                false
            }),
            None => false,
        };
        let summary = std::mem::take(&mut self.summary);
        if std::mem::take(&mut self.unfolded) && node.control == ControlKind::Section {
            el.attr("open", "");
        }
        if std::mem::take(&mut self.away) {
            el.attr("data-vx-away", "");
        }
        el.tag = match (node.type_name.as_str(), role) {
            _ if summary => "summary",
            ("Disclosure", _) => "details",
            ("Modal" | "Sheet", _) => "dialog",
            ("Button" | "Chip", _) => "button",
            ("Select", _) => "select",
            ("TextInput", _) if lines => "textarea",
            ("TextInput" | "NumberField" | "Toggle" | "CheckBox" | "Slider" | "Knob", _) => "input",
            ("Image" | "Svg", _) if !masked && !tiled => "img",
            ("Video" | "CameraView", _) => "video",
            ("Text", _) => "span",
            ("LinkLabel", _) => "a",
            ("Badge" | "Avatar", _) => "span",
            (_, Some(Role::Navigation)) => "nav",
            _ => "div",
        };
        el.base = match (node.kind, node.type_name.as_str()) {
            (NodeKind::Flex | NodeKind::Flow, _) => "vx-flex",
            (NodeKind::Grid, _) => "vx-grid",
            (NodeKind::Stack, _) => "vx-stack",
            (NodeKind::Absolute, _) => "vx-absolute",
            (NodeKind::Scroll | NodeKind::VirtualList, _) => "vx-scroll",
            (_, "Text" | "LinkLabel") => "vx-text",
            (_, "Button") => "vx-button",
            (_, "TextInput" | "NumberField") => "vx-input",
            (_, "Toggle" | "CheckBox") => "vx-check",
            (_, "Slider" | "Knob") => "vx-range",
            (_, "ProgressBar") => "vx-progress",
            (_, "ProgressRing") => "vx-ring",
            (_, "Spinner") => "vx-spinner",
            (_, "Badge") => "vx-badge",
            (_, "Chip") => "vx-chip",
            (_, "Stepper") => "vx-stepper",
            (_, "Avatar") => "vx-avatar",
            (_, "LevelMeter") => "vx-level",
            (_, "NeedleMeter") => "vx-needle",
            (_, "QrCode") => "vx-qr",
            (_, "Image" | "Svg") if masked => "vx-mask",
            (_, "Image" | "Svg") if tiled => "vx-pattern",
            (_, "Image" | "Svg") => "vx-image",
            (_, "Video" | "CameraView") => "vx-video",
            _ => "vx-leaf",
        };
        // A disclosure's caption header draws the chevron that turns with it.
        if summary
            && node.kind == NodeKind::Leaf
            && !matches!(node.type_name.as_str(), "Toggle" | "CheckBox")
        {
            el.classes.push("vx-chevron".to_owned());
        }
        // A radio group's caption option draws the circle that fills with
        // it; a segmented control's is a segment its thumb slides under.
        if item.is_some_and(|(role, _)| role == Role::Radio)
            && node.kind == NodeKind::Leaf
            && !matches!(node.type_name.as_str(), "Toggle" | "CheckBox")
        {
            let class = if self.segmented {
                "vx-segment"
            } else {
                "vx-radio"
            };
            el.classes.push(class.to_owned());
        }
        match node.type_name.as_str() {
            "LinkLabel" => el.classes.push("vx-link".to_owned()),
            "SegmentedControl" => el.classes.push("vx-segmented".to_owned()),
            "ColorPicker" => el.classes.push("vx-color".to_owned()),
            "ComboBox" => el.classes.push("vx-combo".to_owned()),
            "SearchField" => el.classes.push("vx-search".to_owned()),
            "CodeField" => el.classes.push("vx-code".to_owned()),
            "Popup" => el.classes.push("vx-popup".to_owned()),
            "Tooltip" => el.classes.push("vx-tooltip".to_owned()),
            "Modal" | "Sheet" => el.classes.push("vx-layer".to_owned()),
            "Toast" => el
                .classes
                .extend(["vx-layer".to_owned(), "vx-toast".to_owned()]),
            _ => {}
        }
        if node.kind == NodeKind::VirtualList {
            el.classes.push("vx-list".to_owned());
            if node.style.axis == Some(AxisIr::Row) {
                el.classes.push("vx-across".to_owned());
            }
            if node.style.list.is_some_and(|list| list.pages) {
                el.classes.push("vx-pages".to_owned());
            }
            if node.style.list.is_some_and(|list| list.lanes.is_some()) {
                el.classes.push("vx-lanes".to_owned());
            }
        }
        if node
            .style
            .scroll
            .is_some_and(|scroll| scroll.snap.is_some())
        {
            el.classes.push("vx-snap".to_owned());
        }
        match node.type_name.as_str() {
            "Button" | "Chip" => el.attr("type", "button"),
            "TextInput" | "NumberField" if !lines => el.attr("type", "text"),
            "Toggle" => {
                el.attr("type", "checkbox");
                el.attr("role", "switch");
            }
            "CheckBox" => el.attr("type", "checkbox"),
            "Slider" | "Knob" => {
                el.attr("type", "range");
                el.attr("min", "0");
                el.attr("max", "1");
                el.attr("step", "any");
                el.attr("value", "0");
            }
            "ProgressBar" | "ProgressRing" | "LevelMeter" => {
                el.attr("aria-valuemin", "0");
                el.attr("aria-valuemax", "1");
            }
            "NeedleMeter" => {
                el.attr("aria-valuemin", "0");
                el.attr("aria-valuemax", "100");
            }
            _ => {}
        }
        let unlabeled = control.as_ref().is_none_or(|c| c.semantics.label.is_none());
        match role {
            Some(Role::Image) if unlabeled => {}
            Some(role) => {
                if let Some(name) = aria_role(role, el.tag, &node.type_name) {
                    el.attr("role", name);
                }
            }
            None if matches!(node.type_name.as_str(), "RadioGroup" | "SegmentedControl") => {
                el.attr("role", "radiogroup")
            }
            None => {}
        }
        if let Some((role, selected)) = item {
            let state = if role == Role::Radio {
                "aria-checked"
            } else {
                "aria-selected"
            };
            if let Some(selected) = selected {
                el.attr(state, if selected { "true" } else { "false" });
                el.attr("tabindex", if selected { "0" } else { "-1" });
            }
        }
        match node.live {
            // A status speaks politely of itself.
            Some(LiveRegion::Polite) if role == Some(Role::Status) => {}
            Some(LiveRegion::Polite) => el.attr("aria-live", "polite"),
            Some(LiveRegion::Assertive) => el.attr("aria-live", "assertive"),
            _ => {}
        }
        if parent == Parent::Root {
            el.id = Some("viso-root");
        }

        let mut decls: Vec<(&'static str, String)> = Vec::new();
        self.layout(node, parent, &mut decls);

        let own = format!("v{key}");
        let mut wires = Vec::new();
        let mut selected = None;
        if let Some(control) = &control {
            selected = self.control(node, key, control, &own, &mut el, &mut decls, &mut wires);
        }
        if !routes.is_empty() && !templated && self.static_only {
            for route in &routes {
                let at = self
                    .site(route.handler)
                    .unwrap_or(self.own(node.instance, node.origin));
                self.need(
                    Need::Dynamic,
                    at,
                    format!("the `{}` handler changes the page", route.event.event()),
                    vec!["a page without JavaScript runs no handler".to_owned()],
                );
            }
        }
        if !self.static_only {
            for route in &routes {
                wires.push(Wire::On {
                    route: route.event,
                    handler: route.handler,
                    capture: route.capture,
                    kind,
                });
            }
            if kind.responds()
                && routes
                    .iter()
                    .any(|r| r.event.is_control() && kind.reports(r.event))
            {
                let entry = control.as_ref().and_then(|c| c.value);
                wires.push(Wire::Sync { kind, entry });
            }
        }
        let root_of = self.rooted.insert(node.instance);
        if let Some(named) = node.node_ref
            && !self.static_only
        {
            el.attr("data-node", &named.to_string());
        }
        if self.anchors {
            let reads = self.eval.as_deref().is_some_and(|eval| {
                eval.layout
                    .env
                    .iter()
                    .any(|e| e.instance == node.instance && e.field.anchored())
            });
            if root_of && reads {
                wires.push(Wire::Anchor(node.instance));
            }
            if parent == Parent::Root {
                el.attr("data-root", "");
            }
            let fit = self.fit(node, parent);
            if !fit.is_empty() {
                el.attr("data-fit", fit);
            }
            if let Some(scope) = node.style.scope {
                let basis = scope
                    .basis
                    .map_or_else(String::new, |b| css::number(f64::from(b)));
                el.attr("data-scope", &basis);
                if let Some(direction) = scope.direction {
                    el.attr(
                        "dir",
                        match direction {
                            viso_schema::LayoutDirection::Ltr => "ltr",
                            viso_schema::LayoutDirection::Rtl => "rtl",
                        },
                    );
                }
            }
        }
        let island = self.island(node, key);
        if island.is_some() && (depth > 0 || templated || !self.out.islands.is_empty()) {
            self.need(
                Need::Unsupported,
                self.own(node.instance, node.origin),
                if self.out.islands.is_empty() {
                    "an `Island` a region mounts, which a page draws only one of, once"
                } else {
                    "a second `Island`, where a page draws one"
                },
                vec![
                    "a `web-hybrid` page has one island, outside every `if`, `for` and `match`"
                        .to_owned(),
                ],
            );
        }
        if let Some((at, island)) = island {
            el.attr("data-viso-root", "");
            el.style("position: relative");
            wires.push(Wire::Island {
                island: at,
                inputs: island.inputs.clone(),
            });
            self.out.islands.push(island.instance);
        }
        if let Some(class) = self.out.sheet.class(&decls) {
            el.classes.push(class);
        }
        if el.own_class {
            el.classes.push(own);
        }
        if !wires.is_empty() {
            el.marked = true;
        }

        let mark = el.marked.then(|| {
            out.marks.push(Mark { wires });
            out.marks.len() - 1
        });
        let siblings = std::mem::take(&mut out.nodes);
        let child_parent = match node.kind {
            NodeKind::Flex => Some(Parent::Flex(node.style.axis.unwrap_or(AxisIr::Row))),
            NodeKind::Flow => Some(Parent::Flow),
            NodeKind::Grid => Some(Parent::Grid),
            NodeKind::Stack => Some(Parent::Stack(node.style.content_align.unwrap_or_default())),
            NodeKind::Absolute => Some(Parent::Absolute),
            NodeKind::Scroll | NodeKind::VirtualList => {
                Some(Parent::Scroll(node.style.axis.unwrap_or(AxisIr::Column)))
            }
            _ => None,
        };
        let item_role = match node.type_name.as_str() {
            "Tabs" => Some(Role::Tab),
            "RadioGroup" | "SegmentedControl" => Some(Role::Radio),
            "VirtualList" => Some(Role::ListItem),
            _ => None,
        };
        let segmented =
            std::mem::replace(&mut self.segmented, node.type_name == "SegmentedControl");
        let stretch = std::mem::replace(
            &mut self.stretch,
            node.kind == NodeKind::Flex && node.style.align == Some(Align::Stretch),
        );
        Some(Box::new(Opened {
            el,
            mark,
            siblings,
            child_parent: child_parent.filter(|_| island.is_none()),
            item_role,
            selected,
            kind,
            segmented,
            stretch,
        }))
    }

    /// [`node`](Self::node) within the budget: its element opened, its
    /// children lowered into it, and it closed. Only this small frame is on
    /// the stack for each level the children nest.
    #[allow(clippy::too_many_arguments)]
    fn lower_node(
        &mut self,
        node: &UiNode,
        parent: Parent,
        item: Option<(Role, Option<bool>)>,
        depth: u32,
        templated: bool,
        out: &mut Content,
    ) {
        let Some(open) = self.open_node(node, parent, item, depth, templated, out) else {
            return;
        };
        match open.child_parent {
            Some(child) => {
                let mut index = 0i64;
                for item in &node.children {
                    let selected = open.selected;
                    let item_of = open
                        .item_role
                        .map(|role| (role, selected.map(|s| s == index)));
                    match item {
                        UiItem::Node(n) => {
                            self.summary = index == 0 && node.type_name == "Disclosure";
                            self.unfolded =
                                open.kind == ControlKind::Accordion && selected == Some(index);
                            self.away = open.kind == ControlKind::Pages
                                && selected.is_some_and(|s| s != index);
                            self.node(n, child, item_of, depth, templated, out);
                            index += 1;
                        }
                        region => {
                            let item_of = open.item_role.map(|role| (role, None));
                            self.region(region, child, item_of, depth, out);
                        }
                    }
                }
            }
            None => {
                for child in &node.children {
                    self.skip(child);
                }
            }
        }
        self.close_node(open, out);
    }

    /// Closes the element [`open_node`](Self::open_node) opened, its
    /// children lowered.
    #[inline(never)]
    #[allow(
        clippy::boxed_local,
        reason = "the walk over the children holds only a pointer to what was opened"
    )]
    fn close_node(&mut self, open: Box<Opened>, out: &mut Content) {
        let Opened {
            el,
            mark,
            siblings,
            segmented,
            stretch,
            ..
        } = *open;
        self.stretch = stretch;
        self.segmented = segmented;
        let children = std::mem::replace(&mut out.nodes, siblings);
        out.nodes.push(Piece::Element {
            el: Box::new(el),
            children,
            mark,
        });
    }

    /// The axes along which `node`'s content decides its extent — it fits
    /// its content, or fills the cross axis of a flex container that does
    /// not stretch its children — as `data-fit` names them.
    fn fit(&self, node: &UiNode, parent: Parent) -> &'static str {
        if parent == Parent::Root {
            return "";
        }
        let (width, height) = extents(node);
        let sized = |length: LengthIr, axis: AxisIr| match length {
            LengthIr::Fit | LengthIr::MinContent | LengthIr::MaxContent => true,
            LengthIr::Fill { .. } => {
                matches!(parent, Parent::Flex(main) if main != axis) && !self.stretch
            }
            LengthIr::Fixed(_) | LengthIr::Relative { .. } => false,
        };
        match (sized(width, AxisIr::Row), sized(height, AxisIr::Column)) {
            (true, true) => "wh",
            (true, false) => "w",
            (false, true) => "h",
            (false, false) => "",
        }
    }

    /// The declarations of `node`'s box: how it lays out its children, and
    /// how its parent sizes it.
    fn layout(&mut self, node: &UiNode, parent: Parent, decls: &mut Vec<(&'static str, String)>) {
        let style = &node.style;
        let lengths = style.lengths();
        let device = &mut self.out.device;
        match node.kind {
            NodeKind::Flex | NodeKind::Flow => {
                if style.axis == Some(AxisIr::Column) && node.kind == NodeKind::Flex {
                    decls.push(("flex-direction", "column".into()));
                }
                if node.kind == NodeKind::Flow {
                    decls.push(("flex-wrap", "wrap".into()));
                    if let Some(gap) = lengths.row_gap {
                        decls.push(("row-gap", css::terms(gap, device)));
                    } else if let Some(gap) = style.line_gap.filter(|g| *g != 0.0) {
                        decls.push(("row-gap", css::px(f64::from(gap))));
                    }
                }
                match style.justify {
                    Some(Justify::Center) => decls.push(("justify-content", "center".into())),
                    Some(Justify::End) => decls.push(("justify-content", "flex-end".into())),
                    _ => {}
                }
                match style.align {
                    Some(Align::Center) => decls.push(("align-items", "center".into())),
                    Some(Align::End) => decls.push(("align-items", "flex-end".into())),
                    Some(Align::Stretch) => decls.push(("align-items", "stretch".into())),
                    _ => {}
                }
                let gap = if node.kind == NodeKind::Flow {
                    "column-gap"
                } else {
                    "gap"
                };
                if let Some(terms) = lengths.gap {
                    decls.push((gap, css::terms(terms, device)));
                } else if let Some(px) = style.gap.filter(|g| *g != 0.0) {
                    decls.push((gap, css::px(f64::from(px))));
                }
                padding(node, decls, device);
            }
            NodeKind::Grid | NodeKind::Stack | NodeKind::Absolute => padding(node, decls, device),
            NodeKind::Scroll | NodeKind::VirtualList => {
                let row = style.axis == Some(AxisIr::Row);
                if row {
                    decls.push(("flex-direction", "row".into()));
                    decls.push(("overflow-y", "hidden".into()));
                } else {
                    decls.push(("overflow-x", "hidden".into()));
                }
                // A snapping viewport rests its items as `--vx-snap` aligns
                // them, its inset kept clear.
                if let Some(scroll) = style.scroll
                    && let Some(snap) = scroll.snap
                {
                    let axis = if row { "x" } else { "y" };
                    decls.push(("scroll-snap-type", format!("{axis} mandatory")));
                    let align = match snap {
                        AotSnap::Start | AotSnap::Pages => "start",
                        AotSnap::Center => "center",
                        AotSnap::End => "end",
                    };
                    decls.push(("--vx-snap", align.into()));
                    if snap == AotSnap::Pages {
                        decls.push(("--vx-snap-stop", "always".into()));
                    }
                    if scroll.snap_inset > 0.0 {
                        let edge = if row {
                            "scroll-padding-inline"
                        } else {
                            "scroll-padding-block"
                        };
                        decls.push((edge, css::px(f64::from(scroll.snap_inset))));
                    }
                }
                // The page mounts every row; the browser skips laying out and
                // painting those off screen, sizing each at the estimate until
                // it has been shown.
                if node.kind == NodeKind::VirtualList
                    && let Some(list) = style.list
                {
                    decls.push(("--vx-row", css::terms(list.estimate, device)));
                    // A grid's lanes are the tracks across its axis; a
                    // masonry packs its items along it where the browser
                    // can.
                    if let Some(lanes) = list.lanes {
                        let track = match lanes.columns {
                            0 => format!(
                                "repeat(auto-fill, minmax(min({}, 100%), 1fr))",
                                css::terms(lanes.min, device)
                            ),
                            n => format!("repeat({n}, minmax(0, 1fr))"),
                        };
                        let (across, along) = if row {
                            ("grid-template-rows", "grid-template-columns")
                        } else {
                            ("grid-template-columns", "grid-template-rows")
                        };
                        decls.push(("display", "grid".into()));
                        decls.push((across, track));
                        if row {
                            decls.push(("grid-auto-flow", "column".into()));
                        }
                        if lanes.masonry {
                            decls.push((along, "masonry".into()));
                        }
                        let (gap, cross) = if row {
                            ("column-gap", "row-gap")
                        } else {
                            ("row-gap", "column-gap")
                        };
                        decls.push((gap, css::terms(lanes.gap, device)));
                        decls.push((cross, css::terms(lanes.cross_gap, device)));
                        decls.push(("align-items", "start".into()));
                        decls.push(("align-content", "start".into()));
                    }
                }
            }
            _ => {}
        }
        if let Some(size) = lengths.font_size {
            decls.push(("font-size", css::terms(size, device)));
        }

        if parent == Parent::Root {
            decls.push(("width", "100%".into()));
            decls.push(("height", "100%".into()));
            return;
        }
        let (width, height) = extents(node);
        let width = Extent::of(width, lengths.width.map(|t| css::terms(t, device)));
        let height = Extent::of(height, lengths.height.map(|t| css::terms(t, device)));
        match parent {
            Parent::Root => {}
            Parent::Flex(axis) => {
                let (main, cross, main_name, cross_name) = match axis {
                    AxisIr::Row => (width, height, "width", "height"),
                    AxisIr::Column => (height, width, "height", "width"),
                };
                match main {
                    Extent::Set(value) => {
                        decls.push(("flex", "none".into()));
                        decls.push((main_name, value));
                    }
                    // A fit shrinks to its min-content when its row overflows.
                    Extent::Fit => decls.push(("flex", "0 1 auto".into())),
                    Extent::Fill(weight) => {
                        decls.push(("flex", format!("{} 0 0", css::number(f64::from(weight)))));
                        decls.push((min_of(main_name), "0".into()));
                    }
                }
                match cross {
                    Extent::Set(value) => decls.push((cross_name, value)),
                    // A fill takes the whole line across, whatever its
                    // parent's `align` says of fits.
                    Extent::Fill(_) => decls.push(("align-self", "stretch".into())),
                    Extent::Fit => {}
                }
            }
            // A fill takes a whole line; a fit shrinks to its line.
            Parent::Flow => {
                match width {
                    Extent::Set(value) => {
                        decls.push(("flex", "none".into()));
                        decls.push(("width", value));
                    }
                    Extent::Fit => decls.push(("flex", "0 1 auto".into())),
                    Extent::Fill(_) => {
                        decls.push(("flex", "none".into()));
                        decls.push(("width", "100%".into()));
                    }
                }
                if let Extent::Set(value) = height {
                    decls.push(("height", value));
                }
            }
            Parent::Grid => {
                for (extent, name, place) in [
                    (width, "width", "justify-self"),
                    (height, "height", "align-self"),
                ] {
                    match extent {
                        Extent::Set(value) => {
                            decls.push((name, value));
                            decls.push((place, "start".into()));
                        }
                        Extent::Fit => decls.push((place, "start".into())),
                        Extent::Fill(_) => decls.push((place, "stretch".into())),
                    }
                }
            }
            Parent::Stack(align) => {
                let placed = match node.style.place {
                    Some(Placement::Stack(placed)) => placed,
                    _ => Default::default(),
                };
                let (x, y) = placed.align.unwrap_or(align).fractions();
                let edge = |f: f32| match f {
                    0.0 => "start",
                    0.5 => "center",
                    _ => "end",
                };
                decls.push(("grid-area", "1 / 1".into()));
                for (extent, name, place, f) in [
                    (width, "width", "justify-self", x),
                    (height, "height", "align-self", y),
                ] {
                    match extent {
                        Extent::Set(value) => {
                            decls.push((name, value));
                            decls.push((place, edge(f).into()));
                        }
                        Extent::Fit => decls.push((place, edge(f).into())),
                        Extent::Fill(_) => decls.push((place, "stretch".into())),
                    }
                }
                if placed.layer != 0 {
                    decls.push(("z-index", placed.layer.to_string()));
                }
            }
            Parent::Absolute => {
                decls.push(("position", "absolute".into()));
                let span = |span: Option<crate::ir::ui_ir::Span>| {
                    span.map(|s| TermsIr {
                        dp: s.fixed,
                        pct: s.pct,
                        ..TermsIr::default()
                    })
                };
                let insets = match (node.style.place, lengths.insets) {
                    (_, Some(terms)) => [terms.top, terms.end, terms.bottom, terms.start],
                    (Some(Placement::Absolute(placed)), None) => [
                        span(placed.top),
                        span(placed.end),
                        span(placed.bottom),
                        span(placed.start),
                    ],
                    _ => [None; 4],
                };
                let [top, end, bottom, start] = insets;
                for (extent, name, near, far) in [
                    (
                        width,
                        "width",
                        ("inset-inline-start", start),
                        ("inset-inline-end", end),
                    ),
                    (
                        height,
                        "height",
                        ("inset-block-start", top),
                        ("inset-block-end", bottom),
                    ),
                ] {
                    // A fill takes the box between its edges, the content
                    // box's where it names none; so does a fit pinned to both.
                    let fill = matches!(extent, Extent::Fill(_));
                    let near_at = near.1.or((fill || far.1.is_none()).then(TermsIr::default));
                    let far_at = far.1.or(fill.then(TermsIr::default));
                    for (property, at) in [(near.0, near_at), (far.0, far_at)] {
                        if let Some(at) = at {
                            decls.push((property, css::terms(at, device)));
                        }
                    }
                    if let Extent::Set(value) = extent {
                        decls.push((name, value));
                    }
                }
            }
            Parent::Scroll(axis) => {
                let (main, main_name) = match axis {
                    AxisIr::Row => (width, "width"),
                    AxisIr::Column => (height, "height"),
                };
                decls.push(("flex", "none".into()));
                if let Extent::Set(value) = main
                    && !value.contains('%')
                {
                    decls.push((main_name, value));
                }
            }
        }
    }

    /// What `entry` shows, or the wire that keeps `prop` current.
    #[allow(clippy::too_many_arguments)]
    fn bind(
        &mut self,
        wires: &mut Vec<Wire>,
        entry: Option<u32>,
        prop: Prop,
        what: &str,
        at: TextRange,
    ) -> Option<Fixed> {
        let entry = entry?;
        match self.fixed(entry, what, at) {
            Fixed::Changes => {
                wires.push(Wire::Prop { entry, prop });
                None
            }
            fixed => Some(fixed),
        }
    }

    /// Writes a video as a `<video>` playing inline: what it plays — its
    /// `url` in place of its `source` — and how it fills its box as its
    /// `src` and `object-fit`, how it plays as `autoplay`, `loop` and
    /// `muted`, and what a page sets only from its script — the volume, the
    /// rate, and anything that changes — as wires.
    fn video(
        &mut self,
        control: &Control,
        el: &mut Element,
        decls: &mut Vec<(&'static str, String)>,
        wires: &mut Vec<Wire>,
        at: TextRange,
    ) {
        el.attr("playsinline", "");
        el.attr("preload", "metadata");
        let url = self.bind(wires, control.url, Prop::Media("url"), "the URL", at);
        let by_url = match &url {
            Some(fixed) => !fixed.text().is_empty(),
            None => control.url.is_some(),
        };
        if let Some(fixed) = url.filter(|_| by_url) {
            el.attr("src", &fixed.text());
        } else if !by_url
            && let Some(fixed) = self.bind(
                wires,
                control.value,
                Prop::Source {
                    shown: Showing::Src,
                },
                "the source",
                at,
            )
            && let Some(id) = fixed.resource()
        {
            let url = self.asset(id);
            el.attr("src", &url);
        }
        if let Some(fixed) = self.bind(
            wires,
            control.fit,
            Prop::Fit {
                shown: Showing::Src,
            },
            "the fit",
            at,
        ) {
            let fit = fit(fixed.int().unwrap_or(0));
            if fit != "contain" {
                decls.push(("object-fit", object_fit(fit).into()));
            }
        }
        if control.tint.is_some() {
            self.need(
                Need::Unsupported,
                at,
                "a page does not tint a video",
                Vec::new(),
            );
        }
        for (entry, attr, what) in [
            (control.playing, "autoplay", "whether it plays"),
            (control.looping, "loop", "whether it loops"),
            (control.muted, "muted", "whether it is muted"),
            (
                control.controls,
                "controls",
                "whether it shows its controls",
            ),
        ] {
            if let Some(fixed) = self.bind(wires, entry, Prop::Media(attr), what, at)
                && fixed.truth()
            {
                el.attr(attr, "");
            }
        }
        if let Some(fixed) = self.bind(
            wires,
            control.fullscreen,
            Prop::Media("fullscreen"),
            "whether it shows full screen",
            at,
        ) && fixed.truth()
        {
            self.need(
                Need::Unsupported,
                at,
                "a page goes full screen only at a gesture of its reader's",
                Vec::new(),
            );
        }
        for (entry, name, what, default) in [
            (control.volume, "volume", "its volume", 1.0),
            (control.rate, "rate", "its rate", 1.0),
        ] {
            if let Some(entry) = entry
                && let Some(fixed) = self.bind(wires, Some(entry), Prop::Media(name), what, at)
                && fixed.float().is_some_and(|v| v != default)
            {
                if self.static_only {
                    self.need(
                        Need::Dynamic,
                        at,
                        format!("a page sets {what} from its script"),
                        vec!["a page without JavaScript plays at full volume and speed".to_owned()],
                    );
                } else {
                    wires.push(Wire::Prop {
                        entry,
                        prop: Prop::Media(name),
                    });
                }
            }
        }
    }

    /// Writes a camera view as a muted `<video>` playing inline, which the
    /// page's script gives the stream of its camera, asked of the browser:
    /// the camera as `data-vx-facing` (`user`, `environment`) or
    /// `data-vx-device`, a pause as `data-vx-paused`, the mirror asked as
    /// `data-vx-mirror`, and how it fills its box as `object-fit`. A page
    /// without script shows no camera.
    fn camera(
        &mut self,
        control: &Control,
        el: &mut Element,
        decls: &mut Vec<(&'static str, String)>,
        wires: &mut Vec<Wire>,
        at: TextRange,
    ) {
        el.attr("playsinline", "");
        el.attr("muted", "");
        if self.static_only {
            self.need(
                Need::Dynamic,
                at,
                "a page captures from a camera from its script",
                Vec::new(),
            );
            return;
        }
        if let Some(fixed) = self.bind(
            wires,
            control.value,
            Prop::Media("facing"),
            "which way its camera faces",
            at,
        ) && let Some(facing) = fixed.int().and_then(camera_facing)
        {
            el.attr("data-vx-facing", facing);
        }
        if let Some(fixed) = self.bind(wires, control.url, Prop::Media("device"), "its camera", at)
            && !fixed.text().is_empty()
        {
            el.attr("data-vx-device", &fixed.text());
        }
        if let Some(fixed) = self.bind(
            wires,
            control.playing,
            Prop::Media("capture"),
            "whether it captures",
            at,
        ) && !fixed.truth()
        {
            el.attr("data-vx-paused", "");
        }
        if let Some(fixed) = self.bind(
            wires,
            control.mirror,
            Prop::Media("mirror"),
            "whether it shows mirrored",
            at,
        ) && let Some(on) = fixed.int()
        {
            el.attr("data-vx-mirror", if on != 0 { "1" } else { "0" });
        }
        if let Some(fixed) = self.bind(
            wires,
            control.fit,
            Prop::Fit {
                shown: Showing::Src,
            },
            "the fit",
            at,
        ) {
            let fit = fit(fixed.int().unwrap_or(0));
            if fit != "contain" {
                decls.push(("object-fit", object_fit(fit).into()));
            }
        } else if control.fit.is_none() {
            decls.push(("object-fit", "cover".into()));
        }
        if control.tint.is_some() {
            self.need(
                Need::Unsupported,
                at,
                "a page does not tint a camera's picture",
                Vec::new(),
            );
        }
        wires.push(Wire::Camera);
    }

    /// Writes a colour picker as a colour input and, when it picks an
    /// opacity, a range of it: its colour, opaque, the input's value and
    /// its alpha the range's, its label the group's `aria-label`. The
    /// browser's own picker stands for a wheel.
    fn color_picker(
        &mut self,
        control: &Control,
        el: &mut Element,
        wires: &mut Vec<Wire>,
        at: TextRange,
    ) {
        let colour = match self.bind(
            wires,
            control.value,
            Prop::Picker("value"),
            "the picked colour",
            at,
        ) {
            Some(Fixed::Value(v)) => v.as_int().map(|c| c as u32),
            _ => None,
        };
        let alpha = match self.bind(
            wires,
            control.alpha,
            Prop::Picker("alpha"),
            "whether the picker takes an opacity",
            at,
        ) {
            Some(fixed) => fixed.truth(),
            // Unset, it takes one; changing, the script shows it or not.
            None => true,
        };
        // An unpicked picker starts at its opaque blue.
        let rgba = colour.unwrap_or(0x417ed9ff);
        let hex = format!("#{:06x}", rgba >> 8);
        let opacity = css::number(f64::from(rgba & 0xff) / 255.0);
        let hidden = if alpha { "" } else { " hidden" };
        el.markup = Some(format!(
            "<input type=\"color\" class=\"vx-color-value\" aria-label=\"Colour\" value=\"{hex}\">\
             <input type=\"range\" class=\"vx-range vx-color-alpha\" aria-label=\"Opacity\" min=\"0\" max=\"1\" step=\"any\" value=\"{opacity}\"{hidden}>"
        ));
        if control.semantics.label.is_none()
            && let Some(fixed) = self.bind(
                wires,
                control.caption,
                Prop::Label { alt: false },
                "the label",
                at,
            )
        {
            el.attr("aria-label", &fixed.text());
        }
    }

    /// Writes a combo box or a search field as a text input over a
    /// `<datalist>` of its options or suggestions, which the browser filters
    /// as the user types: a combo box's a `combobox`, a search field's a
    /// `search` input, each named by its label. A combo box without free
    /// text takes only an option, and a search field's `debounce` is how
    /// long, in milliseconds, its script waits to report a query.
    fn listed(
        &mut self,
        key: u32,
        control: &Control,
        el: &mut Element,
        wires: &mut Vec<Wire>,
        at: TextRange,
    ) {
        let search = control.kind == ControlKind::SearchField;
        let mut text = |this: &mut Self, entry, name, what| {
            this.bind(wires, entry, Prop::Listed(name), what, at)
                .map(|fixed| fixed.text())
        };
        let value = text(self, control.value, "value", "the text");
        let placeholder = text(self, control.placeholder, "placeholder", "the placeholder")
            .or_else(|| search.then(|| "Search".to_owned()));
        let label = match control.semantics.label {
            None => text(self, control.caption, "label", "the label"),
            Some(_) => None,
        };
        let options = match self.bind(
            wires,
            control.options,
            Prop::Listed("options"),
            "the labels its list offers",
            at,
        ) {
            Some(Fixed::Value(Value::List(items))) => items.iter().map(text_of).collect(),
            _ => Vec::new(),
        };
        if search {
            if let Some(fixed) = self.bind(
                wires,
                control.debounce,
                Prop::Listed("debounce"),
                "how long it waits",
                at,
            ) && let Some(secs) = fixed.float()
            {
                el.attr("data-debounce", &css::number(secs * 1000.0));
            }
        } else if let Some(fixed) = self.bind(
            wires,
            control.free_text,
            Prop::Listed("free"),
            "whether it takes any text",
            at,
        ) && fixed.truth()
        {
            el.attr("data-free", "true");
        }
        let list = format!("vx-l{key}");
        let mut markup = String::from(if search {
            "<input type=\"search\" class=\"vx-listed-value\""
        } else {
            "<input class=\"vx-listed-value\" role=\"combobox\" aria-autocomplete=\"list\""
        });
        let mut put = |name: &str, value: &str| {
            markup.push(' ');
            markup.push_str(name);
            markup.push_str("=\"");
            escape_attr(value, &mut markup);
            markup.push('"');
        };
        put("list", &list);
        for (name, value) in [
            ("value", value),
            ("placeholder", placeholder),
            ("aria-label", label),
        ] {
            if let Some(value) = value.filter(|v| !v.is_empty()) {
                put(name, &value);
            }
        }
        markup.push_str("><datalist id=\"");
        markup.push_str(&list);
        markup.push_str("\">");
        for option in &options {
            markup.push_str("<option value=\"");
            escape_attr(option, &mut markup);
            markup.push_str("\"></option>");
        }
        markup.push_str("</datalist>");
        el.markup = Some(markup);
    }

    /// Writes a code field as an input over a row of cells, a character
    /// each: the input, drawing nothing itself, takes the typing and asks the
    /// browser for a one-time code (`autocomplete="one-time-code"`), and the
    /// page's script shows what it holds in the cells; an `autofill` names
    /// another hint, or with none (a PIN) turns the browser's off. Its
    /// `length` is the
    /// cells and the input's `maxlength`; with `input: text` it takes letters
    /// too; a `secure` one is a password input whose cells draw dots; an
    /// `invalid` one is `aria-invalid`.
    fn code_field(
        &mut self,
        control: &Control,
        el: &mut Element,
        wires: &mut Vec<Wire>,
        at: TextRange,
    ) {
        let mut code = |this: &mut Self, entry, name, what| {
            this.bind(wires, entry, Prop::Code(name), what, at)
        };
        let value = code(self, control.value, "value", "the code").map(|f| f.text());
        let length = code(
            self,
            control.max_length,
            "length",
            "how many characters it has",
        )
        .and_then(|f| f.int())
        .unwrap_or(6)
        .clamp(1, 12);
        let kind = code(self, control.input_kind, "input", "what it takes")
            .and_then(|f| f.int())
            .unwrap_or(1);
        let secure = code(
            self,
            control.secure,
            "secure",
            "whether its cells draw dots",
        )
        .is_some_and(|f| f.truth());
        let invalid =
            code(self, control.invalid, "invalid", "its validity").is_some_and(|f| f.truth());
        // A one-time code unless it names another hint, or none: a PIN.
        let autofill = match code(self, control.autofill, "autofill", "its autofill") {
            Some(fixed) => fixed.int().and_then(autofill_token).unwrap_or("off"),
            None => "one-time-code",
        };
        let label = match control.semantics.label {
            None => code(self, control.caption, "label", "the label").map(|f| f.text()),
            Some(_) => None,
        }
        .unwrap_or_else(|| "Code".to_owned());
        wires.push(Wire::CodeField);
        let letters = !(1..=4).contains(&kind);
        el.attr("data-length", &length.to_string());
        if letters {
            el.attr("data-letters", "true");
        }
        if secure {
            el.attr("data-secure", "true");
        }
        if invalid {
            el.attr("data-invalid", "true");
        }
        let mut markup = String::from(
            "<input class=\"vx-code-value\" spellcheck=\"false\" autocapitalize=\"off\" \
             autocorrect=\"off\"",
        );
        let mut put = |name: &str, value: &str| {
            markup.push(' ');
            markup.push_str(name);
            markup.push_str("=\"");
            escape_attr(value, &mut markup);
            markup.push('"');
        };
        put("type", if secure { "password" } else { "text" });
        put("autocomplete", autofill);
        put("inputmode", if letters { "text" } else { "numeric" });
        if !letters {
            put("pattern", "[0-9]*");
        }
        put("maxlength", &length.to_string());
        put("aria-label", &label);
        if invalid {
            put("aria-invalid", "true");
        }
        let chars: Vec<char> = value.as_deref().unwrap_or_default().chars().collect();
        if !chars.is_empty() {
            let held: String = chars.iter().take(length as usize).collect();
            put("value", &held);
        }
        markup.push_str("><span class=\"vx-code-cells\" aria-hidden=\"true\">");
        for i in 0..length as usize {
            markup.push_str("<span class=\"vx-code-cell\">");
            match chars.get(i) {
                Some(_) if secure => markup.push('\u{2022}'),
                Some(&c) => escape_attr(&c.to_string(), &mut markup),
                None => {}
            }
            markup.push_str("</span>");
        }
        markup.push_str("</span>");
        el.markup = Some(markup);
    }

    /// Writes a popup, whose children after the first its script makes
    /// popovers placed against the first while it is open: its placement
    /// as `data-placement` (a `Placement` variant's index), its arrow's
    /// colour as `data-arrow`, `data-dismissible="false"` when a press
    /// outside or Escape leaves it open, `data-match` when its content is as
    /// wide as its anchor, and `data-open` while open. A page without a
    /// script shows an open one's content under its anchor.
    fn popup(&mut self, control: &Control, el: &mut Element, wires: &mut Vec<Wire>, at: TextRange) {
        wires.push(Wire::Popup);
        let mut popup = |this: &mut Self, entry, name, what| {
            this.bind(wires, entry, Prop::Popup(name), what, at)
        };
        if popup(self, control.value, "open", "whether it is open").is_some_and(|f| f.truth()) {
            el.attr("data-open", "true");
        }
        if let Some(at) = popup(self, control.axis, "placement", "where it sits")
            .and_then(|f| f.int())
            .filter(|&at| at != 0)
        {
            el.attr("data-placement", &at.to_string());
        }
        if let Some(fixed) = popup(self, control.tint, "arrow", "its arrow's colour")
            && !matches!(fixed, Fixed::Value(Value::Nil))
        {
            el.attr("data-arrow", &fixed.color());
        }
        if popup(
            self,
            control.wrap,
            "dismissible",
            "whether it closes itself",
        )
        .is_some_and(|f| !f.truth())
        {
            el.attr("data-dismissible", "false");
        }
        if popup(
            self,
            control.free_text,
            "match_anchor",
            "whether it is as wide as its anchor",
        )
        .is_some_and(|f| f.truth())
        {
            el.attr("data-match", "true");
        }
    }

    /// Writes a select as the page's `<select>`: a placeholder option its
    /// `placeholder` names, shown while no option is chosen and never
    /// offered, then an option for each of its `options`.
    fn select_field(
        &mut self,
        control: &Control,
        el: &mut Element,
        wires: &mut Vec<Wire>,
        at: TextRange,
    ) {
        el.classes.push("vx-select".to_owned());
        let options = match self.bind(
            wires,
            control.options,
            Prop::Choice("options"),
            "the options",
            at,
        ) {
            Some(Fixed::Value(Value::List(items))) => items.iter().map(text_of).collect(),
            _ => Vec::new(),
        };
        let placeholder = self
            .bind(
                wires,
                control.placeholder,
                Prop::Choice("placeholder"),
                "the placeholder",
                at,
            )
            .map(|f| f.text())
            .unwrap_or_default();
        let chosen = self
            .bind(
                wires,
                control.value,
                Prop::Choice("selected"),
                "the chosen option",
                at,
            )
            .and_then(|f| f.int())
            .and_then(|i| usize::try_from(i).ok())
            .filter(|&i| i < options.len());
        if control.semantics.label.is_none()
            && let Some(label) = self
                .bind(
                    wires,
                    control.caption,
                    Prop::Choice("label"),
                    "the label",
                    at,
                )
                .map(|f| f.text())
                .filter(|l| !l.is_empty())
        {
            el.attr("aria-label", &label);
        }
        let mut markup = String::from("<option value=\"\" disabled hidden");
        if chosen.is_none() {
            markup.push_str(" selected");
        }
        markup.push('>');
        escape_text(&placeholder, &mut markup);
        markup.push_str("</option>");
        for (i, label) in options.iter().enumerate() {
            markup.push_str("<option");
            if chosen == Some(i) {
                markup.push_str(" selected");
            }
            markup.push('>');
            escape_text(label, &mut markup);
            markup.push_str("</option>");
        }
        el.markup = Some(markup);
    }

    /// Writes a multi-select as a button naming what is chosen and a manual
    /// popover of check boxes, one an option; what the field shows while none
    /// is, and how many it names, in `data-placeholder` and `data-after`.
    fn multi_select(
        &mut self,
        control: &Control,
        el: &mut Element,
        wires: &mut Vec<Wire>,
        at: TextRange,
    ) {
        el.classes.push("vx-multi".to_owned());
        wires.push(Wire::MultiSelect);
        let options = match self.bind(
            wires,
            control.options,
            Prop::Chosen("options"),
            "the options",
            at,
        ) {
            Some(Fixed::Value(Value::List(items))) => items.iter().map(text_of).collect(),
            _ => Vec::new(),
        };
        let placeholder = self
            .bind(
                wires,
                control.placeholder,
                Prop::Chosen("placeholder"),
                "the placeholder",
                at,
            )
            .map(|f| f.text())
            .unwrap_or_default();
        let after = self
            .bind(
                wires,
                control.max,
                Prop::Chosen("summary_after"),
                "how many it names",
                at,
            )
            .and_then(|f| f.int())
            .and_then(|n| usize::try_from(n).ok())
            .unwrap_or(3);
        let chosen: Vec<bool> = match self.bind(
            wires,
            control.value,
            Prop::Chosen("chosen"),
            "the chosen options",
            at,
        ) {
            Some(Fixed::Value(Value::List(items))) => {
                let picked: Vec<i64> = items.iter().filter_map(Value::as_int).collect();
                (0..options.len())
                    .map(|i| picked.contains(&(i as i64)))
                    .collect()
            }
            _ => vec![false; options.len()],
        };
        let label = match control.semantics.label {
            Some(_) => None,
            None => self
                .bind(
                    wires,
                    control.caption,
                    Prop::Chosen("label"),
                    "the label",
                    at,
                )
                .map(|f| f.text())
                .filter(|l| !l.is_empty()),
        };
        el.attr("data-placeholder", &placeholder);
        el.attr("data-after", &after.to_string());
        let names: Vec<&str> = options
            .iter()
            .zip(&chosen)
            .filter(|(_, c)| **c)
            .map(|(o, _)| o.as_str())
            .collect();
        let caption = match names.len() {
            0 => placeholder.clone(),
            n if n > after => format!("{n} chosen"),
            _ => names.join(", "),
        };
        let mut markup = String::from(
            "<button type=\"button\" class=\"vx-multi-field\" aria-haspopup=\"true\" aria-expanded=\"false\"",
        );
        if let Some(label) = &label {
            markup.push_str(" aria-label=\"");
            escape_attr(label, &mut markup);
            markup.push('"');
        }
        markup.push_str("><span class=\"vx-multi-caption");
        if names.is_empty() {
            markup.push_str(" vx-multi-none");
        }
        markup.push_str("\">");
        escape_text(&caption, &mut markup);
        markup.push_str(
            "</span><span class=\"vx-multi-chevron\" aria-hidden=\"true\"></span></button>\
             <div class=\"vx-multi-panel vx-popover\" popover=\"manual\" role=\"group\" tabindex=\"-1\"",
        );
        if let Some(label) = &label {
            markup.push_str(" aria-label=\"");
            escape_attr(label, &mut markup);
            markup.push('"');
        }
        markup.push('>');
        for (option, on) in options.iter().zip(&chosen) {
            markup.push_str("<label class=\"vx-multi-option\"><input type=\"checkbox\"");
            if *on {
                markup.push_str(" checked");
            }
            markup.push_str("><span>");
            escape_text(option, &mut markup);
            markup.push_str("</span></label>");
        }
        markup.push_str("</div>");
        el.markup = Some(markup);
    }

    /// Writes a tag field as a chip a tag, each with a button that removes
    /// it, before a text input; the separator and the most tags it holds in
    /// `data-separator` and `data-max`.
    fn tag_field(
        &mut self,
        control: &Control,
        el: &mut Element,
        wires: &mut Vec<Wire>,
        at: TextRange,
    ) {
        el.classes.push("vx-tags".to_owned());
        el.attr("role", "group");
        wires.push(Wire::TagField);
        let tags: Vec<String> =
            match self.bind(wires, control.value, Prop::Tags("tags"), "the tags", at) {
                Some(Fixed::Value(Value::List(items))) => items.iter().map(text_of).collect(),
                _ => Vec::new(),
            };
        let placeholder = self
            .bind(
                wires,
                control.placeholder,
                Prop::Tags("placeholder"),
                "the placeholder",
                at,
            )
            .map(|f| f.text())
            .unwrap_or_default();
        let separator = self
            .bind(
                wires,
                control.chord,
                Prop::Tags("separator"),
                "the separator",
                at,
            )
            .map(|f| f.text())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| ",".to_owned());
        let max = self
            .bind(wires, control.max, Prop::Tags("max"), "the most tags", at)
            .and_then(|f| f.int())
            .unwrap_or(0);
        let label = match control.semantics.label {
            Some(_) => None,
            None => self
                .bind(wires, control.caption, Prop::Tags("label"), "the label", at)
                .map(|f| f.text())
                .filter(|l| !l.is_empty()),
        };
        if let Some(label) = &label {
            el.attr("aria-label", label);
        }
        el.attr("data-separator", &separator);
        el.attr("data-max", &max.to_string());
        let mut markup = String::new();
        for tag in &tags {
            markup.push_str("<span class=\"vx-tag\"><span class=\"vx-tag-label\">");
            escape_text(tag, &mut markup);
            markup.push_str(
                "</span><button type=\"button\" class=\"vx-tag-remove\" aria-label=\"Remove ",
            );
            escape_attr(tag, &mut markup);
            markup.push_str("\"></button></span>");
        }
        markup.push_str("<input type=\"text\" class=\"vx-tags-input\"");
        if !placeholder.is_empty() {
            markup.push_str(" placeholder=\"");
            escape_attr(&placeholder, &mut markup);
            markup.push('"');
        }
        if let Some(label) = &label {
            markup.push_str(" aria-label=\"");
            escape_attr(label, &mut markup);
            markup.push('"');
        }
        markup.push('>');
        el.markup = Some(markup);
    }

    /// Writes a calendar as the element the script draws its month in, a
    /// date picker and a time picker as the page's own `<input>` of a date or
    /// a time: the date or time, the bounds and the step in its attributes.
    fn dated(&mut self, control: &Control, el: &mut Element, wires: &mut Vec<Wire>, at: TextRange) {
        let kind = control.kind;
        let time = kind == ControlKind::TimePicker;
        let ranged = matches!(
            kind,
            ControlKind::RangeCalendar | ControlKind::DateRangePicker
        );
        let shown = |v: &Value| {
            if time {
                time_text(v, true)
            } else {
                date_text(v)
            }
        };
        let (value, end) = match self.bind(
            wires,
            control.value,
            Prop::Dated("value"),
            "the date, time or range",
            at,
        ) {
            Some(Fixed::Value(v)) if ranged => match v.fields() {
                Some([a, b]) => (date_text(a), date_text(b)),
                _ => (None, None),
            },
            Some(Fixed::Value(v)) => (shown(&v), None),
            _ => (None, None),
        };
        let mut bound = |this: &mut Self, entry, prop, what| {
            this.bind(wires, entry, prop, what, at)
                .and_then(|f| match f {
                    Fixed::Value(v) => shown(&v),
                    _ => None,
                })
        };
        let min = bound(self, control.min, Prop::Dated("min"), "the earliest");
        let max = bound(self, control.max, Prop::Dated("max"), "the latest");
        let label = match control.semantics.label {
            Some(_) => None,
            None => self
                .bind(
                    wires,
                    control.caption,
                    Prop::Dated("label"),
                    "the label",
                    at,
                )
                .map(|f| f.text())
                .filter(|l| !l.is_empty()),
        };
        if ranged {
            for (entry, name, prop, what) in [
                (
                    control.step,
                    "data-min-days",
                    Prop::Dated("min_days"),
                    "the fewest days",
                ),
                (
                    control.max_length,
                    "data-max-days",
                    Prop::Dated("max_days"),
                    "the most days",
                ),
            ] {
                if let Some(n) = self
                    .bind(wires, entry, prop, what, at)
                    .and_then(|f| f.int())
                    .filter(|&n| n > 0)
                {
                    el.attr(name, &n.to_string());
                }
            }
        }
        if matches!(kind, ControlKind::Calendar | ControlKind::RangeCalendar) {
            el.classes.push("vx-calendar".to_owned());
            el.attr("role", "group");
            wires.push(Wire::Calendar);
            if ranged {
                el.attr("data-range", "true");
            }
            if let Some(label) = &label {
                el.attr("aria-label", label);
            }
            for (name, v) in [
                ("data-value", &value),
                ("data-end", &end),
                ("data-min", &min),
                ("data-max", &max),
            ] {
                if let Some(v) = v {
                    el.attr(name, v);
                }
            }
            if self
                .bind(
                    wires,
                    control.marks,
                    Prop::Dated("week_numbers"),
                    "whether week numbers show",
                    at,
                )
                .is_some_and(|f| f.truth())
            {
                el.attr("data-weeks", "true");
            }
            return;
        }
        let mut step = None;
        if time {
            el.classes.push("vx-time".to_owned());
            let seconds = self
                .bind(
                    wires,
                    control.precision,
                    Prop::Dated("seconds"),
                    "whether it sets seconds",
                    at,
                )
                .is_some_and(|f| f.truth());
            let minutes = self
                .bind(
                    wires,
                    control.step,
                    Prop::Dated("minute_step"),
                    "the step of its minutes",
                    at,
                )
                .and_then(|f| f.int())
                .filter(|&n| n > 0)
                .unwrap_or(1);
            step = Some(if seconds { 1 } else { minutes * 60 });
            if seconds {
                el.attr("data-seconds", "true");
            }
        } else {
            el.classes
                .push(if ranged { "vx-date-range" } else { "vx-date" }.to_owned());
            // A date field shows the page's own format; its placeholder
            // and week numbers have no place there.
            for (entry, prop, what) in [
                (
                    control.placeholder,
                    Prop::Dated("placeholder"),
                    "the placeholder",
                ),
                (
                    control.marks,
                    Prop::Dated("week_numbers"),
                    "whether week numbers show",
                ),
            ] {
                let _ = self.bind(wires, entry, prop, what, at);
            }
        }
        if ranged {
            // A range as two of the page's date fields, its first day and
            // its last, in a group named by its label.
            el.attr("role", "group");
            if let Some(label) = &label {
                el.attr("aria-label", label);
            }
            let mut markup = String::new();
            for (part, name, v) in [("start", "Start", &value), ("end", "End", &end)] {
                if part == "end" {
                    markup.push_str("<span class=\"vx-date-range-dash\">–</span>");
                }
                markup.push_str(&format!(
                    "<input type=\"date\" class=\"vx-dated-input\" data-part=\"{part}\" aria-label=\"{name}\""
                ));
                for (attr, v) in [("value", v), ("min", &min), ("max", &max)] {
                    if let Some(v) = v {
                        markup.push_str(&format!(" {attr}=\"{v}\""));
                    }
                }
                markup.push('>');
            }
            el.markup = Some(markup);
            return;
        }
        let mut markup = format!(
            "<input type=\"{}\" class=\"vx-dated-input\"",
            if time { "time" } else { "date" }
        );
        for (name, v) in [("value", &value), ("min", &min), ("max", &max)] {
            if let Some(v) = v {
                markup.push_str(&format!(" {name}=\"{v}\""));
            }
        }
        if let Some(step) = step {
            markup.push_str(&format!(" step=\"{step}\""));
        }
        if let Some(label) = &label {
            markup.push_str(" aria-label=\"");
            escape_attr(label, &mut markup);
            markup.push('"');
        }
        markup.push('>');
        el.markup = Some(markup);
    }

    /// Writes a slider's axis, one running up the screen as `vx-vertical`,
    /// and its tint, which fills the track.
    fn slider_look(
        &mut self,
        control: &Control,
        el: &mut Element,
        decls: &mut Vec<(&'static str, String)>,
        wires: &mut Vec<Wire>,
        at: TextRange,
    ) {
        if let Some(axis) = control.axis
            && let Fixed::Value(v) = self.fixed(axis, "the slider's axis", at)
            && v.as_int() == Some(1)
        {
            el.classes.push("vx-vertical".to_owned());
        }
        if let Some(tint) = control.tint {
            match self.fixed(tint, "the tint", at) {
                Fixed::Changes => wires.push(Wire::Prop {
                    entry: tint,
                    prop: Prop::Var {
                        name: "--vx-ink".to_owned(),
                        token: VarToken::Color,
                    },
                }),
                Fixed::Value(v) if v.as_int().is_some() => {
                    decls.push(("--vx-ink", Fixed::Value(v).color()));
                }
                _ => {}
            }
        }
    }

    /// Writes a range slider as two of the page's range inputs laid over
    /// one track, named each for its thumb, the stretch between them filled
    /// from `--vx-lo` to `--vx-hi`; the script keeps them `min_gap` apart.
    fn range_slider(
        &mut self,
        control: &Control,
        el: &mut Element,
        decls: &mut Vec<(&'static str, String)>,
        wires: &mut Vec<Wire>,
        at: TextRange,
    ) {
        el.classes.push("vx-range-slider".to_owned());
        el.attr("role", "group");
        wires.push(Wire::RangeSlider);
        self.slider_look(control, el, decls, wires, at);
        let mut number = |this: &mut Self, entry, name, what| {
            this.bind(wires, entry, Prop::Ranged(name), what, at)
                .and_then(|f| f.float())
        };
        let min = number(self, control.min, "min", "the slider's minimum");
        let max = number(self, control.max, "max", "the slider's maximum");
        let step = number(self, control.step, "step", "the slider's step").filter(|s| *s > 0.0);
        let gap = number(
            self,
            control.fill_origin,
            "min_gap",
            "the thumbs' least gap",
        );
        let (lo, hi) = (min.unwrap_or(0.0), max.unwrap_or(1.0));
        let value = match self.bind(wires, control.value, Prop::Ranged("value"), "the range", at) {
            Some(Fixed::Value(v)) => match v.fields() {
                Some([a, b]) => a.as_float().zip(b.as_float()),
                _ => None,
            },
            _ => None,
        };
        let names = match self.bind(
            wires,
            control.options,
            Prop::Ranged("thumb_labels"),
            "the thumbs' names",
            at,
        ) {
            Some(Fixed::Value(Value::List(items))) if items.len() == 2 => {
                [text_of(&items[0]), text_of(&items[1])]
            }
            _ => ["Minimum".to_owned(), "Maximum".to_owned()],
        };
        if control.semantics.label.is_none()
            && let Some(label) = self
                .bind(
                    wires,
                    control.caption,
                    Prop::Ranged("label"),
                    "the label",
                    at,
                )
                .map(|f| f.text())
                .filter(|l| !l.is_empty())
        {
            el.attr("aria-label", &label);
        }
        if let Some(gap) = gap.filter(|g| *g > 0.0) {
            el.attr("data-min-gap", &css::number(gap));
        }
        let (low, high) = value.unwrap_or((lo, hi));
        let (low, high) = (low.min(high), high.max(low));
        if hi > lo {
            let at = |v: f64| css::number(((v - lo) / (hi - lo)).clamp(0.0, 1.0));
            decls.push(("--vx-lo", at(low)));
            decls.push(("--vx-hi", at(high)));
        }
        let mut markup = String::new();
        for (part, v, name) in [("low", low, &names[0]), ("high", high, &names[1])] {
            markup.push_str(&format!(
                "<input type=\"range\" class=\"vx-range-thumb\" data-part=\"{part}\" min=\"{}\" max=\"{}\" step=\"{}\" value=\"{}\" aria-label=\"",
                css::number(lo),
                css::number(hi),
                step.map_or_else(|| "any".to_owned(), css::number),
                css::number(v),
            ));
            escape_attr(name, &mut markup);
            markup.push_str("\">");
        }
        el.markup = Some(markup);
    }

    /// Writes a rating as a slider of `max` stars, those up to its score
    /// lit; the script takes presses and the arrows.
    fn rating(
        &mut self,
        control: &Control,
        el: &mut Element,
        decls: &mut Vec<(&'static str, String)>,
        wires: &mut Vec<Wire>,
        at: TextRange,
    ) {
        el.classes.push("vx-rating".to_owned());
        wires.push(Wire::Rating);
        self.slider_look(control, el, decls, wires, at);
        let mut int = |this: &mut Self, entry, name, what| {
            this.bind(wires, entry, Prop::Rated(name), what, at)
                .and_then(|f| f.int())
        };
        let max = int(self, control.max, "max", "the stars").map_or(5, |n| n.max(1));
        let score = int(self, control.value, "value", "the score").unwrap_or(0);
        let mut flag = |this: &mut Self, entry, name, what| {
            this.bind(wires, entry, Prop::Rated(name), what, at)
                .is_some_and(|f| f.truth())
        };
        let clearable = flag(self, control.wrap, "clearable", "whether it clears");
        let read_only = flag(
            self,
            control.free_text,
            "read_only",
            "whether it only shows",
        );
        let label = self
            .bind(
                wires,
                control.caption,
                Prop::Rated("label"),
                "the label",
                at,
            )
            .map(|f| f.text())
            .filter(|l| !l.is_empty());
        if control.semantics.label.is_none() {
            el.attr("aria-label", label.as_deref().unwrap_or("Rating"));
        }
        el.attr("role", "slider");
        if read_only {
            el.attr("data-read-only", "true");
            el.attr("aria-readonly", "true");
        } else {
            el.attr("tabindex", "0");
        }
        if clearable {
            el.attr("data-clearable", "true");
        }
        let score = score.clamp(0, max);
        el.attr("data-value", &score.to_string());
        el.attr("aria-valuemin", "0");
        el.attr("aria-valuemax", &max.to_string());
        el.attr("aria-valuenow", &score.to_string());
        let mut markup = String::new();
        for i in 0..max {
            markup.push_str(if i < score {
                "<span class=\"vx-star vx-on\"></span>"
            } else {
                "<span class=\"vx-star\"></span>"
            });
        }
        el.markup = Some(markup);
    }

    /// Writes a pagination as a navigation landmark of previous and next
    /// round a run of page buttons, which the script lays out for the
    /// current page.
    fn pagination(
        &mut self,
        control: &Control,
        el: &mut Element,
        wires: &mut Vec<Wire>,
        at: TextRange,
    ) {
        el.classes.push("vx-pagination".to_owned());
        el.tag = "nav";
        el.attr("aria-label", "Pagination");
        wires.push(Wire::Pagination);
        for (entry, name, what, data) in [
            (control.max, "count", "the pages", "data-count"),
            (
                control.step,
                "siblings",
                "the pages either side",
                "data-siblings",
            ),
            (control.value, "current", "the page", "data-current"),
        ] {
            if let Some(n) = self
                .bind(wires, entry, Prop::Paged(name), what, at)
                .and_then(|f| f.int())
            {
                el.attr(data, &n.to_string());
            }
        }
        el.markup = Some(
            "<button type=\"button\" class=\"vx-page-step\" data-by=\"-1\" aria-label=\"Previous page\">‹</button>\
             <span class=\"vx-pages\"></span>\
             <button type=\"button\" class=\"vx-page-step\" data-by=\"1\" aria-label=\"Next page\">›</button>"
                .to_owned(),
        );
    }

    /// Writes a breadcrumb as a navigation landmark of its steps between
    /// separators, each before the last a button, the middle of a long path
    /// folded behind an ellipsis.
    fn breadcrumb(
        &mut self,
        control: &Control,
        el: &mut Element,
        wires: &mut Vec<Wire>,
        at: TextRange,
    ) {
        el.classes.push("vx-breadcrumb".to_owned());
        el.tag = "nav";
        el.attr("aria-label", "Breadcrumb");
        wires.push(Wire::Breadcrumb);
        let steps: Vec<String> = match self.bind(
            wires,
            control.options,
            Prop::Crumbs("steps"),
            "the steps",
            at,
        ) {
            Some(Fixed::Value(Value::List(items))) => items.iter().map(text_of).collect(),
            _ => Vec::new(),
        };
        let most = self
            .bind(
                wires,
                control.max,
                Prop::Crumbs("max_shown"),
                "the steps shown",
                at,
            )
            .and_then(|f| f.int())
            .and_then(|n| usize::try_from(n).ok())
            .filter(|&n| n > 0);
        if let Some(most) = most {
            el.attr("data-max-shown", &most.to_string());
        }
        let separator = self
            .bind(
                wires,
                control.chord,
                Prop::Crumbs("separator"),
                "the separator",
                at,
            )
            .map(|f| f.text())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "/".to_owned());
        el.attr("data-separator", &separator);
        let fold = most.map(|m| m.max(3)).filter(|&m| steps.len() > m);
        let folded = |i: usize| fold.is_some_and(|m| i >= 1 && i < steps.len() - (m - 2));
        let last = steps.len().saturating_sub(1);
        let mut markup = String::new();
        let sep = |hidden: bool, out: &mut String| {
            out.push_str("<span class=\"vx-crumb-sep\" aria-hidden=\"true\"");
            if hidden {
                out.push_str(" hidden");
            }
            out.push('>');
            escape_text(&separator, out);
            out.push_str("</span>");
        };
        for (i, step) in steps.iter().enumerate() {
            if fold.is_some() && i == 1 {
                markup.push_str("<button type=\"button\" class=\"vx-crumb-more\" aria-label=\"Show the whole path\">…</button>");
                sep(false, &mut markup);
            }
            if i == last {
                markup.push_str("<span class=\"vx-crumb-current\" aria-current=\"page\">");
                escape_text(step, &mut markup);
                markup.push_str("</span>");
            } else {
                let hidden = folded(i);
                markup.push_str(&format!(
                    "<button type=\"button\" class=\"vx-crumb\" data-at=\"{i}\"{}>",
                    if hidden { " hidden" } else { "" }
                ));
                escape_text(step, &mut markup);
                markup.push_str("</button>");
                sep(hidden, &mut markup);
            }
        }
        el.markup = Some(markup);
    }

    /// Writes a split button as a menu whose anchor is its chevron: its main
    /// half a button of its caption, the chevron beside it opening the
    /// panel its items gather into, below the whole button.
    fn split_button(
        &mut self,
        control: &Control,
        el: &mut Element,
        wires: &mut Vec<Wire>,
        at: TextRange,
    ) {
        wires.push(Wire::Menu);
        el.attr("data-menu", "anchored");
        el.classes
            .extend(["vx-menu".to_owned(), "vx-split".to_owned()]);
        el.attr("role", "group");
        let caption = self
            .bind(
                wires,
                control.caption,
                Prop::Menu("split"),
                "the caption",
                at,
            )
            .map(|f| f.text())
            .unwrap_or_default();
        let mut markup = String::from("<button type=\"button\" class=\"vx-split-main\">");
        escape_text(&caption, &mut markup);
        markup.push_str("</button><button type=\"button\" class=\"vx-split-more\" aria-label=\"");
        markup.push_str(SPLIT_MORE);
        markup.push_str("\" aria-haspopup=\"menu\" aria-expanded=\"false\"><svg viewBox=\"0 0 16 16\" aria-hidden=\"true\">");
        markup.push_str(&icon_path(Glyph::ChevronDown));
        markup.push_str("</svg></button>");
        el.markup = Some(markup);
    }

    /// Writes a speed dial as a group of its actions, hidden until its main
    /// button opens them, each a button of a caption beside a round mark
    /// that reports its index.
    fn speed_dial(
        &mut self,
        control: &Control,
        el: &mut Element,
        wires: &mut Vec<Wire>,
        at: TextRange,
    ) {
        el.classes.push("vx-speed-dial".to_owned());
        el.attr("role", "group");
        wires.push(Wire::SpeedDial);
        let label = self
            .bind(wires, control.caption, Prop::Dial("label"), "the label", at)
            .map(|f| f.text())
            .unwrap_or_default();
        let actions: Vec<String> = match self.bind(
            wires,
            control.options,
            Prop::Dial("actions"),
            "the actions",
            at,
        ) {
            Some(Fixed::Value(Value::List(items))) => items.iter().map(text_of).collect(),
            _ => Vec::new(),
        };
        let mut markup = String::from("<span class=\"vx-dial-actions\" hidden>");
        for (i, action) in actions.iter().enumerate() {
            markup.push_str(&format!(
                "<button type=\"button\" class=\"vx-dial-action\" data-at=\"{i}\" aria-label=\""
            ));
            escape_attr(action, &mut markup);
            markup.push_str("\"><span class=\"vx-dial-caption\">");
            escape_text(action, &mut markup);
            markup.push_str(
                "</span><span class=\"vx-dial-act\" aria-hidden=\"true\">•</span></button>",
            );
        }
        markup.push_str("</span><button type=\"button\" class=\"vx-dial-main\" aria-expanded=\"false\" aria-label=\"");
        escape_attr(&label, &mut markup);
        markup.push_str("\">+</button>");
        el.markup = Some(markup);
    }

    /// Writes a radial menu: what it holds stays, and the page script adds
    /// the ring of its items that a context menu's press opens round it.
    fn radial_menu(
        &mut self,
        control: &Control,
        el: &mut Element,
        wires: &mut Vec<Wire>,
        at: TextRange,
    ) {
        el.classes.push("vx-radial".to_owned());
        let mut fixed = Vec::new();
        for (entry, name) in [(control.options, "items"), (control.caption, "label")] {
            if let Some(Fixed::Value(value)) =
                self.bind(wires, entry, Prop::Kit("radial", name), name, at)
                && let Ok(js) = super::script::literal(&value)
            {
                fixed.push((name, js));
            }
        }
        wires.push(Wire::Kit("radial", fixed));
    }

    /// Writes a toolbar as a row of its tools, each a button carrying its
    /// priority, and the more button at its end opening a popover list of
    /// the same tools, which the script shows for the ones that fold.
    fn toolbar(
        &mut self,
        control: &Control,
        el: &mut Element,
        wires: &mut Vec<Wire>,
        at: TextRange,
    ) {
        el.classes.push("vx-toolbar".to_owned());
        el.attr("role", "toolbar");
        wires.push(Wire::Toolbar);
        let mut text = |this: &mut Self, entry, name, what| {
            this.bind(wires, entry, Prop::Tools(name), what, at)
                .map(|f| f.text())
                .filter(|t| !t.is_empty())
        };
        let label = text(self, control.caption, "label", "the label");
        let more = text(
            self,
            control.placeholder,
            "more_label",
            "the more button's name",
        );
        if control.semantics.label.is_none() {
            el.attr("aria-label", label.as_deref().unwrap_or("Toolbar"));
        }
        let tools: Vec<(String, i64, bool)> = match self.bind(
            wires,
            control.options,
            Prop::Tools("tools"),
            "the tools",
            at,
        ) {
            Some(Fixed::Value(Value::List(items))) => items
                .iter()
                .filter_map(|item| {
                    let Value::Agg(tool) = item else { return None };
                    let label = tool.fields.first().map(text_of).unwrap_or_default();
                    let priority = tool.fields.get(1).and_then(Value::as_int).unwrap_or(0);
                    let enabled = tool.fields.get(2).and_then(Value::as_int) != Some(0);
                    Some((label, priority, enabled))
                })
                .collect(),
            _ => Vec::new(),
        };
        let button = |class: &str,
                      i: usize,
                      (label, priority, enabled): &(String, i64, bool),
                      out: &mut String| {
            out.push_str(&format!(
                "<button type=\"button\" class=\"{class}\" data-at=\"{i}\" data-priority=\"{priority}\""
            ));
            if class == "vx-tool-row" {
                out.push_str(" role=\"menuitem\" hidden");
            }
            if !enabled {
                out.push_str(" disabled");
            }
            out.push('>');
            escape_text(label, out);
            out.push_str("</button>");
        };
        let mut markup = String::new();
        for (i, tool) in tools.iter().enumerate() {
            button("vx-tool", i, tool, &mut markup);
        }
        markup.push_str("<span class=\"vx-tool-gap\"></span><button type=\"button\" class=\"vx-tool-more\" aria-haspopup=\"menu\" aria-expanded=\"false\" hidden aria-label=\"");
        escape_attr(more.as_deref().unwrap_or("More"), &mut markup);
        markup.push_str("\"><svg viewBox=\"0 0 16 16\" aria-hidden=\"true\">");
        markup.push_str(&icon_path(Glyph::More));
        markup.push_str("</svg></button><div class=\"vx-tool-panel vx-popover\" popover=\"manual\" role=\"menu\" tabindex=\"-1\">");
        for (i, tool) in tools.iter().enumerate() {
            button("vx-tool-row", i, tool, &mut markup);
        }
        markup.push_str("</div>");
        el.markup = Some(markup);
    }

    /// Writes a standard `Markdown` or `Html` document: its source, which
    /// the page script renders as the element's content, how it looks, and
    /// its `changed` handlers, which make its task boxes toggle.
    fn document(
        &mut self,
        control: &Control,
        format: &'static str,
        el: &mut Element,
        decls: &mut Vec<(&'static str, String)>,
        wires: &mut Vec<Wire>,
        at: TextRange,
    ) {
        el.classes.push("vx-document".to_owned());
        el.attr("data-format", format);
        wires.push(Wire::Document);
        let Some(rust) = control.rust.as_deref() else {
            return;
        };
        for &(place, entry) in &rust.properties {
            let Some(&name) = DOCUMENT_PROPERTIES.get(usize::from(place)) else {
                continue;
            };
            let Some(Fixed::Value(value)) =
                self.bind(wires, Some(entry), Prop::Document(name), "the document", at)
            else {
                continue;
            };
            match name {
                "source" => el.attr("data-source", &text_of(&value)),
                "selectable" if value.as_int().is_some_and(|n| n != 0) => {
                    el.attr("data-selectable", "");
                }
                "font_size" => decls.push(("font-size", css_length(Some(&value)))),
                "color" => {
                    if let Some(color) = value.as_int() {
                        decls.push(("color", css::color(color)));
                    }
                }
                _ => {}
            }
        }
        for &(place, handler) in &rust.events {
            if place == 0 {
                el.attr("data-tasks", "");
                wires.push(Wire::On {
                    route: EventRoute::Changed,
                    handler,
                    capture: false,
                    kind: ControlKind::Rust,
                });
            }
        }
    }

    /// Writes a file tree: the page script lays its rows out from its
    /// entries, the folders open and the keys selected, and reports what the
    /// user changes, opens and asks for.
    fn file_tree(
        &mut self,
        control: &Control,
        el: &mut Element,
        wires: &mut Vec<Wire>,
        at: TextRange,
    ) {
        el.classes.push("vx-file-tree".to_owned());
        el.attr("role", "tree");
        el.attr("tabindex", "0");
        let routes = [
            EventRoute::SelectedChanged,
            EventRoute::Changed,
            EventRoute::Submitted,
            EventRoute::Refresh,
        ];
        let fixed = self.rust_parts(control, wires, at, &TREE_PROPERTIES, Prop::Tree, &routes);
        wires.push(Wire::Tree(fixed));
    }

    /// Writes a data grid: the page script lays its rows out under its
    /// columns, sorts them by a header and reports the rows selected, the
    /// sort and the cell activated.
    fn data_grid(
        &mut self,
        control: &Control,
        el: &mut Element,
        wires: &mut Vec<Wire>,
        at: TextRange,
    ) {
        el.classes.push("vx-data-grid".to_owned());
        el.attr("role", "grid");
        el.attr("tabindex", "0");
        let routes = [
            EventRoute::SelectedChanged,
            EventRoute::Changed,
            EventRoute::Submitted,
        ];
        let fixed = self.rust_parts(control, wires, at, &GRID_PROPERTIES, Prop::Grid, &routes);
        wires.push(Wire::Grid(fixed));
    }

    /// Writes a command palette: the page script lays a layer over the
    /// window holding its field and the commands the query matches, and
    /// reports the command run and the palette closing itself.
    fn command_palette(
        &mut self,
        control: &Control,
        el: &mut Element,
        wires: &mut Vec<Wire>,
        at: TextRange,
    ) {
        el.classes.push("vx-command-palette".to_owned());
        let routes = [EventRoute::Changed, EventRoute::Submitted];
        let fixed = self.rust_parts(
            control,
            wires,
            at,
            &PALETTE_PROPERTIES,
            Prop::Palette,
            &routes,
        );
        wires.push(Wire::Palette(fixed));
    }

    /// Writes one of the standard Rust widgets the page script builds whole
    /// from its properties, `kit` saying which.
    fn kit(
        &mut self,
        kit: &'static Kit,
        control: &Control,
        el: &mut Element,
        wires: &mut Vec<Wire>,
        at: TextRange,
    ) {
        el.classes.push(kit.class.to_owned());
        let set = kit.set;
        let fixed = self.rust_parts(
            control,
            wires,
            at,
            kit.properties,
            |name| Prop::Kit(set, name),
            kit.routes,
        );
        wires.push(Wire::Kit(set, fixed));
    }

    /// A standard Rust widget's own properties, named `names` in the
    /// schema's order and shown as `prop` says: those the view fixes as
    /// script, the rest wired; and its events, each at its place, heard on
    /// `routes`' route there.
    fn rust_parts(
        &mut self,
        control: &Control,
        wires: &mut Vec<Wire>,
        at: TextRange,
        names: &[&'static str],
        prop: impl Fn(&'static str) -> Prop,
        routes: &[EventRoute],
    ) -> Vec<(&'static str, String)> {
        let Some(rust) = control.rust.as_deref() else {
            return Vec::new();
        };
        let mut fixed = Vec::new();
        for &(place, entry) in &rust.properties {
            let Some(&name) = names.get(usize::from(place)) else {
                continue;
            };
            if let Some(Fixed::Value(value)) = self.bind(wires, Some(entry), prop(name), name, at)
                && let Ok(js) = super::script::literal(&value)
            {
                fixed.push((name, js));
            }
        }
        for &(place, handler) in &rust.events {
            let Some(&route) = routes.get(usize::from(place)) else {
                continue;
            };
            wires.push(Wire::On {
                route,
                handler,
                capture: false,
                kind: ControlKind::Rust,
            });
        }
        fixed
    }

    /// Writes an adaptive navigation's strip: a tab list of its destinations,
    /// each its icon and its caption, which the page script arranges and
    /// selects by.
    fn nav_strip(
        &mut self,
        control: &Control,
        el: &mut Element,
        wires: &mut Vec<Wire>,
        at: TextRange,
    ) {
        el.classes.push("vx-nav-strip".to_owned());
        let destinations = self.bind(
            wires,
            control.options,
            Prop::Nav("destinations"),
            "the destinations",
            at,
        );
        let Some(Fixed::Value(Value::List(items))) = destinations else {
            return;
        };
        let mut markup = String::from("<div class=\"vx-nav-list\" role=\"tablist\">");
        for (i, item) in items.iter().enumerate() {
            let Value::Agg(item) = item else { continue };
            let label = item.fields.first().map(text_of).unwrap_or_default();
            markup.push_str(&format!(
                "<button type=\"button\" class=\"vx-nav-item\" role=\"tab\" data-at=\"{i}\">"
            ));
            if let Some(glyph) = item.fields.get(1).and_then(nav_icon) {
                markup.push_str(
                    "<svg class=\"vx-nav-icon\" viewBox=\"0 0 16 16\" aria-hidden=\"true\">",
                );
                markup.push_str(&icon_path(glyph));
                markup.push_str("</svg>");
            }
            markup.push_str("<span>");
            escape_text(&label, &mut markup);
            markup.push_str("</span></button>");
        }
        markup.push_str("</div>");
        el.markup = Some(markup);
    }

    /// Writes an adaptive split: whether it shows its detail, the size
    /// class its panes stand side by side from and the list's width, which
    /// the page script arranges its panes by, reporting a back gesture.
    fn adaptive_split(
        &mut self,
        control: &Control,
        el: &mut Element,
        wires: &mut Vec<Wire>,
        at: TextRange,
    ) {
        el.classes.push("vx-adaptive-split".to_owned());
        wires.push(Wire::Adaptive);
        let detail = self.bind(
            wires,
            control.value,
            Prop::Adaptive("detail"),
            "whether the detail shows",
            at,
        );
        if detail.is_some_and(|f| f.truth()) {
            el.attr("data-detail", "");
        }
        let side = self.bind(
            wires,
            control.fit,
            Prop::Adaptive("side_by_side"),
            "where the panes stand side by side",
            at,
        );
        if let Some(class) = side.and_then(|f| f.int()) {
            el.attr("data-side", &class.to_string());
        }
        let width = self.bind(
            wires,
            control.min,
            Prop::Adaptive("list_width"),
            "the list's width",
            at,
        );
        if let Some(width) = width.and_then(|f| f.float()) {
            el.attr("data-list-width", &width.to_string());
        }
    }

    fn split_bar(
        &mut self,
        control: &Control,
        el: &mut Element,
        wires: &mut Vec<Wire>,
        at: TextRange,
    ) {
        el.classes.push("vx-split-bar".to_owned());
        el.attr("role", "separator");
        el.attr("tabindex", "0");
        wires.push(Wire::Splitter);
        let fixed = self.bind(
            wires,
            control.value,
            Prop::Split("at"),
            "where the bar stands",
            at,
        );
        if let Some(Fixed::Value(Value::Agg(place))) = fixed
            && let Some(v) = place.fields.first().and_then(Value::as_float)
        {
            el.attr("data-kind", &place.tag.to_string());
            el.attr("data-at", &v.to_string());
        }
        let axis = self.bind(wires, control.axis, Prop::Split("axis"), "the axis", at);
        if axis.and_then(|f| f.int()) == Some(1) {
            el.attr("data-axis", "column");
        }
        let mut least = |this: &mut Self, entry, name, attr| {
            if let Some(v) = this
                .bind(
                    wires,
                    entry,
                    Prop::Split(name),
                    "the least a pane keeps",
                    at,
                )
                .and_then(|f| f.float())
            {
                el.attr(attr, &v.to_string());
            }
        };
        least(self, control.min, "min_lead", "data-min-lead");
        least(self, control.max, "min_trail", "data-min-trail");
        if let Some(label) = self.bind(
            wires,
            control.caption,
            Prop::Split("label"),
            "the label",
            at,
        ) {
            let label = label.text();
            if !label.is_empty() {
                el.attr("aria-label", &label);
            }
        }
    }

    /// Writes a dock: the page script moves its panels into the splits and
    /// tab groups its layout says, and reports each change the user makes.
    fn dock(&mut self, control: &Control, el: &mut Element, wires: &mut Vec<Wire>, at: TextRange) {
        el.classes.push("vx-dock".to_owned());
        el.attr("role", "region");
        let mut fixed = Vec::new();
        if let Some(Fixed::Value(value)) =
            self.bind(wires, control.value, Prop::Dock("layout"), "the layout", at)
            && let Ok(js) = super::script::literal(&value)
        {
            fixed.push(("layout", js));
        }
        if let Some(label) = self.bind(wires, control.caption, Prop::Dock("label"), "the label", at)
        {
            let label = label.text();
            if !label.is_empty() {
                el.attr("aria-label", &label);
            }
        }
        wires.push(Wire::Dock(fixed));
    }

    /// Writes a tour step as what it holds with its bubble before it: a
    /// popover dialog named by the step's title, saying its text, with the
    /// count its tour fills in and Skip, Back and Next buttons.
    fn tour_step(
        &mut self,
        control: &Control,
        el: &mut Element,
        wires: &mut Vec<Wire>,
        at: TextRange,
    ) {
        el.classes.push("vx-tour-step".to_owned());
        let mut text = |this: &mut Self, entry, name, what| {
            this.bind(wires, entry, Prop::TourText(name), what, at)
                .map(|f| f.text())
                .unwrap_or_default()
        };
        let title = text(self, control.caption, "title", "the title");
        let said = text(self, control.empty_text, "text", "the text");
        let mut markup = String::from(
            "<div class=\"vx-tour-bubble vx-popover\" popover=\"manual\" role=\"dialog\" tabindex=\"-1\" aria-label=\"",
        );
        escape_attr(&title, &mut markup);
        markup.push_str("\"><div class=\"vx-tour-title\">");
        escape_text(&title, &mut markup);
        markup.push_str("</div><div class=\"vx-tour-text\">");
        escape_text(&said, &mut markup);
        markup.push_str(
            "</div><div class=\"vx-tour-row\"><span class=\"vx-tour-count\"></span>\
             <button type=\"button\" class=\"vx-tour-skip\">Skip</button>\
             <button type=\"button\" class=\"vx-tour-back\">Back</button>\
             <button type=\"button\" class=\"vx-tour-next\">Next</button></div></div>",
        );
        el.markup = Some(markup);
    }

    /// Writes a skeleton as a block of a quiet colour, a circle, or lines
    /// of text the last one short, that a band of light sweeps or that
    /// fades and comes back; it is hidden from assistive technology. An
    /// axis it fits takes its shape's own length there.
    fn skeleton(
        &mut self,
        node: &UiNode,
        control: &Control,
        el: &mut Element,
        wires: &mut Vec<Wire>,
        at: TextRange,
    ) {
        el.classes.push("vx-skeleton".to_owned());
        el.attr("aria-hidden", "true");
        let (width, height) = extents(node);
        if width == LengthIr::Fit {
            el.attr("data-fit-width", "");
        }
        if height == LengthIr::Fit {
            el.attr("data-fit-height", "");
        }
        let mut int = |this: &mut Self, entry, name, what| {
            this.bind(wires, entry, Prop::Skeleton(name), what, at)
                .map(|f| f.int())
        };
        let shape = int(self, control.value, "shape", "the shape");
        let lines = int(self, control.max, "lines", "the lines");
        let look = int(self, control.fit, "look", "the look");
        if let Some(shape) = shape {
            el.attr("data-shape", skeleton_shape(shape.unwrap_or(0)));
        } else if control.value.is_none() {
            el.attr("data-shape", "rect");
        }
        if let Some(Some(1)) = look {
            el.attr("data-look", "pulse");
        }
        let lines = lines.map(|n| n.unwrap_or(3).max(1));
        if let Some(lines) = lines {
            el.attr("data-lines", &lines.to_string());
        }
        if let (Some(Some(2)), Some(lines)) = (shape, lines.or(control.max.is_none().then_some(3)))
        {
            el.markup = Some("<span class=\"vx-skel-line\"></span>".repeat(lines as usize));
        }
    }

    /// Writes a placeholder as a stack of its skeleton and its content, the
    /// one its `loading` names shown, the skeleton announced as progress.
    fn placeholder(
        &mut self,
        control: &Control,
        el: &mut Element,
        wires: &mut Vec<Wire>,
        at: TextRange,
    ) {
        el.classes.push("vx-placeholder".to_owned());
        wires.push(Wire::Placeholder);
        if self
            .bind(
                wires,
                control.value,
                Prop::Loading("loading"),
                "whether it loads",
                at,
            )
            .is_some_and(|f| f.truth())
        {
            el.attr("data-loading", "true");
            el.attr("aria-busy", "true");
        }
        if let Some(label) = self
            .bind(
                wires,
                control.caption,
                Prop::Loading("label"),
                "the label",
                at,
            )
            .map(|f| f.text())
            .filter(|l| !l.is_empty())
        {
            el.attr("data-label", &label);
        }
    }

    /// Writes a banner as a tinted status strip of its title and message,
    /// its action and its close button, or an empty state as a column of its
    /// glyph, title, message and action.
    fn notice(
        &mut self,
        control: &Control,
        el: &mut Element,
        wires: &mut Vec<Wire>,
        at: TextRange,
    ) {
        let banner = control.kind == ControlKind::Banner;
        let mut text = |this: &mut Self, entry, name, what| {
            this.bind(wires, entry, Prop::Notice(name), what, at)
                .map(|f| f.text())
        };
        let title = text(self, control.caption, "title", "the title");
        let message = text(self, control.empty_text, "message", "the message");
        let action = text(self, control.placeholder, "action", "the action");
        let glyph = if banner {
            None
        } else {
            text(self, control.chord, "glyph", "the glyph")
        };
        let (tone, dismissible) = if banner {
            let tone = self
                .bind(wires, control.value, Prop::Notice("tone"), "the tone", at)
                .and_then(|f| f.int());
            let dismissible = self
                .bind(
                    wires,
                    control.removable,
                    Prop::Notice("dismissible"),
                    "whether it closes",
                    at,
                )
                .is_some_and(|f| f.truth());
            (tone, dismissible)
        } else {
            (None, false)
        };
        if banner {
            el.classes.push("vx-banner".to_owned());
            let tone = notice_tone(tone.unwrap_or(0));
            el.attr("data-tone", tone);
            el.attr("role", "status");
            el.attr(
                "aria-live",
                if matches!(tone, "warning" | "error") {
                    "assertive"
                } else {
                    "polite"
                },
            );
        } else {
            el.classes.push("vx-empty-state".to_owned());
            el.attr("role", "group");
        }
        if control.semantics.label.is_none()
            && let Some(title) = title.as_deref()
        {
            el.attr("aria-label", title);
        }
        let mut markup = String::new();
        let part = |class: &str, text: Option<&str>, out: &mut String| {
            let Some(text) = text.filter(|t| !t.is_empty()) else {
                return;
            };
            out.push_str(&format!("<span class=\"{class}\""));
            if class == "vx-notice-glyph" {
                out.push_str(" aria-hidden=\"true\"");
            }
            out.push('>');
            escape_text(text, out);
            out.push_str("</span>");
        };
        if banner {
            markup.push_str("<span class=\"vx-notice-text\">");
            part("vx-notice-title", title.as_deref(), &mut markup);
            part("vx-notice-message", message.as_deref(), &mut markup);
            markup.push_str("</span>");
        } else {
            part("vx-notice-glyph", glyph.as_deref(), &mut markup);
            part("vx-notice-title", title.as_deref(), &mut markup);
            part("vx-notice-message", message.as_deref(), &mut markup);
        }
        if let Some(action) = action.as_deref().filter(|a| !a.is_empty()) {
            markup.push_str("<button type=\"button\" class=\"vx-notice-action\">");
            escape_text(action, &mut markup);
            markup.push_str("</button>");
        }
        if dismissible {
            markup.push_str("<button type=\"button\" class=\"vx-notice-close\" aria-label=\"Dismiss\">×</button>");
        }
        el.markup = Some(markup);
    }

    /// Writes a timeline as an ordered list of its entries, each a dot on a
    /// rail beside its title, time and detail.
    fn timeline(
        &mut self,
        control: &Control,
        el: &mut Element,
        wires: &mut Vec<Wire>,
        at: TextRange,
    ) {
        el.tag = "ol";
        el.classes.push("vx-timeline".to_owned());
        if control.semantics.label.is_none() {
            el.attr("aria-label", "Timeline");
        }
        let Some(Fixed::Value(Value::List(entries))) =
            self.bind(wires, control.options, Prop::Timeline, "the events", at)
        else {
            return;
        };
        let mut markup = String::new();
        for entry in entries.iter() {
            let Value::Agg(entry) = entry else { continue };
            let field = |at: usize| entry.fields.get(at).map(text_of).unwrap_or_default();
            let state = match entry.fields.get(3).and_then(Value::as_int) {
                Some(0) => "done",
                Some(1) => "current",
                _ => "pending",
            };
            markup.push_str(&format!(
                "<li class=\"vx-tl-entry\" data-state=\"{state}\"><span class=\"vx-tl-rail\" aria-hidden=\"true\"><span class=\"vx-tl-dot\"></span><span class=\"vx-tl-line\"></span></span><span class=\"vx-tl-text\">"
            ));
            for (class, text) in [
                ("vx-tl-title", field(0)),
                ("vx-tl-time", field(1)),
                ("vx-tl-detail", field(2)),
            ] {
                if !text.is_empty() {
                    markup.push_str(&format!("<span class=\"{class}\">"));
                    escape_text(&text, &mut markup);
                    markup.push_str("</span>");
                }
            }
            markup.push_str("</span></li>");
        }
        el.markup = Some(markup);
    }

    /// Writes an icon as an inline SVG of its glyph, stroked or filled in
    /// its tint, else the colour round it.
    fn icon(
        &mut self,
        control: &Control,
        el: &mut Element,
        decls: &mut Vec<(&'static str, String)>,
        wires: &mut Vec<Wire>,
        at: TextRange,
    ) {
        el.tag = "svg";
        el.classes.push("vx-icon".to_owned());
        el.attr("viewBox", "0 0 16 16");
        el.attr("role", "img");
        if let Some(tint) = control.tint {
            match self.fixed(tint, "the tint", at) {
                Fixed::Changes => wires.push(Wire::Prop {
                    entry: tint,
                    prop: Prop::Var {
                        name: "--vx-icon-ink".to_owned(),
                        token: VarToken::Color,
                    },
                }),
                Fixed::Value(v) if v.as_int().is_some() => {
                    decls.push(("--vx-icon-ink", Fixed::Value(v).color()));
                }
                _ => {}
            }
        }
        let glyph = self
            .bind(wires, control.value, Prop::Icon, "the glyph", at)
            .and_then(|f| f.int())
            .and_then(Glyph::at);
        if let Some(glyph) = glyph {
            el.markup = Some(icon_path(glyph));
        }
    }

    /// Writes a wheel picker as a slider holding a column of its options
    /// that scrolls and snaps under a band.
    fn wheel(&mut self, control: &Control, el: &mut Element, wires: &mut Vec<Wire>, at: TextRange) {
        el.classes.push("vx-wheel".to_owned());
        wires.push(Wire::WheelPicker);
        let options: Vec<String> = match self.bind(
            wires,
            control.options,
            Prop::Wheel("options"),
            "the options",
            at,
        ) {
            Some(Fixed::Value(Value::List(items))) => items.iter().map(text_of).collect(),
            _ => Vec::new(),
        };
        let chosen = self
            .bind(
                wires,
                control.value,
                Prop::Wheel("selected"),
                "the chosen option",
                at,
            )
            .and_then(|f| f.int())
            .and_then(|i| usize::try_from(i).ok())
            .unwrap_or(0)
            .min(options.len().saturating_sub(1));
        if control.semantics.label.is_none()
            && let Some(label) = self
                .bind(
                    wires,
                    control.caption,
                    Prop::Wheel("label"),
                    "the label",
                    at,
                )
                .map(|f| f.text())
                .filter(|l| !l.is_empty())
        {
            el.attr("aria-label", &label);
        }
        el.attr("role", "slider");
        el.attr("tabindex", "0");
        el.attr("aria-valuemin", "0");
        el.attr(
            "aria-valuemax",
            &options.len().saturating_sub(1).to_string(),
        );
        el.attr("aria-valuenow", &chosen.to_string());
        if let Some(text) = options.get(chosen) {
            el.attr("aria-valuetext", text);
        }
        el.attr("data-at", &chosen.to_string());
        let mut markup = String::from("<div class=\"vx-wheel-list\">");
        for option in &options {
            markup.push_str("<div class=\"vx-wheel-option\">");
            escape_text(option, &mut markup);
            markup.push_str("</div>");
        }
        markup.push_str("</div>");
        el.markup = Some(markup);
    }

    /// Writes a menu, a context menu or a menu bar as its kind in
    /// `data-menu`, a menu's placement in `data-placement`, for the script
    /// that opens its panels.
    fn menu(&mut self, control: &Control, el: &mut Element, wires: &mut Vec<Wire>, at: TextRange) {
        wires.push(Wire::Menu);
        let how = match control.kind {
            ControlKind::Menu => "anchored",
            ControlKind::ContextMenu => "context",
            _ => "bar",
        };
        el.attr("data-menu", how);
        el.classes.push(
            if control.kind == ControlKind::MenuBar {
                "vx-menubar"
            } else {
                "vx-menu"
            }
            .to_owned(),
        );
        if let Some(at) = self
            .bind(
                wires,
                control.axis,
                Prop::Menu("placement"),
                "where it opens",
                at,
            )
            .and_then(|f| f.int())
        {
            el.attr("data-placement", &at.to_string());
        }
    }

    /// Writes a menu item or a menu bar's title: its mark, its label without
    /// its access key's mark (the key in `data-access`) and its shortcut's
    /// chord in `data-chord`, which the script names as the platform does;
    /// an item with a mark is a `menuitemcheckbox`, a radio one a
    /// `menuitemradio`, and one with items of its own says it opens a menu.
    fn menu_item(
        &mut self,
        node: &UiNode,
        control: &Control,
        el: &mut Element,
        wires: &mut Vec<Wire>,
        at: TextRange,
    ) {
        let title = control.kind == ControlKind::MenuTitle;
        el.classes.push(
            if title {
                "vx-menu-title"
            } else {
                "vx-menu-item"
            }
            .to_owned(),
        );
        el.attr("tabindex", "-1");
        let label = self
            .bind(wires, control.caption, Prop::Menu("text"), "the label", at)
            .map(|f| f.text())
            .unwrap_or_default();
        let (label, access) = access_key(&label);
        if let Some(key) = access {
            el.attr("data-access", &key.to_string());
        }
        let mut markup = String::new();
        let mut role = "menuitem";
        if !title {
            if control.value.is_some() {
                let radio = control.wrap.is_some_and(|entry| {
                    matches!(self.fixed(entry, "whether it is a radio item", at), Fixed::Value(v) if v.as_int().is_some_and(|v| v != 0))
                });
                role = if radio {
                    "menuitemradio"
                } else {
                    "menuitemcheckbox"
                };
                let on = self
                    .bind(
                        wires,
                        control.value,
                        Prop::Menu("checked"),
                        "whether it is checked",
                        at,
                    )
                    .is_some_and(|f| f.truth());
                el.attr("aria-checked", if on { "true" } else { "false" });
            }
            markup.push_str("<span class=\"vx-menu-mark\"></span>");
        }
        markup.push_str("<span class=\"vx-menu-label\">");
        escape_text(&label, &mut markup);
        markup.push_str("</span>");
        match control
            .chord
            .map(|entry| self.fixed(entry, "the shortcut", at))
        {
            Some(Fixed::Value(chord)) if !title => match chord_text(&chord) {
                Some(chord) => {
                    markup.push_str("<span class=\"vx-menu-key\" data-chord=\"");
                    escape_attr(&chord, &mut markup);
                    markup.push_str("\"></span>");
                }
                None => self.need(
                    Need::Unsupported,
                    at,
                    "a page cannot name this shortcut's key",
                    Vec::new(),
                ),
            },
            Some(Fixed::Value(_)) | None => {}
            Some(_) => self.need(
                Need::Unsupported,
                at,
                "a menu item's shortcut changes while the page is open",
                vec!["give `shortcut` a value that reads no state".to_owned()],
            ),
        }
        el.markup = Some(markup);
        el.attr("role", role);
        let opens = node.children.iter().any(
            |item| matches!(item, UiItem::Node(child) if child.control == ControlKind::MenuPanel),
        );
        if opens {
            el.attr("aria-haspopup", "menu");
            el.attr("aria-expanded", "false");
        }
    }

    /// Writes a tooltip as its text in `data-tip`, which the page's style
    /// shows in a bubble while the pointer rests on it or the focus is
    /// within, on the side `data-side` names (0 below, 1 above, 2 before,
    /// 3 after), after its delay (`--vx-tip-delay`).
    fn tooltip(
        &mut self,
        control: &Control,
        el: &mut Element,
        wires: &mut Vec<Wire>,
        at: TextRange,
    ) {
        if let Some(fixed) = self.bind(wires, control.value, Prop::Data("data-tip"), "the text", at)
        {
            el.attr("data-tip", &fixed.text());
        }
        if let Some(entry) = control.axis
            && let Fixed::Value(v) = self.fixed(entry, "where it sits", at)
            && let Some(side) = v.as_int().map(|at| at / 3).filter(|&side| side != 0)
        {
            el.attr("data-side", &side.to_string());
        }
        if let Some(entry) = control.debounce
            && let Fixed::Value(v) = self.fixed(entry, "how long it waits", at)
            && let Some(secs) = v.as_float()
        {
            el.style(&format!("--vx-tip-delay: {}ms", (secs * 1000.0).round()));
        }
    }

    /// Writes a level meter's or a needle meter's reading as a progress
    /// indicator's, its range `0..=1`, a needle meter's `0..=100`, unless it
    /// says otherwise; with no value it reads its minimum. An upright level
    /// meter carries `vx-upright`.
    fn meter(
        &mut self,
        control: &Control,
        el: &mut Element,
        decls: &mut Vec<(&'static str, String)>,
        wires: &mut Vec<Wire>,
        at: TextRange,
    ) {
        let max = match control.kind {
            ControlKind::Needle => 100.0,
            _ => 1.0,
        };
        self.progress(control, el, decls, wires, at, Range { max, rests: true });
        if control.kind == ControlKind::Meter
            && let Some(axis) = control.axis
            && let Fixed::Value(v) = self.fixed(axis, "the meter's axis", at)
            && v.as_int() == Some(1)
        {
            el.classes.push("vx-upright".to_owned());
        }
    }

    /// Writes a QR code's text as its `data-text` — the page draws no symbol
    /// — and names it an `img` by its label, "QR code" without one.
    fn qr_code(
        &mut self,
        control: &Control,
        el: &mut Element,
        wires: &mut Vec<Wire>,
        at: TextRange,
    ) {
        if let Some(fixed) = self.bind(
            wires,
            control.value,
            Prop::Data("data-text"),
            "the text",
            at,
        ) {
            el.attr("data-text", &fixed.text());
        }
        if control.semantics.label.is_none() {
            el.attr("role", "img");
            let label = match control.caption {
                Some(_) => self
                    .bind(
                        wires,
                        control.caption,
                        Prop::Label { alt: false },
                        "the label",
                        at,
                    )
                    .map(|fixed| fixed.text()),
                None => None,
            };
            let label = label.filter(|l| !l.is_empty());
            el.attr("aria-label", label.as_deref().unwrap_or("QR code"));
        }
    }

    /// Writes a progress indicator's value and bounds as `aria-value*`, the
    /// fraction its fill shows as `--vx-at`, its tint as its `color` and its
    /// label as its `aria-label`, its range `range` unless it says
    /// otherwise. With no value it reads its minimum when `range` rests;
    /// else it has no `aria-valuenow`, which its rule shows running.
    fn progress(
        &mut self,
        control: &Control,
        el: &mut Element,
        decls: &mut Vec<(&'static str, String)>,
        wires: &mut Vec<Wire>,
        at: TextRange,
        range: Range,
    ) {
        let mut fixed = [Some(0.0), Some(range.max), None];
        let mut changes = false;
        for (i, (entry, name, attr, what)) in [
            (
                control.min,
                "min",
                "aria-valuemin",
                "the progress's minimum",
            ),
            (
                control.max,
                "max",
                "aria-valuemax",
                "the progress's maximum",
            ),
            (
                control.value,
                "value",
                "aria-valuenow",
                "the progress's value",
            ),
        ]
        .into_iter()
        .enumerate()
        {
            if entry.is_none() {
                continue;
            }
            match self.bind(wires, entry, Prop::Progress(name), what, at) {
                Some(f) => {
                    fixed[i] = f.float();
                    if let Some(v) = fixed[i] {
                        el.attr(attr, &css::number(v));
                    }
                }
                None => changes = true,
            }
        }
        if range.rests && control.value.is_none() {
            fixed[2] = fixed[0];
            if let Some(min) = fixed[0] {
                el.attr("aria-valuenow", &css::number(min));
            }
        }
        // The script keeps the fraction of any that change.
        if let ([Some(min), Some(max), Some(value)], false) = (fixed, changes) {
            let span = max - min;
            let at = if span > 0.0 {
                ((value - min) / span).clamp(0.0, 1.0)
            } else {
                0.0
            };
            decls.push(("--vx-at", css::number(at)));
        }
        // No tint keeps the theme's accent.
        if let Some(Fixed::Value(tint)) =
            self.bind(wires, control.tint, Prop::Progress("tint"), "the tint", at)
            && tint.as_int().is_some()
        {
            decls.push(("color", Fixed::Value(tint).color()));
        }
        if control.semantics.label.is_none()
            && let Some(fixed) = self.bind(
                wires,
                control.caption,
                Prop::Label { alt: false },
                "the label",
                at,
            )
        {
            el.attr("aria-label", &fixed.text());
        }
    }

    /// Writes a stepper's halves, its number and bounds as `aria-value*`, its
    /// step and whether it wraps as `data-` attributes the script steps by,
    /// its tint as its `color` and its label as its `aria-label`; a half
    /// that cannot step is spent.
    fn stepper(
        &mut self,
        control: &Control,
        el: &mut Element,
        decls: &mut Vec<(&'static str, String)>,
        wires: &mut Vec<Wire>,
        at: TextRange,
    ) {
        el.attr("tabindex", "0");
        let mut fixed = [None, None, Some(0.0)];
        let mut changes = false;
        for (i, (entry, name, attr, what)) in [
            (control.min, "min", "aria-valuemin", "the stepper's minimum"),
            (control.max, "max", "aria-valuemax", "the stepper's maximum"),
            (
                control.value,
                "value",
                "aria-valuenow",
                "the stepper's number",
            ),
        ]
        .into_iter()
        .enumerate()
        {
            if entry.is_none() {
                continue;
            }
            match self.bind(wires, entry, Prop::Stepper(name), what, at) {
                Some(f) => {
                    fixed[i] = f.float();
                    if let Some(v) = fixed[i] {
                        el.attr(attr, &css::number(v));
                    }
                }
                None => changes = true,
            }
        }
        if control.value.is_none() {
            el.attr("aria-valuenow", "0");
        }
        if let Some(fixed) = self.bind(
            wires,
            control.step,
            Prop::Stepper("step"),
            "the stepper's step",
            at,
        ) && let Some(step) = fixed.float()
        {
            el.attr("data-step", &css::number(step));
        }
        let wrap = match self.bind(
            wires,
            control.wrap,
            Prop::Stepper("wrap"),
            "whether the stepper wraps",
            at,
        ) {
            Some(fixed) => Some(fixed.truth()),
            None if control.wrap.is_some() => None,
            None => Some(false),
        };
        if wrap == Some(true) {
            el.attr("data-wrap", "true");
        }
        // The script dims the halves of one whose number or bounds change.
        let [min, max, value] = fixed;
        let spent = match (changes, wrap, value) {
            (false, Some(wrap), Some(v)) if !(wrap && min.is_some() && max.is_some()) => {
                [min.is_some_and(|lo| v <= lo), max.is_some_and(|hi| v >= hi)]
            }
            _ => [false, false],
        };
        let half = |by: i8, glyph: &str, spent: bool| {
            let class = if spent { "vx-step vx-spent" } else { "vx-step" };
            format!(
                "<button type=\"button\" tabindex=\"-1\" aria-hidden=\"true\" class=\"{class}\" data-by=\"{by}\">{glyph}</button>"
            )
        };
        el.markup = Some(half(-1, "\u{2212}", spent[0]) + &half(1, "+", spent[1]));
        if let Some(Fixed::Value(tint)) =
            self.bind(wires, control.tint, Prop::Stepper("tint"), "the tint", at)
            && tint.as_int().is_some()
        {
            decls.push(("color", Fixed::Value(tint).color()));
        }
        if control.semantics.label.is_none()
            && let Some(fixed) = self.bind(
                wires,
                control.caption,
                Prop::Label { alt: false },
                "the label",
                at,
            )
        {
            el.attr("aria-label", &fixed.text());
        }
    }

    /// Writes a badge's count as its text, `max` and a plus past its `max`,
    /// and with no count makes it a dot (`vx-dot`); a count or most that
    /// changes rides in `data-count`/`data-max` for the script to show
    /// again. Its tint is its background, its label its `aria-label`.
    fn badge(
        &mut self,
        key: u32,
        control: &Control,
        el: &mut Element,
        decls: &mut Vec<(&'static str, String)>,
        wires: &mut Vec<Wire>,
        at: TextRange,
    ) {
        let max = match control.max {
            Some(_) => self
                .bind(
                    wires,
                    control.max,
                    Prop::Badge("max"),
                    "the badge's most",
                    at,
                )
                .map(|fixed| fixed.int()),
            None => Some(Some(99)),
        };
        let count = match control.value {
            Some(_) => self
                .bind(
                    wires,
                    control.value,
                    Prop::Badge("count"),
                    "the badge's count",
                    at,
                )
                .map(|fixed| fixed.int()),
            None => Some(None),
        };
        if let Some(max) = max {
            el.attr("data-max", &max.unwrap_or(99).to_string());
        }
        if let Some(count) = count {
            el.attr(
                "data-count",
                &count.map_or_else(String::new, |c| c.to_string()),
            );
        }
        match (count, max) {
            (Some(Some(count)), Some(max)) => {
                el.text = Some(viso_schema::plate::badge_count(count, max.unwrap_or(99)));
            }
            (Some(None), _) => el.classes.push("vx-dot".to_owned()),
            _ => {}
        }
        self.plate_fill(key, control, decls, wires, at);
        if control.semantics.label.is_none()
            && let Some(fixed) = self.bind(
                wires,
                control.caption,
                Prop::Label { alt: false },
                "the label",
                at,
            )
        {
            el.attr("aria-label", &fixed.text());
        }
    }

    /// Writes an avatar's name's initials as its text, the color the name
    /// picks as its background unless its tint says, and the name as its
    /// `aria-label`; or its image as its background picture. A name or
    /// image that changes the script shows again.
    fn avatar(
        &mut self,
        key: u32,
        control: &Control,
        el: &mut Element,
        decls: &mut Vec<(&'static str, String)>,
        wires: &mut Vec<Wire>,
        at: TextRange,
    ) {
        let tinted = control.tint.is_some();
        if tinted {
            el.attr("data-tinted", "");
        }
        let image = match control.value {
            Some(_) => self
                .bind(
                    wires,
                    control.value,
                    Prop::Avatar("image"),
                    "the picture",
                    at,
                )
                .map(|fixed| fixed.resource()),
            None => Some(None),
        };
        let name = match control.caption {
            Some(_) => self
                .bind(wires, control.caption, Prop::Avatar("name"), "the name", at)
                .map(|fixed| fixed.text()),
            None => Some(String::new()),
        };
        if let Some(Some(id)) = image {
            let url = self.asset(id);
            el.attr("data-image", &url);
            decls.push(("background-image", format!("url(\"{url}\")")));
        }
        if let Some(name) = &name {
            el.attr("data-name", name);
            if image == Some(None) {
                el.text = Some(viso_schema::plate::initials(name));
            }
            if !tinted {
                let rgb = viso_schema::plate::avatar_rgb(name);
                decls.push(("background-color", css::color(i64::from((rgb << 8) | 0xff))));
            }
            if control.semantics.label.is_none() && !name.is_empty() {
                el.attr("role", "img");
                el.attr("aria-label", name);
            }
        }
        self.plate_fill(key, control, decls, wires, at);
    }

    /// Writes a badge's or avatar's tint as its background.
    fn plate_fill(
        &mut self,
        key: u32,
        control: &Control,
        decls: &mut Vec<(&'static str, String)>,
        wires: &mut Vec<Wire>,
        at: TextRange,
    ) {
        let Some(tint) = control.tint else {
            return;
        };
        let var = format!("--v{key}-tint");
        match self.fixed(tint, "the tint", at) {
            Fixed::Changes => {
                wires.push(Wire::Prop {
                    entry: tint,
                    prop: Prop::Var {
                        name: var.clone(),
                        token: VarToken::Color,
                    },
                });
                decls.push(("background-color", format!("var({var})")));
            }
            Fixed::Value(Value::Nil) => {}
            fixed => decls.push(("background-color", fixed.color())),
        }
    }

    /// Writes a number field's number, its bounds, its step and the places
    /// it shows: the keyboard and pattern of what it holds, its bounds as
    /// `aria-valuemin`/`aria-valuemax`, and its step and places as
    /// `data-step`/`data-places` for the page's script to step and settle by.
    fn number(
        &mut self,
        control: &Control,
        el: &mut Element,
        wires: &mut Vec<Wire>,
        at: TextRange,
    ) {
        let constant = |entry: Option<u32>, this: &mut Self| -> Value {
            entry
                .and_then(
                    |entry| match this.fixed(entry, "the number field's format", at) {
                        Fixed::Value(v) => Some(v),
                        _ => None,
                    },
                )
                .unwrap_or(Value::Nil)
        };
        let (min, max, step, precision) = (
            constant(control.min, self),
            constant(control.max, self),
            constant(control.step, self),
            constant(control.precision, self),
        );
        let format = number_format(&min, &max, &step, &precision);
        // The `InputKind` tags of digits, integer and decimal.
        let kind = match (format.whole(), format.signed()) {
            (true, false) => 1,
            (true, true) => 2,
            (false, _) => 3,
        };
        if let Some((mode, pattern)) = input_kind(kind) {
            el.attr("inputmode", mode);
            if let Some(pattern) = pattern {
                el.attr("pattern", pattern);
            }
        }
        if format.min.is_finite() {
            el.attr("aria-valuemin", &format.show(format.min));
        }
        if format.max.is_finite() {
            el.attr("aria-valuemax", &format.show(format.max));
        }
        el.attr("data-step", &format!("{}", format.step));
        el.attr("data-places", &format.precision.to_string());
        // A field given no number shows the one nearest zero in its range.
        let fixed = match control.value {
            Some(_) => self
                .bind(wires, control.value, Prop::Number, "the number", at)
                .map(|fixed| fixed.float()),
            None => Some(None),
        };
        if let Some(number) = fixed {
            let shown = format.show(format.settle(number.unwrap_or(format.origin())));
            el.attr("value", &shown);
            el.attr("aria-valuenow", &shown);
        }
    }

    /// Writes what `control`'s entries show; returns the child a selection
    /// selects when it never changes.
    #[allow(clippy::too_many_arguments)]
    fn control(
        &mut self,
        node: &UiNode,
        key: u32,
        control: &Control,
        own: &str,
        el: &mut Element,
        decls: &mut Vec<(&'static str, String)>,
        wires: &mut Vec<Wire>,
    ) -> Option<i64> {
        let at = self.own(node.instance, node.origin);
        let mut selected = None;
        let shown = match (el.tag, el.base) {
            ("img", _) => Showing::Src,
            (_, "vx-pattern") => Showing::Pattern,
            _ => Showing::Mask,
        };
        if let Some(format) = document_format(node) {
            self.document(control, format, el, decls, wires, at);
        }
        if standard_rust(node) {
            match node.type_name.as_str() {
                "FileTree" => self.file_tree(control, el, wires, at),
                "CommandPalette" => self.command_palette(control, el, wires, at),
                "DataGrid" => self.data_grid(control, el, wires, at),
                _ => {
                    if let Some(kit) = kit_of(node) {
                        self.kit(kit, control, el, wires, at);
                    }
                }
            }
        }
        match control.kind {
            ControlKind::Label | ControlKind::Button => {
                match self.bind(
                    wires,
                    control.text.spans,
                    Prop::Spans,
                    "the text's pieces",
                    at,
                ) {
                    Some(Fixed::Value(pieces)) if spans_markup(&pieces).is_some() => {
                        el.markup = spans_markup(&pieces);
                    }
                    // Pieces the script keeps current replace the text.
                    None if control.text.spans.is_some() => {}
                    _ => match self.bind(wires, control.value, Prop::Text, "the text", at) {
                        Some(fixed) => el.text = Some(fixed.text()),
                        None => el.text = control.value.and_then(|e| self.first_text(e)),
                    },
                }
                if let Some(fixed) =
                    self.bind(wires, control.url, Prop::Href, "where the link leads", at)
                {
                    el.attr("href", &fixed.text());
                }
                if let Some(Fixed::Value(on)) = self.bind(
                    wires,
                    control.text.selectable,
                    Prop::Selectable,
                    "whether the text is selectable",
                    at,
                ) && on.as_int().is_some_and(|v| v != 0)
                {
                    el.classes.push("vx-selectable".to_owned());
                }
            }
            ControlKind::TextInput => {
                if let Some(fixed) =
                    self.bind(wires, control.value, Prop::InputValue, "the text", at)
                {
                    if el.tag == "textarea" {
                        el.text = Some(fixed.text());
                    } else {
                        el.attr("value", &fixed.text());
                    }
                }
                if let Some(entry) = control.echo.filter(|_| !self.static_only) {
                    wires.push(Wire::Echo { entry });
                }
                if let Some(fixed) = self.bind(
                    wires,
                    control.placeholder,
                    Prop::Placeholder,
                    "the placeholder",
                    at,
                ) {
                    el.attr("placeholder", &fixed.text());
                }
                if let Some(fixed) =
                    self.bind(wires, control.secure, Prop::Secure, "the masking", at)
                    && fixed.truth()
                {
                    el.attr("type", "password");
                }
                if let Some(fixed) = self.bind(
                    wires,
                    control.input_kind,
                    Prop::InputKind,
                    "what it holds",
                    at,
                ) && let Some((mode, pattern)) = input_kind(fixed.int().unwrap_or(0))
                {
                    el.attr("inputmode", mode);
                    if let Some(pattern) = pattern {
                        el.attr("pattern", pattern);
                    }
                }
                // A password field naming no hint is one to the browser already.
                if let Some(fixed) =
                    self.bind(wires, control.autofill, Prop::Autofill, "its autofill", at)
                    && let Some(token) = fixed.int().and_then(autofill_token)
                {
                    el.attr("autocomplete", token);
                }
                if let Some(fixed) =
                    self.bind(wires, control.max_length, Prop::MaxLength, "its length", at)
                    && let Some(max) = fixed.int()
                {
                    el.attr("maxlength", &max.to_string());
                }
                if let Some(fixed) =
                    self.bind(wires, control.invalid, Prop::Invalid, "its validity", at)
                    && fixed.truth()
                {
                    el.attr("aria-invalid", "true");
                }
            }
            ControlKind::Check | ControlKind::Switch => {
                if let Some(fixed) = self.bind(
                    wires,
                    control.value,
                    Prop::Checked,
                    "whether it is checked",
                    at,
                ) && fixed.truth()
                {
                    el.attr("checked", "");
                }
                // A check input holds no text: its caption names it.
                if control.semantics.label.is_none()
                    && let Some(fixed) = self.bind(
                        wires,
                        control.caption,
                        Prop::Label { alt: false },
                        "the caption",
                        at,
                    )
                {
                    el.attr("aria-label", &fixed.text());
                }
            }
            // A key shortcut is a hidden element the page offers each key
            // press nothing focused took; its chord and scope are fixed.
            ControlKind::Shortcut => {
                el.attr("hidden", "");
                decls.push(("display", "none".to_owned()));
                let chord = control
                    .chord
                    .map(|entry| self.fixed(entry, "the chord", at));
                match chord {
                    Some(Fixed::Value(chord)) => match chord_text(&chord) {
                        Some(text) => el.attr("data-chord", &text),
                        None => self.need(
                            Need::Unsupported,
                            at,
                            "a page cannot hear this chord's key",
                            Vec::new(),
                        ),
                    },
                    Some(_) => self.need(
                        Need::Unsupported,
                        at,
                        "a key shortcut's chord changes while the page is open",
                        vec!["give `chord` a value that reads no state".to_owned()],
                    ),
                    None => {}
                }
                let scope = control
                    .value
                    .map(|entry| self.fixed(entry, "the scope", at));
                match scope {
                    Some(Fixed::Value(v)) if v.as_int() == Some(1) => {
                        el.attr("data-scope", "window");
                    }
                    Some(Fixed::Value(_)) | None => {}
                    Some(_) => self.need(
                        Need::Unsupported,
                        at,
                        "a key shortcut's scope changes while the page is open",
                        vec!["give `scope` a value that reads no state".to_owned()],
                    ),
                }
            }
            // A page's window is the browser's, with no buttons over the
            // page and no band that drags it: a drag area is a plain box,
            // and the buttons' room takes no width.
            ControlKind::WindowDrag => {}
            ControlKind::WindowButtons => decls.push(("width", "0".to_owned())),
            // A focus scope is a plain box on the page, which keeps no
            // trap of its own.
            ControlKind::Scope => {
                if control.value.is_some() {
                    self.need(
                        Need::Unsupported,
                        at,
                        "a page does not trap the focus in a `FocusScope` yet",
                        Vec::new(),
                    );
                }
            }
            // A chip is a button pressed while selected, its caption its
            // text; a removable one's cross the page draws at its end.
            ControlKind::Chip => {
                if let Some(fixed) =
                    self.bind(wires, control.caption, Prop::Text, "the caption", at)
                {
                    el.text = Some(fixed.text());
                }
                if control.value.is_some() {
                    let pressed = self.bind(
                        wires,
                        control.value,
                        Prop::Pressed,
                        "whether it is selected",
                        at,
                    );
                    let on = pressed.is_some_and(|fixed| fixed.truth());
                    el.attr("aria-pressed", if on { "true" } else { "false" });
                }
                if let Some(fixed) = self.bind(
                    wires,
                    control.removable,
                    Prop::Data("data-removable"),
                    "whether it removes",
                    at,
                ) && fixed.truth()
                {
                    el.attr("data-removable", "true");
                }
            }
            ControlKind::Accordion => {
                el.classes.push("vx-accordion".to_owned());
                wires.push(Wire::Accordion);
                selected = self
                    .bind(wires, control.value, Prop::Sections, "the section open", at)
                    .and_then(|fixed| fixed.int());
            }
            // Its accordion opens and shuts it.
            ControlKind::Section => {}
            ControlKind::Tour => {
                el.classes.push("vx-tour".to_owned());
                wires.push(Wire::Tour);
                if let Some(fixed) =
                    self.bind(wires, control.value, Prop::TourAt, "the step shown", at)
                    && let Some(step) = fixed.int()
                {
                    el.attr("data-step", &step.to_string());
                }
            }
            ControlKind::TourStep => self.tour_step(control, el, wires, at),
            // Its bar moves between its panes and reports for it.
            ControlKind::Splitter => el.classes.push("vx-splitter".to_owned()),
            ControlKind::SplitBar => self.split_bar(control, el, wires, at),
            ControlKind::AdaptiveSplit => self.adaptive_split(control, el, wires, at),
            // The page script arranges the split's panes either side of it.
            ControlKind::PaneDivider => el.classes.push("vx-pane-divider".to_owned()),
            ControlKind::AdaptiveNavigation => {
                el.classes.push("vx-adaptive-nav".to_owned());
                wires.push(Wire::Navigation);
                let selected = self.bind(
                    wires,
                    control.value,
                    Prop::Nav("selected"),
                    "the destination selected",
                    at,
                );
                if let Some(selected) = selected.and_then(|f| f.int()) {
                    el.attr("data-selected", &selected.to_string());
                }
            }
            ControlKind::NavStrip => self.nav_strip(control, el, wires, at),
            ControlKind::Dock => self.dock(control, el, wires, at),
            ControlKind::DockPanel => {
                el.classes.push("vx-dock-panel".to_owned());
                if let Some(title) =
                    self.bind(wires, control.value, Prop::DockTitle, "the title", at)
                {
                    let title = title.text();
                    if !title.is_empty() {
                        el.attr("data-title", &title);
                    }
                }
            }
            ControlKind::Disclosure => {
                if let Some(fixed) = self.bind(
                    wires,
                    control.value,
                    Prop::Open,
                    "whether it is expanded",
                    at,
                ) && fixed.truth()
                {
                    el.attr("open", "");
                }
            }
            ControlKind::Dialog | ControlKind::Toast => {
                let dialog = control.kind == ControlKind::Dialog;
                let shows = self.bind(
                    wires,
                    control.value,
                    Prop::Layer { dialog },
                    "whether it is open",
                    at,
                );
                // A layer its script opens starts closed.
                let open = shows.is_some_and(|fixed| fixed.truth());
                match (dialog, open) {
                    (true, true) => el.attr("open", ""),
                    (false, false) => el.attr("hidden", ""),
                    _ => {}
                }
            }
            // A sheet's script, ahead of what it shows, slides its panel to
            // the detent its `data-detent` picks among its `data-detents`.
            ControlKind::Sheet => {
                wires.push(Wire::Sheet);
                let sheet = node.style.sheet.unwrap_or_default();
                el.attr("data-sheet-edge", &(sheet.edge as u8).to_string());
                let detents: Vec<String> = sheet
                    .detents()
                    .iter()
                    .map(|detent| match *detent {
                        SheetDetent::Full => "full".to_owned(),
                        SheetDetent::Fraction(f) => format!("{}%", f * 100.0),
                        SheetDetent::Fixed(v) => format!("{v}px"),
                    })
                    .collect();
                if !detents.is_empty() {
                    el.attr("data-detents", &detents.join(" "));
                }
                if !sheet.dismissible {
                    el.attr("data-dismissible", "false");
                }
                if let Some(fixed) = self.bind(
                    wires,
                    control.min,
                    Prop::Data("data-detent"),
                    "the detent it rests at",
                    at,
                ) {
                    el.attr("data-detent", &fixed.text());
                }
                if self
                    .bind(
                        wires,
                        control.value,
                        Prop::Layer { dialog: true },
                        "whether it is open",
                        at,
                    )
                    .is_some_and(|fixed| fixed.truth())
                {
                    el.attr("open", "");
                }
            }
            ControlKind::Number => self.number(control, el, wires, at),
            ControlKind::Slider | ControlKind::Knob => {
                let mut fixed = [None; 3];
                for (i, (entry, name, what)) in [
                    (control.min, "min", "the slider's minimum"),
                    (control.max, "max", "the slider's maximum"),
                    (control.step, "step", "the slider's step"),
                    (control.value, "value", "the slider's value"),
                ]
                .into_iter()
                .enumerate()
                {
                    if let Some(f) = self.bind(wires, entry, Prop::Range(name), what, at) {
                        el.attr(name, &f.text());
                        if let (Some(slot), Some(v)) = (fixed.get_mut(i.min(3)), f.float()) {
                            *slot = Some(v);
                        }
                    }
                }
                // The thumb of a knob turns with its value's fraction.
                if control.kind == ControlKind::Knob {
                    el.classes.push("vx-knob".to_owned());
                    let value =
                        control
                            .value
                            .and_then(|v| match self.fixed(v, "the knob's value", at) {
                                Fixed::Value(v) => v.as_float(),
                                _ => None,
                            });
                    let (lo, hi) = (fixed[0].unwrap_or(0.0), fixed[1].unwrap_or(1.0));
                    if let Some(v) = value.or(control.value.is_none().then_some(lo))
                        && hi > lo
                    {
                        let f = ((v - lo) / (hi - lo)).clamp(0.0, 1.0);
                        decls.push(("--vx-at", format!("{f}")));
                    }
                }
                self.slider_look(control, el, decls, wires, at);
            }
            ControlKind::Progress | ControlKind::Ring | ControlKind::Spinner => {
                let range = Range {
                    max: 1.0,
                    rests: false,
                };
                self.progress(control, el, decls, wires, at, range);
            }
            ControlKind::Meter | ControlKind::Needle => self.meter(control, el, decls, wires, at),
            ControlKind::QrCode => self.qr_code(control, el, wires, at),
            ControlKind::Badge => self.badge(key, control, el, decls, wires, at),
            ControlKind::Stepper => self.stepper(control, el, decls, wires, at),
            ControlKind::ColorPicker => self.color_picker(control, el, wires, at),
            ControlKind::Video => self.video(control, el, decls, wires, at),
            ControlKind::Camera => self.camera(control, el, decls, wires, at),
            ControlKind::ComboBox | ControlKind::SearchField => {
                self.listed(key, control, el, wires, at);
            }
            ControlKind::CodeField => self.code_field(control, el, wires, at),
            ControlKind::Popup => self.popup(control, el, wires, at),
            ControlKind::Tooltip => self.tooltip(control, el, wires, at),
            ControlKind::Menu | ControlKind::ContextMenu | ControlKind::MenuBar => {
                self.menu(control, el, wires, at);
            }
            // A menu's panel is a manual popover its menu's script opens.
            ControlKind::MenuPanel => {
                el.classes
                    .extend(["vx-menu-panel".to_owned(), "vx-popover".to_owned()]);
                el.attr("popover", "manual");
                el.attr("tabindex", "-1");
            }
            ControlKind::MenuItem | ControlKind::MenuTitle => {
                self.menu_item(node, control, el, wires, at);
            }
            ControlKind::Separator => el.classes.push("vx-menu-rule".to_owned()),
            ControlKind::SelectField => self.select_field(control, el, wires, at),
            ControlKind::MultiSelect => self.multi_select(control, el, wires, at),
            ControlKind::TagField => self.tag_field(control, el, wires, at),
            ControlKind::Calendar
            | ControlKind::DatePicker
            | ControlKind::TimePicker
            | ControlKind::RangeCalendar
            | ControlKind::DateRangePicker => {
                self.dated(control, el, wires, at);
            }
            ControlKind::WheelPicker => self.wheel(control, el, wires, at),
            ControlKind::RangeSlider => self.range_slider(control, el, decls, wires, at),
            ControlKind::Rating => self.rating(control, el, decls, wires, at),
            ControlKind::Pagination => self.pagination(control, el, wires, at),
            ControlKind::Breadcrumb => self.breadcrumb(control, el, wires, at),
            ControlKind::SplitButton => self.split_button(control, el, wires, at),
            ControlKind::SpeedDial => self.speed_dial(control, el, wires, at),
            ControlKind::RadialMenu => self.radial_menu(control, el, wires, at),
            ControlKind::Toolbar => self.toolbar(control, el, wires, at),
            ControlKind::Skeleton => self.skeleton(node, control, el, wires, at),
            ControlKind::Placeholder => self.placeholder(control, el, wires, at),
            ControlKind::Banner | ControlKind::EmptyState => {
                self.notice(control, el, wires, at);
            }
            ControlKind::Timeline => self.timeline(control, el, wires, at),
            ControlKind::Icon => self.icon(control, el, decls, wires, at),
            ControlKind::Avatar => self.avatar(key, control, el, decls, wires, at),
            ControlKind::Viewer => {
                for (entry, name, what) in [
                    (control.min, "data-min-scale", "the viewer's least scale"),
                    (control.max, "data-max-scale", "the viewer's greatest scale"),
                    (
                        control.pan_margin,
                        "data-pan-margin",
                        "how far the viewer pans past its bounds",
                    ),
                    (
                        control.value,
                        "data-double-tap",
                        "the scale a double tap zooms to",
                    ),
                ] {
                    if let Some(fixed) = self.bind(wires, entry, Prop::Data(name), what, at) {
                        let shown = match &fixed {
                            Fixed::Value(Value::Agg(length)) => length
                                .fields
                                .first()
                                .and_then(Value::as_float)
                                .map_or_else(String::new, css::number),
                            _ => fixed.text(),
                        };
                        el.attr(name, &shown);
                    }
                }
                if control.node.clip.is_none() {
                    el.style("overflow: hidden");
                }
                wires.push(Wire::Viewer);
            }
            ControlKind::SwipeRow => {
                if let Some(fixed) = self.bind(
                    wires,
                    control.value,
                    Prop::Data("data-full-swipe"),
                    "the edges a full swipe runs on",
                    at,
                ) {
                    el.attr("data-full-swipe", &fixed.text());
                }
                if control.node.clip.is_none() {
                    el.style("overflow: hidden");
                }
                wires.push(Wire::SwipeRow);
            }
            // A handle is a button the list's script carries its row by.
            ControlKind::ReorderHandle => {
                el.attr("data-reorder-handle", "");
                el.attr("tabindex", "0");
                if control.node.cursor.is_none() {
                    decls.push(("cursor", "grab".to_owned()));
                }
                decls.push(("touch-action", "none".to_owned()));
            }
            // A preview lies off the page, put away there as the image its
            // parent's drag shows.
            ControlKind::DragPreview => {
                el.attr("data-drag-preview", "");
                el.attr("aria-hidden", "true");
                decls.push(("position", "fixed".to_owned()));
                decls.push(("inset-block-start", "0".to_owned()));
                decls.push(("inset-inline-start", "-100000px".to_owned()));
                decls.push(("pointer-events", "none".to_owned()));
            }
            // A panel lies below its row's content, filling the row.
            ControlKind::SwipeActions => {
                let edge = self
                    .bind(
                        wires,
                        control.value,
                        Prop::Data("data-swipe-edge"),
                        "the edge the actions wait past",
                        at,
                    )
                    .and_then(|fixed| fixed.int())
                    .unwrap_or(1);
                el.attr("data-swipe-edge", &edge.to_string());
                decls.push(("position", "absolute".to_owned()));
                decls.push(("inset", "0".to_owned()));
                decls.push(("z-index", "-1".to_owned()));
            }
            ControlKind::Pages => {
                // Its transition first, so a turn reads the current one.
                if let Some(fixed) = self.bind(
                    wires,
                    control.page_transition,
                    Prop::Turn,
                    "how the pages trade places",
                    at,
                ) {
                    el.attr("data-turn", &fixed.int().unwrap_or(0).to_string());
                }
                selected = match control.value {
                    Some(entry) => self
                        .bind(wires, Some(entry), Prop::Page, "the page", at)
                        .and_then(|fixed| fixed.int()),
                    None => Some(0),
                };
            }
            ControlKind::Select | ControlKind::Segmented => {
                let radio =
                    control.kind == ControlKind::Segmented || node.type_name == "RadioGroup";
                match control.value {
                    Some(entry) => {
                        if let Some(fixed) = self.bind(
                            wires,
                            Some(entry),
                            Prop::Selected { radio },
                            "the selection",
                            at,
                        ) {
                            selected = fixed.int();
                        }
                    }
                    None => selected = Some(0),
                }
                // A tint inks the track, the thumb and the hairlines.
                if let Some(tint) = control
                    .tint
                    .filter(|_| control.kind == ControlKind::Segmented)
                {
                    match self.fixed(tint, "the tint", at) {
                        Fixed::Changes => wires.push(Wire::Prop {
                            entry: tint,
                            prop: Prop::Var {
                                name: "--vx-ink".to_owned(),
                                token: VarToken::Color,
                            },
                        }),
                        Fixed::Value(v) if v.as_int().is_some() => {
                            decls.push(("--vx-ink", Fixed::Value(v).color()));
                        }
                        _ => {}
                    }
                }
            }
            ControlKind::Asset => {
                // An `Image`'s `url` shows in place of its source when set.
                let url = self.bind(wires, control.url, Prop::Media("url"), "the URL", at);
                let by_url = match &url {
                    Some(fixed) => !fixed.text().is_empty(),
                    None => control.url.is_some(),
                };
                if let Some(fixed) = url.filter(|_| by_url) {
                    let url = fixed.text();
                    match shown.image_properties() {
                        [] => el.attr("src", &url),
                        properties => {
                            let quoted = url.replace('\\', "\\\\").replace('"', "\\\"");
                            for property in properties {
                                decls.push((property, format!("url(\"{quoted}\")")));
                            }
                        }
                    }
                } else if !by_url
                    && let Some(fixed) = self.bind(
                        wires,
                        control.value,
                        Prop::Source { shown },
                        "the source",
                        at,
                    )
                {
                    match fixed.resource() {
                        Some(id) => {
                            let url = self.asset(id);
                            el.asset = Some(Shown { id, url, shown });
                        }
                        None if shown == Showing::Src => el.attr("src", ""),
                        None => {}
                    }
                }
                if let Some(fixed) =
                    self.bind(wires, control.fit, Prop::Fit { shown }, "the fit", at)
                {
                    let fit = fit(fixed.int().unwrap_or(0));
                    match shown {
                        Showing::Mask => {
                            decls.push(("mask-size", mask_size(fit).into()));
                            decls.push(("-webkit-mask-size", mask_size(fit).into()));
                            if fit == "tile" {
                                decls.push(("mask-repeat", "repeat".into()));
                                decls.push(("-webkit-mask-repeat", "repeat".into()));
                                decls.push(("mask-position", "0 0".into()));
                                decls.push(("-webkit-mask-position", "0 0".into()));
                            }
                        }
                        // A pattern is a tile, which its rule draws.
                        Showing::Pattern => {}
                        Showing::Src if fit != "contain" => {
                            decls.push(("object-fit", object_fit(fit).into()));
                        }
                        Showing::Src => {}
                    }
                }
                if let Some(tint) = control.tint {
                    let var = format!("--v{key}-tint");
                    match self.fixed(tint, "the tint", at) {
                        Fixed::Changes => {
                            wires.push(Wire::Prop {
                                entry: tint,
                                prop: Prop::Var {
                                    name: var.clone(),
                                    token: VarToken::Color,
                                },
                            });
                            decls.push(("background-color", format!("var({var})")));
                        }
                        fixed => decls.push(("background-color", fixed.color())),
                    }
                }
                if el.tag == "img" && control.semantics.label.is_none() {
                    el.attr("alt", "");
                }
            }
            ControlKind::Plain
            | ControlKind::Glass
            | ControlKind::Shader
            | ControlKind::Router
            | ControlKind::Rust => {}
        }

        if let Some(fixed) = self.bind(
            wires,
            control.text.color,
            Prop::TextColor,
            "the text color",
            at,
        ) {
            decls.push(("color", fixed.color()));
        }
        if let Some(fixed) = self.bind(
            wires,
            control.text.soft_wrap,
            Prop::SoftWrap,
            "the wrapping",
            at,
        ) && fixed.truth()
        {
            decls.push(("white-space", "pre-wrap".into()));
        }
        if let Some(fixed) = self.bind(
            wires,
            control.text.font_weight,
            Prop::FontWeight,
            "the weight",
            at,
        ) && let Some(weight) = fixed.int().and_then(css_weight)
        {
            decls.push(("font-weight", weight.to_string()));
        }
        if let Some(fixed) = self.bind(
            wires,
            control.text.font_style,
            Prop::FontStyle,
            "the slant",
            at,
        ) && fixed.int() == Some(1)
        {
            decls.push(("font-style", "italic".into()));
        }
        if let Some(fixed) = self.bind(
            wires,
            control.node.visible,
            Prop::Visible,
            "whether it shows",
            at,
        ) && !fixed.truth()
        {
            el.style("display: none");
        }
        if let Some(fixed) = self.bind(
            wires,
            control.node.focusable,
            Prop::Focusable,
            "whether it takes focus",
            at,
        ) {
            el.attr("tabindex", if fixed.truth() { "0" } else { "-1" });
        }
        if let Some(fixed) = self.bind(
            wires,
            control.node.enabled,
            Prop::Enabled,
            "whether it takes input",
            at,
        ) && !fixed.truth()
        {
            el.attr("data-viso-off", "");
            el.attr("aria-disabled", "true");
            if matches!(el.tag, "button" | "input") {
                el.attr("disabled", "");
            }
            if el.attrs.iter().any(|(name, _)| *name == "tabindex") {
                el.attr("tabindex", "-1");
            }
        }
        if let Some(fixed) = self.bind(
            wires,
            control.node.autofocus,
            Prop::Autofocus,
            "whether it takes the focus",
            at,
        ) && fixed.truth()
        {
            el.attr("autofocus", "");
        }
        if let Some(fixed) = self.bind(
            wires,
            control.node.clip,
            Prop::Clip,
            "whether it clips its children",
            at,
        ) && fixed.truth()
        {
            el.style("overflow: hidden");
        }
        if let Some(fixed) = self.bind(
            wires,
            control.node.sticky,
            Prop::Sticky,
            "whether it sticks",
            at,
        ) && fixed.truth()
        {
            el.style(STICKY);
        }
        if let Some(fixed) = self.bind(wires, control.node.hero, Prop::Hero, "its hero tag", at)
            && matches!(fixed, Fixed::Value(Value::Str(_)))
        {
            el.attr("data-hero", &fixed.text());
        }
        if let Some(fixed) = self.bind(
            wires,
            control.node.focus_ring,
            Prop::FocusRing,
            "whether it wears the focus ring",
            at,
        ) && !fixed.truth()
        {
            el.style("outline: none");
        }
        if let Some(fixed) = self.bind(
            wires,
            control.node.access_key,
            Prop::AccessKey,
            "its access key",
            at,
        ) {
            el.attr("accesskey", &fixed.text());
        }
        if let Some(fixed) = self.bind(
            wires,
            control.node.drag_axis,
            Prop::DragAxis,
            "the axis it drags along",
            at,
        ) && let Some(axis) = fixed.int()
        {
            el.attr("data-drag-axis", if axis == 0 { "row" } else { "column" });
        }
        let carries = [
            control.node.drag,
            control.node.drag_kind,
            control.node.drop_accepts,
            control.node.drop_operation,
        ];
        if carries.iter().any(Option::is_some) {
            wires.push(Wire::DragDrop);
        }
        for (entry, name, what) in [
            (control.node.drag, "data-drag", "the text it carries"),
            (
                control.node.drag_kind,
                "data-drag-kind",
                "the kind it carries",
            ),
            (
                control.node.drop_accepts,
                "data-drop-accepts",
                "the kinds it takes",
            ),
            (
                control.node.drop_operation,
                "data-drop-operation",
                "what a drop on it does",
            ),
        ] {
            match self.bind(wires, entry, Prop::Data(name), what, at) {
                Some(Fixed::Value(Value::Nil)) | None => {}
                Some(Fixed::Value(Value::List(kinds))) => {
                    let kinds: Vec<String> = kinds.iter().map(text_of).collect();
                    el.attr(name, &kinds.join("\n"));
                }
                Some(fixed) => {
                    el.attr(name, &fixed.text());
                    if name == "data-drag" {
                        el.attr("draggable", "true");
                    }
                }
            }
        }
        if let Some(fixed) = self.bind(
            wires,
            control.node.cursor,
            Prop::Cursor,
            "the pointer shape",
            at,
        ) && let Some(cursor) = fixed.int().and_then(css_cursor)
        {
            el.style(&format!("cursor: {cursor}"));
        }
        let alt = el.tag == "img";
        if let Some(fixed) = self.bind(
            wires,
            control.semantics.label,
            Prop::Label { alt },
            "the label",
            at,
        ) {
            el.attr(if alt { "alt" } else { "aria-label" }, &fixed.text());
        }
        if let Some(fixed) = self.bind(wires, control.semantics.hint, Prop::Hint, "the hint", at) {
            el.attr("aria-description", &fixed.text());
        }
        if let Some(fixed) = self.bind(
            wires,
            control.semantics.value,
            Prop::Spoken,
            "the spoken value",
            at,
        ) {
            el.attr("aria-valuetext", &fixed.text());
        }
        if let Some(fixed) = self.bind(
            wires,
            control.semantics.hidden,
            Prop::Hidden,
            "whether it is hidden",
            at,
        ) && fixed.truth()
        {
            el.attr("aria-hidden", "true");
        }
        if let Some(fixed) = self.bind(
            wires,
            control.semantics.heading_level,
            Prop::HeadingLevel,
            "the heading level",
            at,
        ) {
            el.attr("aria-level", &fixed.text());
        }

        self.look(control, key, at, own, el, decls, wires);
        selected
    }

    /// A look value as CSS: written in place, or a custom property of the
    /// element the script keeps current.
    fn look_value(
        &mut self,
        wires: &mut Vec<Wire>,
        entry: u32,
        var: String,
        token: VarToken,
        at: TextRange,
    ) -> String {
        let what = match token {
            VarToken::Color => "the color",
            VarToken::Background => "the background",
            VarToken::TextShadow => "the text shadow",
            VarToken::TextOutline => "the text outline",
            VarToken::Opacity => "the opacity",
            VarToken::Radius => "the corner radius",
            VarToken::CornerShape => "the corner shape",
            VarToken::Border => "the border",
            VarToken::Shadow => "the shadow",
            VarToken::Backdrop => "the backdrop",
            VarToken::Translate => "the translate",
            VarToken::Scale => "the scale",
            VarToken::Rotation => "the rotation",
            VarToken::Distance => "the perspective",
            VarToken::Origin => "the transform origin",
            VarToken::Transition(_) => "the transition",
        };
        match self.fixed(entry, what, at) {
            Fixed::Changes => {
                wires.push(Wire::Prop {
                    entry,
                    prop: Prop::Var {
                        name: var.clone(),
                        token,
                    },
                });
                format!("var({var})")
            }
            Fixed::Value(v) => match token {
                VarToken::Color => v.as_int().map_or("transparent".to_owned(), css::color),
                VarToken::Opacity => css::number(v.as_float().unwrap_or(1.0).clamp(0.0, 1.0)),
                VarToken::Radius => radius(&v, false),
                VarToken::CornerShape => css::corner_shape(&v),
                VarToken::Border => stroke(&v),
                VarToken::Shadow => cast(&v),
                VarToken::Background => self.background(&v, at),
                VarToken::TextShadow => {
                    if css::inset_text_shadow(&v) {
                        self.need(
                            Need::Unsupported,
                            at,
                            "an inset text shadow has no CSS `text-shadow`: the page leaves it out",
                            Vec::new(),
                        );
                    }
                    css::text_shadow(&v)
                }
                VarToken::TextOutline => css::text_outline(&v),
                VarToken::Backdrop => css::backdrop(&v).0,
                VarToken::Translate => offset(&v),
                VarToken::Scale => css::number(v.as_float().unwrap_or(1.0)),
                VarToken::Rotation => format!("{}deg", css::number(v.as_float().unwrap_or(0.0))),
                VarToken::Distance => match v.as_float().unwrap_or(0.0) {
                    d if d > 0.0 => format!("{}px", css::number(d)),
                    _ => "none".to_owned(),
                },
                VarToken::Origin => origin(&v, false),
                VarToken::Transition(_) => String::new(),
            },
            Fixed::Theme(name) => format!("var({name})"),
        }
    }

    /// The node's corner radius as `border-radius`, its base value and the
    /// values its styles' `when` blocks select, each as a rule of its own
    /// class: and, where one of them rounds its start corners apart from its
    /// end ones, each again for a right-to-left box.
    fn corner_radii(
        &mut self,
        control: &Control,
        (key, own, at): (u32, &str, TextRange),
        el: &mut Element,
        decls: &mut Vec<(&'static str, String)>,
        wires: &mut Vec<Wire>,
    ) {
        let input =
            viso_schema::view::Switched::Input(viso_schema::view::ControlInput::CornerRadius);
        let base = control
            .look
            .corner_radius
            .map(|entry| self.radius_value(wires, entry, format!("--v{key}-border-radius"), at));
        // The first arm that holds wins: the rules are written last first,
        // so an earlier one of equal specificity overrides the later.
        let mut arms = Vec::new();
        for (index, arm) in control.arms.iter().enumerate().rev() {
            if arm.target != input {
                continue;
            }
            let Some(selector) = self.selector(&arm.when, key, at, wires) else {
                continue;
            };
            let var = format!("--v{key}-border-radius-{index}");
            arms.push((selector, self.radius_value(wires, arm.entry, var, at)));
        }
        let mirrored = base
            .iter()
            .chain(arms.iter().map(|(_, v)| v))
            .any(|(l, r)| l != r);
        if let Some((ltr, rtl)) = base {
            if mirrored {
                self.out
                    .sheet
                    .rule(None, format!(".{own}:dir(rtl)"), &[("border-radius", rtl)]);
                el.own_class = true;
            }
            decls.push(("border-radius", ltr));
        }
        for (selector, (ltr, rtl)) in arms {
            self.out
                .sheet
                .rule(None, format!(".{own}{selector}"), &[("border-radius", ltr)]);
            if mirrored {
                self.out.sheet.rule(
                    None,
                    format!(".{own}{selector}:dir(rtl)"),
                    &[("border-radius", rtl)],
                );
            }
            el.own_class = true;
        }
    }

    /// A corner radius entry as `border-radius` left to right and right to
    /// left: a variable and its `-rtl` twin when it changes.
    fn radius_value(
        &mut self,
        wires: &mut Vec<Wire>,
        entry: u32,
        var: String,
        at: TextRange,
    ) -> (String, String) {
        match self.fixed(entry, "the corner radius", at) {
            Fixed::Changes => {
                wires.push(Wire::Prop {
                    entry,
                    prop: Prop::Var {
                        name: var.clone(),
                        token: VarToken::Radius,
                    },
                });
                (format!("var({var})"), format!("var({var}-rtl)"))
            }
            Fixed::Value(v) => (radius(&v, false), radius(&v, true)),
            Fixed::Theme(name) => (format!("var({name})"), format!("var({name})")),
        }
    }

    /// A turn out of the screen's plane as a 3D `transform`: its
    /// `perspective()`, then its turn about the upright after the one about
    /// the horizontal, as the node turns; and a back it hides as
    /// `backface-visibility`, a class showing it while it changes.
    fn tilt(
        &mut self,
        look: &viso_schema::view::Look,
        (key, own, at): (u32, &str, TextRange),
        el: &mut Element,
        decls: &mut Vec<(&'static str, String)>,
        wires: &mut Vec<Wire>,
    ) {
        if look.rotation_x.is_none() && look.rotation_y.is_none() {
            return;
        }
        let mut parts = Vec::new();
        if let Some(entry) = look.perspective {
            let var = format!("--v{key}-perspective");
            let value = self.look_value(wires, entry, var, VarToken::Distance, at);
            parts.push(format!("perspective({value})"));
        }
        for (entry, name, turn) in [
            (look.rotation_y, "rotation_y", "rotateY"),
            (look.rotation_x, "rotation_x", "rotateX"),
        ] {
            if let Some(entry) = entry {
                let var = format!("--v{key}-{name}");
                let value = self.look_value(wires, entry, var, VarToken::Rotation, at);
                parts.push(format!("{turn}({value})"));
            }
        }
        decls.push(("transform", parts.join(" ")));
        let Some(entry) = look.backface_visible else {
            return;
        };
        match self.fixed(entry, "whether it shows its back", at) {
            Fixed::Value(v) if v.as_int() == Some(0) => {
                decls.push(("backface-visibility", "hidden".to_owned()));
            }
            Fixed::Value(_) | Fixed::Theme(_) => {}
            Fixed::Changes => {
                let class = format!("v{key}-back");
                wires.push(Wire::Prop {
                    entry,
                    prop: Prop::Class(class.clone()),
                });
                decls.push(("backface-visibility", "hidden".to_owned()));
                self.out.sheet.rule(
                    None,
                    format!(".{own}.{class}"),
                    &[("backface-visibility", "visible".to_owned())],
                );
                el.own_class = true;
            }
        }
    }

    /// A glass box's backdrop: its blur and saturation as a
    /// `backdrop-filter`, its tint a flat layer over its background colour;
    /// a `BlurView` without one shows the standard glass.
    fn glass(
        &mut self,
        control: &Control,
        key: u32,
        at: TextRange,
        decls: &mut Vec<(&'static str, String)>,
        wires: &mut Vec<Wire>,
    ) {
        let (filter, tint) = match control.look.backdrop {
            Some(entry) => match self.fixed(entry, "the backdrop", at) {
                Fixed::Value(v) => css::backdrop(&v),
                Fixed::Changes | Fixed::Theme(_) => {
                    let var = format!("--v{key}-backdrop");
                    wires.push(Wire::Prop {
                        entry,
                        prop: Prop::Var {
                            name: var.clone(),
                            token: VarToken::Backdrop,
                        },
                    });
                    (format!("var({var})"), format!("var({var}-tint)"))
                }
            },
            None if control.kind == ControlKind::Glass => {
                (css::GLASS.0.to_owned(), css::GLASS.1.to_owned())
            }
            None => return,
        };
        decls.push(("--vx-frost", tint));
        decls.push(("-webkit-backdrop-filter", filter.clone()));
        decls.push(("backdrop-filter", filter));
        // The tint lies over the box's own background layers.
        let frost = "linear-gradient(var(--vx-frost), var(--vx-frost))";
        match decls
            .iter_mut()
            .find(|(property, _)| *property == "background")
        {
            Some((_, background)) => *background = format!("{frost}, {background}"),
            None => decls.push(("background-image", frost.to_owned())),
        }
    }

    /// The node's background, opacity, corner radius, border and shadow, each
    /// its base value and the values its styles' `when` blocks select, as
    /// rules of its own class; and how they move. A border and a shadow are
    /// both a `box-shadow`, so each is a custom property the one
    /// `box-shadow` lists.
    #[allow(clippy::too_many_arguments)]
    fn look(
        &mut self,
        control: &Control,
        key: u32,
        at: TextRange,
        own: &str,
        el: &mut Element,
        decls: &mut Vec<(&'static str, String)>,
        wires: &mut Vec<Wire>,
    ) {
        let look = control.look;
        // Whether a border or a shadow shows: its `box-shadow` then lists
        // both, the one not given as none.
        let boxed = [
            (look.border, viso_schema::view::ControlInput::Border),
            (look.shadow, viso_schema::view::ControlInput::Shadow),
        ]
        .into_iter()
        .any(|(base, input)| {
            let input = viso_schema::view::Switched::Input(input);
            base.is_some() || control.arms.iter().any(|a| a.target == input)
        });
        for (base, input, property, name, token) in [
            (
                look.background,
                viso_schema::view::ControlInput::Background,
                "background",
                "background",
                VarToken::Background,
            ),
            (
                look.text_shadow,
                viso_schema::view::ControlInput::TextShadow,
                "text-shadow",
                "text-shadow",
                VarToken::TextShadow,
            ),
            (
                look.text_outline,
                viso_schema::view::ControlInput::TextOutline,
                "-webkit-text-stroke",
                "text-stroke",
                VarToken::TextOutline,
            ),
            (
                look.opacity,
                viso_schema::view::ControlInput::Opacity,
                "opacity",
                "opacity",
                VarToken::Opacity,
            ),
            (
                look.corner_radius,
                viso_schema::view::ControlInput::CornerRadius,
                "border-radius",
                "border-radius",
                VarToken::Radius,
            ),
            (
                look.corner_shape,
                viso_schema::view::ControlInput::CornerShape,
                "corner-shape",
                "corner-shape",
                VarToken::CornerShape,
            ),
            (
                look.border,
                viso_schema::view::ControlInput::Border,
                "--vx-border",
                "border",
                VarToken::Border,
            ),
            (
                look.shadow,
                viso_schema::view::ControlInput::Shadow,
                "--vx-shadow",
                "shadow",
                VarToken::Shadow,
            ),
            (
                look.translate,
                viso_schema::view::ControlInput::Translate,
                "translate",
                "translate",
                VarToken::Translate,
            ),
            (
                look.scale,
                viso_schema::view::ControlInput::Scale,
                "scale",
                "scale",
                VarToken::Scale,
            ),
            (
                look.rotation,
                viso_schema::view::ControlInput::Rotation,
                "rotate",
                "rotate",
                VarToken::Rotation,
            ),
        ] {
            // A radius may round its start corners apart from its end ones.
            if token == VarToken::Radius {
                self.corner_radii(control, (key, own, at), el, decls, wires);
                continue;
            }
            let input = viso_schema::view::Switched::Input(input);
            let arms: Vec<_> = control.arms.iter().filter(|a| a.target == input).collect();
            // The stroke is drawn under the glyphs, so only its outer half
            // shows.
            if token == VarToken::TextOutline && (base.is_some() || !arms.is_empty()) {
                decls.push(("paint-order", "stroke fill".to_owned()));
            }
            if let Some(entry) = base {
                let var = format!("--v{key}-{name}");
                let value = self.look_value(wires, entry, var, token, at);
                decls.push((property, value));
            } else if boxed && matches!(token, VarToken::Border | VarToken::Shadow) {
                decls.push((property, NO_SHADOW.to_owned()));
            }
            // The first arm that holds wins: the rules are written last first,
            // so an earlier one of equal specificity overrides the later.
            for (index, arm) in arms.iter().enumerate().rev() {
                let Some(selector) = self.selector(&arm.when, key, at, wires) else {
                    continue;
                };
                let var = format!("--v{key}-{name}-{index}");
                let value = self.look_value(wires, arm.entry, var, token, at);
                self.out
                    .sheet
                    .rule(None, format!(".{own}{selector}"), &[(property, value)]);
                el.own_class = true;
            }
        }
        if boxed {
            decls.push((
                "box-shadow",
                "var(--vx-shadow), var(--vx-border)".to_owned(),
            ));
        }
        self.glass(control, key, at, decls, wires);
        // A text's color switches as its look does; the arms of a value with
        // no CSS rule of its own here do not export.
        let switched = |input| viso_schema::view::Switched::Input(input);
        let arms: Vec<_> = control
            .arms
            .iter()
            .enumerate()
            .filter(|(_, a)| a.target == switched(viso_schema::view::ControlInput::TextColor))
            .collect();
        for &(index, arm) in arms.iter().rev() {
            let Some(selector) = self.selector(&arm.when, key, at, wires) else {
                continue;
            };
            let var = format!("--v{key}-color-{index}");
            let value = self.look_value(wires, arm.entry, var, VarToken::Color, at);
            self.out
                .sheet
                .rule(None, format!(".{own}{selector}"), &[("color", value)]);
            el.own_class = true;
        }
        const LOOKS: [viso_schema::view::ControlInput; 12] = [
            viso_schema::view::ControlInput::Background,
            viso_schema::view::ControlInput::TextShadow,
            viso_schema::view::ControlInput::TextOutline,
            viso_schema::view::ControlInput::Opacity,
            viso_schema::view::ControlInput::CornerRadius,
            viso_schema::view::ControlInput::CornerShape,
            viso_schema::view::ControlInput::Border,
            viso_schema::view::ControlInput::Shadow,
            viso_schema::view::ControlInput::Translate,
            viso_schema::view::ControlInput::Scale,
            viso_schema::view::ControlInput::Rotation,
            viso_schema::view::ControlInput::TextColor,
        ];
        if control.arms.iter().any(|a| {
            !matches!(a.target, viso_schema::view::Switched::Input(input) if LOOKS.contains(&input))
        }) {
            self.need(
                Need::Unsupported,
                at,
                "a style's `when` switches a value the export does not switch yet: \
                 `background`, `opacity`, `corner_radius`, `corner_shape`, `border`, `shadow`, \
                 `translate`, \
                 `scale`, `rotation` and a text's `color`, `text_shadow` and `text_outline` do",
                Vec::new(),
            );
        }
        // A start or end origin is the other side of the box right to left.
        if let Some(entry) = look.transform_origin {
            let var = format!("--v{key}-origin");
            let (ltr, rtl) = match self.fixed(entry, "the transform origin", at) {
                Fixed::Changes => {
                    wires.push(Wire::Prop {
                        entry,
                        prop: Prop::Var {
                            name: var.clone(),
                            token: VarToken::Origin,
                        },
                    });
                    (format!("var({var})"), format!("var({var}-rtl)"))
                }
                Fixed::Value(v) => (origin(&v, false), origin(&v, true)),
                Fixed::Theme(name) => (format!("var({name})"), format!("var({name})")),
            };
            if rtl != ltr {
                el.own_class = true;
                self.out.sheet.rule(
                    None,
                    format!(".{own}:dir(rtl)"),
                    &[("transform-origin", rtl)],
                );
            }
            decls.push(("transform-origin", ltr));
        }
        self.tilt(&look, (key, own, at), el, decls, wires);
        let mut moves = Vec::new();
        let mut reduce = false;
        for (entry, property) in [
            (look.background_transition, "background-color"),
            (look.opacity_transition, "opacity"),
            (look.translate_transition, "translate"),
            (look.scale_transition, "scale"),
            (look.rotation_transition, "rotate"),
            (look.rotation_x_transition, "transform"),
            (look.rotation_y_transition, "transform"),
            (look.corner_radius_transition, "border-radius"),
            (look.color_transition, "color"),
            (look.width_transition, "width"),
            (look.height_transition, "height"),
        ] {
            let Some(entry) = entry else { continue };
            match self.fixed(entry, "the transition", at) {
                Fixed::Value(spec) => {
                    if let Some((transition, instant)) = transition(property, &spec) {
                        moves.push(transition);
                        reduce |= instant;
                    }
                }
                Fixed::Changes => {
                    let var = format!("--v{key}-{property}-move");
                    wires.push(Wire::Prop {
                        entry,
                        prop: Prop::Var {
                            name: var.clone(),
                            token: VarToken::Transition(property),
                        },
                    });
                    moves.push(format!("var({var})"));
                }
                Fixed::Theme(..) => {}
            }
        }
        if !moves.is_empty() {
            decls.push(("transition", moves.join(", ")));
            if reduce {
                el.own_class = true;
                self.out.sheet.rule(
                    Some("@media (prefers-reduced-motion: reduce)"),
                    format!(".{own}"),
                    &[("transition", "none".into())],
                );
            }
        }
    }

    /// The selector suffix of a style's `when`, `None` when it never holds.
    fn selector(
        &mut self,
        when: &[When],
        key: u32,
        at: TextRange,
        wires: &mut Vec<Wire>,
    ) -> Option<String> {
        // Each step is `Some(suffix)` when it may hold, `None` when it never
        // does; an empty suffix always holds.
        let mut stack: Vec<Option<String>> = Vec::new();
        for step in when {
            let next = match *step {
                When::State(state) => Some(
                    match state {
                        viso_schema::Interaction::Hovered => ":hover",
                        viso_schema::Interaction::Pressed => ":active",
                        viso_schema::Interaction::Focused => ":focus",
                        viso_schema::Interaction::FocusVisible => ":focus-visible",
                        viso_schema::Interaction::Selected => {
                            r#":is([aria-selected="true"],[role="radio"][aria-checked="true"])"#
                        }
                        viso_schema::Interaction::Dragging => "[data-viso-dragging]",
                        viso_schema::Interaction::DropOver => "[data-viso-drop-over]",
                    }
                    .to_owned(),
                ),
                When::Entry(entry) => match self.fixed(entry, "the style's condition", at) {
                    Fixed::Value(v) => (v.as_int().unwrap_or(0) != 0).then(String::new),
                    Fixed::Theme(..) => Some(String::new()),
                    Fixed::Changes => {
                        let class = format!("v{key}-c{entry}");
                        wires.push(Wire::Prop {
                            entry,
                            prop: Prop::Class(class.clone()),
                        });
                        Some(format!(".{class}"))
                    }
                },
                When::Not => match stack.pop()? {
                    Some(s) if s.is_empty() => None,
                    Some(s) => Some(format!(":not({s})")),
                    None => Some(String::new()),
                },
                When::And => {
                    let (b, a) = (stack.pop()?, stack.pop()?);
                    match (a, b) {
                        (Some(a), Some(b)) => Some(a + &b),
                        _ => None,
                    }
                }
                When::Or => {
                    let (b, a) = (stack.pop()?, stack.pop()?);
                    match (a, b) {
                        (Some(a), _) | (_, Some(a)) if a.is_empty() => Some(String::new()),
                        (Some(a), Some(b)) => Some(format!(":is({a}, {b})")),
                        (Some(a), None) | (None, Some(a)) => Some(a),
                        (None, None) => None,
                    }
                }
            };
            stack.push(next);
        }
        stack.pop().flatten()
    }

    /// A `background` value as CSS: its layers top first, an image's url
    /// recorded for the export to copy. CSS cannot fade one image layer, so
    /// a faded one shows opaque.
    fn background(&mut self, value: &Value, at: TextRange) -> String {
        let mut faded = false;
        let css = css::background(value, &mut |id, opacity| {
            faded |= opacity < 1.0;
            self.asset(id)
        });
        if faded {
            self.need(
                Need::Unsupported,
                at,
                "CSS cannot fade one background image: the page shows it opaque",
                Vec::new(),
            );
        }
        css
    }

    /// The url of the asset `id` shows, recorded for the export to copy.
    fn asset(&mut self, id: u64) -> String {
        let path = self
            .uses
            .iter()
            .find(|u| u.id == ResourceId(id))
            .map(|u| u.path.clone());
        match path {
            Some(path) => {
                self.out.assets.insert(id, path.clone());
                format!("assets/{}", url_path(&path))
            }
            None => String::new(),
        }
    }

    /// Every asset the view names, which a changing source may show.
    pub(super) fn all_assets(&mut self) {
        for asset in self.uses {
            self.out.assets.insert(asset.id.0, asset.path.clone());
        }
    }

    /// Makes `out` keep the instance `instance` when region content mounts
    /// it and no earlier piece claimed it.
    fn claim(&mut self, instance: u32, out: &mut Content) {
        let regional = self
            .eval
            .as_deref()
            .is_some_and(|eval| eval.layout.regional.iter().any(|r| r.instance == instance));
        if regional && self.claimed.insert(instance) {
            out.instances.push(instance);
        }
    }

    /// Lowers a region among the children of a node laid out as `parent`.
    fn region(
        &mut self,
        item: &UiItem,
        parent: Parent,
        item_of: Option<(Role, Option<bool>)>,
        depth: u32,
        out: &mut Content,
    ) {
        let (origin, instance) = match item {
            UiItem::If(r) => (r.origin, r.instance),
            UiItem::For(r) => (r.origin, r.instance),
            UiItem::Match(r) => (r.origin, r.instance),
            UiItem::Node(_) => unreachable!("a node is not a region"),
        };
        // An instance whose view root is this region has no element of its
        // own: the content keeps it, as the region's key may read its states.
        self.claim(instance, out);
        if self.static_only {
            let what = match item {
                UiItem::If(_) => "an `if`",
                UiItem::For(_) => "a `for`",
                _ => "a `match`",
            };
            self.need(
                Need::Dynamic,
                origin,
                format!("{what} decides what the page shows while it is open"),
                vec!["a page without JavaScript shows one content for good".to_owned()],
            );
            self.skip(item);
            return;
        }
        let Some(layout) = self.eval.as_deref().map(|e| e.layout) else {
            self.skip(item);
            return;
        };
        let entry = |at: Option<TextRange>, instance: u32| {
            at.and_then(|at| {
                layout.handler(Site {
                    instance,
                    at,
                    part: 0,
                })
            })
        };
        let (kind, inner) = match item {
            UiItem::If(r) => (
                entry(Some(r.origin), r.instance).map(|select| RegionKind::If { select }),
                depth,
            ),
            UiItem::Match(r) => (
                entry(r.scrutinee, r.instance)
                    .zip(entry(Some(r.origin), r.instance))
                    .map(|(scrutinee, select)| RegionKind::Match { scrutinee, select }),
                depth + 1,
            ),
            UiItem::For(r) => (
                entry(r.iterable, r.instance).map(|items| RegionKind::For {
                    items,
                    key: r.key.and_then(|k| entry(Some(k), r.instance)),
                }),
                depth + 1,
            ),
            UiItem::Node(_) => unreachable!("a node is not a region"),
        };
        let Some(kind) = kind else {
            self.need(
                Need::Unsupported,
                origin,
                "internal: the region's entries were not lowered",
                Vec::new(),
            );
            self.skip(item);
            return;
        };
        let index = self.out.regions.len() as u32;
        self.out.regions.push(Region {
            kind,
            binding: match item {
                UiItem::For(r) => r.binding.clone(),
                _ => None,
            },
            arms: Vec::new(),
            preserve: Vec::new(),
        });
        let mut arms = Vec::new();
        let mut preserve = Vec::new();
        let arm_items: Vec<(&[UiItem], bool)> = match item {
            UiItem::If(r) => r
                .arms
                .iter()
                .map(|a| (a.items.as_slice(), a.preserve.is_some()))
                .collect(),
            UiItem::Match(r) => r.arms.iter().map(|a| (a.items.as_slice(), false)).collect(),
            UiItem::For(r) => vec![(r.body.as_slice(), false)],
            UiItem::Node(_) => unreachable!("a node is not a region"),
        };
        for (items, keep) in arm_items {
            let mut content = Content::default();
            for item in items {
                match item {
                    UiItem::Node(n) => {
                        let item = item_of.map(|(role, _)| (role, None));
                        self.node(n, parent, item, inner, true, &mut content);
                    }
                    region => self.region(region, parent, item_of, inner, &mut content),
                }
            }
            arms.push(content);
            preserve.push(keep);
        }
        let region = &mut self.out.regions[index as usize];
        region.arms = arms;
        region.preserve = preserve;
        out.marks.push(Mark {
            wires: vec![Wire::Region(index)],
        });
        out.nodes.push(Piece::Region { region: index });
    }
}

/// How `node`'s parent sizes it: as authored, else filling for a container
/// and nothing for a leaf.
fn extents(node: &UiNode) -> (LengthIr, LengthIr) {
    let style = &node.style;
    let lengths = style.lengths();
    let authored = style.width.is_some()
        || style.height.is_some()
        || lengths.width.is_some()
        || lengths.height.is_some();
    if authored {
        (
            style.width.unwrap_or(LengthIr::Fit),
            style.height.unwrap_or(LengthIr::Fit),
        )
    } else if node.kind.is_container()
        && !matches!(node.kind, NodeKind::VirtualList | NodeKind::Stack)
    {
        (
            LengthIr::Fill { weight: 1.0 },
            LengthIr::Fill { weight: 1.0 },
        )
    } else {
        (LengthIr::Fixed(0.0), LengthIr::Fixed(0.0))
    }
}

/// What an entry shows where it is written.
enum Fixed {
    /// One value for good.
    Value(Value),
    /// The theme field its custom property holds.
    Theme(String),
    /// A value the script keeps current.
    Changes,
}

impl Fixed {
    fn text(&self) -> String {
        match self {
            Fixed::Value(v) => text_of(v),
            _ => String::new(),
        }
    }

    fn truth(&self) -> bool {
        matches!(self, Fixed::Value(v) if v.as_int().is_some_and(|i| i != 0))
    }

    fn int(&self) -> Option<i64> {
        match self {
            Fixed::Value(v) => v.as_int(),
            _ => None,
        }
    }

    fn float(&self) -> Option<f64> {
        match self {
            Fixed::Value(v) => v.as_float(),
            _ => None,
        }
    }

    fn color(&self) -> String {
        match self {
            Fixed::Value(v) => v.as_int().map_or("transparent".to_owned(), css::color),
            Fixed::Theme(name) => format!("var({name})"),
            Fixed::Changes => String::new(),
        }
    }

    fn resource(&self) -> Option<u64> {
        match self {
            Fixed::Value(Value::Agg(asset)) => {
                asset.fields.first()?.as_int().map(i64::cast_unsigned)
            }
            _ => None,
        }
    }
}

/// How a number field bounded by `min` and `max`, stepping by `step` and
/// showing `precision` places shows its number; an absent bound is none, an
/// absent step `1`, an absent precision as many places as the step has.
fn number_format(min: &Value, max: &Value, step: &Value, precision: &Value) -> NumberFormat {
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

/// The `inputmode` and `pattern` of the `InputKind` tagged `tag`; `None`
/// for prose, which needs neither.
fn input_kind(tag: i64) -> Option<(&'static str, Option<&'static str>)> {
    Some(match tag {
        1 => ("numeric", Some("[0-9]*")),
        2 => ("numeric", Some("-?[0-9]*")),
        3 => ("decimal", Some("-?[0-9]*[.]?[0-9]*")),
        4 => ("tel", None),
        5 => ("email", None),
        6 => ("url", None),
        7 => ("search", None),
        _ => return None,
    })
}

/// The `autocomplete` token of the `Autofill` tagged `tag`.
fn autofill_token(tag: i64) -> Option<&'static str> {
    const TOKENS: [&str; 18] = [
        "username",
        "current-password",
        "new-password",
        "one-time-code",
        "email",
        "name",
        "given-name",
        "family-name",
        "tel",
        "street-address",
        "postal-code",
        "address-level2",
        "country-name",
        "cc-number",
        "cc-exp",
        "cc-csc",
        "bday",
        "url",
    ];
    TOKENS.get(usize::try_from(tag).ok()?).copied()
}

/// The CSS `font-weight` of the `FontWeight` of tag `tag`.
fn css_weight(tag: i64) -> Option<u16> {
    [100, 300, 400, 500, 600, 700, 900]
        .get(usize::try_from(tag).ok()?)
        .copied()
}

/// The CSS family list of a `FontFamily`.
fn css_family(family: &Value) -> Option<String> {
    match family {
        Value::Int(0) => Some("system-ui, sans-serif".into()),
        Value::Int(1) => Some("serif".into()),
        Value::Int(2) => Some("monospace".into()),
        Value::Agg(named) => {
            let name = named.fields.first()?.as_str()?;
            let quoted: String = name.chars().filter(|c| !matches!(c, '"' | '\\')).collect();
            Some(format!("\"{quoted}\", system-ui, sans-serif"))
        }
        _ => None,
    }
}

/// A `MixedLength` a span sizes or raises by, its `%` of the font size.
fn css_span_length(length: &Value) -> Option<String> {
    let Value::Agg(terms) = length else {
        return None;
    };
    let term = |at: usize| {
        terms
            .fields
            .get(at)
            .and_then(Value::as_float)
            .unwrap_or(0.0)
    };
    let mut device = false;
    Some(css::terms(
        crate::ir::ui_ir::TermsIr {
            dp: term(0) as f32,
            px: term(1) as f32,
            sp: term(2) as f32,
            em: (term(3) + term(4) / 100.0) as f32,
            pct: 0.0,
        },
        &mut device,
    ))
}

/// The markup of a text's pieces, each a `<span>` its style asks for and
/// plain text where it asks for none; `None` for no pieces.
fn spans_markup(pieces: &Value) -> Option<String> {
    let Value::List(pieces) = pieces else {
        return None;
    };
    if pieces.is_empty() {
        return None;
    }
    let mut out = String::new();
    for piece in pieces.iter() {
        let Value::Agg(span) = piece else { continue };
        let [
            text,
            color,
            background,
            weight,
            slant,
            family,
            size,
            raise,
            underline,
            strikethrough,
            link,
        ] = &span.fields[..]
        else {
            continue;
        };
        let link = link.as_str();
        let mut style: Vec<String> = Vec::new();
        if let Some(c) = color.as_int() {
            style.push(format!("color: {}", css::color(c)));
        }
        if let Some(c) = background.as_int() {
            style.push(format!("background-color: {}", css::color(c)));
        }
        if let Some(w) = weight.as_int().and_then(css_weight) {
            style.push(format!("font-weight: {w}"));
        }
        match slant.as_int() {
            Some(1) => style.push("font-style: italic".into()),
            Some(0) => style.push("font-style: normal".into()),
            _ => {}
        }
        if let Some(f) = css_family(family) {
            style.push(format!("font-family: {f}"));
        }
        if let Some(size) = css_span_length(size) {
            style.push(format!("font-size: {size}"));
        }
        if let Some(raise) = css_span_length(raise) {
            style.push(format!("vertical-align: {raise}"));
        }
        let lines: Vec<&str> = [(underline, "underline"), (strikethrough, "line-through")]
            .into_iter()
            .filter(|(on, _)| on.as_int().is_some_and(|v| v != 0))
            .map(|(_, line)| line)
            .collect();
        if !lines.is_empty() {
            style.push(format!("text-decoration-line: {}", lines.join(" ")));
        }
        let text = text.as_str().unwrap_or_default();
        if style.is_empty() && link.is_none() {
            escape_text(text, &mut out);
            continue;
        }
        let tag = if link.is_some() { "a" } else { "span" };
        out.push('<');
        out.push_str(tag);
        if let Some(href) = link {
            out.push_str(" href=\"");
            escape_attr(href, &mut out);
            out.push('"');
        }
        if !style.is_empty() {
            out.push_str(" style=\"");
            escape_attr(&style.join("; "), &mut out);
            out.push('"');
        }
        out.push('>');
        escape_text(text, &mut out);
        out.push_str("</");
        out.push_str(tag);
        out.push('>');
    }
    Some(out)
}

/// The CSS `cursor` of the `Cursor` of tag `tag`.
fn css_cursor(tag: i64) -> Option<&'static str> {
    const CURSORS: [&str; 24] = [
        "default",
        "pointer",
        "text",
        "vertical-text",
        "crosshair",
        "move",
        "grab",
        "grabbing",
        "not-allowed",
        "wait",
        "progress",
        "help",
        "context-menu",
        "copy",
        "alias",
        "zoom-in",
        "zoom-out",
        "ew-resize",
        "ns-resize",
        "nesw-resize",
        "nwse-resize",
        "col-resize",
        "row-resize",
        "none",
    ];
    CURSORS.get(usize::try_from(tag).ok()?).copied()
}

/// `label` as it shows, without its access key's mark — the `&` before
/// the key, `&&` an `&` of the text, as is one before a space or at the
/// end — and the key, lowercase.
fn access_key(label: &str) -> (String, Option<char>) {
    let mut text = String::with_capacity(label.len());
    let mut key = None;
    let mut chars = label.chars();
    while let Some(c) = chars.next() {
        if c != '&' {
            text.push(c);
            continue;
        }
        match chars.next() {
            Some('&') => text.push('&'),
            Some(k) if k.is_whitespace() => {
                text.push('&');
                text.push(k);
            }
            Some(k) => {
                key = key.or(k.to_lowercase().next());
                text.push(k);
            }
            None => text.push('&'),
        }
    }
    (text, key)
}

/// A prelude `KeyChord` as a page matches it: its modifiers, each
/// followed by `+`, then a letter or digit as the key's code names it, or
/// the DOM name of any other key; `None` for a key a page cannot hear.
fn chord_text(chord: &Value) -> Option<String> {
    let [key, primary, shift, alt, control] = chord.fields()? else {
        return None;
    };
    let mut out = String::new();
    for (flag, name) in [
        (primary, "primary"),
        (shift, "shift"),
        (alt, "alt"),
        (control, "control"),
    ] {
        if flag.as_int().is_some_and(|v| v != 0) {
            out.push_str(name);
            out.push('+');
        }
    }
    const NAMED: [&str; 15] = [
        "",
        "Enter",
        "Escape",
        "Tab",
        "Backspace",
        "Delete",
        " ",
        "ArrowUp",
        "ArrowDown",
        "ArrowLeft",
        "ArrowRight",
        "Home",
        "End",
        "PageUp",
        "PageDown",
    ];
    match key {
        Value::Int(tag) => out.push_str(
            NAMED
                .get(usize::try_from(*tag).ok()?)
                .filter(|n| !n.is_empty())?,
        ),
        Value::Agg(agg) => {
            let field = agg.fields.first()?.as_int()?;
            match agg.tag {
                0 => {
                    let c = char::from_u32(u32::try_from(field).ok()?)?;
                    if c.is_ascii_alphabetic() {
                        out.push_str("Key");
                        out.push(c.to_ascii_uppercase());
                    } else if c.is_ascii_digit() {
                        out.push_str("Digit");
                        out.push(c);
                    } else {
                        out.push(c);
                    }
                }
                15 => {
                    out.push('F');
                    out.push_str(&field.to_string());
                }
                _ => return None,
            }
        }
        _ => return None,
    }
    Some(out)
}

/// A `Date` record as an ISO date, `2026-11-12`.
fn date_text(v: &Value) -> Option<String> {
    let [y, m, d] = v.fields()? else { return None };
    Some(format!(
        "{:04}-{:02}-{:02}",
        y.as_int()?,
        m.as_int()?,
        d.as_int()?
    ))
}

/// A `Time` record as `09:30`, with `seconds` as `09:30:00`.
fn time_text(v: &Value, seconds: bool) -> Option<String> {
    let [h, m, s] = v.fields()? else { return None };
    let (h, m, s) = (h.as_int()?, m.as_int()?, s.as_int()?);
    Some(if seconds && s != 0 {
        format!("{h:02}:{m:02}:{s:02}")
    } else {
        format!("{h:02}:{m:02}")
    })
}

fn text_of(v: &Value) -> String {
    match v {
        Value::Str(s) => s.as_str().to_owned(),
        Value::Int(i) => i.to_string(),
        Value::Float(f) => f.to_string(),
        _ => String::new(),
    }
}

/// One side of a node's box.
#[derive(Debug, Clone, PartialEq)]
enum Extent {
    /// A CSS extent: fixed, relative or from the environment.
    Set(String),
    Fit,
    Fill(f32),
}

impl Extent {
    fn of(length: LengthIr, terms: Option<String>) -> Extent {
        if let Some(terms) = terms {
            return Extent::Set(terms);
        }
        match length {
            LengthIr::Fill { weight } => Extent::Fill(weight.max(0.0)),
            LengthIr::Fit => Extent::Fit,
            length => Extent::Set(css::extent(length).unwrap_or_default()),
        }
    }
}

fn min_of(name: &str) -> &'static str {
    if name == "width" {
        "min-width"
    } else {
        "min-height"
    }
}

/// A container's padding: plain dp physically, or terms that follow the
/// layout direction; a safe area adds the display's insets.
fn padding(node: &UiNode, decls: &mut Vec<(&'static str, String)>, device: &mut bool) {
    let safe = node.style.avoid == Some(crate::ir::ui_ir::Avoid::SafeArea);
    if let Some(edges) = node.style.lengths().padding {
        for (name, terms, inset) in [
            ("padding-top", edges.top, "top"),
            ("padding-inline-end", edges.end, "right"),
            ("padding-bottom", edges.bottom, "bottom"),
            ("padding-inline-start", edges.start, "left"),
        ] {
            let value = css::terms(terms, device);
            decls.push((name, safe_inset(value, inset, safe)));
        }
        return;
    }
    let InsetIr {
        left,
        top,
        right,
        bottom,
    } = node.style.padding.unwrap_or_default();
    if safe {
        for (name, v, inset) in [
            ("padding-top", top, "top"),
            ("padding-right", right, "right"),
            ("padding-bottom", bottom, "bottom"),
            ("padding-left", left, "left"),
        ] {
            decls.push((name, safe_inset(css::px(f64::from(v)), inset, true)));
        }
    } else if [left, top, right, bottom].iter().any(|v| *v != 0.0) {
        let [t, r, b, l] = [top, right, bottom, left].map(|v| css::px(f64::from(v)));
        let value = if t == b && r == l {
            if t == r { t } else { format!("{t} {r}") }
        } else {
            format!("{t} {r} {b} {l}")
        };
        decls.push(("padding", value));
    }
}

fn safe_inset(value: String, inset: &str, safe: bool) -> String {
    if !safe {
        value
    } else if value == "0" {
        format!("env(safe-area-inset-{inset}, 0px)")
    } else {
        format!("calc({value} + env(safe-area-inset-{inset}, 0px))")
    }
}

/// The CSS `transition` of `property` by a `Transition` value, and whether a
/// reader who asks for reduced motion sees it instantly.
fn transition(property: &str, spec: &Value) -> Option<(String, bool)> {
    let Value::Agg(spec) = spec else {
        return None;
    };
    let time = |at: usize| spec.fields.get(at).and_then(Value::as_float).unwrap_or(0.0);
    let tag = |at: usize| spec.fields.get(at).and_then(Value::as_int).unwrap_or(0);
    let easing = spec.fields.get(2).unwrap_or(&Value::Int(2));
    Some((
        format!(
            "{property} {} {} {}",
            css::seconds(css::duration(easing, time(0))),
            css::easing(easing),
            css::seconds(time(1))
        ),
        tag(3) == 0,
    ))
}

/// An `ImageFit` variant as `object-fit`.
/// The `facingMode` a `CameraFacing` asks the browser for; none for a
/// camera put wherever.
fn camera_facing(facing: i64) -> Option<&'static str> {
    match facing {
        0 => Some("user"),
        1 => Some("environment"),
        _ => None,
    }
}

pub(super) fn fit(tag: i64) -> &'static str {
    match tag {
        1 => "cover",
        2 => "fill",
        3 => "tile",
        _ => "contain",
    }
}

/// A fit as `object-fit`: an `<img>` repeats nothing, so a tile that
/// becomes one only on the open page shows a copy at its natural size.
pub(super) fn object_fit(fit: &str) -> &str {
    if fit == "tile" { "none" } else { fit }
}

pub(super) fn mask_size(fit: &str) -> &'static str {
    match fit {
        "cover" => "cover",
        "fill" => "100% 100%",
        "tile" => "auto",
        _ => "contain",
    }
}

/// The `role` attribute of `role` on a `tag` element of widget `widget`,
/// `None` where the element says it already.
fn aria_role(role: Role, tag: &str, widget: &str) -> Option<&'static str> {
    Some(match (role, tag, widget) {
        (Role::Button, "button", _)
        | (Role::CheckBox, "input", "CheckBox")
        | (Role::CheckBox, "input", "Toggle")
        | (Role::CheckBox, "button", "Chip")
        | (Role::Slider, "input", _)
        | (Role::TextField | Role::SecureField, "input", _)
        | (Role::Image, "img", _)
        | (Role::Navigation, "nav", _)
        | (Role::Dialog, "dialog", _)
        | (Role::Label, _, _) => return None,
        (Role::Group, ..) => "group",
        (Role::Button, ..) => "button",
        (Role::CheckBox, ..) => "checkbox",
        (Role::Slider, ..) => "slider",
        (Role::Radio, ..) => "radio",
        (Role::Image, ..) => "img",
        (Role::TextField | Role::SecureField, ..) => "textbox",
        (Role::SpinButton, ..) => "spinbutton",
        (Role::Menu, ..) => "menu",
        (Role::MenuItem, ..) => "menuitem",
        (Role::Link, "a", _) => return None,
        (Role::Link, ..) => "link",
        (Role::Tab, ..) => "tab",
        (Role::TabList, ..) => "tablist",
        (Role::TabPanel, ..) => "tabpanel",
        (Role::Grid, ..) => "grid",
        (Role::GridCell, ..) => "gridcell",
        (Role::Navigation, ..) => "navigation",
        (Role::Dialog, ..) => "dialog",
        (Role::AlertDialog, ..) => "alertdialog",
        (Role::Status, ..) => "status",
        (Role::Region, ..) => "region",
        (Role::Tree, ..) => "tree",
        (Role::TreeItem, ..) => "treeitem",
        (Role::Heading, ..) => "heading",
        (Role::List, ..) => "list",
        (Role::ListItem, ..) => "listitem",
        (Role::Table, "table", _)
        | (Role::Row, "tr", _)
        | (Role::Cell, "td", _)
        | (Role::ColumnHeader, "th", _)
        | (Role::Separator, "hr", _) => return None,
        (Role::MenuItemCheckBox, ..) => "menuitemcheckbox",
        (Role::MenuItemRadio, ..) => "menuitemradio",
        (Role::MenuBar, ..) => "menubar",
        (Role::Separator, ..) => "separator",
        (Role::ListBox, ..) => "listbox",
        (Role::ListOption, ..) => "option",
        (Role::ComboBox | Role::EditableComboBox, ..) => "combobox",
        (Role::Tooltip, ..) => "tooltip",
        (Role::Table, ..) => "table",
        (Role::Row, ..) => "row",
        (Role::Cell, ..) => "cell",
        (Role::ColumnHeader, ..) => "columnheader",
        (Role::ProgressIndicator, _, "LevelMeter" | "NeedleMeter") => "meter",
        (Role::ProgressIndicator, ..) => "progressbar",
        (Role::SearchField, "input", _) => return None,
        (Role::SearchField, ..) => "searchbox",
    })
}

/// An asset an element shows: its resource id, its URL under the export, and
/// whether it shows as a mask its tint fills.
#[derive(Debug, Clone)]
pub(super) struct Shown {
    pub(super) id: u64,
    pub(super) url: String,
    pub(super) shown: Showing,
}

/// How an element shows an asset: as its `src`, as the mask its tint
/// shows through, or as a background pattern.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Showing {
    Src,
    Mask,
    Pattern,
}

impl Showing {
    /// The code the page's script reads.
    pub(super) fn code(self) -> u8 {
        self as u8
    }

    /// The CSS property an asset shown so names its image in, if any.
    pub(super) fn image_properties(self) -> &'static [&'static str] {
        match self {
            Showing::Src => &[],
            Showing::Mask => &["mask-image", "-webkit-mask-image"],
            Showing::Pattern => &["background-image"],
        }
    }
}

/// An element as it is opened and closed.
#[derive(Debug, Default)]
pub(super) struct Element {
    pub(super) tag: &'static str,
    pub(super) id: Option<&'static str>,
    pub(super) base: &'static str,
    pub(super) classes: Vec<String>,
    pub(super) attrs: Vec<(&'static str, String)>,
    pub(super) style: Vec<String>,
    pub(super) text: Option<String>,
    /// Markup it holds in place of text, already escaped.
    pub(super) markup: Option<String>,
    /// The asset it shows for good.
    pub(super) asset: Option<Shown>,
    /// Whether the node has rules of its own class.
    own_class: bool,
    /// Whether the script wires it.
    marked: bool,
}

impl Element {
    fn attr(&mut self, name: &'static str, value: &str) {
        match self.attrs.iter_mut().find(|(n, _)| *n == name) {
            Some((_, v)) => *v = value.to_owned(),
            None => self.attrs.push((name, value.to_owned())),
        }
    }

    fn style(&mut self, declaration: &str) {
        self.style.push(declaration.to_owned());
    }

    fn open(&self, out: &mut String) {
        out.push('<');
        out.push_str(self.tag);
        if let Some(id) = self.id {
            let _ = write!(out, " id=\"{id}\"");
        }
        out.push_str(" class=\"");
        out.push_str(self.base);
        for class in &self.classes {
            out.push(' ');
            out.push_str(class);
        }
        out.push('"');
        for (name, value) in &self.attrs {
            out.push(' ');
            out.push_str(name);
            if !(value.is_empty()
                && matches!(
                    *name,
                    "checked" | "disabled" | "autofocus" | "data-viso-off"
                ))
            {
                out.push_str("=\"");
                escape_attr(value, out);
                out.push('"');
            }
        }
        let mut style = self.style.clone();
        if let Some(shown) = &self.asset {
            let properties = shown.shown.image_properties();
            if !properties.is_empty() {
                let url = &shown.url;
                let images: Vec<String> = properties
                    .iter()
                    .map(|p| format!("{p}: url(\"{url}\")"))
                    .collect();
                style.insert(0, images.join("; "));
            } else {
                out.push_str(" src=\"");
                escape_attr(&shown.url, out);
                out.push('"');
            }
        }
        if !style.is_empty() {
            out.push_str(" style=\"");
            escape_attr(&style.join("; "), out);
            out.push('"');
        }
        if self.marked {
            out.push_str(" data-v");
        }
        out.push('>');
    }

    /// Whether it is a void element, which has no children and no end tag.
    pub(super) fn void(&self) -> bool {
        self.tag == "input" || self.tag == "img"
    }

    fn close(&self, out: &mut String) {
        if !self.void() {
            let _ = write!(out, "</{}>", self.tag);
        }
    }
}

/// `nodes` as HTML, each region an anchor `<template>` holding one template
/// per arm, which the script clones in front of it.
pub(super) fn write_html(nodes: &[Piece], regions: &[Region], out: &mut String) {
    for piece in nodes {
        match piece {
            Piece::Element { el, children, .. } => {
                el.open(out);
                if let Some(text) = &el.text {
                    escape_text(text, out);
                }
                if let Some(markup) = &el.markup {
                    out.push_str(markup);
                }
                write_html(children, regions, out);
                el.close(out);
            }
            Piece::Region { region, .. } => {
                out.push_str("<template data-v>");
                for arm in &regions[*region as usize].arms {
                    out.push_str("<template>");
                    write_html(&arm.nodes, regions, out);
                    out.push_str("</template>");
                }
                out.push_str("</template>");
            }
        }
    }
}

/// What a split button's chevron is named.
const SPLIT_MORE: &str = "More actions";

/// The SVG path drawing `glyph` in the current colour.
fn icon_path(glyph: Glyph) -> String {
    let path = glyph.path();
    let ink = match path.stroke {
        Some(width) => format!(
            "fill=\"none\" stroke=\"currentColor\" stroke-width=\"{width}\" stroke-linecap=\"round\" stroke-linejoin=\"round\""
        ),
        None => "fill=\"currentColor\"".to_owned(),
    };
    format!("<path d=\"{}\" {ink}/>", glyph.path_data())
}

/// A skeleton shape's name, as the page's `data-shape` holds it.
fn skeleton_shape(shape: i64) -> &'static str {
    match shape {
        1 => "circle",
        2 => "text",
        _ => "rect",
    }
}

/// A banner tone's name, as the page's `data-tone` holds it.
fn notice_tone(tone: i64) -> &'static str {
    match tone {
        1 => "success",
        2 => "warning",
        3 => "error",
        _ => "info",
    }
}

pub(super) fn escape_text(text: &str, out: &mut String) {
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            c => out.push(c),
        }
    }
}

pub(super) fn escape_attr(text: &str, out: &mut String) {
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '"' => out.push_str("&quot;"),
            '<' => out.push_str("&lt;"),
            c => out.push(c),
        }
    }
}

/// An asset path as a relative URL: each segment percent-encoded.
pub(super) fn url_path(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    for b in path.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~/".contains(&b) {
            out.push(b as char);
        } else {
            let _ = write!(out, "%{b:02X}");
        }
    }
    out
}

/// A corner radius as `border-radius`: one for every corner, or a
/// `CornerRadius`'s four from the left top clockwise, its start corners on
/// the right when `rtl`.
fn radius(value: &Value, rtl: bool) -> String {
    let Value::Agg(agg) = value else {
        return "0".to_owned();
    };
    let [top_start, top_end, bottom_end, bottom_start] = &agg.fields[..] else {
        return corner_radius(value);
    };
    let corners = if rtl {
        [top_end, top_start, bottom_start, bottom_end]
    } else {
        [top_start, top_end, bottom_end, bottom_start]
    }
    .map(corner_radius);
    if corners.iter().all(|c| *c == corners[0]) {
        return corners[0].clone();
    }
    corners.join(" ")
}

/// A `MixedLength` corner radius as a `border-radius` length, as far round
/// as it is drawn: twice the radius, so a share of 25% or more of the
/// shorter side rounds a pill; a smaller one reads the box's width and
/// height apart, which rounds a non-square box elliptically.
fn corner_radius(value: &Value) -> String {
    let Value::Agg(agg) = value else {
        return "0".to_owned();
    };
    let term = |at: usize| 2.0 * agg.fields.get(at).and_then(Value::as_float).unwrap_or(0.0);
    let mut parts: Vec<String> = [
        (0, "1px"),
        (1, "var(--viso-px)"),
        (2, "0.0625rem"),
        (3, "1em"),
    ]
    .into_iter()
    .filter(|&(at, _)| term(at) != 0.0)
    .map(|(at, unit)| format!("{} * {unit}", css::number(term(at))))
    .collect();
    match term(4) {
        pct if pct >= 50.0 => parts.push("9999px".to_owned()),
        pct if pct > 0.0 => parts.push(format!("{}%", css::number(pct))),
        _ => {}
    }
    match parts.as_slice() {
        [] => "0".to_owned(),
        _ => format!("calc({})", parts.join(" + ")),
    }
}

/// The own properties of the standard documents, by place.
const DOCUMENT_PROPERTIES: [&str; 4] = ["source", "selectable", "font_size", "color"];

/// A file tree's own properties, in the schema's order.
const TREE_PROPERTIES: [&str; 5] = ["entries", "selected", "open", "multi", "label"];

/// A data grid's own properties, in the schema's order.
const GRID_PROPERTIES: [&str; 4] = ["rows", "columns", "selected", "label"];

/// A command palette's own properties, in the schema's order.
const PALETTE_PROPERTIES: [&str; 4] = ["commands", "open", "placeholder", "label"];

/// One of the standard Rust widgets the page script builds whole from its
/// properties.
struct Kit {
    /// Its type's name.
    name: &'static str,
    /// The page script's name for it, which `kit` makes and `P.kit` shows.
    set: &'static str,
    /// Its element's class.
    class: &'static str,
    /// Its own properties, in the schema's order.
    properties: &'static [&'static str],
    /// The route each of its events, in the schema's order, is heard on.
    routes: &'static [EventRoute],
}

/// The standard Rust widgets the page script builds whole.
const KITS: [Kit; 6] = [
    Kit {
        name: "HotkeyEditor",
        set: "hotkey",
        class: "vx-hotkey",
        properties: &["chord", "label"],
        routes: &[EventRoute::Changed],
    },
    Kit {
        name: "TreeSelect",
        set: "treeSelect",
        class: "vx-tree-select",
        properties: &["entries", "selected", "placeholder", "label"],
        routes: &[EventRoute::SelectedChanged],
    },
    Kit {
        name: "Transfer",
        set: "transfer",
        class: "vx-transfer",
        properties: &["items", "right", "left_title", "right_title"],
        routes: &[EventRoute::Changed],
    },
    Kit {
        name: "PropertyInspector",
        set: "inspector",
        class: "vx-inspector",
        properties: &["properties", "name_width"],
        routes: &[EventRoute::Changed, EventRoute::Submitted],
    },
    Kit {
        name: "Waveform",
        set: "wave",
        class: "vx-wave",
        properties: &[
            "samples", "played", "seekable", "bar", "gap", "tint", "label",
        ],
        routes: &[EventRoute::Changed],
    },
    Kit {
        name: "VoiceWave",
        set: "voice",
        class: "vx-voice",
        properties: &["level", "bars", "tint", "label"],
        routes: &[],
    },
];

/// The standard Rust widget `node` is that the page script builds whole
/// from its properties, if it is one.
fn kit_of(node: &UiNode) -> Option<&'static Kit> {
    if node.control != ControlKind::Rust {
        return None;
    }
    KITS.iter().find(|kit| kit.name == node.type_name)
}

/// Whether `node` is a standard Rust widget the page script builds: a file
/// tree, a data grid, a command palette or one of the [`KITS`].
fn standard_rust(node: &UiNode) -> bool {
    node.control == ControlKind::Rust
        && (matches!(
            node.type_name.as_str(),
            "FileTree" | "DataGrid" | "CommandPalette"
        ) || kit_of(node).is_some())
}

/// What a standard document's source reads as: `markdown` or `html`; none
/// for any other node.
fn document_format(node: &UiNode) -> Option<&'static str> {
    if node.control != ControlKind::Rust {
        return None;
    }
    match node.type_name.as_str() {
        "Markdown" => Some("markdown"),
        "Html" => Some("html"),
        _ => None,
    }
}

/// A destination's icon, `None` for none.
fn nav_icon(value: &Value) -> Option<Glyph> {
    value.as_int().and_then(Glyph::at)
}

/// Whether any of `items` arranges itself by the size class at it, as an
/// adaptive split or adaptive navigation does: the page then marks where
/// adaptive scopes stand.
fn adapts(items: &[UiItem]) -> bool {
    items.iter().any(|item| match item {
        UiItem::Node(node) => {
            matches!(
                node.control,
                ControlKind::AdaptiveSplit | ControlKind::AdaptiveNavigation
            ) || adapts(&node.children)
        }
        UiItem::If(region) => region.arms.iter().any(|arm| adapts(&arm.items)),
        UiItem::For(region) => adapts(&region.body),
        UiItem::Match(region) => region.arms.iter().any(|arm| adapts(&arm.items)),
    })
}

/// A `MixedLength` as a CSS length.
fn css_length(value: Option<&Value>) -> String {
    let Some(Value::Agg(agg)) = value else {
        return "0px".to_owned();
    };
    let term = |at: usize| agg.fields.get(at).and_then(Value::as_float).unwrap_or(0.0);
    let parts: Vec<String> = [
        (0, "1px"),
        (1, "var(--viso-px)"),
        (2, "0.0625rem"),
        (3, "1em"),
    ]
    .into_iter()
    .filter(|&(at, _)| term(at) != 0.0)
    .map(|(at, unit)| format!("{} * {unit}", css::number(term(at))))
    .collect();
    match parts.as_slice() {
        [] => "0px".to_owned(),
        _ => format!("calc({})", parts.join(" + ")),
    }
}

/// An `Offset` as a CSS `translate`.
/// An `Alignment2D` as a `transform-origin`, laid out right to left when
/// `rtl`.
fn origin(value: &Value, rtl: bool) -> String {
    let tag = value.as_int().unwrap_or(4).clamp(0, 8);
    let across = match (tag % 3, rtl) {
        (1, _) => "center",
        (0, false) | (2, true) => "left",
        _ => "right",
    };
    let down = ["top", "center", "bottom"][(tag / 3) as usize];
    format!("{across} {down}")
}

fn offset(value: &Value) -> String {
    let Value::Agg(agg) = value else {
        return "none".to_owned();
    };
    format!(
        "{} {}",
        css_length(agg.fields.first()),
        css_length(agg.fields.get(1))
    )
}

/// The `box-shadow` of no border or no shadow, which a list of them takes
/// where `none` is not allowed.
const NO_SHADOW: &str = "0 0 #0000";

/// An `Option<Border>` as an inset `box-shadow`, [`NO_SHADOW`] for no
/// border.
fn stroke(value: &Value) -> String {
    let Value::Agg(agg) = value else {
        return NO_SHADOW.to_owned();
    };
    // Its width and color; a page draws a dashed, many-sided or painted
    // border as a plain one.
    let [width, paint, ..] = &agg.fields[..] else {
        return NO_SHADOW.to_owned();
    };
    let color = paint.as_int().map_or("transparent".to_owned(), css::color);
    format!("inset 0 0 0 {} {color}", css::px(css::dp(width).max(0.0)))
}

/// An `Option<Shadow>` as a `box-shadow`, [`NO_SHADOW`] for no shadow.
fn cast(value: &Value) -> String {
    let shadows: Vec<String> = match value {
        Value::List(list) => list.iter().filter_map(css::shadow).collect(),
        one => css::shadow(one).into_iter().collect(),
    };
    match shadows.is_empty() {
        true => NO_SHADOW.to_owned(),
        false => shadows.join(", "),
    }
}
