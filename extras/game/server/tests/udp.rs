//! Sessions over real UDP sockets on the loopback: a dedicated server with
//! two clients, refusals, an ask from a forged address seating nothing, a
//! seat heeding only its client's nonce, and a rollback session through a
//! relay. Native only: the web has no UDP socket.
#![cfg(not(target_arch = "wasm32"))]

use std::rc::Rc;
use std::time::{Duration, Instant};

use viso_behavior::input::Key;
use viso_behavior::{Budget, Module, NetModel, Vm};
use viso_dsl::frontend::{Origin, compile_file_for};
use viso_dsl::hir::{Determinism, TargetProfile};
use viso_game::{
    ClientConfig, ClientSession, RollbackSession, Scheduler, ServerConfig, ServerSession,
    SessionConfig,
};
use viso_game_server::{GameClient, GameServer, JoinError, Relay, RelayLink};

const WALK: &str = r#"
import viso::game::{Startup, GameStart, FixedUpdate, FixedFrame};
import viso::game::{EntityId, Bundle};
import viso::input::InputAxis;
import viso::math::Vec3F32;

export system Walk implements Startup + FixedUpdate {
    state heroes: List<EntityId> = [];

    action startup(cx: GameStart) {
        cx.spawn(Bundle::block(Vec3F32::new(60.0f32, 1.0f32, 60.0f32)).at(Vec3F32::new(0.0f32, -0.5f32, 0.0f32)));
        let a = cx.spawn(Bundle::player().at(Vec3F32::new(-3.0f32, 0.9f32, 0.0f32)));
        let b = cx.spawn(Bundle::player().at(Vec3F32::new(3.0f32, 0.9f32, 0.0f32)));
        heroes = [a, b];
    }

    action fixed_update(frame: FixedFrame) {
        for p in 0..frame.players() {
            let input = frame.input_of(p);
            frame.physics.walk(heroes[p], input.axis(InputAxis::move_x) * 4.0, input.axis(InputAxis::move_z) * 4.0);
        }
    }
}
"#;

fn module(net: NetModel) -> Rc<Module> {
    let origin = Origin {
        package: "app".to_owned(),
        module: vec!["main".to_owned()],
        language: None,
        ..Default::default()
    };
    let profile = TargetProfile {
        determinism: Determinism::CrossPlatform,
        net,
        ..TargetProfile::default()
    };
    let compiled = compile_file_for(WALK, &origin, viso_game::natives(), profile);
    let errors: Vec<_> = compiled.errors().collect();
    assert!(errors.is_empty(), "{errors:#?}");
    Rc::new(compiled.behavior.bytecode().expect("verified bytecode"))
}

fn game(module: &Rc<Module>) -> Scheduler {
    let mut vm = Vm::new(module.clone(), Budget::default());
    vm.link(&viso_game::natives(), &[]).expect("link");
    Scheduler::with_seed(vm, 3).expect("a started game")
}

/// The positions of every body, in a stable order.
fn bodies(game: &Scheduler) -> Vec<[f32; 3]> {
    let world = game.world();
    let mut out: Vec<[f32; 3]> = world
        .entities()
        .into_iter()
        .filter_map(|id| world.position(id))
        .map(|p| [p.x, p.y, p.z])
        .collect();
    out.sort_by(|a, b| a.partial_cmp(b).unwrap());
    out
}

fn hold(game: &mut Scheduler, keys: &[Key]) {
    for key in [Key::A, Key::D, Key::W, Key::S] {
        game.key(key, keys.contains(&key));
    }
}

/// Runs `f` until `done`, giving each pass the server's turn: a join waits
/// on the server answering, which this thread also runs.
fn with_server<T>(server: &mut GameServer, f: impl FnOnce() -> T + Send) -> T
where
    T: Send,
{
    std::thread::scope(|s| {
        let joined = s.spawn(f);
        while !joined.is_finished() {
            server.receive(Instant::now()).unwrap();
            std::thread::sleep(Duration::from_millis(1));
        }
        joined.join().unwrap()
    })
}

#[test]
fn two_clients_play_on_a_dedicated_server_and_see_its_world() {
    let module = module(NetModel::Server);
    let session = ServerSession::new(game(&module), ServerConfig::new(2)).expect("a server");
    let mut server = GameServer::bind("127.0.0.1:0", session).expect("a socket");
    let probe = game(&module);
    let (build, content) = (probe.build(), probe.content());
    let addr = server.local_addr().unwrap();
    let join = |_: ()| GameClient::join(addr, build, content, Duration::from_secs(2));
    let a = with_server(&mut server, || join(())).expect("seated");
    let b = with_server(&mut server, || join(())).expect("seated");
    assert_eq!((a.seat(), b.seat(), a.players()), (0, 1, 2));
    // A third finds the seats taken; another build is refused.
    assert!(matches!(
        with_server(&mut server, || join(())),
        Err(JoinError::Full)
    ));
    assert!(matches!(
        with_server(&mut server, || GameClient::join(
            addr,
            build ^ 1,
            content,
            Duration::from_secs(2)
        )),
        Err(JoinError::OtherBuild)
    ));
    let mut links = [a, b];
    let mut clients: Vec<ClientSession> = links
        .iter()
        .map(|l| {
            ClientSession::new(game(&module), ClientConfig::new(l.players(), l.seat()))
                .expect("a client")
        })
        .collect();
    let mut states = 0;
    for step in 0..240u32 {
        hold(
            clients[0].game_mut(),
            if (10..100).contains(&step) {
                &[Key::D]
            } else {
                &[]
            },
        );
        hold(
            clients[1].game_mut(),
            if (30..150).contains(&step) {
                &[Key::W]
            } else {
                &[]
            },
        );
        for (link, client) in links.iter_mut().zip(&mut clients) {
            client.advance(1);
            link.send(client).unwrap();
        }
        server.step(Instant::now()).unwrap();
        for (link, client) in links.iter_mut().zip(&mut clients) {
            states += link.receive(client).unwrap();
        }
    }
    assert!(states > 200, "{states} states");
    assert_eq!(server.seated().count(), 2);
    let truth = bodies(server.session().game());
    for c in &clients {
        for (p, q) in bodies(c.game()).iter().zip(&truth) {
            let d = (0..3).map(|i| (p[i] - q[i]).abs()).fold(0.0, f32::max);
            assert!(d < 1e-3, "{p:?} {q:?}");
        }
    }
    assert!(
        truth.iter().any(|p| p[2] > 3.0),
        "client 1 walked: {truth:?}"
    );
    assert_eq!(server.stats().dropped, 0);
    // A client that leaves frees its seat.
    let [a, b] = links;
    a.leave();
    std::thread::sleep(Duration::from_millis(20));
    server.receive(Instant::now()).unwrap();
    assert_eq!(server.seated().collect::<Vec<_>>(), [1]);
    drop(b);
}

#[test]
fn rollback_peers_play_through_a_relay() {
    let mut relay = Relay::bind("127.0.0.1:0").expect("a socket");
    let addr = relay.local_addr().unwrap();
    let open = || RelayLink::open(addr, 0xfeed, Duration::from_secs(2));
    let pump = |relay: &mut Relay| relay.pump(Instant::now()).unwrap();
    let a = std::thread::scope(|s| {
        let h = s.spawn(open);
        while !h.is_finished() {
            pump(&mut relay);
        }
        h.join().unwrap()
    })
    .expect("a member");
    let b = std::thread::scope(|s| {
        let h = s.spawn(open);
        while !h.is_finished() {
            pump(&mut relay);
        }
        h.join().unwrap()
    })
    .expect("a member");
    assert_eq!((a.me(), b.me()), (0, 1));
    let module = module(NetModel::Rollback);
    let config = |local| SessionConfig {
        hash_interval: 4,
        ..SessionConfig::new(2, local)
    };
    let mut peers = [
        RollbackSession::new(game(&module), config(0)).expect("a session"),
        RollbackSession::new(game(&module), config(1)).expect("a session"),
    ];
    let mut links = [a, b];
    // A big packet crosses in fragments.
    let big: Vec<u8> = (0..4000u32).map(|i| (i % 251) as u8).collect();
    links[0].send_to(1, &big).unwrap();
    // Loopback datagrams land a moment after the send.
    let settle = || std::thread::sleep(Duration::from_millis(2));
    settle();
    pump(&mut relay);
    settle();
    assert_eq!(links[1].receive().unwrap(), [(0, big)]);
    for step in 0..200u32 {
        hold(
            peers[0].game_mut(),
            if (20..90).contains(&step) {
                &[Key::D]
            } else {
                &[]
            },
        );
        hold(
            peers[1].game_mut(),
            if (50..120).contains(&step) {
                &[Key::A]
            } else {
                &[]
            },
        );
        for (p, (peer, link)) in peers.iter_mut().zip(&mut links).enumerate() {
            peer.advance(1);
            let other = 1 - p as u32;
            link.send_to(other as u8, &peer.packet_for(other)).unwrap();
        }
        settle();
        pump(&mut relay);
        settle();
        for (peer, link) in peers.iter_mut().zip(&mut links) {
            for (_, packet) in link.receive().unwrap() {
                peer.receive(&packet).expect("a peer packet");
            }
        }
    }
    let tick = peers[0].confirmed_tick().min(peers[1].confirmed_tick());
    assert!(tick > 150, "confirmed to {tick}");
    assert!(peers.iter().all(|p| p.desyncs().is_empty()));
    assert_eq!(bodies(peers[0].game()), bodies(peers[1].game()));
    assert!(relay.stats().forwarded > 400);
    assert_eq!(relay.rooms(), 1);
}

#[test]
fn a_join_seats_only_an_address_that_answers_its_cookie() {
    let module = module(NetModel::Server);
    let session = ServerSession::new(game(&module), ServerConfig::new(2)).expect("a server");
    let mut server = GameServer::bind("127.0.0.1:0", session).expect("a socket");
    let probe = game(&module);
    let (build, content) = (probe.build(), probe.content());
    let addr = server.local_addr().unwrap();
    // A bare ask, as one from a forged address would come: answered with a
    // cookie no larger than the ask, and no seat.
    let raw = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
    let mut ask = b"VGS1".to_vec();
    ask.push(1);
    for v in [7u64, build, content] {
        ask.extend_from_slice(&v.to_le_bytes());
    }
    raw.send_to(&ask, addr).unwrap();
    std::thread::sleep(Duration::from_millis(20));
    server.receive(Instant::now()).unwrap();
    raw.set_read_timeout(Some(Duration::from_secs(1))).unwrap();
    let mut buf = [0u8; 64];
    let (n, _) = raw.recv_from(&mut buf).unwrap();
    assert_eq!(buf[4], 6, "a challenge");
    assert!(n <= ask.len(), "{n} bytes back for {}", ask.len());
    assert_eq!(server.seated().count(), 0);
    // A wrong cookie seats nothing either.
    let mut forged = ask.clone();
    forged.extend_from_slice(&0xdead_beef_u64.to_le_bytes());
    raw.send_to(&forged, addr).unwrap();
    std::thread::sleep(Duration::from_millis(20));
    server.receive(Instant::now()).unwrap();
    assert_eq!(server.seated().count(), 0);
    // The cookie it was given does.
    let mut answered = ask.clone();
    answered.extend_from_slice(&buf[13..21]);
    raw.send_to(&answered, addr).unwrap();
    std::thread::sleep(Duration::from_millis(20));
    server.receive(Instant::now()).unwrap();
    assert_eq!(server.seated().count(), 1);
    // A client gone without a word: its states go nowhere, the server
    // serves on.
    drop(raw);
    for _ in 0..10 {
        server.step(Instant::now()).unwrap();
    }
}

#[test]
fn a_seat_heeds_only_datagrams_naming_the_nonce_it_joined_with() {
    let module = module(NetModel::Server);
    let session = ServerSession::new(game(&module), ServerConfig::new(2)).expect("a server");
    let mut server = GameServer::bind("127.0.0.1:0", session).expect("a socket");
    let probe = game(&module);
    let (build, content) = (probe.build(), probe.content());
    let addr = server.local_addr().unwrap();
    let settle = |server: &mut GameServer| {
        std::thread::sleep(Duration::from_millis(20));
        server.receive(Instant::now()).unwrap();
    };
    // Seated with nonce 7, answering the cookie it was given.
    let raw = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
    raw.set_read_timeout(Some(Duration::from_secs(1))).unwrap();
    let mut ask = b"VGS1".to_vec();
    ask.push(1);
    for v in [7u64, build, content] {
        ask.extend_from_slice(&v.to_le_bytes());
    }
    raw.send_to(&ask, addr).unwrap();
    settle(&mut server);
    let mut buf = [0u8; 64];
    raw.recv_from(&mut buf).unwrap();
    assert_eq!(buf[4], 6, "a challenge");
    ask.extend_from_slice(&buf[13..21]);
    raw.send_to(&ask, addr).unwrap();
    settle(&mut server);
    assert_eq!(server.seated().count(), 1);
    // From its address but without its nonce, as a forged datagram comes:
    // a leave frees nothing and a packet is dropped.
    let mut packet = b"VGS1".to_vec();
    packet.push(4);
    packet.extend_from_slice(&8u64.to_le_bytes());
    packet.extend_from_slice(&[0, 0, 0, 0, 0, 0, 1, 0, 42]);
    let forged: [&[u8]; 3] = [b"VGS1\x05", b"VGS1\x05\x08\0\0\0\0\0\0\0", &packet];
    for d in forged {
        raw.send_to(d, addr).unwrap();
    }
    settle(&mut server);
    assert_eq!(server.seated().count(), 1);
    assert_eq!(server.stats().dropped, 1, "the forged packet");
    // Its own nonce frees the seat.
    let mut leave = b"VGS1".to_vec();
    leave.push(5);
    leave.extend_from_slice(&7u64.to_le_bytes());
    raw.send_to(&leave, addr).unwrap();
    settle(&mut server);
    assert_eq!(server.seated().count(), 0);
}
