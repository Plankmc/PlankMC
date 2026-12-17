//! NBT encoding (big-endian, as Java's `DataOutput`).
//!
//! Like the decoder, the encoder keeps open lists and compounds on an explicit stack, so the
//! depth of a document never depends on the size of the thread's stack.

use tracing::error;

use crate::{Compound, NbtError, Tag, TagType, mutf8};

/// How many characters of a dropped string the log shows.
const LOGGED_CHARS: usize = 40;

/// What happens to a string or key longer than 65535 bytes once encoded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TooLong {
    /// Encoding fails: the network form.
    Fail,
    /// It is written empty and logged: the file form, as vanilla saves files.
    WriteEmpty,
}

/// Encodes `tag` in the network form (type byte + payload, no root name).
pub fn to_network_bytes(tag: &Tag) -> Result<Vec<u8>, NbtError> {
    let mut out = Vec::new();
    write_network(tag, &mut out)?;
    Ok(out)
}

/// Appends `tag` in the network form to `out`.
pub fn write_network(tag: &Tag, out: &mut Vec<u8>) -> Result<(), NbtError> {
    out.push(tag.tag_type().id());
    write_payload(tag, TooLong::Fail, out)
}

/// Encodes a root compound in the file form (type byte + root name + payload).
///
/// A string or key that is too long for the format (over 65535 bytes of modified UTF-8) is
/// written empty and logged, as vanilla does: one such string must not stop the rest of a
/// chunk or player from being saved.
pub fn to_file_bytes(root_name: &str, root: &Compound) -> Result<Vec<u8>, NbtError> {
    let mut out = Vec::new();
    out.push(TagType::Compound.id());
    write_string(root_name, TooLong::WriteEmpty, &mut out)?;
    write_compound(root, TooLong::WriteEmpty, &mut out)?;
    Ok(out)
}

fn write_string(text: &str, too_long: TooLong, out: &mut Vec<u8>) -> Result<(), NbtError> {
    let encoded = mutf8::encode(text);
    let Ok(len) = u16::try_from(encoded.len()) else {
        if too_long == TooLong::Fail {
            return Err(NbtError::StringTooLong(encoded.len()));
        }
        let start: String = text.chars().take(LOGGED_CHARS).collect();
        error!(
            "A string of {} bytes is too long to be saved (at most {} bytes) and was written \
             empty; it starts with {start:?}",
            encoded.len(),
            u16::MAX
        );
        out.extend_from_slice(&0u16.to_be_bytes());
        return Ok(());
    };
    out.extend_from_slice(&len.to_be_bytes());
    out.extend_from_slice(&encoded);
    Ok(())
}

fn write_len(len: usize, out: &mut Vec<u8>) -> Result<(), NbtError> {
    let len = i32::try_from(len).map_err(|_| NbtError::InvalidLength(i64::MAX))?;
    out.extend_from_slice(&len.to_be_bytes());
    Ok(())
}

/// A compound whose only key is `""`: the wrapper vanilla uses for heterogeneous lists.
pub(crate) fn is_wrapper(compound: &Compound) -> bool {
    compound.len() == 1 && compound.get("").is_some()
}

/// A list or compound whose elements are still being written.
enum Open<'a> {
    Compound(indexmap::map::Iter<'a, String, Tag>),
    /// `wrap` is set for lists written as compound lists: their elements that are not plain
    /// compounds are wrapped as `{"": element}`.
    List {
        items: std::slice::Iter<'a, Tag>,
        wrap: bool,
    },
    /// The end of a `{"": element}` wrapper.
    WrapperEnd,
}

fn write_compound(
    compound: &Compound,
    too_long: TooLong,
    out: &mut Vec<u8>,
) -> Result<(), NbtError> {
    write_nested(Open::Compound(compound.into_iter()), too_long, out)
}

fn write_payload(tag: &Tag, too_long: TooLong, out: &mut Vec<u8>) -> Result<(), NbtError> {
    match tag {
        Tag::Compound(compound) => write_compound(compound, too_long, out),
        Tag::List(items) => {
            let list = open_list(items, out)?;
            write_nested(list, too_long, out)
        }
        scalar => write_scalar(scalar, too_long, out),
    }
}

/// Writes a list's element type and length and returns its elements, still to be written.
fn open_list<'a>(items: &'a [Tag], out: &mut Vec<u8>) -> Result<Open<'a>, NbtError> {
    let first = items.first().map_or(TagType::End, Tag::tag_type);
    let homogeneous = items.iter().all(|item| item.tag_type() == first);
    // Since 1.21.5 lists may mix types: they are written as compound lists where every
    // element that is not already a plain compound is wrapped as `{"": element}` (vanilla
    // `ListTag.write`/`wrapIfNeeded`).
    let element_type = if homogeneous {
        first
    } else {
        TagType::Compound
    };
    out.push(element_type.id());
    write_len(items.len(), out)?;
    Ok(Open::List {
        items: items.iter(),
        wrap: element_type == TagType::Compound,
    })
}

/// Writes everything inside `first` and closes it. Open containers live on an explicit stack,
/// not on the thread's: encoding a deeply nested document cannot overflow the stack.
fn write_nested(first: Open<'_>, too_long: TooLong, out: &mut Vec<u8>) -> Result<(), NbtError> {
    let mut open = vec![first];
    while let Some(top) = open.last_mut() {
        let next = match top {
            Open::Compound(entries) => {
                let entry = entries.next();
                match entry {
                    Some((key, value)) => {
                        out.push(value.tag_type().id());
                        write_string(key, too_long, out)?;
                    }
                    None => out.push(TagType::End.id()),
                }
                entry.map(|(_, value)| value)
            }
            Open::List { items, wrap } => {
                let wrap = *wrap;
                let item = items.next();
                if let Some(item) = item
                    && wrap
                    && !matches!(item, Tag::Compound(c) if !is_wrapper(c))
                {
                    out.push(item.tag_type().id());
                    write_string("", too_long, out)?;
                    open.push(Open::WrapperEnd);
                }
                item
            }
            Open::WrapperEnd => {
                out.push(TagType::End.id());
                None
            }
        };
        match next {
            Some(Tag::Compound(compound)) => open.push(Open::Compound(compound.into_iter())),
            Some(Tag::List(items)) => {
                let list = open_list(items, out)?;
                open.push(list);
            }
            Some(scalar) => write_scalar(scalar, too_long, out)?,
            None => {
                open.pop();
            }
        }
    }
    Ok(())
}

/// Writes a payload that contains no other tags.
#[allow(clippy::cast_sign_loss)] // i8 -> u8 is a bit reinterpretation
fn write_scalar(tag: &Tag, too_long: TooLong, out: &mut Vec<u8>) -> Result<(), NbtError> {
    match tag {
        Tag::Byte(v) => out.push(*v as u8),
        Tag::Short(v) => out.extend_from_slice(&v.to_be_bytes()),
        Tag::Int(v) => out.extend_from_slice(&v.to_be_bytes()),
        Tag::Long(v) => out.extend_from_slice(&v.to_be_bytes()),
        Tag::Float(v) => out.extend_from_slice(&v.to_be_bytes()),
        Tag::Double(v) => out.extend_from_slice(&v.to_be_bytes()),
        Tag::ByteArray(values) => {
            write_len(values.len(), out)?;
            out.extend(values.iter().map(|&b| b as u8));
        }
        Tag::String(text) => write_string(text, too_long, out)?,
        // Containers are written by `write_nested`.
        Tag::List(_) | Tag::Compound(_) => write_payload(tag, too_long, out)?,
        Tag::IntArray(values) => {
            write_len(values.len(), out)?;
            for v in values {
                out.extend_from_slice(&v.to_be_bytes());
            }
        }
        Tag::LongArray(values) => {
            write_len(values.len(), out)?;
            for v in values {
                out.extend_from_slice(&v.to_be_bytes());
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{from_file_bytes, from_network_bytes};

    /// The most bytes a string can have once encoded.
    const MAX: usize = u16::MAX as usize;

    /// Writes `{text: <text>, after: 1}` as a file and reads it back.
    fn in_a_file(text: &str) -> Compound {
        let root = Compound::new().with("text", text).with("after", 1i32);
        from_file_bytes(&to_file_bytes("", &root).unwrap())
            .unwrap()
            .1
    }

    /// Texts of exactly [`MAX`] encoded bytes and of the next length, by the width of their
    /// characters: the limit counts encoded bytes, not characters.
    fn at_and_over_the_limit() -> [(String, String); 3] {
        let wide = "\u{20AC}".repeat(MAX / 3);
        // A supplementary character takes six bytes, four in UTF-8.
        let pairs = "\u{1F600}".repeat(MAX / 6);
        let rest = "x".repeat(MAX % 6);
        [
            ("x".repeat(MAX), "x".repeat(MAX + 1)),
            (wide.clone(), format!("{wide}x")),
            (format!("{pairs}{rest}"), format!("{pairs}{rest}x")),
        ]
    }

    #[test]
    fn a_file_writes_a_string_over_the_limit_empty_and_keeps_the_rest() {
        for (fits, over) in at_and_over_the_limit() {
            assert_eq!(mutf8::encoded_len(&fits), MAX);
            assert_eq!(mutf8::encoded_len(&over), MAX + 1);
            assert_eq!(in_a_file(&fits).string("text"), Some(fits.as_str()));
            let read = in_a_file(&over);
            assert_eq!(read.string("text"), Some(""));
            assert_eq!(read.int("after"), Some(1));
        }
    }

    #[test]
    fn a_file_writes_a_key_over_the_limit_empty_and_keeps_its_value() {
        for (fits, over) in at_and_over_the_limit() {
            for (key, stored) in [(&fits, fits.as_str()), (&over, "")] {
                let root = Compound::new().with(key.as_str(), 5i32).with("after", 1i32);
                let (_, read) = from_file_bytes(&to_file_bytes("", &root).unwrap()).unwrap();
                assert_eq!(read.int(stored), Some(5));
                assert_eq!(read.int("after"), Some(1));
            }
        }
    }

    #[test]
    fn a_file_writes_long_strings_inside_lists_and_compounds_empty() {
        let long = "x".repeat(MAX + 1);
        let root = Compound::new().with(
            "list",
            Tag::List(vec![
                Tag::from(long.as_str()),
                Tag::Compound(Compound::new().with("inner", long.as_str())),
            ]),
        );
        let (_, read) = from_file_bytes(&to_file_bytes("", &root).unwrap()).unwrap();
        let expected = Compound::new().with(
            "list",
            Tag::List(vec![
                Tag::from(""),
                Tag::Compound(Compound::new().with("inner", "")),
            ]),
        );
        assert_eq!(read, expected);
    }

    #[test]
    fn the_network_form_still_refuses_strings_and_keys_over_the_limit() {
        for (fits, over) in at_and_over_the_limit() {
            let value = Tag::from(fits.as_str());
            let bytes = to_network_bytes(&value).unwrap();
            assert_eq!(from_network_bytes(&bytes).unwrap().0, Some(value));
            let too_long = Err(NbtError::StringTooLong(MAX + 1));
            assert_eq!(to_network_bytes(&Tag::from(over.as_str())), too_long);
            let key = Tag::Compound(Compound::new().with(over.as_str(), 5i32));
            assert_eq!(to_network_bytes(&key), too_long);
        }
    }
}
