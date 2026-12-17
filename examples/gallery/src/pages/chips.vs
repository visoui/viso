// Chips: filters that select, entries that remove, a tag field, and
// actions.

import gallery::Route
import kit::{Page, Sample, Readout, Note, Field, Filled, Outlined}

fn cuisines() -> List<String> {
    ["Italian", "Japanese", "Mexican", "Indian", "Thai", "Greek", "Vegan"]
}

export component ChipsPage {
    state picked: List<String> = ["Japanese", "Thai"]
    state people: List<String> = ["Ada Lovelace", "Alan Turing", "Grace Hopper"]
    state draft = ""
    state labels: List<String> = ["design", "rust"]
    state last = "none"

    computed picked_text: String = if picked.is_empty() { "none" } else { "{picked.len()} picked" }

    action toggle(name: String, on: Bool) {
        if on {
            if !picked.contains(name) { picked.push(name) }
        } else {
            picked.retain(|p| p != name)
        }
    }

    action add() {
        let name = draft.trim()
        if !name.is_empty() && !people.contains(name) { people.push(name) }
        draft = ""
    }

    view {
        Page {
            page: chips
            Sample {
                title: "Filter chips"
                caption: "A Chip given selected selects: it tints and grows a tick before its label, and reports changed with the flipped value. Its role is a check box."
                Wrap {
                    width: fill
                    gap: 8dp
                    row_gap: 8dp
                    for name in cuisines() key name {
                        Chip {
                            label: name
                            selected: picked.contains(name)
                            on changed(e) { toggle(name, e.value) }
                        }
                    }
                }
                Wrap {
                    gap: 8dp
                    row_gap: 8dp
                    Readout { label: "Filters"; value: picked_text }
                    Button("Clear") { styles: [Outlined]; enabled: !picked.is_empty(); on click { picked = [] } }
                }
            }
            Sample {
                title: "Input chips"
                caption: "removable: true draws a cross at the chip's end: a click on it, or Delete and Backspace while the chip has the focus, reports removed."
                Wrap {
                    width: fill
                    gap: 8dp
                    row_gap: 8dp
                    for name in people key name {
                        Chip {
                            label: name
                            removable: true
                            on removed { people.retain(|p| p != name) }
                        }
                    }
                }
                Row {
                    width: fill
                    gap: 8dp
                    TextInput {
                        width: fill
                        placeholder: "Add a person"
                        styles: [Field]
                        bind value <=> draft
                        on submitted { add() }
                    }
                    Button("Add") { styles: [Filled]; enabled: !draft.trim().is_empty(); on click { add() } }
                }
            }
            Sample {
                title: "Tag field"
                caption: "A TagField holds its tags as chips before its field: typing the separator (a comma) or Enter turns what is typed into tags, Backspace in the empty field takes the last one back, and a chip's cross removes it. A repeated tag is dropped, and max caps how many it holds."
                TagField {
                    label: "Labels"
                    placeholder: "Add a label"
                    max: 6
                    bind tags <=> labels
                }
                Readout { label: "tags"; value: "{labels.len()} of 6" }
            }
            Sample {
                title: "Action chips"
                caption: "A chip without selected is a button: Space, Enter and its access key report click."
                Wrap {
                    width: fill
                    gap: 8dp
                    row_gap: 8dp
                    Chip { label: "Directions"; on click { last = "Directions" } }
                    Chip { label: "Call"; on click { last = "Call" } }
                    Chip { label: "Save"; on click { last = "Save" } }
                    Chip { label: "Share"; on click { last = "Share" } }
                }
                Readout { label: "Last action"; value: last }
                Note { text: "On Android, chips and buttons spread ink when pressed; elsewhere they do when given ripple: true." }
            }
        }
    }
}
