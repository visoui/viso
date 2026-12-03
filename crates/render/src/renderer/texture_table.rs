//! Texture tables: where the backend makes them
//! ([`viso_gpu::Caps::bindless_texture_slots`]), every image drawn through
//! one sampler samples its texture out of one table, each instance naming
//! its entry, so images of a thousand textures draw as one draw rather than
//! a thousand. A texture takes an entry the first time it is drawn and keeps
//! it until it is released; an entry a released texture held is filled again
//! only once every frame that could still read it has finished.

use viso_gpu::{BindGroupId, GpuBackend, PipelineId, SamplerId, TEXTURE_TABLE_SLOTS, TextureId};

/// Frames a backend keeps in flight at most: a freed entry waits this many
/// encodes before it names another texture.
const IN_FLIGHT: u64 = 3;

/// The renderer's texture tables and the program that draws through them.
#[derive(Default)]
pub(super) struct TextureTables {
    /// The image program reading a table; `None` where the backend has none.
    pipeline: Option<PipelineId>,
    tables: Vec<Table>,
    /// Frames encoded so far, the clock a freed entry waits on.
    encodes: u64,
}

/// One sampler's table.
struct Table {
    sampler: SamplerId,
    group: BindGroupId,
    /// Per texture slot index, the entry its texture holds, plus one; `0`
    /// for none.
    entry_of: Vec<u32>,
    /// Per entry, the texture it names.
    named: Vec<Option<TextureId>>,
    /// Entries free to name a texture now.
    free: Vec<u32>,
    /// Entries freed, with the encode count they were freed at.
    cooling: Vec<(u32, u64)>,
}

impl TextureTables {
    /// Tables drawn by `pipeline`, the backend's table image program.
    pub(super) fn new(pipeline: Option<PipelineId>) -> TextureTables {
        TextureTables {
            pipeline,
            ..TextureTables::default()
        }
    }

    /// The program a draw binding `group` runs, when `group` is a table.
    pub(super) fn pipeline_for(&self, group: BindGroupId) -> Option<PipelineId> {
        self.pipeline
            .filter(|_| self.tables.iter().any(|t| t.group == group))
    }

    /// The table `texture` sampled through `sampler` draws from and its
    /// entry there, given one first if it has none; `None` where there are
    /// no tables, or a full one.
    pub(super) fn entry<B: GpuBackend>(
        &mut self,
        backend: &mut B,
        texture: TextureId,
        sampler: SamplerId,
    ) -> Option<(BindGroupId, u32)> {
        self.pipeline?;
        let at = match self.tables.iter().position(|t| t.sampler == sampler) {
            Some(at) => at,
            None => {
                let Some(group) = backend.create_texture_table(sampler) else {
                    self.pipeline = None;
                    return None;
                };
                self.tables.push(Table {
                    sampler,
                    group,
                    entry_of: Vec::new(),
                    named: Vec::new(),
                    free: Vec::new(),
                    cooling: Vec::new(),
                });
                self.tables.len() - 1
            }
        };
        let encodes = self.encodes;
        let t = &mut self.tables[at];
        let index = texture.index as usize;
        if let Some(&e) = t.entry_of.get(index)
            && e > 0
            && t.named[e as usize - 1] == Some(texture)
        {
            return Some((t.group, e - 1));
        }
        // An entry freed long enough ago that no frame in flight reads it.
        let mut cooled = 0;
        while cooled < t.cooling.len() {
            if encodes >= t.cooling[cooled].1 + IN_FLIGHT {
                let (entry, _) = t.cooling.swap_remove(cooled);
                t.free.push(entry);
            } else {
                cooled += 1;
            }
        }
        let entry = match t.free.pop() {
            Some(entry) => entry,
            None if (t.named.len() as u32) < TEXTURE_TABLE_SLOTS => {
                t.named.push(None);
                t.named.len() as u32 - 1
            }
            None => return None,
        };
        backend.set_table_texture(t.group, entry, Some(texture));
        t.named[entry as usize] = Some(texture);
        if t.entry_of.len() <= index {
            t.entry_of.resize(index + 1, 0);
        }
        t.entry_of[index] = entry + 1;
        Some((t.group, entry))
    }

    /// The entry `texture` holds in the table of `sampler`, if it holds one.
    pub(super) fn held(&self, texture: TextureId, sampler: SamplerId) -> Option<u32> {
        let t = self.tables.iter().find(|t| t.sampler == sampler)?;
        let e = *t.entry_of.get(texture.index as usize)?;
        (e > 0 && t.named[e as usize - 1] == Some(texture)).then(|| e - 1)
    }

    /// Free the entries `texture` holds.
    pub(super) fn release<B: GpuBackend>(&mut self, backend: &mut B, texture: TextureId) {
        let encodes = self.encodes;
        for t in &mut self.tables {
            let index = texture.index as usize;
            let Some(&e) = t.entry_of.get(index) else {
                continue;
            };
            if e == 0 || t.named[e as usize - 1] != Some(texture) {
                continue;
            }
            let entry = e - 1;
            backend.set_table_texture(t.group, entry, None);
            t.named[entry as usize] = None;
            t.entry_of[index] = 0;
            t.cooling.push((entry, encodes));
        }
    }

    /// The texture entry `entry` of table `group` names; `None` when
    /// `group` is no table.
    pub(super) fn texture(&self, group: BindGroupId, entry: u32) -> Option<TextureId> {
        let t = self.tables.iter().find(|t| t.group == group)?;
        *t.named.get(entry as usize)?
    }

    /// Whether `group` is a table.
    pub(super) fn is_table(&self, group: BindGroupId) -> bool {
        self.tables.iter().any(|t| t.group == group)
    }

    /// A frame was encoded.
    pub(super) fn encoded(&mut self) {
        self.encodes += 1;
    }
}
