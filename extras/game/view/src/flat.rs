//! The flat drawing over a game viewport: the World's sprites and the
//! tilemaps of its static cells, as cells of their sheets, and the light
//! map of a dark flat view. Seen through an orthographic camera only, in
//! the camera's own plane: a point of the World lands where the scene
//! draws it, so a sprite stands on the box it is the picture of.
//!
//! Draws go in the sheets' layers, lowest first, tiles before sprites of
//! the same layer and each in the order the World holds it; a flat view's
//! light map is multiplied over all of them and the scene beneath. A
//! tilemap's tiles are looked at by the chunks of its grid in view. The
//! drawing is rebuilt every frame the viewport fills and handed on only
//! when it differs from the last.

use viso_game::kit::{CameraView, Sprite, Stage};
use viso_game::level::TileLayer;
use viso_game::{EntityId, ResidentCell, Scheduler, StaticCell};
use viso_render::blend::Blend;
use viso_render::{
    ExtendMode, FilterMode, Gradient, GradientKind, GradientStop, ImageDraw, InterpolationSpace,
    Point, Primitive, Quad, Rect, SamplerDesc, TextureId,
};
use viso_ui::resource::ResourceId;
use viso_ui::scene3d::{Quat, Vec3};
use viso_ui::scenes::SceneOverlay;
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
/// How far, in half views, the view may pan from where the drawing was
/// anchored before it is drawn again about where the view is: the drawing
/// reaches that much past the view each way.
const DRIFT: f32 = 0.5;

#[derive(Debug, Clone, Copy, PartialEq)]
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

    /// How far `rot` turns a sprite in view, clockwise in radians: where
    /// it takes the world's x axis, seen in the plane; none when that is
    /// seen end on.
    fn turn(self, rot: Quat) -> f32 {
        if rot == Quat::IDENTITY {
            return 0.0;
        }
        let x = rot.rotate(Vec3::new(1.0, 0.0, 0.0));
        let (sx, sy) = (x.dot(self.right), -x.dot(self.up));
        let base = (
            Vec3::new(1.0, 0.0, 0.0).dot(self.right),
            -Vec3::new(1.0, 0.0, 0.0).dot(self.up),
        );
        if sx * sx + sy * sy < 1e-8 || base.0 * base.0 + base.1 * base.1 < 1e-8 {
            return 0.0;
        }
        sy.atan2(sx) - base.1.atan2(base.0)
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

/// The tiles a side of a chunk spans.
const CHUNK: u16 = 16;

/// A tile layer's tiles by the chunk of the grid they stand in, so a fill
/// looks at the chunks in view, not every tile.
#[derive(Debug, Default)]
struct Chunks {
    /// Each chunk's centre and its range of `order`.
    chunks: Vec<(Vec3, u32, u32)>,
    /// The tiles' indices, chunk by chunk, in order within each.
    order: Vec<u32>,
}

impl Chunks {
    fn of(layer: &TileLayer) -> Chunks {
        let key = |n: u32| {
            let [col, row, _] = layer.tiles[n as usize];
            (row / CHUNK, col / CHUNK)
        };
        let mut order: Vec<u32> = (0..layer.tiles.len() as u32).collect();
        order.sort_by_key(|&n| (key(n), n));
        let mut chunks = Vec::new();
        let mut from = 0;
        while from < order.len() {
            let k = key(order[from]);
            let to = from + order[from..].iter().take_while(|&&n| key(n) == k).count();
            let (row, col) = (k.0 * CHUNK, k.1 * CHUNK);
            let last = CHUNK - 1;
            let a = Vec3::from_array(layer.centre(col, row));
            let b = Vec3::from_array(layer.centre(col + last, row + last));
            chunks.push(((a + b) * 0.5, from as u32, to as u32));
            from = to;
        }
        Chunks { chunks, order }
    }
}

/// What a viewport keeps to draw its flat overlay.
#[derive(Debug, Default)]
pub(crate) struct Flat {
    /// The resident set as last seen, and its cells that hold tiles.
    seen: Vec<ResidentCell>,
    /// Each cell holding tiles, and each of its layers' chunks.
    tiled: Vec<(std::sync::Arc<StaticCell>, Vec<Chunks>)>,
    sprites: Vec<(EntityId, Vec3, Quat, Sprite)>,
    pending: Vec<Pending>,
    /// The textures of the sheets this fill drew, by resource.
    textures: Vec<(u64, Option<TextureId>)>,
    next: Vec<Primitive>,
    /// The view the drawing is placed about, and its height: a view that
    /// pans moves the drawing (`SceneOverlay::set_shift`), drawn again
    /// about it only once it pans past the drift or turns or zooms.
    anchor: Option<(Plane, f32)>,
}

impl Flat {
    /// Draws the World `scheduler` runs as `view` sees it into `overlay`,
    /// touching it when the drawing differs from the one it holds or
    /// `redrawn` (the frame was filled again, so its sheets are asked for
    /// again). A sheet is drawn from the texture `texture_of` makes of its
    /// image, `asset`, and not until it has one.
    pub(crate) fn fill(
        &mut self,
        view: &CameraView,
        scheduler: &Scheduler,
        texture_of: &mut dyn FnMut(&Asset) -> Option<TextureId>,
        asset: &dyn Fn(ResourceId) -> Option<Asset>,
        overlay: &mut SceneOverlay,
        redrawn: bool,
    ) {
        self.next.clear();
        self.pending.clear();
        self.textures.clear();
        let height = view.ortho;
        let seen = (height > 0.0).then(|| Plane::of(view)).flatten();
        let (plane, shift) = anchored(self.anchor, seen, height);
        self.anchor = plane.map(|p| (p, height));
        let half = (height * REACH, height * 0.5);
        if let Some(plane) = plane {
            let world = scheduler.world();
            let clock = scheduler.clock();
            let alpha = scheduler.frame_alpha();
            let seconds = clock.time() + f64::from(alpha) * clock.fixed_dt();
            let mut texture = |id: u64, textures: &mut Vec<(u64, Option<TextureId>)>| {
                if let Some(&(_, t)) = textures.iter().find(|(k, _)| *k == id) {
                    return t;
                }
                let t = asset(ResourceId(id)).and_then(|a| texture_of(&a));
                textures.push((id, t));
                t
            };
            // What the view may see while it pans within the drift.
            let reach = (half.0 * (1.0 + DRIFT), half.1 * (1.0 + DRIFT));
            if world.sync_static_set(&mut self.seen) {
                self.tiled.clear();
                self.tiled.extend(
                    world
                        .static_cells()
                        .into_iter()
                        .filter_map(|(_, _, c)| c.filter(|c| !c.tiles.is_empty()))
                        .map(|c| {
                            let chunks = c.tiles.iter().map(Chunks::of).collect();
                            (c, chunks)
                        }),
                );
            }
            for (cell, chunks) in &self.tiled {
                for (layer, chunks) in cell.tiles.iter().zip(chunks) {
                    let Some(t) = texture(layer.sheet.image.0, &mut self.textures) else {
                        continue;
                    };
                    tiles(layer, chunks, t, plane, reach, &mut self.pending);
                }
            }
            world.extract_sprites(alpha, &mut self.sprites);
            for (n, &(_, at, rot, sprite)) in self.sprites.iter().enumerate() {
                let Some(t) = texture(sprite.image.0, &mut self.textures) else {
                    continue;
                };
                let (x, y) = plane.at(at);
                let (w, h) = (sprite.size.x, sprite.size.y);
                let turn = plane.turn(rot);
                let r = if turn == 0.0 {
                    (w, h)
                } else {
                    (w.max(h), w.max(h))
                };
                if x.abs() - r.0 > reach.0 || y.abs() - r.1 > reach.1 {
                    continue;
                }
                let mut uv = rect(sprite.uv(sprite.cell_at(seconds)));
                if sprite.flip {
                    uv.x += uv.w;
                    uv.w = -uv.w;
                }
                let mut image = image(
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
                if let Primitive::Image(draw) = &mut image {
                    draw.turn = turn;
                }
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
        overlay.set_shift(shift);
    }
}

/// The view a drawing for `seen`, `height` high, is placed about, and how
/// far that one draws moved for `seen` (`x` right, `y` down): `anchor`, the
/// last one, while `seen` only panned within the drift of it, else `seen`.
fn anchored(
    anchor: Option<(Plane, f32)>,
    seen: Option<Plane>,
    height: f32,
) -> (Option<Plane>, [f32; 2]) {
    let half = (height * REACH, height * 0.5);
    let kept = anchor.zip(seen).filter(|((a, h), now)| {
        let (x, y) = now.at(a.eye);
        *h == height
            && a.right == now.right
            && a.up == now.up
            && x.abs() <= half.0 * DRIFT
            && y.abs() <= half.1 * DRIFT
    });
    match kept {
        Some(((a, _), now)) => {
            let (x, y) = now.at(a.eye);
            (Some(a), [x, y])
        }
        None => (seen, [0.0, 0.0]),
    }
}

/// The tiles of `layer` within `reach` of the view's centre, as draws: of
/// the chunks in reach alone.
fn tiles(
    layer: &TileLayer,
    chunks: &Chunks,
    t: TextureId,
    plane: Plane,
    reach: (f32, f32),
    out: &mut Vec<Pending>,
) {
    let s = layer.size;
    let across = Vec3::new(s, 0.0, 0.0);
    let down = if layer.lying {
        Vec3::new(0.0, 0.0, s)
    } else {
        Vec3::new(0.0, -s, 0.0)
    };
    let (w, h) = plane.extent(across, down);
    let span = f32::from(CHUNK);
    let (cw, ch) = (w * span, h * span);
    let near = chunks.chunks.iter().filter(|&&(c, _, _)| {
        let (x, y) = plane.at(c);
        x.abs() - cw <= reach.0 && y.abs() - ch <= reach.1
    });
    for &(_, from, to) in near {
        for &n in &chunks.order[from as usize..to as usize] {
            tile(layer, n, t, plane, reach, (w, h), out);
        }
    }
}

/// Tile `n` of `layer`, `w` by `h` across in view, when within `reach`.
fn tile(
    layer: &TileLayer,
    n: u32,
    t: TextureId,
    plane: Plane,
    reach: (f32, f32),
    (w, h): (f32, f32),
    out: &mut Vec<Pending>,
) {
    let s = layer.size;
    let [col, row, cell] = layer.tiles[n as usize];
    let (x, y) = plane.at(Vec3::from_array(layer.centre(col, row)));
    if x.abs() - w > reach.0 || y.abs() - h > reach.1 {
        return;
    }
    let uv = rect(layer.sheet.uv(cell));
    // A hair wider, so neighbouring tiles leave no seam between them.
    let rect = Rect {
        x: x - w * 0.5 - 0.001 * s,
        y: y - h * 0.5 - 0.001 * s,
        w: w * 1.002,
        h: h * 1.002,
    };
    out.push((layer.sheet.layer, 0, n, image(rect, uv, &layer.sheet, t)));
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
        turn: 0.0,
        recolor: false,
    })
}

/// The stage's light map over what `out` draws, when its ambient is dark:
/// the ambient everywhere, brightened about each light to its color over
/// its range, multiplied over the drawing.
fn light_map(stage: &Stage, plane: Plane, height: f32, out: &mut Vec<Primitive>) {
    let Some(ambient) = stage.ambient() else {
        return;
    };
    let (w, h) = (height * REACH * 2.0 * (1.0 + DRIFT), height * (1.0 + DRIFT));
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

#[cfg(test)]
mod tests {
    use super::*;

    /// The chunks in reach draw what testing every tile does, in the same
    /// order once sorted, and look at a fraction of the tiles.
    #[test]
    fn a_view_that_pans_moves_the_drawing_until_it_drifts_too_far() {
        let at = |x: f32| {
            Plane::of(&CameraView {
                eye: Vec3::new(x, 0.0, 30.0),
                target: Vec3::new(x, 0.0, 0.0),
                up: Vec3::new(0.0, 1.0, 0.0),
                fov: 0.0,
                ortho: 8.0,
                flat: true,
                near: 0.1,
                far: 100.0,
            })
        };
        let (first, shift) = anchored(None, at(0.0), 8.0);
        assert_eq!((first, shift), (at(0.0), [0.0, 0.0]));
        let anchor = first.map(|p| (p, 8.0));
        // Panned 3 m right: drawn where it was, moved 3 m left.
        let (kept, shift) = anchored(anchor, at(3.0), 8.0);
        assert_eq!((kept, shift), (at(0.0), [-3.0, 0.0]));
        // Past the drift (half of the widest view's 16 m each side), or
        // zoomed: drawn again about the view.
        assert_eq!(anchored(anchor, at(9.0), 8.0), (at(9.0), [0.0, 0.0]));
        assert_eq!(anchored(anchor, at(1.0), 6.0), (at(1.0), [0.0, 0.0]));
    }

    #[test]
    fn a_sprite_turns_in_view_as_its_pose_turns_about_the_view() {
        let side = |eye: Vec3, up: Vec3| {
            Plane::of(&CameraView {
                eye,
                target: Vec3::ZERO,
                up,
                fov: 0.0,
                ortho: 12.0,
                flat: true,
                near: 0.1,
                far: 100.0,
            })
            .expect("a plane")
        };
        let quarter = core::f32::consts::FRAC_PI_2;
        // Seen from +z, y up: a quarter turn about z is a quarter turn
        // counterclockwise on screen.
        let plane = side(Vec3::new(0.0, 0.0, 30.0), Vec3::new(0.0, 1.0, 0.0));
        let about = |axis: Vec3, a: f32| Quat::from_axis_angle(axis, a);
        assert_eq!(plane.turn(Quat::IDENTITY), 0.0);
        let t = plane.turn(about(Vec3::new(0.0, 0.0, 1.0), quarter));
        assert!((t + quarter).abs() < 1e-5, "{t}");
        // A turn about the line of sight's normal in the plane is seen end
        // on: none.
        let t = plane.turn(about(Vec3::new(0.0, 1.0, 0.0), quarter));
        assert_eq!(t, 0.0);
        // From above, z down the screen: a turn about y.
        let plane = side(Vec3::new(0.0, 30.0, 0.0), Vec3::new(0.0, 0.0, -1.0));
        let t = plane.turn(about(Vec3::new(0.0, 1.0, 0.0), quarter));
        assert!((t.abs() - quarter).abs() < 1e-5, "{t}");
    }

    #[test]
    fn a_tilemap_draws_the_tiles_in_view_by_its_chunks() {
        let side = 300u16;
        let layer = TileLayer {
            sheet: Sprite::sheet(1, 4, 4),
            corner: [-150.0, 150.0, 0.0],
            size: 1.0,
            lying: false,
            tiles: (0..side)
                .flat_map(|row| (0..side).map(move |col| [col, row, (col + row) % 16]))
                .filter(|t| (t[0] * 7 + t[1]) % 5 != 0)
                .collect(),
        };
        let chunks = Chunks::of(&layer);
        assert_eq!(chunks.order.len(), layer.tiles.len());
        let view = CameraView {
            eye: Vec3::new(10.0, -20.0, 30.0),
            target: Vec3::new(10.0, -20.0, 0.0),
            up: Vec3::new(0.0, 1.0, 0.0),
            fov: 0.0,
            ortho: 12.0,
            flat: true,
            near: 0.1,
            far: 100.0,
        };
        let plane = Plane::of(&view).expect("a plane");
        let height = 12.0;
        let reach = (height * REACH, height * 0.5);
        let t = TextureId::new(1);
        let mut by_chunks = Vec::new();
        tiles(&layer, &chunks, t, plane, reach, &mut by_chunks);
        let every = Chunks {
            chunks: vec![(Vec3::new(0.0, 0.0, 0.0), 0, layer.tiles.len() as u32)],
            order: (0..layer.tiles.len() as u32).collect(),
        };
        let mut all = Vec::new();
        let (w, h) = plane.extent(Vec3::new(1.0, 0.0, 0.0), Vec3::new(0.0, -1.0, 0.0));
        for &n in &every.order {
            tile(&layer, n, t, plane, reach, (w, h), &mut all);
        }
        let key = |p: &Pending| (p.0, p.1, p.2);
        by_chunks.sort_unstable_by_key(key);
        all.sort_unstable_by_key(key);
        assert!(
            !all.is_empty() && all.len() < layer.tiles.len() / 50,
            "{}",
            all.len()
        );
        assert_eq!(by_chunks, all);
    }
}
