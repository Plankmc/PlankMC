//! Block interaction packets as the M7/M8 block suites compare them (design §4, BI §9.1).
//!
//! [`step_view`] turns the packets one player received during one scripted step into three
//! normalised lists:
//!
//! * `blocks`: block updates, acknowledgements, crack stages, level events, sounds, swings,
//!   block entity data, the sign editor, overlays and the entities a block action spawns, in
//!   arrival order;
//! * `menus`: menu and inventory packets (screens, contents, slots, the cursor, equipment,
//!   recipe book), in arrival order;
//! * `light`: `light_update` packets, sorted (compared by content, not by tick: Paper lights
//!   asynchronously and Plank one tick after the change). The packets are as they came; a
//!   comparison may fold Paper's cut ones with [`folded_light`].
//!
//! Normalisation, so only meaning is compared:
//!
//! * entity ids become names: players by the names given, every other entity `e1`, `e2`, ...
//!   in order of first appearance in the step;
//! * sound seeds are dropped; a pitch drawn at random ([`random_pitch`]) is kept to tenths,
//!   every other one is exact; entity positions are floored to the block (drop offsets and
//!   velocities are random); spawn rotations show as [`spawn_rotation`];
//! * hash orders are sets: the changes of a `section_blocks_update` are sorted, block entity
//!   NBT is written with sorted keys, and in a run of consecutive block updates the chunks
//!   come in a fixed order (Paper broadcasts chunk by chunk in hash order; the order inside a
//!   chunk is kept);
//! * block state ids stay exact (written with their block name and properties); menu state ids
//!   are shown as the step's increments from the last one the player saw (`+1`), so a send
//!   missing in one step is reported in that step instead of shifting every later row (a new
//!   menu's first state id is shown as is);
//! * what follows the wall clock tick by tick collapses: the digging particles (`level_event`
//!   2019/2020) into one `dig_particles` entry per block, the crack stages of an overlay into
//!   its first stage and its removal;
//! * connection noise (keep-alives, time, chunks, movement of entities, latency, health,
//!   attributes, abilities, game events, command trees, operator broadcasts) is left out.
//!
//! The chunk helpers ([`current_chunks`], [`border_chunks`], [`block_at`], [`light_at`]) read
//! what a client holds after a trace: the chunks still loaded, the ones on the edge of the view
//! (the only ones `light_update` reaches), and single blocks and light values of a chunk packet.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use plank_nbt::Tag;
use plank_protocol::ids_26_3::play::clientbound as cb;
use plank_protocol::packets::play::{
    AddEntity, Animate, BlockChangedAck, BlockDestruction, BlockEntityData, BlockEvent,
    BlockUpdate, ContainerSetData, LevelEvent, LightUpdate, OpenScreen, OpenSignEditor,
    RemoveEntities, SectionBlocksUpdate, SetEntityData, Sound, SoundEventRef, SwingAnimation,
    TakeItemEntity,
};
use plank_protocol::packets::play::{EntityDataValue, LightData};
use plank_protocol::types::{BitSet, ByteArray, VarInt};
use plank_protocol::{Decode, State, decode_exact};
use plank_types::BlockPos;

use crate::client::{ADD_ENTITY_MOTION, Captured, JoinTrace, SystemMessage};
use crate::compare::ChunkView;
use crate::comparison_rules::{random_pitch, spawn_rotation};
use crate::stacks;

/// What one player received during one step, normalised (see the module documentation).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StepView {
    /// Block and entity events in arrival order.
    pub blocks: Vec<String>,
    /// Menu and inventory packets in arrival order.
    pub menus: Vec<String>,
    /// `light_update` summaries, sorted.
    pub light: Vec<String>,
}

/// Names of the entities seen in one step.
struct Labels<'a> {
    players: &'a BTreeMap<i32, String>,
    others: Vec<i32>,
}

impl Labels<'_> {
    fn label(&mut self, id: i32) -> String {
        if let Some(name) = self.players.get(&id) {
            return name.clone();
        }
        let index = if let Some(index) = self.others.iter().position(|&other| other == id) {
            index
        } else {
            self.others.push(id);
            self.others.len() - 1
        };
        format!("e{}", index + 1)
    }

    fn is_player(&self, id: i32) -> bool {
        self.players.contains_key(&id)
    }
}

/// The transaction ids of the data queries a script sends to learn that the server handled
/// what it had sent start here; a vanilla client counts its own from zero.
pub const OWN_QUERY_IDS: i32 = 1 << 30;

/// Whether `packet` is the `tag_query` that answers a script's own query ([`OWN_QUERY_IDS`]):
/// the only one [`step_view`] leaves out.
fn is_own_answer(packet: &Captured) -> bool {
    packet.id == cb::TAG_QUERY
        && VarInt::decode(&mut packet.body.as_slice()).is_ok_and(|id| id.0 >= OWN_QUERY_IDS)
}

/// Where a packet goes.
enum Kind {
    Noise,
    Blocks,
    Menus,
    Light,
}

fn kind(id: i32) -> Kind {
    match id {
        cb::KEEP_ALIVE
        | cb::SET_TIME
        | cb::LEVEL_CHUNK_WITH_LIGHT
        | cb::CHUNK_BATCH_START
        | cb::CHUNK_BATCH_FINISHED
        | cb::FORGET_LEVEL_CHUNK
        | cb::SET_CHUNK_CACHE_CENTER
        | cb::SET_CHUNK_CACHE_RADIUS
        | cb::SET_SIMULATION_DISTANCE
        | cb::PLAYER_INFO_UPDATE
        | cb::MOVE_ENTITY_POS
        | cb::MOVE_ENTITY_POS_ROT
        | cb::MOVE_ENTITY_ROT
        | cb::ROTATE_HEAD
        | cb::ENTITY_POSITION_SYNC
        | cb::TELEPORT_ENTITY
        | cb::SET_ENTITY_MOTION
        | ADD_ENTITY_MOTION
        | cb::BUNDLE_DELIMITER
        | cb::SET_HEALTH
        | cb::SET_EXPERIENCE
        | cb::UPDATE_ATTRIBUTES
        | cb::PLAYER_ABILITIES
        | cb::GAME_EVENT
        | cb::PLAYER_POSITION
        | cb::WAYPOINT
        | cb::COMMANDS
        | cb::AWARD_STATS => Kind::Noise,
        cb::OPEN_SCREEN
        | cb::CONTAINER_SET_CONTENT
        | cb::CONTAINER_SET_SLOT
        | cb::CONTAINER_SET_DATA
        | cb::CONTAINER_CLOSE
        | cb::SET_CURSOR_ITEM
        | cb::SET_PLAYER_INVENTORY
        | cb::SET_HELD_SLOT
        | cb::SET_EQUIPMENT
        | cb::RECIPE_BOOK_ADD
        | cb::RECIPE_BOOK_REMOVE
        | cb::PLACE_GHOST_RECIPE
        | cb::UPDATE_ADVANCEMENTS => Kind::Menus,
        cb::LIGHT_UPDATE => Kind::Light,
        _ => Kind::Blocks,
    }
}

/// Whether a clientbound play packet is connection noise for the block suites (see the module
/// documentation): the packets [`step_view`] leaves out entirely.
pub fn is_noise(id: i32) -> bool {
    matches!(kind(id), Kind::Noise)
}

/// The normalised view of the packets one player received in one step, `packets[from..]`
/// (the earlier packets give the state ids the step starts from); `players` names the player
/// entity ids.
pub fn step_view(packets: &[Captured], from: usize, players: &BTreeMap<i32, String>) -> StepView {
    let mut state_ids = StateIds::default();
    for packet in packets.get(..from).unwrap_or_default() {
        state_ids.follow(packet);
    }
    let packets = packets.get(from..).unwrap_or_default();
    let mut labels = Labels {
        players,
        others: Vec::new(),
    };
    let mut view = StepView::default();
    let mut seen = Seen::default();
    // Each block line with the chunk of its block update (`None` for other lines).
    let mut blocks: Vec<(String, Option<(i32, i32)>)> = Vec::new();
    for packet in packets {
        if packet.state != State::Play {
            continue;
        }
        if is_own_answer(packet) {
            continue;
        }
        let body = packet.body.as_slice();
        match kind(packet.id) {
            Kind::Noise => {}
            Kind::Light => view.light.push(light_line(body)),
            Kind::Menus => view
                .menus
                .push(menu_line(packet, &mut labels, &mut state_ids)),
            Kind::Blocks => {
                let line = if is_entity_packet(packet.id) {
                    entity_line(packet, &mut labels)
                } else {
                    block_line(packet, &mut labels, &mut seen)
                };
                if let Some(line) = line {
                    blocks.push((line, update_chunk(packet)));
                }
            }
        }
    }
    sort_update_runs(&mut blocks);
    view.blocks = blocks.into_iter().map(|(line, _)| line).collect();
    view.light.sort();
    view
}

/// The last state id a client saw per menu, to show a step's state ids as increments.
#[derive(Default)]
struct StateIds(BTreeMap<i32, i32>);

impl StateIds {
    /// Follows one packet: contents and slots set their menu's state id, a new screen starts
    /// its menu over.
    fn follow(&mut self, packet: &Captured) {
        if packet.state != State::Play {
            return;
        }
        let mut body = packet.body.as_slice();
        match packet.id {
            cb::CONTAINER_SET_CONTENT | cb::CONTAINER_SET_SLOT => {
                if let (Ok(window), Ok(state)) =
                    (VarInt::decode(&mut body), VarInt::decode(&mut body))
                {
                    self.0.insert(window.0, state.0);
                }
            }
            cb::OPEN_SCREEN => {
                if let Ok(window) = VarInt::decode(&mut body) {
                    self.0.remove(&window.0);
                }
            }
            _ => {}
        }
    }

    /// `state` of menu `window` as shown: `+n` after the last one seen, or the plain value
    /// for a menu not seen yet (a new menu starts at 1). Then follows `packet`.
    fn shown(&mut self, window: i32, state: i32, packet: &Captured) -> String {
        let text = match self.0.get(&window) {
            Some(last) => format!("{:+}", state - last),
            None => state.to_string(),
        };
        self.follow(packet);
        text
    }
}

/// What a step has shown so far, for the collapsed entries.
#[derive(Default)]
struct Seen {
    /// Blocks whose digging particles were listed.
    dug: BTreeSet<(i32, i32, i32)>,
    /// `(entity, block)` crack overlays listed and not cleared since.
    cracks: BTreeSet<(i32, (i32, i32, i32))>,
}

/// The chunk of a `block_update` or `section_blocks_update`.
fn update_chunk(packet: &Captured) -> Option<(i32, i32)> {
    match packet.id {
        cb::BLOCK_UPDATE => decode_exact::<BlockUpdate>(&packet.body)
            .ok()
            .map(|u| (u.pos.x >> 4, u.pos.z >> 4)),
        cb::SECTION_BLOCKS_UPDATE => decode_exact::<SectionBlocksUpdate>(&packet.body)
            .ok()
            .map(|u| (u.section.x, u.section.z)),
        _ => None,
    }
}

/// Paper broadcasts the changes of each chunk in turn, chunks in hash order: in every run of
/// consecutive block updates, the chunks are put in a fixed order (the order inside a chunk is
/// kept).
fn sort_update_runs(blocks: &mut [(String, Option<(i32, i32)>)]) {
    let mut start = 0;
    while start < blocks.len() {
        if blocks[start].1.is_none() {
            start += 1;
            continue;
        }
        let end = blocks[start..]
            .iter()
            .position(|(_, chunk)| chunk.is_none())
            .map_or(blocks.len(), |n| start + n);
        blocks[start..end].sort_by_key(|(_, chunk)| *chunk);
        start = end;
    }
}

/// `(x, y, z)`.
pub fn pos_text(pos: BlockPos) -> String {
    format!("({}, {}, {})", pos.x, pos.y, pos.z)
}

/// A global block state id as `name[property=value,...]` (`minecraft:` dropped), or `#id`
/// when the id is unknown.
pub fn state_name(state: i32) -> String {
    let Ok(state) = u16::try_from(state) else {
        return format!("#{state}");
    };
    let Some(block) = plank_data::blocks::block_of_state(state) else {
        return format!("#{state}");
    };
    let name = block.name.trim_start_matches("minecraft:");
    match block.property_values(state) {
        Some(values) if !values.is_empty() => {
            let props: Vec<String> = values.iter().map(|(k, v)| format!("{k}={v}")).collect();
            format!("{name}[{}]", props.join(","))
        }
        _ => name.to_owned(),
    }
}

/// A registry entry name (`minecraft:` dropped), or `#id`.
fn entry(registry: &str, id: i32) -> String {
    u32::try_from(id)
        .ok()
        .and_then(|id| plank_items::registry::entry_of(registry, id))
        .map_or_else(
            || format!("#{id}"),
            |name| name.trim_start_matches("minecraft:").to_owned(),
        )
}

fn decoded<T: Decode>(body: &[u8]) -> Result<T, String> {
    decode_exact::<T>(body).map_err(|e| format!("<undecodable: {e}>"))
}

/// NBT as canonical SNBT: compound keys sorted, `{text: x}` and the `{"": x}` wrapper of mixed
/// lists written as their content (text components compare by meaning).
pub fn canon(tag: &Tag) -> String {
    match tag {
        Tag::Byte(v) => format!("{v}b"),
        Tag::Short(v) => format!("{v}s"),
        Tag::Int(v) => v.to_string(),
        Tag::Long(v) => format!("{v}L"),
        Tag::Float(v) => format!("{v}f"),
        Tag::Double(v) => format!("{v}d"),
        Tag::String(s) => format!("{s:?}"),
        Tag::List(items) => format!(
            "[{}]",
            items.iter().map(canon).collect::<Vec<_>>().join(", ")
        ),
        Tag::Compound(c) => {
            if c.len() == 1 {
                if let Some(inner) = c.get("") {
                    return canon(inner);
                }
                if let Some(text @ Tag::String(_)) = c.get("text") {
                    return canon(text);
                }
            }
            let mut entries: Vec<(&str, &Tag)> = c.iter().collect();
            entries.sort_by_key(|(k, _)| *k);
            format!(
                "{{{}}}",
                entries
                    .iter()
                    .map(|(k, v)| format!("{k}: {}", canon(v)))
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        }
        other => format!("{other:?}"),
    }
}

/// The bits set in a light mask, as `a,b,c`.
fn bits(set: &BitSet) -> String {
    (0..64)
        .filter(|&i| set.get(i))
        .map(|i| i.to_string())
        .collect::<Vec<_>>()
        .join(",")
}

/// FNV-1a over the light arrays (a short fingerprint of their content).
fn fingerprint(light: &LightData) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for array in light.sky_light.iter().chain(&light.block_light) {
        for &byte in &array.0 {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(0x0100_0000_01b3);
        }
        hash ^= 0xff;
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash
}

/// One `light_update` as `light (x, z) sky[..] block[..] empty_sky[..] empty_block[..] #hash`.
pub fn light_line(body: &[u8]) -> String {
    match decoded::<LightUpdate>(body) {
        Ok(update) => light_text(&update),
        Err(e) => format!("light {e}"),
    }
}

fn light_text(update: &LightUpdate) -> String {
    let light = &update.light;
    format!(
        "light ({}, {}) sky[{}] block[{}] empty_sky[{}] empty_block[{}] #{:016x}",
        update.x.0,
        update.z.0,
        bits(&light.sky_mask),
        bits(&light.block_mask),
        bits(&light.empty_sky_mask),
        bits(&light.empty_block_mask),
        fingerprint(light)
    )
}

/// The sections one light layer of a packet can name.
const LIGHT_SECTIONS: usize = 128;

fn names(mask: &BitSet, empty: &BitSet, section: usize) -> bool {
    mask.get(section) || empty.get(section)
}

fn names_any(light: &LightData) -> bool {
    (0..LIGHT_SECTIONS).any(|i| {
        names(&light.sky_mask, &light.empty_sky_mask, i)
            || names(&light.block_mask, &light.empty_block_mask, i)
    })
}

/// Whether no layer and section is named by both `a` and `b`.
fn apart(a: &LightData, b: &LightData) -> bool {
    !(0..LIGHT_SECTIONS).any(|i| {
        let sky =
            names(&a.sky_mask, &a.empty_sky_mask, i) && names(&b.sky_mask, &b.empty_sky_mask, i);
        let block = names(&a.block_mask, &a.empty_block_mask, i)
            && names(&b.block_mask, &b.empty_block_mask, i);
        sky || block
    })
}

/// Adds the sections of `b`, [`apart`] from those of `a`, to `a`.
fn add_light(a: &mut LightData, b: &LightData) {
    a.sky_light = join_arrays((&a.sky_mask, &a.sky_light), (&b.sky_mask, &b.sky_light));
    a.block_light = join_arrays(
        (&a.block_mask, &a.block_light),
        (&b.block_mask, &b.block_light),
    );
    for i in 0..LIGHT_SECTIONS {
        for (into, from) in [
            (&mut a.sky_mask, &b.sky_mask),
            (&mut a.block_mask, &b.block_mask),
            (&mut a.empty_sky_mask, &b.empty_sky_mask),
            (&mut a.empty_block_mask, &b.empty_block_mask),
        ] {
            if from.get(i) {
                into.set(i);
            }
        }
    }
}

/// The arrays of two masks without a common section, in ascending section order.
fn join_arrays(a: (&BitSet, &[ByteArray]), b: (&BitSet, &[ByteArray])) -> Vec<ByteArray> {
    let (mut from_a, mut from_b) = (a.1.iter(), b.1.iter());
    (0..LIGHT_SECTIONS)
        .filter_map(|i| {
            if a.0.get(i) {
                from_a.next()
            } else if b.0.get(i) {
                from_b.next()
            } else {
                None
            }
        })
        .cloned()
        .collect()
}

/// [`StepView::light`] of `packets[from..]` with a chunk's cut light folded back together, for
/// **Paper's** side of [`light_as_compared`] only.
///
/// Paper's light engine (Moonrise Starlight, `updateVisible`) reports every changed layer and
/// section on its own, and `ServerChunkCache.onLightUpdate` hands each to the server's thread
/// as its own task, so the chunk broadcast can fall between two of them: how one change is cut
/// into packets is chance. Plank relights once a tick and its cut is not.
///
/// A packet goes into the chunk's last one only when both name a section, no layer and section
/// is in both, and nothing but light and connection noise arrived between them. The wire marks
/// no tick, so this is the stricter boundary: any block change, sound or menu packet ends
/// every group.
#[must_use]
pub fn folded_light(packets: &[Captured], from: usize) -> Vec<String> {
    let mut updates: Vec<LightUpdate> = Vec::new();
    let mut lines = Vec::new();
    // The updates from here on may still take more.
    let mut open = 0;
    for packet in packets.get(from..).unwrap_or_default() {
        if packet.state != State::Play || is_own_answer(packet) {
            continue;
        }
        match kind(packet.id) {
            Kind::Noise => {}
            Kind::Menus | Kind::Blocks => open = updates.len(),
            Kind::Light => match decoded::<LightUpdate>(&packet.body) {
                Err(e) => lines.push(format!("light {e}")),
                Ok(update) => {
                    let last = updates
                        .iter_mut()
                        .skip(open)
                        .rfind(|e| e.x == update.x && e.z == update.z);
                    match last {
                        Some(last)
                            if names_any(&last.light)
                                && names_any(&update.light)
                                && apart(&last.light, &update.light) =>
                        {
                            add_light(&mut last.light, &update.light);
                        }
                        _ => updates.push(update),
                    }
                }
            },
        }
    }
    lines.extend(updates.iter().map(light_text));
    lines.sort();
    lines
}

/// What a light row's Paper side reads as in the comparison (both sides' [`StepView::light`]
/// joined the same way): the packets as they came, unless they differ from Plank's and Paper's
/// [`folded_light`] is exactly Plank's. Plank's side is never folded.
#[must_use]
pub fn light_as_compared<'a>(paper: &'a str, paper_folded: &'a str, plank: &str) -> &'a str {
    if paper != plank && paper_folded == plank {
        paper_folded
    } else {
        paper
    }
}

fn stack_text(stack: &plank_protocol::types::EncodedStack) -> String {
    match stacks::decode_stack(stack) {
        Ok(s) if s.is_empty() => "-".to_owned(),
        Ok(s) => format!("{s:?}"),
        Err(e) => format!("<{e}>"),
    }
}

fn menu_line(packet: &Captured, labels: &mut Labels<'_>, state_ids: &mut StateIds) -> String {
    let body = packet.body.as_slice();
    let name = packet.name().trim_start_matches("minecraft:");
    match packet.id {
        cb::OPEN_SCREEN => match decoded::<OpenScreen>(body) {
            Ok(o) => {
                state_ids.follow(packet);
                format!(
                    "open_screen window {} type {} title {:?}",
                    o.container_id.0, o.menu_type.0, o.title
                )
            }
            Err(e) => e,
        },
        cb::CONTAINER_SET_CONTENT => match stacks::decode_container_set_content(body) {
            Ok(c) => {
                let items: Vec<String> = c
                    .items
                    .iter()
                    .enumerate()
                    .filter(|(_, s)| !s.is_empty())
                    .map(|(i, s)| format!("{i}={}", stack_text(s)))
                    .collect();
                format!(
                    "content window {} stateId {} slots {} [{}] carried {}",
                    c.container_id.0,
                    state_ids.shown(c.container_id.0, c.state_id.0, packet),
                    c.items.len(),
                    items.join(", "),
                    stack_text(&c.carried)
                )
            }
            Err(e) => format!("content <{e}>"),
        },
        cb::CONTAINER_SET_SLOT => match stacks::decode_container_set_slot(body) {
            Ok(s) => format!(
                "slot window {} stateId {} slot {} {}",
                s.container_id.0,
                state_ids.shown(s.container_id.0, s.state_id.0, packet),
                s.slot,
                stack_text(&s.stack)
            ),
            Err(e) => format!("slot <{e}>"),
        },
        cb::CONTAINER_SET_DATA => match decoded::<ContainerSetData>(body) {
            Ok(d) => format!("data window {} {}={}", d.container_id.0, d.id, d.value),
            Err(e) => e,
        },
        cb::SET_CURSOR_ITEM => match stacks::decode_set_cursor_item(body) {
            Ok(s) => format!("cursor {}", stack_text(&s.stack)),
            Err(e) => format!("cursor <{e}>"),
        },
        cb::SET_PLAYER_INVENTORY => match stacks::decode_set_player_inventory(body) {
            Ok(s) => format!("inventory {} {}", s.slot.0, stack_text(&s.stack)),
            Err(e) => format!("inventory <{e}>"),
        },
        cb::SET_EQUIPMENT => match stacks::decode_set_equipment(body) {
            Ok(s) => format!(
                "equipment {} {}",
                labels.label(s.entity_id.0),
                s.entries
                    .iter()
                    .map(|e| format!("slot {} {}", e.slot, stack_text(&e.stack)))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            Err(e) => format!("equipment <{e}>"),
        },
        _ => {
            let mut text = name.to_owned();
            if packet.id == cb::CONTAINER_CLOSE || packet.id == cb::SET_HELD_SLOT {
                let _ = write!(text, " {}", hex(body));
            }
            text
        }
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().fold(String::new(), |mut out, b| {
        let _ = write!(out, "{b:02x}");
        out
    })
}

fn entity_value(value: &EntityDataValue) -> String {
    match value {
        EntityDataValue::ItemStack(stack) => stack_text(stack),
        EntityDataValue::BlockState(state) => state_name(*state),
        other => format!("{other:?}"),
    }
}

/// `(long) Math.floor(v)` (entity coordinates are small; `as` saturates like Java).
#[allow(clippy::cast_possible_truncation)]
fn floor(v: f64) -> i64 {
    v.floor() as i64
}

/// Whether a packet is about an entity (the entity half of the `blocks` list).
fn is_entity_packet(id: i32) -> bool {
    matches!(
        id,
        cb::SWING_ANIMATION
            | cb::ANIMATE
            | cb::ADD_ENTITY
            | cb::SET_ENTITY_DATA
            | cb::REMOVE_ENTITIES
            | cb::TAKE_ITEM_ENTITY
            | cb::ENTITY_EVENT
    )
}

/// One entity packet of the `blocks` list (`None`: left out).
fn entity_line(packet: &Captured, labels: &mut Labels<'_>) -> Option<String> {
    let body = packet.body.as_slice();
    let line = match packet.id {
        cb::SWING_ANIMATION => match decoded::<SwingAnimation>(body) {
            Ok(s) => format!(
                "swing {} hand {} type {} duration {}",
                labels.label(s.entity_id.0),
                s.hand.0,
                s.kind.0,
                s.duration.0
            ),
            Err(e) => e,
        },
        cb::ANIMATE => match decoded::<Animate>(body) {
            Ok(a) => format!("animate {} {}", labels.label(a.entity_id.0), a.action),
            Err(e) => e,
        },
        cb::ADD_ENTITY => match decoded::<AddEntity>(body) {
            Ok(a) => {
                let kind = entry("minecraft:entity_type", a.entity_type.0);
                format!(
                    "add_entity {} {kind} at ({}, {}, {}) data {}{}",
                    labels.label(a.entity_id.0),
                    floor(a.x),
                    floor(a.y),
                    floor(a.z),
                    a.data.0,
                    spawn_rotation(&kind, &a)
                )
            }
            Err(e) => e,
        },
        cb::SET_ENTITY_DATA => match decoded::<SetEntityData>(body) {
            Ok(d) if labels.is_player(d.entity_id.0) => return None,
            Ok(d) => format!(
                "entity_data {} {{{}}}",
                labels.label(d.entity_id.0),
                d.items
                    .iter()
                    .map(|i| format!("{}: {}", i.index, entity_value(&i.value)))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            Err(e) => e,
        },
        cb::REMOVE_ENTITIES => match decoded::<RemoveEntities>(body) {
            Ok(r) => {
                let mut names: Vec<String> =
                    r.entity_ids.iter().map(|id| labels.label(id.0)).collect();
                names.sort();
                format!("remove [{}]", names.join(", "))
            }
            Err(e) => e,
        },
        cb::TAKE_ITEM_ENTITY => match decoded::<TakeItemEntity>(body) {
            Ok(t) => format!(
                "take {} by {} x{}",
                labels.label(t.item_id.0),
                labels.label(t.player_id.0),
                t.amount.0
            ),
            Err(e) => e,
        },
        cb::ENTITY_EVENT => match decoded::<plank_protocol::packets::play::EntityEvent>(body) {
            // Operator levels (24..=28) come with the set-up's permission changes.
            Ok(e) if labels.is_player(e.entity_id) && (24..=28).contains(&e.event) => {
                return None;
            }
            Ok(e) => format!("entity_event {} {}", labels.label(e.entity_id), e.event),
            Err(e) => e,
        },
        _ => packet.name().trim_start_matches("minecraft:").to_owned(),
    };
    Some(line)
}

/// A `section_blocks_update` with its changes sorted by position (a hash order in Paper).
fn section_line(body: &[u8]) -> String {
    match decoded::<SectionBlocksUpdate>(body) {
        Ok(u) => {
            let mut changes: Vec<(BlockPos, i32)> = u
                .changes
                .iter()
                .map(|c| {
                    (
                        BlockPos::new(
                            (u.section.x << 4) + i32::from(c.x),
                            (u.section.y << 4) + i32::from(c.y),
                            (u.section.z << 4) + i32::from(c.z),
                        ),
                        c.state,
                    )
                })
                .collect();
            changes.sort_unstable_by_key(|(p, s)| (p.x, p.y, p.z, *s));
            format!(
                "section_update [{}]",
                changes
                    .iter()
                    .map(|(p, s)| format!("{} {}", pos_text(*p), state_name(*s)))
                    .collect::<Vec<_>>()
                    .join("; ")
            )
        }
        Err(e) => e,
    }
}

/// A `sound` without its seed; a random pitch ([`random_pitch`]) in tenths, rounded down.
fn sound_line(body: &[u8]) -> String {
    match decoded::<Sound>(body) {
        Ok(s) => {
            let sound = match &s.sound {
                SoundEventRef::Registry(id) => entry("minecraft:sound_event", *id),
                SoundEventRef::Direct { location, .. } => location.to_string(),
            };
            let pitch = if random_pitch(&sound, s.source.0 == 4, s.volume, s.pitch) {
                // The nudge is for a tenth that no `f32` holds (0.9 reads 0.89999998); any
                // wider and a draw just under 1 would leave its range as 1.0.
                format!("{:.1}", (f64::from(s.pitch) * 10.0 + 1e-6).floor() / 10.0)
            } else {
                // The shortest form that gives the exact value back (`1.0`, `0.8`).
                format!("{:?}", s.pitch)
            };
            format!(
                "sound {sound} source {} at ({}, {}, {}) volume {} pitch {pitch}",
                s.source.0,
                f64::from(s.x) / 8.0,
                f64::from(s.y) / 8.0,
                f64::from(s.z) / 8.0,
                s.volume
            )
        }
        Err(e) => e,
    }
}

/// The identity of a silverfish ambient sound line: the sound, its source and its position,
/// without the random volume and pitch (`None` for any other line).
fn silverfish_ambient_identity(line: &str) -> Option<&str> {
    line.strip_prefix("sound entity.silverfish.ambient ")?
        .split_once(" volume ")
        .map(|(identity, _)| identity)
}

/// Drops the ambient sound line of a freed silverfish from both sides of a row.
///
/// `Mob.baseTick` plays a mob's ambient sound on a random roll: every tick a living mob draws
/// `nextInt(1000)` from its own random source and compares it with `ambientSoundTime`, which
/// counts up after the compare; on a hit it resets the timer to minus the ambient interval and
/// plays the sound. A silverfish keeps the default interval of 80 ticks (it overrides nothing),
/// and its random source is seeded uniquely per entity and consumed by every other random
/// decision the mob makes, so the first roll that hits lands on a different tick on Paper and
/// on Plank: whether the sound is heard inside a scripted step is a coin flip, not a behaviour
/// difference. Both official trees keep this logic (Paper patches neither the roll nor the
/// silverfish's interval), and the voice pitch is a second random draw on top.
///
/// Only that line is dropped. When both servers played it, the fields that are not random
/// (the sound, its source and its position) still have to agree; otherwise the row is left
/// unchanged and compares as before. Every other line stays.
pub fn without_silverfish_ambient(paper: &str, plank: &str) -> (String, String) {
    fn lines(value: &str) -> Vec<String> {
        value.split(" | ").map(str::to_owned).collect()
    }
    fn identities(lines: &[String]) -> Vec<String> {
        lines
            .iter()
            .filter_map(|line| silverfish_ambient_identity(line))
            .map(str::to_owned)
            .collect()
    }
    let mut paper_lines = lines(paper);
    let mut plank_lines = lines(plank);
    let (a, b) = (identities(&paper_lines), identities(&plank_lines));
    if !a.is_empty() && !b.is_empty() && a != b {
        return (paper.to_owned(), plank.to_owned());
    }
    paper_lines.retain(|line| silverfish_ambient_identity(line).is_none());
    plank_lines.retain(|line| silverfish_ambient_identity(line).is_none());
    (paper_lines.join(" | "), plank_lines.join(" | "))
}

fn block_line(packet: &Captured, labels: &mut Labels<'_>, seen: &mut Seen) -> Option<String> {
    let body = packet.body.as_slice();
    let line = match packet.id {
        cb::BLOCK_UPDATE => match decoded::<BlockUpdate>(body) {
            Ok(u) => format!("block_update {} {}", pos_text(u.pos), state_name(u.state.0)),
            Err(e) => e,
        },
        cb::SECTION_BLOCKS_UPDATE => section_line(body),
        cb::BLOCK_CHANGED_ACK => match decoded::<BlockChangedAck>(body) {
            Ok(a) => format!("ack {}", a.sequence.0),
            Err(e) => e,
        },
        cb::BLOCK_DESTRUCTION => match decoded::<BlockDestruction>(body) {
            // Stages follow the wall clock (one more or less per step depending on when the
            // ticks fall): only the first stage of an overlay and its removal are listed.
            Ok(d) => {
                let key = (d.entity_id.0, (d.pos.x, d.pos.y, d.pos.z));
                let who = labels.label(d.entity_id.0);
                if d.progress == u8::MAX {
                    seen.cracks.remove(&key);
                    format!("destruction {who} {} cleared", pos_text(d.pos))
                } else if seen.cracks.insert(key) {
                    format!(
                        "destruction {who} {} from stage {}",
                        pos_text(d.pos),
                        d.progress
                    )
                } else {
                    return None;
                }
            }
            Err(e) => e,
        },
        cb::LEVEL_EVENT => match decoded::<LevelEvent>(body) {
            Ok(e) if matches!(e.event, 2019 | 2020) => {
                if !seen.dug.insert((e.pos.x, e.pos.y, e.pos.z)) {
                    return None;
                }
                format!("dig_particles {} face {}", pos_text(e.pos), e.data)
            }
            Ok(e) => {
                let data = if e.event == 2001 {
                    state_name(e.data)
                } else {
                    e.data.to_string()
                };
                format!(
                    "level_event {} {} {data}{}",
                    e.event,
                    pos_text(e.pos),
                    if e.global { " global" } else { "" }
                )
            }
            Err(e) => e,
        },
        cb::SOUND => sound_line(body),
        cb::BLOCK_ENTITY_DATA => match decoded::<BlockEntityData>(body) {
            Ok(b) => format!(
                "block_entity {} {} {}",
                pos_text(b.pos),
                entry("minecraft:block_entity_type", b.kind.0),
                b.data.0.as_ref().map_or_else(|| "-".to_owned(), canon)
            ),
            Err(e) => e,
        },
        cb::BLOCK_EVENT => match decoded::<BlockEvent>(body) {
            Ok(b) => format!(
                "block_event {} {} {} {}",
                pos_text(b.pos),
                b.b0,
                b.b1,
                usize::try_from(b.block.0)
                    .ok()
                    .and_then(|i| plank_data::blocks::BLOCKS.get(i))
                    .map_or_else(
                        || format!("#{}", b.block.0),
                        |block| block.name.trim_start_matches("minecraft:").to_owned()
                    )
            ),
            Err(e) => e,
        },
        cb::OPEN_SIGN_EDITOR => match decoded::<OpenSignEditor>(body) {
            Ok(o) => format!("sign_editor {} {:?}", pos_text(o.pos), o.side),
            Err(e) => e,
        },
        cb::SYSTEM_CHAT => match SystemMessage::from_body(body) {
            // Operator broadcasts of the RCON set-up commands.
            Ok(m) if m.translate_key() == Some("chat.type.admin") => return None,
            Ok(m) => format!(
                "system{} {}",
                if m.overlay { "(overlay)" } else { "" },
                canon(&m.component)
            ),
            Err(e) => format!("system <{e}>"),
        },
        _ => packet.name().trim_start_matches("minecraft:").to_owned(),
    };
    Some(line)
}

/// Whether the first `light_update` of `packets` arrived before the first block update
/// (`block_update` or `section_blocks_update`); `None` when either is missing.
pub fn light_before_blocks(packets: &[Captured]) -> Option<bool> {
    let first = |ids: &[i32]| {
        packets
            .iter()
            .position(|p| p.state == State::Play && ids.contains(&p.id))
    };
    let light = first(&[cb::LIGHT_UPDATE])?;
    let blocks = first(&[cb::BLOCK_UPDATE, cb::SECTION_BLOCKS_UPDATE])?;
    Some(light < blocks)
}

/// The chunks a client holds after `trace`: every `level_chunk_with_light` minus the ones a
/// later `forget_level_chunk` dropped.
pub fn current_chunks(trace: &JoinTrace) -> BTreeSet<(i32, i32)> {
    let mut chunks = BTreeSet::new();
    for packet in trace.in_state(State::Play) {
        match packet.id {
            cb::LEVEL_CHUNK_WITH_LIGHT => {
                let x = packet.body.get(0..4).and_then(|b| b.try_into().ok());
                let z = packet.body.get(4..8).and_then(|b| b.try_into().ok());
                if let (Some(x), Some(z)) = (x, z) {
                    chunks.insert((i32::from_be_bytes(x), i32::from_be_bytes(z)));
                }
            }
            cb::FORGET_LEVEL_CHUNK => {
                // `ChunkPos.pack`: x in the low 32 bits, z in the high 32 bits.
                if let Some(bytes) = packet.body.get(0..8).and_then(|b| b.try_into().ok()) {
                    let packed = i64::from_be_bytes(bytes);
                    #[allow(clippy::cast_possible_truncation)]
                    let (x, z) = (packed as i32, (packed >> 32) as i32);
                    chunks.remove(&(x, z));
                }
            }
            _ => {}
        }
    }
    chunks
}

/// The chunks of `chunks` with at least one of their eight neighbours missing: the border of
/// the view, where `light_update` is sent (the client relights interior chunks itself).
pub fn border_chunks(chunks: &BTreeSet<(i32, i32)>) -> BTreeSet<(i32, i32)> {
    chunks
        .iter()
        .copied()
        .filter(|&(x, z)| (-1..=1).any(|dx| (-1..=1).any(|dz| !chunks.contains(&(x + dx, z + dz)))))
        .collect()
}

/// The section index of block `y` in an overworld chunk packet (`-64` is section 0).
fn section_index(y: i32) -> Option<usize> {
    usize::try_from((y + 64) >> 4).ok()
}

/// The index of a block inside its section (`y << 8 | z << 4 | x`).
fn block_index(pos: BlockPos) -> usize {
    // Masked to 0..=15 each.
    #[allow(clippy::cast_sign_loss)]
    let (x, y, z) = (
        (pos.x & 15) as usize,
        (pos.y & 15) as usize,
        (pos.z & 15) as usize,
    );
    y << 8 | z << 4 | x
}

/// The state id at `pos` in a chunk packet (`None` outside the chunk or the world).
pub fn block_at(chunk: &ChunkView, pos: BlockPos) -> Option<u32> {
    if pos.x >> 4 != chunk.x || pos.z >> 4 != chunk.z {
        return None;
    }
    let section = chunk.sections.get(section_index(pos.y)?)?;
    section.blocks.get(block_index(pos)).copied()
}

/// The sky (`sky`) or block light at `pos` from a chunk's light data, as the client would read
/// it: the array of the light section when sent, 0 when the section is flagged empty, `None`
/// when the packet says nothing about that section.
pub fn light_at(light: &LightData, pos: BlockPos, sky: bool) -> Option<u8> {
    // Light section 0 is the one below the world.
    let section = section_index(pos.y)? + 1;
    let (mask, empty, arrays) = if sky {
        (&light.sky_mask, &light.empty_sky_mask, &light.sky_light)
    } else {
        (
            &light.block_mask,
            &light.empty_block_mask,
            &light.block_light,
        )
    };
    if !mask.get(section) {
        return empty.get(section).then_some(0);
    }
    let array = (0..section).filter(|&i| mask.get(i)).count();
    let nibbles = &arrays.get(array)?.0;
    let index = block_index(pos);
    let byte = nibbles.get(index >> 1)?;
    Some(if index & 1 == 0 { byte & 15 } else { byte >> 4 })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use plank_protocol::Encode;
    use plank_protocol::packets::play::SectionBlockChange;
    use plank_types::SectionPos;

    fn captured<P: Encode>(id: i32, packet: &P) -> Captured {
        let mut body = Vec::new();
        packet.encode(&mut body).unwrap();
        Captured {
            state: State::Play,
            id,
            body,
            version: plank_data::GameVersion::V26_3,
        }
    }

    fn stone() -> i32 {
        i32::from(plank_data::blocks::default_state("minecraft:stone").unwrap())
    }

    #[test]
    fn states_are_named_with_their_properties() {
        assert_eq!(state_name(0), "air");
        assert_eq!(state_name(stone()), "stone");
        let slab = plank_data::blocks::block("minecraft:oak_slab").unwrap();
        let top = slab
            .state_with(&[("type", "top"), ("waterlogged", "false")])
            .unwrap();
        assert_eq!(
            state_name(i32::from(top)),
            "oak_slab[type=top,waterlogged=false]"
        );
        assert_eq!(state_name(-1), "#-1");
        assert_eq!(state_name(1_000_000), "#1000000");
    }

    #[test]
    fn entities_are_labelled_and_section_updates_sorted() {
        let players = BTreeMap::from([(7, "Alpha".to_owned())]);
        let packets = [
            captured(
                cb::SECTION_BLOCKS_UPDATE,
                &SectionBlocksUpdate {
                    section: SectionPos { x: 0, y: -4, z: 0 },
                    changes: vec![
                        SectionBlockChange {
                            x: 1,
                            y: 5,
                            z: 2,
                            state: 0,
                        },
                        SectionBlockChange {
                            x: 1,
                            y: 4,
                            z: 2,
                            state: 0,
                        },
                    ],
                },
            ),
            captured(
                cb::BLOCK_DESTRUCTION,
                &BlockDestruction {
                    entity_id: VarInt(7),
                    pos: BlockPos::new(1, -60, 2),
                    progress: 3,
                },
            ),
            captured(
                cb::REMOVE_ENTITIES,
                &RemoveEntities {
                    entity_ids: vec![VarInt(90), VarInt(40)],
                },
            ),
            captured(
                cb::BLOCK_CHANGED_ACK,
                &BlockChangedAck {
                    sequence: VarInt(4),
                },
            ),
        ];
        let view = step_view(&packets, 0, &players);
        assert_eq!(
            view.blocks,
            [
                "section_update [(1, -60, 2) air; (1, -59, 2) air]",
                "destruction Alpha (1, -60, 2) from stage 3",
                "remove [e1, e2]",
                "ack 4",
            ]
        );
        assert!(view.menus.is_empty() && view.light.is_empty());
    }

    #[test]
    fn digging_particles_collapse_per_block() {
        let event = |event, x| {
            captured(
                cb::LEVEL_EVENT,
                &LevelEvent {
                    event,
                    pos: BlockPos::new(x, -60, 3),
                    data: 2,
                    global: false,
                },
            )
        };
        let packets = [
            event(2019, 0),
            event(2020, 0),
            event(2019, 1),
            event(2019, 0),
        ];
        let view = step_view(&packets, 0, &BTreeMap::new());
        assert_eq!(
            view.blocks,
            [
                "dig_particles (0, -60, 3) face 2",
                "dig_particles (1, -60, 3) face 2"
            ]
        );
    }

    #[test]
    fn noise_is_dropped_and_light_is_kept_apart() {
        let mut sky_mask = BitSet::new();
        sky_mask.set(5);
        let light = LightUpdate {
            x: VarInt(5),
            z: VarInt(0),
            light: LightData {
                sky_mask,
                block_mask: BitSet::new(),
                empty_sky_mask: BitSet::new(),
                empty_block_mask: BitSet::new(),
                sky_light: vec![ByteArray(vec![0xFF; 2048])],
                block_light: Vec::new(),
            },
        };
        let packets = [
            Captured {
                state: State::Play,
                id: cb::KEEP_ALIVE,
                body: vec![0; 8],
                version: plank_data::GameVersion::V26_3,
            },
            captured(cb::LIGHT_UPDATE, &light),
            captured(
                cb::BLOCK_UPDATE,
                &BlockUpdate {
                    pos: BlockPos::new(88, -60, 8),
                    state: VarInt(stone()),
                },
            ),
        ];
        let view = step_view(&packets, 0, &BTreeMap::new());
        assert_eq!(view.blocks, ["block_update (88, -60, 8) stone"]);
        assert_eq!(view.light.len(), 1);
        assert!(
            view.light[0].starts_with("light (5, 0) sky[5] block[] empty_sky[] empty_block[] #"),
            "{}",
            view.light[0]
        );
        assert_eq!(light_before_blocks(&packets), Some(true));
        assert_eq!(light_before_blocks(&packets[2..]), None);
    }

    /// A `light_update` of chunk (5, 0) naming these sections.
    fn cut(sky: &[usize], block: &[usize]) -> Captured {
        let mask = |set: &[usize]| {
            let mut mask = BitSet::new();
            for &i in set {
                mask.set(i);
            }
            mask
        };
        let arrays = |set: &[usize]| {
            set.iter()
                .map(|&i| ByteArray(vec![u8::try_from(i).unwrap(); 2048]))
                .collect()
        };
        let update = LightUpdate {
            x: VarInt(5),
            z: VarInt(0),
            light: LightData {
                sky_mask: mask(sky),
                block_mask: mask(block),
                empty_sky_mask: BitSet::new(),
                empty_block_mask: BitSet::new(),
                sky_light: arrays(sky),
                block_light: arrays(block),
            },
        };
        captured(cb::LIGHT_UPDATE, &update)
    }

    /// Whether a light row of these packets passes the comparison.
    fn light_passes(paper: &[Captured], plank: &[Captured]) -> bool {
        let row = |packets: &[Captured]| step_view(packets, 0, &BTreeMap::new()).light.join(" | ");
        let folded = folded_light(paper, 0).join(" | ");
        light_as_compared(&row(paper), &folded, &row(plank)) == row(plank)
    }

    #[test]
    fn an_extra_empty_light_packet_shows() {
        let whole = cut(&[1], &[1, 2]);
        let empty = cut(&[], &[]);
        assert!(!light_passes(
            std::slice::from_ref(&whole),
            &[whole.clone(), empty.clone()]
        ));
        assert!(!light_passes(&[whole.clone(), empty], &[whole]));
    }

    #[test]
    fn plank_cutting_light_that_paper_sends_whole_shows() {
        let halves = [cut(&[1], &[]), cut(&[], &[1, 2])];
        assert!(!light_passes(&[cut(&[1], &[1, 2])], &halves));
    }

    #[test]
    fn papers_light_on_two_sides_of_a_block_update_stays_apart() {
        let block = captured(
            cb::BLOCK_UPDATE,
            &BlockUpdate {
                pos: BlockPos::new(88, -60, 8),
                state: VarInt(0),
            },
        );
        let paper = [cut(&[1], &[]), block, cut(&[], &[1, 2])];
        assert!(!light_passes(&paper, &[cut(&[1], &[1, 2])]));
    }

    #[test]
    fn papers_cut_light_passes_against_planks_whole() {
        let paper = [cut(&[1], &[]), cut(&[], &[1, 2])];
        assert!(light_passes(&paper, &[cut(&[1], &[1, 2])]));
        // A section sent twice stays two packets, and a lost section shows.
        assert!(!light_passes(
            &[cut(&[1], &[1]), cut(&[1], &[2])],
            &[cut(&[1], &[1, 2])]
        ));
        assert!(!light_passes(&[cut(&[1], &[1])], &[cut(&[1], &[1, 2])]));
    }

    #[test]
    fn light_both_sides_cut_alike_passes() {
        let halves = [cut(&[1], &[]), cut(&[], &[1, 2])];
        assert!(light_passes(&halves, &halves));
    }

    #[test]
    fn only_the_scripts_own_query_answer_is_left_out() {
        let answer = |id: i32| {
            let mut body = Vec::new();
            VarInt(id).encode(&mut body).unwrap();
            Captured {
                body,
                ..captured(cb::TAG_QUERY, &VarInt(0))
            }
        };
        let lines = |id| step_view(&[answer(id)], 0, &BTreeMap::new()).blocks;
        assert!(lines(OWN_QUERY_IDS + 1).is_empty());
        assert_eq!(lines(1), ["tag_query"]);
    }

    #[test]
    fn light_values_follow_the_masks() {
        let mut block_mask = BitSet::new();
        block_mask.set(2);
        let mut empty_block_mask = BitSet::new();
        empty_block_mask.set(1);
        let mut array = vec![0u8; 2048];
        // (1, -60, 2): section 0 (light section 1)... use y = -48 (section 1, light section 2),
        // local y 0: index 0 << 8 | 2 << 4 | 1 = 33, the high nibble of byte 16.
        array[16] = 0xE0;
        let light = LightData {
            sky_mask: BitSet::new(),
            block_mask,
            empty_sky_mask: BitSet::new(),
            empty_block_mask,
            sky_light: Vec::new(),
            block_light: vec![ByteArray(array)],
        };
        assert_eq!(light_at(&light, BlockPos::new(1, -48, 2), false), Some(14));
        assert_eq!(light_at(&light, BlockPos::new(0, -48, 2), false), Some(0));
        assert_eq!(light_at(&light, BlockPos::new(1, -60, 2), false), Some(0));
        assert_eq!(light_at(&light, BlockPos::new(1, 0, 2), false), None);
        assert_eq!(light_at(&light, BlockPos::new(1, -48, 2), true), None);
    }

    #[test]
    fn chunks_on_the_border_of_a_view() {
        let chunks: BTreeSet<(i32, i32)> = (-2..=2)
            .flat_map(|x| (-2..=2).map(move |z| (x, z)))
            .collect();
        let border = border_chunks(&chunks);
        assert_eq!(border.len(), 16);
        assert!(!border.contains(&(1, 1)) && border.contains(&(2, 0)));
    }

    #[test]
    fn forgotten_chunks_leave_the_current_set() {
        let chunk = |x: i32, z: i32| {
            let mut body = x.to_be_bytes().to_vec();
            body.extend_from_slice(&z.to_be_bytes());
            Captured {
                state: State::Play,
                id: cb::LEVEL_CHUNK_WITH_LIGHT,
                body,
                version: plank_data::GameVersion::V26_3,
            }
        };
        let forget = |x: i32, z: i32| {
            let packed = (i64::from(x) & 0xFFFF_FFFF) | (i64::from(z) << 32);
            Captured {
                state: State::Play,
                id: cb::FORGET_LEVEL_CHUNK,
                body: packed.to_be_bytes().to_vec(),
                version: plank_data::GameVersion::V26_3,
            }
        };
        let trace = JoinTrace {
            packets: vec![chunk(0, 0), chunk(-1, 3), forget(-1, 3), chunk(2, -5)],
            ..JoinTrace::default()
        };
        assert_eq!(current_chunks(&trace), BTreeSet::from([(0, 0), (2, -5)]));
    }

    #[test]
    fn crack_stages_collapse_and_chunks_are_ordered() {
        let players = BTreeMap::from([(7, "Alpha".to_owned())]);
        let stage = |progress| {
            captured(
                cb::BLOCK_DESTRUCTION,
                &BlockDestruction {
                    entity_id: VarInt(7),
                    pos: BlockPos::new(1, -60, 2),
                    progress,
                },
            )
        };
        let update = |x| {
            captured(
                cb::BLOCK_UPDATE,
                &BlockUpdate {
                    pos: BlockPos::new(x, -60, 2),
                    state: VarInt(0),
                },
            )
        };
        let packets = [
            stage(0),
            stage(1),
            stage(2),
            stage(u8::MAX),
            stage(4),
            update(0),
            update(-1),
            update(1),
        ];
        let view = step_view(&packets, 0, &players);
        assert_eq!(
            view.blocks,
            [
                "destruction Alpha (1, -60, 2) from stage 0",
                "destruction Alpha (1, -60, 2) cleared",
                "destruction Alpha (1, -60, 2) from stage 4",
                "block_update (-1, -60, 2) air",
                "block_update (0, -60, 2) air",
                "block_update (1, -60, 2) air",
            ]
        );
    }

    #[test]
    fn menu_state_ids_are_increments_within_a_step() {
        // `container_set_slot` window 0, state id `state`, slot 36, empty.
        let slot = |state: u8| Captured {
            state: State::Play,
            id: cb::CONTAINER_SET_SLOT,
            body: vec![0, state, 0, 36, 0],
            version: plank_data::GameVersion::V26_3,
        };
        let packets = [slot(5), slot(6), slot(8)];
        let view = step_view(&packets, 1, &BTreeMap::new());
        assert_eq!(
            view.menus,
            [
                "slot window 0 stateId +1 slot 36 -",
                "slot window 0 stateId +2 slot 36 -"
            ]
        );
        // Nothing seen before the step: the value as is.
        let view = step_view(&packets[1..], 0, &BTreeMap::new());
        assert_eq!(view.menus[0], "slot window 0 stateId 6 slot 36 -");
    }

    #[test]
    fn canonical_nbt_sorts_keys_and_unwraps_text() {
        let mut compound = plank_nbt::Compound::new();
        compound.insert("b", Tag::Int(1));
        compound.insert("a", Tag::String("x".to_owned()));
        assert_eq!(canon(&Tag::Compound(compound)), r#"{a: "x", b: 1}"#);
        let mut text = plank_nbt::Compound::new();
        text.insert("text", Tag::String("Hello".to_owned()));
        assert_eq!(canon(&Tag::Compound(text)), r#""Hello""#);
    }

    #[test]
    fn a_fixed_sound_pitch_is_exact() {
        let line = |name: &str, pitch: f32| {
            let sound = plank_protocol::packets::play::Sound {
                sound: SoundEventRef::Direct {
                    location: name.parse().unwrap(),
                    fixed_range: None,
                },
                source: VarInt(4),
                x: 0,
                y: 0,
                z: 0,
                volume: 1.0,
                pitch,
                seed: 1,
            };
            step_view(&[captured(cb::SOUND, &sound)], 0, &BTreeMap::new()).blocks[0].clone()
        };
        assert!(line("minecraft:block.lever.click", 0.55).ends_with("pitch 0.55"));
        assert!(line("minecraft:block.lever.click", 1.0).ends_with("pitch 1.0"));
        assert!(line("minecraft:block.piston.extend", 0.62).ends_with("pitch 0.6"));
        // A drawn pitch of the range [0.9, 1.0) reads 0.9 at both of its ends.
        assert!(line("minecraft:block.chest.open", 0.9).ends_with("pitch 0.9"));
        assert!(line("minecraft:block.chest.open", 0.999_95).ends_with("pitch 0.9"));
    }

    #[test]
    fn only_the_silverfish_ambient_sound_is_ignored() {
        let played = "ack 37 | sound entity.silverfish.ambient source 5 at (7.375, -60, 5.5) \
                      volume 1 pitch 0.9 | ack 38";
        let silent = "ack 37 | ack 38";
        // Paper played it and Plank did not: both sides match afterwards.
        assert_eq!(
            without_silverfish_ambient(played, silent),
            (silent.to_owned(), silent.to_owned())
        );
        // Both played it at the same place and source, with the random pitch drawn differently.
        let again = "ack 37 | sound entity.silverfish.ambient source 5 at (7.375, -60, 5.5) \
                     volume 1 pitch 1.0 | ack 38";
        assert_eq!(
            without_silverfish_ambient(played, again),
            (silent.to_owned(), silent.to_owned())
        );
        // A different position or source is a real difference and stays.
        let elsewhere = "ack 37 | sound entity.silverfish.ambient source 5 at (6.5, -60, 5.5) \
                         volume 1 pitch 0.9 | ack 38";
        assert_eq!(
            without_silverfish_ambient(played, elsewhere),
            (played.to_owned(), elsewhere.to_owned())
        );
        let other_source = played.replace("source 5", "source 4");
        assert_eq!(
            without_silverfish_ambient(played, &other_source),
            (played.to_owned(), other_source)
        );
        // Another sound (the silverfish's hurt sound) is compared.
        let hurt = "ack 37 | sound entity.silverfish.hurt source 5 at (7.375, -60, 5.5) \
                    volume 1 pitch 0.9 | ack 38";
        assert_eq!(
            without_silverfish_ambient(hurt, silent),
            (hurt.to_owned(), silent.to_owned())
        );
    }
}
