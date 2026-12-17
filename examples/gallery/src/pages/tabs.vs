// Tabs over their pages, sections that expand, an accordion of them, a
// breadcrumb, and a navigation stack of pages that slide over each other.

import gallery::Route
import kit::{Page, Sample, Readout, Note, Block, Outlined, Filled}

// A tab's caption, lit while its tab is selected.
component TabCaption {
    input label: String

    view {
        Row {
            padding: { start: 14dp, end: 14dp, top: 8dp, bottom: 8dp }
            corner_radius: 8dp
            semantics.label: label
            styles: [Selected]
            Text(label) { font_size: 14sp }
        }
    }
}

// The folders from the top down to folder `at`.
fn path_to(at: U32) -> List<String> {
    let mut out: List<String> = []
    let mut i: U32 = 0
    for step in ["Home", "Documents", "Projects", "Viso", "Gallery"] {
        if i <= at { out.push(step) }
        i += 1
    }
    out
}

// The section of the accordion that is open, by name.
fn faq_open(at: Option<U32>) -> String {
    if at == Some(0) {
        "Delivery"
    } else if at == Some(1) {
        "Refunds"
    } else if at == Some(2) {
        "Warranty"
    } else {
        "none"
    }
}

export component TabsPage {
    state tab: U32 = 0
    state shipping = true
    state returns = false
    state faq: Option<U32> = Some(0)
    state step: U32 = 0
    state folder: U32 = 4

    view {
        Page {
            page: tabs
            Sample {
                title: "Tabs"
                caption: "A Tabs row's children are its tabs; selected picks one, and a match below shows its page. The tabs are one Tab stop: the arrow keys move between them."
                Tabs {
                    semantics.label: "Account"
                    bind selected <=> tab
                    TabCaption { label: "Profile" }
                    TabCaption { label: "Security" }
                    TabCaption { label: "Billing" }
                }
                Column {
                    width: fill
                    padding: 14dp
                    corner_radius: 10dp
                    background: theme.colors.background
                    match tab {
                        0 => { Text("Your name, photo and the address people see.") }
                        1 => { Text("Your password, two-factor sign-in and sessions.") }
                        _ => { Text("Your plan, the card on file and past invoices.") }
                    }
                }
            }
            Sample {
                title: "Disclosure"
                caption: "A Disclosure's first child is its header, the rest its body: a click on the header, or Space and Enter, flips expanded; the folded body leaves layout, painting and the reading order."
                Disclosure {
                    width: fill
                    gap: 6dp
                    bind expanded <=> shipping
                    Text("Shipping") { font_weight: semibold }
                    Text("Orders ship within two working days, tracked to your door.") { width: fill; soft_wrap: true; color: theme.colors.muted }
                }
                Disclosure {
                    width: fill
                    gap: 6dp
                    bind expanded <=> returns
                    Text("Returns") { font_weight: semibold }
                    Text("Return anything within thirty days for a full refund.") { width: fill; soft_wrap: true; color: theme.colors.muted }
                }
            }
            Sample {
                title: "Accordion"
                caption: "An Accordion's Disclosure children are its sections, one open at a time: opening one shuts the one open, and a press on the open one's header shuts it. Its open is the section open, or none; the arrow keys, Home and End move between the headers."
                Accordion {
                    gap: 4dp
                    bind open <=> faq
                    Disclosure {
                        gap: 6dp
                        padding: 12dp
                        corner_radius: 10dp
                        background: theme.colors.background
                        Text("Delivery") { font_weight: semibold }
                        Text("Orders ship within two working days, tracked to your door.") { width: fill; soft_wrap: true; color: theme.colors.muted }
                    }
                    Disclosure {
                        gap: 6dp
                        padding: 12dp
                        corner_radius: 10dp
                        background: theme.colors.background
                        Text("Refunds") { font_weight: semibold }
                        Text("Return anything within thirty days for a full refund.") { width: fill; soft_wrap: true; color: theme.colors.muted }
                    }
                    Disclosure {
                        gap: 6dp
                        padding: 12dp
                        corner_radius: 10dp
                        background: theme.colors.background
                        Text("Warranty") { font_weight: semibold }
                        Text("Two years on every part, and on the work that fits it.") { width: fill; soft_wrap: true; color: theme.colors.muted }
                    }
                }
                Readout { label: "Open"; value: faq_open(faq) }
            }
            Sample {
                title: "Breadcrumb"
                caption: "A Breadcrumb shows the path of steps, the last the current place; a press on an earlier one reports it by its index. Past max_shown steps the middle folds behind an ellipsis that unfolds it."
                Breadcrumb {
                    steps: path_to(folder)
                    max_shown: 4
                    on selected_changed(e) { folder = e.value }
                }
                Button("Open the gallery's folder") { styles: [Outlined]; on click { folder = 4 } }
            }
            Sample {
                title: "Navigation stack"
                caption: "A NavigationStack shows its current child and slides between them: a smaller index goes back. Escape, Backspace or a mouse's back button go back too. This gallery's narrow list works the same way."
                NavigationStack {
                    width: fill
                    height: 200dp
                    corner_radius: 10dp
                    background: theme.colors.background
                    bind current <=> step
                    Column {
                        width: fill
                        height: fill
                        gap: 10dp
                        padding: 16dp
                        Text("Inbox") { font_size: 18sp; font_weight: bold }
                        Text("Three messages wait for you.") { color: theme.colors.muted }
                        Button("Open the first") { styles: [Filled]; on click { step = 1 } }
                    }
                    Column {
                        width: fill
                        height: fill
                        gap: 10dp
                        padding: 16dp
                        Text("Lunch on Friday?") { font_size: 18sp; font_weight: bold }
                        Text("From Ada: shall we try the new place by the river?") { width: fill; soft_wrap: true; color: theme.colors.muted }
                        Row {
                            gap: 8dp
                            Button("Back") { styles: [Outlined]; on click { step = 0 } }
                            Button("Reply") { styles: [Filled]; on click { step = 2 } }
                        }
                    }
                    Column {
                        width: fill
                        height: fill
                        gap: 10dp
                        padding: 16dp
                        Text("Reply") { font_size: 18sp; font_weight: bold }
                        Text("Sounds lovely — see you at one.") { color: theme.colors.muted }
                        Button("Back to the message") { styles: [Outlined]; on click { step = 1 } }
                    }
                }
                Readout { label: "current"; value: "{step}" }
            }
        }
    }
}

// A tab caption lit under the pointer and while its tab is selected.
style Selected for Row {
    when hover {
        background: theme.colors.background
    }
    when selected {
        background: #3b6cf01f
    }
}
