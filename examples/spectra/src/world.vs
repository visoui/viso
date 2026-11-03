// The zoomable world's data: points scattered by a hash, so the same world
// draws every time without storing it. Worked out in plain arithmetic: a
// view's function may call only so many natives.

export record Dot {
    id: I64
    x: F32
    y: F32
    r: F32
    tone: I64
}

export record Block {
    id: I64
    x: F32
    y: F32
    w: F32
    h: F32
    tone: I64
}

// A number in 0..1 from `i` and `salt`, the same for the same pair.
export fn hash(i: I64, salt: F64) -> F64 {
    let mut h = (i * 2654435761 + (salt * 97.0) as I64 * 40503 + 12345) % 4294967296
    h = (h ^ (h >> 15)) % 2147483648
    h = (h * 2246822519) % 4294967296
    h = (h ^ (h >> 13)) % 2147483648
    h = (h * 3266489917) % 4294967296
    h = h ^ (h >> 16)
    (h % 1048576) as F64 / 1048576.0
}

fn floor(v: F64) -> F64 {
    let t = v as I64 as F64
    if t > v { t - 1.0 } else { t }
}

// The sine of `x`, to four decimals: folded into a quarter turn, then a
// polynomial.
fn sin(x: F64) -> F64 {
    let tau = 6.283185307179586
    let mut a = x - floor(x / tau) * tau
    if a > 3.141592653589793 { a = a - tau }
    if a > 1.5707963267948966 { a = 3.141592653589793 - a }
    if a < -1.5707963267948966 { a = -3.141592653589793 - a }
    let a2 = a * a
    a * (1.0 - a2 / 6.0 * (1.0 - a2 / 20.0 * (1.0 - a2 / 42.0)))
}

fn cos(x: F64) -> F64 {
    sin(x + 1.5707963267948966)
}

// Stars along the galaxy's two arms, thicker and brighter toward the core,
// and a sprinkle across the whole sky.
export fn galaxy() -> List<Dot> {
    let mut out: List<Dot> = []
    for i in 0..360 {
        let arm = i % 2
        let t = hash(i, 1.0)
        let spread = (hash(i, 2.0) - 0.5) * (0.35 + t * 0.9)
        let a = arm as F64 * 3.14159 + t * 5.2 + spread
        let rad = 18.0 + t * 300.0 + (hash(i, 3.0) - 0.5) * 30.0
        let x = 450.0 + cos(a) * rad * 1.25
        let y = 340.0 + sin(a) * rad * 0.82
        let r = 0.6 + (1.0 - t) * 1.6 * hash(i, 4.0) + 0.3
        out.push(Dot { id: i, x: x as F32, y: y as F32, r: r as F32, tone: (i * 7) % 5 })
    }
    for i in 0..160 {
        let x = hash(i, 11.0) * 900.0
        let y = hash(i, 12.0) * 680.0
        let r = 0.4 + hash(i, 13.0) * 0.9
        out.push(Dot { id: 1000 + i, x: x as F32, y: y as F32, r: r as F32, tone: 5 })
    }
    out
}

// Rocks of the asteroid belt, on a ring round the star system's middle.
export fn belt() -> List<Dot> {
    let mut out: List<Dot> = []
    for i in 0..240 {
        let a = hash(i, 21.0) * 6.28318
        let rad = 238.0 + (hash(i, 22.0) - 0.5) * 26.0
        let x = 180.0 + cos(a) * rad * 1.3
        let y = 340.0 + sin(a) * rad * 0.5
        out.push(Dot { id: i, x: x as F32, y: y as F32, r: (0.5 + hash(i, 23.0) * 1.6) as F32, tone: i % 3 })
    }
    out
}

// The city's blocks: a grid of streets round a plaza in the middle, each
// block split into buildings of a few heights.
export fn city() -> List<Block> {
    let mut out: List<Block> = []
    let mut id = 0
    for gy in 0..9 {
        for gx in 0..12 {
            let cx = gx - 6
            let cy = gy - 4
            let plaza = cx >= -1 && cx <= 0 && cy >= -1 && cy <= 0
            if !plaza {
                let bx = 450.0 + cx as F64 * 74.0 + 6.0
                let by = 340.0 + cy as F64 * 74.0 - 31.0
                for k in 0..4 {
                    let sx = (k % 2) as F64
                    let sy = (k / 2) as F64
                    let h = hash(id, 31.0)
                    if h > 0.12 {
                        out.push(Block {
                            id: id
                            x: (bx + sx * 31.0) as F32
                            y: (by + sy * 31.0) as F32
                            w: 28.0
                            h: 28.0
                            tone: floor(h * 4.0) as I64
                        })
                    }
                    id += 1
                }
            }
        }
    }
    out
}
