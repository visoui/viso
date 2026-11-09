//! A scene's terrain and scatter drawn through the software raster: the
//! smooth hills painted by their layers, rocks and trees standing on them,
//! held to a golden image.

use viso_dsl::frontend::{Origin, compile_file_for};
use viso_dsl::hir::TargetProfile;
use viso_game::InputTape;
use viso_game_view::render_sheet;
use viso_image::snapshot::{Image, compare};
use viso_view::headless::{HeadlessSurface, SessionSheet};

#[test]
fn a_scene_s_terrain_and_scatter_draw_as_their_golden() {
    let compiled = compile_file_for(
        include_str!("fixtures/land.vs"),
        &Origin {
            package: "app".into(),
            module: vec!["land".into()],
            language: None,
            ..Default::default()
        },
        viso_game::natives(),
        TargetProfile::default(),
    );
    assert!(!compiled.has_errors(), "{:#?}", compiled.diagnostics);
    let module = compiled.behavior.bytecode().expect("bytecode");
    let module = module.with_cell_size(viso_behavior::CellSize::new(16.0));
    let sheet = SessionSheet {
        module: module.encode(),
        tape: InputTape::new(7, 60).encode(),
        frames: 40,
        tiles: 1,
        tile: HeadlessSurface {
            width: 320,
            height: 180,
            scale: 1.0,
        },
        output: String::new(),
    };
    let image = render_sheet(&sheet).expect("the sheet draws");
    let path =
        std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/golden/game_terrain.png");
    if std::env::var("BLESS").is_ok() {
        std::fs::write(&path, image.to_png()).unwrap();
        return;
    }
    let golden = Image::from_png(&std::fs::read(&path).expect("the golden exists; BLESS=1"))
        .expect("the golden decodes");
    let comparison = compare(&golden, &image, 0.05);
    assert!(
        comparison.same_size && comparison.differing == 0,
        "the terrain departs from its golden: {comparison:?}"
    );
}
