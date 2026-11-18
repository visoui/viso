//! A language's reserved words — keywords, the names of values and of
//! types — looked up by a perfect hash built once per language: one hash of
//! the name and at most one comparison, whatever the table's size, and a
//! name whose length no word has is turned away before it is hashed.

use crate::highlight::TokenKind;

/// The words of a language and what kind each is.
pub(crate) struct Words {
    /// Each word with its kind, in slot order's words' order.
    list: Vec<(&'static [u8], TokenKind)>,
    /// A bucket's displacement: how its words' slots are found.
    disp: Vec<u32>,
    /// Each slot's word, or `u16::MAX`.
    slots: Vec<u16>,
    /// The bit of every length a word has, for lengths under 64.
    lens: u64,
    /// Whether case is ignored: the words are kept in lowercase.
    fold: bool,
}

/// FNV-1a over `bytes`, lowercased when `fold`.
#[inline]
fn hash(bytes: &[u8], fold: bool) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    let lower = if fold { 0x20 } else { 0 };
    for &b in bytes {
        let b = if b.is_ascii_uppercase() { b | lower } else { b };
        h = (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3);
    }
    h ^ (h >> 32)
}

/// The slot hash `h` goes to with displacement `d`, of `mask + 1`.
#[inline]
fn slot(h: u64, d: u32, mask: usize) -> usize {
    let x =
        (h ^ u64::from(d).wrapping_mul(0x9e37_79b9_7f4a_7c15)).wrapping_mul(0xff51_afd7_ed55_8ccd);
    ((x ^ (x >> 31)) as usize) & mask
}

impl Words {
    /// The table of `groups`, each a list of words and their kind; a word
    /// in two groups is the first's. With `fold` case is ignored.
    pub fn new(groups: &[(&'static [&'static str], TokenKind)], fold: bool) -> Words {
        let mut list: Vec<(&'static [u8], TokenKind)> = Vec::new();
        for (words, kind) in groups {
            for w in words.iter() {
                let w = w.as_bytes();
                let same = |x: &[u8]| {
                    if fold {
                        x.eq_ignore_ascii_case(w)
                    } else {
                        x == w
                    }
                };
                if !list.iter().any(|(x, _)| same(x)) {
                    list.push((w, *kind));
                }
            }
        }
        let n = list.len().max(1);
        let size = (n * 2).next_power_of_two().max(8);
        let mask = size - 1;
        let buckets = n.div_ceil(4).next_power_of_two();
        let hashes: Vec<u64> = list.iter().map(|(w, _)| hash(w, fold)).collect();
        let mut by_bucket: Vec<Vec<usize>> = vec![Vec::new(); buckets];
        for (i, h) in hashes.iter().enumerate() {
            by_bucket[(h >> 40) as usize & (buckets - 1)].push(i);
        }
        let mut order: Vec<usize> = (0..buckets).collect();
        order.sort_by_key(|&b| std::cmp::Reverse(by_bucket[b].len()));
        let mut slots = vec![u16::MAX; size];
        let mut disp = vec![0u32; buckets];
        let mut taken: Vec<usize> = Vec::new();
        for b in order {
            let members = &by_bucket[b];
            if members.is_empty() {
                continue;
            }
            // The first displacement that puts every word of the bucket in
            // a free slot of its own.
            'search: for d in 0u32.. {
                taken.clear();
                for &i in members {
                    let s = slot(hashes[i], d, mask);
                    if slots[s] != u16::MAX || taken.contains(&s) {
                        continue 'search;
                    }
                    taken.push(s);
                }
                for (&i, &s) in members.iter().zip(&taken) {
                    slots[s] = i as u16;
                }
                disp[b] = d;
                break;
            }
        }
        let lens = list
            .iter()
            .filter(|(w, _)| w.len() < 64)
            .fold(0u64, |m, (w, _)| m | (1 << w.len()));
        Words {
            list,
            disp,
            slots,
            lens,
            fold,
        }
    }

    /// The kind of word `name` is, if it is one.
    #[inline]
    pub fn get(&self, name: &[u8]) -> Option<TokenKind> {
        if name.len() >= 64 || self.lens & (1 << name.len()) == 0 {
            return None;
        }
        let h = hash(name, self.fold);
        let d = self.disp[(h >> 40) as usize & (self.disp.len() - 1)];
        let i = self.slots[slot(h, d, self.slots.len() - 1)];
        let (w, kind) = self.list.get(i as usize)?;
        let same = if self.fold {
            w.eq_ignore_ascii_case(name)
        } else {
            *w == name
        };
        same.then_some(*kind)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_word_is_found_and_no_other() {
        let kw: &[&str] = &[
            "as", "async", "await", "break", "const", "continue", "crate", "dyn", "else", "enum",
            "extern", "fn", "for", "if", "impl", "in", "let", "loop", "match", "mod", "move",
            "mut", "pub", "ref", "return", "static", "struct", "super", "trait", "type", "unsafe",
            "use", "where", "while", "yield",
        ];
        let words = Words::new(
            &[
                (kw, TokenKind::Keyword),
                (&["true", "false"], TokenKind::Builtin),
            ],
            false,
        );
        for w in kw {
            assert_eq!(words.get(w.as_bytes()), Some(TokenKind::Keyword), "{w}");
        }
        assert_eq!(words.get(b"true"), Some(TokenKind::Builtin));
        for w in ["x", "foo", "Fn", "lets", "matc", "structs", "", "t"] {
            assert_eq!(words.get(w.as_bytes()), None, "{w}");
        }
        let sql = Words::new(&[(&["select", "from"], TokenKind::Keyword)], true);
        assert_eq!(sql.get(b"SELECT"), Some(TokenKind::Keyword));
        assert_eq!(sql.get(b"From"), Some(TokenKind::Keyword));
        assert_eq!(sql.get(b"form"), None);
    }
}
