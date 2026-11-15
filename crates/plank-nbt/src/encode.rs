//! NBT encoding (big-endian, as Java's `DataOutput`).
//!
//! Like the decoder, the encoder keeps open lists and compounds on an explicit stack, so the
//! depth of a document never depends on the size of the thread's stack.

use crate::{Compound, NbtError, Tag, TagType, mutf8};

/// Encodes `tag` in the network form (type byte + payload, no root name).
pub fn to_network_bytes(tag: &Tag) -> Result<Vec<u8>, NbtError> {
    let mut out = Vec::new();
    write_network(tag, &mut out)?;
    Ok(out)
}

/// Appends `tag` in the network form to `out`.
pub fn write_network(tag: &Tag, out: &mut Vec<u8>) -> Result<(), NbtError> {
    out.push(tag.tag_type().id());
    write_payload(tag, out)
}

/// Encodes a root compound in the file form (type byte + root name + payload).
pub fn to_file_bytes(root_name: &str, root: &Compound) -> Result<Vec<u8>, NbtError> {
    let mut out = Vec::new();
    out.push(TagType::Compound.id());
    write_string(root_name, &mut out)?;
    write_compound(root, &mut out)?;
    Ok(out)
}

fn write_string(text: &str, out: &mut Vec<u8>) -> Result<(), NbtError> {
    let encoded = mutf8::encode(text);
    let len = u16::try_from(encoded.len()).map_err(|_| NbtError::StringTooLong(encoded.len()))?;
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

fn write_compound(compound: &Compound, out: &mut Vec<u8>) -> Result<(), NbtError> {
    write_nested(Open::Compound(compound.into_iter()), out)
}

fn write_payload(tag: &Tag, out: &mut Vec<u8>) -> Result<(), NbtError> {
    match tag {
        Tag::Compound(compound) => write_compound(compound, out),
        Tag::List(items) => {
            let list = open_list(items, out)?;
            write_nested(list, out)
        }
        scalar => write_scalar(scalar, out),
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
fn write_nested(first: Open<'_>, out: &mut Vec<u8>) -> Result<(), NbtError> {
    let mut open = vec![first];
    while let Some(top) = open.last_mut() {
        let next = match top {
            Open::Compound(entries) => {
                let entry = entries.next();
                match entry {
                    Some((key, value)) => {
                        out.push(value.tag_type().id());
                        write_string(key, out)?;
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
                    write_string("", out)?;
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
            Some(scalar) => write_scalar(scalar, out)?,
            None => {
                open.pop();
            }
        }
    }
    Ok(())
}

/// Writes a payload that contains no other tags.
#[allow(clippy::cast_sign_loss)] // i8 -> u8 is a bit reinterpretation
fn write_scalar(tag: &Tag, out: &mut Vec<u8>) -> Result<(), NbtError> {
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
        Tag::String(text) => write_string(text, out)?,
        // Containers are written by `write_nested`.
        Tag::List(_) | Tag::Compound(_) => write_payload(tag, out)?,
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
