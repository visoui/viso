// A data grid: columns that sort, rows that select, and as many rows as the
// data has, mounted as they scroll into view.

import gallery::Route
import kit::{FullPage, Sample, Readout, Note}

// An order's amount, two places after the point.
fn amount(i: I64) -> String {
    let cents = (i * 7919 + 1543) % 90000 + 500
    let pad = if cents % 100 < 10 { "0" } else { "" }
    "{cents / 100}.{pad}{cents % 100}"
}

// `n` generated orders, each its cells' text.
fn orders(n: I64) -> List<List<String>> {
    let names = ["Ada", "Brook", "Chen", "Dara", "Emil", "Farah", "Goran", "Hana", "Ivo", "Juno"]
    let cities = ["Lisbon", "Osaka", "Lagos", "Quito", "Oslo", "Perth", "Tunis", "Hanoi"]
    let status = ["Paid", "Pending", "Shipped", "Refunded"]
    let mut out: List<List<String>> = []
    for i in 0..n {
        out.push([
                "#{10000 + i}",
                "{names[i % 10]} {names[(i / 10 + 3) % 10]}",
                cities[(i * 7 + 3) % 8],
                amount(i),
                status[(i * 13 + i / 7) % 4],
            ])
    }
    out
}

export component DataGridPage {
    state rows = orders(1000)
    state picked: List<I64> = []
    state sort = "none"
    state opened = "none"

    view {
        FullPage {
            page: data_grid
            Sample {
                title: "Orders"
                caption: "DataGrid(rows) {{ columns: [..]; bind selected <=> picked }} shows a thousand rows of text in five columns. Click a header to sort by it, again to reverse: numbers sort by value, and the grid sorts without the view, reporting each row by its place in rows. Click a row to select it, Shift or the primary modifier for more, the arrows to move; a double click or Enter activates a cell. Rows and columns are virtual, so ten thousand scroll as smoothly."
                fills: true
                Row {
                    width: fill
                    gap: 12dp
                    align: center
                    Readout {
                        label: "selected rows"
                        value: if picked.len() == 0 { "none" } else {
                            "{picked.len()}, first {picked[0]}"
                        }
                    }
                    Readout { label: "sorted by"; value: sort }
                    Readout { label: "activated"; value: opened }
                }
                DataGrid(rows) {
                    width: fill
                    height: fill
                    min_height: 320dp
                    label: "Orders"
                    columns: [
                        { title: "Order", width: 90dp, sortable: true },
                        { title: "Customer", width: 150dp, sortable: true },
                        { title: "City", width: 110dp, sortable: true },
                        { title: "Amount", width: 100dp, sortable: true, align: end },
                        { title: "Status", width: 110dp, sortable: true },
                    ]
                    bind selected <=> picked
                    on sorted(s) {
                        let names = ["Order", "Customer", "City", "Amount", "Status"]
                        sort = "{names[s.column]}{if s.descending { ", descending" } else { "" }}"
                    }
                    on activated(cell) { opened = rows[cell.row][cell.column] }
                }
            }
            Note {
                text: "viso::widgets::data_grid, the standard DataGrid widget, built in Rust for the view."
            }
        }
    }
}
