//! `/data` between all kinds of target and source, and the slot ranges read from command
//! text, on Plank and on a throwaway Paper, in both versions.
//!
//! One command list goes to both servers over RCON; every answer text is compared, and the
//! data afterwards is read back with `data get` in the same list. Nothing is masked: the
//! markers are summoned with fixed UUIDs.
//!
//! Two things that differ between the servers whatever the source of a copy are not asked
//! for: the text of a whole entity document (Paper writes keys of its own into it) and of a
//! whole compound of a storage (the print order of its keys follows each server's map), so
//! a storage is read path by path.
//!
//! * `data_copy_differential`: `/data modify` for the nine pairs of block, entity and storage
//!   with `set`, `append`, `prepend`, `insert` and `merge`, `from`, `string` and `value`,
//!   every failure, `get`, `merge`, `remove`, `execute store` and the result values.
//! * `slot_ranges_differential`: every slot range name in `execute if|unless items` and the
//!   wildcard ones in `/item`.
//!
//! ```text
//! cargo nextest run -p plank-testkit --features docker --test docker --profile docker \
//!     --run-ignored all -E 'test(/^differential_data_copy::/)'
//! ```

#![cfg(feature = "docker")]
// Test code: panicking on failure and printing progress are the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::print_stdout)]
// Linear scripts.
#![allow(clippy::too_many_lines)]

use std::net::SocketAddr;
use std::time::{Duration, Instant};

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
/// How long a summoned entity may take to be found (its chunk's entities load).
const LOAD_WAIT: Duration = Duration::from_secs(60);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Paper,
    Plank,
}

#[allow(
    clippy::large_enum_variant,
    reason = "one harness value per test; boxing buys nothing"
)]
enum Server {
    Paper(ThrowawayPaper),
    Plank(PlankUnderTest),
}

impl Server {
    fn start(kind: Kind, version: GameVersion) -> Self {
        match kind {
            Kind::Paper => {
                let world = tempfile::tempdir().unwrap();
                let props = if version == GameVersion::V26_4 {
                    ensure_paper_26_4().expect("the 26.4 reference container");
                    paper_26_4_props(VIEW_DISTANCE)
                } else {
                    PaperProps::flat(VIEW_DISTANCE)
                };
                let paper = ThrowawayPaper::start(&world.path().join("new"), &props).unwrap();
                println!("Paper build: {}", paper.build());
                Self::Paper(paper)
            }
            Kind::Plank => {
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
                Self::Plank(start_plank_launch(world, launch).unwrap())
            }
        }
    }

    fn rcon(&self) -> Rcon {
        let target = match self {
            Self::Paper(paper) => paper.rcon_target(),
            Self::Plank(plank) => {
                RconTarget::new(plank.rcon_addr().unwrap(), THROWAWAY_RCON_PASSWORD)
            }
        };
        target.wait_ready(Duration::from_secs(60)).unwrap()
    }
}

/// One server's console and the answers recorded from it.
struct Console {
    kind: Kind,
    rcon: Rcon,
    rows: Vec<(String, String)>,
}

impl Console {
    /// Runs `command` without recording its answer.
    fn quiet(&mut self, command: &str) -> String {
        self.rcon.command_cut_ok(command).unwrap()
    }

    /// Runs `command` and records its answer.
    fn run(&mut self, command: &str) {
        let answer = self.quiet(command);
        self.rows.push((command.to_owned(), answer));
    }

    /// Repeats `command` until its answer holds `expected`.
    fn wait_for(&mut self, command: &str, expected: &str) {
        let deadline = Instant::now() + LOAD_WAIT;
        loop {
            let answer = self.quiet(command);
            if answer.contains(expected) {
                return;
            }
            assert!(Instant::now() < deadline, "{command}: {answer}");
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    /// The forced chunk at the origin with no other entities than the script's.
    fn prepare(&mut self) {
        for command in [
            "gamerule spawn_mobs false",
            "gamerule spawn_monsters false",
            "gamerule mob_drops false",
            "forceload add 0 0",
        ] {
            self.quiet(command);
        }
        self.wait_for("execute if loaded 0 -60 0", "passed");
        self.quiet("kill @e[type=!minecraft:player]");
    }
}

/// Runs `script` against Plank and Paper at the same time and compares the answers.
fn differential(test: &str, version: GameVersion, script: fn(&mut Console)) -> usize {
    let half = |kind: Kind| {
        let server = Server::start(kind, version);
        let mut console = Console {
            kind,
            rcon: server.rcon(),
            rows: Vec::new(),
        };
        console.prepare();
        script(&mut console);
        console.rows
    };
    let (paper, plank) = std::thread::scope(|scope| {
        let plank = scope.spawn(|| half(Kind::Plank));
        let paper = scope.spawn(|| half(Kind::Paper));
        match (paper.join(), plank.join()) {
            (Ok(paper), Ok(plank)) => (paper, plank),
            (Err(panic), _) | (_, Err(panic)) => std::panic::resume_unwind(panic),
        }
    });
    assert_eq!(paper.len(), plank.len(), "{test}");
    let mut different = 0;
    for ((command, paper), (_, plank)) in paper.iter().zip(&plank) {
        if paper == plank {
            println!("same: {command}\n  {paper}");
        } else {
            different += 1;
            println!("DIFFERENT: {command}\n  Paper: {paper}\n  Plank: {plank}");
        }
    }
    assert_eq!(
        different,
        0,
        "{test}: {different} of {} answers differ (see DIFFERENT above)",
        paper.len()
    );
    paper
        .iter()
        .filter(|(_, answer)| answer.starts_with("Modified"))
        .count()
}

/// Where a chest keeps any compound through its typed round trip.
const BLOCK_ROOT: &str = "Items[0].components.\"minecraft:custom_data\".d";
const TARGETS: [(&str, &str); 3] = [
    ("block 0 -60 0", BLOCK_ROOT),
    ("entity @e[tag=t,limit=1]", "data.d"),
    ("storage t:t", "d"),
];
const SOURCES: [(&str, &str); 3] = [
    ("block 2 -60 0", BLOCK_ROOT),
    ("entity @e[tag=s,limit=1]", "data.d"),
    ("storage s:s", "d"),
];
const TARGET_DATA: &str = "{list:[1],num:1,strs:[\"a\"],obj:{a:1}}";
const SOURCE_DATA: &str = "{num:7,str:\"hello world\",obj:{b:2},objs:[{c:3},{e:4}],half:2.5d}";

/// Two chests, two markers and a stone block without a block entity.
fn data_places(console: &mut Console) {
    for pos in ["0 -60 0", "2 -60 0"] {
        console.run(&format!(
            "setblock {pos} minecraft:chest{{Items:[{{Slot:0b,id:\"minecraft:stone\",count:1,\
             components:{{\"minecraft:custom_data\":{{k:1}}}}}}]}}"
        ));
    }
    console.run("setblock 4 -60 0 minecraft:stone");
    for (tag, uuid) in [("t", "1,2,3,4"), ("s", "5,6,7,8")] {
        console.run(&format!(
            "summon minecraft:marker 0 -60 0 {{Tags:[\"{tag}\"],UUID:[I;{uuid}],data:{{k:1}}}}"
        ));
        console.wait_for(
            &format!("data get entity @e[tag={tag},limit=1] data.k"),
            "1",
        );
    }
    for (spec, root) in SOURCES {
        console.run(&format!(
            "data modify {spec} {root} set value {SOURCE_DATA}"
        ));
    }
}

fn reset(console: &mut Console, target: &str, root: &str) {
    console.quiet(&format!(
        "data modify {target} {root} set value {TARGET_DATA}"
    ));
}

/// Every pair, operation and source form, each from the same start.
fn pairs(console: &mut Console) {
    // (operation and form, target path, source path and range)
    let cases: [(&str, &str, &str, &str); 27] = [
        ("set", "from", ".num", ".num"),
        ("set", "from", ".x", ".obj"),
        ("append", "from", ".list", ".num"),
        ("prepend", "from", ".list", ".num"),
        ("insert 0", "from", ".list", ".num"),
        ("insert 1", "from", ".list", ".num"),
        ("insert -1", "from", ".list", ".num"),
        ("insert 9", "from", ".list", ".num"),
        ("merge", "from", ".obj", ".obj"),
        ("merge", "from", ".obj", ".objs[]"),
        ("merge", "from", ".obj", ".num"),
        ("merge", "from", ".num", ".obj"),
        ("append", "from", ".num", ".num"),
        ("set", "from", ".x", ".nope"),
        ("set", "string", ".num", ".str"),
        ("set", "string", ".num", ".str 6"),
        ("set", "string", ".num", ".str -5"),
        ("set", "string", ".num", ".str -5 -3"),
        ("set", "string", ".num", ".str 0 5"),
        ("set", "string", ".num", ".str 3 2"),
        ("set", "string", ".num", ".str 0 99"),
        ("set", "string", ".num", ".half"),
        ("set", "string", ".num", ".obj"),
        ("append", "string", ".strs", ".num"),
        ("prepend", "string", ".strs", ".num"),
        ("insert 1", "string", ".strs", ".num"),
        ("merge", "string", ".obj", ".str"),
    ];
    for (target, target_root) in TARGETS {
        for (source, source_root) in SOURCES {
            for (op, form, to, from) in cases {
                reset(console, target, target_root);
                console.run(&format!(
                    "data modify {target} {target_root}{to} {op} {form} {source} \
                     {source_root}{from}"
                ));
                console.run(&format!("data get {target} {target_root}{to}"));
            }
            // Without a source path: the whole source.
            for op in ["set", "append", "prepend", "insert 0", "merge"] {
                reset(console, target, target_root);
                let to = match op {
                    "set" => ".w",
                    "merge" => ".obj",
                    _ => ".wl",
                };
                console.run(&format!(
                    "data modify {target} {target_root}{to} {op} from {source}"
                ));
                let at = match op {
                    "set" => ".w",
                    "merge" => ".obj",
                    _ => ".wl[0]",
                };
                console.run(&format!(
                    "data get {target} {target_root}{at}.{source_root}.num"
                ));
                // The whole entity document as text holds Paper's own keys.
                if !source.starts_with("entity") {
                    console.run(&format!(
                        "data modify {target} {target_root}{to} {op} string {source}"
                    ));
                }
            }
        }
        // Values, with the same target for both readers.
        for (op, to, value) in [
            ("set", ".num", "5"),
            ("set", ".num", "1"),
            ("append", ".list", "2"),
            ("append", ".list", "\"x\""),
            ("prepend", ".list", "0"),
            ("insert 1", ".list", "3"),
            ("insert 9", ".list", "3"),
            ("merge", ".obj", "{b:2}"),
            ("merge", ".obj", "{a:1}"),
            ("merge", ".obj", "5"),
            ("merge", ".num", "{b:2}"),
            ("append", ".num", "1"),
        ] {
            reset(console, target, target_root);
            console.run(&format!(
                "data modify {target} {target_root}{to} {op} value {value}"
            ));
            console.run(&format!("data get {target} {target_root}{to}"));
        }
    }
}

/// Which side fails first, and each side's own failures.
fn failures(console: &mut Console) {
    let places = [
        "block 0 -60 0",
        "block 4 -60 0",
        "block 10000 -60 0",
        "block 0 -2000 0",
        "entity @e[tag=t,limit=1]",
        "entity @e[tag=none,limit=1]",
        "entity Alex",
        "storage t:t",
    ];
    for target in places {
        for source in places {
            console.run(&format!("data modify {target} x set from {source} x"));
        }
        console.run(&format!(
            "data modify {target} x set from storage s:s d.num"
        ));
        console.run(&format!("data modify {target} x set value 1"));
    }
    for command in [
        "data modify storage t:t d.x set from entity @s data.d",
        "data modify storage t:t d.x set from entity @e[tag=s] data.d",
        "execute as @e[tag=s,limit=1] run data modify storage a:b x set from entity @s data.d",
        "data get storage a:b x.num",
        "data get storage a:b x.str",
        "data get storage a:b x.objs[0]",
        "execute as @e[tag=s,limit=1] run data modify block 0 -60 0 Items[0].count set from \
         entity @s data.d.num",
        "data get block 0 -60 0 Items[0].count",
        "execute as @e[tag=t,limit=1] run data modify entity @s data.y set string block 2 -60 0 \
         Items[0].id",
        "data get entity @e[tag=t,limit=1] data.y",
        "data modify block 0 -60 0 {} merge from entity @e[tag=s,limit=1] data",
        "data modify entity @e[tag=t,limit=1] {} merge from storage s:s",
        "data get entity @e[tag=t,limit=1] data",
    ] {
        console.run(command);
    }
}

/// `get`, `merge` and `remove` of every kind.
fn single_accessor(console: &mut Console) {
    for (target, root) in TARGETS {
        reset(console, target, root);
        console.quiet(&format!("data modify {target} {root}.half set value -2.5d"));
        let storage = target.starts_with("storage");
        if !storage {
            console.run(&format!("data get {target} {root}"));
        }
        for command in [
            format!("data get {target} {root}.num"),
            format!("data get {target} {root}.half"),
            format!("data get {target} {root}.half 3"),
            format!("data get {target} {root}.num 2.5"),
            format!("data get {target} {root}.obj"),
            format!("data get {target} {root}.strs[0]"),
            format!("data get {target} {root}.strs 2"),
            format!("data get {target} {root}.nope"),
            format!("data get {target} {root}.objs[]"),
            format!("data remove {target} {root}.num"),
            format!("data remove {target} {root}.num"),
            format!("data get {target} {root}.num"),
        ] {
            console.run(&command);
        }
        if !storage {
            console.run(&format!("data get {target} {root}"));
        }
    }
    for command in [
        "data merge block 0 -60 0 {CustomName:\"Box\"}",
        "data merge block 0 -60 0 {CustomName:\"Box\"}",
        "data get block 0 -60 0 CustomName",
        "data merge storage t:t {m:1}",
        "data merge storage t:t {m:1}",
        "data get storage t:t m",
        "data merge entity @e[tag=t,limit=1] {data:{m:1}}",
        "data merge entity @e[tag=t,limit=1] {data:{m:1}}",
        "data get entity @e[tag=t,limit=1] data.m",
        "data merge entity @e[tag=t,limit=1] {CustomName:\"Bob\"}",
        "data modify entity @e[tag=t,limit=1] CustomName set value \"Carl\"",
        "data remove entity @e[tag=t,limit=1] CustomName",
        "data get block 4 -60 0",
        "data merge block 4 -60 0 {a:1}",
        "data remove block 4 -60 0 a",
        "data get block 2 -60 0",
        "data get storage s:s d.num",
        "data get storage s:s d.str",
        "data get storage s:s d.objs[1]",
        "execute if data storage s:s d{num:7,str:\"hello world\",obj:{b:2},half:2.5d}",
    ] {
        console.run(command);
    }
}

/// `execute store` into every kind, and the result values of `/data`.
fn stores_and_results(console: &mut Console) {
    for (target, root) in TARGETS {
        reset(console, target, root);
        for store in [
            format!("store result {target} {root}.r int 1"),
            format!("store success {target} {root}.ok byte 1"),
            format!("store result {target} {root}.half double 0.5"),
        ] {
            console.run(&format!("execute {store} run data get storage s:s d.num"));
        }
        for path in ["r", "ok", "half"] {
            console.run(&format!("data get {target} {root}.{path}"));
        }
    }
    console.run("scoreboard objectives add n dummy");
    reset(console, "storage t:t", "d");
    for command in [
        "data modify storage t:t d.num set from storage s:s d.num",
        "data modify storage t:t d.num set from storage s:s d.num",
        "data modify storage t:t d.objs set value [{},{}]",
        "data modify storage t:t d.objs[] merge from block 2 -60 0 Items[0]",
        "data get entity @e[tag=s,limit=1] data.d.str",
        "data get block 2 -60 0 Items",
        "data remove storage t:t d.objs[]",
        "data merge storage t:t {m:2}",
    ] {
        console.run(&format!("execute store result score #r n run {command}"));
        console.run("scoreboard players get #r n");
        console.run(&format!("execute store success score #s n run {command}"));
        console.run("scoreboard players get #s n");
    }
}

/// The usage lines of `/data`, in the tree's order (Paper's `help` is Bukkit's).
fn help(console: &mut Console) {
    for node in [
        "data",
        "data merge",
        "data get",
        "data remove",
        "data modify",
    ] {
        let name = match console.kind {
            Kind::Paper => "minecraft:help",
            Kind::Plank => "help",
        };
        let answer = console.quiet(&format!("{name} {node}"));
        console.rows.push((format!("help {node}"), answer));
    }
}

fn data_script(console: &mut Console) {
    data_places(console);
    pairs(console);
    failures(console);
    single_accessor(console);
    stores_and_results(console);
    help(console);
}

/// Every slot range name of the game.
fn range_names() -> Vec<String> {
    let mut names = Vec::new();
    for (prefix, size) in [
        ("container.", 54),
        ("hotbar.", 9),
        ("inventory.", 27),
        ("enderchest.", 27),
        ("mob.inventory.", 8),
        ("horse.", 15),
        ("player.crafting.", 4),
    ] {
        names.extend((0..size).map(|index| format!("{prefix}{index}")));
        names.push(format!("{prefix}*"));
    }
    for name in [
        "contents",
        "weapon",
        "weapon.mainhand",
        "weapon.offhand",
        "weapon.*",
        "armor.head",
        "armor.chest",
        "armor.legs",
        "armor.feet",
        "armor.body",
        "armor.*",
        "saddle",
        "horse.chest",
        "player.cursor",
    ] {
        names.push(name.to_owned());
    }
    names
}

fn slot_script(console: &mut Console) {
    console.run(
        "setblock 0 -60 0 minecraft:chest{Items:[{Slot:0b,id:\"minecraft:stone\",count:3},\
         {Slot:20b,id:\"minecraft:diamond\",count:2}]}",
    );
    console.run("setblock 2 -60 0 minecraft:chest");
    console.run(
        "summon minecraft:armor_stand 1 -60 1 {Tags:[\"a\"],NoGravity:1b,equipment:{mainhand:\
         {id:\"minecraft:diamond\",count:1},head:{id:\"minecraft:stone\",count:1}}}",
    );
    console.run(
        "summon minecraft:donkey 3 -60 3 {Tags:[\"d\"],NoAI:1b,Tame:1b,ChestedHorse:1b,Items:\
         [{Slot:0b,id:\"minecraft:diamond\",count:4}]}",
    );
    console.wait_for("data get entity @e[tag=a,limit=1] Tags", "a");
    console.wait_for("data get entity @e[tag=d,limit=1] Tags", "d");
    let places = [
        "block 0 -60 0",
        "entity @e[tag=a,limit=1]",
        "entity @e[tag=d,limit=1]",
    ];
    for name in range_names() {
        for place in places {
            console.run(&format!("execute if items {place} {name} *"));
        }
        console.run(&format!(
            "execute unless items block 0 -60 0 {name} minecraft:diamond"
        ));
    }
    let wildcards: Vec<String> = range_names()
        .into_iter()
        .filter(|name| name.ends_with('*'))
        .collect();
    for name in &wildcards {
        for place in places {
            console.run(&format!(
                "item replace {place} {name} with minecraft:iron_helmet"
            ));
            console.run(&format!("execute if items {place} {name} *"));
        }
        console.run(&format!(
            "item replace block 2 -60 0 container.* from block 0 -60 0 {name}"
        ));
        console.run("data get block 2 -60 0 Items[0]");
        console.run(&format!(
            "loot replace block 2 -60 0 {name} loot minecraft:chests/simple_dungeon"
        ));
    }
    for name in [
        "container.55",
        "container.05",
        "container.",
        "nope.*",
        "weapon.*x",
        "*",
    ] {
        console.run(&format!("execute if items block 0 -60 0 {name} *"));
        console.run(&format!(
            "item replace block 0 -60 0 {name} with minecraft:stone"
        ));
    }
}

fn data_copy(test: &str, version: GameVersion) {
    let modified = differential(test, version, data_script);
    // Not a vacuous match: the copies happened.
    assert!(modified > 100, "{test}: only {modified} modified answers");
}

#[test]
#[ignore = "differential: needs Docker (throwaway Paper)"]
fn data_copy_differential() {
    data_copy("data_copy_differential", GameVersion::V26_3);
}

#[test]
#[ignore = "differential: needs Docker (throwaway Paper)"]
fn data_copy_differential_26_4() {
    data_copy("data_copy_differential_26_4", GameVersion::V26_4);
}

#[test]
#[ignore = "differential: needs Docker (throwaway Paper)"]
fn slot_ranges_differential() {
    differential("slot_ranges_differential", GameVersion::V26_3, slot_script);
}

#[test]
#[ignore = "differential: needs Docker (throwaway Paper)"]
fn slot_ranges_differential_26_4() {
    differential(
        "slot_ranges_differential_26_4",
        GameVersion::V26_4,
        slot_script,
    );
}
