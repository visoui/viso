// Splitters: panes divided by a bar that drags between them.

import gallery::Route
import kit::{Page, Sample, Readout, Note, one_place}

export component SplitterPage {
    state across: F64 = 0.3
    state down: F64 = 0.5

    view {
        Page {
            page: Route::splitter
            Sample {
                title: "Side by side"
                caption: "Drag the divider, or focus it and use the arrow keys. The pointer shows a resize cursor over it, kept for the whole drag."
                SplitterSample {
                    width: fill
                    height: 240dp
                    on moved(at) { across = at }
                }
                Readout { label: "split at"; value: one_place(across * 100.0) + "%" }
            }
            Sample {
                title: "One over the other"
                caption: "The same splitter, vertical."
                SplitterSample {
                    width: fill
                    height: 280dp
                    vertical: true
                    on moved(at) { down = at }
                }
                Readout { label: "split at"; value: one_place(down * 100.0) + "%" }
            }
            Note { text: "viso::widgets::splitter, a Rust widget shown through the samples package." }
        }
    }
}
