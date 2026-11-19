use super::*;

const RED: [f32; 4] = [1.0, 0.0, 0.0, 1.0];
const BLUE: [f32; 4] = [0.0, 0.0, 1.0, 1.0];

fn boxed(lo: [f32; 3], hi: [f32; 3], tint: [f32; 4]) -> Footprint {
    Footprint {
        lo,
        hi,
        shape: Shape::Cube,
        tint,
    }
}

/// The mesh of `footprints` over the plan `lo`..`hi`, as built.
fn built(footprints: &[Footprint], lo: [f32; 3], hi: [f32; 3]) -> Builder {
    let grid = Grid::sample(footprints, lo, hi);
    let mut mesh = Builder::default();
    grid.roofs(&mut mesh);
    grid.walls(&mut mesh);
    mesh
}

/// Its quads facing up: each one's height and tint.
fn roofs(mesh: &Builder) -> Vec<(f32, [f32; 4])> {
    mesh.vertices
        .chunks(4)
        .zip(mesh.colors.chunks(4))
        .filter(|(v, _)| v[0].normal == [0.0, 1.0, 0.0])
        .map(|(v, c)| (v[0].position[1], c[0]))
        .collect()
}

/// Whether each of its triangles faces the way its vertices' normal says.
fn outward(mesh: &Builder) -> bool {
    mesh.indices.as_chunks::<3>().0.iter().all(|t| {
        let p = t.map(|i| mesh.vertices[i as usize].position);
        let n = mesh.vertices[t[0] as usize].normal;
        let (a, b) = (
            [p[1][0] - p[0][0], p[1][1] - p[0][1], p[1][2] - p[0][2]],
            [p[2][0] - p[0][0], p[2][1] - p[0][1], p[2][2] - p[0][2]],
        );
        let c = [
            a[1] * b[2] - a[2] * b[1],
            a[2] * b[0] - a[0] * b[2],
            a[0] * b[1] - a[1] * b[0],
        ];
        c[0] * n[0] + c[1] * n[1] + c[2] * n[2] > 0.0
    })
}

#[test]
fn two_boxes_apart_keep_their_heights_tints_and_the_street_between() {
    let (lo, hi) = ([0.0, 0.0, 0.0], [24.0, 6.0, 12.0]);
    let mesh = built(
        &[
            boxed([0.0, 0.0, 0.0], [8.0, 6.0, 12.0], RED),
            boxed([16.0, 0.0, 0.0], [24.0, 3.0, 12.0], BLUE),
        ],
        lo,
        hi,
    );
    // A roof and four walls each.
    assert_eq!(roofs(&mesh), vec![(6.0, RED), (3.0, BLUE)]);
    assert_eq!(mesh.indices.len(), 2 * 5 * 6);
    assert!(outward(&mesh));
    // Nothing over the street.
    let over_street = mesh
        .vertices
        .iter()
        .filter(|v| v.position[0] > 8.5 && v.position[0] < 15.5)
        .count();
    assert_eq!(over_street, 0);
}

#[test]
fn a_block_of_alike_boxes_is_one_roof_and_a_step_a_wall() {
    // Ten boxes side by side, one height and tint; a taller one at the end.
    let mut boxes: Vec<Footprint> = (0..10)
        .map(|k| {
            let x = k as f32 * 2.0;
            boxed([x, 0.0, 0.0], [x + 2.0, 4.0, 4.0], RED)
        })
        .collect();
    boxes.push(boxed([20.0, 0.0, 0.0], [22.0, 8.0, 4.0], BLUE));
    let mesh = built(&boxes, [0.0; 3], [22.0, 8.0, 4.0]);
    assert_eq!(roofs(&mesh), vec![(4.0, RED), (8.0, BLUE)]);
    // The long block's three walls (none toward the taller tower), the
    // tower's four, its step down to the block's roof among them.
    assert_eq!(mesh.indices.len(), (2 + 3 + 4) * 6);
    assert!(outward(&mesh));
    let step = mesh
        .vertices
        .chunks(4)
        .find(|v| v[0].normal == [-1.0, 0.0, 0.0] && v[0].position[0] == 20.0)
        .expect("the tower's wall over the block");
    let ys: Vec<f32> = step.iter().map(|v| v.position[1]).collect();
    assert!(ys.contains(&4.0) && ys.contains(&8.0), "{ys:?}");
}

#[test]
fn a_round_shapes_top_follows_its_curve() {
    let sphere = Footprint {
        lo: [0.0, 0.0, 0.0],
        hi: [10.0, 10.0, 10.0],
        shape: Shape::Sphere,
        tint: RED,
    };
    let grid = Grid::sample(&[sphere], [0.0; 3], [10.0; 3]);
    let (mid, _) = grid.at(grid.nx / 2, grid.nz / 2).unwrap();
    assert!(mid > 9.5, "{mid}");
    // Its corner samples outside its circle.
    assert!(grid.at(0, 0).is_none());
    let edge = (0..grid.nx)
        .find_map(|i| grid.at(i, grid.nz / 2))
        .unwrap()
        .0;
    assert!(edge < 8.0, "{edge}");
    // A cone peaks at its middle, low at its rim.
    let cone = Footprint {
        shape: Shape::Cone,
        ..sphere
    };
    let grid = Grid::sample(&[cone], [0.0; 3], [10.0; 3]);
    assert!(grid.at(grid.nx / 2, grid.nz / 2).unwrap().0 > 9.0);
    assert!(
        (0..grid.nx)
            .find_map(|i| grid.at(i, grid.nz / 2))
            .unwrap()
            .0
            < 2.0
    );
}

#[test]
fn a_large_cell_is_sampled_at_most_its_side_and_an_empty_one_is_nothing() {
    let grid = Grid::sample(
        &[boxed([0.0; 3], [500.0, 2.0, 100.0], RED)],
        [0.0; 3],
        [500.0, 2.0, 100.0],
    );
    assert_eq!(grid.nx, SKYLINE_SIDE);
    assert!(grid.nz <= SKYLINE_SIDE / 4);
    assert!(skyline(&[], [0.0; 3], [10.0; 3]).is_none());
    // A flat plane has a roof and no wall.
    let plane = boxed([0.0; 3], [4.0, 0.0, 4.0], BLUE);
    let mesh = built(&[plane], [0.0; 3], [4.0, 0.0, 4.0]);
    assert_eq!(mesh.indices.len(), 6);
}
