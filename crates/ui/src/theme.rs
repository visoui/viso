//! The colors a window's controls take from its theme.
//!
//! A control names the colors it paints with by [`ColorToken`] instead of by
//! value: [`ColorToken::rgba`] (or [`ColorToken::alpha`]) is an [`Rgba`] any
//! style, text or content color takes, which the store resolves against its
//! [`Palette`] as it writes the node and remembers. A new palette
//! ([`NodeStore::set_palette`](crate::NodeStore::set_palette)) re-resolves
//! exactly the colors that named a token and marks those nodes PAINT, nothing
//! else; a color given by value is the node's own and no theme moves it.
//!
//! The other token families work the same way. A [`LengthToken`] is an `f32`
//! any gap, padding or corner radius takes, an [`ElevationToken`] a
//! [`Shadow`] a node casts; the store resolves each as it writes the node and
//! remembers the slot. A new [`Theme`]
//! ([`NodeStore::set_theme`](crate::NodeStore::set_theme)) rewrites only the
//! slots whose token's value moved and marks each with its own class:
//! spacing MEASURE | LAYOUT, radius and elevation PAINT, typography a
//! re-measure and reshape of the text. Motion marks nothing: a control reads
//! [`NodeStore::theme_motion`](crate::NodeStore::theme_motion) as an animation starts.
//!
//! [`Theme::from_seed`] grows a whole palette from one color, light or dark,
//! every text role holding WCAG AA against what it is drawn on.

mod seed;

pub use seed::{TEXT_CONTRAST, TEXT_PAIRS, UI_CONTRAST, UI_PAIRS, contrast_ratio, luminance};

use std::collections::BTreeMap;
use std::time::Duration;

use viso_math::{Easing, Srgb};
use viso_render::Rgba;

use crate::Inset;
use crate::component::NodeStore;
use crate::dirty::DirtyClass;
use crate::layout::{LayoutInput, Vec2};
use crate::node::NodeId;
use crate::shadow::Shadow;
use crate::style::BoxStyle;
use crate::text_style::FontFamily;

/// A color of the theme, by its role. The first fourteen are the theme's own
/// palette, in the order of the prelude's `ColorPalette`; the rest follow from
/// them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(u8)]
pub enum ColorToken {
    /// The window's background.
    Background,
    /// Text and icons on the background.
    Foreground,
    /// A panel, field or menu over the background.
    Surface,
    /// Text and icons on a surface.
    OnSurface,
    /// The emphasized control: a button, a selection, a filled track.
    Primary,
    /// Text and icons on the primary color.
    OnPrimary,
    /// The primary color under the pointer.
    PrimaryHover,
    /// A second emphasis.
    Accent,
    /// Secondary text: hints, help, placeholders.
    Muted,
    /// Lines: borders, dividers, empty tracks.
    Outline,
    /// An error.
    Error,
    /// Text and icons on the error color.
    OnError,
    /// The focus ring.
    FocusRing,
    /// What dims the window behind a modal.
    Scrim,
    /// The primary color pressed: darker than at rest.
    PrimaryPressed,
}

impl ColorToken {
    /// How many tokens there are.
    pub const COUNT: usize = ColorToken::PrimaryPressed as usize + 1;

    /// Every token, in order.
    pub const ALL: [ColorToken; ColorToken::COUNT] = [
        ColorToken::Background,
        ColorToken::Foreground,
        ColorToken::Surface,
        ColorToken::OnSurface,
        ColorToken::Primary,
        ColorToken::OnPrimary,
        ColorToken::PrimaryHover,
        ColorToken::Accent,
        ColorToken::Muted,
        ColorToken::Outline,
        ColorToken::Error,
        ColorToken::OnError,
        ColorToken::FocusRing,
        ColorToken::Scrim,
        ColorToken::PrimaryPressed,
    ];

    /// The color naming this token, for any color a node takes.
    pub const fn rgba(self) -> Rgba {
        self.alpha(1.0)
    }

    /// The color naming this token with its alpha scaled by `alpha`: a
    /// tint of it, such as an outline at a third.
    pub const fn alpha(self, alpha: f32) -> Rgba {
        // A color's alpha is never negative, so -1 marks a token: its index
        // rides in green and the alpha factor in red.
        Rgba {
            r: alpha,
            g: self as u8 as f32,
            b: 0.0,
            a: TOKEN,
        }
    }

    /// The token `color` names, with its alpha factor; `None` for a color
    /// given by value.
    pub fn of(color: Rgba) -> Option<(ColorToken, f32)> {
        if color.a != TOKEN {
            return None;
        }
        let token = *ColorToken::ALL.get(color.g as usize)?;
        Some((token, color.r))
    }
}

/// `color` with its alpha scaled by `factor`, whether it names a token or
/// is given by value.
#[inline]
pub const fn fade(color: Rgba, factor: f32) -> Rgba {
    if color.a == TOKEN {
        Rgba {
            r: color.r * factor,
            ..color
        }
    } else {
        Rgba {
            a: color.a * factor,
            ..color
        }
    }
}

/// Which of a node's colors names a token: its box's fill or border, one of
/// its interaction boxes' (resting, hover, pressed; fill then border), its
/// text's, or its content's by position.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum ColorSlot {
    Fill,
    Border,
    Box(u8),
    Text,
    Content(u8),
}

impl ColorSlot {
    /// The first slot in order, and the last.
    pub(crate) const FIRST: ColorSlot = ColorSlot::Fill;
    pub(crate) const LAST: ColorSlot = ColorSlot::Content(u8::MAX);
}

/// The alpha marking a color that names a token.
const TOKEN: f32 = -1.0;

/// Whether `color` names a token rather than giving a color.
#[inline(always)]
pub fn is_token(color: Rgba) -> bool {
    color.a == TOKEN
}

/// A theme's colors, one a token, as straight linear RGBA.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Palette {
    colors: [Rgba; ColorToken::COUNT],
}

impl Palette {
    /// The light palette, the default theme's.
    pub fn light() -> Palette {
        Palette::from_srgb(LIGHT)
    }

    /// The dark palette, the default dark theme's.
    pub fn dark() -> Palette {
        Palette::from_srgb(DARK)
    }

    /// A palette from a theme's fourteen colors, as the prelude's
    /// `ColorPalette` holds them: sRGB `0xRRGGBBAA`, in token order.
    pub fn from_srgb(colors: [u32; 14]) -> Palette {
        Palette::from_base(colors.map(|c| Srgb::from_rgba32(c).into_linear_straight()))
    }

    /// A palette from a theme's fourteen colors, straight linear RGBA in
    /// token order; the rest follow from them.
    pub fn from_base(base: [Rgba; 14]) -> Palette {
        let mut colors = [Rgba::TRANSPARENT; ColorToken::COUNT];
        colors[..14].copy_from_slice(&base);
        let primary = base[ColorToken::Primary as usize];
        colors[ColorToken::PrimaryPressed as usize] = Rgba {
            r: primary.r * PRESSED,
            g: primary.g * PRESSED,
            b: primary.b * PRESSED,
            a: primary.a,
        };
        Palette { colors }
    }

    /// The color of `token`.
    #[inline]
    pub fn get(&self, token: ColorToken) -> Rgba {
        self.colors[token as usize]
    }

    /// `color` as this palette paints it: the color of the token it names,
    /// its alpha scaled, or `color` itself when it names none.
    #[inline]
    pub fn resolve(&self, color: Rgba) -> Rgba {
        match ColorToken::of(color) {
            Some((token, alpha)) => {
                let c = self.get(token);
                Rgba {
                    a: c.a * alpha,
                    ..c
                }
            }
            None => color,
        }
    }
}

impl Default for Palette {
    fn default() -> Self {
        Palette::light()
    }
}

/// How much of the primary color's linear light a press keeps.
const PRESSED: f32 = 0.65;

/// The default theme's colors, sRGB `0xRRGGBBAA` in token order.
pub const LIGHT: [u32; 14] = [
    0xffff_ffff, // background
    0x1b1f_24ff, // foreground
    0xf5f6_f8ff, // surface
    0x1b1f_24ff, // on_surface
    0x3b6c_f0ff, // primary
    0xffff_ffff, // on_primary
    0x2f5c_d6ff, // primary_hover
    0x8a4f_ffff, // accent
    0x6970_7eff, // muted
    0xd0d5_ddff, // outline
    0xd93a_3aff, // error
    0xffff_ffff, // on_error
    0x3b6c_f099, // focus_ring
    0x0000_0066, // scrim
];

/// The default dark theme's colors, sRGB `0xRRGGBBAA` in token order.
pub const DARK: [u32; 14] = [
    0x1a1c_21ff, // background
    0xe6e8_ebff, // foreground
    0x2a2d_33ff, // surface
    0xe6e8_ebff, // on_surface
    0x82b3_edff, // primary
    0x0e24_40ff, // on_primary
    0x91bf_f6ff, // primary_hover
    0xb391_ffff, // accent
    0x9aa1_acff, // muted
    0x454a_53ff, // outline
    0xff6b_6bff, // error
    0x1b1f_24ff, // on_error
    0x82b3_ed99, // focus_ring
    0x0000_0099, // scrim
];

/// A length of the theme, by its role: a step of its spacing scale or of
/// its radius scale.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(u8)]
pub enum LengthToken {
    SpacingXSmall,
    SpacingSmall,
    SpacingMedium,
    SpacingLarge,
    SpacingXLarge,
    RadiusSmall,
    RadiusMedium,
    RadiusLarge,
}

/// The bits of a quiet NaN marking an `f32` that names a [`LengthToken`]:
/// the token's index rides in the low byte. No length a layout computes is
/// a NaN, so no value given by value is mistaken for one.
const LENGTH_TAG: u32 = 0x7fe5_5a00;

impl LengthToken {
    /// How many tokens there are.
    pub const COUNT: usize = LengthToken::RadiusLarge as usize + 1;

    /// Every token, in order.
    pub const ALL: [LengthToken; LengthToken::COUNT] = [
        LengthToken::SpacingXSmall,
        LengthToken::SpacingSmall,
        LengthToken::SpacingMedium,
        LengthToken::SpacingLarge,
        LengthToken::SpacingXLarge,
        LengthToken::RadiusSmall,
        LengthToken::RadiusMedium,
        LengthToken::RadiusLarge,
    ];

    /// The length naming this token, for any gap, padding or radius a node
    /// takes. Pass it as it is: arithmetic on it is a NaN that names nothing.
    pub const fn dp(self) -> f32 {
        f32::from_bits(LENGTH_TAG | self as u32)
    }

    /// The four-edge inset naming this token on every edge.
    pub const fn inset(self) -> Inset {
        Inset::all(self.dp())
    }

    /// The token `length` names; `None` for a length given by value.
    #[inline]
    pub fn of(length: f32) -> Option<LengthToken> {
        let bits = length.to_bits();
        if bits & !0xff != LENGTH_TAG {
            return None;
        }
        LengthToken::ALL.get((bits & 0xff) as usize).copied()
    }

    /// What a node whose slot names this token redoes when its value moves.
    pub fn moves(self) -> DirtyClass {
        if self >= LengthToken::RadiusSmall {
            DirtyClass::PAINT
        } else {
            DirtyClass::MEASURE | DirtyClass::LAYOUT
        }
    }
}

/// A shadow of the theme, by its height.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(u8)]
pub enum ElevationToken {
    Low,
    Medium,
    High,
}

/// The alpha marking a shadow color that names an [`ElevationToken`].
const ELEVATION: f32 = -2.0;

impl ElevationToken {
    /// How many tokens there are.
    pub const COUNT: usize = ElevationToken::High as usize + 1;

    /// Every token, in order.
    pub const ALL: [ElevationToken; ElevationToken::COUNT] = [
        ElevationToken::Low,
        ElevationToken::Medium,
        ElevationToken::High,
    ];

    /// The shadow naming this token, for any shadow a node casts.
    pub const fn shadow(self) -> Shadow {
        Shadow {
            color: Rgba {
                r: 0.0,
                g: self as u8 as f32,
                b: 0.0,
                a: ELEVATION,
            },
            offset: Vec2 { x: 0.0, y: 0.0 },
            blur: 0.0,
            spread: 0.0,
            inset: false,
        }
    }

    /// The token `shadow` names; `None` for a shadow given by value.
    #[inline]
    pub fn of(shadow: &Shadow) -> Option<ElevationToken> {
        if shadow.color.a != ELEVATION {
            return None;
        }
        ElevationToken::ALL.get(shadow.color.g as usize).copied()
    }
}

/// A theme's type scale: the root size, the named steps as factors of it,
/// and the default family.
#[derive(Debug, Clone, PartialEq)]
pub struct TypographyScale {
    pub base_size: f32,
    pub caption: f32,
    pub title: f32,
    pub headline: f32,
    pub family: FontFamily,
}

impl Default for TypographyScale {
    fn default() -> Self {
        TypographyScale {
            base_size: 14.0,
            caption: 0.85,
            title: 1.25,
            headline: 1.6,
            family: FontFamily::SystemUi,
        }
    }
}

/// A theme's spacing steps, in dp.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SpacingScale {
    pub xsmall: f32,
    pub small: f32,
    pub medium: f32,
    pub large: f32,
    pub xlarge: f32,
}

impl Default for SpacingScale {
    fn default() -> Self {
        SpacingScale {
            xsmall: 2.0,
            small: 4.0,
            medium: 8.0,
            large: 16.0,
            xlarge: 24.0,
        }
    }
}

/// A theme's corner radii, in dp.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RadiusScale {
    pub small: f32,
    pub medium: f32,
    pub large: f32,
}

impl Default for RadiusScale {
    fn default() -> Self {
        RadiusScale {
            small: 4.0,
            medium: 8.0,
            large: 12.0,
        }
    }
}

/// A theme's shadows, by height.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ElevationScale {
    pub low: Shadow,
    pub medium: Shadow,
    pub high: Shadow,
}

impl Default for ElevationScale {
    fn default() -> Self {
        let shadow = |y: f32, blur: f32, alpha: u32| Shadow {
            color: Srgb::from_rgba32(alpha).into_linear_straight(),
            offset: Vec2 { x: 0.0, y },
            blur,
            spread: 0.0,
            inset: false,
        };
        ElevationScale {
            low: shadow(1.0, 2.0, 0x0000_0024),
            medium: shadow(2.0, 6.0, 0x0000_002e),
            high: shadow(6.0, 16.0, 0x0000_0038),
        }
    }
}

/// A theme's motion: three durations and the two curves controls ease with.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MotionScale {
    pub short: Duration,
    pub medium: Duration,
    pub long: Duration,
    pub standard: Easing,
    pub emphasized: Easing,
}

impl Default for MotionScale {
    fn default() -> Self {
        MotionScale {
            short: Duration::from_secs_f64(0.1),
            medium: Duration::from_secs_f64(0.2),
            long: Duration::from_secs_f64(0.35),
            standard: Easing::EASE_OUT,
            emphasized: Easing::EASE_IN_OUT,
        }
    }
}

/// A duration of the theme's motion.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MotionToken {
    Short,
    Medium,
    Long,
}

/// A curve of the theme's motion.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EasingToken {
    /// What arrives and settles.
    Standard,
    /// A move that tells something: slow at both ends.
    Emphasized,
}

impl MotionToken {
    /// A move over this duration following the theme's `easing`, both read
    /// from the theme as the move starts.
    pub const fn timing(self, easing: EasingToken) -> crate::animation::Timing {
        crate::animation::Timing {
            delay: Duration::ZERO,
            pace: crate::animation::Pace::Themed {
                duration: self,
                easing,
            },
            reduced: crate::animation::ReducedMotion::Instant,
        }
    }
}

impl MotionScale {
    /// The duration `token` names.
    pub fn duration(&self, token: MotionToken) -> Duration {
        match token {
            MotionToken::Short => self.short,
            MotionToken::Medium => self.medium,
            MotionToken::Long => self.long,
        }
    }

    /// The curve `token` names.
    pub fn easing(&self, token: EasingToken) -> Easing {
        match token {
            EasingToken::Standard => self.standard,
            EasingToken::Emphasized => self.emphasized,
        }
    }
}

/// Every token family a window's controls take, as the prelude's `Theme`
/// record holds them.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Theme {
    pub colors: Palette,
    pub typography: TypographyScale,
    pub spacing: SpacingScale,
    pub radius: RadiusScale,
    pub elevation: ElevationScale,
    pub motion: MotionScale,
}

impl Theme {
    /// The default light theme.
    pub fn light() -> Theme {
        Theme::default()
    }

    /// The default dark theme: the dark palette over the same scales.
    pub fn dark() -> Theme {
        Theme {
            colors: Palette::dark(),
            ..Theme::default()
        }
    }

    /// The value of each length token.
    fn lengths(&self) -> [f32; LengthToken::COUNT] {
        let (s, r) = (self.spacing, self.radius);
        [
            s.xsmall, s.small, s.medium, s.large, s.xlarge, r.small, r.medium, r.large,
        ]
    }

    /// The value of each elevation token.
    fn shadows(&self) -> [Shadow; ElevationToken::COUNT] {
        let e = self.elevation;
        [e.low, e.medium, e.high]
    }
}

/// Which of a node's lengths names a token.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum LengthSlot {
    /// A flex's or flow's gap, or a grid's column gap.
    Gap,
    /// A grid's row gap.
    RowGap,
    /// A flow's gap between lines.
    LineGap,
    /// An edge of its padding: left, top, right, bottom.
    Padding(u8),
    /// Its box's corner radius.
    Radius,
    /// The corner radius of one of its interaction boxes: resting, hover,
    /// pressed.
    Box(u8),
    /// One of its shadows, by position: an elevation token.
    Shadow(u8),
}

impl LengthSlot {
    const FIRST: LengthSlot = LengthSlot::Gap;
    const LAST: LengthSlot = LengthSlot::Shadow(u8::MAX);
}

/// The length and shadow tokens a store resolves, and the slots that name
/// them. Cold: a tree that names none keeps an empty map.
#[derive(Debug, Clone)]
pub(crate) struct Tokens {
    theme: Theme,
    lengths: [f32; LengthToken::COUNT],
    shadows: [Shadow; ElevationToken::COUNT],
    /// The token each slot names: a [`LengthToken`] or an
    /// [`ElevationToken`] by index.
    refs: BTreeMap<(u32, LengthSlot), u8>,
}

impl Default for Tokens {
    fn default() -> Self {
        Tokens::new()
    }
}

impl Tokens {
    pub(crate) fn new() -> Tokens {
        let theme = Theme::default();
        Tokens {
            lengths: theme.lengths(),
            shadows: theme.shadows(),
            theme,
            refs: BTreeMap::new(),
        }
    }

    /// Resolves `length`, the `slot` length of node slot `i`, remembering the
    /// token it names; a length given by value forgets the slot's token.
    #[inline]
    pub(crate) fn length(&mut self, i: usize, slot: LengthSlot, length: &mut f32) {
        match LengthToken::of(*length) {
            Some(token) => {
                self.refs.insert((i as u32, slot), token as u8);
                *length = self.lengths[token as usize];
            }
            None if !self.refs.is_empty() => {
                self.refs.remove(&(i as u32, slot));
            }
            None => {}
        }
    }

    /// [`length`](Self::length) on every edge of `inset`.
    pub(crate) fn inset(&mut self, i: usize, inset: &mut Inset) {
        for (side, edge) in [
            &mut inset.left,
            &mut inset.top,
            &mut inset.right,
            &mut inset.bottom,
        ]
        .into_iter()
        .enumerate()
        {
            self.length(i, LengthSlot::Padding(side as u8), edge);
        }
    }

    /// [`length`](Self::length) on the gaps and padding of a layout input.
    pub(crate) fn layout(&mut self, i: usize, input: &mut LayoutInput) {
        match input {
            LayoutInput::Flex { gap, padding, .. } => {
                self.length(i, LengthSlot::Gap, gap);
                self.inset(i, padding);
            }
            LayoutInput::Flow {
                gap,
                line_gap,
                padding,
                ..
            }
            | LayoutInput::Masonry {
                gap,
                line_gap,
                padding,
                ..
            } => {
                self.length(i, LengthSlot::Gap, gap);
                self.length(i, LengthSlot::LineGap, line_gap);
                self.inset(i, padding);
            }
            LayoutInput::Grid {
                column_gap,
                row_gap,
                padding,
                ..
            } => {
                self.length(i, LengthSlot::Gap, column_gap);
                self.length(i, LengthSlot::RowGap, row_gap);
                self.inset(i, padding);
            }
            LayoutInput::Stack { padding, .. } | LayoutInput::Absolute { padding, .. } => {
                self.inset(i, padding);
            }
            _ => {}
        }
    }

    /// Resolves the elevation tokens `shadows` name, remembering them.
    pub(crate) fn shadows(&mut self, i: usize, shadows: &mut [Shadow]) {
        for (n, shadow) in shadows.iter_mut().enumerate() {
            let slot = (i as u32, LengthSlot::Shadow(n.min(255) as u8));
            match ElevationToken::of(shadow) {
                Some(token) => {
                    self.refs.insert(slot, token as u8);
                    *shadow = self.shadows[token as usize];
                }
                None => {
                    self.refs.remove(&slot);
                }
            }
        }
        let past = (i as u32, LengthSlot::Shadow(shadows.len().min(255) as u8));
        let end = (i as u32, LengthSlot::LAST);
        let stale: Vec<_> = self.refs.range(past..=end).map(|(k, _)| *k).collect();
        for key in stale {
            self.refs.remove(&key);
        }
    }

    /// Forgets the tokens node slot `i` named, for a node taking the slot.
    pub(crate) fn forget(&mut self, i: usize) {
        if self.refs.is_empty() {
            return;
        }
        let span = (i as u32, LengthSlot::FIRST)..=(i as u32, LengthSlot::LAST);
        let named: Vec<_> = self.refs.range(span).map(|(k, _)| *k).collect();
        for key in named {
            self.refs.remove(&key);
        }
    }

    pub(crate) fn clear(&mut self) {
        self.refs.clear();
    }

    /// Whether no slot names a token.
    pub(crate) fn is_empty(&self) -> bool {
        self.refs.is_empty()
    }

    pub(crate) fn heap_bytes(&self) -> usize {
        self.refs.len() * size_of::<((u32, LengthSlot), u8)>()
    }
}

impl NodeStore {
    /// Whether no slot of the store names a length or shadow token.
    pub(crate) fn tokens_empty(&self) -> bool {
        self.tokens.is_empty()
    }

    /// The theme the store's controls take their tokens from.
    pub fn theme(&self) -> &Theme {
        &self.tokens.theme
    }

    /// The theme's motion, which a control reads as it starts an animation.
    pub fn theme_motion(&self) -> MotionScale {
        self.tokens.theme.motion
    }

    /// `timing` with the theme's motion read in.
    pub(crate) fn themed_timing(
        &self,
        timing: crate::animation::Timing,
    ) -> crate::animation::Timing {
        crate::animation::Timing {
            pace: timing.pace.resolved(&self.tokens.theme.motion),
            ..timing
        }
    }

    /// The value the store gives `token` now.
    pub fn length_token(&self, token: LengthToken) -> f32 {
        self.tokens.lengths[token as usize]
    }

    /// Takes every token family from `theme`. Only the slots whose token's
    /// value moved are rewritten, each marked with its own class: a spacing
    /// swap relayouts the nodes that read spacing, a radius or elevation swap
    /// repaints, colors repaint, typography re-measures the text.
    pub fn set_theme(&mut self, theme: &Theme) {
        self.set_palette(theme.colors);
        self.set_typography(theme.typography.base_size, theme.typography.family.clone());
        let lengths = theme.lengths();
        let shadows = theme.shadows();
        let was = (self.tokens.lengths, self.tokens.shadows);
        self.tokens.theme = theme.clone();
        if was == (lengths, shadows) {
            return;
        }
        self.tokens.lengths = lengths;
        self.tokens.shadows = shadows;
        let moved: Vec<(u32, LengthSlot, u8)> = self
            .tokens
            .refs
            .iter()
            .filter(|&(&(_, slot), &token)| match slot {
                LengthSlot::Shadow(_) => was.1[token as usize] != shadows[token as usize],
                _ => was.0[token as usize] != lengths[token as usize],
            })
            .map(|(&(i, slot), &token)| (i, slot, token))
            .collect();
        for (i, slot, token) in moved {
            let Some(id) = self.arena().live_id(i) else {
                continue;
            };
            match slot {
                LengthSlot::Shadow(n) => self.retoken_shadow(id, n, shadows[token as usize]),
                _ => self.retoken_length(id, slot, LengthToken::ALL[token as usize]),
            }
        }
    }

    /// Writes `token`'s value into `slot` of node `id`, marking what it moves.
    fn retoken_length(&mut self, id: NodeId, slot: LengthSlot, token: LengthToken) {
        let value = self.tokens.lengths[token as usize];
        let i = self.arena().slot(id);
        let changed = match slot {
            LengthSlot::Radius => std::mem::replace(&mut self.style_mut(i).radius, value) != value,
            LengthSlot::Box(k) => self.interaction_mut(i).is_some_and(|boxes| {
                let b: &mut BoxStyle = match k {
                    0 => &mut boxes.resting,
                    1 => &mut boxes.hover,
                    _ => &mut boxes.pressed,
                };
                std::mem::replace(&mut b.radius, value) != value
            }),
            LengthSlot::Padding(side) => {
                let write = |inset: &mut Inset| {
                    let edge = match side {
                        0 => &mut inset.left,
                        1 => &mut inset.top,
                        2 => &mut inset.right,
                        _ => &mut inset.bottom,
                    };
                    std::mem::replace(edge, value) != value
                };
                match self.layout_input_mut(id) {
                    LayoutInput::Flex { padding, .. }
                    | LayoutInput::Flow { padding, .. }
                    | LayoutInput::Masonry { padding, .. }
                    | LayoutInput::Grid { padding, .. }
                    | LayoutInput::Stack { padding, .. }
                    | LayoutInput::Absolute { padding, .. } => write(padding),
                    LayoutInput::Leaf { .. } => {
                        let mut inset = self.content_inset(id);
                        write(&mut inset) && self.content_insets.set(id.index(), inset)
                    }
                    _ => false,
                }
            }
            LengthSlot::Gap | LengthSlot::RowGap | LengthSlot::LineGap => {
                match (slot, self.layout_input_mut(id)) {
                    (LengthSlot::Gap, LayoutInput::Flex { gap, .. })
                    | (LengthSlot::Gap, LayoutInput::Flow { gap, .. })
                    | (LengthSlot::Gap, LayoutInput::Masonry { gap, .. })
                    | (
                        LengthSlot::Gap,
                        LayoutInput::Grid {
                            column_gap: gap, ..
                        },
                    )
                    | (LengthSlot::RowGap, LayoutInput::Grid { row_gap: gap, .. })
                    | (LengthSlot::LineGap, LayoutInput::Flow { line_gap: gap, .. })
                    | (LengthSlot::LineGap, LayoutInput::Masonry { line_gap: gap, .. }) => {
                        std::mem::replace(gap, value) != value
                    }
                    _ => false,
                }
            }
            LengthSlot::Shadow(_) => false,
        };
        if changed {
            self.mark_dirty(id, token.moves());
        }
    }

    /// Writes `shadow` as shadow `n` of node `id`, repainting it.
    fn retoken_shadow(&mut self, id: NodeId, n: u8, shadow: Shadow) {
        let mut shadows: Vec<Shadow> = self.shadows(id).to_vec();
        if let Some(at) = shadows.get_mut(n as usize)
            && *at != shadow
        {
            *at = shadow;
            self.write_shadows(id, &shadows);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// WCAG contrast of two `0xRRGGBBAA` colors.
    fn contrast(a: u32, b: u32) -> f32 {
        let luminance = |c: u32| {
            let [r, g, b] = [24, 16, 8].map(|shift| {
                let v = ((c >> shift) & 0xff) as f32 / 255.0;
                if v <= 0.04045 {
                    v / 12.92
                } else {
                    ((v + 0.055) / 1.055).powf(2.4)
                }
            });
            0.2126 * r + 0.7152 * g + 0.0722 * b
        };
        let (a, b) = (luminance(a), luminance(b));
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    #[test]
    fn a_length_token_survives_as_a_length_and_names_its_token() {
        for token in LengthToken::ALL {
            assert!(token.dp().is_nan());
            assert_eq!(LengthToken::of(token.dp()), Some(token));
        }
        assert_eq!(LengthToken::of(8.0), None);
        assert_eq!(LengthToken::of(f32::NAN), None);
        // Arithmetic on a token keeps its payload: a token resolves only
        // where it is written, never through a computed length.
        assert!((LengthToken::SpacingLarge.dp() + 1.0).is_nan());
        let low = ElevationToken::Low.shadow();
        assert_eq!(ElevationToken::of(&low), Some(ElevationToken::Low));
        assert_eq!(ElevationToken::of(&ElevationScale::default().low), None);
    }

    fn themed_tree() -> (NodeStore, [NodeId; 4]) {
        use crate::component::{BuildCx, FlexStyle, LeafStyle};
        use crate::layout::Sizing;
        let mut store = NodeStore::new();
        let mut ids = [None; 4];
        let root = {
            let mut cx = BuildCx::new(&mut store);
            cx.flex(
                FlexStyle {
                    gap: LengthToken::SpacingMedium.dp(),
                    padding: LengthToken::SpacingSmall.inset(),
                    ..FlexStyle::default()
                },
                |cx| {
                    let card = cx.leaf(LeafStyle {
                        size: Sizing::fixed(40.0, 20.0),
                        style: BoxStyle::solid(Rgba::new(1.0, 1.0, 1.0, 1.0))
                            .with_radius(LengthToken::RadiusMedium.dp()),
                    });
                    cx.shadow(card, ElevationToken::Low.shadow());
                    ids[1] = Some(card.id());
                    let plain = cx.leaf(LeafStyle {
                        size: Sizing::fixed(40.0, 20.0),
                        style: BoxStyle::solid(Rgba::new(0.0, 0.0, 1.0, 1.0)).with_radius(3.0),
                    });
                    ids[2] = Some(plain.id());
                },
            )
            .id()
        };
        ids[0] = Some(root);
        ids[3] = Some(root);
        store.layout(
            root,
            viso_render::Rect::new(0.0, 0.0, 200.0, 100.0),
            &mut Vec::new(),
        );
        store.clear_dirty();
        (store, ids.map(Option::unwrap))
    }

    #[test]
    fn tokens_resolve_on_write_to_the_themes_values() {
        let (store, [root, card, plain, _]) = themed_tree();
        let LayoutInput::Flex { gap, padding, .. } = store.layout_input(root) else {
            panic!("a flex");
        };
        assert_eq!((gap, padding.left), (8.0, 4.0));
        assert_eq!(store.style(card).radius, 8.0);
        assert_eq!(store.shadow(card), Some(ElevationScale::default().low));
        assert_eq!(store.style(plain).radius, 3.0);
    }

    #[test]
    fn a_density_swap_relayouts_only_what_reads_spacing() {
        let (mut store, [root, card, plain, _]) = themed_tree();
        let mut theme = Theme::light();
        theme.spacing.medium = 12.0;
        theme.spacing.small = 6.0;
        store.set_theme(&theme);
        assert!(store.dirty(root).contains(DirtyClass::LAYOUT));
        assert!(store.dirty(root).contains(DirtyClass::MEASURE));
        assert!(
            !store
                .dirty(card)
                .intersects(DirtyClass::MEASURE | DirtyClass::PAINT)
        );
        assert!(store.dirty(plain).is_empty());
        let LayoutInput::Flex { gap, padding, .. } = store.layout_input(root) else {
            panic!("a flex");
        };
        assert_eq!((gap, padding.top), (12.0, 6.0));
    }

    #[test]
    fn a_radius_or_elevation_swap_only_repaints_the_nodes_that_name_it() {
        let (mut store, [root, card, plain, _]) = themed_tree();
        let mut theme = Theme::light();
        theme.radius.medium = 10.0;
        theme.elevation.low.blur = 5.0;
        store.set_theme(&theme);
        assert_eq!(store.dirty(card), DirtyClass::PAINT);
        assert_eq!(store.style(card).radius, 10.0);
        assert_eq!(store.shadow(card).map(|s| s.blur), Some(5.0));
        assert!(
            !store
                .dirty(root)
                .intersects(DirtyClass::MEASURE | DirtyClass::LAYOUT)
        );
        assert!(store.dirty(plain).is_empty());
        // The same theme again changes nothing.
        store.clear_dirty();
        store.set_theme(&theme);
        assert!(store.dirty(card).is_empty());
    }

    #[test]
    fn a_length_given_by_value_forgets_its_token() {
        let (mut store, [root, ..]) = themed_tree();
        store.set_gap(root, 5.0);
        store.clear_dirty();
        let mut theme = Theme::light();
        theme.spacing.medium = 20.0;
        store.set_theme(&theme);
        let LayoutInput::Flex { gap, .. } = store.layout_input(root) else {
            panic!("a flex");
        };
        assert_eq!(gap, 5.0);
    }

    /// Text in either default theme reads at WCAG AA: 4.5 to 1 against
    /// what it sits on, muted text included.
    #[test]
    fn the_default_themes_text_reads_against_its_ground() {
        use ColorToken::*;
        let pairs = [
            (Background, Foreground),
            (Surface, OnSurface),
            (Primary, OnPrimary),
            (Error, OnError),
            (Background, Muted),
            (Surface, Muted),
        ];
        for (name, palette) in [("light", LIGHT), ("dark", DARK)] {
            for (ground, ink) in pairs {
                let ratio = contrast(palette[ground as usize], palette[ink as usize]);
                assert!(ratio >= 4.5, "{name} {ink:?} on {ground:?}: {ratio:.2}");
            }
        }
    }

    #[test]
    fn a_token_survives_as_a_color_and_resolves_with_its_alpha() {
        let half = ColorToken::Outline.alpha(0.5);
        assert!(is_token(half));
        assert_eq!(ColorToken::of(half), Some((ColorToken::Outline, 0.5)));
        let palette = Palette::light();
        let outline = palette.get(ColorToken::Outline);
        assert_eq!(
            palette.resolve(half),
            Rgba {
                a: outline.a * 0.5,
                ..outline
            }
        );
        let plain = Rgba::new(0.2, 0.3, 0.4, 1.0);
        assert!(!is_token(plain));
        assert_eq!(palette.resolve(plain), plain);
    }

    use crate::{
        BoxStyle, BuildCx, DirtyClass, InteractionStyle, LeafStyle, NodeStore, StateStore,
    };
    use crate::{Length, Sizing};

    fn leaf(style: BoxStyle) -> LeafStyle {
        LeafStyle {
            size: Sizing {
                width: Length::Fixed(10.0),
                height: Length::Fixed(10.0),
            },
            style,
        }
    }

    #[test]
    fn a_new_palette_repaints_what_named_tokens_and_marks_paint_only() {
        let mut store = NodeStore::new();
        let given = Rgba::new(0.2, 0.3, 0.4, 1.0);
        let (themed, plain, boxed) = {
            let mut cx = BuildCx::new(&mut store);
            let themed = cx.leaf(leaf(BoxStyle::solid(ColorToken::Primary.rgba())));
            let plain = cx.leaf(leaf(BoxStyle::solid(given)));
            let boxed = cx.leaf(leaf(BoxStyle::NONE));
            (themed.id(), plain.id(), boxed.id())
        };
        store.set_interaction_style(
            boxed,
            InteractionStyle {
                resting: BoxStyle::solid(ColorToken::Surface.rgba()),
                hover: BoxStyle::solid(ColorToken::OnSurface.alpha(0.1)),
                pressed: BoxStyle::solid(ColorToken::Outline.rgba()),
                pressed_cell: None,
                hover_cell: None,
            },
        );
        store.resolve_interaction_styles(&StateStore::new());
        let light = Palette::light();
        assert_eq!(store.style(themed).fill, light.get(ColorToken::Primary));
        assert_eq!(store.style(boxed).fill, light.get(ColorToken::Surface));
        store.clear_dirty();

        let dark = Palette::dark();
        store.set_palette(dark);
        assert_eq!(store.style(themed).fill, dark.get(ColorToken::Primary));
        assert_eq!(store.style(boxed).fill, dark.get(ColorToken::Surface));
        assert_eq!(
            store.style(plain).fill,
            given,
            "a color given by value stays"
        );
        for id in [themed, boxed] {
            assert_eq!(store.dirty(id), DirtyClass::PAINT);
        }
        assert!(store.dirty(plain).is_empty());
        // The boxes the cells choose between follow the palette too.
        store.mark_dirty(boxed, DirtyClass::STYLE);
        store.resolve_interaction_styles(&StateStore::new());
        assert_eq!(store.style(boxed).fill, dark.get(ColorToken::Surface));
    }

    /// A shaped text whose own color and whose span's ink and fill name
    /// tokens.
    fn rich_text() -> crate::Content {
        use crate::{InkRun, TextInk, TextMark};
        let rect = viso_render::Rect::new(0.0, 0.0, 4.0, 4.0);
        crate::Content::Text {
            ink: Some(Box::new(TextInk {
                runs: vec![InkRun {
                    end: 1,
                    color: Some(ColorToken::Primary.rgba()),
                }],
                fills: vec![TextMark {
                    rect,
                    color: Some(ColorToken::Outline.alpha(0.5)),
                }],
                ..TextInk::default()
            })),
            glyphs: Vec::new().into(),
            atlas: viso_render::TextureId::new(1),
            lane: viso_render::GlyphLane::CoverageA8,
            color_glyphs: Vec::new(),
            color_atlas: None,
            color: ColorToken::Foreground.rgba(),
            natural: crate::Vec2::new(4.0, 4.0),
            baseline: 0.0,
            shaped_at_width: None,
            width_use: crate::text_style::WidthUse::Ignored,
            min_content: 4.0,
            max_content: 4.0,
        }
    }

    /// The text's own color, its run's ink and its fill's color.
    fn inks(store: &NodeStore, id: crate::NodeId) -> [Rgba; 3] {
        let Some(crate::Content::Text {
            ink: Some(ink),
            color,
            ..
        }) = store.content_payload(id)
        else {
            panic!("a rich text");
        };
        [
            *color,
            ink.runs[0].color.unwrap(),
            ink.fills[0].color.unwrap(),
        ]
    }

    #[test]
    fn a_rich_text_s_span_inks_follow_the_palette() {
        let mut store = NodeStore::new();
        let node = BuildCx::new(&mut store).leaf(leaf(BoxStyle::NONE)).id();
        store.set_content_payload(node, rich_text());
        let expect = |palette: Palette| {
            [
                palette.get(ColorToken::Foreground),
                palette.get(ColorToken::Primary),
                palette.resolve(ColorToken::Outline.alpha(0.5)),
            ]
        };
        assert_eq!(inks(&store, node), expect(Palette::light()));
        store.clear_dirty();
        store.set_palette(Palette::dark());
        assert_eq!(inks(&store, node), expect(Palette::dark()));
        assert_eq!(store.dirty(node), DirtyClass::PAINT);
        // A reflowed run, shaped from the same tokens, draws resolved too.
        store.set_reflowed_content(node, rich_text());
        assert_eq!(inks(&store, node), expect(Palette::dark()));
    }

    #[test]
    fn a_color_given_over_a_token_keeps_out_of_the_theme() {
        let mut store = NodeStore::new();
        let node = BuildCx::new(&mut store)
            .leaf(leaf(BoxStyle::solid(ColorToken::Primary.rgba())))
            .id();
        // The token's own color, written back, stays the token's.
        let primary = store.palette().get(ColorToken::Primary);
        store.set_fill(node, primary);
        store.set_palette(Palette::dark());
        assert_eq!(
            store.style(node).fill,
            Palette::dark().get(ColorToken::Primary)
        );
        let given = Rgba::new(0.9, 0.1, 0.1, 1.0);
        store.set_fill(node, given);
        store.set_palette(Palette::light());
        assert_eq!(store.style(node).fill, given);
    }

    #[test]
    fn every_token_is_found_by_its_index() {
        for token in ColorToken::ALL {
            assert_eq!(ColorToken::of(token.rgba()), Some((token, 1.0)));
        }
    }
}
