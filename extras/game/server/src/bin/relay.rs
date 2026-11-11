//! `viso-game-relay [address]`: a relay for Viso game sessions, on
//! `0.0.0.0:27900` unless given.

use viso_game_server::Relay;

fn main() {
    let addr = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "0.0.0.0:27900".to_owned());
    let mut relay = match Relay::bind(&addr) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("viso-game-relay: cannot bind {addr}: {e}");
            std::process::exit(1);
        }
    };
    eprintln!("viso-game-relay on {addr}");
    if let Err(e) = relay.serve(|_| false) {
        eprintln!("viso-game-relay: {e}");
        std::process::exit(1);
    }
}
