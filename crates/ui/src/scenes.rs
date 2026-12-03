//! The 3D scenes a node store's nodes show, by slot.
//!
//! A node whose content is [`Content::Scene`](crate::content::Content::Scene)
//! owns one slot here: the [`SceneFrame`] it shows, the revision of that
//! frame, and whatever state its filler keeps beside it. Whoever draws the
//! scene — a game session filling its viewports after its frame, or app code
//! — writes the frame and [`commit`](SceneSlots::commit)s it; the store then
//! marks the node `PAINT` with the new revision, and the facade hands each
//! committed frame to the window's renderer
//! ([`Renderer::swap_scene`](viso_render::Renderer::swap_scene)), getting the
//! renderer's previous frame back in its place. A commit therefore hands a
//! frame over whole: refill the frame completely before the next commit.
//!
//! A node taking other content, or freed, lets go of its slot; the facade
//! releases the renderer's side of it.
//!
//! A slot's filler draws glTF models with
//! [`NodeStore::scene_model`](crate::component::NodeStore::scene_model), or,
//! filling from a frame client, with its target's [`SceneModels`]: the
//! slot's node holds each model it asks for in the store's asset table, which
//! the facade decodes and uploads into the window's renderer, for as long as
//! the node shows the scene and its fills draw the model: a fill that
//! reports a change names every model it draws, and its node lets go of the
//! others, which the table sweeps under its budget.
//!
//! A fill also writes the labels shown over its scene ([`SceneLabel`]): text
//! centred where its frame's camera sees a world point, drawn by text nodes
//! its node lends the slot ([`SceneSlots::set_label_nodes`]), each moved
//! there by a translate after the fill, so a label follows what it names in
//! the frame it is drawn and shapes again only when its text, size or color
//! changes. A label behind the camera or off the scene hides.
//!
//! And it writes the flat drawing over its scene ([`SceneOverlay`]):
//! sprites, tiles, a light map, in a space centred on the node's box and
//! scaled with its height, so an orthographic camera's world maps onto it
//! the same way at every size. Its images sample textures the slot's node
//! holds as it holds models ([`SceneModels::texture`]).
//!
//! What the renderer makes for a fill to draw with beside models — a
//! material, a particle look, a river, a terrain, a splat cloud — a fill asks
//! for by what it is ([`SceneModels::look`]): the window keeps one of each
//! look its slots draw with, made by the facade before the frames are handed
//! over and released once no slot's fill draws with it.

use std::any::Any;
use std::sync::Arc;

pub use viso_render::SceneSlot;
pub use viso_render::scene3d::{SceneFrame, SceneModel};

use crate::NodeId;
use crate::asset::{Asset, AssetTable};
use crate::node::NodeArena;
use viso_render::asset::ResourceId;
use viso_render::scene3d::{Material, MaterialId, Particles, River, SceneMesh, Splats, Terrain};
use viso_render::{Primitive, Rect, Rgba, TextureId};

struct Entry {
    node: NodeId,
    frame: SceneFrame,
    revision: u64,
    /// Committed since the renderer last took the frame.
    unsent: bool,
    /// Not filled since the slot was taken or reset.
    fresh: bool,
    state: Option<Box<dyn Any>>,
    /// The models its node holds in the asset table.
    models: Vec<ResourceId>,
    /// The models a fill asked for that its node does not hold yet.
    asked: Vec<Asset>,
    /// The models the last fill asked for.
    used: Vec<ResourceId>,
    /// The models a fill no longer drew, for its node to let go of.
    dropped: Vec<ResourceId>,
    /// The looks its fills draw with, and those the last fill asked for,
    /// by their place in the window's table.
    looks: Vec<u32>,
    used_looks: Vec<u32>,
    /// The labels the last fill showed, and the text nodes that draw them
    /// with what each shows.
    labels: Vec<SceneLabel>,
    label_nodes: Vec<(NodeId, Option<SceneLabel>)>,
    overlay: SceneOverlay,
}

/// What a window's renderer makes for a fill to draw with: each is drawn by
/// the [`MaterialId`] [`SceneModels::look`] hands back. Two looks are the
/// same look when their values are equal, or, for a terrain and a splat
/// cloud, when they share their data.
#[derive(Debug, Clone)]
pub enum SceneLook {
    /// A material for meshes and shapes.
    Material(Material),
    /// A look GPU particle emitters draw in.
    Particles(Particles),
    /// Running water for a river's surface.
    River(River),
    /// A terrain's layers blended by its splat map.
    Terrain(Arc<Terrain>),
    /// A cloud of Gaussian splats.
    Splats(Arc<Splats>),
}

impl SceneLook {
    fn same(&self, other: &SceneLook) -> bool {
        match (self, other) {
            (SceneLook::Material(a), SceneLook::Material(b)) => a == b,
            (SceneLook::Particles(a), SceneLook::Particles(b)) => a == b,
            (SceneLook::River(a), SceneLook::River(b)) => a == b,
            (SceneLook::Terrain(a), SceneLook::Terrain(b)) => Arc::ptr_eq(a, b),
            (SceneLook::Splats(a), SceneLook::Splats(b)) => Arc::ptr_eq(a, b),
            _ => false,
        }
    }
}

/// A look the window keeps, while some slot draws with it.
struct LookEntry {
    look: SceneLook,
    /// What the renderer made of it; `None` before, or when it could not.
    id: Option<MaterialId>,
    /// Whether the renderer was asked to make it.
    made: bool,
    /// How many slots draw with it.
    holders: u32,
    /// The slots that asked for it before it was made, to draw it once it is.
    waiting: Vec<SceneSlot>,
}

/// The looks a window's slots draw with.
#[derive(Default)]
struct SceneLooks {
    entries: Vec<Option<LookEntry>>,
    /// What the renderer made of looks no slot draws with any more.
    retired: Vec<MaterialId>,
}

impl SceneLooks {
    /// The place of `look` in the table, entered if it is new.
    fn place(&mut self, look: &SceneLook) -> u32 {
        if let Some(at) = self
            .entries
            .iter()
            .position(|e| e.as_ref().is_some_and(|e| e.look.same(look)))
        {
            return at as u32;
        }
        let entry = LookEntry {
            look: look.clone(),
            id: None,
            made: false,
            holders: 0,
            waiting: Vec::new(),
        };
        match self.entries.iter().position(Option::is_none) {
            Some(at) => {
                self.entries[at] = Some(entry);
                at as u32
            }
            None => {
                self.entries.push(Some(entry));
                (self.entries.len() - 1) as u32
            }
        }
    }

    /// One slot fewer draws with the look at `at`: retired when none does.
    fn let_go(&mut self, at: u32) {
        let Some(slot) = self.entries.get_mut(at as usize) else {
            return;
        };
        let Some(entry) = slot else { return };
        entry.holders = entry.holders.saturating_sub(1);
        if entry.holders == 0 {
            if let Some(id) = entry.id {
                self.retired.push(id);
            }
            *slot = None;
        }
    }
}

/// The flat drawing a fill shows over its scene, under its labels: its
/// primitives in a space whose origin is the centre of the node's box, `x`
/// right and `y` down, `height` units spanning the box's height and as
/// many to the unit across, clipped to the box. Quads, images, gradients and
/// paths are mapped; layers too, so a run of them may blend as one (a light
/// map multiplied over what it lights). A height of 0, or no primitive,
/// draws nothing. A fill that rewrites it [`touch`](Self::touch)es it: the
/// node repaints with it, with or without a new frame.
///
/// It draws moved by its [`shift`](Self::shift), in the same units: a fill
/// whose view only pans sets that alone, and the drawing moves as it was
/// painted and uploaded, nothing painted again.
#[derive(Debug, Default)]
pub struct SceneOverlay {
    pub primitives: Vec<Primitive>,
    pub height: f32,
    shift: [f32; 2],
    touched: bool,
    moved: bool,
}

impl SceneOverlay {
    /// Empties it, keeping its storage.
    pub fn clear(&mut self) {
        self.primitives.clear();
        self.height = 0.0;
    }

    /// Records that the fill rewrote it, for its node to repaint.
    pub fn touch(&mut self) {
        self.touched = true;
    }

    /// How far it draws moved, `x` right and `y` down, in its units.
    pub fn shift(&self) -> [f32; 2] {
        self.shift
    }

    /// Moves it to draw `shift` from where its primitives place it: its
    /// node moves what it painted, without painting again.
    pub fn set_shift(&mut self, shift: [f32; 2]) {
        if shift.iter().all(|v| v.is_finite()) && shift != self.shift {
            self.shift = shift;
            self.moved = true;
        }
    }

    /// Whether it draws anything into a box `rect`.
    pub(crate) fn draws(&self, rect: Rect) -> bool {
        !self.primitives.is_empty() && self.height > 0.0 && rect.h > 0.0
    }

    /// Its shift in points, drawn into a box `h` high.
    pub(crate) fn points_shift(&self, h: f32) -> crate::layout::Vec2 {
        if self.height <= 0.0 {
            return crate::layout::Vec2::ZERO;
        }
        let s = h / self.height;
        crate::layout::Vec2 {
            x: self.shift[0] * s,
            y: self.shift[1] * s,
        }
    }

    /// Emits it mapped into the box `rect`, `by` further, clipped to the
    /// box, its drawing within the transform root `slot`.
    pub(crate) fn paint(
        &self,
        rect: Rect,
        by: crate::layout::Vec2,
        slot: viso_render::TransformSlot,
        out: &mut Vec<Primitive>,
    ) {
        if !self.draws(rect) {
            return;
        }
        let s = rect.h / self.height;
        let (cx, cy) = (rect.x + rect.w * 0.5 + by.x, rect.y + rect.h * 0.5 + by.y);
        let map = crate::drawing::Map::new(s, s, cx, cy);
        out.push(Primitive::Layer(viso_render::LayerClip {
            clip: rect,
            opacity: 1.0,
            blur_sigma: 0.0,
            backdrop_sigma: 0.0,
        }));
        out.push(Primitive::Transform(slot));
        out.reserve(self.primitives.len() + 2);
        out.extend(self.primitives.iter().filter_map(|p| map.layered(p)));
        out.push(Primitive::TransformEnd);
        out.push(Primitive::LayerEnd);
    }

    /// Emits it mapped into the box `rect`, moved by its shift and clipped
    /// to the box, within no transform root: how a scene drawn on its own,
    /// with no node about it, draws its overlay over it.
    pub fn paint_alone(&self, rect: Rect, out: &mut Vec<Primitive>) {
        if !self.draws(rect) {
            return;
        }
        let s = rect.h / self.height;
        let by = self.points_shift(rect.h);
        let (cx, cy) = (rect.x + rect.w * 0.5 + by.x, rect.y + rect.h * 0.5 + by.y);
        let map = crate::drawing::Map::new(s, s, cx, cy);
        out.push(Primitive::Layer(viso_render::LayerClip {
            clip: rect,
            opacity: 1.0,
            blur_sigma: 0.0,
            backdrop_sigma: 0.0,
        }));
        out.extend(self.primitives.iter().filter_map(|p| map.layered(p)));
        out.push(Primitive::LayerEnd);
    }
}

/// A label a fill shows over its scene: `text` centred where the frame's
/// camera sees world point `at`, `size` dp tall, in straight linear `color`;
/// or, `pin`ned, held to a point of the scene's box instead, in its clip
/// space (`x` right, `y` up, each in `[-1, 1]`), by the corner of its own box
/// facing that way: a pin at `[-1, 1]` holds its top left corner to the
/// box's, its lines aligned to their start; one at `x` past 0 to their end.
/// A pinned label is placed by its box as the last layout laid it, so a
/// text that changes size lands where it should a frame later.
#[derive(Debug, Clone, PartialEq)]
pub struct SceneLabel {
    pub text: Arc<str>,
    pub at: [f32; 3],
    pub size: f32,
    pub color: Rgba,
    pub pin: Option<[f32; 2]>,
}

impl SceneLabel {
    /// Whether it draws as `other` does wherever it is.
    fn looks_as(&self, other: &SceneLabel) -> bool {
        self.text == other.text
            && self.size == other.size
            && self.color == other.color
            && self.align() == other.align()
    }

    /// How its lines align: to their end when pinned right of the centre.
    pub(crate) fn align(&self) -> crate::text_style::TextAlign {
        match self.pin {
            Some([x, _]) if x > 0.0 => crate::text_style::TextAlign::End,
            _ => crate::text_style::TextAlign::Start,
        }
    }
}

/// What a label node is to show after a fill: its scene's node, itself, and
/// its label, `None` to hide it; and whether its text, size or color
/// changed.
pub(crate) struct LabelPlace {
    pub(crate) scene: NodeId,
    pub(crate) camera: viso_render::scene3d::Camera,
    pub(crate) node: NodeId,
    pub(crate) label: Option<SceneLabel>,
    pub(crate) restyled: bool,
}

/// The glTF models a frame client's fill draws a slot's scene with.
pub struct SceneModels<'a> {
    assets: &'a AssetTable,
    held: &'a [ResourceId],
    asked: &'a mut Vec<Asset>,
    used: &'a mut Vec<ResourceId>,
    slot: SceneSlot,
    looks: &'a mut SceneLooks,
    held_looks: &'a mut Vec<u32>,
    used_looks: &'a mut Vec<u32>,
}

impl SceneModels<'_> {
    /// glTF model `asset` resident in the window, to draw with
    /// [`SceneFrame::push_model`](viso_render::scene3d::SceneFrame::push_model):
    /// `None` until then, and for a model that does not decode. The slot's
    /// node holds it from the end of the fill on, the first ask offering its
    /// bytes; once it is resident the slot is reset, so the fill draws it.
    /// A fill that reports a change asks for every model it draws: the
    /// node lets go of the ones it did not ask for.
    pub fn model(&mut self, asset: &Asset) -> Option<Arc<SceneModel>> {
        // Only an app asking for a model links its decoder.
        viso_render::scene3d::model::ModelAsset::link();
        self.ask(asset);
        self.assets.model(asset.id).cloned()
    }

    /// The stand-in of glTF model `asset` ([`ModelAsset::stand_in`]): one
    /// coarse mesh of it in its rest pose, coloured by vertex, to merge with
    /// others drawn from afar; held, offered and reset for as
    /// [`model`](Self::model) is, and `None` until it is resident or for a
    /// model decoded without one.
    ///
    /// [`ModelAsset::stand_in`]: viso_render::scene3d::model::ModelAsset::stand_in
    pub fn stand_in(&mut self, asset: &Asset) -> Option<Arc<SceneMesh>> {
        viso_render::scene3d::model::ModelAsset::link();
        self.ask(asset);
        self.assets.model(asset.id)?;
        self.assets.model_far(asset.id).cloned()
    }

    /// The texture of raster image `asset` in the window, to draw an
    /// overlay's images with: held, offered and reset for as
    /// [`model`](Self::model) is; `None` until it is resident, and for an
    /// image that does not decode.
    pub fn texture(&mut self, asset: &Asset) -> Option<TextureId> {
        self.ask(asset);
        self.assets.texture(asset.id).map(|(_, t)| t)
    }

    /// What the window's renderer made of `look`, to draw with: `None`
    /// until it is made (the slot is reset then, so the fill draws it) and
    /// for a look the renderer cannot make. The slot draws with it from the
    /// end of the fill on: a fill that reports a change asks for every look
    /// it draws with, and the window lets go of those no slot asked for.
    /// Ask once a fill for each look, and reuse what it hands back.
    pub fn look(&mut self, look: &SceneLook) -> Option<MaterialId> {
        let at = self.looks.place(look);
        if !self.used_looks.contains(&at) {
            self.used_looks.push(at);
        }
        let entry = self.looks.entries[at as usize].as_mut()?;
        if !self.held_looks.contains(&at) {
            self.held_looks.push(at);
            entry.holders += 1;
        }
        if !entry.made && !entry.waiting.contains(&self.slot) {
            entry.waiting.push(self.slot);
        }
        entry.id
    }

    fn ask(&mut self, asset: &Asset) {
        if !self.used.contains(&asset.id) {
            self.used.push(asset.id);
            if !self.held.contains(&asset.id) && !self.asked.iter().any(|a| a.id == asset.id) {
                self.asked.push(asset.clone());
            }
        }
    }
}

/// What a window's frames cost, for a filler that steers its own: the
/// GPU's time on the latest frame it finished since the last fill (`None`
/// where none did, or it is not timed), and the display's period, in
/// milliseconds.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct FrameWork {
    pub gpu_ms: Option<f32>,
    pub period_ms: Option<f32>,
}

/// The scenes of one node store, by slot.
#[derive(Default)]
pub struct SceneSlots {
    entries: Vec<Option<Entry>>,
    /// What the window's frames cost, as the facade last told it.
    work: FrameWork,
    /// A fill asked for it since the facade last looked, and one had
    /// before that.
    wants_work: bool,
    asked_before: bool,
    /// Slots emptied since the facade last synced.
    released: Vec<SceneSlot>,
    /// The nodes whose frames were committed since the store last marked them.
    committed: Vec<(NodeId, u64)>,
    /// The nodes whose drawing a fill moved, for them to mark `TRANSFORM`.
    moved: Vec<NodeId>,
    /// The looks the slots draw with.
    looks: SceneLooks,
}

impl std::fmt::Debug for SceneSlots {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SceneSlots")
            .field("slots", &self.entries.iter().flatten().count())
            .finish_non_exhaustive()
    }
}

/// What a renderer brings itself to in [`SceneSlots::sync`].
pub enum SceneSync<'a> {
    /// The slot was emptied.
    Released(SceneSlot),
    /// The slot's committed frame, to swap for the renderer's.
    Frame(SceneSlot, &'a mut SceneFrame),
}

/// A slot a filler writes: its frame, the state the filler keeps beside it,
/// and whether it was filled since it was taken or reset.
pub struct SceneTarget<'a> {
    pub slot: SceneSlot,
    pub frame: &'a mut SceneFrame,
    pub state: &'a mut Option<Box<dyn Any>>,
    pub fresh: bool,
    /// The glTF models it may draw.
    pub models: SceneModels<'a>,
    /// The labels shown over it, in the order its label nodes take them: a
    /// fill that reports a change writes them all. Past the nodes lent, a
    /// label is not shown.
    pub labels: &'a mut Vec<SceneLabel>,
    /// The flat drawing over it: a fill that reports a change writes it
    /// whole.
    pub overlay: &'a mut SceneOverlay,
    work: FrameWork,
    wants_work: &'a mut bool,
}

impl SceneTarget<'_> {
    /// What the window's frames cost. Asking has the window time its GPU
    /// from then on (while some fill keeps asking), so the first frames
    /// asked for know nothing of it.
    pub fn frame_work(&mut self) -> FrameWork {
        *self.wants_work = true;
        self.work
    }
}

impl SceneSlots {
    /// A new slot for `node`'s scene.
    pub(crate) fn take(&mut self, node: NodeId) -> SceneSlot {
        let entry = Entry {
            node,
            frame: SceneFrame::new(),
            revision: 0,
            unsent: false,
            fresh: true,
            state: None,
            models: Vec::new(),
            asked: Vec::new(),
            used: Vec::new(),
            dropped: Vec::new(),
            looks: Vec::new(),
            used_looks: Vec::new(),
            labels: Vec::new(),
            label_nodes: Vec::new(),
            overlay: SceneOverlay::default(),
        };
        let at = match self.entries.iter().position(Option::is_none) {
            Some(at) => at,
            None => {
                self.entries.push(None);
                self.entries.len() - 1
            }
        };
        self.entries[at] = Some(entry);
        SceneSlot(at as u32)
    }

    /// Empties `slot`, returning the models its node held.
    pub(crate) fn leave(&mut self, slot: SceneSlot) -> Vec<ResourceId> {
        match self.entries.get_mut(slot.0 as usize).and_then(Option::take) {
            Some(entry) => {
                self.released.push(slot);
                for at in entry.looks {
                    self.looks.let_go(at);
                }
                entry.models
            }
            None => Vec::new(),
        }
    }

    /// The node of `slot`, and whether it held model `id` already, recording
    /// that it does.
    pub(crate) fn hold_model(&mut self, slot: SceneSlot, id: ResourceId) -> Option<(NodeId, bool)> {
        let entry = self.entry_mut(slot)?;
        let held = entry.models.contains(&id);
        if !held {
            entry.models.push(id);
        }
        Some((entry.node, held))
    }

    /// The node of `slot`, if it held model `id`, no longer holding it.
    pub(crate) fn release_model(&mut self, slot: SceneSlot, id: ResourceId) -> Option<NodeId> {
        let entry = self.entry_mut(slot)?;
        let at = entry.models.iter().position(|&m| m == id)?;
        entry.models.swap_remove(at);
        Some(entry.node)
    }

    /// The frame `slot` shows.
    pub fn frame(&self, slot: SceneSlot) -> Option<&SceneFrame> {
        Some(&self.entry(slot)?.frame)
    }

    /// The frame of `slot`, to refill.
    pub fn frame_mut(&mut self, slot: SceneSlot) -> Option<&mut SceneFrame> {
        Some(&mut self.entry_mut(slot)?.frame)
    }

    /// The flat drawing over the scene of `slot`.
    pub fn overlay(&self, slot: SceneSlot) -> Option<&SceneOverlay> {
        Some(&self.entry(slot)?.overlay)
    }

    /// The flat drawing over the scene of `slot`, to rewrite before a
    /// commit.
    pub fn overlay_mut(&mut self, slot: SceneSlot) -> Option<&mut SceneOverlay> {
        Some(&mut self.entry_mut(slot)?.overlay)
    }

    /// The state the filler of `slot` keeps beside it.
    pub fn state_mut(&mut self, slot: SceneSlot) -> Option<&mut Option<Box<dyn Any>>> {
        Some(&mut self.entry_mut(slot)?.state)
    }

    /// The revision of the frame `slot` shows.
    pub fn revision(&self, slot: SceneSlot) -> u64 {
        self.entry(slot).map_or(0, |e| e.revision)
    }

    /// Marks `slot` as not yet filled, so its filler draws it afresh.
    pub fn reset(&mut self, slot: SceneSlot) {
        if let Some(entry) = self.entry_mut(slot) {
            entry.fresh = true;
        }
    }

    /// Forgets what the window's renderer held of every slot, as when it is
    /// replaced or its device lost: each is marked not yet filled, so its
    /// filler draws it afresh for the next renderer.
    pub fn forget_renderer(&mut self) {
        self.released.clear();
        self.looks.retired.clear();
        for entry in self.looks.entries.iter_mut().flatten() {
            entry.id = None;
            entry.made = false;
        }
        for entry in self.entries.iter_mut().flatten() {
            entry.fresh = true;
            entry.unsent = false;
        }
    }

    /// What the fills are told the window's frames cost.
    pub fn frame_work(&self) -> FrameWork {
        self.work
    }

    /// Tells the fills what the window's frames cost.
    pub fn set_frame_work(&mut self, work: FrameWork) {
        self.work = work;
    }

    /// Whether a fill asked what the window's frames cost since this was
    /// last called, and whether one had before that.
    pub fn take_wants_frame_work(&mut self) -> (bool, bool) {
        let now = core::mem::take(&mut self.wants_work);
        (now, core::mem::replace(&mut self.asked_before, now))
    }

    /// Hands the frame of `slot` over as its next revision: its node paints
    /// it and the renderer takes it.
    pub fn commit(&mut self, slot: SceneSlot) {
        let Some(entry) = self.entry_mut(slot) else {
            return;
        };
        entry.revision += 1;
        entry.unsent = true;
        entry.fresh = false;
        let mark = (entry.node, entry.revision);
        self.committed.push(mark);
    }

    /// Calls `fill` with every slot whose node lies under `owner` (or is it),
    /// committing each it reports changed.
    pub(crate) fn fill_under(
        &mut self,
        arena: &NodeArena,
        assets: &AssetTable,
        owner: NodeId,
        fill: &mut dyn FnMut(SceneTarget<'_>) -> bool,
    ) {
        for at in 0..self.entries.len() {
            let Some(entry) = self.entries[at].as_mut() else {
                continue;
            };
            if !within(arena, entry.node, owner) {
                continue;
            }
            entry.used.clear();
            entry.used_looks.clear();
            let target = SceneTarget {
                slot: SceneSlot(at as u32),
                frame: &mut entry.frame,
                state: &mut entry.state,
                fresh: entry.fresh,
                models: SceneModels {
                    assets,
                    held: &entry.models,
                    asked: &mut entry.asked,
                    used: &mut entry.used,
                    slot: SceneSlot(at as u32),
                    looks: &mut self.looks,
                    held_looks: &mut entry.looks,
                    used_looks: &mut entry.used_looks,
                },
                labels: &mut entry.labels,
                overlay: &mut entry.overlay,
                work: self.work,
                wants_work: &mut self.wants_work,
            };
            let drew = fill(target);
            if std::mem::take(&mut entry.overlay.moved) {
                self.moved.push(entry.node);
            }
            if !drew && std::mem::take(&mut entry.overlay.touched) {
                // The frame stands; only the drawing over it repaints.
                self.committed.push((entry.node, entry.revision));
            }
            if drew {
                entry.overlay.touched = false;
                // The fill drew what it asked for, and nothing else.
                let Entry {
                    models,
                    used,
                    dropped,
                    looks,
                    used_looks,
                    ..
                } = entry;
                models.retain(|id| {
                    let keep = used.contains(id);
                    if !keep {
                        dropped.push(*id);
                    }
                    keep
                });
                let table = &mut self.looks;
                looks.retain(|&at| {
                    let keep = used_looks.contains(&at);
                    if !keep {
                        table.let_go(at);
                    }
                    keep
                });
                self.commit(SceneSlot(at as u32));
            }
        }
    }

    /// Takes the models fills asked for that their slots' nodes do not
    /// hold, each with its slot's node, recording that they hold them, and
    /// the models fills no longer draw, for their nodes to let go of.
    pub(crate) fn take_asked(
        &mut self,
        out: &mut Vec<(NodeId, Asset)>,
        dropped: &mut Vec<(NodeId, ResourceId)>,
    ) {
        for entry in self.entries.iter_mut().flatten() {
            for asset in entry.asked.drain(..) {
                if !entry.models.contains(&asset.id) {
                    entry.models.push(asset.id);
                    out.push((entry.node, asset));
                }
            }
            dropped.extend(entry.dropped.drain(..).map(|id| (entry.node, id)));
        }
    }

    /// Has `make` make each look a slot asked for that the renderer has not
    /// made, resetting the slots that wait for it and returning their
    /// nodes, for them to paint again.
    pub(crate) fn make_looks(
        &mut self,
        make: &mut dyn FnMut(&SceneLook) -> Option<MaterialId>,
        reset: &mut Vec<NodeId>,
    ) {
        for entry in self.looks.entries.iter_mut().flatten() {
            if entry.made {
                continue;
            }
            entry.made = true;
            entry.id = make(&entry.look);
            for slot in entry.waiting.drain(..) {
                if let Some(Some(e)) = self.entries.get_mut(slot.0 as usize) {
                    e.fresh = true;
                    reset.push(e.node);
                }
            }
        }
    }

    /// What the renderer made of the looks no slot draws with any more, for
    /// it to release.
    pub fn take_retired_looks(&mut self) -> std::vec::Drain<'_, MaterialId> {
        self.looks.retired.drain(..)
    }

    /// Lends `slot` the text nodes `nodes` to draw its labels with, in
    /// order, in place of any it had.
    pub fn set_label_nodes(&mut self, slot: SceneSlot, nodes: &[NodeId]) {
        if let Some(entry) = self.entry_mut(slot) {
            entry.label_nodes = nodes.iter().map(|&n| (n, None)).collect();
        }
    }

    /// What each label node of every slot is to show now, recording it as
    /// shown.
    pub(crate) fn place_labels(&mut self, out: &mut Vec<LabelPlace>) {
        out.clear();
        for entry in self.entries.iter_mut().flatten() {
            for (k, (node, shown)) in entry.label_nodes.iter_mut().enumerate() {
                let label = entry.labels.get(k).cloned();
                let restyled = match (&label, &*shown) {
                    (Some(l), Some(s)) => !l.looks_as(s),
                    (None, None) => continue,
                    _ => true,
                };
                if restyled {
                    shown.clone_from(&label);
                }
                out.push(LabelPlace {
                    scene: entry.node,
                    camera: entry.frame.camera,
                    node: *node,
                    label,
                    restyled,
                });
            }
        }
    }

    /// The commits since the last call: each node and its new revision.
    pub(crate) fn take_committed(&mut self) -> std::vec::Drain<'_, (NodeId, u64)> {
        self.committed.drain(..)
    }

    /// The nodes whose drawing a fill moved since the last call.
    pub(crate) fn take_moved(&mut self) -> std::vec::Drain<'_, NodeId> {
        self.moved.drain(..)
    }

    /// Brings a renderer to the slots: `sync` takes each slot emptied and
    /// each frame committed since the last sync (handing back the renderer's
    /// previous frame in its place).
    pub fn sync(&mut self, mut sync: impl FnMut(SceneSync<'_>)) {
        for slot in self.released.drain(..) {
            sync(SceneSync::Released(slot));
        }
        for (at, entry) in self.entries.iter_mut().enumerate() {
            if let Some(entry) = entry
                && std::mem::take(&mut entry.unsent)
            {
                sync(SceneSync::Frame(SceneSlot(at as u32), &mut entry.frame));
            }
        }
    }

    /// How many slots are taken.
    pub fn len(&self) -> usize {
        self.entries.iter().flatten().count()
    }

    /// Whether no slot is taken.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    fn entry(&self, slot: SceneSlot) -> Option<&Entry> {
        self.entries.get(slot.0 as usize)?.as_ref()
    }

    fn entry_mut(&mut self, slot: SceneSlot) -> Option<&mut Entry> {
        self.entries.get_mut(slot.0 as usize)?.as_mut()
    }
}

/// Whether `node` is `owner` or lies under it.
fn within(arena: &NodeArena, node: NodeId, owner: NodeId) -> bool {
    let mut at = Some(node);
    while let Some(n) = at {
        if n == owner {
            return true;
        }
        at = arena.parent(n);
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frames(scenes: &mut SceneSlots) -> (Vec<SceneSlot>, Vec<SceneSlot>) {
        let (mut frames, mut released) = (Vec::new(), Vec::new());
        scenes.sync(|s| match s {
            SceneSync::Frame(slot, _) => frames.push(slot),
            SceneSync::Released(slot) => released.push(slot),
        });
        (frames, released)
    }

    #[test]
    fn a_commit_reaches_the_renderer_once_and_a_left_slot_is_released() {
        let mut arena = NodeArena::new();
        let (a, b) = (arena.alloc(), arena.alloc());
        let mut scenes = SceneSlots::default();
        let (sa, sb) = (scenes.take(a), scenes.take(b));
        scenes.commit(sa);
        scenes.commit(sa);
        assert_eq!(scenes.revision(sa), 2);
        assert_eq!(
            scenes.take_committed().collect::<Vec<_>>(),
            [(a, 1), (a, 2)]
        );
        assert_eq!(frames(&mut scenes), (vec![sa], vec![]));
        assert_eq!(frames(&mut scenes), (vec![], vec![]));

        scenes.leave(sb);
        scenes.leave(sb);
        assert_eq!(frames(&mut scenes), (vec![], vec![sb]));
        assert_eq!(scenes.take(b), sb, "a released slot is reused");
        assert_eq!(scenes.revision(sb), 0);
    }

    #[test]
    fn a_fill_asking_what_frames_cost_is_told_and_keeps_the_gpu_timed() {
        let mut arena = NodeArena::new();
        let node = arena.alloc();
        let mut scenes = SceneSlots::default();
        scenes.take(node);
        let assets = AssetTable::default();
        let work = FrameWork {
            gpu_ms: Some(7.5),
            period_ms: Some(16.0),
        };
        scenes.set_frame_work(work);
        let mut seen = None;
        scenes.fill_under(&arena, &assets, node, &mut |mut t| {
            seen = Some(t.frame_work());
            false
        });
        assert_eq!(seen, Some(work));
        // Asked this frame, not before; then not asked, but asked before.
        assert_eq!(scenes.take_wants_frame_work(), (true, false));
        scenes.fill_under(&arena, &assets, node, &mut |_| false);
        assert_eq!(scenes.take_wants_frame_work(), (false, true));
        assert_eq!(scenes.take_wants_frame_work(), (false, false));
    }

    #[test]
    fn a_fill_reaches_only_the_slots_under_its_owner() {
        let mut arena = NodeArena::new();
        let (root, inside, outside) = (arena.alloc(), arena.alloc(), arena.alloc());
        arena.append_child(root, inside);
        let mut scenes = SceneSlots::default();
        let (si, so) = (scenes.take(inside), scenes.take(outside));
        let assets = AssetTable::default();
        let mut seen = Vec::new();
        scenes.fill_under(&arena, &assets, root, &mut |t| {
            seen.push((t.slot, t.fresh));
            true
        });
        assert_eq!(seen, [(si, true)]);
        assert_eq!((scenes.revision(si), scenes.revision(so)), (1, 0));

        seen.clear();
        scenes.fill_under(&arena, &assets, root, &mut |t| {
            seen.push((t.slot, t.fresh));
            false
        });
        assert_eq!(seen, [(si, false)], "filled, so no longer fresh");
        assert_eq!(scenes.revision(si), 1, "unchanged, not committed");
        scenes.reset(si);
        scenes.fill_under(&arena, &assets, inside, &mut |t| {
            assert!(t.fresh, "a reset slot draws afresh");
            false
        });
    }

    #[test]
    fn a_fill_asks_for_each_model_once_until_its_node_holds_it() {
        let mut arena = NodeArena::new();
        let node = arena.alloc();
        let mut scenes = SceneSlots::default();
        scenes.take(node);
        let assets = AssetTable::default();
        let model = Asset::bytes(&b"glTF\x02\0\0\0\x0c\0\0\0"[..]);
        let fill = |scenes: &mut SceneSlots| {
            scenes.fill_under(&arena, &assets, node, &mut |mut t| {
                assert!(t.models.model(&model).is_none(), "not resident");
                assert!(t.models.model(&model).is_none());
                false
            });
        };
        fill(&mut scenes);
        let (mut asked, mut dropped) = (Vec::new(), Vec::new());
        scenes.take_asked(&mut asked, &mut dropped);
        assert_eq!(asked, [(node, model.clone())], "asked once");
        fill(&mut scenes);
        asked.clear();
        scenes.take_asked(&mut asked, &mut dropped);
        assert!(asked.is_empty(), "the node holds it now");
        assert!(dropped.is_empty());
    }

    #[test]
    fn a_fill_that_changed_and_drew_a_model_no_more_lets_go_of_it() {
        let mut arena = NodeArena::new();
        let node = arena.alloc();
        let mut scenes = SceneSlots::default();
        scenes.take(node);
        let assets = AssetTable::default();
        let (crate_, barrel) = (
            Asset::bytes(&b"glTF\x02\0\0\0\x0c\0\0\0"[..]),
            Asset::bytes(&b"glTF\x02\0\0\0\x0c\0\0\x01"[..]),
        );
        let (mut asked, mut dropped) = (Vec::new(), Vec::new());
        let mut fill = |scenes: &mut SceneSlots, draws: &[&Asset], changed: bool| {
            scenes.fill_under(&arena, &assets, node, &mut |mut t| {
                for a in draws {
                    t.models.model(a);
                }
                changed
            });
            asked.clear();
            dropped.clear();
            scenes.take_asked(&mut asked, &mut dropped);
            (asked.len(), dropped.clone())
        };
        assert_eq!(fill(&mut scenes, &[&crate_, &barrel], true), (2, vec![]));
        // Unchanged: it drew nothing anew, so it lets go of nothing.
        assert_eq!(fill(&mut scenes, &[], false), (0, vec![]));
        assert_eq!(
            fill(&mut scenes, &[&barrel], true),
            (0, vec![(node, crate_.id)]),
            "the crate is drawn no more"
        );
        assert_eq!(fill(&mut scenes, &[&crate_, &barrel], true), (1, vec![]));
    }

    /// A fill under `node` that asks for `looks` and returns what each
    /// gave, drawing anew when `drew`.
    fn ask_looks(
        scenes: &mut SceneSlots,
        arena: &NodeArena,
        node: NodeId,
        looks: &[SceneLook],
        drew: bool,
    ) -> Vec<Option<MaterialId>> {
        let assets = AssetTable::default();
        let mut got = Vec::new();
        scenes.fill_under(arena, &assets, node, &mut |mut t| {
            got = looks.iter().map(|l| t.models.look(l)).collect();
            drew
        });
        got
    }

    #[test]
    fn a_look_two_slots_ask_for_is_made_once_and_both_draw_again() {
        let mut arena = NodeArena::new();
        let (root, a, b) = (arena.alloc(), arena.alloc(), arena.alloc());
        arena.append_child(root, a);
        arena.append_child(root, b);
        let mut scenes = SceneSlots::default();
        let (sa, sb) = (scenes.take(a), scenes.take(b));
        let glass = SceneLook::Material(Material::glass([1.0; 3]));
        assert_eq!(
            ask_looks(
                &mut scenes,
                &arena,
                root,
                std::slice::from_ref(&glass),
                true
            ),
            [None],
            "not made yet"
        );
        let (mut made, mut reset) = (0, Vec::new());
        scenes.make_looks(
            &mut |_| {
                made += 1;
                Some(MaterialId::MATTE)
            },
            &mut reset,
        );
        assert_eq!(made, 1, "one look for both slots");
        assert!(
            reset.len() == 2 && reset.contains(&a) && reset.contains(&b),
            "both waited and draw again"
        );
        assert!(scenes.entries[sa.0 as usize].as_ref().unwrap().fresh);
        assert!(scenes.entries[sb.0 as usize].as_ref().unwrap().fresh);
        assert_eq!(
            ask_looks(&mut scenes, &arena, a, std::slice::from_ref(&glass), true),
            [Some(MaterialId::MATTE)]
        );
        reset.clear();
        scenes.make_looks(&mut |_| unreachable!("made already"), &mut reset);
        assert!(reset.is_empty());
    }

    #[test]
    fn a_look_no_drawing_fill_asks_for_is_retired() {
        let mut arena = NodeArena::new();
        let (root, a, b) = (arena.alloc(), arena.alloc(), arena.alloc());
        arena.append_child(root, a);
        arena.append_child(root, b);
        let mut scenes = SceneSlots::default();
        let (_, sb) = (scenes.take(a), scenes.take(b));
        let fire = SceneLook::Particles(Particles::fire());
        ask_looks(&mut scenes, &arena, root, std::slice::from_ref(&fire), true);
        scenes.make_looks(&mut |_| Some(MaterialId::LIT), &mut Vec::new());
        let retired = |scenes: &mut SceneSlots| scenes.take_retired_looks().collect::<Vec<_>>();
        // A fill that drew nothing anew keeps what it drew with.
        ask_looks(&mut scenes, &arena, a, &[], false);
        assert!(retired(&mut scenes).is_empty());
        // One slot draws without it; the other still holds it.
        ask_looks(&mut scenes, &arena, a, &[], true);
        assert!(retired(&mut scenes).is_empty(), "b draws with it");
        scenes.leave(sb);
        assert_eq!(retired(&mut scenes), [MaterialId::LIT], "no slot holds it");
        // Asked again, it is made anew.
        assert_eq!(ask_looks(&mut scenes, &arena, a, &[fire], true), [None]);
    }
}
