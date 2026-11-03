// Scroll: a viewport over content taller or wider than it — reported as it
// moves, snapping to its items, with sticky headers, a pull to refresh, and
// scrolled from code through a named node.

import gallery::Route
import viso::time
import kit::{Page, Sample, Readout, Note, Block, tint, Outlined}

fn letters() -> List<String> {
    ["A", "B", "C", "D", "E"]
}

fn names(letter: String) -> List<String> {
    match letter {
        "A" => ["Ada", "Alan", "Alice", "Amir"]
        "B" => ["Barbara", "Bjarne", "Brian"]
        "C" => ["Charles", "Chen", "Claude", "Cleo"]
        "D" => ["Dennis", "Donald", "Dorothy"]
        _ => ["Edsger", "Elena", "Emmy", "Ezra"]
    }
}

export component ScrollPage {
    state viewport: I64 = 0
    state content: I64 = 0
    state moves = 0
    state refreshing = false
    state refreshed = 0
    state snapped: I64 = 0

    task reload() -> I64 {
        await time::sleep(800ms)
        1
    }

    action refresh() {
        refreshing = true
        start reload() as reloading {
            policy = [TaskPolicy::keep_latest]
            success (_n) { refreshing = false; refreshed += 1 }
        }
    }

    view {
        Page {
            page: Route::scroll
            Sample {
                title: "Vertical, reported, scrolled from code"
                caption: "A Scroll is a viewport over one child; it reports scroll_changed with its offset, viewport and content after layout. A named node scrolls from a handler: list.scroll_to(..) and scroll_by(..), smooth or at once."
                Row {
                    gap: 8dp
                    Button("Top") { styles: [Outlined]; on click { list.scroll_to(Offset { x: 0dp, y: 0dp }, true) } }
                    Button("Down 200") { styles: [Outlined]; on click { list.scroll_by(Offset { x: 0dp, y: 200dp }, true) } }
                    Button("Bottom") { styles: [Outlined]; on click { list.scroll_to(Offset { x: 0dp, y: 100000dp }, true) } }
                    Readout { label: "viewport"; value: "{viewport}dp of {content}dp" }
                    Readout { label: "reports"; value: "{moves}" }
                }
                node list: Scroll {
                    width: fill
                    height: 200dp
                    corner_radius: 10dp
                    background: theme.colors.background
                    on scroll_changed(e) { viewport = (e.viewport.height / 1dp) as I64; content = (e.content.height / 1dp) as I64; moves += 1 }
                    Column {
                        width: fill
                        for i in [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23, 24] key i {
                            Row {
                                width: fill
                                gap: 10dp
                                align: Align::center
                                padding: EdgeInsets { start: 14dp, end: 14dp, top: 9dp, bottom: 9dp }
                                Column { width: 10dp; height: 10dp; corner_radius: 5dp; background: tint(i) }
                                Text("Row {i}")
                            }
                        }
                    }
                }
            }
            Sample {
                title: "Snapping across"
                caption: "axis: Axis::row scrolls across; snap: Snap::start stops at the item nearest the fling's end, and snap_inset keeps the inset of a carousel. snap_changed reports the item it rests on."
                Scroll {
                    width: fill
                    height: 140dp
                    axis: Axis::row
                    snap: Snap::start
                    snap_inset: 4dp
                    scroll_bars: false
                    on snap_changed(e) { snapped = e.value as I64 }
                    Row {
                        gap: 12dp
                        padding: 4dp
                        for i in [0, 1, 2, 3, 4, 5, 6, 7, 8, 9] key i {
                            Column {
                                width: 200dp
                                height: fill
                                gap: 4dp
                                padding: 14dp
                                corner_radius: 14dp
                                background: Fill::linear { angle: 135deg, colors: [tint(i), tint(i + 1)] }
                                Text("Card {i + 1}") { color: #ffffff; font_size: 17sp; font_weight: FontWeight::bold }
                                Text("Swipe or scroll sideways") { color: #ffffffcc; font_size: 12sp }
                            }
                        }
                    }
                }
                Readout { label: "resting on"; value: "card {snapped + 1}" }
            }
            Sample {
                title: "Sticky headers and pull to refresh"
                caption: "sticky: true holds a header at the viewport's top while its group scrolls under it, until the next pushes it off. Declaring on refresh makes the viewport pull to refresh; refreshing says when it is done."
                Row {
                    gap: 8dp
                    Button("Refresh") { styles: [Outlined]; enabled: !refreshing; on click { refresh() } }
                    Readout { label: "refreshed"; value: "{refreshed} times" }
                }
                Scroll {
                    width: fill
                    height: 240dp
                    corner_radius: 10dp
                    background: theme.colors.background
                    refreshing: refreshing
                    on refresh { refresh() }
                    Column {
                        width: fill
                        for letter in letters() key letter {
                            Column {
                                width: fill
                                Row {
                                    width: fill
                                    padding: EdgeInsets { start: 14dp, top: 6dp, bottom: 6dp }
                                    background: theme.colors.surface
                                    sticky: true
                                    Text(letter) { font_size: 12sp; font_weight: FontWeight::bold; color: theme.colors.primary }
                                }
                                for name in names(letter) key name {
                                    Row {
                                        width: fill
                                        padding: EdgeInsets { start: 14dp, top: 10dp, bottom: 10dp }
                                        Text(name)
                                    }
                                }
                            }
                        }
                    }
                }
                Note { text: "Drag the list down past its top with a finger or the trackpad to refresh it; the keyboard scrolls it once it has the focus." }
            }
        }
    }
}
