//! A game run drawn as a sheet of frames: what `viso test game --sheet`
//! hands a headless build.
//!
//! The run is the scenario's: the module's systems on a world seeded by the
//! tape, the tape's input, one fixed tick a frame and then every
//! `FrameUpdate` with the frame lasting one tick. Each frame the sheet shows
//! is the World as a `GameViewport` draws it, through the stage's camera,
//! its sprites and tilemaps over it, rendered by the software raster into a
//! tile, its tick stamped in the corner. The tiles are laid out in rows on
//! a dark ground. The sheets of sprites and tiles are the images the view
//! of the game the thread mounted ships: a run with none draws the World
//! alone.
//!
//! Cold path: one run per sheet.

use std::rc::Rc;

use viso_behavior::{Budget, Module, Vm};
use viso_game::{InputTape, Scheduler};
use viso_gpu::{CpuRaster, GpuBackend, TextureDesc, TextureFormat};
use viso_image::snapshot::Image;
use viso_render::scene3d::SceneFrame;
use viso_render::{Primitive, Rect, Renderer, SceneDraw, SceneSlot, TextureId};
use viso_ui::resource::ResourceId;
use viso_ui::scenes::SceneOverlay;
use viso_ui::{Asset, AssetSource};
use viso_view::headless::SessionSheet;

use crate::WorldScene;

/// The pixels between tiles and around them.
const GAP: u32 = 4;
/// The ground between the tiles, BGRA.
const GROUND: [u8; 4] = [0x1c, 0x18, 0x16, 0xff];

/// Draws `sheet`.
///
/// # Errors
///
/// When the module or the tape does not decode, the module does not link,
/// the start faults or the tape does not fit the build.
pub fn render(sheet: &SessionSheet) -> Result<Image, String> {
    render_with(sheet, &crate::session::mounted_asset)
}

/// [`render`]s `sheet`, its sprites and tiles drawn from the images `asset`
/// gives.
fn render_with(
    sheet: &SessionSheet,
    asset: &dyn Fn(ResourceId) -> Option<Asset>,
) -> Result<Image, String> {
    let module =
        Module::decode(&sheet.module).map_err(|e| format!("the module does not load: {e}"))?;
    let tape =
        InputTape::decode(&sheet.tape).map_err(|e| format!("the tape does not decode: {e}"))?;
    let grant: Vec<&str> = module.capabilities().iter().map(|c| &**c).collect();
    let mut vm = Vm::new(Rc::new(module.clone()), Budget::default());
    vm.link(&viso_game::natives(), &grant)
        .map_err(|e| format!("the natives do not link: {e}"))?;
    let tick = 1.0 / f64::from(tape.tick_rate.max(1));
    // Stepped as the app's games are, on the engines it installed.
    let mut game =
        Scheduler::with_plugins(vm, tape.seed, crate::plugins::installed()).map_err(|error| {
            match error {
                viso_game::GameError::Fault(fault) => crate::describe_fault(&module, &fault),
                other => other.to_string(),
            }
        })?;
    game.play(tape)
        .map_err(|e| format!("the tape does not fit: {e}"))?;

    let scale = sheet.tile.scale as f32;
    let (lw, lh) = (sheet.tile.width as f32, sheet.tile.height as f32);
    // A pixel at least: a small surface at a small scale rounds to none.
    let tw = ((lw * scale).round() as u32).max(1);
    let th = ((lh * scale).round() as u32).max(1);
    let mut gpu = CpuRaster::new();
    viso_render::scene3d::link_for(&gpu);
    let mut renderer = Renderer::new(&mut gpu, TextureFormat::Bgra8UnormSrgb);
    renderer.set_surface_size([lw, lh], scale);
    // Each frame shown whole: nothing held back for a later frame.
    renderer.set_scene_settled(true);
    let target = gpu.create_texture(&TextureDesc {
        width: tw,
        height: th,
        format: TextureFormat::Bgra8UnormSrgb,
        render_target: true,
        label: "game-sheet",
    });

    let ticks: Vec<u64> = sheet.ticks().collect();
    let columns = sheet.columns();
    let rows = (ticks.len() as u32).div_ceil(columns).max(1);
    let (width, height) = (
        columns * tw + (columns + 1) * GAP,
        rows * th + (rows + 1) * GAP,
    );
    let mut bgra = GROUND.repeat(width as usize * height as usize);

    let slot = SceneSlot(0);
    // Nor waiting on work off the frame: the same run draws the same sheet
    // however busy the machine is.
    let mut scene = WorldScene::default();
    scene.set_settled(true);
    scene.set_budget(crate::scene::CellBudget {
        upload_bytes: usize::MAX,
        ..crate::scene::CellBudget::default()
    });
    let mut frame = SceneFrame::new();
    let mut revision = 0;
    let mut flat = crate::flat::Flat::default();
    let mut overlay = SceneOverlay::default();
    let mut textures = Vec::new();
    let mut draws = Vec::new();
    let mut shown = ticks.iter().copied().enumerate().peekable();
    for t in 0..sheet.frames {
        if shown.peek().is_none() {
            break;
        }
        game.step(1);
        game.present(tick);
        game.take_faults();
        let Some((index, _)) = shown.next_if(|&(_, at)| at == t) else {
            continue;
        };
        if scene.fill(&game, None, &mut frame) {
            renderer.swap_scene(slot, &mut frame);
            revision += 1;
        }
        let view = game.stage().view();
        flat.fill(
            &view,
            &game,
            &mut |asset| sheet_texture(&mut gpu, &mut textures, asset),
            asset,
            &mut overlay,
            true,
        );
        let rect = Rect::new(0.0, 0.0, lw, lh);
        draws.clear();
        draws.push(Primitive::Scene(SceneDraw {
            rect,
            slot,
            revision,
            mask: None,
        }));
        overlay.paint_alone(rect, &mut draws);
        renderer.upload(&mut gpu, &draws);
        renderer.render_to_texture(&mut gpu, target, [0.0, 0.0, 0.0, 1.0], [lw, lh]);
        let mut tile = gpu.read_texture(target);
        stamp(&mut tile, tw, t, (scale.round() as u32).max(1) * 2);
        let (col, row) = (index as u32 % columns, index as u32 / columns);
        let (x0, y0) = (GAP + col * (tw + GAP), GAP + row * (th + GAP));
        for y in 0..th {
            let from = (y * tw * 4) as usize;
            let to = (((y0 + y) * width + x0) * 4) as usize;
            bgra[to..to + tw as usize * 4].copy_from_slice(&tile[from..from + tw as usize * 4]);
        }
    }
    Ok(Image::from_bgra8(width, height, &bgra))
}

/// The texture of the image `asset` on `gpu`, decoded and uploaded the
/// first time it is asked for: `None` for one that does not decode.
fn sheet_texture(
    gpu: &mut CpuRaster,
    textures: &mut Vec<(ResourceId, Option<TextureId>)>,
    asset: &Asset,
) -> Option<TextureId> {
    if let Some(&(_, t)) = textures.iter().find(|(id, _)| *id == asset.id) {
        return t;
    }
    let texture = match &asset.source {
        AssetSource::Bytes(bytes) => viso_image::decode_raster(bytes).ok().map(|image| {
            // An image holds sRGB-encoded color: its texture decodes a sample.
            let texture = gpu.create_texture(&TextureDesc {
                width: image.width,
                height: image.height,
                format: image.format.srgb().unwrap_or(image.format),
                render_target: false,
                label: "game-sheet-image",
            });
            gpu.write_texture(texture, 0, 0, image.width, image.height, &image.texels);
            texture
        }),
        _ => None,
    };
    textures.push((asset.id, texture));
    texture
}

/// [`render`]s `sheet` as the PNG a headless run writes.
pub(crate) fn draw(sheet: &SessionSheet) -> Result<Vec<u8>, String> {
    render(sheet).map(|image| image.to_png())
}

/// The digits as 3 × 5 bitmaps, a row of three bits each, top first.
const DIGITS: [[u8; 5]; 10] = [
    [0b111, 0b101, 0b101, 0b101, 0b111],
    [0b010, 0b110, 0b010, 0b010, 0b111],
    [0b111, 0b001, 0b111, 0b100, 0b111],
    [0b111, 0b001, 0b111, 0b001, 0b111],
    [0b101, 0b101, 0b111, 0b001, 0b001],
    [0b111, 0b100, 0b111, 0b001, 0b111],
    [0b111, 0b100, 0b111, 0b101, 0b111],
    [0b111, 0b001, 0b010, 0b010, 0b010],
    [0b111, 0b101, 0b111, 0b101, 0b111],
    [0b111, 0b101, 0b111, 0b001, 0b111],
];

/// Stamps `tick` in white on a dark plate in the top-left corner of a BGRA
/// tile `width` pixels wide, each bitmap pixel `px` pixels large.
fn stamp(tile: &mut [u8], width: u32, tick: u64, px: u32) {
    let digits: Vec<usize> = tick
        .to_string()
        .bytes()
        .map(|b| (b - b'0') as usize)
        .collect();
    let pad = px;
    let plate_w = digits.len() as u32 * 4 * px - px + 2 * pad;
    let plate_h = 5 * px + 2 * pad;
    let height = tile.len() as u32 / 4 / width;
    let mut put = |x: u32, y: u32, bgra: [u8; 4]| {
        if x < width && y < height {
            let at = ((y * width + x) * 4) as usize;
            tile[at..at + 4].copy_from_slice(&bgra);
        }
    };
    for y in 0..plate_h {
        for x in 0..plate_w {
            put(x, y, [0x10, 0x10, 0x10, 0xff]);
        }
    }
    for (i, &d) in digits.iter().enumerate() {
        let left = pad + i as u32 * 4 * px;
        for (row, bits) in DIGITS[d].iter().enumerate() {
            for col in 0..3u32 {
                if bits & (0b100 >> col) == 0 {
                    continue;
                }
                for dy in 0..px {
                    for dx in 0..px {
                        put(left + col * px + dx, pad + row as u32 * px + dy, [0xff; 4]);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use viso_dsl::assets::{AssetCatalog, AssetFormat};
    use viso_dsl::frontend::{Origin, compile_file_for};
    use viso_dsl::hir::TargetProfile;
    use viso_game::InputTape;
    use viso_ui::resource::AssetKind;
    use viso_view::headless::HeadlessSurface;

    use super::*;

    /// A sprite, cell 1 of a sheet of two, 4 m square in a flat view 10 m
    /// high.
    const GAME: &str = r#"
import viso::game::{Startup, GameStart, Bundle}
import viso::game::kit::{CameraRig, Sprite}
import viso::math::Vec3F32

const SHEET: Sprite = Sprite::sheet(asset("sprites/two.png"), 2, 1)

export system Show implements Startup {
    action startup(cx: GameStart) {
        let here = Vec3F32::new(0.0f32, 0.0f32, 0.0f32)
        cx.spawn(Bundle::empty().at(here).sprite(SHEET.frame(1).size(4.0, 4.0)))
        let eye = Vec3F32::new(0.0f32, 0.0f32, 40.0f32)
        cx.kit.camera(CameraRig::fixed(eye, here).ortho(10.0).flat())
    }
}
"#;

    fn sheet() -> SessionSheet {
        let catalog = AssetCatalog::of(
            "/nonexistent/assets".into(),
            [("sprites/two.png".to_owned(), AssetFormat::Png)],
        );
        let compiled = compile_file_for(
            GAME,
            &Origin {
                package: "app".into(),
                module: vec!["show".into()],
                language: None,
                ..Default::default()
            },
            viso_game::natives(),
            TargetProfile {
                assets: Some(std::rc::Rc::new(catalog)),
                ..TargetProfile::default()
            },
        );
        assert!(!compiled.has_errors(), "{:#?}", compiled.diagnostics);
        SessionSheet {
            module: compiled.behavior.bytecode().expect("bytecode").encode(),
            tape: InputTape::new(1, 60).encode(),
            frames: 2,
            tiles: 1,
            tile: HeadlessSurface {
                width: 180,
                height: 180,
                scale: 1.0,
            },
            output: String::new(),
        }
    }

    /// A sheet of two 4-pixel cells: red, then green.
    fn two() -> Vec<u8> {
        let mut bgra = Vec::new();
        for _ in 0..4 {
            for x in 0..8 {
                bgra.extend(if x < 4 {
                    [0, 0, 0xff, 0xff]
                } else {
                    [0, 0xff, 0, 0xff]
                });
            }
        }
        Image::from_bgra8(8, 4, &bgra).to_png()
    }

    /// The pixel at `(x, y)` of the sheet's first tile, RGBA.
    fn at(image: &Image, x: u32, y: u32) -> [u8; 4] {
        let i = (((GAP + y) * image.width + GAP + x) * 4) as usize;
        image.rgba[i..i + 4].try_into().unwrap()
    }

    #[test]
    fn a_sheet_draws_the_sprites_from_the_images_the_view_ships() {
        let png: viso_ui::AssetBytes = viso_ui::AssetBytes::Shared(two().into());
        let shipped = |id| {
            Some(Asset {
                id,
                kind: AssetKind::Raster,
                source: AssetSource::Bytes(png.clone()),
            })
        };
        let image = render_with(&sheet(), &shipped).expect("the sheet draws");
        // The sprite fills the middle 72 pixels, in its sheet's second cell.
        assert_eq!(at(&image, 90, 90), [0, 0xff, 0, 0xff]);
        assert_eq!(at(&image, 60, 120), [0, 0xff, 0, 0xff]);
        assert_eq!(at(&image, 40, 90), [0, 0, 0, 0xff], "nothing past it");
        // With no image for the sheet, the World alone.
        let bare = render_with(&sheet(), &|_| None).expect("the sheet draws");
        assert_eq!(at(&bare, 90, 90), [0, 0, 0, 0xff]);
    }
}
