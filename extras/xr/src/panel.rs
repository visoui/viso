//! Panels in the world: a flat rectangle at a pose in the session's space
//! showing a view drawn into its own image, which the runtime composites
//! as a quad layer of its own (sharp however the head moves, not resampled
//! through the eyes' images), and the pointers that touch it: each
//! controller's aim ray with its trigger, or a tracked hand's pointing ray
//! with its pinch, turned into pointer moves, presses and releases at the
//! panel's pixels.

use viso_math::{Plane, Ray, Vec2, Vec3, vec2, vec3};

use crate::input::{Hand, Input};
use crate::pose::Pose;

/// The ray from `origin` along `direction`, made unit, so that a distance
/// along it is in metres; `None` for no direction.
pub fn ray_along(origin: Vec3, direction: Vec3) -> Option<Ray> {
    let length = direction.length();
    (length > 1e-6 && length.is_finite()).then(|| Ray::new(origin, direction * (1.0 / length)))
}

/// A panel's identity in its session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PanelId(pub u32);

/// A flat rectangle in the world: centred at `pose`, `size` metres wide
/// and tall in the pose's XY plane, its face toward the pose's +Z, showing
/// an image of `pixels` texels, its first row along the top edge.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Panel {
    pub pose: Pose,
    pub size: Vec2,
    pub pixels: [u32; 2],
}

/// Where a ray meets a panel.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Hit {
    /// The point, in the session's space: where a laser ends, or a cursor
    /// is drawn.
    pub point: Vec3,
    /// How far along the ray, in metres.
    pub distance: f32,
    /// The point on the panel, 0 to 1 across from its left edge and down
    /// from its top; outside for a captured pointer off its edge.
    pub uv: Vec2,
    /// The point in the panel's pixels from its top-left corner: where a
    /// pointer event goes into the view it shows.
    pub position: Vec2,
}

impl Panel {
    /// The panel's normal, the way its face looks.
    pub fn normal(&self) -> Vec3 {
        self.pose.orientation.rotate(vec3(0.0, 0.0, 1.0))
    }

    /// Where `ray` meets the panel, from either side, within its edges.
    pub fn hit(&self, ray: Ray) -> Option<Hit> {
        self.hit_plane(ray)
            .filter(|h| (0.0..=1.0).contains(&h.uv.x) && (0.0..=1.0).contains(&h.uv.y))
    }

    /// Where `ray` meets the panel's plane ahead of it, inside its edges or
    /// not: a press dragged off the panel goes on reporting where it is.
    pub fn hit_plane(&self, ray: Ray) -> Option<Hit> {
        let plane = Plane::from_point_normal(self.pose.position, self.normal());
        let distance = ray.intersect_plane(plane)?;
        if !(distance > 0.0 && distance.is_finite()) {
            return None;
        }
        let point = ray.at(distance);
        let local = self
            .pose
            .orientation
            .conjugate()
            .rotate(point - self.pose.position);
        let uv = vec2(
            local.x / self.size.x.max(1e-6) + 0.5,
            0.5 - local.y / self.size.y.max(1e-6),
        );
        Some(Hit {
            point,
            distance,
            uv,
            position: vec2(uv.x * self.pixels[0] as f32, uv.y * self.pixels[1] as f32),
        })
    }

    /// The point in the session's space at `position`, the panel's pixels
    /// from its top-left corner.
    pub fn point_at(&self, position: Vec2) -> Vec3 {
        let u = position.x / self.pixels[0].max(1) as f32 - 0.5;
        let v = 0.5 - position.y / self.pixels[1].max(1) as f32;
        self.pose.apply(vec3(u * self.size.x, v * self.size.y, 0.0))
    }
}

/// What a pointer did on a panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PointerKind {
    /// It moved over the panel, or across it while pressed there.
    Move,
    /// It was pressed over the panel, which takes it until its release.
    Down,
    /// It was let go of, after a press on the panel.
    Up,
    /// It is no longer over the panel.
    Leave,
}

/// A pointer event for the view a panel shows.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PanelEvent {
    pub panel: PanelId,
    /// The hand whose controller or fingers point.
    pub hand: Hand,
    pub kind: PointerKind,
    /// Where, in the panel's pixels from its top-left corner.
    pub position: Vec2,
}

/// A hand's pointer as of the last update: for drawing its laser and
/// cursor.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Aim {
    pub ray: Ray,
    pub pressed: bool,
    /// The panel it points at (or holds, while pressed on one) and where.
    pub hit: Option<(PanelId, Hit)>,
}

/// The trigger pull a controller's press starts at.
const TRIGGER_PRESS: f32 = 0.5;
/// How close the fingertips come for a pinch to start, and how far apart
/// they go for it to end, in metres: apart from each other, so a pinch
/// held near the threshold does not flicker.
const PINCH_START: f32 = 0.015;
const PINCH_END: f32 = 0.03;

/// One hand's pointer between updates.
#[derive(Debug, Clone, Copy, Default)]
struct HandPointer {
    pressed: bool,
    /// The panel under the pointer, not pressed.
    over: Option<PanelId>,
    /// The panel a press began on, until its release.
    captured: Option<PanelId>,
    /// Where the last event put it.
    last: Option<Vec2>,
    aim: Option<Aim>,
}

/// Both hands' pointers over a set of panels, each turned into
/// [`PanelEvent`]s as the hands move and press.
#[derive(Debug, Clone, Default)]
pub struct PanelPointers {
    hands: [HandPointer; 2],
}

impl PanelPointers {
    /// Each hand's pointer as `input` has it, over `panels`, its events
    /// added to `events`. A controller in the hand points with its aim
    /// and presses with its trigger; a tracked hand without one points
    /// along its finger ([`HandJoints::pointer`]) and presses with a pinch.
    ///
    /// [`HandJoints::pointer`]: crate::HandJoints::pointer
    pub fn update<'a, P>(&mut self, input: &Input, panels: P, events: &mut Vec<PanelEvent>)
    where
        P: IntoIterator<Item = (PanelId, &'a Panel)> + Clone,
    {
        for hand in Hand::BOTH {
            let c = input.controller(hand);
            let (ray, pressed) = match c.aim.filter(|_| c.active) {
                Some(aim) => (
                    Some(Ray::new(aim.position, aim.forward())),
                    c.select || c.trigger >= TRIGGER_PRESS,
                ),
                None => {
                    let joints = input.hand(hand);
                    let was = self.hands[hand as usize].pressed;
                    let pinched = joints
                        .pinch()
                        .is_some_and(|d| d < if was { PINCH_END } else { PINCH_START });
                    (joints.pointer(), pinched)
                }
            };
            self.point(hand, ray, pressed, panels.clone(), events);
        }
    }

    /// `hand`'s pointer along `ray` (none while it is not tracked),
    /// `pressed` or not, over `panels`, its events added to `events`.
    pub fn point<'a, P>(
        &mut self,
        hand: Hand,
        ray: Option<Ray>,
        pressed: bool,
        panels: P,
        events: &mut Vec<PanelEvent>,
    ) where
        P: IntoIterator<Item = (PanelId, &'a Panel)>,
    {
        let p = &mut self.hands[hand as usize];
        let mut emit = |panel, kind, position| {
            events.push(PanelEvent {
                panel,
                hand,
                kind,
                position,
            })
        };
        let Some(ray) = ray else {
            // Lost: a press ends where it was, a hover leaves.
            let last = p.last.unwrap_or(Vec2::ZERO);
            if let Some(id) = p.captured.take() {
                emit(id, PointerKind::Up, last);
                emit(id, PointerKind::Leave, last);
            } else if let Some(id) = p.over.take() {
                emit(id, PointerKind::Leave, last);
            }
            *p = HandPointer::default();
            return;
        };
        // A held press follows the pointer across its panel's plane; a
        // free pointer is over the nearest panel it meets.
        let mut held = None;
        let mut nearest: Option<(PanelId, Hit)> = None;
        for (id, panel) in panels {
            if p.captured == Some(id) {
                held = Some(panel.hit_plane(ray).map(|h| (id, h)));
            } else if let Some(h) = panel.hit(ray)
                && nearest.is_none_or(|(_, n)| h.distance < n.distance)
            {
                nearest = Some((id, h));
            }
        }
        if p.captured.is_some() && held.is_none() {
            // The panel it was pressed on is gone.
            p.captured = None;
            p.over = None;
            p.last = None;
        }
        let hit = match held {
            Some(h) => h,
            None => nearest,
        };
        if p.captured.is_none() {
            let now = hit.map(|(id, _)| id);
            if p.over != now {
                if let (Some(old), Some(last)) = (p.over, p.last) {
                    emit(old, PointerKind::Leave, last);
                }
                p.over = now;
                p.last = None;
            }
        }
        if let Some((id, h)) = hit
            && p.last != Some(h.position)
        {
            emit(id, PointerKind::Move, h.position);
            p.last = Some(h.position);
        }
        if pressed && !p.pressed && p.captured.is_none() {
            if let Some((id, h)) = hit {
                emit(id, PointerKind::Down, h.position);
                p.captured = Some(id);
            }
        } else if !pressed
            && p.pressed
            && let Some(id) = p.captured.take()
        {
            emit(id, PointerKind::Up, p.last.unwrap_or(Vec2::ZERO));
            // Over it still if it was let go of inside it; the next update
            // leaves it otherwise.
            p.over = Some(id);
        }
        p.pressed = pressed;
        p.aim = Some(Aim { ray, pressed, hit });
    }

    /// `hand`'s pointer as of the last update, `None` while it is not
    /// tracked.
    pub fn aim(&self, hand: Hand) -> Option<&Aim> {
        self.hands[hand as usize].aim.as_ref()
    }
}

#[cfg(test)]
mod tests {
    use core::f32::consts::FRAC_PI_2;

    use viso_math::Quat;

    use super::*;
    use crate::input::{HandJoints, Joint, joint};

    fn close(a: Vec2, b: Vec2) -> bool {
        (a - b).length() < 1e-3
    }

    /// A metre-wide, half-metre-tall panel 2 m ahead at head height,
    /// facing the origin, 1000 × 500 pixels.
    fn ahead() -> Panel {
        Panel {
            pose: Pose {
                position: vec3(0.0, 1.5, -2.0),
                orientation: Quat::IDENTITY,
            },
            size: vec2(1.0, 0.5),
            pixels: [1000, 500],
        }
    }

    fn ray(from: Vec3, to: Vec3) -> Option<Ray> {
        ray_along(from, to - from)
    }

    #[test]
    fn a_ray_meets_a_panel_at_its_pixels_from_the_top_left() {
        let p = ahead();
        let eye = vec3(0.0, 1.5, 0.0);
        let h = p.hit(ray(eye, vec3(0.0, 1.5, -1.0)).unwrap()).unwrap();
        assert!((h.distance - 2.0).abs() < 1e-5);
        assert!(close(h.position, vec2(500.0, 250.0)));
        // Right and up of the centre: right of the middle column, above
        // the middle row.
        let h = p.hit(ray(eye, vec3(0.25, 1.6, -2.0)).unwrap()).unwrap();
        assert!(close(h.uv, vec2(0.75, 0.3)), "{:?}", h.uv);
        assert!(close(h.position, vec2(750.0, 150.0)));
        assert!((h.point - vec3(0.25, 1.6, -2.0)).length() < 1e-5);
        assert!((p.point_at(h.position) - h.point).length() < 1e-4);
        // Past an edge, behind the ray, along the plane: no hit.
        assert!(p.hit(ray(eye, vec3(0.6, 1.5, -2.0)).unwrap()).is_none());
        assert!(p.hit(ray(eye, vec3(0.0, 1.5, 1.0)).unwrap()).is_none());
        assert!(p.hit(ray(eye, vec3(1.0, 1.5, 0.0)).unwrap()).is_none());
        // The plane, off the edge, for a held press.
        let off = p
            .hit_plane(ray(eye, vec3(0.75, 1.5, -2.0)).unwrap())
            .unwrap();
        assert!(close(off.position, vec2(1250.0, 250.0)));
    }

    #[test]
    fn a_turned_panel_maps_its_own_left_and_top() {
        // Turned a quarter left about +Y, at (−2, 1.5, 0): its face looks
        // along +X, back at the origin, and its right edge is toward −Z,
        // on the right of one looking at it from there.
        let p = Panel {
            pose: Pose {
                position: vec3(-2.0, 1.5, 0.0),
                orientation: Quat::from_axis_angle(vec3(0.0, 1.0, 0.0), FRAC_PI_2),
            },
            ..ahead()
        };
        assert!((p.normal() - vec3(1.0, 0.0, 0.0)).length() < 1e-5);
        let h = p
            .hit(ray(vec3(0.0, 1.5, 0.0), vec3(-2.0, 1.5, -0.25)).unwrap())
            .unwrap();
        assert!(close(h.uv, vec2(0.75, 0.5)), "{:?}", h.uv);
        // Seen from behind, the same point is the same pixel.
        let h = p
            .hit(ray(vec3(-4.0, 1.5, 0.0), vec3(-2.0, 1.5, -0.25)).unwrap())
            .unwrap();
        assert!(close(h.uv, vec2(0.75, 0.5)), "{:?}", h.uv);
    }

    #[test]
    fn a_pointer_moves_presses_drags_off_and_lets_go() {
        let panels = [(PanelId(7), ahead())];
        let list = || panels.iter().map(|(id, p)| (*id, p));
        let mut ptr = PanelPointers::default();
        let mut events = Vec::new();
        let eye = vec3(0.0, 1.5, 0.0);
        let at = |x: f32| ray(eye, vec3(x, 1.5, -2.0));
        let kinds = |events: &mut Vec<PanelEvent>| {
            let out: Vec<(PointerKind, f32)> =
                events.iter().map(|e| (e.kind, e.position.x)).collect();
            events.clear();
            out
        };
        // Nowhere near: nothing.
        ptr.point(Hand::Right, at(3.0), false, list(), &mut events);
        assert!(events.is_empty());
        assert!(ptr.aim(Hand::Right).unwrap().hit.is_none());
        // Onto it, then still: one move.
        ptr.point(Hand::Right, at(0.0), false, list(), &mut events);
        ptr.point(Hand::Right, at(0.0), false, list(), &mut events);
        assert_eq!(kinds(&mut events), [(PointerKind::Move, 500.0)]);
        let aim = ptr.aim(Hand::Right).unwrap();
        assert_eq!(aim.hit.map(|(id, _)| id), Some(PanelId(7)));
        // Pressed, dragged off its right edge: it keeps the pointer.
        ptr.point(Hand::Right, at(0.0), true, list(), &mut events);
        assert_eq!(kinds(&mut events), [(PointerKind::Down, 500.0)]);
        ptr.point(Hand::Right, at(0.75), true, list(), &mut events);
        assert_eq!(kinds(&mut events), [(PointerKind::Move, 1250.0)]);
        // Let go off it: up where it was, then it leaves.
        ptr.point(Hand::Right, at(0.75), false, list(), &mut events);
        assert_eq!(kinds(&mut events), [(PointerKind::Up, 1250.0)]);
        ptr.point(Hand::Right, at(0.75), false, list(), &mut events);
        assert_eq!(kinds(&mut events), [(PointerKind::Leave, 1250.0)]);
        // A press begun off it does not press it when it slides on.
        ptr.point(Hand::Right, at(3.0), true, list(), &mut events);
        ptr.point(Hand::Right, at(0.25), true, list(), &mut events);
        assert_eq!(kinds(&mut events), [(PointerKind::Move, 750.0)]);
        // Lost while hovering: it leaves.
        ptr.point(Hand::Right, None, false, list(), &mut events);
        assert_eq!(kinds(&mut events), [(PointerKind::Leave, 750.0)]);
        assert!(ptr.aim(Hand::Right).is_none());
        // The other hand is its own pointer.
        ptr.point(Hand::Left, at(0.0), false, list(), &mut events);
        assert_eq!(events[0].hand, Hand::Left);
    }

    #[test]
    fn the_nearer_of_two_panels_takes_the_pointer() {
        let far = ahead();
        let near = Panel {
            pose: Pose {
                position: vec3(0.0, 1.5, -1.0),
                ..far.pose
            },
            ..far
        };
        let panels = [(PanelId(1), far), (PanelId(2), near)];
        let mut ptr = PanelPointers::default();
        let mut events = Vec::new();
        let r = ray(vec3(0.0, 1.5, 0.0), vec3(0.0, 1.5, -1.0));
        ptr.point(
            Hand::Left,
            r,
            false,
            panels.iter().map(|(id, p)| (*id, p)),
            &mut events,
        );
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].panel, PanelId(2));
    }

    /// A right hand at head height pointing ahead, its fingertips `apart`
    /// metres apart.
    fn hand(apart: f32) -> HandJoints {
        let mut h = HandJoints {
            active: true,
            ..HandJoints::default()
        };
        let mut put = |k: usize, p: Vec3| {
            h.joints[k] = Joint {
                pose: Pose {
                    position: p,
                    orientation: Quat::IDENTITY,
                },
                radius: 0.01,
                tracked: true,
            }
        };
        put(joint::WRIST, vec3(0.2, 1.5, -0.3));
        put(joint::INDEX_PROXIMAL, vec3(0.2, 1.5, -0.4));
        put(joint::INDEX_TIP, vec3(0.2, 1.5, -0.45));
        put(joint::THUMB_TIP, vec3(0.2 + apart, 1.5, -0.45));
        h
    }

    #[test]
    fn a_hand_points_along_its_finger_and_presses_with_a_pinch() {
        let panels = [(PanelId(0), ahead())];
        let list = || panels.iter().map(|(id, p)| (*id, p));
        let mut ptr = PanelPointers::default();
        let mut events = Vec::new();
        let mut input = Input::default();
        let mut step = |input: &Input, events: &mut Vec<PanelEvent>| {
            events.clear();
            ptr.update(input, list(), events);
            events.iter().map(|e| e.kind).collect::<Vec<_>>()
        };
        input.hands[Hand::Right as usize] = hand(0.05);
        let r = input.hand(Hand::Right).pointer().unwrap();
        assert!((r.direction - vec3(0.0, 0.0, -1.0)).length() < 1e-5);
        assert_eq!(step(&input, &mut events), [PointerKind::Move]);
        assert!(close(events[0].position, vec2(700.0, 250.0)));
        // Closer than the end of a pinch but not its start: not yet.
        input.hands[Hand::Right as usize] = hand(0.02);
        assert!(step(&input, &mut events).is_empty());
        input.hands[Hand::Right as usize] = hand(0.01);
        assert_eq!(step(&input, &mut events), [PointerKind::Down]);
        // Held until the fingertips part past its end.
        input.hands[Hand::Right as usize] = hand(0.02);
        assert!(step(&input, &mut events).is_empty());
        input.hands[Hand::Right as usize] = hand(0.04);
        assert_eq!(step(&input, &mut events), [PointerKind::Up]);
        // A controller in the hand points instead, and its trigger presses.
        let c = &mut input.controllers[Hand::Right as usize];
        c.active = true;
        c.aim = Some(Pose {
            position: vec3(0.0, 1.5, 0.0),
            orientation: Quat::IDENTITY,
        });
        c.trigger = 0.8;
        assert_eq!(
            step(&input, &mut events),
            [PointerKind::Move, PointerKind::Down]
        );
        assert!(close(events[0].position, vec2(500.0, 250.0)));
    }
}
