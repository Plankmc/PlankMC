//! The trackers' view of projectiles and clouds (M10b design B5, B16): owner data, the arrow
//! rule, `projectile_power` bundles, the kinds' synched values in the bundle and again,
//! `sound_entity` and `game_event` to one player, persistence with the chunk and `/summon`.

#![allow(
    clippy::float_cmp,
    clippy::unwrap_used,
    reason = "exact values in tests"
)]

use std::sync::Arc;
use std::time::Instant;

use plank_data::entities::{entity_type_id, entity_type_named};
use plank_game::entity::cloud::AreaEffectCloud;
use plank_game::entity::events::EntityEvent;
use plank_game::entity::projectile::{Projectile, ProjectileKind};
use plank_game::entity::{Entity, EntityBase, EntityKind};
use plank_game::world::events::SoundSource;
use plank_items::components::potion::PotionContents;
use plank_items::components::{ComponentType, ComponentValue};
use plank_items::registry::Ref;
use plank_items::{ItemId, ItemStack};
use plank_nbt::{Compound, Tag};
use plank_ports::testing::MemoryStorage;
use plank_ports::{EntityLoadResult, JoinRequest, StoredEntities};
use plank_protocol::ids::play::clientbound as cb;
use plank_protocol::packets::play::entity::SoundEntity;
use plank_protocol::packets::play::particles::ParticleOptions;
use plank_protocol::packets::play::{
    self, AddEntity, EntityDataItem, EntityDataValue, GameEvent, MoveEntityPosRot, ProjectilePower,
    SetEntityData, SetEntityMotion,
};
use plank_types::{ChunkPos, GameProfile, Vec3};

use super::super::super::chunks::EntitySlot;
use super::super::super::tests::{Channel, Recorder, pump};
use super::super::super::{Inbound, ServerState};
use super::super::tests::{decode, doubles, key, packets, ready, save_and_write};
use super::potion_color;

fn clear(recorder: &Recorder) {
    recorder.0.lock().unwrap().clear();
}

/// A fresh record of projectile type `name` at `pos` (no owner, no motion, no gravity),
/// edited by `edit`.
pub(in crate::game) fn projectile_record(
    name: &str,
    pos: Vec3,
    edit: impl FnOnce(&mut Entity),
) -> Entity {
    let info = entity_type_named(name).unwrap();
    let type_id = i32::from(entity_type_id(name).unwrap());
    let mut entity = Entity {
        base: EntityBase::new(0, 0, type_id, pos, info.width, info.height),
        kind: EntityKind::Projectile(Box::new(Projectile::for_type(name).unwrap())),
    };
    entity.base.no_gravity = true;
    edit(&mut entity);
    entity
}

fn projectile_mut(state: &mut ServerState, id: i32) -> &mut Entity {
    state.block_changes.context.entities.get_mut(id).unwrap()
}

fn kind_mut(entity: &mut Entity) -> &mut ProjectileKind {
    match &mut entity.kind {
        EntityKind::Projectile(projectile) => &mut projectile.kind,
        _ => panic!("not a projectile"),
    }
}

/// The packets sent since the last clear that concern entity `id` (bundle delimiters kept).
fn of(recorder: &Recorder, id: i32) -> Vec<(i32, Vec<u8>)> {
    packets(recorder)
        .into_iter()
        .filter(|(kind, body)| match *kind {
            cb::BUNDLE_DELIMITER => true,
            cb::ADD_ENTITY => decode::<AddEntity>(body).entity_id.0 == id,
            cb::SET_ENTITY_DATA => decode::<SetEntityData>(body).entity_id.0 == id,
            cb::SET_ENTITY_MOTION => decode::<SetEntityMotion>(body).entity_id.0 == id,
            cb::PROJECTILE_POWER => decode::<ProjectilePower>(body).entity_id.0 == id,
            cb::MOVE_ENTITY_POS_ROT => decode::<MoveEntityPosRot>(body).entity_id.0 == id,
            _ => false,
        })
        .collect()
}

fn kinds(sent: &[(i32, Vec<u8>)]) -> Vec<i32> {
    sent.iter().map(|(k, _)| *k).collect()
}

/// The `set_entity_data` items sent for entity `id`, one list per packet.
fn data_items(recorder: &Recorder, id: i32) -> Vec<Vec<EntityDataItem>> {
    packets(recorder)
        .into_iter()
        .filter(|(kind, _)| *kind == cb::SET_ENTITY_DATA)
        .map(|(_, body)| decode::<SetEntityData>(&body))
        .filter(|data| data.entity_id.0 == id)
        .map(|data| data.items)
        .collect()
}

fn add_entity(recorder: &Recorder, id: i32) -> AddEntity {
    packets(recorder)
        .into_iter()
        .filter(|(kind, _)| *kind == cb::ADD_ENTITY)
        .map(|(_, body)| decode::<AddEntity>(&body))
        .find(|add| add.entity_id.0 == id)
        .expect("add_entity")
}

/// A second player (connection 2, "Bravo") placed and loaded beside the first.
pub(in crate::game) fn second_player(
    state: &mut ServerState,
    storage: &MemoryStorage,
    channel: &Channel,
) -> Recorder {
    let recorder = Recorder::default();
    state.handle(
        Inbound::Join(JoinRequest {
            connection: 2,
            profile: GameProfile::offline("Bravo"),
            client_info: None,
            latency_ms: 0,
            address: None,
            sink: Box::new(recorder.clone()),
        }),
        Instant::now(),
    );
    pump(state, storage, channel);
    state.tick(Instant::now());
    pump(state, storage, channel);
    state.tick(Instant::now());
    state.handle_packet(2, play::Serverbound::PlayerLoaded(play::PlayerLoaded));
    recorder
}

#[test]
fn owner_id_in_add_entity_data() {
    let (mut state, _storage, _channel, recorder) = ready(|_| {});
    let owner = state.players[&1].uuid().as_u128();
    let player_id = state.players[&1].entity_id();
    let owned = projectile_record("minecraft:arrow", Vec3::new(0.5, -50.0, 0.5), |e| {
        if let EntityKind::Projectile(p) = &mut e.kind {
            p.common.owner = Some(owner);
        }
    });
    let owned = state.add_store_entity(owned);
    assert_eq!(add_entity(&recorder, owned).data.0, player_id);

    // No owner, or an owner that is not in the level: 0.
    let alone = projectile_record("minecraft:snowball", Vec3::new(1.5, -50.0, 0.5), |_| {});
    let alone = state.add_store_entity(alone);
    let stranger = projectile_record("minecraft:egg", Vec3::new(2.5, -50.0, 0.5), |e| {
        if let EntityKind::Projectile(p) = &mut e.kind {
            p.common.owner = Some(0x1234);
        }
    });
    let stranger = state.add_store_entity(stranger);
    assert_eq!(add_entity(&recorder, alone).data.0, 0);
    assert_eq!(add_entity(&recorder, stranger).data.0, 0);
}

#[test]
fn arrow_updates_position_and_rotation() {
    let (mut state, _storage, _channel, recorder) = ready(|_| {});
    let arrow = projectile_record("minecraft:arrow", Vec3::new(0.5, -50.0, 0.5), |_| {});
    let arrow = state.add_store_entity(arrow);
    let snowball = projectile_record("minecraft:snowball", Vec3::new(1.5, -50.0, 0.5), |_| {});
    let snowball = state.add_store_entity(snowball);
    // The first update is the forced position sync.
    state.tick_entity_trackers();
    // Both move without turning: the arrow sends position and rotation, the snowball its
    // position only (at their next update: arrows every 20 ticks, throwables every 10).
    for id in [arrow, snowball] {
        projectile_mut(&mut state, id).base.pos.x += 0.25;
    }
    clear(&recorder);
    for _ in 0..20 {
        state.tick_entity_trackers();
    }
    let sent = kinds(&packets(&recorder));
    assert!(sent.contains(&cb::MOVE_ENTITY_POS), "{sent:?}");
    let pos_rot: Vec<MoveEntityPosRot> = packets(&recorder)
        .into_iter()
        .filter(|(kind, _)| *kind == cb::MOVE_ENTITY_POS_ROT)
        .map(|(_, body)| decode(&body))
        .collect();
    assert_eq!(pos_rot.len(), 1, "{sent:?}");
    assert_eq!(pos_rot[0].entity_id.0, arrow);

    // Standing still, the arrow still sends both at each update.
    clear(&recorder);
    for _ in 0..20 {
        state.tick_entity_trackers();
    }
    assert_eq!(
        kinds(&of(&recorder, arrow))
            .iter()
            .filter(|k| **k == cb::MOVE_ENTITY_POS_ROT)
            .count(),
        1
    );
}

#[test]
fn hurting_motion_bundled_with_power() {
    let (mut state, _storage, _channel, recorder) = ready(|_| {});
    // A summoned wind charge: power 0.1, its motion grows every tick.
    let summoned = projectile_record("minecraft:wind_charge", Vec3::new(0.5, -50.0, 0.5), |e| {
        e.base.motion = Vec3::new(0.1, 0.0, 0.0);
    });
    let summoned = state.add_store_entity(summoned);
    // A thrown one: power 0, a constant motion.
    let thrown = projectile_record("minecraft:wind_charge", Vec3::new(1.5, -50.0, 0.5), |e| {
        e.base.motion = Vec3::new(1.5, 0.0, 0.0);
        if let ProjectileKind::WindCharge(hurting) = kind_mut(e) {
            hurting.acceleration_power = 0.0;
        }
    });
    let thrown = state.add_store_entity(thrown);
    state.tick_entity_trackers();
    clear(&recorder);
    projectile_mut(&mut state, summoned).base.motion = Vec3::new(0.2, 0.0, 0.0);
    for _ in 0..10 {
        state.tick_entity_trackers();
    }
    let sent = of(&recorder, summoned);
    let at = sent
        .iter()
        .position(|(k, b)| {
            *k == cb::SET_ENTITY_MOTION && decode::<SetEntityMotion>(b).entity_id.0 == summoned
        })
        .expect("motion");
    assert_eq!(sent[at - 1].0, cb::BUNDLE_DELIMITER);
    assert_eq!(sent[at + 1].0, cb::PROJECTILE_POWER);
    assert_eq!(sent[at + 2].0, cb::BUNDLE_DELIMITER);
    let power: ProjectilePower = decode(&sent[at + 1].1);
    assert_eq!(power.acceleration_power, 0.1);
    // The thrown one's motion never changed: no motion, no power.
    assert!(!packets(&recorder).iter().any(|(k, b)| {
        (*k == cb::SET_ENTITY_MOTION && decode::<SetEntityMotion>(b).entity_id.0 == thrown)
            || (*k == cb::PROJECTILE_POWER && decode::<ProjectilePower>(b).entity_id.0 == thrown)
    }));
}

#[test]
fn item_projectile_data_in_bundle_and_again() {
    let (mut state, _storage, _channel, recorder) = ready(|_| {});
    let pearl = projectile_record("minecraft:ender_pearl", Vec3::new(0.5, -50.0, 0.5), |_| {});
    let pearl = state.add_store_entity(pearl);
    // X1 S2: the bundle carries the stack (index 8)...
    let stack_only = |items: &Vec<EntityDataItem>| {
        items.len() == 1
            && items[0].index == 8
            && matches!(items[0].value, EntityDataValue::ItemStack(_))
    };
    assert_eq!(
        kinds(&of(&recorder, pearl)),
        [
            cb::BUNDLE_DELIMITER,
            cb::ADD_ENTITY,
            cb::SET_ENTITY_DATA,
            cb::BUNDLE_DELIMITER
        ]
    );
    let first = data_items(&recorder, pearl);
    assert!(stack_only(&first[0]), "{first:?}");
    // ...and the first tracker update again, then never while it stays.
    clear(&recorder);
    state.tick_entity_trackers();
    let again = data_items(&recorder, pearl);
    assert_eq!(again.len(), 1);
    assert!(stack_only(&again[0]), "{again:?}");
    clear(&recorder);
    for _ in 0..12 {
        state.tick_entity_trackers();
    }
    assert!(data_items(&recorder, pearl).is_empty());
    // Fireballs too.
    let fireball = projectile_record(
        "minecraft:small_fireball",
        Vec3::new(1.5, -50.0, 0.5),
        |_| {},
    );
    let fireball = state.add_store_entity(fireball);
    assert!(stack_only(&data_items(&recorder, fireball)[0]));
}

#[test]
fn crossbow_arrow_flags_and_pierce_in_bundle() {
    let (mut state, _storage, _channel, recorder) = ready(|_| {});
    let arrow = projectile_record("minecraft:arrow", Vec3::new(0.5, -50.0, 0.5), |e| {
        let arrow = kind_mut(e).arrow_mut().unwrap();
        arrow.crit = true;
        arrow.pierce_level = 2;
    });
    let arrow = state.add_store_entity(arrow);
    // X1 S10: `[8=b1] [9=b2]` in the spawn bundle; no colour without potion contents.
    assert_eq!(
        data_items(&recorder, arrow)[0],
        [
            EntityDataItem {
                index: 8,
                value: EntityDataValue::Byte(1)
            },
            EntityDataItem {
                index: 9,
                value: EntityDataValue::Byte(2)
            },
        ]
    );
    // Landing clears the crit flag and sets in ground: only the changed values go out.
    state.tick_entity_trackers();
    {
        let arrow = kind_mut(projectile_mut(&mut state, arrow))
            .arrow_mut()
            .unwrap();
        arrow.crit = false;
        arrow.in_ground = true;
    }
    clear(&recorder);
    state.tick_entity_trackers();
    assert_eq!(
        data_items(&recorder, arrow),
        [vec![
            EntityDataItem {
                index: 8,
                value: EntityDataValue::Byte(0)
            },
            EntityDataItem {
                index: 10,
                value: EntityDataValue::Boolean(true)
            },
        ]]
    );

    // A tipped arrow carries its potion colour (index 11).
    let mut tipped = ItemStack::of(ItemId::from_name("minecraft:tipped_arrow").unwrap(), 1);
    let contents = PotionContents {
        potion: Ref::from_name("minecraft:strength"),
        ..PotionContents::default()
    };
    let color = potion_color(&contents);
    tipped.set(
        ComponentType::POTION_CONTENTS,
        ComponentValue::PotionContents(Arc::new(contents)),
    );
    let colored = projectile_record("minecraft:arrow", Vec3::new(1.5, -50.0, 0.5), |e| {
        kind_mut(e).arrow_mut().unwrap().item = tipped;
    });
    let colored = state.add_store_entity(colored);
    assert_eq!(
        data_items(&recorder, colored)[0],
        [EntityDataItem {
            index: 11,
            value: EntityDataValue::Int(color)
        }]
    );
}

#[test]
fn potion_colors_follow_the_effects() {
    // Strength's colour, opaque; no visible effect: the base potion colour; a custom colour
    // wins.
    let strength = plank_data::effects::mob_effect_named("minecraft:strength").unwrap();
    let contents = PotionContents {
        potion: Ref::from_name("minecraft:strength"),
        ..PotionContents::default()
    };
    assert_eq!(
        potion_color(&contents),
        (0xFF00_0000 | strength.color).cast_signed()
    );
    assert_eq!(potion_color(&PotionContents::default()), -13_083_194);
    let custom = PotionContents {
        custom_color: Some(0x0012_3456),
        ..contents
    };
    assert_eq!(potion_color(&custom), 0x0012_3456);
}

#[test]
fn firework_shot_at_angle_data() {
    let (mut state, _storage, _channel, recorder) = ready(|_| {});
    let firework = projectile_record(
        "minecraft:firework_rocket",
        Vec3::new(0.5, -50.0, 0.5),
        |e| {
            if let ProjectileKind::FireworkRocket(firework) = kind_mut(e) {
                firework.shot_at_angle = true;
                firework.lifetime = 1000;
            }
        },
    );
    let firework = state.add_store_entity(firework);
    // X1 S10: the stack and index 10 `true`.
    let data = &data_items(&recorder, firework)[0];
    assert_eq!(data.len(), 2, "{data:?}");
    assert_eq!(data[0].index, 8);
    assert_eq!(
        data[1],
        EntityDataItem {
            index: 10,
            value: EntityDataValue::Boolean(true)
        }
    );
}

#[test]
fn cloud_pairing_radius_waiting_particle() {
    let (mut state, _storage, _channel, recorder) = ready(|_| {});
    let name = "minecraft:area_effect_cloud";
    let info = entity_type_named(name).unwrap();
    let mut base = EntityBase::new(
        0,
        0,
        i32::from(entity_type_id(name).unwrap()),
        Vec3::new(0.5, -50.0, 0.5),
        info.width,
        info.height,
    );
    base.tick_count = 3;
    let potion = Compound::new().with("potion", "minecraft:strength");
    let cloud = AreaEffectCloud {
        radius: 2.5,
        wait_time: 10,
        potion_contents: Some(Tag::Compound(potion)),
        ..AreaEffectCloud::default()
    };
    let id = state.add_store_entity(Entity {
        base,
        kind: EntityKind::AreaEffectCloud(cloud),
    });
    // Data 0 (X1 S11), then radius, waiting and the potion-coloured particle.
    assert_eq!(add_entity(&recorder, id).data.0, 0);
    let strength = PotionContents {
        potion: Ref::from_name("minecraft:strength"),
        ..PotionContents::default()
    };
    let color = potion_color(&strength).cast_unsigned();
    assert_eq!(
        data_items(&recorder, id)[0],
        [
            EntityDataItem {
                index: 8,
                value: EntityDataValue::Float(2.5)
            },
            EntityDataItem {
                index: 9,
                value: EntityDataValue::Boolean(true)
            },
            EntityDataItem {
                index: 10,
                value: EntityDataValue::Particle(ParticleOptions::EntityEffect(color))
            },
        ]
    );
    // The first update repeats them; a shrinking radius goes out alone; a cloud never
    // updates otherwise.
    state.tick_entity_trackers();
    if let EntityKind::AreaEffectCloud(cloud) = &mut projectile_mut(&mut state, id).kind {
        cloud.radius = 2.495;
    }
    clear(&recorder);
    state.tick_entity_trackers();
    assert_eq!(
        data_items(&recorder, id),
        [vec![EntityDataItem {
            index: 8,
            value: EntityDataValue::Float(2.495)
        }]]
    );
    clear(&recorder);
    for _ in 0..5 {
        state.tick_entity_trackers();
    }
    assert!(data_items(&recorder, id).is_empty());
}

#[test]
fn sound_entity_event_to_viewers() {
    let (mut state, storage, channel, alex) = ready(|_| {});
    let bravo = second_player(&mut state, &storage, &channel);
    let trident = projectile_record("minecraft:trident", Vec3::new(0.5, -50.0, 0.5), |_| {});
    let trident = state.add_store_entity(trident);
    let alex_id = state.players[&1].entity_id();
    clear(&alex);
    clear(&bravo);
    let sound = plank_data::registry::static_registry("minecraft:sound_event")
        .and_then(|r| r.id_of("minecraft:item.trident.throw"))
        .unwrap();
    let outbox = &mut state.block_changes.context.events.entities;
    // The trident's throw, to everyone in range (X1 S14).
    outbox.push(EntityEvent::SoundEntity {
        sound,
        source: SoundSource::Players,
        entity: trident,
        volume: 1.0,
        pitch: 1.0,
        except: None,
    });
    // On a player with the player left out (Riptide's form).
    outbox.push(EntityEvent::SoundEntity {
        sound,
        source: SoundSource::Players,
        entity: alex_id,
        volume: 1.0,
        pitch: 1.0,
        except: Some(alex_id),
    });
    state.drain_entity_events();
    let sounds = |recorder: &Recorder| -> Vec<SoundEntity> {
        packets(recorder)
            .into_iter()
            .filter(|(k, _)| *k == cb::SOUND_ENTITY)
            .map(|(_, b)| decode(&b))
            .collect()
    };
    let to_alex = sounds(&alex);
    assert_eq!(to_alex.len(), 1);
    assert_eq!(to_alex[0].entity_id.0, trident);
    assert_eq!(to_alex[0].source.0, SoundSource::Players as i32);
    let to_bravo = sounds(&bravo);
    assert_eq!(to_bravo.len(), 2);
    assert_eq!(to_bravo[1].entity_id.0, alex_id);
}

#[test]
fn game_event_6_owner_only() {
    let (mut state, storage, channel, alex) = ready(|_| {});
    let bravo = second_player(&mut state, &storage, &channel);
    let alex_id = state.players[&1].entity_id();
    clear(&alex);
    clear(&bravo);
    state
        .block_changes
        .context
        .events
        .entities
        .push(EntityEvent::GameEventTo {
            player: alex_id,
            event: 6,
            value: 0.0,
        });
    state.drain_entity_events();
    let events = |recorder: &Recorder| -> Vec<GameEvent> {
        packets(recorder)
            .into_iter()
            .filter(|(k, _)| *k == cb::GAME_EVENT)
            .map(|(_, b)| decode(&b))
            .collect()
    };
    assert_eq!(
        events(&alex),
        [GameEvent {
            event: 6,
            param: 0.0
        }]
    );
    assert!(events(&bravo).is_empty());
}

/// A stored projectile compound of type `name` at `x` that stays put (no gravity, no motion).
fn stored(name: &str, x: f64, uuid: i32) -> Compound {
    let mut compound = Compound::new()
        .with("id", name)
        .with("Pos", doubles([x, -50.0, 0.5]))
        .with("Motion", doubles([0.0, 0.0, 0.0]))
        .with("NoGravity", true)
        .with("UUID", Tag::IntArray(vec![7, 7, 7, uuid]))
        .with("Paper.Origin", doubles([0.0, 0.0, 0.0]));
    if name == "minecraft:firework_rocket" {
        compound.insert("LifeTime", Tag::Int(1000));
    }
    compound
}

/// The projectile types and the cloud.
fn every_kind() -> Vec<&'static str> {
    let mut names = plank_game::entity::projectile::PROJECTILE_TYPES.to_vec();
    names.push("minecraft:area_effect_cloud");
    names
}

#[test]
fn projectiles_saved_and_reloaded_with_chunk() {
    // `every_kind` includes the 26.4-only ice ball, so run in a 26.4 session.
    plank_data::game_data::with_version(plank_data::GameVersion::V26_4, || {
        projectiles_saved_and_reloaded_with_chunk_26_4();
    });
}

fn projectiles_saved_and_reloaded_with_chunk_26_4() {
    let home = ChunkPos::new(0, 0);
    let names = every_kind();
    // Half-block steps keep every kind inside the home chunk (16 types with the cloud
    // would spill past x=16 at whole-block steps).
    let compounds: Vec<Compound> = names
        .iter()
        .zip(0_i32..)
        .map(|(name, i)| stored(name, 0.5 + f64::from(i) * 0.5, i))
        .collect();
    let root = Compound::new()
        .with("DataVersion", 4790_i32)
        .with("Position", Tag::IntArray(vec![0, 0]))
        .with("Entities", Tag::List(Vec::new()));
    let (mut state, storage, _channel, _recorder) = ready(|storage| {
        storage.script_entities(
            key(home),
            EntityLoadResult::Loaded(Box::new(StoredEntities {
                entities: compounds.clone(),
                raw: Arc::new(root.clone()),
            })),
        );
    });
    // The stored projectiles became records, paired with the player.
    state.tick(Instant::now());
    let store = &state.block_changes.context.entities;
    assert_eq!(store.len(), names.len());
    for entity in store.iter() {
        assert!(matches!(
            entity.kind,
            EntityKind::Projectile(_) | EntityKind::AreaEffectCloud(_)
        ));
        assert_eq!(state.tracking.entity_viewers(entity.base.id), [1]);
    }

    storage.clear_requests();
    save_and_write(&mut state, &storage);
    let saved = storage.entities(key(home)).expect("entity save");
    assert_eq!(saved.entities.len(), names.len());
    for (name, original) in names.iter().zip(&compounds) {
        let back = saved
            .entities
            .iter()
            .find(|c| c.get("id") == Some(&Tag::String((*name).to_owned())))
            .unwrap_or_else(|| panic!("{name} saved"));
        assert_eq!(back.get("UUID"), original.get("UUID"), "{name}");
        assert_eq!(
            back.get("Paper.Origin"),
            original.get("Paper.Origin"),
            "{name}"
        );
        assert!(back.contains_key("Pos"), "{name}");
    }

    // Reloading the save gives the same records; a loaded fireball's constructor stores the
    // fire permission (a large one reads mob_griefing, a small one keeps the default true).
    let reloaded = EntitySlot::from_load(
        EntityLoadResult::Loaded(Box::new(StoredEntities {
            entities: saved.entities.clone(),
            raw: saved.raw.clone().unwrap(),
        })),
        false,
    );
    assert!(reloaded.opaque.is_empty());
    assert_eq!(reloaded.pending_records.len(), names.len());
    let mut fireballs = (None, None);
    for record in &reloaded.pending_records {
        let EntityKind::Projectile(projectile) = &record.kind else {
            continue;
        };
        match &projectile.kind {
            ProjectileKind::LargeFireball(fireball) => fireballs.0 = Some(fireball.is_incendiary),
            ProjectileKind::SmallFireball(fireball) => fireballs.1 = Some(fireball.is_incendiary),
            _ => {}
        }
    }
    assert_eq!(fireballs, (Some(false), Some(true)));
}

#[test]
fn summon_every_projectile_kind() {
    plank_data::game_data::with_version(plank_data::GameVersion::V26_4, || {
        summon_every_projectile_kind_26_4();
    });
}

fn summon_every_projectile_kind_26_4() {
    let (mut state, _storage, _channel, recorder) = ready(|_| {});
    for (name, i) in every_kind().into_iter().zip(0_i32..) {
        let pos = Vec3::new(0.5 + f64::from(i), -50.0, 0.5);
        let nbt = Compound::new()
            .with("NoGravity", true)
            .with("LifeTime", 1000_i32);
        let id = state
            .summon_entity(name, pos, Some(&nbt))
            .unwrap_or_else(|e| panic!("{name}: {e:?}"));
        let entity = state.block_changes.context.entities.get(id).unwrap();
        assert!(
            matches!(
                entity.kind,
                EntityKind::Projectile(_) | EntityKind::AreaEffectCloud(_)
            ),
            "{name}"
        );
        // Paired at once, without an owner.
        let add = add_entity(&recorder, id);
        assert_eq!(
            add.entity_type.0,
            i32::from(entity_type_id(name).unwrap()),
            "{name}"
        );
        assert_eq!(add.data.0, 0, "{name}");
    }
    // Paper's constructors store the fire permission: a summoned large fireball reads
    // mob_griefing now, a small one keeps the abstract default true.
    state.block_changes.context.rules.mob_griefing = false;
    let pos = Vec3::new(0.5, -50.0, 0.5);
    for (name, expected) in [
        ("minecraft:fireball", false),
        ("minecraft:small_fireball", true),
    ] {
        let id = state.summon_entity(name, pos, None).unwrap();
        let entity = state.block_changes.context.entities.get(id).unwrap();
        let EntityKind::Projectile(projectile) = &entity.kind else {
            panic!("{name}")
        };
        let incendiary = match &projectile.kind {
            ProjectileKind::LargeFireball(fireball) | ProjectileKind::SmallFireball(fireball) => {
                fireball.is_incendiary
            }
            other => panic!("{name}: {other:?}"),
        };
        assert_eq!(incendiary, expected, "{name}");
    }
}

#[test]
fn trident_foil_follows_the_stack_only_when_made_from_an_item() {
    plank_mojang::testing::install_registries().expect("official server jar");
    let mut glowing = ItemStack::of(ItemId::from_name("minecraft:trident").unwrap(), 1);
    glowing.set(
        ComponentType::ENCHANTMENT_GLINT_OVERRIDE,
        ComponentValue::Bool(true),
    );
    let foil = |from_item: bool| {
        let entity = projectile_record("minecraft:trident", Vec3::ZERO, |entity| {
            if let ProjectileKind::Trident(trident) = kind_mut(entity) {
                trident.arrow.item = glowing.clone();
                trident.foil_from_item = from_item;
            }
        });
        super::kind_values(&entity)
            .into_iter()
            .find(|(item, _)| item.index == 12)
            .map(|(item, default)| (item.value, default))
            .unwrap()
    };
    // A throw: the flag is the stack's glint and, being set, is not the default.
    assert_eq!(foil(true), (EntityDataValue::Boolean(true), false));
    // A trident loaded from NBT (a summon) keeps the flag false.
    assert_eq!(foil(false), (EntityDataValue::Boolean(false), true));
}
