// A page laid out the ways an app usually is: a grid of named areas holds
// a header, a sidebar, the content and a footer; a row spaces the header's
// parts, a column stacks the sidebar's links, a wrap flows the content's
// cards onto as many lines as they need, and a stack layers a badge over
// a card.

component Card {
    input title: String

    view {
        Stack {
            width: 140dp
            height: 90dp
            corner_radius: 10dp
            background: theme.colors.surface
            border: Border { width: 1dp, color: theme.colors.outline }
            content_align: Alignment2D::center
            semantics.role: Role::group
            semantics.label: title
            Text(title)
        }
    }
}

export component Layout {
    view {
        Grid {
            width: fill
            height: fill
            columns: [Track::fixed(160dp), Track::fr(1.0)]
            rows: [Track::fixed(56dp), Track::fr(1.0), Track::fixed(36dp)]
            areas: ["header header", "sidebar main", "footer footer"]
            Row {
                grid.area: "header"
                width: fill
                height: fill
                padding: EdgeInsets { start: 16dp, end: 16dp, top: 0dp, bottom: 0dp }
                gap: 12dp
                align: Align::center
                background: theme.colors.surface
                semantics.role: Role::group
                semantics.label: "Header"
                Text("Layout") { font_size: 20sp; font_weight: FontWeight::semibold; width: fill }
                Button("Settings") {}
            }
            Column {
                grid.area: "sidebar"
                width: fill
                height: fill
                padding: 12dp
                gap: 6dp
                semantics.role: Role::group
                semantics.label: "Sidebar"
                Text("Inbox")
                Text("Drafts")
                Text("Archive")
            }
            Column {
                grid.area: "main"
                width: fill
                height: fill
                padding: 16dp
                gap: 12dp
                Text("Cards wrap onto new lines as the window narrows.") { soft_wrap: true; width: fill }
                Wrap {
                    width: fill
                    gap: 12dp
                    row_gap: 12dp
                    Card { title: "One" }
                    Card { title: "Two" }
                    Card { title: "Three" }
                    Stack {
                        width: 140dp
                        height: 90dp
                        Card { title: "Four" }
                        Stack {
                            width: 22dp
                            height: 22dp
                            corner_radius: 11dp
                            background: theme.colors.primary
                            content_align: Alignment2D::center
                            stack.align: Option::Some(Alignment2D::top_end)
                            Text("3") { color: theme.colors.on_primary; font_size: 12sp }
                        }
                    }
                }
            }
            Row {
                grid.area: "footer"
                width: fill
                height: fill
                padding: EdgeInsets { start: 16dp, end: 16dp, top: 0dp, bottom: 0dp }
                align: Align::center
                justify: Justify::end
                semantics.role: Role::group
                semantics.label: "Footer"
                Text("Rows, columns, a grid, a wrap and a stack") { font_size: 12sp; color: theme.colors.muted }
            }
        }
    }
}
