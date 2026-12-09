//! The app in the desktop shell beyond its windows: its icon in the system
//! tray (Windows, Linux) or menu bar (macOS), with a tooltip and a menu; and
//! a badge on its icon in the dock or taskbar (or home screen, or installed
//! web app).
//!
//! Callable from anywhere on the app's thread — `Application::new`, a
//! handler, a task's continuation, `Application::on_menu_command`. Each call
//! records what to show and kicks the loop, which hands it to the platform
//! once the current callback returns; a later call before then replaces an
//! earlier one.
//!
//! ```no_run
//! use viso::prelude::*;
//! use viso::shell::{self, Tray, TrayEvent};
//!
//! struct App;
//!
//! impl Application for App {
//!     fn new(_cx: &mut AppCx) -> Self {
//!         if let Ok(icon) = shell::icon(&viso::ui::Asset::file("tray.png")) {
//!             shell::set_tray(Some(Tray {
//!                 tooltip: "Viso".into(),
//!                 menu: vec![Menu::item_plain("Open", MenuCommandId(1))],
//!                 ..Tray::new(icon)
//!             }));
//!         }
//!         App
//!     }
//!
//!     fn on_tray(&mut self, _cx: &mut EventCx<'_>, event: TrayEvent) {
//!         let _ = event;
//!     }
//! }
//! ```
//!
//! Picks of the tray menu reach `Application::on_menu_command`, as the
//! application menu's do; clicks on the icon reach `Application::on_tray`.
//!
//! A badge is a count or a short label: `shell::set_badge(Some(AppBadge::Count(3)))`
//! shows it, `None` clears it.
//!
//! With the `app-shortcuts` feature, `shell::set_app_shortcuts` offers
//! actions beside the app's icon, whose picks reach
//! `Application::on_app_shortcut`:
//!
//! ```ignore
//! shell::set_app_shortcuts(vec![
//!     AppShortcut::new("compose", "New message"),
//!     AppShortcut::new("inbox", "Inbox").subtitle("3 unread"),
//! ]);
//! ```

use std::cell::RefCell;

use viso_platform::LoopWaker;
pub use viso_platform::{AppBadge, AppShortcut, IconImage, Tray, TrayEvent};
pub use viso_render::asset::AssetError;
use viso_runtime::RuntimeCx;
use viso_ui::{Asset, AssetSource};

/// What the app asked the shell to show and the loop has not handed down
/// yet, and what this session's platform offers.
#[derive(Default)]
struct Asked {
    /// A tray to show (`Some(Some)`), to remove (`Some(None)`), or no change.
    tray: Option<Option<Tray>>,
    /// A badge to show or clear, or no change.
    badge: Option<Option<AppBadge>>,
    /// The shortcuts to offer, or no change.
    shortcuts: Option<Vec<AppShortcut>>,
    tray_supported: bool,
    badge_supported: bool,
    shortcuts_supported: bool,
    waker: Option<LoopWaker>,
}

thread_local! {
    static ASKED: RefCell<Asked> = RefCell::new(Asked::default());
}

/// Shows `tray` as the app's icon in the system tray or menu bar, replacing
/// the one shown; `None` removes it. Nothing shows where
/// [`tray_supported`] is false.
pub fn set_tray(tray: Option<Tray>) {
    ASKED.with(|asked| {
        let mut asked = asked.borrow_mut();
        asked.tray = Some(tray);
        if let Some(waker) = &asked.waker {
            waker.wake();
        }
    });
}

/// Shows `badge` over the app's icon in the dock or taskbar, replacing the
/// one shown; `None` (or a zero count) clears it.
///
/// - macOS: the Dock tile's badge label.
/// - Windows: an overlay icon on each window's taskbar button, the count
///   capped at `99+`.
/// - Linux: the launcher count docks read (`com.canonical.Unity.LauncherEntry`);
///   counts only, so a label shows only when it holds a number.
/// - iOS: the home-screen icon's count, numbers only. The system shows it
///   only once the user allowed the app's notifications with badges: ask for
///   notification authorization including the badge option first.
/// - Web: an installed app's icon (`navigator.setAppBadge`); a label that is
///   no number shows as a plain mark.
/// - Android: none ([`badge_supported`] is false); its launchers badge from
///   notifications.
pub fn set_badge(badge: Option<AppBadge>) {
    ASKED.with(|asked| {
        let mut asked = asked.borrow_mut();
        asked.badge = Some(badge);
        if let Some(waker) = &asked.waker {
            waker.wake();
        }
    });
}

/// Offers `shortcuts` beside the app's icon, in order, in place of those
/// offered; an empty list offers none. A pick reaches
/// `Application::on_app_shortcut` with the shortcut's id, starting the app
/// when it is not running. A shortcut whose id is not one
/// ([`AppShortcut::is_id`]) is left out.
///
/// - macOS: the Dock icon's menu, above the system's items; the icons show.
/// - Windows: the taskbar button's and Start menu's jump list, under
///   "Tasks"; the subtitle is the tooltip. An app with document types gets
///   their "Recent" category too.
/// - iOS: the home-screen icon's quick actions (the system shows four);
///   the subtitle shows, the icons do not.
/// - Android: the launcher icon's shortcuts (Android 7.1+; launchers show
///   four or five); the subtitle is the long label.
/// - Linux: none ([`app_shortcuts_supported`] is false); the desktop
///   entry's actions, from `[[package.shortcuts]]` in `Viso.toml`, reach
///   `on_app_shortcut` instead. Web: none.
///
/// The system keeps them between launches; set them as the app starts.
#[cfg(feature = "app-shortcuts")]
pub fn set_app_shortcuts(shortcuts: Vec<AppShortcut>) {
    ASKED.with(|asked| {
        let mut asked = asked.borrow_mut();
        asked.shortcuts = Some(
            shortcuts
                .into_iter()
                .filter(|s| AppShortcut::is_id(&s.id))
                .collect(),
        );
        if let Some(waker) = &asked.waker {
            waker.wake();
        }
    });
}

/// Whether the platform offers the shortcuts [`set_app_shortcuts`] sets:
/// on macOS, Windows, iOS and Android, yes; on Linux and the web, no.
#[cfg(feature = "app-shortcuts")]
pub fn app_shortcuts_supported() -> bool {
    ASKED.with(|asked| asked.borrow().shortcuts_supported)
}

/// Whether the platform shows a badge on the app's icon: on the desktop and
/// iOS, yes; on the web, where the browser has the Badging API; on Android,
/// no.
pub fn badge_supported() -> bool {
    ASKED.with(|asked| asked.borrow().badge_supported)
}

/// Whether the platform shows a tray icon: on the desktop, yes (on Linux,
/// where the desktop runs a StatusNotifier host); on phones and the web,
/// no.
pub fn tray_supported() -> bool {
    ASKED.with(|asked| asked.borrow().tray_supported)
}

/// The image `asset` holds, decoded now at its pixel size, as an icon.
///
/// # Errors
///
/// When the asset is not a raster image (an SVG, a video), is fetched from a
/// URL, or does not read or decode.
pub fn icon(asset: &Asset) -> Result<IconImage, AssetError> {
    let bytes = match &asset.source {
        AssetSource::Bytes(bytes) => bytes.clone(),
        AssetSource::File(path) => std::fs::read(path)
            .map(|bytes| viso_ui::AssetBytes::Shared(bytes.into()))
            .map_err(|e| AssetError::Decode(format!("`{}`: {e}", path.display())))?,
        AssetSource::Url(url) => {
            return Err(AssetError::Decode(format!(
                "`{url}` is fetched, and an icon is read at once"
            )));
        }
    };
    let image = viso_render::asset::decode_raster_asset(&bytes)?;
    let rgba = image
        .to_straight_rgba8()
        .ok_or_else(|| AssetError::Decode(format!("{image:?} does not hold its texels")))?;
    IconImage::from_rgba(image.width, image.height, rgba)
        .ok_or_else(|| AssetError::Decode(format!("{image:?} has no pixels")))
}

/// What the session showed in the shell, for the driver.
#[derive(Default)]
pub(crate) struct Shown {
    pub(crate) tray: Option<Tray>,
    pub(crate) badge: Option<AppBadge>,
    pub(crate) shortcuts: Vec<AppShortcut>,
}

/// Starts a session on this thread: forgets what an earlier one asked.
pub(crate) fn begin() {
    end();
}

/// Ends the session on this thread: forgets what it asked and the loop it
/// kicked.
pub(crate) fn end() {
    ASKED.with(|asked| *asked.borrow_mut() = Asked::default());
}

/// Tells calls on this thread what the session's platform offers and how
/// to kick its loop.
pub(crate) fn launch(cx: &RuntimeCx<'_>) {
    let caps = cx.capabilities();
    let waker = cx.loop_waker();
    ASKED.with(|asked| {
        let mut asked = asked.borrow_mut();
        asked.tray_supported = caps.tray;
        asked.badge_supported = caps.badge;
        asked.shortcuts_supported = caps.app_shortcuts;
        asked.waker = Some(waker);
    });
}

/// Tells the views what the session's platform shows, and has each ask of
/// theirs kick the loop, which hears it.
pub(crate) fn offer(cx: &RuntimeCx<'_>, views: &viso_view::HostShell) {
    let waker = cx.loop_waker();
    let shortcuts = cfg!(feature = "app-shortcuts") && cx.capabilities().app_shortcuts;
    views.offer(cx.capabilities().badge, shortcuts, move || waker.wake());
}

/// Takes what the views' `viso::shell` natives asked since the last call,
/// as if the app had asked it.
pub(crate) fn hear(views: &viso_view::HostShell) {
    use viso_behavior::shell::Badge;
    if let Some(badge) = views.take_badge() {
        set_badge(badge.map(|badge| match badge {
            Badge::Count(count) => AppBadge::Count(count),
            Badge::Label(label) => AppBadge::Label(label),
        }));
    }
    let Some(shortcuts) = views.take_app_shortcuts() else {
        return;
    };
    #[cfg(feature = "app-shortcuts")]
    set_app_shortcuts(
        shortcuts
            .into_iter()
            .map(|s| {
                let shortcut = AppShortcut::new(s.id, s.title);
                match s.subtitle.is_empty() {
                    true => shortcut,
                    false => shortcut.subtitle(s.subtitle),
                }
            })
            .collect(),
    );
    // Without the feature the platform is offered none.
    #[cfg(not(feature = "app-shortcuts"))]
    drop(shortcuts);
}

/// Hands what the app asked down to the platform, recording it in `shown`.
pub(crate) fn apply(cx: &mut RuntimeCx<'_>, shown: &mut Shown) {
    let (tray, badge, shortcuts) = ASKED.with(|asked| {
        let mut asked = asked.borrow_mut();
        (
            asked.tray.take(),
            asked.badge.take(),
            asked.shortcuts.take(),
        )
    });
    if let Some(tray) = tray
        && tray != shown.tray
    {
        cx.set_tray(tray.as_ref());
        shown.tray = tray;
    }
    // A zero count and an empty label show nothing, as `None` does.
    if let Some(badge) = badge.map(|b| b.filter(|b| b.text(false).is_some()))
        && badge != shown.badge
    {
        cx.set_badge(badge.as_ref());
        shown.badge = badge;
    }
    if let Some(shortcuts) = shortcuts
        && shortcuts != shown.shortcuts
    {
        cx.set_app_shortcuts(&shortcuts);
        shown.shortcuts = shortcuts;
    }
}
