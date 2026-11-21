//! A warmed-up step allocates nothing: with contacts, limits, drives,
//! friction and a tendon in play.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering};

use viso_behavior::native::{Quat, Vec3};
use viso_game::NOBODY;
use viso_game_multibody::{
    Articulation, BALL, CUBOID, Joint, Link, M3, MultibodySettings, REVOLUTE, StaticShape, Tendon,
    V3,
};

struct Counting;

static ALLOCATIONS: AtomicUsize = AtomicUsize::new(0);

// SAFETY: forwards to the system allocator, counting.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        ALLOCATIONS.fetch_add(1, Ordering::Relaxed);
        // SAFETY: the caller's layout, passed on.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: a pointer `alloc` gave, with its layout.
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        ALLOCATIONS.fetch_add(1, Ordering::Relaxed);
        // SAFETY: as `alloc` and `dealloc`.
        unsafe { System.realloc(ptr, layout, size) }
    }
}

#[global_allocator]
static GLOBAL: Counting = Counting;

#[test]
fn a_warm_step_does_not_allocate() {
    let at = Vec3::new(0.0, 0.6, 0.0);
    let base = Link::base(at, Quat::IDENTITY, true).shaped(CUBOID, Vec3::new(0.3, 0.2, 0.3), 500.0);
    let leg = |x: f32| {
        Link::joined(
            REVOLUTE,
            NOBODY,
            (at, Quat::IDENTITY),
            (Vec3::new(x, 0.3, 0.0), Quat::IDENTITY),
            Vec3::new(x, 0.6, 0.0),
            Vec3::new(0.0, 0.0, 1.0),
        )
        .shaped(BALL, Vec3::splat(0.1), 500.0)
    };
    let mut a = Articulation::new();
    a.push(None, &base, &Joint::floating(at, Quat::IDENTITY));
    let driven = Joint {
        friction: 0.2,
        damping: 0.5,
        ..Joint::default()
            .with_limits(-0.5, 0.5)
            .with_drive(0.3, 0.0, 100.0, 10.0, 50.0)
    };
    a.push(Some(0), &leg(-0.3), &driven);
    a.push(Some(0), &leg(0.3), &Joint::default().with_limits(-0.5, 0.5));
    a.push_tendon(
        [Some(1), Some(2), None, None],
        &Tendon::couple(NOBODY, NOBODY, 1.0, 50.0, 5.0),
    );
    let floor = StaticShape::new(
        CUBOID,
        V3::new(0.0, -0.5, 0.0),
        M3::IDENTITY,
        V3::new(5.0, 0.5, 5.0),
        0.8,
    );
    let settings = MultibodySettings {
        ground: Some(-0.5),
        ..MultibodySettings::default()
    };
    for _ in 0..120 {
        a.step(1.0 / 60.0, &settings, &[floor]);
    }
    let before = ALLOCATIONS.load(Ordering::Relaxed);
    for _ in 0..60 {
        a.step(1.0 / 60.0, &settings, &[floor]);
    }
    let after = ALLOCATIONS.load(Ordering::Relaxed);
    assert_eq!(after - before, 0, "a warm step allocated");
}
