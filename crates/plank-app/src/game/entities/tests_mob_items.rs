//! Items used on mobs by right click: one table over every item and mob pair that reacts, run
//! in survival and creative, with one item and a stack, in the main and the off hand. Each
//! case counts the used item in the hand, the inventory, the mob's slots and the ground, and
//! compares the components of the item kept, moved, received and dropped. The table runs on
//! both data versions.

use std::sync::Arc;
use std::time::Instant;

use plank_game::entity::{EntityKind, RemovalReason, mob};
use plank_game::hooks::HookId;
use plank_game::hooks::recording::{Answer, RecordingHooks};
use plank_game::stat::{StatKey, StatKind};
use plank_items::components::equippable::EquipmentSlot;
use plank_items::components::text::Text;
use plank_items::components::{ComponentType, ComponentValue};
use plank_items::{ItemId, ItemStack};
use plank_nbt::Tag;
use plank_protocol::ids::play::clientbound as cb;
use plank_types::{GameMode, TextComponent, Vec3};

use super::super::tests::install_hooks;
use super::super::{Inbound, ServerState};
use super::tests::{packets, ready};

const OFF_HAND_INDEX: usize = 40;

/// What one use does to a survival player and the mob.
#[derive(Clone, Copy)]
enum Outcome {
    /// Nothing changes.
    Kept,
    /// One item is used up.
    Used,
    /// `createFilledResult`: one item used up and another received; a creative player keeps
    /// the stack and still receives the other.
    Filled(&'static str),
    /// [`Outcome::Filled`] with the mob in the bucket, its name with it.
    Bucket(&'static str),
    /// [`Outcome::Filled`] with the stew of the stored effects.
    Stew,
    /// One item used up, its `use_remainder` received; nothing for a creative player.
    Remainder(&'static str),
    /// The tool takes this much damage.
    Worn(i32),
    /// One item moves into the mob's slot with its components; used up in survival. What
    /// the slot held drops.
    Equips(EquipmentSlot),
    /// One item used up; the armour on the mob is left with this damage.
    Repairs(i32),
    /// The shears take one damage and the worn stack drops with its components.
    Sheared(EquipmentSlot),
}

struct Row {
    mob: &'static str,
    item: &'static str,
    /// SNBT of the mob. `OWNER` is replaced by the player's UUID.
    nbt: &'static str,
    outcome: Outcome,
}

const fn row(mob: &'static str, item: &'static str, nbt: &'static str, outcome: Outcome) -> Row {
    Row {
        mob,
        item,
        nbt,
        outcome,
    }
}

const BABY: &str = "Age:-24000";
const NAMED: &str = "CustomName:\"Nemo\"";
const CUBE_WITH_TNT: &str =
    "Size:1,CanPickUpLoot:0b,equipment:{body:{id:\"minecraft:tnt\",count:1}}";
const TAME: &str = "Tame:1b";
const OWNED: &str = "Owner:OWNER";
const OWNED_HURT: &str = "Owner:OWNER,Health:2f";
const OWNED_BRED: &str = "Owner:OWNER,Age:6000";

use EquipmentSlot::{Body, Offhand, Saddle};
use Outcome::{Bucket, Equips, Filled, Kept, Remainder, Repairs, Sheared, Stew, Used, Worn};

const ROWS: &[Row] = &[
    // Milking, stew.
    row("cow", "bucket", "", Filled("milk_bucket")),
    row("goat", "bucket", "", Filled("milk_bucket")),
    row("mooshroom", "bucket", "", Filled("milk_bucket")),
    row("mooshroom", "bowl", "", Filled("mushroom_stew")),
    row("mooshroom", "poppy", "Type:\"brown\"", Used),
    row("cow", "bucket", BABY, Kept),
    // Buckets.
    row("cod", "water_bucket", NAMED, Bucket("cod_bucket")),
    row("axolotl", "water_bucket", NAMED, Bucket("axolotl_bucket")),
    row("tadpole", "water_bucket", NAMED, Bucket("tadpole_bucket")),
    row("salmon", "water_bucket", NAMED, Bucket("salmon_bucket")),
    row(
        "pufferfish",
        "water_bucket",
        NAMED,
        Bucket("pufferfish_bucket"),
    ),
    row(
        "tropical_fish",
        "water_bucket",
        NAMED,
        Bucket("tropical_fish_bucket"),
    ),
    row(
        "sulfur_cube",
        "bucket",
        "Size:1,CustomName:\"Nemo\"",
        Bucket("sulfur_cube_bucket"),
    ),
    row(
        "sulfur_cube",
        "bucket",
        "Size:1,CustomName:\"Nemo\",CanPickUpLoot:0b,\
         equipment:{body:{id:\"minecraft:magma_block\",count:1}}",
        Bucket("sulfur_cube_bucket"),
    ),
    // Sulfur cube: a foal's food, swallowing, shears and igniters.
    row("sulfur_cube", "slime_ball", BABY, Used),
    row("sulfur_cube", "tnt", "Size:1", Equips(Body)),
    row("sulfur_cube", "magma_block", CUBE_WITH_TNT, Equips(Body)),
    row("sulfur_cube", "tnt", CUBE_WITH_TNT, Kept),
    row("sulfur_cube", "shears", CUBE_WITH_TNT, Sheared(Body)),
    row("sulfur_cube", "flint_and_steel", CUBE_WITH_TNT, Worn(1)),
    row("sulfur_cube", "fire_charge", CUBE_WITH_TNT, Used),
    // Suspicious stew.
    row(
        "mooshroom",
        "bowl",
        "Type:\"brown\",stew_effects:[{id:\"minecraft:poison\",duration:200}]",
        Stew,
    ),
    row(
        "mooshroom",
        "poppy",
        "Type:\"brown\",stew_effects:[{id:\"minecraft:poison\",duration:200}]",
        Kept,
    ),
    // Shears and tools.
    row("sheep", "shears", "", Worn(1)),
    row("sheep", "shears", "Sheared:1b", Kept),
    row("mooshroom", "shears", "", Worn(1)),
    row("snow_golem", "shears", "", Worn(1)),
    row("bogged", "shears", "", Worn(1)),
    row(
        "copper_golem",
        "shears",
        "equipment:{saddle:{id:\"minecraft:poppy\",count:1}}",
        Sheared(Saddle),
    ),
    row(
        "pig",
        "shears",
        "equipment:{saddle:{id:\"minecraft:saddle\",count:1}}",
        Sheared(Saddle),
    ),
    row("copper_golem", "honeycomb", "", Used),
    row(
        "copper_golem",
        "iron_axe",
        "weather_state:\"oxidized\"",
        Worn(1),
    ),
    row("copper_golem", "iron_axe", "next_weather_age:-2L", Worn(1)),
    row("armadillo", "brush", "", Worn(16)),
    row("creeper", "flint_and_steel", "", Worn(1)),
    row("creeper", "fire_charge", "", Used),
    // Repair, cure, barter.
    row("iron_golem", "iron_ingot", "Health:50f", Used),
    row("iron_golem", "iron_ingot", "", Kept),
    row(
        "zombie_villager",
        "golden_apple",
        "active_effects:[{id:\"minecraft:weakness\",duration:2000}]",
        Used,
    ),
    row("zombie_villager", "golden_apple", "", Kept),
    row(
        "piglin",
        "gold_ingot",
        "IsImmuneToZombification:1b",
        Equips(Offhand),
    ),
    // Feeding and breeding.
    row("cow", "wheat", "", Used),
    row("cow", "wheat", "Age:6000", Kept),
    row("mooshroom", "wheat", "", Used),
    row("goat", "wheat", "", Used),
    row("sheep", "wheat", "", Used),
    row("pig", "carrot", "", Used),
    row("chicken", "wheat_seeds", "", Used),
    row("rabbit", "carrot", "", Used),
    row("turtle", "seagrass", "", Used),
    row("fox", "sweet_berries", "", Used),
    row("bee", "poppy", "", Used),
    row("bee", "wither_rose", "", Used),
    row("armadillo", "spider_eye", "", Used),
    row(
        "hoglin",
        "crimson_fungus",
        "IsImmuneToZombification:1b",
        Used,
    ),
    row("strider", "warped_fungus", "", Used),
    row("frog", "slime_ball", "", Used),
    row("tadpole", "slime_ball", "", Used),
    row("sniffer", "torchflower_seeds", "", Used),
    row("panda", "bamboo", "", Used),
    row("panda", "bamboo", BABY, Used),
    row(
        "axolotl",
        "tropical_fish_bucket",
        "",
        Filled("water_bucket"),
    ),
    row("dolphin", "cod", "", Used),
    row("happy_ghast", "snowball", BABY, Used),
    row("camel", "cactus", "", Used),
    row("horse", "golden_carrot", TAME, Used),
    row("horse", "wheat", "Health:2f", Used),
    row("donkey", "golden_carrot", TAME, Used),
    row("mule", "wheat", "Health:2f", Used),
    row("llama", "hay_block", TAME, Used),
    row("trader_llama", "hay_block", TAME, Used),
    row("wolf", "beef", OWNED_HURT, Used),
    row("wolf", "beef", OWNED, Used),
    row("wolf", "rabbit_stew", OWNED_HURT, Remainder("bowl")),
    row("cat", "cod", "", Used),
    row("cat", "cod", OWNED_HURT, Used),
    row("ocelot", "salmon", "", Used),
    row("parrot", "wheat_seeds", "", Used),
    row("parrot", "cookie", "", Used),
    row("nautilus", "pufferfish", OWNED_HURT, Used),
    row("nautilus", "pufferfish", "", Used),
    row("nautilus", "pufferfish_bucket", "", Filled("water_bucket")),
    row("cow", "golden_dandelion", BABY, Used),
    // Taming and dyes.
    row("wolf", "bone", "", Used),
    row("wolf", "blue_dye", OWNED, Used),
    row("cat", "blue_dye", OWNED, Used),
    row("sheep", "blue_dye", "", Used),
    row("sheep", "white_dye", "", Kept),
    // Equipment.
    row("wolf", "wolf_armor", OWNED_BRED, Equips(Body)),
    row(
        "wolf",
        "armadillo_scute",
        "Owner:OWNER,Sitting:1b,equipment:{body:{id:\"minecraft:wolf_armor\",count:1,\
         components:{\"minecraft:damage\":20}}}",
        Repairs(12),
    ),
    row("horse", "leather_horse_armor", TAME, Equips(Body)),
    row("horse", "diamond_horse_armor", TAME, Equips(Body)),
    row("zombie_horse", "iron_horse_armor", TAME, Equips(Body)),
    row("horse", "saddle", TAME, Equips(Saddle)),
    row("donkey", "saddle", TAME, Equips(Saddle)),
    row("mule", "saddle", TAME, Equips(Saddle)),
    row("skeleton_horse", "saddle", TAME, Equips(Saddle)),
    row("camel", "saddle", "", Equips(Saddle)),
    row("pig", "saddle", "", Equips(Saddle)),
    row("strider", "saddle", "", Equips(Saddle)),
    row("nautilus", "saddle", OWNED_BRED, Equips(Saddle)),
    row("nautilus", "iron_nautilus_armor", OWNED_BRED, Equips(Body)),
    row("happy_ghast", "blue_harness", "", Equips(Body)),
    row("llama", "red_carpet", TAME, Equips(Body)),
    row("trader_llama", "red_carpet", TAME, Equips(Body)),
    row("donkey", "chest", TAME, Used),
    row("mule", "chest", TAME, Used),
    row("llama", "chest", TAME, Used),
    row("donkey", "chest", "", Kept),
    row("donkey", "chest", "Tame:1b,ChestedHorse:1b", Kept),
    // Worn pieces come off with shears.
    row(
        "wolf",
        "shears",
        "Owner:OWNER,equipment:{body:{id:\"minecraft:wolf_armor\",count:1,\
         components:{\"minecraft:custom_name\":\"Worn\"}}}",
        Sheared(Body),
    ),
    row(
        "horse",
        "shears",
        "Tame:1b,equipment:{body:{id:\"minecraft:iron_horse_armor\",count:1,\
         components:{\"minecraft:custom_name\":\"Worn\"}}}",
        Sheared(Body),
    ),
    row(
        "horse",
        "shears",
        "Tame:1b,equipment:{saddle:{id:\"minecraft:saddle\",count:1,\
         components:{\"minecraft:custom_name\":\"Worn\"}}}",
        Sheared(Saddle),
    ),
    row(
        "llama",
        "shears",
        "Tame:1b,equipment:{body:{id:\"minecraft:red_carpet\",count:1,\
         components:{\"minecraft:custom_name\":\"Worn\"}}}",
        Sheared(Body),
    ),
    row(
        "happy_ghast",
        "shears",
        "equipment:{body:{id:\"minecraft:blue_harness\",count:1,\
         components:{\"minecraft:custom_name\":\"Worn\"}}}",
        Sheared(Body),
    ),
    row(
        "nautilus",
        "shears",
        "Owner:OWNER,Age:6000,equipment:{body:{id:\"minecraft:iron_nautilus_armor\",count:1,\
         components:{\"minecraft:custom_name\":\"Worn\"}}}",
        Sheared(Body),
    ),
    // Camel husk, zombie horse, zombie nautilus.
    row("camel_husk", "rabbit_foot", "Health:2f", Used),
    row("camel_husk", "cactus", "Health:2f", Kept),
    row("camel", "rabbit_foot", "Health:2f", Kept),
    row("camel_husk", "saddle", "", Equips(Saddle)),
    row("zombie_horse", "red_mushroom", "Tame:1b,Health:2f", Used),
    row("zombie_horse", "red_mushroom", "", Used),
    row("zombie_horse", "wheat", "Tame:1b,Health:2f", Kept),
    row("zombie_horse", "golden_apple", "Tame:1b,Health:2f", Kept),
    row("zombie_horse", "saddle", TAME, Equips(Saddle)),
    row("skeleton_horse", "wheat", "Tame:1b,Health:2f", Kept),
    row("zombie_nautilus", "pufferfish", OWNED_HURT, Used),
    row("zombie_nautilus", "pufferfish", "", Used),
    row("zombie_nautilus", "saddle", OWNED_BRED, Equips(Saddle)),
    row(
        "zombie_nautilus",
        "iron_nautilus_armor",
        OWNED_BRED,
        Equips(Body),
    ),
    // Name tag, spawn egg, lead, villagers.
    row("cow", "name_tag", "", Used),
    row("villager", "name_tag", "", Used),
    row("cow", "cow_spawn_egg", "", Used),
    row("cow", "pig_spawn_egg", "", Kept),
    row("cow", "lead", "", Used),
    row("villager", "emerald", "", Kept),
    row("wandering_trader", "emerald", "", Kept),
    // Equipment a mob's type does not allow.
    row("wolf", "diamond_horse_armor", OWNED_BRED, Kept),
    row("wolf", "iron_nautilus_armor", OWNED_BRED, Kept),
    row("wolf", "red_carpet", OWNED_BRED, Kept),
    row("wolf", "blue_harness", OWNED_BRED, Kept),
    row("horse", "red_carpet", TAME, Kept),
    row("horse", "blue_harness", TAME, Kept),
    row("horse", "iron_nautilus_armor", TAME, Kept),
    row("horse", "wolf_armor", TAME, Kept),
    row("donkey", "iron_horse_armor", TAME, Kept),
    row("donkey", "red_carpet", TAME, Kept),
    row("mule", "iron_horse_armor", TAME, Kept),
    row("mule", "red_carpet", TAME, Kept),
    row("skeleton_horse", "iron_horse_armor", TAME, Kept),
    row("skeleton_horse", "red_carpet", TAME, Kept),
    row("zombie_horse", "red_carpet", TAME, Kept),
    row("llama", "iron_horse_armor", TAME, Kept),
    row("trader_llama", "iron_horse_armor", TAME, Kept),
    row("camel", "iron_horse_armor", "", Kept),
    row("llama", "saddle", TAME, Kept),
    row("nautilus", "iron_horse_armor", OWNED_BRED, Kept),
    row("happy_ghast", "red_carpet", "", Kept),
    // A dead mob takes nothing.
    row("horse", "diamond_horse_armor", "Tame:1b,Health:0f", Kept),
    row("horse", "saddle", "Tame:1b,Health:0f", Kept),
    row("donkey", "chest", "Tame:1b,Health:0f", Kept),
    row("llama", "red_carpet", "Tame:1b,Health:0f", Kept),
    row("wolf", "wolf_armor", "Owner:OWNER,Age:6000,Health:0f", Kept),
    row("wolf", "bone", "Health:0f", Kept),
    row("cow", "wheat", "Health:0f", Kept),
    row("cow", "bucket", "Health:0f", Kept),
    row("sheep", "shears", "Health:0f", Kept),
    row("sheep", "blue_dye", "Health:0f", Kept),
    row("cow", "name_tag", "Health:0f", Kept),
    row("cow", "cow_spawn_egg", "Health:0f", Kept),
    row("cow", "lead", "Health:0f", Kept),
    row("cod", "water_bucket", "Health:0f", Kept),
    row("allay", "diamond_sword", "Health:0f", Kept),
    row(
        "piglin",
        "gold_ingot",
        "IsImmuneToZombification:1b,Health:0f",
        Kept,
    ),
    row("creeper", "flint_and_steel", "Health:0f", Kept),
    row("copper_golem", "honeycomb", "Health:0f", Kept),
    row("nautilus", "saddle", "Owner:OWNER,Age:6000,Health:0f", Kept),
    row("happy_ghast", "blue_harness", "Health:0f", Kept),
    // A tamed foal takes a chest.
    row("donkey", "chest", "Tame:1b,Age:-24000", Used),
    row("mule", "chest", "Tame:1b,Age:-24000", Used),
    // The allay takes one item, or an amethyst shard while it dances.
    row(
        "allay",
        "diamond_sword",
        "",
        Equips(EquipmentSlot::Mainhand),
    ),
    row("allay", "cobblestone", "", Equips(EquipmentSlot::Mainhand)),
];

fn id(name: &str) -> ItemId {
    ItemId::from_name(&format!("minecraft:{name}")).unwrap_or_else(|| panic!("item {name}"))
}

/// A named stack; a damageable item is worn a little.
fn marked(item: &str, count: i32) -> ItemStack {
    let mut stack = ItemStack::of(id(item), count);
    stack.set(
        ComponentType::CUSTOM_NAME,
        ComponentValue::Text(Arc::new(Text::Component(TextComponent::text("Mine")))),
    );
    if stack.max_damage().is_some() {
        stack.set(ComponentType::DAMAGE, ComponentValue::Int(3));
    }
    stack
}

fn set_hands(state: &mut ServerState, hand: i32, stack: ItemStack) {
    let player = state.players.get_mut(&1).unwrap();
    let items = &mut player.inventory_mut().items;
    for index in 0..=OFF_HAND_INDEX {
        items.set_stack(index, ItemStack::EMPTY);
    }
    if hand == 0 {
        assert!(items.set_main_hand(stack));
    } else {
        items.set_stack(OFF_HAND_INDEX, stack);
    }
}

fn hand_stack(state: &ServerState, hand: i32) -> ItemStack {
    let player = &state.players[&1];
    if hand == 0 {
        player.main_hand_stack()
    } else {
        player.off_hand_stack()
    }
}

/// The inventory's stacks outside the used hand.
fn rest(state: &ServerState, hand: i32) -> Vec<ItemStack> {
    let items = &state.players[&1].inventory().items;
    let used = if hand == 0 {
        usize::from(items.selected())
    } else {
        OFF_HAND_INDEX
    };
    (0..=OFF_HAND_INDEX)
        .filter(|index| *index != used)
        .filter_map(|index| items.stack(index))
        .filter(|stack| !stack.is_empty())
        .collect()
}

fn ground(state: &ServerState) -> Vec<ItemStack> {
    state
        .block_changes
        .context
        .entities
        .iter()
        .filter_map(|entity| match &entity.kind {
            EntityKind::Item(item) => Some(item.stack().clone()),
            _ => None,
        })
        .collect()
}

fn summon(state: &mut ServerState, name: &str, nbt: &str) -> i32 {
    let uuid = state.players[&1].uuid().as_u128();
    #[allow(clippy::cast_possible_truncation, reason = "the four ints of a UUID")]
    let ints = [96, 64, 32, 0].map(|shift| ((uuid >> shift) as u32).cast_signed());
    let owner = format!("[I;{},{},{},{}]", ints[0], ints[1], ints[2], ints[3]);
    let nbt = nbt.replace("OWNER", &owner);
    let Ok(Tag::Compound(mut tag)) = plank_nbt::snbt::parse(&format!("{{{nbt}}}")) else {
        panic!("bad SNBT {nbt}");
    };
    tag.insert("NoAI", Tag::Byte(1));
    tag.insert("NoGravity", Tag::Byte(1));
    let at = state.players[&1].pos();
    let reach = if name == "happy_ghast" { 3.5 } else { 1.5 };
    state
        .summon_entity(
            &format!("minecraft:{name}"),
            Vec3::new(at.x + reach, at.y, at.z),
            Some(&tag),
        )
        .unwrap()
}

fn remove_entities(state: &mut ServerState) {
    let ids: Vec<i32> = state
        .block_changes
        .context
        .entities
        .iter()
        .map(|entity| entity.base.id)
        .collect();
    for id in ids {
        state
            .block_changes
            .context
            .entities
            .remove(id, RemovalReason::Discarded);
    }
}

fn mob_slot(state: &ServerState, mob: i32, slot: EquipmentSlot) -> ItemStack {
    match state
        .block_changes
        .context
        .entities
        .get(mob)
        .map(|entity| &entity.kind)
    {
        Some(EntityKind::Mob(mob)) => mob.mob.equipment.get(slot).clone(),
        _ => ItemStack::EMPTY,
    }
}

const SLOTS: [EquipmentSlot; 8] = [
    EquipmentSlot::Mainhand,
    EquipmentSlot::Offhand,
    EquipmentSlot::Feet,
    EquipmentSlot::Legs,
    EquipmentSlot::Chest,
    EquipmentSlot::Head,
    EquipmentSlot::Body,
    EquipmentSlot::Saddle,
];

fn from_snbt(text: &str) -> ItemStack {
    let Ok(Tag::Compound(tag)) = plank_nbt::snbt::parse(text) else {
        panic!("bad SNBT {text}");
    };
    ItemStack::from_nbt(&tag).unwrap()
}

/// What differs between the stack received and the one `outcome` gives.
fn check_received(outcome: Outcome, got: &ItemStack) -> Option<String> {
    let same = match outcome {
        Filled(result) | Remainder(result) => *got == ItemStack::of(id(result), 1),
        Stew => {
            *got == from_snbt(
                "{id:\"minecraft:suspicious_stew\",count:1,components:\
                 {\"minecraft:suspicious_stew_effects\":\
                 [{id:\"minecraft:poison\",duration:200}]}}",
            )
        }
        Bucket(result) => {
            let name = got.get(ComponentType::CUSTOM_NAME);
            got.item() == id(result)
                && got.count() == 1
                && name.is_some_and(|name| format!("{name:?}").contains("Nemo"))
                && got.get(ComponentType::BUCKET_ENTITY_DATA).is_some()
        }
        _ => false,
    };
    (!same).then(|| format!("received {got:?}"))
}

fn wear(expected: &mut ItemStack, before: &ItemStack, creative: bool, damage: i32) {
    if !creative {
        expected.set(
            ComponentType::DAMAGE,
            ComponentValue::Int(before.damage() + damage),
        );
    }
}

/// The item a row's `createFilledResult` or remainder gives.
fn received(outcome: Outcome) -> Option<ItemId> {
    match outcome {
        Filled(result) | Remainder(result) | Bucket(result) => Some(id(result)),
        Stew => Some(id("suspicious_stew")),
        _ => None,
    }
}

/// The hand and the item received that `row` expects of `before`.
fn expected(row: &Row, before: &ItemStack, creative: bool) -> (ItemStack, Option<ItemId>) {
    let mut hand = before.clone();
    let mut gained = None;
    match row.outcome {
        Kept => {}
        Used | Equips(_) | Repairs(_) => hand.shrink(i32::from(!creative)),
        // A creative player keeps the stack; `createFilledResult` still gives.
        Remainder(_) if creative => {}
        Filled(_) | Remainder(_) | Bucket(_) | Stew => {
            if creative {
                gained = received(row.outcome);
            } else if before.count() == 1 {
                hand = received(row.outcome).map_or(ItemStack::EMPTY, |id| ItemStack::of(id, 1));
            } else {
                hand.shrink(1);
                gained = received(row.outcome);
            }
        }
        Worn(damage) => wear(&mut hand, before, creative, damage),
        Sheared(_) => wear(&mut hand, before, creative, 1),
    }
    (hand, gained)
}

/// The mob's slots and the ground after the use, given the slots `worn` before it.
fn check_mob(
    state: &ServerState,
    mob: i32,
    row: &Row,
    before: &ItemStack,
    worn: &[ItemStack; 8],
) -> Vec<String> {
    let mut wrong = Vec::new();
    // A mob taken into a bucket carries what it wore with it.
    if state.block_changes.context.entities.get(mob).is_none() {
        return wrong;
    }
    let dropped = ground(state);
    for (index, slot) in SLOTS.into_iter().enumerate() {
        let now = mob_slot(state, mob, slot);
        let expected = match row.outcome {
            Equips(taken) if taken == slot => before.copy_with_count(1),
            Sheared(taken) if taken == slot => ItemStack::EMPTY,
            Repairs(damage) if slot == EquipmentSlot::Body => {
                let mut repaired = worn[index].clone();
                repaired.set(ComponentType::DAMAGE, ComponentValue::Int(damage));
                repaired
            }
            _ => worn[index].clone(),
        };
        if now != expected {
            wrong.push(format!("mob {slot:?} {now:?}"));
        }
        // What left a slot lies on the ground as it was (a repair leaves the item there).
        if now.item() != worn[index].item()
            && !worn[index].is_empty()
            && !dropped.contains(&worn[index])
        {
            wrong.push(format!("lost from the mob: {:?}", worn[index]));
        }
    }
    if let Some(stack) = dropped
        .iter()
        .find(|s| s.item() == before.item() && !worn.contains(s))
    {
        wrong.push(format!("on the ground: {stack:?}"));
    }
    wrong
}

/// What differs from the expected state after one use; empty when nothing does.
fn check(state: &mut ServerState, row: &Row, creative: bool, count: i32, hand: i32) -> Vec<String> {
    remove_entities(state);
    let mob = summon(state, row.mob, row.nbt);
    // The cube reads its body item's archetype on its first tick.
    if row.mob == "sulfur_cube" {
        state.tick(Instant::now());
    }
    let before = marked(row.item, count);
    set_hands(state, hand, before.clone());
    let worn = SLOTS.map(|slot| mob_slot(state, mob, slot));
    state.handle_interact(1, mob, hand, Vec3::new(0.0, 0.5, 0.0), false);
    let mut wrong = check_mob(state, mob, row, &before, &worn);
    // A use may have mounted the player: off again and back to the start.
    let start = Vec3::new(0.5, -60.0, 0.5);
    crate::game::riding::stop_riding(state, 1);
    state.handle(
        Inbound::Console {
            line: format!("tp Alex {} {} {}", start.x, start.y, start.z),
        },
        Instant::now(),
    );

    let (expected_hand, gained) = expected(row, &before, creative);
    let now = hand_stack(state, hand);
    // A filled container or stew that took the hand carries its own components.
    if received(row.outcome).is_some() && !creative && count == 1 {
        wrong.extend(check_received(row.outcome, &now));
    } else if now != expected_hand {
        wrong.push(format!(
            "hand {} x{} damage {}, expected x{} damage {}",
            now.item().name(),
            now.count(),
            now.damage(),
            expected_hand.count(),
            expected_hand.damage()
        ));
    }
    let others = rest(state, hand);
    match (gained, others.as_slice()) {
        (Some(_), [other]) => wrong.extend(check_received(row.outcome, other)),
        (Some(item), _) => {
            wrong.push(format!(
                "inventory {others:?}, expected one {}",
                item.name()
            ));
        }
        (None, []) => {}
        (None, _) => wrong.push(format!("inventory {others:?}")),
    }
    wrong
}

#[test]
fn every_item_used_on_a_mob_is_counted() {
    run_table();
}

#[test]
fn every_item_used_on_a_mob_is_counted_26_4() {
    plank_data::game_data::with_version(plank_data::GameVersion::V26_4, run_table);
}

fn run_table() {
    let (mut state, _storage, _channel, _recorder) = ready(|_| {});
    let mut failures = Vec::new();
    for row in ROWS {
        for creative in [false, true] {
            state
                .players
                .get_mut(&1)
                .unwrap()
                .change_game_mode(if creative {
                    GameMode::Creative
                } else {
                    GameMode::Survival
                });
            let max = ItemStack::of(id(row.item), 1).max_stack_size();
            for count in [1, 5] {
                if count > max {
                    continue;
                }
                for hand in [0, 1] {
                    let wrong = check(&mut state, row, creative, count, hand);
                    if !wrong.is_empty() {
                        failures.push(format!(
                            "{} {} [{}] creative={creative} count={count} hand={hand}: {}",
                            row.mob,
                            row.item,
                            row.nbt,
                            wrong.join("; ")
                        ));
                    }
                }
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// An empty main hand takes the allay's item into the inventory with its components; what
/// the allay gathered is thrown once and leaves its inventory.
#[test]
fn allay_gives_its_item_back() {
    let (mut state, _storage, _channel, _recorder) = ready(|_| {});
    for creative in [false, true] {
        state
            .players
            .get_mut(&1)
            .unwrap()
            .change_game_mode(if creative {
                GameMode::Creative
            } else {
                GameMode::Survival
            });
        remove_entities(&mut state);
        set_hands(&mut state, 0, ItemStack::EMPTY);
        let allay = summon(
            &mut state,
            "allay",
            "equipment:{mainhand:{id:\"minecraft:diamond_sword\",count:1,components:\
             {\"minecraft:damage\":7}}},Inventory:[{id:\"minecraft:diamond_sword\",count:1}]",
        );
        let held = mob_slot(&state, allay, EquipmentSlot::Mainhand);
        assert_eq!(held.damage(), 7);
        state.handle_interact(1, allay, 0, Vec3::new(0.0, 0.5, 0.0), false);

        assert_eq!(hand_stack(&state, 0), held, "the item is in the inventory");
        assert!(rest(&state, 0).is_empty());
        assert!(mob_slot(&state, allay, EquipmentSlot::Mainhand).is_empty());
        assert_eq!(ground(&state).len(), 1, "the gathered item");
        let entity = state.block_changes.context.entities.get(allay).unwrap();
        let EntityKind::Mob(mob) = &entity.kind else {
            panic!("not a mob");
        };
        assert!(
            matches!(&mob.species, mob::species::Species::Allay(data) if data.inventory.is_none())
        );
    }
}

/// A dancing allay duplicates for one amethyst shard, which a creative player keeps.
#[test]
fn dancing_allay_takes_one_shard() {
    for (mode, left) in [(GameMode::Survival, 4), (GameMode::Creative, 5)] {
        dance(mode, left);
    }
}

fn dance(mode: GameMode, left: i32) {
    let (mut state, _storage, _channel, _recorder) = ready(|_| {});
    state.players.get_mut(&1).unwrap().change_game_mode(mode);
    let allay = summon(&mut state, "allay", "");
    let entity = state.block_changes.context.entities.get_mut(allay).unwrap();
    let EntityKind::Mob(mob) = &mut entity.kind else {
        panic!("not a mob");
    };
    let mob::species::Species::Allay(data) = &mut mob.species else {
        panic!("not an allay");
    };
    data.dancing = true;
    data.can_duplicate = true;
    set_hands(&mut state, 0, marked("amethyst_shard", 5));
    state.handle_interact(1, allay, 0, Vec3::new(0.0, 0.5, 0.0), false);
    assert_eq!(hand_stack(&state, 0), marked("amethyst_shard", left));
    assert!(mob_slot(&state, allay, EquipmentSlot::Mainhand).is_empty());
}

/// The ids of the packets one use of `item` on a new mob sends, with `cancelled` answered
/// by a plugin.
fn refused_use(mob: &str, item: &str, count: i32, cancelled: HookId) -> Vec<i32> {
    let (mut state, _storage, _channel, recorder) = ready(|_| {});
    state
        .players
        .get_mut(&1)
        .unwrap()
        .change_game_mode(GameMode::Survival);
    let id = summon(&mut state, mob, "");
    set_hands(&mut state, 0, marked(item, count));
    let hooks = Arc::new(RecordingHooks::new());
    hooks.answer(cancelled, Answer::Cancel);
    install_hooks(&mut state, hooks);
    recorder.0.lock().unwrap().clear();
    state.handle_interact(1, id, 0, Vec3::new(0.0, 0.5, 0.0), false);
    assert_eq!(
        hand_stack(&state, 0),
        marked(item, count),
        "nothing is used"
    );
    packets(&recorder).iter().map(|(id, _)| *id).collect()
}

/// A cancelled interaction sends the player's slot again, and for an allay or a horse the
/// mob's equipment and the whole inventory; a cancelled milking the whole inventory.
#[test]
fn a_cancelled_use_sends_the_slot_again() {
    let sent = refused_use("pig", "carrot", 1, HookId::InteractEntity);
    assert!(sent.contains(&cb::CONTAINER_SET_SLOT), "{sent:?}");
    assert!(!sent.contains(&cb::CONTAINER_SET_CONTENT), "{sent:?}");
    for mob in ["allay", "horse"] {
        let sent = refused_use(mob, "carrot", 1, HookId::InteractEntity);
        assert!(sent.contains(&cb::SET_EQUIPMENT), "{mob}: {sent:?}");
        assert!(sent.contains(&cb::CONTAINER_SET_CONTENT), "{mob}: {sent:?}");
    }
    for mob in ["cow", "goat"] {
        let sent = refused_use(mob, "bucket", 1, HookId::BucketFill);
        assert!(sent.contains(&cb::CONTAINER_SET_CONTENT), "{mob}: {sent:?}");
    }
}

/// A tool that breaks on a mob counts in the `broken` statistic.
#[test]
fn a_tool_broken_on_a_mob_is_counted() {
    let (mut state, _storage, _channel, _recorder) = ready(|_| {});
    state
        .players
        .get_mut(&1)
        .unwrap()
        .change_game_mode(GameMode::Survival);
    let sheep = summon(&mut state, "sheep", "");
    let mut shears = ItemStack::of(id("shears"), 1);
    let last = shears.max_damage().unwrap() - 1;
    shears.set(ComponentType::DAMAGE, ComponentValue::Int(last));
    set_hands(&mut state, 0, shears);
    state.handle_interact(1, sheep, 0, Vec3::new(0.0, 0.5, 0.0), false);
    assert!(hand_stack(&state, 0).is_empty());
    let broken = StatKey::new(StatKind::Broken, "minecraft:shears");
    assert_eq!(state.players[&1].stats().get(&broken), 1);
}

/// A dead mob keeps its leash whatever the player holds.
#[test]
fn a_dead_mob_keeps_its_leash() {
    let (mut state, _storage, _channel, _recorder) = ready(|_| {});
    state
        .players
        .get_mut(&1)
        .unwrap()
        .change_game_mode(GameMode::Survival);
    let cow = summon(&mut state, "cow", "");
    set_hands(&mut state, 0, marked("lead", 1));
    state.handle_interact(1, cow, 0, Vec3::new(0.0, 0.5, 0.0), false);
    assert!(hand_stack(&state, 0).is_empty(), "the cow is leashed");
    let entity = state.block_changes.context.entities.get_mut(cow).unwrap();
    let EntityKind::Mob(mob) = &mut entity.kind else {
        panic!("not a mob");
    };
    mob.living.health = 0.0;
    for hand in [0, 1] {
        set_hands(&mut state, hand, ItemStack::EMPTY);
        state.handle_interact(1, cow, hand, Vec3::new(0.0, 0.5, 0.0), false);
        assert!(rest(&state, hand).is_empty());
        assert!(ground(&state).is_empty(), "the lead stays on the cow");
    }
}
