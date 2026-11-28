//! Structure entities (M12 layer 7, package N): the mobs, minecarts and decorations that
//! structures spawn while a chunk is decorated, as the entity NBT vanilla saves into the proto
//! chunk (`WorldGenRegion.addFreshEntity` → `ProtoChunk.addEntity` → `Entity.save`).
//!
//! Two sources feed [`FeatureLevel::add_entity`](crate::feature::level::FeatureLevel::add_entity):
//!
//! * **template entities** (`StructureTemplate.placeEntities`): the template's saved entity is
//!   loaded and saved again ((`spawn_template_entities`)). Loading drops the keys the current
//!   version no longer reads (`HandItems`, `HurtByTimestamp`, `Leashed`, ...) and saving adds
//!   the keys each type always writes, so [`normalize`] rebuilds that form. Jigsaw pieces also
//!   run `finalizeSpawn(STRUCTURE)` on mobs.
//! * **legacy spawns**: the swamp hut's witch and cat, the monument's elder guardians, the
//!   mansion's illagers and allays, the mineshaft's chest minecarts and the ocean ruins'
//!   drowned, built fresh by the functions below.
//!
//! `finalizeSpawn` draws from the level random (`WorldGenRegion.getRandom`) in vanilla's order,
//! so every later reader of that random stays in step: the follow-range bonus and handedness
//! of every mob, the variant and sound-variant picks of cats, pigs and cows, sheep colours,
//! horse variants and attributes, and the zombie family's loot, baby, door and equipment
//! rolls. The difficulty is a new world's (`easy`, at time 0, never inhabited), whose special
//! multiplier is 0, so the difficulty-scaled rolls are drawn but never succeed.
//!
//! Known gaps, all documented where they occur:
//!
//! * values vanilla draws from the **entity's own random** (seeded per entity, so not
//!   reproducible even in vanilla): a zombie's reinforcement chance and knockback bonus. Plank
//!   draws them from a random seeded by the entity's position, so drowned and zombie
//!   villagers never match the official server's NBT exactly;
//! * attribute order: vanilla saves attributes in its hash map's order, which depends on
//!   identity hashes; [`ATTRIBUTE_ORDER`] is the order observed on the official server and
//!   holds for every type here except the zombie family;
//! * the moon phase and game time are those of a new world (day 0: full moon), so variant
//!   picks that depend on the moon (`all_black` cats outside swamp huts) and a camel's
//!   `LastPoseTick` (`max(0, game time - 53)`, so 0) assume generation at time 0;
//! * rare jockeys (a baby zombie's chicken, a drowned's zombie nautilus) are rolled but not
//!   spawned.

use plank_game::loot::random::RandomSource;
use plank_nbt::{Compound, Tag};
use plank_types::BlockPos;

use super::template::PlacedEntity;
use crate::feature::level::FeatureLevel;
use crate::random::Random;

/// The spread of `Mob.finalizeSpawn`'s follow-range bonus (vanilla's literal, one ulp above
/// `0.11485`).
#[allow(clippy::excessive_precision)]
const FOLLOW_RANGE_SPREAD: f64 = 0.114_850_000_000_000_01;

/// `Mob.RANDOM_SPAWN_BONUS_ID`.
const RANDOM_SPAWN_BONUS: &str = "minecraft:random_spawn_bonus";

/// The order the official server writes attributes in (the iteration order of its attribute
/// map for these attributes). Attributes not listed follow, in their loaded order.
pub const ATTRIBUTE_ORDER: &[&str] = &[
    "minecraft:attack_knockback",
    "minecraft:follow_range",
    "minecraft:armor",
    "minecraft:jump_strength",
    "minecraft:armor_toughness",
    "minecraft:spawn_reinforcements",
    "minecraft:max_health",
    "minecraft:knockback_resistance",
    "minecraft:movement_speed",
    "minecraft:attack_damage",
];

/// Keys an entity load no longer reads (older data versions, Bukkit and Paper extras): they
/// are gone after the load and save a spawn makes.
const OBSOLETE_KEYS: &[&str] = &[
    "UUID",
    "HurtByTimestamp",
    "Dimension",
    "Leashed",
    "HandItems",
    "ArmorItems",
    "HandDropChances",
    "ArmorDropChances",
    "Riches",
    "Willing",
    "CatType",
    "OwnerUUID",
    "Attributes",
    "Spigot.ticksLived",
    "Bukkit.updateLevel",
    "Bukkit.Aware",
    "Paper.SpawnReason",
    "Paper.Origin",
    "Paper.OriginWorld",
    "WorldUUIDLeast",
    "WorldUUIDMost",
];

/// The type families a spawned entity belongs to, with the defaults its save always writes.
#[derive(Debug, Clone, Copy)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "one flag per vanilla class in the entity's hierarchy"
)]
struct Kind {
    /// A `LivingEntity`.
    living: bool,
    /// A `Mob` (has `finalizeSpawn`).
    mob: bool,
    /// An `AgeableMob`.
    ageable: bool,
    /// An `Animal` (`InLove`).
    animal: bool,
    /// The default `max_health` base (the health of a fresh entity).
    max_health: f32,
    /// The default `follow_range` base.
    follow_range: f64,
}

const fn living(max_health: f32) -> Kind {
    Kind {
        living: true,
        mob: false,
        ageable: false,
        animal: false,
        max_health,
        follow_range: 16.0,
    }
}

const fn mob(max_health: f32, follow_range: f64) -> Kind {
    Kind {
        living: true,
        mob: true,
        ageable: false,
        animal: false,
        max_health,
        follow_range,
    }
}

const fn animal(max_health: f32) -> Kind {
    Kind {
        living: true,
        mob: true,
        ageable: true,
        animal: true,
        max_health,
        follow_range: 16.0,
    }
}

const ENTITY: Kind = Kind {
    living: false,
    mob: false,
    ageable: false,
    animal: false,
    max_health: 0.0,
    follow_range: 0.0,
};

/// The family of entity type `id`; `None` for types Plank does not model (kept as loaded, minus
/// the obsolete keys).
fn kind(id: &str) -> Option<Kind> {
    Some(match id {
        "minecraft:villager" => Kind {
            ageable: true,
            ..mob(20.0, 16.0)
        },
        "minecraft:zombie_villager"
        | "minecraft:drowned"
        | "minecraft:zombie"
        | "minecraft:husk" => mob(20.0, 35.0),
        "minecraft:witch" => mob(26.0, 16.0),
        "minecraft:evoker" | "minecraft:vindicator" | "minecraft:pillager" => mob(24.0, 12.0),
        "minecraft:elder_guardian" => mob(80.0, 16.0),
        "minecraft:allay" => mob(20.0, 16.0),
        "minecraft:iron_golem" => mob(100.0, 16.0),
        "minecraft:cat" | "minecraft:pig" | "minecraft:cow" => animal(10.0),
        "minecraft:sheep" => animal(8.0),
        "minecraft:horse" => animal(15.0),
        "minecraft:camel" => animal(32.0),
        "minecraft:armor_stand" => living(20.0),
        "minecraft:chest_minecart" | "minecraft:cushion" => ENTITY,
        _ => return None,
    })
}

fn doubles(values: [f64; 3]) -> Tag {
    Tag::List(values.into_iter().map(Tag::Double).collect())
}

fn insert_default(nbt: &mut Compound, key: &str, value: impl Into<Tag>) {
    if !nbt.contains_key(key) {
        nbt.insert(key, value.into());
    }
}

/// The keys every save writes for `kind`, added where missing.
fn add_defaults(nbt: &mut Compound, id: &str, kind: Kind) {
    insert_default(nbt, "Air", 300i16);
    insert_default(nbt, "Fire", 0i16);
    insert_default(nbt, "Invulnerable", false);
    insert_default(nbt, "Motion", doubles([0.0; 3]));
    insert_default(nbt, "OnGround", false);
    insert_default(nbt, "PortalCooldown", 0i32);
    insert_default(nbt, "Rotation", Tag::List(vec![Tag::Float(0.0); 2]));
    insert_default(nbt, "fall_distance", 0.0f64);
    if kind.living {
        insert_default(nbt, "AbsorptionAmount", 0.0f32);
        insert_default(
            nbt,
            "Brain",
            Compound::new().with("memories", Compound::new()),
        );
        insert_default(nbt, "DeathTime", 0i16);
        insert_default(nbt, "FallFlying", false);
        insert_default(nbt, "Health", kind.max_health);
        insert_default(nbt, "HurtTime", 0i16);
        insert_default(nbt, "attributes", Tag::List(Vec::new()));
        insert_default(nbt, "current_impulse_context_reset_grace_time", 0i32);
    }
    if kind.mob {
        insert_default(nbt, "CanPickUpLoot", false);
        insert_default(nbt, "LeftHanded", false);
        insert_default(nbt, "PersistenceRequired", false);
    }
    if kind.ageable {
        insert_default(nbt, "Age", 0i32);
        insert_default(nbt, "AgeLocked", false);
        insert_default(nbt, "ForcedAge", 0i32);
    }
    if kind.animal {
        insert_default(nbt, "InLove", 0i32);
    }
    add_type_defaults(nbt, id);
}

/// The keys the type's own `addAdditionalSaveData` always writes, added where missing.
fn add_type_defaults(nbt: &mut Compound, id: &str) {
    let villager_data = || {
        Compound::new()
            .with("level", 1i32)
            .with("profession", "minecraft:none")
            .with("type", "minecraft:plains")
    };
    match id {
        "minecraft:villager" => {
            // A stored `VillagerData` marks the villager finalized (its type is kept).
            let finalized = nbt.contains_key("VillagerData");
            insert_default(nbt, "VillagerDataFinalized", finalized);
            insert_default(nbt, "VillagerData", villager_data());
            insert_default(nbt, "FoodLevel", 0i8);
            insert_default(nbt, "Gossips", Tag::List(Vec::new()));
            insert_default(nbt, "Inventory", Tag::List(Vec::new()));
            insert_default(nbt, "LastGossipDecay", 0i64);
            insert_default(nbt, "LastRestock", 0i64);
            insert_default(nbt, "RestocksToday", 0i32);
            insert_default(nbt, "Xp", 0i32);
        }
        "minecraft:zombie_villager"
        | "minecraft:drowned"
        | "minecraft:zombie"
        | "minecraft:husk" => {
            insert_default(nbt, "CanBreakDoors", false);
            insert_default(nbt, "IsBaby", false);
            insert_default(nbt, "DrownedConversionTime", -1i32);
            insert_default(nbt, "InWaterTime", -1i32);
            if id == "minecraft:zombie_villager" {
                let finalized = nbt.contains_key("VillagerData");
                insert_default(nbt, "VillagerDataFinalized", finalized);
                insert_default(nbt, "VillagerData", villager_data());
                insert_default(nbt, "ConversionTime", -1i32);
                insert_default(nbt, "Xp", 0i32);
            }
        }
        "minecraft:witch" | "minecraft:evoker" | "minecraft:vindicator" | "minecraft:pillager" => {
            insert_default(nbt, "CanJoinRaid", false);
            insert_default(nbt, "PatrolLeader", false);
            insert_default(nbt, "Patrolling", false);
            insert_default(nbt, "Wave", 0i32);
            if id == "minecraft:evoker" {
                insert_default(nbt, "SpellTicks", 0i32);
            }
        }
        "minecraft:allay" => {
            insert_default(nbt, "DuplicationCooldown", 0i64);
            insert_default(nbt, "Inventory", Tag::List(Vec::new()));
            insert_default(
                nbt,
                "listener",
                Compound::new()
                    .with("event_delay", 0i32)
                    .with("selector", Compound::new().with("tick", -1i64)),
            );
        }
        "minecraft:iron_golem" => {
            insert_default(nbt, "PlayerCreated", false);
            insert_default(nbt, "anger_end_time", -1i64);
        }
        "minecraft:cat" => {
            insert_default(nbt, "CollarColor", 14i8);
            insert_default(nbt, "Sitting", false);
            insert_default(nbt, "variant", "minecraft:black");
            insert_default(nbt, "sound_variant", "minecraft:classic");
        }
        "minecraft:pig" | "minecraft:cow" => {
            insert_default(nbt, "variant", "minecraft:temperate");
            insert_default(nbt, "sound_variant", "minecraft:classic");
        }
        "minecraft:sheep" => {
            insert_default(nbt, "Color", 0i8);
            insert_default(nbt, "Sheared", false);
        }
        "minecraft:horse" | "minecraft:camel" => {
            insert_default(nbt, "Bred", false);
            insert_default(nbt, "EatingHaystack", false);
            // A camel is always tame (`Camel.isTamed`).
            insert_default(nbt, "Tame", id == "minecraft:camel");
            insert_default(nbt, "Temper", 0i32);
            if id == "minecraft:horse" {
                insert_default(nbt, "Variant", 0i32);
            } else {
                insert_default(nbt, "LastPoseTick", 0i64);
            }
        }
        "minecraft:armor_stand" => {
            insert_default(nbt, "DisabledSlots", 0i32);
            insert_default(nbt, "Invisible", false);
            insert_default(nbt, "NoBasePlate", false);
            insert_default(nbt, "ShowArms", false);
            insert_default(nbt, "Small", false);
        }
        "minecraft:chest_minecart" => {
            insert_default(nbt, "FlippedRotation", false);
            insert_default(nbt, "HasTicked", true);
        }
        _ => {}
    }
}

/// A trade offer as the current codec writes it: fields at their default are left out.
fn normalize_offer(offer: &mut Compound) {
    let defaults: [(&str, Tag); 7] = [
        ("uses", Tag::Int(0)),
        ("maxUses", Tag::Int(4)),
        ("rewardExp", Tag::Byte(1)),
        ("specialPrice", Tag::Int(0)),
        ("demand", Tag::Int(0)),
        ("priceMultiplier", Tag::Float(0.0)),
        ("xp", Tag::Int(1)),
    ];
    for (key, default) in defaults {
        if offer.get(key) == Some(&default) {
            offer.remove(key);
        }
    }
}

/// Rebuilds the form a loaded-then-saved entity has: obsolete keys dropped, renamed keys moved,
/// empty equipment slots removed, trade offers and attributes in the current codec's form,
/// and the keys the type always writes added.
pub fn normalize(mut nbt: Compound) -> Compound {
    for key in OBSOLETE_KEYS {
        nbt.remove(key);
    }
    for (old, new) in [("food_level", "FoodLevel"), ("lastRestock", "LastRestock")] {
        if let Some(value) = nbt.remove(old) {
            insert_default(&mut nbt, new, value);
        }
    }
    if let Some(Tag::Compound(equipment)) = nbt.get_mut("equipment") {
        equipment.retain(|_, item| !matches!(item, Tag::Compound(slot) if slot.is_empty()));
        if equipment.is_empty() {
            nbt.remove("equipment");
        }
    }
    if let Some(Tag::Compound(offers)) = nbt.get_mut("Offers")
        && let Some(Tag::List(recipes)) = offers.get_mut("Recipes")
    {
        for recipe in recipes {
            if let Tag::Compound(recipe) = recipe {
                normalize_offer(recipe);
            }
        }
    }
    let id = nbt.string("id").unwrap_or_default().to_owned();
    if let Some(kind) = kind(&id) {
        add_defaults(&mut nbt, &id, kind);
    }
    sort_attributes(&mut nbt);
    nbt
}

/// Puts the attributes in [`ATTRIBUTE_ORDER`].
fn sort_attributes(nbt: &mut Compound) {
    if let Some(Tag::List(attributes)) = nbt.get_mut("attributes") {
        let rank = |tag: &Tag| match tag {
            Tag::Compound(attribute) => attribute
                .string("id")
                .and_then(|id| ATTRIBUTE_ORDER.iter().position(|known| *known == id))
                .unwrap_or(ATTRIBUTE_ORDER.len()),
            _ => ATTRIBUTE_ORDER.len(),
        };
        attributes.sort_by_key(rank);
    }
}

/// The attribute `id`'s entry, created with `base` when missing (`getInstance`).
fn attribute<'n>(nbt: &'n mut Compound, id: &str, base: f64) -> &'n mut Compound {
    if !matches!(nbt.get("attributes"), Some(Tag::List(_))) {
        nbt.insert("attributes", Tag::List(Vec::new()));
    }
    let Some(Tag::List(attributes)) = nbt.get_mut("attributes") else {
        unreachable!("the attribute list was just inserted");
    };
    let index = attributes
        .iter()
        .position(|tag| matches!(tag, Tag::Compound(a) if a.string("id") == Some(id)));
    let index = index.unwrap_or_else(|| {
        attributes.push(Tag::Compound(
            Compound::new().with("base", base).with("id", id),
        ));
        attributes.len() - 1
    });
    match &mut attributes[index] {
        Tag::Compound(attribute) => attribute,
        _ => unreachable!("the attribute was matched as a compound"),
    }
}

fn has_modifier(attribute: &Compound, id: &str) -> bool {
    attribute.list("modifiers").is_some_and(|modifiers| {
        modifiers
            .iter()
            .any(|m| matches!(m, Tag::Compound(m) if m.string("id") == Some(id)))
    })
}

/// `addOrReplacePermanentModifier`.
fn set_modifier(attribute: &mut Compound, id: &str, amount: f64, operation: &str) {
    let modifier = Compound::new()
        .with("amount", amount)
        .with("id", id)
        .with("operation", operation);
    let mut modifiers = match attribute.remove("modifiers") {
        Some(Tag::List(modifiers)) => modifiers,
        _ => Vec::new(),
    };
    modifiers.retain(|m| !matches!(m, Tag::Compound(m) if m.string("id") == Some(id)));
    modifiers.push(Tag::Compound(modifier));
    attribute.insert("modifiers", Tag::List(modifiers));
}

/// `Mob.finalizeSpawn`: the follow-range bonus (unless one is stored) and the handedness.
fn mob_finalize(random: &mut Random, nbt: &mut Compound, kind: Kind) {
    let range = attribute(nbt, "minecraft:follow_range", kind.follow_range);
    if !has_modifier(range, RANDOM_SPAWN_BONUS) {
        let bonus = random.triangle(0.0, FOLLOW_RANGE_SPREAD);
        set_modifier(range, RANDOM_SPAWN_BONUS, bonus, "add_multiplied_base");
    }
    let left_handed = random.next_float() < 0.05;
    nbt.insert("LeftHanded", left_handed);
}

/// The vanilla order of a registry's entries for the variant picks.
const CAT_VARIANTS: &[&str] = &[
    "minecraft:all_black",
    "minecraft:black",
    "minecraft:british_shorthair",
    "minecraft:calico",
    "minecraft:jellie",
    "minecraft:persian",
    "minecraft:ragdoll",
    "minecraft:red",
    "minecraft:siamese",
    "minecraft:tabby",
    "minecraft:white",
];
const CAT_SOUND_VARIANTS: &[&str] = &["minecraft:classic", "minecraft:royal"];
const PIG_SOUND_VARIANTS: &[&str] = &["minecraft:big", "minecraft:classic", "minecraft:mini"];
const COW_SOUND_VARIANTS: &[&str] = &["minecraft:classic", "minecraft:moody"];

fn pick<'v>(random: &mut Random, values: &[&'v str]) -> &'v str {
    let len = i32::try_from(values.len()).unwrap_or(1);
    let index = usize::try_from(random.next_int_bounded(len)).unwrap_or(0);
    values[index.min(values.len() - 1)]
}

/// Whether the biome with network id `biome` is in biome tag `tag`.
fn biome_in(biome: u32, tag: &str) -> bool {
    plank_data::tags::registry_tag("minecraft:worldgen/biome", tag)
        .is_some_and(|tag| tag.contains(biome))
}

/// The farm-animal climate of a biome: warm, cold or temperate.
fn farm_climate(biome: u32) -> &'static str {
    if biome_in(biome, "minecraft:spawns_warm_variant_farm_animals") {
        "minecraft:warm"
    } else if biome_in(biome, "minecraft:spawns_cold_variant_farm_animals") {
        "minecraft:cold"
    } else {
        "minecraft:temperate"
    }
}

/// `SheepColorSpawnRules.getSheepColor` as a dye id (`DyeColor.getId`).
fn sheep_color(random: &mut Random, climate: &str) -> i8 {
    const WHITE: i8 = 0;
    const PINK: i8 = 6;
    const GRAY: i8 = 7;
    const LIGHT_GRAY: i8 = 8;
    const BROWN: i8 = 12;
    const BLACK: i8 = 15;
    // Four single colours (weights 5, 5, 5, 3), then the common colour (82): itself 499 times
    // in 500, pink once.
    let (singles, common) = match climate {
        "minecraft:warm" => ([GRAY, LIGHT_GRAY, WHITE, BLACK], BROWN),
        "minecraft:cold" => ([LIGHT_GRAY, GRAY, WHITE, BROWN], BLACK),
        _ => ([BLACK, GRAY, LIGHT_GRAY, BROWN], WHITE),
    };
    let roll = random.next_int_bounded(100);
    let single = match roll {
        0..5 => Some(singles[0]),
        5..10 => Some(singles[1]),
        10..15 => Some(singles[2]),
        15..18 => Some(singles[3]),
        _ => None,
    };
    single.unwrap_or_else(|| {
        if random.next_int_bounded(500) < 499 {
            common
        } else {
            PINK
        }
    })
}

/// A random for the values vanilla draws from the entity's own (unseeded) random, seeded from
/// the entity's position so generation stays deterministic.
fn entity_random(nbt: &Compound) -> Random {
    let pos = nbt.list("Pos").map_or([0.0; 3], |pos| {
        let get = |i: usize| pos.get(i).and_then(Tag::to_double).unwrap_or(0.0);
        [get(0), get(1), get(2)]
    });
    let seed = pos.iter().fold(0x0005_DEEC_E66Di64, |seed, value| {
        seed.wrapping_mul(31)
            .wrapping_add(value.to_bits().cast_signed())
    });
    Random::legacy(seed)
}

/// `SpecialDates.isHalloween()` (October 20 to November 3), from the system clock in UTC.
fn is_halloween() -> bool {
    let Ok(elapsed) = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH) else {
        return false;
    };
    let days = i64::try_from(elapsed.as_secs() / 86_400).unwrap_or(0);
    // Civil date from days since 1970-01-01 (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    (month == 10 && day >= 20) || (month == 11 && day <= 3)
}

fn equipment_slot_empty(nbt: &Compound, slot: &str) -> bool {
    !matches!(nbt.get("equipment"), Some(Tag::Compound(e)) if e.contains_key(slot))
}

fn set_equipment(nbt: &mut Compound, slot: &str, item: &str) {
    if !matches!(nbt.get("equipment"), Some(Tag::Compound(_))) {
        nbt.insert("equipment", Compound::new());
    }
    if let Some(Tag::Compound(equipment)) = nbt.get_mut("equipment") {
        equipment.insert(slot, Compound::new().with("count", 1i32).with("id", item));
    }
}

fn set_drop_chance(nbt: &mut Compound, slot: &str, chance: f32) {
    if !matches!(nbt.get("drop_chances"), Some(Tag::Compound(_))) {
        nbt.insert("drop_chances", Compound::new());
    }
    if let Some(Tag::Compound(chances)) = nbt.get_mut("drop_chances") {
        chances.insert(slot, chance);
    }
}

/// `Zombie.finalizeSpawn` (and `Drowned`'s additions) after `Mob.finalizeSpawn`.
fn zombie_finalize(level: &mut FeatureLevel<'_>, nbt: &mut Compound, id: &str, pos: BlockPos) {
    let drowned = id == "minecraft:drowned";
    let random = level.region_random();
    // Loot pick-up, baby odds: the special multiplier is 0, so only the baby roll can succeed.
    let _ = random.next_float();
    let baby = random.next_float() < 0.05;
    if baby {
        nbt.insert("IsBaby", true);
        let speed = attribute(nbt, "minecraft:movement_speed", 0.23);
        set_modifier(speed, "minecraft:baby", 0.5, "add_multiplied_base");
        // Jockeys: no chicken is ever near (a generation region lists no entities); a new
        // chicken jockey (one in 400 babies) is not spawned.
        if random.next_float() >= 0.05 {
            let _ = random.next_float();
        }
    }
    let _ = random.next_float(); // can break doors
    if drowned {
        if random.next_float() > 0.9 {
            let item = if random.next_int_bounded(16) < 10 {
                "minecraft:trident"
            } else {
                "minecraft:fishing_rod"
            };
            set_equipment(nbt, "mainhand", item);
        }
    } else {
        // `Mob.populateDefaultEquipmentSlots` (no armour at multiplier 0), then the weapon roll
        // (not hard difficulty: 1 in 100).
        let _ = random.next_float();
        if random.next_float() < 0.01 {
            let item = match random.next_int_bounded(6) {
                0 => "minecraft:iron_sword",
                1 => "minecraft:iron_spear",
                _ => "minecraft:iron_shovel",
            };
            set_equipment(nbt, "mainhand", item);
        }
    }
    // The weapon's enchantment roll happens only when the hand holds something.
    if !equipment_slot_empty(nbt, "mainhand") {
        let _ = random.next_float();
    }
    if equipment_slot_empty(nbt, "head") && is_halloween() && random.next_float() < 0.25 {
        let head = if random.next_float() < 0.1 {
            "minecraft:jack_o_lantern"
        } else {
            "minecraft:carved_pumpkin"
        };
        set_equipment(nbt, "head", head);
        set_drop_chance(nbt, "head", 0.0);
    }
    // `handleAttributes` draws from the entity's own random (see the module docs).
    let mut own = entity_random(nbt);
    let reinforcements = own.next_double() * f64::from(0.1f32);
    attribute(nbt, "minecraft:spawn_reinforcements", 0.0).insert("base", reinforcements);
    let knockback = own.next_double() * f64::from(0.05f32);
    let resistance = attribute(nbt, "minecraft:knockback_resistance", 0.0);
    set_modifier(resistance, RANDOM_SPAWN_BONUS, knockback, "add_value");
    if drowned {
        let random = level.region_random();
        if equipment_slot_empty(nbt, "offhand") && random.next_float() < 0.03 {
            set_equipment(nbt, "offhand", "minecraft:nautilus_shell");
            set_drop_chance(nbt, "offhand", 2.0);
        }
        let trident = matches!(
            nbt.get("equipment"),
            Some(Tag::Compound(e)) if e.compound("mainhand").and_then(|m| m.string("id"))
                == Some("minecraft:trident")
        );
        if trident {
            // A zombie nautilus mount is not spawned (a documented gap); the roll is made.
            let _ = level.region_random().next_float() < 0.5
                && !baby
                && !biome_in(level.biome(pos), "minecraft:more_frequent_drowned_spawns");
        }
    }
}

/// `VillagerType.byBiome`.
fn villager_type(biome: u32) -> &'static str {
    let name = plank_data::registry::synced_registry("minecraft:worldgen/biome")
        .and_then(|registry| registry.entry(biome))
        .unwrap_or("minecraft:plains");
    match name.trim_start_matches("minecraft:") {
        "badlands" | "desert" | "eroded_badlands" | "wooded_badlands" => "minecraft:desert",
        "bamboo_jungle" | "jungle" | "sparse_jungle" => "minecraft:jungle",
        "savanna_plateau" | "savanna" | "windswept_savanna" => "minecraft:savanna",
        "deep_frozen_ocean" | "frozen_ocean" | "frozen_river" | "ice_spikes" | "snowy_beach"
        | "snowy_taiga" | "snowy_plains" | "grove" | "snowy_slopes" | "frozen_peaks"
        | "jagged_peaks" => "minecraft:snow",
        "swamp" | "mangrove_swamp" => "minecraft:swamp",
        "old_growth_spruce_taiga"
        | "old_growth_pine_taiga"
        | "windswept_gravelly_hills"
        | "windswept_hills"
        | "taiga"
        | "windswept_forest" => "minecraft:taiga",
        _ => "minecraft:plains",
    }
}

/// The block position of an entity (`blockPosition()`: its position floored).
#[allow(clippy::cast_possible_truncation)] // Java's `Mth.floor`
fn block_position(nbt: &Compound) -> BlockPos {
    let pos = nbt.list("Pos").unwrap_or(&[]);
    let get = |i: usize| {
        pos.get(i)
            .and_then(Tag::to_double)
            .map_or(0, |value| value.floor() as i32)
    };
    BlockPos::new(get(0), get(1), get(2))
}

/// Where the spawn happens, for the variant conditions that look at structures.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Place {
    /// Anywhere else.
    Elsewhere,
    /// Inside a structure of `#minecraft:cats_spawn_as_black` (swamp huts).
    BlackCatStructure,
}

/// `finalizeSpawn(level, difficulty, STRUCTURE, null)` for the mob `nbt` describes, drawing
/// from the level random in vanilla's order. Non-mobs and unknown types are left alone.
pub fn finalize_spawn(level: &mut FeatureLevel<'_>, nbt: &mut Compound, place: Place) {
    let id = nbt.string("id").unwrap_or_default().to_owned();
    let Some(kind) = kind(&id) else {
        return;
    };
    if !kind.mob {
        return;
    }
    let pos = block_position(nbt);
    match id.as_str() {
        "minecraft:villager" => {
            if nbt.get("VillagerDataFinalized") != Some(&Tag::Byte(1)) {
                let villager_type = villager_type(level.biome(pos));
                if let Some(Tag::Compound(data)) = nbt.get_mut("VillagerData") {
                    data.insert("type", villager_type);
                }
                nbt.insert("VillagerDataFinalized", true);
            }
            mob_finalize(level.region_random(), nbt, kind);
        }
        "minecraft:zombie_villager"
        | "minecraft:drowned"
        | "minecraft:zombie"
        | "minecraft:husk" => {
            mob_finalize(level.region_random(), nbt, kind);
            zombie_finalize(level, nbt, &id, pos);
        }
        "minecraft:witch" | "minecraft:evoker" | "minecraft:pillager" => {
            // `Raider`: a structure spawn can join raids; never a patrol leader.
            nbt.insert("CanJoinRaid", true);
            mob_finalize(level.region_random(), nbt, kind);
        }
        "minecraft:vindicator" => {
            nbt.insert("CanJoinRaid", true);
            mob_finalize(level.region_random(), nbt, kind);
            set_equipment(nbt, "mainhand", "minecraft:iron_axe");
            // The axe's enchantment roll (never succeeds at multiplier 0).
            let _ = level.region_random().next_float();
        }
        "minecraft:cat" => {
            // `AgeableMob` with fresh group data (size 0) does not roll for a baby.
            mob_finalize(level.region_random(), nbt, kind);
            let random = level.region_random();
            // Priority 1: `all_black` inside a black-cat structure; otherwise priority 0:
            // `all_black` under a bright moon (a new world's full moon) and every other cat.
            let variant = if place == Place::BlackCatStructure {
                pick(random, &CAT_VARIANTS[..1])
            } else {
                pick(random, CAT_VARIANTS)
            };
            nbt.insert("variant", variant);
            nbt.insert("sound_variant", pick(random, CAT_SOUND_VARIANTS));
        }
        "minecraft:pig" | "minecraft:cow" => {
            let climate = farm_climate(level.biome(pos));
            let random = level.region_random();
            // The single highest-priority match for the climate.
            nbt.insert("variant", pick(random, &[climate]));
            let sounds = if id == "minecraft:pig" {
                PIG_SOUND_VARIANTS
            } else {
                COW_SOUND_VARIANTS
            };
            nbt.insert("sound_variant", pick(random, sounds));
            mob_finalize(random, nbt, kind);
        }
        "minecraft:sheep" => {
            let climate = farm_climate(level.biome(pos));
            let random = level.region_random();
            nbt.insert("Color", sheep_color(random, climate));
            mob_finalize(random, nbt, kind);
        }
        "minecraft:horse" => {
            let random = level.region_random();
            let variant = random.next_int_bounded(7);
            let markings = random.next_int_bounded(5);
            nbt.insert("Variant", (variant & 255) | ((markings << 8) & 0xff00));
            // `Horse.randomizeAttributes`.
            let health = 15 + random.next_int_bounded(8) + random.next_int_bounded(9);
            let speed = (f64::from(0.45f32)
                + random.next_double() * 0.3
                + random.next_double() * 0.3
                + random.next_double() * 0.3)
                * 0.25;
            let jump = f64::from(0.4f32)
                + random.next_double() * 0.2
                + random.next_double() * 0.2
                + random.next_double() * 0.2;
            attribute(nbt, "minecraft:max_health", 15.0).insert("base", f64::from(health));
            attribute(nbt, "minecraft:movement_speed", 0.225).insert("base", speed);
            attribute(nbt, "minecraft:jump_strength", 0.7).insert("base", jump);
            mob_finalize(random, nbt, kind);
        }
        _ => mob_finalize(level.region_random(), nbt, kind),
    }
    sort_attributes(nbt);
}

/// Spawns the entities a template placement produced: each one loaded and saved
/// ([`normalize`]), finalized when the placement asks for it, and stored in its chunk.
pub(crate) fn spawn_template_entities(level: &mut FeatureLevel<'_>, entities: &[PlacedEntity]) {
    for entity in entities {
        let mut nbt = normalize(entity.nbt.clone());
        if entity.finalize_spawn {
            finalize_spawn(level, &mut nbt, Place::Elsewhere);
        }
        level.add_entity(nbt);
    }
}

/// A fresh entity of type `id` at `(x, y, z)` facing `(yaw, pitch)`, persistent when a
/// structure spawns it (`setPersistenceRequired`).
fn fresh(id: &str, (x, y, z): (f64, f64, f64), persistent: bool) -> Compound {
    let mut nbt = Compound::new()
        .with("id", id)
        .with("Pos", doubles([x, y, z]));
    if persistent {
        nbt.insert("PersistenceRequired", true);
    }
    normalize(nbt)
}

/// The bottom centre of a block (`snapTo(BlockPos)` and the legacy spawns' `x + 0.5, y, z + 0.5`).
fn bottom_centre(pos: BlockPos) -> (f64, f64, f64) {
    (
        f64::from(pos.x) + 0.5,
        f64::from(pos.y),
        f64::from(pos.z) + 0.5,
    )
}

/// A persistent mob spawned by a structure at the bottom centre of `pos` and finalized:
/// `create`, `setPersistenceRequired`, `snapTo`, `finalizeSpawn(STRUCTURE)`.
pub fn structure_mob(
    level: &mut FeatureLevel<'_>,
    id: &str,
    pos: BlockPos,
    place: Place,
) -> Compound {
    let mut nbt = fresh(id, bottom_centre(pos), true);
    finalize_spawn(level, &mut nbt, place);
    nbt
}

/// The swamp hut's witch.
pub fn witch(level: &mut FeatureLevel<'_>, pos: BlockPos) -> Compound {
    structure_mob(level, "minecraft:witch", pos, Place::Elsewhere)
}

/// The swamp hut's cat (an `all_black` cat: swamp huts are black-cat structures).
pub fn swamp_hut_cat(level: &mut FeatureLevel<'_>, pos: BlockPos) -> Compound {
    structure_mob(level, "minecraft:cat", pos, Place::BlackCatStructure)
}

/// An ocean ruin's drowned.
pub fn drowned(level: &mut FeatureLevel<'_>, pos: BlockPos) -> Compound {
    structure_mob(level, "minecraft:drowned", pos, Place::Elsewhere)
}

/// A mineshaft's chest minecart at the centre of `pos` with its loot table and seed.
pub fn chest_minecart(pos: BlockPos, loot_table: &str, seed: i64) -> Compound {
    let centre = (
        f64::from(pos.x) + 0.5,
        f64::from(pos.y) + 0.5,
        f64::from(pos.z) + 0.5,
    );
    let mut nbt = fresh("minecraft:chest_minecart", centre, false);
    nbt.insert("LootTable", loot_table);
    if seed != 0 {
        nbt.insert("LootTableSeed", seed);
    }
    nbt
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn template_villager_loses_old_keys_and_gains_the_current_ones() {
        let nbt = Compound::new()
            .with("id", "minecraft:villager")
            .with("UUID", vec![1, 2, 3, 4])
            .with("HurtByTimestamp", 0i32)
            .with("food_level", 3i8)
            .with("HandItems", Tag::List(vec![]))
            .with(
                "VillagerData",
                Compound::new().with("type", "minecraft:desert"),
            )
            .with(
                "Offers",
                Compound::new().with(
                    "Recipes",
                    Tag::List(vec![Tag::Compound(
                        Compound::new()
                            .with("maxUses", 7i32)
                            .with("uses", 0i32)
                            .with("rewardExp", true),
                    )]),
                ),
            );
        let saved = normalize(nbt);
        assert!(!saved.contains_key("UUID"));
        assert!(!saved.contains_key("HurtByTimestamp"));
        assert!(!saved.contains_key("HandItems"));
        assert_eq!(saved.get("FoodLevel"), Some(&Tag::Byte(3)));
        assert_eq!(saved.get("VillagerDataFinalized"), Some(&Tag::Byte(1)));
        assert_eq!(saved.get("Health"), Some(&Tag::Float(20.0)));
        let recipe = &saved.compound("Offers").unwrap().list("Recipes").unwrap()[0];
        assert_eq!(
            recipe,
            &Tag::Compound(Compound::new().with("maxUses", 7i32))
        );
    }

    #[test]
    fn attributes_follow_the_server_order() {
        let attribute = |id: &str| Tag::Compound(Compound::new().with("base", 0.0).with("id", id));
        let nbt = Compound::new().with("id", "minecraft:pig").with(
            "attributes",
            Tag::List(vec![
                attribute("minecraft:max_health"),
                attribute("minecraft:follow_range"),
                attribute("minecraft:attack_knockback"),
            ]),
        );
        let saved = normalize(nbt);
        let ids: Vec<&str> = saved
            .list("attributes")
            .unwrap()
            .iter()
            .filter_map(|tag| match tag {
                Tag::Compound(a) => a.string("id"),
                _ => None,
            })
            .collect();
        assert_eq!(
            ids,
            [
                "minecraft:attack_knockback",
                "minecraft:follow_range",
                "minecraft:max_health"
            ]
        );
    }

    #[test]
    fn sheep_colours_follow_the_weights() {
        let mut random = Random::legacy(1);
        let mut white = 0;
        for _ in 0..1000 {
            if sheep_color(&mut random, "minecraft:temperate") == 0 {
                white += 1;
            }
        }
        assert!((750..900).contains(&white), "{white}");
    }
}
