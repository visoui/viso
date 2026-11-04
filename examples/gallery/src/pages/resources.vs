// Resources: data a view loads by a key, with its loading, ready, error and
// reloading states, cached and retried.

import gallery::Route
import viso::time
import kit::{Page, Sample, Readout, Note, Filled, Outlined}

record Profile {
    name: String
    city: String
    posts: I64
}

fn person(id: I64) -> Profile {
    match id {
        1 => Profile { name: "Ada Lovelace", city: "London", posts: 42 }
        2 => Profile { name: "Grace Hopper", city: "New York", posts: 17 }
        _ => Profile { name: "Alan Turing", city: "Manchester", posts: 8 }
    }
}

export component ResourcesPage {
    state who: U32 = 0
    state attempt = 0
    state flaky = true
    state loads = 0

    // Loading a profile takes a moment; while flaky is on, every other try
    // fails.
    task fetch(id: I64, tries: I64, fail: Bool) -> Result<Profile, String> {
        await time::sleep(700ms)
        if fail && tries % 2 == 1 { return Err("The server did not answer.") }
        Ok(person(id))
    }

    resource profile: Resource<Profile, String> {
        load = fetch(who as I64 + 1, attempt, flaky)
        key = "{who}/{attempt}/{flaky}"
        policy = [ResourcePolicy::keep_latest, ResourcePolicy::cache_for(30s)]
    }

    view {
        Page {
            page: Route::resources
            Sample {
                title: "A profile by its key"
                caption: "A resource loads by its key and is a value of five states: idle, loading, ready, error, and reloading, which keeps the last value while the next loads. A match shows each. Pick a person; come back to one and the cached answer shows at once."
                Wrap {
                    gap: 12dp
                    row_gap: 12dp
                    align: Align::center
                    SegmentedControl {
                        width: 300dp
                        max_width: 100%
                        semantics.label: "Person"
                        bind selected <=> who
                        Text("Ada")
                        Text("Grace")
                        Text("Alan")
                    }
                    CheckBox("Flaky server") { bind checked <=> flaky }
                    Button("Retry") { styles: [Outlined]; on click { attempt += 1 } }
                }
                Column {
                    width: fill
                    min_height: 110dp
                    gap: 8dp
                    padding: 16dp
                    corner_radius: 12dp
                    background: theme.colors.background
                    match profile.state {
                        ResourceState::idle => { Text("Nothing asked for yet.") { color: theme.colors.muted } }
                        ResourceState::loading => {
                            Wrap {
                                gap: 10dp
                                row_gap: 10dp
                                align: Align::center
                                Spinner { label: "Loading" }
                                Text("Loading…") { color: theme.colors.muted }
                            }
                        }
                        ResourceState::ready(p) => {
                            Wrap {
                                gap: 14dp
                                row_gap: 14dp
                                align: Align::center
                                Avatar { name: p.name }
                                Column {
                                    gap: 2dp
                                    Text(p.name) { font_size: 17sp; font_weight: FontWeight::bold }
                                    Text("{p.city} · {p.posts} posts") { color: theme.colors.muted }
                                }
                            }
                        }
                        ResourceState::error(why) => {
                            Column {
                                gap: 8dp
                                Text(why) { color: theme.colors.error; font_weight: FontWeight::semibold }
                                Button("Try again") { styles: [Filled]; on click { attempt += 1 } }
                            }
                        }
                        ResourceState::reloading(p) => {
                            Wrap {
                                gap: 14dp
                                row_gap: 14dp
                                align: Align::center
                                opacity: 0.5
                                Avatar { name: p.name }
                                Text(p.name) { font_size: 17sp; font_weight: FontWeight::bold }
                                Spinner { label: "Refreshing" }
                            }
                        }
                    }
                }
                Readout { label: "attempt"; value: "{attempt}" }
            }
            Note { text: "keep_latest cancels a load whose key has moved on; cache_for keeps answers for thirty seconds; debounce(..) would wait for the key to settle, as a search box wants." }
        }
    }
}
