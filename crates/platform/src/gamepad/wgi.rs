//! Racing wheels on Windows: `Windows.Gaming.Input`, beside XInput (which
//! reads a wheel as a pad, if at all, and pushes no force). Each
//! `RacingWheel` is a pad of its own, read once a poll; the wheels added
//! and removed are watched and the list read again only then. Its force
//! feedback motor gets a constant force, a spring and a damper loaded once
//! at connection; a force sets one's parameters and starts it, stopping
//! the others.

use super::{Force, GamepadAxis, GamepadButton, GamepadState};

/// `RacingWheelButtons`' bits.
const PREVIOUS_GEAR: u32 = 1;
const NEXT_GEAR: u32 = 2;
const DPAD: [(u32, GamepadButton); 4] = [
    (4, GamepadButton::DpadUp),
    (8, GamepadButton::DpadDown),
    (16, GamepadButton::DpadLeft),
    (32, GamepadButton::DpadRight),
];
/// `Button1`; `Button16` is fifteen bits up.
const BUTTON1: u32 = 64;

/// The standard buttons a wheel's first eight stand in for, as a
/// joystick's do.
const BY_NUMBER: [GamepadButton; 8] = [
    GamepadButton::South,
    GamepadButton::East,
    GamepadButton::West,
    GamepadButton::North,
    GamepadButton::LeftShoulder,
    GamepadButton::RightShoulder,
    GamepadButton::Select,
    GamepadButton::Start,
];

/// A `RacingWheelReading`: the wheel (`-1` full left to `1` full right),
/// the pedals (`0` up to `1` down) and the buttons' bits.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(crate) struct Reading {
    pub wheel: f64,
    pub throttle: f64,
    pub brake: f64,
    pub clutch: f64,
    pub buttons: u32,
}

/// `r` in the standard layout: the wheel the left stick, the throttle the
/// right trigger and the brake the left; buttons 1 to 16 numbered from 0,
/// the first eight standing in for the standard ones, the gear paddles for
/// the shoulders.
pub(crate) fn state(r: &Reading) -> GamepadState {
    let mut s = GamepadState::default();
    let (turn, gas, brake) = (r.wheel as f32, r.throttle as f32, r.brake as f32);
    s.axes[GamepadAxis::Steering as usize] = turn;
    s.axes[GamepadAxis::Gas as usize] = gas;
    s.axes[GamepadAxis::Brake as usize] = brake;
    s.axes[GamepadAxis::Clutch as usize] = r.clutch as f32;
    s.left_stick = [turn, 0.0];
    s.right_trigger = gas;
    s.left_trigger = brake;
    for n in 0..16 {
        if r.buttons & (BUTTON1 << n) != 0 {
            s.numbered |= 1 << n;
            if let Some(&b) = BY_NUMBER.get(n) {
                s.set(b, true);
            }
        }
    }
    if r.buttons & PREVIOUS_GEAR != 0 {
        s.set(GamepadButton::LeftShoulder, true);
    }
    if r.buttons & NEXT_GEAR != 0 {
        s.set(GamepadButton::RightShoulder, true);
    }
    for (bit, b) in DPAD {
        if r.buttons & bit != 0 {
            s.set(b, true);
        }
    }
    s
}

/// What a force sets on a wheel's motor.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Effect {
    /// The constant force along `x` (right is positive), for `duration`
    /// hundreds of nanoseconds.
    Constant { x: f32, duration: i64 },
    /// The spring (`damper` false) or damper, its coefficient both ways
    /// and its bias (the spring's centre).
    Condition {
        damper: bool,
        coefficient: f32,
        bias: f32,
    },
    /// Every effect stopped.
    Stop,
}

/// What `force` (clamped) sets.
pub(crate) fn effect(force: Force) -> Effect {
    match force.clamped() {
        Force::Constant { level, duration } => Effect::Constant {
            x: level,
            duration: i64::try_from(duration.as_nanos() / 100).unwrap_or(i64::MAX),
        },
        Force::Spring { centre, stiffness } => Effect::Condition {
            damper: false,
            coefficient: stiffness,
            bias: centre,
        },
        Force::Damper { strength } => Effect::Condition {
            damper: true,
            coefficient: strength,
            bias: 0.0,
        },
        Force::Stop => Effect::Stop,
    }
}

#[cfg(target_os = "windows")]
pub(crate) use native::Wheels;

#[cfg(target_os = "windows")]
mod native {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    use windows::Foundation::{EventHandler, TimeSpan};
    use windows::Gaming::Input::ForceFeedback::{
        ConditionForceEffect, ConditionForceEffectKind, ConstantForceEffect,
        ForceFeedbackLoadEffectResult, ForceFeedbackMotor,
    };
    use windows::Gaming::Input::{IGameController, RacingWheel, RawGameController};
    use windows::core::Interface;
    use windows_future::{AsyncStatus, IAsyncOperation};
    use windows_numerics::Vector3;

    use super::super::{Caps, Force, GamepadEvent, GamepadKind, Pads};
    use super::{Effect, Reading, effect, state};
    use crate::LoopWaker;

    /// Keys of wheels in [`Pads`], above XInput's slots.
    const FIRST_KEY: u64 = 1 << 32;

    /// A wheel's motor and the effects loaded on it.
    struct Motor {
        motor: ForceFeedbackMotor,
        constant: ConstantForceEffect,
        spring: ConditionForceEffect,
        damper: ConditionForceEffect,
        loads: Vec<IAsyncOperation<ForceFeedbackLoadEffectResult>>,
    }

    impl Motor {
        /// `motor` with the three effects being loaded on it.
        fn new(motor: ForceFeedbackMotor) -> windows::core::Result<Motor> {
            let constant = ConstantForceEffect::new()?;
            let spring = ConditionForceEffect::CreateInstance(ConditionForceEffectKind::Spring)?;
            let damper = ConditionForceEffect::CreateInstance(ConditionForceEffectKind::Damper)?;
            let loads = vec![
                motor.LoadEffectAsync(&constant)?,
                motor.LoadEffectAsync(&spring)?,
                motor.LoadEffectAsync(&damper)?,
            ];
            Ok(Motor {
                motor,
                constant,
                spring,
                damper,
                loads,
            })
        }

        /// Whether every effect has loaded.
        fn ready(&mut self) -> bool {
            self.loads.retain(|op| {
                !(op.Status() == Ok(AsyncStatus::Completed)
                    && op.GetResults() == Ok(ForceFeedbackLoadEffectResult::Succeeded))
            });
            self.loads.is_empty()
        }

        fn push(&mut self, force: Force) -> windows::core::Result<bool> {
            if !self.ready() {
                return Ok(false);
            }
            let along = |x: f32| Vector3 {
                X: x,
                Y: 0.0,
                Z: 0.0,
            };
            match effect(force) {
                Effect::Constant { x, duration } => {
                    self.spring.Stop()?;
                    self.damper.Stop()?;
                    self.constant
                        .SetParameters(along(x), TimeSpan { Duration: duration })?;
                    self.constant.Start()?;
                }
                Effect::Condition {
                    damper,
                    coefficient,
                    bias,
                } => {
                    self.constant.Stop()?;
                    let (on, off) = if damper {
                        (&self.damper, &self.spring)
                    } else {
                        (&self.spring, &self.damper)
                    };
                    off.Stop()?;
                    on.SetParameters(along(1.0), coefficient, coefficient, 1.0, 1.0, 0.0, bias)?;
                    on.Start()?;
                }
                Effect::Stop => self.motor.StopAllEffects()?,
            }
            Ok(true)
        }
    }

    struct Wheel {
        wheel: RacingWheel,
        key: u64,
        motor: Option<Motor>,
    }

    /// The racing wheels `Windows.Gaming.Input` sees.
    pub(crate) struct Wheels {
        wheels: Vec<Wheel>,
        /// Set by the added and removed handlers: read the list again.
        stale: Arc<AtomicBool>,
        tokens: [i64; 2],
        next: u64,
    }

    impl Wheels {
        /// Watches the wheels added and removed, kicking `waker` at each;
        /// `None` where the runtime has no racing wheels.
        pub(crate) fn new(waker: LoopWaker) -> Option<Wheels> {
            let stale = Arc::new(AtomicBool::new(true));
            let handler = || {
                let (stale, waker) = (stale.clone(), waker.clone());
                EventHandler::<RacingWheel>::new(move |_, _| {
                    stale.store(true, Ordering::Release);
                    waker.wake();
                    Ok(())
                })
            };
            let added = RacingWheel::RacingWheelAdded(&handler()).ok()?;
            let Ok(removed) = RacingWheel::RacingWheelRemoved(&handler()) else {
                let _ = RacingWheel::RemoveRacingWheelAdded(added);
                return None;
            };
            Some(Wheels {
                wheels: Vec::new(),
                stale,
                tokens: [added, removed],
                next: FIRST_KEY,
            })
        }

        pub(crate) fn poll(&mut self, pads: &mut Pads, events: &mut Vec<GamepadEvent>) {
            if self.stale.swap(false, Ordering::AcqRel) {
                self.refresh(pads, events);
            }
            for w in &self.wheels {
                let Ok(r) = w.wheel.GetCurrentReading() else {
                    continue;
                };
                let reading = Reading {
                    wheel: r.Wheel,
                    throttle: r.Throttle,
                    brake: r.Brake,
                    clutch: r.Clutch,
                    buttons: r.Buttons.0,
                };
                pads.update(w.key, &state(&reading), events);
            }
        }

        /// Reads the list again: the gone disconnected, the new connected.
        fn refresh(&mut self, pads: &mut Pads, events: &mut Vec<GamepadEvent>) {
            let list: Vec<RacingWheel> = RacingWheel::RacingWheels()
                .map(|v| v.into_iter().collect())
                .unwrap_or_default();
            let same = |a: &RacingWheel, b: &RacingWheel| a.as_raw() == b.as_raw();
            self.wheels.retain(|w| {
                let here = list.iter().any(|o| same(o, &w.wheel));
                if !here {
                    pads.disconnect(w.key, events);
                }
                here
            });
            for wheel in list {
                if self.wheels.iter().any(|w| same(&w.wheel, &wheel)) {
                    continue;
                }
                let name = wheel
                    .cast::<IGameController>()
                    .and_then(|c| RawGameController::FromGameController(&c))
                    .and_then(|raw| raw.DisplayName())
                    .map(|n| n.to_string_lossy())
                    .unwrap_or_default();
                let motor = wheel.WheelMotor().ok().and_then(|m| Motor::new(m).ok());
                let key = self.next;
                self.next += 1;
                let caps = Caps {
                    kind: GamepadKind::Wheel,
                    force: motor.is_some(),
                    ..Caps::pad(false)
                };
                pads.connect_as(key, &name, caps, events);
                self.wheels.push(Wheel { wheel, key, motor });
            }
        }

        /// Pushes `force` on the wheel of `key`; whether it has a motor
        /// whose effects have loaded.
        pub(crate) fn force(&mut self, key: u64, force: Force) -> bool {
            self.wheels
                .iter_mut()
                .find(|w| w.key == key)
                .and_then(|w| w.motor.as_mut())
                .is_some_and(|m| m.push(force).unwrap_or(false))
        }
    }

    impl Drop for Wheels {
        fn drop(&mut self) {
            let _ = RacingWheel::RemoveRacingWheelAdded(self.tokens[0]);
            let _ = RacingWheel::RemoveRacingWheelRemoved(self.tokens[1]);
            for w in &self.wheels {
                if let Some(m) = &w.motor {
                    let _ = m.motor.StopAllEffects();
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[test]
    fn a_wheels_reading_stands_in_for_the_standard_layout() {
        let s = state(&Reading {
            wheel: 0.5,
            throttle: 1.0,
            brake: 0.25,
            clutch: 0.75,
            buttons: BUTTON1 | BUTTON1 << 3 | BUTTON1 << 12 | NEXT_GEAR | 16,
        });
        assert_eq!(s.axis(GamepadAxis::Steering), 0.5);
        assert_eq!(s.axis(GamepadAxis::Clutch), 0.75);
        assert_eq!(s.left_stick, [0.5, 0.0]);
        assert_eq!((s.right_trigger, s.left_trigger), (1.0, 0.25));
        let held: Vec<_> = GamepadButton::ALL
            .into_iter()
            .filter(|b| s.held(*b))
            .collect();
        assert_eq!(
            held,
            [
                GamepadButton::South,
                GamepadButton::North,
                GamepadButton::RightShoulder,
                GamepadButton::DpadLeft
            ]
        );
        assert_eq!(s.numbered, 1 | 1 << 3 | 1 << 12);
    }

    #[test]
    fn forces_set_the_motors_effects_clamped() {
        assert_eq!(
            effect(Force::Constant {
                level: -2.0,
                duration: Duration::from_millis(250),
            }),
            Effect::Constant {
                x: -1.0,
                duration: 2_500_000
            }
        );
        assert_eq!(
            effect(Force::Spring {
                centre: 0.2,
                stiffness: 3.0
            }),
            Effect::Condition {
                damper: false,
                coefficient: 1.0,
                bias: 0.2
            }
        );
        assert_eq!(
            effect(Force::Damper { strength: f32::NAN }),
            Effect::Condition {
                damper: true,
                coefficient: 0.0,
                bias: 0.0
            }
        );
        assert_eq!(effect(Force::Stop), Effect::Stop);
    }
}
