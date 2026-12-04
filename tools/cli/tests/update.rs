//! `viso update` and `viso upgrade` end to end, over a sparse index laid out
//! in a directory (`VISO_REGISTRY_INDEX`): what is newer, what this machine
//! can build, how the binary was installed, and which manifests move.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

/// This CLI's version, which `viso upgrade` moves a project to.
const CURRENT: &str = env!("CARGO_PKG_VERSION");

fn dir(label: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("update-{label}"));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(dir.join("index")).unwrap();
    dir
}

/// Lists `versions` of `name` in the index under `dir`, each
/// `version[:rust_version]`.
fn publish(dir: &Path, name: &str, versions: &[&str]) {
    let path = dir
        .join("index")
        .join(&name[..2])
        .join(&name[2..4])
        .join(name);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let lines: String = versions
        .iter()
        .map(|v| {
            let (vers, rust) = v.split_once(':').map_or((*v, None), |(v, r)| (v, Some(r)));
            let rust = rust.map_or_else(String::new, |r| format!(",\"rust_version\":\"{r}\""));
            format!(
                "{{\"name\":\"{name}\",\"vers\":\"{vers}\",\"deps\":[],\"cksum\":\"0\",\"features\":{{}},\"yanked\":false{rust}}}\n"
            )
        })
        .collect();
    fs::write(path, lines).unwrap();
}

fn viso(dir: &Path, cwd: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_viso"))
        .args(args)
        .current_dir(cwd)
        .env("VISO_REGISTRY_INDEX", dir.join("index"))
        .env("VISO_HOME", dir.join("home"))
        .env("CARGO_HOME", dir.join("cargo-home"))
        .output()
        .unwrap()
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8(bytes.to_vec()).unwrap()
}

/// A version past this CLI's: its minor moved on.
fn next(by: u64) -> String {
    let mut parts = CURRENT.split('.').map(|p| p.parse::<u64>().unwrap());
    let (major, minor) = (parts.next().unwrap(), parts.next().unwrap());
    format!("{major}.{}.0", minor + by)
}

#[test]
fn check_tells_the_newest_release_this_rust_builds() {
    let dir = dir("check");
    let (newer, newest) = (next(1), next(2));
    publish(
        &dir,
        "viso-cli",
        &[
            CURRENT,
            &newer,
            &format!("{newest}:999.0"),
            &format!("{}-beta.1", next(3)),
        ],
    );
    let out = viso(&dir, &dir, &["update", "--check"]);
    let stdout = text(&out.stdout);
    let stderr = text(&out.stderr);
    assert!(out.status.success(), "{stderr}");
    assert!(
        stdout.contains(&format!("viso {newer} is out, this is {CURRENT}")),
        "{stdout}"
    );
    assert!(stderr.contains("UPDATE_RUST"), "{stderr}");
    let record = fs::read_to_string(dir.join("home/update-check.json")).unwrap();
    assert!(
        record.contains(&format!("\"latest\":\"{newest}\"")),
        "{record}"
    );
}

#[test]
fn an_up_to_date_cli_says_so() {
    let dir = dir("current");
    publish(&dir, "viso-cli", &[CURRENT]);
    let out = viso(&dir, &dir, &["--json", "update", "--check"]);
    let stdout = text(&out.stdout);
    assert!(out.status.success(), "{stdout}");
    assert!(stdout.contains("\"available\":false"), "{stdout}");
}

#[test]
fn an_unpublished_cli_fails_with_its_code() {
    let dir = dir("unpublished");
    let out = viso(&dir, &dir, &["update", "--check"]);
    assert_eq!(out.status.code(), Some(3));
    assert!(text(&out.stderr).contains("RELEASE_UNPUBLISHED"));
}

#[test]
fn a_cli_cargo_did_not_install_is_not_replaced() {
    let dir = dir("unknown");
    publish(&dir, "viso-cli", &[CURRENT, &next(1)]);
    let out = viso(&dir, &dir, &["update"]);
    let stderr = text(&out.stderr);
    assert_eq!(out.status.code(), Some(2), "{stderr}");
    assert!(stderr.contains("UPDATE_SOURCE"), "{stderr}");
    assert!(
        stderr.contains(&format!(
            "cargo install viso-cli --version {} --locked",
            next(1)
        )),
        "{stderr}"
    );
}

/// A project whose manifest takes `viso` at `version`, and crates that
/// must stay.
fn project(dir: &Path, version: &str) -> PathBuf {
    let root = dir.join("app");
    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(root.join("Viso.toml"), "[package]\nname = \"app\"\n").unwrap();
    fs::write(
        root.join("Cargo.toml"),
        format!(
            "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n\
             [dependencies]\n\
             viso = {{ version = \"{version}\", default-features = false }}\n\
             viso-net = \"={version}\"\n\
             viso-local = {{ path = \"../local\" }}\n\
             serde = \"1\"\n"
        ),
    )
    .unwrap();
    root
}

#[test]
fn upgrade_moves_the_framework_crates_the_registry_has() {
    let dir = dir("upgrade");
    let root = project(&dir, "0.0.1");
    publish(&dir, "viso", &["0.0.1", CURRENT]);
    publish(&dir, "viso-net", &["0.0.1"]);

    let dry = viso(&dir, &root, &["upgrade", "--dry-run"]);
    let stdout = text(&dry.stdout);
    assert!(dry.status.success(), "{}", text(&dry.stderr));
    assert!(
        stdout.contains(&format!("viso \"0.0.1\" → \"{CURRENT}\"")),
        "{stdout}"
    );
    assert!(stdout.contains("viso-net kept at \"=0.0.1\""), "{stdout}");
    assert!(stdout.contains("dry run"), "{stdout}");
    let manifest = fs::read_to_string(root.join("Cargo.toml")).unwrap();
    assert!(manifest.contains("version = \"0.0.1\""));

    let out = viso(&dir, &root, &["upgrade"]);
    assert!(out.status.success(), "{}", text(&out.stderr));
    let manifest = fs::read_to_string(root.join("Cargo.toml")).unwrap();
    assert!(
        manifest.contains(&format!(
            "viso = {{ version = \"{CURRENT}\", default-features = false }}"
        )),
        "{manifest}"
    );
    assert!(manifest.contains("viso-net = \"=0.0.1\""), "{manifest}");
    assert!(manifest.contains("viso-local = { path = \"../local\" }"));

    let again = viso(&dir, &root, &["upgrade"]);
    assert!(text(&again.stdout).contains(&format!("the project is on viso {CURRENT}")));
}

#[test]
fn upgrade_refuses_a_project_past_the_cli() {
    let dir = dir("ahead");
    let root = project(&dir, &next(1));
    let out = viso(&dir, &root, &["upgrade"]);
    assert_eq!(out.status.code(), Some(2));
    assert!(text(&out.stderr).contains("UPGRADE_AHEAD"));
}

#[test]
fn upgrade_needs_viso_on_the_registry() {
    let dir = dir("no-viso");
    let root = project(&dir, "0.0.1");
    let out = viso(&dir, &root, &["upgrade"]);
    assert_eq!(out.status.code(), Some(3));
    assert!(text(&out.stderr).contains("RELEASE_UNPUBLISHED"));
}
