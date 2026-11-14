//! Baking a scene into a level: its items split by cell, each cell's
//! entities as runtime rows with cell-local ids, its statics boxed and
//! batched by mesh, every cell kept by the hash of what it was baked from.

use std::collections::BTreeMap;
use std::rc::Rc;

use viso_behavior::{Budget, CellSize, Module, Vm};
use viso_dsl::frontend::{Origin, compile_file_for};
use viso_dsl::hir::TargetProfile;
use viso_game::level::{self, StaticMesh};
use viso_game::{Baked, Keyed, Level, NoCache, Scene, SceneKey, Scheduler, Transform};

const SOURCE: &str = r#"
import viso::game::{Startup, GameStart, Bundle};
import viso::game::kit::Prefab;
import viso::game::scene::{Scene, SceneKey};
import viso::math::Vec3F32;

const YARD: Scene = Scene::new()
    .static_box(Vec3F32::new(0.0f32, -0.5f32, 0.0f32), Vec3F32::new(30.0f32, 1.0f32, 30.0f32))
    .static_mesh(Prefab::wall, Vec3F32::new(10.0f32, 1.5f32, 0.0f32))
    .static_mesh(Prefab::tree, Vec3F32::new(12.0f32, 2.0f32, 3.0f32))
    .static_mesh(Prefab::wall, Vec3F32::new(20.0f32, 1.5f32, 0.0f32));

const TOWN: Scene = Scene::new()
    .include(YARD)
    .prefab(Prefab::villager, Vec3F32::new(4.0f32, 0.85f32, 2.0f32))
    .prefab(Prefab::villager, Vec3F32::new(VILLAGER_X, 0.85f32, 2.0f32))
    .entity(Bundle::player().at(Vec3F32::new(1.0f32, 0.9f32, 1.0f32)), SceneKey::new("hero"));

const VILLAGER_X: F32 = 40.0f32;

system Setup implements Startup {
    state spawned = 0;
    action startup(cx: GameStart) {
        spawned = cx.spawn_scene(TOWN);
    }
}
"#;

fn module_of(source: &str, cell: Option<f32>) -> Rc<Module> {
    use viso_dsl::assets::{AssetCatalog, AssetFormat};
    let origin = Origin {
        package: "app".to_owned(),
        module: vec!["main".to_owned()],
        language: None,
        ..Default::default()
    };
    let catalog = AssetCatalog::of(
        "/nonexistent/assets".into(),
        [("models/rock.glb".to_owned(), AssetFormat::Gltf)],
    );
    let profile = TargetProfile {
        assets: Some(Rc::new(catalog)),
        ..TargetProfile::default()
    };
    let compiled = compile_file_for(source, &origin, viso_game::natives(), profile);
    let errors: Vec<_> = compiled.errors().collect();
    assert!(errors.is_empty(), "{errors:#?}");
    let module = compiled.behavior.bytecode().expect("verified bytecode");
    let module = module.with_tick_rate(60).expect("a tick rate");
    Rc::new(module.with_cell_size(cell.and_then(CellSize::new)))
}

fn vm(module: &Rc<Module>) -> Vm {
    let mut vm = Vm::new(module.clone(), Budget::default());
    vm.link(&viso_game::natives(), &[]).expect("link");
    vm
}

fn scene(module: &Rc<Module>, name: &str) -> Scene {
    level::scenes(&mut vm(module))
        .into_iter()
        .find(|(n, _)| n == name)
        .map(|(_, s)| s)
        .expect("the scene")
}

fn baked(source: &str, cache: &mut BTreeMap<u64, Vec<u8>>) -> Baked {
    let module = module_of(source, Some(16.0));
    level::bake(&module, &scene(&module, "TOWN"), cache).expect("a bake")
}

fn cell(level: &Level, at: (i32, i32)) -> &viso_game::LevelCell {
    level
        .cells
        .iter()
        .find(|c| c.cell == Some(at))
        .expect("the cell")
}

#[test]
fn the_package_scenes_are_its_scene_constants() {
    let module = module_of(SOURCE, Some(16.0));
    let names: Vec<String> = level::scenes(&mut vm(&module))
        .into_iter()
        .map(|(n, _)| n)
        .collect();
    assert_eq!(names, ["YARD", "TOWN"]);
}

#[test]
fn a_scene_bakes_into_its_cells_entities_as_rows_and_statics_as_batches() {
    let level = baked(SOURCE, &mut BTreeMap::new()).level;
    let cells: Vec<_> = level.cells.iter().map(|c| c.cell).collect();
    assert_eq!(cells, [Some((0, 0)), Some((1, 0)), Some((2, 0))]);

    let home = cell(&level, (0, 0));
    assert_eq!(home.image.entities, 2, "a villager and the hero");
    // The ground, a wall and a tree: cubes in one batch, the tree in another.
    assert_eq!(home.statics.boxes.len(), 3);
    let meshes: Vec<_> = home
        .statics
        .batches
        .iter()
        .map(|b| (b.mesh, b.boxes.clone()))
        .collect();
    assert_eq!(
        meshes,
        [
            (StaticMesh::Kit(viso_game::kit::Model::Cube), vec![0, 1]),
            (StaticMesh::Kit(viso_game::kit::Model::Tree), vec![2]),
        ]
    );
    assert_eq!(home.hlod.len(), 2, "a proxy box a batch");
    assert_eq!(home.bounds.min[0], -15.0, "the ground's edge");
    assert_eq!(
        home.nav,
        home.statics.bake_nav(),
        "its nav tiles, baked from its statics"
    );
    assert!(!home.nav.is_empty());

    let east = cell(&level, (1, 0));
    assert_eq!((east.image.entities, east.statics.boxes.len()), (0, 1));
    let far = cell(&level, (2, 0));
    assert_eq!((far.image.entities, far.statics.boxes.len()), (1, 0));

    // Each image holds its cell's rows alone, ids from 0.
    let (index, hero) = level.key(SceneKey::new("hero")).expect("the hero");
    assert_eq!(level.cells[index].cell, Some((0, 0)));
    assert_eq!(hero.index(), 1, "after the villager");
    let module = module_of(SOURCE, Some(16.0));
    let game = Scheduler::new(vm(&module)).expect("a game");
    let (rows, _) = game
        .world()
        .store()
        .restore(&home.image.bytes)
        .expect("the image restores");
    assert_eq!(rows.len(), 2);
    assert_eq!(
        rows.get::<Keyed>(hero).map(|k| k.key),
        Some(SceneKey::new("hero").0)
    );
    assert_eq!(
        rows.get::<Transform>(hero).map(|t| t.at.to_array()),
        Some([1.0, 0.9, 1.0])
    );
    // The statics are no rows.
    assert!(rows.region_of(hero).is_some());
}

#[test]
fn a_level_encodes_and_decodes_as_it_was() {
    let level = baked(SOURCE, &mut BTreeMap::new()).level;
    let decoded = Level::decode(&level.encode()).expect("a level");
    assert_eq!(decoded, level);
    assert_eq!(decoded.hash(), level.hash());
    let mut bytes = level.encode();
    let mid = bytes.len() / 2;
    bytes[mid] ^= 1;
    assert!(Level::decode(&bytes).is_err(), "a cell's hash checks it");
}

#[test]
fn a_bake_reuses_the_cells_whose_items_did_not_change() {
    let mut cache = BTreeMap::new();
    let first = baked(SOURCE, &mut cache);
    assert_eq!((first.baked, first.reused), (3, 0));
    let again = baked(SOURCE, &mut cache);
    assert_eq!((again.baked, again.reused), (0, 3));
    assert_eq!(again.level, first.level);

    // The far villager moves within its cell: that cell bakes again.
    let moved = SOURCE.replace("VILLAGER_X: F32 = 40.0f32", "VILLAGER_X: F32 = 41.0f32");
    let changed = baked(&moved, &mut cache);
    assert_eq!((changed.baked, changed.reused), (1, 2));
    assert_ne!(changed.level.hash(), first.level.hash());
    assert_eq!(cell(&changed.level, (0, 0)), cell(&first.level, (0, 0)));
    assert_ne!(
        cell(&changed.level, (2, 0)).hash,
        cell(&first.level, (2, 0)).hash
    );

    // The same bake from nothing gives the same level.
    let fresh = level::bake(
        &module_of(&moved, Some(16.0)),
        &scene(&module_of(&moved, Some(16.0)), "TOWN"),
        &mut NoCache,
    )
    .expect("a bake");
    assert_eq!(fresh.level.hash(), changed.level.hash());
}

#[test]
fn a_world_without_cells_bakes_into_one() {
    let module = module_of(SOURCE, None);
    let level = level::bake(&module, &scene(&module, "TOWN"), &mut NoCache)
        .expect("a bake")
        .level;
    assert_eq!(level.cell_size, None);
    assert_eq!(level.cells.len(), 1);
    assert_eq!(level.cells[0].image.entities, 3);
    assert_eq!(level.cells[0].statics.boxes.len(), 4);
}

#[test]
fn a_static_model_bakes_into_a_batch_of_its_asset() {
    let source = r#"
import viso::game::{Startup, GameStart};
import viso::game::scene::{Scene, SceneKey};
import viso::math::Vec3F32;

system Setup implements Startup {
    action startup(cx: GameStart) {
        cx.spawn_scene(CLIFF);
    }
}

const CLIFF: Scene = Scene::new()
    .static_model(asset("models/rock.glb"), Vec3F32::new(2.0f32, 1.0f32, 2.0f32), Vec3F32::new(4.0f32, 2.0f32, 4.0f32))
    .static_model(asset("models/rock.glb"), Vec3F32::new(6.0f32, 1.0f32, 2.0f32), Vec3F32::new(2.0f32, 2.0f32, 2.0f32))
    .static_box(Vec3F32::new(0.0f32, -0.5f32, 0.0f32), Vec3F32::new(10.0f32, 1.0f32, 10.0f32));
"#;
    let module = module_of(source, Some(16.0));
    let level = level::bake(&module, &scene(&module, "CLIFF"), &mut NoCache)
        .expect("a bake")
        .level;
    let rock = viso_dsl::assets::ResourceId::of("models/rock.glb").0;
    let batches: Vec<_> = level.cells[0]
        .statics
        .batches
        .iter()
        .map(|b| (b.mesh, b.boxes.clone()))
        .collect();
    assert_eq!(
        batches,
        [
            (StaticMesh::Kit(viso_game::kit::Model::Cube), vec![2]),
            (
                StaticMesh::Asset(viso_behavior::native::ModelRef(rock)),
                vec![0, 1]
            ),
        ]
    );
    assert_eq!(
        level.cells[0].statics.boxes[0],
        viso_game::StaticBox {
            one_way: false,
            decor: false,
            at: [2.0, 1.0, 2.0],
            half: [2.0, 1.0, 2.0]
        }
    );
}

const MOODS: &str = r#"
import viso::game::{Startup, GameStart, Bundle};
import viso::game::scene::{Scene, SceneKey};
import viso::math::Vec3F32;

enum Mood { calm; angry }

@derive(Component)
record Temper { mood: Mood }

const TOWN: Scene = Scene::new()
    .static_box(Vec3F32::new(0.0f32, -0.5f32, 0.0f32), Vec3F32::new(30.0f32, 1.0f32, 30.0f32))
    .entity(Bundle::character(Vec3F32::new(1.0f32, 1.0f32, 1.0f32)).at(Vec3F32::new(4.0f32, 1.0f32, 4.0f32)).with(Temper { mood: Mood::angry }), SceneKey::new("grump"));

system Setup implements Startup {
    action startup(cx: GameStart) {}
}
"#;

/// What an enum field's stored index means is part of the layouts: with
/// its variants reordered every cell bakes again, and a world of the new
/// order does not stream a level of the old.
#[test]
fn reordered_enum_variants_change_the_layouts_a_level_is_baked_in() {
    let mut cache = BTreeMap::new();
    let first = baked(MOODS, &mut cache);
    let swapped = MOODS.replace("enum Mood { calm; angry }", "enum Mood { angry; calm }");
    let again = baked(&swapped, &mut cache);
    assert_ne!(again.level.layouts, first.level.layouts);
    assert_eq!(again.reused, 0, "every cell bakes again");

    let module = module_of(&swapped, Some(16.0));
    let game = Scheduler::new(vm(&module)).expect("a game");
    let config = viso_game::StreamConfig::for_cells(16.0);
    let streamed = game.world().stream_level(
        std::sync::Arc::new(first.level),
        config.clone(),
        viso_math::Vec3::ZERO,
    );
    assert!(
        matches!(streamed, Err(viso_game::StreamError::Layouts)),
        "{streamed:?}"
    );
    let same = game.world().stream_level(
        std::sync::Arc::new(again.level),
        config,
        viso_math::Vec3::ZERO,
    );
    assert!(same.is_ok(), "{same:?}");
}

const STREWN: &str = r#"
import viso::game::{Startup, GameStart};
import viso::game::kit::Prefab;
import viso::game::scene::Scene;
import viso::math::Vec3F32;

const TOWN: Scene = Scene::new()
    .static_box(Vec3F32::new(0.0f32, -0.5f32, 0.0f32), Vec3F32::new(8.0f32, 1.0f32, 8.0f32))
    .scatter(Prefab::rock, Vec3F32::new(16.0f32, 0.0f32, 8.0f32),
        Vec3F32::new(30.0f32, 0.0f32, 14.0f32), 200, SEED, 60.0f32);

const SEED: I64 = 7;

system Setup implements Startup {
    state spawned = 0;
    action startup(cx: GameStart) {
        spawned = cx.spawn_scene(TOWN);
    }
}
"#;

/// A scatter bakes into the cells its copies stand in, the same copies a
/// start strews, from its seed alone: drawn only, no box among the cell's.
#[test]
fn a_scatter_bakes_into_the_cells_its_copies_stand_in_as_a_start_strews_them() {
    let level = baked(STREWN, &mut BTreeMap::new()).level;
    let mut total = 0;
    for c in &level.cells {
        let (x, _) = c.cell.expect("a cell");
        for batch in &c.statics.scatter {
            assert_eq!(batch.model, viso_game::kit::Model::Rock);
            assert_eq!(batch.reach, 60.0);
            for i in &batch.items {
                assert_eq!((i.at[0] / 16.0).floor() as i32, x, "{i:?}");
                assert!((1.0..31.0).contains(&i.at[0]) && (1.0..15.0).contains(&i.at[2]));
                assert!((0.8..=1.2).contains(&i.scale), "{i:?}");
                assert_eq!(i.at[1], batch.half[1] * i.scale, "it stands on the plane");
            }
            total += batch.items.len();
        }
        assert!(c.bounds.max[0] >= c.statics.bounds().max[0]);
    }
    assert_eq!(total, 200);
    let east = cell(&level, (1, 0));
    assert!(east.statics.boxes.is_empty() && !east.statics.scatter.is_empty());
    assert_eq!(
        cell(&level, (0, 0)).statics.boxes.len(),
        1,
        "the ground alone"
    );

    assert_eq!(
        baked(STREWN, &mut BTreeMap::new()).level.hash(),
        level.hash()
    );
    let reseeded = STREWN.replace("SEED: I64 = 7", "SEED: I64 = 8");
    assert_ne!(
        baked(&reseeded, &mut BTreeMap::new()).level.hash(),
        level.hash()
    );
    assert_eq!(Level::decode(&level.encode()).expect("a level"), level);

    let module = module_of(STREWN, Some(16.0));
    let game = Scheduler::new(vm(&module)).expect("a game");
    let strewn: Vec<_> = game
        .world()
        .static_cells()
        .into_iter()
        .map(|(cell, _, data)| (cell, data.expect("the data").scatter.clone()))
        .collect();
    let bake: Vec<_> = level
        .cells
        .iter()
        .map(|c| (c.cell, c.statics.scatter.clone()))
        .collect();
    assert_eq!(strewn, bake);
}

const HILLS: &str = r#"
import viso::game::{Startup, GameStart, Bundle};
import viso::game::kit::Terrain;
import viso::game::scene::{Scene, SceneKey};
import viso::math::Vec3F32;

const TOWN: Scene = Scene::new()
    .terrain(Terrain::hills(64.0, 8.0).seed(3))
    .entity(Bundle::player().at(Vec3F32::new(20.0f32, 30.0f32, 18.0f32)), SceneKey::new("hero"));

system Setup implements Startup {
    state spawned = 0;
    action startup(cx: GameStart) {
        spawned = cx.spawn_scene(TOWN);
    }
}
"#;

/// A terrain bakes into a height tile in each cell it covers, sharing its
/// edge samples with its neighbours and its surface with the Kit terrain's
/// smooth one; a start places the same tiles.
/// A sample's baked occlusion is the sky it sees: all of it on flat
/// ground, less down a valley than up on its ridge, and less beside a box
/// standing on it than away from it.
#[test]
fn a_terrain_bakes_the_sky_each_sample_sees() {
    let side = 33u32;
    let tile = |h: &dyn Fn(u32, u32) -> f32| {
        let heights: Vec<f32> = (0..side * side).map(|k| h(k % side, k / side)).collect();
        level::HeightTile::of_field(&heights, side, 1.0, [0.0, 0.0], 0..side, 0..side, 8.0)
    };
    let flat = tile(&|_, _| 0.0);
    assert!(flat.occlusion.iter().all(|&o| o == 255));
    // A valley along `z` at `x` = 16, its walls rising a metre a metre.
    let valley = tile(&|i, _| (i as f32 - 16.0).abs());
    let (floor, ridge) = (valley.occlusion(16, 16), valley.occlusion(0, 16));
    assert!(floor < 0.8 && ridge > 0.95, "floor {floor}, ridge {ridge}");
    // A wall half way up a slope sees the sky past the valley it faces.
    assert!(valley.occlusion(8, 16) > floor);

    let post = level::Bounds {
        min: [15.5, 0.0, 15.5],
        max: [16.5, 3.0, 16.5],
    };
    let shaded = flat.occlusion_by(&[post]);
    let at = |i: u32, j: u32| shaded[(j * side + i) as usize];
    assert!(at(17, 16) < 200, "beside it: {}", at(17, 16));
    assert!(at(17, 16) < at(18, 16) && at(18, 16) < 255);
    assert_eq!(at(25, 16), 255);
    // Off the ground, it shades nothing.
    let lamp = level::Bounds {
        min: [15.5, 6.0, 15.5],
        max: [16.5, 7.0, 16.5],
    };
    assert!(flat.occlusion_by(&[lamp]).iter().all(|&o| o == 255));
}

#[test]
fn a_fixed_sun_bakes_where_the_field_and_what_stands_on_it_shade_the_ground() {
    let side = 49u32;
    // A wall six metres high along `z` at `x` = 16, the sun low in the west.
    let heights: Vec<f32> = (0..side * side)
        .map(|k| if k % side == 16 { 6.0 } else { 0.0 })
        .collect();
    let toward = [-0.894, 0.447, 0.0];
    let lit = |heights: &[f32]| {
        level::HeightTile::of_field_lit(
            heights,
            side,
            1.0,
            [0.0, 0.0],
            0..side,
            0..side,
            8.0,
            Some(toward),
        )
    };
    let wall = lit(&heights);
    let map = wall.sun.as_ref().expect("a sun map");
    let [w, h] = wall.sun_size();
    assert_eq!([w, h], [97, 97]);
    assert_eq!(map.texels.len(), (w * h) as usize);
    // At `x` metres, two texels a metre.
    let at =
        |texels: &[u8], x: f32, z: f32| texels[((z * 2.0) as u32 * w + (x * 2.0) as u32) as usize];
    assert_eq!(at(&map.texels, 8.0, 24.0), 255, "the sun side");
    assert_eq!(at(&map.texels, 20.0, 24.0), 0, "under the wall's shadow");
    assert_eq!(
        at(&map.texels, 30.0, 24.0),
        255,
        "past its length, twelve metres"
    );

    let flat = lit(&vec![0.0; (side * side) as usize]);
    assert!(flat.sun.as_ref().unwrap().texels.iter().all(|&t| t == 255));
    let post = level::Bounds {
        min: [23.5, 0.0, 23.5],
        max: [24.5, 3.0, 24.5],
    };
    let shaded = flat.sun_by(&[post]).expect("a sun map");
    assert_eq!(at(&shaded, 26.0, 24.0), 0, "behind the post");
    assert_eq!(at(&shaded, 21.0, 24.0), 255, "before it");
    assert_eq!(at(&shaded, 26.0, 30.0), 255, "beside its shadow");
    // A tile without a fixed sun bakes none.
    let plain = level::HeightTile::of_field(&heights, side, 1.0, [0.0, 0.0], 0..side, 0..side, 8.0);
    assert!(plain.sun.is_none() && plain.sun_by(&[post]).is_none());
}

#[test]
fn a_terrain_bakes_into_tiles_of_its_smooth_surface_by_cell() {
    let level = baked(HILLS, &mut BTreeMap::new()).level;
    let terrain = viso_game::kit::Terrain::hills(64.0, 8.0).seed(3);
    let tiles: Vec<_> = level
        .cells
        .iter()
        .flat_map(|c| c.statics.terrain.iter().map(move |t| (c.cell, t)))
        .collect();
    // 64 m in cells of 16: four a side.
    assert_eq!(tiles.len(), 16);
    let mut high = 0.0f32;
    for (cell, t) in &tiles {
        let (x, z) = cell.expect("a cell");
        assert!(t.origin[0] <= x as f32 * 16.0 && t.end()[0] >= (x + 1) as f32 * 16.0);
        assert!(t.origin[1] <= z as f32 * 16.0 && t.end()[1] >= (z + 1) as f32 * 16.0);
        for (k, w) in t.splat.iter().enumerate() {
            assert_eq!(w.iter().map(|&w| u32::from(w)).sum::<u32>(), 255, "{k}");
        }
        for (px, pz) in [(0.3, 0.7), (0.5, 0.5), (0.9, 0.1)] {
            let (wx, wz) = ((x as f32 + px) * 16.0, (z as f32 + pz) * 16.0);
            let h = t.height_at(wx, wz).expect("on the tile");
            assert!((h - terrain.smooth_at(wx, wz).unwrap()).abs() < 1e-4);
            high = high.max(h);
        }
    }
    assert!(high > 1.0, "hills: {high}");
    // Neighbours share their edge.
    let tile = |c: (i32, i32)| tiles.iter().find(|(k, _)| *k == Some(c)).unwrap().1;
    let (a, b) = (tile((0, 0)), tile((1, 0)));
    for z in [1.0, 7.5, 15.0] {
        assert_eq!(a.height_at(16.0, z), b.height_at(16.0, z));
        assert_eq!(a.height_at(b.origin[0], z), b.height_at(b.origin[0], z));
    }
    assert_eq!(Level::decode(&level.encode()).expect("a level"), level);

    let module = module_of(HILLS, Some(16.0));
    let game = Scheduler::new(vm(&module)).expect("a game");
    let placed: Vec<_> = game
        .world()
        .static_cells()
        .into_iter()
        .map(|(cell, _, data)| (cell, data.expect("the data").terrain.clone()))
        .collect();
    let bake: Vec<_> = level
        .cells
        .iter()
        .filter(|c| !c.statics.terrain.is_empty())
        .map(|c| (c.cell, c.statics.terrain.clone()))
        .collect();
    assert_eq!(placed, bake);
}

/// A character falls onto the terrain and stands on its surface, and a ray
/// down meets the surface there.
#[test]
fn a_character_stands_on_the_terrain_a_ray_meets() {
    let module = module_of(HILLS, Some(16.0));
    let mut game = Scheduler::new(vm(&module)).expect("a game");
    game.step(240);
    let terrain = viso_game::kit::Terrain::hills(64.0, 8.0).seed(3);
    let world = game.world();
    let hero = world.entities()[0];
    let at = world.position(hero).expect("the hero").to_array();
    let ground = terrain.smooth_at(at[0], at[2]).unwrap();
    // On the highest of the surface under its footprint.
    assert!(at[1] - 0.9 >= ground - 1e-3, "{at:?} over {ground}");
    assert!(at[1] - 0.9 < ground + 0.5, "{at:?} over {ground}");
    let shape = viso_game::QueryShape::Ray {
        from: [10.0, 40.0, -12.0],
        dir: [0.0, -1.0, 0.0],
        max: 80.0,
    };
    let hit = world
        .physics_query(shape)
        .expect("a query")
        .pop()
        .expect("a hit");
    let below = terrain.smooth_at(10.0, -12.0).unwrap();
    assert!((hit.point[1] - below).abs() < 0.01, "{hit:?} {below}");
    assert!(hit.entity.is_none() && hit.normal[1] > 0.5, "{hit:?}");
}

/// A streamed level loads the cells that hold only terrain or scatter, as
/// it loads those with boxes.
#[test]
fn a_streamed_level_loads_the_cells_of_terrain_alone() {
    let level = std::sync::Arc::new(baked(HILLS, &mut BTreeMap::new()).level);
    let idle = "
import viso::game::{FixedUpdate, FixedFrame};
system Idle implements FixedUpdate {
    action fixed_update(frame: FixedFrame) {}
}
";
    let module = module_of(idle, Some(16.0));
    let game = Scheduler::new(vm(&module)).expect("a game");
    game.world()
        .stream_level(
            level,
            viso_game::StreamConfig::for_cells(16.0),
            viso_math::Vec3::new(0.0, 0.0, 0.0),
        )
        .expect("the level streams");
    let cells = game.world().static_cells();
    assert!(!cells.is_empty());
    assert!(
        cells
            .iter()
            .all(|(_, _, d)| d.as_ref().is_some_and(|d| !d.terrain.is_empty()))
    );
}

viso_game::component! {
    "test::Lap",
    /// A plugin's own component.
    pub struct Lap { pub n: u32 }
}

/// A system over the plugin's component: its query names the component as
/// the plugin is added.
fn count_laps(laps: viso_game::schedule::Query<&Lap>) {
    let _ = laps.count();
}

/// A plugin registering a component of its own.
struct Laps;

impl viso_game::Plugin for Laps {
    fn name(&self) -> &str {
        "laps"
    }

    fn build(&self, game: &mut viso_game::PluginBuild<'_>) {
        game.component::<Lap>()
            .add_systems(viso_game::schedule::FixedUpdate, count_laps);
    }

    fn fork(&self) -> Box<dyn viso_game::Plugin> {
        Box::new(Laps)
    }
}

/// A level is baked without knowing the plugins a game adds, so a plugin's
/// components come after the module's records and stay out of the layouts
/// the level is checked against: a game with one streams it, its entities'
/// rows read as baked.
#[test]
fn a_game_with_a_plugin_streams_a_level_baked_without_it() {
    let module = module_of(SOURCE, Some(16.0));
    let level = std::sync::Arc::new(baked(SOURCE, &mut BTreeMap::new()).level);
    let plain = Scheduler::new(vm(&module)).expect("a game");
    let game = Scheduler::with_plugins(vm(&module), viso_game::DEFAULT_SEED, [Box::new(Laps) as _])
        .expect("a game with the plugin");
    assert!(game.world().store().component::<Lap>().is_some());
    assert_eq!(game.world().layouts_hash(), plain.world().layouts_hash());
    game.world()
        .stream_level(
            level,
            viso_game::StreamConfig::for_cells(16.0),
            viso_math::Vec3::new(0.0, 0.0, 0.0),
        )
        .expect("the level streams");
    assert!(!game.world().static_cells().is_empty());
    // A reload of the same records keeps the layouts the level reads.
    let mut game = game;
    game.reload(vm(&module)).expect("a reload");
    assert_eq!(game.world().layouts_hash(), plain.world().layouts_hash());
}
