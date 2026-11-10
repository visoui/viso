//! Sprites: an entity drawn flat, as a cell of an image sheet laid out in a
//! grid, facing an orthographic camera. `Sprite::sheet(asset("hero.png"),
//! 4, 2)` cuts the image into four columns and two rows of cells, numbered
//! along each row from the top left; `.frame(i)` shows one, `.animate(first,
//! count, fps)` loops through a run of them with the World's clock. A
//! sprite is a component like any other: it saves, rolls back and hashes
//! with the World, and the view draws it over the scene in `layer` order.

use viso_behavior::Value;
use viso_behavior::native::{ImageRef, NativeError, NativeFunction, NativeValue, SchemaTy};
use viso_math::{Vec2, Vec4};

use crate::storage::AssetId;

crate::component! {
    "viso::game::kit::Sprite",
    /// What an entity is drawn as in a flat view: cell `frame` of the
    /// `cols` × `rows` grid of image `image`, `size` wide and high in
    /// metres, centred on it; or, `frames` above 1 and `fps` above 0, the
    /// run of cells from `frame` looped at `fps`. Lower `layer`s draw
    /// first; `flip` mirrors it left to right; `tint` multiplies its color.
    pub struct Sprite {
        pub image: AssetId,
        pub size: Vec2,
        pub tint: Vec4,
        pub fps: f32,
        pub layer: i32,
        pub cols: u16,
        pub rows: u16,
        pub frame: u16,
        pub frames: u16,
        pub flip: bool,
    }
}

/// The most columns or rows a sheet is cut into.
pub const MAX_SHEET_CELLS: i64 = 256;

impl Sprite {
    /// The full path of its native value type.
    pub const PATH: &'static str = "viso::game::kit::Sprite";

    /// Cell 0 of `image` cut into `cols` × `rows`, a metre square.
    pub fn sheet(image: u64, cols: u16, rows: u16) -> Sprite {
        Sprite {
            image: AssetId(image),
            size: Vec2::new(1.0, 1.0),
            tint: Vec4::new(1.0, 1.0, 1.0, 1.0),
            fps: 0.0,
            layer: 0,
            cols: cols.max(1),
            rows: rows.max(1),
            frame: 0,
            frames: 1,
            flip: false,
        }
    }

    /// The cell it shows `seconds` into the World.
    pub fn cell_at(&self, seconds: f64) -> u16 {
        if self.frames <= 1 || self.fps <= 0.0 || !seconds.is_finite() {
            return self.frame;
        }
        let step = (seconds.max(0.0) * f64::from(self.fps)) as u64;
        self.frame + (step % u64::from(self.frames)) as u16
    }

    /// The part of its image cell `cell` covers, as `[u, v, width,
    /// height]` of the whole: a cell past the grid wraps into it.
    pub fn uv(&self, cell: u16) -> [f32; 4] {
        let (cols, rows) = (self.cols.max(1), self.rows.max(1));
        let cell = cell % (cols * rows).max(1);
        let (w, h) = (1.0 / f32::from(cols), 1.0 / f32::from(rows));
        [f32::from(cell % cols) * w, f32::from(cell / cols) * h, w, h]
    }
}

impl Sprite {
    /// Its fields as bits: equal for sprites equal bit for bit.
    pub(crate) fn bits(&self) -> [u32; 15] {
        let f = f32::to_bits;
        [
            self.image.0 as u32,
            (self.image.0 >> 32) as u32,
            f(self.size.x),
            f(self.size.y),
            f(self.tint.x),
            f(self.tint.y),
            f(self.tint.z),
            f(self.tint.w),
            f(self.fps),
            self.layer.cast_unsigned(),
            u32::from(self.cols),
            u32::from(self.rows),
            u32::from(self.frame),
            u32::from(self.frames),
            u32::from(self.flip),
        ]
    }

    /// Writes it, the same bytes on every platform.
    pub(crate) fn write(&self, enc: &mut viso_ende::Encoder) {
        enc.write_u64(self.image.0);
        let floats = [
            self.size.x,
            self.size.y,
            self.tint.x,
            self.tint.y,
            self.tint.z,
            self.tint.w,
            self.fps,
        ];
        floats.iter().for_each(|&v| enc.write_f32(v));
        enc.write_u32(self.layer.cast_unsigned());
        [self.cols, self.rows, self.frame, self.frames]
            .iter()
            .for_each(|&v| enc.write_u32(u32::from(v)));
        enc.write_bool(self.flip);
    }

    /// A sprite [`write`](Self::write) wrote.
    pub(crate) fn read(dec: &mut viso_ende::Decoder<'_>) -> Result<Sprite, viso_ende::DecodeError> {
        let image = AssetId(dec.read_u64()?);
        let mut f = [0.0f32; 7];
        for v in &mut f {
            *v = dec.read_f32()?;
        }
        let layer = dec.read_u32()?.cast_signed();
        let mut n = [0u16; 4];
        for v in &mut n {
            let at = dec.position();
            *v = u16::try_from(dec.read_u32()?)
                .map_err(|_| viso_ende::DecodeError::Malformed { offset: at })?;
        }
        Ok(Sprite {
            image,
            size: Vec2::new(f[0], f[1]),
            tint: Vec4::new(f[2], f[3], f[4], f[5]),
            fps: f[6],
            layer,
            cols: n[0],
            rows: n[1],
            frame: n[2],
            frames: n[3],
            flip: dec.read_bool()?,
        })
    }
}

/// A count of cells, in `1..=most`.
fn cells(what: &str, n: i64, most: i64) -> Result<u16, NativeError> {
    if (1..=most).contains(&n) {
        Ok(n as u16)
    } else {
        Err(NativeError::new(alloc::format!(
            "a sprite's {what} is from 1 to {most}, not {n}"
        )))
    }
}

impl NativeValue for Sprite {
    const TY: SchemaTy = SchemaTy::Value(Sprite::PATH);

    fn from_value(value: &Value) -> Option<Sprite> {
        let Value::Agg(agg) = value else {
            return None;
        };
        let [
            image,
            w,
            h,
            r,
            g,
            b,
            a,
            fps,
            layer,
            cols,
            rows,
            frame,
            frames,
            flip,
        ] = &agg.fields[..]
        else {
            return None;
        };
        let f = |v: &Value| v.as_float().map(|v| v as f32);
        let n = |v: &Value| v.as_int().and_then(|v| u16::try_from(v).ok());
        Some(Sprite {
            image: AssetId(image.as_int()?.cast_unsigned()),
            size: Vec2::new(f(w)?, f(h)?),
            tint: Vec4::new(f(r)?, f(g)?, f(b)?, f(a)?),
            fps: f(fps)?,
            layer: i32::try_from(layer.as_int()?).ok()?,
            cols: n(cols)?,
            rows: n(rows)?,
            frame: n(frame)?,
            frames: n(frames)?,
            flip: flip.as_int()? != 0,
        })
    }

    fn into_value(self) -> Value {
        let f = |v: f32| Value::Float(f64::from(v));
        let n = |v: u16| Value::Int(i64::from(v));
        Value::Agg(viso_behavior::Agg::new(
            0,
            viso_behavior::Fields::from([
                Value::Int(self.image.0.cast_signed()),
                f(self.size.x),
                f(self.size.y),
                f(self.tint.x),
                f(self.tint.y),
                f(self.tint.z),
                f(self.tint.w),
                f(self.fps),
                Value::Int(i64::from(self.layer)),
                n(self.cols),
                n(self.rows),
                n(self.frame),
                n(self.frames),
                Value::Int(i64::from(self.flip)),
            ]),
        ))
    }
}

pub(super) static SPRITE_METHODS: [NativeFunction; 7] = [
    viso_behavior::native!(fn "sheet" |_cx, image: ImageRef, cols: i64, rows: i64| -> Sprite {
        Ok(Sprite::sheet(
            image.0,
            cells("columns", cols, MAX_SHEET_CELLS)?,
            cells("rows", rows, MAX_SHEET_CELLS)?,
        ))
    })
    .constant(),
    viso_behavior::native!(fn "size" |_cx, this: Sprite, w: f64, h: f64| -> Sprite {
        let (w, h) = (w as f32, h as f32);
        if !(w.is_finite() && h.is_finite() && w > 0.0 && h > 0.0) {
            return Err(NativeError::new("a sprite's size is finite and above 0"));
        }
        Ok(Sprite { size: Vec2::new(w, h), ..this })
    })
    .constant(),
    viso_behavior::native!(fn "frame" |_cx, this: Sprite, cell: i64| -> Sprite {
        let most = i64::from(this.cols) * i64::from(this.rows);
        let frame = cells("frame", cell + 1, most)? - 1;
        Ok(Sprite { frame, frames: 1, fps: 0.0, ..this })
    })
    .constant(),
    viso_behavior::native!(fn "animate" |_cx, this: Sprite, first: i64, count: i64, fps: f64| -> Sprite {
        let most = i64::from(this.cols) * i64::from(this.rows);
        let frame = cells("first frame", first + 1, most)? - 1;
        let frames = cells("frame count", count, most - first)?;
        let fps = fps as f32;
        if !(fps.is_finite() && fps >= 0.0) {
            return Err(NativeError::new("a sprite's frame rate is finite and not below 0"));
        }
        Ok(Sprite { frame, frames, fps, ..this })
    })
    .constant(),
    viso_behavior::native!(fn "layer" |_cx, this: Sprite, layer: i64| -> Sprite {
        let layer = i32::try_from(layer)
            .map_err(|_| NativeError::new("a sprite's layer fits 32 bits"))?;
        Ok(Sprite { layer, ..this })
    })
    .constant(),
    viso_behavior::native!(fn "tint" |_cx, this: Sprite, rgba: Vec4| -> Sprite {
        if ![rgba.x, rgba.y, rgba.z, rgba.w].iter().all(|c| c.is_finite()) {
            return Err(NativeError::new("a sprite's tint is finite"));
        }
        Ok(Sprite { tint: rgba, ..this })
    })
    .constant(),
    viso_behavior::native!(fn "flip" |_cx, this: Sprite, flip: bool| -> Sprite {
        Ok(Sprite { flip, ..this })
    })
    .constant(),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sheet_cuts_into_cells_and_an_animation_loops_through_its_run() {
        let s = Sprite {
            frame: 4,
            frames: 3,
            fps: 10.0,
            ..Sprite::sheet(7, 4, 2)
        };
        assert_eq!(s.uv(0), [0.0, 0.0, 0.25, 0.5]);
        assert_eq!(s.uv(5), [0.25, 0.5, 0.25, 0.5]);
        assert_eq!(s.uv(9), s.uv(1), "past the grid it wraps");
        let shown: alloc::vec::Vec<u16> = (0..7).map(|i| s.cell_at(f64::from(i) * 0.1)).collect();
        assert_eq!(shown, [4, 5, 6, 4, 5, 6, 4]);
        let still = Sprite { fps: 0.0, ..s };
        assert_eq!(still.cell_at(3.0), 4);
        assert_eq!(Sprite::from_value(&s.into_value()), Some(s));
    }
}
