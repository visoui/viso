// Video: a clip played by the platform's player, with the framework's own
// controls or the page's.

import gallery::Route
import kit::{Page, Sample, Readout, Note, Filled, Outlined, one_place}

export component VideoPage {
    state playing = false
    state looping = true
    state muted = false
    state rate: F32 = 1.0

    view {
        Page {
            page: Route::video
            Sample {
                title: "A clip"
                caption: "A Video plays an asset or a URL — a file, a stream, an HLS playlist — on the platform's player. controls overlays the framework's bar; playing is two-way, written back when the clip ends."
                Stack {
                    width: fill
                    height: 320dp
                    corner_radius: 12dp
                    clip: true
                    Video(asset("clip.mp4")) {
                        width: fill
                        height: 320dp
                        background: #000000
                        controls: true
                        muted: muted
                        rate: rate
                        looping: looping
                        bind playing <=> playing
                        semantics.label: "A test pattern with a tone"
                    }
                }
                Wrap {
                    gap: 10dp
                    row_gap: 10dp
                    align: Align::center
                    Button(if playing { "Pause" } else { "Play" }) { styles: [Filled]; on click { playing = !playing } }
                    CheckBox("Loop") { bind checked <=> looping }
                    CheckBox("Mute") { bind checked <=> muted }
                    Text("Speed")
                    SegmentedControl {
                        width: 200dp
                        max_width: 100%
                        semantics.label: "Speed"
                        selected: if rate < 1.0 { 0 } else if rate > 1.0 { 2 } else { 1 }
                        on selected_changed(at) { rate = if at.value == 0 { 0.5 } else if at.value == 2 { 2.0 } else { 1.0 } }
                        Text("0.5×")
                        Text("1×")
                        Text("2×")
                    }
                    Readout { label: "playing"; value: "{playing}" }
                }
            }
            Note { text: "Headless runs have no player, so the frame stays black there; the window plays it." }
        }
    }
}
