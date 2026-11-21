//! Server-authoritative netcode: a server running the game on its clients'
//! inputs, clients running ahead on their own and reconciling with each
//! state, over lossy, delayed, reordering links; states sent as deltas;
//! the world as it was at a past tick; and shots registered as their
//! shooters saw them under 100 and 200 ms of latency.

use std::rc::Rc;

use std::sync::Arc;
use viso_behavior::input::Key;
use viso_behavior::native::NativeValue;
use viso_behavior::{Budget, Module, NetModel, Value, Vm};
use viso_dsl::frontend::{Origin, compile_file_for};
use viso_dsl::hir::{Determinism, TargetProfile};

use viso_game::{
    ClientConfig, ClientSession, Collider, EntityId, Interest, Replicate, Scheduler, ServerConfig,
    ServerSession, SessionError, StaticBox, StaticCell,
};

const DUEL: &str = r#"
import viso::game::{Startup, GameStart, FixedUpdate, FixedFrame};
import viso::game::{EntityId, Bundle};
import viso::input::{InputAction, InputAxis};
import viso::math::Vec3F32;

export system Duel implements Startup + FixedUpdate {
    state heroes: List<EntityId> = [];
    state hits = 0;
    state shots = 0;

    action startup(cx: GameStart) {
        cx.spawn(Bundle::block(Vec3F32::new(60.0f32, 1.0f32, 60.0f32)).at(Vec3F32::new(0.0f32, -0.5f32, 0.0f32)));
        let a = cx.spawn(Bundle::player().at(Vec3F32::new(0.0f32, 0.9f32, -6.0f32)));
        let b = cx.spawn(Bundle::player().at(Vec3F32::new(-4.0f32, 0.9f32, 6.0f32)));
        heroes = [a, b];
    }

    action fixed_update(frame: FixedFrame) {
        for p in 0..frame.players() {
            let input = frame.input_of(p);
            frame.physics.walk(heroes[p], input.axis(InputAxis::move_x) * 4.0, input.axis(InputAxis::move_z) * 4.0);
        }
        // Player 0 shoots along +z from where it stands: a hit when the
        // other is within half a metre across the line.
        if frame.input_of(0).pressed(InputAction::jump) {
            shots += 1;
            let dx = frame.world.position(heroes[1]).x - frame.world.position(heroes[0]).x;
            if dx < 0.5f32 && dx > -0.5f32 {
                hits += 1;
            }
        }
    }
}
"#;

fn module(net: NetModel) -> Rc<Module> {
    module_of(DUEL, net)
}

fn module_of(source: &str, net: NetModel) -> Rc<Module> {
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
    let compiled = compile_file_for(source, &origin, viso_game::natives(), profile);
    let errors: Vec<_> = compiled.errors().collect();
    assert!(errors.is_empty(), "{errors:#?}");
    Rc::new(compiled.behavior.bytecode().expect("verified bytecode"))
}

fn game(module: &Rc<Module>) -> Scheduler {
    let mut vm = Vm::new(module.clone(), Budget::default());
    vm.link(&viso_game::natives(), &[]).expect("link");
    Scheduler::with_seed(vm, 9).expect("a started game")
}

fn state(game: &Scheduler, name: &str) -> Value {
    let module = game.vm().module();
    let component = module.component("Duel").expect("system");
    let slot = module.layout(component).state(name).expect("state");
    game.instance(0).states()[slot].clone()
}

fn int(game: &Scheduler, name: &str) -> i64 {
    state(game, name).as_int().expect("an integer")
}

fn heroes(game: &Scheduler) -> Vec<EntityId> {
    match state(game, "heroes") {
        Value::List(items) => items
            .iter()
            .map(|v| EntityId::from_value(v).expect("an entity"))
            .collect(),
        other => panic!("not a list: {other:?}"),
    }
}

fn x_of(game: &Scheduler, id: EntityId) -> f32 {
    game.world().position(id).expect("alive").x
}

struct Lcg(u64);

impl Lcg {
    fn next(&mut self, n: u64) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (self.0 >> 33) % n
    }
}

/// A link that loses a packet in `loss`, and delays each by `delay` ticks
/// and up to `jitter` more, reordering them.
struct Link {
    rng: Lcg,
    delay: u64,
    jitter: u64,
    loss: u64,
    queue: Vec<(u64, Vec<u8>)>,
}

impl Link {
    fn new(seed: u64, delay: u64, jitter: u64, loss: u64) -> Link {
        Link {
            rng: Lcg(seed),
            delay,
            jitter,
            loss,
            queue: Vec::new(),
        }
    }

    fn send(&mut self, now: u64, packet: Vec<u8>) {
        if self.loss == 0 || self.rng.next(self.loss) != 0 {
            let due = now + self.delay + self.rng.next(self.jitter + 1);
            self.queue.push((due, packet));
        }
    }

    fn due(&mut self, now: u64) -> Vec<Vec<u8>> {
        let (due, rest): (Vec<_>, Vec<_>) = self.queue.drain(..).partition(|p| p.0 <= now);
        self.queue = rest;
        due.into_iter().map(|p| p.1).collect()
    }
}

/// A server and two clients over links each way.
struct Net {
    server: ServerSession,
    clients: Vec<ClientSession>,
    up: Vec<Link>,
    down: Vec<Link>,
    now: u64,
}

impl Net {
    fn new(delay: u64, jitter: u64, loss: u64) -> Net {
        Net::of(&module(NetModel::Server), delay, jitter, loss)
    }

    fn of(module: &Rc<Module>, delay: u64, jitter: u64, loss: u64) -> Net {
        let server = ServerSession::new(game(module), ServerConfig::new(2)).expect("a server");
        let clients = (0..2)
            .map(|p| ClientSession::new(game(module), ClientConfig::new(2, p)).expect("a client"))
            .collect();
        Net {
            server,
            clients,
            up: (0..2)
                .map(|p| Link::new(7 + p, delay, jitter, loss))
                .collect(),
            down: (0..2)
                .map(|p| Link::new(31 + p, delay, jitter, loss))
                .collect(),
            now: 0,
        }
    }

    /// One wall tick: each side runs a tick and sends, then takes what
    /// arrived.
    fn step(&mut self) {
        self.server.advance(1);
        for p in 0..2 {
            self.clients[p].advance(1);
            let packet = self.clients[p].packet();
            self.up[p].send(self.now, packet);
            if self.server.tick().is_multiple_of(2) {
                let packet = self.server.packet_for(p as u32);
                self.down[p].send(self.now, packet);
            }
        }
        for p in 0..2 {
            for packet in self.up[p].due(self.now) {
                self.server
                    .receive(p as u32, &packet)
                    .expect("a client packet");
            }
            for packet in self.down[p].due(self.now) {
                self.clients[p].receive(&packet).expect("a server packet");
            }
        }
        self.now += 1;
    }
}

/// Holds `keys` down on `client`'s device, the rest up.
fn hold(client: &mut ClientSession, keys: &[Key]) {
    for key in [Key::A, Key::D, Key::W, Key::S] {
        client.game_mut().key(key, keys.contains(&key));
    }
}

#[test]
fn a_session_needs_a_server_build() {
    let rollback = module(NetModel::Rollback);
    assert!(matches!(
        ServerSession::new(game(&rollback), ServerConfig::new(2)),
        Err(SessionError::Net(NetModel::Rollback))
    ));
    assert!(matches!(
        ClientSession::new(game(&rollback), ClientConfig::new(2, 0)),
        Err(SessionError::Net(NetModel::Rollback))
    ));
    let server = module(NetModel::Server);
    assert!(ClientSession::new(game(&server), ClientConfig::new(2, 2)).is_err());
    // Up to 64 players, each a client.
    assert!(ServerSession::new(game(&server), ServerConfig::new(64)).is_ok());
    assert!(ServerSession::new(game(&server), ServerConfig::new(65)).is_err());
    assert!(ClientSession::new(game(&server), ClientConfig::new(64, 63)).is_ok());
}

#[test]
fn clients_predict_their_own_moves_and_settle_on_the_servers_world() {
    let mut net = Net::new(6, 2, 8);
    let mut seen: Vec<(u64, f32)> = Vec::new();
    let mut joined = 0;
    for step in 0..360u64 {
        let keys0: &[Key] = match step {
            20..120 => &[Key::D],
            150..220 => &[Key::A, Key::W],
            _ => &[],
        };
        let keys1: &[Key] = match step {
            40..200 => &[Key::D],
            _ => &[],
        };
        hold(&mut net.clients[0], keys0);
        hold(&mut net.clients[1], keys1);
        net.step();
        if step == 60 {
            joined = net.server.stats().late;
        }
        // Where client 0 shows its own hero at each of its ticks.
        let c = &net.clients[0];
        let hero = heroes(c.game())[0];
        seen.push((c.tick(), x_of(c.game(), hero)));
    }
    let server = net.server.game();
    let hero = heroes(server)[0];
    // Every side came to rest on the server's world.
    for c in &net.clients {
        for (a, b) in heroes(c.game()).into_iter().zip(heroes(server)) {
            let (p, q) = (
                c.game().world().position(a).unwrap(),
                server.world().position(b).unwrap(),
            );
            assert!((p - q).length() < 1e-3, "{p:?} {q:?}");
        }
        let stats = c.stats();
        assert!(stats.states > 20 && stats.replayed > 0, "{stats:?}");
        assert!(c.tick() > net.server.tick(), "a client runs ahead");
    }
    let stats = net.server.stats();
    // Inputs come late until the clients learn how far ahead to run, and
    // in time from then on.
    assert!(stats.late < 60 && stats.late - joined < 8, "{stats:?}");
    assert!(
        stats.delta_bytes * 4 < stats.state_bytes,
        "deltas: {} of {} bytes",
        stats.delta_bytes,
        stats.state_bytes
    );
    let final_x = x_of(server, hero);
    assert!(final_x.abs() > 1.0, "it moved: {final_x}");
    let last = seen.last().unwrap().1;
    assert!((last - final_x).abs() < 1e-3);
}

#[test]
fn the_world_as_it_was_reads_a_past_tick_and_leaves_the_present() {
    let mut net = Net::new(1, 0, 0);
    for _ in 0..80 {
        hold(&mut net.clients[1], &[Key::D]);
        net.step();
    }
    let target = heroes(net.server.game())[1];
    let now = net.server.tick();
    let x_now = x_of(net.server.game(), target);
    let x_then = net
        .server
        .rewound(now - 20, |g| x_of(g, target))
        .expect("kept");
    assert!(x_then < x_now - 1.0, "{x_then} {x_now}");
    assert_eq!(x_of(net.server.game(), target), x_now, "the present kept");
    assert!(net.server.rewound(now - 70, |_| ()).is_none());
}

/// Client 0 fires whenever its world shows the other player crossing its
/// line; the server registers the shots it hits.
fn shots_registered(delay: u64) -> (i64, i64, u32) {
    let mut net = Net::new(delay, 1, 0);
    let mut fired = 0u32;
    let mut cooldown = 0u32;
    for step in 0..1320u64 {
        // The target strafes back and forth across the shooter's line,
        // eight metres a way.
        let keys1: &[Key] = if (step / 120) % 2 == 0 {
            &[Key::D]
        } else {
            &[Key::A]
        };
        hold(&mut net.clients[1], keys1);
        let c = &net.clients[0];
        let ids = heroes(c.game());
        let dx = x_of(c.game(), ids[1]) - x_of(c.game(), ids[0]);
        let shoot = cooldown == 0 && dx.abs() < 0.2 && step > 30;
        let game = net.clients[0].game_mut();
        if shoot {
            game.key(Key::Space, true);
            game.key(Key::Space, false);
            fired += 1;
            cooldown = 20;
        }
        cooldown = cooldown.saturating_sub(1);
        net.step();
    }
    // Let the last shots reach the server.
    for _ in 0..2 * delay + 10 {
        net.step();
    }
    let server = net.server.game();
    (int(server, "shots"), int(server, "hits"), fired)
}

#[test]
fn shots_land_as_the_shooter_saw_them_at_100_and_200_ms() {
    // 6 and 12 ticks each way at 60 Hz.
    for delay in [6, 12] {
        let (shots, hits, fired) = shots_registered(delay);
        assert_eq!(
            shots,
            i64::from(fired),
            "every shot arrived ({delay} ticks)"
        );
        assert!(fired >= 8, "{fired} shots");
        assert!(
            hits * 10 >= shots * 9,
            "{hits} of {shots} shots hit at {delay} ticks of latency"
        );
    }
}

#[test]
fn a_client_joining_late_takes_up_the_servers_world_and_plays_in_it() {
    let mut net = Net::new(3, 1, 0);
    // Client 1 is not there for the first two seconds.
    let module = module(NetModel::Server);
    let mut late = None;
    for step in 0..360u64 {
        if step == 120 {
            late = Some(std::mem::replace(
                &mut net.clients[1],
                ClientSession::new(game(&module), ClientConfig::new(2, 1)).expect("a client"),
            ));
            net.server.rejoin(1);
            // A new connection: nothing of the old one's in flight.
            net.up[1].queue.clear();
            net.down[1].queue.clear();
        }
        hold(
            &mut net.clients[0],
            if step < 100 { &[Key::D] } else { &[] },
        );
        hold(
            &mut net.clients[1],
            if (150..250).contains(&step) {
                &[Key::W]
            } else {
                &[]
            },
        );
        net.step();
    }
    drop(late);
    let server = net.server.game();
    let c = &net.clients[1];
    assert!(c.tick() > net.server.tick(), "it runs ahead");
    for (a, b) in heroes(c.game()).into_iter().zip(heroes(server)) {
        let (p, q) = (
            c.game().world().position(a).unwrap(),
            server.world().position(b).unwrap(),
        );
        assert!((p - q).length() < 1e-3, "{p:?} {q:?}");
    }
    // It moved its hero once it was in.
    let hero = heroes(server)[1];
    assert!(server.world().position(hero).unwrap().z > 7.0);
}

/// A client packet carrying `count` empty inputs from tick `first`, built
/// for `server`'s game.
fn inputs_from(client: &ClientSession, first: u64, count: u64) -> Vec<u8> {
    use viso_ende::{Decode, Decoder, Encoder, ProtocolTag};
    let real = client.packet();
    let mut dec = Decoder::new(&real);
    ProtocolTag::decode(&mut dec).expect("a tag");
    dec.read_raw(4).expect("the magic");
    dec.read_u64().expect("the build");
    dec.read_u64().expect("the content");
    let prefix = dec.position();
    let mut enc = Encoder::new();
    enc.write_raw(&real[..prefix]);
    enc.write_varint(0);
    enc.write_varint(first);
    enc.write_varint(count);
    for _ in 0..count * 5 {
        enc.write_u64(0);
    }
    enc.into_bytes()
}

#[test]
fn inputs_from_past_the_horizon_are_refused_and_hold_no_seat() {
    let mut net = Net::new(0, 0, 0);
    for _ in 0..10 {
        net.step();
    }
    // A seat with no inputs kept, then inputs from the end of time, and so
    // far ahead the seat would wait for them forever.
    net.server.rejoin(1);
    for first in [u64::MAX, u64::MAX - 1, 1 << 40] {
        let packet = inputs_from(&net.clients[1], first, 2);
        assert!(net.server.receive(1, &packet).is_err(), "{first}");
    }
    let late = net.server.stats().late;
    for _ in 0..30 {
        net.step();
    }
    // The client's own inputs still run.
    assert!(
        net.server.stats().late - late < 4,
        "{:?}",
        net.server.stats()
    );
}

#[test]
fn looking_back_keeps_the_recording_and_the_history() {
    let module = module(NetModel::Server);
    let mut played = game(&module);
    played.record();
    played.keep_history(2);
    let mut server = ServerSession::new(played, ServerConfig::new(2)).expect("a server");
    server.advance(90);
    let kept = server.game().history();
    assert!(kept.is_some());
    let now = server.tick();
    server.rewound(now - 30, |_| ()).expect("kept");
    assert_eq!(server.game().history(), kept, "the history kept");
    assert!(server.game().recording());
}

/// The duel among a hundred crates, one every 32 m over 320 m.
const CROWD: &str = r#"        heroes = [a, b];
        for i in 0..10 {
            for j in 0..10 {
                let at = Vec3F32::new(i as F32 * 32.0f32 - 160.0f32, 0.5f32, j as F32 * 32.0f32 - 160.0f32);
                cx.spawn(Bundle::block(Vec3F32::new(1.0f32, 1.0f32, 1.0f32)).at(at));
            }
        }"#;

#[test]
fn a_client_with_an_interest_is_sent_only_the_regions_near_it() {
    let source = DUEL.replace("        heroes = [a, b];", CROWD);
    let module = (*module_of(&source, NetModel::Server)).clone();
    let module = Rc::new(module.with_cell_size(viso_behavior::CellSize::new(32.0)));
    let mut net = Net::of(&module, 2, 0, 0);
    let radius = 40.0;
    net.server
        .set_interest(0, Some(Interest::around([0.0, 0.0, 0.0], radius)));
    for _ in 0..60 {
        net.step();
    }
    let all = net.server.game().world().entities().len();
    let near = net.clients[0].game().world().entities();
    let whole = net.clients[1].game().world().entities().len();
    assert_eq!(whole, all);
    assert!(
        near.len() >= 3 && near.len() < all / 4,
        "{} of {all}",
        near.len()
    );
    // What it holds is near where it looks, its heroes among it.
    let world = net.clients[0].game().world();
    for id in &near {
        let at = world.position(*id).unwrap();
        // A crate's cell reaches within the radius and a margin.
        assert!(at.x.abs().max(at.z.abs()) < radius * 1.25 + 32.0, "{at:?}");
    }
    for hero in heroes(net.clients[0].game()) {
        assert!(world.is_alive(hero));
    }
}

/// The crowd's module, in 32 m cells.
fn crowd() -> Rc<Module> {
    let source = DUEL.replace("        heroes = [a, b];", CROWD);
    let module = (*module_of(&source, NetModel::Server)).clone();
    Rc::new(module.with_cell_size(viso_behavior::CellSize::new(32.0)))
}

#[test]
fn regions_coming_in_are_sent_nearest_first_within_the_budget() {
    let module = crowd();
    let mut net = Net::of(&module, 1, 0, 0);
    let wide = Interest::around([0.0, 0.0, 0.0], 100.0);
    net.server.set_interest(0, Some(wide.with_budget(1)));
    net.server.set_interest(1, Some(wide));
    // The first state: the nearest region alone, against all of them.
    for _ in 0..4 {
        net.step();
    }
    let few = net.clients[0].game().world().entities().len();
    let all = net.clients[1].game().world().entities().len();
    assert!(few < all, "{few} of {all}");
    assert!(net.server.stats().deferred > 0);
    // A region a state, then all of them.
    for _ in 0..120 {
        net.step();
    }
    let world = net.clients[0].game().world();
    assert_eq!(world.entities().len(), all);
    for hero in heroes(net.clients[0].game()) {
        assert!(world.is_alive(hero));
    }
}

#[test]
fn a_component_is_sent_to_the_clients_its_tier_names() {
    let module = crowd();
    let mut net = Net::of(&module, 1, 0, 0);
    let collider = net
        .server
        .game()
        .world()
        .store()
        .component::<Collider>()
        .expect("colliders");
    net.server
        .set_interest(0, Some(Interest::around([0.0, 0.0, 0.0], 100.0)));
    net.server.replicate(collider, Replicate::Within(20.0));
    for _ in 0..20 {
        net.step();
    }
    let world = net.clients[0].game().world();
    let store = world.store();
    let served = net.server.game().world().store();
    let (mut near, mut far) = (0, 0);
    for id in world.entities() {
        if !served.has::<Collider>(id) {
            continue;
        }
        let at = world.position(id).unwrap();
        // A row 20 m past where it looks is in a cell past the tier's reach.
        if at.x.abs().max(at.z.abs()) > 52.0 {
            assert!(!store.has::<Collider>(id), "{at:?}");
            far += 1;
        } else if at.x.abs().max(at.z.abs()) < 20.0 {
            assert!(store.has::<Collider>(id), "{at:?}");
            near += 1;
        }
    }
    assert!(near > 0 && far > 0, "{near} near, {far} far");
    drop((store, served));
    // The other client has no interest: it is sent the component.
    let whole = net.clients[1].game().world();
    assert!(
        whole
            .entities()
            .iter()
            .all(|&id| whole.store().has::<Collider>(id))
    );
    // The server's alone: no client is sent it.
    net.server.replicate(collider, Replicate::Never);
    for _ in 0..4 {
        net.step();
    }
    for client in &net.clients {
        let world = client.game().world();
        assert!(
            world
                .entities()
                .iter()
                .all(|&id| !world.store().has::<Collider>(id))
        );
    }
    assert!(
        net.server
            .game()
            .world()
            .store()
            .component::<Collider>()
            .is_some()
    );
}

/// A cell of one box at its middle, 32 m cells.
fn slab(x: i32, z: i32) -> Arc<StaticCell> {
    Arc::new(StaticCell {
        boxes: vec![StaticBox {
            one_way: false,
            decor: false,
            at: [x as f32 * 32.0 + 16.0, -0.5, z as f32 * 32.0 + 16.0],
            half: [1.0, 0.5, 1.0],
        }],
        batches: Vec::new(),
        scatter: Vec::new(),
        terrain: Vec::new(),
        tiles: Vec::new(),
    })
}

#[test]
fn a_client_is_sent_the_static_cells_and_removal_masks_near_it_alone() {
    let module = crowd();
    let mut net = Net::of(&module, 1, 0, 0);
    let cells: Vec<(i32, i32)> = (-4..4).flat_map(|x| (-4..4).map(move |z| (x, z))).collect();
    for &(x, z) in &cells {
        let data = slab(x, z);
        net.server
            .game()
            .world()
            .load_static(Some((x, z)), data.clone());
        // The clients have the level's cells too: a state names them.
        for client in &net.clients {
            client
                .game()
                .world()
                .load_static(Some((x, z)), data.clone());
        }
    }
    net.server
        .set_interest(0, Some(Interest::around([0.0, 0.0, 0.0], 40.0)));
    for _ in 0..10 {
        net.step();
    }
    let near = net.clients[0].game().world().static_cells();
    let whole = net.clients[1].game().world().static_cells();
    assert_eq!(whole.len(), cells.len());
    assert!(
        !near.is_empty() && near.len() < cells.len() / 2,
        "{}",
        near.len()
    );
    for (cell, _, data) in near {
        let (x, z) = cell.expect("a cell");
        assert!(x.abs().max(z.abs()) <= 3, "{x} {z}");
        assert!(data.is_some(), "its data found by hash");
    }
}

#[test]
fn a_client_draws_what_it_does_not_own_between_the_servers_states() {
    let module = module(NetModel::Server);
    let mut net = Net::of(&module, 2, 0, 0);
    let mine = heroes(net.clients[0].game())[0];
    net.clients[0].set_owned(Some(&[mine]));
    hold(&mut net.clients[1], &[Key::D]);
    let other = heroes(net.clients[1].game())[1];
    // Two states in, it draws between them.
    for _ in 0..10 {
        net.step();
    }
    let mut last = f32::MIN;
    let mut moved = 0;
    for _ in 0..90 {
        net.step();
        let shown = x_of(net.clients[0].game(), other);
        let server = x_of(net.server.game(), other);
        // Behind the server, never back.
        assert!(shown <= server + 1e-4, "{shown} past {server}");
        assert!(shown >= last - 1e-4, "{shown} back from {last}");
        if shown > last + 1e-4 {
            moved += 1;
        }
        last = shown;
    }
    // It moved most ticks, not a step a state.
    assert!(moved > 60, "{moved}");
    hold(&mut net.clients[1], &[]);
    for _ in 0..30 {
        net.step();
    }
    let (shown, server) = (
        x_of(net.clients[0].game(), other),
        x_of(net.server.game(), other),
    );
    assert!((shown - server).abs() < 1e-3, "{shown} against {server}");
}

#[test]
fn a_client_whose_interest_is_dropped_is_sent_the_whole_world_again() {
    let module = crowd();
    let mut net = Net::of(&module, 1, 0, 0);
    net.server
        .set_interest(0, Some(Interest::around([0.0, 0.0, 0.0], 40.0)));
    for _ in 0..60 {
        net.step();
    }
    let all = net.server.game().world().entities().len();
    assert!(net.clients[0].game().world().entities().len() < all);
    // What it acknowledged, now and still on its way, was its own: the
    // next state is not made against the whole one of the same tick.
    net.server.set_interest(0, None);
    for _ in 0..8 {
        net.step();
    }
    assert_eq!(net.clients[0].game().world().entities().len(), all);
}

#[test]
fn a_server_packet_that_holds_no_state_leaves_the_client_as_it_was() {
    use viso_ende::{Encode, Encoder, ProtocolTag};
    let module = module(NetModel::Server);
    let mut client = ClientSession::new(game(&module), ClientConfig::new(2, 0)).expect("a client");
    let mut enc = Encoder::new();
    ProtocolTag::current().encode(&mut enc);
    enc.write_raw(b"GSV2");
    enc.write_u64(client.game().build());
    enc.write_u64(client.game().content());
    // Tick 100, its inputs acknowledged far ahead and their lead far
    // behind, as a whole state of four bytes that are no world.
    enc.write_varint(100);
    enc.write_varint(1_000);
    enc.write_varint_signed(-100);
    enc.write_varint(2);
    for _ in 0..2 * 8 {
        enc.write_u64(0);
    }
    enc.write_varint(0);
    enc.write_varint(4);
    enc.write_varint(4 << 1);
    enc.write_raw(b"junk");
    let packet = enc.into_bytes();
    let before = client.packet();
    assert!(client.receive(&packet).is_err());
    assert_eq!(client.server_tick(), None);
    assert_eq!(client.packet(), before, "the inputs it sends");
    // Its lead as it was: a tick owed runs one.
    assert_eq!(client.advance(1), 1);
}

#[test]
fn a_field_is_sent_to_the_clients_its_tier_names() {
    let module = crowd();
    let mut net = Net::of(&module, 1, 0, 0);
    let collider = net
        .server
        .game()
        .world()
        .store()
        .component::<Collider>()
        .expect("colliders");
    assert!(
        !net.server
            .replicate_field(collider, "no_such_field", Replicate::Never)
    );
    net.server
        .set_interest(0, Some(Interest::around([0.0, 0.0, 0.0], 100.0)));
    assert!(
        net.server
            .replicate_field(collider, "friction", Replicate::Within(20.0))
    );
    for _ in 0..20 {
        net.step();
    }
    let world = net.clients[0].game().world();
    let store = world.store();
    let served = net.server.game().world().store();
    let (mut near, mut far) = (0, 0);
    for id in world.entities() {
        let (Some(mine), Some(theirs)) = (store.get::<Collider>(id), served.get::<Collider>(id))
        else {
            continue;
        };
        assert!(theirs.friction > 0.0);
        // The rest of the record is sent wherever the row is.
        assert_eq!(mine.half, theirs.half);
        let at = world.position(id).unwrap();
        if at.x.abs().max(at.z.abs()) > 52.0 {
            assert_eq!(mine.friction, 0.0, "{at:?}");
            far += 1;
        } else if at.x.abs().max(at.z.abs()) < 20.0 {
            assert_eq!(mine.friction, theirs.friction, "{at:?}");
            near += 1;
        }
    }
    assert!(near > 0 && far > 0, "{near} near, {far} far");
    drop((store, served));
    // The server's alone: every client reads it empty.
    net.server
        .replicate_field(collider, "friction", Replicate::Never);
    for _ in 0..4 {
        net.step();
    }
    for client in &net.clients {
        let world = client.game().world();
        let store = world.store();
        for id in world.entities() {
            if let Some(c) = store.get::<Collider>(id) {
                assert_eq!(c.friction, 0.0);
            }
        }
    }
}

#[test]
fn far_regions_are_sent_less_often_and_still_come_right() {
    let run = |rated: bool| {
        let mut net = Net::of(&crowd(), 1, 0, 0);
        // Where it looks is far from both heroes: their regions are past
        // the rate's distance.
        let mut look = Interest::around([150.0, 0.0, 150.0], 500.0);
        if rated {
            look = look.with_rate(60.0, 4);
        }
        net.server.set_interest(0, Some(look));
        hold(&mut net.clients[1], &[Key::D, Key::W]);
        for _ in 0..80 {
            net.step();
        }
        hold(&mut net.clients[1], &[]);
        for _ in 0..60 {
            net.step();
        }
        net
    };
    let (rated, every) = (run(true), run(false));
    assert!(rated.server.stats().held > 0);
    assert_eq!(every.server.stats().held, 0);
    assert!(
        rated.server.stats().delta_bytes < every.server.stats().delta_bytes,
        "{} against {}",
        rated.server.stats().delta_bytes,
        every.server.stats().delta_bytes
    );
    // Who is there is always current, and the values come right on their
    // turn once the heroes stand still.
    let client = rated.clients[0].game().world();
    let server = rated.server.game().world();
    assert_eq!(
        client.entities().len(),
        every.clients[0].game().world().entities().len()
    );
    for hero in heroes(rated.server.game()) {
        let (a, b) = (
            client.position(hero).unwrap(),
            server.position(hero).unwrap(),
        );
        assert!((a - b).length() < 0.05, "{a:?} against {b:?}");
    }
}
