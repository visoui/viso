//! The device's gamepads reach a running game through the frame loop: each
//! frame polls them, a pad's buttons and stick drive the game's actions and
//! move vector, a pad that goes away releases what it held,
//! `env.input.gamepad_available` follows the connections, and a system's
//! `kit.rumble`, `kit.force_*` and `kit.haptic` play on every pad
//! connected.

use std::cell::Cell;
use std::time::Duration;

use viso::prelude::*;
use viso::ui::NodeId;
use viso_behavior::Value;
use viso_game_view::game_session;
use viso_platform::backend::headless::HeadlessGamepads;
use viso_platform::{Force, GamepadButton, GamepadState, Haptic, HapticSpot, Rumble};

/// Runs the games this test starts in the frame, ticking on the frame that
/// sends the tick (`threaded_session.rs` covers a simulation thread).
fn inline() {
    viso_game_view::set_session_executor(Some(viso_game_view::SessionExecutor::Inline));
}

thread_local! {
    static ROOT: Cell<Option<NodeId>> = const { Cell::new(None) };
}

struct Game;

impl Application for Game {
    fn new(_cx: &mut AppCx) -> Self {
        Game
    }

    fn build(&mut self, cx: &mut BuildCx<'_>) {
        let root = viso::view!("fixtures/gamepad.vs")(cx).id();
        ROOT.with(|r| r.set(Some(root)));
    }
}

fn south(held: bool) -> GamepadState {
    let mut state = GamepadState::default();
    state.set(GamepadButton::South, held);
    state
}

fn run(pads: &HeadlessGamepads, frames: u32) -> viso::__test_support::DrivenApp<Game> {
    viso::__test_support::drive_gamepad_frames::<Game>(
        Vec::new(),
        pads.clone(),
        Duration::from_secs_f64(1.0 / 60.0),
        frames,
    )
}

fn state(app: &viso::__test_support::DrivenApp<Game>, name: &str) -> Option<Value> {
    let root = ROOT.with(Cell::get).expect("built");
    let session = game_session(app.store(), root).expect("the view runs its game");
    let session = session.borrow();
    session.state("Pad", name)
}

#[test]
fn a_pad_presses_the_games_actions_and_moves_it() {
    inline();
    let pads = HeadlessGamepads::default();
    let pad = pads.connect("Test Pad");
    pads.set(pad, south(true));
    pads.set(pad, south(false));
    pads.set(
        pad,
        GamepadState {
            left_stick: [1.0, 0.0],
            ..GamepadState::default()
        },
    );
    pads.idle();
    pads.idle();
    pads.set(
        pad,
        GamepadState {
            left_stick: [0.05, 0.0],
            ..GamepadState::default()
        },
    );
    let app = run(&pads, 12);
    assert_eq!(pads.pending(), 0, "one step a frame");
    assert_eq!(state(&app, "jumps"), Some(Value::Int(1)));
    assert_eq!(state(&app, "landings"), Some(Value::Int(1)));
    assert_eq!(
        state(&app, "right"),
        Some(Value::Int(3)),
        "the stick held right for three ticks, then rested"
    );
    assert!(app.states().env().environment().input.gamepad_available);
    let rumble = Rumble {
        strong: 1.0,
        weak: 0.5,
        duration: Duration::from_secs_f32(0.2),
    };
    assert_eq!(
        pads.rumbles(),
        [(pads.id(pad).expect("connected"), rumble)],
        "the jump's rumble, once"
    );
    let id = pads.id(pad).expect("connected");
    assert_eq!(
        pads.forces(),
        [(
            id,
            Force::Spring {
                centre: 0.0,
                stiffness: 0.5
            }
        )],
        "the landing's spring, once"
    );
    let haptic = |spot, intensity, sharpness, seconds| Haptic {
        spot,
        intensity,
        sharpness,
        duration: Duration::from_secs_f32(seconds),
    };
    assert_eq!(
        pads.haptics(),
        [
            (id, haptic(HapticSpot::LeftTrigger, 0.4, 0.1, 0.1)),
            (id, haptic(HapticSpot::RightTrigger, 1.0, 1.0, 0.0)),
        ],
        "a haptic at each trigger, held to full"
    );
}

#[test]
fn a_pad_that_goes_away_releases_what_it_held_and_is_no_longer_available() {
    inline();
    let pads = HeadlessGamepads::default();
    let first = pads.connect("First");
    let second = pads.connect("Second");
    pads.set(first, south(true));
    pads.set(second, south(true));
    pads.disconnect(first);
    pads.idle();
    pads.disconnect(second);
    let app = run(&pads, 12);
    assert_eq!(
        state(&app, "jumps"),
        Some(Value::Int(1)),
        "both pads hold one action"
    );
    assert_eq!(
        state(&app, "landings"),
        Some(Value::Int(1)),
        "released only when the last pad holding it went"
    );
    assert!(!app.states().env().environment().input.gamepad_available);
    let rumbled: Vec<_> = pads.rumbles().into_iter().map(|(id, _)| id).collect();
    assert_eq!(rumbled.len(), 2, "the jump rumbles both pads: {rumbled:?}");
    assert_ne!(rumbled[0], rumbled[1]);
}
