//! The dialog packets (`ClientboundShowDialogPacket`,
//! `ClientboundClearDialogPacket`, `ServerboundCustomClickActionPacket`):
//! a shown dialog is a holder — a registry index (`index + 1`) or a direct
//! dialog (`0` then its network NBT) — and a custom click action is an id
//! plus an optional length-prefixed tag payload.

use plank_nbt::Tag;
use plank_types::Identifier;

use crate::ids::play::clientbound as cb;
use crate::ids::play::serverbound as sb;
use crate::types::{Nbt, VarInt};
use crate::{Decode, DecodeError, Encode, EncodeError, Packet};

/// A dialog holder (`Dialog.STREAM_CODEC`).
#[derive(Debug, Clone, PartialEq)]
pub enum DialogHolder {
    /// A registered dialog by its index in the synced `minecraft:dialog`
    /// registry (written as `index + 1`).
    Reference(u32),
    /// An inline dialog as network NBT (written after a `0`).
    Direct(Tag),
}

impl Encode for DialogHolder {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), EncodeError> {
        match self {
            Self::Reference(index) => {
                let shifted = index
                    .checked_add(1)
                    .ok_or(EncodeError::InvalidValue("dialog holder index"))?;
                VarInt(
                    i32::try_from(shifted)
                        .map_err(|_| EncodeError::InvalidValue("dialog holder index"))?,
                )
                .encode(out)
            }
            Self::Direct(tag) => {
                VarInt(0).encode(out)?;
                Nbt(Some(tag.clone())).encode(out)
            }
        }
    }
}

impl Decode for DialogHolder {
    fn decode(input: &mut &[u8]) -> Result<Self, DecodeError> {
        match VarInt::decode(input)?.0 {
            0 => match Nbt::decode(input)? {
                Nbt(Some(tag)) => Ok(Self::Direct(tag)),
                Nbt(None) => Err(DecodeError::InvalidValue {
                    what: "inline dialog",
                    value: 0.into(),
                }),
            },
            index => Ok(Self::Reference(u32::try_from(index - 1).map_err(|_| {
                DecodeError::InvalidValue {
                    what: "dialog holder index",
                    value: i64::from(index),
                }
            })?)),
        }
    }
}

/// `minecraft:show_dialog` (clientbound, play and configuration).
#[derive(Debug, Clone, PartialEq, Encode, Decode, Packet)]
#[packet(id = cb::SHOW_DIALOG)]
pub struct ShowDialog {
    /// The dialog to show.
    pub dialog: DialogHolder,
}

/// `minecraft:clear_dialog` (clientbound, play and configuration).
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode, Packet)]
#[packet(id = cb::CLEAR_DIALOG)]
pub struct ClearDialog;

/// `minecraft:custom_click_action` (serverbound, common): what the client
/// sends back for a dialog button with a `custom` click action. The payload
/// is an optional tag, length-prefixed; vanilla reads it with an accounter
/// of 32768 bytes and depth 16.
#[derive(Debug, Clone, PartialEq, Packet)]
#[packet(id = sb::CUSTOM_CLICK_ACTION)]
pub struct CustomClickAction {
    /// The action id.
    pub id: Identifier,
    /// The payload tag, when the action carries one.
    pub payload: Option<Tag>,
}

/// The payload byte limit of vanilla's untrusted tag accounter.
const MAX_PAYLOAD_BYTES: usize = 32_768;
/// The payload depth limit of vanilla's untrusted tag accounter.
const MAX_PAYLOAD_DEPTH: usize = 16;
/// The length prefix's own limit (`lengthPrefixed(65536)`).
const MAX_PREFIXED_BYTES: usize = 65_536;

fn tag_depth(tag: &Tag, depth: usize) -> usize {
    match tag {
        Tag::Compound(compound) => {
            depth
                + 1
                + compound
                    .iter()
                    .map(|(_, value)| tag_depth(value, depth + 1))
                    .max()
                    .unwrap_or(0)
        }
        Tag::List(items) => {
            depth
                + 1
                + items
                    .iter()
                    .map(|item| tag_depth(item, depth + 1))
                    .max()
                    .unwrap_or(0)
        }
        _ => depth,
    }
}

impl Encode for CustomClickAction {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), EncodeError> {
        self.id.encode(out)?;
        let mut payload = Vec::new();
        match &self.payload {
            Some(tag) => {
                true.encode(&mut payload)?;
                Nbt(Some(tag.clone())).encode(&mut payload)?;
            }
            None => false.encode(&mut payload)?,
        }
        VarInt(
            i32::try_from(payload.len())
                .map_err(|_| EncodeError::InvalidValue("custom click payload length"))?,
        )
        .encode(out)?;
        out.extend_from_slice(&payload);
        Ok(())
    }
}

impl Decode for CustomClickAction {
    fn decode(input: &mut &[u8]) -> Result<Self, DecodeError> {
        let id = Identifier::decode(input)?;
        let length = VarInt::decode(input)?.0;
        let length = usize::try_from(length).map_err(|_| DecodeError::InvalidValue {
            what: "custom click payload length",
            value: i64::from(length),
        })?;
        if length > MAX_PREFIXED_BYTES || length > input.len() {
            return Err(DecodeError::InvalidValue {
                what: "custom click payload length",
                value: i64::try_from(length).unwrap_or(i64::MAX),
            });
        }
        if length > MAX_PAYLOAD_BYTES {
            return Err(DecodeError::InvalidValue {
                what: "custom click payload size",
                value: i64::try_from(length).unwrap_or(i64::MAX),
            });
        }
        let (mut body, _) = input.split_at(length);
        let present = bool::decode(&mut body)?;
        let payload = if present {
            match Nbt::decode(&mut body)? {
                Nbt(Some(tag)) => {
                    if tag_depth(&tag, 0) > MAX_PAYLOAD_DEPTH {
                        return Err(DecodeError::InvalidValue {
                            what: "custom click payload depth",
                            value: i64::try_from(tag_depth(&tag, 0)).unwrap_or(i64::MAX),
                        });
                    }
                    Some(tag)
                }
                Nbt(None) => None,
            }
        } else {
            None
        };
        *input = &input[length..];
        Ok(Self { id, payload })
    }
}

#[cfg(test)]
mod tests {
    use plank_nbt::Compound;

    use super::*;
    use crate::decode_exact;

    #[test]
    fn show_dialog_holder_forms_round_trip() {
        for packet in [
            ShowDialog {
                dialog: DialogHolder::Reference(0),
            },
            ShowDialog {
                dialog: DialogHolder::Reference(41),
            },
            ShowDialog {
                dialog: DialogHolder::Direct(Tag::Compound(
                    Compound::new().with("type", "minecraft:notice"),
                )),
            },
        ] {
            let mut bytes = Vec::new();
            packet.encode(&mut bytes).unwrap();
            assert_eq!(decode_exact::<ShowDialog>(&bytes).unwrap(), packet);
        }
        let mut bytes = Vec::new();
        ShowDialog {
            dialog: DialogHolder::Reference(2),
        }
        .encode(&mut bytes)
        .unwrap();
        assert_eq!(bytes, vec![3], "a reference writes index + 1");
        let mut bytes = Vec::new();
        ShowDialog {
            dialog: DialogHolder::Direct(Tag::Compound(Compound::new())),
        }
        .encode(&mut bytes)
        .unwrap();
        assert_eq!(bytes[0], 0, "a direct dialog writes 0 first");
    }

    #[test]
    fn custom_click_action_round_trips_and_bounds_the_payload() {
        for packet in [
            CustomClickAction {
                id: Identifier::parse("test:act").unwrap(),
                payload: None,
            },
            CustomClickAction {
                id: Identifier::parse("test:act").unwrap(),
                payload: Some(Tag::Compound(Compound::new().with("n", 7i32))),
            },
        ] {
            let mut bytes = Vec::new();
            packet.encode(&mut bytes).unwrap();
            assert_eq!(decode_exact::<CustomClickAction>(&bytes).unwrap(), packet);
        }

        // A payload nested deeper than vanilla's accounter (16) is refused.
        let mut deep = Tag::Compound(Compound::new());
        for _ in 0..20 {
            let mut outer = Compound::new();
            outer.insert("x", deep);
            deep = Tag::Compound(outer);
        }
        let packet = CustomClickAction {
            id: Identifier::parse("test:act").unwrap(),
            payload: Some(deep),
        };
        let mut bytes = Vec::new();
        packet.encode(&mut bytes).unwrap();
        assert!(decode_exact::<CustomClickAction>(&bytes).is_err());
    }
}
