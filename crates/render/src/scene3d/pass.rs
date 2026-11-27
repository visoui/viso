//! A scene's own passes over its picture: a `.vs` brush program drawn over
//! the whole of it, in light past white before the glow, or in display
//! color after the curve and the grade.

use std::sync::Arc;

use viso_gpu::{
    BindGroupDesc, BindGroupId, Binding, BlendMode, BufferDesc, BufferId, BufferUsage, GpuBackend,
    PipelineId, ProgramCompiler, ProgramDesc, SamplerId, TextureFormat, TextureId,
};
use viso_shader::program::{EncodeError, FRAGMENT_ENTRY, ParamValue, VERTEX_ENTRY};

use crate::primitive::ProgramTextures;
use crate::program::BrushProgram;

/// Where in the post chain a [`ScenePass`] runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PassStage {
    /// On the picture's light, past white where the device renders half
    /// floats: after the resolve, the outlines, the depth of field and the
    /// motion blur, before the glow and the meter, which take what it
    /// leaves.
    Light,
    /// On the picture as it is shown, linear in `[0, 1]`: after the curve,
    /// the grade and the look, the last of the chain.
    Display,
}

/// A pass of a scene's own: `program`, a brush (a `.vs` `shader`), drawn
/// over the whole picture at `stage`, its texture parameter `picture`
/// bound to the picture as the chain has it there (`uv` running over the
/// picture's texels), what it returns the picture past it. Each pass is one
/// full-size draw; a frame's passes run in the order pushed within their
/// stage.
///
/// One that declares `texture history` reads in it what it returned the
/// last time its slot drew (nothing, transparent black, the first time and
/// after the picture's size changes): trails, echoes, a feedback blur. It
/// draws into a pair of its own the slot keeps, in turn, the picture past
/// it a copy of what it drew, one more full-size draw.
#[derive(Debug, Clone)]
pub struct ScenePass {
    pub program: Arc<BrushProgram>,
    /// Its parameters, as its layout encodes them
    /// ([`BrushLayout::encode`](crate::BrushLayout::encode)).
    pub params: Arc<[u8]>,
    /// The images its other texture parameters name; the picture's slot is
    /// ignored.
    pub textures: ProgramTextures,
    /// Which of its texture parameters the picture is bound to.
    pub picture: usize,
    /// Which of its texture parameters what it drew the last time is bound
    /// to, if any.
    pub history: Option<usize>,
    pub stage: PassStage,
    /// The seconds a program reading `time` sees.
    pub time: f32,
}

/// Why a program cannot be a [`ScenePass`].
#[derive(Debug, Clone, PartialEq)]
pub enum PassError {
    /// It declares no texture parameter named `picture`.
    NoPicture,
    /// Its parameters do not encode.
    Params(EncodeError),
}

impl std::fmt::Display for PassError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PassError::NoPicture => write!(f, "a scene pass declares `texture picture`"),
            PassError::Params(e) => write!(f, "a scene pass's parameters: {e:?}"),
        }
    }
}

impl std::error::Error for PassError {}

impl ScenePass {
    /// `program` at `stage`, its parameters `params` in its layout's order,
    /// the picture bound to its `picture` texture.
    pub fn new(
        program: Arc<BrushProgram>,
        params: &[ParamValue],
        stage: PassStage,
    ) -> Result<ScenePass, PassError> {
        let picture = program
            .layout
            .texture("picture")
            .ok_or(PassError::NoPicture)?;
        let history = program.layout.texture("history");
        let mut bytes = Vec::new();
        program
            .layout
            .encode(params, &mut bytes)
            .map_err(PassError::Params)?;
        Ok(ScenePass {
            program,
            params: bytes.into(),
            textures: [None; viso_gpu::program::PROGRAM_TEXTURES as usize],
            picture,
            history,
            stage,
            time: 0.0,
        })
    }
}

impl PartialEq for ScenePass {
    fn eq(&self, other: &ScenePass) -> bool {
        Arc::ptr_eq(&self.program, &other.program)
            && self.params == other.params
            && self.textures == other.textures
            && self.picture == other.picture
            && self.history == other.history
            && self.stage == other.stage
            && self.time == other.time
    }
}

/// The pipelines the lane's passes draw with, each a program built for a
/// target format, writing over what is there, and its samplers.
#[derive(Debug, Default)]
pub(crate) struct PassPipelines {
    entries: Vec<PassPipeline>,
    /// The fill counter entries are stamped with.
    fill: u64,
}

#[derive(Debug)]
struct PassPipeline {
    program: Arc<BrushProgram>,
    format: TextureFormat,
    /// `None` where the program has no code for the device or does not
    /// build: it is not tried again while kept.
    pipeline: Option<PipelineId>,
    samplers: Vec<SamplerId>,
    used: u64,
}

/// How many fills a pipeline no pass drew with is kept.
const IDLE_FILLS: u64 = 120;

impl PassPipelines {
    /// Starts a fill: pipelines idle long enough are let go.
    pub(crate) fn begin<B: GpuBackend>(&mut self, backend: &mut B) {
        self.fill += 1;
        let fill = self.fill;
        self.entries.retain(|e| {
            let keep = fill - e.used <= IDLE_FILLS;
            if !keep {
                if let Some(pipeline) = e.pipeline {
                    backend.destroy_pipeline(pipeline);
                }
                for &sampler in &e.samplers {
                    backend.destroy_sampler(sampler);
                }
            }
            keep
        });
    }

    /// The pipeline of `program` into `format`, and its samplers, built the
    /// first time; `None` where it has no code in the backend's language or
    /// does not build, which is tried once.
    pub(crate) fn get<B: GpuBackend>(
        &mut self,
        backend: &mut B,
        program: &Arc<BrushProgram>,
        format: TextureFormat,
    ) -> Option<(PipelineId, &[SamplerId])> {
        let fill = self.fill;
        let at = match self
            .entries
            .iter()
            .position(|e| Arc::ptr_eq(&e.program, program) && e.format == format)
        {
            Some(at) => at,
            None => {
                let compiled = program.code_for(backend.shader_lang()).and_then(|code| {
                    let desc = ProgramDesc {
                        label: &program.name,
                        code,
                        vertex_entry: VERTEX_ENTRY,
                        fragment_entry: FRAGMENT_ENTRY,
                        color_format: format,
                        blend: BlendMode::Replace,
                        abi: program.layout.abi(),
                    };
                    backend.program_compiler().compile(&desc).ok()
                });
                let pipeline = compiled.map(|c| backend.install_program(c));
                let samplers = match pipeline {
                    Some(_) => program
                        .layout
                        .samplers
                        .iter()
                        .map(|s| backend.create_sampler(s))
                        .collect(),
                    None => Vec::new(),
                };
                self.entries.push(PassPipeline {
                    program: program.clone(),
                    format,
                    pipeline,
                    samplers,
                    used: fill,
                });
                self.entries.len() - 1
            }
        };
        let e = &mut self.entries[at];
        e.used = fill;
        Some((e.pipeline?, &e.samplers))
    }
}

/// What one pass of a slot draws from: its instance, its bind groups by
/// what they bind (one for each history the chain writes, times each of
/// its own), and a pass reading its own history, the pair it draws into.
#[derive(Debug, Default)]
pub(crate) struct PassDraw {
    buffer: Option<(BufferId, usize)>,
    groups: Vec<(PassBinding, BindGroupId)>,
    pub(crate) own: Option<OwnHistory>,
}

/// The pair a pass reading its own history draws into, in turn: their
/// size and format, the part of them the scene covers, which it drew into
/// last, whether neither holds anything yet, and the group copying each
/// into the chain's target.
#[derive(Debug)]
pub(crate) struct OwnHistory {
    pub(crate) textures: [TextureId; 2],
    pub(crate) size: [u32; 2],
    pub(crate) format: TextureFormat,
    pub(crate) used: [u32; 2],
    pub(crate) last: usize,
    pub(crate) fresh: bool,
    pub(crate) copies: [Option<BindGroupId>; 2],
    /// The chain's frame and last block the copies were made through.
    pub(crate) copy_key: Option<(BufferId, BufferId)>,
}

/// The most bind groups a pass keeps: one for each of the chain's
/// histories and each of its own.
const PASS_GROUPS: usize = 4;

/// What a pass's group binds: each texture, then each sampler.
type PassBinding = (ProgramTextures, Vec<SamplerId>);

impl PassDraw {
    /// Writes `pass`'s instance over a target `size` texels large; its
    /// buffer.
    pub(crate) fn write<B: GpuBackend>(
        &mut self,
        backend: &mut B,
        pass: &ScenePass,
        size: [u32; 2],
    ) -> BufferId {
        let layout = &pass.program.layout;
        let mut instance = pass.params.to_vec();
        instance.resize(layout.stride as usize, 0);
        layout.place(&mut instance, [0.0, 0.0], [size[0] as f32, size[1] as f32]);
        let buffer = match self.buffer {
            Some((b, n)) if n >= instance.len() => b,
            other => {
                if let Some((b, _)) = other {
                    backend.destroy_buffer(b);
                }
                let b = backend.create_buffer(&BufferDesc {
                    size: instance.len().max(16),
                    usage: BufferUsage::INSTANCE | BufferUsage::CPU_WRITE,
                    label: "scene-pass",
                });
                self.buffer = Some((b, instance.len().max(16)));
                b
            }
        };
        backend.write_buffer(buffer, 0, &instance);
        buffer
    }

    /// The pair `pass` draws into when it reads its own history, made
    /// anew for a target of `size` in `format`, and holding nothing again
    /// when the scene covers `used` of it no longer.
    pub(crate) fn own_history<B: GpuBackend>(
        &mut self,
        backend: &mut B,
        size: [u32; 2],
        format: TextureFormat,
        used: [u32; 2],
    ) -> &mut OwnHistory {
        if self
            .own
            .as_ref()
            .is_some_and(|o| o.size != size || o.format != format)
        {
            let stale = self.own.take().expect("checked");
            stale.release(backend);
        }
        let own = self.own.get_or_insert_with(|| {
            let texture = |backend: &mut B| {
                backend.create_texture(&viso_gpu::TextureDesc {
                    width: size[0],
                    height: size[1],
                    format,
                    render_target: true,
                    label: "scene-pass-history",
                })
            };
            OwnHistory {
                textures: [texture(backend), texture(backend)],
                size,
                format,
                used,
                last: 1,
                fresh: true,
                copies: [None; 2],
                copy_key: None,
            }
        });
        if own.used != used {
            own.used = used;
            own.fresh = true;
        }
        own
    }

    /// The group binding `pass`'s textures, the picture `picture` and, for
    /// a pass reading its own history, `history` in their slots, and
    /// `samplers`: made the first time it binds them, the oldest let go
    /// past [`PASS_GROUPS`].
    pub(crate) fn group<B: GpuBackend>(
        &mut self,
        backend: &mut B,
        pass: &ScenePass,
        picture: TextureId,
        history: Option<TextureId>,
        samplers: &[SamplerId],
    ) -> Option<BindGroupId> {
        let layout = &pass.program.layout;
        let count = layout.textures.len();
        if count == 0 && samplers.is_empty() {
            return None;
        }
        let mut textures = pass.textures;
        textures[pass.picture] = Some(picture);
        if let (Some(at), Some(h)) = (pass.history, history) {
            textures[at] = Some(h);
        }
        let key = (textures, samplers.to_vec());
        if let Some((_, group)) = self.groups.iter().find(|(bound, _)| *bound == key) {
            return Some(*group);
        }
        // A texture it names is not there yet: nothing to draw.
        if textures[..count].iter().any(Option::is_none) {
            return None;
        }
        if self.groups.len() >= PASS_GROUPS {
            let (_, stale) = self.groups.remove(0);
            backend.destroy_bind_group(stale);
        }
        let bindings = textures[..count]
            .iter()
            .map(|t| Binding::Texture(t.expect("checked")))
            .chain(samplers.iter().map(|s| Binding::Sampler(*s)))
            .collect();
        let group = backend.create_bind_group(&BindGroupDesc {
            label: "scene-pass",
            bindings,
        });
        self.groups.push((key, group));
        Some(group)
    }

    pub(crate) fn release<B: GpuBackend>(self, backend: &mut B) {
        if let Some((b, _)) = self.buffer {
            backend.destroy_buffer(b);
        }
        for (_, group) in self.groups {
            backend.destroy_bind_group(group);
        }
        if let Some(own) = self.own {
            own.release(backend);
        }
    }
}

impl OwnHistory {
    pub(crate) fn release<B: GpuBackend>(self, backend: &mut B) {
        for group in self.copies.into_iter().flatten() {
            backend.destroy_bind_group(group);
        }
        for t in self.textures {
            backend.destroy_texture(t);
        }
    }
}
