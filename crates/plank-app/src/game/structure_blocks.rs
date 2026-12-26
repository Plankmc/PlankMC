//! Structure blocks on the application side: the `set_structure_block` packet
//! (`ServerGamePacketListenerImpl.handleSetStructureBlock`), the template store (the
//! `StructureTemplateManager` cache: a template saved or loaded this session, then the
//! world's own `generated` folder, then the game's jar templates), and the save, load and
//! scan actions (`StructureBlockEntity.saveStructure`, `placeStructureIfSameSize` and
//! `detectSize`).
//!
//! Saving a template area fills its file NBT (`StructureTemplate.fillFromWorld` and
//! `save`): the blocks in vanilla's placement order (full blocks, then the others, then
//! the ones with block entity NBT, each by y, x, z) against one palette, the entities in
//! the area unless they are ignored, the size and the running version's data version.
//! `structure_void` blocks never enter a template. Loading places the template with the
//! block's mirror, rotation, entity switch, strictness, integrity and seed (the packet
//! and the fields already clamp the integrity; the rot processor draws from the seed).

use plank_game::blocks::structure_block::{
    Fields, Mirror, Mode, Rotation, fields, is_structure_block, with_fields,
};
use plank_game::entity::static_entity::StaticKind;
use plank_game::entity::{Entity, EntityKind};
use plank_game::world::BlockWorld;
use plank_nbt::{Compound, Tag};
use plank_protocol::packets::play::{
    SetStructureBlock, StructureMirror, StructureModeKind, StructureRotation, StructureUpdateType,
    SystemChat,
};
use plank_types::BlockPos;
use plank_types::text::TranslationArg;

use super::ServerState;
use super::commands::builtin::place::{CommandLevel, spawn_entities};
use crate::game::ConnectionId;

/// A template the manager has resolved: its size, its author, and where it came from. The
/// author is the in-memory field (`StructureTemplate`'s, never written to the file): the
/// saver sets it, a template loaded from a folder or the jar keeps the default `?`.
#[derive(Debug, Clone)]
pub(crate) struct TemplateData {
    pub(crate) size: (i32, i32, i32),
    pub(crate) author: String,
    pub(crate) source: TemplateSource,
}

/// Where a template's blocks are read from.
#[derive(Debug, Clone)]
pub(crate) enum TemplateSource {
    /// The template file's NBT (saved this session, or read from the world's folder).
    Nbt(Compound),
    /// The game's own template of this id, placed through the generator port.
    Jar(String),
}

impl TemplateData {
    /// `new StructureTemplate()`: no blocks, zero size, author `?` (the `getOrCreate`
    /// entry a save fills).
    fn empty() -> Self {
        Self {
            size: (0, 0, 0),
            author: "?".to_owned(),
            source: TemplateSource::Nbt(empty_template_nbt()),
        }
    }
}

/// The file NBT of an empty template (`StructureTemplate.save` with no palettes).
fn empty_template_nbt() -> Compound {
    Compound::new()
        .with("blocks", Tag::List(Vec::new()))
        .with("palette", Tag::List(Vec::new()))
        .with("entities", Tag::List(Vec::new()))
        .with("size", int_list((0, 0, 0)))
        .with("DataVersion", Tag::Int(data_version()))
}

fn data_version() -> i32 {
    plank_data::game_data::current().data_version()
}

fn int_list(values: (i32, i32, i32)) -> Tag {
    Tag::List(vec![
        Tag::Int(values.0),
        Tag::Int(values.1),
        Tag::Int(values.2),
    ])
}

fn double_list(values: (f64, f64, f64)) -> Tag {
    Tag::List(vec![
        Tag::Double(values.0),
        Tag::Double(values.1),
        Tag::Double(values.2),
    ])
}

/// `Mirror` by its port code (1 left-right, 2 front-back).
fn mirror_code(mirror: Mirror) -> u8 {
    match mirror {
        Mirror::None => 0,
        Mirror::LeftRight => 1,
        Mirror::FrontBack => 2,
    }
}

/// `Rotation` by its port code (1 clockwise 90, 2 clockwise 180, 3 counterclockwise 90).
fn rotation_code(rotation: Rotation) -> u8 {
    match rotation {
        Rotation::None => 0,
        Rotation::Clockwise90 => 1,
        Rotation::Clockwise180 => 2,
        Rotation::Counterclockwise90 => 3,
    }
}

fn packet_mode(kind: StructureModeKind) -> Mode {
    match kind {
        StructureModeKind::Save => Mode::Save,
        StructureModeKind::Load => Mode::Load,
        StructureModeKind::Corner => Mode::Corner,
        StructureModeKind::Data => Mode::Data,
    }
}

fn packet_mirror(mirror: StructureMirror) -> Mirror {
    match mirror {
        StructureMirror::None => Mirror::None,
        StructureMirror::LeftRight => Mirror::LeftRight,
        StructureMirror::FrontBack => Mirror::FrontBack,
    }
}

fn packet_rotation(rotation: StructureRotation) -> Rotation {
    match rotation {
        StructureRotation::None => Rotation::None,
        StructureRotation::Clockwise90 => Rotation::Clockwise90,
        StructureRotation::Clockwise180 => Rotation::Clockwise180,
        StructureRotation::Counterclockwise90 => Rotation::Counterclockwise90,
    }
}

/// `handleSetStructureBlock`: a gamemaster (creative, op level 2) applies the screen's
/// fields to the block entity at the packet's position, performs the update, and is
/// answered with the official chat message; the block is then resent (`sendBlockUpdated`
/// with flags 3). Without the rights, or without a structure block entity there, nothing
/// happens.
pub(crate) fn set_structure_block(
    state: &mut ServerState,
    connection: ConnectionId,
    packet: &SetStructureBlock,
) {
    let Some(player) = state.players.get(&connection) else {
        return;
    };
    if !plank_game::interaction::rules::can_use_game_master_blocks(
        player.game_mode(),
        state.op_level(player.uuid()),
    ) {
        return;
    }
    let pos = packet.pos;
    let current = {
        let mut world = state.level_blocks();
        if fields(&world, pos).is_none() || !is_structure_block(world.state(pos)) {
            return;
        }
        // Every field is set, in vanilla's order (the mode first, which also rewrites
        // the block state).
        with_fields(&mut world, pos, |this| {
            this.mode = packet_mode(packet.mode);
            this.set_structure_name(&packet.name);
            this.pos = packet.offset;
            this.size = packet.size;
            this.mirror = packet_mirror(packet.mirror);
            this.rotation = packet_rotation(packet.rotation);
            this.metadata.clone_from(&packet.data);
            this.ignore_entities = packet.ignore_entities;
            this.strict = packet.strict;
            this.show_air = packet.show_air;
            this.show_bounding_box = packet.show_bounding_box;
            this.integrity = packet.integrity;
            this.seed = packet.seed;
        });
        let current = fields(&world, pos);
        // `sendBlockUpdated(pos, state, state, 3)`.
        world.block_changed(pos);
        current
    };
    let Some(current) = current else {
        return;
    };
    let message = update_message(state, packet, pos, &current);
    if let Some(content) = message
        && let Some(player) = state.players.get_mut(&connection)
    {
        player.send(&SystemChat {
            content,
            overlay: false,
        });
    }
}

/// The chat answer to a packet's update (the official `structure_block.*` messages), or
/// none for a plain data update. An absent structure name is answered with the raw packet
/// name.
fn update_message(
    state: &mut ServerState,
    packet: &SetStructureBlock,
    pos: BlockPos,
    current: &Fields,
) -> Option<plank_types::TextComponent> {
    if !current.has_structure_name() {
        return Some(plank_types::TextComponent::translatable_with(
            "structure_block.invalid_structure_name",
            vec![TranslationArg::Component(plank_types::TextComponent::text(
                packet.name.clone(),
            ))],
        ));
    }
    let name = &current.name;
    let arg = |text: &str| {
        vec![TranslationArg::Component(plank_types::TextComponent::text(
            text.to_owned(),
        ))]
    };
    let named = |key: &'static str| {
        Some(plank_types::TextComponent::translatable_with(
            key,
            arg(name),
        ))
    };
    match packet.update_type {
        StructureUpdateType::UpdateData => None,
        StructureUpdateType::SaveArea => {
            if save_structure(state, pos, current, true) {
                named("structure_block.save_success")
            } else {
                named("structure_block.save_failure")
            }
        }
        StructureUpdateType::LoadArea => {
            if !is_loadable(state, current) {
                named("structure_block.load_not_found")
            } else if place_if_same_size(state, pos, current) {
                named("structure_block.load_success")
            } else {
                named("structure_block.load_prepare")
            }
        }
        StructureUpdateType::ScanArea => {
            let detected = {
                let mut world = state.level_blocks();
                plank_game::blocks::structure_block::detect_size(&mut world, pos)
            };
            if detected {
                named("structure_block.size_success")
            } else {
                Some(plank_types::TextComponent::translatable_with(
                    "structure_block.size_failure",
                    Vec::new(),
                ))
            }
        }
    }
}

/// The manager's `get`: the cached template, or the first source that has it (the world's
/// generated folder, then the game's jar). A miss is cached too.
fn template(state: &mut ServerState, id: &str) -> Option<TemplateData> {
    if let Some(cached) = state.structure_templates.get(id) {
        return cached.clone();
    }
    let loaded = state
        .storage
        .load_structure_template(id)
        .filter(|nbt| !nbt.is_empty())
        .map(|nbt| TemplateData {
            size: nbt_size(&nbt),
            // A template read from a folder keeps the default author.
            author: "?".to_owned(),
            source: TemplateSource::Nbt(nbt),
        })
        .or_else(|| {
            state
                .world
                .generator
                .jar_template_size(id)
                .map(|size| TemplateData {
                    size,
                    author: "?".to_owned(),
                    source: TemplateSource::Jar(id.to_owned()),
                })
        });
    state
        .structure_templates
        .insert(id.to_owned(), loaded.clone());
    loaded
}

/// `getOrCreate`: the template the manager resolves (cache, generated folder, then
/// the jar), or a new empty one put in the cache when there is none.
fn template_or_create(state: &mut ServerState, id: &str) -> TemplateData {
    if let Some(Some(cached)) = state.structure_templates.get(id) {
        return cached.clone();
    }
    if let Some(loaded) = template(state, id) {
        return loaded;
    }
    let created = TemplateData::empty();
    state
        .structure_templates
        .insert(id.to_owned(), Some(created.clone()));
    created
}

/// The size list of a template file.
fn nbt_size(nbt: &Compound) -> (i32, i32, i32) {
    let get = |index: usize| {
        nbt.list("size")
            .and_then(|list| list.get(index))
            .and_then(Tag::to_int)
            .unwrap_or(0)
    };
    (get(0), get(1), get(2))
}

/// The manager's `get` for `/place template`: the same resolution the structure block
/// uses (the cache, then the world's generated folder, then the game's jar), so a build
/// saved by a structure block places by the command too.
pub(crate) fn command_template(state: &mut ServerState, id: &str) -> Option<TemplateData> {
    template(state, id)
}

/// The template ids the manager lists (`listTemplates`): the generated folder's files,
/// the cache's entries and the game's jar templates, sorted and deduplicated.
pub(crate) fn template_ids(state: &ServerState) -> Vec<String> {
    let mut ids: Vec<String> = plank_data::worldgen::structure_template_ids()
        .map(str::to_owned)
        .collect();
    ids.extend(state.storage.list_structure_templates());
    ids.extend(
        state
            .structure_templates
            .iter()
            .filter_map(|(id, cached)| cached.as_ref().map(|_| id.clone())),
    );
    ids.sort();
    ids.dedup();
    ids
}

/// `unloadStructure`: drops the template from the manager's cache.
pub(crate) fn unload_structure(state: &mut ServerState, id: &str) {
    state.structure_templates.remove(id);
}

/// `isStructureLoadable`: LOAD mode, a name, and a template the manager can resolve.
fn is_loadable(state: &mut ServerState, fields: &Fields) -> bool {
    fields.mode == Mode::Load
        && fields
            .structure_name()
            .is_some_and(|id| template(state, id.as_str()).is_some())
}

/// `loadStructureInfo`: the block entity takes the template's author (empty when the
/// template's is) and size.
fn load_structure_info(state: &mut ServerState, pos: BlockPos, data: &TemplateData) {
    let mut world = state.level_blocks();
    with_fields(&mut world, pos, |this| {
        this.author = if data.author.is_empty() {
            String::new()
        } else {
            data.author.clone()
        };
        this.size = data.size;
    });
}

/// `placeStructureIfSameSize`: with the template's size already the block's, place it;
/// otherwise only take the template's author and size (the position is prepared).
fn place_if_same_size(state: &mut ServerState, pos: BlockPos, fields: &Fields) -> bool {
    if fields.mode != Mode::Load {
        return false;
    }
    let Some(id) = fields.structure_name() else {
        return false;
    };
    let Some(data) = template(state, id.as_str()) else {
        return false;
    };
    load_structure_info(state, pos, &data);
    if data.size == fields.size {
        place_template(state, pos, fields, &data);
        true
    } else {
        false
    }
}

/// `placeStructure`: load the info, then place the template at the offset with the block's
/// mirror, rotation, entity switch, strictness, integrity and seed.
pub(crate) fn place_structure(state: &mut ServerState, pos: BlockPos, fields: &Fields) {
    let Some(id) = fields.structure_name() else {
        return;
    };
    let Some(data) = template(state, id.as_str()) else {
        return;
    };
    load_structure_info(state, pos, &data);
    place_template(state, pos, fields, &data);
}

fn place_template(state: &mut ServerState, pos: BlockPos, fields: &Fields, data: &TemplateData) {
    let origin = BlockPos::new(
        pos.x + fields.pos.0,
        pos.y + fields.pos.1,
        pos.z + fields.pos.2,
    );
    let rotation = rotation_code(fields.rotation);
    let mirror = mirror_code(fields.mirror);
    let generator = std::sync::Arc::clone(&state.world.generator);
    let mut level = CommandLevel::new(state);
    match &data.source {
        TemplateSource::Nbt(nbt) => {
            let _ = generator.place_structure_template(
                nbt,
                origin,
                rotation,
                mirror,
                fields.ignore_entities,
                fields.integrity,
                fields.seed,
                fields.strict,
                &mut level,
            );
        }
        TemplateSource::Jar(id) => {
            let _ = generator.place_jar_template(
                id,
                origin,
                rotation,
                mirror,
                fields.ignore_entities,
                fields.integrity,
                fields.seed,
                fields.strict,
                &mut level,
            );
        }
    }
    let entities = std::mem::take(&mut level.entities);
    let random = level.random.clone();
    drop(level);
    state.block_changes.context.random = random;
    spawn_entities(state, entities);
}

/// `StructureBlock.trigger` (the application's half): a rising power edge saves (to the
/// cache only), loads, or unloads a corner's template; a data marker does nothing.
pub(crate) fn trigger(state: &mut ServerState, pos: BlockPos) {
    let fields = {
        let world = state.level_blocks();
        fields(&world, pos)
    };
    let Some(fields) = fields else {
        return;
    };
    match fields.mode {
        Mode::Save => {
            save_structure(state, pos, &fields, false);
        }
        Mode::Load => {
            place_structure(state, pos, &fields);
        }
        Mode::Corner => {
            if let Some(id) = fields.structure_name() {
                unload_structure(state, id.as_str());
            }
        }
        Mode::Data => {}
    }
}

/// `saveStructure(saveToDisk)`: in SAVE mode with a name, fill the template from the area
/// (offset by the block's pos, entities included unless ignored, `structure_void` never
/// copied), set its author, and write it to the world's folder when asked. The template
/// stays in the manager's cache either way. Returns whether it saved.
pub(crate) fn save_structure(
    state: &mut ServerState,
    pos: BlockPos,
    fields: &Fields,
    save_to_disk: bool,
) -> bool {
    if fields.mode != Mode::Save {
        return false;
    }
    let Some(id) = fields.structure_name() else {
        return false;
    };
    let origin = BlockPos::new(
        pos.x + fields.pos.0,
        pos.y + fields.pos.1,
        pos.z + fields.pos.2,
    );
    // `getOrCreate` resolves the existing template before the fill.
    let existing = template_or_create(state, id.as_str());
    let filled = {
        let world = state.level_blocks();
        fill_from_world(&world, origin, fields.size, !fields.ignore_entities)
    };
    let (nbt, size) = if let Some(filled) = &filled {
        (filled.clone(), fields.size)
    } else if plank_data::game_data::current().at_least(plank_data::GameVersion::V26_4) {
        // 26.4 builds a fresh template for every save, so an empty fill replaces the
        // old one with an empty template.
        (empty_template_nbt(), (0, 0, 0))
    } else {
        // 26.3 fills the resolved template in place, so a size with a zero axis (which
        // fills nothing) leaves that template standing.
        let nbt = if let TemplateSource::Nbt(nbt) = &existing.source {
            nbt.clone()
        } else {
            empty_template_nbt()
        };
        (nbt, existing.size)
    };
    let data = TemplateData {
        size,
        author: fields.author.clone(),
        source: TemplateSource::Nbt(nbt.clone()),
    };
    state
        .structure_templates
        .insert(id.as_str().to_owned(), Some(data));
    if save_to_disk {
        state.storage.save_structure_template(id.as_str(), &nbt)
    } else {
        true
    }
}

/// One block of the area being filled, before the placement ordering.
struct Info {
    pos: (i32, i32, i32),
    state: u16,
    nbt: Option<Compound>,
}

/// `fillFromWorld`: the file NBT of the area at `origin` of `size`, or `None` when any
/// size axis is below 1 (vanilla fills nothing then). `structure_void` blocks are skipped.
fn fill_from_world(
    world: &dyn BlockWorld,
    origin: BlockPos,
    size: (i32, i32, i32),
    include_entities: bool,
) -> Option<Compound> {
    if size.0 < 1 || size.1 < 1 || size.2 < 1 {
        return None;
    }
    let far = BlockPos::new(
        origin.x + size.0 - 1,
        origin.y + size.1 - 1,
        origin.z + size.2 - 1,
    );
    let min = BlockPos::new(
        origin.x.min(far.x),
        origin.y.min(far.y),
        origin.z.min(far.z),
    );
    let max = BlockPos::new(
        origin.x.max(far.x),
        origin.y.max(far.y),
        origin.z.max(far.z),
    );
    let mut full: Vec<Info> = Vec::new();
    let mut others: Vec<Info> = Vec::new();
    let mut with_nbt: Vec<Info> = Vec::new();
    for y in min.y..=max.y {
        for x in min.x..=max.x {
            for z in min.z..=max.z {
                let at = BlockPos::new(x, y, z);
                let state = world.state(at);
                let name = plank_data::blocks::block_of_state(state).map_or("", |b| b.name);
                if name == "minecraft:structure_void" {
                    continue;
                }
                let relative = (at.x - min.x, at.y - min.y, at.z - min.z);
                let nbt = world.block_entity(at).map(|entity| {
                    // `saveWithId`: the custom fields, the components and the id (no
                    // coordinates).
                    let mut nbt = entity.saved_nbt().into_owned();
                    nbt.remove("x");
                    nbt.remove("y");
                    nbt.remove("z");
                    nbt
                });
                let info = Info {
                    pos: relative,
                    state,
                    nbt,
                };
                if info.nbt.is_some() {
                    with_nbt.push(info);
                } else if is_full_block(state) {
                    full.push(info);
                } else {
                    others.push(info);
                }
            }
        }
    }
    for list in [&mut full, &mut others, &mut with_nbt] {
        list.sort_by_key(|info| (info.pos.1, info.pos.0, info.pos.2));
    }
    let ordered: Vec<Info> = full.into_iter().chain(others).chain(with_nbt).collect();

    // One palette (`SimplePalette`): ids in first-use order over the ordered blocks.
    let mut palette: Vec<u16> = Vec::new();
    let mut blocks = Vec::with_capacity(ordered.len());
    for info in &ordered {
        let id = palette
            .iter()
            .position(|state| *state == info.state)
            .unwrap_or_else(|| {
                palette.push(info.state);
                palette.len() - 1
            });
        let mut block = Compound::new()
            .with("pos", int_list(info.pos))
            .with("state", Tag::Int(i32::try_from(id).unwrap_or(i32::MAX)));
        if let Some(nbt) = &info.nbt {
            block.insert("nbt", Tag::Compound(nbt.clone()));
        }
        blocks.push(Tag::Compound(block));
    }
    let palette_tags: Vec<Tag> = palette
        .iter()
        .map(|&state| Tag::Compound(write_block_state(state)))
        .collect();

    let entities = if include_entities {
        fill_entity_list(world, min, max)
    } else {
        Vec::new()
    };

    Some(
        Compound::new()
            .with("blocks", Tag::List(blocks))
            .with("palette", Tag::List(palette_tags))
            .with("entities", Tag::List(entities))
            .with("size", int_list(size))
            .with("DataVersion", Tag::Int(data_version())),
    )
}

/// `!hasDynamicShape() && isCollisionShapeFullBlock`.
fn is_full_block(state: u16) -> bool {
    plank_data::physics::state(state)
        .is_some_and(|physics| physics.dynamic == 0 && physics.full_collision)
}

/// `NbtUtils.writeBlockState`: the block's id, and its properties when it has any (a
/// block with properties is never a singleton state).
fn write_block_state(state: u16) -> Compound {
    let block = plank_data::blocks::block_of_state(state);
    let mut tag = Compound::new();
    tag.insert(
        "id",
        Tag::String(block.map_or("minecraft:air", |b| b.name).to_owned()),
    );
    let values = block
        .and_then(|block| block.property_values(state))
        .unwrap_or_default();
    if !values.is_empty() {
        let mut properties = Compound::new();
        for (name, value) in values {
            properties.insert(name.to_owned(), Tag::String(value.to_owned()));
        }
        tag.insert("properties", Tag::Compound(properties));
    }
    tag
}

/// `fillEntityList`: every non-player entity whose box meets the area's full-block box,
/// at its position relative to the area's min corner.
fn fill_entity_list(world: &dyn BlockWorld, min: BlockPos, max: BlockPos) -> Vec<Tag> {
    let area: plank_data::shapes::Aabb = [
        f64::from(min.x),
        f64::from(min.y),
        f64::from(min.z),
        f64::from(max.x) + 1.0,
        f64::from(max.y) + 1.0,
        f64::from(max.z) + 1.0,
    ];
    let store = &world.context_ref().entities;
    let players: std::collections::HashSet<i32> = store.player_ids().into_iter().collect();
    let mut entities = Vec::new();
    for id in store.entities_in(&area, |_| true) {
        if players.contains(&id) {
            continue;
        }
        let Some(entity) = store.get(id) else {
            continue;
        };
        if let Some(tag) = entity_info(entity, min) {
            entities.push(tag);
        }
    }
    entities
}

#[allow(
    clippy::cast_possible_truncation,
    reason = "a relative entity position fits a block coordinate"
)]
fn entity_info(entity: &Entity, min: BlockPos) -> Option<Tag> {
    let nbt = plank_game::entity::nbt::encode(entity)?;
    let pos = entity.base.pos;
    let relative = (
        pos.x - f64::from(min.x),
        pos.y - f64::from(min.y),
        pos.z - f64::from(min.z),
    );
    // A painting's block position is its attachment block; every other entity's is the
    // block holding its position.
    let painting_anchor = match &entity.kind {
        EntityKind::Static(stored) if stored.kind() == Some(StaticKind::Painting) => {
            stored.block_pos()
        }
        _ => None,
    };
    let block_pos = match painting_anchor {
        Some(anchor) => (anchor.x - min.x, anchor.y - min.y, anchor.z - min.z),
        None => (
            relative.0.floor() as i32,
            relative.1.floor() as i32,
            relative.2.floor() as i32,
        ),
    };
    let mut tag = Compound::new()
        .with("pos", double_list(relative))
        .with("blockPos", int_list(block_pos));
    tag.insert("nbt", Tag::Compound(nbt));
    Some(Tag::Compound(tag))
}

#[cfg(test)]
mod tests {
    use super::*;
    use plank_game::entity::static_entity::StaticEntity;
    use plank_game::entity::{EntityBase, EntityKind};
    use plank_types::Vec3;

    /// A painting's saved `blockPos` is its attachment block relative to the area, not
    /// the floor of its centre position (a wide painting's centre can sit in another
    /// cell than its anchor).
    #[test]
    fn painting_anchor_is_the_attachment_block() {
        plank_mojang::testing::install_registries().expect("official server jar");
        let painting = Entity {
            base: EntityBase::new(7, 1, 0, Vec3::new(5.5, 65.5, 5.5), 0.0, 0.0),
            kind: EntityKind::Static(StaticEntity {
                raw: Compound::new()
                    .with("id", "minecraft:painting")
                    .with("block_pos", Tag::IntArray(vec![6, 64, 5]))
                    .with("facing", 2),
            }),
        };
        let tag = entity_info(&painting, BlockPos::new(0, 64, 0)).expect("a painting info");
        let tag = tag.as_compound().expect("a compound");
        assert_eq!(
            tag.list("blockPos"),
            Some(&[Tag::Int(6), Tag::Int(0), Tag::Int(5)][..]),
            "the anchor block, not the floored centre (5, 1, 5)"
        );
    }
}
