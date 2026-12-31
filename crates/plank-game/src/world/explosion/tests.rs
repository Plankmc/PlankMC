//! Explosions (M10 design D19, D20, S2) on [`MemoryWorld`]: the rays and their losses, fluids,
//! Paper's filters and list, exposure, damage, knockback, the collectors, decaying loot, fire
//! and seeded crater statistics; M10b's calculators, wind bursts, impulse hits and projectile
//! victims.

use plank_data::blocks::{block, default_state};
use plank_items::{ItemId, ItemStack};

use super::*;
use crate::entity::item::SpawnSpec;
use crate::entity::{EntityRef, tnt};
use crate::loot::random::LegacyRandom;
use crate::world::PlayerFacts;
use crate::world::events::WorldEvent;
use crate::world::memory::MemoryWorld;

fn s(name: &str) -> u16 {
    default_state(&format!("minecraft:{name}")).unwrap()
}

const C: Vec3 = Vec3::new(8.5, 64.5, 8.5);

fn params(center: Vec3, radius: f32, interaction: BlockInteraction) -> ExplosionParams {
    ExplosionParams {
        center,
        radius,
        fire: false,
        interaction,
        source: None,
        damage_source: None,
        damage: crate::world::explosion::ExplosionDamage::DEFAULT,
        particles: crate::world::explosion::ExplosionVisuals::DEFAULT,
        sets_impulse: false,
        indirect_source: None,
    }
}

fn fill(world: &mut MemoryWorld, from: BlockPos, to: BlockPos, state: u16) {
    for x in from.x..=to.x {
        for y in from.y..=to.y {
            for z in from.z..=to.z {
                world.put(BlockPos::new(x, y, z), state);
            }
        }
    }
}

fn seeded(seed: i64) -> MemoryWorld {
    let mut world = MemoryWorld::new();
    world.context().random = LegacyRandom::new(seed);
    world
}

fn item(world: &mut MemoryWorld, pos: Vec3) -> i32 {
    let stack = ItemStack::of(ItemId::from_name("minecraft:dirt").unwrap(), 1);
    let spec = SpawnSpec {
        pos: [pos.x, pos.y, pos.z],
        motion: [0.0; 3],
        pickup_delay: 10,
        thrower: None,
    };
    crate::entity::item::spawn(world, stack, &spec).unwrap()
}

fn motion(world: &MemoryWorld, id: i32) -> Vec3 {
    world.context_ref().entities.get(id).unwrap().base.motion
}

#[test]
fn rays_1352_and_losses() {
    // One `nextFloat` per surface point of the 16³ grid.
    let mut world = seeded(7);
    let positions = calculate_positions(&mut world, &params(C, 4.0, BlockInteraction::Destroy));
    let mut expected = LegacyRandom::new(7);
    for _ in 0..1352 {
        expected.next_float();
    }
    assert_eq!(world.context_ref().random, expected);
    // Paper lists no air: in open air nothing is listed.
    assert!(positions.is_empty(), "{positions:?}");
    // A fire explosion lists the air it reaches, every visited position within reach: at most
    // 4 × 1.3 of power, 0.225 per 0.3 step.
    let mut world = seeded(7);
    let mut fire = params(C, 4.0, BlockInteraction::Destroy);
    fire.fire = true;
    let positions = calculate_positions(&mut world, &fire);
    assert!(!positions.is_empty());
    let reach = (4.0 * 1.3 / 0.225_f64).ceil() * 0.3 + 1.0;
    for pos in &positions {
        let d = Vec3::new(
            f64::from(pos.x) + 0.5 - C.x,
            f64::from(pos.y) + 0.5 - C.y,
            f64::from(pos.z) + 0.5 - C.z,
        );
        assert!(d.x.abs() <= reach && d.y.abs() <= reach && d.z.abs() <= reach);
    }
    // A stone centre (resistance 6: a loss of 1.89 at once) stops every ray of radius 1.
    let mut world = seeded(7);
    world.put(BlockPos::new(8, 64, 8), s("stone"));
    let positions = calculate_positions(&mut world, &params(C, 1.0, BlockInteraction::Destroy));
    assert!(positions.is_empty(), "{positions:?}");
    // With radius 4 it breaks.
    let positions = calculate_positions(&mut world, &params(C, 4.0, BlockInteraction::Destroy));
    assert!(positions.contains(&BlockPos::new(8, 64, 8)));
    // A set: every position once.
    let mut unique = positions.clone();
    unique.sort_by_key(|p| (p.x, p.y, p.z));
    unique.dedup();
    assert_eq!(unique.len(), positions.len());
}

#[test]
fn water_resistance_100() {
    let water = s("water");
    assert_eq!(block_resistance(water), Some(FLUID_RESISTANCE));
    assert_eq!(block_resistance(s("lava")), Some(FLUID_RESISTANCE));
    let waterlogged = block("minecraft:oak_stairs")
        .unwrap()
        .state_with(&[("waterlogged", "true")])
        .unwrap();
    assert_eq!(block_resistance(waterlogged), Some(FLUID_RESISTANCE));
    assert_eq!(block_resistance(0), None);
    assert_eq!(block_resistance(s("dirt")), Some(0.5));
    // S2: a TNT in a pool destroys nothing, the interaction stays DESTROY (the emitter).
    let mut world = seeded(1);
    fill(
        &mut world,
        BlockPos::new(4, 60, 4),
        BlockPos::new(12, 68, 12),
        s("stone"),
    );
    fill(
        &mut world,
        BlockPos::new(6, 62, 6),
        BlockPos::new(10, 66, 10),
        water,
    );
    let outcome = explode(&mut world, params(C, 4.0, BlockInteraction::Destroy));
    assert!(outcome.blocks.is_empty());
    assert!(!outcome.is_small());
    assert_eq!(world.state(BlockPos::new(8, 64, 8)), water);
}

/// `allow-permanent-block-break-exploits`: a blast lists a block Paper calls undestroyable, if
/// its power gets through (here a wind charge, to which only its immune blocks resist).
#[test]
fn a_blast_lists_undestroyable_blocks_only_with_the_break_setting() {
    for open in [false, true] {
        let mut world = seeded(3);
        let pos = BlockPos::new(8, 64, 8);
        world.put(pos, s("end_portal"));
        let settings = &mut world.context().environment.unsupported;
        settings.allow_permanent_block_break_exploits = open;
        let mut blast = params(C, 3.0, BlockInteraction::Destroy);
        blast.damage = ExplosionDamage::WIND;
        let listed = calculate_positions(&mut world, &blast);
        assert_eq!(listed.contains(&pos), open);
    }
}

#[test]
fn undestroyable_filter() {
    for name in [
        "bedrock",
        "end_portal_frame",
        "end_portal",
        "end_gateway",
        "command_block",
        "barrier",
        "structure_block",
        "jigsaw",
    ] {
        assert!(!is_destroyable(s(name)), "{name}");
    }
    assert!(is_destroyable(s("obsidian")));
    assert!(is_destroyable(0));
    // S2: obsidian and bedrock walls survive a TNT beside them.
    let mut world = seeded(3);
    fill(
        &mut world,
        BlockPos::new(10, 60, 4),
        BlockPos::new(10, 68, 12),
        s("obsidian"),
    );
    fill(
        &mut world,
        BlockPos::new(6, 60, 4),
        BlockPos::new(6, 68, 12),
        s("bedrock"),
    );
    fill(
        &mut world,
        BlockPos::new(7, 63, 4),
        BlockPos::new(9, 63, 12),
        s("dirt"),
    );
    let outcome = explode(&mut world, params(C, 4.0, BlockInteraction::Destroy));
    assert!(!outcome.blocks.is_empty());
    for z in 4..=12 {
        for y in 60..=68 {
            assert_eq!(world.state(BlockPos::new(10, y, z)), s("obsidian"));
            assert_eq!(world.state(BlockPos::new(6, y, z)), s("bedrock"));
        }
    }
    // A bedrock block at the centre is never listed, even with a huge radius.
    let mut world = seeded(3);
    world.put(BlockPos::new(8, 64, 8), s("barrier"));
    let positions = calculate_positions(&mut world, &params(C, 100.0, BlockInteraction::Destroy));
    assert!(!positions.contains(&BlockPos::new(8, 64, 8)));
}

#[test]
fn exposure_grid() {
    let world = MemoryWorld::new();
    let context = CollisionContext::empty();
    // An item's box (0.25): 2 × 2 × 2 points, all seen in open air.
    let item_box = [8.375, 64.0, 8.375, 8.625, 64.25, 8.625];
    let centre = Vec3::new(8.5, 64.5, 12.5);
    assert_eq!(seen_percent(&world, centre, &item_box, &context), 1.0);
    // A wall between them hides every point.
    let mut world = MemoryWorld::new();
    fill(
        &mut world,
        BlockPos::new(6, 62, 10),
        BlockPos::new(11, 67, 10),
        s("stone"),
    );
    assert_eq!(seen_percent(&world, centre, &item_box, &context), 0.0);
    // A TNT's box (0.98): 3 × 3 × 3 points; a slab covering the lower part of a wall hides the
    // lower rows only.
    let tnt_box = [8.01, 64.0, 8.01, 8.99, 64.98, 8.99];
    let mut world = MemoryWorld::new();
    let low = block("minecraft:stone_slab")
        .unwrap()
        .state_with(&[("type", "bottom")])
        .unwrap();
    for x in 0..16 {
        world.put(BlockPos::new(x, 64, 10), low);
    }
    let centre = Vec3::new(8.5, 64.6, 11.5);
    let seen = seen_percent(&world, centre, &tnt_box, &context);
    assert!(seen > 0.0 && seen < 1.0, "{seen}");
    let points = seen * 27.0;
    assert!((points - points.round()).abs() < 1e-4, "{seen}");
}

/// Paper's Moonrise exposure folds the lateral offset into the start and computes each
/// origin with one fused multiply-add per axis (one rounding); the two-rounding form
/// flips rays that graze the bottom-slab row below `exposure_grid`. These TNT-sized
/// boxes (found by sweeping the box origin in ulp steps across the row's shadow edge)
/// are seen by 6 and 9 of their 27 points only with the fused origins.
#[test]
fn exposure_grid_origins_round_once_like_paper() {
    let context = CollisionContext::empty();
    let mut world = MemoryWorld::new();
    let low = block("minecraft:stone_slab")
        .unwrap()
        .state_with(&[("type", "bottom")])
        .unwrap();
    for x in 0..16 {
        world.put(BlockPos::new(x, 64, 10), low);
    }
    let centre = Vec3::new(8.5, 64.6, 11.5);
    for (min_y, seen_count) in [
        (63.738_054_253_837_824, 6_u16),
        (63.760_126_303_837_815, 9_u16),
    ] {
        let aabb = [8.01, min_y, 8.01, 8.01 + 0.98, min_y + 0.98, 8.01 + 0.98];
        assert_eq!(
            seen_percent(&world, centre, &aabb, &context),
            f32::from(seen_count) / 27.0,
            "min_y {min_y}"
        );
    }
}

#[test]
fn damage_formula() {
    // At the centre, fully exposed: (1 + 1) / 2 × 7 × 8 + 1 = 57.
    assert_eq!(damage_amount(4.0, 0.0, 1.0), 57.0);
    // Half way (4 of 8 blocks): e = 0.5 → (0.25 + 0.5) / 2 × 56 + 1 = 22.
    assert_eq!(damage_amount(4.0, 4.0, 1.0), 22.0);
    // Hidden: only the constant 1.
    assert_eq!(damage_amount(4.0, 2.0, 0.0), 1.0);
    // A player 3 blocks away: one `PlayerHurt` (explosion, no entity) then one `PlayerPush`.
    let mut world = seeded(5);
    world.add_player(PlayerFacts::standing(900, Vec3::new(11.5, 64.0, 8.5)));
    let outcome = explode(&mut world, params(C, 4.0, BlockInteraction::Keep));
    let events = world.context().events.entities.take();
    let (amount, kind) = events
        .iter()
        .find_map(|e| match e {
            EntityEvent::PlayerHurt {
                target: 900,
                source,
                amount,
            } => Some((*amount, source.kind.clone())),
            _ => None,
        })
        .unwrap();
    assert_eq!(kind, "minecraft:explosion");
    let distance = Vec3::new(11.5, 64.0, 8.5).distance_squared(C).sqrt();
    assert_eq!(amount, damage_amount(4.0, distance, 1.0));
    let push = events
        .iter()
        .find_map(|e| match e {
            EntityEvent::PlayerPush {
                target: 900,
                motion,
            } => Some(*motion),
            _ => None,
        })
        .unwrap();
    assert_eq!(outcome.knockback, vec![(900, push)]);
    // An explosion with an owned TNT source is a `player_explosion`.
    let mut world = seeded(5);
    world.add_player(PlayerFacts::standing(900, Vec3::new(11.5, 64.0, 8.5)));
    let id = tnt::prime(
        &mut world,
        BlockPos::new(8, 64, 8),
        Some(EntityRef::Player(900)),
    )
    .unwrap();
    let mut explosion = params(C, 4.0, BlockInteraction::Keep);
    explosion.source = Some(EntityRef::Stored(id));
    assert_eq!(
        damage_source(&world, &explosion).kind,
        "minecraft:player_explosion"
    );
    assert_eq!(
        indirect_source(&world, &explosion),
        Some(EntityRef::Player(900))
    );
}

#[test]
fn knockback_eye_vs_position() {
    // An item and a TNT at the same spot 3 blocks east: the item is pushed along the
    // direction to its eyes, the TNT along the direction to its position.
    let mut world = seeded(9);
    let at = Vec3::new(11.5, 64.0, 8.5);
    let item = item(&mut world, at);
    let tnt_id = {
        let mut entity = tnt::new_entity(&mut world, at, None);
        entity.base.motion = Vec3::ZERO;
        crate::entity::add_fresh_entity(&mut world, entity)
    };
    // Items are hurt (and killed) by the blast: make it tough enough to survive.
    if let Some(crate::entity::Entity {
        kind: EntityKind::Item(record),
        ..
    }) = world.context().entities.get_mut(item)
    {
        record.health = 1000;
    }
    explode(&mut world, params(C, 4.0, BlockInteraction::Keep));
    let item_push = motion(&world, item);
    let tnt_push = motion(&world, tnt_id);
    let d = at.distance_squared(C).sqrt() / 8.0;
    let strength = 1.0 - d;
    let eye = crate::entity::types::info(crate::entity::item::item_type_id())
        .unwrap()
        .eye_height;
    let to_eye = normalize(Vec3::new(
        at.x - C.x,
        at.y + f64::from(eye) - C.y,
        at.z - C.z,
    ));
    let to_pos = normalize(Vec3::new(at.x - C.x, at.y - C.y, at.z - C.z));
    assert!(
        (item_push.y - to_eye.y * strength).abs() < 1e-12,
        "{item_push:?}"
    );
    assert!(
        (tnt_push.y - to_pos.y * strength).abs() < 1e-12,
        "{tnt_push:?}"
    );
    assert!((item_push.x - to_eye.x * strength).abs() < 1e-12);
    assert!((tnt_push.x - to_pos.x * strength).abs() < 1e-12);
    assert!(
        world
            .context_ref()
            .entities
            .get(tnt_id)
            .unwrap()
            .base
            .needs_sync
    );
    // The source itself is never a victim.
    let mut world = seeded(9);
    let source = {
        let mut entity = tnt::new_entity(&mut world, C, None);
        entity.base.motion = Vec3::ZERO;
        crate::entity::add_fresh_entity(&mut world, entity)
    };
    let mut explosion = params(C, 4.0, BlockInteraction::Keep);
    explosion.source = Some(EntityRef::Stored(source));
    explode(&mut world, explosion);
    assert_eq!(motion(&world, source), Vec3::ZERO);
}

#[test]
fn paper_reversed_list() {
    let setup = |seed: i64| {
        let mut world = seeded(seed);
        fill(
            &mut world,
            BlockPos::new(5, 60, 5),
            BlockPos::new(12, 63, 12),
            s("dirt"),
        );
        world
    };
    for seed in 0..5 {
        let mut world = setup(seed);
        let outcome = explode(&mut world, params(C, 4.0, BlockInteraction::Destroy));
        // The same draws by hand: the positions, the shuffle, then Paper's backwards walk
        // keeping the non-air positions.
        let mut expected_world = setup(seed);
        let mut positions = calculate_positions(
            &mut expected_world,
            &params(C, 4.0, BlockInteraction::Destroy),
        );
        shuffle(&mut positions, &mut expected_world.context().random);
        let expected: Vec<BlockPos> = positions
            .into_iter()
            .rev()
            .filter(|p| !plank_data::blocks::is_air(expected_world.state(*p)))
            .collect();
        assert!(!expected.is_empty());
        assert_eq!(outcome.blocks, expected, "seed {seed}");
        for pos in &outcome.blocks {
            assert_eq!(world.state(*pos), 0);
        }
    }
}

#[test]
fn collector_16() {
    plank_mojang::testing::install_registries().expect("official server jar");
    let dirt = || ItemStack::of(ItemId::from_name("minecraft:dirt").unwrap(), 1);
    let mut drops = ExplosionDrops::default();
    for i in 0..94 {
        add_or_append(&mut drops, dirt(), BlockPos::new(i, 0, 0));
    }
    let counts: Vec<i32> = drops.stacks.iter().map(|(_, s)| s.count()).collect();
    // S2: six stacks of 16, 16, 16, 16, 16 and 14, each at its first block.
    assert_eq!(counts, vec![16, 16, 16, 16, 16, 14]);
    let positions: Vec<i32> = drops.stacks.iter().map(|(p, _)| p.x).collect();
    assert_eq!(positions, vec![0, 16, 32, 48, 64, 80]);
    // Different items never merge.
    let lever = ItemStack::of(ItemId::from_name("minecraft:lever").unwrap(), 1);
    add_or_append(&mut drops, lever, BlockPos::new(99, 0, 0));
    assert_eq!(drops.stacks.len(), 7);
    // A drop of 20 fills the open collector up to 16, then starts a new one with the rest.
    let mut drops = ExplosionDrops::default();
    add_or_append(&mut drops, dirt(), BlockPos::new(0, 0, 0));
    add_or_append(
        &mut drops,
        dirt().copy_with_count(20),
        BlockPos::new(1, 0, 0),
    );
    let counts: Vec<i32> = drops.stacks.iter().map(|(_, s)| s.count()).collect();
    assert_eq!(counts, vec![16, 5]);
}

#[test]
fn explosion_decay_loot() {
    use crate::loot::eval::{LootContext, generate_exploded};
    let world = MemoryWorld::new();
    let tool = ItemStack::EMPTY;
    let roll = |state: u16, radius: Option<f32>, seed: i64| -> i32 {
        let table = crate::loot::block_table(state).unwrap();
        let ctx = LootContext {
            world: &world,
            pos: BlockPos::new(0, 64, 0),
            state,
            block_entity: None,
            tool: Some(&tool),
            entity_present: true,
            luck: 0.0,
            maps: None,
            around: None,
        };
        // One random per roll, seeded far apart (Java's first draws of nearby seeds are
        // correlated).
        let mut random = LegacyRandom::new(seed.wrapping_mul(0x5DEE_CE66_D1CE_4E5B));
        generate_exploded(table, &ctx, radius, &mut random)
            .iter()
            .map(ItemStack::count)
            .sum()
    };
    // `survives_explosion` (dirt): always without a radius, 1 / 4 with radius 4.
    let trials = 4000;
    let plain: i32 = (0..trials).map(|seed| roll(s("dirt"), None, seed)).sum();
    assert_eq!(plain, i32::try_from(trials).unwrap());
    let decayed: i32 = (0..trials)
        .map(|seed| roll(s("dirt"), Some(4.0), seed))
        .sum();
    let expected = f64::from(i32::try_from(trials).unwrap()) / 4.0;
    let sigma = (expected * 0.75).sqrt();
    assert!(
        (f64::from(decayed) - expected).abs() < 5.0 * sigma,
        "{decayed}"
    );
    // `explosion_decay` (a melon's slices): each item kept with odds 1 / radius.
    let melon = s("melon");
    let plain: i32 = (0..1000).map(|seed| roll(melon, None, seed)).sum();
    let decayed: i32 = (0..1000).map(|seed| roll(melon, Some(4.0), seed)).sum();
    let ratio = f64::from(decayed) / f64::from(plain);
    assert!((0.2..0.3).contains(&ratio), "{ratio}");
    // Radius 1 keeps everything.
    let whole: i32 = (0..200).map(|seed| roll(melon, Some(1.0), seed)).sum();
    let plain: i32 = (0..200).map(|seed| roll(melon, None, seed)).sum();
    assert!(whole > 0 && plain > 0);
    // A decaying explosion drops fewer items than a plain one over the same dirt.
    let count_drops = |interaction: BlockInteraction| -> i32 {
        let mut total = 0;
        for seed in 0..10 {
            let mut world = seeded(seed);
            fill(
                &mut world,
                BlockPos::new(3, 58, 3),
                BlockPos::new(14, 63, 14),
                s("dirt"),
            );
            explode(&mut world, params(C, 4.0, interaction));
            total += world
                .context_ref()
                .entities
                .iter()
                .map(|e| match &e.kind {
                    EntityKind::Item(item) => item.stack().count(),
                    _ => 0,
                })
                .sum::<i32>();
        }
        total
    };
    let destroy = count_drops(BlockInteraction::Destroy);
    let decay = count_drops(BlockInteraction::DestroyWithDecay);
    assert!(decay * 2 < destroy, "{decay} vs {destroy}");
}

#[test]
fn fire_explosion_one_in_three() {
    // KEEP lists the air positions too: the fire lands where air stands on a solid block.
    let mut lit = 0_i32;
    let mut candidates = 0_i32;
    for seed in 0..40 {
        let mut world = seeded(seed);
        fill(
            &mut world,
            BlockPos::new(0, 63, 0),
            BlockPos::new(16, 63, 16),
            s("stone"),
        );
        let mut explosion = params(C, 4.0, BlockInteraction::Keep);
        explosion.fire = true;
        let outcome = explode(&mut world, explosion);
        for pos in &outcome.blocks {
            if pos.y == 64 {
                candidates += 1;
                if crate::blocks::families::state::name(world.state(*pos)) == "minecraft:fire" {
                    lit += 1;
                }
            }
        }
    }
    let expected = f64::from(candidates) / 3.0;
    let sigma = (f64::from(candidates) * (1.0 / 3.0) * (2.0 / 3.0)).sqrt();
    assert!(
        (f64::from(lit) - expected).abs() < 5.0 * sigma,
        "{lit} of {candidates}"
    );
    // Without `fire` nothing burns.
    let mut world = seeded(1);
    fill(
        &mut world,
        BlockPos::new(0, 63, 0),
        BlockPos::new(16, 63, 16),
        s("stone"),
    );
    explode(&mut world, params(C, 4.0, BlockInteraction::Keep));
    for x in 0..16 {
        for z in 0..16 {
            assert_eq!(world.state(BlockPos::new(x, 64, z)), 0);
        }
    }
}

#[test]
fn crater_statistics() {
    // Seeded TNT explosions on a flat dirt field (S2's flat world: about 95 blocks with grass
    // on top): the crater's size, depth and symmetry.
    let mut sizes = Vec::new();
    let mut quadrants = [0_usize; 4];
    for seed in 0..20 {
        let mut world = seeded(seed);
        fill(
            &mut world,
            BlockPos::new(0, 54, 0),
            BlockPos::new(17, 63, 17),
            s("dirt"),
        );
        let centre = Vec3::new(8.5, 64.0 + f64::from(0.98_f32) * 0.0625, 8.5);
        let outcome = explode(&mut world, params(centre, 4.0, BlockInteraction::Destroy));
        sizes.push(outcome.blocks.len());
        for pos in &outcome.blocks {
            assert!(pos.y >= 59 && pos.y <= 63, "{pos}");
            let q = usize::from(pos.x >= 9) + 2 * usize::from(pos.z >= 9);
            if pos.x != 8 && pos.z != 8 {
                quadrants[q] += 1;
            }
        }
    }
    let mean = sizes.iter().sum::<usize>() / sizes.len();
    assert!((50..=160).contains(&mean), "{sizes:?}");
    let (low, high) = (
        quadrants.iter().min().unwrap(),
        quadrants.iter().max().unwrap(),
    );
    assert!(high * 10 < low * 13, "{quadrants:?}");
}

// =============================================================================================
// M10b (design B28, B29)
// =============================================================================================

/// A wind charge's burst at `center` (no source entity).
fn wind(center: Vec3) -> ExplosionParams {
    ExplosionParams::wind_charge(center, None)
}

/// The `PlayerPush` and `PlayerHurt` events of `target` in `events`.
fn player_events(events: &[EntityEvent], target: i32) -> (Option<Vec3>, bool) {
    let push = events.iter().find_map(|e| match e {
        EntityEvent::PlayerPush { target: t, motion } if *t == target => Some(*motion),
        _ => None,
    });
    let hurt = events
        .iter()
        .any(|e| matches!(e, EntityEvent::PlayerHurt { target: t, .. } if *t == target));
    (push, hurt)
}

/// A record of entity type `name` (a projectile or the cloud) at `pos`, added fresh.
fn record(world: &mut MemoryWorld, name: &str, pos: Vec3, uuid: u128) -> i32 {
    let type_id = crate::entity::types::type_id(name).unwrap();
    let info = crate::entity::types::info(type_id).unwrap();
    let id = world.context().entity_ids.next();
    let base = crate::entity::EntityBase::new(id, uuid, type_id, pos, info.width, info.height);
    let kind = if name == "minecraft:area_effect_cloud" {
        EntityKind::AreaEffectCloud(crate::entity::cloud::AreaEffectCloud::default())
    } else {
        EntityKind::Projectile(Box::new(
            crate::entity::projectile::Projectile::for_type(name).unwrap(),
        ))
    };
    crate::entity::add_fresh_entity(world, crate::entity::Entity { base, kind })
}

fn projectile(world: &MemoryWorld, id: i32) -> &crate::entity::projectile::Projectile {
    match &world.context_ref().entities.get(id).unwrap().kind {
        EntityKind::Projectile(projectile) => projectile,
        other => panic!("{other:?}"),
    }
}

/// A stored end crystal at `pos`, added fresh.
fn end_crystal(world: &mut MemoryWorld, pos: Vec3, uuid: u128) -> i32 {
    let type_id = crate::entity::types::type_id("minecraft:end_crystal").unwrap();
    let info = crate::entity::types::info(type_id).unwrap();
    let id = world.context().entity_ids.next();
    let base = crate::entity::EntityBase::new(id, uuid, type_id, pos, info.width, info.height);
    let entity = crate::entity::Entity {
        base,
        kind: EntityKind::Static(crate::entity::static_entity::StaticEntity {
            raw: plank_nbt::Compound::new().with("id", "minecraft:end_crystal"),
        }),
    };
    crate::entity::add_fresh_entity(world, entity)
}

fn set_owner(world: &mut MemoryWorld, id: i32, owner: Option<u128>) {
    if let Some(crate::entity::Entity {
        kind: EntityKind::Projectile(p),
        ..
    }) = world.context().entities.get_mut(id)
    {
        p.common.owner = owner;
    }
}

/// B28 (X1 S7): a wind charge hurts nobody and pushes 1.22 times the plain push; a player one
/// block beside the burst (the burst 0.25 above its feet, the block hit's offset) gets X1 S7's
/// knockback; a creative flier is neither pushed nor recorded (the plain calculator pushes it).
#[test]
fn wind_explosion_no_damage_knockback_122() {
    let feet = Vec3::new(C.x - 1.0, C.y - 0.25, C.z);
    let mut world = seeded(4);
    world.add_player(PlayerFacts::standing(900, feet));
    let outcome = explode(&mut world, wind(C));
    let events = world.context().events.entities.take();
    let (push, hurt) = player_events(&events, 900);
    assert!(!hurt, "{events:?}");
    let push = push.unwrap();
    assert_eq!(outcome.knockback, vec![(900, push)]);
    // X1 S7: `explode … knockback (−0.4104, 0.5622, 0)`.
    assert!((push.x + 0.4104).abs() < 5e-5, "{push:?}");
    assert!((push.y - 0.5622).abs() < 5e-5, "{push:?}");
    assert!(push.z.abs() < 1e-12, "{push:?}");
    // The plain calculator at the same spot: hurt, and pushed by exactly 1 / 1.22 of it.
    let mut world = seeded(4);
    world.add_player(PlayerFacts::standing(900, feet));
    let mut plain = wind(C);
    plain.damage = ExplosionDamage::DEFAULT;
    explode(&mut world, plain.clone());
    let events = world.context().events.entities.take();
    let (plain_push, hurt) = player_events(&events, 900);
    assert!(hurt);
    let plain_push = plain_push.unwrap();
    let k = f64::from(1.22_f32);
    assert!((plain_push.x * k - push.x).abs() < 1e-12);
    assert!((plain_push.y * k - push.y).abs() < 1e-12);
    // A creative flier: zero push, not recorded, still reached (B29's hook).
    let mut world = seeded(4);
    let mut flier = PlayerFacts::standing(900, feet);
    flier.creative_flying = true;
    world.add_player(flier);
    let outcome = explode(&mut world, wind(C));
    let events = world.context().events.entities.take();
    assert_eq!(player_events(&events, 900).0, Some(Vec3::ZERO));
    assert!(outcome.knockback.is_empty());
    assert_eq!(outcome.hit_players, vec![(900, feet)]);
    let mut world = seeded(4);
    world.add_player(flier);
    explode(&mut world, plain);
    let events = world.context().events.entities.take();
    assert_ne!(player_events(&events, 900).0, Some(Vec3::ZERO));
    // Wind Burst's multipliers by level.
    assert_eq!(ExplosionDamage::wind_burst(1).knockback_multiplier, 1.2);
    assert_eq!(ExplosionDamage::wind_burst(2).knockback_multiplier, 1.75);
    assert_eq!(ExplosionDamage::wind_burst(3).knockback_multiplier, 2.2);
    assert!((ExplosionDamage::wind_burst(4).knockback_multiplier - 2.55).abs() < 1e-6);
    assert!(!ExplosionDamage::wind_burst(1).damages_entities);
}

/// B28: with immune blocks only the tag's blocks resist (3 600 000), every other block and
/// fluid is crossed for free; the plain calculator keeps M10's resistances.
#[test]
fn wind_immune_blocks_tag() {
    plank_mojang::testing::install_registries().expect("official server jar");
    let calculator = ExplosionDamage::WIND_CHARGE;
    assert_eq!(calculator.resistance(s("bedrock")), Some(IMMUNE_RESISTANCE));
    assert_eq!(calculator.resistance(s("barrier")), Some(IMMUNE_RESISTANCE));
    assert_eq!(calculator.resistance(s("obsidian")), None);
    assert_eq!(calculator.resistance(s("water")), None);
    assert_eq!(calculator.resistance(0), None);
    assert_eq!(
        ExplosionDamage::WIND.resistance(s("bedrock")),
        Some(IMMUNE_RESISTANCE)
    );
    for state in [s("stone"), s("water"), 0, s("obsidian")] {
        assert_eq!(
            ExplosionDamage::DEFAULT.resistance(state),
            block_resistance(state)
        );
    }
    // A stone block at the centre stops a plain radius-1.2 burst; the wind's rays cross it.
    let centre_block = BlockPos::new(8, 64, 8);
    let mut world = seeded(2);
    world.put(centre_block, s("stone"));
    let mut plain = wind(C);
    plain.damage = ExplosionDamage::DEFAULT;
    assert!(calculate_positions(&mut world, &plain).is_empty());
    let positions = calculate_positions(&mut world, &wind(C));
    assert_eq!(
        positions,
        vec![centre_block],
        "the air around it is not listed"
    );
    // Bedrock at the centre stops every wind ray (and is never listed).
    let mut world = seeded(2);
    world.put(centre_block, s("bedrock"));
    assert!(calculate_positions(&mut world, &wind(C)).is_empty());
    // TRIGGER breaks nothing: the stone survives the burst.
    let mut world = seeded(2);
    world.put(centre_block, s("stone"));
    let outcome = explode(&mut world, wind(C));
    assert_eq!(world.state(centre_block), s("stone"));
    assert!(outcome.blocks.contains(&centre_block));
    assert!(outcome.is_small());
    assert_eq!(outcome.visuals, ExplosionVisuals::WIND);
}

/// `PrimedTnt.USED_PORTAL_DAMAGE_CALCULATOR`: Nether portal blocks are crossed without
/// resistance and never listed, every other block keeping the plain rules.
#[test]
fn used_portal_calculator_leaves_nether_portals() {
    let portal = s("nether_portal");
    assert_eq!(
        ExplosionDamage::DEFAULT.resistance(portal),
        block_resistance(portal)
    );
    assert!(ExplosionDamage::DEFAULT.should_block_explode(portal));
    assert_eq!(ExplosionDamage::USED_PORTAL.resistance(portal), None);
    assert!(!ExplosionDamage::USED_PORTAL.should_block_explode(portal));
    let stone = s("stone");
    assert_eq!(
        ExplosionDamage::USED_PORTAL.resistance(stone),
        block_resistance(stone)
    );
    assert!(ExplosionDamage::USED_PORTAL.should_block_explode(stone));
    // A portal at the centre is listed by a plain blast and left by the used-portal one.
    let centre_block = BlockPos::new(8, 64, 8);
    let mut world = seeded(2);
    world.put(centre_block, portal);
    let mut plain = params(C, 4.0, BlockInteraction::Destroy);
    assert!(calculate_positions(&mut world, &plain).contains(&centre_block));
    let mut world = seeded(2);
    world.put(centre_block, portal);
    plain.damage = ExplosionDamage::USED_PORTAL;
    assert!(!calculate_positions(&mut world, &plain).contains(&centre_block));
}

/// M10's callers are unchanged (TNT and respawn anchors): the plain calculator, the TNT-like
/// visuals, no impulse; the plain calculator's terms are the identity (resistances, the
/// multiplier, flying players pushed).
#[test]
fn m10_explosions_unchanged() {
    assert_eq!(ExplosionDamage::default(), ExplosionDamage::DEFAULT);
    assert_eq!(ExplosionVisuals::default(), ExplosionVisuals::DEFAULT);
    assert_eq!(ExplosionDamage::DEFAULT.knockback_multiplier_for(true), 1.0);
    assert_eq!(
        ExplosionDamage::DEFAULT.knockback_multiplier_for(false),
        1.0
    );
    let outcomes = |world: &mut MemoryWorld| -> Vec<ExplosionOutcome> {
        world
            .context()
            .events
            .entities
            .take()
            .into_iter()
            .filter_map(|e| match e {
                EntityEvent::Explode(outcome) => Some(*outcome),
                _ => None,
            })
            .collect()
    };
    // A TNT with a fuse of 1 beside a player.
    let mut world = seeded(6);
    let feet = Vec3::new(C.x + 2.0, C.y, C.z);
    world.add_player(PlayerFacts::standing(900, feet));
    let id = tnt::prime(&mut world, BlockPos::new(8, 64, 8), None).unwrap();
    world.context().events.entities.take();
    if let Some(crate::entity::Entity {
        base,
        kind: EntityKind::PrimedTnt(record),
    }) = world.context().entities.get_mut(id)
    {
        tnt::set_fuse(base, record, 1);
    }
    tnt::tick(&mut world, id);
    let tnt_outcome = outcomes(&mut world).pop().unwrap();
    assert_eq!(tnt_outcome.radius, 4.0);
    assert_eq!(tnt_outcome.visuals, ExplosionVisuals::DEFAULT);
    assert!(!tnt_outcome.sets_impulse);
    assert_eq!(tnt_outcome.hit_players.len(), 1);
    assert_eq!(tnt_outcome.hit_players[0].0, 900);
    assert!(tnt_outcome.redirected_to_players.is_empty());
    // A respawn anchor's blast.
    let mut world = seeded(6);
    crate::blocks::respawn_anchor::explode(&mut world, BlockPos::new(8, 64, 8));
    let anchor = outcomes(&mut world).pop().unwrap();
    assert_eq!(anchor.radius, 5.0);
    assert_eq!(anchor.visuals, ExplosionVisuals::DEFAULT);
    assert!(!anchor.sets_impulse);
    assert!(!anchor.is_small());
    // The same push as M10's formula `(1 − d) e` with a plain calculator.
    let mut world = seeded(8);
    world.add_player(PlayerFacts::standing(900, feet));
    explode(&mut world, params(C, 4.0, BlockInteraction::Keep));
    let events = world.context().events.entities.take();
    let (push, hurt) = player_events(&events, 900);
    assert!(hurt);
    let facts = PlayerFacts::standing(900, feet);
    let d = feet.distance_squared(C).sqrt() / 8.0;
    let direction = normalize(Vec3::new(
        facts.eyes.x - C.x,
        facts.eyes.y - C.y,
        facts.eyes.z - C.z,
    ));
    assert_eq!(
        push,
        Some(Vec3::new(
            direction.x * (1.0 - d),
            direction.y * (1.0 - d),
            direction.z * (1.0 - d),
        ))
    );
}

/// B29: every player reached is listed with its position; a wind charge's explosion says so,
/// any other does not; a player beyond `2r` is not reached.
#[test]
fn wind_charge_sets_impulse_on_players() {
    let near = Vec3::new(C.x + 1.0, C.y - 0.25, C.z);
    let far = Vec3::new(C.x + 3.0, C.y, C.z);
    let mut world = seeded(1);
    world.add_player(PlayerFacts::standing(900, near));
    world.add_player(PlayerFacts::standing(901, far));
    let outcome = explode(&mut world, wind(C));
    assert!(outcome.sets_impulse);
    assert_eq!(outcome.hit_players, vec![(900, near)]);
    let mut world = seeded(1);
    world.add_player(PlayerFacts::standing(900, near));
    let mut other = wind(C);
    other.sets_impulse = false;
    let outcome = explode(&mut world, other);
    assert!(!outcome.sets_impulse);
    assert_eq!(outcome.hit_players, vec![(900, near)]);
}

/// Projectiles and clouds are victims: a flying snowball is pushed (and marked for a velocity
/// sync), an arrow in the ground and a wind charge are not; redirectable projectiles take the
/// causing entity as their owner (a TNT's player owner through the outcome; nobody; a wind
/// charge's own owner).
#[test]
fn projectiles_and_clouds_are_victims() {
    let at = Vec3::new(C.x + 1.5, C.y, C.z);
    let mut world = seeded(3);
    let snowball = record(&mut world, "minecraft:snowball", at, 1);
    let arrow = record(&mut world, "minecraft:arrow", at, 2);
    if let Some(crate::entity::Entity {
        kind: EntityKind::Projectile(p),
        ..
    }) = world.context().entities.get_mut(arrow)
        && let crate::entity::projectile::ProjectileKind::Arrow(state) = &mut p.kind
    {
        state.in_ground = true;
    }
    let charge = record(&mut world, "minecraft:wind_charge", at, 3);
    let fireball = record(&mut world, "minecraft:fireball", at, 4);
    let cloud = record(&mut world, "minecraft:area_effect_cloud", at, 5);
    // A TNT primed by player 900 explodes at the centre.
    let owner = tnt::Owner {
        entity: EntityRef::Player(900),
        uuid: Some(77),
    };
    let tnt_id = {
        let mut entity = tnt::new_entity(&mut world, C, Some(owner));
        entity.base.motion = Vec3::ZERO;
        crate::entity::add_fresh_entity(&mut world, entity)
    };
    let mut explosion = params(C, 4.0, BlockInteraction::Keep);
    explosion.source = Some(EntityRef::Stored(tnt_id));
    let outcome = explode(&mut world, explosion);
    let base = |id: i32| world.context_ref().entities.get(id).unwrap().base.clone();
    assert_ne!(base(snowball).motion, Vec3::ZERO);
    assert!(base(snowball).needs_sync && base(snowball).sync_velocity);
    assert_eq!(base(arrow).motion, Vec3::ZERO);
    assert_eq!(base(charge).motion, Vec3::ZERO);
    assert!(!base(charge).sync_velocity);
    assert_ne!(base(fireball).motion, Vec3::ZERO);
    assert_ne!(base(cloud).motion, Vec3::ZERO);
    assert!(base(cloud).is_alive());
    // The player's UUID is the application's to write.
    assert_eq!(
        outcome.redirected_to_players,
        vec![(charge, 900), (fireball, 900)]
    );
    assert_eq!(projectile(&world, charge).common.owner, None);
    assert_eq!(projectile(&world, snowball).common.owner, None);
    // A player as the source works the same; no cause clears the owner.
    let mut world = seeded(3);
    let charge = record(&mut world, "minecraft:wind_charge", at, 3);
    let mut explosion = params(C, 4.0, BlockInteraction::Keep);
    explosion.source = Some(EntityRef::Player(900));
    let outcome = explode(&mut world, explosion);
    assert_eq!(outcome.redirected_to_players, vec![(charge, 900)]);
    set_owner(&mut world, charge, Some(5));
    explode(&mut world, params(C, 4.0, BlockInteraction::Keep));
    assert_eq!(projectile(&world, charge).common.owner, None);
    // A wind charge's own burst passes its owner on to another charge.
    let mut world = seeded(3);
    let other = record(&mut world, "minecraft:wind_charge", at, 3);
    let source = record(&mut world, "minecraft:wind_charge", C, 9);
    set_owner(&mut world, source, Some(42));
    explode(
        &mut world,
        ExplosionParams::wind_charge(C, Some(EntityRef::Stored(source))),
    );
    assert_eq!(projectile(&world, other).common.owner, Some(42));
}

/// The victim list holds only entities that are alive (`Entity::isAlive`: not removed, and a
/// living entity's health above 0): a corpse is neither pushed nor hurt, while the mob the
/// blast itself kills was alive when listed and is pushed.
#[test]
fn a_dead_mob_or_stand_is_no_explosion_victim() {
    let at = Vec3::new(C.x + 1.5, C.y, C.z);
    let mut world = seeded(3);
    let id = world.add_mob("minecraft:zombie", at);
    let health = |world: &mut MemoryWorld, value: f32| match &mut world
        .context()
        .entities
        .get_mut(id)
        .unwrap()
        .kind
    {
        EntityKind::Mob(mob) => mob.living.health = value,
        _ => panic!("not a mob"),
    };
    health(&mut world, 1.0);
    explode(&mut world, params(C, 4.0, BlockInteraction::Keep));
    assert_ne!(
        stored_motion(&world, id),
        Vec3::ZERO,
        "the killing blast pushes"
    );
    let base = &mut world.context().entities.get_mut(id).unwrap().base;
    base.motion = Vec3::ZERO;
    base.sync_velocity = false;
    explode(&mut world, wind(C));
    explode(&mut world, params(C, 4.0, BlockInteraction::Keep));
    assert_eq!(stored_motion(&world, id), Vec3::ZERO);

    let stand = |health: f32| {
        let mut world = seeded(3);
        let type_id = crate::entity::types::type_id("minecraft:armor_stand").unwrap();
        let info = crate::entity::types::info(type_id).unwrap();
        let id = world.context().entity_ids.next();
        let base = crate::entity::EntityBase::new(id, 8, type_id, at, info.width, info.height);
        let entity = crate::entity::Entity {
            base,
            kind: EntityKind::Static(crate::entity::static_entity::StaticEntity {
                raw: plank_nbt::Compound::new()
                    .with("id", "minecraft:armor_stand")
                    .with("Health", health),
            }),
        };
        crate::entity::add_fresh_entity(&mut world, entity);
        explode(&mut world, params(C, 4.0, BlockInteraction::Destroy));
        world
            .context_ref()
            .entities
            .get(id)
            .is_some_and(|e| e.base.is_alive())
    };
    assert!(!stand(20.0), "a living stand is broken");
    assert!(stand(0.0), "a stand without health is left alone");
}

/// `ShulkerBullet.hurtServer` through `ServerExplosion.hurtEntities`: a damaging blast
/// destroys the bullet with its hurt sound instead of only marking its velocity for a sync.
#[test]
fn blast_destroys_shulker_bullet() {
    let at = Vec3::new(C.x + 1.5, C.y, C.z);
    let mut world = seeded(3);
    let bullet = record(&mut world, "minecraft:shulker_bullet", at, 6);
    explode(&mut world, params(C, 4.0, BlockInteraction::Keep));
    assert!(
        world.context_ref().entities.get(bullet).is_none(),
        "the bullet is destroyed"
    );
    let events = world.context().events.entities.take();
    let heard: Vec<String> = events
        .iter()
        .filter_map(|e| match e {
            EntityEvent::Sound { sound, .. } => {
                Some(crate::redstone::interact::testing::sound_name(*sound))
            }
            _ => None,
        })
        .collect();
    assert!(
        heard.contains(&"minecraft:entity.shulker_bullet.hurt".to_owned()),
        "{heard:?}"
    );
}

/// Paper's ray walk lists each non-air block once, in discovery order (ray by ray from the
/// first surface point), and never air: a creeper's KEEP explosion over a floor reports only
/// the floor blocks it reached.
#[test]
fn positions_are_real_blocks_in_discovery_order() {
    let mut world = seeded(11);
    for x in 4..=12 {
        for z in 4..=12 {
            world.put(BlockPos::new(x, 63, z), s("dirt"));
        }
    }
    let positions = calculate_positions(&mut world, &params(C, 3.0, BlockInteraction::Keep));
    assert!(!positions.is_empty());
    assert!(positions.iter().all(|p| p.y == 63), "{positions:?}");
    let mut unique = positions.clone();
    unique.sort_by_key(|p| (p.x, p.y, p.z));
    unique.dedup();
    assert_eq!(unique.len(), positions.len());
    // Discovery order: the first 256 rays all point to negative x (grid x 0), so the first
    // block found lies on the centre's low x side.
    let first = positions[0];
    assert!(f64::from(first.x) <= C.x, "{first:?}");
}

/// An end crystal is a victim of every explosion (it has no `ignoreExplosion` override), even
/// one that does not touch block-like entities; its destruction is reported to the end fight.
#[test]
fn end_crystals_are_explosion_victims() {
    let mut world = seeded(3);
    world.context().environment.dimension = "minecraft:the_end";
    let crystal = end_crystal(&mut world, C, 11);
    explode(&mut world, params(C, 4.0, BlockInteraction::Keep));
    assert!(world.context_ref().entities.get(crystal).is_none());
    let events = &world.context_ref().end_fight_events;
    assert!(
        matches!(events.as_slice(), [crate::world::EndFightEvent::CrystalDestroyed { id, .. }] if *id == crystal),
        "{events:?}"
    );
}

/// A crystal destroyed by a player explodes and that explosion destroys the crystals around
/// it (each is only removed: an explosion never starts a second explosion); the fight hears
/// of each, the neighbour first (during the first's explosion) and then the first.
#[test]
fn a_crystal_hurt_by_a_player_explodes_and_hurts_its_neighbours() {
    let mut world = seeded(3);
    world.context().environment.dimension = "minecraft:the_end";
    let first = end_crystal(&mut world, C, 11);
    let second = end_crystal(&mut world, Vec3::new(C.x + 3.0, C.y, C.z), 12);
    let mut source = crate::living::damage::DamageSource::of("minecraft:player_attack");
    source.causing = Some(EntityRef::Player(900));
    assert!(crate::entity::static_entity::hurt(
        &mut world, first, &source
    ));
    assert!(world.context_ref().entities.get(first).is_none());
    assert!(world.context_ref().entities.get(second).is_none());
    let ids: Vec<i32> = world
        .context_ref()
        .end_fight_events
        .iter()
        .filter_map(|event| match event {
            crate::world::EndFightEvent::CrystalDestroyed { id, .. } => Some(*id),
            crate::world::EndFightEvent::DragonKilled { .. } => None,
        })
        .collect();
    assert_eq!(ids, vec![second, first]);
}

/// A dragon with its eight parts placed around `pos` and filed in the store.
fn dragon(world: &mut MemoryWorld, pos: Vec3) -> i32 {
    use crate::entity::mob::kinds::ender_dragon::{flight, parts};
    let id = world.add_mob("minecraft:ender_dragon", pos);
    assert!(parts::ensure(world, id));
    parts::update(
        world,
        id,
        pos,
        0.0,
        0.0,
        &flight::DragonFlightHistory::default(),
        false,
        0,
    );
    let list = match &world.context_ref().entities.get(id).unwrap().kind {
        EntityKind::Mob(mob) => mob.mob.parts.clone().unwrap(),
        _ => panic!("not a mob"),
    };
    world.context().entities.sync_parts(id, &list);
    id
}

fn dragon_health(world: &MemoryWorld, id: i32) -> f32 {
    match &world.context_ref().entities.get(id).unwrap().kind {
        EntityKind::Mob(mob) => mob.living.health,
        _ => panic!("not a mob"),
    }
}

/// The `DamageEvent` victim ids, in order.
fn damage_ids(world: &MemoryWorld) -> Vec<i32> {
    world
        .context_ref()
        .events
        .entities
        .events()
        .iter()
        .filter_map(|event| match event {
            crate::entity::events::EntityEvent::DamageEvent { id, .. } => Some(*id),
            _ => None,
        })
        .collect()
}

/// The last `DamageEvent`'s source.
fn last_source(world: &MemoryWorld) -> crate::living::damage::DamageSource {
    world
        .context_ref()
        .events
        .entities
        .events()
        .iter()
        .rev()
        .find_map(|event| match event {
            crate::entity::events::EntityEvent::DamageEvent { source, .. } => Some(source.clone()),
            _ => None,
        })
        .expect("a damage event")
}

/// Paper gives the dragon no hit of its own: each part takes one in part order, from the
/// part's distance `p` and the dragon's exposure (1 here), with `e = 1 - p / 8` and
/// `28 (e² + e) + 1`. The head (6.5 away) deals its full 7.234375, the neck (5.5) its full
/// 12.484375, the body (0.5) a quarter of 51.859375 plus one, 13.96484375; the tails and
/// wings stay below that. Inside the hurt cooldown only the excess of a larger hit lands, so
/// the loss is the largest hit, told by one `DamageEvent`.
#[test]
fn the_dragon_takes_only_its_parts_hits() {
    let mut world = seeded(3);
    let id = dragon(&mut world, C);
    explode(&mut world, params(C, 4.0, BlockInteraction::Keep));
    assert_eq!(dragon_health(&world, id), 186.035_16);
    assert_eq!(damage_ids(&world), vec![id]);
}

/// An explosion at the head with the dragon in reach (6.5 of 8): the head's hit is full
/// (head and neck are not quartered), `e = 1`: `28 × 2 + 1 = 57`, and every later part is
/// smaller.
#[test]
fn a_head_explosion_hits_the_head_fully() {
    let mut world = seeded(3);
    let id = dragon(&mut world, C);
    let head = Vec3::new(C.x, C.y, C.z - 6.5);
    explode(&mut world, params(head, 4.0, BlockInteraction::Keep));
    assert_eq!(dragon_health(&world, id), 143.0);
    // The part's hit is routed to its parent.
    assert_eq!(damage_ids(&world), vec![id]);
}

/// The reach is judged at the dragon's position alone: with the dragon 6.5 away from an
/// explosion that reaches 4, nothing happens, though the head is at its centre.
#[test]
fn a_dragon_out_of_reach_takes_nothing_at_its_head() {
    let mut world = seeded(3);
    let id = dragon(&mut world, C);
    let head = Vec3::new(C.x, C.y, C.z - 6.5);
    explode(&mut world, params(head, 2.0, BlockInteraction::Keep));
    assert_eq!(dragon_health(&world, id), 200.0);
    assert!(damage_ids(&world).is_empty());
}

/// A part far beyond the reach gets a tiny or negative amount, which the dragon's hurt
/// refuses: less than 0.01 does nothing, not even a `DamageEvent`.
#[test]
fn a_dragon_refuses_a_part_hit_under_a_hundredth() {
    let mut world = seeded(3);
    let id = dragon(&mut world, C);
    let head = world.context_ref().entities.part_ids(id)[0];
    let source = crate::living::damage::DamageSource::of("minecraft:explosion");
    for amount in [-2.28, 0.0, 0.009] {
        hurt_stored(&mut world, head, &source, amount);
    }
    assert_eq!(dragon_health(&world, id), 200.0);
    assert!(damage_ids(&world).is_empty());
    hurt_stored(&mut world, head, &source, 0.01);
    assert_eq!(damage_ids(&world), vec![id]);
}

/// The parts' amounts use the dragon's exposure, not their own: stone around the bottom of
/// the neck hides more of the neck's box than of the dragon's, and the neck's hit (the
/// largest here) is the dragon's exposure's.
#[test]
fn a_parts_hit_takes_the_dragons_exposure() {
    let mut world = seeded(3);
    let id = dragon(&mut world, C);
    fill(
        &mut world,
        BlockPos::new(7, 64, 1),
        BlockPos::new(9, 64, 4),
        s("stone"),
    );
    let centre = Vec3::new(8.5, 65.0, 8.5);
    let context = CollisionContext::empty();
    let dragon_box = world.context_ref().entities.get(id).unwrap().bounding_box();
    let neck_id = world.context_ref().entities.part_ids(id)[1];
    let neck = world.context_ref().entities.part(neck_id).unwrap();
    let seen = seen_percent(&world, centre, &dragon_box, &context);
    let neck_seen = seen_percent(&world, centre, &neck.bounds, &context);
    assert!(seen > neck_seen + 0.05, "{seen} {neck_seen}");
    let distance = neck.pos.distance_squared(centre).sqrt();
    let expected = 200.0 - damage_amount(6.0, distance, seen);
    explode(&mut world, params(centre, 6.0, BlockInteraction::Keep));
    let health = dragon_health(&world, id);
    assert!((health - expected).abs() < 1.0e-3, "{health} {expected}");
}

/// A sitting flaming dragon takes off once a quarter of its health went: the phase change
/// discards its breath cloud.
#[test]
fn sitting_explosions_force_takeoff_and_discard_the_cloud() {
    use crate::entity::mob::kinds::ender_dragon::{phases::DragonPhase, record};
    let mut world = seeded(3);
    let id = dragon(&mut world, C);
    record::set_phase(&mut world, id, DragonPhase::SittingFlaming);
    let cloud = crate::entity::cloud::spawn_dragon_breath(
        &mut world,
        C,
        None,
        5.0,
        200,
        0.0,
        crate::entity::cloud::BreathEffect {
            amplifier: 0,
            duration: 0,
        },
    )
    .expect("a breath cloud");
    record::of_mut(&mut world, id).unwrap().phases.flaming.flame = Some(cloud);
    // Four body-rule hits of 15.25 pass 50 at the fourth; each explosion is a fresh hurt.
    for round in 0..4 {
        {
            let EntityKind::Mob(mob) = &mut world.context().entities.get_mut(id).unwrap().kind
            else {
                panic!("not a mob");
            };
            mob.living.damage_cooldown = 0;
            mob.living.invulnerable_time = 0;
        }
        explode(&mut world, params(C, 4.0, BlockInteraction::Keep));
        let phase = record::of(&world, id).unwrap().phase();
        if round < 3 {
            assert_eq!(phase, DragonPhase::SittingFlaming, "round {round}");
        }
    }
    assert_eq!(
        record::of(&world, id).unwrap().phase(),
        DragonPhase::Takeoff
    );
    assert!(world.context_ref().entities.get(cloud).is_none());
}

/// A dying dragon takes nothing: its phase refuses every hurt.
#[test]
fn a_dying_dragon_takes_nothing() {
    use crate::entity::mob::kinds::ender_dragon::{phases::DragonPhase, record};
    let mut world = seeded(3);
    let id = dragon(&mut world, C);
    record::set_phase(&mut world, id, DragonPhase::Dying);
    explode(&mut world, params(C, 4.0, BlockInteraction::Keep));
    assert_eq!(dragon_health(&world, id), 200.0);
    assert!(damage_ids(&world).is_empty());
}

/// A bed's explosion (the `bad_respawn_point` source without an entity) hurts the dragon and
/// names no killer; a respawn anchor's is the same rule.
#[test]
fn a_bed_hurts_the_dragon_without_a_killer() {
    let mut world = seeded(3);
    let id = dragon(&mut world, C);
    crate::blocks::respawn_anchor::bad_respawn_point_explosion(
        &mut world,
        plank_types::BlockPos::new(8, 63, 8),
    );
    assert!((dragon_health(&world, id) - 176.759_28).abs() < 1.0e-4);
    let source = last_source(&world);
    assert_eq!(source.kind, "minecraft:bad_respawn_point");
    assert_eq!(source.causing, None);
}

/// A crystal destroyed by a player explodes with the player as its cause: the dragon's hurt
/// names that player.
#[test]
fn a_crystals_explosion_names_the_player() {
    let mut world = seeded(3);
    let id = dragon(&mut world, Vec3::new(C.x + 4.0, C.y, C.z));
    let crystal = end_crystal(&mut world, C, 11);
    let mut source = crate::living::damage::DamageSource::of("minecraft:player_attack");
    source.causing = Some(EntityRef::Player(900));
    crate::entity::static_entity::hurt(&mut world, crystal, &source);
    assert!((dragon_health(&world, id) - 172.918_12).abs() < 1.0e-4);
    let source = last_source(&world);
    assert_eq!(source.kind, "minecraft:player_explosion");
    assert_eq!(source.causing, Some(EntityRef::Player(900)));
}

/// A TNT explosion names its owner as the cause (its indirect source is the owner).
#[test]
fn a_tnt_explosion_names_its_owner() {
    let mut world = seeded(3);
    let id = dragon(&mut world, C);
    let owner = tnt::Owner {
        entity: EntityRef::Player(900),
        uuid: Some(77),
    };
    let tnt_id = {
        let mut entity = tnt::new_entity(&mut world, C, Some(owner));
        entity.base.motion = Vec3::ZERO;
        crate::entity::add_fresh_entity(&mut world, entity)
    };
    let mut explosion = params(C, 4.0, BlockInteraction::Keep);
    explosion.source = Some(EntityRef::Stored(tnt_id));
    explode(&mut world, explosion);
    assert!(dragon_health(&world, id) < 200.0);
    let source = last_source(&world);
    assert_eq!(source.kind, "minecraft:player_explosion");
    assert_eq!(source.causing, Some(EntityRef::Player(900)));
}

/// A wind charge's burst does no entity damage (its calculator says so).
#[test]
fn a_wind_charge_does_not_hurt_the_dragon() {
    let mut world = seeded(3);
    let id = dragon(&mut world, C);
    explode(&mut world, ExplosionParams::wind_charge(C, None));
    assert_eq!(dragon_health(&world, id), 200.0);
    assert!(damage_ids(&world).is_empty());
}

// =============================================================================================
// The 26.4 push rules (`isPushedByExplosions`, the impulse packet, `canSimulateMovement`)
// =============================================================================================

/// Runs `scenario` in both versions.
fn both_versions(mut scenario: impl FnMut(plank_data::GameVersion)) {
    for version in plank_data::game_version::ALL {
        plank_data::game_data::with_version(version, || scenario(version));
    }
}

fn is_26_4(version: plank_data::GameVersion) -> bool {
    version == plank_data::GameVersion::V26_4
}

/// The base motion of the stored entity `id`.
fn stored_motion(world: &MemoryWorld, id: i32) -> Vec3 {
    world.context_ref().entities.get(id).unwrap().base.motion
}

/// The push of the `add_entity_motion` records of `victim` in `outcome`, if any.
fn recorded_motion(outcome: &ExplosionOutcome, victim: i32) -> Option<(i32, Vec3)> {
    outcome
        .motions
        .iter()
        .find(|(pushed, _, _)| *pushed == victim)
        .map(|&(_, controller, push)| (controller, push))
}

/// A mob at `feet` that survives a radius-4 blast (the push is read off its motion).
fn durable_mob(world: &mut MemoryWorld, name: &str, feet: Vec3) -> i32 {
    let id = world.add_mob(name, feet);
    if let Some(crate::entity::Entity {
        kind: EntityKind::Mob(mob),
        ..
    }) = world.context().entities.get_mut(id)
    {
        mob.living.health = 1000.0;
    }
    id
}

/// Puts a saddle on the mob `id`.
fn saddle(world: &mut MemoryWorld, id: i32) {
    use plank_items::components::equippable::EquipmentSlot;
    if let Some(crate::entity::Entity {
        kind: EntityKind::Mob(mob),
        ..
    }) = world.context().entities.get_mut(id)
    {
        mob.mob.equipment.set(
            EquipmentSlot::Saddle,
            ItemStack::of(ItemId::from_name("minecraft:saddle").unwrap(), 1),
        );
    }
}

/// Seats the player `player` on the stored `vehicle` (both sides of the link).
fn seat(world: &mut MemoryWorld, player: i32, vehicle: i32) {
    let mut facts = PlayerFacts::standing(player, Vec3::new(C.x + 3.0, C.y, C.z));
    facts.vehicle = Some(vehicle);
    world.add_player(facts);
    world
        .context()
        .entities
        .get_mut(vehicle)
        .unwrap()
        .base
        .passenger_ids
        .push(player);
}

/// 26.3 pushes a player on foot and records its knockback in `explode`; 26.4 keeps the push
/// (a player can simulate its movement on the server) and sends it as `add_entity_motion`
/// instead of the explode field.
#[test]
fn player_on_foot_is_pushed_in_both_versions() {
    both_versions(|version| {
        let mut world = seeded(5);
        let feet = Vec3::new(C.x + 3.0, C.y, C.z);
        world.add_player(PlayerFacts::standing(900, feet));
        let outcome = explode(&mut world, params(C, 4.0, BlockInteraction::Keep));
        let events = world.context().events.entities.take();
        let (push, hurt) = player_events(&events, 900);
        assert!(hurt);
        let push = push.unwrap();
        assert_ne!(push, Vec3::ZERO);
        if is_26_4(version) {
            assert_eq!(recorded_motion(&outcome, 900), Some((900, push)));
            assert!(outcome.knockback.is_empty(), "{:?}", outcome.knockback);
        } else {
            assert!(outcome.motions.is_empty());
            assert_eq!(outcome.knockback, vec![(900, push)]);
        }
    });
}

/// A player riding a horse: 26.3 pushes both the horse and the player; 26.4 sends the
/// horse's impulse to the player riding it and does not simulate the horse's push (the
/// rider's client does), and the player itself is a passenger, so it is not pushed.
#[test]
fn player_on_horse_gets_the_motion_but_the_horse_is_not_pushed_in_26_4() {
    both_versions(|version| {
        let mut world = seeded(5);
        let feet = Vec3::new(C.x + 3.0, C.y, C.z);
        let horse = durable_mob(&mut world, "minecraft:horse", feet);
        saddle(&mut world, horse);
        seat(&mut world, 900, horse);
        let outcome = explode(&mut world, params(C, 4.0, BlockInteraction::Keep));
        let events = world.context().events.entities.take();
        let (push, hurt) = player_events(&events, 900);
        assert!(hurt);
        if is_26_4(version) {
            assert_eq!(push, None, "the player rides, so it is not pushed");
            let (controller, motion) = recorded_motion(&outcome, horse).unwrap();
            assert_eq!(controller, 900);
            assert_ne!(motion, Vec3::ZERO);
            assert_eq!(stored_motion(&world, horse), Vec3::ZERO);
        } else {
            assert_ne!(push.unwrap(), Vec3::ZERO);
            assert_ne!(stored_motion(&world, horse), Vec3::ZERO);
            assert_eq!(outcome.knockback.len(), 1);
        }
    });
}

/// A player on an UNSADDLED horse: the horse's override does not answer the player, so 26.4
/// pushes the horse on the server like any mob and records no impulse for the rider; 26.3
/// pushes it too.
#[test]
fn unsaddled_horse_is_pushed_on_the_server_in_26_4() {
    both_versions(|version| {
        let mut world = seeded(5);
        let feet = Vec3::new(C.x + 3.0, C.y, C.z);
        let horse = durable_mob(&mut world, "minecraft:horse", feet);
        seat(&mut world, 900, horse);
        let outcome = explode(&mut world, params(C, 4.0, BlockInteraction::Keep));
        assert_ne!(stored_motion(&world, horse), Vec3::ZERO);
        if is_26_4(version) {
            assert!(outcome.motions.is_empty(), "{:?}", outcome.motions);
        }
    });
}

/// A player in a boat: the boat's impulse goes to the player in 26.4 and the boat is not
/// pushed on the server; 26.3 pushes both.
#[test]
fn player_in_boat_gets_the_motion_but_the_boat_is_not_pushed_in_26_4() {
    use crate::entity::vehicle::{BoatWood, VehicleKind};
    both_versions(|version| {
        let mut world = seeded(5);
        // Near the rim: the blast damages the boat (× 10) but does not destroy it (40).
        let feet = Vec3::new(C.x + 7.5, C.y, C.z);
        let boat = VehicleKind::Boat {
            wood: BoatWood::Oak,
            chest: false,
        }
        .spawn(&mut world, feet, 0.0)
        .unwrap();
        let mut facts = PlayerFacts::standing(900, feet);
        facts.vehicle = Some(boat);
        world.add_player(facts);
        world
            .context()
            .entities
            .get_mut(boat)
            .unwrap()
            .base
            .passenger_ids
            .push(900);
        let outcome = explode(&mut world, params(C, 4.0, BlockInteraction::Keep));
        let events = world.context().events.entities.take();
        let (push, hurt) = player_events(&events, 900);
        assert!(hurt);
        if is_26_4(version) {
            assert_eq!(push, None);
            assert_eq!(recorded_motion(&outcome, boat).map(|(c, _)| c), Some(900));
            assert_eq!(stored_motion(&world, boat), Vec3::ZERO);
        } else {
            assert_ne!(push.unwrap(), Vec3::ZERO);
            assert_ne!(stored_motion(&world, boat), Vec3::ZERO);
        }
    });
}

/// A creative player flying (and a spectator) is not pushed in 26.4: no motion, no push.
/// 26.3 pushes the flier (but records no knockback); a spectator is no victim at all.
#[test]
fn creative_flier_and_spectator_are_not_pushed_in_26_4() {
    both_versions(|version| {
        let mut world = seeded(5);
        let feet = Vec3::new(C.x + 3.0, C.y, C.z);
        let mut facts = PlayerFacts::standing(900, feet);
        facts.game_mode = plank_types::GameMode::Creative;
        facts.creative_flying = true;
        world.add_player(facts);
        let outcome = explode(&mut world, params(C, 4.0, BlockInteraction::Keep));
        let events = world.context().events.entities.take();
        let (push, _) = player_events(&events, 900);
        if is_26_4(version) {
            assert_eq!(push, None);
            assert!(outcome.motions.is_empty());
        } else {
            assert_ne!(push.unwrap(), Vec3::ZERO);
            assert!(outcome.knockback.is_empty());
        }
        // `onExplosionHit` still runs for the flier.
        assert_eq!(outcome.hit_players.len(), 1);

        let mut world = seeded(5);
        let mut facts = PlayerFacts::standing(900, feet);
        facts.spectator = true;
        world.add_player(facts);
        let outcome = explode(&mut world, params(C, 4.0, BlockInteraction::Keep));
        assert!(outcome.hit_players.is_empty());
        assert_eq!(
            player_events(&world.context().events.entities.take(), 900),
            (None, false)
        );
    });
}

/// A mob riding a mob: 26.3 pushes both; 26.4 pushes the vehicle (its rider is a mob, so no
/// impulse packet) and not the passenger.
#[test]
fn mob_on_mob_pushes_are_split_in_26_4() {
    both_versions(|version| {
        let mut world = seeded(5);
        let feet = Vec3::new(C.x + 3.0, C.y, C.z);
        let chicken = durable_mob(&mut world, "minecraft:chicken", feet);
        let zombie = durable_mob(&mut world, "minecraft:zombie", feet);
        world
            .context()
            .entities
            .get_mut(chicken)
            .unwrap()
            .base
            .passenger_ids
            .push(zombie);
        world
            .context()
            .entities
            .get_mut(zombie)
            .unwrap()
            .base
            .vehicle = Some(chicken);
        let outcome = explode(&mut world, params(C, 4.0, BlockInteraction::Keep));
        if is_26_4(version) {
            assert!(outcome.motions.is_empty(), "{:?}", outcome.motions);
            assert_ne!(stored_motion(&world, chicken), Vec3::ZERO);
            assert_eq!(stored_motion(&world, zombie), Vec3::ZERO);
        } else {
            assert_ne!(stored_motion(&world, chicken), Vec3::ZERO);
            assert_ne!(stored_motion(&world, zombie), Vec3::ZERO);
        }
    });
}

/// `spawnAfterBreak` of an explosion: a player-caused blast pops ore experience
/// (diamond ore: 3 to 7 each), a sourceless one does not.
#[test]
fn explosion_pops_ore_experience_only_when_a_player_caused_it() {
    for caused in [true, false] {
        let mut world = seeded(11);
        fill(
            &mut world,
            BlockPos::new(7, 63, 7),
            BlockPos::new(9, 65, 9),
            s("diamond_ore"),
        );
        world.add_player(PlayerFacts::standing(900, Vec3::new(8.5, 70.0, 8.5)));
        let mut blast = params(C, 4.0, BlockInteraction::Destroy);
        if caused {
            blast.source = Some(crate::entity::EntityRef::Player(900));
        }
        explode(&mut world, blast);
        let total: i32 = world
            .context_ref()
            .events
            .events()
            .iter()
            .map(|event| match event {
                WorldEvent::AwardExperience { amount, .. } => *amount,
                _ => 0,
            })
            .sum();
        if caused {
            assert!(total > 0, "a player-caused blast pops ore experience");
        } else {
            assert_eq!(total, 0, "a sourceless blast pops none");
        }
    }
}

/// `spawnAfterBreak` of an explosion: an infested block blown up wakes its silverfish.
#[test]
fn explosion_wakes_the_silverfish_in_an_infested_block() {
    let mut world = seeded(11);
    world.put(BlockPos::new(8, 64, 8), s("infested_stone"));
    explode(&mut world, params(C, 2.0, BlockInteraction::Destroy));
    let silverfish = world.context_ref().entities.iter().filter(|entity| {
        matches!(&entity.kind, crate::entity::EntityKind::Mob(mob)
            if matches!(mob.species, crate::entity::mob::species::Species::Silverfish(_)))
    });
    assert_eq!(
        silverfish.count(),
        1,
        "the infested stone wakes one silverfish"
    );
}

/// `ServerExplosion.hurtEntities`: a victim's `explosion_knockback_resistance`
/// scales the push by `(1 − resistance)`.
#[test]
fn explosion_push_scales_by_knockback_resistance() {
    let run = |resistance: f64| {
        let mut world = seeded(11);
        world.add_player(PlayerFacts::standing(900, Vec3::new(8.5, 70.0, 8.5)));
        let zombie = world.add_mob("minecraft:zombie", Vec3::new(10.5, 64.5, 8.5));
        if resistance > 0.0 {
            let entity = world.context().entities.get_mut(zombie).unwrap();
            let crate::entity::EntityKind::Mob(mob) = &mut entity.kind else {
                panic!("a zombie");
            };
            mob.living.attributes.add_modifier(
                "minecraft:explosion_knockback_resistance",
                crate::attribute::AttributeModifier::new(
                    "minecraft:test",
                    resistance,
                    crate::attribute::Operation::AddValue,
                ),
                true,
            );
        }
        explode(&mut world, params(C, 4.0, BlockInteraction::Keep));
        let m = motion(&world, zombie);
        (m.x * m.x + m.y * m.y + m.z * m.z).sqrt()
    };
    let plain = run(0.0);
    let resisted = run(0.6);
    assert!(plain > 0.0);
    assert!(
        (resisted - plain * 0.4).abs() < 1e-9,
        "plain {plain}, resisted {resisted}"
    );
}

/// Blast Protection: a player's `explosion_knockback_resistance` scales the recorded
/// push (and the `PlayerPush`) by `(1 − resistance)`, in both versions' shapes.
#[test]
fn player_blast_protection_scales_the_push() {
    both_versions(|_version| {
        let run = |resistance: f64| {
            let mut world = seeded(11);
            let mut facts = PlayerFacts::standing(900, Vec3::new(10.5, 64.0, 8.5));
            facts.explosion_knockback_resistance = resistance;
            world.add_player(facts);
            explode(&mut world, params(C, 4.0, BlockInteraction::Keep));
            let events = world.context().events.entities.take();
            let (push, _) = player_events(&events, 900);
            let m = push.unwrap();
            (m.x * m.x + m.y * m.y + m.z * m.z).sqrt()
        };
        let plain = run(0.0);
        let resisted = run(0.6);
        assert!(plain > 0.0);
        assert!(
            (resisted - plain * 0.4).abs() < 1e-9,
            "plain {plain}, resisted {resisted}"
        );
    });
}

/// A player 70 blocks from a radius-40 blast is a victim (within 2r) but outside the 64
/// blocks of the `explode` packet: 26.4 still records its impulse, 26.3 still pushes it.
#[test]
fn far_player_is_in_reach_but_out_of_the_explode_packet() {
    both_versions(|version| {
        let mut world = seeded(5);
        let feet = Vec3::new(C.x + 70.0, C.y, C.z);
        world.add_player(PlayerFacts::standing(900, feet));
        let outcome = explode(&mut world, params(C, 40.0, BlockInteraction::Keep));
        let events = world.context().events.entities.take();
        let (push, hurt) = player_events(&events, 900);
        assert!(hurt);
        assert!(feet.distance_squared(C).sqrt() > 64.0);
        if is_26_4(version) {
            assert_eq!(recorded_motion(&outcome, 900).map(|(c, _)| c), Some(900));
        } else {
            assert_ne!(push.unwrap(), Vec3::ZERO);
        }
    });
}

/// An explosion leaves a container holding a stack Plank cannot decode.
#[test]
fn an_explosion_leaves_a_container_with_an_undecodable_stack() {
    plank_mojang::testing::install_registries().expect("official server jar");
    let at = BlockPos::new(2, 64, 0);
    let after = |id: &str| {
        let mut world = seeded(1);
        world.set_block_default(at, s("chest"), crate::world::flags::UpdateFlags::ALL);
        let item = plank_nbt::Compound::new()
            .with("id", id)
            .with("count", 1)
            .with("Slot", 0i8);
        let entity = world.block_entity_mut(at).unwrap();
        entity.nbt.insert(
            "Items",
            plank_nbt::Tag::List(vec![plank_nbt::Tag::Compound(item)]),
        );
        let center = Vec3::new(0.5, 64.5, 0.5);
        explode(&mut world, params(center, 4.0, BlockInteraction::Destroy));
        world.state(at)
    };
    assert_eq!(
        after("minecraft:stone"),
        0,
        "the control chest is destroyed"
    );
    assert_eq!(after("mymod:thing"), s("chest"));
}

/// A bee nest with two bees inside, a bee beside it and a player a few blocks off.
fn hive_world() -> (MemoryWorld, BlockPos) {
    let mut world = seeded(9);
    let pos = BlockPos::new(8, 64, 8);
    world.set_block_default(pos, s("bee_nest"), crate::world::flags::UpdateFlags::ALL);
    crate::block_entity::ensure(&mut world, pos);
    {
        let live = world.context().block_entities.get_mut(pos).unwrap();
        let crate::block_entity::LiveState::Beehive(hive) = &mut live.state else {
            panic!("a beehive live state");
        };
        hive.stored = (0..2)
            .map(|_| crate::block_entity::beehive::Occupant {
                entity_data: plank_nbt::Compound::new().with("id", "minecraft:bee"),
                ticks_in_hive: 0,
                min_ticks_in_hive: 600,
                exit_tick_counter: 0,
            })
            .collect();
    }
    crate::block_entity::write_through(&mut world, pos);
    world.add_player(PlayerFacts::standing(900, Vec3::new(8.5, 64.0, 15.5)));
    world.add_mob("minecraft:bee", Vec3::new(14.5, 64.0, 8.5));
    (world, pos)
}

fn bee_targets(world: &MemoryWorld) -> Vec<Option<EntityRef>> {
    world
        .context_ref()
        .entities
        .iter()
        .filter_map(|entity| match &entity.kind {
            EntityKind::Mob(mob) if crate::entity::mob::kinds::bee::is_bee(&mob.species) => {
                Some(mob.mob.target)
            }
            _ => None,
        })
        .collect()
}

/// `BeehiveBlock.onExplosionHit`: every explosion that reaches a hive angers the bees around
/// it, a wind charge's too; the bees inside come out only when the drops are those of TNT,
/// a creeper, a wither or a wither skull.
#[test]
fn explosions_anger_bees_and_some_release_them() {
    const BESIDE: Vec3 = Vec3::new(8.5, 64.5, 9.5);
    let angry = Some(EntityRef::Player(900));

    let (mut world, pos) = hive_world();
    explode(&mut world, ExplosionParams::wind_charge(BESIDE, None));
    assert_eq!(
        world.state(pos),
        s("bee_nest"),
        "a wind charge breaks nothing"
    );
    assert_eq!(bee_targets(&world), [angry]);

    for (source, bees) in [
        (None, 1),
        (Some("minecraft:cow"), 1),
        (Some("minecraft:creeper"), 3),
        (Some("minecraft:wither"), 3),
        (Some("minecraft:tnt"), 3),
    ] {
        let (mut world, pos) = hive_world();
        let mut blast = params(BESIDE, 2.0, BlockInteraction::Destroy);
        blast.source = source.map(|name| {
            let far = Vec3::new(8.5, 64.0, 40.5);
            let id = if name == "minecraft:tnt" {
                let tnt = tnt::new_entity(&mut world, far, None);
                crate::entity::add_fresh_entity(&mut world, tnt)
            } else {
                world.add_mob(name, far)
            };
            EntityRef::Stored(id)
        });
        explode(&mut world, blast);
        assert_eq!(world.state(pos), 0, "{source:?}: the nest broke");
        assert_eq!(bee_targets(&world), vec![angry; bees], "{source:?}");
    }
}

/// An explosion takes a whole turtle egg clutch: only a player's break leaves eggs behind.
#[test]
fn an_explosion_takes_the_whole_egg_clutch() {
    let mut world = seeded(4);
    let pos = BlockPos::new(8, 64, 8);
    let eggs = crate::blocks::families::state::with_int(s("turtle_egg"), "eggs", 4);
    world.put(pos, eggs);
    explode(
        &mut world,
        params(Vec3::new(8.5, 64.5, 9.5), 2.0, BlockInteraction::Destroy),
    );
    assert_eq!(world.state(pos), 0);
}

// `ignoreExplosion` of block-attached entities and of vehicles.

fn attached(world: &mut MemoryWorld, id: &str, at: BlockPos) -> i32 {
    plank_mojang::testing::install_registries().expect("official server jar");
    let pos = [at.x, at.y, at.z].map(|v| plank_nbt::Tag::Double(f64::from(v) + 0.5));
    let raw = plank_nbt::Compound::new()
        .with("id", format!("minecraft:{id}").as_str())
        .with("Pos", plank_nbt::Tag::List(pos.to_vec()))
        .with(
            "block_pos",
            plank_nbt::Tag::IntArray(vec![at.x, at.y, at.z]),
        );
    crate::entity::static_entity::place::spawn(world, raw).expect("a static entity")
}

fn exists(world: &MemoryWorld, id: i32) -> bool {
    world
        .context_ref()
        .entities
        .get(id)
        .is_some_and(|entity| entity.base.is_alive())
}

/// The kind of direct source and whether it is in water.
#[derive(Debug, Clone, Copy)]
enum Source {
    Tnt { wet: bool },
    Cart { wet: bool },
    Player { wet: bool },
}

fn source(world: &mut MemoryWorld, kind: Source) -> EntityRef {
    let cell = BlockPos::new(8, 64, 8);
    match kind {
        Source::Tnt { wet } => {
            let id = tnt::prime(world, cell, None).unwrap();
            // Primed TNT keeps what its last tick found.
            world
                .context()
                .entities
                .get_mut(id)
                .unwrap()
                .base
                .physics
                .in_water = wet;
            EntityRef::Stored(id)
        }
        Source::Cart { wet } => {
            if wet {
                world.put(cell, s("water"));
            }
            let id = crate::entity::vehicle::minecart::spawn(
                world,
                crate::entity::vehicle::record::MinecartKind::Tnt,
                C,
                Vec3::ZERO,
            )
            .unwrap();
            EntityRef::Stored(id)
        }
        Source::Player { wet } => {
            if wet {
                world.put(cell, s("water"));
            }
            world.add_player(PlayerFacts::standing(900, C));
            EntityRef::Player(900)
        }
    }
}

#[test]
fn a_wet_direct_source_is_ignored_by_block_attached_entities() {
    both_versions(|_| {
        for make in [
            |wet| Source::Tnt { wet },
            |wet| Source::Cart { wet },
            |wet| Source::Player { wet },
        ] {
            for wet in [false, true] {
                for name in ["item_frame", "glow_item_frame", "painting", "leash_knot"] {
                    let mut world = seeded(3);
                    let hung = attached(&mut world, name, BlockPos::new(10, 64, 8));
                    let stand = attached(&mut world, "armor_stand", BlockPos::new(6, 64, 8));
                    let kind = make(wet);
                    let mut blast = params(C, 4.0, BlockInteraction::Keep);
                    blast.source = Some(source(&mut world, kind));
                    explode(&mut world, blast);
                    // The rule is theirs alone: the stand breaks either way.
                    assert!(!exists(&world, stand), "{kind:?}");
                    assert_eq!(exists(&world, hung), wet, "{name} {kind:?}");
                }
            }
        }
    });
}

/// Who stands behind an explosion that reaches a boat and a minecart.
#[derive(Debug, Clone, Copy)]
enum Cause {
    Creeper,
    Player,
    Nobody,
    TntOfAMob,
    ChargeOf(bool),
    FireballOfAMob,
}

fn blast_of(world: &mut MemoryWorld, cause: Cause) -> ExplosionParams {
    let mut blast = params(C, 3.0, BlockInteraction::Keep);
    let behind = Vec3::new(C.x, C.y + 20.0, C.z);
    let mob = |world: &mut MemoryWorld| durable_mob(world, "minecraft:breeze", behind);
    blast.source = match cause {
        Cause::Creeper => Some(EntityRef::Stored(durable_mob(
            world,
            "minecraft:creeper",
            C,
        ))),
        Cause::Player => {
            world.add_player(PlayerFacts::standing(900, behind));
            Some(EntityRef::Player(900))
        }
        Cause::Nobody => None,
        Cause::TntOfAMob => {
            let owner = EntityRef::Stored(mob(world));
            tnt::prime(world, BlockPos::new(8, 64, 8), Some(owner)).map(EntityRef::Stored)
        }
        Cause::ChargeOf(by_mob) => {
            let owner = by_mob.then(|| {
                let id = mob(world);
                world.context_ref().entities.get(id).unwrap().base.uuid
            });
            Some(EntityRef::Stored(charge(world, owner)))
        }
        Cause::FireballOfAMob => {
            // The caller resolved the owner, as a large fireball does.
            blast.indirect_source = Some(EntityRef::Stored(mob(world)));
            Some(EntityRef::Stored(charge(world, None)))
        }
    };
    blast
}

fn charge(world: &mut MemoryWorld, owner: Option<u128>) -> i32 {
    let mut projectile =
        crate::entity::projectile::Projectile::for_type("minecraft:breeze_wind_charge")
            .expect("a wind charge");
    projectile.common.owner = owner;
    let id = world.context().entity_ids.next();
    let type_id = crate::entity::types::type_id("minecraft:breeze_wind_charge").unwrap();
    let base = crate::entity::EntityBase::new(
        id,
        u128::from(id.cast_unsigned()) + 7_000,
        type_id,
        C,
        0.3,
        0.3,
    );
    world.context().entities.add(crate::entity::Entity {
        base,
        kind: EntityKind::Projectile(Box::new(projectile)),
    });
    id
}

#[test]
fn vehicles_ignore_a_mobs_explosion_without_mob_griefing() {
    use crate::entity::vehicle::{BoatWood, VehicleKind, record::MinecartKind};
    let cases = [
        (Cause::Creeper, true),
        (Cause::TntOfAMob, true),
        (Cause::ChargeOf(true), true),
        (Cause::FireballOfAMob, true),
        (Cause::Player, false),
        (Cause::Nobody, false),
        (Cause::ChargeOf(false), false),
    ];
    both_versions(|_| {
        for (cause, from_a_mob) in cases {
            for griefing in [true, false] {
                let mut world = seeded(3);
                world.context().rules.mob_griefing = griefing;
                let boat = VehicleKind::Boat {
                    wood: BoatWood::Oak,
                    chest: false,
                }
                .spawn(&mut world, Vec3::new(C.x + 5.5, C.y, C.z), 0.0)
                .unwrap();
                let cart = crate::entity::vehicle::minecart::spawn(
                    &mut world,
                    MinecartKind::Rideable,
                    Vec3::new(C.x - 5.5, C.y, C.z),
                    Vec3::ZERO,
                )
                .unwrap();
                let blast = blast_of(&mut world, cause);
                explode(&mut world, blast);
                let ignored = from_a_mob && !griefing;
                for id in [boat, cart] {
                    assert_eq!(
                        stored_motion(&world, id) == Vec3::ZERO,
                        ignored,
                        "{cause:?}, mob griefing {griefing}, vehicle {id}"
                    );
                }
            }
        }
    });
}

/// Whether the blast on a moving head lists the blast-proof block behind it, which no ray
/// reaches on its own account.
fn takes_the_base(open: bool) -> bool {
    use crate::piston::moving::{self, MovingPiston};
    let mut world = seeded(7);
    let settings = &mut world.context().environment.unsupported;
    settings.allow_headless_pistons = open;
    let (head, base) = (BlockPos::new(8, 65, 8), BlockPos::new(7, 65, 8));
    world.put(head, crate::piston::moving_state(Direction::East, false));
    world.put(base, s("obsidian"));
    let carried = crate::piston::head_state(Direction::East, false);
    moving::create(
        &mut world,
        head,
        MovingPiston::new(carried, Direction::East, true, true),
    );
    calculate_positions(&mut world, &params(C, 4.0, BlockInteraction::Destroy)).contains(&base)
}

#[test]
fn a_blast_on_a_moving_head_takes_the_base() {
    assert!(takes_the_base(false));
}

#[test]
fn open_headless_pistons_leave_the_base() {
    assert!(!takes_the_base(true));
}
