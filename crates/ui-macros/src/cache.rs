//! A cache of `view!` expansions under `<target>/viso/expand`, so a Rust edit
//! that re-runs a crate's macros does not recompile the `.vs` files it mounts.
//!
//! An entry is keyed by what the form was given (the macro, its tokens, the
//! invoking crate and file) and by the build of this macro crate: the path,
//! size and modification time of the loaded dylib, which every change to it or
//! to anything it links (the compiler included) rewrites. The entry lists the
//! files the expansion depends on, every `include_str!`/`include_bytes!` it
//! emits plus the crate's `Cargo.toml`, each with a hash of its contents; a
//! hit needs every one unchanged. Only successful expansions are stored.
//! `VISO_EXPAND_CACHE=0` turns the cache off.

use std::fmt::Write as _;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::OnceLock;

use proc_macro2::{TokenStream, TokenTree};

/// The first line of an entry; a format change bumps it.
const MAGIC: &str = "viso-expand 1";

/// The cache key of the form `kind` given `input`, when the cache is on.
pub fn key(kind: &str, input: &str) -> Option<u64> {
    let build = build_id()?;
    let mut h = DefaultHasher::new();
    (MAGIC, kind, input, build).hash(&mut h);
    for var in ["CARGO_MANIFEST_DIR", "CARGO_PKG_NAME", "CARGO_CRATE_NAME"] {
        std::env::var_os(var).hash(&mut h);
    }
    crate::package::invoking_file().hash(&mut h);
    Some(h.finish())
}

/// The cached expansion of `key`, when every file it depends on is as it
/// was.
pub fn lookup(key: u64) -> Option<TokenStream> {
    let text = std::fs::read_to_string(entry(key)?).ok()?;
    let mut lines = text.split_inclusive('\n');
    if lines.next()?.trim_end() != MAGIC {
        return None;
    }
    let mut at = MAGIC.len() + 1;
    for line in lines {
        at += line.len();
        let line = line.trim_end_matches('\n');
        if line == "---" {
            return TokenStream::from_str(&text[at..]).ok();
        }
        let (hash, path) = line.split_once(' ')?;
        if u64::from_str_radix(hash, 16).ok()? != file_hash(Path::new(path))? {
            return None;
        }
    }
    None
}

/// Stores `tokens` as the expansion of `key`. A failure to write leaves the
/// cache as it was.
pub fn store(key: u64, tokens: &TokenStream) {
    let Some(path) = entry(key) else {
        return;
    };
    let mut deps = Vec::new();
    included(tokens.clone(), &mut deps);
    if let Some(dir) = std::env::var_os("CARGO_MANIFEST_DIR") {
        deps.push(PathBuf::from(dir).join("Cargo.toml"));
    }
    deps.sort();
    deps.dedup();
    let mut text = format!("{MAGIC}\n");
    for dep in &deps {
        let (Some(hash), Some(name)) = (file_hash(dep), dep.to_str()) else {
            // A dependency that cannot be read or named cannot be checked.
            return;
        };
        let _ = writeln!(text, "{hash:016x} {name}");
    }
    text.push_str("---\n");
    text.push_str(&tokens.to_string());
    let Some(dir) = path.parent() else {
        return;
    };
    if std::fs::create_dir_all(dir).is_err() {
        return;
    }
    // Written aside, then renamed over the entry, so a concurrent reader
    // sees the old entry or the new one, never half of one.
    let partial = dir.join(format!("{key:016x}.{}.tmp", std::process::id()));
    if std::fs::write(&partial, text).is_ok() && std::fs::rename(&partial, &path).is_err() {
        let _ = std::fs::remove_file(&partial);
    }
}

/// The paths of every `include_str!`/`include_bytes!` in `tokens`.
fn included(tokens: TokenStream, out: &mut Vec<PathBuf>) {
    let mut trees = tokens.into_iter().peekable();
    while let Some(tree) = trees.next() {
        match tree {
            TokenTree::Ident(ident) if ident == "include_str" || ident == "include_bytes" => {
                if !matches!(trees.peek(), Some(TokenTree::Punct(p)) if p.as_char() == '!') {
                    continue;
                }
                trees.next();
                if let Some(TokenTree::Group(group)) = trees.next() {
                    let path = syn::parse2::<syn::LitStr>(group.stream()).ok();
                    out.extend(path.map(|lit| PathBuf::from(lit.value())));
                }
            }
            TokenTree::Group(group) => included(group.stream(), out),
            _ => {}
        }
    }
}

/// The hash of the contents of the file at `path`.
fn file_hash(path: &Path) -> Option<u64> {
    let bytes = std::fs::read(path).ok()?;
    let mut h = DefaultHasher::new();
    bytes.hash(&mut h);
    Some(h.finish())
}

/// The file of entry `key`.
fn entry(key: u64) -> Option<PathBuf> {
    Some(dir()?.join(format!("{key:016x}")))
}

/// `<target>/viso/expand`: beside the `deps` directory the dylib was loaded
/// from.
fn dir() -> Option<&'static Path> {
    static DIR: OnceLock<Option<PathBuf>> = OnceLock::new();
    DIR.get_or_init(|| {
        let dylib = PathBuf::from(dylib()?);
        let deps = dylib.ancestors().find(|p| p.ends_with("deps"))?;
        Some(deps.parent()?.parent()?.join("viso").join("expand"))
    })
    .as_deref()
}

/// This build of the macro crate, or `None` when the cache is off or the
/// build cannot be told.
fn build_id() -> Option<&'static str> {
    static ID: OnceLock<Option<String>> = OnceLock::new();
    ID.get_or_init(|| {
        if std::env::var_os("VISO_EXPAND_CACHE").is_some_and(|v| v == "0") {
            return None;
        }
        let path = dylib()?;
        let meta = std::fs::metadata(&path).ok()?;
        let modified = meta.modified().ok()?;
        let since = modified.duration_since(std::time::UNIX_EPOCH).ok()?;
        Some(format!("{path}:{}:{}", meta.len(), since.as_nanos()))
    })
    .as_deref()
}

/// The path of the dylib this code was loaded from.
#[cfg(unix)]
fn dylib() -> Option<String> {
    use std::ffi::{CStr, c_char, c_int, c_void};

    #[repr(C)]
    struct DlInfo {
        fname: *const c_char,
        fbase: *mut c_void,
        sname: *const c_char,
        saddr: *mut c_void,
    }
    unsafe extern "C" {
        fn dladdr(addr: *const c_void, info: *mut DlInfo) -> c_int;
    }
    let mut info = DlInfo {
        fname: std::ptr::null(),
        fbase: std::ptr::null_mut(),
        sname: std::ptr::null(),
        saddr: std::ptr::null_mut(),
    };
    // SAFETY: `dladdr` reads the address of a function of this image and
    // writes `info`, a valid `Dl_info`; it keeps neither.
    let found = unsafe { dladdr(dylib as *const c_void, &mut info) };
    if found == 0 || info.fname.is_null() {
        return None;
    }
    // SAFETY: on success `dli_fname` is a NUL-terminated path the loader
    // owns for as long as the image is loaded, which outlives this call.
    let name = unsafe { CStr::from_ptr(info.fname) };
    name.to_str().ok().map(str::to_owned)
}

/// The path of the dylib this code was loaded from.
#[cfg(windows)]
fn dylib() -> Option<String> {
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStringExt;

    const FROM_ADDRESS: u32 = 0x4;
    const UNCHANGED_REFCOUNT: u32 = 0x2;
    unsafe extern "system" {
        fn GetModuleHandleExW(flags: u32, name: *const u16, module: *mut *mut c_void) -> i32;
        fn GetModuleFileNameW(module: *mut c_void, name: *mut u16, size: u32) -> u32;
    }
    let mut module = std::ptr::null_mut();
    // SAFETY: with `FROM_ADDRESS` the name is an address inside this image;
    // `UNCHANGED_REFCOUNT` takes no reference to release.
    let found = unsafe {
        GetModuleHandleExW(
            FROM_ADDRESS | UNCHANGED_REFCOUNT,
            dylib as *const u16,
            &mut module,
        )
    };
    if found == 0 {
        return None;
    }
    let mut name = vec![0u16; 4096];
    // SAFETY: `name` holds `name.len()` units, which the call writes at most.
    let len = unsafe { GetModuleFileNameW(module, name.as_mut_ptr(), name.len() as u32) };
    if len == 0 || len as usize >= name.len() {
        return None;
    }
    std::ffi::OsString::from_wide(&name[..len as usize])
        .into_string()
        .ok()
}

#[cfg(not(any(unix, windows)))]
fn dylib() -> Option<String> {
    None
}
