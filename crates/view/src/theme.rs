//! The `theme` a view reads: a value of the prelude's `Theme` record, which
//! the state store publishes as the `theme` field of its environment. Setting
//! it raises that field's cell, so exactly the bindings that read `theme`
//! re-evaluate. A store without one publishes [`default_theme`].

use std::rc::Rc;

use viso_behavior::Value;
pub use viso_behavior::theme::{default_dark_theme, default_theme};
use viso_ui::adaptive::{AdaptiveEnv, ThemeValue};

use viso_ui::{
    Easing, ElevationScale, FontFamily, MotionScale, NodeStore, Palette, RadiusScale, SpacingScale,
    StateStore, Theme, TypographyScale,
};

use crate::text_style::family;

/// Makes `theme`, a value of the prelude's `Theme` record (such as
/// [`ViewHost::theme`](crate::ViewHost::theme) evaluates), the theme every
/// view over `states` reads, and its typography the root font size and the
/// default family of the text in `store`.
pub fn set_theme(states: &mut StateStore, store: &mut NodeStore, theme: Value) {
    store.set_theme(&rust_theme(&theme, store.theme()));
    states.set_theme(ThemeValue(Rc::new(theme)));
}

/// The token families of `theme`, a value of the prelude's `Theme` record;
/// a family of the wrong shape, which only a compiler bug makes, keeps
/// `was`'s.
pub fn rust_theme(theme: &Value, was: &Theme) -> Theme {
    let floats = |at: usize| -> Option<Vec<f32>> {
        let Value::Agg(family) = field(theme, at)? else {
            return None;
        };
        family
            .fields
            .iter()
            .map(|v| v.as_float().map(|f| f as f32))
            .collect()
    };
    let (base_size, family) = typography(theme);
    let scale = field(theme, 1);
    let step = |at: usize, or: f32| {
        scale
            .and_then(|s| field(s, at)?.as_float())
            .map_or(or, |v| v as f32)
    };
    let defaults = TypographyScale::default();
    let typography = TypographyScale {
        base_size,
        caption: step(1, defaults.caption),
        title: step(2, defaults.title),
        headline: step(3, defaults.headline),
        family,
    };
    let spacing = match floats(2).as_deref() {
        Some(&[xsmall, small, medium, large, xlarge]) => SpacingScale {
            xsmall,
            small,
            medium,
            large,
            xlarge,
        },
        _ => was.spacing,
    };
    let radius = match floats(3).as_deref() {
        Some(&[small, medium, large]) => RadiusScale {
            small,
            medium,
            large,
        },
        _ => was.radius,
    };
    let shadow = |at: usize| field(theme, 4).and_then(|e| crate::values::cast(field(e, at)?));
    let elevation = match (shadow(0), shadow(1), shadow(2)) {
        (Some(low), Some(medium), Some(high)) => ElevationScale { low, medium, high },
        _ => was.elevation,
    };
    let motion = field(theme, 5);
    let secs = |at: usize, or: std::time::Duration| {
        motion
            .and_then(|m| field(m, at)?.as_float())
            .filter(|s| s.is_finite() && *s >= 0.0)
            .map_or(or, std::time::Duration::from_secs_f64)
    };
    let easing = |at: usize, or: Easing| {
        motion
            .and_then(|m| field(m, at)?.as_int())
            .and_then(|tag| Easing::named(u32::try_from(tag).ok()?))
            .unwrap_or(or)
    };
    let m = was.motion;
    Theme {
        colors: palette(theme).unwrap_or(was.colors),
        typography,
        spacing,
        radius,
        elevation,
        motion: MotionScale {
            short: secs(0, m.short),
            medium: secs(1, m.medium),
            long: secs(2, m.long),
            standard: easing(3, m.standard),
            emphasized: easing(4, m.emphasized),
        },
    }
}

/// Field `at` of a record value.
fn field(value: &Value, at: usize) -> Option<&Value> {
    match value {
        Value::Agg(agg) => agg.fields.get(at),
        _ => None,
    }
}

/// The palette of a theme's `colors`, the controls' colors; `None` for a
/// value of the wrong shape, which only a compiler bug makes.
pub fn palette(theme: &Value) -> Option<Palette> {
    let Value::Agg(theme) = theme else {
        return None;
    };
    let Value::Agg(colors) = theme.fields.first()? else {
        return None;
    };
    let mut base = [viso_ui::Rgba::TRANSPARENT; 14];
    for (at, color) in base.iter_mut().zip(colors.fields.iter()) {
        *at = viso_ui::Rgba::from_packed(color.as_int()?);
    }
    (colors.fields.len() == 14).then(|| Palette::from_base(base))
}

/// A theme's `typography.base_size` and `typography.family`; a value of the
/// wrong shape, which only a compiler bug makes, reads the schema defaults.
fn typography(theme: &Value) -> (f32, FontFamily) {
    let scale = field(theme, 1);
    let base_size = scale
        .and_then(|scale| field(scale, 0)?.as_float())
        .map_or(14.0, |v| v as f32);
    let family = scale
        .and_then(|scale| field(scale, 4))
        .map_or(FontFamily::SystemUi, family);
    (base_size, family)
}

/// The theme `env` publishes.
pub(crate) fn current_theme(env: &AdaptiveEnv) -> Value {
    env.theme()
        .and_then(|theme| theme.0.downcast_ref::<Value>())
        .cloned()
        .unwrap_or_else(default_theme)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_default_themes_give_the_stores_their_default_palettes() {
        assert_eq!(palette(&default_theme()), Some(Palette::light()));
        assert_eq!(palette(&default_dark_theme()), Some(Palette::dark()));
        let was = Theme::light();
        assert_eq!(rust_theme(&default_theme(), &was), Theme::light());
        assert_eq!(rust_theme(&default_dark_theme(), &was), Theme::dark());
    }
}
