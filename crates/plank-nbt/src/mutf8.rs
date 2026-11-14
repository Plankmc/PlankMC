//! Java's *modified UTF-8*, used for every NBT string.
//!
//! It differs from standard UTF-8 in two ways:
//! * U+0000 is encoded as the two bytes `C0 80` (so encoded strings never contain a zero byte);
//! * characters outside the Basic Multilingual Plane are encoded as a UTF-16 surrogate pair,
//!   each surrogate written as its own 3-byte sequence (also known as CESU-8).

use std::borrow::Cow;

/// Encodes `text` as modified UTF-8. Borrows when the text is plain ASCII without NUL bytes.
pub fn encode(text: &str) -> Cow<'_, [u8]> {
    if text.bytes().all(|b| b != 0 && b < 0x80) {
        return Cow::Borrowed(text.as_bytes());
    }
    let mut out = Vec::with_capacity(text.len() + 8);
    for unit in text.encode_utf16() {
        push_unit(&mut out, unit);
    }
    Cow::Owned(out)
}

/// The encoded length in bytes, without allocating.
pub fn encoded_len(text: &str) -> usize {
    text.encode_utf16()
        .map(|unit| match unit {
            0x0001..=0x007F => 1,
            0x0000 | 0x0080..=0x07FF => 2,
            _ => 3,
        })
        .sum()
}

#[allow(clippy::cast_possible_truncation)] // each expression is masked to fit a byte
fn push_unit(out: &mut Vec<u8>, unit: u16) {
    match unit {
        0x0001..=0x007F => out.push(unit as u8),
        0x0000 | 0x0080..=0x07FF => {
            out.push(0xC0 | ((unit >> 6) & 0x1F) as u8);
            out.push(0x80 | (unit & 0x3F) as u8);
        }
        _ => {
            out.push(0xE0 | ((unit >> 12) & 0x0F) as u8);
            out.push(0x80 | ((unit >> 6) & 0x3F) as u8);
            out.push(0x80 | (unit & 0x3F) as u8);
        }
    }
}

/// Decodes modified UTF-8. Returns `None` for malformed input or unpaired surrogates.
pub fn decode(bytes: &[u8]) -> Option<Cow<'_, str>> {
    if bytes.iter().all(|&b| b != 0 && b < 0x80) {
        // Pure ASCII is identical in both encodings.
        return std::str::from_utf8(bytes).ok().map(Cow::Borrowed);
    }
    let mut units = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let b0 = u16::from(bytes[i]);
        let (unit, width) = if b0 & 0x80 == 0 {
            if b0 == 0 {
                return None; // raw NUL is not allowed
            }
            (b0, 1)
        } else if b0 & 0xE0 == 0xC0 {
            let b1 = u16::from(*bytes.get(i + 1)?);
            if b1 & 0xC0 != 0x80 {
                return None;
            }
            (((b0 & 0x1F) << 6) | (b1 & 0x3F), 2)
        } else if b0 & 0xF0 == 0xE0 {
            let b1 = u16::from(*bytes.get(i + 1)?);
            let b2 = u16::from(*bytes.get(i + 2)?);
            if b1 & 0xC0 != 0x80 || b2 & 0xC0 != 0x80 {
                return None;
            }
            (((b0 & 0x0F) << 12) | ((b1 & 0x3F) << 6) | (b2 & 0x3F), 3)
        } else {
            return None;
        };
        units.push(unit);
        i += width;
    }
    String::from_utf16(&units).ok().map(Cow::Owned)
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn nul_is_two_bytes() {
        assert_eq!(&*encode("a\0b"), &[b'a', 0xC0, 0x80, b'b']);
        assert_eq!(encoded_len("a\0b"), 4);
    }

    #[test]
    fn supplementary_chars_use_surrogate_pairs() {
        // U+1F600 (😀) = D83D DE00 → two 3-byte sequences.
        let encoded = encode("😀");
        assert_eq!(&*encoded, &[0xED, 0xA0, 0xBD, 0xED, 0xB8, 0x80]);
        assert_eq!(decode(&encoded).unwrap(), "😀");
    }

    #[test]
    fn rejects_raw_nul_and_truncation() {
        assert!(decode(&[0]).is_none());
        assert!(decode(&[0xC3]).is_none());
    }

    proptest! {
        #[test]
        fn roundtrip(text in "\\PC*") {
            let encoded = encode(&text);
            prop_assert_eq!(encoded.len(), encoded_len(&text));
            let decoded = decode(&encoded).unwrap();
            prop_assert_eq!(decoded.as_ref(), text.as_str());
        }
    }
}
