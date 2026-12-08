//! The output encode of a surface whose format cannot encode.
//!
//! A frame is blended in linear light and stored sRGB-encoded (Rendering
//! §5.4): an `*Srgb` attachment encodes as it is written. A surface without
//! such a format — a GLES window where EGL offers no sRGB colorspace, an
//! `Rgb565Unorm` panel, any unorm surface a backend reports — would store
//! the linear values as they are, every color darker than authored. For such
//! a surface the renderer draws the frame into a working target of the
//! surface's sRGB format, retained across frames, and one last pass samples
//! it and writes the encoding into the surface (the OutputEncode built-in),
//! dithered by one step on a panel narrower than 8 bits. The transfer
//! function is thus applied exactly once, by that pass.
//!
//! The working target always holds the last frame, so a partial redraw
//! redraws into it only what changed; the encode pass then writes it whole,
//! whatever the drawable held.
//!
//! A surface that encodes itself but whose drawable comes back with nothing
//! (`Caps::keeps_frames` false: a Metal drawable, a WebGPU canvas texture)
//! keeps a working target of its own format the same way, for the frames
//! damaged in part: they redraw what changed there and the last pass copies
//! it in as sampled. A frame damaged whole draws straight into the drawable
//! and leaves the working target behind; after [`KEPT_IDLE_FRAMES`] such
//! frames in a row, or on a memory warning, the target is let go, and the
//! next frame damaged in part makes it again and draws it whole.

use viso_gpu::backend::{DrawCommand, Geometry, LoadOp, RenderPass, RenderTarget};
use viso_gpu::{
    BindGroupDesc, BindGroupId, Binding, BufferDesc, BufferId, BufferUsage, ColorSpace, GpuBackend,
    PipelineDesc, PipelineId, SamplerId, TextureDesc, TextureFormat, TextureId,
};
use viso_math::Affine2;
use viso_shader::{PipelineFamily, standard_manifest};

use super::view_uniforms;
use crate::primitive::OutputEncodeInstance;
use crate::scene::key::pod_bytes;

/// The working format a renderer for a surface of `format` in `space` draws
/// in, when the surface cannot encode: its sRGB variant, or for an
/// `Rgb565Unorm` panel the backend does not encode (`encodes_packed`) the
/// narrowest sRGB format with alpha. `None` for a surface that encodes
/// itself, or whose space has no sRGB transfer (an extended-range target is
/// linear).
pub(super) fn working_format(
    format: TextureFormat,
    space: ColorSpace,
    encodes_packed: bool,
) -> Option<TextureFormat> {
    if !matches!(space, ColorSpace::Srgb | ColorSpace::DisplayP3) || format.is_srgb() {
        return None;
    }
    match format {
        TextureFormat::Rgb565Unorm if !encodes_packed => Some(TextureFormat::Bgra8UnormSrgb),
        format => format.srgb(),
    }
}

/// What a renderer draws a frame into before its surface: the working
/// target's format, and whether the last pass encodes it or copies it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Working {
    pub format: TextureFormat,
    pub encode: bool,
    /// What the last pass scales linear light by: `1`, or an extended
    /// surface's SDR white where it is stored above 1. Every frame draws
    /// into the working target when it is not `1`.
    pub gain: f32,
    /// Whether the last pass writes extended sRGB's encoding, unclamped.
    pub extended: bool,
}

impl Working {
    /// The working target a surface of `format` in `space` needs: the one
    /// [`working_format`] names, encoded by the last pass; else, where the
    /// drawable keeps no frame (`keeps_frames` false), one of the surface's
    /// own format, copied in.
    ///
    /// An extended surface whose SDR white is stored at `white` above 1
    /// (scRGB) draws every frame there, and the last pass scales it.
    pub(super) fn for_surface(
        format: TextureFormat,
        space: ColorSpace,
        encodes_packed: bool,
        keeps_frames: bool,
        white: f32,
    ) -> Option<Working> {
        let extended = space.domain() == viso_gpu::ColorDomain::Hdr;
        // Extended sRGB stores the encoding: every frame is drawn linear and
        // the last pass encodes it, past `[0, 1]` too.
        if space == ColorSpace::ExtendedSrgb {
            return Some(Working {
                format,
                encode: true,
                gain: white,
                extended: true,
            });
        }
        match working_format(format, space, encodes_packed) {
            Some(format) => Some(Working {
                format,
                encode: true,
                gain: 1.0,
                extended: false,
            }),
            None if extended && white != 1.0 => Some(Working {
                format,
                encode: false,
                gain: white,
                extended: false,
            }),
            None if !keeps_frames => Some(Working {
                format,
                encode: false,
                gain: 1.0,
                extended: false,
            }),
            None => None,
        }
    }
}

/// Frames in a row presented straight into the drawable after which a
/// working target that is copied in is let go: a window no longer redrawn in
/// part holds no surface-sized texture for it.
pub(super) const KEPT_IDLE_FRAMES: u32 = 240;

/// The working target and the pass that encodes it into the surface.
pub(super) struct OutputEncode {
    pipeline: PipelineId,
    sampler: SamplerId,
    format: TextureFormat,
    /// Whether the last pass encodes (else it copies a kept frame).
    encode: bool,
    /// What the last pass scales linear light by.
    gain: f32,
    /// Whether the encoding is extended sRGB's, unclamped.
    extended: bool,
    dither: f32,
    instance: BufferId,
    work: Option<Work>,
    /// Frames presented in a row without the working target, when it is
    /// copied in.
    idle: u32,
}

/// The working target at one size.
struct Work {
    texture: TextureId,
    bind_group: BindGroupId,
    size: [u32; 2],
    /// Whether it holds the frame last presented.
    current: bool,
}

impl OutputEncode {
    /// The last pass into a surface of `surface`, from a working target of
    /// `working`, sampled through `sampler`.
    pub(super) fn new<B: GpuBackend>(
        backend: &mut B,
        surface: TextureFormat,
        working: Working,
        sampler: SamplerId,
    ) -> OutputEncode {
        let entry = standard_manifest()
            .entry(PipelineFamily::OutputEncode)
            .expect("the standard manifest has the output encode");
        let pipeline = backend
            .create_pipeline(
                &PipelineDesc {
                    label: "output-encode",
                    builtin: entry.builtin,
                    variant: entry.variant.packed(),
                    code: super::builtin_code::<B>(entry, backend.shader_lang()),
                    vertex_entry: entry.vertex_entry,
                    fragment_entry: entry.fragment_entry,
                    color_format: surface,
                    depth: None,
                    cull: viso_gpu::CullMode::None,
                    blend: entry.blend,
                    instance_schema: entry.schema,
                },
                &OutputEncodeInstance::LAYOUT,
            )
            .expect("OutputEncodeInstance layout matches the output-encode shader schema");
        let instance = backend.create_buffer(&BufferDesc {
            size: size_of::<OutputEncodeInstance>(),
            usage: BufferUsage::INSTANCE | BufferUsage::CPU_WRITE,
            label: "output-encode",
        });
        OutputEncode {
            pipeline,
            sampler,
            format: working.format,
            encode: working.encode,
            gain: working.gain,
            extended: working.extended,
            // A 5-bit channel's step; an 8-bit surface's quantization is the
            // one an sRGB attachment would make.
            dither: if surface == TextureFormat::Rgb565Unorm {
                1.0 / 31.0
            } else {
                0.0
            },
            instance,
            work: None,
            idle: 0,
        }
    }

    /// Whether every frame draws into the working target and the last pass
    /// encodes it; else only a frame damaged in part draws there, and the last
    /// pass copies it.
    pub(super) fn encodes(&self) -> bool {
        self.encode || self.gain != 1.0
    }

    /// Marks what the working target holds as not presented: a frame drawn
    /// into it that went elsewhere, or one drawn past it.
    pub(super) fn forget(&mut self) {
        if let Some(work) = &mut self.work {
            work.current = false;
        }
    }

    /// A frame was presented, through the working target when `kept`; one
    /// copied in is let go after [`KEPT_IDLE_FRAMES`] frames in a row
    /// without it.
    pub(super) fn presented<B: GpuBackend>(&mut self, backend: &mut B, kept: bool) {
        if self.encodes() || kept {
            self.idle = 0;
            return;
        }
        self.idle = self.idle.saturating_add(1);
        if self.idle >= KEPT_IDLE_FRAMES {
            self.release(backend);
        }
    }

    /// Lets a working target that is copied in go, returning the bytes it
    /// held; one every frame encodes through is kept.
    pub(super) fn release<B: GpuBackend>(&mut self, backend: &mut B) -> usize {
        if self.encodes() {
            return 0;
        }
        let Some(work) = self.work.take() else {
            return 0;
        };
        backend.destroy_bind_group(work.bind_group);
        backend.destroy_texture(work.texture);
        work.size[0] as usize * work.size[1] as usize * self.format.bytes_per_texel()
    }

    /// How many presents ago the frame the working target holds at `size`
    /// physical pixels was presented, as [`GpuBackend::frame_age`] counts: `1`
    /// when it holds the last one, `0` when it is yet to be made, of another
    /// size, or holds a frame that was not presented.
    pub(super) fn age(&self, size: [u32; 2]) -> u32 {
        let size = [size[0].max(1), size[1].max(1)];
        u32::from(
            self.work
                .as_ref()
                .is_some_and(|w| w.size == size && w.current),
        )
    }

    /// The working target of `size` physical pixels a frame to be presented
    /// draws into, made anew when the size changed.
    pub(super) fn target<B: GpuBackend>(&mut self, backend: &mut B, size: [u32; 2]) -> TextureId {
        let size = [size[0].max(1), size[1].max(1)];
        if let Some(work) = self.work.as_mut().filter(|w| w.size == size) {
            work.current = true;
            return work.texture;
        }
        if let Some(old) = self.work.take() {
            backend.destroy_bind_group(old.bind_group);
            backend.destroy_texture(old.texture);
        }
        let texture = backend.create_texture(&TextureDesc {
            width: size[0],
            height: size[1],
            format: self.format,
            render_target: true,
            label: "output-working",
        });
        let bind_group = backend.create_bind_group(&BindGroupDesc {
            label: "output-working",
            bindings: vec![Binding::Texture(texture), Binding::Sampler(self.sampler)],
        });
        self.work = Some(Work {
            texture,
            bind_group,
            size,
            current: true,
        });
        texture
    }

    /// The pass writing the working target's encoding into `into`, a target
    /// of its size. It is laid out in physical pixels, so the dither steps
    /// per pixel.
    pub(super) fn push<B: GpuBackend>(
        &self,
        backend: &mut B,
        commands: &mut Vec<DrawCommand>,
        passes: &mut Vec<RenderPass>,
        into: RenderTarget,
    ) {
        let Some(work) = &self.work else {
            return;
        };
        let viewport = [work.size[0] as f32, work.size[1] as f32];
        let instance = OutputEncodeInstance {
            rect_pos: [0.0, 0.0],
            rect_size: viewport,
            uv_pos: [0.0, 0.0],
            uv_size: [1.0, 1.0],
            dither: self.dither,
            encode: match (self.encode, self.extended) {
                (false, _) => 0.0,
                (true, false) => 1.0,
                (true, true) => 2.0,
            },
            gain: self.gain,
        };
        backend.write_buffer(self.instance, 0, pod_bytes(&[instance]));
        let first_command = commands.len() as u32;
        commands.push(DrawCommand {
            pipeline: self.pipeline,
            bind_group: Some(work.bind_group),
            geometry: Geometry::Generated { count: 1 },
            instance_buffer: self.instance,
            instance_offset: 0,
            uniforms: view_uniforms(viewport, [1.0; 2], Affine2::IDENTITY, [None; 2]),
            scissor: None,
        });
        passes.push(RenderPass {
            target: into,
            load: LoadOp::Clear([0.0; 4]),
            depth: None,
            first_command,
            command_count: 1,
        });
    }
}
