// Tasks and timers: async work a view starts and owns, with policies for
// what a new start does to one still running, and waits on the frame clock.

import gallery::Route
import viso::time
import kit::{Page, Sample, Readout, Note, Filled, Outlined, Tonal, Field}

fn fruits() -> List<String> {
    ["apple", "apricot", "banana", "blackberry", "blueberry", "cherry", "grape", "lemon", "lime", "mango", "melon", "orange", "peach", "pear", "plum", "raspberry", "strawberry"]
}

fn tenths(n: I64) -> String {
    "{n / 10}.{n % 10}s"
}

export component TasksPage {
    state running = false
    state ticks = 0
    state laps: List<String> = []
    state query = ""
    state found: List<String> = []
    state searches = 0
    state superseded = 0
    state queued = 0
    state done = 0
    state ignored = 0
    state busy = false

    task tick() -> I64 {
        await time::sleep(100ms)
        1
    }

    // Counts tenths of a second while running.
    action step() {
        start tick() as ticker {
            policy = [TaskPolicy::keep_latest]
            success (_n) {
                if running {
                    ticks += 1
                    step()
                }
            }
        }
    }

    // A slow search: a moment's wait, then the matches.
    task search(q: String) -> List<String> {
        await time::sleep(400ms)
        let mut out: List<String> = []
        for f in fruits() { if f.contains(q) { out.push(f) } }
        out
    }

    action look(q: String) {
        searches += 1
        start search(q.trim().to_lowercase()) as searching {
            policy = [TaskPolicy::keep_latest]
            success (list) { found = list }
            cancelled { superseded += 1 }
        }
    }

    task job() -> I64 {
        await time::sleep(500ms)
        1
    }

    action enqueue() {
        queued += 1
        start job() as jobs {
            policy = [TaskPolicy::queue]
            success (_n) { queued -= 1; done += 1 }
        }
    }

    action once() {
        if busy { ignored += 1 }
        busy = true
        start job() as single {
            policy = [TaskPolicy::drop_new]
            success (_n) { busy = false }
        }
    }

    view {
        Page {
            page: Route::tasks
            Sample {
                title: "A stopwatch"
                caption: "A task waits on time::sleep, which the frame clock times; its success handler runs on the UI as a new transaction and starts the next tick. Leaving the page cancels the task with the view that owns it."
                Wrap {
                    gap: 12dp
                    row_gap: 12dp
                    align: Align::center
                    Text(tenths(ticks)) { font_size: 32sp; font_weight: FontWeight::bold; font_family: FontFamily::monospace; width: 140dp }
                    Button(if running { "Stop" } else { "Start" }) {
                        styles: [Filled]
                        on click { running = !running; if running { step() } }
                    }
                    Button("Lap") { styles: [Tonal]; enabled: running; on click { laps.insert(0, tenths(ticks)) } }
                    Button("Reset") { styles: [Outlined]; on click { running = false; ticks = 0; laps = [] } }
                }
                Wrap {
                    width: fill
                    gap: 6dp
                    row_gap: 6dp
                    for lap in laps key lap {
                        Readout { label: "lap"; value: lap }
                    }
                }
            }
            Sample {
                title: "keep_latest: search as you type"
                caption: "Each keystroke starts the search again under TaskPolicy::keep_latest: the one still waiting is cancelled, so only the last query's answer lands."
                Wrap {
                    gap: 10dp
                    row_gap: 10dp
                    align: Align::center
                    TextInput {
                        width: 220dp
                        styles: [Field]
                        placeholder: "Type a fruit, like be"
                        semantics.label: "Fruit"
                        bind value <=> query
                        on changed(e) { look(e.value) }
                    }
                    Readout { label: "started"; value: "{searches}" }
                    Readout { label: "cancelled"; value: "{superseded}" }
                }
                Text(if found.is_empty() { "No matches yet." } else { "{found.len()} found" }) { font_size: 13sp; color: theme.colors.muted }
                Wrap {
                    width: fill
                    gap: 6dp
                    row_gap: 6dp
                    for f in found key f {
                        Chip { label: f }
                    }
                }
            }
            Sample {
                title: "queue and drop_new"
                caption: "TaskPolicy::queue runs each start in turn, half a second apiece; TaskPolicy::drop_new ignores a start while one runs. parallel(n) would run up to n at once."
                Wrap {
                    gap: 10dp
                    row_gap: 10dp
                    align: Align::center
                    Button("Queue a job") { styles: [Filled]; on click { enqueue() } }
                    Readout { label: "waiting"; value: "{queued}" }
                    Readout { label: "done"; value: "{done}" }
                }
                Wrap {
                    gap: 10dp
                    row_gap: 10dp
                    align: Align::center
                    Button("Run once") { styles: [Tonal]; on click { once() } }
                    Readout { label: "running"; value: "{busy}" }
                    Readout { label: "ignored"; value: "{ignored}" }
                }
            }
        }
    }
}
