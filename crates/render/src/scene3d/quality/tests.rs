use super::*;
use crate::scene3d::{AmbientOcclusion, ScreenReflections};

/// Feeds `g` `n` frames of `ms` each; how many times it stepped.
fn feed(g: &mut QualityGovernor, n: usize, ms: f32) -> usize {
    (0..n).filter(|_| g.record(ms)).count()
}

#[test]
fn tiers_set_how_effects_are_made_not_whether() {
    let mut f = SceneFrame::new();
    f.lighting.occlusion = AmbientOcclusion::default();
    f.lighting.screen_reflections = ScreenReflections::ON;
    let mut low = f.clone();
    Quality::Low.apply(&mut low);
    assert_eq!(low.lighting.shadows.resolution, 512);
    assert_eq!(low.lighting.occlusion.quality, AoQuality::Low);
    assert!(!low.lighting.screen_reflections.on());
    assert_eq!(low.render_scale, 0.7);
    let mut high = f.clone();
    Quality::High.apply(&mut high);
    assert_eq!(high.lighting, f.lighting);
    let mut ultra = f.clone();
    Quality::Ultra.apply(&mut ultra);
    assert_eq!(ultra.lighting.shadows.resolution, 2048);
    assert_eq!(ultra.lighting.screen_reflections.steps, 32);
    // A frame without reflections gets none at any tier.
    let mut plain = SceneFrame::new();
    Quality::Ultra.apply(&mut plain);
    assert!(!plain.lighting.screen_reflections.on());
    assert_eq!(Quality::Low.lower(), None);
    assert_eq!(Quality::Ultra.higher(), None);
    assert_eq!(Quality::Medium.higher(), Some(Quality::High));
}

#[test]
fn over_the_budget_it_scales_down_then_lowers_the_tier() {
    let mut g = QualityGovernor::new(16.0, Quality::High);
    assert_eq!(feed(&mut g, WINDOW - 1, 24.0), 0, "a window first");
    assert!(g.record(24.0));
    let first = g.render_scale();
    assert!(first < 1.0 && first > LEAST_SCALE, "{first}");
    // It waits for frames that show the step.
    assert_eq!(feed(&mut g, SETTLE + WINDOW - 1, 24.0), 0);
    // Still over: down to the least scale, then a tier down, as many
    // pixels as before.
    feed(&mut g, 10 * (SETTLE + WINDOW), 24.0);
    assert!(g.quality() < Quality::High, "{:?}", g.quality());
    assert!(g.render_scale() >= Quality::Low.render_scale() * LEAST_SCALE - 1e-6);
}

#[test]
fn well_under_the_budget_it_climbs_back_and_near_it_holds() {
    let mut g = QualityGovernor::new(16.0, Quality::Low);
    feed(&mut g, 20 * (SETTLE + WINDOW), 4.0);
    assert_eq!(g.quality(), Quality::Ultra);
    assert_eq!(g.render_scale(), 1.0);
    // Between 0.7 and 1 of the budget, noisy: no step.
    let mut g = QualityGovernor::new(16.0, Quality::High);
    let steps = (0..2000)
        .filter(|k| g.record(12.0 + (k % 7) as f32 * 0.4))
        .count();
    assert_eq!(steps, 0);
    // Spikes past the budget in a tenth of the frames or fewer do not
    // move it.
    let steps = (0..2000)
        .filter(|k| g.record(if k % 12 == 0 { 40.0 } else { 12.0 }))
        .count();
    assert_eq!(steps, 0);
    assert_eq!(g.quality(), Quality::High);
}

#[test]
fn the_governor_sets_the_frame() {
    let mut g = QualityGovernor::new(16.0, Quality::Medium);
    let mut f = SceneFrame::new();
    g.apply(&mut f);
    assert_eq!(f.render_scale, 0.85);
    assert_eq!(f.lod_pixels, 2.0);
    feed(&mut g, WINDOW, 30.0);
    g.apply(&mut f);
    assert!(f.render_scale < 0.85);
}
