//! Death through `/kill` (M10 design D31, S9, S11, S21): Paper's order, the drops, the rules,
//! the body's removal, and `/kill` of other entities. The helpers serve the respawn and
//! `/damage` tests too.

#![allow(
    clippy::unwrap_used,
    clippy::float_cmp,
    reason = "exact values in tests"
)]

use std::time::Instant;

use plank_ports::Outbound;
use plank_protocol::Decode;
use plank_protocol::ids::play::clientbound as cb;
use plank_protocol::packets::play::command::EntityEvent;
use plank_protocol::packets::play::{
    ClientCommand, ClientCommandAction, PlayerCombatKill, PlayerLoaded, RemoveEntities, Serverbound,
};
use plank_protocol::types::VarInt;

use super::super::setblock::test_support::{Server, join, key, server};
use crate::game::Inbound;
use crate::game::tests::{Recorder, pump};

/// Every packet `recorder` got so far as `(id, body)`.
pub(in crate::game) fn packets(recorder: &Recorder) -> Vec<(i32, Vec<u8>)> {
    recorder
        .0
        .lock()
        .unwrap()
        .iter()
        .filter_map(|m| match m {
            Outbound::Packet(bytes) => {
                let mut body: &[u8] = bytes;
                let id = VarInt::decode(&mut body).ok()?.0;
                Some((id, body.to_vec()))
            }
            _ => None,
        })
        .collect()
}

/// The packet ids `recorder` got so far.
pub(in crate::game) fn ids(recorder: &Recorder) -> Vec<i32> {
    packets(recorder).into_iter().map(|(id, _)| id).collect()
}

/// The packets of type `P` `recorder` got so far.
pub(in crate::game) fn decoded<P: plank_protocol::Packet + Decode>(recorder: &Recorder) -> Vec<P> {
    packets(recorder)
        .into_iter()
        .filter(|(id, _)| *id == P::ID)
        .filter_map(|(_, body)| plank_protocol::decode_exact::<P>(&body).ok())
        .collect()
}

/// Clears what `recorder` got.
pub(in crate::game) fn clear(recorder: &Recorder) {
    recorder.0.lock().unwrap().clear();
}

/// One game tick with the storage completions around it.
pub(in crate::game) fn tick(server: &mut Server) {
    pump(&mut server.state, &server.storage, &server.channel);
    server.state.tick(Instant::now());
}

/// `player_loaded` from `connection` (the load window ends: hurts are accepted).
pub(in crate::game) fn loaded(server: &mut Server, connection: u64) {
    server.state.handle(
        Inbound::Packet {
            connection,
            packet: Serverbound::PlayerLoaded(PlayerLoaded),
        },
        Instant::now(),
    );
}

/// [`server`] with `Bravo` (connection 2) joined beside Alex and tracking him, both loaded.
pub(in crate::game) fn two() -> (Server, Recorder) {
    let mut server = server();
    let bravo = join(
        &mut server.state,
        &server.storage,
        &server.channel,
        2,
        "Bravo",
    );
    for _ in 0..4 {
        tick(&mut server);
    }
    loaded(&mut server, 1);
    loaded(&mut server, 2);
    clear(&server.alex);
    clear(&bravo);
    (server, bravo)
}

/// `client_command` `PERFORM_RESPAWN` from `connection`, then its `player_loaded` (as a
/// client does once the level is shown).
pub(in crate::game) fn perform_respawn(server: &mut Server, connection: u64) {
    server.state.handle(
        Inbound::Packet {
            connection,
            packet: Serverbound::ClientCommand(ClientCommand {
                action: ClientCommandAction::PerformRespawn,
            }),
        },
        Instant::now(),
    );
    loaded(server, connection);
}

/// The entity events (`(entity, event)`) `recorder` got so far.
pub(in crate::game) fn entity_events(recorder: &Recorder) -> Vec<(i32, i8)> {
    decoded::<EntityEvent>(recorder)
        .into_iter()
        .map(|e| (e.entity_id, e.event))
        .collect()
}

fn alex_id(server: &Server) -> i32 {
    server.state.players[&1].entity_id()
}

/// The positions of the first occurrence of each id in `ids`.
fn first(ids: &[i32], id: i32) -> usize {
    ids.iter()
        .position(|i| *i == id)
        .unwrap_or_else(|| panic!("packet {id} missing in {ids:?}"))
}

#[test]
fn paper_death_order() {
    let (mut server, bravo) = two();
    server.run("give Alex minecraft:stone 10");
    server.run("give Alex minecraft:dirt 3");
    tick(&mut server);
    clear(&server.alex);
    clear(&bravo);
    server.run("kill Alex");
    let alex = alex_id(&server);
    // Bravo: damage_event, the death sound, per drop a swing then the item, the death chat,
    // entity event 3.
    let seen = ids(&bravo);
    let damage = first(&seen, cb::DAMAGE_EVENT);
    let sound = first(&seen, cb::SOUND);
    let swing = first(&seen, cb::SWING_ANIMATION);
    let item = first(&seen, cb::ADD_ENTITY);
    let chat = first(&seen, cb::SYSTEM_CHAT);
    let event = first(&seen, cb::ENTITY_EVENT);
    assert!(damage < sound && sound < swing && swing < item && item < chat && chat < event);
    assert_eq!(
        seen.iter().filter(|i| **i == cb::SWING_ANIMATION).count(),
        2
    );
    assert_eq!(seen.iter().filter(|i| **i == cb::ADD_ENTITY).count(), 2);
    assert_eq!(entity_events(&bravo), [(alex, 3)]);
    // Alex: no death sound; combat kill, the chat, event 3, then the command's feedback.
    let own = ids(&server.alex);
    assert!(!own.contains(&cb::SOUND));
    let kill = first(&own, cb::PLAYER_COMBAT_KILL);
    assert!(first(&own, cb::DAMAGE_EVENT) < kill);
    assert!(kill < first(&own, cb::ENTITY_EVENT));
    let message = &decoded::<PlayerCombatKill>(&server.alex)[0].message;
    assert_eq!(key(message), "death.attack.genericKill");
    let chats = server.chats();
    let keys: Vec<String> = chats.iter().map(key).collect();
    assert_eq!(
        keys,
        ["death.attack.genericKill", "commands.kill.success.single"]
    );
    // The inventory is empty and the two stacks are item entities.
    let living = server.state.players[&1].living();
    assert!(living.dead && living.health <= 0.0);
    assert_eq!(server.state.item_count(), 2);
    let items = &server.state.players[&1].inventory().items;
    assert!((0..=40).all(|i| items.stack(i).unwrap().is_empty()));
}

#[test]
fn vanishing_destroyed() {
    let (mut server, _bravo) = two();
    server.run(
        "give Alex minecraft:diamond_pickaxe[minecraft:enchantments={\"minecraft:vanishing_curse\":1}]",
    );
    server.run("give Alex minecraft:stone 5");
    server.chats();
    server.run("kill Alex");
    assert_eq!(
        server.state.item_count(),
        1,
        "the cursed pickaxe is destroyed"
    );
    let items = &server.state.players[&1].inventory().items;
    assert!((0..=40).all(|i| items.stack(i).unwrap().is_empty()));
}

#[test]
fn keep_inventory_keeps_all() {
    let (mut server, _bravo) = two();
    server.run("gamerule keep_inventory true");
    server.run(
        "give Alex minecraft:diamond_pickaxe[minecraft:enchantments={\"minecraft:vanishing_curse\":1}]",
    );
    server.run("give Alex minecraft:stone 5");
    server
        .state
        .players
        .get_mut(&1)
        .unwrap()
        .living_mut()
        .experience
        .level = 10;
    server.chats();
    server.run("kill Alex");
    assert_eq!(server.state.item_count(), 0);
    let count = |server: &Server| {
        let items = &server.state.players[&1].inventory().items;
        (0..=40)
            .filter(|i| !items.stack(*i).unwrap().is_empty())
            .count()
    };
    assert_eq!(count(&server), 2, "the cursed pickaxe stays too");
    tick(&mut server);
    perform_respawn(&mut server, 1);
    assert_eq!(count(&server), 2);
    assert_eq!(server.state.players[&1].living().experience.level, 10);
}

#[test]
fn combat_kill_empty_without_messages() {
    let (mut server, bravo) = two();
    server.run("gamerule show_death_messages false");
    server.chats();
    clear(&bravo);
    server.run("kill Alex");
    let kill = decoded::<PlayerCombatKill>(&server.alex);
    assert_eq!(kill.len(), 1);
    assert!(kill[0].message.to_plain_string().is_empty());
    // Neither player gets the death chat; Alex gets only the command's feedback.
    assert!(!ids(&bravo).contains(&cb::SYSTEM_CHAT));
    assert_eq!(server.only_key(), "commands.kill.success.single");
}

#[test]
fn entity_event_3_then_body_per_s9() {
    let (mut server, bravo) = two();
    let alex = alex_id(&server);
    let bravo_id = server.state.players[&2].entity_id();
    server.run("kill Alex");
    assert_eq!(entity_events(&bravo), [(alex, 3)]);
    clear(&bravo);
    clear(&server.alex);
    // The body stays 19 ticks, then event 60 and `remove_entities` (S9).
    for _ in 0..19 {
        tick(&mut server);
    }
    assert!(entity_events(&bravo).is_empty());
    assert!(decoded::<RemoveEntities>(&bravo).is_empty());
    tick(&mut server);
    assert_eq!(entity_events(&bravo), [(alex, 60)]);
    let seen = ids(&bravo);
    assert!(first(&seen, cb::ENTITY_EVENT) < first(&seen, cb::REMOVE_ENTITIES));
    assert_eq!(
        decoded::<RemoveEntities>(&bravo)[0].entity_ids,
        [VarInt(alex)]
    );
    // The dead player sees event 60 and loses every entity it saw.
    assert_eq!(entity_events(&server.alex), [(alex, 60)]);
    assert_eq!(
        decoded::<RemoveEntities>(&server.alex)[0].entity_ids,
        [VarInt(bravo_id)]
    );
    assert!(server.state.players[&1].body_removed());
    // Nobody pairs again until the respawn.
    clear(&bravo);
    clear(&server.alex);
    for _ in 0..5 {
        tick(&mut server);
    }
    assert!(!ids(&bravo).contains(&cb::ADD_ENTITY));
    assert!(!ids(&server.alex).contains(&cb::ADD_ENTITY));
}

#[test]
fn kill_living_and_others() {
    let (mut server, _bravo) = two();
    server.run("summon minecraft:item 3.5 -60 3.5 {Item:{id:\"minecraft:stone\",count:1}}");
    assert_eq!(server.state.item_count(), 1);
    server.chats();
    // Players die (creative too: `generic_kill` bypasses invulnerability), other entities are
    // removed.
    server.run("gamemode creative");
    server.chats();
    server.run("kill @e[type=minecraft:item]");
    assert_eq!(server.only_key(), "commands.kill.success.single");
    assert_eq!(server.state.item_count(), 0);
    server.run("kill @a");
    let chats = server.chats();
    let keys: Vec<String> = chats.iter().map(key).collect();
    assert!(
        keys.contains(&"commands.kill.success.multiple".to_owned()),
        "{keys:?}"
    );
    assert!(server.state.players[&1].living().dead);
    assert!(server.state.players[&2].living().dead);
    // Without targets: the source itself; a dead player's hurt is refused but still counts.
    server.run("kill");
    assert_eq!(server.only_key(), "commands.kill.success.single");
    server.run("kill @e[type=minecraft:item]");
    assert_eq!(server.only_key(), "argument.entity.notfound.entity");
}

/// A tagged pig saved with its chunk and loaded again is still found by its tag: `/kill`
/// removes it and its removal reaches the client, as Paper's does. The chunk saves and
/// unloads when the player leaves and loads from storage when they come back.
#[test]
fn kill_removes_a_tagged_pig_loaded_from_disk() {
    let mut server = server();
    let at = server.state.players[&1].pos();
    let pig_at = Vec3::new(at.x + 3.0, at.y, at.z);
    let nbt = Compound::new().with(
        "Tags",
        plank_nbt::Tag::List(vec![plank_nbt::Tag::String("saved_pig".to_owned())]),
    );
    server
        .state
        .summon_entity("minecraft:pig", pig_at, Some(&nbt))
        .unwrap();
    tick(&mut server);
    let tagged = |server: &Server| {
        server
            .state
            .block_changes
            .context
            .entities
            .iter()
            .find(|entity| entity.base.tags.iter().any(|tag| tag == "saved_pig"))
            .map(|entity| entity.base.id)
    };
    assert!(tagged(&server).is_some(), "the summoned pig has its tag");
    // The player leaves: its chunks autosave and unload.
    server
        .state
        .handle(Inbound::Leave { connection: 1 }, Instant::now());
    for _ in 0..400 {
        tick(&mut server);
    }
    assert!(tagged(&server).is_none(), "the pig left with its chunk");
    // The player comes back: the chunk loads from storage.
    server.alex = join(
        &mut server.state,
        &server.storage,
        &server.channel,
        1,
        "Alex",
    );
    for _ in 0..4 {
        tick(&mut server);
    }
    let pig = tagged(&server).expect("the pig is back from disk with its tag");
    server.run("kill @e[tag=saved_pig]");
    let keys: Vec<String> = server.chats().iter().map(key).collect();
    assert!(
        keys.iter().any(|key| key == "commands.kill.success.single"),
        "{keys:?}"
    );
    // Its death animation runs and it is removed.
    for _ in 0..25 {
        tick(&mut server);
    }
    assert!(tagged(&server).is_none(), "the death tick removed it");
    let removed: Vec<i32> = decoded::<RemoveEntities>(&server.alex)
        .iter()
        .flat_map(|packet| packet.entity_ids.iter().map(|id| id.0))
        .collect();
    assert!(
        removed.contains(&pig),
        "its removal reached the client: {removed:?}"
    );
}

// --- /kill of non-player entities: the class overrides of Entity.kill(ServerLevel) ----------

use plank_game::entity::EntityKind;
use plank_items::{ComponentValue, ItemId, ItemStack};
use plank_nbt::Compound;
use plank_types::{BlockPos, Vec3};

/// The stored mob `id`.
fn mob_of(server: &Server, id: i32) -> &plank_game::entity::mob::Mob {
    match &server
        .state
        .block_changes
        .context
        .entities
        .get(id)
        .unwrap()
        .kind
    {
        EntityKind::Mob(mob) => mob,
        _ => panic!("{id} is not a mob"),
    }
}

/// The ids of the stored entities of the type `name`, in store order.
fn ids_of(server: &Server, name: &str) -> Vec<i32> {
    let type_id = i32::from(plank_data::entities::entity_type_id(name).unwrap());
    server
        .state
        .block_changes
        .context
        .entities
        .iter()
        .filter(|entity| entity.base.type_id == type_id)
        .map(|entity| entity.base.id)
        .collect()
}

/// The experience orbs of the level.
fn orbs(server: &Server) -> usize {
    server
        .state
        .block_changes
        .context
        .entities
        .iter()
        .filter(|entity| matches!(entity.kind, EntityKind::ExperienceOrb(_)))
        .count()
}

/// The `commands.kill.*` feedback keys of the chats.
fn kill_keys(server: &Server) -> Vec<String> {
    server
        .chats()
        .iter()
        .map(key)
        .filter(|key| key.starts_with("commands.kill."))
        .collect()
}

/// A cow dies through the damage pipeline: the death path runs (it is dead, its loot drops)
/// and no experience drops, since no player hurt it.
#[test]
fn a_killed_cow_runs_the_damage_path() {
    let (mut server, _bravo) = two();
    let cow = server
        .state
        .summon_entity("minecraft:cow", Vec3::new(3.5, -60.0, 3.5), None)
        .unwrap();
    server.run("kill @e[type=minecraft:cow]");
    assert_eq!(kill_keys(&server), ["commands.kill.success.single"]);
    assert!(mob_of(&server, cow).living.dead);
    assert!(server.state.item_count() >= 1, "the cow's drops");
    assert_eq!(orbs(&server), 0, "no player hit it, no experience");
}

/// A slime splits on death like any killed slime (the size-3 slime leaves smaller ones).
#[test]
fn a_killed_slime_splits() {
    let (mut server, _bravo) = two();
    let nbt = Compound::new().with("Size", 2_i32);
    let slime = server
        .state
        .summon_entity("minecraft:slime", Vec3::new(3.5, -60.0, 3.5), Some(&nbt))
        .unwrap();
    server.run("kill @e[type=minecraft:slime]");
    assert!(mob_of(&server, slime).living.dead);
    // The split runs when the corpse leaves the level (20 death ticks).
    for _ in 0..21 {
        tick(&mut server);
    }
    assert!(
        ids_of(&server, "minecraft:slime").len() >= 2,
        "the split children"
    );
}

/// A villager dies like any living entity (removed after its death ticks).
#[test]
fn a_killed_villager_dies() {
    let (mut server, _bravo) = two();
    let villager = server
        .state
        .summon_entity("minecraft:villager", Vec3::new(3.5, -60.0, 3.5), None)
        .unwrap();
    server.run("kill @e[type=minecraft:villager]");
    assert!(mob_of(&server, villager).living.dead);
}

/// A mob holding a totem does not keep it: `generic_kill` bypasses the totem rule
/// (`checkTotemDeathProtection` refuses `#bypasses_invulnerability` damage).
#[test]
fn a_totem_does_not_save_a_killed_mob() {
    let (mut server, _bravo) = two();
    let zombie = server
        .state
        .summon_entity("minecraft:zombie", Vec3::new(3.5, -60.0, 3.5), None)
        .unwrap();
    {
        let totem = ItemStack::of(ItemId::from_name("minecraft:totem_of_undying").unwrap(), 1);
        let entity = server
            .state
            .block_changes
            .context
            .entities
            .get_mut(zombie)
            .unwrap();
        let EntityKind::Mob(mob) = &mut entity.kind else {
            panic!("a zombie is a mob");
        };
        mob.mob.equipment.set(
            plank_items::components::equippable::EquipmentSlot::Mainhand,
            totem,
        );
    }
    server.run("kill @e[type=minecraft:zombie]");
    let mob = mob_of(&server, zombie);
    assert!(mob.living.dead, "the totem did not save it");
}

/// An armor stand is a `LivingEntity`: `generic_kill` reaches its `hurtServer`'s
/// `bypasses_invulnerability` branch, so it is removed without drops.
#[test]
fn a_killed_armor_stand_is_removed_without_drops() {
    let (mut server, _bravo) = two();
    let stand = server
        .state
        .summon_entity("minecraft:armor_stand", Vec3::new(3.5, -60.0, 3.5), None)
        .unwrap();
    let items = server.state.item_count();
    server.run("kill @e[type=minecraft:armor_stand]");
    assert!(
        server
            .state
            .block_changes
            .context
            .entities
            .get(stand)
            .is_none()
    );
    assert_eq!(server.state.item_count(), items, "no drops");
}

/// The dragon is removed and its fight told at once (`EnderDragon.kill`), not hurt.
#[test]
fn a_killed_dragon_is_removed_and_its_fight_told() {
    use plank_game::world::EndFightEvent;

    let (mut server, _bravo) = two();
    let dragon = server
        .state
        .summon_entity("minecraft:ender_dragon", Vec3::new(3.5, -60.0, 3.5), None)
        .unwrap();
    let uuid = server
        .state
        .block_changes
        .context
        .entities
        .get(dragon)
        .unwrap()
        .base
        .uuid;
    server.run("kill @e[type=minecraft:ender_dragon]");
    assert!(
        server
            .state
            .block_changes
            .context
            .entities
            .get(dragon)
            .is_none()
    );
    assert!(
        server
            .state
            .block_changes
            .context
            .end_fight_events
            .contains(&EndFightEvent::DragonKilled { id: dragon, uuid })
    );
}

/// An end crystal killed by the command is removed without exploding (`EndCrystal.kill`
/// tells the fight, it does not hurt the crystal).
#[test]
fn a_killed_end_crystal_is_removed_without_exploding() {
    let (mut server, bravo) = two();
    let crystal = server
        .state
        .summon_entity("minecraft:end_crystal", Vec3::new(3.5, -60.0, 3.5), None)
        .unwrap();
    server.run("kill @e[type=minecraft:end_crystal]");
    assert!(
        server
            .state
            .block_changes
            .context
            .entities
            .get(crystal)
            .is_none()
    );
    assert!(!ids(&bravo).contains(&cb::EXPLODE), "no explosion packet");
}

/// An item is removed by `Entity.kill` (no death path, no drops).
#[test]
fn a_killed_item_is_removed() {
    let (mut server, _bravo) = two();
    server
        .state
        .summon_entity(
            "minecraft:item",
            Vec3::new(3.5, -60.0, 3.5),
            Some(&Compound::new().with("Item", {
                let mut item = Compound::new();
                item.insert("id", "minecraft:stone");
                item.insert("count", 1_i32);
                item
            })),
        )
        .unwrap();
    assert_eq!(server.state.item_count(), 1);
    server.run("kill @e[type=minecraft:item]");
    assert_eq!(server.state.item_count(), 0);
    assert_eq!(kill_keys(&server), ["commands.kill.success.single"]);
}

/// A framed map's marker leaves the map's saved data when the frame is killed (the source's
/// `ItemFrame.onKilled` in 26.3, its `kill(level)` in 26.4: the same effect).
#[test]
fn a_killed_frame_drops_its_map_marker() {
    use plank_game::map::{MapData, frame_key};
    use plank_items::ComponentType;

    let (mut server, _bravo) = two();
    let frame_pos = Vec3::new(2.5, -60.0, 1.5);
    let block = BlockPos::new(2, -60, 1);
    let mut map = ItemStack::of(ItemId::from_name("minecraft:filled_map").unwrap(), 1);
    map.set(ComponentType::MAP_ID, ComponentValue::Int(7));
    let frame = server
        .state
        .summon_entity("minecraft:item_frame", frame_pos, None)
        .unwrap();
    {
        let entity = server
            .state
            .block_changes
            .context
            .entities
            .get_mut(frame)
            .unwrap();
        let EntityKind::Static(stored) = &mut entity.kind else {
            panic!("a static entity");
        };
        stored.raw.insert("Facing", plank_nbt::Tag::Byte(3));
        stored.raw.insert(
            "block_pos",
            plank_nbt::Tag::IntArray(vec![block.x, block.y, block.z]),
        );
        stored.set_frame_item(&map);
    }
    let dimension = plank_types::Identifier::parse("minecraft:overworld").unwrap();
    server
        .state
        .world
        .maps
        .insert(7, MapData::fresh(0.5, 0.5, 0, true, false, dimension));
    server.state.map_ticked_in_frame(1, &map, block, 0, frame);
    assert!(
        server
            .state
            .world
            .maps
            .get(7)
            .unwrap()
            .data
            .frames
            .contains_key(&frame_key(block))
    );
    server.run("kill @e[type=minecraft:item_frame]");
    assert!(
        server
            .state
            .world
            .maps
            .get(7)
            .unwrap()
            .data
            .frames
            .is_empty()
    );
}

/// Several targets at once: the multiple feedback and every target dead.
#[test]
fn killing_several_targets_at_once() {
    let (mut server, _bravo) = two();
    let first = server
        .state
        .summon_entity("minecraft:cow", Vec3::new(3.5, -60.0, 3.5), None)
        .unwrap();
    let second = server
        .state
        .summon_entity("minecraft:cow", Vec3::new(5.5, -60.0, 3.5), None)
        .unwrap();
    server.run("kill @e[type=minecraft:cow]");
    assert_eq!(kill_keys(&server), ["commands.kill.success.multiple"]);
    assert!(mob_of(&server, first).living.dead);
    assert!(mob_of(&server, second).living.dead);
}
