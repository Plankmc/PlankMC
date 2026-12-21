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
//! horse variants and attributes, and the zombie family's loot, baby, door, armour, weapon and
//! enchantment rolls and the vindicator's axe enchantment roll.
//!
//! The generation facts come from the region's environment (`WorldGenRegion`): the level's
//! difficulty, overworld clock time and moon brightness, with no inhabited time, give the local
//! difficulty of the difficulty-scaled rolls; the moon brightness decides whether `all_black`
//! joins the cat variants outside swamp huts (at least 0.9) and the game time sets a camel's
//! `LastPoseTick` (`max(0, game time - 53)`). A region nobody configured carries a new world's
//! facts (easy, time 0, full moon), whose special multiplier is 0.
//!
//! Known gaps, all documented where they occur:
//!
//! * values vanilla draws from the **entity's own random** (seeded per entity, so not
//!   reproducible even in vanilla): a zombie's reinforcement chance, knockback and follow-range
//!   bonuses and leader roll. Plank draws them from a random seeded by the entity's position,
//!   so drowned and zombie villagers never match the official server's NBT exactly;
//! * attribute order: vanilla saves attributes in its hash map's order, which depends on
//!   identity hashes; [`ATTRIBUTE_ORDER`] is the order observed on the official server and
//!   holds for every type here except the zombie family;
//! * a hit enchantment roll enchants nothing on this path (it writes item NBT only), so the
//!   `minecraft:mob_spawn_equipment` provider's own draws are missing;
//! * a drowned's zombie nautilus mount is rolled but not spawned.
//!
//! A baby of the zombie family that rolls a new chicken jockey (one baby in 400: a generation
//! region lists no chicken to mount) spawns it as vanilla does: the chicken is created at the
//! zombie with its yaw, finalized (`JOCKEY`: variant, sound variant, `Mob`'s rolls), made a
//! jockey and saved into the proto chunk with the zombie as its passenger, as the zombie stood
//! at that moment. The zombie's remaining rolls still draw, but a passenger is not saved again
//! (`ProtoChunk.addEntity`), so the chicken's compound replaces the zombie's.

use plank_game::loot::random::RandomSource;
use plank_game::world::BlockWorld as _;
use plank_game::world::difficulty::DifficultyInstance;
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
        "minecraft:piglin" => mob(16.0, 16.0),
        "minecraft:piglin_brute" => mob(50.0, 12.0),
        "minecraft:hoglin" => animal(40.0),
        "minecraft:evoker" | "minecraft:vindicator" | "minecraft:pillager" => mob(24.0, 12.0),
        "minecraft:elder_guardian" => mob(80.0, 16.0),
        "minecraft:allay" => mob(20.0, 16.0),
        "minecraft:iron_golem" => mob(100.0, 16.0),
        "minecraft:cat" | "minecraft:pig" | "minecraft:cow" => animal(10.0),
        "minecraft:chicken" => animal(4.0),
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
#[allow(clippy::too_many_lines, reason = "one arm per entity type")]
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
        "minecraft:piglin" | "minecraft:piglin_brute" | "minecraft:hoglin" => {
            // `AbstractPiglin` and `Hoglin` save the zombification state; the piglin adds its
            // own keys.
            insert_default(nbt, "IsImmuneToZombification", false);
            insert_default(nbt, "TimeInOverworld", 0i32);
            match id {
                "minecraft:piglin" => {
                    insert_default(nbt, "IsBaby", false);
                    insert_default(nbt, "CannotHunt", false);
                    insert_default(nbt, "Inventory", Tag::List(Vec::new()));
                }
                "minecraft:hoglin" => insert_default(nbt, "CannotBeHunted", false),
                _ => {}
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
        "minecraft:chicken" => {
            // The constructor's egg timer, from the entity's own random (see the module docs).
            let egg_time = entity_random(nbt).next_int_bounded(6000) + 6000;
            insert_default(nbt, "EggLayTime", egg_time);
            insert_default(nbt, "IsChickenJockey", false);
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
const CHICKEN_SOUND_VARIANTS: &[&str] = &["minecraft:classic", "minecraft:picky"];

fn pick<'v>(random: &mut Random, values: &[&'v str]) -> &'v str {
    let len = i32::try_from(values.len()).unwrap_or(1);
    let index = usize::try_from(random.next_int_bounded(len)).unwrap_or(0);
    values[index.min(values.len() - 1)]
}

/// Whether the biome with network id `biome` is in biome tag `tag`.
fn biome_in(biome: u32, tag: &str) -> bool {
    plank_data::tags::canonical_tag_contains(
        plank_data::game_data::current(),
        "minecraft:worldgen/biome",
        tag,
        biome,
    )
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

/// `Zombie.finalizeSpawn` (and `Drowned`'s additions) after `Mob.finalizeSpawn`, at the
/// region's generation difficulty. Returns the new jockey chicken, which then carries the
/// zombie (see the module documentation).
fn zombie_finalize(
    level: &FeatureLevel<'_>,
    random: &mut Random,
    nbt: &mut Compound,
    id: &str,
    pos: BlockPos,
) -> Option<Compound> {
    let drowned = id == "minecraft:drowned";
    let multiplier = generation_difficulty(level).special_multiplier();
    let hard = level_difficulty(level) == HARD;
    let mut vehicle = None;
    if random.next_float() < 0.55 * multiplier {
        nbt.insert("CanPickUpLoot", true);
    }
    let baby = random.next_float() < 0.05;
    if baby {
        nbt.insert("IsBaby", true);
        let speed = attribute(nbt, "minecraft:movement_speed", 0.23);
        set_modifier(speed, "minecraft:baby", 0.5, "add_multiplied_base");
        // Jockeys: no chicken is ever near (a generation region lists no entities), so only
        // the second roll can make one: a new chicken.
        if random.next_float() >= 0.05 && random.next_float() < 0.05 {
            vehicle = Some(new_jockey_chicken(level, random, nbt));
        }
    }
    if random.next_float() < multiplier * 0.1 {
        nbt.insert("CanBreakDoors", true);
    }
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
        // `Mob.populateDefaultEquipmentSlots`, then the weapon roll (1 in 20 on hard, else 1
        // in 100).
        populate_armour(random, nbt, multiplier, hard);
        let chance = if hard { 0.05 } else { 0.01 };
        if random.next_float() < chance {
            let item = match random.next_int_bounded(6) {
                0 => "minecraft:iron_sword",
                1 => "minecraft:iron_spear",
                _ => "minecraft:iron_shovel",
            };
            set_equipment(nbt, "mainhand", item);
        }
    }
    enchantment_rolls(random, nbt, multiplier);
    if equipment_slot_empty(nbt, "head") && is_halloween() && random.next_float() < 0.25 {
        let head = if random.next_float() < 0.1 {
            "minecraft:jack_o_lantern"
        } else {
            "minecraft:carved_pumpkin"
        };
        set_equipment(nbt, "head", head);
        set_drop_chance(nbt, "head", 0.0);
    }
    zombie_attributes(nbt, multiplier);
    if drowned {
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
            let _ = random.next_float() < 0.5
                && !baby
                && !biome_in(level.biome(pos), "minecraft:more_frequent_drowned_spawns");
        }
    }
    vehicle
}

/// The chicken a baby zombie rolled to ride (`Zombie.finalizeSpawn`'s new jockey): created at
/// the zombie with its yaw, `Chicken.finalizeSpawn(JOCKEY)` from the region random (variant,
/// sound variant, then `Mob`'s rolls; a fresh group spawns no baby), made a jockey and saved
/// with the zombie, as it is now, as its passenger.
fn new_jockey_chicken(
    level: &FeatureLevel<'_>,
    random: &mut Random,
    zombie: &Compound,
) -> Compound {
    let pos = zombie.list("Pos").map_or([0.0; 3], |pos| {
        let get = |i: usize| pos.get(i).and_then(Tag::to_double).unwrap_or(0.0);
        [get(0), get(1), get(2)]
    });
    let yaw = zombie
        .list("Rotation")
        .and_then(|rotation| rotation.first())
        .and_then(|yaw| match yaw {
            Tag::Float(yaw) => Some(*yaw),
            _ => None,
        })
        .unwrap_or(0.0);
    let mut chicken = fresh("minecraft:chicken", (pos[0], pos[1], pos[2]), false);
    chicken.insert(
        "Rotation",
        Tag::List(vec![Tag::Float(yaw), Tag::Float(0.0)]),
    );
    let climate = farm_climate(level.biome(block_position(&chicken)));
    chicken.insert("variant", pick(random, &[climate]));
    chicken.insert("sound_variant", pick(random, CHICKEN_SOUND_VARIANTS));
    if let Some(kind) = kind("minecraft:chicken") {
        mob_finalize(random, &mut chicken, kind);
    }
    chicken.insert("IsChickenJockey", true);
    let mut rider = zombie.clone();
    sort_attributes(&mut rider);
    chicken.insert("Passengers", Tag::List(vec![Tag::Compound(rider)]));
    sort_attributes(&mut chicken);
    chicken
}

/// `Zombie.handleAttributes`, from the entity's own random (see the module docs): the
/// reinforcement chance, the knockback bonus, the follow-range bonus and the leader roll.
fn zombie_attributes(nbt: &mut Compound, multiplier: f32) {
    let mut own = entity_random(nbt);
    let reinforcements = own.next_double() * f64::from(0.1f32);
    attribute(nbt, "minecraft:spawn_reinforcements", 0.0).insert("base", reinforcements);
    let knockback = own.next_double() * f64::from(0.05f32);
    let resistance = attribute(nbt, "minecraft:knockback_resistance", 0.0);
    set_modifier(resistance, RANDOM_SPAWN_BONUS, knockback, "add_value");
    let follow = own.next_double() * 1.5 * f64::from(multiplier);
    if follow > 1.0 {
        let range = attribute(nbt, "minecraft:follow_range", 35.0);
        set_modifier(
            range,
            "minecraft:zombie_random_spawn_bonus",
            follow,
            "add_multiplied_total",
        );
    }
    if own.next_float() < multiplier * 0.05 {
        let bonus = own.next_double() * 0.25 + 0.5;
        let chance = attribute(nbt, "minecraft:spawn_reinforcements", 0.0);
        set_modifier(chance, LEADER_BONUS, bonus, "add_value");
        let health_bonus = own.next_double() * 3.0 + 1.0;
        let health = attribute(nbt, "minecraft:max_health", 20.0);
        let base = health.double("base").unwrap_or(20.0);
        set_modifier(health, LEADER_BONUS, health_bonus, "add_multiplied_total");
        // `setHealth(getMaxHealth())`.
        #[allow(clippy::cast_possible_truncation, reason = "health is a float")]
        nbt.insert("Health", (base * (1.0 + health_bonus)) as f32);
        nbt.insert("CanBreakDoors", true);
    }
}

/// The difficulty id of the generating level (`level.getDifficulty()`, the generation facts).
fn level_difficulty(level: &FeatureLevel<'_>) -> i32 {
    level.facts().difficulty
}

/// The id of hard difficulty.
const HARD: i32 = 3;

/// `Zombie.LEADER_ZOMBIE_BONUS_ID`.
const LEADER_BONUS: &str = "minecraft:leader_zombie_bonus";

/// `WorldGenRegion.getCurrentDifficultyAt`: [`FeatureLevel::difficulty`] (the generation
/// facts' difficulty, overworld clock time and moon brightness, no inhabited time).
fn generation_difficulty(level: &FeatureLevel<'_>) -> DifficultyInstance {
    level.difficulty()
}

/// `Mob.populateDefaultEquipmentSlots`: below `0.15 × multiplier` the mob gets armour of a
/// tier (`nextInt(3)` plus three `< 0.1087` upgrades: leather, copper, golden, chainmail,
/// iron, diamond) from the head down, each slot after the first first rolling to stop (`< 0.1`
/// on hard, 0.25 otherwise). Occupied slots are kept.
fn populate_armour(random: &mut Random, nbt: &mut Compound, multiplier: f32, hard: bool) {
    const TIERS: [&str; 6] = [
        "leather",
        "copper",
        "golden",
        "chainmail",
        "iron",
        "diamond",
    ];
    if random.next_float() >= 0.15 * multiplier {
        return;
    }
    let mut tier = random.next_int_bounded(3);
    for _ in 0..3 {
        if random.next_float() < 0.1087 {
            tier += 1;
        }
    }
    let material = TIERS[usize::try_from(tier).unwrap_or(0).min(TIERS.len() - 1)];
    let stop = if hard { 0.1 } else { 0.25 };
    for (index, (slot, piece)) in [
        ("head", "helmet"),
        ("chest", "chestplate"),
        ("legs", "leggings"),
        ("feet", "boots"),
    ]
    .into_iter()
    .enumerate()
    {
        if index > 0 && random.next_float() < stop {
            break;
        }
        if equipment_slot_empty(nbt, slot) {
            set_equipment(nbt, slot, &format!("minecraft:{material}_{piece}"));
        }
    }
}

/// `Mob.populateDefaultEquipmentEnchantments`: one roll per filled slot, the main hand at
/// `0.25 × multiplier` then feet, legs, chest and head at `0.5 ×`. A hit enchants nothing on
/// this path (it writes item NBT only): the runtime spawn path applies the
/// `minecraft:mob_spawn_equipment` provider (`plank_game::entity::mob::spawn`), worldgen does
/// not.
fn enchantment_rolls(random: &mut Random, nbt: &Compound, multiplier: f32) {
    for (slot, chance) in [
        ("mainhand", 0.25),
        ("feet", 0.5),
        ("legs", 0.5),
        ("chest", 0.5),
        ("head", 0.5),
    ] {
        if !equipment_slot_empty(nbt, slot) {
            let _hit = random.next_float() < chance * multiplier;
        }
    }
}

/// `Mob.enchantSpawnedWeapon` for a filled main hand: whether the roll (`0.25 × special
/// multiplier`) hits. See [`enchantment_rolls`] for what a hit does not do yet.
fn weapon_enchantment_roll(random: &mut Random, difficulty: DifficultyInstance) -> bool {
    random.next_float() < 0.25 * difficulty.special_multiplier()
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
#[allow(clippy::too_many_lines, reason = "one arm per entity type")]
pub fn finalize_spawn(
    level: &FeatureLevel<'_>,
    random: &mut Random,
    nbt: &mut Compound,
    place: Place,
) {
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
            mob_finalize(random, nbt, kind);
        }
        "minecraft:zombie_villager"
        | "minecraft:drowned"
        | "minecraft:zombie"
        | "minecraft:husk" => {
            mob_finalize(random, nbt, kind);
            if let Some(chicken) = zombie_finalize(level, random, nbt, &id, pos) {
                // The rider was saved inside its vehicle; the level keeps only the chicken.
                *nbt = chicken;
                return;
            }
        }
        "minecraft:witch" | "minecraft:evoker" => {
            // `Raider`: a structure spawn can join raids; never a patrol leader.
            nbt.insert("CanJoinRaid", true);
            mob_finalize(random, nbt, kind);
        }
        "minecraft:pillager" => {
            // `Pillager.finalizeSpawn`: the crossbow, then the enchantment rolls (the main
            // hand, the extra 1 in 300 crossbow roll, the armour slots), then the raider part
            // and `Mob`'s.
            let multiplier = generation_difficulty(level).special_multiplier();
            set_equipment(nbt, "mainhand", "minecraft:crossbow");
            let _hit = random.next_float() < 0.25 * multiplier;
            let _provider = random.next_int_bounded(300) == 0;
            for slot in ["feet", "legs", "chest", "head"] {
                if !equipment_slot_empty(nbt, slot) {
                    let _hit = random.next_float() < 0.5 * multiplier;
                }
            }
            nbt.insert("CanJoinRaid", true);
            mob_finalize(random, nbt, kind);
        }
        "minecraft:piglin" => piglin_finalize(level, random, nbt, kind),
        "minecraft:piglin_brute" => {
            // `PiglinBruteAi.initMemories` (the home at the spawn block, in the nether where
            // bastions generate), then the golden axe; no draws but `Mob`'s.
            set_memory(
                nbt,
                "minecraft:home",
                Compound::new()
                    .with("dimension", "minecraft:the_nether")
                    .with("pos", Tag::IntArray(vec![pos.x, pos.y, pos.z]))
                    .into(),
                None,
            );
            set_equipment(nbt, "mainhand", "minecraft:golden_axe");
            mob_finalize(random, nbt, kind);
        }
        "minecraft:hoglin" => {
            // `Hoglin.finalizeSpawn`: a baby one time in five, whatever the reason.
            let baby_roll = random.next_float() < 0.2;
            let was_baby = nbt.int("Age").is_some_and(|age| age < 0);
            if baby_roll {
                nbt.insert("Age", -24_000i32);
                if !was_baby {
                    // `ageBoundaryReached`: a baby's attack damage.
                    attribute(nbt, "minecraft:attack_damage", 6.0).insert("base", 0.5f64);
                }
            }
            mob_finalize(random, nbt, kind);
        }
        "minecraft:vindicator" => {
            nbt.insert("CanJoinRaid", true);
            mob_finalize(random, nbt, kind);
            set_equipment(nbt, "mainhand", "minecraft:iron_axe");
            // The axe's enchantment roll at the generation difficulty.
            let difficulty = generation_difficulty(level);
            let _hit = weapon_enchantment_roll(random, difficulty);
        }
        "minecraft:cat" => {
            let bright_moon = level.facts().moon_brightness >= 0.9;
            // `AgeableMob` with fresh group data (size 0) does not roll for a baby.
            mob_finalize(random, nbt, kind);
            // Priority 1: `all_black` inside a black-cat structure; otherwise priority 0:
            // `all_black` under a bright moon (brightness at least 0.9: a full moon) and
            // every other cat.
            let variant = if place == Place::BlackCatStructure {
                pick(random, &CAT_VARIANTS[..1])
            } else if bright_moon {
                pick(random, CAT_VARIANTS)
            } else {
                pick(random, &CAT_VARIANTS[1..])
            };
            nbt.insert("variant", variant);
            nbt.insert("sound_variant", pick(random, CAT_SOUND_VARIANTS));
        }
        "minecraft:pig" | "minecraft:cow" => {
            let climate = farm_climate(level.biome(pos));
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
            nbt.insert("Color", sheep_color(random, climate));
            mob_finalize(random, nbt, kind);
        }
        "minecraft:horse" => {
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
        "minecraft:camel" => {
            // `Camel.finalizeSpawn`: fully standing as of the generation time.
            let pose_tick = level.game_time().saturating_sub(53).max(0);
            nbt.insert("LastPoseTick", pose_tick);
            mob_finalize(random, nbt, kind);
        }
        _ => mob_finalize(random, nbt, kind),
    }
    sort_attributes(nbt);
}

/// `Piglin.finalizeSpawn` for the reason `STRUCTURE`: no baby or weapon roll, `PiglinAi
/// .initMemories` (`hunted_recently` for 30 to 120 seconds), a golden armour roll per slot for
/// an adult, the enchantment rolls, then `Mob`'s part.
fn piglin_finalize(level: &FeatureLevel<'_>, random: &mut Random, nbt: &mut Compound, kind: Kind) {
    let multiplier = generation_difficulty(level).special_multiplier();
    let random = level.region_random();
    let ttl = i64::from(random.next_int_between_inclusive(600, 2400));
    set_memory(nbt, "minecraft:hunted_recently", true.into(), Some(ttl));
    if nbt.get("IsBaby") != Some(&Tag::Byte(1)) {
        for (slot, item) in [
            ("head", "minecraft:golden_helmet"),
            ("chest", "minecraft:golden_chestplate"),
            ("legs", "minecraft:golden_leggings"),
            ("feet", "minecraft:golden_boots"),
        ] {
            if random.next_float() < 0.1 {
                set_equipment(nbt, slot, item);
            }
        }
    }
    enchantment_rolls(random, nbt, multiplier);
    mob_finalize(random, nbt, kind);
}

/// Stores a brain memory the way a save writes it (`value`, and `ttl` for an expiring one).
fn set_memory(nbt: &mut Compound, key: &str, value: Tag, ttl: Option<i64>) {
    if !matches!(nbt.get("Brain"), Some(Tag::Compound(_))) {
        nbt.insert("Brain", Compound::new());
    }
    let Some(Tag::Compound(brain)) = nbt.get_mut("Brain") else {
        return;
    };
    if !matches!(brain.get("memories"), Some(Tag::Compound(_))) {
        brain.insert("memories", Compound::new());
    }
    if let Some(Tag::Compound(memories)) = brain.get_mut("memories") {
        let mut entry = Compound::new().with("value", value);
        if let Some(ttl) = ttl {
            entry.insert("ttl", Tag::Long(ttl));
        }
        memories.insert(key, entry);
    }
}

/// Spawns the entities a template placement produced: each one loaded and saved
/// ([`normalize`]), finalized when the placement asks for it, and stored in its chunk.
/// Finalization draws from the placement's own `random` in a recording (live)
/// placement — the live level random, as a command's placement draws — and from the
/// region random while generating, as the decoration paths always have.
pub(crate) fn spawn_template_entities(
    level: &mut FeatureLevel<'_>,
    entities: &[PlacedEntity],
    random: &mut Random,
) {
    for entity in entities {
        let mut nbt = normalize(entity.nbt.clone());
        if entity.finalize_spawn {
            if level.records_writes() {
                finalize_spawn(level, random, &mut nbt, Place::Elsewhere);
            } else {
                // Generation: the region random (the decoration stream's other twin),
                // exactly as the decoration paths have always drawn it.
                let mut region = std::mem::replace(level.region_random(), Random::legacy(0));
                finalize_spawn(level, &mut region, &mut nbt, Place::Elsewhere);
                *level.region_random() = region;
            }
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
    // A legacy structure spawn finalizes from the region random (the generation
    // stream), as it always has.
    let mut random = std::mem::replace(level.region_random(), Random::legacy(0));
    finalize_spawn(level, &mut random, &mut nbt, place);
    *level.region_random() = random;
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
        plank_mojang::testing::install_templates().expect("official server jar");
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
        plank_mojang::testing::install_templates().expect("official server jar");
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
        plank_mojang::testing::install_templates().expect("official server jar");
        let mut random = Random::legacy(1);
        let mut white = 0;
        for _ in 0..1000 {
            if sheep_color(&mut random, "minecraft:temperate") == 0 {
                white += 1;
            }
        }
        assert!((750..900).contains(&white), "{white}");
    }

    /// Runs `body` on a one-chunk generation region reading the generation facts `facts`
    /// adjusts from a new world's (the generator's `with_facts`).
    fn with_region(
        facts: impl FnOnce(&mut plank_ports::GenerationFacts),
        body: impl FnOnce(&mut FeatureLevel<'_>),
    ) {
        let dimension = plank_data::dimension::dimension_type("minecraft:overworld").unwrap();
        let origin = plank_types::ChunkPos::new(0, 0);
        let mut chunks = rustc_hash::FxHashMap::default();
        chunks.insert(
            origin,
            crate::feature::level::ProtoChunk::new(plank_world::Chunk::empty(origin, dimension, 0)),
        );
        let fallback = |_: i32, _: i32, _: i32| 0;
        let mut generation = plank_ports::GenerationFacts::default();
        facts(&mut generation);
        let mut level =
            FeatureLevel::new(&mut chunks, origin, 1, 63, &fallback).with_facts(generation);
        body(&mut level);
    }

    /// Hard, after day 63, under a full moon: effective 3.75, special multiplier 0.875.
    fn late_hard(facts: &mut plank_ports::GenerationFacts) {
        facts.difficulty = 3;
        facts.day_time = 1_600_000;
        facts.moon_brightness = 1.0;
    }

    fn mob(level: &mut FeatureLevel<'_>, id: &str, seed: i64, place: Place) -> Compound {
        *level.region_random() = Random::legacy(seed);
        structure_mob(level, id, BlockPos::new(3, 64, 3), place)
    }

    /// Well-spread seeds (neighbouring seeds give almost the same first draw).
    fn seeds(count: usize) -> Vec<i64> {
        let mut source = Random::legacy(1);
        (0..count).map(|_| source.next_long()).collect()
    }

    fn has_slot(nbt: &Compound, slot: &str) -> bool {
        !equipment_slot_empty(nbt, slot)
    }

    #[test]
    fn m11b_new_region_carries_a_new_worlds_generation_facts() {
        plank_mojang::testing::install_templates().expect("official server jar");
        with_region(
            |_| {},
            |level| {
                use plank_game::world::BlockWorld as _;

                let difficulty = generation_difficulty(level);
                assert_eq!(difficulty.base, 1);
                assert_eq!(difficulty.special_multiplier(), 0.0);
                // Day 0 is a full moon.
                assert_eq!(level.context_ref().environment.moon_brightness, 1.0);
            },
        );
        with_region(late_hard, |level| {
            let difficulty = generation_difficulty(level);
            assert!((difficulty.effective_difficulty() - 3.75).abs() < 1e-6);
            assert!((difficulty.special_multiplier() - 0.875).abs() < 1e-6);
        });
    }

    /// One source of truth: the facts the generator hands the region (CG's
    /// `set_generation_facts`, then `with_facts`) are what the structure mobs read, and the
    /// region's environment mirrors them for the game code.
    #[test]
    fn m11b_structure_mobs_read_the_generators_facts() {
        use plank_game::world::BlockWorld as _;
        plank_mojang::testing::install_templates().expect("official server jar");

        with_region(
            |facts| {
                late_hard(facts);
                facts.moon_brightness = 0.25;
                facts.game_time = 1_234_567;
            },
            |level| {
                assert_eq!(level_difficulty(level), 3);
                assert_eq!(
                    generation_difficulty(level),
                    DifficultyInstance::new(3, 1_600_000, 0, 0.25)
                );
                let environment = level.context_ref().environment;
                assert_eq!(
                    (
                        environment.difficulty,
                        environment.day_time,
                        environment.moon_brightness
                    ),
                    (3, 1_600_000, 0.25)
                );
                assert_eq!(level.game_time(), 1_234_567);
                // Not a bright moon: no cat outside a black-cat structure is all black.
                for seed in seeds(200) {
                    let cat = mob(level, "minecraft:cat", seed, Place::Elsewhere);
                    assert_ne!(cat.string("variant"), Some("minecraft:all_black"));
                }
            },
        );
    }

    #[test]
    fn m11b_cats_outside_black_cat_structures_follow_the_moon() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let mut black = [0, 0];
        for (index, moon) in [0.75f32, 1.0].into_iter().enumerate() {
            with_region(
                |facts| facts.moon_brightness = moon,
                |level| {
                    for seed in seeds(300) {
                        let cat = mob(level, "minecraft:cat", seed, Place::Elsewhere);
                        if cat.string("variant") == Some("minecraft:all_black") {
                            black[index] += 1;
                        }
                        let hut = mob(level, "minecraft:cat", seed, Place::BlackCatStructure);
                        assert_eq!(hut.string("variant"), Some("minecraft:all_black"));
                    }
                },
            );
        }
        assert_eq!(black[0], 0);
        assert!(black[1] > 0);
    }

    #[test]
    fn m11b_zombie_generation_rolls_use_the_actual_difficulty() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let multiplier = 0.875f32;
        let mut loot = 0;
        let mut armoured = 0;
        with_region(late_hard, |level| {
            for seed in seeds(400) {
                let zombie = mob(level, "minecraft:zombie_villager", seed, Place::Elsewhere);
                let mut replay = Random::legacy(seed);
                let _ = replay.triangle(0.0, FOLLOW_RANGE_SPREAD);
                let _ = replay.next_float();
                let expected = replay.next_float() < 0.55 * multiplier;
                assert_eq!(
                    zombie.get("CanPickUpLoot"),
                    Some(&Tag::Byte(i8::from(expected)))
                );
                loot += i32::from(expected);
                armoured += i32::from(has_slot(&zombie, "head"));
            }
        });
        assert!(loot > 0);
        assert!(armoured > 0);
        with_region(
            |_| {},
            |level| {
                for seed in seeds(400) {
                    let zombie = mob(level, "minecraft:zombie_villager", seed, Place::Elsewhere);
                    assert_eq!(zombie.get("CanPickUpLoot"), Some(&Tag::Byte(0)));
                    assert!(!has_slot(&zombie, "chest"));
                }
            },
        );
    }

    /// A baby zombie whose second jockey roll passes rides a new chicken: the level keeps the
    /// chicken (a jockey, finalized, at the zombie with its yaw) carrying the zombie as it was
    /// when it mounted (baby, before the door and equipment rolls).
    #[test]
    fn m11b_generated_baby_zombie_rides_a_new_jockey_chicken() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let mut found = 0;
        with_region(late_hard, |level| {
            for seed in seeds(20_000) {
                let spawned = mob(level, "minecraft:zombie", seed, Place::Elsewhere);
                if spawned.string("id") != Some("minecraft:chicken") {
                    assert_ne!(spawned.string("id"), None);
                    continue;
                }
                found += 1;
                assert_eq!(spawned.get("IsChickenJockey"), Some(&Tag::Byte(1)));
                assert_ne!(spawned.get("PersistenceRequired"), Some(&Tag::Byte(1)));
                assert!(CHICKEN_SOUND_VARIANTS.contains(&spawned.string("sound_variant").unwrap()));
                let climate = farm_climate(level.biome(BlockPos::new(3, 64, 3)));
                assert_eq!(spawned.string("variant"), Some(climate));
                assert!(spawned.contains_key("LeftHanded"));
                let riders = spawned.list("Passengers").unwrap();
                assert_eq!(riders.len(), 1);
                let Tag::Compound(rider) = &riders[0] else {
                    panic!("a passenger compound");
                };
                assert_eq!(rider.string("id"), Some("minecraft:zombie"));
                assert_eq!(rider.get("IsBaby"), Some(&Tag::Byte(1)));
                assert_eq!(rider.get("PersistenceRequired"), Some(&Tag::Byte(1)));
                assert_eq!(rider.get("CanBreakDoors"), Some(&Tag::Byte(0)));
                assert_eq!(rider.list("Pos"), spawned.list("Pos"));
            }
        });
        assert!(found > 0, "no seed made a chicken jockey");
    }

    #[test]
    fn m11b_armour_by_difficulty_draws_like_the_runtime() {
        plank_mojang::testing::install_templates().expect("official server jar");
        // Multiplier 0: one draw, nothing worn.
        let mut random = Random::legacy(5);
        let mut nbt = Compound::new();
        populate_armour(&mut random, &mut nbt, 0.0, false);
        let mut replay = Random::legacy(5);
        let _ = replay.next_float();
        assert_eq!(random.next_long(), replay.next_long());
        assert!(!nbt.contains_key("equipment"));
        // Multiplier 1: find a seed that dresses the mob and replay its tier and slots.
        let seed = seeds(1000)
            .into_iter()
            .find(|seed| Random::legacy(*seed).next_float() < 0.15)
            .unwrap();
        let mut random = Random::legacy(seed);
        let mut nbt = Compound::new();
        populate_armour(&mut random, &mut nbt, 1.0, true);
        let mut replay = Random::legacy(seed);
        let _ = replay.next_float();
        let mut tier = replay.next_int_bounded(3);
        for _ in 0..3 {
            if replay.next_float() < 0.1087 {
                tier += 1;
            }
        }
        let material = [
            "leather",
            "copper",
            "golden",
            "chainmail",
            "iron",
            "diamond",
        ][usize::try_from(tier).unwrap()];
        let head = nbt.compound("equipment").unwrap().compound("head").unwrap();
        assert_eq!(
            head.string("id"),
            Some(format!("minecraft:{material}_helmet").as_str())
        );
        for slot in ["chest", "legs", "feet"] {
            if replay.next_float() < 0.1 {
                break;
            }
            assert!(has_slot(&nbt, slot), "{slot}");
        }
        assert_eq!(random.next_long(), replay.next_long());
    }

    #[test]
    fn m11b_enchantment_rolls_draw_per_filled_slot() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let mut nbt = Compound::new();
        set_equipment(&mut nbt, "mainhand", "minecraft:iron_axe");
        set_equipment(&mut nbt, "legs", "minecraft:iron_leggings");
        let mut random = Random::legacy(9);
        enchantment_rolls(&mut random, &nbt, 1.0);
        let mut replay = Random::legacy(9);
        let _ = replay.next_float();
        let _ = replay.next_float();
        assert_eq!(random.next_long(), replay.next_long());
    }

    #[test]
    fn m11b_vindicator_axe_roll_uses_the_actual_difficulty() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let hard = DifficultyInstance::new(3, 1_600_000, 0, 1.0);
        let easy = DifficultyInstance::new(1, 0, 0, 1.0);
        let (mut hits, mut expected) = (0, 0);
        for seed in seeds(400) {
            let mut random = Random::legacy(seed);
            assert!(!weapon_enchantment_roll(&mut random, easy));
            let mut random = Random::legacy(seed);
            hits += i32::from(weapon_enchantment_roll(&mut random, hard));
            expected += i32::from(Random::legacy(seed).next_float() < 0.25 * 0.875);
        }
        assert_eq!(hits, expected);
        assert!(hits > 0);
        with_region(late_hard, |level| {
            let vindicator = mob(level, "minecraft:vindicator", 1, Place::Elsewhere);
            let axe = vindicator
                .compound("equipment")
                .unwrap()
                .compound("mainhand")
                .unwrap();
            assert_eq!(axe.string("id"), Some("minecraft:iron_axe"));
            // The follow-range bonus, the handedness and the axe roll.
            let mut replay = Random::legacy(1);
            let _ = replay.triangle(0.0, FOLLOW_RANGE_SPREAD);
            let _ = replay.next_float();
            let _ = replay.next_float();
            assert_eq!(level.region_random().next_long(), replay.next_long());
        });
    }

    #[test]
    fn m11b_generated_mobs_decode_as_runtime_records_with_their_generation_details() {
        use plank_game::entity::EntityKind;
        use plank_game::entity::nbt::{Decoded, decode};
        use plank_items::components::equippable::EquipmentSlot;
        plank_mojang::testing::install_templates().expect("official server jar");

        with_region(late_hard, |level| {
            // A dressed, loot-picking zombie: a supported kind becomes an ordinary record
            // carrying what generation rolled.
            let zombie = seeds(400)
                .into_iter()
                .map(|seed| mob(level, "minecraft:zombie", seed, Place::Elsewhere))
                .find(|zombie| {
                    has_slot(zombie, "head") && zombie.get("CanPickUpLoot") == Some(&Tag::Byte(1))
                })
                .expect("a seed that dresses the zombie and lets it pick up loot");
            let Decoded::Record(record) = decode(&zombie) else {
                panic!("a generated zombie is a supported record");
            };
            let EntityKind::Mob(decoded) = &record.kind else {
                panic!("a zombie record is a mob");
            };
            assert!(decoded.mob.persistence_required);
            assert!(decoded.mob.can_pick_up_loot);
            let head = zombie
                .compound("equipment")
                .unwrap()
                .compound("head")
                .unwrap();
            assert_eq!(
                Some(decoded.mob.equipment.get(EquipmentSlot::Head).item().name()),
                head.string("id")
            );
            // The villager is simulated since M11e: a generated one decodes into a runtime record.
            let villager = mob(level, "minecraft:villager", 1, Place::Elsewhere);
            assert!(matches!(decode(&villager), Decoded::Record(_)));
        });
    }

    /// The draws `Mob.finalizeSpawn` ends with: the follow-range bonus, then the handedness.
    fn replay_mob_part(replay: &mut Random) {
        let _ = replay.triangle(0.0, FOLLOW_RANGE_SPREAD);
        let _ = replay.next_float();
    }

    #[test]
    fn template_cat_finalizes_from_the_given_random() {
        // Template placement finalizes from the placement random it is given (the
        // live level random for a command or jigsaw placement): the mob draws, then
        // the variant pick over every cat variant under a bright moon, then the
        // sound-variant pick — and the mutations land in the saved entity.
        plank_mojang::testing::install_templates().expect("official server jar");
        with_region(late_hard, |level| {
            let mut nbt = fresh("minecraft:cat", (0.5, 64.0, 0.5), true);
            let mut random = Random::legacy(7);
            finalize_spawn(level, &mut random, &mut nbt, Place::Elsewhere);
            let mut replay = Random::legacy(7);
            replay_mob_part(&mut replay);
            let _ = replay.next_int_bounded(11);
            let _ = replay.next_int_bounded(2);
            assert_eq!(random.next_long(), replay.next_long());
            let range = nbt
                .list("attributes")
                .unwrap()
                .iter()
                .find_map(|tag| {
                    let Tag::Compound(entry) = tag else {
                        return None;
                    };
                    (entry.string("id") == Some("minecraft:follow_range")).then_some(entry)
                })
                .expect("the follow-range attribute");
            let modifiers = range.list("modifiers").expect("the bonus modifier");
            assert_eq!(modifiers.len(), 1);
            assert!(nbt.contains_key("sound_variant"));
            assert!(nbt.contains_key("variant"));
        });
    }

    #[test]
    fn m11c1_structure_piglin_skips_the_spawn_rolls_and_draws_its_own() {
        plank_mojang::testing::install_templates().expect("official server jar");
        with_region(late_hard, |level| {
            let (mut dressed, mut plain) = (false, false);
            for seed in seeds(60) {
                let piglin = mob(level, "minecraft:piglin", seed, Place::Elsewhere);
                let mut replay = Random::legacy(seed);
                let ttl = i64::from(replay.next_int_between_inclusive(600, 2400));
                let mut worn = 0;
                for _ in 0..4 {
                    worn += i32::from(replay.next_float() < 0.1);
                }
                for _ in 0..worn {
                    let _ = replay.next_float();
                }
                replay_mob_part(&mut replay);
                assert_eq!(level.region_random().next_long(), replay.next_long());
                let memory = piglin
                    .compound("Brain")
                    .and_then(|b| b.compound("memories"))
                    .and_then(|m| m.compound("minecraft:hunted_recently"))
                    .expect("the hunting pause is stored");
                assert_eq!(memory.get("ttl"), Some(&Tag::Long(ttl)));
                // A structure piglin holds no spawn weapon and is no baby.
                assert!(!has_slot(&piglin, "mainhand"));
                assert_eq!(piglin.get("IsBaby"), Some(&Tag::Byte(0)));
                assert_eq!(piglin.get("IsImmuneToZombification"), Some(&Tag::Byte(0)));
                dressed |= worn > 0;
                plain |= worn == 0;
            }
            assert!(dressed && plain);
        });
    }

    #[test]
    fn m11c1_structure_baby_piglin_wears_no_armour_roll() {
        plank_mojang::testing::install_templates().expect("official server jar");
        with_region(late_hard, |level| {
            let mut nbt = fresh("minecraft:piglin", (0.5, 64.0, 0.5), true);
            nbt.insert("IsBaby", true);
            let mut random = Random::legacy(5);
            finalize_spawn(level, &mut random, &mut nbt, Place::Elsewhere);
            let mut replay = Random::legacy(5);
            let _ = replay.next_int_between_inclusive(600, 2400);
            replay_mob_part(&mut replay);
            assert_eq!(random.next_long(), replay.next_long());
        });
    }

    #[test]
    fn m11c1_structure_brute_gets_its_home_and_axe_with_only_the_mob_draws() {
        plank_mojang::testing::install_templates().expect("official server jar");
        with_region(late_hard, |level| {
            let brute = mob(level, "minecraft:piglin_brute", 3, Place::Elsewhere);
            let mut replay = Random::legacy(3);
            replay_mob_part(&mut replay);
            assert_eq!(level.region_random().next_long(), replay.next_long());
            let axe = brute.compound("equipment").unwrap().compound("mainhand");
            assert_eq!(
                axe.and_then(|a| a.string("id")),
                Some("minecraft:golden_axe")
            );
            let home = brute
                .compound("Brain")
                .and_then(|b| b.compound("memories"))
                .and_then(|m| m.compound("minecraft:home"))
                .and_then(|h| h.compound("value"))
                .expect("the home is stored");
            assert_eq!(home.string("dimension"), Some("minecraft:the_nether"));
            assert_eq!(home.int_array("pos"), Some(&[3, 64, 3][..]));
        });
    }

    #[test]
    fn m11c1_structure_hoglin_rolls_a_baby_one_time_in_five() {
        plank_mojang::testing::install_templates().expect("official server jar");
        with_region(late_hard, |level| {
            let mut babies = 0;
            for seed in seeds(200) {
                let hoglin = mob(level, "minecraft:hoglin", seed, Place::Elsewhere);
                let mut replay = Random::legacy(seed);
                let baby = replay.next_float() < 0.2;
                replay_mob_part(&mut replay);
                assert_eq!(level.region_random().next_long(), replay.next_long());
                assert_eq!(hoglin.int("Age").is_some_and(|age| age < 0), baby);
                babies += i32::from(baby);
            }
            assert!((15..70).contains(&babies), "{babies}");
        });
    }

    #[test]
    fn m11c1_structure_pillager_holds_a_crossbow_and_draws_its_enchantment_rolls() {
        plank_mojang::testing::install_templates().expect("official server jar");
        with_region(late_hard, |level| {
            let pillager = mob(level, "minecraft:pillager", 11, Place::Elsewhere);
            let mut replay = Random::legacy(11);
            let _ = replay.next_float();
            let _ = replay.next_int_bounded(300);
            replay_mob_part(&mut replay);
            assert_eq!(level.region_random().next_long(), replay.next_long());
            let weapon = pillager.compound("equipment").unwrap().compound("mainhand");
            assert_eq!(
                weapon.and_then(|w| w.string("id")),
                Some("minecraft:crossbow")
            );
            assert_eq!(pillager.get("CanJoinRaid"), Some(&Tag::Byte(1)));
        });
    }

    #[test]
    fn m11c1_generated_structure_mobs_decode_as_records_and_keep_their_keys() {
        use plank_game::entity::nbt::{Decoded, decode, encode};
        plank_mojang::testing::install_templates().expect("official server jar");

        with_region(late_hard, |level| {
            for id in [
                "minecraft:piglin",
                "minecraft:piglin_brute",
                "minecraft:hoglin",
                "minecraft:pillager",
                "minecraft:vindicator",
                "minecraft:evoker",
                "minecraft:witch",
                "minecraft:elder_guardian",
            ] {
                let stored = mob(level, id, 7, Place::Elsewhere);
                let Decoded::Record(record) = decode(&stored) else {
                    panic!("{id} stays opaque");
                };
                let saved = encode(&record).expect("a record encodes");
                let missing: Vec<&str> = stored
                    .iter()
                    .map(|(key, _)| key)
                    .filter(|key| !saved.contains_key(key))
                    .collect();
                assert!(missing.is_empty(), "{id} loses {missing:?}");
            }
        });
    }
}
