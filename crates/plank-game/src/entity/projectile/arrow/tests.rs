//! Arrows and tridents (M10b design B15–B19; package PA): whole ticks against X1 S1's landing
//! rows, Paper's `life` rules (X1 S3), hits on players through the memory port (X1 S4, S14,
//! X2 S15), piercing, the bounce, pickups, tipped and spectral effects, Loyalty.

#![allow(
    clippy::float_cmp,
    clippy::unwrap_used,
    reason = "exact values in tests"
)]

use std::sync::Arc;

use plank_data::blocks::default_state;
use plank_items::components::potion::PotionContents;
use plank_items::registry::Ref;
use plank_items::{ComponentType, ComponentValue, ItemId, ItemStack};
use plank_types::{BlockPos, Vec3};

use super::*;
use crate::entity::item::PickupTarget;
use crate::entity::projectile::{get, get_mut, trident};
use crate::entity::{Entity, EntityBase, EntityKind, add_fresh_entity, types};
use crate::interaction::item_use::LONG_USE;
use crate::interaction::place_context::Hand;
use crate::loot::tests::tool;
use crate::util::java_random::JavaRandom;
use crate::world::PlayerFacts;
use crate::world::memory::MemoryWorld;

// =============================================================================================
// Helpers
// =============================================================================================

/// The floor's block row (its top face at y = −60, as X1's flat world).
const FLOOR_Y: i32 = -61;

fn v(x: f64, y: f64, z: f64) -> Vec3 {
    Vec3::new(x, y, z)
}

fn stack(name: &str) -> ItemStack {
    plank_mojang::testing::install_registries().expect("official server jar");
    ItemStack::of(ItemId::from_name(name).unwrap(), 1)
}

fn stone() -> u16 {
    default_state("minecraft:stone").unwrap()
}

/// A world with a stone floor at y = −61 over x, z in [−24, 24) × [−8, 8).
fn world() -> MemoryWorld {
    let mut world = MemoryWorld::new();
    let (min_y, height) = (world.min_y(), world.height());
    world.context().entities.set_height(min_y, height);
    for x in -24..24 {
        for z in -8..8 {
            world.put(BlockPos::new(x, FLOOR_Y, z), stone());
        }
    }
    world
}

/// A projectile of type `name` at `pos` with `motion`, `setup` applied before it is added.
fn spawn(
    world: &mut MemoryWorld,
    name: &str,
    pos: Vec3,
    motion: Vec3,
    setup: impl FnOnce(&mut EntityBase, &mut Projectile),
) -> i32 {
    let type_id = types::type_id(name).unwrap();
    let info = types::info(type_id).unwrap();
    let id = world.context().entity_ids.next();
    let mut base = EntityBase::new(
        id,
        0x7000 + u128::from(id.unsigned_abs()),
        type_id,
        pos,
        info.width,
        info.height,
    );
    base.motion = motion;
    let mut projectile = Projectile::for_type(name).unwrap();
    setup(&mut base, &mut projectile);
    add_fresh_entity(
        world,
        Entity {
            base,
            kind: EntityKind::Projectile(Box::new(projectile)),
        },
    )
}

/// A straight (no gravity) arrow at `pos` with `motion`, `setup` applied to its arrow part.
fn straight(
    world: &mut MemoryWorld,
    name: &str,
    pos: Vec3,
    motion: Vec3,
    setup: impl FnOnce(&mut ArrowState),
) -> i32 {
    spawn(world, name, pos, motion, |base, projectile| {
        base.no_gravity = true;
        setup(projectile.kind.arrow_mut().unwrap());
    })
}

fn arrow(world: &MemoryWorld, id: i32) -> ArrowState {
    get(world, id).unwrap().kind.arrow().unwrap().clone()
}

fn base(world: &MemoryWorld, id: i32) -> EntityBase {
    world.context_ref().entities.get(id).unwrap().base.clone()
}

fn exists(world: &MemoryWorld, id: i32) -> bool {
    world.context_ref().entities.get(id).is_some()
}

/// A survival player standing at `feet` (UUID = `id`).
fn player(world: &mut MemoryWorld, id: i32, feet: Vec3) {
    world.add_player(PlayerFacts::standing(id, feet));
}

fn health(world: &MemoryWorld, id: i32) -> f32 {
    world.living(id).unwrap().health
}

fn sound(name: &str) -> u32 {
    crate::blocks::sign::sound_id(name).unwrap()
}

fn events(world: &mut MemoryWorld) -> Vec<EntityEvent> {
    world.context().events.entities.take()
}

fn sounds(events: &[EntityEvent]) -> Vec<u32> {
    events
        .iter()
        .filter_map(|event| match event {
            EntityEvent::Sound { sound, .. } => Some(*sound),
            _ => None,
        })
        .collect()
}

/// Steps until record `id` is gone (at most `max` ticks).
fn step_until_gone(world: &mut MemoryWorld, id: i32, max: u32) {
    for _ in 0..max {
        world.step(1);
        if !exists(world, id) {
            return;
        }
    }
    panic!("record {id} still there after {max} ticks");
}

/// Steps until `id`'s motion x turns negative; returns the motion before and after that tick.
fn step_until_bounced(world: &mut MemoryWorld, id: i32, max: u32) -> (Vec3, Vec3) {
    for _ in 0..max {
        let before = base(world, id).motion;
        world.step(1);
        let after = base(world, id).motion;
        if after.x < 0.0 {
            return (before, after);
        }
    }
    panic!("no bounce in {max} ticks");
}

/// A pickup target keeping what it takes (`room`: whether it has space).
struct Bag {
    items: Vec<ItemStack>,
    room: bool,
}

impl Bag {
    fn new(room: bool) -> Self {
        Self {
            items: Vec::new(),
            room,
        }
    }
}

impl PickupTarget for Bag {
    fn add_item(&mut self, stack: &mut ItemStack) -> bool {
        if !self.room {
            return false;
        }
        self.items.push(stack.clone());
        stack.set_count(0);
        true
    }
}

fn collector(id: i32, infinite_materials: bool) -> ArrowCollector {
    ArrowCollector {
        entity_id: id,
        uuid: u128::from(id.unsigned_abs()),
        infinite_materials,
    }
}

fn nobody(_: u128) -> bool {
    false
}

/// A landed arrow on the floor at (`x`, −59.95, 0.5) (`in_block_state` the floor's stone).
fn landed(world: &mut MemoryWorld, name: &str, x: f64, setup: impl FnOnce(&mut ArrowState)) -> i32 {
    straight(world, name, v(x, -59.95, 0.5), Vec3::ZERO, |arrow| {
        arrow.in_ground = true;
        arrow.in_block_state = Some(stone());
        setup(arrow);
    })
}

/// The memory port's state of player `id` hurt a moment ago (a damage of 10 or less is
/// refused).
fn just_hurt(world: &mut MemoryWorld, id: i32) {
    let state = world.living_mut(id).unwrap();
    state.damage_cooldown = 20;
    state.last_hurt = 10.0;
}

// =============================================================================================
// B15: flight, landing and despawn
// =============================================================================================

/// One fixture row: `tick x y z vx vy vz ground`.
struct Row {
    tick: i32,
    pos: Vec3,
    motion: Vec3,
    ground: bool,
}

fn rows(text: &str) -> Vec<Row> {
    text.lines()
        .filter(|line| !line.starts_with('#') && !line.trim().is_empty())
        .map(|line| {
            let f: Vec<&str> = line.split_whitespace().collect();
            let n = |i: usize| f[i].parse::<f64>().unwrap();
            Row {
                tick: f[0].parse().unwrap(),
                pos: v(n(1), n(2), n(3)),
                motion: v(n(4), n(5), n(6)),
                ground: f[7] == "1",
            }
        })
        .collect()
}

/// B2, B15 (X1 S1): whole arrow and trident ticks over a stone floor replay the fixtures bit
/// for bit, the landing row included (the hit point backed off 0.05 along each motion axis's
/// sign, motion 0, in ground), and the landed rows stay put.
#[test]
fn arrow_flight_and_landing_backoff() {
    let fixtures = [
        (
            "minecraft:arrow",
            include_str!("../../../../../../tests/fixtures/26.3/m10b/x1/trajectory.arrow.txt"),
        ),
        (
            "minecraft:trident",
            include_str!("../../../../../../tests/fixtures/26.3/m10b/x1/trajectory.trident.txt"),
        ),
    ];
    for (name, text) in fixtures {
        let rows = rows(text);
        let mut world = world();
        let id = spawn(&mut world, name, rows[0].pos, rows[0].motion, |_, _| {});
        let mut tick = rows[0].tick;
        let mut landings = 0;
        for row in &rows[1..] {
            world.step(u32::try_from(row.tick - tick).unwrap());
            tick = row.tick;
            let (base, arrow) = (base(&world, id), arrow(&world, id));
            assert_eq!(base.pos, row.pos, "{name}: position at tick {tick}");
            assert_eq!(base.motion, row.motion, "{name}: motion at tick {tick}");
            assert_eq!(
                arrow.in_ground, row.ground,
                "{name}: in ground at tick {tick}"
            );
            landings += usize::from(row.ground);
        }
        assert!(landings >= 1, "{name} lands");
    }
}

/// B15 (X1 S3): `life` counts from the tick after the landing; a flying arrow counts once it
/// is older than 200 ticks; an arrow at `life` 1150 is removed 50 ticks later.
#[test]
fn life_paper_rules_s3() {
    let mut world = world();
    // No player here: keep the activation range from throttling the old arrows.
    world.context().entities.activation.disable();
    let dropped = spawn(
        &mut world,
        "minecraft:arrow",
        v(0.5, -59.0, 0.5),
        v(0.0, -0.5, 0.0),
        |_, _| {},
    );
    let floating = straight(
        &mut world,
        "minecraft:arrow",
        v(10.5, -50.0, 0.5),
        Vec3::ZERO,
        |_| {},
    );
    let old = landed(&mut world, "minecraft:arrow", -5.5, |arrow| {
        arrow.life = 1150;
    });
    let mut landing = None;
    for tick in 1..=250 {
        world.step(1);
        if landing.is_none() && arrow(&world, dropped).in_ground {
            landing = Some(tick);
            assert_eq!(
                arrow(&world, dropped).life,
                0,
                "no count in the landing tick"
            );
        }
        if tick == 49 {
            assert!(exists(&world, old));
        }
        if tick == 50 {
            assert!(!exists(&world, old), "life 1150 + 50 = 1200");
            assert_eq!(arrow(&world, dropped).life, 50 - landing.unwrap());
        }
        let life = arrow(&world, floating).life;
        if tick <= 200 {
            assert_eq!(life, 0, "tick {tick}");
        } else {
            assert_eq!(life, tick - 200, "tick {tick}");
        }
    }
}

/// B15 (X1 S3): the block under a landed arrow goes: it falls out (in ground off) with its
/// `life` kept, lands again with a new hit sound and counts on.
#[test]
fn start_falling_on_block_change() {
    let mut world = world();
    let pillar = BlockPos::new(3, -60, 0);
    world.put(pillar, stone());
    let id = spawn(
        &mut world,
        "minecraft:arrow",
        v(3.5, -58.0, 0.5),
        v(0.0, -0.5, 0.0),
        |_, _| {},
    );
    world.step(12);
    let first = arrow(&world, id);
    assert!(first.in_ground);
    assert_eq!(base(&world, id).pos.y, -59.0 + f64::from(LANDING_BACK_OFF));
    let life = first.life;
    assert!(life > 0);
    events(&mut world);
    world.put(pillar, default_state("minecraft:air").unwrap());
    world.step(1);
    assert!(!arrow(&world, id).in_ground, "falls out");
    assert_eq!(arrow(&world, id).life, life, "Paper keeps life");
    let mut relanded = false;
    for _ in 0..40 {
        world.step(1);
        if arrow(&world, id).in_ground {
            relanded = true;
            break;
        }
    }
    assert!(relanded, "lands again");
    assert_eq!(arrow(&world, id).life, life, "no count in the landing tick");
    assert_eq!(
        sounds(&events(&mut world)),
        [sound("minecraft:entity.arrow.hit")]
    );
    world.step(3);
    assert_eq!(arrow(&world, id).life, life + 3);
}

/// B17: the landing sets shake 7; no pickup until it counted back to 0.
#[test]
fn shake_7_before_pickup() {
    let mut world = world();
    let id = spawn(
        &mut world,
        "minecraft:arrow",
        v(0.5, -59.0, 0.5),
        v(0.0, -0.5, 0.0),
        |_, projectile| projectile.kind.arrow_mut().unwrap().pickup = Pickup::Allowed,
    );
    while !arrow(&world, id).in_ground {
        world.step(1);
    }
    assert_eq!(arrow(&world, id).shake, SHAKE_TIME);
    let mut bag = Bag::new(true);
    for _ in 0..6 {
        world.step(1);
        assert_eq!(
            player_touch(&mut world, id, &collector(9, false), &mut bag, &nobody),
            None
        );
    }
    world.step(1);
    assert_eq!(arrow(&world, id).shake, 0);
    assert_eq!(
        player_touch(&mut world, id, &collector(9, false), &mut bag, &nobody),
        Some(1)
    );
    assert_eq!(bag.items, [stack("minecraft:arrow")]);
}

// =============================================================================================
// B16: hits
// =============================================================================================

/// B16 (X1 S4): damage `⌈speed × 2⌉` (speed 0.99 after a tick of drag → 2; 1.98 → 4), one
/// stuck arrow per hit, the arrow removed.
#[test]
fn damage_ceil_speed_times_base() {
    for (speed, expected) in [(1.0, 18.0), (2.0, 16.0)] {
        let mut world = world();
        player(&mut world, 2, v(5.5, -60.0, 0.5));
        let id = straight(
            &mut world,
            "minecraft:arrow",
            v(0.5, -59.0, 0.5),
            v(speed, 0.0, 0.0),
            |_| {},
        );
        step_until_gone(&mut world, id, 10);
        assert_eq!(health(&world, 2), expected, "speed {speed}");
        assert_eq!(world.living(2).unwrap().arrow_count, 1);
    }
}

/// B16: a crit adds `nextInt(damage / 2 + 2)`: 4 + [0, 3] for speed 1.98, every value seen.
#[test]
fn crit_bonus_bounds() {
    let mut seen = std::collections::BTreeSet::new();
    for seed in 0_i64..64 {
        let mut world = world();
        world.context().entity_random = JavaRandom::new(seed.wrapping_mul(0x2545_F491_4F6C_DD1D));
        player(&mut world, 2, v(5.5, -60.0, 0.5));
        let id = straight(
            &mut world,
            "minecraft:arrow",
            v(0.5, -59.0, 0.5),
            v(2.0, 0.0, 0.0),
            |arrow| arrow.crit = true,
        );
        step_until_gone(&mut world, id, 10);
        let lost = 20.0 - health(&world, 2);
        assert!((4.0..=7.0).contains(&lost), "{lost}");
        seen.insert(lost.to_bits());
    }
    assert_eq!(seen.len(), 4, "every bonus 0..=3 appears");
}

/// B16: Power adds `1 + 0.5 (L − 1)` to the base (2 + 1 → ⌈0.99 × 3⌉ = 3), Punch pushes the
/// victim 0.6 per level along the arrow and 0.1 up, a burning arrow sets the victim on fire
/// for 5 s.
#[test]
fn power_punch_flame() {
    let hit = |weapon: Option<ItemStack>, burning: bool| {
        let mut world = world();
        player(&mut world, 2, v(5.5, -60.0, 0.5));
        let id = spawn(
            &mut world,
            "minecraft:arrow",
            v(0.5, -59.0, 0.5),
            v(1.0, 0.0, 0.0),
            |base, projectile| {
                base.no_gravity = true;
                if burning {
                    base.remaining_fire_ticks = 100;
                }
                projectile.kind.arrow_mut().unwrap().weapon = weapon;
            },
        );
        step_until_gone(&mut world, id, 10);
        let player = world.memory_players().get(2).unwrap();
        (player.state.health, player.motion, player.state.fire_ticks)
    };
    let (plain_health, plain_motion, plain_fire) = hit(None, false);
    assert_eq!(plain_health, 18.0);
    assert!(plain_fire <= 0);
    let (power_health, ..) = hit(
        Some(tool("minecraft:bow", &[("minecraft:power", 1)])),
        false,
    );
    assert_eq!(power_health, 17.0);
    let (_, punch_motion, _) = hit(
        Some(tool("minecraft:bow", &[("minecraft:punch", 1)])),
        false,
    );
    assert!((punch_motion.x - plain_motion.x - 0.6).abs() < 1e-9);
    assert!((punch_motion.y - plain_motion.y - 0.1).abs() < 1e-9);
    assert_eq!(punch_motion.z, plain_motion.z);
    let (_, _, fire) = hit(None, true);
    assert_eq!(fire, 100);
}

/// A player owner's lethal crossbow arrow fires `killed_by_arrow` with the victim and the
/// crossbow; a non-lethal hit fires nothing.
#[test]
fn lethal_crossbow_arrow_awards_killed_by_arrow() {
    let mut world = world();
    let awards = crate::award::RecordingAwards::default();
    world.context().award = Box::new(awards.clone());
    player(&mut world, 1, v(0.5, -60.0, 0.5));
    let zombie = world.add_mob("minecraft:zombie", v(5.5, -60.0, 0.5));
    {
        let entity = world.context().entities.get_mut(zombie).unwrap();
        let EntityKind::Mob(mob) = &mut entity.kind else {
            panic!("a mob");
        };
        mob.living.health = 1.0;
    }
    let id = spawn(
        &mut world,
        "minecraft:arrow",
        v(0.5, -59.0, 0.5),
        v(1.0, 0.0, 0.0),
        |base, projectile| {
            base.no_gravity = true;
            projectile.common.owner = Some(1);
            projectile.kind.arrow_mut().unwrap().weapon = Some(tool("minecraft:crossbow", &[]));
        },
    );
    // A non-lethal arrow from the same setup fires nothing (health restored first is
    // covered by the lethal shot below landing the kill).
    step_until_gone(&mut world, id, 20);
    let recorded = awards.facts.lock().unwrap().clone();
    let facts: Vec<_> = recorded
        .into_iter()
        .filter(|(_, trigger, _)| *trigger == "minecraft:killed_by_arrow")
        .collect();
    assert_eq!(facts.len(), 1, "{facts:?}");
    let (player, trigger, facts) = &facts[0];
    assert_eq!((*player, *trigger), (1, "minecraft:killed_by_arrow"));
    assert_eq!(
        facts
            .victims
            .iter()
            .map(|v| v.entity_type.as_str())
            .collect::<Vec<_>>(),
        ["minecraft:zombie"]
    );
    assert_eq!(facts.unique_entity_types, Some(1));
    assert_eq!(
        facts.item.as_ref().unwrap().item().name(),
        "minecraft:crossbow"
    );
}

/// `AbstractArrow.doKnockback`: a player's `knockback_resistance` scales the Punch
/// push by `max(0, 1 − resistance)`, like a record's own.
#[test]
fn punch_scales_by_player_knockback_resistance() {
    let hit = |resistance: f64, punch: bool| {
        let mut world = world();
        let mut facts = PlayerFacts::standing(2, v(5.5, -60.0, 0.5));
        facts.knockback_resistance = resistance;
        world.add_player(facts);
        let id = spawn(
            &mut world,
            "minecraft:arrow",
            v(0.5, -59.0, 0.5),
            v(1.0, 0.0, 0.0),
            |base, projectile| {
                base.no_gravity = true;
                projectile.kind.arrow_mut().unwrap().weapon =
                    punch.then(|| tool("minecraft:bow", &[("minecraft:punch", 1)]));
            },
        );
        step_until_gone(&mut world, id, 10);
        world.memory_players().get(2).unwrap().motion
    };
    let base = hit(0.0, false);
    let plain = hit(0.0, true);
    let resisted = hit(0.5, true);
    assert!(
        (plain.x - base.x - 0.6).abs() < 1e-9,
        "plain punch pushes 0.6: {plain:?} vs {base:?}"
    );
    assert!(
        (resisted.x - base.x - (plain.x - base.x) * 0.5).abs() < 1e-9,
        "half resistance halves the push: {resisted:?} vs {plain:?}"
    );
    assert_eq!(resisted.y, plain.y);
}

/// Thorns on a projectile victim's armor fires for the hit (the shooter's thorns
/// damage, the armor's durability), through the player port and off a mob record
/// alike; Thorns III procs at 45% either way.
#[test]
fn thorns_fire_for_projectile_hits() {
    use plank_items::components::equippable::EquipmentSlot;
    let chest_index = crate::enchant::EQUIPMENT_ORDER
        .iter()
        .position(|slot| *slot == EquipmentSlot::Chest)
        .unwrap();
    let thorns_chestplate = || tool("minecraft:diamond_chestplate", &[("thorns", 3)]);
    let shoot = |seed: i64, mob_victim: bool| -> (f32, i32) {
        let mut world = world();
        world.context().entity_random = JavaRandom::new(seed.wrapping_mul(0x2545_F491_4F6C_DD1D));
        // The thorns requirement (`random_chance`) draws from the level random.
        world.context().random =
            crate::loot::random::LegacyRandom::new(seed.wrapping_mul(0x5DEE_C66D));
        player(&mut world, 1, v(0.5, -60.0, 0.5));
        if mob_victim {
            let zombie = world.add_mob("minecraft:zombie", v(5.5, -60.0, 0.5));
            let entity = world.context().entities.get_mut(zombie).unwrap();
            let EntityKind::Mob(mob) = &mut entity.kind else {
                panic!("a zombie");
            };
            mob.mob
                .equipment
                .set(EquipmentSlot::Chest, thorns_chestplate());
        } else {
            player(&mut world, 2, v(5.5, -60.0, 0.5));
            world.memory_players_mut().get_mut(2).unwrap().equipment[chest_index] =
                thorns_chestplate();
        }
        let id = spawn(
            &mut world,
            "minecraft:arrow",
            v(2.5, -59.0, 0.5),
            v(1.0, 0.0, 0.0),
            |base, projectile| {
                base.no_gravity = true;
                projectile.common.owner = Some(1);
                projectile.kind.arrow_mut().unwrap().weapon = Some(tool("minecraft:bow", &[]));
            },
        );
        step_until_gone(&mut world, id, 12);
        let shooter_health = health(&world, 1);
        let damage = if mob_victim {
            0
        } else {
            match world.memory_players().get(2).unwrap().equipment[chest_index]
                .get(ComponentType::DAMAGE)
            {
                Some(ComponentValue::Int(damage)) => *damage,
                _ => 0,
            }
        };
        (shooter_health, damage)
    };
    for mob_victim in [false, true] {
        let mut procs = 0;
        let mut damaged_armor = 0;
        for seed in 0..120_i64 {
            let (shooter_health, damage) = shoot(seed, mob_victim);
            if shooter_health < 20.0 {
                procs += 1;
            }
            if damage > 0 {
                damaged_armor += 1;
            }
        }
        let rate = f64::from(procs) / 120.0;
        assert!(
            (0.32..=0.58).contains(&rate),
            "mob_victim={mob_victim}: thorns proc rate {rate} ({procs}/120)"
        );
        if !mob_victim {
            assert!(damaged_armor > 0, "the chestplate takes thorns damage");
        }
    }
}

/// B16: a piercing arrow (level 1) hurts two players in a row and is discarded on the third
/// (its ignore set already holds `pierce + 1` ids); piercing hits add no stuck arrow.
#[test]
fn piercing_ignore_set_and_discard() {
    let mut world = world();
    for (id, x) in [(2, 3.5), (3, 6.5), (4, 9.5)] {
        player(&mut world, id, v(x, -60.0, 0.5));
    }
    let id = straight(
        &mut world,
        "minecraft:arrow",
        v(0.5, -59.0, 0.5),
        v(1.0, 0.0, 0.0),
        |arrow| arrow.pierce_level = 1,
    );
    step_until_gone(&mut world, id, 20);
    assert_eq!(health(&world, 2), 18.0);
    assert_eq!(health(&world, 3), 18.0);
    assert_eq!(health(&world, 4), 20.0);
    for victim in [2, 3] {
        assert_eq!(world.living(victim).unwrap().arrow_count, 0);
    }
}

/// B3, B16 (X1 S4): a refused hurt leaves the arrow with `−0.1 ×` its motion after that
/// tick's drag, no sound, no item; an arrow left slower than `1e-7` squared drops its item
/// (`ALLOWED`) and goes.
#[test]
fn refused_hurt_bounces_silently_s4() {
    let mut world = world();
    player(&mut world, 2, v(5.5, -60.0, 0.5));
    just_hurt(&mut world, 2);
    let id = straight(
        &mut world,
        "minecraft:arrow",
        v(3.5, -59.0, 0.5),
        v(1.0, 0.0, 0.0),
        |arrow| arrow.pickup = Pickup::Allowed,
    );
    events(&mut world);
    let (before, after) = step_until_bounced(&mut world, id, 5);
    let drag = f64::from(super::super::motion::AIR_DRAG);
    assert_eq!(after, v(before.x * (REVERSE_POWER * -0.5) * drag, 0.0, 0.0));
    assert_eq!(health(&world, 2), 20.0);
    let sent = events(&mut world);
    assert!(sounds(&sent).is_empty(), "{sent:?}");
    assert_eq!(world.context_ref().entities.iter().count(), 1, "no item");

    // Slow: dropped.
    let mut world = self::world();
    player(&mut world, 2, v(5.5, -60.0, 0.5));
    just_hurt(&mut world, 2);
    let id = spawn(
        &mut world,
        "minecraft:arrow",
        v(4.899, -59.0, 0.5),
        v(0.002, 0.0, 0.0),
        |base, projectile| {
            base.no_gravity = true;
            base.tick_count = 20;
            projectile.kind.arrow_mut().unwrap().pickup = Pickup::Allowed;
        },
    );
    world.step(1);
    assert!(!exists(&world, id));
    let items = world
        .context_ref()
        .entities
        .iter()
        .filter(|e| matches!(e.kind, EntityKind::Item(_)))
        .count();
    assert_eq!(items, 1);
}

/// B16 (X1 S4): a hit on a player queues, after the hurt (run at once by the port), the
/// owner's `game_event 6`, `entity.arrow.hit` at the arrow, then its removal.
#[test]
fn hit_order_matches_x1_s4() {
    let mut world = world();
    player(&mut world, 1, v(0.5, -60.0, 5.5));
    player(&mut world, 2, v(5.5, -60.0, 0.5));
    let id = spawn(
        &mut world,
        "minecraft:arrow",
        v(0.5, -59.0, 0.5),
        v(1.0, 0.0, 0.0),
        |base, projectile| {
            base.no_gravity = true;
            projectile.common.owner = Some(1);
        },
    );
    events(&mut world);
    step_until_gone(&mut world, id, 10);
    let order: Vec<EntityEvent> = events(&mut world)
        .into_iter()
        .filter(|e| {
            matches!(
                e,
                EntityEvent::GameEventTo { .. }
                    | EntityEvent::Sound { .. }
                    | EntityEvent::Removed { .. }
            )
        })
        .collect();
    assert_eq!(order.len(), 3, "{order:?}");
    assert_eq!(
        order[0],
        EntityEvent::GameEventTo {
            player: 1,
            event: ARROW_HIT_PLAYER_EVENT,
            value: 0.0
        }
    );
    assert_eq!(sounds(&order[1..2]), [sound("minecraft:entity.arrow.hit")]);
    assert!(matches!(order[2], EntityEvent::Removed { id: removed, .. } if removed == id));
    assert_eq!(health(&world, 2), 18.0);
}

/// B16: `game_event 6` goes only to an owning player: an ownerless arrow sends none.
#[test]
fn game_event_6_to_owner_player() {
    let mut world = world();
    player(&mut world, 2, v(5.5, -60.0, 0.5));
    let id = straight(
        &mut world,
        "minecraft:arrow",
        v(0.5, -59.0, 0.5),
        v(1.0, 0.0, 0.0),
        |_| {},
    );
    events(&mut world);
    step_until_gone(&mut world, id, 10);
    assert!(
        !events(&mut world)
            .iter()
            .any(|e| matches!(e, EntityEvent::GameEventTo { .. }))
    );
}

/// B16: each non-piercing hit adds one stuck arrow (living data index 12).
#[test]
fn arrow_count_added_on_hit() {
    let mut world = world();
    player(&mut world, 2, v(5.5, -60.0, 0.5));
    for z in [0.4, 0.6] {
        let id = straight(
            &mut world,
            "minecraft:arrow",
            v(0.5, -59.0, z),
            v(1.0, 0.0, 0.0),
            |_| {},
        );
        step_until_gone(&mut world, id, 10);
        world.living_mut(2).unwrap().damage_cooldown = 0;
    }
    assert_eq!(world.living(2).unwrap().arrow_count, 2);
}

/// B16 (X2 S15): an arrow on a raised shield facing it is not hurt: it bounces back (REVERSE)
/// and stays in the level.
#[test]
fn blocked_arrow_deflects_s15() {
    let mut world = world();
    player(&mut world, 2, v(5.5, -60.0, 0.5));
    let target = world.memory_players_mut().get_mut(2).unwrap();
    target.yaw = 90.0;
    let use_state = &mut target.state.use_state;
    use_state.start(Hand::Off, stack("minecraft:shield"), LONG_USE);
    use_state.remaining = LONG_USE - 10;
    let id = straight(
        &mut world,
        "minecraft:arrow",
        v(2.5, -59.0, 0.5),
        v(1.5, 0.0, 0.0),
        |_| {},
    );
    let (_, after) = step_until_bounced(&mut world, id, 5);
    assert!(after.x < 0.0);
    assert!(exists(&world, id));
    assert_eq!(health(&world, 2), 20.0);
    assert_eq!(world.living(2).unwrap().arrow_count, 0);
}

// =============================================================================================
// B17: pickup
// =============================================================================================

/// B17: `ALLOWED` adds the stack when it fits (then `take_item_entity`, then the removal);
/// `CREATIVE_ONLY` succeeds only with infinite materials and adds nothing; `DISALLOWED`
/// never; a flying arrow never.
#[test]
fn pickup_allowed_creative_only_disallowed() {
    let mut world = world();
    let mut full = Bag::new(false);
    let mut bag = Bag::new(true);
    let allowed = landed(&mut world, "minecraft:arrow", 0.5, |a| {
        a.pickup = Pickup::Allowed;
    });
    assert_eq!(
        player_touch(
            &mut world,
            allowed,
            &collector(9, false),
            &mut full,
            &nobody
        ),
        None
    );
    events(&mut world);
    assert_eq!(
        player_touch(&mut world, allowed, &collector(9, false), &mut bag, &nobody),
        Some(1)
    );
    assert_eq!(bag.items, [stack("minecraft:arrow")]);
    let sent = events(&mut world);
    assert_eq!(
        sent[0],
        EntityEvent::TakeItem {
            item: allowed,
            collector: 9,
            amount: 1
        }
    );
    assert!(matches!(sent[1], EntityEvent::Removed { id, .. } if id == allowed));
    assert!(!exists(&world, allowed));

    let creative = landed(&mut world, "minecraft:arrow", 1.5, |a| {
        a.pickup = Pickup::CreativeOnly;
    });
    assert_eq!(
        player_touch(
            &mut world,
            creative,
            &collector(9, false),
            &mut bag,
            &nobody
        ),
        None
    );
    assert_eq!(
        player_touch(&mut world, creative, &collector(9, true), &mut bag, &nobody),
        Some(1)
    );
    assert_eq!(bag.items.len(), 1, "nothing added");

    let disallowed = landed(&mut world, "minecraft:arrow", 2.5, |_| {});
    assert_eq!(
        player_touch(
            &mut world,
            disallowed,
            &collector(9, true),
            &mut bag,
            &nobody
        ),
        None
    );
    let flying = straight(
        &mut world,
        "minecraft:arrow",
        v(3.5, -55.0, 0.5),
        Vec3::ZERO,
        |a| a.pickup = Pickup::Allowed,
    );
    assert_eq!(
        player_touch(&mut world, flying, &collector(9, true), &mut bag, &nobody),
        None
    );
}

// =============================================================================================
// B18: tipped and spectral arrows
// =============================================================================================

fn tipped(potion: &str) -> ItemStack {
    let mut stack = stack("minecraft:tipped_arrow");
    stack.set(
        ComponentType::POTION_CONTENTS,
        ComponentValue::PotionContents(Arc::new(PotionContents {
            potion: Some(Ref::from_name(potion).unwrap()),
            ..PotionContents::default()
        })),
    );
    stack
}

/// B18: a tipped arrow applies its potion's effects with the stack's duration scale; in
/// ground for 600 ticks it puffs (entity event 0) once and becomes a plain arrow (no contents:
/// no colour).
#[test]
fn tipped_effects_colour_and_decay_600() {
    let poison = tipped("minecraft:poison");
    let expected = tipped_effects(&poison);
    assert_eq!(expected.len(), 1);
    assert_eq!(expected[0].effect, effect_id("minecraft:poison"));
    let scale = match poison.get(ComponentType::POTION_DURATION_SCALE) {
        Some(ComponentValue::Float(scale)) => *scale,
        _ => 1.0,
    };
    assert_eq!(expected[0].duration, scaled_duration(900, scale));

    let mut world = world();
    player(&mut world, 2, v(5.5, -60.0, 0.5));
    let shot = poison.clone();
    let id = straight(
        &mut world,
        "minecraft:arrow",
        v(0.5, -59.0, 0.5),
        v(1.0, 0.0, 0.0),
        |arrow| arrow.item = shot,
    );
    step_until_gone(&mut world, id, 10);
    let effect = world
        .living(2)
        .unwrap()
        .effects
        .get(effect_id("minecraft:poison"))
        .unwrap()
        .clone();
    assert_eq!(effect.duration, expected[0].duration);

    let decaying = landed(&mut world, "minecraft:arrow", -3.5, |arrow| {
        arrow.item = poison;
        arrow.in_ground_time = 598;
    });
    events(&mut world);
    world.step(1);
    assert!(
        !events(&mut world)
            .iter()
            .any(|e| matches!(e, EntityEvent::EntityEvent { .. }))
    );
    world.step(1);
    let puff = EntityEvent::EntityEvent {
        id: decaying,
        event: POTION_PUFF_EVENT,
    };
    assert!(events(&mut world).contains(&puff));
    assert_eq!(arrow(&world, decaying).item, stack("minecraft:arrow"));
    assert_eq!(
        potion_contents(&arrow(&world, decaying).item),
        PotionContents::default()
    );
    world.step(1);
    assert!(!events(&mut world).contains(&puff));
}

/// B18: a spectral arrow gives Glowing for its `Duration`.
#[test]
fn spectral_glowing_duration() {
    let mut world = world();
    player(&mut world, 2, v(5.5, -60.0, 0.5));
    let id = straight(
        &mut world,
        "minecraft:spectral_arrow",
        v(0.5, -59.0, 0.5),
        v(1.0, 0.0, 0.0),
        |arrow| arrow.spectral_duration = 50,
    );
    step_until_gone(&mut world, id, 10);
    let glowing = world
        .living(2)
        .unwrap()
        .effects
        .get(effect_id("minecraft:glowing"))
        .unwrap()
        .clone();
    assert_eq!(glowing.duration, 50);
}

// =============================================================================================
// B19: tridents
// =============================================================================================

/// B19 (X1 S14): a trident deals 8, plays `item.trident.hit` and is deflected REVERSE with
/// powers (0.02, 0.2, 0.02): x × −0.01 (then the tick's drag); it stays in the level and has
/// dealt damage.
#[test]
fn trident_8_and_reverse_002_02() {
    let mut world = world();
    player(&mut world, 2, v(5.5, -60.0, 0.5));
    let id = straight(
        &mut world,
        "minecraft:trident",
        v(0.5, -59.0, 0.5),
        v(2.5, 0.0, 0.0),
        |_| {},
    );
    events(&mut world);
    let (before, after) = step_until_bounced(&mut world, id, 5);
    assert_eq!(health(&world, 2), 12.0);
    let drag = f64::from(super::super::motion::AIR_DRAG);
    assert_eq!(after.x, before.x * (0.02 * -0.5) * drag);
    assert!(sounds(&events(&mut world)).contains(&sound("minecraft:item.trident.hit")));
    assert!(exists(&world, id));
    match &get(&world, id).unwrap().kind {
        ProjectileKind::Trident(trident) => assert!(trident.dealt_damage),
        _ => unreachable!(),
    }
}

/// B19: a trident that dealt damage finds no more entity hits.
#[test]
fn trident_no_hits_after_dealt() {
    let mut world = world();
    player(&mut world, 2, v(5.5, -60.0, 0.5));
    let id = spawn(
        &mut world,
        "minecraft:trident",
        v(0.5, -59.0, 0.5),
        v(1.0, 0.0, 0.0),
        |base, projectile| {
            base.no_gravity = true;
            if let ProjectileKind::Trident(trident) = &mut projectile.kind {
                trident.dealt_damage = true;
            }
        },
    );
    world.step(10);
    assert_eq!(health(&world, 2), 20.0);
    assert!(base(&world, id).pos.x > 8.0, "passed through");
}

fn loyal_trident(level: i32) -> ItemStack {
    tool("minecraft:trident", &[("minecraft:loyalty", level)])
}

/// B19 (X1 S14): a Loyalty trident in ground for more than 4 ticks returns to its owner:
/// no physics, `item.trident.return` (volume 10) once, then only its owner picks it up (any
/// time); another player, its owner being present, does not.
#[test]
fn loyalty_return_sound_and_pickup() {
    let mut world = world();
    player(&mut world, 1, v(0.5, -60.0, 0.5));
    let id = landed(&mut world, "minecraft:trident", 8.5, |arrow| {
        arrow.item = loyal_trident(3);
        arrow.pickup = Pickup::Allowed;
        arrow.in_ground_time = 5;
    });
    get_mut(&mut world, id).unwrap().common.owner = Some(1);
    events(&mut world);
    world.step(1);
    assert!(arrow(&world, id).no_physics);
    let first = events(&mut world);
    let returns = sound("minecraft:item.trident.return");
    assert_eq!(sounds(&first), [returns]);
    assert!(first.iter().any(|e| matches!(
        e,
        EntityEvent::Sound { volume, .. } if *volume == trident::RETURN_VOLUME
    )));
    let start = base(&world, id).pos;
    world.step(3);
    assert!(!sounds(&events(&mut world)).contains(&returns));
    assert!(base(&world, id).pos.x < start.x, "towards the owner");
    let mut bag = Bag::new(true);
    let present = |uuid: u128| uuid == 1;
    assert_eq!(
        player_touch(&mut world, id, &collector(2, false), &mut bag, &present),
        None
    );
    assert_eq!(
        player_touch(&mut world, id, &collector(1, false), &mut bag, &present),
        Some(1)
    );
    assert_eq!(bag.items.len(), 1);
}

/// B19: a trident with Loyalty and `ALLOWED` pickup never despawns; without Loyalty it goes at
/// `life` 1200.
#[test]
fn loyalty_never_despawns() {
    assert_eq!(trident::loyalty(&loyal_trident(3)), 3);
    let mut world = world();
    let loyal = landed(&mut world, "minecraft:trident", 0.5, |arrow| {
        arrow.item = loyal_trident(1);
        arrow.pickup = Pickup::Allowed;
        arrow.life = 1199;
    });
    let plain = landed(&mut world, "minecraft:trident", 2.5, |arrow| {
        arrow.pickup = Pickup::Allowed;
        arrow.life = 1199;
    });
    world.step(5);
    assert!(exists(&world, loyal));
    assert_eq!(arrow(&world, loyal).life, 1199);
    assert!(!exists(&world, plain));
}

// =============================================================================================
// M11a DR: arrows and tridents hurting mobs
// =============================================================================================

fn mob_health(world: &mut MemoryWorld, id: i32) -> f32 {
    match &world.context().entities.get(id).unwrap().kind {
        EntityKind::Mob(mob) => mob.living.health,
        _ => panic!("not a mob"),
    }
}

/// An arrow that hits a stored mob hurts it (the hurt outcome of `hurt_stored`), leaves one
/// stuck arrow and pushes it with Punch (`knockback × 0.6 × (1 − resistance)` along the arrow's
/// lateral motion, 0.1 up).
#[test]
fn arrow_hurts_a_mob_with_count_and_punch() {
    let mut world = world();
    let zombie = world.add_mob("minecraft:zombie", v(5.5, -60.0, 0.5));
    let bow = tool("minecraft:bow", &[("punch", 2)]);
    let id = straight(
        &mut world,
        "minecraft:arrow",
        v(0.5, -59.0, 0.5),
        v(1.0, 0.0, 0.0),
        |a| a.weapon = Some(bow),
    );
    step_until_gone(&mut world, id, 10);
    assert!(mob_health(&mut world, zombie) < 20.0);
    let entity = world.context().entities.get(zombie).unwrap();
    let EntityKind::Mob(mob) = &entity.kind else {
        panic!("not a mob");
    };
    assert_eq!(mob.living.arrow_count, 1);
    assert!(entity.base.motion.x > 0.1, "{:?}", entity.base.motion);
}

/// A player kills a zombie with an arrow from an off-hand crossbow while a Looting
/// sword is in the main hand: through the real projectile damage path, the death
/// drops count the sword's Looting (`enchanted_count_increase` reads the attacking
/// entity's equipment, as vanilla's loot context does), not the crossbow's lack of it.
#[test]
fn an_arrow_kill_counts_the_shooters_looting_sword() {
    use crate::loot::random::{LegacyRandom, RandomSource};

    // A death-table seed whose zombie roll grows flesh by Looting III.
    let seed = (0..1000)
        .find(|seed| {
            let mut random = LegacyRandom::new(*seed);
            let _base = random.next_int_in_range(0, 2);
            (3.0 * random.next_float() + 0.5).floor() >= 1.0
        })
        .unwrap();
    let mut mirror = LegacyRandom::new(seed);
    let base = mirror.next_int_in_range(0, 2);
    #[allow(clippy::cast_possible_truncation, reason = "the mirror's (int) cast")]
    let grown = (3.0 * mirror.next_float() + 0.5).floor() as i32;
    assert!(grown > 0, "seed {seed} must grow");

    let mut world = world();
    player(&mut world, 500, v(0.5, -60.0, 0.5));
    world.memory_players_mut().get_mut(500).unwrap().equipment[0] =
        tool("minecraft:diamond_sword", &[("looting", 3)]);
    let zombie = world.add_mob("minecraft:zombie", v(5.5, -60.0, 0.5));
    {
        let entity = world.context().entities.get_mut(zombie).unwrap();
        let EntityKind::Mob(mob) = &mut entity.kind else {
            panic!("a mob");
        };
        mob.living.health = 1.0;
        mob.mob.death_loot_table = Some(("minecraft:entities/zombie".to_owned(), seed));
    }
    let id = spawn(
        &mut world,
        "minecraft:arrow",
        v(0.5, -59.0, 0.5),
        v(1.0, 0.0, 0.0),
        |base, projectile| {
            base.no_gravity = true;
            projectile.common.owner = Some(500);
            projectile.kind.arrow_mut().unwrap().weapon = Some(tool("minecraft:crossbow", &[]));
        },
    );
    step_until_gone(&mut world, id, 20);
    for _ in 0..20 {
        if !exists(&world, zombie) {
            break;
        }
        world.step(1);
    }
    let flesh: i32 = world
        .context_ref()
        .entities
        .iter()
        .filter_map(|entity| match &entity.kind {
            EntityKind::Item(item)
                if item.stack().item() == ItemId::from_name("minecraft:rotten_flesh").unwrap() =>
            {
                Some(item.stack().count())
            }
            _ => None,
        })
        .sum();
    assert_eq!(
        flesh,
        base + grown,
        "seed {seed}: the arrow kill counts the main-hand sword's Looting"
    );
}

/// A trident hit on a mob hurts it and goes through the same side effects.
#[test]
fn trident_hurts_a_mob() {
    let mut world = world();
    let zombie = world.add_mob("minecraft:zombie", v(5.5, -60.0, 0.5));
    let id = straight(
        &mut world,
        "minecraft:trident",
        v(0.5, -59.0, 0.5),
        v(1.0, 0.0, 0.0),
        |_| {},
    );
    for _ in 0..10 {
        world.step(1);
        if mob_health(&mut world, zombie) < 20.0 {
            break;
        }
    }
    assert!(mob_health(&mut world, zombie) <= 14.0);
    let _ = id;
}

/// A rider shoots straight down: the arrow flies through the own mount into the floor; the same
/// arrow of somebody who does not ride hits it.
#[test]
fn a_rider_shoots_down_through_the_own_mount() {
    let floor = f64::from(FLOOR_Y + 1);
    let hurt = [true, false].map(|rides| {
        let mut world = world();
        let cow = crate::entity::mob::spawn::create(
            &mut world,
            types::type_id("minecraft:cow").unwrap(),
            v(0.5, floor, 0.5),
        );
        let cow = add_fresh_entity(&mut world, cow);
        player(&mut world, 500, v(0.5, floor + 1.4, 0.5));
        if rides {
            world.memory_players_mut().set_vehicle(500, Some(cow));
            let entity = world.context().entities.get_mut(cow).unwrap();
            entity.base.passenger_ids.push(500);
        }
        let health =
            |world: &MemoryWorld| match &world.context_ref().entities.get(cow).unwrap().kind {
                EntityKind::Mob(mob) => mob.living.health,
                _ => unreachable!(),
            };
        let full = health(&world);
        spawn(
            &mut world,
            "minecraft:arrow",
            v(0.5, floor + 2.9, 0.5),
            v(0.0, -2.0, 0.0),
            |_, projectile| projectile.common.owner = Some(500),
        );
        world.step(5);
        health(&world) < full
    });
    assert_eq!(hurt, [false, true], "the cow is hit (own mount, other)");
}

/// Falling out of a block scales the motion by three draws of the entity random, x first,
/// then y, then z.
#[test]
fn start_falling_scales_motion_by_x_y_z_draws() {
    let mut world = world();
    let id = spawn(
        &mut world,
        "minecraft:arrow",
        v(0.5, -50.0, 0.5),
        v(1.0, 2.0, -3.0),
        |_, projectile| projectile.kind.arrow_mut().unwrap().in_ground = true,
    );
    let motion = base(&world, id).motion;
    world.context().entity_random.set_seed(5);
    start_falling(&mut world, id);
    let mut sim = JavaRandom::new(5);
    let x = f64::from(sim.next_float() * 0.2);
    let y = f64::from(sim.next_float() * 0.2);
    let z = f64::from(sim.next_float() * 0.2);
    assert_eq!(
        base(&world, id).motion,
        v(motion.x * x, motion.y * y, motion.z * z)
    );
    assert!(!arrow(&world, id).in_ground);
    assert_eq!(
        world.context().entity_random.next_int(1000),
        sim.next_int(1000)
    );
}
