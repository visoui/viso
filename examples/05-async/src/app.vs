// Async: a `task` is async work a view owns; `start` runs it and says
// what each outcome writes. Under `keep_latest` a new start cancels the
// one still running, so only the latest answer lands. The task is
// cancelled when the view goes away.

import viso::time

fn quotes() -> List<String> {
    ["Simplicity is prerequisite for reliability.", "Premature optimization is the root of all evil.", "Make it work, make it right, make it fast."]
}

export component Quotes {
    state loading = false
    state quote = "Press Fetch."
    state fetched = 0
    state superseded = 0

    // A slow fetch: a moment's wait, then the next quote.
    task fetch(n: I64) -> String {
        await time::sleep(300ms)
        match quotes().get(n % 3) {
            Option::Some(q) => q
            Option::None => ""
        }
    }

    action load() {
        loading = true
        start fetch(fetched) as fetching {
            policy = [TaskPolicy::keep_latest]
            success (q) { quote = q; fetched += 1; loading = false }
            cancelled { superseded += 1 }
        }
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
                Button("Fetch") { on click { load() } }
                if loading {
                    Spinner { label: "Fetching" }
                }
            }
            Text(quote) { width: fill; soft_wrap: true; semantics.label: "Quote"; semantics.live: LiveRegion::polite }
            Text("{fetched} fetched, {superseded} superseded") { font_size: 12sp; color: theme.colors.muted }
        }
    }
}
