//! Changes one item of `connections` or `sinks` in the config text (FR-U04, ADR-0031).
//!
//! Only the lines of that item are written anew. The result is parsed again and refused unless
//! it holds exactly what was asked, so a mistake here gives an error and never a changed file.
//!
//! Values are "as written": a plain scalar that is not in the usual form of its type (`007`,
//! `yes`, `1.50`) is a string with that text, which is what the daemon reads for a text field.
//! So are numbers a browser would change on the way: `5.0` and integers beyond ±2^53.
//! Equal values are therefore equal in spelling too.

use std::collections::{HashMap, HashSet, VecDeque};
use std::fmt::Write as _;

use serde::de::{Deserialize, Deserializer, MapAccess, SeqAccess, Visitor};
use serde_json::{Map, Number, Value};
use serde_saphyr::{NonFiniteFloatPolicy, Spanned};

use crate::MAX_CONFIG_BYTES;
use crate::error::ConfigError;
use crate::refs::syntax_error;

/// Which list an item is in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ItemKind {
    /// `connections`.
    Connection,
    /// `sinks`.
    Sink,
}

impl ItemKind {
    fn key(self) -> &'static str {
        match self {
            Self::Connection => "connections",
            Self::Sink => "sinks",
        }
    }
}

/// One change of one item.
#[derive(Debug, Clone, PartialEq, serde::Deserialize)]
#[serde(tag = "op", rename_all = "lowercase")]
pub enum Change {
    /// Appends an item.
    Add {
        /// The list.
        kind: ItemKind,
        /// The new item.
        value: Value,
    },
    /// Writes an item anew. Comments inside it are lost.
    Replace {
        /// The list.
        kind: ItemKind,
        /// The id the item has now.
        id: String,
        /// The new item.
        value: Value,
    },
    /// Removes an item.
    Remove {
        /// The list.
        kind: ItemKind,
        /// The id of the item.
        id: String,
    },
}

/// One item as written in the file, templates not expanded.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct Item {
    /// The `id`, empty when there is none.
    pub id: String,
    /// The whole item.
    pub value: Value,
    /// Whether [`change`] can address it: a block style list and an id that no other item has.
    pub editable: bool,
}

/// Why a change was not made. The text is then left as it is.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum EditError {
    /// The text is not a config file this can read. Messages may quote it: do not log them.
    #[error(transparent)]
    Unparsable(#[from] ConfigError),
    /// No item of this list has that id.
    #[error("there is no item with this id")]
    NotFound,
    /// The id is, or would be, on more than one item.
    #[error("more than one item would have this id")]
    Duplicate,
    /// The list is written in a way forms do not edit, such as `[...]`.
    #[error("the list is in flow style; use the YAML editor")]
    FlowStyle,
    /// The result would not be exactly what was asked, for example because another item uses an
    /// anchor of this one.
    #[error("this change would alter more than the item; use the YAML editor")]
    WouldChangeMore,
    /// The new value or the result is over [`MAX_CONFIG_BYTES`], or the value is nested deeper
    /// than [`MAX_DEPTH`].
    #[error("the value or the result is too large or nested too deeply")]
    TooLarge,
}

/// Lists and mappings inside each other that a requested value may have, itself included.
const MAX_DEPTH: usize = 32;

/// Every written line repeats the list's indent: far beyond what a hand-written file has.
const MAX_INDENT: usize = 64;

/// Whether a requested value is small enough to write out: the memory that takes grows with the
/// size times the depth.
fn within_limits(value: &Value) -> bool {
    fn shallow(value: &Value, left: usize) -> bool {
        let below = |v| left > 0 && shallow(v, left - 1);
        match value {
            Value::Array(a) => left > 0 && a.iter().all(below),
            Value::Object(m) => left > 0 && m.values().all(below),
            _ => true,
        }
    }
    shallow(value, MAX_DEPTH) && serde_json::to_writer(Room(MAX_CONFIG_BYTES), value).is_ok()
}

/// Takes this many bytes and then fails.
struct Room(u64);

impl std::io::Write for Room {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        let left = self.0.checked_sub(bytes.len() as u64);
        self.0 = left.ok_or(std::io::ErrorKind::FileTooLarge)?;
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// The connections, the sinks and the template names of a config text.
///
/// # Errors
/// The text is not YAML with a mapping at the top and lists for `connections` and `sinks`, or is
/// too large. Messages may quote the text: do not log them.
#[allow(clippy::type_complexity)] // the three lists a form needs
pub fn items(text: &str) -> Result<(Vec<Item>, Vec<Item>, Vec<String>), ConfigError> {
    let body = text.strip_prefix('\u{feff}').unwrap_or(text);
    let root = parse(body)?;
    let lines: Vec<&str> = body.split_inclusive('\n').collect();
    let section = |kind: ItemKind| -> Result<Vec<Item>, ConfigError> {
        let nodes = list(&root, kind)?;
        let block = matches!(
            locate(&lines, kind.key(), nodes.len()),
            Ok(Place::Block(..))
        );
        let values: Vec<Value> = nodes.iter().map(Node::value).collect();
        let ids: Vec<String> = values.iter().map(id_of).collect();
        let mut uses: HashMap<&str, usize> = HashMap::new();
        for id in &ids {
            *uses.entry(id).or_default() += 1;
        }
        Ok(values
            .into_iter()
            .zip(&ids)
            .map(|(value, id)| Item {
                id: id.clone(),
                value,
                editable: block && !id.is_empty() && uses[id.as_str()] == 1,
            })
            .collect())
    };
    let templates = match root.get("templates").map(|n| &n.kind) {
        Some(Kind::Map(entries)) => entries.iter().map(|(name, _)| name.clone()).collect(),
        _ => Vec::new(),
    };
    Ok((
        section(ItemKind::Connection)?,
        section(ItemKind::Sink)?,
        templates,
    ))
}

/// The text with one item added, replaced or removed. Everything outside that item stays byte
/// for byte, and a replacement that changes nothing returns the input.
///
/// # Errors
/// See [`EditError`].
pub fn change(text: &str, change: &Change) -> Result<String, EditError> {
    let (kind, id, new) = match change {
        Change::Add { kind, value } => (*kind, None, Some(value)),
        Change::Replace { kind, id, value } => (*kind, Some(id), Some(value)),
        Change::Remove { kind, id } => (*kind, Some(id), None),
    };
    if new.is_some_and(|new| !within_limits(new)) {
        return Err(EditError::TooLarge);
    }
    let body = text.strip_prefix('\u{feff}').unwrap_or(text);
    let bom = &text[..text.len() - body.len()];
    let root = parse(body)?;
    let nodes = list(&root, kind)?;
    let mut values: Vec<Value> = nodes.iter().map(Node::value).collect();

    let at = match id {
        None => None,
        Some(id) => {
            let mut found = (0..values.len()).filter(|&i| id_of(&values[i]) == *id);
            let first = found.next().ok_or(EditError::NotFound)?;
            if found.next().is_some() {
                return Err(EditError::Duplicate);
            }
            Some(first)
        }
    };
    if let Some(new) = new {
        let wanted = id_of(new);
        let taken = |(i, v): (usize, &Value)| Some(i) != at && id_of(v) == wanted;
        if !wanted.is_empty() && values.iter().enumerate().any(taken) {
            return Err(EditError::Duplicate);
        }
        if at.is_some_and(|i| values[i] == as_read(new)) {
            return Ok(text.to_owned());
        }
    }

    let mut lines: Vec<String> = body.split_inclusive('\n').map(str::to_owned).collect();
    let place = locate(
        &body.split_inclusive('\n').collect::<Vec<_>>(),
        kind.key(),
        values.len(),
    )?;
    let eol = if body
        .split_once('\n')
        .is_some_and(|(l, _)| l.ends_with('\r'))
    {
        "\r\n"
    } else {
        "\n"
    };
    let item = |indent: usize, old: Option<&Node>| -> Vec<String> {
        new.map_or_else(Vec::new, |new| {
            emit(new, old, true)
                .into_iter()
                .enumerate()
                .map(|(i, line)| {
                    let lead = if i == 0 { "- " } else { "  " };
                    format!("{:indent$}{lead}{line}", "")
                })
                .collect()
        })
    };

    match (at, place) {
        (Some(i), Place::Block(spans, indent)) => {
            let (start, mut end) = spans[i];
            // Comments indented under the entry go with it. A blank line or a lower indent
            // ends them: that may be about what follows.
            while new.is_none()
                && lines
                    .get(end)
                    .is_some_and(|l| quiet(l) && !l.trim().is_empty() && indent_of(l) > indent + 1)
            {
                end += 1;
            }
            if new.is_none() && values.len() == 1 {
                // An empty block list reads as null: say `[]` on the key line.
                lines.drain(start..end);
                let key = key_line(&body.split_inclusive('\n').collect::<Vec<_>>(), kind.key())
                    .ok_or(EditError::FlowStyle)?
                    .0;
                let line = &lines[key];
                let cut = comment_at(line.trim_end_matches(['\r', '\n']));
                let (head, tail) = line.split_at(cut);
                lines[key] = format!("{} []{tail}", head.trim_end());
                unterminate(&mut lines, start, body);
            } else {
                splice(&mut lines, start..end, item(indent, Some(&nodes[i])), eol);
                if new.is_none() {
                    unterminate(&mut lines, start, body);
                }
            }
        }
        (None, Place::Block(spans, indent)) => {
            let end = spans.last().map_or(0, |s| s.1);
            splice(&mut lines, end..end, item(indent, None), eol);
        }
        (None, Place::Empty(key)) => {
            let line = &lines[key];
            let bare = line.trim_end_matches(['\r', '\n']);
            let terminator = line[bare.len()..].to_owned();
            let cut = comment_at(bare);
            let (head, comment) = bare.split_at(cut);
            let head = head.trim_end();
            let head = ["[]", "~", "null", "Null", "NULL"]
                .iter()
                .find_map(|empty| head.strip_suffix(empty))
                .unwrap_or(head)
                .trim_end();
            lines[key] = format!("{head}{comment}{terminator}");
            splice(&mut lines, key + 1..key + 1, item(2, None), eol);
        }
        (None, Place::Missing) => {
            let mut block = vec![format!("{}:", kind.key())];
            block.extend(item(2, None));
            let end = lines.len();
            splice(&mut lines, end..end, block, eol);
        }
        (Some(_), Place::Empty(_) | Place::Missing) => return Err(EditError::FlowStyle),
    }

    let out = format!("{bom}{}", lines.concat());

    // The proof: parsed again, the file is the old one with just this change.
    match (at, new) {
        (Some(i), Some(new)) => values[i] = as_read(new),
        (Some(i), None) => {
            values.remove(i);
        }
        (None, Some(new)) => values.push(as_read(new)),
        (None, None) => {}
    }
    let mut expected = root.value();
    if let Value::Object(map) = &mut expected {
        map.insert(kind.key().to_owned(), Value::Array(values));
    } else {
        expected = Value::Object(Map::from_iter([(
            kind.key().to_owned(),
            Value::Array(values),
        )]));
    }
    if out.len() as u64 > MAX_CONFIG_BYTES {
        return Err(EditError::TooLarge);
    }
    let got = parse(&out[bom.len()..]).map_err(|_| EditError::WouldChangeMore)?;
    if got.value() == expected {
        Ok(out)
    } else {
        Err(EditError::WouldChangeMore)
    }
}

/// Puts `new` in place of `range`, keeping whether the file ends with a line end.
fn splice(lines: &mut Vec<String>, range: std::ops::Range<usize>, new: Vec<String>, eol: &str) {
    if new.is_empty() {
        lines.drain(range);
        return;
    }
    let open = |line: &String| !line.ends_with('\n');
    // The line that will be before or at the end of the new block had no line end.
    let mut terminate_last = true;
    if range.is_empty() {
        if let Some(before) = range.start.checked_sub(1).and_then(|i| lines.get_mut(i))
            && open(before)
        {
            before.push_str(eol);
            terminate_last = false;
        }
    } else if lines.get(range.end - 1).is_some_and(open) {
        terminate_last = false;
    }
    let count = new.len();
    let new = new.into_iter().enumerate().map(|(i, mut line)| {
        if i + 1 < count || terminate_last {
            line.push_str(eol);
        }
        line
    });
    lines.splice(range, new);
}

/// After a removal at the end of a file without a final line end, takes the line end off.
fn unterminate(lines: &mut [String], removed_at: usize, body: &str) {
    if removed_at >= lines.len()
        && !body.ends_with('\n')
        && let Some(last) = lines.last_mut()
    {
        let len = last.trim_end_matches(['\r', '\n']).len();
        last.truncate(len);
    }
}

/// Where a list is in the text.
enum Place {
    /// Line ranges of the items and the column of their dash.
    Block(Vec<(usize, usize)>, usize),
    /// The key is there with nothing, `[]` or null, on this line.
    Empty(usize),
    Missing,
}

fn indent_of(line: &str) -> usize {
    line.len() - line.trim_start_matches(' ').len()
}

/// Blank or only a comment.
fn quiet(line: &str) -> bool {
    let t = line.trim();
    t.is_empty() || t.starts_with('#')
}

fn is_dash(line: &str) -> bool {
    line.trim_start_matches(' ')
        .strip_prefix('-')
        .is_some_and(|r| r.is_empty() || r.starts_with(char::is_whitespace))
}

/// Byte index of the comment in a line without its line end, or the length.
fn comment_at(line: &str) -> usize {
    line.find(" #")
        .or_else(|| line.find("\t#"))
        .unwrap_or(line.len())
}

/// The line of a top level key and what follows the colon, without anchor and comment.
fn key_line<'a>(lines: &[&'a str], key: &str) -> Option<(usize, &'a str)> {
    lines.iter().enumerate().find_map(|(i, line)| {
        let rest = [key.to_owned(), format!("'{key}'"), format!("\"{key}\"")]
            .iter()
            .find_map(|k| line.strip_prefix(k.as_str()))?;
        let rest = rest.trim_start().strip_prefix(':')?;
        if !rest.is_empty() && !rest.starts_with(char::is_whitespace) {
            return None;
        }
        let mut rest = rest.trim();
        if rest.starts_with('&') {
            rest = rest
                .split_once(char::is_whitespace)
                .map_or("", |r| r.1.trim_start());
        }
        if rest.starts_with('#') {
            rest = "";
        }
        Some((i, rest[..comment_at(rest)].trim_end()))
    })
}

fn locate(lines: &[&str], key: &str, count: usize) -> Result<Place, EditError> {
    let Some((at, rest)) = key_line(lines, key) else {
        // A key that is in the value but not on a line of its own is in a flow mapping.
        return if count == 0 {
            Ok(Place::Missing)
        } else {
            Err(EditError::FlowStyle)
        };
    };
    let first = (at + 1..lines.len()).find(|&i| !quiet(lines[i]));
    if count == 0 {
        let next_is_flow = first.is_some_and(|i| lines[i].trim_start().starts_with('['));
        return if matches!(rest, "" | "[]" | "~" | "null" | "Null" | "NULL") && !next_is_flow {
            Ok(Place::Empty(at))
        } else {
            Err(EditError::FlowStyle)
        };
    }
    let first = first
        .filter(|&i| rest.is_empty() && is_dash(lines[i]))
        .ok_or(EditError::FlowStyle)?;
    let indent = indent_of(lines[first]);
    if indent > MAX_INDENT {
        return Err(EditError::TooLarge);
    }
    let mut starts = Vec::new();
    let mut stop = lines.len();
    for (i, line) in lines.iter().enumerate().skip(first) {
        if quiet(line) || indent_of(line) > indent {
            continue;
        }
        if indent_of(line) == indent && is_dash(line) {
            starts.push(i);
        } else {
            stop = i;
            break;
        }
    }
    if starts.len() != count {
        return Err(EditError::FlowStyle);
    }
    let ends = starts.iter().skip(1).copied().chain([stop]);
    let spans = starts
        .iter()
        .zip(ends)
        .map(|(&start, mut end)| {
            // In a block scalar a deeper `#` line is text, not a comment.
            let block_scalar = lines[start..end].iter().filter(|l| !quiet(l)).any(|l| {
                l[..comment_at(l)]
                    .split_whitespace()
                    .last()
                    .is_some_and(|w| w.len() <= 3 && w.starts_with(['|', '>']))
            });
            while end > start + 1 {
                let line = lines[end - 1];
                if quiet(line)
                    && (line.trim().is_empty() || !block_scalar || indent_of(line) <= indent)
                {
                    end -= 1;
                } else {
                    break;
                }
            }
            (start, end)
        })
        .collect();
    Ok(Place::Block(spans, indent))
}

/// A parsed value that remembers how its scalars are written and the order of its keys.
struct Node<'s> {
    kind: Kind<'s>,
    /// The source of a scalar. For a collection only its first character matters: see `flow`.
    /// Borrowed: an alias repeats the source of its anchor.
    raw: &'s str,
}

enum Kind<'s> {
    Scalar(Value),
    Seq(Vec<Node<'s>>),
    Map(Vec<(String, Node<'s>)>),
}

impl<'s> Node<'s> {
    fn value(&self) -> Value {
        match &self.kind {
            Kind::Scalar(v) => v.clone(),
            Kind::Seq(s) => Value::Array(s.iter().map(Self::value).collect()),
            Kind::Map(m) => Value::Object(m.iter().map(|(k, v)| (k.clone(), v.value())).collect()),
        }
    }

    /// Written as `{...}` or `[...]`.
    fn flow(&self) -> bool {
        !matches!(self.kind, Kind::Scalar(_)) && self.raw.starts_with(['{', '['])
    }

    fn get(&self, key: &str) -> Option<&Self> {
        match &self.kind {
            Kind::Map(m) => m.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }

    fn new(parsed: Spanned<Parsed>, source: &'s str) -> Self {
        let span = parsed.defined.span();
        let raw = span
            .byte_offset()
            .zip(span.byte_len())
            .and_then(|(from, len)| {
                let from = usize::try_from(from).ok()?;
                source.get(from..from.checked_add(usize::try_from(len).ok()?)?)
            })
            .unwrap_or_default();
        let kind = match parsed.value {
            Parsed::Scalar(value) => {
                // `yes`, `007` or `1.50` in plain style: keep the text. A tag or quotes
                // made it what it is. A long source (a tagged block scalar) is not kept: each
                // alias would copy it.
                let quoted =
                    raw.is_empty() || raw.len() > SHORT_SOURCE || raw.starts_with(['"', '\'']);
                Kind::Scalar(match value {
                    Value::Bool(b) if !quoted && raw != b.to_string() => raw.into(),
                    Value::Number(n) if !quoted => number(&n, raw),
                    // The parser spells `1e400` as `.inf`.
                    Value::String(s) if !quoted && matches!(&*s, ".inf" | "-.inf" | ".nan") => {
                        raw.into()
                    }
                    other => other,
                })
            }
            Parsed::Seq(s) => Kind::Seq(s.into_iter().map(|n| Self::new(n, source)).collect()),
            Parsed::Map(m) => Kind::Map(
                m.into_iter()
                    .map(|(k, n)| (k, Self::new(n, source)))
                    .collect(),
            ),
        };
        Self { kind, raw }
    }
}

/// Longest source of a scalar, in bytes, that is copied for its own sake.
const SHORT_SOURCE: usize = 128;

/// The largest integer a browser keeps exactly.
const EXACT: u64 = 1 << 53;

/// A number as a value when it is written the usual way and a browser keeps it, else its text.
fn number(n: &Number, raw: &str) -> Value {
    let kept = match n.as_f64() {
        Some(f) if n.is_f64() => {
            // `!!float 5`: the source without the tag is an integer.
            if let Ok(i) = raw.parse::<i64>()
                && i.to_string() == raw
                && i.unsigned_abs() <= EXACT
                && Number::from_f64(f) == raw.parse().ok().and_then(Number::from_f64)
            {
                return i.into();
            }
            f.fract() != 0.0
        }
        _ => {
            n.as_i64().is_some_and(|i| i.unsigned_abs() <= EXACT)
                || n.as_u64().is_some_and(|u| u <= EXACT)
        }
    };
    if kept && raw == n.to_string() {
        Value::Number(n.clone())
    } else {
        raw.into()
    }
}

/// How a requested value reads once written.
fn as_read(value: &Value) -> Value {
    match value {
        Value::Number(n) => number(n, &n.to_string()),
        Value::Array(a) => Value::Array(a.iter().map(as_read).collect()),
        Value::Object(m) => Value::Object(m.iter().map(|(k, v)| (k.clone(), as_read(v))).collect()),
        other => other.clone(),
    }
}

/// What the parser gives, before the source text is looked up.
enum Parsed {
    Scalar(Value),
    Seq(Vec<Spanned<Parsed>>),
    Map(Vec<(String, Spanned<Parsed>)>),
}

impl<'de> Deserialize<'de> for Parsed {
    fn deserialize<D: Deserializer<'de>>(de: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = Parsed;

            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("a YAML value")
            }
            fn visit_bool<E>(self, v: bool) -> Result<Parsed, E> {
                Ok(Parsed::Scalar(v.into()))
            }
            fn visit_i64<E>(self, v: i64) -> Result<Parsed, E> {
                Ok(Parsed::Scalar(v.into()))
            }
            fn visit_u64<E>(self, v: u64) -> Result<Parsed, E> {
                Ok(Parsed::Scalar(v.into()))
            }
            fn visit_i128<E>(self, v: i128) -> Result<Parsed, E> {
                Ok(Parsed::Scalar(v.to_string().into()))
            }
            fn visit_u128<E>(self, v: u128) -> Result<Parsed, E> {
                Ok(Parsed::Scalar(v.to_string().into()))
            }
            fn visit_f64<E: serde::de::Error>(self, v: f64) -> Result<Parsed, E> {
                serde_json::Number::from_f64(v)
                    .map(|n| Parsed::Scalar(Value::Number(n)))
                    .ok_or_else(|| E::custom("a number that is not finite"))
            }
            fn visit_str<E>(self, v: &str) -> Result<Parsed, E> {
                Ok(Parsed::Scalar(v.into()))
            }
            fn visit_unit<E>(self) -> Result<Parsed, E> {
                Ok(Parsed::Scalar(Value::Null))
            }
            fn visit_none<E>(self) -> Result<Parsed, E> {
                Ok(Parsed::Scalar(Value::Null))
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Parsed, A::Error> {
                let mut all = Vec::new();
                while let Some(v) = seq.next_element()? {
                    all.push(v);
                }
                Ok(Parsed::Seq(all))
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Parsed, A::Error> {
                let mut all = Vec::new();
                while let Some(entry) = map.next_entry()? {
                    all.push(entry);
                }
                Ok(Parsed::Map(all))
            }
        }
        de.deserialize_any(V)
    }
}

/// `.inf` and `1e400` are fine in a text field: read them as text, not as an error.
fn read_yaml(text: &str) -> Result<Spanned<Parsed>, serde_saphyr::Error> {
    let options = serde_saphyr::options! {
        non_finite_float_policy: NonFiniteFloatPolicy::AsString,
    };
    serde_saphyr::from_str_with_options(text, options)
}

/// The document. Its top is a mapping, or nothing.
fn parse(text: &str) -> Result<Node<'_>, ConfigError> {
    if text.len() as u64 > MAX_CONFIG_BYTES {
        return Err(ConfigError::single("", "file is larger than the limit"));
    }
    let parsed = read_yaml(text).map_err(|e| syntax_error(&e))?;
    let mut root = Node::new(parsed, text);
    match root.kind {
        Kind::Map(_) => Ok(root),
        Kind::Scalar(Value::Null) => {
            root.kind = Kind::Map(Vec::new());
            Ok(root)
        }
        _ => Err(ConfigError::single("", "expected a mapping at the top")),
    }
}

fn list<'a, 's>(root: &'a Node<'s>, kind: ItemKind) -> Result<&'a [Node<'s>], ConfigError> {
    match root.get(kind.key()).map(|n| &n.kind) {
        None | Some(Kind::Scalar(Value::Null)) => Ok(&[]),
        Some(Kind::Seq(items)) => Ok(items),
        Some(_) => Err(ConfigError::single(kind.key(), "expected a list")),
    }
}

fn id_of(value: &Value) -> String {
    match value.get("id") {
        Some(Value::String(s)) => s.clone(),
        Some(v @ (Value::Number(_) | Value::Bool(_))) => v.to_string(),
        _ => String::new(),
    }
}

/// The old entry of a sequence that a new one stands for, and whether there is one: the same
/// value, else the same `path` or `id`, else the same but for those, else the same place. Without one the last entry still
/// gives the style and key order.
fn matched<'a, 's>(new: &[Value], old: Option<&'a Node<'s>>) -> Vec<(Option<&'a Node<'s>>, bool)> {
    let Some(Node {
        kind: Kind::Seq(old),
        ..
    }) = old
    else {
        return vec![(None, false); new.len()];
    };
    let name = |v: &Value| {
        v.get("path")
            .or_else(|| v.get("id"))
            .and_then(Value::as_str)
            .map(str::to_owned)
    };
    // Entries with the same name are told apart by the address.
    let place = |v: &Value| Some(format!("{}\n{}", name(v)?, v.get("address")?));
    // A renamed entry that also moved.
    let rest = |v: &Value| {
        let mut m = v.as_object()?.clone();
        m.remove("path");
        m.remove("id");
        Some(Value::Object(m).to_string())
    };
    let new: Vec<Value> = new.iter().map(as_read).collect();
    let before: Vec<Value> = old.iter().map(Node::value).collect();
    let mut found: Vec<Option<usize>> = vec![None; new.len()];
    let mut used = vec![false; old.len()];
    for key in [
        &|v: &Value| Some(v.to_string()) as Option<String>,
        &place as &dyn Fn(&Value) -> Option<String>,
        &name,
        &rest,
    ] {
        // Entries that did not move are theirs, whatever else looks the same.
        for (i, v) in new.iter().enumerate() {
            if found[i].is_none() && !used.get(i).copied().unwrap_or(true) {
                let k = key(v);
                if k.is_some() && k == key(&before[i]) {
                    found[i] = Some(i);
                    used[i] = true;
                }
            }
        }
        let mut free: HashMap<String, VecDeque<usize>> = HashMap::new();
        for (j, v) in before.iter().enumerate() {
            if let Some(k) = key(v).filter(|_| !used[j]) {
                free.entry(k).or_default().push_back(j);
            }
        }
        for (i, v) in new.iter().enumerate() {
            if found[i].is_none()
                && let Some(j) = key(v).and_then(|k| free.get_mut(&k)?.pop_front())
            {
                found[i] = Some(j);
                used[j] = true;
            }
        }
    }
    found
        .into_iter()
        .enumerate()
        .map(|(i, j)| {
            let j = j.or_else(|| (!used.get(i).copied().unwrap_or(true)).then_some(i));
            match j {
                Some(j) => (old.get(j), true),
                None => (old.last(), false),
            }
        })
        .collect()
}

/// The entries of a mapping node by key.
fn entries<'a, 's>(old: Option<&'a Node<'s>>) -> HashMap<&'a str, &'a Node<'s>> {
    match old {
        Some(Node {
            kind: Kind::Map(m), ..
        }) => m.iter().map(|(k, v)| (k.as_str(), v)).collect(),
        _ => HashMap::new(),
    }
}

/// Block style lines for a value, not indented. `old` gives the key order and the style, and
/// with `reuse` also the spelling of values that did not change.
fn emit(value: &Value, old: Option<&Node>, reuse: bool) -> Vec<String> {
    match value {
        Value::Object(map) if !map.is_empty() => {
            let by_key = entries(old);
            let mut lines = Vec::new();
            for key in ordered(map, old) {
                let value = &map[key];
                let before = by_key.get(key.as_str()).copied();
                let child = emit_below(value, before, reuse);
                let name = if plain(key) { key.clone() } else { quoted(key) };
                if nested(value) && !before.is_some_and(Node::flow) {
                    lines.push(format!("{name}:"));
                    lines.extend(child.into_iter().map(|l| format!("  {l}")));
                } else {
                    lines.push(format!("{name}: {}", child.concat()));
                }
            }
            lines
        }
        Value::Array(all) if !all.is_empty() => {
            let mut lines = Vec::new();
            for (value, (old, found)) in all.iter().zip(matched(all, old)) {
                for (j, line) in emit_below(value, old, reuse && found)
                    .into_iter()
                    .enumerate()
                {
                    lines.push(format!("{}{line}", if j == 0 { "- " } else { "  " }));
                }
            }
            lines
        }
        _ => vec![scalar(value, old.filter(|_| reuse), false)],
    }
}

/// A value inside an item stays in flow style when it was written so: block style for
/// thousands of one line points would pass the size limit of the file.
fn emit_below(value: &Value, old: Option<&Node>, reuse: bool) -> Vec<String> {
    if old.is_some_and(Node::flow) {
        vec![flow(value, old, reuse)]
    } else {
        emit(value, old, reuse)
    }
}

fn flow(value: &Value, old: Option<&Node>, reuse: bool) -> String {
    match value {
        Value::Object(map) if !map.is_empty() => {
            let by_key = entries(old);
            let all: Vec<String> = ordered(map, old)
                .into_iter()
                .map(|key| {
                    let name = if plain(key) { key.clone() } else { quoted(key) };
                    let before = by_key.get(key.as_str()).copied();
                    format!("{name}: {}", flow(&map[key], before, reuse))
                })
                .collect();
            format!("{{ {} }}", all.join(", "))
        }
        Value::Array(all) if !all.is_empty() => {
            let all: Vec<String> = all
                .iter()
                .zip(matched(all, old))
                .map(|(value, (old, found))| flow(value, old, reuse && found))
                .collect();
            format!("[{}]", all.join(", "))
        }
        _ => scalar(value, old.filter(|_| reuse), true),
    }
}

/// The keys in the order they had, then the new ones, the naming keys first.
fn ordered<'a>(map: &'a Map<String, Value>, old: Option<&Node>) -> Vec<&'a String> {
    let mut keys: Vec<&String> = Vec::with_capacity(map.len());
    if let Some(Node {
        kind: Kind::Map(m), ..
    }) = old
    {
        keys.extend(
            m.iter()
                .filter_map(|(k, _)| map.get_key_value(k).map(|e| e.0)),
        );
    }
    let had: HashSet<&String> = keys.iter().copied().collect();
    let mut fresh: Vec<&String> = map.keys().filter(|k| !had.contains(k)).collect();
    fresh.sort_by_key(|k| {
        ["id", "connector", "type", "asset", "path", "address"]
            .iter()
            .position(|first| first == k)
            .unwrap_or(usize::MAX)
    });
    keys.extend(fresh);
    keys
}

fn nested(value: &Value) -> bool {
    value.as_object().is_some_and(|m| !m.is_empty())
        || value.as_array().is_some_and(|a| !a.is_empty())
}

fn scalar(value: &Value, old: Option<&Node>, in_flow: bool) -> String {
    if let Some(Node { kind: Kind::Scalar(before), raw }) = old
        && !(in_flow && !raw.starts_with(['"', '\'']) && raw.contains([',', '[', ']', '{', '}']))
        && *before == as_read(value)
        && !raw.is_empty()
        && !raw.contains(['\n', '\r'])
        // The source of a tagged value does not include the tag: read it alone.
        && read_yaml(raw).is_ok_and(|p| Node::new(p, raw).value() == *before)
    {
        return (*raw).to_owned();
    }
    match value {
        Value::String(s) if plain(s) || number_text(s) => s.clone(),
        Value::String(s) => quoted(s),
        Value::Array(_) => "[]".to_owned(),
        Value::Object(_) => "{}".to_owned(),
        other => other.to_string(),
    }
}

/// Whether a string is a number that `items` gives as text (`5.0`, `1_000`, a big integer):
/// written plain, a number field reads it and a text field gets the same text.
fn number_text(s: &str) -> bool {
    let digits = s.strip_prefix('-').unwrap_or(s);
    read_yaml(s).is_ok_and(|p| {
        // The parser gives integers beyond 64 bits as text already.
        let number = matches!(p.value, Parsed::Scalar(Value::Number(_)))
            || (!digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()));
        number && matches!(Node::new(p, s).value(), Value::String(read) if read == s)
    })
}

/// Whether a string reads back as itself without quotes. Deliberately narrow.
fn plain(s: &str) -> bool {
    const WORDS: [&str; 11] = [
        "true", "false", "yes", "no", "on", "off", "y", "n", "null", "nan", "inf",
    ];
    s.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_' || c == '/')
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || " _./:-".contains(c))
        && !s.ends_with([' ', ':'])
        && !s.contains(": ")
        && !WORDS.iter().any(|w| s.eq_ignore_ascii_case(w))
}

/// A double quoted scalar.
fn quoted(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control()
                || matches!(
                    c,
                    '\u{2028}' | '\u{2029}' | '\u{feff}' | '\u{fffe}' | '\u{ffff}'
                ) =>
            {
                // Writing to a String cannot fail.
                let _ = write!(out, "\\u{:04x}", u32::from(c));
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}
