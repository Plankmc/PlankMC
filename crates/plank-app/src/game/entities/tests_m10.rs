//! The application side of M10's entity store (design D7, D8, D9, D12, D43): pairing data,
//! the 6a″ tracker pass and its slots, precise positions, motion syncs, Spigot ranges, saving
//! and loading the store's kinds with their chunk, hidden entities, `/summon`, and the M7 items
//! unchanged on the wire.

use std::sync::Arc;
use std::time::Instant;

use plank_data::blocks::default_state;
use plank_data::entities::{TrackingClass, entity_type_id};
use plank_game::entity::events::EntityEvent;
use plank_game::entity::nbt::{self, Decoded};
use plank_game::entity::store::Visibility;
use plank_game::entity::{Entity, EntityKind};
use plank_game::world::BlockWorld;
use plank_game::world::flags::UpdateFlags;
use plank_nbt::{Compound, Tag};
use plank_ports::{EntityLoadResult, StoredEntities};
use plank_protocol::ids::play::clientbound as cb;
use plank_protocol::packets::play::{
    AddEntity, EntityDataValue, EntityPositionSync, MoveEntityPos, SetEntityData, SetEntityMotion,
};
use plank_types::{BlockPos, ChunkPos, Vec3};

use super::super::ServerState;
use super::super::tests::Recorder;
use super::tests::{decode, doubles, floating, key, packets, ready, save_and_write, stone};
use super::{SummonError, tracked, tracking_range};

fn type_of(name: &str) -> i32 {
    i32::from(entity_type_id(name).unwrap())
}

fn clear(recorder: &Recorder) {
    recorder.0.lock().unwrap().clear();
}

/// The packets of entity `id` among those sent since the last clear, as (id, body).
fn of_entity(recorder: &Recorder, id: i32) -> Vec<(i32, Vec<u8>)> {
    packets(recorder)
        .into_iter()
        .filter(|(kind, body)| match *kind {
            cb::ENTITY_POSITION_SYNC => decode::<EntityPositionSync>(body).entity_id.0 == id,
            cb::MOVE_ENTITY_POS => decode::<MoveEntityPos>(body).entity_id.0 == id,
            cb::SET_ENTITY_MOTION => decode::<SetEntityMotion>(body).entity_id.0 == id,
            cb::SET_ENTITY_DATA => decode::<SetEntityData>(body).entity_id.0 == id,
            cb::ADD_ENTITY => decode::<AddEntity>(body).entity_id.0 == id,
            _ => false,
        })
        .collect()
}

fn kinds(sent: &[(i32, Vec<u8>)]) -> Vec<i32> {
    sent.iter().map(|(k, _)| *k).collect()
}

/// A summoned falling sand block hanging at `pos` (`NoGravity`: it stays where it is, FB W3).
fn sand_at(state: &mut ServerState, pos: Vec3) -> i32 {
    let nbt = Compound::new()
        .with("BlockState", "minecraft:sand")
        .with("NoGravity", true);
    state
        .summon_entity("minecraft:falling_block", pos, Some(&nbt))
        .unwrap()
}

fn record(nbt: &Compound) -> Entity {
    match nbt::decode(nbt) {
        Decoded::Record(record) => *record,
        Decoded::Opaque(raw) => panic!("not a record: {raw:?}"),
    }
}

#[test]
fn pairing_data_falling_block_state() {
    let (mut state, _storage, _channel, recorder) = ready(|_| {});
    let id = sand_at(&mut state, Vec3::new(0.5, -50.0, 0.5));
    // S1: the spawn bundle at once; a summoned falling block's only entity data is its
    // `NoGravity` flag (index 5, M10 W5: `Entity.load` synchs it, as on Paper).
    let sent = packets(&recorder);
    assert_eq!(
        kinds(&sent),
        [
            cb::BUNDLE_DELIMITER,
            cb::ADD_ENTITY,
            cb::SET_ENTITY_DATA,
            cb::BUNDLE_DELIMITER
        ]
    );
    let add: AddEntity = decode(&sent[1].1);
    assert_eq!(add.entity_id.0, id);
    assert_eq!(add.entity_type.0, type_of("minecraft:falling_block"));
    assert_eq!(
        add.data.0,
        i32::from(default_state("minecraft:sand").unwrap())
    );
    assert!((add.x - 0.5).abs() < 1e-9 && (add.y + 50.0).abs() < 1e-9);
    assert_eq!(state.tracking.entity_viewers(id), [1]);
}

#[test]
fn tracker_pass_after_broadcast() {
    let (mut state, _storage, _channel, recorder) = ready(|_| {});
    let id = sand_at(&mut state, Vec3::new(0.5, -50.0, 0.5));
    let stone = default_state("minecraft:stone").unwrap();
    {
        let mut world = state.level_blocks();
        world.set_block_default(BlockPos::new(3, -55, 3), stone, UpdateFlags::CLIENTS);
    }
    clear(&recorder);
    state.tick(Instant::now());
    // 6a: the chunk broadcast; 6a″: the tracker's first update after pairing, a position sync
    // at the spawn position (never a relative move).
    let sent = packets(&recorder);
    let block = sent
        .iter()
        .position(|(k, _)| *k == cb::BLOCK_UPDATE)
        .expect("block_update");
    let sync = sent
        .iter()
        .position(|(k, b)| {
            *k == cb::ENTITY_POSITION_SYNC && decode::<EntityPositionSync>(b).entity_id.0 == id
        })
        .expect("entity_position_sync");
    assert!(block < sync, "{:?}", kinds(&sent));
    assert!(
        !kinds(&of_entity(&recorder, id)).contains(&cb::MOVE_ENTITY_POS),
        "{:?}",
        kinds(&sent)
    );

    // Frozen: the tracker keeps its slot counted from pairing. An idle entity sends a zero
    // relative move every 60 tracker ticks (S1), frozen or not.
    state.tick_rate.set_frozen(true);
    clear(&recorder);
    let mut moves = Vec::new();
    for tick in 1..=60 {
        state.tick(Instant::now());
        if kinds(&of_entity(&recorder, id)).contains(&cb::MOVE_ENTITY_POS) {
            moves.push(tick);
        }
        clear(&recorder);
    }
    assert_eq!(moves, [60]);
}

#[test]
fn precise_position_after_collision() {
    let (mut state, _storage, _channel, recorder) = ready(|_| {});
    let id = sand_at(&mut state, Vec3::new(0.5, -50.0, 0.5));
    state.tick(Instant::now());
    // A small move with a forced sync (a bounce, D10): a relative move this pass.
    {
        let entity = state.block_changes.context.entities.get_mut(id).unwrap();
        entity.base.pos = Vec3::new(0.75, -50.0, 0.5);
        entity.base.sync_position = true;
    }
    clear(&recorder);
    state.tick(Instant::now());
    let sent = kinds(&of_entity(&recorder, id));
    assert!(sent.contains(&cb::MOVE_ENTITY_POS), "{sent:?}");
    // `requiresPrecisePosition` (a collision that must not lose precision): the full position.
    {
        let entity = state.block_changes.context.entities.get_mut(id).unwrap();
        entity.base.pos = Vec3::new(1.0, -50.0, 0.5);
        entity.base.sync_position = true;
        entity.base.requires_precise_position = true;
    }
    clear(&recorder);
    state.tick(Instant::now());
    let sent = of_entity(&recorder, id);
    assert_eq!(kinds(&sent), [cb::ENTITY_POSITION_SYNC]);
    // The flags are one-shot: nothing more until the next slot.
    clear(&recorder);
    state.tick(Instant::now());
    assert!(of_entity(&recorder, id).is_empty());
}

#[test]
fn hurt_sync_to_self() {
    let (mut state, _storage, _channel, recorder) = ready(|_| {});
    // A player's `hurtMarked`: the motion to the viewers and to the player itself.
    clear(&recorder);
    let player_id = state.players[&1].entity_id();
    state
        .tracking
        .sync_player_motion(1, Vec3::new(0.0, 0.4, 0.0), &mut state.players);
    let sent = packets(&recorder);
    assert_eq!(kinds(&sent), [cb::SET_ENTITY_MOTION]);
    let motion: SetEntityMotion = decode(&sent[0].1);
    assert_eq!(motion.entity_id.0, player_id);
    assert!((motion.velocity.0.y - 0.4).abs() < 1e-4);

    // A store entity's motion sync from the outbox goes to its viewers at the next pass,
    // outside its update slot.
    let id = sand_at(&mut state, Vec3::new(0.5, -50.0, 0.5));
    state.tick(Instant::now());
    state
        .block_changes
        .context
        .entities
        .get_mut(id)
        .unwrap()
        .base
        .motion = Vec3::new(0.0, 0.3, 0.0);
    state
        .block_changes
        .context
        .events
        .entities
        .push(EntityEvent::MotionSync { id });
    state.drain_entity_events();
    clear(&recorder);
    state.tick(Instant::now());
    let sent = of_entity(&recorder, id);
    assert_eq!(kinds(&sent), [cb::SET_ENTITY_MOTION]);
    let motion: SetEntityMotion = decode(&sent[0].1);
    assert!((motion.velocity.0.y - 0.3).abs() < 1e-4);
}

#[test]
fn spigot_ranges_per_class() {
    // Paper's defaults (D2).
    assert_eq!(tracking_range(TrackingClass::Player), Some(128));
    assert_eq!(tracking_range(TrackingClass::Animal), Some(96));
    assert_eq!(tracking_range(TrackingClass::Monster), Some(96));
    assert_eq!(tracking_range(TrackingClass::Misc), Some(96));
    assert_eq!(tracking_range(TrackingClass::Display), Some(128));
    assert_eq!(tracking_range(TrackingClass::Other), Some(64));
    assert_eq!(tracking_range(TrackingClass::None), None);

    // Each kind's range class and update interval come from the data.
    let at = |id: &str| {
        Compound::new()
            .with("id", id)
            .with("Pos", doubles([0.5, -50.0, 0.5]))
    };
    let falling = record(&at("minecraft:falling_block").with("BlockState", "minecraft:sand"));
    let (view, extras) = tracked(&falling).unwrap();
    assert_eq!(view.range, 64);
    assert_eq!(extras.update_interval, Some(20));
    assert!(extras.track_deltas);
    let tnt = record(&at("minecraft:tnt"));
    let (view, extras) = tracked(&tnt).unwrap();
    assert_eq!(view.range, 64);
    assert_eq!(extras.update_interval, Some(10));
    let orb = record(&at("minecraft:experience_orb").with("Value", 3_i32));
    let (view, extras) = tracked(&orb).unwrap();
    assert_eq!(view.range, 96);
    assert_eq!(extras.update_interval, Some(20));
}

#[test]
#[allow(clippy::too_many_lines)] // one save and one load
fn save_load_each_kind() {
    let home = ChunkPos::new(0, 0);
    let (mut state, storage, _channel, _recorder) = ready(|_| {});
    let summon = |state: &mut ServerState, name: &str, x: f64, nbt: Compound| {
        state
            .summon_entity(name, Vec3::new(x, -50.0, x), Some(&nbt))
            .unwrap()
    };
    let ids = [
        summon(
            &mut state,
            "minecraft:experience_orb",
            1.5,
            Compound::new().with("Value", 7_i32),
        ),
        summon(
            &mut state,
            "minecraft:falling_block",
            2.5,
            Compound::new()
                .with("BlockState", "minecraft:red_sand")
                .with("Time", 5_i32),
        ),
        summon(
            &mut state,
            "minecraft:tnt",
            3.5,
            Compound::new().with("fuse", 30_i16),
        ),
        summon(
            &mut state,
            "minecraft:item_frame",
            4.5,
            Compound::new().with("Facing", 2_i8),
        ),
    ];
    for id in ids {
        assert!(state.block_changes.context.entities.get(id).is_some());
    }
    storage.clear_requests();
    save_and_write(&mut state, &storage);
    let saved = storage.entities(key(home)).expect("entity save");
    let names: Vec<&str> = saved
        .entities
        .iter()
        .filter_map(|e| e.string("id"))
        .collect();
    assert_eq!(
        names,
        [
            "minecraft:experience_orb",
            "minecraft:falling_block",
            "minecraft:tnt",
            "minecraft:item_frame"
        ]
    );
    let by_id = |id: &str| {
        saved
            .entities
            .iter()
            .find(|e| e.string("id") == Some(id))
            .unwrap()
    };
    assert_eq!(
        by_id("minecraft:falling_block").string("BlockState"),
        Some("minecraft:red_sand")
    );
    assert_eq!(by_id("minecraft:tnt").short("fuse"), Some(30));
    assert_eq!(by_id("minecraft:experience_orb").int("Value"), Some(7));
    assert_eq!(by_id("minecraft:item_frame").byte("Facing"), Some(2));
    assert_eq!(
        by_id("minecraft:tnt").numbers("Pos").unwrap(),
        [3.5, -50.0, 3.5]
    );

    // Loading the save: the simulated kinds and the frame (a static record, D41) join the
    // store (fresh ids) and pair with the player.
    let stored = saved.entities.clone();
    let raw = saved
        .raw
        .clone()
        .unwrap_or_else(|| Arc::new(Compound::new()));
    let (mut state, _storage, _channel, _recorder) = ready(|storage| {
        storage.script_entities(
            key(home),
            EntityLoadResult::Loaded(Box::new(StoredEntities {
                entities: stored.clone(),
                raw: raw.clone(),
            })),
        );
    });
    // They pair once the player has the chunk (the next tracker pass).
    state.tick(Instant::now());
    let store = &state.block_changes.context.entities;
    let (mut falling_time, mut tnt_fuse) = (None, None);
    let kinds: Vec<&str> = store
        .iter()
        .map(|e| match &e.kind {
            EntityKind::ExperienceOrb(orb) => {
                assert_eq!(orb.value, 7);
                "orb"
            }
            EntityKind::FallingBlock(block) => {
                assert_eq!(block.state, default_state("minecraft:red_sand").unwrap());
                falling_time = Some(block.time);
                "falling"
            }
            EntityKind::PrimedTnt(primed) => {
                tnt_fuse = Some(primed.fuse);
                "tnt"
            }
            EntityKind::Static(_) => "static",
            EntityKind::Vehicle(_) => "vehicle",
            EntityKind::Item(_) => "item",
            EntityKind::Projectile(_) => "projectile",
            EntityKind::AreaEffectCloud(_) => "cloud",
            EntityKind::Mob(_) => "mob",
            EntityKind::Lightning(_) => "lightning",
            EntityKind::Fangs(_) => "fangs",
            EntityKind::OminousItemSpawner(_) => "ominous_item_spawner",
            EntityKind::Display(_) => "display",
            EntityKind::Interaction(_) => "interaction",
            EntityKind::Marker => "marker",
        })
        .collect();
    assert_eq!(kinds, ["orb", "falling", "tnt", "static"]);
    // Both tick from the save on (FB, TNT W3), in the same entity passes: the falling block's
    // `Time` counts up from 5 as the TNT's fuse counts down from 30.
    let (time, fuse) = (falling_time.unwrap(), tnt_fuse.unwrap());
    assert!(time >= 5, "{time}");
    assert_eq!(fuse, 30 - (time - 5), "time {time}, fuse {fuse}");
    for entity in store.iter() {
        assert_eq!(state.tracking.entity_viewers(entity.id()), [1]);
    }
}

#[test]
fn hidden_entity_saved_with_chunk() {
    let (mut state, _storage, _channel, recorder) = ready(|_| {});
    // An entity that moved into a chunk with no loaded slice (D7, in process only).
    let id = sand_at(&mut state, Vec3::new(0.5, -50.0, 0.5));
    state.tick(Instant::now());
    {
        let store = &mut state.block_changes.context.entities;
        store.get_mut(id).unwrap().base.pos = Vec3::new(1000.5, -50.0, 0.5);
        store.moved(id);
    }
    state.refresh_store_records();
    clear(&recorder);
    state.tick(Instant::now());
    let store = &state.block_changes.context.entities;
    assert_eq!(store.visibility(id), Some(Visibility::Hidden));
    // Unpaired, and handed to its own chunk's slot for the save that follows when that chunk
    // loads; nothing of it is saved with the chunk it left.
    assert!(state.tracking.entity_viewers(id).is_empty());
    assert!(
        packets(&recorder)
            .iter()
            .any(|(k, _)| *k == cb::REMOVE_ENTITIES)
    );
    let items = &mut state.world.chunks.items;
    let store = Some(&state.block_changes.context.entities);
    assert!(items.encode_chunk(ChunkPos::new(0, 0), store).is_empty());
    let saved = items.encode_chunk(ChunkPos::new(62, 0), store);
    assert_eq!(saved.len(), 1);
    assert_eq!(saved[0].string("id"), Some("minecraft:falling_block"));
    // Back in a loaded chunk, it is tracked again.
    {
        let store = &mut state.block_changes.context.entities;
        store.get_mut(id).unwrap().base.pos = Vec3::new(1.5, -50.0, 1.5);
        store.moved(id);
    }
    state.tick(Instant::now());
    assert_eq!(state.tracking.entity_viewers(id), [1]);
}

/// M11c1 LT: `/summon minecraft:lightning_bolt` adds a simulated bolt (its UUID drawn) and
/// pairs it at once.
#[test]
fn summon_lightning_bolt() {
    let (mut state, _storage, _channel, recorder) = ready(|_| {});
    let id = state
        .summon_entity("minecraft:lightning_bolt", Vec3::new(1.5, -50.0, 2.5), None)
        .unwrap();
    let entity = state.block_changes.context.entities.get(id).unwrap();
    assert!(matches!(entity.kind, EntityKind::Lightning(_)));
    assert_ne!(entity.base.uuid, 0);
    assert!(!of_entity(&recorder, id).is_empty());
}

#[test]
fn summon_with_nbt_motion() {
    let (mut state, _storage, _channel, recorder) = ready(|_| {});
    let nbt = Compound::new()
        .with("BlockState", "minecraft:gravel")
        .with("Motion", doubles([0.0, 0.5, 0.25]))
        .with("Pos", doubles([99.0, 99.0, 99.0]));
    let id = state
        .summon_entity(
            "minecraft:falling_block",
            Vec3::new(1.5, -50.0, 2.5),
            Some(&nbt),
        )
        .unwrap();
    let entity = state.block_changes.context.entities.get(id).unwrap();
    // The command's position wins over `Pos`; the motion is the NBT's.
    assert_eq!(entity.base.pos, Vec3::new(1.5, -50.0, 2.5));
    assert_eq!(entity.base.motion, Vec3::new(0.0, 0.5, 0.25));
    let add = of_entity(&recorder, id);
    let add: AddEntity = decode(&add[0].1);
    assert!((add.velocity.0.y - 0.5).abs() < 1e-4, "{add:?}");

    // Refusals.
    let at = Vec3::new(0.5, -50.0, 0.5);
    assert_eq!(
        state.summon_entity("minecraft:tnt", Vec3::new(0.5, 3.0e7, 0.5), None),
        Err(SummonError::InvalidPosition)
    );
    assert_eq!(
        state.summon_entity("minecraft:player", at, None),
        Err(SummonError::Failed)
    );
    // M11a: the simulated mobs decode into mob records; other mobs are still refused.
    assert_eq!(
        state.summon_entity("minecraft:mannequin", at, None),
        Err(SummonError::Failed)
    );
    assert_eq!(
        state.summon_entity("minecraft:item", at, None),
        Err(SummonError::Failed)
    );
    // An item goes to the store too; a taken UUID refuses the second one.
    let item = Compound::new()
        .with(
            "Item",
            Compound::new()
                .with("id", "minecraft:stone")
                .with("count", 2_i32),
        )
        .with("UUID", Tag::IntArray(vec![1, 2, 3, 4]));
    let before = state.item_count();
    let item_id = state
        .summon_entity("minecraft:item", at, Some(&item))
        .unwrap();
    assert_eq!(state.item_count(), before + 1);
    assert_eq!(
        state.summon_entity("minecraft:item", at, Some(&item)),
        Err(SummonError::DuplicateUuid)
    );
    // Its stack goes out again with its first update (D8).
    clear(&recorder);
    state.tick(Instant::now());
    let sent = kinds(&of_entity(&recorder, item_id));
    assert!(sent.contains(&cb::ENTITY_POSITION_SYNC), "{sent:?}");
    assert!(sent.contains(&cb::SET_ENTITY_DATA), "{sent:?}");
}

const M7_ADD_ENTITY: &[u8] =
    include_bytes!("../../../../../tests/fixtures/26.3/m7/add_entity.item.bin");
const M7_ENTITY_DATA: &[u8] =
    include_bytes!("../../../../../tests/fixtures/26.3/m7/set_entity_data.item.bin");

#[test]
fn items_unchanged_on_the_wire() {
    // The M7 captures: an item's spawn carries data 0 and its stack at index 8.
    let golden_add: AddEntity = decode(M7_ADD_ENTITY);
    let golden_data: SetEntityData = decode(M7_ENTITY_DATA);
    let (mut state, _storage, _channel, recorder) = ready(|_| {});
    let id = state
        .spawn_item(stone(2), &floating([0.5, -50.0, 0.5]))
        .unwrap();
    let sent = packets(&recorder);
    assert_eq!(
        kinds(&sent),
        [
            cb::BUNDLE_DELIMITER,
            cb::ADD_ENTITY,
            cb::SET_ENTITY_DATA,
            cb::BUNDLE_DELIMITER
        ]
    );
    let add: AddEntity = decode(&sent[1].1);
    let item_type = plank_data::registry::static_registry("minecraft:entity_type")
        .unwrap()
        .id_of("minecraft:item")
        .unwrap();
    assert_eq!(add.entity_type.0, i32::try_from(item_type).unwrap());
    assert_eq!(
        plank_data::translation::entry_name(
            "minecraft:entity_type",
            plank_data::GameVersion::V26_3,
            golden_add.entity_type.0,
        ),
        Some("minecraft:item")
    );
    assert_eq!(golden_add.entity_type.0, 72, "M7 fixture is 26.3");
    assert_eq!(add.data, golden_add.data);
    let data: SetEntityData = decode(&sent[2].1);
    assert_eq!(data.items.len(), golden_data.items.len());
    assert_eq!(data.items[0].index, golden_data.items[0].index);
    assert!(matches!(data.items[0].value, EntityDataValue::ItemStack(_)));

    // The first update (the store's tracker pass, 6a″): the position sync, then the stack again.
    clear(&recorder);
    state.tick(Instant::now());
    let sent = kinds(&of_entity(&recorder, id));
    let sync = sent.iter().position(|k| *k == cb::ENTITY_POSITION_SYNC);
    let data = sent.iter().position(|k| *k == cb::SET_ENTITY_DATA);
    assert!(sync.is_some() && data.is_some() && sync < data, "{sent:?}");
    // Items are records of the entity store (IT, W2).
    assert!(state.block_changes.context.entities.get(id).is_some());
}

/// An active hopper's pull (6b′) removes the item entity in the same tick: the entity outbox is
/// drained after the block-entity tickers, so `remove_entities` and the store's disk form do
/// not wait for the next tick's drain 2b (M10 W2 follow-up).
#[test]
fn hopper_pull_removes_in_the_same_tick() {
    let (mut state, _storage, _channel, recorder) = ready(|_| {});
    let hopper = BlockPos::new(4, -50, 4);
    assert!(state.level_blocks().set_block_default(
        hopper,
        default_state("minecraft:hopper").unwrap(),
        UpdateFlags::ALL
    ));
    // Floating in the pull area above the hopper, outside its block (no passive pickup).
    let nbt = Compound::new().with("NoGravity", true).with(
        "Item",
        Compound::new()
            .with("id", "minecraft:stone")
            .with("count", 1_i32),
    );
    let id = state
        .summon_entity("minecraft:item", Vec3::new(4.5, -48.8, 4.5), Some(&nbt))
        .unwrap();
    let mut pulled = false;
    for _ in 0..20 {
        clear(&recorder);
        state.tick(Instant::now());
        if state.block_changes.context.entities.get(id).is_none() {
            pulled = true;
            break;
        }
    }
    assert!(pulled, "the hopper pulled the item");
    let removed = packets(&recorder)
        .into_iter()
        .filter(|(kind, _)| *kind == cb::REMOVE_ENTITIES)
        .any(|(_, body)| {
            decode::<plank_protocol::packets::play::RemoveEntities>(&body)
                .entity_ids
                .iter()
                .any(|e| e.0 == id)
        });
    assert!(removed, "remove_entities in the pulling tick");
}

/// A static record summoned without a UUID gets one in its stored compound (its disk form);
/// a mannequin is not a static kind; a leash knot is never saved (`noSave`).
#[test]
fn summoned_statics_get_a_saved_uuid_and_leash_knots_are_not_saved() {
    let (mut state, _storage, _channel, _recorder) = ready(|_| {});
    let at = Vec3::new(0.5, -60.0, 0.5);
    let id = state
        .summon_entity("minecraft:armor_stand", at, None)
        .unwrap();
    let entity = state.block_changes.context.entities.get(id).unwrap();
    assert_ne!(entity.base.uuid, 0);
    let saved = nbt::encode(entity).unwrap();
    assert!(
        matches!(saved.get("UUID"), Some(Tag::IntArray(words)) if words.len() == 4),
        "{saved:?}"
    );
    assert_eq!(
        state.summon_entity("minecraft:mannequin", at, None),
        Err(SummonError::Failed)
    );
    let knot = state
        .summon_entity("minecraft:leash_knot", at, None)
        .unwrap();
    let knot = state.block_changes.context.entities.get(knot).unwrap();
    assert!(nbt::encode(knot).is_none());
}

/// D6: the players are filed in the entity index as proxies (the rules' queries see them)
/// and leave it when they quit.
#[test]
fn players_are_filed_in_the_entity_index() {
    let (mut state, _storage, _channel, _recorder) = ready(|_| {});
    let id = state.players[&1].entity_id();
    let pos = state.players[&1].pos();
    let around = [
        pos.x - 1.0,
        pos.y,
        pos.z - 1.0,
        pos.x + 1.0,
        pos.y + 1.0,
        pos.z + 1.0,
    ];
    assert_eq!(
        state.block_changes.context.entities.players_in(&around),
        [id]
    );
    state.handle(crate::Inbound::Leave { connection: 1 }, Instant::now());
    state.tick(Instant::now());
    assert!(
        state
            .block_changes
            .context
            .entities
            .players_in(&around)
            .is_empty()
    );
}

/// The lines a save logs.
#[derive(Clone, Default)]
struct SaveLog(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);

impl std::io::Write for SaveLog {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// An item entity whose stack cannot be encoded (more than 99 items) is left out of its chunk's
/// record, the others are saved, and one line names it, however often the chunk is saved.
#[test]
fn an_item_entity_that_cannot_be_saved_is_logged_once() {
    use plank_game::entity::item::{SpawnSpec, new_entity};
    use plank_items::ComponentPatch;
    plank_mojang::testing::install_registries().expect("official server jar");

    let stone = plank_items::ItemId::from_name("minecraft:stone").unwrap();
    let spec = SpawnSpec {
        pos: [3.5, 64.0, 5.25],
        motion: [0.0; 3],
        pickup_delay: 0,
        thrower: None,
    };
    let mut store = super::EntityStore::new();
    for (id, count) in [(1, 64), (2, 100), (3, 1)] {
        let stack = plank_items::ItemStack::new(stone, count, ComponentPatch::EMPTY);
        let uuid = u128::try_from(id).unwrap();
        store.add(new_entity(id, uuid, stack, &spec, 0.0));
    }

    let log = SaveLog::default();
    let writer = log.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_ansi(false)
        .with_writer(move || writer.clone())
        .finish();
    let pos = plank_types::ChunkPos::new(0, 0);
    crate::game::tests::with_subscriber(subscriber, || {
        let mut items = super::ItemStore::default();
        for _ in 0..2 {
            items.refresh_records(&store);
            let mut ids = super::AutosaveEntityIds::default();
            let autosaved = items.encode_autosave_chunk(pos, Some(&store), &mut ids);
            assert_eq!(autosaved.len(), 2, "the other two are saved");
            assert_eq!(items.encode_chunk(pos, Some(&store)), autosaved);
        }
    });
    let text = String::from_utf8(log.0.lock().unwrap().clone()).unwrap();
    let lines: Vec<&str> = text
        .lines()
        .filter(|line| line.contains("cannot be saved"))
        .collect();
    assert_eq!(lines.len(), 1, "{text}");
    for part in [
        "minecraft:item",
        "00000000-0000-0000-0000-000000000002",
        "(3.50, 64.00, 5.25)",
        "100 minecraft:stone",
    ] {
        assert!(lines[0].contains(part), "{part}: {}", lines[0]);
    }
}
