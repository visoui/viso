// Lists: `for ... key` builds a row per item, keyed so that adding or
// removing one adds or removes just its row, the others kept as they are.
// A VirtualList over ten thousand items mounts only the rows in view and
// a few either side, reusing them as it scrolls. Removing a name asks
// first, in a line: `viso::dialog::confirm` awaited by a task.

import viso::dialog::confirm

const COUNT: I64 = 10000

fn numbers(n: I64) -> List<I64> {
    let mut out: List<I64> = []
    let mut i = 0
    while i < n {
        out.push(i)
        i += 1
    }
    out
}

export component Lists {
    state names: List<String> = ["Ada", "Grace", "Alan"]
    state draft = ""
    state all: List<I64> = numbers(COUNT)
    state first: U64 = 0
    state last: U64 = 0

    action add() {
        let name = draft.trim()
        if name == "" { return }
        let mut out = names
        out.push(name)
        names = out
        draft = ""
    }

    // The platform's own confirmation, answered true or false.
    task ask(asked: ConfirmDialog) -> Bool { await confirm(asked) }

    action remove(name: String) {
        let mut out: List<String> = []
        for n in names { if n != name { out.push(n) } }
        names = out
    }

    view {
        Column {
            width: fill
            height: fill
            padding: 16dp
            gap: 10dp
            Row {
                width: fill
                gap: 8dp
                TextInput { width: fill; placeholder: "A name"; semantics.label: "New name"; bind value <=> draft; on submitted { add() } }
                Button("Add") { on click { add() } }
            }
            for name in names key name {
                Row {
                    width: fill
                    gap: 8dp
                    align: center
                    Text(name) { width: fill }
                    Button("Remove") {
                        semantics.label: "Remove " + name
                        on click {
                            let asked = ConfirmDialog { title: "Remove {name}?", action: "Remove", destructive: true }
                            start ask(asked) { success(yes) { if yes { remove(name) } } }
                        }
                    }
                }
            }
            Text("Rows {first} to {last} of {COUNT} are in view.") { font_size: 12sp; color: theme.colors.muted }
            VirtualList {
                width: fill
                height: fill
                estimated_extent: 40dp
                semantics.label: "Ten thousand rows"
                on visible_range_changed(e) { first = e.first; last = e.last }
                for i in all key i {
                    Row {
                        width: fill
                        height: 40dp
                        padding: { start: 12dp, end: 12dp, top: 0dp, bottom: 0dp }
                        align: center
                        Text("Row {i}")
                    }
                }
            }
        }
    }
}
