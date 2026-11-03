// A lazy grid: a virtual list laid in lanes — a wall of tiles in rows, and
// cards of every height in masonry — mounting only what is in view.

import gallery::Route
import kit::{Page, Sample, Readout, Note, tint}

fn tiles(n: I64) -> List<I64> {
    let mut out: List<I64> = []
    let mut i = 0
    while i < n {
        out.push(i)
        i += 1
    }
    out
}

// A card's height, by its number: anywhere from 80 to 200.
fn card_height(i: I64) -> Dp {
    let steps = (i * 37) % 7
    80dp + (steps as F32) * 20dp
}

export component LazyGridPage {
    state wall: List<I64> = tiles(2000)
    state cards: List<I64> = tiles(400)

    view {
        Page {
            page: Route::lazy_grid
            Sample {
                title: "A photo wall"
                caption: "min_column lays the rows in as many lanes as fit, each at least that wide; the lanes share the width. Two thousand tiles, of which a screenful is mounted."
                VirtualList {
                    width: fill
                    height: 320dp
                    min_column: 110dp
                    gap: 6dp
                    column_gap: 6dp
                    estimated_extent: 110dp
                    semantics.label: "Tiles"
                    for i in wall key i {
                        Stack {
                            width: fill
                            height: 110dp
                            corner_radius: 8dp
                            background: Fill::linear { angle: 160deg, colors: [tint(i), tint(i + 2)] }
                            content_align: Alignment2D::bottom_start
                            padding: 8dp
                            Text("#{i + 1}") { color: #ffffff; font_size: 12sp; font_weight: FontWeight::semibold }
                        }
                    }
                }
            }
            Sample {
                title: "Masonry"
                caption: "masonry: true puts each card at the end of the shortest lane, as a board of pins does; a card keeps its lane once measured. list.full_line spans a card across every lane."
                VirtualList {
                    width: fill
                    height: 360dp
                    columns: 3
                    masonry: true
                    gap: 8dp
                    column_gap: 8dp
                    estimated_extent: 140dp
                    semantics.label: "Cards"
                    for i in cards key i {
                        Column {
                            width: fill
                            height: if i % 25 == 0 { 64dp } else { card_height(i) }
                            gap: 4dp
                            padding: 12dp
                            corner_radius: 10dp
                            background: if i % 25 == 0 { theme.colors.primary } else { theme.colors.background }
                            border: Border { width: 1dp, color: theme.colors.outline }
                            list.full_line: i % 25 == 0
                            Text(if i % 25 == 0 { "Section {i / 25 + 1}" } else { "Card {i + 1}" }) {
                                font_weight: FontWeight::semibold
                                color: if i % 25 == 0 { theme.colors.on_primary } else { theme.colors.foreground }
                            }
                            if i % 25 != 0 {
                                Column { width: fill; height: fill; corner_radius: 6dp; background: tint(i) }
                            }
                        }
                    }
                }
            }
        }
    }
}
