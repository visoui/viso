//! The persistent GPU data path.
//!
//! A frame's instance data lives in long-lived device buffers that persist
//! across frames, not in buffers rebuilt from scratch every frame. The renderer
//! lowers the retained scene into dense per-family instance arrays in draw
//! order (unchanged between frames when nothing moves); the [`InstancePool`]
//! owns the device buffer backing each family and uploads only the slots whose
//! bytes actually changed since the previous frame.
//!
//! This is the difference between "hover dirties one quad" costing a single
//! small [`write_buffer`] and costing a full-buffer re-upload of every instance
//! in the scene. A pool keeps a CPU shadow of what currently sits in its device
//! buffer, diffs the freshly lowered array against it slot by slot, and writes
//! back only the changed runs — so an unchanged frame performs zero uploads and
//! a one-slot change performs one minimal upload.
//!
//! A leaf family's [`FamilyPool`] keeps no shadow. Where the backend maps its
//! buffers ([`mapped_buffer`]) it skips the upload too: the renderer lowers
//! into a [`LoweredArray`] that lies in a buffer of a small ring no frame in
//! flight reads, and the slots a frame did not rewrite are brought over from
//! the buffer shown before it. Elsewhere the array is itself what the device
//! buffer holds: a frame lowers over it, noting the slots whose bytes it
//! changes, and those go up.
//!
//! [`write_buffer`]: viso_gpu::GpuBackend::write_buffer
//! [`mapped_buffer`]: viso_gpu::GpuBackend::mapped_buffer

mod coalescer;
mod instance_pool;
mod lowered;
mod resident;

pub use coalescer::{GAP_THRESHOLD, Range, Runs, coalesce};
pub use instance_pool::{InstancePool, SHRINK_AFTER, SHRINK_FLOOR};
pub use lowered::{FamilyPool, LoweredArray};
pub(crate) use resident::{Lowered, Owner, ResidentMeshes};
