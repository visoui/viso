// The 2D signed-distance library every shader may call without declaring:
// distances are negative inside, in the units of `p`.
shader Sdf2d {
    fn sdf_circle(p: Vec2F32, centre: Vec2F32, radius: F32) -> F32 {
        return length(p - centre) - radius;
    }

    fn sdf_ellipse(p: Vec2F32, centre: Vec2F32, radii: Vec2F32) -> F32 {
        let q = (p - centre) / radii;
        let k = length(q);
        let g = length(q / radii);
        return k * (k - 1.0) / max(g, 0.000001);
    }

    fn sdf_box(p: Vec2F32, centre: Vec2F32, half: Vec2F32, radius: F32) -> F32 {
        let r = min(radius, min(half.x, half.y));
        let q = abs(p - centre) - half + Vec2F32(r, r);
        return length(max(q, Vec2F32(0.0, 0.0))) + min(max(q.x, q.y), 0.0) - r;
    }

    fn sdf_box_corners(p: Vec2F32, centre: Vec2F32, half: Vec2F32, radii: Vec4F32) -> F32 {
        let d = p - centre;
        let mut r = radii.x;
        if d.x > 0.0 && d.y < 0.0 { r = radii.y; }
        if d.x > 0.0 && d.y >= 0.0 { r = radii.z; }
        if d.x <= 0.0 && d.y >= 0.0 { r = radii.w; }
        r = min(r, min(half.x, half.y));
        let q = abs(d) - half + Vec2F32(r, r);
        return length(max(q, Vec2F32(0.0, 0.0))) + min(max(q.x, q.y), 0.0) - r;
    }

    fn sdf_segment(p: Vec2F32, a: Vec2F32, b: Vec2F32) -> F32 {
        let pa = p - a;
        let ba = b - a;
        let h = clamp(dot(pa, ba) / max(dot(ba, ba), 0.000001), 0.0, 1.0);
        return length(pa - ba * h);
    }

    fn sdf_capsule(p: Vec2F32, a: Vec2F32, b: Vec2F32, radius: F32) -> F32 {
        return sdf_segment(p, a, b) - radius;
    }

    fn sdf_triangle(p: Vec2F32, a: Vec2F32, b: Vec2F32, c: Vec2F32) -> F32 {
        let e0 = b - a;
        let e1 = c - b;
        let e2 = a - c;
        let v0 = p - a;
        let v1 = p - b;
        let v2 = p - c;
        let pq0 = v0 - e0 * clamp(dot(v0, e0) / dot(e0, e0), 0.0, 1.0);
        let pq1 = v1 - e1 * clamp(dot(v1, e1) / dot(e1, e1), 0.0, 1.0);
        let pq2 = v2 - e2 * clamp(dot(v2, e2) / dot(e2, e2), 0.0, 1.0);
        let s = sign(e0.x * e2.y - e0.y * e2.x);
        let d0 = Vec2F32(dot(pq0, pq0), s * (v0.x * e0.y - v0.y * e0.x));
        let d1 = Vec2F32(dot(pq1, pq1), s * (v1.x * e1.y - v1.y * e1.x));
        let d2 = Vec2F32(dot(pq2, pq2), s * (v2.x * e2.y - v2.y * e2.x));
        let d = min(min(d0, d1), d2);
        return -sqrt(d.x) * sign(d.y);
    }

    fn sdf_hexagon(p: Vec2F32, centre: Vec2F32, radius: F32) -> F32 {
        let k = Vec3F32(-0.8660254, 0.5, 0.57735027);
        let mut q = abs(p - centre);
        q = q - Vec2F32(k.x, k.y) * (2.0 * min(dot(Vec2F32(k.x, k.y), q), 0.0));
        q = q - Vec2F32(clamp(q.x, -k.z * radius, k.z * radius), radius);
        return length(q) * sign(q.y);
    }

    fn sdf_star(p: Vec2F32, centre: Vec2F32, radius: F32, points: F32, inner: F32) -> F32 {
        let q = p - centre;
        let sector = 6.2831855 / points;
        let a = atan2(q.x, -q.y);
        let f = a - sector * floor(a / sector + 0.5);
        let d = length(q);
        let r = Vec2F32(sin(f), cos(f)) * d;
        let tip = Vec2F32(0.0, radius);
        let valley = Vec2F32(sin(sector * 0.5), cos(sector * 0.5)) * (radius * inner);
        let rx = Vec2F32(abs(r.x), r.y);
        let edge = sdf_segment(rx, tip, valley);
        let side = (valley.x - tip.x) * (rx.y - tip.y) - (valley.y - tip.y) * (rx.x - tip.x);
        return edge * sign(side);
    }

    fn sdf_arc(p: Vec2F32, centre: Vec2F32, radius: F32, from: F32, to: F32, width: F32) -> F32 {
        let q = p - centre;
        let mid = (from + to) * 0.5;
        let half = abs(to - from) * 0.5;
        let c = cos(-mid);
        let s = sin(-mid);
        let r = Vec2F32(q.x * c - q.y * s, q.x * s + q.y * c);
        let a = abs(atan2(r.y, r.x));
        if a <= half {
            return abs(length(q) - radius) - width * 0.5;
        }
        let end = Vec2F32(cos(half), sin(half)) * radius;
        let ra = Vec2F32(r.x, abs(r.y));
        return length(ra - end) - width * 0.5;
    }

    fn sdf_bezier(p: Vec2F32, a: Vec2F32, b: Vec2F32, c: Vec2F32) -> F32 {
        let ab = b - a;
        let bc = a - b * 2.0 + c;
        let ap = a - p;
        let kk = 1.0 / max(dot(bc, bc), 0.0000001);
        let kx = kk * dot(ab, bc);
        let ky = kk * (2.0 * dot(ab, ab) + dot(ap, bc)) / 3.0;
        let kz = kk * dot(ap, ab);
        let pp = ky - kx * kx;
        let pp3 = pp * pp * pp;
        let q = kx * (2.0 * kx * kx - 3.0 * ky) + kz;
        let h = q * q + 4.0 * pp3;
        let mut res = 0.0;
        if h >= 0.0 {
            let hs = sqrt(h);
            let x = (Vec2F32(hs, -hs) - Vec2F32(q, q)) * 0.5;
            let uv = sign(x) * pow(abs(x), Vec2F32(0.33333334, 0.33333334));
            let t = clamp(uv.x + uv.y - kx, 0.0, 1.0);
            let qq = ap + (ab * 2.0 + bc * t) * t;
            res = dot(qq, qq);
        } else {
            let z = sqrt(-pp);
            let v = acos(clamp(q / (pp * z * 2.0), -1.0, 1.0)) / 3.0;
            let m = cos(v);
            let n = sin(v) * 1.7320508;
            let t0 = clamp((m + m) * z - kx, 0.0, 1.0);
            let t1 = clamp((-n - m) * z - kx, 0.0, 1.0);
            let q0 = ap + (ab * 2.0 + bc * t0) * t0;
            let q1 = ap + (ab * 2.0 + bc * t1) * t1;
            res = min(dot(q0, q0), dot(q1, q1));
        }
        return sqrt(res);
    }

    // A path of edges: its state is the nearest edge's distance and the
    // winding about `p` of a ray towards +x. Start it, add each edge from
    // the end of the one before, and read it by the fill rule.
    fn sdf_path_start() -> Vec2F32 {
        return Vec2F32(1000000000.0, 0.0);
    }

    fn sdf_line_to(path: Vec2F32, p: Vec2F32, a: Vec2F32, b: Vec2F32) -> Vec2F32 {
        let cross = (b.x - a.x) * (p.y - a.y) - (p.x - a.x) * (b.y - a.y);
        let mut w = 0.0;
        if a.y <= p.y && b.y > p.y && cross > 0.0 { w = 1.0; }
        if b.y <= p.y && a.y > p.y && cross < 0.0 { w = -1.0; }
        return Vec2F32(min(path.x, sdf_segment(p, a, b)), path.y + w);
    }

    fn sdf_quad_to(path: Vec2F32, p: Vec2F32, a: Vec2F32, c: Vec2F32, b: Vec2F32) -> Vec2F32 {
        let qa = a.y - 2.0 * c.y + b.y;
        let qb = 2.0 * (c.y - a.y);
        let qc = a.y - p.y;
        let mut w = 0.0;
        let mut t0 = -1.0;
        let mut t1 = -1.0;
        if abs(qa) < 0.000001 {
            if abs(qb) > 0.000001 { t0 = -qc / qb; }
        } else {
            let disc = qb * qb - 4.0 * qa * qc;
            if disc >= 0.0 {
                let r = sqrt(disc);
                t0 = (-qb - r) / (2.0 * qa);
                t1 = (-qb + r) / (2.0 * qa);
            }
        }
        if t0 >= 0.0 && t0 < 1.0 {
            let s = 1.0 - t0;
            let x = s * s * a.x + 2.0 * s * t0 * c.x + t0 * t0 * b.x;
            let dy = 2.0 * qa * t0 + qb;
            if x > p.x && dy != 0.0 { w = w + sign(dy); }
        }
        if t1 >= 0.0 && t1 < 1.0 && t1 != t0 {
            let s = 1.0 - t1;
            let x = s * s * a.x + 2.0 * s * t1 * c.x + t1 * t1 * b.x;
            let dy = 2.0 * qa * t1 + qb;
            if x > p.x && dy != 0.0 { w = w + sign(dy); }
        }
        return Vec2F32(min(path.x, sdf_bezier(p, a, c, b)), path.y + w);
    }

    fn sdf_path_nonzero(path: Vec2F32) -> F32 {
        if abs(path.y) > 0.5 {
            return -path.x;
        }
        return path.x;
    }

    fn sdf_path_evenodd(path: Vec2F32) -> F32 {
        let n = abs(path.y);
        if n - 2.0 * floor(n * 0.5) > 0.5 {
            return -path.x;
        }
        return path.x;
    }

    fn sdf_union(a: F32, b: F32) -> F32 {
        return min(a, b);
    }

    fn sdf_intersect(a: F32, b: F32) -> F32 {
        return max(a, b);
    }

    fn sdf_subtract(a: F32, b: F32) -> F32 {
        return max(a, -b);
    }

    fn sdf_smooth_union(a: F32, b: F32, k: F32) -> F32 {
        let h = clamp(0.5 + 0.5 * (b - a) / max(k, 0.000001), 0.0, 1.0);
        return mix(b, a, h) - k * h * (1.0 - h);
    }

    fn sdf_smooth_subtract(a: F32, b: F32, k: F32) -> F32 {
        let h = clamp(0.5 - 0.5 * (a + b) / max(k, 0.000001), 0.0, 1.0);
        return mix(a, -b, h) + k * h * (1.0 - h);
    }

    fn sdf_smooth_intersect(a: F32, b: F32, k: F32) -> F32 {
        let h = clamp(0.5 - 0.5 * (b - a) / max(k, 0.000001), 0.0, 1.0);
        return mix(b, a, h) + k * h * (1.0 - h);
    }

    fn sdf_onion(d: F32, width: F32) -> F32 {
        return abs(d) - width * 0.5;
    }

    fn sdf_rotate(p: Vec2F32, centre: Vec2F32, angle: F32) -> Vec2F32 {
        let q = p - centre;
        let c = cos(angle);
        let s = sin(angle);
        return centre + Vec2F32(q.x * c + q.y * s, q.y * c - q.x * s);
    }

    fn sdf_repeat(p: Vec2F32, cell: Vec2F32) -> Vec2F32 {
        return p - cell * floor(p / cell + Vec2F32(0.5, 0.5));
    }

    fn sdf_cover(d: F32, aa: F32) -> F32 {
        return clamp(0.5 - d / max(aa, 0.000001), 0.0, 1.0);
    }

    fn sdf_fill(d: F32) -> F32 {
        return sdf_cover(d, fwidth(d));
    }

    fn sdf_stroke(d: F32, width: F32) -> F32 {
        return sdf_cover(abs(d) - width * 0.5, fwidth(d));
    }

    fn sdf_glow(d: F32, reach: F32) -> F32 {
        let t = max(d, 0.0) / max(reach, 0.000001);
        return exp(-t * t * 4.0);
    }

    fn sdf_soft(d: F32, blur: F32) -> F32 {
        return 1.0 - smoothstep(-blur, blur, d);
    }

    fn sdf_box_shadow(p: Vec2F32, centre: Vec2F32, half: Vec2F32, radius: F32, blur: F32) -> F32 {
        let sigma = max(blur * 0.5, 0.0001);
        let d = sdf_box(p, centre, half, radius);
        let x = d / (sigma * 1.4142135);
        let t = 1.0 / (1.0 + 0.3275911 * abs(x));
        let y = 1.0 - (((((1.0614054 * t - 1.4531521) * t) + 1.4214138) * t - 0.28449672) * t + 0.2548296) * t * exp(-x * x);
        return 0.5 - 0.5 * sign(x) * y;
    }

    fn sdf_over(below: Vec4F32, above: Vec4F32) -> Vec4F32 {
        return above + below * (1.0 - above.a);
    }

    fn sdf_paint(color: Vec4F32, coverage: F32) -> Vec4F32 {
        return Vec4F32(color.rgb * color.a, color.a) * coverage;
    }
}
