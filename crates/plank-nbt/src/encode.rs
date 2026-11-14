//! NBT encoding (big-endian, as Java's `DataOutput`).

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

fn write_compound(compound: &Compound, out: &mut Vec<u8>) -> Result<(), NbtError> {
    for (key, value) in compound {
        out.push(value.tag_type().id());
        write_string(key, out)?;
        write_payload(value, out)?;
    }
    out.push(TagType::End.id());
    Ok(())
}

#[allow(clippy::cast_sign_loss)] // i8 -> u8 is a bit reinterpretation
fn write_payload(tag: &Tag, out: &mut Vec<u8>) -> Result<(), NbtError> {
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
        Tag::List(items) => {
            let first = items.first().map_or(TagType::End, Tag::tag_type);
            let homogeneous = items.iter().all(|item| item.tag_type() == first);
            // Since 1.21.5 lists may mix types: they are written as compound lists where every
            // element that is not already a plain compound is wrapped as `{"": element}`
            // (vanilla `ListTag.write`/`wrapIfNeeded`).
            let element_type = if homogeneous {
                first
            } else {
                TagType::Compound
            };
            out.push(element_type.id());
            write_len(items.len(), out)?;
            for item in items {
                match item {
                    Tag::Compound(c) if element_type == TagType::Compound && !is_wrapper(c) => {
                        write_compound(c, out)?;
                    }
                    other if element_type == TagType::Compound => {
                        write_compound(&Compound::new().with("", other.clone()), out)?;
                    }
                    other => write_payload(other, out)?,
                }
            }
        }
        Tag::Compound(compound) => write_compound(compound, out)?,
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
