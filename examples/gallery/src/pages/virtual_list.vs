// A virtual list of a hundred thousand rows: only the rows in view and a
// few either side are mounted, rows leaving the window are reused, and a
// named list scrolls to a row it has never mounted.

import gallery::Route
import kit::{Page, FullPage, Sample, Readout, Note, tint, Outlined}

const COUNT: I64 = 100000

// The rows' numbers, 0 to `n - 1`.
fn rows(n: I64) -> List<I64> {
    let mut out: List<I64> = []
    let mut i = 0
    while i < n {
        out.push(i)
        i += 1
    }
    out
}

// What row `i` reads: a name made of its number.
fn row_name(i: I64) -> String {
    let first = ["Ada", "Alan", "Grace", "Edsger", "Barbara", "Donald", "Frances", "Ken"]
    let last = ["Lovelace", "Turing", "Hopper", "Dijkstra", "Liskov", "Knuth", "Allen", "Thompson"]
    let a = match first.get(i % 8) { Option::Some(s) => s, Option::None => "" }
    let b = match last.get((i / 8) % 8) { Option::Some(s) => s, Option::None => "" }
    "{a} {b}"
}

export component VirtualListPage {
    state all: List<I64> = rows(COUNT)
    state first: U64 = 0
    state last: U64 = 0
    state picked: I64 = -1

    view {
        FullPage {
            page: Route::virtual_list
            Row {
                width: fill
                gap: 8dp
                align: Align::center
                Button("Row 0") { styles: [Outlined]; on click { list.scroll_to_index(0, true) } }
                Button("Row 50,000") { styles: [Outlined]; on click { list.scroll_to_index(50000) } }
                Button("Last row") { styles: [Outlined]; on click { list.scroll_to_index(COUNT - 1) } }
                Readout { label: "in view"; value: "{first} to {last}" }
                Readout { label: "picked"; value: if picked < 0 { "none" } else { "row {picked}" } }
            }
            node list: VirtualList {
                width: fill
                height: fill
                estimated_extent: 52dp
                corner_radius: 12dp
                background: theme.colors.surface
                border: Border { width: 1dp, color: theme.colors.outline }
                semantics.label: "A hundred thousand people"
                on visible_range_changed(e) { first = e.first; last = e.last }
                for i in all key i {
                    Row {
                        width: fill
                        gap: 12dp
                        align: Align::center
                        padding: EdgeInsets { start: 16dp, end: 16dp, top: 8dp, bottom: 8dp }
                        background: if i == picked { #3b6cf01f } else { #00000000 }
                        focusable: true
                        semantics.role: Role::button
                        semantics.label: row_name(i)
                        on click { picked = i }
                        Stack {
                            width: 36dp
                            height: 36dp
                            corner_radius: 18dp
                            background: tint(i)
                            content_align: Alignment2D::center
                            Text("{i % 100}") { color: #ffffff; font_size: 12sp; font_weight: FontWeight::semibold }
                        }
                        Column {
                            width: fill
                            gap: 2dp
                            Text(row_name(i)) { font_weight: FontWeight::medium }
                            Text("Row {i} of 100,000") { font_size: 12sp; color: theme.colors.muted }
                        }
                    }
                }
            }
            Note { text: "Scrolling marks only the viewport's transform; a reused row rebinds to its new item, measures, and moves the rows after it. The list announces each row's place in the set." }
        }
    }
}
