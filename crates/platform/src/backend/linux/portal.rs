//! System appearance, the text scale included, from the XDG desktop
//! portal's Settings interface over
//! the session bus. A background thread owns the D-Bus connection, reads the
//! initial values and then follows `SettingChanged`, waking the event loop
//! with each new [`Appearance`].

use std::sync::mpsc;
use std::time::Duration;

use super::translate;
use super::{Wake, Waker};
use crate::dbus::{Connection, Match, Value};
use crate::event::Appearance;

const PORTAL: &str = "org.freedesktop.portal.Desktop";
const PORTAL_PATH: &str = "/org/freedesktop/portal/desktop";
const SETTINGS: &str = "org.freedesktop.portal.Settings";
const APPEARANCE: &str = "org.freedesktop.appearance";
const GNOME_INTERFACE: &str = "org.gnome.desktop.interface";
const GNOME_MOUSE: &str = "org.gnome.desktop.peripherals.mouse";
const KDE_GLOBALS: &str = "org.kde.kdeglobals.KDE";

/// How long startup waits for the portal's first answer before painting
/// with the default appearance (the thread keeps going and reports later).
const FIRST_READ_BUDGET: Duration = Duration::from_millis(250);

/// Start following the portal; returns the appearance to start with.
pub(crate) fn spawn(waker: Waker) -> Appearance {
    let (first_tx, first_rx) = mpsc::sync_channel(1);
    let spawned = std::thread::Builder::new()
        .name("viso-portal".into())
        .spawn(move || follow(&waker, &first_tx));
    if spawned.is_err() {
        return Appearance::default();
    }
    first_rx.recv_timeout(FIRST_READ_BUDGET).unwrap_or_default()
}

fn follow(waker: &Waker, first: &mpsc::SyncSender<Appearance>) {
    let Ok(bus) = Connection::session() else {
        let _ = first.send(Appearance::default());
        return;
    };
    let settings = Settings { bus };
    // Subscribe before the first read so no change slips between them.
    let changes = settings
        .bus
        .subscribe(Match {
            path: Some(PORTAL_PATH.into()),
            interface: Some(SETTINGS.into()),
            member: Some("SettingChanged".into()),
            ..Match::default()
        })
        .ok();
    let mut current = settings.read();
    if first.try_send(current).is_err() {
        // Startup stopped waiting: deliver the value as a change instead.
        waker.send(Wake::Appearance(current));
    }
    let Some(changes) = changes else { return };
    for message in changes {
        let Some(namespace) = message.body.first().and_then(Value::as_str) else {
            continue;
        };
        if ![APPEARANCE, GNOME_INTERFACE, GNOME_MOUSE, KDE_GLOBALS].contains(&namespace) {
            continue;
        }
        let next = settings.read();
        if next != current {
            current = next;
            if !waker.send(Wake::Appearance(next)) {
                return;
            }
        }
    }
}

struct Settings {
    bus: Connection,
}

impl Settings {
    fn read(&self) -> Appearance {
        translate::portal_appearance(
            self.value(APPEARANCE, "color-scheme")
                .and_then(|v| v.as_u32()),
            self.value(APPEARANCE, "contrast").and_then(|v| v.as_u32()),
            self.value(GNOME_INTERFACE, "enable-animations")
                .and_then(|v| v.as_bool()),
            self.value(GNOME_INTERFACE, "text-scaling-factor")
                .and_then(|v| v.as_f64()),
            self.value(GNOME_INTERFACE, "overlay-scrolling")
                .and_then(|v| v.as_bool()),
            self.value(APPEARANCE, "accent-color").and_then(|v| {
                let [r, g, b] = v.items()? else { return None };
                Some((r.as_f64()?, g.as_f64()?, b.as_f64()?))
            }),
            self.value(GNOME_MOUSE, "double-click")
                .and_then(|v| v.as_i32())
                .or_else(|| {
                    self.value(KDE_GLOBALS, "DoubleClickInterval")
                        .and_then(|v| v.as_i32())
                }),
        )
    }

    /// One setting: `ReadOne` where the portal has it (version 2), else the
    /// original `Read`, which wraps the value in an extra variant.
    fn value(&self, namespace: &str, key: &str) -> Option<Value> {
        let args = || vec![Value::str(namespace), Value::str(key)];
        self.bus
            .call(Some(PORTAL), PORTAL_PATH, Some(SETTINGS), "ReadOne", args())
            .or_else(|_| {
                self.bus
                    .call(Some(PORTAL), PORTAL_PATH, Some(SETTINGS), "Read", args())
            })
            .ok()?
            .into_iter()
            .next()
            .map(|v| v.unwrapped().clone())
    }
}
