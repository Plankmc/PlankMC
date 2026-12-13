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
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
pub struct DisplayInfo {
    /// The title.
    pub title: TextComponent,
    /// The description.
    pub description: TextComponent,
    /// The icon.
    pub icon: EncodedStackTemplate,
    /// `AdvancementType` id: 0 task, 1 challenge, 2 goal.
    pub frame: VarInt,
    /// Bit 1: a background is present; bit 2: show a toast; bit 4: hidden.
    pub flags: i32,
    /// The background texture of a root tab, when `flags & 1 != 0`.
    pub background: Option<Identifier>,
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
