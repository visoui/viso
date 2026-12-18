// Adaptive layout: the size class of the room a view has, a scope that
// classifies a box by its own width, a list beside its detail when there is
// room for both, and destinations a bar, a rail or a sidebar by the room.

import gallery::Route
import kit::{Page, Sample, Readout, Note, Block, Outlined}

fn class_name(c: SizeClass) -> String {
    match c {
        SizeClass::Compact => "Compact"
        SizeClass::Medium => "Medium"
        SizeClass::Expanded => "Expanded"
    }
}

// A letter in the split's inbox.
@derive(Eq)
record Letter {
    from: String
    subject: String
    body: String
}

fn letters() -> List<Letter> {
    [
        {
            from: "Ines",
            subject: "Lunch on Friday?",
            body: "There is a new place by the river; shall we try it at one?"
        },
        {
            from: "Tomas",
            subject: "Build is green",
            body: "All 412 tests pass on every target. Shipping tonight."
        },
        {
            from: "Mei",
            subject: "Slides for Monday",
            body: "I moved the roadmap to the front and cut the history section."
        },
        {
            from: "Ravi",
            subject: "Trip photos",
            body: "The ridge at dawn came out better than I hoped. Album attached."
        },
    ]
}

// The letter open, with a way back to the inbox where it stands over it:
// where the split's scope is compact.
component Opened {
    input letter: Letter
    event back()

    view {
        Column {
            width: fill
            gap: 8dp
            Button("Back to inbox") {
                styles: [Outlined]
                visible: env.size_class == SizeClass::Compact
                on click { emit back() }
            }
            Text(letter.subject) { font_size: 16sp; font_weight: bold }
            Text("From {letter.from}") { font_size: 12sp; color: theme.colors.muted }
            Text(letter.body) { width: fill; soft_wrap: true }
        }
    }
}

// What a box shows for the size class it is in: a different structure for
// each, as a shell picks its navigation.
component Shelf {
    view {
        Column {
            width: fill
            gap: 8dp
            Readout { label: "env.size_class here"; value: class_name(env.size_class) }
            match env.size_class {
                SizeClass::Compact => {
                    Column {
                        width: fill
                        gap: 6dp
                        Block { label: "One"; hue: 0; fills: true }
                        Block { label: "Two"; hue: 1; fills: true }
                        Block { label: "Three"; hue: 2; fills: true }
                    }
                }
                SizeClass::Medium => {
                    Grid {
                        width: fill
                        height: fit
                        columns: [fr(1.0), fr(1.0)]
                        column_gap: 6dp
                        row_gap: 6dp
                        Block { label: "One"; hue: 0; fills: true }
                        Block { label: "Two"; hue: 1; fills: true }
                        Block { label: "Three"; hue: 2; fills: true; grid.column_span: 2 }
                    }
                }
                SizeClass::Expanded => {
                    Row {
                        width: fill
                        gap: 6dp
                        Block { label: "One"; hue: 0; fills: true }
                        Block { label: "Two"; hue: 1; fills: true }
                        Block { label: "Three"; hue: 2; fills: true }
                    }
                }
            }
        }
    }
}

export component AdaptivePage {
    state room: F32 = 520.0
    state mail_room: F32 = 900.0
    state reading = false
    state nav_room: F32 = 900.0
    state place: U32 = 0
    state likes = 0
    state open: Letter = {
        from: "Ines",
        subject: "Lunch on Friday?",
        body: "There is a new place by the river; shall we try it at one?"
    }

    view {
        Page {
            page: adaptive
            Sample {
                title: "The window's size class"
                caption: "env.size_class is Compact, Medium or Expanded by the width the view has; a match on it switches structure, and the structure stays while the width moves within one class. This gallery's shell uses it to trade the sidebar for a list."
                Readout { label: "this page"; value: class_name(env.size_class) }
            }
            Sample {
                title: "A scope of its own"
                caption: "An AdaptiveScope classifies by its own incoming width, not the window's, so a panel adapts to the room it is given. Drag the slider to resize the box: one column, then two, then a row."
                Row {
                    width: fill
                    gap: 12dp
                    align: center
                    Text("Width")
                    Slider {
                        width: fill
                        max_width: 320dp
                        min: 240.0
                        max: 900.0
                        semantics.label: "Box width"
                        bind value <=> room
                    }
                    Readout { label: "box"; value: "{room as I64}dp" }
                }
                // The scope classifies the width the box gives it.
                Column {
                    width: room * 1dp
                    max_width: 100%
                    padding: 10dp
                    corner_radius: 10dp
                    background: theme.colors.background
                    border: { width: 1dp, color: theme.colors.outline }
                    AdaptiveScope {
                        width: fill
                        Shelf {}
                    }
                }
            }
            Sample {
                title: "Adaptive split"
                caption: "AdaptiveSplit {{ bind detail <=> reading }} puts its list beside its detail from the size class side_by_side names; narrower, the list alone, the detail coming in over it when shown, and Escape or back returning to the list. Both panes build once, so the letter open survives a resize. Drag the slider to narrow the box."
                Row {
                    width: fill
                    gap: 12dp
                    align: center
                    Text("Width")
                    Slider {
                        width: fill
                        max_width: 320dp
                        min: 320.0
                        max: 900.0
                        semantics.label: "Mailbox width"
                        bind value <=> mail_room
                    }
                    Readout { label: "detail shown"; value: "{reading}" }
                }
                Column {
                    width: mail_room * 1dp
                    max_width: 100%
                    height: 320dp
                    corner_radius: 10dp
                    border: { width: 1dp, color: theme.colors.outline }
                    clip: true
                    AdaptiveScope {
                        width: fill
                        height: fill
                        AdaptiveSplit {
                            side_by_side: SizeClass::Medium
                            list_width: 220dp
                            bind detail <=> reading
                            Column {
                                background: theme.colors.surface
                                padding: 6dp
                                gap: 2dp
                                semantics.label: "Inbox"
                                for letter in letters() key letter.subject {
                                    Column {
                                        width: fill
                                        gap: 2dp
                                        padding: 8dp
                                        corner_radius: 8dp
                                        background: if letter == open {
                                            theme.colors.background
                                        } else { theme.colors.surface }
                                        semantics.role: button
                                        semantics.label: letter.subject
                                        on click {
                                            open = letter
                                            reading = true
                                        }
                                        Text(letter.from) { font_size: 13sp; font_weight: semibold }
                                        Text(letter.subject) {
                                            font_size: 12sp
                                            color: theme.colors.muted
                                        }
                                    }
                                }
                            }
                            Column {
                                background: theme.colors.background
                                padding: 16dp
                                gap: 8dp
                                semantics.label: "Letter"
                                Opened { letter: open; on back { reading = false } }
                            }
                        }
                    }
                }
            }
            Sample {
                title: "Adaptive navigation"
                caption: "AdaptiveNavigation {{ destinations: [..]; bind selected <=> place }} lays its destinations out by the size class at it: a bar below the page when compact, a rail before it when medium, a sidebar when expanded. Each page builds once, so what it holds survives a switch. Drag the slider to narrow the box."
                Row {
                    width: fill
                    gap: 12dp
                    align: center
                    Text("Width")
                    Slider {
                        width: fill
                        max_width: 320dp
                        min: 320.0
                        max: 1000.0
                        semantics.label: "Navigation width"
                        bind value <=> nav_room
                    }
                    Readout { label: "destination"; value: "{place}" }
                }
                Column {
                    width: nav_room * 1dp
                    max_width: 100%
                    height: 320dp
                    corner_radius: 10dp
                    border: { width: 1dp, color: theme.colors.outline }
                    clip: true
                    AdaptiveScope {
                        width: fill
                        height: fill
                        AdaptiveNavigation {
                            destinations: [
                                NavigationDestination { label: "Home", icon: Some(IconName::dot) },
                                NavigationDestination {
                                    label: "Search",
                                    icon: Some(IconName::search)
                                },
                                NavigationDestination {
                                    label: "Plans",
                                    icon: Some(IconName::calendar)
                                },
                                NavigationDestination { label: "More", icon: Some(IconName::more) },
                            ]
                            bind selected <=> place
                            Column {
                                padding: 16dp
                                gap: 8dp
                                background: theme.colors.background
                                semantics.label: "Home page"
                                Text("What is new") { font_size: 16sp; font_weight: bold }
                                Text("Three letters and a build since you last looked.") {
                                    width: fill
                                    soft_wrap: true
                                }
                                Button("Liked {likes}") {
                                    styles: [Outlined]
                                    on click { likes += 1 }
                                }
                            }
                            Column {
                                padding: 16dp
                                gap: 8dp
                                background: theme.colors.background
                                semantics.label: "Search page"
                                Text("Find anything") { font_size: 16sp; font_weight: bold }
                                Text("Letters, people and plans, as you type.") {
                                    color: theme.colors.muted
                                }
                            }
                            Column {
                                padding: 16dp
                                gap: 8dp
                                background: theme.colors.background
                                semantics.label: "Plans page"
                                Text("This week") { font_size: 16sp; font_weight: bold }
                                Text("Lunch on Friday, slides on Monday.") {
                                    color: theme.colors.muted
                                }
                            }
                            Column {
                                padding: 16dp
                                gap: 8dp
                                background: theme.colors.background
                                semantics.label: "More page"
                                Text("How it behaves") { font_size: 16sp; font_weight: bold }
                                Text("Narrow the box to move the destinations below.") {
                                    color: theme.colors.muted
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}
