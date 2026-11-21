//! A node drawn through a program: the node and its subtree drawn offscreen
//! as one layer, then a brush program painting their box back, reading what
//! they drew as its one texture. A paint hook for text, paths, SVG or any
//! subtree — recoloring a run per pixel, distorting it, outlining it — and a
//! brush's second pass over what an earlier one drew.
//!
//! The program samples the layer at the `uv` its box hands it, and is
//! handed the box the subtree reaches (which a pooled target may extend
//! past its content: what it reads there is clear). It declares exactly one
//! texture, the layer; its parameters are its own. The table is cold: one
//! entry for each node with a program, in slot order.

use std::sync::Arc;

use crate::component::NodeStore;
use crate::dirty::DirtyClass;
use crate::node::NodeId;
use crate::shader::BrushProgram;
use viso_render::ProgramSlot;

/// The program a node is drawn through and its parameters.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct PaintProgram {
    pub(crate) program: ProgramSlot,
    pub(crate) params: Arc<[u8]>,
}

/// The nodes drawn through a program, in slot order.
#[derive(Debug, Default)]
pub(crate) struct PaintPrograms {
    entries: Vec<(u32, PaintProgram)>,
}

impl PaintPrograms {
    pub(crate) fn clear(&mut self) {
        self.entries.clear();
    }

    fn find(&self, index: u32) -> Result<usize, usize> {
        self.entries.binary_search_by_key(&index, |e| e.0)
    }

    #[inline]
    pub(crate) fn get(&self, index: u32) -> Option<&PaintProgram> {
        if self.entries.is_empty() {
            return None;
        }
        self.find(index).ok().map(|at| &self.entries[at].1)
    }

    fn take(&mut self, index: u32) -> Option<PaintProgram> {
        let at = self.find(index).ok()?;
        Some(self.entries.remove(at).1)
    }
}

impl NodeStore {
    /// Draws node `id` and its subtree through `program` with `params` (its
    /// instance bytes, as its layout encodes them): drawn offscreen, the
    /// program paints their box sampling what they drew as its one texture.
    /// A program whose layout samples other than one texture, or bytes that
    /// are not its instance, leave it drawn as it is. Repaints it; a
    /// live-guarded write.
    pub fn set_paint_program(
        &mut self,
        id: NodeId,
        program: &Arc<BrushProgram>,
        params: Arc<[u8]>,
    ) {
        if !self.arena().is_live(id) {
            return;
        }
        let slot = self.shaders.take(program);
        self.leave_paint_program(id);
        let index = id.index();
        let at = self.paint_programs.find(index).unwrap_err();
        self.paint_programs.entries.insert(
            at,
            (
                index,
                PaintProgram {
                    program: slot,
                    params,
                },
            ),
        );
        self.mark_dirty(id, DirtyClass::PAINT);
    }

    /// Replaces the parameters of the program node `id` is drawn through,
    /// repainting it; nothing for a node drawn through none.
    pub fn set_paint_program_params(&mut self, id: NodeId, params: Arc<[u8]>) {
        if !self.arena().is_live(id) {
            return;
        }
        let index = id.index();
        let Ok(at) = self.paint_programs.find(index) else {
            return;
        };
        let entry = &mut self.paint_programs.entries[at].1;
        if entry.params != params {
            entry.params = params;
            self.mark_dirty(id, DirtyClass::PAINT);
        }
    }

    /// Draws node `id` as it is again, through no program.
    pub fn clear_paint_program(&mut self, id: NodeId) {
        if !self.arena().is_live(id) || self.paint_programs.get(id.index()).is_none() {
            return;
        }
        self.leave_paint_program(id);
        self.mark_dirty(id, DirtyClass::PAINT);
    }

    /// The program node `id` is drawn through.
    pub(crate) fn paint_program(&self, id: NodeId) -> Option<&PaintProgram> {
        self.paint_programs.get(id.index())
    }

    /// Lets go of the program slot `id` was drawn through, freed or
    /// replaced.
    pub(crate) fn leave_paint_program(&mut self, id: NodeId) {
        if let Some(p) = self.paint_programs.take(id.index()) {
            self.shaders.leave(p.program);
        }
    }
}
