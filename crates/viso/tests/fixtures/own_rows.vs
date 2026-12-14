style Hot for Row {
    when hover { opacity: 0.5f32 }
}

component Cell {
    input n: I64 = 0
    state on = false
    view {
        Row {
            width: 100dp
            height: 20dp
            styles: [Hot]
            semantics.label: "Row {n} {on}"
            on click { on = !on }
            if on {
                Text { width: 10dp; height: 10dp; semantics.label: "Open {n}" }
            }
        }
    }
}

export component OwnRows {
    state flip = false
    view {
        Column {
            width: 300dp
            height: 300dp
            Text { width: 20dp; height: 20dp; on click { flip = !flip } }
            Column {
                width: 300dp
                height: 280dp
                for i in 0..6 key if flip { 5 - i } else { i } {
                    Cell { n: if flip { 5 - i } else { i } }
                }
            }
        }
    }
}
