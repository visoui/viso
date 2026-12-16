//! The view handlers one input event runs commit as one transaction: when a
//! handler further along the event's bubble faults, the writes of the
//! handlers before it are undone too, and an event whose handlers all
//! commit keeps every write.

use std::time::Duration;

use viso::__test_support::{DrivenApp, drive_accessible};
use viso::platform::{Modifiers, PointerButtons, PointerPhase, RawEvent, RawPointer, WindowId};
use viso::prelude::*;

viso::component! {
    Ledger {
        state count = 0;
        state note = "none";
        state zero = 0;
        view {
            Column {
                Column {
                    width: 300dp;
                    height: 100dp;
                    // Hears the click after the text in it: it faults.
                    on click { count = count / zero; }
                    Text("Pay") {
                        width: 100dp;
                        height: 50dp;
                        on click { count += 1; note = "paid"; }
                    }
                }
                Column {
                    width: 300dp;
                    height: 100dp;
                    on click { count += 10; }
                    Text("Tip") {
                        width: 100dp;
                        height: 50dp;
                        on click { count += 1; note = "tipped"; }
                    }
                }
                Text("{count} {note}") { width: 300dp; height: 20dp; }
            }
        }
    }
}

struct App;

impl Application for App {
    fn new(cx: &mut AppCx) -> Self {
        cx.load_font(&include_bytes!("../../text/tests/fixtures/DejaVuSans-subset.ttf")[..]);
        App
    }

    fn build(&mut self, cx: &mut BuildCx<'_>) {
        Ledger::build(cx);
    }
}

fn pointer(y: f64, buttons: PointerButtons, phase: PointerPhase) -> RawEvent {
    RawEvent::Pointer(RawPointer::mouse(
        WindowId(1),
        20.0,
        y,
        buttons,
        Modifiers::default(),
        phase,
    ))
}

fn click_at(app: &mut DrivenApp<App>, y: f64) {
    app.step(
        [
            pointer(y, PointerButtons::PRIMARY, PointerPhase::Down),
            pointer(y, PointerButtons::PRIMARY, PointerPhase::Up),
        ],
        4,
    );
    app.settle(3);
}

#[test]
fn a_fault_later_in_the_bubble_undoes_the_writes_before_it() {
    let mut app = drive_accessible::<App>(Duration::from_millis(16));
    assert!(app.says("0 none"));
    click_at(&mut app, 150.0);
    assert!(app.says("11 tipped"));
    click_at(&mut app, 50.0);
    assert!(
        app.says("11 tipped"),
        "the text's writes go with the column's fault"
    );
    click_at(&mut app, 150.0);
    assert!(
        app.says("22 tipped"),
        "a later event commits: {:?}",
        app.published()
    );
}
