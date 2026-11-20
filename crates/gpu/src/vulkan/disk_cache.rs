//! The pipeline cache kept on disk between runs: loaded into the device's
//! `VkPipelineCache` when it opens, written back when the device closes and
//! when a surface goes (an Android app sent to the background may be killed
//! without closing its device).
//!
//! The file leads with our own header — the device's vendor, device and
//! driver version, its pipeline cache UUID, the data's length and an FNV-1a
//! hash — so a file from another GPU, another driver or a torn write is
//! never handed to the driver: some drivers do not survive bad data.

use std::path::{Path, PathBuf};

use ash::vk;

const MAGIC: [u8; 8] = *b"VISOVKPC";
const HEADER: usize = 8 + 4 * 3 + vk::UUID_SIZE + 8 + 8;
const FILE: &str = "vulkan-pipelines.bin";

/// The device a cache file belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Identity {
    vendor: u32,
    device: u32,
    driver: u32,
    uuid: [u8; vk::UUID_SIZE],
}

impl Identity {
    pub(super) fn of(props: &vk::PhysicalDeviceProperties) -> Self {
        Self {
            vendor: props.vendor_id,
            device: props.device_id,
            driver: props.driver_version,
            uuid: props.pipeline_cache_uuid,
        }
    }
}

/// Where the cache of this process lives, if the app keeps one.
pub(super) struct DiskCache {
    path: PathBuf,
    identity: Identity,
    /// How many bytes the file on disk holds: a cache that has not grown
    /// past it is not written again.
    saved: usize,
}

fn fnv1a(bytes: &[u8]) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for &b in bytes {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

/// The cache data `file` holds for `identity`, or `None` when it belongs to
/// another device or driver, or is cut short or damaged.
pub(super) fn parse(file: &[u8], identity: Identity) -> Option<&[u8]> {
    if file.len() < HEADER || file[..8] != MAGIC {
        return None;
    }
    let u32_at = |at: usize| u32::from_le_bytes(file[at..at + 4].try_into().unwrap());
    let u64_at = |at: usize| u64::from_le_bytes(file[at..at + 8].try_into().unwrap());
    let mut uuid = [0u8; vk::UUID_SIZE];
    uuid.copy_from_slice(&file[20..20 + vk::UUID_SIZE]);
    let found = Identity {
        vendor: u32_at(8),
        device: u32_at(12),
        driver: u32_at(16),
        uuid,
    };
    let len = usize::try_from(u64_at(20 + vk::UUID_SIZE)).ok()?;
    let hash = u64_at(28 + vk::UUID_SIZE);
    let data = file.get(HEADER..)?;
    (found == identity && data.len() == len && fnv1a(data) == hash).then_some(data)
}

/// `data` as the file holding it for `identity`.
pub(super) fn encode(data: &[u8], identity: Identity) -> Vec<u8> {
    let mut out = Vec::with_capacity(HEADER + data.len());
    out.extend_from_slice(&MAGIC);
    out.extend_from_slice(&identity.vendor.to_le_bytes());
    out.extend_from_slice(&identity.device.to_le_bytes());
    out.extend_from_slice(&identity.driver.to_le_bytes());
    out.extend_from_slice(&identity.uuid);
    out.extend_from_slice(&(data.len() as u64).to_le_bytes());
    out.extend_from_slice(&fnv1a(data).to_le_bytes());
    out.extend_from_slice(data);
    out
}

/// Write `bytes` to `path` through a file beside it, so a reader sees the
/// old file or the new one, never a part.
fn write_replacing(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let next = path.with_extension("next");
    std::fs::write(&next, bytes)?;
    std::fs::rename(&next, path)
}

impl DiskCache {
    /// The cache of the app's cache directory for `identity`, with the data
    /// it holds for that device (empty without a file or for another one).
    pub(super) fn open(identity: Identity) -> Option<(Self, Vec<u8>)> {
        let path = crate::cache_dir()?.join(FILE);
        let file = std::fs::read(&path).unwrap_or_default();
        let data = parse(&file, identity)
            .map(<[u8]>::to_vec)
            .unwrap_or_default();
        let saved = data.len();
        Some((
            Self {
                path,
                identity,
                saved,
            },
            data,
        ))
    }

    /// Write `cache`'s data back if it grew since it was read or last
    /// written.
    ///
    /// # Safety
    /// `cache` was created on `device`, which is live.
    pub(super) unsafe fn save(&mut self, device: &ash::Device, cache: vk::PipelineCache) {
        // SAFETY: the caller's contract.
        let Ok(data) = (unsafe { device.get_pipeline_cache_data(cache) }) else {
            return;
        };
        if data.len() <= self.saved {
            return;
        }
        match write_replacing(&self.path, &encode(&data, self.identity)) {
            Ok(()) => self.saved = data.len(),
            Err(e) => eprintln!(
                "[viso] warning: cannot write the pipeline cache `{}`: {e}",
                self.path.display()
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn identity() -> Identity {
        Identity {
            vendor: 0x10de,
            device: 0x2684,
            driver: 7,
            uuid: [3; vk::UUID_SIZE],
        }
    }

    #[test]
    fn a_cache_reads_back_for_its_device_only() {
        let data = b"driver blob".as_slice();
        let file = encode(data, identity());
        assert_eq!(parse(&file, identity()), Some(data));
        let other = Identity {
            driver: 8,
            ..identity()
        };
        assert_eq!(parse(&file, other), None, "a new driver starts afresh");
        assert_eq!(parse(&file[..file.len() - 1], identity()), None, "torn");
        let mut flipped = file.clone();
        *flipped.last_mut().unwrap() ^= 1;
        assert_eq!(parse(&flipped, identity()), None, "damaged");
        assert_eq!(parse(b"", identity()), None);
    }
}
