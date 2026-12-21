//! A rigid world served to clients: each state sent as a delta against the
//! last the client acknowledged, the engine's records lined up by key, over
//! lossy, delayed links; one client sent only the regions near it. Every
//! client comes to rest on the server's world, and the server sends the
//! same bytes on every run. The voxel meshes travel by content hash: a
//! packet carries the blobs its base lacks, and a state naming one the
//! client lacks is refused and a whole one sent after.

use std::rc::Rc;

use viso_behavior::native::NativeValue;
use viso_behavior::{Budget, Module, NetModel, Value, Vm};
use viso_dsl::frontend::{Origin, compile_file_for};
use viso_dsl::hir::{Determinism, TargetProfile};
use viso_ende::{Decode, Decoder, ProtocolTag};
use viso_game::{
    ClientConfig, ClientSession, EntityId, Interest, Scheduler, ServerConfig, ServerSession,
};
use viso_game_rigid::Rigid;

const SCENE: &str = r#"
import viso::game::{Startup, GameStart, FixedUpdate, FixedFrame, Bundle, EntityId};
import viso::game::physics::Shape;
import viso::game::kit::{VoxelOp, VoxelShape};
import viso::math::Vec3F32;

export system Pile implements Startup + FixedUpdate {
    state heroes: List<EntityId> = [];
    state ids: List<EntityId> = [];

    action startup(cx: GameStart) {
        cx.spawn(Bundle::block(Vec3F32::new(300.0f32, 1.0f32, 60.0f32)).at(Vec3F32::new(0.0f32, -0.5f32, 0.0f32)));
        let unit = Vec3F32::new(0.8f32, 0.8f32, 0.8f32);
        for i in 0..4 {
            for j in 0..3 {
                ids.push(cx.spawn(Bundle::rigid(Shape::cuboid(unit)).at(Vec3F32::new(i as F32 * 1.5f32 - 2.0f32, 0.4f32 + j as F32, 3.0f32))));
            }
        }
        // Far off, in regions of their own.
        for i in 0..4 {
            ids.push(cx.spawn(Bundle::rigid(Shape::cuboid(unit)).at(Vec3F32::new(120.0f32 + i as F32 * 1.5f32, 0.4f32, 0.0f32))));
        }
        for p in 0..3 {
            let hero = cx.spawn(Bundle::player().at(Vec3F32::new(p as F32 * 2.0f32 - 2.0f32, 0.9f32, -3.0f32)));
            heroes.push(hero);
            ids.push(hero);
        }
    }

    action fixed_update(frame: FixedFrame) {
        if frame.tick() == 0 {
            frame.kit.voxels(0.5, 0.0)
            frame.kit.voxel(VoxelOp::add, VoxelShape::sphere, Vec3F32::new(-8.0f32, 0.0f32, 0.0f32), Vec3F32::new(3.0f32, 1.5f32, 3.0f32), 1)
        }
        // Into the pile and back, then still.
        if frame.tick() < 150 {
            for p in 0..frame.players() {
                let z = if frame.tick() < 90 { 3.0f32 } else { -2.0f32 };
                frame.physics.walk(heroes[p], 0.0f32, z);
            }
        }
    }
}
"#;

fn module() -> Rc<Module> {
    let origin = Origin {
        package: "app".to_owned(),
        module: vec!["main".to_owned()],
        language: None,
        ..Default::default()
    };
    let profile = TargetProfile {
        determinism: Determinism::CrossPlatform,
        net: NetModel::Server,
        ..TargetProfile::default()
    };
    let compiled = compile_file_for(SCENE, &origin, viso_game::natives(), profile);
    let errors: Vec<_> = compiled.errors().collect();
    assert!(errors.is_empty(), "{errors:#?}");
    let module = compiled.behavior.bytecode().expect("bytecode");
    Rc::new(module.with_cell_size(viso_behavior::CellSize::new(32.0)))
}

fn game(module: &Rc<Module>) -> Scheduler {
    let mut vm = Vm::new(module.clone(), Budget::default());
    vm.link(&viso_game::natives(), &[]).expect("link");
    Scheduler::with_physics(vm, 3, Box::new(Rigid::new())).expect("a game")
}

fn ids(game: &Scheduler) -> Vec<EntityId> {
    let module = game.vm().module();
    let component = module.component("Pile").expect("system");
    let slot = module.layout(component).state("ids").expect("state");
    match &game.instance(0).states()[slot] {
        Value::List(items) => items
            .iter()
            .map(|v| EntityId::from_value(v).expect("an entity"))
            .collect(),
        other => panic!("not a list: {other:?}"),
    }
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

/// A link that loses one packet in `loss` and delays each by up to three
/// ticks, reordering them.
struct Link {
    rng: Lcg,
    loss: u64,
    queue: Vec<(u64, Vec<u8>)>,
}

impl Link {
    fn send(&mut self, now: u64, packet: Vec<u8>) {
        if self.rng.next(self.loss) != 0 {
            let due = now + 1 + self.rng.next(3);
            self.queue.push((due, packet));
        }
    }

    fn due(&mut self, now: u64) -> Vec<Vec<u8>> {
        let (due, rest): (Vec<_>, Vec<_>) = self.queue.drain(..).partition(|p| p.0 <= now);
        self.queue = rest;
        due.into_iter().map(|p| p.1).collect()
    }
}

/// Runs a server and three clients, the second sent only what is near the
/// pile, for `ticks`: the server and clients, and a hash of every packet
/// the server sent.
fn serve(ticks: u64) -> (ServerSession, Vec<ClientSession>, u64) {
    let module = module();
    let mut server = ServerSession::new(game(&module), ServerConfig::new(3)).expect("a server");
    server.set_interest(1, Some(Interest::around([0.0, 0.0, 0.0], 40.0)));
    let mut clients: Vec<ClientSession> = (0..3)
        .map(|p| ClientSession::new(game(&module), ClientConfig::new(3, p)).expect("a client"))
        .collect();
    let link = |seed| Link {
        rng: Lcg(seed),
        loss: 6,
        queue: Vec::new(),
    };
    let mut up: Vec<Link> = (0..3).map(|p| link(11 + p)).collect();
    let mut down: Vec<Link> = (0..3).map(|p| link(41 + p)).collect();
    let mut sent = 0u64;
    for now in 0..ticks {
        server.advance(1);
        for p in 0..3 {
            clients[p].advance(1);
            up[p].send(now, clients[p].packet());
            if server.tick().is_multiple_of(2) {
                let packet = server.packet_for(p as u32);
                for &b in &packet {
                    sent = sent
                        .wrapping_mul(0x100_0000_01b3)
                        .wrapping_add(u64::from(b));
                }
                down[p].send(now, packet);
            }
        }
        for p in 0..3 {
            for packet in up[p].due(now) {
                server.receive(p as u32, &packet).expect("a client packet");
            }
            for packet in down[p].due(now) {
                clients[p].receive(&packet).expect("a server packet");
            }
        }
    }
    (server, clients, sent)
}

#[test]
fn clients_come_to_rest_on_the_servers_rigid_world_over_lossy_links() {
    let (server, clients, sent) = serve(330);
    let world = server.game();
    let ids = ids(world);
    for (p, c) in clients.iter().enumerate() {
        let mut seen = 0;
        for (k, &id) in ids.iter().enumerate() {
            let Some(at) = c.game().world().position(id) else {
                // Only the client sent the regions near the pile lacks any.
                assert!(p == 1 && (12..16).contains(&k), "client {p} lacks {k}");
                continue;
            };
            let want = world.world().position(id).expect("on the server");
            assert!(
                (at - want).length() < 1e-3,
                "client {p}, body {k}: {at:?} {want:?}"
            );
            seen += 1;
        }
        assert_eq!(seen, if p == 1 { ids.len() - 4 } else { ids.len() });
        assert!(c.stats().states > 40, "{:?}", c.stats());
    }
    // Each client keeps the blobs its states name once; the still world's
    // are the server's.
    let blobs: usize = world
        .snapshot()
        .physics_blobs()
        .iter()
        .map(|b| b.bytes.len())
        .sum();
    assert!(blobs > 0, "the voxel meshes are named");
    for (p, c) in clients.iter().enumerate() {
        match p {
            1 => assert!(c.library_bytes() <= blobs),
            _ => assert_eq!(c.library_bytes(), blobs, "client {p}"),
        }
    }
    let stats = server.stats();
    // Sent while a client's base lacked them, not with each of the
    // hundreds of states.
    assert!(
        stats.blob_bytes < 16 * blobs as u64,
        "{} blob bytes sent of {blobs}, {stats:?}",
        stats.blob_bytes
    );
    assert!(
        stats.delta_bytes * 8 < stats.state_bytes,
        "deltas: {} of {} bytes",
        stats.delta_bytes,
        stats.state_bytes
    );
    // The same packets on another run.
    assert_eq!(serve(330).2, sent);
}

/// A server packet's state, patched onto `base`, and where the blobs it
/// carries start.
fn split(packet: &[u8], base: &[u8]) -> (Vec<u8>, usize) {
    let mut dec = Decoder::new(packet);
    ProtocolTag::decode(&mut dec).expect("a tag");
    dec.read_raw(4).expect("a magic");
    let _build_and_content = (dec.read_u64(), dec.read_u64());
    let _tick_end_lead = (
        dec.read_varint(),
        dec.read_varint(),
        dec.read_varint_signed(),
    );
    // Each player's input, eight words.
    let inputs = dec.read_varint().expect("inputs");
    for _ in 0..inputs * 8 {
        dec.read_u64().expect("an input word");
    }
    dec.read_varint().expect("a base");
    let state = viso_game::delta::patch(base, &mut dec).expect("a delta");
    (state, dec.position())
}

#[test]
fn a_state_naming_a_blob_the_client_lacks_is_refused_and_a_whole_one_sent_after() {
    let module = module();
    let mut server = ServerSession::new(game(&module), ServerConfig::new(3)).expect("a server");
    let mut client = ClientSession::new(game(&module), ClientConfig::new(3, 0)).expect("a client");
    // The first state, before the voxels: whole, naming no blob.
    let first = server.packet_for(0);
    let (base, at) = split(&first, &[]);
    assert_eq!(&first[at..], &[0]);
    client.receive(&first).expect("a state");
    server.receive(0, &client.packet()).expect("an ack");
    server.advance(2);
    // The voxels' meshes travel with the next, a delta against the first;
    // without them the client cannot read it, and keeps what it had.
    let before = server.stats().blob_bytes;
    let next = server.packet_for(0);
    assert!(server.stats().blob_bytes > before);
    let (_, at) = split(&next, &base);
    let mut lacking = next[..at].to_vec();
    lacking.push(0);
    assert!(client.receive(&lacking).is_err());
    assert_eq!(client.server_tick(), Some(0));
    assert_eq!(client.library_bytes(), 0);
    // It acknowledges no state now, so the next comes whole, every blob in it.
    server.receive(0, &client.packet()).expect("an ack");
    server.advance(2);
    let whole = server.packet_for(0);
    split(&whole, &[]);
    client.receive(&whole).expect("a whole state");
    assert_eq!(client.server_tick(), Some(4));
    let blobs: usize = server
        .game()
        .snapshot()
        .physics_blobs()
        .iter()
        .map(|b| b.bytes.len())
        .sum();
    assert_eq!(client.library_bytes(), blobs);
    // Acknowledged again: a delta, which carries none.
    server.receive(0, &client.packet()).expect("an ack");
    server.advance(2);
    let before = server.stats().blob_bytes;
    client
        .receive(&server.packet_for(0))
        .expect("a delta naming the blobs kept");
    assert_eq!(server.stats().blob_bytes, before);
    assert_eq!(client.server_tick(), Some(6));
    let (world, ours) = (server.game().world(), client.game().world());
    for id in ids(server.game()) {
        assert_eq!(ours.position(id), world.position(id));
    }
}
