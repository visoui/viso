//! The scene lane pictures each device draws as the CPU raster does: lit
//! shapes, a mirrored cone, an unlit bar and blended sprites, without and
//! with ambient occlusion (and with it wide), under a low sun's sky, by night under a casting
//! point, a casting spot and a rectangle light over two fills (the second
//! keeping the
//! lights' shadow views), through the bloom and FXAA, resolved over
//! fills, still and with the cube moving, with the cube and sphere half
//! dithered out, on ground of baked occlusion, with the sun's cascades
//! tinted, and through a revealing wall in front of the sphere.

#![allow(dead_code)]

use std::sync::Arc;
use viso_gpu::{GpuBackend, TextureDesc, TextureFormat, TextureId};
use viso_math::{LinearStraight, Quat, Vec3, vec3};

use viso_render::scene3d::{
    AmbientOcclusion, AoQuality, Camera, Gi, Light, Material, MaterialId, Post, Reveal, SceneFrame,
    SceneGroup, SceneMesh, SceneSprite, SceneVertex, Shadows, Shape, Sky, instance,
};
use viso_render::{Primitive, Rect, Renderer, SceneDraw, SceneSlot};

/// The side of a picture, in pixels.
pub const SIDE: u32 = 96;

/// One picture: its name, its sky and occlusion, and how far a channel may
/// differ from the CPU raster's (ambient occlusion's point-sampled taps read
/// a texel's neighbour on one device where another reads the texel).
#[derive(Clone, Copy)]
pub struct LanePicture {
    pub name: &'static str,
    pub sky: Option<Sky>,
    pub occlusion: AmbientOcclusion,
    pub tolerance: u8,
    /// By night: the sun and the environment dim, a point and a spot light.
    pub lights: bool,
    /// What the picture goes through once drawn.
    pub post: Post,
    /// How many fills it is drawn over, each a frame of its own.
    pub fills: u32,
    /// The cube and the sphere half way through their fade.
    pub fading: bool,
    /// The ground a mesh of vertex colors whose alpha is its baked
    /// occlusion, in `MaterialId::BAKED`.
    pub baked: bool,
    /// The cube moving right, a step every other fill, drawn back along
    /// its motion by the lag.
    pub moving: bool,
    /// Light bounced once between the shapes, from the fill before.
    pub gi: Gi,
    /// Lit by the sun and the sky alone: no shadows, no reflections.
    pub plain: bool,
    /// Each sun cascade's fragments tinted.
    pub cascades: bool,
    /// A revealing wall between the eye and the sphere, the sphere the
    /// frame's reveal target.
    pub reveal: bool,
}

/// Every picture.
pub fn lane_pictures() -> [LanePicture; 14] {
    // The last under a low sun's sky, its disc in view behind the scene.
    let low_sun = Sky {
        sun: vec3(-0.6, 0.12, -1.0),
        ..Sky::default()
    };
    let ao = AmbientOcclusion::default();
    let picture = |name, sky, occlusion, tolerance| LanePicture {
        name,
        sky,
        occlusion,
        tolerance,
        lights: false,
        post: Post::NONE,
        fills: 1,
        fading: false,
        baked: false,
        moving: false,
        gi: Gi::NONE,
        plain: false,
        cascades: false,
        reveal: false,
    };
    [
        LanePicture {
            gi: Gi::NEAR,
            fills: 2,
            ..picture("lane-gi", None, ao, 16)
        },
        picture("lane-shapes", None, AmbientOcclusion::NONE, 3),
        picture("lane-shapes-ao", None, ao, 16),
        // So wide its far taps read the view's depth's coarser levels.
        picture(
            "lane-shapes-ao-wide",
            None,
            AmbientOcclusion {
                radius: 3.0,
                quality: AoQuality::High,
                ..ao
            },
            16,
        ),
        picture("lane-sky", Some(low_sun), ao, 16),
        LanePicture {
            lights: true,
            fills: 2,
            ..picture("lane-lights", None, AmbientOcclusion::NONE, 3)
        },
        LanePicture {
            post: Post::GLOW,
            ..picture("lane-post", None, AmbientOcclusion::NONE, 4)
        },
        LanePicture {
            post: Post::TEMPORAL,
            fills: 3,
            ..picture("lane-taa", None, AmbientOcclusion::NONE, 4)
        },
        LanePicture {
            post: Post::TEMPORAL,
            fills: 4,
            moving: true,
            ..picture("lane-taa-moving", None, AmbientOcclusion::NONE, 4)
        },
        LanePicture {
            fading: true,
            ..picture("lane-fade", None, AmbientOcclusion::NONE, 3)
        },
        LanePicture {
            baked: true,
            ..picture("lane-baked", None, AmbientOcclusion::NONE, 3)
        },
        LanePicture {
            plain: true,
            ..picture("lane-plain", None, AmbientOcclusion::NONE, 3)
        },
        LanePicture {
            cascades: true,
            ..picture("lane-cascades", None, AmbientOcclusion::NONE, 3)
        },
        LanePicture {
            reveal: true,
            ..picture("lane-reveal", None, AmbientOcclusion::NONE, 3)
        },
    ]
}

/// `picture` drawn by `gpu` into a new BGRA8 texture.
pub fn draw_lane<B: GpuBackend>(gpu: &mut B, picture: &LanePicture) -> TextureId {
    let side = SIDE as f32;
    viso_render::scene3d::link_for(gpu);
    let mut r = Renderer::new(gpu, TextureFormat::Bgra8Unorm);
    r.set_surface_size([side, side], 1.0);
    let mut frame = SceneFrame::new();
    frame.camera = Camera {
        eye: vec3(3.0, 2.5, 5.0),
        target: Vec3::ZERO,
        ..Camera::default()
    };
    frame.background = LinearStraight::new(0.5, 0.6, 0.8, 1.0);
    frame.sky = picture.sky;
    frame.lighting.occlusion = picture.occlusion;
    frame.lighting.gi = picture.gi;
    frame.post = picture.post;
    if picture.plain {
        frame.lighting.shadows = Shadows::NONE;
        frame.lighting.reflections = 0.0;
    }
    if picture.cascades {
        // Near enough to the eye that the nearer cascades take the ground.
        frame.lighting.shadows = Shadows {
            debug: true,
            distance: 12.0,
            ..Shadows::default()
        };
    }
    if picture.lights {
        frame.lighting.intensity = 0.05;
        frame.lighting.ambient = 0.1;
        frame.lighting.reflections = 0.1;
        frame.push_light(Light::point(vec3(0.0, 0.6, 1.4), [1.0, 0.7, 0.4], 2.0, 6.0).casting());
        // A panel over the cube, facing down.
        frame.push_light(
            Light::point(vec3(-1.2, 2.2, 0.6), [0.5, 1.0, 0.5], 3.0, 6.0)
                .rect(vec3(0.6, 0.0, 0.0), vec3(0.0, 0.0, 0.3)),
        );
        frame.push_light(
            Light::point(vec3(1.2, 2.5, 0.0), [0.4, 0.6, 1.0], 6.0, 8.0)
                .spot(vec3(0.0, -1.0, 0.0), 0.25, 0.45)
                .casting(),
        );
    }
    let one = vec3(1.0, 1.0, 1.0);
    let turn = Quat::from_axis_angle(vec3(0.0, 1.0, 0.0), 0.6);
    let color = |r, g, b| LinearStraight::new(r, g, b, 1.0);
    let eye = frame.camera.eye;
    // Gone a little past where it stands, so half of it is drawn.
    let fading = |mut i: viso_render::scene3d::SceneInstance| {
        if picture.fading {
            let at = vec3(i.rows[0][3], i.rows[1][3], i.rows[2][3]);
            let band = viso_render::scene3d::FADE_BAND;
            i.motion[3] = (at - eye).length() / (1.0 - 0.5 * band);
        }
        i
    };
    // Where the cube is at fill `fill`: at a step of a quarter every other
    // fill, drawn half of it back on the first fill of each.
    let cube = |fill: u32| {
        let mut i = fading(instance(
            vec3(-1.2, 0.0, 0.0),
            turn,
            one,
            color(0.9, 0.2, 0.1),
        ));
        if picture.moving {
            i.rows[0][3] += 0.25 * fill.div_ceil(2) as f32;
            i.motion[0] = 0.25;
        }
        i
    };
    if !picture.moving {
        frame.push(Shape::Cube, cube(0));
    }
    frame.push(
        Shape::Sphere,
        fading(instance(
            vec3(1.2, 0.0, 0.0),
            turn,
            one,
            color(0.1, 0.6, 0.9),
        )),
    );
    // Mirrored, so its far side is culled by the other winding.
    frame.push(
        Shape::Cone,
        instance(
            vec3(0.0, 0.0, -2.0),
            turn,
            vec3(-1.0, 1.0, 1.0),
            color(0.9, 0.8, 0.2),
        ),
    );
    if picture.baked {
        // Open sky at the near corners, little under the far ones.
        let corner = |x: f32, z: f32| SceneVertex {
            position: [x, -1.0, z],
            normal: [0.0, 1.0, 0.0],
            uv: [0.0; 2],
            tangent: [1.0, 0.0, 0.0, 1.0],
        };
        let ground = Arc::new(SceneMesh::new(
            vec![
                corner(-3.0, -3.0),
                corner(3.0, -3.0),
                corner(-3.0, 3.0),
                corner(3.0, 3.0),
            ],
            &[
                [0.3, 0.5, 0.3, 0.1],
                [0.3, 0.5, 0.3, 0.4],
                [0.3, 0.5, 0.3, 1.0],
                [0.3, 0.5, 0.3, 0.7],
            ],
            &[0, 2, 1, 1, 2, 3],
        ));
        let mut group = SceneGroup::new();
        group.push_mesh(
            &ground,
            MaterialId::BAKED,
            instance(Vec3::ZERO, Quat::IDENTITY, one, color(1.0, 1.0, 1.0)),
        );
        frame.push_group(&Arc::new(group));
    } else {
        frame.push(
            Shape::Plane,
            instance(
                vec3(0.0, -1.0, 0.0),
                Quat::IDENTITY,
                vec3(6.0, 1.0, 6.0),
                color(0.3, 0.5, 0.3),
            ),
        );
    }
    frame.push_unlit(
        Shape::Cube,
        instance(
            vec3(0.0, 1.4, 0.0),
            Quat::IDENTITY,
            vec3(1.5, 0.05, 0.05),
            color(0.2, 1.0, 0.3),
        ),
    );
    if picture.reveal {
        let wall = r.create_scene_material(
            gpu,
            &Material {
                base_color: LinearStraight::new(0.8, 0.75, 0.7, 1.0),
                reveal: true,
                ..Material::default()
            },
        );
        frame.push_with(
            Shape::Cube,
            wall,
            instance(
                vec3(1.6, 0.5, 2.6),
                Quat::IDENTITY,
                vec3(1.6, 1.4, 0.1),
                color(1.0, 1.0, 1.0),
            ),
        );
        frame.reveal = Some(Reveal {
            target: vec3(1.2, 0.0, 0.0),
            radius: 1.2,
        });
    }
    for (x, z) in [(-0.4, 1.5), (0.5, 1.0), (0.0, -0.5)] {
        frame.push_sprite(SceneSprite::new(
            vec3(x, 0.4, z),
            0.6,
            LinearStraight::new(1.0, 0.8, 0.4, 0.7),
        ));
    }
    let slot = SceneSlot(0);
    let rect = Rect {
        x: 0.0,
        y: 0.0,
        w: side,
        h: side,
    };
    let target = gpu.create_texture(&TextureDesc {
        width: SIDE,
        height: SIDE,
        format: TextureFormat::Bgra8Unorm,
        render_target: true,
        label: "lane",
    });
    for fill in 1..=picture.fills.max(1) {
        let mut next = frame.clone();
        if picture.moving {
            next.push(Shape::Cube, cube(fill));
            next.lag = if fill % 2 == 1 { 0.5 } else { 0.0 };
        }
        r.swap_scene(slot, &mut next);
        r.upload(
            gpu,
            &[Primitive::Scene(SceneDraw {
                rect,
                slot,
                revision: u64::from(fill),
                mask: None,
            })],
        );
        r.render_to_texture(gpu, target, [0.0, 0.0, 0.0, 1.0], [side, side]);
    }
    target
}
