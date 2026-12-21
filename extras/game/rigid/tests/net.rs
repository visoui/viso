//! A rigid world served to clients: each state sent as a delta against the
//! last the client acknowledged, the engine's records lined up by key, over
//! lossy, delayed links; one client sent only the regions near it. Every
//! client comes to rest on the server's world, and the server sends the
//! same bytes on every run.

use std::rc::Rc;

use viso_behavior::native::NativeValue;
use viso_behavior::{Budget, Module, NetModel, Value, Vm};
use viso_dsl::frontend::{Origin, compile_file_for};
use viso_dsl::hir::{Determinism, TargetProfile};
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
    let stats = server.stats();
    assert!(
        stats.delta_bytes * 8 < stats.state_bytes,
        "deltas: {} of {} bytes",
        stats.delta_bytes,
        stats.state_bytes
    );
    // The same packets on another run.
    assert_eq!(serve(330).2, sent);
}
