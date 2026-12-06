use super::*;
use viso_math::vec3;

/// A little-endian byte buffer of floats and integers.
#[derive(Default)]
struct Bin(Vec<u8>);

impl Bin {
    fn f32s(&mut self, v: &[f32]) -> (usize, usize) {
        let at = self.0.len();
        for f in v {
            self.0.extend_from_slice(&f.to_le_bytes());
        }
        (at, self.0.len() - at)
    }

    fn u16s(&mut self, v: &[u16]) -> (usize, usize) {
        let at = self.0.len();
        for x in v {
            self.0.extend_from_slice(&x.to_le_bytes());
        }
        while !self.0.len().is_multiple_of(4) {
            self.0.push(0);
        }
        (at, v.len() * 2)
    }
}

fn glb(json: &str, bin: &[u8]) -> Vec<u8> {
    let mut json = json.as_bytes().to_vec();
    while !json.len().is_multiple_of(4) {
        json.push(b' ');
    }
    let mut bin = bin.to_vec();
    while !bin.len().is_multiple_of(4) {
        bin.push(0);
    }
    let total = 12 + 8 + json.len() + 8 + bin.len();
    let mut out = Vec::new();
    out.extend_from_slice(&0x4654_6c67u32.to_le_bytes());
    out.extend_from_slice(&2u32.to_le_bytes());
    out.extend_from_slice(&(total as u32).to_le_bytes());
    out.extend_from_slice(&(json.len() as u32).to_le_bytes());
    out.extend_from_slice(&0x4e4f_534au32.to_le_bytes());
    out.extend_from_slice(&json);
    out.extend_from_slice(&(bin.len() as u32).to_le_bytes());
    out.extend_from_slice(&0x004e_4942u32.to_le_bytes());
    out.extend_from_slice(&bin);
    out
}

/// A two-node model: a root holding a child that draws a triangle, the
/// child spinning a quarter turn about `y` over one second, and a
/// two-joint skin over the triangle.
fn spinner() -> Vec<u8> {
    let mut bin = Bin::default();
    let pos = bin.f32s(&[0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0]);
    let idx = bin.u16s(&[0, 1, 2]);
    let times = bin.f32s(&[0.0, 1.0]);
    let s = std::f32::consts::FRAC_1_SQRT_2;
    let rot = bin.f32s(&[0.0, 0.0, 0.0, 1.0, 0.0, s, 0.0, s]);
    let joints = bin.u16s(&[0, 1, 0, 0, 0, 1, 0, 0, 1, 0, 0, 0]);
    let weights = bin.f32s(&[1.0, 0.0, 0.0, 0.0, 0.5, 0.5, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0]);
    let mut ibm = Vec::new();
    for t in [[0.0f32, 0.0, 0.0], [0.0, -1.0, 0.0]] {
        ibm.extend_from_slice(&[1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0]);
        ibm.extend_from_slice(&[t[0], t[1], t[2], 1.0]);
    }
    let ibm = bin.f32s(&ibm);
    let view =
        |(o, l): (usize, usize)| format!(r#"{{"buffer":0,"byteOffset":{o},"byteLength":{l}}}"#);
    let json = format!(
        r#"{{
  "asset": {{"version": "2.0"}},
  "scene": 0,
  "scenes": [{{"nodes": [0]}}],
  "nodes": [
    {{"name": "root", "translation": [0, 2, 0], "children": [1, 2]}},
    {{"name": "child", "mesh": 0, "skin": 0}},
    {{"name": "bone", "translation": [0, 1, 0]}}
  ],
  "meshes": [{{"primitives": [{{"attributes": {{"POSITION": 0, "JOINTS_0": 4, "WEIGHTS_0": 5}}, "indices": 1, "material": 0}}]}}],
  "materials": [{{"name": "red", "pbrMetallicRoughness": {{"baseColorFactor": [1, 0, 0, 1], "metallicFactor": 0.25}}}}],
  "skins": [{{"joints": [1, 2], "inverseBindMatrices": 6}}],
  "animations": [{{"name": "spin", "channels": [{{"sampler": 0, "target": {{"node": 1, "path": "rotation"}}}}],
                   "samplers": [{{"input": 2, "output": 3}}]}}],
  "accessors": [
    {{"bufferView": 0, "componentType": 5126, "count": 3, "type": "VEC3"}},
    {{"bufferView": 1, "componentType": 5123, "count": 3, "type": "SCALAR"}},
    {{"bufferView": 2, "componentType": 5126, "count": 2, "type": "SCALAR"}},
    {{"bufferView": 3, "componentType": 5126, "count": 2, "type": "VEC4"}},
    {{"bufferView": 4, "componentType": 5123, "count": 3, "type": "VEC4"}},
    {{"bufferView": 5, "componentType": 5126, "count": 3, "type": "VEC4"}},
    {{"bufferView": 6, "componentType": 5126, "count": 2, "type": "MAT4"}}
  ],
  "bufferViews": [{}, {}, {}, {}, {}, {}, {}],
  "buffers": [{{"byteLength": {}}}]
}}"#,
        view(pos),
        view(idx),
        view(times),
        view(rot),
        view(joints),
        view(weights),
        view(ibm),
        bin.0.len()
    );
    glb(&json, &bin.0)
}

fn close(a: [f32; 3], b: [f32; 3]) -> bool {
    a.iter().zip(b).all(|(x, y)| (x - y).abs() < 1e-4)
}

#[test]
fn a_glb_reads_its_mesh_material_and_hierarchy() {
    let model = ModelAsset::decode_embedded(&spinner()).unwrap();
    assert_eq!(model.meshes.len(), 1);
    let p = &model.meshes[0].primitives[0];
    assert_eq!(p.indices, [0, 1, 2]);
    assert_eq!(p.positions.len(), 3);
    assert!(p.skinned());
    assert_eq!(p.weights[1], [0.5, 0.5, 0.0, 0.0]);
    // No normals in the file: flat ones, facing +z for this winding.
    assert!(p.normals.iter().all(|&n| close(n, [0.0, 0.0, 1.0])));
    assert_eq!(model.materials[0].base_color, [1.0, 0.0, 0.0, 1.0]);
    assert_eq!(model.materials[0].metallic, 0.25);
    let rig = &model.rig;
    assert_eq!(rig.roots, [0]);
    assert_eq!(rig.order, [0, 1, 2]);
    assert_eq!(rig.nodes[1].parent, Some(0));
    assert_eq!(rig.node("bone"), Some(2));
}

#[test]
fn a_rig_read_without_the_images_is_the_rig_the_whole_model_has() {
    let model = ModelAsset::decode_embedded(&spinner()).unwrap();
    let rig = ModelAsset::decode_rig(&spinner()).unwrap();
    assert_eq!(rig, *model.rig);
    assert!(ModelAsset::decode_rig(b"not a model").is_err());
}

#[test]
fn an_animation_turns_its_node_and_the_pose_composes_down_the_tree() {
    let model = ModelAsset::decode_embedded(&spinner()).unwrap();
    let rig = &model.rig;
    let spin = rig.animation("spin").unwrap();
    assert_eq!(rig.animations[spin].duration, 1.0);
    let mut pose = rig.rest_pose();
    let tip = |pose: &Pose| {
        let p = pose.world[1].transform_point(vec3(1.0, 0.0, 0.0));
        [p.x, p.y, p.z]
    };
    assert!(close(tip(&pose), [1.0, 2.0, 0.0]), "{:?}", tip(&pose));
    rig.animate(&mut pose, spin, 1.0, 1.0);
    pose.solve(rig);
    // A quarter turn about y takes +x to -z, under the root's lift.
    assert!(close(tip(&pose), [0.0, 2.0, -1.0]), "{:?}", tip(&pose));
    rig.animate(&mut pose, spin, 0.5, 1.0);
    pose.solve(rig);
    let h = std::f32::consts::FRAC_1_SQRT_2;
    assert!(close(tip(&pose), [h, 2.0, -h]), "halfway is an eighth turn");
}

#[test]
fn joint_matrices_undo_the_bind_pose() {
    let model = ModelAsset::decode_embedded(&spinner()).unwrap();
    let rig = &model.rig;
    let pose = rig.rest_pose();
    let mut joints = Vec::new();
    rig.joint_matrices(&pose, 0, &mut joints);
    assert_eq!(joints.len(), 2);
    // At rest a vertex lands where the joints' world transforms put the bind
    // pose: lifted by the root.
    let p = joints[1].transform_point(vec3(0.0, 1.0, 0.0));
    assert!(close([p.x, p.y, p.z], [0.0, 3.0, 0.0]), "{p:?}");
    let reach = &rig.skins[0].reach;
    assert_eq!(reach.len(), 2);
    assert!(reach[0].1 > 0.0 && reach[1].1 > 0.0);
}

#[test]
fn a_gltf_reads_its_buffer_from_a_data_uri_and_refuses_to_leave_its_directory() {
    let positions: Vec<u8> = [0.0f32, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, -1.0]
        .iter()
        .flat_map(|f| f.to_le_bytes())
        .collect();
    let b64 = {
        const T: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut s = String::new();
        for c in positions.chunks(3) {
            let n = (u32::from(c[0]) << 16)
                | (u32::from(*c.get(1).unwrap_or(&0)) << 8)
                | u32::from(*c.get(2).unwrap_or(&0));
            for k in 0..4 {
                if k <= c.len() {
                    s.push(T[((n >> (18 - 6 * k)) & 63) as usize] as char);
                } else {
                    s.push('=');
                }
            }
        }
        s
    };
    let json = |uri: &str| {
        format!(
            r#"{{"asset":{{"version":"2.0"}},"meshes":[{{"primitives":[{{"attributes":{{"POSITION":0}}}}]}}],
"nodes":[{{"mesh":0}}],"accessors":[{{"bufferView":0,"componentType":5126,"count":3,"type":"VEC3"}}],
"bufferViews":[{{"buffer":0,"byteLength":36}}],"buffers":[{{"byteLength":36,"uri":"{uri}"}}]}}"#
        )
    };
    let embedded = json(&format!("data:application/octet-stream;base64,{b64}"));
    let model = ModelAsset::decode_embedded(embedded.as_bytes()).unwrap();
    assert_eq!(model.meshes[0].primitives[0].positions[2], [0.0, 0.0, -1.0]);
    assert_eq!(model.rig.roots, [0], "no scene: the parentless nodes");

    let asked = std::cell::RefCell::new(Vec::new());
    let mut resolve = |uri: &str| {
        asked.borrow_mut().push(uri.to_owned());
        Some(positions.clone())
    };
    let external = json("mesh%20data.bin");
    assert!(ModelAsset::decode(external.as_bytes(), &mut resolve).is_ok());
    for escape in ["../secret.bin", "/etc/passwd", "C:/x.bin", "a/../../b.bin"] {
        assert!(
            ModelAsset::decode(json(escape).as_bytes(), &mut resolve).is_err(),
            "{escape}"
        );
    }
    assert_eq!(
        *asked.borrow(),
        ["mesh data.bin"],
        "an escaping URI is never read"
    );
}

#[test]
fn hostile_files_fail_without_reading_out_of_bounds() {
    let good = spinner();
    // Every truncation and every single-byte corruption of the header and
    // JSON either decodes or fails; none panics.
    for cut in (0..good.len()).step_by(7) {
        let _ = ModelAsset::decode_embedded(&good[..cut]);
    }
    for at in (0..good.len().min(1200)).step_by(3) {
        let mut bad = good.clone();
        bad[at] = bad[at].wrapping_add(0x5b);
        let _ = ModelAsset::decode_embedded(&bad);
    }
    let cyclic = r#"{"asset":{"version":"2.0"},"nodes":[{"children":[1]},{"children":[0]}],"scenes":[{"nodes":[0]}]}"#;
    assert!(ModelAsset::decode_embedded(cyclic.as_bytes()).is_err());
    for count in ["4000000000", "20000000"] {
        let huge = format!(
            r#"{{"asset":{{"version":"2.0"}},"accessors":[{{"componentType":5126,"count":{count},"type":"VEC3"}}],
"meshes":[{{"primitives":[{{"attributes":{{"POSITION":0}}}}]}}]}}"#
        );
        assert!(
            ModelAsset::decode_embedded(huge.as_bytes()).is_err(),
            "{count}"
        );
    }
    let v1 = r#"{"asset":{"version":"1.0"}}"#;
    assert!(ModelAsset::decode_embedded(v1.as_bytes()).is_err());
    let draco =
        r#"{"asset":{"version":"2.0"},"extensionsRequired":["KHR_draco_mesh_compression"]}"#;
    assert!(ModelAsset::decode_embedded(draco.as_bytes()).is_err());
}

/// Every `.glb` and `.gltf` in the directory `VISO_GLTF_SAMPLES` names
/// decodes, and written out reads back as it was; skipped without it.
#[test]
fn sample_models_decode() {
    let Some(dir) = std::env::var_os("VISO_GLTF_SAMPLES") else {
        return;
    };
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
        if !matches!(ext, "glb" | "gltf") {
            continue;
        }
        let bytes = std::fs::read(&path).unwrap();
        let base = path.parent().unwrap().to_owned();
        let mut resolve = |uri: &str| std::fs::read(base.join(uri)).ok();
        let model = ModelAsset::decode(&bytes, &mut resolve)
            .unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        let prims: usize = model.meshes.iter().map(|m| m.primitives.len()).sum();
        let images = model.images.iter().filter(|i| i.width > 0).count();
        eprintln!(
            "{}: {} meshes, {prims} primitives, {} materials, {images}/{} images, {} nodes, {} skins, {} animations",
            path.file_name().unwrap().to_string_lossy(),
            model.meshes.len(),
            model.materials.len(),
            model.images.len(),
            model.rig.nodes.len(),
            model.rig.skins.len(),
            model.rig.animations.len(),
        );
        assert!(
            written(&model) == model,
            "{}: written, it reads back otherwise",
            path.display()
        );
        let mut pose = model.rig.rest_pose();
        for a in 0..model.rig.animations.len() {
            model
                .rig
                .animate(&mut pose, a, model.rig.animations[a].duration * 0.5, 1.0);
            pose.solve(&model.rig);
            assert!(pose.world.iter().all(|m| m.v.iter().all(|f| f.is_finite())));
        }
    }
}

#[test]
fn punctual_lights_come_at_their_nodes_and_light_the_scene_from_there() {
    let json = r#"{
        "asset": {"version": "2.0"},
        "extensionsUsed": ["KHR_lights_punctual"],
        "extensions": {"KHR_lights_punctual": {"lights": [
            {"type": "spot", "color": [1, 0.5, 0.25], "intensity": 40, "range": 6,
             "spot": {"innerConeAngle": 0.2, "outerConeAngle": 0.5}},
            {"type": "point", "intensity": 4},
            {"type": "directional"}
        ]}},
        "nodes": [
            {"translation": [1, 2, 3], "rotation": [-0.70710677, 0, 0, 0.70710677],
             "extensions": {"KHR_lights_punctual": {"light": 0}}},
            {"children": [2], "translation": [0, 5, 0]},
            {"translation": [1, 0, 0], "extensions": {"KHR_lights_punctual": {"light": 1}}},
            {"extensions": {"KHR_lights_punctual": {"light": 2}}}
        ],
        "scenes": [{"nodes": [0, 1, 3]}],
        "scene": 0
    }"#;
    let model = ModelAsset::decode_embedded(json.as_bytes()).unwrap();
    let kinds: Vec<(u32, ModelLightKind)> = model.lights.iter().map(|l| (l.node, l.kind)).collect();
    assert_eq!(
        kinds,
        [
            (
                0,
                ModelLightKind::Spot {
                    inner: 0.2,
                    outer: 0.5
                }
            ),
            (2, ModelLightKind::Point),
            (3, ModelLightKind::Directional),
        ]
    );
    assert_eq!(model.lights[0].color, [1.0, 0.5, 0.25]);
    assert_eq!(model.lights[0].range, Some(6.0));
    assert_eq!(model.lights[1].range, None);
    let pose = model.rig.rest_pose();
    let lift = Mat4::from_translation(vec3(0.0, 1.0, 0.0));
    let at = |l: &ModelLight| lift.mul(&pose.world[l.node as usize]);
    // The spot at its node, pointing down its turned -z, a tenth as bright.
    let spot = model.lights[0].light(&at(&model.lights[0]), 0.1).unwrap();
    assert!(
        (spot.position - vec3(1.0, 3.0, 3.0)).length() < 1e-5,
        "{:?}",
        spot.position
    );
    assert!((spot.intensity - 4.0).abs() < 1e-5);
    let s = spot.spot.unwrap();
    assert!(
        (s.direction.normalize() - vec3(0.0, -1.0, 0.0)).length() < 1e-5,
        "{s:?}"
    );
    assert_eq!((s.inner, s.outer), (0.2, 0.5));
    // The point under its parent; of no bound, it reaches where it lights a
    // 256th of the sun.
    let point = model.lights[1].light(&at(&model.lights[1]), 1.0).unwrap();
    assert!((point.position - vec3(1.0, 6.0, 0.0)).length() < 1e-5);
    assert!((point.range - 32.0).abs() < 1e-3, "{}", point.range);
    // The sun's a scene's own.
    assert!(model.lights[2].light(&Mat4::IDENTITY, 1.0).is_none());
}

#[test]
fn a_clear_coat_and_glass_come_with_their_materials() {
    let json = r#"{
        "asset": {"version": "2.0"},
        "extensionsUsed": ["KHR_materials_clearcoat"],
        "extensionsRequired": ["KHR_materials_clearcoat"],
        "materials": [
            {"extensions": {"KHR_materials_clearcoat":
                {"clearcoatFactor": 0.8, "clearcoatRoughnessFactor": 0.1}}},
            {"extensions": {
                "KHR_materials_transmission": {"transmissionFactor": 1.0},
                "KHR_materials_ior": {"ior": 1.33},
                "KHR_materials_volume": {"thicknessFactor": 0.5}}}
        ]
    }"#;
    let model = ModelAsset::decode_embedded(json.as_bytes()).unwrap();
    let coats: Vec<(f32, f32)> = model
        .materials
        .iter()
        .map(|m| (m.clearcoat, m.clearcoat_roughness))
        .collect();
    assert_eq!(coats, [(0.8, 0.1), (0.0, 0.0)]);
    let glass = &model.materials[1];
    assert_eq!(
        (glass.transmission, glass.ior, glass.thickness),
        (1.0, 1.33, 0.5)
    );
    assert_eq!(model.materials[0].ior, 1.5);
}

/// `model` written as a `.glb` and read back.
fn written(model: &ModelAsset) -> ModelAsset {
    ModelAsset::decode_embedded(&model.to_glb()).expect("a written model reads back")
}

#[test]
fn a_written_model_reads_back_as_it_was() {
    let spinner = ModelAsset::decode_embedded(&spinner()).unwrap();
    assert_eq!(written(&spinner), spinner);
    let bytes = include_bytes!("../../../../../extras/game/view/assets/models/crate.glb");
    let crate_ = ModelAsset::decode_embedded(bytes).unwrap();
    assert_eq!(written(&crate_), crate_);
}

#[test]
fn what_a_model_holds_beyond_its_geometry_is_written_too() {
    let mut model = ModelAsset::decode_embedded(&spinner()).unwrap();
    // A picture, sampled two ways, by a material of every extension.
    let rgba: Vec<u8> = (0..4 * 4 * 4).map(|i| (i * 37 % 251) as u8).collect();
    // And one a build converted, in blocks.
    let blocks = ModelImage {
        width: 4,
        height: 4,
        rgba: Vec::new(),
        kind: ImageKind::default(),
        mips: Vec::new(),
        encoded: Some(EncodedImage {
            format: viso_gpu::TextureFormat::Bc1RgbaUnorm,
            levels: vec![(0..8).collect()],
        }),
    };
    model.images = vec![ModelImage::mipped(4, 4, rgba, ImageKind::Color), blocks];
    model.textures = vec![
        ModelTexture {
            image: Some(0),
            wrap: Wrap::Mirror,
            nearest: true,
        },
        ModelTexture {
            image: Some(0),
            wrap: Wrap::Clamp,
            nearest: false,
        },
    ];
    model.materials = vec![ModelMaterial {
        name: "glass \"one\"".into(),
        base_color: [0.5, 0.25, 1.0, 0.75],
        base_color_texture: Some(TextureRef {
            texture: 0,
            uv_set: 0,
        }),
        metallic: 0.25,
        roughness: 0.5,
        emissive: [4.0, 2.0, 0.0],
        emissive_texture: Some(TextureRef {
            texture: 1,
            uv_set: 0,
        }),
        alpha: AlphaMode::Mask(0.25),
        double_sided: true,
        specular: 0.5,
        clearcoat: 0.75,
        clearcoat_roughness: 0.125,
        sheen: [0.5, 0.25, 0.0],
        sheen_roughness: 0.5,
        transmission: 0.5,
        ior: 1.25,
        thickness: 2.0,
        ..ModelMaterial::default()
    }];
    let p = &mut model.meshes[0].primitives[0];
    p.material = Some(0);
    p.uvs = vec![[0.0, 0.0], [1.0, 0.0], [0.0, 1.0]];
    p.colors = vec![[1.0, 0.5, 0.25, 1.0]; 3];
    p.targets = vec![MorphTarget {
        positions: vec![[0.0, 0.5, 0.0]; 3],
        normals: Vec::new(),
    }];
    let rig = Arc::make_mut(&mut model.rig);
    rig.morphs = vec![NodeMorph {
        node: 1,
        weights: vec![0.5],
    }];
    model.lights = vec![ModelLight {
        node: 0,
        kind: ModelLightKind::Spot {
            inner: 0.25,
            outer: 0.5,
        },
        color: [1.0, 0.5, 0.25],
        intensity: 8.0,
        range: Some(12.0),
    }];
    let back = written(&model);
    assert_eq!(back.images, model.images);
    assert_eq!(back.textures, model.textures);
    assert_eq!(back.lights, model.lights);
    assert_eq!(back.rig.morphs, model.rig.morphs);
    assert_eq!(back.meshes, model.meshes);
    // A strength past one comes back folded into the factor.
    let (a, b) = (&back.materials[0], &model.materials[0]);
    assert!(close(a.emissive, b.emissive), "{:?}", a.emissive);
    assert_eq!(
        ModelMaterial {
            emissive: b.emissive,
            ..a.clone()
        },
        *b
    );
}

/// A square of two triangles (node 0) with two `MSFT_lod` levels: node 1
/// drawing one of its triangles through its own accessors, node 2 a
/// triangle of vertices of its own, with the error it stands for; and node
/// 3, drawing that triangle in the scene as a model of its own.
fn levelled() -> Vec<u8> {
    let mut bin = Bin::default();
    let pos = bin.f32s(&[0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 1.0, 1.0, 0.0, 0.0, 1.0, 0.0]);
    let nrm = bin.f32s(&[0.0, 0.0, 1.0, 0.0, 0.0, 1.0, 0.0, 0.0, 1.0, 0.0, 0.0, 1.0]);
    let whole = bin.u16s(&[0, 1, 2, 0, 2, 3]);
    let half = bin.u16s(&[0, 1, 2]);
    let pos2 = bin.f32s(&[0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.5, 1.0, 0.0]);
    let nrm2 = bin.f32s(&[0.0, 0.0, 1.0, 0.0, 0.0, 1.0, 0.0, 0.0, 1.0]);
    let tri = bin.u16s(&[0, 1, 2]);
    let view =
        |(o, l): (usize, usize)| format!(r#"{{"buffer":0,"byteOffset":{o},"byteLength":{l}}}"#);
    let json = format!(
        r#"{{
  "asset": {{"version": "2.0"}},
  "extensionsUsed": ["MSFT_lod"],
  "scenes": [{{"nodes": [0, 3]}}],
  "nodes": [
    {{"name": "square", "mesh": 0, "extensions": {{"MSFT_lod": {{"ids": [1, 2]}}}}}},
    {{"name": "half", "mesh": 1}},
    {{"name": "coarse", "mesh": 2}},
    {{"name": "other", "mesh": 3, "translation": [3, 0, 0]}}
  ],
  "meshes": [
    {{"primitives": [{{"attributes": {{"POSITION": 0, "NORMAL": 1}}, "indices": 2}}]}},
    {{"primitives": [{{"attributes": {{"POSITION": 0, "NORMAL": 1}}, "indices": 3}}]}},
    {{"primitives": [{{"attributes": {{"POSITION": 4, "NORMAL": 5}}, "indices": 6, "extras": {{"error": 0.75}}}}]}},
    {{"primitives": [{{"attributes": {{"POSITION": 4, "NORMAL": 5}}, "indices": 6}}]}}
  ],
  "accessors": [
    {{"bufferView": 0, "componentType": 5126, "count": 4, "type": "VEC3", "min": [0, 0, 0], "max": [1, 1, 0]}},
    {{"bufferView": 1, "componentType": 5126, "count": 4, "type": "VEC3"}},
    {{"bufferView": 2, "componentType": 5123, "count": 6, "type": "SCALAR"}},
    {{"bufferView": 3, "componentType": 5123, "count": 3, "type": "SCALAR"}},
    {{"bufferView": 4, "componentType": 5126, "count": 3, "type": "VEC3", "min": [0, 0, 0], "max": [1, 1, 0]}},
    {{"bufferView": 5, "componentType": 5126, "count": 3, "type": "VEC3"}},
    {{"bufferView": 6, "componentType": 5123, "count": 3, "type": "SCALAR"}}
  ],
  "bufferViews": [{}, {}, {}, {}, {}, {}, {}],
  "buffers": [{{"byteLength": {}}}]
}}"#,
        view(pos),
        view(nrm),
        view(whole),
        view(half),
        view(pos2),
        view(nrm2),
        view(tri),
        bin.0.len()
    );
    glb(&json, &bin.0)
}

#[test]
fn msft_lod_levels_become_the_primitives_own() {
    let model = ModelAsset::decode_embedded(&levelled()).unwrap();
    // The levels' nodes and meshes are gone, what came after moved down.
    assert_eq!(model.rig.nodes.len(), 2);
    assert_eq!(model.meshes.len(), 2);
    assert_eq!(model.rig.nodes[1].name, "other");
    assert_eq!(model.rig.nodes[1].mesh, Some(1));
    assert_eq!(model.rig.roots, vec![0, 1]);
    assert_eq!(model.meshes[1].primitives[0].positions.len(), 3);
    assert!(model.meshes[1].primitives[0].lods.is_empty());
    let p = &model.meshes[0].primitives[0];
    assert_eq!(p.lods.len(), 2);
    // Sharing the square's vertices: its indices as they are, the error
    // measured (the corner it leaves, from the diagonal).
    assert_eq!(p.lods[0].indices, vec![0, 1, 2]);
    assert!(
        (p.lods[0].error - core::f32::consts::FRAC_1_SQRT_2).abs() < 1e-4,
        "{}",
        p.lods[0].error
    );
    // Vertices of its own: appended to the square's, the error carried.
    assert_eq!(p.positions.len(), 7);
    assert_eq!(p.normals.len(), 7);
    assert_eq!(p.positions[6], [0.5, 1.0, 0.0]);
    assert_eq!(p.lods[1].indices, vec![4, 5, 6]);
    assert_eq!(p.lods[1].error, 0.75);
    assert_eq!(p.indices, vec![0, 1, 2, 0, 2, 3]);
    assert_eq!(model.rig.mesh_bounds.len(), 2);
    // And written, read back as they were.
    assert_eq!(written(&model), model);
}

#[test]
fn levels_written_for_some_primitives_of_a_mesh_leave_the_others_whole() {
    let mut model = ModelAsset::decode_embedded(&levelled()).unwrap();
    let mesh = &mut model.meshes[0];
    mesh.primitives[0].lods.truncate(1);
    let mut whole = mesh.primitives[0].clone();
    whole.lods.clear();
    mesh.primitives.push(whole);
    let mut model2 = model.clone();
    model2.meshes[0].primitives[1].lods = vec![
        ModelLod {
            indices: vec![0, 1, 2],
            error: 0.1,
        },
        ModelLod {
            indices: vec![0, 2, 3],
            error: 0.2,
        },
    ];
    for m in [&model, &model2] {
        let back = written(m);
        assert_eq!(&back, m);
        assert_eq!(back.meshes.len(), 2);
    }
}
