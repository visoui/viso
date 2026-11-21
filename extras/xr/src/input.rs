//! The controllers and hands as of the frame being drawn: each
//! controller's poses, buttons and axes, and each tracked hand's joints,
//! with the ray a hand points along and how far it pinches.

use viso_math::{Ray, Vec2};

use crate::panel::ray_along;
use crate::pose::Pose;

/// Which hand.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hand {
    Left = 0,
    Right = 1,
}

impl Hand {
    pub const BOTH: [Hand; 2] = [Hand::Left, Hand::Right];
}

/// A controller in one hand, as of the frame being drawn.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Controller {
    /// Whether a controller in this hand is bound and tracked by any input.
    pub active: bool,
    /// Where the hand holds it: for a model of the controller or of a hand.
    pub grip: Option<Pose>,
    /// The ray it points along (−Z): for aiming and picking.
    pub aim: Option<Pose>,
    /// The main action (a trigger pull, a select press).
    pub select: bool,
    /// How far the trigger is pulled, 0 to 1.
    pub trigger: f32,
    /// How hard the grip is squeezed, 0 to 1.
    pub squeeze: f32,
    /// The thumbstick or trackpad, −1 to 1 on each axis, +Y forward.
    pub thumbstick: Vec2,
    pub thumbstick_click: bool,
    /// The lower face button (A or X).
    pub primary: bool,
    /// The upper face button (B or Y).
    pub secondary: bool,
    pub menu: bool,
}

/// One joint of a tracked hand.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Joint {
    pub pose: Pose,
    /// The joint's radius, in metres.
    pub radius: f32,
    /// Whether `pose` is known this frame.
    pub tracked: bool,
}

/// The joints of `XR_EXT_hand_tracking`'s set, palm, wrist, then each
/// finger from the thumb out, root to tip.
pub const JOINTS: usize = 26;

/// The joints a pointer reads, by index into [`HandJoints::joints`].
pub mod joint {
    pub const PALM: usize = 0;
    pub const WRIST: usize = 1;
    pub const THUMB_TIP: usize = 5;
    pub const INDEX_PROXIMAL: usize = 7;
    pub const INDEX_TIP: usize = 10;
}

/// A tracked hand, as of the frame being drawn.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HandJoints {
    /// Whether the runtime sees the hand.
    pub active: bool,
    pub joints: [Joint; JOINTS],
}

impl Default for HandJoints {
    fn default() -> HandJoints {
        HandJoints {
            active: false,
            joints: [Joint::default(); JOINTS],
        }
    }
}

impl HandJoints {
    /// The joint at `index`, where it is tracked this frame.
    fn tracked(&self, index: usize) -> Option<Pose> {
        let j = self.joints.get(index)?;
        (self.active && j.tracked).then_some(j.pose)
    }

    /// The ray the hand points along: from the index finger's knuckle,
    /// along the line from the wrist through it, which holds still while
    /// the fingers pinch.
    pub fn pointer(&self) -> Option<Ray> {
        let wrist = self.tracked(joint::WRIST)?.position;
        let knuckle = self.tracked(joint::INDEX_PROXIMAL)?.position;
        ray_along(knuckle, knuckle - wrist)
    }

    /// How far apart the thumb's and the index finger's tips are, in
    /// metres.
    pub fn pinch(&self) -> Option<f32> {
        let thumb = self.tracked(joint::THUMB_TIP)?.position;
        let index = self.tracked(joint::INDEX_TIP)?.position;
        Some((thumb - index).length())
    }
}

/// Everything the user holds or moves, as of the frame being drawn.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Input {
    /// By [`Hand`].
    pub controllers: [Controller; 2],
    /// By [`Hand`]; inactive where the runtime does not track hands.
    pub hands: [HandJoints; 2],
}

impl Input {
    pub fn controller(&self, hand: Hand) -> &Controller {
        &self.controllers[hand as usize]
    }

    pub fn hand(&self, hand: Hand) -> &HandJoints {
        &self.hands[hand as usize]
    }
}
