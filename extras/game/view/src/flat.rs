//! The flat drawing over a game viewport: the World's sprites and the
//! tilemaps of its static cells, as cells of their sheets, and the light
//! map of a dark flat view. Seen through an orthographic camera only, in
//! the camera's own plane: a point of the World lands where the scene
//! draws it, so a sprite stands on the box it is the picture of.
//!
//! Draws go in the sheets' layers, lowest first, tiles before sprites of
//! the same layer and each in the order the World holds it; a flat view's
//! light map is multiplied over all of them and the scene beneath. The drawing is rebuilt every frame the
//! viewport fills and handed on only when it differs from the last.

use viso_game::kit::{CameraView, Sprite, Stage};
use viso_game::level::TileLayer;
use viso_game::{EntityId, ResidentCell, Scheduler, StaticCell};
use viso_render::blend::Blend;
use viso_render::{
    ExtendMode, FilterMode, Gradient, GradientKind, GradientStop, ImageDraw, InterpolationSpace,
    Point, Primitive, Quad, Rect, SamplerDesc, TextureId,
};
use viso_ui::resource::ResourceId;
use viso_ui::scene3d::Vec3;
use viso_ui::scenes::{SceneModels, SceneOverlay};
use viso_ui::{Asset, Rgba};

/// How sheets are sampled: texel for texel, so pixel art stays crisp.
const SHEET: SamplerDesc = SamplerDesc {
    filter: FilterMode::Nearest,
    address: viso_render::AddressMode::ClampToEdge,
};

/// How far across, in view heights, a draw may lie from the view's centre
/// and still be drawn: the widest view the overlay is shown in is twice as
/// wide as high on each side.
const REACH: f32 = 2.0;

/// The camera's plane: its eye, and its right and up directions.
#[derive(Clone, Copy)]
struct Plane {
    eye: Vec3,
    right: Vec3,
    up: Vec3,
}

impl Plane {
    fn of(view: &CameraView) -> Option<Plane> {
        let unit = |v: Vec3| {
            let n = v.length();
            (n > 1e-6 && n.is_finite()).then(|| v * (1.0 / n))
        };
        let forward = unit(view.target - view.eye)?;
        let right = unit(forward.cross(view.up))?;
        Some(Plane {
            eye: view.eye,
            right,
            up: right.cross(forward),
        })
    }

    /// Where `p` lands, `x` right and `y` down from the view's centre.
    fn at(self, p: Vec3) -> (f32, f32) {
        let d = p - self.eye;
        (d.dot(self.right), -d.dot(self.up))
    }

    /// How wide and high a span of `a` along one axis and `b` along another
    /// lands.
    fn extent(self, a: Vec3, b: Vec3) -> (f32, f32) {
        (
            a.dot(self.right).abs() + b.dot(self.right).abs(),
            a.dot(self.up).abs() + b.dot(self.up).abs(),
        )
    }
}

/// A draw waiting for its turn: its layer, tiles (0) before sprites (1),
/// and the order it came in.
type Pending = (i32, u8, u32, Primitive);

/// What a viewport keeps to draw its flat overlay.
#[derive(Debug, Default)]
pub(crate) struct Flat {
    /// The resident set as last seen, and its cells that hold tiles.
    seen: Vec<ResidentCell>,
    tiled: Vec<std::sync::Arc<StaticCell>>,
    sprites: Vec<(EntityId, Vec3, Sprite)>,
    pending: Vec<Pending>,
    /// The textures of the sheets this fill drew, by resource.
    textures: Vec<(u64, Option<TextureId>)>,
    next: Vec<Primitive>,
}

impl Flat {
    /// Draws the World `scheduler` runs as `view` sees it into `overlay`,
    /// touching it when the drawing differs from the one it holds or
    /// `redrawn` (the frame was filled again, so its sheets are asked for
    /// again).
    pub(crate) fn fill(
        &mut self,
        view: &CameraView,
        scheduler: &Scheduler,
        models: &mut SceneModels<'_>,
        asset: &dyn Fn(ResourceId) -> Option<Asset>,
        overlay: &mut SceneOverlay,
        redrawn: bool,
    ) {
        self.next.clear();
        self.pending.clear();
        self.textures.clear();
        let height = view.ortho;
        let plane = (height > 0.0).then(|| Plane::of(view)).flatten();
        if let Some(plane) = plane {
            let world = scheduler.world();
            let clock = scheduler.clock();
            let alpha = scheduler.frame_alpha();
            let seconds = clock.time() + f64::from(alpha) * clock.fixed_dt();
            let mut texture = |id: u64, textures: &mut Vec<(u64, Option<TextureId>)>| {
                if let Some(&(_, t)) = textures.iter().find(|(k, _)| *k == id) {
                    return t;
                }
                let t = asset(ResourceId(id)).and_then(|a| models.texture(&a));
                textures.push((id, t));
                t
            };
            let reach = (height * REACH, height * 0.5);
            if world.sync_static_set(&mut self.seen) {
                self.tiled.clear();
                self.tiled.extend(
                    world
                        .static_cells()
                        .into_iter()
                        .filter_map(|(_, _, c)| c.filter(|c| !c.tiles.is_empty())),
                );
            }
            for cell in &self.tiled {
                for layer in &cell.tiles {
                    let Some(t) = texture(layer.sheet.image.0, &mut self.textures) else {
                        continue;
                    };
                    tiles(layer, t, plane, reach, &mut self.pending);
                }
            }
            world.extract_sprites(alpha, &mut self.sprites);
            for (n, &(_, at, sprite)) in self.sprites.iter().enumerate() {
                let Some(t) = texture(sprite.image.0, &mut self.textures) else {
                    continue;
                };
                let (x, y) = plane.at(at);
                let (w, h) = (sprite.size.x, sprite.size.y);
                if x.abs() - w > reach.0 || y.abs() - h > reach.1 {
                    continue;
                }
                let mut uv = rect(sprite.uv(sprite.cell_at(seconds)));
                if sprite.flip {
                    uv.x += uv.w;
                    uv.w = -uv.w;
                }
                let image = image(
                    Rect {
                        x: x - w * 0.5,
                        y: y - h * 0.5,
                        w,
                        h,
                    },
                    uv,
                    &sprite,
                    t,
                );
                self.pending.push((sprite.layer, 1, n as u32, image));
            }
            // A stable order: by layer, tiles first, then as they came.
            self.pending.sort_unstable_by_key(|p| (p.0, p.1, p.2));
            self.next.extend(self.pending.drain(..).map(|p| p.3));
            if view.flat {
                light_map(&scheduler.stage(), plane, height, &mut self.next);
            }
        }
        let height = if self.next.is_empty() { 0.0 } else { height };
        if redrawn || overlay.height != height || overlay.primitives != self.next {
            std::mem::swap(&mut overlay.primitives, &mut self.next);
            overlay.height = height;
            overlay.touch();
        }
    }
}

/// The tiles of `layer` within `reach` of the view's centre, as draws.
fn tiles(layer: &TileLayer, t: TextureId, plane: Plane, reach: (f32, f32), out: &mut Vec<Pending>) {
    let s = layer.size;
    let across = Vec3::new(s, 0.0, 0.0);
    let down = if layer.lying {
        Vec3::new(0.0, 0.0, s)
    } else {
        Vec3::new(0.0, -s, 0.0)
    };
    let (w, h) = plane.extent(across, down);
    for (n, &[col, row, cell]) in layer.tiles.iter().enumerate() {
        let (x, y) = plane.at(Vec3::from_array(layer.centre(col, row)));
        if x.abs() - w > reach.0 || y.abs() - h > reach.1 {
            continue;
        }
        let uv = rect(layer.sheet.uv(cell));
        // A hair wider, so neighbouring tiles leave no seam between them.
        let rect = Rect {
            x: x - w * 0.5 - 0.001 * s,
            y: y - h * 0.5 - 0.001 * s,
            w: w * 1.002,
            h: h * 1.002,
        };
        out.push((
            layer.sheet.layer,
            0,
            n as u32,
            image(rect, uv, &layer.sheet, t),
        ));
    }
}

fn rect([x, y, w, h]: [f32; 4]) -> Rect {
    Rect { x, y, w, h }
}

fn image(rect: Rect, uv: Rect, sheet: &Sprite, texture: TextureId) -> Primitive {
    let t = sheet.tint;
    Primitive::Image(ImageDraw {
        rect,
        uv,
        tint: Rgba::new(t.x, t.y, t.z, t.w),
        texture,
        sampler: SHEET,
        mask: None,
    })
}

/// The stage's light map over what `out` draws, when its ambient is dark:
/// the ambient everywhere, brightened about each light to its color over
/// its range, multiplied over the drawing.
fn light_map(stage: &Stage, plane: Plane, height: f32, out: &mut Vec<Primitive>) {
    let Some(ambient) = stage.ambient() else {
        return;
    };
    let (w, h) = (height * REACH * 2.0, height);
    let all = Rect {
        x: -w * 0.5,
        y: -h * 0.5,
        w,
        h,
    };
    out.push(Primitive::Layer(viso_render::LayerClip {
        clip: all,
        opacity: 1.0,
        blur_sigma: 0.0,
        backdrop_sigma: 0.0,
    }));
    out.push(Primitive::Blend(Blend::Multiply));
    let [r, g, b] = ambient;
    out.push(Primitive::Quad(Quad {
        rect: all,
        color: Rgba::new(r, g, b, 1.0),
        radius: 0.0,
        border: viso_render::Border::NONE,
    }));
    for light in stage.lights() {
        let range = light.range;
        if range.is_nan() || range <= 0.0 {
            continue;
        }
        let (x, y) = plane.at(light.at);
        let lit: [f32; 3] =
            core::array::from_fn(|i| (ambient[i] + light.color[i] * light.intensity).min(1.0));
        let color = |a| Rgba::new(lit[0], lit[1], lit[2], a);
        out.push(Primitive::Gradient(Gradient {
            rect: Rect {
                x: x - range,
                y: y - range,
                w: range * 2.0,
                h: range * 2.0,
            },
            kind: GradientKind::Radial,
            extend: ExtendMode::Clamp,
            p0: Point::new(x, y),
            p1: Point::new(range, 0.0),
            stops: vec![
                GradientStop {
                    offset: 0.0,
                    color: color(1.0),
                },
                GradientStop {
                    offset: 1.0,
                    color: color(0.0),
                },
            ],
            interp: InterpolationSpace::LinearRgb,
            mask: None,
        }));
    }
    out.push(Primitive::LayerEnd);
}
