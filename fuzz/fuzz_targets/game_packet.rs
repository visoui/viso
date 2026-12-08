//! A packet from another peer of a rollback session: taking it never panics,
//! whether it decodes or not, and the session steps on after one it took.

#![no_main]

use std::rc::Rc;

use libfuzzer_sys::fuzz_target;
use viso_behavior::Module;

#[path = "../game_session.rs"]
mod game_session;

thread_local! {
    static MODULE: Rc<Module> = game_session::module();
}

fuzz_target!(|data: &[u8]| {
    MODULE.with(|module| {
        let mut peer = game_session::session(module, 0);
        if peer.receive(data).is_ok() {
            peer.advance(2);
            let _ = peer.receive(data);
        }
    });
});
