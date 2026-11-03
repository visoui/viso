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
            page: Route::rich_text
            Sample {
                title: "Spans"
                caption: "A Text's spans concatenate into one paragraph that wraps as one; each span sets only what it changes — weight, style, color, a highlight, a family, a size, a raise, an underline or a strike — and takes the rest from the Text."
                Text {
                    width: fill
                    font_size: 16sp
                    line_height: 1.6em
                    soft_wrap: true
                    spans: [
                        Span { text: "Viso draws " },
                        Span { text: "bold", font_weight: Option::Some(FontWeight::bold) },
                        Span { text: ", " },
                        Span { text: "italic", font_style: Option::Some(FontStyle::italic) },
                        Span { text: ", " },
                        Span { text: "colored", color: Option::Some(#7048e8) },
                        Span { text: " and " },
                        Span { text: "highlighted", background: Option::Some(#ffe066) },
                        Span { text: " runs; " },
                        Span { text: "monospace code", font_family: Option::Some(FontFamily::monospace), background: Option::Some(#0000000f) },
                        Span { text: ", " },
                        Span { text: "underlined", underline: true },
                        Span { text: " and " },
                        Span { text: "struck", strikethrough: true },
                        Span { text: " words; E = mc" },
                        Span { text: "2", font_size: Option::Some(70%), raise: Option::Some(0.5em) },
                        Span { text: ", H" },
                        Span { text: "2", font_size: Option::Some(70%), raise: Option::Some(-0.2em) },
                        Span { text: "O; and " },
                        Span { text: "large", font_size: Option::Some(24sp), font_weight: Option::Some(FontWeight::semibold) },
                        Span { text: " beside small, on one baseline." },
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
                        Span { text: "Read the " },
                        Span { text: "layout guide", link: Option::Some("gallery://flex"), color: Option::Some(theme.colors.primary), underline: true },
                        Span { text: ", see the " },
                        Span { text: "virtual list", link: Option::Some("gallery://virtual_list"), color: Option::Some(theme.colors.primary), underline: true },
                        Span { text: ", or visit " },
                        Span { text: "example.com", link: Option::Some("https://example.com"), color: Option::Some(theme.colors.primary), underline: true },
                        Span { text: "." },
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
                    align: Align::center
                    Stepper { value: unread as F64; min: Option::Some(0.0); max: Option::Some(120.0); label: "Unread"; on changed(v) { unread = v.value as I64 } }
                    CheckBox("Urgent") { bind checked <=> urgent }
                }
                Text {
                    width: fill
                    font_size: 15sp
                    soft_wrap: true
                    spans: [
                        Span { text: "You have " },
                        Span { text: "{unread} unread", font_weight: Option::Some(FontWeight::bold), color: Option::Some(if urgent { theme.colors.error } else { theme.colors.primary }) },
                        Span { text: if unread == 1 { " message" } else { " messages" } },
                        Span { text: if urgent { " — some need you today." } else { "." }, font_style: Option::Some(if urgent { FontStyle::italic } else { FontStyle::normal }) },
                    ]
                }
            }
        }
    }
}
