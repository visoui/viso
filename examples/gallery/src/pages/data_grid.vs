// A data grid: columns that sort, rows that select, and as many rows as the
// data has, mounted as they scroll into view.

import gallery::Route
import kit::{FullPage, Sample, Readout, Note}

export component DataGridPage {
    state picked: I64 = -1

    view {
        FullPage {
            page: Route::data_grid
            Sample {
                title: "Orders"
                caption: "A thousand rows in five columns. Click a header to sort by it, again to reverse; click a row to select it, the arrow keys to move the selection. Rows are virtual, so ten thousand scroll as smoothly."
                fills: true
                Readout { label: "selected row"; value: if picked < 0 { "none" } else { "{picked}" } }
                DataGridSample {
                    width: fill
                    height: fill
                    min_height: 320dp
                    rows: 1000
                    on selected_changed(row) { picked = row }
                }
            }
            Note { text: "viso::widgets::data_grid, a Rust widget shown through the samples package." }
        }
    }
}
