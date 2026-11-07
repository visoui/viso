//! The default writer of the regions' activity: by distance from the focus
//! entities, each tick before the first phase. A region within `active` of
//! a focus is active, within `reduced` reduced, any other dormant; region 0
//! is always active. What it writes is the [`Activities`] resource, part of
//! the revision, so every peer and every replay sees the same.

use alloc::collections::BTreeMap;
use alloc::vec::Vec;

use super::{GameWorld, Tag};
use crate::storage::{Activities, Activity, RegionGrid};

/// How the default writer sets the regions' activity.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ActivityConfig {
    /// A region whose cell comes within this many metres of a focus is
    /// active.
    pub active: f32,
    /// Within this many, reduced.
    pub reduced: f32,
    /// The tag of the entities activity follows.
    pub focus: Tag,
    /// A reduced region's rows are queried one tick in this many.
    pub reduced_every: u32,
}

impl ActivityConfig {
    /// For cells of `size` metres: active within one and a half cells,
    /// reduced within three, at one tick in four; around the entities of tag
    /// 0 (the default `player`).
    pub fn for_cells(size: f32) -> ActivityConfig {
        ActivityConfig {
            active: 1.5 * size,
            reduced: 3.0 * size,
            focus: Tag(0),
            reduced_every: viso_behavior::DEFAULT_REDUCED_EVERY,
        }
    }

    /// For the world of `module`: [`for_cells`](Self::for_cells) of its
    /// `[world] cell_size`, its reduced regions at its `[world]
    /// reduced_every`; `None` without a cell size, as one region is always
    /// active.
    pub fn for_module(module: &viso_behavior::Module) -> Option<ActivityConfig> {
        let size = module.cell_size()?.get();
        Some(ActivityConfig {
            reduced_every: module.reduced_every(),
            ..ActivityConfig::for_cells(size)
        })
    }
}

impl GameWorld {
    /// Sets the regions' activity from now on as `config` says, each tick
    /// before the first phase; `None` stops, and every region is active
    /// again. Between ticks: every peer of a session does it alike.
    pub fn set_activity(&self, config: Option<ActivityConfig>) {
        self.activity.set(config);
        match config {
            Some(_) => self.activity_step(),
            None => {
                self.store.borrow_mut().remove_resource::<Activities>();
            }
        }
    }

    /// Writes the regions' activity from the focus entities' places.
    pub(crate) fn activity_step(&self) {
        let Some(config) = self.activity.get() else {
            return;
        };
        let Some(size) = self.store.borrow().grid().map(|g| g.cell) else {
            return;
        };
        let foci: Vec<[f32; 2]> = self
            .tagged(config.focus)
            .into_iter()
            .filter_map(|id| self.position(id))
            .map(|p| [p.x, p.z])
            .collect();
        let mut levels: BTreeMap<u32, Activity> = BTreeMap::new();
        for &[x, z] in &foci {
            let reach = config.reduced.max(config.active);
            let (x0, z0) = RegionGrid::cell_at(size, x - reach, z - reach);
            let (x1, z1) = RegionGrid::cell_at(size, x + reach, z + reach);
            for cx in x0..=x1 {
                for cz in z0..=z1 {
                    let axis = |v: f32, c: i32| {
                        let low = c as f32 * size;
                        (low - v).max(v - (low + size)).max(0.0)
                    };
                    let (dx, dz) = (axis(x, cx), axis(z, cz));
                    let d = (dx * dx + dz * dz).sqrt();
                    let level = if d <= config.active {
                        Activity::Active
                    } else if d <= config.reduced {
                        Activity::Reduced
                    } else {
                        continue;
                    };
                    let at = levels.entry(RegionGrid::region(cx, cz)).or_insert(level);
                    *at = (*at).min(level);
                }
            }
        }
        let mut store = self.store.borrow_mut();
        // From the activities before, so each region keeps the tick it took
        // its activity.
        let mut next = match store.resource::<Activities>() {
            Some(a) if a.reduced_every() == config.reduced_every.max(1) => a.clone(),
            _ => Activities::new(Activity::Dormant, config.reduced_every),
        };
        next.set_all(self.tick.get(), levels, Activity::Dormant);
        if store.resource::<Activities>() != Some(&next) {
            store.insert_resource(next);
        }
    }
}
