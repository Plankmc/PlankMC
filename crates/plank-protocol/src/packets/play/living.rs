//! Living players (M10 design §2): health, food and experience bars, the damage and hurt
//! packets, the combat-tracker events of a death, respawning, status effects and item
//! cooldowns (clientbound), and the client command that asks for a respawn (serverbound).
//!
//! Registry references are plain ids: `damage_event`'s damage type (`minecraft:damage_type`, a
//! synchronized registry, so the id is its position in the registry data the server sent) and
//! the effect of the mob effect packets (`minecraft:mob_effect`, a built-in registry) are written
//! as a `VarInt` id with no inline form.

use plank_types::{Identifier, TextComponent, Vec3};

use super::SpawnInfo;
use super::recipe::OptionalVarInt;
use crate::ids::play::{clientbound as cb, serverbound as sb};
use crate::types::VarInt;
use crate::{Decode, DecodeError, Encode, EncodeError, Packet};

// =============================================================================================
// Health, food and experience
// =============================================================================================

/// `minecraft:set_health`: the player's own health, food level and saturation
/// (`ClientboundSetHealthPacket`). Sent from the player's tick when one of them changed.
#[derive(Debug, Clone, Copy, PartialEq, Encode, Decode, Packet)]
#[packet(id = cb::SET_HEALTH)]
pub struct SetHealth {
    /// Health (0 or less shows the death screen).
    pub health: f32,
    /// Food level, 0 to 20.
    pub food: VarInt,
    /// Saturation, 0 to 20.
    pub saturation: f32,
}

/// `minecraft:set_experience`: the player's experience bar (`ClientboundSetExperiencePacket`).
/// The wire order is progress, level, total.
#[derive(Debug, Clone, Copy, PartialEq, Encode, Decode, Packet)]
#[packet(id = cb::SET_EXPERIENCE)]
pub struct SetExperience {
    /// Progress towards the next level, 0 to 1.
    pub progress: f32,
    /// The level.
    pub level: VarInt,
    /// Total experience points.
    pub total: VarInt,
}

// =============================================================================================
// Damage
// =============================================================================================

/// `minecraft:damage_event`: an entity took damage from a source
/// (`ClientboundDamageEventPacket`), sent to the entity's trackers and the entity itself.
///
/// The cause and direct entity ids are written as `id + 1`, 0 meaning no entity, the same
/// encoding as [`OptionalVarInt`].
#[derive(Debug, Clone, Copy, PartialEq, Encode, Decode, Packet)]
#[packet(id = cb::DAMAGE_EVENT)]
pub struct DamageEvent {
    /// The damaged entity.
    pub entity_id: VarInt,
    /// `minecraft:damage_type` registry id (registry data order).
    pub source_type: VarInt,
    /// The entity responsible (the shooter of an arrow, the attacker), if any.
    pub source_cause_id: OptionalVarInt,
    /// The entity that dealt the damage directly (the arrow, the attacker), if any.
    pub source_direct_id: OptionalVarInt,
    /// The source position, for sources without an entity that have one (explosions, bad
    /// respawn points).
    pub source_position: Option<Vec3>,
}

/// `minecraft:hurt_animation`: tilt the camera of a hurt player (`ClientboundHurtAnimationPacket`).
#[derive(Debug, Clone, Copy, PartialEq, Encode, Decode, Packet)]
#[packet(id = cb::HURT_ANIMATION)]
pub struct HurtAnimation {
    /// The hurt entity.
    pub entity_id: VarInt,
    /// The direction of the hit relative to the entity's yaw, in degrees.
    pub yaw: f32,
}

// =============================================================================================
// Combat tracker
// =============================================================================================

/// `minecraft:player_combat_enter` (empty): the player entered combat. Vanilla clients ignore
/// it; it exists for narration and is sent when the combat tracker starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Encode, Decode, Packet)]
#[packet(id = cb::PLAYER_COMBAT_ENTER)]
pub struct PlayerCombatEnter;

/// `minecraft:player_combat_end`: the player left combat after `duration` ticks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Encode, Decode, Packet)]
#[packet(id = cb::PLAYER_COMBAT_END)]
pub struct PlayerCombatEnd {
    /// How long the combat lasted, in ticks.
    pub duration: VarInt,
}

/// `minecraft:player_combat_kill`: the player died; the client opens the death screen with the
/// message (`ClientboundPlayerCombatKillPacket`).
#[derive(Debug, Clone, PartialEq, Encode, Decode, Packet)]
#[packet(id = cb::PLAYER_COMBAT_KILL)]
pub struct PlayerCombatKill {
    /// The dead player.
    pub player_id: VarInt,
    /// The death message (empty when death messages are hidden).
    pub message: TextComponent,
}

// =============================================================================================
// Respawn
// =============================================================================================

/// Bits of [`Respawn::data_to_keep`].
pub mod respawn_keep {
    /// Keep the attribute modifiers (`KEEP_ATTRIBUTE_MODIFIERS`).
    pub const ATTRIBUTE_MODIFIERS: u8 = 1;
    /// Keep the synched entity data (`KEEP_ENTITY_DATA`).
    pub const ENTITY_DATA: u8 = 2;
    /// Keep both (`KEEP_ALL_DATA`).
    pub const ALL: u8 = 3;
}

/// `minecraft:respawn`: the client recreates its player in a level
/// (`ClientboundRespawnPacket`). Vanilla keeps nothing after a death, the attribute modifiers
/// when leaving the End through its exit portal, and everything on a dimension change.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode, Packet)]
#[packet(id = cb::RESPAWN)]
pub struct Respawn {
    /// The level and spawn information, as in `login`.
    pub spawn: SpawnInfo,
    /// What the client keeps from the old player (see [`respawn_keep`]).
    pub data_to_keep: u8,
}

/// Actions of [`ClientCommand`] (`ServerboundClientCommandPacket.Action`, a `VarInt` ordinal).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ClientCommandAction {
    /// 0: the respawn button of the death screen (also sent on a hardcore death to switch to
    /// spectator).
    PerformRespawn,
    /// 1: the statistics screen opened.
    RequestStats,
    /// 2: the game rule screen opened.
    RequestGameruleValues,
}

impl ClientCommandAction {
    const ALL: [Self; 3] = [
        Self::PerformRespawn,
        Self::RequestStats,
        Self::RequestGameruleValues,
    ];

    /// The ordinal.
    pub const fn ordinal(self) -> i32 {
        match self {
            Self::PerformRespawn => 0,
            Self::RequestStats => 1,
            Self::RequestGameruleValues => 2,
        }
    }
}

impl Encode for ClientCommandAction {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), EncodeError> {
        VarInt(self.ordinal()).encode(out)
    }
}

impl Decode for ClientCommandAction {
    fn decode(input: &mut &[u8]) -> Result<Self, DecodeError> {
        let ordinal = VarInt::decode(input)?.0;
        usize::try_from(ordinal)
            .ok()
            .and_then(|i| Self::ALL.get(i).copied())
            .ok_or(DecodeError::InvalidValue {
                what: "client command action",
                value: ordinal.into(),
            })
    }
}

/// `minecraft:client_command` (serverbound): respawn, or a statistics or game rule request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Encode, Decode, Packet)]
#[packet(id = sb::CLIENT_COMMAND)]
pub struct ClientCommand {
    /// The action.
    pub action: ClientCommandAction,
}

// =============================================================================================
// Status effects
// =============================================================================================

/// Flag bits of [`UpdateMobEffect::flags`].
pub mod mob_effect_flags {
    /// The effect comes from a beacon or a conduit (fainter particles).
    pub const AMBIENT: u8 = 1;
    /// The effect shows particles.
    pub const VISIBLE: u8 = 2;
    /// The effect shows its icon.
    pub const SHOW_ICON: u8 = 4;
    /// The client blends the effect in (darkness's fade; vanilla sets it when the effect is
    /// new to the entity and blends).
    pub const BLEND: u8 = 8;
}

/// `minecraft:update_mob_effect`: an effect was added or changed on an entity
/// (`ClientboundUpdateMobEffectPacket`). Sent to the affected player; Plank sends no effects of
/// other entities (only particles through synched data).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Encode, Decode, Packet)]
#[packet(id = cb::UPDATE_MOB_EFFECT)]
pub struct UpdateMobEffect {
    /// The entity.
    pub entity_id: VarInt,
    /// `minecraft:mob_effect` registry id.
    pub effect: VarInt,
    /// The amplifier (level − 1).
    pub amplifier: VarInt,
    /// Remaining ticks, −1 for an infinite effect.
    pub duration: VarInt,
    /// See [`mob_effect_flags`] (a byte).
    pub flags: u8,
}

impl UpdateMobEffect {
    /// Builds the flag byte the way vanilla does.
    #[allow(clippy::fn_params_excessive_bools)] // the four flags of an effect instance
    pub const fn pack_flags(ambient: bool, visible: bool, show_icon: bool, blend: bool) -> u8 {
        let mut flags = 0;
        if ambient {
            flags |= mob_effect_flags::AMBIENT;
        }
        if visible {
            flags |= mob_effect_flags::VISIBLE;
        }
        if show_icon {
            flags |= mob_effect_flags::SHOW_ICON;
        }
        if blend {
            flags |= mob_effect_flags::BLEND;
        }
        flags
    }

    /// Whether the effect is ambient.
    pub const fn is_ambient(&self) -> bool {
        self.flags & mob_effect_flags::AMBIENT != 0
    }

    /// Whether the effect shows particles.
    pub const fn is_visible(&self) -> bool {
        self.flags & mob_effect_flags::VISIBLE != 0
    }

    /// Whether the effect shows its icon.
    pub const fn shows_icon(&self) -> bool {
        self.flags & mob_effect_flags::SHOW_ICON != 0
    }

    /// Whether the client blends the effect in.
    pub const fn blends(&self) -> bool {
        self.flags & mob_effect_flags::BLEND != 0
    }
}

/// `minecraft:remove_mob_effect`: an effect ended or was cleared
/// (`ClientboundRemoveMobEffectPacket`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Encode, Decode, Packet)]
#[packet(id = cb::REMOVE_MOB_EFFECT)]
pub struct RemoveMobEffect {
    /// The entity.
    pub entity_id: VarInt,
    /// `minecraft:mob_effect` registry id.
    pub effect: VarInt,
}

// =============================================================================================
// Item cooldowns
// =============================================================================================

/// `minecraft:cooldown`: an item cooldown group starts (or ends, with duration 0)
/// (`ClientboundCooldownPacket`).
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode, Packet)]
#[packet(id = cb::COOLDOWN)]
pub struct Cooldown {
    /// The group: the item's `use_cooldown` group, or the item id.
    pub group: Identifier,
    /// Ticks, 0 to end it.
    pub duration: VarInt,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::packets::play::{GlobalPos, OptionalGameMode, Serverbound};
    use crate::{decode_exact, encode_packet};
    use plank_types::BlockPos;
    use proptest::prelude::*;

    fn body<T: Packet + Encode>(packet: &T) -> Vec<u8> {
        let bytes = encode_packet(packet).unwrap();
        let (id, body) = crate::frame::split_packet_id(&bytes).unwrap();
        assert_eq!(id, T::ID);
        body.to_vec()
    }

    #[test]
    fn m10_set_health_layout() {
        let packet = SetHealth {
            health: 17.5,
            food: VarInt(20),
            saturation: 5.0,
        };
        let bytes = encode_packet(&packet).unwrap();
        assert_eq!(bytes[0], 107);
        assert_eq!(bytes[1..5], 17.5f32.to_be_bytes());
        assert_eq!(bytes[5], 20);
        assert_eq!(bytes[6..], 5.0f32.to_be_bytes());
        assert_eq!(decode_exact::<SetHealth>(&bytes[1..]).unwrap(), packet);
    }

    #[test]
    fn m10_set_experience_order() {
        let packet = SetExperience {
            progress: 0.5,
            level: VarInt(3),
            total: VarInt(300),
        };
        let bytes = encode_packet(&packet).unwrap();
        assert_eq!(bytes[0], 106);
        // Progress, level, then total.
        assert_eq!(bytes[1..], [0x3F, 0, 0, 0, 3, 0xAC, 0x02]);
    }

    #[test]
    fn m10_damage_event_layout() {
        let melee = DamageEvent {
            entity_id: VarInt(7),
            source_type: VarInt(30),
            source_cause_id: OptionalVarInt(Some(9)),
            source_direct_id: OptionalVarInt(Some(9)),
            source_position: None,
        };
        let bytes = encode_packet(&melee).unwrap();
        assert_eq!(bytes, [26, 7, 30, 10, 10, 0]);
        let fall = DamageEvent {
            entity_id: VarInt(7),
            source_type: VarInt(16),
            source_cause_id: OptionalVarInt(None),
            source_direct_id: OptionalVarInt(None),
            source_position: Some(Vec3::new(1.0, 2.0, 3.0)),
        };
        let bytes = body(&fall);
        assert_eq!(bytes[..5], [7, 16, 0, 0, 1]);
        assert_eq!(bytes[5..13], 1.0f64.to_be_bytes());
        assert_eq!(bytes.len(), 5 + 24);
        assert_eq!(decode_exact::<DamageEvent>(&bytes).unwrap(), fall);
    }

    #[test]
    fn m10_combat_packets_layout() {
        assert_eq!(encode_packet(&PlayerCombatEnter).unwrap(), [69]);
        assert_eq!(
            encode_packet(&PlayerCombatEnd {
                duration: VarInt(200)
            })
            .unwrap(),
            [68, 0xC8, 0x01]
        );
        let kill = PlayerCombatKill {
            player_id: VarInt(5),
            message: TextComponent::translatable("death.attack.fall", vec![]),
        };
        let bytes = body(&kill);
        assert_eq!(bytes[0], 5);
        assert_eq!(decode_exact::<PlayerCombatKill>(&bytes).unwrap(), kill);
        let hurt = HurtAnimation {
            entity_id: VarInt(5),
            yaw: 90.0,
        };
        assert_eq!(encode_packet(&hurt).unwrap(), [44, 5, 0x42, 0xB4, 0, 0]);
    }

    #[test]
    fn m10_respawn_layout() {
        let packet = Respawn {
            spawn: SpawnInfo {
                dimension_type: VarInt(0),
                dimension: Identifier::minecraft("overworld").unwrap(),
                hashed_seed: 1,
                game_mode: VarInt(0),
                previous_game_mode: OptionalGameMode(None),
                is_debug: false,
                is_flat: true,
                last_death_location: Some(GlobalPos {
                    dimension: Identifier::minecraft("overworld").unwrap(),
                    pos: BlockPos::new(1, 2, 3),
                }),
                portal_cooldown: VarInt(0),
                sea_level: VarInt(-63),
            },
            data_to_keep: respawn_keep::ENTITY_DATA,
        };
        let bytes = body(&packet);
        assert_eq!(*bytes.last().unwrap(), 2);
        assert_eq!(decode_exact::<Respawn>(&bytes).unwrap(), packet);
        assert_eq!(encode_packet(&packet).unwrap()[0], 85);
    }

    #[test]
    fn spawn_info_follows_the_wire_version() {
        use crate::types::{with_packet_encode_version, with_stack_decode_version};
        use plank_data::GameVersion;

        let spawn = SpawnInfo {
            dimension_type: VarInt(1),
            dimension: Identifier::minecraft("overworld").unwrap(),
            hashed_seed: 42,
            game_mode: VarInt(1),
            previous_game_mode: OptionalGameMode(Some(2)),
            is_debug: true,
            is_flat: true,
            last_death_location: None,
            portal_cooldown: VarInt(3),
            sea_level: VarInt(63),
        };
        let encode = |spawn: &SpawnInfo| {
            let mut out = Vec::new();
            spawn.encode(&mut out).unwrap();
            out
        };
        // The in-process form and the 26.3 wire carry the seed and the debug flag.
        let full = encode(&spawn);
        assert_eq!(decode_exact::<SpawnInfo>(&full).unwrap(), spawn);
        let old = with_packet_encode_version(Some(GameVersion::V26_3), || encode(&spawn));
        assert_eq!(old, full);
        assert_eq!(
            with_stack_decode_version(Some(GameVersion::V26_3), || {
                decode_exact::<SpawnInfo>(&old)
            })
            .unwrap(),
            spawn
        );
        // 26.4 dropped both fields (8 bytes of seed and the debug flag).
        let new = with_packet_encode_version(Some(GameVersion::V26_4), || encode(&spawn));
        assert_eq!(new.len(), full.len() - 9);
        let decoded =
            with_stack_decode_version(Some(GameVersion::V26_4), || decode_exact::<SpawnInfo>(&new))
                .unwrap();
        assert_eq!(decoded.hashed_seed, 0);
        assert!(!decoded.is_debug);
        assert_eq!(
            SpawnInfo {
                hashed_seed: 42,
                is_debug: true,
                ..decoded
            },
            spawn
        );
    }

    #[test]
    fn client_command_actions() {
        for (action, ordinal) in [
            (ClientCommandAction::PerformRespawn, 0u8),
            (ClientCommandAction::RequestStats, 1),
            (ClientCommandAction::RequestGameruleValues, 2),
        ] {
            let packet = ClientCommand { action };
            let bytes = encode_packet(&packet).unwrap();
            assert_eq!(bytes, [12, ordinal]);
            assert_eq!(
                Serverbound::decode_packet(&bytes).unwrap(),
                Serverbound::ClientCommand(packet)
            );
        }
        assert!(decode_exact::<ClientCommand>(&[3]).is_err());
        assert!(decode_exact::<ClientCommand>(&[0x7F]).is_err());
    }

    #[test]
    fn update_mob_effect_flags() {
        let flags = UpdateMobEffect::pack_flags(false, true, true, false);
        assert_eq!(flags, 6);
        let packet = UpdateMobEffect {
            entity_id: VarInt(5),
            effect: VarInt(9),
            amplifier: VarInt(1),
            duration: VarInt(-1),
            flags,
        };
        let bytes = encode_packet(&packet).unwrap();
        // Packet id 136 (two bytes), entity, effect, amplifier, the VarInt −1, the flags.
        assert_eq!(
            bytes,
            [0x88, 0x01, 5, 9, 1, 0xFF, 0xFF, 0xFF, 0xFF, 0x0F, 6]
        );
        let decoded = decode_exact::<UpdateMobEffect>(&bytes[2..]).unwrap();
        assert_eq!(decoded, packet);
        assert!(decoded.is_visible() && decoded.shows_icon());
        assert!(!decoded.is_ambient() && !decoded.blends());
        assert_eq!(UpdateMobEffect::pack_flags(true, true, true, true), 15);
        assert_eq!(UpdateMobEffect::pack_flags(true, false, false, false), 1);
        assert_eq!(UpdateMobEffect::pack_flags(false, false, false, true), 8);
        let remove = RemoveMobEffect {
            entity_id: VarInt(5),
            effect: VarInt(9),
        };
        assert_eq!(encode_packet(&remove).unwrap(), [80, 5, 9]);
    }

    #[test]
    fn m10_cooldown_layout() {
        let packet = Cooldown {
            group: Identifier::minecraft("ender_pearl").unwrap(),
            duration: VarInt(20),
        };
        let bytes = body(&packet);
        let mut expected = vec![21];
        expected.extend_from_slice(b"minecraft:ender_pearl");
        expected.push(20);
        assert_eq!(bytes, expected);
        assert_eq!(encode_packet(&packet).unwrap()[0], 23);
        assert_eq!(decode_exact::<Cooldown>(&bytes).unwrap(), packet);
    }

    fn arb_optional_id() -> impl Strategy<Value = OptionalVarInt> {
        proptest::option::of(0..i32::MAX).prop_map(OptionalVarInt)
    }

    proptest! {
        #[test]
        fn m10_living_packets_round_trip(
            id in any::<i32>(),
            health in -100.0f32..100.0,
            food in 0..=20i32,
            saturation in 0.0f32..20.0,
            level in 0..30_000i32,
            total in 0..i32::MAX,
            kind in 0..60i32,
            cause in arb_optional_id(),
            direct in arb_optional_id(),
            position in proptest::option::of((-3.0e7f64..3.0e7, -64.0f64..320.0, -3.0e7f64..3.0e7)),
            yaw in -180.0f32..180.0,
            duration in -1..1_000_000i32,
            flags in 0u8..16,
            group in "[a-z_]{1,16}",
            keep in 0u8..4,
        ) {
            let packet = SetHealth { health, food: VarInt(food), saturation };
            prop_assert_eq!(decode_exact::<SetHealth>(&body(&packet)).unwrap(), packet);
            let packet = SetExperience {
                progress: saturation / 20.0,
                level: VarInt(level),
                total: VarInt(total),
            };
            prop_assert_eq!(decode_exact::<SetExperience>(&body(&packet)).unwrap(), packet);
            let packet = DamageEvent {
                entity_id: VarInt(id),
                source_type: VarInt(kind),
                source_cause_id: cause,
                source_direct_id: direct,
                source_position: position.map(|(x, y, z)| Vec3::new(x, y, z)),
            };
            prop_assert_eq!(decode_exact::<DamageEvent>(&body(&packet)).unwrap(), packet);
            let packet = HurtAnimation { entity_id: VarInt(id), yaw };
            prop_assert_eq!(decode_exact::<HurtAnimation>(&body(&packet)).unwrap(), packet);
            let packet = PlayerCombatEnd { duration: VarInt(duration) };
            prop_assert_eq!(decode_exact::<PlayerCombatEnd>(&body(&packet)).unwrap(), packet);
            let packet = PlayerCombatKill {
                player_id: VarInt(id),
                message: TextComponent::text(group.clone()),
            };
            prop_assert_eq!(decode_exact::<PlayerCombatKill>(&body(&packet)).unwrap(), packet);
            let packet = UpdateMobEffect {
                entity_id: VarInt(id),
                effect: VarInt(kind),
                amplifier: VarInt(level % 256),
                duration: VarInt(duration),
                flags,
            };
            prop_assert_eq!(decode_exact::<UpdateMobEffect>(&body(&packet)).unwrap(), packet);
            let packet = RemoveMobEffect { entity_id: VarInt(id), effect: VarInt(kind) };
            prop_assert_eq!(decode_exact::<RemoveMobEffect>(&body(&packet)).unwrap(), packet);
            let packet = Cooldown {
                group: Identifier::minecraft(&group).unwrap(),
                duration: VarInt(duration.max(0)),
            };
            prop_assert_eq!(decode_exact::<Cooldown>(&body(&packet)).unwrap(), packet);
            let packet = Respawn {
                spawn: SpawnInfo {
                    dimension_type: VarInt(kind % 4),
                    dimension: Identifier::minecraft(&group).unwrap(),
                    hashed_seed: i64::from(id),
                    game_mode: VarInt(food % 4),
                    previous_game_mode: OptionalGameMode(
                        u8::try_from(food % 5).ok().and_then(|m| m.checked_sub(1)),
                    ),
                    is_debug: false,
                    is_flat: flags & 1 != 0,
                    last_death_location: None,
                    portal_cooldown: VarInt(level),
                    sea_level: VarInt(-63),
                },
                data_to_keep: keep,
            };
            prop_assert_eq!(decode_exact::<Respawn>(&body(&packet)).unwrap(), packet);
        }
    }
}
