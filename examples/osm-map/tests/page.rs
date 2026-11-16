//! The page mounted headless: the map with the panel, its buttons and the
//! credit over it.

use std::time::Duration;

use viso::__test_support::drive_scripted;
use viso::platform::{RawEvent, WindowId};
use viso_example_osm_map::Maps;

#[test]
fn the_page_mounts_over_the_map() {
    let frames: Vec<RawEvent> = (0..6)
        .flat_map(|_| {
            [
                RawEvent::Wakeup,
                RawEvent::RedrawRequested {
                    window: WindowId(1),
                },
            ]
        })
        .collect();
    let app = drive_scripted::<Maps>(frames, Duration::from_millis(16));
    let snapshot = app.inspect().to_json();
    std::fs::write("/tmp/osm-inspect.json", &snapshot).unwrap();
    for wanted in [
        "Search places and addresses",
        "Zoom in",
        "Face north",
        "© OpenStreetMap contributors",
    ] {
        assert!(snapshot.contains(wanted), "no `{wanted}` on the page");
    }
}
