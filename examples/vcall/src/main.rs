//! vcall: a messenger written in `.vs`, on made-up data.

use viso::prelude::*;

struct Vcall;

impl Application for Vcall {
    fn new(cx: &mut AppCx) -> Self {
        cx.use_packaged_fonts(viso::packaged_fonts!());
        Vcall
    }

    fn window_config(&self) -> WindowConfig {
        WindowConfig {
            title: "vcall".to_owned(),
            size: (1100.0, 720.0),
            ..WindowConfig::default()
        }
    }

    fn build(&mut self, cx: &mut BuildCx<'_>) {
        viso::view!("app.vs")(cx);
    }
}

fn main() {
    viso::run::<Vcall>();
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use viso::__test_support::{DrivenApp, drive_scripted_frames};
    use viso::platform::{
        Appearance, ColorScheme, Modifiers, PointerButtons, PointerPhase, RawEvent, RawPointer,
        RawText, WindowId,
    };
    use viso::ui::{NodeId, NodeStore};
    use viso_image::snapshot::{Image, compare};

    const STEP: Duration = Duration::from_millis(16);
    const WIN: WindowId = WindowId(1);

    fn redraw() -> RawEvent {
        RawEvent::RedrawRequested { window: WIN }
    }

    fn mouse(at: (f32, f32), buttons: PointerButtons, phase: PointerPhase) -> RawEvent {
        RawEvent::Pointer(RawPointer::mouse(
            WIN,
            f64::from(at.0),
            f64::from(at.1),
            buttons,
            Modifiers::default(),
            phase,
        ))
    }

    /// Frames for half a second: what a click opens settles.
    fn settle() -> Vec<RawEvent> {
        (0..32).flat_map(|_| [RawEvent::Wakeup, redraw()]).collect()
    }

    /// A window `width` by `height`, settled.
    fn sized(width: u32, height: u32) -> Vec<RawEvent> {
        let mut out = vec![RawEvent::Resized {
            window: WIN,
            width,
            height,
        }];
        out.extend(settle());
        out
    }

    /// A click at `at`, and frames for what it opens to settle.
    fn click(at: (f32, f32)) -> Vec<RawEvent> {
        let mut out = vec![
            mouse(at, PointerButtons::NONE, PointerPhase::Moved),
            mouse(at, PointerButtons::PRIMARY, PointerPhase::Down),
            redraw(),
            mouse(at, PointerButtons::PRIMARY, PointerPhase::Up),
        ];
        out.extend(settle());
        out
    }

    fn drive(script: &[RawEvent]) -> DrivenApp<super::Vcall> {
        drive_scripted_frames::<super::Vcall>(script.to_vec(), STEP, script.len() as u32 + 8)
    }

    /// The shown node under `id` labelled `label`.
    fn find(store: &NodeStore, id: NodeId, label: &str) -> Option<NodeId> {
        if store.hidden(id) {
            return None;
        }
        if store
            .semantics(id)
            .is_some_and(|s| s.label.as_deref() == Some(label))
        {
            return Some(id);
        }
        let kids: Vec<_> = store.arena().children(id).collect();
        kids.into_iter().find_map(|kid| find(store, kid, label))
    }

    fn shows(app: &DrivenApp<super::Vcall>, label: &str) -> bool {
        app.root()
            .is_some_and(|root| find(app.store(), root, label).is_some())
    }

    fn center_of(app: &DrivenApp<super::Vcall>, label: &str) -> (f32, f32) {
        let store = app.store();
        let node = find(store, app.root().expect("mounted"), label)
            .unwrap_or_else(|| panic!("nothing shown is labelled `{label}`"));
        let r = store.world(node);
        (r.x + r.w * 0.5, r.y + r.h * 0.5)
    }

    /// The script so far, then a click on what it shows labelled `label`.
    fn then_click(script: &mut Vec<RawEvent>, label: &str) {
        let at = center_of(&drive(script), label);
        script.extend(click(at));
    }

    /// The script so far, then `text` typed into the field labelled `label`.
    fn then_type(script: &mut Vec<RawEvent>, label: &str, text: &str) {
        then_click(script, label);
        script.push(RawEvent::Text(RawText {
            window: WIN,
            text: text.to_owned(),
        }));
        script.extend(settle());
    }

    fn png(app: &DrivenApp<super::Vcall>) -> Image {
        let (w, h, bgra) = app.pixels().expect("the window has a surface");
        Image::from_bgra8(w, h, &bgra)
    }

    /// With `VCALL_SHOTS` naming a directory, the app at each size class,
    /// light and dark, as PNGs there: one per scene, a scene being the
    /// labels clicked from launch. `VCALL_SCENE`, a comma-separated list,
    /// keeps only the scenes it names.
    #[test]
    fn screenshots() {
        let Some(dir) = std::env::var_os("VCALL_SHOTS") else {
            return;
        };
        let only = std::env::var("VCALL_SCENE").unwrap_or_default();
        let dir = std::path::Path::new(&dir);
        std::fs::create_dir_all(dir).unwrap();
        let dark = RawEvent::AppearanceChanged(Appearance {
            color_scheme: ColorScheme::Dark,
            ..Appearance::default()
        });
        let scenes: &[(&str, &[&str])] = &[
            ("chats", &[]),
            ("contacts", &["Contacts"]),
            ("card", &["Contacts", "Ben Carter"]),
            ("discover", &["Discover"]),
            ("moments", &["Discover", "Moments"]),
            ("me", &["Me"]),
        ];
        for (scene, labels) in scenes {
            if !only.is_empty() && !only.split(',').any(|name| name == *scene) {
                continue;
            }
            for (size, w, h) in [("wide", 1100, 720), ("medium", 720, 900), ("narrow", 400, 820)] {
                for scheme in ["light", "dark"] {
                    let mut script = if scheme == "dark" { vec![dark.clone()] } else { vec![] };
                    script.extend(sized(w, h));
                    for label in *labels {
                        then_click(&mut script, label);
                    }
                    let app = drive(&script);
                    let path = dir.join(format!("{scene}-{size}-{scheme}.png"));
                    std::fs::write(path, png(&app).to_png()).unwrap();
                }
            }
        }
    }
}
