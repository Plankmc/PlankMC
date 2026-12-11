//! The M11c2 OR2 system oracle digests (`testdata/vibration.digest`, `sculk.digest`,
//! `warden_anger.digest`, `fight.digest`) and the fixture script of their cases
//! (`testdata/or2.fx`).
//!
//! Each digest line is `<key> <hash>`: the key names one oracle line, the hash is the first
//! eight bytes of the SHA-256 of that line, in hex. The harness that produced them is the
//! M11c2 oracle outside the repo (`SystemGolden.java`; MOBS.md), driven against the official
//! 26.3 jar twice. This module rebuilds each case on Plank's memory world and compares.
//!
//! The drivers here follow the oracle's world model: fixture coordinates map to world
//! `(64 + x, 64 + y, 64 + z)`; blocks are written with no neighbour updates; sculk block
//! entities are created where the oracle's `setBlock` creates them; the level random is
//! seeded before each case; and every case starts at game time 0 (the oracle resets the
//! level clock). Lines are the oracle's canonical text: sorted NBT compounds with Java's
//! number suffixes, so both sides print the same text.

use std::collections::{BTreeMap, HashMap};
use std::fmt::Write as _;

use plank_nbt::{Compound, Tag};
use plank_types::{BlockPos, Vec3};

use crate::entity::ai::path::fixture::{self, Fixture, ORIGIN};
use crate::entity::{EntityKind, EntityRef};
use crate::loot::random::LegacyRandom;
use crate::world::BlockWorld;
use crate::world::game_event::{GameEvent, GameEventContext};
use crate::world::memory::MemoryWorld;

/// The vibration digest: `V <fx> <idx> <tick> <pos>` state/NBT lines.
pub(crate) const VIBRATION: &str = include_str!("testdata/vibration.digest");
/// The sculk digest: catalyst cursor lines and the spread's block set.
pub(crate) const SCULK: &str = include_str!("testdata/sculk.digest");
/// The warden anger digest: the anger table every 20 ticks.
pub(crate) const WARDEN_ANGER: &str = include_str!("testdata/warden_anger.digest");
/// The dragon fight digest: the respawn ritual and the kill outputs.
pub(crate) const FIGHT: &str = include_str!("testdata/fight.digest");
/// The fixture script of every M11c2 OR2 oracle case.
pub(crate) const SCRIPT: &str = include_str!("testdata/or2.fx");

/// The entries of a digest (comments skipped), keyed by the oracle line's key.
pub(crate) fn entries(digest: &str) -> BTreeMap<String, String> {
    digest
        .lines()
        .filter(|line| !line.trim().is_empty() && !line.starts_with('#'))
        .filter_map(|line| line.rsplit_once(' '))
        .map(|(key, hash)| (key.to_owned(), hash.to_owned()))
        .collect()
}

/// The comment lines of a digest, without the `# ` prefix.
pub(crate) fn comments(digest: &str) -> Vec<&str> {
    digest
        .lines()
        .filter_map(|line| line.strip_prefix("# "))
        .collect()
}

fn fixture_pos(x: i32, y: i32, z: i32) -> BlockPos {
    BlockPos::new(ORIGIN.x + x, ORIGIN.y + y, ORIGIN.z + z)
}

fn int(text: &str) -> i32 {
    text.parse()
        .unwrap_or_else(|_| panic!("not an int: {text}"))
}

/// The block entity type of a block state, when the block has one (the oracle's `setBlock`
/// creates it).
fn block_entity_kind(state: u16) -> Option<u32> {
    let name = plank_data::blocks::block_of_state(state)?.name;
    let kind = match name {
        "minecraft:sculk_sensor" => "minecraft:sculk_sensor",
        "minecraft:calibrated_sculk_sensor" => "minecraft:calibrated_sculk_sensor",
        "minecraft:sculk_shrieker" => "minecraft:sculk_shrieker",
        "minecraft:sculk_catalyst" => "minecraft:sculk_catalyst",
        _ => return None,
    };
    plank_items::registry::id_of("minecraft:block_entity_type", kind)
}

/// Writes one block like the oracle's `setBlock` with the fixture flags: the state, then its
/// block entity (registered with its ticker and its game event listener).
fn put_block(world: &mut MemoryWorld, (x, y, z): (i32, i32, i32), state: u16) {
    let pos = fixture_pos(x, y, z);
    world.put(pos, state);
    if let Some(kind) = block_entity_kind(state) {
        let mut entity = plank_world::BlockEntity::new_at(kind, pos.x, pos.y, pos.z)
            .unwrap_or_else(|| panic!("no block entity {kind}"));
        // The block entity constructor's own fields (the oracle's `setBlock` runs it).
        let name = plank_items::registry::entry_of("minecraft:block_entity_type", kind)
            .unwrap_or_default();
        crate::block_entity::sculk::default_fields(&mut entity.nbt, name);
        world.put_block_entity(pos, entity);
        crate::block_entity::ensure(world, pos);
    }
}

/// The fixture built into a fresh work area, with its block entities: the M11a [`Bench`]
/// build plus what the oracle's `setBlock` adds.
///
/// [`Bench`]: fixture::Bench
fn build_world(f: &Fixture) -> MemoryWorld {
    let mut world = MemoryWorld::new();
    world.context().rules.random_tick_speed = 0;
    world.context().environment.difficulty = 2;
    world.context().environment.day_time = 18_000;
    world.context().environment.sky_darken = 11;
    if f.base != "none" {
        let base = fixture::state(&f.base);
        for x in 0..f.size.0 {
            for z in 0..f.size.2 {
                world.put(fixture_pos(x, -1, z), base);
            }
        }
    }
    for op in &f.ops {
        if op[0] == "set" {
            put_block(
                &mut world,
                (int(&op[1]), int(&op[2]), int(&op[3])),
                fixture::state(&op[4]),
            );
        } else {
            let state = fixture::state(&op[7]);
            let a = (int(&op[1]), int(&op[2]), int(&op[3]));
            let b = (int(&op[4]), int(&op[5]), int(&op[6]));
            for x in a.0.min(b.0)..=a.0.max(b.0) {
                for y in a.1.min(b.1)..=a.1.max(b.1) {
                    for z in a.2.min(b.2)..=a.2.max(b.2) {
                        put_block(&mut world, (x, y, z), state);
                    }
                }
            }
        }
    }
    world
}

/// One mob placed at a fixture cell (the trace harness's `place`), no gravity like the
/// oracle's dummies.
fn place_mob(world: &mut MemoryWorld, name: &str, (x, y, z): (i32, i32, i32), noai: bool) -> i32 {
    use crate::entity::mob::spawn;
    let type_id = crate::entity::types::type_id(&format!("minecraft:{name}"))
        .unwrap_or_else(|| panic!("unknown mob {name}"));
    let pos = Vec3::new(
        f64::from(ORIGIN.x + x) + 0.5,
        f64::from(ORIGIN.y + y),
        f64::from(ORIGIN.z + z) + 0.5,
    );
    let mut entity = spawn::create(world, type_id, pos);
    entity.base.no_gravity = true;
    if let EntityKind::Mob(mob) = &mut entity.kind {
        mob.mob.no_ai = noai;
        mob.mob.persistence_required = true;
    }
    spawn::sync_data(&mut entity);
    let id = crate::entity::add_fresh_entity(world, entity);
    spawn::on_added(world, id);
    id
}

/// The block entity positions of the work area, in the oracle's scan order (y, z, x).
fn listener_positions(world: &MemoryWorld, f: &Fixture) -> Vec<BlockPos> {
    let mut out = Vec::new();
    for y in 0..f.size.1 {
        for z in 0..f.size.2 {
            for x in 0..f.size.0 {
                let pos = fixture_pos(x, y, z);
                if world.block_entity(pos).is_some() {
                    out.push(pos);
                }
            }
        }
    }
    out
}

/// The relative fixture coordinates of a world position.
fn relative(pos: BlockPos) -> String {
    format!(
        "{},{},{}",
        pos.x - ORIGIN.x,
        pos.y - ORIGIN.y,
        pos.z - ORIGIN.z
    )
}

/// The saved custom NBT of the block entity at `pos`, without its metadata keys.
fn saved_nbt(world: &MemoryWorld, pos: BlockPos) -> Compound {
    let Some(entity) = world.block_entity(pos) else {
        return Compound::new();
    };
    let mut nbt = entity.nbt.clone();
    for key in ["x", "y", "z", "id"] {
        nbt.remove(key);
    }
    nbt
}

/// The summed `charge` of a saved cursors list.
fn charge_sum(nbt: &Compound) -> i32 {
    let Some(Tag::List(cursors)) = nbt.get("cursors") else {
        return 0;
    };
    cursors
        .iter()
        .filter_map(Tag::as_compound)
        .filter_map(|cursor| cursor.int("charge"))
        .sum()
}

/// The oracle's dump of one block entity: its state name and canonical custom NBT.
fn dump_block_entity(world: &MemoryWorld, pos: BlockPos) -> String {
    let nbt = saved_nbt(world, pos);
    format!(
        "state={} nbt={}",
        fixture::state_name(world.state(pos)),
        canon(&Tag::Compound(nbt))
    )
}

// ---------------------------------------------------------------------------------------------
// Vibration
// ---------------------------------------------------------------------------------------------

/// One scripted game event of a vibration case: name, source mob, fixture position.
type ScriptEvent = (String, Option<String>, (i32, i32, i32));

/// Posts one scripted event at its position, sourced by a fixture mob when named.
fn post_event(
    world: &mut MemoryWorld,
    (name, source, at): &ScriptEvent,
    mobs: &BTreeMap<String, i32>,
) {
    let source_id = source.as_ref().and_then(|s| mobs.get(s)).copied();
    let origin = match source_id {
        Some(id) => world
            .context_ref()
            .entities
            .get(id)
            .map_or(Vec3::ZERO, |entity| entity.base.pos),
        None => Vec3::new(
            f64::from(ORIGIN.x + at.0) + 0.5,
            f64::from(ORIGIN.y + at.1) + 0.5,
            f64::from(ORIGIN.z + at.2) + 0.5,
        ),
    };
    let context = match source_id {
        Some(id) => GameEventContext::of(EntityRef::Stored(id)),
        None => GameEventContext::default(),
    };
    let event = GameEvent::from_name(name).unwrap_or_else(|| panic!("unknown event {name}"));
    world.post_game_event(event, origin, &context);
}

/// One `case vib`: the listener change lines of the field.
fn vibration_case(f: &Fixture, idx: usize, case: &[String]) -> Vec<(String, String)> {
    let options = fixture::options(case, 2);
    let ticks: i64 = options.get("ticks").map_or(40, |v| v.parse().unwrap());
    let lseed: i64 = options.get("lseed").map_or(0, |v| v.parse().unwrap());
    let mut world = build_world(f);
    world.set_game_time(0);
    let mut mobs: BTreeMap<String, i32> = BTreeMap::new();
    if let Some(spec) = options.get("mobs") {
        for one in spec.split(';') {
            let (name, at) = one.split_once('@').expect("name@x,y,z");
            let id = place_mob(&mut world, name, fixture::ints(at), true);
            mobs.insert(name.to_owned(), id);
        }
    }
    world.context().random = LegacyRandom::new(lseed);
    let mut events: BTreeMap<i64, Vec<ScriptEvent>> = BTreeMap::new();
    for (key, value) in &options {
        let Some(tick) = key.strip_prefix("event") else {
            continue;
        };
        let tick: i64 = tick.parse().expect("event<TICK>");
        let (name, at) = value.split_once('@').expect("event=name@x,y,z");
        let source = options.get(&format!("source{tick}")).cloned();
        events
            .entry(tick)
            .or_default()
            .push((name.to_owned(), source, fixture::ints(at)));
    }
    let listeners = listener_positions(&world, f);
    let mut last: HashMap<BlockPos, String> = HashMap::new();
    let mut out = Vec::new();
    for t in 0..=ticks {
        if t > 0 {
            if let Some(due) = events.get(&t) {
                for event in due {
                    post_event(&mut world, event, &mobs);
                }
            }
            world.step(1);
        }
        for &pos in &listeners {
            let dump = dump_block_entity(&world, pos);
            if last.get(&pos) == Some(&dump) {
                continue;
            }
            last.insert(pos, dump.clone());
            let rel = relative(pos);
            let line = format!("V {} {idx} {t} {rel} {dump}", f.name);
            out.push((format!("V {} {idx} {t} {rel}", f.name), line));
        }
    }
    out
}

/// Every `V` line of the vibration digest, keyed as the digest keys it.
pub(crate) fn vibration_lines() -> Vec<(String, String)> {
    let mut out = Vec::new();
    for f in fixture::parse(SCRIPT)
        .iter()
        .filter(|f| f.name.starts_with("c2v_"))
    {
        for (idx, case) in f.cases.iter().filter(|c| c[1] == "vib").enumerate() {
            out.extend(vibration_case(f, idx, case));
        }
    }
    out
}

// ---------------------------------------------------------------------------------------------
// Sculk
// ---------------------------------------------------------------------------------------------

/// One `case sculk`: a mob dies next to the catalyst, then the cursors tick.
fn sculk_case(f: &Fixture, idx: usize, case: &[String]) -> Vec<(String, String)> {
    let options = fixture::options(case, 2);
    let ticks: i64 = options.get("ticks").map_or(120, |v| v.parse().unwrap());
    let lseed: i64 = options.get("lseed").map_or(0, |v| v.parse().unwrap());
    let mut world = build_world(f);
    world.set_game_time(0);
    let (name, at) = options["mob"].split_once('@').expect("mob=name@x,y,z");
    let mob = place_mob(&mut world, name, fixture::ints(at), false);
    let initial: Vec<(BlockPos, u16)> = {
        let mut states = Vec::new();
        for y in 0..f.size.1 {
            for z in 0..f.size.2 {
                for x in 0..f.size.0 {
                    let pos = fixture_pos(x, y, z);
                    states.push((pos, world.state(pos)));
                }
            }
        }
        states
    };
    let catalyst = listener_positions(&world, f)[0];
    world.context().random = LegacyRandom::new(lseed);
    let origin = world.context_ref().entities.get(mob).unwrap().base.pos;
    world.post_game_event(
        GameEvent::ENTITY_DIE,
        origin,
        &GameEventContext::of(EntityRef::Stored(mob)),
    );
    // The oracle's `saveCustomOnly` serializes the live spreader; Plank's live state is
    // written through to the block entity NBT on the same terms (a save would).
    crate::block_entity::quiet_write_through(&mut world, catalyst);
    let mut out = Vec::new();
    let nbt = saved_nbt(&world, catalyst);
    let line = format!(
        "K {} {idx} 0 xp={} cursors={}",
        f.name,
        charge_sum(&nbt),
        cursor_text(&nbt)
    );
    out.push((format!("K {} {idx} 0", f.name), line));
    crate::entity::remove_entity(&mut world, mob, crate::entity::RemovalReason::Discarded);
    // One manual block-entity tick per step (the oracle drives the spreader the same way):
    // the level tick's ticker order is not part of the digest.
    for t in 1..=ticks {
        crate::block_entity::sculk::ticker(&mut world, catalyst);
        crate::block_entity::quiet_write_through(&mut world, catalyst);
        let nbt = saved_nbt(&world, catalyst);
        let line = format!("K {} {idx} {t} cursors={}", f.name, cursor_text(&nbt));
        out.push((format!("K {} {idx} {t}", f.name), line));
    }
    for (pos, state) in initial {
        let now = world.state(pos);
        if now != state {
            let rel = relative(pos);
            let line = format!("K {} {idx} set {rel} {}", f.name, fixture::state_name(now));
            out.push((format!("K {} {idx} set {rel}", f.name), line));
        }
    }
    out
}

/// The `cursors` tag of a saved catalyst, canonical (an absent list prints as `[]`).
fn cursor_text(nbt: &Compound) -> String {
    match nbt.get("cursors") {
        Some(tag) => canon(tag),
        None => "[]".to_owned(),
    }
}

/// Every `K` line of the sculk digest.
pub(crate) fn sculk_lines() -> Vec<(String, String)> {
    let mut out = Vec::new();
    for f in fixture::parse(SCRIPT)
        .iter()
        .filter(|f| f.name.starts_with("c2k_"))
    {
        for (idx, case) in f.cases.iter().filter(|c| c[1] == "sculk").enumerate() {
            out.extend(sculk_case(f, idx, case));
        }
    }
    out
}

// ---------------------------------------------------------------------------------------------
// Warden anger
// ---------------------------------------------------------------------------------------------

/// The warden's anger table out of its record (the production tick does the same: the table
/// is taken so the tick can borrow the world).
fn take_anger(
    world: &mut MemoryWorld,
    id: i32,
) -> crate::entity::mob::kinds::warden_anger::AngerManagement {
    let entity = world.context().entities.get_mut(id).expect("the warden");
    let EntityKind::Mob(mob) = &mut entity.kind else {
        panic!("not a mob")
    };
    let data = crate::entity::mob::kinds::warden::data_mut(mob).expect("the warden data");
    std::mem::take(&mut data.anger)
}

fn put_anger(
    world: &mut MemoryWorld,
    id: i32,
    anger: crate::entity::mob::kinds::warden_anger::AngerManagement,
) {
    let entity = world.context().entities.get_mut(id).expect("the warden");
    let EntityKind::Mob(mob) = &mut entity.kind else {
        panic!("not a mob")
    };
    let data = crate::entity::mob::kinds::warden::data_mut(mob).expect("the warden data");
    data.anger = anger;
}

/// The type path of an entity ref (`villager`, `zombie`, `player`).
fn type_path(world: &MemoryWorld, entity: EntityRef) -> String {
    match entity {
        EntityRef::Stored(id) => world
            .context_ref()
            .entities
            .get(id)
            .and_then(|e| crate::entity::types::type_name(e.base.type_id))
            .map_or_else(
                || "?".to_owned(),
                |n| n.trim_start_matches("minecraft:").to_owned(),
            ),
        EntityRef::Player(_) => "player".to_owned(),
    }
}

fn anger_level_name(level: crate::entity::mob::kinds::warden_anger::AngerLevel) -> &'static str {
    use crate::entity::mob::kinds::warden_anger::AngerLevel;
    match level {
        AngerLevel::Calm => "calm",
        AngerLevel::Agitated => "agitated",
        AngerLevel::Angry => "angry",
    }
}

/// The `W` line of the anger table at `tick`.
fn anger_line(world: &mut MemoryWorld, f: &Fixture, idx: usize, tick: i64, warden: i32) -> String {
    let anger = take_anger(world, warden);
    let mut suspects = String::new();
    for &entity in &anger.suspects {
        if !suspects.is_empty() {
            suspects.push(',');
        }
        let _ = write!(
            suspects,
            "{}:{}",
            type_path(world, entity),
            anger.anger_of(entity)
        );
    }
    if suspects.is_empty() {
        suspects.push('-');
    }
    let active = anger.get_active_entity(world, warden);
    let active_name = active.map_or_else(|| "-".to_owned(), |e| type_path(world, e));
    let level = anger_level_name(
        crate::entity::mob::kinds::warden_anger::AngerLevel::by_anger(anger.get_active_anger(None)),
    );
    let line = format!(
        "W {} {idx} {tick} suspects={suspects} highest={} active={active_name} level={level}",
        f.name, anger.highest_anger
    );
    put_anger(world, warden, anger);
    line
}

/// `0:villager:35;100:villager:150` as tick -> `[name, amount]` (a clear has no amount).
fn ops(text: Option<&String>) -> BTreeMap<i64, Vec<(String, i32)>> {
    let mut out: BTreeMap<i64, Vec<(String, i32)>> = BTreeMap::new();
    let Some(text) = text else {
        return out;
    };
    for spec in text.split(';') {
        let parts: Vec<&str> = spec.split(':').collect();
        out.entry(parts[0].parse().expect("a tick"))
            .or_default()
            .push((
                parts[1].to_owned(),
                parts.get(2).map_or(0, |a| a.parse().expect("an amount")),
            ));
    }
    out
}

/// One `case anger`: the scripted changes and the table every `step` ticks.
fn anger_case(f: &Fixture, idx: usize, case: &[String]) -> Vec<(String, String)> {
    use crate::entity::mob::kinds::warden_anger::uuid_of;

    let options = fixture::options(case, 2);
    let ticks: i64 = options.get("ticks").map_or(400, |v| v.parse().unwrap());
    let step: i64 = options.get("step").map_or(20, |v| v.parse().unwrap());
    let mut world = build_world(f);
    world.set_game_time(0);
    let mut mobs: BTreeMap<String, i32> = BTreeMap::new();
    for one in options
        .get("mobs")
        .map_or("", String::as_str)
        .split(';')
        .filter(|s| !s.is_empty())
    {
        let (name, at) = one.split_once('@').expect("name@x,y,z");
        let id = place_mob(&mut world, name, fixture::ints(at), true);
        mobs.insert(name.to_owned(), id);
    }
    let warden = mobs["warden"];
    let inc = ops(options.get("inc"));
    let clear = ops(options.get("clear"));
    let mut out = Vec::new();
    for t in 0..=ticks {
        if t > 0 && t % step == 0 {
            let mut anger = take_anger(&mut world, warden);
            anger.tick(&mut world, warden);
            put_anger(&mut world, warden, anger);
        }
        for (name, amount) in inc.get(&t).map_or(&[][..], Vec::as_slice) {
            let entity = EntityRef::Stored(mobs[name]);
            let uuid = uuid_of(&world, entity).unwrap_or(0);
            let mut anger = take_anger(&mut world, warden);
            anger.increase_anger(entity, uuid, *amount);
            put_anger(&mut world, warden, anger);
        }
        for (name, _) in clear.get(&t).map_or(&[][..], Vec::as_slice) {
            let entity = EntityRef::Stored(mobs[name]);
            let mut anger = take_anger(&mut world, warden);
            anger.clear_anger(entity);
            put_anger(&mut world, warden, anger);
        }
        if t % step == 0 {
            let line = anger_line(&mut world, f, idx, t, warden);
            out.push((format!("W {} {idx} {t}", f.name), line));
        }
    }
    out
}

/// Every `W` line of the warden anger digest.
pub(crate) fn anger_lines() -> Vec<(String, String)> {
    let mut out = Vec::new();
    for f in fixture::parse(SCRIPT)
        .iter()
        .filter(|f| f.name.starts_with("c2w_"))
    {
        for (idx, case) in f.cases.iter().filter(|c| c[1] == "anger").enumerate() {
            out.extend(anger_case(f, idx, case));
        }
    }
    out
}

// ---------------------------------------------------------------------------------------------
// Canonical NBT text
// ---------------------------------------------------------------------------------------------

/// `Java Float.toString` for the values here: Rust's shortest round trip plus the `.0` of a
/// whole number.
fn java_float(value: f32) -> String {
    let text = format!("{value}");
    if text.contains('.') || text.contains('e') || text.contains('E') {
        text
    } else {
        text + ".0"
    }
}

/// `Java Double.toString` (see [`java_float`]).
fn java_double(value: f64) -> String {
    let text = format!("{value}");
    if text.contains('.') || text.contains('e') || text.contains('E') {
        text
    } else {
        text + ".0"
    }
}

/// A canonical NBT text, shared with the oracle (sorted compounds, Java's type suffixes).
pub(crate) fn canon(tag: &Tag) -> String {
    match tag {
        Tag::Byte(v) => format!("{v}b"),
        Tag::Short(v) => format!("{v}s"),
        Tag::Int(v) => format!("{v}"),
        Tag::Long(v) => format!("{v}L"),
        Tag::Float(v) => format!("{}f", java_float(*v)),
        Tag::Double(v) => format!("{}d", java_double(*v)),
        Tag::String(s) => format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\"")),
        Tag::List(list) => format!("[{}]", list.iter().map(canon).collect::<Vec<_>>().join(",")),
        Tag::Compound(compound) => {
            let mut keys: Vec<&str> = compound.iter().map(|(key, _)| key).collect();
            keys.sort_unstable();
            let parts: Vec<String> = keys
                .iter()
                .map(|key| format!("{key}:{}", canon(compound.get(key).unwrap())))
                .collect();
            format!("{{{}}}", parts.join(","))
        }
        Tag::ByteArray(array) => format!(
            "[B;{}]",
            array
                .iter()
                .map(|v| format!("{v}b"))
                .collect::<Vec<_>>()
                .join(",")
        ),
        Tag::IntArray(array) => format!(
            "[I;{}]",
            array
                .iter()
                .map(i32::to_string)
                .collect::<Vec<_>>()
                .join(",")
        ),
        Tag::LongArray(array) => format!(
            "[L;{}]",
            array
                .iter()
                .map(|v| format!("{v}L"))
                .collect::<Vec<_>>()
                .join(",")
        ),
    }
}

/// The digest's masks applied to a line: an entity UUID int array after `source` or
/// `projectile_owner` becomes `[I;*]` (the oracle's and Plank's entity UUIDs come from
/// different sources).
fn normalise(line: &str) -> String {
    const PREFIXES: [&str; 2] = ["source:[I;", "projectile_owner:[I;"];
    let mut out = String::with_capacity(line.len());
    let mut rest = line;
    loop {
        let found = PREFIXES
            .iter()
            .filter_map(|prefix| rest.find(prefix).map(|at| (at, *prefix)))
            .min_by_key(|(at, _)| *at);
        let Some((start, prefix)) = found else {
            out.push_str(rest);
            return out;
        };
        out.push_str(&rest[..start + prefix.len()]);
        out.push('*');
        let after = &rest[start + prefix.len()..];
        match after.find(']') {
            Some(end) => {
                out.push(']');
                rest = &after[end + 1..];
            }
            None => return out,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every committed key of `digest` is reproduced by Plank, with no extra key.
    fn check(name: &str, digest: &str, actual: &[(String, String)]) {
        let expected = entries(digest);
        let mut problems = Vec::new();
        for (key, text) in actual {
            match expected.get(key) {
                Some(hash) if *hash == fixture::sha16(&normalise(text)) => {}
                Some(_) => problems.push(format!("{key}: plank {text}")),
                None => problems.push(format!("{key}: not in the digest")),
            }
        }
        for key in expected.keys() {
            if !actual.iter().any(|(k, _)| k == key) {
                problems.push(format!("{key}: missing in Plank"));
            }
        }
        assert!(
            problems.is_empty(),
            "{name}: {} problems:\n{}",
            problems.len(),
            problems
                .iter()
                .take(20)
                .cloned()
                .collect::<Vec<_>>()
                .join("\n")
        );
    }

    /// The vibration field: every listener change line matches the official jar.
    #[test]
    fn m11c2_or2_vibration_matches_the_oracle() {
        check("vibration", VIBRATION, &vibration_lines());
    }

    /// The catalyst spread: cursors and the final block set match the official jar.
    #[test]
    fn m11c2_or2_sculk_matches_the_oracle() {
        check("sculk", SCULK, &sculk_lines());
    }

    /// The warden's anger table, decay and active entity match the official jar.
    #[test]
    fn m11c2_or2_warden_anger_matches_the_oracle() {
        check("warden_anger", WARDEN_ANGER, &anger_lines());
    }

    /// The digests are well formed and the script holds the OR2 fixtures.
    #[test]
    fn m11c2_or2_digests_are_well_formed() {
        for (name, text, prefix) in [
            ("vibration", VIBRATION, "V "),
            ("sculk", SCULK, "K "),
            ("warden_anger", WARDEN_ANGER, "W "),
            ("fight", FIGHT, "F "),
        ] {
            let map = entries(text);
            assert!(!map.is_empty(), "{name}");
            for (key, hash) in &map {
                assert!(key.starts_with(prefix), "{name}: {key}");
                assert_eq!(hash.len(), 16, "{name}: {key}");
                assert!(hash.bytes().all(|b| b.is_ascii_hexdigit()), "{name}: {key}");
            }
            assert_eq!(entries(text).len(), map.len(), "{name}");
        }
        assert!(!comments(VIBRATION).is_empty());
        let fixtures = fixture::parse(SCRIPT);
        assert!(fixtures.iter().any(|f| f.name.starts_with("c2v_")));
        assert!(fixtures.iter().any(|f| f.name.starts_with("c2k_")));
        assert!(fixtures.iter().any(|f| f.name.starts_with("c2w_")));
    }
}
