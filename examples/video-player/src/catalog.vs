// What the page shows: the episodes of the collection, the bullet comments
// that fly over each, the comments under it, and how times and counts read.
// The videos are Blender's open movies and public test streams; the people,
// counts and comments are made up.

// One episode of the collection.
export record Episode {
    id: I64
    title: String
    // A path, an `http(s)` URL (an `.m3u8` plays as a stream), or
    // `builtin:clip` for the clip the app carries.
    url: String
    // Its length, as the list shows it before it opens.
    seconds: I64
    // Where it streams from.
    note: String
    // The color its cover is drawn in.
    tint: Color
}

// A bullet comment: what it says, when in the video it flies, its color,
// and whether the user sent it (drawn boxed, as their own).
export record Bullet {
    at: F64
    text: String
    color: Color = #ffffff
    mine: Bool = false
}

// A comment under the video.
export record Remark {
    id: I64
    author: String
    text: String
    likes: I64
    ago: String
    liked: Bool = false
}

// The episode id of a video the user opened themselves.
export const LOCAL: I64 = 0

export fn episodes() -> List<Episode> {
    [
        Episode { id: 1, title: "Big Buck Bunny", url: "https://test-streams.mux.dev/x36xhzz/x36xhzz.m3u8", seconds: 635, note: "HLS · adaptive bitrate", tint: #5f9a3f },
        Episode { id: 2, title: "Tears of Steel", url: "https://demo.unified-streaming.com/k8s/features/stable/video/tears-of-steel/tears-of-steel.ism/.m3u8", seconds: 734, note: "HLS · four renditions", tint: #3a6ea5 },
        Episode { id: 3, title: "Elephants Dream", url: "https://archive.org/download/ElephantsDream/ed_hd.mp4", seconds: 654, note: "MP4 · progressive download", tint: #8a5a3c },
        Episode { id: 4, title: "Sintel — trailer", url: "https://media.w3.org/2010/05/sintel/trailer.mp4", seconds: 52, note: "MP4", tint: #b8452f },
        Episode { id: 5, title: "Big Buck Bunny — trailer", url: "https://media.w3.org/2010/05/bunny/trailer.mp4", seconds: 33, note: "MP4", tint: #c9a227 },
        Episode { id: 6, title: "Test card (offline)", url: "builtin:clip", seconds: 6, note: "Carried in the app", tint: #6b6f76 },
    ]
}

// The episode `id` of `list`, or the one the user opened, `url`.
export fn episode_of(list: List<Episode>, id: I64, url: String, title: String) -> Episode {
    for e in list {
        if e.id == id && id != LOCAL { return e }
    }
    Episode { id: LOCAL, title: title, url: url, seconds: 0, note: "Opened on this device", tint: #6b6f76 }
}

// Where episode `id` is in `list`, `-1` when it is not there.
export fn index_of(list: List<Episode>, id: I64) -> I64 {
    let mut i = 0
    for e in list {
        if e.id == id { return i }
        i += 1
    }
    -1
}

// `seconds` as a clock reads: `9:56`, `1:02:07`.
export fn clock(seconds: I64) -> String {
    let s = if seconds < 0 { 0 } else { seconds }
    let h = s / 3600
    let m = (s % 3600) / 60
    let r = s % 60
    let rs = if r < 10 { "0{r}" } else { "{r}" }
    if h > 0 {
        let ms = if m < 10 { "0{m}" } else { "{m}" }
        "{h}:{ms}:{rs}"
    } else {
        "{m}:{rs}"
    }
}

// A count as the page shows it: `987`, `12.4K`, `3.1M`.
export fn count(n: I64) -> String {
    if n >= 1000000 {
        let tenths = n / 100000
        "{tenths / 10}.{tenths % 10}M"
    } else if n >= 10000 {
        let tenths = n / 100
        "{tenths / 10}.{tenths % 10}K"
    } else {
        "{n}"
    }
}

// What viewers write over a video, a line each.
fn sayings() -> List<String> {
    [
        "Here we go!", "First!", "233333", "So smooth", "Made with Blender", "Who's watching in 2026?",
        "Bunny is my spirit animal", "lol", "the birds tho", "wait for it...", "awww", "THE BUTTERFLY",
        "classic", "back after ten years", "front row seat", "hello from Shanghai", "hello from Berlin",
        "hello from São Paulo", "this part!!!", "so pretty", "hahahaha", "petition for a sequel",
        "goosebumps", "full screen it, trust me", "open source movies rock", "watch it at 1.5x",
        "volume up", "nice", "this soundtrack", "the music slaps", "frame by frame masterpiece",
        "chill vibes", "replay value: infinite", "BGM?", "4K when", "here before 1M views",
        "plot twist incoming", "no way", "WOW", "respect to the artists", "fifth time rewatching",
        "my cat is watching too", "great colors", "the ending though", "thanks for uploading",
        "bookmark: 3:20", "lighting is unreal", "how long did this take to render", "cute",
        "skip intro? never", "the timing!", "everyone say hi", "subtitles team carries", "epic",
    ]
}

// The colors bullet comments come in: mostly white, some colored.
fn hues() -> List<Color> {
    [#ffffff, #ffffff, #ffffff, #ffffff, #ffffff, #fe0302, #ffd302, #00cd00, #89d5ff, #ff7204, #ffffff, #cc0273]
}

fn text_at(list: List<String>, i: I64) -> String {
    match list.get(i % list.len()) {
        Option::Some(s) => s
        Option::None => ""
    }
}

fn color_at(list: List<Color>, i: I64) -> Color {
    match list.get(i % list.len()) {
        Option::Some(c) => c
        Option::None => #ffffff
    }
}

// The bullet comments of episode `id`, `seconds` long, in the order they
// fly: busier at the start, as a fresh upload's are.
export fn bullets(id: I64, seconds: I64) -> List<Bullet> {
    let texts = sayings()
    let colors = hues()
    let length = if seconds > 0 { seconds } else { 600 }
    let end = length as F64
    let mut out: List<Bullet> = []
    let mut t = 0.6
    let mut i = 0
    while t < end {
        out.push(Bullet { at: t, text: text_at(texts, i * 7 + id * 5), color: color_at(colors, i * 5 + id) })
        let gap = 0.35 + ((i * 37 + id * 11) % 23) as F64 * 0.11
        t += if t < 40.0 { gap * 0.55 } else { gap }
        i += 1
    }
    out
}

// The comments under the video.
export fn remarks() -> List<Remark> {
    [
        Remark { id: 1, author: "Mira Okafor", text: "The way the light moves through the forest at the start still gets me. Rendered in 2008 and it holds up.", likes: 4821, ago: "2 days ago" },
        Remark { id: 2, author: "Lin Xiaoyu", text: "First time watching this one with the bullet comments on. The crowd makes it twice as fun.", likes: 1307, ago: "3 days ago" },
        Remark { id: 3, author: "Jonas Weber", text: "Tip: press J and L to jump ten seconds, D hides the bullet comments, [ and ] change the speed.", likes: 962, ago: "5 days ago" },
        Remark { id: 4, author: "Aiko Tanaka", text: "Open movies like these are why I learned 3D. Thank you to every artist who worked on them.", likes: 655, ago: "1 week ago" },
        Remark { id: 5, author: "Diego Ruiz", text: "The HLS episodes switch quality as my connection changes, you can see it sharpen after a few seconds.", likes: 418, ago: "1 week ago" },
        Remark { id: 6, author: "Sam Patel", text: "Dropped a file from my desktop onto the player and it just played. Nice.", likes: 97, ago: "2 weeks ago" },
    ]
}
