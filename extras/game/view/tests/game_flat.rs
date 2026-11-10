//! A flat view draws the World's sprites and tilemaps over its scene: its
//! viewport holds each sheet's image, draws nothing of it until it is
//! resident, then draws every tile and sprite as a cell of its sheet in
//! layer order, where the camera sees it, under a light map multiplied over
//! the whole drawing; a sprite steps through its run of cells and takes the
//! one a system sets, and the solid tiles stop what falls on them.

use std::sync::Arc;

use viso::ui::content::Content;
use viso::ui::{
    BindingTable, BuildCx, NodeId, NodeStore, SemanticProjector, StateStore, TextEdits,
    VirtualLists,
};
use viso_render::asset::{RasterImage, ResourceId};
use viso_render::blend::Blend;
use viso_render::{Primitive, Rect, TextureId};
use viso_ui::AssetPayload;

const TICK: f64 = 1.0 / 60.0;

fn build() -> (NodeStore, NodeId, NodeId) {
    viso_game_view::set_session_executor(Some(viso_game_view::SessionExecutor::Inline));
    let mut store = NodeStore::new();
    let mut states = StateStore::new();
    let mut bindings = BindingTable::new();
    let mut lists = VirtualLists::new();
    let mut text_edits = TextEdits::new();
    let mut projectors = SemanticProjector::new();
    let root = {
        let mut cx = BuildCx::with_reactive(
            &mut store,
            &mut states,
            &mut bindings,
            &mut lists,
            &mut text_edits,
            &mut projectors,
        );
        viso::view!("fixtures/flat.vs")(&mut cx).id()
    };
    assert!(viso_view::take_session_faults().is_empty());
    let viewport = store.arena().children(root).next().expect("the viewport");
    (store, root, viewport)
}

fn overlay(store: &NodeStore, viewport: NodeId) -> (Vec<Primitive>, f32) {
    let Some(Content::Scene { slot, .. }) = store.content_payload(viewport) else {
        panic!("a scene");
    };
    let o = store.scenes().overlay(*slot).expect("the slot's overlay");
    (o.primitives.clone(), o.height)
}

fn images(prims: &[Primitive]) -> Vec<viso_render::ImageDraw> {
    prims
        .iter()
        .filter_map(|p| match p {
            Primitive::Image(i) => Some(*i),
            _ => None,
        })
        .collect()
}

#[test]
fn a_flat_view_draws_its_tiles_and_sprites_from_their_sheet() {
    let (mut store, root, viewport) = build();
    let sheet = ResourceId::of("sprites/quads.png");
    store.run_frame_clients(TICK);
    assert_eq!(
        store.assets().nodes(sheet),
        [viewport],
        "the viewport holds it"
    );
    let (prims, height) = overlay(&store, viewport);
    assert!(images(&prims).is_empty(), "nothing until it is resident");
    assert_eq!(height, 8.0, "the light map, over a view eight metres high");

    // Decoded and uploaded as the facade does.
    let revision = store
        .assets()
        .undecoded()
        .find(|(id, ..)| *id == sheet)
        .map(|(_, revision, _)| revision)
        .expect("offered");
    let raster = RasterImage::rgba8(16, 16, vec![255; 16 * 16 * 4]);
    store.provide_asset(sheet, revision, AssetPayload::Raster(Arc::new(raster)));
    store.attach_texture(sheet, revision, TextureId::new(7));
    for _ in 0..20 {
        store.run_frame_clients(TICK);
    }
    let (prims, _) = overlay(&store, viewport);
    let drawn = images(&prims);
    assert_eq!(
        drawn.len(),
        13,
        "two pictures, eight floor tiles, two posts and the sprite"
    );
    // The pictures first, in the lowest layer, each its own cell though
    // spawned alike.
    assert_eq!(
        drawn[0].uv,
        Rect {
            x: 0.0,
            y: 0.5,
            w: 0.5,
            h: 0.5
        }
    );
    assert_eq!(
        drawn[1].uv,
        Rect {
            x: 0.5,
            y: 0.5,
            w: 0.5,
            h: 0.5
        }
    );
    let drawn = &drawn[2..];
    assert!(drawn.iter().all(|i| i.texture == TextureId::new(7)));
    // The floor's first tile, after the posts of the row above it: column
    // 0 of row 2, cell 0, a metre square centred 3.5 m left of and 2.5 m
    // below the view's centre.
    let first = drawn[2];
    assert!((first.rect.x + 4.0).abs() < 0.01 && (first.rect.y - 2.0).abs() < 0.01);
    assert!((first.rect.w - 1.0).abs() < 0.01);
    assert_eq!(
        first.uv,
        Rect {
            x: 0.0,
            y: 0.0,
            w: 0.5,
            h: 0.5
        }
    );
    // A post is cell 3, the bottom right quarter.
    assert!(drawn[..10].iter().any(|i| i.uv
        == Rect {
            x: 0.5,
            y: 0.5,
            w: 0.5,
            h: 0.5
        }));
    // The sprite last, its layer above the tiles', half transparent,
    // stepping through cells 1 and 2.
    let sprite = drawn[10];
    assert_eq!(sprite.tint.a, 0.5);
    assert!(
        matches!(sprite.uv.x, 0.5 | 0.0) && sprite.uv.w == 0.5,
        "cell 1 or 2"
    );
    // The light map closes the drawing, multiplied over it.
    let blend = prims
        .iter()
        .position(|p| matches!(p, Primitive::Blend(Blend::Multiply)));
    let last_image = prims.iter().rposition(|p| matches!(p, Primitive::Image(_)));
    assert!(blend > last_image, "{prims:#?}");
    assert!(
        prims.iter().any(|p| matches!(p, Primitive::Gradient(_))),
        "a light"
    );

    // A system sets cell 3, mirrored; fallen, it stands on the floor, its
    // centre 0.4 m above the floor's top.
    for _ in 0..80 {
        store.run_frame_clients(TICK);
    }
    let sprite = images(&overlay(&store, viewport).0)[12];
    assert_eq!(
        sprite.uv,
        Rect {
            x: 1.0,
            y: 0.5,
            w: -0.5,
            h: 0.5
        }
    );
    let centre = sprite.rect.y + sprite.rect.h * 0.5;
    assert!(
        (centre - 1.6).abs() < 0.05,
        "it stands on the tiles: {centre}"
    );

    // Painted, the drawing lands in the viewport's box, clipped to it.
    store.layout(
        root,
        Rect {
            x: 0.0,
            y: 0.0,
            w: 160.0,
            h: 160.0,
        },
        &mut Vec::new(),
    );
    let mut out = Vec::new();
    viso_ui::paint_tree(&store, root, &mut out);
    let clip = out.iter().find_map(|p| match p {
        Primitive::Layer(l) => Some(l.clip),
        _ => None,
    });
    assert_eq!(
        clip,
        Some(Rect {
            x: 0.0,
            y: 0.0,
            w: 160.0,
            h: 160.0
        })
    );
    let painted = images(&out);
    assert_eq!(painted.len(), 13);
    // 20 points to the metre: the floor's first tile 80 points left of the
    // centre, at the box's left edge.
    assert!((painted[4].rect.x - 0.0).abs() < 0.5 && (painted[4].rect.w - 20.0).abs() < 0.5);
}
