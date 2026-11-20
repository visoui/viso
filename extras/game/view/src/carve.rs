//! Carved bodies as the frame draws them (`kit.carve`): each target's
//! model shape stretched to its body with its carves applied in order by
//! mesh booleans, worked out once each time they change and drawn as a
//! group placed where the target is.

use std::sync::Arc;

use viso_game::kit::{CarveOp, Model};
use viso_game::{Carve, Carved, Collider, EntityId, Facing, GameWorld};
use viso_ui::scene3d::{Boolean, Mat4, SceneMesh, Shape, Vec3};

/// A carved body as of a frame.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct CarvedBody {
    pub(crate) target: EntityId,
    /// What it is drawn the solid of: its model and half extents, and its
    /// carves in order.
    pub(crate) model: Model,
    pub(crate) half: [f32; 3],
    pub(crate) carves: Vec<Carve>,
    /// Where it is, as any body is drawn: its centre and where it faces.
    pub(crate) at: [f32; 3],
    pub(crate) facing: [f32; 2],
}

impl CarvedBody {
    /// Whether `other` is drawn the same solid, wherever it is.
    pub(crate) fn same_solid(&self, other: &CarvedBody) -> bool {
        self.model == other.model && self.half == other.half && self.carves == other.carves
    }

    /// The linear part of where it is: its turn.
    pub(crate) fn linear(&self) -> [[f32; 3]; 3] {
        crate::scene::turn(self.facing)
    }
}

/// Every carved body of `world`, drawn `alpha` of the way through the tick,
/// by target.
pub(crate) fn carved(world: &GameWorld, alpha: f32) -> Vec<CarvedBody> {
    let store = world.store();
    let (Some(c), Some(_)) = (store.component::<Carve>(), store.component::<Carved>()) else {
        return Vec::new();
    };
    let mut carves: Vec<(EntityId, Carve)> = Vec::new();
    for t in store.matching(&[c], &[]) {
        let table = store.table(t);
        for p in 0..table.pages() {
            let Some(rows) = table.column::<Carve>(p) else {
                continue;
            };
            carves.extend(table.entities(p).iter().copied().zip(rows.iter().copied()));
        }
    }
    drop(store);
    // By target, each target's carves in the order of their entities.
    carves.sort_by_key(|(e, c)| (c.target, *e));
    let mut out: Vec<CarvedBody> = Vec::new();
    for (_, carve) in carves {
        if let Some(last) = out.last_mut()
            && last.target == carve.target
        {
            last.carves.push(carve);
            continue;
        }
        let store = world.store();
        let Some(carved) = store.get::<Carved>(carve.target).copied() else {
            continue;
        };
        let facing = store
            .get::<Facing>(carve.target)
            .map_or([0.0, -1.0], |f| [f.dir.x, f.dir.y]);
        let half = store
            .get::<Collider>(carve.target)
            .map_or([0.5; 3], |c| c.half.to_array());
        drop(store);
        let Some(model) = Model::from_index(i64::from(carved.model)) else {
            continue;
        };
        let Some(at) = world.interpolated(carve.target, alpha) else {
            continue;
        };
        out.push(CarvedBody {
            target: carve.target,
            model,
            half,
            carves: vec![carve],
            at: at.to_array(),
            facing,
        });
    }
    out
}

/// `shape`'s unit solid in `color`.
fn unit(shape: Shape, color: [f32; 3]) -> SceneMesh {
    let (vertices, indices) = shape.geometry();
    let indices: Vec<u32> = indices.into_iter().map(u32::from).collect();
    let colors = vec![[color[0], color[1], color[2], 1.0]; vertices.len()];
    SceneMesh::new(vertices, &colors, &indices)
}

/// `body`'s solid in its own space: its model's shape stretched to its
/// half extents, each carve applied in turn, the faces a cut leaves in a
/// darker shade of the model's color.
pub(crate) fn solid(body: &CarvedBody) -> Arc<SceneMesh> {
    let (shape, color) = crate::scene::single(body.model);
    let base = unit(shape, color);
    let mut mesh = SceneMesh::merged([(&base, Mat4::from_scale(Vec3::from_array(body.half)))]);
    let inner = color.map(|c| c * 0.6);
    for c in &body.carves {
        let Some(model) = Model::from_index(i64::from(c.shape)) else {
            continue;
        };
        let op = match CarveOp::from_index(i64::from(c.op)) {
            Some(CarveOp::Union) => Boolean::Union,
            Some(CarveOp::Intersect) => Boolean::Intersect,
            _ => Boolean::Subtract,
        };
        let (tool_shape, tool_color) = crate::scene::single(model);
        let tool = unit(
            tool_shape,
            if op == Boolean::Union {
                tool_color
            } else {
                inner
            },
        );
        let place = Mat4::from_translation(c.at).mul(&Mat4::from_scale(c.half));
        mesh = mesh.boolean(op, &tool, place);
    }
    Arc::new(mesh)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn volume(m: &SceneMesh) -> f32 {
        let p: Vec<[f32; 3]> = m.vertices().iter().map(|v| v.position).collect();
        m.indices()
            .chunks(3)
            .map(|t| {
                let [a, b, c] = [0, 1, 2].map(|k| p[t[k] as usize]);
                (a[0] * (b[1] * c[2] - b[2] * c[1]) - a[1] * (b[0] * c[2] - b[2] * c[0])
                    + a[2] * (b[0] * c[1] - b[1] * c[0]))
                    / 6.0
            })
            .sum()
    }

    fn body(carves: Vec<Carve>) -> CarvedBody {
        CarvedBody {
            target: EntityId::default(),
            model: Model::Cube,
            half: [1.0, 0.5, 0.25],
            carves,
            at: [0.0; 3],
            facing: [0.0, -1.0],
        }
    }

    fn cut(op: CarveOp, shape: Model, at: [f32; 3], half: [f32; 3]) -> Carve {
        Carve {
            target: EntityId::default(),
            shape: shape as u16,
            op: op as u16,
            at: Vec3::from_array(at),
            half: Vec3::from_array(half),
        }
    }

    const SOURCE: &str = r#"
import viso::game::{Startup, GameStart, Bundle, FixedUpdate, FixedFrame, EntityId};
import viso::game::kit::{CarveOp, Model, Prefab};
import viso::math::Vec3F32;
system Setup implements Startup + FixedUpdate {
    state ids: List<EntityId> = [];
    action startup(cx: GameStart) {
        ids.push(cx.spawn(Bundle::prefab(Prefab::wall).at(Vec3F32::new(2.0f32, 1.5f32, 0.0f32))));
    }
    action fixed_update(frame: FixedFrame) {
        if frame.tick() == 1 {
            frame.kit.carve(ids[0], CarveOp::subtract, Model::cube, Vec3F32::new(2.0f32, 1.5f32, 0.0f32), Vec3F32::new(1.0f32, 1.0f32, 2.0f32));
        }
    }
}
"#;

    #[test]
    fn a_carved_wall_draws_its_hole_where_the_world_cut_it() {
        let origin = viso_dsl::frontend::Origin {
            package: "app".to_owned(),
            module: vec!["main".to_owned()],
            language: None,
            ..Default::default()
        };
        let compiled = viso_dsl::frontend::compile_file_for(
            SOURCE,
            &origin,
            viso_game::natives(),
            Default::default(),
        );
        let errors: Vec<_> = compiled.errors().collect();
        assert!(errors.is_empty(), "{errors:#?}");
        let module = compiled.behavior.bytecode().expect("bytecode");
        let mut vm =
            viso_behavior::Vm::new(std::rc::Rc::new(module), viso_behavior::Budget::default());
        vm.link(&viso_game::natives(), &[]).expect("link");
        let mut game = viso_game::Scheduler::new(vm).expect("a game");
        game.step(1);
        assert!(carved(game.world(), 1.0).is_empty(), "not cut yet");
        game.step(2);
        assert!(game.faults().is_empty(), "{:#?}", game.faults());
        let bodies = carved(game.world(), 1.0);
        assert_eq!(bodies.len(), 1);
        let wall = &bodies[0];
        assert_eq!(wall.model, Model::Cube);
        assert_eq!(wall.half, [2.0, 1.5, 0.25]);
        assert_eq!(wall.at, [2.0, 1.5, 0.0]);
        assert_eq!(wall.carves.len(), 1);
        // A 4 × 3 × 0.5 wall with a 1 × 1 hole through it.
        let mesh = solid(wall);
        assert!(
            (volume(&mesh) - (6.0 - 0.5)).abs() < 1e-3,
            "{}",
            volume(&mesh)
        );
        // Nothing of it at the hole's centre line, the wall about it.
        let near = |x: f32, y: f32| {
            mesh.vertices()
                .iter()
                .any(|v| (v.position[0] - x).abs() < 1e-4 && (v.position[1] - y).abs() < 1e-4)
        };
        assert!(near(0.5, 0.5) && near(-0.5, -0.5), "the hole's corners");
        assert_eq!(
            carved(game.world(), 1.0),
            bodies,
            "a still world reads the same"
        );
    }

    #[test]
    fn a_body_s_carves_cut_and_add_to_its_solid_in_order() {
        // The slab alone: 2 × 1 × 0.5.
        assert!((volume(&solid(&body(Vec::new()))) - 1.0).abs() < 1e-4);
        // A box cut through it, then one added on top.
        let through = cut(CarveOp::Subtract, Model::Cube, [0.0; 3], [0.25, 0.25, 1.0]);
        let on = cut(
            CarveOp::Union,
            Model::Cube,
            [0.0, 0.75, 0.0],
            [0.25, 0.25, 0.25],
        );
        let cut_only = solid(&body(vec![through]));
        assert!((volume(&cut_only) - (1.0 - 0.5 * 0.5 * 0.5)).abs() < 1e-4);
        let both = solid(&body(vec![through, on]));
        assert!((volume(&both) - (1.0 - 0.125 + 0.125)).abs() < 1e-4);
        // Kept only where it meets a box over its right half.
        let right = cut(
            CarveOp::Intersect,
            Model::Cube,
            [1.0, 0.0, 0.0],
            [1.0, 1.0, 1.0],
        );
        assert!((volume(&solid(&body(vec![right]))) - 0.5).abs() < 1e-4);
    }
}
