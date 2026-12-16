//! What [`plank_app::install_protocol_hooks`] must make possible: the whole product path of a
//! stack in a 26.3 session. These tests live in their own binary on purpose. The measuring hook is
//! process-wide and the test kit's client installs one too, so an in-process server test can pass
//! while a real server, which has only its own hooks, drops the packet.

#![allow(
    clippy::unwrap_used,
    reason = "test code: a failed unwrap fails the test"
)]

use plank_data::GameVersion;
use plank_protocol::State;
use plank_protocol::version::VersionAdapter;
use plank_protocol::version_ids;

fn id(version: GameVersion, packet: &str) -> u8 {
    let id = version_ids::table(version.name(), "play", "clientbound")
        .and_then(|table| table.id_of(packet))
        .unwrap();
    u8::try_from(id).unwrap()
}

/// `container_set_slot` with a damaged pickaxe: menu 0, state 1, slot 36, one item, one component
/// added (`minecraft:damage`, id 3 in both versions) with the value 7, none removed.
fn damaged_pickaxe(version: GameVersion) -> Vec<u8> {
    let item = plank_data::registry::static_registry_for(version, "minecraft:item")
        .and_then(|items| items.id_of("minecraft:iron_pickaxe"))
        .unwrap();
    let mut bytes = vec![id(version, "minecraft:container_set_slot"), 0, 1, 0, 36, 1];
    assert!((128..16384).contains(&item), "a two-byte VarInt");
    bytes.extend([
        u8::try_from(item & 0x7F).unwrap() | 0x80,
        u8::try_from(item >> 7).unwrap(),
    ]);
    bytes.extend([1, 0, 3, 7]);
    bytes
}

/// A 26.3 client sees the damage of its tools: the packet reaches it with that version's ids.
#[test]
fn a_stack_with_components_reaches_a_26_3_client() {
    plank_app::install_protocol_hooks();
    let adapter = VersionAdapter::explicit(GameVersion::V26_4, GameVersion::V26_3);
    let sent = adapter.clientbound(State::Play, &damaged_pickaxe(GameVersion::V26_4));
    match sent {
        Ok(bytes) => assert_eq!(bytes, damaged_pickaxe(GameVersion::V26_3)),
        Err(error) => panic!("the server drops the packet: {error}"),
    }
}
