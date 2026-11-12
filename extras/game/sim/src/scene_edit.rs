//! The editor's writes into a scene's `.vs` source: a keyed entity moved,
//! turned and scaled where the scene places it, its builder chain's
//! `.at(..)` argument rewritten (or an `.at(..)` added) and its `.turn(..)`
//! and `.scale(..)` calls replaced by one each, every other byte of the
//! source kept, so a review sees
//! only what moved; and the palette's and brushes' additions to a scene, a
//! prefab placed (`add_prefab`), a dab of scatter (`add_scatter`) or a
//! stroke sculpting its terrain (`add_sculpt`), each a call on a line of
//! its own at the end of the scene's chain.
//!
//! A keyed entity is the bundle of `.entity(bundle, SceneKey::new("name"))`
//! or one whose chain carries `.key(SceneKey::new("name"))`.

use viso_lexer::{SyntaxKind, Token, tokenize};
use viso_math::{Quat, Vec3};

use crate::Transform;

pub use crate::editor::ScatterDab;

/// Why a scene edit was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SceneEditError {
    /// No entity has the key.
    NoKey(String),
    /// More than one place names the key.
    Ambiguous(String),
    /// The key is named somewhere that is not an entity's: not in
    /// `.entity(..)` nor `.key(..)`.
    NotAnEntity(String),
    /// No `const` of that name holds a scene.
    NoScene(String),
}

impl core::fmt::Display for SceneEditError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            SceneEditError::NoKey(k) => write!(f, "no entity is keyed `{k}`"),
            SceneEditError::Ambiguous(k) => write!(f, "the key `{k}` is named more than once"),
            SceneEditError::NoScene(s) => write!(f, "no `const {s}: Scene` is declared"),
            SceneEditError::NotAnEntity(k) => {
                write!(
                    f,
                    "the key `{k}` is not an entity's `.entity(..)` or `.key(..)`"
                )
            }
        }
    }
}

/// A float as a `.vs` `f32` literal, to a ten-thousandth.
fn literal(v: f32) -> String {
    let v = if v.abs() < 0.00005 { 0.0 } else { v };
    let mut s = format!("{v:.4}");
    while s.ends_with('0') && !s.ends_with(".0") {
        s.pop();
    }
    s.push_str("f32");
    s
}

fn vector(v: Vec3) -> String {
    format!(
        "Vec3F32::new({}, {}, {})",
        literal(v.x),
        literal(v.y),
        literal(v.z)
    )
}

/// `rot` as an axis and the degrees about it; `None` for no turn.
fn axis_angle(rot: Quat) -> Option<(Vec3, f32)> {
    let q = rot.normalize();
    let q = if q.w < 0.0 {
        Quat::new(-q.x, -q.y, -q.z, -q.w)
    } else {
        q
    };
    let angle = 2.0 * q.w.clamp(-1.0, 1.0).acos();
    let s = (1.0 - q.w * q.w).max(0.0).sqrt();
    if angle.to_degrees().abs() < 0.0005 || s < 1e-6 {
        return None;
    }
    Some((Vec3::new(q.x / s, q.y / s, q.z / s), angle.to_degrees()))
}

/// The source's tokens past its trivia.
fn significant(source: &str) -> Vec<Token> {
    tokenize(source)
        .into_iter()
        .filter(|t| {
            !matches!(
                t.kind,
                SyntaxKind::Whitespace
                    | SyntaxKind::LineComment
                    | SyntaxKind::BlockComment
                    | SyntaxKind::DocComment
                    | SyntaxKind::ModuleDocComment
                    | SyntaxKind::Eof
            )
        })
        .collect()
}

fn text<'a>(source: &'a str, t: &Token) -> &'a str {
    &source[t.range.start().to_usize()..t.range.end().to_usize()]
}

fn start(t: &Token) -> usize {
    t.range.start().to_usize()
}

fn end(t: &Token) -> usize {
    t.range.end().to_usize()
}

/// The token closing the parenthesis `tokens[open]` opens.
fn closing(tokens: &[Token], open: usize) -> Option<usize> {
    let mut depth = 0usize;
    for (k, t) in tokens.iter().enumerate().skip(open) {
        match t.kind {
            SyntaxKind::LParen | SyntaxKind::LBracket | SyntaxKind::LBrace => depth += 1,
            SyntaxKind::RParen | SyntaxKind::RBracket | SyntaxKind::RBrace => {
                depth -= 1;
                if depth == 0 {
                    return Some(k);
                }
            }
            _ => {}
        }
    }
    None
}

/// The parenthesis that opens the call `tokens[at]` is an argument of.
fn enclosing(tokens: &[Token], at: usize) -> Option<usize> {
    let mut depth = 0usize;
    for k in (0..at).rev() {
        match tokens[k].kind {
            SyntaxKind::RParen | SyntaxKind::RBracket | SyntaxKind::RBrace => depth += 1,
            SyntaxKind::LParen | SyntaxKind::LBracket | SyntaxKind::LBrace => {
                if depth == 0 {
                    return Some(k);
                }
                depth -= 1;
            }
            _ => {}
        }
    }
    None
}

/// The first token of the expression whose last token is `tokens[last]`:
/// back over a chain of names, paths, calls and fields.
fn expression_start(tokens: &[Token], last: usize) -> usize {
    let mut k = last;
    let mut depth = 0usize;
    loop {
        match tokens[k].kind {
            SyntaxKind::RParen | SyntaxKind::RBracket | SyntaxKind::RBrace => depth += 1,
            SyntaxKind::LParen | SyntaxKind::LBracket | SyntaxKind::LBrace => {
                if depth == 0 {
                    return k + 1;
                }
                depth -= 1;
            }
            SyntaxKind::Comma | SyntaxKind::Eq | SyntaxKind::Semi if depth == 0 => {
                return k + 1;
            }
            _ => {}
        }
        if k == 0 {
            return 0;
        }
        k -= 1;
    }
}

/// The last token of the chain of calls `.name(..)` that goes on after
/// `tokens[last]`: a `.at(..)` after the key is the bundle's too.
fn chain_end(tokens: &[Token], mut last: usize) -> usize {
    while last + 3 < tokens.len()
        && tokens[last + 1].kind == SyntaxKind::Dot
        && tokens[last + 3].kind == SyntaxKind::LParen
        && let Some(close) = closing(tokens, last + 3)
    {
        last = close;
    }
    last
}

/// The tokens `first..=last` of the bundle keyed `key`.
fn keyed_bundle(
    source: &str,
    tokens: &[Token],
    key: &str,
) -> Result<(usize, usize), SceneEditError> {
    let quoted = format!("\"{key}\"");
    let named: Vec<usize> = (0..tokens.len().saturating_sub(5))
        .filter(|&i| {
            text(source, &tokens[i]) == "SceneKey"
                && tokens[i + 1].kind == SyntaxKind::ColonColon
                && text(source, &tokens[i + 2]) == "new"
                && tokens[i + 3].kind == SyntaxKind::LParen
                && text(source, &tokens[i + 4]) == quoted
                && tokens[i + 5].kind == SyntaxKind::RParen
        })
        .collect();
    let at = match named[..] {
        [] => return Err(SceneEditError::NoKey(key.into())),
        [at] => at,
        _ => return Err(SceneEditError::Ambiguous(key.into())),
    };
    let not = || SceneEditError::NotAnEntity(key.into());
    let open = enclosing(tokens, at).ok_or_else(not)?;
    let call = open.checked_sub(1).ok_or_else(not)?;
    let dotted = call >= 1 && tokens[call - 1].kind == SyntaxKind::Dot;
    match (text(source, &tokens[call]), dotted) {
        ("key", true) => {
            let close = closing(tokens, open).ok_or_else(not)?;
            Ok((expression_start(tokens, call - 1), chain_end(tokens, close)))
        }
        ("entity", true) => {
            // Its first argument: up to the comma at its own depth.
            let close = closing(tokens, open).ok_or_else(not)?;
            let mut depth = 0usize;
            for (k, t) in tokens.iter().enumerate().take(close).skip(open + 1) {
                match t.kind {
                    SyntaxKind::LParen | SyntaxKind::LBracket | SyntaxKind::LBrace => depth += 1,
                    SyntaxKind::RParen | SyntaxKind::RBracket | SyntaxKind::RBrace => depth -= 1,
                    SyntaxKind::Comma if depth == 0 => {
                        return if k > open + 1 && at > k {
                            Ok((open + 1, k - 1))
                        } else {
                            Err(not())
                        };
                    }
                    _ => {}
                }
            }
            Err(not())
        }
        _ => Err(not()),
    }
}

/// `source` with the entity keyed `key` placed as `transform` holds: its
/// chain's `.at(..)` argument rewritten, or `.at(..)` added at the chain's
/// end, and its `.turn(..)` and `.scale(..)` calls replaced by one each
/// (none for no turn, or a scale of 1). Every byte outside those calls is
/// kept.
pub fn place_keyed(
    source: &str,
    key: &str,
    transform: Transform,
) -> Result<String, SceneEditError> {
    let Transform { at, rot, scale } = transform;
    let tokens = significant(source);
    let (first, last) = keyed_bundle(source, &tokens, key)?;
    // The chain's own calls: `.name(` at the bundle's depth.
    let mut at_call: Option<(usize, usize)> = None;
    let mut turns: Vec<(usize, usize)> = Vec::new();
    let mut depth = 0usize;
    let mut k = first;
    while k <= last {
        match tokens[k].kind {
            SyntaxKind::LParen | SyntaxKind::LBracket | SyntaxKind::LBrace => depth += 1,
            SyntaxKind::RParen | SyntaxKind::RBracket | SyntaxKind::RBrace => {
                depth = depth.saturating_sub(1)
            }
            SyntaxKind::Dot if depth == 0 && k + 2 <= last => {
                let name = text(source, &tokens[k + 1]);
                if tokens[k + 2].kind == SyntaxKind::LParen
                    && let Some(close) = closing(&tokens, k + 2)
                {
                    match name {
                        "at" if at_call.is_none() => at_call = Some((k + 2, close)),
                        "turn" | "scale" => turns.push((k, close)),
                        _ => {}
                    }
                    k = close + 1;
                    continue;
                }
            }
            _ => {}
        }
        k += 1;
    }
    // Byte edits: a range and what replaces it.
    let mut edits: Vec<(usize, usize, String)> = Vec::new();
    let mut turn = axis_angle(rot)
        .map(|(axis, degrees)| format!(".turn({}, {})", vector(axis), literal(degrees)))
        .unwrap_or_default();
    if scale.is_finite() && scale.to_bits() != 1.0f32.to_bits() {
        turn += &format!(".scale({})", literal(scale));
    }
    match at_call {
        Some((open, close)) => {
            edits.push((end(&tokens[open]), start(&tokens[close]), vector(at)));
            if !turn.is_empty() {
                let after = end(&tokens[close]);
                edits.push((after, after, turn));
            }
        }
        None => {
            let after = end(&tokens[last]);
            edits.push((after, after, format!(".at({}){turn}", vector(at))));
        }
    }
    for (dot, close) in turns {
        edits.push((start(&tokens[dot]), end(&tokens[close]), String::new()));
    }
    edits.sort_by(|a, b| b.0.cmp(&a.0).then(b.1.cmp(&a.1)));
    let mut out = source.to_owned();
    for (from, to, with) in edits {
        out.replace_range(from..to, &with);
    }
    Ok(out)
}

/// Where the scene `const scene: Scene = ..;` ends: after its last token
/// before the `;`.
fn scene_end(source: &str, tokens: &[Token], scene: &str) -> Option<usize> {
    let declared = (0..tokens.len().saturating_sub(4)).find(|&i| {
        text(source, &tokens[i]) == "const"
            && text(source, &tokens[i + 1]) == scene
            && tokens[i + 2].kind == SyntaxKind::Colon
            && text(source, &tokens[i + 3]) == "Scene"
    })?;
    let mut depth = 0usize;
    let semi = tokens[declared..]
        .iter()
        .position(|t| match t.kind {
            SyntaxKind::LParen | SyntaxKind::LBracket | SyntaxKind::LBrace => {
                depth += 1;
                false
            }
            SyntaxKind::RParen | SyntaxKind::RBracket | SyntaxKind::RBrace => {
                depth = depth.saturating_sub(1);
                false
            }
            SyntaxKind::Semi => depth == 0,
            _ => false,
        })
        .map(|k| declared + k)?;
    Some(end(&tokens[semi - 1]))
}

/// `source` with `call` (a builder call, `.prefab(..)` say) on a line of
/// its own at the end of the scene `scene`'s chain, the rest kept.
fn append(source: &str, scene: &str, call: &str) -> Result<String, SceneEditError> {
    let tokens = significant(source);
    let after =
        scene_end(source, &tokens, scene).ok_or_else(|| SceneEditError::NoScene(scene.into()))?;
    let mut out = source.to_owned();
    out.insert_str(after, &format!("\n    {call}"));
    Ok(out)
}

/// `source` with an instance of `prefab` (a `Prefab` variant's name) placed
/// at `at` in the scene `const scene: Scene = ..;`: a `.prefab(..)` call on
/// a line of its own at the chain's end, the rest of the source kept.
pub fn add_prefab(
    source: &str,
    scene: &str,
    prefab: &str,
    at: Vec3,
) -> Result<String, SceneEditError> {
    append(
        source,
        scene,
        &format!(".prefab(Prefab::{prefab}, {})", vector(at)),
    )
}

/// `source` with a dab of `prefab` strewn in the scene `scene`: a
/// `.scatter(..)` call at its chain's end.
pub fn add_scatter(
    source: &str,
    scene: &str,
    prefab: &str,
    dab: &ScatterDab,
) -> Result<String, SceneEditError> {
    append(
        source,
        scene,
        &format!(
            ".scatter(Prefab::{prefab}, {}, {}, {}, {}, {})",
            vector(dab.centre),
            vector(Vec3::new(dab.size, 0.0, dab.size)),
            dab.count,
            dab.seed,
            literal(dab.reach)
        ),
    )
}

/// `source` with a stroke of the sculpting brush over the terrains of the
/// scene `scene`: a `.sculpt(..)` call at its chain's end raising the ground
/// within `radius` of `at` by up to `height` (lowering it, below zero).
pub fn add_sculpt(
    source: &str,
    scene: &str,
    at: Vec3,
    radius: f32,
    height: f32,
) -> Result<String, SceneEditError> {
    append(
        source,
        scene,
        &format!(
            ".sculpt({}, {}, {})",
            vector(Vec3::new(at.x, 0.0, at.z)),
            literal(radius),
            literal(height)
        ),
    )
}

/// The one scene of `source` that adds a terrain, the scene a brush over
/// the ground writes to: `None` when no scene, or more than one, does.
pub fn terrain_scene(source: &str) -> Option<String> {
    let tokens = significant(source);
    let mut found = None;
    for i in 0..tokens.len().saturating_sub(4) {
        if !(text(source, &tokens[i]) == "const"
            && tokens[i + 2].kind == SyntaxKind::Colon
            && text(source, &tokens[i + 3]) == "Scene")
        {
            continue;
        }
        let name = text(source, &tokens[i + 1]);
        let Some(close) = scene_end(source, &tokens, name) else {
            continue;
        };
        let body = &source[end(&tokens[i + 3])..close];
        if significant(body).windows(3).any(|w| {
            w[0].kind == SyntaxKind::Dot
                && text(body, &w[1]) == "terrain"
                && w[2].kind == SyntaxKind::LParen
        }) {
            if found.is_some() {
                return None;
            }
            found = Some(name.to_owned());
        }
    }
    found
}

/// The name of the key whose hash is `key`, among the `SceneKey::new(..)`
/// names `source` spells.
pub fn key_name(source: &str, key: u64) -> Option<String> {
    let tokens = significant(source);
    tokens.windows(6).find_map(|w| {
        let name = text(source, &w[4]).strip_prefix('"')?.strip_suffix('"')?;
        (text(source, &w[0]) == "SceneKey"
            && w[1].kind == SyntaxKind::ColonColon
            && text(source, &w[2]) == "new"
            && w[3].kind == SyntaxKind::LParen
            && w[5].kind == SyntaxKind::RParen
            && crate::SceneKey::new(name).0 == key)
            .then(|| name.to_owned())
    })
}

/// [`place_keyed`] for the entity whose scene key hashes to `key`, as the
/// World holds it.
pub fn place_keyed_hash(
    source: &str,
    key: u64,
    transform: Transform,
) -> Result<String, SceneEditError> {
    let name = key_name(source, key).ok_or_else(|| SceneEditError::NoKey(format!("{key:#x}")))?;
    place_keyed(source, &name, transform)
}

#[cfg(test)]
mod tests {
    use super::*;

    const TOWN: &str = r#"const TOWN: Scene = Scene::new()
    .prefab(Prefab::villager, Vec3F32::new(4.0f32, 0.85f32, 2.0f32))
    // The hero, where the story starts.
    .entity(Bundle::player().at(Vec3F32::new(1.0f32, 0.9f32, 1.0f32)), SceneKey::new("hero"))
    .entity(Bundle::prefab(Prefab::monster).turn(Vec3F32::new(0.0f32, 1.0f32, 0.0f32), 45.0f32), SceneKey::new("grump"));
"#;

    #[test]
    fn a_keyed_entity_moves_where_the_scene_places_it_and_nothing_else_does() {
        let out = place_keyed(TOWN, "hero", Transform::at(Vec3::new(2.5, 0.9, -1.0))).unwrap();
        let want = TOWN.replace(
            "Vec3F32::new(1.0f32, 0.9f32, 1.0f32)",
            "Vec3F32::new(2.5f32, 0.9f32, -1.0f32)",
        );
        assert_eq!(out, want);
    }

    #[test]
    fn an_entity_without_a_place_gets_one_and_its_turns_become_one() {
        let rot = Quat::from_axis_angle(Vec3::new(0.0, 1.0, 0.0), 90f32.to_radians());
        let placed = Transform {
            rot,
            ..Transform::at(Vec3::new(6.0, 0.8, 0.0))
        };
        let out = place_keyed(TOWN, "grump", placed).unwrap();
        assert!(
            out.contains(
                ".entity(Bundle::prefab(Prefab::monster).at(Vec3F32::new(6.0f32, 0.8f32, 0.0f32))\
                 .turn(Vec3F32::new(0.0f32, 1.0f32, 0.0f32), 90.0f32), SceneKey::new(\"grump\"))"
            ),
            "{out}"
        );
        assert_eq!(out.matches(".turn(").count(), 1);
        assert!(out.contains("// The hero, where the story starts."));
        // Scaled, it gains one `.scale(..)`; scaled back, it loses it.
        let grown = place_keyed(
            &out,
            "grump",
            Transform {
                scale: 2.5,
                ..placed
            },
        )
        .unwrap();
        assert!(
            grown.contains("90.0f32).scale(2.5f32), SceneKey::new(\"grump\"))"),
            "{grown}"
        );
        let regrown = place_keyed(
            &grown,
            "grump",
            Transform {
                scale: 1.5,
                ..placed
            },
        )
        .unwrap();
        assert_eq!(regrown.matches(".scale(").count(), 1, "{regrown}");
        assert_eq!(place_keyed(&grown, "grump", placed).unwrap(), out);
    }

    #[test]
    fn a_key_in_a_chain_and_a_missing_or_doubled_key() {
        let source =
            "const S: Scene = Scene::new().entity(Bundle::player().key(SceneKey::new(\"p\")));";
        let out = place_keyed(source, "p", Transform::at(Vec3::new(1.0, 2.0, 3.0))).unwrap();
        assert_eq!(
            out,
            "const S: Scene = Scene::new().entity(Bundle::player().key(SceneKey::new(\"p\"))\
             .at(Vec3F32::new(1.0f32, 2.0f32, 3.0f32)));"
        );
        // A place after the key is the one rewritten, not shadowed by one
        // added before it.
        let after = "const S: Scene = Scene::new().entity(Bundle::player().key(SceneKey::new(\"p\"))\
                     .at(Vec3F32::new(0.0f32, 0.0f32, 0.0f32)).tag(Tag::new(\"t\")));";
        let out = place_keyed(after, "p", Transform::at(Vec3::new(1.0, 2.0, 3.0))).unwrap();
        assert_eq!(
            out,
            after.replace("0.0f32, 0.0f32, 0.0f32", "1.0f32, 2.0f32, 3.0f32"),
        );
        assert_eq!(
            place_keyed(TOWN, "nobody", Transform::at(Vec3::ZERO)),
            Err(SceneEditError::NoKey("nobody".into()))
        );
        let twice = format!("{TOWN}{TOWN}");
        assert_eq!(
            place_keyed(&twice, "hero", Transform::at(Vec3::ZERO)),
            Err(SceneEditError::Ambiguous("hero".into()))
        );
    }

    #[test]
    fn a_prefab_from_the_palette_lands_at_the_end_of_its_scene() {
        let out = add_prefab(TOWN, "TOWN", "villager", Vec3::new(3.0, 0.85, -2.0)).unwrap();
        assert_eq!(
            out,
            TOWN.replace(
                "SceneKey::new(\"grump\"));",
                "SceneKey::new(\"grump\"))\n    .prefab(Prefab::villager, Vec3F32::new(3.0f32, 0.85f32, -2.0f32));"
            )
        );
        assert_eq!(
            add_prefab(TOWN, "CITY", "villager", Vec3::ZERO),
            Err(SceneEditError::NoScene("CITY".into()))
        );
    }

    const LAND: &str = r#"const LAND: Scene = Scene::new()
    .terrain(Terrain::hills(96.0f32, 14.0f32).seed(11))
    .prefab(Prefab::villager, Vec3F32::new(4.0f32, 0.85f32, 2.0f32));
"#;

    #[test]
    fn a_brush_dabs_scatter_and_strokes_terrain_into_the_scene_with_the_ground() {
        assert_eq!(terrain_scene(LAND).as_deref(), Some("LAND"));
        assert_eq!(terrain_scene(TOWN), None, "no terrain");
        assert_eq!(
            terrain_scene(&format!("{LAND}{}", LAND.replace("LAND", "MORE"))),
            None
        );
        assert_eq!(
            terrain_scene(&format!("{TOWN}{LAND}")).as_deref(),
            Some("LAND")
        );
        let dab = ScatterDab {
            centre: Vec3::new(2.0, 0.0, -3.5),
            size: 8.0,
            count: 12,
            seed: 7,
            reach: 60.0,
        };
        let out = add_scatter(LAND, "LAND", "rock", &dab).unwrap();
        assert!(
            out.ends_with(
                "2.0f32))\n    .scatter(Prefab::rock, Vec3F32::new(2.0f32, 0.0f32, -3.5f32), \
             Vec3F32::new(8.0f32, 0.0f32, 8.0f32), 12, 7, 60.0f32);\n"
            ),
            "{out}"
        );
        let out = add_sculpt(LAND, "LAND", Vec3::new(1.0, 5.0, 2.0), 4.0, -0.5).unwrap();
        assert!(
            out.ends_with(
                "2.0f32))\n    .sculpt(Vec3F32::new(1.0f32, 0.0f32, 2.0f32), 4.0f32, -0.5f32);\n"
            ),
            "{out}"
        );
    }

    #[test]
    fn a_key_hash_finds_its_name() {
        let hero = crate::SceneKey::new("hero").0;
        assert_eq!(key_name(TOWN, hero).as_deref(), Some("hero"));
        assert_eq!(key_name(TOWN, 7), None);
        let out = place_keyed_hash(TOWN, hero, Transform::at(Vec3::new(2.5, 0.9, -1.0))).unwrap();
        assert_eq!(
            out,
            place_keyed(TOWN, "hero", Transform::at(Vec3::new(2.5, 0.9, -1.0))).unwrap()
        );
    }

    #[test]
    fn a_literal_is_short_and_always_a_float() {
        assert_eq!(literal(1.0), "1.0f32");
        assert_eq!(literal(-0.25), "-0.25f32");
        assert_eq!(literal(0.00001), "0.0f32");
        assert_eq!(literal(1.23456), "1.2346f32");
    }
}
