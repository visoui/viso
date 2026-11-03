// Shader art: brushes written in `.vs`, each painting its box from `uv` and
// the window's clock, their knobs bound to sliders through states.

import viso::math::{Vec2F32, round}
import parts::{Knob}

// A psychedelic grove: glowing mushrooms breathing light in cycling hues,
// spores drifting up through a rippling sky. `pulse` is how fast they
// breathe, `hue` turns the palette, `spores` how thick the air is, `glow`
// how bright it all burns.
shader Grove {
    instance pulse: F32
    instance hue: F32
    instance spores: F32
    instance glow: F32

    // A number in 0..1 from `p`, by arithmetic alone: no sine to pay for.
    fn hash(p: Vec2F32) -> F32 {
        let mut q = fract(Vec3F32(p.x, p.y, p.x) * 0.1031)
        let k = dot(q, Vec3F32(q.y, q.z, q.x) + Vec3F32(33.33, 33.33, 33.33))
        q = q + Vec3F32(k, k, k)
        return fract((q.x + q.y) * q.z)
    }

    fn noise(p: Vec2F32) -> F32 {
        let i = floor(p)
        let f = fract(p)
        let u = f * f * (Vec2F32(3.0, 3.0) - f * 2.0)
        let a = hash(i)
        let b = hash(i + Vec2F32(1.0, 0.0))
        let c = hash(i + Vec2F32(0.0, 1.0))
        let d = hash(i + Vec2F32(1.0, 1.0))
        return mix(mix(a, b, u.x), mix(c, d, u.x), u.y)
    }

    // A hue in 0..1 as a saturated color.
    fn spectrum(h: F32) -> Vec3F32 {
        let k = fract(Vec3F32(h, h, h) + Vec3F32(0.0, 0.6666667, 0.3333333)) * 6.0 - Vec3F32(3.0, 3.0, 3.0)
        return clamp(abs(k) - Vec3F32(1.0, 1.0, 1.0), Vec3F32(0.0, 0.0, 0.0), Vec3F32(1.0, 1.0, 1.0))
    }

    // Distance to a mushroom standing at `x` on the ground, `h` tall, its
    // cap `r` wide: a dome over a slender, leaning stem.
    fn mushroom(p: Vec2F32, x: F32, h: F32, r: F32, lean: F32) -> F32 {
        let q = p - Vec2F32(x + lean * p.y * p.y, 0.0)
        let stem_w = 0.022 + 0.012 * (1.0 - q.y / h)
        let sx = abs(q.x) - stem_w
        let sy = abs(q.y - h * 0.5) - h * 0.5
        let stem = length(max(Vec2F32(sx, sy), Vec2F32(0.0, 0.0))) + min(max(sx, sy), 0.0)
        let c = (q - Vec2F32(0.0, h)) / Vec2F32(r, r * 0.62)
        let dome = (length(c) - 1.0) * r * 0.62
        let cap = max(dome, (h - 0.012) - q.y)
        return min(stem, cap)
    }

    fragment () -> ColorLinear {
        let aspect = rect_size.x / rect_size.y
        let p = Vec2F32((uv.x - 0.5) * aspect, 1.0 - uv.y)
        let t = time

        // The sky: slow rings of color rolling out from behind the grove.
        let ring = length(p - Vec2F32(0.0, 0.25))
        let swirl = sin(ring * 14.0 - t * 1.2 + noise(p * 3.0 + Vec2F32(t * 0.1, 0.0)) * 3.0)
        let mut col = Vec3F32(0.02, 0.0, 0.05) + spectrum(hue + ring * 0.35 - t * 0.03) * (0.06 + 0.05 * swirl)
        col = col + Vec3F32(0.05, 0.0, 0.09) * (1.0 - p.y)

        // Rolling ground with a little fog over it.
        let ground = 0.12 + 0.05 * sin(p.x * 3.1 + 1.3) + 0.03 * noise(Vec2F32(p.x * 6.0, 0.0))
        let fog = exp(-max(p.y - ground, 0.0) * 9.0)
        col = col + spectrum(hue + 0.55) * fog * 0.12

        // Mushrooms, each breathing light in its own time and hue.
        let mut ink = 1.0
        // Each mushroom's place, height, cap and lean come from sequences
        // of plain arithmetic, the same at every pixel and cheap to repeat.
        for i in 0..7 {
            let fi = i as F32
            let x = (fi - 3.0) * 0.27 * aspect * 0.42 + 0.05 * (fract(fi * 0.6180340 + 0.3) * 2.0 - 1.0)
            let h = 0.30 + 0.22 * fract(fi * 0.7548777 + 0.43)
            let r = 0.07 + 0.06 * fract(fi * 0.5698403 + 0.17)
            let base = 0.12 + 0.05 * sin(x * 3.1 + 1.3)
            let breath = 0.55 + 0.45 * sin(t * pulse * (0.8 + 0.3 * fi / 7.0) + fi * 1.9)
            let tint = spectrum(hue + fi * 0.13 + t * 0.05)
            let d = mushroom(p - Vec2F32(0.0, base), x, h, r, 0.25 * (fract(fi * 0.3819660 + 0.6) * 2.0 - 1.0))
            // Its body and spotted cap, only where it covers the pixel.
            if d < 0.004 {
                let cp = (p - Vec2F32(x, base + h)) * 28.0
                let spot = smoothstep(0.32, 0.22, length(fract(cp + Vec2F32(fi, fi * 0.5)) - Vec2F32(0.5, 0.5)))
                let inside = smoothstep(0.004, -0.004, d)
                let body = mix(tint * 0.35, tint * 1.6 + Vec3F32(0.35, 0.35, 0.35), smoothstep(base + h - 0.02, base + h + r * 0.5, p.y))
                let spotted = mix(body, Vec3F32(1.4, 1.3, 1.2), spot * step(base + h, p.y) * 0.85)
                col = mix(col, spotted * (0.4 + 0.8 * breath), inside)
            }
            col = col + tint * glow * breath * (0.012 / (0.012 + max(d, 0.0) * 6.0)) * 0.35
            ink = min(ink, d)
        }

        // The ground over the stems' roots.
        let soil = smoothstep(ground + 0.004, ground - 0.004, p.y)
        col = mix(col, Vec3F32(0.015, 0.005, 0.03) + spectrum(hue + 0.7) * 0.03 * noise(p * 40.0), soil)

        // Spores rising, swaying, flickering.
        // Each spore's place is a low-discrepancy sequence, and its light,
        // faded to nothing by a reach, is worked out only near it.
        for j in 0..48 {
            let fj = j as F32
            if fj >= spores {
                break
            }
            let sx = (fract(fj * 0.7548777 + 0.21) - 0.5) * aspect
            let rise = 0.04 + 0.08 * fract(fj * 0.5698403 + 0.37)
            let sy = fract(fract(fj * 0.6180340 + 0.11) + t * rise) * 1.15 - 0.05
            let at = Vec2F32(sx + 0.04 * sin(t * 1.3 + fj), sy)
            let d2 = dot(p - at, p - at)
            if d2 < 0.03 {
                let flick = 0.5 + 0.5 * sin(t * 6.0 + fj * 3.3)
                let fade = 1.0 - d2 / 0.03
                let k = 0.00035 / (0.00035 + d2 * 0.9) * fade * fade
                col = col + spectrum(hue + fj * 0.07 - t * 0.1) * k * glow * (0.4 + 0.6 * flick)
            }
        }

        // Vignette, then a soft tone map.
        let v = 1.0 - 0.55 * dot(uv - Vec2F32(0.5, 0.5), uv - Vec2F32(0.5, 0.5)) * 2.0
        let c = col * v
        let mapped = Vec3F32(1.0, 1.0, 1.0) - exp(-c * 1.6)
        return ColorLinear(mapped.x, mapped.y, mapped.z, 1.0)
    }
}

// Plasma: interfering sine fields through a cosine palette.
shader Plasma {
    instance scale: F32
    instance speed: F32

    fragment () -> ColorLinear {
        let aspect = rect_size.x / rect_size.y
        let p = Vec2F32((uv.x - 0.5) * aspect, uv.y - 0.5) * scale
        let t = time * speed
        let v = sin(p.x + t) + sin((p.y + t) * 0.5) + sin((p.x + p.y + t) * 0.5)
            + sin(length(p + Vec2F32(sin(t * 0.33) * 3.0, cos(t * 0.5) * 3.0)) + t)
        let s = v * 0.5
        let c = Vec3F32(0.5, 0.5, 0.5) + Vec3F32(0.5, 0.5, 0.5) * cos(Vec3F32(6.2831855, 6.2831855, 6.2831855) * (Vec3F32(s, s, s) * 0.25 + Vec3F32(0.0, 0.33, 0.67) + Vec3F32(t * 0.05, t * 0.05, t * 0.05)))
        let lin = c * c
        return ColorLinear(lin.x, lin.y, lin.z, 1.0)
    }
}

// A flow field: fractal noise warped by itself, streaming across the box.
// `warp` is how far it folds, `detail` how many octaves it reaches.
shader Flow {
    instance warp: F32
    instance detail: F32

    // A number in 0..1 from `p`, by arithmetic alone: no sine to pay for.
    fn hash(p: Vec2F32) -> F32 {
        let mut q = fract(Vec3F32(p.x, p.y, p.x) * 0.1031)
        let k = dot(q, Vec3F32(q.y, q.z, q.x) + Vec3F32(33.33, 33.33, 33.33))
        q = q + Vec3F32(k, k, k)
        return fract((q.x + q.y) * q.z)
    }

    fn noise(p: Vec2F32) -> F32 {
        let i = floor(p)
        let f = fract(p)
        let u = f * f * (Vec2F32(3.0, 3.0) - f * 2.0)
        return mix(mix(hash(i), hash(i + Vec2F32(1.0, 0.0)), u.x), mix(hash(i + Vec2F32(0.0, 1.0)), hash(i + Vec2F32(1.0, 1.0)), u.x), u.y)
    }

    fn fbm(p: Vec2F32, octaves: F32) -> F32 {
        let mut sum = 0.0
        let mut amp = 0.5
        let mut q = p
        for o in 0..7 {
            if (o as F32) >= octaves {
                break
            }
            sum += amp * noise(q)
            q = Vec2F32(q.x * 1.6 + q.y * 1.2, q.y * 1.6 - q.x * 1.2)
            amp *= 0.5
        }
        return sum
    }

    fragment () -> ColorLinear {
        let aspect = rect_size.x / rect_size.y
        let p = Vec2F32(uv.x * aspect, uv.y) * 3.0
        let t = time * 0.15
        let q = Vec2F32(fbm(p + Vec2F32(0.0, t), detail), fbm(p + Vec2F32(5.2, 1.3 - t), detail))
        let r = Vec2F32(fbm(p + q * warp + Vec2F32(1.7 - t, 9.2), detail), fbm(p + q * warp + Vec2F32(8.3, 2.8 + t), detail))
        let f = fbm(p + r * warp, detail)
        let mut col = mix(Vec3F32(0.02, 0.05, 0.12), Vec3F32(0.1, 0.55, 0.75), clamp(f * f * 2.5, 0.0, 1.0))
        col = mix(col, Vec3F32(0.9, 0.35, 0.65), clamp(length(q) * 0.6, 0.0, 1.0) * 0.55)
        col = mix(col, Vec3F32(1.0, 0.9, 0.6), clamp(r.x * r.x * 0.9, 0.0, 1.0) * 0.4)
        let c = col * (0.6 + f * 0.9)
        return ColorLinear(c.x * c.x, c.y * c.y, c.z * c.z, 1.0)
    }
}

// The Mandelbrot set, diving into the seahorse valley and surfacing again:
// `depth` is how far in it goes (powers of ten), `speed` how fast.
shader Fractal {
    instance depth: F32
    instance speed: F32

    fragment () -> ColorLinear {
        let aspect = rect_size.x / rect_size.y
        let phase = 0.5 - 0.5 * cos(time * speed * 0.2)
        let zoom = pow(10.0, phase * depth)
        let center = Vec2F32(-0.7436439, 0.1318259)
        let c = center + Vec2F32((uv.x - 0.5) * aspect, uv.y - 0.5) * (2.6 / zoom)
        let mut z = Vec2F32(0.0, 0.0)
        let mut n = 0.0
        let mut escaped = 0.0
        // Deeper in, the boundary needs more steps to resolve; near the top a
        // hundred and fifty do.
        let steps = 150.0 + 50.0 * phase * depth
        for i in 0..400 {
            if n >= steps {
                break
            }
            z = Vec2F32(z.x * z.x - z.y * z.y, 2.0 * z.x * z.y) + c
            if dot(z, z) > 256.0 {
                escaped = 1.0
                break
            }
            n += 1.0
        }
        if escaped == 0.0 {
            return ColorLinear(0.0, 0.0, 0.0, 1.0)
        }
        let smooth = n - log2(log2(dot(z, z))) + 4.0
        let s = smooth * 0.035 + time * 0.02
        let col = Vec3F32(0.5, 0.5, 0.5) + Vec3F32(0.5, 0.5, 0.5) * cos(Vec3F32(6.2831855, 6.2831855, 6.2831855) * (Vec3F32(s, s, s) + Vec3F32(0.0, 0.1, 0.2)))
        let lin = col * col
        return ColorLinear(lin.x, lin.y, lin.z, 1.0)
    }
}

@derive(Eq, StableKey)
enum Art {
    grove
    plasma
    flow
    fractal
}

fn arts() -> List<Art> {
    [Art::grove, Art::plasma, Art::flow, Art::fractal]
}

fn art_name(a: Art) -> String {
    match a {
        Art::grove => "Toxic grove"
        Art::plasma => "Plasma"
        Art::flow => "Flow field"
        Art::fractal => "Mandelbrot dive"
    }
}

fn art_blurb(a: Art) -> String {
    match a {
        Art::grove => "Signed-distance mushrooms breathing light in cycling hues, spores drifting through a rippling sky."
        Art::plasma => "Four interfering sine fields through a cosine palette."
        Art::flow => "Fractal noise folded through itself twice, streaming like ink in water."
        Art::fractal => "Up to 400 iterations a pixel, smooth escape-time colour, diving 10⁵× into the seahorse valley."
    }
}

// `v` to two decimals.
export component ShaderPage {
    state art: Art = Art::grove
    state pulse: F32 = 2.0
    state hue: F32 = 0.0
    state spores: F32 = 28.0
    state glow: F32 = 1.0
    state scale: F32 = 6.0
    state speed: F32 = 1.0
    state warp: F32 = 4.0
    state detail: F32 = 5.0
    state depth: F32 = 5.0
    state dive: F32 = 1.0

    view {
        Row {
            width: fill
            height: fill
            Stack {
                width: fill
                height: fill
                match art {
                    Art::grove => {
                        ShaderView {
                            shader: Grove { pulse: pulse, hue: hue, spores: spores, glow: glow }
                            width: fill
                            height: fill
                            semantics.label: "Toxic grove"
                        }
                    }
                    Art::plasma => {
                        ShaderView { shader: Plasma { scale: scale, speed: speed }; width: fill; height: fill; semantics.label: "Plasma" }
                    }
                    Art::flow => {
                        ShaderView { shader: Flow { warp: warp, detail: detail }; width: fill; height: fill; semantics.label: "Flow field" }
                    }
                    Art::fractal => {
                        ShaderView { shader: Fractal { depth: depth, speed: dive }; width: fill; height: fill; semantics.label: "Mandelbrot dive" }
                    }
                }
                Column {
                    stack.align: Option::Some(Alignment2D::bottom_start)
                    margin: 20dp
                    width: 320dp
                    padding: 18dp
                    gap: 12dp
                    corner_radius: 18dp
                    // Solid rather than frosted: a backdrop draws the art
                    // under it a second time each frame to blur it.
                    background: #0a0c16d8
                    border: Border { width: 1dp, color: #ffffff1c }
                    Text(art_name(art)) { font_size: 18sp; font_weight: FontWeight::semibold; color: #f2f4fa }
                    Text(art_blurb(art)) { width: fill; soft_wrap: true; font_size: 12sp; color: #aab2c4 }
                    match art {
                        Art::grove => {
                            Knob { name: "Pulse"; value: pulse; min: 0.0; max: 8.0; on changed(e) { pulse = e.value } }
                            Knob { name: "Hue"; value: hue; min: 0.0; max: 1.0; on changed(e) { hue = e.value } }
                            Knob { name: "Spores"; value: spores; min: 0.0; max: 48.0; on changed(e) { spores = e.value } }
                            Knob { name: "Glow"; value: glow; min: 0.0; max: 3.0; on changed(e) { glow = e.value } }
                        }
                        Art::plasma => {
                            Knob { name: "Scale"; value: scale; min: 1.0; max: 20.0; on changed(e) { scale = e.value } }
                            Knob { name: "Speed"; value: speed; min: 0.0; max: 4.0; on changed(e) { speed = e.value } }
                        }
                        Art::flow => {
                            Knob { name: "Warp"; value: warp; min: 0.0; max: 8.0; on changed(e) { warp = e.value } }
                            Knob { name: "Detail"; value: detail; min: 1.0; max: 7.0; on changed(e) { detail = e.value } }
                        }
                        Art::fractal => {
                            Knob { name: "Depth (powers of ten)"; value: depth; min: 0.0; max: 5.5; on changed(e) { depth = e.value } }
                            Knob { name: "Dive speed"; value: dive; min: 0.0; max: 3.0; on changed(e) { dive = e.value } }
                        }
                    }
                }
            }
            Column {
                width: 168dp
                height: fill
                padding: 12dp
                gap: 12dp
                background: #07080e
                border: Border { width: 1dp, color: #ffffff10 }
                for a in arts() key a {
                    Column {
                        width: fill
                        gap: 6dp
                        focusable: true
                        cursor: Cursor::pointer
                        semantics.role: Role::tab
                        semantics.label: art_name(a)
                        on click { art = a }
                        Stack {
                            width: fill
                            height: 96dp
                            corner_radius: 12dp
                            clip: true
                            border: Border { width: if art == a { 2dp } else { 1dp }, color: if art == a { #8ab4ff } else { #ffffff20 } }
                            match a {
                                Art::grove => { ShaderView { shader: Grove { pulse: 2.0, hue: 0.0, spores: 24.0, glow: 1.0 }; width: fill; height: fill } }
                                Art::plasma => { ShaderView { shader: Plasma { scale: 6.0, speed: 1.0 }; width: fill; height: fill } }
                                Art::flow => { ShaderView { shader: Flow { warp: 4.0, detail: 4.0 }; width: fill; height: fill } }
                                Art::fractal => { ShaderView { shader: Fractal { depth: 3.0, speed: 1.0 }; width: fill; height: fill } }
                            }
                        }
                        Text(art_name(a)) { font_size: 12sp; color: if art == a { #e8ecf4 } else { #8a93a6 } }
                    }
                }
            }
        }
    }
}
