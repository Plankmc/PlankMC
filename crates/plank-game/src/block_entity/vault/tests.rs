//! Vaults over an in-memory world: the data codecs and the state machine.

use super::*;
use crate::world::flags::UpdateFlags;
use crate::world::memory::MemoryWorld;
use plank_nbt::Compound;

fn vault_state(name: &str) -> u16 {
    let block = state::default_of("minecraft:vault").unwrap();
    state::with(block, "vault_state", name)
}

#[test]
fn config_defaults_and_codec() {
    let default = VaultConfig::default();
    assert_eq!(default.activation_range, 4.0);
    assert_eq!(default.deactivation_range, 4.5);
    assert!(!default.key_item.is_empty());
    // Absent config: the default.
    assert_eq!(VaultConfig::decode(&Compound::new()), default);
    // Present but empty: no key item (the codec's empty stack).
    let empty = Compound::new().with(CONFIG, Compound::new());
    let decoded = VaultConfig::decode(&empty);
    assert!(decoded.key_item.is_empty());
    // Activation above deactivation: the default.
    let invalid = Compound::new().with(
        CONFIG,
        Compound::new()
            .with("activation_range", 5.0)
            .with("deactivation_range", 4.0),
    );
    assert_eq!(VaultConfig::decode(&invalid), default);
    // A round trip keeps the non-default fields.
    let config = VaultConfig {
        loot_table: "minecraft:chests/trial_chambers/reward_common".to_owned(),
        activation_range: 3.0,
        deactivation_range: 6.0,
        key_item: default.key_item.clone(),
        override_loot_table_to_display: Some(
            "minecraft:chests/trial_chambers/reward_unique".to_owned(),
        ),
    };
    let mut out = Compound::new();
    config.encode(&mut out);
    assert_eq!(VaultConfig::decode(&out), config);
}

#[test]
fn ejection_progress() {
    let mut data = VaultServerData::default();
    let item = ItemStack::of(
        plank_items::ItemId::from_name("minecraft:emerald").unwrap(),
        1,
    );
    data.set_items_to_eject(vec![item.clone(), item.clone(), item]);
    assert_eq!(data.ejection_progress(), 0.0);
    data.pop_next_item_to_eject();
    assert!((data.ejection_progress() - 0.5).abs() < 1e-6);
    data.pop_next_item_to_eject();
    assert!((data.ejection_progress() - 1.0).abs() < 1e-6);
    data.pop_next_item_to_eject();
    assert!(data.items_to_eject.is_empty());
    // One ejection needed: always 1.
    let mut one = VaultServerData::default();
    one.set_items_to_eject(vec![ItemStack::EMPTY]);
    assert_eq!(one.ejection_progress(), 1.0);
}

#[test]
fn trial_chamber_tables_decode() {
    for id in [
        DEFAULT_LOOT_TABLE,
        "minecraft:chests/trial_chambers/reward_common",
        "minecraft:chests/trial_chambers/reward_rare",
        "minecraft:chests/trial_chambers/reward_unique",
        "minecraft:chests/trial_chambers/reward_ominous",
        "minecraft:chests/trial_chambers/reward_ominous_common",
        "minecraft:chests/trial_chambers/reward_ominous_rare",
        "minecraft:chests/trial_chambers/reward_ominous_unique",
        "minecraft:chests/trial_chambers/reward_rare",
    ] {
        assert!(loot_table(id).is_some(), "{id}");
    }
    assert!(loot_table("minecraft:chests/trial_chambers/not_a_table").is_none());
}

#[test]
fn unlocked_vault_ejects_its_reward() {
    let mut world = MemoryWorld::new();
    let pos = BlockPos::new(8, 64, 8);
    world.set_block_default(pos, vault_state("active"), UpdateFlags::ALL);
    let key = ItemStack::of(
        plank_items::ItemId::from_name("minecraft:trial_key").unwrap(),
        1,
    );
    let kind = plank_data::registry::static_registry("minecraft:block_entity_type")
        .unwrap()
        .id_of("minecraft:vault")
        .unwrap();
    let mut nbt = Compound::new()
        .with("id", "minecraft:vault")
        .with("x", pos.x)
        .with("y", pos.y)
        .with("z", pos.z);
    VaultConfig::default().encode(&mut nbt);
    world.put_block_entity(pos, plank_world::BlockEntity { kind, nbt });
    let mut stack = key;
    assert_eq!(
        try_insert_key(&mut world, pos, 1, 7, 0.0, false, &mut stack),
        Insert::Accepted
    );
    // Unlocking waits 14 ticks, ejecting 20 between items.
    for tick in 0..120 {
        world.set_game_time(tick);
        ticker(&mut world, pos);
    }
    let spawned = world
        .context_ref()
        .events
        .events()
        .iter()
        .filter(|event| matches!(event, crate::world::events::WorldEvent::SpawnItem { .. }))
        .count();
    assert!(spawned > 0, "no item ejected");
    // No player is connected: once the ejection ends the vault is inactive again.
    assert_eq!(VaultState::of(world.state(pos)), VaultState::Inactive);
}

#[test]
fn state_machine_activates_with_a_nearby_player() {
    use plank_types::Vec3;
    let mut world = MemoryWorld::new();
    let pos = BlockPos::new(8, 64, 8);
    world.set_block_default(pos, vault_state("inactive"), UpdateFlags::ALL);
    world.put_block_entity(
        pos,
        plank_world::BlockEntity {
            kind: plank_data::registry::static_registry("minecraft:block_entity_type")
                .unwrap()
                .id_of("minecraft:vault")
                .unwrap(),
            nbt: Compound::new()
                .with("id", "minecraft:vault")
                .with("x", pos.x)
                .with("y", pos.y)
                .with("z", pos.z),
        },
    );
    world.add_player(crate::world::PlayerFacts::standing(
        1,
        Vec3::new(8.5, 64.0, 8.5),
    ));
    // First tick: the state machine sees the player and switches to active.
    ticker(&mut world, pos);
    assert_eq!(VaultState::of(world.state(pos)), VaultState::Active);
    // The shared data is saved with the connected player.
    let shared =
        VaultSharedData::decode(world.block_entity(pos).map(|entity| &entity.nbt).unwrap());
    assert_eq!(shared.connected_players.len(), 1);
    // The player leaves: after the pause, the vault goes back to inactive.
    let facts = world.players().to_vec();
    let mut far = facts[0];
    far.feet = Vec3::new(100.0, 64.0, 8.5);
    far.bounding_box = [99.7, 64.0, 8.2, 100.3, 65.8, 8.8];
    world.set_players(vec![far]);
    for tick in 0..25 {
        world.set_game_time(21 + tick);
        ticker(&mut world, pos);
    }
    assert_eq!(VaultState::of(world.state(pos)), VaultState::Inactive);
}

#[test]
fn key_unlocks_and_rewards_once() {
    let mut world = MemoryWorld::new();
    let pos = BlockPos::new(8, 64, 8);
    world.set_block_default(pos, vault_state("active"), UpdateFlags::ALL);
    let key = ItemStack::of(
        plank_items::ItemId::from_name("minecraft:trial_key").unwrap(),
        1,
    );
    let kind = plank_data::registry::static_registry("minecraft:block_entity_type")
        .unwrap()
        .id_of("minecraft:vault")
        .unwrap();
    let mut nbt = Compound::new()
        .with("id", "minecraft:vault")
        .with("x", pos.x)
        .with("y", pos.y)
        .with("z", pos.z);
    VaultConfig::default().encode(&mut nbt);
    world.put_block_entity(pos, plank_world::BlockEntity { kind, nbt });
    let mut stack = key.clone();
    let decoded = VaultConfig::decode(&world.block_entity(pos).unwrap().nbt);
    assert!(!decoded.key_item.is_empty());
    assert!(can_eject_reward(&decoded, VaultState::Active));
    let items = resolve_items_to_eject(&mut world, &decoded, pos, &key, 0.0);
    assert!(!items.is_empty(), "{items:?}");
    assert_eq!(
        try_insert_key(&mut world, pos, 1, 7, 0.0, false, &mut stack),
        Insert::Accepted
    );
    assert!(stack.is_empty());
    assert_eq!(VaultState::of(world.state(pos)), VaultState::Unlocking);
    // The same player again is rejected.
    let mut stack = key;
    assert_eq!(
        try_insert_key(&mut world, pos, 1, 7, 0.0, false, &mut stack),
        Insert::Rewarded
    );
    assert_eq!(stack.count(), 1);
}
