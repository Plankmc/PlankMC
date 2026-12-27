//! Ids stored without a namespace, and a destroyed container with an item no server can
//! read, against a throwaway Paper and an in-process Plank running the same RCON commands
//! (26.3 and 26.4).
//!
//! Each case places or summons something whose data names ids without `minecraft:`, reads
//! it back with `/data get` or removes it and lists what lies on the ground, and compares
//! the answers. Of a container holding an unknown item only the `destroy` commands and the
//! kill of a carrier are compared: keeping such a block against anything else is Plank's
//! documented protection.
//!
//! ```text
//! cargo nextest run -p plank-testkit --features docker --test docker --profile docker \
//!     --run-ignored all -E 'test(/^differential_stored_ids::/)'
//! ```

#![cfg(feature = "docker")]
// Test code: panicking on failure and printing progress are the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::print_stdout)]
// A linear script.
#![allow(clippy::too_many_lines)]

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::thread::sleep;
use std::time::Duration;

use plank_config::PlankConfig;
use plank_data::GameVersion;
use plank_net::RconSettings;
use plank_testkit::harness::{
    PlankUnderTest, TempWorld, ensure_paper_26_4, launch_config_with, paper_26_4_props,
    reference_settings, reference_world, start_plank_launch,
};
use plank_testkit::paper::{PaperProps, THROWAWAY_RCON_PASSWORD, ThrowawayPaper};
use plank_testkit::rcon::{Rcon, RconTarget};

const VIEW_DISTANCE: u8 = 2;

/// The block every block case stands at.
const AT: &str = "2 -60 2";

fn start_paper(version: GameVersion) -> (ThrowawayPaper, Rcon) {
    let props = if version == GameVersion::V26_4 {
        ensure_paper_26_4().expect("the 26.4 reference container");
        paper_26_4_props(VIEW_DISTANCE)
    } else {
        PaperProps::flat(VIEW_DISTANCE)
    };
    let world = TempWorld::empty().unwrap();
    let paper = ThrowawayPaper::start(world.path(), &props).expect("a throwaway Paper");
    println!("Paper build: {}", paper.build());
    let rcon = paper
        .rcon_target()
        .wait_ready(Duration::from_secs(60))
        .expect("Paper RCON");
    (paper, rcon)
}

fn start_plank(version: GameVersion) -> (PlankUnderTest, Rcon) {
    let world = TempWorld::empty().unwrap();
    let mut settings = reference_settings();
    settings.view_distance = VIEW_DISTANCE;
    settings.simulation_distance = VIEW_DISTANCE;
    let config = reference_world(world.path());
    let mut plank = PlankConfig::default();
    plank.world.game_version = version;
    let mut launch = launch_config_with(&world, settings, config, None, plank).unwrap();
    launch.rcon = Some(RconSettings {
        bind: SocketAddr::from(([127, 0, 0, 1], 0)),
        password: THROWAWAY_RCON_PASSWORD.to_owned(),
    });
    let server = start_plank_launch(world, launch).unwrap();
    let target = RconTarget::new(server.rcon_addr().unwrap(), THROWAWAY_RCON_PASSWORD);
    let rcon = target.wait_ready(Duration::from_secs(60)).unwrap();
    (server, rcon)
}

/// One case: the commands that set it up, then what is read of it.
struct Case {
    name: &'static str,
    setup: Vec<String>,
    /// `/data get` commands whose whole answer is compared.
    read: Vec<String>,
    /// The command that removes it; then the items on the ground are compared.
    remove: Option<String>,
}

fn block(name: &'static str, data: &str, read: &[&str], destroy: bool) -> Case {
    Case {
        name,
        setup: vec![format!("setblock {AT} {data}")],
        read: read
            .iter()
            .map(|path| format!("data get block {AT} {path}"))
            .collect(),
        remove: destroy.then(|| format!("setblock {AT} air destroy")),
    }
}

/// An entity tagged after its kind, held still so that both servers read the same one (a
/// mob the case before killed may still be dying, so no two cases share a tag).
fn entity(name: &'static str, kind: &str, nbt: &str, read: &[&str], kill: bool) -> Case {
    let tag = format!("{}_{}", kind, nbt.len());
    Case {
        name,
        setup: vec![format!(
            "summon {kind} 8.5 -60 8.5 {{Tags:[\"{tag}\"],NoAI:1b,NoGravity:1b,Silent:1b{nbt}}}"
        )],
        read: read
            .iter()
            .map(|path| format!("data get entity @e[tag={tag},limit=1] {path}"))
            .collect(),
        remove: kill.then(|| format!("kill @e[tag={tag}]")),
    }
}

fn short_id_cases() -> Vec<Case> {
    let mut cases = vec![
        block(
            "chest items",
            "chest{Items:[{Slot:0b,id:\"diamond\",count:2},{Slot:1b,id:\"stick\",count:3}]}",
            &[
                "Items[0].id",
                "Items[0].count",
                "Items[1].id",
                "Items[1].count",
            ],
            true,
        ),
        block(
            "chest loot table",
            "chest{LootTable:\"chests/simple_dungeon\",LootTableSeed:7L}",
            &["LootTable"],
            true,
        ),
        entity(
            "item entity",
            "item",
            ",Item:{id:\"stone\",count:4},PickupDelay:32767s",
            &["Item.id", "Item.count"],
            false,
        ),
        entity(
            "equipment",
            "zombie",
            ",equipment:{mainhand:{id:\"iron_sword\",count:1}}",
            &["equipment.mainhand.id", "equipment.mainhand.count"],
            false,
        ),
        entity(
            "active effects",
            "cow",
            ",active_effects:[{id:\"speed\",duration:-1}]",
            &["active_effects[0].id"],
            false,
        ),
        entity(
            "villager data",
            "villager",
            ",VillagerData:{profession:\"farmer\",type:\"desert\",level:2}",
            &[
                "VillagerData.profession",
                "VillagerData.type",
                "VillagerData.level",
            ],
            false,
        ),
        entity(
            "carried block",
            "enderman",
            ",carriedBlockState:\"gold_block\"",
            &["carriedBlockState"],
            false,
        ),
        entity(
            "arrow item",
            "arrow",
            ",item:{id:\"tipped_arrow\",count:1}",
            &["item.id"],
            false,
        ),
        entity(
            "chest minecart",
            "chest_minecart",
            ",Items:[{Slot:0b,id:\"diamond\",count:2}]",
            &["Items[0].id", "Items[0].count"],
            true,
        ),
        entity(
            "death loot table",
            "pig",
            ",DeathLootTable:\"chests/simple_dungeon\",DeathLootTableSeed:7L",
            &["DeathLootTable"],
            true,
        ),
    ];
    // A rider named without its namespace is there beside its vehicle.
    let mut rider = entity(
        "passenger",
        "pig",
        ",Passengers:[{id:\"chicken\",Tags:[\"r\"],NoAI:1b}]",
        &[],
        false,
    );
    rider.read = vec!["execute if entity @e[type=chicken,tag=r]".to_owned()];
    cases.push(rider);
    let mut appended = block("data modify", "barrel", &[], true);
    appended.setup.push(format!(
        "data modify block {AT} Items append value {{Slot:0b,id:\"emerald\",count:1}}"
    ));
    appended.read = vec![format!("data get block {AT} Items[0].id")];
    cases.push(appended);
    cases
}

/// A container with a readable item beside one that no server knows.
fn unknown_item_cases() -> Vec<Case> {
    const ITEMS: &str = "{Items:[{Slot:0b,id:\"minecraft:stone\",count:5},\
                         {Slot:1b,id:\"mod:thing\",count:1}]}";
    let mut cases: Vec<Case> = [
        ("unknown in a chest", "chest"),
        ("unknown in a barrel", "barrel"),
        ("unknown in a shulker box", "shulker_box"),
        ("unknown in a dispenser", "dispenser"),
        ("unknown in a furnace", "furnace"),
    ]
    .into_iter()
    .map(|(name, kind)| block(name, &format!("{kind}{ITEMS}"), &[], true))
    .collect();
    let mut filled = block(
        "unknown in a filled chest",
        &format!("chest{ITEMS}"),
        &[],
        true,
    );
    filled.remove = Some(format!("fill {AT} {AT} air destroy"));
    cases.push(filled);
    cases.push(entity(
        "unknown in a chest minecart",
        "chest_minecart",
        ",Items:[{Slot:0b,id:\"minecraft:stone\",count:5},{Slot:1b,id:\"mod:thing\",count:1}]",
        &[],
        true,
    ));
    cases
}

/// The paths of an item entity that say which stack it is: a path the stack does not have
/// answers with an error, the same on both servers.
const STACK: [&str; 3] = [
    "Item.id",
    "Item.components.\"minecraft:container\"[0].item",
    "Item.components.\"minecraft:container\"[1]",
];

/// One value of the item entity tagged `now`. The entity's name stands before it.
fn value(rcon: &mut Rcon, path: &str) -> String {
    let answer = rcon
        .command(&format!("data get entity @e[tag=now,limit=1] {path}"))
        .unwrap();
    answer
        .split_once("entity data: ")
        .map_or(answer.clone(), |(_, value)| value.to_owned())
}

/// The items on the ground, as counts by stack (entities of one stack may have merged on one
/// server only). Each is read alone, path by path: a long answer comes back shortened.
fn drops(rcon: &mut Rcon) -> BTreeMap<String, u64> {
    let mut drops = BTreeMap::new();
    for _ in 0..64 {
        rcon.command("tag @e[type=item,tag=!seen,limit=1] add now")
            .unwrap();
        if rcon
            .command("execute if entity @e[tag=now]")
            .unwrap()
            .contains("failed")
        {
            return drops;
        }
        let stack: Vec<String> = STACK.iter().map(|path| value(rcon, path)).collect();
        let count: u64 = value(rcon, "Item.count").parse().expect("a count");
        *drops.entry(stack.join(" | ")).or_insert(0) += count;
        rcon.command("tag @e[tag=now] add seen").unwrap();
        rcon.command("tag @e[tag=now] remove now").unwrap();
    }
    panic!("too many drops: {drops:?}");
}

fn clear(rcon: &mut Rcon) {
    rcon.command(&format!("setblock {AT} air")).unwrap();
    // Twice: what the first kill makes drop goes with the second.
    for _ in 0..2 {
        rcon.command("kill @e[type=!player]").unwrap();
        sleep(Duration::from_millis(200));
    }
}

/// What a server answers to `case`.
fn run(rcon: &mut Rcon, case: &Case) -> Vec<String> {
    clear(rcon);
    let mut lines = Vec::new();
    for command in &case.setup {
        lines.push(rcon.command(command).unwrap());
    }
    sleep(Duration::from_millis(200));
    for command in &case.read {
        lines.push(rcon.command(command).unwrap());
    }
    if let Some(command) = &case.remove {
        rcon.command("kill @e[type=item]").unwrap();
        // Frozen: stacks must not merge while they are read one by one.
        rcon.command("tick freeze").unwrap();
        lines.push(rcon.command(command).unwrap());
        sleep(Duration::from_millis(200));
        lines.push(format!("drops {:?}", drops(rcon)));
        rcon.command("tick unfreeze").unwrap();
    }
    lines
}

fn compare(version: GameVersion) {
    let (_paper, mut paper) = start_paper(version);
    let (_plank, mut plank) = start_plank(version);
    for rcon in [&mut paper, &mut plank] {
        for command in [
            "gamerule spawn_mobs false",
            "gamerule spawn_monsters false",
            "forceload add 0 0 15 15",
        ] {
            rcon.command(command).unwrap();
        }
    }
    sleep(Duration::from_secs(2));
    let mut wrong = Vec::new();
    for case in short_id_cases().iter().chain(&unknown_item_cases()) {
        let expected = run(&mut paper, case);
        let found = run(&mut plank, case);
        println!("{}: {expected:?}", case.name);
        // The reference itself has to read the data and drop something.
        assert!(
            case.remove.is_none()
                || expected
                    .iter()
                    .any(|l| l.starts_with("drops") && l.contains("minecraft:")),
            "Paper {}: {expected:?}",
            case.name
        );
        if found != expected {
            wrong.push(format!(
                "{}:\n  Paper {expected:?}\n  Plank {found:?}",
                case.name
            ));
        }
    }
    assert!(wrong.is_empty(), "{version}:\n{}", wrong.join("\n"));
}

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn stored_ids() {
    compare(GameVersion::V26_3);
}

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn stored_ids_26_4() {
    compare(GameVersion::V26_4);
}
