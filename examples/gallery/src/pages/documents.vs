// Documents: Markdown and HTML rendered into native text, headings, lists,
// quotes, code and tables, from a source the page can edit.

import gallery::Route
import kit::{Page, Sample, Note, Field, Readout}

const MARKDOWN: String = "# Release notes\n\nThis version brings **faster layout**, *smoother* scrolling and `VirtualList` tweaks.\n\n## What changed\n\n- Lists keep their place on resize\n- Text shapes once per change\n  - even inside tables\n- [Read more](https://example.com)\n\n## Before the release\n\n- [x] Faster startup\n- [ ] Dark theme polish\n- [ ] Write the notes\n\n> Retained mode means doing less work, not more.\n\n```\nfn main() {{\n    viso::run::<App>();\n}}\n```\n\n| Feature | Status |\n|---|---|\n| Grid | done |\n| Dock | done |\n"

const DIGEST: String = "<h2>Weekly digest</h2><p>Three things happened this week, and <b>one</b> of them was <i>planned</i>.</p><ul><li>The gallery gained a dock</li><li>Dates learned their weeks</li><li>Menus open where you click</li></ul><blockquote>Small steps, every day.</blockquote><p>Read <a href=\"https://example.com/digest\">the full digest</a>.</p>"

export component DocumentsPage {
    state source = MARKDOWN
    state ticks = 0

    view {
        Page {
            page: documents
            Sample {
                title: "Markdown, edited live"
                caption: "Markdown {{ bind source <=> source }} lays out headings, emphasis, inline code, nested lists, links, quotes, fenced code and tables as native text. Type on the left and it re-renders; tick a task box on the right and the source is rewritten."
                Flex {
                    width: fill
                    axis: if env.size_class == Compact { column } else { row }
                    gap: 14dp
                    TextInput {
                        width: fill
                        height: 380dp
                        multiline: true
                        font_family: monospace
                        font_size: 12sp
                        styles: [Field]
                        semantics.label: "Markdown source"
                        bind value <=> source
                    }
                    Scroll {
                        width: fill
                        height: 380dp
                        corner_radius: 10dp
                        background: theme.colors.background
                        border: { width: 1dp, color: theme.colors.outline }
                        Column {
                            width: fill
                            padding: 14dp
                            Markdown {
                                width: fill
                                selectable: true
                                bind source <=> source
                                on changed(e) { ticks += 1 }
                            }
                        }
                    }
                }
                Readout { label: "task boxes ticked"; value: "{ticks}" }
            }
            Sample {
                title: "HTML"
                caption: "Html(source) reads a fragment into the same document model: paragraphs, emphasis, lists, quotes, links and tables. It keeps text and structure only; no script runs and nothing loads."
                Column {
                    width: fill
                    padding: 14dp
                    corner_radius: 10dp
                    background: theme.colors.background
                    border: { width: 1dp, color: theme.colors.outline }
                    Html(DIGEST) { width: fill }
                }
            }
            Note { text: "Markdown and Html are standard widgets; a view that names one links it, and the web export renders the same source in the page." }
        }
    }
}
