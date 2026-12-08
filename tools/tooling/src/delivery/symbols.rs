//! The program's debug symbols a package keeps beside it, so that the
//! frames of a crash report from the field can be named. `symbols/` beside
//! the package holds
//!
//! - macOS and iOS: `<bin>.dSYM`, which `dsymutil` packs as the program
//!   links; the program ships without its debug information;
//! - Windows: `<bin>.pdb`, which the linker writes beside the program;
//! - Linux: `<bin>.debug`, split off the program with `objcopy`; the
//!   program ships stripped, linked to it by name;
//! - Android: `native-debug-symbols.zip`, each ABI's library unstripped, as
//!   Play Console takes it; the package carries them stripped with the
//!   NDK's `llvm-objcopy`.
//!
//! The program is built with line tables (each frame's function, file and
//! line) unless the profile keeps all its debug information.

use std::path::{Path, PathBuf};
use std::process::Command;

use viso_package::android::{Abi, library_name};
use viso_package::archive::{self, Entry};

use super::Platform;
use crate::build::cargo::BuildFailure;

/// Where in `dist/<platform>/` the symbols go.
pub const DIR: &str = "symbols";

/// The archive of an Android package's symbols.
pub const ANDROID_ARCHIVE: &str = "native-debug-symbols.zip";

/// How a package's symbols are kept, by the platform's tools.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Splitter {
    /// `dsymutil`'s `.dSYM`, packed as the program links.
    Dsym,
    /// The MSVC linker's `.pdb`.
    Pdb,
    /// Split off the program with the `objcopy` at this path.
    Objcopy(PathBuf),
    /// Split off each library with the NDK's `llvm-objcopy`.
    Ndk,
}

/// How a package keeps its symbols.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Symbols {
    pub splitter: Splitter,
    /// Whether the program ships without its symbol table as well, as the
    /// profile's `strip` says.
    pub strip: bool,
}

impl Splitter {
    /// How `platform`'s package keeps its symbols on this machine, its
    /// program built for `triple`: `None` on the web, whose source maps are
    /// a setting of their own; `Err` says which tool is missing.
    pub fn find(platform: Platform, triple: Option<&str>) -> Result<Option<Splitter>, String> {
        Ok(Some(match platform {
            Platform::Web => return Ok(None),
            Platform::MacOs | Platform::Ios => Splitter::Dsym,
            Platform::Android => Splitter::Ndk,
            Platform::Windows if triple.is_none_or(|t| t.ends_with("-msvc")) => Splitter::Pdb,
            Platform::Windows | Platform::Linux => {
                Splitter::Objcopy(objcopy().ok_or_else(|| {
                    "no `objcopy` splits the debug symbols off the program: neither `objcopy` nor \
                 `llvm-objcopy` is on the path, nor `rust-objcopy` in the Rust toolchain"
                        .to_owned()
                })?)
            }
        }))
    }

    /// The Cargo profile settings a build keeping symbols takes in the
    /// place of its `debug` and `strip`: `full` keeps all debug information
    /// rather than line tables; `strip` is the profile's.
    pub fn cargo_config(&self, full: bool, strip: bool) -> Vec<(&'static str, String)> {
        let debug = if full {
            "true".to_owned()
        } else {
            "\"line-tables-only\"".to_owned()
        };
        let mut config = vec![("debug", debug)];
        match self {
            // `dsymutil` packs the debug information before the program is
            // stripped, of its debug map at least.
            Splitter::Dsym => {
                config.push(("split-debuginfo", "\"packed\"".to_owned()));
                let strip = if strip { "true" } else { "\"debuginfo\"" };
                config.push(("strip", strip.to_owned()));
            }
            // The linker writes no `.pdb` for a stripped build; the program
            // holds no symbols either way.
            Splitter::Pdb => config.push(("strip", "false".to_owned())),
            // Split after the build, which keeps them whole.
            Splitter::Objcopy(_) | Splitter::Ndk => config.push(("strip", "false".to_owned())),
        }
        config
    }

    /// What the program of a `platform` package keeping symbols links
    /// with beside the rest: on Linux, the build id its symbols are found
    /// by, which the system's toolchain may not give. Android links one
    /// into every build.
    pub fn rustc_args(&self, platform: Platform) -> &'static [&'static str] {
        match (self, platform) {
            (Splitter::Objcopy(_), Platform::Linux) => &["-Clink-arg=-Wl,--build-id=sha1"],
            _ => &[],
        }
    }

    /// The step that keeps them, as a reader follows it.
    pub fn step(&self) -> String {
        match self {
            Splitter::Dsym => format!("pack the debug symbols into {DIR}/ as a .dSYM"),
            Splitter::Pdb => format!("keep the linker's .pdb in {DIR}/"),
            Splitter::Objcopy(_) => {
                format!("split the debug symbols off the program into {DIR}/")
            }
            Splitter::Ndk => {
                format!("split each library's debug symbols into {DIR}/{ANDROID_ARCHIVE}")
            }
        }
    }
}

/// `objcopy` or `llvm-objcopy` on the path, else the Rust toolchain's
/// `rust-objcopy` or `llvm-objcopy`.
fn objcopy() -> Option<PathBuf> {
    let exe = |name: &str| format!("{name}{}", std::env::consts::EXE_SUFFIX);
    let on_path = std::env::var_os("PATH").and_then(|paths| {
        std::env::split_paths(&paths)
            .flat_map(|dir| ["objcopy", "llvm-objcopy"].map(|name| dir.join(exe(name))))
            .find(|path| path.is_file())
    });
    if on_path.is_some() {
        return on_path;
    }
    let rustc = std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());
    let sysroot = crate::process::capture(
        Command::new(rustc).args(["--print", "sysroot"]),
        Some(crate::process::QUICK),
    )
    .ok()?;
    let bin = Path::new(sysroot.stdout.trim())
        .join("lib/rustlib")
        .join(crate::build::host_triple()?)
        .join("bin");
    ["rust-objcopy", "llvm-objcopy"]
        .map(|name| bin.join(exe(name)))
        .into_iter()
        .find(|path| path.is_file())
}

/// What a package carries once its symbols are kept: the program and the
/// other ABIs' libraries, stripped where the symbols were split off them.
pub(super) struct Kept {
    pub exe: PathBuf,
    pub more: Vec<(Abi, PathBuf)>,
}

/// What [`keep`] keeps the symbols of.
pub(super) struct Program<'a> {
    /// The program, or the first ABI's library on Android.
    pub exe: &'a Path,
    /// The first ABI, on Android.
    pub abi: Option<Abi>,
    /// The library of each other ABI.
    pub more: &'a [(Abi, PathBuf)],
    /// The executable's name.
    pub bin: &'a str,
    /// The NDK's LLVM `bin` directory, on Android.
    pub ndk_bin: Option<&'a Path>,
}

/// Keeps the symbols of `program` in `out/symbols/`, splitting them off
/// in `scratch`.
pub(super) fn keep(
    symbols: &Symbols,
    program: &Program<'_>,
    out: &Path,
    scratch: &Path,
) -> Result<Kept, BuildFailure> {
    let dir = out.join(DIR);
    let _ = std::fs::remove_dir_all(scratch);
    for made in [&dir, scratch] {
        std::fs::create_dir_all(made)
            .map_err(|e| BuildFailure::Write(format!("{}: {e}", made.display())))?;
    }
    let exe = program.exe;
    let name = exe.file_name().unwrap_or_default().to_string_lossy();
    let unchanged = || Kept {
        exe: exe.to_owned(),
        more: program.more.to_vec(),
    };
    match &symbols.splitter {
        Splitter::Dsym => {
            let dsym = exe.with_file_name(format!("{name}.dSYM"));
            if !dsym.is_dir() {
                return Err(missing(&dsym));
            }
            let to = dir.join(dsym.file_name().unwrap_or_default());
            crate::build::copy_tree(&dsym, &to).map_err(|e| written(&to, e))?;
            Ok(unchanged())
        }
        Splitter::Pdb => {
            // Cargo names it as the crate, `-` turned to `_`.
            let stem = exe.file_stem().unwrap_or_default().to_string_lossy();
            let named = |stem: &str| exe.with_file_name(format!("{stem}.pdb"));
            let pdb = [named(&stem), named(&stem.replace('-', "_"))]
                .into_iter()
                .find(|pdb| pdb.is_file())
                .ok_or_else(|| missing(&named(&stem)))?;
            let to = dir.join(pdb.file_name().unwrap_or_default());
            std::fs::copy(&pdb, &to).map_err(|e| written(&to, e))?;
            Ok(unchanged())
        }
        Splitter::Objcopy(objcopy) => {
            let stem = exe.file_stem().unwrap_or_default().to_string_lossy();
            let debug = dir.join(format!("{stem}.debug"));
            split(objcopy, exe, &debug)?;
            let stripped = scratch.join(&*name);
            let mut link = std::ffi::OsString::from("--add-gnu-debuglink=");
            link.push(&debug);
            strip(objcopy, symbols.strip, exe, &stripped, Some(&link))?;
            Ok(Kept {
                exe: stripped,
                more: program.more.to_vec(),
            })
        }
        Splitter::Ndk => {
            let objcopy = program
                .ndk_bin
                .map(|bin| bin.join(format!("llvm-objcopy{}", std::env::consts::EXE_SUFFIX)))
                .filter(|objcopy| objcopy.is_file())
                .ok_or_else(|| {
                    BuildFailure::Tool(
                        "the NDK has no `llvm-objcopy` to strip the libraries with".to_owned(),
                    )
                })?;
            let lib = format!("lib{}.so", library_name(program.bin));
            let first = program.abi.map(|abi| (abi, exe.to_owned()));
            let mut entries = Vec::new();
            let mut stripped = Vec::new();
            for (abi, library) in first.into_iter().chain(program.more.iter().cloned()) {
                let data = std::fs::read(&library)
                    .map_err(|e| BuildFailure::Package(format!("{}: {e}", library.display())))?;
                entries.push(Entry::file(format!("{}/{lib}", abi.as_str()), data));
                let to = scratch.join(abi.as_str()).join(&lib);
                std::fs::create_dir_all(scratch.join(abi.as_str())).map_err(|e| written(&to, e))?;
                strip(&objcopy, symbols.strip, &library, &to, None)?;
                stripped.push((abi, to));
            }
            archive::zip(&mut entries, &dir.join(ANDROID_ARCHIVE))
                .map_err(BuildFailure::Package)?;
            let mut stripped = stripped.into_iter();
            let exe = stripped
                .next()
                .map_or_else(|| exe.to_owned(), |(_, exe)| exe);
            Ok(Kept {
                exe,
                more: stripped.collect(),
            })
        }
    }
}

/// Writes the debug information of `program` alone to `to`.
fn split(objcopy: &Path, program: &Path, to: &Path) -> Result<(), BuildFailure> {
    let mut command = Command::new(objcopy);
    command.arg("--only-keep-debug").arg(program).arg(to);
    crate::process::run(&mut command, None)
        .map(drop)
        .map_err(BuildFailure::Package)
}

/// Writes `program` to `to` without its debug information, and without
/// its symbol table when `all`; linked to its symbols by `link`.
fn strip(
    objcopy: &Path,
    all: bool,
    program: &Path,
    to: &Path,
    link: Option<&std::ffi::OsStr>,
) -> Result<(), BuildFailure> {
    let mut command = Command::new(objcopy);
    command.arg(if all { "--strip-all" } else { "--strip-debug" });
    if let Some(link) = link {
        command.arg(link);
    }
    command.arg(program).arg(to);
    crate::process::run(&mut command, None)
        .map(drop)
        .map_err(BuildFailure::Package)
}

fn missing(path: &Path) -> BuildFailure {
    BuildFailure::Package(format!(
        "the build wrote no `{}` to keep as the symbols",
        path.display()
    ))
}

fn written(path: &Path, error: std::io::Error) -> BuildFailure {
    BuildFailure::Write(format!("{}: {error}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_platform_keeps_its_symbols_with_its_own_tools() {
        assert_eq!(Splitter::find(Platform::Web, None), Ok(None));
        assert_eq!(
            Splitter::find(Platform::Ios, None),
            Ok(Some(Splitter::Dsym))
        );
        assert_eq!(
            Splitter::find(Platform::Windows, Some("x86_64-pc-windows-msvc")),
            Ok(Some(Splitter::Pdb))
        );
        assert_eq!(
            Splitter::find(Platform::Android, None),
            Ok(Some(Splitter::Ndk))
        );
        // A Linux program is found by its build id.
        let objcopy = Splitter::Objcopy(PathBuf::from("objcopy"));
        assert_eq!(
            objcopy.rustc_args(Platform::Linux),
            ["-Clink-arg=-Wl,--build-id=sha1"]
        );
        assert!(objcopy.rustc_args(Platform::Windows).is_empty());
        assert!(Splitter::Dsym.rustc_args(Platform::MacOs).is_empty());
    }

    #[test]
    fn a_build_keeping_symbols_has_line_tables_and_strips_only_after() {
        let config = |splitter: Splitter, full, strip| {
            splitter
                .cargo_config(full, strip)
                .into_iter()
                .map(|(key, value)| format!("{key}={value}"))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            config(Splitter::Dsym, false, false),
            [
                "debug=\"line-tables-only\"",
                "split-debuginfo=\"packed\"",
                "strip=\"debuginfo\""
            ]
        );
        assert_eq!(
            config(Splitter::Dsym, true, true),
            ["debug=true", "split-debuginfo=\"packed\"", "strip=true"]
        );
        assert_eq!(
            config(Splitter::Pdb, false, true),
            ["debug=\"line-tables-only\"", "strip=false"]
        );
        assert_eq!(
            config(Splitter::Ndk, false, true),
            ["debug=\"line-tables-only\"", "strip=false"]
        );
    }

    /// An `objcopy` that writes what it was asked into its output.
    #[cfg(unix)]
    fn fake_objcopy(dir: &Path) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let tool = dir.join("objcopy");
        std::fs::write(
            &tool,
            "#!/bin/sh\nfor last; do :; done\necho \"$@\" > \"$last\"\n",
        )
        .unwrap();
        std::fs::set_permissions(&tool, std::fs::Permissions::from_mode(0o755)).unwrap();
        tool
    }

    #[cfg(unix)]
    #[test]
    fn an_android_package_s_symbols_are_each_abi_s_whole_library() {
        let dir = std::env::temp_dir().join(format!("viso-symbols-ndk-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let ndk = dir.join("ndk");
        std::fs::create_dir_all(&ndk).unwrap();
        std::fs::rename(fake_objcopy(&dir), ndk.join("llvm-objcopy")).unwrap();
        let (arm, x86) = (dir.join("arm64"), dir.join("x86_64"));
        std::fs::write(&arm, b"arm64 library").unwrap();
        std::fs::write(&x86, b"x86_64 library").unwrap();
        let more = [(Abi::X86_64, x86.clone())];
        let program = Program {
            exe: &arm,
            abi: Some(Abi::Arm64),
            more: &more,
            bin: "my-app",
            ndk_bin: Some(&ndk),
        };
        let symbols = Symbols {
            splitter: Splitter::Ndk,
            strip: true,
        };
        let out = dir.join("out");
        let kept = keep(&symbols, &program, &out, &dir.join("scratch")).unwrap();
        let entries =
            archive::unzip(&std::fs::read(out.join(DIR).join(ANDROID_ARCHIVE)).unwrap()).unwrap();
        let names: Vec<(&str, &[u8])> = entries
            .iter()
            .map(|e| (e.name.as_str(), e.data.as_slice()))
            .collect();
        assert_eq!(
            names,
            [
                ("arm64-v8a/libmy_app.so", &b"arm64 library"[..]),
                ("x86_64/libmy_app.so", &b"x86_64 library"[..]),
            ]
        );
        let stripped = std::fs::read_to_string(&kept.exe).unwrap();
        assert_eq!(
            stripped.trim(),
            format!("--strip-all {} {}", arm.display(), kept.exe.display())
        );
        assert!(kept.exe.ends_with("arm64-v8a/libmy_app.so"));
        assert_eq!(kept.more.len(), 1);
        assert_eq!(kept.more[0].0, Abi::X86_64);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn a_linux_program_ships_linked_to_the_symbols_split_off_it() {
        let dir = std::env::temp_dir().join(format!("viso-symbols-elf-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let objcopy = fake_objcopy(&dir);
        let exe = dir.join("my-app");
        std::fs::write(&exe, b"program").unwrap();
        let program = Program {
            exe: &exe,
            abi: None,
            more: &[],
            bin: "my-app",
            ndk_bin: None,
        };
        let symbols = Symbols {
            splitter: Splitter::Objcopy(objcopy),
            strip: false,
        };
        let out = dir.join("out");
        let kept = keep(&symbols, &program, &out, &dir.join("scratch")).unwrap();
        let debug = out.join(DIR).join("my-app.debug");
        assert_eq!(
            std::fs::read_to_string(&debug).unwrap().trim(),
            format!("--only-keep-debug {} {}", exe.display(), debug.display())
        );
        assert_eq!(
            std::fs::read_to_string(&kept.exe).unwrap().trim(),
            format!(
                "--strip-debug --add-gnu-debuglink={} {} {}",
                debug.display(),
                exe.display(),
                kept.exe.display()
            )
        );
        assert_ne!(kept.exe, exe);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_dsym_the_build_did_not_write_fails_the_package() {
        let dir = std::env::temp_dir().join(format!("viso-symbols-dsym-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("my-app.dSYM/Contents")).unwrap();
        std::fs::write(dir.join("my-app.dSYM/Contents/Info.plist"), b"plist").unwrap();
        let exe = dir.join("my-app");
        std::fs::write(&exe, b"program").unwrap();
        let symbols = Symbols {
            splitter: Splitter::Dsym,
            strip: true,
        };
        let program = |exe| Program {
            exe,
            abi: None,
            more: &[],
            bin: "my-app",
            ndk_bin: None,
        };
        let out = dir.join("out");
        let kept = keep(&symbols, &program(&exe), &out, &dir.join("scratch")).unwrap();
        assert_eq!(kept.exe, exe);
        assert!(
            out.join(DIR)
                .join("my-app.dSYM/Contents/Info.plist")
                .is_file()
        );
        let other = dir.join("other");
        assert!(matches!(
            keep(&symbols, &program(&other), &out, &dir.join("scratch")),
            Err(BuildFailure::Package(_))
        ));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
