// State and effects: values a view owns, values computed from them, and
// effects that run after a change is committed.

import gallery::Route
import kit::{Page, Sample, Readout, Note, Filled, Outlined, Field}

@derive(Eq)
record Item {
    name: String
    price: I64
    count: I64
}

fn basket() -> List<Item> {
    [
        Item { name: "Coffee beans", price: 14, count: 1 },
        Item { name: "Oat milk", price: 3, count: 2 },
        Item { name: "Croissant", price: 2, count: 4 },
    ]
}

fn total(items: List<Item>) -> I64 {
    let mut sum = 0
    for item in items { sum += item.price * item.count }
    sum
}

export component StatePage {
    state count = 0
    state items: List<Item> = basket()
    state coupon = ""
    state log: List<String> = []
    state runs = 0

    computed doubled: I64 = count * 2
    computed parity: String = if count % 2 == 0 { "even" } else { "odd" }
    computed subtotal: I64 = total(items)
    computed discount: I64 = if coupon.trim().to_uppercase() == "VISO10" { subtotal / 10 } else { 0 }
    computed due: I64 = subtotal - discount

    // Writes a line to the log each time `count` settles on a new value.
    effect note_count when (count) run EffectRun::change {
        transaction {
            runs = untracked(runs) + 1
            let mut lines: List<String> = ["count became {count}"]
            for line in untracked(log) { if lines.len() < 5 { lines.push(line) } }
            log = lines
        }
    }

    // Changes one line's count by `by`, never below zero.
    action bump(name: String, by: I64) {
        let mut out: List<Item> = []
        for item in items {
            if item.name == name {
                let next = if item.count + by < 0 { 0 } else { item.count + by }
                out.push(Item { name: item.name, price: item.price, count: next })
            } else {
                out.push(item)
            }
        }
        items = out
    }

    view {
        Page {
            page: Route::state
            Sample {
                title: "State and computed"
                caption: "A state is a cell the view owns; a computed reads states and re-evaluates only when one it read changes. Each binding that reads them updates, nothing else does."
                Wrap {
                    gap: 10dp
                    row_gap: 10dp
                    align: Align::center
                    Button("−") { styles: [Outlined]; semantics.label: "Decrease"; on click { count -= 1 } }
                    Text("{count}") { font_size: 28sp; font_weight: FontWeight::bold; width: 70dp; align: TextAlign::center }
                    Button("+") { styles: [Filled]; semantics.label: "Increase"; on click { count += 1 } }
                    Readout { label: "doubled"; value: "{doubled}" }
                    Readout { label: "parity"; value: parity }
                }
            }
            Sample {
                title: "Effects"
                caption: "effect note_count when (count) runs after each committed change of count — never during one. It may only write state inside a transaction, which commits as one change; its cleanup, if it has one, runs before the next run and when the view goes away."
                Row {
                    gap: 10dp
                    Readout { label: "effect runs"; value: "{runs}" }
                }
                Column {
                    width: fill
                    gap: 4dp
                    padding: 12dp
                    corner_radius: 10dp
                    background: theme.colors.background
                    if log.is_empty() {
                        Text("Change the count above.") { font_size: 13sp; color: theme.colors.muted }
                    }
                    for line in log key line {
                        Text(line) { font_size: 13sp; font_family: FontFamily::monospace }
                    }
                }
            }
            Sample {
                title: "Records in a list"
                caption: "A basket of records: actions replace the list, computed values total it, and a coupon code knocks off ten percent. Try VISO10."
                Column {
                    width: fill
                    gap: 6dp
                    for item in items key item.name {
                        Row {
                            width: fill
                            gap: 10dp
                            align: Align::center
                            padding: EdgeInsets { start: 12dp, end: 8dp, top: 6dp, bottom: 6dp }
                            corner_radius: 10dp
                            background: theme.colors.background
                            Text(item.name) { width: fill }
                            Text("${item.price}") { width: 50dp; color: theme.colors.muted }
                            Button("−") { styles: [Outlined]; semantics.label: "One fewer " + item.name; on click { bump(item.name, -1) } }
                            Text("{item.count}") { width: 30dp; align: TextAlign::center }
                            Button("+") { styles: [Outlined]; semantics.label: "One more " + item.name; on click { bump(item.name, 1) } }
                        }
                    }
                }
                Wrap {
                    gap: 10dp
                    row_gap: 10dp
                    align: Align::center
                    TextInput { width: 160dp; styles: [Field]; placeholder: "Coupon"; semantics.label: "Coupon"; bind value <=> coupon }
                    Readout { label: "subtotal"; value: "${subtotal}" }
                    Readout { label: "discount"; value: "${discount}" }
                    Readout { label: "due"; value: "${due}" }
                    Button("Reset") { styles: [Outlined]; on click { items = basket(); coupon = "" } }
                }
            }
        }
    }
}
