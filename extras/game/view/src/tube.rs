//! Tubes: a rope's chain of capsule links ([`Tube`]) drawn as one smooth
//! tube through it. The path runs from the first link's far end through
//! each joint (the mean of the two ends that meet there) to the last
//! link's far end, a Catmull-Rom spline through them, swept by a ring
//! turned along it without twisting (each ring the last carried along).

use std::sync::Arc;

use viso_game::{EntityId, GameWorld, Transform, Tube};
use viso_ui::scene3d::{SceneMesh, SceneVertex};

type V = [f32; 3];

/// Sides of a tube's ring, and rings a link.
const SIDES: usize = 8;
const RINGS: usize = 3;
/// The most links a chain is followed through.
const MOST: usize = 256;

fn sub(a: V, b: V) -> V {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn add(a: V, b: V) -> V {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

fn scale(a: V, s: f32) -> V {
    [a[0] * s, a[1] * s, a[2] * s]
}

fn dot(a: V, b: V) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross(a: V, b: V) -> V {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn unit(a: V) -> Option<V> {
    let l = dot(a, a).sqrt();
    (l > 1e-9).then(|| scale(a, 1.0 / l))
}

/// A tube as the world has it: its first link, its radius and color, and
/// the points its path passes through.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct TubePath {
    pub head: EntityId,
    pub radius: f32,
    pub color: [f32; 3],
    pub points: Vec<V>,
}

/// Each tube of `world`, its links drawn `alpha` of the way through the
/// tick: every chain from a link no other names as its next.
pub(crate) fn tubes(world: &GameWorld, alpha: f32) -> Vec<TubePath> {
    let store = world.store();
    let Some(c) = store.component::<Tube>() else {
        return Vec::new();
    };
    let mut links: Vec<(EntityId, Tube)> = Vec::new();
    for t in store.matching(&[c], &[]) {
        let table = store.table(t);
        for p in 0..table.pages() {
            let Some(rows) = table.column::<Tube>(p) else {
                continue;
            };
            links.extend(table.entities(p).iter().copied().zip(rows.iter().copied()));
        }
    }
    drop(store);
    let named: Vec<EntityId> = links.iter().map(|(_, t)| t.next).collect();
    let mut out = Vec::new();
    for &(head, tube) in &links {
        if named.contains(&head) {
            continue;
        }
        // Each link's two ends along its own up, which a rope lays from
        // its first end toward its last and its joints keep so.
        let mut ends: Vec<(V, V)> = Vec::new();
        let mut at = Some((head, tube));
        while let Some((id, t)) = at.take() {
            let Some(centre) = world.interpolated(id, alpha) else {
                break;
            };
            let store = world.store();
            let Some(xf) = store.get::<Transform>(id).copied() else {
                break;
            };
            let half = store
                .get::<viso_game::Collider>(id)
                .map_or(t.radius, |c| c.half.y);
            drop(store);
            let up = xf.rot.rotate(viso_ui::scene3d::Vec3::new(0.0, half, 0.0));
            let (c, u) = (centre.to_array(), up.to_array());
            ends.push((sub(c, u), add(c, u)));
            if ends.len() >= MOST {
                break;
            }
            at = links.iter().find(|(e, _)| *e == t.next).copied();
        }
        if ends.is_empty() {
            continue;
        }
        let mut points = vec![ends[0].0];
        for w in ends.windows(2) {
            points.push(scale(add(w[0].1, w[1].0), 0.5));
        }
        points.push(ends[ends.len() - 1].1);
        out.push(TubePath {
            head,
            radius: tube.radius,
            color: tube.color.to_array(),
            points,
        });
    }
    out
}

/// The point `t` of the way from `p1` to `p2` on the Catmull-Rom spline
/// through `p0`..`p3`.
fn spline(p0: V, p1: V, p2: V, p3: V, t: f32) -> V {
    let (t2, t3) = (t * t, t * t * t);
    core::array::from_fn(|i| {
        0.5 * (2.0 * p1[i]
            + (p2[i] - p0[i]) * t
            + (2.0 * p0[i] - 5.0 * p1[i] + 4.0 * p2[i] - p3[i]) * t2
            + (3.0 * p1[i] - p0[i] - 3.0 * p2[i] + p3[i]) * t3)
    })
}

/// The tube's vertices over its path: a ring of [`SIDES`] about each of
/// [`RINGS`] points a span, and one at the end.
pub(crate) fn vertices(path: &TubePath, out: &mut Vec<SceneVertex>) {
    out.clear();
    let p = &path.points;
    if p.len() < 2 {
        return;
    }
    let mut centres = Vec::with_capacity((p.len() - 1) * RINGS + 1);
    for k in 0..p.len() - 1 {
        let p0 = p[k.saturating_sub(1)];
        let p3 = p[(k + 2).min(p.len() - 1)];
        for r in 0..RINGS {
            centres.push(spline(p0, p[k], p[k + 1], p3, r as f32 / RINGS as f32));
        }
    }
    centres.push(p[p.len() - 1]);
    // A ring carried along the path without turning about it.
    let along = |k: usize| {
        let (a, b) = (
            centres[k.saturating_sub(1)],
            centres[(k + 1).min(centres.len() - 1)],
        );
        unit(sub(b, a)).unwrap_or([0.0, 1.0, 0.0])
    };
    let t0 = along(0);
    let seed = if t0[1].abs() < 0.9 {
        [0.0, 1.0, 0.0]
    } else {
        [1.0, 0.0, 0.0]
    };
    let mut normal = unit(cross(cross(t0, seed), t0)).unwrap_or([1.0, 0.0, 0.0]);
    for (k, &c) in centres.iter().enumerate() {
        let t = along(k);
        normal = unit(sub(normal, scale(t, dot(normal, t)))).unwrap_or(normal);
        let binormal = cross(t, normal);
        for s in 0..SIDES {
            let a = s as f32 / SIDES as f32 * core::f32::consts::TAU;
            let (sin, cos) = a.sin_cos();
            let n = add(scale(normal, cos), scale(binormal, sin));
            out.push(SceneVertex {
                position: add(c, scale(n, path.radius)),
                normal: n,
                uv: [s as f32 / SIDES as f32, k as f32 / RINGS as f32],
                tangent: [t[0], t[1], t[2], 1.0],
            });
        }
    }
}

/// The mesh a tube of `points` points draws over, its rings joined by
/// quads facing out.
pub(crate) fn mesh(points: usize, vertices: Vec<SceneVertex>) -> Arc<SceneMesh> {
    let rings = (points.saturating_sub(1)) * RINGS + 1;
    let mut indices = Vec::with_capacity((rings - 1) * SIDES * 6);
    for r in 0..rings.saturating_sub(1) {
        for s in 0..SIDES {
            let a = (r * SIDES + s) as u32;
            let b = (r * SIDES + (s + 1) % SIDES) as u32;
            let (c, d) = (a + SIDES as u32, b + SIDES as u32);
            indices.extend([a, b, c, b, d, c]);
        }
    }
    Arc::new(SceneMesh::new(vertices, &[], &indices))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tube_rings_its_path_at_its_radius_facing_out() {
        let path = TubePath {
            head: EntityId::new(0, 0),
            radius: 0.1,
            color: [1.0; 3],
            points: vec![[0.0, 0.0, 0.0], [1.0, -0.5, 0.0], [2.0, 0.0, 0.0]],
        };
        let mut v = Vec::new();
        vertices(&path, &mut v);
        let rings = 2 * RINGS + 1;
        assert_eq!(v.len(), rings * SIDES);
        // Through its points: the first ring about the first, the last
        // about the last, the middle span's start about the middle.
        let centre = |r: usize| {
            let s = v[r * SIDES..(r + 1) * SIDES]
                .iter()
                .fold([0.0; 3], |a, x| add(a, x.position));
            scale(s, 1.0 / SIDES as f32)
        };
        let near = |a: V, b: V| dot(sub(a, b), sub(a, b)).sqrt() < 1e-4;
        assert!(near(centre(0), [0.0; 3]));
        assert!(near(centre(RINGS), [1.0, -0.5, 0.0]), "{:?}", centre(RINGS));
        assert!(near(centre(rings - 1), [2.0, 0.0, 0.0]));
        for (k, x) in v.iter().enumerate() {
            let c = centre(k / SIDES);
            let out = sub(x.position, c);
            assert!((dot(out, out).sqrt() - 0.1).abs() < 1e-4);
            assert!((dot(out, x.normal) - 0.1).abs() < 1e-4, "facing out");
        }
        let m = mesh(path.points.len(), v);
        assert_eq!(m.indices().len(), (rings - 1) * SIDES * 6);
        // Each quad wound outward: its normal along the vertices'.
        let vs = m.vertices();
        for t in m.indices().chunks(3) {
            let [a, b, c] = [t[0], t[1], t[2]].map(|i| vs[i as usize]);
            let n = cross(sub(b.position, a.position), sub(c.position, a.position));
            assert!(dot(n, a.normal) > 0.0);
        }
    }

    #[test]
    fn a_ropes_links_make_one_tube_from_its_first_end_to_its_last() {
        let source = r#"
import viso::game::{Startup, GameStart, Bundle, FixedUpdate, FixedFrame};
import viso::math::Vec3F32;
system Setup implements Startup + FixedUpdate {
    action startup(cx: GameStart) {
        let a = cx.spawn(Bundle::block(Vec3F32::new(0.2f32, 0.2f32, 0.2f32)).at(Vec3F32::new(-2.0f32, 4.0f32, 0.0f32)));
        let b = cx.spawn(Bundle::block(Vec3F32::new(0.2f32, 0.2f32, 0.2f32)).at(Vec3F32::new(2.0f32, 4.0f32, 0.0f32)));
        cx.kit.rope(a, b, 8, 0.05, Vec3F32::new(0.5f32, 0.4f32, 0.3f32));
    }
    action fixed_update(frame: FixedFrame) {}
}
"#;
        let origin = viso_dsl::frontend::Origin {
            package: "app".to_owned(),
            module: vec!["main".to_owned()],
            language: None,
            ..Default::default()
        };
        let compiled = viso_dsl::frontend::compile_file_in(source, &origin, viso_game::natives());
        let errors: Vec<_> = compiled.errors().collect();
        assert!(errors.is_empty(), "{errors:#?}");
        let module = compiled.behavior.bytecode().expect("bytecode");
        let mut vm =
            viso_behavior::Vm::new(std::rc::Rc::new(module), viso_behavior::Budget::default());
        vm.link(&viso_game::natives(), &[]).expect("link");
        let game = viso_game::Scheduler::new(vm).expect("a game");
        let tubes = tubes(game.world(), 1.0);
        assert_eq!(tubes.len(), 1);
        let t = &tubes[0];
        assert_eq!(t.points.len(), 9);
        assert_eq!((t.radius, t.color), (0.05, [0.5, 0.4, 0.3]));
        for (k, p) in t.points.iter().enumerate() {
            let want = [-2.0 + 0.5 * k as f32, 4.0, 0.0];
            assert!(
                dot(sub(*p, want), sub(*p, want)).sqrt() < 1e-4,
                "{k}: {p:?}"
            );
        }
    }
}
