// A dock: panels in splits and tab groups, as an editor lays them out.

import gallery::Route
import kit::{FullPage, Sample, Note}

export component DockPage {
    view {
        FullPage {
            page: Route::dock
            Sample {
                title: "An editor's panels"
                caption: "Panels dock in splits and tab groups: drag a tab to another group or an edge to re-dock it, drag a divider to resize, click a tab to show it. The layout is a tree the app can save and restore."
                fills: true
                DockSample { width: fill; height: fill; min_height: 360dp }
            }
            Note { text: "viso::widgets::dock, a Rust widget shown through the samples package." }
        }
    }
}
