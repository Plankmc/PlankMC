//! Stored ids through the commands: ids without a namespace in command data, and what a
//! block command's `destroy` leaves of a container that holds an item Plank cannot read.

use std::collections::BTreeMap;
use std::time::Instant;

use plank_data::GameVersion;
use plank_data::game_data::with_version;
use plank_game::entity::EntityKind;
use plank_game::world::BlockWorld;
use plank_types::BlockPos;

use super::setblock::test_support::{Server, key, server};

const VERSIONS: [GameVersion; 2] = [GameVersion::V26_3, GameVersion::V26_4];
const AT: BlockPos = BlockPos::new(2, -50, 2);

/// Runs `command` and requires the success message `expected`.
fn succeeds(server: &mut Server, command: &str, expected: &str) {
    server.chats();
    server.run(command);
    let chats = server.chats();
    assert_eq!(
        chats.first().map(key).as_deref(),
        Some(expected),
        "{command}: {chats:?}"
    );
}

/// The item entities of the level, as counts by stack (without the count), then removed.
fn take_drops(server: &mut Server) -> BTreeMap<String, i32> {
    server.state.tick(Instant::now());
    let mut drops = BTreeMap::new();
    for entity in server.state.block_changes.context.entities.iter() {
        if let EntityKind::Item(item) = &entity.kind {
            let stack = item.stack();
            *drops
                .entry(format!("{:?}", stack.copy_with_count(1)))
                .or_insert(0) += stack.count();
        }
    }
    server.run("kill @e[type=!player]");
    server.state.tick(Instant::now());
    server.chats();
    drops
}

#[test]
fn command_data_reads_ids_without_a_namespace() {
    for version in VERSIONS {
        with_version(version, || {
            let mut server = server();
            succeeds(
                &mut server,
                "summon item 2 -50 2 {Item:{id:\"stone\",count:1}}",
                "commands.summon.success",
            );
            take_drops(&mut server);
            for given in [
                "shulker_box[container=[{slot:0,item:{id:\"stone\"}}]]",
                "bundle[bundle_contents=[{id:\"stone\"}]]",
                "crossbow[charged_projectiles=[{id:\"arrow\"}]]",
            ] {
                succeeds(
                    &mut server,
                    &format!("give @s {given}"),
                    "commands.give.success.single",
                );
            }
            succeeds(
                &mut server,
                "setblock 2 -50 2 chest{Items:[{Slot:0b,id:\"diamond\",count:2}]}",
                "commands.setblock.success",
            );
            succeeds(
                &mut server,
                "data modify block 2 -50 2 Items append value {Slot:1b,id:\"emerald\",count:3}",
                "commands.data.block.modified",
            );
            succeeds(
                &mut server,
                "setblock 2 -50 2 air destroy",
                "commands.setblock.success",
            );
            let drops = format!("{:?}", take_drops(&mut server));
            for item in ["minecraft:diamond", "minecraft:emerald", "minecraft:chest"] {
                assert!(drops.contains(item), "{version} {item}: {drops}");
            }
            // A chest with a table named without its namespace is filled from it.
            succeeds(
                &mut server,
                "setblock 2 -50 2 chest{LootTable:\"chests/simple_dungeon\",LootTableSeed:7L}",
                "commands.setblock.success",
            );
            succeeds(
                &mut server,
                "setblock 2 -50 2 air destroy",
                "commands.setblock.success",
            );
            let drops = take_drops(&mut server);
            assert!(drops.len() > 1, "{version}: {drops:?}");
        });
    }
}

/// A block holding items: its state, its data with the good items alone, and its data with
/// an item Plank cannot read beside them (in the one slot of a single-slot block).
struct Holder {
    block: String,
    good: String,
    with_unknown: String,
}

fn holders() -> Vec<Holder> {
    const UNKNOWN: &str = "{id:\"mod:thing\",count:1}";
    let listed = |block: &str, good: &str| Holder {
        block: block.to_owned(),
        good: format!("{{Items:[{{Slot:0b,id:\"minecraft:{good}\",count:1}}]}}"),
        with_unknown: format!(
            "{{Items:[{{Slot:0b,id:\"minecraft:{good}\",count:1}},\
             {{Slot:1b,id:\"mod:thing\",count:1}}]}}"
        ),
    };
    let single = |block: &str, field: &str| Holder {
        block: block.to_owned(),
        good: String::new(),
        with_unknown: format!("{{{field}:{UNKNOWN}}}"),
    };
    let mut holders: Vec<Holder> = [
        "chest",
        "trapped_chest",
        "barrel",
        "shulker_box",
        "dispenser",
        "dropper",
        "hopper",
        "furnace",
        "smoker",
        "blast_furnace",
        "brewing_stand",
        "crafter",
        // Unlit: a lit one hands back what it cannot cook on its own tick.
        "campfire[lit=false]",
        "oak_shelf",
    ]
    .into_iter()
    .map(|block| listed(block, "stone"))
    .collect();
    holders.push(listed("chiseled_bookshelf[slot_0_occupied=true]", "book"));
    holders.push(single("lectern[has_book=true]", "Book"));
    holders.push(single("jukebox[has_record=true]", "RecordItem"));
    holders.push(single("decorated_pot", "item"));
    holders
}

/// Places `block` with `data` and runs `command`; what dropped.
fn removed(server: &mut Server, block: &str, data: &str, command: &str) -> BTreeMap<String, i32> {
    succeeds(
        server,
        &format!("setblock 2 -50 2 {block}{data}"),
        "commands.setblock.success",
    );
    take_drops(server);
    server.run(command);
    server.chats();
    assert!(
        plank_data::blocks::is_air(server.block(AT)),
        "{command}: {block} is still there"
    );
    take_drops(server)
}

#[test]
fn a_destroy_command_drops_the_block_and_every_readable_item() {
    for version in VERSIONS {
        with_version(version, || {
            let mut server = server();
            let mut wrong = Vec::new();
            for holder in holders() {
                for command in [
                    "setblock 2 -50 2 air destroy",
                    "fill 2 -50 2 2 -50 2 air destroy",
                ] {
                    let expected = removed(&mut server, &holder.block, &holder.good, command);
                    let found = removed(&mut server, &holder.block, &holder.with_unknown, command);
                    if found != expected {
                        wrong.push(format!(
                            "{} ({command}): {found:?}, expected {expected:?}",
                            holder.block
                        ));
                    }
                }
            }
            assert!(wrong.is_empty(), "{version}:\n{}", wrong.join("\n"));
        });
    }
}

/// The other ways a command can meet such a block: `keep` leaves it, `replace` clears it
/// like any container (nothing drops), and a break that is not a command's leaves it whole.
#[test]
fn a_locked_container_is_kept_or_cleared_as_a_whole() {
    for version in VERSIONS {
        with_version(version, || {
            let mut server = server();
            for holder in holders() {
                let place = format!("setblock 2 -50 2 {}{}", holder.block, holder.with_unknown);
                succeeds(&mut server, &place, "commands.setblock.success");
                let before = server
                    .state
                    .level_blocks()
                    .block_entity(AT)
                    .map(|entity| entity.nbt.clone());
                server.run("setblock 2 -50 2 stone keep");
                let broke = plank_game::world::destroy_block(
                    &mut server.state.level_blocks(),
                    AT,
                    true,
                    None,
                    512,
                );
                assert!(!broke, "{version} {}", holder.block);
                let after = server
                    .state
                    .level_blocks()
                    .block_entity(AT)
                    .map(|entity| entity.nbt.clone());
                assert_eq!(after, before, "{version} {}", holder.block);
                assert!(take_drops(&mut server).is_empty(), "{}", holder.block);
                succeeds(
                    &mut server,
                    "setblock 2 -50 2 air replace",
                    "commands.setblock.success",
                );
                assert!(take_drops(&mut server).is_empty(), "{}", holder.block);
            }
        });
    }
}

/// The block at `AT`, whatever its properties (a brewing stand sets its bottle flags on its
/// own tick).
fn standing(server: &mut Server) -> &'static str {
    plank_data::blocks::block_of_state(server.block(AT)).map_or("", |block| block.name)
}

/// An explosion and a piston leave such a block whole; beside the same blocks without the
/// unreadable item, which they do take away.
#[test]
fn an_explosion_and_a_piston_leave_a_locked_container_whole() {
    let mut server = server();
    for holder in holders() {
        for (data, stays) in [(&holder.good, false), (&holder.with_unknown, true)] {
            succeeds(
                &mut server,
                &format!("setblock 2 -50 2 {}{data}", holder.block),
                "commands.setblock.success",
            );
            let before = standing(&mut server);
            succeeds(
                &mut server,
                "summon tnt 3.5 -50 2.5 {fuse:0s}",
                "commands.summon.success",
            );
            for _ in 0..2 {
                server.state.tick(Instant::now());
            }
            assert_eq!(
                standing(&mut server) == before,
                stays,
                "{}{data}",
                holder.block
            );
            take_drops(&mut server);
            server.run("setblock 2 -50 2 air replace");
        }
    }
    // A piston pops a shulker box.
    for (data, stays) in [
        ("{Items:[{Slot:0b,id:\"minecraft:stone\",count:1}]}", false),
        ("{Items:[{Slot:0b,id:\"mod:thing\",count:1}]}", true),
    ] {
        succeeds(
            &mut server,
            &format!("setblock 2 -50 2 shulker_box{data}"),
            "commands.setblock.success",
        );
        let before = standing(&mut server);
        server.run("setblock 1 -50 2 piston[facing=east]");
        server.run("setblock 0 -50 2 redstone_block");
        for _ in 0..5 {
            server.state.tick(Instant::now());
        }
        assert_eq!(standing(&mut server) == before, stays, "{data}");
        server.run("setblock 0 -50 2 air");
        for _ in 0..5 {
            server.state.tick(Instant::now());
        }
        server.run("setblock 1 -50 2 air");
        server.run("setblock 2 -50 2 air replace");
        take_drops(&mut server);
    }
}

/// A chest minecart and a donkey that go lose only the item that cannot be read.
#[test]
fn a_carrier_that_dies_scatters_every_readable_item() {
    for version in VERSIONS {
        with_version(version, || {
            let mut server = server();
            for (kind, extra) in [
                ("chest_minecart", ""),
                ("oak_chest_boat", ""),
                ("donkey", "ChestedHorse:1b,"),
            ] {
                succeeds(
                    &mut server,
                    &format!(
                        "summon {kind} 2 -50 2 {{{extra}Items:[{{Slot:0b,id:\"diamond\",count:2}},\
                         {{Slot:1b,id:\"mod:thing\",count:1}}]}}"
                    ),
                    "commands.summon.success",
                );
                server.run(&format!("kill @e[type={kind}]"));
                server.chats();
                let drops = take_drops(&mut server);
                let diamonds: i32 = drops
                    .iter()
                    .filter(|(stack, _)| stack.contains("minecraft:diamond"))
                    .map(|(_, count)| count)
                    .sum();
                assert_eq!(diamonds, 2, "{version} {kind}: {drops:?}");
            }
        });
    }
}
