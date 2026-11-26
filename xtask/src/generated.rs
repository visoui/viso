//! `cargo xtask check-generated` and `cargo xtask bless`: the files the tree
//! generates from its own sources, held to what they are generated from.
//!
//! ```text
//! cargo xtask check-generated [--list]
//! cargo xtask bless
//! ```
//!
//! Each generated file has a test that regenerates it in memory and fails when
//! the file differs; with `BLESS=1` the test writes it instead. Both commands run
//! those tests and nothing else: `check-generated` without `BLESS`, `bless` with
//! it. One variable for every generator, so nobody has to know which.
//!
//! `bless` also rewrites the public API snapshot (`check-api --bless`).
//!
//! Image goldens are not here. A rendering that changes needs a person to look
//! at it before it is blessed: `BLESS=1 cargo test -p <package> --test <test>`.

use std::process::{Command, ExitCode};

/// A generator test: the package, the test target, and a name filter.
struct Generator {
    what: &'static str,
    package: &'static str,
    target: Target,
    filter: &'static str,
}

enum Target {
    Lib,
    Test(&'static str),
}

const GENERATORS: &[Generator] = &[
    Generator {
        what: "docs/diagnostics.md",
        package: "viso-dsl",
        target: Target::Test("diagnostic_registry"),
        filter: "",
    },
    Generator {
        what: "DSL differential lowerings (crates/dsl/tests/differential/)",
        package: "viso-dsl",
        target: Target::Test("differential"),
        filter: "",
    },
    Generator {
        what: "behavior IR dumps (crates/dsl/tests/golden/behavior/)",
        package: "viso-dsl",
        target: Target::Test("behavior_ir"),
        filter: "",
    },
    Generator {
        what: "Solid export goldens (crates/dsl/tests/golden/export/)",
        package: "viso-dsl",
        target: Target::Test("export_solid"),
        filter: "",
    },
    Generator {
        what: "the page runtime's control table (crates/dsl/src/export/controls.js)",
        package: "viso-dsl",
        target: Target::Lib,
        filter: "the_runtime_names_the_schema_control_kinds",
    },
    Generator {
        what: "the facade's font subset fixture",
        package: "viso-macros",
        target: Target::Lib,
        filter: "the_facade_s_startup_fixture_is_current",
    },
    Generator {
        what: "CLI goldens (tools/cli/tests/golden/)",
        package: "viso-cli",
        target: Target::Test("golden"),
        filter: "",
    },
    Generator {
        what: "game system lowerings (extras/game/sim/tests/native/)",
        package: "viso-game",
        target: Target::Test("game_native"),
        filter: "",
    },
    Generator {
        what: "viso-game-view natives.json",
        package: "viso-game-view",
        target: Target::Lib,
        filter: "schema",
    },
    Generator {
        what: "gallery natives.json",
        package: "viso-example-gallery",
        target: Target::Lib,
        filter: "schema",
    },
    Generator {
        what: "gallery samples natives.json",
        package: "viso-example-gallery-samples",
        target: Target::Lib,
        filter: "schema",
    },
    Generator {
        what: "spectra kit natives.json",
        package: "viso-example-spectra-kit",
        target: Target::Lib,
        filter: "schema",
    },
    Generator {
        what: "04-navigation natives.json",
        package: "viso-example-04-navigation",
        target: Target::Lib,
        filter: "schema",
    },
    Generator {
        what: "tabs window natives.json",
        package: "viso-example-tabs-window",
        target: Target::Lib,
        filter: "schema",
    },
    Generator {
        what: "gauge natives.json",
        package: "viso-example-gauge",
        target: Target::Lib,
        filter: "schema",
    },
];

/// `cargo xtask check-generated`.
pub fn check_generated(args: &[String]) -> ExitCode {
    if args.iter().any(|a| a == "--list") {
        for g in GENERATORS {
            println!("{}", g.what);
        }
        return ExitCode::SUCCESS;
    }
    if let Some(other) = args.first() {
        eprintln!("unknown argument {other:?}\nusage: cargo xtask check-generated [--list]");
        return ExitCode::FAILURE;
    }
    run(false)
}

/// `cargo xtask bless`.
pub fn bless(args: &[String]) -> ExitCode {
    if let Some(other) = args.first() {
        eprintln!("unknown argument {other:?}\nusage: cargo xtask bless");
        return ExitCode::FAILURE;
    }
    run(true)
}

fn run(bless: bool) -> ExitCode {
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".into());
    let mut stale = Vec::new();
    // One build of every package first, so the per-generator runs only link.
    let mut build = Command::new(&cargo);
    build.args(["test", "--no-run", "--quiet"]);
    for g in GENERATORS {
        build.args(["-p", g.package]);
    }
    if !matches!(build.status(), Ok(s) if s.success()) {
        eprintln!("check-generated: the generator tests do not build");
        return ExitCode::FAILURE;
    }
    for g in GENERATORS {
        let mut command = Command::new(&cargo);
        command.args(["test", "--quiet", "-p", g.package]);
        match g.target {
            Target::Lib => command.arg("--lib"),
            Target::Test(name) => command.args(["--test", name]),
        };
        // Cargo's `--quiet` reaches the harness too.
        command.arg("--");
        if !g.filter.is_empty() {
            command.arg(g.filter);
        }
        if bless {
            command.env("BLESS", "1");
        } else {
            command.env_remove("BLESS");
        }
        let ok = matches!(command.status(), Ok(s) if s.success());
        println!("{} {}", if ok { "ok   " } else { "STALE" }, g.what);
        if !ok {
            stale.push(g.what);
        }
    }
    if bless && crate::api::check_api(&["--bless".to_owned()]) != ExitCode::SUCCESS {
        stale.push("the public API snapshot");
    }
    if stale.is_empty() {
        println!(
            "{}",
            if bless {
                "bless: every generated file rewritten"
            } else {
                "check-generated: every generated file is current"
            }
        );
        ExitCode::SUCCESS
    } else {
        eprintln!(
            "{}: {} failed: {}{}",
            if bless { "bless" } else { "check-generated" },
            stale.len(),
            stale.join(", "),
            if bless {
                ""
            } else {
                "; `cargo xtask bless` regenerates them (review the diff)"
            }
        );
        ExitCode::FAILURE
    }
}
