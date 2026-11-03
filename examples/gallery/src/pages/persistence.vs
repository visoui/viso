// Persistence: states that outlive the app, written to the platform's
// storage as they change and read back at the next launch.

import gallery::Route
import kit::{Page, Sample, Readout, Note, Filled, Outlined, Field}

export component PersistencePage {
    @persist("gallery.visits")
    state visits = 0
    @persist("gallery.note")
    state note = ""
    @persist("gallery.compact")
    state compact = false
    @persist("gallery.volume")
    state volume: F32 = 0.6
    state counted = false

    view {
        Page {
            page: Route::persistence
            Sample {
                title: "Kept across launches"
                caption: "@persist(\"key\") on a state writes it under that key whenever it changes and reads it back when the view mounts, before its first frame. The package declares the storage.persist capability in Viso.toml. Change these, quit the app, open this page again."
                Wrap {
                    gap: 12dp
                    row_gap: 12dp
                    align: Align::center
                    Button("Count a visit") { styles: [Filled]; on click { visits += 1 } }
                    Readout { label: "gallery.visits"; value: "{visits}" }
                }
                TextInput {
                    width: fill
                    height: 90dp
                    multiline: true
                    styles: [Field]
                    placeholder: "A note to find next time"
                    semantics.label: "Note"
                    bind value <=> note
                }
                Wrap {
                    gap: 14dp
                    row_gap: 14dp
                    align: Align::center
                    Toggle("Compact rows") { bind checked <=> compact }
                    Text("Volume")
                    Slider { width: 200dp; semantics.label: "Volume"; bind value <=> volume }
                    Readout { label: "gallery.volume"; value: "{(volume * 100.0) as I64}%" }
                }
                Button("Forget all") { styles: [Outlined]; on click { visits = 0; note = ""; compact = false; volume = 0.6 } }
            }
            Note { text: "The states are stored in a persist directory under the app's data directory, or the page's localStorage on the web. Each committed change is stored; going to the background, closing the window or quitting makes the writes durable." }
        }
    }
}
