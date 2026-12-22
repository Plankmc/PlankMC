//! Fireballs (M10b design B26; package PH), and the helpers PH's wind charge and firework tests
//! share.

#![allow(
    clippy::unwrap_used,
    clippy::float_cmp,
    reason = "test data; X1 S1's trajectories compare bit for bit"
)]

use plank_data::blocks::default_state;
use plank_types::{BlockPos, ChunkPos, Vec3};

use super::super::{Projectile, ProjectileKind, get_mut};
use super::*;
use crate::blocks::families::state::name;
use crate::entity::events::EntityEvent;
use crate::entity::{Entity, EntityBase, add_fresh_entity, types};
use crate::world::PlayerFacts;
use crate::world::memory::MemoryWorld;

// =============================================================================================
// Shared helpers (PH)
// =============================================================================================

/// An empty overworld whose entity index knows the build height.
pub(in crate::entity::projectile) fn world() -> MemoryWorld {
    let mut world = MemoryWorld::new();
    let (min_y, height) = (world.min_y(), world.height());
    world.context().entities.set_height(min_y, height);
    world
}

/// A projectile of type `name` (vanilla's defaults) at `pos` with `motion`, added.
pub(in crate::entity::projectile) fn spawn(
    world: &mut MemoryWorld,
    name: &str,
    pos: Vec3,
    motion: Vec3,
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
    add_fresh_entity(
        world,
        Entity {
            base,
            kind: EntityKind::Projectile(Box::new(Projectile::for_type(name).unwrap())),
        },
    )
}

/// The record `id`'s common fields.
pub(in crate::entity::projectile) fn base(world: &MemoryWorld, id: i32) -> &EntityBase {
    &world.context_ref().entities.get(id).unwrap().base
}

/// Whether record `id` is still in the level.
pub(in crate::entity::projectile) fn present(world: &MemoryWorld, id: i32) -> bool {
    world.context_ref().entities.get(id).is_some()
}

/// The entity outbox, emptied.
pub(in crate::entity::projectile) fn take_events(world: &mut MemoryWorld) -> Vec<EntityEvent> {
    world.context().events.entities.take()
}

/// Whether `events` hold the removal of `id`.
pub(in crate::entity::projectile) fn removed(events: &[EntityEvent], id: i32) -> bool {
    events
        .iter()
        .any(|event| matches!(event, EntityEvent::Removed { id: gone, .. } if *gone == id))
}

/// A standing survival player with entity id (and UUID) `id`.
pub(in crate::entity::projectile) fn add_player(world: &mut MemoryWorld, id: i32, feet: Vec3) {
    world.add_player(PlayerFacts::standing(id, feet));
}

/// The default state of block `name`.
pub(in crate::entity::projectile) fn block(name: &str) -> u16 {
    default_state(name).unwrap()
}

/// One row of an X1 S1 trajectory fixture: the tick, the position and the motion after it.
pub(in crate::entity::projectile) struct Row {
    /// The tick (0: as summoned).
    pub tick: u32,
    /// `Pos` after the tick.
    pub pos: Vec3,
    /// `Motion` after the tick.
    pub motion: Vec3,
}

/// The rows of a trajectory fixture.
pub(in crate::entity::projectile) fn rows(text: &str) -> Vec<Row> {
    text.lines()
        .filter(|line| !line.starts_with('#') && !line.trim().is_empty())
        .map(|line| {
            let fields: Vec<&str> = line.split_whitespace().collect();
            let f = |i: usize| fields[i].parse::<f64>().unwrap();
            Row {
                tick: fields[0].parse().unwrap(),
                pos: Vec3::new(f(1), f(2), f(3)),
                motion: Vec3::new(f(4), f(5), f(6)),
            }
        })
        .collect()
}

/// Replays projectile `id` whole tick by whole tick against `rows` (bit for bit).
pub(in crate::entity::projectile) fn replay(world: &mut MemoryWorld, id: i32, rows: &[Row]) {
    assert_eq!(base(world, id).pos, rows[0].pos);
    for row in &rows[1..] {
        world.step(1);
        let base = base(world, id);
        assert_eq!(base.pos, row.pos, "position after tick {}", row.tick);
        assert_eq!(base.motion, row.motion, "motion after tick {}", row.tick);
    }
}

/// Sets the acceleration of hurting projectile `id`.
pub(in crate::entity::projectile) fn accelerate(world: &mut MemoryWorld, id: i32, power: f64) {
    match &mut get_mut(world, id).unwrap().kind {
        ProjectileKind::SmallFireball(fireball) | ProjectileKind::LargeFireball(fireball) => {
            fireball.acceleration_power = power;
        }
        ProjectileKind::WindCharge(charge) => charge.acceleration_power = power,
        ProjectileKind::DragonFireball(fireball) => fireball.acceleration_power = power,
        ProjectileKind::WitherSkull(skull) => skull.acceleration_power = power,
        _ => panic!("not a hurting projectile"),
    }
}

// =============================================================================================
// Fireballs
// =============================================================================================

/// B2, B26 (X1 S1): a summoned small fireball (`acceleration_power` 0.05) replays the
/// fixture through the whole entity tick; in water the inertia is 0.8f from the tick after the
/// fluid update saw the water.
#[test]
fn fireball_acceleration_inertia_s1() {
    let fixture =
        include_str!("../../../../../../tests/fixtures/26.3/m10b/x1/trajectory.small_fireball.txt");
    let rows = rows(fixture);
    let mut world = world();
    let id = spawn(
        &mut world,
        "minecraft:small_fireball",
        rows[0].pos,
        rows[0].motion,
    );
    accelerate(&mut world, id, 0.05);
    replay(&mut world, id, &rows);
    // A fireball keeps itself burning.
    assert!(base(&world, id).remaining_fire_ticks >= BURN_TICKS - 1);

    let water = block("minecraft:water");
    let mut world = super::tests::world();
    for x in 0..4 {
        world.put(BlockPos::new(x, 64, 0), water);
    }
    let id = spawn(
        &mut world,
        "minecraft:small_fireball",
        Vec3::new(0.5, 64.2, 0.5),
        Vec3::new(0.1, 0.0, 0.0),
    );
    accelerate(&mut world, id, 0.0);
    world.step(1);
    let first = 0.1 * f64::from(0.95_f32);
    assert_eq!(base(&world, id).motion.x, first);
    world.step(1);
    assert_eq!(base(&world, id).motion.x, first * f64::from(0.8_f32));
}

/// `AbstractHurtingProjectile.getLiquidInertia` in water is 0.8 for every hurting projectile:
/// a wither skull overrides only `getInertia`, so its 0.95 (0.73 dangerous) is the air value
/// and water takes both to 0.8. The same in both versions.
#[test]
fn wither_skull_uses_the_liquid_inertia_in_water() {
    use plank_data::{GameVersion, game_data};

    let run = || {
        let water = block("minecraft:water");
        let mut world = super::tests::world();
        for x in 0..4 {
            world.put(BlockPos::new(x, 64, 0), water);
        }
        let mut motions = Vec::new();
        for dangerous in [false, true] {
            let id = spawn(
                &mut world,
                "minecraft:wither_skull",
                Vec3::new(0.5, 64.2, 0.5),
                Vec3::new(0.0, 0.0, 0.2),
            );
            accelerate(&mut world, id, 0.0);
            crate::entity::projectile::wither_skull::set_dangerous(&mut world, id, dangerous);
            world.step(1);
            let first = base(&world, id).motion.z;
            world.step(1);
            motions.push((dangerous, first, base(&world, id).motion.z));
        }
        motions
    };
    for version in [GameVersion::V26_3, GameVersion::V26_4] {
        game_data::with_version(version, || {
            for (dangerous, first, second) in run() {
                let air = if dangerous { 0.73_f32 } else { 0.95_f32 };
                assert_eq!(first, 0.2 * f64::from(air), "{version} {dangerous}");
                assert_eq!(
                    second,
                    0.2 * f64::from(air) * f64::from(0.8_f32),
                    "{version} {dangerous} in water"
                );
            }
        });
    }
}

/// B26: a fireball whose block position's chunk is not loaded is discarded; an owner that
/// left the level does not discard it (`getOwner` never returns a removed entity).
#[test]
fn fireball_discard_unloaded_or_owner_gone() {
    let mut world = world();
    let id = spawn(
        &mut world,
        "minecraft:small_fireball",
        Vec3::new(40.5, 70.0, 0.5),
        Vec3::new(0.2, 0.0, 0.0),
    );
    world.unload(ChunkPos::new(2, 0));
    // The entity phase does not tick a record in an unloaded chunk at all; the tick's own
    // check discards one whose block position's chunk is not loaded.
    tick(&mut world, &mut crate::entity::players::NoPlayers, id);
    assert!(!present(&world, id));
    assert!(removed(&take_events(&mut world), id));

    let mut world = super::tests::world();
    let id = spawn(
        &mut world,
        "minecraft:fireball",
        Vec3::new(0.5, 70.0, 0.5),
        Vec3::new(0.2, 0.0, 0.0),
    );
    get_mut(&mut world, id).unwrap().common.owner = Some(0xDEAD);
    world.step(5);
    assert!(present(&world, id));
    assert!(base(&world, id).pos.x > 1.5);
}

/// B26: a small fireball sets a player on fire for 5 s and hurts it with `fireball` 5
/// (`unattributed_fireball` without an owner, the fireball direct and causing); a block hit
/// lights the hit face's empty neighbour; any hit discards it.
#[test]
fn small_fireball_ignites_and_places_fire() {
    let mut world = world();
    add_player(&mut world, 5, Vec3::new(0.5, 64.0, 0.5));
    let id = spawn(
        &mut world,
        "minecraft:small_fireball",
        Vec3::new(-2.5, 65.0, 0.5),
        Vec3::new(1.0, 0.0, 0.0),
    );
    accelerate(&mut world, id, 0.0);
    world.step(4);
    assert!(!present(&world, id));
    let state = world.living(5).unwrap();
    assert_eq!(state.health, 15.0);
    assert_eq!(state.fire_ticks, 100);
    let (source, _) = state.last_damage.clone().unwrap();
    assert_eq!(source.kind, "minecraft:unattributed_fireball");
    assert_eq!(source.direct, Some(EntityRef::Stored(id)));
    assert_eq!(source.causing, Some(EntityRef::Stored(id)));
    let owned = fireball_source(id, Some(EntityRef::Player(5)));
    assert_eq!(owned.kind, "minecraft:fireball");
    assert_eq!(owned.causing, Some(EntityRef::Player(5)));

    let mut world = super::tests::world();
    world.put(BlockPos::new(0, 64, 0), block("minecraft:stone"));
    let id = spawn(
        &mut world,
        "minecraft:small_fireball",
        Vec3::new(0.5, 66.5, 0.5),
        Vec3::new(0.0, -1.0, 0.0),
    );
    accelerate(&mut world, id, 0.0);
    world.step(3);
    assert!(!present(&world, id));
    assert_eq!(name(world.state(BlockPos::new(0, 65, 0))), "minecraft:fire");
}

/// B26, v1 end fight: a dragon fireball that hits the ground leaves a breath cloud (radius 3,
/// 600 ticks, scaled effects, the dragon breath particle) and the burst level event; it never
/// sets itself on fire.
#[test]
fn dragon_fireball_leaves_a_breath_cloud() {
    let mut world = world();
    world.put(BlockPos::new(0, 64, 0), block("minecraft:stone"));
    let id = spawn(
        &mut world,
        "minecraft:dragon_fireball",
        Vec3::new(0.5, 66.5, 0.5),
        Vec3::new(0.0, -1.0, 0.0),
    );
    accelerate(&mut world, id, 0.0);
    world.step(3);
    assert!(!present(&world, id));
    let events = take_events(&mut world);
    assert!(removed(&events, id));
    assert!(events.iter().any(|event| matches!(
        event,
        EntityEvent::LevelEvent {
            event: 2006,
            data: 1,
            ..
        }
    )));
    let clouds: Vec<&crate::entity::cloud::AreaEffectCloud> = world
        .context_ref()
        .entities
        .iter()
        .filter_map(|entity| match &entity.kind {
            EntityKind::AreaEffectCloud(cloud) => Some(cloud),
            _ => None,
        })
        .collect();
    assert_eq!(clouds.len(), 1);
    let cloud = clouds[0];
    assert_eq!(cloud.radius, 3.0);
    assert_eq!(cloud.duration, 600);
    assert_eq!(cloud.potion_duration_scale, 0.25);
    assert!((cloud.radius_per_tick - 4.0 / 600.0).abs() < 1.0e-6);
    assert_eq!(
        cloud.custom_particle,
        Some(crate::entity::cloud::dragon_breath_particle())
    );
    let contents = cloud.contents();
    let instant = contents
        .custom_effects
        .iter()
        .find(|effect| effect.effect.name() == "minecraft:instant_damage")
        .expect("instant damage");
    assert_eq!(
        (instant.details.amplifier, instant.details.duration),
        (1, 1)
    );
}

/// B26, v1 end fight: the breath cloud moves to the first living entity within four blocks of
/// the hit; a player in the fireball's way gets it at their feet.
#[test]
fn dragon_fireball_cloud_moves_to_the_hit_entity() {
    let mut world = world();
    add_player(&mut world, 5, Vec3::new(0.5, 64.0, 0.5));
    let id = spawn(
        &mut world,
        "minecraft:dragon_fireball",
        Vec3::new(0.5, 67.5, 0.5),
        Vec3::new(0.0, -1.0, 0.0),
    );
    accelerate(&mut world, id, 0.0);
    world.step(5);
    assert!(!present(&world, id));
    let (pos, cloud) = world
        .context_ref()
        .entities
        .iter()
        .find_map(|entity| match &entity.kind {
            EntityKind::AreaEffectCloud(cloud) => Some((entity.base.pos, cloud.clone())),
            _ => None,
        })
        .expect("a cloud");
    assert_eq!(pos, Vec3::new(0.5, 64.0, 0.5), "at the player's feet");
    assert_eq!(cloud.radius, 3.0);
}

/// `DragonFireball.onHit`: the cloud centres on the first living entity within four
/// blocks under `EntitySelector.NO_SPECTATORS` — an armor stand is a living entity, so
/// with no mob or player near, the cloud moves to the stand.
#[test]
fn dragon_fireball_cloud_moves_to_an_armor_stand() {
    let mut world = world();
    world.put(BlockPos::new(0, 64, 0), block("minecraft:stone"));
    world.put(BlockPos::new(2, 64, 0), block("minecraft:stone"));
    let type_id = types::type_id("minecraft:armor_stand").unwrap();
    let info = types::info(type_id).unwrap();
    let id = world.context().entity_ids.next();
    let base = EntityBase::new(
        id,
        0x7100 + u128::from(id.unsigned_abs()),
        type_id,
        Vec3::new(2.5, 65.0, 0.5),
        info.width,
        info.height,
    );
    add_fresh_entity(
        &mut world,
        Entity {
            base,
            kind: EntityKind::Static(crate::entity::static_entity::StaticEntity {
                raw: plank_nbt::Compound::new().with("id", "minecraft:armor_stand"),
            }),
        },
    );
    let id = spawn(
        &mut world,
        "minecraft:dragon_fireball",
        Vec3::new(0.5, 66.5, 0.5),
        Vec3::new(0.0, -1.0, 0.0),
    );
    accelerate(&mut world, id, 0.0);
    world.step(3);
    assert!(!present(&world, id));
    let pos = world
        .context_ref()
        .entities
        .iter()
        .find_map(|entity| match &entity.kind {
            EntityKind::AreaEffectCloud(_) => Some(entity.base.pos),
            _ => None,
        })
        .expect("a cloud");
    assert_eq!(pos, Vec3::new(2.5, 65.0, 0.5), "at the armor stand's feet");
}

/// MV-C: 26.4 removed the owner check from `DragonFireball.onHit`, so a fireball that hits
/// its owner still leaves the breath cloud (and is discarded); 26.3 skips the cloud and the
/// shot goes on. The fireball starts clear of the owner so that `leftOwner` latches first
/// (an un-left projectile never hits its owner).
#[test]
fn dragon_fireball_owner_hit_leaves_a_cloud_only_in_26_4() {
    use plank_data::{GameVersion, game_data};
    let run = || {
        let mut world = world();
        add_player(&mut world, 5, Vec3::new(0.5, 64.0, 0.5));
        let id = spawn(
            &mut world,
            "minecraft:dragon_fireball",
            Vec3::new(10.5, 65.0, 0.5),
            Vec3::new(-1.0, 0.0, 0.0),
        );
        accelerate(&mut world, id, 0.0);
        get_mut(&mut world, id).unwrap().common.owner = Some(5);
        world.step(15);
        let clouds = world
            .context_ref()
            .entities
            .iter()
            .filter(|entity| matches!(&entity.kind, EntityKind::AreaEffectCloud(_)))
            .count();
        (clouds, present(&world, id))
    };
    // 26.3: the hit is the owner, so no cloud and the fireball lives.
    assert_eq!(run(), (0, true));
    game_data::with_version(GameVersion::V26_4, || {
        // 26.4: the cloud is left and the fireball is discarded.
        assert_eq!(run(), (1, false));
    });
}

/// B26: a large fireball explodes where it hit with radius `ExplosionPower`: blocks break
/// with `mob_griefing` (the mob interaction) and stay without it; a player owner makes the
/// victims' source `player_explosion` (direct the fireball, causing the player).
#[test]
fn large_fireball_explodes_mob_rules() {
    for griefing in [true, false] {
        let mut world = world();
        world.context().rules.mob_griefing = griefing;
        let dirt = BlockPos::new(0, 64, 0);
        world.put(dirt, block("minecraft:dirt"));
        add_player(&mut world, 5, Vec3::new(40.5, 64.0, 0.5));
        add_player(&mut world, 6, Vec3::new(1.5, 65.0, 0.5));
        let id = spawn(
            &mut world,
            "minecraft:fireball",
            Vec3::new(0.5, 66.5, 0.5),
            Vec3::new(0.0, -1.0, 0.0),
        );
        accelerate(&mut world, id, 0.0);
        get_mut(&mut world, id).unwrap().common.owner = Some(5);
        world.step(3);
        assert!(!present(&world, id));
        let events = take_events(&mut world);
        let explode = events
            .iter()
            .position(|event| matches!(event, EntityEvent::Explode(_)))
            .unwrap();
        let EntityEvent::Explode(outcome) = &events[explode] else {
            unreachable!()
        };
        assert_eq!(outcome.radius, 1.0);
        assert_eq!(outcome.center, Vec3::new(0.5, 65.0, 0.5));
        assert_eq!(outcome.interacts_with_blocks, griefing);
        assert!(removed(&events[explode..], id));
        assert_eq!(world.state(dirt) == block("minecraft:dirt"), !griefing);
        let (source, _) = world.living(6).unwrap().last_damage.clone().unwrap();
        assert_eq!(source.kind, "minecraft:player_explosion");
        assert_eq!(source.direct, Some(EntityRef::Stored(id)));
        assert_eq!(source.causing, Some(EntityRef::Player(5)));
    }
    assert_eq!(explosion_source(3, None), None);
    assert_eq!(explosion_source(3, Some(EntityRef::Stored(9))), None);
}

/// A fireball a player owns (it deflected it) that hits a ghast kills it ("return to
/// sender"): the impact's hurt reaches a mob and the damage source names the player.
#[test]
fn a_returned_fireball_kills_the_ghast() {
    let mut world = world();
    add_player(&mut world, 5, Vec3::new(40.5, 64.0, 0.5));
    // A block below loads the chunk (a fireball over unloaded terrain is discarded).
    world.put(BlockPos::new(0, 40, 0), block("minecraft:stone"));
    let ghast = world.add_mob("minecraft:ghast", Vec3::new(0.5, 64.0, 0.5));
    let id = spawn(
        &mut world,
        "minecraft:fireball",
        Vec3::new(0.5, 70.5, 0.5),
        Vec3::new(0.0, -1.0, 0.0),
    );
    accelerate(&mut world, id, 0.0);
    get_mut(&mut world, id).unwrap().common.owner = Some(5);
    for _ in 0..12 {
        if !present(&world, id) {
            break;
        }
        world.step(1);
    }
    assert!(!present(&world, id));
    let dead = match &world.context_ref().entities.get(ghast) {
        None => true,
        Some(entity) => {
            matches!(&entity.kind, EntityKind::Mob(mob) if mob.living.is_dead_or_dying())
        }
    };
    assert!(dead, "the returned fireball kills the ghast");
}

/// 26.4 `AbstractHurtingProjectile.killIfTooHigh`: a hurting projectile whose block Y is
/// more than 30 above the level maximum is killed before it moves (a small or dragon
/// fireball is discarded, a large fireball and a wither skull explode where they are);
/// 26.3 has no such rule for these kinds (wind charges keep their own). At exactly
/// `maxY + 30` it flies on.
#[test]
fn hurting_projectiles_above_the_limit_die_in_26_4() {
    use plank_data::{GameVersion, game_data};
    let run = |name: &str| {
        let mut world = world();
        let max_y = world.min_y() + world.height() - 1;
        let limit = f64::from(max_y + 30);
        let id = spawn(
            &mut world,
            name,
            Vec3::new(0.5, limit + 1.5, 0.5),
            Vec3::new(0.1, 0.0, 0.0),
        );
        accelerate(&mut world, id, 0.0);
        world.step(1);
        let events = take_events(&mut world);
        let exploded = events
            .iter()
            .any(|event| matches!(event, EntityEvent::Explode(_)));
        (present(&world, id), exploded)
    };
    // 26.3: all four fly on.
    for name in [
        "minecraft:small_fireball",
        "minecraft:fireball",
        "minecraft:dragon_fireball",
        "minecraft:wither_skull",
    ] {
        assert_eq!(run(name), (true, false), "{name} in 26.3");
    }
    game_data::with_version(GameVersion::V26_4, || {
        assert_eq!(run("minecraft:small_fireball"), (false, false));
        assert_eq!(run("minecraft:dragon_fireball"), (false, false));
        assert_eq!(
            run("minecraft:fireball"),
            (false, true),
            "a large fireball explodes"
        );
        assert_eq!(
            run("minecraft:wither_skull"),
            (false, true),
            "a skull explodes"
        );
        // At exactly maxY + 30 the check does not fire.
        let mut world = world();
        let max_y = world.min_y() + world.height() - 1;
        let id = spawn(
            &mut world,
            "minecraft:small_fireball",
            Vec3::new(0.5, f64::from(max_y + 30) + 0.5, 0.5),
            Vec3::new(0.1, 0.0, 0.0),
        );
        world.step(1);
        assert!(present(&world, id), "at maxY + 30 it flies on");
    });
}

/// A cow wearing a chestplate (Thorns III when `thorns`), at the origin.
fn chest_cow(world: &mut MemoryWorld, thorns: bool) -> i32 {
    let cow = world.add_mob("minecraft:cow", Vec3::new(0.5, 64.0, 0.5));
    let chest = if thorns {
        crate::loot::tests::tool("minecraft:diamond_chestplate", &[("thorns", 3)])
    } else {
        crate::loot::tests::tool("minecraft:diamond_chestplate", &[])
    };
    match &mut world.context().entities.get_mut(cow).unwrap().kind {
        EntityKind::Mob(mob) => {
            mob.mob.equipment.set(
                plank_items::components::equippable::EquipmentSlot::Chest,
                chest,
            );
        }
        _ => unreachable!(),
    }
    cow
}

fn chest_damage(world: &MemoryWorld, cow: i32) -> i32 {
    match &world.context_ref().entities.get(cow).unwrap().kind {
        EntityKind::Mob(mob) => mob
            .mob
            .equipment
            .get(plank_items::components::equippable::EquipmentSlot::Chest)
            .damage(),
        _ => unreachable!(),
    }
}

fn mob_health(world: &MemoryWorld, id: i32) -> f32 {
    match &world.context_ref().entities.get(id).unwrap().kind {
        EntityKind::Mob(mob) => mob.living.health,
        _ => unreachable!(),
    }
}

/// One fireball of `kind` owned by a blaze hitting the chest cow: the cow's chestplate
/// damage and the blaze's health afterwards.
fn fireball_hit(kind: &str, seed: i64, thorns: bool) -> (i32, f32) {
    let mut world = world();
    world.seed_randoms(0, seed, 0);
    let blaze = world.add_mob("minecraft:blaze", Vec3::new(-10.5, 64.0, 0.5));
    let owner_uuid = world.context_ref().entities.get(blaze).unwrap().base.uuid;
    let cow = chest_cow(&mut world, thorns);
    let id = spawn(
        &mut world,
        kind,
        Vec3::new(-2.5, 65.0, 0.5),
        Vec3::new(1.0, 0.0, 0.0),
    );
    get_mut(&mut world, id).unwrap().common.owner = Some(owner_uuid);
    let hit = MoveHit::Entity(crate::entity::projectile::hit::EntityHit {
        entity: EntityRef::Stored(cow),
        location: Vec3::new(0.0, 65.0, 0.5),
    });
    let mut players = crate::entity::players::NoPlayers;
    if kind == "minecraft:fireball" {
        large_on_hit(&mut world, &mut players, id, &hit);
    } else {
        small_on_hit(&mut world, &mut players, id, &hit);
    }
    (chest_damage(&world, cow), mob_health(&world, blaze))
}

/// `SmallFireball.onHitEntity` and `LargeFireball.onHitEntity` run the victim's
/// post-attack effects: Thorns wears the cow's chestplate by 2 more than a plain one
/// and damages the blaze that fired the fireball when it triggers.
#[test]
fn fireball_hits_trigger_thorns() {
    for kind in ["minecraft:small_fireball", "minecraft:fireball"] {
        let mut triggered = false;
        for i in 0..200 {
            let seed = i * 7_919 + 3;
            let (thorns_wear, thorns_owner) = fireball_hit(kind, seed, true);
            let (plain_wear, plain_owner) = fireball_hit(kind, seed, false);
            if thorns_wear > plain_wear {
                assert_eq!(thorns_wear - plain_wear, 2, "{kind} seed {seed}");
                assert!(
                    thorns_owner < plain_owner,
                    "{kind}: Thorns damages the firing blaze"
                );
                triggered = true;
                break;
            }
        }
        assert!(triggered, "{kind}: Thorns triggers within 200 seeds");
    }
}

/// `Explosion.getIndirectSourceEntity`: a projectile's living owner is the indirect source, so
/// a returned fireball credits its player for the TNT it primes; a living source is itself (a
/// ghast's shot belongs to the ghast, a creeper's blast to the creeper).
#[test]
fn explosion_credit_follows_the_living_source() {
    fn chained_owner(level: &MemoryWorld) -> Option<EntityRef> {
        level
            .context_ref()
            .entities
            .iter()
            .find_map(|entity| match &entity.kind {
                EntityKind::PrimedTnt(tnt) => tnt.owner_ref,
                _ => None,
            })
    }
    /// A power-4 large fireball at the origin area owned by `owner`, with a TNT block beside
    /// it: the owner of the TNT its blast primes.
    fn fireball_blast(level: &mut MemoryWorld, owner: u128) -> Option<EntityRef> {
        let id = spawn(
            level,
            "minecraft:fireball",
            Vec3::new(0.5, 65.0, 0.5),
            Vec3::ZERO,
        );
        if let Some(projectile) = get_mut(level, id) {
            projectile.common.owner = Some(owner);
            let ProjectileKind::LargeFireball(fireball) = &mut projectile.kind else {
                panic!("a large fireball");
            };
            fireball.explosion_power = 4;
        }
        level.put(BlockPos::new(1, 65, 0), block("minecraft:tnt"));
        let players = level.memory_players().clone();
        large_explode(level, &players, id);
        chained_owner(level)
    }
    // A player returned the ghast's fireball.
    let mut level = world();
    add_player(&mut level, 900, Vec3::new(5.0, 65.0, 0.5));
    assert_eq!(
        fireball_blast(&mut level, 900),
        Some(EntityRef::Player(900)),
        "the returned fireball credits the player"
    );
    // A ghast's own shot.
    let mut level = world();
    let ghast = level.add_mob("minecraft:ghast", Vec3::new(5.0, 65.0, 0.5));
    let uuid = level.context_ref().entities.get(ghast).unwrap().base.uuid;
    assert_eq!(
        fireball_blast(&mut level, uuid),
        Some(EntityRef::Stored(ghast)),
        "the ghast's shot credits the ghast"
    );
    // A creeper's blast is its own indirect source.
    let mut level = world();
    let creeper = level.add_mob("minecraft:creeper", Vec3::new(0.5, 65.0, 0.5));
    level.put(BlockPos::new(1, 65, 0), block("minecraft:tnt"));
    explosion::explode(
        &mut level,
        ExplosionParams {
            center: Vec3::new(0.5, 65.0, 0.5),
            radius: 3.0,
            fire: false,
            interaction: explosion::BlockInteraction::Destroy,
            source: Some(EntityRef::Stored(creeper)),
            damage_source: None,
            damage: ExplosionDamage::DEFAULT,
            particles: ExplosionVisuals::DEFAULT,
            sets_impulse: false,
            indirect_source: None,
        },
    );
    assert_eq!(chained_owner(&level), Some(EntityRef::Stored(creeper)));
}

/// The generic construction (summon, load from disk) stores the rule through
/// `Projectile::on_constructed`, and the hit reads the stored value: a rule changed before the
/// hit does not change the fire part of a large fireball's explosion.
#[test]
fn a_constructed_fireballs_hit_uses_the_stored_rule() {
    fn fire(constructed: bool, at_hit: bool) -> usize {
        // Two stone layers: with the blocks destroyed the fire of the lower one's crater
        // still finds solid ground, so both interactions can show fire.
        let mut level = world();
        for y in 63..65 {
            for x in -4..5 {
                for z in -4..5 {
                    level.put(BlockPos::new(x, y, z), block("minecraft:stone"));
                }
            }
        }
        let id = spawn(
            &mut level,
            "minecraft:fireball",
            Vec3::new(0.5, 65.5, 0.5),
            Vec3::ZERO,
        );
        if let Some(projectile) = get_mut(&mut level, id) {
            let ProjectileKind::LargeFireball(fireball) = &mut projectile.kind else {
                panic!("a large fireball");
            };
            fireball.explosion_power = 4;
            projectile.on_constructed(constructed);
        }
        level.context().rules.mob_griefing = at_hit;
        let players = level.memory_players().clone();
        large_explode(&mut level, &players, id);
        (-4..5)
            .flat_map(|x| (-4..5).flat_map(move |z| (64..68).map(move |y| BlockPos::new(x, y, z))))
            .filter(|&pos| {
                crate::blocks::families::state::name(level.state(pos)) == "minecraft:fire"
            })
            .count()
    }
    // Constructed with the rule on, off at the hit: fire.
    assert!(fire(true, false) > 0);
    // Constructed with the rule off, on at the hit: no fire.
    assert_eq!(fire(false, true), 0);
}
