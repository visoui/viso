# viso-box3d

A pure-Rust port of [Box3D](https://github.com/erincatto/box3d) by Erin Catto
(MIT): rigid bodies, convex hulls, meshes, height fields, compounds, nine
joint types, continuous collision, sensors, a character mover, queries and
world snapshots. Single precision by default, std only, no external crates.

The port keeps bit-exact determinism across architectures: the scalar,
SSE2 and NEON paths agree bit for bit (`tests/test_simd.rs`), the
transcendental functions are the port's own, and every fused multiply-add is
an explicit `mul_add` (correctly rounded everywhere, in software where the
target has no FMA). A world restored from a snapshot continues bit for bit
(`tests/test_snapshot.rs`).

It is the rigid engine behind `viso-game`'s `Physics` contract. Viso's
changes to the port are listed at the end.

## Ported revision

| | |
|---|---|
| Upstream | https://github.com/erincatto/box3d |
| Commit | `29bf523ce7bc4590aba9f17c9db791cdc5c4397e` |
| Tag/describe | `v0.1.0-2-g29bf523` ("Fixes 02 (#31)", 2026-07-02) |
| Ported | 2026-07-03/04 |

## How to sync with upstream

The port is a mechanical 1:1 translation: **one Rust module per C file**, same
function names (`b3` prefix stripped, snake_case), same struct fields
(snake_case), same algorithm structure and float operation order. See
`PORTING.md` for the full conventions table (ids, `Vec` for `b3Array`,
`Arc<T>` for user-owned geometry, closures for callback+context pairs, etc.).

To pull in upstream changes:

1. `cd box3d && git fetch && git log 29bf523ce..origin/main -- src/ include/`
2. For each changed C file, diff it and apply the same change to the
   same-named module in `vendor/box3d/src/`. The function order inside each
   module follows the C file, so hunks usually land in the same place.
3. If a test changed, mirror it in `vendor/box3d/tests/` (same file names).
4. `cargo test -p viso-box3d` must stay green (147 tests as of the initial
   port).
5. Update the commit hash in this README.

### Where things live

- `include/box3d/*.h` types → `src/types.rs`, `src/id.rs`, `src/constants.rs`,
  `src/math_functions.rs` (public math + math_functions.c)
- `src/<file>.c` → `src/<file>.rs` (including all 8 joint files, solver,
  contact_solver, physics_world, etc.)
- `src/math_internal.h` → `src/math_internal.rs`; `src/core.h/.c` →
  `src/core.rs`; `src/simd.h/.c` → `src/simd.rs`
- `shared/utils.h` (test RNG) → `src/test_utils.rs`
- `test/test_<x>.c` → `tests/test_<x>.rs` (`ENSURE` → `ensure!`,
  `ENSURE_SMALL` → `ensure_small!`, exported from the crate root)
- `benchmark/main.c` + `shared/benchmarks.c` → `examples/benchmark.rs`
  (`cargo run --release -p viso-box3d --example benchmark`)
- World snapshots: `world_snapshot.c` → `src/world_snapshot.rs`, on top of the
  recording layer in `src/recording.rs` (byte buffer, LE writers, geometry
  registry, capture hooks in every mutator, `world_start/stop_recording`,
  `hash_world_state`) and `src/recording_replay.rs` (bounds-checked readers,
  registry + tag-table loading, the op dispatch table, `Player` with keyframe
  scrubbing/seek/restart and the per-frame query store, `validate_replay`).
  The snapshot/recording byte formats are port-specific (own magic/version +
  struct-layout hash), not C-file-compatible; the logical record structure
  mirrors C so hunks land in the same places. The guarantee is bit-identical
  continuation after restore and hash-exact replay at every recorded step
  (verified in `tests/test_snapshot.rs`, `tests/test_recording_capture.rs`,
  `tests/test_recording.rs`).

## Cargo features

- `disable-simd` — C `BOX3D_DISABLE_SIMD`: scalar math instead of SSE2/NEON.
  Default builds use SSE2 on x86_64 and NEON on aarch64 (contact solver wide
  ops; `V32` stays scalar on ARM exactly like C). All three paths are
  bit-identical: the determinism ragdoll hash matches across NEON, SSE2 and
  scalar (`tests/test_simd.rs` asserts per-op bit equality).
- `unchecked-hulls` — opt-in, off by default: elides bounds checks on
  hull-topology indexing across the SAT and manifold-pipeline functions
  (the port's only opt-in unsafe). The indices come from the hull's own
  connectivity, validated at construction and immutable afterwards; debug
  builds always check, so the full test suite exercises the contract (179
  tests green, determinism hash unchanged). HONEST STATUS: after the
  sixth-round function-boundary restoration (see performance section) this
  feature measures NEUTRAL (±1% paired) — its earlier −3.6% junkyard win
  turned out to be I-cache/register-pressure relief that `#[inline(never)]`
  now provides safely. The checks themselves are confirmed nearly free
  (well-predicted branches). Retained as a documented experiment; removing
  it is trivial if it ever gets in the way.
- `double-precision` — C `BOX3D_DOUBLE_PRECISION` (large world mode): `Pos`
  becomes `{f64, f64, f64}` and `WorldTransform` gets a double translation
  with a float quaternion. All crossings go through the boundary functions in
  `math_functions.rs`, mirroring the C header. Enables the far-from-origin
  test halves (6 extra tests). Snapshot images record the precision mode and
  reject cross-mode loads.

## Intentional differences from C (keep these in mind when diffing)

**Not ported** (skip these when syncing, or port them then):
- Debug draw (`b3World_Draw`, `b3DebugDraw`, draw fns in joints/shapes) and
  dump/save/load debug helpers (`b3Dump*`, `b3DynamicTree_Save/Load`). This
  also excludes the player's draw-only surface: debug-shape callbacks
  (`b3RecPlayer_SetDebugShapeCallbacks`) and `b3RecPlayer_DrawFrameQueries`
  (the query info accessors ARE ported). The recording/replay op stream and
  player are otherwise fully ported (see above); `recording_ops.inl`'s
  X-macro table became the `RecOp` enum + the dispatch match in
  `recording_replay.rs`
- Compound byte serialization (`b3ConvertCompoundToBytes`/`BytesToCompound`)
  — compounds serialize through the snapshot geometry registry instead
- Threading IS ported (scheduler.c/parallel_for.c + the solver's atomic
  block-claiming stage machinery, sync primitives in sync.rs): set
  WorldDef.worker_count > 1. Results are bit-identical at any worker count
  (the determinism test asserts the same hash at 1/2/4 workers). External
  task-system callbacks (enqueue_task/finish_task on WorldDef) ARE ported.
  Pre-solve/custom-filter callbacks force the affected pass to run serially
  (Box<dyn FnMut> is not Sync). Two intentional scheduler deviations from
  the C source: the semaphore is a two-level atomic-fast-path design (C
  relies on dispatch_semaphore on macOS), and workers spin ~tens of µs
  before committing to a kernel sleep (C sleeps immediately; the spin
  removes a per-step wake on the critical path — scheduling only, results
  unaffected)
- The global world registry: `World` is an owned struct, every API function
  takes `world` explicitly (`b3Body_GetPosition(id)` →
  `body_get_position(&world, id)`)

**Representation changes:**
- `b3Array(T)` → `Vec<T>`; the arena/block allocators are bookkeeping shims
  (`arena_allocator.rs`), call sites use plain `Vec`s
- Blob geometry (hull/mesh/height field/compound trailing arrays + byte
  offsets) → plain `Vec` fields; `version`/`byteCount` fields don't exist, so
  tests asserting them skip those lines
- User-owned `const b3HullData*` etc. → `Arc<HullData>`; `b3DestroyHull` is
  Arc drop. The world hull database keeps C's explicit per-shape refcount
- C unions → both-fields structs (`ContactCache`, contact convex/mesh) or
  enums (`ShapeGeometry`, `JointUnion`, `ChildShapeGeom`)
- C's `b3Manifold* manifolds` (block allocator) → the `Manifolds` enum in
  contact.rs: `None / One(Manifold) / Many(Vec<Manifold>)`, deref-as-slice.
  Convex contacts (always 0/1 manifolds) keep theirs inline in the Contact —
  the Rust equivalent of C's arena locality; disassembly showed the per-
  contact heap chase was the main stall in collide/prepare/store (many
  small islands: −15% on many_pyramids). `Contact` is `#[repr(C)]` with
  `manifolds` last so the hot header fields stay on the leading cache lines
- Solver pointers → indices: per-color constraint pointers became
  (start, count) ranges into StepContext-owned arrays; see the layout contract
  at the top of `contact_solver.rs` and the StepContext redesign note at the
  top of `solver.rs` (awake-set states/sims are `mem::take`n into the context
  during solve — any new C code that reads body data through the world during
  the solve stages needs the `Option<&StepContext>` dual-path pattern, see
  `joint.rs::reaction_body_transform`)

- PORT EXTENSION — feature recycling (see the performance section):
  `WorldDef::enable_feature_recycling` (default true), two extra
  `SATCache` fields (`sat_pose`, `steps_since_sat`, serialized in
  snapshots), `collide_hulls_feature_recycled` in convex_manifold.rs,
  two extra `Counters` fields, and the benchmark's `-fr=0/1` toggle.
  When syncing with upstream C, none of this exists there; the flag-OFF
  path is the 1:1 port

**Numerical/determinism notes:**
- The port preserves float operation *order*, and the deterministic
  `b3Atan2`/`b3ComputeCosSin` are digit-for-digit. Scalar `a*b + c` chains in
  the hot math (`math_functions.rs` helpers, solver integration, contact
  solver scalar paths) use `f32::mul_add` — the port's equivalent of the
  `-ffp-contract=on` fusing clang applies to the C build. `mul_add` is IEEE
  correctly rounded on every target (hardware FMA on aarch64/x86-64+FMA3,
  soft-float fallback computes the identical value), so determinism is
  unaffected; only last-bit rounding differs from an uncontracted build. The
  wide NEON/SSE2 contact-solver ops are NOT contracted, exactly like C's
  intrinsics. When syncing new C code, contract the same way: first product
  plain, later terms of a sum fused left-to-right
  (`z1.mul_add(z2, y1.mul_add(y2, x1*x2))`)
- The simulation is self-deterministic AND cross-architecture deterministic:
  the ragdoll determinism hash is identical on NEON, SSE2 and scalar builds,
  across worker counts 1/2/4, and under the external task system. It is NOT
  bit-identical to C builds: contraction choices differ from clang's,
  `remainderf` is implemented via f64 (`math_functions.rs::remainder_f32`),
  and geometry content hashes are computed over a canonical little-endian
  serialization instead of raw struct bytes, so hash VALUES (and the exact
  sleep step of the ragdoll scenario) differ from C. The two precision modes
  hash differently, like C's per-mode EXPECTED_HASH
- `qsort.h` call sites use `sort_unstable_by`; ordering of exactly-equal keys
  may differ from C (self-consistent)
- Upstream quirks preserved on purpose (flagged with comments, don't "fix"
  when syncing): the scalar `scatter_bodies` does not apply per-axis lock
  flags (matches C's `B3_SIMD_NONE` path; C's SSE2/NEON path does),
  `get_wheel_joint_force` sums `lowerSuspensionLimit` instead of
  `lowerSuspensionImpulse`, spine_02 inherits spine_01's name in the human
  scenario

**Test suite:** `cargo test -p viso-box3d` (179 tests; 185 with
`--features double-precision`). Also run `--features disable-simd` and the
feature combinations when syncing. `test_recording.c` is ported as
`tests/test_recording.rs` minus its two debug-draw-callback subtests
(DebugShapeCallbacks, KeyframeHandleReuse — debug draw is not ported); it adds
port-specific worker-count-invariance round trips (record at 4 workers, replay
at 1 and 4). `test_determinism.rs` asserts run-to-run equality instead of the
C `EXPECTED_HASH` constant. `tests/test_smoke.rs`, `tests/test_simd.rs`,
`tests/test_snapshot.rs` and `tests/test_recording_capture.rs` are
port-specific (not from C).


## Changes in Viso

- Renamed to `viso-box3d`; the monotonic clock behind `timer.rs` is
  `std::time::Instant` (zero on `wasm32`, where only profiling reads it).
- The PGO profile and its training script are not carried: workspace
  builds compile it without profile data.
- `examples/snapshot_cost.rs` measures `serialize_world` / `deserialize_into_shell`
  against a step, for the game's per-tick snapshot budget.
- The broad phase queries its trees with the moving shape's own mask bits when its
  group index is 0 (upstream always uses `DEFAULT_MASK_BITS`), so subtrees of shapes that
  cannot collide with it are skipped; same pairs, same order. `joint_grid`'s pairs
  stage 69.9 → 37.6 ms.
- The convex contact solve works on two wide constraints at a time, their points
  alternating: one constraint's points are one chain of dependent impulses, and two give
  the core an independent chain beside it. A colour's constraints share no body, so the
  result is the same bits. large_pyramid's constraints 901 → 781 ms.
- Tree and mesh walks keep their node stacks unwritten until pushed (`NodeStack`), as C
  does; zeroing 4 KiB (1 KiB for a mesh) on every query was a memset per broad-phase pair
  query. rain 1364 → 1272 ms, trees100 160 → 135 ms.
- Joint mass matrices `[r]ₓ I⁻¹ [r]ₓᵀ` are built by `skew_sandwich`, which skips the
  products with the skew matrix's zero diagonal; each kept product and sum is the same
  operation in the same order, so a result differs from upstream at most in a zero's sign.
  joint_grid 605 → 575 ms.
- The SAT edge test reads hull A's edges once per query into packed tables (upstream walks
  the topology for them once per edge of B) and tests four at a time (NEON, fused in
  `dot`'s order; other targets lane by lane); hits are taken in edge order, so the same
  edge wins. Clip polygons and the face contact's point list live in `StackVec`s, whose
  unused slots stay unwritten. junkyard collide 7551 → 6706 ms, washer 6986 → 6500 ms.
- Tree queries test a node's two children when the node is popped, so both loads are in
  flight together and a miss is never pushed; the stack holds only hits, in upstream's
  push order, so callbacks come in the same order (`node_visits` counts the same nodes).
  Pairs: washer 6555 → 5668 ms, rain 270 → 237 ms, trees100 33 → 27 ms.
- The collide loop prefetches the data of the contacts ahead of it, one level per distance
  (the contact 8 ahead, its shapes 4, their bodies 2, the body sims 1), within the task's
  own range. Its recycled contacts were waiting on those loads. Collide: washer 5917 →
  3804 ms, many_pyramids 237 → 113 ms, large_pyramid 85 → 66 ms.
- The convex prepare loop prefetches the four contacts two wide constraints ahead and,
  one ahead, their bodies' sims and states. Constraints: many_pyramids 1254 → 1025 ms,
  washer 5974 → 4931 ms.
