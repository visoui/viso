style Hot for Text {
    when hover { background: #ff0000 }
}

component Cell {
    input n: I64 = 0
    state on = false
    view {
        Text("{n} {on}") { width: 100dp; height: 4dp; styles: [Hot]; on click { on = !on } }
    }
}

export component ManyRows {
    state taps = 0
    state count = 2000
    view {
        Column {
            width: 400dp
            height: 300dp
            Row {
                width: 400dp
                height: 20dp
                Text { width: 20dp; height: 20dp; on click { taps += 1 } }
                Text("{taps}") { width: 40dp; height: 20dp }
            }
            Column {
                width: 400dp
                height: 280dp
                for i in 0..count key i {
                    Cell { n: i }
                }
            }
        }
    }
}
