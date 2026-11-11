//! Bodies the renderer keeps the rows of: each body a row of a bucket of
//! one mesh, material, winding and cluster, held across frames, so a frame
//! writes the rows that changed and the lane uploads only the pages they
//! fall in.
//!
//! The caller's rows are written in place; a frame holds a snapshot of
//! them by `Arc`, as it holds a group, which copies only the pages written
//! since the last and shares the rest, and the lane, comparing each page's
//! version with the one it uploaded, writes only the pages it draws that
//! differ. Moving bodies carry
//! their latest step's motion in their rows, and the vertex shader draws
//! them back along it by the frame's lag: between steps nothing is written.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use super::{MaterialId, MeshId, SceneInstance};

/// How many rows a page holds: the unit a write copies and the lane
/// uploads and culls.
pub const BODY_PAGE: usize = 32;

/// No place.
const NONE: u32 = u32::MAX;

/// The next set's key.
static NEXT_KEY: AtomicU64 = AtomicU64::new(1);

/// One page of a bucket's rows, and the write that changed it last.
#[derive(Debug, Clone)]
pub(crate) struct BodyPage {
    pub(crate) rows: [SceneInstance; BODY_PAGE],
    pub(crate) version: u64,
}

/// The rows of one mesh in one material, turned alike, in one cluster:
/// the set's bucket as a frame holds it.
#[derive(Debug, Clone)]
pub(crate) struct BodyBucket {
    pub(crate) material: MaterialId,
    pub(crate) mesh: MeshId,
    pub(crate) mirrored: bool,
    /// How many rows it holds, the first of its pages'.
    pub(crate) len: u32,
    /// The write that changed it last.
    pub(crate) version: u64,
    pub(crate) pages: Vec<Arc<BodyPage>>,
}

/// What a frame draws of a [`SceneBodies`]: its buckets as the latest write
/// left them.
#[derive(Debug, Clone)]
pub struct BodySet {
    /// Its identity in the lane's cache.
    pub(crate) key: u64,
    /// The write that changed it last.
    pub(crate) version: u64,
    pub(crate) buckets: Vec<Arc<BodyBucket>>,
}

/// A frame's hold on a set: the same set at the same write.
#[derive(Debug, Clone)]
pub(crate) struct BodiesRef(pub(crate) Arc<BodySet>);

impl PartialEq for BodiesRef {
    fn eq(&self, other: &BodiesRef) -> bool {
        self.0.key == other.0.key && self.0.version == other.0.version
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct BucketKey {
    material: MaterialId,
    mesh: MeshId,
    mirrored: bool,
    cluster: u32,
}

/// One bucket as the caller writes it: its rows in place, and by page the
/// write that changed it last.
#[derive(Debug)]
struct Working {
    key: BucketKey,
    rows: Vec<SceneInstance>,
    pages: Vec<u64>,
    version: u64,
}

/// Bodies drawn from rows the renderer keeps
/// ([`SceneFrame::push_bodies`](super::SceneFrame::push_bodies)): each a
/// key of the caller's, set to an instance of a mesh in a material within
/// a cluster (a cell of the world, say), which the lane culls by the box of
/// each page of rows. A write changes only that body's row, in place; a
/// frame takes the set as the writes left it, sharing every page no write
/// touched since the frame before, and the lane uploads only the pages
/// written since it last drew them.
///
/// A blended material's rows are not drawn: a set draws among the opaque
/// meshes, unsorted. Skinned meshes are not drawn either.
#[derive(Debug)]
pub struct SceneBodies {
    /// The set as the last frame took it.
    set: Arc<BodySet>,
    buckets: Vec<Working>,
    /// By key: its bucket and row, or `(NONE, NONE)`.
    at: Vec<(u32, u32)>,
    /// By bucket: the key of each row.
    keys: Vec<Vec<u32>>,
    bucket_of: HashMap<BucketKey, u32>,
    live: usize,
    /// The latest write.
    version: u64,
}

impl Default for SceneBodies {
    fn default() -> SceneBodies {
        SceneBodies {
            set: Arc::new(BodySet {
                key: NEXT_KEY.fetch_add(1, Ordering::Relaxed),
                version: 0,
                buckets: Vec::new(),
            }),
            buckets: Vec::new(),
            at: Vec::new(),
            keys: Vec::new(),
            bucket_of: HashMap::new(),
            live: 0,
            version: 0,
        }
    }
}

impl SceneBodies {
    pub fn new() -> SceneBodies {
        SceneBodies::default()
    }

    /// How many bodies it holds.
    pub fn len(&self) -> usize {
        self.live
    }

    pub fn is_empty(&self) -> bool {
        self.live == 0
    }

    /// The set as the writes left it, as a frame holds it: the pages
    /// written since the last call copied, every other shared.
    pub fn set(&mut self) -> &Arc<BodySet> {
        if self.set.version == self.version {
            return &self.set;
        }
        let set = Arc::make_mut(&mut self.set);
        set.version = self.version;
        set.buckets.truncate(self.buckets.len());
        for (b, w) in self.buckets.iter().enumerate() {
            if set.buckets.len() <= b {
                set.buckets.push(Arc::new(BodyBucket {
                    material: w.key.material,
                    mesh: w.key.mesh,
                    mirrored: w.key.mirrored,
                    len: 0,
                    version: 0,
                    pages: Vec::new(),
                }));
            }
            if set.buckets[b].version == w.version {
                continue;
            }
            let bucket = Arc::make_mut(&mut set.buckets[b]);
            // An emptied bucket's place goes to the last: another mesh,
            // material or winding.
            bucket.material = w.key.material;
            bucket.mesh = w.key.mesh;
            bucket.mirrored = w.key.mirrored;
            bucket.version = w.version;
            bucket.len = w.rows.len() as u32;
            bucket.pages.truncate(w.pages.len());
            for (p, &version) in w.pages.iter().enumerate() {
                if bucket
                    .pages
                    .get(p)
                    .is_some_and(|page| page.version == version)
                {
                    continue;
                }
                let from = &w.rows[p * BODY_PAGE..((p + 1) * BODY_PAGE).min(w.rows.len())];
                let mut rows = [SceneInstance::default(); BODY_PAGE];
                rows[..from.len()].copy_from_slice(from);
                let page = Arc::new(BodyPage { rows, version });
                match bucket.pages.get_mut(p) {
                    Some(slot) => *slot = page,
                    None => bucket.pages.push(page),
                }
            }
        }
        &self.set
    }

    /// Body `key`'s instance, if it holds it.
    pub fn get(&self, key: u32) -> Option<&SceneInstance> {
        let &(b, row) = self.at.get(key as usize)?;
        if b == NONE {
            return None;
        }
        self.buckets[b as usize].rows.get(row as usize)
    }

    /// Set body `key` to `instance` of `mesh` in `material`, within
    /// `cluster`: its row is written in place, or moved to the bucket of
    /// its new mesh, material, winding or cluster. An unchanged instance
    /// writes nothing; whether it wrote.
    pub fn put(
        &mut self,
        key: u32,
        mesh: impl Into<MeshId>,
        material: MaterialId,
        cluster: u32,
        instance: SceneInstance,
    ) -> bool {
        let want = BucketKey {
            material,
            mesh: mesh.into(),
            mirrored: instance.mirrors(),
            cluster,
        };
        let k = key as usize;
        if self.at.len() <= k {
            self.at.resize(k + 1, (NONE, NONE));
        }
        let (b, row) = self.at[k];
        if b != NONE {
            let w = &self.buckets[b as usize];
            if w.key == want {
                if w.rows[row as usize] == instance {
                    return false;
                }
                self.write(b, row, instance);
                return true;
            }
            self.take(key);
        }
        let b = match self.bucket_of.get(&want) {
            Some(&b) => b,
            None => {
                let b = self.buckets.len() as u32;
                self.buckets.push(Working {
                    key: want,
                    rows: Vec::new(),
                    pages: Vec::new(),
                    version: 0,
                });
                self.keys.push(Vec::new());
                self.bucket_of.insert(want, b);
                b
            }
        };
        let w = &mut self.buckets[b as usize];
        let row = w.rows.len() as u32;
        w.rows.push(instance);
        self.keys[b as usize].push(key);
        self.at[k] = (b, row);
        self.live += 1;
        self.write(b, row, instance);
        true
    }

    /// Forget body `key`: the bucket's last row moves into its place.
    pub fn remove(&mut self, key: u32) {
        if self.at.get(key as usize).is_some_and(|&(b, _)| b != NONE) {
            self.take(key);
        }
    }

    /// Forget every body.
    pub fn clear(&mut self) {
        let set = self.set.clone();
        *self = SceneBodies::default();
        // The same set, emptied: the lane frees what it held of it.
        self.version = set.version + 1;
        self.set = set;
    }

    fn take(&mut self, key: u32) {
        let (b, row) = self.at[key as usize];
        self.at[key as usize] = (NONE, NONE);
        self.live -= 1;
        let keys = &mut self.keys[b as usize];
        let last = keys.len() as u32 - 1;
        keys.swap_remove(row as usize);
        if row != last {
            let moved = keys[row as usize];
            self.at[moved as usize] = (b, row);
        }
        let w = &mut self.buckets[b as usize];
        w.rows.swap_remove(row as usize);
        if row != last {
            let instance = w.rows[row as usize];
            self.write(b, row, instance);
        }
        // The last row's page shrinks, its box with it.
        self.version += 1;
        let w = &mut self.buckets[b as usize];
        w.version = self.version;
        let p = last as usize / BODY_PAGE;
        w.pages[p] = self.version;
        w.pages.truncate(w.rows.len().div_ceil(BODY_PAGE));
        if w.rows.is_empty() {
            self.drop_bucket(b);
        }
    }

    /// Lets emptied bucket `b` go, the last bucket moving into its place,
    /// so the buckets are as many as the clusters bodies are in now, not
    /// every cluster they have been in.
    fn drop_bucket(&mut self, b: u32) {
        let gone = self.buckets.swap_remove(b as usize);
        self.keys.swap_remove(b as usize);
        self.bucket_of.remove(&gone.key);
        let Some(moved) = self.buckets.get_mut(b as usize) else {
            return;
        };
        self.bucket_of.insert(moved.key, b);
        for &key in &self.keys[b as usize] {
            self.at[key as usize].0 = b;
        }
        // Every page of it is new where it is now.
        self.version += 1;
        moved.version = self.version;
        moved.pages.fill(self.version);
    }

    fn write(&mut self, b: u32, row: u32, instance: SceneInstance) {
        self.version += 1;
        let w = &mut self.buckets[b as usize];
        w.rows[row as usize] = instance;
        w.version = self.version;
        let p = row as usize / BODY_PAGE;
        if w.pages.len() <= p {
            w.pages.resize(p + 1, 0);
        }
        w.pages[p] = self.version;
    }
}

impl BodySet {
    /// How many buckets it holds: one a mesh, material, winding and
    /// cluster its bodies are in.
    pub fn buckets(&self) -> usize {
        self.buckets.len()
    }

    /// How many rows its buckets hold.
    pub fn len(&self) -> usize {
        self.buckets.iter().map(|b| b.len as usize).sum()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}
