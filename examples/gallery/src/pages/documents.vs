// Documents: Markdown and HTML rendered into native text, headings, lists,
// quotes, code and tables, from a source the page can edit.

import gallery::Route
import kit::{Page, Sample, Note, Field}

const MARKDOWN: String = "# Release notes\n\nThis version brings **faster layout**, *smoother* scrolling and `VirtualList` tweaks.\n\n## What changed\n\n- Lists keep their place on resize\n- Text shapes once per change\n  - even inside tables\n- [Read more](https://example.com)\n\n> Retained mode means doing less work, not more.\n\n```\nfn main() {{\n    viso::run::<App>();\n}}\n```\n\n| Feature | Status |\n|---|---|\n| Grid | done |\n| Dock | done |\n"

export component DocumentsPage {
    state source = MARKDOWN

    view {
        Page {
            page: Route::documents
            Sample {
                title: "Markdown, edited live"
                caption: "Type on the left; the document on the right re-renders: headings, emphasis, inline code, nested lists, links, quotes, fenced code and tables, laid out as native text."
                Flex {
                    width: fill
                    axis: if env.size_class == SizeClass::Compact { Axis::column } else { Axis::row }
                    gap: 14dp
                    TextInput {
                        width: fill
                        height: 380dp
                        multiline: true
                        font_family: FontFamily::monospace
                        font_size: 12sp
                        styles: [Field]
                        semantics.label: "Markdown source"
                        bind value <=> source
                    }
                    Column {
                        width: fill
                        height: 380dp
                        padding: 14dp
                        corner_radius: 10dp
                        background: theme.colors.background
                        border: Border { width: 1dp, color: theme.colors.outline }
                        clip: true
                        MarkdownSample { width: fill; height: fill; source: source }
                    }
                }
            }
            Sample {
                title: "HTML"
                caption: "A fragment of HTML in the same document model: paragraphs, inline styles, lists, links and a table."
                Column {
                    width: fill
                    height: 300dp
                    padding: 14dp
                    corner_radius: 10dp
                    background: theme.colors.background
                    clip: true
                    HtmlSample { width: fill; height: fill; source: "" }
                }
            }
            Note { text: "viso::widgets::markdown and html are Rust widgets, shown through the samples package." }
        }
    }
}
