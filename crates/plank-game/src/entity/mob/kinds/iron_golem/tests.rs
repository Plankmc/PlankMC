//! IG's focused tests (`m11d_ig`): the iron golem's and snow golem's codec, synched values,
//! attack, anger, repair, crackiness, poppy offer, snowballs, snow trail, melting, shearing,
//! building patterns and `mobdata_d` / `spawn_d` lines.

use plank_items::ItemId;
use plank_nbt::{Compound, Tag};
use plank_types::{BlockPos, Vec3};

use super::*;
use crate::entity::EntityKind;
use crate::entity::data::{DataValue, index};
use crate::entity::mob::kinds::{self, snow_golem};
use crate::entity::players::NoPlayers;
use crate::hooks::SpawnReason;
use crate::interaction::place_context::Hand;
use crate::interaction::use_on::{InteractionResult, SwingSource};
use crate::loot::random::{LegacyRandom, RandomSource};
use crate::util::java_random::JavaRandom;
use crate::world::memory::MemoryWorld;
use crate::world::{BlockWorld, PlayerFacts};

const AT: Vec3 = Vec3::new(8.5, 64.0, 8.5);
const PLAYER: i32 = 5;

fn iron_type() -> i32 {
    crate::entity::types::type_id("minecraft:iron_golem").unwrap()
}

fn snow_type() -> i32 {
    crate::entity::types::type_id("minecraft:snow_golem").unwrap()
}

fn item(name: &str) -> ItemId {
    ItemId::from_name(name).unwrap()
}

fn block(name: &str) -> u16 {
    plank_data::blocks::default_state(name).unwrap()
}

fn mob_of(world: &dyn BlockWorld, id: i32) -> &crate::entity::mob::Mob {
    match &world.context_ref().entities.get(id).unwrap().kind {
        EntityKind::Mob(mob) => mob,
        _ => panic!("not a mob"),
    }
}

fn iron_of(world: &dyn BlockWorld, id: i32) -> IronGolemData {
    match &mob_of(world, id).species {
        Species::IronGolem(data) => data.clone(),
        _ => panic!("not an iron golem"),
    }
}

fn snow_of(world: &MemoryWorld, id: i32) -> snow_golem::SnowGolemData {
    match &mob_of(world, id).species {
        Species::SnowGolem(data) => data.clone(),
        _ => panic!("not a snow golem"),
    }
}

fn edit_iron(world: &mut MemoryWorld, id: i32, f: impl FnOnce(&mut IronGolemData)) {
    let entity = world.context().entities.get_mut(id).unwrap();
    let EntityKind::Mob(mob) = &mut entity.kind else {
        panic!("not a mob")
    };
    let Species::IronGolem(data) = &mut mob.species else {
        panic!("not an iron golem")
    };
    f(data);
}

fn entity_events(world: &dyn BlockWorld) -> Vec<i8> {
    world
        .context_ref()
        .events
        .entities
        .events()
        .iter()
        .filter_map(|event| match event {
            crate::entity::events::EntityEvent::EntityEvent { event, .. } => Some(*event),
            _ => None,
        })
        .collect()
}

fn sound_pitches(world: &dyn BlockWorld) -> Vec<f32> {
    world
        .context_ref()
        .events
        .entities
        .events()
        .iter()
        .filter_map(|event| match event {
            crate::entity::events::EntityEvent::Sound { pitch, .. } => Some(*pitch),
            _ => None,
        })
        .collect()
}

fn facts(hand: ItemId) -> PlayerFacts {
    let mut facts = PlayerFacts::standing(PLAYER, AT);
    facts.hands[0] = hand;
    facts
}

fn world_with(name: &str, hand: ItemId) -> (MemoryWorld, i32) {
    let mut world = MemoryWorld::new();
    world.add_player(facts(hand));
    let id = world.add_mob(name, AT);
    (world, id)
}

fn interact(world: &mut MemoryWorld, id: i32, hand: Hand) -> InteractionResult {
    let mut players = NoPlayers;
    let mut cx = MobCtx {
        world,
        players: &mut players,
        id,
    };
    kinds::interact(&mut cx, PLAYER, hand)
}

// =============================================================================================
// Codec and synched values
// =============================================================================================

#[test]
fn m11d_ig_iron_codec_round_trips_the_defaults() {
    let data = IronGolemData::default();
    let mut out = Compound::new();
    data.save(&mut out);
    assert_eq!(out.get("PlayerCreated"), Some(&Tag::Byte(0)));
    assert_eq!(out.get("anger_end_time"), Some(&Tag::Long(0)));
    assert_eq!(out.get("angry_at"), None);
    let mut back = IronGolemData::default();
    back.load(&out);
    assert_eq!(back, data);
}

#[test]
fn m11d_ig_iron_codec_reads_the_keys() {
    let nbt = Compound::new()
        .with("PlayerCreated", true)
        .with("anger_end_time", 1234_i64)
        .with("angry_at", Tag::IntArray(vec![1, 2, 3, 4]));
    let mut data = IronGolemData::default();
    data.load(&nbt);
    assert!(data.player_created);
    assert_eq!(data.anger.end_time, 1234);
    assert_eq!(
        data.anger.angry_at,
        Some((1_u128 << 96) | (2 << 64) | (3 << 32) | 4)
    );
    let mut out = Compound::new();
    data.save(&mut out);
    assert_eq!(out.get("PlayerCreated"), Some(&Tag::Byte(1)));
    assert_eq!(out.get("anger_end_time"), Some(&Tag::Long(1234)));
}

#[test]
fn m11d_ig_legacy_anger_time_is_relative_to_the_first_tick() {
    let mut world = MemoryWorld::new();
    let id = world.add_mob("minecraft:iron_golem", AT);
    edit_iron(&mut world, id, |data| {
        let mut nbt = Compound::new();
        nbt.insert("AngerTime", 300);
        data.load(&nbt);
    });
    assert_eq!(iron_of(&world, id).anger.end_time, -1);
    world.set_game_time(50);
    let mut players = NoPlayers;
    let mut cx = MobCtx {
        world: &mut world,
        players: &mut players,
        id,
    };
    anger::tick_initial(&mut cx);
    assert_eq!(anger::anger(cx.mob()).unwrap().end_time, 350);
}

#[test]
fn m11d_ig_snow_codec_defaults_to_a_pumpkin() {
    let data = snow_golem::SnowGolemData::default();
    assert!(data.pumpkin);
    let mut out = Compound::new();
    data.save(&mut out);
    assert_eq!(out.get("Pumpkin"), Some(&Tag::Byte(1)));
    let mut back = snow_golem::SnowGolemData::default();
    back.load(&out);
    assert_eq!(back, data);
    back.load(&Compound::new().with("Pumpkin", false));
    assert!(!back.pumpkin);
    // An absent key reads as true.
    let mut fresh = snow_golem::SnowGolemData { pumpkin: false };
    fresh.load(&Compound::new());
    assert!(fresh.pumpkin);
}

#[test]
fn m11d_ig_keys_are_the_species_ones() {
    assert_eq!(
        KEYS,
        ["PlayerCreated", "anger_end_time", "angry_at", "AngerTime"]
    );
    assert_eq!(snow_golem::KEYS, ["Pumpkin"]);
}

#[test]
fn m11d_ig_iron_syncs_the_player_created_flag() {
    let mut world = MemoryWorld::new();
    let id = world.add_mob("minecraft:iron_golem", AT);
    let slot = index(iron_type(), "DATA_FLAGS_ID").unwrap();
    assert_eq!(
        world
            .context_ref()
            .entities
            .get(id)
            .unwrap()
            .base
            .data
            .get(slot),
        None
    );
    let mut players = NoPlayers;
    let mut cx = MobCtx {
        world: &mut world,
        players: &mut players,
        id,
    };
    set_player_created(&mut cx, true);
    assert!(is_player_created(cx.mob()));
    assert_eq!(cx.base().data.get(slot), Some(&DataValue::Byte(1)));
    set_player_created(&mut cx, false);
    assert_eq!(cx.base().data.get(slot), None, "the default is unset");
}

#[test]
fn m11d_ig_snow_syncs_the_pumpkin_flag() {
    let mut world = MemoryWorld::new();
    let id = world.add_mob("minecraft:snow_golem", AT);
    let slot = index(snow_type(), "DATA_PUMPKIN_ID").unwrap();
    assert_eq!(
        world
            .context_ref()
            .entities
            .get(id)
            .unwrap()
            .base
            .data
            .get(slot),
        None,
        "the class default 16 is unset"
    );
    let mut players = NoPlayers;
    let mut cx = MobCtx {
        world: &mut world,
        players: &mut players,
        id,
    };
    snow_golem::set_pumpkin(&mut cx, false);
    assert!(!snow_golem::has_pumpkin(cx.mob()));
    assert_eq!(cx.base().data.get(slot), Some(&DataValue::Byte(0)));
    snow_golem::set_pumpkin(&mut cx, true);
    assert_eq!(cx.base().data.get(slot), None);
}

// =============================================================================================
// Iron golem behaviour
// =============================================================================================

#[test]
fn m11d_ig_attack_rolls_half_plus_the_attribute_draw() {
    let mut world = MemoryWorld::new();
    world.context().environment.difficulty = 3;
    let attacker = world.add_mob("minecraft:iron_golem", AT);
    let victim = world.add_mob("minecraft:iron_golem", Vec3::new(9.5, 64.0, 8.5));
    let seed = 77;
    world.seed_randoms(seed, 0, 0);
    #[allow(clippy::cast_precision_loss, reason = "a small attack roll")]
    let expected = 7.5 + JavaRandom::new(seed).next_int(15) as f32;
    let before = mob_of(&world, victim).living.health;
    let mut players = NoPlayers;
    let mut cx = MobCtx {
        world: &mut world,
        players: &mut players,
        id: attacker,
    };
    assert_eq!(
        do_hurt_target(&mut cx, EntityRef::Stored(victim)),
        Some(true)
    );
    let after = mob_of(cx.world, victim).living.health;
    assert!(
        (before - after - expected).abs() < 1e-4,
        "{} vs {expected}",
        before - after
    );
    assert_eq!(attack_animation_tick(cx.mob()), 10);
    assert!(entity_events(cx.world).contains(&4));
}

#[test]
fn m11d_ig_attack_pushes_up_by_knockback_resistance() {
    let mut world = MemoryWorld::new();
    let attacker = world.add_mob("minecraft:iron_golem", AT);
    let cow = world.add_mob("minecraft:cow", Vec3::new(9.5, 64.0, 8.5));
    let tough = world.add_mob("minecraft:iron_golem", Vec3::new(11.5, 64.0, 8.5));
    let mut players = NoPlayers;
    let mut cx = MobCtx {
        world: &mut world,
        players: &mut players,
        id: attacker,
    };
    push_up(&mut cx, EntityRef::Stored(cow));
    let motion = cx
        .world
        .context_ref()
        .entities
        .get(cow)
        .unwrap()
        .base
        .motion;
    assert_eq!(motion.y, f64::from(0.4_f32));
    // An iron golem resists all knockback.
    push_up(&mut cx, EntityRef::Stored(tough));
    assert_eq!(
        cx.world
            .context_ref()
            .entities
            .get(tough)
            .unwrap()
            .base
            .motion
            .y,
        0.0
    );
}

#[test]
fn m11d_ig_can_attack_excludes_players_when_created_and_creepers() {
    let mut world = MemoryWorld::new();
    world.add_player(facts(ItemId::AIR));
    let golem = world.add_mob("minecraft:iron_golem", AT);
    let zombie = world.add_mob("minecraft:zombie", Vec3::new(2.5, 64.0, 8.5));
    let creeper = world.add_mob("minecraft:creeper", Vec3::new(4.5, 64.0, 8.5));
    let mut players = NoPlayers;
    let mut cx = MobCtx {
        world: &mut world,
        players: &mut players,
        id: golem,
    };
    let zombie_facts = cx.living(EntityRef::Stored(zombie)).unwrap();
    let creeper_facts = cx.living(EntityRef::Stored(creeper)).unwrap();
    let player_facts = cx.living(EntityRef::Player(PLAYER)).unwrap();
    assert!(can_attack(&cx, &zombie_facts));
    assert!(!can_attack(&cx, &creeper_facts));
    assert!(!is_player_created(cx.mob()));
    assert!(can_attack(&cx, &player_facts));
    set_player_created(&mut cx, true);
    assert!(
        !can_attack(&cx, &player_facts),
        "a created golem spares players"
    );
    assert!(can_attack(&cx, &zombie_facts));
}

#[test]
fn m11d_ig_repair_heals_25_with_two_pitch_draws() {
    let (mut world, id) = world_with("minecraft:iron_golem", item("minecraft:iron_ingot"));
    if let EntityKind::Mob(mob) = &mut world.context().entities.get_mut(id).unwrap().kind {
        mob.living.health = 40.0;
    }
    let seed = 11;
    world.seed_randoms(seed, 0, 0);
    let mut mirror = JavaRandom::new(seed);
    let pitch = 1.0 + (mirror.next_float() - mirror.next_float()) * 0.2;
    assert_eq!(
        interact(&mut world, id, Hand::Main),
        InteractionResult::Success(SwingSource::Server)
    );
    assert_eq!(mob_of(&world, id).living.health, 65.0);
    assert_eq!(sound_pitches(&world), vec![pitch]);
}

#[test]
fn m11d_ig_repair_at_full_health_passes_without_a_draw() {
    let (mut world, id) = world_with("minecraft:iron_golem", item("minecraft:iron_ingot"));
    world.seed_randoms(5, 0, 0);
    assert_eq!(
        interact(&mut world, id, Hand::Main),
        InteractionResult::Pass
    );
    assert_eq!(
        world.context().entity_random.next_int(1000),
        JavaRandom::new(5).next_int(1000),
        "no draw"
    );
}

#[test]
fn m11d_ig_crackiness_follows_the_health_fraction() {
    for (health, expected) in [
        (100.0, Crackiness::None),
        (75.0, Crackiness::None),
        (74.9, Crackiness::Low),
        (50.0, Crackiness::Low),
        (49.9, Crackiness::Medium),
        (25.0, Crackiness::Medium),
        (24.9, Crackiness::High),
        (1.0, Crackiness::High),
    ] {
        let mut world = MemoryWorld::new();
        let id = world.add_mob("minecraft:iron_golem", AT);
        if let EntityKind::Mob(mob) = &mut world.context().entities.get_mut(id).unwrap().kind {
            mob.living.health = health;
        }
        assert_eq!(Crackiness::of(mob_of(&world, id)), expected, "{health}");
    }
}

#[test]
fn m11d_ig_offer_flower_sets_the_tick_and_events() {
    let mut world = MemoryWorld::new();
    let id = world.add_mob("minecraft:iron_golem", AT);
    let mut players = NoPlayers;
    let mut cx = MobCtx {
        world: &mut world,
        players: &mut players,
        id,
    };
    offer_flower(&mut cx, true);
    assert_eq!(offer_flower_tick(cx.mob()), 400);
    assert!(entity_events(cx.world).contains(&11));
    ai_step(&mut cx);
    assert_eq!(offer_flower_tick(cx.mob()), 399);
    offer_flower(&mut cx, false);
    assert_eq!(offer_flower_tick(cx.mob()), 0);
    assert!(entity_events(cx.world).contains(&34));
}

#[test]
fn m11d_ig_anger_starts_on_a_player_target_with_its_draw() {
    let (mut world, id) = world_with("minecraft:iron_golem", ItemId::AIR);
    world.seed_randoms(123, 7, 9);
    let mut expected = JavaRandom::new(123);
    let ticks = expected.next_int(381) + 400;
    let mut players = NoPlayers;
    let mut cx = MobCtx {
        world: &mut world,
        players: &mut players,
        id,
    };
    cx.set_target(
        Some(EntityRef::Player(PLAYER)),
        crate::hooks::TargetReason::TargetAttackedEntity,
    );
    anger::update_persistent_anger(&mut cx, true);
    assert!(anger::is_angry(&cx));
    let anger = anger::anger(cx.mob()).unwrap();
    assert_eq!(anger.end_time, cx.game_time() + i64::from(ticks));
    assert_eq!(anger.angry_at, Some(u128::from(PLAYER.cast_unsigned())));
}

#[test]
fn m11d_ig_iron_golem_drops_poppies_and_ingots() {
    use crate::entity::mob::drops;
    let mut world = MemoryWorld::new();
    world.context().loot_sequences = crate::loot::random::RandomSequences::new(4);
    let id = world.add_mob("minecraft:iron_golem", AT);
    if let EntityKind::Mob(mob) = &mut world.context().entities.get_mut(id).unwrap().kind {
        mob.mob.last_hurt_by_player = Some((0, PLAYER, 100));
    }
    let mut source = DamageSource::of("minecraft:player_attack");
    source.causing = Some(EntityRef::Player(PLAYER));
    source.direct = Some(EntityRef::Player(PLAYER));
    let items = drops::capture(&mut world, id, &source, None).items;
    let count = |name: &str| {
        items
            .iter()
            .filter(|stack| stack.item().name() == name)
            .map(plank_items::ItemStack::count)
            .sum::<i32>()
    };
    let poppies = count("minecraft:poppy");
    let ingots = count("minecraft:iron_ingot");
    assert!((0..=2).contains(&poppies), "{poppies}");
    assert!((3..=5).contains(&ingots), "{ingots}");
}

// =============================================================================================
// Snow golem behaviour
// =============================================================================================

/// A flat stone floor at y 63 around the origin.
fn floored_world(name: &str, at: Vec3) -> (MemoryWorld, i32) {
    let mut world = MemoryWorld::new();
    let stone = block("minecraft:stone");
    for x in 0..=20 {
        for z in 0..=20 {
            world.put(BlockPos::new(x, 63, z), stone);
        }
    }
    let id = world.add_mob(name, at);
    (world, id)
}

fn at_block(world: &dyn BlockWorld, x: i32, y: i32, z: i32) -> &'static str {
    let state = world.state(BlockPos::new(x, y, z));
    if crate::blocks::families::state::is_air(state) {
        return "";
    }
    plank_data::blocks::block_of_state(state).map_or("", |block| block.name)
}

#[test]
fn m11d_ig_snow_trail_places_four_layers() {
    let (mut world, id) = floored_world("minecraft:snow_golem", Vec3::new(8.0, 64.0, 8.0));
    // Plains does not melt the golem.
    world.fill_biome(crate::environment::climate::biome_id("minecraft:plains").unwrap());
    let mut players = NoPlayers;
    let mut cx = MobCtx {
        world: &mut world,
        players: &mut players,
        id,
    };
    snow_golem::ai_step(&mut cx);
    for (x, z) in [(7, 7), (7, 8), (8, 7), (8, 8)] {
        assert_eq!(at_block(cx.world, x, 64, z), "minecraft:snow", "{x},{z}");
    }
}

#[test]
fn m11d_ig_snow_trail_needs_mob_griefing() {
    let (mut world, id) = floored_world("minecraft:snow_golem", Vec3::new(8.0, 64.0, 8.0));
    world.fill_biome(crate::environment::climate::biome_id("minecraft:plains").unwrap());
    world.context().rules.mob_griefing = false;
    let mut players = NoPlayers;
    let mut cx = MobCtx {
        world: &mut world,
        players: &mut players,
        id,
    };
    snow_golem::ai_step(&mut cx);
    assert_eq!(at_block(cx.world, 7, 64, 7), "");
    assert_eq!(at_block(cx.world, 8, 64, 8), "");
}

#[test]
fn m11d_ig_snow_golem_melts_in_a_hot_biome_only() {
    for (biome, melts) in [("minecraft:desert", true), ("minecraft:plains", false)] {
        let (mut world, id) = floored_world("minecraft:snow_golem", Vec3::new(8.5, 64.0, 8.5));
        world.fill_biome(crate::environment::climate::biome_id(biome).unwrap());
        world.context().rules.mob_griefing = false;
        let before = mob_of(&world, id).living.health;
        let mut players = NoPlayers;
        let mut cx = MobCtx {
            world: &mut world,
            players: &mut players,
            id,
        };
        snow_golem::ai_step(&mut cx);
        let after = mob_of(cx.world, id).living.health;
        assert_eq!(after, before - if melts { 1.0 } else { 0.0 }, "{biome}");
    }
}

#[test]
fn m11d_ig_shearing_takes_the_pumpkin_and_drops_it() {
    let (mut world, id) = world_with("minecraft:snow_golem", item("minecraft:shears"));
    assert_eq!(
        interact(&mut world, id, Hand::Main),
        InteractionResult::Success(SwingSource::Server)
    );
    assert!(!snow_of(&world, id).pumpkin);
    let slot = index(snow_type(), "DATA_PUMPKIN_ID").unwrap();
    assert_eq!(
        world
            .context_ref()
            .entities
            .get(id)
            .unwrap()
            .base
            .data
            .get(slot),
        Some(&DataValue::Byte(0))
    );
    // A carved pumpkin item was dropped.
    let has_pumpkin = world.context_ref().entities.iter().any(|entity| {
        matches!(&entity.kind, EntityKind::Item(item) if item.stack().item().name() == "minecraft:carved_pumpkin")
    });
    assert!(has_pumpkin);
    // Without a pumpkin the shears do nothing.
    assert_eq!(
        interact(&mut world, id, Hand::Main),
        InteractionResult::Pass
    );
}

#[test]
fn m11d_ig_sounds_and_ambient_interval() {
    use crate::entity::mob::sounds::{ambient_interval, sound_id};
    let hurt = sound_id("minecraft:entity.iron_golem.hurt");
    assert_eq!(sounds().hurt, hurt);
    assert_eq!(sounds().ambient, None, "AbstractGolem has no ambient sound");
    assert_eq!(sounds().step, sound_id("minecraft:entity.iron_golem.step"));
    assert_eq!(
        snow_golem::sounds().ambient,
        sound_id("minecraft:entity.snow_golem.ambient")
    );
    for name in ["minecraft:iron_golem", "minecraft:snow_golem"] {
        let mut world = MemoryWorld::new();
        let id = world.add_mob(name, AT);
        assert_eq!(ambient_interval(mob_of(&world, id)), 120, "{name}");
    }
}

#[test]
fn m11d_ig_snowball_shot_aims_and_draws_its_pitch() {
    let mut world = MemoryWorld::new();
    let id = world.add_mob("minecraft:snow_golem", AT);
    let zombie = world.add_mob("minecraft:zombie", Vec3::new(20.5, 64.0, 8.5));
    let seed = 21;
    world.seed_randoms(seed, 0, 0);
    let mut mirror = JavaRandom::new(seed);
    // The projectile's UUID first, then the three shot triangles and the pitch float.
    let _ = crate::util::uuid::insecure_uuid(&mut mirror);
    let mut players = NoPlayers;
    let mut cx = MobCtx {
        world: &mut world,
        players: &mut players,
        id,
    };
    snow_golem::shoot_snowball(&mut cx, EntityRef::Stored(zombie));
    for _ in 0..3 {
        mirror.triangle(0.0, 0.017_227_5 * 12.0);
    }
    let pitch = 0.4 / (mirror.next_float() * 0.4 + 0.8);
    assert_eq!(sound_pitches(cx.world).last().copied(), Some(pitch));
    let snowball = cx
        .world
        .context_ref()
        .entities
        .iter()
        .find(|entity| {
            matches!(
                &entity.kind,
                EntityKind::Projectile(p)
                    if matches!(
                        p.kind,
                        crate::entity::projectile::ProjectileKind::Snowball(_)
                    )
            )
        })
        .expect("a snowball was added");
    assert!(snowball.base.motion.x > 0.0, "towards the zombie on +x");
}

#[test]
fn m11d_ig_snow_golem_takes_water_damage() {
    let mut world = MemoryWorld::new();
    let id = world.add_mob("minecraft:snow_golem", AT);
    world
        .context()
        .entities
        .get_mut(id)
        .unwrap()
        .base
        .physics
        .in_water = true;
    let before = mob_of(&world, id).living.health;
    let mut players = NoPlayers;
    let mut cx = MobCtx {
        world: &mut world,
        players: &mut players,
        id,
    };
    snow_golem::hurt_by_water(&mut cx);
    assert_eq!(mob_of(cx.world, id).living.health, before - 1.0);
}

// =============================================================================================
// Building patterns
// =============================================================================================

fn golem_ids(world: &MemoryWorld, name: &str) -> Vec<i32> {
    world
        .context_ref()
        .entities
        .iter()
        .filter(|entity| {
            crate::entity::types::type_name(entity.base.type_id) == Some(name)
                && matches!(&entity.kind, EntityKind::Mob(_))
        })
        .map(|entity| entity.base.id)
        .collect()
}

fn level_events(world: &MemoryWorld) -> usize {
    world
        .context_ref()
        .events
        .events()
        .iter()
        .filter(|event| {
            matches!(
                event,
                crate::world::events::WorldEvent::LevelEvent { event: 2001, .. }
            )
        })
        .count()
}

#[test]
fn m11d_ig_snow_pattern_builds_a_golem() {
    let mut world = MemoryWorld::new();
    let head = BlockPos::new(8, 66, 8);
    let pumpkin = block("minecraft:carved_pumpkin");
    world.put(head, pumpkin);
    world.put(BlockPos::new(8, 65, 8), block("minecraft:snow_block"));
    world.put(BlockPos::new(8, 64, 8), block("minecraft:snow_block"));
    assert!(crate::blocks::golem_pattern::on_placed(
        &mut world,
        pumpkin,
        head,
        block("minecraft:air")
    ));
    let golems = golem_ids(&world, "minecraft:snow_golem");
    assert_eq!(golems.len(), 1);
    let pos = world
        .context_ref()
        .entities
        .get(golems[0])
        .unwrap()
        .base
        .pos;
    assert_eq!(pos, Vec3::new(8.5, 64.05, 8.5));
    for y in 64..=66 {
        assert_eq!(at_block(&world, 8, y, 8), "", "y {y}");
    }
    assert_eq!(level_events(&world), 3);
}

#[test]
fn m11d_ig_iron_pattern_builds_a_player_created_golem() {
    let mut world = MemoryWorld::new();
    let head = BlockPos::new(8, 66, 8);
    let pumpkin = block("minecraft:jack_o_lantern");
    world.put(head, pumpkin);
    for (x, y) in [(7, 65), (8, 65), (9, 65), (8, 64)] {
        world.put(BlockPos::new(x, y, 8), block("minecraft:iron_block"));
    }
    assert!(crate::blocks::golem_pattern::on_placed(
        &mut world,
        pumpkin,
        head,
        block("minecraft:air")
    ));
    let golems = golem_ids(&world, "minecraft:iron_golem");
    assert_eq!(golems.len(), 1);
    let golem = world.context_ref().entities.get(golems[0]).unwrap();
    assert_eq!(golem.base.pos, Vec3::new(8.5, 64.05, 8.5));
    assert!(is_player_created(mob_of(&world, golems[0])));
    assert_eq!(level_events(&world), 9);
}

/// `CarvedPumpkinBlock.spawnGolemInWorld`: building the iron golem fires the summoned
/// trigger (with the golem) for the player standing within the inflated box.
#[test]
fn building_an_iron_golem_awards_the_summoned_trigger() {
    let mut world = MemoryWorld::new();
    let awards = crate::award::RecordingAwards::default();
    world.context().award = Box::new(awards.clone());
    world.add_player(PlayerFacts::standing(PLAYER, Vec3::new(10.5, 64.0, 8.5)));
    let head = BlockPos::new(8, 66, 8);
    let pumpkin = block("minecraft:jack_o_lantern");
    world.put(head, pumpkin);
    for (x, y) in [(7, 65), (8, 65), (9, 65), (8, 64)] {
        world.put(BlockPos::new(x, y, 8), block("minecraft:iron_block"));
    }
    assert!(crate::blocks::golem_pattern::on_placed(
        &mut world,
        pumpkin,
        head,
        block("minecraft:air")
    ));
    let recorded = awards.facts.lock().unwrap().clone();
    assert!(
        recorded.iter().any(|(player, trigger, facts)| {
            *player == PLAYER
                && *trigger == crate::award::trigger::SUMMONED_ENTITY
                && facts
                    .entity
                    .as_ref()
                    .is_some_and(|entity| entity.entity_type == "minecraft:iron_golem")
        }),
        "the nearby player got the summoned trigger with the golem: {recorded:?}"
    );
}

#[test]
fn m11d_ig_no_pattern_builds_nothing() {
    let mut world = MemoryWorld::new();
    let head = BlockPos::new(8, 66, 8);
    let pumpkin = block("minecraft:carved_pumpkin");
    world.put(head, pumpkin);
    assert!(!crate::blocks::golem_pattern::on_placed(
        &mut world,
        pumpkin,
        head,
        block("minecraft:air")
    ));
    assert!(golem_ids(&world, "minecraft:iron_golem").is_empty());
    assert!(golem_ids(&world, "minecraft:snow_golem").is_empty());
    assert_eq!(level_events(&world), 0);
    // The same block replaced again (no new block) tries nothing.
    world.put(BlockPos::new(8, 65, 8), block("minecraft:snow_block"));
    world.put(BlockPos::new(8, 64, 8), block("minecraft:snow_block"));
    assert!(!crate::blocks::golem_pattern::on_placed(
        &mut world, pumpkin, head, pumpkin
    ));
    // A wrong body block is no pattern either.
    world.put(BlockPos::new(8, 65, 8), block("minecraft:stone"));
    assert!(!crate::blocks::golem_pattern::on_placed(
        &mut world,
        pumpkin,
        head,
        block("minecraft:air")
    ));
    assert!(golem_ids(&world, "minecraft:snow_golem").is_empty());
}

// =============================================================================================
// The oracle digests
// =============================================================================================

/// The `N` line of `path` (`MobDataGolden.nav`): the navigation class, the evaluator, doors,
/// float and the non-default path maluses.
fn n_line(path: &str) -> String {
    use std::fmt::Write;

    use crate::entity::ai::Navigator;
    use crate::entity::ai::path::types::PathType;
    let mut world = MemoryWorld::new();
    let id = world.add_mob(&format!("minecraft:{path}"), AT);
    let nav = &mob_of(&world, id).ai.as_ref().unwrap().navigation;
    let mut line = format!(
        "N {path} nav={} eval={} doors={}/{} float={} malus:",
        nav.kind.java_name(),
        nav.evaluator_name(),
        nav.can_open_doors(),
        nav.can_pass_doors(),
        nav.can_float(),
    );
    for path_type in PathType::ALL {
        let value = nav.maluses().get(path_type);
        if value.to_bits() != path_type.default_malus().to_bits() {
            let _ = write!(line, " {}={:x}", path_type.java_name(), value.to_bits());
        }
    }
    line
}

#[test]
fn m11d_ig_trace_ticks_match_the_oracle() {
    const DT_FLAT: &str = include_str!("../../../ai/testdata/dt_flat.fx");
    const DIGEST: &str = include_str!("../../../ai/testdata/trace_d.digest");
    let expected: std::collections::HashMap<&str, &str> = DIGEST
        .lines()
        .filter_map(|line| line.rsplit_once(' '))
        .collect();
    // The oracle gives each mob its own random; Plank shares one entity random (the ruling),
    // so a case with a dummy target matches only until one of the two mobs draws a value the
    // other does not: the iron golem at tick 9 (the first random position of its
    // MoveTowardsTargetGoal) and the snow golem at tick 1 (its look pitch differs by one ulp,
    // the known eye-height difference the skeleton trace documents too).
    let mut failures = Vec::new();
    for (case, mob, want) in [(10usize, "iron_golem", 9usize), (11, "snow_golem", 1)] {
        let actual = crate::entity::mob::trace::run_case_in(&[DT_FLAT], "dt_flat", case);
        assert_eq!(actual.len(), 101, "{mob}: one line per tick");
        let mut matched = 0;
        for (tick, line) in actual.iter().enumerate() {
            let key = format!("dt_flat:{mob}:{case}:{tick}");
            let Some(hash) = expected.get(key.as_str()) else {
                break;
            };
            if crate::entity::mob::tests::digest(line) == *hash {
                matched += 1;
            } else {
                break;
            }
        }
        if matched != want {
            failures.push(format!(
                "{mob}: {matched} ticks match, expected {want}; next plank line: {}",
                actual.get(matched).cloned().unwrap_or_default()
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// The golems' `A`, `N` and `S` lines hash to `mobdata_d.digest`.
#[test]
fn m11d_ig_mobdata_lines_match_the_oracle() {
    use crate::entity::mob::tests::{digest, spawn_line};
    const DIGEST: &str = include_str!("../../../ai/testdata/mobdata_d.digest");
    let mut failures = Vec::new();
    let mut checked = 0;
    for entry in DIGEST.lines() {
        let Some((key, expected)) = entry.rsplit_once(' ') else {
            continue;
        };
        let parts: Vec<&str> = key.split(' ').collect();
        if !matches!(parts.get(1).copied(), Some("iron_golem" | "snow_golem")) {
            continue;
        }
        let line = match parts.as_slice() {
            ["A", path] => crate::entity::mob::tests::a_line(path),
            [tag @ ("S" | "P"), path, difficulty, seed] => {
                let level = match *difficulty {
                    "easy" => 1,
                    "normal" => 2,
                    _ => 3,
                };
                spawn_line(
                    tag,
                    path,
                    (difficulty, level),
                    seed.parse().unwrap(),
                    SpawnReason::Natural,
                )
            }
            ["N", path] => n_line(path),
            _ => continue,
        };
        checked += 1;
        if digest(&sorted_lists(&line)) != expected {
            failures.push(format!("{key}\n  plank: {line}"));
        }
    }
    assert!(checked >= 40, "the A, N and S lines ({checked})");
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn m11d_ig_snowball_is_not_a_golem() {
    // The two species stay distinct and the golem kinds are not ageable animals.
    assert!(!Species::for_type(iron_type()).is_ageable());
    assert!(!Species::for_type(snow_type()).is_ageable());
    assert!(!Species::for_type(iron_type()).is_monster());
    assert!(!Species::for_type(snow_type()).is_monster());
}

#[test]
fn m11d_ig_remove_when_far_away_is_never() {
    for name in ["minecraft:iron_golem", "minecraft:snow_golem"] {
        let species = Species::for_type(crate::entity::types::type_id(name).unwrap());
        assert_eq!(
            kinds::remove_when_far_away(&species, false, 100_000),
            Some(false)
        );
    }
}

fn placement_name(placement: crate::entity::mob::placement::Placement) -> &'static str {
    use crate::entity::mob::placement::Placement;
    match placement {
        Placement::NoRestrictions => "no_restrictions",
        Placement::InWater => "in_water",
        Placement::InLava => "in_lava",
        Placement::OnGround => "on_ground",
    }
}

fn heightmap_name(kind: plank_world::HeightmapKind) -> &'static str {
    match kind {
        plank_world::HeightmapKind::OceanFloor => "OCEAN_FLOOR",
        _ => "MOTION_BLOCKING_NO_LEAVES",
    }
}

/// The oracle level of a `ds_` fixture: the fixture built, its biome everywhere, sea level
/// -63, normal difficulty at day time 18000, lit.
fn spawn_world(f: &crate::entity::ai::path::fixture::Fixture) -> MemoryWorld {
    let mut world = f.world();
    let biome = f.biome.as_deref().unwrap_or("plains");
    let id = crate::environment::climate::biome_id(&format!("minecraft:{biome}")).unwrap();
    for x in (0..=192).step_by(16) {
        for z in (0..=160).step_by(16) {
            let pos = BlockPos::new(x, 0, z);
            if world.state(pos) == 0 {
                world.put(pos, 0);
            }
        }
    }
    world.fill_biome(id);
    world.set_sea_level(-63);
    world.light_all();
    let context = world.context();
    context.environment.difficulty = 2;
    context.environment.day_time = 18_000;
    context.environment.sky_darken = 11;
    world
}

/// The golems' `R` lines in the `ds_` fixtures hash to `spawn_d.digest`.
#[test]
fn m11d_ig_spawn_lines_match_the_oracle() {
    use crate::entity::ai::path::fixture;
    use crate::entity::mob::placement::{
        check_mob_rule, check_obstruction, check_position, check_type_rule, heightmap_for,
        placement_for,
    };
    use crate::util::java_random::JavaRandom;

    const SCRIPT: &str = include_str!("../../../ai/testdata/d_spawn.fx");
    const DIGEST: &str = include_str!("../../../ai/testdata/spawn_d.digest");
    let expected: std::collections::HashMap<&str, &str> = DIGEST
        .lines()
        .filter_map(|line| line.rsplit_once(' '))
        .collect();
    let mut failures = Vec::new();
    let mut checked = 0;
    for f in fixture::parse(SCRIPT)
        .iter()
        .filter(|f| f.name.starts_with("ds_"))
    {
        let mut world = spawn_world(f);
        let cases = f.cases.iter().filter(|c| c[1] == "placement");
        for (idx, case) in cases.enumerate() {
            let cell = fixture::ints(&case[2]);
            let options = fixture::options(case, 3);
            for name in options["types"]
                .split(',')
                .filter(|name| matches!(*name, "iron_golem" | "snow_golem"))
            {
                for seed in options["seeds"].split(',') {
                    let seed: i64 = seed.parse().unwrap();
                    let key = format!("R {} {idx} {name} {seed}", f.name);
                    let Some(hash) = expected.get(key.as_str()) else {
                        continue;
                    };
                    let pos = BlockPos::new(64 + cell.0, 64 + cell.1, 64 + cell.2);
                    let type_id =
                        crate::entity::types::type_id(&format!("minecraft:{name}")).unwrap();
                    let entity = crate::entity::mob::spawn::create(
                        &mut world,
                        type_id,
                        Vec3::new(
                            f64::from(pos.x) + 0.5,
                            f64::from(pos.y),
                            f64::from(pos.z) + 0.5,
                        ),
                    );
                    world.context().random = LegacyRandom::new(seed);
                    world.context().entity_random = JavaRandom::new(seed + 1000);
                    let placement = placement_for(type_id);
                    let position = check_position(&world, type_id, placement, pos);
                    let mut l =
                        std::mem::replace(&mut world.context().random, LegacyRandom::new(0));
                    let type_rule =
                        check_type_rule(&world, type_id, SpawnReason::Natural, pos, &mut l);
                    let mob_rule = check_mob_rule(&world, &entity, SpawnReason::Natural, &mut l);
                    world.context().random = l;
                    let obstruction = check_obstruction(&world, &entity);
                    let line = format!(
                        "R {} {idx} {name} {seed} pos={},{},{} place={} height={} ok={position}/{type_rule}/{mob_rule}/{obstruction} lr={:x} mr={:x}",
                        f.name,
                        cell.0,
                        cell.1,
                        cell.2,
                        placement_name(placement),
                        heightmap_name(heightmap_for(type_id, placement)),
                        world.context().random.next_long(),
                        world.context().entity_random.next_long()
                    );
                    checked += 1;
                    if crate::entity::mob::tests::digest(&line) != *hash {
                        failures.push(line);
                    }
                }
            }
        }
    }
    assert_eq!(checked, 12, "two golems, 3 fixtures, 2 seeds");
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

// =============================================================================================
// Canonical text helpers (the oracle's list sorting)
// =============================================================================================

/// The oracle's canonical form for the lists whose order is a JVM hash order: the entries of
/// every `attributes:[...]` and `modifiers:[...]` list sorted (`d-digests.py`'s
/// `sort_list_field`).
fn sorted_lists(line: &str) -> String {
    let mut line = line.to_owned();
    for field in ["attributes", "modifiers"] {
        line = sort_list_field(&line, field);
    }
    line
}

/// Sorts every top-level entry of each `field:[...]` list of `line`.
fn sort_list_field(line: &str, field: &str) -> String {
    let prefix = format!("{field}:[");
    let mut out = String::with_capacity(line.len());
    let mut rest = line;
    while let Some(at) = rest.find(&prefix) {
        let start = at + prefix.len() - 1;
        let Some(end) = matching_bracket(&rest[start..]) else {
            break;
        };
        let mut entries = split_top(&rest[start + 1..start + end]);
        entries.sort_unstable();
        out.push_str(&rest[..at]);
        out.push_str(&prefix);
        out.push_str(&entries.join(","));
        out.push(']');
        rest = &rest[start + end + 1..];
    }
    out.push_str(rest);
    out
}

/// The index of the `]` matching the `[` at index 0, outside quoted strings.
fn matching_bracket(text: &str) -> Option<usize> {
    let mut depth = 0i32;
    let mut quote = None;
    for (i, c) in text.char_indices() {
        match quote {
            Some(q) => {
                if c == q {
                    quote = None;
                }
            }
            None => match c {
                '"' | '\'' => quote = Some(c),
                '[' | '{' => depth += 1,
                ']' | '}' => {
                    depth -= 1;
                    if depth == 0 {
                        return Some(i);
                    }
                }
                _ => {}
            },
        }
    }
    None
}

/// Splits at depth 0 of `{}` and `[]`, outside quoted strings.
fn split_top(text: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut depth = 0i32;
    let mut start = 0;
    let mut quote = None;
    for (i, c) in text.char_indices() {
        match quote {
            Some(q) => {
                if c == q {
                    quote = None;
                }
            }
            None => match c {
                '"' | '\'' => quote = Some(c),
                '{' | '[' => depth += 1,
                '}' | ']' => depth -= 1,
                ',' if depth == 0 => {
                    parts.push(&text[start..i]);
                    start = i + 1;
                }
                _ => {}
            },
        }
    }
    parts.push(&text[start..]);
    parts
}

// =============================================================================================
// M11e wiring: the village goals read the villagers, the POI index and the copper golems
// =============================================================================================

/// Runs `f` with the harness golem's context and a player port holding `players`.
fn run_golem<R>(
    h: &mut crate::entity::ai::test_support::Harness,
    players: &mut crate::world::memory::MemoryPlayers,
    f: impl FnOnce(&mut AiCx<'_, '_>) -> R,
) -> R {
    let mut mob = MobCtx {
        world: &mut h.world,
        players,
        id: h.id,
    };
    let mut cx = AiCx {
        mob: &mut mob,
        nav: &mut h.nav,
        moves: &mut h.moves,
        look: &mut h.look,
        jump: &mut h.jump,
        sensing: &mut h.sensing,
    };
    f(&mut cx)
}

/// A golem with a villager two blocks away that holds `value` of major negative gossip about
/// the player, and the player standing next to both.
fn defended_village(
    value: i32,
) -> (
    crate::entity::ai::test_support::Harness,
    crate::world::memory::MemoryPlayers,
) {
    let mut h = crate::entity::ai::test_support::Harness::new("minecraft:iron_golem", AT);
    let villager = h
        .world
        .add_mob("minecraft:villager", Vec3::new(AT.x + 2.0, AT.y, AT.z));
    if value != 0
        && let EntityKind::Mob(mob) =
            &mut h.world.context().entities.get_mut(villager).unwrap().kind
    {
        crate::entity::mob::kinds::villager::state_mut(mob)
            .unwrap()
            .gossips
            .add(
                u128::from(PLAYER.cast_unsigned()),
                crate::village::gossip::GossipType::MajorNegative,
                value,
            );
    }
    let at = Vec3::new(AT.x - 2.0, AT.y, AT.z);
    let player = PlayerFacts::standing(PLAYER, at);
    h.world.add_player(player);
    let mut players = crate::world::memory::MemoryPlayers::new();
    players.add(player);
    (h, players)
}

#[test]
fn m11e_ig_defend_village_targets_the_player_a_villager_hates() {
    let (mut h, mut players) = defended_village(100);
    let mut goal = DefendVillageTargetGoal::default();
    assert!(run_golem(&mut h, &mut players, |cx| goal.can_use(cx)));
    assert_eq!(goal.potential_target, Some(EntityRef::Player(PLAYER)));
    run_golem(&mut h, &mut players, |cx| goal.start(cx));
    let golem = mob_of(&h.world, h.id);
    assert_eq!(golem.mob.target, Some(EntityRef::Player(PLAYER)));
}

#[test]
fn m11e_ig_defend_village_needs_a_reputation_of_minus_100_or_lower() {
    // 19 major negative gossip weighs -95: still tolerated.
    let (mut h, mut players) = defended_village(19);
    let mut goal = DefendVillageTargetGoal::default();
    assert!(!run_golem(&mut h, &mut players, |cx| goal.can_use(cx)));
    assert_eq!(goal.potential_target, None);
    // No gossip at all.
    let (mut h, mut players) = defended_village(0);
    assert!(!run_golem(&mut h, &mut players, |cx| goal.can_use(cx)));
}

#[test]
fn m11e_ig_defend_village_ignores_a_creative_player() {
    let (mut h, mut players) = defended_village(100);
    let mut creative = PlayerFacts::standing(PLAYER, Vec3::new(AT.x - 2.0, AT.y, AT.z));
    creative.game_mode = plank_types::GameMode::Creative;
    h.world.add_player(creative);
    players.add(creative);
    let mut goal = DefendVillageTargetGoal::default();
    assert!(!run_golem(&mut h, &mut players, |cx| goal.can_use(cx)));
}

#[test]
fn m11e_ig_is_village_follows_the_poi_index() {
    let mut h = crate::entity::ai::test_support::Harness::new("minecraft:iron_golem", AT);
    assert!(!h.mob(|cx| is_village(cx)));
    let bed = BlockPos::new(8, 64, 8);
    let poi = h.world.poi_mut();
    poi.add(bed, crate::village::poi::PoiKind::Home);
    assert!(
        poi.take(|_| true, |_, _| true, bed, 1, 99).is_some(),
        "an occupied bed makes the section a village center"
    );
    assert!(h.mob(|cx| is_village(cx)));
}

#[test]
fn m11e_ig_move_back_to_village_stays_put_inside_a_village() {
    let mut h = crate::entity::ai::test_support::Harness::new("minecraft:iron_golem", AT);
    let bed = BlockPos::new(8, 64, 8);
    let poi = h.world.poi_mut();
    poi.add(bed, crate::village::poi::PoiKind::Home);
    poi.take(|_| true, |_, _| true, bed, 1, 99);
    let mut goal = MoveBackToVillageGoal::new(0.6, true);
    assert!(!h.run(|cx| goal.can_use(cx)), "already in a village");
}

#[test]
fn m11e_ig_offer_flower_picks_the_nearest_gift_candidate() {
    let mut h = crate::entity::ai::test_support::Harness::new("minecraft:iron_golem", AT);
    h.world
        .add_mob("minecraft:villager", Vec3::new(AT.x + 4.0, AT.y, AT.z));
    let near = h
        .world
        .add_mob("minecraft:copper_golem", Vec3::new(AT.x - 2.0, AT.y, AT.z));
    // A mob of another type in range is no candidate.
    h.world
        .add_mob("minecraft:cow", Vec3::new(AT.x, AT.y, AT.z + 1.0));
    let found = h.run(nearest_gift_candidate);
    assert_eq!(found, Some(EntityRef::Stored(near)));
}

#[test]
fn m11e_ig_offer_flower_has_no_candidate_out_of_range() {
    let mut h = crate::entity::ai::test_support::Harness::new("minecraft:iron_golem", AT);
    h.world
        .add_mob("minecraft:villager", Vec3::new(AT.x + 20.0, AT.y, AT.z));
    assert_eq!(h.run(nearest_gift_candidate), None);
}

#[test]
fn m11e_ig_offer_flower_gives_a_copper_golem_its_poppy_when_it_stays() {
    use crate::entity::mob::kinds::copper_golem::ANTENNA_SLOT;

    let mut h = crate::entity::ai::test_support::Harness::new("minecraft:iron_golem", AT);
    let copper = h
        .world
        .add_mob("minecraft:copper_golem", Vec3::new(AT.x + 1.0, AT.y, AT.z));
    let mut goal = OfferFlowerGoal {
        tick: 0,
        entity: Some(EntityRef::Stored(copper)),
    };
    h.run(|cx| goal.stop(cx));
    let mob = mob_of(&h.world, copper);
    assert_eq!(
        mob.mob.equipment.get(ANTENNA_SLOT).item(),
        item("minecraft:poppy")
    );
    assert_eq!(mob.mob.drop_chances.get(ANTENNA_SLOT), 2.0);
    assert_eq!(goal.entity, None);
}

#[test]
fn m11e_ig_offer_flower_gives_nothing_when_the_offer_was_cut_short() {
    use crate::entity::mob::kinds::copper_golem::ANTENNA_SLOT;

    let mut h = crate::entity::ai::test_support::Harness::new("minecraft:iron_golem", AT);
    let copper = h
        .world
        .add_mob("minecraft:copper_golem", Vec3::new(AT.x + 1.0, AT.y, AT.z));
    let mut goal = OfferFlowerGoal {
        tick: 12,
        entity: Some(EntityRef::Stored(copper)),
    };
    h.run(|cx| goal.stop(cx));
    assert!(
        mob_of(&h.world, copper)
            .mob
            .equipment
            .get(ANTENNA_SLOT)
            .is_empty()
    );
    // A villager takes no gift either.
    let villager = h
        .world
        .add_mob("minecraft:villager", Vec3::new(AT.x + 1.0, AT.y, AT.z));
    let mut goal = OfferFlowerGoal {
        tick: 0,
        entity: Some(EntityRef::Stored(villager)),
    };
    h.run(|cx| goal.stop(cx));
    assert!(
        mob_of(&h.world, villager)
            .mob
            .equipment
            .get(ANTENNA_SLOT)
            .is_empty()
    );
}

#[test]
fn m11e_ig_check_spawn_obstruction_wants_a_floor_and_three_free_blocks() {
    let mut world = MemoryWorld::new();
    let stone = block("minecraft:stone");
    for x in 4..13 {
        for z in 4..13 {
            world.put(BlockPos::new(x, 63, z), stone);
        }
    }
    // The golem is built but not added, as a summon checks it.
    let golem = crate::entity::mob::spawn::create(&mut world, iron_type(), AT);
    assert!(check_spawn_obstruction(&world, &golem), "an open floor");
    // A block at head height is not a valid empty spawn block.
    world.put(BlockPos::new(8, 66, 8), stone);
    assert!(!check_spawn_obstruction(&world, &golem), "a ceiling");
    world.put(BlockPos::new(8, 66, 8), 0);
    // No floor: the block below cannot be stood on.
    world.put(BlockPos::new(8, 63, 8), 0);
    assert!(!check_spawn_obstruction(&world, &golem), "no floor");
}

/// The golems' `target instanceof Enemy`: not the other mobs of the monster category.
#[test]
fn m11d_ig_golems_target_enemies_not_the_monster_category() {
    use crate::entity::ai::goal::target::{
        EntityClass, NearestAttackableTargetGoal, TargetSelector,
    };
    use crate::entity::ai::test_support::Harness;
    for golem in ["minecraft:iron_golem", "minecraft:snow_golem"] {
        for (name, hunted) in [
            ("zombie_horse", false),
            ("zombie_nautilus", false),
            ("sulfur_cube", false),
            ("camel_husk", false),
            ("slime", true),
        ] {
            let mut h = Harness::new(golem, Vec3::new(0.5, 64.0, 0.5));
            h.world
                .add_mob(&format!("minecraft:{name}"), Vec3::new(3.5, 64.0, 0.5));
            let mut goal = NearestAttackableTargetGoal::new(
                EntityClass::Mob,
                5,
                false,
                false,
                TargetSelector::Enemy,
            );
            let found = (0..200).any(|_| h.run(|cx| goal.can_use(cx)));
            assert_eq!(found, hunted, "{golem} {name}");
        }
    }
}

/// Both counters stop at zero, and the anger update still follows them in the same step: an
/// anger that ran out is forgotten.
#[test]
fn golem_counters_fall_only_while_positive() {
    let mut world = MemoryWorld::new();
    let id = world.add_mob("minecraft:iron_golem", AT);
    let mut players = NoPlayers;
    edit_iron(&mut world, id, |golem| {
        golem.attack_animation_tick = 2;
        golem.offer_flower_tick = 0;
        golem.anger.angry_at = Some(u128::from(PLAYER.cast_unsigned()));
        golem.anger.end_time = -1;
    });
    let mut cx = MobCtx {
        world: &mut world,
        players: &mut players,
        id,
    };
    ai_step(&mut cx);
    let golem = iron_of(cx.world, id);
    assert_eq!(
        (golem.attack_animation_tick, golem.offer_flower_tick),
        (1, 0)
    );
    assert_eq!(golem.anger.angry_at, None);
    ai_step(&mut cx);
    ai_step(&mut cx);
    let golem = iron_of(&world, id);
    assert_eq!(
        (golem.attack_animation_tick, golem.offer_flower_tick),
        (0, 0)
    );
}

#[test]
fn stroll_draws_before_it_asks_for_a_position() {
    use crate::entity::ai::goal::reduced_tick_delay;
    let mut h = crate::entity::ai::test_support::Harness::new("minecraft:iron_golem", AT);
    let spot = Vec3::new(1.0, 2.0, 3.0);
    let idle = |h: &mut crate::entity::ai::test_support::Harness, ticks: i32| {
        h.mob(|cx| cx.mob_mut().mob.body.no_action_time = ticks);
    };

    // Long idle: no draw and no position fetch.
    idle(&mut h, 100);
    let mut stroll = Stroll::new(1.0, 1, true);
    let mut expected = h.world.context_ref().entity_random.clone();
    assert!(!h.run(|cx| stroll.can_use(cx, |_| panic!("no fetch"))));
    assert_eq!(
        h.world.context().entity_random.next_long(),
        expected.next_long()
    );

    // A failed draw fetches nothing and spends exactly one bounded integer.
    idle(&mut h, 0);
    let mut stroll = Stroll::new(1.0, 1_000_000, true);
    let mut expected = h.world.context_ref().entity_random.clone();
    assert!(!h.run(|cx| stroll.can_use(cx, |_| panic!("no fetch"))));
    assert_ne!(expected.next_int(reduced_tick_delay(1_000_000)), 0);
    assert_eq!(
        h.world.context().entity_random.next_long(),
        expected.next_long()
    );

    // Forced: no draw; the force stays until a position is found.
    idle(&mut h, 100);
    stroll.force_trigger = true;
    let mut expected = h.world.context_ref().entity_random.clone();
    assert!(!h.run(|cx| stroll.can_use(cx, |_| None)));
    assert!(stroll.force_trigger);
    assert!(h.run(|cx| stroll.can_use(cx, |_| Some(spot))));
    assert!(!stroll.force_trigger);
    assert_eq!(stroll.wanted, spot);
    assert_eq!(
        h.world.context().entity_random.next_long(),
        expected.next_long()
    );
}

#[test]
fn towards_target_stores_the_target_and_keeps_its_range() {
    let mut h = crate::entity::ai::test_support::Harness::new("minecraft:iron_golem", AT);
    for x in -8..32 {
        for z in -8..24 {
            h.world
                .put(BlockPos::new(x, 63, z), block("minecraft:stone"));
        }
    }
    let near = h
        .world
        .add_mob("minecraft:cow", Vec3::new(AT.x + 10.0, AT.y, AT.z));
    let far = h
        .world
        .add_mob("minecraft:cow", Vec3::new(AT.x + 10.5, AT.y, AT.z));
    let aim = |h: &mut crate::entity::ai::test_support::Harness, id: i32| {
        h.mob(|cx| cx.mob_mut().mob.target = Some(EntityRef::Stored(id)));
    };
    let mut goal = MoveTowardsTargetGoal::new(0.9, 10.0);
    h.nav.stable = true;

    // Beyond the range: stored all the same, nothing drawn, nothing wanted.
    aim(&mut h, far);
    let mut expected = h.world.context_ref().entity_random.clone();
    assert!(!h.run(|cx| goal.can_use(cx)));
    assert_eq!(goal.target, Some(EntityRef::Stored(far)));
    assert_eq!(goal.wanted, Vec3::ZERO);
    assert_eq!(
        h.world.context().entity_random.next_long(),
        expected.next_long()
    );

    // Exactly at the range the search runs and finds a position.
    aim(&mut h, near);
    assert!(h.run(|cx| goal.can_use(cx)));
    assert_eq!(goal.target, Some(EntityRef::Stored(near)));
    assert_ne!(goal.wanted, Vec3::ZERO);

    // No target clears the stored one.
    h.mob(|cx| cx.mob_mut().mob.target = None);
    assert!(!h.run(|cx| goal.can_use(cx)));
    assert_eq!(goal.target, None);
}

#[test]
fn golem_needs_the_feet_and_both_cells_above() {
    let mut world = MemoryWorld::new();
    let stone = block("minecraft:stone");
    for x in 4..13 {
        for z in 4..13 {
            world.put(BlockPos::new(x, 63, z), stone);
        }
    }
    let golem = crate::entity::mob::spawn::create(&mut world, iron_type(), AT);
    for y in [64, 65, 66] {
        world.put(BlockPos::new(8, y, 8), stone);
        assert!(!check_spawn_obstruction(&world, &golem), "blocked at {y}");
        world.put(BlockPos::new(8, y, 8), 0);
    }
    world.put(BlockPos::new(8, 67, 8), stone);
    assert!(check_spawn_obstruction(&world, &golem), "the fourth cell");
}

#[test]
fn a_golem_stands_in_water_at_its_feet_but_not_in_lava() {
    let mut world = MemoryWorld::new();
    let stone = block("minecraft:stone");
    for x in 4..13 {
        for z in 4..13 {
            world.put(BlockPos::new(x, 63, z), stone);
        }
    }
    let golem = crate::entity::mob::spawn::create(&mut world, iron_type(), AT);
    let feet = BlockPos::new(8, 64, 8);
    let water = plank_data::blocks::block("minecraft:water").unwrap();
    for level in ["0", "7"] {
        world.put(feet, water.state_with(&[("level", level)]).unwrap());
        assert!(check_spawn_obstruction(&world, &golem), "water {level}");
    }
    world.put(feet, block("minecraft:lava"));
    assert!(!check_spawn_obstruction(&world, &golem), "lava");
    world.put(feet, 0);
    world.put(BlockPos::new(8, 65, 8), block("minecraft:water"));
    assert!(
        !check_spawn_obstruction(&world, &golem),
        "water above the feet"
    );
}

#[test]
fn a_golem_stands_on_scaffolding() {
    let mut world = MemoryWorld::new();
    let scaffolding = block("minecraft:scaffolding");
    for x in 4..13 {
        for z in 4..13 {
            world.put(BlockPos::new(x, 63, z), scaffolding);
        }
    }
    let golem = crate::entity::mob::spawn::create(&mut world, iron_type(), AT);
    assert!(
        check_spawn_obstruction(&world, &golem),
        "a scaffolding floor"
    );
}
