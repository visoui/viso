use super::*;

fn ball_field(cell: f32) -> DistanceField {
    let n = (3.0 / cell) as u32 + 1;
    DistanceField::from_fn([n; 3], cell, [-1.5; 3], |p| sphere(p, [0.0; 3], 1.0)).unwrap()
}

#[test]
fn a_field_samples_its_distance_between_its_points_and_beyond_them() {
    let f = ball_field(0.1);
    for p in [
        [0.3, 0.2, -0.1],
        [0.9, 0.0, 0.0],
        [0.0, -1.2, 0.4],
        [0.55, 0.55, 0.55],
    ] {
        let want = sphere(p, [0.0; 3], 1.0);
        assert!(
            (f.distance(p) - want).abs() < 0.01,
            "{p:?}: {} {want}",
            f.distance(p)
        );
    }
    // Outside its grid: the edge's distance and the way there.
    let d = f.distance([3.5, 0.0, 0.0]);
    assert!((d - 2.5).abs() < 0.01, "{d}");
    // The way out is away from the centre.
    let n = f.normal([0.6, 0.0, 0.8]);
    assert!(dot(n, [0.6, 0.0, 0.8]) > 0.999, "{n:?}");
    assert_eq!(f.contact([0.0, 1.2, 0.0]), None);
    let (depth, out) = f.contact([0.0, 0.7, 0.0]).unwrap();
    assert!((depth - 0.3).abs() < 0.01 && out[1] > 0.999);
}

#[test]
fn a_fields_surface_is_closed_wound_outward_and_on_it() {
    let f = ball_field(0.1);
    let (v, t) = f.surface();
    assert!(!t.is_empty());
    // On the sphere within a fraction of a cell.
    for p in &v {
        assert!((length(*p) - 1.0).abs() < 0.02, "{p:?}");
    }
    // Its volume the sphere's, wound so it is positive.
    let vol = volume(&v, &t);
    let want = 4.0 / 3.0 * core::f32::consts::PI;
    assert!((vol - want).abs() / want < 0.03, "{vol} {want}");
    // Closed: each edge shared by two triangles, once each way.
    let mut edges: Vec<(u32, u32)> = t
        .iter()
        .flat_map(|t| [(t[0], t[1]), (t[1], t[2]), (t[2], t[0])])
        .collect();
    edges.sort_unstable();
    for &(a, b) in &edges {
        assert!(edges.binary_search(&(b, a)).is_ok(), "open at {a} {b}");
    }
    // A box keeps its edges and corners sharp, off the grid as they are:
    // its volume within 1% and a corner within half a cell (a cell's
    // samples see only the nearest face, so the crossings a corner's cell
    // finds are off by as much).
    let half = [0.53, 0.31, 0.44];
    let b = DistanceField::from_fn([21; 3], 0.1, [-1.0; 3], |p| cuboid(p, [0.0; 3], half)).unwrap();
    let (v, t) = b.surface();
    let vol = volume(&v, &t);
    let want = 8.0 * half[0] * half[1] * half[2];
    assert!((vol - want).abs() / want < 0.01, "{vol} {want}");
    let corner = v
        .iter()
        .map(|p| length(sub(*p, half)))
        .fold(f32::MAX, f32::min);
    assert!(corner < 0.05, "a corner where it is: {corner}");
}

#[test]
fn a_meshs_field_is_its_distance_signed_inside() {
    let (v, t) = crate::soft::ball(3, 1.0, [0.5, 0.0, 0.0]);
    let f = DistanceField::of_mesh(&v, &t, 0.08).unwrap();
    let (lo, hi) = f.bounds();
    assert!(lo[0] < -0.6 && hi[0] > 1.6, "padded: {lo:?} {hi:?}");
    for p in [
        [0.5, 0.0, 0.0],
        [0.5, 0.95, 0.0],
        [1.6, 0.0, 0.0],
        [0.5, 0.3, -1.1],
        [-0.3, 0.4, 0.2],
    ] {
        let want = sphere(p, [0.5, 0.0, 0.0], 1.0);
        let tolerance = if want.abs() < 0.16 {
            0.02
        } else {
            0.12 * want.abs() + 0.02
        };
        assert!(
            (f.distance(p) - want).abs() < tolerance,
            "{p:?}: {} {want}",
            f.distance(p)
        );
    }
    // A concave shape: a box with a notch cut through its top.
    let notch = |p: V| {
        cuboid(p, [0.0; 3], [1.0, 0.5, 0.5]).max(-cuboid(p, [0.0, 0.5, 0.0], [0.3, 0.4, 0.6]))
    };
    let made = DistanceField::from_fn([41, 31, 31], 0.1, [-2.0, -1.5, -1.5], notch).unwrap();
    let (v, t) = made.surface();
    let f = DistanceField::of_mesh(&v, &t, 0.1).unwrap();
    assert!(f.distance([0.0, 0.3, 0.0]) > 0.0, "the notch is out");
    assert!(f.distance([0.7, 0.3, 0.0]) < 0.0, "beside it is in");
    assert!(f.distance([0.0, -0.3, 0.0]) < 0.0, "under it is in");
}

#[test]
fn a_field_refuses_what_does_not_fill_it() {
    assert!(DistanceField::new([2, 2, 2], 1.0, [0.0; 3], alloc::vec![1.0; 7]).is_none());
    assert!(DistanceField::new([1, 2, 2], 1.0, [0.0; 3], alloc::vec![1.0; 4]).is_none());
    assert!(DistanceField::new([2, 2, 2], 0.0, [0.0; 3], alloc::vec![1.0; 8]).is_none());
    assert!(DistanceField::new([2, 2, 2], 1.0, [0.0; 3], alloc::vec![f32::NAN; 8]).is_none());
    assert!(DistanceField::of_mesh(&[], &[], 0.1).is_none());
}

#[test]
#[ignore]
fn how_long_a_field_takes() {
    let (v, t) = crate::soft::ball(4, 1.0, [0.0; 3]);
    let s = std::time::Instant::now();
    let f = DistanceField::of_mesh(&v, &t, 0.03).unwrap();
    eprintln!(
        "{:?} a field of {:?} from {} triangles",
        s.elapsed(),
        f.size(),
        t.len()
    );
    let s = std::time::Instant::now();
    let (sv, st) = f.surface();
    eprintln!(
        "{:?} its surface, {} vertices {} triangles",
        s.elapsed(),
        sv.len(),
        st.len()
    );
    let s = std::time::Instant::now();
    let mut sum = 0.0;
    for k in 0..100_000 {
        let a = k as f32 * 0.001;
        sum += f.distance([libm::sinf(a), libm::cosf(a * 1.3), libm::sinf(a * 0.7)]);
    }
    eprintln!("{:?} a query ({sum})", s.elapsed() / 100_000);
}
