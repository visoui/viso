// Progress: bars and rings that show how far work has come, spinners that
// say it is happening, and skeletons that hold a layout's place.

import gallery::Route
import viso::time
import kit::{Page, Sample, Readout, Note, Filled, percent}

export component ProgressPage {
    state done: F32 = 0.35
    state working = false
    state loading = true
    state steps = 0

    task tick() -> I64 {
        await time::sleep(120ms)
        1
    }

    // Moves the bar on by a step until it is full.
    action advance() {
        if done >= 1.0 { working = false; return }
        start tick() as ticking {
            policy = [TaskPolicy::keep_latest]
            success (_n) {
                done = if done + 0.04 > 1.0 { 1.0 } else { done + 0.04 }
                steps += 1
                if working { advance() }
            }
        }
    }

    view {
        Page {
            page: Route::progress
            Sample {
                title: "Determinate"
                caption: "With a value, a ProgressBar fills from its start edge and a ProgressRing draws clockwise from the top; a new value eases in. Drag the slider, or run a task that advances it."
                Wrap {
                    gap: 14dp
                    row_gap: 14dp
                    align: Align::center
                    Slider { width: 220dp; semantics.label: "Progress"; bind value <=> done }
                    Readout { label: "value"; value: percent(done as F64) }
                    Button(if working { "Running…" } else { "Run" }) {
                        styles: [Filled]
                        enabled: !working
                        on click { if done >= 1.0 { done = 0.0 } working = true; advance() }
                    }
                }
                ProgressBar { width: fill; value: Option::Some(done); label: "Upload" }
                Wrap {
                    gap: 18dp
                    row_gap: 18dp
                    align: Align::center
                    ProgressRing { value: Option::Some(done); label: "Upload" }
                    ProgressRing { width: 48dp; height: 48dp; value: Option::Some(done); tint: Option::Some(#0ca678); label: "Sync" }
                    ProgressBar { width: 160dp; height: 8dp; value: Option::Some(done); tint: Option::Some(#e64980); label: "Battery" }
                }
            }
            Sample {
                title: "Indeterminate"
                caption: "With no value the bar sweeps and the ring chases itself; a Spinner only says work is going on. They stop waking frames once hidden."
                Wrap {
                    gap: 24dp
                    row_gap: 24dp
                    align: Align::center
                    ProgressBar { width: 200dp; label: "Loading" }
                    ProgressRing { label: "Loading" }
                    Spinner { label: "Loading" }
                    Spinner { width: 32dp; height: 32dp; tint: Option::Some(#7048e8); label: "Loading" }
                }
            }
            Sample {
                title: "Skeleton"
                caption: "Placeholders in the shape of the content, shimmering until it arrives."
                CheckBox("Loading") { bind checked <=> loading }
                SkeletonSample { width: fill; loading: loading }
            }
        }
    }
}
