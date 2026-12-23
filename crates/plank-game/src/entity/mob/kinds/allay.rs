//! `minecraft:allay` (M11d AL): the species data, its codec and synched flags, the flying
//! controls, the item hand-over, dancing and duplication, and the vibration listener.
//!
//! **Saved keys** ([`AllayData`], [`KEYS`]): `Inventory` (always written: the one-slot item
//! list with a `Slot` byte per entry), `listener` (the vibration data: an optional current
//! event, the selector's optional event and tick, and the travel delay), and
//! `DuplicationCooldown` (a long; read back as any numeric tag).
//!
//! **Synched values** ([`sync_data`]): `DATA_DANCING` (a boolean, unset while false) and
//! `DATA_CAN_DUPLICATE` (a boolean, unset while true: the default).
//!
//! **Behaviour**:
//! - `Hooks::interact`: a dancing allay with an amethyst shard duplicates; an item given
//!   to an allay with an empty hand fills its main hand and makes the player liked; an
//!   empty hand on a holding allay takes the item back, throws out the inventory and
//!   forgets the player.
//! - `Hooks::ai_step`: heals one every ten ticks, stops dancing when the jukebox is gone,
//!   counts the duplication cooldown down.
//! - `Hooks::custom_server_ai_step`: the brain tick and activity update, then the
//!   vibration delivery and the dancing stop while panicking.
//! - `Hooks::move_control_tick`: the flying move control (max turn 20, hovering in
//!   place); `Hooks::overrides_travel` and `Hooks::travel`: `travelFlying`.
//! - [`on_note_block_play`] and [`on_jukebox_play`]: the game-event entry points the note
//!   block and jukebox code call (the GE seam is not in this tree; the listener state lives
//!   in the record, see [`ListenerData`]).

use plank_items::components::equippable::EquipmentSlot;
use plank_items::{ItemId, ItemStack};
use plank_nbt::{Compound, Tag};
use plank_types::{BlockPos, Vec3};

use super::super::sounds::{MobSoundSet, sound_id};
use super::super::spawn::{Finalize, SpawnGroupData};
use super::super::species::Species;
use super::super::state::AiNote;
use super::super::{Mob, MobCtx};
use crate::entity::ai::brain::memory::{Memories, MemoryId, MemoryValue};
use crate::entity::ai::{AiCx, MobAi};
use crate::entity::data::{DataValue, SynchedData, index};
use crate::entity::{EntityKind, EntityRef};
use crate::interaction::place_context::Hand;
use crate::interaction::use_on::{InteractionResult, SwingSource};
use crate::world::BlockWorld;

pub mod ai;

/// `Allay.ITEM_PICKUP_REACH`'s vertical extent (the base reach is (1, 0, 1)).
pub const ITEM_PICKUP_REACH_Y: f64 = 1.0;
/// `Allay.LIFTING_ITEM_ANIMATION_DURATION`.
pub const LIFTING_ITEM_ANIMATION_DURATION: f32 = 5.0;
/// `Allay.DANCING_LOOP_DURATION`.
pub const DANCING_LOOP_DURATION: f32 = 55.0;
/// `Allay.SPINNING_ANIMATION_DURATION`.
pub const SPINNING_ANIMATION_DURATION: f32 = 15.0;
/// `Allay.DUPLICATION_COOLDOWN_TICKS`.
pub const DUPLICATION_COOLDOWN_TICKS: i64 = 6000;
/// `Allay.NUM_OF_DUPLICATION_HEARTS`.
pub const NUM_OF_DUPLICATION_HEARTS: i32 = 3;
/// `Allay.MAX_NOTEBLOCK_DISTANCE`.
pub const MAX_NOTEBLOCK_DISTANCE: i32 = 1024;
/// The entity event of a duplicated allay (hearts).
pub const DUPLICATE_EVENT: i8 = 18;
/// `Allay.VibrationUser.VIBRATION_EVENT_LISTENER_RANGE`.
pub const VIBRATION_LISTENER_RANGE: i32 = 16;
/// The `jukebox_play` game event's notification radius (the jukebox listener's).
pub const JUKEBOX_NOTIFICATION_RADIUS: i32 = 10;
/// `Allay.THROW_SOUND_PITCHES`: the 16 pitches of the item-thrown sound.
pub const THROW_SOUND_PITCHES: [f32; 16] = [
    0.5625, 0.625, 0.75, 0.9375, 1.0, 1.0, 1.125, 1.25, 1.5, 1.875, 2.0, 2.25, 2.5, 3.0, 3.75, 4.0,
];

// =============================================================================================
// The vibration listener state
// =============================================================================================

/// `VibrationInfo`: one scheduled game event.
#[derive(Debug, Clone, PartialEq)]
pub struct VibrationInfo {
    /// The `minecraft:game_event` registry key.
    pub game_event: String,
    /// The distance from the event to the listener.
    pub distance: f32,
    /// Where the event happened.
    pub pos: Vec3,
    /// The source entity's UUID, if any.
    pub source: Option<u128>,
    /// The projectile owner's UUID, if any.
    pub projectile_owner: Option<u128>,
}

impl VibrationInfo {
    /// Reads a `VibrationInfo` compound (lenient: a missing part keeps the default).
    fn load(nbt: &Compound) -> Self {
        let pos = nbt.list("pos").map_or(Vec3::ZERO, |list| {
            let mut values = [0.0; 3];
            for (slot, tag) in values.iter_mut().zip(list) {
                if let Tag::Double(v) = tag {
                    *slot = *v;
                }
            }
            Vec3::new(values[0], values[1], values[2])
        });
        Self {
            game_event: nbt.string("game_event").unwrap_or_default().to_owned(),
            distance: nbt.float("distance").unwrap_or(0.0),
            pos,
            source: nbt.int_array("source").and_then(uuid_of),
            projectile_owner: nbt.int_array("projectile_owner").and_then(uuid_of),
        }
    }

    /// Writes the compound in the codec's order.
    fn save(&self) -> Compound {
        let mut out = Compound::new();
        out.insert("game_event", self.game_event.as_str());
        out.insert("distance", Tag::Float(self.distance));
        out.insert(
            "pos",
            Tag::List(vec![
                Tag::Double(self.pos.x),
                Tag::Double(self.pos.y),
                Tag::Double(self.pos.z),
            ]),
        );
        if let Some(source) = self.source {
            out.insert("source", uuid_tag(source));
        }
        if let Some(owner) = self.projectile_owner {
            out.insert("projectile_owner", uuid_tag(owner));
        }
        out
    }
}

/// A UUID as the four-int array tag.
#[allow(
    clippy::cast_possible_truncation,
    reason = "the UUID halves as Java ints"
)]
fn uuid_tag(uuid: u128) -> Tag {
    Tag::IntArray(vec![
        (uuid >> 96) as i32,
        (uuid >> 64) as i32,
        (uuid >> 32) as i32,
        uuid as i32,
    ])
}

/// A four-int UUID tag.
fn uuid_of(parts: &[i32]) -> Option<u128> {
    let [a, b, c, d] = parts else {
        return None;
    };
    Some(
        (u128::from(a.cast_unsigned()) << 96)
            | (u128::from(b.cast_unsigned()) << 64)
            | (u128::from(c.cast_unsigned()) << 32)
            | u128::from(d.cast_unsigned()),
    )
}

/// `VibrationSystem.Data`: the current vibration, the selector and the travel time.
#[derive(Debug, Clone, PartialEq)]
pub struct ListenerData {
    /// `currentVibration`.
    pub current: Option<VibrationInfo>,
    /// `selectionStrategy`'s candidate event.
    pub selector_event: Option<VibrationInfo>,
    /// `selectionStrategy`'s candidate tick (a fresh selector: -1).
    pub selector_tick: i64,
    /// `travelTimeInTicks`.
    pub event_delay: i32,
}

impl Default for ListenerData {
    fn default() -> Self {
        Self {
            current: None,
            selector_event: None,
            selector_tick: -1,
            event_delay: 0,
        }
    }
}

impl ListenerData {
    /// `VibrationSystem.Data.CODEC` read.
    fn load(&mut self, nbt: &Compound) {
        *self = Self::default();
        self.current = nbt.compound("event").map(VibrationInfo::load);
        if let Some(selector) = nbt.compound("selector") {
            self.selector_event = selector.compound("event").map(VibrationInfo::load);
            self.selector_tick = selector.long("tick").unwrap_or(-1);
        }
        self.event_delay = nbt.int("event_delay").unwrap_or(0).max(0);
    }

    /// `VibrationSystem.Data.CODEC` write: `event` only when there is one, then the selector
    /// and the always-written delay.
    fn save(&self, out: &mut Compound) {
        if let Some(event) = &self.current {
            out.insert("event", event.save());
        }
        let mut selector = Compound::new();
        if let Some(event) = &self.selector_event {
            selector.insert("event", event.save());
        }
        selector.insert("tick", self.selector_tick);
        out.insert("selector", selector);
        out.insert("event_delay", self.event_delay);
    }

    /// `VibrationSelector.addCandidate`: the new event replaces the candidate when none is
    /// there or it is nearer (same tick, lower distance, then higher frequency).
    fn add_candidate(&mut self, candidate: VibrationInfo, tick: i64) {
        let replace = match &self.selector_event {
            None => true,
            Some(_) if self.selector_tick != tick => false,
            Some(previous) => candidate.distance < previous.distance,
        };
        if replace {
            self.selector_event = Some(candidate);
            self.selector_tick = tick;
        }
    }
}

// =============================================================================================
// The record
// =============================================================================================

/// `Allay`'s fields.
#[derive(Debug, Clone, PartialEq)]
pub struct AllayData {
    /// `Inventory` (a one-slot `SimpleContainer`): the picked-up stack.
    pub inventory: Option<ItemStack>,
    /// `DATA_CAN_DUPLICATE`: true iff the duplication cooldown is 0.
    pub can_duplicate: bool,
    /// `DATA_DANCING`.
    pub dancing: bool,
    /// `jukeboxPos` (not saved).
    pub jukebox_pos: Option<BlockPos>,
    /// `duplicationCooldown` (saved).
    pub duplication_cooldown: i64,
    /// `listener` (saved).
    pub listener: ListenerData,
    /// `holdingItemAnimationTicks` (not saved).
    pub holding_item_animation_ticks: f32,
    /// `holdingItemAnimationTicks0` (not saved).
    pub holding_item_animation_ticks0: f32,
    /// `dancingAnimationTicks` (not saved).
    pub dancing_animation_ticks: f32,
    /// `spinningAnimationTicks` (not saved).
    pub spinning_animation_ticks: f32,
    /// `spinningAnimationTicks0` (not saved).
    pub spinning_animation_ticks0: f32,
}

impl Default for AllayData {
    fn default() -> Self {
        Self {
            inventory: None,
            // `defineSynchedData`: DATA_CAN_DUPLICATE starts true (the cooldown is 0).
            can_duplicate: true,
            dancing: false,
            jukebox_pos: None,
            duplication_cooldown: 0,
            listener: ListenerData::default(),
            holding_item_animation_ticks: 0.0,
            holding_item_animation_ticks0: 0.0,
            dancing_animation_ticks: 0.0,
            spinning_animation_ticks: 0.0,
            spinning_animation_ticks0: 0.0,
        }
    }
}

impl AllayData {
    /// `setDuplicationCooldown`: the cooldown and the synched can-duplicate flag.
    pub fn set_duplication_cooldown(&mut self, cooldown: i64) {
        self.duplication_cooldown = cooldown;
        self.can_duplicate = cooldown == 0;
    }

    /// `readAdditionalSaveData`'s species part.
    pub fn load(&mut self, nbt: &Compound) {
        self.inventory = read_inventory(nbt);
        self.listener = ListenerData::default();
        if let Some(listener) = nbt.compound("listener") {
            self.listener.load(listener);
        }
        let cooldown = numeric_long(nbt, "DuplicationCooldown").unwrap_or(0);
        self.set_duplication_cooldown(cooldown);
    }

    /// `addAdditionalSaveData`'s species part.
    pub fn save(&self, out: &mut Compound) {
        out.insert("Inventory", write_inventory(self.inventory.as_ref()));
        let mut listener = Compound::new();
        self.listener.save(&mut listener);
        out.insert("listener", listener);
        out.insert("DuplicationCooldown", self.duplication_cooldown);
    }

    /// `isDancing`.
    pub fn is_dancing(&self) -> bool {
        self.dancing
    }

    /// `isSpinning`: the dancing animation position in its loop below 15.
    pub fn is_spinning(&self) -> bool {
        self.dancing_animation_ticks % DANCING_LOOP_DURATION < SPINNING_ANIMATION_DURATION
    }
}

/// The NBT keys the kind's codec owns (not unknown keys of a loaded mob).
pub const KEYS: &[&str] = &["Inventory", "listener", "DuplicationCooldown"];

/// `ValueInput.getLong`-style numeric read: any numeric tag, floating ones truncated.
fn numeric_long(nbt: &Compound, key: &str) -> Option<i64> {
    #[allow(
        clippy::cast_possible_truncation,
        reason = "Java's (long) double saturates like Rust's cast"
    )]
    Some(match *nbt.get(key)? {
        Tag::Byte(v) => i64::from(v),
        Tag::Short(v) => i64::from(v),
        Tag::Int(v) => i64::from(v),
        Tag::Long(v) => v,
        Tag::Float(v) => f64::from(v) as i64,
        Tag::Double(v) => v as i64,
        _ => return None,
    })
}

/// `InventoryCarrier.readInventoryFromTag`: the stack of slot 0 (a slot out of range is
/// ignored), an undecodable entry skipped.
fn read_inventory(nbt: &Compound) -> Option<ItemStack> {
    for tag in nbt.list("Inventory").unwrap_or(&[]) {
        let Tag::Compound(compound) = tag else {
            continue;
        };
        let Ok(stack) = ItemStack::from_nbt(compound) else {
            continue;
        };
        if stack.is_empty() {
            continue;
        }
        if compound.byte("Slot").unwrap_or(0) == 0 {
            return Some(stack);
        }
    }
    None
}

/// `InventoryCarrier.writeInventoryToTag`: the list, empty when the container is (the
/// `Slot` byte of each entry).
fn write_inventory(stack: Option<&ItemStack>) -> Tag {
    let mut items = Vec::new();
    if let Some(stack) = stack
        && !stack.is_empty()
        && let Ok(mut compound) = stack.to_nbt()
    {
        compound.insert("Slot", Tag::Byte(0));
        items.push(Tag::Compound(compound));
    }
    Tag::List(items)
}

/// The allay fields of `cx` (a copy, to release the borrow).
fn data(cx: &MobCtx<'_>) -> AllayData {
    match &cx.mob().species {
        Species::Allay(data) => data.clone(),
        _ => AllayData::default(),
    }
}

/// Runs `f` on the allay fields of `mob`.
fn with_data<R>(mob: &mut Mob, f: impl FnOnce(&mut AllayData) -> R) -> Option<R> {
    if let Species::Allay(data) = &mut mob.species {
        Some(f(data))
    } else {
        None
    }
}

/// The main-hand stack.
fn main_hand(cx: &MobCtx<'_>) -> ItemStack {
    cx.mob().mob.equipment.get(EquipmentSlot::Mainhand).clone()
}

/// Writes a main-hand stack.
fn set_main_hand(cx: &mut MobCtx<'_>, stack: ItemStack) {
    super::super::pickup::replace_item_slot(cx, EquipmentSlot::Mainhand, stack);
    cx.mob_mut()
        .mob
        .ai_inbox
        .push(AiNote::Equipped(EquipmentSlot::Mainhand));
}

/// `Allay.wantsToPickUp`: a held item, `mob_griefing`, room in the inventory and the same
/// item (same potion contents).
pub fn wants_to_pick_up(cx: &MobCtx<'_>, stack: &ItemStack) -> bool {
    let held = main_hand(cx);
    !held.is_empty()
        && cx.rules().mob_griefing
        && inventory_can_add(cx, stack)
        && allay_considers_item_equal(&held, stack)
}

/// `Allay.allayConsidersItemEqual`: same item and the same potion contents component.
pub fn allay_considers_item_equal(a: &ItemStack, b: &ItemStack) -> bool {
    a.is_same_item(b)
        && a.get(plank_items::components::ComponentType::POTION_CONTENTS)
            == b.get(plank_items::components::ComponentType::POTION_CONTENTS)
}

/// `SimpleContainer.canAddItem` of the one-slot allay inventory: the slot is empty, or it
/// holds the same item with equal components and is not full. A partial merge is accepted;
/// the excess stays on the ground.
fn inventory_can_add(cx: &MobCtx<'_>, stack: &ItemStack) -> bool {
    match &data(cx).inventory {
        None => true,
        Some(held) => {
            held.is_same_item_same_components(stack) && held.count() < held.max_stack_size()
        }
    }
}

/// `InventoryCarrier.pickUpItem` for the allay: adds the whole stack to the inventory, takes
/// it from the item entity (`take`) and discards an emptied one.
pub fn pick_up_item(cx: &mut MobCtx<'_>, item_entity: i32) {
    let Some(stack) = item_stack(cx, item_entity) else {
        return;
    };
    if !wants_to_pick_up(cx, &stack) {
        return;
    }
    let count = stack.count();
    let Species::Allay(data) = &mut cx.mob_mut().species else {
        return;
    };
    let remainder = if let Some(held) = data.inventory.as_mut() {
        let room = held.max_stack_size() - held.count();
        let moved = room.min(count);
        held.grow(moved);
        count - moved
    } else {
        data.inventory = Some(stack.clone());
        0
    };
    let taken = count - remainder;
    super::super::pickup::finish_take(cx, item_entity, &stack, taken);
}

/// The stack of the item entity `id`.
fn item_stack(cx: &MobCtx<'_>, id: i32) -> Option<ItemStack> {
    match &cx.world.context_ref().entities.get(id)?.kind {
        EntityKind::Item(item) => Some(item.stack().clone()),
        _ => None,
    }
}

/// `Allay.canPickUpLoot`: not on the pickup cooldown and holding an item.
pub fn can_pick_up_loot(cx: &MobCtx<'_>, on_cooldown: bool) -> bool {
    !on_cooldown && !main_hand(cx).is_empty()
}

// =============================================================================================
// Synched values
// =============================================================================================

/// Writes the allay's synched values: the dancing flag (unset while false) and the
/// can-duplicate flag (unset while true, its default).
pub fn sync_data(type_id: i32, allay: &AllayData, data: &mut SynchedData) {
    // `set_typed` drops a value equal to the slot's default: dancing false and can-duplicate
    // true are never sent.
    if let Some(slot) = index(type_id, "DATA_DANCING") {
        data.set_typed(type_id, slot, DataValue::Boolean(allay.dancing));
    }
    if let Some(slot) = index(type_id, "DATA_CAN_DUPLICATE") {
        data.set_typed(type_id, slot, DataValue::Boolean(allay.can_duplicate));
    }
}

// =============================================================================================
// Behaviour
// =============================================================================================

/// `Allay.mobInteract`: duplicating, giving and taking an item, else the mob's default.
pub fn interact(cx: &mut MobCtx<'_>, player: i32, hand: Hand) -> InteractionResult {
    use crate::interaction::place_context::Hand as H;
    let Some(facts) = cx
        .world
        .players()
        .iter()
        .find(|facts| facts.entity_id == player)
        .copied()
    else {
        return InteractionResult::Pass;
    };
    let interaction_item = facts.hands[match hand {
        H::Main => 0,
        H::Off => 1,
    }];
    let held = main_hand(cx);
    let allay = data(cx);
    if allay.dancing
        && item_tagged(interaction_item, "minecraft:duplicates_allays")
        && allay.can_duplicate
    {
        duplicate_allay(cx);
        cx.entity_event(DUPLICATE_EVENT);
        if let Some(sound) = sound_id("minecraft:block.amethyst_block.chime") {
            cx.sound(sound, 2.0, 1.0);
        }
        cx.consume_held();
        return InteractionResult::Success(SwingSource::Client);
    }
    if held.is_empty() && interaction_item != ItemId::AIR {
        let given = cx.held_stack(player, hand).copy_with_count(1);
        set_main_hand(cx, given);
        cx.consume_held();
        if let Some(sound) = sound_id("minecraft:entity.allay.item_given") {
            cx.sound(sound, 2.0, 1.0);
        }
        cx.mob_mut().mob.ai_inbox.push(AiNote::SetMemory(
            MemoryId::LikedPlayer,
            MemoryValue::Uuid(facts.uuid),
            None,
        ));
        return InteractionResult::Success(SwingSource::Client);
    }
    if !held.is_empty() && hand == H::Main && interaction_item == ItemId::AIR {
        set_main_hand(cx, ItemStack::EMPTY);
        if let Some(sound) = sound_id("minecraft:entity.allay.item_taken") {
            cx.sound(sound, 2.0, 1.0);
        }
        swing_hand(cx, &held);
        let pos = cx.base().pos;
        if let Species::Allay(data) = &mut cx.mob_mut().species
            && let Some(stack) = data.inventory.take()
        {
            throw_out(cx, pos, stack);
        }
        cx.mob_mut()
            .mob
            .ai_inbox
            .push(AiNote::EraseMemory(MemoryId::LikedPlayer));
        cx.add_to_player(held);
        return InteractionResult::Success(SwingSource::Client);
    }
    super::super::breeding::interact(cx, player, hand)
}

/// `swing(MAIN_HAND, itemInHand.getInteractAnimation())`: the allay's arm, for its viewers.
fn swing_hand(cx: &mut MobCtx<'_>, held: &ItemStack) {
    let effects = &cx.mob().living.effects;
    let amplifier = |name: &str| {
        plank_data::effects::mob_effect_id(name).and_then(|id| effects.amplifier(u32::from(id)))
    };
    let swing = crate::combat::strength::swing_of(
        held,
        crate::combat::strength::SwingUse::Interact,
        amplifier("minecraft:haste"),
        amplifier("minecraft:conduit_power"),
        amplifier("minecraft:mining_fatigue"),
    );
    let started = cx
        .world
        .context()
        .entities
        .get_mut(cx.id)
        .is_some_and(|entity| crate::entity::start_swing(&mut entity.base, swing.duration));
    if started {
        cx.world.context().events.entities.push(
            crate::entity::events::EntityEvent::SwingAnimation {
                id: cx.id,
                hand: 0,
                kind: swing.kind,
                duration: swing.duration,
            },
        );
    }
}

/// Whether the item id is in the item tag `tag`.
fn item_tagged(item: ItemId, tag: &str) -> bool {
    plank_data::tags::registry_tag("minecraft:item", tag)
        .is_some_and(|t| t.contains(u32::from(item.raw())))
}

/// `BehaviorUtils.throwItem(thrower, stack, pos)` (the default velocity and hand height):
/// one item entity at the position with a small upward push.
fn throw_out(cx: &mut MobCtx<'_>, pos: Vec3, stack: ItemStack) {
    if stack.is_empty() {
        return;
    }
    let world = &mut *cx.world;
    {
        let context = world.context();
        let id = context.entity_ids.next();
        let random = &mut context.entity_random;
        let uuid = crate::util::uuid::insecure_uuid(random);
        let yaw = crate::entity::item::constructor_yaw(random);
        let _ = crate::entity::item::default_motion(random);
        let spec = crate::entity::item::SpawnSpec {
            pos: [pos.x, pos.y, pos.z],
            motion: [0.3, 0.3, 0.3],
            pickup_delay: crate::entity::item::DEFAULT_PICKUP_DELAY,
            thrower: None,
        };
        let entity = crate::entity::item::new_entity(id, uuid, stack, &spec, yaw);
        crate::entity::add_fresh_entity(world, entity);
    }
}

/// `Allay.duplicateAllay`: a new allay at this position, persistent, both cooldowns reset.
fn duplicate_allay(cx: &mut MobCtx<'_>) {
    let pos = cx.base().pos;
    let type_id = cx.type_id();
    let world = &mut *cx.world;
    let mut clone = super::super::spawn::create(world, type_id, pos);
    if let EntityKind::Mob(mob) = &mut clone.kind {
        mob.mob.persistence_required = true;
        if let Species::Allay(data) = &mut mob.species {
            data.set_duplication_cooldown(DUPLICATION_COOLDOWN_TICKS);
        }
    }
    super::super::spawn::sync_data(&mut clone);
    crate::entity::add_fresh_entity(world, clone);
    set_duplication_cooldown(cx, DUPLICATION_COOLDOWN_TICKS);
}

/// `setDuplicationCooldown` of the mob in `cx`, synched.
fn set_duplication_cooldown(cx: &mut MobCtx<'_>, cooldown: i64) {
    let type_id = cx.type_id();
    let updated = with_data(cx.mob_mut(), |data| {
        data.set_duplication_cooldown(cooldown);
        data.clone()
    });
    if let Some(data) = updated {
        sync_data(type_id, &data, &mut cx.base_mut().data);
    }
}

/// `Allay.setDancing`: on the server, with the allay's AI, and never starting while panicking.
pub fn set_dancing(cx: &mut MobCtx<'_>, dancing: bool) {
    let panicking = is_panicking(cx);
    if !dancing || !panicking {
        let type_id = cx.type_id();
        let updated = with_data(cx.mob_mut(), |data| {
            data.dancing = dancing;
            data.clone()
        });
        if let Some(data) = updated {
            sync_data(type_id, &data, &mut cx.base_mut().data);
        }
    }
}

/// `Allay.isPanicking`: the brain's panic memory, or a running panic goal.
fn is_panicking(cx: &MobCtx<'_>) -> bool {
    let brain = cx.mob().ai.as_deref().and_then(|ai| ai.brain.as_deref());
    brain.is_some_and(|brain| brain.memories.has(MemoryId::IsPanicking))
}

/// `Allay.shouldStopDancing`: no jukebox, too far from it, or the block is not one.
pub fn should_stop_dancing(cx: &MobCtx<'_>, jukebox: Option<BlockPos>) -> bool {
    let Some(jukebox) = jukebox else {
        return true;
    };
    let pos = cx.base().pos;
    let center = Vec3::new(
        f64::from(jukebox.x) + 0.5,
        f64::from(jukebox.y) + 0.5,
        f64::from(jukebox.z) + 0.5,
    );
    let dx = pos.x - center.x;
    let dy = pos.y - center.y;
    let dz = pos.z - center.z;
    dx * dx + dy * dy + dz * dz
        >= f64::from(JUKEBOX_NOTIFICATION_RADIUS) * f64::from(JUKEBOX_NOTIFICATION_RADIUS)
        || crate::blocks::families::state::name(cx.world.state(jukebox)) != "minecraft:jukebox"
}

/// `Allay.setJukeboxPlaying(jukebox, isPlaying)` of the stored allay `id`.
pub fn set_jukebox_playing(world: &mut dyn BlockWorld, id: i32, jukebox: BlockPos, playing: bool) {
    let Some(entity) = world.context().entities.get(id) else {
        return;
    };
    let EntityKind::Mob(mob) = &entity.kind else {
        return;
    };
    let Species::Allay(data) = &mob.species else {
        return;
    };
    let dancing = data.dancing;
    let jukebox_pos = data.jukebox_pos;
    let type_id = entity.base.type_id;
    let start = playing && !dancing;
    let stop = !playing && (jukebox_pos == Some(jukebox) || jukebox_pos.is_none());
    if !start && !stop {
        return;
    }
    let panicking = mob
        .ai
        .as_deref()
        .and_then(|ai| ai.brain.as_deref())
        .is_some_and(|brain| brain.memories.has(MemoryId::IsPanicking));
    if start && panicking {
        return;
    }
    let Some(entity) = world.context().entities.get_mut(id) else {
        return;
    };
    let EntityKind::Mob(mob) = &mut entity.kind else {
        return;
    };
    let Species::Allay(data) = &mut mob.species else {
        return;
    };
    if playing {
        data.jukebox_pos = Some(jukebox);
        data.dancing = true;
    } else {
        data.jukebox_pos = None;
        data.dancing = false;
    }
    let updated = data.clone();
    sync_data(type_id, &updated, &mut entity.base.data);
}

/// The allay ids whose eye is within `radius` of `pos` (a spatial query, not a store scan).
fn allays_near(world: &dyn BlockWorld, pos: BlockPos, radius: f64) -> Vec<i32> {
    let center = Vec3::new(
        f64::from(pos.x) + 0.5,
        f64::from(pos.y) + 0.5,
        f64::from(pos.z) + 0.5,
    );
    let box_pos: [f64; 6] = [
        center.x - radius,
        center.y - radius,
        center.z - radius,
        center.x + radius,
        center.y + radius,
        center.z + radius,
    ];
    let store = &world.context_ref().entities;
    store
        .query(&box_pos, |_| true)
        .into_iter()
        .filter_map(|entry| match entry {
            crate::entity::index::IndexEntry::Entity(id) => Some(id),
            crate::entity::index::IndexEntry::Player(_) => None,
        })
        .filter(|id| {
            let Some(entity) = store.get(*id) else {
                return false;
            };
            let EntityKind::Mob(mob) = &entity.kind else {
                return false;
            };
            if !matches!(mob.species, Species::Allay(_)) {
                return false;
            }
            let (_, _, eye) = super::super::scaled_dimensions(
                entity.base.type_id,
                &mob.species,
                false,
                super::super::scale_of(mob),
            );
            let eye_pos = Vec3::new(
                entity.base.pos.x,
                entity.base.pos.y + f64::from(eye),
                entity.base.pos.z,
            );
            let (dx, dy, dz) = (
                eye_pos.x - center.x,
                eye_pos.y - center.y,
                eye_pos.z - center.z,
            );
            dx * dx + dy * dy + dz * dz <= radius * radius
        })
        .collect()
}

/// The `note_block_play` game event at `pos` (the GE seam's entry point): every allay within
/// the 16-block listener range that can receive it hears the note block.
pub fn on_note_block_play(world: &mut dyn BlockWorld, pos: BlockPos) {
    for id in allays_near(world, pos, f64::from(VIBRATION_LISTENER_RANGE)) {
        on_vibration(world, id, "minecraft:note_block_play", pos, None);
    }
}

/// `jukebox_play` / `jukebox_stop_play` at `pos` (the jukebox listener): every allay within
/// the event's 10-block notification radius dances or stops.
pub fn on_jukebox_play(world: &mut dyn BlockWorld, pos: BlockPos, playing: bool) {
    for id in allays_near(world, pos, f64::from(JUKEBOX_NOTIFICATION_RADIUS)) {
        set_jukebox_playing(world, id, pos, playing);
    }
}

/// The vibration listener of allay `id`: validates and schedules `event` (the source
/// entity's UUID), returning whether it was accepted. `canReceiveVibration` asks the brain's
/// liked note block, which must be the event's block when one is remembered.
pub fn on_vibration(
    world: &mut dyn BlockWorld,
    id: i32,
    event: &str,
    pos: BlockPos,
    source: Option<u128>,
) -> bool {
    let Some(entity) = world.context_ref().entities.get(id) else {
        return false;
    };
    let EntityKind::Mob(mob) = &entity.kind else {
        return false;
    };
    let Species::Allay(data) = &mob.species else {
        return false;
    };
    if mob.mob.no_ai {
        return false;
    }
    // `getListenableEvents`: #minecraft:allay_can_listen (note_block_play only).
    if !listens_to(event) {
        return false;
    }
    let memories = mob
        .ai
        .as_deref()
        .and_then(|ai| ai.brain.as_deref())
        .map(|brain| &brain.memories);
    if let Some(memories) = memories
        && let Some(MemoryValue::GlobalPos {
            dimension,
            pos: liked,
        }) = memories.get(MemoryId::LikedNoteblockPosition)
    {
        let here = entity.base.block_pos();
        let dist = (here.x - liked.x)
            .abs()
            .max((here.y - liked.y).abs())
            .max((here.z - liked.z).abs());
        if *dimension != world.context_ref().environment.dimension
            || dist > MAX_NOTEBLOCK_DISTANCE
            || *liked != pos
        {
            return false;
        }
    }
    if data.listener.current.is_some() {
        return false;
    }
    let eye = crate::entity::mob::scaled_dimensions(
        entity.base.type_id,
        &mob.species,
        false,
        crate::entity::mob::scale_of(mob),
    )
    .2;
    let listener = Vec3::new(
        entity.base.pos.x,
        entity.base.pos.y + f64::from(eye),
        entity.base.pos.z,
    );
    let origin = Vec3::new(
        f64::from(pos.x) + 0.5,
        f64::from(pos.y) + 0.5,
        f64::from(pos.z) + 0.5,
    );
    let (dx, dy, dz) = (
        origin.x - listener.x,
        origin.y - listener.y,
        origin.z - listener.z,
    );
    #[allow(clippy::cast_possible_truncation, reason = "the codec reads a float")]
    let distance = ((dx * dx + dy * dy + dz * dz).sqrt()) as f32;
    let candidate = VibrationInfo {
        game_event: event.to_owned(),
        distance,
        pos: origin,
        source,
        projectile_owner: None,
    };
    let now = world.game_time();
    let Some(entity) = world.context().entities.get_mut(id) else {
        return false;
    };
    let EntityKind::Mob(mob) = &mut entity.kind else {
        return false;
    };
    if let Species::Allay(data) = &mut mob.species {
        data.listener.add_candidate(candidate, now);
        true
    } else {
        false
    }
}

/// Whether the allay listens to `event` (`#minecraft:allay_can_listen`).
pub fn listens_to(event: &str) -> bool {
    let Some(tag) =
        plank_data::tags::registry_tag("minecraft:game_event", "minecraft:allay_can_listen")
    else {
        return false;
    };
    let Some(registry) = plank_data::registry::static_registry("minecraft:game_event") else {
        return false;
    };
    let Some(id) = registry.id_of(event) else {
        return false;
    };
    tag.contains(id)
}

/// `VibrationSystem.Ticker.tick` of the mob in `cx`: picks the selector's candidate, counts
/// the travel time down and delivers the event at zero (a note block is heard then). The
/// brain's memories are passed when the caller has them (the brain is detached during the
/// mob tick); the delivery writes the heard note block there.
pub fn tick_listener(cx: &mut MobCtx<'_>, memories: Option<&mut Memories>) {
    let now = cx.game_time();
    let updated = with_data(cx.mob_mut(), |data| {
        let listener = &mut data.listener;
        if listener.current.is_none()
            && let Some(event) = listener.selector_event.clone()
            && listener.selector_tick < now
        {
            #[allow(clippy::cast_possible_truncation, reason = "the travel time is an int")]
            let travel = (event.distance.floor()) as i32;
            listener.current = Some(event);
            listener.event_delay = travel.max(0);
            listener.selector_event = None;
            listener.selector_tick = -1;
        }
        let mut deliver = None;
        if listener.current.is_some() && listener.event_delay > 0 {
            listener.event_delay -= 1;
        } else if let Some(event) = listener.current.take() {
            deliver = Some((event.game_event, event.pos));
        }
        deliver
    });
    let Some(Some((event, pos))) = updated else {
        return;
    };
    receive_vibration(cx, memories, &event, pos);
}

/// `Allay.VibrationUser.onReceiveVibration`: a note block play makes the allay hear it.
fn receive_vibration(cx: &mut MobCtx<'_>, memories: Option<&mut Memories>, event: &str, pos: Vec3) {
    let Some(memories) = memories else {
        return;
    };
    if event == "minecraft:note_block_play" {
        let block = BlockPos::new(floor(pos.x), floor(pos.y), floor(pos.z));
        ai::hear_noteblock(cx, memories, block);
    }
}

/// `Mth.floor` of a coordinate.
#[allow(clippy::cast_possible_truncation, reason = "vanilla's (int) cast")]
fn floor(value: f64) -> i32 {
    let truncated = value as i32;
    if value < f64::from(truncated) {
        truncated - 1
    } else {
        truncated
    }
}

// =============================================================================================
// The hook table
// =============================================================================================

/// `Allay`'s hooks: AL overrides only the hooks it implements.
pub struct Hooks;

impl super::d1::Hooks for Hooks {
    fn register_goals(&self, ai: &mut MobAi, type_id: i32) {
        ai::register_goals(ai, type_id);
    }

    fn check_spawn_rules(
        &self,
        _world: &dyn BlockWorld,
        _type_id: i32,
        _reason: crate::hooks::SpawnReason,
        _pos: BlockPos,
        _l: &mut dyn crate::loot::random::RandomSource,
    ) -> bool {
        // No SpawnPlacements entry: the type predicate is absent (always true).
        true
    }

    fn custom_server_ai_step(
        &self,
        cx: &mut AiCx<'_, '_>,
        brain: Option<&mut crate::entity::ai::brain::Brain>,
    ) {
        let Some(brain) = brain else {
            tick_listener(cx.mob, None);
            return;
        };
        brain.tick(cx);
        ai::update_activity(brain);
        let panicking = brain.memories.has(MemoryId::IsPanicking);
        // `Allay.tick`'s server tail: the vibration ticker and the panic check.
        tick_listener(cx.mob, Some(&mut brain.memories));
        if panicking {
            set_dancing(cx.mob, false);
        }
    }

    fn ai_step(&self, cx: &mut MobCtx<'_>) {
        ai_step(cx);
    }

    fn move_control_tick(
        &self,
        cx: &mut MobCtx<'_>,
        moves: &mut crate::entity::ai::control::MoveControl,
        jump: &mut crate::entity::ai::control::JumpControl,
        nav_done: bool,
    ) -> bool {
        let _ = (jump, nav_done);
        crate::entity::ai::goal::flying::flying_move_tick_with(
            cx,
            moves,
            crate::entity::ai::goal::flying::ALLAY_MAX_TURN,
            true,
        );
        true
    }

    fn interact(&self, cx: &mut MobCtx<'_>, player: i32, hand: Hand) -> InteractionResult {
        interact(cx, player, hand)
    }

    fn sounds(&self, mob: &Mob, _type_id: i32) -> MobSoundSet {
        sounds(mob)
    }

    fn before_hurt(
        &self,
        world: &mut dyn BlockWorld,
        id: i32,
        source: &crate::living::damage::DamageSource,
        amount: f32,
    ) -> Option<crate::living::damage::HurtOutcome> {
        let _ = amount;
        let entity = world.context_ref().entities.get(id)?;
        let direct = source.direct?;
        if is_liked_player_ctx(entity, world, direct) {
            return Some(crate::living::damage::HurtOutcome::default());
        }
        None
    }

    fn remove_when_far_away(
        &self,
        species: &Species,
        named: bool,
        tick_count: i32,
    ) -> Option<bool> {
        let _ = (named, tick_count);
        matches!(species, Species::Allay(_)).then_some(false)
    }

    fn overrides_travel(&self, mob: &Mob) -> bool {
        matches!(mob.species, Species::Allay(_))
    }

    fn travel(
        &self,
        world: &mut dyn BlockWorld,
        id: i32,
    ) -> Option<crate::entity::physics::movement::Landing> {
        travel(world, id)
    }

    fn finalize(
        &self,
        fin: &mut Finalize<'_, '_>,
        group: &mut SpawnGroupData,
        pos: Vec3,
        yaw: f32,
    ) {
        let _ = (pos, yaw);
        fin.generic(group);
    }
}

/// `isLikedPlayer` from the entity record and the world's players (a before-hurt check).
fn is_liked_player_ctx(
    entity: &crate::entity::Entity,
    world: &dyn BlockWorld,
    other: EntityRef,
) -> bool {
    let EntityRef::Player(player) = other else {
        return false;
    };
    let EntityKind::Mob(mob) = &entity.kind else {
        return false;
    };
    let Some(facts) = world
        .players()
        .iter()
        .find(|facts| facts.entity_id == player)
    else {
        return false;
    };
    mob.ai
        .as_deref()
        .and_then(|ai| ai.brain.as_deref())
        .is_some_and(|brain| {
            matches!(brain.memories.get(MemoryId::LikedPlayer),
                Some(MemoryValue::Uuid(liked)) if *liked == facts.uuid)
        })
}

/// `Allay.aiStep`'s species part: heal one every ten ticks, stop dancing when the jukebox is
/// gone (every 20 ticks), count the duplication cooldown down.
fn ai_step(cx: &mut MobCtx<'_>) {
    let (tick_count, alive) = (cx.base().tick_count, cx.is_alive());
    if alive && tick_count % 10 == 0 {
        let id = cx.id;
        super::super::living::with_living(cx.world, id, |state, ctx| {
            crate::living::damage::heal(state, ctx, 1.0);
        });
    }
    let allay = data(cx);
    if allay.dancing
        && should_stop_dancing(cx, allay.jukebox_pos)
        && tick_count % 20 == 0
        && let Some(data) = with_data(cx.mob_mut(), |data| {
            data.dancing = false;
            data.jukebox_pos = None;
            data.clone()
        })
    {
        let type_id = cx.type_id();
        sync_data(type_id, &data, &mut cx.base_mut().data);
    }
    if allay.duplication_cooldown > 0 {
        set_duplication_cooldown(cx, allay.duplication_cooldown - 1);
    }
}

/// The allay's sounds: the ambient depends on the main-hand item.
pub fn sounds(mob: &Mob) -> MobSoundSet {
    let with_item = !mob.mob.equipment.get(EquipmentSlot::Mainhand).is_empty();
    MobSoundSet {
        ambient: sound_id(if with_item {
            "minecraft:entity.allay.ambient_with_item"
        } else {
            "minecraft:entity.allay.ambient_without_item"
        }),
        hurt: sound_id("minecraft:entity.allay.hurt"),
        death: sound_id("minecraft:entity.allay.death"),
        step: None,
    }
}

/// `Allay.travel`: `travelFlying(input, getSpeed())`: move relative to the input, move, then
/// scale the motion (0.8 in water, 0.5 in lava, 0.91 in air).
pub fn travel(
    world: &mut dyn BlockWorld,
    id: i32,
) -> Option<crate::entity::physics::movement::Landing> {
    use crate::entity::physics::movement::{MoveFacts, MoverType};
    use crate::living::travel::move_relative;

    let (in_water, in_lava, input, speed, yaw) = {
        let entity = world.context_ref().entities.get(id)?;
        let first_tick = entity.base.tick_count <= 1;
        let lava = !first_tick
            && crate::entity::physics::fluid::lava_height(world.as_dyn(), id)
                .is_some_and(|height| height > 0.0);
        let EntityKind::Mob(mob) = &entity.kind else {
            return None;
        };
        let body = mob.mob.body;
        (
            entity.base.physics.in_water,
            lava,
            Vec3::new(
                f64::from(body.xxa),
                f64::from(body.yya),
                f64::from(body.zza),
            ),
            body.speed,
            entity.base.yaw,
        )
    };
    let mut motion = world.context_ref().entities.get(id)?.base.motion;
    // The factors are Java floats widened to double (`f64::from(0.91F)` is not 0.91).
    let (fluid_speed, factor) = if in_water {
        (0.02_f32, f64::from(0.8_f32))
    } else if in_lava {
        (0.02, 0.5)
    } else {
        (0.02, f64::from(0.91_f32))
    };
    let speed = if in_water || in_lava {
        fluid_speed
    } else {
        speed
    };
    motion = move_relative(motion, speed, input, yaw);
    // `setDeltaMovement(moveRelative(...))` before `move`: the collision response reads the
    // entity's motion.
    let entity = world.context().entities.get_mut(id)?;
    entity.base.motion = motion;
    let facts = MoveFacts::of(entity);
    let mut state = std::mem::take(&mut entity.base.physics);
    crate::entity::physics::movement::move_with(
        world,
        id,
        &mut state,
        &facts,
        MoverType::SelfMove,
        motion,
    );
    let entity = world.context().entities.get_mut(id)?;
    entity.base.physics = state;
    entity.base.motion = scale(entity.base.motion, factor);
    None
}

/// `Vec3.scale`: each component multiplied.
fn scale(v: Vec3, factor: f64) -> Vec3 {
    Vec3::new(v.x * factor, v.y * factor, v.z * factor)
}

/// `Allay.dropEquipment`'s species part after the shared equipment drop: the inventory
/// stacks, then the main-hand stack unless it prevents equipment drops or the shared drop
/// took it (its slot is cleared). The inventory is emptied.
pub fn capture_drops(
    world: &mut dyn BlockWorld,
    id: i32,
    out: &mut Vec<ItemStack>,
    cleared: &mut Vec<EquipmentSlot>,
) {
    let Some(entity) = world.context_ref().entities.get(id) else {
        return;
    };
    let EntityKind::Mob(mob) = &entity.kind else {
        return;
    };
    let Species::Allay(data) = &mob.species else {
        return;
    };
    if let Some(stack) = &data.inventory
        && !stack.is_empty()
    {
        out.push(stack.clone());
    }
    let held = mob.mob.equipment.get(EquipmentSlot::Mainhand).clone();
    // The equipment roll may have taken it already.
    if !cleared.contains(&EquipmentSlot::Mainhand)
        && !held.is_empty()
        && !crate::enchant::prevents_equipment_drop(&held)
    {
        out.push(held);
        cleared.push(EquipmentSlot::Mainhand);
    }
    if let Some(entity) = world.context().entities.get_mut(id)
        && let EntityKind::Mob(mob) = &mut entity.kind
        && let Species::Allay(data) = &mut mob.species
    {
        data.inventory = None;
    }
}

#[cfg(test)]
#[path = "allay/tests.rs"]
mod tests;
