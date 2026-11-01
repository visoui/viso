export component Work {
    state count = 0
    state tinted = false
    state name = ""

    view {
        Column {
            width: 420dp
            gap: 8dp
            Text("Count: {count}") {
                width: 420dp
                height: 40dp
                color: if tinted { theme.colors.error } else { theme.colors.on_surface }
            }
            Row {
                gap: 8dp
                Button("Increment") {
                    width: 160dp
                    height: 40dp
                    on click { count += 1 }
                }
                Button("Tint") {
                    width: 160dp
                    height: 40dp
                    on click { tinted = !tinted }
                }
            }
            TextInput {
                width: 420dp
                semantics.label: "Name"
                bind value <=> name
            }
        }
    }
}
