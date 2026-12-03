# viso-game-multibody

Articulated multibody dynamics for Viso games: trees of links in reduced
(generalized) coordinates, stepped in the Physics phase beside whatever
engine steps the rigid bodies. It is an optional extra of the Viso game
runtime (`viso-game` / `viso-game-view`), added to a game as a plugin;
`.vs` builds and drives articulations through `viso::game::multibody`.

```text
import viso::game::multibody::{articulate, attach, limits, drive, target, torque,
    joint_position, joint_velocity};

articulate(cx.world, base, false);                    // a base fixed where it stands
attach(cx.world, arm, base, 1, pivot, Vec3F32::new(0.0f32, 0.0f32, 1.0f32)); // a hinge
limits(cx.world, arm, -1.0f32, 1.0f32);
drive(cx.world, arm, 400.0f32, 40.0f32, 0.0f32);      // stiffness, damping, no effort bound
target(frame.world, arm, 0.5f32, 0.0f32);             // to half a radian, at rest
let angle = joint_position(frame.world, arm);
```

The host adds `MultibodyPhysics`, here beside `viso-game-rigid`, and
compiles the game against its natives:

```rust
use viso_game::{Plugin, Scheduler};
use viso_game_multibody::MultibodyPhysics;
use viso_game_rigid::RigidPhysics;

let natives = viso_game::natives_with(&[&MultibodyPhysics])?;
// Compile the `.vs` against `natives`, make its `Vm` and link it, then:
let mut game = Scheduler::with_plugins(vm, viso_game::DEFAULT_SEED, [
    Box::new(RigidPhysics) as Box<dyn Plugin>,
    Box::new(MultibodyPhysics),
])?;
```

- An articulation is entities: each link holds a `Transform`, a
  `Velocity`, a `Link` (its parent, joint frames, mass and shape) and a
  `Joint` (its coordinates and velocities, limits, damping, friction, motor
  and drive); a `Tendon` couples joints. The base is fixed or floating;
  joints are revolute, prismatic, spherical or fixed (`attach`'s kind is
  `FIXED`, `REVOLUTE`, `PRISMATIC` or `SPHERICAL`, 0 to 3).
- Each tick every articulation is gathered into an `Articulation` and
  stepped: the articulated-body algorithm for its free motion, and a
  soft-constraint solver in joint space for its limits, drives, tendons and
  Coulomb contacts with the ground plane and static boxes, balls and
  capsules. Its links' `Transform` and `Velocity` are written back, so they
  render, and a link's rigid body, made kinematic, pushes the rigid world.
- `MultibodySettings` holds the gravity, the ground, the substeps and the
  solver iterations.
- The state is in the world in double precision, its arithmetic
  reproducible on every target, so articulations save with the world, roll
  back and replay.

## License

Licensed under either of [Apache License, Version 2.0](https://github.com/visoui/viso/blob/HEAD/LICENSE-APACHE) or [MIT license](https://github.com/visoui/viso/blob/HEAD/LICENSE-MIT) at your option.
