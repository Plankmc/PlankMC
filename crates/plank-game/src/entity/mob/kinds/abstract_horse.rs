//! The `AbstractHorse` base (M11d HA): the data every horse-family kind embeds, its saved
//! keys and the shared stat and temper rules.
//!
//! **Saved keys** ([`HorseData`]): `EatingHaystack`, `Bred`, `Temper`, `Tame` and `Owner`
//! (through [`TameData`] with [`TameKeys::ABSTRACT_HORSE`], which keeps a legacy owner tag
//! verbatim), and `Variant` for the plain horse only (the packed colour and markings; the
//! other family kinds carry `None` and their own variant keys in their wrapper data).
//!
//! **Attributes** ([`randomize_attributes`]): the horse draws its maximum health, movement
//! speed and jump strength from the level random in vanilla's order, then creates the
//! attribute instances in the order Paper saves them (`follow_range`, `movement_speed`,
//! `jump_strength`, `max_health`), so the saved `attributes` list matches the oracle.
//!
//! **Offspring** ([`create_offspring_attribute`]): each parent's base clamped to the
//! attribute range, the average plus the parent spread and a 0.15 margin times a
//! three-draw quality, mirrored back inside the range when it overshoots.
//!
//! HA implements the horse behaviour in [`super::horse`]; HC and LL embed [`HorseData`] in
//! their own species data.

use plank_items::ItemId;
use plank_nbt::Compound;

use super::super::Mob;
use super::super::inventory::MobInventory;
use super::super::species::Species;
use super::super::tame::{TameData, TameKeys};
use crate::attribute::map::AttributeMap;
use crate::loot::random::RandomSource;

/// `AbstractHorse.MAX_TEMPER`.
pub const MAX_TEMPER: i32 = 100;

/// `Llama.getMaxTemper`: the llama family's own maximum.
pub const LLAMA_MAX_TEMPER: i32 = 30;

/// `getMaxTemper` of `mob`: the llama and trader llama cap temper at 30, every
/// other horse-family kind at [`MAX_TEMPER`].
pub fn max_temper(mob: &Mob) -> i32 {
    match &mob.species {
        Species::Llama(_) | Species::TraderLlama(_) => LLAMA_MAX_TEMPER,
        _ => MAX_TEMPER,
    }
}

/// `HORSE_FOOD`'s eat values: `(item name, heal, age-up seconds, temper)` in the source's
/// check order (wheat, sugar, hay block, apple, red mushroom, carrot, golden carrot, golden
/// apple and enchanted golden apple).
const FOOD: [(&str, f32, i32, i32); 9] = [
    ("minecraft:wheat", 2.0, 20, 3),
    ("minecraft:sugar", 1.0, 30, 3),
    ("minecraft:hay_block", 20.0, 180, 0),
    ("minecraft:apple", 3.0, 60, 3),
    ("minecraft:red_mushroom", 3.0, 0, 3),
    ("minecraft:carrot", 3.0, 60, 3),
    ("minecraft:golden_carrot", 4.0, 60, 5),
    ("minecraft:golden_apple", 10.0, 240, 10),
    ("minecraft:enchanted_golden_apple", 10.0, 240, 10),
];

/// `getControllingPassenger() instanceof Player` of `AbstractHorse` (the rule of every
/// horse, donkey, mule, llama, skeleton and zombie horse, and the camel family): a saddled
/// horse answers its first player passenger. The override answers before `Mob`'s method, so
/// the `NoAI` check is not reached; an unsaddled one falls back to it and never answers a
/// player.
pub fn player_controls(mob: &Mob) -> bool {
    super::super::saddle::is_saddled(mob)
}

/// The attribute names the horse base writes.
pub mod names {
    /// `minecraft:max_health`.
    pub const MAX_HEALTH: &str = "minecraft:max_health";
    /// `minecraft:movement_speed`.
    pub const MOVEMENT_SPEED: &str = "minecraft:movement_speed";
    /// `minecraft:jump_strength`.
    pub const JUMP_STRENGTH: &str = "minecraft:jump_strength";
    /// `minecraft:follow_range`.
    pub const FOLLOW_RANGE: &str = "minecraft:follow_range";
}

/// The order Paper's attribute map iterates in for the horse family (a hash order that is
/// stable for this key set): the order the `attributes` list is saved in.
pub const ATTRIBUTE_SAVE_ORDER: [&str; 4] = [
    names::FOLLOW_RANGE,
    names::MOVEMENT_SPEED,
    names::JUMP_STRENGTH,
    names::MAX_HEALTH,
];

/// `generateMaxHealth`: `15 + f(8) + f(9)`, where `f` is `nextInt`.
pub fn generate_max_health(random: &mut dyn RandomSource) -> f32 {
    let first = random.next_int_bounded(8);
    let second = random.next_int_bounded(9);
    #[allow(clippy::cast_precision_loss, reason = "small bounded ints")]
    {
        15.0 + first as f32 + second as f32
    }
}

/// `generateJumpStrength`: `0.4F + d × 0.2 + d × 0.2 + d × 0.2` (the float `0.4F` widened to
/// a double before the sum, as Java does).
pub fn generate_jump_strength(random: &mut dyn RandomSource) -> f64 {
    f64::from(0.4_f32)
        + random.next_double() * 0.2
        + random.next_double() * 0.2
        + random.next_double() * 0.2
}

/// `generateSpeed`: `(0.45F + d × 0.3 + d × 0.3 + d × 0.3) × 0.25`.
pub fn generate_speed(random: &mut dyn RandomSource) -> f64 {
    (f64::from(0.45_f32)
        + random.next_double() * 0.3
        + random.next_double() * 0.3
        + random.next_double() * 0.3)
        * 0.25
}

/// `MIN_HEALTH`: `generateMaxHealth(i -> 0)`.
pub const MIN_HEALTH: f64 = 15.0;
/// `MAX_HEALTH`: `generateMaxHealth(i -> i - 1)`.
pub const MAX_HEALTH: f64 = 30.0;
/// `MIN_JUMP_STRENGTH`: `(float)generateJumpStrength(() -> 0)`, the float constant widened.
pub const MIN_JUMP_STRENGTH: f64 = 0.400_000_005_960_464_5;
/// `MAX_JUMP_STRENGTH`: `(float)generateJumpStrength(() -> 1)`: the double is 1.0000000059…
/// and rounds to the float 1.0.
pub const MAX_JUMP_STRENGTH: f64 = 1.0;
/// `MIN_MOVEMENT_SPEED`: `(float)generateSpeed(() -> 0)`.
pub const MIN_MOVEMENT_SPEED: f64 = 0.112_499_997_019_767_76;
/// `MAX_MOVEMENT_SPEED`: `(float)generateSpeed(() -> 1)` (the float widens to
/// 0.3375000059604645).
pub const MAX_MOVEMENT_SPEED: f64 = 0.337_500_005_960_464_5;

/// The horse's `randomizeAttributes`: draw in vanilla's order, then create the instances in
/// Paper's save order.
pub fn randomize_attributes(attributes: &mut AttributeMap, random: &mut dyn RandomSource) {
    let max_health = generate_max_health(random);
    let speed = generate_speed(random);
    let jump = generate_jump_strength(random);
    for name in ATTRIBUTE_SAVE_ORDER {
        attributes.touch(name);
    }
    attributes.set_base(names::MAX_HEALTH, f64::from(max_health));
    attributes.set_base(names::MOVEMENT_SPEED, speed);
    attributes.set_base(names::JUMP_STRENGTH, jump);
}

/// `Mth.clamp`.
fn clamp(value: f64, min: f64, max: f64) -> f64 {
    value.max(min).min(max)
}

/// The clamped parents' midpoint and spread: each parent brought inside the band, the
/// band margin taken, then the average and the widened gap between them, in that order.
fn parent_baseline(parent_one: f64, parent_two: f64, band_low: f64, band_high: f64) -> (f64, f64) {
    let first = clamp(parent_one, band_low, band_high);
    let second = clamp(parent_two, band_low, band_high);
    let headroom = 0.15 * (band_high - band_low);
    let spread = (first - second).abs() + headroom * 2.0;
    // The plain `(a + b) / 2.0`; `f64::midpoint` can round differently.
    #[allow(clippy::manual_midpoint, reason = "the exact float average")]
    let midpoint = (first + second) / 2.0;
    (midpoint, spread)
}

/// `AbstractHorse.createOffspringAttribute`: the parents' midpoint plus their spread
/// times a three-draw quality, mirrored back inside the band when it overshoots.
pub fn create_offspring_attribute(
    parent_one: f64,
    parent_two: f64,
    band_low: f64,
    band_high: f64,
    mut next_double: impl FnMut() -> f64,
) -> f64 {
    assert!(band_high > band_low, "Incorrect range for an attribute");
    let (midpoint, spread) = parent_baseline(parent_one, parent_two, band_low, band_high);
    // Draw order matters: three draws accumulate in order, then take their mean
    // and centre it, exactly as the summed form does.
    let mut roll_total = 0.0;
    for _ in 0..3 {
        roll_total += next_double();
    }
    let roll_offset = roll_total / 3.0 - 0.5;
    let child_value = midpoint + spread * roll_offset;
    if child_value > band_high {
        band_high - (child_value - band_high)
    } else if child_value < band_low {
        band_low + (band_low - child_value)
    } else {
        child_value
    }
}

/// The food values of `item`: `(heal, age-up seconds, temper)`.
pub fn food_values(item: ItemId) -> Option<(f32, i32, i32)> {
    FOOD.iter().find_map(|(name, heal, age_up, temper)| {
        (ItemId::from_name(name) == Some(item)).then_some((*heal, *age_up, *temper))
    })
}

/// Whether `item` is horse food (`#minecraft:horse_food`).
pub fn is_food(item: ItemId) -> bool {
    super::cow::item_tagged(item, "minecraft:horse_food")
}

/// `AbstractHorse.canParent`: tamed, adult, of full health, not a vehicle and carrying
/// nobody, and in love. `vehicle` and `has_passengers` are the stored entity's own.
pub fn can_parent(mob: &Mob, vehicle: bool, has_passengers: bool) -> bool {
    with_horse(mob, HorseData::is_tamed).unwrap_or(false)
        && !mob.is_baby()
        && !vehicle
        && !has_passengers
        && mob.living.health >= mob.living.max_health()
        && mob.mob.ageable.is_some_and(|ageable| ageable.in_love > 0)
}

/// `AbstractHorse`'s fields, shared by every horse-family kind.
#[derive(Debug, Clone, PartialEq)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "vanilla's independent horse flags"
)]
pub struct HorseData {
    /// `Owner` and `Tame` (the tamable base's codec with the abstract horse's keys).
    pub tame: TameData,
    /// `eating` (`EatingHaystack`, the synched eating flag).
    pub eating: bool,
    /// `bred` (`Bred`).
    pub bred: bool,
    /// `temper`.
    pub temper: i32,
    /// The plain horse's packed `Variant` (`colour | markings << 8`); `None` for the other
    /// family kinds, whose own variant keys live in their wrapper data.
    pub variant: Option<i32>,
    /// The chest inventory (`Items`): written by a chested horse or llama, never by the
    /// plain horse.
    pub inventory: MobInventory,
    /// `eatingCounter`.
    pub eating_counter: i32,
    /// `mouthCounter`.
    pub mouth_counter: i32,
    /// `getFlag(64)`: the open mouth.
    pub open_mouth: bool,
    /// `standCounter`.
    pub stand_counter: i32,
    /// `tailCounter`.
    pub tail_counter: i32,
    /// `sprintCounter`.
    pub sprint_counter: i32,
    /// `eatAnim`.
    pub eat_anim: f32,
    /// `eatAnimO`.
    pub eat_anim_o: f32,
    /// `standAnim`.
    pub stand_anim: f32,
    /// `standAnimO`.
    pub stand_anim_o: f32,
    /// `mouthAnim`.
    pub mouth_anim: f32,
    /// `mouthAnimO`.
    pub mouth_anim_o: f32,
    /// `canGallop` (false for a chested horse).
    pub can_gallop: bool,
    /// `gallopSoundCounter`.
    pub gallop_sound_counter: i32,
    /// `onGround` as the last `aiStep` saw it (not saved): `getRiddenInput` reads it.
    pub on_ground: bool,
}

impl Default for HorseData {
    fn default() -> Self {
        Self {
            tame: TameData::default(),
            eating: false,
            bred: false,
            temper: 0,
            variant: None,
            inventory: MobInventory::horse(),
            eating_counter: 0,
            mouth_counter: 0,
            open_mouth: false,
            stand_counter: 0,
            tail_counter: 0,
            sprint_counter: 0,
            eat_anim: 0.0,
            eat_anim_o: 0.0,
            stand_anim: 0.0,
            stand_anim_o: 0.0,
            mouth_anim: 0.0,
            mouth_anim_o: 0.0,
            can_gallop: true,
            gallop_sound_counter: 0,
            on_ground: false,
        }
    }
}

impl HorseData {
    /// `readAdditionalSaveData`'s `AbstractHorse` part (the shared family keys).
    pub fn load(&mut self, nbt: &Compound) {
        self.eating = nbt.boolean("EatingHaystack").unwrap_or(false);
        self.bred = nbt.boolean("Bred").unwrap_or(false);
        self.temper = nbt.int("Temper").unwrap_or(0);
        self.tame.load_with(nbt, TameKeys::ABSTRACT_HORSE);
    }

    /// `addAdditionalSaveData`'s `AbstractHorse` part (the shared family keys).
    pub fn save(&self, out: &mut Compound) {
        out.insert("EatingHaystack", self.eating);
        out.insert("Bred", self.bred);
        out.insert("Temper", self.temper);
        self.tame.save_with(out, TameKeys::ABSTRACT_HORSE);
    }

    /// `Horse.readAdditionalSaveData`: the shared keys, then the packed `Variant`.
    pub fn load_horse(&mut self, nbt: &Compound) {
        self.load(nbt);
        self.variant = nbt.int("Variant");
    }

    /// `Horse.addAdditionalSaveData`: the shared keys, then the packed `Variant`.
    pub fn save_horse(&self, out: &mut Compound) {
        self.save(out);
        if let Some(variant) = self.variant {
            out.insert("Variant", variant);
        }
    }

    /// `isTamed`.
    pub const fn is_tamed(&self) -> bool {
        self.tame.tame
    }

    /// `setTamed`.
    pub const fn set_tamed(&mut self, tamed: bool) {
        self.tame.tame = tamed;
    }

    /// `isEating`.
    pub const fn is_eating(&self) -> bool {
        self.eating
    }

    /// `setEating`.
    pub const fn set_eating(&mut self, eating: bool) {
        self.eating = eating;
    }

    /// `isBred`.
    pub const fn is_bred(&self) -> bool {
        self.bred
    }

    /// `setBred`.
    pub const fn set_bred(&mut self, bred: bool) {
        self.bred = bred;
    }

    /// `isStanding`.
    pub const fn is_standing(&self) -> bool {
        self.stand_counter > 0
    }

    /// `modifyTemper`: clamped to 0..=[`MAX_TEMPER`].
    pub fn modify_temper(&mut self, amount: i32) -> i32 {
        self.modify_temper_capped(amount, MAX_TEMPER)
    }

    /// `modifyTemper` against a kind's own maximum (`getMaxTemper`): clamped to
    /// 0..=`max`.
    pub fn modify_temper_capped(&mut self, amount: i32, max: i32) -> i32 {
        self.temper = (self.temper + amount).clamp(0, max);
        self.temper
    }

    /// `getInventorySize` for the horse family's columns (a plain horse has none).
    pub const fn inventory_size(columns: usize) -> usize {
        columns * 3
    }
}

/// The horse base a wrapper species data exposes (HC and LL implement it for theirs).
pub trait HorseBase {
    /// The `AbstractHorse` fields.
    fn horse(&self) -> &HorseData;
    /// The `AbstractHorse` fields, mutable.
    fn horse_mut(&mut self) -> &mut HorseData;
}

impl HorseBase for HorseData {
    fn horse(&self) -> &HorseData {
        self
    }

    fn horse_mut(&mut self) -> &mut HorseData {
        self
    }
}

/// `mob`'s horse base, for every horse-family species.
pub fn with_horse<'a, R>(mob: &'a Mob, f: impl FnOnce(&'a HorseData) -> R) -> Option<R> {
    let data = match &mob.species {
        Species::Horse(data) => data,
        Species::Donkey(data) => &data.horse,
        Species::Mule(data) => &data.horse,
        Species::SkeletonHorse(data) => &data.horse,
        Species::ZombieHorse(data) => &data.horse,
        Species::Llama(data) => &data.horse,
        Species::TraderLlama(data) => &data.llama.horse,
        _ => return None,
    };
    Some(f(data))
}

/// [`with_horse`] with a mutable base.
pub fn with_horse_mut<'a, R>(
    mob: &'a mut Mob,
    f: impl FnOnce(&'a mut HorseData) -> R,
) -> Option<R> {
    let data = match &mut mob.species {
        Species::Horse(data) => data,
        Species::Donkey(data) => &mut data.horse,
        Species::Mule(data) => &mut data.horse,
        Species::SkeletonHorse(data) => &mut data.horse,
        Species::ZombieHorse(data) => &mut data.horse,
        Species::Llama(data) => &mut data.horse,
        Species::TraderLlama(data) => &mut data.llama.horse,
        _ => return None,
    };
    Some(f(data))
}

/// `AbstractHorse.onElasticLeashPull`: a pulled horse, donkey, mule or llama stops eating.
/// The eating counter keeps its value.
pub fn stop_eating(cx: &mut crate::entity::mob::MobCtx<'_>) {
    if with_horse(cx.mob(), HorseData::is_eating) != Some(true) {
        return;
    }
    with_horse_mut(cx.mob_mut(), |horse| horse.set_eating(false));
    if let Some(horse) = with_horse(cx.mob(), Clone::clone) {
        // Only the flags byte can differ; llamas share it.
        let type_id = cx.type_id();
        super::horse::sync_data(type_id, &horse, &mut cx.base_mut().data);
    }
}

/// `AbstractHorse.dropEquipment`'s inventory: every non-empty stack of the horse's chest
/// inventory that is not protected from dropping; then
/// `AbstractChestedHorse.dropEquipment`'s chest itself.
pub fn capture_inventory_drops(
    world: &mut dyn crate::world::BlockWorld,
    id: i32,
    out: &mut Vec<plank_items::ItemStack>,
) {
    let Some(crate::entity::EntityKind::Mob(mob)) =
        world.context().entities.get_mut(id).map(|e| &mut e.kind)
    else {
        return;
    };
    let Some(inventory) = with_horse(mob, |horse| horse.inventory.clone()) else {
        return;
    };
    for slot in inventory.slots() {
        let Some(stack) = slot.stack() else {
            continue;
        };
        if stack.is_empty() || crate::enchant::prevents_equipment_drop(stack) {
            continue;
        }
        out.push(stack.clone());
    }
    if super::abstract_chested_horse::has_chest(mob)
        && let Some(chest) = plank_items::ItemId::from_name("minecraft:chest")
    {
        out.push(plank_items::ItemStack::of(chest, 1));
    }
}

#[cfg(test)]
mod offspring_tests {
    use super::create_offspring_attribute;

    /// Runs the offspring rule on scripted draws, returning the value and the draw count.
    fn scripted(parent_a: f64, parent_b: f64, min: f64, max: f64, draws: [f64; 3]) -> (f64, usize) {
        let mut taken = 0;
        let mut next = draws.iter().copied();
        let value = create_offspring_attribute(parent_a, parent_b, min, max, || {
            taken += 1;
            next.next().unwrap_or(0.0)
        });
        (value, taken)
    }

    /// The offspring rule pins its float order: both parents clamp first, then the
    /// margin and spread, the left-associated three-draw sum, and the high-side
    /// reflection before the low-side one.
    #[test]
    fn offspring_pins_clamps_draws_and_reflections() {
        #[allow(clippy::float_cmp, reason = "the pinned float order is exact")]
        {
            // Both parents outside the range clamp to its ends; a neutral quality
            // (three middling draws) lands on the average.
            let (value, taken) = scripted(100.0, -100.0, 10.0, 20.0, [0.5, 0.5, 0.5]);
            assert_eq!(taken, 3);
            assert_eq!(value, 15.0);

            // Draw sum order: (1e16 + -1e16) + 1 keeps the last draw, any regrouping
            // loses it. Parents equal at 10 in 0..=20: spread is twice the margin.
            let (value, taken) = scripted(10.0, 10.0, 0.0, 20.0, [1.0e16, -1.0e16, 1.0]);
            assert_eq!(taken, 3);
            let margin = 0.15 * (20.0 - 0.0);
            let spread = (10.0f64 - 10.0).abs() + margin * 2.0;
            let quality = (1.0e16 + -1.0e16 + 1.0) / 3.0 - 0.5;
            assert_eq!(value, 10.0 + spread * quality);

            // High overshoot mirrors back below the top.
            let (value, _) = scripted(20.0, 20.0, 10.0, 20.0, [1.0, 1.0, 1.0]);
            assert_eq!(value, 18.5);
            // Low overshoot mirrors back above the bottom.
            let (value, _) = scripted(10.0, 10.0, 10.0, 20.0, [0.0, 0.0, 0.0]);
            assert_eq!(value, 11.5);
        }
    }
}
