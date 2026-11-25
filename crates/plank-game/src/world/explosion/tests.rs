//! Explosions (M10 design D19, D20, S2) on [`MemoryWorld`]: the rays and their losses, fluids,
//! Paper's filters and list, exposure, damage, knockback, the collectors, decaying loot, fire
//! and seeded crater statistics.

use plank_data::blocks::{block, default_state};
use plank_items::{ItemId, ItemStack};

use super::*;
use crate::entity::item::SpawnSpec;
use crate::entity::{EntityRef, tnt};
use crate::loot::random::LegacyRandom;
use crate::world::PlayerFacts;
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
    // In open air every visited position is listed (air included), within reach: at most
    // 4 × 1.3 of power, 0.225 per 0.3 step.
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
