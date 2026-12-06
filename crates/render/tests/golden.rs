//! Golden test: render each golden scene through the full renderer → headless
//! rasterizer pipeline and compare the pixels against its committed baseline.
//!
//! The baselines are PNG files under `golden/`. Set `BLESS=1` to (re)generate
//! them. Comparison is per-channel with a small tolerance so it survives
//! trivial rounding differences. The device backends'
//! tests render the same scenes (`golden_scenes`) against this reference.

mod golden_scenes;

use golden_scenes::{GoldenScene, H, W, reference};

/// Per-channel tolerance (in 0..=255) for the headless comparison.
const TOL: u8 = 2;

fn check(scene: GoldenScene) {
    let actual = reference(scene);
    viso_image::snapshot::golden::check_bgra8(&scene.golden_path(), W, H, &actual, TOL);
}

#[test]
fn quad_scene_matches_golden() {
    check(GoldenScene::Quad);
}

#[test]
fn image_family_scene_matches_golden() {
    check(GoldenScene::ImageFamily);
}

#[test]
fn path_scene_matches_golden() {
    check(GoldenScene::Path);
}

#[test]
fn lines_scene_matches_golden() {
    check(GoldenScene::Lines);
}

#[test]
fn stroke_scene_matches_golden() {
    check(GoldenScene::Stroke);
}

#[test]
fn analytic_scene_matches_golden() {
    check(GoldenScene::Analytic);
}

#[test]
fn gradient_scene_matches_golden() {
    check(GoldenScene::Gradients);
}

#[test]
fn border_scene_matches_golden() {
    check(GoldenScene::Borders);
}

#[test]
fn smooth_corner_scene_matches_golden() {
    check(GoldenScene::SmoothCorners);
}

#[test]
fn corner_scene_matches_golden() {
    check(GoldenScene::Corners);
}

#[test]
fn projected_scene_matches_golden() {
    check(GoldenScene::Projected);
}
