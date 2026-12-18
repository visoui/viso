//! Each system's look of a one-line confirmation and action sheet, drawn by
//! the software raster and held to its golden: iOS's alert and two-card
//! sheet, macOS's stacked card, Material's dialog, its bottom sheet on a
//! touch screen and its list in a card on a desktop.
#![cfg(feature = "headless")]

use std::path::PathBuf;
use std::time::Duration;

use viso::__test_support::{DrivenApp, GoldenImage, dialog_style, drive_accessible, golden};
use viso::platform::{KeyCode, Modifiers, RawEvent, RawKey};
use viso::prelude::*;
use viso::widgets::DialogStyle;

const TOL: u8 = 2;

struct App;

impl Application for App {
    fn new(cx: &mut AppCx) -> Self {
        cx.load_font(&include_bytes!("../../text/tests/fixtures/DejaVuSans-subset.ttf")[..]);
        App
    }

    fn build(&mut self, cx: &mut BuildCx<'_>) {
        viso::view!("fixtures/dialogs.vs")(cx);
    }
}

fn escape(app: &mut DrivenApp<App>) {
    let window = app.window_id_at(0);
    let raw = |pressed| {
        RawEvent::Key(RawKey {
            window,
            code: KeyCode::Escape,
            logical: KeyCode::Escape.us_char(),
            pressed,
            repeat: false,
            modifiers: Modifiers::default(),
        })
    };
    app.step([raw(true), raw(false)], 2);
    app.settle(40);
}

/// The window's pixels held to this platform's golden `name`: the looks'
/// bold and semibold text is of weights the loaded face lacks, drawn in the
/// platform's.
fn held(app: &DrivenApp<App>, name: &str) {
    let (w, h, bgra) = app.pixels().expect("the window has a surface");
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(format!("tests/golden/{name}.png"));
    golden::check_on_host(&path, &GoldenImage::from_bgra8(w, h, &bgra), TOL);
}

#[test]
fn every_look_draws_its_confirmation_and_action_sheet() {
    for (look, style) in [
        ("ios", DialogStyle::IOS),
        ("mac", DialogStyle::MAC),
        ("material", DialogStyle::MATERIAL_TOUCH),
        ("material-desktop", DialogStyle::MATERIAL),
    ] {
        dialog_style(Some(style));
        let mut app = drive_accessible::<App>(Duration::from_millis(16));
        assert!(app.click("Remove"));
        app.settle(40);
        // Material's dialog is the same on a desktop.
        if look != "material-desktop" {
            held(&app, &format!("dialog-{look}-confirm"));
        }
        escape(&mut app);
        assert!(
            app.says("said delete false"),
            "{look}: {:?}",
            app.published()
        );

        assert!(app.click("Photo"));
        app.settle(60);
        held(&app, &format!("dialog-{look}-sheet"));
        escape(&mut app);
        assert!(app.says("said picked -1"), "{look}: {:?}", app.published());
    }
    dialog_style(None);
}
