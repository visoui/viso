//! The app's screens, driven as an assistive technology would: the
//! sign-in, the people online, a call ringing in, the call itself, and the
//! phone's layout, where each screen fills the window in turn.
//!
//! The app's client is installed with a mock of the system's calls and
//! the test tone and pattern; the other side is a second client in the
//! test, both on a signaling server on loopback.

use std::net::{Ipv4Addr, TcpListener};
use std::time::{Duration, Instant};

use viso::__test_support::{DrivenApp, drive_accessible};
use viso::platform::{RawEvent, WindowId};
use viso_call::{Calls, Mock};
use viso_example_call::{CallApp, Capture, Client, Link, Options, Phase, Status};
use viso_example_call_server::{Config, Server};

/// Runs `app` on until `wanted` holds of it, for 20 seconds at most: the
/// client answers from its own thread, in real time.
fn until(app: &mut DrivenApp<CallApp>, what: &str, wanted: impl Fn(&DrivenApp<CallApp>) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        app.settle(2);
        if wanted(app) {
            return;
        }
        assert!(Instant::now() < deadline, "the app never showed {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Waits for `client`'s status to be as `wanted` says.
fn until_status(client: &Client, what: &str, wanted: impl Fn(&Status) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !wanted(&client.status()) {
        assert!(
            Instant::now() < deadline,
            "never {what}: {:#?}",
            client.status()
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Whether some text on screen starts with `start`.
fn says_starting(app: &DrivenApp<CallApp>, start: &str) -> bool {
    app.published().into_iter().flatten().any(|node| {
        [node.label.as_deref(), node.value.as_deref()]
            .into_iter()
            .flatten()
            .any(|text| text.starts_with(start))
    })
}

#[test]
fn the_screens_sign_in_list_ring_and_carry_a_call() {
    viso_rtc::testing::set_interfaces(Some(vec![Ipv4Addr::LOCALHOST.into()]));
    viso_rtc::testing::play_on_device(false);
    let server =
        Server::start(TcpListener::bind("127.0.0.1:0").unwrap(), Config::default()).unwrap();
    let url = format!("ws://{}", server.local_addr());

    // The app's own client, before the app starts and sets up its own.
    let mock = Mock::new();
    let me = viso_example_call::install(|| Options {
        calls: Calls::mock(&mock),
        capture: Capture::Synthetic,
    });
    let mut app = drive_accessible::<CallApp>(Duration::from_millis(16));

    // Signed out: the form, which wants a name.
    assert!(app.says("Sign in"));
    assert!(app.labelled("Your name").is_some());
    assert!(app.labelled("Server").is_some());
    assert!(!app.says("A name is needed"));
    assert!(app.click("Sign in"));
    assert!(app.says("A name is needed"));

    // Signed in, on a wide window: the people online beside the stage.
    let grace = Client::new(Options {
        calls: Calls::mock(&Mock::new()),
        capture: Capture::Synthetic,
    });
    grace.sign_in("grace", url.clone());
    until_status(&grace, "signed in", |s| s.link == Link::Online);
    me.sign_in("ada", url.clone());
    until(&mut app, "grace online", |app| {
        app.labelled("Call grace").is_some()
    });
    let video = cfg!(feature = "video");
    assert_eq!(
        app.labelled("Video call grace").is_some(),
        video,
        "a video call where the build has video"
    );
    assert!(says_starting(&app, "Online · ws://"));
    assert!(app.says("Call someone"), "the stage beside the people");

    // A video call rings in (a voice call, where the build has no video),
    // and is answered.
    grace.dial("ada", true);
    let ring = if video {
        "Incoming video call"
    } else {
        "Incoming call"
    };
    until(&mut app, "the call ringing", |app| app.says(ring));
    assert!(app.labelled("Decline").is_some());
    assert!(app.click("Answer"));
    until(&mut app, "the call", |app| {
        app.labelled("Hang up").is_some()
    });
    until_status(&grace, "connected", |s| s.phase == Phase::Live);
    until(&mut app, "the call's clock", |app| {
        says_starting(app, "Call time 0:")
    });
    assert_eq!(app.labelled("Turn camera off").is_some(), video);
    until(&mut app, "grace's pictures", |app| {
        app.labelled("grace's video").is_some() == video
    });

    // Muted, and back.
    assert!(app.click("Mute"));
    until(&mut app, "muted", |app| app.labelled("Unmute").is_some());
    assert!(app.click("Unmute"));
    until(&mut app, "unmuted", |app| app.labelled("Mute").is_some());

    // Hung up: the stage is empty again, and says how long it went.
    assert!(app.click("Hang up"));
    until(&mut app, "the call ended", |app| {
        app.labelled("Hang up").is_none()
    });
    assert!(says_starting(&app, "Call ended"));
    until_status(&grace, "hung up on", |s| s.phase == Phase::Idle);

    // A phone: the people fill the screen, and a call coming in takes it.
    let window = WindowId(1);
    app.step(
        [RawEvent::Resized {
            window,
            width: 390,
            height: 844,
        }],
        0,
    );
    until(&mut app, "the people alone", |app| {
        !app.says("Call someone")
    });
    assert!(app.labelled("Call grace").is_some());
    grace.dial("ada", false);
    until(&mut app, "the call ringing", |app| {
        app.says("Incoming call")
    });
    assert!(
        app.labelled("Call grace").is_none(),
        "the call fills the screen"
    );
    assert!(app.click("Decline"));
    until(&mut app, "the people again", |app| {
        app.labelled("Call grace").is_some()
    });
    until_status(&grace, "declined", |s| {
        s.phase == Phase::Idle && s.notice == "ada declined"
    });

    // Signed out: the form again.
    assert!(app.click("Sign out"));
    until(&mut app, "the sign-in", |app| {
        app.labelled("Your name").is_some()
    });
    assert_eq!(me.status().link, Link::SignedOut);
}
