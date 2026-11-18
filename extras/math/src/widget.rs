//! The [`Math`] component, a formula drawn as one node, and [`LatexMath`],
//! which sets a document's formulas.

use viso_ui::{BuildCx, Component, Handle, Rgba, Role, Semantics, Sizing};
use viso_widgets::{MathTypesetter, TypesetMath};

use crate::font::MathFont;
use crate::typeset::{MathStyle, math_box};

/// A formula drawn as one node: sized to it, aligning on its baseline, read
/// aloud as words. Construct one with [`math`].
///
/// Invalidation: none of its own; it is laid out and drawn when built, and
/// the same formula built again reuses what was made.
#[derive(Debug, Clone)]
pub struct Math {
    source: String,
    style: MathStyle,
    font: Option<MathFont>,
    label: Option<String>,
}

/// A formula of LaTeX math `source` (without its `$` delimiters), set
/// inline at 16 dp in black.
///
/// ```
/// use viso_latex::math;
/// let formula = math(r"\frac{-b \pm \sqrt{b^2-4ac}}{2a}").display().font_size(20.0);
/// # let _ = formula;
/// ```
pub fn math(source: impl Into<String>) -> Math {
    Math {
        source: source.into(),
        style: MathStyle::default(),
        font: None,
        label: None,
    }
}

impl Math {
    /// Set it displayed, as `$$…$$` is.
    pub fn display(mut self) -> Self {
        self.style.display = true;
        self
    }

    pub fn font_size(mut self, size: f32) -> Self {
        self.style.size = size;
        self
    }

    pub fn color(mut self, color: Rgba) -> Self {
        self.style.color = color;
        self
    }

    /// Set it in `font` rather than the one built in.
    pub fn font(mut self, font: &MathFont) -> Self {
        self.font = Some(font.clone());
        self
    }

    /// What assistive technology reads for it, in place of its words.
    pub fn label(mut self, label: impl Into<String>) -> Self {
        self.label = Some(label.into());
        self
    }

    /// Build the formula into `cx` and return its node.
    pub fn build_node(&self, cx: &mut BuildCx<'_>) -> Handle {
        let font = match &self.font {
            Some(font) => font,
            None => default_font(),
        };
        let made = math_box(&self.source, font, self.style);
        let drawing = made.drawing.clone().with_baseline(made.ascent);
        let node = cx.drawing(Sizing::fixed(made.width, made.height()), drawing);
        let label = self
            .label
            .clone()
            .unwrap_or_else(|| made.speech.to_string());
        cx.semantics(node, Semantics::role(Role::Label).with_label(label))
    }
}

impl Component for Math {
    fn build(&self, cx: &mut BuildCx<'_>) {
        self.build_node(cx);
    }
}

#[cfg(feature = "font")]
fn default_font() -> &'static MathFont {
    MathFont::bundled()
}

#[cfg(not(feature = "font"))]
fn default_font() -> &'static MathFont {
    panic!("viso-latex built without its font: give each formula one with `Math::font`")
}

/// Sets a document's math in a math font: hand one to
/// [`Document::math`](viso_widgets::Document::math).
///
/// ```
/// use viso_latex::LatexMath;
/// use viso_widgets::markdown;
///
/// let doc = markdown("Euler: $e^{i\\pi} + 1 = 0$.").math(LatexMath::new());
/// # let _ = doc;
/// ```
#[derive(Debug, Clone)]
pub struct LatexMath {
    font: MathFont,
    scale: f32,
}

/// How much larger than its text a formula is set by default: Computer
/// Modern's x-height is small beside an interface face's, so its letters
/// match theirs a tenth up.
const SCALE: f32 = 1.1;

impl LatexMath {
    /// Set formulas in the font built in.
    #[cfg(feature = "font")]
    pub fn new() -> Self {
        LatexMath::with_font(MathFont::bundled().clone())
    }

    /// Set formulas in `font`.
    pub fn with_font(font: MathFont) -> Self {
        LatexMath { font, scale: SCALE }
    }

    /// Set formulas `scale` times the text's size.
    pub fn scale(mut self, scale: f32) -> Self {
        self.scale = scale;
        self
    }
}

#[cfg(feature = "font")]
impl Default for LatexMath {
    fn default() -> Self {
        LatexMath::new()
    }
}

impl MathTypesetter for LatexMath {
    fn typeset(
        &self,
        source: &str,
        display: bool,
        font_size: f32,
        color: Rgba,
    ) -> Option<TypesetMath> {
        if source.trim().is_empty() {
            return None;
        }
        let style = MathStyle {
            size: font_size * self.scale,
            display,
            color,
        };
        let made = math_box(source, &self.font, style);
        Some(TypesetMath {
            inline: made.inline_box(),
            spoken: made.speech.to_string(),
        })
    }
}
