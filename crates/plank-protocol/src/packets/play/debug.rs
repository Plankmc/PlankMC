//! Debug subscriptions of the play state (M9 design D30, §2): the serverbound
//! `minecraft:debug_subscription_request` and the clientbound `minecraft:debug/event`.
//!
//! A client asks for a set of `minecraft:debug_subscription` registry entries; a server sends
//! the matching debug data only while the player is an operator. M9 serves one subscription,
//! [`debug_subscription::NEIGHBOR_UPDATES`]: every position the neighbour updater reports
//! becomes one `debug/event` whose value is that position. The other subscriptions are known by
//! id only; their values are kept as raw bytes.
//!
//! Wire layouts (26.3):
//!
//! * `debug_subscription_request`: a `VarInt` count (at most [`MAX_DEBUG_SUBSCRIPTIONS`]), then
//!   that many registry ids as `VarInt`s. The server keeps them as a set, so order and
//!   duplicates carry no meaning; an id outside the registry fails decoding, as in vanilla.
//! * `debug/event`: the subscription's registry id as a `VarInt`, then its value in that
//!   subscription's own encoding — a packed block position (`i64`) for `neighbor_updates`.

use plank_types::BlockPos;

use crate::codec::read_length;
use crate::ids::play::{clientbound as cb, serverbound as sb};
use crate::types::{RawBytes, VarInt};
use crate::{Decode, DecodeError, Encode, EncodeError, Packet};

/// Registry ids of `minecraft:debug_subscription` in 26.3 (`data/26.3/registries.json`).
pub mod debug_subscription {
    /// `minecraft:dedicated_server_tick_time`.
    pub const DEDICATED_SERVER_TICK_TIME: i32 = 0;
    /// `minecraft:bees`.
    pub const BEES: i32 = 1;
    /// `minecraft:brains`.
    pub const BRAINS: i32 = 2;
    /// `minecraft:breezes`.
    pub const BREEZES: i32 = 3;
    /// `minecraft:goal_selectors`.
    pub const GOAL_SELECTORS: i32 = 4;
    /// `minecraft:entity_paths`.
    pub const ENTITY_PATHS: i32 = 5;
    /// `minecraft:entity_block_intersections`.
    pub const ENTITY_BLOCK_INTERSECTIONS: i32 = 6;
    /// `minecraft:bee_hives`.
    pub const BEE_HIVES: i32 = 7;
    /// `minecraft:pois`.
    pub const POIS: i32 = 8;
    /// `minecraft:redstone_wire_orientations`.
    pub const REDSTONE_WIRE_ORIENTATIONS: i32 = 9;
    /// `minecraft:village_sections`.
    pub const VILLAGE_SECTIONS: i32 = 10;
    /// `minecraft:raids`.
    pub const RAIDS: i32 = 11;
    /// `minecraft:structures`.
    pub const STRUCTURES: i32 = 12;
    /// `minecraft:game_event_listeners`.
    pub const GAME_EVENT_LISTENERS: i32 = 13;
    /// `minecraft:neighbor_updates`: one event per position the neighbour updater reports.
    pub const NEIGHBOR_UPDATES: i32 = 14;
    /// `minecraft:game_events`.
    pub const GAME_EVENTS: i32 = 15;

    /// The entry names in registry order (the index is the id).
    pub const NAMES: [&str; 16] = [
        "minecraft:dedicated_server_tick_time",
        "minecraft:bees",
        "minecraft:brains",
        "minecraft:breezes",
        "minecraft:goal_selectors",
        "minecraft:entity_paths",
        "minecraft:entity_block_intersections",
        "minecraft:bee_hives",
        "minecraft:pois",
        "minecraft:redstone_wire_orientations",
        "minecraft:village_sections",
        "minecraft:raids",
        "minecraft:structures",
        "minecraft:game_event_listeners",
        "minecraft:neighbor_updates",
        "minecraft:game_events",
    ];

    /// Whether `id` is an entry of the registry.
    pub fn is_known(id: i32) -> bool {
        usize::try_from(id).is_ok_and(|i| i < NAMES.len())
    }

    /// The entry name of `id`, if it is one.
    pub fn name(id: i32) -> Option<&'static str> {
        usize::try_from(id).ok().and_then(|i| NAMES.get(i).copied())
    }
}

/// The most subscriptions one [`DebugSubscriptionRequest`] may carry.
pub const MAX_DEBUG_SUBSCRIPTIONS: usize = 32;

/// `minecraft:debug_subscription_request` (serverbound): the debug subscriptions the client
/// wants from now on (an empty set cancels them all).
#[derive(Debug, Clone, PartialEq, Eq, Default, Packet)]
#[packet(id = sb::DEBUG_SUBSCRIPTION_REQUEST)]
pub struct DebugSubscriptionRequest {
    /// Registry ids of [`debug_subscription`], in wire order (a set to the server).
    pub subscriptions: Vec<VarInt>,
}

impl DebugSubscriptionRequest {
    /// A request for the given registry ids, in this order.
    pub fn new(ids: &[i32]) -> Self {
        Self {
            subscriptions: ids.iter().copied().map(VarInt).collect(),
        }
    }

    /// Whether the request contains subscription `id`.
    pub fn contains(&self, id: i32) -> bool {
        self.subscriptions.iter().any(|s| s.0 == id)
    }
}

impl Encode for DebugSubscriptionRequest {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), EncodeError> {
        if self.subscriptions.len() > MAX_DEBUG_SUBSCRIPTIONS {
            return Err(EncodeError::CollectionTooLarge(self.subscriptions.len()));
        }
        self.subscriptions.encode(out)
    }
}

impl Decode for DebugSubscriptionRequest {
    fn decode(input: &mut &[u8]) -> Result<Self, DecodeError> {
        let len = read_length(input)?;
        if len > MAX_DEBUG_SUBSCRIPTIONS {
            return Err(DecodeError::InvalidLength(
                i64::try_from(len).unwrap_or(i64::MAX),
            ));
        }
        let mut subscriptions = Vec::with_capacity(len);
        for _ in 0..len {
            let id = VarInt::decode(input)?;
            if !debug_subscription::is_known(id.0) {
                return Err(DecodeError::InvalidValue {
                    what: "debug subscription",
                    value: id.0.into(),
                });
            }
            subscriptions.push(id);
        }
        Ok(Self { subscriptions })
    }
}

/// The subscription and value of a [`DebugEvent`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DebugEventValue {
    /// [`debug_subscription::NEIGHBOR_UPDATES`]: a position the neighbour updater reported.
    NeighborUpdate(BlockPos),
    /// Any other subscription: its registry id and the value bytes as sent.
    Other {
        /// Registry id of the subscription.
        subscription: VarInt,
        /// The value in the subscription's own encoding.
        value: RawBytes,
    },
}

impl Encode for DebugEventValue {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), EncodeError> {
        match self {
            Self::NeighborUpdate(pos) => {
                VarInt(debug_subscription::NEIGHBOR_UPDATES).encode(out)?;
                pos.encode(out)
            }
            Self::Other {
                subscription,
                value,
            } => {
                subscription.encode(out)?;
                value.encode(out)
            }
        }
    }
}

impl Decode for DebugEventValue {
    fn decode(input: &mut &[u8]) -> Result<Self, DecodeError> {
        let subscription = VarInt::decode(input)?;
        if subscription.0 == debug_subscription::NEIGHBOR_UPDATES {
            return Ok(Self::NeighborUpdate(BlockPos::decode(input)?));
        }
        Ok(Self::Other {
            subscription,
            value: RawBytes::decode(input)?,
        })
    }
}

/// `minecraft:debug/event` (clientbound): one event of a debug subscription.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode, Packet)]
#[packet(id = cb::DEBUG_EVENT)]
pub struct DebugEvent {
    /// The subscription and its value.
    pub event: DebugEventValue,
}

impl DebugEvent {
    /// A `neighbor_updates` event for `pos`.
    pub fn neighbor_update(pos: BlockPos) -> Self {
        Self {
            event: DebugEventValue::NeighborUpdate(pos),
        }
    }

    /// The registry id of the event's subscription.
    pub fn subscription(&self) -> i32 {
        match &self.event {
            DebugEventValue::NeighborUpdate(_) => debug_subscription::NEIGHBOR_UPDATES,
            DebugEventValue::Other { subscription, .. } => subscription.0,
        }
    }

    /// The position of a `neighbor_updates` event.
    pub fn neighbor_update_pos(&self) -> Option<BlockPos> {
        match self.event {
            DebugEventValue::NeighborUpdate(pos) => Some(pos),
            DebugEventValue::Other { .. } => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::debug_subscription::NEIGHBOR_UPDATES;
    use super::*;
    use crate::{decode_exact, encode_packet};

    #[test]
    fn m9_debug_subscription_ids_match_the_registry() {
        let text = include_str!("../../../../../data/26.3/registries.json");
        let json: serde_json::Value = serde_json::from_str(text).unwrap();
        let entries: Vec<&str> = json["minecraft:debug_subscription"]["entries"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e.as_str().unwrap())
            .collect();
        assert_eq!(entries, debug_subscription::NAMES);
        assert_eq!(
            debug_subscription::name(NEIGHBOR_UPDATES),
            Some("minecraft:neighbor_updates")
        );
        assert!(debug_subscription::is_known(15));
        assert!(!debug_subscription::is_known(16));
        assert!(!debug_subscription::is_known(-1));
    }

    #[test]
    fn m9_debug_subscription_request_layout() {
        let request = DebugSubscriptionRequest::new(&[NEIGHBOR_UPDATES]);
        assert!(request.contains(NEIGHBOR_UPDATES));
        assert!(!request.contains(debug_subscription::GAME_EVENTS));
        // Packet id 23, one entry, id 14.
        assert_eq!(encode_packet(&request).unwrap(), [23, 1, 14]);
        assert_eq!(
            decode_exact::<DebugSubscriptionRequest>(&[1, 14]).unwrap(),
            request
        );
        // The empty set cancels every subscription.
        assert_eq!(
            encode_packet(&DebugSubscriptionRequest::default()).unwrap(),
            [23, 0]
        );
    }

    #[test]
    fn m9_debug_subscription_request_limits() {
        let all: Vec<i32> = (0..16).chain(0..16).collect();
        let full = DebugSubscriptionRequest::new(&all);
        let bytes = encode_packet(&full).unwrap();
        assert_eq!(
            decode_exact::<DebugSubscriptionRequest>(&bytes[1..]).unwrap(),
            full
        );

        let too_many = DebugSubscriptionRequest::new(&[NEIGHBOR_UPDATES; 33]);
        assert!(encode_packet(&too_many).is_err());
        let mut body = vec![33];
        body.extend([14; 33]);
        assert!(decode_exact::<DebugSubscriptionRequest>(&body).is_err());
        // Unknown registry id.
        assert!(decode_exact::<DebugSubscriptionRequest>(&[1, 16]).is_err());
        // Truncated.
        assert!(decode_exact::<DebugSubscriptionRequest>(&[2, 14]).is_err());
    }

    #[test]
    fn m9_debug_event_neighbor_update_layout() {
        let pos = BlockPos::new(-1, -60, 2);
        let event = DebugEvent::neighbor_update(pos);
        let bytes = encode_packet(&event).unwrap();
        let mut expected = vec![29, 14];
        expected.extend_from_slice(&pos.pack().to_be_bytes());
        assert_eq!(bytes, expected);
        let decoded = decode_exact::<DebugEvent>(&bytes[1..]).unwrap();
        assert_eq!(decoded, event);
        assert_eq!(decoded.subscription(), NEIGHBOR_UPDATES);
        assert_eq!(decoded.neighbor_update_pos(), Some(pos));
        // A short position fails; trailing bytes too.
        assert!(decode_exact::<DebugEvent>(&bytes[1..bytes.len() - 1]).is_err());
        let mut long = bytes[1..].to_vec();
        long.push(0);
        assert!(decode_exact::<DebugEvent>(&long).is_err());
    }

    #[test]
    fn m9_debug_event_other_subscriptions_are_raw() {
        let body = [15, 1, 2, 3];
        let event = decode_exact::<DebugEvent>(&body).unwrap();
        assert_eq!(event.subscription(), debug_subscription::GAME_EVENTS);
        assert_eq!(event.neighbor_update_pos(), None);
        let mut out = Vec::new();
        event.encode(&mut out).unwrap();
        assert_eq!(out, body);
    }
}
