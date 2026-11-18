//! A read-only reader of SQLite database files: the header, table and index
//! b-trees, records with their overflow pages, and the schema's tables,
//! columns and indices — what reading a GeoPackage needs, without SQL.
//!
//! Rows are read in rowid order or found by rowid; an index is searched
//! by a key prefix. Pages are read through a [`ByteSource`], one at a time
//! as a search or a scan reaches them.

use std::borrow::Cow;
use std::cmp::Ordering;

use super::{ByteSource, IngestResult, malformed, unsupported};

/// A value of a record.
#[derive(Debug, Clone, PartialEq)]
pub enum SqlValue {
    Null,
    Int(i64),
    Real(f64),
    Text(String),
    Blob(Vec<u8>),
}

impl SqlValue {
    /// The value as an integer, if it is a number.
    pub fn as_i64(&self) -> Option<i64> {
        match *self {
            Self::Int(v) => Some(v),
            Self::Real(v) if v.fract() == 0.0 => Some(v as i64),
            _ => None,
        }
    }

    /// The value as a double, if it is a number.
    pub fn as_f64(&self) -> Option<f64> {
        match *self {
            Self::Int(v) => Some(v as f64),
            Self::Real(v) => Some(v),
            _ => None,
        }
    }

    /// The value as text, if it is text.
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Self::Text(s) => Some(s),
            _ => None,
        }
    }

    /// The value as bytes, if it is a blob or text.
    pub fn as_bytes(&self) -> Option<&[u8]> {
        match self {
            Self::Blob(b) => Some(b),
            Self::Text(s) => Some(s.as_bytes()),
            _ => None,
        }
    }

    fn class(&self) -> u8 {
        match self {
            Self::Null => 0,
            Self::Int(_) | Self::Real(_) => 1,
            Self::Text(_) => 2,
            Self::Blob(_) => 3,
        }
    }

    /// How two values sort in an index of the binary collation.
    pub fn compare(&self, other: &Self) -> Ordering {
        match (self, other) {
            (Self::Int(a), Self::Int(b)) => a.cmp(b),
            (Self::Int(_) | Self::Real(_), Self::Int(_) | Self::Real(_)) => {
                let (a, b) = (self.as_f64().unwrap_or(0.0), other.as_f64().unwrap_or(0.0));
                a.total_cmp(&b)
            }
            (Self::Text(a), Self::Text(b)) => a.as_bytes().cmp(b.as_bytes()),
            (Self::Blob(a), Self::Blob(b)) => a.cmp(b),
            _ => self.class().cmp(&other.class()),
        }
    }
}

/// A row: its rowid and its columns' values, in the table's order.
#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    pub rowid: i64,
    pub values: Vec<SqlValue>,
}

/// A table's column.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Column {
    pub name: String,
    /// Its declared type, as written.
    pub kind: String,
}

/// A table of the schema.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Table {
    pub name: String,
    pub root: u32,
    pub columns: Vec<Column>,
    /// The column that is the rowid (`INTEGER PRIMARY KEY`), stored as
    /// null in each record.
    pub rowid_column: Option<usize>,
    /// The columns of the constraints that index themselves, in the order
    /// they were declared.
    unique: Vec<Vec<String>>,
}

impl Table {
    /// The position of column `name`, case aside.
    pub fn column(&self, name: &str) -> Option<usize> {
        self.columns
            .iter()
            .position(|c| c.name.eq_ignore_ascii_case(name))
    }
}

/// An index of the schema.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Index {
    pub name: String,
    pub table: String,
    pub root: u32,
    /// The columns it orders by, in order; each entry ends with the row's
    /// rowid.
    pub columns: Vec<String>,
}

/// One row of the schema table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SchemaEntry {
    pub kind: String,
    pub name: String,
    pub table: String,
    pub root: u32,
    pub sql: Option<String>,
}

/// An SQLite database file, opened for reading.
pub struct Database<S> {
    src: S,
    page_size: u32,
    usable: u32,
    utf16: Option<bool>,
    pub schema: Vec<SchemaEntry>,
}

impl<S> std::fmt::Debug for Database<S> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Database")
            .field("page_size", &self.page_size)
            .field("schema", &self.schema.len())
            .finish_non_exhaustive()
    }
}

/// The deepest a b-tree is followed: a guard against a cycle.
const MAX_DEPTH: usize = 40;

/// A b-tree page's kind.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    TableInterior,
    TableLeaf,
    IndexInterior,
    IndexLeaf,
}

/// A page read, and where its b-tree header starts.
struct Page<'a> {
    bytes: Cow<'a, [u8]>,
    head: usize,
    kind: Kind,
    cells: usize,
}

impl Page<'_> {
    fn right(&self) -> u32 {
        be32(&self.bytes[self.head + 8..])
    }

    fn cell(&self, i: usize) -> IngestResult<usize> {
        let at = self.head + if self.is_leaf() { 8 } else { 12 } + i * 2;
        let p = self
            .bytes
            .get(at..at + 2)
            .ok_or_else(|| malformed("a cell pointer past its page"))?;
        let off = usize::from(u16::from_be_bytes([p[0], p[1]]));
        if off >= self.bytes.len() {
            return Err(malformed("a cell past its page"));
        }
        Ok(off)
    }

    fn is_leaf(&self) -> bool {
        matches!(self.kind, Kind::TableLeaf | Kind::IndexLeaf)
    }
}

fn be32(b: &[u8]) -> u32 {
    u32::from_be_bytes([b[0], b[1], b[2], b[3]])
}

/// The varint at the start of `b`, and its length.
fn varint(b: &[u8]) -> IngestResult<(u64, usize)> {
    let mut v = 0u64;
    for i in 0..9 {
        let byte = *b.get(i).ok_or_else(|| malformed("a varint cut short"))?;
        if i == 8 {
            return Ok(((v << 8) | u64::from(byte), 9));
        }
        v = (v << 7) | u64::from(byte & 0x7f);
        if byte & 0x80 == 0 {
            return Ok((v, i + 1));
        }
    }
    unreachable!()
}

impl<S: ByteSource> Database<S> {
    /// The database `src` holds, its schema read.
    ///
    /// # Errors
    ///
    /// A file that is not an SQLite database, or one cut short.
    pub fn open(src: S) -> IngestResult<Self> {
        let h = src.read(0, 100)?;
        if &h[..16] != b"SQLite format 3\0" {
            return Err(malformed("not an SQLite database"));
        }
        let page_size = match u16::from_be_bytes([h[16], h[17]]) {
            1 => 65536,
            n if n >= 512 && n.is_power_of_two() => u32::from(n),
            _ => return Err(malformed("an SQLite page size that is none")),
        };
        let reserved = u32::from(h[20]);
        let utf16 = match be32(&h[56..]) {
            0 | 1 => None,
            2 => Some(true),
            3 => Some(false),
            _ => return Err(malformed("an SQLite text encoding that is none")),
        };
        drop(h);
        let mut db = Self {
            src,
            page_size,
            usable: page_size - reserved,
            utf16,
            schema: Vec::new(),
        };
        let mut schema = Vec::new();
        db.scan(1, &mut |_, values| {
            let text = |i: usize| values.get(i).and_then(SqlValue::as_str).map(str::to_owned);
            schema.push(SchemaEntry {
                kind: text(0).unwrap_or_default(),
                name: text(1).unwrap_or_default(),
                table: text(2).unwrap_or_default(),
                root: values.get(3).and_then(SqlValue::as_i64).unwrap_or(0) as u32,
                sql: text(4),
            });
            true
        })?;
        db.schema = schema;
        Ok(db)
    }

    fn page(&self, number: u32) -> IngestResult<Page<'_>> {
        if number == 0 {
            return Err(malformed("page zero"));
        }
        let at = u64::from(number - 1) * u64::from(self.page_size);
        let bytes = self.src.read(at, self.page_size as usize)?;
        let head = if number == 1 { 100 } else { 0 };
        let kind = match bytes[head] {
            2 => Kind::IndexInterior,
            5 => Kind::TableInterior,
            10 => Kind::IndexLeaf,
            13 => Kind::TableLeaf,
            other => return Err(malformed(format!("a b-tree page of kind {other}"))),
        };
        let cells = usize::from(u16::from_be_bytes([bytes[head + 3], bytes[head + 4]]));
        Ok(Page {
            bytes,
            head,
            kind,
            cells,
        })
    }

    /// The payload of the cell at `at` of `page`, its local part followed
    /// by its overflow pages', and the rowid of a table leaf's cell.
    fn payload<'p>(&self, page: &'p Page<'_>, at: usize) -> IngestResult<(Cow<'p, [u8]>, i64)> {
        let b = &page.bytes;
        let mut at = at;
        if page.kind == Kind::IndexInterior {
            at += 4;
        }
        let (size, n) = varint(&b[at..])?;
        at += n;
        let mut rowid = 0;
        if page.kind == Kind::TableLeaf {
            let (r, n) = varint(&b[at..])?;
            rowid = r as i64;
            at += n;
        }
        let size = usize::try_from(size).map_err(|_| malformed("a payload past any file"))?;
        let u = self.usable as usize;
        let x = if page.kind == Kind::TableLeaf {
            u - 35
        } else {
            (u - 12) * 64 / 255 - 23
        };
        if size <= x {
            let local = b
                .get(at..at + size)
                .ok_or_else(|| malformed("a payload past its page"))?;
            return Ok((Cow::Borrowed(local), rowid));
        }
        let m = (u - 12) * 32 / 255 - 23;
        let k = m + (size - m) % (u - 4);
        let local = if k <= x { k } else { m };
        let mut out = Vec::with_capacity(size);
        out.extend_from_slice(
            b.get(at..at + local)
                .ok_or_else(|| malformed("a payload past its page"))?,
        );
        let mut next = be32(
            b.get(at + local..at + local + 4)
                .ok_or_else(|| malformed("an overflow pointer past its page"))?,
        );
        let mut hops = 0usize;
        while out.len() < size {
            if next == 0 || hops > size / (u - 4) + 1 {
                return Err(malformed("an overflow chain that stops short"));
            }
            hops += 1;
            let at = u64::from(next - 1) * u64::from(self.page_size);
            let o = self.src.read(at, u)?;
            next = be32(&o);
            let take = (size - out.len()).min(u - 4);
            out.extend_from_slice(&o[4..4 + take]);
        }
        Ok((Cow::Owned(out), rowid))
    }

    /// A record's values.
    fn record(&self, payload: &[u8]) -> IngestResult<Vec<SqlValue>> {
        let (head_len, n) = varint(payload)?;
        let head_len = head_len as usize;
        if head_len > payload.len() {
            return Err(malformed("a record header past its record"));
        }
        let mut types = Vec::new();
        let mut at = n;
        while at < head_len {
            let (t, n) = varint(&payload[at..head_len])?;
            types.push(t);
            at += n;
        }
        let mut body = head_len;
        let mut values = Vec::with_capacity(types.len());
        for t in types {
            let int = |len: usize, body: usize| -> IngestResult<i64> {
                let b = payload
                    .get(body..body + len)
                    .ok_or_else(|| malformed("a record value past its record"))?;
                let mut v = if b[0] & 0x80 != 0 { -1i64 } else { 0 };
                for &x in b {
                    v = (v << 8) | i64::from(x);
                }
                Ok(v)
            };
            let (value, len) = match t {
                0 => (SqlValue::Null, 0),
                1 => (SqlValue::Int(int(1, body)?), 1),
                2 => (SqlValue::Int(int(2, body)?), 2),
                3 => (SqlValue::Int(int(3, body)?), 3),
                4 => (SqlValue::Int(int(4, body)?), 4),
                5 => (SqlValue::Int(int(6, body)?), 6),
                6 => (SqlValue::Int(int(8, body)?), 8),
                7 => (SqlValue::Real(f64::from_bits(int(8, body)? as u64)), 8),
                8 => (SqlValue::Int(0), 0),
                9 => (SqlValue::Int(1), 0),
                10 | 11 => return Err(malformed("a reserved record type")),
                n => {
                    let len = ((n - 12) / 2) as usize;
                    let b = payload
                        .get(body..body + len)
                        .ok_or_else(|| malformed("a record value past its record"))?;
                    if n % 2 == 0 {
                        (SqlValue::Blob(b.to_vec()), len)
                    } else {
                        (SqlValue::Text(self.text(b)), len)
                    }
                }
            };
            values.push(value);
            body += len;
        }
        Ok(values)
    }

    fn text(&self, b: &[u8]) -> String {
        match self.utf16 {
            None => String::from_utf8_lossy(b).into_owned(),
            Some(le) => {
                let units: Vec<u16> = b
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|c| {
                        if le {
                            u16::from_le_bytes(*c)
                        } else {
                            u16::from_be_bytes(*c)
                        }
                    })
                    .collect();
                String::from_utf16_lossy(&units)
            }
        }
    }

    /// Every row of the table b-tree at `root`, in rowid order, until
    /// `each` answers `false`.
    ///
    /// # Errors
    ///
    /// A page that does not read.
    pub fn scan(
        &self,
        root: u32,
        each: &mut dyn FnMut(i64, Vec<SqlValue>) -> bool,
    ) -> IngestResult<()> {
        self.walk(root, 0, each).map(|_| ())
    }

    fn walk(
        &self,
        number: u32,
        depth: usize,
        each: &mut dyn FnMut(i64, Vec<SqlValue>) -> bool,
    ) -> IngestResult<bool> {
        if depth > MAX_DEPTH {
            return Err(malformed("a b-tree too deep"));
        }
        let page = self.page(number)?;
        match page.kind {
            Kind::TableLeaf => {
                for i in 0..page.cells {
                    let (payload, rowid) = self.payload(&page, page.cell(i)?)?;
                    if !each(rowid, self.record(&payload)?) {
                        return Ok(false);
                    }
                }
            }
            Kind::TableInterior => {
                for i in 0..page.cells {
                    let child = be32(&page.bytes[page.cell(i)?..]);
                    if !self.walk(child, depth + 1, each)? {
                        return Ok(false);
                    }
                }
                return self.walk(page.right(), depth + 1, each);
            }
            _ => return Err(malformed("an index where a table was due")),
        }
        Ok(true)
    }

    /// The row of rowid `rowid` in the table b-tree at `root`.
    ///
    /// # Errors
    ///
    /// A page that does not read.
    pub fn find(&self, root: u32, rowid: i64) -> IngestResult<Option<Vec<SqlValue>>> {
        let mut number = root;
        for _ in 0..MAX_DEPTH {
            let page = self.page(number)?;
            match page.kind {
                Kind::TableInterior => {
                    // The first cell whose key reaches the rowid holds it
                    // on its left.
                    let (mut lo, mut hi) = (0, page.cells);
                    while lo < hi {
                        let mid = (lo + hi) / 2;
                        let at = page.cell(mid)?;
                        let (key, _) = varint(&page.bytes[at + 4..])?;
                        if (key as i64) < rowid {
                            lo = mid + 1;
                        } else {
                            hi = mid;
                        }
                    }
                    number = if lo < page.cells {
                        be32(&page.bytes[page.cell(lo)?..])
                    } else {
                        page.right()
                    };
                }
                Kind::TableLeaf => {
                    let (mut lo, mut hi) = (0, page.cells);
                    while lo < hi {
                        let mid = (lo + hi) / 2;
                        let at = page.cell(mid)?;
                        let (_, n) = varint(&page.bytes[at..])?;
                        let (key, _) = varint(&page.bytes[at + n..])?;
                        match (key as i64).cmp(&rowid) {
                            Ordering::Less => lo = mid + 1,
                            Ordering::Greater => hi = mid,
                            Ordering::Equal => {
                                let (payload, _) = self.payload(&page, at)?;
                                return self.record(&payload).map(Some);
                            }
                        }
                    }
                    return Ok(None);
                }
                _ => return Err(malformed("an index where a table was due")),
            }
        }
        Err(malformed("a b-tree too deep"))
    }

    /// The rowid of an entry of the index b-tree at `root` whose first
    /// values are `key`.
    ///
    /// # Errors
    ///
    /// A page that does not read.
    pub fn seek(&self, root: u32, key: &[SqlValue]) -> IngestResult<Option<i64>> {
        let order = |values: &[SqlValue]| {
            for (a, b) in values.iter().zip(key) {
                match a.compare(b) {
                    Ordering::Equal => {}
                    o => return o,
                }
            }
            Ordering::Equal
        };
        let rowid = |values: &[SqlValue]| values.last().and_then(SqlValue::as_i64);
        let mut number = root;
        for _ in 0..MAX_DEPTH {
            let page = self.page(number)?;
            if !matches!(page.kind, Kind::IndexInterior | Kind::IndexLeaf) {
                return Err(malformed("a table where an index was due"));
            }
            // The first entry at or past the key.
            let (mut lo, mut hi) = (0, page.cells);
            let mut found = None;
            while lo < hi {
                let mid = (lo + hi) / 2;
                let (payload, _) = self.payload(&page, page.cell(mid)?)?;
                let values = self.record(&payload)?;
                match order(&values) {
                    Ordering::Less => lo = mid + 1,
                    o => {
                        if o == Ordering::Equal {
                            found = rowid(&values);
                        }
                        hi = mid;
                    }
                }
            }
            if page.is_leaf() {
                return Ok(found);
            }
            if let Some(found) = found {
                // An interior entry is a real one; on a unique index it is
                // the only match.
                return Ok(Some(found));
            }
            number = if lo < page.cells {
                be32(&page.bytes[page.cell(lo)?..])
            } else {
                page.right()
            };
        }
        Err(malformed("a b-tree too deep"))
    }

    /// The table called `name`.
    ///
    /// # Errors
    ///
    /// No such table, or one whose declaration does not read.
    pub fn table(&self, name: &str) -> IngestResult<Table> {
        let e = self
            .schema
            .iter()
            .find(|e| e.kind == "table" && e.name.eq_ignore_ascii_case(name))
            .ok_or_else(|| malformed(format!("no table {name}")))?;
        let sql = e
            .sql
            .as_deref()
            .ok_or_else(|| malformed(format!("table {name} has no declaration")))?;
        let mut t = parse_table(sql)?;
        t.name = e.name.clone();
        t.root = e.root;
        Ok(t)
    }

    /// The indices of `table`, explicit and implied by its constraints.
    pub fn indices(&self, table: &Table) -> Vec<Index> {
        let mut out = Vec::new();
        let auto = format!("sqlite_autoindex_{}_", table.name);
        for e in &self.schema {
            if e.kind != "index" || !e.table.eq_ignore_ascii_case(&table.name) || e.root == 0 {
                continue;
            }
            let columns = match &e.sql {
                Some(sql) => parse_index(sql),
                None => e
                    .name
                    .strip_prefix(&auto)
                    .and_then(|n| n.parse::<usize>().ok())
                    .and_then(|n| table.unique.get(n.wrapping_sub(1)).cloned()),
            };
            if let Some(columns) = columns {
                out.push(Index {
                    name: e.name.clone(),
                    table: table.name.clone(),
                    root: e.root,
                    columns,
                });
            }
        }
        out
    }

    /// Every row of `table`, in rowid order, until `each` answers `false`.
    ///
    /// # Errors
    ///
    /// A page that does not read.
    pub fn rows(&self, table: &Table, each: &mut dyn FnMut(Row) -> bool) -> IngestResult<()> {
        self.scan(table.root, &mut |rowid, values| {
            each(row_of(table, rowid, values))
        })
    }

    /// The row of `table` whose rowid is `rowid`.
    ///
    /// # Errors
    ///
    /// A page that does not read.
    pub fn row(&self, table: &Table, rowid: i64) -> IngestResult<Option<Row>> {
        Ok(self
            .find(table.root, rowid)?
            .map(|values| row_of(table, rowid, values)))
    }

    /// A row of `table` whose columns `columns` hold `key`: found through
    /// an index that orders by them first, else by reading every row.
    ///
    /// # Errors
    ///
    /// A page that does not read.
    pub fn lookup(
        &self,
        table: &Table,
        columns: &[&str],
        key: &[SqlValue],
    ) -> IngestResult<Option<Row>> {
        if let ([c], [k]) = (columns, key)
            && table.rowid_column.is_some()
            && table.column(c) == table.rowid_column
        {
            return match k.as_i64() {
                Some(rowid) => self.row(table, rowid),
                None => Ok(None),
            };
        }
        let index = self.indices(table).into_iter().find(|ix| {
            ix.columns.len() >= columns.len()
                && ix
                    .columns
                    .iter()
                    .zip(columns)
                    .all(|(a, b)| a.eq_ignore_ascii_case(b))
        });
        if let Some(ix) = index {
            let Some(rowid) = self.seek(ix.root, key)? else {
                return Ok(None);
            };
            return self.row(table, rowid);
        }
        let at: Vec<usize> = columns
            .iter()
            .map(|c| {
                table
                    .column(c)
                    .ok_or_else(|| malformed(format!("no column {c}")))
            })
            .collect::<IngestResult<_>>()?;
        let mut found = None;
        self.rows(table, &mut |row| {
            let hit = at
                .iter()
                .zip(key)
                .all(|(&i, k)| row.values.get(i).is_some_and(|v| v.compare(k).is_eq()));
            if hit {
                found = Some(row);
            }
            found.is_none()
        })?;
        Ok(found)
    }
}

fn row_of(table: &Table, rowid: i64, mut values: Vec<SqlValue>) -> Row {
    values.resize(table.columns.len().max(values.len()), SqlValue::Null);
    if let Some(i) = table.rowid_column
        && let Some(v) = values.get_mut(i)
        && *v == SqlValue::Null
    {
        *v = SqlValue::Int(rowid);
    }
    Row { rowid, values }
}

/// The text between the first `(` of `sql` and its match, quotes heeded.
fn parenthesized(sql: &str) -> Option<&str> {
    let start = sql.find('(')?;
    let mut depth = 0;
    let mut quote: Option<char> = None;
    for (i, ch) in sql[start..].char_indices() {
        match (quote, ch) {
            (Some(q), c) if c == q || (q == '[' && c == ']') => quote = None,
            (Some(_), _) => {}
            (None, '"' | '\'' | '`') => quote = Some(ch),
            (None, '[') => quote = Some('['),
            (None, '(') => depth += 1,
            (None, ')') => {
                depth -= 1;
                if depth == 0 {
                    return Some(&sql[start + 1..start + i]);
                }
            }
            _ => {}
        }
    }
    None
}

/// `body` split at its top-level commas.
fn split_top(body: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let (mut depth, mut quote, mut start) = (0, None::<char>, 0);
    for (i, ch) in body.char_indices() {
        match (quote, ch) {
            (Some(q), c) if c == q || (q == '[' && c == ']') => quote = None,
            (Some(_), _) => {}
            (None, '"' | '\'' | '`') => quote = Some(ch),
            (None, '[') => quote = Some('['),
            (None, '(') => depth += 1,
            (None, ')') => depth -= 1,
            (None, ',') if depth == 0 => {
                out.push(body[start..i].trim());
                start = i + 1;
            }
            _ => {}
        }
    }
    out.push(body[start..].trim());
    out.retain(|s| !s.is_empty());
    out
}

/// The first name of `s`, unquoted, and what follows it.
fn name(s: &str) -> (String, &str) {
    let s = s.trim_start();
    let close = match s.chars().next() {
        Some('"') => Some('"'),
        Some('`') => Some('`'),
        Some('[') => Some(']'),
        Some('\'') => Some('\''),
        _ => None,
    };
    if let Some(c) = close
        && let Some(end) = s[1..].find(c)
    {
        return (s[1..1 + end].to_owned(), &s[2 + end..]);
    }
    let end = s
        .find(|ch: char| ch.is_whitespace() || ch == '(' || ch == ',')
        .unwrap_or(s.len());
    (s[..end].to_owned(), &s[end..])
}

/// The names in a parenthesized column list.
fn name_list(s: &str) -> Vec<String> {
    parenthesized(s)
        .map(|b| split_top(b).into_iter().map(|c| name(c).0).collect())
        .unwrap_or_default()
}

/// The words of a declaration, upper-cased, quoted names left out.
fn words(s: &str) -> Vec<String> {
    s.split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
        .filter(|w| !w.is_empty())
        .map(str::to_ascii_uppercase)
        .collect()
}

const CONSTRAINT_WORDS: [&str; 11] = [
    "CONSTRAINT",
    "PRIMARY",
    "NOT",
    "NULL",
    "UNIQUE",
    "CHECK",
    "DEFAULT",
    "COLLATE",
    "REFERENCES",
    "GENERATED",
    "AS",
];

/// A `CREATE TABLE` statement's columns and self-indexing constraints.
fn parse_table(sql: &str) -> IngestResult<Table> {
    let body = parenthesized(sql).ok_or_else(|| unsupported("a table declared without columns"))?;
    let tail = words(&sql[sql.rfind(')').unwrap_or(0)..]);
    if tail
        .windows(2)
        .any(|w| w[0] == "WITHOUT" && w[1] == "ROWID")
    {
        return Err(unsupported("a table without rowids"));
    }
    let mut columns = Vec::new();
    let mut rowid_column = None;
    let mut unique = Vec::new();
    for def in split_top(body) {
        let first = words(def).into_iter().next().unwrap_or_default();
        if matches!(
            first.as_str(),
            "CONSTRAINT" | "PRIMARY" | "UNIQUE" | "CHECK" | "FOREIGN"
        ) {
            let w = words(def);
            let pk = w.windows(2).any(|w| w[0] == "PRIMARY" && w[1] == "KEY");
            let un = w.iter().any(|w| w == "UNIQUE");
            if pk || un {
                let names = name_list(def);
                let alias = pk
                    && names.len() == 1
                    && columns
                        .iter()
                        .position(|c: &Column| c.name.eq_ignore_ascii_case(&names[0]))
                        .is_some_and(|i| columns[i].kind.eq_ignore_ascii_case("INTEGER"));
                if alias {
                    rowid_column = columns
                        .iter()
                        .position(|c: &Column| c.name.eq_ignore_ascii_case(&names[0]));
                } else {
                    unique.push(names);
                }
            }
            continue;
        }
        let (col, rest) = name(def);
        let w = words(rest);
        let kind_len = w
            .iter()
            .position(|w| CONSTRAINT_WORDS.contains(&w.as_str()))
            .unwrap_or(w.len());
        let kind = w[..kind_len].join(" ");
        let pk = w.windows(2).any(|w| w[0] == "PRIMARY" && w[1] == "KEY");
        if pk && kind == "INTEGER" && !w.iter().any(|w| w == "DESC") {
            rowid_column = Some(columns.len());
        } else if pk || w[kind_len..].iter().any(|w| w == "UNIQUE") {
            unique.push(vec![col.clone()]);
        }
        columns.push(Column { name: col, kind });
    }
    Ok(Table {
        name: String::new(),
        root: 0,
        columns,
        rowid_column,
        unique,
    })
}

/// A `CREATE INDEX` statement's columns.
fn parse_index(sql: &str) -> Option<Vec<String>> {
    let on = sql.to_ascii_uppercase().find(" ON ")?;
    let names = name_list(&sql[on..]);
    (!names.is_empty()).then_some(names)
}

/// Writing small SQLite files, for tests: tables as one b-tree each, with
/// interior pages and overflow chains as SQLite lays them.
#[cfg(test)]
pub mod write {
    use super::*;

    fn put_varint(out: &mut Vec<u8>, v: u64) {
        if v <= 0x7f {
            out.push(v as u8);
            return;
        }
        if v > 0x00ff_ffff_ffff_ffff {
            let mut b = [0u8; 9];
            b[8] = v as u8;
            let mut w = v >> 8;
            for i in (0..8).rev() {
                b[i] = (w as u8 & 0x7f) | 0x80;
                w >>= 7;
            }
            out.extend_from_slice(&b);
            return;
        }
        let mut groups = Vec::new();
        let mut w = v;
        while w > 0 {
            groups.push((w & 0x7f) as u8);
            w >>= 7;
        }
        for (i, g) in groups.iter().rev().enumerate() {
            out.push(if i + 1 < groups.len() { g | 0x80 } else { *g });
        }
    }

    /// A record of `values`.
    pub fn record(values: &[SqlValue]) -> Vec<u8> {
        let mut head = Vec::new();
        let mut body = Vec::new();
        for v in values {
            match v {
                SqlValue::Null => put_varint(&mut head, 0),
                SqlValue::Int(0) => put_varint(&mut head, 8),
                SqlValue::Int(1) => put_varint(&mut head, 9),
                SqlValue::Int(i) => {
                    let (t, n) = match *i {
                        -128..=127 => (1, 1),
                        -32768..=32767 => (2, 2),
                        -8_388_608..=8_388_607 => (3, 3),
                        -2_147_483_648..=2_147_483_647 => (4, 4),
                        -140_737_488_355_328..=140_737_488_355_327 => (5, 6),
                        _ => (6, 8),
                    };
                    put_varint(&mut head, t);
                    body.extend_from_slice(&i.to_be_bytes()[8 - n..]);
                }
                SqlValue::Real(f) => {
                    put_varint(&mut head, 7);
                    body.extend_from_slice(&f.to_bits().to_be_bytes());
                }
                SqlValue::Text(s) => {
                    put_varint(&mut head, 13 + 2 * s.len() as u64);
                    body.extend_from_slice(s.as_bytes());
                }
                SqlValue::Blob(b) => {
                    put_varint(&mut head, 12 + 2 * b.len() as u64);
                    body.extend_from_slice(b);
                }
            }
        }
        // The header's length counts itself.
        let mut len = head.len() + 1;
        let mut out = Vec::new();
        loop {
            out.clear();
            put_varint(&mut out, len as u64);
            if out.len() + head.len() == len {
                break;
            }
            len = out.len() + head.len();
        }
        out.extend(head);
        out.extend(body);
        out
    }

    /// A b-tree being laid out into pages.
    pub struct Writer {
        pub page: usize,
        pub pages: Vec<Vec<u8>>,
    }

    /// What a b-tree holds: table rows by rowid, or index entries.
    pub enum Entries {
        Table(Vec<(i64, Vec<u8>)>),
        Index(Vec<Vec<u8>>),
    }

    impl Writer {
        pub fn new(page: usize) -> Self {
            // Page 1, the schema's root, is written last.
            Self {
                page,
                pages: vec![vec![0; page]],
            }
        }

        fn alloc(&mut self) -> u32 {
            self.pages.push(vec![0; self.page]);
            self.pages.len() as u32
        }

        /// The local part of a payload and the overflow chain it spills to.
        fn spill(&mut self, payload: &[u8], table: bool) -> Vec<u8> {
            let u = self.page;
            let x = if table {
                u - 35
            } else {
                (u - 12) * 64 / 255 - 23
            };
            if payload.len() <= x {
                return payload.to_vec();
            }
            let m = (u - 12) * 32 / 255 - 23;
            let k = m + (payload.len() - m) % (u - 4);
            let local = if k <= x { k } else { m };
            let mut rest = &payload[local..];
            let first = self.alloc();
            let mut page = first;
            loop {
                let take = rest.len().min(u - 4);
                let next = if rest.len() > take { self.alloc() } else { 0 };
                let p = &mut self.pages[page as usize - 1];
                p[..4].copy_from_slice(&next.to_be_bytes());
                p[4..4 + take].copy_from_slice(&rest[..take]);
                rest = &rest[take..];
                if next == 0 {
                    break;
                }
                page = next;
            }
            let mut out = payload[..local].to_vec();
            out.extend_from_slice(&first.to_be_bytes());
            out
        }

        /// Lays `cells` (each a cell's bytes) into a page of `kind`, with
        /// `right` its right-most child; `head` is where its header starts.
        fn lay(&mut self, number: u32, kind: u8, cells: &[Vec<u8>], right: Option<u32>) {
            let head = if number == 1 { 100 } else { 0 };
            let page = self.page;
            let p = &mut self.pages[number as usize - 1];
            p[head] = kind;
            p[head + 3..head + 5].copy_from_slice(&(cells.len() as u16).to_be_bytes());
            let hlen = if right.is_some() { 12 } else { 8 };
            if let Some(r) = right {
                p[head + 8..head + 12].copy_from_slice(&r.to_be_bytes());
            }
            let mut end = page;
            for (i, c) in cells.iter().enumerate() {
                end -= c.len();
                p[end..end + c.len()].copy_from_slice(c);
                let at = head + hlen + i * 2;
                p[at..at + 2].copy_from_slice(&(end as u16).to_be_bytes());
            }
            p[head + 5..head + 7].copy_from_slice(&((end % 65536) as u16).to_be_bytes());
            assert!(
                head + hlen + cells.len() * 2 <= end,
                "cells overflow a page"
            );
        }

        /// A b-tree of `entries`; its root page, `root` if given.
        pub fn tree(&mut self, entries: Entries, root: Option<u32>) -> u32 {
            let table = matches!(entries, Entries::Table(_));
            // Leaf cells, then packed into leaves of the page's room.
            let mut cells: Vec<(Vec<u8>, i64, Vec<u8>)> = Vec::new();
            match entries {
                Entries::Table(rows) => {
                    for (rowid, payload) in rows {
                        let mut c = Vec::new();
                        put_varint(&mut c, payload.len() as u64);
                        put_varint(&mut c, rowid as u64);
                        c.extend(self.spill(&payload, true));
                        cells.push((c, rowid, Vec::new()));
                    }
                }
                Entries::Index(keys) => {
                    for payload in keys {
                        let mut c = Vec::new();
                        put_varint(&mut c, payload.len() as u64);
                        c.extend(self.spill(&payload, false));
                        cells.push((c, 0, payload));
                    }
                }
            }
            let room = if root == Some(1) {
                self.page - 112
            } else {
                self.page - 12
            };
            // Each level: groups of cells that fit a page; for an index the
            // entry after each group moves up, for a table its last key.
            let mut level: Vec<(u32, i64, Vec<u8>)> = Vec::new();
            let mut i = 0;
            let leaf_kind = if table { 13 } else { 10 };
            let mut groups: Vec<Vec<Vec<u8>>> = Vec::new();
            let mut ups: Vec<(i64, Vec<u8>)> = Vec::new();
            while i < cells.len() {
                let mut used = 0;
                let mut group = Vec::new();
                while i < cells.len() && used + cells[i].0.len() + 2 <= room {
                    used += cells[i].0.len() + 2;
                    group.push(cells[i].0.clone());
                    i += 1;
                }
                if group.is_empty() {
                    panic!("a cell larger than a page");
                }
                if table {
                    ups.push((cells[i - 1].1, Vec::new()));
                } else if i + 1 < cells.len() {
                    // The next entry goes up into the parent.
                    ups.push((0, cells[i].2.clone()));
                    i += 1;
                }
                groups.push(group);
            }
            if groups.is_empty() {
                groups.push(Vec::new());
            }
            let single = groups.len() == 1;
            for (g, group) in groups.into_iter().enumerate() {
                let number = if single {
                    root.unwrap_or_else(|| self.alloc())
                } else {
                    self.alloc()
                };
                self.lay(number, leaf_kind, &group, None);
                let up = ups.get(g).cloned().unwrap_or_default();
                level.push((number, up.0, up.1));
            }
            if single {
                return level[0].0;
            }
            // One interior level over the leaves (enough for tests).
            let kind = if table { 5 } else { 2 };
            let mut cells = Vec::new();
            let last = level.len() - 1;
            for (k, (child, key, up)) in level.iter().enumerate() {
                if k == last {
                    break;
                }
                let mut c = child.to_be_bytes().to_vec();
                if table {
                    put_varint(&mut c, *key as u64);
                } else {
                    put_varint(&mut c, up.len() as u64);
                    c.extend(self.spill(up, false));
                }
                cells.push(c);
            }
            let number = root.unwrap_or_else(|| self.alloc());
            self.lay(number, kind, &cells, Some(level[last].0));
            number
        }

        /// The file: the header, the schema at page 1, every page.
        pub fn finish(mut self, schema: Vec<(i64, Vec<u8>)>) -> Vec<u8> {
            self.tree(Entries::Table(schema), Some(1));
            let n = self.pages.len() as u32;
            let p = &mut self.pages[0];
            p[..16].copy_from_slice(b"SQLite format 3\0");
            let ps = if self.page == 65536 {
                1
            } else {
                self.page as u16
            };
            p[16..18].copy_from_slice(&ps.to_be_bytes());
            p[18] = 1;
            p[19] = 1;
            p[21] = 64;
            p[22] = 32;
            p[23] = 32;
            p[28..32].copy_from_slice(&n.to_be_bytes());
            p[44..48].copy_from_slice(&4u32.to_be_bytes());
            p[56..60].copy_from_slice(&1u32.to_be_bytes());
            p[92..96].copy_from_slice(&1u32.to_be_bytes());
            p[96..100].copy_from_slice(&3_045_000u32.to_be_bytes());
            self.pages.concat()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::write::*;
    use super::*;

    fn text(s: &str) -> SqlValue {
        SqlValue::Text(s.to_owned())
    }

    /// A database of a table `t` with many rows — some with long blobs that
    /// overflow — and a unique index on two of its columns.
    fn db(page: usize) -> Vec<u8> {
        let mut w = Writer::new(page);
        let mut rows = Vec::new();
        let mut keys = Vec::new();
        for id in 1..=300i64 {
            let blob = vec![(id % 251) as u8; if id % 17 == 0 { 3000 } else { 8 }];
            let values = vec![
                SqlValue::Null,
                SqlValue::Int(id % 7),
                SqlValue::Int(id),
                text(&format!("row {id}")),
                SqlValue::Blob(blob),
                SqlValue::Real(id as f64 * 0.5),
            ];
            rows.push((id, record(&values)));
            keys.push((id % 7, id));
        }
        keys.sort();
        let t = w.tree(Entries::Table(rows), None);
        let ix_keys = keys
            .iter()
            .map(|&(z, id)| record(&[SqlValue::Int(z), SqlValue::Int(id), SqlValue::Int(id)]))
            .collect();
        let ix = w.tree(Entries::Index(ix_keys), None);
        let sql = "CREATE TABLE \"t\" (id INTEGER PRIMARY KEY AUTOINCREMENT, z INTEGER NOT NULL, \
                   c INTEGER, \"name\" TEXT, data BLOB, v REAL DEFAULT (0.0), UNIQUE (z, c))";
        let schema = vec![
            (
                1,
                record(&[
                    text("table"),
                    text("t"),
                    text("t"),
                    SqlValue::Int(i64::from(t)),
                    text(sql),
                ]),
            ),
            (
                2,
                record(&[
                    text("index"),
                    text("sqlite_autoindex_t_1"),
                    text("t"),
                    SqlValue::Int(i64::from(ix)),
                    SqlValue::Null,
                ]),
            ),
        ];
        w.finish(schema)
    }

    #[test]
    fn reads_tables_in_rowid_order_with_overflowing_values() {
        for page in [512, 1024, 4096] {
            let bytes = db(page);
            let d = Database::open(bytes.as_slice()).unwrap();
            let t = d.table("t").unwrap();
            assert_eq!(t.rowid_column, Some(0));
            assert_eq!(t.column("NAME"), Some(3));
            assert_eq!(t.columns[5].kind, "REAL");
            let mut seen = 0i64;
            d.rows(&t, &mut |row| {
                seen += 1;
                assert_eq!(row.rowid, seen);
                assert_eq!(row.values[0], SqlValue::Int(seen));
                assert_eq!(row.values[3], text(&format!("row {seen}")));
                let SqlValue::Blob(b) = &row.values[4] else {
                    panic!()
                };
                assert_eq!(b.len(), if seen % 17 == 0 { 3000 } else { 8 });
                assert!(b.iter().all(|&x| x == (seen % 251) as u8));
                true
            })
            .unwrap();
            assert_eq!(seen, 300, "page {page}");
            let r = d.row(&t, 170).unwrap().unwrap();
            assert_eq!(r.values[5], SqlValue::Real(85.0));
            assert!(d.row(&t, 301).unwrap().is_none());
        }
    }

    #[test]
    fn an_implied_index_finds_rows_by_its_columns() {
        let bytes = db(512);
        let d = Database::open(bytes.as_slice()).unwrap();
        let t = d.table("t").unwrap();
        let ix = d.indices(&t);
        assert_eq!(ix.len(), 1);
        assert_eq!(ix[0].columns, ["z", "c"]);
        for id in [1i64, 7, 150, 299, 300] {
            let r = d
                .lookup(&t, &["z", "c"], &[SqlValue::Int(id % 7), SqlValue::Int(id)])
                .unwrap()
                .unwrap();
            assert_eq!(r.rowid, id);
        }
        assert!(
            d.lookup(&t, &["z", "c"], &[SqlValue::Int(3), SqlValue::Int(4)])
                .unwrap()
                .is_none()
        );
        // Without an index, a scan finds the same.
        let r = d.lookup(&t, &["name"], &[text("row 42")]).unwrap().unwrap();
        assert_eq!(r.rowid, 42);
    }

    #[test]
    fn declarations_parse_and_bad_files_fail() {
        let t = parse_table(
            "CREATE TABLE x ([a b] TEXT UNIQUE, `c` INTEGER, d VARCHAR(10) NOT NULL, \
             CONSTRAINT pk PRIMARY KEY (c), CHECK (d <> ','))",
        )
        .unwrap();
        assert_eq!(
            t.columns
                .iter()
                .map(|c| c.name.as_str())
                .collect::<Vec<_>>(),
            ["a b", "c", "d"]
        );
        assert_eq!(t.columns[2].kind, "VARCHAR 10");
        assert_eq!(t.rowid_column, Some(1));
        assert_eq!(t.unique, vec![vec!["a b".to_owned()]]);
        assert_eq!(
            parse_index("CREATE UNIQUE INDEX i ON \"tiles\" (zoom_level, tile_column ASC)"),
            Some(vec!["zoom_level".to_owned(), "tile_column".to_owned()])
        );
        assert!(parse_table("CREATE TABLE w (a INTEGER PRIMARY KEY) WITHOUT ROWID").is_err());
        assert!(Database::open(vec![0u8; 100]).is_err());
        assert_eq!(varint(&[0x81, 0x00]).unwrap(), (128, 2));
        assert_eq!(varint(&[0xff; 9]).unwrap().0, u64::MAX);
    }
}
