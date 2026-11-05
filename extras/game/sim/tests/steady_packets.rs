//! A rollback session writing its packets into one reused encoder allocates
//! nothing per packet once the encoder has held the largest.

use std::alloc::{GlobalAlloc, Layout, System};
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};

use viso_behavior::{Budget, Vm};
use viso_dsl::frontend::{Origin, compile_file_for};
use viso_dsl::hir::{Determinism, TargetProfile};
use viso_ende::Encoder;
use viso_game::{RollbackSession, Scheduler, SessionConfig};

/// Counts every allocation and reallocation of the test binary.
struct Counting;

static ALLOCATIONS: AtomicUsize = AtomicUsize::new(0);
/// The tests count one at a time.
static SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());

// SAFETY: every call forwards to `System` with the caller's own arguments,
// so `System`'s guarantees are this allocator's.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        ALLOCATIONS.fetch_add(1, Ordering::Relaxed);
        // SAFETY: the caller upholds `alloc`'s contract for `layout`.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: `ptr` came from this allocator, which is `System`'s.
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        ALLOCATIONS.fetch_add(1, Ordering::Relaxed);
        // SAFETY: as in `dealloc`, and the caller upholds `realloc`'s contract.
        unsafe { System.realloc(ptr, layout, size) }
    }
}

#[global_allocator]
static COUNTING: Counting = Counting;

const IDLE: &str = r#"
import viso::game::{FixedUpdate, FixedFrame};

export system Idle implements FixedUpdate {
    state ticks = 0;

    action fixed_update(frame: FixedFrame) {
        ticks += 1;
    }
}
"#;

fn peer(local: u32) -> RollbackSession {
    let origin = Origin {
        package: "app".to_owned(),
        module: vec!["main".to_owned()],
        language: None,
        ..Default::default()
    };
    let profile = TargetProfile {
        determinism: Determinism::CrossPlatform,
        net: viso_behavior::NetModel::Rollback,
        ..TargetProfile::default()
    };
    let compiled = compile_file_for(IDLE, &origin, viso_game::natives(), profile);
    assert!(compiled.errors().next().is_none());
    let module = Rc::new(compiled.behavior.bytecode().expect("verified bytecode"));
    let mut vm = Vm::new(module, Budget::default());
    vm.link(&viso_game::natives(), &[]).expect("link");
    let game = Scheduler::with_seed(vm, 7).expect("a started game");
    RollbackSession::new(game, SessionConfig::new(2, local)).expect("a session")
}

#[test]
fn a_steady_packet_into_a_reused_encoder_allocates_nothing() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let (mut a, mut b) = (peer(0), peer(1));
    let mut enc = Encoder::new();
    let mut packets = 0;
    let mut allocated = 0;
    for frame in 0..240 {
        a.advance(1);
        b.advance(1);
        let before = ALLOCATIONS.load(Ordering::Relaxed);
        enc.clear();
        a.write_packet_for(1, &mut enc);
        let after = ALLOCATIONS.load(Ordering::Relaxed);
        if frame >= 60 {
            allocated += after - before;
            packets += 1;
        }
        assert_eq!(
            enc.as_bytes(),
            a.packet_for(1),
            "the same bytes as a fresh one"
        );
        b.receive(enc.as_bytes()).expect("a packet");
        a.receive(&b.packet_for(0)).expect("a packet");
    }
    assert_eq!(
        allocated, 0,
        "{allocated} allocations over {packets} packets"
    );
}

#[test]
fn a_warm_rollback_session_allocates_nothing_per_tick() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let (mut a, mut b) = (peer(0), peer(1));
    // Packets each way in reused encoders; b's reach a three frames late,
    // so a predicts, keeps a ring of snapshots and rolls back.
    let mut to_b = Encoder::new();
    let mut to_a: [Encoder; 4] = core::array::from_fn(|_| Encoder::new());
    let mut allocated = 0;
    for frame in 0..1000usize {
        let before = ALLOCATIONS.load(Ordering::Relaxed);
        a.advance(1);
        b.advance(1);
        to_b.clear();
        a.write_packet_for(1, &mut to_b);
        b.receive(to_b.as_bytes()).expect("a packet");
        let slot = frame % 4;
        to_a[slot].clear();
        b.write_packet_for(0, &mut to_a[slot]);
        if frame >= 3 {
            a.receive(to_a[(frame - 3) % 4].as_bytes())
                .expect("a packet");
        }
        let after = ALLOCATIONS.load(Ordering::Relaxed);
        // Past the warm-up: the ring of confirmed hashes full (64 of them,
        // one every 8 ticks), every buffer at its size.
        if frame >= 600 {
            allocated += after - before;
        }
    }
    assert!(
        a.stats().rollbacks > 0 || a.stats().predicted > 0,
        "{:?}",
        a.stats()
    );
    assert!(a.ring_bytes() < 1 << 20);
    assert_eq!(
        allocated,
        0,
        "{allocated} allocations over 400 warm frames; {:?}",
        a.stats()
    );
}
