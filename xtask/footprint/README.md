# Footprint

`cargo xtask footprint` builds this reference app for each footprint profile,
and Makepad's equivalent apps in `makepad/` against a Makepad checkout, all
with the same release settings, and measures binary and section sizes,
first-frame time, RSS and memory footprint, GPU memory, the counted heap, idle
CPU and wakeups, and per-frame UI-thread time for clicks and list scrolls.
`--record` writes `baseline.json` and `baseline.md`; `--check` holds the Viso
subjects to that baseline within each metric's tolerance. `cargo xtask
check-work` counts a frame's work against `work.txt` and the UI thread's
instructions against `instructions.txt`.

The subsystem micro-benchmarks live with their crates (`crates/*/benches`).
