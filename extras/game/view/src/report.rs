//! A frame report for measuring a game: with `VISO_GAME_REPORT=<frames>`
//! set, the viewport skips its first [`WARMUP`] frames, then records each
//! frame's wall time, the UI thread's CPU time and the GPU's, and after
//! `<frames>` frames writes one `gamereport:` line of their medians, 99th
//! percentiles and late frames to stderr and ends the process. Unset, a
//! fill pays one thread-local read.

use std::cell::RefCell;

use viso_ui::FrameWork;

/// Frames before the measured window: startup, uploads, first shadows.
pub const WARMUP: u32 = 120;

struct Report {
    frames: u32,
    seen: u32,
    wall: Vec<f32>,
    cpu: Vec<f32>,
    gpu: Vec<f32>,
    period: f32,
    last_cpu: Option<u64>,
}

thread_local! {
    static REPORT: RefCell<Option<Report>> = RefCell::new(
        std::env::var("VISO_GAME_REPORT")
            .ok()
            .and_then(|v| v.parse::<u32>().ok())
            .filter(|&n| n > 0)
            .map(|frames| Report {
                frames,
                seen: 0,
                wall: Vec::with_capacity(frames as usize),
                cpu: Vec::with_capacity(frames as usize),
                gpu: Vec::with_capacity(frames as usize),
                period: 0.0,
                last_cpu: None,
            }),
    );
}

/// Whether a report is being taken: the viewport asks for its frames' GPU
/// time then.
pub(crate) fn on() -> bool {
    REPORT.with(|r| r.borrow().is_some())
}

/// Records a frame `dt` seconds after the last, costing `work`.
pub(crate) fn record(dt: f32, work: FrameWork) {
    let done = REPORT.with(|r| {
        let mut r = r.borrow_mut();
        let r = r.as_mut()?;
        let cpu = thread_cpu_ns();
        let spent = match (cpu, r.last_cpu) {
            (Some(now), Some(last)) => Some((now - last) as f32 / 1e6),
            _ => None,
        };
        r.last_cpu = cpu;
        r.seen += 1;
        if r.seen <= WARMUP {
            return None;
        }
        r.wall.push(dt * 1000.0);
        if let Some(ms) = spent {
            r.cpu.push(ms);
        }
        if let Some(ms) = work.gpu_ms {
            r.gpu.push(ms);
        }
        if let Some(p) = work.period_ms {
            r.period = p;
        }
        (r.wall.len() as u32 >= r.frames).then(|| line(r))
    });
    if let Some(line) = done {
        eprintln!("{line}");
        std::process::exit(0);
    }
}

fn line(r: &mut Report) -> String {
    let period = if r.period > 0.0 {
        r.period
    } else {
        1000.0 / 60.0
    };
    let late = r.wall.iter().filter(|&&w| w > period * 1.5).count();
    let total: f32 = r.wall.iter().sum();
    let fps = r.wall.len() as f32 * 1000.0 / total.max(1e-3);
    let [wall50, wall99] = quantiles(&mut r.wall);
    let [cpu50, cpu99] = quantiles(&mut r.cpu);
    let [gpu50, gpu99] = quantiles(&mut r.gpu);
    format!(
        "gamereport: frames={} fps={fps:.1} period={period:.2} late={late} \
         wall_p50={wall50:.2} wall_p99={wall99:.2} cpu_p50={cpu50:.2} cpu_p99={cpu99:.2} \
         gpu_p50={gpu50:.2} gpu_p99={gpu99:.2}",
        r.wall.len()
    )
}

/// The median and the 99th percentile of `v`, in its unit; `NaN` for none.
fn quantiles(v: &mut [f32]) -> [f32; 2] {
    if v.is_empty() {
        return [f32::NAN; 2];
    }
    v.sort_by(f32::total_cmp);
    let at = |q: f32| v[((v.len() - 1) as f32 * q).round() as usize];
    [at(0.5), at(0.99)]
}

/// The CPU time the calling thread has spent, in nanoseconds.
#[cfg(target_vendor = "apple")]
fn thread_cpu_ns() -> Option<u64> {
    unsafe extern "C" {
        fn clock_gettime_nsec_np(clock: u32) -> u64;
    }
    const CLOCK_THREAD_CPUTIME_ID: u32 = 16;
    // SAFETY: takes a clock id and returns 0 on failure; the id is valid on
    // every Apple OS.
    let ns = unsafe { clock_gettime_nsec_np(CLOCK_THREAD_CPUTIME_ID) };
    (ns != 0).then_some(ns)
}

/// The CPU time the calling thread has spent, in nanoseconds.
#[cfg(all(
    any(target_os = "linux", target_os = "android"),
    target_pointer_width = "64"
))]
fn thread_cpu_ns() -> Option<u64> {
    #[repr(C)]
    struct Timespec {
        sec: i64,
        nsec: i64,
    }
    unsafe extern "C" {
        fn clock_gettime(clock: i32, tp: *mut Timespec) -> i32;
    }
    const CLOCK_THREAD_CPUTIME_ID: i32 = 3;
    let mut t = Timespec { sec: 0, nsec: 0 };
    // SAFETY: `t` is a valid, writable `timespec` on 64-bit Linux and
    // Android, and the clock id is the thread's CPU clock there.
    let ok = unsafe { clock_gettime(CLOCK_THREAD_CPUTIME_ID, &mut t) } == 0;
    ok.then(|| t.sec as u64 * 1_000_000_000 + t.nsec as u64)
}

/// The CPU time the calling thread has spent: not measured here.
#[cfg(not(any(
    target_vendor = "apple",
    all(
        any(target_os = "linux", target_os = "android"),
        target_pointer_width = "64"
    )
)))]
fn thread_cpu_ns() -> Option<u64> {
    None
}
