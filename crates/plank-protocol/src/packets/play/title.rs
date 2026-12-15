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
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode, Packet)]
#[packet(id = cb::TRANSFER)]
pub struct Transfer {
    /// Host name or address.
    pub host: String,
    /// Port.
    pub port: VarInt,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{decode_exact, encode_packet};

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
        };
        let bytes = encode_packet(&packet).unwrap();
        let mut expected = vec![0x85, 0x01, 11];
        expected.extend_from_slice(b"example.org");
        expected.extend_from_slice(&[0xDD, 0xC7, 0x01]);
        assert_eq!(bytes, expected);
        assert_eq!(decode_exact::<Transfer>(&bytes[2..]).unwrap(), packet);
    }
}
