//! `viso::shell`: the app beyond what its views draw, as they ask for it.
//! `set_window_title(t)` titles the window the view shows in;
//! `set_badge(n)`, `set_badge_label(s)` and `clear_badge()` put a badge on
//! the app's icon; `set_app_shortcuts(list)` offers actions beside it, each
//! an `AppShortcut::new(id, title)`, optionally `.subtitle(s)`, whose pick
//! a node hears as `on app_shortcut(e)`. `badge_supported()` and
//! `app_shortcuts_supported()` say whether the platform shows them.
//!
//! The title is an ask of the view's own window, noted on the
//! [`WindowAsks`] its host lends the VM; the badge and the shortcuts are
//! the app's, handed to the [`Shell`] the host installs.

use alloc::boxed::Box;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;

use crate::native::{NativeFunction, NativeLibrary, NativeType, NativeValue, SchemaTy};
use crate::value::{Fields, Value};

/// The path of [`AppShortcut`]'s type.
pub const APP_SHORTCUT_PATH: &str = "viso::shell::AppShortcut";

/// A badge on the app's icon: a count, or a short label.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Badge {
    Count(u32),
    Label(String),
}

/// An action offered beside the app's icon, as `.vs` builds it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppShortcut {
    /// What a node hears when it is picked.
    pub id: String,
    pub title: String,
    /// A second line where the platform shows one; empty for none.
    pub subtitle: String,
}

impl NativeValue for AppShortcut {
    const TY: SchemaTy = SchemaTy::Value(APP_SHORTCUT_PATH);

    fn from_value(value: &Value) -> Option<AppShortcut> {
        let Value::Agg(agg) = value else {
            return None;
        };
        let [id, title, subtitle] = &agg.fields[..] else {
            return None;
        };
        Some(AppShortcut {
            id: id.as_str()?.into(),
            title: title.as_str()?.into(),
            subtitle: subtitle.as_str()?.into(),
        })
    }

    fn into_value(self) -> Value {
        let text = |s: String| Value::Str(Rc::new(s.into()));
        Value::Agg(crate::Agg::new(
            0,
            Fields::from([text(self.id), text(self.title), text(self.subtitle)]),
        ))
    }
}

/// The host service the badge and shortcut natives reach, installed on a
/// [`Vm`](crate::Vm) as a `Box<dyn Shell>`.
pub trait Shell {
    /// Shows `badge` on the app's icon, or clears it with `None`.
    fn set_badge(&mut self, badge: Option<Badge>);

    /// Offers `shortcuts` beside the app's icon, in place of those offered.
    fn set_app_shortcuts(&mut self, shortcuts: Vec<AppShortcut>);

    /// Whether the platform shows a badge.
    fn badge_supported(&self) -> bool;

    /// Whether the platform offers the shortcuts.
    fn app_shortcuts_supported(&self) -> bool;
}

/// What a view's natives asked of the window it shows in since its host
/// last looked, lent to its VM.
#[derive(Debug, Clone, Default)]
pub struct WindowAsks {
    /// The title to show, the last one asked.
    pub title: Option<String>,
}

static APP_SHORTCUT_METHODS: [NativeFunction; 2] = [
    crate::native!(fn "new" |_cx, id: String, title: String| -> AppShortcut {
        Ok(AppShortcut { id, title, subtitle: String::new() })
    })
    .pure(),
    crate::native!(fn "subtitle" |_cx, this: AppShortcut, subtitle: String| -> AppShortcut {
        Ok(AppShortcut { subtitle, ..this })
    })
    .pure(),
];

/// The shell natives.
pub static SHELL: NativeLibrary = NativeLibrary {
    path: "viso::shell",
    version: 1,
    functions: &[
        crate::native!(action "set_window_title" |cx, title: String| -> () {
            cx.service::<WindowAsks>()?.title = Some(title);
            Ok(())
        }),
        // A count of zero or less clears the badge.
        crate::native!(action "set_badge" |cx, count: i64| -> () {
            let count = u32::try_from(count.max(0)).unwrap_or(u32::MAX);
            let badge = (count > 0).then_some(Badge::Count(count));
            cx.service::<Box<dyn Shell>>()?.set_badge(badge);
            Ok(())
        }),
        // An empty label clears the badge.
        crate::native!(action "set_badge_label" |cx, label: String| -> () {
            let badge = (!label.is_empty()).then_some(Badge::Label(label));
            cx.service::<Box<dyn Shell>>()?.set_badge(badge);
            Ok(())
        }),
        crate::native!(action "clear_badge" |cx| -> () {
            cx.service::<Box<dyn Shell>>()?.set_badge(None);
            Ok(())
        }),
        crate::native!(fn "badge_supported" |cx| -> bool {
            Ok(cx.service::<Box<dyn Shell>>().is_ok_and(|shell| shell.badge_supported()))
        }),
        crate::native!(action "set_app_shortcuts" |cx, shortcuts: Vec<AppShortcut>| -> () {
            cx.service::<Box<dyn Shell>>()?.set_app_shortcuts(shortcuts);
            Ok(())
        }),
        crate::native!(fn "app_shortcuts_supported" |cx| -> bool {
            Ok(cx
                .service::<Box<dyn Shell>>()
                .is_ok_and(|shell| shell.app_shortcuts_supported()))
        }),
    ],
    types: &[NativeType::value("AppShortcut", &APP_SHORTCUT_METHODS)],
    traits: &[],
    derives: &[],
    widgets: &[],
    session: None,
};
