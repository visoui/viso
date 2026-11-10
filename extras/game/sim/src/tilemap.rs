//! Tilemaps: a grid of a sheet's cells written as rows of text, laid into
//! the static cells as drawn tiles ([`TileLayer`]) and, where a tile is
//! solid, as boxes the physics and the nav grid stand on, drawn as nothing.
//!
//! Each character of a row names one tile: `0`–`9`, then `a`–`z`, then
//! `A`–`Z` are the sheet's cells 0 to 61, read along its rows from the top
//! left; `.` and a space are no tile. The characters of `solid` are the
//! tiles that collide, those of `one_way` the tiles that stop only what
//! comes down onto them: a run of either along a row is one box.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use viso_behavior::native::NativeError;
use viso_math::Vec3;

use crate::kit::{Model, Sprite};
use crate::level::{MAX_TILEMAP, TileLayer};
use crate::scene::SceneItem;
use crate::world::{BodyKind, Bundle};

/// The cell a tile character names; `None` for no tile.
fn cell_of(c: char) -> Result<Option<u16>, NativeError> {
    let n = match c {
        '.' | ' ' => return Ok(None),
        '0'..='9' => c as u16 - '0' as u16,
        'a'..='z' => c as u16 - 'a' as u16 + 10,
        'A'..='Z' => c as u16 - 'A' as u16 + 36,
        _ => {
            return Err(NativeError::new(format!(
                "`{c}` names no tile: use `0`-`9`, `a`-`z`, `A`-`Z`, or `.` for none"
            )));
        }
    };
    Ok(Some(n))
}

/// The tilemap of `rows`, cells of `sheet` `size` metres across, its top
/// left corner at `corner`, standing in the `x`–`y` plane or `lying` in
/// the `x`–`z` one: its tile layer, then a box for each run of `solid`
/// tiles along a row and a one-way box for each run of `one_way` ones, as
/// deep as a tile across (high, lying).
///
/// # Errors
///
/// A size that is not finite and above 0, a map past [`MAX_TILEMAP`] in
/// either direction, a character naming no tile, and a cell past the
/// sheet's.
pub fn tilemap(
    sheet: Sprite,
    corner: Vec3,
    size: f32,
    rows: &[String],
    solid: &str,
    one_way: &str,
    lying: bool,
) -> Result<Vec<SceneItem>, NativeError> {
    if !(size.is_finite() && size > 0.0) || !corner.to_array().iter().all(|v| v.is_finite()) {
        return Err(NativeError::new(
            "a tilemap's tiles are finite and above 0 m, at a finite corner",
        ));
    }
    let width = rows.iter().map(|r| r.chars().count()).max().unwrap_or(0);
    if rows.len() > MAX_TILEMAP || width > MAX_TILEMAP {
        return Err(NativeError::new(format!(
            "a tilemap is at most {MAX_TILEMAP} tiles in each direction"
        )));
    }
    let cells = u32::from(sheet.cols) * u32::from(sheet.rows);
    let solid: Vec<char> = solid.chars().collect();
    let one_way: Vec<char> = one_way.chars().collect();
    // What a tile is to a body: nothing (0), solid (1) or one-way (2).
    let stops = |ch: char| -> Result<u8, NativeError> {
        Ok(match cell_of(ch)? {
            None => 0,
            Some(_) if one_way.contains(&ch) => 2,
            Some(_) => u8::from(solid.contains(&ch)),
        })
    };
    let mut layer = TileLayer {
        sheet,
        corner: corner.to_array(),
        size,
        lying,
        tiles: Vec::new(),
    };
    let mut boxes = Vec::new();
    for (r, row) in rows.iter().enumerate() {
        // The run of tiles that stop open along the row: its first column
        // and what they are.
        let mut run: Option<(usize, u8)> = None;
        for (c, ch) in row.chars().chain([' ']).enumerate() {
            if let Some(cell) = cell_of(ch)? {
                if u32::from(cell) >= cells {
                    return Err(NativeError::new(format!(
                        "`{ch}` is cell {cell}, past the {cells} of the tilemap's sheet"
                    )));
                }
                layer.tiles.push([c as u16, r as u16, cell]);
            }
            let stop = stops(ch)?;
            if let Some((first, kind)) = run
                && kind != stop
            {
                boxes.push(solid_run(&layer, first, c, r, kind == 2));
                run = None;
            }
            if run.is_none() && stop != 0 {
                run = Some((c, stop));
            }
        }
    }
    let mut items = Vec::with_capacity(boxes.len() + 1);
    items.push(SceneItem::Tiles(layer));
    items.extend(boxes.into_iter().map(SceneItem::Static));
    Ok(items)
}

/// The box of the solid tiles from column `first` to before `end` of row
/// `row`, drawn as nothing; `one_way`, stopping only what comes down on it.
fn solid_run(layer: &TileLayer, first: usize, end: usize, row: usize, one_way: bool) -> Bundle {
    let s = layer.size;
    let along = (end - first) as f32 * s;
    let [x, y, z] = layer.corner;
    let cx = x + (first as f32) * s + along * 0.5;
    let r = (row as f32 + 0.5) * s;
    let (at, size) = if layer.lying {
        ([cx, y + s * 0.5, z + r], [along, s, s])
    } else {
        ([cx, y - r, z], [along, s, s])
    };
    let b = Bundle::new(BodyKind::Block, Vec3::from_array(size))
        .at(Vec3::from_array(at))
        .model(Model::Hidden);
    if one_way { b.one_way() } else { b }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::string::ToString;

    fn rows(rows: &[&str]) -> Vec<String> {
        rows.iter().map(|r| r.to_string()).collect()
    }

    #[test]
    fn a_map_lays_its_tiles_and_a_box_for_each_solid_run() {
        let sheet = Sprite::sheet(9, 4, 4);
        let items = tilemap(
            sheet,
            Vec3::new(-2.0, 3.0, 0.0),
            1.0,
            &rows(&["..a.", "0011", "1.f1", "2233"]),
            "012",
            "3",
            false,
        )
        .unwrap();
        let SceneItem::Tiles(layer) = &items[0] else {
            panic!("the layer first");
        };
        assert_eq!(layer.tiles.len(), 12);
        assert_eq!(layer.tiles[0], [2, 0, 10]);
        assert_eq!(layer.centre(2, 0), [0.5, 2.5, 0.0]);
        let boxes: Vec<_> = items[1..]
            .iter()
            .map(|i| {
                let b = i.bundle().unwrap();
                (
                    b.placed().unwrap(),
                    b.half_extents().unwrap(),
                    b.drawn_as(),
                    b.is_one_way(),
                )
            })
            .collect();
        // Row 1 is one run of four; row 2 two runs of one, the `f` not
        // solid; row 3 a solid run of two, then a one-way one.
        assert_eq!(
            boxes,
            [
                ([0.0, 1.5, 0.0], [2.0, 0.5, 0.5], Model::Hidden, false),
                ([-1.5, 0.5, 0.0], [0.5, 0.5, 0.5], Model::Hidden, false),
                ([1.5, 0.5, 0.0], [0.5, 0.5, 0.5], Model::Hidden, false),
                ([-1.0, -0.5, 0.0], [1.0, 0.5, 0.5], Model::Hidden, false),
                ([1.0, -0.5, 0.0], [1.0, 0.5, 0.5], Model::Hidden, true),
            ]
        );
        let lying = tilemap(sheet, Vec3::ZERO, 2.0, &rows(&["11"]), "1", "", true).unwrap();
        let b = lying[1].bundle().unwrap();
        assert_eq!(b.placed(), Some([2.0, 1.0, 1.0]));
    }

    #[test]
    fn a_bad_map_is_refused() {
        let sheet = Sprite::sheet(9, 2, 2);
        let bad = |r: &[&str], size| tilemap(sheet, Vec3::ZERO, size, &rows(r), "", "", false);
        assert!(bad(&["0!"], 1.0).is_err(), "no such tile");
        assert!(bad(&["4"], 1.0).is_err(), "past the sheet's four cells");
        assert!(bad(&["0"], 0.0).is_err());
        assert!(bad(&["0123"], 1.0).is_ok());
    }
}
