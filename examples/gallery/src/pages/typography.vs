// Typography: sizes, weights, styles and families; line height, wrapping,
// line limits and ellipsis; alignment, shadows, selectable text and links.

import gallery::Route
import kit::{Page, Sample, Readout, Note}

const PANGRAM: String = "The quick brown fox jumps over the lazy dog."

export component TypographyPage {
    state lines: F64 = 2.0
    state wrapped = true
    state alignment: U32 = 0
    state opened = "none"

    view {
        Page {
            page: typography
            Sample {
                title: "Sizes"
                caption: "Font sizes in sp follow the system's text scale; em sizes are relative to the parent's, so the theme's scale composes. Each line here is a Text with a font_size."
                Text("Display 40") { font_size: 40sp; font_weight: bold }
                Text("Headline 28") { font_size: 28sp; font_weight: semibold }
                Text("Title 20") { font_size: 20sp; font_weight: semibold }
                Text("Body 15: ratios 16:9 and 4:3, at 12:30.") { font_size: 15sp }
                Text("Caption 12, in the muted color") { font_size: 12sp; color: theme.colors.muted }
            }
            Sample {
                title: "Weights and styles"
                caption: "font_weight runs from thin to heavy and picks the nearest face the app packages; font_style: italic picks the family's italic."
                Wrap {
                    width: fill
                    gap: 18dp
                    row_gap: 8dp
                    align: end
                    Text("Light") { font_size: 18sp; font_weight: light }
                    Text("Regular") { font_size: 18sp }
                    Text("Medium") { font_size: 18sp; font_weight: medium }
                    Text("Semibold") { font_size: 18sp; font_weight: semibold }
                    Text("Bold") { font_size: 18sp; font_weight: bold }
                    Text("Italic") { font_size: 18sp; font_style: italic }
                    Text("Bold italic") { font_size: 18sp; font_weight: bold; font_style: italic }
                }
            }
            Sample {
                title: "Families"
                caption: "FontFamily names the system UI face, serif, monospace, or a family the app packages by name."
                Text("System UI: {PANGRAM}") { font_family: system_ui }
                Text("Monospace: let x = 42; // {PANGRAM}") { font_family: monospace }
                Text("Named \"Noto Sans\": {PANGRAM}") { font_family: named("Noto Sans") }
            }
            Sample {
                title: "Wrapping, lines and ellipsis"
                caption: "soft_wrap breaks lines at the box's width; max_lines stops after that many, and overflow: ellipsis ends the last with an ellipsis. line_height spaces the lines."
                Wrap {
                    gap: 16dp
                    row_gap: 16dp
                    align: center
                    CheckBox("Wrap") { bind checked <=> wrapped }
                    Text("Lines")
                    Stepper { min: Some(1.0); max: Some(6.0); label: "Lines"; bind value <=> lines }
                    Readout { label: "max_lines"; value: "{lines as I64}" }
                }
                Text("Viso shapes text with its own runtime: it breaks lines by the Unicode rules, falls back across the faces the app packages, lays out right-to-left runs, and keeps the measured lines until the text, its style or its width change. A paragraph long enough to run past a few lines shows how wrapping, line limits and the ellipsis meet.") {
                    width: fill
                    soft_wrap: wrapped
                    max_lines: lines as U32
                    overflow: ellipsis
                    line_height: 1.5em
                }
            }
            Sample {
                title: "Alignment"
                caption: "align places each line between the box's start and end, which turn over in a right-to-left layout."
                SegmentedControl {
                    width: 260dp
                    max_width: 100%
                    semantics.label: "Alignment"
                    bind selected <=> alignment
                    Text("Start")
                    Text("Center")
                    Text("End")
                }
                Text("Lines aligned within their box.\nThe second line is longer than the first one.") {
                    width: fill
                    align: match alignment {
                        0 => start
                        1 => center
                        _ => end
                    }
                }
            }
            Sample {
                title: "Shadows"
                caption: "text_shadow draws offset, blurred copies under the glyphs; inset: true draws them inside, as an engraving."
                Wrap {
                    gap: 28dp
                    row_gap: 28dp
                    align: center
                    Text("Lifted") {
                        font_size: 30sp
                        font_weight: bold
                        text_shadow: { y: 3dp, blur: 6dp, color: #00000059 }
                    }
                    Text("Glow") {
                        font_size: 30sp
                        font_weight: bold
                        color: #ffffff
                        text_shadow: [{ y: 0dp, blur: 10dp, color: #3b6cf0 }, { y: 0dp, blur: 3dp, color: #3b6cf0 }]
                    }
                    Text("Engraved") {
                        font_size: 30sp
                        font_weight: bold
                        color: #9aa1ac
                        text_shadow: { x: 1dp, y: 1dp, blur: 1dp, color: #00000080, inset: true }
                    }
                }
            }
            Sample {
                title: "Selectable text and links"
                caption: "selectable: true lets a Text be selected and copied, by drag, double and triple click, or long press; it takes no typing. A LinkLabel is a link: Enter or a click activates it, and with no handler the system opens it."
                Text("Select this sentence, then copy it with the platform's shortcut.") {
                    width: fill
                    selectable: true
                    soft_wrap: true
                }
                Row {
                    gap: 16dp
                    LinkLabel("Open the Viso repository") { url: "https://github.com/visoui/viso" }
                    LinkLabel("A link the page handles") {
                        url: "gallery://typography"
                        on link(e) { opened = e.url; e.prevent_default() }
                    }
                }
                Readout { label: "handled"; value: opened }
            }
        }
    }
}
