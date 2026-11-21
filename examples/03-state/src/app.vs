// State: `state` is a cell the view owns; `computed` reads states and is
// worked out again only when one it read changes; an `action` writes
// states; an `effect` runs after a change it depends on is committed.

@derive(Eq)
record Item {
    name: String
    price: I64
    count: I64
}

fn basket() -> List<Item> {
    [
        Item { name: "Coffee", price: 4, count: 1 },
        Item { name: "Bagel", price: 3, count: 2 },
    ]
}

fn total(items: List<Item>) -> I64 {
    let mut sum = 0
    for item in items { sum += item.price * item.count }
    sum
}

export component Counter {
    state count = 0
    state changes = 0
    state items: List<Item> = basket()

    computed parity: String = if count % 2 == 0 { "even" } else { "odd" }
    computed due: I64 = total(items)

    // Counts the changes of `count`, after each is committed.
    effect counted when (count) run EffectRun::change {
        transaction { changes = untracked(changes) + 1 }
    }

    // Adds `by` to the line `name`, never below none.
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
        Column {
            width: fill
            height: fill
            padding: 24dp
            gap: 16dp
            Row {
                gap: 12dp
                align: Align::center
                Button("−") { semantics.label: "Decrease"; on click { count -= 1 } }
                Text("{count}") { font_size: 28sp; width: 60dp; align: TextAlign::center }
                Button("+") { semantics.label: "Increase"; on click { count += 1 } }
            }
            Text("The count is {parity}.")
            Text("It changed {changes} times.")
            for item in items key item.name {
                Row {
                    width: fill
                    gap: 10dp
                    align: Align::center
                    Text(item.name) { width: fill }
                    Button("−") { semantics.label: "One fewer " + item.name; on click { bump(item.name, -1) } }
                    Text("{item.count}") { width: 30dp; align: TextAlign::center }
                    Button("+") { semantics.label: "One more " + item.name; on click { bump(item.name, 1) } }
                }
            }
            Text("Due: ${due}")
        }
    }
}
