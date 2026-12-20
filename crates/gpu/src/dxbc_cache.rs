//! Compiled HLSL kept on disk between runs, so a cold start reads the
//! bytecode `D3DCompile` made last time instead of compiling again.
//!
//! One file per stage, named by a hash of what was compiled: the source, the
//! entry, the profile and the compile flags. DXBC does not depend on the GPU
//! or its driver, so the file holds no device identity. Its header repeats
//! the source's length and a second hash of it, and a hash of the bytecode,
//! so a colliding name or a torn write is read as a miss.

use std::path::{Path, PathBuf};

const MAGIC: [u8; 8] = *b"VISODXBC";
/// Bumped when the file layout or the compiler's inputs change meaning.
const VERSION: u32 = 1;
const HEADER: usize = 8 + 4 + 8 * 4;

fn fnv1a(seed: u64, bytes: &[u8]) -> u64 {
    let mut h = seed;
    for &b in bytes {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

const SEED: u64 = 0xcbf2_9ce4_8422_2325;
/// A second seed, for the hash the header checks the source against.
const SOURCE_SEED: u64 = 0x6c62_272e_07bb_0142;

/// What one compile read: the source, its entry, the profile and the flags.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Compile<'a> {
    pub source: &'a str,
    pub entry: &'a str,
    pub profile: &'a [u8],
    pub flags: u32,
}

impl Compile<'_> {
    fn name(&self) -> String {
        let mut h = fnv1a(SEED, &VERSION.to_le_bytes());
        h = fnv1a(h, self.profile);
        h = fnv1a(h, &[0]);
        h = fnv1a(h, self.entry.as_bytes());
        h = fnv1a(h, &[0]);
        h = fnv1a(h, &self.flags.to_le_bytes());
        h = fnv1a(h, self.source.as_bytes());
        format!("{h:016x}.dxbc")
    }

    fn source_check(&self) -> (u64, u64) {
        (
            self.source.len() as u64,
            fnv1a(SOURCE_SEED, self.source.as_bytes()),
        )
    }
}

/// The file `compile`'s bytecode `code` is kept in.
fn encode(compile: &Compile<'_>, code: &[u8]) -> Vec<u8> {
    let (len, hash) = compile.source_check();
    let mut file = Vec::with_capacity(HEADER + code.len());
    file.extend_from_slice(&MAGIC);
    file.extend_from_slice(&VERSION.to_le_bytes());
    file.extend_from_slice(&len.to_le_bytes());
    file.extend_from_slice(&hash.to_le_bytes());
    file.extend_from_slice(&(code.len() as u64).to_le_bytes());
    file.extend_from_slice(&fnv1a(SEED, code).to_le_bytes());
    file.extend_from_slice(code);
    file
}

/// The bytecode `file` holds for `compile`, or `None` when it was written for
/// other source, by another layout, or is cut short or damaged.
fn parse<'f>(file: &'f [u8], compile: &Compile<'_>) -> Option<&'f [u8]> {
    if file.len() < HEADER || file[..8] != MAGIC {
        return None;
    }
    let u64_at = |at: usize| u64::from_le_bytes(file[at..at + 8].try_into().unwrap_or_default());
    let version = u32::from_le_bytes(file[8..12].try_into().ok()?);
    let (len, hash) = compile.source_check();
    if version != VERSION || u64_at(12) != len || u64_at(20) != hash {
        return None;
    }
    let code = &file[HEADER..];
    (u64_at(28) == code.len() as u64 && u64_at(36) == fnv1a(SEED, code)).then_some(code)
}

/// The directory the bytecode files live in, if the app keeps a cache.
#[cfg(target_os = "windows")]
pub(crate) fn dir() -> Option<PathBuf> {
    crate::cache_dir().map(|dir| dir.join("d3d12-dxbc"))
}

/// The bytecode kept in `dir` for `compile`.
pub(crate) fn load(dir: &Path, compile: &Compile<'_>) -> Option<Vec<u8>> {
    let file = std::fs::read(dir.join(compile.name())).ok()?;
    parse(&file, compile).map(<[u8]>::to_vec)
}

/// Keeps `code`, `compile`'s bytecode, in `dir`: written aside and renamed
/// into place, so a reader never sees half a file. A failure keeps nothing.
pub(crate) fn store(dir: &Path, compile: &Compile<'_>, code: &[u8]) {
    let name = compile.name();
    let path: PathBuf = dir.join(&name);
    let aside = dir.join(format!("{name}.{}.tmp", std::process::id()));
    let written = std::fs::create_dir_all(dir)
        .and_then(|()| std::fs::write(&aside, encode(compile, code)))
        .and_then(|()| std::fs::rename(&aside, &path));
    if written.is_err() {
        let _ = std::fs::remove_file(&aside);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn compile(source: &str) -> Compile<'_> {
        Compile {
            source,
            entry: "vs_main",
            profile: b"vs_5_1",
            flags: 1 << 15,
        }
    }

    #[test]
    fn kept_bytecode_reads_back_only_for_the_same_compile() {
        let dir = std::env::temp_dir().join(format!("viso-dxbc-{}", std::process::id()));
        let a = compile("float4 vs_main() : SV_Position { return 0; }");
        store(&dir, &a, b"DXBC-a");
        assert_eq!(load(&dir, &a).as_deref(), Some(&b"DXBC-a"[..]));
        let other_entry = Compile {
            entry: "ps_main",
            ..a
        };
        assert_eq!(load(&dir, &other_entry), None);
        assert_eq!(load(&dir, &compile("float4 vs_main() { return 1; }")), None);

        // A file whose header names other source, or whose code is cut, is a miss.
        let file = encode(&a, b"DXBC-a");
        assert_eq!(parse(&file, &a), Some(&b"DXBC-a"[..]));
        assert_eq!(parse(&file[..file.len() - 1], &a), None);
        assert_eq!(parse(&file, &compile("other")), None);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
