//! Loading the block entity NBT of a structure template the way vanilla placement does:
//! `BlockEntity.loadWithComponents` runs the type's `loadAdditional` (with its defaults) and
//! reads `components`, and saving the entity writes the type's `saveAdditional` state again.
//! The transform here returns that saved compound: the keys and types the official server
//! saves after `StructureTemplate.placeInWorld` loads a template block entity, without the
//! placement's random `LootTableSeed` override (the caller adds that to the template tag
//! before calling this).
//!
//! The keys and types were checked against the official 26.3 and 26.4 servers for every
//! template block entity kind. Paper adds its own saved keys for a few kinds; the official
//! vanilla server does not, so those keys are left out here.

use plank_items::ItemStack;
use plank_items::components::text::{decode_component, encode_component};
use plank_items::ops::NbtOps;
use plank_nbt::{Compound, Tag};
use plank_types::BlockPos;

use crate::world::Direction;

use super::beacon;
use super::beehive::BeehiveLive;
use super::brewing::{self, BrewingLive};
use super::campfire::{self, CampfireLive};
use super::creaking_heart::CreakingHeartLive;
use super::furnace::{self, FurnaceLive};
use super::hopper::{self, HopperLive};
use super::jukebox::JukeboxLive;
use super::lectern::LecternLive;
use super::sculk::SculkLive;
use super::spawner::Spawner;
use super::trial_spawner::TrialSpawner;
use super::vault::{VaultConfig, VaultServerData, VaultSharedData};
use crate::blocks::families::block_entity::kind_name;
use crate::container::block_entity::{ContainerContents, write_items};
use crate::piston::moving::MovingPiston;
use crate::redstone::crafter::CrafterLive;

/// The saved compound of the block entity of type `kind` after loading the template NBT
/// `template` at `pos`, as `BlockEntity.loadWithComponents` then `saveWithFullMetadata` does.
#[allow(
    clippy::too_many_lines,
    reason = "one explicit load-and-save arm per block entity kind"
)]
pub fn saved_template_entity(kind: u32, template: &Compound, pos: BlockPos) -> Compound {
    let mut name = kind_name(kind);
    if name.is_empty() {
        name = template.string("id").unwrap_or("");
    }
    let mut out = Compound::new();
    match name {
        "minecraft:barrel"
        | "minecraft:chest"
        | "minecraft:trapped_chest"
        | "minecraft:dispenser"
        | "minecraft:dropper"
        | "minecraft:shulker_box" => {
            base_container(template, &mut out);
            let size = if matches!(name, "minecraft:dispenser" | "minecraft:dropper") {
                9
            } else {
                27
            };
            randomizable_items(template, &mut out, size, name == "minecraft:shulker_box");
        }
        "minecraft:crafter" => {
            base_container(template, &mut out);
            randomizable_items(template, &mut out, 9, false);
            let mut keys = template.clone();
            if template.string("LootTable").is_some() {
                keys.remove("Items");
            }
            CrafterLive::decode(&keys).encode(&mut out);
        }
        "minecraft:hopper" => {
            base_container(template, &mut out);
            randomizable_items(template, &mut out, hopper::SLOTS, false);
            HopperLive::decode(template).encode(&mut out);
        }
        "minecraft:furnace" | "minecraft:smoker" | "minecraft:blast_furnace" => {
            base_container(template, &mut out);
            items(template, &mut out, furnace::SLOTS, false);
            let keys = FurnaceLive::decode(template);
            keys.encode(&mut out);
            // The official vanilla server has no Paper cook speed key.
            out.remove(furnace::PAPER_COOK_SPEED_MULTIPLIER);
        }
        "minecraft:brewing_stand" => {
            base_container(template, &mut out);
            items(template, &mut out, brewing::SLOTS, false);
            BrewingLive::decode(template).encode(&mut out);
        }
        "minecraft:banner" => {
            if let Some(patterns) = template.list("patterns")
                && !patterns.is_empty()
            {
                out.insert("patterns", Tag::List(patterns.to_vec()));
            }
            if let Some(name) = template.get("CustomName")
                && let Some(tag) = encode_text(name)
            {
                out.insert("CustomName", tag);
            }
        }
        "minecraft:campfire" => {
            let (live, _) = CampfireLive::decode_counting(template);
            let _ = live.encode(&mut out);
            // The official vanilla server has no Paper stop-cooking key.
            out.remove(campfire::PAPER_STOP_COOKING);
        }
        "minecraft:comparator" => {
            out.insert(
                "OutputSignal",
                Tag::Int(template.int("OutputSignal").unwrap_or(0)),
            );
        }
        "minecraft:decorated_pot" => {
            if let Some(sherds) = template.compound("sherds")
                && !sherds.is_empty()
            {
                out.insert("sherds", Tag::Compound(sherds.clone()));
            }
            if let Some(table) = template.string("LootTable") {
                loot_table(template, &mut out, table);
            } else if let Some(item) = template.compound("item")
                && let Ok(stack) = ItemStack::from_nbt(item)
                && !stack.is_empty()
                && let Ok(tag) = stack.to_nbt()
            {
                out.insert("item", Tag::Compound(tag));
            }
        }
        "minecraft:brushable_block" => {
            if let Some(table) = template.string("LootTable") {
                loot_table(template, &mut out, table);
            } else if let Some(item) = template.compound("item")
                && let Ok(stack) = ItemStack::from_nbt(item)
                && !stack.is_empty()
                && let Ok(tag) = stack.to_nbt()
            {
                out.insert("item", Tag::Compound(tag));
            }
        }
        "minecraft:jigsaw" => {
            out.insert(
                "name",
                Tag::String(identifier(template.string("name"), "minecraft:empty")),
            );
            out.insert(
                "target",
                Tag::String(identifier(template.string("target"), "minecraft:empty")),
            );
            out.insert(
                "pool",
                Tag::String(identifier(template.string("pool"), "minecraft:empty")),
            );
            out.insert(
                "final_state",
                Tag::String(
                    template
                        .string("final_state")
                        .unwrap_or("minecraft:air")
                        .to_owned(),
                ),
            );
            out.insert(
                "joint",
                Tag::String(template.string("joint").unwrap_or("rollable").to_owned()),
            );
            out.insert(
                "placement_priority",
                Tag::Int(template.int("placement_priority").unwrap_or(0)),
            );
            out.insert(
                "selection_priority",
                Tag::Int(template.int("selection_priority").unwrap_or(0)),
            );
        }
        "minecraft:lectern" => {
            LecternLive::decode(template).encode(&mut out);
        }
        "minecraft:mob_spawner" => {
            Spawner::decode(template).encode(&mut out);
        }
        "minecraft:sculk_sensor" | "minecraft:calibrated_sculk_sensor" => {
            out.insert(
                "last_vibration_frequency",
                Tag::Int(template.int("last_vibration_frequency").unwrap_or(0)),
            );
            if let Some(live) = SculkLive::decode(name, template, pos) {
                live.encode(&mut out);
            }
        }
        "minecraft:sculk_shrieker" => {
            out.insert(
                "warning_level",
                Tag::Int(template.int("warning_level").unwrap_or(0)),
            );
            if let Some(live) = SculkLive::decode(name, template, pos) {
                live.encode(&mut out);
            }
        }
        "minecraft:sculk_catalyst" => {
            if let Some(live) = SculkLive::decode(name, template, pos) {
                live.encode(&mut out);
            }
        }
        "minecraft:sign" | "minecraft:hanging_sign" => {
            if template.boolean("allow_op_features").unwrap_or(false) {
                out.insert("allow_op_features", Tag::Byte(1));
            }
            out.insert(
                "front_text",
                Tag::Compound(sign_side(template, "front_text")),
            );
            out.insert("back_text", Tag::Compound(sign_side(template, "back_text")));
            out.insert(
                "is_waxed",
                Tag::Byte(i8::from(template.boolean("is_waxed").unwrap_or(false))),
            );
        }
        "minecraft:skull" => {
            if let Some(profile) = template.get("profile") {
                out.insert("profile", profile.clone());
            }
            if let Some(sound) = template.string("note_block_sound") {
                out.insert("note_block_sound", Tag::String(sound.to_owned()));
            }
            if let Some(name) = template.get("custom_name")
                && let Some(tag) = encode_text(name)
            {
                out.insert("custom_name", tag);
            }
        }
        "minecraft:structure_block" => {
            let clamp = |value: Option<i32>, default: i32, min: i32, max: i32| {
                value.unwrap_or(default).clamp(min, max)
            };
            out.insert(
                "name",
                Tag::String(template.string("name").unwrap_or("").to_owned()),
            );
            out.insert(
                "author",
                Tag::String(template.string("author").unwrap_or("").to_owned()),
            );
            out.insert(
                "metadata",
                Tag::String(template.string("metadata").unwrap_or("").to_owned()),
            );
            out.insert("posX", Tag::Int(clamp(template.int("posX"), 0, -48, 48)));
            out.insert("posY", Tag::Int(clamp(template.int("posY"), 0, -48, 48)));
            out.insert("posZ", Tag::Int(clamp(template.int("posZ"), 0, -48, 48)));
            out.insert("sizeX", Tag::Int(clamp(template.int("sizeX"), 0, 0, 48)));
            out.insert("sizeY", Tag::Int(clamp(template.int("sizeY"), 0, 0, 48)));
            out.insert("sizeZ", Tag::Int(clamp(template.int("sizeZ"), 0, 0, 48)));
            out.insert(
                "rotation",
                Tag::String(template.string("rotation").unwrap_or("NONE").to_owned()),
            );
            out.insert(
                "mirror",
                Tag::String(template.string("mirror").unwrap_or("NONE").to_owned()),
            );
            out.insert(
                "mode",
                Tag::String(template.string("mode").unwrap_or("DATA").to_owned()),
            );
            out.insert(
                "ignoreEntities",
                Tag::Byte(i8::from(template.boolean("ignoreEntities").unwrap_or(true))),
            );
            out.insert(
                "strict",
                Tag::Byte(i8::from(template.boolean("strict").unwrap_or(false))),
            );
            out.insert(
                "powered",
                Tag::Byte(i8::from(template.boolean("powered").unwrap_or(false))),
            );
            out.insert(
                "showair",
                Tag::Byte(i8::from(template.boolean("showair").unwrap_or(false))),
            );
            out.insert(
                "showboundingbox",
                Tag::Byte(i8::from(
                    template.boolean("showboundingbox").unwrap_or(true),
                )),
            );
            out.insert(
                "integrity",
                Tag::Float(template.float("integrity").unwrap_or(1.0)),
            );
            out.insert("seed", Tag::Long(template.long("seed").unwrap_or(0)));
        }
        "minecraft:trial_spawner" => {
            TrialSpawner::decode(template).encode(&mut out);
        }
        "minecraft:vault" => {
            let config = VaultConfig::decode(template);
            let shared = VaultSharedData::decode(template);
            let server = VaultServerData::decode(template);
            config.encode(&mut out);
            shared.encode(&mut out);
            server.encode(&mut out);
        }
        "minecraft:creaking_heart" => {
            CreakingHeartLive::decode(template).encode(&mut out);
        }
        "minecraft:jukebox" => {
            JukeboxLive::decode(template).encode(&mut out);
            if plank_data::game_data::current().at_least(plank_data::GameVersion::V26_4)
                && let Some(playlist) = template.int("playlist_position")
            {
                out.insert("playlist_position", Tag::Int(playlist));
            }
        }
        "minecraft:beacon" => {
            for key in [beacon::PRIMARY_EFFECT, beacon::SECONDARY_EFFECT] {
                if let Some(effect) = beacon::saved_effect(template, key)
                    && let Some(effect_name) =
                        plank_data::registry::static_registry("minecraft:mob_effect")
                            .and_then(|registry| registry.entry(effect))
                {
                    out.insert(key, Tag::String(effect_name.to_owned()));
                }
            }
            out.insert("Levels", Tag::Int(template.int("Levels").unwrap_or(0)));
            if let Some(name) = template.get("CustomName").and_then(encode_text) {
                out.insert("CustomName", name);
            }
            if let Some(lock) = template.get("lock") {
                out.insert("lock", lock.clone());
            }
        }
        "minecraft:beehive" => {
            BeehiveLive::decode(template).encode(&mut out);
        }
        "minecraft:command_block" => {
            out.insert(
                "Command",
                Tag::String(template.string("Command").unwrap_or("").to_owned()),
            );
            out.insert(
                "SuccessCount",
                Tag::Int(template.int("SuccessCount").unwrap_or(0)),
            );
            if let Some(name) = template.get("CustomName").and_then(encode_text) {
                out.insert("CustomName", name);
            }
            let track_output = template.boolean("TrackOutput").unwrap_or(true);
            out.insert("TrackOutput", Tag::Byte(i8::from(track_output)));
            if track_output && let Some(output) = template.get("LastOutput").and_then(encode_text) {
                out.insert("LastOutput", output);
            }
            let update_last = template.boolean("UpdateLastExecution").unwrap_or(true);
            out.insert("UpdateLastExecution", Tag::Byte(i8::from(update_last)));
            if update_last {
                let last = template.long("LastExecution").unwrap_or(-1);
                if last != -1 {
                    out.insert("LastExecution", Tag::Long(last));
                }
            }
            for key in ["powered", "conditionMet", "auto"] {
                out.insert(
                    key,
                    Tag::Byte(i8::from(template.boolean(key).unwrap_or(false))),
                );
            }
        }
        "minecraft:chiseled_bookshelf" => {
            items(template, &mut out, 6, false);
            out.insert(
                "last_interacted_slot",
                Tag::Int(template.int("last_interacted_slot").unwrap_or(-1)),
            );
        }
        "minecraft:shelf" => {
            items(template, &mut out, 3, false);
            out.insert(
                "align_items_to_bottom",
                Tag::Byte(i8::from(
                    template.boolean("align_items_to_bottom").unwrap_or(false),
                )),
            );
        }
        "minecraft:conduit" => {
            if let Some(target) = template.get("Target").and_then(int_stream)
                && target.len() == 4
            {
                out.insert("Target", Tag::IntArray(target));
            }
        }
        "minecraft:enchanting_table" => {
            if let Some(name) = template.get("CustomName").and_then(encode_text) {
                out.insert("CustomName", name);
            }
        }
        "minecraft:end_gateway" => {
            out.insert("Age", Tag::Long(template.long("Age").unwrap_or(0)));
            if let Some(exit) = template.get("exit_portal").and_then(int_stream)
                && let [x, y, z] = exit.as_slice()
                && (-30_000_000..30_000_000).contains(x)
                && (-20_000_000..20_000_000).contains(y)
                && (-30_000_000..30_000_000).contains(z)
            {
                out.insert("exit_portal", Tag::IntArray(vec![*x, *y, *z]));
            }
            if template.boolean("ExactTeleport").unwrap_or(false) {
                out.insert("ExactTeleport", Tag::Byte(1));
            }
        }
        "minecraft:piston" => {
            let piston = MovingPiston::decode(template)
                .unwrap_or_else(|| MovingPiston::new(0, Direction::Down, false, false));
            piston.encode(&mut out);
        }
        "minecraft:potent_sulfur" => {
            out.insert(
                "countdown",
                Tag::Int(template.int("countdown").unwrap_or(-1)),
            );
        }
        "minecraft:test_block" => {
            let mode = template
                .string("mode")
                .filter(|mode| matches!(*mode, "start" | "log" | "fail" | "accept"))
                .unwrap_or("fail");
            out.insert("mode", Tag::String(mode.to_owned()));
            out.insert(
                "message",
                Tag::String(template.string("message").unwrap_or("").to_owned()),
            );
            out.insert(
                "powered",
                Tag::Byte(i8::from(template.boolean("powered").unwrap_or(false))),
            );
        }
        "minecraft:test_instance_block" => {
            out.insert("data", Tag::Compound(test_instance_data(template)));
            let errors = test_instance_errors(template);
            if !errors.is_empty() {
                out.insert("errors", Tag::List(errors));
            }
        }
        "minecraft:bell"
        | "minecraft:copper_golem_statue"
        | "minecraft:ender_chest"
        | "minecraft:end_portal"
        | "minecraft:daylight_detector" => {}
        _ => {
            for (key, value) in template.iter() {
                if !matches!(key, "id" | "x" | "y" | "z" | "components") {
                    out.insert(key, value.clone());
                }
            }
        }
    }
    let components = template.compound("components").cloned().unwrap_or_default();
    out.insert("components", Tag::Compound(components));
    out.insert("id", Tag::String(name.to_owned()));
    out.insert("x", Tag::Int(pos.x));
    out.insert("y", Tag::Int(pos.y));
    out.insert("z", Tag::Int(pos.z));
    out
}

/// An NBT int stream (`Codec.INT_STREAM` over NBT): an int, byte or long array, or a list of
/// numbers.
fn int_stream(tag: &Tag) -> Option<Vec<i32>> {
    match tag {
        Tag::List(items) => items.iter().map(Tag::to_int).collect(),
        Tag::ByteArray(values) => Some(values.iter().map(|&v| i32::from(v)).collect()),
        Tag::IntArray(values) => Some(values.clone()),
        #[allow(clippy::cast_possible_truncation, reason = "Java's (int) long")]
        Tag::LongArray(values) => Some(values.iter().map(|&v| v as i32).collect()),
        _ => None,
    }
}

/// `TestInstanceBlockEntity.Data.CODEC` of the template's `data` compound, or the default
/// data (empty test and error, zero size, no rotation, entities kept, cleared) when the
/// compound does not decode.
fn test_instance_data(template: &Compound) -> Compound {
    let decoded = template.compound("data").and_then(|data| {
        let size = data
            .get("size")
            .and_then(int_stream)
            .filter(|v| v.len() == 3)?;
        let rotation @ ("none" | "clockwise_90" | "180" | "counterclockwise_90") =
            data.string("rotation")?
        else {
            return None;
        };
        let ignore_entities = data.boolean("ignore_entities")?;
        let status @ ("cleared" | "running" | "finished") = data.string("status")? else {
            return None;
        };
        let test = match data.get("test") {
            None => None,
            Some(Tag::String(test)) => Some(test.clone()),
            Some(_) => return None,
        };
        let error = match data.get("error_message") {
            None => None,
            Some(tag) => Some(encode_text(tag)?),
        };
        let mut out = Compound::new();
        if let Some(test) = test {
            out.insert("test", Tag::String(test));
        }
        out.insert("size", Tag::IntArray(size));
        out.insert("rotation", Tag::String(rotation.to_owned()));
        out.insert("ignore_entities", Tag::Byte(i8::from(ignore_entities)));
        out.insert("status", Tag::String(status.to_owned()));
        if let Some(error) = error {
            out.insert("error_message", error);
        }
        Some(out)
    });
    decoded.unwrap_or_else(|| {
        Compound::new()
            .with("size", Tag::IntArray(vec![0, 0, 0]))
            .with("rotation", Tag::String("none".to_owned()))
            .with("ignore_entities", Tag::Byte(0))
            .with("status", Tag::String("cleared".to_owned()))
    })
}

/// `TestInstanceBlockEntity.ErrorMarker.LIST_CODEC`: the saved markers, or none when the list
/// does not decode.
fn test_instance_errors(template: &Compound) -> Vec<Tag> {
    let Some(list) = template.list("errors") else {
        return Vec::new();
    };
    let decoded = list
        .iter()
        .map(|tag| {
            let marker = tag.as_compound()?;
            let pos = marker
                .get("pos")
                .and_then(int_stream)
                .filter(|v| v.len() == 3)?;
            let text = marker.get("text").and_then(encode_text)?;
            Some(Tag::Compound(
                Compound::new()
                    .with("pos", Tag::IntArray(pos))
                    .with("text", text),
            ))
        })
        .collect::<Option<Vec<_>>>();
    decoded.unwrap_or_default()
}

fn identifier(value: Option<&str>, fallback: &str) -> String {
    match value {
        None | Some("") => fallback.to_owned(),
        Some(name) if name.contains(':') => name.to_owned(),
        Some(name) => format!("minecraft:{name}"),
    }
}

fn base_container(template: &Compound, out: &mut Compound) {
    if let Some(name) = template.get("CustomName")
        && let Some(tag) = encode_text(name)
    {
        out.insert("CustomName", tag);
    }
    if let Some(lock) = template.get("lock") {
        out.insert("lock", lock.clone());
    }
}

fn randomizable_items(template: &Compound, out: &mut Compound, size: usize, omit_empty: bool) {
    if let Some(table) = template.string("LootTable") {
        loot_table(template, out, table);
    } else {
        items(template, out, size, omit_empty);
    }
}

fn loot_table(template: &Compound, out: &mut Compound, table: &str) {
    out.insert("LootTable", Tag::String(table.to_owned()));
    let seed = template.long("LootTableSeed").unwrap_or(0);
    if seed != 0 {
        out.insert("LootTableSeed", Tag::Long(seed));
    }
}

fn items(template: &Compound, out: &mut Compound, size: usize, omit_empty: bool) {
    let (contents, _) = ContainerContents::decode(template, size);
    let _ = write_items(out, &contents, omit_empty);
}

fn encode_text(tag: &Tag) -> Option<Tag> {
    let component = decode_component(&NbtOps, tag, 0).ok()?;
    encode_component(&NbtOps, &component).ok()
}

fn encode_components(list: &[Tag]) -> Vec<Tag> {
    list.iter()
        .map(|tag| encode_text(tag).unwrap_or_else(|| tag.clone()))
        .collect()
}

fn sign_side(template: &Compound, key: &str) -> Compound {
    let source = template.compound(key);
    let messages = source
        .and_then(|side| side.list("messages"))
        .filter(|lines| lines.len() == 4)
        .map_or_else(|| vec![Tag::String(String::new()); 4], encode_components);
    let filtered = source
        .and_then(|side| side.list("filtered_messages"))
        .filter(|lines| lines.len() == 4)
        .map_or_else(|| messages.clone(), encode_components);
    let mut out = Compound::new();
    out.insert("messages", Tag::List(messages.clone()));
    if filtered != messages {
        out.insert("filtered_messages", Tag::List(filtered));
    }
    out.insert(
        "color",
        Tag::String(
            source
                .and_then(|side| side.string("color"))
                .unwrap_or("black")
                .to_owned(),
        ),
    );
    out.insert(
        "has_glowing_text",
        Tag::Byte(i8::from(
            source
                .and_then(|side| side.boolean("has_glowing_text"))
                .unwrap_or(false),
        )),
    );
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kind_id(name: &str) -> u32 {
        plank_data::registry::static_registry("minecraft:block_entity_type")
            .and_then(|registry| registry.id_of(name))
            .unwrap_or_else(|| panic!("unknown block entity kind {name}"))
    }

    fn saved(name: &str, template: &Compound) -> Compound {
        saved_template_entity(kind_id(name), template, BlockPos::new(3, 64, -2))
    }

    fn items(entries: &[(i8, &str, i32)]) -> Tag {
        Tag::List(
            entries
                .iter()
                .map(|&(slot, id, count)| {
                    Tag::Compound(
                        Compound::new()
                            .with("Slot", Tag::Byte(slot))
                            .with("id", id)
                            .with("count", count),
                    )
                })
                .collect(),
        )
    }

    /// Every block entity kind of the registry loads its template data and saves its own
    /// state: the keys it owns are kept (normalized where the type loads them), never dropped.
    #[test]
    #[allow(
        clippy::too_many_lines,
        reason = "one witness case per block entity kind"
    )]
    fn every_registry_kind_keeps_its_own_data() {
        plank_mojang::testing::install_registries().expect("official server jar");
        let registry = plank_data::registry::static_registry("minecraft:block_entity_type")
            .expect("block entity type registry");
        assert_eq!(
            registry.len(),
            49,
            "new block entity kinds need a case here"
        );
        for id in 0..registry.len() {
            let id = u32::try_from(id).unwrap();
            let name = registry.entry(id).unwrap();
            let (template, check): (Compound, fn(&str, &Compound)) = match name {
                "minecraft:barrel"
                | "minecraft:chest"
                | "minecraft:trapped_chest"
                | "minecraft:dispenser"
                | "minecraft:dropper"
                | "minecraft:shulker_box" => (
                    Compound::new()
                        .with("LootTable", "minecraft:chests/simple_dungeon")
                        .with("LootTableSeed", 9_i64)
                        .with("Items", items(&[(0, "minecraft:stone", 1)]))
                        .with("CustomName", "Box")
                        .with("lock", "locked"),
                    |name, out| {
                        assert_eq!(
                            out.string("LootTable"),
                            Some("minecraft:chests/simple_dungeon"),
                            "{name}"
                        );
                        assert_eq!(out.long("LootTableSeed"), Some(9), "{name}");
                        assert!(
                            !out.contains_key("Items"),
                            "{name}: items under a loot table"
                        );
                        assert_eq!(out.string("CustomName"), Some("Box"), "{name}");
                        assert_eq!(out.string("lock"), Some("locked"), "{name}");
                    },
                ),
                "minecraft:crafter" => (
                    Compound::new()
                        .with("crafting_ticks_remaining", 5_i32)
                        .with("disabled_slots", Tag::IntArray(vec![0, 2, 7, 9]))
                        .with("triggered", 1_i32)
                        .with("Items", items(&[(2, "minecraft:stone", 1)])),
                    |name, out| {
                        assert_eq!(out.int("crafting_ticks_remaining"), Some(5), "{name}");
                        assert_eq!(
                            out.int_array("disabled_slots"),
                            Some(&[0, 7][..]),
                            "{name}: occupied and out-of-range disabled slots are dropped"
                        );
                        assert_eq!(out.int("triggered"), Some(1), "{name}");
                        assert_eq!(out.list("Items").map(<[Tag]>::len), Some(1), "{name}");
                    },
                ),
                "minecraft:hopper" => (
                    Compound::new()
                        .with("LootTable", "minecraft:chests/simple_dungeon")
                        .with("LootTableSeed", 4_i64)
                        .with("TransferCooldown", 7_i32),
                    |name, out| {
                        assert_eq!(
                            out.string("LootTable"),
                            Some("minecraft:chests/simple_dungeon"),
                            "{name}"
                        );
                        assert_eq!(out.int("LootTableSeed"), Some(4), "{name}");
                        assert_eq!(out.int("TransferCooldown"), Some(7), "{name}");
                    },
                ),
                "minecraft:furnace" | "minecraft:smoker" | "minecraft:blast_furnace" => (
                    Compound::new()
                        .with("cooking_time_spent", 5_i32)
                        .with("cooking_total_time", 6_i32)
                        .with("lit_time_remaining", 7_i32)
                        .with("lit_total_time", 8_i32)
                        .with("speed_multiplier", 2.0_f32)
                        .with(
                            "RecipesUsed",
                            Compound::new().with("minecraft:smelting/iron", 2_i32),
                        )
                        .with("Paper.CookSpeedMultiplier", 3.0_f64),
                    |name, out| {
                        assert_eq!(out.int("cooking_time_spent"), Some(5), "{name}");
                        assert_eq!(out.int("cooking_total_time"), Some(6), "{name}");
                        assert_eq!(out.int("lit_time_remaining"), Some(7), "{name}");
                        assert_eq!(out.int("lit_total_time"), Some(8), "{name}");
                        assert_eq!(out.float("speed_multiplier"), Some(2.0), "{name}");
                        assert_eq!(
                            out.compound("RecipesUsed")
                                .and_then(|used| used.int("minecraft:smelting/iron")),
                            Some(2),
                            "{name}"
                        );
                        assert!(!out.contains_key("Paper.CookSpeedMultiplier"), "{name}");
                    },
                ),
                "minecraft:brewing_stand" => (
                    Compound::new()
                        .with("BrewTime", 12_i32)
                        .with("total_brew_time", 400_i32)
                        .with("Fuel", 3_i32)
                        .with("total_fuel", 20_i32)
                        .with("speed_multiplier", 1.5_f32),
                    |name, out| {
                        assert_eq!(out.int("BrewTime"), Some(12), "{name}");
                        assert_eq!(out.int("total_brew_time"), Some(400), "{name}");
                        assert_eq!(out.int("Fuel"), Some(3), "{name}");
                        assert_eq!(out.int("total_fuel"), Some(20), "{name}");
                        assert_eq!(out.float("speed_multiplier"), Some(1.5), "{name}");
                    },
                ),
                "minecraft:campfire" => (
                    Compound::new()
                        .with("CookingTimes", Tag::IntArray(vec![1, 2, 3, 4]))
                        .with("CookingTotalTimes", Tag::IntArray(vec![5, 6, 7, 8]))
                        .with("Items", items(&[(0, "minecraft:beef", 1)])),
                    |name, out| {
                        assert_eq!(
                            out.int_array("CookingTimes"),
                            Some(&[1, 2, 3, 4][..]),
                            "{name}"
                        );
                        assert_eq!(
                            out.int_array("CookingTotalTimes"),
                            Some(&[5, 6, 7, 8][..]),
                            "{name}"
                        );
                        assert_eq!(out.list("Items").map(<[Tag]>::len), Some(1), "{name}");
                    },
                ),
                "minecraft:banner" => (
                    Compound::new()
                        .with(
                            "patterns",
                            Tag::List(vec![Tag::Compound(
                                Compound::new()
                                    .with("pattern", "minecraft:stripe_top")
                                    .with("color", "minecraft:red"),
                            )]),
                        )
                        .with("CustomName", "Flag"),
                    |name, out| {
                        assert_eq!(out.list("patterns").map(<[Tag]>::len), Some(1), "{name}");
                        assert_eq!(out.string("CustomName"), Some("Flag"), "{name}");
                    },
                ),
                "minecraft:comparator" => {
                    (Compound::new().with("OutputSignal", 12_i32), |name, out| {
                        assert_eq!(out.int("OutputSignal"), Some(12), "{name}");
                    })
                }
                "minecraft:decorated_pot" => (
                    Compound::new()
                        .with("sherds", Compound::new().with("front", "minecraft:brick"))
                        .with("LootTable", "minecraft:chests/simple_dungeon")
                        .with("LootTableSeed", 0_i64),
                    |name, out| {
                        assert_eq!(
                            out.compound("sherds").and_then(|s| s.string("front")),
                            Some("minecraft:brick"),
                            "{name}"
                        );
                        assert_eq!(
                            out.string("LootTable"),
                            Some("minecraft:chests/simple_dungeon"),
                            "{name}"
                        );
                        assert!(!out.contains_key("LootTableSeed"), "{name}");
                    },
                ),
                "minecraft:brushable_block" => (
                    Compound::new()
                        .with("LootTable", "minecraft:archaeology/desert_pyramid")
                        .with("LootTableSeed", 4_i64),
                    |name, out| {
                        assert_eq!(
                            out.string("LootTable"),
                            Some("minecraft:archaeology/desert_pyramid"),
                            "{name}"
                        );
                        assert_eq!(out.int("LootTableSeed"), Some(4), "{name}");
                    },
                ),
                "minecraft:jigsaw" => (
                    Compound::new()
                        .with("name", "minecraft:example")
                        .with("target", "minecraft:other")
                        .with("pool", "minecraft:empty")
                        .with("final_state", "minecraft:stone")
                        .with("joint", "aligned")
                        .with("placement_priority", 3_i32)
                        .with("selection_priority", 4_i32),
                    |name, out| {
                        assert_eq!(out.string("name"), Some("minecraft:example"), "{name}");
                        assert_eq!(out.string("target"), Some("minecraft:other"), "{name}");
                        assert_eq!(out.string("pool"), Some("minecraft:empty"), "{name}");
                        assert_eq!(out.string("final_state"), Some("minecraft:stone"), "{name}");
                        assert_eq!(out.string("joint"), Some("aligned"), "{name}");
                        assert_eq!(out.int("placement_priority"), Some(3), "{name}");
                        assert_eq!(out.int("selection_priority"), Some(4), "{name}");
                    },
                ),
                "minecraft:lectern" => (
                    Compound::new()
                        .with(
                            "Book",
                            Compound::new()
                                .with("id", "minecraft:written_book")
                                .with("count", 1_i32),
                        )
                        .with("Page", 2_i32),
                    |name, out| assert!(out.contains_key("Book"), "{name}"),
                ),
                "minecraft:mob_spawner" => (
                    Compound::new()
                        .with("Delay", 10_i32)
                        .with("SpawnCount", 3_i32),
                    |name, out| {
                        assert_eq!(out.short("Delay"), Some(10), "{name}");
                        assert_eq!(out.short("SpawnCount"), Some(3), "{name}");
                        assert!(out.contains_key("SpawnPotentials"), "{name}");
                    },
                ),
                "minecraft:sculk_sensor" | "minecraft:calibrated_sculk_sensor" => (
                    Compound::new().with("last_vibration_frequency", 4_i32),
                    |name, out| {
                        assert_eq!(out.int("last_vibration_frequency"), Some(4), "{name}");
                        assert!(out.contains_key("listener"), "{name}");
                    },
                ),
                "minecraft:sculk_shrieker" => {
                    (Compound::new().with("warning_level", 2_i32), |name, out| {
                        assert_eq!(out.int("warning_level"), Some(2), "{name}");
                        assert!(out.contains_key("listener"), "{name}");
                    })
                }
                "minecraft:sculk_catalyst" => (
                    Compound::new()
                        .with("cursors", Tag::List(Vec::new()))
                        .with("keep", 1_i32),
                    |name, out| {
                        assert!(out.contains_key("cursors"), "{name}");
                        assert!(!out.contains_key("keep"), "{name}");
                    },
                ),
                "minecraft:sign" | "minecraft:hanging_sign" => (
                    Compound::new().with("is_waxed", 1_i32).with(
                        "front_text",
                        Compound::new().with(
                            "messages",
                            Tag::List(vec![
                                Tag::String("a".into()),
                                Tag::String(String::new()),
                                Tag::String(String::new()),
                                Tag::String(String::new()),
                            ]),
                        ),
                    ),
                    |name, out| {
                        assert_eq!(out.boolean("is_waxed"), Some(true), "{name}");
                        assert_eq!(
                            out.compound("front_text")
                                .and_then(|side| side.list("messages"))
                                .and_then(|lines| lines.first())
                                .and_then(Tag::as_str),
                            Some("a"),
                            "{name}"
                        );
                    },
                ),
                "minecraft:skull" => (
                    Compound::new()
                        .with("note_block_sound", "minecraft:block.note_block.harp")
                        .with("custom_name", "Skull"),
                    |name, out| {
                        assert_eq!(
                            out.string("note_block_sound"),
                            Some("minecraft:block.note_block.harp"),
                            "{name}"
                        );
                        assert_eq!(out.string("custom_name"), Some("Skull"), "{name}");
                    },
                ),
                "minecraft:structure_block" => (
                    Compound::new()
                        .with("name", "minecraft:example")
                        .with("author", "someone")
                        .with("metadata", "note"),
                    |name, out| {
                        assert_eq!(out.string("name"), Some("minecraft:example"), "{name}");
                        assert_eq!(out.string("author"), Some("someone"), "{name}");
                        assert_eq!(out.string("metadata"), Some("note"), "{name}");
                    },
                ),
                "minecraft:trial_spawner" => (
                    Compound::new()
                        .with("target_cooldown_length", 12_345_i32)
                        .with("total_mobs_spawned", 3_i32),
                    |name, out| {
                        assert_eq!(out.int("target_cooldown_length"), Some(12_345), "{name}");
                        assert_eq!(out.int("total_mobs_spawned"), Some(3), "{name}");
                    },
                ),
                "minecraft:vault" => (
                    Compound::new().with(
                        "config",
                        Compound::new().with("loot_table", "minecraft:chests/test_vault"),
                    ),
                    |name, out| {
                        assert_eq!(
                            out.compound("config").and_then(|c| c.string("loot_table")),
                            Some("minecraft:chests/test_vault"),
                            "{name}"
                        );
                    },
                ),
                "minecraft:creaking_heart" => (
                    Compound::new().with("creaking", Tag::IntArray(vec![1, 2, 3, 4])),
                    |name, out| {
                        assert_eq!(out.int_array("creaking"), Some(&[1, 2, 3, 4][..]), "{name}");
                    },
                ),
                "minecraft:jukebox" => (
                    Compound::new().with(
                        "RecordItem",
                        Compound::new()
                            .with("id", "minecraft:music_disc_cat")
                            .with("count", 1_i32),
                    ),
                    |name, out| {
                        assert_eq!(
                            out.compound("RecordItem").and_then(|i| i.string("id")),
                            Some("minecraft:music_disc_cat"),
                            "{name}"
                        );
                    },
                ),
                "minecraft:beacon" => (
                    Compound::new()
                        .with("primary_effect", "speed")
                        .with("secondary_effect", "minecraft:not_a_power")
                        .with("Levels", 3_i32)
                        .with("CustomName", "Beacon")
                        .with("lock", "locked"),
                    |name, out| {
                        assert_eq!(
                            out.string("primary_effect"),
                            Some("minecraft:speed"),
                            "{name}"
                        );
                        assert!(!out.contains_key("secondary_effect"), "{name}");
                        assert_eq!(out.int("Levels"), Some(3), "{name}");
                        assert_eq!(out.string("CustomName"), Some("Beacon"), "{name}");
                        assert_eq!(out.string("lock"), Some("locked"), "{name}");
                    },
                ),
                "minecraft:beehive" => (
                    Compound::new()
                        .with(
                            "bees",
                            Tag::List(vec![Tag::Compound(
                                Compound::new()
                                    .with(
                                        "entity_data",
                                        Compound::new().with("id", "minecraft:bee"),
                                    )
                                    .with("ticks_in_hive", 5_i32)
                                    .with("min_ticks_in_hive", 600_i32),
                            )]),
                        )
                        .with("flower_pos", Tag::IntArray(vec![1, 2, 3])),
                    |name, out| {
                        assert_eq!(out.list("bees").map(<[Tag]>::len), Some(1), "{name}");
                        assert_eq!(out.int_array("flower_pos"), Some(&[1, 2, 3][..]), "{name}");
                    },
                ),
                "minecraft:command_block" => (
                    Compound::new()
                        .with("Command", "say hi")
                        .with("SuccessCount", 2_i32)
                        .with("TrackOutput", 0_i32)
                        .with("LastOutput", "dropped")
                        .with("UpdateLastExecution", 1_i32)
                        .with("LastExecution", 42_i64)
                        .with("powered", 1_i32)
                        .with("conditionMet", 1_i32)
                        .with("auto", 1_i32),
                    |name, out| {
                        assert_eq!(out.string("Command"), Some("say hi"), "{name}");
                        assert_eq!(out.int("SuccessCount"), Some(2), "{name}");
                        assert_eq!(out.boolean("TrackOutput"), Some(false), "{name}");
                        assert!(!out.contains_key("LastOutput"), "{name}");
                        assert_eq!(out.boolean("UpdateLastExecution"), Some(true), "{name}");
                        assert_eq!(out.long("LastExecution"), Some(42), "{name}");
                        assert_eq!(out.boolean("powered"), Some(true), "{name}");
                        assert_eq!(out.boolean("conditionMet"), Some(true), "{name}");
                        assert_eq!(out.boolean("auto"), Some(true), "{name}");
                    },
                ),
                "minecraft:chiseled_bookshelf" => (
                    Compound::new()
                        .with("Items", items(&[(1, "minecraft:stone", 1)]))
                        .with("last_interacted_slot", 4_i32),
                    |name, out| {
                        assert_eq!(out.list("Items").map(<[Tag]>::len), Some(1), "{name}");
                        assert_eq!(out.int("last_interacted_slot"), Some(4), "{name}");
                    },
                ),
                "minecraft:shelf" => (
                    Compound::new()
                        .with("Items", items(&[(2, "minecraft:stone", 1)]))
                        .with("align_items_to_bottom", 1_i32),
                    |name, out| {
                        assert_eq!(out.list("Items").map(<[Tag]>::len), Some(1), "{name}");
                        assert_eq!(out.boolean("align_items_to_bottom"), Some(true), "{name}");
                    },
                ),
                "minecraft:conduit" => (
                    Compound::new().with("Target", Tag::IntArray(vec![5, 6, 7, 8])),
                    |name, out| {
                        assert_eq!(out.int_array("Target"), Some(&[5, 6, 7, 8][..]), "{name}");
                    },
                ),
                "minecraft:enchanting_table" => {
                    (Compound::new().with("CustomName", "Table"), |name, out| {
                        assert_eq!(out.string("CustomName"), Some("Table"), "{name}");
                    })
                }
                "minecraft:end_gateway" => (
                    Compound::new()
                        .with("Age", 200_i64)
                        .with("exit_portal", Tag::IntArray(vec![10, 64, -3]))
                        .with("ExactTeleport", 1_i32),
                    |name, out| {
                        assert_eq!(out.long("Age"), Some(200), "{name}");
                        assert_eq!(
                            out.int_array("exit_portal"),
                            Some(&[10, 64, -3][..]),
                            "{name}"
                        );
                        assert_eq!(out.boolean("ExactTeleport"), Some(true), "{name}");
                    },
                ),
                "minecraft:piston" => (
                    Compound::new()
                        .with("blockState", "minecraft:oak_planks")
                        .with("facing", Tag::Byte(1))
                        .with("progress", 0.5_f32)
                        .with("extending", 1_i32)
                        .with("source", 1_i32),
                    |name, out| {
                        assert_eq!(
                            out.string("blockState"),
                            Some("minecraft:oak_planks"),
                            "{name}"
                        );
                        assert_eq!(out.byte("facing"), Some(1), "{name}");
                        assert_eq!(out.float("progress"), Some(0.5), "{name}");
                        assert_eq!(out.boolean("extending"), Some(true), "{name}");
                        assert_eq!(out.boolean("source"), Some(true), "{name}");
                    },
                ),
                "minecraft:potent_sulfur" => {
                    (Compound::new().with("countdown", 77_i32), |name, out| {
                        assert_eq!(out.int("countdown"), Some(77), "{name}");
                    })
                }
                "minecraft:test_block" => (
                    Compound::new()
                        .with("mode", "log")
                        .with("message", "hello")
                        .with("powered", 1_i32),
                    |name, out| {
                        assert_eq!(out.string("mode"), Some("log"), "{name}");
                        assert_eq!(out.string("message"), Some("hello"), "{name}");
                        assert_eq!(out.boolean("powered"), Some(true), "{name}");
                    },
                ),
                "minecraft:test_instance_block" => (
                    Compound::new()
                        .with(
                            "data",
                            Compound::new()
                                .with("test", "minecraft:example")
                                .with("size", Tag::IntArray(vec![4, 5, 6]))
                                .with("rotation", "clockwise_90")
                                .with("ignore_entities", 1_i32)
                                .with("status", "running"),
                        )
                        .with(
                            "errors",
                            Tag::List(vec![Tag::Compound(
                                Compound::new()
                                    .with("pos", Tag::IntArray(vec![1, 2, 3]))
                                    .with("text", "oops"),
                            )]),
                        ),
                    |name, out| {
                        let data = out
                            .compound("data")
                            .unwrap_or_else(|| panic!("{name}: data"));
                        assert_eq!(data.string("test"), Some("minecraft:example"), "{name}");
                        assert_eq!(data.int_array("size"), Some(&[4, 5, 6][..]), "{name}");
                        assert_eq!(data.string("rotation"), Some("clockwise_90"), "{name}");
                        assert_eq!(data.boolean("ignore_entities"), Some(true), "{name}");
                        assert_eq!(data.string("status"), Some("running"), "{name}");
                        assert_eq!(out.list("errors").map(<[Tag]>::len), Some(1), "{name}");
                    },
                ),
                "minecraft:bell"
                | "minecraft:ender_chest"
                | "minecraft:end_portal"
                | "minecraft:daylight_detector"
                | "minecraft:copper_golem_statue" => {
                    (Compound::new().with("not_owned", 1_i32), |name, out| {
                        assert!(!out.contains_key("not_owned"), "{name}: no own saved keys");
                    })
                }
                other => panic!("no test data for block entity kind {other}"),
            };
            let out = saved_template_entity(id, &template, BlockPos::new(3, 64, -2));
            check(name, &out);
            assert_eq!(out.string("id"), Some(name), "{name}: id");
            assert_eq!(out.int("x"), Some(3), "{name}: x");
            assert_eq!(out.int("y"), Some(64), "{name}: y");
            assert_eq!(out.int("z"), Some(-2), "{name}: z");
            assert!(out.compound("components").is_some(), "{name}: components");
        }
    }

    #[test]
    fn jukebox_keeps_the_playlist_position_only_in_26_4() {
        let template = Compound::new().with("playlist_position", 7_i32);
        let in_26_4 = plank_data::game_data::with_version(plank_data::GameVersion::V26_4, || {
            saved("minecraft:jukebox", &template)
        });
        assert_eq!(in_26_4.int("playlist_position"), Some(7));
        let in_26_3 = plank_data::game_data::with_version(plank_data::GameVersion::V26_3, || {
            saved("minecraft:jukebox", &template)
        });
        assert!(!in_26_3.contains_key("playlist_position"));
    }

    #[test]
    fn an_unknown_kind_keeps_its_raw_data() {
        let template = Compound::new()
            .with("id", "minecraft:future_block")
            .with("x", 99_i32)
            .with("y", 100_i32)
            .with("z", 101_i32)
            .with("custom", 42_i32)
            .with("nested", Compound::new().with("key", "value"));
        let out = saved_template_entity(u32::MAX, &template, BlockPos::new(1, 2, 3));
        assert_eq!(out.string("id"), Some("minecraft:future_block"));
        assert_eq!(out.int("x"), Some(1));
        assert_eq!(out.int("y"), Some(2));
        assert_eq!(out.int("z"), Some(3));
        assert_eq!(out.int("custom"), Some(42));
        assert_eq!(
            out.compound("nested").and_then(|c| c.string("key")),
            Some("value")
        );
    }
}
