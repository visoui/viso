// A file tree: folders that expand and collapse, files to select, and the
// keyboard's paths through them.

import gallery::Route
import kit::{FullPage, Sample, Note}

export component FileTreePage {
    view {
        FullPage {
            page: Route::file_tree
            Sample {
                title: "A project"
                caption: "Click a folder's arrow or press Right and Left to expand and collapse it; Up and Down move the selection, Home and End to the ends, typing jumps to a name. The rows are virtual, so a tree of thousands scrolls."
                fills: true
                FileTreeSample { width: fill; height: fill; min_height: 320dp; project: "viso" }
            }
            Note { text: "viso::widgets::file_tree, a Rust widget shown through the samples package. It reports no activation to the page yet." }
        }
    }
}
