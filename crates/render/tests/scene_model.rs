//! glTF models drawn through the scene lane: a model uploaded into the
//! renderer, posed and pushed into a frame, draws its meshes where its node
//! hierarchy places them.

mod devices;

use devices::{Device, Draw, differing, on_devices};
use viso_gpu::{CpuRaster, GpuBackend, RawWindowHandle, SurfaceId};
use viso_math::{LinearStraight, Mat4, Quat, Vec3, vec3};
use viso_render::scene3d::model::{ModelAsset, ModelLod, Pose};
use viso_render::scene3d::{
    AmbientOcclusion, Camera, Lighting, SceneFrame, SceneModel, Shape, Sky, instance, lods,
};
use viso_render::{Primitive, Rect, Renderer, SceneDraw, SceneSlot};

const SLOT: SceneSlot = SceneSlot(0);

struct Kit {
    gpu: CpuRaster,
    surface: SurfaceId,
    r: Renderer,
    size: [u32; 2],
}

impl Kit {
    fn new(w: u32, h: u32) -> Kit {
        let mut gpu = CpuRaster::new();
        let surface = gpu.create_surface(RawWindowHandle::Headless, w, h);
        let format = gpu.surface_format(surface);
        viso_render::scene3d::link_for(&gpu);
        let mut r = Renderer::new(&mut gpu, format);
        r.set_surface_size([w as f32, h as f32], 1.0);
        Kit {
            gpu,
            surface,
            r,
            size: [w, h],
        }
    }

    fn present(&mut self, frame: &mut SceneFrame, revision: u64) -> Vec<u8> {
        self.r.swap_scene(SLOT, frame);
        let [w, h] = self.size.map(|n| n as f32);
        let stream = [Primitive::Scene(SceneDraw {
            rect: Rect {
                x: 0.0,
                y: 0.0,
                w,
                h,
            },
            slot: SLOT,
            revision,
            mask: None,
        })];
        self.r.upload(&mut self.gpu, &stream);
        self.r
            .submit(&mut self.gpu, self.surface, [0.0, 0.0, 0.0, 1.0], [w, h]);
        self.gpu.read_pixels_bgra8(self.surface)
    }
}

/// The box around `model`'s meshes in `pose`.
fn bounds(model: &SceneModel, pose: &Pose) -> (Vec3, Vec3) {
    let (lo, hi) = model.bounds(pose).expect("the model draws something");
    (Vec3::from_array(lo), Vec3::from_array(hi))
}

/// A frame looking at `model` from its front and a little above.
fn framed(model: &SceneModel, pose: &Pose) -> SceneFrame {
    let (lo, hi) = bounds(model, pose);
    let centre = (lo + hi) * 0.5;
    let radius = (hi - lo).length() * 0.5;
    let mut frame = SceneFrame::new();
    frame.camera = Camera {
        eye: centre + vec3(0.25, 0.2, 1.0).normalize() * (radius * 2.2),
        target: centre,
        near: radius * 0.05,
        ..Camera::default()
    };
    frame.background = LinearStraight::new(0.2, 0.22, 0.26, 1.0);
    frame.push_model(
        model,
        pose,
        &Mat4::IDENTITY,
        LinearStraight::new(1.0, 1.0, 1.0, 1.0),
    );
    frame
}

/// A red triangle, a child of a node lifted two units.
fn triangle() -> Vec<u8> {
    let json = br#"{"asset":{"version":"2.0"},"scenes":[{"nodes":[0]}],
"nodes":[{"translation":[0,2,0],"children":[1]},{"mesh":0}],
"meshes":[{"primitives":[{"attributes":{"POSITION":0},"material":0}]}],
"materials":[{"pbrMetallicRoughness":{"baseColorFactor":[1,0,0,1]}}],
"accessors":[{"bufferView":0,"componentType":5126,"count":3,"type":"VEC3"}],
"bufferViews":[{"buffer":0,"byteLength":36}],
"buffers":[{"byteLength":36,"uri":"data:application/octet-stream;base64,AACAvwAAgL8AAAAAAACAPwAAgL8AAAAAAAAAAAAAgD8AAAAA"}]}"#;
    json.to_vec()
}

#[test]
fn a_model_draws_its_mesh_where_its_nodes_place_it() {
    let asset = ModelAsset::decode_embedded(&triangle()).unwrap();
    let mut kit = Kit::new(64, 64);
    let model = kit.r.create_scene_model(&mut kit.gpu, &asset);
    let pose = model.rig().rest_pose();
    let mut frame = SceneFrame::new();
    frame.camera = Camera {
        eye: vec3(0.0, 2.0, 5.0),
        target: vec3(0.0, 2.0, 0.0),
        ..Camera::default()
    };
    frame.lighting.direction = vec3(0.0, 0.0, 1.0);
    frame.push_model(
        &model,
        &pose,
        &Mat4::IDENTITY,
        LinearStraight::new(1.0, 1.0, 1.0, 1.0),
    );
    let px = kit.present(&mut frame, 1);
    let rgb = |x: u32, y: u32| {
        let i = ((y * 64 + x) * 4) as usize;
        [px[i + 2], px[i + 1], px[i]]
    };
    // Lifted to the camera's height, the triangle covers the centre.
    let c = rgb(32, 34);
    // A rough red metal (the glTF default metalness), lit.
    assert!(c[0] > 120 && c[1] < 30 && c[2] < 30, "{c:?}");
    // Lowered by a pushed transform, it leaves the centre.
    let mut frame = SceneFrame::new();
    frame.camera = Camera {
        eye: vec3(0.0, 2.0, 5.0),
        target: vec3(0.0, 2.0, 0.0),
        ..Camera::default()
    };
    frame.push_model(
        &model,
        &pose,
        &Mat4::from_translation(vec3(0.0, -4.0, 0.0)),
        LinearStraight::new(1.0, 1.0, 1.0, 1.0),
    );
    let px = kit.present(&mut frame, 2);
    let i = ((34 * 64 + 32) * 4) as usize;
    assert!(px[i + 2] < 20, "moved away");
    kit.r.release_scene_model(&mut kit.gpu, &model);
}

/// Draws every model in `VISO_GLTF_SAMPLES` into a PNG under
/// `VISO_SCENE_SHOTS`; skipped without both.
#[test]
fn sample_models_draw() {
    let (Some(dir), Some(out)) = (
        std::env::var_os("VISO_GLTF_SAMPLES"),
        std::env::var_os("VISO_SCENE_SHOTS"),
    ) else {
        return;
    };
    std::fs::create_dir_all(&out).unwrap();
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().and_then(|e| e.to_str()) != Some("glb") {
            continue;
        }
        let bytes = std::fs::read(&path).unwrap();
        let asset = ModelAsset::decode_embedded(&bytes).unwrap();
        let mut kit = Kit::new(640, 480);
        let model = kit.r.create_scene_model(&mut kit.gpu, &asset);
        let mut pose = model.rig().rest_pose();
        if !model.rig().animations.is_empty() {
            let d = model.rig().animations[0].duration;
            model.rig().animate(&mut pose, 0, d * 0.3, 1.0);
            pose.solve(model.rig());
        }
        let mut frame = framed(&model, &pose);
        // A ground under it, lit from the left so its shadow falls in view.
        let (lo, hi) = bounds(&model, &pose);
        let (centre, radius) = ((lo + hi) * 0.5, (hi - lo).length() * 0.5);
        let thick = radius * 0.02;
        frame.push(
            Shape::Cube,
            instance(
                vec3(centre.x, lo.y - thick, centre.z),
                Quat::IDENTITY,
                vec3(radius * 3.0, thick, radius * 3.0),
                LinearStraight::new(0.7, 0.7, 0.7, 1.0),
            ),
        );
        frame.lighting.direction = vec3(-0.6, 0.8, 0.35);
        // Occlusion at the model's scale.
        frame.lighting.occlusion = AmbientOcclusion {
            radius: radius * 0.15,
            bias: radius * 0.004,
            ..AmbientOcclusion::default()
        };
        let name = path.file_stem().unwrap().to_string_lossy().into_owned();
        let shot = |kit: &mut Kit, frame: &mut SceneFrame, revision, file: String| {
            let px = kit.present(frame, revision);
            let image = viso_image::snapshot::Image::from_bgra8(640, 480, &px);
            std::fs::write(std::path::Path::new(&out).join(file), image.to_png()).unwrap();
        };
        // And under an afternoon sun's sky, lit by the sun.
        let sky = Sky {
            sun: vec3(-0.6, 0.45, 0.35),
            ..Sky::default()
        };
        let mut sky_frame = frame.clone();
        sky_frame.lighting = Lighting {
            occlusion: frame.lighting.occlusion,
            ..Lighting::sunlit(&sky)
        };
        sky_frame.sky = Some(sky);
        shot(&mut kit, &mut frame, 1, format!("{name}.png"));
        shot(&mut kit, &mut sky_frame, 2, format!("{name}-sky.png"));
    }
}

/// `json` and its binary chunk `bin` as a `.glb`.
fn glb(json: &str, bin: &[u8]) -> Vec<u8> {
    let mut json = json.as_bytes().to_vec();
    json.resize(json.len().next_multiple_of(4), b' ');
    let mut bin = bin.to_vec();
    bin.resize(bin.len().next_multiple_of(4), 0);
    let total = 12 + 8 + json.len() + 8 + bin.len();
    let mut out = Vec::with_capacity(total);
    for word in [
        0x4654_6c67u32,
        2,
        total as u32,
        json.len() as u32,
        0x4e4f_534a,
    ] {
        out.extend(word.to_le_bytes());
    }
    out.extend(&json);
    out.extend((bin.len() as u32).to_le_bytes());
    out.extend(0x004e_4942u32.to_le_bytes());
    out.extend(&bin);
    out
}

/// A glTF binary chunk being written, with its views and accessors.
#[derive(Default)]
struct Bin {
    bytes: Vec<u8>,
    views: Vec<String>,
    accessors: Vec<String>,
}

impl Bin {
    /// A view of `bytes`, appended.
    fn view(&mut self, bytes: &[u8]) -> usize {
        let at = self.bytes.len();
        self.bytes.extend(bytes);
        self.bytes.resize(self.bytes.len().next_multiple_of(4), 0);
        self.views.push(format!(
            r#"{{"buffer":0,"byteOffset":{at},"byteLength":{}}}"#,
            bytes.len()
        ));
        self.views.len() - 1
    }

    /// An accessor of four elements `spec` describes over `bytes`.
    fn accessor(&mut self, bytes: &[u8], spec: &str) -> usize {
        let v = self.view(bytes);
        self.accessors
            .push(format!(r#"{{"bufferView":{v},"count":4,{spec}}}"#));
        self.accessors.len() - 1
    }
}

/// A square of side 2 facing `+z`, unlit in base color `factor`, its four
/// corners (bottom left, bottom right, top right, top left) colored
/// `colors` (normalized bytes) when given; its base color texture `image`
/// (a PNG, sampled at its nearest texel) read through texture coordinate
/// set `uv_set` when given, whose first set is the square's corner at
/// `(0, 0)` everywhere and whose second spans it. `skinned` binds every
/// vertex to one joint at rest.
fn square(
    factor: [f32; 4],
    colors: Option<[[u8; 4]; 4]>,
    image: Option<(&[u8], u32)>,
    skinned: bool,
) -> Vec<u8> {
    square_with(factor, colors, image, skinned, false)
}

/// [`square`], with `morph` a morph target lifting its top corners one
/// unit and an animation `Grow` weighting it from 0 to 1 over a second.
fn square_with(
    factor: [f32; 4],
    colors: Option<[[u8; 4]; 4]>,
    image: Option<(&[u8], u32)>,
    skinned: bool,
    morph: bool,
) -> Vec<u8> {
    let mut b = Bin::default();
    let mut attrs = Vec::new();
    let floats = |v: &[f32]| v.iter().flat_map(|f| f.to_le_bytes()).collect::<Vec<u8>>();
    let corners = [
        -1.0, -1.0, 0.0, 1.0, -1.0, 0.0, 1.0, 1.0, 0.0, -1.0, 1.0, 0.0,
    ];
    let a = b.accessor(
        &floats(&corners),
        r#""componentType":5126,"type":"VEC3","min":[-1,-1,0],"max":[1,1,0]"#,
    );
    attrs.push(format!(r#""POSITION":{a}"#));
    let a = b.accessor(
        &floats(&[0.0, 0.0, 1.0].repeat(4)),
        r#""componentType":5126,"type":"VEC3""#,
    );
    attrs.push(format!(r#""NORMAL":{a}"#));
    if let Some(colors) = colors {
        let a = b.accessor(
            colors.as_flattened(),
            r#""componentType":5121,"normalized":true,"type":"VEC4""#,
        );
        attrs.push(format!(r#""COLOR_0":{a}"#));
    }
    let mut material = format!(r#""baseColorFactor":{factor:?}"#);
    let mut textures = String::new();
    if let Some((png, uv_set)) = image {
        let a = b.accessor(&floats(&[0.0; 8]), r#""componentType":5126,"type":"VEC2""#);
        attrs.push(format!(r#""TEXCOORD_0":{a}"#));
        let a = b.accessor(
            &floats(&[0.0, 1.0, 1.0, 1.0, 1.0, 0.0, 0.0, 0.0]),
            r#""componentType":5126,"type":"VEC2""#,
        );
        attrs.push(format!(r#""TEXCOORD_1":{a}"#));
        let v = b.view(png);
        material.push_str(&format!(
            r#","baseColorTexture":{{"index":0,"texCoord":{uv_set}}}"#
        ));
        textures = format!(
            r#","images":[{{"bufferView":{v},"mimeType":"image/png"}}],
"samplers":[{{"magFilter":9728,"minFilter":9728,"wrapS":33071,"wrapT":33071}}],
"textures":[{{"source":0,"sampler":0}}]"#
        );
    }
    let mut skin = String::new();
    let mut nodes = r#"{"mesh":0}"#.to_string();
    if skinned {
        let a = b.accessor(&[0u8; 16], r#""componentType":5121,"type":"VEC4""#);
        attrs.push(format!(r#""JOINTS_0":{a}"#));
        let a = b.accessor(
            &floats(&[1.0, 0.0, 0.0, 0.0].repeat(4)),
            r#""componentType":5126,"type":"VEC4""#,
        );
        attrs.push(format!(r#""WEIGHTS_0":{a}"#));
        nodes = r#"{"mesh":0,"skin":0},{}"#.to_string();
        skin = r#","skins":[{"joints":[1]}]"#.to_string();
    }
    let mut targets = String::new();
    let mut animations = String::new();
    if morph {
        let lift = [0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 1.0, 0.0];
        let t = b.accessor(&floats(&lift), r#""componentType":5126,"type":"VEC3""#);
        targets = format!(r#","targets":[{{"POSITION":{t}}}]"#);
        let v = b.view(&floats(&[0.0, 1.0]));
        b.accessors.push(format!(
            r#"{{"bufferView":{v},"count":2,"componentType":5126,"type":"SCALAR","min":[0],"max":[1]}}"#
        ));
        let input = b.accessors.len() - 1;
        let v = b.view(&floats(&[0.0, 1.0]));
        b.accessors.push(format!(
            r#"{{"bufferView":{v},"count":2,"componentType":5126,"type":"SCALAR"}}"#
        ));
        let output = b.accessors.len() - 1;
        animations = format!(
            r#","animations":[{{"name":"Grow","samplers":[{{"input":{input},"output":{output}}}],
"channels":[{{"sampler":0,"target":{{"node":0,"path":"weights"}}}}]}}]"#
        );
    }
    let indices: Vec<u8> = [0u16, 1, 2, 0, 2, 3]
        .iter()
        .flat_map(|i| i.to_le_bytes())
        .collect();
    let v = b.view(&indices);
    b.accessors.push(format!(
        r#"{{"bufferView":{v},"count":6,"componentType":5123,"type":"SCALAR"}}"#
    ));
    let json = format!(
        r#"{{"asset":{{"version":"2.0"}},"extensionsUsed":["KHR_materials_unlit"],
"scenes":[{{"nodes":[0]}}],"nodes":[{nodes}]{skin},
"meshes":[{{"primitives":[{{"attributes":{{{attrs}}},"indices":{i},"material":0{targets}}}]{weights}}}],
"materials":[{{"pbrMetallicRoughness":{{{material}}},"extensions":{{"KHR_materials_unlit":{{}}}}}}]{textures}{animations},
"accessors":[{accessors}],"bufferViews":[{views}],"buffers":[{{"byteLength":{len}}}]}}"#,
        attrs = attrs.join(","),
        i = b.accessors.len() - 1,
        weights = if morph { r#","weights":[0]"# } else { "" },
        accessors = b.accessors.join(","),
        views = b.views.join(","),
        len = b.bytes.len(),
    );
    glb(&json, &b.bytes)
}

/// `asset` seen from its front, unshadowed and unoccluded, drawn by `gpu`
/// into a `w`×`h` BGRA8 texture read back: framed on the sphere of `radius`
/// about the origin, or else on its bounds.
fn front_view<B: Device>(
    gpu: &mut B,
    asset: &ModelAsset,
    [w, h]: [u32; 2],
    radius: Option<f32>,
    morph: Option<f32>,
) -> Vec<u8> {
    use viso_gpu::{TextureDesc, TextureFormat};
    viso_render::scene3d::link_for(gpu);
    let mut r = Renderer::new(gpu, TextureFormat::Bgra8Unorm);
    r.set_surface_size([w as f32, h as f32], 1.0);
    let model = r.create_scene_model(gpu, asset);
    let mut pose = model.rig().rest_pose();
    if let Some(m) = morph {
        pose.weights.iter_mut().flatten().for_each(|w| *w = m);
    }
    let (lo, hi) = bounds(&model, &pose);
    let (centre, radius) = match radius {
        Some(r) => (Vec3::ZERO, r),
        None => ((lo + hi) * 0.5, (hi - lo).length() * 0.5),
    };
    let mut frame = SceneFrame::new();
    frame.camera = Camera {
        eye: centre + vec3(0.0, 0.0, radius * 2.2),
        target: centre,
        near: radius * 0.05,
        ..Camera::default()
    };
    frame.background = LinearStraight::new(0.2, 0.22, 0.26, 1.0);
    frame.lighting.direction = vec3(-0.4, 0.5, 1.0);
    frame.lighting.occlusion = AmbientOcclusion::NONE;
    frame.push_model(
        &model,
        &pose,
        &Mat4::IDENTITY,
        LinearStraight::new(1.0, 1.0, 1.0, 1.0),
    );
    r.swap_scene(SLOT, &mut frame);
    let rect = Rect {
        x: 0.0,
        y: 0.0,
        w: w as f32,
        h: h as f32,
    };
    let stream = [Primitive::Scene(SceneDraw {
        rect,
        slot: SLOT,
        revision: 1,
        mask: None,
    })];
    r.upload(gpu, &stream);
    let target = gpu.create_texture(&TextureDesc {
        width: w,
        height: h,
        format: TextureFormat::Bgra8Unorm,
        render_target: true,
        label: "model",
    });
    r.render_to_texture(gpu, target, [0.0, 0.0, 0.0, 1.0], [w as f32, h as f32]);
    gpu.read(target)
}

/// [`front_view`] of `asset`.
struct FrontView<'a> {
    asset: &'a ModelAsset,
    size: [u32; 2],
    radius: Option<f32>,
    morph: Option<f32>,
}

impl Draw for FrontView<'_> {
    fn draw<B: Device>(&self, gpu: &mut B) -> Vec<u8> {
        front_view(gpu, self.asset, self.size, self.radius, self.morph)
    }
}

/// `asset`'s front view on the CPU raster, and on each device here, which
/// must draw the same.
fn front_views(asset: &ModelAsset, size: [u32; 2], radius: Option<f32>, name: &str) -> Vec<u8> {
    front_views_morphed(asset, size, radius, None, name)
}

/// [`front_views`] with every morph target weight `morph`, when given.
fn front_views_morphed(
    asset: &ModelAsset,
    size: [u32; 2],
    radius: Option<f32>,
    morph: Option<f32>,
    name: &str,
) -> Vec<u8> {
    let view = FrontView {
        asset,
        size,
        radius,
        morph,
    };
    let cpu = view.draw(&mut CpuRaster::new());
    let mut shots = vec![("cpu", cpu.clone())];
    for (device, px) in on_devices(&view) {
        let off = differing(&cpu, &px, 3);
        shots.push((device, px));
        assert!(
            off * 100 < (size[0] * size[1]) as usize,
            "{name}: {off} pixels differ between the CPU raster and {device}"
        );
    }
    if let Some(dir) = std::env::var_os("VISO_SCENE_SHOTS") {
        std::fs::create_dir_all(&dir).unwrap();
        for (who, px) in shots {
            let png = viso_image::snapshot::Image::from_bgra8(size[0], size[1], &px).to_png();
            std::fs::write(
                std::path::Path::new(&dir).join(format!("{name}-{who}.png")),
                png,
            )
            .unwrap();
        }
    }
    cpu
}

/// The radius [`square`] is framed by.
const SQUARE: f32 = 1.42;

/// The color at `(x, y)` of a `w`-wide BGRA8 image.
fn rgb_at(px: &[u8], w: u32, x: u32, y: u32) -> [u8; 3] {
    let i = ((y * w + x) * 4) as usize;
    [px[i + 2], px[i + 1], px[i]]
}

#[test]
fn vertex_colors_multiply_the_base_color() {
    const S: [u32; 2] = [64, 64];
    let red = [255, 0, 0, 255];
    let blue = [0, 0, 255, 255];
    // The left corners red, the right ones blue; the factor halves red.
    for (skinned, name) in [(false, "model-colors"), (true, "model-colors-skinned")] {
        let bytes = square(
            [0.5, 1.0, 1.0, 1.0],
            Some([red, blue, blue, red]),
            None,
            skinned,
        );
        let asset = ModelAsset::decode_embedded(&bytes).unwrap();
        assert_eq!(
            asset.meshes[0].primitives[0].colors[1],
            [0.0, 0.0, 1.0, 1.0]
        );
        let px = front_views(&asset, S, Some(SQUARE), name);
        // Unlit into a linear target: half red at the left edge, blending
        // to blue at the right.
        let left = rgb_at(&px, S[0], 14, 32);
        let right = rgb_at(&px, S[0], 50, 32);
        assert!(
            (110..=128).contains(&left[0]) && left[1] == 0 && left[2] < 30,
            "{name} {left:?}"
        );
        assert!(
            right[2] > 220 && right[0] < 15 && right[1] == 0,
            "{name} {right:?}"
        );
    }
    // All white, the square needs no colors on the device and draws as
    // its factor.
    let white = [255; 4];
    let bytes = square([0.5, 1.0, 1.0, 1.0], Some([white; 4]), None, false);
    let asset = ModelAsset::decode_embedded(&bytes).unwrap();
    let px = front_views(&asset, S, Some(SQUARE), "model-white");
    assert_eq!(rgb_at(&px, S[0], 32, 32), [128, 255, 255]);
}

#[test]
fn a_map_reads_the_texture_coordinate_set_it_names() {
    const S: [u32; 2] = [64, 64];
    // Two texels: red on the left, green on the right.
    let png =
        viso_image::snapshot::Image::from_bgra8(2, 1, &[0, 0, 255, 255, 0, 255, 0, 255]).to_png();
    for (uv_set, skinned) in [(0, false), (1, false), (1, true)] {
        let bytes = square([1.0; 4], None, Some((&png, uv_set)), skinned);
        let asset = ModelAsset::decode_embedded(&bytes).unwrap();
        let name = format!("model-uv{uv_set}{}", if skinned { "-skinned" } else { "" });
        let px = front_views(&asset, S, Some(SQUARE), &name);
        let (left, right) = (rgb_at(&px, S[0], 20, 32), rgb_at(&px, S[0], 44, 32));
        assert_eq!(left, [255, 0, 0], "{name}");
        // The first set holds the corner's texel everywhere; the second
        // spans the image.
        let want = if uv_set == 1 {
            [0, 255, 0]
        } else {
            [255, 0, 0]
        };
        assert_eq!(right, want, "{name}");
    }
}

#[test]
fn a_nearest_texture_seen_from_afar_reads_its_base_level_on_every_device() {
    const S: [u32; 2] = [32, 32];
    // Columns a texel wide, red and blue in turn: its smaller levels purple.
    let n = 128u32;
    let mut bgra = Vec::new();
    for _ in 0..n {
        for x in 0..n {
            bgra.extend(if x % 2 == 0 {
                [0, 0, 255, 255]
            } else {
                [255, 0, 0, 255]
            });
        }
    }
    let png = viso_image::snapshot::Image::from_bgra8(n, n, &bgra).to_png();
    let asset =
        ModelAsset::decode_embedded(&square([1.0; 4], None, Some((&png, 1)), false)).unwrap();
    let px = front_views(&asset, S, Some(SQUARE), "model-nearest-far");
    let [r, g, b] = rgb_at(&px, S[0], S[0] / 2, S[1] / 2);
    assert!(
        g == 0 && (r == 0) != (b == 0),
        "a texel of its own, not a blend of them: {:?}",
        [r, g, b]
    );
}

#[test]
fn a_converted_models_texture_draws_as_its_picture_does() {
    use viso_image::codec::Effort;
    use viso_image::convert::{Plan, Quality, Sampler};
    const S: [u32; 2] = [64, 64];
    // 8×8: red on the left half, green on the right.
    let bgra: Vec<u8> = (0..64)
        .flat_map(|i| {
            if i % 8 < 4 {
                [0, 0, 255, 255]
            } else {
                [0, 255, 0, 255]
            }
        })
        .collect();
    let png = viso_image::snapshot::Image::from_bgra8(8, 8, &bgra).to_png();
    let bytes = square([1.0; 4], None, Some((&png, 1)), false);
    for sampler in [Sampler::Bc, Sampler::Astc, Sampler::Etc2] {
        let plan = Plan {
            sampler,
            quality: Quality::High,
            format: None,
            surface: None,
            effort: Effort::Fast,
        };
        let (converted, done) = viso_image::glb::convert_glb(&bytes, &plan).unwrap();
        assert_eq!((done.images, done.kept), (1, 0), "{sampler:?}");
        let asset = ModelAsset::decode_embedded(&converted).unwrap();
        let image = &asset.images[0];
        let encoded = image.encoded.as_ref().expect("converted");
        assert!(image.rgba.is_empty() && image.mips.is_empty());
        // 8, 4, 2, 1.
        assert_eq!(encoded.levels.len(), 4, "{sampler:?}");
        let name = format!("model-converted-{sampler:?}");
        let px = front_views(&asset, S, Some(SQUARE), &name);
        let near = |a: [u8; 3], b: [u8; 3]| a.iter().zip(b).all(|(x, y)| x.abs_diff(y) <= 24);
        let (left, right) = (rgb_at(&px, S[0], 20, 32), rgb_at(&px, S[0], 44, 32));
        assert!(near(left, [255, 0, 0]), "{name}: {left:?}");
        assert!(near(right, [0, 255, 0]), "{name}: {right:?}");
        // Converted again, it is the same file.
        assert_eq!(
            viso_image::glb::convert_glb(&bytes, &plan).unwrap().0,
            converted
        );
    }
    // A lossless build leaves it as written.
    let lossless = Plan {
        sampler: Sampler::Bc,
        quality: Quality::Lossless,
        format: None,
        surface: None,
        effort: Effort::Fast,
    };
    let (same, done) = viso_image::glb::convert_glb(&bytes, &lossless).unwrap();
    assert_eq!((same == bytes, done.images, done.kept), (true, 0, 1));
}

#[test]
fn a_quantized_models_mesh_draws_as_its_floats_do() {
    use viso_image::codec::Effort;
    use viso_image::convert::{Plan, Quality, Sampler};
    const S: [u32; 2] = [64, 64];
    let plan = Plan {
        sampler: Sampler::Bc,
        quality: Quality::High,
        format: None,
        surface: None,
        effort: Effort::Fast,
    };
    let colors = [
        [255, 0, 0, 255],
        [0, 255, 0, 255],
        [0, 0, 255, 255],
        [255, 255, 0, 255],
    ];
    let bytes = square([1.0; 4], Some(colors), None, false);
    let (converted, done) = viso_image::glb::convert_glb(&bytes, &plan).unwrap();
    // Its positions and normals; the colors are bytes already.
    assert_eq!((done.images, done.accessors), (0, 2));
    // Its binary chunk: 12 bytes a vertex of positions and normals in
    // place of 24.
    let bin = |b: &[u8]| {
        let json = u32::from_le_bytes(b[12..16].try_into().unwrap()) as usize;
        u32::from_le_bytes(b[20 + json..24 + json].try_into().unwrap()) as usize
    };
    assert!(
        bin(&converted) < bin(&bytes),
        "{} of {}",
        bin(&converted),
        bin(&bytes)
    );
    let floats = ModelAsset::decode_embedded(&bytes).unwrap();
    let asset = ModelAsset::decode_embedded(&converted).unwrap();
    let before = front_views(&floats, S, Some(SQUARE), "model-floats");
    let after = front_views(&asset, S, Some(SQUARE), "model-quantized");
    assert!(differing(&before, &after, 2) == 0, "it draws as it did");
    assert_eq!(
        viso_image::glb::convert_glb(&bytes, &plan).unwrap().0,
        converted
    );
    // A skinned mesh keeps its positions: its joints place them.
    let skinned = square([1.0; 4], None, None, true);
    let (_, done) = viso_image::glb::convert_glb(&skinned, &plan).unwrap();
    assert_eq!(done.accessors, 1);
}

/// Draws every model in `VISO_GLTF_SAMPLES` from its front on the CPU
/// raster and on the Metal device, which must agree, into PNGs under
/// `VISO_SCENE_SHOTS`; skipped without both.
#[test]
fn sample_models_draw_alike_on_every_device() {
    let (Some(dir), Some(_)) = (
        std::env::var_os("VISO_GLTF_SAMPLES"),
        std::env::var_os("VISO_SCENE_SHOTS"),
    ) else {
        return;
    };
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().and_then(|e| e.to_str()) != Some("glb") {
            continue;
        }
        let bytes = std::fs::read(&path).unwrap();
        let asset = ModelAsset::decode_embedded(&bytes).unwrap();
        let name = path.file_stem().unwrap().to_string_lossy().into_owned();
        front_views(&asset, [480, 360], None, &format!("front-{name}"));
        // Converted as a BC target's build converts it: its textures
        // encoded, its vertices quantized.
        let plan = viso_image::convert::Plan {
            sampler: viso_image::convert::Sampler::Bc,
            quality: viso_image::convert::Quality::High,
            format: None,
            surface: None,
            effort: viso_image::codec::Effort::Fast,
        };
        let (converted, done) = viso_image::glb::convert_glb(&bytes, &plan).unwrap();
        println!(
            "{name}: {} bytes of {}, {done:?}",
            converted.len(),
            bytes.len()
        );
        let asset = ModelAsset::decode_embedded(&converted).unwrap();
        front_views(&asset, [480, 360], None, &format!("front-{name}-converted"));
    }
}

/// A morph target's weights, at rest, animated and set, move the mesh's
/// vertices on every device, skinned or not; a converted model keeps them.
#[test]
fn a_morph_target_moves_the_vertices_by_its_weight() {
    use viso_render::scene3d::model::ChannelPath;
    const S: [u32; 2] = [64, 64];
    let bytes = square_with([1.0; 4], None, None, false, true);
    let asset = ModelAsset::decode_embedded(&bytes).unwrap();
    let p = &asset.meshes[0].primitives[0];
    assert_eq!(p.targets.len(), 1);
    assert_eq!(p.targets[0].positions[2], [0.0, 1.0, 0.0]);
    let rig = &asset.rig;
    assert_eq!(rig.morphs.len(), 1);
    assert_eq!(
        (rig.morphs[0].node, &rig.morphs[0].weights[..]),
        (0, &[0.0][..])
    );
    assert_eq!(rig.animations[0].channels[0].path, ChannelPath::Weights);
    let mut pose = rig.rest_pose();
    rig.animate(&mut pose, 0, 0.25, 1.0);
    assert!((pose.weights_of(rig, 0).unwrap()[0] - 0.25).abs() < 1e-6);
    rig.animate(&mut pose, 0, 1.0, 0.5);
    assert!((pose.weights[0][0] - 0.625).abs() < 1e-6, "half way to 1");

    // The topmost row the square covers at the middle column: higher by
    // the lift, framed on a radius of 2.2 about the origin.
    let top = |px: &[u8]| (0..S[1]).find(|&y| rgb_at(px, S[0], S[0] / 2, y)[0] > 200);
    let rest = front_views_morphed(&asset, S, Some(2.2), None, "morph-rest");
    let grown = front_views_morphed(&asset, S, Some(2.2), Some(1.0), "morph-grown");
    let (rest_top, grown_top) = (top(&rest).unwrap(), top(&grown).unwrap());
    assert!(rest_top > grown_top + 8, "{rest_top} {grown_top}");
    // A skinned square morphs alike, at rest and in its bind pose.
    let skinned =
        ModelAsset::decode_embedded(&square_with([1.0; 4], None, None, true, true)).unwrap();
    let posed = front_views_morphed(&skinned, S, Some(2.2), Some(1.0), "morph-skinned");
    assert_eq!(differing(&grown, &posed, 2), 0, "skinned as not");
    // The build's quantizer leaves the targets as they are.
    use viso_image::codec::Effort;
    use viso_image::convert::{Plan, Quality, Sampler};
    let plan = Plan {
        sampler: Sampler::Bc,
        quality: Quality::High,
        format: None,
        surface: None,
        effort: Effort::Fast,
    };
    let (converted, _) = viso_image::glb::convert_glb(&bytes, &plan).unwrap();
    let converted = ModelAsset::decode_embedded(&converted).unwrap();
    let again = front_views_morphed(&converted, S, Some(2.2), Some(1.0), "morph-converted");
    assert!(differing(&grown, &again, 2) == 0);
}

/// A unit sphere of `rings` rings and twice as many columns: its points
/// (its normals too) and triangles.
fn ball(rings: u32) -> (Vec<[f32; 3]>, Vec<u32>) {
    let cols = rings * 2;
    let mut points = Vec::new();
    for i in 0..=rings {
        let phi = core::f32::consts::PI * i as f32 / rings as f32;
        for j in 0..=cols {
            let theta = core::f32::consts::TAU * j as f32 / cols as f32;
            points.push([phi.sin() * theta.cos(), phi.cos(), phi.sin() * theta.sin()]);
        }
    }
    let mut indices = Vec::new();
    for i in 0..rings {
        for j in 0..cols {
            let a = i * (cols + 1) + j;
            let b = a + cols + 1;
            indices.extend([a, a + 1, b, a + 1, b + 1, b]);
        }
    }
    (points, indices)
}

#[test]
fn a_models_simpler_levels_draw_it_far_away() {
    let (points, indices) = ball(16);
    let mut asset = ModelAsset::decode_embedded(&triangle()).unwrap();
    let p = &mut asset.meshes[0].primitives[0];
    p.positions = points.clone();
    p.normals = points.clone();
    p.indices = indices.clone();
    p.bounds = ([-1.0; 3], [1.0; 3]);
    p.lods = lods(&points, &indices, 3)
        .into_iter()
        .map(|s| ModelLod {
            indices: s.indices,
            error: s.error,
        })
        .collect();
    assert!(p.lods.len() >= 2);
    // Through a file: the levels written as `MSFT_lod` and read back.
    let levelled = ModelAsset::decode_embedded(&asset.to_glb()).unwrap();
    assert_eq!(
        levelled.meshes[0].primitives[0].lods,
        asset.meshes[0].primitives[0].lods
    );
    let mut whole = levelled.clone();
    whole.meshes[0].primitives[0].lods.clear();
    let simpler = |asset: &ModelAsset| {
        let mut kit = Kit::new(64, 64);
        let model = kit.r.create_scene_model(&mut kit.gpu, asset);
        let pose = model.rig().rest_pose();
        let mut frame = SceneFrame::new();
        frame.camera = Camera {
            eye: vec3(0.0, 2.0, 60.0),
            target: vec3(0.0, 2.0, 0.0),
            ..Camera::default()
        };
        frame.lod_pixels = 1.0;
        frame.push_model(
            &model,
            &pose,
            &Mat4::IDENTITY,
            LinearStraight::new(1.0, 1.0, 1.0, 1.0),
        );
        let px = kit.present(&mut frame, 1);
        (px, kit.r.take_scene_stats().simpler)
    };
    let (far, levels) = simpler(&levelled);
    let (far_whole, none) = simpler(&whole);
    assert!(levels > 0 && none == 0, "{levels} {none}");
    assert!(differing(&far, &far_whole, 24) < 16);
}

/// A red triangle with a see-through green one before it.
fn panes() -> Vec<u8> {
    let json = br#"{"asset":{"version":"2.0"},"scenes":[{"nodes":[0,1]}],
"nodes":[{"mesh":0},{"mesh":1,"translation":[0.3,0.2,0.5]}],
"meshes":[{"primitives":[{"attributes":{"POSITION":0},"material":0}]},
{"primitives":[{"attributes":{"POSITION":0},"material":1}]}],
"materials":[{"pbrMetallicRoughness":{"baseColorFactor":[1,0,0,1]}},
{"pbrMetallicRoughness":{"baseColorFactor":[0,1,0,0.5]},"alphaMode":"BLEND"}],
"accessors":[{"bufferView":0,"componentType":5126,"count":3,"type":"VEC3"}],
"bufferViews":[{"buffer":0,"byteLength":36}],
"buffers":[{"byteLength":36,"uri":"data:application/octet-stream;base64,AACAvwAAgL8AAAAAAACAPwAAgL8AAAAAAAAAAAAAgD8AAAAA"}]}"#;
    json.to_vec()
}

#[test]
fn a_rigid_model_in_a_group_draws_what_it_draws_pushed() {
    use std::sync::Arc;
    use viso_render::scene3d::SceneGroup;
    let asset = ModelAsset::decode_embedded(&panes()).unwrap();
    let white = LinearStraight::new(1.0, 1.0, 1.0, 1.0);
    let place = Mat4::from_translation(vec3(0.0, 0.2, 0.0));
    let camera = |frame: &mut SceneFrame| {
        frame.camera = Camera {
            eye: vec3(0.0, 0.0, 4.0),
            target: Vec3::ZERO,
            ..Camera::default()
        };
        frame.lighting.direction = vec3(0.0, 0.0, 1.0);
    };
    let mut a = Kit::new(64, 64);
    let model = a.r.create_scene_model(&mut a.gpu, &asset);
    let pose = model.rig().rest_pose();
    let mut frame = SceneFrame::new();
    camera(&mut frame);
    frame.push_model(&model, &pose, &place, white);
    let expected = a.present(&mut frame, 1);

    let mut b = Kit::new(64, 64);
    let model = b.r.create_scene_model(&mut b.gpu, &asset);
    assert!(model.is_rigid(&pose));
    let mut group = SceneGroup::new();
    assert!(group.push_model(&model, &pose, &place, white));
    assert_eq!(group.instance_count(), 2);
    let group = Arc::new(group);
    let mut frame = SceneFrame::new();
    camera(&mut frame);
    frame.push_group(&group);
    let px = b.present(&mut frame, 1);
    // The green pane over the red one, and the red one alone.
    let rgb = |px: &[u8], x: u32, y: u32| {
        let i = ((y * 64 + x) * 4) as usize;
        [px[i + 2], px[i + 1], px[i]]
    };
    let over = rgb(&px, 32, 32);
    assert!(over[0] > 30 && over[1] > 30, "{over:?}");
    assert_eq!(differing(&px, &expected, 0), 0, "pixel for pixel");
}
