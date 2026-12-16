//! Title, subtitle and action bar packets of the play state, and the play-state `transfer`.

use plank_types::TextComponent;

use crate::ids::play::clientbound as cb;
use crate::types::VarInt;
use crate::{Decode, Encode, Packet};

/// `minecraft:set_title_text`: shows a title.
#[derive(Debug, Clone, PartialEq, Encode, Decode, Packet)]
#[packet(id = cb::SET_TITLE_TEXT)]
pub struct SetTitleText {
    /// The title.
    pub text: TextComponent,
}

/// `minecraft:set_subtitle_text`: sets the subtitle shown with the next title.
#[derive(Debug, Clone, PartialEq, Encode, Decode, Packet)]
#[packet(id = cb::SET_SUBTITLE_TEXT)]
pub struct SetSubtitleText {
    /// The subtitle.
    pub text: TextComponent,
}

/// `minecraft:set_action_bar_text`: shows text above the hotbar.
#[derive(Debug, Clone, PartialEq, Encode, Decode, Packet)]
#[packet(id = cb::SET_ACTION_BAR_TEXT)]
pub struct SetActionBarText {
    /// The text.
    pub text: TextComponent,
}

/// `minecraft:set_titles_animation`: title timings in ticks (plain `i32`s).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Encode, Decode, Packet)]
#[packet(id = cb::SET_TITLES_ANIMATION)]
pub struct SetTitlesAnimation {
    /// Fade-in ticks.
    pub fade_in: i32,
    /// Ticks the title stays.
    pub stay: i32,
    /// Fade-out ticks.
    pub fade_out: i32,
}

/// `minecraft:clear_titles`: hides the title; with `reset_times` also restores the default
/// timings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Encode, Decode, Packet)]
#[packet(id = cb::CLEAR_TITLES)]
pub struct ClearTitles {
    /// Also reset the timings.
    pub reset_times: bool,
}

/// `minecraft:transfer` (play): tells the client to connect to another server.
///
/// 26.4 added a map of properties after the port; 26.3's form ends at the port. The struct keeps
/// the 26.4 form in process (like [`SpawnInfo`](crate::packets::play::SpawnInfo)) and the codec
/// writes the form of the packet's version.
#[derive(Debug, Clone, PartialEq, Eq, Packet)]
#[packet(id = cb::TRANSFER)]
pub struct Transfer {
    /// Host name or address.
    pub host: String,
    /// Port.
    pub port: VarInt,
    /// Extra connection properties (26.4 only; empty when the server has none).
    pub properties: std::collections::BTreeMap<String, String>,
}

/// Whether the packet being written carries the properties map (26.4's form).
fn writes_properties() -> bool {
    crate::types::packet_encode_version()
        .is_none_or(|version| version.at_least(plank_data::GameVersion::V26_4))
}

/// Whether the packet being read carries the properties map.
fn reads_properties() -> bool {
    crate::types::stack_decode_version()
        .is_none_or(|version| version.at_least(plank_data::GameVersion::V26_4))
}

impl Encode for Transfer {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), crate::EncodeError> {
        self.host.encode(out)?;
        self.port.encode(out)?;
        if writes_properties() {
            let len = i32::try_from(self.properties.len()).map_err(|_| {
                crate::EncodeError::StringTooLong {
                    len: self.properties.len(),
                    max: i32::MAX as usize,
                }
            })?;
            VarInt(len).encode(out)?;
            for (key, value) in &self.properties {
                key.encode(out)?;
                value.encode(out)?;
            }
        }
        Ok(())
    }
}

impl Decode for Transfer {
    fn decode(input: &mut &[u8]) -> Result<Self, crate::DecodeError> {
        let host = String::decode(input)?;
        let port = VarInt::decode(input)?;
        let mut properties = std::collections::BTreeMap::new();
        if reads_properties() {
            let len = VarInt::decode(input)?.0;
            for _ in 0..len {
                let key = String::decode(input)?;
                let value = String::decode(input)?;
                properties.insert(key, value);
            }
        }
        Ok(Self {
            host,
            port,
            properties,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{decode_exact, encode_packet};

    #[test]
    fn transfer_writes_the_properties_map_only_in_26_4() {
        use plank_data::GameVersion;

        use crate::types::{with_packet_encode_version, with_stack_decode_version};

        let packet = Transfer {
            host: "localhost".into(),
            port: VarInt(25565),
            properties: [("a".to_owned(), "b".to_owned())].into(),
        };
        // 26.4: host, VarInt port (25565 = DD C7 01), map length 1, key "a", value "b".
        let mut expected = vec![9];
        expected.extend_from_slice(b"localhost");
        expected.extend_from_slice(&[0xDD, 0xC7, 0x01, 1, 1, b'a', 1, b'b']);
        let mut body = Vec::new();
        packet.encode(&mut body).unwrap();
        assert_eq!(body, expected);
        assert_eq!(decode_exact::<Transfer>(&expected).unwrap(), packet);

        // 26.3: the packet ends at the port.
        let only_26_3 = Transfer {
            properties: std::collections::BTreeMap::default(),
            ..packet
        };
        let body = with_packet_encode_version(Some(GameVersion::V26_3), || {
            let mut body = Vec::new();
            only_26_3.encode(&mut body).unwrap();
            body
        });
        let mut expected = vec![9];
        expected.extend_from_slice(b"localhost");
        expected.extend_from_slice(&[0xDD, 0xC7, 0x01]);
        assert_eq!(body, expected);
        let decoded = with_stack_decode_version(Some(GameVersion::V26_3), || {
            decode_exact::<Transfer>(&expected)
        })
        .unwrap();
        assert_eq!(decoded, only_26_3);
    }

    #[test]
    fn title_layouts() {
        let animation = SetTitlesAnimation {
            fade_in: 10,
            stay: 70,
            fade_out: 20,
        };
        assert_eq!(
            encode_packet(&animation).unwrap(),
            [118, 0, 0, 0, 10, 0, 0, 0, 70, 0, 0, 0, 20]
        );
        assert_eq!(
            encode_packet(&ClearTitles { reset_times: true }).unwrap(),
            [15, 1]
        );
        for (packet, id) in [
            (
                encode_packet(&SetTitleText { text: "a".into() }).unwrap(),
                117,
            ),
            (
                encode_packet(&SetSubtitleText { text: "a".into() }).unwrap(),
                115,
            ),
            (
                encode_packet(&SetActionBarText { text: "a".into() }).unwrap(),
                90,
            ),
        ] {
            // Network NBT string tag "a".
            assert_eq!(packet, [id, 8, 0, 1, b'a']);
        }
        let text = SetTitleText {
            text: TextComponent::text("Hi").color(plank_types::text::TextColor::Named(
                plank_types::text::NamedColor::Gold,
            )),
        };
        let bytes = encode_packet(&text).unwrap();
        assert_eq!(decode_exact::<SetTitleText>(&bytes[1..]).unwrap(), text);
    }

    #[test]
    fn transfer_layout() {
        let packet = Transfer {
            host: "example.org".into(),
            port: VarInt(25565),
            properties: std::collections::BTreeMap::default(),
        };
        let bytes = encode_packet(&packet).unwrap();
        let mut expected = vec![0x85, 0x01, 11];
        expected.extend_from_slice(b"example.org");
        // The port, then 26.4's empty properties map.
        expected.extend_from_slice(&[0xDD, 0xC7, 0x01, 0]);
        assert_eq!(bytes, expected);
        assert_eq!(decode_exact::<Transfer>(&bytes[2..]).unwrap(), packet);
    }
}
