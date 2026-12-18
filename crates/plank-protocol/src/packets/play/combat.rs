//! Combat and entity interaction input (serverbound, M10 design §2): attacking an entity,
//! interacting with one, and a spectator choosing an entity to watch. The spear's stab and the
//! release of a used item are statuses of `player_action`
//! ([`PlayerActionKind::Stab`](super::PlayerActionKind::Stab) and
//! [`PlayerActionKind::ReleaseUseItem`](super::PlayerActionKind::ReleaseUseItem)).

use super::block::InteractionHand;
use super::recipe::OptionalVarInt;
use crate::ids::play::serverbound as sb;
use crate::types::{LpVec3, VarInt};
use crate::{Decode, Encode, Packet};

/// `minecraft:attack`: the player attacks an entity (`ServerboundAttackPacket`). Since 26.1 an
/// attack is its own packet; the client follows it with a `punch` for the swing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Encode, Decode, Packet)]
#[packet(id = sb::ATTACK)]
pub struct Attack {
    /// The target entity.
    pub entity_id: VarInt,
}

/// `minecraft:interact`: the player uses a hand on an entity (`ServerboundInteractPacket`).
/// The client sends one packet per hand it tries, main hand first.
#[derive(Debug, Clone, Copy, PartialEq, Encode, Decode, Packet)]
#[packet(id = sb::INTERACT)]
pub struct Interact {
    /// The target entity.
    pub entity_id: VarInt,
    /// The hand (a `VarInt` id; out-of-range ids read as the main hand).
    pub hand: InteractionHand,
    /// Where the look ray hit the target, relative to the target's position (a low-precision
    /// vector, see [`LpVec3`]).
    pub location: LpVec3,
    /// Whether the secondary-action key (sneak) is held; the server updates the player's
    /// shift-key state from it.
    pub using_secondary_action: bool,
}

/// `minecraft:spectator_action`: a spectator picks an entity to watch through
/// (`ServerboundSpectatorActionPacket`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Encode, Decode, Packet)]
#[packet(id = sb::SPECTATOR_ACTION)]
pub struct SpectatorAction {
    /// The entity to spectate (`id + 1`, 0 for none).
    pub target: OptionalVarInt,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::packets::play::{PlayerAction, PlayerActionKind, Serverbound};
    use crate::{decode_exact, encode_packet};
    use plank_types::{BlockPos, Vec3};
    use proptest::prelude::*;

    #[test]
    fn m10_attack_layout() {
        let packet = Attack {
            entity_id: VarInt(300),
        };
        let bytes = encode_packet(&packet).unwrap();
        assert_eq!(bytes, [1, 0xAC, 0x02]);
        assert_eq!(
            Serverbound::decode_packet(&bytes).unwrap(),
            Serverbound::Attack(packet)
        );
    }

    #[test]
    fn interact_lpvec3_and_flags() {
        // At the target's origin, off hand, not sneaking: the vector is one zero byte.
        let zero = Interact {
            entity_id: VarInt(7),
            hand: InteractionHand::OffHand,
            location: LpVec3::ZERO,
            using_secondary_action: false,
        };
        let bytes = encode_packet(&zero).unwrap();
        assert_eq!(bytes, [26, 7, 1, 0, 0]);
        assert_eq!(
            Serverbound::decode_packet(&bytes).unwrap(),
            Serverbound::Interact(zero)
        );

        // A hit on a player's chest, main hand, sneaking: scale 1 (no continuation), six
        // vector bytes, then the flag.
        let chest = Interact {
            entity_id: VarInt(7),
            hand: InteractionHand::MainHand,
            location: LpVec3(Vec3::new(0.25, 1.0, -0.25)),
            using_secondary_action: true,
        };
        let bytes = encode_packet(&chest).unwrap();
        assert_eq!(bytes.len(), 1 + 1 + 1 + 6 + 1);
        assert_eq!(bytes[..3], [26, 7, 0]);
        assert_eq!(bytes[3] & 7, 1, "scale 1, no continuation bit");
        assert_eq!(*bytes.last().unwrap(), 1);
        let Serverbound::Interact(decoded) = Serverbound::decode_packet(&bytes).unwrap() else {
            panic!("not an interact");
        };
        assert!(decoded.using_secondary_action);
        assert_eq!(decoded.hand, InteractionHand::MainHand);
        let v = decoded.location.0;
        assert!((v.x - 0.25).abs() < 1e-4 && (v.y - 1.0).abs() < 1e-4 && (v.z + 0.25).abs() < 1e-4);
        // Re-encoding the quantized vector gives the same bytes.
        assert_eq!(encode_packet(&decoded).unwrap(), bytes);

        // A far hit (scale 5) carries the continuation VarInt before the flag.
        let far = Interact {
            location: LpVec3(Vec3::new(4.5, 0.0, 0.0)),
            ..chest
        };
        let bytes = encode_packet(&far).unwrap();
        assert_eq!(bytes.len(), 1 + 1 + 1 + 7 + 1);
        assert_eq!(bytes[3] & 4, 4);

        // An unknown hand id reads as the main hand; a flag above 1 is refused.
        assert_eq!(
            decode_exact::<Interact>(&[7, 5, 0, 0]).unwrap().hand,
            InteractionHand::MainHand
        );
        assert!(decode_exact::<Interact>(&[7, 0, 0, 2]).is_err());
    }

    #[test]
    fn m10_spectator_action_layout() {
        let some = SpectatorAction {
            target: OptionalVarInt(Some(9)),
        };
        assert_eq!(encode_packet(&some).unwrap(), [63, 10]);
        let none = SpectatorAction {
            target: OptionalVarInt(None),
        };
        let bytes = encode_packet(&none).unwrap();
        assert_eq!(bytes, [63, 0]);
        assert_eq!(
            Serverbound::decode_packet(&bytes).unwrap(),
            Serverbound::SpectatorAction(none)
        );
    }

    #[test]
    fn player_action_release_and_stab() {
        // `RELEASE_USE_ITEM` is ordinal 6 and `STAB` ordinal 8 of
        // `ServerboundPlayerActionPacket.Action`; the client sends both with the origin, face
        // down (0) and sequence 0.
        for (action, ordinal) in [
            (PlayerActionKind::ReleaseUseItem, 6u8),
            (PlayerActionKind::Stab, 8),
        ] {
            let packet = PlayerAction {
                action,
                pos: BlockPos::new(0, 0, 0),
                face: 0,
                sequence: VarInt(0),
            };
            let bytes = crate::types::with_packet_encode_version(
                Some(plank_data::GameVersion::V26_3),
                || encode_packet(&packet),
            )
            .unwrap();
            assert_eq!(bytes, [41, ordinal, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
            assert_eq!(
                crate::types::with_stack_decode_version(
                    Some(plank_data::GameVersion::V26_3),
                    || { Serverbound::decode_packet(&bytes) }
                )
                .unwrap(),
                Serverbound::PlayerAction(packet)
            );
            assert!(!action.is_digging());
            assert_eq!(action.ordinal(), i32::from(ordinal));
        }
        // Ordinal 9 does not exist in 26.3 (it is 26.4's stab).
        assert!(
            crate::types::with_stack_decode_version(Some(plank_data::GameVersion::V26_3), || {
                decode_exact::<PlayerAction>(&[9, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0])
            })
            .is_err()
        );
    }

    proptest! {
        #[test]
        fn m10_combat_input_round_trips(
            id in any::<i32>(),
            off_hand in any::<bool>(),
            sneaking in any::<bool>(),
            target in proptest::option::of(0..i32::MAX),
        ) {
            let packet = Attack { entity_id: VarInt(id) };
            let bytes = encode_packet(&packet).unwrap();
            prop_assert_eq!(Serverbound::decode_packet(&bytes).unwrap(), Serverbound::Attack(packet));
            let packet = Interact {
                entity_id: VarInt(id),
                hand: if off_hand { InteractionHand::OffHand } else { InteractionHand::MainHand },
                location: LpVec3::ZERO,
                using_secondary_action: sneaking,
            };
            let bytes = encode_packet(&packet).unwrap();
            prop_assert_eq!(Serverbound::decode_packet(&bytes).unwrap(), Serverbound::Interact(packet));
            let packet = SpectatorAction { target: OptionalVarInt(target) };
            let bytes = encode_packet(&packet).unwrap();
            prop_assert_eq!(
                Serverbound::decode_packet(&bytes).unwrap(),
                Serverbound::SpectatorAction(packet)
            );
        }

        #[test]
        fn m10_interact_location_is_stable_after_one_quantization(
            x in -0.6f64..0.6,
            y in 0.0f64..1.8,
            z in -0.6f64..0.6,
        ) {
            prop_assume!(x.abs().max(y.abs()).max(z.abs()) > 0.01);
            let packet = Interact {
                entity_id: VarInt(3),
                hand: InteractionHand::MainHand,
                location: LpVec3(Vec3::new(x, y, z)),
                using_secondary_action: false,
            };
            let bytes = encode_packet(&packet).unwrap();
            let decoded = decode_exact::<Interact>(&bytes[1..]).unwrap();
            prop_assert!((decoded.location.0.y - y).abs() < 2e-4);
            let max = decoded.location.0.x.abs().max(decoded.location.0.y.abs()).max(decoded.location.0.z.abs());
            prop_assume!((max.ceil() - x.abs().max(y.abs()).max(z.abs()).ceil()).abs() < 0.5);
            prop_assert_eq!(encode_packet(&decoded).unwrap(), bytes);
        }
    }
}
