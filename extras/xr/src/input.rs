//! The controllers and hands: one action set bound to the common
//! controller profiles, read each frame at the time the frame is shown;
//! haptic pulses; and each hand's joints where the runtime tracks hands.

use std::ffi::CString;

use viso_math::{Quat, Vec2, vec2, vec3};

use crate::pose::Pose;
use crate::session::{XrError, check};
use crate::sys::*;

/// Which hand.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hand {
    Left = 0,
    Right = 1,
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
pub const JOINTS: usize = XR_HAND_JOINT_COUNT_EXT;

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

/// The actions, by index into [`Actions::actions`].
#[derive(Clone, Copy)]
enum A {
    Select,
    Trigger,
    Squeeze,
    Thumbstick,
    ThumbstickClick,
    Primary,
    Secondary,
    Menu,
    Grip,
    Aim,
    Haptic,
}

const ACTIONS: [(A, &str, i32); 11] = [
    (A::Select, "select", XR_ACTION_TYPE_BOOLEAN_INPUT),
    (A::Trigger, "trigger", XR_ACTION_TYPE_FLOAT_INPUT),
    (A::Squeeze, "squeeze", XR_ACTION_TYPE_FLOAT_INPUT),
    (A::Thumbstick, "thumbstick", XR_ACTION_TYPE_VECTOR2F_INPUT),
    (
        A::ThumbstickClick,
        "thumbstick_click",
        XR_ACTION_TYPE_BOOLEAN_INPUT,
    ),
    (A::Primary, "primary", XR_ACTION_TYPE_BOOLEAN_INPUT),
    (A::Secondary, "secondary", XR_ACTION_TYPE_BOOLEAN_INPUT),
    (A::Menu, "menu", XR_ACTION_TYPE_BOOLEAN_INPUT),
    (A::Grip, "grip", XR_ACTION_TYPE_POSE_INPUT),
    (A::Aim, "aim", XR_ACTION_TYPE_POSE_INPUT),
    (A::Haptic, "haptic", XR_ACTION_TYPE_VIBRATION_OUTPUT),
];

/// Bindings: `(action, path under /user/hand/<side>/)`.
type Bindings = &'static [(A, &'static str)];

/// Each profile's bindings: on both hands, the left only, the right only.
const PROFILES: &[(&str, Bindings, Bindings, Bindings)] = &[
    (
        "/interaction_profiles/khr/simple_controller",
        &[
            (A::Select, "input/select/click"),
            (A::Trigger, "input/select/click"),
            (A::Menu, "input/menu/click"),
            (A::Grip, "input/grip/pose"),
            (A::Aim, "input/aim/pose"),
            (A::Haptic, "output/haptic"),
        ],
        &[],
        &[],
    ),
    (
        "/interaction_profiles/oculus/touch_controller",
        &[
            (A::Select, "input/trigger/value"),
            (A::Trigger, "input/trigger/value"),
            (A::Squeeze, "input/squeeze/value"),
            (A::Thumbstick, "input/thumbstick"),
            (A::ThumbstickClick, "input/thumbstick/click"),
            (A::Grip, "input/grip/pose"),
            (A::Aim, "input/aim/pose"),
            (A::Haptic, "output/haptic"),
        ],
        &[
            (A::Primary, "input/x/click"),
            (A::Secondary, "input/y/click"),
            (A::Menu, "input/menu/click"),
        ],
        &[
            (A::Primary, "input/a/click"),
            (A::Secondary, "input/b/click"),
        ],
    ),
    (
        "/interaction_profiles/valve/index_controller",
        &[
            (A::Select, "input/trigger/click"),
            (A::Trigger, "input/trigger/value"),
            (A::Squeeze, "input/squeeze/value"),
            (A::Thumbstick, "input/thumbstick"),
            (A::ThumbstickClick, "input/thumbstick/click"),
            (A::Primary, "input/a/click"),
            (A::Secondary, "input/b/click"),
            (A::Grip, "input/grip/pose"),
            (A::Aim, "input/aim/pose"),
            (A::Haptic, "output/haptic"),
        ],
        &[],
        &[],
    ),
    (
        "/interaction_profiles/htc/vive_controller",
        &[
            (A::Select, "input/trigger/click"),
            (A::Trigger, "input/trigger/value"),
            (A::Squeeze, "input/squeeze/click"),
            (A::Thumbstick, "input/trackpad"),
            (A::ThumbstickClick, "input/trackpad/click"),
            (A::Menu, "input/menu/click"),
            (A::Grip, "input/grip/pose"),
            (A::Aim, "input/aim/pose"),
            (A::Haptic, "output/haptic"),
        ],
        &[],
        &[],
    ),
    (
        "/interaction_profiles/microsoft/motion_controller",
        &[
            (A::Select, "input/trigger/value"),
            (A::Trigger, "input/trigger/value"),
            (A::Squeeze, "input/squeeze/click"),
            (A::Thumbstick, "input/thumbstick"),
            (A::ThumbstickClick, "input/thumbstick/click"),
            (A::Menu, "input/menu/click"),
            (A::Grip, "input/grip/pose"),
            (A::Aim, "input/aim/pose"),
            (A::Haptic, "output/haptic"),
        ],
        &[],
        &[],
    ),
];

/// The session's action set, its actions and the hands' pose spaces.
pub(crate) struct Actions {
    set: XrActionSet,
    actions: [XrAction; ACTIONS.len()],
    /// `/user/hand/left`, `/user/hand/right`.
    hands: [XrPath; 2],
    grip: [XrSpace; 2],
    aim: [XrSpace; 2],
    trackers: Option<[XrHandTrackerEXT; 2]>,
}

/// `s`'s path.
fn path(fns: &Fns, instance: XrInstance, s: &str) -> Result<XrPath, XrError> {
    let c = CString::new(s).expect("a path has no NUL");
    let mut p = NULL_HANDLE;
    // SAFETY: `c` is NUL-terminated and outlives the call; `p` is written.
    check("xrStringToPath", unsafe {
        (fns.xrStringToPath)(instance, c.as_ptr(), &mut p)
    })?;
    Ok(p)
}

pub(crate) fn xr_pose(p: &XrPosef) -> Pose {
    let (o, q) = (p.position, p.orientation);
    Pose {
        position: vec3(o.x, o.y, o.z),
        orientation: Quat::new(q.x, q.y, q.z, q.w),
    }
}

/// Where `space` is in `base` at `time`, if the runtime knows.
fn locate(fns: &Fns, space: XrSpace, base: XrSpace, time: XrTime) -> Option<Pose> {
    let mut at = XrSpaceLocation {
        ty: XR_TYPE_SPACE_LOCATION,
        next: core::ptr::null_mut(),
        locationFlags: 0,
        pose: XrPosef::default(),
    };
    // SAFETY: both spaces are the session's; `at` is typed as the call
    // writes it.
    let r = unsafe { (fns.xrLocateSpace)(space, base, time, &mut at) };
    let valid = XR_SPACE_LOCATION_ORIENTATION_VALID_BIT | XR_SPACE_LOCATION_POSITION_VALID_BIT;
    (r >= 0 && at.locationFlags & valid == valid).then(|| xr_pose(&at.pose))
}

impl Actions {
    /// The action set bound to every profile in [`PROFILES`] and attached
    /// to `session`, and hand trackers when `hands`.
    pub(crate) fn new(
        fns: &Fns,
        instance: XrInstance,
        session: XrSession,
        hands: bool,
    ) -> Result<Actions, XrError> {
        let info = XrActionSetCreateInfo {
            ty: XR_TYPE_ACTION_SET_CREATE_INFO,
            next: core::ptr::null(),
            actionSetName: c_name("viso"),
            localizedActionSetName: c_name("Viso"),
            priority: 0,
        };
        let mut set = NULL_HANDLE;
        // SAFETY: `info` is filled in; `set` is written.
        check("xrCreateActionSet", unsafe {
            (fns.xrCreateActionSet)(instance, &info, &mut set)
        })?;
        let side = [
            path(fns, instance, "/user/hand/left")?,
            path(fns, instance, "/user/hand/right")?,
        ];
        let mut actions = [NULL_HANDLE; ACTIONS.len()];
        for (slot, &(_, name, kind)) in actions.iter_mut().zip(ACTIONS.iter()) {
            let info = XrActionCreateInfo {
                ty: XR_TYPE_ACTION_CREATE_INFO,
                next: core::ptr::null(),
                actionName: c_name(name),
                actionType: kind,
                countSubactionPaths: 2,
                subactionPaths: side.as_ptr(),
                localizedActionName: c_name(name),
            };
            // SAFETY: `info` and the paths it points at outlive the call.
            check("xrCreateAction", unsafe {
                (fns.xrCreateAction)(set, &info, slot)
            })?;
        }
        for &(profile, both, left, right) in PROFILES {
            let mut bindings = Vec::new();
            for (k, hand) in ["left", "right"].into_iter().enumerate() {
                let own = if k == 0 { left } else { right };
                for &(a, input) in both.iter().chain(own) {
                    bindings.push(XrActionSuggestedBinding {
                        action: actions[a as usize],
                        binding: path(fns, instance, &format!("/user/hand/{hand}/{input}"))?,
                    });
                }
            }
            let suggested = XrInteractionProfileSuggestedBinding {
                ty: XR_TYPE_INTERACTION_PROFILE_SUGGESTED_BINDING,
                next: core::ptr::null(),
                interactionProfile: path(fns, instance, profile)?,
                countSuggestedBindings: bindings.len() as u32,
                suggestedBindings: bindings.as_ptr(),
            };
            // A runtime that knows no such profile turns it down; the others
            // still bind.
            // SAFETY: `suggested` and `bindings` outlive the call.
            let _ = unsafe { (fns.xrSuggestInteractionProfileBindings)(instance, &suggested) };
        }
        let attach = XrSessionActionSetsAttachInfo {
            ty: XR_TYPE_SESSION_ACTION_SETS_ATTACH_INFO,
            next: core::ptr::null(),
            countActionSets: 1,
            actionSets: &set,
        };
        // SAFETY: `attach` points at `set`, which outlives the call.
        check("xrAttachSessionActionSets", unsafe {
            (fns.xrAttachSessionActionSets)(session, &attach)
        })?;
        let space = |a: A, hand: XrPath| -> Result<XrSpace, XrError> {
            let info = XrActionSpaceCreateInfo {
                ty: XR_TYPE_ACTION_SPACE_CREATE_INFO,
                next: core::ptr::null(),
                action: actions[a as usize],
                subactionPath: hand,
                poseInActionSpace: XrPosef::default(),
            };
            let mut s = NULL_HANDLE;
            // SAFETY: `info` is filled in; `s` is written.
            check("xrCreateActionSpace", unsafe {
                (fns.xrCreateActionSpace)(session, &info, &mut s)
            })?;
            Ok(s)
        };
        let grip = [space(A::Grip, side[0])?, space(A::Grip, side[1])?];
        let aim = [space(A::Aim, side[0])?, space(A::Aim, side[1])?];
        let trackers = if hands {
            let tracker = |hand: i32| -> Result<XrHandTrackerEXT, XrError> {
                let info = XrHandTrackerCreateInfoEXT {
                    ty: XR_TYPE_HAND_TRACKER_CREATE_INFO_EXT,
                    next: core::ptr::null(),
                    hand,
                    handJointSet: XR_HAND_JOINT_SET_DEFAULT_EXT,
                };
                let mut t = NULL_HANDLE;
                // SAFETY: `info` is filled in; `t` is written.
                check("xrCreateHandTrackerEXT", unsafe {
                    (fns.xrCreateHandTrackerEXT)(session, &info, &mut t)
                })?;
                Ok(t)
            };
            Some([tracker(XR_HAND_LEFT_EXT)?, tracker(XR_HAND_RIGHT_EXT)?])
        } else {
            None
        };
        Ok(Actions {
            set,
            actions,
            hands: side,
            grip,
            aim,
            trackers,
        })
    }

    fn get(&self, a: A, hand: usize) -> XrActionStateGetInfo {
        XrActionStateGetInfo {
            ty: XR_TYPE_ACTION_STATE_GET_INFO,
            next: core::ptr::null(),
            action: self.actions[a as usize],
            subactionPath: self.hands[hand],
        }
    }

    fn boolean(&self, fns: &Fns, session: XrSession, a: A, hand: usize) -> (bool, bool) {
        let mut s = XrActionStateBoolean {
            ty: XR_TYPE_ACTION_STATE_BOOLEAN,
            next: core::ptr::null_mut(),
            currentState: 0,
            changedSinceLastSync: 0,
            lastChangeTime: 0,
            isActive: 0,
        };
        // SAFETY: the action and path are the session's; `s` is written.
        let r = unsafe { (fns.xrGetActionStateBoolean)(session, &self.get(a, hand), &mut s) };
        (r >= 0 && s.currentState != 0, r >= 0 && s.isActive != 0)
    }

    fn float(&self, fns: &Fns, session: XrSession, a: A, hand: usize) -> (f32, bool) {
        let mut s = XrActionStateFloat {
            ty: XR_TYPE_ACTION_STATE_FLOAT,
            next: core::ptr::null_mut(),
            currentState: 0.0,
            changedSinceLastSync: 0,
            lastChangeTime: 0,
            isActive: 0,
        };
        // SAFETY: as in `boolean`.
        let r = unsafe { (fns.xrGetActionStateFloat)(session, &self.get(a, hand), &mut s) };
        if r >= 0 && s.isActive != 0 {
            (s.currentState, true)
        } else {
            (0.0, false)
        }
    }

    fn vector(&self, fns: &Fns, session: XrSession, a: A, hand: usize) -> (Vec2, bool) {
        let mut s = XrActionStateVector2f {
            ty: XR_TYPE_ACTION_STATE_VECTOR2F,
            next: core::ptr::null_mut(),
            currentState: XrVector2f::default(),
            changedSinceLastSync: 0,
            lastChangeTime: 0,
            isActive: 0,
        };
        // SAFETY: as in `boolean`.
        let r = unsafe { (fns.xrGetActionStateVector2f)(session, &self.get(a, hand), &mut s) };
        if r >= 0 && s.isActive != 0 {
            (vec2(s.currentState.x, s.currentState.y), true)
        } else {
            (Vec2::ZERO, false)
        }
    }

    fn pose_active(&self, fns: &Fns, session: XrSession, a: A, hand: usize) -> bool {
        let mut s = XrActionStatePose {
            ty: XR_TYPE_ACTION_STATE_POSE,
            next: core::ptr::null_mut(),
            isActive: 0,
        };
        // SAFETY: as in `boolean`.
        let r = unsafe { (fns.xrGetActionStatePose)(session, &self.get(a, hand), &mut s) };
        r >= 0 && s.isActive != 0
    }

    /// Reads every action into `input`, poses in `base` at `time`.
    pub(crate) fn sync(
        &self,
        fns: &Fns,
        session: XrSession,
        base: XrSpace,
        time: XrTime,
        input: &mut Input,
    ) {
        let active = XrActiveActionSet {
            actionSet: self.set,
            subactionPath: NULL_HANDLE,
        };
        let info = XrActionsSyncInfo {
            ty: XR_TYPE_ACTIONS_SYNC_INFO,
            next: core::ptr::null(),
            countActiveActionSets: 1,
            activeActionSets: &active,
        };
        // Unfocused, the runtime answers `XR_SESSION_NOT_FOCUSED` and every
        // action reads inactive.
        // SAFETY: `info` points at `active`, which outlives the call.
        let _ = unsafe { (fns.xrSyncActions)(session, &info) };
        for h in 0..2 {
            let (select, a0) = self.boolean(fns, session, A::Select, h);
            let (trigger, a1) = self.float(fns, session, A::Trigger, h);
            let (squeeze, a2) = self.float(fns, session, A::Squeeze, h);
            let (thumbstick, a3) = self.vector(fns, session, A::Thumbstick, h);
            let (thumbstick_click, _) = self.boolean(fns, session, A::ThumbstickClick, h);
            let (primary, _) = self.boolean(fns, session, A::Primary, h);
            let (secondary, _) = self.boolean(fns, session, A::Secondary, h);
            let (menu, _) = self.boolean(fns, session, A::Menu, h);
            let posed = self.pose_active(fns, session, A::Grip, h);
            input.controllers[h] = Controller {
                active: a0 || a1 || a2 || a3 || posed,
                grip: posed
                    .then(|| locate(fns, self.grip[h], base, time))
                    .flatten(),
                aim: self
                    .pose_active(fns, session, A::Aim, h)
                    .then(|| locate(fns, self.aim[h], base, time))
                    .flatten(),
                select,
                trigger,
                squeeze,
                thumbstick,
                thumbstick_click,
                primary,
                secondary,
                menu,
            };
        }
        if let Some(trackers) = self.trackers {
            for (h, &t) in trackers.iter().enumerate() {
                input.hands[h] = joints(fns, t, base, time);
            }
        }
    }

    /// A pulse on `hand`'s controller.
    pub(crate) fn vibrate(
        &self,
        fns: &Fns,
        session: XrSession,
        hand: Hand,
        amplitude: f32,
        seconds: f32,
        frequency: Option<f32>,
    ) -> Result<(), XrError> {
        let info = XrHapticActionInfo {
            ty: XR_TYPE_HAPTIC_ACTION_INFO,
            next: core::ptr::null(),
            action: self.actions[A::Haptic as usize],
            subactionPath: self.hands[hand as usize],
        };
        let pulse = XrHapticVibration {
            ty: XR_TYPE_HAPTIC_VIBRATION,
            next: core::ptr::null(),
            duration: (seconds.max(0.0) as f64 * 1e9) as XrDuration,
            // 0 is `XR_FREQUENCY_UNSPECIFIED`: the runtime's own.
            frequency: frequency.unwrap_or(0.0),
            amplitude: amplitude.clamp(0.0, 1.0),
        };
        // SAFETY: both structures are filled in and outlive the call.
        check("xrApplyHapticFeedback", unsafe {
            (fns.xrApplyHapticFeedback)(session, &info, &pulse)
        })?;
        Ok(())
    }

    /// Stops `hand`'s pulse.
    pub(crate) fn stop(&self, fns: &Fns, session: XrSession, hand: Hand) {
        let info = XrHapticActionInfo {
            ty: XR_TYPE_HAPTIC_ACTION_INFO,
            next: core::ptr::null(),
            action: self.actions[A::Haptic as usize],
            subactionPath: self.hands[hand as usize],
        };
        // SAFETY: `info` is filled in.
        let _ = unsafe { (fns.xrStopHapticFeedback)(session, &info) };
    }

    /// Lets go of the spaces, trackers and set.
    pub(crate) fn destroy(&self, fns: &Fns) {
        // SAFETY: each handle is this set's, destroyed once, here.
        unsafe {
            for s in self.grip.into_iter().chain(self.aim) {
                (fns.xrDestroySpace)(s);
            }
            if let Some(t) = self.trackers {
                for t in t {
                    (fns.xrDestroyHandTrackerEXT)(t);
                }
            }
            (fns.xrDestroyActionSet)(self.set);
        }
    }
}

/// `tracker`'s hand's joints in `base` at `time`.
fn joints(fns: &Fns, tracker: XrHandTrackerEXT, base: XrSpace, time: XrTime) -> HandJoints {
    let mut at = [XrHandJointLocationEXT::default(); JOINTS];
    let info = XrHandJointsLocateInfoEXT {
        ty: XR_TYPE_HAND_JOINTS_LOCATE_INFO_EXT,
        next: core::ptr::null(),
        baseSpace: base,
        time,
    };
    let mut out = XrHandJointLocationsEXT {
        ty: XR_TYPE_HAND_JOINT_LOCATIONS_EXT,
        next: core::ptr::null_mut(),
        isActive: 0,
        jointCount: JOINTS as u32,
        jointLocations: at.as_mut_ptr(),
    };
    // SAFETY: `out` points at `JOINTS` locations, as it says; all outlive
    // the call.
    let r = unsafe { (fns.xrLocateHandJointsEXT)(tracker, &info, &mut out) };
    let mut hand = HandJoints::default();
    if r < 0 || out.isActive == 0 {
        return hand;
    }
    hand.active = true;
    let valid = XR_SPACE_LOCATION_ORIENTATION_VALID_BIT | XR_SPACE_LOCATION_POSITION_VALID_BIT;
    for (j, a) in hand.joints.iter_mut().zip(at.iter()) {
        *j = Joint {
            pose: xr_pose(&a.pose),
            radius: a.radius,
            tracked: a.locationFlags & valid == valid,
        };
    }
    hand
}
