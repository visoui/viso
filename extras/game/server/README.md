# viso-game-server

UDP transports for Viso game sessions, a dedicated server and a relay.
`viso-game`'s sessions make and take packets without caring how they
travel; this crate carries them over UDP, cut into fragments a datagram
each, and survives the loss and reordering the sessions already expect.

```rust
use std::time::{Duration, Instant};
use viso_game::{ClientConfig, ClientSession, ServerConfig, ServerSession};
use viso_game_server::{GameClient, GameServer};

// The server: the game built headless, served at its tick rate.
let session = ServerSession::new(server_game, ServerConfig::new(2))?;
let mut server = GameServer::bind("0.0.0.0:27910", session)?;
server.serve(|_| false)?;

// A client: join, then run its session on the seat it was given.
let mut link = GameClient::join("example.com:27910", game.build(), game.content(), Duration::from_secs(5))?;
let mut client = ClientSession::new(game, ClientConfig::new(link.players(), link.seat()))?;
loop {
    // Each tick of the game's rate:
    client.advance(1);
    link.send(&client)?;
    link.receive(&mut client)?;
}
```

- `GameServer` seats each client that joins with the server's build and
  content hashes at a free player (or its own seat again), refuses others,
  and frees a seat on leave or after a timeout.
- `Relay` forwards between the members of a room named by a shared code,
  for peers that cannot reach each other; `RelayLink` is a member's end,
  for rollback peers and server sessions alike. `viso-game-relay
  [address]` runs one.
- `examples/dedicated.rs` is a dedicated server: it compiles a `.vs` game
  and serves it.

## License

Licensed under either of [Apache License, Version 2.0](https://github.com/visoui/viso/blob/HEAD/LICENSE-APACHE) or [MIT license](https://github.com/visoui/viso/blob/HEAD/LICENSE-MIT) at your option.
