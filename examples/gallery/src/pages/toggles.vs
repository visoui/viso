// Toggles: check boxes, switches and radio groups, each bound both ways to
// a state, and the radio options a page draws itself.

import gallery::Route
import kit::{Page, Sample, Readout, Note}

// A plan to pick, drawn as a card that lights while selected.
component PlanOption {
    input name: String
    input price: String
    input detail: String

    view {
        Column {
            width: fill
            gap: 2dp
            padding: 12dp
            corner_radius: 10dp
            border: Border { width: 1dp, color: theme.colors.outline }
            background: theme.colors.background
            semantics.label: name
            styles: [Picked]
            Row {
                width: fill
                Text(name) { width: fill; font_weight: FontWeight::semibold }
                Text(price) { color: theme.colors.primary; font_weight: FontWeight::semibold }
            }
            Text(detail) { font_size: 12sp; color: theme.colors.muted }
        }
    }
}

export component TogglesPage {
    state email = true
    state sms = false
    state push = true
    state wifi = true
    state bluetooth = false
    state airplane = false
    state size: U32 = 1
    state plan: U32 = 0

    computed channels: I64 = (if email { 1 } else { 0 }) + (if sms { 1 } else { 0 }) + (if push { 1 } else { 0 })

    view {
        Page {
            page: Route::toggles
            Sample {
                title: "Check boxes"
                caption: "CheckBox(label) draws its box before the label and binds checked both ways; the box fills and the tick draws along its stroke as it changes."
                Column {
                    gap: 10dp
                    CheckBox("Email") { bind checked <=> email }
                    CheckBox("Text messages") { bind checked <=> sms }
                    CheckBox("Push notifications") { bind checked <=> push }
                    CheckBox("Fax (no longer offered)") { checked: false; enabled: false }
                }
                Readout { label: "Channels on"; value: "{channels} of 3" }
            }
            Sample {
                title: "Switches"
                caption: "Toggle(label) is a switch: its thumb slides along the track on a spring, and a flip halfway turns from where it is. A state can drive other toggles: airplane mode turns the radios off and disables them."
                Column {
                    gap: 12dp
                    Toggle("Airplane mode") {
                        bind checked <=> airplane
                        on changed(e) {
                            if e.value { wifi = false; bluetooth = false }
                        }
                    }
                    Toggle("Wi-Fi") { bind checked <=> wifi; enabled: !airplane }
                    Toggle("Bluetooth") { bind checked <=> bluetooth; enabled: !airplane }
                }
                Wrap {
                    gap: 8dp
                    row_gap: 8dp
                    Readout { label: "Wi-Fi"; value: if wifi { "on" } else { "off" } }
                    Readout { label: "Bluetooth"; value: if bluetooth { "on" } else { "off" } }
                }
            }
            Sample {
                title: "Radio group"
                caption: "A RadioGroup's children are its options: a text option gets a circle that fills as it is picked. The group is one Tab stop; the arrow keys move the choice."
                RadioGroup {
                    gap: 10dp
                    semantics.label: "Size"
                    bind selected <=> size
                    Text("Small")
                    Text("Medium")
                    Text("Large")
                }
                Readout { label: "selected"; value: "{size}" }
            }
            Sample {
                title: "Options drawn by the page"
                caption: "An option with children draws itself: these cards style when selected with a border in the primary color."
                RadioGroup {
                    width: fill
                    gap: 8dp
                    semantics.label: "Plan"
                    bind selected <=> plan
                    PlanOption { name: "Starter"; price: "Free"; detail: "One project, community support" }
                    PlanOption { name: "Team"; price: "$12"; detail: "Unlimited projects, five seats" }
                    PlanOption { name: "Studio"; price: "$40"; detail: "Everything, with priority support" }
                }
                Note { text: "Tab to the group, then Up and Down change the plan; Space and Enter pick the focused option." }
            }
        }
    }
}

// An option lit while its group has it selected.
style Picked for Column {
    when hover {
        background: theme.colors.surface
    }
    when selected {
        border: Border { width: 2dp, color: theme.colors.primary }
    }
}
