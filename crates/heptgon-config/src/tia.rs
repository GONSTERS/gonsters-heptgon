//! S7 points from TIA Portal files (FR-D09): the export of a PLC tag table (`.sdf`) and the source
//! of a data block with standard (not optimized) access. An offset is never guessed: anything whose
//! size is not known refuses the whole block.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::Cursor;

use calamine::{DataRef, Reader, Xlsx};

/// What an import found.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Import {
    /// The points, as the CSV that [`crate::csv`] reads.
    pub csv: String,
    /// What could not become a point, and why.
    pub skipped: Vec<String>,
}

/// Most points of one import.
const MAX_POINTS: usize = 10_000;
/// Data blocks end here, in bits.
const MAX_BITS: u64 = 65_536 * 8;
/// Deepest nesting of structs, arrays and types.
const MAX_DEPTH: usize = 16;
/// Most members and array elements of a block that are looked at. A block of 64 KiB has fewer; an
/// array of empty structures takes no space, so only this ends it.
const MAX_PLACED: usize = 1_000_000;

/// Collects points and keeps their names valid and distinct.
#[derive(Default)]
struct Points {
    out: Import,
    used: HashSet<String>,
    /// Last number given to each name that was taken.
    numbered: HashMap<String, u32>,
}

/// One part of a topic: letters, digits, `.`, `_` and `-`, starting with a letter or digit.
fn segment(name: &str) -> String {
    let mut out = String::new();
    for c in name.chars() {
        match c {
            'ä' => out.push_str("ae"),
            'ö' => out.push_str("oe"),
            'ü' => out.push_str("ue"),
            'Ä' => out.push_str("Ae"),
            'Ö' => out.push_str("Oe"),
            'Ü' => out.push_str("Ue"),
            'ß' => out.push_str("ss"),
            c if c.is_ascii_alphanumeric() || matches!(c, '.' | '-') => out.push(c),
            _ => out.push('_'),
        }
    }
    let out = out.trim_start_matches(['.', '_', '-']);
    let out: String = out.chars().take(60).collect();
    if out.is_empty() { "p".into() } else { out }
}

fn quoted(cell: &str) -> String {
    format!("\"{}\"", cell.replace('"', "\"\""))
}

impl Points {
    fn add(
        &mut self,
        names: &[String],
        address: &str,
        ty: &str,
        comment: &str,
    ) -> Result<(), String> {
        fits(names.iter().map(String::as_str).chain([comment]))?;
        if self.out.csv.len() > MAX_TEXT_TOTAL {
            return Err("the file gives more text than an import takes".into());
        }
        if self.used.len() == MAX_POINTS {
            return Err(format!("more than {MAX_POINTS} points"));
        }
        let mut parts: Vec<String> = names.iter().map(|n| segment(n)).collect();
        // A path has at most 8 levels: the deepest ones become one.
        if parts.len() > 8 {
            let rest = parts.split_off(7).join(".");
            parts.push(rest.chars().take(64).collect());
        }
        let base = parts.join("/");
        let mut path = base.clone();
        // Where the numbering of this name stopped: a file of one name is not quadratic.
        let n = self.numbered.entry(base.to_ascii_lowercase()).or_insert(1);
        while !self.used.insert(path.to_ascii_lowercase()) {
            *n += 1;
            path = format!("{base}_{n}");
        }
        let original = names.join("/");
        let description = match (original == path, comment.is_empty()) {
            (true, _) => comment.to_owned(),
            (false, true) => original,
            (false, false) => format!("{original}: {comment}"),
        };
        if self.out.csv.is_empty() {
            self.out.csv.push_str("path,address,type,description\n");
        }
        let line = format!("{path},{address},{ty},{}\n", quoted(&description));
        self.out.csv.push_str(&line);
        Ok(())
    }

    /// One line of a tag table.
    fn tag(&mut self, name: &str, addr: &str, ty: &str, comment: &str) -> Result<(), String> {
        fits([name, addr, ty, comment])?;
        // A constant has no address.
        if addr.eq_ignore_ascii_case("constant") {
            return Ok(());
        }
        match tag_address(addr, ty) {
            Ok((address, ty)) => self.add(&[name.to_owned()], &address, ty, comment),
            Err(why) => {
                if self.out.skipped.len() == MAX_POINTS {
                    return Err(format!("more than {MAX_POINTS} points that cannot be read"));
                }
                self.out
                    .skipped
                    .push(format!("{name} ({addr} {ty}): {why}"));
                Ok(())
            }
        }
    }

    fn done(self) -> Result<Import, String> {
        if self.used.is_empty() {
            let why = self.out.skipped.first().map_or("nothing to read", |s| s);
            return Err(format!("no point found ({why})"));
        }
        Ok(self.out)
    }
}

/// Refuses a text over [`MAX_TEXT`].
fn fits<'a>(texts: impl IntoIterator<Item = &'a str>) -> Result<(), String> {
    match texts.into_iter().all(|t| t.len() <= MAX_TEXT) {
        true => Ok(()),
        false => Err(format!("a name or comment is longer than {MAX_TEXT} bytes")),
    }
}

/// The bits and the point type of an elementary type. `None` as type: known size, not readable.
fn elementary(name: &str) -> Option<(u64, Option<&'static str>)> {
    Some(match name.to_ascii_lowercase().as_str() {
        "bool" => (1, Some("bool")),
        "byte" | "usint" | "char" => (8, Some("uint8")),
        "sint" => (8, Some("int8")),
        "word" | "uint" => (16, Some("uint16")),
        "int" => (16, Some("int16")),
        "dword" | "udint" => (32, Some("uint32")),
        "dint" | "time" => (32, Some("int32")),
        "real" => (32, Some("float32")),
        "wchar" | "date" | "s5time" => (16, None),
        "tod" | "time_of_day" => (32, None),
        "lreal" | "lint" | "ulint" | "lword" | "ltime" | "ltod" | "ltime_of_day" | "ldt"
        | "date_and_time" | "dt" => (64, None),
        "dtl" => (96, None),
        _ => return None,
    })
}

/// The S7 address of a value of `bits` bits at bit `at`, in the area `prefix` (`DB1.DB`, `M`).
fn address(prefix: &str, at: u64, bits: u64) -> String {
    let byte = at / 8;
    match bits {
        1 if prefix.ends_with("DB") => format!("{prefix}X{byte}.{}", at % 8),
        1 => format!("{prefix}{byte}.{}", at % 8),
        8 => format!("{prefix}B{byte}"),
        16 => format!("{prefix}W{byte}"),
        _ => format!("{prefix}D{byte}"),
    }
}

/// The points of a PLC tag table exported as `.sdf`.
///
/// # Errors
/// The text is not such an export, or nothing in it can be read.
pub fn tags(sdf: &str) -> Result<Import, String> {
    let mut points = Points::default();
    for (i, line) in sdf.trim_start_matches('\u{feff}').lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        let fields = sdf_fields(line);
        let [name, addr, ty, ..] = fields.as_slice() else {
            return Err(format!(
                "line {}: expected name, address and data type",
                i + 1
            ));
        };
        let comment = fields.get(6).map_or("", String::as_str);
        points.tag(name, addr, ty, comment)?;
    }
    points.done()
}

/// Most bytes a workbook may unpack to.
const MAX_UNPACKED: u64 = 32 * 1024 * 1024;
/// Most rows that are looked at.
const MAX_ROWS: u32 = 100_000;
/// Longest name, address or comment that is taken: names are copied into every path below them.
const MAX_TEXT: usize = 1024;
/// Most bytes of cell text of one workbook: a shared string is copied once for each cell.
const MAX_TEXT_TOTAL: usize = 8 * 1024 * 1024;

/// The headings of the four columns that are read, in English and German.
const HEADINGS: [&[&str]; 4] = [
    &["name"],
    &["logical address", "address", "logische adresse", "adresse"],
    &["data type", "datentyp"],
    &["comment", "kommentar"],
];

/// The points of a PLC tag table exported as `.xlsx`. The columns are found by their headings in
/// the first row of the sheet `PLC Tags`, or of the first sheet.
///
/// # Errors
/// The bytes are not such a workbook, the headings are not there, or nothing in it can be read.
pub fn workbook(xlsx: &[u8]) -> Result<Import, String> {
    let bad = |e: &dyn std::fmt::Display| format!("not a readable .xlsx file: {e}");
    let mut archive = zip::ZipArchive::new(Cursor::new(xlsx)).map_err(|e| bad(&e))?;
    // The library refuses a file that is larger than the size given here.
    let mut unpacked = 0_u64;
    for i in 0..archive.len() {
        let size = archive.by_index_raw(i).map_err(|e| bad(&e))?.size();
        unpacked = unpacked.saturating_add(size);
    }
    if unpacked > MAX_UNPACKED {
        return Err("the workbook is too large".into());
    }
    let mut book: Xlsx<_> = Xlsx::new(Cursor::new(xlsx)).map_err(|e| bad(&e))?;
    let sheets = book.sheet_names();
    let sheet = sheets
        .iter()
        .find(|s| s.eq_ignore_ascii_case("PLC Tags"))
        .or_else(|| sheets.first())
        .ok_or("the workbook has no sheet")?
        .clone();
    // Cell by cell: a full grid would be as large as the farthest cell says.
    let mut cells = book.worksheet_cells_reader(&sheet).map_err(|e| bad(&e))?;
    let mut columns: [Option<u32>; 4] = [None; 4];
    let mut rows: BTreeMap<u32, [String; 4]> = BTreeMap::new();
    let mut header = None;
    let mut total = 0;
    while let Some(cell) = cells.next_cell().map_err(|e| bad(&e))? {
        let (row, column) = cell.get_position();
        let text = match cell.get_value() {
            DataRef::String(s) => s.trim(),
            DataRef::SharedString(s) => s.trim(),
            _ => continue,
        };
        if row >= *header.get_or_insert(row) + MAX_ROWS {
            return Err(format!("more than {MAX_ROWS} rows"));
        }
        if header == Some(row) {
            let heading = text.to_lowercase();
            for (slot, names) in columns.iter_mut().zip(HEADINGS) {
                if names.contains(&heading.as_str()) {
                    *slot = Some(column);
                }
            }
        } else if let Some(at) = columns.iter().position(|c| *c == Some(column)) {
            // Before the copy.
            fits([text])?;
            total += text.len();
            if total > MAX_TEXT_TOTAL {
                return Err("the workbook gives more text than an import takes".into());
            }
            rows.entry(row).or_default()[at] = text.to_owned();
        }
    }
    if columns[..3].iter().any(Option::is_none) {
        return Err(format!(
            "the sheet '{sheet}' needs the headings Name, Logical Address and Data Type in its first row"
        ));
    }
    let mut points = Points::default();
    for [name, addr, ty, comment] in rows.into_values() {
        if !name.is_empty() && !addr.is_empty() {
            points.tag(&name, &addr, &ty, &comment)?;
        }
    }
    points.done()
}

fn sdf_fields(line: &str) -> Vec<String> {
    let (mut all, mut field, mut inside) = (Vec::new(), String::new(), false);
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' if inside && chars.peek() == Some(&'"') => {
                chars.next();
                field.push('"');
            }
            '"' => inside = !inside,
            ',' if !inside => all.push(std::mem::take(&mut field)),
            _ => field.push(c),
        }
    }
    all.push(field);
    all
}

/// `%MD4` with `Real` becomes `MD4` with `float32`. German `E` and `A` become `I` and `Q`.
fn tag_address(addr: &str, ty: &str) -> Result<(String, &'static str), String> {
    let upper = addr.trim().trim_start_matches('%').to_ascii_uppercase();
    let upper = upper.strip_suffix(":P").unwrap_or(&upper);
    let mut chars = upper.chars();
    let area = match chars.next() {
        Some('M') => "M",
        Some('I' | 'E') => "I",
        Some('Q' | 'A') => "Q",
        _ => return Err("only inputs, outputs and flags are read".into()),
    };
    let rest = chars.as_str();
    let (width, offset) = match rest.chars().next() {
        Some('X') => (1, &rest[1..]),
        Some('B') => (8, &rest[1..]),
        Some('W') => (16, &rest[1..]),
        Some('D') => (32, &rest[1..]),
        _ => (1, rest),
    };
    let (bits, point) = elementary(ty.trim()).ok_or("unknown data type")?;
    let point = point.ok_or("this data type is not supported")?;
    if bits != width {
        return Err("the address width does not fit the data type".into());
    }
    let (byte, bit) = match offset.split_once('.') {
        Some((b, i)) if width == 1 => (b, i),
        None if width != 1 => (offset, "0"),
        _ => return Err("unreadable address".into()),
    };
    let byte: u64 = byte.parse().map_err(|_| "unreadable address")?;
    let bit: u64 = bit.parse().map_err(|_| "unreadable address")?;
    if bit > 7 || byte >= MAX_BITS / 8 {
        return Err("address out of range".into());
    }
    Ok((address(area, byte * 8 + bit, bits), point))
}

#[derive(Debug, PartialEq)]
enum Token {
    Word(String),
    /// `"name"`.
    Name(String),
    Punct(&'static str),
}

/// The tokens with their lines, and the `//` comment of each line that has one.
type Source = (Vec<(Token, usize)>, HashMap<usize, String>);

/// Splits a source into tokens. `{ ... }` attributes are dropped, but optimized access is noticed.
/// The text of a name or word of a source, not over [`MAX_TEXT`].
fn token(chars: &[char], line: usize) -> Result<String, String> {
    let text: String = chars.iter().take(MAX_TEXT + 1).collect();
    fits([text.as_str()]).map_err(|why| format!("line {line}: {why}"))?;
    Ok(text)
}

fn lex(source: &str) -> Result<Source, String> {
    let chars: Vec<char> = source.trim_start_matches('\u{feff}').chars().collect();
    let (mut tokens, mut comments) = (Vec::new(), HashMap::new());
    let (mut i, mut line) = (0, 1);
    let next = |i: usize| chars.get(i + 1).copied();
    let word = |c: char| c.is_alphanumeric() || matches!(c, '_' | '#' | '+' | '-');
    while i < chars.len() {
        let c = chars[i];
        match c {
            '\n' => line += 1,
            '/' if next(i) == Some('/') => {
                let start = i + 2;
                while i < chars.len() && chars[i] != '\n' {
                    i += 1;
                }
                // A longer comment is cut: it is copied to every point of its line.
                let text: String = chars[start..i].iter().take(MAX_TEXT / 4).collect();
                comments.insert(line, text.trim().to_owned());
                continue;
            }
            '(' if next(i) == Some('*') => {
                while i < chars.len() && !(chars[i] == '*' && next(i) == Some(')')) {
                    line += usize::from(chars[i] == '\n');
                    i += 1;
                }
                i += 1;
            }
            '{' => {
                let start = i;
                let mut inside = false;
                while i < chars.len() && (inside || chars[i] != '}') {
                    inside ^= chars[i] == '\'';
                    line += usize::from(chars[i] == '\n');
                    i += 1;
                }
                let attributes: String = chars[start..i]
                    .iter()
                    .filter(|c| !c.is_whitespace())
                    .collect();
                if attributes
                    .to_ascii_uppercase()
                    .contains("S7_OPTIMIZED_ACCESS:='TRUE'")
                {
                    return Err(format!(
                        "line {line}: the block has optimized access, so it has no fixed offsets; \
                         clear 'Optimized block access' in its properties, compile and export again"
                    ));
                }
            }
            '\'' => {
                i += 1;
                while i < chars.len() && chars[i] != '\'' {
                    // `$'` is a quote inside the string.
                    i += if chars[i] == '$' { 2 } else { 1 };
                }
            }
            '"' => {
                let start = i + 1;
                i += 1;
                while i < chars.len() && chars[i] != '"' && chars[i] != '\n' {
                    i += 1;
                }
                if chars.get(i) != Some(&'"') {
                    return Err(format!("line {line}: a quoted name is not closed"));
                }
                tokens.push((Token::Name(token(&chars[start..i], line)?), line));
            }
            ':' if next(i) == Some('=') => {
                tokens.push((Token::Punct(":="), line));
                i += 1;
            }
            '.' if next(i) == Some('.') => {
                tokens.push((Token::Punct(".."), line));
                i += 1;
            }
            ':' => tokens.push((Token::Punct(":"), line)),
            ';' => tokens.push((Token::Punct(";"), line)),
            '[' => tokens.push((Token::Punct("["), line)),
            ']' => tokens.push((Token::Punct("]"), line)),
            ',' => tokens.push((Token::Punct(","), line)),
            c if word(c) => {
                let start = i;
                while i < chars.len()
                    && (word(chars[i]) || (chars[i] == '.' && next(i) != Some('.')))
                {
                    i += 1;
                }
                tokens.push((Token::Word(token(&chars[start..i], line)?), line));
                continue;
            }
            _ => {}
        }
        i += 1;
    }
    Ok((tokens, comments))
}

#[derive(Debug, Clone)]
enum Type {
    Elementary(u64, Option<&'static str>, String),
    Text(u64),
    WideText(u64),
    Array(i64, i64, Box<Type>),
    Struct(Vec<Member>),
    Udt(String),
}

#[derive(Debug, Clone)]
struct Member {
    name: String,
    ty: Type,
    comment: String,
}

struct Parser {
    tokens: Vec<(Token, usize)>,
    comments: HashMap<usize, String>,
    at: usize,
}

impl Parser {
    fn line(&self) -> usize {
        self.tokens
            .get(self.at.min(self.tokens.len().saturating_sub(1)))
            .map_or(1, |t| t.1)
    }

    fn fail<T>(&self, what: &str) -> Result<T, String> {
        Err(format!("line {}: {what}", self.line()))
    }

    fn peek(&self) -> Option<&Token> {
        self.tokens.get(self.at).map(|t| &t.0)
    }

    fn is_word(&self, word: &str) -> bool {
        matches!(self.peek(), Some(Token::Word(w)) if w.eq_ignore_ascii_case(word))
    }

    fn eat_word(&mut self, word: &str) -> bool {
        let found = self.is_word(word);
        self.at += usize::from(found);
        found
    }

    fn punct(&mut self, punct: &str) -> bool {
        let found = matches!(self.peek(), Some(Token::Punct(p)) if *p == punct);
        self.at += usize::from(found);
        found
    }

    fn expect(&mut self, punct: &str) -> Result<(), String> {
        if self.punct(punct) {
            Ok(())
        } else {
            self.fail(&format!("expected '{punct}'"))
        }
    }

    fn name(&mut self) -> Result<String, String> {
        match self.peek() {
            Some(Token::Word(w) | Token::Name(w)) => {
                let name = w.clone();
                self.at += 1;
                Ok(name)
            }
            _ => self.fail("expected a name"),
        }
    }

    fn number(&mut self) -> Result<i64, String> {
        let name = self.name()?;
        match name.parse() {
            Ok(n) => Ok(n),
            Err(_) => self.fail(&format!("'{name}' is not a number")),
        }
    }

    /// The members up to `end`, which is consumed.
    fn members(&mut self, end: &str, depth: usize) -> Result<Vec<Member>, String> {
        let mut all = Vec::new();
        while !self.eat_word(end) {
            let name = self.name()?;
            self.expect(":")?;
            let ty = self.ty(depth)?;
            if self.punct(":=") {
                while self.peek().is_some() && !matches!(self.peek(), Some(Token::Punct(";"))) {
                    self.at += 1;
                }
            }
            let comment = self.comments.get(&self.line()).cloned().unwrap_or_default();
            self.expect(";")?;
            all.push(Member { name, ty, comment });
        }
        Ok(all)
    }

    fn ty(&mut self, depth: usize) -> Result<Type, String> {
        if depth == MAX_DEPTH {
            return self.fail("nested too deeply");
        }
        if let Some(Token::Name(name)) = self.peek() {
            let name = name.clone();
            self.at += 1;
            return Ok(Type::Udt(name));
        }
        let word = self.name()?;
        let lower = word.to_ascii_lowercase();
        Ok(match lower.as_str() {
            "struct" => Type::Struct(self.members("END_STRUCT", depth + 1)?),
            "array" => {
                self.expect("[")?;
                let low = self.number()?;
                self.expect("..")?;
                let high = self.number()?;
                if !self.punct("]") {
                    return self.fail("arrays with more than one dimension are not supported");
                }
                if !self.eat_word("of") {
                    return self.fail("expected 'of'");
                }
                if high < low || high.saturating_sub(low) >= 65_536 {
                    return self.fail("the array bounds are out of range");
                }
                Type::Array(low, high, Box::new(self.ty(depth + 1)?))
            }
            "string" | "wstring" => {
                let mut length = 254;
                if self.punct("[") {
                    length = self.number()?;
                    self.expect("]")?;
                }
                let Ok(length) = u64::try_from(length) else {
                    return self.fail("the string length is out of range");
                };
                if lower == "string" && (1..=254).contains(&length) {
                    Type::Text(length)
                } else if lower == "wstring" && (1..=16_382).contains(&length) {
                    Type::WideText(length)
                } else {
                    return self.fail("the string length is out of range");
                }
            }
            _ => match elementary(&word) {
                Some((bits, point)) => Type::Elementary(bits, point, word),
                None => return self.fail(&format!("unknown data type '{word}'")),
            },
        })
    }
}

struct Layout<'a> {
    types: &'a HashMap<String, Type>,
    prefix: String,
    points: Points,
    at: u64,
    placed: usize,
}

impl Layout<'_> {
    /// Moves to the next multiple of `bits`.
    fn align(&mut self, bits: u64) {
        self.at = self.at.div_ceil(bits) * bits;
    }

    fn take(&mut self, bits: u64) -> Result<u64, String> {
        let start = self.at;
        self.at += bits;
        if self.at > MAX_BITS {
            return Err("the block is larger than 64 KiB".into());
        }
        Ok(start)
    }

    fn place(
        &mut self,
        ty: &Type,
        names: &mut Vec<String>,
        comment: &str,
        depth: usize,
    ) -> Result<(), String> {
        if depth == MAX_DEPTH {
            return Err("types are nested too deeply".into());
        }
        self.placed += 1;
        if self.placed > MAX_PLACED {
            return Err("the block has too many members".into());
        }
        match ty {
            Type::Elementary(bits, point, name) => {
                if *bits > 1 {
                    self.align(if *bits == 8 { 8 } else { 16 });
                }
                let start = self.take(*bits)?;
                match point {
                    Some(point) => {
                        let address = address(&self.prefix, start, *bits);
                        self.points.add(names, &address, point, comment)?;
                    }
                    None => self.skip(names, &format!("{name} is not supported")),
                }
            }
            Type::Text(length) => {
                self.align(16);
                let start = self.take((length + 2) * 8)?;
                let address = format!("{}B{}/{length}", self.prefix, start / 8);
                self.points.add(names, &address, "string", comment)?;
            }
            Type::WideText(length) => {
                self.align(16);
                self.take((length * 2 + 4) * 8)?;
                self.skip(names, "WString is not supported");
            }
            Type::Array(low, high, of) => {
                self.align(16);
                for i in *low..=*high {
                    names.push(i.to_string());
                    let placed = self.place(of, names, comment, depth + 1);
                    names.pop();
                    placed?;
                }
                self.align(16);
            }
            Type::Struct(members) => {
                self.align(16);
                for m in members {
                    names.push(m.name.clone());
                    let placed = self.place(&m.ty, names, &m.comment, depth + 1);
                    names.pop();
                    placed?;
                }
                self.align(16);
            }
            Type::Udt(name) => {
                let types = self.types;
                let ty = types.get(name).ok_or_else(|| {
                    format!(
                        "type \"{name}\" is not in the file: generate the source with all \
                         dependent blocks (instance blocks of function blocks are not supported)"
                    )
                })?;
                self.place(ty, names, comment, depth + 1)?;
            }
        }
        Ok(())
    }

    fn skip(&mut self, names: &[String], why: &str) {
        let skipped = format!("{}: {why}", names.join("/"));
        self.points.out.skipped.push(skipped);
    }
}

/// The points of the data block in `source`, as block number `db`.
///
/// # Errors
/// The block has optimized access, the text is not understood, or a type is missing.
pub fn data_block(source: &str, db: u16) -> Result<Import, String> {
    if db == 0 {
        return Err("data block numbers start at 1".into());
    }
    let (tokens, comments) = lex(source)?;
    let mut parser = Parser {
        tokens,
        comments,
        at: 0,
    };
    let mut types = HashMap::new();
    let mut block: Option<Type> = None;
    while parser.peek().is_some() {
        if parser.eat_word("TYPE") {
            let name = parser.name()?;
            while parser.peek().is_some() && !parser.is_word("STRUCT") {
                parser.at += 1;
            }
            let ty = parser.ty(0)?;
            types.insert(name, ty);
        } else if parser.eat_word("DATA_BLOCK") {
            if block.is_some() {
                return parser.fail("the file has more than one data block");
            }
            parser.name()?;
            // Skip the header: title, version, retain.
            loop {
                if parser.eat_word("STRUCT") {
                    block = Some(Type::Struct(parser.members("END_STRUCT", 1)?));
                    break;
                }
                if parser.eat_word("VAR") {
                    parser.eat_word("RETAIN");
                    block = Some(Type::Struct(parser.members("END_VAR", 1)?));
                    break;
                }
                match parser.peek() {
                    Some(Token::Name(name)) => {
                        block = Some(Type::Udt(name.clone()));
                        break;
                    }
                    Some(_) if !parser.is_word("BEGIN") => parser.at += 1,
                    _ => return parser.fail("the data block declares nothing"),
                }
            }
            while parser.peek().is_some() && !parser.eat_word("END_DATA_BLOCK") {
                parser.at += 1;
            }
        } else {
            parser.at += 1;
        }
    }
    let block = block.ok_or("the file has no DATA_BLOCK")?;
    let mut layout = Layout {
        types: &types,
        prefix: format!("DB{db}.DB"),
        points: Points::default(),
        at: 0,
        placed: 0,
    };
    layout.place(&block, &mut Vec::new(), "", 0)?;
    layout.points.done()
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn rows(import: &Import) -> Vec<String> {
        let points = crate::csv::points(&import.csv).unwrap();
        points
            .iter()
            .map(|p| {
                let text = |k: &str| p.get(k).and_then(|v| v.as_str()).unwrap_or("").to_owned();
                format!("{} {} {}", text("path"), text("address"), text("type"))
            })
            .collect()
    }

    #[test]
    fn a_tag_table_gives_inputs_outputs_and_flags() {
        let sdf = concat!(
            "\"Tag_1\",\"%I0.0\",\"Bool\",\"True\",\"True\",\"False\",\"Door, front\",\"\",\"True\"\r\n",
            "\"Motor Drehzahl ü\",\"%MW10\",\"Int\",\"True\",\"True\",\"False\",\"\",\"\",\"True\"\n",
            "\"Out\",\"%A1.3\",\"Bool\"\n",
            "\"Const_1\",\"CONSTANT\",\"Int\",\"\",\"\",\"\",\"c\",\"222\",\"\"\n",
            "\"Timer\",\"%T1\",\"Timer\"\n",
            "\"Wrong\",\"%MB4\",\"Real\"\n",
        );
        let import = tags(sdf).unwrap();
        assert_eq!(
            rows(&import),
            [
                "Tag_1 I0.0 bool",
                "Motor_Drehzahl_ue MW10 int16",
                "Out Q1.3 bool"
            ]
        );
        assert!(import.csv.contains("Door, front"), "{}", import.csv);
        assert!(import.csv.contains("Motor Drehzahl ü"), "{}", import.csv);
        assert_eq!(import.skipped.len(), 2, "{:?}", import.skipped);
    }

    const BLOCK: &str = r#"
TYPE "Motor"
VERSION : 0.1
   STRUCT
      on : Bool;
      speed : Int;
   END_STRUCT;
END_TYPE

DATA_BLOCK "Press"
{ S7_Optimized_Access := 'FALSE' }
VERSION : 0.1
NON_RETAIN
   STRUCT
      flag : Bool;   // door closed
      run : Bool := TRUE;
      b : Byte;
      i : Int;
      r { ExternalWritable := 'False'} : Real;
      s : String[5] := 'a;$'b';
      c : Char;
      arr : Array[0..2] of Bool;
      ab : Array[1..3] of Byte;
      st : Struct
         x : Bool;
         y : Int;
      END_STRUCT;
      l : LReal;
      u : "Motor";
      last : Bool;
   END_STRUCT;

BEGIN
   flag := FALSE;
END_DATA_BLOCK
"#;

    #[test]
    fn a_data_block_is_laid_out_as_with_standard_access() {
        let import = data_block(BLOCK, 7).unwrap();
        assert_eq!(
            rows(&import),
            [
                "flag DB7.DBX0.0 bool",
                "run DB7.DBX0.1 bool",
                "b DB7.DBB1 uint8",
                "i DB7.DBW2 int16",
                "r DB7.DBD4 float32",
                "s DB7.DBB8/5 string",
                "c DB7.DBB15 uint8",
                "arr/0 DB7.DBX16.0 bool",
                "arr/1 DB7.DBX16.1 bool",
                "arr/2 DB7.DBX16.2 bool",
                "ab/1 DB7.DBB18 uint8",
                "ab/2 DB7.DBB19 uint8",
                "ab/3 DB7.DBB20 uint8",
                "st/x DB7.DBX22.0 bool",
                "st/y DB7.DBW24 int16",
                "u/on DB7.DBX34.0 bool",
                "u/speed DB7.DBW36 int16",
                "last DB7.DBX38.0 bool",
            ]
        );
        assert_eq!(import.skipped, ["l: LReal is not supported"]);
        assert!(import.csv.contains("door closed"));
    }

    #[test]
    fn what_would_need_a_guess_is_refused() {
        let why = |source: &str| data_block(source, 1).unwrap_err();
        let optimized = BLOCK.replace("'FALSE'", "'TRUE'");
        assert!(why(&optimized).contains("optimized access"));
        let unknown = BLOCK.replace("b : Byte", "b : Variant");
        assert!(why(&unknown).contains("unknown data type"));
        let missing = BLOCK.replace("u : \"Motor\"", "u : \"Other\"");
        assert!(why(&missing).contains("is not in the file"));
        let loop_type = "TYPE \"A\" STRUCT a : \"A\"; END_STRUCT; END_TYPE \
                         DATA_BLOCK \"d\" \"A\" BEGIN END_DATA_BLOCK";
        assert!(why(loop_type).contains("nested too deeply"));
        assert!(why("nothing").contains("no DATA_BLOCK"));
    }

    #[test]
    fn names_that_become_equal_are_numbered() {
        let sdf = "\"a b\",\"%M0.0\",\"Bool\"\n\"a_b\",\"%M0.1\",\"Bool\"\n";
        assert_eq!(
            rows(&tags(sdf).unwrap()),
            ["a_b M0.0 bool", "a_b_2 M0.1 bool"]
        );
    }

    #[test]
    fn long_names_are_refused_before_they_are_copied() {
        let long = "n".repeat(MAX_TEXT + 1);
        let sdf = format!("\"{long}\",\"%M0.0\",\"Bool\"\n");
        assert!(tags(&sdf).unwrap_err().contains("longer than"));
        let db =
            format!("DATA_BLOCK \"d\" STRUCT \"{long}\" : Bool; END_STRUCT; BEGIN END_DATA_BLOCK");
        assert!(data_block(&db, 1).unwrap_err().contains("longer than"));
        let rows: [&[&str]; 2] = [
            &["Name", "Logical Address", "Data Type"],
            &[&long, "%M0.0", "Bool"],
        ];
        assert!(workbook(&book(&rows)).unwrap_err().contains("longer than"));
    }

    #[test]
    fn a_workbook_with_too_much_text_is_refused() {
        let name = "n".repeat(MAX_TEXT);
        let row: &[&str] = &[&name, "%M0.0", "Bool"];
        let mut rows = vec![&["Name", "Logical Address", "Data Type"][..]];
        rows.resize(MAX_TEXT_TOTAL / MAX_TEXT + 2, row);
        assert!(workbook(&book(&rows)).unwrap_err().contains("more text"));
    }

    /// A workbook as small as the format allows, with inline strings.
    fn book(rows: &[&[&str]]) -> Vec<u8> {
        use std::io::Write;
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let mut part = |name: &str, xml: String| {
            zip.start_file(name, zip::write::SimpleFileOptions::default())
                .unwrap();
            zip.write_all(xml.as_bytes()).unwrap();
        };
        part(
            "_rels/.rels",
            r#"<Relationships><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/></Relationships>"#.into(),
        );
        part(
            "xl/workbook.xml",
            r#"<workbook xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets><sheet name="PLC Tags" sheetId="1" r:id="rId1"/></sheets></workbook>"#.into(),
        );
        part(
            "xl/_rels/workbook.xml.rels",
            r#"<Relationships><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/></Relationships>"#.into(),
        );
        let mut sheet = String::from("<worksheet><sheetData>");
        for (r, row) in rows.iter().enumerate() {
            sheet.push_str(&format!("<row r=\"{}\">", r + 1));
            for (c, cell) in row.iter().enumerate() {
                let column = char::from(b'A' + u8::try_from(c).unwrap());
                sheet.push_str(&format!(
                    "<c r=\"{column}{}\" t=\"inlineStr\"><is><t>{cell}</t></is></c>",
                    r + 1
                ));
            }
            sheet.push_str("</row>");
        }
        sheet.push_str("</sheetData></worksheet>");
        part("xl/worksheets/sheet1.xml", sheet);
        zip.finish().unwrap().into_inner()
    }

    #[test]
    fn nested_arrays_of_nothing_are_refused_and_not_counted_out() {
        let nothing = "Array[0..65535] of ".repeat(3);
        let source = format!(
            "DATA_BLOCK \"d\"\nSTRUCT\n x : {nothing} STRUCT END_STRUCT;\nEND_STRUCT;\nBEGIN\nEND_DATA_BLOCK"
        );
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || tx.send(data_block(&source, 1).err()));
        let error = rx
            .recv_timeout(std::time::Duration::from_secs(20))
            .expect("still counting");
        assert!(error.unwrap().contains("too many"));
    }

    #[test]
    fn a_workbook_is_read_by_its_headings() {
        let found = workbook(&book(&[
            &["Name", "Path", "Data Type", "Logical Address", "Comment"],
            &[
                "Oil temp",
                "Default tag table",
                "Real",
                "%MD4",
                "in degrees",
            ],
            &["Odd", "Default tag table", "DTL", "%MD8", ""],
        ]))
        .unwrap();
        assert_eq!(
            found.csv,
            "path,address,type,description\nOil_temp,MD4,float32,\"Oil temp: in degrees\"\n"
        );
        assert_eq!(found.skipped.len(), 1);
        let german = book(&[&["Name", "Datentyp", "Adresse"], &["A", "Bool", "%E0.0"]]);
        assert!(workbook(&german).unwrap().csv.contains("A,I0.0,bool"));
        let none = workbook(&book(&[&["a", "b"]])).unwrap_err();
        assert!(none.contains("headings"), "{none}");
        assert!(workbook(b"not a zip").is_err());
    }
}
