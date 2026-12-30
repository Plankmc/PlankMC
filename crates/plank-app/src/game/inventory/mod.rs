//! The player's items in the game loop (M7 D19–D21, D24, D25): inventory, ender chest and
//! menus per player, the packets they produce, the drops they request and the equipment other
//! players see.
//!
//! * [`InventoryState`] lives on each [`Player`];
//! * [`handlers`] handles `set_carried_item`, `set_creative_mode_slot`, `container_click`,
//!   `container_close`, the hand swap, pick block and pick entity;
//! * [`equipment`] sends `set_equipment` / entity event 55 to the players tracking someone,
//!   with Paper's sanitising of shulker box, bundle and crossbow contents.
//!
//! Menu drops (clicks outside the window, `THROW`, a full inventory) are positioned and thrown
//! the way vanilla's `LivingEntity.createItemStackToDrop` does (`plank_game::entity::item::
//! player_drop`), with a pickup delay of 40 ticks and the player as thrower when thrown from
//! the hand. A packet handler's operation is delivered by [`deliver_now`]: like vanilla's
//! `LivingEntity.drop`, each drop swings the main hand for the viewers and spawns the item at
//! once, and each menu sound (equipment, bundles) plays at once, both at the point of the
//! operation where they happened (before the packets the operation sent afterwards). Drops of
//! a player who is leaving go through the world outbox ([`deliver_to`]) and spawn at the next
//! broadcast. The drop key and creative drops spawn at once through the item entities
//! (`ServerState::drop_from_player`).

pub(in crate::game) mod client_checks;
pub(crate) mod equipment;
pub(crate) mod handlers;
#[cfg(test)]
mod tests;

use std::collections::VecDeque;

use bytes::Bytes;
use plank_game::entity::EntityRef;
use plank_game::entity::item::{JavaRandom, player_drop};
use plank_game::inventory::ender::EnderItems;
use plank_game::inventory::persist::{LoadedItems, encode_items};
use plank_game::inventory::player::{ItemDrop, PlayerInventory};
use plank_game::loot::random::RandomSource;
use plank_game::menu::slot::Source;
use plank_game::menu::{MenuOutput, MenuPacket, PlayerMenus, PlayerState};
use plank_game::world::events::{SoundSource, WorldEvent, WorldEvents};
use plank_game::world::game_event::post_equip_event;
use plank_items::components::equippable::EquipmentSlot;
use plank_items::identity::StackIdentity;
use plank_items::registry::Holder;
use plank_items::{ItemSlot, ItemStack};
use plank_ports::{ConnectionId, PlayerItems};
use plank_protocol::frame::{MAX_FRAME_LEN, MAX_UNCOMPRESSED_LEN};
use plank_protocol::packets::play::block::sound_coord;
use plank_protocol::packets::play::{
    ContainerClose, ContainerSetContent, ContainerSetData, ContainerSetSlot, SetCursorItem,
    SetPlayerInventory, Sound, SoundEventRef,
};
use plank_protocol::types::{EncodedStack, VarInt};
use plank_types::GameMode;
use plank_types::log_text;
use tracing::warn;

use super::ServerState;
use super::player::Player;

/// Eye height of a standing player (1.62f widened, like `getEyeY`).
const EYE_HEIGHT: f64 = 1.620_000_004_768_371_6;

/// Where a packet puts a stack.
#[derive(Clone, Copy)]
enum Place {
    /// On the cursor.
    Cursor,
    /// A slot of the menu with this container id.
    Slot(i32, i16),
    /// A slot of the player's inventory (`set_player_inventory`).
    Inventory(i32),
}

impl std::fmt::Display for Place {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Cursor => f.write_str("the cursor"),
            Self::Slot(container, slot) => write!(f, "container {container} slot {slot}"),
            Self::Inventory(slot) => write!(f, "inventory slot {slot}"),
        }
    }
}

/// What building a large stack came to.
#[derive(Debug, Clone, Copy)]
enum Measured {
    /// Its encoded length.
    Length(usize),
    /// It is over what any packet carries.
    OverLimit,
}

impl Measured {
    /// Whether a packet with the stack is certainly larger than a frame.
    fn is_over_a_frame(self) -> bool {
        match self {
            Self::Length(len) => len > MAX_FRAME_LEN,
            Self::OverLimit => true,
        }
    }
}

/// A player's items and menus.
#[derive(Debug)]
pub(crate) struct InventoryState {
    /// Inventory and equipment.
    pub items: PlayerInventory,
    /// Ender chest.
    pub ender: EnderItems,
    /// Window 0 and the open menu.
    pub menus: PlayerMenus,
    /// `lastEquipmentItems`: what the trackers were last told, in `EquipmentSlot` order.
    pub(crate) last_equipment: [ItemStack; 8],
    /// The player's random (`Entity.random`) for drop velocities.
    random: JavaRandom,
    /// Whether the log already named a slot this player was not shown.
    warned_oversized: bool,
    /// The slots of window 0, one bit each, whose stack was left out the last time it was
    /// to be sent.
    unshown: u64,
    /// What building the large stacks of this player's menus came to, oldest first, so they
    /// are not built again for nothing.
    measured: VecDeque<(StackIdentity, Measured)>,
    /// The stacks with components the player last took out of a creative slot, oldest first
    /// (at most [`LET_GO_STACKS`]): the client may put one back however large it is.
    let_go: VecDeque<ItemStack>,
}

impl InventoryState {
    /// What was remembered of `stack`, unchanged since: see [`InventoryState::measured`].
    fn remembered(&self, stack: &ItemStack) -> Option<Measured> {
        self.measured
            .iter()
            .find(|(identity, _)| identity.is_of(stack))
            .map(|(_, measured)| *measured)
    }

    fn remember(&mut self, stack: &ItemStack, measured: Measured) {
        self.measured.retain(|(identity, _)| !identity.is_gone());
        if self.measured.len() >= MEASURED_STACKS {
            self.measured.pop_front();
        }
        self.measured
            .push_back((StackIdentity::of(stack), measured));
    }

    /// The slot of window 0 that shows what is sent to `place`.
    fn window_slot(&self, place: Place) -> Option<usize> {
        let index = match place {
            Place::Cursor => return None,
            Place::Slot(0, slot) => return usize::try_from(slot).ok(),
            Place::Slot(_, slot) => {
                let slots = &self.menus.open_menu()?.core.slots;
                let slot = slots.get(usize::try_from(slot).ok()?)?;
                (slot.source == Source::Inventory).then_some(slot.index)?
            }
            Place::Inventory(index) => usize::try_from(index).ok()?,
        };
        let slots = &self.menus.inventory.core.slots;
        slots
            .iter()
            .position(|slot| slot.source == Source::Inventory && slot.index == index)
    }

    /// Notes whether what belongs at `place` was left out.
    fn note_shown(&mut self, place: Place, left_out: bool) {
        if let Some(slot) = self.window_slot(place) {
            self.unshown = self.unshown & !(1 << slot) | u64::from(left_out) << slot;
        }
    }

    /// The client itself put what is in window 0's `slot` there, so it knows it.
    pub(crate) fn client_filled(&mut self, slot: usize) {
        self.unshown &= !(1 << slot);
    }

    /// The stack of window 0's `slot`, if the client was not shown it and `new` replaces it
    /// with something else.
    pub(crate) fn unshown_stack(&self, slot: usize, new: &ItemStack) -> Option<ItemStack> {
        if self.unshown & (1 << slot) == 0 {
            return None;
        }
        self.window_stack(slot).filter(|current| current != new)
    }

    /// The stack of window 0's `slot`, if it holds one.
    fn window_stack(&self, slot: usize) -> Option<ItemStack> {
        let menu = &self.menus.inventory;
        let at = menu.core.slots.get(slot)?;
        let stack = match at.source {
            Source::Inventory => self.items.stack(at.index)?,
            _ => match menu.local.get(at.index)? {
                ItemSlot::Stack(stack) => stack.clone(),
                _ => return None,
            },
        };
        (!stack.is_empty()).then_some(stack)
    }

    /// Notes that a creative change puts `new` where window 0's `slot` held something else.
    pub(crate) fn note_let_go(&mut self, slot: usize, new: &ItemStack) {
        // A stack without components is within every limit.
        let Some(old) = self
            .window_stack(slot)
            .filter(|old| !old.patch().is_empty() && old != new)
        else {
            return;
        };
        self.let_go.retain(|kept| *kept != old);
        if self.let_go.len() >= LET_GO_STACKS {
            self.let_go.pop_front();
        }
        self.let_go.push_back(old);
    }

    /// The stacks with components the player holds in window 0 or lately took out of it.
    fn kept_stacks(&self) -> impl Iterator<Item = ItemStack> + '_ {
        let slots = 0..self.menus.inventory.core.slots.len();
        self.let_go
            .iter()
            .cloned()
            .chain(slots.filter_map(|slot| self.window_stack(slot)))
            .filter(|kept| !kept.patch().is_empty())
    }

    /// Whether some kept stack is of the item with the wire id `item`.
    pub(crate) fn keeps_item(&self, item: i32) -> bool {
        self.kept_stacks()
            .any(|kept| i32::from(kept.item().raw()) == item)
    }

    /// Whether `stack` is one the player holds or lately took out of a slot, whatever its
    /// count (a creative client splits stacks).
    pub(crate) fn keeps(&self, stack: &ItemStack) -> bool {
        self.kept_stacks()
            .any(|kept| kept.item() == stack.item() && kept.patch() == stack.patch())
    }

    /// The player's random (`Entity.random`).
    pub(crate) fn random(&mut self) -> &mut JavaRandom {
        &mut self.random
    }

    /// The state of a player whose items were loaded.
    pub fn new(items: LoadedItems, seed: u64) -> Self {
        Self {
            items: items.inventory,
            ender: items.ender,
            menus: PlayerMenus::new(),
            last_equipment: Default::default(),
            random: JavaRandom::new(seed.cast_signed()),
            warned_oversized: false,
            unshown: 0,
            measured: VecDeque::new(),
            let_go: VecDeque::new(),
        }
    }

    /// The encoded items for the save.
    pub fn save(&self, name: &str) -> Option<PlayerItems> {
        match encode_items(&self.items, &self.ender) {
            Ok(saved) => Some(PlayerItems {
                inventory: saved.inventory,
                ender_items: saved.ender_items,
                equipment: saved.equipment,
            }),
            Err(e) => {
                // Keeping the stored keys is safer than writing a partial inventory.
                warn!(
                    "Failed to encode the items of {}, keeping the stored ones: {e}",
                    log_text(name)
                );
                None
            }
        }
    }
}

/// The player facts menu operations need.
pub(crate) fn player_state(player: &Player) -> PlayerState {
    PlayerState {
        creative: player.game_mode() == GameMode::Creative,
        spectator: player.is_spectator(),
        present: !player.is_disconnected(),
        // Paper's `isImmobile`, its removed player included: one in the end credits.
        immobile: player.is_dead()
            || player.sleeping().is_some()
            || player.is_disconnected()
            || player.won_game(),
        levels: player.living().experience.level,
    }
}

/// A stack in its network form for the player who has it (menus, the inventory). What
/// others see of a stack is made with [`equipment::sanitized`].
#[allow(
    clippy::disallowed_methods,
    reason = "the owner's own view is the whole stack"
)]
pub(crate) fn encode_stack(stack: &ItemStack) -> EncodedStack {
    match plank_items::wire::encode_optional_stack(stack) {
        Ok(bytes) => EncodedStack::from_wire(Bytes::from(bytes)),
        Err(e) => {
            warn!("Failed to encode {stack:?}: {e}");
            EncodedStack::EMPTY
        }
    }
}

/// The most bytes a stack may take in a packet to its owner: the protocol's limit on a
/// packet, less room for the id and fields around the stack.
const MAX_SENT_STACK_LEN: usize = MAX_UNCOMPRESSED_LEN - 32;

#[cfg(test)]
thread_local! {
    /// The large stacks built for an owner on this thread (those over the limit included)
    /// and their bytes.
    static BUILT: std::cell::Cell<(usize, usize)> = const { std::cell::Cell::new((0, 0)) };
}

/// Counts a large stack built for its owner, for the tests.
fn count_built(bytes: usize) {
    #[cfg(test)]
    if bytes > MAX_FRAME_LEN {
        let (stacks, built) = BUILT.get();
        BUILT.set((stacks + 1, built + bytes));
    }
    #[cfg(not(test))]
    let _ = bytes;
}

/// The most large stacks remembered per player: more than one menu shows (an open double
/// chest with the inventory is 91 slots).
const MEASURED_STACKS: usize = 128;
/// How many stacks taken out of creative slots are remembered.
const LET_GO_STACKS: usize = 4;

/// Stacks longer than this are remembered: a shorter one's packet always fits a frame.
const REMEMBERED_FROM: usize = MAX_FRAME_LEN - 32;

/// The bytes a `var_int` of `value` takes.
fn var_int_len(value: i32) -> usize {
    let mut rest = value.cast_unsigned() >> 7;
    let mut len = 1;
    while rest != 0 {
        rest >>= 7;
        len += 1;
    }
    len
}

/// The bytes around the stack in a `container_set_slot`: the id, both numbers and the slot.
fn slot_head(container_id: VarInt, state_id: VarInt) -> usize {
    1 + var_int_len(container_id.0) + var_int_len(state_id.0) + 2
}

/// The stack as a packet to its owner carries it, `head` bytes of it around the stack.
/// `None` when no packet is to be sent: no packet can carry the stack (it is not built past
/// the limit), or it is known to be large and the connection has no room for it. The client
/// keeps what it last saw there.
#[allow(
    clippy::disallowed_methods,
    reason = "the owner's own view is the whole stack"
)]
fn sent_stack(player: &mut Player, stack: &ItemStack, head: usize) -> Option<EncodedStack> {
    // Nothing reaches a connection that is gone: no work for it.
    if player.is_disconnected() {
        return None;
    }
    let remembered = player.inventory().remembered(stack);
    match remembered {
        Some(Measured::OverLimit) => return None,
        Some(Measured::Length(len)) if !player.has_room(head + len) => return None,
        _ => {}
    }
    match plank_items::wire::encode_optional_stack_capped(stack, MAX_SENT_STACK_LEN) {
        Ok(Some(bytes)) => {
            count_built(bytes.len());
            if remembered.is_none() && bytes.len() > REMEMBERED_FROM {
                player
                    .inventory_mut()
                    .remember(stack, Measured::Length(bytes.len()));
            }
            Some(EncodedStack::from_wire(Bytes::from(bytes)))
        }
        Ok(None) => {
            count_built(MAX_SENT_STACK_LEN);
            player.inventory_mut().remember(stack, Measured::OverLimit);
            None
        }
        Err(e) => {
            warn!("Failed to encode {stack:?}: {e}");
            Some(EncodedStack::EMPTY)
        }
    }
}

/// What goes to `place` now: `built` if the connection takes it, else nothing, which is
/// noted and logged once per player. Ask right before sending.
fn offer(
    player: &mut Player,
    stack: &ItemStack,
    place: Place,
    built: Option<EncodedStack>,
    head: usize,
) -> Option<EncodedStack> {
    if player.is_disconnected() {
        return None;
    }
    let taken = built.filter(|built| player.has_room(head + built.as_bytes().len()));
    player.inventory_mut().note_shown(place, taken.is_none());
    if taken.is_none() && !std::mem::replace(&mut player.inventory_mut().warned_oversized, true) {
        warn!(
            "{}: {} at {place} not shown: very large contents",
            log_text(player.name()),
            stack.item().name()
        );
    }
    taken
}

/// [`sent_stack`], then [`offer`].
fn stack_for(
    player: &mut Player,
    stack: &ItemStack,
    place: Place,
    head: usize,
) -> Option<EncodedStack> {
    let built = sent_stack(player, stack, head);
    offer(player, stack, place, built, head)
}

/// Sends a menu's content. Content too large for one frame goes slot by slot, as Paper
/// sends it: every slot with the content's state id, and no carried stack. The stacks are
/// encoded one at a time, so no more than a frame and one stack are held here.
fn send_content(
    player: &mut Player,
    container_id: VarInt,
    state_id: VarInt,
    items: &[ItemStack],
    carried: &ItemStack,
) {
    // The ids, the state id and the list's length take at most this much.
    const HEAD: usize = 20;
    if player.is_disconnected() {
        return;
    }
    let head = slot_head(container_id, state_id);
    let mut size = HEAD;
    let mut encoded = Vec::with_capacity(items.len() + 1);
    for stack in items.iter().chain([carried]) {
        // A stack known to be larger than a frame settles it without being built.
        let remembered = player.inventory().remembered(stack);
        if remembered.is_some_and(Measured::is_over_a_frame) {
            size = usize::MAX;
            break;
        }
        let stack = sent_stack(player, stack, head);
        size = stack.as_ref().map_or(usize::MAX, |stack| {
            size.saturating_add(stack.as_bytes().len())
        });
        encoded.push(stack);
        if size > MAX_FRAME_LEN {
            break;
        }
    }
    if size <= MAX_FRAME_LEN
        && let Some(mut stacks) = encoded.iter().cloned().collect::<Option<Vec<_>>>()
        && let Some(carried) = stacks.pop()
    {
        for slot in (0_i16..).take(stacks.len()) {
            let place = Place::Slot(container_id.0, slot);
            player.inventory_mut().note_shown(place, false);
        }
        player.send(&ContainerSetContent {
            container_id,
            state_id,
            items: stacks,
            carried,
        });
        return;
    }
    // What was encoded to measure goes first; the rest is encoded as it goes.
    let mut encoded = encoded.into_iter();
    for (slot, stack) in (0_i16..).zip(items) {
        let built = encoded
            .next()
            .unwrap_or_else(|| sent_stack(player, stack, head));
        let place = Place::Slot(container_id.0, slot);
        if let Some(stack) = offer(player, stack, place, built, head) {
            player.send(&ContainerSetSlot {
                container_id,
                state_id,
                slot,
                stack,
            });
        }
    }
}

/// Sends menu packets to the player.
pub(crate) fn send_packets(player: &mut Player, packets: Vec<MenuPacket>) {
    for packet in packets {
        match packet {
            MenuPacket::SetContent {
                container_id,
                state_id,
                items,
                carried,
            } => send_content(
                player,
                VarInt(container_id),
                VarInt(state_id),
                &items,
                &carried,
            ),
            MenuPacket::SetSlot {
                container_id,
                state_id,
                slot,
                stack,
            } => {
                let head = slot_head(VarInt(container_id), VarInt(state_id));
                let place = Place::Slot(container_id, slot);
                if let Some(stack) = stack_for(player, &stack, place, head) {
                    player.send(&ContainerSetSlot {
                        container_id: VarInt(container_id),
                        state_id: VarInt(state_id),
                        slot,
                        stack,
                    });
                }
            }
            MenuPacket::SetCursor(stack) => {
                if let Some(stack) = stack_for(player, &stack, Place::Cursor, 1) {
                    player.send(&SetCursorItem { stack });
                }
            }
            MenuPacket::SetData {
                container_id,
                id,
                value,
            } => player.send(&ContainerSetData {
                container_id: VarInt(container_id),
                id,
                value,
            }),
            MenuPacket::SetPlayerInventory { slot, stack } => {
                let head = 1 + var_int_len(slot);
                if let Some(stack) = stack_for(player, &stack, Place::Inventory(slot), head) {
                    player.send(&SetPlayerInventory {
                        slot: VarInt(slot),
                        stack,
                    });
                }
            }
            // Resolved by the menu code before delivery.
            MenuPacket::OffHand => {}
            MenuPacket::Close { container_id } => player.send(&ContainerClose {
                container_id: VarInt(container_id),
            }),
        }
    }
}

/// `LivingEntity.createItemStackToDrop(stack, randomly = false, thrownFromHand)`: the stack
/// leaves from below the player's eyes with the look direction's velocity and a small random
/// spread; a stack thrown from the hand records the player as its thrower.
pub(crate) fn drop_event(player: &mut Player, drop: ItemDrop) -> WorldEvent {
    let pos = player.pos();
    let look = (player.yaw(), player.pitch());
    let thrower = drop.thrown_from_hand.then(|| player.uuid().as_u128());
    let spawn = player_drop(
        [pos.x, pos.y, pos.z],
        pos.y + EYE_HEIGHT,
        look,
        false,
        thrower,
        &mut player.inventory_mut().random,
    );
    WorldEvent::SpawnItem {
        pos: spawn.pos,
        stack: drop.stack,
        motion: Some(spawn.motion),
        pickup_delay: spawn.pickup_delay,
        thrower: spawn.thrower,
        owner: None,
        motion_drawn: true,
    }
}

fn award_at(award: &plank_game::menu::MenuAward) -> usize {
    match award {
        plank_game::menu::MenuAward::BrewedPotion { at, .. }
        | plank_game::menu::MenuAward::EnchantedItem { at, .. } => *at,
    }
}

/// What a menu operation did between its packets.
enum Effect {
    Drop(ItemDrop),
    Sound(plank_game::menu::MenuSound),
    Award(plank_game::menu::MenuAward),
}

impl ServerState {
    /// The equip game event of the player of `connection` for a `slot` that went from `old`
    /// to `new` (only the armor slots are told).
    pub(in crate::game) fn post_player_equip(
        &mut self,
        connection: ConnectionId,
        slot: EquipmentSlot,
        old: &ItemStack,
        new: &ItemStack,
    ) {
        // No listener in the level: no world view to build.
        if self.block_changes.context.game_events.is_empty() {
            return;
        }
        let Some(player) = self.players.get(&connection) else {
            return;
        };
        let wearer = EntityRef::Player(player.entity_id());
        post_equip_event(&mut self.level_blocks(), wearer, slot, old, new);
    }
}

/// Delivers what a packet handler's menu operation produced, in vanilla's order: the packets,
/// with each sound played and each drop spawned at once at the point where it happened (see
/// the module documentation).
pub(crate) fn deliver_now(state: &mut ServerState, connection: ConnectionId, out: MenuOutput) {
    let MenuOutput {
        packets,
        drops,
        drop_marks,
        sounds,
        refused_locked: _,
        awards,
        equips,
    } = out;
    for equip in equips {
        state.post_player_equip(connection, equip.slot, &equip.previous, &equip.new);
    }
    let end = packets.len();
    let mut effects: Vec<(usize, Effect)> = sounds
        .into_iter()
        .map(|sound| (sound.at.min(end), Effect::Sound(sound)))
        .collect();
    effects.extend(drops.into_iter().enumerate().map(|(i, drop)| {
        (
            drop_marks.get(i).map_or(end, |&m| m.min(end)),
            Effect::Drop(drop),
        )
    }));
    effects.extend(
        awards
            .into_iter()
            .map(|award| (award_at(&award).min(end), Effect::Award(award))),
    );
    // Stable: sounds before drops at the same point, each kind in its own order.
    effects.sort_by_key(|(at, _)| *at);
    let mut packets = packets.into_iter();
    let mut sent = 0;
    for (at, effect) in effects {
        let Some(player) = state.players.get_mut(&connection) else {
            return;
        };
        send_packets(player, packets.by_ref().take(at - sent).collect());
        sent = at;
        match effect {
            Effect::Sound(menu_sound) => {
                use plank_game::menu::{MenuPitch, MenuSoundPos};
                let feet = player.pos();
                let pos = match menu_sound.pos {
                    MenuSoundPos::Player => [feet.x, feet.y, feet.z],
                    MenuSoundPos::Block => {
                        let block = plank_game::living::tick::block_containing(
                            plank_types::Vec3::new(feet.x, feet.y, feet.z),
                        );
                        [
                            f64::from(block.x) + 0.5,
                            f64::from(block.y) + 0.5,
                            f64::from(block.z) + 0.5,
                        ]
                    }
                };
                let pitch = match menu_sound.pitch {
                    MenuPitch::Fixed(pitch) => pitch,
                    MenuPitch::Random { base, spread } => {
                        base + state.block_changes.context.random.next_float() * spread
                    }
                };
                let except = menu_sound.except_player.then_some(connection);
                let sound = match menu_sound.sound {
                    Holder::Reference(sound) => SoundEventRef::registry(sound.id()),
                    Holder::Direct(direct) => Some(SoundEventRef::Direct {
                        location: direct.sound_id,
                        fixed_range: direct.range,
                    }),
                };
                if let Some(sound) = sound {
                    play_sound_now_except(
                        state,
                        sound,
                        SoundSource::Players,
                        pos,
                        menu_sound.volume,
                        pitch,
                        except,
                    );
                }
            }
            Effect::Drop(drop) => menu_drop(state, connection, drop),
            Effect::Award(award) => deliver_award(state, connection, award),
        }
    }
    if let Some(player) = state.players.get_mut(&connection) {
        send_packets(player, packets.collect());
    }
}

/// One drop of a packet handler's menu operation (`LivingEntity.drop`): the swing (to self
/// too unless predicted), the item at once, then the statistics of a throw from the hand.
fn menu_drop(state: &mut ServerState, connection: ConnectionId, drop: ItemDrop) {
    let send_to_self = !drop.predicted;
    state
        .tracking
        .swing_drop(connection, send_to_self, &mut state.players);
    let Some(player) = state.players.get_mut(&connection) else {
        return;
    };
    let thrown = drop
        .thrown_from_hand
        .then(|| (drop.stack.item().name(), drop.stack.count()));
    let event = drop_event(player, drop);
    state.spawn_from_events(vec![event]);
    if let Some((item, count)) = thrown {
        state.award_drop(connection, item, count);
    }
}

/// Fires one menu award for the clicking player: the brewed or enchanted trigger, with
/// the enchant statistic for an enchantment.
fn deliver_award(
    state: &mut ServerState,
    connection: ConnectionId,
    award: plank_game::menu::MenuAward,
) {
    use plank_game::menu::MenuAward;

    use super::advancements::TriggerEvent;
    match award {
        MenuAward::BrewedPotion { item, potion, .. } => {
            state.trigger_now(
                connection,
                TriggerEvent::Facts {
                    trigger: plank_game::award::trigger::BREWED_POTION,
                    facts: Box::new(plank_game::award::TriggerFacts {
                        item: Some(item),
                        potion,
                        ..plank_game::award::TriggerFacts::default()
                    }),
                },
            );
        }
        MenuAward::EnchantedItem { item, levels, .. } => {
            state.award_stat(
                connection,
                plank_game::stat::StatKey::custom(plank_game::award::stat::ENCHANT_ITEM),
                1,
            );
            state.trigger_now(
                connection,
                TriggerEvent::Facts {
                    trigger: plank_game::award::trigger::ENCHANTED_ITEM,
                    facts: Box::new(plank_game::award::TriggerFacts {
                        item: Some(item),
                        levels: Some(levels),
                        ..plank_game::award::TriggerFacts::default()
                    }),
                },
            );
        }
    }
}

/// `level.playSound(null, ...)` now (equip sounds, `/give`'s pickup sound): the sound packet
/// to every player within its range (16 blocks, more when louder), in connection order.
pub(crate) fn play_sound_now(
    state: &mut ServerState,
    sound: u32,
    source: SoundSource,
    pos: [f64; 3],
    volume: f32,
    pitch: f32,
) {
    let Some(sound) = SoundEventRef::registry(sound) else {
        return;
    };
    play_sound_now_except(state, sound, source, pos, volume, pitch, None);
}

/// Like [`play_sound_now`], leaving out the player with connection `except` (vanilla
/// `Player.playSound`, which passes the player itself as the excepted entity).
pub(crate) fn play_sound_now_except(
    state: &mut ServerState,
    sound: SoundEventRef,
    source: SoundSource,
    pos: [f64; 3],
    volume: f32,
    pitch: f32,
    except: Option<ConnectionId>,
) {
    let range = crate::game::broadcast::sound_range(&sound, volume);
    let packet = Sound {
        sound,
        source: VarInt(source as i32),
        x: sound_coord(pos[0]),
        y: sound_coord(pos[1]),
        z: sound_coord(pos[2]),
        volume,
        pitch,
        seed: state.block_changes.next_seed(),
    };
    let mut ids: Vec<ConnectionId> = state
        .players
        .iter()
        .filter(|(id, player)| {
            if Some(**id) == except {
                return false;
            }
            let feet = player.pos();
            let (dx, dy, dz) = (feet.x - pos[0], feet.y - pos[1], feet.z - pos[2]);
            dx * dx + dy * dy + dz * dz < range * range
        })
        .map(|(id, _)| *id)
        .collect();
    ids.sort_unstable();
    for id in ids {
        if let Some(player) = state.players.get_mut(&id) {
            player.send(&packet);
        }
    }
}

/// Delivers what a menu operation produced without the game state at hand: packets now, drops
/// and equip sounds through the world outbox (a leaving player's drops, the tick's menu
/// broadcasts).
pub(crate) fn deliver_to(player: &mut Player, events: &mut WorldEvents, out: MenuOutput) {
    use plank_game::menu::{MenuPitch, MenuSoundPos};
    let MenuOutput {
        packets,
        drops,
        sounds,
        ..
    } = out;
    send_packets(player, packets);
    for drop in drops {
        let event = drop_event(player, drop);
        events.push(event);
    }
    let feet = player.pos();
    let self_id = Some(player.entity_id());
    for sound in sounds {
        let pos = match sound.pos {
            MenuSoundPos::Player => [feet.x, feet.y, feet.z],
            MenuSoundPos::Block => {
                let block = plank_game::living::tick::block_containing(plank_types::Vec3::new(
                    feet.x, feet.y, feet.z,
                ));
                [
                    f64::from(block.x) + 0.5,
                    f64::from(block.y) + 0.5,
                    f64::from(block.z) + 0.5,
                ]
            }
        };
        let pitch = match sound.pitch {
            MenuPitch::Fixed(pitch) => pitch,
            // Random pitches are drawn where the level random is at hand: clicks
            // (`deliver_now`). These paths carry drops and equipment sounds only.
            MenuPitch::Random { base, .. } => {
                debug_assert!(false, "a random-pitch menu sound outside a click");
                base
            }
        };
        let except = if sound.except_player { self_id } else { None };
        let volume = sound.volume;
        match sound.sound {
            Holder::Reference(sound) => events.push(WorldEvent::Sound {
                sound: sound.id(),
                source: SoundSource::Players,
                pos,
                volume,
                pitch,
                except,
            }),
            // The outbox carries the inline form too; the event draws the seed either way.
            Holder::Direct(direct) => events.push(WorldEvent::DirectSound {
                sound: plank_game::world::events::DirectSound {
                    location: direct.sound_id,
                    fixed_range: direct.range,
                },
                source: SoundSource::Players,
                pos,
                volume,
                pitch,
                except,
            }),
        }
    }
}

/// One player's container menu broadcast now: `containerMenu.broadcastChanges`
/// (the menu tick's slot diffs and the inventory listener, in that order).
pub(crate) fn broadcast_menu_now(state: &mut ServerState, connection: ConnectionId) {
    let mut out = MenuOutput::default();
    // A container menu lends its storage (M7 W4-M).
    super::containers::with_menus(state, connection, |menus, items, external, _| {
        menus.tick(items, external, &mut out);
    });
    let Some(player) = state.players.get_mut(&connection) else {
        return;
    };
    // Vanilla's inventory listener runs inside the broadcast, before each slot's update.
    super::recipes::inventory_changed(
        player,
        state
            .world
            .level_state
            .rules()
            .get_bool("show_advancement_messages"),
    );
    deliver_to(player, &mut state.block_changes.context.events, out);
}

/// D7 step 6b for items: each player's container menu broadcast (with Paper's window-0
/// resync while another menu is open), then equipment changes to the trackers.
pub(crate) fn tick(state: &mut ServerState) {
    let mut connections: Vec<ConnectionId> = state.players.keys().copied().collect();
    connections.sort_unstable();
    for connection in &connections {
        broadcast_menu_now(state, *connection);
    }
    // A player who picked an item up this tick is checked at the next tick, like vanilla
    // (its check runs before the pickup), so others see the item's removal first.
    let collectors = state.entities.take_collectors();
    for connection in connections {
        if !collectors.contains(&connection) {
            state.detect_equipment_updates(connection);
        }
    }
}

/// Vanilla's inventory tick of the items players carry, for the compasses
/// (`CompassItem.inventoryTick` through `Inventory.tick`): a tracked compass whose lodestone
/// is gone loses its target. It runs after the menu broadcast, like vanilla, so a changed slot
/// reaches the client with the next tick's `broadcastChanges`.
pub(crate) fn tick_compasses(state: &mut ServerState) {
    use plank_game::inventory::player::CONTAINER_SIZE;
    use plank_items::components::ComponentType;

    let mut carried: Vec<(ConnectionId, usize, ItemStack)> = Vec::new();
    for (&connection, player) in &state.players {
        let items = &player.inventory().items;
        for index in 0..CONTAINER_SIZE {
            if let Some(stack) = items.stack(index)
                && stack.get(ComponentType::LODESTONE_TRACKER).is_some()
            {
                carried.push((connection, index, stack));
            }
        }
    }
    if carried.is_empty() {
        return;
    }
    let mut changed: Vec<(ConnectionId, usize, ItemStack)> = Vec::new();
    {
        let mut world = state.level_blocks();
        for (connection, index, mut stack) in carried {
            let before = stack.clone();
            plank_game::interaction::compass::tick_tracker(&mut world, &mut stack);
            if stack != before {
                changed.push((connection, index, stack));
            }
        }
    }
    for (connection, index, stack) in changed {
        if let Some(player) = state.players.get_mut(&connection) {
            player.inventory_mut().items.set_stack(index, stack);
        }
    }
}

/// Paper's quit order (D21): the open container menu closes (its carried stack is dropped:
/// the player has disconnected) and the carried stack of window 0 is dropped, before the save.
pub(crate) fn before_quit_save(events: &mut WorldEvents, player: &mut Player) {
    let mut out = MenuOutput::default();
    let mut state = player_state(player);
    state.present = false;
    {
        let inv = player.inventory_mut();
        if inv.menus.open_menu().is_some() {
            inv.menus.close(&mut inv.items, None, &state, &mut out);
        }
        let carried = inv.menus.take_carried();
        if !carried.is_empty() {
            out.drops.push(ItemDrop {
                stack: carried,
                thrown_from_hand: false,
                predicted: true,
            });
        }
    }
    // The connection is gone: only the drops matter.
    out.packets.clear();
    deliver_to(player, events, out);
}

/// The open menu closes and window 0 is emptied into the inventory as for a player that is
/// still there, however it is leaving (a kick or a closed connection marks it disconnected
/// first): the stacks on the cursor and in the 2x2 grid stay with it.
pub(in crate::game) fn return_held_stacks(state: &mut ServerState, connection: ConnectionId) {
    let Some(leaving) = state
        .players
        .get_mut(&connection)
        .map(|player| player.swap_disconnected(false))
    else {
        return;
    };
    let mut out = MenuOutput::default();
    super::containers::close_previous_menu(state, connection, &mut out);
    if let Some(player) = state.players.get_mut(&connection) {
        let menu_state = player_state(player);
        let inv = player.inventory_mut();
        inv.menus.close(&mut inv.items, None, &menu_state, &mut out);
    }
    deliver_now(state, connection, out);
    if let Some(player) = state.players.get_mut(&connection)
        && leaving
    {
        player.swap_disconnected(true);
    }
}

/// After the quit save, vanilla's `Player.remove` closes window 0: the 2x2 grid's items are
/// dropped (they were not saved).
pub(crate) fn after_quit_save(events: &mut WorldEvents, player: &mut Player) {
    let grid = player.inventory_mut().menus.take_grid();
    let out = MenuOutput {
        drops: grid
            .into_iter()
            .map(|stack| ItemDrop {
                stack,
                thrown_from_hand: false,
                predicted: false,
            })
            .collect(),
        ..MenuOutput::default()
    };
    deliver_to(player, events, out);
}

/// Shutdown, in Paper's stop order (players saved, then disconnected, then the chunks):
/// the open menu closes as for a player who is gone, so its carried stack and inputs drop
/// as item entities at the player's feet — spawned now, before the chunk save that follows
/// in the shutdown sequence, so they survive in the world. Returning them to the inventory
/// instead would lose whatever did not fit, which was only logged.
pub(crate) fn before_shutdown_save(state: &mut ServerState, connection: ConnectionId) {
    let mut out = MenuOutput::default();
    if let Some(player) = state.players.get_mut(&connection) {
        let mut menu_state = player_state(player);
        menu_state.present = false;
        let inv = player.inventory_mut();
        if inv.menus.open_menu().is_some() {
            inv.menus.close(&mut inv.items, None, &menu_state, &mut out);
        }
        // Window 0's carried stack and grid.
        inv.menus.close(&mut inv.items, None, &menu_state, &mut out);
    }
    deliver_now(state, connection, out);
}
