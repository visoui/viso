//! A PDF file opened: its cross-reference (tables, streams and the hybrid of
//! both, each revision over the one before), its objects resolved on demand
//! and kept, and its page tree with what pages inherit. A file whose
//! cross-reference is missing or wrong is recovered by scanning it for its
//! objects.

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::sync::{Arc, Mutex};

use super::crypt::Crypt;
use super::filter::{self, Decoded};
use super::syntax::{Dict, Lexer, Object, Ref, Stream, StreamData, Token};

/// Why a file could not be opened.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReadError {
    /// It is not a PDF file.
    NotPdf,
    /// It has no page tree, even recovered.
    NoPages,
    /// It is encrypted with a password it was not opened with.
    Password,
    /// It is encrypted in a way this reader does not decrypt.
    Encryption,
}

impl std::fmt::Display for ReadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            ReadError::NotPdf => "not a PDF file",
            ReadError::NoPages => "the document has no pages",
            ReadError::Password => "the document needs a password",
            ReadError::Encryption => "the document's encryption is not supported",
        })
    }
}

impl std::error::Error for ReadError {}

/// The most objects a file may number.
const MAX_OBJECTS: usize = 8 << 20;

/// Where an object lies.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Entry {
    Free,
    /// At this offset of the file.
    At(usize),
    /// The `index`th object of object stream `stream`.
    InStream {
        stream: u32,
        index: u32,
    },
}

/// An object, borrowed where it was direct or shared where it was resolved.
pub enum Val<'a> {
    Direct(&'a Object),
    Shared(Arc<Object>),
}

impl std::ops::Deref for Val<'_> {
    type Target = Object;

    fn deref(&self) -> &Object {
        match self {
            Val::Direct(o) => o,
            Val::Shared(o) => o,
        }
    }
}

/// A page's place in the tree and what it inherits.
#[derive(Debug, Clone)]
pub(crate) struct PageNode {
    /// Its object's number, where it is an indirect object.
    pub num: Option<u32>,
    pub dict: Arc<Object>,
    pub crop: [f32; 4],
    pub rotate: i32,
    pub resources: Option<Object>,
}

/// A PDF document, opened. Its objects are read when first asked for and
/// kept; it is `Send` and `Sync`, so pages may be read off the UI thread.
pub struct Document {
    data: Arc<[u8]>,
    /// Each object's place, `None` where no section set it.
    xref: Vec<Option<Entry>>,
    trailer: Dict,
    objects: Mutex<HashMap<u32, Arc<Object>>>,
    /// Each object stream's members, by number: where each starts.
    streams: Mutex<HashMap<u32, Arc<ObjectStream>>>,
    crypt: Option<Crypt>,
    pub(crate) pages: Vec<PageNode>,
    pub(crate) cache: super::Caches,
    pub(crate) substitutes: super::Substitutes,
}

/// An object stream decoded: its bytes and where each member starts.
struct ObjectStream {
    bytes: Vec<u8>,
    members: Vec<(u32, usize)>,
}

impl Document {
    /// Open the PDF file `data`, with an empty user password.
    pub fn parse(data: impl Into<Arc<[u8]>>) -> Result<Document, ReadError> {
        Document::parse_with_password(data, b"")
    }

    /// Open the PDF file `data`, decrypting it with `password` if it is
    /// encrypted.
    pub fn parse_with_password(
        data: impl Into<Arc<[u8]>>,
        password: &[u8],
    ) -> Result<Document, ReadError> {
        let data: Arc<[u8]> = data.into();
        let head = &data[..data.len().min(1024)];
        if find(head, b"%PDF-").is_none() {
            return Err(ReadError::NotPdf);
        }
        let mut doc = Document {
            data,
            xref: Vec::new(),
            trailer: Dict::default(),
            objects: Mutex::new(HashMap::new()),
            streams: Mutex::new(HashMap::new()),
            crypt: None,
            pages: Vec::new(),
            cache: super::Caches::default(),
            substitutes: super::Substitutes::system(),
        };
        let read = doc.read_xref();
        if !read || doc.catalog().is_none() {
            doc.recover();
        }
        doc.open_crypt(password)?;
        doc.pages = doc.page_tree();
        if doc.pages.is_empty() {
            // A tree the xref leads astray: scan for it once more.
            if read {
                doc.objects.lock().unwrap().clear();
                doc.recover();
                doc.pages = doc.page_tree();
            }
            if doc.pages.is_empty() {
                return Err(ReadError::NoPages);
            }
        }
        Ok(doc)
    }

    /// The trailer dictionary.
    pub(crate) fn trailer(&self) -> &Dict {
        &self.trailer
    }

    /// The document catalog.
    pub(crate) fn catalog(&self) -> Option<Arc<Object>> {
        let root = self.trailer.get("Root")?.as_ref()?;
        let catalog = self.get(root);
        catalog.as_dict().is_some().then_some(catalog)
    }

    fn open_crypt(&mut self, password: &[u8]) -> Result<(), ReadError> {
        let Some(encrypt) = self.trailer.get("Encrypt").cloned() else {
            return Ok(());
        };
        let encrypt = self.resolve(&encrypt);
        let Some(dict) = encrypt.as_dict() else {
            return Ok(());
        };
        let id = self
            .trailer
            .get("ID")
            .and_then(Object::as_array)
            .and_then(|a| a.first())
            .and_then(Object::as_str)
            .unwrap_or_default()
            .to_vec();
        let crypt = Crypt::open(dict, &id, password)?;
        // The encryption dictionary's own strings are not encrypted, and
        // what was read before is read again decrypted.
        self.crypt = Some(crypt);
        self.objects.lock().unwrap().clear();
        self.streams.lock().unwrap().clear();
        Ok(())
    }

    /// The object `r` names, `Null` for one that is missing.
    pub fn get(&self, r: Ref) -> Arc<Object> {
        if let Some(o) = self.objects.lock().unwrap().get(&r.num) {
            return Arc::clone(o);
        }
        let object = Arc::new(self.load(r.num, 0).unwrap_or(Object::Null));
        self.objects
            .lock()
            .unwrap()
            .insert(r.num, Arc::clone(&object));
        object
    }

    /// `o`, or the object it refers to.
    pub fn resolve<'a>(&self, o: &'a Object) -> Val<'a> {
        match o {
            Object::Ref(r) => Val::Shared(self.get(*r)),
            other => Val::Direct(other),
        }
    }

    /// The entry `key` of `dict`, resolved.
    pub fn lookup<'a>(&self, dict: &'a Dict, key: &str) -> Option<Val<'a>> {
        let v = self.resolve(dict.get(key)?);
        (!matches!(*v, Object::Null)).then_some(v)
    }

    /// A number, resolved.
    pub fn num(&self, o: &Object) -> Option<f64> {
        self.resolve(o).as_f64()
    }

    /// A stream's bytes decoded through its filters.
    pub fn decode(&self, stream: &Stream) -> Decoded {
        filter::decode(&self.raw(stream), &stream.dict)
    }

    /// A stream's bytes as stored, decrypted.
    pub(crate) fn raw(&self, stream: &Stream) -> std::borrow::Cow<'_, [u8]> {
        match &stream.data {
            StreamData::File(range) => {
                let bytes =
                    &self.data[range.start.min(self.data.len())..range.end.min(self.data.len())];
                std::borrow::Cow::Borrowed(bytes)
            }
            StreamData::Owned(bytes) => std::borrow::Cow::Owned(bytes.to_vec()),
        }
    }

    /// Read object `num` from where the xref puts it.
    fn load(&self, num: u32, depth: u32) -> Option<Object> {
        match self.xref.get(num as usize).copied().flatten()? {
            Entry::Free => None,
            Entry::At(offset) => {
                let (r, o) = self.object_at(offset, depth)?;
                (r.num == num).then_some(o).or_else(|| {
                    // An offset a little off: find the object near it.
                    let near = self.find_object(num, offset)?;
                    self.object_at(near, depth).map(|(_, o)| o)
                })
            }
            Entry::InStream { stream, index } => {
                let s = self.object_stream(stream, depth)?;
                let &(member, at) = s
                    .members
                    .get(index as usize)
                    .filter(|(m, _)| *m == num)
                    .or_else(|| s.members.iter().find(|(m, _)| *m == num))?;
                debug_assert_eq!(member, num);
                Lexer::new(&s.bytes, at).object()
            }
        }
    }

    fn find_object(&self, num: u32, around: usize) -> Option<usize> {
        let from = around.saturating_sub(1024);
        let to = (around + 1024).min(self.data.len());
        let head = format!("{num} ");
        let window = &self.data[from..to];
        let mut at = 0;
        while let Some(i) = find(&window[at..], head.as_bytes()) {
            let pos = from + at + i;
            if (pos == 0 || !self.data[pos - 1].is_ascii_digit())
                && let Some((r, _)) = self.header_at(pos)
                && r.num == num
            {
                return Some(pos);
            }
            at += i + 1;
        }
        None
    }

    /// `n g obj` at `pos`: the reference and where the object starts.
    fn header_at(&self, pos: usize) -> Option<(Ref, usize)> {
        let mut lex = Lexer::new(&self.data, pos);
        let Some(Token::Object(Object::Int(num))) = lex.token() else {
            return None;
        };
        let Some(Token::Object(Object::Int(g))) = lex.token() else {
            return None;
        };
        let Some(Token::Keyword(b"obj")) = lex.token() else {
            return None;
        };
        Some((
            Ref {
                num: u32::try_from(num).ok()?,
                generation: u16::try_from(g).ok()?,
            },
            lex.pos,
        ))
    }

    /// The indirect object at `offset`, a stream's data placed.
    fn object_at(&self, offset: usize, depth: u32) -> Option<(Ref, Object)> {
        let (r, start) = self.header_at(offset)?;
        let mut lex = Lexer::new(&self.data, start);
        let object = lex.object()?;
        let object = match (object, lex.token()) {
            (Object::Dict(dict), Some(Token::Keyword(b"stream"))) => {
                // The data starts after the end of line.
                let mut at = lex.pos;
                if self.data.get(at) == Some(&b'\r') {
                    at += 1;
                }
                if self.data.get(at) == Some(&b'\n') {
                    at += 1;
                }
                let range = self.stream_range(&dict, at, depth);
                Object::Stream(Stream {
                    dict,
                    data: StreamData::File(range),
                })
            }
            (o, _) => o,
        };
        Some((r, self.decrypt_object(object, r)))
    }

    /// Where a stream starting at `at` ends: its `Length` where that lands
    /// on `endstream`, else the `endstream` found.
    fn stream_range(&self, dict: &Dict, at: usize, depth: u32) -> Range<usize> {
        let length = match dict.get("Length") {
            Some(Object::Int(n)) => usize::try_from(*n).ok(),
            Some(Object::Ref(r)) if depth < 4 => match self.objects.lock().unwrap().get(&r.num) {
                Some(o) => o.as_i64().and_then(|n| usize::try_from(n).ok()),
                None => self
                    .load(r.num, depth + 1)
                    .and_then(|o| o.as_i64())
                    .and_then(|n| usize::try_from(n).ok()),
            },
            _ => None,
        };
        if let Some(len) = length {
            let end = at.saturating_add(len);
            if end <= self.data.len() {
                let mut lex = Lexer::new(&self.data, end);
                lex.skip_white();
                if self.data[lex.pos.min(self.data.len())..].starts_with(b"endstream") {
                    return at..end;
                }
            }
        }
        let rest = &self.data[at.min(self.data.len())..];
        let mut end = at + find(rest, b"endstream").unwrap_or(rest.len());
        // The end of line before `endstream` is not the data's.
        if end > at && self.data[end - 1] == b'\n' {
            end -= 1;
        }
        if end > at && self.data[end - 1] == b'\r' {
            end -= 1;
        }
        at..end
    }

    /// `object` decrypted, its strings and a stream's bytes, if the
    /// document is encrypted.
    fn decrypt_object(&self, object: Object, r: Ref) -> Object {
        let Some(crypt) = &self.crypt else {
            return object;
        };
        match object {
            Object::Stream(Stream { dict, data }) => {
                let dict = match crypt.object(Object::Dict(dict), r) {
                    Object::Dict(d) => d,
                    _ => unreachable!("a dictionary decrypts to one"),
                };
                if dict.name("Type") == Some("XRef") {
                    return Object::Stream(Stream { dict, data });
                }
                let stored = Stream {
                    dict: Dict::default(),
                    data,
                };
                let bytes = crypt.stream(&self.raw(&stored), r, &dict);
                Object::Stream(Stream {
                    dict,
                    data: StreamData::Owned(bytes.into()),
                })
            }
            other => crypt.object(other, r),
        }
    }

    fn object_stream(&self, num: u32, depth: u32) -> Option<Arc<ObjectStream>> {
        if let Some(s) = self.streams.lock().unwrap().get(&num) {
            return Some(Arc::clone(s));
        }
        if depth > 4 {
            return None;
        }
        let object = match self.xref.get(num as usize).copied().flatten()? {
            Entry::At(offset) => self.object_at(offset, depth + 1)?.1,
            _ => return None,
        };
        let stream = object.as_stream()?;
        let bytes = self.decode(stream).bytes;
        let n = stream.dict.int("N").unwrap_or(0).max(0) as usize;
        let first = stream.dict.int("First").unwrap_or(0).max(0) as usize;
        let mut lex = Lexer::new(&bytes, 0);
        let mut members = Vec::with_capacity(n.min(65536));
        for _ in 0..n {
            let (Some(Object::Int(m)), Some(Object::Int(off))) = (lex.object(), lex.object())
            else {
                break;
            };
            members.push((m as u32, first + off.max(0) as usize));
        }
        let s = Arc::new(ObjectStream { bytes, members });
        self.streams.lock().unwrap().insert(num, Arc::clone(&s));
        Some(s)
    }

    /// Read the cross-reference from `startxref` back through each `Prev`.
    /// `false` where it is missing or broken.
    fn read_xref(&mut self) -> bool {
        let tail = self.data.len().saturating_sub(4096);
        let Some(at) = rfind(&self.data[tail..], b"startxref") else {
            return false;
        };
        let mut lex = Lexer::new(&self.data, tail + at + 9);
        let Some(Object::Int(mut offset)) = lex.object() else {
            return false;
        };
        let mut seen = HashSet::new();
        let mut first = true;
        while offset >= 0 && seen.insert(offset) {
            let Some(trailer) = self.xref_section(offset as usize) else {
                return !first;
            };
            if first {
                self.trailer = trailer.clone();
                first = false;
            }
            // A hybrid file's stream of compressed entries.
            if let Some(stm) = trailer.int("XRefStm")
                && seen.insert(stm)
            {
                self.xref_section(stm as usize);
            }
            match trailer.int("Prev") {
                Some(prev) => offset = prev,
                None => break,
            }
        }
        !self.xref.is_empty()
    }

    /// Read the section at `offset` into the entries not yet set: a table or
    /// a stream. Its trailer dictionary.
    fn xref_section(&mut self, offset: usize) -> Option<Dict> {
        let data = Arc::clone(&self.data);
        let mut lex = Lexer::new(&data, offset);
        lex.skip_white();
        if data[lex.pos.min(data.len())..].starts_with(b"xref") {
            lex.pos += 4;
            return self.xref_table(lex);
        }
        let (_, object) = self.object_at(lex.pos, 4)?;
        let stream = object.as_stream()?;
        self.xref_stream(stream);
        Some(stream.dict.clone())
    }

    /// Set object `num`'s place unless a newer section set it.
    fn set(&mut self, num: u32, entry: Entry) {
        let i = num as usize;
        if i > MAX_OBJECTS {
            return;
        }
        if self.xref.len() <= i {
            self.xref.resize(i + 1, None);
        }
        self.xref[i].get_or_insert(entry);
    }

    /// Set object `num`'s place over any other.
    fn force(&mut self, num: u32, entry: Entry) {
        let i = num as usize;
        if i > MAX_OBJECTS {
            return;
        }
        if self.xref.len() <= i {
            self.xref.resize(i + 1, None);
        }
        self.xref[i] = Some(entry);
    }

    fn xref_table(&mut self, mut lex: Lexer<'_>) -> Option<Dict> {
        loop {
            lex.skip_white();
            if self.data[lex.pos.min(self.data.len())..].starts_with(b"trailer") {
                lex.pos += 7;
                let Some(Object::Dict(trailer)) = lex.object() else {
                    return None;
                };
                return Some(trailer);
            }
            let (Some(Object::Int(start)), Some(Object::Int(count))) = (lex.object(), lex.object())
            else {
                return None;
            };
            for i in 0..count.max(0) {
                lex.skip_white();
                let (
                    Some(Token::Object(Object::Int(off))),
                    Some(Token::Object(Object::Int(_gen))),
                    Some(Token::Keyword(kind)),
                ) = (lex.token(), lex.token(), lex.token())
                else {
                    return None;
                };
                let num = (start + i) as u32;
                let entry = match kind {
                    b"n" if off > 0 => Entry::At(off as usize),
                    _ => Entry::Free,
                };
                self.set(num, entry);
            }
        }
    }

    fn xref_stream(&mut self, stream: &Stream) {
        let bytes = filter::decode(&self.raw(stream), &stream.dict).bytes;
        let dict = &stream.dict;
        let w: Vec<usize> = dict
            .get("W")
            .and_then(Object::as_array)
            .map(|a| {
                a.iter()
                    .map(|o| o.as_i64().unwrap_or(0).clamp(0, 8) as usize)
                    .collect()
            })
            .unwrap_or_default();
        if w.len() < 3 {
            return;
        }
        let size = dict.int("Size").unwrap_or(0).max(0);
        let index: Vec<i64> = dict
            .get("Index")
            .and_then(Object::as_array)
            .map(|a| a.iter().filter_map(Object::as_i64).collect())
            .unwrap_or_else(|| vec![0, size]);
        let row = w[0] + w[1] + w[2];
        if row == 0 {
            return;
        }
        let field = |bytes: &[u8]| bytes.iter().fold(0u64, |v, &b| v << 8 | u64::from(b));
        let mut rows = bytes.chunks_exact(row);
        for pair in index.as_chunks::<2>().0 {
            for i in 0..pair[1].max(0) {
                let Some(r) = rows.next() else { return };
                let kind = if w[0] == 0 { 1 } else { field(&r[..w[0]]) };
                let a = field(&r[w[0]..w[0] + w[1]]);
                let b = field(&r[w[0] + w[1]..]);
                let num = (pair[0] + i) as u32;
                let entry = match kind {
                    1 if a > 0 => Entry::At(a as usize),
                    2 => Entry::InStream {
                        stream: a as u32,
                        index: b as u32,
                    },
                    _ => Entry::Free,
                };
                self.set(num, entry);
            }
        }
    }

    /// Scan the whole file for `n g obj` and the trailers, building the xref
    /// anew: the last of each number wins, as an update appends.
    fn recover(&mut self) {
        self.xref.clear();
        let data = Arc::clone(&self.data);
        let mut found: Vec<(u32, usize)> = Vec::new();
        let mut pos = 0;
        while let Some(i) = find(&data[pos..], b"obj") {
            let at = pos + i;
            pos = at + 3;
            // Back over `n g ` to the number's start.
            let mut s = at;
            let mut fields = 0;
            while fields < 2 && s > 0 {
                while s > 0 && super::syntax::is_white(data[s - 1]) {
                    s -= 1;
                }
                let end = s;
                while s > 0 && data[s - 1].is_ascii_digit() {
                    s -= 1;
                }
                if s == end {
                    break;
                }
                fields += 1;
            }
            if fields == 2
                && let Some((r, _)) = self.header_at(s)
            {
                found.push((r.num, s));
            }
        }
        for &(num, at) in &found {
            self.force(num, Entry::At(at));
        }
        // Object streams' members, where nothing else holds them.
        for &(num, at) in &found {
            let Some((_, object)) = self.object_at(at, 0) else {
                continue;
            };
            let Some(stream) = object.as_stream() else {
                continue;
            };
            match stream.dict.name("Type") {
                Some("ObjStm") => {
                    if let Some(s) = self.object_stream(num, 0) {
                        for (index, &(member, _)) in s.members.iter().enumerate() {
                            self.set(
                                member,
                                Entry::InStream {
                                    stream: num,
                                    index: index as u32,
                                },
                            );
                        }
                    }
                }
                Some("XRef") if stream.dict.get("Root").is_some() => {
                    self.trailer = stream.dict.clone();
                }
                _ => {}
            }
        }
        // The last trailer with a root.
        let mut pos = 0;
        while let Some(i) = find(&data[pos..], b"trailer") {
            let at = pos + i + 7;
            pos = at;
            if let Some(Object::Dict(t)) = Lexer::new(&data, at).object()
                && t.get("Root").is_some()
            {
                self.trailer = t;
            }
        }
        if self.trailer.get("Root").is_none() {
            // No trailer at all: the catalog is the object typed so.
            for &(num, at) in found.iter().rev() {
                if let Some((r, o)) = self.object_at(at, 0)
                    && o.as_dict().and_then(|d| d.name("Type")) == Some("Catalog")
                {
                    debug_assert_eq!(r.num, num);
                    self.trailer
                        .0
                        .push((super::syntax::Name("Root".into()), Object::Ref(r)));
                    break;
                }
            }
        }
        self.objects.lock().unwrap().clear();
    }

    /// The pages in order, each with what it inherits.
    fn page_tree(&self) -> Vec<PageNode> {
        let mut pages = Vec::new();
        let Some(catalog) = self.catalog() else {
            return pages;
        };
        let Some(root) = catalog.as_dict().and_then(|d| d.get("Pages")).cloned() else {
            return pages;
        };
        let inherited = Inherited {
            media: None,
            crop: None,
            rotate: 0,
            resources: None,
        };
        let mut seen = HashSet::new();
        self.walk(&root, &inherited, &mut seen, &mut pages, 0);
        pages
    }

    fn walk(
        &self,
        node: &Object,
        inherited: &Inherited,
        seen: &mut HashSet<u32>,
        pages: &mut Vec<PageNode>,
        depth: u32,
    ) {
        if depth > 64 {
            return;
        }
        if let Object::Ref(r) = node
            && !seen.insert(r.num)
        {
            return;
        }
        let object = match node {
            Object::Ref(r) => self.get(*r),
            other => Arc::new(other.clone()),
        };
        let Some(dict) = object.as_dict() else { return };
        let rect = |key: &str| -> Option<[f32; 4]> {
            let v = self.lookup(dict, key)?;
            let a = v.as_array()?;
            if a.len() < 4 {
                return None;
            }
            let n: Vec<f32> = a
                .iter()
                .map(|o| self.num(o).unwrap_or(0.0) as f32)
                .collect();
            Some([
                n[0].min(n[2]),
                n[1].min(n[3]),
                n[0].max(n[2]),
                n[1].max(n[3]),
            ])
        };
        let here = Inherited {
            media: rect("MediaBox").or(inherited.media),
            crop: rect("CropBox").or(inherited.crop),
            rotate: self
                .lookup(dict, "Rotate")
                .and_then(|v| v.as_i64())
                .map_or(inherited.rotate, |r| r as i32),
            resources: dict
                .get("Resources")
                .cloned()
                .or_else(|| inherited.resources.clone()),
        };
        let kids = self.lookup(dict, "Kids");
        let is_tree = dict.name("Type") == Some("Pages") || kids.is_some();
        if is_tree && dict.name("Type") != Some("Page") {
            if let Some(kids) = kids
                && let Some(kids) = kids.as_array()
            {
                for kid in kids {
                    self.walk(kid, &here, seen, pages, depth + 1);
                }
            }
            return;
        }
        let media = here.media.unwrap_or([0.0, 0.0, 612.0, 792.0]);
        let crop = here
            .crop
            .map(|c| intersect(c, media))
            .filter(|c| c[2] > c[0] && c[3] > c[1])
            .unwrap_or(media);
        pages.push(PageNode {
            num: node.as_ref().map(|r| r.num),
            dict: Arc::clone(&object),
            crop,
            rotate: here.rotate.rem_euclid(360) / 90 * 90,
            resources: here.resources,
        });
    }
}

struct Inherited {
    media: Option<[f32; 4]>,
    crop: Option<[f32; 4]>,
    rotate: i32,
    resources: Option<Object>,
}

fn intersect(a: [f32; 4], b: [f32; 4]) -> [f32; 4] {
    [
        a[0].max(b[0]),
        a[1].max(b[1]),
        a[2].min(b[2]),
        a[3].min(b[3]),
    ]
}

pub(crate) fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || hay.len() < needle.len() {
        return None;
    }
    let first = needle[0];
    let mut i = 0;
    while i + needle.len() <= hay.len() {
        i += hay[i..hay.len() - needle.len() + 1]
            .iter()
            .position(|&b| b == first)?;
        if &hay[i..i + needle.len()] == needle {
            return Some(i);
        }
        i += 1;
    }
    None
}

fn rfind(hay: &[u8], needle: &[u8]) -> Option<usize> {
    if hay.len() < needle.len() {
        return None;
    }
    (0..=hay.len() - needle.len())
        .rev()
        .find(|&i| &hay[i..i + needle.len()] == needle)
}
