//! A game's World as a 3D scene: what a `GameViewport` draws.
//!
//! Each frame, after the session's ticks and `FrameUpdate`s, every live
//! entity is drawn at the clock's interpolation as its Kit model, turned to
//! its facing and sized by its half extents, seen through the stage's camera
//! or the viewport's own. A model is one built-in shape, or a composite of
//! shapes laid out at the size of the prefab it belongs to and stretched with
//! the body. The stage's particles are drawn as soft sprites over the World,
//! and its debug shapes as thin unlit boxes. A camera through a `flat` rig
//! draws the World as flat 2D shapes: every model unlit in its own colors,
//! without fog, over a clear background that lets the UI behind the
//! viewport show through. The fill compares what it reads with what it read
//! last, so an unchanged World under an unchanged camera produces no new
//! frame.

use std::sync::Arc;

use crate::skyline::{Footprint, skyline};
use viso_game::kit::softs::{SoftKind, StageSoft};
use viso_game::kit::{
    Atmosphere, Camera as RigCamera, CameraRig, CameraView, DebrisChunk, DebugShape, Model,
    ParticleSprite, PostLevel, Stage, StageAnimator, StageBar, StageCurve, StageLabel, StageLight,
    StageLook, StageQuality, StageSocket,
};
use viso_game::level::{HeightTile, StaticMesh};
use viso_game::{BodyKind, Extracted, ResidentCell, Scheduler, StaticCell};
use viso_ui::resource::ResourceId;
use viso_ui::scene3d::model::Pose;
use viso_ui::scene3d::{BakeScene, Lightmap, Mat4, OcclusionBake, SceneModel, SunBake};
use viso_ui::scene3d::{
    Camera, ColorLut, DepthOfField, Dither, Grade, Light, Lighting, LinearStraight, MaterialId,
    MotionBlur, Outline, PassStage, Post, Projection, Quality, QualityGovernor, SceneBodies,
    SceneFrame, SceneGroup, SceneInstance, SceneMesh, ScenePass, SceneSprite, SceneVertex, Shape,
    ToneCurve, Vec3, affine, vec3,
};
use viso_ui::scenes::{SceneLabel, SceneModels, SceneSlot};
use viso_ui::{Asset, FrameWork, NodeStore, Rgba, SceneTarget};

/// One shape of a composite model, in metres about the model's centre at
/// its reference size.
#[derive(Debug, Clone, Copy)]
struct Part {
    shape: Shape,
    centre: [f32; 3],
    half: [f32; 3],
    /// A quarter turn laying the shape's `y` axis along `x` or `z`.
    lay: Lay,
    color: [f32; 3],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Lay {
    Upright,
    /// The shape's `y` along `x`.
    AlongX,
    /// The shape's `y` along `z`.
    AlongZ,
    /// Upside down.
    Flipped,
}

const fn part(shape: Shape, centre: [f32; 3], half: [f32; 3], color: [f32; 3]) -> Part {
    Part {
        shape,
        centre,
        half,
        lay: Lay::Upright,
        color,
    }
}

const fn laid(shape: Shape, centre: [f32; 3], half: [f32; 3], lay: Lay, color: [f32; 3]) -> Part {
    Part {
        shape,
        centre,
        half,
        lay,
        color,
    }
}

const SKIN: [f32; 3] = [0.93, 0.74, 0.6];
const TYRE: [f32; 3] = [0.08, 0.08, 0.09];
const WOOD: [f32; 3] = [0.42, 0.26, 0.13];

const fn wheel(x: f32, y: f32, z: f32) -> Part {
    laid(
        Shape::Cylinder,
        [x, y, z],
        [0.2, 0.09, 0.2],
        Lay::AlongX,
        TYRE,
    )
}

use Shape::{Capsule, Cone, Cube, Cylinder, Sphere};

const BOLT: [f32; 3] = [0.22, 0.22, 0.24];
const HORN: [f32; 3] = [0.95, 0.93, 0.85];
const EYE: [f32; 3] = [1.0, 0.9, 0.2];
const STEEL: [f32; 3] = [0.35, 0.37, 0.4];

const TREE: &[Part] = &[
    part(Cylinder, [0.0, -1.3, 0.0], [0.13, 0.7, 0.13], WOOD),
    part(Cone, [0.0, 0.4, 0.0], [0.9, 1.6, 0.9], [0.16, 0.48, 0.2]),
];
const ROCK: &[Part] = &[
    part(
        Sphere,
        [0.0, -0.05, 0.0],
        [0.7, 0.45, 0.6],
        [0.48, 0.48, 0.5],
    ),
    part(
        Sphere,
        [0.42, -0.25, 0.35],
        [0.26, 0.22, 0.24],
        [0.42, 0.42, 0.44],
    ),
];
const BARREL: &[Part] = &[
    part(
        Cylinder,
        [0.0, 0.0, 0.0],
        [0.4, 0.5, 0.4],
        [0.55, 0.34, 0.16],
    ),
    part(Cylinder, [0.0, 0.3, 0.0], [0.41, 0.04, 0.41], BOLT),
    part(Cylinder, [0.0, -0.3, 0.0], [0.41, 0.04, 0.41], BOLT),
];
const COIN: &[Part] = &[laid(
    Cylinder,
    [0.0; 3],
    [0.3, 0.05, 0.3],
    Lay::AlongZ,
    [1.0, 0.78, 0.18],
)];
const GEM: &[Part] = &[
    part(Cone, [0.0, 0.1, 0.0], [0.25, 0.15, 0.25], [0.3, 0.85, 0.95]),
    laid(
        Cone,
        [0.0, -0.15, 0.0],
        [0.25, 0.1, 0.25],
        Lay::Flipped,
        [0.2, 0.7, 0.9],
    ),
];
const FLAG: &[Part] = &[
    part(
        Cylinder,
        [0.0, -1.45, 0.0],
        [0.3, 0.05, 0.3],
        [0.5, 0.5, 0.52],
    ),
    part(
        Cylinder,
        [0.0, 0.0, 0.0],
        [0.05, 1.5, 0.05],
        [0.9, 0.9, 0.88],
    ),
    part(Cube, [0.42, 1.1, 0.0], [0.4, 0.26, 0.02], [0.9, 0.15, 0.15]),
];
const CAR: &[Part] = &[
    part(
        Cube,
        [0.0, -0.12, 0.0],
        [0.55, 0.26, 1.0],
        [0.85, 0.16, 0.14],
    ),
    part(
        Cube,
        [0.0, 0.34, 0.1],
        [0.48, 0.22, 0.52],
        [0.75, 0.82, 0.9],
    ),
    wheel(0.56, -0.4, -0.62),
    wheel(-0.56, -0.4, -0.62),
    wheel(0.56, -0.4, 0.62),
    wheel(-0.56, -0.4, 0.62),
];
const TRUCK: &[Part] = &[
    part(
        Cube,
        [0.0, -0.12, -0.8],
        [0.62, 0.5, 0.45],
        [0.18, 0.36, 0.78],
    ),
    part(
        Cube,
        [0.0, 0.05, 0.38],
        [0.66, 0.66, 0.9],
        [0.82, 0.82, 0.8],
    ),
    wheel(0.64, -0.8, -0.8),
    wheel(-0.64, -0.8, -0.8),
    wheel(0.64, -0.8, 0.7),
    wheel(-0.64, -0.8, 0.7),
];
const HERO: &[Part] = &[
    part(
        Capsule,
        [0.0, -0.25, 0.0],
        [0.3, 0.65, 0.3],
        [0.2, 0.45, 0.9],
    ),
    part(Sphere, [0.0, 0.62, 0.0], [0.26, 0.26, 0.26], SKIN),
];
const VILLAGER: &[Part] = &[
    part(
        Capsule,
        [0.0, -0.25, 0.0],
        [0.3, 0.6, 0.3],
        [0.55, 0.45, 0.25],
    ),
    part(Sphere, [0.0, 0.55, 0.0], [0.24, 0.24, 0.24], SKIN),
    part(Cone, [0.0, 0.82, 0.0], [0.3, 0.12, 0.3], [0.75, 0.6, 0.3]),
];
const MONSTER: &[Part] = &[
    part(Sphere, [0.0, -0.1, 0.0], [0.6, 0.7, 0.6], [0.55, 0.2, 0.65]),
    part(Cone, [0.3, 0.62, 0.0], [0.08, 0.2, 0.08], HORN),
    part(Cone, [-0.3, 0.62, 0.0], [0.08, 0.2, 0.08], HORN),
    part(Sphere, [0.2, 0.22, -0.52], [0.1, 0.1, 0.1], EYE),
    part(Sphere, [-0.2, 0.22, -0.52], [0.1, 0.1, 0.1], EYE),
];
const ROBOT: &[Part] = &[
    part(
        Cube,
        [0.0, -0.15, 0.0],
        [0.35, 0.42, 0.25],
        [0.6, 0.65, 0.7],
    ),
    part(
        Cube,
        [0.0, 0.55, 0.0],
        [0.25, 0.22, 0.22],
        [0.7, 0.74, 0.78],
    ),
    part(
        Cube,
        [0.0, 0.58, -0.22],
        [0.15, 0.04, 0.02],
        [1.0, 0.2, 0.15],
    ),
    part(Cylinder, [0.15, -0.75, 0.0], [0.08, 0.15, 0.08], STEEL),
    part(Cylinder, [-0.15, -0.75, 0.0], [0.08, 0.15, 0.08], STEEL),
];

/// A model drawn as a composite: its reference half extents (its prefab's)
/// and its parts. The models face `-z`.
fn composite(model: Model) -> Option<([f32; 3], &'static [Part])> {
    Some(match model {
        Model::Tree => ([0.3, 2.0, 0.3], TREE),
        Model::Rock => ([0.7, 0.5, 0.7], ROCK),
        Model::Barrel => ([0.4, 0.5, 0.4], BARREL),
        Model::Coin => ([0.3, 0.3, 0.3], COIN),
        Model::Gem => ([0.25, 0.25, 0.25], GEM),
        Model::Flag => ([1.0, 1.5, 1.0], FLAG),
        Model::Car => ([1.0, 0.6, 1.0], CAR),
        Model::Truck => ([1.3, 1.0, 1.3], TRUCK),
        Model::Hero => ([0.4, 0.9, 0.4], HERO),
        Model::Villager => ([0.4, 0.85, 0.4], VILLAGER),
        Model::Monster => ([0.6, 0.8, 0.6], MONSTER),
        Model::Robot => ([0.4, 0.9, 0.4], ROBOT),
        _ => return None,
    })
}

/// The shape and color of a model drawn as one shape stretched to the body.
pub(crate) fn single(model: Model) -> (Shape, [f32; 3]) {
    match model {
        Model::Capsule => (Shape::Capsule, [0.9, 0.58, 0.3]),
        Model::Sphere => (Shape::Sphere, [0.85, 0.35, 0.3]),
        Model::Cylinder => (Shape::Cylinder, [0.4, 0.6, 0.85]),
        Model::Cone => (Shape::Cone, [0.95, 0.75, 0.3]),
        Model::Wedge => (Shape::Wedge, [0.7, 0.55, 0.4]),
        Model::Ground => (Shape::Cube, [0.36, 0.55, 0.32]),
        Model::Bark => (Shape::Cube, [0.40, 0.27, 0.16]),
        Model::Leaves => (Shape::Cube, [0.27, 0.52, 0.22]),
        Model::Floor => (Shape::Cube, [0.62, 0.48, 0.33]),
        Model::Brick => (Shape::Cube, [0.70, 0.45, 0.36]),
        Model::Roof => (Shape::Cube, [0.52, 0.24, 0.2]),
        Model::Road => (Shape::Cube, [0.33, 0.33, 0.35]),
        Model::Water => (Shape::Cube, [0.24, 0.45, 0.72]),
        _ => (Shape::Cube, [0.74, 0.73, 0.7]),
    }
}

/// The linear part of a body's turn: the model's `-z` along its facing.
pub(crate) fn turn(facing: [f32; 2]) -> [[f32; 3]; 3] {
    let [fx, fz] = facing;
    if fx == 0.0 && fz == 0.0 {
        return [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
    }
    // Columns: where the model's x, y and z go.
    let (x, y, z) = ([-fz, 0.0, fx], [0.0, 1.0, 0.0], [-fx, 0.0, -fz]);
    [[x[0], y[0], z[0]], [x[1], y[1], z[1]], [x[2], y[2], z[2]]]
}

/// A part's own linear part: its half extents after its lay.
fn lay(lay: Lay, half: [f32; 3]) -> [[f32; 3]; 3] {
    let [x, y, z] = half;
    match lay {
        Lay::Upright => [[x, 0.0, 0.0], [0.0, y, 0.0], [0.0, 0.0, z]],
        // Columns: the shape's x, y and z axes, scaled.
        Lay::AlongX => [[0.0, y, 0.0], [-x, 0.0, 0.0], [0.0, 0.0, z]],
        Lay::AlongZ => [[x, 0.0, 0.0], [0.0, 0.0, -z], [0.0, y, 0.0]],
        Lay::Flipped => [[x, 0.0, 0.0], [0.0, -y, 0.0], [0.0, 0.0, -z]],
    }
}

fn mul(a: &[[f32; 3]; 3], b: &[[f32; 3]; 3]) -> [[f32; 3]; 3] {
    core::array::from_fn(|i| core::array::from_fn(|j| (0..3).map(|k| a[i][k] * b[k][j]).sum()))
}

fn instance(linear: &[[f32; 3]; 3], at: [f32; 3], color: [f32; 3]) -> SceneInstance {
    affine(
        linear,
        at,
        LinearStraight::new(color[0], color[1], color[2], 1.0),
    )
}

/// Pushes `e` into `frame` as its model, lit or, when `flat`, unlit.
fn push(frame: &mut SceneFrame, e: &Extracted, flat: bool) {
    instances(e, |shape, instance| {
        frame.push_with(shape, material(flat), instance)
    });
}

/// The material a model draws in: lit or, when `flat`, unlit.
fn material(flat: bool) -> MaterialId {
    if flat {
        MaterialId::UNLIT
    } else {
        MaterialId::LIT
    }
}

/// Each shape of `e`'s model and its instance, in the order they draw.
fn instances(e: &Extracted, mut put: impl FnMut(Shape, SceneInstance)) {
    let model = e.model.resolve(e.kind);
    if model == Model::Hidden {
        return;
    }
    let turn = turn(e.facing);
    let at = e.position.to_array();
    let half = e.half_extents.to_array();
    match composite(model) {
        Some((reference, parts)) => {
            let stretch: [f32; 3] = core::array::from_fn(|i| {
                if reference[i] > 0.0 {
                    half[i] / reference[i]
                } else {
                    1.0
                }
            });
            let body = mul(
                &turn,
                &[
                    [stretch[0], 0.0, 0.0],
                    [0.0, stretch[1], 0.0],
                    [0.0, 0.0, stretch[2]],
                ],
            );
            for p in parts {
                let linear = mul(&body, &lay(p.lay, p.half));
                let centre: [f32; 3] = core::array::from_fn(|r| {
                    at[r] + (0..3).map(|k| body[r][k] * p.centre[k]).sum::<f32>()
                });
                put(p.shape, instance(&linear, centre, p.color));
            }
        }
        None => {
            let (shape, color) = single(model);
            let linear = mul(&turn, &lay(Lay::Upright, half));
            put(shape, instance(&linear, at, color));
        }
    }
}

/// Where `e`'s glTF model goes: its origin at the bottom of the body, turned
/// to its facing, at the model's own size.
fn model_transform(e: &Extracted) -> Mat4 {
    let turn = turn(e.facing);
    let at = e.position.to_array();
    let foot = [at[0], at[1] - e.half_extents.y, at[2]];
    let mut v = [0.0; 16];
    for c in 0..3 {
        for r in 0..3 {
            v[c * 4 + r] = turn[r][c];
        }
    }
    v[12..15].copy_from_slice(&foot);
    v[15] = 1.0;
    Mat4 { v }
}

/// What a fill draws glTF models with: the models of its slot, and the
/// asset of each resource the view ships.
pub(crate) struct Models<'a, 'b> {
    pub(crate) models: &'a mut SceneModels<'b>,
    pub(crate) asset: &'a dyn Fn(ResourceId) -> Option<Asset>,
}

/// The color of debug shapes.
const DEBUG: [f32; 3] = [0.25, 1.0, 0.35];
/// How wide a debug line is, in pixels.
const DEBUG_WIDTH: f32 = 2.0;

/// A debug line from `from` to `to`, two pixels wide, hidden behind what
/// stands in front of it.
fn push_line(frame: &mut SceneFrame, from: Vec3, to: Vec3) {
    let color = LinearStraight::new(DEBUG[0], DEBUG[1], DEBUG[2], 1.0);
    frame.push_line(from, to, color, DEBUG_WIDTH);
}

/// A bar's width and height, in metres, and how far its fill stands in
/// front of its back.
const BAR: [f32; 3] = [0.9, 0.11, 0.01];
/// A bar's back, linear RGB.
const BAR_BACK: [f32; 3] = [0.02, 0.02, 0.025];

/// Pushes `bar` into `frame` facing `camera`: a dark back and, inset in
/// front of it, its fill from the left.
fn push_bar(frame: &mut SceneFrame, camera: &Camera, bar: &StageBar) {
    let forward = camera.target - camera.eye;
    if forward.length() < 1e-6 {
        return;
    }
    let forward = forward.normalize();
    let right = forward.cross(camera.up);
    if right.length() < 1e-6 {
        return;
    }
    let right = right.normalize();
    let up = right.cross(forward);
    let quad = |frame: &mut SceneFrame, centre: Vec3, w: f32, h: f32, color: [f32; 3]| {
        let (a, b, c) = (right * (w * 0.5), up * (h * 0.5), forward * 0.002);
        let linear = [[a.x, b.x, c.x], [a.y, b.y, c.y], [a.z, b.z, c.z]];
        let color = LinearStraight::new(color[0], color[1], color[2], 1.0);
        frame.push_unlit(Shape::Cube, affine(&linear, centre.to_array(), color));
    };
    let [w, h, lift] = BAR;
    quad(frame, bar.at, w, h, BAR_BACK);
    let f = bar.fraction.clamp(0.0, 1.0);
    if f > 0.0 {
        let inner = w - h * 0.4;
        let fill = inner * f;
        let centre = bar.at - right * ((inner - fill) * 0.5) - forward * lift;
        quad(frame, centre, fill, h * 0.6, bar.color);
    }
}

/// Pushes a debug shape into `frame`, seen from `eye`: a line, or a box's
/// twelve edges.
fn push_debug(frame: &mut SceneFrame, shape: &DebugShape) {
    match *shape {
        DebugShape::Line { from, to } => push_line(frame, from, to),
        DebugShape::Box {
            center,
            half_extents,
        } => {
            let (c, h) = (center, half_extents);
            let corner = |i: u32| {
                let s = |bit: u32| if i & bit != 0 { 1.0 } else { -1.0 };
                c + vec3(h.x * s(1), h.y * s(2), h.z * s(4))
            };
            for i in 0..8u32 {
                for bit in [1, 2, 4] {
                    if i & bit == 0 {
                        push_line(frame, corner(i), corner(i | bit));
                    }
                }
            }
        }
    }
}

/// A chunk of debris: a box turned by its quaternion.
fn push_chunk(frame: &mut SceneFrame, c: &DebrisChunk, flat: bool) {
    let [x, y, z, w] = c.turn;
    let r = [
        [
            1.0 - 2.0 * (y * y + z * z),
            2.0 * (x * y - w * z),
            2.0 * (x * z + w * y),
        ],
        [
            2.0 * (x * y + w * z),
            1.0 - 2.0 * (x * x + z * z),
            2.0 * (y * z - w * x),
        ],
        [
            2.0 * (x * z - w * y),
            2.0 * (y * z + w * x),
            1.0 - 2.0 * (x * x + y * y),
        ],
    ];
    let linear = core::array::from_fn(|i| core::array::from_fn(|j| r[i][j] * c.half[j]));
    frame.push_with(
        Shape::Cube,
        material(flat),
        instance(&linear, c.at, c.color),
    );
}

/// A soft prop as last drawn: its mesh, a cloth's both sides, uploaded
/// once while it is drawn; its particles then and the vertices drawn of
/// them.
#[derive(Debug, Clone)]
struct DrawnSoft {
    owner: viso_game::EntityId,
    kind: SoftKind,
    color: [f32; 3],
    positions: Vec<[f32; 3]>,
    mesh: Arc<SceneMesh>,
    vertices: Vec<SceneVertex>,
}

impl DrawnSoft {
    fn is(&self, s: &StageSoft) -> bool {
        self.owner == s.owner
            && self.kind == s.kind
            && self.color == s.color
            && self.positions == s.positions()
    }
}

/// `soft`'s vertices: each particle with the mean of its triangles'
/// normals, weighted by their areas; a cloth's again behind it, facing
/// the other way.
fn soft_vertices(soft: &StageSoft, out: &mut Vec<SceneVertex>) {
    let p = soft.positions();
    let mut normals = vec![[0.0f32; 3]; p.len()];
    for t in soft.triangles() {
        let [a, b, c] = t.map(|i| p[i as usize]);
        let (u, v) = (
            [b[0] - a[0], b[1] - a[1], b[2] - a[2]],
            [c[0] - a[0], c[1] - a[1], c[2] - a[2]],
        );
        let n = [
            u[1] * v[2] - u[2] * v[1],
            u[2] * v[0] - u[0] * v[2],
            u[0] * v[1] - u[1] * v[0],
        ];
        for &i in t {
            for k in 0..3 {
                normals[i as usize][k] += n[k];
            }
        }
    }
    out.clear();
    let sides: &[f32] = match soft.kind {
        SoftKind::Jelly => &[1.0],
        SoftKind::Cloth => &[1.0, -1.0],
    };
    for &side in sides {
        out.extend(p.iter().zip(&normals).map(|(&position, n)| {
            let l = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
            let normal = if l > 1e-12 {
                n.map(|c| c * side / l)
            } else {
                [0.0, side, 0.0]
            };
            SceneVertex {
                position,
                normal,
                uv: [0.0; 2],
                tangent: [1.0, 0.0, 0.0, 1.0],
            }
        }));
    }
}

/// The mesh `soft` is drawn by, over `vertices` (as [`soft_vertices`]
/// writes them): its triangles, and a cloth's wound the other way over
/// its back.
fn soft_mesh(soft: &StageSoft, vertices: Vec<SceneVertex>) -> Arc<SceneMesh> {
    let n = soft.positions().len() as u32;
    let mut indices: Vec<u32> = soft.triangles().iter().flatten().copied().collect();
    if soft.kind == SoftKind::Cloth {
        indices.extend(
            soft.triangles()
                .iter()
                .flat_map(|t| [t[0] + n, t[2] + n, t[1] + n]),
        );
    }
    Arc::new(SceneMesh::new(vertices, &[], &indices))
}

/// Draws `d`, lit or, when `flat`, unlit.
fn push_soft(frame: &mut SceneFrame, d: &DrawnSoft, flat: bool) {
    const IDENTITY: [[f32; 3]; 3] = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
    frame.push_deformed(
        &d.mesh,
        material(flat),
        instance(&IDENTITY, [0.0; 3], d.color),
        &d.vertices,
    );
}

/// The renderer's camera for a stage's view.
pub fn camera_of(view: &CameraView) -> Camera {
    Camera {
        eye: view.eye,
        target: view.target,
        up: view.up,
        projection: if view.ortho > 0.0 {
            Projection::Orthographic { height: view.ortho }
        } else {
            Projection::Perspective {
                fov_y: view.fov.clamp(1.0, 179.0).to_radians(),
            }
        },
        near: view.near.max(1e-3),
        far: if view.far > view.near {
            view.far
        } else {
            f32::INFINITY
        },
    }
}

/// The look of a game's scene: a sky that the fog fades into, as the
/// stage's atmosphere has the air when it sets one, or, `flat`, no fog over
/// a clear background.
fn lighting(flat: bool, air: Option<Atmosphere>) -> (Lighting, LinearStraight) {
    if flat {
        let clear = Lighting {
            fog_density: 0.0,
            ..Lighting::default()
        };
        return (clear, LinearStraight::new(0.0, 0.0, 0.0, 0.0));
    }
    let air = air.unwrap_or(Atmosphere::CLEAR);
    let lighting = Lighting {
        fog: air.fog,
        fog_density: air.density,
        fog_start: air.start,
        fog_falloff: air.falloff,
        fog_height: air.height,
        ..Lighting::default()
    };
    let sky = air.sky;
    (lighting, LinearStraight::new(sky[0], sky[1], sky[2], 1.0))
}

/// What one viewport last drew of the World, so a fill that reads the same
/// draws nothing new.
#[derive(Debug, Default)]
pub struct WorldScene {
    slots: viso_game::RenderSlots,
    /// By render slot: each body as last drawn; a free slot's is stale.
    bodies: Vec<Option<Extracted>>,
    sprites: Vec<ParticleSprite>,
    debris: Vec<DebrisChunk>,
    softs: Vec<DrawnSoft>,
    /// The ropes' tubes as last drawn: each path, its mesh and vertices.
    tubes: Vec<(crate::tube::TubePath, Arc<SceneMesh>, Vec<SceneVertex>)>,
    /// The carved bodies as last drawn: each body, its solid and the group
    /// placing it, and whether they were drawn flat.
    carved: Vec<(crate::carve::CarvedBody, Arc<SceneMesh>, Arc<SceneGroup>)>,
    carved_flat: bool,
    /// The voxel terrain as last drawn.
    voxels: crate::voxel::VoxelDrawn,
    /// The colour table the look names, by its resource, once read: `None`
    /// for one that does not parse.
    lut: Option<(u64, Option<Arc<ColorLut>>)>,
    /// The passes its viewport draws the picture through, in light and as
    /// shown, whether they changed since the last frame, and the seconds
    /// those reading `time` have seen.
    passes: [Option<ScenePass>; 2],
    /// Each pass's own images: the texture parameter and the image bound to
    /// it.
    pass_images: [Box<[(usize, ResourceId)]>; 2],
    passes_moved: bool,
    pass_time: f32,
    /// The entities their ragdolls' bodies pose.
    ragdolls: crate::ragdoll::Ragdolls,
    shapes: Vec<DebugShape>,
    /// The lights as last drawn, each with whether it casts shadows.
    lights: Vec<(StageLight, bool)>,
    bars: Vec<StageBar>,
    /// What the renderer made of the finishes and effects drawn with, the
    /// grass grown and the scenery's revision as last drawn.
    looks: crate::scenery::Looks,
    grass: crate::scenery::GrassCache,
    scenery: Option<u64>,
    camera: Option<CameraView>,
    /// What the picture went through, and how it was graded.
    post: PostLevel,
    look: StageLook,
    /// Whether big crowds were culled on the GPU.
    gpu_cull: bool,
    /// How finely it was drawn: [`detail_of`] the stage.
    detail: (bool, StageQuality, f32),
    /// The resident static cells as last drawn, and what each draws.
    static_set: Vec<ResidentCell>,
    cells: Vec<CellDraw>,
    /// Cells that streamed in and wait for a fill to make their draws.
    cells_pending: bool,
    /// The cell the world's origin stood at as the cells were last drawn.
    origin_cells: (i32, i32),
    /// The bytes of cell groups a fill may make, and the bytes the groups
    /// held may take; past them a cell draws its proxy.
    budget: CellBudget,
    /// A cell waits for its group: the next fill draws again.
    waiting: bool,
    /// Each fill waits for the work it started off the frame (lit boxes,
    /// voxel chunks), so the same run draws the same frames.
    settled: bool,
    group_bytes: (usize, usize),
    /// The bodies the last fill changed.
    uploaded: usize,
    /// Each glTF model the last fill drew, by resource: the model resident
    /// then, if any, and its rest pose. A fill resolves each resource once,
    /// and a model reloaded under the same resource gets its pose anew.
    models: Vec<Drawn>,
    /// The animated entities' poses, the stage's animators and sockets as
    /// last drawn, and by entity, the animators' places and the bodies'
    /// slots.
    anim: crate::anim::AnimServer,
    animated: Vec<StageAnimator>,
    sockets: Vec<StageSocket>,
    anim_index: Vec<(viso_game::EntityId, u32)>,
    by_id: Vec<(viso_game::EntityId, u32)>,
    /// The Kit-drawn bodies' rows, which the renderer keeps: a body's shapes
    /// are keys `slot * PARTS ..`, and by slot, how many it holds.
    rows: SceneBodies,
    parts: Vec<u8>,
    /// Whether the rows are drawn flat, and the sockets they were written
    /// for: either changed, every row is written anew.
    rows_flat: Option<bool>,
    rows_sockets: Vec<viso_game::EntityId>,
    /// The rows of the glTF bodies drawn still in their rest pose.
    model_rows: ModelRows,
    /// An adaptive stage's tier, steered by what its frames cost.
    governor: Option<QualityGovernor>,
}

/// The share of the display's period the GPU's time on a frame is kept
/// within at [`StageQuality::Adaptive`], and the period taken where it is
/// not known.
const ADAPTIVE_SHARE: f32 = 0.85;
const ADAPTIVE_PERIOD_MS: f32 = 1000.0 / 60.0;

/// How far past the display's period a frame presents to have missed it.
const MISSED: f32 = 1.25;

/// The most shapes a Kit model draws.
const PARTS: u32 = {
    let all = [
        TREE.len(),
        ROCK.len(),
        BARREL.len(),
        COIN.len(),
        GEM.len(),
        FLAG.len(),
        CAR.len(),
        TRUCK.len(),
        HERO.len(),
        VILLAGER.len(),
        MONSTER.len(),
        ROBOT.len(),
    ];
    let mut most = 1;
    let mut i = 0;
    while i < all.len() {
        if all[i] > most {
            most = all[i];
        }
        i += 1;
    }
    most as u32
};

/// Forget slot `s`'s rows.
fn drop_rows(rows: &mut SceneBodies, parts: &mut [u8], s: u32) {
    let held = parts.get(s as usize).copied().unwrap_or(0);
    for k in 0..u32::from(held) {
        rows.remove(s * PARTS + k);
    }
    if let Some(p) = parts.get_mut(s as usize) {
        *p = 0;
    }
}

/// The rows the renderer keeps of glTF bodies whose model holds still in
/// its rest pose: each primitive in an opaque material a row, written when
/// the body, its step's motion or its model changes; those in a blended or
/// glass material are pushed every fill, sorted with the frame's.
#[derive(Debug, Default)]
struct ModelRows {
    rows: SceneBodies,
    /// By render slot: its rows' keys and what they were written for.
    slots: Vec<SlotRows>,
    /// Keys let go of, and the next never used.
    free: Vec<u32>,
    next: u32,
}

#[derive(Debug, Default)]
struct SlotRows {
    keys: Vec<u32>,
    /// The body at the latest step, its motion over it and its model, as
    /// written.
    written: Option<(Extracted, Vec3, Arc<SceneModel>)>,
    /// Whether its model has primitives drawn sorted.
    sorted: bool,
}

/// What a glTF body drawn from rows is drawn as: its render slot, the body
/// at the latest step, its motion over it and its culling cell.
#[derive(Debug, Clone, Copy)]
struct Retained {
    slot: u32,
    latest: Extracted,
    motion: Vec3,
    cell: u32,
}

impl ModelRows {
    /// Draws body `body` (as the fill interpolates it) of `model` in its
    /// rest pose `rest` from rows as `r` says: written where what they were
    /// written for changed, its sorted primitives pushed into `frame`.
    /// Whether it wrote.
    fn draw(
        &mut self,
        frame: &mut SceneFrame,
        body: &Extracted,
        r: Retained,
        (model, rest): (&Arc<SceneModel>, &Pose),
    ) -> bool {
        let s = r.slot as usize;
        if self.slots.len() <= s {
            self.slots.resize_with(s + 1, SlotRows::default);
        }
        let white = LinearStraight::new(1.0, 1.0, 1.0, 1.0);
        let slot = &mut self.slots[s];
        let same = slot
            .written
            .as_ref()
            .is_some_and(|(e, m, at)| *e == r.latest && *m == r.motion && Arc::ptr_eq(at, model));
        let wrote = !same;
        if wrote {
            let (rows, free, next) = (&mut self.rows, &mut self.free, &mut self.next);
            let mut n = 0;
            let mut sorted = false;
            let motion = [r.motion.x, r.motion.y, r.motion.z, 0.0];
            let place = model_transform(&r.latest);
            model.rigid_parts(
                rest,
                &place,
                white,
                |mesh, material, mut instance, sorts| {
                    if sorts {
                        sorted = true;
                        return;
                    }
                    instance.motion = motion;
                    let key = match slot.keys.get(n) {
                        Some(&k) => k,
                        None => {
                            let k = free.pop().unwrap_or_else(|| {
                                *next += 1;
                                *next - 1
                            });
                            slot.keys.push(k);
                            k
                        }
                    };
                    rows.put(key, mesh, material, r.cell, instance);
                    n += 1;
                },
            );
            for k in slot.keys.drain(n..) {
                rows.remove(k);
                free.push(k);
            }
            slot.sorted = sorted;
            slot.written = Some((r.latest, r.motion, model.clone()));
        }
        if slot.sorted {
            let place = model_transform(body);
            model.rigid_parts(rest, &place, white, |mesh, material, instance, sorts| {
                if sorts {
                    frame.push_with(mesh, material, instance);
                }
            });
        }
        wrote
    }

    /// Lets go of slot `s`'s rows.
    fn release(&mut self, s: u32) {
        let Some(slot) = self.slots.get_mut(s as usize) else {
            return;
        };
        for k in slot.keys.drain(..) {
            self.rows.remove(k);
            self.free.push(k);
        }
        slot.written = None;
        slot.sorted = false;
    }
}

/// A culling cell as a body bucket's cluster.
fn cluster((x, z): (i32, i32)) -> u32 {
    ((x as u16 as u32) << 16) | z as u16 as u32
}

/// The bytes of static cell groups a viewport makes a fill and holds in
/// all (`game.upload_bytes`, `game.gpu_bytes`), and the distance in metres
/// past which a cell draws its proxy rather than its group.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CellBudget {
    pub upload_bytes: usize,
    pub gpu_bytes: usize,
    pub proxy_beyond: u32,
}

impl Default for CellBudget {
    /// 4 MiB a fill, 256 MiB held, proxies past 400 m.
    fn default() -> CellBudget {
        CellBudget {
            upload_bytes: 4 << 20,
            gpu_bytes: 256 << 20,
            proxy_beyond: 400,
        }
    }
}

/// How much farther than the proxy distance a cell's group crossfades
/// into its stand-in over: dithered between them, each drawing the pixels
/// the other leaves.
const CROSSFADE: f32 = 1.1;

/// How much farther than the crossfade's end a cell keeps its group.
const PROXY_HOLD: f32 = 1.1;

/// Instances by the shape they draw.
type ByShape = Vec<(Shape, Vec<SceneInstance>)>;

/// A resident static cell as drawn: its Kit boxes' instances by shape, in
/// the order its boxes give them, and its glTF boxes as bodies, which come
/// after (a cell's batches are ordered Kit first). Made when the cell
/// arrives or its removed boxes change. The Kit boxes draw as one retained
/// group, uploaded once, and each of its scatter batches as a group of its
/// own within the batch's reach; until they are made, and while the budget
/// holds the cell out, its proxy (its boxes' skyline,
/// [`skyline`](crate::skyline)) draws in place of its boxes, and its
/// scatter not at all.
#[derive(Debug)]
struct CellDraw {
    cell: ResidentCell,
    /// Its data as the world holds it now.
    data: Arc<StaticCell>,
    /// How far what it draws moved since it was made: the world's origin
    /// moved since by the opposite. Everything it holds stands where it was
    /// made; what it draws is moved by this.
    shift: Vec3,
    shapes: ByShape,
    /// Each scatter batch's reach, instances by shape, and by shape each
    /// instance's sky (what [`StaticCell::scatter_sky`] baked of its copy).
    scatter: Vec<(f32, ByShape, Vec<Vec<f32>>)>,
    assets: Vec<Extracted>,
    /// The groups of its shapes and its scatter, made in the material they
    /// were made for.
    group: Option<(Vec<Arc<SceneGroup>>, MaterialId)>,
    /// Its stand-in: its boxes' skyline, one mesh in the world.
    proxy: Option<Arc<SceneMesh>>,
    /// Its terrain tiles' meshes, and coarser ones its stand-in draws with.
    terrain: Vec<Arc<SceneMesh>>,
    terrain_far: Vec<Arc<SceneMesh>>,
    /// Its stand-in as a group, its proxy and coarse terrain, made in the
    /// material it was made for: drawn from afar, and by the lane in place
    /// of its group while the upload budget holds that back.
    far: Option<(Arc<SceneGroup>, MaterialId)>,
    /// The bytes its stand-in takes.
    far_bytes: usize,
    /// The bytes its group takes, and its centre, to rank it by distance.
    bytes: usize,
    centre: Vec3,
    /// The way toward the fixed sun its terrain was baked under.
    sun: Option<[f32; 3]>,
    /// Its glTF boxes' stand-ins merged into one mesh in the world, once
    /// each of its models is resident with one, and the bytes it takes;
    /// whether they are still looked for.
    assets_far: Option<Arc<SceneMesh>>,
    assets_bytes: usize,
    assets_waiting: bool,
    /// That mesh as a group, in the material it was made for: crossfaded
    /// with the models by the cell's distance alone, whatever the budget
    /// does with its group.
    assets_group: Option<(Arc<SceneGroup>, MaterialId)>,
    /// The part of the pixels its glTF boxes draw in this fill.
    assets_dither: Dither,
    /// Its glTF boxes' resources, each once, and its props as last held.
    asset_kinds: Vec<u64>,
    props: Option<Props>,
    /// Its Kit boxes as one mesh in the world lit by a lightmap of the
    /// fixed sun its terrain was baked under, drawn lit in place of their
    /// instances once baked; the bake under way off the frame's thread.
    lit: Option<Arc<SceneMesh>>,
    lit_bake: Option<std::thread::JoinHandle<Option<SceneMesh>>>,
    /// The bytes its Kit boxes' instances take, which the lit mesh's
    /// replace in its group's.
    shapes_bytes: usize,
}

impl CellDraw {
    fn new(cell: &ResidentCell, data: &Arc<StaticCell>) -> CellDraw {
        let mut draw = CellDraw {
            cell: cell.clone(),
            data: data.clone(),
            shift: Vec3::ZERO,
            shapes: Vec::new(),
            scatter: Vec::new(),
            assets: Vec::new(),
            group: None,
            proxy: None,
            terrain: Vec::new(),
            terrain_far: Vec::new(),
            far: None,
            far_bytes: 0,
            bytes: 0,
            centre: Vec3::ZERO,
            sun: data
                .terrain
                .iter()
                .find_map(|t| t.sun.as_ref().map(|m| m.toward)),
            assets_far: None,
            assets_bytes: 0,
            assets_waiting: false,
            assets_group: None,
            assets_dither: Dither::ALL,
            asset_kinds: Vec::new(),
            props: None,
            lit: None,
            lit_bake: None,
            shapes_bytes: 0,
        };
        // An instance among those of its shape.
        let by_shape =
            |all: &mut ByShape, shape, instance| match all.iter_mut().find(|(s, _)| *s == shape) {
                Some((_, all)) => all.push(instance),
                None => all.push((shape, vec![instance])),
            };
        for batch in &data.batches {
            let (model, asset) = match batch.mesh {
                StaticMesh::Kit(model) => (model, 0),
                StaticMesh::Asset(asset) => (Model::Auto, asset.0),
            };
            let kept = batch
                .boxes
                .iter()
                .filter(|&&i| !cell.removed.contains(i as usize));
            for &i in kept {
                let b = data.boxes[i as usize];
                let e = Extracted {
                    id: viso_game::NOBODY,
                    kind: BodyKind::Block,
                    tags: 0,
                    position: Vec3::from_array(b.at),
                    half_extents: Vec3::from_array(b.half),
                    model,
                    asset,
                    facing: [0.0, -1.0],
                };
                if asset != 0 {
                    draw.assets.push(e);
                    continue;
                }
                instances(&e, |shape, instance| {
                    by_shape(&mut draw.shapes, shape, instance)
                });
            }
        }
        let skies = scatter_sky(data);
        for (batch, skies) in data.scatter.iter().zip(&skies) {
            let mut shapes = Vec::new();
            let mut sky: Vec<Vec<f32>> = Vec::new();
            for (item, &seen) in batch.items.iter().zip(skies) {
                let e = Extracted {
                    id: viso_game::NOBODY,
                    kind: BodyKind::Block,
                    tags: 0,
                    position: Vec3::from_array(item.at),
                    half_extents: Vec3::from_array(batch.half) * item.scale,
                    model: batch.model,
                    asset: 0,
                    facing: [item.yaw.sin(), item.yaw.cos()],
                };
                instances(&e, |shape, instance| {
                    let at = shapes.iter().position(|(s, _)| *s == shape);
                    by_shape(&mut shapes, shape, instance);
                    match at {
                        Some(k) => sky[k].push(seen),
                        None => sky.push(vec![seen]),
                    }
                });
            }
            let n: usize = shapes.iter().map(|(_, all)| all.len()).sum();
            draw.bytes += n * SceneInstance::SIZE;
            draw.scatter.push((batch.reach, shapes, sky));
        }
        let occluders = if data.terrain.is_empty() {
            Vec::new()
        } else {
            data.occluders()
        };
        for tile in &data.terrain {
            let sky = tile.occlusion_by(&occluders);
            let sun = tile.sun_by(&occluders);
            let near = Arc::new(terrain_mesh(tile, &sky, sun.as_deref(), 1));
            let far = Arc::new(terrain_mesh(tile, &sky, sun.as_deref(), FAR_STRIDE));
            draw.bytes += near.bytes() + SceneInstance::SIZE;
            draw.far_bytes += far.bytes() + SceneInstance::SIZE;
            draw.terrain.push(near);
            draw.terrain_far.push(far);
        }
        let (mut lo, mut hi) = ([f32::MAX; 3], [f32::MIN; 3]);
        // Each instance's world box and tint.
        let mut boxes = Vec::new();
        for (shape, all) in &draw.shapes {
            for i in all {
                // A shape spans its unit box placed by the instance.
                let (mut a, mut b) = ([0.0; 3], [0.0; 3]);
                for k in 0..3 {
                    let r = &i.rows[k];
                    let reach = r[0].abs() + r[1].abs() + r[2].abs();
                    (a[k], b[k]) = (r[3] - reach, r[3] + reach);
                    lo[k] = lo[k].min(a[k]);
                    hi[k] = hi[k].max(b[k]);
                }
                boxes.push(Footprint {
                    lo: a,
                    hi: b,
                    shape: *shape,
                    tint: i.color,
                });
            }
            draw.bytes += all.len() * SceneInstance::SIZE;
            draw.shapes_bytes += all.len() * SceneInstance::SIZE;
        }
        if let Some(toward) = draw.sun {
            draw.lit_bake = bake_lit(&draw.shapes, &draw.terrain, toward);
        }
        if !draw.shapes.is_empty() {
            draw.centre = vec3(
                (lo[0] + hi[0]) * 0.5,
                (lo[1] + hi[1]) * 0.5,
                (lo[2] + hi[2]) * 0.5,
            );
            draw.proxy = skyline(&boxes, lo, hi).map(Arc::new);
            if let Some(mesh) = &draw.proxy {
                draw.far_bytes += mesh.bytes() + SceneInstance::SIZE;
            }
        } else if !data.scatter.is_empty() || !data.terrain.is_empty() || !draw.assets.is_empty() {
            let b = data.bounds();
            draw.centre = vec3(
                (b.min[0] + b.max[0]) * 0.5,
                (b.min[1] + b.max[1]) * 0.5,
                (b.min[2] + b.max[2]) * 0.5,
            );
        }
        draw.assets_waiting = !draw.assets.is_empty();
        for body in &draw.assets {
            if !draw.asset_kinds.contains(&body.asset) {
                draw.asset_kinds.push(body.asset);
            }
        }
        draw
    }

    /// Where its centre stands now.
    fn at(&self) -> Vec3 {
        self.centre + self.shift
    }

    /// Resolves each model its glTF boxes draw in `drawn` (asking `m` for
    /// it), making its props again where one of them changed since: the
    /// boxes of resident models still in their rest pose as one retained
    /// group, standing in its stand-in in `material` while the lane holds
    /// it back; the rest drawn each fill.
    fn hold_props(&mut self, drawn: &mut Vec<Drawn>, m: &mut Models<'_, '_>, material: MaterialId) {
        // A resource resolves once a fill: asking again finds it.
        let mut same = self.props.is_some();
        for (k, &r) in self.asset_kinds.iter().enumerate() {
            let d = resolve(drawn, m, r);
            let now = drawn[d].model.as_ref().map(|(model, _)| model);
            same &= self
                .props
                .as_ref()
                .and_then(|p| p.models.get(k))
                .is_some_and(|was| match (was, now) {
                    (Some(a), Some(b)) => Arc::ptr_eq(a, b),
                    (None, None) => true,
                    _ => false,
                });
        }
        if same {
            return;
        }
        let models = self
            .asset_kinds
            .iter()
            .map(|&r| {
                let d = resolve(drawn, m, r);
                drawn[d].model.as_ref().map(|(model, _)| model.clone())
            })
            .collect();
        let white = LinearStraight::new(1.0, 1.0, 1.0, 1.0);
        let mut group = SceneGroup::new();
        let mut rest = Vec::new();
        for (i, body) in self.assets.iter().enumerate() {
            let d = resolve(drawn, m, body.asset);
            let placed = drawn[d].model.as_ref().is_some_and(|(model, pose)| {
                group.push_model(model, pose, &model_transform(body), white)
            });
            if !placed {
                rest.push(i as u32);
            }
        }
        let group = (!group.is_empty()).then(|| {
            if let Some(stand_in) = self.assets_stand_in(material) {
                group.set_stand_in(stand_in);
            }
            Arc::new(group)
        });
        self.props = Some(Props {
            models,
            group,
            rest,
        });
    }

    /// Looks for its glTF boxes' stand-ins in `m` while they are still
    /// looked for, merging them into one mesh once each model is resident:
    /// none where a model has none or the view ships no asset of it.
    fn find_assets_far(&mut self, m: &mut Models<'_, '_>) {
        if !self.assets_waiting {
            return;
        }
        let mut found: Vec<(u64, Arc<SceneMesh>)> = Vec::new();
        for body in &self.assets {
            if found.iter().any(|(r, _)| *r == body.asset) {
                continue;
            }
            let Some(asset) = (m.asset)(ResourceId(body.asset)) else {
                self.assets_waiting = false;
                return;
            };
            if m.models.model(&asset).is_none() {
                return;
            }
            let Some(mesh) = m.models.stand_in(&asset) else {
                self.assets_waiting = false;
                return;
            };
            found.push((body.asset, mesh));
        }
        self.assets_waiting = false;
        let parts = self.assets.iter().filter_map(|body| {
            let (_, mesh) = found.iter().find(|(r, _)| *r == body.asset)?;
            Some((&**mesh, model_transform(body)))
        });
        let mesh = SceneMesh::merged(parts);
        self.assets_bytes = mesh.bytes() + SceneInstance::SIZE;
        self.assets_far = Some(Arc::new(mesh));
    }

    /// Its glTF boxes' stand-in as a group, in `material`; `None` until
    /// it is found.
    fn assets_stand_in(&mut self, material: MaterialId) -> Option<Arc<SceneGroup>> {
        let mesh = self.assets_far.as_ref()?;
        match &self.assets_group {
            Some((g, m)) if *m == material => Some(g.clone()),
            _ => {
                let mut group = SceneGroup::new();
                group.push_mesh(mesh, material, PLACED);
                let group = Arc::new(group);
                self.assets_group = Some((group.clone(), material));
                Some(group)
            }
        }
    }

    /// Takes its lit boxes once their bake is done, waiting for it when
    /// `wait`: its groups are made again to draw them. Whether one is still
    /// under way.
    fn poll_lit(&mut self, wait: bool) -> bool {
        let Some(bake) = &self.lit_bake else {
            return false;
        };
        if !wait && !bake.is_finished() {
            return true;
        }
        let baked = self.lit_bake.take().and_then(|b| b.join().ok().flatten());
        if let Some(mesh) = baked {
            self.bytes = self.bytes - self.shapes_bytes + mesh.bytes() + SceneInstance::SIZE;
            self.lit = Some(Arc::new(mesh));
            self.group = None;
        }
        false
    }

    /// Whether it draws nothing of its own as a group.
    fn is_empty(&self) -> bool {
        self.shapes.is_empty() && self.scatter.is_empty() && self.terrain.is_empty()
    }

    /// Its groups, in `material`: its boxes' and terrain's, its stand-in
    /// in their place while the lane holds them back, then each scatter
    /// batch's.
    fn make_groups(&mut self, material: MaterialId) -> Vec<Arc<SceneGroup>> {
        let mut groups = Vec::with_capacity(1 + self.scatter.len());
        if !self.shapes.is_empty() || !self.terrain.is_empty() {
            let mut group = SceneGroup::new();
            if let Some(stand_in) = self.stand_in(material) {
                group.set_stand_in(stand_in);
            }
            match &self.lit {
                Some(lit) if material == MaterialId::LIT => group.push_mesh(lit, material, PLACED),
                _ => {
                    for (shape, all) in &self.shapes {
                        group.push_all(*shape, material, all);
                    }
                }
            }
            for mesh in &self.terrain {
                group.push_mesh(mesh, ground(material), PLACED);
            }
            groups.push(Arc::new(group));
        }
        // Lit, each copy takes the sky it sees as its ambient light's
        // share: its tint's alpha, premultiplied, in the baked material.
        let baked = ground(material);
        for (reach, shapes, skies) in &self.scatter {
            let mut group = SceneGroup::new();
            for ((shape, all), sky) in shapes.iter().zip(skies) {
                if baked == material {
                    group.push_all(*shape, material, all);
                    continue;
                }
                let seen: Vec<SceneInstance> = all
                    .iter()
                    .zip(sky)
                    .map(|(i, &s)| {
                        let s = s.max(MIN_SKY);
                        SceneInstance {
                            color: i.color.map(|c| c * s),
                            ..*i
                        }
                    })
                    .collect();
                group.push_all(*shape, baked, &seen);
            }
            group.set_reach(*reach);
            groups.push(Arc::new(group));
        }
        self.group = Some((groups.clone(), material));
        groups
    }

    /// Its stand-in as a group, in `material`: its skyline and its coarse
    /// terrain, uploaded once rather than pushed every fill; `None` with
    /// neither.
    fn stand_in(&mut self, material: MaterialId) -> Option<Arc<SceneGroup>> {
        if self.terrain_far.is_empty() && self.proxy.is_none() {
            return None;
        }
        match &self.far {
            Some((g, m)) if *m == material => Some(g.clone()),
            _ => {
                let mut group = SceneGroup::new();
                if let Some(mesh) = &self.proxy {
                    group.push_mesh(mesh, material, PLACED);
                }
                for mesh in &self.terrain_far {
                    group.push_mesh(mesh, ground(material), PLACED);
                }
                let group = Arc::new(group);
                self.far = Some((group.clone(), material));
                Some(group)
            }
        }
    }
}

/// A cell's glTF boxes as drawn: the model each of its resources resolved
/// to when made, those boxes whose model is resident and holds still as
/// one retained group, and the others' places among its boxes.
#[derive(Debug)]
struct Props {
    models: Vec<Option<Arc<SceneModel>>>,
    group: Option<Arc<SceneGroup>>,
    rest: Vec<u32>,
}

/// A lit cell's texel, in metres.
const LIT_TEXEL: f32 = 0.25;

/// The most texels a side a lit cell's lightmap takes.
const LIT_MOST: u32 = 1024;

/// The most triangles of Kit boxes a cell bakes a lightmap over; past them
/// its boxes draw as instances, lit by the frame alone.
const LIT_MOST_TRIANGLES: usize = 150_000;

/// The rays a lit cell's texel casts at the sky.
const LIT_SKY: OcclusionBake = OcclusionBake {
    rays: 32,
    reach: 2.0,
};

/// Starts baking `shapes` (a cell's Kit boxes' instances) into one mesh in
/// the world, unwrapped and lit by the sun toward `toward` and the sky,
/// shadowed by themselves and the cell's `terrain`, on a thread of its
/// own; none where the target has no threads or they pass
/// [`LIT_MOST_TRIANGLES`].
fn bake_lit(
    shapes: &ByShape,
    terrain: &[Arc<SceneMesh>],
    toward: [f32; 3],
) -> Option<std::thread::JoinHandle<Option<SceneMesh>>> {
    if cfg!(target_family = "wasm") || shapes.is_empty() {
        return None;
    }
    let geometry: Vec<(Vec<SceneVertex>, Vec<u32>)> = shapes
        .iter()
        .map(|(shape, _)| {
            let (v, i) = shape.geometry();
            (v, i.into_iter().map(u32::from).collect())
        })
        .collect();
    let triangles: usize = geometry
        .iter()
        .zip(shapes)
        .map(|((_, i), (_, all))| i.len() / 3 * all.len())
        .sum();
    if triangles > LIT_MOST_TRIANGLES {
        return None;
    }
    let shapes: Vec<Vec<SceneInstance>> = shapes.iter().map(|(_, all)| all.clone()).collect();
    let terrain = terrain.to_vec();
    std::thread::Builder::new()
        .name("viso-game-lightmap".into())
        .spawn(move || {
            let merged = lit_mesh(&geometry, &shapes);
            let unwrapped = merged.unwrap(LIT_TEXEL, LIT_MOST);
            let world = BakeScene::new(
                std::iter::once((&unwrapped.mesh, Mat4::IDENTITY))
                    .chain(terrain.iter().map(|t| (&**t, Mat4::IDENTITY))),
            );
            let map = world.lightmap(
                &unwrapped.mesh,
                Mat4::IDENTITY,
                unwrapped.size,
                Some(SunBake::new(toward)),
                Some(LIT_SKY),
            )?;
            Some(unwrapped.mesh.with_lightmap(map))
        })
        .ok()
}

/// Each shape's `geometry` placed by each of its instances (`shapes`, in
/// the same order), as one mesh in the world colored by their tints.
fn lit_mesh(geometry: &[(Vec<SceneVertex>, Vec<u32>)], shapes: &[Vec<SceneInstance>]) -> SceneMesh {
    let mut vertices = Vec::new();
    let mut colors = Vec::new();
    let mut indices = Vec::new();
    for ((v, idx), all) in geometry.iter().zip(shapes) {
        let unit = SceneMesh::new(v.clone(), &[], idx);
        for i in all {
            let r = &i.rows;
            let at = Mat4::from_cols_array([
                r[0][0], r[1][0], r[2][0], 0.0, r[0][1], r[1][1], r[2][1], 0.0, r[0][2], r[1][2],
                r[2][2], 0.0, r[0][3], r[1][3], r[2][3], 1.0,
            ]);
            let placed = SceneMesh::merged([(&unit, at)]);
            let first = vertices.len() as u32;
            vertices.extend_from_slice(placed.vertices());
            colors.extend(std::iter::repeat_n(i.color, placed.vertices().len()));
            indices.extend(placed.indices().iter().map(|&k| first + k));
        }
    }
    SceneMesh::new(vertices, &colors, &indices)
}

/// How much of the sky each copy `cell` scatters sees, by batch and copy:
/// baked across the cores where there are many.
fn scatter_sky(cell: &StaticCell) -> Vec<Vec<f32>> {
    if cell.scatter.is_empty() {
        return Vec::new();
    }
    let sky = viso_game::level::ScatterSky::new(cell);
    let copies: Vec<(usize, usize)> = cell
        .scatter
        .iter()
        .enumerate()
        .flat_map(|(b, batch)| (0..batch.items.len()).map(move |i| (b, i)))
        .collect();
    let mut flat = vec![0.0f32; copies.len()];
    let threads = if cfg!(target_family = "wasm") || copies.len() < 512 {
        1
    } else {
        std::thread::available_parallelism().map_or(1, |n| n.get().min(8))
    };
    if threads <= 1 {
        for (out, &(b, i)) in flat.iter_mut().zip(&copies) {
            *out = sky.of(b, i);
        }
    } else {
        let part = copies.len().div_ceil(threads);
        std::thread::scope(|s| {
            for (outs, ins) in flat.chunks_mut(part).zip(copies.chunks(part)) {
                let sky = &sky;
                s.spawn(move || {
                    for (out, &(b, i)) in outs.iter_mut().zip(ins) {
                        *out = sky.of(b, i);
                    }
                });
            }
        });
    }
    let mut flat = flat.into_iter();
    cell.scatter
        .iter()
        .map(|batch| flat.by_ref().take(batch.items.len()).collect())
        .collect()
}

/// The least sky a scattered copy is drawn seeing: its tint's alpha stays
/// above nothing.
const MIN_SKY: f32 = 0.05;

/// An instance placing a mesh as it is: its vertices are in the world.
const PLACED: SceneInstance = SceneInstance {
    rows: [
        [1.0, 0.0, 0.0, 0.0],
        [0.0, 1.0, 0.0, 0.0],
        [0.0, 0.0, 1.0, 0.0],
    ],
    color: [1.0; 4],
    motion: [0.0; 4],
};

/// How many samples a side of a terrain tile the stand-in's coarse terrain
/// skips to the next.
const FAR_STRIDE: u32 = 4;

/// The material terrain draws in where the rest draws in `material`: lit
/// ground takes its baked occlusion.
fn ground(material: MaterialId) -> MaterialId {
    if material == MaterialId::LIT {
        MaterialId::BAKED
    } else {
        material
    }
}

/// The mesh of `tile`, every `stride`th sample a side and its last: in the
/// world, lit by the tile's normals, colored by its layers, its vertex
/// colors' alpha the sky each sample sees (`sky`, in 255ths), and lit by
/// the lightmap of a fixed sun (`sun`, the tile's sun map's texels) where
/// it has one.
fn terrain_mesh(tile: &HeightTile, sky: &[u8], sun: Option<&[u8]>, stride: u32) -> SceneMesh {
    let along = |n: u32| {
        let mut at: Vec<u32> = (0..n).step_by(stride.max(1) as usize).collect();
        if at.last() != Some(&(n - 1)) {
            at.push(n - 1);
        }
        at
    };
    let (cols, rows) = (along(tile.columns), along(tile.rows));
    let mut vertices = Vec::with_capacity(cols.len() * rows.len());
    let mut colors = Vec::with_capacity(cols.len() * rows.len());
    for &j in &rows {
        for &i in &cols {
            let p = tile.point(i, j);
            vertices.push(SceneVertex {
                position: p,
                normal: tile.normal(i, j),
                uv: [p[0], p[2]],
                tangent: [1.0, 0.0, 0.0, 1.0],
            });
            let mut color = tile.color(i, j);
            color[3] = f32::from(sky[(j * tile.columns + i) as usize]) / 255.0;
            colors.push(color);
        }
    }
    // Split as the tile is, so the ground drawn is the ground stood on.
    let n = cols.len() as u32;
    let mut indices = Vec::with_capacity((cols.len() - 1) * (rows.len() - 1) * 6);
    for j in 0..rows.len() as u32 - 1 {
        for i in 0..n - 1 {
            let (a, b, c, d) = (
                j * n + i,
                j * n + i + 1,
                (j + 1) * n + i,
                (j + 1) * n + i + 1,
            );
            indices.extend_from_slice(&[a, c, b, d, b, c]);
        }
    }
    let [w, h] = tile.sun_size();
    let lightmap = sun.and_then(|texels| Lightmap::new(w, h, texels.to_vec()));
    let uv1: Vec<[f32; 2]> = match lightmap {
        // Sample `(i, j)` sits on texel `(2i, 2j)`'s centre.
        Some(_) => rows
            .iter()
            .flat_map(|&j| {
                cols.iter().map(move |&i| {
                    [
                        (2 * i) as f32 / w as f32 + 0.5 / w as f32,
                        (2 * j) as f32 / h as f32 + 0.5 / h as f32,
                    ]
                })
            })
            .collect(),
        None => Vec::new(),
    };
    let mesh = SceneMesh::new(vertices, &colors, &indices);
    match lightmap {
        Some(l) => mesh.lit_by(l, &uv1),
        None => mesh,
    }
}

/// A glTF model a fill drew bodies with.
#[derive(Debug)]
struct Drawn {
    resource: u64,
    model: Option<(Arc<SceneModel>, Pose)>,
    /// Resolved in the fill under way.
    seen: bool,
}

impl WorldScene {
    /// Fills `frame` with the World `scheduler` runs, seen from `view` or
    /// the stage's camera; `false`, leaving `frame` as it was, when neither
    /// the World as drawn nor the camera moved since the last fill.
    ///
    /// Only the bodies the sync wrote, those moving in the latest tick and
    /// those that stopped are drawn again, so a still frame costs what the
    /// stage's particles and lines do; `game.rows_uploaded` counts the
    /// bodies that changed.
    pub fn fill(
        &mut self,
        scheduler: &Scheduler,
        view: Option<CameraView>,
        frame: &mut SceneFrame,
    ) -> bool {
        self.fill_with(scheduler, view, frame, None)
    }

    /// Draws the picture through `pass` at `stage` from the next frame, in
    /// place of the one there; through none at it for `None`. `images` binds
    /// each of the pass's own texture parameters to an image the view ships:
    /// the pass draws once they are all resident.
    pub fn set_pass(
        &mut self,
        stage: PassStage,
        pass: Option<ScenePass>,
        images: &[(usize, ResourceId)],
    ) {
        let at = usize::from(stage == PassStage::Display);
        if self.passes[at] != pass || *self.pass_images[at] != *images {
            self.passes[at] = pass;
            self.pass_images[at] = images.into();
            self.passes_moved = true;
        }
    }

    /// [`fill`](Self::fill), an entity drawn as a glTF model drawn from
    /// `models` once the model is resident, as its Kit model until then.
    pub(crate) fn fill_with(
        &mut self,
        scheduler: &Scheduler,
        view: Option<CameraView>,
        frame: &mut SceneFrame,
        mut models: Option<Models<'_, '_>>,
    ) -> bool {
        let stage = scheduler.stage();
        let view = view.unwrap_or_else(|| stage.view());
        // A table read since the look named it grades the next picture.
        let lut = stage.look().lut;
        let lut_read = lut != 0
            && self.lut.as_ref().is_none_or(|(id, _)| *id != lut)
            && self.read_lut(lut, models.as_ref().map(|m| m.asset));
        self.slots.sync(scheduler.world());
        let alpha = scheduler.frame_alpha();
        let slots = &self.slots;
        let all = slots.slots();
        if self.bodies.len() < all.len() {
            self.bodies.resize(all.len(), None);
        }
        let mut uploaded = 0;
        let mut freed = false;
        let mut redraw = false;
        if self.parts.len() < all.len() {
            self.parts.resize(all.len(), 0);
        }
        // Every row anew when they change material or sockets.
        let sockets = stage.sockets();
        let looks = crate::scenery::Looks::ask(stage.scenery(), models.as_mut());
        let rewrite = self.rows_flat != Some(view.flat)
            || looks != self.looks
            || sockets
                .iter()
                .any(|s| self.rows_sockets.binary_search(&s.on).is_err())
            || self
                .rows_sockets
                .iter()
                .any(|&on| !sockets.iter().any(|s| s.on == on));
        if rewrite {
            self.looks = looks;
            self.rows_flat = Some(view.flat);
            self.rows_sockets.clear();
            self.rows_sockets.extend(sockets.iter().map(|s| s.on));
            self.rows_sockets.sort_unstable();
            self.rows_sockets.dedup();
        }
        let every = (0..all.len() as u32).filter(|_| rewrite);
        let changed = slots
            .written()
            .iter()
            .chain(slots.moving())
            .chain(slots.settled())
            .copied();
        for s in changed.chain(every) {
            let slot = &all[s as usize];
            if !slot.live {
                freed = true;
                drop_rows(&mut self.rows, &mut self.parts, s);
                self.model_rows.release(s);
                continue;
            }
            let body = slots.extracted(slot, alpha);
            if self.bodies[s as usize] != Some(body) {
                self.bodies[s as usize] = Some(body);
                // A Kit body redraws by its row's motion and the frame's lag;
                // the rest are drawn anew.
                if body.asset != 0 {
                    uploaded += 1;
                }
                redraw = true;
            }
            let socketed = self.rows_sockets.binary_search(&slot.id).is_ok();
            if body.asset == 0 || socketed {
                self.model_rows.release(s);
            }
            if body.asset != 0 || socketed {
                drop_rows(&mut self.rows, &mut self.parts, s);
                continue;
            }
            let latest = slots.extracted(slot, 1.0);
            let latest = Extracted {
                position: slot.at,
                ..latest
            };
            let m = slots.motion(slot);
            let finish = match view.flat {
                true => None,
                false => self.looks.finish(stage.scenery().finish(slot.id)),
            };
            let material = finish.unwrap_or(material(view.flat));
            let cell = cluster(slot.cell());
            let mut n = 0;
            let rows = &mut self.rows;
            instances(&latest, |shape, mut instance| {
                instance.motion = [m.x, m.y, m.z, 0.0];
                if rows.put(s * PARTS + n, shape, material, cell, instance) {
                    uploaded += 1;
                }
                n += 1;
            });
            for k in n..u32::from(self.parts[s as usize]) {
                self.rows.remove(s * PARTS + k);
            }
            self.parts[s as usize] = n as u8;
        }
        self.uploaded = uploaded;
        scheduler.note_rows_uploaded(uploaded as u64);
        let lag = 1.0 - alpha;
        let same_sprites = self.sprites.iter().copied().eq(stage.sprites());
        let same_debris = self.debris.iter().copied().eq(stage.debris());
        let tubes = crate::tube::tubes(scheduler.world(), alpha);
        let same_tubes = self.tubes.len() == tubes.len()
            && self.tubes.iter().zip(&tubes).all(|(d, t)| d.0 == *t);
        let carved = crate::carve::carved(scheduler.world(), alpha);
        // Chunks meshed off the frame keep the viewport drawing until they
        // come.
        let mut voxels_moved = self.voxels.sync(
            scheduler.world(),
            view.eye.to_array(),
            view.flat,
            material(view.flat),
        );
        if self.settled {
            voxels_moved |= self.voxels.wait();
        }
        let voxels_moved = voxels_moved || self.voxels.pending();
        let same_carved = self.carved_flat == view.flat
            && self.carved.len() == carved.len()
            && self.carved.iter().zip(&carved).all(|(d, c)| d.0 == *c);
        let same_softs = self.softs.len() == stage.softs().count()
            && self.softs.iter().zip(stage.softs()).all(|(d, s)| d.is(s));
        let same_shapes = self.shapes.iter().eq(stage.debug_shapes());
        let same_lights = self.lights.iter().copied().eq(stage.lights_casting());
        let same_bars = self.bars.iter().eq(stage.bars());
        // A paused game's animations hold still.
        let dt = if scheduler.clock().paused() {
            0.0
        } else {
            scheduler.frame_dt()
        };
        let same_animated = self.animated.as_slice() == stage.animators();
        let animating = !stage.animators().is_empty() && dt > 0.0;
        // A pass reading the clock or what it drew last draws every frame.
        let passing = self
            .passes
            .iter()
            .flatten()
            .any(|p| p.history.is_some() || p.program.layout.time.is_some());
        self.pass_time += dt;
        let same_sockets = self.sockets.as_slice() == stage.sockets();
        let world = scheduler.world();
        let same_statics = !world.sync_static_set(&mut self.static_set) && !self.cells_pending;
        // A rebase of the origin since: the cells it only moved keep what
        // they draw, moved.
        let origin = world.origin_cells();
        let rebased = (origin != self.origin_cells).then(|| {
            let cells = (
                origin.0 - self.origin_cells.0,
                origin.1 - self.origin_cells.1,
            );
            let size = world.cell_size().unwrap_or(0.0);
            (
                cells,
                -vec3(cells.0 as f32 * size, 0.0, cells.1 as f32 * size),
            )
        });
        self.origin_cells = origin;
        if !same_statics || rebased.is_some() {
            let budget = (!self.settled).then_some(CELLS_BUDGET);
            self.cells_pending =
                !redraw_cells(&self.static_set, &mut self.cells, world, budget, rebased);
        }
        self.ragdolls.begin(world, alpha, dt);
        if !redraw
            && !self.ragdolls.blending()
            && !rewrite
            && !freed
            && same_sprites
            && same_debris
            && same_softs
            && same_tubes
            && same_carved
            && !voxels_moved
            && !lut_read
            && !passing
            && !self.passes_moved
            && same_shapes
            && same_lights
            && self.scenery == Some(stage.scenery().revision())
            && !stage.scenery().animates()
            && same_bars
            && same_animated
            && !animating
            && same_sockets
            && same_statics
            && self.post == stage.post()
            && self.look == *stage.look()
            && self.gpu_cull == stage.gpu_cull()
            && self.detail == detail_of(&stage)
            && !self.waiting
            && self.camera == Some(view)
        {
            return false;
        }
        if !same_sprites {
            self.sprites.clear();
            self.sprites.extend(stage.sprites());
        }
        if !same_debris {
            self.debris.clear();
            self.debris.extend(stage.debris());
        }
        if !same_tubes {
            // A tube drawn before keeps its mesh while its length does.
            let mut was = core::mem::take(&mut self.tubes);
            for path in tubes {
                let held = was
                    .iter()
                    .position(|d| d.0.head == path.head && d.0.points.len() == path.points.len());
                let mut vertices = Vec::new();
                crate::tube::vertices(&path, &mut vertices);
                let mesh = match held {
                    Some(k) => was.swap_remove(k).1,
                    None => crate::tube::mesh(path.points.len(), vertices.clone()),
                };
                self.tubes.push((path, mesh, vertices));
            }
        }
        if !same_carved {
            // A body drawn before keeps its solid while its carves do, and
            // its group while it also stays where it was.
            let mut was = core::mem::take(&mut self.carved);
            let flat = self.carved_flat == view.flat;
            for body in carved {
                let held = was
                    .iter()
                    .position(|d| d.0.target == body.target && d.0.same_solid(&body));
                let (mesh, group) = match held.map(|k| was.swap_remove(k)) {
                    Some((d, mesh, group)) if flat && d == body => (mesh, Some(group)),
                    Some((_, mesh, _)) => (mesh, None),
                    None => (crate::carve::solid(&body), None),
                };
                let group = group.unwrap_or_else(|| {
                    let mut g = SceneGroup::new();
                    let place = instance(&body.linear(), body.at, [1.0; 3]);
                    g.push_mesh(&mesh, material(view.flat), place);
                    Arc::new(g)
                });
                self.carved.push((body, mesh, group));
            }
            self.carved_flat = view.flat;
        }
        if !same_softs {
            // A prop drawn before keeps its mesh while its shape does.
            let mut was = core::mem::take(&mut self.softs);
            for s in stage.softs() {
                let held = was.iter().position(|d| {
                    d.owner == s.owner
                        && d.kind == s.kind
                        && d.positions.len() == s.positions().len()
                });
                let mut vertices = Vec::new();
                soft_vertices(s, &mut vertices);
                let mesh = match held {
                    Some(k) => was.swap_remove(k).mesh,
                    None => soft_mesh(s, vertices.clone()),
                };
                self.softs.push(DrawnSoft {
                    owner: s.owner,
                    kind: s.kind,
                    color: s.color,
                    positions: s.positions().to_vec(),
                    mesh,
                    vertices,
                });
            }
        }
        if !same_shapes {
            self.shapes.clear();
            self.shapes.extend(stage.debug_shapes().copied());
        }
        if !same_lights {
            self.lights.clear();
            self.lights.extend(stage.lights_casting());
        }
        if !same_bars {
            self.bars.clear();
            self.bars.extend(stage.bars().copied());
        }
        if !same_animated {
            stage.animators().clone_into(&mut self.animated);
        }
        if !same_sockets {
            self.sockets.clear();
            self.sockets.extend_from_slice(stage.sockets());
        }
        let animators = stage.animators();
        self.anim_index.clear();
        self.anim_index
            .extend(animators.iter().enumerate().map(|(i, a)| (a.on, i as u32)));
        self.anim_index.sort_unstable();
        self.by_id.clear();
        // An entity drawn at a socket is drawn there, not where it is.
        self.by_id
            .extend(stage.sockets().iter().map(|s| (s.on, u32::MAX)));
        self.by_id.sort_unstable();
        self.anim.begin();
        self.camera = Some(view);
        let camera = camera_of(&view);
        frame.clear_instances();
        frame.camera = camera;
        frame.lag = lag;
        frame.push_bodies(&mut self.rows);
        (frame.lighting, frame.background) = lighting(view.flat, stage.atmosphere());
        // Ground baked under a fixed sun is lit from it, so the sun drawn
        // casts where the baked one did.
        if let Some(t) = self.cells.iter().find_map(|c| c.sun) {
            frame.lighting.direction = vec3(t[0], t[1], t[2]);
        }
        self.post = stage.post();
        self.look = *stage.look();
        frame.post = looked(post_of(view.flat, self.post), &self.look);
        frame.lut = self
            .lut
            .as_ref()
            .filter(|(id, _)| *id == self.look.lut && self.look.lut_amount > 0.0)
            .and_then(|(_, t)| t.clone());
        frame.post.grade.lut_amount = if frame.lut.is_some() {
            self.look.lut_amount
        } else {
            0.0
        };
        self.passes_moved = false;
        frame.passes.clear();
        for (pass, images) in self.passes.iter().zip(&self.pass_images) {
            let Some(pass) = pass else { continue };
            let mut textures = pass.textures;
            let mut resident = true;
            for &(slot, id) in images.iter() {
                let texture = models
                    .as_mut()
                    .and_then(|m| (m.asset)(id).and_then(|a| m.models.texture(&a)));
                resident &= texture.is_some();
                textures[slot] = texture;
            }
            if resident {
                frame.passes.push(ScenePass {
                    time: self.pass_time,
                    textures,
                    ..pass.clone()
                });
            }
        }
        self.gpu_cull = stage.gpu_cull();
        frame.gpu_cull = self.gpu_cull;
        self.detail = detail_of(&stage);
        frame.occlusion_culling = self.detail.0;
        detailed(frame, self.detail.1, self.detail.2, self.governor.as_ref());
        for drawn in &mut self.models {
            drawn.seen = false;
        }
        // Each cell's glTF boxes crossfade into their stand-in over the
        // distances its group does, drawn whole without one; those of
        // models resident and still draw as the cell's retained props.
        let eye = camera.eye;
        let want = material(view.flat);
        let mut held = 0usize;
        for cell in &mut self.cells {
            if let Some(m) = models.as_mut() {
                cell.find_assets_far(m);
            }
            let d = (cell.at() - eye).length();
            let start = self.budget.proxy_beyond as f32;
            let end = start * CROSSFADE;
            let share = ((d - start) / (end - start).max(1e-3)).clamp(0.0, 1.0);
            cell.assets_dither = Dither::ALL;
            if let Some(g) = cell.assets_stand_in(want) {
                let (near, far) = Dither::crossfade(share);
                cell.assets_dither = near;
                if !far.is_empty() {
                    held += cell.assets_bytes;
                    frame.push_group_moved(&g, far, cell.shift);
                }
            }
            match models.as_mut() {
                Some(m) if !cell.assets.is_empty() && !cell.assets_dither.is_empty() => {
                    cell.hold_props(&mut self.models, m, want);
                }
                Some(_) => {}
                None => cell.props = None,
            }
        }
        let live = self.bodies.iter().zip(all).enumerate();
        let live = live.filter(|(_, (body, slot))| slot.live && body.is_some());
        let socketed = &self.by_id;
        let (anim, anim_index) = (&mut self.anim, &self.anim_index);
        let ragdolls = &mut self.ragdolls;
        let model_rows = &mut self.model_rows;
        let mut draw = |frame: &mut SceneFrame, body: &Extracted, retain: Option<Retained>| {
            let drawn = match (&mut models, body.asset) {
                (Some(m), resource) if resource != 0 => {
                    Some(resolve(&mut self.models, m, resource))
                }
                _ => None,
            };
            match drawn.and_then(|d| self.models[d].model.as_ref()) {
                Some((model, rest)) => {
                    let play = world.played(body.id);
                    let animated = anim_index.binary_search_by(|(e, _)| e.cmp(&body.id));
                    // A model holding still in its rest pose is drawn
                    // from rows written when it moves.
                    if let Some(r) = retain {
                        if animated.is_err()
                            && play.is_none()
                            && !ragdolls.holds(body.id)
                            && model.is_rigid(rest)
                        {
                            model_rows.draw(frame, body, r, (model, rest));
                            return;
                        }
                        model_rows.release(r.slot);
                    }
                    let transform = model_transform(body);
                    let pose = match animated {
                        Ok(k) => {
                            let a = &animators[anim_index[k].1 as usize];
                            anim.pose(a, model.rig(), &transform, dt, play.as_ref())
                        }
                        Err(_) => match &play {
                            Some(play) => anim.played_pose(body.id, model.rig(), play),
                            None => rest,
                        },
                    };
                    let pose = ragdolls.pose(body.id, model.rig(), pose, &transform);
                    push_asset(frame, model, pose, &transform);
                }
                None => {
                    if let Some(r) = retain {
                        model_rows.release(r.slot);
                    }
                    push(frame, body, view.flat);
                }
            }
        };
        // The Kit bodies are the rows; the glTF ones still in their rest
        // pose are rows of their own, the rest drawn anew.
        for (s, (body, slot)) in live {
            let Some(body) = body.as_ref().filter(|b| b.asset != 0) else {
                continue;
            };
            if socketed.binary_search_by(|(e, _)| e.cmp(&body.id)).is_ok() {
                continue;
            }
            let latest = Extracted {
                position: slot.at,
                ..slots.extracted(slot, 1.0)
            };
            let retain = Retained {
                slot: s as u32,
                latest,
                motion: slots.motion(slot),
                cell: cluster(slot.cell()),
            };
            draw(frame, body, Some(retain));
        }
        // The cells nearest the camera hold groups within the budget; a
        // cell past it, or whose group waits for the next fill's upload,
        // draws its proxy.
        let mut order: Vec<usize> = (0..self.cells.len()).collect();
        order.sort_by(|&a, &b| {
            let d = |c: &CellDraw| (c.at() - eye).length();
            d(&self.cells[a]).total_cmp(&d(&self.cells[b]))
        });
        let mut made = 0usize;
        self.waiting = false;
        for &c in &order {
            let cell = &mut self.cells[c];
            if cell.poll_lit(self.settled) {
                self.waiting = true;
            }
            if cell.is_empty() {
                continue;
            }
            let d = (cell.at() - eye).length();
            let by = cell.shift;
            let start = self.budget.proxy_beyond as f32;
            let end = start * CROSSFADE;
            let share = ((d - start) / (end - start).max(1e-3)).clamp(0.0, 1.0);
            // Past the proxy distance its group crossfades into its
            // stand-in. A cell holding its group keeps it a tenth past the
            // crossfade's end, so an eye about there does not upload the
            // group again each time it comes back.
            let hold = end
                * if cell.group.is_some() {
                    PROXY_HOLD
                } else {
                    1.0
                };
            if d > hold || held + cell.bytes > self.budget.gpu_bytes {
                cell.group = None;
                if let Some(g) = cell.stand_in(want) {
                    held += cell.far_bytes;
                    frame.push_group_moved(&g, Dither::ALL, by);
                }
                continue;
            }
            let groups = match &cell.group {
                Some((g, m)) if *m == want => Some(g.clone()),
                _ if made + cell.bytes <= self.budget.upload_bytes || made == 0 => {
                    made += cell.bytes;
                    Some(cell.make_groups(want))
                }
                _ => None,
            };
            match groups {
                Some(groups) => {
                    held += cell.bytes;
                    let (near, far) = Dither::crossfade(share);
                    for g in &groups {
                        frame.push_group_moved(g, near, by);
                    }
                    if !far.is_empty()
                        && let Some(g) = cell.stand_in(want)
                    {
                        held += cell.far_bytes;
                        frame.push_group_moved(&g, far, by);
                    }
                }
                None => {
                    self.waiting = true;
                    if let Some(g) = cell.stand_in(want) {
                        held += cell.far_bytes;
                        frame.push_group_moved(&g, Dither::ALL, by);
                    }
                }
            }
        }
        self.group_bytes = (made, held);
        scheduler.note_scene_bytes(made as u64, held as u64);
        for cell in &self.cells {
            let dither = cell.assets_dither;
            let moved = |body: &Extracted| Extracted {
                position: body.position + cell.shift,
                ..*body
            };
            match &cell.props {
                Some(props) => {
                    if let Some(g) = &props.group {
                        frame.push_group_moved(g, dither, cell.shift);
                    }
                    for &i in &props.rest {
                        let body = moved(&cell.assets[i as usize]);
                        frame.push_dithered(dither, |frame| draw(frame, &body, None));
                    }
                }
                None => {
                    for body in &cell.assets {
                        let body = moved(body);
                        frame.push_dithered(dither, |frame| draw(frame, &body, None));
                    }
                }
            }
        }
        if !self.model_rows.rows.is_empty() {
            frame.push_bodies(&mut self.model_rows.rows);
        }
        if !stage.sockets().is_empty() {
            let mut by_id = core::mem::take(&mut self.by_id);
            by_id.clear();
            let live = self.bodies.iter().zip(all).enumerate();
            by_id.extend(live.filter_map(|(s, (b, slot))| {
                b.as_ref().filter(|_| slot.live).map(|b| (b.id, s as u32))
            }));
            by_id.sort_unstable();
            let anim_index = core::mem::take(&mut self.anim_index);
            let socketed = Socketed {
                animators,
                anim_index: &anim_index,
                dt,
            };
            self.draw_sockets(
                frame,
                stage.sockets(),
                view.flat,
                &by_id,
                &mut models,
                &socketed,
            );
            self.anim_index = anim_index;
            self.by_id = by_id;
        }
        self.anim.end();
        self.models.retain(|d| d.seen);
        for s in &self.sprites {
            let [r, g, b, a] = s.color;
            let color = LinearStraight::new(r, g, b, a);
            frame.push_sprite(SceneSprite::new(s.position, s.size * 0.5, color));
        }
        for chunk in &self.debris {
            push_chunk(frame, chunk, view.flat);
        }
        for soft in &self.softs {
            push_soft(frame, soft, view.flat);
        }
        for (path, mesh, vertices) in &self.tubes {
            const IDENTITY: [[f32; 3]; 3] = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
            let place = instance(&IDENTITY, [0.0; 3], path.color);
            frame.push_deformed(mesh, material(view.flat), place, vertices);
        }
        for (_, _, group) in &self.carved {
            frame.push_group(group);
        }
        self.voxels.push(frame);
        for shape in &self.shapes {
            push_debug(frame, shape);
        }
        for bar in &self.bars {
            push_bar(frame, &camera, bar);
        }
        // A flat view draws unlit.
        if !view.flat {
            for (l, cast) in &self.lights {
                frame.push_light(light_of(l, *cast));
            }
        }
        self.scenery = Some(stage.scenery().revision());
        crate::scenery::apply(
            frame,
            stage.scenery(),
            stage.wind(),
            view.flat,
            scheduler.world(),
            &mut self.grass,
            &self.looks,
        );
        true
    }

    /// Reads the colour table of resource `id` from `asset`, whether it
    /// did: held once read, `None` and reported when it does not parse; left
    /// to read again on a later fill while the view has not shipped it.
    pub(crate) fn read_lut(
        &mut self,
        id: u64,
        asset: Option<&dyn Fn(ResourceId) -> Option<Asset>>,
    ) -> bool {
        let Some(asset) = asset.and_then(|a| a(ResourceId(id))) else {
            return false;
        };
        let viso_ui::AssetSource::Bytes(bytes) = &asset.source else {
            return false;
        };
        let table = core::str::from_utf8(bytes)
            .map_err(|_| "it is not UTF-8 text".to_owned())
            .and_then(|text| ColorLut::from_cube(text).map_err(|e| e.to_string()));
        let table = match table {
            Ok(t) => Some(Arc::new(t)),
            Err(why) => {
                viso_view::queue_session_fault(format!(
                    "a look asset ({id:016x}) does not grade: {why}"
                ));
                None
            }
        };
        self.lut = Some((id, table));
        true
    }

    /// Draws each entity attached to a socket at its node of the model
    /// it is attached to, in its own model and posed by its own graph as
    /// any entity is; one whose holder draws no such node, where it is.
    /// `by_id` is the live bodies' slots by entity.
    fn draw_sockets(
        &mut self,
        frame: &mut SceneFrame,
        sockets: &[StageSocket],
        flat: bool,
        by_id: &[(viso_game::EntityId, u32)],
        models: &mut Option<Models<'_, '_>>,
        socketed: &Socketed<'_>,
    ) {
        for s in sockets {
            let slot = |id| {
                by_id
                    .binary_search_by(|(e, _)| e.cmp(&id))
                    .ok()
                    .map(|k| by_id[k].1 as usize)
            };
            let Some(child) = slot(s.on).and_then(|k| self.bodies[k]) else {
                continue;
            };
            let holder = slot(s.to).and_then(|k| self.bodies[k]);
            // The holder was drawn this fill, its model resolved and posed.
            let at = holder.and_then(|holder| {
                let d = self
                    .models
                    .iter()
                    .find(|d| d.seen && d.resource == holder.asset && holder.asset != 0)?;
                let (m, rest) = d.model.as_ref()?;
                let node = m.rig().node(&s.socket)?;
                let pose = self.anim.posed(holder.id).unwrap_or(rest);
                Some(model_transform(&holder).mul(pose.world.get(node)?))
            });
            let drawn = match (&mut *models, child.asset) {
                (Some(m), resource) if resource != 0 => {
                    Some(resolve(&mut self.models, m, resource))
                }
                _ => None,
            };
            let model = drawn.and_then(|d| self.models[d].model.as_ref());
            match (at, model) {
                (at, Some((m, rest))) => {
                    let transform = at.unwrap_or_else(|| model_transform(&child));
                    let pose = match socketed
                        .anim_index
                        .binary_search_by(|(e, _)| e.cmp(&child.id))
                    {
                        Ok(k) => {
                            let a = &socketed.animators[socketed.anim_index[k].1 as usize];
                            self.anim.pose(a, m.rig(), &transform, socketed.dt, None)
                        }
                        Err(_) => rest,
                    };
                    push_asset(frame, m, pose, &transform);
                }
                (Some(at), None) => {
                    let mut moved = child;
                    moved.position = vec3(at.v[12], at.v[13], at.v[14]);
                    push(frame, &moved, flat);
                }
                (None, None) => push(frame, &child, flat),
            }
        }
    }

    /// Takes the sounds its animations cued since the last take, each
    /// where its entity was drawn.
    pub(crate) fn take_anim_cues(&mut self) -> Vec<(viso_game::kit::Sfx, Vec3)> {
        self.anim.take_cued()
    }

    /// The entities the server animates.
    pub fn animated(&self) -> usize {
        self.anim.len()
    }

    /// The bodies the last fill drew anew.
    pub fn rows_uploaded(&self) -> usize {
        self.uploaded
    }

    /// The bytes of static cell groups the last fill made, and those its
    /// frame holds.
    pub fn group_bytes(&self) -> (usize, usize) {
        self.group_bytes
    }

    /// Bounds the static cell groups it makes a fill and holds.
    pub fn set_budget(&mut self, budget: CellBudget) {
        self.budget = budget;
    }

    /// Makes each fill wait for the work it started off the frame instead
    /// of drawing stand-ins until it comes: a recorded run then draws the
    /// same frames however busy the machine is.
    pub(crate) fn set_settled(&mut self, settled: bool) {
        self.settled = settled;
    }

    /// Forgets what it drew, so the next fill draws.
    pub fn invalidate(&mut self) {
        self.camera = None;
    }

    /// Steers an adaptive stage's tier by what `work` says its frames
    /// cost, the latest presented `interval_ms` after the last, drawing
    /// anew when it steps (whether it did); a stage not `adaptive` forgets
    /// it.
    ///
    /// A GPU that clocks itself down to fill the period reads near it
    /// however light its frames are, so a frame weighs over the budget only
    /// once frames miss the display; otherwise its GPU time, held under it,
    /// says how much room is left to step up. A missed frame weighs its GPU
    /// time alone: one the CPU made late, the GPU idle through most of it,
    /// draws no faster finer or coarser.
    fn govern(&mut self, adaptive: bool, work: FrameWork, interval_ms: f32) -> bool {
        if !adaptive {
            self.governor = None;
            return false;
        }
        let period = work.period_ms.unwrap_or(ADAPTIVE_PERIOD_MS);
        let budget = period * ADAPTIVE_SHARE;
        let governor = self
            .governor
            .get_or_insert_with(|| QualityGovernor::new(budget, Quality::High));
        let missed = interval_ms > period * MISSED;
        let work = work
            .gpu_ms
            .map(|ms| if missed { ms } else { ms.min(budget * 0.95) });
        let stepped = work.is_some_and(|ms| governor.record(ms));
        if stepped {
            self.invalidate();
        }
        stepped
    }
}

/// Whether the target pays dearly for a picture's bandwidth: a phone, a
/// browser.
const LEAN: bool = cfg!(any(
    target_os = "android",
    target_os = "ios",
    target_arch = "wasm32"
));

/// What a stage says of how finely its frames are drawn: whether they
/// leave what is hidden undrawn, their tier and their meshes' detail.
fn detail_of(stage: &Stage) -> (bool, StageQuality, f32) {
    (
        stage.occlusion_culling(),
        stage.quality(),
        stage.detail_pixels(),
    )
}

/// `frame` drawn at `quality`'s tier (as it is set at
/// [`StageQuality::Auto`], every mesh whole, every pixel; at
/// [`StageQuality::Adaptive`], `governor`'s tier and scale), its meshes'
/// simpler levels off by `pixels` where that is not `0.0`.
fn detailed(
    frame: &mut SceneFrame,
    quality: StageQuality,
    pixels: f32,
    governor: Option<&QualityGovernor>,
) {
    let tier = match quality {
        StageQuality::Adaptive => match governor {
            Some(g) => {
                g.apply(frame);
                None
            }
            None => Some(Quality::High),
        },
        StageQuality::Auto => {
            frame.lod_pixels = 0.0;
            frame.render_scale = 0.0;
            None
        }
        StageQuality::Low => Some(Quality::Low),
        StageQuality::Medium => Some(Quality::Medium),
        StageQuality::High => Some(Quality::High),
        StageQuality::Ultra => Some(Quality::Ultra),
    };
    if let Some(tier) = tier {
        tier.apply(frame);
    }
    if pixels > 0.0 {
        frame.lod_pixels = pixels;
    }
}

/// What a view's picture goes through at `level`: [`PostLevel::Auto`] a
/// glow where it is near white and smoothed edges, only the smoothing on a
/// lean target. A flat view never glows.
fn post_of(flat: bool, level: PostLevel) -> Post {
    let smooth = Post {
        fxaa: true,
        ..Post::NONE
    };
    let post = match level {
        PostLevel::Auto if LEAN => smooth,
        PostLevel::Auto | PostLevel::Glow => Post::GLOW,
        PostLevel::Off => Post::NONE,
        PostLevel::Smooth => smooth,
        PostLevel::Temporal => Post::TEMPORAL,
    };
    if flat {
        Post { bloom: 0.0, ..post }
    } else {
        post
    }
}

/// `post` graded and lensed as `look` says. A view with its post off
/// takes the look all the same: a stage that asks for one wants it.
fn looked(post: Post, look: &StageLook) -> Post {
    let curve = match look.curve {
        StageCurve::Neutral => ToneCurve::Neutral,
        StageCurve::Aces => ToneCurve::Aces,
        StageCurve::Agx => ToneCurve::Agx,
        StageCurve::Filmic => ToneCurve::Filmic,
        StageCurve::Reinhard => ToneCurve::Reinhard,
        StageCurve::Linear => ToneCurve::Linear,
    };
    let [r, g, b, a] = look.outline_color;
    Post {
        grade: Grade {
            curve,
            exposure: look.exposure,
            contrast: look.contrast,
            saturation: look.saturation,
            temperature: look.temperature,
            tint: look.tint,
            vignette: look.vignette,
            aberration: look.aberration,
            grain: look.grain,
            fade: look.fade,
            fade_amount: look.fade_amount,
            zoom: look.zoom,
            bars: look.bars,
            ..post.grade
        },
        focus: DepthOfField {
            distance: look.focus[0],
            range: look.focus[1],
            blur: look.focus[2],
        },
        outline: Outline {
            width: look.outline_width,
            color: LinearStraight::new(r, g, b, a),
            crease: if look.creases {
                Outline::INK.crease
            } else {
                0.0
            },
            ..Outline::OFF
        },
        motion_blur: MotionBlur {
            shutter: look.motion_blur,
            ..post.motion_blur
        },
        bloom_tint: look.glow_tint,
        ..post
    }
}

/// The scene light a stage light draws as, casting shadows when `cast`.
fn light_of(l: &StageLight, cast: bool) -> Light {
    let light = Light::point(l.at, l.color, l.intensity, l.range).clear_of(l.clearance);
    let light = match l.cone {
        Some(c) => light.spot(c.direction, c.inner, c.outer),
        None => light,
    };
    if cast { light.casting() } else { light }
}

/// The time a fill spends making the draws of cells that streamed in
/// beside ones drawn already; the rest wait for the fills after.
const CELLS_BUDGET: std::time::Duration = std::time::Duration::from_millis(3);

/// Makes what the resident static cells draw: a cell resident as it
/// was keeps what it drew. With a `budget`, a cell new to a set some of
/// whose cells were drawn already is made within it, one at least, the
/// others left for a later fill; a set drawn anew (the first, or one a
/// rebase renamed) is made whole. Whether every cell was made.
fn redraw_cells(
    set: &[ResidentCell],
    cells: &mut Vec<CellDraw>,
    world: &viso_game::GameWorld,
    budget: Option<std::time::Duration>,
    rebased: Option<((i32, i32), Vec3)>,
) -> bool {
    // The set as synced, its cells' data alongside, and what was drawn,
    // all by cell.
    let data = world.static_cells();
    if let Some((by_cells, by)) = rebased {
        moved_cells(set, &data, cells, by_cells, by);
    }
    let streaming = budget.filter(|_| {
        cells
            .iter()
            .any(|d| set.binary_search_by_key(&d.cell.cell, |c| c.cell).is_ok())
    });
    let start = std::time::Instant::now();
    let mut made = 0usize;
    let mut whole = true;
    let mut old = core::mem::take(cells).into_iter().peekable();
    for (cell, (_, _, data)) in set.iter().zip(&data) {
        while old.next_if(|d| d.cell.cell < cell.cell).is_some() {}
        if let Some(d) = old.next_if(|d| d.cell == *cell) {
            cells.push(d);
        } else if let Some(data) = data {
            // A cell drawn before keeps drawing what it drew until its
            // new draws are made.
            let before = old.next_if(|d| d.cell.cell == cell.cell);
            if let Some(budget) = streaming
                && made > 0
                && start.elapsed() >= budget
            {
                whole = false;
                if let Some(d) = before {
                    cells.push(d);
                }
                continue;
            }
            cells.push(CellDraw::new(cell, data));
            made += 1;
        }
    }
    whole
}

/// Keeps the draws of the cells a rebase of the origin by `by_cells`
/// (`by` metres the other way) only moved: each renamed as the cell it is
/// now and moved by `by`, where the cell it is now holds what it held
/// moved by `by` and removes what it removed. The others are let go, to
/// be made anew.
fn moved_cells(
    set: &[ResidentCell],
    data: &[(viso_game::StaticCellKey, u64, Option<Arc<StaticCell>>)],
    cells: &mut Vec<CellDraw>,
    by_cells: (i32, i32),
    by: Vec3,
) {
    cells.retain_mut(|d| {
        let key = d.cell.cell.map(|(x, z)| (x - by_cells.0, z - by_cells.1));
        let Ok(at) = set.binary_search_by_key(&key, |c| c.cell) else {
            return false;
        };
        let (now, Some(held)) = (&set[at], &data[at].2) else {
            return false;
        };
        if now.removed != d.cell.removed || d.data.shifted(by.to_array()) != **held {
            return false;
        }
        d.cell = now.clone();
        d.data = held.clone();
        d.shift += by;
        true
    });
}

/// What the sockets' entities are animated by: the stage's animators, by
/// entity, and the frame's time.
struct Socketed<'a> {
    animators: &'a [StageAnimator],
    anim_index: &'a [(viso_game::EntityId, u32)],
    dt: f32,
}

/// The place in `drawn` of `resource`, resolved once a fill: the model the
/// window holds for it, its rest pose made again when the model changed.
fn resolve(drawn: &mut Vec<Drawn>, m: &mut Models<'_, '_>, resource: u64) -> usize {
    let at = match drawn.iter().position(|d| d.resource == resource) {
        Some(at) if drawn[at].seen => return at,
        Some(at) => at,
        None => {
            drawn.push(Drawn {
                resource,
                model: None,
                seen: false,
            });
            drawn.len() - 1
        }
    };
    let d = &mut drawn[at];
    d.seen = true;
    let model = (m.asset)(ResourceId(resource)).and_then(|asset| m.models.model(&asset));
    d.model = match (model, d.model.take()) {
        (Some(new), Some((old, pose))) if Arc::ptr_eq(&new, &old) => Some((old, pose)),
        (Some(new), _) => {
            let pose = new.rig().rest_pose();
            Some((new, pose))
        }
        (None, _) => None,
    };
    at
}

/// Pushes glTF `model` in `pose`, placed by `transform`.
fn push_asset(frame: &mut SceneFrame, model: &SceneModel, pose: &Pose, transform: &Mat4) {
    let white = LinearStraight::new(1.0, 1.0, 1.0, 1.0);
    frame.push_model(model, pose, transform, white);
}

/// What a viewport keeps beside its scene: its own rig, if it has one, the
/// camera easing along it, and what it last drew.
#[derive(Debug, Default)]
struct Viewport {
    rig: Option<CameraRig>,
    camera: RigCamera,
    scene: WorldScene,
    /// The editor, its pointer samples, and whether the last frame drew it.
    editor: crate::editor::Editor,
    inbox: Option<crate::editor::Inbox>,
    editing: bool,
    bodies: Vec<Extracted>,
    flat: crate::flat::Flat,
}

/// Makes `node` a game viewport: it shows the World of the game its view
/// root runs, seen through `rig`, or the stage's camera when `None`, and a
/// press on it focuses it so the keys reach the game. What a `GameViewport`
/// node is, for a tree built in Rust.
pub fn game_viewport(store: &mut NodeStore, node: viso_ui::NodeId, rig: Option<CameraRig>) {
    if let Some(slot) = store.set_scene(node) {
        set_viewport_rig(store, slot, rig);
        store.set_focusable(node, true);
    }
}

/// Points the viewport showing `slot` at `rig`, or at the stage's camera
/// when `None`.
pub(crate) fn set_viewport_rig(store: &mut NodeStore, slot: SceneSlot, rig: Option<CameraRig>) {
    let scenes = store.scenes_mut();
    let Some(state) = scenes.state_mut(slot) else {
        return;
    };
    let viewport = state
        .get_or_insert_with(|| Box::new(Viewport::default()))
        .downcast_mut::<Viewport>();
    let Some(viewport) = viewport else {
        return;
    };
    if viewport.rig == rig {
        return;
    }
    viewport.rig = rig;
    if let Some(rig) = rig {
        viewport.camera.set(rig);
    }
    scenes.reset(slot);
}

/// Draws the picture of the viewport showing `node` through `pass` at
/// `stage`, in place of the one there; through none at it for `None`.
pub(crate) fn set_viewport_pass(
    store: &mut NodeStore,
    node: viso_ui::NodeId,
    stage: PassStage,
    pass: Option<ScenePass>,
    images: &[(usize, ResourceId)],
) {
    let Some(slot) = store.set_scene(node) else {
        return;
    };
    let scenes = store.scenes_mut();
    let Some(state) = scenes.state_mut(slot) else {
        return;
    };
    if let Some(viewport) = state
        .get_or_insert_with(|| Box::new(Viewport::default()))
        .downcast_mut::<Viewport>()
    {
        viewport.scene.set_pass(stage, pass, images);
    }
}

/// Hands the viewport showing `node` the pointer samples its surface takes
/// for the editor.
pub(crate) fn attach_inbox(
    store: &mut NodeStore,
    node: viso_ui::NodeId,
    inbox: crate::editor::Inbox,
) {
    let Some(slot) = store.set_scene(node) else {
        return;
    };
    let scenes = store.scenes_mut();
    let Some(state) = scenes.state_mut(slot) else {
        return;
    };
    if let Some(viewport) = state
        .get_or_insert_with(|| Box::new(Viewport::default()))
        .downcast_mut::<Viewport>()
    {
        viewport.inbox = Some(inbox);
    }
}

/// Takes the editor's finished drags in the viewport showing `node`.
pub fn take_viewport_edits(
    store: &mut NodeStore,
    node: viso_ui::NodeId,
) -> Vec<crate::editor::PlacedEdit> {
    let Some(slot) = store.set_scene(node) else {
        return Vec::new();
    };
    store
        .scenes_mut()
        .state_mut(slot)
        .and_then(|s| s.as_mut())
        .and_then(|s| s.downcast_mut::<Viewport>())
        .map_or_else(Vec::new, |v| v.editor.take_edits())
}

/// Fills a viewport's scene from the World `scheduler` runs, `dt` seconds
/// after the last frame; whether the frame changed.
/// A scene that is not a viewport's is left to whoever fills it.
/// Writes the stage's `labels` as the scene's, in their order: a label
/// keeps the text it had when its text did not change.
fn write_labels<'a>(
    labels: impl Iterator<Item = &'a StageLabel>,
    caption: Option<&str>,
    out: &mut Vec<SceneLabel>,
) {
    let mut k = 0;
    // A sequence's caption across the bottom, over its bars.
    let caption = caption.map(|text| (text, [0.0; 3], CAPTION, [1.0; 3], Some(CAPTION_PIN)));
    let labels = labels.map(|l| (&*l.text, l.at.to_array(), l.size, l.color, None));
    for (text, at, size, c, pin) in labels.chain(caption) {
        let color = Rgba::new(c[0], c[1], c[2], 1.0);
        match out.get_mut(k) {
            Some(was) if *was.text == *text && was.pin == pin => {
                was.at = at;
                was.size = size;
                was.color = color;
            }
            _ => {
                let label = SceneLabel {
                    text: Arc::from(text),
                    at,
                    size,
                    color,
                    pin,
                };
                if k < out.len() {
                    out[k] = label;
                } else {
                    out.push(label);
                }
            }
        }
        k += 1;
    }
    out.truncate(k);
}

/// A sequence's caption's text size, in dp, and where it is pinned.
const CAPTION: f32 = 18.0;
const CAPTION_PIN: [f32; 2] = [0.0, -0.92];

/// The editor's panels' text size, in dp.
const PANEL_TEXT: f32 = 11.0;

pub(crate) fn fill_viewport(
    mut target: SceneTarget<'_>,
    scheduler: &Scheduler,
    dt: f32,
    wake: &crate::editor::Wake,
    asset: &dyn Fn(ResourceId) -> Option<Asset>,
) -> bool {
    let adaptive = scheduler.stage().quality() == StageQuality::Adaptive;
    let reporting = crate::report::on();
    let work = if adaptive || reporting {
        target.frame_work()
    } else {
        FrameWork::default()
    };
    if reporting {
        crate::report::record(dt, work);
    }
    let Some(viewport) = target
        .state
        .as_mut()
        .and_then(|state| state.downcast_mut::<Viewport>())
    else {
        return false;
    };
    if target.fresh {
        viewport.scene.invalidate();
    }
    let view = viewport.rig.map(|_| {
        let alpha = scheduler.frame_alpha();
        viewport.camera.advance(dt, scheduler.world(), alpha);
        viewport.camera.view()
    });
    // The editor works on a paused World in a dev run: its samples
    // applied, the scene drawn again when it changed, its overlay and
    // panels over the scene. A shipped game paused is just paused.
    let paused = scheduler.clock().paused() && crate::threaded::dev_run();
    let (samples, commands) = viewport
        .inbox
        .as_ref()
        .map(|i| {
            let mut i = i.borrow_mut();
            if i.wake.is_none() {
                i.wake = Some(wake.clone());
            }
            i.editing = paused;
            (
                core::mem::take(&mut i.taken),
                core::mem::take(&mut i.commands),
            )
        })
        .unwrap_or_default();
    let shown = view.unwrap_or_else(|| scheduler.stage().view());
    let mut redraw = paused != viewport.editing;
    if paused {
        for c in commands {
            redraw |= viewport.editor.command(c, scheduler.world());
        }
    }
    if paused && !samples.is_empty() {
        let world = scheduler.world();
        world.extract(scheduler.frame_alpha(), &mut viewport.bodies);
        for p in &samples {
            redraw |= viewport.editor.pointer(p, world, &shown, &viewport.bodies);
        }
    }
    for (id, t) in viewport.editor.take_noted() {
        scheduler.note_edit(id, t);
    }
    viewport.editing = paused;
    if redraw {
        viewport.scene.invalidate();
    }
    viewport.scene.govern(adaptive, work, dt * 1000.0);
    let models = Models {
        models: &mut target.models,
        asset,
    };
    let filled = viewport
        .scene
        .fill_with(scheduler, view, target.frame, Some(models));
    viewport.flat.fill(
        &shown,
        scheduler,
        &mut |a| target.models.texture(a),
        asset,
        target.overlay,
        filled,
    );
    let cues = viewport.scene.take_anim_cues();
    if !cues.is_empty() {
        let mut stage = scheduler.stage_cues();
        for (sfx, at) in cues {
            stage.sound(sfx, Some(at));
        }
    }
    let stage = scheduler.stage();
    write_labels(stage.labels(), stage.caption(), target.labels);
    drop(stage);
    if paused {
        // The editor's panels after the stage's labels, within the label
        // nodes the viewport lends.
        let panels = viewport.editor.panels(scheduler);
        target
            .labels
            .truncate(crate::viewport::LABELS.saturating_sub(panels.len()));
        for (text, pin) in panels {
            target.labels.push(SceneLabel {
                text: Arc::from(text),
                at: [0.0; 3],
                size: PANEL_TEXT,
                color: Rgba::new(1.0, 1.0, 1.0, 1.0),
                pin: Some(pin),
            });
        }
    }
    if filled && paused {
        viewport
            .editor
            .draw_overlays(target.frame, scheduler.world());
        if viewport.editor.selected().is_some() {
            scheduler
                .world()
                .extract(scheduler.frame_alpha(), &mut viewport.bodies);
            viewport.editor.draw(target.frame, &shown, &viewport.bodies);
        }
    }
    filled
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A flat orthographic view draws every model unlit, without fog, over
    /// a clear background.
    #[test]
    fn a_flat_view_draws_unlit_and_orthographic() {
        let view = CameraView {
            eye: vec3(0.0, 5.0, 40.0),
            target: vec3(0.0, 5.0, 0.0),
            up: vec3(0.0, 1.0, 0.0),
            fov: 60.0,
            ortho: 20.0,
            flat: true,
            near: 0.1,
            far: 1000.0,
        };
        let camera = camera_of(&view);
        assert_eq!(camera.projection, Projection::Orthographic { height: 20.0 });
        let (lighting, background) = lighting(true, None);
        assert_eq!(lighting.fog_density, 0.0);
        assert_eq!(background.a, 0.0, "the UI behind shows through");

        let hero = Extracted {
            id: Default::default(),
            kind: viso_game::BodyKind::Character,
            tags: 0,
            position: vec3(0.0, 1.0, 0.0),
            half_extents: vec3(0.4, 0.9, 0.4),
            model: Model::Hero,
            facing: [1.0, 0.0],
            asset: 0,
        };
        let mut frame = SceneFrame::new();
        push(&mut frame, &hero, true);
        let materials: Vec<_> = frame.batches().map(|(m, _, _)| m).collect();
        assert_eq!(materials.len(), 2, "a body and a head");
        assert!(
            materials
                .iter()
                .all(|&m| m == viso_ui::scene3d::MaterialId::UNLIT)
        );
        let mut lit = SceneFrame::new();
        push(&mut lit, &hero, false);
        assert!(
            lit.batches()
                .all(|(m, _, _)| m == viso_ui::scene3d::MaterialId::LIT)
        );
    }

    /// A body facing `+x` turns its model's `-z` there.
    #[test]
    fn a_turn_points_the_model_along_its_facing() {
        let t = turn([1.0, 0.0]);
        let forward: [f32; 3] = core::array::from_fn(|r| -t[r][2]);
        assert_eq!(forward, [1.0, 0.0, 0.0]);
        let det = t[0][0] * (t[1][1] * t[2][2] - t[1][2] * t[2][1])
            - t[0][1] * (t[1][0] * t[2][2] - t[1][2] * t[2][0])
            + t[0][2] * (t[1][0] * t[2][1] - t[1][1] * t[2][0]);
        assert!((det - 1.0).abs() < 1e-6, "a rotation, not a mirror");
    }

    /// Every lay is a rotation of the scaled shape, so faces keep winding.
    #[test]
    fn every_lay_keeps_the_winding() {
        for l in [Lay::Upright, Lay::AlongX, Lay::AlongZ, Lay::Flipped] {
            let m = lay(l, [1.0, 2.0, 3.0]);
            let det = m[0][0] * (m[1][1] * m[2][2] - m[1][2] * m[2][1])
                - m[0][1] * (m[1][0] * m[2][2] - m[1][2] * m[2][0])
                + m[0][2] * (m[1][0] * m[2][1] - m[1][1] * m[2][0]);
            assert!((det - 6.0).abs() < 1e-5, "{l:?}: {det}");
        }
    }

    /// A debug box is its twelve edges, each a line.
    #[test]
    fn a_chunk_of_debris_draws_as_a_box_turned_by_its_quaternion() {
        let mut frame = SceneFrame::new();
        let (s, c) = (0.25f32 * core::f32::consts::PI).sin_cos();
        // A quarter turn about y: its x half along -z.
        let chunk = DebrisChunk {
            at: [1.0, 2.0, 3.0],
            turn: [0.0, s, 0.0, c],
            half: [0.5, 0.25, 0.125],
            color: [1.0, 0.0, 0.0],
        };
        push_chunk(&mut frame, &chunk, false);
        let batches: Vec<_> = frame.batches().collect();
        assert_eq!(batches.len(), 1);
        let rows = batches[0].2[0].rows;
        let column = |j: usize| [rows[0][j], rows[1][j], rows[2][j]];
        let near = |a: [f32; 3], b: [f32; 3]| (0..3).all(|k| (a[k] - b[k]).abs() < 1e-6);
        assert!(near(column(0), [0.0, 0.0, -0.5]), "{rows:?}");
        assert!(near(column(1), [0.0, 0.25, 0.0]), "{rows:?}");
        assert!(near(column(3), [1.0, 2.0, 3.0]), "{rows:?}");
    }

    #[test]
    fn a_cloth_draws_both_its_sides_and_a_jelly_its_outside() {
        let mut stage = Stage::default();
        let (cloth, jelly) = (
            viso_game::EntityId::new(1, 0),
            viso_game::EntityId::new(2, 0),
        );
        let still = viso_ui::scene3d::Quat::IDENTITY;
        stage.cloth(cloth, [0.0, 2.0, 0.0], still, [1.0, 1.0], [1.0, 0.0, 0.0]);
        stage.jelly(jelly, [3.0, 1.0, 0.0], still, 0.5, [0.0, 1.0, 0.0]);
        let mut vertices = Vec::new();
        for s in stage.softs() {
            soft_vertices(s, &mut vertices);
            let n = s.positions().len();
            let mesh = soft_mesh(s, vertices.clone());
            match s.kind {
                SoftKind::Cloth => {
                    assert_eq!(vertices.len(), 2 * n);
                    // Flat in x-y facing +z, its back facing -z.
                    assert!((vertices[0].normal[2] - 1.0).abs() < 1e-6);
                    assert!((vertices[n].normal[2] + 1.0).abs() < 1e-6);
                    assert_eq!(mesh.indices().len(), 2 * 3 * s.triangles().len());
                }
                SoftKind::Jelly => {
                    assert_eq!(vertices.len(), n);
                    // Outward: along the way from the centre.
                    for v in &vertices {
                        let r = [v.position[0] - 3.0, v.position[1] - 1.0, v.position[2]];
                        let d: f32 = (0..3).map(|k| r[k] * v.normal[k]).sum();
                        assert!(d > 0.45, "{v:?}");
                    }
                }
            }
        }
    }

    #[test]
    fn a_debug_box_draws_its_edges_as_lines() {
        let mut frame = SceneFrame::new();
        let shape = DebugShape::Box {
            center: vec3(1.0, 2.0, 3.0),
            half_extents: vec3(1.0, 0.5, 2.0),
        };
        push_debug(&mut frame, &shape);
        assert!(frame.batches().next().is_none());
        let (edges, over) = frame.lines();
        assert!(over.is_empty());
        assert_eq!(edges.len(), 12);
        let mut lengths: Vec<f32> = edges
            .iter()
            .map(|e| {
                let [a, b, _] = e.rows;
                assert_eq!(a[3], DEBUG_WIDTH);
                vec3(a[0] - b[0], a[1] - b[1], a[2] - b[2]).length()
            })
            .collect();
        lengths.sort_by(f32::total_cmp);
        let want = [1.0, 1.0, 1.0, 1.0, 2.0, 2.0, 2.0, 2.0, 4.0, 4.0, 4.0, 4.0];
        for (got, want) in lengths.iter().zip(want) {
            assert!((got - want).abs() < 1e-5, "{lengths:?}");
        }
    }

    /// The stage's labels become the scene's in their order, each keeping
    /// its text where it did not change, so its node is not shaped again.
    #[test]
    fn a_label_keeps_its_text_while_it_says_the_same() {
        let stage = |text: &str, x: f32| StageLabel {
            on: viso_game::EntityId::default(),
            at: vec3(x, 1.0, 0.0),
            text: text.into(),
            size: 12.0,
            color: [1.0, 0.5, 0.0],
        };
        let mut out = Vec::new();
        write_labels([stage("Ann", 0.0), stage("Bo", 1.0)].iter(), None, &mut out);
        assert_eq!(out.len(), 2);
        assert_eq!(out[1].at, [1.0, 1.0, 0.0]);
        let ann = Arc::clone(&out[0].text);
        write_labels([stage("Ann", 2.0)].iter(), None, &mut out);
        assert_eq!(out.len(), 1, "Bo went");
        assert!(Arc::ptr_eq(&out[0].text, &ann), "the same text kept");
        assert_eq!(out[0].at, [2.0, 1.0, 0.0]);
        assert_eq!(out[0].color, Rgba::new(1.0, 0.5, 0.0, 1.0));
        write_labels([stage("Cy", 2.0)].iter(), None, &mut out);
        assert_eq!(&*out[0].text, "Cy");
        // A caption after them, pinned to the bottom.
        write_labels([stage("Cy", 2.0)].iter(), Some("Hello."), &mut out);
        assert_eq!(out.len(), 2);
        assert_eq!((&*out[1].text, out[1].pin), ("Hello.", Some(CAPTION_PIN)));
        assert_eq!(out[0].pin, None);
    }

    /// A bar faces the camera: its back the full width, its fill the
    /// fraction of it from the left, in front of the back.
    #[test]
    fn a_bar_faces_the_camera_and_fills_from_the_left() {
        let camera = Camera {
            eye: vec3(0.0, 0.0, 10.0),
            target: Vec3::ZERO,
            ..Camera::default()
        };
        let bar = StageBar {
            at: vec3(1.0, 2.0, 0.0),
            fraction: 0.25,
            color: [1.0, 0.0, 0.0],
        };
        let mut frame = SceneFrame::new();
        push_bar(&mut frame, &camera, &bar);
        let (_, _, quads) = frame.batches().next().expect("a batch");
        assert_eq!(quads.len(), 2);
        let (back, fill) = (&quads[0].rows, &quads[1].rows);
        assert!((back[0][0] - BAR[0] * 0.5).abs() < 1e-6, "across the view");
        assert!(back[2][0].abs() < 1e-6 && back[1][1] > 0.0);
        assert!(fill[2][3] > back[2][3], "nearer the camera");
        let left = |r: &[[f32; 4]; 3]| r[0][3] - r[0][0];
        assert!(left(fill) > left(back) && left(fill) - left(back) < BAR[1]);
        assert!(fill[0][0] * 2.0 < BAR[0] * 0.3);
        let mut empty = SceneFrame::new();
        push_bar(
            &mut empty,
            &camera,
            &StageBar {
                fraction: 0.0,
                ..bar
            },
        );
        assert_eq!(empty.batches().next().map(|(_, _, q)| q.len()), Some(1));
    }

    /// Every composite fits roughly in its reference box.
    #[test]
    fn composites_fit_their_reference_size() {
        let composites = [
            Model::Tree,
            Model::Rock,
            Model::Barrel,
            Model::Coin,
            Model::Gem,
            Model::Flag,
            Model::Car,
            Model::Truck,
            Model::Hero,
            Model::Villager,
            Model::Monster,
            Model::Robot,
        ];
        for model in composites {
            let (reference, parts) = composite(model).expect("a composite");
            for p in parts {
                for (i, (c, r)) in p.centre.iter().zip(reference).enumerate() {
                    assert!(c.abs() <= r * 1.6, "{model:?} {p:?} axis {i}");
                }
            }
        }
    }

    /// The game's word on culling on the GPU reaches the frame, and a change
    /// of it draws anew.
    #[test]
    fn the_game_turns_gpu_culling_on_for_its_frames() {
        let source = "
import viso::game::{FixedUpdate, FixedFrame};
system Idle implements FixedUpdate {
    action fixed_update(frame: FixedFrame) {}
}
";
        let origin = viso_dsl::frontend::Origin {
            package: "app".to_owned(),
            module: vec!["main".to_owned()],
            language: None,
            ..Default::default()
        };
        let compiled = viso_dsl::frontend::compile_file_in(source, &origin, viso_game::natives());
        let module = compiled.behavior.bytecode().expect("bytecode");
        let mut vm =
            viso_behavior::Vm::new(std::rc::Rc::new(module), viso_behavior::Budget::default());
        vm.link(&viso_game::natives(), &[]).expect("link");
        let mut game = Scheduler::new(vm).expect("a game");
        let mut scene = WorldScene::default();
        let mut frame = SceneFrame::new();
        assert!(scene.fill(&game, None, &mut frame));
        assert!(!frame.gpu_cull, "off unless the game asks");
        assert!(!scene.fill(&game, None, &mut frame));
        game.stage_mut().set_gpu_cull(true);
        assert!(scene.fill(&game, None, &mut frame), "a change draws anew");
        assert!(frame.gpu_cull);
        // And its word on what is hidden, its tier and its detail.
        assert!(!frame.occlusion_culling);
        game.stage_mut().set_occlusion_culling(true);
        assert!(scene.fill(&game, None, &mut frame));
        assert!(frame.occlusion_culling);
        game.stage_mut().set_quality(StageQuality::Medium);
        assert!(scene.fill(&game, None, &mut frame));
        assert_eq!(frame.render_scale, 0.85);
        game.stage_mut().set_detail_pixels(3.0);
        assert!(scene.fill(&game, None, &mut frame));
        assert_eq!(frame.lod_pixels, 3.0);
        assert!(!scene.fill(&game, None, &mut frame));
    }

    /// The resident static cells draw with the bodies, once each change: a
    /// still World with the same cells draws no new frame.
    #[test]
    fn static_cells_draw_with_the_bodies_and_only_anew_when_they_change() {
        use std::sync::Arc;
        use viso_game::{StaticBox, StaticCell};

        let source = "
import viso::game::{FixedUpdate, FixedFrame};
system Idle implements FixedUpdate {
    action fixed_update(frame: FixedFrame) {}
}
";
        let origin = viso_dsl::frontend::Origin {
            package: "app".to_owned(),
            module: vec!["main".to_owned()],
            language: None,
            ..Default::default()
        };
        let compiled = viso_dsl::frontend::compile_file_in(source, &origin, viso_game::natives());
        let module = compiled.behavior.bytecode().expect("bytecode");
        let mut vm =
            viso_behavior::Vm::new(std::rc::Rc::new(module), viso_behavior::Budget::default());
        vm.link(&viso_game::natives(), &[]).expect("link");
        let game = Scheduler::new(vm).expect("a game");
        let cell = |n: usize| {
            let boxes = (0..n)
                .map(|i| StaticBox {
                    one_way: false,
                    decor: false,
                    at: [i as f32 * 2.0, 0.5, 0.0],
                    half: [0.5; 3],
                })
                .collect::<Vec<_>>();
            Arc::new(StaticCell {
                boxes,
                batches: vec![viso_game::level::StaticBatch {
                    mesh: viso_game::level::StaticMesh::Kit(Model::Cube),
                    boxes: (0..n as u32).collect(),
                }],
                scatter: Vec::new(),
                terrain: Vec::new(),
                tiles: Vec::new(),
            })
        };
        // Every instance drawn, the frame's and its groups', by material and
        // mesh, in no order.
        let all = |frame: &SceneFrame| {
            let mut all: Vec<(MaterialId, viso_ui::scene3d::MeshId, Vec<[u32; 16]>)> = Vec::new();
            let batches = frame
                .batches()
                .chain(frame.groups().flat_map(|g| g.batches()));
            for (m, mesh, instances) in batches {
                let bits = instances.iter().map(|i| {
                    let r = i.rows.as_flattened();
                    core::array::from_fn(|k| {
                        if k < 12 {
                            r[k].to_bits()
                        } else {
                            i.color[k - 12].to_bits()
                        }
                    })
                });
                match all.iter_mut().find(|(a, b, _)| (*a, *b) == (m, mesh)) {
                    Some((_, _, v)) => v.extend(bits),
                    None => all.push((m, mesh, bits.collect())),
                }
            }
            for (_, _, v) in &mut all {
                v.sort_unstable();
            }
            all.sort_by_key(|(m, mesh, _)| (*m, *mesh));
            all
        };
        let drawn = |frame: &SceneFrame| all(frame).iter().map(|(_, _, i)| i.len()).sum::<usize>();
        // What pushing each static box as a body draws, batch by batch.
        let as_bodies = |game: &Scheduler| {
            let mut statics = Vec::new();
            game.world().extract_statics(&mut statics);
            let mut frame = SceneFrame::new();
            for e in &statics {
                push(&mut frame, e, false);
            }
            frame
        };
        let same = |a: &SceneFrame, b: &SceneFrame| all(a) == all(b);

        let mut scene = WorldScene::default();
        let mut frame = SceneFrame::new();
        game.world().load_static(Some((0, 0)), cell(3));
        assert!(scene.fill(&game, None, &mut frame));
        assert_eq!(drawn(&frame), 3);
        assert!(!scene.fill(&game, None, &mut frame), "nothing changed");
        game.world().load_static(Some((1, 0)), cell(2));
        assert!(scene.fill(&game, None, &mut frame));
        assert_eq!(drawn(&frame), 5);
        assert!(same(&frame, &as_bodies(&game)));
        assert!(game.world().unload_static(Some((0, 0))));
        assert!(scene.fill(&game, None, &mut frame));
        assert_eq!(drawn(&frame), 2);

        // Composites and cubes across cells: each batch holds what pushing
        // the boxes one by one does, in that order.
        let mixed = |x: f32| {
            let models = [Model::Tree, Model::Cube, Model::Rock];
            let boxes: Vec<StaticBox> = (0..12)
                .map(|i| StaticBox {
                    one_way: false,
                    decor: false,
                    at: [x + i as f32, 0.5, 3.0],
                    half: [0.4, 0.5, 0.4],
                })
                .collect();
            let batches = (0..3)
                .map(|m| viso_game::level::StaticBatch {
                    mesh: viso_game::level::StaticMesh::Kit(models[m]),
                    boxes: (0..12u32).filter(|i| *i as usize % 3 == m).collect(),
                })
                .collect();
            Arc::new(StaticCell {
                boxes,
                batches,
                scatter: Vec::new(),
                terrain: Vec::new(),
                tiles: Vec::new(),
            })
        };
        game.world().load_static(Some((2, 0)), mixed(64.0));
        game.world().load_static(Some((3, 0)), mixed(96.0));
        assert!(scene.fill(&game, None, &mut frame));
        assert!(same(&frame, &as_bodies(&game)));

        // Each cell draws as a group of its own, its stand-in beside it for
        // the lane; within an upload budget of nothing, a fill makes one
        // group, the others drawing their stand-ins, and the fills go on
        // until every cell holds its group.
        let made = |frame: &SceneFrame| frame.groups().filter(|g| g.stand_in().is_some()).count();
        assert_eq!(made(&frame), 3);
        assert_eq!(frame.groups().count(), 3);
        let mut scene = WorldScene::default();
        scene.set_budget(CellBudget {
            upload_bytes: 0,
            gpu_bytes: usize::MAX,
            ..CellBudget::default()
        });
        let mut frame = SceneFrame::new();
        let mut fills = 0;
        while scene.fill(&game, None, &mut frame) {
            fills += 1;
            assert_eq!(made(&frame), fills.min(3));
            assert_eq!(frame.groups().count(), 3, "the others' stand-ins");
            assert!(fills <= 3);
        }
        assert_eq!(fills, 3);
        assert!(same(&frame, &as_bodies(&game)));
        assert!(
            game.counters().upload_bytes > 0,
            "the last fill made the last group"
        );
        let held = game.counters().gpu_bytes;
        assert_eq!(held as usize, drawn(&frame) * SceneInstance::SIZE);
        // Holding nothing, every cell draws its stand-in: its skyline, a
        // group uploaded once.
        let proxies: Vec<Arc<SceneMesh>> =
            scene.cells.iter().filter_map(|c| c.proxy.clone()).collect();
        assert!(!proxies.is_empty());
        let skylines = |frame: &SceneFrame| {
            frame
                .groups()
                .flat_map(|g| g.meshes())
                .filter(|(m, _, _)| proxies.iter().any(|p| Arc::ptr_eq(p, m)))
                .count()
        };
        scene.set_budget(CellBudget {
            upload_bytes: usize::MAX,
            gpu_bytes: 0,
            ..CellBudget::default()
        });
        scene.invalidate();
        assert!(scene.fill(&game, None, &mut frame));
        assert_eq!(made(&frame), 0);
        assert!(frame.batches().next().is_none(), "none pushed a fill");
        assert_eq!((drawn(&frame), skylines(&frame)), (0, proxies.len()));
        // Past the proxy distance too, held or not.
        scene.set_budget(CellBudget {
            proxy_beyond: 0,
            ..CellBudget::default()
        });
        scene.invalidate();
        assert!(scene.fill(&game, None, &mut frame));
        assert_eq!(made(&frame), 0);
        assert_eq!((drawn(&frame), skylines(&frame)), (0, proxies.len()));
        // About the distance, a cell holding its group keeps it, and one
        // drawing its stand-in keeps that, until a tenth past the
        // crossfade; within the crossfade, both are drawn, dithered.
        let eye = game.stage().view().eye;
        let d = scene
            .cells
            .iter()
            .map(|c| (c.centre - eye).length())
            .fold(f32::MAX, f32::min);
        let at = |scene: &mut WorldScene, frame: &mut SceneFrame, beyond: f32| {
            scene.set_budget(CellBudget {
                proxy_beyond: beyond as u32,
                ..CellBudget::default()
            });
            scene.invalidate();
            scene.fill(&game, None, frame);
            scene.cells.iter().filter(|c| c.group.is_some()).count()
        };
        // Whole metres: a distance where a cell holds its group only if it
        // held it already, one within the crossfade, one past the hold.
        let held_at = (d / (CROSSFADE * PROXY_HOLD)).ceil();
        let fading_at = (d / CROSSFADE).ceil();
        let gone_at = (d / (CROSSFADE * PROXY_HOLD)).floor();
        assert!(held_at * CROSSFADE < d && fading_at <= d);
        assert_eq!(
            at(&mut scene, &mut frame, held_at),
            0,
            "came within it from afar"
        );
        assert!(at(&mut scene, &mut frame, d + 1.0) >= 1);
        assert!(frame.dithered_groups().all(|(_, k)| k == Dither::ALL));
        assert!(at(&mut scene, &mut frame, fading_at) >= 1, "crossfading");
        let share = (d - fading_at) / (fading_at * CROSSFADE - fading_at).max(1e-3);
        let (near, far) = Dither::crossfade(share);
        assert!(!near.is_empty() && !far.is_empty(), "{share}");
        let parts: Vec<Dither> = frame.dithered_groups().map(|(_, k)| k).collect();
        assert!(parts.contains(&near) && parts.contains(&far), "{parts:?}");
        assert!(
            at(&mut scene, &mut frame, held_at) >= 1,
            "held a tenth past"
        );
        assert!(
            frame
                .dithered_groups()
                .all(|(g, k)| k == Dither::ALL && g.stand_in().is_none())
        );
        assert_eq!(at(&mut scene, &mut frame, gone_at), 0);
    }

    /// A cell's glTF boxes crossfade into their merged stand-in over the
    /// distances its group does, whatever the budget holds: whole near,
    /// both dithered between, the stand-in alone past; drawn whole at any
    /// distance until the stand-in is made.
    #[test]
    fn a_cells_gltf_boxes_crossfade_into_their_stand_in() {
        use std::sync::Arc;
        use viso_behavior::native::ModelRef;
        use viso_game::level::{StaticBatch, StaticMesh};
        use viso_game::{StaticBox, StaticCell};

        let source = "
import viso::game::{FixedUpdate, FixedFrame};
system Idle implements FixedUpdate {
    action fixed_update(frame: FixedFrame) {}
}
";
        let origin = viso_dsl::frontend::Origin {
            package: "app".to_owned(),
            module: vec!["main".to_owned()],
            language: None,
            ..Default::default()
        };
        let compiled = viso_dsl::frontend::compile_file_in(source, &origin, viso_game::natives());
        let module = compiled.behavior.bytecode().expect("bytecode");
        let mut vm =
            viso_behavior::Vm::new(std::rc::Rc::new(module), viso_behavior::Budget::default());
        vm.link(&viso_game::natives(), &[]).expect("link");
        let game = Scheduler::new(vm).expect("a game");
        let boxes: Vec<StaticBox> = (0..4)
            .map(|i| StaticBox {
                one_way: false,
                decor: false,
                at: [i as f32 * 3.0, 1.0, 0.0],
                half: [1.0; 3],
            })
            .collect();
        game.world().load_static(
            Some((0, 0)),
            Arc::new(StaticCell {
                boxes,
                batches: vec![StaticBatch {
                    mesh: StaticMesh::Asset(ModelRef(7)),
                    boxes: (0..4).collect(),
                }],
                scatter: Vec::new(),
                terrain: Vec::new(),
                tiles: Vec::new(),
            }),
        );
        let mut scene = WorldScene::default();
        let mut frame = SceneFrame::new();
        let at = |scene: &mut WorldScene, frame: &mut SceneFrame, beyond: f32| {
            scene.set_budget(CellBudget {
                proxy_beyond: beyond as u32,
                ..CellBudget::default()
            });
            scene.invalidate();
            scene.fill(&game, None, frame);
        };
        // Each instance pushed (the models drawn as their Kit stand-ins,
        // with no models here) and its fade.
        let fades = |frame: &SceneFrame| -> Vec<f32> {
            frame
                .batches()
                .flat_map(|(_, _, all)| all.iter().map(|i| i.motion[3]))
                .collect()
        };
        at(&mut scene, &mut frame, 0.0);
        assert_eq!(scene.cells.len(), 1);
        let eye = game.stage().view().eye;
        let d = (scene.cells[0].centre - eye).length();
        let drawn = fades(&frame).len();
        assert!(drawn >= 4, "drawn whole without a stand-in: {drawn}");
        assert!(fades(&frame).iter().all(|&f| f == 0.0));
        assert_eq!(frame.groups().count(), 0);

        // Given its stand-in, as a resident model would give it.
        let (vertices, indices) = Shape::Cube.geometry();
        let indices: Vec<u32> = indices.into_iter().map(u32::from).collect();
        let cube = SceneMesh::new(vertices, &[], &indices);
        let cell = &mut scene.cells[0];
        let mesh = SceneMesh::merged(cell.assets.iter().map(|b| (&cube, model_transform(b))));
        assert_eq!(mesh.indices().len(), 4 * indices.len());
        cell.assets_far = Some(Arc::new(mesh));
        let stand_in = |frame: &SceneFrame| -> Vec<Dither> {
            frame.dithered_groups().map(|(_, k)| k).collect()
        };
        // Near: the models alone.
        at(&mut scene, &mut frame, d + 1.0);
        assert_eq!(fades(&frame).len(), drawn);
        assert!(fades(&frame).iter().all(|&f| f == 0.0));
        assert!(stand_in(&frame).is_empty());
        // Past: the stand-in alone, even held to no bytes.
        at(&mut scene, &mut frame, 0.0);
        assert!(fades(&frame).is_empty());
        assert_eq!(stand_in(&frame), [Dither::ALL]);
        // Between: both, in the two parts of the crossfade.
        let fading_at = (d / CROSSFADE).ceil();
        at(&mut scene, &mut frame, fading_at);
        let share = (d - fading_at) / (fading_at * CROSSFADE - fading_at).max(1e-3);
        let (near, far) = Dither::crossfade(share);
        assert!(!near.is_empty() && !far.is_empty(), "{share}");
        assert_eq!(stand_in(&frame), [far]);
        assert_eq!(fades(&frame).len(), drawn);
        // The models in a band of the thresholds, every one alike.
        let banded = fades(&frame);
        assert!(
            banded.iter().all(|&f| f < 0.0 && f == banded[0]),
            "{banded:?}"
        );
    }

    #[test]
    #[ignore]
    fn how_long_far_gltf_boxes_take_to_fill() {
        use std::sync::Arc;
        use viso_behavior::native::ModelRef;
        use viso_game::level::{StaticBatch, StaticMesh};
        use viso_game::{StaticBox, StaticCell};

        let source = "
import viso::game::{FixedUpdate, FixedFrame};
system Idle implements FixedUpdate {
    action fixed_update(frame: FixedFrame) {}
}
";
        let origin = viso_dsl::frontend::Origin {
            package: "app".to_owned(),
            module: vec!["main".to_owned()],
            language: None,
            ..Default::default()
        };
        let compiled = viso_dsl::frontend::compile_file_in(source, &origin, viso_game::natives());
        let module = compiled.behavior.bytecode().expect("bytecode");
        let mut vm =
            viso_behavior::Vm::new(std::rc::Rc::new(module), viso_behavior::Budget::default());
        vm.link(&viso_game::natives(), &[]).expect("link");
        let game = Scheduler::new(vm).expect("a game");
        let n = 2000;
        let boxes: Vec<StaticBox> = (0..n)
            .map(|i| StaticBox {
                one_way: false,
                decor: false,
                at: [(i % 50) as f32 * 3.0, 1.0, (i / 50) as f32 * 3.0],
                half: [1.0; 3],
            })
            .collect();
        game.world().load_static(
            Some((0, 0)),
            Arc::new(StaticCell {
                boxes,
                batches: vec![StaticBatch {
                    mesh: StaticMesh::Asset(ModelRef(7)),
                    boxes: (0..n as u32).collect(),
                }],
                scatter: Vec::new(),
                terrain: Vec::new(),
                tiles: Vec::new(),
            }),
        );
        let mut scene = WorldScene::default();
        let mut frame = SceneFrame::new();
        scene.set_budget(CellBudget {
            proxy_beyond: 0,
            ..CellBudget::default()
        });
        let mut time = |scene: &mut WorldScene| {
            let t = std::time::Instant::now();
            for _ in 0..100 {
                scene.invalidate();
                scene.fill(&game, None, &mut frame);
            }
            t.elapsed() / 100
        };
        let whole = time(&mut scene);
        let (vertices, indices) = Shape::Cube.geometry();
        let indices: Vec<u32> = indices.into_iter().map(u32::from).collect();
        let cube = SceneMesh::new(vertices, &[], &indices);
        let cell = &mut scene.cells[0];
        let t = std::time::Instant::now();
        let mesh = SceneMesh::merged(cell.assets.iter().map(|b| (&cube, model_transform(b))));
        let merged = t.elapsed();
        cell.assets_far = Some(Arc::new(mesh));
        let far = time(&mut scene);
        eprintln!(
            "{n} glTF boxes past the proxy distance: a fill {whole:?} drawn, {far:?} as their stand-in (merged in {merged:?})"
        );
    }

    /// A cell's scatter draws as a group of its own within the scatter's
    /// reach, apart from its boxes': each copy what a body of its model,
    /// size and turn draws.
    #[test]
    fn a_cells_scatter_draws_as_a_group_within_its_reach() {
        use std::sync::Arc;
        use viso_game::level::{ScatterBatch, ScatterItem, StaticBatch, StaticMesh};
        use viso_game::{StaticBox, StaticCell};

        let source = "
import viso::game::{FixedUpdate, FixedFrame};
system Idle implements FixedUpdate {
    action fixed_update(frame: FixedFrame) {}
}
";
        let origin = viso_dsl::frontend::Origin {
            package: "app".to_owned(),
            module: vec!["main".to_owned()],
            language: None,
            ..Default::default()
        };
        let compiled = viso_dsl::frontend::compile_file_in(source, &origin, viso_game::natives());
        let module = compiled.behavior.bytecode().expect("bytecode");
        let mut vm =
            viso_behavior::Vm::new(std::rc::Rc::new(module), viso_behavior::Budget::default());
        vm.link(&viso_game::natives(), &[]).expect("link");
        let game = Scheduler::new(vm).expect("a game");
        let item = |x: f32, yaw: f32| ScatterItem {
            at: [x, 0.5, 2.0],
            yaw,
            scale: 1.2,
        };
        let rocks = ScatterBatch {
            model: Model::Rock,
            half: [0.7, 0.5, 0.7],
            reach: 40.0,
            items: vec![item(1.0, 0.0), item(3.0, 1.0), item(5.0, 2.5)],
        };
        game.world().load_static(
            Some((0, 0)),
            Arc::new(StaticCell {
                boxes: vec![StaticBox {
                    one_way: false,
                    decor: false,
                    at: [0.0, -0.5, 0.0],
                    half: [8.0, 0.5, 8.0],
                }],
                batches: vec![StaticBatch {
                    mesh: StaticMesh::Kit(Model::Cube),
                    boxes: vec![0],
                }],
                scatter: vec![rocks.clone()],
                terrain: Vec::new(),
                tiles: Vec::new(),
            }),
        );
        game.world().load_static(
            Some((1, 0)),
            Arc::new(StaticCell {
                scatter: vec![rocks.clone()],
                ..StaticCell::default()
            }),
        );
        let mut scene = WorldScene::default();
        let mut frame = SceneFrame::new();
        assert!(scene.fill(&game, None, &mut frame));
        // The nearer cell first: a group of its scatter alone.
        let reaches: Vec<f32> = frame.groups().map(|g| g.reach()).collect();
        assert_eq!(reaches, [40.0, f32::INFINITY, 40.0], "boxes, then scatter");
        // A copy draws as a body of it would.
        let mut body = SceneFrame::new();
        for i in &rocks.items {
            push(
                &mut body,
                &Extracted {
                    id: viso_game::NOBODY,
                    kind: BodyKind::Block,
                    tags: 0,
                    position: Vec3::from_array(i.at),
                    half_extents: Vec3::from_array(rocks.half) * i.scale,
                    model: Model::Rock,
                    asset: 0,
                    facing: [i.yaw.sin(), i.yaw.cos()],
                },
                false,
            );
        }
        let strewn = frame.groups().next().expect("the scatter");
        let instances = |b: &mut dyn Iterator<
            Item = (MaterialId, viso_ui::scene3d::MeshId, &[SceneInstance]),
        >| { b.flat_map(|(_, _, i)| i.to_vec()).collect::<Vec<_>>() };
        let (copies, bodies) = (
            instances(&mut strewn.batches()),
            instances(&mut body.batches()),
        );
        assert_eq!(copies.len(), bodies.len());
        // In the baked material, its tint the body's with the sky it sees
        // as its alpha, premultiplied: the middle rock, between the
        // others, sees least.
        assert!(strewn.batches().all(|(m, _, _)| m == MaterialId::BAKED));
        let mut skies = Vec::new();
        for (c, b) in copies.iter().zip(&bodies) {
            assert_eq!(c.rows, b.rows);
            let sky = c.color[3];
            for k in 0..3 {
                assert!((c.color[k] / sky - b.color[k]).abs() < 1e-5, "{c:?} {b:?}");
            }
            skies.push(sky);
        }
        assert!(skies[2] < skies[0] && skies[2] < skies[4], "{skies:?}");
        assert!(skies.iter().all(|s| *s > 0.3 && *s <= 1.0), "{skies:?}");
        assert_eq!(
            game.counters().gpu_bytes as usize,
            (1 + 2 * strewn.instance_count()) * SceneInstance::SIZE
        );
    }

    /// How long a dense cell's scatter takes to bake on every core: 2 000
    /// rocks and 500 trees over 64 m. Run by hand, in release.
    #[test]
    #[ignore]
    fn how_long_a_cells_scatter_takes_on_every_core() {
        use viso_game::level::{ScatterBatch, ScatterItem};
        let mut seed = 7u32;
        let mut next = || {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 8) as f32 / (1u32 << 24) as f32
        };
        let mut strew = |model, n: usize, half: [f32; 3]| ScatterBatch {
            model,
            half,
            reach: 100.0,
            items: (0..n)
                .map(|_| ScatterItem {
                    at: [next() * 64.0, half[1], next() * 64.0],
                    yaw: next() * std::f32::consts::TAU,
                    scale: 0.8 + 0.4 * next(),
                })
                .collect(),
        };
        let cell = StaticCell {
            scatter: vec![
                strew(Model::Rock, 2000, [0.5, 0.4, 0.5]),
                strew(Model::Tree, 500, [1.5, 4.0, 1.5]),
            ],
            ..StaticCell::default()
        };
        assert_eq!(scatter_sky(&cell), cell.scatter_sky(), "as on one");
        let mut best = f64::MAX;
        for _ in 0..5 {
            let t = std::time::Instant::now();
            let _ = scatter_sky(&cell);
            best = best.min(t.elapsed().as_secs_f64());
        }
        println!("2500 copies baked in {:.2} ms on every core", best * 1e3);
    }

    /// A tile baked lit by a fixed sun draws lit by its lightmap, each
    /// sample reading its own texel, near and far; one without draws plain.
    #[test]
    fn a_tile_lit_by_a_fixed_sun_draws_lit_by_its_lightmap() {
        let terrain = viso_game::kit::Terrain::hills(32.0, 4.0).seed(5);
        let lit = terrain.sun([-0.6, 0.8, 0.0]).surface().expect("a surface");
        let plain = terrain.surface().expect("a surface");
        assert!(plain.sun.is_none() && lit.sun.is_some());
        let sky = lit.occlusion.clone();
        let sun = lit.sun_by(&[]).expect("a sun map");
        let [w, h] = lit.sun_size();
        for stride in [1, FAR_STRIDE] {
            let mesh = terrain_mesh(&lit, &sky, Some(&sun), stride);
            let map = mesh.lightmap().expect("lit by its lightmap");
            assert_eq!(map.size(), [w, h]);
            assert_eq!(map.sun(), &sun[..]);
        }
        assert!(
            terrain_mesh(&plain, &plain.occlusion, None, 1)
                .lightmap()
                .is_none()
        );
    }

    /// A cell's Kit boxes under a fixed sun bake into one lit mesh: their
    /// tints kept, a box's shadow falling in its lightmap, and the bake
    /// done off the frame's thread.
    #[test]
    fn kit_boxes_under_a_fixed_sun_bake_into_one_lit_mesh() {
        let white = [1.0f32, 1.0, 1.0];
        let ground = instance(
            &[[8.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 8.0]],
            [0.0, 0.0, 0.0],
            white,
        );
        let block = instance(
            &[[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
            [0.0, 1.5, 0.0],
            [0.8, 0.2, 0.2],
        );
        let shapes: ByShape = vec![(Shape::Plane, vec![ground]), (Shape::Cube, vec![block])];
        let started = std::time::Instant::now();
        let mesh = bake_lit(&shapes, &[], [0.0, 1.0, 0.0])
            .expect("a bake")
            .join()
            .expect("the bake ends")
            .expect("a lit mesh");
        eprintln!(
            "lit cell baked in {:.1} ms",
            started.elapsed().as_secs_f64() * 1e3
        );
        let map = mesh.lightmap().expect("lit by its lightmap");
        let [w, h] = map.size();
        assert!(w * h > 1000, "{w}×{h}");
        // The ground under the block is in its shadow, the rest in the sun.
        let dark = map.sun().iter().filter(|&&t| t < 64).count();
        let bright = map.sun().iter().filter(|&&t| t > 192).count();
        assert!(dark > 20 && bright > dark, "{dark} dark, {bright} bright");
        let tinted = mesh
            .vertices()
            .iter()
            .filter(|v| v.position[1] > 0.4)
            .count();
        assert!(tinted >= 24, "the block's vertices kept");
        // Past the cap, no bake.
        let many: ByShape = vec![(Shape::Sphere, vec![block; 20_000])];
        assert!(bake_lit(&many, &[], [0.0, 1.0, 0.0]).is_none());
    }

    /// A cell's terrain draws as a mesh its group owns, every sample a
    /// vertex colored by its layers; past the proxy distance, a coarser one.
    #[test]
    fn a_cells_terrain_draws_as_its_groups_mesh_and_coarser_from_afar() {
        use std::sync::Arc;
        use viso_game::StaticCell;

        let source = "
import viso::game::{FixedUpdate, FixedFrame};
system Idle implements FixedUpdate {
    action fixed_update(frame: FixedFrame) {}
}
";
        let origin = viso_dsl::frontend::Origin {
            package: "app".to_owned(),
            module: vec!["main".to_owned()],
            language: None,
            ..Default::default()
        };
        let compiled = viso_dsl::frontend::compile_file_in(source, &origin, viso_game::natives());
        let module = compiled.behavior.bytecode().expect("bytecode");
        let mut vm =
            viso_behavior::Vm::new(std::rc::Rc::new(module), viso_behavior::Budget::default());
        vm.link(&viso_game::natives(), &[]).expect("link");
        let game = Scheduler::new(vm).expect("a game");
        let side = 17u32;
        let n = (side * side) as usize;
        let tile = HeightTile {
            origin: [0.0, 0.0],
            spacing: 1.0,
            columns: side,
            rows: side,
            heights: (0..n).map(|k| (k % 7) as f32 * 0.1).collect(),
            splat: vec![[0, 0, 255, 0]; n],
            normals: vec![[0, 0]; n],
            occlusion: vec![255; n],
            layers: viso_game::level::GROUND_LAYERS,
            sun: None,
        };
        game.world().load_static(
            Some((0, 0)),
            Arc::new(StaticCell {
                terrain: vec![tile.clone()],
                ..StaticCell::default()
            }),
        );
        let meshes = |frame: &SceneFrame| -> Vec<usize> {
            frame
                .groups()
                .flat_map(|g| g.meshes().map(|(m, _, _)| m.vertices().len()))
                .collect()
        };
        let mut scene = WorldScene::default();
        let mut frame = SceneFrame::new();
        assert!(scene.fill(&game, None, &mut frame));
        assert_eq!(meshes(&frame), [n]);
        // Lit ground takes its baked occlusion.
        let materials: Vec<MaterialId> = frame
            .groups()
            .flat_map(|g| g.meshes().map(|(_, m, _)| m))
            .collect();
        assert_eq!(materials, [MaterialId::BAKED]);
        let mesh = frame
            .groups()
            .next()
            .unwrap()
            .meshes()
            .next()
            .unwrap()
            .0
            .clone();
        assert_eq!(mesh.indices().len(), (side as usize - 1).pow(2) * 6);
        assert_eq!(mesh.vertices()[5].position, tile.point(5, 0));
        scene.set_budget(CellBudget {
            proxy_beyond: 0,
            ..CellBudget::default()
        });
        scene.invalidate();
        assert!(scene.fill(&game, None, &mut frame));
        // Every fourth sample a side: 5 of 17.
        assert_eq!(meshes(&frame), [25]);

        // Ground baked under a fixed sun lights the scene from it.
        let default = viso_render::scene3d::Lighting::default().direction;
        assert_eq!(frame.lighting.direction, default);
        let toward = [-0.6, 0.8, 0.0];
        let texels = vec![255; ((2 * side - 1) * (2 * side - 1)) as usize];
        let lit = HeightTile {
            sun: Some(viso_game::level::SunMap { toward, texels }),
            ..tile
        };
        game.world().load_static(
            Some((0, 0)),
            Arc::new(StaticCell {
                terrain: vec![lit],
                ..StaticCell::default()
            }),
        );
        scene.invalidate();
        assert!(scene.fill(&game, None, &mut frame));
        assert_eq!(frame.lighting.direction, vec3(-0.6, 0.8, 0.0));
    }

    /// A stage's post level picks the view's passes; a flat view never
    /// glows, and on a desktop `auto` glows.
    #[test]
    fn a_stages_quality_and_detail_set_the_frames() {
        let mut frame = SceneFrame::new();
        detailed(&mut frame, StageQuality::Low, 0.0, None);
        assert_eq!((frame.lod_pixels, frame.render_scale), (4.0, 0.7));
        let shadows = frame.lighting.shadows.resolution;
        // Back to as set: every mesh whole, every pixel.
        detailed(&mut frame, StageQuality::Auto, 0.0, None);
        assert_eq!((frame.lod_pixels, frame.render_scale), (0.0, 0.0));
        assert_eq!(frame.lighting.shadows.resolution, shadows);
        // The detail asked for over the tier's.
        detailed(&mut frame, StageQuality::Ultra, 3.0, None);
        assert_eq!((frame.lod_pixels, frame.render_scale), (3.0, 1.0));
        detailed(&mut frame, StageQuality::Auto, 2.0, None);
        assert_eq!(frame.lod_pixels, 2.0);
    }

    /// An adaptive stage draws at the tier and scale its governor steers
    /// to by the GPU's time on its frames, at `high` until it has one.
    #[test]
    fn an_adaptive_stage_steps_down_while_its_frames_take_too_long() {
        assert_eq!(
            StageQuality::named("adaptive"),
            Some(StageQuality::Adaptive)
        );
        let mut frame = SceneFrame::new();
        detailed(&mut frame, StageQuality::Adaptive, 0.0, None);
        assert_eq!((frame.lod_pixels, frame.render_scale), (1.0, 1.0));
        let mut scene = WorldScene::default();
        let slow = FrameWork {
            gpu_ms: Some(30.0),
            period_ms: Some(1000.0 / 60.0),
        };
        let period = 1000.0 / 60.0;
        let scale = |scene: &WorldScene| {
            let mut frame = SceneFrame::new();
            detailed(
                &mut frame,
                StageQuality::Adaptive,
                0.0,
                scene.governor.as_ref(),
            );
            frame.render_scale
        };
        // Untimed frames weigh nothing, and a busy GPU meeting the display
        // does not step down.
        for _ in 0..200 {
            scene.govern(true, FrameWork::default(), period * 3.0);
            assert!(!scene.govern(true, slow, period));
        }
        assert_eq!(scale(&scene), 1.0);
        // Missing it with the GPU idle through most of the frame, the CPU
        // late, does not either.
        let idle = FrameWork {
            gpu_ms: Some(4.0),
            ..slow
        };
        let mut late = WorldScene::default();
        for _ in 0..200 {
            late.govern(true, idle, period * 2.5);
            assert_eq!(scale(&late), 1.0);
            assert!(late.governor.as_ref().unwrap().quality() >= Quality::High);
        }
        // Missing it busy does.
        let missing = |scene: &mut WorldScene| scene.govern(true, slow, period * 2.0);
        assert!((0..200).filter(|_| missing(&mut scene)).count() > 0);
        assert!(scale(&scene) < 0.9, "{}", scale(&scene));
        // Twice the budget long: past the least scale, a lower tier.
        for _ in 0..600 {
            missing(&mut scene);
        }
        let low = scene.governor.as_ref().unwrap().quality();
        assert!(low < Quality::High, "{low:?}");
        // A GPU with room to spare steps back up.
        let light = FrameWork {
            gpu_ms: Some(2.0),
            ..slow
        };
        for _ in 0..2000 {
            scene.govern(true, light, period);
        }
        let back = scene.governor.as_ref().unwrap().quality();
        assert!(back > low, "{back:?}");
        scene.govern(false, slow, period);
        assert!(scene.governor.is_none());
    }

    #[test]
    fn the_post_level_picks_the_passes_and_a_flat_view_never_glows() {
        assert_eq!(post_of(false, PostLevel::Auto), Post::GLOW);
        assert_eq!(post_of(false, PostLevel::Off), Post::NONE);
        assert_eq!(post_of(false, PostLevel::Temporal), Post::TEMPORAL);
        let smooth = post_of(false, PostLevel::Smooth);
        assert!(smooth.fxaa && !smooth.taa && smooth.bloom == 0.0);
        for level in [PostLevel::Auto, PostLevel::Glow, PostLevel::Temporal] {
            assert_eq!(post_of(true, level).bloom, 0.0, "{level:?}");
        }
        assert!(post_of(true, PostLevel::Temporal).taa);
        assert!(!post_of(true, PostLevel::Off).on());
    }

    /// A stage's look grades the view's picture over its post level, and
    /// a fill whose look did not change draws nothing new.
    #[test]
    fn the_stage_look_grades_the_picture() {
        let source = "
import viso::game::quick::{QuickGame, QuickStart, QuickFrame};
import viso::math::Vec3F32;
system Looks implements QuickGame {
    action start(cx: QuickStart) {
        cx.kit.look(\"ink\");
        cx.kit.tone_curve(\"agx\");
        cx.kit.grade(0.5, 1.2, 0.8);
        cx.kit.focus(6.0, 1.0, 0.02);
        cx.kit.motion_blur(0.5);
        cx.kit.glow_tint(Vec3F32::new(1.0f32, 0.5f32, 0.25f32));
    }
    action fixed(frame: QuickFrame) {}
}
";
        let game = game_of(source);
        let mut scene = WorldScene::default();
        let mut frame = SceneFrame::new();
        assert!(scene.fill(&game, None, &mut frame));
        let post = frame.post;
        assert_eq!(post.grade.curve, ToneCurve::Agx);
        assert_eq!(
            [
                post.grade.exposure,
                post.grade.contrast,
                post.grade.saturation
            ],
            [0.5, 1.2, 0.8]
        );
        assert!(post.outline.on() && post.outline.crease > 0.0, "ink");
        assert_eq!(
            [post.focus.distance, post.focus.range, post.focus.blur],
            [6.0, 1.0, 0.02]
        );
        assert_eq!(post.motion_blur.shutter, 0.5);
        assert_eq!(post.bloom_tint, [1.0, 0.5, 0.25]);
        assert_eq!(post.bloom, Post::GLOW.bloom, "over the post level");
        assert!(!scene.fill(&game, None, &mut frame), "nothing changed");

        assert_eq!(looked(Post::GLOW, &StageLook::NONE), Post::GLOW);
        assert!(StageLook::named("film").is_some() && StageLook::named("sepia").is_none());
    }

    /// A look naming a `.cube` table grades the picture through it once the
    /// view has shipped it, by its amount; one that does not parse is
    /// reported and grades nothing.
    #[test]
    fn a_look_asset_grades_the_picture_through_its_table() {
        let source = "
import viso::game::quick::{QuickGame, QuickStart, QuickFrame};
system Graded implements QuickGame {
    action start(cx: QuickStart) {
        cx.kit.lut(asset(\"looks/invert.cube\"), 0.75);
    }
    action fixed(frame: QuickFrame) {}
}
";
        let origin = viso_dsl::frontend::Origin {
            package: "app".to_owned(),
            module: vec!["main".to_owned()],
            language: None,
            ..Default::default()
        };
        let catalog = viso_dsl::assets::AssetCatalog::of(
            "/nonexistent/assets".into(),
            [(
                "looks/invert.cube".to_owned(),
                viso_dsl::assets::AssetFormat::Cube,
            )],
        );
        let profile = viso_dsl::hir::TargetProfile {
            assets: Some(std::rc::Rc::new(catalog)),
            ..Default::default()
        };
        let compiled =
            viso_dsl::frontend::compile_file_for(source, &origin, viso_game::natives(), profile);
        let errors: Vec<_> = compiled.errors().collect();
        assert!(errors.is_empty(), "{errors:#?}");
        let module = compiled.behavior.bytecode().expect("bytecode");
        let mut vm =
            viso_behavior::Vm::new(std::rc::Rc::new(module), viso_behavior::Budget::default());
        vm.link(&viso_game::natives(), &[]).expect("link");
        let game = Scheduler::new(vm).expect("a game");
        let id = ResourceId::of("looks/invert.cube").0;
        assert_eq!(game.stage().look().lut, id);

        // Not shipped yet: nothing graded.
        let mut scene = WorldScene::default();
        let mut frame = SceneFrame::new();
        assert!(scene.fill(&game, None, &mut frame));
        assert!(frame.lut.is_none());
        assert_eq!(frame.post.grade.lut_amount, 0.0);

        let mut cube = String::from("TITLE \"invert\"\nLUT_3D_SIZE 2\n");
        for b in 0..2 {
            for g in 0..2 {
                for r in 0..2 {
                    cube += &format!("{} {} {}\n", 1 - r, 1 - g, 1 - b);
                }
            }
        }
        let shipped = |bytes: Vec<u8>| move |_: ResourceId| Some(Asset::bytes(bytes.clone()));
        let mut scene = WorldScene::default();
        assert!(scene.read_lut(id, Some(&shipped(cube.into_bytes()))));
        let mut frame = SceneFrame::new();
        assert!(scene.fill(&game, None, &mut frame));
        let table = frame.lut.clone().expect("the table");
        assert_eq!(table.size(), 2);
        assert_eq!(table.sample([0.25, 0.5, 1.0]), [0.75, 0.5, 0.0]);
        assert_eq!(frame.post.grade.lut_amount, 0.75);
        assert!(
            !scene.fill(&game, None, &mut frame),
            "a still look draws nothing new"
        );

        let mut scene = WorldScene::default();
        assert!(scene.read_lut(id, Some(&shipped(b"LUT_3D_SIZE 2\n0 0\n".to_vec()))));
        let faults = viso_view::take_session_faults();
        assert!(
            faults.iter().any(|f| f.contains("does not grade")),
            "{faults:?}"
        );
        let mut frame = SceneFrame::new();
        assert!(scene.fill(&game, None, &mut frame));
        assert!(frame.lut.is_none() && frame.post.grade.lut_amount == 0.0);
    }

    #[test]
    fn a_rebase_moves_the_cells_drawn_instead_of_making_them_again() {
        use std::sync::Arc;
        use viso_game::{StaticBox, StaticCell};

        let source = "
import viso::game::{FixedUpdate, FixedFrame};
system Idle implements FixedUpdate {
    action fixed_update(frame: FixedFrame) {}
}
";
        let origin = viso_dsl::frontend::Origin {
            package: "app".to_owned(),
            module: vec!["main".to_owned()],
            language: None,
            ..Default::default()
        };
        let compiled = viso_dsl::frontend::compile_file_in(source, &origin, viso_game::natives());
        let module = compiled.behavior.bytecode().expect("bytecode");
        let module = module.with_cell_size(viso_behavior::CellSize::new(32.0));
        let mut vm =
            viso_behavior::Vm::new(std::rc::Rc::new(module), viso_behavior::Budget::default());
        vm.link(&viso_game::natives(), &[]).expect("link");
        let mut game = Scheduler::new(vm).expect("a game");
        let cell = |x: f32| {
            let boxes = (0..4)
                .map(|i| StaticBox {
                    one_way: false,
                    decor: false,
                    at: [x + i as f32 * 3.0, 0.5, 4.0],
                    half: [0.5; 3],
                })
                .collect::<Vec<_>>();
            Arc::new(StaticCell {
                boxes,
                batches: vec![viso_game::level::StaticBatch {
                    mesh: viso_game::level::StaticMesh::Kit(Model::Cube),
                    boxes: (0..4).collect(),
                }],
                scatter: Vec::new(),
                terrain: Vec::new(),
                tiles: Vec::new(),
            })
        };
        game.world().load_static(Some((0, 0)), cell(4.0));
        game.world().load_static(Some((1, 0)), cell(36.0));
        // Every instance the frame's groups draw where they draw it, by
        // mesh, in no order.
        let placed = |frame: &SceneFrame| {
            let mut all: Vec<(viso_ui::scene3d::MeshId, [f32; 3])> = frame
                .moved_groups()
                .filter(|(g, _, _)| g.stand_in().is_some())
                .flat_map(|(g, _, by)| {
                    g.batches().flat_map(move |(_, mesh, instances)| {
                        instances.iter().map(move |i| {
                            let at = core::array::from_fn(|k| i.rows[k][3] + by.to_array()[k]);
                            (mesh, at)
                        })
                    })
                })
                .collect();
            all.sort_by(|a, b| (a.0, a.1).partial_cmp(&(b.0, b.1)).expect("finite"));
            all
        };
        let mut scene = WorldScene::default();
        let mut frame = SceneFrame::new();
        let mut fills = 0;
        while scene.fill(&game, None, &mut frame) && fills < 8 {
            fills += 1;
        }
        let groups: Vec<Arc<SceneGroup>> = frame.groups().cloned().collect();
        let before = placed(&frame);
        assert_eq!(before.len(), 8, "both cells' boxes");

        game.world().rebase((1, 0)).expect("a rebase");
        game.step(1);
        assert_eq!(game.world().origin_cells(), (1, 0));
        assert!(scene.fill(&game, None, &mut frame));
        // The same groups, moved back a cell.
        let now: Vec<Arc<SceneGroup>> = frame.groups().cloned().collect();
        assert_eq!(now.len(), groups.len());
        let shifts: Vec<Vec3> = scene.cells.iter().map(|c| c.shift).collect();
        assert_eq!(shifts, [vec3(-32.0, 0.0, 0.0); 2]);
        assert!(now.iter().all(|a| groups.iter().any(|b| Arc::ptr_eq(a, b))));
        assert!(
            frame
                .moved_groups()
                .all(|(_, _, by)| by == vec3(-32.0, 0.0, 0.0))
        );
        // Where a scene made anew draws the rebased cells.
        let mut fresh = WorldScene::default();
        let mut made = SceneFrame::new();
        let mut fills = 0;
        while fresh.fill(&game, None, &mut made) && fills < 8 {
            fills += 1;
        }
        assert!(made.moved_groups().all(|(_, _, by)| by == Vec3::ZERO));
        let (moved, anew) = (placed(&frame), placed(&made));
        assert_eq!(moved.len(), anew.len());
        for (a, b) in moved.iter().zip(&anew) {
            assert_eq!(a.0, b.0);
            assert!(
                (0..3).all(|k| (a.1[k] - b.1[k]).abs() < 1e-4),
                "{a:?} {b:?}"
            );
        }
        // A cell whose content changed in the move is made anew.
        game.world().load_static(Some((0, 0)), cell(-20.0));
        game.world().rebase((-1, 0)).expect("a rebase");
        game.step(1);
        assert!(scene.fill(&game, None, &mut frame));
        let shifts: Vec<Vec3> = scene.cells.iter().map(|c| c.shift).collect();
        assert_eq!(shifts.len(), 2);
        assert!(shifts.contains(&Vec3::ZERO), "{shifts:?}");
    }

    fn game_of(source: &str) -> Scheduler {
        let origin = viso_dsl::frontend::Origin {
            package: "app".to_owned(),
            module: vec!["main".to_owned()],
            language: None,
            ..Default::default()
        };
        let compiled = viso_dsl::frontend::compile_file_in(source, &origin, viso_game::natives());
        let module = compiled.behavior.bytecode().expect("bytecode");
        let mut vm =
            viso_behavior::Vm::new(std::rc::Rc::new(module), viso_behavior::Budget::default());
        vm.link(&viso_game::natives(), &[]).expect("link");
        Scheduler::new(vm).expect("a game")
    }

    /// The stage's lights light a lit view, a spot with its cone, and a
    /// fill whose lights did not change draws nothing new.
    #[test]
    fn the_stages_scenery_draws_on_a_lit_view_and_not_on_a_flat_one() {
        let source = "
import viso::game::{FixedUpdate, FixedFrame};
system Idle implements FixedUpdate {
    action fixed_update(frame: FixedFrame) {}
}
";
        let origin = viso_dsl::frontend::Origin {
            package: "app".to_owned(),
            module: vec!["main".to_owned()],
            language: None,
            ..Default::default()
        };
        let compiled = viso_dsl::frontend::compile_file_in(source, &origin, viso_game::natives());
        let module = compiled.behavior.bytecode().expect("bytecode");
        let mut vm =
            viso_behavior::Vm::new(std::rc::Rc::new(module), viso_behavior::Budget::default());
        vm.link(&viso_game::natives(), &[]).expect("link");
        let mut game = Scheduler::new(vm).expect("a game");
        let mut scene = WorldScene::default();
        let mut frame = SceneFrame::new();
        assert!(scene.fill(&game, None, &mut frame));
        assert!(frame.water.is_none() && frame.sky.is_none() && frame.fog_volumes.is_empty());
        assert!(
            !scene.fill(&game, None, &mut frame),
            "a still stage draws nothing new"
        );
        {
            let mut stage = game.stage_mut();
            let s = stage.scenery_mut();
            s.set_water(1.5, 0.0).expect("water");
            s.add_mist(Vec3::ZERO, Vec3::ONE, 0.05, Vec3::ONE)
                .expect("mist");
            s.set_sky(vec3(0.0, 1.0, 0.0), 0.0).expect("a sky");
            s.set_reflections(0.8).expect("reflections");
            s.set_bounce(0.5).expect("bounce");
            s.set_auto_exposure(true);
        }
        assert!(scene.fill(&game, None, &mut frame));
        assert_eq!(frame.water.map(|w| w.level), Some(1.5));
        assert_eq!(frame.fog_volumes.len(), 1);
        assert!(
            frame.post.shafts.on() && frame.post.shafts.froxels,
            "lit by froxels"
        );
        assert!(frame.sky.is_some());
        assert_eq!(frame.lighting.screen_reflections.strength, 0.8);
        assert_eq!(frame.lighting.gi.strength, 0.5);
        assert_eq!(frame.post.exposure, viso_render::scene3d::AutoExposure::EYE);
        assert!(
            scene.fill(&game, None, &mut frame),
            "the water moves of itself"
        );
        let flat = CameraView {
            flat: true,
            ..game.stage().view()
        };
        assert!(scene.fill(&game, Some(flat), &mut frame));
        assert!(frame.water.is_none() && frame.sky.is_none() && frame.fog_volumes.is_empty());
    }

    #[test]
    fn the_stage_lights_light_a_lit_view() {
        let source = "
import viso::game::quick::{QuickGame, QuickStart, QuickFrame};
import viso::math::Vec3F32;
system Lamps implements QuickGame {
    action start(cx: QuickStart) {
        cx.kit.light_at(Vec3F32::new(1.0f32, 2.0f32, 3.0f32), Vec3F32::new(1.0f32, 0.5f32, 0.25f32), 3.0, 7.0);
    }
    action fixed(frame: QuickFrame) {}
}
";
        let origin = viso_dsl::frontend::Origin {
            package: "app".to_owned(),
            module: vec!["main".to_owned()],
            language: None,
            ..Default::default()
        };
        let compiled = viso_dsl::frontend::compile_file_in(source, &origin, viso_game::natives());
        let module = compiled.behavior.bytecode().expect("bytecode");
        let mut vm =
            viso_behavior::Vm::new(std::rc::Rc::new(module), viso_behavior::Budget::default());
        vm.link(&viso_game::natives(), &[]).expect("link");
        let game = Scheduler::new(vm).expect("a game");
        let mut scene = WorldScene::default();
        let mut frame = SceneFrame::new();
        assert!(scene.fill(&game, None, &mut frame));
        assert_eq!(
            frame.lights(),
            [Light::point(
                vec3(1.0, 2.0, 3.0),
                [1.0, 0.5, 0.25],
                3.0,
                7.0
            )]
        );
        assert!(!scene.fill(&game, None, &mut frame), "nothing changed");
        let flat = CameraView {
            flat: true,
            ..game.stage().view()
        };
        assert!(scene.fill(&game, Some(flat), &mut frame));
        assert!(frame.lights().is_empty(), "a flat view draws unlit");

        let cone = viso_game::kit::LightCone {
            direction: vec3(0.0, -1.0, 0.0),
            inner: 0.2,
            outer: 0.5,
        };
        let lamp = StageLight {
            at: Vec3::ZERO,
            color: [1.0; 3],
            intensity: 1.0,
            range: 4.0,
            cone: Some(cone),
            clearance: [0.4, 0.9, 0.4],
        };
        let spot = light_of(&lamp, true);
        assert!(
            !light_of(&lamp, false).shadow,
            "a light set not to cast does not"
        );
        let want = Light::point(Vec3::ZERO, [1.0; 3], 1.0, 4.0)
            .spot(cone.direction, 0.2, 0.5)
            .casting()
            .clear_of([0.4, 0.9, 0.4]);
        assert_eq!(spot, want, "a casting spot casts, clear of its carrier");
    }
}
