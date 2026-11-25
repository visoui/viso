//! A document's outline read: its bookmarks with their titles, styles and
//! destinations — explicit, named in the catalog's dictionary or its name
//! tree, or a go-to action's — resolved to a page and a place on it.

use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

use super::document::Document;
use super::interp::{apply, page_matrix};
use super::syntax::{Object, text_string};
use super::tree;
use crate::outline::{Destination, Fit, Outline};

/// How many bookmarks an outline is read to.
const MAX_ITEMS: usize = 1 << 16;

/// What resolving destinations needs: the pages by object, and the named
/// destinations once one is asked for.
struct Dests<'a> {
    doc: &'a Document,
    pages: HashMap<u32, usize>,
    named: OnceLock<HashMap<Vec<u8>, Object>>,
}

impl Document {
    /// The document's outline: its bookmarks, nested. Empty for a document
    /// with none.
    pub fn outline(&self) -> Vec<Outline> {
        let Some(catalog) = self.catalog() else {
            return Vec::new();
        };
        let Some(root) = catalog.as_dict().and_then(|c| self.lookup(c, "Outlines")) else {
            return Vec::new();
        };
        let Some(first) = root.as_dict().and_then(|r| r.get("First")).cloned() else {
            return Vec::new();
        };
        let dests = Dests {
            doc: self,
            pages: self.page_numbers(),
            named: OnceLock::new(),
        };
        let mut seen = HashSet::new();
        let mut count = 0;
        dests.level(&first, &mut seen, &mut count, 0)
    }
}

impl Dests<'_> {
    /// The items from `first` along their `Next` links, each with its kids.
    fn level(
        &self,
        first: &Object,
        seen: &mut HashSet<u32>,
        count: &mut usize,
        depth: u32,
    ) -> Vec<Outline> {
        let doc = self.doc;
        let mut out = Vec::new();
        let mut at = Some(first.clone());
        while let Some(node) = at.take() {
            if depth > 64 || *count >= MAX_ITEMS {
                break;
            }
            if let Object::Ref(r) = &node
                && !seen.insert(r.num)
            {
                break;
            }
            let item = doc.resolve(&node);
            let Some(d) = item.as_dict() else { break };
            *count += 1;
            let title = doc
                .lookup(d, "Title")
                .and_then(|t| t.as_str().map(text_string))
                .unwrap_or_default();
            let dest = match doc.lookup(d, "Dest") {
                Some(dest) => self.resolve(&dest, 0),
                None => doc.lookup(d, "A").and_then(|a| {
                    let a = a.as_dict()?;
                    if a.name("S") != Some("GoTo") {
                        return None;
                    }
                    let to = doc.lookup(a, "D")?;
                    self.resolve(&to, 0)
                }),
            };
            let color = doc.lookup(d, "C").and_then(|c| {
                let c = c.as_array()?;
                (c.len() == 3).then(|| {
                    let v = |i: usize| doc.num(&c[i]).unwrap_or(0.0) as f32;
                    [v(0), v(1), v(2)]
                })
            });
            let flags = doc.lookup(d, "F").and_then(|f| f.as_i64()).unwrap_or(0);
            let count_open = doc.lookup(d, "Count").and_then(|c| c.as_i64()).unwrap_or(0);
            let children = match d.get("First") {
                Some(kid) => self.level(kid, seen, count, depth + 1),
                None => Vec::new(),
            };
            out.push(Outline {
                title,
                dest,
                color,
                italic: flags & 1 != 0,
                bold: flags & 2 != 0,
                open: count_open > 0 && !children.is_empty(),
                children,
            });
            at = d.get("Next").cloned();
        }
        out
    }

    /// The destination `dest` is or names.
    fn resolve(&self, dest: &Object, depth: u32) -> Option<Destination> {
        if depth > 4 {
            return None;
        }
        let doc = self.doc;
        let dest = doc.resolve(dest);
        match &*dest {
            Object::Array(a) => self.explicit(a),
            Object::Dict(d) => {
                let to = doc.lookup(d, "D")?;
                self.resolve(&to, depth + 1)
            }
            Object::Name(n) => {
                let named = self.named().get(n.as_str().as_bytes())?;
                self.resolve(named, depth + 1)
            }
            Object::Str(s) => {
                let named = self.named().get(s.as_slice())?;
                self.resolve(named, depth + 1)
            }
            _ => None,
        }
    }

    /// The named destinations: the catalog's dictionary of them, and its
    /// name tree's.
    fn named(&self) -> &HashMap<Vec<u8>, Object> {
        self.named.get_or_init(|| {
            let doc = self.doc;
            let mut out = HashMap::new();
            let Some(catalog) = doc.catalog() else {
                return out;
            };
            let Some(catalog) = catalog.as_dict() else {
                return out;
            };
            if let Some(dests) = doc.lookup(catalog, "Dests")
                && let Some(dests) = dests.as_dict()
            {
                for (k, v) in dests.iter() {
                    out.insert(k.as_bytes().to_vec(), v.clone());
                }
            }
            if let Some(names) = doc.lookup(catalog, "Names")
                && let Some(root) = names.as_dict().and_then(|n| n.get("Dests"))
            {
                for (k, v) in tree::names(doc, root) {
                    out.entry(k).or_insert(v);
                }
            }
            out
        })
    }

    /// An explicit destination: a page, the fit's name and its numbers.
    fn explicit(&self, a: &[Object]) -> Option<Destination> {
        let doc = self.doc;
        let page = match a.first()? {
            Object::Ref(r) => *self.pages.get(&r.num)?,
            // A page's index, as a remote destination gives it.
            Object::Int(i) => usize::try_from(*i).ok()?,
            _ => return None,
        };
        let node = doc.pages.get(page)?;
        let (m, _) = page_matrix(node);
        let turned = matches!(node.rotate, 90 | 270);
        let arg = |i: usize| a.get(i).and_then(|o| doc.num(o)).map(|v| v as f32);
        let [x0, _, _, y1] = node.crop;
        // A user-space point in page space, an unset coordinate at the
        // crop box's top-left.
        let at = |x: Option<f32>, y: Option<f32>| apply(&m, x.unwrap_or(x0), y.unwrap_or(y1));
        let left_top = |left: Option<f32>, top: Option<f32>| {
            let p = at(left, top);
            if turned {
                (top.map(|_| p.x), left.map(|_| p.y))
            } else {
                (left.map(|_| p.x), top.map(|_| p.y))
            }
        };
        let fit = match a.get(1).and_then(Object::as_name).unwrap_or("XYZ") {
            "XYZ" => {
                let (left, top) = left_top(arg(2), arg(3));
                Fit::Xyz {
                    left,
                    top,
                    zoom: arg(4).filter(|z| *z > 0.0),
                }
            }
            "Fit" => Fit::Page,
            "FitB" => Fit::Bounds,
            "FitH" => Fit::Width {
                top: left_top(None, arg(2)).1,
            },
            "FitBH" => Fit::BoundsWidth {
                top: left_top(None, arg(2)).1,
            },
            "FitV" => Fit::Height {
                left: left_top(arg(2), None).0,
            },
            "FitBV" => Fit::BoundsHeight {
                left: left_top(arg(2), None).0,
            },
            "FitR" => {
                let (l, b, r, t) = (arg(2)?, arg(3)?, arg(4)?, arg(5)?);
                let (p, q) = (apply(&m, l, b), apply(&m, r, t));
                Fit::Rect(viso::render::Rect::new(
                    p.x.min(q.x),
                    p.y.min(q.y),
                    (p.x - q.x).abs(),
                    (p.y - q.y).abs(),
                ))
            }
            _ => Fit::Page,
        };
        Some(Destination { page, fit })
    }
}
