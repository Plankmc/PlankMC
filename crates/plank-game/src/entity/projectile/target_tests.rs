//! What projectiles hit: `Entity.isPickable` for every kind of record, and what a hit does to
//! the targets that are neither players nor mobs.

#![allow(clippy::unwrap_used, clippy::float_cmp, reason = "test data")]

use plank_nbt::{Compound, Tag};
use plank_types::{GameMode, Vec3};

use super::*;
use crate::entity::events::EntityEvent;
use crate::entity::nbt::{Decoded, decode};
use crate::entity::players::NoPlayers;
use crate::entity::{EntityBase, add_fresh_entity, types};
use crate::world::memory::MemoryWorld;

const AT: Vec3 = Vec3::new(2.5, 64.0, 0.5);

fn world() -> MemoryWorld {
    plank_mojang::testing::install_registries().expect("official server jar");
    let mut world = MemoryWorld::new();
    let (min_y, height) = (world.min_y(), world.height());
    world.context().entities.set_height(min_y, height);
    world
}

/// The record a stored `name` at `pos` with the keys of `extra` decodes into.
fn stored(world: &mut MemoryWorld, name: &str, pos: Vec3, extra: &Compound) -> i32 {
    let mut saved = Compound::new().with("id", name).with(
        "Pos",
        Tag::List(vec![
            Tag::Double(pos.x),
            Tag::Double(pos.y),
            Tag::Double(pos.z),
        ]),
    );
    for (key, value) in extra.iter() {
        saved.insert(key, value.clone());
    }
    let Decoded::Record(mut record) = decode(&saved) else {
        panic!("{name} decodes into a record");
    };
    record.base.id = world.context().entity_ids.next();
    record.base.uuid = 0x9000 + u128::from(record.base.id.unsigned_abs());
    add_fresh_entity(world, *record)
}

/// The block-attached `name` in the block at [`AT`], its front facing west.
fn hanging(world: &mut MemoryWorld, name: &str, extra: Compound) -> i32 {
    let mut extra = extra.with("block_pos", Tag::IntArray(vec![2, 64, 0]));
    let pos = if name.ends_with("frame") {
        extra = extra.with("Facing", 4_i8);
        Vec3::new(2.968_75, 64.5, 0.5)
    } else if name.ends_with("painting") {
        extra = extra.with("facing", 1_i8);
        Vec3::new(2.968_75, 64.5, 0.5)
    } else {
        Vec3::new(2.5, 64.375, 0.5)
    };
    stored(world, name, pos, &extra)
}

/// A projectile of type `name` flying along +x from x = 0.5 at `speed`, without gravity.
fn shot(world: &mut MemoryWorld, name: &str, y: f64, speed: f64) -> i32 {
    let type_id = types::type_id(name).unwrap();
    let info = types::info(type_id).unwrap();
    let id = world.context().entity_ids.next();
    let pos = Vec3::new(0.5, y, 0.5);
    let mut base = EntityBase::new(id, 0x7000, type_id, pos, info.width, info.height);
    base.motion = Vec3::new(speed, 0.0, 0.0);
    base.no_gravity = true;
    let kind = EntityKind::Projectile(Box::new(Projectile::for_type(name).unwrap()));
    add_fresh_entity(world, Entity { base, kind })
}

fn record(world: &MemoryWorld, id: i32) -> Option<&Entity> {
    world.context_ref().entities.get(id)
}

fn damage(world: &MemoryWorld, id: i32) -> f32 {
    match &record(world, id).unwrap().kind {
        EntityKind::Vehicle(vehicle) => vehicle.damage,
        _ => panic!("not a vehicle"),
    }
}

#[test]
fn pickable_as_officially() {
    let mut world = world();
    let attached = Compound::new().with("block_pos", Tag::IntArray(vec![2, 64, 0]));
    let marker = Compound::new().with("Marker", true);
    let none = Compound::new();
    for (name, extra, expected) in [
        ("minecraft:oak_boat", &none, true),
        ("minecraft:minecart", &none, true),
        ("minecraft:tnt_minecart", &none, true),
        ("minecraft:armor_stand", &none, true),
        ("minecraft:armor_stand", &marker, false),
        ("minecraft:end_crystal", &none, true),
        ("minecraft:item_frame", &attached, true),
        ("minecraft:glow_item_frame", &attached, true),
        ("minecraft:painting", &attached, true),
        ("minecraft:leash_knot", &attached, true),
        ("minecraft:cushion", &attached, true),
        ("minecraft:item_display", &none, false),
        ("minecraft:marker", &none, false),
    ] {
        let id = stored(&mut world, name, AT, extra);
        assert_eq!(
            is_pickable(&world, &NoPlayers, EntityRef::Stored(id)),
            expected,
            "{name} {extra:?}"
        );
    }
    let dragon = world.add_mob("minecraft:ender_dragon", AT);
    assert!(!is_pickable(&world, &NoPlayers, EntityRef::Stored(dragon)));
    // A dying mob is pickable but no projectile hits it (`LivingEntity.isAlive`).
    let cow = world.add_mob("minecraft:cow", AT);
    let cow_ref = EntityRef::Stored(cow);
    assert!(can_be_hit_by_projectile(&world, &NoPlayers, cow_ref));
    if let Some(EntityKind::Mob(mob)) = world.context().entities.get_mut(cow).map(|e| &mut e.kind) {
        mob.living.health = 0.0;
    }
    assert!(is_pickable(&world, &NoPlayers, cow_ref));
    assert!(!can_be_hit_by_projectile(&world, &NoPlayers, cow_ref));
}

/// An arrow of speed 1.5 deals 3: a vehicle takes it and stays, everything else is gone.
#[test]
fn an_arrow_hits_every_kind_of_target() {
    for name in ["minecraft:oak_boat", "minecraft:minecart"] {
        let mut world = world();
        let target = stored(&mut world, name, AT, &Compound::new());
        let arrow = shot(&mut world, "minecraft:arrow", 64.2, 1.5);
        world.step(3);
        assert!(record(&world, arrow).is_none(), "{name}");
        assert!(damage(&world, target) > 0.0, "{name}");
    }
    for name in ["minecraft:armor_stand", "minecraft:end_crystal"] {
        let mut world = world();
        let target = stored(&mut world, name, AT, &Compound::new());
        let arrow = shot(&mut world, "minecraft:arrow", 64.4, 1.5);
        world.step(3);
        assert!(record(&world, target).is_none(), "{name}");
        assert!(record(&world, arrow).is_none(), "{name}");
    }
    for name in [
        "minecraft:item_frame",
        "minecraft:painting",
        "minecraft:leash_knot",
    ] {
        let mut world = world();
        let target = hanging(&mut world, name, Compound::new());
        let arrow = shot(&mut world, "minecraft:arrow", 64.5, 1.5);
        world.step(3);
        assert!(record(&world, target).is_none(), "{name}");
        assert!(record(&world, arrow).is_none(), "{name}");
    }
}

#[test]
fn a_refused_hurt_deflects_and_a_marker_stand_is_passed() {
    let mut world = world();
    let invulnerable = Compound::new().with("Invulnerable", true);
    stored(&mut world, "minecraft:oak_boat", AT, &invulnerable);
    let arrow = shot(&mut world, "minecraft:arrow", 64.2, 1.5);
    world.step(2);
    assert!(record(&world, arrow).unwrap().base.motion.x < 0.0);

    let mut world = self::world();
    let marker = Compound::new().with("Marker", true);
    let stand = stored(&mut world, "minecraft:armor_stand", AT, &marker);
    let arrow = shot(&mut world, "minecraft:arrow", 64.0, 1.5);
    world.step(3);
    assert!(record(&world, stand).is_some());
    assert!(record(&world, arrow).unwrap().base.pos.x > 3.0);
}

#[test]
fn a_snowball_wobbles_a_boat_and_leaves_a_stand() {
    let mut world = world();
    let boat = stored(&mut world, "minecraft:oak_boat", AT, &Compound::new());
    let ball = shot(&mut world, "minecraft:snowball", 64.2, 1.0);
    world.step(3);
    assert!(record(&world, ball).is_none());
    assert_eq!(damage(&world, boat), 0.0);
    let EntityKind::Vehicle(vehicle) = &record(&world, boat).unwrap().kind else {
        panic!("not a vehicle");
    };
    assert!(vehicle.hurt_time > 0);

    let mut world = self::world();
    let stand = stored(&mut world, "minecraft:armor_stand", AT, &Compound::new());
    let ball = shot(&mut world, "minecraft:snowball", 64.5, 1.0);
    world.step(3);
    assert!(record(&world, ball).is_none());
    assert!(record(&world, stand).is_some());
}

/// `source.getEntity()` with `instabuild`: the vehicle goes without its item.
#[test]
fn a_creative_players_snowball_discards_a_boat() {
    let mut world = world();
    let mut facts = crate::world::PlayerFacts::standing(500, Vec3::new(-3.0, 64.0, 0.5));
    facts.game_mode = GameMode::Creative;
    world.add_player(facts);
    let boat = stored(&mut world, "minecraft:oak_boat", AT, &Compound::new());
    let ball = shot(&mut world, "minecraft:snowball", 64.2, 1.0);
    get_mut(&mut world, ball).unwrap().common.owner = Some(500);
    world.step(3);
    assert!(record(&world, boat).is_none());
    assert!(
        !world
            .context_ref()
            .entities
            .iter()
            .any(|e| matches!(e.kind, EntityKind::Item(_)))
    );
}

#[test]
fn fireballs_and_wind_charges_hurt_records() {
    let mut world = world();
    let cart = stored(&mut world, "minecraft:minecart", AT, &Compound::new());
    shot(&mut world, "minecraft:fireball", 64.0, 1.0);
    world.step(4);
    assert!(record(&world, cart).is_none(), "6 damage breaks a minecart");

    let mut world = self::world();
    let frame = hanging(&mut world, "minecraft:item_frame", Compound::new());
    let charge = shot(&mut world, "minecraft:wind_charge", 64.5, 1.0);
    world.step(4);
    assert!(record(&world, charge).is_none());
    assert!(record(&world, frame).is_none());

    let mut world = self::world();
    let crystal = stored(&mut world, "minecraft:end_crystal", AT, &Compound::new());
    let charge = shot(&mut world, "minecraft:wind_charge", 64.5, 1.0);
    world.step(5);
    assert!(record(&world, crystal).is_some());
    assert!(record(&world, charge).unwrap().base.pos.x > 4.0);
}

#[test]
fn a_small_fireball_burns_what_it_hurts_only() {
    let mut world = world();
    let cow = world.add_mob("minecraft:cow", AT);
    shot(&mut world, "minecraft:small_fireball", 64.5, 1.0);
    world.step(3);
    assert!(record(&world, cow).unwrap().base.remaining_fire_ticks > 0);

    let mut world = self::world();
    let invulnerable = Compound::new().with("Invulnerable", true);
    let cart = stored(&mut world, "minecraft:minecart", AT, &invulnerable);
    shot(&mut world, "minecraft:small_fireball", 64.2, 1.0);
    world.step(3);
    assert!(record(&world, cart).unwrap().base.remaining_fire_ticks <= 0);
}

/// A burst that deals no damage pushes an armor stand.
#[test]
fn an_explosion_pushes_an_armor_stand() {
    let mut world = world();
    let stand = stored(&mut world, "minecraft:armor_stand", AT, &Compound::new());
    let center = Vec3::new(1.5, 64.0, 0.5);
    crate::entity::projectile::wind_charge::burst(&mut world, center, None);
    assert!(record(&world, stand).unwrap().base.motion.x > 0.0);
}

/// A frame broken with a map in it drops the map's marker.
#[test]
fn a_broken_frame_reports_its_map() {
    use plank_items::{ComponentType, ComponentValue, ItemId, ItemStack};

    let mut world = world();
    let frame = hanging(&mut world, "minecraft:item_frame", Compound::new());
    let mut map = ItemStack::of(ItemId::from_name("minecraft:filled_map").unwrap(), 1);
    map.set(ComponentType::MAP_ID, ComponentValue::Int(7));
    if let Some(EntityKind::Static(stored)) =
        world.context().entities.get_mut(frame).map(|e| &mut e.kind)
    {
        stored.set_frame_item(&map);
    }
    shot(&mut world, "minecraft:arrow", 64.5, 1.5);
    world.step(3);
    assert!(
        world
            .context()
            .events
            .entities
            .take()
            .iter()
            .any(|event| matches!(
                event,
                EntityEvent::FramedMapRemoved { map: 7, entity, .. } if *entity == frame
            ))
    );
}

/// A player's shot that meets a part of the ender dragon hurts the dragon (`EnderDragonPart`
/// passes the hit on to its parent) and does not bounce off. A cow in the same place is the
/// control.
#[test]
fn a_players_shot_hurts_the_ender_dragon() {
    // The memory level's players answer to their entity id as their UUID.
    const OWNER: u128 = 9000;
    let health = |world: &MemoryWorld, id: i32| match &record(world, id).unwrap().kind {
        EntityKind::Mob(mob) => mob.living.health,
        _ => panic!("not a mob"),
    };
    let mut wrong = Vec::new();
    for target in ["minecraft:cow", "minecraft:ender_dragon"] {
        for name in [
            "minecraft:arrow",
            "minecraft:spectral_arrow",
            "minecraft:trident",
            "minecraft:fireball",
            "minecraft:wind_charge",
        ] {
            let mut world = world();
            world.context().rules.mob_griefing = false;
            let mut player = crate::world::PlayerFacts::standing(9000, Vec3::new(-40.5, 64.0, 0.5));
            player.uuid = OWNER;
            world.add_player(player);
            let victim = world.add_mob(target, Vec3::new(20.5, 100.0, 0.5));
            world.step(1);
            // The box to aim at: the cow's own, or the dragon's body part.
            let aim = if target == "minecraft:cow" {
                record(&world, victim).unwrap().bounding_box()
            } else {
                let store = &world.context_ref().entities;
                let part = store
                    .part_ids(victim)
                    .iter()
                    .filter_map(|id| store.part(*id))
                    .max_by(|a, b| {
                        let width = |bounds: &[f64; 6]| bounds[3] - bounds[0];
                        width(&a.bounds).total_cmp(&width(&b.bounds))
                    });
                part.expect("the dragon has its parts").bounds
            };
            let before = health(&world, victim);
            let y = f64::midpoint(aim[1], aim[4]);
            let shot = shot(&mut world, name, y, 1.5);
            let from = Vec3::new(aim[0] - 1.0, y, f64::midpoint(aim[2], aim[5]));
            let entity = world.context().entities.get_mut(shot).unwrap();
            entity.base.pos = from;
            entity.base.old_pos = from;
            if let EntityKind::Projectile(projectile) = &mut entity.kind {
                projectile.common.owner = Some(OWNER);
                projectile.common.left_owner = true;
            }
            world.context().entities.moved(shot);
            world.step(3);
            let after = record(&world, victim).map_or(0.0, |_| health(&world, victim));
            // A fireball is fire damage, which the dragon and its parts are immune to
            // (`EnderDragonPart.hurtServer`, `Entity.isInvulnerableToBase`).
            let hurts = !(target == "minecraft:ender_dragon" && name == "minecraft:fireball");
            if (after < before) != hurts {
                wrong.push(format!("{name} on {target}: health {before} stays {after}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// The health of the stored mob `id`.
fn health_of(world: &MemoryWorld, id: i32) -> f32 {
    match &record(world, id).unwrap().kind {
        EntityKind::Mob(mob) => mob.living.health,
        _ => panic!("not a mob"),
    }
}

/// What became of one shot at the dragon's body.
struct Struck {
    /// The dragon's health lost.
    lost: f32,
    /// The projectile, when it is still in the level: its motion along x and its fire ticks.
    left: Option<(f64, i32)>,
}

/// Fires `name` along +x at the body part of a dragon in `phase`; the shooter is a player, or
/// a skeleton when `by_a_mob`.
fn shot_at_the_dragon(
    name: &str,
    phase: crate::entity::mob::kinds::ender_dragon::phases::DragonPhase,
    by_a_mob: bool,
) -> Struck {
    shots_at_the_dragon(name, phase, by_a_mob, 1).1
}

/// [`shot_at_the_dragon`] with `count` shots one after the other, two ticks apart: what the
/// first and the last of them did.
fn shots_at_the_dragon(
    name: &str,
    phase: crate::entity::mob::kinds::ender_dragon::phases::DragonPhase,
    by_a_mob: bool,
    count: usize,
) -> (Struck, Struck) {
    let mut world = world();
    world.context().rules.mob_griefing = false;
    world.context().environment.difficulty = 2;
    let mut player = crate::world::PlayerFacts::standing(9000, Vec3::new(-40.5, 64.0, 0.5));
    player.uuid = 9000;
    world.add_player(player);
    let skeleton = world.add_mob("minecraft:skeleton", Vec3::new(-30.5, 64.0, 0.5));
    let dragon = world.add_mob("minecraft:ender_dragon", Vec3::new(20.5, 100.0, 0.5));
    crate::entity::mob::kinds::ender_dragon::record::set_phase(&mut world, dragon, phase);
    world.step(1);
    let owner = if by_a_mob {
        record(&world, skeleton).unwrap().base.uuid
    } else {
        9000
    };
    let mut struck = Vec::new();
    for _ in 0..count {
        let aim = {
            let store = &world.context_ref().entities;
            store
                .part(store.part_ids(dragon)[2])
                .expect("the body part")
                .bounds
        };
        let before = health_of(&world, dragon);
        let y = f64::midpoint(aim[1], aim[4]);
        let id = shot(&mut world, name, y, 1.5);
        let from = Vec3::new(aim[0] - 1.0, y, f64::midpoint(aim[2], aim[5]));
        let entity = world.context().entities.get_mut(id).unwrap();
        entity.base.pos = from;
        entity.base.old_pos = from;
        if let EntityKind::Projectile(projectile) = &mut entity.kind {
            projectile.common.owner = Some(owner);
            projectile.common.left_owner = true;
        }
        world.context().entities.moved(id);
        world.step(2);
        struck.push(Struck {
            lost: before - health_of(&world, dragon),
            left: record(&world, id)
                .map(|entity| (entity.base.motion.x, entity.base.remaining_fire_ticks)),
        });
    }
    let last = struck.pop().expect("a shot");
    let first = struck.into_iter().next().unwrap_or(Struck {
        lost: last.lost,
        left: last.left,
    });
    (first, last)
}

/// Every projectile a player sends at a part is the dragon's hit by the part's rule, as
/// `EnderDragonPart.hurtServer`: what deals damage takes health, and what answers "hurt" does
/// not bounce. Fireballs (fire, to which the dragon is immune), snowballs and eggs deal
/// nothing, and the llama's spit flies on after a hit (`LlamaSpit.onHitEntity`).
#[test]
fn every_shot_at_a_dragon_part_is_the_dragons() {
    use crate::entity::mob::kinds::ender_dragon::phases::DragonPhase::HoldingPattern;

    let mut wrong = Vec::new();
    // Name, whether health is lost, whether the projectile stays.
    for (name, hurts, stays) in [
        ("minecraft:arrow", true, false),
        ("minecraft:spectral_arrow", true, false),
        ("minecraft:trident", true, true),
        ("minecraft:fireball", false, false),
        ("minecraft:small_fireball", false, false),
        ("minecraft:wind_charge", true, false),
        ("minecraft:wither_skull", true, false),
        ("minecraft:llama_spit", true, true),
        ("minecraft:snowball", false, false),
        ("minecraft:egg", false, false),
    ] {
        let struck = shot_at_the_dragon(name, HoldingPattern, false);
        if (struck.lost > 0.0) != hurts || struck.left.is_some() != stays {
            wrong.push(format!(
                "{name}: lost {} left {:?}",
                struck.lost, struck.left
            ));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// A mob's arrow takes no health (only players and explosions do), yet the part answers
/// "hurt": the arrow is spent, not bounced.
#[test]
fn a_mobs_arrow_is_spent_on_the_dragon() {
    use crate::entity::mob::kinds::ender_dragon::phases::DragonPhase::HoldingPattern;

    let struck = shot_at_the_dragon("minecraft:arrow", HoldingPattern, true);
    assert_eq!(struck.lost, 0.0);
    assert_eq!(struck.left, None);
}

/// The second arrow inside the hurt cooldown takes no health, and is spent all the same.
#[test]
fn a_second_arrow_inside_the_cooldown_is_spent_too() {
    use crate::entity::mob::kinds::ender_dragon::phases::DragonPhase::HoldingPattern;

    let (first, second) = shots_at_the_dragon("minecraft:arrow", HoldingPattern, false, 2);
    assert!(first.lost > 0.0);
    assert_eq!(first.left, None);
    assert_eq!(second.lost, 0.0);
    assert_eq!(second.left, None);
}

/// A part refuses fire outright, the dragon being immune to it: the answer is "not hurt".
#[test]
fn a_part_answers_not_hurt_to_fire() {
    use crate::entity::mob::living::part_takes;

    let mut world = world();
    let dragon = world.add_mob("minecraft:ender_dragon", Vec3::new(20.5, 100.0, 0.5));
    world.step(1);
    let part = world.context_ref().entities.part_ids(dragon)[2];
    let takes = |kind: &str| {
        let source = crate::living::damage::DamageSource::of(kind);
        part_takes(&world, part, &source, 6.0)
    };
    assert!(takes("minecraft:arrow"));
    assert!(!takes("minecraft:fireball"));
    assert!(!takes("minecraft:unattributed_fireball"));
}

/// The hover counts as sitting, but its phase is not a sitting one (`DragonHoverPhase`): it
/// refuses nothing.
#[test]
fn a_hovering_dragon_takes_arrows() {
    use crate::entity::mob::kinds::ender_dragon::phases::DragonPhase::Hovering;

    let struck = shot_at_the_dragon("minecraft:arrow", Hovering, false);
    assert!(struck.lost > 0.0);
    assert_eq!(struck.left, None);
}

/// A dying dragon answers "not hurt": the arrow bounces.
#[test]
fn a_dying_dragon_returns_arrows() {
    use crate::entity::mob::kinds::ender_dragon::phases::DragonPhase::Dying;

    let struck = shot_at_the_dragon("minecraft:arrow", Dying, false);
    assert_eq!(struck.lost, 0.0);
    let (motion, _) = struck.left.expect("bounced, still there");
    assert!(motion < 0.0, "{motion}");
}

/// The shot that starts the dying flight is the kill: the player is credited once, by that
/// shot, and the next arrow adds nothing.
#[test]
fn the_shot_that_starts_the_dying_flight_is_the_kill() {
    use crate::entity::mob::kinds::ender_dragon::phases::DragonPhase::HoldingPattern;
    use crate::entity::mob::kinds::ender_dragon::record;

    let mut world = world();
    let mut player = crate::world::PlayerFacts::standing(9000, Vec3::new(-40.5, 64.0, 0.5));
    player.uuid = 9000;
    world.add_player(player);
    let dragon = world.add_mob("minecraft:ender_dragon", Vec3::new(20.5, 100.0, 0.5));
    record::set_phase(&mut world, dragon, HoldingPattern);
    world.step(1);
    if let Some(EntityKind::Mob(mob)) = world
        .context()
        .entities
        .get_mut(dragon)
        .map(|e| &mut e.kind)
    {
        mob.living.health = 1.0;
    }
    let _ = world.context().events.entities.take();
    for _ in 0..2 {
        let aim = {
            let store = &world.context_ref().entities;
            store
                .part(store.part_ids(dragon)[2])
                .expect("the body")
                .bounds
        };
        let y = f64::midpoint(aim[1], aim[4]);
        let id = shot(&mut world, "minecraft:arrow", y, 1.5);
        let from = Vec3::new(aim[0] - 1.0, y, f64::midpoint(aim[2], aim[5]));
        let entity = world.context().entities.get_mut(id).unwrap();
        entity.base.pos = from;
        entity.base.old_pos = from;
        if let EntityKind::Projectile(projectile) = &mut entity.kind {
            projectile.common.owner = Some(9000);
            projectile.common.left_owner = true;
        }
        world.context().entities.moved(id);
        world.step(2);
    }
    let dying = record::of(&world, dragon).map(|data| data.phases.current);
    assert_eq!(
        dying,
        Some(crate::entity::mob::kinds::ender_dragon::phases::DragonPhase::Dying)
    );
    let kills = world
        .context_ref()
        .events
        .entities
        .events()
        .iter()
        .filter(|event| matches!(event, EntityEvent::PlayerKilledEntity { player: 9000, .. }))
        .count();
    assert_eq!(kills, 1);
}

/// A sitting dragon refuses arrows, tridents and the player's wind charge and sets the arrow
/// alight (`AbstractDragonSittingPhase.onHurt`): it bounces back burning, in both versions.
#[test]
fn a_perched_dragon_burns_and_returns_arrows() {
    use crate::entity::mob::kinds::ender_dragon::phases::DragonPhase::SittingScanning;
    use plank_data::{GameVersion, game_data};

    for version in [GameVersion::V26_3, GameVersion::V26_4] {
        game_data::with_version(version, || {
            for name in [
                "minecraft:arrow",
                "minecraft:spectral_arrow",
                "minecraft:trident",
            ] {
                let struck = shot_at_the_dragon(name, SittingScanning, false);
                assert_eq!(struck.lost, 0.0, "{version:?} {name}");
                let (motion, fire) = struck.left.expect("bounced, still there");
                assert!(motion < 0.0, "{version:?} {name}: {motion}");
                assert!(fire > 0, "{version:?} {name}: it burns");
            }
        });
    }
}
