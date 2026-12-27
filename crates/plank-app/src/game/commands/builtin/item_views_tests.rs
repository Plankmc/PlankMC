//! What other players get of a stack they only see is Paper's default form: a container
//! arrives empty, a bundle holds paper stacks of the same fullness and a crossbow one
//! projectile. The owner's own view stays complete.

use std::time::Instant;

use plank_data::GameVersion;
use plank_data::game_data::with_version;
use plank_items::{ComponentType, ComponentValue, ItemStack};
use plank_nbt::{Compound, Tag};
use plank_ports::Outbound;
use plank_protocol::Decode;
use plank_protocol::ids::play::clientbound as cb;
use plank_protocol::packets::play::{
    BlockEntityData, ContainerSetSlot, EntityDataValue, SetEntityData, SetEquipment,
    SetPlayerInventory,
};
use plank_protocol::types::{EncodedStack, VarInt};

use super::setblock::test_support::{Server, server};

const VERSIONS: [GameVersion; 2] = [GameVersion::V26_3, GameVersion::V26_4];

/// The play packets `Alex` received, then clears the recording.
fn packets(server: &mut Server) -> Vec<(i32, Vec<u8>)> {
    // What a client needs to measure a stack's components.
    crate::install_protocol_hooks();
    for _ in 0..3 {
        server.state.tick(Instant::now());
    }
    let mut recorded = server.alex.0.lock().unwrap();
    let packets = recorded
        .iter()
        .filter_map(|message| match message {
            Outbound::Packet(bytes) => {
                let mut body: &[u8] = bytes;
                let id = VarInt::decode(&mut body).ok()?.0;
                Some((id, body.to_vec()))
            }
            _ => None,
        })
        .collect();
    recorded.clear();
    packets
}

/// The non-empty stacks of the equipment and entity data packets.
fn seen(packets: &[(i32, Vec<u8>)]) -> Vec<EncodedStack> {
    let mut stacks = Vec::new();
    for (id, body) in packets {
        let mut body: &[u8] = body;
        if *id == cb::SET_EQUIPMENT {
            let packet = SetEquipment::decode(&mut body).unwrap();
            stacks.extend(packet.entries.into_iter().map(|entry| entry.stack));
        } else if *id == cb::SET_ENTITY_DATA {
            let packet = SetEntityData::decode(&mut body).unwrap();
            stacks.extend(
                packet
                    .items
                    .into_iter()
                    .filter_map(|item| match item.value {
                        EntityDataValue::ItemStack(stack) => Some(stack),
                        _ => None,
                    }),
            );
        }
    }
    stacks.retain(|stack| !stack.is_empty());
    stacks
}

fn decode(stack: &EncodedStack) -> ItemStack {
    plank_items::wire::decode_optional_stack(stack.as_bytes()).unwrap()
}

fn stack(snbt: &str) -> ItemStack {
    let Tag::Compound(tag) = plank_nbt::snbt::parse(snbt).unwrap() else {
        panic!("not a compound: {snbt}");
    };
    ItemStack::from_nbt(&tag).unwrap()
}

const BOX: &str = "{id:\"minecraft:shulker_box\",count:1,components:{\"minecraft:container\":\
                   [{slot:0,item:{id:\"minecraft:diamond\",count:64}}]}}";
const BUNDLE: &str = "{id:\"minecraft:bundle\",count:1,components:{\"minecraft:bundle_contents\":\
                      [{id:\"minecraft:stone\",count:32}]}}";
const CROSSBOW: &str = "{id:\"minecraft:crossbow\",count:1,components:\
                        {\"minecraft:charged_projectiles\":[{id:\"minecraft:spectral_arrow\",\
                        count:1},{id:\"minecraft:arrow\",count:1},{id:\"minecraft:arrow\",\
                        count:1}]}}";

/// What is seen of each of the three.
const SEEN: [(&str, &str); 3] = [
    (BOX, "{id:\"minecraft:shulker_box\",count:1}"),
    (
        BUNDLE,
        "{id:\"minecraft:bundle\",count:1,components:{\"minecraft:bundle_contents\":\
         [{id:\"minecraft:paper\",count:32}]}}",
    ),
    (
        CROSSBOW,
        "{id:\"minecraft:crossbow\",count:1,components:{\"minecraft:charged_projectiles\":\
         [{id:\"minecraft:arrow\",count:1}]}}",
    ),
];

/// Every entity that shows a stack: the summon command with `%` for the stack.
const SENDERS: [&str; 13] = [
    "item 2 -50 2 {Item:%,PickupDelay:32767s,NoGravity:1b}",
    "item_frame 2 -50 2 {Item:%,Facing:1b,Fixed:1b}",
    "glow_item_frame 2 -50 2 {Item:%,Facing:1b,Fixed:1b}",
    "armor_stand 2 -50 2 {equipment:{mainhand:%},NoGravity:1b}",
    "zombie 2 -50 2 {equipment:{mainhand:%},NoAI:1b,NoGravity:1b}",
    "item_display 2 -50 2 {item:%}",
    "snowball 2 -50 2 {Item:%,NoGravity:1b}",
    "egg 2 -50 2 {Item:%,NoGravity:1b}",
    "ender_pearl 2 -50 2 {Item:%,NoGravity:1b}",
    "small_fireball 2 -50 2 {Item:%}",
    "firework_rocket 2 -50 2 {FireworksItem:%,LifeTime:1000}",
    "eye_of_ender 2 -50 2 {Item:%}",
    "ominous_item_spawner 2 -50 2 {item:%,spawn_item_after_ticks:1000L}",
];

#[test]
fn a_stack_shown_on_an_entity_is_sent_in_its_seen_form() {
    for version in VERSIONS {
        with_version(version, || {
            let mut server = server();
            let mut wrong = Vec::new();
            for sender in SENDERS {
                for (held, shown) in SEEN {
                    packets(&mut server);
                    server.run(&format!("summon {}", sender.replace('%', held)));
                    let stacks = seen(&packets(&mut server));
                    if stacks.is_empty() {
                        wrong.push(format!("{sender}: nothing sent"));
                    }
                    for sent in &stacks {
                        if decode(sent) != stack(shown) || sent.as_bytes().len() > 64 {
                            wrong.push(format!(
                                "{sender}: {} bytes, {:?}",
                                sent.as_bytes().len(),
                                decode(sent)
                            ));
                        }
                    }
                    server.run("kill @e[type=!player]");
                }
                // A plain stack is sent as it is.
                packets(&mut server);
                server.run(&format!(
                    "summon {}",
                    sender.replace('%', "{id:\"minecraft:stone\",count:3}")
                ));
                let plain = stack("{id:\"minecraft:stone\",count:3}");
                for sent in seen(&packets(&mut server)) {
                    // A thrown item shows one of its stack.
                    assert_eq!(
                        decode(&sent).copy_with_count(3),
                        plain,
                        "{version} {sender}"
                    );
                }
                server.run("kill @e[type=!player]");
            }
            assert!(wrong.is_empty(), "{version}:\n{}", wrong.join("\n"));
        });
    }
}

/// The shelf is the one block whose update tag is reduced; its own data stays complete.
#[test]
fn a_shelf_shows_the_seen_form_of_its_stacks() {
    for version in VERSIONS {
        with_version(version, || {
            let mut server = server();
            let mut wrong = Vec::new();
            for (held, shown) in SEEN {
                server.run("setblock 2 -50 2 air");
                packets(&mut server);
                let entry = held.replacen('{', "{Slot:0b,", 1);
                server.run(&format!("setblock 2 -50 2 oak_shelf{{Items:[{entry}]}}"));
                let sent: Vec<Compound> = packets(&mut server)
                    .iter()
                    .filter(|(id, _)| *id == cb::BLOCK_ENTITY_DATA)
                    .filter_map(|(_, body)| {
                        let data = BlockEntityData::decode(&mut &body[..]).unwrap();
                        match data.data.0 {
                            Some(Tag::Compound(tag)) => Some(tag),
                            _ => None,
                        }
                    })
                    .collect();
                let items: Vec<ItemStack> = sent
                    .iter()
                    .flat_map(|tag| tag.list("Items").unwrap_or(&[]))
                    .filter_map(Tag::as_compound)
                    .map(|entry| ItemStack::from_nbt(entry).unwrap())
                    .collect();
                if items.is_empty() || items.iter().any(|item| *item != stack(shown)) {
                    wrong.push(format!("{held}: {sent:?}"));
                }
            }
            assert!(wrong.is_empty(), "{version}:\n{}", wrong.join("\n"));
        });
    }
}

/// The player who is given a stack gets all of it.
#[test]
fn the_owner_gets_the_whole_stack() {
    let mut server = server();
    packets(&mut server);
    server
        .run("give @s shulker_box[container=[{slot:0,item:{id:\"minecraft:diamond\",count:64}}]]");
    let owned: Vec<ItemStack> = packets(&mut server)
        .iter()
        .filter_map(|(id, body)| {
            let mut body: &[u8] = body;
            if *id == cb::SET_PLAYER_INVENTORY {
                Some(decode(
                    &SetPlayerInventory::decode(&mut body).unwrap().stack,
                ))
            } else if *id == cb::CONTAINER_SET_SLOT {
                Some(decode(&ContainerSetSlot::decode(&mut body).unwrap().stack))
            } else {
                None
            }
        })
        .filter(|sent| !sent.is_empty())
        .collect();
    assert_eq!(owned, [stack(BOX)]);
    let container = owned[0].get(ComponentType::CONTAINER);
    assert!(
        matches!(container, Some(ComponentValue::Container(c)) if c.items.len() == 1),
        "{container:?}"
    );
}
