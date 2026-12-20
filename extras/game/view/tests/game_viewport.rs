//! A `GameViewport` draws the World of the game its view runs: the frame
//! loop fills its scene after the game's frame, commits a new revision only
//! when what it draws moved, and hands each committed frame to the renderer
//! once; freeing the viewport lets its slot go. A paused game's editor
//! opens in a dev run alone.

use viso::ui::AssetPayload;
use viso::ui::content::Content;
use viso::ui::input::Key;
use viso::ui::{
    BindingTable, BuildCx, EffectStore, NodeId, NodeStore, SceneSync, SemanticProjector,
    StateStore, TextEdits, VirtualLists,
};
use viso_gpu::{CpuRaster, GpuBackend, RawWindowHandle};
use viso_render::Renderer;
use viso_render::scene3d::model::ModelAsset;

/// Runs the games this test starts in the frame, ticking on the frame that
/// sends the tick (`threaded_session.rs` covers a simulation thread).
fn inline() {
    viso_game_view::set_session_executor(Some(viso_game_view::SessionExecutor::Inline));
}

const TICK: f64 = 1.0 / 60.0;

fn revision(store: &NodeStore, node: NodeId) -> u64 {
    match store.content_payload(node) {
        Some(Content::Scene { revision, .. }) => *revision,
        other => panic!("a scene, not {other:?}"),
    }
}

/// The frames a sync hands over, as their instance counts, and the slots it
/// releases.
fn sync(store: &mut NodeStore) -> (Vec<usize>, usize) {
    let (mut frames, mut released) = (Vec::new(), 0);
    store.scenes_mut().sync(|s| match s {
        SceneSync::Frame(_, frame) => frames.push(frame.instance_count()),
        SceneSync::Released(_) => released += 1,
    });
    (frames, released)
}

#[test]
fn a_viewport_draws_its_game_and_redraws_only_what_moved() {
    inline();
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
        viso::view!("fixtures/viewport.vs")(&mut cx).id()
    };
    assert!(viso_view::take_session_faults().is_empty());
    let viewport = store.arena().children(root).next().expect("the viewport");
    assert!(store.focusable(viewport), "a press focuses it");
    assert_eq!(revision(&store, viewport), 0, "nothing drawn yet");

    store.run_frame_clients(TICK);
    let first = revision(&store, viewport);
    assert_eq!(first, 1, "the first frame draws");
    let (frames, released) = sync(&mut store);
    assert_eq!(released, 0);
    assert_eq!(frames.len(), 1, "one committed frame for the renderer");
    assert_eq!(frames, [2], "the ground and the player");
    assert_eq!(sync(&mut store).0.len(), 0, "handed over once");

    // A World standing still under a still camera draws nothing new.
    for _ in 0..3 {
        store.run_frame_clients(TICK);
    }
    let still = revision(&store, viewport);
    sync(&mut store);
    for _ in 0..3 {
        store.run_frame_clients(TICK);
    }
    assert_eq!(revision(&store, viewport), still, "the player rests");
    assert!(sync(&mut store).0.is_empty());

    // A moving player does.
    assert!(store.frame_clients_key(Key::Space, true));
    store.run_frame_clients(TICK);
    store.run_frame_clients(TICK);
    assert!(revision(&store, viewport) > still);
    assert_eq!(
        sync(&mut store).0.len(),
        1,
        "one frame however many commits"
    );

    let mut effects = EffectStore::new();
    store.free_tree(root, &mut effects, &mut Vec::new());
    assert_eq!(sync(&mut store).1, 1, "the freed viewport lets its slot go");
    assert!(store.scenes().is_empty());
}

#[test]
fn a_body_drawn_as_a_model_has_its_viewport_hold_the_model() {
    inline();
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
        viso::view!("fixtures/modelled.vs")(&mut cx).id()
    };
    assert!(viso_view::take_session_faults().is_empty());
    let viewport = store.arena().children(root).next().expect("the viewport");
    let crate_glb = viso::ui::resource::ResourceId::of("models/crate.glb");
    assert!(!store.assets().knows(crate_glb), "asked for by the fill");

    store.run_frame_clients(TICK);
    assert!(store.assets().knows(crate_glb), "its bytes are offered");
    assert_eq!(store.assets().nodes(crate_glb), [viewport]);
    let (frames, _) = sync(&mut store);
    assert_eq!(frames, [2], "the kit draws it until the model is resident");

    store.run_frame_clients(TICK);
    assert_eq!(store.assets().nodes(crate_glb), [viewport], "held once");

    // Decoded and uploaded as the facade does, the model is resident: the
    // scene resets and the fill draws its two triangles for the crate.
    let (revision, bytes) = store
        .assets()
        .undecoded()
        .find(|(id, ..)| *id == crate_glb)
        .map(|(_, revision, bytes)| (revision, bytes.to_vec()))
        .expect("offered");
    let mut asset = ModelAsset::decode_embedded(&bytes).expect("a glTF model");
    asset.far = asset.stand_in(1.0 / 64.0).map(std::sync::Arc::new);
    assert!(asset.far.is_some(), "the crate's stand-in");
    let asset = std::sync::Arc::new(asset);
    store.provide_asset(crate_glb, revision, AssetPayload::Model(asset.clone()));
    let mut backend = CpuRaster::new();
    let surface = backend.create_surface(RawWindowHandle::Headless, 64, 64);
    let format = backend.surface_format(surface);
    viso_render::scene3d::link_for(&backend);
    let mut renderer = Renderer::new(&mut backend, format);
    let model = renderer.create_scene_model(&mut backend, &asset);
    assert!(store.attach_model(crate_glb, revision, model).is_ok());
    assert_eq!(
        store.assets().model_far(crate_glb),
        asset.far.as_ref(),
        "kept once the rest is let go of"
    );
    store.run_frame_clients(TICK);
    let (frames, _) = sync(&mut store);
    assert_eq!(frames, [3], "the ground, and the model's two triangles");
    store.run_frame_clients(TICK);
    assert_eq!(
        sync(&mut store).0,
        Vec::<usize>::new(),
        "still: no new frame"
    );

    let mut effects = EffectStore::new();
    store.free_tree(root, &mut effects, &mut Vec::new());
    assert!(store.assets().nodes(crate_glb).is_empty(), "let go with it");
}

#[test]
fn a_paused_game_opens_its_editor_in_a_dev_run_alone() {
    inline();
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
        viso::view!("fixtures/viewport.vs")(&mut cx).id()
    };
    let viewport = store.arena().children(root).next().expect("the viewport");
    let session = viso_game_view::game_session(&store, root).expect("the view runs its game");
    store.run_frame_clients(TICK);
    session
        .borrow_mut()
        .inline_mut()
        .expect("inline")
        .clock_mut()
        .set_paused(true);
    // The label nodes the editor's panels are written into, shown.
    let shown = |store: &NodeStore| {
        store
            .arena()
            .children(viewport)
            .filter(|&n| !store.hidden(n) && !store.hittable(n))
            .count()
    };
    store.run_frame_clients(TICK);
    assert_eq!(shown(&store), 0, "a shipped game paused is just paused");
    viso_view::keep_session_history(Some(1));
    store.run_frame_clients(TICK);
    viso_view::keep_session_history(None);
    assert!(
        shown(&store) > 0,
        "a dev run's paused game shows its panels"
    );
}

/// Its `light_pass` and `display_pass` draw the picture through their
/// shaders, each at its stage with the parameters given; one reading what
/// it drew last keeps the viewport drawing.
#[test]
fn a_viewport_draws_its_picture_through_the_passes_it_is_given() {
    use viso_render::scene3d::PassStage;
    inline();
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
        viso::view!("fixtures/passes.vs")(&mut cx).id()
    };
    assert!(viso_view::take_session_faults().is_empty());
    let viewport = store.arena().children(root).next().expect("the viewport");
    store.run_frame_clients(TICK);
    let mut passes = Vec::new();
    store.scenes_mut().sync(|s| {
        if let SceneSync::Frame(_, frame) = s {
            passes = frame
                .passes
                .iter()
                .map(|p| (p.stage, p.history.is_some(), p.params.to_vec()))
                .collect();
        }
    });
    let param = |v: f32| -> Vec<u8> { v.to_le_bytes().to_vec() };
    assert_eq!(passes.len(), 2, "{passes:?}");
    assert_eq!(passes[0].0, PassStage::Light);
    assert!(passes[0].1, "the echo reads its history");
    assert!(
        passes[0].2.windows(4).any(|w| w == param(0.5)),
        "{passes:?}"
    );
    assert_eq!(passes[1].0, PassStage::Display);
    assert!(!passes[1].1);
    assert!(
        passes[1].2.windows(4).any(|w| w == param(0.75)),
        "{passes:?}"
    );
    // A still World, but the echo draws on.
    let mut last = revision(&store, viewport);
    for _ in 0..3 {
        store.run_frame_clients(TICK);
        let now = revision(&store, viewport);
        assert!(now > last, "drawn again");
        last = now;
    }
    let mut effects = EffectStore::new();
    store.free_tree(root, &mut effects, &mut Vec::new());
}

/// A pass with an image of its own draws once the image is resident, bound
/// to its texture parameter; the viewport holds the image.
#[test]
fn a_pass_draws_with_its_own_image_once_resident() {
    use viso_render::TextureId;
    use viso_render::asset::{RasterImage, ResourceId};
    use viso_render::scene3d::PassStage;
    inline();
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
        viso::view!("fixtures/graded.vs")(&mut cx).id()
    };
    assert!(viso_view::take_session_faults().is_empty());
    let viewport = store.arena().children(root).next().expect("the viewport");
    let passes = |store: &mut NodeStore| {
        let mut passes = None;
        store.scenes_mut().sync(|s| {
            if let SceneSync::Frame(_, frame) = s {
                passes = Some(
                    frame
                        .passes
                        .iter()
                        .map(|p| (p.stage, p.picture, p.textures))
                        .collect::<Vec<_>>(),
                );
            }
        });
        passes
    };
    let image = ResourceId::of("sprites/quads.png");
    store.run_frame_clients(TICK);
    assert_eq!(passes(&mut store), Some(Vec::new()), "not until resident");
    assert_eq!(
        store.assets().nodes(image),
        [viewport],
        "the viewport holds it"
    );

    let revision = store
        .assets()
        .undecoded()
        .find(|(id, ..)| *id == image)
        .map(|(_, revision, _)| revision)
        .expect("offered");
    let raster = RasterImage::rgba8(16, 16, vec![255; 16 * 16 * 4]);
    store.provide_asset(
        image,
        revision,
        AssetPayload::Raster(std::sync::Arc::new(raster)),
    );
    store.attach_texture(image, revision, TextureId::new(7));
    store.run_frame_clients(TICK);
    let passes = passes(&mut store).expect("drawn again");
    assert_eq!(passes.len(), 1, "{passes:?}");
    let (stage, picture, textures) = passes[0];
    assert_eq!(stage, PassStage::Light);
    let own: Vec<_> = (0..textures.len()).filter(|&i| i != picture).collect();
    assert_eq!(textures[own[0]], Some(TextureId::new(7)), "{textures:?}");
    assert!(own[1..].iter().all(|&i| textures[i].is_none()));
    let mut effects = EffectStore::new();
    store.free_tree(root, &mut effects, &mut Vec::new());
}

#[test]
fn a_viewport_follows_the_entity_a_query_names() {
    inline();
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
        viso::view!("fixtures/followed.vs")(&mut cx).id()
    };
    assert!(viso_view::take_session_faults().is_empty());
    let viewport = store.arena().children(root).next().expect("the viewport");
    for _ in 0..3 {
        store.run_frame_clients(TICK);
    }
    let slot = store.set_scene(viewport).expect("a scene");
    let camera = store.scenes().frame(slot).expect("a frame").camera;
    // It looks at the hero, ten metres along `x`, from eight metres away.
    assert!((camera.target.x - 10.0).abs() < 0.5, "{camera:?}");
    let away = (camera.eye - camera.target).length();
    assert!((away - 8.0).abs() < 0.5, "{camera:?}");
}

/// A glTF body standing still is drawn from rows the renderer keeps, and a
/// level's glTF props as one retained group, once their model is resident.
#[test]
fn still_models_are_drawn_from_rows_and_props_from_a_group() {
    inline();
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
        viso::view!("fixtures/propped.vs")(&mut cx).id()
    };
    assert!(viso_view::take_session_faults().is_empty());
    let crate_glb = viso::ui::resource::ResourceId::of("models/crate.glb");
    store.run_frame_clients(TICK);
    sync(&mut store);
    let (revision, bytes) = store
        .assets()
        .undecoded()
        .find(|(id, ..)| *id == crate_glb)
        .map(|(_, revision, bytes)| (revision, bytes.to_vec()))
        .expect("offered");
    let asset = std::sync::Arc::new(ModelAsset::decode_embedded(&bytes).expect("a glTF model"));
    store.provide_asset(crate_glb, revision, AssetPayload::Model(asset.clone()));
    let mut backend = CpuRaster::new();
    let surface = backend.create_surface(RawWindowHandle::Headless, 64, 64);
    let format = backend.surface_format(surface);
    viso_render::scene3d::link_for(&backend);
    let mut renderer = Renderer::new(&mut backend, format);
    let model = renderer.create_scene_model(&mut backend, &asset);
    assert!(store.attach_model(crate_glb, revision, model).is_ok());
    store.run_frame_clients(TICK);
    let mut drawn = Vec::new();
    store.scenes_mut().sync(|s| {
        if let SceneSync::Frame(_, frame) = s {
            let pushed: usize = frame.batches().map(|(_, _, b)| b.len()).sum();
            let rows: usize = frame.bodies().map(|b| b.len()).sum();
            let groups: Vec<_> = frame.groups().map(|g| g.instance_count()).collect();
            drawn.push((pushed, rows, groups));
        }
    });
    // The ground and the crate's two triangles are rows; the two props,
    // two triangles each, one group.
    assert_eq!(drawn, [(0, 3, vec![4])]);
    store.run_frame_clients(TICK);
    assert_eq!(
        sync(&mut store).0,
        Vec::<usize>::new(),
        "still: no new frame"
    );
    let mut effects = EffectStore::new();
    store.free_tree(root, &mut effects, &mut Vec::new());
}
