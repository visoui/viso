// Progress: bars and rings that show how far work has come, spinners that
// say it is happening, skeletons that hold a layout's place, a timeline
// of the steps an order goes through, a recording's waveform beside a
// voice heard, and meters following that voice's level.

import gallery::Route
import viso::time
import kit::{Page, Sample, Readout, Note, Filled, Outlined, percent}

// A voice message's samples, loud in the middle.
fn message() -> List<F32> {
    [0.05, -0.1, 0.2, -0.3, 0.15, -0.4, 0.55, -0.35, 0.6, -0.7, 0.45, -0.8, 0.9, -0.65, 0.7, -0.5, 0.85, -0.95, 0.6, -0.45, 0.75, -0.6, 0.5, -0.4, 0.3, -0.55, 0.35, -0.25, 0.4, -0.2, 0.15, -0.3, 0.25, -0.1, 0.12, -0.05]
}

// Where step `at` of an order stands while it is at step `stage`.
fn stage_state(at: U32, stage: U32) -> TimelineState {
    if at < stage { TimelineState::done } else if at == stage { TimelineState::current } else { TimelineState::pending }
}

export component ProgressPage {
    state done: F32 = 0.35
    state working = false
    state loading = true
    state pulse = false
    state stage: U32 = 2
    state played: F32 = 0.3
    state heard: F32 = 0.0

    // How the skeletons move: a band of light sweeping them, or a fade.
    computed shimmer: ShimmerLook = if pulse { ShimmerLook::pulse } else { ShimmerLook::wave }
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
            page: progress
            Sample {
                title: "Determinate"
                caption: "With a value, a ProgressBar fills from its start edge and a ProgressRing draws clockwise from the top; a new value eases in. Drag the slider, or run a task that advances it."
                Wrap {
                    gap: 14dp
                    row_gap: 14dp
                    align: center
                    Slider { width: 220dp; semantics.label: "Progress"; bind value <=> done }
                    Readout { label: "value"; value: percent(done as F64) }
                    Button(if working { "Running…" } else { "Run" }) {
                        styles: [Filled]
                        enabled: !working
                        on click { if done >= 1.0 { done = 0.0 } working = true; advance() }
                    }
                }
                ProgressBar { width: fill; value: done; label: "Upload" }
                Wrap {
                    gap: 18dp
                    row_gap: 18dp
                    align: center
                    ProgressRing { value: done; label: "Upload" }
                    ProgressRing { width: 48dp; height: 48dp; value: done; tint: #0ca678; label: "Sync" }
                    ProgressBar { width: 160dp; height: 8dp; value: done; tint: #e64980; label: "Battery" }
                }
            }
            Sample {
                title: "Indeterminate"
                caption: "With no value the bar sweeps and the ring chases itself; a Spinner only says work is going on. They stop waking frames once hidden."
                Wrap {
                    gap: 24dp
                    row_gap: 24dp
                    align: center
                    ProgressBar { width: 200dp; label: "Loading" }
                    ProgressRing { label: "Loading" }
                    Spinner { label: "Loading" }
                    Spinner { width: 32dp; height: 32dp; tint: #7048e8; label: "Loading" }
                }
            }
            Sample {
                title: "Timeline"
                caption: "A Timeline lists events down a rail: a done one's dot is filled, the current one's ringed in the accent, one still to come hollow. Each is announced with its time and where it stands."
                Button("Next step") { styles: [Outlined]; on click { stage = if stage >= 3 { 0 } else { stage + 1 } } }
                Timeline {
                    events: [
                        TimelineEntry { title: "Ordered", time: "Mon 9:12", detail: "Two items, paid by card.", state: stage_state(0, stage) },
                        TimelineEntry { title: "Packed", time: "Mon 14:40", state: stage_state(1, stage) },
                        TimelineEntry { title: "Shipped", detail: "In transit to the local hub.", state: stage_state(2, stage) },
                        TimelineEntry { title: "Delivered", state: stage_state(3, stage) },
                    ]
                }
            }
            Sample {
                title: "Skeleton"
                caption: "A Placeholder shows its first child, Skeleton blocks in the shape of the content, until loading turns false; then the content fades in. The blocks shimmer or pulse together, and the skeleton is announced as progress meanwhile."
                Row {
                    gap: 20dp
                    align: center
                    CheckBox("Still loading") { bind checked <=> loading }
                    CheckBox("Pulse") { bind checked <=> pulse }
                }
                Placeholder {
                    width: fill
                    height: fit
                    loading: loading
                    label: "Loading profile"
                    Row {
                        width: fill
                        height: fit
                        gap: 14dp
                        padding: 16dp
                        align: center
                        corner_radius: 12dp
                        background: theme.colors.surface
                        border: { width: 1dp, color: theme.colors.outline }
                        Skeleton { shape: circle; look: shimmer; width: 48dp; height: 48dp }
                        Skeleton { shape: text; lines: 3; look: shimmer; width: fill; height: fit }
                    }
                    Row {
                        width: fill
                        height: fit
                        gap: 14dp
                        padding: 16dp
                        align: center
                        corner_radius: 12dp
                        background: theme.colors.surface
                        border: { width: 1dp, color: theme.colors.outline }
                        Column {
                            width: 48dp
                            height: 48dp
                            align: center
                            justify: center
                            corner_radius: 24dp
                            background: theme.colors.primary
                            Text("AL") { font_size: 16sp; color: theme.colors.on_primary }
                        }
                        Column {
                            width: fill
                            height: fit
                            gap: 4dp
                            Text("Ada Lovelace") { font_size: 15sp; font_weight: semibold }
                            Text("Analyst · London") { font_size: 12sp; color: theme.colors.muted }
                            Text("Wrote the first program, 1843.") { font_size: 13sp }
                        }
                    }
                }
                Row {
                    gap: 12dp
                    align: center
                    Skeleton { look: shimmer; width: 96dp; height: 64dp }
                    Skeleton { look: shimmer; width: 160dp; height: 12dp }
                    Skeleton { shape: circle; look: shimmer; width: 24dp; height: 24dp }
                }
            }
            Sample {
                title: "Waveform and voice"
                caption: "A Waveform draws a recording's envelope as bars, the part played lit; seekable, a press or a drag seeks and the arrow keys step, writing played back. A VoiceWave's bars swell with the level of a voice heard and ripple while it speaks, settling to dots in silence."
                Row {
                    width: fill
                    gap: 12dp
                    align: center
                    Waveform(message()) {
                        width: fill
                        height: 40dp
                        label: "Voice message"
                        seekable: true
                        bind played <=> played
                    }
                    Readout { label: "played"; value: percent(played as F64) }
                }
                Row {
                    gap: 12dp
                    align: center
                    VoiceWave(heard) { bars: 7; label: "Listening" }
                    Slider {
                        width: 220dp
                        semantics.label: "Voice level"
                        bind value <=> heard
                    }
                }
            }
            Sample {
                title: "Meters"
                caption: "A LevelMeter fills toward its max along its axis, in segments or one bar; a NeedleMeter swings its needle over a dial of ticks. Both follow the voice level above."
                Row {
                    gap: 16dp
                    align: center
                    LevelMeter { width: 220dp; height: 12dp; value: heard; segments: 12; label: "Input level" }
                    LevelMeter { width: 12dp; height: 80dp; value: heard; axis: Axis::column; label: "Input level, upright" }
                    NeedleMeter { width: 120dp; height: 80dp; value: heard * 100.0; max: 100.0; ticks: 5; label: "Gain" }
                }
            }
        }
    }
}
