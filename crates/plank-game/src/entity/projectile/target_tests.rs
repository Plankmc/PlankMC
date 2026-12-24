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
