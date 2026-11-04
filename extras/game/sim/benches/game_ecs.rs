//! The component store under load: 100k entities moved one tick, a system
//! reading two components and writing position through commands, then the
//! commit; against plain SoA vectors moved in place, the floor.
//!
//! Run release (`cargo bench -p viso-game --bench game_ecs`).

use criterion::{Criterion, criterion_group, criterion_main};
use viso_game::ecs::{Commands, ComponentStore, FieldKind, Moment, Query, Token};

const N: usize = 100_000;

fn store() -> (ComponentStore, Commands) {
    let mut store = ComponentStore::new();
    let pos = store
        .register("Pos", &[("x", FieldKind::F32), ("y", FieldKind::F32)])
        .unwrap();
    let vel = store
        .register("Vel", &[("x", FieldKind::F32), ("y", FieldKind::F32)])
        .unwrap();
    let mut commands = Commands::new();
    {
        let mut w = commands.writer(&store, 0);
        for i in 0..N {
            let f = i as f32;
            w.spawn(&[
                (pos, &[Token::F32(f), Token::F32(0.0)]),
                (vel, &[Token::F32(1.0), Token::F32(f * 0.001)]),
            ])
            .unwrap();
        }
    }
    store.commit(&mut commands, Moment::default());
    (store, commands)
}

fn bench(c: &mut Criterion) {
    let (mut store, mut commands) = store();
    let pos = store.component("Pos").unwrap();
    let vel = store.component("Vel").unwrap();
    let (px, py) = (
        store.field::<f32>(pos, "x").unwrap(),
        store.field::<f32>(pos, "y").unwrap(),
    );
    let (vx, vy) = (
        store.field::<f32>(vel, "x").unwrap(),
        store.field::<f32>(vel, "y").unwrap(),
    );
    let mut query = Query::new(&[pos, vel], &[]);
    let mut tick = 0;
    c.bench_function("ecs_move_100k/commands", |b| {
        b.iter(|| {
            tick += 1;
            {
                let mut w = commands.writer(&store, 0);
                for chunk in query.chunks(w.store()) {
                    let (ids, dx, dy) = (
                        chunk.entities(),
                        chunk.get(vx).unwrap(),
                        chunk.get(vy).unwrap(),
                    );
                    for row in 0..chunk.len() {
                        w.add(ids[row], px, dx[row]);
                        w.add(ids[row], py, dy[row]);
                    }
                }
            }
            store.commit(&mut commands, Moment::new(tick, 0));
        });
    });
    let (mut x, mut y) = (vec![0.0f32; N], vec![0.0f32; N]);
    let (dx, dy) = (vec![1.0f32; N], vec![0.001f32; N]);
    c.bench_function("ecs_move_100k/soa_floor", |b| {
        b.iter(|| {
            for i in 0..N {
                x[i] += dx[i];
                y[i] += dy[i];
            }
            std::hint::black_box((&x, &y));
        });
    });
}

criterion_group!(benches, bench);
criterion_main!(benches);
