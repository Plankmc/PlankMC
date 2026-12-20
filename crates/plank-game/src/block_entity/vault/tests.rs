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
    plank_mojang::testing::install_registries().expect("official server jar");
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
    plank_mojang::testing::install_registries().expect("official server jar");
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

/// The connected-player update: the within-range detection runs first (spectators,
/// rewarded players and far players are excluded, in player order), the pause is the
/// current game time plus twenty, and the resulting state follows the detection.
#[test]
fn connected_update_detects_pauses_and_picks_the_state() {
    use plank_types::Vec3;
    let mut world = MemoryWorld::new();
    let pos = BlockPos::new(8, 64, 8);
    world.set_game_time(100);
    let near = crate::world::PlayerFacts::standing(1, Vec3::new(8.5, 64.0, 8.5));
    let mut spectator = crate::world::PlayerFacts::standing(2, Vec3::new(8.5, 64.0, 8.5));
    spectator.spectator = true;
    let rewarded = crate::world::PlayerFacts::standing(3, Vec3::new(8.5, 64.0, 8.5));
    let far = crate::world::PlayerFacts::standing(4, Vec3::new(20.5, 64.0, 8.5));
    world.set_players(vec![near, spectator, rewarded, far]);
    let mut server = VaultServerData {
        rewarded_players: vec![3],
        ..VaultServerData::default()
    };
    let config = VaultConfig::default();
    let mut shared = VaultSharedData {
        connected_players: vec![1],
        ..VaultSharedData::default()
    };
    let next = VaultState::update_for_connected_players(
        &mut world,
        pos,
        &config,
        &mut server,
        &mut shared,
        4.0,
    );
    assert_eq!(next, VaultState::Active);
    assert_eq!(shared.connected_players, vec![1]);
    assert!(!shared.dirty, "the detected set is unchanged");
    assert_eq!(server.state_updating_resumes_at, 120);
    // With nobody left in range the same update picks inactive, still pausing first.
    world.set_players(vec![]);
    let next = VaultState::update_for_connected_players(
        &mut world,
        pos,
        &config,
        &mut server,
        &mut shared,
        4.0,
    );
    assert_eq!(next, VaultState::Inactive);
    assert!(shared.connected_players.is_empty());
    assert!(shared.dirty);
    assert_eq!(server.state_updating_resumes_at, 120);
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

// ---- The click (`VaultBlock.useItemOn` through `use_item_on`) ----

use plank_items::ItemId;
use plank_types::{GameMode, Vec3};

use crate::blocks::sign::SignEditors;
use crate::interaction::place_context::{Hand, Hit, Placer};
use crate::interaction::use_on::{
    InteractionResult, SwingSource, UseContext, UseOutcome, use_item_on,
};
use crate::loot::random::LegacyRandom;
use crate::world::Direction;
use crate::world::events::WorldEvent;

const VAULT_POS: BlockPos = BlockPos::new(8, 64, 8);
const CLICKER: u128 = 42;

/// A vault world: `state` at [`VAULT_POS`], optionally with its block entity carrying
/// `config` (and `rewarded` already rewarded).
fn click_world(
    state: &str,
    ominous: bool,
    config: &VaultConfig,
    with_be: bool,
    rewarded: &[u128],
) -> MemoryWorld {
    let mut world = MemoryWorld::new();
    let block = state::with_bool(vault_state(state), "ominous", ominous);
    // A raw put: `set_block_default` would create the block entity the no-entity case
    // needs missing.
    world.put(VAULT_POS, block);
    if with_be {
        let kind = plank_data::registry::static_registry("minecraft:block_entity_type")
            .unwrap()
            .id_of("minecraft:vault")
            .unwrap();
        let mut nbt = Compound::new()
            .with("id", "minecraft:vault")
            .with("x", VAULT_POS.x)
            .with("y", VAULT_POS.y)
            .with("z", VAULT_POS.z);
        config.encode(&mut nbt);
        if !rewarded.is_empty() {
            let server = VaultServerData {
                rewarded_players: rewarded.to_vec(),
                ..VaultServerData::default()
            };
            server.encode(&mut nbt);
        }
        world.put_block_entity(VAULT_POS, plank_world::BlockEntity { kind, nbt });
    }
    world.set_game_time(100);
    world
}

fn key(name: &str) -> ItemStack {
    ItemStack::of(ItemId::from_name(name).unwrap(), 1)
}

/// One main-hand click on the vault with `held` (luck 0).
fn click(world: &mut MemoryWorld, held: &mut ItemStack, mode: GameMode) -> UseOutcome {
    click_with(world, held, mode, 0.0)
}

/// One main-hand click on the vault with `held` and the player's `luck`.
fn click_with(
    world: &mut MemoryWorld,
    held: &mut ItemStack,
    mode: GameMode,
    luck: f32,
) -> UseOutcome {
    let who = Placer {
        entity_id: 7,
        uuid: CLICKER,
        mode,
        yaw: 0.0,
        pitch: 30.0,
        eyes: Vec3::new(8.5, 65.62, 10.5),
        feet: Vec3::new(8.5, 64.0, 10.5),
        secondary_use: false,
        op_level: 0,
    };
    let mut signs = SignEditors::new();
    let mut random = LegacyRandom::new(1);
    let mut hook = |_: &mut dyn BlockWorld, _: &Placer, _: BlockPos, _: u16| None;
    let mut context = UseContext {
        luck,
        fall_flying: false,
        placer: &who,
        signs: &mut signs,
        random: &mut random,
        containers: &mut hook,
        sequences: None,
        hotbar: None,
    };
    use_item_on(
        world,
        &mut context,
        Hand::Main,
        held,
        &ItemStack::EMPTY,
        Hit {
            pos: VAULT_POS,
            face: Direction::South,
            location: Vec3::new(8.5, 64.5, 9.0),
            inside: false,
        },
    )
}

fn sound_names(world: &mut MemoryWorld) -> Vec<String> {
    let registry = plank_data::registry::static_registry("minecraft:sound_event").unwrap();
    world
        .context()
        .events
        .drain()
        .filter_map(|event| match event {
            WorldEvent::Sound { sound, .. } => registry.entry(sound).map(ToOwned::to_owned),
            _ => None,
        })
        .collect()
}

/// The click: an active vault without its block entity asks for the empty hand (the
/// click passes); with the entity, a wrong key and an already-rewarded player fail
/// with their sounds but still consume the click as a server swing, an inactive
/// vault passes, and the right key unlocks.
#[test]
fn vault_click_outcomes() {
    plank_mojang::testing::install_registries().expect("official server jar");
    // No block entity: passes, the key stays.
    let mut world = click_world("active", false, &VaultConfig::default(), false, &[]);
    let mut held = key("minecraft:trial_key");
    let outcome = click(&mut world, &mut held, GameMode::Survival);
    assert_eq!(outcome.result, InteractionResult::Pass, "{outcome:?}");
    assert_eq!(held.count(), 1);
    assert_eq!(VaultState::of(world.state(VAULT_POS)), VaultState::Active);

    // Wrong key: server swing, key kept, the fail sound.
    let mut world = click_world("active", false, &VaultConfig::default(), true, &[]);
    let mut held = key("minecraft:stick");
    let outcome = click(&mut world, &mut held, GameMode::Survival);
    assert_eq!(
        outcome.result,
        InteractionResult::Success(SwingSource::Server)
    );
    assert_eq!(held.count(), 1);
    assert_eq!(
        sound_names(&mut world),
        ["minecraft:block.vault.insert_item_fail"]
    );
    assert_eq!(VaultState::of(world.state(VAULT_POS)), VaultState::Active);

    // Already rewarded: server swing, key kept, the reject sound.
    let mut world = click_world("active", false, &VaultConfig::default(), true, &[CLICKER]);
    let mut held = key("minecraft:trial_key");
    let outcome = click(&mut world, &mut held, GameMode::Survival);
    assert_eq!(
        outcome.result,
        InteractionResult::Success(SwingSource::Server)
    );
    assert_eq!(held.count(), 1);
    assert_eq!(
        sound_names(&mut world),
        ["minecraft:block.vault.reject_rewarded_player"]
    );

    // Inactive: passes.
    let mut world = click_world("inactive", false, &VaultConfig::default(), true, &[]);
    let mut held = key("minecraft:trial_key");
    let outcome = click(&mut world, &mut held, GameMode::Survival);
    assert_eq!(outcome.result, InteractionResult::Pass, "{outcome:?}");
    assert_eq!(held.count(), 1);

    // The right key: consumed, the vault starts unlocking with the insert sound.
    let mut world = click_world("active", false, &VaultConfig::default(), true, &[]);
    let mut held = key("minecraft:trial_key");
    let outcome = click(&mut world, &mut held, GameMode::Survival);
    assert_eq!(
        outcome.result,
        InteractionResult::Success(SwingSource::Server)
    );
    assert!(held.is_empty());
    assert_eq!(
        VaultState::of(world.state(VAULT_POS)),
        VaultState::Unlocking
    );
    assert_eq!(
        sound_names(&mut world),
        ["minecraft:block.vault.insert_item"]
    );
}

/// The ominous variant: an ominous trial key unlocks an ominous vault, ejects its
/// reward, and the inactive level event carries the ominous data (1).
#[test]
fn ominous_vault_click_ejects_and_reports_ominous() {
    plank_mojang::testing::install_registries().expect("official server jar");
    let config = VaultConfig {
        loot_table: "minecraft:chests/trial_chambers/reward_ominous".to_owned(),
        key_item: key("minecraft:ominous_trial_key"),
        ..VaultConfig::default()
    };
    let mut world = click_world("active", true, &config, true, &[]);
    let mut held = key("minecraft:ominous_trial_key");
    let outcome = click(&mut world, &mut held, GameMode::Survival);
    assert_eq!(
        outcome.result,
        InteractionResult::Success(SwingSource::Server)
    );
    assert!(held.is_empty());
    assert_eq!(
        VaultState::of(world.state(VAULT_POS)),
        VaultState::Unlocking
    );
    for tick in 0..300 {
        world.set_game_time(100 + tick);
        ticker(&mut world, VAULT_POS);
    }
    assert_eq!(VaultState::of(world.state(VAULT_POS)), VaultState::Inactive);
    let level_events: Vec<(i32, i32)> = world
        .context()
        .events
        .drain()
        .filter_map(|event| match event {
            WorldEvent::LevelEvent { event, data, .. } => Some((event, data)),
            _ => None,
        })
        .collect();
    assert!(
        level_events.contains(&(EVENT_INACTIVE, 1)),
        "the ominous inactive event: {level_events:?}"
    );
    assert!(
        !level_events.contains(&(EVENT_INACTIVE, 0)),
        "no plain inactive event: {level_events:?}"
    );
    assert!(level_events.contains(&(EVENT_EJECTED, 0)));
}

/// The click rolls the reward with the player's luck (`Player.getLuck`), like a direct
/// `tryInsertKey` with the same luck.
#[test]
fn vault_click_rolls_with_the_players_luck() {
    plank_mojang::testing::install_registries().expect("official server jar");
    let items_of = |world: &MemoryWorld| {
        VaultServerData::decode(&world.block_entity(VAULT_POS).unwrap().nbt).items_to_eject
    };
    let mut direct = click_world("active", false, &VaultConfig::default(), true, &[]);
    let mut held = key("minecraft:trial_key");
    assert_eq!(
        try_insert_key(&mut direct, VAULT_POS, 7, CLICKER, 5.0, false, &mut held),
        Insert::Accepted
    );
    let direct_items = items_of(&direct);
    assert!(!direct_items.is_empty());

    let mut clicked = click_world("active", false, &VaultConfig::default(), true, &[]);
    let mut held = key("minecraft:trial_key");
    let outcome = click_with(&mut clicked, &mut held, GameMode::Survival, 5.0);
    assert_eq!(
        outcome.result,
        InteractionResult::Success(SwingSource::Server)
    );
    assert_eq!(items_of(&clicked), direct_items);
}
