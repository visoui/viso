// A fault of the page's script, with the stable code the Rust VM reports
// for it.
const fault = (m, code = "E7105") => {
  const e = new Error("viso " + code + ": " + m);
  e.code = code;
  return e;
};
// The Rust VM's budget for one run of the script from the page:
// instructions, nested calls and bytes allocated, each a fault with the
// VM's code past its limit. The outermost call starts a fresh one, as does
// a task going on after an await.
const BUDGET = { fuel: 1 << 24, depth: 256, memory: 64 << 20 };
let fuel = BUDGET.fuel;
let depth = 0;
let memory = BUDGET.memory;
const LIM = {
  i8: [-128n, 127n], i16: [-32768n, 32767n], i32: [-2147483648n, 2147483647n],
  i64: [-(2n ** 63n), 2n ** 63n - 1n], u8: [0n, 255n], u16: [0n, 65535n],
  u32: [0n, 4294967295n], u64: [0n, 2n ** 64n - 1n],
};
const BITS = { i8: 8, i16: 16, i32: 32, i64: 64, u8: 8, u16: 16, u32: 32, u64: 64 };
const MAX_ITEMS = 1n << 20n;
const plain = (s) => {
  const at = s.indexOf("e");
  if (at < 0) return s;
  const neg = s[0] === "-";
  const [whole, part = ""] = s.slice(neg ? 1 : 0, at).split(".");
  const digits = whole + part;
  const point = whole.length + Number(s.slice(at + 1));
  const out = point <= 0 ? "0." + "0".repeat(-point) + digits
    : point >= digits.length ? digits + "0".repeat(point - digits.length)
    : digits.slice(0, point) + "." + digits.slice(point);
  return (neg ? "-" : "") + out;
};
const rec = (f) => ({ t: 0, f });
const bool = (b) => (b ? 1n : 0n);
const truth = (v) => v !== null && v !== 0n;
const $ = {
  enter() {
    if (depth++ === 0) {
      fuel = BUDGET.fuel;
      memory = BUDGET.memory;
    } else if (depth > BUDGET.depth) {
      throw fault("calls nest deeper than " + BUDGET.depth, "E7101");
    }
  },
  leave() {
    depth--;
  },
  f(n) {
    if ((fuel -= n) < 0) throw fault("the instruction budget ran out", "E7101");
  },
  mem(n) {
    if ((memory -= n) < 0) throw fault("the memory budget ran out", "E7102");
  },
  ck(t, v) {
    const l = LIM[t];
    if (v < l[0] || v > l[1]) throw fault("an integer overflowed", "E7103");
    return t === "u64" ? BigInt.asIntN(64, v) : v;
  },
  wr(t, v) {
    const b = BITS[t];
    const w = t[0] === "i" ? BigInt.asIntN(b, v) : BigInt.asUintN(b, v);
    return t === "u64" ? BigInt.asIntN(64, w) : w;
  },
  u: (v) => BigInt.asUintN(64, v),
  div(a, b) {
    if (b === 0n) throw fault("a division by zero", "E7103");
    return a / b;
  },
  rem(t, a, b) {
    if (b === 0n) throw fault("a division by zero", "E7103");
    $.ck(t, a / b);
    return a % b;
  },
  sh(t, b) {
    if (b < 0n || b >= BigInt(BITS[t])) throw fault("a shift out of range", "E7103");
    return b;
  },
  sat(t, x) {
    if (Number.isNaN(x)) return 0n;
    const l = LIM[t];
    let v = x === Infinity ? l[1] : x === -Infinity ? l[0] : BigInt(Math.trunc(x));
    if (v < l[0]) v = l[0];
    if (v > l[1]) v = l[1];
    return t === "u64" ? BigInt.asIntN(64, v) : v;
  },
  eq(a, b) {
    if (a === b) return true;
    if (a === null || b === null || typeof a !== "object" || typeof b !== "object") return false;
    const x = Array.isArray(a) ? a : a.f;
    const y = Array.isArray(b) ? b : b.f;
    if (Array.isArray(a) !== Array.isArray(b) || a.t !== b.t || x.length !== y.length) return false;
    for (let i = 0; i < x.length; i++) if (!$.eq(x[i], y[i])) return false;
    return true;
  },
  tag: (v) => (typeof v === "bigint" ? v : BigInt(v.t)),
  ix(l, i) {
    if (i < 0n || i >= BigInt(l.length)) throw fault("an index out of bounds", "E7104");
    return Number(i);
  },
  at: (l, i) => l[$.ix(l, i)],
  push(l, v) {
    const c = l.slice();
    c.push(v);
    return c;
  },
  insert(l, i, v) {
    if (i < 0n || i > BigInt(l.length)) throw fault("an index out of bounds", "E7104");
    const c = l.slice();
    c.splice(Number(i), 0, v);
    return c;
  },
  remove(l, i) {
    const c = l.slice();
    const [v] = c.splice($.ix(l, i), 1);
    return [c, v];
  },
  trunc: (l, n) => (n < BigInt(l.length) ? l.slice(0, n < 0n ? 0 : Number(n)) : l),
  set(v, path, to, at = 0) {
    if (at === path.length) return to;
    const [kind, key] = path[at];
    if (kind === 0) {
      const c = { t: v.t, f: v.f.slice() };
      c.f[key] = $.set(v.f[key], path, to, at + 1);
      return c;
    }
    const i = $.ix(v, key);
    const c = v.slice();
    c[i] = $.set(v[i], path, to, at + 1);
    return c;
  },
  bind: (f, c) => (...a) => f(...a, ...c),
  // `s` without the Unicode `White_Space` at either end, as `str::trim`
  // strips: U+0085 included, U+FEFF kept.
  trim(s) {
    const ws = (c) => (c >= 0x9 && c <= 0xd) || c === 0x20 || c === 0x85 || c === 0xa0
      || c === 0x1680 || (c >= 0x2000 && c <= 0x200a) || c === 0x2028 || c === 0x2029
      || c === 0x202f || c === 0x205f || c === 0x3000;
    let a = 0;
    let b = s.length;
    while (a < b && ws(s.charCodeAt(a))) a++;
    while (b > a && ws(s.charCodeAt(b - 1))) b--;
    return s.slice(a, b);
  },
  f64(x) {
    if (Number.isNaN(x)) return "NaN";
    if (x === Infinity) return "inf";
    if (x === -Infinity) return "-inf";
    if (Object.is(x, -0)) return "-0";
    return plain(String(x));
  },
  f32(x) {
    if (!Number.isFinite(x) || x === 0) return $.f64(x);
    for (let p = 1; p <= 9; p++) {
      const n = Number(x.toPrecision(p));
      if (Math.fround(n) === x) return plain(String(n));
    }
    return plain(String(x));
  },
  show(kind, v) {
    switch (kind) {
      case "bool": return v !== 0n ? "true" : "false";
      case "signed": return String(v);
      case "unsigned": return String(BigInt.asUintN(64, v));
      case "f32": return $.f32(v);
      case "f64": return $.f64(v);
      case "char": return String.fromCodePoint(Number(v));
      default: return v;
    }
  },
  key(v) {
    if (v === null) return "n";
    if (typeof v === "bigint") return "i" + v;
    if (typeof v === "string") return "s" + JSON.stringify(v);
    if (typeof v === "object" && !Array.isArray(v)) return "a" + v.t + "(" + v.f.map($.key).join(",") + ")";
    throw fault("a `for` key is a float, a list, a closure or a handle, which has no stable identity");
  },
  m: {
    sqrt: Math.sqrt, abs: Math.abs, floor: Math.floor,
    round: (x) => (x < 0 ? -Math.round(-x) : Math.round(x)),
    min: (a, b) => (Number.isNaN(a) ? b : Number.isNaN(b) ? a : Math.min(a, b)),
    max: (a, b) => (Number.isNaN(a) ? b : Number.isNaN(b) ? a : Math.max(a, b)),
    clamp(x, lo, hi) {
      if (!(lo <= hi)) throw fault("the range " + lo + "..=" + hi + " is empty");
      return Math.min(Math.max(x, lo), hi);
    },
    sin: Math.sin, cos: Math.cos, tan: Math.tan, atan: Math.atan, atan2: Math.atan2,
    exp: Math.exp, log: Math.log, pow: Math.pow, hypot: Math.hypot,
  },
  // `viso::text::parse_int`: a whole decimal number within `I64`, else none.
  int(t) {
    if (!/^[+-]?[0-9]+$/.test(t)) return null;
    const v = BigInt(t);
    return v === BigInt.asIntN(64, v) ? v : null;
  },
  // `viso::shell`'s badge on an installed app's icon, where the browser
  // badges: a count, or a label, which shows as its number or a plain mark;
  // zero and an empty label clear it.
  badge(v) {
    const n = navigator;
    if (!n.setAppBadge) return null;
    const count = typeof v === "bigint" ? v : /^[0-9]+$/.test(v) ? BigInt(v) : null;
    const shown = count === null ? (v === "" ? n.clearAppBadge() : n.setAppBadge())
      : count > 0n ? n.setAppBadge(Number(count)) : n.clearAppBadge();
    shown.catch(() => {});
    return null;
  },
  // `viso::url`: a URL's parts, split and decoded as the native does.
  url: {
    parts(u) {
      u = u.trim();
      let at = u.indexOf("#");
      const fragment = at < 0 ? "" : u.slice(at + 1);
      if (at >= 0) u = u.slice(0, at);
      at = u.indexOf("?");
      const query = at < 0 ? "" : u.slice(at + 1);
      if (at >= 0) u = u.slice(0, at);
      let scheme = "";
      at = u.indexOf(":");
      if (at >= 0 && /^[A-Za-z][A-Za-z0-9+.-]*$/.test(u.slice(0, at))) {
        scheme = u.slice(0, at);
        u = u.slice(at + 1);
      }
      let authority = "";
      if (u.startsWith("//")) {
        u = u.slice(2);
        at = u.indexOf("/");
        authority = at < 0 ? u : u.slice(0, at);
        u = at < 0 ? "" : u.slice(at);
      }
      return { scheme, authority, path: u, query, fragment };
    },
    decode(text, query) {
      const bytes = [];
      const utf8 = new TextEncoder().encode(text);
      const hex = (b) => (b >= 48 && b <= 57 ? b - 48 : b >= 65 && b <= 70 ? b - 55 : b >= 97 && b <= 102 ? b - 87 : -1);
      for (let i = 0; i < utf8.length; i++) {
        const b = utf8[i];
        if (b === 37 && i + 2 < utf8.length && hex(utf8[i + 1]) >= 0 && hex(utf8[i + 2]) >= 0) {
          bytes.push(hex(utf8[i + 1]) * 16 + hex(utf8[i + 2]));
          i += 2;
        } else bytes.push(query && b === 43 ? 32 : b);
      }
      return new TextDecoder().decode(new Uint8Array(bytes));
    },
    scheme: (u) => $.url.parts(u).scheme.toLowerCase(),
    host(u) {
      let h = $.url.parts(u).authority;
      const user = h.lastIndexOf("@");
      if (user >= 0) h = h.slice(user + 1);
      if (h.startsWith("[")) {
        const end = h.indexOf("]");
        if (end >= 0) h = h.slice(0, end + 1);
      } else {
        const colon = h.lastIndexOf(":");
        if (colon > 0 && /^[0-9]*$/.test(h.slice(colon + 1))) h = h.slice(0, colon);
      }
      return $.url.decode(h, false).toLowerCase();
    },
    path: (u) => $.url.parts(u).path.split("/").filter((s) => s !== "").map((s) => $.url.decode(s, false)),
    query(u, name) {
      for (const pair of $.url.parts(u).query.split("&")) {
        if (pair === "") continue;
        const eq = pair.indexOf("=");
        const key = eq < 0 ? pair : pair.slice(0, eq);
        if ($.url.decode(key, true) === name) return $.url.decode(eq < 0 ? "" : pair.slice(eq + 1), true);
      }
      return null;
    },
    fragment: (u) => $.url.decode($.url.parts(u).fragment, false),
  },
  // `viso::color`: a `Color` packed as the native packs it, an sRGB one as
  // its hex and one past sRGB as binary16 linear channels under bit 62.
  c: {
    pack(r, g, b, a) {
      const A = BigInt(Math.round(Math.min(Math.max(a, 0), 1) * 255));
      const within = (c) => c >= -0.0005 && c <= 1.0005;
      if (within(r) && within(g) && within(b)) {
        const enc = (c) => {
          c = Math.min(Math.max(c, 0), 1);
          return BigInt(Math.round((c <= 0.0031308 ? c * 12.92 : 1.055 * c ** (1 / 2.4) - 0.055) * 255));
        };
        return (enc(r) << 24n) | (enc(g) << 16n) | (enc(b) << 8n) | A;
      }
      const f = new Float32Array(1), u = new Uint32Array(f.buffer);
      const half = (v) => {
        f[0] = v;
        const bits = u[0], sign = (bits >>> 16) & 0x8000, e = ((bits >>> 23) & 255) - 112, m = bits & 0x7fffff;
        if (Number.isNaN(v)) return 0x7e00n;
        if (e >= 31) return BigInt(sign | 0x7bff);
        if (e <= 0) {
          if (e < -10) return BigInt(sign);
          const shift = 14 - e;
          return BigInt(sign | (((m | 0x800000) + (1 << (shift - 1))) >>> shift));
        }
        return BigInt(sign | Math.min(((e << 10) | (m >>> 13)) + ((m >>> 12) & 1), 0x7bff));
      };
      return (1n << 62n) | (A << 48n) | (half(b) << 32n) | (half(g) << 16n) | half(r);
    },
    // The linear channels and alpha a packed color holds.
    open(v) {
      if (BigInt.asUintN(64, v) & (1n << 62n)) {
        const h = (s) => {
          const x = Number(BigInt.asUintN(16, v >> s)), e = (x >> 10) & 31, m = x & 1023;
          return (x & 32768 ? -1 : 1) * (e === 0 ? m * 2 ** -24 : (1 + m / 1024) * 2 ** (e - 15));
        };
        return [h(0n), h(16n), h(32n), Number(BigInt.asUintN(8, v >> 48n)) / 255];
      }
      const n = Number(BigInt.asUintN(32, v));
      const dec = (b) => { const c = b / 255; return c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4; };
      return [dec(n >>> 24), dec((n >>> 16) & 255), dec((n >>> 8) & 255), (n & 255) / 255];
    },
    p3(r, g, b) {
      const l = (c) => (c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4);
      const [R, G, B] = [l(r), l(g), l(b)];
      return $.c.pack(1.2249402 * R - 0.22494018 * G, -0.042056955 * R + 1.042057 * G,
        -0.019637555 * R - 0.07863604 * G + 1.0982736 * B, 1);
    },
    oklch(L, C, H) {
      const h = (H * Math.PI) / 180, a = C * Math.cos(h), b = C * Math.sin(h);
      const l = (L + 0.3963377774 * a + 0.2158037573 * b) ** 3;
      const m = (L - 0.1055613458 * a - 0.0638541728 * b) ** 3;
      const s = (L - 0.0894841775 * a - 1.291485548 * b) ** 3;
      return $.c.pack(4.0767416621 * l - 3.3077115913 * m + 0.2309699292 * s,
        -1.2684380046 * l + 2.6097574011 * m - 0.3413193965 * s,
        -0.0041960863 * l - 0.7034186147 * m + 1.707614701 * s, 1);
    },
    linear: (r, g, b) => $.c.pack(r, g, b, 1),
    alpha(c, a) { const [r, g, b] = $.c.open(c); return $.c.pack(r, g, b, a); },
    brightness(c) { const [r, g, b] = $.c.open(c); return Math.max(r, g, b, 0); },
  },
};

const number = (T, v) => {
  if (typeof v !== "bigint" && !Number.isFinite(v)) throw fault(v + " is not a finite number");
  T.numbers ??= new Intl.NumberFormat(T.R || T.L || undefined, { maximumFractionDigits: 20 });
  return T.numbers.format(typeof v === "bigint" ? v : $.f64(v));
};
// The three fields of a `Date` or a `Time`, or of a `DateTime`'s date or,
// for `time`, its time, as numbers.
const civil = (v, time) => {
  if (!v || !v.f) return null;
  if (v.f.length === 2 && v.f[0] && v.f[0].f) return civil(v.f[time ? 1 : 0], time);
  return v.f.length === 3 ? v.f.map(Number) : null;
};
// A date or time of day in the reader's language: a calendar instant at
// UTC formatted at UTC, so no time zone moves it.
const civilFormat = (T, key, options, at) => {
  T.dates ??= new Map();
  let format = T.dates.get(key);
  if (!format) {
    format = new Intl.DateTimeFormat(T.R || T.L || undefined, { ...options, timeZone: "UTC" });
    T.dates.set(key, format);
  }
  return format.format(at);
};
// Formats the pattern `ops` with the arguments `a`, its plurals by the
// rules of the language `lang` it is written in.
const pattern = (T, ops, a, pound, out, lang) => {
  for (const op of ops) {
    if (typeof op === "string") {
      out.push(op);
      continue;
    }
    switch (op[0]) {
      case 0: {
        const v = a[op[1]];
        out.push(typeof v === "string" ? v : number(T, v));
        break;
      }
      case 1: out.push(number(T, a[op[1]])); break;
      case 2: out.push(pound === null ? "#" : number(T, pound)); break;
      case 3: {
        const v = a[op[1]];
        if (typeof v !== "bigint" && typeof v !== "number") throw fault("a `plural` argument is a number");
        const exact = Number(v);
        const shown = op[3] === 0 ? v : exact - op[3];
        const hit = op[4].find((c) => c[0] === exact);
        let body = hit && hit[1];
        if (!body) {
          T.plurals ??= new Map();
          const key = lang + (op[2] ? "/o" : "/c");
          let rules = T.plurals.get(key);
          if (!rules) {
            rules = new Intl.PluralRules(lang || undefined, { type: op[2] ? "ordinal" : "cardinal" });
            T.plurals.set(key, rules);
          }
          body = op[5][rules.select(Number(shown))] || op[6];
        }
        pattern(T, body, a, shown, out, lang);
        break;
      }
      case 5: {
        const d = civil(a[op[1]], false);
        if (!d) throw fault("a `date` argument is a `Date` or a `DateTime`");
        const at = new Date(Date.UTC(2000, d[1] - 1, d[2]));
        at.setUTCFullYear(d[0]);
        if (Number.isNaN(at.getTime()) || at.getUTCMonth() !== d[1] - 1) throw fault(d.join("-") + " is no date");
        out.push(civilFormat(T, "d" + op[2], { dateStyle: op[2] }, at));
        break;
      }
      case 6: {
        const t = civil(a[op[1]], true);
        if (!t || t[0] > 23 || t[1] > 59 || t[2] > 59 || t.some((x) => x < 0)) throw fault("a `time` argument is a time of day");
        const at = Date.UTC(1970, 0, 1, t[0], t[1], t[2]);
        out.push(civilFormat(T, "t" + op[2], { timeStyle: op[2] ? "medium" : "short" }, at));
        break;
      }
      case 7: {
        const v = a[op[1]];
        if (typeof v === "bigint") out.push(number(T, v));
        else {
          // Half to even, as ICU's `integer` style rounds.
          const f = Math.floor(v), r = v - f;
          out.push(number(T, r > 0.5 || (r === 0.5 && f % 2 !== 0) ? f + 1 : f));
        }
        break;
      }
      default: {
        const v = a[op[1]];
        if (typeof v !== "string") throw fault("a `select` argument is text");
        const hit = op[2].find((c) => c[0] === v);
        pattern(T, hit ? hit[1] : op[3], a, pound, out, lang);
      }
    }
  }
};
// The index of the locale of `tags` nearest the first of `wanted` that has
// one: the tag itself, then each shorter form of it and of its likely
// script and region, as a fallback chain runs; the source's, 0, when none.
const nearest = (tags, wanted) => {
  const lower = tags.map((t) => t.toLowerCase());
  for (const w of wanted) {
    const chain = [];
    const cut = (tag) => {
      for (let t = tag; t; t = t.includes("-") ? t.slice(0, t.lastIndexOf("-")) : "") chain.push(t.toLowerCase());
    };
    cut(w);
    try {
      const max = new Intl.Locale(w).maximize();
      if (max.script) cut(max.language + "-" + max.script);
    } catch (_) {}
    for (const t of chain) {
      const at = lower.indexOf(t);
      if (at >= 0) return at;
    }
  }
  return 0;
};
// Has the messages `T` speak the reader's language as near as they can,
// and write numbers as the reader's language `R` does.
const settle = (T) => {
  const nav = typeof navigator === "undefined" ? null : navigator;
  const wanted = !nav ? [] : nav.languages && nav.languages.length ? nav.languages : [nav.language || ""];
  const at = nearest(T.Ls, wanted);
  T.L = T.Ls[at];
  T.M = T.Ms[at];
  T.R = wanted[0] || T.L;
};
// Message `m` of the messages `T`, by id or key, with the arguments `a`.
const translate = (T, m, a) => {
  const id = typeof m === "string" ? T.MK.get(m) : Number(m);
  if (id === undefined) return m;
  const p = T.M[id];
  if (p === undefined) throw fault("message " + m + " is not in the catalog");
  if (typeof p === "string") return p;
  const out = [];
  // A pattern the locale leaves to its fallback is `{o, p}`: written in
  // locale `o`, whose plural rules it follows.
  if (Array.isArray(p)) pattern(T, p, a, null, out, T.L);
  else pattern(T, p.p, a, null, out, T.Ls[p.o]);
  return out.join("");
};
