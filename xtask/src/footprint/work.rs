//! `cargo xtask check-work`: the gate on how much work a frame does.
//!
//! ```text
//! cargo xtask check-work [--bless]
//! ```
//!
//! The reference app's `work` scene is built headless with no worker threads
//! (`VISO_WORKERS=0`), so every job runs inline on the frame that asked for
//! it, and plays each scenario of [`SCENARIOS`] twice on its fixed clock. Every frame from the first input on is summed
//! by the counts of [`COUNTED`]: the work a frame does, not its time, so the
//! numbers are exact on any machine. The two runs must agree, and the sums
//! must equal the baseline ([`BASELINE`]) to the unit; `--bless` writes the
//! sums as the new baseline. The `tint` scenario changes only a label's
//! color, which must measure, lay out and shape nothing whatever the
//! baseline says.
//!
//! The UI thread's instructions retired ([`Count::Instructions`], where the
//! OS counts a thread's) are held apart, per host (`<arch>-<os>`: another
//! CPU or compiler retires another number) in [`INSTRUCTIONS`]: the fewer of
//! the two runs must lie within [`TOLERANCE`] of the host's line, or within
//! [`FLOOR`] instructions of it: a small scenario's count wanders by more
//! than the percentage from run to run (the allocator, the OS's timer
//! interrupts landing on the thread), a large one's by far less. A host
//! with no line, or that counts no instructions, is reported and passes;
//! `--bless` writes the host's line beside the others.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

use viso_dev_protocol::headless::Reported;
use viso_dev_protocol::profile::{Count, Trace};

use super::Scene;
use super::build::{self, Build};
use super::headless::from_first_input;

/// The baseline, under the workspace root.
const BASELINE: &str = "xtask/footprint/work.txt";

/// The UI thread's instructions per scenario, per host, under the root.
const INSTRUCTIONS: &str = "xtask/footprint/instructions.txt";

/// How far the instructions may stray from the host's line, in percent.
const TOLERANCE: f64 = 3.0;

/// How many instructions any scenario may stray however small it is.
const FLOOR: u64 = 150_000;

/// The build's environment: a release build whose work all runs inline.
const ENV: &[(&str, &str)] = &[("VISO_PROFILE", "release"), ("VISO_WORKERS", "0")];

/// The surface the scene's window gets.
const SURFACE: &str = "420x720@1";

/// The counts summed: those that say what work a frame did and come out the
/// same on every run. The node count is a level, not work; allocations
/// depend on what other threads of the process do.
const COUNTED: &[Count] = &[
    Count::DirtyNodes,
    Count::Measured,
    Count::LaidOut,
    Count::Painted,
    Count::WholeRepaints,
    Count::WholeUploads,
    Count::ReactiveEvals,
    Count::DynamicEvals,
    Count::DynamicFallbacks,
    Count::Primitives,
    Count::DrawCalls,
    Count::Batches,
    Count::Instances,
    Count::UploadBytes,
    Count::DamagePx,
    Count::DamageRects,
    Count::FullFrameFallbacks,
    Count::ShapedRuns,
    Count::GlyphRasters,
    Count::GlyphUploadBytes,
    Count::ResourceLoads,
];

/// The counts a color-only change must leave at zero.
const COLOR_ONLY: &[Count] = &[Count::Measured, Count::LaidOut, Count::ShapedRuns];

/// A scenario: its name and its steps.
type Scenario = (&'static str, fn() -> String);

const SCENARIOS: &[Scenario] = &[
    ("click", || repeat("click \"Increment\"", 10)),
    ("tint", || repeat("click \"Tint\"", 10)),
    ("type", || {
        "click \"Name\"\nexpect \"Name\" focused\ntype \"hello\"\n".to_owned()
    }),
    ("scroll", || repeat("scroll \"Rows\" 0 36", 20)),
];

fn repeat(step: &str, times: usize) -> String {
    format!("{step}\n").repeat(times)
}

/// What a scenario added up to: the frames it ran and each count's sum.
type Sums = BTreeMap<&'static str, u64>;

pub(crate) fn check_work(args: &[String]) -> ExitCode {
    let bless = match args {
        [] => false,
        [flag] if flag == "--bless" => true,
        _ => {
            eprintln!("usage: cargo xtask check-work [--bless]");
            return ExitCode::FAILURE;
        }
    };
    match run(bless) {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("check-work: {message}");
            ExitCode::FAILURE
        }
    }
}

fn run(bless: bool) -> Result<(), String> {
    let root = crate::workspace_root();
    let target = build::target_dir();
    let scratch = std::env::temp_dir().join(format!("viso-check-work-{}", std::process::id()));
    std::fs::create_dir_all(&scratch)
        .map_err(|e| format!("cannot create {}: {e}", scratch.display()))?;
    let result = measure(&root, &target, &scratch).and_then(|(measured, instructions)| {
        let path = root.join(BASELINE);
        let counted = root.join(INSTRUCTIONS);
        let held = std::fs::read_to_string(&counted).unwrap_or_default();
        if bless {
            std::fs::write(&path, render(&measured))
                .map_err(|e| format!("cannot write {}: {e}", path.display()))?;
            println!("check-work: wrote {BASELINE}");
            if !instructions.is_empty() {
                std::fs::write(&counted, render_instructions(&held, &instructions))
                    .map_err(|e| format!("cannot write {}: {e}", counted.display()))?;
                println!("check-work: wrote the {} line of {INSTRUCTIONS}", host());
            }
            return Ok(());
        }
        let text = std::fs::read_to_string(&path)
            .map_err(|e| format!("cannot read {BASELINE} ({e}); run with --bless"))?;
        let work = compare(&parse(&text)?, &measured);
        let instr = compare_instructions(&held, &instructions);
        match (work, instr) {
            (Ok(()), Ok(())) => Ok(()),
            (Err(a), Err(b)) => Err(format!("{a}\n{b}")),
            (Err(e), _) | (_, Err(e)) => Err(e),
        }
    });
    let _ = std::fs::remove_dir_all(&scratch);
    result
}

/// The UI thread's instructions per scenario: the fewer of its two runs.
type Instructions = BTreeMap<&'static str, u64>;

/// Builds the scene and plays every scenario twice.
fn measure(
    root: &Path,
    target: &Path,
    scratch: &Path,
) -> Result<(BTreeMap<&'static str, Sums>, Instructions), String> {
    let built = build::build(
        &Build::Viso {
            features: &["viso/headless"],
            default_features: true,
            env: ENV,
            triple: None,
        },
        root,
        target,
        scratch,
    )?;
    let binary = built
        .binary(Scene::Counter)
        .ok_or("the reference app has no executable")?
        .to_path_buf();
    let mut measured = BTreeMap::new();
    let mut instructions = Instructions::new();
    for &(name, steps) in SCENARIOS {
        let tape = format!("surface {SURFACE}\n{}", steps());
        let (first, a) = play(&binary, name, &tape, scratch)?;
        let (second, b) = play(&binary, name, &tape, scratch)?;
        if let (Some(a), Some(b)) = (a, b) {
            instructions.insert(name, a.min(b));
        }
        if first != second {
            return Err(format!(
                "the {name} scenario counted differently on two runs:\n{}",
                differences(&first, &second).join("\n")
            ));
        }
        for &count in COLOR_ONLY {
            let did = first.get(count.name()).copied().unwrap_or(0);
            if name == "tint" && did != 0 {
                return Err(format!(
                    "a color-only change did {did} `{}`: it must measure, lay out and shape nothing",
                    count.name()
                ));
            }
        }
        println!("check-work: {name}: {} frames", first["frames"]);
        measured.insert(name, first);
    }
    Ok((measured, instructions))
}

/// Plays `tape` on `binary` and sums its frames, and the UI thread's
/// instructions over them where they are counted.
fn play(
    binary: &Path,
    name: &str,
    tape: &str,
    scratch: &Path,
) -> Result<(Sums, Option<u64>), String> {
    let file = |ext: &str| -> PathBuf { scratch.join(format!("work-{name}.{ext}")) };
    let (script, report, trace) = (file("tape"), file("report"), file("trace"));
    std::fs::write(&script, tape).map_err(|e| format!("cannot write the scenario: {e}"))?;
    let output = Command::new(binary)
        .arg("work")
        .env("VISO_HEADLESS_SURFACE", SURFACE)
        .env("VISO_HEADLESS_SCRIPT", &script)
        .env("VISO_HEADLESS_REPORT", &report)
        .env("VISO_HEADLESS_PROFILE", &trace)
        .output()
        .map_err(|e| format!("cannot run {}: {e}", binary.display()))?;
    let reported: Vec<Reported> = std::fs::read_to_string(&report)
        .unwrap_or_default()
        .lines()
        .filter_map(Reported::from_line)
        .collect();
    let failed = reported.iter().find_map(|r| match r {
        Reported::Failed { line, message } => Some(format!("line {line}: {message}")),
        _ => None,
    });
    if failed.is_some() || !reported.iter().any(|r| matches!(r, Reported::Done { .. })) {
        return Err(format!(
            "the {name} scenario did not play through ({})\n{}",
            failed.unwrap_or_else(|| format!("{} steps reported", reported.len())),
            String::from_utf8_lossy(&output.stderr)
        ));
    }
    let bytes = std::fs::read(&trace).map_err(|e| format!("the {name} run wrote no trace: {e}"))?;
    let trace = Trace::from_bytes(&bytes).map_err(|e| format!("the trace does not decode: {e}"))?;
    let frames = from_first_input(trace.frames);
    let instructions = frames
        .iter()
        .map(|f| f.count(Count::Instructions))
        .sum::<Option<u64>>();
    Ok((sums(&frames), instructions))
}

/// The host a line of [`INSTRUCTIONS`] is for.
fn host() -> String {
    format!("{}-{}", std::env::consts::ARCH, std::env::consts::OS)
}

/// `held` with the host's lines replaced by `measured`.
fn render_instructions(held: &str, measured: &Instructions) -> String {
    let host = host();
    let mut text: String = held
        .lines()
        .filter(|line| line.split_whitespace().next() != Some(host.as_str()))
        .map(|line| format!("{line}\n"))
        .collect();
    if text.is_empty() {
        text.push_str(
            "# The instructions the reference app's UI thread retires in each scenario of\n\
             # `cargo xtask check-work`, per host: `host scenario instructions`. Held within a\n\
             # few percent, or 150000 for a small one; `--bless` rewrites the host's lines.\n",
        );
    }
    for (name, count) in measured {
        text.push_str(&format!("{host} {name} {count}\n"));
    }
    text
}

/// Checks `measured` against the host's lines of `held`.
fn compare_instructions(held: &str, measured: &Instructions) -> Result<(), String> {
    let host = host();
    if measured.is_empty() {
        println!("check-work: {host} counts no instructions per thread; not checked");
        return Ok(());
    }
    let lines: BTreeMap<&str, u64> = held
        .lines()
        .filter_map(|line| {
            let mut fields = line.split_whitespace();
            (fields.next() == Some(host.as_str())).then_some(())?;
            Some((fields.next()?, fields.next()?.parse().ok()?))
        })
        .collect();
    if lines.is_empty() {
        println!(
            "check-work: {INSTRUCTIONS} has no line for {host}; measured {measured:?} (--bless records them)"
        );
        return Ok(());
    }
    let mut strayed = Vec::new();
    for (name, &now) in measured {
        let Some(&was) = lines.get(name) else {
            strayed.push(format!("{name}: not in {INSTRUCTIONS} for {host}"));
            continue;
        };
        let change = (now as f64 - was as f64) / was.max(1) as f64 * 100.0;
        println!("check-work: {name}: {now} instructions on the UI thread ({change:+.2}%)");
        if change.abs() > TOLERANCE && now.abs_diff(was) > FLOOR {
            strayed.push(format!(
                "{name}: {was} -> {now} instructions ({change:+.2}%)"
            ));
        }
    }
    if strayed.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "the UI thread's instructions strayed more than {TOLERANCE}% (and {FLOOR}) from \
             {INSTRUCTIONS}; if \
             the change is intended, run with --bless and commit the new counts\n{}",
            strayed.join("\n")
        ))
    }
}

fn sums(frames: &[viso_dev_protocol::profile::FrameSample]) -> Sums {
    let mut sums = Sums::new();
    sums.insert("frames", frames.len() as u64);
    for &count in COUNTED {
        sums.insert(
            count.name(),
            frames.iter().filter_map(|f| f.count(count)).sum(),
        );
    }
    sums
}

/// The baseline's text: a line per scenario and count.
fn render(measured: &BTreeMap<&'static str, Sums>) -> String {
    let mut text = String::from(
        "# The work the reference app's `work` scene does in each scenario, summed over\n\
         # its frames. `cargo xtask check-work` holds it exactly; `--bless` rewrites it.\n",
    );
    for &(name, _) in SCENARIOS {
        for (count, value) in &measured[name] {
            text.push_str(&format!("{name} {count} {value}\n"));
        }
    }
    text
}

/// The sums a baseline holds, by scenario.
fn parse(text: &str) -> Result<BTreeMap<String, BTreeMap<String, u64>>, String> {
    let mut parsed: BTreeMap<String, BTreeMap<String, u64>> = BTreeMap::new();
    for (at, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut fields = line.split_whitespace();
        let (Some(scenario), Some(count), Some(value), None) =
            (fields.next(), fields.next(), fields.next(), fields.next())
        else {
            return Err(format!(
                "{BASELINE}:{}: expected `scenario count value`",
                at + 1
            ));
        };
        let value = value
            .parse()
            .map_err(|e| format!("{BASELINE}:{}: {e}", at + 1))?;
        parsed
            .entry(scenario.to_owned())
            .or_default()
            .insert(count.to_owned(), value);
    }
    Ok(parsed)
}

fn compare(
    baseline: &BTreeMap<String, BTreeMap<String, u64>>,
    measured: &BTreeMap<&'static str, Sums>,
) -> Result<(), String> {
    let mut changed = Vec::new();
    for (&name, sums) in measured {
        let Some(held) = baseline.get(name) else {
            changed.push(format!("{name}: not in the baseline"));
            continue;
        };
        for (&count, &now) in sums {
            match held.get(count) {
                Some(&was) if was == now => {}
                Some(&was) => changed.push(format!(
                    "{name} {count}: {was} -> {now} ({:+})",
                    now as i128 - was as i128
                )),
                None => changed.push(format!("{name} {count}: not in the baseline")),
            }
        }
    }
    if changed.is_empty() {
        println!("check-work: every count matches {BASELINE}");
        Ok(())
    } else {
        Err(format!(
            "the work differs from {BASELINE}; if the change is intended, run with --bless and \
             commit the new counts\n{}",
            changed.join("\n")
        ))
    }
}

fn differences(a: &Sums, b: &Sums) -> Vec<String> {
    a.iter()
        .filter(|(count, value)| b.get(*count) != Some(value))
        .map(|(count, value)| format!("{count}: {value} vs {}", b.get(count).copied().unwrap_or(0)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use viso_dev_protocol::headless::Script;
    use viso_dev_protocol::profile::FrameSample;

    #[test]
    fn the_scenarios_parse() {
        for &(name, steps) in SCENARIOS {
            let tape = format!("surface {SURFACE}\n{}", steps());
            assert!(Script::parse(&tape).is_ok(), "{name}");
        }
    }

    #[test]
    fn a_baseline_round_trips_and_a_change_is_reported() {
        let mut frame = FrameSample::default();
        frame.counts[Count::Measured as usize] = Some(3);
        let sums = sums(&[frame, frame]);
        assert_eq!(sums["frames"], 2);
        assert_eq!(sums["measured"], 6);
        let measured: BTreeMap<_, _> = SCENARIOS.iter().map(|&(n, _)| (n, sums.clone())).collect();
        let parsed = parse(&render(&measured)).unwrap();
        assert!(compare(&parsed, &measured).is_ok());

        let mut more = measured.clone();
        more.get_mut("click").unwrap().insert("measured", 7);
        let error = compare(&parsed, &more).unwrap_err();
        assert!(error.contains("click measured: 6 -> 7 (+1)"), "{error}");
    }

    #[test]
    fn instructions_are_held_per_host_within_the_tolerance() {
        let measured: Instructions = [("click", 1_000_000), ("tint", 500_000)].into();
        let held = render_instructions("other-host click 7\n", &measured);
        assert!(
            held.starts_with("other-host click 7\n"),
            "other hosts are kept: {held}"
        );
        assert!(compare_instructions(&held, &measured).is_ok());
        let near: Instructions = [("click", 1_020_000), ("tint", 500_000)].into();
        assert!(
            compare_instructions(&held, &near).is_ok(),
            "within the band"
        );
        let small: Instructions = [("click", 1_000_000), ("tint", 540_000)].into();
        assert!(
            compare_instructions(&held, &small).is_ok(),
            "within the floor"
        );
        let far: Instructions = [("click", 1_200_000), ("tint", 500_000)].into();
        let error = compare_instructions(&held, &far).unwrap_err();
        assert!(error.contains("click: 1000000 -> 1200000"), "{error}");
        assert!(
            compare_instructions("", &measured).is_ok(),
            "no line for the host"
        );
        let rewritten = render_instructions(&held, &near);
        assert_eq!(rewritten.matches(&host()).count(), 2, "{rewritten}");
    }
}
