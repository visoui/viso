//! SoundFont 2: sampled instruments read from a `.sf2` file, played by the
//! [`Ensemble`](super::instrument::Ensemble).
//!
//! The file is a RIFF `sfbk`: its 16-bit samples (`sdta`), and its presets
//! (`pdta`), each a set of zones over key and velocity ranges naming an
//! instrument, whose own zones name a sample with generators: where it
//! starts, ends and loops, its root key and tuning, its volume envelope,
//! attenuation and pan. Parsing resolves the indices and keeps the
//! generators; [`SoundFont::zones`] combines a preset's and its
//! instrument's for one note — the instrument's global zone as each of its
//! zones' defaults, the preset's added on top — into a [`Zone`] a voice
//! plays without looking anything up again.

use alloc::string::String;
use alloc::vec::Vec;

use super::instrument::Envelope;

/// Why a sound font could not be read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FontError {
    /// Not a RIFF `sfbk`, or a chunk runs past the end.
    NotSoundFont,
    /// A chunk the format needs is missing or of the wrong size.
    Missing(&'static str),
    /// An index points past its table.
    BadIndex,
}

impl core::fmt::Display for FontError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            FontError::NotSoundFont => f.write_str("not a SoundFont 2 file"),
            FontError::Missing(c) => write!(f, "the {c} chunk is missing or malformed"),
            FontError::BadIndex => f.write_str("an index points past its table"),
        }
    }
}

/// The generators this player reads.
mod op {
    pub const START: u16 = 0;
    pub const END: u16 = 1;
    pub const LOOP_START: u16 = 2;
    pub const LOOP_END: u16 = 3;
    pub const START_COARSE: u16 = 4;
    pub const END_COARSE: u16 = 12;
    pub const PAN: u16 = 17;
    pub const DELAY_VOL: u16 = 33;
    pub const ATTACK_VOL: u16 = 34;
    pub const HOLD_VOL: u16 = 35;
    pub const DECAY_VOL: u16 = 36;
    pub const SUSTAIN_VOL: u16 = 37;
    pub const RELEASE_VOL: u16 = 38;
    pub const INSTRUMENT: u16 = 41;
    pub const KEY_RANGE: u16 = 43;
    pub const VEL_RANGE: u16 = 44;
    pub const LOOP_START_COARSE: u16 = 45;
    pub const ATTENUATION: u16 = 48;
    pub const LOOP_END_COARSE: u16 = 50;
    pub const COARSE_TUNE: u16 = 51;
    pub const FINE_TUNE: u16 = 52;
    pub const SAMPLE: u16 = 53;
    pub const SAMPLE_MODES: u16 = 54;
    pub const SCALE_TUNING: u16 = 56;
    pub const ROOT_KEY: u16 = 58;
    pub const COUNT: usize = 61;
}

/// A zone's generators: each value, and which were given.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Gens {
    values: [i16; op::COUNT],
    set: u64,
}

impl Gens {
    const NONE: Gens = Gens {
        values: [0; op::COUNT],
        set: 0,
    };

    fn put(&mut self, oper: u16, amount: i16) {
        if let Some(v) = self.values.get_mut(usize::from(oper)) {
            *v = amount;
            self.set |= 1 << oper;
        }
    }

    fn has(&self, oper: u16) -> bool {
        self.set & (1 << oper) != 0
    }

    fn get(&self, oper: u16) -> Option<i16> {
        self.has(oper).then(|| self.values[usize::from(oper)])
    }

    /// `self` over `defaults`: what this zone gives, else what they do.
    fn over(&self, defaults: &Gens) -> Gens {
        let mut out = *defaults;
        for o in 0..op::COUNT as u16 {
            if let Some(v) = self.get(o) {
                out.put(o, v);
            }
        }
        out
    }

    fn range(&self, oper: u16) -> (u8, u8) {
        match self.get(oper) {
            Some(v) => {
                let [lo, hi] = v.to_le_bytes();
                (lo, hi)
            }
            None => (0, 127),
        }
    }
}

#[derive(Debug, Clone)]
struct Layer {
    keys: (u8, u8),
    vels: (u8, u8),
    gens: Gens,
    /// The instrument (in a preset) or sample (in an instrument) it names.
    target: usize,
}

#[derive(Debug, Clone)]
struct Preset {
    name: String,
    bank: u16,
    preset: u16,
    layers: Vec<Layer>,
}

#[derive(Debug, Clone, Copy)]
struct SampleHeader {
    start: u32,
    end: u32,
    loop_start: u32,
    loop_end: u32,
    rate: u32,
    pitch: u8,
    correction: i8,
}

/// A parsed sound font. See the [module docs](self).
#[derive(Debug, Clone)]
pub struct SoundFont {
    samples: Vec<f32>,
    presets: Vec<Preset>,
    instruments: Vec<Vec<Layer>>,
    headers: Vec<SampleHeader>,
}

/// One sample as a note plays it, with everything combined.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Zone {
    /// Frames into the font's samples.
    pub start: u32,
    pub end: u32,
    pub loop_start: u32,
    pub loop_end: u32,
    /// 0 plays once, 1 loops, 3 loops until released.
    pub mode: u8,
    /// The sample's own rate, hertz.
    pub sample_rate: u32,
    /// The key the sample sounds at its own rate.
    pub root_key: u8,
    /// Cents added to the pitch: tuning and the sample's correction.
    pub tune: f32,
    /// Cents a key moves the pitch (100 is the tempered scale).
    pub scale_tuning: f32,
    /// Linear gain from the attenuation.
    pub gain: f32,
    /// In `[-1, 1]`.
    pub pan: f32,
    pub envelope: Envelope,
}

impl Zone {
    /// The sample at frame `at`, between its neighbours; `None` past its
    /// end.
    pub fn read(&self, samples: &[f32], at: f64) -> Option<f32> {
        if at >= f64::from(self.end) || at < 0.0 {
            return None;
        }
        let i = at as usize;
        let u = (at - i as f64) as f32;
        let a = *samples.get(i)?;
        let mut j = i + 1;
        if self.mode & 1 == 1 && j >= self.loop_end as usize {
            j = self.loop_start as usize;
        }
        let b = samples.get(j).copied().unwrap_or(a);
        Some(a + (b - a) * u)
    }

    /// Frames of the sample a frame at `out_rate` steps for `key`.
    pub fn ratio(&self, key: u8, out_rate: f32) -> f64 {
        let cents = (f32::from(key) - f32::from(self.root_key)) * self.scale_tuning + self.tune;
        f64::from((cents / 1200.0).exp2()) * f64::from(self.sample_rate) / f64::from(out_rate)
    }

    /// Whether it loops now, `released` or not.
    pub fn looping(&self, released: bool) -> bool {
        let on = match self.mode {
            1 => true,
            3 => !released,
            _ => false,
        };
        on && self.loop_end > self.loop_start
    }
}

/// Seconds for timecents `tc`.
fn seconds(tc: Option<i16>) -> f32 {
    let tc = f32::from(tc.unwrap_or(-12000));
    if tc <= -12000.0 {
        0.0
    } else {
        (tc / 1200.0).exp2()
    }
}

/// A little-endian reader over a chunk.
struct Bytes<'a>(&'a [u8]);

impl Bytes<'_> {
    fn u16(&self, at: usize) -> u16 {
        u16::from_le_bytes([self.0[at], self.0[at + 1]])
    }
    fn u32(&self, at: usize) -> u32 {
        u32::from_le_bytes([self.0[at], self.0[at + 1], self.0[at + 2], self.0[at + 3]])
    }
}

/// A RIFF chunk: its id and body.
type Chunk<'a> = ([u8; 4], &'a [u8]);

/// The chunks inside a RIFF list's body.
fn chunks(mut body: &[u8]) -> Result<Vec<Chunk<'_>>, FontError> {
    let mut out = Vec::new();
    while body.len() >= 8 {
        let id = [body[0], body[1], body[2], body[3]];
        let len = u32::from_le_bytes([body[4], body[5], body[6], body[7]]) as usize;
        let rest = &body[8..];
        if rest.len() < len {
            return Err(FontError::NotSoundFont);
        }
        out.push((id, &rest[..len]));
        let next = len + (len & 1);
        body = rest.get(next..).unwrap_or(&[]);
    }
    Ok(out)
}

/// The fixed-size records of `chunk`, each `size` bytes, the terminal one
/// kept.
fn records<'a>(
    chunk: Option<&'a [u8]>,
    size: usize,
    name: &'static str,
) -> Result<Vec<Bytes<'a>>, FontError> {
    let chunk = chunk.ok_or(FontError::Missing(name))?;
    if chunk.len() % size != 0 || chunk.len() < size {
        return Err(FontError::Missing(name));
    }
    Ok(chunk.chunks_exact(size).map(Bytes).collect())
}

/// Each bag's generators, from bag `bags[i]` to `bags[i + 1]`.
fn bag_gens(bags: &[Bytes<'_>], gens: &[Bytes<'_>]) -> Result<Vec<Gens>, FontError> {
    let mut out = Vec::with_capacity(bags.len().saturating_sub(1));
    for w in bags.windows(2) {
        let (from, to) = (usize::from(w[0].u16(0)), usize::from(w[1].u16(0)));
        if from > to || to > gens.len() {
            return Err(FontError::BadIndex);
        }
        let mut g = Gens::NONE;
        for r in &gens[from..to] {
            g.put(r.u16(0), r.u16(2) as i16);
        }
        out.push(g);
    }
    Ok(out)
}

/// Layers of each header's bags `[first, next first)`, the global zone
/// (one without `terminal`, first) folded into the others as defaults.
fn layers(firsts: &[usize], gens: &[Gens], terminal: u16) -> Result<Vec<Vec<Layer>>, FontError> {
    let mut out = Vec::new();
    for w in firsts.windows(2) {
        let (from, to) = (w[0], w[1]);
        if from > to || to > gens.len() {
            return Err(FontError::BadIndex);
        }
        let zones = &gens[from..to];
        let (global, locals) = match zones.first() {
            Some(g) if !g.has(terminal) => (*g, &zones[1..]),
            _ => (Gens::NONE, zones),
        };
        out.push(
            locals
                .iter()
                .filter_map(|z| {
                    let g = z.over(&global);
                    let target = usize::from(g.get(terminal)? as u16);
                    Some(Layer {
                        keys: g.range(op::KEY_RANGE),
                        vels: g.range(op::VEL_RANGE),
                        gens: g,
                        target,
                    })
                })
                .collect(),
        );
    }
    Ok(out)
}

fn name(b: &Bytes<'_>) -> String {
    let raw = &b.0[..20];
    let end = raw.iter().position(|&c| c == 0).unwrap_or(20);
    String::from_utf8_lossy(&raw[..end]).into_owned()
}

impl SoundFont {
    /// Reads a `.sf2` file.
    pub fn parse(file: &[u8]) -> Result<SoundFont, FontError> {
        if file.len() < 12 || &file[..4] != b"RIFF" || &file[8..12] != b"sfbk" {
            return Err(FontError::NotSoundFont);
        }
        let len =
            (u32::from_le_bytes([file[4], file[5], file[6], file[7]]) as usize).min(file.len() - 8);
        let mut sdta = None;
        let mut pdta = Vec::new();
        for (id, body) in chunks(&file[12..8 + len])? {
            if &id != b"LIST" || body.len() < 4 {
                continue;
            }
            match &body[..4] {
                b"sdta" => sdta = Some(chunks(&body[4..])?),
                b"pdta" => pdta = chunks(&body[4..])?,
                _ => {}
            }
        }
        let smpl = sdta
            .as_ref()
            .and_then(|c| c.iter().find(|(id, _)| id == b"smpl"))
            .map(|(_, b)| *b)
            .ok_or(FontError::Missing("smpl"))?;
        let samples = smpl
            .as_chunks::<2>()
            .0
            .iter()
            .map(|&b| f32::from(i16::from_le_bytes(b)) / 32768.0)
            .collect();
        let find = |name: &[u8; 4]| pdta.iter().find(|(id, _)| id == name).map(|(_, b)| *b);
        let phdr = records(find(b"phdr"), 38, "phdr")?;
        let pbag = records(find(b"pbag"), 4, "pbag")?;
        let pgen = records(find(b"pgen"), 4, "pgen")?;
        let inst = records(find(b"inst"), 22, "inst")?;
        let ibag = records(find(b"ibag"), 4, "ibag")?;
        let igen = records(find(b"igen"), 4, "igen")?;
        let shdr = records(find(b"shdr"), 46, "shdr")?;

        let pgens = bag_gens(&pbag, &pgen)?;
        let igens = bag_gens(&ibag, &igen)?;
        let pfirst: Vec<usize> = phdr.iter().map(|r| usize::from(r.u16(24))).collect();
        let ifirst: Vec<usize> = inst.iter().map(|r| usize::from(r.u16(20))).collect();
        let instruments = layers(&ifirst, &igens, op::SAMPLE)?;
        let preset_layers = layers(&pfirst, &pgens, op::INSTRUMENT)?;
        let presets = phdr
            .iter()
            .zip(preset_layers)
            .map(|(r, layers)| Preset {
                name: name(r),
                preset: r.u16(20),
                bank: r.u16(22),
                layers,
            })
            .collect();
        let headers: Vec<SampleHeader> = shdr
            .iter()
            .map(|r| SampleHeader {
                start: r.u32(20),
                end: r.u32(24),
                loop_start: r.u32(28),
                loop_end: r.u32(32),
                rate: r.u32(36).max(1),
                pitch: r.0[40],
                correction: r.0[41] as i8,
            })
            .collect();
        let font = SoundFont {
            samples,
            presets,
            instruments,
            headers,
        };
        let bad_instrument = font
            .presets
            .iter()
            .flat_map(|p| &p.layers)
            .any(|l| l.target >= font.instruments.len());
        let bad_sample = font
            .instruments
            .iter()
            .flatten()
            .any(|l| l.target >= font.headers.len());
        if bad_instrument || bad_sample {
            return Err(FontError::BadIndex);
        }
        Ok(font)
    }

    /// Every sample, as one run of frames in `[-1, 1)`.
    pub fn samples(&self) -> &[f32] {
        &self.samples
    }

    /// The presets: bank, number and name.
    pub fn presets(&self) -> impl Iterator<Item = (u16, u16, &str)> {
        self.presets
            .iter()
            .filter(|p| !p.layers.is_empty())
            .map(|p| (p.bank, p.preset, p.name.as_str()))
    }

    /// The zones preset `bank`:`preset` sounds for `key` at `velocity`
    /// (0–127), each one sample to play; none for no such preset.
    pub fn zones(
        &self,
        bank: u16,
        preset: u16,
        key: u8,
        velocity: u8,
    ) -> impl Iterator<Item = Zone> + '_ {
        let within = move |l: &Layer| {
            (l.keys.0..=l.keys.1).contains(&key) && (l.vels.0..=l.vels.1).contains(&velocity)
        };
        self.presets
            .iter()
            .filter(move |p| p.bank == bank && p.preset == preset && !p.layers.is_empty())
            .take(1)
            .flat_map(|p| p.layers.iter())
            .filter(move |l| within(l))
            .flat_map(move |pl| {
                self.instruments[pl.target]
                    .iter()
                    .filter(move |l| within(l))
                    .map(move |il| self.combine(&pl.gens, il))
            })
    }

    /// The zone of instrument layer `il` under preset generators `pg`.
    fn combine(&self, pg: &Gens, il: &Layer) -> Zone {
        let g = &il.gens;
        let h = self.headers[il.target];
        // A preset's generators add to the instrument's.
        let sum = |o: u16| i32::from(g.get(o).unwrap_or(0)) + i32::from(pg.get(o).unwrap_or(0));
        let offset = |fine: u16, coarse: u16| {
            i64::from(g.get(fine).unwrap_or(0)) + i64::from(g.get(coarse).unwrap_or(0)) * 32768
        };
        let at = |base: u32, delta: i64| (i64::from(base) + delta).clamp(0, i64::MAX) as u32;
        let total = self.samples.len() as u32;
        let start = at(h.start, offset(op::START, op::START_COARSE)).min(total);
        let end = at(h.end, offset(op::END, op::END_COARSE)).clamp(start, total);
        let loop_start = at(h.loop_start, offset(op::LOOP_START, op::LOOP_START_COARSE));
        let loop_end = at(h.loop_end, offset(op::LOOP_END, op::LOOP_END_COARSE)).min(end);
        let root = match g.get(op::ROOT_KEY) {
            Some(k) if (0..=127).contains(&k) => k as u8,
            _ => h.pitch.min(127),
        };
        let tc = |o: u16| {
            let v = sum(o);
            if g.has(o) || pg.has(o) {
                Some(v.clamp(-12000, 8000) as i16)
            } else {
                None
            }
        };
        let sustain_cb = sum(op::SUSTAIN_VOL).clamp(0, 1440) as f32;
        Zone {
            start,
            end,
            loop_start: loop_start.clamp(start, end),
            loop_end,
            mode: (g.get(op::SAMPLE_MODES).unwrap_or(0) & 3) as u8,
            sample_rate: h.rate,
            root_key: root,
            tune: sum(op::COARSE_TUNE) as f32 * 100.0
                + sum(op::FINE_TUNE) as f32
                + f32::from(h.correction),
            scale_tuning: g
                .get(op::SCALE_TUNING)
                .map_or(100.0, |v| f32::from(v).clamp(0.0, 1200.0)),
            gain: 10f32.powf(-(sum(op::ATTENUATION).clamp(0, 1440) as f32) / 200.0),
            pan: (sum(op::PAN).clamp(-500, 500) as f32) / 500.0,
            envelope: Envelope {
                attack: seconds(tc(op::DELAY_VOL)) + seconds(tc(op::ATTACK_VOL)),
                decay: seconds(tc(op::HOLD_VOL)) + seconds(tc(op::DECAY_VOL)),
                sustain: 10f32.powf(-sustain_cb / 200.0),
                release: seconds(tc(op::RELEASE_VOL)).max(0.005),
            },
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    fn chunk(id: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let mut out = id.to_vec();
        out.extend_from_slice(&(body.len() as u32).to_le_bytes());
        out.extend_from_slice(body);
        if body.len() % 2 == 1 {
            out.push(0);
        }
        out
    }

    fn list(kind: &[u8; 4], parts: &[Vec<u8>]) -> Vec<u8> {
        let mut body = kind.to_vec();
        for p in parts {
            body.extend_from_slice(p);
        }
        chunk(b"LIST", &body)
    }

    fn named(n: &str) -> Vec<u8> {
        let mut b = [0u8; 20];
        b[..n.len()].copy_from_slice(n.as_bytes());
        b.to_vec()
    }

    fn gen_rec(oper: u16, amount: i16) -> Vec<u8> {
        [oper.to_le_bytes(), amount.to_le_bytes()].concat()
    }

    /// A font of one looped 100-frame sine at 1 kHz rate, root key 69,
    /// in one preset 0:0 whose instrument has a global zone setting the
    /// release and a zone over keys 0–100.
    pub(crate) fn tiny() -> Vec<u8> {
        let frames = 100u32;
        let mut smpl = Vec::new();
        for i in 0..frames + 46 {
            let x = if i < frames {
                ((i as f32 / frames as f32) * core::f32::consts::TAU).sin()
            } else {
                0.0
            };
            smpl.extend_from_slice(&((x * 16000.0) as i16).to_le_bytes());
        }
        let mut phdr = named("Sine");
        phdr.extend([0u16, 0, 0].iter().flat_map(|v| v.to_le_bytes()));
        phdr.extend([0u32; 3].iter().flat_map(|v| v.to_le_bytes()));
        let mut eop = named("EOP");
        eop.extend([0u16, 0, 1].iter().flat_map(|v| v.to_le_bytes()));
        eop.extend([0u32; 3].iter().flat_map(|v| v.to_le_bytes()));
        let pbag = [[0u16, 0], [1, 0]]
            .iter()
            .flat_map(|b| b.iter().flat_map(|v| v.to_le_bytes()))
            .collect::<Vec<u8>>();
        let pgen = [gen_rec(op::INSTRUMENT, 0), gen_rec(0, 0)].concat();
        let inst = [
            [named("Sine"), 0u16.to_le_bytes().to_vec()].concat(),
            [named("EOI"), 2u16.to_le_bytes().to_vec()].concat(),
        ]
        .concat();
        let ibag = [[0u16, 0], [1, 0], [5, 0]]
            .iter()
            .flat_map(|b| b.iter().flat_map(|v| v.to_le_bytes()))
            .collect::<Vec<u8>>();
        let igen = [
            gen_rec(op::RELEASE_VOL, -2400),
            gen_rec(op::KEY_RANGE, i16::from_le_bytes([0, 100])),
            gen_rec(op::SAMPLE_MODES, 1),
            gen_rec(op::ATTENUATION, 60),
            gen_rec(op::SAMPLE, 0),
            gen_rec(0, 0),
        ]
        .concat();
        let mut shdr = named("sine");
        for v in [0u32, frames, 0, frames, 1000] {
            shdr.extend_from_slice(&v.to_le_bytes());
        }
        shdr.extend_from_slice(&[69, 0]);
        shdr.extend_from_slice(&[0, 0, 1, 0]);
        let mut eos = named("EOS");
        eos.extend_from_slice(&[0u8; 26]);
        let body = [
            b"sfbk".to_vec(),
            list(b"INFO", &[chunk(b"ifil", &[2, 0, 1, 0])]),
            list(b"sdta", &[chunk(b"smpl", &smpl)]),
            list(
                b"pdta",
                &[
                    chunk(b"phdr", &[phdr, eop].concat()),
                    chunk(b"pbag", &pbag),
                    chunk(b"pmod", &[0; 10]),
                    chunk(b"pgen", &pgen),
                    chunk(b"inst", &inst),
                    chunk(b"ibag", &ibag),
                    chunk(b"imod", &[0; 10]),
                    chunk(b"igen", &igen),
                    chunk(b"shdr", &[shdr, eos].concat()),
                ],
            ),
        ]
        .concat();
        chunk(b"RIFF", &body)
    }

    #[test]
    fn a_tiny_font_reads_its_preset_and_zone() {
        let sf = SoundFont::parse(&tiny()).expect("parses");
        let presets: Vec<_> = sf.presets().collect();
        assert_eq!(presets, [(0, 0, "Sine")]);
        let zones: Vec<_> = sf.zones(0, 0, 60, 100).collect();
        assert_eq!(zones.len(), 1);
        let z = zones[0];
        assert_eq!(
            (z.start, z.end, z.loop_end, z.mode, z.root_key),
            (0, 100, 100, 1, 69)
        );
        assert!((z.gain - 10f32.powf(-0.3)).abs() < 1e-4, "6 dB down");
        assert!(
            (z.envelope.release - 0.25).abs() < 1e-3,
            "the global zone's release"
        );
        assert!(
            sf.zones(0, 0, 120, 100).next().is_none(),
            "out of the key range"
        );
        assert!(sf.zones(0, 1, 60, 100).next().is_none(), "no such preset");
        // A above middle C at its root plays at the sample's own rate.
        assert!((z.ratio(69, 1000.0) - 1.0).abs() < 1e-9);
        assert!(
            (z.ratio(81, 1000.0) - 2.0).abs() < 1e-6,
            "an octave up doubles"
        );
    }

    #[test]
    fn a_broken_font_is_refused() {
        assert_eq!(
            SoundFont::parse(b"RIFF\0\0\0\0WAVE").err(),
            Some(FontError::NotSoundFont)
        );
        let mut file = tiny();
        let at = file.windows(4).position(|w| w == b"shdr").unwrap();
        file[at..at + 4].copy_from_slice(b"xxxx");
        assert_eq!(
            SoundFont::parse(&file).err(),
            Some(FontError::Missing("shdr"))
        );
    }
}
