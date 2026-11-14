//! A `FocusScope` in a view the macro builds: while its bound `trap` holds,
//! the focus goes into it and Tab comes round among the nodes inside it.
#![cfg(feature = "headless")]

use std::time::Duration;

use viso::__test_support::{DrivenApp, drive_scripted};
use viso::platform::{
    KeyCode, Modifiers as RawModifiers, PointerButtons as RawButtons, PointerPhase as RawPhase,
    RawEvent, RawKey, RawPointer, WindowId,
};
use viso::prelude::*;
use viso::ui::{FlexStyle, NodeId, Sizing};

const STEP: Duration = Duration::from_millis(16);
const WIN: WindowId = WindowId(1);

viso::component! {
    Trapping {
        state trapped = false;
        view {
            Column {
                width: 200dp;
                height: 120dp;
                CheckBox { width: 200dp; height: 20dp; bind checked <=> trapped; }
                FocusScope {
                    trap: trapped;
                    CheckBox { width: 200dp; height: 20dp; }
                    CheckBox { width: 200dp; height: 20dp; }
                }
            }
        }
    }
}

struct Board;

impl Application for Board {
    fn new(_cx: &mut AppCx) -> Self {
        Board
    }

    fn window_config(&self) -> viso::ui::WindowConfig {
        viso::ui::WindowConfig {
            caption: false,
            ..Default::default()
        }
    }

    fn build(&mut self, cx: &mut BuildCx<'_>) {
        cx.flex(
            FlexStyle {
                size: Sizing::fill(),
                axis: viso::ui::Axis::Column,
                ..FlexStyle::default()
            },
            |cx| {
                let _ = Trapping::build(cx);
            },
        );
    }
}

fn redraw() -> RawEvent {
    RawEvent::RedrawRequested { window: WIN }
}

fn click(y: f64) -> [RawEvent; 4] {
    let mouse = |phase, buttons| {
        RawEvent::Pointer(RawPointer::mouse(
            WIN,
            20.0,
            y,
            buttons,
            RawModifiers::default(),
            phase,
        ))
    };
    [
        mouse(RawPhase::Down, RawButtons::PRIMARY),
        mouse(RawPhase::Up, RawButtons::NONE),
        redraw(),
        redraw(),
    ]
}

fn tab() -> [RawEvent; 3] {
    let key = |pressed| {
        RawEvent::Key(RawKey {
            window: WIN,
            code: KeyCode::Tab,
            logical: KeyCode::Tab.us_char(),
            pressed,
            repeat: false,
            modifiers: RawModifiers::default(),
        })
    };
    [key(true), key(false), redraw()]
}

fn run(script: &[RawEvent]) -> DrivenApp<Board> {
    let mut all = vec![redraw(), redraw()];
    all.extend_from_slice(script);
    all.extend([redraw(), redraw()]);
    drive_scripted::<Board>(all, STEP)
}

fn focused(script: &[RawEvent]) -> (Option<NodeId>, Option<NodeId>) {
    let app = run(script);
    (app.store().focused(), app.store().focus_scope())
}

#[test]
fn a_bound_trap_takes_the_focus_in_and_tab_comes_round_inside() {
    let (_, scope) = focused(&[]);
    assert_eq!(scope, None, "no trap until it is asked for");

    let trapped = click(10.0).to_vec();
    let (first, scope) = focused(&trapped);
    assert!(scope.is_some(), "the check traps the focus");
    assert!(first.is_some(), "the focus goes in");

    let once = [trapped.clone(), tab().to_vec()].concat();
    let (second, _) = focused(&once);
    assert!(second.is_some() && second != first, "Tab moves on inside");

    let twice = [once, tab().to_vec()].concat();
    let (round, scope) = focused(&twice);
    assert_eq!(round, first, "Tab comes round inside the scope");
    assert!(scope.is_some());
}
