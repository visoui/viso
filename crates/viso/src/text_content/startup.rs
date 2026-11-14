//! Packaged files a web build embedded as their startup subsets.
//!
//! A startup subset maps every character its file maps, to the same glyphs
//! with the same advances, but only the glyphs of the build's static text
//! have outlines. Text shapes and lays out once, with the subset: a glyph
//! it holds no outline for draws nothing ([`Fate::Awaiting`]) and asks for
//! the whole file, which the driver fetches; a glyph it holds that draws
//! nothing, a space, has no ink and asks for nothing. When it arrives it is served under
//! the same faces, so nothing is shaped or laid out again: the awaited
//! glyphs are rasterized, the paragraphs drawing them are redrawn, and every
//! glyph already in the atlas stays.

use std::collections::HashMap;
use std::sync::Arc;

use viso_text::font_manifest::AssetRef;
use viso_text::{FontFaceId, GlyphImageKind, PackagedFonts, inspect_face};

use super::{Fate, ParagraphSlot, TextShaper};
use crate::text_worker::ToWorker;

/// The startup subsets, and the faces read from each.
#[derive(Debug, Default)]
pub(super) struct StartupFiles {
    files: Vec<StartupFile>,
    /// The packaged face (its position in the table) each face a glyph
    /// without coverage came from was read from, if a startup subset's,
    /// worked out once per face.
    of_face: HashMap<FontFaceId, Option<usize>>,
    /// Slots drawing an awaited glyph, redrawn once its file arrives.
    waiters: Vec<ParagraphSlot>,
    /// Slots to redraw at the next pump: they waited for a file that
    /// arrived with nothing to rasterize for them.
    pub(super) redraw: Vec<ParagraphSlot>,
}

#[derive(Debug)]
struct StartupFile {
    index: u32,
    state: State,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    /// Nothing drew a glyph it lacks.
    Startup,
    /// A glyph it lacks drew; the driver has not been told.
    Wanted,
    /// The driver was told.
    Asked,
    /// The whole file is served.
    Whole,
}

impl StartupFiles {
    pub(super) fn of(fonts: &PackagedFonts) -> Self {
        Self {
            files: fonts
                .startup_files()
                .map(|(index, _)| StartupFile {
                    index,
                    state: State::Startup,
                })
                .collect(),
            ..Self::default()
        }
    }

    /// Whether a file still waits for its whole bytes.
    fn waiting(&self) -> bool {
        self.files.iter().any(|file| file.state != State::Whole)
    }

    fn file(&mut self, index: u32) -> Option<&mut StartupFile> {
        self.files.iter_mut().find(|file| file.index == index)
    }

    pub(super) fn wait(&mut self, at: ParagraphSlot) {
        if !self.waiters.contains(&at) {
            self.waiters.push(at);
        }
    }
}

impl TextShaper {
    /// Whether `glyph` of `face`, which drew no coverage, waits for a whole
    /// file: `face` is read from a startup subset that has no outline for it
    /// and whose whole file has not arrived. The file is wanted from now on.
    pub(super) fn awaits_whole_file(&mut self, face: FontFaceId, glyph: u16) -> bool {
        if !self.startup.waiting() {
            return false;
        }
        let packaged = match self.startup.of_face.get(&face) {
            Some(&packaged) => packaged,
            None => {
                let packaged = self.startup_face_of(face);
                self.startup.of_face.insert(face, packaged);
                packaged
            }
        };
        let Some(packaged) = packaged.map(|at| &self.packaged.faces()[at]) else {
            return false;
        };
        if packaged.outlines(glyph) {
            return false;
        }
        let Some(file) = self.startup.file(packaged.file_index) else {
            return false;
        };
        match file.state {
            State::Whole => false,
            State::Startup => {
                file.state = State::Wanted;
                true
            }
            State::Wanted | State::Asked => true,
        }
    }

    /// The startup subset `face` is read from, compared whole only where the
    /// lengths agree.
    fn startup_face_of(&self, face: FontFaceId) -> Option<usize> {
        let data = self.face_data(face)?;
        self.packaged.faces().iter().position(|packaged| {
            !packaged.full.is_empty()
                && packaged.face_index == data.index
                && *packaged.bytes == *data.bytes
        })
    }

    /// Push every startup file a glyph waits for and the driver was not told
    /// of yet onto `wanted`.
    pub(crate) fn take_wanted_files(&mut self, wanted: &mut Vec<u32>) {
        for file in &mut self.startup.files {
            if file.state == State::Wanted {
                file.state = State::Asked;
                wanted.push(file.index);
            }
        }
    }

    /// Whether packaged file `index` is a startup subset still waiting for
    /// its whole bytes.
    pub(crate) fn wants_whole_file(&self, index: u32) -> bool {
        self.startup
            .files
            .iter()
            .any(|file| file.index == index && file.state != State::Whole)
    }

    /// Serve `bytes`, the whole of packaged file `index`, in place of its
    /// startup subset, under the same faces: the glyphs that waited for it
    /// are rasterized and the paragraphs drawing them redrawn once they are.
    /// `false`, changing nothing, when `index` is no startup subset waiting
    /// or `bytes` is not its face.
    pub(crate) fn serve_whole_file(&mut self, index: u32, bytes: &Arc<[u8]>) -> bool {
        if !self.wants_whole_file(index) {
            return false;
        }
        let Some(startup) = self
            .packaged
            .faces()
            .iter()
            .find(|face| face.file_index == index)
        else {
            return false;
        };
        if inspect_face(bytes, startup.face_index).is_none() {
            return false;
        }
        if let Some(file) = self.startup.file(index) {
            file.state = State::Whole;
        }
        let faces = self.packaged.faces();
        self.startup
            .of_face
            .retain(|_, at| at.is_none_or(|at| faces[at].file_index != index));
        let asset = AssetRef(PackagedFonts::ASSET_BASE | index);
        let mut refilled = self.resolver.refill_asset(asset, bytes);
        for face in self.fallback.refill(startup.bytes, bytes) {
            if !refilled.contains(&face) {
                refilled.push(face);
            }
        }
        self.replaced.replace(index, Arc::clone(bytes));
        for &face in &refilled {
            if !self.worker_faces.contains(&face) {
                continue;
            }
            let Some(data) = self.face_data(face) else {
                continue;
            };
            // The startup subset's baked glyphs are the whole file's too.
            let baked = data
                .variations
                .is_default()
                .then(|| self.packaged.baked_of(index, data.index))
                .flatten();
            self.outbox.push(ToWorker::Face { face, data, baked });
        }
        let mut awaited = Vec::new();
        self.fate.retain(|key, fate| {
            if *fate != Fate::Awaiting || !refilled.contains(&key.face) {
                return true;
            }
            awaited.push(*key);
            false
        });
        // A field is asked for again when its run is redrawn.
        let mut rastered = false;
        for key in awaited {
            if key.kind == GlyphImageKind::MaskA8 {
                self.request_raster(key);
                rastered = true;
            }
        }
        for at in std::mem::take(&mut self.startup.waiters) {
            if rastered {
                self.wait_for_raster(at);
            } else {
                self.startup.redraw.push(at);
            }
        }
        true
    }
}
