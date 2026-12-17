// A pager and a carousel: full pages that snap one at a time with dots, and
// cards that snap to the center; and page numbers.

import gallery::Route
import kit::{Page, Sample, Readout, Note, tint}

record Slide {
    title: String
    text: String
}

fn slides() -> List<Slide> {
    [
        { title: "Retained", text: "The tree is kept between frames; a change marks only what it touches." },
        { title: "GPU first", text: "Every frame is drawn by the GPU from batched primitives." },
        { title: "Typed", text: "Views are checked as they compile, in Rust and in .vs alike." },
        { title: "Adaptive", text: "Layouts follow the room they have, not the device's name." },
    ]
}

export component PagerPage {
    state page_at: I64 = 0
    state card_at: I64 = 0
    state result_page: U32 = 1

    view {
        Page {
            page: pager
            Sample {
                title: "Pager"
                caption: "A virtual list across with pages: true makes each row exactly the viewport's width, snapping a page at a time; page_dots overlays the dots, which a click or the arrow keys move along."
                VirtualList {
                    width: fill
                    height: 200dp
                    axis: row
                    pages: true
                    page_dots: true
                    scroll_bars: false
                    corner_radius: 14dp
                    semantics.label: "Pages"
                    on snap_changed(e) { page_at = e.value as I64 }
                    for slide in slides() key slide.title {
                        Column {
                            width: fill
                            height: fill
                            gap: 8dp
                            justify: center
                            padding: { start: 32dp, end: 32dp }
                            background: linear { angle: 120deg, colors: [#4b3fd8, #3b6cf0] }
                            Text(slide.title) { color: #ffffff; font_size: 26sp; font_weight: bold }
                            Text(slide.text) { width: fill; color: #ffffffd9; soft_wrap: true }
                        }
                    }
                }
                Readout { label: "page"; value: "{page_at + 1} of 4" }
            }
            Sample {
                title: "Carousel"
                caption: "snap: Snap::center rests a card in the middle; snap_inset keeps its neighbours peeking in at the edges."
                Scroll {
                    width: fill
                    height: 180dp
                    axis: row
                    snap: center
                    snap_inset: 24dp
                    scroll_bars: false
                    on snap_changed(e) { card_at = e.value as I64 }
                    Row {
                        gap: 14dp
                        padding: { start: 24dp, end: 24dp, top: 6dp, bottom: 6dp }
                        for i in [0, 1, 2, 3, 4, 5, 6, 7] key i {
                            Column {
                                width: 260dp
                                height: fill
                                padding: 16dp
                                justify: end
                                corner_radius: 16dp
                                background: linear { angle: 200deg, colors: [tint(i), tint(i + 3)] }
                                shadow: { y: 4dp, blur: 10dp, color: #00000026 }
                                Text("Album {i + 1}") { color: #ffffff; font_size: 18sp; font_weight: bold }
                            }
                        }
                    }
                }
                Readout { label: "centered"; value: "album {card_at + 1}" }
            }
            Sample {
                title: "Pagination"
                caption: "Pagination binds the current page of count: the first and last pages, the current one with its siblings either side, and an ellipsis for each run left out, so the row keeps one width. Left and Right step a page, Home and End go to the ends."
                Pagination { count: 24; bind current <=> result_page }
                Readout { label: "showing"; value: "results {(result_page - 1) * 10 + 1} to {result_page * 10}" }
            }
        }
    }
}
