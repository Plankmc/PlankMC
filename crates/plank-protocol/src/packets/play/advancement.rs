//! Advancement and statistic packets of the play state: the full/incremental advancement
//! update and the statistic values sent when the client asks for them.
//!
//! Sources: V `ClientboundUpdateAdvancementsPacket.java`, `ClientboundAwardStatsPacket.java`,
//! `Advancement.java`, `DisplayInfo.java`, `AdvancementProgress.java`, `CriterionProgress.java`,
//! `Stat.java`.

use plank_types::{Identifier, TextComponent};

use crate::ids::play::clientbound as cb;
use crate::types::{EncodedStackTemplate, VarInt};
use crate::{Decode, Encode, Packet};

/// One statistic value of [`AwardStats`]: a `minecraft:stat_type` registry id, the id of the
/// value in that type's registry, and the count.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Encode, Decode)]
pub struct StatValue {
    /// `minecraft:stat_type` registry id.
    pub stat_type: VarInt,
    /// The value's registry id (a block, item, entity type or custom stat).
    pub value: VarInt,
    /// The count.
    pub amount: VarInt,
}

/// `minecraft:award_stats`: the dirty statistics, a map in vanilla (the order is
/// unspecified).
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode, Packet)]
#[packet(id = cb::AWARD_STATS)]
pub struct AwardStats {
    /// The values.
    pub stats: Vec<StatValue>,
}

/// An advancement's display (`DisplayInfo.STREAM_CODEC`).
///
/// The background is not an optional field: it follows the flags, with no presence byte, only
/// when bit 1 is set, so the codec is written by hand and derives that bit from `background`.
#[derive(Debug, Clone, PartialEq)]
pub struct DisplayInfo {
    /// The title.
    pub title: TextComponent,
    /// The description.
    pub description: TextComponent,
    /// The icon.
    pub icon: EncodedStackTemplate,
    /// `AdvancementType` id: 0 task, 1 challenge, 2 goal.
    pub frame: VarInt,
    /// Bit 1: a background is present (set on encode from `background`); bit 2: show a
    /// toast; bit 4: hidden.
    pub flags: i32,
    /// The background texture of a root tab, when `flags & 1 != 0`.
    pub background: Option<Identifier>,
}

impl Encode for DisplayInfo {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), crate::EncodeError> {
        self.title.encode(out)?;
        self.description.encode(out)?;
        self.icon.encode(out)?;
        self.frame.encode(out)?;
        let flags = if self.background.is_some() {
            self.flags | 1
        } else {
            self.flags & !1
        };
        flags.encode(out)?;
        if let Some(background) = &self.background {
            background.encode(out)?;
        }
        Ok(())
    }
}

impl Decode for DisplayInfo {
    fn decode(input: &mut &[u8]) -> Result<Self, crate::DecodeError> {
        let title = TextComponent::decode(input)?;
        let description = TextComponent::decode(input)?;
        let icon = EncodedStackTemplate::decode(input)?;
        let frame = VarInt::decode(input)?;
        let flags = i32::decode(input)?;
        let background = if flags & 1 != 0 {
            Some(Identifier::decode(input)?)
        } else {
            None
        };
        Ok(Self {
            title,
            description,
            icon,
            frame,
            flags,
            background,
        })
    }
}

/// An advancement as the update packet carries it (`Advancement.STREAM_CODEC`): everything the
/// client needs to draw it, not the criteria or rewards.
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
pub struct AdvancementUpdate {
    /// The parent id.
    pub parent: Option<Identifier>,
    /// The display, absent for invisible advancements.
    pub display: Option<DisplayInfo>,
    /// The requirements: every inner list needs one done criterion.
    pub requirements: Vec<Vec<String>>,
    /// Whether completion is a telemetry event.
    pub sends_telemetry_event: bool,
}

/// One added advancement with its screen position (`PositionedAdvancement`).
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
pub struct PositionedAdvancement {
    /// The advancement id.
    pub id: Identifier,
    /// The advancement.
    pub advancement: AdvancementUpdate,
    /// Screen x.
    pub x: f32,
    /// Screen y.
    pub y: f32,
}

/// A criterion's progress (`CriterionProgress.STREAM_CODEC`): obtained, with its time in
/// milliseconds since the epoch (vanilla's `Instant`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CriterionProgress(pub Option<i64>);

impl Encode for CriterionProgress {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), crate::EncodeError> {
        match self.0 {
            Some(millis) => {
                true.encode(out)?;
                millis.encode(out)
            }
            None => false.encode(out),
        }
    }
}

impl Decode for CriterionProgress {
    fn decode(input: &mut &[u8]) -> Result<Self, crate::DecodeError> {
        Ok(Self(if bool::decode(input)? {
            Some(i64::decode(input)?)
        } else {
            None
        }))
    }
}

/// One criterion's progress entry of [`AdvancementProgress`].
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
pub struct CriterionEntry {
    /// The criterion name.
    pub name: String,
    /// Its progress.
    pub progress: CriterionProgress,
}

/// An advancement's progress (`AdvancementProgress.STREAM_CODEC`): its criteria, a map in
/// vanilla (the order is unspecified).
#[derive(Debug, Clone, PartialEq, Eq, Default, Encode, Decode)]
pub struct AdvancementProgress {
    /// The criteria by name.
    pub criteria: Vec<CriterionEntry>,
}

/// One advancement's progress entry of [`UpdateAdvancements`].
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
pub struct ProgressEntry {
    /// The advancement id.
    pub id: Identifier,
    /// The progress.
    pub progress: AdvancementProgress,
}

/// `minecraft:update_advancements`: a reset, the added advancements with their positions, the
/// removed ids, the changed progress and whether the client should show advancement messages.
#[derive(Debug, Clone, PartialEq, Encode, Decode, Packet)]
#[packet(id = cb::UPDATE_ADVANCEMENTS)]
pub struct UpdateAdvancements {
    /// Whether the client should clear its tree first (the first packet of a session).
    pub reset: bool,
    /// The added advancements.
    pub added: Vec<PositionedAdvancement>,
    /// The removed advancement ids.
    pub removed: Vec<Identifier>,
    /// The changed progress.
    pub progress: Vec<ProgressEntry>,
    /// Whether advancement messages are shown (`announceAdvancements`, always true from the
    /// player tick; the command can pass false).
    pub show_advancements: bool,
}

/// `minecraft:select_advancements_tab`: the tab the client shows (`None` clears it),
/// sent when the selected tab changes (`ClientboundSelectAdvancementsTabPacket`: a
/// nullable identifier).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SelectAdvancementsTab {
    /// The tab to select, or `None` for no tab.
    pub tab: Option<Identifier>,
}

impl Encode for SelectAdvancementsTab {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), crate::EncodeError> {
        self.tab.is_some().encode(out)?;
        if let Some(tab) = &self.tab {
            tab.encode(out)?;
        }
        Ok(())
    }
}

impl Decode for SelectAdvancementsTab {
    fn decode(input: &mut &[u8]) -> Result<Self, crate::DecodeError> {
        let tab = if bool::decode(input)? {
            Some(Identifier::decode(input)?)
        } else {
            None
        };
        Ok(Self { tab })
    }
}

impl Packet for SelectAdvancementsTab {
    const ID: i32 = cb::SELECT_ADVANCEMENTS_TAB;
    const NAME: &'static str = "minecraft:select_advancements_tab";
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decode_exact;

    fn id(path: &str) -> Identifier {
        Identifier::minecraft(path).unwrap()
    }

    fn round_trip<T: Encode + Decode + PartialEq + std::fmt::Debug>(value: &T) {
        let mut bytes = Vec::new();
        value.encode(&mut bytes).unwrap();
        assert_eq!(&decode_exact::<T>(&bytes).unwrap(), value);
    }

    #[test]
    fn display_flags_and_background_round_trip() {
        let display = DisplayInfo {
            title: TextComponent::text("title"),
            description: TextComponent::translatable("advancements.test.description", vec![]),
            icon: EncodedStackTemplate::bare(7, 1),
            frame: VarInt(1),
            flags: 1 | 2 | 4,
            background: Some(id("textures/gui/background")),
        };
        round_trip(&display);
        let without = DisplayInfo {
            background: None,
            flags: 2,
            ..display
        };
        round_trip(&without);
    }

    #[test]
    fn display_background_follows_the_flags_without_a_presence_byte() {
        let with = DisplayInfo {
            title: TextComponent::text("t"),
            description: TextComponent::text("d"),
            icon: EncodedStackTemplate::bare(7, 1),
            frame: VarInt(0),
            flags: 2,
            background: Some(id("gui/advancements/backgrounds/husbandry")),
        };
        let without = DisplayInfo {
            background: None,
            ..with.clone()
        };
        let (mut a, mut b) = (Vec::new(), Vec::new());
        with.encode(&mut a).unwrap();
        without.encode(&mut b).unwrap();
        let mut name = Vec::new();
        id("gui/advancements/backgrounds/husbandry")
            .encode(&mut name)
            .unwrap();
        // The same bytes up to the flags, then only the identifier: no presence byte.
        assert_eq!(a.len(), b.len() + name.len());
        assert!(a.ends_with(&name));
        let flags_at = b.len() - 4;
        assert_eq!(&b[flags_at..], &2_i32.to_be_bytes());
        assert_eq!(&a[flags_at..flags_at + 4], &3_i32.to_be_bytes());
        assert_eq!(decode_exact::<DisplayInfo>(&a).unwrap().flags, 3);
    }

    #[test]
    fn progress_encodes_obtained_as_a_bool_and_instant() {
        let progress = AdvancementProgress {
            criteria: vec![
                CriterionEntry {
                    name: "one".to_owned(),
                    progress: CriterionProgress(Some(1_234)),
                },
                CriterionEntry {
                    name: "two".to_owned(),
                    progress: CriterionProgress(None),
                },
            ],
        };
        round_trip(&progress);
        let mut bytes = Vec::new();
        CriterionProgress(None).encode(&mut bytes).unwrap();
        assert_eq!(bytes, [0]);
        let mut bytes = Vec::new();
        CriterionProgress(Some(5)).encode(&mut bytes).unwrap();
        assert_eq!(bytes, [1, 0, 0, 0, 0, 0, 0, 0, 5]);
    }

    #[test]
    fn update_advancements_round_trips() {
        let packet = UpdateAdvancements {
            reset: true,
            added: vec![PositionedAdvancement {
                id: id("story/root"),
                advancement: AdvancementUpdate {
                    parent: None,
                    display: Some(DisplayInfo {
                        title: TextComponent::text("t"),
                        description: TextComponent::text("d"),
                        icon: EncodedStackTemplate::bare(1, 1),
                        frame: VarInt(0),
                        flags: 2,
                        background: None,
                    }),
                    requirements: vec![vec!["criterion".to_owned()]],
                    sends_telemetry_event: true,
                },
                x: 0.0,
                y: 1.5,
            }],
            removed: vec![id("story/gone")],
            progress: vec![ProgressEntry {
                id: id("story/root"),
                progress: AdvancementProgress {
                    criteria: vec![CriterionEntry {
                        name: "criterion".to_owned(),
                        progress: CriterionProgress(Some(7)),
                    }],
                },
            }],
            show_advancements: true,
        };
        round_trip(&packet);
    }

    #[test]
    fn select_advancements_tab_nullable_round_trip() {
        let some = SelectAdvancementsTab {
            tab: Some(id("story/root")),
        };
        let mut bytes = Vec::new();
        some.encode(&mut bytes).unwrap();
        assert_eq!(bytes[0], 1);
        assert_eq!(decode_exact::<SelectAdvancementsTab>(&bytes).unwrap(), some);
        let none = SelectAdvancementsTab { tab: None };
        let mut bytes = Vec::new();
        none.encode(&mut bytes).unwrap();
        assert_eq!(bytes, [0]);
        assert_eq!(decode_exact::<SelectAdvancementsTab>(&bytes).unwrap(), none);
        assert_eq!(
            crate::encode_packet(&some).unwrap()[0],
            u8::try_from(cb::SELECT_ADVANCEMENTS_TAB).unwrap()
        );
    }

    #[test]
    fn award_stats_round_trips() {
        let packet = AwardStats {
            stats: vec![
                StatValue {
                    stat_type: VarInt(8),
                    value: VarInt(0),
                    amount: VarInt(20),
                },
                StatValue {
                    stat_type: VarInt(0),
                    value: VarInt(12),
                    amount: VarInt(1),
                },
            ],
        };
        round_trip(&packet);
    }
}
