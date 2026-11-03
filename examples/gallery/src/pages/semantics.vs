// Semantics: the tree assistive technology reads — roles, names, hints,
// values, headings, live regions — and how a custom control joins it.

import gallery::Route
import kit::{Page, Sample, Readout, Note, Filled, Outlined}

// A star rating built from shapes: one adjustable slider to a screen
// reader, its value read out.
component Rating {
    input value: I64
    event changed(value: I64)

    view {
        Row {
            gap: 4dp
            focusable: true
            semantics.role: Role::slider
            semantics.label: "Rating"
            semantics.value: Option::Some("{value} of 5 stars")
            on key_down(e) {
                match e.key {
                    Key::arrow_right => { if value < 5 { emit changed(value + 1) } }
                    Key::arrow_left => { if value > 1 { emit changed(value - 1) } }
                    _ => {}
                }
            }
            on click {}
            for n in [1, 2, 3, 4, 5] key n {
                Svg(asset("icons/star.svg")) {
                    width: 26dp
                    height: 26dp
                    tint: Option::Some(if n <= value { #f59f00 } else { theme.colors.outline })
                    semantics.hidden: true
                    on click { emit changed(n) }
                }
            }
        }
    }
}

export component SemanticsPage {
    state stars = 3
    state saved = 0
    state status = "Nothing saved yet."

    view {
        Page {
            page: Route::semantics
            Sample {
                title: "Roles, names and values"
                caption: "Widgets project their role, state and value; a custom control sets them: this rating is one slider named Rating whose value reads three of five stars, and the arrow keys adjust it. Its star shapes are hidden from the tree."
                Wrap {
                    gap: 14dp
                    row_gap: 14dp
                    align: Align::center
                    Rating { value: stars; on changed(e) { stars = e.value } }
                    Readout { label: "value"; value: "{stars} of 5 stars" }
                }
            }
            Sample {
                title: "Merged and hidden"
                caption: "semantics.merge folds a group's text into one node, read as one: the card below is one link, not three texts. semantics.hidden takes decoration out."
                Row {
                    width: fill
                    gap: 12dp
                    align: Align::center
                    padding: 12dp
                    corner_radius: 12dp
                    background: theme.colors.background
                    focusable: true
                    cursor: Cursor::pointer
                    semantics.role: Role::link
                    semantics.merge: true
                    semantics.hint: "Opens the article"
                    on click {}
                    Svg(asset("icons/star.svg")) { width: 22dp; height: 22dp; tint: Option::Some(theme.colors.primary); semantics.hidden: true }
                    Column {
                        width: fill
                        gap: 2dp
                        Text("Retained mode, explained") { font_weight: FontWeight::semibold }
                        Text("5 min read · Viso blog") { font_size: 12sp; color: theme.colors.muted }
                    }
                }
            }
            Sample {
                title: "Live regions"
                caption: "A node with semantics.live: LiveRegion::polite is announced when its text changes, after what is being read; assertive interrupts. A Toast is polite by itself."
                Wrap {
                    gap: 12dp
                    row_gap: 12dp
                    align: Align::center
                    Button("Save") { styles: [Filled]; on click { saved += 1; status = "Saved {saved} time" + if saved == 1 { "" } else { "s" } + "." } }
                    Text(status) { semantics.live: LiveRegion::polite; color: theme.colors.muted }
                }
            }
            Sample {
                title: "Headings"
                caption: "semantics.role: Role::heading with a heading_level lets a reader jump between sections: every page here has a level 1 title and level 2 sample titles."
                Column {
                    gap: 4dp
                    Text("Level 1") { font_size: 22sp; font_weight: FontWeight::bold; semantics.role: Role::heading; semantics.heading_level: 3 }
                    Text("Headings are announced with their level and listed by the screen reader's rotor or elements list.") { width: fill; soft_wrap: true; color: theme.colors.muted }
                }
            }
            Note { text: "The tree reaches VoiceOver, Narrator, Orca and TalkBack through AccessKit, and the web through ARIA. A handler on a plain container without a role, a name or a keyboard path is a warning at compile time." }
        }
    }
}
