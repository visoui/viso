// Choices among options: a segmented control, a select, a multi-select,
// and combo boxes whose lists filter as one types.

import gallery::Route
import kit::{Page, Sample, Readout, Note}

fn fruits() -> List<String> {
    ["Apple", "Apricot", "Banana", "Blueberry", "Cherry", "Grape", "Kiwi", "Lemon", "Mango", "Orange", "Peach", "Pear", "Plum"]
}

fn countries() -> List<String> {
    ["Argentina", "Australia", "Brazil", "Canada", "Denmark", "Egypt", "France", "Germany", "India", "Japan", "Kenya", "Mexico", "Norway", "Portugal", "Spain"]
}

fn toppings() -> List<String> {
    ["Basil", "Mushroom", "Olive", "Onion", "Pepper", "Pineapple", "Tomato"]
}

fn views() -> List<String> {
    ["Day", "Week", "Month", "Year"]
}

export component ChoicesPage {
    state view_at: U32 = 1
    state alignment: U32 = 0
    state country: Option<U32> = None
    state topped: List<U32> = [0, 6]
    state fruit = ""
    state tag = ""

    computed view_name: String = match views().get(view_at as I64) {
        Some(name) => name
        None => ""
    }
    computed country_name: String = match country {
        Some(at) => countries().get(at as I64) ?? "none"
        None => "none"
    }

    view {
        Page {
            page: choices
            Sample {
                title: "Segmented control"
                caption: "Each child of a SegmentedControl is a segment; the thumb slides on a spring to the one selected. Like a radio group it is one Tab stop, the arrow keys moving the choice."
                SegmentedControl {
                    width: 360dp
                    max_width: 100%
                    semantics.label: "Calendar view"
                    bind selected <=> view_at
                    for name in views() key name {
                        Text(name)
                    }
                }
                SegmentedControl {
                    width: 220dp
                    max_width: 100%
                    tint: theme.colors.primary
                    semantics.label: "Alignment"
                    bind selected <=> alignment
                    Text("Start")
                    Text("Center")
                    Text("End")
                }
                Readout { label: "Showing"; value: view_name }
            }
            Sample {
                title: "Select"
                caption: "A Select is a field showing one of its options, the list opening from it to choose another: a press, drag and release chooses in one gesture, type-ahead jumps to an option, and on Apple systems the list opens over the field level with the choice. selected is the option's index, None until one is chosen."
                Select {
                    width: 280dp
                    label: "Country"
                    placeholder: "Choose a country"
                    options: countries()
                    bind selected <=> country
                }
                Readout { label: "Country"; value: country_name }
            }
            Sample {
                title: "Multi-select"
                caption: "A MultiSelect opens a list of check boxes below its field and keeps it open while checking; the field names what is checked, or counts it past summary_after. chosen is the checked options' indices, ascending."
                MultiSelect {
                    width: 280dp
                    label: "Toppings"
                    placeholder: "No toppings"
                    options: toppings()
                    bind chosen <=> topped
                }
                Readout { label: "Checked"; value: "{topped.len()} of {toppings().len()}" }
            }
            Sample {
                title: "Combo box"
                caption: "A ComboBox is a text field over a list that filters by what is typed. A closed set takes only its options and returns to the last on Escape; free_text takes anything on Enter."
                Row {
                    width: fill
                    gap: 16dp
                    ComboBox {
                        width: 260dp
                        label: "Fruit"
                        placeholder: "Pick a fruit"
                        options: fruits()
                        bind value <=> fruit
                    }
                    ComboBox {
                        width: 260dp
                        label: "Tag"
                        placeholder: "Pick or type a tag"
                        options: ["bug", "feature", "docs", "question"]
                        free_text: true
                        empty_text: "Press Enter to use it"
                        bind value <=> tag
                    }
                }
                Wrap {
                    gap: 8dp
                    row_gap: 8dp
                    Readout { label: "fruit"; value: if fruit == "" { "none" } else { fruit } }
                    Readout { label: "tag"; value: if tag == "" { "none" } else { tag } }
                }
            }
        }
    }
}
