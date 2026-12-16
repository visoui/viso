component Watch {
    input n: I64 = 0
    state runs = 0
    view {
        Column {
            width: 20dp
            height: 40dp
            if runs > 1 {
                Text { width: 20dp; height: 20dp }
            }
        }
    }
    effect seen when (n) {
        transaction { runs += 1 }
    }
}

export component App {
    state items = [11]
    view {
        Column {
            width: 200dp
            height: 100dp
            Text { width: 100dp; height: 50dp; on click { items = [12] } }
            Row {
                width: 200dp
                height: 40dp
                for item in items key item / 10 {
                    Watch { n: item }
                }
            }
        }
    }
}
