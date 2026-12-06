// Rich text: a paragraph of spans, each styled on its own, links that
// report to the page, and spans that follow state.

import gallery::Route
import kit::{Page, Sample, Readout, Note}

export component RichTextPage {
    state opened = "none"
    state unread = 3
    state urgent = false

    view {
        Page {
            page: rich_text
            Sample {
                title: "Spans"
                caption: "A Text's spans concatenate into one paragraph that wraps as one; each span sets only what it changes — weight, style, color, a highlight, a family, a size, a raise, an underline or a strike — and takes the rest from the Text."
                Text {
                    width: fill
                    font_size: 16sp
                    line_height: 1.6em
                    soft_wrap: true
                    spans: [
                        { text: "Viso draws " },
                        { text: "bold", font_weight: bold },
                        { text: ", " },
                        { text: "italic", font_style: italic },
                        { text: ", " },
                        { text: "colored", color: #7048e8 },
                        { text: " and " },
                        { text: "highlighted", background: #ffe066 },
                        { text: " runs; " },
                        { text: "monospace code", font_family: monospace, background: #0000000f },
                        { text: ", " },
                        { text: "underlined", underline: true },
                        { text: " and " },
                        { text: "struck", strikethrough: true },
                        { text: " words; E = mc" },
                        { text: "2", font_size: 70%, raise: 0.5em },
                        { text: ", H" },
                        { text: "2", font_size: 70%, raise: -0.2em },
                        { text: "O; and " },
                        { text: "large", font_size: 24sp, font_weight: semibold },
                        { text: " beside small, on one baseline." },
                    ]
                }
            }
            Sample {
                title: "Links"
                caption: "A span with a link is focusable and activates on a click or Enter; on link receives its url, and prevent_default keeps the system from opening it. Tab moves from link to link."
                Text {
                    width: fill
                    font_size: 15sp
                    line_height: 1.5em
                    soft_wrap: true
                    on link(e) { opened = e.url; e.prevent_default() }
                    spans: [
                        { text: "Read the " },
                        { text: "layout guide", link: "gallery://flex", color: theme.colors.primary, underline: true },
                        { text: ", see the " },
                        { text: "virtual list", link: "gallery://virtual_list", color: theme.colors.primary, underline: true },
                        { text: ", or visit " },
                        { text: "example.com", link: "https://example.com", color: theme.colors.primary, underline: true },
                        { text: "." },
                    ]
                }
                Readout { label: "link"; value: opened }
            }
            Sample {
                title: "Spans that follow state"
                caption: "Spans are values like any other: a computed list re-styles a part of the sentence as state changes, and only that paragraph is shaped again."
                Wrap {
                    gap: 10dp
                    row_gap: 10dp
                    align: center
                    Stepper { value: unread as F64; min: Some(0.0); max: Some(120.0); label: "Unread"; on changed(v) { unread = v.value as I64 } }
                    CheckBox("Urgent") { bind checked <=> urgent }
                }
                Text {
                    width: fill
                    font_size: 15sp
                    soft_wrap: true
                    spans: [
                        { text: "You have " },
                        { text: "{unread} unread", font_weight: bold, color: if urgent { theme.colors.error } else { theme.colors.primary } },
                        { text: if unread == 1 { " message" } else { " messages" } },
                        { text: if urgent { " — some need you today." } else { "." }, font_style: if urgent { italic } else { normal } },
                    ]
                }
            }
        }
    }
}
