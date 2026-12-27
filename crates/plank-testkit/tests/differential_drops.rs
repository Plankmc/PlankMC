//! Loot drops against a throwaway Paper: a mob's table rolls on death and the item
//! entities reach Alpha, beside an in-process Plank running the same script. The
//! compared windows keep only which drop items appeared (counts, positions and the
//! ominous bottle's amplifier are drawn at random and masked).
//!
//! * [`captain_bottle_differential`]: a pillager captain (patrol leader wearing the
//!   ominous banner) killed by Alpha drops its ominous bottle; a plain pillager does not.
//! * [`captain_bottle_differential_26_4`]: the same at 26.4.
//! * [`hoglin_baby_differential`]: a baby hoglin killed by Alpha drops no porkchops; an
//!   adult hoglin does (the leather count is drawn, so it stays out of the windows).
//! * [`captain_bottle_differential_26_4`] also reads the baby hoglin's empty drops
//!   beside an adult's porkchops at 26.4.
//! * [`wall_drops_26_3`], [`wall_drops_26_4`]: what every wall block (torches, signs, hanging
//!   signs, heads, banners, coral wall fans) leaves behind, beside standing controls. Each
//!   block is built alone in one rig high above the flat world and removed by one cause: a
//!   survival player digging with haste (coral fans with Silk Touch, and once without), the
//!   loss of its supports (heads need none and stay), TNT (no explosion drop decay, so the outcome is not drawn), water
//!   from above and a piston; `/loot ... mine` reads three of them with the block in place.
//!   A row is whether the block is gone and every item entity (id, count, components), in
//!   canonical SNBT (read in parts, as a long answer is cut short); rows must be equal, and what Paper itself must show is checked too. The
//!   standing torch and the wall torch are broken in the same run: they draw from one loot
//!   random sequence.
//!
//! ```text
//! cargo nextest run -p plank-testkit --features docker --test docker --profile docker \
//!     --run-ignored all -E 'test(/^differential_drops::/)'
//! ```

#![cfg(feature = "docker")]
// Test code: panicking on failure and printing progress are the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::print_stdout)]
// Linear scripts.
#![allow(clippy::too_many_lines)]

use std::collections::BTreeSet;
use std::future::Future;
use std::net::SocketAddr;
use std::pin::Pin;
use std::time::{Duration, Instant};

use anyhow::Result;
use plank_config::PlankConfig;
use plank_data::GameVersion;
use plank_net::RconSettings;
use plank_testkit::client::{LoginOptions, Session};
use plank_testkit::harness::{
    PlankUnderTest, TempWorld, ensure_paper, launch_config_with, reference_settings,
    reference_world, start_plank_launch,
};
use plank_testkit::paper::{PaperProps, THROWAWAY_RCON_PASSWORD, ThrowawayPaper};
use plank_testkit::rcon::{Rcon, RconTarget};
use plank_types::BlockPos;

use crate::differential_26_4::{start_paper_26_4, start_plank_26_4};
use crate::differential_mobs::{Lab, Style, clear_victims, differential, preamble};

/// One drop line of a window: which item appeared, never its count or components.
fn drop_line(l: &str) -> Option<String> {
    if l.contains("ominous_bottle") {
        Some("drop ominous_bottle".to_owned())
    } else if l.contains("porkchop") {
        Some("drop porkchop".to_owned())
    } else {
        None
    }
}

/// The ominous banner as an item stack's NBT (`Raid.getOminousBannerInstance`): a white
/// banner with its eight pattern layers, its name, its rarity and its hidden tooltip.
const BANNER: &str = "{id:\"minecraft:white_banner\",count:1,components:{\"minecraft:banner_patterns\":[{color:\"cyan\",pattern:\"minecraft:rhombus\"},{color:\"light_gray\",pattern:\"minecraft:stripe_bottom\"},{color:\"gray\",pattern:\"minecraft:stripe_center\"},{color:\"light_gray\",pattern:\"minecraft:border\"},{color:\"black\",pattern:\"minecraft:stripe_middle\"},{color:\"light_gray\",pattern:\"minecraft:half_horizontal\"},{color:\"light_gray\",pattern:\"minecraft:circle\"},{color:\"black\",pattern:\"minecraft:border\"}],\"minecraft:item_name\":{translate:\"block.minecraft.ominous_banner\"},\"minecraft:rarity\":\"uncommon\",\"minecraft:tooltip_display\":{hidden_components:[\"minecraft:banner_patterns\"]}}}";

/// Summons a victim in front of Alpha, settles it and kills it with one hit, returning
/// the record the killing window starts at and the victim's label.
async fn kill_one(lab: &mut Lab<'_>, kind: &str, nbt: &str) -> Result<(usize, String)> {
    let v = lab.summon(kind, kind, [0.5, -60.0, 2.0], nbt).await?;
    lab.steps("settle", 2).await?;
    let from = lab.s.records().len();
    lab.attack("kill", &v).await?;
    lab.steps("death", 3).await?;
    lab.require_lines(from, "the victim is hurt", |l| {
        l.contains("damage_event") && l.contains(&v)
    })?;
    Ok((from, v))
}

fn captain_body<'l, 'a>(lab: &'l mut Lab<'a>) -> Pin<Box<dyn Future<Output = Result<()>> + 'l>> {
    Box::pin(captain_body_impl(lab))
}

async fn captain_body_impl(lab: &mut Lab<'_>) -> Result<()> {
    preamble(lab).await?;
    lab.cmd("gamerule spawn_mobs false").await?;

    // The captain: a patrol leader wearing the ominous banner on its head.
    let captain = format!(
        "{{Tags:[\"m\"],Rotation:[180f,0f],PersistenceRequired:1b,NoAI:1b,PatrolLeader:1b,Health:0.5f,equipment:{{head:{BANNER}}}}}"
    );
    let (from, _) = kill_one(lab, "pillager", &captain).await?;
    lab.require_lines(from, "the captain drops the ominous bottle", |l| {
        l.contains("ominous_bottle")
    })?;
    lab.window("captain drops", from, Style::QUIET, &drop_line);
    clear_victims(lab).await?;
    lab.steps("clear", 2).await?;

    // A plain pillager: no banner, no patrol lead, no bottle.
    let plain = "{Tags:[\"m\"],Rotation:[180f,0f],PersistenceRequired:1b,NoAI:1b,Health:0.5f}";
    let (from, _) = kill_one(lab, "pillager", plain).await?;
    lab.window("plain pillager drops", from, Style::QUIET, &drop_line);
    clear_victims(lab).await?;
    lab.steps("clear", 2).await?;
    Ok(())
}

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn captain_bottle_differential() {
    differential("captain_bottle", captain_body);
}

fn hoglin_body<'l, 'a>(lab: &'l mut Lab<'a>) -> Pin<Box<dyn Future<Output = Result<()>> + 'l>> {
    Box::pin(hoglin_body_impl(lab))
}

async fn hoglin_body_impl(lab: &mut Lab<'_>) -> Result<()> {
    preamble(lab).await?;
    lab.cmd("gamerule spawn_mobs false").await?;

    // A baby hoglin (an Animal in a monster category) drops no loot.
    let baby =
        "{Tags:[\"m\"],Rotation:[180f,0f],PersistenceRequired:1b,NoAI:1b,Age:-24000,Health:0.5f}";
    let (from, _) = kill_one(lab, "hoglin", baby).await?;
    lab.window("baby hoglin drops", from, Style::QUIET, &drop_line);
    clear_victims(lab).await?;
    lab.steps("clear", 2).await?;

    // An adult hoglin drops its porkchops.
    let adult = "{Tags:[\"m\"],Rotation:[180f,0f],PersistenceRequired:1b,NoAI:1b,Health:0.5f}";
    let (from, _) = kill_one(lab, "hoglin", adult).await?;
    lab.require_lines(from, "the adult drops porkchops", |l| {
        l.contains("porkchop")
    })?;
    lab.window("adult hoglin drops", from, Style::QUIET, &drop_line);
    clear_victims(lab).await?;
    lab.steps("clear", 2).await?;
    Ok(())
}

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn hoglin_baby_differential() {
    differential("hoglin_baby", hoglin_body);
}

/// The item ids on the ground of the server behind `rcon`.
fn item_ids(rcon: &mut Rcon) -> BTreeSet<String> {
    let out = rcon
        .command("execute as @e[type=minecraft:item] run data get entity @s Item.id")
        .unwrap();
    out.split('"')
        .filter(|word| word.starts_with("minecraft:"))
        .map(str::to_owned)
        .collect()
}

/// Clears the ground, summons one mob of `kind` with `nbt`, kills it with `/damage` and
/// reads the item ids its death left behind.
fn drops_of(rcon: &mut Rcon, kind: &str, nbt: &str) -> BTreeSet<String> {
    rcon.command("kill @e[type=minecraft:item]").unwrap();
    rcon.command(&format!("summon minecraft:{kind} 10.5 -60 10.5 {nbt}"))
        .unwrap();
    rcon.command(&format!(
        "execute as @e[type=minecraft:{kind}] run damage @s 1000 minecraft:generic"
    ))
    .unwrap();
    std::thread::sleep(Duration::from_millis(1500));
    item_ids(rcon)
}

#[test]
#[ignore = "Docker: throwaway Paper and Plank 26.4 servers"]
fn captain_bottle_differential_26_4() {
    let (_paper, mut paper) = start_paper_26_4(4);
    let (_plank, mut plank) = start_plank_26_4(4);
    for rcon in [&mut paper, &mut plank] {
        rcon.command("gamerule spawn_mobs false").unwrap();
        rcon.command("time set 18000").unwrap();
        // No player keeps the summon chunk loaded: force it so the mob and its drops
        // are in the world the selectors search.
        rcon.command("forceload add 0 0 15 15").unwrap();
    }
    std::thread::sleep(Duration::from_millis(1000));
    let captain =
        format!("{{NoAI:1b,PersistenceRequired:1b,PatrolLeader:1b,equipment:{{head:{BANNER}}}}}");
    let plain = "{NoAI:1b,PersistenceRequired:1b}";
    for (label, rcon) in [("Paper", &mut paper), ("Plank", &mut plank)] {
        let cow_drops = drops_of(&mut *rcon, "cow", "{NoAI:1b,PersistenceRequired:1b}");
        assert!(
            cow_drops.contains("minecraft:beef"),
            "{label} cow control drops: {cow_drops:?}"
        );
        let captain_drops = drops_of(&mut *rcon, "pillager", &captain);
        assert!(
            captain_drops.contains("minecraft:ominous_bottle"),
            "{label} captain drops: {captain_drops:?}"
        );
        let plain_drops = drops_of(&mut *rcon, "pillager", plain);
        assert!(
            !plain_drops.contains("minecraft:ominous_bottle"),
            "{label} plain pillager drops: {plain_drops:?}"
        );
        let baby_drops = drops_of(
            &mut *rcon,
            "hoglin",
            "{NoAI:1b,PersistenceRequired:1b,Age:-24000}",
        );
        assert!(
            !baby_drops.contains("minecraft:porkchop") && !baby_drops.contains("minecraft:leather"),
            "{label} baby hoglin drops: {baby_drops:?}"
        );
        let adult_drops = drops_of(&mut *rcon, "hoglin", "{NoAI:1b,PersistenceRequired:1b}");
        assert!(
            adult_drops.contains("minecraft:porkchop"),
            "{label} adult hoglin drops: {adult_drops:?}"
        );
    }
}

// ---------------------------------------------------------------------------------------------
// Wall blocks
// ---------------------------------------------------------------------------------------------

/// The block under test; its supports and everything that removes it are placed around it.
const AT: (i32, i32, i32) = (8, -40, 8);
/// The item entity being read ([`Rig::items`] tags one at a time).
const READ: &str = "@e[type=minecraft:item,tag=read,limit=1]";
/// A Silk Touch pickaxe: coral fans drop only with Silk Touch, the dead ones only to a
/// pickaxe as well.
const SILK: &str = "minecraft:diamond_pickaxe[minecraft:enchantments={\"minecraft:silk_touch\":1}]";

const WOODS: [&str; 13] = [
    "oak", "spruce", "birch", "acacia", "cherry", "jungle", "dark_oak", "pale_oak", "mangrove",
    "poplar", "bamboo", "crimson", "warped",
];
const COLOURS: [&str; 16] = [
    "white",
    "orange",
    "magenta",
    "light_blue",
    "yellow",
    "lime",
    "pink",
    "gray",
    "light_gray",
    "cyan",
    "purple",
    "blue",
    "brown",
    "green",
    "red",
    "black",
];
const HEADS: [&str; 7] = [
    "skeleton_wall_skull",
    "wither_skeleton_wall_skull",
    "zombie_wall_head",
    "player_wall_head",
    "creeper_wall_head",
    "dragon_wall_head",
    "piglin_wall_head",
];
const CORALS: [&str; 5] = ["tube", "brain", "bubble", "fire", "horn"];

/// Where the supports of a case are.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Hold {
    /// On a wall: the block to the north (the block faces south).
    Wall,
    /// A wall hanging sign facing south spans west to east: all three neighbours.
    Hanging,
    /// Standing on the block below (the controls).
    Floor,
}

/// One block to build and remove.
struct Case {
    /// The row's name.
    name: String,
    /// The block id without namespace.
    block: String,
    /// Block state properties in brackets, or empty.
    state: &'static str,
    /// Block entity data, or empty.
    nbt: &'static str,
    hold: Hold,
    coral: bool,
}

fn case(block: &str, hold: Hold) -> Case {
    let coral = block.contains("coral");
    // Coral fans are waterlogged by default, which holds off explosions and water.
    let state = match (hold, coral) {
        (Hold::Floor, false) => "",
        (Hold::Floor, true) => "[waterlogged=false]",
        (_, false) => "[facing=south]",
        (_, true) => "[facing=south,waterlogged=false]",
    };
    Case {
        name: block.to_owned(),
        block: block.to_owned(),
        state,
        nbt: "",
        hold,
        coral,
    }
}

/// A case with block entity data, named `block+what`.
fn kept(block: &str, what: &str, nbt: &'static str) -> Case {
    Case {
        name: format!("{block}+{what}"),
        nbt,
        ..case(block, Hold::Wall)
    }
}

/// The 63 wall blocks.
fn wall_cases() -> Vec<Case> {
    let mut out: Vec<Case> = ["", "redstone_", "soul_", "copper_"]
        .iter()
        .map(|kind| {
            let block = if kind.is_empty() {
                "wall_torch".to_owned()
            } else {
                format!("{kind}wall_torch")
            };
            case(&block, Hold::Wall)
        })
        .collect();
    for wood in WOODS {
        out.push(case(&format!("{wood}_wall_sign"), Hold::Wall));
        out.push(case(&format!("{wood}_wall_hanging_sign"), Hold::Hanging));
    }
    out.extend(HEADS.iter().map(|head| case(head, Hold::Wall)));
    out.extend(
        COLOURS
            .iter()
            .map(|c| case(&format!("{c}_wall_banner"), Hold::Wall)),
    );
    for coral in CORALS {
        out.push(case(&format!("{coral}_coral_wall_fan"), Hold::Wall));
        out.push(case(&format!("dead_{coral}_coral_wall_fan"), Hold::Wall));
    }
    assert_eq!(out.len(), 63);
    out
}

/// Standing blocks that drop today, and wall blocks holding data.
fn extra_cases() -> Vec<Case> {
    let mut out: Vec<Case> = [
        "torch",
        "oak_sign",
        "white_banner",
        "skeleton_skull",
        "tube_coral_fan",
    ]
    .iter()
    .map(|block| Case {
        name: format!("control:{block}"),
        ..case(block, Hold::Floor)
    })
    .collect();
    out.push(kept(
        "white_wall_banner",
        "patterns",
        "{patterns:[{color:\"red\",pattern:\"minecraft:stripe_top\"},{color:\"blue\",pattern:\"minecraft:cross\"},{color:\"black\",pattern:\"minecraft:border\"}],CustomName:\"Flag\",components:{\"minecraft:item_name\":\"Standard\",\"minecraft:rarity\":\"rare\",\"minecraft:tooltip_display\":{hidden_components:[\"minecraft:banner_patterns\"]}}}",
    ));
    out.push(kept(
        "player_wall_head",
        "profile",
        "{profile:{name:\"Alice\",id:[I;1,2,3,4],properties:[{name:\"textures\",value:\"dGV4dHVyZQ==\"}]},note_block_sound:\"minecraft:entity.pig.ambient\",custom_name:\"Alice's head\"}",
    ));
    out.push(kept("zombie_wall_head", "name", "{custom_name:\"Rotten\"}"));
    out.push(kept(
        "oak_wall_sign",
        "text",
        "{front_text:{messages:[\"one\",\"two\",\"three\",\"four\"]}}",
    ));
    out
}

/// What removes the block.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Cause {
    /// Broken by the player, coral fans with Silk Touch, everything else by hand.
    Dig,
    /// Coral fans by hand.
    DigBare,
    Support,
    Explosion,
    Water,
    Piston,
}

/// A connection to a server under test.
struct Rig {
    rcon: Rcon,
    rows: Vec<(String, String)>,
}

impl Rig {
    fn cmd(&mut self, command: &str) -> String {
        self.rcon
            .command(command)
            .unwrap_or_else(|e| panic!("{command}: {e:#}"))
    }

    fn game_time(&mut self) -> i64 {
        let answer = self.cmd("time query gametime");
        answer
            .split(|c: char| !c.is_ascii_digit())
            .rfind(|word| !word.is_empty())
            .and_then(|word| word.parse().ok())
            .unwrap_or_else(|| panic!("time query gametime answered {answer:?}"))
    }

    /// Waits until `ticks` game ticks have passed.
    fn ticks(&mut self, ticks: i64) {
        let until = self.game_time() + ticks;
        let deadline = Instant::now() + Duration::from_secs(60);
        while self.game_time() < until {
            assert!(Instant::now() < deadline, "the game time stands still");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn wait_until(&mut self, what: &str, command: &str) {
        let deadline = Instant::now() + Duration::from_secs(60);
        while !self.cmd(command).contains("passed") {
            assert!(
                Instant::now() < deadline,
                "{what}: `{command}` never passed"
            );
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    fn is_gone(&mut self, block: &str) -> bool {
        let (x, y, z) = AT;
        self.cmd(&format!(
            "execute unless block {x} {y} {z} minecraft:{block}"
        ))
        .contains("passed")
    }

    /// Waits until the block is gone, at most `ticks` game ticks; then two ticks more.
    fn wait_gone(&mut self, block: &str, ticks: i64) -> bool {
        let until = self.game_time() + ticks;
        let deadline = Instant::now() + Duration::from_secs(60);
        let mut gone = self.is_gone(block);
        while !gone && self.game_time() < until && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
            gone = self.is_gone(block);
        }
        self.ticks(2);
        gone
    }

    /// Empties the rig, restores its floor and builds `case` with its supports.
    fn build(&mut self, case: &Case) {
        let (x, y, z) = AT;
        self.cmd("fill 4 -40 4 12 -37 12 minecraft:air");
        self.cmd("fill 4 -41 4 12 -41 12 minecraft:bedrock");
        // The case before may have lost its support to the first fill and dropped its item. Plank
        // adds such an item at the end of the tick, Paper at once: both have it after two ticks,
        // and the kill below takes it.
        self.ticks(2);
        let supports: &[(i32, i32)] = match case.hold {
            Hold::Wall => &[(0, -1)],
            Hold::Hanging => &[(0, -1), (-1, 0), (1, 0)],
            Hold::Floor => &[],
        };
        for (dx, dz) in supports {
            self.cmd(&format!(
                "setblock {} {y} {} minecraft:bedrock",
                x + dx,
                z + dz
            ));
        }
        let answer = self.cmd(&format!(
            "setblock {x} {y} {z} minecraft:{}{}{}",
            case.block, case.state, case.nbt
        ));
        self.cmd("kill @e[type=minecraft:item]");
        assert!(
            !self.is_gone(&case.block),
            "{}: not placed: {answer}",
            case.name
        );
    }

    /// The value at `path` of the tagged item entity's stack, or `None` when it has none.
    fn part(&mut self, path: &str) -> Option<String> {
        let out = self.cmd(&format!("data get entity {READ} Item{path}"));
        let (_, value) = out.split_once("has the following entity data: ")?;
        Some(canonical_snbt(&mut value.chars().peekable()))
    }

    /// Reads the value at `path` into `parts` and takes it off the stack.
    fn take(&mut self, path: &str, parts: &mut Vec<String>) {
        if let Some(value) = self.part(path) {
            parts.push(format!("{path}={value}"));
            self.cmd(&format!("data remove entity {READ} Item{path}"));
        }
    }

    /// One stack in canonical SNBT. A server cuts a long answer short, so the kept data is
    /// read component by component; the last part is what remains (id, count and any
    /// component not named here).
    fn read_stack(&mut self) -> String {
        const PATTERNS: &str = ".components.\"minecraft:banner_patterns\"";
        const PROFILE: &str = ".components.\"minecraft:profile\"";
        let mut parts = Vec::new();
        for i in 0..6 {
            if let Some(value) = self.part(&format!("{PATTERNS}[{i}]")) {
                parts.push(format!("pattern {i}={value}"));
            }
        }
        if !parts.is_empty() {
            self.cmd(&format!("data remove entity {READ} Item{PATTERNS}"));
        }
        for field in [".id", ".name", ".properties[0]", ".properties", ""] {
            self.take(&format!("{PROFILE}{field}"), &mut parts);
        }
        for name in [
            "custom_name",
            "item_name",
            "tooltip_display",
            "rarity",
            "note_block_sound",
        ] {
            self.take(&format!(".components.\"minecraft:{name}\""), &mut parts);
        }
        let rest = self.part("");
        parts.push(rest.expect("the item entity's stack"));
        parts.join(" ")
    }

    /// Every item entity's stack, sorted. Reading removes the entities.
    fn items(&mut self) -> String {
        let mut items = Vec::new();
        while self
            .cmd("execute if entity @e[type=minecraft:item]")
            .contains("passed")
        {
            assert!(
                items.len() < 8,
                "more items than one block drops: {items:?}"
            );
            self.cmd("tag @e[type=minecraft:item,limit=1] add read");
            items.push(self.read_stack());
            self.cmd("kill @e[type=minecraft:item,tag=read]");
        }
        items.sort();
        if items.is_empty() {
            "nothing".to_owned()
        } else {
            items.join(" + ")
        }
    }

    fn record(&mut self, cause: &str, name: &str, gone: bool, extra: &str) {
        let items = self.items();
        let state = if gone { "gone" } else { "stays" };
        println!("recorded {cause} {name}: {state}{extra} | {items}");
        self.rows.push((
            format!("{cause} {name}"),
            format!("{state}{extra} | {items}"),
        ));
    }

    /// Removes the block of `case` without a player.
    fn remove(&mut self, cause: Cause, case: &Case) {
        let (x, y, z) = AT;
        self.build(case);
        let ticks = match cause {
            Cause::Support => {
                match case.hold {
                    Hold::Floor => {
                        self.cmd(&format!("setblock {x} {} {z} minecraft:air", y - 1));
                    }
                    Hold::Wall => {
                        self.cmd(&format!("setblock {x} {y} {} minecraft:air", z - 1));
                    }
                    Hold::Hanging => {
                        self.cmd(&format!("setblock {x} {y} {} minecraft:air", z - 1));
                        self.cmd(&format!("setblock {} {y} {z} minecraft:air", x - 1));
                        self.cmd(&format!("setblock {} {y} {z} minecraft:air", x + 1));
                    }
                }
                10
            }
            Cause::Explosion => {
                self.cmd(&format!(
                    "summon minecraft:tnt {x}.5 {y} {}.5 {{fuse:0s}}",
                    z + 1
                ));
                20
            }
            Cause::Water => {
                self.cmd(&format!("setblock {x} {} {z} minecraft:water", y + 1));
                20
            }
            Cause::Piston => {
                self.cmd(&format!(
                    "setblock {x} {y} {} minecraft:piston[facing=north]",
                    z + 1
                ));
                self.cmd(&format!(
                    "setblock {x} {y} {} minecraft:redstone_block",
                    z + 2
                ));
                10
            }
            Cause::Dig | Cause::DigBare => unreachable!("a player digs"),
        };
        let gone = self.wait_gone(&case.block, ticks);
        self.record(&format!("{cause:?}"), &case.name, gone, "");
    }
}

/// One SNBT value with the keys of every compound sorted.
pub(crate) fn canonical_snbt(chars: &mut std::iter::Peekable<std::str::Chars<'_>>) -> String {
    while chars.next_if(|c| c.is_whitespace()).is_some() {}
    match chars.peek() {
        Some('{' | '[') => {
            let open = chars.next().unwrap();
            let close = if open == '{' { '}' } else { ']' };
            let mut entries = Vec::new();
            loop {
                while chars.next_if(|c| c.is_whitespace() || *c == ',').is_some() {}
                if chars.next_if_eq(&close).is_some() || chars.peek().is_none() {
                    break;
                }
                let mut entry = canonical_snbt(chars);
                while chars.next_if(|c| c.is_whitespace()).is_some() {}
                // A compound's key, or the type of a typed array.
                if let Some(separator) = chars.next_if(|c| *c == ':' || *c == ';') {
                    entry.push(separator);
                    entry.push_str(&canonical_snbt(chars));
                }
                entries.push(entry);
            }
            if open == '{' {
                entries.sort();
            }
            format!("{open}{}{close}", entries.join(","))
        }
        Some(&quote @ ('"' | '\'')) => {
            let mut out = String::from(quote);
            chars.next();
            while let Some(c) = chars.next() {
                out.push(c);
                if c == '\\' {
                    out.extend(chars.next());
                } else if c == quote {
                    break;
                }
            }
            out
        }
        _ => {
            let mut out = String::new();
            while let Some(c) = chars.next_if(|c| !",}]:;".contains(*c)) {
                out.push(c);
            }
            out.trim_end().to_owned()
        }
    }
}

#[test]
fn snbt_keys_are_sorted() {
    let read = |text: &str| canonical_snbt(&mut text.chars().peekable());
    assert_eq!(
        read(r#"{id: "a:b", count: 1, c: {"d:e": [I; 2, 1], b: 'x, }'}}Next"#),
        r#"{c:{"d:e":[I;2,1],b:'x, }'},count:1,id:"a:b"}"#
    );
}

/// The player's part: every case broken by a survival Alpha with haste.
async fn dig_all(rig: &mut Rig, addr: SocketAddr, version: GameVersion, cases: &[Case]) {
    let (x, y, z) = AT;
    let mut alpha = Session::join_login(addr, "Alpha", &LoginOptions::for_version(addr, version))
        .await
        .unwrap();
    alpha.wait_ready().await.unwrap();
    // The floor first, or the player falls.
    rig.cmd("fill 4 -41 4 12 -41 12 minecraft:bedrock");
    rig.cmd(&format!("tp Alpha {x}.5 {y} {}.5", z + 3));
    rig.cmd("effect give Alpha minecraft:haste infinite 255");
    alpha.pump_for(Duration::from_millis(1000)).await.unwrap();
    // On the ground, or the dig is five times slower.
    alpha.look(180.0, 0.0).await.unwrap();
    alpha.pump_for(Duration::from_millis(250)).await.unwrap();
    let pos = BlockPos::new(x, y, z);
    for case in cases {
        for cause in [Cause::Dig, Cause::DigBare] {
            if cause == Cause::DigBare && !case.coral {
                continue;
            }
            let tool = if case.coral && cause == Cause::Dig {
                SILK
            } else {
                "minecraft:air"
            };
            rig.cmd(&format!(
                "item replace entity Alpha weapon.mainhand with {tool}"
            ));
            rig.build(case);
            alpha.pump_for(Duration::from_millis(50)).await.unwrap();
            alpha
                .dig_for(pos, 3, Duration::from_millis(100))
                .await
                .unwrap();
            alpha.pump_for(Duration::from_millis(50)).await.unwrap();
            let gone = rig.wait_gone(&case.block, 20);
            rig.record(&format!("{cause:?}"), &case.name, gone, "");
        }
    }
    rig.cmd("kick Alpha");
}

/// Runs every case and cause on one server and returns the rows.
fn wall_script(rcon: Rcon, addr: SocketAddr, version: GameVersion) -> Vec<(String, String)> {
    let mut rig = Rig {
        rcon,
        rows: Vec::new(),
    };
    for rule in [
        "gamerule spawn_mobs false",
        "gamerule random_tick_speed 0",
        "gamerule block_explosion_drop_decay false",
        "gamerule tnt_explosion_drop_decay false",
        "weather clear 1000000",
        "forceload add 0 0 15 15",
    ] {
        let answer = rig.cmd(rule);
        println!("{version:?} `{rule}`: {answer}");
    }
    rig.wait_until("the rig's chunk", "execute if loaded 8 -40 8");
    // The flat world starts with animals, and chickens lay eggs.
    rig.cmd("kill @e[type=!minecraft:player]");
    rig.ticks(40);
    rig.cmd("kill @e[type=!minecraft:player]");

    let mut cases = extra_cases();
    cases.extend(wall_cases());
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(dig_all(&mut rig, addr, version, &cases));
    for cause in [
        Cause::Support,
        Cause::Explosion,
        Cause::Water,
        Cause::Piston,
    ] {
        for case in &cases {
            rig.remove(cause, case);
        }
    }
    // `/loot ... mine` leaves the block and names its table in the answer.
    let (x, y, z) = AT;
    for case in cases.iter().filter(|c| {
        [
            "control:torch",
            "wall_torch",
            "oak_wall_sign",
            "white_wall_banner",
            "white_wall_banner+patterns",
        ]
        .contains(&c.name.as_str())
    }) {
        rig.build(case);
        let answer = rig.cmd(&format!(
            "loot spawn {x}.5 {y} {}.5 mine {x} {y} {z} minecraft:stick",
            z + 2
        ));
        rig.ticks(2);
        let gone = rig.is_gone(&case.block);
        rig.record("Loot", &case.name, gone, &format!(" | {answer}"));
    }
    rig.rows
}

/// Whether Paper itself shows what the official tables say, so that a broken rig cannot pass
/// as two equal servers.
fn paper_is_sound(label: &str, value: &str) -> bool {
    let (cause, name) = label.split_once(' ').unwrap();
    let items = value.rsplit(" | ").next().unwrap();
    let coral = name.contains("coral");
    // Water and pistons leave some blocks in place; torches they always break.
    let torch = name == "control:torch" || name.ends_with("wall_torch");
    let head = name.contains("head") || name.contains("skull");
    match cause {
        "Dig" | "Loot" => items != "nothing" && (cause == "Loot" || value.starts_with("gone")),
        "DigBare" => value.starts_with("gone") && items == "nothing",
        "Support" if name.ends_with("_hanging_sign") => true,
        "Support" if head => value.starts_with("stays") && items == "nothing",
        "Support" | "Explosion" => value.starts_with("gone") && (items == "nothing") == coral,
        "Water" | "Piston" if torch => value.starts_with("gone") && items != "nothing",
        _ => true,
    }
}

/// Compares the two servers' rows and fails once, naming every row that differs.
fn compare_walls(mode: &str, paper: &[(String, String)], plank: &[(String, String)]) {
    assert_eq!(paper.len(), plank.len(), "{mode}: both ran the same script");
    let mut failures = Vec::new();
    for ((label, paper), (plank_label, plank)) in paper.iter().zip(plank) {
        assert_eq!(label, plank_label);
        println!("{mode} row {label}\n  Paper: {paper}\n  Plank: {plank}");
        if !paper_is_sound(label, paper) {
            failures.push(format!("UNEXPECTED ON PAPER {label}: {paper}"));
        }
        if paper != plank {
            failures.push(format!(
                "DIFFERENT {label}\n  Paper: {paper}\n  Plank: {plank}"
            ));
        }
    }
    println!("{mode}: {} rows compared", paper.len());
    assert!(
        failures.is_empty(),
        "{mode}: {} problems in {} rows\n\n{}",
        failures.len(),
        paper.len(),
        failures.join("\n")
    );
}

pub(crate) fn start_plank_26_3() -> (PlankUnderTest, Rcon) {
    let world = TempWorld::empty().unwrap();
    let mut settings = reference_settings();
    settings.view_distance = 4;
    settings.simulation_distance = 4;
    settings.spawn_protection = 0;
    let config = reference_world(world.path());
    let mut launch =
        launch_config_with(&world, settings, config, Some(256), PlankConfig::default()).unwrap();
    launch.rcon = Some(RconSettings {
        bind: SocketAddr::from(([127, 0, 0, 1], 0)),
        password: THROWAWAY_RCON_PASSWORD.to_owned(),
    });
    let server = start_plank_launch(world, launch).unwrap();
    let target = RconTarget::new(server.rcon_addr().unwrap(), THROWAWAY_RCON_PASSWORD);
    let rcon = target.wait_ready(Duration::from_secs(60)).unwrap();
    (server, rcon)
}

#[test]
#[ignore = "Docker: throwaway Paper 26.3 beside an in-process Plank"]
fn wall_drops_26_3() {
    ensure_paper().expect("the Paper reference container (runtime source)");
    let world = TempWorld::empty().unwrap();
    let props = PaperProps::flat(4)
        .with("spawn-protection", "0")
        .with("generate-structures", "false");
    let paper = ThrowawayPaper::start(world.path(), &props).expect("start a throwaway Paper 26.3");
    let rcon = paper
        .rcon_target()
        .wait_ready(Duration::from_secs(60))
        .expect("Paper RCON");
    let paper_rows = wall_script(rcon, paper.addr(), GameVersion::V26_3);
    let (plank, rcon) = start_plank_26_3();
    let plank_rows = wall_script(rcon, plank.local_addr(), GameVersion::V26_3);
    compare_walls("26.3", &paper_rows, &plank_rows);
}

#[test]
#[ignore = "Docker: throwaway Paper and Plank 26.4 servers"]
fn wall_drops_26_4() {
    let (paper, rcon) = start_paper_26_4(4);
    let paper_rows = wall_script(rcon, paper.addr(), GameVersion::V26_4);
    let (plank, rcon) = start_plank_26_4(4);
    let plank_rows = wall_script(rcon, plank.local_addr(), GameVersion::V26_4);
    compare_walls("26.4", &paper_rows, &plank_rows);
}
