//! The page mounted headless: the player, the bars under it, the episodes
//! and the comments.

use std::time::Duration;

use viso::__test_support::drive_scripted;
use viso::platform::{RawEvent, WindowId};
use viso_example_video_player::Tv;

#[test]
fn the_page_mounts_whole() {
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
    let app = drive_scripted::<Tv>(frames, Duration::from_millis(16));
    let snapshot = app.inspect().to_json();
    for wanted in [
        "Big Buck Bunny",
        "Bullet comment",
        "Previous episode",
        "Give a coin",
        "Episode 6: Test card (offline)",
        "Comment",
        "Video link",
    ] {
        assert!(snapshot.contains(wanted), "no `{wanted}` on the page");
    }
}
