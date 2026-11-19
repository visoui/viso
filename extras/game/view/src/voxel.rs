//! A voxel field's chunk mesh as a scene draws it.

use viso_game::voxel::VoxelMesh;
use viso_ui::scene3d::{SceneMesh, SceneVertex};

/// `mesh` as a scene mesh: each vertex colored by its material's entry in
/// `palette` (white past its end), its texture coordinates its position in
/// metres across the axis its normal leans along most, as a triplanar
/// projection's, its tangent along their first. `None` where it holds no
/// triangle.
pub fn voxel_mesh(mesh: &VoxelMesh, palette: &[[f32; 4]]) -> Option<SceneMesh> {
    if mesh.indices.is_empty() {
        return None;
    }
    let vertices = mesh
        .positions
        .iter()
        .zip(&mesh.normals)
        .map(|(&p, &n)| {
            let lean = n.map(f32::abs);
            let (uv, along) = if lean[1] >= lean[0] && lean[1] >= lean[2] {
                ([p[0], p[2]], [1.0, 0.0, 0.0])
            } else if lean[0] >= lean[2] {
                ([p[2], p[1]], [0.0, 0.0, 1.0])
            } else {
                ([p[0], p[1]], [1.0, 0.0, 0.0])
            };
            // Across the normal.
            let d = n[0] * along[0] + n[1] * along[1] + n[2] * along[2];
            let t: [f32; 3] = core::array::from_fn(|i| along[i] - n[i] * d);
            let len = (t[0] * t[0] + t[1] * t[1] + t[2] * t[2]).sqrt().max(1e-6);
            SceneVertex {
                position: p,
                normal: n,
                uv,
                tangent: [t[0] / len, t[1] / len, t[2] / len, 1.0],
            }
        })
        .collect();
    let colors: Vec<[f32; 4]> = mesh
        .materials
        .iter()
        .map(|&m| palette.get(usize::from(m)).copied().unwrap_or([1.0; 4]))
        .collect();
    Some(SceneMesh::new(vertices, &colors, &mesh.indices))
}
