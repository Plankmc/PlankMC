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

use super::brewing::{self, BrewingLive};
use super::campfire::{self, CampfireLive};
use super::creaking_heart::CreakingHeartLive;
use super::furnace::{self, FurnaceLive};
use super::hopper::{self, HopperLive};
use super::lectern::LecternLive;
use super::sculk::SculkLive;
use super::spawner::Spawner;
use super::trial_spawner::TrialSpawner;
use super::vault::{VaultConfig, VaultServerData, VaultSharedData};
use crate::blocks::families::block_entity::kind_name;
use crate::container::block_entity::{ContainerContents, write_items};

/// The saved compound of the block entity of type `kind` after loading the template NBT
/// `template` at `pos`, as `BlockEntity.loadWithComponents` then `saveWithFullMetadata` does.
pub fn saved_template_entity(kind: u32, template: &Compound, pos: BlockPos) -> Compound {
    let name = kind_name(kind);
    let mut out = Compound::new();
    match name {
        "minecraft:barrel"
        | "minecraft:chest"
        | "minecraft:trapped_chest"
        | "minecraft:dispenser"
        | "minecraft:dropper"
        | "minecraft:shulker_box"
        | "minecraft:crafter" => {
            base_container(template, &mut out);
            let size = if matches!(
                name,
                "minecraft:dispenser" | "minecraft:dropper" | "minecraft:crafter"
            ) {
                9
            } else {
                27
            };
            randomizable_items(template, &mut out, size, name == "minecraft:shulker_box");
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
        "minecraft:bell" | "minecraft:copper_golem_statue" | "minecraft:ender_chest" => {}
        _ => {}
    }
    let components = template.compound("components").cloned().unwrap_or_default();
    out.insert("components", Tag::Compound(components));
    out.insert("id", Tag::String(name.to_owned()));
    out.insert("x", Tag::Int(pos.x));
    out.insert("y", Tag::Int(pos.y));
    out.insert("z", Tag::Int(pos.z));
    out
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
        .map(encode_components)
        .unwrap_or_else(|| vec![Tag::String(String::new()); 4]);
    let filtered = source
        .and_then(|side| side.list("filtered_messages"))
        .filter(|lines| lines.len() == 4)
        .map(encode_components)
        .unwrap_or_else(|| messages.clone());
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
