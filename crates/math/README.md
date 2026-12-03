# viso-math

The numeric and geometry types Viso's UI, renderer, text and animation share:
`f32` vectors, column-major matrices, quaternions, 2D and 3D transforms,
points, sizes, rects and insets, rays, planes and boxes, colors in their
spaces, easing curves and springs. Nothing in it allocates, and it is
`no_std`: the `std` feature (on by default) takes `sqrt`, `sin` and the
other float functions from the platform, and without it they come from
`libm`. No public type holds a `usize`, so 32-bit, 64-bit and wasm32 builds
lay them out the same.

This crate is a part of [Viso](https://viso.im). Apps depend on the
[`viso`](https://crates.io/crates/viso) crate, which re-exports it as
`viso::math` (and `Point`, `Rect` and `Vec2` in its prelude); depend on this
one directly only to use the types without the rest of Viso, on a game's
server or a microcontroller.

```rust
use viso_math::{Affine2, Rect, Spring, vec2};

// Scale by two, then move right by ten.
let to_screen = Affine2::scale(2.0, 2.0).then(&Affine2::translate(10.0, 0.0));
let p = to_screen.transform_point(vec2(4.0, 5.0)); // (18, 10)
let inside = Rect::new(0.0, 0.0, 100.0, 40.0).contains(p.x, p.y);

// A critically damped spring with a 0.4 s response.
let spring = Spring::with_response(0.4, 1.0);
let progress = spring.step(0.1);
```

- `Vec2`, `Vec3`, `Vec4`; `Mat2`, `Mat3`, `Mat4` (`perspective`, `look_at`);
  `Quat`; `Affine2`, `Transform3`; `Homography`.
- `Point`, `Size`, `Rect`, `Insets`; `Ray`, `Plane`, `Aabb`.
- `Srgb`, `LinearSrgb`, `LinearPremul`, `DisplayP3` and conversions,
  including Oklab.
- `Easing`, `CubicBezier` and `Spring` for animation.
- Pixel snapping (`PixelSnap`, `snap_device`, `snap_stroke_center`).
- Checks for degenerate and non-finite geometry (`classify_rect`,
  `classify_transform`).

## License

Licensed under either of [Apache License, Version 2.0](https://github.com/visoui/viso/blob/HEAD/LICENSE-APACHE) or [MIT license](https://github.com/visoui/viso/blob/HEAD/LICENSE-MIT) at your option.
