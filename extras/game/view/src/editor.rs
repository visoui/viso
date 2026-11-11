//! The in-game editor in a viewport. While the game is paused, a press on
//! the viewport picks the body under it; a press on the selection's gizmo
//! drags it, moving, turning or scaling the body (Alt turns, Ctrl scales,
//! Shift drags unsnapped), the World placed as it goes. Each finished drag
//! of a keyed entity is kept as an edit, and in a development session is
//! written into its scene's source: the host's mounted sources that spell
//! the key are rewritten where the scene places it (`place_keyed_hash`),
//! and the watcher hot-reloads the scene as any edit. The selection's box
//! and gizmo draw over the scene, with the outlines of the World's cells
//! and regions, and panels of the selection's components and the game's
//! counters pinned to the scene's top corners.
//!
//! Ctrl (Cmd) with Z puts back what the last drag moved, in the World and
//! the source; every finished drag and every undo is noted in the game's
//! dev history, so a reload that replays the past keeps it.
//!
//! Tab picks a placing tool instead, `[` and `]` the palette's prefab: a
//! press then adds to the scene where it meets the ground, the prefab
//! placed, a dab of it strewn, or the ground raised or lowered by a
//! stroke, written as a call at the end of the scene's chain.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use viso_game::editor::{
    Drag, GizmoMode, Palette, ScatterDab, Snap, StaticHit, Tool, cell_overlays, gizmo_lines,
    ground_hit, handle_at, inspector_text, pick, pick_static, profile_rows, profile_text,
    ray_through, tools_text,
};
use viso_game::kit::CameraView;
#[cfg(feature = "editor")]
use viso_game::scene_edit::{add_prefab, add_scatter, add_sculpt, place_keyed_hash, terrain_scene};
use viso_game::{EntityId, Extracted, GameWorld, Keyed, Transform};
use viso_ui::scene3d::{LinearStraight, SceneFrame, Shape, Vec3, affine};
#[cfg(feature = "editor")]
use viso_view::source_edit::SourceEdit;

/// What a pointer did over the viewport.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Press {
    Down,
    Move,
    Up,
}

/// A pointer sample over the viewport: where, in clip space (`x` right,
/// `y` up), on a viewport `aspect` wide to tall, and what its modifiers
/// ask of a drag.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EditorPointer {
    pub press: Press,
    pub ndc: [f32; 2],
    pub aspect: f32,
    pub mode: GizmoMode,
    pub snap: bool,
}

/// Whether a game's viewports took samples no frame has applied: a paused
/// game wants a frame for them.
pub(crate) type Wake = Rc<Cell<bool>>;

/// The samples the viewport's surface took since the last frame, for the
/// frame to apply, and the wake of the game that shows it, once a frame
/// filled it.
#[derive(Debug, Default)]
pub(crate) struct Samples {
    pub(crate) taken: Vec<EditorPointer>,
    pub(crate) commands: Vec<Command>,
    pub(crate) wake: Option<Wake>,
    /// Whether the last frame showed the editor: its keys are taken only
    /// then.
    pub(crate) editing: bool,
}

impl Samples {
    pub(crate) fn push(&mut self, p: EditorPointer) {
        self.taken.push(p);
        self.wake();
    }

    pub(crate) fn command(&mut self, c: Command) {
        self.commands.push(c);
        self.wake();
    }

    fn wake(&self) {
        if let Some(w) = &self.wake {
            w.set(true);
        }
    }
}

/// A key's command to the editor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Command {
    /// The next tool (Tab).
    NextTool,
    /// The palette's prefab this many on (`[` back, `]` on).
    Palette(i32),
    /// Puts back what the last drag moved (Ctrl or Cmd with Z).
    Undo,
}

/// The most drags the editor can put back.
const UNDOS: usize = 64;

pub(crate) type Inbox = Rc<RefCell<Samples>>;

/// A finished drag of an entity: where it was put, and its scene key when
/// a scene placed it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PlacedEdit {
    pub entity: EntityId,
    pub key: Option<u64>,
    pub transform: Transform,
}

#[cfg(feature = "editor")]
impl PlacedEdit {
    /// The rewrite of the scene source that places it, for a keyed entity.
    pub fn source_edit(&self) -> Option<SourceEdit> {
        let key = self.key?;
        let (at, rot) = (self.transform.at, self.transform.rot);
        Some(SourceEdit {
            containing: "SceneKey::new".into(),
            rewrite: Box::new(move |text| place_keyed_hash(text, key, at, rot).ok()),
        })
    }
}

/// What a placing tool added to a scene where a press met the ground.
#[derive(Debug, Clone, PartialEq)]
pub enum Placement {
    /// The palette's prefab, standing at `at`.
    Prefab { prefab: &'static str, at: Vec3 },
    /// A dab of the palette's static prefab strewn about `at`.
    Scatter {
        prefab: &'static str,
        dab: ScatterDab,
    },
    /// A stroke raising (lowering, below zero) the ground about `at`.
    Sculpt { at: Vec3, radius: f32, height: f32 },
}

/// The scatter brush's square, in metres, and copies a dab.
const DAB_SIZE: f32 = 8.0;
const DAB_COUNT: u32 = 12;
/// How near the camera a dab's copies draw.
const DAB_REACH: f32 = 80.0;
/// The sculpting brush's radius and lift a stroke, in metres.
const SCULPT_RADIUS: f32 = 4.0;
const SCULPT_LIFT: f32 = 0.5;

#[cfg(feature = "editor")]
impl Placement {
    /// The rewrite that adds it to `scene`, or without one to the one
    /// scene of a source that adds a terrain ([`terrain_scene`]).
    pub fn source_edit(&self, scene: Option<&str>) -> SourceEdit {
        let containing = scene.map_or_else(|| ".terrain(".into(), Into::into);
        let scene = scene.map(str::to_owned);
        let this = self.clone();
        SourceEdit {
            containing,
            rewrite: Box::new(move |text| {
                let scene = scene.clone().or_else(|| terrain_scene(text))?;
                match &this {
                    Placement::Prefab { prefab, at } => add_prefab(text, &scene, prefab, *at),
                    Placement::Scatter { prefab, dab } => add_scatter(text, &scene, prefab, dab),
                    Placement::Sculpt { at, radius, height } => {
                        add_sculpt(text, &scene, *at, *radius, *height)
                    }
                }
                .ok()
            }),
        }
    }
}

/// The selection's box color, linear RGB.
const SELECTED: [f32; 3] = [1.0, 0.75, 0.1];

/// A viewport's editor: its selection, the gizmo, the drag under way and
/// the edits not yet taken.
#[derive(Debug, Default)]
pub struct Editor {
    selected: Option<EntityId>,
    /// A static cell's box, selected where no body is nearer.
    selected_static: Option<StaticHit>,
    drag: Option<(EntityId, Drag)>,
    edits: Vec<PlacedEdit>,
    tool: Tool,
    palette: Palette,
    /// The scene the placing tools add to; without one, the scene that
    /// adds a terrain.
    scene: Option<String>,
    placements: Vec<Placement>,
    /// Each finished drag's entity, scene key and place before it, the
    /// latest last.
    undo: Vec<(EntityId, Option<u64>, Transform)>,
    /// The places it gave entities since the frame took them, for the
    /// game's history.
    noted: Vec<(EntityId, Transform)>,
}

impl Editor {
    /// The selected entity.
    pub fn selected(&self) -> Option<EntityId> {
        self.selected
    }

    pub fn select(&mut self, id: Option<EntityId>) {
        self.selected = id;
        self.selected_static = None;
        self.drag = None;
    }

    /// The selected box of a static cell, when the click met one before
    /// any body.
    pub fn selected_static(&self) -> Option<StaticHit> {
        self.selected_static
    }

    /// Takes the finished drags, in order.
    pub fn take_edits(&mut self) -> Vec<PlacedEdit> {
        core::mem::take(&mut self.edits)
    }

    /// Takes the places it gave entities since the last take: the frame
    /// notes them in the game's history, so a reload's replay keeps them.
    pub(crate) fn take_noted(&mut self) -> Vec<(EntityId, Transform)> {
        core::mem::take(&mut self.noted)
    }

    /// Finishes putting `entity` (keyed `key` by its scene) at `transform`:
    /// an edit, noted for the history and written into its scene's source.
    fn finish(&mut self, entity: EntityId, key: Option<u64>, transform: Transform) {
        let edit = PlacedEdit {
            entity,
            key,
            transform,
        };
        #[cfg(feature = "editor")]
        if let Some(rewrite) = edit.source_edit() {
            viso_view::source_edit::request(rewrite);
        }
        self.noted.push((entity, transform));
        self.edits.push(edit);
    }

    /// Puts back what the last drag moved, in the World and in its scene's
    /// source; whether there was one to.
    pub fn undo(&mut self, world: &GameWorld) -> bool {
        let Some((id, key, before)) = self.undo.pop() else {
            return false;
        };
        if world.place(id, before).is_err() {
            return false;
        }
        self.finish(id, key, before);
        true
    }

    /// What a press on the viewport does.
    pub fn tool(&self) -> Tool {
        self.tool
    }

    pub fn set_tool(&mut self, tool: Tool) {
        self.tool = tool;
        self.palette = self.palette.fit(tool);
        self.drag = None;
    }

    /// The palette's chosen prefab.
    pub fn palette(&self) -> Palette {
        self.palette
    }

    /// Makes the placing tools add to the scene `const scene: Scene`.
    pub fn set_scene(&mut self, scene: Option<String>) {
        self.scene = scene;
    }

    /// Takes what the placing tools added, in order.
    pub fn take_placements(&mut self) -> Vec<Placement> {
        core::mem::take(&mut self.placements)
    }

    /// Applies a key's command to `world`; whether what the editor shows
    /// changed.
    pub fn command(&mut self, c: Command, world: &GameWorld) -> bool {
        match c {
            Command::Undo => return self.undo(world),
            Command::NextTool => self.set_tool(self.tool.next()),
            Command::Palette(by) => {
                if !self.tool.uses_palette() {
                    return false;
                }
                self.palette = self.palette.step(by, self.tool);
            }
        }
        true
    }

    /// What the tool in hand adds where `ray` meets the ground of `world`,
    /// `far` metres at most.
    fn place(
        &self,
        ray: &viso_game::editor::Ray,
        world: &GameWorld,
        far: f32,
    ) -> Option<Placement> {
        let hit = ground_hit(ray, world, far)?;
        let prefab = self.palette.name();
        Some(match self.tool {
            Tool::Select => return None,
            Tool::Place => {
                let half = self.palette.prefab().bundle().half_extents();
                let up = half.map_or(0.5, |h| h[1]);
                Placement::Prefab {
                    prefab,
                    at: hit + Vec3::new(0.0, up, 0.0),
                }
            }
            Tool::Scatter => Placement::Scatter {
                prefab,
                dab: ScatterDab {
                    centre: hit,
                    size: DAB_SIZE,
                    count: DAB_COUNT,
                    // The same dab at the same place, a fresh one elsewhere.
                    seed: hit.x.to_bits() ^ hit.z.to_bits().rotate_left(16),
                    reach: DAB_REACH,
                },
            },
            Tool::Raise | Tool::Lower => Placement::Sculpt {
                at: hit,
                radius: SCULPT_RADIUS,
                height: if self.tool == Tool::Raise {
                    SCULPT_LIFT
                } else {
                    -SCULPT_LIFT
                },
            },
        })
    }

    /// The gizmo's size about `pivot` seen from `eye`: a steady share of
    /// the view.
    fn size(view: &CameraView, pivot: Vec3) -> f32 {
        if view.ortho > 0.0 {
            view.ortho * 0.15
        } else {
            ((pivot - view.eye).length() * 0.15).max(0.05)
        }
    }

    /// Applies `p` to the World `world` seen through `view`, `bodies` as
    /// drawn; whether what the editor draws changed.
    pub fn pointer(
        &mut self,
        p: &EditorPointer,
        world: &GameWorld,
        view: &CameraView,
        bodies: &[Extracted],
    ) -> bool {
        let Some(ray) = ray_through(view, p.aspect, p.ndc) else {
            return false;
        };
        let held = |id: EntityId| world.store().get::<Transform>(id).copied();
        if self.tool != Tool::Select {
            if p.press == Press::Down
                && let Some(placed) = self.place(&ray, world, view.far)
            {
                #[cfg(feature = "editor")]
                viso_view::source_edit::request(placed.source_edit(self.scene.as_deref()));
                self.placements.push(placed);
            }
            return false;
        }
        match p.press {
            Press::Down => {
                if let Some(id) = self.selected
                    && let Some(t) = held(id)
                    && let Some(axis) = handle_at(p.mode, t.at, Self::size(view, t.at), &ray)
                    && let Some(drag) = Drag::begin(p.mode, axis, t, &ray)
                {
                    self.drag = Some((id, drag));
                    return false;
                }
                let body = pick(&ray, bodies);
                let cell =
                    pick_static(&ray, world).filter(|hit| body.is_none_or(|(_, at)| hit.at < at));
                let picked = body.map(|(id, _)| id).filter(|_| cell.is_none());
                let changed = picked != self.selected || cell != self.selected_static;
                self.select(picked);
                self.selected_static = cell;
                changed
            }
            Press::Move | Press::Up => {
                let Some((id, drag)) = self.drag else {
                    return false;
                };
                let snap = if p.snap { Snap::GRID } else { Snap::NONE };
                let t = drag.to(&ray, snap);
                if world.place(id, t).is_err() {
                    self.drag = None;
                    return true;
                }
                if p.press == Press::Up {
                    self.drag = None;
                    let key = world.store().get::<Keyed>(id).map(|k| k.key);
                    if self.undo.len() == UNDOS {
                        self.undo.remove(0);
                    }
                    self.undo.push((id, key, drag.start()));
                    self.finish(id, key, t);
                }
                true
            }
        }
    }

    /// Outlines the World's cells and regions into `frame`, seen through
    /// `view`: the static cells' geometry, the streamed cells by state and
    /// the regions holding rows by how they are simulated
    /// ([`cell_overlays`]).
    pub fn draw_overlays(&self, frame: &mut SceneFrame, view: &CameraView, world: &GameWorld) {
        for o in cell_overlays(world) {
            let (c, h) = ((o.min + o.max) * 0.5, (o.max - o.min) * 0.5);
            outline_in(frame, view.eye, c, h, o.kind.color());
        }
    }

    /// The panels shown over the scene while editing: pinned to its top
    /// corners the selected entity's components by field at the left and
    /// the game's counters at the right, and the tools and palette at its
    /// bottom left.
    pub fn panels(&self, game: &viso_game::Scheduler) -> Vec<(String, [f32; 2])> {
        let mut out = Vec::new();
        if let Some(id) = self.selected
            && let Some(components) = game.world().inspect(id)
        {
            out.push((inspector_text(&components), [-0.98, 0.97]));
        }
        out.push((profile_text(&profile_rows(&game.counters())), [0.98, 0.97]));
        out.push((tools_text(self.tool, self.palette), [-0.98, -0.97]));
        out
    }

    /// Draws the selection's box and gizmo into `frame`, seen through
    /// `view`, `bodies` as drawn.
    pub fn draw(&self, frame: &mut SceneFrame, view: &CameraView, bodies: &[Extracted]) {
        let eye = view.eye;
        if let Some(hit) = self.selected_static {
            outline(frame, eye, hit.centre, hit.half);
            return;
        }
        let Some(id) = self.selected else {
            return;
        };
        let Some(body) = bodies.iter().find(|b| b.id == id) else {
            return;
        };
        let (c, h) = (body.position, body.half_extents);
        outline(frame, eye, c, h);
        let mode = self.drag.map_or(GizmoMode::Move, |(_, d)| d.mode);
        for (from, to, color) in gizmo_lines(mode, c, Self::size(view, c)) {
            line(frame, eye, from, to, color);
        }
    }
}

/// The selection's box about `c`, `h` its half extents.
fn outline(frame: &mut SceneFrame, eye: Vec3, c: Vec3, h: Vec3) {
    outline_in(frame, eye, c, h, SELECTED);
}

/// The box about `c`, `h` its half extents, outlined in `color`.
fn outline_in(frame: &mut SceneFrame, eye: Vec3, c: Vec3, h: Vec3, color: [f32; 3]) {
    let corner = |i: u32| {
        let s = |bit: u32| if i & bit != 0 { 1.0 } else { -1.0 };
        c + Vec3::new(h.x * s(1), h.y * s(2), h.z * s(4))
    };
    for i in 0..8u32 {
        for bit in [1, 2, 4] {
            if i & bit == 0 {
                line(frame, eye, corner(i), corner(i | bit), color);
            }
        }
    }
}

/// A line from `from` to `to` in `color`, a thin unlit box as thick as a
/// pixel or so is seen from `eye`.
fn line(frame: &mut SceneFrame, eye: Vec3, from: Vec3, to: Vec3, color: [f32; 3]) {
    let along = (to - from) * 0.5;
    let centre = from + along;
    let t = (eye.distance(centre) * 0.0025).max(1e-3);
    if along.length() < 1e-6 {
        return;
    }
    let unit = along.normalize();
    let other = if unit.y.abs() < 0.9 {
        Vec3::new(0.0, 1.0, 0.0)
    } else {
        Vec3::new(1.0, 0.0, 0.0)
    };
    let side = unit.cross(other).normalize();
    let across = side.cross(unit);
    let (a, b, c) = (along, side * t, across * t);
    let linear = [[a.x, b.x, c.x], [a.y, b.y, c.y], [a.z, b.z, c.z]];
    let color = LinearStraight::new(color[0], color[1], color[2], 1.0);
    frame.push_unlit(Shape::Cube, affine(&linear, centre.to_array(), color));
}
