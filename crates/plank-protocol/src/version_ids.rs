//! Packet id tables of every supported game version (ADR 0030 amendment A1).
//!
//! The protocol structs keep one type per packet; only their id on the wire depends on the
//! version. The adapter looks an id up here instead of assuming the compiled-in table.

/// One connection state and direction's packet ids, by packet name.
#[derive(Debug)]
pub struct PacketIds {
    /// Connection state, e.g. `play`.
    pub state: &'static str,
    /// `clientbound` or `serverbound`.
    pub direction: &'static str,
    /// `(packet name, id)`, in id order.
    pub packets: &'static [(&'static str, i32)],
}

impl PacketIds {
    /// The id of packet `name` in this state and direction.
    pub fn id_of(&self, name: &str) -> Option<i32> {
        self.packets
            .iter()
            .find(|(packet, _)| *packet == name)
            .map(|(_, id)| *id)
    }

    /// The name of the packet with `id`.
    pub fn name_of(&self, id: i32) -> Option<&'static str> {
        self.packets
            .iter()
            .find(|(_, packet_id)| *packet_id == id)
            .map(|(name, _)| *name)
    }
}

#[rustfmt::skip]
#[path = "generated/packet_ids_versions.rs"]
mod generated;

pub use generated::{PACKET_IDS_26_3, PACKET_IDS_26_4};

/// The packet id table of `version` (`26.3`, `26.4` or its release name `26.4.1`) for a state and direction.
pub fn table(version: &str, state: &str, direction: &str) -> Option<&'static PacketIds> {
    let tables = match version {
        "26.3" => PACKET_IDS_26_3,
        "26.4" | "26.4.1" => PACKET_IDS_26_4,
        _ => return None,
    };
    tables
        .iter()
        .find(|table| table.state == state && table.direction == direction)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_are_unique_and_contiguous() {
        for table in PACKET_IDS_26_3.iter().chain(PACKET_IDS_26_4) {
            let mut ids: Vec<i32> = table.packets.iter().map(|(_, id)| *id).collect();
            ids.sort_unstable();
            assert_eq!(
                ids,
                (0..i32::try_from(ids.len()).unwrap()).collect::<Vec<_>>(),
                "{}/{}",
                table.state,
                table.direction
            );
            for (name, id) in table.packets {
                assert_eq!(table.id_of(name), Some(*id));
                assert_eq!(table.name_of(*id), Some(*name));
            }
        }
    }

    #[test]
    fn shared_packet_names_round_trip() {
        for old in PACKET_IDS_26_3 {
            let new = table("26.3", old.state, old.direction)
                .and_then(|_| table("26.4", old.state, old.direction))
                .unwrap();
            for (name, _) in old.packets {
                if let Some(id) = new.id_of(name) {
                    assert_eq!(new.name_of(id), Some(*name));
                }
            }
        }
    }

    #[test]
    fn the_versions_differ_where_the_protocol_changed() {
        let old = table("26.3", "login", "clientbound").unwrap();
        let new = table("26.4", "login", "clientbound").unwrap();
        assert!(old.id_of("minecraft:hello").is_some());
        assert!(old.id_of("minecraft:login_compression").is_some());
        assert!(new.id_of("minecraft:key").is_some());
        assert!(new.id_of("minecraft:setup_compression").is_some());
        assert!(new.id_of("minecraft:apply_options").is_some());
        assert!(new.id_of("minecraft:hello").is_none());

        let old_play = table("26.3", "play", "clientbound").unwrap();
        let new_play = table("26.4", "play", "clientbound").unwrap();
        assert!(new_play.id_of("minecraft:add_entity_motion").is_some());
        assert!(old_play.id_of("minecraft:add_entity_motion").is_none());

        // 26.4 sends the command tree during configuration as well.
        assert!(
            table("26.4", "configuration", "clientbound")
                .unwrap()
                .id_of("minecraft:commands")
                .is_some()
        );
        assert!(
            table("26.3", "configuration", "clientbound")
                .unwrap()
                .id_of("minecraft:commands")
                .is_none()
        );
    }

    #[test]
    fn unknown_versions_have_no_table() {
        assert!(table("26.5", "play", "clientbound").is_none());
        assert!(table("26.3", "nope", "clientbound").is_none());
    }
}
