//! A theme's palette grown from one seed color, its text legible on every
//! surface it sits on.
//!
//! The seed's hue and chroma, read in OKLCH, tint every color: the
//! background, surfaces and lines are near-neutral tones of the hue, the
//! primary color keeps the seed's own character, the accent turns its hue a
//! sixth of the way round, and the error color is a red that leans toward
//! it. Each color is held inside the sRGB gamut by giving up chroma, never
//! lightness or hue.
//!
//! Contrast is then made sure, not hoped for: every text role is moved in
//! lightness, away from what it sits on, until it reaches WCAG AA — 4.5 to 1
//! against each surface it is drawn on ([`TEXT_PAIRS`]) — and the accent and
//! the focus ring reach 3 to 1 against the background, as a control's
//! boundary must. A seed too pale or too dark to keep its own lightness as
//! the primary color is darkened or lightened just enough.

use viso_render::Rgba;

use super::{ColorToken, PRESSED, Palette};
use crate::adaptive::ColorScheme;

/// The text roles and the colors each is drawn on: every pair a palette from
/// a seed holds at [`TEXT_CONTRAST`] or more.
pub const TEXT_PAIRS: [(ColorToken, ColorToken); 10] = [
    (ColorToken::Foreground, ColorToken::Background),
    (ColorToken::Foreground, ColorToken::Surface),
    (ColorToken::OnSurface, ColorToken::Surface),
    (ColorToken::Muted, ColorToken::Background),
    (ColorToken::Muted, ColorToken::Surface),
    (ColorToken::OnPrimary, ColorToken::Primary),
    (ColorToken::OnPrimary, ColorToken::PrimaryHover),
    (ColorToken::OnPrimary, ColorToken::PrimaryPressed),
    (ColorToken::OnError, ColorToken::Error),
    (ColorToken::Primary, ColorToken::Background),
];

/// The roles a control's boundary or a state is shown in, and what they sit
/// on: every pair a palette from a seed holds at [`UI_CONTRAST`] or more.
pub const UI_PAIRS: [(ColorToken, ColorToken); 3] = [
    (ColorToken::Accent, ColorToken::Background),
    (ColorToken::Error, ColorToken::Background),
    (ColorToken::Error, ColorToken::Surface),
];

/// WCAG AA for body text.
pub const TEXT_CONTRAST: f32 = 4.5;

/// WCAG AA for a control's boundary and large text.
pub const UI_CONTRAST: f32 = 3.0;

/// The relative luminance of a straight linear color, as WCAG reads it.
pub fn luminance(c: Rgba) -> f32 {
    0.2126 * c.r + 0.7152 * c.g + 0.0722 * c.b
}

/// The WCAG contrast ratio of two colors, from 1 (alike) to 21 (black on
/// white). A translucent `fg` is read over `bg`.
pub fn contrast_ratio(fg: Rgba, bg: Rgba) -> f32 {
    let fg = over(fg, bg);
    let (a, b) = (luminance(fg), luminance(bg));
    let (hi, lo) = if a > b { (a, b) } else { (b, a) };
    (hi + 0.05) / (lo + 0.05)
}

/// `fg` composited over opaque `bg`.
fn over(fg: Rgba, bg: Rgba) -> Rgba {
    let a = fg.a.clamp(0.0, 1.0);
    Rgba {
        r: fg.r * a + bg.r * (1.0 - a),
        g: fg.g * a + bg.g * (1.0 - a),
        b: fg.b * a + bg.b * (1.0 - a),
        a: 1.0,
    }
}

/// A color in OKLCH: lightness `0..=1`, chroma `0..` and hue in turns.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Lch {
    l: f32,
    c: f32,
    h: f32,
}

impl Lch {
    /// The OKLCH of a straight linear color.
    fn of(c: Rgba) -> Lch {
        let l = 0.412_221_46 * c.r + 0.536_332_55 * c.g + 0.051_445_995 * c.b;
        let m = 0.211_903_5 * c.r + 0.680_699_5 * c.g + 0.107_396_96 * c.b;
        let s = 0.088_302_46 * c.r + 0.281_718_85 * c.g + 0.629_978_7 * c.b;
        let (l, m, s) = (l.max(0.0).cbrt(), m.max(0.0).cbrt(), s.max(0.0).cbrt());
        let ll = 0.210_454_26 * l + 0.793_617_8 * m - 0.004_072_047 * s;
        let a = 1.977_998_5 * l - 2.428_592_2 * m + 0.450_593_7 * s;
        let b = 0.025_904_037 * l + 0.782_771_77 * m - 0.808_675_77 * s;
        let h = b.atan2(a) / core::f32::consts::TAU;
        Lch {
            l: ll,
            c: (a * a + b * b).sqrt(),
            h: h.rem_euclid(1.0),
        }
    }

    /// Its straight linear RGB, which may lie outside `0..=1`.
    fn rgb(self) -> [f32; 3] {
        let (sin, cos) = (self.h * core::f32::consts::TAU).sin_cos();
        let (a, b) = (self.c * cos, self.c * sin);
        let l = self.l + 0.396_337_78 * a + 0.215_803_76 * b;
        let m = self.l - 0.105_561_346 * a - 0.063_854_17 * b;
        let s = self.l - 0.089_484_18 * a - 1.291_485_5 * b;
        let (l, m, s) = (l * l * l, m * m * m, s * s * s);
        [
            4.076_741_7 * l - 3.307_711_6 * m + 0.230_969_94 * s,
            -1.268_438 * l + 2.609_757_4 * m - 0.341_319_38 * s,
            -0.004_196_086_3 * l - 0.703_418_6 * m + 1.707_614_7 * s,
        ]
    }

    /// The color, its chroma given up until it lies in the sRGB gamut.
    fn color(self) -> Rgba {
        let inside = |rgb: [f32; 3]| rgb.iter().all(|&v| (-1e-4..=1.0 + 1e-4).contains(&v));
        let l = self.l.clamp(0.0, 1.0);
        let mut at = Lch { l, ..self };
        if !inside(at.rgb()) {
            let (mut lo, mut hi) = (0.0f32, self.c);
            for _ in 0..20 {
                let mid = 0.5 * (lo + hi);
                if inside(Lch { c: mid, ..at }.rgb()) {
                    lo = mid;
                } else {
                    hi = mid;
                }
            }
            at.c = lo;
        }
        let [r, g, b] = at.rgb().map(|v| v.clamp(0.0, 1.0));
        Rgba { r, g, b, a: 1.0 }
    }

    /// This lightness of the same hue and chroma.
    fn at(self, l: f32) -> Lch {
        Lch { l, ..self }
    }
}

/// `fg` moved in lightness, away from `on`, until it holds `min` contrast
/// against each of `on`: the least move that does, toward black or white,
/// whichever reaches it (the further end when neither does).
fn legible(fg: Lch, on: &[Rgba], min: f32) -> Rgba {
    let holds = |c: Rgba| on.iter().all(|&bg| contrast_ratio(c, bg) >= min);
    let first = fg.color();
    if holds(first) {
        return first;
    }
    // Search each way for the nearest lightness that holds.
    let search = |toward: f32| -> Option<f32> {
        if !holds(fg.at(toward).color()) {
            return None;
        }
        let (mut near, mut far) = (fg.l, toward);
        for _ in 0..24 {
            let mid = 0.5 * (near + far);
            if holds(fg.at(mid).color()) {
                far = mid;
            } else {
                near = mid;
            }
        }
        Some(far)
    };
    match (search(0.0), search(1.0)) {
        (Some(dark), Some(light)) => {
            let l = if fg.l - dark <= light - fg.l {
                dark
            } else {
                light
            };
            fg.at(l).color()
        }
        (Some(l), None) | (None, Some(l)) => fg.at(l).color(),
        (None, None) => {
            let black = fg.at(0.0).color();
            let white = fg.at(1.0).color();
            let worst = |c: Rgba| {
                on.iter()
                    .map(|&bg| contrast_ratio(c, bg))
                    .fold(f32::INFINITY, f32::min)
            };
            if worst(black) >= worst(white) {
                black
            } else {
                white
            }
        }
    }
}

/// `c` with its alpha set to `a`.
fn with_alpha(c: Rgba, a: f32) -> Rgba {
    Rgba { a, ..c }
}

/// `c` with each channel's linear light scaled by `k`.
fn scaled(c: Rgba, k: f32) -> Rgba {
    Rgba {
        r: (c.r * k).min(1.0),
        g: (c.g * k).min(1.0),
        b: (c.b * k).min(1.0),
        a: c.a,
    }
}

impl Palette {
    /// A palette grown from `seed`, light or dark as `scheme` says, every
    /// text role holding WCAG AA against what it is drawn on. See the
    /// [module docs](self).
    pub fn from_seed(seed: Rgba, scheme: ColorScheme) -> Palette {
        let s = Lch::of(seed);
        // A grey seed tints nothing; a vivid one tints the neutrals a little.
        let tint = s.c.min(0.12);
        let neutral = |l: f32, share: f32| Lch {
            l,
            c: tint * share,
            h: s.h,
        };
        let dark = scheme == ColorScheme::Dark;
        let (background, surface, outline) = if dark {
            (
                neutral(0.18, 0.10),
                neutral(0.235, 0.12),
                neutral(0.38, 0.12),
            )
        } else {
            (
                neutral(0.995, 0.03),
                neutral(0.97, 0.06),
                neutral(0.87, 0.10),
            )
        };
        let (background, surface, outline) = (background.color(), surface.color(), outline.color());
        let text = if dark { 0.94 } else { 0.21 };
        let foreground = legible(neutral(text, 0.10), &[background, surface], TEXT_CONTRAST);
        let on_surface = foreground;
        let muted_l = if dark { 0.74 } else { 0.50 };
        let muted = legible(
            neutral(muted_l, 0.15),
            &[background, surface],
            TEXT_CONTRAST,
        );

        // The primary keeps the seed's lightness where its text holds, its
        // chroma where the gamut does.
        let primary_l = if dark {
            s.l.clamp(0.62, 0.86)
        } else {
            s.l.clamp(0.38, 0.62)
        };
        let primary_lch = Lch {
            l: primary_l,
            c: s.c.max(0.02),
            h: s.h,
        };
        let on_primary_lch = if dark {
            neutral(0.18, 0.2)
        } else {
            neutral(0.995, 0.02)
        };
        let on_primary = on_primary_lch.color();
        // Hover and press move away from the text the primary carries, so
        // they only gain contrast; the primary itself is made legible under
        // that text, on the background, and with room for its hover.
        let hover_step = if dark { 0.05 } else { -0.05 };
        let primary = legible(primary_lch, &[on_primary, background], TEXT_CONTRAST + 0.05);
        let primary_lch = Lch {
            l: Lch::of(primary).l,
            ..primary_lch
        };
        let primary_hover = legible(
            primary_lch.at(primary_lch.l + hover_step),
            &[on_primary],
            TEXT_CONTRAST,
        );
        let primary_pressed = if dark {
            legible(
                Lch::of(scaled(primary, 1.0 / PRESSED.sqrt())),
                &[on_primary],
                TEXT_CONTRAST,
            )
        } else {
            scaled(primary, PRESSED)
        };

        let accent = legible(
            Lch {
                l: primary_lch.l,
                c: s.c.max(0.08),
                h: (s.h + 1.0 / 6.0).rem_euclid(1.0),
            },
            &[background],
            UI_CONTRAST,
        );
        // Red, leaning a little toward the seed's hue.
        let red = 0.075;
        let lean = ((s.h - red + 0.5).rem_euclid(1.0) - 0.5).clamp(-0.03, 0.03);
        let on_error_lch = if dark {
            neutral(0.18, 0.1)
        } else {
            neutral(0.995, 0.02)
        };
        let on_error = on_error_lch.color();
        let error = legible(
            Lch {
                l: if dark { 0.70 } else { 0.55 },
                c: 0.19,
                h: red + lean * 0.3,
            },
            &[on_error, background, surface],
            TEXT_CONTRAST,
        );
        let focus_ring = with_alpha(
            legible(primary_lch, &[background], UI_CONTRAST),
            if dark { 0.7 } else { 0.6 },
        );
        let scrim = Rgba {
            r: 0.0,
            g: 0.0,
            b: 0.0,
            a: if dark { 0.6 } else { 0.4 },
        };
        let mut palette = Palette::from_base([
            background,
            foreground,
            surface,
            on_surface,
            primary,
            on_primary,
            primary_hover,
            accent,
            muted,
            outline,
            error,
            on_error,
            focus_ring,
            scrim,
        ]);
        palette.colors[ColorToken::PrimaryPressed as usize] = primary_pressed;
        palette
    }

    /// The least contrast among `pairs` (foreground, background) in this
    /// palette, and the pair that has it.
    pub fn least_contrast(
        &self,
        pairs: &[(ColorToken, ColorToken)],
    ) -> Option<(f32, (ColorToken, ColorToken))> {
        pairs
            .iter()
            .map(|&(fg, bg)| (contrast_ratio(self.get(fg), self.get(bg)), (fg, bg)))
            .min_by(|a, b| a.0.total_cmp(&b.0))
    }
}

impl super::Theme {
    /// The default scales, their colors grown from `seed` as
    /// [`Palette::from_seed`] grows them.
    pub fn from_seed(seed: Rgba, scheme: ColorScheme) -> super::Theme {
        super::Theme {
            colors: Palette::from_seed(seed, scheme),
            ..super::Theme::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use viso_math::Srgb;

    fn srgb(v: u32) -> Rgba {
        Srgb::from_rgba32(v).into_linear_straight()
    }

    #[test]
    fn contrast_reads_as_wcag_does() {
        let black = srgb(0x0000_00ff);
        let white = srgb(0xffff_ffff);
        assert!((contrast_ratio(black, white) - 21.0).abs() < 1e-3);
        assert_eq!(contrast_ratio(white, white), 1.0);
        // #767676 on white is the classic 4.54 grey.
        let grey = srgb(0x7676_76ff);
        assert!((contrast_ratio(grey, white) - 4.54).abs() < 0.02);
        // Translucent text reads over what it sits on.
        let faint = Rgba { a: 0.0, ..black };
        assert_eq!(contrast_ratio(faint, white), 1.0);
    }

    #[test]
    fn oklch_comes_back_as_it_went() {
        for c in [
            0x3b6c_f0ffu32,
            0xd93a_3aff,
            0x00ff_00ff,
            0x7f7f_7fff,
            0xffd7_00ff,
        ] {
            let rgb = srgb(c);
            let back = Lch::of(rgb).color();
            for (a, b) in [(rgb.r, back.r), (rgb.g, back.g), (rgb.b, back.b)] {
                assert!((a - b).abs() < 2e-3, "{c:08x}: {a} {b}");
            }
        }
    }

    /// Seeds round the hue circle at several lightnesses and chromas, and
    /// the hard ones: black, white, grey, pure yellow, pure blue.
    fn seeds() -> Vec<Rgba> {
        let mut out = vec![
            srgb(0x0000_00ff),
            srgb(0xffff_ffff),
            srgb(0x8080_80ff),
            srgb(0xffff_00ff),
            srgb(0x0000_ffff),
            srgb(0x00ff_ffff),
            srgb(0xff00_ffff),
        ];
        for i in 0..24 {
            for (l, c) in [(0.3, 0.1), (0.55, 0.2), (0.75, 0.15), (0.92, 0.06)] {
                out.push(
                    Lch {
                        l,
                        c,
                        h: i as f32 / 24.0,
                    }
                    .color(),
                );
            }
        }
        out
    }

    #[test]
    fn every_seed_gives_text_that_holds_aa_in_both_schemes() {
        for seed in seeds() {
            for scheme in [ColorScheme::Light, ColorScheme::Dark] {
                let p = Palette::from_seed(seed, scheme);
                let (least, pair) = p.least_contrast(&TEXT_PAIRS).unwrap();
                assert!(
                    least >= TEXT_CONTRAST,
                    "{seed:?} {scheme:?}: {pair:?} at {least}"
                );
                let (least, pair) = p.least_contrast(&UI_PAIRS).unwrap();
                assert!(
                    least >= UI_CONTRAST,
                    "{seed:?} {scheme:?}: {pair:?} at {least}"
                );
                let ring = contrast_ratio(
                    with_alpha(p.get(ColorToken::FocusRing), 1.0),
                    p.get(ColorToken::Background),
                );
                assert!(ring >= UI_CONTRAST, "{seed:?} {scheme:?}: ring at {ring}");
            }
        }
    }

    #[test]
    fn a_seed_keeps_its_hue_in_the_primary_and_tints_the_neutrals() {
        let seed = srgb(0x3b6c_f0ff);
        let p = Palette::from_seed(seed, ColorScheme::Light);
        let (a, b) = (Lch::of(seed), Lch::of(p.get(ColorToken::Primary)));
        assert!((a.h - b.h).abs() < 0.01, "{a:?} {b:?}");
        let bg = Lch::of(p.get(ColorToken::Background));
        assert!(bg.l > 0.98 && bg.c > 0.0 && bg.c < 0.01);
        let dark = Palette::from_seed(seed, ColorScheme::Dark);
        assert!(Lch::of(dark.get(ColorToken::Background)).l < 0.25);
        assert!(luminance(dark.get(ColorToken::Primary)) > luminance(p.get(ColorToken::Primary)));
    }

    #[test]
    fn a_theme_from_a_seed_keeps_the_default_scales() {
        let theme = super::super::Theme::from_seed(srgb(0x1f8a_70ff), ColorScheme::Dark);
        assert_eq!(theme.spacing, super::super::Theme::default().spacing);
        assert_eq!(
            theme.colors,
            Palette::from_seed(srgb(0x1f8a_70ff), ColorScheme::Dark)
        );
    }
}
