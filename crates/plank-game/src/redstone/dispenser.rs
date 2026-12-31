//! Dispensers and droppers (M9 design D29, RS §1.11): the trigger by power at the block or above
//! (rising: tick 4, then `triggered`), the tick picking a slot with the level random, the
//! behaviour table and droppers inserting through [`crate::container::insert`].
//!
//! # Trigger and tick
//!
//! `neighborChanged`: the block is triggered when a neighbour signals into it or into the block
//! above (quasi-connectivity). On the rising edge a block tick is scheduled in 4, then
//! `triggered` is set (flags 2); on the falling edge `triggered` is cleared (flags 2).
//! Placement does not trigger. The tick picks a slot by reservoir sampling over the non-empty
//! slots with the level random (`nextInt(k)` for the k-th non-empty slot, kept when 0); with
//! none, level event 1001 (the failed click).
//!
//! # Dispenser behaviours
//!
//! The chosen stack goes to the behaviour of its item (`DispenseItemBehavior`), then the slot is
//! set to what the behaviour returns (one `setChanged`). A behaviour's `dispense` runs its
//! action, then level event 1000 (the click; 1001 for an optional behaviour that failed) and
//! level event 2000 (the smoke, data = facing). In 26.4 (`DispenseBehavior.dispense`) the smoke
//! goes first and the success sound after it: the click 1000 by default, but the flint and
//! steel's use sound, the bottle fill sound or a projectile's launch sound where the behaviour
//! has one; a stopping failure is the failed click 1001 after the smoke, but a chain that ran
//! out (the carved pumpkin's and the wither skull's when neither placing nor equipping took
//! the item) plays the failed click before the smoke. Some 26.4 behaviours also play a sound inside
//! their action: the primed TNT, the chest equip, the bucket pickup, the beehive shear, the
//! bottle empty of mud, the plant growth's 1505 and the armor stand place. In M9 the domain sees
//! no entities, so:
//!
//! * equippable stacks equip the first entity in front that can take them
//!   (`canEquipWithDispenser`: a mob gets a guaranteed drop and persistence, a player the
//!   stack queued in its slot, an armor stand the stand's slot), else they are dropped;
//!   a chest equips a tamed mount in front (26.4 with its equip sound), else it drops,
//!   a carved pumpkin is placed when it completes a golem and a wither skeleton skull
//!   when it completes the wither structure (both then run their spawn check), each else
//!   equipped, else it fails; a `#sulfur_cube_swallowable` stack (and a TNT block first,
//!   in 26.3 after the `tnt_explodes` check) goes to a sulfur cube in front, else it
//!   drops, in 26.4 after the glowstone's and the pumpkin's first behaviour too; a
//!   brush brushes an adult armadillo in front (a scute, 16 durability), else it
//!   fails; shears harvest a full beehive or shear an entity in front (leash
//!   connections first, then a shearable mob), else they fail (1001);
//! * TNT (M10 design D18): a primed TNT at the bottom centre of the block in front (no owner,
//!   `entity.tnt.primed`), one item used; when `tnt_explodes` is false the behaviour fails
//!   (1001) and keeps the item;
//! * the 13 projectile items (M10b design B37: arrow, tipped and spectral arrows, snowball, the
//!   three eggs, experience bottle, splash and lingering potions, firework rocket, fire charge,
//!   wind charge) shoot through [`super::dispense_projectile::dispense`] (its own level events
//!   1002, 1004, 1018 or 1051, then 2000); while it dispenses nothing they stay inert;
//! * boats are placed by BT (a boat on water in front, or on air above water, spawns
//!   as a live vehicle facing the dispenser; where vanilla drops it instead it is
//!   dropped);
//! * spawn eggs (M11b, `SpawnEggItemBehavior`): the egg's mob spawns in the block in front for
//!   `DISPENSE_EGG` (`spawn_egg`), moved down onto what it stands on unless the dispenser
//!   faces up; one egg is used when it was added, and the dispenser clicks either way;
//! * bone meal (M9b D34): `growCrop`, else `growWaterPlant`, on the block in front
//!   ([`bone_meal::dispense`]): level event 1505 there and the click when it did something,
//!   the failed click (1001) otherwise;
//! * flint and steel (M9b D22): an exploding sulfur cube in front is primed first, else
//!   fire placed in front, or a campfire, candle or candle cake lit
//!   ([`fire::starter::dispense_flint_and_steel`]), one durability point on success; TNT in
//!   front primes and is removed (M10 design D18), or fails (1001) when `tnt_explodes` is
//!   false;
//! * the default drop: one item spawned at the dispense position (0.7 blocks out of the centre,
//!   lowered by 0.125 vertically or 0.15625 horizontally) with vanilla's spread from the level
//!   random (accuracy 6), no pickup delay;
//! * filled buckets (water, lava, powder snow, the fish and mob buckets) pour through
//!   [`bucket::empty_contents`] and spawn their mob, handing the empty bucket back; the
//!   empty bucket picks up a liquid source, a waterlogged block, a bubble column or powder snow
//!   (without the pickup sound, like vanilla's `pickupBlock`); shulker boxes are placed like
//!   `BlockItem.place` with a directional context (facing the dispenser's facing, or up when the
//!   block below the target is not air); glass bottles fill from water or a full beehive;
//!   glowstone charges a respawn anchor; honeycomb waxes copper; shears harvest a full beehive;
//!   a water bottle turns a block of `#convertible_to_mud` into mud (its splash particles are not
//!   sent: the outbox has no particles). A harvested beehive also releases its bees
//!   (`releaseBeesAndResetHoneyLevel` with `BEE_RELEASED`, no player).
//!
//! A behaviour that gives a remainder (`consumeWithRemainder`: an emptied bucket, a filled
//! bottle) puts it back into the dispenser (`insertItem`: the first empty slot or stack of the
//! same item) or, when it does not fit, drops it with its own 1000 and 2000.
//!
//! In 26.4 a stack's `dispense_behavior` component replaces the table above when present: a
//! registry reference resolves through the `minecraft:dispense_behavior` registry data to its
//! list, an inline list runs as written, and the chain stops or falls through exactly as the
//! official `DispenseBehavior.dispense` runs it (the smoke, then the behaviour's success or
//! failure sound; a chain that runs out clicks failed before the smoke). Without the
//! component the official chain is empty and runs out at once (the failed click, then the
//! smoke, the stack kept); the table above is 26.3's routing, and in 26.4 it is reached
//! only through each item's default component value.
//!
//! # Droppers
//!
//! A dropper's chosen stack goes, one item at a time, into the M9 container in front
//! ([`insert::receiver_at`]) through the facing's opposite face; when nothing is in front it is
//! dropped like the default behaviour. A container that cannot take the item keeps the stack
//! where it is, silently.
//!
//! # The store
//!
//! The dispenser's slots are copied out of the block-entity store before the behaviour runs
//! (the behaviour changes the world, and the entry stays readable meanwhile) and written back
//! afterwards with the `setChanged` count of vanilla's `setItem` calls, then committed
//! (write-through, comparator updates). A block entity decoded again in between (replaced) is
//! left alone.

use plank_items::components::dispense::{DispenseBehavior, DispenseBehaviorKind};
use plank_items::components::equippable::{EquipmentSlot, Equippable};
use plank_items::registry::Holder;
use plank_items::{ComponentType, ComponentValue, ItemId, ItemSlot, ItemStack};
use plank_types::{BlockPos, GameMode, Vec3};

use crate::block_entity;
use crate::blocks::families::block_entity::{apply_block_entity_data, apply_components};
use crate::blocks::families::state::{
    self, get_bool, get_dir, get_int, in_static_tag, same_block, step, with_bool, with_int,
};
use crate::blocks::reactor::{Reactor, reactor};
use crate::blocks::sign::play_block_sound;
use crate::container::insert::{self, insert_into, receiver_at, set_quietly};
use crate::entity::EntityKind;
use crate::entity::index::IndexEntry;
use crate::entity::mob::species::Species;
use crate::fire;
use crate::fluids;
use crate::interaction::bottle::{is_water_bottle, water_bottle};
use crate::interaction::place::{PLACE_FLAGS, block_of_item, placement_state};
use crate::interaction::place_context::{Hand, Hit, PlaceContext, Placer};
use crate::interaction::{bone_meal, bucket};
use crate::inventory::durability::hurt_and_break;
use crate::loot::random::RandomSource;
use crate::menu::Storage;
use crate::menu::slot::CONTAINER_MAX_STACK;
use crate::redstone::signal::has_neighbor_signal;
use crate::world::events::{SoundSource, WorldEvent};
use crate::world::flags::UpdateFlags;
use crate::world::game_event::{GameEvent, GameEventContext, block_center, post_equip_event};
use crate::world::ticks::schedule_block_tick;
use crate::world::{BlockWorld, Direction, PlayerEquipmentUpdate, PlayerFacts, relative};

/// `DispenserBlock.TRIGGER_DURATION`: the tick after the rising edge.
pub const TRIGGER_DELAY: i32 = 4;
/// `DefaultDispenseItemBehavior.DEFAULT_ACCURACY`.
pub const ACCURACY: i32 = 6;
/// Level event of the click (`SOUND_DISPENSER_DISPENSE`).
pub const CLICK: i32 = 1000;
/// Level event of the failed click (`SOUND_DISPENSER_FAIL`).
pub const FAIL: i32 = 1001;
/// Level event of the smoke (`PARTICLES_SHOOT_SMOKE`), data = facing.
pub const SMOKE: i32 = 2000;
/// Level event of a broken block (powder snow picked up).
const BREAK: i32 = 2001;
/// Level event of honeycomb waxing.
const WAX_ON: i32 = 3003;
/// How far out of the centre items are dispensed.
const DISPENSE_SCALE: f64 = 0.7;
/// The honey level at which a beehive can be harvested.
const FULL_HONEY: i32 = 5;
/// `neighborChanged` (dispensers and droppers); see the module documentation.
pub fn neighbor_changed(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    source_block: u32,
    moved_by_piston: bool,
) {
    let _ = (source_block, moved_by_piston);
    let should_trigger = has_neighbor_signal(world.as_dyn(), pos)
        || has_neighbor_signal(world.as_dyn(), relative(pos, Direction::Up));
    let triggered = get_bool(state, "triggered");
    if should_trigger && !triggered {
        schedule_block_tick(world, pos, state, TRIGGER_DELAY);
        world.set_block_default(
            pos,
            with_bool(state, "triggered", true),
            UpdateFlags::CLIENTS,
        );
    } else if !should_trigger && triggered {
        world.set_block_default(
            pos,
            with_bool(state, "triggered", false),
            UpdateFlags::CLIENTS,
        );
    }
}

/// The scheduled block tick (dispensers and droppers): `dispenseFrom`.
pub fn tick(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
    if reactor(state) == Reactor::Dropper {
        drop_from(world, state, pos);
    } else {
        dispense_from(world, state, pos);
    }
}

/// `level.levelEvent(event, pos, data)`: for every player within 64 blocks.
pub(crate) fn level_event(world: &mut dyn BlockWorld, event: i32, pos: BlockPos, data: i32) {
    world.context().events.push(WorldEvent::LevelEvent {
        event,
        pos,
        data,
        global: false,
        except: None,
    });
}

/// The centre of `pos` moved `DISPENSE_SCALE` towards `direction` (`getDispensePosition`).
pub(crate) fn dispense_position(pos: BlockPos, direction: Direction) -> [f64; 3] {
    let [sx, sy, sz] = step(direction);
    [
        f64::from(pos.x) + 0.5 + DISPENSE_SCALE * f64::from(sx),
        f64::from(pos.y) + 0.5 + DISPENSE_SCALE * f64::from(sy),
        f64::from(pos.z) + 0.5 + DISPENSE_SCALE * f64::from(sz),
    ]
}

/// `DefaultDispenseItemBehavior.spawnItem`: `stack` as an item entity at `position`, lowered by
/// 0.125 (vertical `direction`) or 0.15625, with a motion drawn from the level random: a push
/// of 0.2–0.3 along the direction and 0.2 up, each spread by a triangle of
/// `0.0172275 × accuracy`. No pickup delay.
pub(crate) fn spawn_item(
    world: &mut dyn BlockWorld,
    stack: ItemStack,
    accuracy: i32,
    direction: Direction,
    position: [f64; 3],
) {
    let [sx, sy, sz] = step(direction);
    let drop = if sy == 0 { 0.156_25 } else { 0.125 };
    let random = &mut world.context().random;
    let pow = random.next_double() * 0.1 + 0.2;
    let deviation = 0.017_227_5 * f64::from(accuracy);
    let motion = [
        random.triangle(f64::from(sx) * pow, deviation),
        random.triangle(0.2, deviation),
        random.triangle(f64::from(sz) * pow, deviation),
    ];
    world.context().events.push(WorldEvent::SpawnItem {
        pos: [position[0], position[1] - drop, position[2]],
        stack,
        motion: Some(motion),
        pickup_delay: 0,
        thrower: None,
        owner: None,
        motion_drawn: false,
    });
}

/// `getRandomSlot`: reservoir sampling over the non-empty slots with the level random. Locked
/// stacks (which vanilla would have dropped at load) count as empty.
pub(crate) fn random_slot(slots: &[ItemSlot], random: &mut dyn RandomSource) -> Option<usize> {
    let mut chosen = None;
    let mut odds = 1;
    for (index, slot) in slots.iter().enumerate() {
        if matches!(slot, ItemSlot::Stack(_)) {
            if random.next_int_bounded(odds) == 0 {
                chosen = Some(index);
            }
            odds += 1;
        }
    }
    chosen
}

/// The facing of a dispenser or dropper state.
fn facing(state: u16) -> Direction {
    get_dir(state, "facing").unwrap_or(Direction::North)
}

/// The dispensing block (`BlockSource`) with a copy of its slots.
struct Source {
    pos: BlockPos,
    facing: Direction,
    generation: u64,
    slots: Vec<ItemSlot>,
    /// `setChanged` calls since the copy.
    changes: u32,
}

impl Source {
    /// The dispenser at `pos` (in `state`), `None` without its block entity (vanilla logs a
    /// warning and does nothing).
    fn open(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) -> Option<Self> {
        let generation = block_entity::ensure(world, pos)?;
        let contents = world.context_ref().block_entities.get(pos)?.contents()?;
        let slots = (0..contents.size())
            .map(|i| contents.get(i).clone())
            .collect();
        Some(Self {
            pos,
            facing: facing(state),
            generation,
            slots,
            changes: 0,
        })
    }

    /// The block in front.
    fn target(&self) -> BlockPos {
        relative(self.pos, self.facing)
    }

    /// `getDispensePosition`.
    fn dispense_position(&self) -> [f64; 3] {
        dispense_position(self.pos, self.facing)
    }

    /// `BaseContainerBlockEntity.setItem`: limited to the slot's maximum, one `setChanged`.
    fn set_item(&mut self, slot: usize, mut stack: ItemStack) {
        let limit = stack.max_stack_size().min(CONTAINER_MAX_STACK);
        if stack.count() > limit {
            stack.set_count(limit);
        }
        if let Some(target) = self.slots.get_mut(slot) {
            *target = ItemSlot::from_stack(stack);
            self.changes += 1;
        }
    }

    /// The dispensed stack, shrunk in place while the behaviour runs (no `setChanged`).
    fn mirror(&mut self, slot: usize, stack: &ItemStack) {
        if let Some(target) = self.slots.get_mut(slot) {
            *target = ItemSlot::from_stack(stack.clone());
        }
    }

    /// `DispenserBlockEntity.insertItem`: into the first empty slot or stack of the same item
    /// with the same components, in slot order; returns what did not fit.
    fn insert_item(&mut self, mut stack: ItemStack) -> ItemStack {
        let max = stack.max_stack_size().min(CONTAINER_MAX_STACK);
        for index in 0..self.slots.len() {
            match &mut self.slots[index] {
                ItemSlot::Empty => {
                    let count = stack.count().min(max);
                    if count > 0 {
                        let part = stack.split(count);
                        self.set_item(index, part);
                    }
                }
                ItemSlot::Stack(target) if target.is_same_item_same_components(&stack) => {
                    let count = stack.count().min(max - target.count());
                    if count > 0 {
                        stack.shrink(count);
                        target.grow(count);
                    }
                }
                _ => continue,
            }
            if stack.is_empty() {
                break;
            }
        }
        stack
    }

    /// Writes the slots back into the live entry and commits it.
    fn close(self, world: &mut dyn BlockWorld) {
        if world.context_ref().block_entities.generation(self.pos) != Some(self.generation) {
            return;
        }
        let Self {
            pos,
            slots,
            changes,
            ..
        } = self;
        block_entity::with_live(world, pos, |_, live| {
            let Some(contents) = live.contents_mut() else {
                return;
            };
            for (index, slot) in slots.into_iter().enumerate() {
                if *contents.get(index) != slot {
                    set_quietly(contents, index, slot);
                }
            }
            for _ in 0..changes {
                contents.set_changed();
            }
        });
    }
}

/// `DispenserBlock.dispenseFrom`.
fn dispense_from(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
    let Some(mut source) = Source::open(world, state, pos) else {
        return;
    };
    let Some(slot) = random_slot(&source.slots, &mut world.context().random) else {
        level_event(world, FAIL, pos, 0);
        world.post_game_event(
            GameEvent::BLOCK_ACTIVATE,
            block_center(pos),
            &GameEventContext::of_state(state),
        );
        return;
    };
    let Some(stack) = source.slots[slot].stack().cloned() else {
        return;
    };
    if in_26_4() {
        // 26.4 (`DispenserBlock.getDispenseMethods`): the stack's `dispense_behavior`
        // holder names the chain (a registry reference or an inline list); without the
        // component (removed, or an item that has none) the chain is empty and runs out
        // at once, keeping the stack. Every item's default component supplies its chain
        // here, so the built-in table below is 26.3's routing.
        let list = match stack.get(ComponentType::DISPENSE_BEHAVIOR) {
            Some(ComponentValue::DispenseBehavior(holder)) => resolve_behaviours(holder),
            _ => Vec::new(),
        };
        let result = dispense_chain(world, &mut source, slot, stack, &list);
        source.set_item(slot, result);
        source.close(world);
        return;
    }
    let behaviour = behaviour_of(world.as_dyn(), &source, &stack);
    if behaviour == Behaviour::Projectile {
        // M10b (B37): the projectile behaviour plays its own level events; when it dispenses
        // nothing the item stays, like an inert behaviour.
        let mut stack = stack;
        if super::dispense_projectile::dispense(world, pos, source.facing, &mut stack) {
            source.set_item(slot, stack);
            source.close(world);
        }
        return;
    }
    let result = dispense(world, &mut source, slot, stack, behaviour);
    source.set_item(slot, result);
    source.close(world);
}

/// `DropperBlock.dispenseFrom`.
fn drop_from(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
    let Some(mut source) = Source::open(world, state, pos) else {
        return;
    };
    let Some(slot) = random_slot(&source.slots, &mut world.context().random) else {
        level_event(world, FAIL, pos, 0);
        // 26.4: the dropper inherits the dispenser's `dispenseFrom`, empty click included.
        if in_26_4() {
            world.post_game_event(
                GameEvent::BLOCK_ACTIVATE,
                block_center(pos),
                &GameEventContext::of_state(state),
            );
        }
        return;
    };
    let Some(stack) = source.slots[slot].stack().cloned() else {
        return;
    };
    let remaining = match receiver_at(world, source.target()) {
        None => default_dispense(world, &source, stack),
        Some(receiver) => {
            let left = insert_into(
                world,
                receiver,
                source.facing.opposite(),
                stack.copy_with_count(1),
            );
            let mut remaining = stack;
            if left.is_empty() {
                remaining.shrink(1);
            }
            remaining
        }
    };
    source.set_item(slot, remaining);
    source.close(world);
}

/// What a dispenser does with an item (`DispenseItemBehavior`, as M9 runs it).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Behaviour {
    /// `DefaultDispenseItemBehavior`: drop one.
    Default,
    /// A boat or minecart that vanilla drops instead of placing: a nested default dispense.
    NestedDefault,
    /// A boat or minecart placed in front (BT/MC): the entity spawns and one item is used.
    Boat,
    /// A minecart placed on a rail (or on air above one): the cart entity spawns.
    Minecart,
    /// The brush (`BrushArmadilloDispenseBehavior` in 26.4): an armadillo in front
    /// is brushed for 16 durability; otherwise the behaviour fails.
    Brush,
    /// Water, lava and powder snow buckets.
    FilledBucket,
    /// The empty bucket.
    EmptyBucket,
    /// Shulker boxes.
    ShulkerBox,
    /// Glass bottles.
    GlassBottle,
    /// Glowstone.
    Glowstone,
    /// Shears.
    Shears,
    /// Honeycomb.
    Honeycomb,
    /// Potions (water bottles make mud).
    Potion,
    /// Flint and steel (M9b D22).
    FlintAndSteel,
    /// Bone meal (M9b D34).
    BoneMeal,
    /// TNT (M10 design D18).
    Tnt,
    /// The 13 projectile items (M10b design B37).
    Projectile,
    /// Spawn eggs (M11b).
    SpawnEgg,
    /// A saddle (M11d RD): equips a saddleable entity in front, else drops.
    Saddle,
    /// A harness (M11d HG): equips a happy ghast in front, else drops.
    Harness,
    /// An armor stand item: the stand spawns in front (v1.0).
    ArmorStand,
    /// A chest (26.3's optional behaviour, 26.4's `EquipChestBehavior` then drop): a
    /// tamed, unchested chested horse in front takes it, else it is dropped.
    Chest,
    /// A carved pumpkin (26.3's optional behaviour; 26.4's golem-then-equip chain): placed
    /// when it completes a golem, else equipped, else the behaviour fails.
    CarvedPumpkin,
    /// A wither skeleton skull (26.3's optional behaviour; 26.4's wither-then-equip
    /// chain): placed (and the wither check run) when it completes the structure, else
    /// equipped, else the behaviour fails.
    WitherSkull,
    /// Any other dispensable equippable item (26.3's default method, 26.4's equipment
    /// chain): the first entity in front that can take it wears it, else it is dropped.
    Equip,
    /// A `#sulfur_cube_swallowable` stack that is not equippable (26.3's default
    /// method behind the equippable arm, 26.4's default chain): a sulfur cube in
    /// front swallows one, else it is dropped. The TNT, glowstone (26.4) and carved
    /// pumpkin (26.4) behaviours try the cube in their own arms.
    SulfurCube,
}

/// The items `ProjectileDispenseBehavior` shoots (M10b design B37).
const PROJECTILE_ITEMS: [&str; 14] = [
    "arrow",
    "tipped_arrow",
    "spectral_arrow",
    "egg",
    "blue_egg",
    "brown_egg",
    "snowball",
    "ice_ball",
    "experience_bottle",
    "splash_potion",
    "lingering_potion",
    "firework_rocket",
    "fire_charge",
    "wind_charge",
];

/// The behaviour of `stack` in the dispenser `source` (`getDispenseMethod`, with the M9
/// resolutions of the module documentation).
fn behaviour_of(world: &dyn BlockWorld, source: &Source, stack: &ItemStack) -> Behaviour {
    let name = stack.item().name();
    let name = name.strip_prefix("minecraft:").unwrap_or(name);
    if PROJECTILE_ITEMS.contains(&name) {
        return Behaviour::Projectile;
    }
    match name {
        "water_bucket"
        | "lava_bucket"
        | "powder_snow_bucket"
        | "cod_bucket"
        | "salmon_bucket"
        | "pufferfish_bucket"
        | "axolotl_bucket"
        | "tadpole_bucket"
        | "sulfur_cube_bucket"
        | "tropical_fish_bucket" => Behaviour::FilledBucket,
        "bucket" => Behaviour::EmptyBucket,
        "glass_bottle" => Behaviour::GlassBottle,
        "glowstone" => Behaviour::Glowstone,
        "shears" => Behaviour::Shears,
        "honeycomb" => Behaviour::Honeycomb,
        "potion" => Behaviour::Potion,
        "flint_and_steel" => Behaviour::FlintAndSteel,
        "bone_meal" => Behaviour::BoneMeal,
        "tnt" => Behaviour::Tnt,
        "brush" => Behaviour::Brush,
        "carved_pumpkin" => Behaviour::CarvedPumpkin,
        "wither_skeleton_skull" => Behaviour::WitherSkull,
        // M11d RD: the saddle row.
        "saddle" => Behaviour::Saddle,
        "armor_stand" => Behaviour::ArmorStand,
        // M11d HG: the harness row (a body-slot equippable allowed by the harness tag).
        _ if crate::entity::mob::kinds::happy_ghast::can_equip_harness(stack.item()) => {
            Behaviour::Harness
        }
        "chest" => Behaviour::Chest,
        _ if insert::is_shulker_box_item(stack) => Behaviour::ShulkerBox,
        _ if name.ends_with("_boat") || name.ends_with("_raft") => boat(world, source),
        _ if name.ends_with("minecart") => minecart(world, source),
        _ if name.ends_with("_spawn_egg") && stack.has(ComponentType::ENTITY_DATA) => {
            Behaviour::SpawnEgg
        }
        // 26.3 routes every stack with an `equippable` component here (the default
        // method); 26.4 only the stacks whose `dispense_behavior` is the equipment chain.
        _ if equipment_reaches(stack) => Behaviour::Equip,
        _ if crate::entity::mob::kinds::sulfur_cube::is_swallowable(stack.item()) => {
            Behaviour::SulfurCube
        }
        _ => Behaviour::Default,
    }
}

/// Whether `stack` reaches the equipment behaviour: in 26.3 every stack with an
/// `equippable` component (the default dispense method), in 26.4 only a stack whose
/// `dispense_behavior` component is the equipment chain.
fn equipment_reaches(stack: &ItemStack) -> bool {
    if in_26_4() {
        match stack.get(ComponentType::DISPENSE_BEHAVIOR) {
            Some(ComponentValue::DispenseBehavior(holder)) => match &**holder {
                Holder::Reference(id) => id.name() == "minecraft:equipment",
                // The inline form of the same chain: equip, then drop.
                Holder::Direct(list) => {
                    list.as_slice()
                        == [
                            DispenseBehavior::Unit(DispenseBehaviorKind::Equip),
                            DispenseBehavior::Unit(DispenseBehaviorKind::DropItem),
                        ]
                }
            },
            _ => false,
        }
    } else {
        crate::menu::slot::equippable(stack).is_some()
    }
}

/// The behaviours a 26.4 `dispense_behavior` holder names: an inline list as written, a
/// registry reference through the `minecraft:dispense_behavior` registry data (an unknown
/// reference names nothing, like the empty chain).
fn resolve_behaviours(
    holder: &plank_items::components::dispense::DispenseBehaviorHolder,
) -> Vec<DispenseBehavior> {
    match holder {
        Holder::Direct(list) => (**list).clone(),
        Holder::Reference(reference) => dispense_registry(reference.name()).unwrap_or_default(),
    }
}

/// One registry entry's behaviour list, decoded once from its registry JSON.
fn dispense_registry(name: &str) -> Option<Vec<DispenseBehavior>> {
    use std::collections::HashMap;

    use plank_data::game_data::PerVersion;
    use plank_items::codec::Codec;
    use plank_items::ops::JsonOps;

    static TABLE: PerVersion<HashMap<&'static str, Vec<DispenseBehavior>>> = PerVersion::new();
    #[cfg(test)]
    plank_mojang::testing::install_registries().expect("official server jar");
    let table = TABLE.get_or_init(|| {
        plank_data::registry::registry_data("minecraft:dispense_behavior")
            .unwrap_or(&[])
            .iter()
            .filter_map(|(entry, json)| {
                let value: serde_json::Value = serde_json::from_str(json).ok()?;
                let list = Vec::<DispenseBehavior>::decode(&JsonOps, &value).ok()?;
                Some((*entry, list))
            })
            .collect()
    });
    table.get(name).cloned()
}

/// How one behaviour in a 26.4 chain ended (`DispenseResult`): a non-stopping failure
/// falls through to the next behaviour with the stack as it stands.
enum Chain {
    Continue(ItemStack),
    Success(ItemStack),
    StoppingFailure(ItemStack),
}

/// `DispenseBehavior.dispense`: run each behaviour until one stops the chain (its
/// animation and success or failure sound play, then its remaining stack is kept); a
/// chain that runs out plays the failed click before the smoke and keeps the stack.
fn dispense_chain(
    world: &mut dyn BlockWorld,
    source: &mut Source,
    slot: usize,
    mut stack: ItemStack,
    behaviours: &[DispenseBehavior],
) -> ItemStack {
    for behaviour in behaviours {
        match execute_chain(world, source, slot, stack, behaviour) {
            Chain::Continue(remaining) => stack = remaining,
            Chain::Success(remaining) => {
                chain_animation(world, source, behaviour);
                chain_success_sound(world, source, behaviour);
                return remaining;
            }
            Chain::StoppingFailure(remaining) => {
                chain_animation(world, source, behaviour);
                chain_failure_sound(world, source, behaviour);
                return remaining;
            }
        }
    }
    level_event(world, FAIL, source.pos, 0);
    level_event(world, SMOKE, source.pos, source.facing as i32);
    stack
}

/// `playAnimation`: the smoke, except the container insertion, which is silent.
fn chain_animation(world: &mut dyn BlockWorld, source: &Source, behaviour: &DispenseBehavior) {
    if !matches!(
        behaviour,
        DispenseBehavior::Unit(DispenseBehaviorKind::InsertIntoContainer)
    ) {
        level_event(world, SMOKE, source.pos, source.facing as i32);
    }
}

/// `playSuccessSound`: the click by default; the bottle fill, the flint use or the
/// configured launch sound where the behaviour has one; silent for the insertion.
fn chain_success_sound(world: &mut dyn BlockWorld, source: &Source, behaviour: &DispenseBehavior) {
    match behaviour {
        DispenseBehavior::Unit(DispenseBehaviorKind::FillBottle) => {
            play_face_sound(world, source, "minecraft:item.bottle.fill", 1.0, 1.0);
        }
        DispenseBehavior::Unit(DispenseBehaviorKind::Ignite) => {
            play_flint_sound(world, source.target());
        }
        DispenseBehavior::Unit(DispenseBehaviorKind::InsertIntoContainer) => {}
        DispenseBehavior::ShootProjectile { sound, .. } => {
            super::dispense_projectile::play_shoot_sound(
                world,
                source.pos,
                source.facing,
                sound.as_ref(),
            );
        }
        _ => level_event(world, CLICK, source.pos, 0),
    }
}

/// `playFailureSound`: the failed click, except the silent insertion.
fn chain_failure_sound(world: &mut dyn BlockWorld, source: &Source, behaviour: &DispenseBehavior) {
    if !matches!(
        behaviour,
        DispenseBehavior::Unit(DispenseBehaviorKind::InsertIntoContainer)
    ) {
        level_event(world, FAIL, source.pos, 0);
    }
}

/// One behaviour's `execute` in a 26.4 chain.
fn execute_chain(
    world: &mut dyn BlockWorld,
    source: &mut Source,
    slot: usize,
    stack: ItemStack,
    behaviour: &DispenseBehavior,
) -> Chain {
    match behaviour {
        DispenseBehavior::Unit(kind) => execute_unit(world, source, slot, stack, *kind),
        DispenseBehavior::ShootProjectile {
            offset,
            scale,
            uncertainty,
            power,
            ..
        } => {
            let mut stack = stack;
            if super::dispense_projectile::dispense_custom(
                world,
                source.pos,
                source.facing,
                &mut stack,
                *offset,
                *scale,
                *uncertainty,
                *power,
            ) {
                Chain::Success(stack)
            } else {
                Chain::Continue(stack)
            }
        }
        DispenseBehavior::TransformBlock { transformer } => {
            execute_transform(world, source, stack, transformer.name())
        }
    }
}

/// `TransformBlockDispenseBehavior.execute`: the named transformer on the block in front
/// (the hit at the dispenser's edge, no player); a success keeps the stack as the
/// transform left it (used up or damaged), a pass falls through.
fn execute_transform(
    world: &mut dyn BlockWorld,
    source: &Source,
    mut stack: ItemStack,
    transformer: &str,
) -> Chain {
    let target = source.target();
    let [sx, sy, sz] = step(source.facing).map(f64::from);
    let edge = 0.500_009_999_999_747_4;
    let hit = Hit {
        pos: target,
        face: source.facing.opposite(),
        location: Vec3::new(
            f64::from(source.pos.x) + 0.5 + edge * sx,
            f64::from(source.pos.y) + 0.5 + edge * sy,
            f64::from(source.pos.z) + 0.5 + edge * sz,
        ),
        inside: false,
    };
    let placer = no_player();
    let mut random = world.context().random.clone();
    let worked = crate::blocks::families::tier2_tools::transform_block_named(
        world,
        &placer,
        &mut random,
        Hand::Main,
        &mut stack,
        &ItemStack::EMPTY,
        hit,
        transformer,
    );
    world.context().random = random;
    if worked.is_some() {
        Chain::Success(stack)
    } else {
        Chain::Continue(stack)
    }
}

/// One unit behaviour's `execute` in a 26.4 chain: the built-in behaviours' actions
/// without their built-in fallbacks (the chain here supplies them).
#[allow(clippy::too_many_lines, reason = "one arm per behaviour type")]
fn execute_unit(
    world: &mut dyn BlockWorld,
    source: &mut Source,
    slot: usize,
    mut stack: ItemStack,
    kind: DispenseBehaviorKind,
) -> Chain {
    let target = source.target();
    match kind {
        DispenseBehaviorKind::BrushArmadillo => {
            if brush_armadillo_in_front(world, target) {
                hurt_and_break(&mut stack, 16, false, &mut world.context().random);
                Chain::Success(stack)
            } else {
                Chain::Continue(stack)
            }
        }
        DispenseBehaviorKind::ChargeRespawnAnchor => {
            let anchor = world.state(target);
            if state::name(anchor) != "minecraft:respawn_anchor" {
                return Chain::Continue(stack);
            }
            let charges = get_int(anchor, "charges").unwrap_or(0);
            if charges == 4 {
                return Chain::StoppingFailure(stack);
            }
            let charged = with_int(anchor, "charges", charges + 1);
            world.set_block_default(target, charged, UpdateFlags::ALL);
            world.post_game_event(
                GameEvent::BLOCK_CHANGE,
                block_center(target),
                &GameEventContext::of_state(charged),
            );
            play_block_sound(world, target, "minecraft:block.respawn_anchor.charge");
            stack.shrink(1);
            Chain::Success(stack)
        }
        DispenseBehaviorKind::ConvertToMud => match convert_mud(world, source, slot, stack) {
            Ok(done) => Chain::Success(done),
            Err(stack) => Chain::Continue(stack),
        },
        DispenseBehaviorKind::DropItem => Chain::Success(default_execute(world, source, stack)),
        DispenseBehaviorKind::EmptyBucket => {
            if bucket::empty_contents(world, None, &stack, target, None) {
                let empty = item("bucket");
                Chain::Success(consume_with_remainder(world, source, slot, stack, empty))
            } else {
                Chain::Continue(stack)
            }
        }
        DispenseBehaviorKind::Equip => {
            if equip_in_front(world, target, &mut stack) {
                Chain::Success(stack)
            } else {
                Chain::Continue(stack)
            }
        }
        DispenseBehaviorKind::EquipChest => {
            if equip_chest_in_front(world, source, &mut stack) {
                Chain::Success(stack)
            } else {
                Chain::Continue(stack)
            }
        }
        DispenseBehaviorKind::EquipSulfurCube => {
            if crate::entity::mob::kinds::sulfur_cube::is_swallowable(stack.item())
                && equip_sulfur_in_front(world, target, &stack)
            {
                stack.shrink(1);
                Chain::Success(stack)
            } else {
                Chain::Continue(stack)
            }
        }
        DispenseBehaviorKind::FillBottle => match fill_bottle(world, source, slot, stack) {
            Ok(done) => Chain::Success(done),
            Err(stack) => Chain::Continue(stack),
        },
        DispenseBehaviorKind::FillBucket => {
            let sound = pickup_sound(world, target);
            match pickup(world, target) {
                Some(filled) if !filled.is_empty() => {
                    play_block_centre_sound(world, target, sound, 1.0, 1.0);
                    world.post_game_event(
                        GameEvent::FLUID_PICKUP,
                        block_center(target),
                        &GameEventContext::default(),
                    );
                    let filled = item_of(filled.item());
                    Chain::Success(consume_with_remainder(world, source, slot, stack, filled))
                }
                _ => Chain::Continue(stack),
            }
        }
        DispenseBehaviorKind::GrowPlant => {
            if bone_meal::dispense(world, target, &mut stack) {
                Chain::Success(stack)
            } else {
                Chain::Continue(stack)
            }
        }
        DispenseBehaviorKind::Ignite => {
            if ignite_execute(world, source) {
                hurt_and_break(&mut stack, 1, false, &mut world.context().random);
                Chain::Success(stack)
            } else {
                Chain::Continue(stack)
            }
        }
        DispenseBehaviorKind::InsertIntoContainer => match receiver_at(world, target) {
            None => Chain::Continue(stack),
            Some(receiver) => {
                let left = insert_into(
                    world,
                    receiver,
                    source.facing.opposite(),
                    stack.copy_with_count(1),
                );
                if left.is_empty() {
                    stack.shrink(1);
                    Chain::Success(stack)
                } else {
                    Chain::StoppingFailure(stack)
                }
            }
        },
        DispenseBehaviorKind::PlaceArmorStand => {
            if crate::entity::static_entity::armor_stand::dispense_stand(
                world,
                target,
                source.facing as i32,
                &stack,
            ) {
                stack.shrink(1);
                let pos = [
                    f64::from(target.x) + 0.5,
                    f64::from(target.y),
                    f64::from(target.z) + 0.5,
                ];
                if let Some(sound) =
                    crate::blocks::sign::sound_id("minecraft:entity.armor_stand.place")
                {
                    world.context().events.push(WorldEvent::Sound {
                        sound,
                        source: SoundSource::Blocks,
                        pos,
                        volume: 0.75,
                        pitch: 0.8,
                        except: None,
                    });
                }
            }
            Chain::Success(stack)
        }
        DispenseBehaviorKind::PlaceBlock => {
            if place_shulker_box(world, source, &mut stack) {
                Chain::Success(stack)
            } else {
                Chain::Continue(stack)
            }
        }
        DispenseBehaviorKind::PlaceBoat => {
            let placeable = fluids::state::fluid_at(world.as_dyn(), target).is_water()
                || (state::is_air(world.state(target))
                    && fluids::state::fluid_at(world.as_dyn(), relative(target, Direction::Down))
                        .is_water());
            let is_boat = matches!(
                crate::entity::vehicle::VehicleKind::of_stack(&stack),
                Some(crate::entity::vehicle::VehicleKind::Boat { .. })
            );
            if placeable && is_boat && spawn_boat(world, source, &stack) {
                stack.shrink(1);
                Chain::Success(stack)
            } else {
                Chain::Continue(stack)
            }
        }
        DispenseBehaviorKind::PlaceMinecart => {
            let front_state = world.state(target);
            let placeable = in_static_tag(front_state, "minecraft:rails")
                || (state::is_air(front_state)
                    && in_static_tag(
                        world.state(relative(target, Direction::Down)),
                        "minecraft:rails",
                    ));
            let Some(kind) = crate::entity::vehicle::VehicleKind::minecart_of_stack(&stack) else {
                return Chain::Continue(stack);
            };
            if !placeable {
                return Chain::Continue(stack);
            }
            let [sx, sy, sz] = step(source.facing);
            let y_offset = if in_static_tag(front_state, "minecraft:rails") {
                if crate::rail::state::shape(front_state).is_slope() {
                    0.6
                } else {
                    0.1
                }
            } else {
                let below = world.state(relative(target, Direction::Down));
                if source.facing != Direction::Down && crate::rail::state::shape(below).is_slope() {
                    -0.4
                } else {
                    -0.9
                }
            };
            let spawn_pos = Vec3::new(
                f64::from(source.pos.x) + 0.5 + f64::from(sx) * 1.125,
                f64::from(source.pos.y) + f64::from(sy) + y_offset,
                f64::from(source.pos.z) + 0.5 + f64::from(sz) * 1.125,
            );
            crate::entity::vehicle::minecart::spawn_from_stack(
                world,
                kind,
                spawn_pos,
                Vec3::ZERO,
                &stack,
            );
            stack.shrink(1);
            Chain::Success(stack)
        }
        DispenseBehaviorKind::Shear => {
            let worked = shear_beehive(world, target, &stack)
                || shear_entity_in_front(world, source.pos, target, &stack);
            if worked {
                hurt_and_break(&mut stack, 1, false, &mut world.context().random);
                Chain::Success(stack)
            } else {
                Chain::Continue(stack)
            }
        }
        DispenseBehaviorKind::SpawnGolemFromCarvedPumpkin => {
            if state::is_air(world.state(target))
                && crate::blocks::golem_pattern::can_spawn_golem(world.as_dyn(), target)
            {
                let pumpkin = plank_data::default_state!("minecraft:carved_pumpkin").unwrap_or(0);
                world.set_block_default(target, pumpkin, UpdateFlags::ALL);
                world.post_game_event(
                    GameEvent::BLOCK_PLACE,
                    block_center(target),
                    &GameEventContext::of_state(world.state(target)),
                );
                stack.shrink(1);
                Chain::Success(stack)
            } else {
                Chain::Continue(stack)
            }
        }
        DispenseBehaviorKind::SpawnMob => {
            let spawned = match stack.get(ComponentType::ENTITY_DATA) {
                Some(ComponentValue::EntityData(data)) => {
                    i32::try_from(data.kind.id()).ok().and_then(|kind| {
                        crate::entity::mob::spawn::spawn_from_egg_with_stack(
                            world,
                            kind,
                            target,
                            source.facing != Direction::Up,
                            false,
                            crate::hooks::SpawnReason::DispenseEgg,
                            dispensed_egg(&stack),
                        )
                    })
                }
                _ => None,
            };
            if spawned.is_some() {
                crate::entity::mob::egg_config::strip_protected_data(&mut stack);
                world.post_game_event(
                    GameEvent::ENTITY_PLACE,
                    block_center(source.pos),
                    &GameEventContext::default(),
                );
                stack.shrink(1);
                Chain::Success(stack)
            } else {
                Chain::Continue(stack)
            }
        }
        DispenseBehaviorKind::SpawnTnt => {
            if crate::entity::tnt::prime(world, target, None).is_some() {
                world.post_game_event(
                    GameEvent::ENTITY_PLACE,
                    block_center(target),
                    &GameEventContext::default(),
                );
                stack.shrink(1);
                Chain::Success(stack)
            } else {
                Chain::Continue(stack)
            }
        }
        DispenseBehaviorKind::SpawnWitherFromWitherSkeletonSkull => {
            if state::is_air(world.state(target))
                && crate::blocks::wither_build::can_spawn_mob(world.as_dyn(), target)
            {
                let segment = state::rotation_segment(state::to_y_rot(source.facing));
                let skull =
                    plank_data::default_state!("minecraft:wither_skeleton_skull").unwrap_or(0);
                let skull = with_int(skull, "rotation", segment);
                world.set_block_default(target, skull, UpdateFlags::ALL);
                world.post_game_event(
                    GameEvent::BLOCK_PLACE,
                    block_center(target),
                    &GameEventContext::of_state(world.state(target)),
                );
                let placed = world.state(target);
                crate::blocks::wither_build::check_spawn(world, placed, target);
                stack.shrink(1);
                Chain::Success(stack)
            } else {
                Chain::Continue(stack)
            }
        }
    }
}

/// `IgniteDispenseBehavior.execute` (26.4): prime an explosive sulfur cube in front, place
/// fire, light a campfire/candle/candle cake, or prime TNT in front (removed). Whether it
/// ignited anything; the caller damages the stack on success.
fn ignite_execute(world: &mut dyn BlockWorld, source: &Source) -> bool {
    let target = source.target();
    if prime_sulfur_in_front(world, target) {
        return true;
    }
    let target_state = world.state(target);
    let mut random = world.context_ref().random.clone();
    let placeable =
        fire::place::can_be_placed_at(world.as_dyn(), target, source.facing, &mut random);
    world.context().random = random;
    if placeable {
        let fire = fire::place::get_state(world.as_dyn(), target);
        world.set_block_default(target, fire, UpdateFlags::ALL);
        world.post_game_event(
            GameEvent::BLOCK_PLACE,
            block_center(target),
            &GameEventContext::default(),
        );
        true
    } else if fire::starter::can_light(target_state) {
        world.set_block_default(
            target,
            with_bool(target_state, "lit", true),
            UpdateFlags::ALL,
        );
        world.post_game_event(
            GameEvent::BLOCK_CHANGE,
            block_center(target),
            &GameEventContext::default(),
        );
        true
    } else if state::name(target_state) == "minecraft:tnt"
        && crate::entity::tnt::prime(world, target, None).is_some()
    {
        crate::world::remove_block(world, target, false);
        true
    } else {
        false
    }
}

/// The first alive sulfur cube in the block at `pos` primes (`primeTime(false)`).
fn prime_sulfur_in_front(world: &mut dyn BlockWorld, pos: BlockPos) -> bool {
    let aabb = [
        f64::from(pos.x),
        f64::from(pos.y),
        f64::from(pos.z),
        f64::from(pos.x) + 1.0,
        f64::from(pos.y) + 1.0,
        f64::from(pos.z) + 1.0,
    ];
    let candidates = world
        .context_ref()
        .entities
        .entities_in(&aabb, |entity| match &entity.kind {
            EntityKind::Mob(mob) => {
                entity.base.is_alive()
                    && mob.living.health > 0.0
                    && matches!(mob.species, Species::SulfurCube(_))
            }
            _ => false,
        });
    candidates
        .into_iter()
        .any(|id| crate::entity::mob::kinds::sulfur_cube::prime_time_at(world, id))
}

/// `ConvertToMudDispenseBehavior.execute`: a water bottle turns its target to mud with a
/// glass bottle back. `Err(stack)` (unchanged) when the potion is not water or the target
/// is no `#convertible_to_mud`; the built-in potion behaviour drops it instead.
fn convert_mud(
    world: &mut dyn BlockWorld,
    source: &mut Source,
    slot: usize,
    stack: ItemStack,
) -> Result<ItemStack, ItemStack> {
    let target = source.target();
    if !is_water_bottle(&stack)
        || !in_static_tag(world.state(target), "minecraft:convertible_to_mud")
    {
        return Err(stack);
    }
    // Five splash particles at random points above the dispenser: drawn, not sent.
    let random = &mut world.context().random;
    for _ in 0..5 {
        let _ = (random.next_double(), random.next_double());
    }
    play_block_sound(world, source.pos, "minecraft:item.bottle.empty");
    world.post_game_event(
        GameEvent::FLUID_PLACE,
        block_center(source.pos),
        &GameEventContext::default(),
    );
    if let Some(mud) = plank_data::default_state!("minecraft:mud") {
        world.set_block_default(target, mud, UpdateFlags::ALL);
    }
    Ok(consume_with_remainder(
        world,
        source,
        slot,
        stack,
        item("glass_bottle"),
    ))
}

/// `FillBottleDispenseBehavior.execute`: a full beehive gives a honey bottle, water a
/// water bottle. `Err(stack)` (unchanged) when neither holds; the built-in glass bottle
/// drops it instead.
fn fill_bottle(
    world: &mut dyn BlockWorld,
    source: &mut Source,
    slot: usize,
    stack: ItemStack,
) -> Result<ItemStack, ItemStack> {
    let target = source.target();
    let block = world.state(target);
    // `takeLiquid`: `FLUID_PICKUP` at the dispenser, then the remainder.
    let take_liquid = |world: &mut dyn BlockWorld,
                       source: &mut Source,
                       stack: ItemStack,
                       filled: ItemStack|
     -> ItemStack {
        world.post_game_event(
            GameEvent::FLUID_PICKUP,
            block_center(source.pos),
            &GameEventContext::default(),
        );
        consume_with_remainder(world, source, slot, stack, filled)
    };
    if full_beehive(block) {
        reset_honey_level(world, target, block);
        return Ok(take_liquid(world, source, stack, item("honey_bottle")));
    }
    if fluids::state::fluid_at(world.as_dyn(), target).is_water() {
        return Ok(take_liquid(world, source, stack, water_bottle()));
    }
    Err(stack)
}

/// `BoatDispenseItemBehavior`: a boat is placed on water in front, or on air above water;
/// otherwise it is dropped (a nested default dispense).
fn boat(world: &dyn BlockWorld, source: &Source) -> Behaviour {
    let front = source.target();
    if fluids::state::fluid_at(world, front).is_water() {
        return Behaviour::Boat;
    }
    let below = relative(front, Direction::Down);
    if !state::is_air(world.state(front)) || !fluids::state::fluid_at(world, below).is_water() {
        return Behaviour::NestedDefault;
    }
    Behaviour::Boat
}

/// `MinecartDispenseItemBehavior`: a minecart is placed on a rail in front, or on air above a
/// rail; otherwise it is dropped (a nested default dispense).
fn minecart(world: &dyn BlockWorld, source: &Source) -> Behaviour {
    let front = source.target();
    let front_state = world.state(front);
    if in_static_tag(front_state, "minecraft:rails") {
        return Behaviour::Minecart;
    }
    let below = world.state(relative(front, Direction::Down));
    if !state::is_air(front_state) || !in_static_tag(below, "minecraft:rails") {
        return Behaviour::NestedDefault;
    }
    Behaviour::Minecart
}

/// `BoatDispenseItemBehavior.execute`: the boat of the stack's item just outside the
/// dispenser, one block higher when the block in front is water, facing the dispenser's
/// direction. Whether it spawned.
fn spawn_boat(world: &mut dyn BlockWorld, source: &Source, stack: &ItemStack) -> bool {
    // 26.4: the boat's type is the stack's `entity_data` type (see `VehicleKind::of_stack`).
    let Some(kind) = crate::entity::vehicle::VehicleKind::of_stack(stack) else {
        return false;
    };
    let Some(width) = crate::entity::types::type_id(&kind.entity_name())
        .and_then(crate::entity::types::info)
        .map(|info| info.width)
    else {
        return false;
    };
    let [sx, sy, sz] = step(source.facing);
    let just_outside = 0.5625 + f64::from(width) / 2.0;
    let y_offset = if fluids::state::fluid_at(world.as_dyn(), source.target()).is_water() {
        1.0
    } else {
        0.0
    };
    let pos = Vec3::new(
        f64::from(source.pos.x) + 0.5 + f64::from(sx) * just_outside,
        f64::from(source.pos.y) + 0.5 + f64::from(sy) * 1.125 + y_offset,
        f64::from(source.pos.z) + 0.5 + f64::from(sz) * just_outside,
    );
    let yaw = state::to_y_rot(source.facing);
    kind.spawn(world, pos, yaw).is_some()
}

/// How a behaviour's `execute` ended, for the sound and smoke order of `dispense`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Outcome {
    /// A stopping success (`DispenseResult.Success` in 26.4).
    Success,
    /// A stopping failure: 26.4 plays the smoke, then the failed click.
    Failure,
    /// A chain that ran out (`DispenseResult.Failure` through every behaviour): 26.4 plays
    /// the failed click, then the smoke. The carved pumpkin and the wither skull end here
    /// when neither placing nor equipping took the item, as do a failed grow-plant, ignite,
    /// place-block and spawn-mob (their one-behaviour chains have no fallback).
    Exhausted,
}

/// `DefaultDispenseItemBehavior.dispense`: the behaviour's action, then the click (or the
/// failed click) and the smoke. 26.4 (`DispenseBehavior.dispense`) plays the animation (smoke
/// 2000) first and then the behaviour's success or failure sound (1000 or 1001; the flint and
/// steel's use sound and the bottle fill's sound where the behaviour has one), except a chain
/// that ran out, whose failed click comes before the smoke.
fn dispense(
    world: &mut dyn BlockWorld,
    source: &mut Source,
    slot: usize,
    stack: ItemStack,
    behaviour: Behaviour,
) -> ItemStack {
    let (result, outcome) = execute(world, source, slot, stack, behaviour);
    if in_26_4() {
        match outcome {
            Outcome::Exhausted => {
                level_event(world, FAIL, source.pos, 0);
                level_event(world, SMOKE, source.pos, source.facing as i32);
            }
            Outcome::Failure => {
                level_event(world, SMOKE, source.pos, source.facing as i32);
                // FillBottle's failure falls through to the drop, whose click is 1000; the
                // other failures are the failed click 1001.
                let event = if behaviour == Behaviour::GlassBottle {
                    CLICK
                } else {
                    FAIL
                };
                level_event(world, event, source.pos, 0);
            }
            Outcome::Success => {
                level_event(world, SMOKE, source.pos, source.facing as i32);
                if behaviour == Behaviour::FlintAndSteel {
                    play_flint_sound(world, source.target());
                } else if behaviour == Behaviour::GlassBottle {
                    play_face_sound(world, source, "minecraft:item.bottle.fill", 1.0, 1.0);
                } else {
                    level_event(world, CLICK, source.pos, 0);
                }
            }
        }
    } else {
        let event = if outcome == Outcome::Success {
            CLICK
        } else {
            FAIL
        };
        level_event(world, event, source.pos, 0);
        level_event(world, SMOKE, source.pos, source.facing as i32);
    }
    result
}

/// Whether the running version is 26.4.
fn in_26_4() -> bool {
    plank_data::game_data::current() == plank_data::GameVersion::V26_4
}

/// `level.playSound(null, pos, sound, BLOCKS, volume, pitch)` at the centre of `pos`.
fn play_block_centre_sound(
    world: &mut dyn BlockWorld,
    pos: BlockPos,
    sound: &str,
    volume: f32,
    pitch: f32,
) {
    let Some(sound) = crate::blocks::sign::sound_id(sound) else {
        return;
    };
    world.context().events.push(WorldEvent::Sound {
        sound,
        source: SoundSource::Blocks,
        pos: [
            f64::from(pos.x) + 0.5,
            f64::from(pos.y) + 0.5,
            f64::from(pos.z) + 0.5,
        ],
        volume,
        pitch,
        except: None,
    });
}

/// `FlintAndSteelItem.playSound` from a dispenser: `item.flintandsteel.use` at the centre of
/// `pos` with pitch `0.8 + nextFloat × 0.4` from the level random.
fn play_flint_sound(world: &mut dyn BlockWorld, pos: BlockPos) {
    let pitch = world.context().random.next_float() * 0.4 + 0.8;
    play_block_centre_sound(world, pos, "minecraft:item.flintandsteel.use", 1.0, pitch);
}

/// A sound at the dispenser block's centre moved 0.5 towards its facing (26.4's
/// `source.center().relative(facing, 0.5)`).
fn play_face_sound(
    world: &mut dyn BlockWorld,
    source: &Source,
    sound: &str,
    volume: f32,
    pitch: f32,
) {
    let Some(sound) = crate::blocks::sign::sound_id(sound) else {
        return;
    };
    let [sx, sy, sz] = step(source.facing).map(f64::from);
    world.context().events.push(WorldEvent::Sound {
        sound,
        source: SoundSource::Blocks,
        pos: [
            f64::from(source.pos.x) + 0.5 + 0.5 * sx,
            f64::from(source.pos.y) + 0.5 + 0.5 * sy,
            f64::from(source.pos.z) + 0.5 + 0.5 * sz,
        ],
        volume,
        pitch,
        except: None,
    });
}

/// `DefaultDispenseItemBehavior.execute`: one item dropped.
fn default_execute(world: &mut dyn BlockWorld, source: &Source, mut stack: ItemStack) -> ItemStack {
    let one = stack.split(1);
    spawn_item(
        world,
        one,
        ACCURACY,
        source.facing,
        source.dispense_position(),
    );
    stack
}

/// A whole `DefaultDispenseItemBehavior.dispense`: the drop, the click and the smoke (26.4:
/// the smoke then the click).
fn default_dispense(world: &mut dyn BlockWorld, source: &Source, stack: ItemStack) -> ItemStack {
    let result = default_execute(world, source, stack);
    if in_26_4() {
        level_event(world, SMOKE, source.pos, source.facing as i32);
        level_event(world, CLICK, source.pos, 0);
    } else {
        level_event(world, CLICK, source.pos, 0);
        level_event(world, SMOKE, source.pos, source.facing as i32);
    }
    result
}

/// The behaviour's `execute`: the stack left in the slot and how it ended ([`Outcome`]).
#[allow(clippy::too_many_lines, reason = "one arm per behaviour")]
fn execute(
    world: &mut dyn BlockWorld,
    source: &mut Source,
    slot: usize,
    mut stack: ItemStack,
    behaviour: Behaviour,
) -> (ItemStack, Outcome) {
    match behaviour {
        Behaviour::Default => (default_execute(world, source, stack), Outcome::Success),
        // The projectile behaviour runs before `dispense` (`dispense_from`).
        Behaviour::Projectile => (stack, Outcome::Success),
        Behaviour::NestedDefault => {
            // 26.4: the boat/minecart behaviour fails, so the drop runs at the top level
            // (one smoke and click); 26.3 nested the default behaviour inside the outer one.
            if in_26_4() {
                (default_execute(world, source, stack), Outcome::Success)
            } else {
                (default_dispense(world, source, stack), Outcome::Success)
            }
        }
        Behaviour::Boat => {
            // 26.4's chain (`PlaceBoatDispenseBehavior`, then drop): an unresolvable type
            // falls through to the drop.
            if !matches!(
                crate::entity::vehicle::VehicleKind::of_stack(&stack),
                Some(crate::entity::vehicle::VehicleKind::Boat { .. })
            ) {
                return (default_execute(world, source, stack), Outcome::Success);
            }
            let spawned = spawn_boat(world, source, &stack);
            if spawned {
                stack.shrink(1);
                (stack, Outcome::Success)
            } else if in_26_4() {
                // `PlaceBoatDispenseBehavior` fails without stopping: the drop runs.
                (default_execute(world, source, stack), Outcome::Success)
            } else {
                // 26.3: a created boat is used up whether or not its add landed.
                stack.shrink(1);
                (stack, Outcome::Success)
            }
        }
        Behaviour::Minecart => {
            // 26.4's chain (`PlaceMinecartDispenseBehavior`, then drop): the kind comes
            // from the stack's `entity_data` type. The item is used only when a cart was
            // created (Paper, 26.3: only when its add landed); with no cart, 26.4 drops
            // and 26.3 keeps the item.
            let spawned =
                crate::entity::vehicle::VehicleKind::minecart_of_stack(&stack).and_then(|kind| {
                    let [sx, sy, sz] = step(source.facing);
                    let front = source.target();
                    let front_state = world.state(front);
                    let y_offset = if in_static_tag(front_state, "minecraft:rails") {
                        if crate::rail::state::shape(front_state).is_slope() {
                            0.6
                        } else {
                            0.1
                        }
                    } else {
                        let below = world.state(relative(front, Direction::Down));
                        if source.facing != Direction::Down
                            && crate::rail::state::shape(below).is_slope()
                        {
                            -0.4
                        } else {
                            -0.9
                        }
                    };
                    let spawn_pos = Vec3::new(
                        f64::from(source.pos.x) + 0.5 + f64::from(sx) * 1.125,
                        f64::from(source.pos.y) + f64::from(sy) + y_offset,
                        f64::from(source.pos.z) + 0.5 + f64::from(sz) * 1.125,
                    );
                    crate::entity::vehicle::minecart::spawn_from_stack(
                        world,
                        kind,
                        spawn_pos,
                        Vec3::ZERO,
                        &stack,
                    )
                });
            if spawned.is_some() {
                stack.shrink(1);
                (stack, Outcome::Success)
            } else if in_26_4() {
                (default_execute(world, source, stack), Outcome::Success)
            } else {
                (stack, Outcome::Success)
            }
        }
        Behaviour::ArmorStand => {
            let direction = source.facing as i32;
            if crate::entity::static_entity::armor_stand::dispense_stand(
                world,
                source.target(),
                direction,
                &stack,
            ) {
                stack.shrink(1);
                if in_26_4() {
                    // `PlaceArmorStandDispenseBehavior` plays `ArmorStandItem.playSound`.
                    let front = source.target();
                    let pos = [
                        f64::from(front.x) + 0.5,
                        f64::from(front.y),
                        f64::from(front.z) + 0.5,
                    ];
                    if let Some(sound) =
                        crate::blocks::sign::sound_id("minecraft:entity.armor_stand.place")
                    {
                        world.context().events.push(WorldEvent::Sound {
                            sound,
                            source: SoundSource::Blocks,
                            pos,
                            volume: 0.75,
                            pitch: 0.8,
                            except: None,
                        });
                    }
                }
            }
            (stack, Outcome::Success)
        }
        Behaviour::Chest => {
            if equip_chest_in_front(world, source, &mut stack) {
                (stack, Outcome::Success)
            } else {
                (default_execute(world, source, stack), Outcome::Success)
            }
        }
        Behaviour::CarvedPumpkin => {
            let target = source.target();
            // 26.3's optional behaviour (26.4's chain head): place when the cell is air
            // and a golem pattern completes (`canSpawnGolem`); placing runs the pumpkin's
            // onPlace, which spawns the golem. 26.4 tries the sulfur cube next, both
            // then equip, and failing that the optional behaviour fails and keeps the
            // pumpkin (the chain runs out in 26.4).
            if state::is_air(world.state(target))
                && crate::blocks::golem_pattern::can_spawn_golem(world.as_dyn(), target)
            {
                let pumpkin = plank_data::default_state!("minecraft:carved_pumpkin").unwrap_or(0);
                world.set_block_default(target, pumpkin, UpdateFlags::ALL);
                world.post_game_event(
                    GameEvent::BLOCK_PLACE,
                    block_center(target),
                    &GameEventContext::of_state(world.state(target)),
                );
                stack.shrink(1);
                (stack, Outcome::Success)
            } else if in_26_4() && equip_sulfur_in_front(world, target, &stack) {
                stack.shrink(1);
                (stack, Outcome::Success)
            } else if equip_in_front(world, target, &mut stack) {
                (stack, Outcome::Success)
            } else {
                (stack, Outcome::Exhausted)
            }
        }
        Behaviour::WitherSkull => {
            let target = source.target();
            // 26.3's optional behaviour (26.4's chain head): place when the cell is air
            // and `canSpawnMob` (the base pattern, not peaceful, above the floor), then
            // run the wither spawn check on the placed skull; else equip, and failing
            // that the optional behaviour fails and keeps the skull.
            if state::is_air(world.state(target))
                && crate::blocks::wither_build::can_spawn_mob(world.as_dyn(), target)
            {
                let segment = state::rotation_segment(state::to_y_rot(source.facing));
                let skull =
                    plank_data::default_state!("minecraft:wither_skeleton_skull").unwrap_or(0);
                let skull = with_int(skull, "rotation", segment);
                world.set_block_default(target, skull, UpdateFlags::ALL);
                world.post_game_event(
                    GameEvent::BLOCK_PLACE,
                    block_center(target),
                    &GameEventContext::of_state(world.state(target)),
                );
                let placed = world.state(target);
                crate::blocks::wither_build::check_spawn(world, placed, target);
                stack.shrink(1);
                (stack, Outcome::Success)
            } else if equip_in_front(world, target, &mut stack) {
                (stack, Outcome::Success)
            } else {
                (stack, Outcome::Exhausted)
            }
        }
        Behaviour::Brush => {
            if brush_armadillo_in_front(world, source.target()) {
                hurt_and_break(&mut stack, 16, false, &mut world.context().random);
                // 26.3's brush behaviour never sets its shared success flag back to
                // true: after any failed brush, later successes play the failed click.
                let outcome = if !in_26_4() && !world.context_ref().optional_success.brush {
                    Outcome::Failure
                } else {
                    Outcome::Success
                };
                (stack, outcome)
            } else {
                if !in_26_4() {
                    world.context().optional_success.brush = false;
                }
                // 26.3's optional behaviour fails; 26.4's one-behaviour chain runs
                // out: both render the failed click before the smoke.
                (stack, Outcome::Exhausted)
            }
        }
        Behaviour::FilledBucket => {
            let target = source.target();
            if bucket::empty_contents(world, None, &stack, target, None) {
                let empty = item("bucket");
                (
                    consume_with_remainder(world, source, slot, stack, empty),
                    Outcome::Success,
                )
            } else if in_26_4() {
                (default_execute(world, source, stack), Outcome::Success)
            } else {
                (default_dispense(world, source, stack), Outcome::Success)
            }
        }
        Behaviour::EmptyBucket => {
            let target = source.target();
            let sound = in_26_4().then(|| pickup_sound(world, target));
            match pickup(world, target) {
                Some(filled) if !filled.is_empty() => {
                    // 26.4's FillBucketDispenseBehavior plays the block's pickup sound at
                    // the block; 26.3's default behaviour plays none.
                    if let Some(sound) = sound {
                        play_block_centre_sound(world, target, sound, 1.0, 1.0);
                    }
                    world.post_game_event(
                        GameEvent::FLUID_PICKUP,
                        block_center(target),
                        &GameEventContext::default(),
                    );
                    let filled = item_of(filled.item());
                    (
                        consume_with_remainder(world, source, slot, stack, filled),
                        Outcome::Success,
                    )
                }
                _ => (default_execute(world, source, stack), Outcome::Success),
            }
        }
        Behaviour::ShulkerBox => {
            let placed = place_shulker_box(world, source, &mut stack);
            (
                stack,
                if placed {
                    Outcome::Success
                } else if in_26_4() {
                    // `PlaceBlockDispenseBehavior` fails without stopping; its
                    // one-behaviour chain runs out.
                    Outcome::Exhausted
                } else {
                    Outcome::Failure
                },
            )
        }
        Behaviour::GlassBottle => glass_bottle(world, source, slot, stack),
        Behaviour::Glowstone => {
            let target = source.target();
            let anchor = world.state(target);
            if state::name(anchor) != "minecraft:respawn_anchor" {
                // 26.4's chain tries a sulfur cube before the drop; 26.3 drops at once.
                if in_26_4() && equip_sulfur_in_front(world, target, &stack) {
                    stack.shrink(1);
                    return (stack, Outcome::Success);
                }
                return (default_execute(world, source, stack), Outcome::Success);
            }
            let charges = get_int(anchor, "charges").unwrap_or(0);
            if charges == 4 {
                return (stack, Outcome::Failure);
            }
            // `RespawnAnchorBlock.charge`: the block change (with the new state) between
            // the set and the sound.
            let charged = with_int(anchor, "charges", charges + 1);
            world.set_block_default(target, charged, UpdateFlags::ALL);
            world.post_game_event(
                GameEvent::BLOCK_CHANGE,
                block_center(target),
                &GameEventContext::of_state(charged),
            );
            play_block_sound(world, target, "minecraft:block.respawn_anchor.charge");
            stack.shrink(1);
            (stack, Outcome::Success)
        }
        Behaviour::Shears => {
            // `ShearsDispenseItemBehavior` (26.3) / `ShearDispenseBehavior` (26.4):
            // a full beehive first, then the entities in front; one damage on any
            // success. A refusal in 26.4 is the exhausted chain.
            let pos = source.target();
            let worked = shear_beehive(world, pos, &stack)
                || shear_entity_in_front(world, source.pos, pos, &stack);
            if worked {
                hurt_and_break(&mut stack, 1, false, &mut world.context().random);
            }
            (
                stack,
                if worked {
                    Outcome::Success
                } else {
                    Outcome::Exhausted
                },
            )
        }
        Behaviour::Honeycomb => {
            if in_26_4() {
                // `TransformBlockDispenseBehavior` with the `honeycomb` transformer: the
                // data decides the waxing (particle at both copper-chest halves, consume).
                let target = source.target();
                let [ex, ey, ez] = source.dispense_position();
                let hit = Hit {
                    pos: target,
                    face: source.facing.opposite(),
                    location: Vec3::new(ex, ey, ez),
                    inside: false,
                };
                let placer = no_player();
                let mut random = world.context().random.clone();
                let worked = crate::blocks::families::tier2_tools::transform_block_named(
                    world,
                    &placer,
                    &mut random,
                    Hand::Main,
                    &mut stack,
                    &ItemStack::EMPTY,
                    hit,
                    "minecraft:honeycomb",
                );
                world.context().random = random;
                if worked.is_none() {
                    return (default_execute(world, source, stack), Outcome::Success);
                }
                return (stack, Outcome::Success);
            }
            let target = source.target();
            let Some(waxed) =
                crate::blocks::families::tier2_tools::waxed_state(world.state(target))
            else {
                return (default_execute(world, source, stack), Outcome::Success);
            };
            world.set_block_default(target, waxed, UpdateFlags::ALL);
            level_event(world, WAX_ON, target, 0);
            play_block_sound(world, target, "minecraft:item.honeycomb.wax_on");
            stack.shrink(1);
            (stack, Outcome::Success)
        }
        Behaviour::Potion => (potion(world, source, slot, stack), Outcome::Success),
        Behaviour::FlintAndSteel => {
            let success =
                fire::starter::dispense_flint_and_steel(world, source.target(), source.facing);
            if success {
                hurt_and_break(&mut stack, 1, false, &mut world.context().random);
            }
            (
                stack,
                if success {
                    Outcome::Success
                } else if in_26_4() {
                    // `IgniteDispenseBehavior`'s non-stopping failure; the
                    // one-behaviour chain runs out.
                    Outcome::Exhausted
                } else {
                    Outcome::Failure
                },
            )
        }
        Behaviour::BoneMeal => {
            let grown = bone_meal::dispense(world, source.target(), &mut stack);
            (
                stack,
                if grown {
                    Outcome::Success
                } else if in_26_4() {
                    // `GrowPlantDispenseBehavior`'s non-stopping failure; the
                    // one-behaviour chain runs out.
                    Outcome::Exhausted
                } else {
                    Outcome::Failure
                },
            )
        }
        Behaviour::SpawnEgg => {
            let spawned = match stack.get(ComponentType::ENTITY_DATA) {
                Some(ComponentValue::EntityData(data)) => {
                    i32::try_from(data.kind.id()).ok().and_then(|kind| {
                        // `EntityType.spawn(.., DISPENSER, tryMoveDown, false)`.
                        crate::entity::mob::spawn::spawn_from_egg_with_stack(
                            world,
                            kind,
                            source.target(),
                            source.facing != Direction::Up,
                            false,
                            crate::hooks::SpawnReason::DispenseEgg,
                            dispensed_egg(&stack),
                        )
                    })
                }
                _ => None,
            };
            if spawned.is_some() {
                crate::entity::mob::egg_config::strip_protected_data(&mut stack);
                stack.shrink(1);
                world.post_game_event(
                    GameEvent::ENTITY_PLACE,
                    block_center(source.pos),
                    &GameEventContext::default(),
                );
                (stack, Outcome::Success)
            } else if in_26_4() {
                // `SpawnMobDispenseBehavior` fails without stopping; the
                // one-behaviour chain runs out and the egg is kept.
                (stack, Outcome::Exhausted)
            } else {
                // 26.3: the egg is kept and the click still plays.
                (stack, Outcome::Success)
            }
        }
        // M11d RD/HG: the saddle and harness rows are the equipment behaviour under
        // their own names: the first entity in front that can take one is equipped with
        // a guaranteed drop and persistence; with none it is dropped.
        Behaviour::Equip | Behaviour::Saddle | Behaviour::Harness => {
            if equip_in_front(world, source.target(), &mut stack) {
                (stack, Outcome::Success)
            } else {
                (default_execute(world, source, stack), Outcome::Success)
            }
        }
        Behaviour::Tnt => {
            // 26.3 checks `tnt_explodes` before offering the block to a sulfur cube;
            // 26.4's chain (`EquipSulfurCubeDispenseBehavior`, then
            // `SpawnTNTDispenseBehavior`) tries the cube first, so a cube eats the
            // TNT even with `tnt_explodes` off, and a chain that ran out fails
            // click-first.
            if !in_26_4() && !world.context_ref().rules.tnt_explodes {
                // 26.3's refusal also clears the shared success flag.
                world.context().optional_success.tnt = false;
                (stack, Outcome::Failure)
            } else if equip_sulfur_in_front(world, source.target(), &stack) {
                // 26.3 returns here without setting success: a cleared flag stays
                // cleared through cube-eaten TNT (Paper keeps this).
                stack.shrink(1);
                let outcome = if !in_26_4() && !world.context_ref().optional_success.tnt {
                    Outcome::Failure
                } else {
                    Outcome::Success
                };
                (stack, outcome)
            } else if crate::entity::tnt::spawn_dispensed(world, source.target()).is_some() {
                if !in_26_4() {
                    world.context().optional_success.tnt = true;
                }
                stack.shrink(1);
                (stack, Outcome::Success)
            } else if in_26_4() {
                (stack, Outcome::Exhausted)
            } else {
                (stack, Outcome::Failure)
            }
        }
        Behaviour::SulfurCube => {
            if equip_sulfur_in_front(world, source.target(), &stack) {
                stack.shrink(1);
                (stack, Outcome::Success)
            } else {
                (default_execute(world, source, stack), Outcome::Success)
            }
        }
    }
}

/// One of a plain item.
fn item(name: &str) -> ItemStack {
    ItemId::from_name(&format!("minecraft:{name}"))
        .map_or(ItemStack::EMPTY, |id| ItemStack::of(id, 1))
}

/// `SulfurCubeBlockDispenseItemBehavior.dispenseBlock` (26.3) /
/// `EquipSulfurCubeDispenseBehavior.execute` (26.4): the first alive sulfur cube whose
/// box intersects the block in front swallows one of `stack` (`SulfurCube.equipItem`:
/// refused for a baby and for the item already held, which then drops on the next try).
/// The caller shrinks `stack` on success.
fn equip_sulfur_in_front(world: &mut dyn BlockWorld, pos: BlockPos, stack: &ItemStack) -> bool {
    let aabb = [
        f64::from(pos.x),
        f64::from(pos.y),
        f64::from(pos.z),
        f64::from(pos.x) + 1.0,
        f64::from(pos.y) + 1.0,
        f64::from(pos.z) + 1.0,
    ];
    let candidates = world
        .context_ref()
        .entities
        .entities_in(&aabb, |entity| match &entity.kind {
            EntityKind::Mob(mob) => {
                entity.base.is_alive()
                    && mob.living.health > 0.0
                    && matches!(mob.species, Species::SulfurCube(_))
            }
            _ => false,
        });
    candidates
        .into_iter()
        .any(|id| crate::entity::mob::kinds::sulfur_cube::equip_item_at(world, id, stack))
}

/// The brush behaviour: the first alive armadillo whose box intersects the block in
/// front that is not a baby (`brushOffScute`) is brushed (a scute drops).
fn brush_armadillo_in_front(world: &mut dyn BlockWorld, pos: BlockPos) -> bool {
    let aabb = [
        f64::from(pos.x),
        f64::from(pos.y),
        f64::from(pos.z),
        f64::from(pos.x) + 1.0,
        f64::from(pos.y) + 1.0,
        f64::from(pos.z) + 1.0,
    ];
    let candidates = world
        .context_ref()
        .entities
        .entities_in(&aabb, |entity| match &entity.kind {
            EntityKind::Mob(mob) => {
                entity.base.is_alive()
                    && mob.living.health > 0.0
                    && matches!(mob.species, Species::Armadillo(_))
            }
            _ => false,
        });
    candidates
        .into_iter()
        .any(|id| crate::entity::mob::kinds::armadillo::brush_off_scute_at(world, id))
}

/// The chest behaviour (26.3's optional behaviour; 26.4's `EquipChestBehavior`): the first
/// alive, tamed, unchested donkey, mule or llama whose box intersects the block in front
/// takes the chest (slot 499: the chest flag and a fresh pack inventory); 26.4 also plays
/// the mount's chest equip sound at that block, its pitch drawn from the level random.
/// One chest is split off `stack` on success.
fn equip_chest_in_front(
    world: &mut dyn BlockWorld,
    source: &Source,
    stack: &mut ItemStack,
) -> bool {
    let pos = source.target();
    let aabb = [
        f64::from(pos.x),
        f64::from(pos.y),
        f64::from(pos.z),
        f64::from(pos.x) + 1.0,
        f64::from(pos.y) + 1.0,
        f64::from(pos.z) + 1.0,
    ];
    let candidates = world
        .context_ref()
        .entities
        .entities_in(&aabb, |entity| match &entity.kind {
            EntityKind::Mob(mob) => {
                entity.base.is_alive()
                    && mob.living.health > 0.0
                    && matches!(
                        mob.species,
                        Species::Donkey(_)
                            | Species::Mule(_)
                            | Species::Llama(_)
                            | Species::TraderLlama(_)
                    )
            }
            _ => false,
        });
    for id in candidates {
        // The read side: unchested, tamed, and the species' equip sound.
        let read = {
            let Some(entity) = world.context_ref().entities.get(id) else {
                continue;
            };
            let EntityKind::Mob(mob) = &entity.kind else {
                continue;
            };
            let (chested, sound) = match &mob.species {
                Species::Donkey(data) => (data.chest.chested, "minecraft:entity.donkey.chest"),
                Species::Mule(data) => (data.chest.chested, "minecraft:entity.mule.chest"),
                Species::Llama(data) => (data.chested, "minecraft:entity.llama.chest"),
                Species::TraderLlama(data) => (data.llama.chested, "minecraft:entity.llama.chest"),
                _ => continue,
            };
            if chested || !horse_tamed(mob) {
                continue;
            }
            (entity.base.type_id, sound)
        };
        let (type_id, sound) = read;
        let Some(entity) = world.context().entities.get_mut(id) else {
            return false;
        };
        let EntityKind::Mob(mob) = &mut entity.kind else {
            return false;
        };
        match &mut mob.species {
            Species::Donkey(data) => {
                data.chest.chested = true;
                crate::entity::mob::kinds::abstract_chested_horse::sync_data(
                    type_id,
                    &data.chest,
                    &mut entity.base.data,
                );
            }
            Species::Mule(data) => {
                data.chest.chested = true;
                crate::entity::mob::kinds::abstract_chested_horse::sync_data(
                    type_id,
                    &data.chest,
                    &mut entity.base.data,
                );
            }
            Species::Llama(data) => {
                data.chested = true;
                data.create_inventory();
                crate::entity::mob::kinds::llama::sync_data(type_id, data, &mut entity.base.data);
            }
            Species::TraderLlama(data) => {
                data.llama.chested = true;
                data.llama.create_inventory();
                crate::entity::mob::kinds::llama::sync_data(
                    type_id,
                    &data.llama,
                    &mut entity.base.data,
                );
            }
            _ => return false,
        }
        if in_26_4() {
            // `EquipChestBehavior`: the equip sound at the block in front, its pitch
            // `(nextFloat - nextFloat) * 0.2 + 1` from the level random.
            let pitch = {
                let random = &mut world.context().random;
                (random.next_float() - random.next_float()) * 0.2 + 1.0
            };
            play_block_centre_sound(world, pos, sound, 1.0, pitch);
        }
        stack.shrink(1);
        return true;
    }
    false
}

/// What an entity in front would take from `equip_in_front`'s scan.
enum Take {
    Mob(i32),
    Player(i32, Vec3),
    Stand(i32, EquipmentSlot),
}

/// `EquipmentDispenseItemBehavior.dispenseEquipment` (26.3) / `EquipDispenseBehavior.execute`
/// (26.4): the first living entity whose box intersects the block in front and that can take
/// `stack` (`canEquipWithDispenser`) gets one of it in the item's `equippable` slot; a mob
/// also gets a guaranteed drop and persistence. One item is split off `stack` on success.
fn equip_in_front(world: &mut dyn BlockWorld, pos: BlockPos, stack: &mut ItemStack) -> bool {
    let Some(equippable) = crate::menu::slot::equippable(stack).cloned() else {
        return false;
    };
    if !equippable.dispensable {
        return false;
    }
    let slot = equippable.slot;
    let aabb = [
        f64::from(pos.x),
        f64::from(pos.y),
        f64::from(pos.z),
        f64::from(pos.x) + 1.0,
        f64::from(pos.y) + 1.0,
        f64::from(pos.z) + 1.0,
    ];
    let entries = world.context_ref().entities.query(&aabb, |_| true);
    let mut seen: Vec<i32> = Vec::new();
    for entry in entries {
        let take = match entry {
            IndexEntry::Player(id) => {
                player_takes(world, id, &equippable, slot).map(|feet| Take::Player(id, feet))
            }
            IndexEntry::Entity(id) => {
                let Some(id) = world.context_ref().entities.resolve(id) else {
                    continue;
                };
                if seen.contains(&id) {
                    continue;
                }
                seen.push(id);
                let Some(entity) = world.context_ref().entities.get(id) else {
                    continue;
                };
                match &entity.kind {
                    EntityKind::Mob(mob)
                        if mob_can_equip(mob, entity.base.is_alive(), entity.base.type_id, &equippable, slot) =>
                    {
                        Some(Take::Mob(id))
                    }
                    EntityKind::Static(stored)
                        if entity.base.is_alive()
                            && crate::entity::static_entity::armor_stand::can_equip_with_dispenser(
                                stored,
                                entity.base.type_id,
                                stack,
                            )
                            .is_some_and(|stand_slot| stand_slot == slot) =>
                    {
                        Some(Take::Stand(id, slot))
                    }
                    _ => None,
                }
            }
        };
        match take {
            Some(Take::Mob(id)) => {
                let Some(entity) = world.context().entities.get_mut(id) else {
                    return false;
                };
                let EntityKind::Mob(mob) = &mut entity.kind else {
                    return false;
                };
                let one = stack.split(1);
                let old = mob.mob.equipment.set(slot, one.clone());
                mob.mob.drop_chances.set(slot, 2.0);
                mob.mob.persistence_required = true;
                post_equip_event(
                    world,
                    crate::entity::EntityRef::Stored(id),
                    slot,
                    &old,
                    &one,
                );
                return true;
            }
            Some(Take::Player(id, pos)) => {
                let one = stack.split(1);
                world
                    .context()
                    .player_equipment_updates
                    .push(PlayerEquipmentUpdate {
                        player: id,
                        slot,
                        stack: one,
                        pos,
                    });
                return true;
            }
            Some(Take::Stand(id, slot)) => {
                crate::entity::static_entity::armor_stand::dispenser_equip(world, id, slot, stack);
                return true;
            }
            None => {}
        }
    }
    false
}

/// Where the player `id` stands when he takes the piece into `slot`: he can wear it, and no
/// piece for the slot still waits for the application (officially that one sits at once).
fn player_takes(
    world: &dyn BlockWorld,
    id: i32,
    equippable: &Equippable,
    slot: EquipmentSlot,
) -> Option<Vec3> {
    let waiting = world
        .context_ref()
        .player_equipment_updates
        .iter()
        .any(|update| update.player == id && update.slot == slot);
    world
        .players()
        .iter()
        .find(|facts| facts.entity_id == id)
        .filter(|facts| !waiting && player_can_equip(facts, equippable, slot))
        .map(|facts| facts.feet)
}

/// `Equippable.canBeEquippedBy(Holder<EntityType>)` for a type id.
fn allows_type(equippable: &Equippable, type_id: i32) -> bool {
    equippable
        .allowed_entities
        .as_ref()
        .is_none_or(|set| crate::menu::slot::can_be_equipped_by(set, type_id))
}

/// `LivingEntity.canEquipWithDispenser` for a mob: alive (not removed, with health),
/// `canUseSlot`, the type may wear it, the slot is empty and `canDispenserEquipIntoSlot`.
fn mob_can_equip(
    mob: &crate::entity::mob::Mob,
    alive: bool,
    type_id: i32,
    equippable: &Equippable,
    slot: EquipmentSlot,
) -> bool {
    alive
        && mob.living.health > 0.0
        && mob_can_use_slot(mob, slot)
        && allows_type(equippable, type_id)
        && mob.mob.equipment.get(slot).is_empty()
        && mob_can_dispenser_equip(mob, slot)
}

/// `canUseSlot` of the mob kinds that restrict a slot (the rest keep the living default,
/// true): the happy ghast's and sulfur cube's body slot and the pig's, strider's, horse
/// family's and nautilus's saddle and body slots need an adult (and a tame mount).
fn mob_can_use_slot(mob: &crate::entity::mob::Mob, slot: EquipmentSlot) -> bool {
    let baby = mob.is_baby();
    match &mob.species {
        Species::HappyGhast(_) | Species::SulfurCube(_) if slot == EquipmentSlot::Body => !baby,
        Species::Nautilus(_) | Species::ZombieNautilus(_)
            if matches!(slot, EquipmentSlot::Body | EquipmentSlot::Saddle) =>
        {
            !baby && nautilus_tamed(mob)
        }
        // The camel's `isTamed` is always true, so it shares the pig's and strider's arm.
        Species::Pig(_) | Species::Strider(_) | Species::Camel(_) | Species::CamelHusk(_)
            if slot == EquipmentSlot::Saddle =>
        {
            !baby
        }
        Species::Donkey(_) | Species::Mule(_) if slot == EquipmentSlot::Saddle => {
            !baby && horse_tamed(mob)
        }
        _ => true,
    }
}

/// `canDispenserEquipIntoSlot`: a mob keeps `canPickUpLoot` unless its kind narrows it
/// (the allay never, the dolphin, fox and panda the main hand only, the happy ghast and
/// sulfur cube the body only) or widens it (the saddle animals and mounts their saddle
/// and body slots when tamed, the nautilus likewise).
fn mob_can_dispenser_equip(mob: &crate::entity::mob::Mob, slot: EquipmentSlot) -> bool {
    let pickup = mob.mob.can_pick_up_loot;
    match &mob.species {
        Species::Allay(_) => false,
        Species::Dolphin(_) | Species::Fox(_) | Species::Panda(_) => {
            slot == EquipmentSlot::Mainhand && pickup
        }
        Species::HappyGhast(_) | Species::SulfurCube(_) => slot == EquipmentSlot::Body,
        Species::Nautilus(_) | Species::ZombieNautilus(_) => {
            matches!(slot, EquipmentSlot::Body | EquipmentSlot::Saddle) || pickup
        }
        Species::Horse(_)
        | Species::Donkey(_)
        | Species::Mule(_)
        | Species::SkeletonHorse(_)
        | Species::ZombieHorse(_)
        | Species::Llama(_)
        | Species::TraderLlama(_) => {
            (matches!(slot, EquipmentSlot::Body | EquipmentSlot::Saddle) && horse_tamed(mob))
                || pickup
        }
        Species::Camel(_) | Species::CamelHusk(_) => {
            matches!(slot, EquipmentSlot::Body | EquipmentSlot::Saddle) || pickup
        }
        Species::Pig(_) | Species::Strider(_) => slot == EquipmentSlot::Saddle || pickup,
        _ => pickup,
    }
}

/// An abstract horse's `isTamed`.
fn horse_tamed(mob: &crate::entity::mob::Mob) -> bool {
    crate::entity::mob::kinds::abstract_horse::with_horse(
        mob,
        crate::entity::mob::kinds::abstract_horse::HorseData::is_tamed,
    )
    .unwrap_or(false)
}

/// An abstract nautilus's `isTame`.
fn nautilus_tamed(mob: &crate::entity::mob::Mob) -> bool {
    mob.species
        .nautilus_base()
        .is_some_and(crate::entity::mob::kinds::abstract_nautilus::NautilusBase::is_tame)
}

/// `canEquipWithDispenser` for a player: alive and not a spectator, the player type may
/// wear it and the slot is empty (a player keeps the living defaults for `canUseSlot` and
/// `canDispenserEquipIntoSlot`). The facts carry no body or saddle stack; every vanilla
/// equippable for those slots names mount types in `allowed_entities` and is refused in
/// `allows_type` first.
fn player_can_equip(facts: &PlayerFacts, equippable: &Equippable, slot: EquipmentSlot) -> bool {
    let player_type = crate::entity::types::type_id("minecraft:player").unwrap_or(-1);
    facts.alive
        && !facts.spectator
        && facts.game_mode != GameMode::Spectator
        && allows_type(equippable, player_type)
        && player_slot_empty(facts, slot)
}

/// Whether the player's `slot` holds nothing in the facts snapshot.
fn player_slot_empty(facts: &PlayerFacts, slot: EquipmentSlot) -> bool {
    match slot {
        EquipmentSlot::Mainhand => facts.hands[0].is_air(),
        EquipmentSlot::Offhand => facts.hands[1].is_air(),
        EquipmentSlot::Feet => facts.armor[0].is_air(),
        EquipmentSlot::Legs => facts.armor[1].is_air(),
        EquipmentSlot::Chest => facts.armor[2].is_air(),
        EquipmentSlot::Head => facts.head.is_air(),
        EquipmentSlot::Body | EquipmentSlot::Saddle => true,
    }
}

/// `new ItemStack(item)`.
fn item_of(id: ItemId) -> ItemStack {
    ItemStack::of(id, 1)
}

/// `consumeWithRemainder`: one item used; the remainder replaces an emptied stack, or goes back
/// into the dispenser (or out of it, with its own click and smoke).
fn consume_with_remainder(
    world: &mut dyn BlockWorld,
    source: &mut Source,
    slot: usize,
    mut stack: ItemStack,
    remainder: ItemStack,
) -> ItemStack {
    stack.shrink(1);
    if stack.is_empty() {
        return remainder;
    }
    source.mirror(slot, &stack);
    let rest = source.insert_item(remainder);
    if !rest.is_empty() {
        spawn_item(
            world,
            rest,
            ACCURACY,
            source.facing,
            source.dispense_position(),
        );
        level_event(world, CLICK, source.pos, 0);
        level_event(world, SMOKE, source.pos, source.facing as i32);
    }
    stack
}

/// `BucketPickup.getPickupSound` of the block at `pos`, before it is picked up: powder snow,
/// lava or the water fill.
fn pickup_sound(world: &dyn BlockWorld, pos: BlockPos) -> &'static str {
    let target = world.state(pos);
    if state::name(target) == "minecraft:powder_snow" {
        "minecraft:item.bucket.fill_powder_snow"
    } else if fluids::state::fluid_at(world, pos).is_lava() {
        "minecraft:item.bucket.fill_lava"
    } else {
        "minecraft:item.bucket.fill"
    }
}

/// `BucketPickup.pickupBlock` of the block at `pos` (no sound): a liquid source or a
/// waterlogged block ([`fluids::block::pickup_block`]), a bubble column
/// ([`fluids::bubble::pickup_block`]) or powder snow (removed with flags 11 and level event
/// 2001). `None` for any other block.
fn pickup(world: &mut dyn BlockWorld, pos: BlockPos) -> Option<ItemStack> {
    let target = world.state(pos);
    if reactor(target) == Reactor::BubbleColumn {
        return fluids::bubble::pickup_block(world, pos, target);
    }
    if state::name(target) == "minecraft:powder_snow" {
        world.set_block_default(pos, 0, UpdateFlags::ALL_IMMEDIATE);
        level_event(world, BREAK, pos, i32::from(target));
        return Some(item("powder_snow_bucket"));
    }
    if fluids::state::is_liquid_block(target) || state::has(target, "waterlogged") {
        return fluids::block::pickup_block(world, pos, target);
    }
    None
}

/// A beehive or bee nest at `state` with a full honey level.
fn full_beehive(state: u16) -> bool {
    in_static_tag(state, "minecraft:beehives")
        && get_int(state, "honey_level").is_some_and(|level| level >= FULL_HONEY)
}

/// `BeehiveBlock.releaseBeesAndResetHoneyLevel` (dispenser form, no player): the honey
/// level back to 0 (flags 3), then every occupant released as `BEE_RELEASED`.
fn reset_honey_level(world: &mut dyn BlockWorld, pos: BlockPos, hive: u16) {
    world.set_block_default(pos, with_int(hive, "honey_level", 0), UpdateFlags::ALL);
    crate::block_entity::beehive::empty_all_living(
        world,
        pos,
        hive,
        None,
        crate::block_entity::beehive::BeeReleaseStatus::BeeReleased,
    );
}

/// `ShearsDispenseItemBehavior.tryShearBeehive`: the shear sound, three honeycomb popped from
/// the hive, the honey level reset.
fn shear_beehive(world: &mut dyn BlockWorld, pos: BlockPos, tool: &ItemStack) -> bool {
    let hive = world.state(pos);
    if !full_beehive(hive) {
        return false;
    }
    play_block_sound(world, pos, "minecraft:block.beehive.shear");
    let honeycomb = crate::loot::interact::roll_block_interact(
        world,
        crate::blocks::beehive::HARVEST_TABLE,
        pos,
        hive,
        Some(tool),
    );
    let block_drops = world.context_ref().rules.block_drops;
    for drop in honeycomb {
        let random = &mut world.context().random;
        if let Some(event) = crate::loot::drops::pop_resource(random, pos, drop, block_drops) {
            world.context().events.push(event);
        }
    }
    reset_honey_level(world, pos, hive);
    world.post_game_event(
        GameEvent::SHEAR,
        block_center(pos),
        &GameEventContext::default(),
    );
    true
}

/// `ShearsDispenseItemBehavior.tryShearEntity`: the entities whose box intersects
/// the block in front, in index order, spectators skipped: leash connections
/// shear off first (`shearOffAllLeashConnections(null)`), then a living
/// shearable entity is sheared in the blocks category and the `SHEAR` game
/// event posts at the block in front. The generic equipment shearing of the
/// player interaction does not run here (officially); the sulfur cube's and
/// the copper golem's own shears take their worn items off.
fn shear_entity_in_front(
    world: &mut dyn BlockWorld,
    dispenser: BlockPos,
    pos: BlockPos,
    tool: &ItemStack,
) -> bool {
    let by = crate::entity::mob::kinds::cow::DispenserShear {
        block: dispenser,
        item: crate::hooks::ItemRef::of(tool),
    };
    let aabb = [
        f64::from(pos.x),
        f64::from(pos.y),
        f64::from(pos.z),
        f64::from(pos.x) + 1.0,
        f64::from(pos.y) + 1.0,
        f64::from(pos.z) + 1.0,
    ];
    let entries = world.context_ref().entities.query(&aabb, |_| true);
    let mut seen: Vec<i32> = Vec::new();
    for entry in entries {
        let worked = match entry {
            IndexEntry::Player(id) => {
                let Some(facts) = world.players().iter().find(|f| f.entity_id == id) else {
                    continue;
                };
                if facts.spectator || facts.game_mode == GameMode::Spectator {
                    continue;
                }
                let (uuid, player_pos) = (facts.uuid, facts.feet);
                crate::entity::mob::leash::shear_off_player_leash_connections(
                    world, id, uuid, player_pos,
                )
            }
            IndexEntry::Entity(id) => {
                let Some(id) = world.context_ref().entities.resolve(id) else {
                    continue;
                };
                if seen.contains(&id) {
                    continue;
                }
                seen.push(id);
                if crate::entity::mob::leash::shear_off_all_leash_connections(world, id) {
                    true
                } else if crate::entity::mob::kinds::shear_for_dispenser(world, id, by) {
                    world.post_game_event(
                        GameEvent::SHEAR,
                        block_center(pos),
                        &GameEventContext::default(),
                    );
                    true
                } else {
                    false
                }
            }
        };
        if worked {
            return true;
        }
    }
    false
}

/// The glass bottle's optional behaviour: a full beehive gives a honey bottle, water a water
/// bottle; otherwise the bottle is dropped with the failed click.
fn glass_bottle(
    world: &mut dyn BlockWorld,
    source: &mut Source,
    slot: usize,
    stack: ItemStack,
) -> (ItemStack, Outcome) {
    match fill_bottle(world, source, slot, stack) {
        Ok(done) => (done, Outcome::Success),
        Err(stack) => (default_execute(world, source, stack), Outcome::Failure),
    }
}

/// The potion behaviour: a water bottle turns a block of `#convertible_to_mud` in front into
/// mud (the bottle-empty sound at the dispenser, a glass bottle back); any other potion, or
/// another block, is dropped (a nested default dispense).
fn potion(
    world: &mut dyn BlockWorld,
    source: &mut Source,
    slot: usize,
    stack: ItemStack,
) -> ItemStack {
    match convert_mud(world, source, slot, stack) {
        Ok(done) => done,
        Err(stack) => {
            if in_26_4() {
                default_execute(world, source, stack)
            } else {
                default_dispense(world, source, stack)
            }
        }
    }
}

/// The egg as a dispenser uses it: for no player.
fn dispensed_egg(stack: &ItemStack) -> crate::entity::mob::egg_config::Egg<'_> {
    crate::entity::mob::egg_config::Egg {
        stack,
        may_place_nbt: false,
    }
}

/// The placer a dispenser's `DirectionalPlaceContext` stands for: no player.
fn no_player() -> Placer {
    Placer {
        entity_id: -1,
        uuid: 0,
        mode: GameMode::Survival,
        yaw: 0.0,
        pitch: 0.0,
        eyes: Vec3::new(0.0, 0.0, 0.0),
        feet: Vec3::new(0.0, 0.0, 0.0),
        secondary_use: false,
        op_level: 0,
    }
}

/// `ShulkerBoxDispenseBehavior`: `BlockItem.place` with a `DirectionalPlaceContext` at the
/// block in front (clicked face: the facing, or up when the block below the target is not
/// air): the target must be replaceable and the state must survive unobstructed; the block is
/// set with flags 11, takes the stack's `block_state` and block entity components, the place
/// sound plays for everyone at the target and one item is used. Returns whether it placed.
fn place_shulker_box(world: &mut dyn BlockWorld, source: &Source, stack: &mut ItemStack) -> bool {
    let Some(block) = block_of_item(stack) else {
        return false;
    };
    let target = source.target();
    let below = relative(target, Direction::Down);
    let face = if state::is_air(world.state(below)) {
        source.facing
    } else {
        Direction::Up
    };
    let placer = no_player();
    let held = stack.clone();
    let hit = Hit {
        pos: target,
        face,
        location: Vec3::new(
            f64::from(target.x) + 0.5,
            f64::from(target.y),
            f64::from(target.z) + 0.5,
        ),
        inside: false,
    };
    let context = PlaceContext::new(world.as_dyn(), &placer, Hand::Main, &held, hit);
    if !context.replacing_clicked_on_block() {
        return false;
    }
    let Some(placement) = placement_state(world.as_dyn(), block, &context) else {
        return false;
    };
    if !world.set_block_default(target, placement, PLACE_FLAGS) {
        return false;
    }
    let placed = world.state(target);
    if same_block(placed, placement) {
        // `updateBlockStateFromTag`.
        if let Some(ComponentValue::BlockState(properties)) = held.get(ComponentType::BLOCK_STATE) {
            let mut updated = placed;
            for (name, value) in &properties.properties {
                updated = state::with(updated, name, value);
            }
            if updated != placed {
                world.set_block_default(target, updated, UpdateFlags::CLIENTS);
            }
        }
        if let Some(entity) = world.block_entity_mut(target) {
            apply_block_entity_data(entity, &held, false);
            apply_components(entity, &held);
        }
        let current = world.state(target);
        world
            .behaviour()
            .set_placed_by(world, current, target, None, Some(&held));
    }
    let final_state = world.state(target);
    play_place_sound(world, final_state, target);
    world.post_game_event(
        GameEvent::BLOCK_PLACE,
        block_center(target),
        &GameEventContext::of_state(final_state),
    );
    stack.shrink(1);
    true
}

/// The place sound of `placed` at the centre of `pos`, for everyone (Paper keeps
/// `BlockItem.place`'s sound for placements without a player).
fn play_place_sound(world: &mut dyn BlockWorld, placed: u16, pos: BlockPos) {
    let Some(sound) =
        plank_data::physics::state(placed).map(plank_data::physics::StatePhysics::sound_type)
    else {
        return;
    };
    // 26.4's block sound sets have optional events: a missing place event plays nothing.
    let Some(place) = sound.place_event() else {
        return;
    };
    world.context().events.push(WorldEvent::Sound {
        sound: place,
        source: SoundSource::Blocks,
        pos: [
            f64::from(pos.x) + 0.5,
            f64::from(pos.y) + 0.5,
            f64::from(pos.z) + 0.5,
        ],
        volume: f32::midpoint(sound.volume, 1.0),
        pitch: sound.pitch * 0.8,
        except: None,
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::container::insert::testing::*;
    use crate::loot::random::LegacyRandom;
    use crate::redstone::interact::testing::{lever_on_side, pull, set, sound_names};
    use crate::world::memory::MemoryWorld;

    const P: BlockPos = BlockPos::new(0, 64, 0);
    const EAST: i32 = Direction::East as i32;
    const NORTH: i32 = Direction::North as i32;

    fn dispenser(world: &mut MemoryWorld, facing: &str, contents: &[(i8, ItemStack)]) {
        let state = sw("dispenser", &[("facing", facing)]);
        container(world, P, state, "dispenser", contents);
    }

    fn dropper(world: &mut MemoryWorld, facing: &str, contents: &[(i8, ItemStack)]) {
        let state = sw("dropper", &[("facing", facing)]);
        container(world, P, state, "dropper", contents);
    }

    /// Runs the scheduled tick of the block at `P` now.
    fn fire(world: &mut MemoryWorld) {
        let state = world.state(P);
        tick(world, state, P);
    }

    fn events(world: &MemoryWorld) -> Vec<i32> {
        level_events(world).into_iter().map(|(e, _, _)| e).collect()
    }

    /// Two dispensers that face the same player and go off in one tick, each with a
    /// chestplate: the first dresses the player, the second finds the slot taken and throws
    /// its piece out. None of the two is lost.
    #[test]
    fn two_dispensers_at_one_player_lose_no_armour() {
        let mut world = MemoryWorld::new();
        dispenser(&mut world, "north", &[(0, stack("iron_chestplate", 1))]);
        let other = BlockPos::new(0, 64, -2);
        container(
            &mut world,
            other,
            sw("dispenser", &[("facing", "south")]),
            "dispenser",
            &[(0, stack("golden_chestplate", 1))],
        );
        world.add_player(crate::world::PlayerFacts::standing(
            5,
            Vec3::new(0.5, 64.0, -0.5),
        ));
        fire(&mut world);
        let state = world.state(other);
        tick(&mut world, state, other);
        assert!(summary(&mut world, P).is_empty(), "the first is empty");
        assert!(summary(&mut world, other).is_empty(), "the second is empty");
        let worn = world.context_ref().player_equipment_updates.len();
        let thrown = spawned(&world).len();
        assert_eq!(
            (worn, thrown),
            (1, 1),
            "(pieces put on the chest, pieces on the ground)"
        );
    }

    #[test]
    fn trigger_rising_falling_with_qc() {
        let mut world = MemoryWorld::new();
        dispenser(&mut world, "north", &[(0, stack("stone", 3))]);
        // Power into the block above (a redstone block two above): nothing until a neighbour
        // update reaches the dispenser.
        world.put(BlockPos::new(0, 66, 0), sw("redstone_block", &[]));
        assert!(!get_bool(world.state(P), "triggered"));
        set(&mut world, BlockPos::new(-1, 64, 0), sw("stone", &[]));
        assert!(get_bool(world.state(P), "triggered"));
        assert!(world.changed().contains(&P));
        world.step(3);
        assert!(level_events(&world).is_empty());
        world.step(1);
        assert_eq!(events(&world), vec![CLICK, SMOKE]);
        assert_eq!(summary(&mut world, P), vec![(0, "stone".into(), 2)]);
        // The power goes, but only an update reaching the dispenser clears `triggered`.
        set(&mut world, BlockPos::new(0, 66, 0), 0);
        assert!(get_bool(world.state(P), "triggered"));
        set(&mut world, BlockPos::new(-1, 64, 0), 0);
        assert!(!get_bool(world.state(P), "triggered"));
        clear_events(&mut world);
        world.step(8);
        assert!(level_events(&world).is_empty());
    }

    #[test]
    fn tick_after_4() {
        let mut world = MemoryWorld::new();
        dispenser(&mut world, "north", &[(0, stack("stone", 3))]);
        let lever = lever_on_side(&mut world, P, Direction::East);
        pull(&mut world, lever);
        // Off and on again while the tick is pending: the second schedule is dropped.
        world.step(1);
        pull(&mut world, lever);
        assert!(!get_bool(world.state(P), "triggered"));
        pull(&mut world, lever);
        world.step(2);
        assert!(level_events(&world).is_empty());
        world.step(1);
        assert_eq!(events(&world), vec![CLICK, SMOKE]);
        world.step(4);
        assert_eq!(summary(&mut world, P), vec![(0, "stone".into(), 2)]);
        // A dispenser that stays powered does not fire again.
        world.step(10);
        assert_eq!(summary(&mut world, P), vec![(0, "stone".into(), 2)]);
    }

    #[test]
    fn reservoir_sampling_distribution() {
        let filled = [1, 4, 5, 8];
        let slots: Vec<ItemSlot> = (0..9)
            .map(|i| {
                if filled.contains(&i) {
                    ItemSlot::from_stack(stack("stone", 1))
                } else {
                    ItemSlot::Empty
                }
            })
            .collect();
        // One draw per non-empty slot, bounds 1, 2, 3, 4.
        let mut random = LegacyRandom::new(7);
        let mut expected = random.clone();
        let _ = random_slot(&slots, &mut random);
        for bound in 1..=4 {
            let _ = expected.next_int_bounded(bound);
        }
        assert_eq!(random, expected);
        // Uniform over the non-empty slots (seeded; within 5 sigma).
        let n = 40_000_u32;
        let mut counts = [0_u32; 9];
        let mut random = LegacyRandom::new(1234);
        for _ in 0..n {
            counts[random_slot(&slots, &mut random).unwrap()] += 1;
        }
        let p = 0.25;
        let sigma = (f64::from(n) * p * (1.0 - p)).sqrt();
        for (slot, &count) in counts.iter().enumerate() {
            if filled.contains(&slot) {
                assert!(
                    (f64::from(count) - f64::from(n) * p).abs() < 5.0 * sigma,
                    "slot {slot}: {count}"
                );
            } else {
                assert_eq!(count, 0);
            }
        }
        // Nothing to pick: no draw.
        let empty = vec![ItemSlot::Empty; 9];
        let mut random = LegacyRandom::new(7);
        assert_eq!(random_slot(&empty, &mut random), None);
        assert_eq!(random, LegacyRandom::new(7));
    }

    #[test]
    fn default_drop_spread_1000_2000() {
        let mut world = MemoryWorld::new();
        dispenser(&mut world, "east", &[(3, stack("dirt", 5))]);
        world.context().random = LegacyRandom::new(42);
        fire(&mut world);
        // The drop's motion from the level random, after the slot draw.
        let mut random = LegacyRandom::new(42);
        let _ = random.next_int_bounded(1);
        let pow = random.next_double() * 0.1 + 0.2;
        let deviation = 0.017_227_5 * 6.0;
        let motion = [
            random.triangle(pow, deviation),
            random.triangle(0.2, deviation),
            random.triangle(0.0, deviation),
        ];
        let items = spawned(&world);
        assert_eq!(items.len(), 1);
        assert_eq!((items[0].item.as_str(), items[0].count), ("dirt", 1));
        assert_eq!(items[0].pos, [0.5 + 0.7, 64.5 - 0.156_25, 0.5]);
        assert_eq!(items[0].motion, Some(motion));
        assert_eq!(items[0].pickup_delay, 0);
        assert_eq!(level_events(&world), vec![(CLICK, P, 0), (SMOKE, P, EAST)]);
        // One `setChanged`, committed: the NBT holds the four left.
        assert_eq!(summary(&mut world, P), vec![(3, "dirt".into(), 4)]);
        let nbt = &world.block_entity(P).unwrap().nbt;
        let entry = match &nbt.list("Items").unwrap()[0] {
            plank_nbt::Tag::Compound(c) => c.clone(),
            other => panic!("{other:?}"),
        };
        assert_eq!(entry.int("count"), Some(4));
        // Facing up: lowered by 0.125 only.
        dispenser(&mut world, "up", &[(0, stack("dirt", 1))]);
        clear_events(&mut world);
        fire(&mut world);
        assert_eq!(spawned(&world)[0].pos, [0.5, 64.5 + 0.7 - 0.125, 0.5]);
        assert!(summary(&mut world, P).is_empty());
    }

    #[test]
    fn empty_fails_1001() {
        let mut world = MemoryWorld::new();
        dispenser(&mut world, "north", &[]);
        world.listen(P, 16);
        fire(&mut world);
        assert_eq!(level_events(&world), vec![(FAIL, P, 0)]);
        // GX: the dispenser's failed click posts `block_activate` with its state; a dropper's
        // does not.
        let posts = world.take_game_events();
        assert_eq!(posts.len(), 1);
        assert_eq!(posts[0].event, GameEvent::BLOCK_ACTIVATE);
        assert_eq!(posts[0].origin, block_center(P));
        assert!(posts[0].context.affected_state.is_some());
        dropper(&mut world, "north", &[]);
        clear_events(&mut world);
        fire(&mut world);
        assert_eq!(level_events(&world), vec![(FAIL, P, 0)]);
        assert!(world.take_game_events().is_empty());
        assert!(spawned(&world).is_empty());
        // Without its block entity nothing happens.
        world.take_block_entity(P);
        clear_events(&mut world);
        fire(&mut world);
        assert!(level_events(&world).is_empty());
    }

    /// B103 item 8 (26.3): the axolotl, tadpole and sulfur cube buckets are
    /// filled buckets: the water bucket pours (or drops nested when it cannot)
    /// and spawns its mob, handing the empty bucket back into the dispenser; the
    /// fluidless sulfur cube bucket always spawns its cube (with the body item
    /// from its content) on top of the block in front.
    #[test]
    fn dispenser_spawns_mob_buckets() {
        use crate::entity::EntityKind;
        use plank_items::components::equippable::EquipmentSlot;

        fn mobs(world: &MemoryWorld, name: &str) -> Vec<Vec3> {
            let type_id = crate::entity::types::type_id(&format!("minecraft:{name}")).unwrap();
            world
                .context_ref()
                .entities
                .iter()
                .filter(|entity| entity.base.type_id == type_id)
                .map(|entity| entity.base.pos)
                .collect()
        }

        // Axolotl bucket: water poured in front, the axolotl spawned, the empty
        // bucket back in the next slot.
        let mut world = MemoryWorld::new();
        dispenser(&mut world, "north", &[(0, stack("axolotl_bucket", 2))]);
        fire(&mut world);
        assert_eq!(events(&world), vec![CLICK, SMOKE]);
        assert_eq!(mobs(&world, "axolotl"), vec![Vec3::new(0.5, 64.0, -0.5)]);
        assert_eq!(
            state::name(world.state(BlockPos::new(0, 64, -1))),
            "minecraft:water"
        );
        assert_eq!(
            summary(&mut world, P),
            vec![(0, "axolotl_bucket".into(), 1), (1, "bucket".into(), 1)]
        );

        // Tadpole bucket against stone: the water cannot pour, so the bucket
        // drops (nested default: its click and smoke, then the outer pair) and
        // no tadpole spawns.
        let mut world = MemoryWorld::new();
        world.put(BlockPos::new(0, 64, -1), sw("stone", &[]));
        dispenser(&mut world, "north", &[(0, stack("tadpole_bucket", 1))]);
        fire(&mut world);
        assert_eq!(events(&world), vec![CLICK, SMOKE, CLICK, SMOKE]);
        assert_eq!(spawned(&world)[0].item, "tadpole_bucket");
        assert!(mobs(&world, "tadpole").is_empty());
        assert!(summary(&mut world, P).is_empty());

        // Sulfur cube bucket: no fluid; the cube spawns on top of the stone in
        // front, carrying the body item its content component names.
        let mut world = MemoryWorld::new();
        world.put(BlockPos::new(0, 64, -1), sw("stone", &[]));
        let donor = world.add_mob("minecraft:sulfur_cube", Vec3::new(9.5, 64.0, 9.5));
        if let Some(entity) = world.context().entities.get_mut(donor)
            && let EntityKind::Mob(mob) = &mut entity.kind
        {
            mob.mob
                .equipment
                .set(EquipmentSlot::Body, stack("stone", 1));
        }
        let bucket = crate::entity::mob::kinds::sulfur_cube::bucket_stack(
            world.context_ref().entities.get(donor).unwrap(),
        )
        .unwrap();
        dispenser(&mut world, "north", &[(0, bucket)]);
        fire(&mut world);
        assert_eq!(events(&world), vec![CLICK, SMOKE]);
        let cubes = mobs(&world, "sulfur_cube");
        assert_eq!(cubes.len(), 2, "{cubes:?}");
        assert!(cubes.contains(&Vec3::new(0.5, 65.0, -0.5)), "{cubes:?}");
        assert_eq!(summary(&mut world, P), vec![(0, "bucket".into(), 1)]);
        let spawned_cube = world
            .context_ref()
            .entities
            .iter()
            .find(|entity| entity.base.pos == Vec3::new(0.5, 65.0, -0.5))
            .unwrap();
        let EntityKind::Mob(mob) = &spawned_cube.kind else {
            panic!("a mob");
        };
        assert_eq!(
            mob.mob.equipment.get(EquipmentSlot::Body).item().name(),
            "minecraft:stone"
        );
    }

    /// B103 item 8 (26.4): the filled-bucket chain pours and spawns smoke-first,
    /// and a bucket that cannot pour drops once through the chain tail.
    #[test]
    fn dispenser_spawns_mob_buckets_26_4() {
        use plank_data::GameVersion;

        plank_data::game_data::with_version(GameVersion::V26_4, || {
            let mut world = MemoryWorld::new();
            dispenser(&mut world, "north", &[(0, stack("tadpole_bucket", 1))]);
            fire(&mut world);
            assert_eq!(events(&world), vec![SMOKE, CLICK]);
            let tadpoles: Vec<_> = world
                .context_ref()
                .entities
                .iter()
                .filter(|entity| {
                    entity.base.type_id
                        == crate::entity::types::type_id("minecraft:tadpole").unwrap()
                })
                .collect();
            assert_eq!(tadpoles.len(), 1);
            assert_eq!(summary(&mut world, P), vec![(0, "bucket".into(), 1)]);

            let mut world = MemoryWorld::new();
            world.put(BlockPos::new(0, 64, -1), sw("stone", &[]));
            dispenser(&mut world, "north", &[(0, stack("axolotl_bucket", 1))]);
            fire(&mut world);
            assert_eq!(events(&world), vec![SMOKE, CLICK]);
            assert_eq!(spawned(&world)[0].item, "axolotl_bucket");
            assert!(summary(&mut world, P).is_empty());

            let mut world = MemoryWorld::new();
            dispenser(&mut world, "north", &[(0, stack("sulfur_cube_bucket", 1))]);
            fire(&mut world);
            assert_eq!(events(&world), vec![SMOKE, CLICK]);
            let cubes = world
                .context_ref()
                .entities
                .iter()
                .filter(|entity| {
                    entity.base.type_id
                        == crate::entity::types::type_id("minecraft:sulfur_cube").unwrap()
                })
                .count();
            assert_eq!(cubes, 1);
            assert_eq!(summary(&mut world, P), vec![(0, "bucket".into(), 1)]);
        });
    }

    #[test]
    fn m11b_dispenser_spawns_spawn_eggs() {
        // `SpawnEggItemBehavior`: the mob in front for `DISPENSE_EGG`, one egg used.
        let cow = crate::entity::types::type_id("minecraft:cow").unwrap();
        let mut world = MemoryWorld::new();
        dispenser(&mut world, "north", &[(0, stack("cow_spawn_egg", 2))]);
        clear_events(&mut world);
        fire(&mut world);
        assert_eq!(events(&world), vec![CLICK, SMOKE]);
        assert_eq!(
            summary(&mut world, P),
            vec![(0, "cow_spawn_egg".to_owned(), 1)]
        );
        let entities: Vec<_> = world.context_ref().entities.iter().cloned().collect();
        assert_eq!(entities.len(), 1);
        assert_eq!(entities[0].base.type_id, cow);
        assert_eq!(entities[0].base.pos, Vec3::new(0.5, 64.0, -0.5));
        // Moved down onto a bottom slab in front, unless the dispenser faces up.
        let mut world = MemoryWorld::new();
        let slab = plank_data::blocks::default_state("minecraft:stone_slab").unwrap();
        world.put(BlockPos::new(0, 64, -1), slab);
        world.put(BlockPos::new(0, 65, 0), slab);
        dispenser(&mut world, "north", &[(0, stack("cow_spawn_egg", 1))]);
        fire(&mut world);
        assert_eq!(summary(&mut world, P), Vec::new());
        let entity = world.context_ref().entities.iter().next().unwrap();
        assert_eq!(entity.base.pos, Vec3::new(0.5, 64.5, -0.5));
        let mut world = MemoryWorld::new();
        world.put(BlockPos::new(0, 65, 0), slab);
        dispenser(&mut world, "up", &[(0, stack("cow_spawn_egg", 1))]);
        fire(&mut world);
        let entity = world.context_ref().entities.iter().next().unwrap();
        assert_eq!(entity.base.pos, Vec3::new(0.5, 65.0, 0.5));
    }

    #[test]
    fn m11b_dispenser_refuses_a_monster_egg_on_peaceful() {
        // `EntityType.create`'s `canSpawn`: a monster is not made on peaceful, so nothing
        // spawns and the egg is kept; a cow (allowed in peaceful) still spawns.
        let mut world = MemoryWorld::new();
        world.context().environment.difficulty = 0;
        dispenser(&mut world, "north", &[(0, stack("zombie_spawn_egg", 1))]);
        clear_events(&mut world);
        fire(&mut world);
        assert_eq!(world.context_ref().entities.iter().count(), 0);
        assert_eq!(
            summary(&mut world, P),
            vec![(0, "zombie_spawn_egg".to_owned(), 1)]
        );
        let mut world = MemoryWorld::new();
        world.context().environment.difficulty = 0;
        dispenser(&mut world, "north", &[(0, stack("cow_spawn_egg", 1))]);
        clear_events(&mut world);
        fire(&mut world);
        assert_eq!(world.context_ref().entities.iter().count(), 1);
        assert!(summary(&mut world, P).is_empty());
    }

    #[test]
    fn dispenser_primes_tnt() {
        // M10 D18: a primed TNT at the bottom centre of the block in front, one item used.
        let mut world = MemoryWorld::new();
        dispenser(&mut world, "north", &[(0, stack("tnt", 3))]);
        clear_events(&mut world);
        fire(&mut world);
        assert_eq!(events(&world), vec![CLICK, SMOKE]);
        assert_eq!(summary(&mut world, P), vec![(0, "tnt".to_owned(), 2)]);
        let entities: Vec<_> = world.context_ref().entities.iter().cloned().collect();
        assert_eq!(entities.len(), 1);
        let front = BlockPos::new(0, 64, -1);
        assert_eq!(
            entities[0].base.pos,
            Vec3::new(
                f64::from(front.x) + 0.5,
                f64::from(front.y),
                f64::from(front.z) + 0.5
            )
        );
        // `tnt_explodes` false: the behaviour fails and keeps the item.
        let mut world = MemoryWorld::new();
        world.context().rules.tnt_explodes = false;
        dispenser(&mut world, "north", &[(0, stack("tnt", 3))]);
        clear_events(&mut world);
        fire(&mut world);
        assert_eq!(events(&world), vec![FAIL, SMOKE]);
        assert_eq!(summary(&mut world, P), vec![(0, "tnt".to_owned(), 3)]);
        assert!(world.context_ref().entities.is_empty());
    }

    /// B103 item 3 (26.3): swallowable stacks go to the sulfur cube in front
    /// (`SulfurCubeBlockDispenseItemBehavior` behind the default method, and first in
    /// the TNT behaviour): an adult without a body item swallows one with a guaranteed
    /// drop, a baby drops it, the held item itself is refused and dropped, another
    /// swallowable swaps the held one out as a dropped item, and with `tnt_explodes`
    /// off the TNT behaviour fails before the cube is asked. A glowstone is not
    /// offered in 26.3 (it drops).
    #[test]
    fn dispenser_feeds_a_sulfur_cube() {
        use crate::entity::EntityKind;
        use plank_items::components::equippable::EquipmentSlot;

        fn body(world: &MemoryWorld, id: i32) -> String {
            let EntityKind::Mob(mob) = &world.context_ref().entities.get(id).unwrap().kind else {
                panic!("a mob");
            };
            mob.mob
                .equipment
                .get(EquipmentSlot::Body)
                .item()
                .name()
                .to_owned()
        }
        fn cube(world: &mut MemoryWorld) -> i32 {
            world.add_mob("minecraft:sulfur_cube", Vec3::new(0.5, 64.0, -0.5))
        }
        fn dropped(world: &MemoryWorld, name: &str) -> usize {
            world
                .context_ref()
                .entities
                .iter()
                .filter(|entity| match &entity.kind {
                    EntityKind::Item(item) => {
                        item.stack().item().name() == format!("minecraft:{name}")
                    }
                    _ => false,
                })
                .count()
        }

        // An adult cube swallows one dirt (a guaranteed drop); one stays behind.
        let mut world = MemoryWorld::new();
        dispenser(&mut world, "north", &[(0, stack("dirt", 2))]);
        let id = cube(&mut world);
        fire(&mut world);
        assert_eq!(events(&world), vec![CLICK, SMOKE]);
        assert_eq!(body(&world, id), "minecraft:dirt");
        assert_eq!(summary(&mut world, P), vec![(0, "dirt".into(), 1)]);
        assert_eq!(dropped(&world, "dirt"), 0);
        let EntityKind::Mob(mob) = &world.context_ref().entities.get(id).unwrap().kind else {
            panic!("a mob");
        };
        assert_eq!(mob.mob.drop_chances.get(EquipmentSlot::Body), 2.0);
        assert!(crate::entity::mob::kinds::sulfur_cube::has_body(mob));

        // The item it already holds is refused and dropped (the dispenser drop is
        // an outbox spawn).
        dispenser(&mut world, "north", &[(0, stack("dirt", 1))]);
        clear_events(&mut world);
        fire(&mut world);
        assert_eq!(body(&world, id), "minecraft:dirt");
        assert_eq!(spawned(&world)[0].item, "dirt");
        assert_eq!(dropped(&world, "dirt"), 0);
        assert!(summary(&mut world, P).is_empty());

        // Another swallowable swaps: stone in, the held dirt out as an item entity.
        dispenser(&mut world, "north", &[(0, stack("stone", 1))]);
        clear_events(&mut world);
        fire(&mut world);
        assert_eq!(body(&world, id), "minecraft:stone");
        assert_eq!(dropped(&world, "dirt"), 1);
        assert_eq!(dropped(&world, "stone"), 0);
        assert!(spawned(&world).is_empty());

        // A baby cube refuses and the item drops.
        let mut world = MemoryWorld::new();
        dispenser(&mut world, "north", &[(0, stack("dirt", 1))]);
        let baby = cube(&mut world);
        if let Some(entity) = world.context().entities.get_mut(baby)
            && let EntityKind::Mob(mob) = &mut entity.kind
            && let Some(ageable) = mob.mob.ageable.as_mut()
        {
            ageable.age = -1;
        }
        fire(&mut world);
        assert_eq!(body(&world, baby), "minecraft:air");
        assert_eq!(spawned(&world).len(), 1);

        // TNT is offered to the cube first: eaten, no primed entity.
        let mut world = MemoryWorld::new();
        dispenser(&mut world, "north", &[(0, stack("tnt", 1))]);
        let id = cube(&mut world);
        fire(&mut world);
        assert_eq!(events(&world), vec![CLICK, SMOKE]);
        assert_eq!(body(&world, id), "minecraft:tnt");
        assert_eq!(world.context_ref().entities.iter().count(), 1);
        assert!(summary(&mut world, P).is_empty());

        // With `tnt_explodes` off, 26.3 fails before the cube is asked.
        let mut world = MemoryWorld::new();
        world.context().rules.tnt_explodes = false;
        dispenser(&mut world, "north", &[(0, stack("tnt", 1))]);
        let id = cube(&mut world);
        fire(&mut world);
        assert_eq!(events(&world), vec![FAIL, SMOKE]);
        assert_eq!(body(&world, id), "minecraft:air");
        assert_eq!(summary(&mut world, P), vec![(0, "tnt".into(), 1)]);

        // A glowstone is not offered to the cube in 26.3: it drops.
        let mut world = MemoryWorld::new();
        dispenser(&mut world, "north", &[(0, stack("glowstone", 1))]);
        let id = cube(&mut world);
        fire(&mut world);
        assert_eq!(body(&world, id), "minecraft:air");
        assert_eq!(spawned(&world)[0].item, "glowstone");
    }

    /// B103 item 3 (26.4): the default chain tries the sulfur cube before the drop
    /// (smoke before the click), the TNT chain tries it before the explodes check
    /// (so a cube eats the TNT even with `tnt_explodes` off, and without a cube the
    /// exhausted chain fails click-first), and the glowstone and carved pumpkin
    /// chains try it after their first behaviour.
    #[test]
    fn dispenser_feeds_a_sulfur_cube_26_4() {
        use crate::entity::EntityKind;
        use plank_data::GameVersion;
        use plank_items::components::equippable::EquipmentSlot;

        fn body(world: &MemoryWorld, id: i32) -> String {
            let EntityKind::Mob(mob) = &world.context_ref().entities.get(id).unwrap().kind else {
                panic!("a mob");
            };
            mob.mob
                .equipment
                .get(EquipmentSlot::Body)
                .item()
                .name()
                .to_owned()
        }

        plank_data::game_data::with_version(GameVersion::V26_4, || {
            // Dirt: eaten, smoke before the click.
            let mut world = MemoryWorld::new();
            dispenser(&mut world, "north", &[(0, stack("dirt", 1))]);
            let id = world.add_mob("minecraft:sulfur_cube", Vec3::new(0.5, 64.0, -0.5));
            fire(&mut world);
            assert_eq!(events(&world), vec![SMOKE, CLICK]);
            assert_eq!(body(&world, id), "minecraft:dirt");
            assert!(summary(&mut world, P).is_empty());

            // TNT with `tnt_explodes` off: the cube still eats it.
            let mut world = MemoryWorld::new();
            world.context().rules.tnt_explodes = false;
            dispenser(&mut world, "north", &[(0, stack("tnt", 1))]);
            let id = world.add_mob("minecraft:sulfur_cube", Vec3::new(0.5, 64.0, -0.5));
            fire(&mut world);
            assert_eq!(events(&world), vec![SMOKE, CLICK]);
            assert_eq!(body(&world, id), "minecraft:tnt");
            assert_eq!(world.context_ref().entities.iter().count(), 1);

            // TNT with `tnt_explodes` off and no cube: the chain runs out,
            // failed click before the smoke, item kept.
            let mut world = MemoryWorld::new();
            world.context().rules.tnt_explodes = false;
            dispenser(&mut world, "north", &[(0, stack("tnt", 1))]);
            fire(&mut world);
            assert_eq!(events(&world), vec![FAIL, SMOKE]);
            assert_eq!(summary(&mut world, P), vec![(0, "tnt".into(), 1)]);

            // Glowstone at a non-anchor and a carved pumpkin with no golem
            // pattern are eaten after their first behaviour fails to apply.
            for name in ["glowstone", "carved_pumpkin"] {
                let mut world = MemoryWorld::new();
                dispenser(&mut world, "north", &[(0, stack(name, 1))]);
                let id = world.add_mob("minecraft:sulfur_cube", Vec3::new(0.5, 64.0, -0.5));
                fire(&mut world);
                assert_eq!(body(&world, id), format!("minecraft:{name}"), "{name}");
                assert!(summary(&mut world, P).is_empty(), "{name}");
            }
        });
    }

    /// B103 item 4: a brush brushes an adult armadillo in front
    /// (`Armadillo.brushOffScute`): a scute drops, the brush takes 16 damage and
    /// the click succeeds; a baby refuses (failed click, brush kept undamaged).
    /// In 26.4 the single-behaviour chain runs out click-first on a refusal.
    #[test]
    fn dispenser_brushes_an_armadillo() {
        use crate::entity::EntityKind;

        fn scutes(world: &MemoryWorld) -> usize {
            world
                .context_ref()
                .entities
                .iter()
                .filter(|entity| match &entity.kind {
                    EntityKind::Item(item) => {
                        item.stack().item().name() == "minecraft:armadillo_scute"
                    }
                    _ => false,
                })
                .count()
        }
        fn damage(world: &mut MemoryWorld) -> i32 {
            slots(world, P)[0].stack().map_or(-1, ItemStack::damage)
        }

        let mut world = MemoryWorld::new();
        dispenser(&mut world, "north", &[(0, stack("brush", 1))]);
        world.add_mob("minecraft:armadillo", Vec3::new(0.5, 64.0, -0.5));
        world.listen(BlockPos::new(0, 64, -1), 16);
        fire(&mut world);
        assert_eq!(events(&world), vec![CLICK, SMOKE]);
        assert_eq!(scutes(&world), 1);
        assert_eq!(damage(&mut world), 16);
        assert_eq!(summary(&mut world, P), vec![(0, "brush".into(), 1)]);
        let posts = world.take_game_events();
        assert!(
            posts
                .iter()
                .any(|post| post.event == GameEvent::ENTITY_INTERACT),
            "{posts:?}"
        );

        // A baby refuses: failed click, no scute, no damage.
        let mut world = MemoryWorld::new();
        dispenser(&mut world, "north", &[(0, stack("brush", 1))]);
        let baby = world.add_mob("minecraft:armadillo", Vec3::new(0.5, 64.0, -0.5));
        if let Some(entity) = world.context().entities.get_mut(baby)
            && let EntityKind::Mob(mob) = &mut entity.kind
            && let Some(ageable) = mob.mob.ageable.as_mut()
        {
            ageable.age = -1;
        }
        fire(&mut world);
        assert_eq!(events(&world), vec![FAIL, SMOKE]);
        assert_eq!(scutes(&world), 0);
        assert_eq!(damage(&mut world), 0);
    }

    /// B103 item 4 (26.4): the brush succeeds smoke-first and a refusal is the
    /// exhausted chain (failed click before the smoke).
    #[test]
    fn dispenser_brushes_an_armadillo_26_4() {
        use plank_data::GameVersion;

        plank_data::game_data::with_version(GameVersion::V26_4, || {
            let mut world = MemoryWorld::new();
            dispenser(&mut world, "north", &[(0, stack("brush", 1))]);
            world.add_mob("minecraft:armadillo", Vec3::new(0.5, 64.0, -0.5));
            fire(&mut world);
            assert_eq!(events(&world), vec![SMOKE, CLICK]);
            assert_eq!(slots(&mut world, P)[0].stack().unwrap().damage(), 16);

            let mut world = MemoryWorld::new();
            dispenser(&mut world, "north", &[(0, stack("brush", 1))]);
            fire(&mut world);
            assert_eq!(events(&world), vec![FAIL, SMOKE]);
            assert_eq!(slots(&mut world, P)[0].stack().unwrap().damage(), 0);
        });
    }

    /// Paper asks `BlockShearEntityEvent` for each mob a dispenser would shear, after its
    /// drops are rolled: a cancel leaves the mob and the shears as they are.
    #[test]
    fn a_dispenser_asks_before_it_shears() {
        use crate::entity::EntityKind;
        use crate::entity::mob::species::Species;
        use crate::hooks::HookId;
        use crate::hooks::recording::{Answer, Call, RecordingHooks};

        for kind in [
            "minecraft:sheep",
            "minecraft:mooshroom",
            "minecraft:snow_golem",
            "minecraft:bogged",
        ] {
            let mut world = MemoryWorld::new();
            let hooks = std::sync::Arc::new(RecordingHooks::new());
            world.context().hooks = hooks.clone();
            hooks.answer(HookId::BlockShearEntity, Answer::Cancel);
            dispenser(&mut world, "north", &[(0, stack("shears", 1))]);
            let mob = world.add_mob(kind, Vec3::new(0.5, 64.0, -0.5));
            clear_events(&mut world);
            fire(&mut world);
            assert_eq!(events(&world), vec![FAIL, SMOKE], "{kind}");
            assert_eq!(slots(&mut world, P)[0].stack().unwrap().damage(), 0);
            let calls = hooks.calls_of(HookId::BlockShearEntity);
            let [Call::BlockShearEntity(_, event)] = calls.as_slice() else {
                panic!("{kind}: {calls:?}");
            };
            assert_eq!((event.block, event.entity), (P, mob), "{kind}");
            assert_eq!(event.item.item, "minecraft:shears");
            // Nothing dropped, and the mob is as it was.
            assert_eq!(world.context_ref().entities.iter().count(), 1, "{kind}");
            let entity = world.context_ref().entities.get(mob).expect("kept");
            let EntityKind::Mob(mob) = &entity.kind else {
                panic!("a mob");
            };
            assert!(
                !matches!(&mob.species, Species::Sheep(data) if data.sheared),
                "{kind}"
            );
        }
    }

    /// B103 item 7 (26.3): shears shear a shearable entity in front
    /// (`ShearsDispenseItemBehavior.tryShearEntity`): a sheep drops wool and is
    /// marked sheared (a sheared sheep refuses), a snow golem loses its pumpkin,
    /// a bogged drops its mushrooms, a mooshroom becomes a cow dropping five
    /// mushrooms, a copper golem loses its antenna (the equipment the official
    /// shear takes off it) and a sulfur cube ejects its body item. One damage on
    /// the shears for every success, none for a refusal.
    #[test]
    #[allow(clippy::too_many_lines, reason = "one assertion block per species")]
    fn dispenser_shears_entities() {
        use crate::entity::EntityKind;
        use plank_items::components::equippable::EquipmentSlot;

        fn mob(world: &MemoryWorld, id: i32) -> &crate::entity::mob::Mob {
            let EntityKind::Mob(mob) = &world.context_ref().entities.get(id).unwrap().kind else {
                panic!("a mob");
            };
            mob
        }
        fn item_count(world: &MemoryWorld, name: &str) -> usize {
            world
                .context_ref()
                .entities
                .iter()
                .filter(|entity| match &entity.kind {
                    EntityKind::Item(item) => {
                        item.stack().item().name() == format!("minecraft:{name}")
                    }
                    _ => false,
                })
                .count()
        }
        fn damage(world: &mut MemoryWorld) -> i32 {
            slots(world, P)[0].stack().map_or(-1, ItemStack::damage)
        }
        fn shears(world: &mut MemoryWorld) {
            dispenser(world, "north", &[(0, stack("shears", 1))]);
            clear_events(world);
        }

        // A sheep: wool drops, sheared flag set, one damage; a second pass refuses.
        let mut world = MemoryWorld::new();
        shears(&mut world);
        let sheep = world.add_mob("minecraft:sheep", Vec3::new(0.5, 64.0, -0.5));
        fire(&mut world);
        assert_eq!(events(&world), vec![CLICK, SMOKE]);
        assert_eq!(damage(&mut world), 1);
        let crate::entity::mob::species::Species::Sheep(data) = &mob(&world, sheep).species else {
            panic!("a sheep");
        };
        assert!(data.sheared);
        assert!((1..=3).contains(&item_count(&world, "white_wool")));
        clear_events(&mut world);
        fire(&mut world);
        assert_eq!(events(&world), vec![FAIL, SMOKE]);
        assert_eq!(damage(&mut world), 1);

        // A snow golem loses its pumpkin.
        let mut world = MemoryWorld::new();
        shears(&mut world);
        let golem = world.add_mob("minecraft:snow_golem", Vec3::new(0.5, 64.0, -0.5));
        fire(&mut world);
        assert_eq!(events(&world), vec![CLICK, SMOKE]);
        assert!(!crate::entity::mob::kinds::snow_golem::has_pumpkin(mob(
            &world, golem
        )));
        assert_eq!(item_count(&world, "carved_pumpkin"), 1);

        // A bogged drops two mushrooms and is marked sheared.
        let mut world = MemoryWorld::new();
        shears(&mut world);
        let bogged = world.add_mob("minecraft:bogged", Vec3::new(0.5, 64.0, -0.5));
        fire(&mut world);
        assert_eq!(events(&world), vec![CLICK, SMOKE]);
        let crate::entity::mob::species::Species::Bogged(data) = &mob(&world, bogged).species
        else {
            panic!("a bogged");
        };
        assert!(data.sheared);
        assert_eq!(
            item_count(&world, "red_mushroom") + item_count(&world, "brown_mushroom"),
            2
        );

        // A mooshroom becomes a cow with five mushrooms.
        let mut world = MemoryWorld::new();
        shears(&mut world);
        let mooshroom = world.add_mob("minecraft:mooshroom", Vec3::new(0.5, 64.0, -0.5));
        fire(&mut world);
        assert_eq!(events(&world), vec![CLICK, SMOKE]);
        // The conversion replaced the mooshroom with a cow (a new entity).
        assert!(world.context_ref().entities.get(mooshroom).is_none());
        let cows = world
            .context_ref()
            .entities
            .iter()
            .filter(|entity| {
                entity.base.type_id == crate::entity::types::type_id("minecraft:cow").unwrap_or(-1)
            })
            .count();
        assert_eq!(cows, 1);
        assert_eq!(item_count(&world, "red_mushroom"), 5);

        // A copper golem loses the poppy antenna in its saddle slot.
        let mut world = MemoryWorld::new();
        shears(&mut world);
        let golem = world.add_mob("minecraft:copper_golem", Vec3::new(0.5, 64.0, -0.5));
        if let Some(entity) = world.context().entities.get_mut(golem)
            && let EntityKind::Mob(mob) = &mut entity.kind
        {
            mob.mob
                .equipment
                .set(EquipmentSlot::Saddle, stack("poppy", 1));
        }
        fire(&mut world);
        assert_eq!(events(&world), vec![CLICK, SMOKE]);
        assert!(
            mob(&world, golem)
                .mob
                .equipment
                .get(EquipmentSlot::Saddle)
                .is_empty()
        );
        assert_eq!(item_count(&world, "poppy"), 1);

        // A sulfur cube ejects its body item (and does not swallow it back here:
        // no tick runs).
        let mut world = MemoryWorld::new();
        shears(&mut world);
        let cube = world.add_mob("minecraft:sulfur_cube", Vec3::new(0.5, 64.0, -0.5));
        if let Some(entity) = world.context().entities.get_mut(cube)
            && let EntityKind::Mob(mob) = &mut entity.kind
        {
            mob.mob
                .equipment
                .set(EquipmentSlot::Body, stack("stone", 1));
        }
        fire(&mut world);
        assert_eq!(events(&world), vec![CLICK, SMOKE]);
        assert!(
            mob(&world, cube)
                .mob
                .equipment
                .get(EquipmentSlot::Body)
                .is_empty()
        );
        assert_eq!(item_count(&world, "stone"), 1);
        assert_eq!(damage(&mut world), 1);
    }

    /// B103 item 7 (leashes): shears in front of a leashed mob cut its leash
    /// first (`shearOffAllLeashConnections`): the lead drops, the mob is not
    /// sheared, and the shears take one damage.
    #[test]
    fn dispenser_shears_off_leashes() {
        use crate::entity::EntityKind;

        let mut world = MemoryWorld::new();
        dispenser(&mut world, "north", &[(0, stack("shears", 1))]);
        world.listen(BlockPos::new(0, 64, -1), 16);
        let holder = world.add_mob("minecraft:cow", Vec3::new(9.5, 64.0, 9.5));
        let sheep = world.add_mob("minecraft:sheep", Vec3::new(0.5, 64.0, -0.5));
        assert!(crate::entity::mob::leash::set_leashed_to(
            &mut world,
            sheep,
            crate::entity::EntityRef::Stored(holder),
        ));
        clear_events(&mut world);
        world.take_game_events();
        fire(&mut world);
        assert_eq!(events(&world), vec![CLICK, SMOKE]);
        let EntityKind::Mob(mob) = &world.context_ref().entities.get(sheep).unwrap().kind else {
            panic!("a mob");
        };
        assert!(mob.mob.leash.is_none());
        let crate::entity::mob::species::Species::Sheep(data) = &mob.species else {
            panic!("a sheep");
        };
        assert!(!data.sheared, "the leash cut returns before shearing");
        assert_eq!(slots(&mut world, P)[0].stack().unwrap().damage(), 1);
        let leads = world
            .context_ref()
            .entities
            .iter()
            .filter(|entity| match &entity.kind {
                EntityKind::Item(item) => item.stack().item().name() == "minecraft:lead",
                _ => false,
            })
            .count();
        assert_eq!(leads, 1);
        let posts = world.take_game_events();
        assert!(
            posts.iter().any(|post| post.event == GameEvent::SHEAR),
            "{posts:?}"
        );
    }

    /// B103 item 7 (26.4): a shear succeeds smoke-first; with nothing to shear
    /// the one-behaviour chain runs out click-first.
    #[test]
    fn dispenser_shears_entities_26_4() {
        use plank_data::GameVersion;

        plank_data::game_data::with_version(GameVersion::V26_4, || {
            let mut world = MemoryWorld::new();
            dispenser(&mut world, "north", &[(0, stack("shears", 1))]);
            world.add_mob("minecraft:sheep", Vec3::new(0.5, 64.0, -0.5));
            fire(&mut world);
            assert_eq!(events(&world), vec![SMOKE, CLICK]);
            assert_eq!(slots(&mut world, P)[0].stack().unwrap().damage(), 1);

            let mut world = MemoryWorld::new();
            dispenser(&mut world, "north", &[(0, stack("shears", 1))]);
            fire(&mut world);
            assert_eq!(events(&world), vec![FAIL, SMOKE]);
            assert_eq!(slots(&mut world, P)[0].stack().unwrap().damage(), 0);
        });
    }

    #[test]
    fn dispenser_flint_and_steel() {
        let front = BlockPos::new(0, 64, -1);
        let damage =
            |world: &mut MemoryWorld| slots(world, P)[0].stack().map_or(-1, ItemStack::damage);
        let burning = sw("fire", &[]);
        // Fire where it can go (flags 3, its first tick), a click and one durability point.
        let mut world = MemoryWorld::new();
        world.put(BlockPos::new(0, 63, -1), sw("stone", &[]));
        dispenser(&mut world, "north", &[(0, stack("flint_and_steel", 1))]);
        fire(&mut world);
        assert_eq!(world.state(front), burning);
        assert!(world.changed().contains(&front));
        assert_eq!(events(&world), vec![CLICK, SMOKE]);
        assert_eq!(damage(&mut world), 1);
        // A campfire or candle in front is lit.
        for (name, properties) in [
            ("campfire", vec![("lit", "false")]),
            ("candle", vec![("lit", "false")]),
            ("candle_cake", vec![("lit", "false")]),
        ] {
            let mut world = MemoryWorld::new();
            let unlit = sw(name, &properties);
            world.put(front, unlit);
            dispenser(&mut world, "north", &[(0, stack("flint_and_steel", 1))]);
            fire(&mut world);
            assert_eq!(world.state(front), with_bool(unlit, "lit", true), "{name}");
            assert_eq!(events(&world), vec![CLICK, SMOKE], "{name}");
            assert_eq!(damage(&mut world), 1, "{name}");
        }
        // TNT in front primes and is removed (M10 D18): a click and one durability point.
        let mut world = MemoryWorld::new();
        world.put(front, sw("tnt", &[]));
        dispenser(&mut world, "north", &[(0, stack("flint_and_steel", 1))]);
        fire(&mut world);
        assert_eq!(world.state(front), 0);
        assert_eq!(world.context_ref().entities.len(), 1);
        assert_eq!(events(&world), vec![CLICK, SMOKE]);
        assert_eq!(damage(&mut world), 1);
        // With `tnt_explodes` false the TNT stays: the behaviour fails, no durability is used.
        let mut world = MemoryWorld::new();
        world.context().rules.tnt_explodes = false;
        world.put(front, sw("tnt", &[]));
        dispenser(&mut world, "north", &[(0, stack("flint_and_steel", 1))]);
        fire(&mut world);
        assert_eq!(world.state(front), sw("tnt", &[]));
        assert!(world.context_ref().entities.is_empty());
        assert_eq!(events(&world), vec![FAIL, SMOKE]);
        assert_eq!(damage(&mut world), 0);
        // Nothing to do (a solid block, or air where fire would not survive) still succeeds,
        // as in vanilla: a click and one durability point.
        for (front_state, below) in [(sw("stone", &[]), 0), (0, 0)] {
            let mut world = MemoryWorld::new();
            world.put(front, front_state);
            world.put(BlockPos::new(0, 63, -1), below);
            dispenser(&mut world, "north", &[(0, stack("flint_and_steel", 1))]);
            fire(&mut world);
            assert_eq!(world.state(front), front_state);
            assert_eq!(events(&world), vec![CLICK, SMOKE]);
            assert_eq!(damage(&mut world), 1);
        }
        // The last durability point breaks it.
        let mut world = MemoryWorld::new();
        world.put(BlockPos::new(0, 63, -1), sw("stone", &[]));
        let mut worn = stack("flint_and_steel", 1);
        let max = worn.max_damage().unwrap();
        worn.set(ComponentType::DAMAGE, ComponentValue::Int(max - 1));
        dispenser(&mut world, "north", &[(0, worn)]);
        fire(&mut world);
        assert_eq!(world.state(front), burning);
        assert!(summary(&mut world, P).is_empty());
    }

    /// 26.4 (`IgniteDispenseBehavior`): flint and steel that ignites nothing fails: no
    /// durability point and no use sound (the one-behaviour chain runs out). 26.3 keeps
    /// its initial success instead (see `dispenser_flint_and_steel` above).
    #[test]
    fn flint_and_steel_26_4_unignitable_fails() {
        use plank_data::GameVersion;

        plank_data::game_data::with_version(GameVersion::V26_4, || {
            let front = BlockPos::new(0, 64, -1);
            let mut world = MemoryWorld::new();
            world.put(front, sw("stone", &[]));
            dispenser(&mut world, "north", &[(0, stack("flint_and_steel", 1))]);
            fire(&mut world);
            assert_eq!(world.state(front), sw("stone", &[]));
            assert_eq!(slots(&mut world, P)[0].stack().unwrap().damage(), 0);
            assert!(
                sound_names(&world).is_empty(),
                "no use sound on the failure: {:?}",
                sound_names(&world)
            );
        });
    }

    /// Both versions prime an exploding sulfur cube in front (`tryIgniteExplosiveEntities`
    /// before the fire check): the cube primed, no fire placed where fire could go, one
    /// durability point.
    #[test]
    fn flint_and_steel_primes_a_sulfur_cube() {
        use crate::entity::EntityKind;
        use plank_data::GameVersion;

        fn primed(world: &MemoryWorld, id: i32) -> bool {
            let EntityKind::Mob(mob) = &world.context_ref().entities.get(id).unwrap().kind else {
                panic!("a mob");
            };
            let Species::SulfurCube(data) = &mob.species else {
                panic!("a sulfur cube");
            };
            data.is_primed()
        }

        for version in [GameVersion::V26_3, GameVersion::V26_4] {
            plank_data::game_data::with_version(version, || {
                let front = BlockPos::new(0, 64, -1);
                let mut world = MemoryWorld::new();
                world.put(BlockPos::new(0, 63, -1), sw("stone", &[]));
                let cube = world.add_mob("minecraft:sulfur_cube", Vec3::new(0.5, 64.0, -0.5));
                assert!(
                    crate::entity::mob::kinds::sulfur_cube::equip_item_at(
                        &mut world,
                        cube,
                        &stack("tnt", 1),
                    ),
                    "the cube holds an exploding body"
                );
                dispenser(&mut world, "north", &[(0, stack("flint_and_steel", 1))]);
                fire(&mut world);
                assert!(primed(&world, cube), "primed in {version:?}");
                assert_eq!(world.state(front), 0, "no fire placed in {version:?}");
                assert_eq!(
                    slots(&mut world, P)[0].stack().unwrap().damage(),
                    1,
                    "{version:?}"
                );
            });
        }
    }

    /// Bone meal (M9b D34): on a valid target the growth, level event 1505 at the target, the
    /// click and the smoke, one bone meal used; on nothing to grow the failed click (1001) and
    /// the smoke, the stack kept. Feature-backed targets fail like anything else.
    #[test]
    fn dispenser_bone_meal_1505_1001() {
        let front = BlockPos::new(0, 64, -1);
        let wheat = |age: i32| with_int(sw("wheat", &[]), "age", age);
        // Wheat at age 0: 2..5 older, flags 2 (sent).
        let mut world = MemoryWorld::new();
        world.put(BlockPos::new(0, 63, -1), sw("farmland", &[]));
        world.put(front, wheat(0));
        dispenser(&mut world, "north", &[(0, stack("bone_meal", 3))]);
        fire(&mut world);
        let age = get_int(world.state(front), "age").unwrap();
        assert!((2..=5).contains(&age), "age {age}");
        assert!(world.changed().contains(&front));
        assert_eq!(
            level_events(&world),
            vec![
                (bone_meal::GROWTH_EVENT, front, bone_meal::GROWTH_EVENT_DATA),
                (CLICK, P, 0),
                (SMOKE, P, NORTH),
            ]
        );
        assert_eq!(summary(&mut world, P), vec![(0, "bone_meal".into(), 2)]);
        // A mature crop is no target: 1001, nothing used.
        world.put(front, wheat(7));
        clear_events(&mut world);
        fire(&mut world);
        assert_eq!(world.state(front), wheat(7));
        assert_eq!(level_events(&world), vec![(FAIL, P, 0), (SMOKE, P, NORTH)]);
        assert_eq!(summary(&mut world, P), vec![(0, "bone_meal".into(), 2)]);
        // Stone, air: the same failure.
        for state in [sw("stone", &[]), 0] {
            world.put(front, state);
            clear_events(&mut world);
            fire(&mut world);
            assert_eq!(world.state(front), state);
            assert_eq!(events(&world), vec![FAIL, SMOKE]);
            assert_eq!(summary(&mut world, P), vec![(0, "bone_meal".into(), 2)]);
        }
        // A grass block with air above takes it (M12; no feature adapter here, so nothing
        // grows): 1505 and the click, one used.
        world.put(front, sw("grass_block", &[]));
        clear_events(&mut world);
        fire(&mut world);
        assert_eq!(events(&world), vec![bone_meal::GROWTH_EVENT, CLICK, SMOKE]);
        assert_eq!(summary(&mut world, P), vec![(0, "bone_meal".into(), 1)]);
        // Water in front: the water plants path (no face), 1505 and the click; one used.
        let mut world = MemoryWorld::new();
        world.put(BlockPos::new(0, 63, -1), sw("sand", &[]));
        world.put(front, sw("water", &[]));
        dispenser(&mut world, "north", &[(0, stack("bone_meal", 1))]);
        fire(&mut world);
        assert_eq!(world.state(front), sw("seagrass", &[]));
        assert_eq!(events(&world), vec![bone_meal::GROWTH_EVENT, CLICK, SMOKE]);
        assert!(summary(&mut world, P).is_empty());
    }

    #[test]
    fn boats_drop_where_vanilla_drops_them() {
        let mut world = MemoryWorld::new();
        let front = BlockPos::new(0, 64, -1);
        let below = BlockPos::new(0, 63, -1);
        let water = sw("water", &[]);
        let stone = sw("stone", &[]);
        let cases = [
            ("bamboo_chest_raft", 0, 0, true),
            ("oak_boat", stone, water, true),
        ];
        for (name, front_state, below_state, drops) in cases {
            world.put(front, front_state);
            world.put(below, below_state);
            dispenser(&mut world, "north", &[(0, stack(name, 1))]);
            clear_events(&mut world);
            fire(&mut world);
            if drops {
                // A nested default dispense: its click and smoke, then the outer ones.
                assert_eq!(events(&world), vec![CLICK, SMOKE, CLICK, SMOKE], "{name}");
                assert_eq!(spawned(&world).len(), 1, "{name}");
                assert!(summary(&mut world, P).is_empty(), "{name}");
            } else {
                assert!(world.context_ref().events.events().is_empty(), "{name}");
                assert_eq!(summary(&mut world, P).len(), 1, "{name}");
            }
        }
    }

    /// The minecart arm with no cart to create (`createMinecart` null in vanilla): 26.3
    /// keeps the item (Paper shrinks only on a landed add), 26.4 falls through to the
    /// drop. Driven through `execute` directly, as no minecart item reaches it in 26.3.
    #[test]
    fn minecart_arm_without_a_cart_by_version() {
        use plank_data::GameVersion;

        for version in [GameVersion::V26_3, GameVersion::V26_4] {
            plank_data::game_data::with_version(version, || {
                let mut world = MemoryWorld::new();
                dispenser(&mut world, "north", &[(0, stack("stone", 1))]);
                let state = world.state(P);
                let mut source = Source::open(&mut world, state, P).unwrap();
                let (left, outcome) = execute(
                    &mut world,
                    &mut source,
                    0,
                    stack("stone", 1),
                    Behaviour::Minecart,
                );
                assert_eq!(outcome, Outcome::Success, "{version:?}");
                if version == GameVersion::V26_3 {
                    assert_eq!(left.count(), 1, "26.3 keeps the item");
                    assert!(spawned(&world).is_empty(), "26.3 drops nothing");
                } else {
                    assert_eq!(left.count(), 0, "26.4 falls through to the drop");
                    assert_eq!(spawned(&world).len(), 1, "26.4 drops one stone");
                }
            });
        }
    }

    /// A boat in front of water, or over air above water, is placed as a live vehicle facing
    /// the dispenser's direction and one item is used; anywhere else it is dropped (above).
    #[test]
    fn boats_on_water_are_placed() {
        let mut world = MemoryWorld::new();
        let front = BlockPos::new(0, 64, -1);
        let below = BlockPos::new(0, 63, -1);
        let water = sw("water", &[]);
        // North-facing dispenser: the boat goes to z = 0.5 - 1.25, one block higher in water.
        for (front_state, below_state, y) in [(water, 0, 65.5), (0, water, 64.5)] {
            world.put(front, front_state);
            world.put(below, below_state);
            dispenser(&mut world, "north", &[(0, stack("oak_boat", 1))]);
            clear_events(&mut world);
            let before: Vec<i32> = world
                .context_ref()
                .entities
                .iter()
                .map(|e| e.base.id)
                .collect();
            fire(&mut world);
            assert_eq!(events(&world), vec![CLICK, SMOKE]);
            {
                let new: Vec<_> = world
                    .context_ref()
                    .entities
                    .iter()
                    .filter(|e| !before.contains(&e.base.id))
                    .collect();
                assert_eq!(new.len(), 1, "one boat");
                let boat = new[0];
                assert!(matches!(
                    &boat.kind,
                    crate::entity::EntityKind::Vehicle(v)
                        if matches!(
                            v.kind,
                            crate::entity::vehicle::VehicleKind::Boat { .. }
                        )
                ));
                assert_eq!(boat.base.pos, Vec3::new(0.5, y, -0.75));
                assert_eq!(boat.base.yaw, 180.0, "north");
            }
            assert!(summary(&mut world, P).is_empty(), "the item was used");
        }
    }

    /// A minecart row spawns one cart on a rail in front (0.1 above a flat rail, 0.6 above a
    /// slope, -0.9 or -0.4 on air above a rail) and drops it otherwise.
    #[test]
    fn minecarts_spawn_on_rails() {
        let front = BlockPos::new(0, 64, -1);
        let below = BlockPos::new(0, 63, -1);
        let rail = sw("rail", &[]);
        let slope = sw("rail", &[("shape", "ascending_east")]);
        let stone = sw("stone", &[]);
        let cases = [
            ("minecart", rail, 0, Some(0.1)),
            ("hopper_minecart", slope, 0, Some(0.6)),
            ("minecart", 0, rail, Some(-0.9)),
            ("tnt_minecart", 0, slope, Some(-0.4)),
            ("minecart", 0, 0, None),
            ("tnt_minecart", stone, rail, None),
        ];
        for (name, front_state, below_state, height) in cases {
            let mut world = MemoryWorld::new();
            world.put(front, front_state);
            world.put(below, below_state);
            dispenser(&mut world, "north", &[(0, stack(name, 1))]);
            clear_events(&mut world);
            fire(&mut world);
            if let Some(height) = height {
                assert_eq!(events(&world), vec![CLICK, SMOKE], "{name}");
                assert!(summary(&mut world, P).is_empty(), "{name}");
                let cart = world
                    .context_ref()
                    .entities
                    .iter()
                    .find(|e| matches!(e.kind, crate::entity::EntityKind::Vehicle(_)))
                    .unwrap_or_else(|| panic!("{name}: a minecart"));
                assert_eq!(
                    cart.base.pos,
                    Vec3::new(0.5, 64.0 + height, -0.625),
                    "{name}"
                );
            } else {
                assert_eq!(events(&world), vec![CLICK, SMOKE, CLICK, SMOKE], "{name}");
                assert_eq!(spawned(&world).len(), 1, "{name}");
                assert!(summary(&mut world, P).is_empty(), "{name}");
            }
        }
    }

    #[test]
    fn entity_lookups_find_nothing() {
        let mut world = MemoryWorld::new();
        // Equippable items, chests and anything without a behaviour are dropped.
        for name in [
            "iron_helmet",
            "skeleton_skull",
            "saddle",
            "elytra",
            "chest",
            "stone",
        ] {
            dispenser(&mut world, "north", &[(0, stack(name, 1))]);
            clear_events(&mut world);
            fire(&mut world);
            assert_eq!(events(&world), vec![CLICK, SMOKE], "{name}");
            assert_eq!(spawned(&world).len(), 1, "{name}");
        }
        // Brushes, carved pumpkins and wither skeleton skulls fail and stay.
        for name in ["brush", "carved_pumpkin", "wither_skeleton_skull"] {
            dispenser(&mut world, "north", &[(0, stack(name, 1))]);
            clear_events(&mut world);
            fire(&mut world);
            assert_eq!(level_events(&world), vec![(FAIL, P, 0), (SMOKE, P, NORTH)]);
            assert!(spawned(&world).is_empty(), "{name}");
            assert_eq!(summary(&mut world, P), vec![(0, name.to_owned(), 1)]);
            assert!(state::is_air(world.state(BlockPos::new(0, 64, -1))));
        }
    }

    #[test]
    fn shears_harvest_a_full_beehive() {
        let mut world = MemoryWorld::new();
        let hive = BlockPos::new(0, 64, -1);
        world.put(hive, sw("beehive", &[("honey_level", "4")]));
        dispenser(&mut world, "north", &[(0, stack("shears", 1))]);
        fire(&mut world);
        assert_eq!(events(&world), vec![FAIL, SMOKE]);
        assert_eq!(slots(&mut world, P)[0].stack().unwrap().damage(), 0);
        world.put(hive, sw("beehive", &[("honey_level", "5")]));
        clear_events(&mut world);
        fire(&mut world);
        assert_eq!(sound_names(&world), vec!["minecraft:block.beehive.shear"]);
        let items = spawned(&world);
        assert_eq!(
            (
                items[0].item.as_str(),
                items[0].count,
                items[0].pickup_delay
            ),
            ("honeycomb", 3, 10)
        );
        assert_eq!(get_int(world.state(hive), "honey_level"), Some(0));
        assert_eq!(events(&world), vec![CLICK, SMOKE]);
        assert_eq!(slots(&mut world, P)[0].stack().unwrap().damage(), 1);
    }

    /// Shears and glass bottles on a full hive release its bees
    /// (`releaseBeesAndResetHoneyLevel` with `BEE_RELEASED`): the occupant leaves, the
    /// honey level resets, and the harvest still lands.
    #[test]
    fn dispenser_harvest_releases_the_bees() {
        fn bee_count(world: &MemoryWorld) -> usize {
            let bee = crate::entity::types::type_id("minecraft:bee").unwrap();
            world
                .context_ref()
                .entities
                .iter()
                .filter(|entity| entity.base.type_id == bee)
                .count()
        }

        for item in ["shears", "glass_bottle"] {
            let hive = BlockPos::new(0, 64, -1);
            let mut world = MemoryWorld::new();
            world.put(hive, sw("beehive", &[("honey_level", "5")]));
            let kind = plank_data::registry::static_registry("minecraft:block_entity_type")
                .and_then(|r| r.id_of("minecraft:beehive"))
                .unwrap();
            let mut be = plank_world::BlockEntity::new_at(kind, hive.x, hive.y, hive.z).unwrap();
            let mut data = plank_nbt::Compound::new();
            data.insert("id", plank_nbt::Tag::String("minecraft:bee".to_owned()));
            let live = crate::block_entity::beehive::BeehiveLive {
                stored: vec![crate::block_entity::beehive::Occupant {
                    entity_data: data,
                    ticks_in_hive: 0,
                    min_ticks_in_hive: 0,
                    exit_tick_counter: 0,
                }],
                ..crate::block_entity::beehive::BeehiveLive::default()
            };
            live.encode(&mut be.nbt);
            world.put_block_entity(hive, be);
            dispenser(&mut world, "north", &[(0, stack(item, 1))]);
            fire(&mut world);
            assert_eq!(bee_count(&world), 1, "{item}: the bee left the hive");
            assert_eq!(get_int(world.state(hive), "honey_level"), Some(0), "{item}");
            let stored = crate::block_entity::beehive::BeehiveLive::decode(
                &world.block_entity(hive).unwrap().nbt,
            )
            .stored;
            assert!(stored.is_empty(), "{item}: the hive is empty");
        }
    }

    /// The dispenser behaviours' game events (`DispenseItemBehavior` / the 26.4 chain
    /// behaviours): each posts its event at its vanilla position, and dispensed TNT posts
    /// `ENTITY_PLACE` at the target (never `PRIME_FUSE`, which is block priming's event).
    #[test]
    fn dispenser_posts_game_events() {
        fn posts(world: &mut MemoryWorld) -> Vec<(GameEvent, Vec3)> {
            world
                .take_game_events()
                .into_iter()
                .map(|post| (post.event, post.origin))
                .collect()
        }
        let front = BlockPos::new(0, 64, -1);
        let centre = |pos: BlockPos| {
            Vec3::new(
                f64::from(pos.x) + 0.5,
                f64::from(pos.y) + 0.5,
                f64::from(pos.z) + 0.5,
            )
        };

        // TNT item: ENTITY_PLACE at the target, the primed sound, no PRIME_FUSE.
        let mut world = MemoryWorld::new();
        world.listen(P, 16);
        dispenser(&mut world, "north", &[(0, stack("tnt", 1))]);
        world.take_game_events();
        fire(&mut world);
        assert_eq!(
            posts(&mut world),
            vec![(GameEvent::ENTITY_PLACE, centre(front))],
            "dispensed TNT"
        );

        // Spawn egg: ENTITY_PLACE at the dispenser.
        let mut world = MemoryWorld::new();
        world.listen(P, 16);
        dispenser(&mut world, "north", &[(0, stack("cow_spawn_egg", 1))]);
        world.take_game_events();
        fire(&mut world);
        assert_eq!(
            posts(&mut world),
            vec![(GameEvent::ENTITY_PLACE, centre(P))],
            "spawn egg"
        );

        // Glass bottle from water and from a full hive: FLUID_PICKUP at the dispenser.
        for setup in ["water", "beehive"] {
            let mut world = MemoryWorld::new();
            world.listen(P, 16);
            world.put(
                front,
                if setup == "water" {
                    sw("water", &[])
                } else {
                    sw("beehive", &[("honey_level", "5")])
                },
            );
            dispenser(&mut world, "north", &[(0, stack("glass_bottle", 1))]);
            world.take_game_events();
            fire(&mut world);
            assert_eq!(
                posts(&mut world),
                vec![(GameEvent::FLUID_PICKUP, centre(P))],
                "glass bottle from {setup}"
            );
        }

        // Water bottle to mud: FLUID_PLACE at the dispenser.
        let mut world = MemoryWorld::new();
        world.listen(P, 16);
        world.put(front, sw("dirt", &[]));
        dispenser(&mut world, "north", &[(0, water_bottle())]);
        world.take_game_events();
        fire(&mut world);
        assert_eq!(
            posts(&mut world),
            vec![(GameEvent::FLUID_PLACE, centre(P))],
            "bottle to mud"
        );

        // Empty bucket pickup: FLUID_PICKUP at the target.
        let mut world = MemoryWorld::new();
        world.listen(P, 16);
        world.put(front, sw("water", &[]));
        dispenser(&mut world, "north", &[(0, stack("bucket", 1))]);
        world.take_game_events();
        fire(&mut world);
        assert_eq!(
            posts(&mut world),
            vec![(GameEvent::FLUID_PICKUP, centre(front))],
            "bucket pickup"
        );

        // Respawn anchor charge: BLOCK_CHANGE at the target with the new state.
        let mut world = MemoryWorld::new();
        world.listen(P, 16);
        world.put(front, sw("respawn_anchor", &[("charges", "1")]));
        dispenser(&mut world, "north", &[(0, stack("glowstone", 1))]);
        world.take_game_events();
        fire(&mut world);
        let charged = posts(&mut world);
        assert_eq!(
            charged,
            vec![(GameEvent::BLOCK_CHANGE, centre(front))],
            "anchor charge"
        );

        // Shulker box placement: BLOCK_PLACE at the target.
        let mut world = MemoryWorld::new();
        world.listen(P, 16);
        dispenser(&mut world, "north", &[(0, stack("red_shulker_box", 1))]);
        world.take_game_events();
        fire(&mut world);
        assert_eq!(
            posts(&mut world),
            vec![(GameEvent::BLOCK_PLACE, centre(front))],
            "shulker place"
        );
    }

    /// 26.4 chains that run out (grow-plant, place-block, spawn-mob and ignite have no
    /// fallback): the failed click comes before the smoke and every item is kept.
    #[test]
    fn v26_4_exhausted_chains_fail_click_first() {
        use plank_data::GameVersion;
        use std::sync::Arc;

        plank_data::game_data::with_version(GameVersion::V26_4, || {
            let front = BlockPos::new(0, 64, -1);

            // Bone meal on stone: nothing grows.
            let mut world = MemoryWorld::new();
            world.put(front, sw("stone", &[]));
            dispenser(&mut world, "north", &[(0, stack("bone_meal", 2))]);
            fire(&mut world);
            assert_eq!(events(&world), vec![FAIL, SMOKE]);
            assert_eq!(summary(&mut world, P), vec![(0, "bone_meal".into(), 2)]);

            // A shulker box whose target is taken.
            let mut world = MemoryWorld::new();
            world.put(front, sw("stone", &[]));
            dispenser(&mut world, "north", &[(0, stack("red_shulker_box", 1))]);
            fire(&mut world);
            assert_eq!(events(&world), vec![FAIL, SMOKE]);
            assert_eq!(
                summary(&mut world, P),
                vec![(0, "red_shulker_box".into(), 1)]
            );

            // A spawn egg whose spawn is refused (the spawn hook cancels): no mob, the
            // egg is kept, and the failed click precedes the smoke.
            let mut world = MemoryWorld::new();
            let hooks = Arc::new(crate::hooks::recording::RecordingHooks::new());
            hooks.answer(
                crate::hooks::HookId::EntitySpawn,
                crate::hooks::recording::Answer::Cancel,
            );
            world.context().hooks = hooks;
            dispenser(&mut world, "north", &[(0, stack("cow_spawn_egg", 1))]);
            fire(&mut world);
            assert_eq!(events(&world), vec![FAIL, SMOKE]);
            assert_eq!(summary(&mut world, P), vec![(0, "cow_spawn_egg".into(), 1)]);
            assert!(world.context_ref().entities.is_empty(), "nothing spawned");
        });
    }

    /// A dispensed egg's components configure the mob (`DispenseItemBehavior` of spawn
    /// eggs passes the stack to `EntityType.spawn`).
    #[test]
    fn a_dispensed_spawn_egg_names_its_mob() {
        use plank_data::GameVersion;
        use plank_items::components::text::Text;
        use std::sync::Arc;

        for version in [GameVersion::V26_3, GameVersion::V26_4] {
            plank_data::game_data::with_version(version, || {
                let mut egg = stack("cow_spawn_egg", 1);
                egg.set(
                    ComponentType::CUSTOM_NAME,
                    ComponentValue::Text(Arc::new(Text::literal("Bella"))),
                );
                let mut world = MemoryWorld::new();
                dispenser(&mut world, "north", &[(0, egg)]);
                fire(&mut world);
                let names: Vec<_> = world
                    .context_ref()
                    .entities
                    .iter()
                    .map(|entity| entity.base.custom_name.clone())
                    .collect();
                assert_eq!(
                    names,
                    [Some(plank_nbt::Tag::String("Bella".into()))],
                    "{version:?}"
                );
            });
        }
    }

    /// Paper strips `Pos`, `Motion` and `sleeping_pos` from an egg's `entity_data` when no
    /// player holding `minecraft.nbt.place` used it; the eggs left in the slot lose them too.
    #[test]
    fn a_dispensed_egg_cannot_move_its_mob() {
        use plank_data::GameVersion;
        use plank_items::components::nbt::TypedData;
        use plank_items::registry::{EntityTypes, Ref};
        use plank_nbt::{Compound, Tag};
        use std::sync::Arc;

        for version in [GameVersion::V26_3, GameVersion::V26_4] {
            plank_data::game_data::with_version(version, || {
                let doubles =
                    |v: [f64; 3]| Tag::List(v.into_iter().map(Tag::Double).collect::<Vec<_>>());
                let data = Compound::new()
                    .with("Pos", doubles([1_000_000.0, 100.0, 0.0]))
                    .with("Motion", doubles([0.0, 5.0, 0.0]))
                    .with("sleeping_pos", Tag::IntArray(vec![1, 2, 3]))
                    .with("NoAI", true);
                let kind = Ref::from_name("minecraft:pig").unwrap();
                let mut egg = stack("pig_spawn_egg", 2);
                egg.set(
                    ComponentType::ENTITY_DATA,
                    ComponentValue::EntityData(Arc::new(TypedData::<EntityTypes>::new(kind, data))),
                );
                let mut world = MemoryWorld::new();
                dispenser(&mut world, "north", &[(0, egg)]);
                fire(&mut world);

                let pig = world.context_ref().entities.iter().next().expect("a pig");
                assert!(
                    pig.base.pos.x.abs() < 2.0,
                    "{version:?}: {:?}",
                    pig.base.pos
                );
                assert_eq!(pig.base.motion, Vec3::new(0.0, 0.0, 0.0), "{version:?}");
                let EntityKind::Mob(mob) = &pig.kind else {
                    panic!("a mob");
                };
                assert!(mob.mob.sleeping_pos.is_none(), "{version:?}");
                assert!(mob.mob.no_ai, "the rest of the data still applies");

                let left = slots(&mut world, P)[0].stack().unwrap().clone();
                let Some(ComponentValue::EntityData(left)) = left.get(ComponentType::ENTITY_DATA)
                else {
                    panic!("the egg keeps its entity data");
                };
                let keys: Vec<_> = left.tag.iter().map(|(key, _)| key).collect();
                assert_eq!(keys, ["NoAI"], "{version:?}");
            });
        }
    }

    /// 26.3's stale optional-behaviour flags (Paper keeps the quirk): a failed brush
    /// turns the shared brush instance's success off for good, so later successful
    /// brushes still play the failed click; a refused TNT does the same to sulfur-eaten
    /// TNT until a primed spawn turns it back on.
    #[test]
    fn v26_3_stale_optional_success_flags() {
        // Brush: fail once (no armadillo), then brush the armadillo that arrives.
        let mut world = MemoryWorld::new();
        dispenser(&mut world, "north", &[(0, stack("brush", 1))]);
        fire(&mut world);
        assert_eq!(events(&world), vec![FAIL, SMOKE]);
        world.add_mob("minecraft:armadillo", Vec3::new(0.5, 64.0, -0.5));
        clear_events(&mut world);
        fire(&mut world);
        assert_eq!(
            events(&world),
            vec![FAIL, SMOKE],
            "the successful brush still plays the failed click"
        );
        assert_eq!(
            slots(&mut world, P)[0].stack().unwrap().damage(),
            16,
            "the brush still wore its 16"
        );

        // TNT: refused while `tnt_explodes` is off, then eaten by a sulfur cube.
        let mut world = MemoryWorld::new();
        world.context().rules.tnt_explodes = false;
        dispenser(&mut world, "north", &[(0, stack("tnt", 2))]);
        fire(&mut world);
        assert_eq!(events(&world), vec![FAIL, SMOKE]);
        world.context().rules.tnt_explodes = true;
        world.add_mob("minecraft:sulfur_cube", Vec3::new(0.5, 64.0, -0.5));
        clear_events(&mut world);
        fire(&mut world);
        assert_eq!(
            events(&world),
            vec![FAIL, SMOKE],
            "the cube-eaten TNT still plays the failed click"
        );
        assert_eq!(
            summary(&mut world, P),
            vec![(0, "tnt".into(), 1)],
            "one TNT was eaten"
        );
    }

    /// 26.4 honeycomb on copper: the block transformer posts `BLOCK_CHANGE` with the waxed
    /// state (26.3's honeycomb behaviour posts none).
    #[test]
    fn honeycomb_26_4_posts_block_change() {
        use plank_data::GameVersion;

        let front = BlockPos::new(0, 64, -1);
        plank_data::game_data::with_version(GameVersion::V26_4, || {
            let mut world = MemoryWorld::new();
            world.listen(P, 16);
            world.put(front, sw("copper_block", &[]));
            dispenser(&mut world, "north", &[(0, stack("honeycomb", 1))]);
            world.take_game_events();
            fire(&mut world);
            let posts = world.take_game_events();
            assert_eq!(posts.len(), 1, "one post: {posts:?}");
            assert_eq!(posts[0].event, GameEvent::BLOCK_CHANGE);
            assert_eq!(
                posts[0].context.affected_state,
                Some(world.state(front)),
                "with the waxed state"
            );
        });
        // 26.3: waxing posts no game event.
        let mut world = MemoryWorld::new();
        world.listen(P, 16);
        world.put(front, sw("copper_block", &[]));
        dispenser(&mut world, "north", &[(0, stack("honeycomb", 1))]);
        world.take_game_events();
        fire(&mut world);
        assert!(world.take_game_events().is_empty(), "26.3 posts none");
    }

    /// Charging an anchor posts `BLOCK_CHANGE` with the new state, filling a bucket posts
    /// `FLUID_PICKUP` at the block.
    #[test]
    fn anchor_charge_and_bucket_fill_post_in_26_4() {
        use plank_data::GameVersion;

        let front = BlockPos::new(0, 64, -1);
        plank_data::game_data::with_version(GameVersion::V26_4, || {
            let mut world = MemoryWorld::new();
            world.listen(P, 16);
            world.put(front, sw("respawn_anchor", &[("charges", "0")]));
            dispenser(&mut world, "north", &[(0, stack("glowstone", 1))]);
            world.take_game_events();
            fire(&mut world);
            let posts = world.take_game_events();
            assert_eq!(posts.len(), 1, "one post: {posts:?}");
            assert_eq!(posts[0].event, GameEvent::BLOCK_CHANGE);
            assert_eq!(get_int(world.state(front), "charges"), Some(1));
            assert_eq!(posts[0].context.affected_state, Some(world.state(front)));

            let mut world = MemoryWorld::new();
            world.listen(P, 16);
            world.put(front, sw("water", &[]));
            dispenser(&mut world, "north", &[(0, stack("bucket", 1))]);
            world.take_game_events();
            fire(&mut world);
            let posts: Vec<_> = world
                .take_game_events()
                .into_iter()
                .filter(|post| post.event == GameEvent::FLUID_PICKUP)
                .collect();
            assert_eq!(posts.len(), 1, "one pickup: {posts:?}");
            assert_eq!(posts[0].origin, block_center(front));
            assert_eq!(posts[0].context, GameEventContext::default());
        });
    }

    /// An empty dropper posts `BLOCK_ACTIVATE` in 26.4 (it inherits the dispenser's
    /// `dispenseFrom`); in 26.3 its own `dispenseFrom` posts none.
    #[test]
    fn empty_dropper_block_activate_by_version() {
        use plank_data::GameVersion;

        plank_data::game_data::with_version(GameVersion::V26_4, || {
            let mut world = MemoryWorld::new();
            world.listen(P, 16);
            dropper(&mut world, "north", &[]);
            world.take_game_events();
            fire(&mut world);
            let posts = world.take_game_events();
            assert_eq!(posts.len(), 1, "26.4: {posts:?}");
            assert_eq!(posts[0].event, GameEvent::BLOCK_ACTIVATE);
        });
        let mut world = MemoryWorld::new();
        world.listen(P, 16);
        dropper(&mut world, "north", &[]);
        world.take_game_events();
        fire(&mut world);
        assert!(world.take_game_events().is_empty(), "26.3 posts none");
    }

    #[test]
    fn glass_bottles_fill_from_water_and_full_hives() {
        let mut world = MemoryWorld::new();
        let front = BlockPos::new(0, 64, -1);
        // Nothing to fill from: the bottle is dropped with the failed click.
        dispenser(&mut world, "north", &[(0, stack("glass_bottle", 2))]);
        fire(&mut world);
        assert_eq!(events(&world), vec![FAIL, SMOKE]);
        assert_eq!(spawned(&world)[0].item, "glass_bottle");
        // Water: the water bottle goes into the first empty slot.
        world.put(front, sw("water", &[]));
        dispenser(&mut world, "north", &[(0, stack("glass_bottle", 2))]);
        clear_events(&mut world);
        fire(&mut world);
        assert_eq!(events(&world), vec![CLICK, SMOKE]);
        let filled = slots(&mut world, P);
        assert_eq!(filled[0].stack().unwrap().count(), 1);
        assert!(is_water_bottle(filled[1].stack().unwrap()));
        // A full beehive gives a honey bottle and loses its honey.
        world.put(front, sw("bee_nest", &[("honey_level", "5")]));
        dispenser(&mut world, "north", &[(0, stack("glass_bottle", 1))]);
        clear_events(&mut world);
        fire(&mut world);
        assert_eq!(summary(&mut world, P), vec![(0, "honey_bottle".into(), 1)]);
        assert_eq!(get_int(world.state(front), "honey_level"), Some(0));
    }

    #[test]
    fn remainder_that_does_not_fit_is_dropped() {
        let mut world = MemoryWorld::new();
        let front = BlockPos::new(0, 64, -1);
        world.put(front, sw("water", &[]));
        let mut full: Vec<(i8, ItemStack)> = vec![(0, stack("glass_bottle", 5))];
        full.extend((1..9).map(|i| (i, stack("stone", 64))));
        dispenser(&mut world, "north", &full);
        let state = world.state(P);
        let mut source = Source::open(&mut world, state, P).unwrap();
        let result = dispense(
            &mut world,
            &mut source,
            0,
            stack("glass_bottle", 5),
            Behaviour::GlassBottle,
        );
        assert_eq!(result.count(), 4);
        assert_eq!(events(&world), vec![CLICK, SMOKE, CLICK, SMOKE]);
        assert_eq!(spawned(&world)[0].item, "potion");
    }

    #[test]
    fn glowstone_charges_respawn_anchors() {
        let mut world = MemoryWorld::new();
        let front = BlockPos::new(0, 64, -1);
        world.put(front, sw("respawn_anchor", &[("charges", "3")]));
        dispenser(&mut world, "north", &[(0, stack("glowstone", 2))]);
        fire(&mut world);
        assert_eq!(get_int(world.state(front), "charges"), Some(4));
        assert_eq!(
            sound_names(&world),
            vec!["minecraft:block.respawn_anchor.charge"]
        );
        assert_eq!(events(&world), vec![CLICK, SMOKE]);
        clear_events(&mut world);
        fire(&mut world);
        assert_eq!(events(&world), vec![FAIL, SMOKE]);
        assert_eq!(summary(&mut world, P), vec![(0, "glowstone".into(), 1)]);
        // Anything else: dropped.
        world.put(front, 0);
        clear_events(&mut world);
        fire(&mut world);
        assert_eq!(events(&world), vec![CLICK, SMOKE]);
        assert_eq!(spawned(&world)[0].item, "glowstone");
    }

    /// 26.4's honeycomb dispenser behaviour is the data transformer: waxing one half of a
    /// copper chest sends the wax particle at the connected half too (26.3's behaviour
    /// waxes by name with the particle only at the target).
    #[test]
    fn honeycomb_waxes_a_copper_chest_pair_in_26_4() {
        use plank_data::{GameVersion, game_data};

        let run = |version: GameVersion| {
            game_data::with_version(version, || {
                let mut world = MemoryWorld::new();
                let front = BlockPos::new(0, 64, -1);
                let right = BlockPos::new(1, 64, -1);
                world.put(
                    front,
                    sw("copper_chest", &[("type", "left"), ("facing", "north")]),
                );
                world.put(
                    right,
                    sw("copper_chest", &[("type", "right"), ("facing", "north")]),
                );
                dispenser(&mut world, "north", &[(0, stack("honeycomb", 2))]);
                fire(&mut world);
                let names = |pos: BlockPos| state::name(world.state(pos)).to_owned();
                let wax_events: Vec<BlockPos> = level_events(&world)
                    .into_iter()
                    .filter(|(event, _, _)| *event == 3003)
                    .map(|(_, pos, _)| pos)
                    .collect();
                (
                    names(front),
                    names(right),
                    wax_events,
                    summary(&mut world, P),
                )
            })
        };
        assert_eq!(
            run(GameVersion::V26_3),
            (
                "minecraft:waxed_copper_chest".to_owned(),
                "minecraft:waxed_copper_chest".to_owned(),
                vec![BlockPos::new(0, 64, -1)],
                vec![(0, "honeycomb".to_owned(), 1)]
            ),
            "26.3"
        );
        assert_eq!(
            run(GameVersion::V26_4),
            (
                "minecraft:waxed_copper_chest".to_owned(),
                "minecraft:waxed_copper_chest".to_owned(),
                vec![BlockPos::new(0, 64, -1), BlockPos::new(1, 64, -1)],
                vec![(0, "honeycomb".to_owned(), 1)]
            ),
            "26.4"
        );
    }

    #[test]
    fn honeycomb_waxes_copper() {
        use crate::blocks::families::tier2_tools::waxed_state;

        let mut world = MemoryWorld::new();
        let front = BlockPos::new(0, 64, -1);
        world.put(
            front,
            sw(
                "exposed_cut_copper_stairs",
                &[("facing", "east"), ("half", "top")],
            ),
        );
        dispenser(&mut world, "north", &[(0, stack("honeycomb", 2))]);
        fire(&mut world);
        let waxed_stairs = world.state(front);
        assert_eq!(
            state::name(waxed_stairs),
            "minecraft:waxed_exposed_cut_copper_stairs"
        );
        assert_eq!(state::get(waxed_stairs, "facing"), Some("east"));
        assert_eq!(state::get(waxed_stairs, "half"), Some("top"));
        assert_eq!(
            level_events(&world),
            vec![(WAX_ON, front, 0), (CLICK, P, 0), (SMOKE, P, NORTH)]
        );
        assert_eq!(sound_names(&world), vec!["minecraft:item.honeycomb.wax_on"]);
        // Already waxed: dropped.
        clear_events(&mut world);
        fire(&mut world);
        assert_eq!(events(&world), vec![CLICK, SMOKE]);
        assert_eq!(spawned(&world)[0].item, "honeycomb");
        // Every waxed block has its unwaxed copper form.
        for block in plank_data::blocks::BLOCKS {
            if let Some(name) = block.name.strip_prefix("minecraft:waxed_") {
                let unwaxed = state::default_of(&format!("minecraft:{name}")).unwrap();
                assert!(
                    name.contains("copper") || name.contains("lightning_rod"),
                    "{name}"
                );
                assert_eq!(waxed_state(unwaxed).map(state::name), Some(block.name));
            }
        }
        assert_eq!(waxed_state(sw("stone", &[])), None);
    }

    #[test]
    fn water_bottles_make_mud() {
        let mut world = MemoryWorld::new();
        let front = BlockPos::new(0, 64, -1);
        world.put(front, sw("dirt", &[]));
        dispenser(&mut world, "north", &[(0, water_bottle())]);
        fire(&mut world);
        assert_eq!(state::name(world.state(front)), "minecraft:mud");
        assert_eq!(sound_names(&world), vec!["minecraft:item.bottle.empty"]);
        assert_eq!(summary(&mut world, P), vec![(0, "glass_bottle".into(), 1)]);
        assert_eq!(events(&world), vec![CLICK, SMOKE]);
        // A plain potion (no contents) is dropped: a nested default dispense.
        world.put(front, sw("dirt", &[]));
        dispenser(&mut world, "north", &[(0, stack("potion", 1))]);
        clear_events(&mut world);
        fire(&mut world);
        assert_eq!(events(&world), vec![CLICK, SMOKE, CLICK, SMOKE]);
        assert_eq!(state::name(world.state(front)), "minecraft:dirt");
    }

    #[test]
    fn buckets() {
        let mut world = MemoryWorld::new();
        let front = BlockPos::new(0, 64, -1);
        // A filled bucket that cannot pour (stone in front) is dropped: nested dispense.
        world.put(front, sw("stone", &[]));
        dispenser(&mut world, "north", &[(0, stack("water_bucket", 1))]);
        fire(&mut world);
        assert_eq!(events(&world), vec![CLICK, SMOKE, CLICK, SMOKE]);
        assert_eq!(spawned(&world)[0].item, "water_bucket");
        // The empty bucket picks up powder snow (level event 2001, no sound).
        let snow = sw("powder_snow", &[]);
        world.put(front, snow);
        dispenser(&mut world, "north", &[(0, stack("bucket", 1))]);
        clear_events(&mut world);
        fire(&mut world);
        assert!(state::is_air(world.state(front)));
        assert_eq!(
            level_events(&world),
            vec![
                (BREAK, front, i32::from(snow)),
                (CLICK, P, 0),
                (SMOKE, P, NORTH)
            ]
        );
        assert!(sound_names(&world).is_empty());
        assert_eq!(
            summary(&mut world, P),
            vec![(0, "powder_snow_bucket".into(), 1)]
        );
        // Nothing to pick up: the bucket is dropped.
        world.put(front, sw("stone", &[]));
        dispenser(&mut world, "north", &[(0, stack("bucket", 2))]);
        clear_events(&mut world);
        fire(&mut world);
        assert_eq!(events(&world), vec![CLICK, SMOKE]);
        assert_eq!(spawned(&world)[0].item, "bucket");
        assert_eq!(summary(&mut world, P), vec![(0, "bucket".into(), 1)]);
    }

    #[test]
    fn shulker_boxes_are_placed() {
        let mut world = MemoryWorld::new();
        let front = BlockPos::new(0, 64, -1);
        dispenser(&mut world, "north", &[(0, stack("red_shulker_box", 2))]);
        fire(&mut world);
        // Air below the target: facing the dispenser's facing.
        let placed = world.state(front);
        assert_eq!(state::name(placed), "minecraft:red_shulker_box");
        assert_eq!(state::get(placed, "facing"), Some("north"));
        assert!(world.block_entity(front).is_some());
        assert_eq!(sound_names(&world), vec!["minecraft:block.stone.place"]);
        assert_eq!(events(&world), vec![CLICK, SMOKE]);
        assert_eq!(
            summary(&mut world, P),
            vec![(0, "red_shulker_box".into(), 1)]
        );
        // The target is taken: the failed click, the box stays.
        clear_events(&mut world);
        fire(&mut world);
        assert_eq!(events(&world), vec![FAIL, SMOKE]);
        assert_eq!(
            summary(&mut world, P),
            vec![(0, "red_shulker_box".into(), 1)]
        );
        // A block below the target: facing up.
        world.take_block_entity(front);
        world.put(front, 0);
        world.put(BlockPos::new(0, 63, -1), sw("stone", &[]));
        clear_events(&mut world);
        fire(&mut world);
        assert_eq!(state::get(world.state(front), "facing"), Some("up"));
        assert!(summary(&mut world, P).is_empty());
    }

    #[test]
    fn dropper_inserts_into_m9_containers() {
        let mut world = MemoryWorld::new();
        let front = BlockPos::new(1, 64, 0);
        for (state, entity) in [
            (sw("chest", &[]), "chest"),
            (sw("trapped_chest", &[]), "trapped_chest"),
            (sw("copper_chest", &[]), "chest"),
            (sw("barrel", &[]), "barrel"),
            (sw("shulker_box", &[]), "shulker_box"),
            (sw("dispenser", &[]), "dispenser"),
            (sw("dropper", &[]), "dropper"),
            (sw("hopper", &[]), "hopper"),
            (sw("crafter", &[]), "crafter"),
        ] {
            container(&mut world, front, state, entity, &[]);
            dropper(&mut world, "east", &[(2, stack("dirt", 3))]);
            clear_events(&mut world);
            fire(&mut world);
            fire(&mut world);
            // Silent: no click, no smoke.
            assert!(level_events(&world).is_empty(), "{entity}");
            assert_eq!(summary(&mut world, P), vec![(2, "dirt".into(), 1)]);
            let expected = if entity == "crafter" {
                // The crafter balances: the second item goes to the next empty slot.
                vec![(0, "dirt".into(), 1), (1, "dirt".into(), 1)]
            } else {
                vec![(0, "dirt".into(), 2)]
            };
            assert_eq!(summary(&mut world, front), expected, "{entity}");
            // Written through.
            assert_eq!(
                world
                    .block_entity(front)
                    .unwrap()
                    .nbt
                    .list("Items")
                    .map(<[_]>::len),
                Some(expected.len()),
                "{entity}"
            );
        }
        // A full container keeps the item in the dropper, silently.
        let full: Vec<(i8, ItemStack)> = (0..5).map(|i| (i, stack("stone", 64))).collect();
        container(&mut world, front, sw("hopper", &[]), "hopper", &full);
        dropper(&mut world, "east", &[(0, stack("dirt", 1))]);
        clear_events(&mut world);
        fire(&mut world);
        assert!(world.context_ref().events.events().is_empty());
        assert_eq!(summary(&mut world, P), vec![(0, "dirt".into(), 1)]);
        // A shulker box refuses a shulker box from a dropper.
        container(
            &mut world,
            front,
            sw("shulker_box", &[]),
            "shulker_box",
            &[],
        );
        dropper(&mut world, "east", &[(0, stack("blue_shulker_box", 1))]);
        fire(&mut world);
        assert!(summary(&mut world, front).is_empty());
        assert_eq!(summary(&mut world, P).len(), 1);
    }

    /// Furnaces and composters are receivers since M9b (D25): a dropper inserts into them (or
    /// keeps the item when the face refuses it) without a level event, as Paper does; only
    /// where no container is in front does it drop.
    #[test]
    fn receivers_take_or_keep_the_item_else_drop() {
        let mut world = MemoryWorld::new();
        let front = BlockPos::new(1, 64, 0);
        // The furnace's side is its fuel slot: coal goes in.
        container(&mut world, front, sw("furnace", &[]), "furnace", &[]);
        dropper(&mut world, "east", &[(0, stack("coal", 1))]);
        clear_events(&mut world);
        fire(&mut world);
        assert!(level_events(&world).is_empty());
        assert!(spawned(&world).is_empty());
        assert!(summary(&mut world, P).is_empty());
        assert_eq!(summary(&mut world, front), vec![(1, "coal".into(), 1)]);
        // A water bucket is no fuel: refused, kept, nothing dropped and nothing sent.
        container(&mut world, front, sw("furnace", &[]), "furnace", &[]);
        dropper(&mut world, "east", &[(0, stack("water_bucket", 1))]);
        clear_events(&mut world);
        fire(&mut world);
        assert!(level_events(&world).is_empty());
        assert!(spawned(&world).is_empty());
        assert_eq!(summary(&mut world, P), vec![(0, "water_bucket".into(), 1)]);
        assert!(summary(&mut world, front).is_empty());
        // A composter takes items through its top only: from the side it keeps them too.
        world.take_block_entity(front);
        world.put(front, sw("composter", &[]));
        dropper(&mut world, "east", &[(0, stack("wheat_seeds", 1))]);
        clear_events(&mut world);
        fire(&mut world);
        assert!(level_events(&world).is_empty());
        assert!(spawned(&world).is_empty());
        assert_eq!(summary(&mut world, P), vec![(0, "wheat_seeds".into(), 1)]);
        assert_eq!(world.state(front), sw("composter", &[]));
        // No container: the default behaviour drops it, never a dispenser's (a water bucket).
        world.put(front, 0);
        dropper(&mut world, "east", &[(0, stack("water_bucket", 1))]);
        clear_events(&mut world);
        fire(&mut world);
        assert_eq!(level_events(&world), vec![(CLICK, P, 0), (SMOKE, P, EAST)]);
        assert_eq!(spawned(&world)[0].item, "water_bucket");
        assert!(summary(&mut world, P).is_empty());
    }

    /// M11d RD: the saddle row equips the first saddleable entity in front, with a guaranteed
    /// drop and persistence; with none it drops the saddle.
    #[test]
    fn m11d_rd_dispenser_equips_a_saddle() {
        use crate::entity::EntityKind;
        use plank_items::components::equippable::EquipmentSlot;

        let mut world = MemoryWorld::new();
        dispenser(&mut world, "north", &[(0, stack("saddle", 2))]);
        let pig = world.add_mob("minecraft:pig", Vec3::new(0.5, 64.0, -0.5));
        fire(&mut world);
        assert_eq!(events(&world), vec![CLICK, SMOKE]);
        assert_eq!(summary(&mut world, P), vec![(0, "saddle".into(), 1)]);
        let EntityKind::Mob(mob) = &world.context_ref().entities.get(pig).unwrap().kind else {
            panic!("a mob");
        };
        assert!(crate::entity::mob::saddle::is_saddled(mob));
        assert!(mob.mob.persistence_required);
        assert_eq!(mob.mob.drop_chances.get(EquipmentSlot::Saddle), 2.0);
        // The entity is already saddled: the next saddle is dropped.
        clear_events(&mut world);
        fire(&mut world);
        assert_eq!(spawned(&world).len(), 1);
        assert_eq!(spawned(&world)[0].item, "saddle");
        // No entity in front: dropped.
        let mut world = MemoryWorld::new();
        dispenser(&mut world, "north", &[(0, stack("saddle", 1))]);
        fire(&mut world);
        assert_eq!(spawned(&world).len(), 1);
        assert_eq!(spawned(&world)[0].item, "saddle");
    }

    /// M11d HG: the harness row equips a happy ghast in front (a guaranteed drop and
    /// persistence), a second harness drops, and a baby or an absent ghast drops it.
    #[test]
    fn m11d_hg_dispenser_equips_a_harness() {
        use crate::entity::EntityKind;
        use crate::entity::mob::kinds::happy_ghast::{self, set_baby};
        use plank_items::components::equippable::EquipmentSlot;

        let mut world = MemoryWorld::new();
        dispenser(&mut world, "north", &[(0, stack("white_harness", 2))]);
        let ghast = world.add_mob("minecraft:happy_ghast", Vec3::new(0.5, 64.0, -0.5));
        fire(&mut world);
        assert_eq!(events(&world), vec![CLICK, SMOKE]);
        assert_eq!(summary(&mut world, P), vec![(0, "white_harness".into(), 1)]);
        let EntityKind::Mob(mob) = &world.context_ref().entities.get(ghast).unwrap().kind else {
            panic!("a mob");
        };
        assert_eq!(
            mob.mob.equipment.get(EquipmentSlot::Body).item().name(),
            "minecraft:white_harness"
        );
        assert!(mob.mob.persistence_required);
        assert_eq!(mob.mob.drop_chances.get(EquipmentSlot::Body), 2.0);
        // The body slot is taken: the next harness is dropped.
        clear_events(&mut world);
        fire(&mut world);
        assert_eq!(spawned(&world).len(), 1);
        assert_eq!(spawned(&world)[0].item, "white_harness");
        // A baby cannot wear it.
        let mut world = MemoryWorld::new();
        dispenser(&mut world, "north", &[(0, stack("white_harness", 1))]);
        let baby = world.add_mob("minecraft:happy_ghast", Vec3::new(0.5, 64.0, -0.5));
        if let Some(entity) = world.context().entities.get_mut(baby) {
            set_baby(entity);
        }
        fire(&mut world);
        assert_eq!(spawned(&world).len(), 1);
        assert_eq!(spawned(&world)[0].item, "white_harness");
        assert!(!happy_ghast::can_use_body_slot({
            let EntityKind::Mob(mob) = &world.context_ref().entities.get(baby).unwrap().kind else {
                panic!("a mob")
            };
            mob
        }));
    }

    /// B103 item 1 (26.3): `EquipmentDispenseItemBehavior` equips the first entity in
    /// front that can take the stack (`Mob.canEquipWithDispenser`): a loot-picking zombie
    /// takes a helmet (a guaranteed drop and persistence follow), a wolf takes its armour
    /// only when it may pick up loot, a horse takes body armour only when tamed, a player
    /// takes armour and a shield into the free slot (queued for the application), and an
    /// armor stand takes the helmet; otherwise the item is dropped.
    #[test]
    #[allow(clippy::too_many_lines, reason = "one assertion block per target kind")]
    fn dispenser_equips_general_equipment() {
        use crate::entity::EntityKind;
        use plank_items::components::equippable::EquipmentSlot;

        fn set_loot(world: &mut MemoryWorld, id: i32, value: bool) {
            if let Some(entity) = world.context().entities.get_mut(id)
                && let EntityKind::Mob(mob) = &mut entity.kind
            {
                mob.mob.can_pick_up_loot = value;
            }
        }
        fn mob_of(world: &MemoryWorld, id: i32) -> &crate::entity::mob::Mob {
            let EntityKind::Mob(mob) = &world.context_ref().entities.get(id).unwrap().kind else {
                panic!("a mob");
            };
            mob
        }

        // A zombie that may pick up loot takes the helmet; with the head taken the next
        // helmet is dropped.
        let mut world = MemoryWorld::new();
        dispenser(&mut world, "north", &[(0, stack("iron_helmet", 2))]);
        let zombie = world.add_mob("minecraft:zombie", Vec3::new(0.5, 64.0, -0.5));
        set_loot(&mut world, zombie, true);
        fire(&mut world);
        assert_eq!(events(&world), vec![CLICK, SMOKE]);
        assert_eq!(summary(&mut world, P), vec![(0, "iron_helmet".into(), 1)]);
        assert!(spawned(&world).is_empty());
        let mob = mob_of(&world, zombie);
        assert_eq!(
            mob.mob.equipment.get(EquipmentSlot::Head).item().name(),
            "minecraft:iron_helmet"
        );
        assert_eq!(mob.mob.drop_chances.get(EquipmentSlot::Head), 2.0);
        assert!(mob.mob.persistence_required);
        clear_events(&mut world);
        fire(&mut world);
        assert_eq!(spawned(&world).len(), 1);
        assert_eq!(spawned(&world)[0].item, "iron_helmet");

        // The same zombie without loot picking: the helmet is dropped.
        let mut world = MemoryWorld::new();
        dispenser(&mut world, "north", &[(0, stack("iron_helmet", 1))]);
        let zombie = world.add_mob("minecraft:zombie", Vec3::new(0.5, 64.0, -0.5));
        set_loot(&mut world, zombie, false);
        fire(&mut world);
        assert_eq!(spawned(&world).len(), 1);
        assert!(
            mob_of(&world, zombie)
                .mob
                .equipment
                .get(EquipmentSlot::Head)
                .is_empty()
        );

        // Wolf armour: the wolf's body slot, only with loot picking allowed.
        let mut world = MemoryWorld::new();
        dispenser(&mut world, "north", &[(0, stack("wolf_armor", 1))]);
        let wolf = world.add_mob("minecraft:wolf", Vec3::new(0.5, 64.0, -0.5));
        fire(&mut world);
        assert_eq!(spawned(&world).len(), 1, "a wolf that may not pick up loot");
        dispenser(&mut world, "north", &[(0, stack("wolf_armor", 1))]);
        clear_events(&mut world);
        set_loot(&mut world, wolf, true);
        fire(&mut world);
        assert_eq!(
            mob_of(&world, wolf)
                .mob
                .equipment
                .get(EquipmentSlot::Body)
                .item()
                .name(),
            "minecraft:wolf_armor"
        );
        assert!(summary(&mut world, P).is_empty());

        // Horse armour: only a tamed horse.
        let mut world = MemoryWorld::new();
        dispenser(&mut world, "north", &[(0, stack("iron_horse_armor", 1))]);
        let horse = world.add_mob("minecraft:horse", Vec3::new(0.5, 64.0, -0.5));
        fire(&mut world);
        assert_eq!(spawned(&world).len(), 1, "an untamed horse");
        dispenser(&mut world, "north", &[(0, stack("iron_horse_armor", 1))]);
        clear_events(&mut world);
        if let Some(entity) = world.context().entities.get_mut(horse)
            && let EntityKind::Mob(mob) = &mut entity.kind
        {
            crate::entity::mob::kinds::abstract_horse::with_horse_mut(mob, |data| {
                data.set_tamed(true);
            });
        }
        fire(&mut world);
        assert_eq!(
            mob_of(&world, horse)
                .mob
                .equipment
                .get(EquipmentSlot::Body)
                .item()
                .name(),
            "minecraft:iron_horse_armor"
        );

        // A player: chestplate into the chest slot and shield into the off hand, queued
        // for the application; a spectator and an occupied slot are dropped instead.
        let mut world = MemoryWorld::new();
        dispenser(
            &mut world,
            "north",
            &[(0, stack("iron_chestplate", 1)), (1, stack("shield", 1))],
        );
        world.add_player(crate::world::PlayerFacts::standing(
            5,
            Vec3::new(0.5, 64.0, -0.5),
        ));
        fire(&mut world);
        fire(&mut world);
        assert!(spawned(&world).is_empty());
        let updates = &world.context_ref().player_equipment_updates;
        assert_eq!(updates.len(), 2);
        let slots: Vec<EquipmentSlot> = updates.iter().map(|update| update.slot).collect();
        assert!(slots.contains(&EquipmentSlot::Chest), "{slots:?}");
        assert!(slots.contains(&EquipmentSlot::Offhand), "{slots:?}");
        assert_eq!(updates[0].player, 5);
        assert_eq!(updates[0].stack.count(), 1);
        assert!(summary(&mut world, P).is_empty());

        let mut world = MemoryWorld::new();
        dispenser(&mut world, "north", &[(0, stack("iron_chestplate", 1))]);
        let mut facts = crate::world::PlayerFacts::standing(5, Vec3::new(0.5, 64.0, -0.5));
        facts.spectator = true;
        world.add_player(facts);
        fire(&mut world);
        assert_eq!(spawned(&world).len(), 1, "a spectator");
        assert!(world.context_ref().player_equipment_updates.is_empty());

        let mut world = MemoryWorld::new();
        dispenser(&mut world, "north", &[(0, stack("iron_chestplate", 1))]);
        let mut facts = crate::world::PlayerFacts::standing(6, Vec3::new(0.5, 64.0, -0.5));
        facts.armor[2] = ItemId::from_name("minecraft:diamond_chestplate").unwrap();
        world.add_player(facts);
        fire(&mut world);
        assert_eq!(spawned(&world).len(), 1, "the chest slot is taken");
        assert!(world.context_ref().player_equipment_updates.is_empty());

        // An armor stand in front takes the helmet (the stand behaviour's slot rules).
        let mut world = MemoryWorld::new();
        dispenser(&mut world, "north", &[(0, stack("armor_stand", 1))]);
        fire(&mut world);
        dispenser(&mut world, "north", &[(0, stack("iron_helmet", 1))]);
        clear_events(&mut world);
        fire(&mut world);
        assert_eq!(events(&world), vec![CLICK, SMOKE]);
        assert!(spawned(&world).is_empty());
        assert!(summary(&mut world, P).is_empty());
        let stand = world
            .context_ref()
            .entities
            .iter()
            .find(|entity| matches!(entity.kind, EntityKind::Static(_)))
            .expect("the stand");
        let EntityKind::Static(stored) = &stand.kind else {
            panic!("a stand");
        };
        assert_eq!(
            crate::entity::static_entity::armor_stand::item_in(stored, EquipmentSlot::Head)
                .item()
                .name(),
            "minecraft:iron_helmet"
        );

        // A baby pig cannot take a saddle (its saddle slot is adult-only).
        let mut world = MemoryWorld::new();
        dispenser(&mut world, "north", &[(0, stack("saddle", 1))]);
        let pig = world.add_mob("minecraft:pig", Vec3::new(0.5, 64.0, -0.5));
        if let Some(entity) = world.context().entities.get_mut(pig)
            && let EntityKind::Mob(mob) = &mut entity.kind
        {
            mob.mob.ageable = Some(crate::entity::mob::state::AgeableState {
                age: -1,
                ..Default::default()
            });
        }
        fire(&mut world);
        assert_eq!(spawned(&world).len(), 1, "a baby pig");
        assert!(!crate::entity::mob::saddle::is_saddled(mob_of(&world, pig)));
    }

    /// B103 item 1 (26.4): the equipment chain equips the same way (the nautilus armour
    /// onto a tamed nautilus included), with the smoke before the click.
    #[test]
    fn dispenser_equips_general_equipment_26_4() {
        use crate::entity::EntityKind;
        use plank_data::GameVersion;
        use plank_items::components::equippable::EquipmentSlot;

        plank_data::game_data::with_version(GameVersion::V26_4, || {
            let mut world = MemoryWorld::new();
            dispenser(&mut world, "north", &[(0, stack("iron_nautilus_armor", 1))]);
            let nautilus = world.add_mob("minecraft:nautilus", Vec3::new(0.5, 64.0, -0.5));
            if let Some(entity) = world.context().entities.get_mut(nautilus)
                && let EntityKind::Mob(mob) = &mut entity.kind
                && let Some(base) = mob.species.nautilus_base_mut()
            {
                base.tame.tame = true;
            }
            fire(&mut world);
            assert_eq!(events(&world), vec![SMOKE, CLICK]);
            assert!(spawned(&world).is_empty());
            let EntityKind::Mob(mob) = &world.context_ref().entities.get(nautilus).unwrap().kind
            else {
                panic!("a mob");
            };
            assert_eq!(
                mob.mob.equipment.get(EquipmentSlot::Body).item().name(),
                "minecraft:iron_nautilus_armor"
            );
            assert_eq!(mob.mob.drop_chances.get(EquipmentSlot::Body), 2.0);
            assert!(mob.mob.persistence_required);
        });
    }

    /// The inline form of the equipment chain (equip, then drop) routes to the equipment
    /// behaviour in 26.4 exactly like the `minecraft:equipment` reference does.
    #[test]
    fn dispenser_equips_with_an_inline_equipment_chain_26_4() {
        use crate::entity::EntityKind;
        use plank_data::GameVersion;
        use plank_items::components::equippable::EquipmentSlot;
        use std::sync::Arc;

        plank_data::game_data::with_version(GameVersion::V26_4, || {
            let mut armor = stack("iron_nautilus_armor", 1);
            armor.set(
                ComponentType::DISPENSE_BEHAVIOR,
                ComponentValue::DispenseBehavior(Arc::new(Holder::Direct(Box::new(vec![
                    DispenseBehavior::Unit(DispenseBehaviorKind::Equip),
                    DispenseBehavior::Unit(DispenseBehaviorKind::DropItem),
                ])))),
            );
            let mut world = MemoryWorld::new();
            dispenser(&mut world, "north", &[(0, armor)]);
            let nautilus = world.add_mob("minecraft:nautilus", Vec3::new(0.5, 64.0, -0.5));
            if let Some(entity) = world.context().entities.get_mut(nautilus)
                && let EntityKind::Mob(mob) = &mut entity.kind
                && let Some(base) = mob.species.nautilus_base_mut()
            {
                base.tame.tame = true;
            }
            fire(&mut world);
            assert_eq!(events(&world), vec![SMOKE, CLICK]);
            let EntityKind::Mob(mob) = &world.context_ref().entities.get(nautilus).unwrap().kind
            else {
                panic!("a mob");
            };
            assert_eq!(
                mob.mob.equipment.get(EquipmentSlot::Body).item().name(),
                "minecraft:iron_nautilus_armor"
            );
        });
    }

    /// B103 item 2 (26.3): a chest equips the first tamed, unchested donkey, mule or llama
    /// in front (silently here); an untamed mount, an already chested one and a horse get
    /// the chest dropped.
    #[test]
    fn dispenser_puts_a_chest_on_a_tamed_mount() {
        use crate::entity::EntityKind;
        use crate::entity::mob::species::Species;

        fn tame(world: &mut MemoryWorld, id: i32) {
            if let Some(entity) = world.context().entities.get_mut(id)
                && let EntityKind::Mob(mob) = &mut entity.kind
            {
                crate::entity::mob::kinds::abstract_horse::with_horse_mut(mob, |data| {
                    data.set_tamed(true);
                });
            }
        }
        fn chested(world: &MemoryWorld, id: i32) -> bool {
            let EntityKind::Mob(mob) = &world.context_ref().entities.get(id).unwrap().kind else {
                panic!("a mob");
            };
            match &mob.species {
                Species::Donkey(data) => data.chest.chested,
                Species::Mule(data) => data.chest.chested,
                Species::Llama(data) => data.chested,
                Species::TraderLlama(data) => data.llama.chested,
                _ => false,
            }
        }

        for name in ["donkey", "mule", "llama"] {
            let mut world = MemoryWorld::new();
            dispenser(&mut world, "north", &[(0, stack("chest", 2))]);
            let mount = world.add_mob(&format!("minecraft:{name}"), Vec3::new(0.5, 64.0, -0.5));
            tame(&mut world, mount);
            fire(&mut world);
            assert_eq!(events(&world), vec![CLICK, SMOKE], "{name}");
            assert_eq!(
                summary(&mut world, P),
                vec![(0, "chest".into(), 1)],
                "{name}"
            );
            assert!(spawned(&world).is_empty(), "{name}");
            assert!(chested(&world, mount), "{name}");
            assert!(world_sounds(&world).is_empty(), "{name}: no sound in 26.3");
            // Already chested: the next chest is dropped.
            clear_events(&mut world);
            fire(&mut world);
            assert_eq!(spawned(&world).len(), 1, "{name}: chested");
            assert_eq!(spawned(&world)[0].item, "chest", "{name}");
        }

        // Untamed, and a horse (no chest slot): dropped.
        for name in ["donkey", "horse"] {
            let mut world = MemoryWorld::new();
            dispenser(&mut world, "north", &[(0, stack("chest", 1))]);
            let mount = world.add_mob(&format!("minecraft:{name}"), Vec3::new(0.5, 64.0, -0.5));
            if name == "horse" {
                tame(&mut world, mount);
            }
            fire(&mut world);
            assert_eq!(spawned(&world).len(), 1, "{name}");
            assert_eq!(spawned(&world)[0].item, "chest", "{name}");
            assert!(!chested(&world, mount), "{name}");
        }
    }

    /// B103 item 2 (26.4): `EquipChestBehavior` plays the mount's chest equip sound at the
    /// block in front (a pitch drawn from the level random) before the smoke and click.
    #[test]
    fn dispenser_chest_sound_26_4() {
        use crate::entity::EntityKind;
        use plank_data::GameVersion;

        plank_data::game_data::with_version(GameVersion::V26_4, || {
            let front = BlockPos::new(0, 64, -1);
            let mut world = MemoryWorld::new();
            world.context().random = LegacyRandom::new(9);
            dispenser(&mut world, "north", &[(0, stack("chest", 1))]);
            let llama = world.add_mob("minecraft:llama", Vec3::new(0.5, 64.0, -0.5));
            if let Some(entity) = world.context().entities.get_mut(llama)
                && let EntityKind::Mob(mob) = &mut entity.kind
            {
                crate::entity::mob::kinds::abstract_horse::with_horse_mut(mob, |data| {
                    data.set_tamed(true);
                });
            }
            fire(&mut world);
            assert_eq!(level_events(&world), vec![(SMOKE, P, NORTH), (CLICK, P, 0)]);
            // The slot draw, then the equip sound's two pitch draws.
            let mut random = LegacyRandom::new(9);
            let _ = random.next_int_bounded(1);
            let pitch = (random.next_float() - random.next_float()) * 0.2 + 1.0;
            assert_eq!(
                world_sounds(&world),
                vec![(
                    "minecraft:entity.llama.chest".to_owned(),
                    [0.5, 64.5, -0.5],
                    1.0,
                    pitch,
                    SoundSource::Blocks,
                )]
            );
            assert_eq!(world.state(front), 0);
            assert!(summary(&mut world, P).is_empty());
        });
    }

    /// B103 item 5: a carved pumpkin that completes a golem pattern is placed (the golem
    /// spawns and the pattern clears); otherwise it is equipped like any equippable, and
    /// with neither it fails and stays.
    #[test]
    fn dispenser_places_a_carved_pumpkin_that_completes_a_golem() {
        use crate::entity::EntityKind;
        use plank_items::components::equippable::EquipmentSlot;

        fn golem(world: &MemoryWorld, name: &str) -> bool {
            world
                .context_ref()
                .entities
                .iter()
                .any(|entity| crate::entity::types::type_name(entity.base.type_id) == Some(name))
        }
        let front = BlockPos::new(0, 64, -1);
        let click_smoke = |world: &MemoryWorld| {
            level_events(world)
                .into_iter()
                .filter(|(event, pos, _)| *pos == P && (*event == CLICK || *event == SMOKE))
                .collect::<Vec<_>>()
        };

        // Snow: two snow blocks under the target.
        let mut world = MemoryWorld::new();
        world.put(BlockPos::new(0, 63, -1), sw("snow_block", &[]));
        world.put(BlockPos::new(0, 62, -1), sw("snow_block", &[]));
        dispenser(&mut world, "north", &[(0, stack("carved_pumpkin", 1))]);
        fire(&mut world);
        assert!(golem(&world, "minecraft:snow_golem"));
        assert!(state::is_air(world.state(front)), "the pattern cleared");
        assert!(state::is_air(world.state(BlockPos::new(0, 63, -1))));
        assert_eq!(click_smoke(&world), vec![(CLICK, P, 0), (SMOKE, P, NORTH)]);
        assert!(summary(&mut world, P).is_empty());

        // Iron: the T of four iron blocks.
        let mut world = MemoryWorld::new();
        for x in [-1, 0, 1] {
            world.put(BlockPos::new(x, 63, -1), sw("iron_block", &[]));
        }
        world.put(BlockPos::new(0, 62, -1), sw("iron_block", &[]));
        dispenser(&mut world, "north", &[(0, stack("carved_pumpkin", 1))]);
        fire(&mut world);
        assert!(golem(&world, "minecraft:iron_golem"));
        assert!(state::is_air(world.state(front)));
        assert!(summary(&mut world, P).is_empty());

        // Copper: one copper block under the target; it becomes the copper chest.
        let mut world = MemoryWorld::new();
        world.put(BlockPos::new(0, 63, -1), sw("copper_block", &[]));
        dispenser(&mut world, "north", &[(0, stack("carved_pumpkin", 1))]);
        fire(&mut world);
        assert!(golem(&world, "minecraft:copper_golem"));
        assert_eq!(
            state::name(world.state(BlockPos::new(0, 63, -1))),
            "minecraft:copper_chest"
        );
        assert_eq!(
            state::get(world.state(BlockPos::new(0, 63, -1)), "facing"),
            Some("north"),
            "the placed pumpkin's default facing"
        );
        assert!(summary(&mut world, P).is_empty());

        // No pattern: a loot-picking zombie wears it on its head.
        let mut world = MemoryWorld::new();
        dispenser(&mut world, "north", &[(0, stack("carved_pumpkin", 1))]);
        let zombie = world.add_mob("minecraft:zombie", Vec3::new(0.5, 64.0, -0.5));
        if let Some(entity) = world.context().entities.get_mut(zombie)
            && let EntityKind::Mob(mob) = &mut entity.kind
        {
            mob.mob.can_pick_up_loot = true;
        }
        fire(&mut world);
        assert_eq!(events(&world), vec![CLICK, SMOKE]);
        assert!(state::is_air(world.state(front)));
        let EntityKind::Mob(mob) = &world.context_ref().entities.get(zombie).unwrap().kind else {
            panic!("a mob");
        };
        assert_eq!(
            mob.mob.equipment.get(EquipmentSlot::Head).item().name(),
            "minecraft:carved_pumpkin"
        );
        assert!(summary(&mut world, P).is_empty());

        // A blocked target places nothing and (with no entity) fails, keeping the pumpkin.
        let mut world = MemoryWorld::new();
        world.put(front, sw("stone", &[]));
        world.put(BlockPos::new(0, 63, -1), sw("snow_block", &[]));
        world.put(BlockPos::new(0, 62, -1), sw("snow_block", &[]));
        dispenser(&mut world, "north", &[(0, stack("carved_pumpkin", 1))]);
        fire(&mut world);
        assert_eq!(level_events(&world), vec![(FAIL, P, 0), (SMOKE, P, NORTH)]);
        assert_eq!(world.state(front), sw("stone", &[]));
        assert!(!golem(&world, "minecraft:snow_golem"));
        assert_eq!(
            summary(&mut world, P),
            vec![(0, "carved_pumpkin".into(), 1)]
        );
    }

    /// B103 item 5 (26.4): the golem chain places with the smoke before the click, and the
    /// equipment fallback equips the same way.
    #[test]
    fn dispenser_carved_pumpkin_26_4() {
        use crate::entity::EntityKind;
        use plank_data::GameVersion;
        use plank_items::components::equippable::EquipmentSlot;

        plank_data::game_data::with_version(GameVersion::V26_4, || {
            let front = BlockPos::new(0, 64, -1);
            let mut world = MemoryWorld::new();
            world.put(BlockPos::new(0, 63, -1), sw("snow_block", &[]));
            world.put(BlockPos::new(0, 62, -1), sw("snow_block", &[]));
            dispenser(&mut world, "north", &[(0, stack("carved_pumpkin", 1))]);
            fire(&mut world);
            assert_eq!(level_events(&world).last(), Some(&(CLICK, P, 0)));
            assert!(world.context_ref().entities.iter().any(|entity| {
                crate::entity::types::type_name(entity.base.type_id) == Some("minecraft:snow_golem")
            }));
            assert!(state::is_air(world.state(front)));

            let mut world = MemoryWorld::new();
            dispenser(&mut world, "north", &[(0, stack("carved_pumpkin", 1))]);
            let zombie = world.add_mob("minecraft:zombie", Vec3::new(0.5, 64.0, -0.5));
            if let Some(entity) = world.context().entities.get_mut(zombie)
                && let EntityKind::Mob(mob) = &mut entity.kind
            {
                mob.mob.can_pick_up_loot = true;
            }
            fire(&mut world);
            assert_eq!(events(&world), vec![SMOKE, CLICK]);
            let EntityKind::Mob(mob) = &world.context_ref().entities.get(zombie).unwrap().kind
            else {
                panic!("a mob");
            };
            assert_eq!(
                mob.mob.equipment.get(EquipmentSlot::Head).item().name(),
                "minecraft:carved_pumpkin"
            );

            // Neither pattern nor equip target: the 26.4 chain is exhausted, so the
            // failed click comes before the smoke (26.3's optional behaviour agrees).
            let mut world = MemoryWorld::new();
            dispenser(&mut world, "north", &[(0, stack("carved_pumpkin", 1))]);
            fire(&mut world);
            assert_eq!(level_events(&world), vec![(FAIL, P, 0), (SMOKE, P, NORTH)]);
            assert!(spawned(&world).is_empty());
            assert_eq!(
                summary(&mut world, P),
                vec![(0, "carved_pumpkin".into(), 1)]
            );
        });
    }

    /// B103 item 6: a wither skeleton skull that completes the wither structure is placed
    /// (with the dispenser-facing rotation segment) and the wither spawn check runs;
    /// without the structure it is equipped like any equippable, and with neither (or on
    /// peaceful) it fails and stays.
    #[test]
    #[allow(clippy::too_many_lines, reason = "one assertion block per case")]
    fn dispenser_places_a_wither_skull_that_completes_the_wither() {
        use crate::entity::EntityKind;
        use plank_items::components::equippable::EquipmentSlot;

        fn has_wither(world: &MemoryWorld) -> bool {
            world.context_ref().entities.iter().any(|entity| {
                crate::entity::types::type_name(entity.base.type_id) == Some("minecraft:wither")
            })
        }
        // The upright structure under the target: soul sand rows at y 63 (three) and y 62
        // (middle), the other two skulls beside the target.
        fn structure(world: &mut MemoryWorld, skulls: bool) {
            for x in [-1, 0, 1] {
                world.put(BlockPos::new(x, 63, -1), sw("soul_sand", &[]));
            }
            world.put(BlockPos::new(0, 62, -1), sw("soul_sand", &[]));
            if skulls {
                for x in [-1, 1] {
                    world.put(
                        BlockPos::new(x, 64, -1),
                        sw("wither_skeleton_skull", &[("rotation", "0")]),
                    );
                }
            }
        }
        let front = BlockPos::new(0, 64, -1);

        // The full structure: the wither spawns, the pattern clears, one skull is used.
        let mut world = MemoryWorld::new();
        structure(&mut world, true);
        dispenser(
            &mut world,
            "north",
            &[(0, stack("wither_skeleton_skull", 1))],
        );
        fire(&mut world);
        assert!(has_wither(&world));
        assert!(state::is_air(world.state(front)), "the pattern cleared");
        assert!(state::is_air(world.state(BlockPos::new(0, 63, -1))));
        assert!(summary(&mut world, P).is_empty());
        assert_eq!(
            level_events(&world)
                .into_iter()
                .filter(|(_, pos, _)| *pos == P)
                .collect::<Vec<_>>(),
            vec![(CLICK, P, 0), (SMOKE, P, NORTH)]
        );

        // The base without the other skulls: the skull is placed with the north segment
        // (8) and stays (the full pattern does not match).
        let mut world = MemoryWorld::new();
        structure(&mut world, false);
        world.put(BlockPos::new(-1, 64, -1), sw("stone", &[]));
        world.put(BlockPos::new(1, 64, -1), sw("stone", &[]));
        dispenser(
            &mut world,
            "north",
            &[(0, stack("wither_skeleton_skull", 1))],
        );
        fire(&mut world);
        assert!(!has_wither(&world));
        assert_eq!(
            state::name(world.state(front)),
            "minecraft:wither_skeleton_skull"
        );
        assert_eq!(state::get(world.state(front), "rotation"), Some("8"));
        assert!(summary(&mut world, P).is_empty());

        // No structure: a loot-picking zombie wears the skull.
        let mut world = MemoryWorld::new();
        dispenser(
            &mut world,
            "north",
            &[(0, stack("wither_skeleton_skull", 1))],
        );
        let zombie = world.add_mob("minecraft:zombie", Vec3::new(0.5, 64.0, -0.5));
        if let Some(entity) = world.context().entities.get_mut(zombie)
            && let EntityKind::Mob(mob) = &mut entity.kind
        {
            mob.mob.can_pick_up_loot = true;
        }
        fire(&mut world);
        assert_eq!(events(&world), vec![CLICK, SMOKE]);
        let EntityKind::Mob(mob) = &world.context_ref().entities.get(zombie).unwrap().kind else {
            panic!("a mob");
        };
        assert_eq!(
            mob.mob.equipment.get(EquipmentSlot::Head).item().name(),
            "minecraft:wither_skeleton_skull"
        );
        assert!(summary(&mut world, P).is_empty());

        // Peaceful: not placed, and with no entity it fails and stays.
        let mut world = MemoryWorld::new();
        world.context().environment.difficulty = 0;
        structure(&mut world, true);
        dispenser(
            &mut world,
            "north",
            &[(0, stack("wither_skeleton_skull", 1))],
        );
        fire(&mut world);
        assert!(!has_wither(&world));
        assert!(state::is_air(world.state(front)));
        assert_eq!(
            level_events(&world)
                .into_iter()
                .filter(|(_, pos, _)| *pos == P)
                .collect::<Vec<_>>(),
            vec![(FAIL, P, 0), (SMOKE, P, NORTH)]
        );
        assert_eq!(
            summary(&mut world, P),
            vec![(0, "wither_skeleton_skull".into(), 1)]
        );
    }

    /// B103 item 6 (26.4): the wither chain places with the smoke before the click.
    #[test]
    fn dispenser_wither_skull_26_4() {
        use plank_data::GameVersion;

        plank_data::game_data::with_version(GameVersion::V26_4, || {
            let mut world = MemoryWorld::new();
            for x in [-1, 0, 1] {
                world.put(BlockPos::new(x, 63, -1), sw("soul_sand", &[]));
                world.put(
                    BlockPos::new(x, 64, -1),
                    sw("wither_skeleton_skull", &[("rotation", "0")]),
                );
            }
            world.put(BlockPos::new(0, 62, -1), sw("soul_sand", &[]));
            dispenser(
                &mut world,
                "north",
                &[(0, stack("wither_skeleton_skull", 1))],
            );
            // The middle skull cell is the dispenser's target: clear it for the dispense.
            world.put(BlockPos::new(0, 64, -1), 0);
            fire(&mut world);
            assert_eq!(level_events(&world).last(), Some(&(CLICK, P, 0)));
            assert!(world.context_ref().entities.iter().any(|entity| {
                crate::entity::types::type_name(entity.base.type_id) == Some("minecraft:wither")
            }));
            assert!(summary(&mut world, P).is_empty());

            // Neither structure nor equip target: the exhausted 26.4 chain plays the
            // failed click before the smoke, and the skull stays.
            let mut world = MemoryWorld::new();
            dispenser(
                &mut world,
                "north",
                &[(0, stack("wither_skeleton_skull", 1))],
            );
            fire(&mut world);
            assert_eq!(level_events(&world), vec![(FAIL, P, 0), (SMOKE, P, NORTH)]);
            assert!(spawned(&world).is_empty());
            assert_eq!(
                summary(&mut world, P),
                vec![(0, "wither_skeleton_skull".into(), 1)]
            );
        });
    }

    /// The `WorldEvent::Sound`s of the outbox: name, position, volume, pitch, source.
    fn world_sounds(world: &MemoryWorld) -> Vec<(String, [f64; 3], f32, f32, SoundSource)> {
        world
            .context_ref()
            .events
            .events()
            .iter()
            .filter_map(|event| match event {
                WorldEvent::Sound {
                    sound,
                    source,
                    pos,
                    volume,
                    pitch,
                    ..
                } => Some((
                    crate::redstone::interact::testing::sound_name(*sound),
                    *pos,
                    *volume,
                    *pitch,
                    *source,
                )),
                _ => None,
            })
            .collect()
    }

    /// 26.4's `DispenseBehavior.dispense`: the smoke 2000 first, then the behaviour's success
    /// sound (the click 1000 by default, the flint use or bottle fill sound where it has one)
    /// or the failed click 1001; the sounds a behaviour plays inside execute keep their place
    /// before the pair.
    #[test]
    #[allow(clippy::too_many_lines, reason = "one assertion block per behaviour")]
    fn v26_4_dispense_sounds_and_order() {
        use crate::entity::events::EntityEvent;
        use plank_data::GameVersion;

        plank_data::game_data::with_version(GameVersion::V26_4, || {
            let front = BlockPos::new(0, 64, -1);
            let centre = |pos: BlockPos| {
                [
                    f64::from(pos.x) + 0.5,
                    f64::from(pos.y) + 0.5,
                    f64::from(pos.z) + 0.5,
                ]
            };
            let sound = |name: &str| name.to_owned();

            // The default drop: smoke, click.
            let mut world = MemoryWorld::new();
            dispenser(&mut world, "north", &[(0, stack("dirt", 1))]);
            fire(&mut world);
            assert_eq!(level_events(&world), vec![(SMOKE, P, NORTH), (CLICK, P, 0)]);
            assert!(world_sounds(&world).is_empty());

            // TNT: the primed sound (entity outbox) at the TNT, then smoke, click.
            let mut world = MemoryWorld::new();
            dispenser(&mut world, "north", &[(0, stack("tnt", 1))]);
            fire(&mut world);
            assert_eq!(level_events(&world), vec![(SMOKE, P, NORTH), (CLICK, P, 0)]);
            let primed = world
                .context()
                .events
                .entities
                .take()
                .into_iter()
                .find_map(|event| match event {
                    EntityEvent::Sound {
                        sound,
                        source,
                        pos,
                        volume,
                        pitch,
                        ..
                    } => Some((sound, source, pos, volume, pitch)),
                    _ => None,
                });
            assert_eq!(
                primed,
                Some((
                    crate::blocks::sign::sound_id("minecraft:entity.tnt.primed").unwrap(),
                    SoundSource::Blocks,
                    Vec3::new(0.5, 64.0, -0.5),
                    1.0,
                    1.0
                ))
            );

            // Flint and steel: smoke, then the use sound at the target with a drawn pitch
            // (the random draws are pinned by the projectile test; this checks the sound).
            let mut world = MemoryWorld::new();
            world.context().random = LegacyRandom::new(9);
            world.put(BlockPos::new(0, 63, -1), sw("stone", &[]));
            dispenser(&mut world, "north", &[(0, stack("flint_and_steel", 1))]);
            fire(&mut world);
            assert_eq!(level_events(&world), vec![(SMOKE, P, NORTH)]);
            let heard = world_sounds(&world);
            assert_eq!(heard.len(), 1);
            assert_eq!(heard[0].0, "minecraft:item.flintandsteel.use");
            assert_eq!(heard[0].1, centre(front));
            assert_eq!(heard[0].2, 1.0);
            assert!((0.8..1.2).contains(&heard[0].3), "{}", heard[0].3);
            assert_eq!(heard[0].4, SoundSource::Blocks);

            // Flint and steel failing (TNT that cannot explode): `IgniteDispenseBehavior`
            // fails without stopping, so the one-behaviour chain runs out: failed click
            // before the smoke.
            let mut world = MemoryWorld::new();
            world.context().rules.tnt_explodes = false;
            world.put(front, sw("tnt", &[]));
            dispenser(&mut world, "north", &[(0, stack("flint_and_steel", 1))]);
            fire(&mut world);
            assert_eq!(level_events(&world), vec![(FAIL, P, 0), (SMOKE, P, NORTH)]);
            assert!(world_sounds(&world).is_empty());

            // A glass bottle filled from water: smoke, bottle fill at the face.
            let mut world = MemoryWorld::new();
            world.put(front, sw("water", &[]));
            dispenser(&mut world, "north", &[(0, stack("glass_bottle", 1))]);
            fire(&mut world);
            assert_eq!(level_events(&world), vec![(SMOKE, P, NORTH)]);
            assert_eq!(
                world_sounds(&world),
                vec![(
                    sound("minecraft:item.bottle.fill"),
                    [0.5, 64.5, 0.0],
                    1.0,
                    1.0,
                    SoundSource::Blocks
                )]
            );

            // An empty bucket filling from water: the pickup sound at the block, then smoke,
            // click.
            let mut world = MemoryWorld::new();
            world.put(front, sw("water", &[]));
            dispenser(&mut world, "north", &[(0, stack("bucket", 1))]);
            fire(&mut world);
            assert_eq!(level_events(&world), vec![(SMOKE, P, NORTH), (CLICK, P, 0)]);
            assert_eq!(
                world_sounds(&world),
                vec![(
                    sound("minecraft:item.bucket.fill"),
                    centre(front),
                    1.0,
                    1.0,
                    SoundSource::Blocks
                )]
            );

            // Bone meal: 1505 at the target, then smoke, click.
            let mut world = MemoryWorld::new();
            world.put(BlockPos::new(0, 63, -1), sw("farmland", &[]));
            world.put(front, with_int(sw("wheat", &[]), "age", 0));
            dispenser(&mut world, "north", &[(0, stack("bone_meal", 1))]);
            fire(&mut world);
            assert_eq!(
                level_events(&world),
                vec![
                    (bone_meal::GROWTH_EVENT, front, bone_meal::GROWTH_EVENT_DATA),
                    (SMOKE, P, NORTH),
                    (CLICK, P, 0),
                ]
            );

            // Shears on a full beehive: the shear sound at the hive, then smoke, click.
            let mut world = MemoryWorld::new();
            world.put(front, sw("beehive", &[("honey_level", "5")]));
            dispenser(&mut world, "north", &[(0, stack("shears", 1))]);
            fire(&mut world);
            assert_eq!(level_events(&world), vec![(SMOKE, P, NORTH), (CLICK, P, 0)]);
            assert_eq!(
                world_sounds(&world),
                vec![(
                    sound("minecraft:block.beehive.shear"),
                    centre(front),
                    1.0,
                    1.0,
                    SoundSource::Blocks
                )]
            );

            // A water bottle on dirt: the empty sound at the dispenser, then smoke, click.
            let mut world = MemoryWorld::new();
            world.put(front, sw("dirt", &[]));
            dispenser(&mut world, "north", &[(0, water_bottle())]);
            fire(&mut world);
            assert_eq!(level_events(&world), vec![(SMOKE, P, NORTH), (CLICK, P, 0)]);
            assert_eq!(
                world_sounds(&world),
                vec![(
                    sound("minecraft:item.bottle.empty"),
                    centre(P),
                    1.0,
                    1.0,
                    SoundSource::Blocks
                )]
            );

            // An armor stand: its place sound at the block in front, then smoke, click.
            let mut world = MemoryWorld::new();
            dispenser(&mut world, "north", &[(0, stack("armor_stand", 1))]);
            fire(&mut world);
            assert_eq!(level_events(&world), vec![(SMOKE, P, NORTH), (CLICK, P, 0)]);
            assert_eq!(
                world_sounds(&world),
                vec![(
                    sound("minecraft:entity.armor_stand.place"),
                    [0.5, 64.0, -0.5],
                    0.75,
                    0.8,
                    SoundSource::Blocks
                )]
            );
        });
    }

    // =============================================================================================
    // 26.4 data-driven dispense behaviours: the stack's `dispense_behavior` component runs as
    // the official chain (`DispenseBehavior.dispense`): non-stopping failures fall through,
    // a stopping failure keeps the item after the smoke, and an exhausted chain plays the
    // failed click before the smoke.
    // =============================================================================================

    /// A stack carrying an inline `dispense_behavior` list.
    fn custom(mut stack: ItemStack, list: Vec<DispenseBehavior>) -> ItemStack {
        stack.set(
            ComponentType::DISPENSE_BEHAVIOR,
            ComponentValue::DispenseBehavior(std::sync::Arc::new(Holder::Direct(Box::new(list)))),
        );
        stack
    }

    /// A stack carrying a registry-reference `dispense_behavior`.
    fn custom_ref(mut stack: ItemStack, name: &str) -> ItemStack {
        let reference =
            plank_items::registry::Ref::<plank_items::registry::DispenseBehaviors>::from_name(name)
                .unwrap();
        stack.set(
            ComponentType::DISPENSE_BEHAVIOR,
            ComponentValue::DispenseBehavior(std::sync::Arc::new(Holder::Reference(reference))),
        );
        stack
    }

    fn unit(kind: DispenseBehaviorKind) -> DispenseBehavior {
        DispenseBehavior::Unit(kind)
    }

    fn shoot(
        offset: [f64; 3],
        scale: f64,
        uncertainty: f32,
        power: f32,
        sound: Option<plank_items::components::dispense::DispenseSound>,
    ) -> DispenseBehavior {
        DispenseBehavior::ShootProjectile {
            offset,
            scale,
            uncertainty,
            power,
            sound,
        }
    }

    fn has_entity(world: &MemoryWorld, name: &str) -> bool {
        world
            .context_ref()
            .entities
            .iter()
            .any(|entity| crate::entity::types::type_name(entity.base.type_id) == Some(name))
    }

    #[test]
    fn custom_dispense_chain_fallbacks_26_4() {
        use plank_data::GameVersion;

        plank_data::game_data::with_version(GameVersion::V26_4, || {
            // `spawn_tnt` on a dirt stack: primed, one dirt used, smoke then click.
            let mut world = MemoryWorld::new();
            dispenser(
                &mut world,
                "north",
                &[(
                    0,
                    custom(stack("dirt", 2), vec![unit(DispenseBehaviorKind::SpawnTnt)]),
                )],
            );
            fire(&mut world);
            assert_eq!(events(&world), vec![SMOKE, CLICK]);
            assert_eq!(summary(&mut world, P), vec![(0, "dirt".into(), 1)]);
            assert!(has_entity(&world, "minecraft:tnt"), "primed tnt");

            // A non-stopping failure falls through: the brush finds no armadillo, so the
            // drop behaviour drops the dirt.
            let mut world = MemoryWorld::new();
            dispenser(
                &mut world,
                "north",
                &[(
                    0,
                    custom(
                        stack("dirt", 1),
                        vec![
                            unit(DispenseBehaviorKind::BrushArmadillo),
                            unit(DispenseBehaviorKind::DropItem),
                        ],
                    ),
                )],
            );
            fire(&mut world);
            assert_eq!(events(&world), vec![SMOKE, CLICK]);
            assert_eq!(spawned(&world)[0].item, "dirt");
            assert!(summary(&mut world, P).is_empty());

            // An empty inline list runs out at once: failed click before the smoke, kept.
            let mut world = MemoryWorld::new();
            dispenser(
                &mut world,
                "north",
                &[(0, custom(stack("dirt", 2), Vec::new()))],
            );
            fire(&mut world);
            assert_eq!(events(&world), vec![FAIL, SMOKE]);
            assert_eq!(summary(&mut world, P), vec![(0, "dirt".into(), 2)]);
            assert!(spawned(&world).is_empty());

            // `drop_item` alone on a snowball drops it instead of shooting it.
            let mut world = MemoryWorld::new();
            dispenser(
                &mut world,
                "north",
                &[(
                    0,
                    custom(
                        stack("snowball", 2),
                        vec![unit(DispenseBehaviorKind::DropItem)],
                    ),
                )],
            );
            fire(&mut world);
            assert_eq!(events(&world), vec![SMOKE, CLICK]);
            assert_eq!(spawned(&world)[0].item, "snowball");
            assert!(world.context_ref().entities.is_empty(), "no projectile");
            assert_eq!(summary(&mut world, P), vec![(0, "snowball".into(), 1)]);

            // `shoot_projectile` on a non-projectile item fails through to the drop.
            let mut world = MemoryWorld::new();
            dispenser(
                &mut world,
                "north",
                &[(
                    0,
                    custom(
                        stack("dirt", 1),
                        vec![
                            shoot([0.0, 0.0, 0.0], 1.0, 0.0, 1.0, None),
                            unit(DispenseBehaviorKind::DropItem),
                        ],
                    ),
                )],
            );
            fire(&mut world);
            assert_eq!(events(&world), vec![SMOKE, CLICK]);
            assert_eq!(spawned(&world)[0].item, "dirt");
            assert!(world.context_ref().entities.is_empty(), "no projectile");

            // `drop_item` on a TNT item drops it instead of priming it.
            let mut world = MemoryWorld::new();
            dispenser(
                &mut world,
                "north",
                &[(
                    0,
                    custom(stack("tnt", 1), vec![unit(DispenseBehaviorKind::DropItem)]),
                )],
            );
            fire(&mut world);
            assert_eq!(spawned(&world)[0].item, "tnt");
            assert!(!has_entity(&world, "minecraft:tnt"), "no primed tnt");
        });
    }

    #[test]
    #[allow(clippy::too_many_lines, reason = "one assertion block per behaviour")]
    fn custom_dispense_unit_behaviours_26_4() {
        use crate::entity::EntityKind;
        use plank_data::GameVersion;
        use plank_items::components::equippable::EquipmentSlot;

        plank_data::game_data::with_version(GameVersion::V26_4, || {
            let front = BlockPos::new(0, 64, -1);

            // Brush on dirt: an adult armadillo gives a scute and the dirt stays.
            let mut world = MemoryWorld::new();
            dispenser(
                &mut world,
                "north",
                &[(
                    0,
                    custom(
                        stack("dirt", 1),
                        vec![unit(DispenseBehaviorKind::BrushArmadillo)],
                    ),
                )],
            );
            world.add_mob("minecraft:armadillo", Vec3::new(0.5, 64.0, -0.5));
            fire(&mut world);
            assert_eq!(events(&world), vec![SMOKE, CLICK]);
            let scutes = world
                .context_ref()
                .entities
                .iter()
                .filter(|entity| match &entity.kind {
                    EntityKind::Item(item) => {
                        item.stack().item().name() == "minecraft:armadillo_scute"
                    }
                    _ => false,
                })
                .count();
            assert_eq!(scutes, 1);
            assert_eq!(summary(&mut world, P), vec![(0, "dirt".into(), 1)]);

            // Charging: a chargeable anchor takes one glowstone-equivalent dirt; a full
            // anchor is a stopping failure (smoke, failed click, nothing dropped).
            let mut world = MemoryWorld::new();
            world.put(front, sw("respawn_anchor", &[("charges", "0")]));
            dispenser(
                &mut world,
                "north",
                &[(
                    0,
                    custom(
                        stack("dirt", 2),
                        vec![
                            unit(DispenseBehaviorKind::ChargeRespawnAnchor),
                            unit(DispenseBehaviorKind::DropItem),
                        ],
                    ),
                )],
            );
            fire(&mut world);
            assert_eq!(get_int(world.state(front), "charges"), Some(1));
            assert_eq!(events(&world), vec![SMOKE, CLICK]);
            assert_eq!(summary(&mut world, P), vec![(0, "dirt".into(), 1)]);

            let mut world = MemoryWorld::new();
            world.put(front, sw("respawn_anchor", &[("charges", "4")]));
            dispenser(
                &mut world,
                "north",
                &[(
                    0,
                    custom(
                        stack("dirt", 2),
                        vec![
                            unit(DispenseBehaviorKind::ChargeRespawnAnchor),
                            unit(DispenseBehaviorKind::DropItem),
                        ],
                    ),
                )],
            );
            fire(&mut world);
            assert_eq!(events(&world), vec![SMOKE, FAIL]);
            assert!(spawned(&world).is_empty(), "stopping failure drops nothing");
            assert_eq!(summary(&mut world, P), vec![(0, "dirt".into(), 2)]);

            // Convert to mud and back out as a glass bottle.
            let mut world = MemoryWorld::new();
            world.put(front, sw("dirt", &[]));
            dispenser(
                &mut world,
                "north",
                &[(
                    0,
                    custom(
                        water_bottle(),
                        vec![unit(DispenseBehaviorKind::ConvertToMud)],
                    ),
                )],
            );
            fire(&mut world);
            assert_eq!(state::name(world.state(front)), "minecraft:mud");
            assert_eq!(events(&world), vec![SMOKE, CLICK]);
            assert_eq!(summary(&mut world, P), vec![(0, "glass_bottle".into(), 1)]);
            assert!(
                world_sounds(&world)
                    .iter()
                    .any(|(name, ..)| name == "minecraft:item.bottle.empty"),
                "{:?}",
                world_sounds(&world)
            );

            // Fill bottle: water gives a water bottle with the fill sound and no click;
            // stone exhausts the one-behaviour chain.
            let mut world = MemoryWorld::new();
            world.put(front, sw("water", &[]));
            dispenser(
                &mut world,
                "north",
                &[(
                    0,
                    custom(
                        stack("glass_bottle", 1),
                        vec![unit(DispenseBehaviorKind::FillBottle)],
                    ),
                )],
            );
            fire(&mut world);
            assert_eq!(events(&world), vec![SMOKE]);
            assert_eq!(
                world_sounds(&world),
                vec![(
                    "minecraft:item.bottle.fill".to_owned(),
                    [0.5, 64.5, 0.0],
                    1.0,
                    1.0,
                    SoundSource::Blocks
                )]
            );
            assert_eq!(summary(&mut world, P), vec![(0, "potion".into(), 1)]);

            let mut world = MemoryWorld::new();
            world.put(front, sw("stone", &[]));
            dispenser(
                &mut world,
                "north",
                &[(
                    0,
                    custom(
                        stack("glass_bottle", 1),
                        vec![unit(DispenseBehaviorKind::FillBottle)],
                    ),
                )],
            );
            fire(&mut world);
            assert_eq!(events(&world), vec![FAIL, SMOKE]);
            assert_eq!(summary(&mut world, P), vec![(0, "glass_bottle".into(), 1)]);

            // Fill bucket: water is picked up with its sound; stone falls through to drop.
            let mut world = MemoryWorld::new();
            world.put(front, sw("water", &[]));
            dispenser(
                &mut world,
                "north",
                &[(
                    0,
                    custom(
                        stack("bucket", 1),
                        vec![
                            unit(DispenseBehaviorKind::FillBucket),
                            unit(DispenseBehaviorKind::DropItem),
                        ],
                    ),
                )],
            );
            fire(&mut world);
            assert_eq!(events(&world), vec![SMOKE, CLICK]);
            assert_eq!(summary(&mut world, P), vec![(0, "water_bucket".into(), 1)]);
            assert!(
                world_sounds(&world)
                    .iter()
                    .any(|(name, ..)| name == "minecraft:item.bucket.fill"),
                "{:?}",
                world_sounds(&world)
            );

            // Grow plant on dirt: the growth uses one dirt; stone exhausts.
            let mut world = MemoryWorld::new();
            world.put(BlockPos::new(0, 63, -1), sw("farmland", &[]));
            world.put(front, with_int(sw("wheat", &[]), "age", 0));
            dispenser(
                &mut world,
                "north",
                &[(
                    0,
                    custom(
                        stack("dirt", 2),
                        vec![unit(DispenseBehaviorKind::GrowPlant)],
                    ),
                )],
            );
            fire(&mut world);
            assert!(
                get_int(world.state(front), "age").is_some_and(|age| (2..=5).contains(&age)),
                "wheat grew to {:?}",
                get_int(world.state(front), "age")
            );
            assert_eq!(
                level_events(&world),
                vec![
                    (bone_meal::GROWTH_EVENT, front, bone_meal::GROWTH_EVENT_DATA),
                    (SMOKE, P, NORTH),
                    (CLICK, P, 0),
                ]
            );
            assert_eq!(summary(&mut world, P), vec![(0, "dirt".into(), 1)]);

            // Ignite on dirt: fire is placed where it survives (the flint use sound plays);
            // a solid target exhausts the chain.
            let mut world = MemoryWorld::new();
            world.put(BlockPos::new(0, 63, -1), sw("stone", &[]));
            dispenser(
                &mut world,
                "north",
                &[(
                    0,
                    custom(stack("dirt", 1), vec![unit(DispenseBehaviorKind::Ignite)]),
                )],
            );
            fire(&mut world);
            assert_eq!(state::name(world.state(front)), "minecraft:fire");
            assert_eq!(events(&world), vec![SMOKE]);
            assert_eq!(world_sounds(&world).len(), 1);
            assert_eq!(
                world_sounds(&world)[0].0,
                "minecraft:item.flintandsteel.use"
            );

            let mut world = MemoryWorld::new();
            world.put(front, sw("stone", &[]));
            dispenser(
                &mut world,
                "north",
                &[(
                    0,
                    custom(stack("dirt", 1), vec![unit(DispenseBehaviorKind::Ignite)]),
                )],
            );
            fire(&mut world);
            assert_eq!(events(&world), vec![FAIL, SMOKE]);
            assert_eq!(summary(&mut world, P), vec![(0, "dirt".into(), 1)]);

            // Shear on shears: a sheep is sheared for one damage; nothing exhausts.
            let mut world = MemoryWorld::new();
            dispenser(
                &mut world,
                "north",
                &[(
                    0,
                    custom(stack("shears", 1), vec![unit(DispenseBehaviorKind::Shear)]),
                )],
            );
            world.add_mob("minecraft:sheep", Vec3::new(0.5, 64.0, -0.5));
            fire(&mut world);
            assert_eq!(events(&world), vec![SMOKE, CLICK]);
            assert_eq!(slots(&mut world, P)[0].stack().unwrap().damage(), 1);

            // Equip on a chestplate: a loot-picking zombie wears it.
            let mut world = MemoryWorld::new();
            dispenser(
                &mut world,
                "north",
                &[(
                    0,
                    custom(
                        stack("iron_chestplate", 1),
                        vec![unit(DispenseBehaviorKind::Equip)],
                    ),
                )],
            );
            let zombie = world.add_mob("minecraft:zombie", Vec3::new(0.5, 64.0, -0.5));
            if let Some(entity) = world.context().entities.get_mut(zombie)
                && let EntityKind::Mob(mob) = &mut entity.kind
            {
                mob.mob.can_pick_up_loot = true;
            }
            fire(&mut world);
            assert_eq!(events(&world), vec![SMOKE, CLICK]);
            let EntityKind::Mob(mob) = &world.context_ref().entities.get(zombie).unwrap().kind
            else {
                panic!("a mob");
            };
            assert_eq!(
                mob.mob.equipment.get(EquipmentSlot::Chest).item().name(),
                "minecraft:iron_chestplate"
            );

            // Equip chest on a tamed donkey, with the 26.4 equip sound.
            let mut world = MemoryWorld::new();
            dispenser(
                &mut world,
                "north",
                &[(
                    0,
                    custom(
                        stack("chest", 1),
                        vec![unit(DispenseBehaviorKind::EquipChest)],
                    ),
                )],
            );
            let donkey = world.add_mob("minecraft:donkey", Vec3::new(0.5, 64.0, -0.5));
            if let Some(entity) = world.context().entities.get_mut(donkey)
                && let EntityKind::Mob(mob) = &mut entity.kind
            {
                crate::entity::mob::kinds::abstract_horse::with_horse_mut(mob, |data| {
                    data.set_tamed(true);
                });
            }
            fire(&mut world);
            assert_eq!(events(&world), vec![SMOKE, CLICK]);
            assert!(
                world_sounds(&world)
                    .iter()
                    .any(|(name, ..)| name == "minecraft:entity.donkey.chest"),
                "{:?}",
                world_sounds(&world)
            );
            assert!(summary(&mut world, P).is_empty());

            // Sulfur cube: a swallowable item is eaten; a stick is refused and dropped.
            let mut world = MemoryWorld::new();
            dispenser(
                &mut world,
                "north",
                &[(
                    0,
                    custom(
                        stack("dirt", 1),
                        vec![
                            unit(DispenseBehaviorKind::EquipSulfurCube),
                            unit(DispenseBehaviorKind::DropItem),
                        ],
                    ),
                )],
            );
            let cube = world.add_mob("minecraft:sulfur_cube", Vec3::new(0.5, 64.0, -0.5));
            fire(&mut world);
            let EntityKind::Mob(mob) = &world.context_ref().entities.get(cube).unwrap().kind else {
                panic!("a mob");
            };
            assert_eq!(
                mob.mob.equipment.get(EquipmentSlot::Body).item().name(),
                "minecraft:dirt"
            );

            let mut world = MemoryWorld::new();
            dispenser(
                &mut world,
                "north",
                &[(
                    0,
                    custom(
                        stack("stick", 1),
                        vec![
                            unit(DispenseBehaviorKind::EquipSulfurCube),
                            unit(DispenseBehaviorKind::DropItem),
                        ],
                    ),
                )],
            );
            let cube = world.add_mob("minecraft:sulfur_cube", Vec3::new(0.5, 64.0, -0.5));
            fire(&mut world);
            assert_eq!(spawned(&world)[0].item, "stick");
            let EntityKind::Mob(mob) = &world.context_ref().entities.get(cube).unwrap().kind else {
                panic!("a mob");
            };
            assert!(mob.mob.equipment.get(EquipmentSlot::Body).is_empty());
        });
    }

    #[test]
    #[allow(clippy::too_many_lines, reason = "one assertion block per behaviour")]
    fn custom_dispense_place_and_spawn_26_4() {
        use plank_data::GameVersion;
        use plank_items::registry::{BlockTransformers, Ref};

        plank_data::game_data::with_version(GameVersion::V26_4, || {
            let front = BlockPos::new(0, 64, -1);

            // Place boat: water in front launches the boat; without it, the drop runs.
            let mut world = MemoryWorld::new();
            world.put(front, sw("water", &[]));
            dispenser(
                &mut world,
                "north",
                &[(
                    0,
                    custom(
                        stack("oak_boat", 1),
                        vec![
                            unit(DispenseBehaviorKind::PlaceBoat),
                            unit(DispenseBehaviorKind::DropItem),
                        ],
                    ),
                )],
            );
            fire(&mut world);
            assert!(has_entity(&world, "minecraft:oak_boat"), "the boat");
            assert!(summary(&mut world, P).is_empty());

            let mut world = MemoryWorld::new();
            world.put(BlockPos::new(0, 63, -1), sw("stone", &[]));
            dispenser(
                &mut world,
                "north",
                &[(
                    0,
                    custom(
                        stack("oak_boat", 1),
                        vec![
                            unit(DispenseBehaviorKind::PlaceBoat),
                            unit(DispenseBehaviorKind::DropItem),
                        ],
                    ),
                )],
            );
            fire(&mut world);
            assert_eq!(spawned(&world)[0].item, "oak_boat");

            // Place minecart: a rail in front takes the cart; without, it drops.
            let mut world = MemoryWorld::new();
            world.put(front, sw("rail", &[]));
            dispenser(
                &mut world,
                "north",
                &[(
                    0,
                    custom(
                        stack("minecart", 1),
                        vec![
                            unit(DispenseBehaviorKind::PlaceMinecart),
                            unit(DispenseBehaviorKind::DropItem),
                        ],
                    ),
                )],
            );
            fire(&mut world);
            let carts = world
                .context_ref()
                .entities
                .iter()
                .filter(|entity| matches!(entity.kind, crate::entity::EntityKind::Vehicle(_)))
                .count();
            assert_eq!(carts, 1);
            assert!(summary(&mut world, P).is_empty());

            // Place block: dirt places into air; a solid target exhausts.
            let mut world = MemoryWorld::new();
            dispenser(
                &mut world,
                "north",
                &[(
                    0,
                    custom(
                        stack("dirt", 2),
                        vec![unit(DispenseBehaviorKind::PlaceBlock)],
                    ),
                )],
            );
            fire(&mut world);
            assert_eq!(state::name(world.state(front)), "minecraft:dirt");
            assert_eq!(summary(&mut world, P), vec![(0, "dirt".into(), 1)]);

            let mut world = MemoryWorld::new();
            world.put(front, sw("stone", &[]));
            dispenser(
                &mut world,
                "north",
                &[(
                    0,
                    custom(
                        stack("dirt", 1),
                        vec![unit(DispenseBehaviorKind::PlaceBlock)],
                    ),
                )],
            );
            fire(&mut world);
            assert_eq!(events(&world), vec![FAIL, SMOKE]);
            assert_eq!(summary(&mut world, P), vec![(0, "dirt".into(), 1)]);

            // Place armor stand on dirt: the stand spawns and dirt is used up.
            let mut world = MemoryWorld::new();
            dispenser(
                &mut world,
                "north",
                &[(
                    0,
                    custom(
                        stack("dirt", 1),
                        vec![unit(DispenseBehaviorKind::PlaceArmorStand)],
                    ),
                )],
            );
            fire(&mut world);
            assert!(has_entity(&world, "minecraft:armor_stand"), "the stand");
            assert!(summary(&mut world, P).is_empty());

            // Spawn mob on dirt carrying a cow's entity data; without it, exhausted.
            let egg = stack("cow_spawn_egg", 1);
            let mut mob_stack = stack("dirt", 2);
            mob_stack.set(
                ComponentType::ENTITY_DATA,
                egg.get(ComponentType::ENTITY_DATA).unwrap().clone(),
            );
            let mut world = MemoryWorld::new();
            world.listen(P, 16);
            dispenser(
                &mut world,
                "north",
                &[(
                    0,
                    custom(mob_stack, vec![unit(DispenseBehaviorKind::SpawnMob)]),
                )],
            );
            fire(&mut world);
            assert!(has_entity(&world, "minecraft:cow"), "the cow");
            assert_eq!(summary(&mut world, P), vec![(0, "dirt".into(), 1)]);
            assert!(
                world
                    .take_game_events()
                    .iter()
                    .any(|post| post.event == GameEvent::ENTITY_PLACE),
                "entity place"
            );

            let mut world = MemoryWorld::new();
            dispenser(
                &mut world,
                "north",
                &[(
                    0,
                    custom(stack("dirt", 1), vec![unit(DispenseBehaviorKind::SpawnMob)]),
                )],
            );
            fire(&mut world);
            assert_eq!(events(&world), vec![FAIL, SMOKE]);

            // Spawn golem from a carved pumpkin behaviour on dirt completes the pattern.
            let mut world = MemoryWorld::new();
            world.put(BlockPos::new(0, 63, -1), sw("snow_block", &[]));
            world.put(BlockPos::new(0, 62, -1), sw("snow_block", &[]));
            dispenser(
                &mut world,
                "north",
                &[(
                    0,
                    custom(
                        stack("dirt", 1),
                        vec![unit(DispenseBehaviorKind::SpawnGolemFromCarvedPumpkin)],
                    ),
                )],
            );
            fire(&mut world);
            assert!(has_entity(&world, "minecraft:snow_golem"), "the golem");
            // The golem's pattern clearing breaks snow (level event 2001s elsewhere); at
            // the dispenser the pair is smoke then click.
            assert_eq!(
                level_events(&world)
                    .into_iter()
                    .filter(|(_, pos, _)| *pos == P)
                    .collect::<Vec<_>>(),
                vec![(SMOKE, P, NORTH), (CLICK, P, 0)]
            );

            // Spawn wither from a wither skull behaviour on dirt completes the structure.
            let mut world = MemoryWorld::new();
            for x in [-1, 0, 1] {
                world.put(BlockPos::new(x, 63, -1), sw("soul_sand", &[]));
                world.put(
                    BlockPos::new(x, 64, -1),
                    sw("wither_skeleton_skull", &[("rotation", "0")]),
                );
            }
            world.put(BlockPos::new(0, 62, -1), sw("soul_sand", &[]));
            world.put(front, 0);
            dispenser(
                &mut world,
                "north",
                &[(
                    0,
                    custom(
                        stack("dirt", 1),
                        vec![unit(
                            DispenseBehaviorKind::SpawnWitherFromWitherSkeletonSkull,
                        )],
                    ),
                )],
            );
            fire(&mut world);
            assert!(has_entity(&world, "minecraft:wither"), "the wither");

            // Transform block: the transformer named by the behaviour runs (honeycomb waxes
            // and consumes one dirt; axe strips and consumes one dirt).
            let honeycomb = Ref::<BlockTransformers>::from_name("minecraft:honeycomb").unwrap();
            let mut world = MemoryWorld::new();
            world.put(front, sw("copper_block", &[]));
            dispenser(
                &mut world,
                "north",
                &[(
                    0,
                    custom(
                        stack("dirt", 2),
                        vec![DispenseBehavior::TransformBlock {
                            transformer: honeycomb,
                        }],
                    ),
                )],
            );
            fire(&mut world);
            assert_eq!(
                state::name(world.state(front)),
                "minecraft:waxed_copper_block"
            );
            assert_eq!(summary(&mut world, P), vec![(0, "dirt".into(), 1)]);

            let axe = Ref::<BlockTransformers>::from_name("minecraft:axe").unwrap();
            let mut world = MemoryWorld::new();
            world.put(front, sw("oak_log", &[]));
            dispenser(
                &mut world,
                "north",
                &[(
                    0,
                    custom(
                        stack("dirt", 2),
                        vec![DispenseBehavior::TransformBlock { transformer: axe }],
                    ),
                )],
            );
            fire(&mut world);
            assert_eq!(
                state::name(world.state(front)),
                "minecraft:stripped_oak_log"
            );
            assert_eq!(summary(&mut world, P), vec![(0, "dirt".into(), 1)]);
        });
    }

    #[test]
    #[allow(clippy::too_many_lines, reason = "one assertion block per behaviour")]
    fn custom_dispense_shoot_and_insert_26_4() {
        use crate::entity::events::EntityEvent;
        use plank_data::GameVersion;
        use plank_items::components::dispense::{DispenseSound, FloatProvider as ItemProvider};
        use plank_items::registry::{Ref, SoundEvents};

        fn launch_sound(world: &MemoryWorld) -> Option<(String, SoundSource, Vec3, f32, f32)> {
            world
                .context_ref()
                .events
                .entities
                .events()
                .iter()
                .find_map(|event| match event {
                    EntityEvent::Sound {
                        sound,
                        source,
                        pos,
                        volume,
                        pitch,
                        ..
                    } => Some((
                        crate::redstone::interact::testing::sound_name(*sound),
                        *source,
                        *pos,
                        *volume,
                        *pitch,
                    )),
                    _ => None,
                })
        }

        fn sound(name: &str, volume: ItemProvider, pitch: ItemProvider) -> DispenseSound {
            DispenseSound {
                sound: Holder::Reference(Ref::<SoundEvents>::from_name(name).unwrap()),
                volume,
                pitch,
            }
        }

        plank_data::game_data::with_version(GameVersion::V26_4, || {
            // A snowball shot east with power 2 and a configured sound: the projectile
            // spawns a block out with no spread, the smoke plays, then the sound.
            let mut world = MemoryWorld::new();
            dispenser(
                &mut world,
                "east",
                &[(
                    0,
                    custom(
                        stack("snowball", 2),
                        vec![shoot(
                            [0.0, 0.0, 0.0],
                            1.0,
                            0.0,
                            2.0,
                            Some(sound(
                                "minecraft:entity.firework_rocket.launch",
                                ItemProvider::Constant(0.5),
                                ItemProvider::Constant(1.0),
                            )),
                        )],
                    ),
                )],
            );
            fire(&mut world);
            assert_eq!(events(&world), vec![SMOKE]);
            let ball = world
                .context_ref()
                .entities
                .iter()
                .find(|entity| {
                    crate::entity::types::type_name(entity.base.type_id)
                        == Some("minecraft:snowball")
                })
                .unwrap();
            assert_eq!(ball.base.pos, Vec3::new(1.5, 64.5, 0.5));
            assert_eq!(ball.base.motion, Vec3::new(2.0, 0.0, 0.0));
            assert_eq!(
                launch_sound(&world),
                Some((
                    "minecraft:entity.firework_rocket.launch".to_owned(),
                    SoundSource::Blocks,
                    Vec3::new(1.0, 64.5, 0.5),
                    0.5,
                    1.0,
                ))
            );
            assert_eq!(summary(&mut world, P), vec![(0, "snowball".into(), 1)]);

            // Providers sample from the level random (volume first): a uniform pitch is
            // exact for a seeded random after the slot draw.
            let mut world = MemoryWorld::new();
            world.context().random = LegacyRandom::new(9);
            dispenser(
                &mut world,
                "east",
                &[(
                    0,
                    custom(
                        stack("snowball", 1),
                        vec![shoot(
                            [0.0, 0.0, 0.0],
                            1.0,
                            0.0,
                            1.0,
                            Some(sound(
                                "minecraft:entity.wind_charge.throw",
                                ItemProvider::Constant(0.5),
                                ItemProvider::Uniform {
                                    min_inclusive: 0.333_333_34,
                                    max_exclusive: 0.5,
                                },
                            )),
                        )],
                    ),
                )],
            );
            fire(&mut world);
            let mut expected_random = LegacyRandom::new(9);
            let _ = expected_random.next_int_bounded(1);
            let expected_pitch = expected_random.next_float_between(0.333_333_34, 0.5);
            let heard = launch_sound(&world).unwrap();
            assert_eq!(heard.3, 0.5);
            assert_eq!(heard.4, expected_pitch);

            // A clamped-normal volume clamps into its range whatever the draw.
            let mut world = MemoryWorld::new();
            world.context().random = LegacyRandom::new(7);
            dispenser(
                &mut world,
                "east",
                &[(
                    0,
                    custom(
                        stack("snowball", 1),
                        vec![shoot(
                            [0.0, 0.0, 0.0],
                            1.0,
                            0.0,
                            1.0,
                            Some(sound(
                                "minecraft:entity.blaze.shoot",
                                ItemProvider::ClampedNormal {
                                    mean: 10.0,
                                    deviation: 1.0,
                                    min: 0.0,
                                    max: 0.5,
                                },
                                ItemProvider::Trapezoid {
                                    min: 0.8,
                                    max: 1.2,
                                    plateau: 0.0,
                                },
                            )),
                        )],
                    ),
                )],
            );
            fire(&mut world);
            let heard = launch_sound(&world).unwrap();
            assert_eq!(heard.3, 0.5, "clamped to the maximum");
            assert!(
                (0.8..=1.2).contains(&heard.4),
                "trapezoid pitch {}",
                heard.4
            );

            // Without a configured sound the default launch fires.
            let mut world = MemoryWorld::new();
            dispenser(
                &mut world,
                "east",
                &[(
                    0,
                    custom(
                        stack("arrow", 1),
                        vec![shoot([0.0, 0.0, 0.0], 1.0, 0.0, 1.0, None)],
                    ),
                )],
            );
            fire(&mut world);
            let heard = launch_sound(&world).unwrap();
            assert_eq!(heard.0, "minecraft:block.dispenser.launch");
            assert_eq!((heard.3, heard.4), (1.0, 1.2));

            // Insert into a chest: silent, the item lands in the chest.
            let front = BlockPos::new(1, 64, 0);
            let mut world = MemoryWorld::new();
            container(&mut world, front, sw("chest", &[]), "chest", &[]);
            dispenser(
                &mut world,
                "east",
                &[(
                    0,
                    custom(
                        stack("snowball", 1),
                        vec![unit(DispenseBehaviorKind::InsertIntoContainer)],
                    ),
                )],
            );
            fire(&mut world);
            assert!(level_events(&world).is_empty(), "insertion is silent");
            assert!(summary(&mut world, P).is_empty());
            let held: Vec<_> = slots(&mut world, front)
                .into_iter()
                .filter_map(|slot| slot.stack().cloned())
                .collect();
            assert_eq!(held.len(), 1);
            assert_eq!(held[0].item().name(), "minecraft:snowball");

            // A full chest is a stopping failure, still silent.
            let mut world = MemoryWorld::new();
            let full: Vec<(i8, ItemStack)> = (0..27)
                .map(|i| (i8::try_from(i).unwrap(), stack("dirt", 64)))
                .collect();
            container(&mut world, front, sw("chest", &[]), "chest", &full);
            dispenser(
                &mut world,
                "east",
                &[(
                    0,
                    custom(
                        stack("snowball", 1),
                        vec![unit(DispenseBehaviorKind::InsertIntoContainer)],
                    ),
                )],
            );
            fire(&mut world);
            assert!(
                level_events(&world).is_empty(),
                "a refused insertion is silent"
            );
            assert_eq!(summary(&mut world, P), vec![(0, "snowball".into(), 1)]);

            // No container: the insertion fails through to the drop.
            let mut world = MemoryWorld::new();
            dispenser(
                &mut world,
                "east",
                &[(
                    0,
                    custom(
                        stack("snowball", 1),
                        vec![
                            unit(DispenseBehaviorKind::InsertIntoContainer),
                            unit(DispenseBehaviorKind::DropItem),
                        ],
                    ),
                )],
            );
            fire(&mut world);
            assert_eq!(events(&world), vec![SMOKE, CLICK]);
            assert_eq!(spawned(&world)[0].item, "snowball");
        });
    }

    #[test]
    fn custom_dispense_registry_references_26_4() {
        use plank_data::GameVersion;

        plank_data::game_data::with_version(GameVersion::V26_4, || {
            // The `tnt` registry entry on dirt primes TNT.
            let mut world = MemoryWorld::new();
            dispenser(
                &mut world,
                "north",
                &[(0, custom_ref(stack("dirt", 1), "minecraft:tnt"))],
            );
            fire(&mut world);
            assert!(has_entity(&world, "minecraft:tnt"), "primed tnt");
            assert!(summary(&mut world, P).is_empty());

            // The `default` entry on a snowball drops it (no shooting).
            let mut world = MemoryWorld::new();
            dispenser(
                &mut world,
                "north",
                &[(0, custom_ref(stack("snowball", 1), "minecraft:default"))],
            );
            fire(&mut world);
            assert_eq!(spawned(&world)[0].item, "snowball");
            assert!(world.context_ref().entities.is_empty(), "no projectile");

            // The `default_projectile` entry shoots an arrow from its registry position.
            let mut world = MemoryWorld::new();
            dispenser(
                &mut world,
                "east",
                &[(
                    0,
                    custom_ref(stack("arrow", 1), "minecraft:default_projectile"),
                )],
            );
            fire(&mut world);
            let arrow = world
                .context_ref()
                .entities
                .iter()
                .find(|entity| {
                    crate::entity::types::type_name(entity.base.type_id) == Some("minecraft:arrow")
                })
                .unwrap();
            assert_eq!(
                arrow.base.pos,
                Vec3::new(0.5 + 0.699_999_988_079_071, 64.5 + 0.1, 0.5)
            );
        });
    }

    /// 26.4 without the component (`!minecraft:dispense_behavior`): the official chain is
    /// empty, so it runs out at once — the failed click before the smoke, the item kept
    /// and nothing dropped or fed to the cube in front.
    #[test]
    fn dispense_without_component_runs_out_empty_26_4() {
        use plank_data::GameVersion;

        plank_data::game_data::with_version(GameVersion::V26_4, || {
            let mut dirt = stack("dirt", 1);
            dirt.remove(ComponentType::DISPENSE_BEHAVIOR);
            let mut world = MemoryWorld::new();
            dispenser(&mut world, "north", &[(0, dirt)]);
            let cube = world.add_mob("minecraft:sulfur_cube", Vec3::new(0.5, 64.0, -0.5));
            fire(&mut world);
            assert_eq!(events(&world), vec![FAIL, SMOKE]);
            assert!(spawned(&world).is_empty(), "nothing dropped");
            assert_eq!(summary(&mut world, P), vec![(0, "dirt".into(), 1)]);
            let EntityKind::Mob(mob) = &world.context_ref().entities.get(cube).unwrap().kind else {
                panic!("a mob");
            };
            assert!(
                mob.mob
                    .equipment
                    .get(plank_items::components::equippable::EquipmentSlot::Body)
                    .is_empty(),
                "the cube ate nothing"
            );
        });
    }

    /// 26.3 ignores the component entirely: a TNT item carrying an inline drop still
    /// primes. (The stack is put in the live contents directly: through NBT a 26.4-only
    /// component would lock the slot at decode in 26.3, which is the item codec's doing,
    /// not the dispenser's routing.)
    #[test]
    fn dispense_component_is_ignored_in_26_3() {
        let mut world = MemoryWorld::new();
        dispenser(&mut world, "north", &[(0, stack("tnt", 1))]);
        let tnt = custom(stack("tnt", 1), vec![unit(DispenseBehaviorKind::DropItem)]);
        block_entity::with_live(&mut world, P, |_, live| {
            if let Some(contents) = live.contents_mut() {
                set_quietly(contents, 0, ItemSlot::from_stack(tnt));
            }
        });
        fire(&mut world);
        assert_eq!(events(&world), vec![CLICK, SMOKE]);
        assert!(has_entity(&world, "minecraft:tnt"), "primed tnt");
        assert!(spawned(&world).is_empty(), "nothing dropped");
    }
}
