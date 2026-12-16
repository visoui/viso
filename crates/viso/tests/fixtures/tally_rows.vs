import viso::time;

component Tally {
    input id: I64 = 0;
    state taps = 0;
    task wait() -> I64 { await time::sleep(60s); 1 }
    effect begin { start wait() { success(v) { taps += v; } }; }
    view {
        Row {
            width: fill;
            height: 20dp;
            semantics.label: "Row {id} {taps}";
            on click { taps += 1; }
        }
    }
}

export component Rows {
    state all: List<I64> = [];
    view {
        Column {
            width: 300dp;
            height: 300dp;
            Row {
                width: 300dp;
                height: 20dp;
                Text { width: 20dp; height: 20dp; on click {
                    let mut out: List<I64> = [];
                    for v in all { out.insert(0, v); }
                    all = out;
                } }
                Text { width: 20dp; height: 20dp; on click {
                    let mut out: List<I64> = [];
                    for v in 0..100 { out.push(v); }
                    all = out;
                } }
                Text { width: 20dp; height: 20dp; on click {
                    let mut out: List<I64> = [];
                    for v in 0..10 { out.push(v); }
                    all = out;
                } }
            }
            VirtualList {
                width: 300dp;
                height: 280dp;
                estimated_extent: 20dp;
                for i in all key i { Tally { id: i } }
            }
        }
    }
}
