use super::*;

/// Looking down `-z` from the origin, a unit at a distance of one fifty
/// pixels across the target's 100 and down its 50.
fn frame() -> FrameUniforms {
    FrameUniforms {
        view_proj: [
            1.0, 0.0, 0.0, 0.0, //
            0.0, 2.0, 0.0, 0.0, //
            0.0, 0.0, 0.0, -1.0, //
            0.0, 0.0, 0.1, 0.0,
        ],
        occlusion: [0.0, 1.0 / 100.0, 1.0 / 50.0, 0.0],
        ..FrameUniforms::default()
    }
}

fn cloud() -> SplatUniforms {
    SplatUniforms {
        rows: [
            [1.0, 0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
        ],
        tint: [1.0; 4],
    }
}

const STILL: [f32; 4] = [0.0, 0.0, 0.0, 1.0];

fn splat(position: [f32; 3], scale: [f32; 3], rotation: [f32; 4]) -> SceneInstance {
    splat_instance(position, scale, rotation, [1.0, 0.5, 0.25, 1.0])
}

/// Where `clip` lands in pixels from the target's middle, up.
fn px(clip: [f32; 4]) -> [f32; 2] {
    [clip[0] / clip[3] * 50.0, clip[1] / clip[3] * 25.0]
}

#[test]
fn a_splats_covariance_is_its_turned_scales_squared() {
    let q = core::f32::consts::FRAC_1_SQRT_2;
    // Long along `x`, turned a quarter about `z`: long along `y`.
    let s = splat([1.0, 2.0, 3.0], [4.0, 0.5, 0.25], [0.0, 0.0, q, q]);
    let [r0, r1, r2] = s.rows;
    assert_eq!([r0[0], r0[1], r0[2]], [1.0, 2.0, 3.0]);
    let close = |a: f32, b: f32| (a - b).abs() < 1e-5;
    assert!(
        close(r1[0], 0.25) && close(r1[3], 16.0) && close(r2[1], 0.0625),
        "{s:?}"
    );
    assert!(
        close(r1[1], 0.0) && close(r1[2], 0.0) && close(r2[0], 0.0),
        "{s:?}"
    );
}

#[test]
fn a_round_splat_spans_its_deviations_in_pixels() {
    // One unit across at ten units away: five pixels a deviation, widened
    // a little; the quad three of them out.
    let v = splat_vertex(
        &frame(),
        &cloud(),
        &splat([0.0, 0.0, -10.0], [1.0; 3], STILL),
        [1.0, 1.0],
    )
    .unwrap();
    let reach = (25.0f32 + SPLAT_DILATION).sqrt() * SPLAT_REACH;
    let p = px(v.clip);
    assert!(
        (p[0] - reach).abs() < 1e-3 && (p[1] - reach).abs() < 1e-3,
        "{p:?} {reach}"
    );
    assert!((v.local[0] - SPLAT_REACH).abs() < 1e-5, "{:?}", v.local);
    assert_eq!(v.color, [1.0, 0.5, 0.25, 1.0]);
}

#[test]
fn a_flat_splat_turned_shows_its_long_axis_where_it_turned() {
    let q = core::f32::consts::FRAC_1_SQRT_2;
    let s = splat([0.0, 0.0, -10.0], [4.0, 0.5, 0.5], [0.0, 0.0, q, q]);
    let a = splat_vertex(&frame(), &cloud(), &s, [1.0, 0.0]).unwrap();
    let b = splat_vertex(&frame(), &cloud(), &s, [0.0, 1.0]).unwrap();
    let (pa, pb) = (px(a.clip), px(b.clip));
    assert!(pa[0].abs() < 1e-3 && pa[1].abs() > 50.0, "{pa:?}");
    assert!(pb[1].abs() < 1e-3 && pb[0].abs() < 10.0, "{pb:?}");
}

#[test]
fn a_cloud_carries_its_splats_into_the_world() {
    // Moved ten units away and stretched twice along `x`: the round splat
    // at its origin spans twice the pixels across as down.
    let mut s = cloud();
    s.rows = [
        [2.0, 0.0, 0.0, 0.0],
        [0.0, 1.0, 0.0, 0.0],
        [0.0, 0.0, 1.0, -10.0],
    ];
    let v = splat_vertex(&frame(), &s, &splat([0.0; 3], [1.0; 3], STILL), [1.0, 1.0]).unwrap();
    let p = px(v.clip);
    let across = (100.0f32 + SPLAT_DILATION).sqrt() * SPLAT_REACH;
    let down = (25.0f32 + SPLAT_DILATION).sqrt() * SPLAT_REACH;
    assert!(
        (p[0] - across).abs() < 1e-3 && (p[1] - down).abs() < 1e-3,
        "{p:?}"
    );
}

#[test]
fn faint_and_hidden_splats_show_nowhere() {
    let faint = splat_instance([0.0, 0.0, -10.0], [1.0; 3], STILL, [1.0, 1.0, 1.0, 0.001]);
    let behind = splat([0.0, 0.0, 5.0], [1.0; 3], STILL);
    let aside = splat([500.0, 0.0, -10.0], [1.0; 3], STILL);
    for s in [faint, behind, aside] {
        assert!(splat_vertex(&frame(), &cloud(), &s, [1.0, 1.0]).is_none());
    }
    // Faded by the cloud's tint.
    let mut dim = cloud();
    dim.tint[3] = 0.001;
    let s = splat([0.0, 0.0, -10.0], [1.0; 3], STILL);
    assert!(splat_vertex(&frame(), &dim, &s, [1.0, 1.0]).is_none());
}

#[test]
fn a_faint_splat_reaches_only_as_far_as_it_shows() {
    let dim = splat_instance([0.0, 0.0, -10.0], [1.0; 3], STILL, [1.0, 1.0, 1.0, 0.05]);
    let v = splat_vertex(&frame(), &cloud(), &dim, [1.0, 0.0]).unwrap();
    let reach = v.local[0];
    assert!(reach < SPLAT_REACH, "{reach}");
    // At its quad's edge, its alpha the least drawn.
    let edge = 0.05 * (-0.5 * reach * reach).exp();
    assert!((edge - SPLAT_LEAST_ALPHA).abs() < 1e-6, "{edge}");
}

#[test]
fn a_fragment_falls_off_as_its_gaussian() {
    let f = FrameUniforms::default();
    let at = |uv| {
        shade_splat(
            &f,
            &MeshFragment {
                uv,
                tangent: [1.0, 0.5, 0.25, 0.8],
                ..MeshFragment::default()
            },
        )
    };
    assert_eq!(at([0.0, 0.0]).unwrap(), [0.8, 0.4, 0.2, 0.8]);
    let one = at([1.0, 0.0]).unwrap()[3];
    assert!((one - 0.8 * (-0.5f32).exp()).abs() < 1e-6);
    assert_eq!(at([0.0, 1.0]).unwrap()[3], one);
    assert!(at([3.5, 0.0]).is_none());
}
