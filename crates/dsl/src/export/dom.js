// One binary16 as a number.
const half = (h) => {
  const e = (h >> 10) & 31, m = h & 1023, s = h & 32768 ? -1 : 1;
  return s * (e === 0 ? m * 2 ** -24 : e === 31 ? Infinity : (1 + m / 1024) * 2 ** (e - 15));
};
const color = (v) => {
  if (v === null) return "transparent";
  // Past sRGB: linear channels as binary16 under the wide bit.
  if (BigInt.asUintN(64, v) & (1n << 62n)) {
    const at = (s) => half(Number(BigInt.asUintN(16, v >> s)));
    const a = Number(BigInt.asUintN(8, v >> 48n)) / 255;
    return "color(srgb-linear " + at(0n) + " " + at(16n) + " " + at(32n) + " / " + a + ")";
  }
  const n = Number(BigInt.asUintN(32, v));
  return "rgba(" + (n >>> 24) + "," + ((n >>> 16) & 255) + "," + ((n >>> 8) & 255) + "," + ((n & 255) / 255) + ")";
};
// A corner radius as `border-radius`: one for every corner, or a
// `CornerRadius`'s four from the left top clockwise, its start corners on the
// right when `rtl`.
const radius = (v, rtl) => {
  const f = v === null ? [] : v.f;
  if (f.length !== 4) return cornerRadius(v);
  const [ts, te, be, bs] = f.map(cornerRadius);
  const c = rtl ? [te, ts, bs, be] : [ts, te, be, bs];
  return c.every((x) => x === c[0]) ? c[0] : c.join(" ");
};
// A `MixedLength` corner radius as a `border-radius` length, as far round as
// it is drawn: twice the radius.
const cornerRadius = (v) => {
  const f = v === null ? [] : v.f;
  const t = (i) => 2 * Number(f[i] ?? 0);
  const parts = [[t(0), "1px"], [t(1), "var(--viso-px)"], [t(2), "0.0625rem"], [t(3), "1em"]]
    .filter(([n]) => n !== 0).map(([n, u]) => n + " * " + u);
  if (t(4) >= 50) parts.push("9999px");
  else if (t(4) > 0) parts.push(t(4) + "%");
  return parts.length ? "calc(" + parts.join(" + ") + ")" : "0";
};
// A `CornerShape` as a CSS `corner-shape`: its keyword, or its superellipse;
// `smooth` as `round`, which crosses the diagonal where it does.
const corner = (v) => {
  if (v !== null && typeof v === "object") return "superellipse(" + Number(v.f[0] ?? 1) + ")";
  return ["round", "squircle", "bevel", "scoop", "square", "notch"][Number(v ?? 0n)] || "round";
};
// A `MixedLength` as a CSS length.
const length = (v) => {
  const f = v === null ? [] : v.f;
  const parts = [[f[0], "1px"], [f[1], "var(--viso-px)"], [f[2], "0.0625rem"], [f[3], "1em"]]
    .map(([n, u]) => [Number(n ?? 0), u]).filter(([n]) => n !== 0).map(([n, u]) => n + " * " + u);
  return parts.length ? "calc(" + parts.join(" + ") + ")" : "0px";
};
// The CSS pixels a `MixedLength` folds to at `el`; a `%` term folds to none.
const fold = (el, v) => {
  const f = v === null ? [] : v.f;
  const n = (i) => Number(f[i] ?? 0);
  const rem = parseFloat(getComputedStyle(document.documentElement).fontSize) || 16;
  const em = parseFloat(getComputedStyle(el).fontSize) || rem;
  return n(0) + n(1) / (window.devicePixelRatio || 1) + (n(2) * rem) / 16 + n(3) * em;
};
// The element of named node `key` a call from `from` reaches: the nearest
// around `from`, so a list item's instance reaches its own, else the page's
// first.
const named = (key, from) => {
  const sel = '[data-node="' + key + '"]';
  for (let a = from; a; a = a.parentElement) {
    if (a.matches(sel)) return a;
    const hit = a.querySelector(sel);
    if (hit) return hit;
  }
  return document.querySelector(sel);
};
// The first element of each item a list mounts carries its key as `$key`.
const row = (list, k) => {
  if (!list) return null;
  for (const c of list.children) if (c.$key === k) return c;
  return null;
};
const rows = (list) => Array.from(list.children).filter((c) => c.$key !== undefined);
const mark = (out, k) => {
  const first = Array.isArray(out) ? out.find((n) => n instanceof Element) : out;
  if (first instanceof Element) first.$key = k;
  return out;
};
// The animations `animate` started that run, by id, and the last id given.
const animations = new Map();
let lastAnimation = 0n;
// Queues the request `[action, key, args]` in `queue`, answering what the
// call returns: an `animate` or a `play` the id of the `Animation` it
// starts, which rides along as a last argument; an `is_running` whether the
// animation `key` runs, as the requests queued so far leave it.
const request = (queue, action, key, args) => {
  if (action === 10) {
    for (let i = queue.length - 1; i >= 0; i--) {
      const [a, k, g] = queue[i];
      if ((a === 7 || a === 11) && g[g.length - 1] === key) return 1n;
      if ((a === 8 || a === 9) && k === key) return 0n;
    }
    return bool(animations.has(key));
  }
  if (action === 7 || action === 11) {
    const id = ++lastAnimation;
    queue.push([action, key, [...args, id]]);
    return id;
  }
  queue.push([action, key, args]);
  return 0n;
};
// The CSS property and value an `Animate` moves toward.
const animated = (v) => {
  switch (v.t) {
    case 0: return ["translate", offset(v.f[0])];
    case 1: return ["scale", scaling(v.f[0])];
    case 2: return ["rotate", turning(v.f[0])];
    default: return ["opacity", String(Math.min(Math.max(v.f[0] ?? 1, 0), 1))];
  }
};
// Starts the animation `id` of `el` toward `target` over `spec`: the
// presented value moves there and the styled one shows again once it ends,
// which `el` hears as an `animation_end`. A newer one of the same property
// cancels it.
const animate = (el, target, spec, id) => {
  const [property, value] = animated(target);
  const f = spec === null ? [] : spec.f;
  const instant = reduced.matches && f[3] === 0n;
  const ms = (x) => (instant ? 0 : Math.max(Number(x ?? 0), 0) * 1000);
  run(el, property, target, id, () => el.animate([{ [property]: value }], {
    duration: ms(easeSeconds(f)),
    delay: ms(f[1]),
    easing: easing(f[2]),
    fill: "none",
  }));
};
// Plays the `Keyframes` `track` on `el` as the animation `id`: its stops of
// the first's property, in order of `at`, from the value shown where the
// first is past the start and holding the last where it falls short of the
// end, each eased in from the one before.
const play = (el, track, id) => {
  const f = track.f;
  const all = (f[0] ?? []).filter((s) => Number.isFinite(Number(s.f[0])));
  if (!all.length) return;
  const tag = all[0].f[1].t;
  const stops = all.filter((s) => s.f[1].t === tag)
    .map((s) => ({ at: Math.min(Math.max(Number(s.f[0]), 0), 1), value: s.f[1], easing: s.f[2] }))
    .sort((a, b) => a.at - b.at);
  const [property] = animated(stops[0].value);
  const frames = [];
  if (stops[0].at > 0) frames.push({ offset: 0, [property]: getComputedStyle(el)[property] });
  for (const s of stops) {
    if (frames.length) frames[frames.length - 1].easing = stopEasing(s.easing);
    frames.push({ offset: s.at, [property]: animated(s.value)[1] });
  }
  if (stops[stops.length - 1].at < 1) frames.push({ ...frames[frames.length - 1], offset: 1, easing: "linear" });
  const instant = reduced.matches && f[5] === 0n;
  const ms = (x) => Math.max(Number(x ?? 0), 0) * 1000;
  const repeat = f[3];
  const iterations = instant ? 0 : repeat === 1n ? Infinity : repeat && repeat.f ? Number(repeat.f[0]) : 1;
  const directions = ["normal", "reverse", "alternate", "alternate-reverse"];
  const target = stops[stops.length - 1].value;
  run(el, property, target, id, () => el.animate(frames, {
    duration: ms(f[1]),
    delay: instant ? 0 : ms(f[2]),
    iterations,
    direction: directions[Number(f[4] ?? 0n)] ?? "normal",
    fill: "none",
  }));
};
// A stop's easing: a spring has no time of its own there, and eases out.
const stopEasing = (e) => (e && e.t === 35 ? easeNamed(2) : easing(e ?? 0n));
// Runs the animation `start` makes of `el`'s `property` as `id` toward
// `target`: a newer one of the same property cancels it, and `el` hears its
// end as an `animation_end`.
const run = (el, property, target, id, start) => {
  const running = (el.$anims ??= {});
  if (running[property]) running[property].cancel();
  const a = start();
  running[property] = a;
  animations.set(id, a);
  a.$end = (finished) => {
    a.onfinish = a.oncancel = null;
    if (finished && a.playState !== "finished") a.cancel();
    animations.delete(id);
    if ($.ended) $.ended(id);
    if (running[property] === a) delete running[property];
    el.dispatchEvent(new CustomEvent("viso-animationend", { detail: { target, finished } }));
  };
  a.onfinish = () => a.$end(true);
  a.oncancel = () => a.$end(false);
};
// Applies the requests a transaction made of named nodes, each
// `[action, key, args]`: focus, blur, scroll into view, scroll to, scroll by,
// a list's scroll to a row by index or key, and an animation's start or a
// track's play; and those of animations, by id: cancel and finish (a track
// that repeats forever has no end to finish at, and ends where it is).
const reach = (requests, from) => {
  if (!requests) return;
  for (const [action, key, args] of requests) {
    if (action === 8 || action === 9) {
      const a = animations.get(key);
      if (!a) continue;
      if (action === 8) a.cancel();
      else if (a.effect.getComputedTiming().iterations === Infinity) a.$end(true);
      else a.finish();
      continue;
    }
    const el = named(key, from);
    if (!el) continue;
    const at = (v) => [fold(el, v.f[0]), fold(el, v.f[1])];
    // A scroll's last `smooth` glides, unless motion is reduced.
    const glide = (v) => (v === 1n && !reduced.matches ? "smooth" : "instant");
    const to = (v, smooth) => { const [left, top] = at(v); return { left, top, behavior: glide(smooth) }; };
    const lead = (smooth) => ({ block: "start", inline: "start", behavior: glide(smooth) });
    switch (action) {
      case 0: el.focus({ focusVisible: false }); break;
      case 1: if (el.contains(document.activeElement)) document.activeElement.blur(); break;
      case 2: el.scrollIntoView({ block: "nearest", inline: "nearest", behavior: glide(args[0]) }); break;
      case 3: el.scrollTo(to(args[0], args[1])); break;
      case 4: el.scrollBy(to(args[0], args[1])); break;
      case 5: {
        const all = rows(el);
        const r = all[Math.max(0, Math.min(Number(args[0]), all.length - 1))];
        if (r) r.scrollIntoView(lead(args[1]));
        break;
      }
      case 6: { const r = row(el, $.key(args[0])); if (r) r.scrollIntoView(lead(args[1])); break; }
      case 7: animate(el, args[0], args[1], args[2]); break;
      case 11: play(el, args[0], args[1]); break;
    }
  }
};
// An `Offset` as a CSS `translate`.
const offset = (v) => (v === null ? "none" : length(v.f[0]) + " " + length(v.f[1]));
// An `F32` as a CSS `scale`, an `Angle` as a `rotate`.
const scaling = (v) => String(v ?? 1);
const turning = (v) => (v ?? 0) + "deg";
// A `Dp` as the distance a CSS `perspective()` sees from, `none` at zero.
const distance = (v) => (v > 0 ? v + "px" : "none");
// An `Alignment2D` as a CSS `transform-origin`, laid out right to left when `rtl`.
const pivot = (v, rtl) => {
  const t = Math.min(Math.max(Number(v ?? 4n), 0), 8);
  const across = t % 3 === 1 ? "center" : (t % 3 === 0) !== rtl ? "left" : "right";
  return across + " " + ["top", "center", "bottom"][Math.floor(t / 3)];
};
// A `Dp` in px; a `box-shadow` of none that a list of them takes.
const dp = (v) => (v !== null && typeof v === "object" ? Number(v.f[0]) : Number(v ?? 0));
const noShadow = "0 0 #0000";
// An `Option<Border>` as an inset `box-shadow`.
const stroke = (v) => {
  if (v === null) return noShadow;
  return "inset 0 0 0 " + Math.max(dp(v.f[0]), 0) + "px " + color(v.f[1]);
};
// A `List<Shadow>` (or one) as a `box-shadow` list.
const shadow = (v) => {
  const all = (Array.isArray(v) ? v : v === null ? [] : [v]).map((s) => {
    const [x, y, blur, spread, paint, inset] = s.f;
    return (Number(inset ?? 0n) === 1 ? "inset " : "") + dp(x) + "px " + dp(y) + "px " +
      Math.max(dp(blur), 0) + "px " + dp(spread) + "px " + color(paint);
  });
  return all.length ? all.join(", ") : noShadow;
};
// A `List<TextShadow>` (or one) as a `text-shadow`; CSS has no inset one.
const textShadow = (v) => {
  const all = (Array.isArray(v) ? v : v === null ? [] : [v])
    .filter((s) => Number(s.f[4] ?? 0n) !== 1)
    .map((s) => {
      const [x, y, blur, paint] = s.f;
      return dp(x) + "px " + dp(y) + "px " + Math.max(dp(blur), 0) + "px " + color(paint);
    });
  return all.length ? all.join(", ") : "none";
};
// An `Option<TextOutline>` as a `-webkit-text-stroke`: twice its width, as
// its outer half shows.
const textOutline = (v) => {
  if (!v || !v.f) return "0 transparent";
  const [width, paint] = v.f;
  return Math.max(dp(width), 0) * 2 + "px " + color(paint);
};
// A gradient layer covering its box less `inset`, placed and sized within it.
const placed = (layer, inset) => {
  if (!inset || !inset.f) return layer;
  const [t, e, b, s] = inset.f.map(dp);
  if (!t && !e && !b && !s) return layer;
  return layer + " " + s + "px " + t + "px / calc(100% - " + (s + e) + "px) calc(100% - " +
    (t + b) + "px) no-repeat";
};
// A `List<Fill>` (or one `Fill` or colour) as a `background`: its layers top
// first, its first colour the bottom layer's colour.
const fill = (v) => {
  const all = Array.isArray(v) ? v : v === null ? [] : [v];
  const stops = (colors, at) => {
    const placed = at.length === colors.length;
    const all = colors.map((c, i) =>
      color(c) + (placed ? " " + Math.min(Math.max(Number(at[i]), 0), 1) * 100 + "%" : ""));
    return all.length === 1 ? all[0] + ", " + all[0] : all.join(", ");
  };
  let base = null;
  const layers = [];
  all.forEach((f, i) => {
    if (typeof f === "bigint") {
      if (i === 0) base = color(f);
      else layers.push("linear-gradient(" + color(f) + ", " + color(f) + ")");
      return;
    }
    const k = Number(f.t ?? 0), g = f.f;
    if (k === 0) {
      if (i === 0) base = color(g[0]);
      else layers.push("linear-gradient(" + color(g[0]) + ", " + color(g[0]) + ")");
    } else if (k === 1 && g[1].length) {
      layers.push(placed("linear-gradient(in srgb-linear " + Number(g[0] ?? 180) + "deg, " +
        stops(g[1], g[2]) + ")", g[3]));
    } else if (k === 2 && g[2].length) {
      layers.push(placed("radial-gradient(in srgb-linear circle farthest-corner at " +
        Number(g[0]) * 100 + "% " + Number(g[1]) * 100 + "%, " + stops(g[2], g[3]) + ")", g[4]));
    } else if (k === 3) {
      const href = url(g[0]);
      const fit = fits[Number(g[1] ?? 1n)];
      const place = fit === "contain" ? "center / contain no-repeat"
        : fit === "fill" ? "center / 100% 100% no-repeat"
        : fit === "tile" ? "0 0 repeat" : "center / cover no-repeat";
      if (href) layers.push('url("' + href + '") ' + place);
    }
  });
  layers.reverse();
  if (base !== null) layers.push(base);
  return layers.length ? layers.join(", ") : "transparent";
};
// An `Option<Backdrop>` as a `backdrop-filter`, and its tint as a colour.
const backdrop = (v) =>
  v === null ? "none" : "blur(" + Math.max(dp(v.f[0]), 0) + "px) saturate(" + Number(v.f[1] ?? 1) + ")";
const frost = (v) => (v === null ? "transparent" : color(v.f[2]));
const text = (v) => (v === null ? "" : typeof v === "string" ? v : String(v));
// A `Date` record as an ISO date, a `Time` record as `09:30` (with
// `seconds`, `09:30:05`), a JS date as a `Date` record; none as null.
const pad = (n, w = 2) => String(n).padStart(w, "0");
const datePart = (v) => (v && v.f ? pad(v.f[0], 4) + "-" + pad(v.f[1]) + "-" + pad(v.f[2]) : null);
const timePart = (v, seconds) =>
  v && v.f ? pad(v.f[0]) + ":" + pad(v.f[1]) + (seconds || Number(v.f[2]) ? ":" + pad(v.f[2]) : "") : null;
const dateRec = (d) => rec([BigInt(d.getUTCFullYear()), BigInt(d.getUTCMonth() + 1), BigInt(d.getUTCDate())]);
const attr = (el, name, v) => (v === null ? el.removeAttribute(name) : el.setAttribute(name, text(v)));
// Whether input does not reach `el`: it or an ancestor is disabled.
const off = (el) => el instanceof Element && el.closest("[data-viso-off]") !== null;
// Gives a focusable `el` its own tab stop, or none while it is off.
const tab = (el) => {
  if (el.$tab === undefined) {
    if (el.tabIndex < 0) return;
    el.$tab = el.tabIndex;
  }
  el.tabIndex = off(el) ? -1 : el.$tab;
};
const fits = ["contain", "cover", "fill", "tile"];
// A fit as a mask's or background's size.
const fitSize = (fit) => (fit === "fill" ? "100% 100%" : fit === "tile" ? "auto" : fit);
// The CSS `cursor` of each `Cursor`, by tag.
const cursors = [
  "default", "pointer", "text", "vertical-text", "crosshair", "move", "grab",
  "grabbing", "not-allowed", "wait", "progress", "help", "context-menu",
  "copy", "alias", "zoom-in", "zoom-out", "ew-resize", "ns-resize",
  "nesw-resize", "nwse-resize", "col-resize", "row-resize", "none",
];
const cursor = (v) => (v === null ? "" : cursors[Number(v)] || "");
// The CSS `font-weight` of each `FontWeight`, by tag.
const weights = [100, 300, 400, 500, 600, 700, 900];
const weight = (v) => (v === null ? "" : String(weights[Number(v)] || ""));
// A `FontFamily`'s CSS family list.
const family = (v) => {
  if (v === null) return "";
  if (typeof v === "object") return '"' + String(v.f[0]).replace(/["\\]/g, "") + '", system-ui, sans-serif';
  return ["system-ui, sans-serif", "serif", "monospace"][Number(v)] || "";
};
// A `MixedLength` a span sizes or raises by: its `%` of the font size.
const spanLength = (v) => {
  if (v === null) return "";
  const f = v.f;
  return length({ f: [f[0], f[1], f[2], Number(f[3] ?? 0) + Number(f[4] ?? 0) / 100] });
};
// A text's pieces, each a `<span>` styled its own way.
const pieces = (list) => (list || []).map((p) => {
  const [t, c, bg, w, it, fam, size, raise, under, through, link] = p.f;
  const s = document.createElement(link === null ? "span" : "a");
  if (link !== null) s.href = text(link);
  s.textContent = text(t);
  if (c !== null) s.style.color = color(c);
  if (bg !== null) s.style.backgroundColor = color(bg);
  if (w !== null) s.style.fontWeight = weight(w);
  if (it !== null) s.style.fontStyle = Number(it) === 1 ? "italic" : "normal";
  if (fam !== null) s.style.fontFamily = family(fam);
  if (size !== null) s.style.fontSize = spanLength(size);
  if (raise !== null) s.style.verticalAlign = spanLength(raise);
  const lines = [truth(under) && "underline", truth(through) && "line-through"].filter(Boolean);
  if (lines.length) s.style.textDecorationLine = lines.join(" ");
  return s;
});
// What a text field holds, by tag: its `inputmode` and the `pattern` a
// number holds to.
const holds = [
  [null, null],
  ["numeric", "[0-9]*"],
  ["numeric", "-?[0-9]*"],
  ["decimal", "-?[0-9]*[.]?[0-9]*"],
  ["tel", null],
  ["email", null],
  ["url", null],
  ["search", null],
];
const holding = (v) => holds[Number(v ?? 0n)] || holds[0];
// The `autocomplete` token of each `Autofill`, in its order.
const fills = [
  "username", "current-password", "new-password", "one-time-code", "email", "name",
  "given-name", "family-name", "tel", "street-address", "postal-code", "address-level2",
  "country-name", "cc-number", "cc-exp", "cc-csc", "bday", "url",
];
const filling = (v) => (v === null || v === undefined ? null : fills[Number(v)] ?? null);
// The number a number field's text reads as, NaN for none.
const reading = (s) => {
  const t = s.trim().replace(",", ".");
  return /^[+-]?(\d+\.?\d*|\.\d+)$/.test(t) ? Number(t) : NaN;
};
// A number field's bounds.
const bounds = (el) => {
  const lo = el.getAttribute("aria-valuemin"), hi = el.getAttribute("aria-valuemax");
  return [lo === null ? -Infinity : Number(lo), hi === null ? Infinity : Number(hi)];
};
// A number field's `n` within its bounds at its places, and its text.
const settled = (el, n) => {
  const [lo, hi] = bounds(el);
  const s = Math.min(Math.max(n, lo), hi).toFixed(Number(el.dataset.places || 0));
  return [Number(s), s];
};
const reduced = matchMedia("(prefers-reduced-motion: reduce)");
const items = (el) => Array.from(el.children).filter((c) => c.tagName !== "TEMPLATE");
const select = (el, v, radio) => {
  const k = radio ? "aria-checked" : "aria-selected";
  items(el).forEach((c, i) => {
    const on = BigInt(i) === v;
    c.setAttribute(k, on ? "true" : "false");
    c.tabIndex = on ? 0 : -1;
  });
  if (el.classList.contains("vx-segmented")) {
    thumb(el);
    if (!el.$thumb) {
      el.$thumb = new ResizeObserver(() => thumb(el));
      el.$thumb.observe(el);
    }
  }
};
// A colour picker's colour as its colour input and opacity range show it:
// rgba, packed, its alpha whole while the range is hidden.
const picked = (el) => {
  const [c, a] = el.querySelectorAll("input");
  const rgb = parseInt((c?.value || "#000000").slice(1), 16) || 0;
  const alpha = !a || a.hidden ? 255 : Math.round(Math.min(Math.max(Number(a.value), 0), 1) * 255);
  return BigInt(((rgb << 8) | alpha) >>> 0);
};
// A combo box's or a search field's input and list, the list given an id of
// its own the first time, so copies of one template each keep theirs.
let lists = 0;
const listed = (el) => {
  const input = el.querySelector("input"), list = el.querySelector("datalist");
  if (list && !el.$listed) {
    el.$listed = true;
    list.id = "vx-listed-" + ++lists;
    input.setAttribute("list", list.id);
  }
  return [input, list];
};
// Whether a combo box offers `text`.
const offered = (el, text) => [...(listed(el)[1]?.options ?? [])].some((o) => o.value === text);
// A search field's typing: each query once the typing rests for its
// debounce, at once when emptied or on Enter, as a `viso-query`; Enter and
// a suggestion taken submit it, as a `viso-submit`.
const searching = (el) => {
  if (el.$searching) return;
  el.$searching = true;
  const [input] = listed(el);
  let wait;
  const report = () => {
    clearTimeout(wait);
    wait = undefined;
    el.dispatchEvent(new CustomEvent("viso-query", { detail: input.value }));
  };
  const submit = () => el.dispatchEvent(new CustomEvent("viso-submit"));
  input.addEventListener("input", (e) => {
    clearTimeout(wait);
    const ms = Number(el.dataset.debounce || 0);
    // A suggestion taken replaces the text whole.
    const taken = !(e instanceof InputEvent) || e.inputType === "insertReplacementText";
    if (taken && input.value) { report(); submit(); }
    else if (!ms || !input.value) report();
    else wait = setTimeout(report, ms);
  });
  input.addEventListener("keydown", (e) => {
    if (e.key !== "Enter" || e.repeat || e.isComposing) return;
    if (wait !== undefined) report();
    submit();
  });
};
// A code field's cells showing what its input holds, a character each (a
// dot each when secure), the one the next goes into marked while it has the
// focus, its caret when empty. Its input keeps its caret at the end, takes
// a paste whole, keeps the characters it takes up to its length, and
// reports each edit as a `viso-code` and the code, once its last cell
// fills or on Enter when full, as a `viso-complete`.
const coding = (el) => {
  if (el.$coding) return;
  el.$coding = true;
  const input = el.querySelector("input");
  const cells = el.querySelector(".vx-code-cells");
  const length = () => Number(el.dataset.length || 6);
  const takes = (c) => (el.dataset.letters === "true" ? /[\p{L}\p{N}]/u.test(c) : /[0-9]/.test(c));
  const clean = (text) => [...String(text)].filter(takes).slice(0, length()).join("");
  const end = () => { const n = input.value.length; input.setSelectionRange(n, n); };
  let held = input.value;
  el.$show = () => {
    while (cells.children.length < length()) cells.append(Object.assign(document.createElement("span"), { className: "vx-code-cell" }));
    while (cells.children.length > length()) cells.lastElementChild.remove();
    const chars = [...input.value], on = document.activeElement === input;
    [...cells.children].forEach((cell, i) => {
      const c = chars[i];
      cell.textContent = c === undefined ? "" : el.dataset.secure === "true" ? "\u2022" : c;
      const active = on && i === Math.min(chars.length, length() - 1);
      cell.toggleAttribute("data-active", active);
      cell.toggleAttribute("data-caret", active && i >= chars.length);
    });
  };
  el.$hold = (text) => { held = input.value = clean(text); el.$show(); };
  const edited = () => {
    const text = clean(input.value);
    if (text !== input.value) input.value = text;
    el.$show();
    if (text === held) return;
    held = text;
    el.dispatchEvent(new CustomEvent("viso-code", { detail: text }));
    if ([...text].length === length()) el.dispatchEvent(new CustomEvent("viso-complete"));
  };
  input.addEventListener("input", edited);
  input.addEventListener("paste", (e) => {
    e.preventDefault();
    input.value = clean(e.clipboardData?.getData("text") ?? "");
    edited();
  });
  input.addEventListener("keydown", (e) => {
    if (["ArrowLeft", "ArrowRight", "ArrowUp", "ArrowDown", "Home", "End", "PageUp", "PageDown"].includes(e.key)) {
      e.preventDefault();
      end();
    } else if (e.key === "Enter" && !e.repeat && !e.isComposing && [...input.value].length === length()) {
      e.preventDefault();
      el.dispatchEvent(new CustomEvent("viso-complete"));
    }
  });
  for (const type of ["focus", "pointerup", "select"]) input.addEventListener(type, () => { end(); el.$show(); });
  input.addEventListener("blur", () => el.$show());
  el.$show();
};
// Where a box of size `r` sits against the rect `a` at placement `p` —
// below, above, before or after it (`p / 3`), centred, at its start or its
// end (`p % 3`), `gap` away — flipped to the other side when its own lacks
// the room and held in the window; `edge` is its side facing `a`.
const against = (a, r, p, gap, rtl) => {
  const side = Math.floor(p / 3), along = p % 3, m = 8;
  const line = (lo, hi, size) => (along === 1 ? lo : along === 2 ? hi - size : (lo + hi - size) / 2);
  let x, y, edge;
  if (side < 2) {
    const start = rtl ? a.right - r.width : a.left, end = rtl ? a.left : a.right - r.width;
    x = along === 1 ? start : along === 2 ? end : a.left + (a.width - r.width) / 2;
    const below = a.bottom + gap, above = a.top - gap - r.height;
    const fitsBelow = below + r.height <= innerHeight - m, fitsAbove = above >= m;
    const down = side === 0 ? fitsBelow || !fitsAbove : !fitsAbove && fitsBelow;
    y = down ? below : above;
    edge = down ? "top" : "bottom";
  } else {
    const before = (side === 2) !== rtl;
    const left = a.left - gap - r.width, right = a.right + gap;
    const toLeft = before ? left >= m || right + r.width > innerWidth - m : right + r.width > innerWidth - m && left >= m;
    x = toLeft ? left : right;
    y = line(a.top, a.bottom, r.height);
    edge = toLeft ? "right" : "left";
  }
  x = Math.min(Math.max(x, m), Math.max(m, innerWidth - r.width - m));
  y = Math.min(Math.max(y, m), Math.max(m, innerHeight - r.height - m));
  return { x, y, edge };
};
// A popup: its first child the anchor, the rest its content, each a
// manual popover in the top layer placed against the anchor while open —
// below it, centred, unless `data-placement` names another of the twelve
// placements, flipped to the other side when its own lacks the room, and
// held in the window. A press outside the content and the anchor, or
// Escape, asks it to close unless `data-dismissible` is false; the view
// decides.
const popping = (el) => {
  if (el.$popping) return;
  el.$popping = true;
  const parts = () => {
    const [anchor, ...content] = el.children;
    return [anchor, content];
  };
  const ask = () => {
    if (el.$open && el.dataset.dismissible !== "false") el.dispatchEvent(new CustomEvent("viso-dismiss"));
  };
  el.$place = () => {
    const [anchor, content] = parts();
    if (!anchor || !el.$open) return;
    const a = anchor.getBoundingClientRect();
    const p = Number(el.dataset.placement || 0);
    const arrow = el.dataset.arrow;
    const gap = arrow ? 9 : 6;
    const rtl = getComputedStyle(el).direction === "rtl";
    for (const c of content) {
      c.style.minWidth = el.dataset.match === "true" ? a.width + "px" : "";
      const r = c.getBoundingClientRect();
      const { x, y, edge } = against(a, r, p, gap, rtl);
      c.style.left = x + "px";
      c.style.top = y + "px";
      if (arrow) {
        c.style.setProperty("--vx-arrow", arrow);
        const vertical = edge === "top" || edge === "bottom";
        const inset = 17;
        const at = vertical
          ? Math.min(Math.max(a.left + a.width / 2 - x, inset), r.width - inset)
          : Math.min(Math.max(a.top + a.height / 2 - y, inset), r.height - inset);
        c.style.setProperty("--vx-arrow-x", (vertical ? at : edge === "left" ? 0 : r.width) - 6 + "px");
        c.style.setProperty("--vx-arrow-y", (vertical ? (edge === "top" ? 0 : r.height) : at) - 6 + "px");
        c.dataset.arrow = "";
      } else delete c.dataset.arrow;
    }
  };
  el.$show = (on) => {
    el.$open = on;
    attr(el, "data-open", on ? "true" : null);
    const [, content] = parts();
    for (const c of content) {
      if (!c.popover) {
        c.popover = "manual";
        c.classList.add("vx-popover");
        if (!c.hasAttribute("tabindex")) c.tabIndex = -1;
      }
      if (on && !c.matches(":popover-open")) c.showPopover();
      else if (!on && c.matches(":popover-open")) c.hidePopover();
    }
    if (on) {
      el.$back = document.activeElement;
      el.$place();
      content[0]?.focus({ preventScroll: true });
    } else if (content.some((c) => c.contains(document.activeElement)) || document.activeElement === document.body) {
      el.$back?.focus?.({ preventScroll: true });
      el.$back = null;
    }
  };
  document.addEventListener("pointerdown", (e) => {
    const [anchor, content] = parts();
    if (!el.$open || anchor?.contains(e.target) || content.some((c) => c.contains(e.target))) return;
    ask();
  }, true);
  el.addEventListener("keydown", (e) => {
    if (e.key === "Escape" && el.$open && el.dataset.dismissible !== "false") {
      e.stopPropagation();
      ask();
    }
  });
  addEventListener("resize", () => el.$place());
  addEventListener("scroll", () => el.$place(), true);
  el.$show(el.dataset.open === "true");
};
// A multi-select: its field names the checked options, counts them past
// `data-after`, or shows `data-placeholder` while none is; a press on it,
// or Up or Down, opens its panel of check boxes below it, as wide as it at
// least. The panel stays open while checking: Up, Down, Home and End move
// among the boxes, Space and Enter flip one, and Escape, Tab or a press
// outside close it. Each flip is a `viso-chosen` with the checked indices.
const picking = (el) => {
  if (el.$picking) return;
  el.$picking = true;
  const field = el.querySelector(":scope > .vx-multi-field");
  const panel = el.querySelector(":scope > .vx-multi-panel");
  if (!field || !panel) return;
  const boxes = () => [...panel.querySelectorAll("input")];
  const open = () => panel.matches(":popover-open");
  let width = innerWidth;
  el.$show = () => {
    const names = boxes().filter((b) => b.checked).map((b) => b.nextElementSibling?.textContent ?? "");
    const after = Number(el.dataset.after ?? 3);
    const span = field.querySelector(".vx-multi-caption");
    span.textContent = !names.length ? el.dataset.placeholder ?? "" : names.length > after ? names.length + " chosen" : names.join(", ");
    span.classList.toggle("vx-multi-none", !names.length);
  };
  const place = () => {
    if (!open()) return;
    const a = field.getBoundingClientRect();
    panel.style.minWidth = a.width + "px";
    const rtl = getComputedStyle(el).direction === "rtl";
    const { x, y } = against(a, panel.getBoundingClientRect(), 1, 4, rtl);
    panel.style.left = x + "px";
    panel.style.top = y + "px";
  };
  const show = (on, focus) => {
    if (on === open()) return;
    if (on) {
      panel.showPopover();
      width = innerWidth;
      place();
      const all = boxes().filter((b) => !b.disabled);
      (all.find((b) => b.checked) ?? all[0])?.focus();
    } else {
      panel.hidePopover();
      if (focus) field.focus();
    }
    field.setAttribute("aria-expanded", on ? "true" : "false");
  };
  field.addEventListener("click", () => show(!open(), true));
  field.addEventListener("keydown", (e) => {
    if ((e.key === "ArrowDown" || e.key === "ArrowUp") && !open()) {
      e.preventDefault();
      show(true);
    }
  });
  panel.addEventListener("keydown", (e) => {
    const all = boxes().filter((b) => !b.disabled);
    const at = all.indexOf(document.activeElement);
    const to = { ArrowDown: at + 1, ArrowUp: at - 1, Home: 0, End: all.length - 1 }[e.key];
    if (e.key === "Escape" || e.key === "Tab") {
      e.preventDefault();
      e.stopPropagation();
      show(false, true);
    } else if (to !== undefined) {
      e.preventDefault();
      all[Math.min(Math.max(to, 0), all.length - 1)]?.focus();
    } else if (e.key === "Enter" && at >= 0) {
      e.preventDefault();
      all[at].click();
    }
  });
  panel.addEventListener("change", () => {
    const chosen = boxes().flatMap((b, i) => (b.checked ? [i] : []));
    el.$chosen = new Set(chosen);
    el.$show();
    el.dispatchEvent(new CustomEvent("viso-chosen", { detail: chosen.map(BigInt) }));
  });
  document.addEventListener("pointerdown", (e) => {
    if (open() && !el.contains(e.target)) show(false);
  }, true);
  addEventListener("resize", () => { if (innerWidth !== width) show(false); else place(); });
  addEventListener("scroll", place, true);
  el.$show();
};
// A tag field: a chip a tag before its input. Typing `data-separator` (a
// comma) or Enter turns what is typed into tags, the blank, the repeated
// and those past `data-max` left out; Backspace in an empty input takes the
// last tag back, and a chip's cross, or Delete or Backspace on it, removes
// it. Each change is a `viso-tags` with the tags.
const tagging = (el) => {
  if (el.$tagging) return;
  el.$tagging = true;
  const input = el.querySelector(":scope > .vx-tags-input");
  if (!input) return;
  el.$tags = [...el.querySelectorAll(":scope > .vx-tag > .vx-tag-label")].map((s) => s.textContent);
  el.$render = () => {
    for (const chip of [...el.querySelectorAll(":scope > .vx-tag")]) chip.remove();
    for (const tag of el.$tags) {
      const chip = document.createElement("span");
      chip.className = "vx-tag";
      const label = Object.assign(document.createElement("span"), { className: "vx-tag-label", textContent: tag });
      const cross = Object.assign(document.createElement("button"), { type: "button", className: "vx-tag-remove" });
      cross.setAttribute("aria-label", "Remove " + tag);
      chip.append(label, cross);
      el.insertBefore(chip, input);
    }
  };
  const tell = () => el.dispatchEvent(new CustomEvent("viso-tags", { detail: [...el.$tags] }));
  const take = (whole) => {
    const sep = el.dataset.separator || ",";
    const max = Number(el.dataset.max || 0);
    const pieces = input.value.split(sep);
    const rest = whole ? "" : pieces.pop();
    let changed = false;
    for (const piece of pieces) {
      const tag = piece.trim();
      if (!tag || el.$tags.includes(tag)) continue;
      if (max > 0 && el.$tags.length >= max) break;
      el.$tags.push(tag);
      changed = true;
    }
    if (rest !== input.value) input.value = rest;
    if (changed) { el.$render(); tell(); }
  };
  const remove = (at) => {
    if (at < 0 || at >= el.$tags.length) return;
    el.$tags.splice(at, 1);
    el.$render();
    tell();
    input.focus();
  };
  const chipAt = (node) => [...el.querySelectorAll(":scope > .vx-tag")].indexOf(node?.closest(".vx-tag"));
  input.addEventListener("input", () => { if (input.value.includes(el.dataset.separator || ",")) take(false); });
  input.addEventListener("keydown", (e) => {
    if (e.isComposing) return;
    if (e.key === "Enter" && !e.repeat) { e.preventDefault(); take(true); }
    else if (e.key === "Backspace" && !input.value && el.$tags.length) { e.preventDefault(); remove(el.$tags.length - 1); }
  });
  el.addEventListener("click", (e) => {
    if (e.target.closest(".vx-tag-remove")) remove(chipAt(e.target));
    else if (e.target === el) input.focus();
  });
  el.addEventListener("keydown", (e) => {
    if ((e.key === "Delete" || e.key === "Backspace") && e.target.closest?.(".vx-tag-remove")) {
      e.preventDefault();
      remove(chipAt(e.target));
    }
  });
};
// A calendar: the month of `data-shown` (or of its date, or today's) as
// six weeks under a title between buttons to the month before and after,
// its weeks starting on the day the page's language starts them, its ISO
// week numbers before them with `data-weeks`, a day a button; the days
// before `data-min` or after `data-max` refused. A press on a day picks it
// (one of a month either side shows that month); the arrows move a day or
// a week, Page Up and Page Down a month, Home and End to the week's ends,
// Enter and Space pick. Each pick is a `viso-date` with the date.
//
// With `data-range` it picks the range from `data-value` to `data-end`: a
// press starts one, a second (or a release after a drag) ends it, the days
// between banded; while its end is picked the day under the pointer or the
// focus previews it, and the days making it shorter than `data-min-days`
// or longer than `data-max-days` show quieter, a press on one starting
// again. Shift with the arrows moves the end it did not start from. Each
// range picked is a `viso-range` with its first and last days.
const DAY_MS = 86400000;
const iso = (d) => d.toISOString().slice(0, 10);
const dayOf = (s) => (s ? new Date(s + "T00:00:00Z") : null);
// The day of the week (0 Sunday) `lang` starts its weeks on, Monday where
// the page cannot tell.
const weekStart = (lang) => {
  try {
    const l = new Intl.Locale(lang);
    const info = l.getWeekInfo?.() ?? l.weekInfo;
    if (info?.firstDay) return info.firstDay % 7;
  } catch {}
  return 1;
};
// The ISO week number of the week holding `thursday`.
const isoWeek = (thursday) =>
  Math.floor((thursday - Date.UTC(thursday.getUTCFullYear(), 0, 1)) / DAY_MS / 7) + 1;
const calendaring = (el) => {
  if (el.$calendaring) return;
  el.$calendaring = true;
  const lang = document.documentElement.lang || navigator.language || "en";
  const title = new Intl.DateTimeFormat(lang, { month: "long", year: "numeric", timeZone: "UTC" });
  const long = new Intl.DateTimeFormat(lang, { dateStyle: "full", timeZone: "UTC" });
  const head = new Intl.DateTimeFormat(lang, { weekday: "narrow", timeZone: "UTC" });
  const today = () => { const n = new Date(); return new Date(Date.UTC(n.getFullYear(), n.getMonth(), n.getDate())); };
  const firstDay = weekStart(lang);
  const ranged = () => el.dataset.range === "true";
  const off = (d) => (el.dataset.min && iso(d) < el.dataset.min) || (el.dataset.max && iso(d) > el.dataset.max);
  const span = (a, b) => Math.abs(b - a) / DAY_MS + 1;
  const fits = (a, b) => {
    const n = span(a, b);
    return n >= Number(el.dataset.minDays || 1) && n <= Number(el.dataset.maxDays || Infinity);
  };
  // The range's start while its end is still to be picked.
  const picking = () => (ranged() && el.dataset.value && !el.dataset.end ? dayOf(el.dataset.value) : null);
  el.$focus = null;
  el.$preview = null;
  // Marks each day: picked, in the range or its preview, today, refused.
  el.$mark = () => {
    const value = el.dataset.value || null;
    const end = ranged() ? el.dataset.end || null : null;
    const anchor = picking();
    const preview = anchor && el.$preview && !off(el.$preview) && fits(anchor, el.$preview) ? iso(el.$preview) : null;
    const [lo, hi] = end ? [value, end] : preview ? [value, preview].sort() : [null, null];
    for (const b of el.querySelectorAll(".vx-cal-day")) {
      const day = b.dataset.day;
      const d = dayOf(day);
      const ends = day === value || (end && day === end);
      const within = lo && day >= lo && day <= hi;
      b.setAttribute("aria-selected", ends || (end && within) ? "true" : "false");
      b.classList.toggle("vx-cal-band", Boolean(within));
      b.classList.toggle("vx-cal-preview", Boolean(preview && within));
      b.classList.toggle("vx-cal-first", Boolean(within && day === lo));
      b.classList.toggle("vx-cal-last", Boolean(within && day === hi));
      b.classList.toggle("vx-cal-near", Boolean(anchor && day !== value && !fits(anchor, d)));
      if (day === iso(today())) b.setAttribute("aria-current", "date");
      b.disabled = Boolean(off(d));
    }
  };
  el.$render = (focus) => {
    const value = dayOf(el.dataset.value);
    const shown = dayOf(el.dataset.shown) || value || today();
    const first = new Date(Date.UTC(shown.getUTCFullYear(), shown.getUTCMonth(), 1));
    const lead = (first.getUTCDay() - firstDay + 7) % 7;
    const start = new Date(first.getTime() - lead * DAY_MS);
    el.replaceChildren();
    const bar = document.createElement("div");
    bar.className = "vx-cal-bar";
    const nav = (label, by) => {
      const b = Object.assign(document.createElement("button"), { type: "button", className: "vx-cal-nav" });
      b.setAttribute("aria-label", label);
      b.dataset.by = by;
      return b;
    };
    const name = Object.assign(document.createElement("span"), { className: "vx-cal-title", textContent: title.format(first) });
    bar.append(nav("Previous month", -1), name, nav("Next month", 1));
    const grid = document.createElement("table");
    grid.className = "vx-cal-grid";
    grid.setAttribute("role", "grid");
    grid.setAttribute("aria-label", title.format(first));
    if (ranged()) grid.setAttribute("aria-multiselectable", "true");
    const weeks = el.dataset.weeks === "true";
    const heads = grid.insertRow();
    if (weeks) heads.append(Object.assign(document.createElement("th"), { className: "vx-cal-week" }));
    for (let i = 0; i < 7; i++) {
      const th = document.createElement("th");
      th.scope = "col";
      th.textContent = head.format(new Date(start.getTime() + i * DAY_MS));
      heads.append(th);
    }
    const want = focus ?? el.$focus ?? value ?? today();
    for (let w = 0; w < 6; w++) {
      const row = grid.insertRow();
      if (weeks) {
        const th = Object.assign(document.createElement("th"), { scope: "row", className: "vx-cal-week" });
        const week = new Date(start.getTime() + w * 7 * DAY_MS);
        th.textContent = String(isoWeek(new Date(week.getTime() + ((4 - week.getUTCDay() + 7) % 7) * DAY_MS)));
        row.append(th);
      }
      for (let i = 0; i < 7; i++) {
        const d = new Date(start.getTime() + (w * 7 + i) * DAY_MS);
        const cell = row.insertCell();
        const b = Object.assign(document.createElement("button"), { type: "button", className: "vx-cal-day", textContent: String(d.getUTCDate()) });
        b.dataset.day = iso(d);
        b.setAttribute("aria-label", long.format(d));
        b.tabIndex = iso(d) === iso(want) ? 0 : -1;
        if (d.getUTCMonth() !== first.getUTCMonth()) b.classList.add("vx-cal-other");
        cell.append(b);
      }
    }
    if (![...grid.querySelectorAll(".vx-cal-day")].some((b) => b.tabIndex === 0)) {
      const any = grid.querySelector(".vx-cal-day:not(.vx-cal-other)");
      if (any) any.tabIndex = 0;
    }
    el.append(bar, grid);
    el.$mark();
  };
  const go = (d, focus) => {
    const month = iso(new Date(Date.UTC(d.getUTCFullYear(), d.getUTCMonth(), 1)));
    el.$focus = d;
    if (!el.querySelector(`.vx-cal-day[data-day="${iso(d)}"]:not(.vx-cal-other)`)) {
      el.dataset.shown = month;
      el.$render(d);
    } else {
      for (const b of el.querySelectorAll(".vx-cal-day")) b.tabIndex = b.dataset.day === iso(d) ? 0 : -1;
      el.$mark();
    }
    if (focus) el.querySelector(`.vx-cal-day[data-day="${iso(d)}"]`)?.focus();
  };
  const settle = (a, b) => {
    const [lo, hi] = a <= b ? [a, b] : [b, a];
    el.dataset.value = iso(lo);
    el.dataset.end = iso(hi);
    el.$preview = null;
    el.dispatchEvent(new CustomEvent("viso-range", { detail: [lo, hi] }));
  };
  let pressed = null;
  const pick = (d) => {
    if (off(d)) return;
    if (!ranged()) {
      el.dataset.value = iso(d);
      go(d, true);
      el.dispatchEvent(new CustomEvent("viso-date", { detail: d }));
      return;
    }
    const anchor = picking();
    if (anchor && fits(anchor, d)) {
      el.$anchor = anchor;
      pressed = null;
      settle(anchor, d);
    } else {
      el.$anchor = d;
      pressed = d;
      el.dataset.value = iso(d);
      delete el.dataset.end;
      el.$preview = null;
    }
    go(d, true);
  };
  el.addEventListener("click", (e) => {
    const nav = e.target.closest(".vx-cal-nav");
    if (nav) {
      const shown = dayOf(el.dataset.shown) || dayOf(el.dataset.value) || today();
      const to = new Date(Date.UTC(shown.getUTCFullYear(), shown.getUTCMonth() + Number(nav.dataset.by), 1));
      el.dataset.shown = iso(to);
      el.$render();
      return;
    }
    // A click a press already picked on, or one assistive technology sends.
    const day = e.target.closest(".vx-cal-day");
    const down = el.$downOn;
    el.$downOn = null;
    if (day && !day.disabled && down !== day.dataset.day) pick(dayOf(day.dataset.day));
  });
  el.addEventListener("pointerdown", (e) => {
    const day = e.target.closest(".vx-cal-day");
    if (!day || day.disabled || e.button !== 0) return;
    el.$downOn = day.dataset.day;
    pick(dayOf(day.dataset.day));
  });
  el.addEventListener("pointerup", (e) => {
    const from = pressed;
    pressed = null;
    const day = document.elementFromPoint(e.clientX, e.clientY)?.closest?.(".vx-cal-day");
    if (from && day && el.contains(day) && day.dataset.day !== iso(from) && picking()) pick(dayOf(day.dataset.day));
  });
  el.addEventListener("pointerover", (e) => {
    const day = e.target.closest(".vx-cal-day");
    if (day && picking()) { el.$preview = dayOf(day.dataset.day); el.$mark(); }
  });
  el.addEventListener("keydown", (e) => {
    const day = e.target.closest?.(".vx-cal-day");
    if (!day) return;
    const at = dayOf(day.dataset.day);
    const rtl = getComputedStyle(el).direction === "rtl";
    const by = { ArrowLeft: rtl ? 1 : -1, ArrowRight: rtl ? -1 : 1, ArrowUp: -7, ArrowDown: 7 }[e.key];
    let to;
    if (by !== undefined) to = new Date(at.getTime() + by * DAY_MS);
    else if (e.key === "PageUp" || e.key === "PageDown") {
      const n = (e.key === "PageUp" ? -1 : 1) * (e.shiftKey ? 12 : 1);
      const end = new Date(Date.UTC(at.getUTCFullYear(), at.getUTCMonth() + n + 1, 0)).getUTCDate();
      to = new Date(Date.UTC(at.getUTCFullYear(), at.getUTCMonth() + n, Math.min(at.getUTCDate(), end)));
    } else if (e.key === "Home" || e.key === "End") {
      const lead = (at.getUTCDay() - firstDay + 7) % 7;
      to = new Date(at.getTime() + (e.key === "Home" ? -lead : 6 - lead) * DAY_MS);
    } else if (e.key === "Enter" || e.key === " ") {
      e.preventDefault();
      pick(at);
      return;
    } else return;
    e.preventDefault();
    if (off(to)) return;
    if (ranged() && e.shiftKey && by !== undefined) {
      // Shift with an arrow: the end it did not start from moves.
      const value = el.dataset.value || null;
      const end = el.dataset.end || null;
      const kept = el.$anchor && (iso(el.$anchor) === value || iso(el.$anchor) === end) ? el.$anchor : null;
      const anchor = kept || dayOf(value) || at;
      go(to, true);
      if (fits(anchor, to)) { el.$anchor = anchor; settle(anchor, to); el.$mark(); }
      return;
    }
    go(to, true);
    if (picking()) { el.$preview = to; el.$mark(); }
  });
  el.$render();
};
// A wheel picker: its options in a column that scrolls and snaps under a
// band across its middle, the one resting there chosen. A press on an
// option scrolls it there; Up, Down, Page Up, Page Down, Home and End step
// the choice. Each choice is a `viso-wheel` with its index.
const wheeling = (el) => {
  if (el.$wheeling) return;
  el.$wheeling = true;
  const list = el.querySelector(":scope > .vx-wheel-list");
  if (!list) return;
  const rows = () => [...list.querySelectorAll(".vx-wheel-option")];
  const row = () => rows()[0]?.offsetHeight || 32;
  el.$at = Number(el.dataset.at || 0);
  el.$show = (at, smooth) => {
    const all = rows();
    if (!all.length) return;
    el.$at = Math.min(Math.max(at, 0), all.length - 1);
    all.forEach((r, i) => r.setAttribute("aria-selected", i === el.$at ? "true" : "false"));
    el.setAttribute("aria-valuenow", String(el.$at));
    el.setAttribute("aria-valuetext", all[el.$at].textContent);
    list.scrollTo({ top: el.$at * row(), behavior: smooth ? "smooth" : "instant" });
  };
  const choose = (at) => {
    const was = el.$at;
    el.$show(at, true);
    if (el.$at !== was) el.dispatchEvent(new CustomEvent("viso-wheel", { detail: el.$at }));
  };
  let rest;
  list.addEventListener("scroll", () => {
    clearTimeout(rest);
    rest = setTimeout(() => {
      const at = Math.round(list.scrollTop / row());
      if (at !== el.$at) choose(at);
    }, 120);
  }, { passive: true });
  list.addEventListener("click", (e) => {
    const r = e.target.closest(".vx-wheel-option");
    if (r) choose(rows().indexOf(r));
  });
  el.addEventListener("keydown", (e) => {
    const n = rows().length;
    const to = { ArrowDown: el.$at + 1, ArrowUp: el.$at - 1, PageDown: el.$at + 5, PageUp: el.$at - 5, Home: 0, End: n - 1 }[e.key];
    if (to === undefined) return;
    e.preventDefault();
    choose(to);
  });
  requestAnimationFrame(() => el.$show(el.$at, false));
};
// A range slider: two of the page's range inputs over one track, the
// stretch between their thumbs filled. Neither passes the other, and they
// stay `data-min-gap` apart; a press on the track off the thumbs carries
// the nearer one there and drags it. Each change is a `viso-values` with
// both bounds.
const ranging = (el) => {
  if (el.$ranging) return;
  el.$ranging = true;
  const [lo, hi] = el.querySelectorAll(":scope > .vx-range-thumb");
  if (!lo || !hi) return;
  const gap = () => Number(el.dataset.minGap || 0);
  el.$fill = () => {
    const [a, b] = [Number(lo.min), Number(lo.max)];
    const at = (v) => (b > a ? Math.min(Math.max((Number(v) - a) / (b - a), 0), 1) : 0);
    el.style.setProperty("--vx-lo", String(at(lo.value)));
    el.style.setProperty("--vx-hi", String(at(hi.value)));
    // The lower thumb past the middle lies over the upper, so both can be
    // taken where they meet.
    lo.classList.toggle("vx-over", at(lo.value) > 0.5);
  };
  const keep = (moved) => {
    const g = gap();
    if (moved === lo && Number(lo.value) > Number(hi.value) - g) lo.value = String(Number(hi.value) - g);
    if (moved === hi && Number(hi.value) < Number(lo.value) + g) hi.value = String(Number(lo.value) + g);
    el.$fill();
    const now = [Number(lo.value), Number(hi.value)];
    if (el.$held && el.$held[0] === now[0] && el.$held[1] === now[1]) return;
    el.$held = now;
    el.dispatchEvent(new CustomEvent("viso-values", { detail: now }));
  };
  for (const input of [lo, hi]) input.addEventListener("input", () => keep(input));
  el.addEventListener("pointerdown", (e) => {
    if (e.target !== el || e.button !== 0) return;
    const vertical = el.classList.contains("vx-vertical");
    const rtl = getComputedStyle(el).direction === "rtl";
    const value = (e) => {
      const box = el.getBoundingClientRect();
      let f = vertical ? (box.bottom - e.clientY) / box.height : (e.clientX - box.left) / box.width;
      if (rtl && !vertical) f = 1 - f;
      const [a, b] = [Number(lo.min), Number(lo.max)];
      return a + Math.min(Math.max(f, 0), 1) * (b - a);
    };
    const v = value(e);
    const input = Math.abs(v - Number(lo.value)) <= Math.abs(v - Number(hi.value)) && v <= Number(hi.value) ? lo : hi;
    input.focus();
    input.value = String(v);
    keep(input);
    try { el.setPointerCapture(e.pointerId); } catch {}
    const move = (e) => { input.value = String(value(e)); keep(input); };
    const end = () => {
      el.removeEventListener("pointermove", move);
      el.removeEventListener("pointerup", end);
      el.removeEventListener("pointercancel", end);
    };
    el.addEventListener("pointermove", move);
    el.addEventListener("pointerup", end);
    el.addEventListener("pointercancel", end);
    e.preventDefault();
  });
  el.$held = [Number(lo.value), Number(hi.value)];
  el.$fill();
};
// A rating: its stars up to `data-value` lit. A press on a star scores it
// (on the score itself, clears it when `data-clearable`); the arrows step
// it, Home and End go to none and to all. Each score is a `viso-rating`.
const rating = (el) => {
  if (el.$rating) return;
  el.$rating = true;
  const stars = () => [...el.querySelectorAll(":scope > .vx-star")];
  const now = () => Number(el.dataset.value || 0);
  el.$show = (n) => {
    el.dataset.value = String(n);
    stars().forEach((s, i) => s.classList.toggle("vx-on", i < n));
    el.setAttribute("aria-valuenow", String(n));
  };
  const set = (n) => {
    n = Math.min(Math.max(n, 0), stars().length);
    if (n === now()) return;
    el.$show(n);
    el.dispatchEvent(new CustomEvent("viso-rating", { detail: n }));
  };
  el.addEventListener("click", (e) => {
    const star = e.target.closest(".vx-star");
    if (!star || el.dataset.readOnly === "true") return;
    const n = stars().indexOf(star) + 1;
    set(el.dataset.clearable === "true" && n === now() ? 0 : n);
  });
  el.addEventListener("keydown", (e) => {
    if (el.dataset.readOnly === "true") return;
    const to = { ArrowRight: now() + 1, ArrowUp: now() + 1, ArrowLeft: now() - 1, ArrowDown: now() - 1, Home: 0, End: stars().length }[e.key];
    if (to === undefined) return;
    e.preventDefault();
    set(to);
  });
};
// The page slots a pagination of `total` shows on page `current` with
// `siblings` either side: the first and the last page, the current and its
// siblings, and a gap (0) for each run left out.
const pageSlots = (total, current, siblings) => {
  const width = 2 * siblings + 5;
  if (total <= width) return Array.from({ length: total }, (_, i) => i + 1);
  const left = Math.max(current - siblings, 1), right = Math.min(current + siblings, total);
  const n = 3 + 2 * siblings;
  const run = (a, b) => Array.from({ length: b - a + 1 }, (_, i) => a + i);
  if (left <= 3) return [...run(1, n), 0, total];
  if (right + 2 >= total) return [1, 0, ...run(total - n + 1, total)];
  return [1, 0, ...run(left, right), 0, total];
};
// A pagination: page buttons for `data-current` of `data-count` between
// previous and next. A press goes to its page; Left and Right step one,
// Home and End go to the ends. Each page gone to is a `viso-page`.
const paging = (el) => {
  if (el.$paging) return;
  el.$paging = true;
  const [prev, next] = el.querySelectorAll(":scope > .vx-page-step");
  const list = el.querySelector(":scope > .vx-pages");
  if (!prev || !next || !list) return;
  const total = () => Math.max(1, Number(el.dataset.count || 1));
  const now = () => Math.min(Math.max(Number(el.dataset.current || 1), 1), total());
  el.$render = () => {
    const page = now();
    const focused = list.contains(document.activeElement);
    list.replaceChildren(...pageSlots(total(), page, Number(el.dataset.siblings ?? 1)).map((n) => {
      if (!n) return Object.assign(document.createElement("span"), { className: "vx-page-gap", textContent: "…" });
      const b = Object.assign(document.createElement("button"), { type: "button", className: "vx-page", textContent: String(n) });
      b.dataset.page = String(n);
      b.setAttribute("aria-label", `Page ${n}`);
      if (n === page) b.setAttribute("aria-current", "page");
      return b;
    }));
    prev.disabled = page <= 1;
    next.disabled = page >= total();
    if (focused) list.querySelector("[aria-current]")?.focus();
  };
  const go = (n) => {
    n = Math.min(Math.max(n, 1), total());
    if (n === now()) return;
    el.dataset.current = String(n);
    el.$render();
    el.dispatchEvent(new CustomEvent("viso-page", { detail: n }));
  };
  el.addEventListener("click", (e) => {
    const b = e.target.closest("button");
    if (!b || !el.contains(b)) return;
    if (b.dataset.by) go(now() + Number(b.dataset.by));
    else if (b.dataset.page) go(Number(b.dataset.page));
  });
  el.addEventListener("keydown", (e) => {
    const to = { ArrowLeft: now() - 1, ArrowRight: now() + 1, Home: 1, End: total() }[e.key];
    if (to === undefined) return;
    e.preventDefault();
    go(to);
  });
  el.$render();
};
// A breadcrumb: its steps between `data-separator`s, each before the last
// a button, the middle of a path longer than `data-max-shown` folded behind
// an ellipsis that unfolds it. Each earlier step chosen is a `viso-step`.
const crumbing = (el) => {
  if (el.$crumbing) return;
  el.$crumbing = true;
  el.$render = (steps) => {
    const most = Number(el.dataset.maxShown || 0);
    const fold = most > 0 && steps.length > Math.max(most, 3) ? Math.max(most, 3) : 0;
    const folded = (i) => fold > 0 && i >= 1 && i < steps.length - (fold - 2);
    const sep = (hidden) => {
      const s = Object.assign(document.createElement("span"), { className: "vx-crumb-sep", textContent: el.dataset.separator || "/", hidden });
      s.setAttribute("aria-hidden", "true");
      return s;
    };
    const out = [];
    steps.forEach((step, i) => {
      if (fold && i === 1) {
        const more = Object.assign(document.createElement("button"), { type: "button", className: "vx-crumb-more", textContent: "…" });
        more.setAttribute("aria-label", "Show the whole path");
        out.push(more, sep(false));
      }
      if (i === steps.length - 1) {
        const here = Object.assign(document.createElement("span"), { className: "vx-crumb-current", textContent: step });
        here.setAttribute("aria-current", "page");
        out.push(here);
      } else {
        const b = Object.assign(document.createElement("button"), { type: "button", className: "vx-crumb", textContent: step, hidden: folded(i) });
        b.dataset.at = String(i);
        out.push(b, sep(folded(i)));
      }
    });
    el.replaceChildren(...out);
  };
  el.addEventListener("click", (e) => {
    const b = e.target.closest("button");
    if (!b || !el.contains(b)) return;
    if (b.classList.contains("vx-crumb-more")) {
      el.querySelectorAll(":scope > [hidden]").forEach((n) => { n.hidden = false; });
      const next = b.nextElementSibling;
      b.remove();
      next?.remove();
      el.querySelector(":scope > .vx-crumb")?.nextElementSibling?.nextElementSibling?.focus();
    } else if (b.dataset.at) el.dispatchEvent(new CustomEvent("viso-step", { detail: Number(b.dataset.at) }));
  });
};
// A speed dial: its main button opens and shuts the column of its actions
// above it, turning its plus into a cross; an action pressed shuts it and
// is a `viso-step` of its index; Escape shuts it, the focus back on the
// main button.
const dialing = (el) => {
  if (el.$dialing) return;
  el.$dialing = true;
  const list = () => el.querySelector(":scope > .vx-dial-actions");
  const main = () => el.querySelector(":scope > .vx-dial-main");
  const set = (open) => {
    const l = list(), m = main();
    if (l) l.hidden = !open;
    if (m) { attr(m, "aria-expanded", open ? "true" : "false"); m.textContent = open ? "\u00d7" : "+"; }
  };
  el.$render = (actions) => {
    list()?.replaceChildren(...actions.map((action, i) => {
      const b = Object.assign(document.createElement("button"), { type: "button", className: "vx-dial-action" });
      b.dataset.at = String(i);
      b.setAttribute("aria-label", action);
      const mark = Object.assign(document.createElement("span"), { className: "vx-dial-act", textContent: "\u2022" });
      mark.setAttribute("aria-hidden", "true");
      b.append(Object.assign(document.createElement("span"), { className: "vx-dial-caption", textContent: action }), mark);
      return b;
    }));
  };
  el.addEventListener("click", (e) => {
    const b = e.target.closest?.("button");
    if (!b || !el.contains(b)) return;
    if (b.classList.contains("vx-dial-main")) set(list()?.hidden ?? false);
    else if (b.dataset.at) {
      set(false);
      main()?.focus({ preventScroll: true });
      el.dispatchEvent(new CustomEvent("viso-step", { detail: Number(b.dataset.at) }));
    }
  });
  el.addEventListener("keydown", (e) => {
    if (e.key !== "Escape" || list()?.hidden !== false) return;
    e.preventDefault();
    e.stopPropagation();
    set(false);
    main()?.focus({ preventScroll: true });
  });
};
// A toolbar: its tools fold, the least important first (the later of a tie
// first), into the more list at its end as its width runs short, and come
// back as it widens; the more button opens the list of what folded below
// its end. A tool pressed, in the row or the list, is a `viso-step` of its
// index; the list closes on a pick, a press outside it or Escape, the focus
// back on the more button.
const tooling = (el) => {
  if (el.$tooling) return;
  el.$tooling = true;
  const tools = () => [...el.querySelectorAll(":scope > .vx-tool")];
  const more = () => el.querySelector(":scope > .vx-tool-more");
  const panel = () => el.querySelector(":scope > .vx-tool-panel");
  const rows = () => [...(panel()?.children ?? [])];
  const shown = () => panel()?.matches(":popover-open") ?? false;
  // Each tool's natural width, once laid out.
  const widths = [];
  const close = (refocus) => {
    if (!shown()) return;
    panel().hidePopover();
    attr(more(), "aria-expanded", "false");
    if (refocus) more()?.focus({ preventScroll: true });
  };
  const open = (keyed) => {
    const p = panel(), m = more();
    if (!p || !m) return;
    p.showPopover();
    attr(m, "aria-expanded", "true");
    const a = m.getBoundingClientRect(), r = p.getBoundingClientRect();
    p.style.left = Math.max(8, a.right - r.width) + "px";
    p.style.top = a.bottom + 4 + "px";
    const first = rows().find((r) => !r.hidden && !r.disabled);
    (keyed && first ? first : p).focus({ preventScroll: true });
  };
  const fit = () => {
    const ts = tools(), m = more();
    if (!m) return;
    const style = getComputedStyle(el);
    const gap = parseFloat(style.columnGap) || 0;
    const room = el.clientWidth - (parseFloat(style.paddingLeft) || 0) - (parseFloat(style.paddingRight) || 0);
    ts.forEach((t, i) => { if (!t.hidden && t.offsetWidth) widths[i] = t.offsetWidth; });
    const w = ts.map((_, i) => widths[i] ?? 0);
    const row = (folded) => {
      let sum = 0, n = 0;
      w.forEach((x, i) => { if (!folded[i]) { sum += x; n++; } });
      return sum + gap * Math.max(n - 1, 0);
    };
    const folded = ts.map(() => false);
    if (row(folded) > room + 0.01) {
      const order = ts.map((_, i) => i).sort((a, b) => (Number(ts[a].dataset.priority) - Number(ts[b].dataset.priority)) || b - a);
      const left = room - 32 - gap * 2;
      for (const i of order) {
        folded[i] = true;
        if (row(folded) <= left + 0.01) break;
      }
    }
    ts.forEach((t, i) => { t.hidden = folded[i]; });
    rows().forEach((r, i) => { r.hidden = !folded[i]; });
    m.hidden = !folded.includes(true);
    if (m.hidden) close(false);
  };
  el.$render = (list) => {
    const make = (cls, [label, priority, enabled], i) => {
      const b = Object.assign(document.createElement("button"), { type: "button", className: cls, textContent: label, disabled: !enabled });
      b.dataset.at = String(i);
      b.dataset.priority = String(priority);
      if (cls === "vx-tool-row") { b.setAttribute("role", "menuitem"); b.hidden = true; }
      return b;
    };
    close(false);
    tools().forEach((t) => t.remove());
    const gap = el.querySelector(":scope > .vx-tool-gap");
    list.forEach((t, i) => el.insertBefore(make("vx-tool", t, i), gap));
    panel()?.replaceChildren(...list.map((t, i) => make("vx-tool-row", t, i)));
    widths.length = 0;
    fit();
  };
  el.addEventListener("click", (e) => {
    const b = e.target.closest?.("button");
    if (!b || !el.contains(b) || b.disabled) return;
    if (b.classList.contains("vx-tool-more")) {
      if (shown()) close(true);
      else open(e.detail === 0);
    } else if (b.dataset.at !== undefined) {
      if (b.classList.contains("vx-tool-row")) close(true);
      el.dispatchEvent(new CustomEvent("viso-step", { detail: Number(b.dataset.at) }));
    }
  });
  el.addEventListener("keydown", (e) => {
    if (e.key !== "Escape" || !shown()) return;
    e.preventDefault();
    e.stopPropagation();
    close(true);
  });
  document.addEventListener("pointerdown", (e) => {
    if (shown() && !panel().contains(e.target) && !more()?.contains(e.target)) close(false);
  }, true);
  new ResizeObserver(fit).observe(el);
  fit();
};
// An accordion: its sections, `<details>` sharing a name, open one at a
// time. A section opening, or the one open shutting, is a `viso-open` of
// the section open, or null; Up and Down on a header move to the next or
// the one before, Home and End to the first and the last. Sections a
// region adds open as the one open says.
let accordions = 0;
const sectionsOf = (el) => [...el.children].filter((c) => c.tagName === "DETAILS");
const sectioning = (el) => {
  if (el.$sectioning) return;
  el.$sectioning = true;
  const name = "vx-accordion-" + ++accordions;
  el.$open = sectionsOf(el).findIndex((d) => d.open);
  const named = () => sectionsOf(el).forEach((d, i) => { d.name = name; d.open = i === el.$open; });
  named();
  new MutationObserver(named).observe(el, { childList: true });
  el.addEventListener("toggle", () => {
    const at = sectionsOf(el).findIndex((d) => d.open);
    if (at === el.$open) return;
    el.$open = at;
    el.dispatchEvent(new CustomEvent("viso-open", { detail: at < 0 ? null : at }));
  }, true);
  el.addEventListener("keydown", (e) => {
    const head = e.target.closest?.("summary");
    if (!head || head.parentElement?.parentElement !== el) return;
    const heads = sectionsOf(el).map((d) => d.querySelector(":scope > summary")).filter(Boolean);
    const at = heads.indexOf(head);
    const to = { ArrowDown: Math.min(at + 1, heads.length - 1), ArrowUp: Math.max(at - 1, 0), Home: 0, End: heads.length - 1 }[e.key];
    if (at < 0 || to === undefined) return;
    e.preventDefault();
    heads[to].focus();
  });
};
// A tour: its steps, the `.vx-tour-step`s in it in reading order but not
// those of a tour inside it, each show their bubble while its step names
// them, below the step, or above it when there is no room, kept in the
// window. Skip, Escape and Done are a `viso-tour` of null, Back and Next,
// the left and right arrows too, of the step before or after; Done is an
// `ended` of the tour as well.
const stepsOf = (el) => [...el.querySelectorAll(".vx-tour-step")]
  .filter((s) => s.parentElement?.closest(".vx-tour") === el);
const touring = (el) => {
  if (el.$touring) return;
  el.$touring = true;
  if (el.$step === undefined) el.$step = el.dataset.step === undefined ? null : Number(el.dataset.step);
  const set = (node, key, v) => { if (node && node[key] !== v) node[key] = v; };
  el.$show = () => {
    const steps = stepsOf(el);
    steps.forEach((step, i) => {
      const b = step.querySelector(":scope > .vx-tour-bubble");
      if (!b) return;
      if (i !== el.$step) {
        if (b.matches(":popover-open")) b.hidePopover();
        return;
      }
      set(b.querySelector(".vx-tour-count"), "textContent", `${i + 1} of ${steps.length}`);
      set(b.querySelector(".vx-tour-back"), "disabled", i === 0);
      set(b.querySelector(".vx-tour-next"), "textContent", i + 1 === steps.length ? "Done" : "Next");
      const opening = !b.matches(":popover-open");
      if (opening) b.showPopover();
      const a = step.getBoundingClientRect(), r = b.getBoundingClientRect();
      const below = a.bottom + 8 + r.height <= innerHeight;
      b.style.left = Math.max(8, Math.min(a.left, innerWidth - r.width - 8)) + "px";
      b.style.top = Math.max(8, below ? a.bottom + 8 : a.top - r.height - 8) + "px";
      if (opening) b.focus({ preventScroll: true });
    });
  };
  // The step the press or key in a bubble of this tour goes to: none for
  // Skip, and past the last, which ends the walk.
  const go = (e, to) => {
    const bubble = e.target.closest?.(".vx-tour-bubble");
    const steps = stepsOf(el);
    const at = bubble ? steps.indexOf(bubble.parentElement) : -1;
    if (at < 0) return false;
    const next = to(at, steps.length);
    if (next === undefined) return true;
    el.dispatchEvent(new CustomEvent("viso-tour", { detail: next < steps.length ? next : null }));
    if (next === steps.length) el.dispatchEvent(new Event("ended"));
    return true;
  };
  const skip = () => null, back = (at) => (at > 0 ? at - 1 : undefined), on = (at) => at + 1;
  el.addEventListener("click", (e) => {
    const b = e.target.closest?.("button");
    if (!b || b.disabled) return;
    if (b.classList.contains("vx-tour-skip")) go(e, skip);
    else if (b.classList.contains("vx-tour-back")) go(e, back);
    else if (b.classList.contains("vx-tour-next")) go(e, on);
  });
  el.addEventListener("keydown", (e) => {
    const to = { Escape: skip, ArrowLeft: back, ArrowRight: on }[e.key];
    if (!to || !go(e, to)) return;
    e.preventDefault();
    e.stopPropagation();
  });
  new MutationObserver(() => el.$show()).observe(el, { childList: true, subtree: true });
  el.$show();
};
// A splitter's bar: a drag moves it under the pointer, the grab point
// held; the arrows step it 10px (Shift 50), Home and End send it to the
// ends, and Enter folds the leading pane and back. Neither pane goes below
// its least. Each move sizes the panes either side, and is a `viso-split`
// of the splitter with where the bar stands: `{ t, f: [v] }`, a share (0),
// or the leading (1) or the trailing (2) pane's extent.
const splitting = (bar) => {
  if (bar.$splitting) return;
  bar.$splitting = true;
  bar.$at ??= { t: Number(bar.dataset.kind ?? 0), v: Number(bar.dataset.at ?? 0.5) };
  const root = () => bar.parentElement;
  const column = () => bar.dataset.axis === "column";
  const room = () => {
    const r = root().getBoundingClientRect(), b = bar.getBoundingClientRect();
    const rtl = !column() && getComputedStyle(root()).direction === "rtl";
    return column()
      ? { start: r.top, free: r.height - b.height, rtl }
      : { start: rtl ? r.right : r.left, free: r.width - b.width, rtl };
  };
  const least = () => [Number(bar.dataset.minLead ?? 0), Number(bar.dataset.minTrail ?? 0)];
  const leadOf = ({ t, v }, free) => (t === 0 ? v * free : t === 1 ? v : free - v);
  bar.$show = () => {
    const lead = bar.previousElementSibling, trail = bar.nextElementSibling;
    if (!lead || !trail) return;
    const { t, v } = bar.$at;
    const [a, b] = t === 0 ? [`${v} 1 0px`, `${1 - v} 1 0px`] : t === 1 ? [`0 0 ${v}px`, "1 1 0px"] : ["1 1 0px", `0 0 ${v}px`];
    const zero = column() ? "minHeight" : "minWidth";
    lead.style.flex = a;
    trail.style.flex = b;
    lead.style[zero] = trail.style[zero] = "0";
    bar.setAttribute("aria-orientation", column() ? "horizontal" : "vertical");
    if (t === 0) {
      bar.setAttribute("aria-valuenow", String(Math.round(v * 1000) / 10));
      bar.setAttribute("aria-valuemin", "0");
      bar.setAttribute("aria-valuemax", "100");
    } else {
      bar.setAttribute("aria-valuenow", String(v));
      bar.removeAttribute("aria-valuemin");
      bar.removeAttribute("aria-valuemax");
    }
  };
  const place = (lead, free) => {
    const [lo, tail] = least(), hi = free - tail;
    lead = lo > hi ? (lo + tail > 0 ? (free * lo) / (lo + tail) : free / 2) : Math.min(Math.max(lead, lo), hi);
    const t = bar.$at.t, v = t === 0 ? (free > 0 ? lead / free : 0.5) : t === 1 ? lead : free - lead;
    if (v === bar.$at.v) return;
    bar.$at = { t, v };
    bar.$show();
    root().dispatchEvent(new CustomEvent("viso-split", { detail: { t, f: [v] } }));
  };
  let grab = null;
  const main = (e) => (column() ? e.clientY : e.clientX);
  bar.addEventListener("pointerdown", (e) => {
    if (e.button !== 0) return;
    const b = bar.getBoundingClientRect();
    grab = main(e) - (column() ? b.top : room().rtl ? b.right : b.left);
    bar.setPointerCapture?.(e.pointerId);
    bar.classList.add("vx-dragging");
    bar.focus({ preventScroll: true });
    e.preventDefault();
  });
  bar.addEventListener("pointermove", (e) => {
    if (grab === null) return;
    const { start, free, rtl } = room();
    place(rtl ? start - (main(e) - grab) : main(e) - grab - start, free);
  });
  const drop = () => { grab = null; bar.classList.remove("vx-dragging"); };
  bar.addEventListener("pointerup", drop);
  bar.addEventListener("pointercancel", drop);
  let unfolded = null;
  bar.addEventListener("keydown", (e) => {
    const { free, rtl } = room(), now = leadOf(bar.$at, free), step = e.shiftKey ? 50 : 10;
    const ahead = { ArrowRight: !rtl, ArrowLeft: rtl, ArrowDown: true, ArrowUp: false }[e.key];
    let lead;
    if (e.key === "Home") lead = 0;
    else if (e.key === "End") lead = free;
    else if (e.key === "Enter") {
      if (unfolded === null || now > least()[0] + 0.5) { unfolded = now; lead = 0; }
      else { lead = unfolded; unfolded = null; }
    } else if (ahead !== undefined) lead = ahead ? now + step : now - step;
    else return;
    if (e.key !== "Enter") unfolded = null;
    e.preventDefault();
    e.stopPropagation();
    place(lead, free);
  });
  bar.$show();
};
// A data grid: its rows' text under its columns' headers, each row a CSS
// grid of the columns' widths. A press on a sortable header sorts the rows
// by its column (numbers by their value, other text by its letters), again
// the other way; a press on a row selects it (Shift a range, the primary
// modifier one more) and a second press activates its cell. Up and Down
// move the selection, Home and End go to the ends, Enter activates. Every
// row it reports is the data row's place among the rows: a `viso-grid-
// select` of those selected, a `viso-grid-sort` and a `viso-grid-activate`
// of the element.
const gridding = (el) => {
  if (el.$gridding) return;
  el.$gridding = true;
  el.$rows = [];
  el.$columns = [];
  el.$order = [];
  el.$sort = null;
  el.$selected = [];
  el.$cursor = -1;
  el.$anchor = -1;
  el.$column = 0;
  const body = node("div");
  body.className = "vx-grid-body";
  el.replaceChildren(body);
  const NUMBER = /^[+-]?(\d+\.?\d*|\.\d+)([eE][+-]?\d+)?$/;
  const cell = (data, c) => text(el.$rows[data]?.[c] ?? "");
  const compare = (a, b) => {
    const [x, y] = [a.trim(), b.trim()];
    if (NUMBER.test(x) && NUMBER.test(y)) return Number(x) - Number(y);
    const [p, q] = [a.toLowerCase(), b.toLowerCase()];
    return p < q ? -1 : p > q ? 1 : a < b ? -1 : a > b ? 1 : 0;
  };
  el.$arrange = () => {
    const order = el.$rows.map((_, i) => i);
    if (el.$sort) {
      const { column, descending } = el.$sort;
      order.sort((a, b) => compare(cell(a, column), cell(b, column)));
      if (descending) order.reverse();
    }
    el.$order = order;
  };
  el.$render = () => {
    const tracks = el.$columns.map((c) => `${Number(c.f[1] ?? 120)}px`).join(" ");
    const head = node("div");
    head.className = "vx-grid-row vx-grid-head";
    head.setAttribute("role", "row");
    head.style.gridTemplateColumns = tracks;
    el.$columns.forEach((c, i) => {
      const h = node("div");
      h.className = "vx-grid-header";
      h.setAttribute("role", "columnheader");
      h.dataset.column = String(i);
      if (truth(c.f[2])) h.dataset.sortable = "";
      const sorted = el.$sort?.column === i;
      h.setAttribute("aria-sort", sorted ? (el.$sort.descending ? "descending" : "ascending") : "none");
      h.textContent = text(c.f[0]) + (sorted ? (el.$sort.descending ? " ▾" : " ▴") : "");
      head.append(h);
    });
    const rows = el.$order.map((data, shown) => {
      const row = node("div");
      row.className = "vx-grid-row";
      row.setAttribute("role", "row");
      row.dataset.row = String(shown);
      row.style.gridTemplateColumns = tracks;
      row.setAttribute("aria-selected", String(el.$selected.includes(data)));
      if (shown === el.$cursor) row.dataset.cursor = "";
      el.$columns.forEach((c, i) => {
        const td = node("div");
        td.className = "vx-grid-cell";
        td.setAttribute("role", "gridcell");
        td.dataset.column = String(i);
        td.dataset.align = ["start", "center", "end"][Number(c.f[3] ?? 0)] ?? "start";
        td.textContent = cell(data, i);
        row.append(td);
      });
      return row;
    });
    body.replaceChildren(head, ...rows);
    el.setAttribute("aria-rowcount", String(el.$rows.length + 1));
  };
  const report = (name, detail) => el.dispatchEvent(new CustomEvent(name, { detail }));
  const select = (shown, how) => {
    const data = el.$order[shown];
    if (data === undefined) return;
    let next;
    if (how === "toggle") next = el.$selected.includes(data) ? el.$selected.filter((r) => r !== data) : [...el.$selected, data];
    else if (how === "range") {
      const from = el.$anchor < 0 ? shown : el.$anchor;
      next = el.$order.slice(Math.min(from, shown), Math.max(from, shown) + 1);
    } else next = [data];
    if (how !== "range") el.$anchor = shown;
    el.$cursor = shown;
    next.sort((a, b) => a - b);
    const same = next.length === el.$selected.length && next.every((r, i) => r === el.$selected[i]);
    el.$selected = next;
    el.$render();
    el.querySelector(`[data-row="${shown}"]`)?.scrollIntoView?.({ block: "nearest" });
    if (!same) report("viso-grid-select", next.map((r) => BigInt(r)));
  };
  const activate = (shown, column) => {
    const data = el.$order[shown];
    if (data !== undefined) report("viso-grid-activate", rec([BigInt(data), BigInt(column)]));
  };
  el.addEventListener("click", (e) => {
    const header = e.target.closest?.(".vx-grid-header");
    if (header && el.contains(header)) {
      if (!header.hasAttribute("data-sortable")) return;
      const column = Number(header.dataset.column);
      const cursor = el.$order[el.$cursor];
      el.$sort = { column, descending: el.$sort?.column === column && !el.$sort.descending };
      el.$arrange();
      if (cursor !== undefined) el.$cursor = el.$order.indexOf(cursor);
      el.$render();
      report("viso-grid-sort", rec([BigInt(column), bool(el.$sort.descending)]));
      return;
    }
    const row = e.target.closest?.(".vx-grid-row");
    if (!row || !el.contains(row) || row.classList.contains("vx-grid-head")) return;
    const shown = Number(row.dataset.row);
    el.$column = Number(e.target.closest(".vx-grid-cell")?.dataset.column ?? 0);
    const primary = e.ctrlKey || e.metaKey;
    if (e.detail >= 2 && !e.shiftKey && !primary) return activate(shown, el.$column);
    select(shown, e.shiftKey ? "range" : primary ? "toggle" : "one");
  });
  el.addEventListener("keydown", (e) => {
    if (e.altKey || e.target !== el || !el.$order.length) return;
    const last = el.$order.length - 1, at = el.$cursor;
    const go = (to) => select(Math.max(0, Math.min(last, to)), e.shiftKey ? "range" : "one");
    if (e.key === "ArrowDown") go(at + 1);
    else if (e.key === "ArrowUp") go(at < 0 ? 0 : at - 1);
    else if (e.key === "Home") go(0);
    else if (e.key === "End") go(last);
    else if ((e.key === "Enter" || e.key === "F2") && at >= 0) activate(at, el.$column);
    else if (e.key === " " && at >= 0) select(at, "toggle");
    else return;
    e.preventDefault();
  });
  el.$render();
};
// A command palette: a layer over the window, its panel near the top, a
// field over the commands its query matches — a fuzzy match on the
// category and title, letters in order, word starts and runs of them
// scoring higher, the letters matched lit — or, with no query, every one,
// those run lately first. Up and Down move the highlight, Enter or a click
// runs it; Escape or a press outside closes it, the focus going back. A
// command's chord runs it anywhere on the page, as a window key shortcut
// does. Running one reports a `viso-palette-run` of its id, and closing
// itself a `viso-palette-open` of false.
const PALETTE_ROWS = 8;
const CHORD_KEYS = ["", "Enter", "Escape", "Tab", "Backspace", "Delete", " ", "ArrowUp", "ArrowDown", "ArrowLeft", "ArrowRight", "Home", "End", "PageUp", "PageDown"];
// A `KeyChord` as `data-chord` spells it, or null.
const chordOf = (v) => {
  if (!v || !v.f) return null;
  const [key, ...flags] = v.f;
  let out = "";
  ["primary", "shift", "alt", "control"].forEach((n, i) => { if (truth(flags[i] ?? null)) out += n + "+"; });
  if (typeof key === "bigint") return CHORD_KEYS[Number(key)] ? out + CHORD_KEYS[Number(key)] : null;
  if (!key || !key.f) return null;
  const n = Number(key.f[0]);
  if (key.t === 15) return out + "F" + n;
  if (key.t !== 0) return null;
  const c = String.fromCodePoint(n);
  if (/^[a-z]$/i.test(c)) return out + "Key" + c.toUpperCase();
  if (/^[0-9]$/.test(c)) return out + "Digit" + c;
  return out + c;
};
const lower1 = (c) => [...c.toLowerCase()][0] ?? c;
const ALNUM = /[\p{L}\p{N}]/u;
// How well `query` (lower-case characters, no spaces) matches `text`, as
// the Rust palette scores it, with the characters matched; null for none.
const fuzzy = (query, text) => {
  const chars = [...text], low = chars.map(lower1);
  const m = query.length, n = chars.length, NONE = -1e9, GAP = 1;
  if (!m || m > n) return null;
  const upper = (c) => c !== c.toLowerCase() && c === c.toUpperCase();
  const lowerCase = (c) => c !== c.toUpperCase() && c === c.toLowerCase();
  const starts = (j) => j === 0 || !ALNUM.test(low[j - 1]) || (upper(chars[j]) && lowerCase(chars[j - 1]));
  const best = new Array(m * n).fill(NONE), from = new Array(m * n).fill(-1);
  for (let i = 0; i < m; i++) {
    let run = [NONE, -1];
    for (let j = 0; j < n; j++) {
      if (i > 0 && j >= 2) {
        const k = j - 2, prev = best[(i - 1) * n + k];
        if (prev > NONE && prev + k * GAP > run[0]) run = [prev + k * GAP, k];
      }
      if (low[j] !== query[i]) continue;
      const gain = 1 + (starts(j) ? 8 : 0);
      let score = null;
      if (i === 0) score = [gain - Math.min(j, 10), -1];
      else {
        const prev = best[(i - 1) * n + Math.max(j - 1, 0)];
        if (j > 0 && prev > NONE) score = [prev + gain + 6, j - 1];
        if (run[0] > NONE) {
          const through = run[0] - (j - 1) * GAP + gain;
          if (!score || through > score[0]) score = [through, run[1]];
        }
      }
      if (score) [best[i * n + j], from[i * n + j]] = score;
    }
  }
  let end = -1, top = NONE;
  for (let j = 0; j < n; j++) if (best[(m - 1) * n + j] > top) [end, top] = [j, best[(m - 1) * n + j]];
  if (end < 0) return null;
  const hits = new Array(m);
  for (let i = m - 1, j = end; i >= 0; i--) {
    hits[i] = j;
    if (i > 0) j = from[i * n + j];
  }
  return { score: top * 4 - Math.trunc(Math.min(n - m, 40) / 4), hits };
};
let paletteIds = 0;
const paletting = (el) => {
  if (el.$paletting) return;
  el.$paletting = true;
  el.$commands = [];
  el.$recent = [];
  el.$found = [];
  el.$lit = -1;
  el.$open = false;
  const id = `vx-palette-${++paletteIds}`;
  const layer = node("div");
  layer.className = "vx-palette-layer";
  layer.hidden = true;
  const panel = node("div");
  panel.className = "vx-palette";
  panel.setAttribute("role", "dialog");
  const field = node("input");
  field.type = "search";
  field.className = "vx-palette-field";
  field.placeholder = "Type a command";
  field.autocomplete = "off";
  field.spellcheck = false;
  field.setAttribute("role", "combobox");
  field.setAttribute("aria-autocomplete", "list");
  field.setAttribute("aria-expanded", "true");
  field.setAttribute("aria-controls", id);
  const list = node("div");
  list.className = "vx-palette-list";
  list.id = id;
  list.setAttribute("role", "listbox");
  panel.append(field, list);
  layer.append(panel);
  const keys = [];
  el.replaceChildren(layer);
  el.$name = (name) => {
    for (const n of [panel, field, list]) attr(n, "aria-label", name || "Commands");
  };
  el.$name(null);
  const report = (name, detail) => el.dispatchEvent(new CustomEvent(name, { detail }));
  const run = (c) => {
    el.$recent = [c.id, ...el.$recent.filter((r) => r !== c.id)];
    report("viso-palette-run", c.id);
  };
  el.$light = (row) => {
    el.$lit = row;
    list.querySelectorAll(".vx-palette-row").forEach((r, i) => r.setAttribute("aria-selected", String(i === row)));
    attr(field, "aria-activedescendant", row < 0 ? null : `${id}-${row}`);
  };
  el.$refill = () => {
    const query = [...field.value].filter((c) => !/\s/.test(c)).map(lower1);
    const found = [];
    el.$commands.forEach((c, i) => {
      if (!c.enabled) return;
      const m = query.length ? fuzzy(query, c.shown) : { score: 0, hits: [] };
      if (!m) return;
      const recent = el.$recent.indexOf(c.id);
      found.push({ c, i, recent: recent < 0 ? Infinity : recent, ...m });
    });
    found.sort((a, b) => (query.length ? b.score - a.score : 0) || a.recent - b.recent || a.i - b.i);
    el.$found = found.slice(0, PALETTE_ROWS);
    list.replaceChildren(...el.$found.map(({ c, hits }, r) => {
      const row = node("div");
      row.className = "vx-palette-row";
      row.id = `${id}-${r}`;
      row.setAttribute("role", "option");
      row.dataset.row = String(r);
      const title = node("span");
      title.className = "vx-palette-title";
      const lit = new Set(hits);
      [...c.shown].forEach((ch, at) => {
        if (!lit.has(at)) return title.append(ch);
        const hit = node("span");
        hit.className = "vx-palette-hit";
        hit.textContent = ch;
        title.append(hit);
      });
      row.append(title);
      if (c.chord) {
        const k = node("span");
        k.className = "vx-palette-keys";
        k.textContent = chordText(c.chord);
        row.append(k);
        row.setAttribute("aria-keyshortcuts", c.chord);
      }
      return row;
    }));
    el.$light(el.$found.length ? 0 : -1);
  };
  el.$show = (open) => {
    if (el.$open === open) return;
    el.$open = open;
    layer.hidden = !open;
    if (open) {
      el.$back = document.activeElement;
      field.value = "";
      el.$refill();
      field.focus();
    } else if (el.$back?.isConnected) el.$back.focus();
  };
  const close = () => {
    if (!el.$open) return;
    el.$show(false);
    report("viso-palette-open", bool(false));
  };
  const pick = (row) => {
    const c = el.$found[row]?.c;
    if (!c) return;
    close();
    run(c);
  };
  // The chords that run the commands, the window's to hear.
  el.$keys = () => {
    for (const k of keys.splice(0)) k.remove();
    for (const c of el.$commands) {
      if (!c.enabled || !c.chord) continue;
      const k = node("span");
      k.hidden = true;
      k.dataset.chord = c.chord;
      k.dataset.scope = "window";
      el.append(k);
      keys.push(k);
      shortcut(k, () => run(c));
    }
  };
  field.addEventListener("input", () => el.$refill());
  field.addEventListener("keydown", (e) => {
    const shown = el.$found.length;
    if ((e.key === "ArrowDown" || e.key === "ArrowUp") && shown) {
      const step = e.key === "ArrowDown" ? 1 : shown - 1;
      el.$light(el.$lit < 0 ? 0 : (el.$lit + step) % shown);
    } else if (e.key === "Enter") {
      if (el.$lit >= 0) pick(el.$lit);
    } else if (e.key === "Escape") {
      if (!e.repeat) close();
    } else return;
    e.preventDefault();
    e.stopPropagation();
  });
  list.addEventListener("pointermove", (e) => {
    const row = e.target.closest?.(".vx-palette-row");
    if (row && Number(row.dataset.row) !== el.$lit) el.$light(Number(row.dataset.row));
  });
  list.addEventListener("click", (e) => {
    const row = e.target.closest?.(".vx-palette-row");
    if (row) pick(Number(row.dataset.row));
  });
  layer.addEventListener("pointerdown", (e) => {
    if (e.target !== layer) return;
    e.preventDefault();
    close();
  });
};
// The standard Rust widgets the page script builds whole, by the set the
// export names each by: `make` builds its element once, `set` shows one of
// its own properties.
const KITS = {};
const kit = (el, set) => {
  if (el.$kit) return;
  el.$kit = KITS[set];
  el.$kit.make(el);
};
const tell = (el, name, detail) => el.dispatchEvent(new CustomEvent(name, { detail }));
// A hotkey editor: a button showing its chord the way the platform writes
// it, or None. A press, Enter or Space starts recording; the next key
// pressed (a modifier alone does not count) becomes its chord, a
// `viso-hotkey` of the `KeyChord`. Escape while recording keeps the old
// chord, Backspace or Delete clears it, a `viso-hotkey` of null; the focus
// leaving stops recording.
const PUNCTUATION = { Backquote: "`", Minus: "-", Equal: "=", BracketLeft: "[", BracketRight: "]", Backslash: "\\", Semicolon: ";", Quote: "'", Comma: ",", Period: ".", Slash: "/" };
const MODIFIER_KEYS = new Set(["Shift", "Control", "Alt", "Meta", "CapsLock", "Fn", "OS", "AltGraph"]);
// The `Key` of `e` as a US layout types it unshifted, or null.
const keyOfCode = (e) => {
  const c = e.code;
  if (/^Key[A-Z]$/.test(c)) return { t: 0, f: [BigInt(c.charCodeAt(3) + 32)] };
  if (/^Digit[0-9]$/.test(c)) return { t: 0, f: [BigInt(c.charCodeAt(5))] };
  if (c in PUNCTUATION) return { t: 0, f: [BigInt(PUNCTUATION[c].codePointAt(0))] };
  const at = CHORD_KEYS.indexOf(e.key);
  if (at > 0) return BigInt(at);
  if (/^F([1-9]|1[0-9]|2[0-4])$/.test(e.key)) return { t: 15, f: [BigInt(e.key.slice(1))] };
  return null;
};
KITS.hotkey = {
  make(el) {
    el.$chord = null;
    el.$recording = false;
    el.$name = "Shortcut";
    el.setAttribute("role", "button");
    el.tabIndex = 0;
    el.$show = () => {
      const spelled = el.$chord ? chordOf(el.$chord) : null;
      const shown = el.$recording ? "Type a shortcut…" : spelled ? chordText(spelled) : "None";
      el.textContent = shown;
      el.toggleAttribute("data-recording", el.$recording);
      el.setAttribute("aria-label", el.$name);
      el.setAttribute("aria-description", shown);
    };
    const record = (on) => {
      if (el.$recording === on) return;
      el.$recording = on;
      el.$show();
    };
    el.addEventListener("click", () => {
      record(true);
      el.focus();
    });
    el.addEventListener("blur", () => record(false));
    el.addEventListener("keydown", (e) => {
      if (!el.$recording) {
        if ((e.key === "Enter" || e.key === " ") && !e.repeat) {
          e.preventDefault();
          record(true);
        }
        return;
      }
      e.preventDefault();
      e.stopPropagation();
      if (e.repeat || MODIFIER_KEYS.has(e.key)) return;
      const bare = !e.shiftKey && !e.altKey && !e.ctrlKey && !e.metaKey;
      if (bare && e.key === "Escape") return record(false);
      if (bare && (e.key === "Backspace" || e.key === "Delete")) {
        el.$chord = null;
        record(false);
        return tell(el, "viso-hotkey", null);
      }
      const key = keyOfCode(e);
      if (key === null) return;
      const primary = apple ? e.metaKey : e.ctrlKey;
      el.$chord = rec([key, bool(primary), bool(e.shiftKey), bool(e.altKey), bool(apple && e.ctrlKey)]);
      record(false);
      tell(el, "viso-hotkey", el.$chord);
    });
    el.$show();
  },
  set(el, v, name) {
    if (name === "chord") el.$chord = v;
    else if (name === "label") el.$name = text(v) || "Shortcut";
    el.$show();
  },
};
// A tree select: a field naming the leaf chosen by its path ("Fruit /
// Apple"), or its placeholder, and a panel below it of the tree's rows,
// its entries flat as a file tree's. A press, Enter, Space or Down opens
// the panel, the folders down to the leaf chosen open; a folder row folds
// or shows its children, a leaf row chooses itself, closes the panel and
// reports a `viso-tree-choose` of its key. Up and Down walk the rows that
// show, Right opens a folder or steps in, Left shuts one or steps out,
// Home and End go to the ends; Escape, Tab or a press outside close it.
KITS.treeSelect = {
  make(el) {
    el.$entries = [];
    el.$chosen = null;
    el.$placeholder = "Choose…";
    el.$name = null;
    const open = new Set();
    let cursor = null, rows = [];
    const id = (k) => String(k);
    const field = node("button");
    field.type = "button";
    field.className = "vx-tree-select-field";
    field.setAttribute("aria-haspopup", "tree");
    field.setAttribute("aria-expanded", "false");
    const panel = node("div");
    panel.className = "vx-tree-select-panel vx-popover";
    panel.popover = "manual";
    panel.setAttribute("role", "tree");
    el.replaceChildren(field, panel);
    const byKey = () => new Map(el.$entries.map((e) => [id(e.f[0]), e]));
    const folder = (e) => truth(e?.f[3] ?? null);
    const parentOf = (e) => (e.f[2] === null || e.f[2] === undefined ? null : id(e.f[2]));
    // The key of the folder `k` is in, or null.
    const up = (all, k) => { const e = all.get(k); return e ? parentOf(e) : null; };
    const shown = () => panel.matches(":popover-open");
    el.$show = () => {
      const all = byKey(), names = [];
      for (let k = el.$chosen, seen = 0; all.has(k) && seen < all.size; seen++, k = up(all, k)) names.unshift(text(all.get(k).f[1]));
      field.textContent = names.length ? names.join(" / ") : el.$placeholder;
      field.classList.toggle("vx-tree-select-none", !names.length);
      attr(field, "aria-label", el.$name);
      attr(panel, "aria-label", el.$name);
    };
    const render = () => {
      const all = byKey(), kids = new Map(), roots = [];
      for (const e of el.$entries) {
        const p = parentOf(e);
        if (p === null) roots.push(e);
        else if (folder(all.get(p))) (kids.get(p) ?? kids.set(p, []).get(p)).push(e);
      }
      const out = [], stack = roots.map((e) => [e, 0]).reverse();
      while (stack.length) {
        const [e, depth] = stack.pop();
        out.push([e, depth]);
        const k = id(e.f[0]);
        if (folder(e) && open.has(k)) stack.push(...(kids.get(k) ?? []).map((c) => [c, depth + 1]).reverse());
      }
      rows = out.map(([e]) => id(e.f[0]));
      if (!rows.includes(cursor)) cursor = rows[0] ?? null;
      panel.replaceChildren(...out.map(([e, depth]) => {
        const k = id(e.f[0]), dir = folder(e);
        const row = node("div");
        row.className = "vx-tree-row";
        row.setAttribute("role", "treeitem");
        row.tabIndex = k === cursor ? 0 : -1;
        row.dataset.key = k;
        row.setAttribute("aria-level", String(depth + 1));
        row.style.paddingInlineStart = `${depth * 16 + 4}px`;
        if (dir) row.setAttribute("aria-expanded", String(open.has(k)));
        else row.setAttribute("aria-selected", String(k === el.$chosen));
        const mark = document.createElementNS("http://www.w3.org/2000/svg", "svg");
        mark.setAttribute("class", "vx-tree-chevron");
        mark.setAttribute("viewBox", "0 0 16 16");
        mark.setAttribute("aria-hidden", "true");
        if (dir) P.icon(mark, open.has(k) ? 5 : 7);
        const words = node("span");
        words.textContent = text(e.f[1]);
        row.append(mark, words);
        return row;
      }));
    };
    const focusCursor = () => panel.querySelector(`[data-key="${CSS.escape(cursor ?? "")}"]`)?.focus();
    const place = () => {
      if (!shown()) return;
      const a = field.getBoundingClientRect();
      panel.style.minWidth = a.width + "px";
      const { x, y } = against(a, panel.getBoundingClientRect(), 1, 4, getComputedStyle(el).direction === "rtl");
      panel.style.left = x + "px";
      panel.style.top = y + "px";
    };
    const show = (on, focus) => {
      if (on === shown()) return;
      field.setAttribute("aria-expanded", String(on));
      if (!on) {
        panel.hidePopover();
        if (focus) field.focus();
        return;
      }
      const all = byKey();
      for (let k = up(all, el.$chosen), seen = 0; k !== null && seen < all.size; seen++, k = up(all, k)) open.add(k);
      cursor = all.has(el.$chosen) ? el.$chosen : null;
      render();
      panel.showPopover();
      place();
      focusCursor();
    };
    const fold = (k, on) => {
      if (on) open.add(k);
      else open.delete(k);
      cursor = k;
      render();
      focusCursor();
    };
    const take = (k) => {
      const e = byKey().get(k);
      if (!e) return;
      if (folder(e)) return fold(k, !open.has(k));
      el.$chosen = k;
      el.$show();
      show(false, true);
      tell(el, "viso-tree-choose", BigInt(k));
    };
    field.addEventListener("click", () => show(!shown(), true));
    field.addEventListener("keydown", (e) => {
      if (e.key === "ArrowDown" && !shown()) {
        e.preventDefault();
        show(true);
      }
    });
    panel.addEventListener("click", (e) => {
      const row = e.target.closest?.(".vx-tree-row");
      if (row) take(row.dataset.key);
    });
    panel.addEventListener("keydown", (e) => {
      const at = rows.indexOf(cursor), all = byKey(), now = all.get(cursor);
      const go = (to) => {
        cursor = rows[Math.min(Math.max(to, 0), rows.length - 1)] ?? null;
        render();
        focusCursor();
      };
      if (e.key === "Escape" || e.key === "Tab") show(false, true);
      else if (e.key === "ArrowDown") go(at + 1);
      else if (e.key === "ArrowUp") go(at - 1);
      else if (e.key === "Home") go(0);
      else if (e.key === "End") go(rows.length - 1);
      else if (e.key === "ArrowRight" && folder(now)) {
        if (!open.has(cursor)) fold(cursor, true);
        else if (up(all, rows[at + 1]) === cursor) go(at + 1);
      } else if (e.key === "ArrowLeft" && now) {
        if (folder(now) && open.has(cursor)) fold(cursor, false);
        else if (parentOf(now) !== null) go(rows.indexOf(parentOf(now)));
      } else if ((e.key === "Enter" || e.key === " ") && cursor !== null) take(cursor);
      else return;
      e.preventDefault();
      e.stopPropagation();
    });
    document.addEventListener("pointerdown", (e) => {
      if (shown() && !el.contains(e.target)) show(false);
    }, true);
    addEventListener("scroll", place, true);
    el.$render = () => { if (shown()) render(); };
    el.$show();
  },
  set(el, v, name) {
    if (name === "entries") el.$entries = v ?? [];
    else if (name === "selected") el.$chosen = v === null ? null : String(v);
    else if (name === "placeholder") el.$placeholder = text(v) || "Choose…";
    else if (name === "label") el.$name = v === null || v === "" ? null : text(v);
    el.$show();
    el.$render();
  },
};
// A transfer: two lists side by side, each a column of rows under its
// title, and between them a button moving the rows marked across to the
// right and one moving them back. A press, Enter or Space marks or clears
// a row; Up and Down walk a list. Each move reports a `viso-transfer` of
// the places of the items on the right, in order.
KITS.transfer = {
  make(el) {
    el.$items = [];
    el.$right = new Set();
    el.$marked = new Set();
    el.$titles = ["Available", "Chosen"];
    const side = (right) => {
      const list = node("div");
      list.className = "vx-transfer-list";
      list.setAttribute("role", "listbox");
      list.setAttribute("aria-multiselectable", "true");
      const title = node("div");
      title.className = "vx-transfer-title";
      const rows = node("div");
      rows.className = "vx-transfer-rows";
      list.append(title, rows);
      list.$right = right;
      return list;
    };
    const lists = [side(false), side(true)];
    const moves = node("div");
    moves.className = "vx-transfer-moves";
    const across = node("button"), back = node("button");
    across.type = back.type = "button";
    across.className = back.className = "vx-transfer-move";
    across.textContent = "›";
    back.textContent = "‹";
    moves.append(across, back);
    el.replaceChildren(lists[0], moves, lists[1]);
    el.$render = () => {
      lists.forEach((list, s) => {
        const [title, rows] = list.children;
        title.textContent = el.$titles[s];
        list.setAttribute("aria-label", el.$titles[s]);
        const focus = document.activeElement?.closest?.(".vx-transfer-row");
        const kept = focus && rows.contains(focus) ? focus.dataset.at : null;
        rows.replaceChildren(...el.$items.flatMap((item, i) => {
          if (el.$right.has(i) !== list.$right) return [];
          const row = node("div");
          row.className = "vx-transfer-row";
          row.setAttribute("role", "option");
          row.tabIndex = -1;
          row.dataset.at = String(i);
          row.setAttribute("aria-selected", String(el.$marked.has(i)));
          row.textContent = item;
          return [row];
        }));
        const first = rows.querySelector(kept === null ? ".vx-transfer-row" : `[data-at="${kept}"]`) ?? rows.firstElementChild;
        if (first) first.tabIndex = 0;
        if (kept !== null) first?.focus();
      });
      const marked = (right) => [...el.$marked].some((i) => el.$right.has(i) === right);
      across.disabled = !marked(false);
      back.disabled = !marked(true);
      across.setAttribute("aria-label", "Move to the right");
      back.setAttribute("aria-label", "Move to the left");
    };
    const move = (right) => {
      const going = [...el.$marked].filter((i) => el.$right.has(i) !== right);
      if (!going.length) return;
      for (const i of going) {
        if (right) el.$right.add(i);
        else el.$right.delete(i);
        el.$marked.delete(i);
      }
      el.$render();
      tell(el, "viso-transfer", [...el.$right].sort((a, b) => a - b).map(BigInt));
    };
    across.addEventListener("click", () => move(true));
    back.addEventListener("click", () => move(false));
    const mark = (row) => {
      const i = Number(row.dataset.at);
      if (el.$marked.has(i)) el.$marked.delete(i);
      else el.$marked.add(i);
      row.focus();
      el.$render();
    };
    for (const list of lists) {
      list.addEventListener("click", (e) => {
        const row = e.target.closest?.(".vx-transfer-row");
        if (row) mark(row);
      });
      list.addEventListener("keydown", (e) => {
        const row = e.target.closest?.(".vx-transfer-row");
        if (!row) return;
        const all = [...list.querySelectorAll(".vx-transfer-row")], at = all.indexOf(row);
        const to = { ArrowDown: at + 1, ArrowUp: at - 1, Home: 0, End: all.length - 1 }[e.key];
        if (e.key === "Enter" || e.key === " ") mark(row);
        else if (to !== undefined) {
          const next = all[Math.min(Math.max(to, 0), all.length - 1)];
          row.tabIndex = -1;
          next.tabIndex = 0;
          next.focus();
        } else return;
        e.preventDefault();
      });
    }
    el.$render();
  },
  set(el, v, name) {
    if (name === "items") {
      el.$items = (v ?? []).map(text);
      const len = el.$items.length;
      el.$right = new Set([...el.$right].filter((i) => i < len));
      el.$marked = new Set([...el.$marked].filter((i) => i < len));
    } else if (name === "right") {
      el.$right = new Set((v ?? []).map(Number).filter((i) => i >= 0 && i < el.$items.length));
    } else if (name === "left_title") el.$titles[0] = text(v) || "Available";
    else if (name === "right_title") el.$titles[1] = text(v) || "Chosen";
    el.$render();
  },
};
// A property inspector: its properties in groups under their headings,
// each row a name beside the editor its value takes — a switch for a flag,
// a number field within its range by its step, a text field, a select of
// its choices, a colour input. Each edit reports a `viso-properties` of
// every property, the one edited holding its new value, and a
// `viso-property-edit` of the edit alone; the properties written back
// equal, it is not built again, so an editor keeps the focus.
const hexOf = (v) => "#" + (Number(BigInt.asUintN(32, v ?? 0n)) >>> 8).toString(16).padStart(6, "0");
KITS.inspector = {
  make(el) {
    el.$props = [];
    el.setAttribute("role", "group");
    el.setAttribute("aria-label", "Properties");
    const edit = (i, value) => {
      const p = el.$props[i];
      el.$props = el.$props.map((q, j) => (j === i ? { ...q, f: [q.f[0], q.f[1], value, q.f[3]] } : q));
      tell(el, "viso-properties", el.$props);
      tell(el, "viso-property-edit", rec([p.f[0], value]));
    };
    const editor = (i, name, v) => {
      const [first, ...rest] = v.f;
      let input;
      if (v.t === 0) {
        input = node("input");
        input.type = "checkbox";
        input.setAttribute("role", "switch");
        input.className = "vx-switch";
        input.checked = truth(first);
        input.addEventListener("change", () => edit(i, { t: 0, f: [bool(input.checked)] }));
      } else if (v.t === 1) {
        const [min, max, step] = rest.map(Number);
        input = node("input");
        input.type = "number";
        Object.assign(input, { min, max, step, value: String(Number(first)) });
        input.addEventListener("change", () => {
          const n = Number(input.value);
          if (!Number.isFinite(n)) return;
          const kept = Math.min(Math.max(n, min), max);
          if (kept !== n) input.value = String(kept);
          edit(i, { t: 1, f: [kept, min, max, step] });
        });
      } else if (v.t === 2) {
        input = node("input");
        input.type = "text";
        input.value = text(first);
        input.addEventListener("input", () => edit(i, { t: 2, f: [input.value] }));
      } else if (v.t === 3) {
        input = node("select");
        (first ?? []).forEach((o, at) => input.append(Object.assign(node("option"), { value: String(at), textContent: text(o) })));
        input.selectedIndex = Number(rest[0] ?? 0n);
        input.addEventListener("change", () => edit(i, { t: 3, f: [first, BigInt(input.selectedIndex)] }));
      } else {
        input = node("input");
        input.type = "color";
        input.value = hexOf(first);
        const alpha = BigInt.asUintN(8, first ?? 255n);
        input.addEventListener("input", () => {
          const rgb = BigInt(parseInt(input.value.slice(1), 16) || 0);
          edit(i, { t: 4, f: [(rgb << 8n) | alpha] });
        });
      }
      input.classList.add("vx-inspector-editor");
      input.setAttribute("aria-label", name);
      return input;
    };
    el.$render = () => {
      const out = [];
      let group = "";
      el.$props.forEach((p, i) => {
        const [, name, value, g] = p.f;
        if (text(g) !== group) {
          group = text(g);
          if (group) {
            const h = node("div");
            h.className = "vx-inspector-group";
            h.setAttribute("role", "heading");
            h.setAttribute("aria-level", "3");
            h.textContent = group;
            out.push(h);
          }
        }
        const row = node("div");
        row.className = "vx-inspector-row";
        const label = node("span");
        label.className = "vx-inspector-name";
        label.textContent = text(name);
        row.append(label, editor(i, text(name), value));
        out.push(row);
      });
      el.replaceChildren(...out);
    };
  },
  set(el, v, name) {
    if (name === "name_width") return el.style.setProperty("--vx-inspector-names", (v === null ? 120 : Number(v)) + "px");
    if (name !== "properties") return;
    const next = v ?? [];
    if (el.$built && $.eq(next, el.$props)) return;
    el.$built = true;
    el.$props = next;
    el.$render();
  },
};
// A waveform: the envelope of its samples as bars `bar` wide and `gap`
// apart (none wide: a filled envelope), the part played lit. Seekable, it
// is a slider: a press or a drag seeks to the point under the pointer,
// Left and Right step by a twentieth, Page Up and Page Down by a fifth,
// Home and End go to the ends, each a `viso-seek` of the part played.
const SVG = "http://www.w3.org/2000/svg";
KITS.wave = {
  make(el) {
    el.$samples = [];
    el.$played = 0;
    el.$bar = 2;
    el.$gap = 2;
    el.$name = "Waveform";
    const svg = document.createElementNS(SVG, "svg");
    svg.setAttribute("class", "vx-wave-bars");
    svg.setAttribute("aria-hidden", "true");
    el.replaceChildren(svg);
    let bars = [];
    const light = () => {
      const lit = el.$played * bars.length;
      bars.forEach((b, i) => b.setAttribute("class", i + 0.5 < lit ? "vx-wave-played" : "vx-wave-track"));
      const seekable = el.hasAttribute("data-seekable");
      attr(el, "role", seekable ? "slider" : "img");
      attr(el, "tabindex", seekable ? "0" : null);
      attr(el, "aria-label", el.$name);
      for (const [a, n] of [["aria-valuemin", 0], ["aria-valuemax", 1], ["aria-valuenow", el.$played]]) attr(el, a, seekable ? String(n) : null);
      attr(el, "aria-valuetext", seekable ? Math.round(el.$played * 100) + "%" : null);
    };
    el.$draw = () => {
      const w = el.clientWidth, h = el.clientHeight, s = el.$samples, n = s.length;
      const bar = el.$bar, pitch = bar > 0 ? bar + Math.max(el.$gap, 0) : 1;
      const columns = Math.max(Math.floor(w / pitch), 0);
      svg.setAttribute("viewBox", `0 0 ${w} ${h}`);
      const rtl = getComputedStyle(el).direction === "rtl", mid = h / 2;
      bars = [];
      for (let c = 0; n && c < columns; c++) {
        const from = Math.floor((c * n) / columns), to = Math.min(Math.max(Math.floor(((c + 1) * n) / columns), from + 1), n);
        let lo = Infinity, hi = -Infinity;
        for (let i = from; i < to; i++) {
          const v = Math.min(Math.max(Number(s[i]) || 0, -1), 1);
          lo = Math.min(lo, v);
          hi = Math.max(hi, v);
        }
        const x = (rtl ? columns - 1 - c : c) * pitch;
        const r = document.createElementNS(SVG, "rect");
        if (bar > 0) {
          const tall = Math.min(Math.max(Math.max(Math.abs(lo), Math.abs(hi)) * h, bar), h);
          Object.entries({ x, y: mid - tall / 2, width: bar, height: tall, rx: bar / 2 }).forEach(([k, v]) => r.setAttribute(k, String(v)));
        } else {
          const top = mid - hi * mid, bottom = mid - lo * mid;
          Object.entries({ x, y: top, width: 1, height: Math.max(bottom - top, 1) }).forEach(([k, v]) => r.setAttribute(k, String(v)));
        }
        bars.push(r);
      }
      svg.replaceChildren(...bars);
      light();
    };
    el.$light = light;
    const seek = (f) => {
      const to = Math.min(Math.max(f, 0), 1);
      if (to === el.$played) return;
      el.$played = to;
      light();
      tell(el, "viso-seek", to);
    };
    const at = (e) => {
      const r = el.getBoundingClientRect(), f = (e.clientX - r.left) / Math.max(r.width, 1);
      return getComputedStyle(el).direction === "rtl" ? 1 - f : f;
    };
    el.addEventListener("pointerdown", (e) => {
      if (!el.hasAttribute("data-seekable") || e.button !== 0) return;
      el.setPointerCapture?.(e.pointerId);
      el.focus();
      seek(at(e));
    });
    el.addEventListener("pointermove", (e) => {
      if (el.hasPointerCapture?.(e.pointerId)) seek(at(e));
    });
    el.addEventListener("keydown", (e) => {
      if (!el.hasAttribute("data-seekable")) return;
      const rtl = getComputedStyle(el).direction === "rtl" ? -1 : 1;
      const by = { ArrowRight: 0.05 * rtl, ArrowLeft: -0.05 * rtl, ArrowUp: 0.05, ArrowDown: -0.05, PageUp: 0.2, PageDown: -0.2 }[e.key];
      if (by !== undefined) seek(el.$played + by);
      else if (e.key === "Home") seek(0);
      else if (e.key === "End") seek(1);
      else return;
      e.preventDefault();
    });
    new ResizeObserver(() => el.$draw()).observe(el);
  },
  set(el, v, name) {
    if (name === "samples") el.$samples = v ?? [];
    else if (name === "played") {
      el.$played = Math.min(Math.max(Number(v ?? 0), 0), 1) || 0;
      return el.$light();
    } else if (name === "seekable") attr(el, "data-seekable", truth(v) ? "" : null);
    else if (name === "bar") el.$bar = Math.max(Number(v ?? 2), 0);
    else if (name === "gap") el.$gap = Math.max(Number(v ?? 2), 0);
    else if (name === "tint") return (el.style.color = v === null ? "" : color(v));
    else if (name === "label") el.$name = text(v) || "Waveform";
    el.$draw();
  },
};
// A voice wave: a row of rounded bars swelling with the level of a voice
// heard and rippling while it speaks, settling to dots in silence; still
// where the reader asks for less motion.
const VOICE_RISE = 0.05, VOICE_FALL = 0.18, SILENT = 1e-3;
KITS.voice = {
  make(el) {
    el.$level = 0;
    el.$shown = 0;
    el.$time = 0;
    el.setAttribute("role", "img");
    el.setAttribute("aria-label", "Voice");
    let last = null, frame = 0;
    const still = matchMedia("(prefers-reduced-motion: reduce)");
    el.$paint = () => {
      const bars = [...el.children], n = bars.length, h = el.clientHeight;
      bars.forEach((b, i) => {
        const w = b.offsetWidth || 1;
        const shape = 0.35 + 0.65 * Math.sin(((i + 0.5) / n) * Math.PI);
        const ripple = 0.65 + 0.35 * Math.sin(el.$time * (7 + (i % 3)) + i * 2.399);
        b.style.height = Math.min(Math.max(el.$shown * shape * ripple * h, w), h) + "px";
      });
    };
    const tick = (now) => {
      frame = 0;
      const dt = last === null ? 0 : Math.min((now - last) / 1000, 0.1);
      last = now;
      const gap = el.$level - el.$shown, tau = gap > 0 ? VOICE_RISE : VOICE_FALL;
      el.$shown = Math.abs(gap) < SILENT ? el.$level : el.$shown + gap * (1 - Math.exp(-dt / tau));
      if (!still.matches) el.$time += dt;
      el.$paint();
      if (el.isConnected && (el.$level > SILENT || el.$shown > SILENT)) frame = requestAnimationFrame(tick);
      else last = null;
    };
    el.$kick = () => {
      if (!frame) frame = requestAnimationFrame(tick);
    };
    el.$bars = (n) => {
      el.replaceChildren(...Array.from({ length: Math.max(n, 1) }, () => Object.assign(node("span"), { className: "vx-voice-bar" })));
      el.style.setProperty("--vx-voice-bars", String(Math.max(n, 1)));
      el.$paint();
    };
    el.$bars(5);
  },
  set(el, v, name) {
    if (name === "level") {
      el.$level = Math.min(Math.max(Number(v ?? 0), 0), 1) || 0;
      el.$kick();
    } else if (name === "bars") el.$bars(Number(v ?? 5n));
    else if (name === "tint") el.style.color = v === null ? "" : color(v);
    else if (name === "label") el.setAttribute("aria-label", text(v) || "Voice");
  },
};
// A radial menu: what it holds, and a ring of its items that a context
// menu's press on it (a secondary click, Control-click on Apple systems, a
// long press on touch) or the menu key opens round the press, clockwise
// from the top in equal wedges round a hole. The pointer lights the wedge
// it points into from the centre, over the ring; a click on a wedge picks
// its item; a click in the hole, a press outside or Escape closes it. A
// press that is still held when it opens sweeps: letting go out of the
// hole picks the wedge it points toward, past the ring too, and back in
// the hole closes it.
// Arrows and Tab move the highlight round the enabled items, Home and End
// to the ends, a letter jumps to the next item starting with it, Enter and
// Space pick it; closing gives the focus back. Each pick is a `viso-radial`
// of the item's place.
const RADIAL = { radius: 96, hole: 30, gap: 3, label: 72 };
const TURN = 2 * Math.PI;
// The wedge of `n` round a ring, clockwise from the top, that `(dx, dy)`
// (y down) points into.
const wedgeAt = (dx, dy, n) => Math.floor(((Math.atan2(dx, -dy) / TURN + 1) % 1) * n + 0.5) % Math.max(n, 1);
KITS.radial = {
  make(el) {
    el.$items = [];
    const R = RADIAL.radius, rr = R - 0.5, h = RADIAL.hole;
    const ring = node("div");
    ring.className = "vx-radial-ring vx-popover";
    ring.popover = "manual";
    ring.setAttribute("role", "menu");
    ring.tabIndex = -1;
    el.append(ring);
    const polar = (r, turn) => [R + r * Math.sin(turn * TURN), R - r * Math.cos(turn * TURN)];
    const wedge = (i, n) => {
      if (n === 1) return `M ${R} ${R - rr} A ${rr} ${rr} 0 1 1 ${R - 0.01} ${R - rr} Z M ${R} ${R - h} A ${h} ${h} 0 1 0 ${R - 0.01} ${R - h} Z`;
      const span = 1 / n, trim = (r) => Math.min(RADIAL.gap / 2 / r / TURN, span / 4);
      const mid = i * span, big = span > 0.5 ? 1 : 0;
      const [x0, y0] = polar(rr, mid - span / 2 + trim(rr)), [x1, y1] = polar(rr, mid + span / 2 - trim(rr));
      const [x2, y2] = polar(h, mid + span / 2 - trim(h)), [x3, y3] = polar(h, mid - span / 2 + trim(h));
      return `M ${x0} ${y0} A ${rr} ${rr} 0 ${big} 1 ${x1} ${y1} L ${x2} ${y2} A ${h} ${h} 0 ${big} 0 ${x3} ${y3} Z`;
    };
    let lit = null, back = null, sweep = null;
    const shown = () => ring.matches(":popover-open");
    const items = () => [...ring.querySelectorAll(".vx-radial-item")];
    const enabled = (i) => truth(el.$items[i]?.f[1] ?? 1n);
    el.$render = () => {
      const n = Math.max(el.$items.length, 1);
      const svg = document.createElementNS(SVG, "svg");
      svg.setAttribute("viewBox", `0 0 ${2 * R} ${2 * R}`);
      svg.setAttribute("aria-hidden", "true");
      const path = (d, cls) => {
        const p = document.createElementNS(SVG, "path");
        p.setAttribute("d", d);
        p.setAttribute("class", cls);
        p.setAttribute("fill-rule", "evenodd");
        return p;
      };
      svg.append(path(Array.from({ length: n }, (_, i) => wedge(i, n)).join(" "), "vx-radial-base"));
      const hub = document.createElementNS(SVG, "circle");
      Object.entries({ cx: R, cy: R, r: h - RADIAL.gap, class: "vx-radial-hub" }).forEach(([k, v]) => hub.setAttribute(k, String(v)));
      svg.append(hub, ...el.$items.map((_, i) => path(wedge(i, n), "vx-radial-lit")));
      ring.replaceChildren(svg, ...el.$items.map((item, i) => {
        const [x, y] = polar((R + h) / 2, i / n);
        const it = node("div");
        it.className = "vx-radial-item";
        it.setAttribute("role", "menuitem");
        it.tabIndex = -1;
        it.textContent = text(item.f[0]);
        it.style.left = x + "px";
        it.style.top = y + "px";
        if (!enabled(i)) it.setAttribute("aria-disabled", "true");
        return it;
      }));
      lit = null;
      light(null);
    };
    const light = (i) => {
      lit = i !== null && enabled(i) ? i : null;
      ring.querySelectorAll(".vx-radial-lit").forEach((p, at) => p.toggleAttribute("data-lit", at === lit));
      if (lit !== null) items()[lit]?.focus();
      else if (shown()) ring.focus();
    };
    const step = (from, by) => {
      const n = el.$items.length;
      const start = from ?? (by > 0 ? -1 : n);
      for (let k = 1; k <= n; k++) {
        const i = (((start + by * k) % n) + n) % n;
        if (enabled(i)) return i;
      }
      return null;
    };
    const open = (x, y, keyboard) => {
      if (shown() || !el.$items.length) return;
      back = document.activeElement;
      ring.showPopover();
      ring.style.left = Math.min(Math.max(x - R, 0), Math.max(innerWidth - 2 * R, 0)) + "px";
      ring.style.top = Math.min(Math.max(y - R, 0), Math.max(innerHeight - 2 * R, 0)) + "px";
      ring.focus();
      light(keyboard ? step(null, 1) : null);
    };
    const close = () => {
      if (!shown()) return;
      light(null);
      ring.hidePopover();
      if (back?.isConnected) back.focus();
    };
    const pick = (i) => {
      if (i === null || !enabled(i)) return;
      close();
      tell(el, "viso-radial", i);
    };
    const toward = (e) => {
      const r = ring.getBoundingClientRect();
      const dx = e.clientX - r.left - R, dy = e.clientY - r.top - R, far = Math.hypot(dx, dy);
      return { at: far < h ? null : wedgeAt(dx, dy, el.$items.length), inside: far <= R, out: far >= h };
    };
    el.addEventListener("contextmenu", (e) => {
      if (ring.contains(e.target)) return e.preventDefault();
      e.preventDefault();
      open(e.clientX, e.clientY, false);
      sweep = shown() && e.buttons ? { moved: false } : null;
    });
    document.addEventListener("pointermove", (e) => {
      if (!sweep || !shown()) return;
      const { at, out } = toward(e);
      if (out) sweep.moved = true;
      light(at);
    }, true);
    document.addEventListener("pointerup", (e) => {
      if (!sweep) return;
      const { moved } = sweep;
      sweep = null;
      if (!moved || !shown()) return;
      e.preventDefault();
      const { at } = toward(e);
      if (at === null) close();
      else pick(at);
    }, true);
    el.addEventListener("keydown", (e) => {
      if (ring.contains(e.target) || shown()) return;
      if (e.key === "ContextMenu" || (e.key === "F10" && e.shiftKey)) {
        e.preventDefault();
        const r = el.getBoundingClientRect();
        open(r.left + R, r.top + R, true);
      }
    });
    ring.addEventListener("pointermove", (e) => {
      if (sweep) return;
      const { at, inside } = toward(e);
      light(inside ? at : null);
    });
    ring.addEventListener("click", (e) => {
      const { at, inside } = toward(e);
      if (!inside || at === null) close();
      else pick(at);
    });
    ring.addEventListener("keydown", (e) => {
      const to = { ArrowRight: 1, ArrowDown: 1, ArrowLeft: -1, ArrowUp: -1, Tab: e.shiftKey ? -1 : 1 }[e.key];
      if (to !== undefined) light(step(lit, to));
      else if (e.key === "Home") light(step(null, 1));
      else if (e.key === "End") light(step(null, -1));
      else if (e.key === "Enter" || e.key === " ") pick(lit);
      else if (e.key === "Escape") close();
      else if ([...e.key].length === 1 && el.$items.length) {
        const c = e.key.toLowerCase(), n = el.$items.length, from = lit === null ? 0 : lit + 1;
        for (let k = 0; k < n; k++) {
          const i = (from + k) % n;
          if (enabled(i) && text(el.$items[i].f[0]).toLowerCase().startsWith(c)) { light(i); break; }
        }
      } else return;
      e.preventDefault();
      e.stopPropagation();
    });
    document.addEventListener("pointerdown", (e) => {
      if (shown() && !sweep && !ring.contains(e.target)) close();
    }, true);
    el.$render();
  },
  set(el, v, name) {
    if (name === "items") {
      el.$items = v ?? [];
      el.$render();
    } else if (name === "label") attr(el.querySelector(".vx-radial-ring"), "aria-label", v === null || v === "" ? null : text(v));
  },
};
// A file tree: its entries, flat, laid out as the rows its open folders
// show, each indented by its depth and a folder's chevron opening or
// closing it. A press selects a row (Shift a range and the primary modifier
// one more, where several can be selected); a second press opens a folder
// or a file. Up and Down walk the rows, Right opens a folder or steps in,
// Left closes one or steps out, Home and End go to the ends, Enter opens
// and Space selects. What the user changes is a `viso-tree-select`, a
// `viso-tree-open`, a `viso-tree-activate` or, for a folder with no
// entries yet as it first opens, a `viso-tree-load` of the element.
const treeing = (el) => {
  if (el.$treeing) return;
  el.$treeing = true;
  el.$entries = [];
  el.$selected = [];
  el.$open = new Set();
  el.$asked = new Set();
  el.$multi = false;
  el.$cursor = null;
  el.$anchor = null;
  el.$rows = [];
  el.$byKey = new Map();
  el.$kids = new Map();
  const id = (k) => String(k);
  const body = node("div");
  body.className = "vx-tree-rows";
  el.replaceChildren(body);
  el.$render = () => {
    const byKey = new Map(), kids = new Map(), roots = [];
    el.$entries.forEach((e) => byKey.set(id(e.f[0]), e));
    el.$entries.forEach((e) => {
      if (byKey.get(id(e.f[0])) !== e) return;
      const p = e.f[2];
      if (p === null || p === undefined) return roots.push(e);
      const folder = byKey.get(id(p));
      if (!folder || !truth(folder.f[3])) return;
      if (!kids.has(id(p))) kids.set(id(p), []);
      kids.get(id(p)).push(e);
    });
    el.$byKey = byKey;
    el.$kids = kids;
    const rows = [], stack = roots.map((e) => [e, 0]).reverse();
    while (stack.length) {
      const [e, depth] = stack.pop();
      rows.push([e, depth]);
      const k = id(e.f[0]);
      if (truth(e.f[3]) && el.$open.has(k)) stack.push(...(kids.get(k) ?? []).map((c) => [c, depth + 1]).reverse());
    }
    el.$rows = rows.map(([e]) => id(e.f[0]));
    if (el.$multi) el.setAttribute("aria-multiselectable", "true");
    else el.removeAttribute("aria-multiselectable");
    body.replaceChildren(...rows.map(([e, depth]) => {
      const k = id(e.f[0]), dir = truth(e.f[3]), open = el.$open.has(k);
      const row = node("div");
      row.className = "vx-tree-row";
      row.setAttribute("role", "treeitem");
      row.dataset.key = k;
      row.setAttribute("aria-level", String(depth + 1));
      row.style.paddingInlineStart = `${depth * 16}px`;
      if (dir) row.setAttribute("aria-expanded", String(open));
      row.setAttribute("aria-selected", String(el.$selected.includes(k)));
      if (k === el.$cursor) row.dataset.cursor = "";
      const mark = document.createElementNS("http://www.w3.org/2000/svg", "svg");
      mark.setAttribute("class", "vx-tree-chevron");
      mark.setAttribute("viewBox", "0 0 16 16");
      mark.setAttribute("aria-hidden", "true");
      if (dir) P.icon(mark, open ? 5 : 7);
      const words = node("span");
      words.textContent = text(e.f[1]);
      row.append(mark, words);
      return row;
    }));
  };
  const report = (name, detail) => el.dispatchEvent(new CustomEvent(name, { detail }));
  const out = (keys) => keys.map((k) => BigInt(k));
  const setOpen = (k, open) => {
    const e = el.$byKey.get(k);
    if (!e || !truth(e.f[3]) || el.$open.has(k) === open) return;
    if (open) el.$open.add(k);
    else el.$open.delete(k);
    el.$render();
    report("viso-tree-open", out([...el.$open]));
    if (open && !truth(e.f[4]) && !el.$kids.get(k)?.length && !el.$asked.has(k)) {
      el.$asked.add(k);
      report("viso-tree-load", BigInt(k));
    }
  };
  const select = (k, how) => {
    let next;
    if (!el.$multi || how === "one") next = [k];
    else if (how === "toggle") next = el.$selected.includes(k) ? el.$selected.filter((s) => s !== k) : [...el.$selected, k];
    else {
      const a = el.$rows.indexOf(el.$anchor ?? k), b = el.$rows.indexOf(k);
      next = el.$rows.slice(Math.min(a, b), Math.max(a, b) + 1);
    }
    if (how !== "range") el.$anchor = k;
    el.$cursor = k;
    const same = next.length === el.$selected.length && next.every((s, i) => s === el.$selected[i]);
    el.$selected = next;
    el.$render();
    el.querySelector(`[data-key="${CSS.escape(k)}"]`)?.scrollIntoView?.({ block: "nearest" });
    if (!same) report("viso-tree-select", out(next));
  };
  el.addEventListener("click", (e) => {
    const row = e.target.closest?.(".vx-tree-row");
    if (!row || !el.contains(row)) return;
    const k = row.dataset.key, dir = row.hasAttribute("aria-expanded"), open = el.$open.has(k);
    if (dir && e.target.closest(".vx-tree-chevron")) {
      el.$cursor = k;
      return setOpen(k, !open);
    }
    const primary = e.ctrlKey || e.metaKey;
    if (e.detail >= 2 && !e.shiftKey && !primary) {
      if (dir) setOpen(k, !open);
      else report("viso-tree-activate", BigInt(k));
      return;
    }
    select(k, e.shiftKey ? "range" : primary ? "toggle" : "one");
  });
  el.addEventListener("keydown", (e) => {
    if (e.altKey || e.target !== el) return;
    const rows = el.$rows;
    if (!rows.length) return;
    const rtl = getComputedStyle(el).direction === "rtl";
    const key = rtl ? ({ ArrowLeft: "ArrowRight", ArrowRight: "ArrowLeft" }[e.key] ?? e.key) : e.key;
    const go = (i) => select(rows[Math.max(0, Math.min(rows.length - 1, i))], e.shiftKey && el.$multi ? "range" : "one");
    let at = rows.indexOf(el.$cursor);
    if (at < 0 && (key === "ArrowDown" || key === "ArrowUp")) {
      go(0);
      return e.preventDefault();
    }
    at = Math.max(0, at);
    const k = rows[at], entry = el.$byKey.get(k), dir = truth(entry.f[3]), open = el.$open.has(k);
    const parent = entry.f[2] === null ? -1 : rows.indexOf(id(entry.f[2]));
    if (key === "ArrowDown") go(at + 1);
    else if (key === "ArrowUp") go(at - 1);
    else if (key === "Home") go(0);
    else if (key === "End") go(rows.length - 1);
    else if (key === "ArrowRight" && dir && !open) setOpen(k, true);
    else if (key === "ArrowRight" && dir && el.$kids.get(k)?.length) go(at + 1);
    else if (key === "ArrowLeft" && dir && open) setOpen(k, false);
    else if (key === "ArrowLeft" && parent >= 0) go(parent);
    else if (key === "Enter" && dir) setOpen(k, !open);
    else if (key === "Enter") report("viso-tree-activate", BigInt(k));
    else if (key === " ") select(k, el.$multi ? "toggle" : "one");
    else return;
    e.preventDefault();
  });
  el.$render();
};
// Adaptive navigation: the page of the destination selected among its
// pages, the rest folded, and its destinations' strip a bar below them
// where the size class at it is compact, a rail before them where medium,
// a sidebar where expanded. A press on a destination selects it, as do the
// arrows along the strip (mirrored right to left), Home and End; each the
// user selects is a `viso-nav` of the element.
const navigating = (el) => {
  if (el.$navigating) return;
  el.$navigating = true;
  el.$selected ??= Number(el.dataset.selected ?? 0);
  const strip = () => el.querySelector(":scope > .vx-nav-strip");
  const items = () => [...(strip()?.querySelectorAll(".vx-nav-item") ?? [])];
  el.$arrange = () => {
    el.dataset.layout = ["bar", "rail", "sidebar"][Number(sizeClass(el))] ?? "bar";
    const pages = [...el.children].find((c) => !c.classList.contains("vx-nav-strip"));
    [...(pages?.children ?? [])].filter((c) => c.tagName !== "TEMPLATE")
      .forEach((page, i) => page.toggleAttribute("data-folded", i !== el.$selected));
    items().forEach((b, i) => {
      const on = i === el.$selected;
      b.setAttribute("aria-selected", String(on));
      b.tabIndex = on ? 0 : -1;
    });
  };
  const select = (to) => {
    if (to === el.$selected) return;
    el.$selected = to;
    el.$arrange();
    el.dispatchEvent(new CustomEvent("viso-nav", { detail: to }));
  };
  el.addEventListener("click", (e) => {
    const b = e.target.closest?.(".vx-nav-item");
    if (b && strip()?.contains(b)) select(Number(b.dataset.at));
  });
  el.addEventListener("keydown", (e) => {
    const b = e.target.closest?.(".vx-nav-item");
    if (!b || !strip()?.contains(b) || e.shiftKey || e.ctrlKey || e.altKey || e.metaKey) return;
    const along = el.dataset.layout === "bar", on = getComputedStyle(el).direction === "rtl" ? -1 : 1;
    const at = Number(b.dataset.at), last = items().length - 1;
    const to = { ArrowRight: along ? at + on : null, ArrowLeft: along ? at - on : null, ArrowDown: along ? null : at + 1, ArrowUp: along ? null : at - 1, Home: 0, End: last }[e.key];
    if (to === null || to === undefined) return;
    e.preventDefault();
    const next = Math.max(0, Math.min(last, to));
    select(next);
    items()[next]?.focus();
  });
  new ResizeObserver(() => el.$arrange()).observe(el);
  addEventListener("resize", () => el.$arrange());
  el.$arrange();
};
// A dock: its panels, its `.vx-dock-panel` children, in the splits and tab
// groups its layout says, a `DockLayout`: a group `{ t: 0, f: [panels,
// selected] }` of panels by their places among the dock's, or a split
// `{ t: 1, f: [axis, at, first, second] }`. A press on a tab shows its
// panel, as do Enter and Space on it, Left and Right the one beside it; a
// bar between a split's sides drags, or steps with the arrows, Home and
// End; a tab dragged onto a group joins it, onto a group's edge splits the
// group with the panel on that side, a hint showing where. Each change is
// a `viso-dock` of the element, the layout after it.
const DOCK_MIN = 48, DOCK_SLOP = 4, DOCK_EDGE = 0.25;
const docking = (el) => {
  if (el.$docking) return;
  el.$docking = true;
  el.$panels = [];
  el.$layout ??= { t: 0, f: [[], 0n] };
  const body = node("div"), shelf = node("div"), hint = node("div");
  body.className = "vx-dock-body";
  shelf.className = "vx-dock-shelf";
  shelf.hidden = true;
  hint.className = "vx-dock-hint";
  hint.hidden = true;
  const group = (panels, selected = 0) => ({ t: 0, f: [panels.map((k) => BigInt(k)), BigInt(selected)] });
  const title = (k) => el.$panels[k]?.dataset.title || `Panel ${k}`;
  // The layout holding each panel once: a stranger or a repeat leaves, a
  // split one side of which empties closes, a panel it misses joins its
  // first group.
  const fit = (layout) => {
    const seen = new Set(), count = el.$panels.length;
    const keep = (l) => {
      if (!l || !Array.isArray(l.f)) return null;
      if (Number(l.t) === 1) {
        const a = keep(l.f[2]), b = keep(l.f[3]);
        if (!a || !b) return a ?? b;
        const at = Number(l.f[1]);
        return { t: 1, f: [Number(l.f[0]) === 1 ? 1n : 0n, Number.isFinite(at) ? Math.min(Math.max(at, 0), 1) : 0.5, a, b] };
      }
      const all = (l.f[0] ?? []).map(Number), shown = all[Number(l.f[1] ?? 0)];
      const panels = all.filter((k) => k >= 0 && k < count && !seen.has(k) && seen.add(k));
      return panels.length ? group(panels, Math.max(0, panels.indexOf(shown))) : null;
    };
    const out = keep(layout) ?? group([]);
    const missing = el.$panels.map((_, k) => k).filter((k) => !seen.has(k));
    if (!missing.length) return out;
    const first = (l) => (l.t === 1 ? { t: 1, f: [l.f[0], l.f[1], first(l.f[2]), l.f[3]] } : group([...l.f[0].map(Number), ...missing], Number(l.f[1])));
    return first(out);
  };
  // The panels it holds: those built in it, and any put in it since.
  const gather = () => {
    for (const p of el.querySelectorAll(":scope > .vx-dock-panel")) if (!el.$panels.includes(p)) el.$panels.push(p);
  };
  let groups = [];
  const build = (l, path) => {
    if (l.t === 1) {
      const split = node("div"), bar = node("div");
      const column = l.f[0] === 1n;
      split.className = "vx-dock-split";
      if (column) split.dataset.axis = "column";
      bar.className = "vx-dock-bar";
      bar.setAttribute("role", "separator");
      bar.setAttribute("aria-orientation", column ? "horizontal" : "vertical");
      bar.tabIndex = 0;
      bar.$path = path;
      const a = build(l.f[2], [...path, 0]), b = build(l.f[3], [...path, 1]);
      split.append(a, bar, b);
      size(split, l.f[1]);
      return split;
    }
    const panels = l.f[0].map(Number), selected = Number(l.f[1]);
    const g = node("div"), strip = node("div"), area = node("div");
    g.className = "vx-dock-group";
    strip.className = "vx-dock-strip";
    strip.setAttribute("role", "tablist");
    area.className = "vx-dock-area";
    panels.forEach((k, i) => {
      const tab = node("button");
      tab.type = "button";
      tab.className = "vx-dock-tab";
      tab.setAttribute("role", "tab");
      tab.dataset.panel = String(k);
      tab.textContent = title(k);
      const on = i === selected;
      tab.setAttribute("aria-selected", String(on));
      tab.tabIndex = on ? 0 : -1;
      strip.append(tab);
      const p = el.$panels[k];
      p.setAttribute("role", "tabpanel");
      p.setAttribute("aria-label", title(k));
      p.toggleAttribute("data-folded", !on);
      area.append(p);
    });
    g.append(strip, area);
    g.$panels = panels;
    g.$strip = strip;
    g.$path = path;
    groups.push(g);
    return g;
  };
  // Sizes a split's two sides, `at` of the room the first's.
  const size = (split, at) => {
    const [a, bar, b] = split.children;
    a.style.flex = `${at} 1 0px`;
    b.style.flex = `${1 - at} 1 0px`;
    bar.setAttribute("aria-valuenow", String(Math.round(at * 1000) / 10));
    bar.setAttribute("aria-valuemin", "0");
    bar.setAttribute("aria-valuemax", "100");
  };
  el.$render = () => {
    gather();
    el.$layout = fit(el.$layout);
    for (const p of el.$panels) shelf.append(p);
    groups = [];
    body.replaceChildren(build(el.$layout, []));
    el.replaceChildren(body, hint, shelf);
  };
  const copy = (l) => (l.t === 1 ? { t: 1, f: [l.f[0], l.f[1], copy(l.f[2]), copy(l.f[3])] } : { t: 0, f: [[...l.f[0]], l.f[1]] });
  const report = () => el.dispatchEvent(new CustomEvent("viso-dock", { detail: copy(el.$layout) }));
  // The node at `path`, each step 0 into a split's first side and 1 its second.
  const at = (path) => path.reduce((l, side) => l.f[2 + side], el.$layout);
  // The layout with the group holding panel `k` changed by `edit`.
  const edit = (l, k, f) => {
    if (l.t === 1) return { t: 1, f: [l.f[0], l.f[1], edit(l.f[2], k, f), edit(l.f[3], k, f)] };
    return l.f[0].map(Number).includes(k) ? f(l) : l;
  };
  const select = (k) => {
    let changed = false;
    el.$layout = edit(el.$layout, k, (l) => {
      const i = l.f[0].map(Number).indexOf(k);
      changed = i !== Number(l.f[1]);
      return group(l.f[0].map(Number), i);
    });
    if (!changed) return;
    const g = groups.find((g) => g.$panels.includes(k));
    g?.$panels.forEach((p, i) => {
      const on = p === k, tab = g.$strip.children[i];
      tab.setAttribute("aria-selected", String(on));
      tab.tabIndex = on ? 0 : -1;
      el.$panels[p].toggleAttribute("data-folded", !on);
    });
    report();
  };
  // Moves panel `k` beside the group holding `target`, as `part` says.
  const dock = (k, target, part) => {
    const without = (l) => {
      if (l.t === 1) {
        const a = without(l.f[2]), b = without(l.f[3]);
        return !a || !b ? a ?? b : { t: 1, f: [l.f[0], l.f[1], a, b] };
      }
      const all = l.f[0].map(Number), shown = all[Number(l.f[1])];
      const panels = all.filter((p) => p !== k);
      return panels.length ? group(panels, Math.max(0, panels.indexOf(shown === k ? panels[0] : shown))) : null;
    };
    const rest = without(el.$layout);
    if (!rest) return;
    el.$layout = edit(rest, target, (l) => {
      const panels = l.f[0].map(Number);
      if (part === "center") return group([...panels, k], panels.length);
      const lone = group([k]);
      const column = part === "top" || part === "bottom", lead = part === "left" || part === "top";
      return { t: 1, f: [column ? 1n : 0n, 0.5, lead ? lone : l, lead ? l : lone] };
    });
    el.$render();
    report();
  };
  // Where panel `k` dragged to `(x, y)` lands: the group, the part of it and
  // a panel of it beside which to dock.
  const landing = (k, x, y) => {
    for (const g of groups) {
      const r = g.getBoundingClientRect();
      if (x < r.left || x >= r.right || y < r.top || y >= r.bottom) continue;
      const target = g.$panels.find((p) => p !== k);
      if (target === undefined) return null;
      const s = g.$strip.getBoundingClientRect();
      let part = "center";
      if (!(y >= s.top && y < s.bottom)) {
        const band = DOCK_EDGE * Math.min(r.width, r.height);
        const depths = [[x - r.left, "left"], [r.right - x, "right"], [y - r.top, "top"], [r.bottom - y, "bottom"]]
          .filter(([d]) => d < band).sort((p, q) => p[0] - q[0]);
        if (depths.length) part = depths[0][1];
      }
      if (part === "center" && g.$panels.includes(k)) return null;
      return { g, part, target, r };
    }
    return null;
  };
  const showHint = (land) => {
    hint.hidden = !land;
    if (!land) return;
    const o = el.getBoundingClientRect(), r = land.r;
    let [x, y, w, h] = [r.left - o.left, r.top - o.top, r.width, r.height];
    if (land.part === "left") w /= 2;
    else if (land.part === "right") { x += w / 2; w /= 2; }
    else if (land.part === "top") h /= 2;
    else if (land.part === "bottom") { y += h / 2; h /= 2; }
    Object.assign(hint.style, { left: `${x}px`, top: `${y}px`, width: `${w}px`, height: `${h}px` });
  };
  let press = null;
  el.addEventListener("pointerdown", (e) => {
    if (e.button !== 0) return;
    const tab = e.target.closest?.(".vx-dock-tab"), bar = e.target.closest?.(".vx-dock-bar");
    if (tab && body.contains(tab)) {
      press = { tab, k: Number(tab.dataset.panel), x: e.clientX, y: e.clientY, dragging: false };
      tab.setPointerCapture?.(e.pointerId);
    } else if (bar && body.contains(bar)) {
      press = { bar };
      bar.setPointerCapture?.(e.pointerId);
      bar.classList.add("vx-dragging");
      bar.focus({ preventScroll: true });
      e.preventDefault();
    }
  });
  // Stands the bar `bar` with its split's first side `lead` long.
  const place = (bar, lead) => {
    const split = bar.parentElement, column = split.dataset.axis === "column";
    const r = split.getBoundingClientRect(), b = bar.getBoundingClientRect();
    const free = column ? r.height - b.height : r.width - b.width;
    if (free <= 0) return;
    const lo = Math.min(DOCK_MIN, free / 2);
    const f = Math.min(Math.max(lead, lo), free - lo) / free;
    const held = at(bar.$path);
    if (held.f[1] === f) return;
    held.f[1] = f;
    size(split, f);
    report();
  };
  const leadOf = (bar) => {
    const split = bar.parentElement, column = split.dataset.axis === "column";
    const r = split.getBoundingClientRect(), b = bar.getBoundingClientRect();
    const rtl = !column && getComputedStyle(split).direction === "rtl";
    return { column, rtl, start: column ? r.top : rtl ? r.right : r.left, free: column ? r.height - b.height : r.width - b.width };
  };
  el.addEventListener("pointermove", (e) => {
    if (!press) return;
    if (press.bar) {
      const { column, rtl, start } = leadOf(press.bar), half = (column ? press.bar.offsetHeight : press.bar.offsetWidth) / 2;
      const main = column ? e.clientY : e.clientX;
      place(press.bar, (rtl ? start - main : main - start) - half);
      return;
    }
    if (!press.dragging) {
      if (Math.hypot(e.clientX - press.x, e.clientY - press.y) < DOCK_SLOP) return;
      press.dragging = true;
      press.tab.classList.add("vx-dragging");
    }
    showHint(landing(press.k, e.clientX, e.clientY));
  });
  const release = (e, cancel) => {
    const was = press;
    press = null;
    if (!was) return;
    if (was.bar) return was.bar.classList.remove("vx-dragging");
    was.tab.classList.remove("vx-dragging");
    hint.hidden = true;
    if (cancel) return;
    if (!was.dragging) return select(was.k);
    const land = landing(was.k, e.clientX, e.clientY);
    if (land) dock(was.k, land.target, land.part);
  };
  el.addEventListener("pointerup", (e) => release(e, false));
  el.addEventListener("pointercancel", (e) => release(e, true));
  el.addEventListener("keydown", (e) => {
    if (e.ctrlKey || e.altKey || e.metaKey) return;
    const tab = e.target.closest?.(".vx-dock-tab"), bar = e.target.closest?.(".vx-dock-bar");
    if (tab && body.contains(tab)) {
      const k = Number(tab.dataset.panel), g = tab.closest(".vx-dock-group"), i = g.$panels.indexOf(k);
      const rtl = getComputedStyle(g).direction === "rtl" ? -1 : 1;
      const to = e.key === "Enter" || e.key === " " ? k : { ArrowRight: g.$panels[i + rtl], ArrowLeft: g.$panels[i - rtl] }[e.key];
      if (to === undefined) return;
      e.preventDefault();
      select(to);
      el.querySelector(`.vx-dock-tab[data-panel="${to}"]`)?.focus();
    } else if (bar && body.contains(bar)) {
      const { rtl, free } = leadOf(bar), now = at(bar.$path).f[1] * free, step = e.shiftKey ? 50 : 10;
      const ahead = { ArrowRight: !rtl, ArrowLeft: rtl, ArrowDown: true, ArrowUp: false }[e.key];
      const lead = e.key === "Home" ? 0 : e.key === "End" ? free : ahead === undefined ? null : ahead ? now + step : now - step;
      if (lead === null) return;
      e.preventDefault();
      e.stopPropagation();
      place(bar, lead);
    }
  });
  // Retitles the tabs as the panels' titles say.
  el.$retitle = () => {
    for (const tab of body.querySelectorAll(".vx-dock-tab")) tab.textContent = title(Number(tab.dataset.panel));
    el.$panels.forEach((p, k) => p.setAttribute("aria-label", title(k)));
  };
  el.$render();
  // A panel a framework adds after the dock is wired joins it.
  queueMicrotask(() => {
    const before = el.$panels.length;
    gather();
    if (el.$panels.length !== before) el.$render();
  });
};
// An adaptive split: its list and its detail either side of its divider,
// side by side where the size class at it is at least its `data-side` (0
// compact, 1 medium, 2 expanded; expanded by default), the list
// `data-list-width` wide. Narrower, one pane fills it: the detail while it
// is shown, else the list; focus in the pane that folds moves to the one in
// front, back where it was there last. Escape or Backspace inside it with
// the detail in front returns to the list, a `viso-detail` of false.
const adapting = (el) => {
  if (el.$adapting) return;
  el.$adapting = true;
  el.$detail ??= el.hasAttribute("data-detail");
  el.$focus = [null, null];
  const panes = () => {
    const divider = el.querySelector(":scope > .vx-pane-divider");
    return [divider?.previousElementSibling, divider?.nextElementSibling];
  };
  const focusIn = (pane) => {
    const at = [...pane.querySelectorAll("a[href], button, input, select, textarea, [tabindex]")]
      .find((n) => !n.disabled && n.tabIndex >= 0 && n.getClientRects().length);
    if (at) at.focus({ preventScroll: true });
  };
  el.$arrange = () => {
    const [list, detail] = panes();
    if (!list || !detail) return;
    const stacked = Number(sizeClass(el)) < Number(el.dataset.side ?? 2);
    const front = el.$detail ? 1 : 0;
    el.toggleAttribute("data-stacked", stacked);
    list.style.setProperty("width", stacked ? "auto" : `${Number(el.dataset.listWidth ?? 320)}px`, "important");
    const both = [list, detail];
    const into = both[front], folding = stacked ? both[1 - front] : null;
    for (const pane of both) if (pane !== folding) pane.removeAttribute("data-folded");
    if (!folding) return;
    if (folding.contains(document.activeElement)) {
      el.$focus[1 - front] = document.activeElement;
      const back = el.$focus[front];
      el.$focus[front] = null;
      if (back?.isConnected && into.contains(back)) back.focus({ preventScroll: true });
      else focusIn(into);
    }
    folding.setAttribute("data-folded", "");
  };
  new ResizeObserver(() => el.$arrange()).observe(el);
  addEventListener("resize", () => el.$arrange());
  el.addEventListener("keydown", (e) => {
    if (e.key !== "Escape" && e.key !== "Backspace") return;
    if (e.key === "Backspace" && e.target.closest?.("input, textarea, [contenteditable]")) return;
    if (!el.hasAttribute("data-stacked") || !el.$detail) return;
    e.preventDefault();
    e.stopPropagation();
    el.$detail = false;
    el.$arrange();
    el.dispatchEvent(new CustomEvent("viso-detail", { detail: false }));
  });
  el.$arrange();
};
// A Markdown or HTML document: its source rendered as the element's one
// child, built through the DOM so no markup of the source runs. Markdown
// reads headings, paragraphs, emphasis, strong, strikethrough, inline code,
// links, block quotes, bullet, ordered and task lists, fenced code, tables
// and rules; a picture shows its text alternative. HTML keeps a safe subset
// of its elements and only `href`s of the web or mail; it runs no script
// and loads nothing. With `data-tasks` a task box toggles: it rewrites its
// marker in the source, which is a `viso-source` of the element.
const SAFE_URL = /^(https?:|mailto:|#|\/)/i;
const MD_LIST = /^( *)([-*+]|\d{1,9}[.)])[ \t]+(.*)$/;
const MD_FENCE = /^ {0,3}(`{3,}|~{3,})\s*(\S*)/;
const MD_RULE = /^ {0,3}([-*_])([ \t]*\1){2,}[ \t]*$/;
const MD_HEAD = /^ {0,3}(#{1,6})[ \t]+(.*?)(?:[ \t]+#+)?[ \t]*$/;
const MD_TABLE_RULE = /^\s*\|?\s*:?-+:?\s*(\|\s*:?-+:?\s*)*\|?\s*$/;
const MD_TASK = /^\[([ xX])\][ \t]+/;
const mdIndent = (l) => l.length - l.trimStart().length;
const mdStarts = (l) => MD_FENCE.test(l) || MD_HEAD.test(l) || MD_RULE.test(l) || /^ {0,3}>/.test(l) || MD_LIST.test(l);
const node = (tag, kids) => { const n = document.createElement(tag); if (kids) n.append(...kids); return n; };
const MD_INLINE = /\\([\\`*_{}\[\]()#+\-.!~|>])|(`+)([\s\S]*?[^`])\2(?!`)|(\*\*|__)(?=\S)([\s\S]*?\S)\4|(\*|_)(?=\S)([\s\S]*?\S)\6|~~(?=\S)([\s\S]*?\S)~~|!\[([^\]]*)\]\([^)]*\)|\[([^\]]+)\]\(\s*([^)\s]*)[^)]*\)|<((?:https?:\/\/|mailto:)[^>\s]+)>|(?: {2,}|\\)\n/g;
const mdInline = (text, out) => {
  let at = 0;
  for (const m of text.matchAll(MD_INLINE)) {
    if (m.index > at) out.append(text.slice(at, m.index));
    at = m.index + m[0].length;
    if (m[1] !== undefined) out.append(m[1]);
    else if (m[2] !== undefined) out.append(node("code", [m[3].replace(/^ (.*) $/, "$1")]));
    else if (m[4] !== undefined) mdInline(m[5], out.appendChild(node("strong")));
    else if (m[6] !== undefined) mdInline(m[7], out.appendChild(node("em")));
    else if (m[8] !== undefined) mdInline(m[8], out.appendChild(node("del")));
    else if (m[9] !== undefined) out.append(node("em", [m[9]]));
    else if (m[10] !== undefined || m[12] !== undefined) {
      const url = m[11] ?? m[12];
      if (!SAFE_URL.test(url)) { mdInline(m[10] ?? url, out); continue; }
      const a = out.appendChild(node("a"));
      a.href = url;
      mdInline(m[10] ?? url, a);
    } else out.append(node("br"));
  }
  if (at < text.length) out.append(text.slice(at));
  return out;
};
const mdCells = (line) => line.trim().replace(/^\|/, "").replace(/(?<!\\)\|$/, "").split(/(?<!\\)\|/).map((c) => c.trim());
const mdList = (lines, i, out, tasks) => {
  const first = MD_LIST.exec(lines[i]), ordered = /\d/.test(first[2]), ind = first[1].length;
  const list = out.appendChild(node(ordered ? "ol" : "ul"));
  if (ordered && parseInt(first[2]) !== 1) list.start = parseInt(first[2]);
  while (i < lines.length) {
    const m = MD_LIST.exec(lines[i]);
    if (!m || m[1].length !== ind || /\d/.test(m[2]) !== ordered) break;
    const pad = m[1].length + m[2].length + 1, body = [m[3]];
    for (i++; i < lines.length; i++) {
      const l = lines[i];
      if (!l.trim()) {
        if (i + 1 < lines.length && mdIndent(lines[i + 1]) > ind) { body.push(""); continue; }
        break;
      }
      const next = MD_LIST.exec(l);
      if (next && next[1].length <= ind) break;
      if (mdIndent(l) > ind) body.push(l.slice(Math.min(pad, mdIndent(l))));
      else if (mdStarts(l)) break;
      else body.push(l.trim());
    }
    const li = list.appendChild(node("li"));
    const task = MD_TASK.exec(body[0]);
    if (task) {
      body[0] = body[0].slice(task[0].length);
      li.className = "vx-task";
      const box = li.appendChild(node("input"));
      box.type = "checkbox";
      box.checked = task[1] !== " ";
      box.dataset.task = String(tasks.count++);
      box.disabled = !tasks.toggle;
    }
    mdBlocks(body, li, tasks);
  }
  return i;
};
const mdBlocks = (lines, out, tasks) => {
  for (let i = 0; i < lines.length;) {
    const line = lines[i];
    let m;
    if (!line.trim()) i++;
    else if ((m = MD_FENCE.exec(line))) {
      const code = [];
      for (i++; i < lines.length && !(lines[i].trim().startsWith(m[1]) && /^[`~]+\s*$/.test(lines[i].trim())); i++) code.push(lines[i]);
      i++;
      const c = node("code", [code.join("\n")]);
      if (m[2]) c.dataset.lang = m[2];
      out.append(node("pre", [c]));
    } else if ((m = MD_HEAD.exec(line))) {
      out.append(mdInline(m[2], node(`h${m[1].length}`)));
      i++;
    } else if (MD_RULE.test(line)) {
      out.append(node("hr"));
      i++;
    } else if (/^ {0,3}>/.test(line)) {
      const quoted = [];
      for (; i < lines.length && lines[i].trim() && (/^ {0,3}>/.test(lines[i]) || !mdStarts(lines[i])); i++) quoted.push(lines[i].replace(/^ {0,3}> ?/, ""));
      mdBlocks(quoted, out.appendChild(node("blockquote")), tasks);
    } else if (MD_LIST.test(line)) i = mdList(lines, i, out, tasks);
    else if (line.includes("|") && i + 1 < lines.length && MD_TABLE_RULE.test(lines[i + 1])) {
      const align = mdCells(lines[i + 1]).map((c) => (c.endsWith(":") ? (c.startsWith(":") ? "center" : "right") : c.startsWith(":") ? "left" : ""));
      const row = (cells, tag) => node("tr", align.map((a, k) => {
        const cell = mdInline(cells[k] ?? "", node(tag));
        if (a) cell.style.textAlign = a;
        return cell;
      }));
      const body = node("tbody");
      for (i += 2; i < lines.length && lines[i].includes("|") && lines[i].trim(); i++) body.append(row(mdCells(lines[i]), "td"));
      out.append(node("table", [node("thead", [row(mdCells(line), "th")]), body]));
    } else {
      const para = [];
      for (; i < lines.length && lines[i].trim() && !(para.length && mdStarts(lines[i])); i++) para.push(lines[i].trim() === lines[i] ? lines[i] : lines[i].trimStart());
      out.append(mdInline(para.join("\n").replace(/[ \t]+$/, ""), node("p")));
    }
  }
  return out;
};
const HTML_KEEP = new Set(["p", "h1", "h2", "h3", "h4", "h5", "h6", "b", "strong", "i", "em", "u", "s", "del", "ins", "mark", "small", "sub", "sup", "kbd", "code", "pre", "a", "ul", "ol", "li", "blockquote", "br", "hr", "table", "thead", "tbody", "tfoot", "tr", "th", "td", "details", "summary", "span", "div"]);
const HTML_DROP = new Set(["script", "style", "iframe", "object", "embed", "template", "noscript", "head", "title", "link", "meta", "svg", "math", "form", "input", "button", "select", "textarea"]);
const htmlInto = (from, out) => {
  for (const n of from.childNodes) {
    if (n.nodeType === 3) out.append(n.data);
    if (n.nodeType !== 1) continue;
    const tag = n.localName;
    if (HTML_DROP.has(tag)) continue;
    if (tag === "img") { if (n.getAttribute("alt")) out.append(node("em", [n.getAttribute("alt")])); continue; }
    if (!HTML_KEEP.has(tag)) { htmlInto(n, out); continue; }
    const copy = out.appendChild(node(tag));
    if (tag === "a" && SAFE_URL.test(n.getAttribute("href") ?? "")) copy.href = n.getAttribute("href");
    if (tag === "details" && n.hasAttribute("open")) copy.open = true;
    if (tag === "ol" && n.getAttribute("start")) copy.start = parseInt(n.getAttribute("start")) || 1;
    if ((tag === "td" || tag === "th") && n.getAttribute("colspan")) copy.colSpan = parseInt(n.getAttribute("colspan")) || 1;
    htmlInto(n, copy);
  }
  return out;
};
const documenting = (el) => {
  if (el.$documenting) return;
  el.$documenting = true;
  el.$source ??= el.dataset.source ?? "";
  el.$render = () => {
    const body = node("div");
    body.className = "vx-doc";
    if (el.dataset.format === "html") htmlInto(new DOMParser().parseFromString(el.$source, "text/html").body, body);
    else mdBlocks(el.$source.replace(/\r\n?/g, "\n").split("\n"), body, { count: 0, toggle: el.hasAttribute("data-tasks") });
    const old = el.querySelector(":scope > .vx-doc");
    if (old) old.replaceWith(body); else el.append(body);
  };
  el.addEventListener("change", (e) => {
    const box = e.target;
    if (!box.matches?.("input[data-task]") || !el.hasAttribute("data-tasks")) return;
    let n = -1;
    const want = Number(box.dataset.task);
    el.$source = el.$source.replace(/^(\s*(?:[-*+]|\d{1,9}[.)])[ \t]+)\[([ xX])\]/gm, (all, lead) => (++n === want ? `${lead}[${box.checked ? "x" : " "}]` : all));
    el.dispatchEvent(new CustomEvent("viso-source", { detail: el.$source }));
  });
  el.$render();
};
// A placeholder announces its first child, the skeleton, as the progress
// it stands for, named by its label.
const placeholding = (el) => {
  const skeleton = el.firstElementChild;
  if (!skeleton) return;
  skeleton.setAttribute("role", "progressbar");
  skeleton.setAttribute("aria-label", el.dataset.label || "Loading");
  skeleton.removeAttribute("aria-hidden");
};
// A skeleton's lines, as many as `data-lines` asks (three by default)
// while it is text, none while it is a block.
const skeletonLines = (el) => {
  const n = el.dataset.shape === "text" ? Math.max(1, Number(el.dataset.lines || 3)) : 0;
  el.replaceChildren(...Array.from({ length: n }, () => Object.assign(document.createElement("span"), { className: "vx-skel-line" })));
};
const SKELETON_SHAPES = ["rect", "circle", "text"];
// The built-in glyphs an icon draws, by `IconName`: each its outline in a
// 16 × 16 box and its stroke's width, none when it is filled.
const GLYPHS = [["M3.5 8.5 L6.5 11.5 L12.5 4.5", 1.8], ["M4.5 4.5 L11.5 11.5 M11.5 4.5 L4.5 11.5", 1.5], ["M8 3.5 L8 12.5 M3.5 8 L12.5 8", 1.5], ["M3.5 8 L12.5 8", 1.5], ["M4 10 L8 6 L12 10", 1.5], ["M4 6 L8 10 L12 6", 1.5], ["M10 4 L6 8 L10 12", 1.5], ["M6 4 L10 8 L6 12", 1.5], ["M5 6 L8 3 L11 6 M5 10 L8 13 L11 10", 1.5], ["M11.5 7 C11.5 9.485281 9.485281 11.5 7 11.5 C4.5147185 11.5 2.5 9.485281 2.5 7 C2.5 4.5147185 4.5147185 2.5 7 2.5 C9.485281 2.5 11.5 4.5147185 11.5 7 Z M10.4 10.4 L13.5 13.5", 1.6], ["M3 4 L13 4 L13 13.5 L3 13.5 Z M3 7 L13 7 M5.75 2.25 L5.75 4.5 M10.25 2.25 L10.25 4.5", 1.3], ["M11.5 8 C11.5 9.932997 9.932997 11.5 8 11.5 C6.0670033 11.5 4.5 9.932997 4.5 8 C4.5 6.0670033 6.0670033 4.5 8 4.5 C9.932997 4.5 11.5 6.0670033 11.5 8 Z", null], ["M3 4.5 L13 4.5 M3 8 L13 8 M3 11.5 L13 11.5", 1.5], ["M5 8 C5 8.828427 4.3284273 9.5 3.5 9.5 C2.6715727 9.5 2 8.828427 2 8 C2 7.1715727 2.6715727 6.5 3.5 6.5 C4.3284273 6.5 5 7.1715727 5 8 Z M9.5 8 C9.5 8.828427 8.828427 9.5 8 9.5 C7.1715727 9.5 6.5 8.828427 6.5 8 C6.5 7.1715727 7.1715727 6.5 8 6.5 C8.828427 6.5 9.5 7.1715727 9.5 8 Z M14 8 C14 8.828427 13.328427 9.5 12.5 9.5 C11.671573 9.5 11 8.828427 11 8 C11 7.1715727 11.671573 6.5 12.5 6.5 C13.328427 6.5 14 7.1715727 14 8 Z", null]];
const NOTICE_TONES = ["info", "success", "warning", "error"];
// A banner's or an empty state's parts drawn again from what it holds:
// its glyph, title and message, its action, its close button.
const noticeParts = (el) => {
  const part = (cls) => el.querySelector("." + cls)?.textContent ?? "";
  el.$notice ??= {
    title: part("vx-notice-title"),
    message: part("vx-notice-message"),
    glyph: part("vx-notice-glyph"),
    action: part("vx-notice-action"),
    dismissible: !!el.querySelector(":scope > .vx-notice-close"),
  };
  const n = el.$notice;
  const span = (cls, s) => (s ? Object.assign(document.createElement("span"), { className: cls, textContent: s }) : null);
  const banner = el.classList.contains("vx-banner");
  const out = [];
  if (banner) {
    const words = Object.assign(document.createElement("span"), { className: "vx-notice-text" });
    words.append(...[span("vx-notice-title", n.title), span("vx-notice-message", n.message)].filter(Boolean));
    out.push(words);
  } else {
    const glyph = span("vx-notice-glyph", n.glyph);
    glyph?.setAttribute("aria-hidden", "true");
    out.push(...[glyph, span("vx-notice-title", n.title), span("vx-notice-message", n.message)].filter(Boolean));
  }
  if (n.action) out.push(Object.assign(document.createElement("button"), { type: "button", className: "vx-notice-action", textContent: n.action }));
  if (banner && n.dismissible) {
    const close = Object.assign(document.createElement("button"), { type: "button", className: "vx-notice-close", textContent: "×" });
    close.setAttribute("aria-label", "Dismiss");
    out.push(close);
  }
  el.replaceChildren(...out);
};
// The text a shortcut's chord, as `data-chord` holds it, shows: Apple's
// modifier signs and key signs there, else the modifiers' names each
// followed by `+`.
const KEY_SIGNS = {
  Enter: ["↩", "Enter"], Escape: ["⎋", "Esc"], Tab: ["⇥", "Tab"], " ": ["Space", "Space"],
  Backspace: ["⌫", "Backspace"], Delete: ["⌦", "Del"], ArrowLeft: ["←", "←"],
  ArrowRight: ["→", "→"], ArrowUp: ["↑", "↑"], ArrowDown: ["↓", "↓"],
  Home: ["↖", "Home"], End: ["↘", "End"], PageUp: ["⇞", "PgUp"], PageDown: ["⇟", "PgDn"],
};
const chordText = (chord) => {
  const parts = chord.split("+");
  const name = parts.pop() || "+";
  const held = new Set(parts);
  const mac = /Mac|iPhone|iPad/.test(navigator.platform);
  const key = /^Key[A-Z]$/.test(name) ? name.slice(3) : /^Digit[0-9]$/.test(name) ? name.slice(5) : KEY_SIGNS[name]?.[mac ? 0 : 1] ?? name.toUpperCase();
  const control = held.has("control") || (held.has("primary") && !mac);
  if (mac) return (control ? "⌃" : "") + (held.has("alt") ? "⌥" : "") + (held.has("shift") ? "⇧" : "") + (held.has("primary") ? "⌘" : "") + key;
  return (control ? "Ctrl+" : "") + (held.has("alt") ? "Alt+" : "") + (held.has("shift") ? "Shift+" : "") + key;
};
// A label as it shows, without its access key's mark, and the key.
const accessKey = (label) => {
  let text = "", key = null;
  for (let i = 0; i < label.length; i++) {
    const c = label[i];
    if (c !== "&") { text += c; continue; }
    const k = label[++i];
    if (k === undefined) text += "&";
    else if (k === "&") text += "&";
    else if (/\s/.test(k)) text += "&" + k;
    else { key ??= k.toLowerCase(); text += k; }
  }
  return [text, key];
};
// A menu, a context menu or a menu bar (`data-menu` anchored, context or
// bar). Its panels are manual popovers: a menu's opens against its anchor,
// its first children, where `data-placement` says (below at its start
// unless it names another); a context menu's at a secondary press or the
// menu key; a bar title's below it; an item's own beside it, on a rest or
// a press. The pointer lights the item under it; the arrows move through
// the items and into and out of submenus and along the bar's titles;
// Enter, Space or a press picks one, which closes the menu and reports
// `viso-triggered` (and `viso-checked` for a marked one); Escape closes a
// level, a press outside or the focus leaving all of them. A split button's
// anchor is its chevron, its panel below the whole button, and Down or Up
// on its main half opens it too.
const menuing = (root) => {
  if (root.$menuing) return;
  root.$menuing = true;
  const how = root.dataset.menu;
  const split = root.classList.contains("vx-split");
  const more = () => root.querySelector(":scope > .vx-split-more");
  const open = [];
  let back = null, rest = 0;
  const isItem = (c) => c.classList.contains("vx-menu-item");
  const isTitle = (c) => c.classList.contains("vx-menu-title");
  const own = (el) => [...el.children].find((c) => c.classList.contains("vx-menu-panel"));
  const usable = (panel) => [...panel.children].filter((c) => isItem(c) && c.getClientRects().length && !off(c));
  const titles = () => [...root.children].filter((c) => isTitle(c) && !off(c));
  const anchor = () => [...root.children].filter((c) => !c.classList.contains("vx-menu-panel") && !c.classList.contains("vx-split-main") && c.tagName !== "TEMPLATE");
  const anchorRect = () => {
    if (split) return root.getBoundingClientRect();
    const rects = anchor().map((c) => c.getBoundingClientRect()).filter((r) => r.width || r.height);
    if (!rects.length) return root.getBoundingClientRect();
    const l = Math.min(...rects.map((r) => r.left)), t = Math.min(...rects.map((r) => r.top));
    return new DOMRect(l, t, Math.max(...rects.map((r) => r.right)) - l, Math.max(...rects.map((r) => r.bottom)) - t);
  };
  const rtl = () => getComputedStyle(root).direction === "rtl";
  // Shows `panel` against `at`: below it, beside it, or at a point.
  const show = (panel, at, where) => {
    for (const k of panel.querySelectorAll(":scope > .vx-menu-item > .vx-menu-key[data-chord]")) {
      if (!k.textContent) k.textContent = chordText(k.dataset.chord);
    }
    if (!panel.matches(":popover-open")) panel.showPopover();
    open.push(panel);
    const r = panel.getBoundingClientRect(), m = 8;
    let x, y;
    if (where === "beside") {
      const inset = parseFloat(getComputedStyle(panel).paddingTop) || 0;
      ({ x } = against(at, r, 9, 0, rtl()));
      y = Math.min(Math.max(at.top - inset, m), Math.max(m, innerHeight - r.height - m));
    } else if (where === "point") {
      x = rtl() ? at.left - r.width : at.left;
      if (x + r.width > innerWidth - m) x = at.left - r.width;
      if (x < m) x = Math.max(m, Math.min(at.left, innerWidth - r.width - m));
      y = at.top + r.height > innerHeight - m ? at.top - r.height : at.top;
      y = Math.max(m, y);
    } else {
      const p = where === "title" ? 1 : Number(root.dataset.placement ?? 1);
      ({ x, y } = against(at, r, p, where === "title" ? 2 : 4, rtl()));
    }
    panel.style.left = x + "px";
    panel.style.top = y + "px";
    const owner = panel.parentElement;
    if (owner !== root) attr(owner, "aria-expanded", "true");
    else if (split && more()) attr(more(), "aria-expanded", "true");
  };
  // Closes the panels from level `depth` on.
  const shut = (depth) => {
    clearTimeout(rest);
    while (open.length > depth) {
      const panel = open.pop();
      if (panel.matches(":popover-open")) panel.hidePopover();
      const owner = panel.parentElement;
      if (owner !== root) attr(owner, "aria-expanded", "false");
      else if (split && more()) attr(more(), "aria-expanded", "false");
    }
  };
  const close = (refocus) => {
    if (!open.length) return;
    const had = open.some((p) => p.contains(document.activeElement));
    shut(0);
    if (refocus && had) back?.focus?.({ preventScroll: true });
    back = null;
  };
  const focusIn = (panel, which) => {
    const all = usable(panel);
    const c = which === "last" ? all.at(-1) : all[0];
    (which && c ? c : panel).focus({ preventScroll: true });
  };
  const openRoot = (at, where, which) => {
    shut(0);
    const panel = own(root);
    if (!panel) return;
    back ??= document.activeElement;
    show(panel, at, where);
    focusIn(panel, which);
  };
  const openTitle = (title, which) => {
    shut(0);
    const panel = own(title);
    back ??= document.activeElement;
    rove(title);
    title.focus({ preventScroll: true });
    if (!panel) return;
    show(panel, title.getBoundingClientRect(), "title");
    if (which) focusIn(panel, which);
  };
  const rove = (title) => { for (const t of titles()) t.tabIndex = t === title ? 0 : -1; };
  const level = (panel) => open.indexOf(panel);
  const openSub = (item, which) => {
    const panel = own(item), d = level(item.parentElement);
    if (d < 0) return;
    if (open[d + 1] !== panel) {
      shut(d + 1);
      if (panel && !off(item)) show(panel, item.getBoundingClientRect(), "beside");
    }
    if (panel && which) focusIn(panel, which);
  };
  const pick = (item) => {
    if (off(item)) return;
    if (own(item)) return openSub(item, "first");
    const role = item.getAttribute("role");
    close(true);
    if (role === "menuitemcheckbox") item.dispatchEvent(new CustomEvent("viso-checked", { detail: item.getAttribute("aria-checked") !== "true" }));
    else if (role === "menuitemradio") item.dispatchEvent(new CustomEvent("viso-checked", { detail: true }));
    item.dispatchEvent(new CustomEvent("viso-triggered"));
  };
  if (how === "bar") rove(titles()[0]);
  root.addEventListener("click", (e) => {
    const item = e.target.closest?.(".vx-menu-item");
    if (item && root.contains(item) && open.includes(item.parentElement)) return pick(item);
    if (open.some((p) => p.contains(e.target))) return;
    if (how === "bar") {
      const title = e.target.closest?.(".vx-menu-title");
      if (!title || off(title)) return;
      if (open[0]?.parentElement === title) close(false);
      else openTitle(title, e.detail === 0 ? "first" : null);
    } else if (how === "anchored" && anchor().some((c) => c.contains(e.target))) {
      if (open.length) close(true);
      else openRoot(anchorRect(), "below", e.detail === 0 ? "first" : null);
    }
  });
  root.addEventListener("contextmenu", (e) => {
    if (how !== "context" || off(root)) return;
    e.preventDefault();
    if (open.some((p) => p.contains(e.target))) return;
    const keyed = e.button !== 2 && !e.clientX && !e.clientY;
    const at = keyed ? (document.activeElement ?? root).getBoundingClientRect() : new DOMRect(e.clientX, e.clientY, 0, 0);
    close(false);
    openRoot(keyed ? new DOMRect(at.left, at.bottom, 0, 0) : at, "point", keyed ? "first" : null);
  });
  root.addEventListener("pointerover", (e) => {
    if (e.pointerType === "touch") return;
    const item = e.target.closest?.(".vx-menu-item");
    if (item && root.contains(item) && open.includes(item.parentElement)) {
      if (off(item)) return;
      if (document.activeElement !== item) item.focus({ preventScroll: true });
      clearTimeout(rest);
      const d = level(item.parentElement);
      if (open[d + 1] === own(item)) return;
      rest = setTimeout(() => (own(item) ? openSub(item, null) : shut(d + 1)), 200);
      return;
    }
    const title = how === "bar" && e.target.closest?.(".vx-menu-title");
    if (title && open.length && open[0].parentElement !== title && !off(title)) openTitle(title, null);
  });
  document.addEventListener("pointerdown", (e) => {
    if (!open.length || open.some((p) => p.contains(e.target))) return;
    if (how === "anchored" && anchor().some((c) => c.contains(e.target))) return;
    if (how === "bar" && e.target.closest?.(".vx-menu-title") && root.contains(e.target)) return;
    close(false);
  }, true);
  root.addEventListener("focusout", (e) => {
    if (open.length && e.relatedTarget && !root.contains(e.relatedTarget)) close(false);
  });
  // A window growing narrower or wider closes it; one only taller or
  // shorter, as a phone's bars and keyboard come and go, does not.
  let wide = innerWidth;
  addEventListener("resize", () => { if (innerWidth !== wide) close(false); wide = innerWidth; });
  addEventListener("scroll", (e) => { if (!open.some((p) => p.contains(e.target))) close(false); }, true);
  root.addEventListener("keydown", (e) => {
    if (e.isComposing || e.defaultPrevented) return;
    const ahead = rtl() ? "ArrowLeft" : "ArrowRight", behind = rtl() ? "ArrowRight" : "ArrowLeft";
    const panel = e.target.closest?.(".vx-menu-panel");
    const d = panel ? level(panel) : -1;
    const done = () => { e.preventDefault(); e.stopPropagation(); };
    if (d >= 0) {
      const all = usable(panel);
      const item = isItem(e.target) ? e.target : null;
      const at = all.indexOf(item);
      const go = (i) => all[(i + all.length) % all.length]?.focus({ preventScroll: true });
      const titleOf = how === "bar" ? open[0].parentElement : null;
      const along = (by) => {
        const ts = titles(), i = ts.indexOf(titleOf);
        if (ts.length) openTitle(ts[(i + by + ts.length) % ts.length], "first");
      };
      if (e.key === "ArrowDown") { done(); go(at < 0 ? 0 : at + 1); }
      else if (e.key === "ArrowUp") { done(); go(at < 0 ? -1 : at - 1); }
      else if (e.key === "Home" || e.key === "PageUp") { done(); go(0); }
      else if (e.key === "End" || e.key === "PageDown") { done(); go(-1); }
      else if (e.key === ahead) {
        done();
        if (item && own(item)) openSub(item, "first");
        else if (titleOf) along(1);
      } else if (e.key === behind) {
        done();
        if (d > 0) { const owner = panel.parentElement; shut(d); owner.focus({ preventScroll: true }); }
        else if (titleOf) along(-1);
      } else if (e.key === "Enter" || e.key === " ") {
        done();
        if (item) pick(item);
      } else if (e.key === "Escape") {
        done();
        if (d > 0) { const owner = panel.parentElement; shut(d); owner.focus({ preventScroll: true }); }
        else if (titleOf) { shut(0); titleOf.focus({ preventScroll: true }); }
        else close(true);
      } else if (e.key === "Tab") {
        done();
        close(true);
      } else if (e.key.length === 1 && !e.ctrlKey && !e.metaKey && !e.altKey) {
        // A letter takes the item it is the access key of, else the next
        // whose label starts with it.
        const k = e.key.toLowerCase();
        const keyed = all.find((c) => c.dataset.access === k);
        if (keyed) { done(); return pick(keyed); }
        const label = (c) => c.querySelector(".vx-menu-label")?.textContent.trim().toLowerCase() ?? "";
        const next = [...all.slice(at + 1), ...all.slice(0, at + 1)].find((c) => label(c).startsWith(k));
        if (next) { done(); next.focus({ preventScroll: true }); }
      }
      return;
    }
    if (how === "bar" && isTitle(e.target)) {
      const ts = titles(), i = ts.indexOf(e.target);
      const step = (by) => { const t = ts[(i + by + ts.length) % ts.length]; if (open.length) openTitle(t, null); else { rove(t); t.focus({ preventScroll: true }); } };
      if (e.key === ahead) { done(); step(1); }
      else if (e.key === behind) { done(); step(-1); }
      else if (e.key === "Home") { done(); step(-i); }
      else if (e.key === "End") { done(); step(ts.length - 1 - i); }
      else if (e.key === "ArrowDown" || e.key === "Enter" || e.key === " ") { done(); openTitle(e.target, "first"); }
      else if (e.key === "ArrowUp") { done(); openTitle(e.target, "last"); }
      else if (e.key === "Escape" && open.length) { done(); shut(0); }
      return;
    }
    if (split && e.target.classList?.contains("vx-split-main") && (e.key === "ArrowDown" || e.key === "ArrowUp")) {
      done();
      openRoot(anchorRect(), "below", e.key === "ArrowUp" ? "last" : "first");
      return;
    }
    if (how === "anchored" && anchor().some((c) => c.contains(e.target))) {
      const clicks = e.target.matches?.("button, a[href], input, summary");
      if (e.key === "ArrowDown" || (!clicks && (e.key === "Enter" || e.key === " "))) { done(); openRoot(anchorRect(), "below", "first"); }
      else if (e.key === "ArrowUp") { done(); openRoot(anchorRect(), "below", "last"); }
      else if (e.key === "Escape" && open.length) { done(); close(true); }
    }
  });
};
// A knob's fill and pointer at its value's fraction of its range.
const knob = (el) => {
  if (!el.classList.contains("vx-knob")) return;
  const [lo, hi, v] = [Number(el.min || 0), Number(el.max || 1), Number(el.value)];
  el.style.setProperty("--vx-at", hi > lo ? String(Math.min(Math.max((v - lo) / (hi - lo), 0), 1)) : "0");
};
// A segmented control's thumb under its selected segment, sliding there.
const thumb = (el) => {
  const c = items(el).find((c) => c.getAttribute("aria-checked") === "true");
  el.style.setProperty("--vx-thumb-x", (c ? c.offsetLeft : 0) + "px");
  el.style.setProperty("--vx-thumb-w", (c ? c.offsetWidth : 0) + "px");
};
// The transition a stack's pages trade places by where it names this
// platform's own: a slide on Apple's, a shared axis on Android, else a fade.
const nativeTurn = () => {
  const ua = navigator.userAgent;
  return /Mac|iPhone|iPad/.test(ua) ? 1 : /Android/.test(ua) ? 2 : 3;
};
// Where a page stands and how opaque it is now, mid-move included.
const standing = (c) => {
  const s = getComputedStyle(c);
  return { transform: s.transform === "none" ? "translateX(0px)" : s.transform, opacity: s.opacity };
};
const across = (dx, opacity) => ({ transform: "translateX(" + dx + "px)", opacity: String(opacity) });
// The heroes showing within `page`, by tag.
const heroesIn = (page) => {
  const out = new Map();
  for (const h of [page, ...page.querySelectorAll("[data-hero]")]) {
    if (!h.dataset.hero) continue;
    if (h.getClientRects().length && !out.has(h.dataset.hero)) out.set(h.dataset.hero, h);
  }
  return out;
};
// A navigation stack shows the page at `v`, folding the others away. Turned
// from another page, the two move as its transition says: the arriving one
// in from where it enters, the leaving one out to where it leaves, folding
// once there and taking no pointer meanwhile. Pages stack in their order. A
// turn while one is under way takes each page on from where it stands. Each
// hero of the arriving page flies from where the leaving page's hero of its
// tag stands, scaled to its width, straight across the screen as its page
// moves, while the one it left hides.
const page = (el, v) => {
  const to = v === null ? -1 : Number(v);
  const first = el.$page === undefined;
  if (!first && to === el.$page) return;
  const from = first ? -1 : el.$page;
  el.$page = to;
  const pages = items(el);
  const flies = !first && !reduced.matches && pages[from] && pages[to];
  const left = flies ? heroesIn(pages[from]) : new Map();
  const sources = new Map([...left].map(([tag, h]) => [tag, h.getBoundingClientRect()]));
  const moving = el.$moving || new Map();
  el.$moving = moving;
  const was = new Map();
  for (const [c, a] of moving) {
    was.set(c, standing(c));
    a.cancel();
  }
  moving.clear();
  pages.forEach((c, i) => {
    c.toggleAttribute("data-vx-away", i !== to);
    c.inert = false;
  });
  if (first) return;
  const a = pages[from], b = pages[to];
  if (!a || !b) return;
  let kind = el.$turn ?? Number(el.dataset.turn || 0);
  if (kind === 0) kind = nativeTurn();
  if ((kind === 1 || kind === 2) && reduced.matches) kind = 3;
  if (kind === 4) return;
  const back = to < from;
  const on = getComputedStyle(el).direction === "rtl" ? -1 : 1;
  const w = el.clientWidth;
  let timing, into, out;
  if (kind === 1) {
    const [css, seconds] = spring({ f: [16 * Math.PI * Math.PI, 8 * Math.PI, 1] });
    timing = { duration: seconds * 1000, easing: css };
    const full = w * on, drift = -w * 0.3 * on;
    [into, out] = back ? [across(drift, 1), across(full, 1)] : [across(full, 1), across(drift, 1)];
  } else if (kind === 2) {
    timing = { duration: 300, easing: "cubic-bezier(0.2, 0, 0, 1)" };
    const step = (back ? -30 : 30) * on;
    [into, out] = [across(step, 0), across(-step, 0)];
  } else {
    timing = { duration: 200, easing: "cubic-bezier(0.65, 0, 0.35, 1)" };
    [into, out] = back ? [across(0, 1), across(0, 0)] : [across(0, 0), across(0, 1)];
  }
  const rest = across(0, 1);
  a.removeAttribute("data-vx-away");
  a.inert = true;
  // Each hero's box at rest, measured before its page moves.
  const landing = [];
  if (sources.size) {
    for (const [tag, h] of heroesIn(b)) {
      if (sources.has(tag)) landing.push([tag, h, h.getBoundingClientRect()]);
    }
  }
  const arrive = b.animate([was.get(b) || into, rest], timing);
  const leave = a.animate([was.get(a) || rest, out], timing);
  moving.set(b, arrive).set(a, leave);
  const shift = new DOMMatrixReadOnly((was.get(b) || into).transform);
  for (const [tag, h, box] of landing) {
    const src = sources.get(tag);
    if (!box.width || !src.width) continue;
    const [ox, oy] = getComputedStyle(h).transformOrigin.split(" ").map(parseFloat);
    const k = src.width / box.width;
    const tx = src.x + src.width / 2 - box.x - ox - k * (box.width / 2 - ox) - shift.m41;
    const ty = src.y + src.height / 2 - box.y - oy - k * (box.height / 2 - oy) - shift.m42;
    const fly = h.animate([{ transform: "translate(" + tx + "px, " + ty + "px) scale(" + k + ")" }, { transform: "none" }], timing);
    const gone = left.get(tag);
    moving.set(h, fly).set(gone, gone.animate([{ opacity: 0 }, { opacity: 0 }], timing));
  }
  arrive.onfinish = () => { if (moving.get(b) === arrive) moving.delete(b); };
  leave.onfinish = () => {
    if (moving.get(a) !== leave) return;
    moving.delete(a);
    a.inert = false;
    if (items(el).indexOf(a) !== el.$page) a.setAttribute("data-vx-away", "");
  };
};
// A `data-` attribute `name` the script reads for value `v`: a length in
// px, a viewer's double tap empty for none.
const datum = (v, name) => {
  if (name === "data-pan-margin") return String(dp(v));
  // No text to carry makes no drag source.
  if (v === null) return name === "data-drag" ? null : "";
  return Array.isArray(v) ? v.map(String).join("\n") : String(v);
};

const url = (v) => {
  if (v === null || typeof v !== "object") return "";
  return A.get(String(BigInt.asUintN(64, v.f[0]))) || "";
};
// An avatar's initials and fill, as the runtime makes them: the first
// letters of the first and last words, one letter without case alone; the
// FNV-1a hash of the trimmed name picking the fill.
const initials = (name) => {
  const lead = (w) => { for (const c of w) if (/[\p{L}\p{N}]/u.test(c)) return c; return null; };
  const words = name.split(/\s+/).filter(lead);
  if (!words.length) return "";
  const first = lead(words[0]);
  let out = first.toUpperCase();
  if (first.toLowerCase() !== first.toUpperCase() && words.length > 1) {
    out += lead(words[words.length - 1]).toUpperCase();
  }
  return out;
};
const FILLS = ["#c62828", "#ad1457", "#6a1b9a", "#283593", "#1565c0", "#00695c", "#2e7d32",
  "#d84315", "#4e342e", "#37474f"];
const avatarFill = (name) => {
  let h = 0x811c9dc5;
  for (const b of new TextEncoder().encode(name.trim())) h = Math.imul(h ^ b, 0x01000193) >>> 0;
  return FILLS[h % FILLS.length];
};
const P = {
  text: (el, v) => { el.textContent = text(v); },
  color: (el, v) => { el.style.color = color(v); },
  wrap: (el, v) => { el.style.whiteSpace = truth(v) ? "pre-wrap" : ""; },
  visible: (el, v) => { el.style.display = truth(v) ? "" : "none"; },
  focusable: (el, v) => { el.$tab = truth(v) ? 0 : -1; tab(el); },
  enabled(el, v) {
    const on = truth(v);
    el.toggleAttribute("data-viso-off", !on);
    attr(el, "aria-disabled", on ? null : "true");
    if ("disabled" in el) el.disabled = !on;
    tab(el);
    el.querySelectorAll("*").forEach(tab);
  },
  autofocus(el, v) {
    if (el.$autofocus) return;
    el.$autofocus = true;
    if (!truth(v)) return;
    queueMicrotask(() => {
      const at = document.activeElement;
      if ((!at || at === document.body) && !off(el)) el.focus();
    });
  },
  clip: (el, v) => { el.style.overflow = truth(v) ? "hidden" : ""; },
  sticky: (el, v) => {
    const on = truth(v);
    el.style.position = on ? "sticky" : "";
    el.style.insetBlockStart = el.style.insetInlineStart = on ? "0" : "";
    el.style.zIndex = on ? "1" : "";
  },
  cursor: (el, v) => { el.style.cursor = cursor(v); },
  weight: (el, v) => { el.style.fontWeight = weight(v); },
  italic: (el, v) => { el.style.fontStyle = Number(v ?? 0n) === 1 ? "italic" : ""; },
  spans: (el, v) => { el.replaceChildren(...pieces(v)); },
  selectable: (el, v) => { el.classList.toggle("vx-selectable", truth(v)); },
  label: (el, v, alt) => attr(el, alt ? "alt" : "aria-label", v),
  hint: (el, v) => attr(el, "aria-description", v),
  spoken: (el, v) => attr(el, "aria-valuetext", v),
  hidden: (el, v) => attr(el, "aria-hidden", truth(v) ? "true" : null),
  level: (el, v) => attr(el, "aria-level", v),
  checked: (el, v) => { el.checked = truth(v); },
  open: (el, v) => { el.open = truth(v); },
  // A dialog opens as a modal one, in the top layer with the page behind
  // it inert; a toast shows unless hidden.
  layer(el, v) {
    const on = truth(v);
    if (el.$sheet) el.$sheet.present(on);
    else if (el.tagName !== "DIALOG") el.hidden = !on;
    else if (on && !el.open) el.showModal();
    else if (!on && el.open) el.close();
  },
  range: (el, v, name) => { el[name] = v === null ? "" : String(v); knob(el); },
  href: (el, v) => attr(el, "href", v),
  pressed: (el, v) => attr(el, "aria-pressed", truth(v) ? "true" : "false"),
  // A colour picker's colour, shown on its colour input and its opacity
  // range, or whether it takes an opacity.
  picker(el, v, name) {
    const [c, a] = el.querySelectorAll("input");
    if (name === "alpha") { if (a) a.hidden = !truth(v); return; }
    if (v === null) return;
    const n = Number(BigInt.asUintN(32, v));
    if (c) c.value = "#" + (n >>> 8).toString(16).padStart(6, "0");
    if (a) a.value = String((n & 255) / 255);
  },
  // A combo box's or a search field's text, placeholder, name, the labels
  // its list offers, whether a combo box takes any text, or how long a
  // search field waits.
  listed(el, v, name) {
    const [input, list] = listed(el);
    const text = v === null ? null : String(v);
    if (name === "options") {
      list?.replaceChildren(...(Array.isArray(v) ? v : []).map((label) => {
        const o = document.createElement("option");
        o.value = String(label);
        return o;
      }));
    } else if (name === "free") attr(el, "data-free", truth(v) ? "true" : null);
    else if (name === "debounce") attr(el, "data-debounce", v === null ? null : String(Number(v) * 1000));
    else if (name === "placeholder") attr(input, "placeholder", text);
    else if (name === "label") attr(input, "aria-label", text);
    else {
      el.$held = text ?? "";
      if (input.value !== el.$held) input.value = el.$held;
    }
  },
  // A code field's code, length, what it takes, whether its cells draw
  // dots, whether it is invalid — shaking as it turns so, unless motion is
  // reduced — or its name.
  code(el, v, name) {
    coding(el);
    const input = el.querySelector("input");
    if (name === "invalid") {
      const on = truth(v);
      if (on && el.dataset.invalid !== "true" && !matchMedia("(prefers-reduced-motion: reduce)").matches) {
        el.classList.remove("vx-shake");
        void el.offsetWidth;
        el.classList.add("vx-shake");
      }
      attr(el, "data-invalid", on ? "true" : null);
      attr(input, "aria-invalid", on ? "true" : null);
    } else if (name === "label") attr(input, "aria-label", v === null ? "Code" : String(v));
    else if (name === "autofill") input.autocomplete = filling(v) ?? "off";
    else if (name === "secure") {
      attr(el, "data-secure", truth(v) ? "true" : null);
      input.type = truth(v) ? "password" : "text";
      el.$show();
    } else if (name === "input") {
      const letters = !(v !== null && v >= 1n && v <= 4n);
      attr(el, "data-letters", letters ? "true" : null);
      input.inputMode = letters ? "text" : "numeric";
      el.$hold(input.value);
    } else if (name === "length") {
      const n = String(Math.min(Math.max(Number(v ?? 6n), 1), 12));
      attr(el, "data-length", n);
      attr(input, "maxlength", n);
      el.$hold(input.value);
    } else el.$hold(v === null ? "" : String(v));
  },
  // A popup's open state, placement, arrow colour, whether it closes on a
  // press outside or Escape, or whether its content is as wide as its anchor.
  popup(el, v, name) {
    popping(el);
    if (name === "open") el.$show(truth(v));
    else if (name === "placement") { attr(el, "data-placement", v === null ? null : String(v)); el.$place(); }
    else if (name === "arrow") { attr(el, "data-arrow", v === null ? null : color(v)); el.$place(); }
    else if (name === "dismissible") attr(el, "data-dismissible", truth(v) ? null : "false");
    else { attr(el, "data-match", truth(v) ? "true" : null); el.$place(); }
  },
  // A select's chosen option, its options, its placeholder or its name:
  // the `<select>`'s first option is the placeholder, chosen while none is.
  choice(el, v, name) {
    if (name === "label") return attr(el, "aria-label", v === null || v === "" ? null : String(v));
    const [first] = el.options;
    if (name === "placeholder") { if (first) first.textContent = v === null ? "" : String(v); return; }
    if (name === "options") {
      const labels = Array.isArray(v) ? v : [];
      el.replaceChildren(first, ...labels.map((label) => {
        const o = document.createElement("option");
        o.textContent = String(label);
        return o;
      }));
    } else el.$chosen = v === null ? -1 : Number(v);
    const at = el.$chosen ?? el.selectedIndex - 1;
    el.selectedIndex = at >= 0 && at < el.options.length - 1 ? at + 1 : 0;
  },
  // A multi-select's checked options, its options, its placeholder, its
  // name or how many it names; its field then names what is checked.
  chosen(el, v, name) {
    picking(el);
    const field = el.querySelector(":scope > .vx-multi-field");
    const panel = el.querySelector(":scope > .vx-multi-panel");
    if (!field || !panel) return;
    if (name === "label") {
      const label = v === null || v === "" ? null : String(v);
      attr(field, "aria-label", label);
      attr(panel, "aria-label", label);
      return;
    }
    if (name === "placeholder") attr(el, "data-placeholder", v === null ? "" : String(v));
    else if (name === "summary_after") attr(el, "data-after", v === null ? null : String(v));
    else if (name === "options") {
      const held = [...panel.querySelectorAll("input")].map((b) => b.checked);
      panel.replaceChildren(...(Array.isArray(v) ? v : []).map((label, i) => {
        const row = document.createElement("label");
        row.className = "vx-multi-option";
        const box = Object.assign(document.createElement("input"), { type: "checkbox", checked: el.$chosen ? el.$chosen.has(i) : !!held[i] });
        const text = document.createElement("span");
        text.textContent = String(label);
        row.append(box, text);
        return row;
      }));
    } else {
      el.$chosen = new Set((Array.isArray(v) ? v : []).map(Number));
      panel.querySelectorAll("input").forEach((b, i) => { b.checked = el.$chosen.has(i); });
    }
    el.$show();
  },
  // A tag field's tags, its input's placeholder, its name, its separator or
  // the most tags it holds.
  tags(el, v, name) {
    tagging(el);
    const input = el.querySelector(":scope > .vx-tags-input");
    if (name === "placeholder") return attr(input, "placeholder", v === null || v === "" ? null : String(v));
    if (name === "label") {
      const label = v === null || v === "" ? null : String(v);
      attr(el, "aria-label", label);
      attr(input, "aria-label", label);
      return;
    }
    if (name === "separator") return attr(el, "data-separator", v === null || v === "" ? "," : String(v));
    if (name === "max") return attr(el, "data-max", v === null ? "0" : String(v));
    const tags = (Array.isArray(v) ? v : []).map(String);
    if (tags.length === el.$tags.length && tags.every((t, i) => t === el.$tags[i])) return;
    el.$tags = tags;
    el.$render();
  },
  // A calendar's, a date picker's or a time picker's date or time, its
  // bounds, its name, its week numbers or the step of its time.
  dated(el, v, name) {
    if (el.classList.contains("vx-calendar")) {
      calendaring(el);
      if (name === "label") return attr(el, "aria-label", v === null || v === "" ? null : String(v));
      if (name === "min_days" || name === "max_days") {
        attr(el, name === "min_days" ? "data-min-days" : "data-max-days", v === null || Number(v) <= 0 ? null : String(v));
        return el.$mark();
      }
      const key = { value: "data-value", min: "data-min", max: "data-max" }[name];
      if (key && name === "value" && el.dataset.range === "true") {
        const [a, b] = v && v.f ? [datePart(v.f[0]), datePart(v.f[1])] : [null, null];
        if (a === (el.dataset.value ?? null) && b === (el.dataset.end ?? null)) return;
        attr(el, "data-value", a);
        attr(el, "data-end", b);
        delete el.dataset.shown;
        el.$focus = null;
      } else if (key) {
        const now = datePart(v);
        if (now === (el.getAttribute(key) ?? null)) return;
        attr(el, key, now);
        if (name === "value") { delete el.dataset.shown; el.$focus = null; }
      } else if (name === "week_numbers") attr(el, "data-weeks", truth(v) ? "true" : null);
      else return;
      const inside = el.contains(document.activeElement);
      el.$render();
      if (inside) el.querySelector('.vx-cal-day[tabindex="0"]')?.focus();
      return;
    }
    if (el.classList.contains("vx-date-range")) {
      const [start, end] = el.querySelectorAll(":scope > .vx-dated-input");
      if (name === "label") return attr(el, "aria-label", v === null || v === "" ? null : String(v));
      if (name === "min_days" || name === "max_days") {
        return attr(el, name === "min_days" ? "data-min-days" : "data-max-days", v === null || Number(v) <= 0 ? null : String(v));
      }
      if (name === "value") {
        start.value = (v && v.f && datePart(v.f[0])) || "";
        end.value = (v && v.f && datePart(v.f[1])) || "";
      } else if (name === "min" || name === "max") {
        attr(start, name, datePart(v));
        attr(end, name, datePart(v));
      }
      return;
    }
    const input = el.querySelector(":scope > .vx-dated-input");
    if (!input) return;
    const time = input.type === "time";
    if (name === "label") return attr(input, "aria-label", v === null || v === "" ? null : String(v));
    if (name === "seconds" || name === "minute_step") {
      if (name === "seconds") attr(el, "data-seconds", truth(v) ? "true" : null);
      else el.$minutes = Math.max(Number(v ?? 1), 1);
      input.step = String(el.dataset.seconds === "true" ? 1 : (el.$minutes ?? 1) * 60);
      return;
    }
    if (name !== "value" && name !== "min" && name !== "max") return;
    const text = time ? timePart(v, el.dataset.seconds === "true") : datePart(v);
    if (name === "value") input.value = text ?? "";
    else attr(input, name, text);
  },
  // A wheel picker's chosen option, its options or its name.
  wheel(el, v, name) {
    wheeling(el);
    if (name === "label") return attr(el, "aria-label", v === null || v === "" ? null : String(v));
    const list = el.querySelector(":scope > .vx-wheel-list");
    if (!list) return;
    if (name === "options") {
      list.replaceChildren(...(Array.isArray(v) ? v : []).map((o) =>
        Object.assign(document.createElement("div"), { className: "vx-wheel-option", textContent: String(o) })));
      el.setAttribute("aria-valuemax", String(Math.max(list.children.length - 1, 0)));
      el.$show(el.$at, false);
    } else if (name === "selected") {
      const at = v === null ? 0 : Number(v);
      if (at !== el.$at) el.$show(at, true);
    }
  },
  // A range slider's bounds, its least and greatest values, its step, its
  // thumbs' gap, their names or its name.
  ranged(el, v, name) {
    ranging(el);
    const [lo, hi] = el.querySelectorAll(":scope > .vx-range-thumb");
    if (!lo || !hi) return;
    if (name === "label") return attr(el, "aria-label", v === null || v === "" ? null : String(v));
    if (name === "min_gap") attr(el, "data-min-gap", v === null ? null : String(v));
    else if (name === "thumb_labels") {
      const [a, b] = Array.isArray(v) && v.length === 2 ? v : ["Minimum", "Maximum"];
      lo.setAttribute("aria-label", String(a));
      hi.setAttribute("aria-label", String(b));
    } else if (name === "value") {
      if (!v) return;
      const [a, b] = v.f.map(Number);
      [lo.value, hi.value] = [String(Math.min(a, b)), String(Math.max(a, b))];
      el.$held = [Number(lo.value), Number(hi.value)];
    } else {
      const unset = v === null || (name === "step" && !(Number(v) > 0));
      const text = unset ? { min: "0", max: "1", step: "any" }[name] : String(v);
      for (const input of [lo, hi]) input[name] = text;
    }
    el.$fill();
  },
  // A rating's score, its stars, whether a press on the score clears it,
  // whether it only shows the score, or its name.
  rated(el, v, name) {
    rating(el);
    if (name === "value") return el.$show(Math.min(Number(v ?? 0), el.querySelectorAll(":scope > .vx-star").length));
    if (name === "label") return attr(el, "aria-label", v === null || v === "" ? "Rating" : String(v));
    if (name === "clearable") return attr(el, "data-clearable", truth(v) ? "true" : null);
    if (name === "read_only") {
      attr(el, "data-read-only", truth(v) ? "true" : null);
      attr(el, "aria-readonly", truth(v) ? "true" : null);
      return attr(el, "tabindex", truth(v) ? null : "0");
    }
    if (name === "max") {
      const n = Math.max(1, Number(v ?? 5));
      el.replaceChildren(...Array.from({ length: n }, () => Object.assign(document.createElement("span"), { className: "vx-star" })));
      el.setAttribute("aria-valuemax", String(n));
      el.$show(Math.min(Number(el.dataset.value || 0), n));
    }
  },
  // A pagination's page, its pages or the pages either side of the page.
  paged(el, v, name) {
    paging(el);
    attr(el, { current: "data-current", count: "data-count", siblings: "data-siblings" }[name], v === null ? null : String(v));
    el.$render?.();
  },
  // A breadcrumb's steps, the most it shows before folding, or what lies
  // between its steps.
  crumbs(el, v, name) {
    crumbing(el);
    if (name === "max_shown") attr(el, "data-max-shown", v === null ? null : String(v));
    else if (name === "separator") attr(el, "data-separator", v === null || v === "" ? null : String(v));
    if (name === "steps") el.$steps = Array.isArray(v) ? v.map(String) : [];
    el.$steps ??= [...el.querySelectorAll(":scope > .vx-crumb, :scope > .vx-crumb-current")].map((n) => n.textContent);
    el.$render(el.$steps);
  },
  // The tour's step shown, by its place, or none.
  tour(el, v) {
    el.$step = v === null ? null : Number(v);
    touring(el);
    el.$show();
  },
  // One of a data grid's: its rows, its columns, the data rows selected, or
  // its name.
  grid(el, v, name) {
    gridding(el);
    if (name === "rows") {
      el.$rows = (v ?? []).map((row) => [...(row ?? [])]);
      const len = el.$rows.length;
      el.$selected = el.$selected.filter((r) => r < len);
      el.$arrange();
    } else if (name === "columns") {
      el.$columns = v ?? [];
      if (el.$sort && el.$sort.column >= el.$columns.length) el.$sort = null;
      el.$arrange();
    } else if (name === "selected") {
      const len = el.$rows.length;
      el.$selected = (v ?? []).map(Number).filter((r) => r >= 0 && r < len).sort((a, b) => a - b);
    } else if (name === "label") attr(el, "aria-label", v === null || v === "" ? null : String(v));
    el.$render();
  },
  // One of a command palette's: its commands, whether it shows, what its
  // empty field shows, or its name.
  palette(el, v, name) {
    paletting(el);
    if (name === "commands") {
      el.$commands = (v ?? []).map((c) => {
        const [id, title, category, chord, enabled] = c.f;
        const cat = text(category);
        return { id: text(id), shown: cat ? `${cat}: ${text(title)}` : text(title), chord: chordOf(chord), enabled: truth(enabled ?? 1n) };
      });
      el.$keys();
      if (el.$open) el.$refill();
    } else if (name === "open") el.$show(truth(v));
    else if (name === "placeholder") el.querySelector(".vx-palette-field").placeholder = text(v) || "Type a command";
    else if (name === "label") el.$name(v === null ? null : text(v));
  },
  // One of the own properties of a standard Rust widget the page script
  // builds whole, `set` naming which.
  kit(el, v, set, name) {
    kit(el, set);
    el.$kit.set(el, v, name);
  },
  // One of a file tree's: its entries, the keys selected, the folders open,
  // whether several can be selected, or its name.
  tree(el, v, name) {
    treeing(el);
    if (name === "entries") el.$entries = v ?? [];
    else if (name === "selected") {
      const keys = (v ?? []).map(String);
      el.$selected = el.$multi ? keys : keys.slice(-1);
    } else if (name === "open") el.$open = new Set((v ?? []).map(String));
    else if (name === "multi") el.$multi = truth(v);
    else if (name === "label") attr(el, "aria-label", v === null || v === "" ? null : String(v));
    el.$render();
  },
  // The destination adaptive navigation selects, or the destinations its
  // strip offers, each its caption and icon.
  nav(el, v, name) {
    if (name === "selected") {
      el.$selected = Number(v ?? 0);
      el.$arrange?.();
      return;
    }
    const list = document.createElement("div");
    list.className = "vx-nav-list";
    list.setAttribute("role", "tablist");
    (v ?? []).forEach((d, i) => {
      const b = document.createElement("button");
      b.type = "button";
      b.className = "vx-nav-item";
      b.setAttribute("role", "tab");
      b.dataset.at = String(i);
      const icon = d.f[1];
      if (icon !== null && icon !== undefined) {
        const svg = document.createElementNS("http://www.w3.org/2000/svg", "svg");
        svg.setAttribute("class", "vx-nav-icon");
        svg.setAttribute("viewBox", "0 0 16 16");
        P.icon(svg, icon);
        b.append(svg);
      }
      const words = document.createElement("span");
      words.textContent = text(d.f[0]);
      b.append(words);
      list.append(b);
    });
    el.replaceChildren(list);
    el.parentElement?.$arrange?.();
  },
  // Whether an adaptive split shows its detail, the size class its panes
  // stand side by side from, or the list's width.
  adaptive(el, v, name) {
    if (name === "detail") el.$detail = truth(v);
    else if (name === "side_by_side") attr(el, "data-side", v === null ? null : String(v));
    else if (name === "list_width") attr(el, "data-list-width", v === null ? null : String(v));
    el.$arrange?.();
  },
  // A document's source, whether its text is selectable, its body's size
  // or its ink.
  document(el, v, name) {
    if (name === "source") {
      const source = v === null ? "" : String(v);
      if (el.$documenting && source === el.$source) return;
      el.$source = source;
      documenting(el);
      el.$render();
    } else if (name === "selectable") attr(el, "data-selectable", truth(v) ? "" : null);
    else if (name === "font_size") el.style.fontSize = v === null ? "" : length(v);
    else if (name === "color") el.style.color = v === null ? "" : color(v);
  },
  // A splitter bar's place, its axis, its least panes or its name.
  split(bar, v, name) {
    splitting(bar);
    if (name === "at") {
      if (!v || !Array.isArray(v.f)) return;
      const at = { t: Number(v.t), v: Number(v.f[0]) };
      if (at.t === bar.$at.t && at.v === bar.$at.v) return;
      bar.$at = at;
    } else if (name === "axis") {
      attr(bar, "data-axis", v === 1n || v === 1 ? "column" : null);
    } else if (name === "min_lead") attr(bar, "data-min-lead", v === null ? null : String(v));
    else if (name === "min_trail") attr(bar, "data-min-trail", v === null ? null : String(v));
    else if (name === "label") attr(bar, "aria-label", v === null || v === "" ? null : String(v));
    bar.$show();
  },
  // A dock's layout or its name.
  dock(el, v, name) {
    docking(el);
    if (name === "label") return attr(el, "aria-label", v === null || v === "" ? null : String(v));
    const layout = v ?? { t: 0, f: [[], 0n] };
    if ($.eq(layout, el.$layout)) return;
    el.$layout = layout;
    el.$render();
  },
  // A dock panel's title, on its tab.
  dockTitle(el, v) {
    attr(el, "data-title", v === null || v === "" ? null : String(v));
    el.closest(".vx-dock")?.$retitle?.();
  },
  // A tour step's title or text.
  tourText(el, v, name) {
    const b = el.querySelector(":scope > .vx-tour-bubble");
    if (!b) return;
    const said = v === null ? "" : String(v);
    if (name === "title") {
      attr(b, "aria-label", said);
      b.querySelector(".vx-tour-title").textContent = said;
    } else b.querySelector(".vx-tour-text").textContent = said;
  },
  // The section open, by its place, or none.
  sections(el, v) {
    sectioning(el);
    const at = v === null ? -1 : Number(v);
    el.$open = at;
    sectionsOf(el).forEach((d, i) => { d.open = i === at; });
  },
  // A toolbar's tools, its name or its more button's.
  tools(el, v, name) {
    tooling(el);
    const named = v === null || v === "" ? null : String(v);
    if (name === "label") attr(el, "aria-label", named ?? "Toolbar");
    else if (name === "more_label") {
      const m = el.querySelector(":scope > .vx-tool-more");
      if (m) attr(m, "aria-label", named ?? "More");
    } else {
      el.$render((Array.isArray(v) ? v : []).map((r) => {
        const f = r?.f ?? [];
        return [String(f[0] ?? ""), Number(f[1] ?? 0), f[2] === undefined || truth(f[2])];
      }));
    }
  },
  // A speed dial's label, its main button's name, or its actions.
  dial(el, v, name) {
    dialing(el);
    const main = el.querySelector(":scope > .vx-dial-main");
    if (name === "label") { if (main) attr(main, "aria-label", v === null ? "" : String(v)); }
    else el.$render(Array.isArray(v) ? v.map(String) : []);
  },
  // A skeleton's shape, its lines or its look.
  skeleton(el, v, name) {
    if (name === "look") return attr(el, "data-look", Number(v ?? 0) === 1 ? "pulse" : null);
    if (name === "shape") el.dataset.shape = SKELETON_SHAPES[Number(v ?? 0)] || "rect";
    else el.dataset.lines = String(Math.max(1, Number(v ?? 3)));
    skeletonLines(el);
  },
  // Whether a placeholder loads, showing its skeleton, or its content
  // fading in once it has; or the skeleton's name.
  loading(el, v, name) {
    if (name === "label") {
      attr(el, "data-label", v === null || v === "" ? null : String(v));
      return placeholding(el);
    }
    const on = truth(v), was = el.dataset.loading === "true";
    attr(el, "data-loading", on ? "true" : null);
    attr(el, "aria-busy", on ? "true" : null);
    if (was && !on && !reduced.matches) el.children[1]?.animate?.([{ opacity: 0 }, { opacity: 1 }], { duration: 200, easing: "ease-out" });
  },
  // A banner's or an empty state's title, message, glyph, action, tone or
  // close button.
  notice(el, v, name) {
    if (name === "tone") {
      const tone = NOTICE_TONES[Number(v ?? 0)] || "info";
      el.dataset.tone = tone;
      return attr(el, "aria-live", tone === "warning" || tone === "error" ? "assertive" : "polite");
    }
    noticeParts(el);
    el.$notice[name] = name === "dismissible" ? truth(v) : text(v);
    if (name === "title") attr(el, "aria-label", text(v) || null);
    noticeParts(el);
  },
  // A timeline's entries, drawn again.
  timeline(el, v) {
    const entries = Array.isArray(v) ? v : [];
    el.replaceChildren(...entries.map((e) => {
      const [title, time, detail, state] = e.f;
      const li = Object.assign(document.createElement("li"), { className: "vx-tl-entry" });
      li.dataset.state = ["done", "current", "pending"][Number(state ?? 2n)] || "pending";
      const rail = Object.assign(document.createElement("span"), { className: "vx-tl-rail" });
      rail.setAttribute("aria-hidden", "true");
      rail.append(Object.assign(document.createElement("span"), { className: "vx-tl-dot" }), Object.assign(document.createElement("span"), { className: "vx-tl-line" }));
      const words = Object.assign(document.createElement("span"), { className: "vx-tl-text" });
      for (const [cls, s] of [["vx-tl-title", title], ["vx-tl-time", time], ["vx-tl-detail", detail]]) {
        if (s) words.append(Object.assign(document.createElement("span"), { className: cls, textContent: s }));
      }
      li.append(rail, words);
      return li;
    }));
  },
  // An icon's glyph.
  icon(el, v) {
    const [d, width] = GLYPHS[Number(v ?? 0)] || GLYPHS[0];
    const path = document.createElementNS("http://www.w3.org/2000/svg", "path");
    path.setAttribute("d", d);
    if (width === null) path.setAttribute("fill", "currentColor");
    else for (const [k, x] of [["fill", "none"], ["stroke", "currentColor"], ["stroke-width", String(width)], ["stroke-linecap", "round"], ["stroke-linejoin", "round"]]) path.setAttribute(k, x);
    el.replaceChildren(path);
  },
  // A menu's placement, a menu item's or title's label or mark, or a split
  // button's caption.
  menu(el, v, name) {
    if (name === "placement") attr(el, "data-placement", v === null ? null : String(v));
    else if (name === "split") {
      const main = el.querySelector(":scope > .vx-split-main");
      if (main) main.textContent = v === null ? "" : String(v);
    } else if (name === "checked") attr(el, "aria-checked", truth(v) ? "true" : "false");
    else {
      const [label, key] = accessKey(v === null ? "" : String(v));
      const span = el.querySelector(":scope > .vx-menu-label");
      if (span) span.textContent = label;
      attr(el, "data-access", key);
    }
  },
  // A stepper's number, bounds, step, wrap or tint: the halves that can
  // step no further are spent.
  stepper(el, v, name) {
    if (name === "tint") { el.style.color = v === null ? "" : color(v); return; }
    const a = { value: "aria-valuenow", min: "aria-valuemin", max: "aria-valuemax" }[name];
    if (a) attr(el, a, v === null ? null : String(v));
    else if (name === "wrap") attr(el, "data-wrap", truth(v) ? "true" : null);
    else attr(el, "data-step", v === null ? null : String(v));
    const [lo, hi, now, , wraps] = stepping(el);
    const [down, up] = el.querySelectorAll(".vx-step");
    down?.classList.toggle("vx-spent", !wraps && now <= lo);
    up?.classList.toggle("vx-spent", !wraps && now >= hi);
  },
  badge(el, v, name) {
    el.dataset[name] = v === null ? "" : String(v);
    const c = el.dataset.count, m = Math.max(Number(el.dataset.max || 99), 1);
    const n = c ? Math.max(Number(c), 0) : null;
    el.textContent = n === null ? "" : n > m ? m + "+" : String(n);
    el.classList.toggle("vx-dot", n === null);
  },
  avatar(el, v, name) {
    if (name === "image") el.dataset.image = url(v);
    else {
      el.dataset.name = v ?? "";
      attr(el, "aria-label", el.dataset.name || null);
      attr(el, "role", el.dataset.name ? "img" : null);
    }
    const u = el.dataset.image, who = el.dataset.name || "";
    el.style.backgroundImage = u ? 'url("' + u + '")' : "";
    el.textContent = u ? "" : initials(who);
    if (!("tinted" in el.dataset)) el.style.backgroundColor = avatarFill(who);
  },
  // A progress indicator's value, bounds or tint: its fill shows the
  // value's fraction of its range, and with no value it runs.
  progress(el, v, name) {
    if (name === "tint") { el.style.color = v === null ? "" : color(v); return; }
    const attr = name === "value" ? "aria-valuenow" : "aria-value" + name;
    if (v === null) el.removeAttribute(attr); else el.setAttribute(attr, String(v));
    const n = (a, d) => { const s = el.getAttribute(a); return s === null ? d : Number(s); };
    const min = n("aria-valuemin", 0), max = n("aria-valuemax", 1), now = n("aria-valuenow", null);
    if (now === null) el.style.removeProperty("--vx-at");
    else el.style.setProperty("--vx-at", String(max > min ? Math.min(Math.max((now - min) / (max - min), 0), 1) : 0));
  },
  // A field whose bind converts keeps its text while it shows as the value.
  input(el, v) {
    const s = text(v);
    if (el.value === s) return;
    const echo = el.$echo ? el.$echo(el.value) : null;
    if (echo === null || text(echo) !== s) el.value = s;
  },
  placeholder: (el, v) => attr(el, "placeholder", v),
  secure: (el, v) => { el.type = truth(v) ? "password" : "text"; },
  kind(el, v) {
    const [mode, pattern] = holding(v);
    attr(el, "inputmode", mode);
    attr(el, "pattern", pattern);
  },
  fill: (el, v) => attr(el, "autocomplete", filling(v)),
  maxlength: (el, v) => attr(el, "maxlength", v),
  invalid: (el, v) => attr(el, "aria-invalid", truth(v) ? "true" : null),
  // A number field keeps its text while it reads as the number.
  number(el, v) {
    if (v === null) return;
    const n = Number(v);
    if (reading(el.value) !== n) el.value = settled(el, n)[1];
    el.setAttribute("aria-valuenow", el.value);
  },
  selected: (el, v, radio) => select(el, v === null ? 0n : v, radio),
  page,
  turn: (el, v) => { el.$turn = Number(v ?? 0n); },
  hero: (el, v) => attr(el, "data-hero", v),
  ring: (el, v) => { el.style.outline = truth(v) ? "" : "none"; },
  key: (el, v) => attr(el, "accesskey", v),
  data(el, v, name) {
    attr(el, name, datum(v, name));
    if (name === "data-drag") el.draggable = v !== null;
  },
  axis: (el, v) => {
    if (v === null) delete el.dataset.dragAxis;
    else el.dataset.dragAxis = v === 0n ? "row" : "column";
    if (el.$drag) el.style.touchAction = dragTouch(el);
  },
  // As its `src` (0), the mask its tint shows through (1) or a background
  // pattern (2).
  source(el, v, shown) {
    const u = url(v);
    const image = u ? 'url("' + u + '")' : "none";
    if (shown === 0) el.src = u;
    else if (shown === 1) el.style.maskImage = el.style.webkitMaskImage = image;
    else el.style.backgroundImage = image;
  },
  // A video's `url`, which plays in place of its source when set, and how
  // it plays.
  media(el, v, name) {
    if (name === "facing" || name === "device") {
      const key = name === "facing" ? "vxFacing" : "vxDevice";
      const set = name === "facing" ? ["user", "environment"][Number(v ?? -1)] : v;
      if (set) el.dataset[key] = set; else delete el.dataset[key];
      camera(el);
    } else if (name === "capture") {
      if (truth(v)) delete el.dataset.vxPaused; else el.dataset.vxPaused = "";
      camera(el);
    } else if (name === "mirror") {
      if (v === null || v === undefined) delete el.dataset.vxMirror;
      else el.dataset.vxMirror = truth(v) ? "1" : "0";
      mirrored(el);
    } else if (name === "url") {
      if (v) el.src = v;
    } else if (name === "autoplay") {
      el.autoplay = truth(v);
      if (truth(v)) el.play().catch(() => {}); else el.pause();
    } else if (name === "loop") el.loop = truth(v);
    else if (name === "muted") el.muted = truth(v);
    else if (name === "controls") el.controls = truth(v);
    else if (name === "fullscreen") {
      // Asked from a gesture's handler, it goes; the browser keeps the say.
      if (truth(v) && document.fullscreenElement !== el) el.requestFullscreen?.().catch(() => {});
      else if (!truth(v) && document.fullscreenElement === el) document.exitFullscreen().catch(() => {});
    }
    else if (name === "volume") el.volume = Math.min(Math.max(Number(v ?? 1), 0), 1);
    else el.playbackRate = Number(v ?? 1);
  },
  fit(el, v, shown) {
    const fit = fits[Number(v ?? 0n)] || "contain";
    const s = el.style;
    if (shown === 0) s.objectFit = fit === "tile" ? "none" : fit;
    else if (shown === 1) {
      s.maskSize = s.webkitMaskSize = fitSize(fit);
      s.maskRepeat = s.webkitMaskRepeat = fit === "tile" ? "repeat" : "no-repeat";
      s.maskPosition = s.webkitMaskPosition = fit === "tile" ? "0 0" : "center";
    } else {
      s.backgroundSize = fitSize(fit);
      s.backgroundRepeat = fit === "tile" ? "repeat" : "no-repeat";
      s.backgroundPosition = fit === "tile" ? "0 0" : "center";
    }
  },
  vcolor: (el, v, name) => el.style.setProperty(name, color(v)),
  vopacity: (el, v, name) => el.style.setProperty(name, String(Math.min(Math.max(v ?? 1, 0), 1))),
  vradius(el, v, name) {
    el.style.setProperty(name, radius(v, false));
    el.style.setProperty(name + "-rtl", radius(v, true));
  },
  vcorner: (el, v, name) => el.style.setProperty(name, corner(v)),
  vborder: (el, v, name) => el.style.setProperty(name, stroke(v)),
  vshadow: (el, v, name) => el.style.setProperty(name, shadow(v)),
  vfill: (el, v, name) => el.style.setProperty(name, fill(v)),
  vtext_shadow: (el, v, name) => el.style.setProperty(name, textShadow(v)),
  vtext_outline: (el, v, name) => el.style.setProperty(name, textOutline(v)),
  vbackdrop(el, v, name) {
    el.style.setProperty(name, backdrop(v));
    el.style.setProperty(name + "-tint", frost(v));
  },
  vtranslate: (el, v, name) => el.style.setProperty(name, offset(v)),
  vscale: (el, v, name) => el.style.setProperty(name, scaling(v)),
  vrotate: (el, v, name) => el.style.setProperty(name, turning(v)),
  vdistance: (el, v, name) => el.style.setProperty(name, distance(v)),
  vorigin(el, v, name) {
    el.style.setProperty(name, pivot(v, false));
    el.style.setProperty(name + "-rtl", pivot(v, true));
  },
  vmove(el, v, name, property) {
    const f = v === null ? [] : v.f;
    const instant = reduced.matches && f[3] === 0n;
    const s = (x) => Math.max(Number(x ?? 0), 0) + "s";
    el.style.setProperty(name, property + " " + (instant ? "0s" : s(easeSeconds(f))) + " " +
      easing(f[2]) + " " + (instant ? "0s" : s(f[1])));
  },
  cls: (el, v, name) => el.classList.toggle(name, truth(v)),
};

const point = (e, el) => {
  const r = el.getBoundingClientRect();
  return rec([e.clientX - r.left, e.clientY - r.top]);
};
const mods = (e) => rec([bool(e.shiftKey), bool(e.ctrlKey), bool(e.altKey), bool(e.metaKey)]);
const kinds = { mouse: 0n, touch: 1n, pen: 2n };
const kind = (e) => kinds[e.pointerType] ?? 0n;
const buttons = (e) => rec([bool(e.buttons & 1), bool(e.buttons & 2), bool(e.buttons & 4)]);
const button = (e) => [0n, 2n, 1n][e.button] ?? 0n;
const keys = {
  Enter: 1n, Escape: 2n, Tab: 3n, Backspace: 4n, Delete: 5n, " ": 6n, ArrowUp: 7n,
  ArrowDown: 8n, ArrowLeft: 9n, ArrowRight: 10n, Home: 11n, End: 12n, PageUp: 13n, PageDown: 14n,
};
const key = (e) => {
  if (e.key in keys) return keys[e.key];
  if (/^F([1-9]|1[0-9]|2[0-4])$/.test(e.key)) return { t: 15, f: [BigInt(e.key.slice(1))] };
  if ([...e.key].length === 1) return { t: 0, f: [BigInt(e.key.codePointAt(0))] };
  return 16n;
};
const pointer = (route, e, el) => {
  switch (route) {
    case 0: return rec([point(e, el), mods(e)]);
    case 1: case 5: case 6: return rec([point(e, el), kind(e)]);
    default: return rec([point(e, el), button(e), buttons(e), kind(e), mods(e)]);
  }
};
const mixed = (v) => rec([v, 0, 0, 0, 0]);

// How far a press travels before it is no tap or long press.
const slop = (e) => (e.pointerType === "mouse" ? 4 : 8);

// The lift that ends a drag or a long press clicks nothing; a key's click
// is no lift.
let claimed = false;
addEventListener("pointerdown", () => { claimed = false; }, true);
addEventListener("click", (e) => {
  if (!claimed || e.detail === 0) return;
  claimed = false;
  e.stopPropagation();
  e.preventDefault();
}, true);

// Makes `el` take drags: a primary press at or under it that no nearer
// element took arms one, and travel past the slop starts it — `el` captures
// the pointer and is dragging until the lift. Each sample bubbles from `el`
// as a `viso-drag` event: its phase (0 start, 1 move, 2 end), the pointer
// event, the travel since the last sample and since the press, and the
// velocity (px/s) over the last 40ms of samples, none once cancelled.
// What a touch on `el` the browser may still pan: the axis across its drag's.
const dragTouch = (el) => ({ row: "pan-y", column: "pan-x" })[el.dataset.dragAxis] ?? "none";

const draggable = (el) => {
  if (el.$drag) return;
  el.$drag = true;
  el.style.touchAction = dragTouch(el);
  let press = null;
  const velocity = (e) => {
    const t = e.timeStamp, x = e.clientX, y = e.clientY;
    const seen = press.seen;
    seen.push([t, x, y]);
    while (seen.length > 2 && t - seen[0][0] > 100) seen.shift();
    const from = seen.find((s) => t - s[0] <= 40 && t - s[0] > 10) ?? seen[0];
    const dt = (t - from[0]) / 1000;
    return dt > 0.01 ? [(x - from[1]) / dt, (y - from[2]) / dt] : [0, 0];
  };
  const send = (phase, e) => {
    const x = e.clientX, y = e.clientY;
    const tx = x - press.x, ty = y - press.y;
    const [vx, vy] = e.type === "pointercancel" ? [0, 0] : velocity(e);
    const detail = phase === 0
      ? { phase, e, dx: tx, dy: ty, tx, ty, vx, vy }
      : { phase, e, dx: x - press.lx, dy: y - press.ly, tx, ty, vx, vy };
    press.lx = x;
    press.ly = y;
    el.dispatchEvent(new CustomEvent("viso-drag", { bubbles: true, detail }));
  };
  el.addEventListener("pointerdown", (e) => {
    if (e.button !== 0 || e.$drag || off(e.target)) return;
    e.$drag = el;
    press = { id: e.pointerId, x: e.clientX, y: e.clientY, lx: e.clientX, ly: e.clientY, on: false, seen: [[e.timeStamp, e.clientX, e.clientY]] };
  });
  el.addEventListener("pointermove", (e) => {
    if (!press || e.pointerId !== press.id) return;
    if (press.on) return send(1, e);
    velocity(e);
    const dx = e.clientX - press.x, dy = e.clientY - press.y;
    if (Math.hypot(dx, dy) < slop(e)) return;
    // A drag along one axis lets go of a press that travels across it.
    const axis = el.dataset.dragAxis;
    if (axis && (axis === "row") !== (Math.abs(dx) >= Math.abs(dy))) { press = null; return; }
    press.on = true;
    el.setPointerCapture(e.pointerId);
    el.dataset.visoDragging = "";
    send(0, e);
  });
  const end = (e) => {
    if (!press || e.pointerId !== press.id) return;
    if (press.on) {
      send(2, e);
      delete el.dataset.visoDragging;
      claimed = true;
    }
    press = null;
  };
  el.addEventListener("pointerup", end);
  el.addEventListener("pointercancel", end);
};

// Makes `el` take pinches: two fingers at or under it that no nearer element
// took, travelling past the slop together, Safari's trackpad gesture, and a
// wheel turned with Control held (a browser's trackpad pinch), which ends
// once it rests 150ms. Each sample bubbles from `el` as a `viso-pinch`
// event: its phase (0 start, 1 move, 2 end), the focal point, the scale and
// turn (degrees, clockwise) since the fingers landed, those since the last
// sample, and the focal point's travel since it.
const pinchable = (el) => {
  if (el.$pinch) return;
  el.$pinch = true;
  el.style.touchAction = "none";
  let fingers = [], on = false, from = null, angle = 0, turned = 0, last = null, rest = 0;
  const send = (phase, x, y, scale, turn) => {
    const was = last ?? { x, y, scale: 1, turn: 0 };
    last = { x, y, scale, turn };
    el.dispatchEvent(new CustomEvent("viso-pinch", { bubbles: true, detail: {
      phase, x, y, scale, turn, ds: scale / was.scale, dt: turn - was.turn, px: x - was.x, py: y - was.y,
    } }));
    if (phase === 2) last = null;
  };
  const span = () => {
    const [a, b] = fingers;
    const dx = b.x - a.x, dy = b.y - a.y;
    return { d: Math.max(Math.hypot(dx, dy), 1), a: Math.atan2(dy, dx) * 180 / Math.PI, x: (a.x + b.x) / 2, y: (a.y + b.y) / 2 };
  };
  el.addEventListener("pointerdown", (e) => {
    if (e.pointerType !== "touch" || e.$pinch || off(e.target) || fingers.length === 2) return;
    e.$pinch = el;
    fingers.push({ id: e.pointerId, x: e.clientX, y: e.clientY });
    if (fingers.length === 2) { from = span(); angle = from.a; turned = 0; on = false; }
  });
  el.addEventListener("pointermove", (e) => {
    const f = fingers.find((f) => f.id === e.pointerId);
    if (!f) return;
    f.x = e.clientX; f.y = e.clientY;
    if (fingers.length < 2) return;
    const now = span();
    turned += ((now.a - angle + 540) % 360) - 180;
    angle = now.a;
    const turn = turned;
    if (!on) {
      const moved = Math.hypot(now.x - from.x, now.y - from.y);
      if (Math.max(moved, Math.abs(now.d - from.d), Math.abs(turn) * Math.PI / 180 * from.d / 2) < slop(e)) return;
      on = true;
      claimed = true;
      for (const g of fingers) try { el.setPointerCapture(g.id); } catch (_) {}
      return send(0, now.x, now.y, now.d / from.d, turn);
    }
    send(1, now.x, now.y, now.d / from.d, turn);
  });
  const lift = (e) => {
    const at = fingers.findIndex((f) => f.id === e.pointerId);
    if (at < 0) return;
    if (on) { const now = span(); send(2, now.x, now.y, now.d / from.d, last.turn); on = false; }
    fingers.splice(at, 1);
  };
  el.addEventListener("pointerup", lift);
  el.addEventListener("pointercancel", lift);
  let gesture = null;
  const pad = (e) => {
    e.preventDefault();
    if (e.$pinch || fingers.length) return;
    e.$pinch = el;
    if (e.type === "gesturestart") gesture = true;
    if (!gesture) return;
    send(e.type === "gesturestart" ? 0 : e.type === "gestureend" ? 2 : 1, e.clientX, e.clientY, e.scale || 1, e.rotation || 0);
    if (e.type === "gestureend") gesture = null;
  };
  el.addEventListener("gesturestart", pad);
  el.addEventListener("gesturechange", pad);
  el.addEventListener("gestureend", pad);
  el.addEventListener("wheel", (e) => {
    if (!e.ctrlKey || e.$pinch || off(e.target)) return;
    e.preventDefault();
    e.$pinch = el;
    const going = !!last && !!rest;
    const scale = (going ? last.scale : 1) * Math.exp(-e.deltaY / 100);
    send(going ? 1 : 0, e.clientX, e.clientY, scale, going ? last.turn : 0);
    clearTimeout(rest);
    rest = setTimeout(() => { rest = 0; send(2, last.x, last.y, last.scale, last.turn); }, 150);
  }, { passive: false });
};

// Makes `el` a camera view: it shows the stream of the camera its
// `data-vx-device` or `data-vx-facing` names (the browser's default without
// either), asked of the browser, which asks its reader once. Paused
// (`data-vx-paused`) it lets the camera go; a camera it cannot have fires
// `error`. Called again, it asks for another camera only when they changed.
const camera = (el) => {
  const stop = () => {
    for (const t of el.srcObject?.getTracks?.() ?? []) t.stop();
    el.srcObject = null;
  };
  if (el.dataset.vxPaused !== undefined || !navigator.mediaDevices) {
    el.$camera = null;
    el.pause();
    stop();
    if (!navigator.mediaDevices) el.dispatchEvent(new Event("error"));
    return;
  }
  const device = el.dataset.vxDevice, facing = el.dataset.vxFacing;
  const key = (device ?? "") + "|" + (facing ?? "");
  if (el.$camera === key) return;
  el.$camera = key;
  stop();
  const video = device ? { deviceId: { exact: device } } : facing ? { facingMode: facing } : true;
  navigator.mediaDevices.getUserMedia({ video, audio: false }).then((stream) => {
    if (el.$camera !== key) {
      for (const t of stream.getTracks()) t.stop();
      return;
    }
    el.srcObject = stream;
    mirrored(el);
    el.play().catch(() => {});
  }, () => {
    if (el.$camera === key) el.dispatchEvent(new Event("error"));
  });
};
// Shows camera view `el` flipped left to right as its `data-vx-mirror`
// says, else when its camera faces the user, as a laptop's does.
const mirrored = (el) => {
  const asked = el.dataset.vxMirror;
  const track = el.srcObject?.getVideoTracks?.()[0];
  const facing = track?.getSettings?.().facingMode ?? el.dataset.vxFacing;
  const on = asked === undefined ? facing !== "environment" : asked === "1";
  el.style.scale = on ? "-1 1" : "";
};

// Makes `el` a viewer of its first element child: a drag pans the child, a
// pinch zooms it about the pinch's middle as the middle's travel pans it, a
// wheel pans it, arrows and page keys pan it, `+` and `-` zoom it and `0` or
// Home put it back, and a double click zooms to `data-double-tap` (2.5 when
// absent, none when empty) and back. The child keeps its edges at or past
// `el`'s while larger and its middle on `el`'s while smaller,
// `data-pan-margin` further either way, and its scale within
// `data-min-scale`..`data-max-scale` (1 and 4 when absent); a drag that
// lifts moving coasts on, and a zoom asked for glides.
const viewer = (el) => {
  if (el.$viewer) return;
  draggable(el);
  pinchable(el);
  if (getComputedStyle(el).position === "static") el.style.position = "relative";
  const v = { s: 1, x: 0, y: 0, run: null, pinched: false };
  el.$viewer = v;
  const num = (name, d) => { const n = parseFloat(el.dataset[name]); return Number.isFinite(n) ? n : d; };
  const least = () => num("minScale", 1);
  const most = () => Math.max(num("maxScale", 4), least());
  const rest = () => Math.min(Math.max(1, least()), most());
  const kid = () => el.firstElementChild;
  const within = (n, [a, b]) => Math.min(Math.max(n, a), b);
  // The least and greatest pan across (axis 0) or down at scale `s`: the
  // shift of the child's corner from where it was laid out.
  const span = (s, axis) => {
    const c = kid();
    if (!c) return [0, 0];
    const [ve, c0, ce] = axis
      ? [el.clientHeight, c.offsetTop, c.offsetHeight]
      : [el.clientWidth, c.offsetLeft, c.offsetWidth];
    const shown = ce * s, m = num("panMargin", 0);
    const [a, b] = shown >= ve ? [ve - shown, 0] : [(ve - shown) / 2, (ve - shown) / 2];
    return [a - m - c0, b + m - c0];
  };
  const placed = (p) => "translate(" + p.x + "px, " + p.y + "px) scale(" + p.s + ")";
  const show = () => {
    const c = kid();
    if (!c) return;
    c.style.transformOrigin = "0 0";
    c.style.transform = placed(v);
  };
  // Ends the motion under way where it has come to.
  const stop = () => {
    if (!v.run) return;
    const { a, at, from, seconds } = v.run;
    v.run = null;
    Object.assign(v, at(Math.min((performance.now() - from) / 1000, seconds)));
    a.cancel();
    show();
  };
  // Moves the child along the path `at(t)` traces over `seconds`, played
  // by the browser from samples a sixtieth of a second apart; it rests
  // where the path ends.
  const travel = (at, seconds) => {
    stop();
    const c = kid();
    if (!c) return;
    const n = Math.max(Math.ceil(seconds * 60), 1);
    const frames = [];
    for (let i = 0; i <= n; i++) frames.push({ transform: placed(at(seconds * i / n)) });
    Object.assign(v, at(seconds));
    show();
    if (seconds > 0) v.run = { a: c.animate(frames, { duration: seconds * 1000, easing: "linear" }), at, from: performance.now(), seconds };
  };
  // Brings where it rests, or where its motion ends, within the limits: a
  // motion ending within them goes on.
  const fit = () => {
    const s = within(v.s, [least(), most()]);
    const x = within(v.x, span(s, 0)), y = within(v.y, span(s, 1));
    if (s === v.s && x === v.x && y === v.y) return;
    stop();
    v.s = within(v.s, [least(), most()]);
    v.x = within(v.x, span(v.s, 0));
    v.y = within(v.y, span(v.s, 1));
    show();
  };
  // A point of the page, and el's middle, from where the child was laid out.
  const local = (px, py) => {
    const r = el.getBoundingClientRect(), c = kid();
    return [px - r.left - el.clientLeft - c.offsetLeft, py - r.top - el.clientTop - c.offsetTop];
  };
  const middle = () => { const c = kid(); return [el.clientWidth / 2 - c.offsetLeft, el.clientHeight / 2 - c.offsetTop]; };
  // Scales by `k` about (fx, fy), within the limits.
  const zoom = (k, fx, fy) => {
    const s = within(v.s * k, [least(), most()]);
    const r = s / v.s;
    v.x = fx - (fx - v.x) * r;
    v.y = fy - (fy - v.y) * r;
    v.s = s;
  };
  // Glides to scale `s` keeping what shows at (fx, fy) there, or with it
  // heading where pan `to` puts it: the scale evenly in proportion, the
  // point straight, along a critically damped spring.
  const glide = (s, fx, fy, to) => {
    stop();
    if (!kid()) return;
    s = within(s, [least(), most()]);
    const q = [(fx - v.x) / v.s, (fy - v.y) / v.s];
    const [tx, ty] = to ?? [fx - q[0] * s, fy - q[1] * s];
    const x1 = within(tx, span(s, 0)), y1 = within(ty, span(s, 1));
    const s0 = v.s, end = [x1 + q[0] * s, y1 + q[1] * s];
    const at = (t) => {
      const left = (1 + 14 * t) * Math.exp(-14 * t);
      if (left < 1e-3) return { s, x: x1, y: y1 };
      const p = 1 - left, k = Math.exp(Math.log(s0) + (Math.log(s) - Math.log(s0)) * p);
      return { s: k, x: fx + (end[0] - fx) * p - q[0] * k, y: fy + (end[1] - fy) * p - q[1] * k };
    };
    travel(at, reduced.matches ? 0 : 0.66);
  };
  // Coasts on at (vx, vy) px/s, slowing as a native scroller does, each
  // axis until it rests or meets the bounds.
  const coast = (vx, vy) => {
    stop();
    const speed = Math.hypot(vx, vy);
    if (speed < 50) return;
    const lambda = -Math.log(0.998) * 1000;
    const from = { s: v.s, x: v.x, y: v.y }, ax = span(v.s, 0), ay = span(v.s, 1);
    const at = (t) => {
      const gone = (1 - Math.exp(-lambda * t)) / lambda;
      return { s: from.s, x: within(from.x + vx * gone, ax), y: within(from.y + vy * gone, ay) };
    };
    travel(at, Math.log(speed / 5) / lambda);
  };
  el.addEventListener("viso-drag", (e) => {
    if (e.target !== el) return;
    const d = e.detail;
    if (d.phase === 0) v.pinched = false;
    if (v.pinched) return;
    stop();
    v.x += d.dx;
    v.y += d.dy;
    fit();
    if (d.phase === 2) coast(d.vx, d.vy);
  });
  el.addEventListener("viso-pinch", (e) => {
    if (e.target !== el) return;
    const d = e.detail;
    v.pinched = true;
    stop();
    if (d.phase === 2) return;
    v.x += d.px;
    v.y += d.py;
    const [fx, fy] = local(d.x, d.y);
    zoom(d.ds, fx, fy);
    fit();
  });
  el.addEventListener("wheel", (e) => {
    if (e.ctrlKey || e.$viewer || off(e.target)) return;
    stop();
    const k = e.deltaMode === 1 ? 16 : e.deltaMode === 2 ? el.clientHeight : 1;
    const x = within(v.x - e.deltaX * k, span(v.s, 0)), y = within(v.y - e.deltaY * k, span(v.s, 1));
    if (x === v.x && y === v.y) return;
    e.preventDefault();
    e.$viewer = el;
    v.x = x;
    v.y = y;
    show();
  }, { passive: false });
  el.addEventListener("dblclick", (e) => {
    const to = el.dataset.doubleTap;
    if (to === "" || off(e.target) || !kid()) return;
    if (v.s > rest() * 1.01) return glide(rest(), ...middle(), [0, 0]);
    glide(to === undefined ? 2.5 : parseFloat(to), ...local(e.clientX, e.clientY));
  });
  el.addEventListener("keydown", (e) => {
    if (e.ctrlKey || e.metaKey || e.altKey || off(e.target) || !kid()) return;
    const line = 40, page = el.clientHeight * 0.875;
    if (e.key === "+" || e.key === "=") { e.preventDefault(); return glide(v.s * 1.25, ...middle()); }
    if (e.shiftKey) return;
    if (e.key === "-") { e.preventDefault(); return glide(v.s / 1.25, ...middle()); }
    if (e.key === "0" || e.key === "Home") { e.preventDefault(); return glide(rest(), ...middle(), [0, 0]); }
    const by = { ArrowLeft: [line, 0], ArrowRight: [-line, 0], ArrowUp: [0, line], ArrowDown: [0, -line], PageUp: [0, page], PageDown: [0, -page] }[e.key];
    if (!by) return;
    const to = [within(v.x + by[0], span(v.s, 0)), within(v.y + by[1], span(v.s, 1))];
    if (to[0] === v.x && to[1] === v.y) return;
    e.preventDefault();
    glide(v.s, ...middle(), to);
  });
  new ResizeObserver(fit).observe(el);
  new MutationObserver(fit).observe(el, { attributes: true, attributeFilter: ["data-min-scale", "data-max-scale", "data-pan-margin"] });
  fit();
  show();
};

// The swipe row standing open, if one does: one at a time.
let swiped = null;

// Makes `el` a swipe row: a drag across slides its first child not marked
// `data-swipe-edge` aside, and the panel marked for the edge it uncovers
// (0 leading, 1 trailing) slides in after it, its edge held to the
// content's. Let go past half the panel's actions or flicked open, it
// springs open on them, else shut; an edge `data-full-swipe` names (bit 0
// leading, bit 1 trailing; trailing unless set) lets a swipe carry the
// content off, which tells the row by a `viso-fullswipe` event before it
// springs back. A trackpad's swipe across slides it too, a press elsewhere
// in its list or a scroll shuts it, the press clicking nothing, and a press
// on an action shuts it once it clicks. The focus coming to an action opens
// the row on it; Escape shuts it.
// A sheet: a dialog whose first child, its panel, lies against the edge
// its `data-sheet-edge` names (0 the bottom, 1 the top, 2 the leading, 3
// the trailing) and slides in, while open, to the detent its `data-detent`
// picks among its `data-detents` — each `N%` of the window along its axis,
// `Npx` or `full`, none for all of the panel — and out before it closes, its
// own box, the scrim, darkening as it comes. A drag on the panel along its
// axis carries it; let go, it springs to the detent nearest where its speed
// would carry it, telling which by a `viso-detent` event `{ detent }`, or,
// past its least detent unless `data-dismissible` is "false", off, telling
// a `viso-dismiss` event; one the view keeps open springs back.
const sheet = (el) => {
  if (el.$sheet) return;
  const panel = () => el.firstElementChild;
  const edge = () => Number(el.dataset.sheetEdge || 0);
  const down = () => edge() < 2;
  const rtl = () => getComputedStyle(el).direction === "rtl";
  // The way the panel slides in along its axis: 1 down or right.
  const inward = () => { const e = edge(); return e === 0 ? -1 : e === 1 ? 1 : (e === 2) !== rtl() ? 1 : -1; };
  const full = () => { const p = panel(); return p ? (down() ? p.offsetHeight : p.offsetWidth) : 0; };
  const surface = () => (down() ? window.innerHeight : window.innerWidth);
  const extents = () => {
    const f = full(), all = (el.dataset.detents || "full").split(" ").filter(Boolean);
    return all.map((d) => Math.min(Math.max(d === "full" ? f : d.endsWith("%") ? (parseFloat(d) / 100) * surface() : parseFloat(d), 0), f));
  };
  const dismissible = () => el.dataset.dismissible !== "false";
  const v = { shown: 0, raw: 0, run: null, open: false, held: false, detent: Number(el.dataset.detent || 0), scrim: getComputedStyle(el).backgroundColor };
  el.$sheet = v;
  const aim = () => { const e = extents(); return e[Math.min(v.detent, e.length - 1)]; };
  // The panel's slide and the scrim's dim with `s` of it showing.
  const slide = (s) => (down() ? "translateY(" : "translateX(") + -inward() * Math.max(full() - s, 0) + "px)";
  const dim = (s) => {
    const least = extents()[0];
    const d = least > 0 ? Math.min(Math.max(s / least, 0), 1) : v.open ? 1 : 0;
    return "color-mix(in srgb, " + v.scrim + " " + d * 100 + "%, transparent)";
  };
  const show = () => {
    const p = panel();
    if (p) p.style.transform = slide(v.shown);
    el.style.backgroundColor = dim(v.shown);
  };
  // Ends the spring under way where it has come to.
  const stop = () => {
    if (!v.run) return;
    const { anims, at, from, seconds, timer } = v.run;
    v.run = null;
    clearTimeout(timer);
    v.shown = at(Math.min((performance.now() - from) / 1000, seconds));
    for (const a of anims) a.cancel();
    show();
  };
  // Springs to show `to` from moving at `speed` px/s of it, critically
  // damped; then `then` runs.
  const spring = (to, speed, then) => {
    stop();
    const e0 = v.shown - to;
    const at = (t) => to + (e0 + (speed + 20 * e0) * t) * Math.exp(-20 * t);
    let seconds = 0;
    if (!reduced.matches) while (seconds < 1.5 && (Math.abs(at(seconds) - to) > 0.5 || seconds < 0.05)) seconds += 1 / 60;
    v.shown = to;
    show();
    if (seconds === 0) return then && then();
    const n = Math.ceil(seconds * 60), slides = [], dims = [];
    for (let i = 0; i <= n; i++) {
      const s = at((seconds * i) / n);
      slides.push({ transform: slide(s) });
      dims.push({ backgroundColor: dim(s) });
    }
    const timing = { duration: seconds * 1000, easing: "linear" };
    const anims = [el.animate(dims, timing)];
    if (panel()) anims.push(panel().animate(slides, timing));
    const timer = setTimeout(() => { if (v.run && v.run.timer === timer) { v.run = null; if (then) then(); } }, seconds * 1000);
    v.run = { anims, at, from: performance.now(), seconds, timer };
  };
  v.present = (on) => {
    if (on === v.open) return;
    v.open = on;
    if (on) {
      if (!el.open) el.showModal();
      show();
      if (!v.held) spring(aim(), 0);
    } else if (!v.held) spring(0, 0, () => { if (!v.open && el.open) el.close(); });
  };
  const rest = () => { if (v.open && !v.held) spring(aim(), 0); };
  // How much shows for a drag that travelled `raw`: all of it at most, and
  // below its least detent eased unless a drag dismisses it.
  const shape = (raw) => {
    const least = extents()[0];
    raw = Math.min(raw, full());
    if (raw >= least || dismissible()) return Math.max(raw, 0);
    const d = least - raw, m = least * 0.15;
    return least - (m * 0.55 * d) / (m * 0.55 + d);
  };
  const release = (speed) => {
    const e = extents(), projected = v.shown + speed * 0.2;
    const near = e.map((x, i) => [x, i]);
    if (dismissible()) near.push([0, -1]);
    let best = near[0];
    for (const c of near) if (Math.abs(c[0] - projected) < Math.abs(best[0] - projected)) best = c;
    if (best[1] < 0) {
      el.dispatchEvent(new CustomEvent("viso-dismiss"));
      if (v.open) spring(aim(), speed);
      else spring(0, speed, () => { if (!v.open && el.open) el.close(); });
      return;
    }
    const moved = best[1] !== v.detent;
    v.detent = best[1];
    spring(best[0], speed);
    if (moved) el.dispatchEvent(new CustomEvent("viso-detent", { detail: { detent: best[1] } }));
  };
  const p = panel();
  if (p) {
    p.dataset.dragAxis = down() ? "column" : "row";
    draggable(p);
    p.addEventListener("viso-drag", (e) => {
      if (e.target !== p) return;
      const d = e.detail;
      if (d.phase === 0) {
        stop();
        v.held = true;
        v.raw = v.shown;
      }
      v.raw += (down() ? d.dy : d.dx) * inward();
      v.shown = shape(v.raw);
      show();
      if (d.phase === 2) {
        v.held = false;
        release((down() ? d.vy : d.vx) * inward());
      }
    });
  }
  new MutationObserver(() => {
    const d = Number(el.dataset.detent || 0);
    if (d !== v.detent) { v.detent = d; rest(); }
  }).observe(el, { attributes: true, attributeFilter: ["data-detent"] });
  if (el.hasAttribute("open")) {
    el.removeAttribute("open");
    v.present(true);
  } else show();
};

const swipeRow = (el) => {
  if (el.$swipe) return;
  el.dataset.dragAxis = "row";
  draggable(el);
  if (getComputedStyle(el).position === "static") el.style.position = "relative";
  el.style.isolation = "isolate";
  const v = { x: 0, raw: 0, run: null, full: null, focus: false, pad: null, armed: false };
  el.$swipe = v;
  const panel = (edge) => [...el.children].find((c) => c.dataset.swipeEdge === String(edge));
  const content = () => [...el.children].find((c) => c.dataset.swipeEdge === undefined);
  const rtl = () => getComputedStyle(el).direction === "rtl";
  // The way the content slides to show `edge`'s actions: 1 to the right.
  const sign = (edge) => ((edge === 0) !== rtl() ? 1 : -1);
  const edgeOf = (x) => (x * sign(0) > 0 ? 0 : 1);
  const width = () => el.clientWidth;
  const reach = (edge) => {
    const p = panel(edge);
    if (!p || !p.children.length) return 0;
    let lo = Infinity, hi = -Infinity;
    for (const c of p.children) {
      lo = Math.min(lo, c.offsetLeft);
      hi = Math.max(hi, c.offsetLeft + c.offsetWidth);
    }
    return Math.min(Math.max(hi - lo, 0), width());
  };
  const full = (edge) => (Number(el.dataset.fullSwipe || 2) & (edge === 0 ? 1 : 2)) !== 0 && reach(edge) > 0;
  const mark = (edge) => Math.min(Math.max(width() * 0.55, reach(edge) + 48), width() * 0.95);
  const stretch = () => width() * 0.15;
  const eased = (m, d) => (d <= 0 ? 0 : (m * 0.55 * d) / (m * 0.55 + d));
  const uneased = (m, d) => { if (d <= 0) return 0; const s = Math.min(m, d * 0.999); return (s * d) / (0.55 * (d - s)); };
  // Where the content shows for a travel of `raw`, and back.
  const shape = (raw) => {
    if (raw === 0) return 0;
    const edge = edgeOf(raw), r = reach(edge), m = Math.abs(raw);
    if (r === 0) return 0;
    const shown = full(edge) ? Math.min(m, width()) : m <= r ? m : r + eased(m - r, stretch());
    return Math.sign(raw) * shown;
  };
  const unshape = (x) => {
    if (x === 0) return 0;
    const edge = edgeOf(x), r = reach(edge), m = Math.abs(x);
    return Math.sign(x) * (full(edge) || m <= r ? m : r + uneased(m - r, stretch()));
  };
  const parts = () => [[content(), 0], [panel(0), -sign(0)], [panel(1), -sign(1)]].filter(([n]) => n);
  const put = (x) => {
    for (const [n, away] of parts()) n.style.transform = "translateX(" + (x + away * width()) + "px)";
  };
  const show = () => put(v.x);
  // Past a full swipe's mark the row arms, with a tick where the device
  // vibrates: the outermost action slides in to the content's edge and the
  // others go under the content, the panel's fill covering the row.
  const arm = (on) => {
    if (on === v.armed) return;
    v.armed = on;
    if (on && navigator.vibrate) navigator.vibrate(10);
    const shown = edgeOf(v.x);
    for (const edge of [0, 1]) {
      const p = panel(edge);
      if (!p) continue;
      const s = sign(edge), near = s > 0 ? p.offsetWidth : 0;
      const span = (c) => (s > 0
        ? [near - c.offsetLeft - c.offsetWidth, near - c.offsetLeft]
        : [c.offsetLeft - near, c.offsetLeft + c.offsetWidth - near]);
      const kids = [...p.children];
      const outer = kids.reduce((o, c) => (!o || span(c)[0] > span(o)[0] ? c : o), null);
      for (const c of kids) {
        const [from, to] = span(c);
        c.style.transition = reduced.matches ? "" : "transform 200ms ease-in-out";
        c.style.transform = on && edge === shown ? "translateX(" + s * (c === outer ? from : to) + "px)" : "";
      }
    }
  };
  const aim = () => arm(v.x !== 0 && full(edgeOf(v.x)) && Math.abs(v.x) >= mark(edgeOf(v.x)));
  // Ends the spring under way where it has come to.
  const stop = () => {
    if (!v.run) return;
    const { anims, at, from, seconds, timer } = v.run;
    v.run = null;
    clearTimeout(timer);
    v.x = at(Math.min((performance.now() - from) / 1000, seconds));
    for (const a of anims) a.cancel();
    show();
  };
  // Springs to `to` from moving at `speed` px/s, critically damped; then
  // `then` runs.
  const spring = (to, speed, then) => {
    stop();
    const e0 = v.x - to;
    const at = (t) => to + (e0 + (speed + 20 * e0) * t) * Math.exp(-20 * t);
    let seconds = 0;
    if (!reduced.matches) while (seconds < 1.5 && (Math.abs(at(seconds) - to) > 0.5 || seconds < 0.05)) seconds += 1 / 60;
    v.x = to;
    show();
    if (seconds === 0) return then && then();
    const n = Math.ceil(seconds * 60);
    const anims = parts().map(([node, away]) => {
      const frames = [];
      for (let i = 0; i <= n; i++) frames.push({ transform: "translateX(" + (at((seconds * i) / n) + away * width()) + "px)" });
      return node.animate(frames, { duration: seconds * 1000, easing: "linear" });
    });
    const timer = setTimeout(() => { if (v.run && v.run.timer === timer) { v.run = null; if (then) then(); } }, seconds * 1000);
    v.run = { anims, at, from: performance.now(), seconds, timer };
  };
  const shut = () => {
    v.full = null;
    v.focus = false;
    arm(false);
    if (swiped === el) swiped = null;
    spring(0, 0);
  };
  const open = (edge, speed = 0) => {
    if (swiped && swiped !== el) swiped.$swipe.shut();
    swiped = el;
    spring(sign(edge) * reach(edge), speed);
  };
  v.shut = shut;
  // Lets the row go moving at `speed` px/s across.
  const release = (speed) => {
    const x = v.x, way = x !== 0 ? x : speed;
    if (way === 0) return shut();
    const edge = edgeOf(way), r = reach(edge);
    if (x !== 0 && full(edge) && Math.abs(x) >= mark(edge)) {
      if (swiped && swiped !== el) swiped.$swipe.shut();
      swiped = el;
      return spring(sign(edge) * width(), speed, () => {
        el.dispatchEvent(new CustomEvent("viso-fullswipe", { detail: { edge } }));
        setTimeout(shut, reduced.matches ? 0 : 150);
      });
    }
    const opens = Math.abs(speed) >= 400 ? x === 0 || speed * x > 0 : r > 0 && Math.abs(x) >= r / 2;
    if (opens && r > 0) open(edge, speed);
    else shut();
  };
  el.addEventListener("viso-drag", (e) => {
    if (e.target !== el) return;
    const d = e.detail;
    if (d.phase === 0) {
      stop();
      if (swiped && swiped !== el) swiped.$swipe.shut();
      v.raw = unshape(v.x);
    }
    v.raw += d.dx;
    v.x = shape(v.raw);
    show();
    aim();
    if (d.phase === 2) release(d.vx);
  });
  // A trackpad's swipe across, until it rests a moment.
  el.addEventListener("wheel", (e) => {
    if (e.ctrlKey || e.deltaMode !== 0 || e.$swipe) return;
    if (!v.pad && Math.abs(e.deltaX) <= Math.abs(e.deltaY) * 1.5) return;
    e.$swipe = el;
    e.preventDefault();
    if (!v.pad) {
      stop();
      if (swiped && swiped !== el) swiped.$swipe.shut();
      v.raw = unshape(v.x);
      v.pad = { timer: 0, seen: [] };
    }
    clearTimeout(v.pad.timer);
    v.raw -= e.deltaX;
    v.x = shape(v.raw);
    v.pad.seen.push([e.timeStamp, v.raw]);
    show();
    aim();
    v.pad.timer = setTimeout(() => {
      const seen = v.pad.seen;
      v.pad = null;
      const a = seen[Math.max(seen.length - 4, 0)], b = seen[seen.length - 1];
      const dt = (b[0] - a[0]) / 1000;
      release(dt > 0.01 ? (b[1] - a[1]) / dt : 0);
    }, 120);
  }, { passive: false });
  // A press on an action shuts the row once the action clicked.
  el.addEventListener("click", (e) => {
    if (swiped === el && [panel(0), panel(1)].some((p) => p && p.contains(e.target))) shut();
  });
  el.addEventListener("focusin", (e) => {
    const edge = [0, 1].find((k) => panel(k) && panel(k).contains(e.target));
    if (edge === undefined) return;
    if (swiped !== el || edgeOf(v.x) !== edge) {
      open(edge);
      v.focus = true;
    }
  });
  el.addEventListener("focusout", (e) => {
    if (!v.focus) return;
    if ([panel(0), panel(1)].some((p) => p && p.contains(e.relatedTarget))) return;
    shut();
  });
  el.addEventListener("keydown", (e) => {
    if (e.key !== "Escape" || swiped !== el) return;
    e.preventDefault();
    e.stopPropagation();
    if ([panel(0), panel(1)].some((p) => p && p.contains(document.activeElement)) && el.tabIndex >= 0) el.focus();
    shut();
  });
  for (const [edge, p] of [[0, panel(0)], [1, panel(1)]]) {
    if (p) p.style.justifyContent = edge === 0 ? "flex-end" : "flex-start";
  }
  new ResizeObserver(() => { if (!v.run && v.x !== 0) v.x = sign(edgeOf(v.x)) * reach(edgeOf(v.x)); show(); }).observe(el);
  show();
};

// A press anywhere but on the open swipe row's actions shuts it, and one
// within its list clicks nothing; a scroll elsewhere shuts it too.
addEventListener("pointerdown", (e) => {
  const row = swiped;
  if (!row) return;
  const on = [...row.children].some((c) => c.dataset.swipeEdge !== undefined && c.contains(e.target));
  if (on) return;
  let list = row.parentElement;
  while (list && list !== document.body && !/(auto|scroll)/.test(getComputedStyle(list).overflowY + getComputedStyle(list).overflowX)) list = list.parentElement;
  if ((list && list !== document.body ? list : row).contains(e.target)) claimed = true;
  row.$swipe.shut();
}, true);
addEventListener("wheel", (e) => {
  if (swiped && !e.$swipe && !swiped.contains(e.target)) swiped.$swipe.shut();
}, { passive: true });

// Makes `el` a reorderable list: its rows are its children, or its
// content's if it scrolls one. A drag on a `data-reorder-handle` within a
// row lifts the row above the others and carries it along the list, the
// rows between sliding aside by their midpoints; held near either end of
// the viewport it scrolls, and a wheel scrolls it, the row kept under the
// pointer. Let go, it slides into its gap and tells the list where it went
// by a `viso-reorder` event `{ from, to }`, `to` among the rows without it;
// back in its place it tells nothing. Space or Enter on a handle lifts its
// row, the arrows along the list move it, Space or Enter drops it, and
// Escape, a press or the focus leaving puts it back.
const reorderList = (el) => {
  if (el.$reorder) return;
  el.$reorder = true;
  const scrolls = (n) => /(auto|scroll)/.test(getComputedStyle(n).overflowY + getComputedStyle(n).overflowX);
  const rowsOf = () => (scrolls(el) && el.children.length === 1 ? el.firstElementChild : el);
  const slide = 200;
  let lift = null;
  const at = (e) => (lift.y ? e.clientY : e.clientX);
  const origin = () => { const r = lift.rows.getBoundingClientRect(); return lift.y ? r.top : r.left; };
  const put = (n, by, moving) => {
    n.style.transition = moving && !reduced.matches ? "transform " + slide + "ms cubic-bezier(0.2, 0, 0, 1)" : "";
    n.style.transform = by ? (lift.y ? "translateY(" : "translateX(") + by + "px)" : "";
  };
  const begin = (handle, pointer, grip) => {
    const rows = rowsOf();
    const row = [...rows.children].find((c) => c.contains(handle));
    if (!row) return;
    const s = getComputedStyle(rows);
    const y = !(s.display.includes("flex") && s.flexDirection.startsWith("row"));
    const all = [...rows.children];
    const o = y ? rows.getBoundingClientRect().top : rows.getBoundingClientRect().left;
    const spans = all.map((c) => { const r = c.getBoundingClientRect(); return y ? [r.top - o, r.bottom - o] : [r.left - o, r.right - o]; });
    const from = all.indexOf(row);
    // Which way the places grow, and the gap to a neighbour.
    const flow = all.length > 1 && spans[Math.min(from + 1, all.length - 1)][0] < spans[Math.max(from - 1, 0)][0] ? -1 : 1;
    const next = spans[from + 1], prev = spans[from - 1], [lo, hi] = spans[from];
    const gap = flow > 0 ? (next ? next[0] - hi : prev ? lo - prev[1] : 0) : (next ? lo - next[1] : prev ? prev[0] - hi : 0);
    let scroller = rows;
    while (scroller && scroller !== document.body && !scrolls(scroller)) scroller = scroller.parentElement;
    lift = { rows, row, all, spans, from, to: from, y, flow, pitch: hi - lo + Math.max(gap, 0), pointer, grip: 0, at: 0, timer: 0, handle, scroller: scroller !== document.body ? scroller : null, offset: 0 };
    lift.grip = grip - o;
    if (getComputedStyle(row).position === "static") row.style.position = "relative";
    row.style.zIndex = "1";
    lift.timer = setInterval(edge, 16);
    if (lift.scroller) lift.scroller.addEventListener("scroll", follow, { passive: true });
  };
  // Where the rows slide: the lifted one by `offset`, the others aside of
  // the gap it would land in.
  const lay = () => {
    const { all, spans, from, flow, pitch, row } = lift;
    for (let j = 0; j < all.length; j++) {
      if (all[j] === row) continue;
      const by = from < j && j <= lift.to ? -flow * pitch : lift.to <= j && j < from ? flow * pitch : 0;
      put(all[j], by, true);
    }
  };
  const landing = () => {
    const { spans, from, to, flow } = lift;
    if (to === from) return 0;
    return to > from ? (flow > 0 ? spans[to][1] - spans[from][1] : spans[to][0] - spans[from][0]) : (flow > 0 ? spans[to][0] - spans[from][0] : spans[to][1] - spans[from][1]);
  };
  const follow = () => {
    if (!lift || lift.pointer === null) return;
    const { spans, from } = lift;
    const last = spans.length - 1;
    const pos = lift.at - origin();
    const offset = Math.min(Math.max(pos - lift.grip, spans[0][0] - spans[from][0]), Math.max(spans[last][1] - spans[from][1], spans[0][0] - spans[from][0]));
    lift.offset = offset;
    const mid = (spans[from][0] + spans[from][1]) / 2 + offset;
    let to = 0;
    for (let j = 0; j < spans.length; j++) if (j !== from && ((spans[j][0] + spans[j][1]) / 2 - mid) * lift.flow < 0) to++;
    lift.to = to;
    put(lift.row, offset, false);
    lay();
  };
  // Held near an end of the viewport, the pointer scrolls it.
  const edge = () => {
    if (!lift || lift.pointer === null || !lift.scroller) return;
    const r = lift.scroller.getBoundingClientRect();
    const [v0, v1] = lift.y ? [r.top, r.bottom] : [r.left, r.right];
    const band = Math.min(40, (v1 - v0) / 3);
    const near = Math.min((v0 + band - lift.at) / band, 1), far = Math.min((lift.at - (v1 - band)) / band, 1);
    const by = near > 0 ? -800 * near / 60 : far > 0 ? 800 * far / 60 : 0;
    if (!by) return;
    if (lift.y) lift.scroller.scrollTop += by;
    else lift.scroller.scrollLeft += by;
    follow();
  };
  const end = (tell) => {
    const l = lift;
    lift = null;
    clearInterval(l.timer);
    if (l.scroller) l.scroller.removeEventListener("scroll", follow);
    if (tell && l.to !== l.from) el.dispatchEvent(new CustomEvent("viso-reorder", { detail: { from: l.from, to: l.to } }));
    for (const n of l.all) { n.style.transition = ""; n.style.transform = ""; }
    l.row.style.zIndex = "";
  };
  const settle = (tell) => {
    const l = lift;
    l.pointer = null;
    l.settling = true;
    if (!tell) l.to = l.from;
    lay();
    put(l.row, tell ? landing() : 0, true);
    setTimeout(() => { if (lift === l) end(tell); }, reduced.matches ? 0 : slide);
  };
  el.addEventListener("pointerdown", (e) => {
    const handle = e.target.closest && e.target.closest("[data-reorder-handle]");
    if (e.button !== 0 || !handle || !el.contains(handle) || lift) return;
    e.preventDefault();
    e.stopPropagation();
    e.$drag = handle;
    const press = { id: e.pointerId, x: e.clientX, y: e.clientY, handle };
    const move = (m) => {
      if (m.pointerId !== press.id) return;
      if (!lift) {
        if (Math.hypot(m.clientX - press.x, m.clientY - press.y) < 4) return;
        begin(handle, press.id, 0);
        if (!lift) return;
        lift.grip = (lift.y ? press.y : press.x) - origin();
        try { handle.setPointerCapture(press.id); } catch {}
      }
      lift.at = at(m);
      follow();
    };
    const up = (u) => {
      if (u.pointerId !== press.id) return;
      removeEventListener("pointermove", move, true);
      removeEventListener("pointerup", up, true);
      removeEventListener("pointercancel", up, true);
      if (lift && lift.pointer === press.id) settle(u.type === "pointerup");
    };
    addEventListener("pointermove", move, true);
    addEventListener("pointerup", up, true);
    addEventListener("pointercancel", up, true);
  });
  el.addEventListener("keydown", (e) => {
    const handle = e.target.closest && e.target.closest("[data-reorder-handle]");
    if (!handle || !el.contains(handle)) return;
    const bare = !e.shiftKey && !e.ctrlKey && !e.altKey && !e.metaKey;
    const toggle = bare && !e.repeat && (e.key === " " || e.key === "Enter");
    if (lift && lift.settling) return;
    if (lift && lift.pointer !== null) {
      if (e.key === "Escape") { e.preventDefault(); settle(false); }
      return;
    }
    if (!lift) {
      if (!toggle) return;
      e.preventDefault();
      begin(handle, null, 0);
      if (lift) lift.pointer = null;
      return;
    }
    if (e.key === "Escape") { e.preventDefault(); settle(false); return; }
    if (toggle) { e.preventDefault(); settle(true); return; }
    if (!bare) return;
    const dir = lift.y ? { ArrowUp: -1, ArrowDown: 1 }[e.key] : { ArrowLeft: -1, ArrowRight: 1 }[e.key];
    if (dir === undefined) return;
    e.preventDefault();
    lift.to = Math.min(Math.max(lift.to + dir * lift.flow, 0), lift.all.length - 1);
    lay();
    put(lift.row, landing(), true);
    lift.row.scrollIntoView && lift.all[lift.to].scrollIntoView({ block: "nearest", inline: "nearest" });
  });
  el.addEventListener("focusout", (e) => {
    if (lift && lift.pointer === null && !lift.settling && e.target === lift.handle) settle(false);
  });
  addEventListener("pointerdown", (e) => {
    if (lift && lift.pointer === null && !lift.settling) settle(false);
  }, true);
};

// Drag and drop, by the browser's own: a `data-drag` element is a source
// carrying its text as its `data-drag-kind` (`text` without one), its
// `data-drag-preview` child the image the drag shows; a `data-drop-accepts`
// element is a target taking the kinds it lists, one a line, the innermost
// under the pointer that takes one of the drag's being the one it is over,
// `data-viso-drop-over` meanwhile. A target hears a `viso-drop` event
// `{ phase, e, taken }` (`phase` 0 as the drag comes over it, 1 as it leaves,
// 2 as it is let go over it; `taken` the index among its kinds of the one it
// takes it as) and the source a `viso-dragend` `{ operation }`, the index of
// what the drop did, `null` for one put back. Files from outside the page
// come as kind `files`.
const DROPS = ["move", "copy", "link"];
const kindType = (kind) => ({ text: "text/plain", uri: "text/uri-list", files: "Files" })[kind] ?? "application/x-viso." + kind.toLowerCase();
const dropKinds = (el) => (el.dataset.dropAccepts ?? "").split("\n").filter(Boolean);
const takenBy = (el, dt) => {
  const types = [...dt.types];
  return dropKinds(el).findIndex((k) => types.includes(kindType(k)));
};
let dragDropping = false;
const dragDrop = () => {
  if (dragDropping) return;
  dragDropping = true;
  // The operation of a drop on this page; one elsewhere is the browser's.
  let carried = null, over = null, dropped = null;
  const tell = (el, phase, e) => el.dispatchEvent(new CustomEvent("viso-drop", { detail: { phase, e, taken: Math.max(takenBy(el, e.dataTransfer), 0) } }));
  const targetOf = (e) => {
    let el = e.target instanceof Element ? e.target : null;
    while (el && (el = el.closest("[data-drop-accepts]"))) {
      if (el !== carried && !off(el) && takenBy(el, e.dataTransfer) >= 0) return el;
      el = el.parentElement;
    }
    return null;
  };
  const come = (to, e) => {
    if (to === over) return;
    const was = over;
    over = to;
    if (was) { was.removeAttribute("data-viso-drop-over"); tell(was, 1, e); }
    if (to) { to.setAttribute("data-viso-drop-over", ""); tell(to, 0, e); }
  };
  document.addEventListener("dragstart", (e) => {
    const el = e.target instanceof Element ? e.target.closest("[data-drag]") : null;
    if (!el || off(el)) return;
    const kind = el.dataset.dragKind || "text", t = el.dataset.drag, dt = e.dataTransfer;
    if (kind === "uri") dt.setData("text/uri-list", t);
    dt.setData(kind === "uri" || kind === "files" ? "text/plain" : kindType(kind), t);
    dt.effectAllowed = "all";
    const preview = [...el.children].find((c) => c.hasAttribute("data-drag-preview"));
    if (preview) {
      const r = el.getBoundingClientRect();
      dt.setDragImage(preview, e.clientX - r.left, e.clientY - r.top);
    }
    el.setAttribute("data-viso-dragging", "");
    carried = el;
    dropped = null;
  });
  document.addEventListener("dragenter", (e) => { if (targetOf(e)) e.preventDefault(); });
  document.addEventListener("dragover", (e) => {
    const to = targetOf(e);
    come(to, e);
    if (!to) return;
    e.preventDefault();
    e.dataTransfer.dropEffect = DROPS[Number(to.dataset.dropOperation || 0)] ?? "move";
  });
  // Leaving the page leaves the target.
  document.addEventListener("dragleave", (e) => { if (!e.relatedTarget) come(null, e); });
  document.addEventListener("drop", (e) => {
    const to = targetOf(e);
    if (!to) return;
    e.preventDefault();
    over = null;
    to.removeAttribute("data-viso-drop-over");
    dropped = Number(to.dataset.dropOperation || 0);
    tell(to, 2, e);
  });
  document.addEventListener("dragend", (e) => {
    come(null, e);
    const el = carried;
    carried = null;
    if (!el) return;
    el.removeAttribute("data-viso-dragging");
    const op = dropped ?? DROPS.indexOf(e.dataTransfer.dropEffect);
    el.dispatchEvent(new CustomEvent("viso-dragend", { detail: { operation: op < 0 ? null : op } }));
  });
};

// The `DropEvent` of a `viso-drop` on `el`: the text of the kind it takes
// the data as, readable only once let go, and the files of `files`.
const dropEvent = (el, d) => {
  const dt = d.e.dataTransfer, kind = dropKinds(el)[d.taken] ?? "text";
  const dropped = d.phase === 2;
  let t = dropped ? dt.getData(kind === "files" ? "text/plain" : kindType(kind)) : "";
  if (kind === "uri" && dropped) t = t.split("\n").find((l) => l && !l.startsWith("#")) ?? "";
  const files = kind !== "files" || !dropped ? [] : dt.files.length ? [...dt.files].map((f) => f.name) : t.split("\n").filter(Boolean);
  return rec([point(d.e, el), BigInt(d.taken), kind === "files" ? "" : t, files, BigInt(Number(el.dataset.dropOperation || 0))]);
};

// Calls `fire` with the payload of a primary press at or under `el` that no
// nearer element took, once it held still for the long-press delay.
const holdable = (el, fire) => {
  let hold = null;
  const drop = () => {
    if (hold) clearTimeout(hold.t);
    hold = null;
  };
  el.addEventListener("pointerdown", (e) => {
    if (e.button !== 0 || e.$hold || off(e.target)) return;
    e.$hold = el;
    drop();
    hold = {
      id: e.pointerId, x: e.clientX, y: e.clientY,
      t: setTimeout(() => {
        hold = null;
        claimed = true;
        fire(rec([point(e, el), kind(e)]));
      }, 500),
    };
  });
  el.addEventListener("pointermove", (e) => {
    if (hold && e.pointerId === hold.id && Math.hypot(e.clientX - hold.x, e.clientY - hold.y) >= slop(e)) drop();
  });
  el.addEventListener("pointerup", drop);
  el.addEventListener("pointercancel", drop);
};

// A stepper's bounds, number, step and whether it comes round past a bound.
const stepping = (el) => {
  const n = (a, d) => { const s = el.getAttribute(a); return s === null ? d : Number(s); };
  const lo = n("aria-valuemin", -Infinity), hi = n("aria-valuemax", Infinity);
  const step = Number(el.dataset.step || 1) || 1;
  return [lo, hi, n("aria-valuenow", 0), step, el.dataset.wrap === "true" && isFinite(lo) && isFinite(hi)];
};

// Steps stepper `el` by its halves and its keys, calling `report` with each
// number it steps to: a held half steps on after a pause, faster the longer
// it is held; the arrows step one, Page Up and Page Down ten, Home and End go
// to the bounds.
const stepper = (el, report, capture) => {
  const go = (input) => {
    const [lo, hi, now, step, wraps] = stepping(el);
    let next;
    if (input === "min") next = lo;
    else if (input === "max") next = hi;
    else {
      const [sign, times] = input;
      if (wraps && sign > 0 && now >= hi) next = lo;
      else if (wraps && sign < 0 && now <= lo) next = hi;
      else {
        const base = isFinite(lo) ? lo : 0;
        next = base + Math.round((now + sign * step * times - base) / step) * step;
      }
    }
    next = Math.min(Math.max(next, Math.min(lo, hi)), Math.max(lo, hi));
    if (!Number.isFinite(next) || next === now) return false;
    report(next);
    return true;
  };
  let hold = null;
  const stop = () => { clearTimeout(hold); hold = null; };
  const on = (sign, delay, steps) => {
    hold = setTimeout(() => { if (go([sign, 1])) on(sign, steps < 8 ? 120 : 50, steps + 1); else stop(); }, delay);
  };
  el.addEventListener("pointerdown", (e) => {
    const half = e.target.closest && e.target.closest(".vx-step");
    if (!half || e.button !== 0 || off(el)) return;
    e.preventDefault();
    el.focus();
    stop();
    const sign = Number(half.dataset.by);
    if (go([sign, 1])) on(sign, 500, 0);
  }, capture);
  for (const t of ["pointerup", "pointerleave", "pointercancel"]) el.addEventListener(t, stop, capture);
  el.addEventListener("keydown", (e) => {
    const back = getComputedStyle(el).direction === "rtl" ? 1 : -1;
    const keys = { ArrowUp: [1, 1], ArrowDown: [-1, 1], ArrowRight: [-back, 1], ArrowLeft: [back, 1], PageUp: [1, 10], PageDown: [-1, 10], Home: "min", End: "max" };
    const input = keys[e.key];
    if (!input || off(el)) return;
    e.preventDefault();
    go(input);
  }, capture);
};

// Whether a click on a removable chip `el` lands on its cross, which takes
// its end edge; a click a key made lands on none.
const crossed = (el, e) => {
  if (el.dataset.removable !== "true" || e.detail === 0) return false;
  const b = el.getBoundingClientRect(), trail = b.height * 1.0625;
  return getComputedStyle(el).direction === "rtl" ? e.clientX <= b.left + trail : e.clientX >= b.right - trail;
};

// The key shortcuts on the page. A key press nothing focused took is
// offered to those whose parent holds the focus, nearest first, then to the
// window's; the first whose chord it is takes it. While the focus takes
// text, a key held with no Control, Alt or Command is the text's.
const shortcuts = [];
const apple = /Mac|iPhone|iPad/.test(navigator.platform);
const chorded = (el, e) => {
  const chord = el.dataset.chord;
  if (!chord) return false;
  const parts = chord.split("+");
  const name = parts.pop() || "+";
  const held = new Set(parts);
  const primary = held.has("primary");
  if (e.shiftKey !== held.has("shift") || e.altKey !== held.has("alt")) return false;
  if (e.ctrlKey !== (held.has("control") || (primary && !apple)) || e.metaKey !== (primary && apple)) return false;
  if (/^(Key[A-Z]|Digit[0-9])$/.test(name)) return e.code === name;
  return e.key === name;
};
const shortcut = (el, fire) => {
  el.$shortcut = fire;
  shortcuts.push(el);
  if (shortcuts.length > 1) return;
  addEventListener("keydown", (e) => {
    if (e.defaultPrevented || e.isComposing) return;
    const focus = document.activeElement === document.body ? null : document.activeElement;
    const texty = focus && (focus.isContentEditable || focus.matches("input, textarea, select"));
    if (texty && !e.ctrlKey && !e.altKey && !e.metaKey) return;
    const live = shortcuts.filter((s) => s.isConnected && s.parentElement.checkVisibility?.() !== false);
    const order = [];
    for (let n = focus ?? document.body.firstElementChild; n; n = n.parentElement) {
      for (const s of live) if (s.dataset.scope !== "window" && s.parentElement === n) order.push(s);
    }
    for (const s of live) if (s.dataset.scope === "window") order.push(s);
    const hit = order.find((s) => chorded(s, e));
    if (!hit) return;
    e.preventDefault();
    if (!e.repeat) hit.$shortcut(null);
  });
};

const DOM = ["click", "click", "pointerdown", "pointermove", "pointerup", "pointerenter", "pointerleave", "keydown", "keyup"];

// Calls `fire` with the payload of each `route` event of `el`, a control
// of kind `control`. An event aimed into a disabled subtree reaches no
// listener, but a pointer still leaves what it left.
const listen = (el, route, capture, control, fire) => {
  const live = (f) => (e) => { if (route === 6 || !off(e.target)) f(e); };
  if (route === 1) {
    // Where a double tap is heard too, a tap waits out the double-click time
    // and runs only when no second press came.
    el.addEventListener("click", live((e) => {
      if (!el.$double) return fire(pointer(1, e, el));
      clearTimeout(el.$tap);
      if (e.detail > 1) return;
      const tap = pointer(1, e, el);
      el.$tap = setTimeout(() => fire(tap), 500);
    }), capture);
  } else if (route <= 6) {
    el.addEventListener(DOM[route], live((e) => {
      if (route === 0 && crossed(el, e)) return;
      fire(pointer(route, e, el));
    }), capture);
  } else if (route <= 8) {
    el.addEventListener(DOM[route], live((e) => fire(rec([key(e), bool(e.repeat), mods(e)]))), capture);
  } else if (route === 9) {
    if (control === CONTROL.Check || control === CONTROL.Switch) el.addEventListener("change", () => fire(rec([bool(el.checked)])), capture);
    else if (control === CONTROL.Stepper) stepper(el, (n) => fire(rec([n])), capture);
    else if (control === CONTROL.Chip) el.addEventListener("click", live((e) => {
      if (!crossed(el, e)) fire(rec([bool(el.getAttribute("aria-pressed") !== "true")]));
    }), capture);
    else if (control === CONTROL.Disclosure) el.addEventListener("toggle", () => fire(rec([bool(el.open)])), capture);
    else if (control === CONTROL.Splitter) {
      el.addEventListener("viso-split", (e) => fire(rec([e.detail])), capture);
    }
    else if (control === CONTROL.AdaptiveSplit) el.addEventListener("viso-detail", (e) => fire(rec([bool(e.detail)])), capture);
    else if (control === CONTROL.Dock) el.addEventListener("viso-dock", (e) => fire(rec([e.detail])), capture);
    // A Rust widget's change carries its whole new value: a document's
    // source.
    else if (control === CONTROL.Rust) {
      el.addEventListener("viso-source", (e) => fire(e.detail), capture);
      el.addEventListener("viso-tree-open", (e) => fire(e.detail), capture);
      el.addEventListener("viso-grid-sort", (e) => fire(e.detail), capture);
      el.addEventListener("viso-palette-open", (e) => fire(e.detail), capture);
      el.addEventListener("viso-hotkey", (e) => fire(e.detail), capture);
      el.addEventListener("viso-transfer", (e) => fire(e.detail), capture);
      el.addEventListener("viso-properties", (e) => fire(e.detail), capture);
      el.addEventListener("viso-seek", (e) => fire(e.detail), capture);
    }
    else if (control === CONTROL.Tour) {
      touring(el);
      el.addEventListener("viso-tour", (e) => fire(rec([e.detail === null ? null : BigInt(e.detail)])), capture);
    }
    else if (control === CONTROL.Accordion) {
      sectioning(el);
      el.addEventListener("viso-open", (e) => fire(rec([e.detail === null ? null : BigInt(e.detail)])), capture);
    }
    else if (control === CONTROL.Dialog || control === CONTROL.Sheet) {
      // Escape and a press on the scrim, the dialog's own box, and a
      // sheet's drag off ask it to close; the view decides.
      el.addEventListener("cancel", (e) => { e.preventDefault(); fire(rec([bool(false)])); }, capture);
      el.addEventListener("pointerdown", (e) => { if (e.target === el && el.open) fire(rec([bool(false)])); }, capture);
      if (control === CONTROL.Sheet) el.addEventListener("viso-dismiss", () => fire(rec([bool(false)])), capture);
    }
    else if (control === CONTROL.MenuItem) el.addEventListener("viso-checked", (e) => fire(rec([bool(e.detail)])), capture);
    else if (control === CONTROL.MultiSelect) {
      picking(el);
      el.addEventListener("viso-chosen", (e) => fire(rec([e.detail])), capture);
    }
    else if (control === CONTROL.TagField) {
      tagging(el);
      el.addEventListener("viso-tags", (e) => fire(rec([e.detail])), capture);
    }
    else if (control === CONTROL.Calendar) {
      calendaring(el);
      el.addEventListener("viso-date", (e) => fire(rec([dateRec(e.detail)])), capture);
    }
    else if (control === CONTROL.RangeCalendar) {
      calendaring(el);
      el.addEventListener("viso-range", (e) => fire(rec([rec(e.detail.map(dateRec))])), capture);
    }
    // A range two of the page's date fields hold once both do, in order and
    // holding as many days as it may.
    else if (control === CONTROL.DateRangePicker) el.addEventListener("change", () => {
      const [start, end] = el.querySelectorAll(":scope > .vx-dated-input");
      const [a, b] = [dayOf(start.value), dayOf(end.value)];
      end.min = start.value || el.querySelector(":scope > .vx-dated-input").getAttribute("min") || "";
      if (!a || !b || isNaN(a) || isNaN(b) || b < a) return;
      const n = (b - a) / DAY_MS + 1;
      if (n < Number(el.dataset.minDays || 1) || n > Number(el.dataset.maxDays || Infinity)) return;
      fire(rec([rec([dateRec(a), dateRec(b)])]));
    }, capture);
    // A date or a time the page's own field took; one it cleared is none
    // the view holds.
    else if (control === CONTROL.DatePicker) el.addEventListener("change", (e) => {
      const d = dayOf(e.target.value);
      if (d && !isNaN(d)) fire(rec([dateRec(d)]));
    }, capture);
    else if (control === CONTROL.TimePicker) el.addEventListener("change", (e) => {
      const [h, m, s] = e.target.value.split(":").map(Number);
      if (!isNaN(h) && !isNaN(m)) fire(rec([rec([BigInt(h), BigInt(m), BigInt(s || 0)])]));
    }, capture);
    else if (control === CONTROL.Popup) {
      popping(el);
      el.addEventListener("viso-dismiss", () => fire(rec([bool(false)])), capture);
    }
    else if (control === CONTROL.Rating) {
      rating(el);
      el.addEventListener("viso-rating", (e) => fire(rec([BigInt(e.detail)])), capture);
    }
    else if (control === CONTROL.RangeSlider) {
      ranging(el);
      el.addEventListener("viso-values", (e) => fire(rec([rec(e.detail)])), capture);
    }
    else if (control === CONTROL.Slider || control === CONTROL.Knob) el.addEventListener("input", () => { knob(el); fire(rec([Number(el.value)])); }, capture);
    else if (control === CONTROL.ColorPicker) el.addEventListener("input", (e) => { if (e.target !== el) fire(rec([picked(el)])); }, capture);
    else if (control === CONTROL.ComboBox) {
      // Free text is taken on Enter or as the focus leaves; otherwise only
      // an option is, and any other text goes back to the one held.
      const [input] = listed(el);
      const take = () => { el.$held = input.value; fire(rec([input.value])); };
      input.addEventListener("input", () => {
        if (el.dataset.free !== "true" && offered(el, input.value)) take();
      }, capture);
      input.addEventListener("change", () => {
        if (el.dataset.free === "true") { if (input.value !== (el.$held ?? input.defaultValue)) take(); }
        else if (!offered(el, input.value)) input.value = el.$held ?? input.defaultValue;
      }, capture);
    }
    else if (control === CONTROL.SearchField) {
      searching(el);
      el.addEventListener("viso-query", (e) => fire(rec([e.detail])), capture);
    }
    else if (control === CONTROL.CodeField) {
      coding(el);
      el.addEventListener("viso-code", (e) => fire(rec([e.detail])), capture);
    }
    else if (control === CONTROL.Number) {
      // Each number the text reads as within the bounds; Enter and the
      // focus leaving settle the text, the arrows step it.
      const held = (n) => { const [lo, hi] = bounds(el); return n >= lo && n <= hi; };
      const show = (n) => { const [v, s] = settled(el, n); el.value = s; el.$settled = v; fire(rec([v])); };
      el.addEventListener("input", () => { const n = reading(el.value); if (held(n)) fire(rec([n])); }, capture);
      el.addEventListener("change", () => {
        const n = reading(el.value);
        show(Number.isFinite(n) ? n : el.$settled ?? 0);
      }, capture);
      el.addEventListener("keydown", (e) => {
        const dir = { ArrowUp: 1, ArrowDown: -1, PageUp: 10, PageDown: -10 }[e.key];
        if (dir === undefined || e.ctrlKey || e.metaKey) return;
        e.preventDefault();
        const scale = e.shiftKey ? 10 : e.altKey ? 0.1 : 1;
        const n = reading(el.value);
        show((Number.isFinite(n) ? n : el.$settled ?? 0) + dir * scale * Number(el.dataset.step || 1));
      }, capture);
    }
    else el.addEventListener("input", () => fire(rec([el.value])), capture);
  } else if (route === 10 && control === CONTROL.Rust) {
    el.addEventListener("viso-tree-activate", (e) => fire(e.detail), capture);
    el.addEventListener("viso-grid-activate", (e) => fire(e.detail), capture);
    el.addEventListener("viso-palette-run", (e) => fire(e.detail), capture);
    el.addEventListener("viso-property-edit", (e) => fire(e.detail), capture);
  } else if (route === 10 && control === CONTROL.SearchField) {
    searching(el);
    el.addEventListener("viso-submit", () => fire(null), capture);
  } else if (route === 10 && control === CONTROL.CodeField) {
    coding(el);
    el.addEventListener("viso-complete", () => fire(null), capture);
  } else if (route === 10) {
    el.addEventListener("keydown", live((e) => {
      if (e.key === "Enter" && !e.repeat && !e.isComposing) fire(null);
    }), capture);
  } else if (route === 11 && control === CONTROL.SelectField) {
    // A choice of the select's, past its placeholder's option.
    el.addEventListener("change", () => {
      const at = el.selectedIndex - 1;
      if (at >= 0) fire(rec([BigInt(at)]));
    }, capture);
  } else if (route === 11 && (control === CONTROL.Breadcrumb || control === CONTROL.SpeedDial || control === CONTROL.Toolbar)) {
    crumbing(el);
    el.addEventListener("viso-step", (e) => fire(rec([BigInt(e.detail)])), capture);
  } else if (route === 11 && control === CONTROL.RadialMenu) {
    el.addEventListener("viso-radial", (e) => fire(rec([BigInt(e.detail)])), capture);
  } else if (route === 11 && control === CONTROL.Rust) {
    el.addEventListener("viso-tree-select", (e) => fire(e.detail), capture);
    el.addEventListener("viso-grid-select", (e) => fire(e.detail), capture);
    el.addEventListener("viso-tree-choose", (e) => fire(e.detail), capture);
  } else if (route === 20 && control === CONTROL.Rust) {
    el.addEventListener("viso-tree-load", (e) => fire(e.detail), capture);
  } else if (route === 11 && control === CONTROL.AdaptiveNavigation) {
    navigating(el);
    el.addEventListener("viso-nav", (e) => fire(rec([BigInt(e.detail)])), capture);
  } else if (route === 11 && control === CONTROL.WheelPicker) {
    wheeling(el);
    el.addEventListener("viso-wheel", (e) => fire(rec([BigInt(e.detail)])), capture);
  } else if (route === 12) {
    el.addEventListener("scroll", () => fire(rec([
      rec([mixed(el.scrollLeft), mixed(el.scrollTop)]),
      rec([el.clientWidth, el.clientHeight]),
      rec([el.scrollWidth, el.scrollHeight]),
    ])), { passive: true, capture });
  } else if (route === 13) {
    let seen = "";
    const report = () => {
      const all = rows(el);
      if (!all.length || !el.clientHeight) return;
      const across = el.classList.contains("vx-across");
      const box = el.getBoundingClientRect();
      const start = across ? box.left : box.top;
      const end = start + (across ? el.clientWidth : el.clientHeight);
      const lo = (r) => { const b = r.getBoundingClientRect(); return across ? b.left : b.top; };
      const hi = (r) => { const b = r.getBoundingClientRect(); return across ? b.right : b.bottom; };
      // The first row ending past the start edge, the last starting before
      // the far one: rows run in order, so a search finds each.
      const find = (test) => {
        let a = 0, b = all.length;
        while (a < b) { const m = (a + b) >> 1; if (test(all[m])) b = m; else a = m + 1; }
        return a;
      };
      const first = Math.min(find((r) => hi(r) > start), all.length - 1);
      const last = Math.max(find((r) => lo(r) >= end) - 1, first);
      const now = first + ":" + last + ":" + all.length;
      if (now === seen) return;
      seen = now;
      fire(rec([BigInt(first), BigInt(last), BigInt(all.length)]));
    };
    el.addEventListener("scroll", report, { passive: true, capture });
    new ResizeObserver(report).observe(el);
    new MutationObserver(report).observe(el, { childList: true });
  } else if (route === 14) {
    el.addEventListener("viso-animationend", (e) => fire(rec([e.detail.target, bool(e.detail.finished)])), capture);
  } else if (route === 18) {
    holdable(el, fire);
  } else if (route === 19) {
    el.addEventListener("click", live((e) => {
      const a = e.target.closest && e.target.closest("a[href]");
      if (!a || !el.contains(a)) return;
      e.preventDefault();
      fire(rec([a.getAttribute("href")]));
    }), capture);
  } else if (route === 22 && control === CONTROL.Pagination) {
    paging(el);
    el.addEventListener("viso-page", (e) => fire(rec([BigInt(e.detail)])), capture);
  } else if (route === 22) {
    // A back gesture past the first page asks for the one before: Escape or
    // Backspace on the stack itself, the browser's back key, or the mouse's
    // back button anywhere in it, which the deepest stack takes.
    const back = (e) => {
      const at = el.$page ?? 0;
      if (at <= 0) return;
      e.preventDefault();
      e.stopPropagation();
      fire(rec([BigInt(at - 1)]));
    };
    el.addEventListener("keydown", live((e) => {
      if (e.repeat || e.isComposing) return;
      if (e.key === "BrowserBack" || ((e.key === "Escape" || e.key === "Backspace") && e.target === el)) back(e);
    }), capture);
    el.addEventListener("mouseup", live((e) => { if (e.button === 3) back(e); }), capture);
  } else if (route === 23) {
    el.$double = true;
    el.addEventListener("dblclick", live((e) => fire(rec([point(e, el), kind(e)]))), capture);
  } else if (route === 28) {
    el.addEventListener("viso-fullswipe", (e) => fire(rec([BigInt(e.detail.edge)])), capture);
  } else if (route === 30) {
    el.addEventListener("viso-detent", (e) => fire(rec([BigInt(e.detail.detent)])), capture);
  } else if (route === 29) {
    reorderList(el);
    el.addEventListener("viso-reorder", (e) => fire(rec([BigInt(e.detail.from), BigInt(e.detail.to)])), capture);
  } else if (route >= 31 && route <= 33) {
    dragDrop();
    const phase = [2, 0, 1][route - 31];
    el.addEventListener("viso-drop", (e) => {
      if (e.target === el && e.detail.phase === phase) fire(dropEvent(el, e.detail));
    }, capture);
  } else if (route === 45) {
    // A page's link is its URL, when it has a fragment: at start, and at
    // each change of the fragment.
    if (location.hash) queueMicrotask(() => fire(rec([location.href])));
    window.addEventListener("hashchange", () => fire(rec([location.href])));
  } else if (route === 46 || route === 47) {
    // A page is opened with no file, and offers no shortcut.
  } else if (route === 43 && (control === CONTROL.Banner || control === CONTROL.EmptyState)) {
    el.addEventListener("click", live((e) => { if (e.target.closest?.(".vx-notice-action")) fire(null); }), capture);
  } else if (route === 35 && control === CONTROL.Banner) {
    el.addEventListener("click", live((e) => { if (e.target.closest?.(".vx-notice-close")) fire(null); }), capture);
  } else if (route === 43 && control === CONTROL.SplitButton) {
    el.addEventListener("click", live((e) => { if (e.target.closest?.(".vx-split-main")?.parentElement === el) fire(null); }), capture);
  } else if (route === 43 && control === CONTROL.MenuItem) {
    el.addEventListener("viso-triggered", () => fire(null), capture);
  } else if (route === 43) {
    shortcut(el, fire);
  } else if (route === 35) {
    // A click on a chip's cross, or Delete or Backspace on it, asks it to go.
    el.addEventListener("click", live((e) => { if (crossed(el, e)) fire(null); }), capture);
    el.addEventListener("keydown", live((e) => {
      if (e.repeat || e.isComposing || el.dataset.removable !== "true") return;
      if (e.key === "Delete" || e.key === "Backspace") { e.preventDefault(); fire(null); }
    }), capture);
  } else if (route === 34) {
    dragDrop();
    el.addEventListener("viso-dragend", (e) => {
      const op = e.detail.operation;
      if (e.target === el) fire(rec([op === null ? null : BigInt(op)]));
    }, capture);
  } else if (route === 36) {
    // An image's or a video's first picture, at its natural size.
    const loaded = () => fire(rec([el.naturalWidth ?? el.videoWidth, el.naturalHeight ?? el.videoHeight]));
    el.addEventListener(el.tagName === "VIDEO" ? "loadeddata" : "load", loaded, capture);
    if (el.tagName === "IMG" && el.complete && el.naturalWidth) queueMicrotask(loaded);
  } else if (route === 37) {
    el.addEventListener("error", () => fire(null), capture);
  } else if (route === 38) {
    // Where a video is, how long it plays, whether it plays and whether it
    // waits for data, each time one changes; its time a few times a second.
    let waiting = false;
    const report = () => fire(rec([
      el.currentTime,
      Number.isFinite(el.duration) ? el.duration : null,
      bool(!el.paused && !el.ended),
      bool(waiting),
    ]));
    for (const name of ["timeupdate", "durationchange", "play", "pause", "seeked", "ended"]) {
      el.addEventListener(name, report, capture);
    }
    el.addEventListener("waiting", () => { waiting = true; report(); }, capture);
    el.addEventListener("playing", () => { waiting = false; report(); }, capture);
  } else if (route === 39) {
    el.addEventListener("ended", () => fire(null), capture);
  } else if (route === 40) {
    el.addEventListener("play", () => fire(bool(true)), capture);
    el.addEventListener("pause", () => fire(bool(false)), capture);
  } else if (route === 41) {
    el.addEventListener("fullscreenchange", () => fire(bool(document.fullscreenElement === el)));
  } else if (route >= 25 && route <= 27) {
    pinchable(el);
    el.addEventListener("viso-pinch", live((e) => {
      const d = e.detail;
      if (d.phase !== route - 25) return;
      const r = el.getBoundingClientRect();
      fire(rec([rec([d.x - r.left, d.y - r.top]), d.scale, d.turn, d.ds, d.dt, rec([mixed(d.px), mixed(d.py)])]));
    }), capture);
  } else if (route === 24) {
    // A drag that lifts moving at 400px/s or more along the axis it moves
    // fastest along, the way it travelled, is a swipe that way.
    draggable(el);
    el.addEventListener("viso-drag", live((e) => {
      const d = e.detail;
      if (d.phase !== 2) return;
      const across = Math.abs(d.vx) >= Math.abs(d.vy);
      const v = across ? d.vx : d.vy;
      if (Math.abs(v) < 400 || v * (across ? d.tx : d.ty) <= 0) return;
      const way = BigInt((across ? 0 : 2) + (v > 0 ? 1 : 0));
      fire(rec([way, point(d.e, el), rec([mixed(d.vx), mixed(d.vy)])]));
    }), capture);
  } else if (route >= 15) {
    draggable(el);
    el.addEventListener("viso-drag", live((e) => {
      const d = e.detail;
      if (d.phase === route - 15) fire(rec([point(d.e, el), rec([mixed(d.dx), mixed(d.dy)]), rec([mixed(d.tx), mixed(d.ty)]), rec([mixed(d.vx), mixed(d.vy)])]));
    }), capture);
  } else {
    const current = () => items(el).findIndex((c) => c.getAttribute(el.$radio ? "aria-checked" : "aria-selected") === "true");
    const choose = (i) => {
      if (i < 0 || i === current()) return;
      fire(rec([BigInt(i)]));
      const next = items(el)[current()];
      if (next) next.focus();
    };
    el.addEventListener("click", live((e) => {
      let c = e.target;
      while (c && c.parentElement !== el) c = c.parentElement;
      if (c) choose(items(el).indexOf(c));
    }), capture);
    el.addEventListener("keydown", live((e) => {
      const n = items(el).length;
      const i = current();
      const to = { ArrowLeft: i - 1, ArrowUp: i - 1, ArrowRight: i + 1, ArrowDown: i + 1, Home: 0, End: n - 1 }[e.key];
      if (to === undefined || n === 0) return;
      e.preventDefault();
      choose(Math.min(Math.max(to, 0), n - 1));
    }), capture);
  }
};

const sync = (el, control, value) => {
  const v = value ? value() : null;
  if (control === CONTROL.Check || control === CONTROL.Switch) el.checked = truth(v);
  else if (control === CONTROL.Disclosure) el.open = truth(v);
  else if (control === CONTROL.Accordion) P.sections(el, v);
  else if (control === CONTROL.Tour) P.tour(el, v);
  else if (control === CONTROL.Splitter) {
    const bar = el.querySelector(":scope > .vx-split-bar");
    if (bar && value) P.split(bar, v, "at");
  }
  else if (control === CONTROL.Dialog || control === CONTROL.Toast || control === CONTROL.Sheet) P.layer(el, v);
  else if (control === CONTROL.Slider) el.value = v === null ? el.min : String(v);
  else if (control === CONTROL.Number) P.number(el, v);
  else if (control === CONTROL.Select || control === CONTROL.Segmented) select(el, v === null ? 0n : v, el.$radio);
  else if (control === CONTROL.Pages) page(el, v);
  // A select left unbound keeps what was chosen.
  else if (control === CONTROL.SelectField) { if (value) P.choice(el, v, "selected"); }
  else if (control === CONTROL.MultiSelect) { if (value) P.chosen(el, v, "chosen"); }
  else if (control === CONTROL.TagField) { if (value) P.tags(el, v, "tags"); }
  else if (control === CONTROL.Calendar || control === CONTROL.DatePicker || control === CONTROL.TimePicker
    || control === CONTROL.RangeCalendar || control === CONTROL.DateRangePicker) {
    if (value) P.dated(el, v, "value");
  }
  else if (control === CONTROL.WheelPicker) { if (value) P.wheel(el, v, "selected"); }
  else if (control === CONTROL.RangeSlider) { if (value) P.ranged(el, v, "value"); }
  else if (control === CONTROL.Rating) { if (value) P.rated(el, v, "value"); }
  else if (control === CONTROL.Pagination) { if (value) P.paged(el, v, "current"); }
  else if (v !== null) P.input(el, v);
};

