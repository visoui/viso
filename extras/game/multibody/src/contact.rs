//! Contact points between a link's shape and the static world: the ground
//! plane and static boxes, balls and capsules.
//!
//! A link's shape is reduced to spheres (a ball's one, a capsule's two cap
//! centres) and points (a box's corners); each is met against every static
//! shape whose bounds it reaches. A contact is a point on the link, the
//! normal pushing it out of the world, the separation along that normal
//! (negative when they overlap) and the friction of the pair.

use crate::components::{BALL, CAPSULE, CUBOID};
use crate::spatial::{M3, V3};

/// A static shape of the world: a box, ball or capsule (the link shape
/// kinds) at `pos`, turned by `rot` (body to world), of half extents `half`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StaticShape {
    pub pos: V3,
    pub rot: M3,
    pub kind: u16,
    pub half: V3,
    pub friction: f64,
    /// Its world bounds, least then greatest.
    pub min: V3,
    pub max: V3,
}

impl StaticShape {
    /// A static `kind` of half extents `half` at `pos` turned by `rot`.
    pub fn new(kind: u16, pos: V3, rot: M3, half: V3, friction: f64) -> StaticShape {
        let reach = match kind {
            BALL => V3::new(half.x, half.x, half.x),
            CAPSULE => {
                let up = V3::new(rot.at(0, 1), rot.at(1, 1), rot.at(2, 1)).abs()
                    * (half.y - half.x).max(0.0);
                up + V3::new(half.x, half.x, half.x)
            }
            _ => {
                let r = &rot.r;
                V3::new(
                    r[0].abs().dot(half),
                    r[1].abs().dot(half),
                    r[2].abs().dot(half),
                )
            }
        };
        StaticShape {
            pos,
            rot,
            kind,
            half,
            friction,
            min: pos - reach,
            max: pos + reach,
        }
    }
}

/// A contact of link `link`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Contact {
    pub link: usize,
    pub point: V3,
    pub normal: V3,
    pub separation: f64,
    pub friction: f64,
}

/// The contacts of a link of `kind` and half extents `half` at `pos`
/// turned by `rot`, closer than `margin`, against the `ground` plane (its
/// height and friction) and `statics`, appended to `out` up to `cap`.
#[allow(clippy::too_many_arguments)]
pub fn collide(
    link: usize,
    kind: u16,
    half: V3,
    friction: f64,
    pos: V3,
    rot: &M3,
    margin: f64,
    ground: Option<(f64, f64)>,
    statics: &[StaticShape],
    cap: usize,
    out: &mut Vec<Contact>,
) {
    let feature = |c: V3, r: f64, out: &mut Vec<Contact>| {
        if let Some((height, f)) = ground {
            let sep = c.y - r - height;
            if sep < margin && out.len() < cap {
                out.push(Contact {
                    link,
                    point: c - V3::new(0.0, r, 0.0),
                    normal: V3::new(0.0, 1.0, 0.0),
                    separation: sep,
                    friction: (friction * f).sqrt(),
                });
            }
        }
        let reach = r + margin;
        for s in statics {
            if c.x + reach < s.min.x
                || c.y + reach < s.min.y
                || c.z + reach < s.min.z
                || c.x - reach > s.max.x
                || c.y - reach > s.max.y
                || c.z - reach > s.max.z
            {
                continue;
            }
            if let Some((normal, sep)) = against(s, c, r)
                && sep < margin
                && out.len() < cap
            {
                out.push(Contact {
                    link,
                    point: c - normal * r,
                    normal,
                    separation: sep,
                    friction: (friction * s.friction).sqrt(),
                });
            }
        }
    };
    match kind {
        BALL => feature(pos, half.x.abs(), out),
        CAPSULE => {
            let r = half.x.abs();
            let up =
                V3::new(rot.at(0, 1), rot.at(1, 1), rot.at(2, 1)) * (half.y.abs() - r).max(0.0);
            feature(pos + up, r, out);
            feature(pos - up, r, out);
        }
        CUBOID => {
            for k in 0..8 {
                let sign = |bit: usize| if k & bit != 0 { 1.0 } else { -1.0 };
                let local = V3::new(sign(1) * half.x, sign(2) * half.y, sign(4) * half.z);
                feature(pos + rot.mul_v(local), 0.0, out);
            }
        }
        _ => {}
    }
}

/// The normal out of `s` toward sphere `c` of radius `r`, and their
/// separation.
fn against(s: &StaticShape, c: V3, r: f64) -> Option<(V3, f64)> {
    match s.kind {
        BALL => apart(c - s.pos, r + s.half.x.abs()),
        CAPSULE => {
            let rr = s.half.x.abs();
            let axis = V3::new(s.rot.at(0, 1), s.rot.at(1, 1), s.rot.at(2, 1));
            let hh = (s.half.y.abs() - rr).max(0.0);
            let t = (c - s.pos).dot(axis).clamp(-hh, hh);
            apart(c - (s.pos + axis * t), r + rr)
        }
        _ => {
            let local = s.rot.tmul_v(c - s.pos);
            let h = s.half.abs();
            let clamped = V3::new(
                local.x.clamp(-h.x, h.x),
                local.y.clamp(-h.y, h.y),
                local.z.clamp(-h.z, h.z),
            );
            let d = local - clamped;
            let dist = d.length();
            if dist > 1e-9 {
                return Some((s.rot.mul_v(d * (1.0 / dist)), dist - r));
            }
            // Inside: out through the nearest face.
            let mut best = (0, h.x - local.x.abs());
            for k in 1..3 {
                let depth = h.at(k) - local.at(k).abs();
                if depth < best.1 {
                    best = (k, depth);
                }
            }
            let sign = if local.at(best.0) < 0.0 { -1.0 } else { 1.0 };
            Some((s.rot.mul_v(V3::unit(best.0) * sign), -best.1 - r))
        }
    }
}

/// The normal along `d` and the separation of two spheres `d` apart whose
/// radii sum to `radii`.
fn apart(d: V3, radii: f64) -> Option<(V3, f64)> {
    let dist = d.length();
    let normal = if dist > 1e-9 {
        d * (1.0 / dist)
    } else {
        V3::new(0.0, 1.0, 0.0)
    };
    Some((normal, dist - radii))
}
