//! Reads the YAML files Paper, Spigot and Bukkit write and administrators edit by hand.
//!
//! Scalars are typed by the YAML 1.1 rules the Java servers use (`yes` and `on` are
//! booleans). Whatever cannot be taken is an error, so the caller never works from half a
//! file. Errors give a position and a fixed reason, never text from the file.

use std::collections::HashMap;
use std::fmt;
use std::io::Read;
use std::path::Path;

use saphyr_parser::{Event, Parser, ScalarStyle, Span, Tag};

/// The largest file read.
const MAX_BYTES: u64 = 1 << 20;
/// The deepest nesting accepted.
const MAX_DEPTH: usize = 64;
/// The most nodes and text bytes one file may expand to, alias copies included.
const MAX_WEIGHT: usize = 4 << 20;

/// A mapping's entries, in the order the keys were first written.
pub(crate) type Entries = Vec<(String, Node)>;

/// A value of a file. It has no `Debug`: a file may hold a secret.
#[derive(Clone)]
pub(crate) enum Node {
    /// An empty value, `~` or `null`.
    Null,
    /// A single value with the type YAML 1.1 gives it.
    Scalar { text: String, kind: Kind },
    /// A list.
    Seq(Vec<Node>),
    /// A mapping.
    Map(Entries),
}

/// The type of a scalar. A quoted scalar is always [`Kind::Text`].
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Text,
    Bool,
    Int,
    Float,
    Date,
    /// A plain `<<`, which merges another mapping when it is a key.
    Merge,
}

impl Node {
    /// The entry `key` of a mapping.
    pub(crate) fn get(&self, key: &str) -> Option<&Node> {
        match self {
            Node::Map(entries) => entries
                .iter()
                .find(|(name, _)| name == key)
                .map(|(_, value)| value),
            _ => None,
        }
    }

    /// The value as a switch, as Paper's configuration library converts it.
    pub(crate) fn truth(&self) -> Option<bool> {
        let Node::Scalar { text, kind } = self else {
            return None;
        };
        match kind {
            Kind::Int => Some(text != "0"),
            Kind::Float => Some(true),
            _ => match text.to_ascii_lowercase().as_str() {
                "true" | "t" | "yes" | "y" | "1" => Some(true),
                "false" | "f" | "no" | "n" | "0" => Some(false),
                // YAML itself reads an unquoted `on` or `off` as a boolean.
                "on" if *kind == Kind::Bool => Some(true),
                "off" if *kind == Kind::Bool => Some(false),
                _ => None,
            },
        }
    }

    /// The value as a whole number, a quoted number included.
    pub(crate) fn integer(&self) -> Option<i64> {
        match self {
            Node::Scalar {
                text,
                kind: Kind::Int | Kind::Text,
            } => parse_integer(text),
            _ => None,
        }
    }

    /// The value as a number, a quoted number included.
    pub(crate) fn number(&self) -> Option<f64> {
        let Node::Scalar { text, .. } = self else {
            return None;
        };
        #[allow(clippy::cast_precision_loss)]
        let whole = self.integer().map(|value| value as f64);
        whole.or_else(|| {
            let float: f64 = text.replace('_', "").parse().ok()?;
            float.is_finite().then_some(float)
        })
    }
}

/// A whole number in any of the YAML 1.1 spellings: `_` separators, `0x`, `0b` and octal.
fn parse_integer(text: &str) -> Option<i64> {
    let clean = text.replace('_', "");
    let (sign, digits) = match clean.as_bytes().first() {
        Some(b'-') => ("-", &clean[1..]),
        Some(b'+') => ("", &clean[1..]),
        _ => ("", clean.as_str()),
    };
    let (radix, digits) = if let Some(hex) = digits.strip_prefix("0x") {
        (16, hex)
    } else if let Some(binary) = digits.strip_prefix("0b") {
        (2, binary)
    } else if digits.len() > 1 && digits.starts_with('0') {
        (8, &digits[1..])
    } else {
        (10, digits)
    };
    if !digits.starts_with(|c: char| c.is_ascii_hexdigit()) {
        return None;
    }
    i64::from_str_radix(&format!("{sign}{digits}"), radix).ok()
}

/// The type of an unquoted scalar, `None` for a null.
fn plain_kind(text: &str) -> Option<Kind> {
    let kind = match text {
        "" | "~" | "null" | "Null" | "NULL" => return None,
        "yes" | "Yes" | "YES" | "no" | "No" | "NO" | "true" | "True" | "TRUE" | "false"
        | "False" | "FALSE" | "on" | "On" | "ON" | "off" | "Off" | "OFF" => Kind::Bool,
        "<<" => Kind::Merge,
        _ if parse_integer(text).is_some() => Kind::Int,
        _ if is_float(text) => Kind::Float,
        _ if is_date(text) => Kind::Date,
        _ => Kind::Text,
    };
    Some(kind)
}

fn is_float(text: &str) -> bool {
    let body = text.strip_prefix(['-', '+']).unwrap_or(text);
    if matches!(body, ".inf" | ".Inf" | ".INF" | ".nan" | ".NaN" | ".NAN") {
        return true;
    }
    body.starts_with(|c: char| c.is_ascii_digit() || c == '.')
        && body.contains(['.', 'e', 'E'])
        && body.replace('_', "").parse::<f64>().is_ok()
}

/// Whether the text begins like a YAML 1.1 timestamp (`2024-1-31`).
fn is_date(text: &str) -> bool {
    let mut parts = text.splitn(3, '-');
    let digits = |part: Option<&str>, least: usize, most: usize| {
        part.is_some_and(|part| {
            let count = part.chars().take_while(char::is_ascii_digit).count();
            (least..=most).contains(&count)
        })
    };
    digits(parts.next(), 4, 4) && digits(parts.next(), 1, 2) && digits(parts.next(), 1, 2)
}

/// Why a file could not be taken.
pub(crate) enum FileError {
    /// The operating system refused the file.
    Io(std::io::ErrorKind),
    /// The file is not one this reader takes.
    Refused(&'static str),
    /// The content is wrong at a position.
    Yaml {
        line: usize,
        column: usize,
        reason: &'static str,
    },
}

impl fmt::Display for FileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(kind) => write!(f, "cannot be read ({kind})"),
            Self::Refused(reason) => f.write_str(reason),
            Self::Yaml {
                line,
                column,
                reason,
            } => write!(f, "line {line}, column {column}: {reason}"),
        }
    }
}

/// Reads `path` as a mapping, or `None` when nothing has that name. A link to nothing, a
/// directory, an unreadable or oversized file and broken content are all errors.
pub(crate) fn read(path: &Path) -> Result<Option<Node>, FileError> {
    match std::fs::symlink_metadata(path) {
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(FileError::Io(error.kind())),
    }
    let metadata = std::fs::metadata(path).map_err(|error| FileError::Io(error.kind()))?;
    if !metadata.is_file() {
        return Err(FileError::Refused("is not a regular file"));
    }
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .and_then(|file| file.take(MAX_BYTES + 1).read_to_end(&mut bytes))
        .map_err(|error| FileError::Io(error.kind()))?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err(FileError::Refused("is larger than 1 MiB"));
    }
    let text = String::from_utf8(bytes).map_err(|_| FileError::Refused("is not UTF-8"))?;
    parse(&text).map(Some)
}

/// Parses one document whose top level is a mapping; an empty one is an empty mapping.
pub(crate) fn parse(text: &str) -> Result<Node, FileError> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut builder = Builder::default();
    for item in Parser::new_from_str(text) {
        let (event, span) = item.map_err(|error| FileError::Yaml {
            line: error.marker().line(),
            column: error.marker().col() + 1,
            reason: "not valid YAML",
        })?;
        builder.take(event).map_err(|reason| refuse(span, reason))?;
    }
    match builder.root {
        None | Some(Node::Null) => Ok(Node::Map(Vec::new())),
        Some(root @ Node::Map(_)) => Ok(root),
        Some(_) => Err(FileError::Refused("the top level is not a mapping")),
    }
}

fn refuse(span: Span, reason: &'static str) -> FileError {
    FileError::Yaml {
        line: span.start.line(),
        column: span.start.col() + 1,
        reason,
    }
}

/// A mapping being built.
#[derive(Default)]
struct Table {
    entries: Entries,
    index: HashMap<String, usize>,
}

impl Table {
    /// Adds the entry; a repeated key keeps its place and takes the new value.
    fn put(&mut self, key: String, value: Node) {
        if let Some(&at) = self.index.get(&key) {
            self.entries[at].1 = value;
        } else {
            self.index.insert(key.clone(), self.entries.len());
            self.entries.push((key, value));
        }
    }

    fn put_if_absent(&mut self, key: String, value: Node) {
        if !self.index.contains_key(&key) {
            self.put(key, value);
        }
    }
}

/// The next thing a mapping expects.
enum Slot {
    Key,
    Value(String),
    Merge,
}

enum Open {
    Seq(Vec<Node>),
    Map {
        own: Table,
        merged: Table,
        slot: Slot,
    },
}

/// A finished value with what it costs and how deep it goes.
#[derive(Clone)]
struct Done {
    node: Node,
    weight: usize,
    height: usize,
}

struct Frame {
    open: Open,
    anchor: usize,
    weight: usize,
    height: usize,
}

#[derive(Default)]
struct Builder {
    stack: Vec<Frame>,
    anchors: HashMap<usize, Done>,
    root: Option<Node>,
    total: usize,
    documents: usize,
}

impl Builder {
    fn take(&mut self, event: Event<'_>) -> Result<(), &'static str> {
        match event {
            Event::DocumentStart(_) => {
                self.documents += 1;
                if self.documents > 1 {
                    return Err("more than one document");
                }
            }
            Event::Scalar(text, style, anchor, tag) => {
                let node = scalar(&text, style, tag.as_deref())?;
                let weight = 1 + text.len();
                self.spend(weight)?;
                self.finish(
                    Done {
                        node,
                        weight,
                        height: 1,
                    },
                    anchor,
                )?;
            }
            Event::SequenceStart(anchor, tag) => {
                check_tag(tag.as_deref(), "seq")?;
                self.open(Open::Seq(Vec::new()), anchor)?;
            }
            Event::MappingStart(anchor, tag) => {
                check_tag(tag.as_deref(), "map")?;
                self.open(
                    Open::Map {
                        own: Table::default(),
                        merged: Table::default(),
                        slot: Slot::Key,
                    },
                    anchor,
                )?;
            }
            Event::SequenceEnd | Event::MappingEnd => {
                let frame = self.stack.pop().ok_or("not valid YAML")?;
                let node = match frame.open {
                    Open::Seq(items) => Node::Seq(items),
                    Open::Map {
                        own, mut merged, ..
                    } => {
                        for (key, value) in own.entries {
                            merged.put(key, value);
                        }
                        Node::Map(merged.entries)
                    }
                };
                self.finish(
                    Done {
                        node,
                        weight: frame.weight,
                        height: frame.height,
                    },
                    frame.anchor,
                )?;
            }
            Event::Alias(anchor) => {
                let done = self
                    .anchors
                    .get(&anchor)
                    .ok_or("an alias of an unknown or enclosing anchor")?;
                if self.stack.len() + done.height > MAX_DEPTH {
                    return Err("nested too deeply");
                }
                let weight = done.weight;
                self.spend(weight)?;
                let done = self.anchors[&anchor].clone();
                self.finish(done, 0)?;
            }
            Event::Nothing | Event::StreamStart | Event::StreamEnd | Event::DocumentEnd => {}
        }
        Ok(())
    }

    fn spend(&mut self, weight: usize) -> Result<(), &'static str> {
        self.total = self.total.saturating_add(weight);
        if self.total > MAX_WEIGHT {
            return Err("expands to too much data");
        }
        Ok(())
    }

    fn open(&mut self, open: Open, anchor: usize) -> Result<(), &'static str> {
        if self.stack.len() >= MAX_DEPTH {
            return Err("nested too deeply");
        }
        self.spend(1)?;
        self.stack.push(Frame {
            open,
            anchor,
            weight: 1,
            height: 1,
        });
        Ok(())
    }

    fn finish(&mut self, done: Done, anchor: usize) -> Result<(), &'static str> {
        if anchor != 0 {
            self.spend(done.weight)?;
            self.anchors.insert(anchor, done.clone());
        }
        let Some(frame) = self.stack.last_mut() else {
            self.root = Some(done.node);
            return Ok(());
        };
        frame.weight = frame.weight.saturating_add(done.weight);
        frame.height = frame.height.max(done.height + 1);
        match &mut frame.open {
            Open::Seq(items) => items.push(done.node),
            Open::Map { own, merged, slot } => match std::mem::replace(slot, Slot::Key) {
                Slot::Key => {
                    *slot = match done.node {
                        Node::Scalar {
                            kind: Kind::Merge, ..
                        } => Slot::Merge,
                        Node::Scalar { text, .. } => Slot::Value(text),
                        Node::Null => Slot::Value("~".to_owned()),
                        Node::Seq(_) | Node::Map(_) => return Err("a key that is not a scalar"),
                    };
                }
                Slot::Value(key) => own.put(key, done.node),
                Slot::Merge => merge(merged, done.node)?,
            },
        }
        Ok(())
    }
}

/// Applies a `<<` value: a mapping, or a list of them where the earlier one wins.
fn merge(into: &mut Table, value: Node) -> Result<(), &'static str> {
    let sources = match value {
        Node::Seq(items) => items,
        other => vec![other],
    };
    for source in sources {
        let Node::Map(entries) = source else {
            return Err("`<<` needs a mapping");
        };
        for (key, value) in entries {
            into.put_if_absent(key, value);
        }
    }
    Ok(())
}

fn scalar(text: &str, style: ScalarStyle, tag: Option<&Tag>) -> Result<Node, &'static str> {
    let kind = if style == ScalarStyle::Plain {
        plain_kind(text)
    } else {
        Some(Kind::Text)
    };
    if let Some(tag) = tag {
        if tag.handle != "tag:yaml.org,2002:" {
            return Err("a tag this file should not have");
        }
        match tag.suffix.as_str() {
            "str" => {
                return Ok(Node::Scalar {
                    text: text.to_owned(),
                    kind: Kind::Text,
                });
            }
            "bool" | "int" | "float" | "null" | "merge" | "timestamp" => {}
            _ => return Err("a tag this file should not have"),
        }
    }
    Ok(match kind {
        Some(kind) => Node::Scalar {
            text: text.to_owned(),
            kind,
        },
        None => Node::Null,
    })
}

fn check_tag(tag: Option<&Tag>, expected: &str) -> Result<(), &'static str> {
    match tag {
        Some(tag) if tag.handle != "tag:yaml.org,2002:" || tag.suffix != expected => {
            Err("a tag this file should not have")
        }
        _ => Ok(()),
    }
}
