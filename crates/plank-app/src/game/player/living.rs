//! The player living tick (M10 design D8, D24 living side, D26 sync, D33): the players'
//! `commonTick` part at the start of the entity phase, step 6b″ (per player in connection
//! order: the living tick, `set_health`, the synched living values, the touch of orbs), the
//! player requests of the entity outbox (hurt, push, ignite) applied in event order during the
//! drains (D23), and the packets of the living rules' events (Paper's lone `max_health`
//! snapshot at every health change, `damage_event`, `hurt_animation`, entity events, sounds,
//! effect updates, `hurtMarked`).
//!
//! The player's living state (D22) is loaded from the save when the player is placed
//! ([`Player::load_saved_living`]) and written back by [`Player::living_save_raw`]: the keys of
//! D22 are no longer owned by the stored document.
//!
//! The pushes between players move their server-side motion (D42); they run after the
//! server-side travel, from the moved box (M10b FX2, `player/movement.rs`). The item use
//! after the tick (flags, remainders, the chorus teleport and the cooldown) is FO's
//! `player/using.rs`; a death (`LivingEvent::Died`) and the body's removal go to
//! `player/death.rs` (D31).
//!
//! M10b (design B9, B16, B17, B29, B32–B36, B40–B47, W1a seams): the living context gives the
//! rules the player's UUID, pitch, eyes, known movement and inventory (ammunition); the living
//! events of shields, spears and the mace become packets (an item cooldown, a stopped use, a
//! sound to the others, a motion to the trackers only); the touch takes arrows after the orbs
//! (`entities::arrows`); the living tick counts down the impulse grace (the Riptide spin runs
//! after the server travel, `player/movement.rs`); the synched values carry the stuck arrows
//! and stingers (indices 12 and 13); the impulse context's keys are the living state's; the
//! save document gets the player's pearls (`player/pearls.rs`).

use crate::game::levels::holding_player;
use std::sync::Arc;

use crate::game::inventory::equipment::current_equipment;
use bytes::Bytes;
use plank_data::registry::static_registry;
use plank_game::attribute::equipment::apply_change;
use plank_game::enchant::EQUIPMENT_ORDER;
use plank_game::entity::EntityRef;
use plank_game::entity::item::{DEFAULT_PICKUP_DELAY, SpawnSpec};
use plank_game::interaction::rules::STANDING_EYE_HEIGHT;
use plank_game::inventory::use_state::AfterUse;
use plank_game::living::damage::DamageSource;
use plank_game::living::state::saved_keys;
use plank_game::living::tick::{self, HealthSync, PlayerBody, TickInput};
use plank_game::living::{
    Abilities, LivingCtx, LivingEvent, LivingEvents, LivingState, SourceEntity,
};
use plank_game::world::events::SoundSource;
use plank_game::world::{BlockWorld, PlayerFacts};
use plank_items::ItemStack;
use plank_items::components::equippable::EquipmentSlot;
use plank_nbt::Compound;
use plank_ports::ConnectionId;
use plank_protocol::packets::play::block::sound_coord;
use plank_protocol::packets::play::command::EntityEvent;
use plank_protocol::packets::play::entity::SetEntityMotion;
use plank_protocol::packets::play::recipe::OptionalVarInt;
use plank_protocol::packets::play::{
    AttributeSnapshot, Cooldown, DamageEvent, HurtAnimation, PlayerCombatEnd, PlayerCombatEnter,
    SetHealth, Sound, SoundEventRef, UpdateAttributes,
};
use plank_protocol::types::LpVec3;
use plank_protocol::types::VarInt;
use plank_protocol::{Encode, Packet, encode_packet};
use plank_types::{BlockPos, Identifier, TextComponent, Vec3};
use rustc_hash::FxHashMap;
use tracing::debug;

use super::super::ServerState;
use super::super::scoreboard::StatScoreChange;
use super::super::tracking::LivingData;
use super::{Player, StandUp, stand_up};
use plank_game::stat::{StatKey, custom};

/// At most this many moves are kept for the contact pass.
const MAX_MOVEMENTS: usize = 100;

/// The inventory slots the living rules see (hotbar and main inventory, M10b B33).
const INVENTORY_SLOTS: usize = 36;

/// What a player keeps beside its [`LivingState`]: the body (`Entity`'s fields), the
/// `set_health` memory and the accepted moves.
#[derive(Debug, Clone, Default)]
pub(in crate::game) struct Vitals {
    /// Fire, air, frozen ticks, fall distance, tick count, motion, location effects.
    pub body: PlayerBody,
    /// The last `set_health` sent (sentinels after a join or a respawn).
    pub health_sync: HealthSync,
    /// The moves accepted since the last living tick (`from`, `to`), for the contact pass.
    pub movements: Vec<(Vec3, Vec3)>,
    /// The moves accepted since the last fall check: from, to, whether the move was a jump
    /// (leaving the ground upwards), the client's ground flag after it, and whether the
    /// client's target was above the last good position (`movedUpwards`).
    pub(super) fall_moves: Vec<(Vec3, Vec3, bool, bool, bool)>,
    /// `getKnownMovement` (M10b B11, B46): the last accepted move's delta.
    pub known_movement: Vec3,
    /// Whether the saved living state was loaded.
    loaded: bool,
}

impl Vitals {
    /// Records an accepted move.
    pub(super) fn record_move(
        &mut self,
        from: Vec3,
        to: Vec3,
        jumped: bool,
        on_ground: bool,
        moved_upwards: bool,
    ) {
        if self.movements.len() >= MAX_MOVEMENTS {
            self.movements.remove(0);
        }
        self.movements.push((from, to));
        self.fall_moves
            .push((from, to, jumped, on_ground, moved_upwards));
        self.known_movement = Vec3::new(to.x - from.x, to.y - from.y, to.z - from.z);
    }
}

impl Player {
    /// The living memory beside the living state.
    pub(in crate::game) fn vitals(&self) -> &Vitals {
        &self.movement.vitals
    }

    /// The living memory beside the living state, mutable.
    pub(in crate::game) fn vitals_mut(&mut self) -> &mut Vitals {
        &mut self.movement.vitals
    }

    /// `hasClientLoaded` as the living rules read it: `player_loaded` arrived or the 60-tick
    /// fallback ran out, and the player is not waiting to respawn.
    pub(in crate::game) fn has_client_loaded(&self) -> bool {
        self.movement.has_client_loaded()
    }

    /// `readAdditionalSaveData` for the living state (D22): the stored keys become the living
    /// state (the attribute map through `AttributeMap::load`) and the body. A player who
    /// joined dead (saved with no health) stays dead: health 0 and the dead flag, with the
    /// death time held just below the body-removal tick so the first living ticks send the
    /// stored health and then remove the body, as a death in play does. Runs once, when the
    /// player is placed.
    pub(in crate::game) fn load_saved_living(&mut self) {
        if self.movement.vitals.loaded {
            return;
        }
        self.movement.vitals.loaded = true;
        if self.loaded_from_save()
            && let Some(raw) = self.raw.as_deref()
        {
            self.living = LivingState::from_nbt(raw);
            apply_saved_values(&mut self.living, raw, self.abilities.walk_speed);
            // `CraftPlayer.readExtraData`: a file without it keeps no level.
            self.keep_level = raw
                .compound("bukkit")
                .and_then(|bukkit| bukkit.boolean("keepLevel"))
                .unwrap_or(false);
            // `Player.readAdditionalSaveData`: a saved player without a seed draws one (a
            // player without a save keeps seed 0 until the first enchantment).
            if self.living.experience.seed == 0 {
                // A random of its own (seeded by the player's id) so that the draw does not
                // shift the sequence the player's other behaviour consumes.
                let (high, low) = self.uuid().as_u64_pair();
                let mut random =
                    plank_game::entity::item::JavaRandom::new((high ^ low).cast_signed());
                self.living.experience.seed = random.next_int_unbounded();
            }
        }
        if self.saved_dead {
            self.living.health = 0.0;
            self.living.dead = true;
            if self.living.death_time > 19 {
                self.living.death_time = 19;
            }
        }
    }

    /// The document a save hands to storage: the stored one with every key the living state
    /// owns ([`saved_keys`], D22) taken from the living state and the body (in place when the
    /// document had it, removed when the state has none).
    #[allow(
        clippy::unnecessary_wraps,
        reason = "the save request's `raw` field is optional"
    )]
    pub(in crate::game) fn living_save_raw(&self) -> Option<Arc<Compound>> {
        let mut doc = self.raw.as_deref().cloned().unwrap_or_default();
        let mut owned = Compound::new();
        self.living.write_nbt(&mut owned);
        for key in saved_keys() {
            match owned.get(key) {
                Some(tag) => {
                    doc.insert(key, tag.clone());
                }
                None => {
                    doc.remove(key);
                }
            }
        }
        self.write_official_keys(&mut doc);
        // A key no version writes any more: Paper drops it when it saves the player again.
        doc.remove("ignore_fall_damage_from_current_explosion");
        // M10b (B22): the player's ender pearls.
        super::pearls::write_pearls(&self.pearls, &mut doc);
        // M11c2 SC: the warden spawn tracker (its compound, as ServerPlayer saves it).
        self.warden_tracker.save(&mut doc);
        Some(Arc::new(doc))
    }

    /// The keys the official save always writes that no other writer here owns, and the
    /// removal of the two keys the load folds into the player's own state.
    fn write_official_keys(&self, doc: &mut Compound) {
        self.flags.write(doc);
        doc.insert("FallFlying", self.living.fall_flying);
        if !doc.contains_key("Brain") {
            let brain = Compound::new().with("memories", Compound::new());
            doc.insert("Brain", brain);
        }
        if !doc.contains_key("spawn_extra_particles_on_fall") {
            doc.insert("spawn_extra_particles_on_fall", false);
        }
        // A consumed `Team` is in the scoreboard now and `Bukkit.MaxHealth` in the
        // attributes; Paper writes neither back, and a key kept would undo a later change at
        // the next join. A team that does not exist keeps its key.
        if self.flags().team_joined {
            doc.remove("Team");
        }
        doc.remove("Bukkit.MaxHealth");
    }

    /// The abilities as the living rules read them (the player's own, which the game mode
    /// adjusted when it changed).
    pub(in crate::game) fn living_abilities(&self) -> Abilities {
        Abilities {
            invulnerable: self.abilities.invulnerable,
            flying: self.abilities.flying,
            may_fly: self.abilities.may_fly,
            instabuild: self.abilities.instabuild,
        }
    }
}

/// What the load of a player reads beside its living keys: the walking speed becomes the
/// movement speed's base, Paper's `Bukkit.MaxHealth` the maximum health's, and a saved glide
/// goes on.
fn apply_saved_values(living: &mut LivingState, raw: &Compound, walk_speed: f32) {
    if raw.compound("abilities").is_some() {
        living
            .attributes
            .set_base("minecraft:movement_speed", f64::from(walk_speed));
    }
    if let Some(max) = raw.double("Bukkit.MaxHealth") {
        living.attributes.set_base("minecraft:max_health", max);
        // A health that is no number reads as the maximum.
        let health = raw
            .float("Health")
            .filter(|health| !health.is_nan())
            .unwrap_or_else(|| living.max_health());
        living.health = health.clamp(0.0, living.max_health());
    }
    living.fall_flying = raw.boolean("FallFlying").unwrap_or(false);
}

/// The players behind damage sources, resolved on demand instead of as a list built before
/// the body: the context's own player as it was before its body ran (it is out of the map
/// and being changed), every other player as the map holds them at the call. Nothing changes
/// the map while the body runs (the world view does not hold it), so the others answer the
/// same at any point of the body.
pub(in crate::game) struct PlayerSources<'a> {
    /// The context's own player's entity id and its source before the body.
    pub(in crate::game) own: (i32, SourceEntity),
    /// The rest of the players, without the context's own (taken out).
    pub(in crate::game) players: &'a FxHashMap<ConnectionId, Player>,
    /// The list the old code built before the body, as the test oracle.
    #[cfg(test)]
    pub(in crate::game) oracle: &'a [(i32, SourceEntity)],
}

impl PlayerSources<'_> {
    /// The source of player entity `id`, or `None` when no player has it.
    fn get(&self, id: i32) -> Option<SourceEntity> {
        let answer = if id == self.own.0 {
            Some(self.own.1.clone())
        } else {
            self.players
                .values()
                .find(|player| player.entity_id() == id)
                .map(source_of)
        };
        #[cfg(test)]
        assert_eq!(
            answer,
            self.oracle
                .iter()
                .find(|(source, _)| *source == id)
                .map(|(_, source)| source.clone()),
            "the lazy player source differs from the old list (entity {id})"
        );
        answer
    }
}

/// The [`LivingCtx`] of a player: the level, its equipment (a snapshot in
/// [`EQUIPMENT_ORDER`]; changes are written back afterwards), its abilities, its position,
/// motion and load state, the players as damage sources, and the outbox. The living tick and
/// the player port (`entities::player_port`, M10b B9) both build it ([`PlayerCtx::new`]) and
/// write it back ([`PlayerCtx::finish`]).
#[allow(
    clippy::struct_excessive_bools,
    reason = "independent facts of the player"
)]
pub(in crate::game) struct PlayerCtx<'a> {
    world: &'a mut dyn BlockWorld,
    /// The player's scoreboard name.
    name: String,
    entity_id: i32,
    equipment: [ItemStack; 8],
    changed: Vec<(EquipmentSlot, ItemStack)>,
    abilities: Abilities,
    position: Vec3,
    yaw: f32,
    on_ground: bool,
    in_water: bool,
    client_loaded: bool,
    spectator: bool,
    /// The permanent `Invulnerable` flag.
    invulnerable: bool,
    silent: bool,
    sneaking: bool,
    has_shoulders: bool,
    /// The bed the player sleeps in.
    sleeping: Option<BlockPos>,
    /// A hurt woke it: the teleport out of the bed zeroes the motion before a knockback.
    woke: bool,
    motion: Vec3,
    motion_set: bool,
    /// The players behind damage sources, resolved on demand.
    sources: PlayerSources<'a>,
    events: LivingEvents,
    // M10b (B11, B33): the shooter's facts and the inventory (slots 0-35, a snapshot whose
    // changes are written back afterwards).
    uuid: u128,
    pitch: f32,
    /// The player's main arm is the right one (synched data 15: 1 right, 0 left).
    main_arm_is_right: bool,
    eyes: Vec3,
    known_movement: Vec3,
    inventory: Vec<ItemStack>,
    inventory_changed: Vec<(usize, ItemStack)>,
    /// M10b (B9, B16): the knockback direction replacing a stored direct entity's own (the
    /// player port's `HitKnockback::Direction`); `None`: the entity's own.
    direct_knockback: Option<(f64, f64)>,
}

impl<'a> PlayerCtx<'a> {
    /// The context of `player` over `world`, with its eyes at `eyes` and `sources` as the
    /// players behind damage sources ([`damage_sources`]).
    pub(in crate::game) fn new(
        world: &'a mut dyn BlockWorld,
        player: &Player,
        eyes: Vec3,
        sources: PlayerSources<'a>,
    ) -> Self {
        let vitals = &player.movement.vitals;
        let known_movement = plank_game::entity::riding::player_known_movement(
            &*world,
            player.entity_id(),
            player.vehicle(),
            vitals.known_movement,
        );
        Self {
            world,
            name: player.profile.name.clone(),
            entity_id: player.entity_id(),
            equipment: crate::game::inventory::equipment::current_equipment(player),
            changed: Vec::new(),
            abilities: player.living_abilities(),
            position: player.pos(),
            yaw: player.yaw(),
            // Vanilla's one `onGround` field: the travel's landing between
            // packets, else the client flag (see `Player::facts_on_ground`).
            on_ground: player.facts_on_ground(),
            in_water: vitals.body.was_touching_water,
            // `ServerPlayer.isInvulnerableTo` also covers a change of level: nothing hurts a
            // player on its way out of the end.
            client_loaded: player.has_client_loaded() && !player.awaiting_exit(),
            spectator: player.game_mode() == plank_types::GameMode::Spectator,
            invulnerable: player.flags().invulnerable,
            silent: player.flags().silent,
            sneaking: player.shift_key_down(),
            has_shoulders: !player.shoulders().is_empty(),
            sleeping: player.sleeping().map(|sleep| sleep.pos),
            woke: false,
            motion: vitals.body.motion,
            motion_set: false,
            sources,
            events: LivingEvents::new(),
            // M10b (B11, B33): the shooter's facts and the inventory.
            uuid: player.uuid().as_u128(),
            pitch: player.pitch(),
            main_arm_is_right: player.main_hand() == 1,
            eyes,
            known_movement,
            inventory: (0..INVENTORY_SLOTS)
                .map(|slot| player.inventory().items.client_view(slot))
                .collect(),
            inventory_changed: Vec::new(),
            direct_knockback: None,
        }
    }

    /// The knockback direction that replaces a stored direct entity's own (see the field).
    pub(in crate::game) fn with_direct_knockback(mut self, direction: Option<(f64, f64)>) -> Self {
        self.direct_knockback = direction;
        self
    }

    /// Writes the context's changes back into `player` (the motion a knockback set, unless
    /// `drop_motion`; the inventory, then the equipment) and returns the living events raised,
    /// in order.
    pub(in crate::game) fn finish(
        self,
        player: &mut Player,
        drop_motion: bool,
    ) -> Vec<LivingEvent> {
        let Self {
            changed,
            motion,
            motion_set,
            woke,
            mut events,
            inventory_changed,
            ..
        } = self;
        if woke {
            player.movement.vitals.body.motion = Vec3::default();
        }
        if motion_set && !drop_motion {
            // Only the knockbacks set the motion here; `knockback` also sets `hasImpulse`,
            // whose motion goes to the trackers at the next tracker pass (D37 amendment).
            let body = &mut player.movement.vitals.body;
            if body.motion != motion {
                body.sync_motion = true;
                // `LivingEntity.knockback`: `needsSync` (a hurt without one sets none).
                body.needs_sync = true;
            }
            body.motion = motion;
        }
        for (slot, stack) in inventory_changed {
            player
                .inventory_mut()
                .items
                .set(slot, plank_items::ItemSlot::from_stack(stack));
        }
        for (slot, stack) in changed {
            write_equipment(player, slot, stack);
        }
        events.take()
    }
}

/// The players as damage sources ([`source_of`]), in entity id order: the list the living
/// context used to build before every body, kept as the lazy sources' test oracle.
#[cfg(test)]
pub(in crate::game) fn damage_sources<'p>(
    players: impl IntoIterator<Item = &'p Player>,
) -> Vec<(i32, SourceEntity)> {
    let mut sources: Vec<(i32, SourceEntity)> = players
        .into_iter()
        .map(|player| (player.entity_id(), source_of(player)))
        .collect();
    sources.sort_unstable_by_key(|(id, _)| *id);
    sources
}

impl LivingCtx for PlayerCtx<'_> {
    fn entity_id(&self) -> i32 {
        self.entity_id
    }

    fn invulnerable(&self) -> bool {
        self.invulnerable
    }

    fn is_silent(&self) -> bool {
        self.silent
    }

    fn scoreboard_name(&self) -> Option<&str> {
        Some(&self.name)
    }

    fn world(&mut self) -> &mut dyn BlockWorld {
        self.world
    }

    fn equipment(&self, slot: EquipmentSlot) -> &ItemStack {
        let index = EQUIPMENT_ORDER.iter().position(|s| *s == slot).unwrap_or(0);
        &self.equipment[index]
    }

    fn abilities(&self) -> Abilities {
        self.abilities
    }

    fn is_spectator(&self) -> bool {
        self.spectator
    }

    fn sneaking(&self) -> bool {
        self.sneaking
    }

    fn has_shoulder_entities(&self) -> bool {
        self.has_shoulders
    }

    fn is_sleeping(&self) -> bool {
        self.sleeping.is_some()
    }

    fn stop_sleeping(&mut self) {
        let Some(bed) = self.sleeping.take() else {
            return;
        };
        let stand = stand_up(self.world, bed, self.position, self.yaw, self.pitch);
        self.position = stand.pos;
        self.yaw = stand.yaw;
        self.pitch = stand.pitch;
        self.eyes = Vec3::new(stand.pos.x, stand.pos.y + STANDING_EYE_HEIGHT, stand.pos.z);
        self.motion = Vec3::default();
        self.woke = true;
        self.events.push(LivingEvent::StoppedSleeping {
            pos: stand.pos,
            yaw: stand.yaw,
            pitch: stand.pitch,
        });
    }

    fn events(&mut self) -> &mut LivingEvents {
        &mut self.events
    }

    fn position(&self) -> Vec3 {
        self.position
    }

    fn yaw(&self) -> f32 {
        self.yaw
    }

    fn motion(&self) -> Vec3 {
        self.motion
    }

    fn set_motion(&mut self, motion: Vec3) {
        self.motion = motion;
        self.motion_set = true;
    }

    fn on_ground(&self) -> bool {
        self.on_ground
    }

    fn in_water(&self) -> bool {
        self.in_water
    }

    fn client_loaded(&self) -> bool {
        self.client_loaded
    }

    fn set_equipment(&mut self, slot: EquipmentSlot, stack: ItemStack) {
        if let Some(index) = EQUIPMENT_ORDER.iter().position(|s| *s == slot) {
            self.equipment[index] = stack.clone();
        }
        self.changed.push((slot, stack));
    }

    fn source_entity(&mut self, entity: EntityRef) -> Option<SourceEntity> {
        match entity {
            EntityRef::Player(id) => self.sources.get(id),
            EntityRef::Stored(id) => {
                // A queued hurt may name an entity that has left since (`departed`).
                let context = self.world.context_ref();
                let stored = context
                    .entities
                    .get(id)
                    .or_else(|| context.events.entities.departed(id))?;
                let hurt_knockback = self
                    .direct_knockback
                    .or_else(|| plank_game::entity::projectile::hurt_knockback(stored));
                let living = u16::try_from(stored.base.type_id)
                    .ok()
                    .and_then(plank_data::entities::entity_type)
                    .is_some_and(plank_data::entities::EntityType::is_living);
                let held_item_name = match &stored.kind {
                    plank_game::entity::EntityKind::Mob(mob) => {
                        custom_item_name(mob.mob.equipment.get(EquipmentSlot::Mainhand))
                    }
                    _ => None,
                };
                Some(SourceEntity {
                    position: stored.base.pos,
                    living,
                    player: false,
                    creative: false,
                    name: crate::game::entities::record_display_name(stored)
                        .unwrap_or_else(|| TextComponent::text("")),
                    held_item_name,
                    weapon: plank_game::entity::projectile::weapon_of(stored),
                    hurt_knockback,
                    using_other_item: false,
                })
            }
        }
    }

    fn uuid(&self) -> u128 {
        self.uuid
    }

    fn pitch(&self) -> f32 {
        self.pitch
    }

    fn main_arm_is_right(&self) -> bool {
        self.main_arm_is_right
    }

    fn eye_position(&self) -> Vec3 {
        self.eyes
    }

    fn known_movement(&self) -> Vec3 {
        self.known_movement
    }

    fn inventory_item(&self, slot: usize) -> &ItemStack {
        self.inventory
            .get(slot)
            .unwrap_or_else(|| plank_game::living::empty_stack())
    }

    fn set_inventory_item(&mut self, slot: usize, stack: ItemStack) {
        if let Some(target) = self.inventory.get_mut(slot) {
            *target = stack.clone();
            self.inventory_changed.push((slot, stack));
        }
    }
}

/// A player as a damage source: position, game mode, display name, the main hand's name
/// when it has a custom one (`death.attack.*.item`), the weapon and whether it is using an
/// item other than the weapon (M10b B41: `getActiveItem` is then the used item, so the
/// weapon does not disable a shield).
pub(in crate::game) fn source_of(player: &Player) -> SourceEntity {
    let weapon = player.main_hand_stack();
    let held_item_name = custom_item_name(&weapon);
    SourceEntity {
        position: player.pos(),
        living: true,
        player: true,
        creative: player.game_mode() == plank_types::GameMode::Creative,
        name: crate::game::chat::display_name(player.name(), player.uuid()),
        held_item_name,
        weapon,
        hurt_knockback: None,
        using_other_item: using_other_item(player),
    }
}

/// The display name of a weapon with a custom name (the `.item` death messages).
pub(in crate::game) fn custom_item_name(weapon: &ItemStack) -> Option<TextComponent> {
    (!weapon.is_empty() && weapon.has(plank_items::ComponentType::CUSTOM_NAME))
        .then(|| crate::game::commands::arguments::display_name(weapon))
}

/// Whether `player` is using an item that is not its main-hand stack (`getActiveItem` is
/// the use item while using, the main hand otherwise): an off-hand use.
fn using_other_item(player: &Player) -> bool {
    let use_state = &player.living.use_state;
    use_state.is_using() && use_state.slot() != EquipmentSlot::Mainhand
}

/// `LivingEntity.entityEventForEquipmentBreak`: the entity event of a broken item in `slot`
/// (the domain's mapping: 47 main hand, 48 off hand, 49 head, 50 chest, 51 legs, 52 feet,
/// 65 body, 68 saddle; `LivingEntity` 3885-3896, the same in 26.4).
pub(in crate::game) fn break_event(slot: EquipmentSlot) -> i8 {
    plank_game::living::damage::break_event(slot)
}

/// Writes a changed equipment slot into the player's inventory.
pub(in crate::game) fn write_equipment(player: &mut Player, slot: EquipmentSlot, stack: ItemStack) {
    let items = &mut player.inventory_mut().items;
    let index = match slot {
        EquipmentSlot::Mainhand => {
            items.set_main_hand(stack);
            return;
        }
        EquipmentSlot::Offhand => 40,
        EquipmentSlot::Feet => 36,
        EquipmentSlot::Legs => 37,
        EquipmentSlot::Chest => 38,
        EquipmentSlot::Head => 39,
        EquipmentSlot::Body => 41,
        EquipmentSlot::Saddle => 42,
    };
    items.set(index, plank_items::ItemSlot::from_stack(stack));
}

impl Player {
    /// A tick in an erupting geyser: the fall the player accumulated is cut to one block
    /// and, when `launch` and the server-side upward motion is below `max_motion_y`, the
    /// motion rises. The client launches itself, so no velocity is sent.
    pub(in crate::game) fn lift_in_geyser(&mut self, launch: bool, max_motion_y: f64) {
        let motion_y = self.movement.vitals.body.motion.y;
        super::gliding::check_fall_distance_accumulation(&mut self.living, motion_y);
        if launch && motion_y < max_motion_y {
            // A float in the official source.
            self.movement.vitals.body.motion.y += f64::from(0.2_f32);
        }
    }

    /// The synched living values of the player now (D33).
    pub(in crate::game) fn living_data(&self) -> LivingData {
        let effects = self.living.effects.data();
        LivingData {
            arrow_count: self.living.arrow_count,
            stinger_count: self.living.stinger_count,
            health: self.living.health,
            absorption: self.living.absorption,
            air: self.living.air,
            ticks_frozen: self.living.ticks_frozen,
            // The flag follows the ticks left after the tick's own countdown, where an
            // invulnerable player, capped at 1, has none; a visual fire override wins.
            on_fire: self
                .flags
                .visual_fire
                .unwrap_or(self.living.fire_ticks > i32::from(self.abilities.invulnerable)),
            // `ServerPlayer.updateInvisibilityStatus`: a spectator is always invisible.
            invisible: effects.invisible || self.flags.invisible || self.is_spectator(),
            glowing: effects.glowing || self.flags.glowing,
            score: self.living.experience.score,
        }
    }
}

/// Entity event 9: the use finished (`ServerPlayer.completeUsingItem`).
const USE_FINISHED_EVENT: i8 = 9;

impl ServerState {
    /// D8 (a): every player's `commonTick` part (`invulnerable_time − 1`,
    /// `damage_cooldown − 1`, `++tickCount`) for the players in the level, at the start of
    /// the entity phase.
    pub(in crate::game) fn players_common_tick(&mut self) {
        // M10b FX2: the players' motion marks and synched data as Paper's tracker pass sends
        // them, before the entity phase.
        self.tracking
            .sync_players_before_phase(&mut self.players, &self.world.chunks);
        // `ServerPlayer.doTick`: the time statistics, applied after the loop through the
        // award path (the players are borrowed by it). TIME_SINCE_REST is awarded one per
        // awake tick; the phantom spawner reads the same timer (`PlayerRest`).
        let mut changes: Vec<(ConnectionId, StatKey, StatScoreChange)> = Vec::new();
        let mut watchers: Vec<ConnectionId> = Vec::new();
        for (connection, player) in &mut self.players {
            if player.camera().is_some() {
                watchers.push(*connection);
            }
            // A player out of its level (a removed body, the end credits) has no
            // `commonTick` (`ServerLevel` calls it for the level's entities only) and, in
            // Paper, no `doTick`: its tick count, invulnerable time and statistics stand.
            if (player.living.dead && player.body_removed()) || player.won_game() {
                continue;
            }
            tick::common_tick(&mut player.living);
            tick::common_tick_body(&mut player.movement.vitals.body);
            changes.push((
                *connection,
                StatKey::custom(custom::PLAY_TIME),
                StatScoreChange::Add(1),
            ));
            changes.push((
                *connection,
                StatKey::custom(custom::TOTAL_WORLD_TIME),
                StatScoreChange::Add(1),
            ));
            if !player.is_dead() {
                changes.push((
                    *connection,
                    StatKey::custom(custom::TIME_SINCE_DEATH),
                    StatScoreChange::Add(1),
                ));
            }
            if player.sleeping().is_none() {
                player.rest.tick();
                changes.push((
                    *connection,
                    StatKey::custom(custom::TIME_SINCE_REST),
                    StatScoreChange::Add(1),
                ));
            }
            // `doTick`: `if (isDiscrete()) awardStat(CROUCH_TIME)`.
            if player.shift_key_down() {
                changes.push((
                    *connection,
                    StatKey::custom(plank_game::award::stat::SNEAK_TIME),
                    StatScoreChange::Add(1),
                ));
            }
        }
        for (connection, key, change) in changes {
            match change {
                StatScoreChange::Add(amount) => self.award_stat(connection, key, amount),
                StatScoreChange::Set(value) => self.set_stat(connection, key, value),
            }
        }
        self.tick_spectator_cameras(watchers);
    }

    /// Step 6b″ (D33): the living tick of every player in connection order, each followed by
    /// the drains of what it pushed, its `set_health`, its synched values and the touch of
    /// items and orbs (arrows in M10b).
    pub(in crate::game) fn tick_players_living(&mut self) {
        let mut connections: Vec<ConnectionId> = self.players.keys().copied().collect();
        connections.sort_unstable();
        let facts = self.player_facts();
        for connection in connections {
            // D31: a removed body is out of the level until it respawns (DR).
            if self
                .players
                .get(&connection)
                .is_none_or(Player::body_removed)
            {
                continue;
            }
            // `Player.tick`'s sleep counter and bed checks, or the rest stat while awake.
            self.tick_player_sleep(connection);
            // Vanilla's entity tick detects the equipment right after the use update, player
            // by player: a crossbow that finished loading shows its `charged_projectiles`
            // after its own loading sound, and a use that ended in this tick its new stack
            // (the shrunk food, the empty bottle).
            let (using, loading) = self.players.get(&connection).map_or((false, false), |p| {
                let (state, crossbow) = (&p.living.use_state, "minecraft:crossbow");
                let using = state.is_using();
                (using, using && state.item.item().name() == crossbow)
            });
            self.tick_player_living(connection, &facts);
            // M11d PR: `ServerPlayer.handleShoulderEntities` after the player's tick.
            self.handle_player_shoulders(connection);
            let ended = self
                .players
                .get(&connection)
                .is_some_and(|player| !player.living.use_state.is_using());
            if loading || (using && ended) {
                self.detect_equipment_updates(connection);
            }
            self.send_health(connection);
            // `ServerPlayer`'s recorded-criteria updates ride the same per-tick pass.
            self.update_player_criteria(connection);
            if let Some(player) = self.players.get(&connection) {
                let data = player.living_data();
                self.tracking.sync_living(connection, data);
            }
            // `aiStep` touches items and orbs only while alive (D31); arrows after them
            // (M10b B17), then pufferfish (M11b FI).
            if self.players.get(&connection).is_some_and(|p| !p.is_dead()) {
                self.touch_items(connection);
                self.touch_experience_orbs(connection);
                self.touch_projectiles(connection);
                // M11b FI: a puffed pufferfish stings the player who touches it.
                self.touch_pufferfish(connection);
            }
        }
    }

    /// `updateDataBeforeSync` of every player, right before the tracker pass: effects that
    /// changed since the last pass recompute their synched particles, ambience, invisibility
    /// and glowing (D27), which this pass sends.
    pub(in crate::game) fn sync_effects_before_tracking(&mut self) {
        let mut connections: Vec<ConnectionId> = self.players.keys().copied().collect();
        connections.sort_unstable();
        for connection in connections {
            let Some(player) = self.players.get_mut(&connection) else {
                continue;
            };
            let effect_data =
                crate::game::commands::builtin::effect::take_effect_data(&mut player.living);
            let living = player.living_data();
            let (invisible, glowing) = (living.invisible, living.glowing);
            self.tracking.sync_effect_data(connection, effect_data);
            self.tracking
                .sync_effect_flags(connection, invisible, glowing);
        }
    }

    /// `ServerPlayer.removeEntitiesOnShoulder` (a hurt, a death, a switch to spectator or
    /// one of the tick's reasons): 20 ticks after the last landing, every shoulder entity
    /// respawns at the player's feet + 0.7 with the player as its owner.
    pub(in crate::game) fn release_shoulders(&mut self, connection: ConnectionId) {
        let game_time = self.game_time();
        let Some(player) = self.players.get_mut(&connection) else {
            return;
        };
        if player.shoulders().is_empty() || player.shoulder_time() + 20 >= game_time {
            return;
        }
        let (owner, pos) = (player.uuid().as_u128(), player.pos());
        let shoulders = player.shoulders().clone();
        player.set_shoulders(plank_game::entity::mob::shoulder::ShoulderData::default());
        self.tracking.sync_shoulder_parrots(
            connection,
            &plank_game::entity::mob::shoulder::ShoulderData::default(),
        );
        for tag in [shoulders.left, shoulders.right] {
            self.respawn_shoulder_entity(&tag, pos, owner);
        }
    }

    /// `EnchantmentHelper.stopLocationBasedEffects(this)` at a switch to spectator: every
    /// active location-based effect of the player's equipment is deactivated (in equipment
    /// order); deactivation removes its attribute modifiers.
    pub(in crate::game) fn stop_location_effects(&mut self, connection: ConnectionId) {
        let Some(player) = self.players.get(&connection) else {
            return;
        };
        let equipment = crate::game::inventory::equipment::current_equipment(player);
        let Some(player) = self.players.get_mut(&connection) else {
            return;
        };
        let mut outcomes = Vec::new();
        for (slot, stack) in EQUIPMENT_ORDER.iter().zip(equipment.iter()) {
            outcomes.extend(plank_game::enchant::location::stop_location_based_effects(
                *slot,
                stack,
                &mut player.vitals_mut().body.location,
            ));
        }
        for outcome in outcomes {
            if let plank_game::enchant::location::EnchantOutcome::RemoveModifier {
                attribute,
                modifier,
            } = outcome
            {
                player
                    .living_mut()
                    .attributes
                    .remove_modifier(&attribute, &modifier.id);
            }
        }
    }

    /// M11d PR: `ServerPlayer.handleShoulderEntities` and the drop of the shoulder entities
    /// (after the 20-tick grace) when the player falls, is in water, flies, sleeps or stands in
    /// powder snow: each saved entity respawns at the player's feet + 0.7 with the player as
    /// its owner. Entities dropped by damage are respawned first.
    fn handle_player_shoulders(&mut self, connection: ConnectionId) {
        let Some(player) = self.players.get(&connection) else {
            return;
        };
        let owner = player.uuid().as_u128();
        let pos = player.pos();
        let pending = self
            .players
            .get_mut(&connection)
            .map_or_else(Vec::new, Player::take_pending_shoulders);
        for tag in pending {
            self.respawn_shoulder_entity(&tag, pos, owner);
        }
        let Some(player) = self.players.get(&connection) else {
            return;
        };
        if player.body_removed() {
            return;
        }
        // `playShoulderEntityAmbientSound` for both shoulders, before the drop check.
        self.play_shoulder_ambient_sounds(connection);
        let Some(player) = self.players.get(&connection) else {
            return;
        };
        let falling = player.living().fall_distance > 0.5;
        let flying = player.is_flying();
        let sleeping = player.sleeping().is_some();
        // `isInPowderSnow`: the inside pass's flag on the player's body, not the feet block.
        let in_powder_snow = player.vitals().body.is_in_powder_snow;
        let block = plank_types::BlockPos::new(
            #[allow(clippy::cast_possible_truncation, reason = "Mth.floor")]
            {
                pos.x.floor() as i32
            },
            #[allow(clippy::cast_possible_truncation, reason = "Mth.floor")]
            {
                pos.y.floor() as i32
            },
            #[allow(clippy::cast_possible_truncation, reason = "Mth.floor")]
            {
                pos.z.floor() as i32
            },
        );
        // One block at the feet, straight from the chunk manager: building a whole
        // level snapshot for it would only re-read the same chunk.
        let state = self.block_state_at(block);
        let in_water = plank_game::fluids::state::fluid_state(state).is_water();
        if falling || in_water || flying || sleeping || in_powder_snow {
            self.release_shoulders(connection);
        }
    }

    /// `ServerPlayer.playShoulderEntityAmbientSound` for the left then the right shoulder,
    /// in the official order: nothing for an empty or silent entity, the 1 in 200 draw, the
    /// parrot check, the 1 in 2 draw of the nearby imitation, and only then the entity
    /// query. A tick without a parrot costs two empty checks and the 200-draws of its
    /// non-empty shoulders; no tag is cloned and no entity is queried without a sound.
    fn play_shoulder_ambient_sounds(&mut self, connection: ConnectionId) {
        use plank_game::entity::mob::kinds::parrot;
        let Some(player) = self.players.get(&connection) else {
            return;
        };
        // Read without cloning: empty, silent, a parrot.
        let mut shoulders = [(true, true, false); 2];
        for (slot, tag) in shoulders
            .iter_mut()
            .zip([&player.shoulders().left, &player.shoulders().right])
        {
            *slot = (
                tag.is_empty(),
                tag.byte("Silent").is_some_and(|silent| silent != 0),
                tag.string("id")
                    .map(plank_data::registry::full_name)
                    .as_deref()
                    == Some("minecraft:parrot"),
            );
        }
        let peaceful = self.block_changes.context.environment.difficulty == 0;
        let mut played = Vec::new();
        for (empty, silent, parrot) in shoulders {
            if empty || silent {
                continue;
            }
            if self.block_changes.context.entity_random.next_int(200) != 0 {
                continue;
            }
            if !parrot {
                continue;
            }
            let tries = self.block_changes.context.entity_random.next_int(2) == 0;
            let imitated = if tries {
                let mobs = self.imitable_mobs_near(connection);
                let random = &mut self.block_changes.context.entity_random;
                parrot::imitate_chosen_sound(random, &mobs)
            } else {
                None
            };
            let sound = imitated.or_else(|| {
                let random = &mut self.block_changes.context.entity_random;
                parrot::ambient_sound(random, peaceful)
                    .map(|sound| (sound, 1.0, parrot::pitch(random)))
            });
            if let Some(sound) = sound {
                played.push(sound);
            }
        }
        let Some(player) = self.players.get(&connection) else {
            return;
        };
        let pos = player.pos();
        for (sound, volume, pitch) in played {
            self.send_sound_near(None, sound, pos, volume, pitch);
        }
    }

    /// The imitable mobs within 20 blocks of the player's box, in the level's query order,
    /// as `(type id, silent)`; 26.4's predicate leaves the silent ones out.
    fn imitable_mobs_near(&mut self, connection: ConnectionId) -> Vec<(i32, bool)> {
        use plank_game::entity::mob::kinds::parrot;
        let Some(player) = self.players.get(&connection) else {
            return Vec::new();
        };
        let pos = player.pos();
        let b = player.pose_box(pos);
        let area = [
            b[0] - 20.0,
            b[1] - 20.0,
            b[2] - 20.0,
            b[3] + 20.0,
            b[4] + 20.0,
            b[5] + 20.0,
        ];
        let version_26_4 = plank_data::game_data::current() == plank_data::GameVersion::V26_4;
        let mut mobs: Vec<(i32, bool)> = Vec::new();
        self.block_changes
            .context
            .entities
            .query_each(&area, |_, record| {
                if let Some(entity) = record
                    && matches!(entity.kind, plank_game::entity::EntityKind::Mob(_))
                    && plank_game::entity::types::type_name(entity.base.type_id)
                        .is_some_and(|name| parrot::imitated_sound(name).is_some())
                    && !(version_26_4 && entity.base.silent)
                {
                    mobs.push((entity.base.type_id, entity.base.silent));
                }
            });
        mobs
    }

    /// One saved shoulder entity back into the level at `pos` (feet + 0.7), owned by `owner`.
    fn respawn_shoulder_entity(&mut self, tag: &Compound, pos: Vec3, owner: u128) {
        if tag.is_empty() {
            return;
        }
        let decoded = plank_game::entity::nbt::decode_with(
            tag,
            &mut self.block_changes.context.entity_random,
        );
        let plank_game::entity::nbt::Decoded::Record(entity) = decoded else {
            return;
        };
        let mut entity = *entity;
        if let plank_game::entity::EntityKind::Mob(mob) = &mut entity.kind
            && let plank_game::entity::mob::species::Species::Parrot(data) = &mut mob.species
        {
            data.tame.set_owner(Some(owner));
            data.tame.tame = true;
        }
        entity.base.pos = Vec3::new(pos.x, pos.y + 0.7, pos.z);
        entity.base.old_pos = entity.base.pos;
        entity.base.sync_position = true;
        self.add_store_entity(entity);
    }

    /// One player's living tick and what it asks the application to do.
    fn tick_player_living(&mut self, connection: ConnectionId, facts: &[PlayerFacts]) {
        // M12 Q2: `handlePortal` runs in the base tick, before the rest of the tick.
        self.handle_player_portal(connection);
        let Some(player) = self.players.get_mut(&connection) else {
            return;
        };
        let entity_id = player.entity_id();
        let mut input = TickInput::standing(player.pos());
        if let Some(own) = facts.iter().find(|f| f.entity_id == entity_id) {
            input.eyes = own.eyes;
            input.bounding_box = own.bounding_box;
        }
        input.game_mode = player.game_mode();
        input.flying = player.is_flying();
        input.movements = std::mem::take(&mut player.movement.vitals.movements);
        input.others = facts
            .iter()
            .filter(|f| f.entity_id != entity_id && !f.spectator)
            .map(|f| (f.entity_id, f.bounding_box))
            .collect();
        let in_use = Some(&player.living.use_state)
            .filter(|state| state.is_using())
            .map(|state| (state.slot(), state.item.clone()));
        let mark = self.outbox_len();
        let outcome = self.with_player_living(connection, facts, |state, body, ctx| {
            let report = tick::player_tick(state, body, ctx, &input);
            // M10b (B29): the impulse grace. The Riptide spin runs after the server travel.
            state.impulse.tick();
            report
        });
        let Some((report, events)) = outcome else {
            return;
        };
        // M12 Q2: the portals the contact pass found the player inside.
        self.mark_player_portals(connection, &report.portals);
        // D29 (W5 living suite): a completed use resends the stack it used to the trackers,
        // before the shrunk one.
        if let Some((slot, stack)) = in_use
            && events.contains(&LivingEvent::OwnEntityEvent(USE_FINISHED_EVENT))
        {
            self.resend_used_stack(connection, slot, &stack);
        }
        // D24, D42: the pushes between players run after the server-side travel, from where
        // its move left the player (M10b FX2, `ServerState::players_server_travel`); the
        // report's pushes from the unmoved box are not used.
        self.apply_living_events(connection, events);
        if report.leaves_vehicle {
            crate::game::riding::stop_riding(self, connection);
        }
        // M10b (B46): the spear's kinetic charge marked due by this tick's use tick.
        self.kinetic_charge(connection);
        // M10b (B31): `updateFallFlying` (gliding's flag and the elytra's wear).
        self.update_fall_flying(connection);
        // FO (D29, D30): the use flags, remainders, the teleport and the cooldown; what the
        // use itself played goes out before a teleport.
        if self.players.get(&connection).is_some_and(|player| {
            let after = &player.living.use_state.after_use;
            after.iter().any(|w| matches!(w, AfterUse::Teleport { .. }))
        }) {
            self.drain_living_outbox(mark);
        }
        self.after_item_use(connection);
        // D31: the death time reached 20: the body is removed (DR).
        if report.body_removal_due {
            self.remove_dead_body(connection, true);
        }
        if let Some(player) = self.players.get_mut(&connection) {
            for group in report.expired_cooldowns {
                if let Ok(group) = Identifier::parse(&group) {
                    player.send(&Cooldown {
                        group,
                        duration: VarInt(0),
                    });
                }
            }
        }
        let worn = !report.item_damage.is_empty() || !report.detection_damage.is_empty();
        for (slot, amount) in report.item_damage {
            self.damage_equipment(connection, slot, amount);
        }
        self.wear_in_detection(connection, report.detection_damage);
        // `baseTick`'s `onChangedBlock` runs before the tick's `detectEquipmentUpdates`,
        // which therefore sees what it wore off in this tick.
        if worn {
            self.detect_equipment_updates(connection);
        }
        self.drain_living_outbox(mark);
        self.drain_entity_events();
    }

    /// Wears the items the location effects of a detection asked for and records the worn
    /// stacks as the ones seen (`collectEquipmentChanges` runs the effects on the stacks
    /// `handleEquipmentChanges` then copies). A stack that breaks here had its modifiers
    /// added first and taken off again by `onEquippedItemBroken`, and the detection still
    /// sends its emptied slot.
    fn wear_in_detection(&mut self, connection: ConnectionId, damage: Vec<(EquipmentSlot, i32)>) {
        for (slot, amount) in damage {
            let Some(index) = EQUIPMENT_ORDER.iter().position(|s| *s == slot) else {
                continue;
            };
            let Some(player) = self.players.get(&connection) else {
                return;
            };
            let before = current_equipment(player)[index].clone();
            self.damage_equipment(connection, slot, amount);
            let Some(player) = self.players.get_mut(&connection) else {
                return;
            };
            let worn = current_equipment(player)[index].clone();
            if worn.is_empty() && !before.is_empty() {
                let seen = player.inventory().last_equipment[index].clone();
                let attributes = &mut player.living_mut().attributes;
                apply_change(attributes, slot, &seen, &before);
                apply_change(attributes, slot, &before, &ItemStack::EMPTY);
                player.inventory_mut().last_equipment[index] = before;
            }
            if let Some(applied) = player.movement.vitals.body.applied_equipment.get_mut(index) {
                *applied = worn;
            }
        }
    }

    /// The location effects of a changed slot, as `collectEquipmentChanges` runs them in
    /// the same detection as the items' attribute modifiers: at a player's action too, not
    /// at its next living tick. The wear they cause (Soul Speed's boots) is part of this
    /// detection: the stack recorded as seen is the worn one.
    pub(in crate::game) fn run_equipment_location(&mut self, connection: ConnectionId) {
        let Some(player) = self.players.get(&connection) else {
            return;
        };
        let applied = &player.movement.vitals.body.applied_equipment;
        let current = current_equipment(player);
        if player.body_removed() || current.as_slice() == applied.as_slice() {
            return;
        }
        let entity_id = player.entity_id();
        let facts = self.player_facts();
        let Some(player) = self.players.get(&connection) else {
            return;
        };
        let mut input = TickInput::standing(player.pos());
        if let Some(own) = facts.iter().find(|f| f.entity_id == entity_id) {
            input.eyes = own.eyes;
            input.bounding_box = own.bounding_box;
        }
        input.game_mode = player.game_mode();
        input.flying = player.is_flying();
        input.in_water = player.movement.vitals.body.was_touching_water;
        let outcome = self.with_player_living(connection, &facts, |state, body, ctx| {
            tick::equipment_location_effects(state, body, ctx, &input, &current)
        });
        let Some((item_damage, events)) = outcome else {
            return;
        };
        self.apply_living_events(connection, events);
        self.wear_in_detection(connection, item_damage);
    }

    /// `change_item_damage` of an enchantment effect (Soul Speed's boots):
    /// `ItemStack.hurtAndBreak` on the stack in `slot` with the level random (Unbreaking
    /// applies, creative players are spared, a locked slot is left alone). A stack that breaks
    /// is removed and the slot's break entity event goes to the player and its viewers; the
    /// slot reaches the player with the next menu broadcast and the viewers with the equipment
    /// update.
    pub(in crate::game) fn damage_equipment(
        &mut self,
        connection: ConnectionId,
        slot: EquipmentSlot,
        amount: i32,
    ) {
        if amount == 0 {
            return;
        }
        let Some(player) = self.players.get_mut(&connection) else {
            return;
        };
        let infinite_materials = player.game_mode() == plank_types::GameMode::Creative;
        let Some(mut stack) = player
            .inventory()
            .items
            .equipment_slot(slot)
            .stack()
            .cloned()
        else {
            return;
        };
        let before = stack.clone();
        let random = self.interaction.level_random();
        let result = plank_game::inventory::durability::hurt_and_break(
            &mut stack,
            amount,
            infinite_materials,
            random,
        );
        if result == plank_game::inventory::durability::Durability::Unchanged {
            return;
        }
        if result == plank_game::inventory::durability::Durability::Broke {
            // `onEquippedItemBroken`: the broken stack's location-based effects stop
            // now (their modifiers leave); the tick's equipment detect would stop them
            // a tick later, but the break is the official trigger.
            let stopped = plank_game::enchant::location::stop_location_based_effects(
                slot,
                &before,
                &mut player.vitals_mut().body.location,
            );
            for outcome in stopped {
                if let plank_game::enchant::location::EnchantOutcome::RemoveModifier {
                    attribute,
                    modifier,
                } = outcome
                {
                    player
                        .living_mut()
                        .attributes
                        .remove_modifier(&attribute, &modifier.id);
                }
            }
        }
        write_equipment(player, slot, stack);
        if result == plank_game::inventory::durability::Durability::Broke {
            if let Some(bytes) = encode(&EntityEvent {
                entity_id: player.entity_id(),
                event: break_event(slot),
            }) {
                self.tracking.send_to_player_viewers_and_self(
                    connection,
                    &bytes,
                    &mut self.players,
                );
            }
            // `ServerPlayer.onEquippedItemBroken`: the broken item's statistic after the
            // entity event.
            self.award_stat(
                connection,
                plank_game::stat::StatKey::new(
                    plank_game::stat::StatKind::Broken,
                    before.item().name().to_owned(),
                ),
                1,
            );
        }
    }

    /// `set_health` when health, food or "saturation is zero" changed since the last send.
    pub(in crate::game) fn send_health(&mut self, connection: ConnectionId) {
        let Some(player) = self.players.get_mut(&connection) else {
            return;
        };
        if let Some((health, food, saturation)) =
            player.movement.vitals.health_sync.check(&player.living)
        {
            player.send(&SetHealth {
                health,
                food: VarInt(food),
                saturation,
            });
        }
    }

    /// Runs `body` with `connection`'s living state, body and a [`LivingCtx`] over the level
    /// (the player is taken out of the map meanwhile; `facts` keeps them in the level's
    /// player snapshot). Returns its result and the living events it raised.
    pub(in crate::game) fn with_player_living<R>(
        &mut self,
        connection: ConnectionId,
        facts: &[PlayerFacts],
        body: impl FnOnce(&mut LivingState, &mut PlayerBody, &mut dyn LivingCtx) -> R,
    ) -> Option<(R, Vec<LivingEvent>)> {
        // The list the old code built here, with the player still in the map: the oracle
        // the lazy sources are compared with in tests.
        #[cfg(test)]
        let oracle = damage_sources(self.players.values());
        let player = self.players.remove(&connection)?;
        let entity_id = player.entity_id();
        // The player is out of the map and the body changes it: its source is the state
        // before the body ran, as the old list had it.
        let own = (entity_id, source_of(&player));
        let position = player.pos();
        let eyes = facts.iter().find(|f| f.entity_id == entity_id).map_or(
            Vec3::new(position.x, position.y + STANDING_EYE_HEIGHT, position.z),
            |f| f.eyes,
        );
        let (result, events) = holding_player(
            self,
            |s| &mut s.players,
            connection,
            player,
            |s, player| {
                let (mut world, players) = s.level_blocks_with_players(facts.to_vec());
                let sources = PlayerSources {
                    own,
                    players,
                    #[cfg(test)]
                    oracle: &oracle,
                };
                let mut ctx = PlayerCtx::new(&mut world, player, eyes, sources);
                let result = body(
                    &mut player.living,
                    &mut player.movement.vitals.body,
                    &mut ctx,
                );
                (result, ctx.finish(player, false))
            },
        );
        Some((result, events))
    }

    /// The omen changes the trial spawners queued while they saw a player (M11): the bad omen
    /// is removed and the trial omen added, with its packets, in the tick the spawner saw them
    /// (`transformBadOmenIntoTrialOmen`).
    pub(in crate::game) fn drain_omen_updates(&mut self) {
        let updates = std::mem::take(&mut self.block_changes.context.omen_updates);
        if updates.is_empty() {
            return;
        }
        let facts = self.player_facts();
        for update in updates {
            let Some(connection) = self.connection_of(update.player) else {
                continue;
            };
            let outcome = self.with_player_living(connection, &facts, |state, _, ctx| {
                use plank_game::living::effects;
                if update.remove_bad_omen {
                    effects::remove_effect(state, ctx, effects::effect_id("minecraft:bad_omen"));
                }
                if update.trial_omen > 0 {
                    effects::add_effect(
                        state,
                        ctx,
                        effects::MobEffectInstance::new(
                            effects::effect_id("minecraft:trial_omen"),
                            update.trial_omen,
                            0,
                        ),
                    );
                }
            });
            if let Some(((), events)) = outcome {
                self.apply_living_events(connection, events);
            }
        }
    }

    /// The equipment stacks rules with no player port queued for a player (a dispenser's
    /// equip behaviour): each goes into its slot (`LivingEntity.setItemSlot`), in the tick
    /// the rule queued it. What happened to the player since then never costs the piece: a
    /// slot that was filled stays as it is, and the piece of a player who died is not put
    /// on the body; either way it lies at the player's feet. With `keep_inventory` a dead
    /// player keeps it on, as one dressed at once would. A player who left the level since
    /// then gets it from the drain of the level he is in; for one who is gone it lies where
    /// he stood.
    pub(in crate::game) fn drain_player_equipment_updates(&mut self) {
        let updates = std::mem::take(&mut self.block_changes.context.player_equipment_updates);
        if updates.is_empty() {
            return;
        }
        let facts = self.player_facts();
        let keep_inventory = self.world.level_state.rules().get_bool("keep_inventory");
        for mut update in updates {
            let player = self
                .connection_in_any_level(update.player)
                .and_then(|connection| {
                    let player = self
                        .players
                        .get(&connection)
                        .or_else(|| self.levels.away.get(&connection))?;
                    Some((connection, player.level(), player.pos()))
                });
            let Some((connection, level, pos)) = player else {
                self.lay_dispensed(update.stack, update.pos);
                continue;
            };
            if level != self.world.level {
                update.pos = pos;
                if let Some(queue) = self.parked_equipment_updates(level) {
                    queue.push(update);
                    continue;
                }
            }
            let Some(player) = self.players.get(&connection) else {
                self.lay_dispensed(update.stack, pos);
                continue;
            };
            let worn = player.inventory().items.equipment_slot(update.slot);
            let alive = facts
                .iter()
                .any(|facts| facts.entity_id == update.player && facts.alive);
            if !worn.is_empty() || !(alive || keep_inventory) {
                self.lay_dispensed(update.stack, pos);
                continue;
            }
            let old = worn.stack().cloned().unwrap_or_default();
            let new = update.stack.clone();
            let outcome = self.with_player_living(connection, &facts, |_, _, ctx| {
                ctx.set_equipment(update.slot, update.stack);
            });
            if let Some(((), events)) = outcome {
                self.apply_living_events(connection, events);
                self.post_player_equip(connection, update.slot, &old, &new);
                // The detection of this tick: before the living tick, so the location
                // effects and the items' modifiers go together.
                self.detect_equipment_updates(connection);
            }
        }
    }

    /// A dispensed piece that cannot go on lies at `pos` in the level worked on.
    fn lay_dispensed(&mut self, stack: ItemStack, pos: Vec3) {
        let spec = SpawnSpec {
            pos: [pos.x, pos.y, pos.z],
            motion: [0.0; 3],
            pickup_delay: DEFAULT_PICKUP_DELAY,
            thrower: None,
        };
        self.spawn_item(stack, &spec);
    }

    /// Runs the damage pipeline for the player with entity id `target` (an entity outbox
    /// `PlayerHurt`, `/damage`, `/kill`), sending its packets where vanilla does.
    pub(in crate::game) fn hurt_player(&mut self, target: i32, source: &DamageSource, amount: f32) {
        let Some(connection) = self.connection_of(target) else {
            return;
        };
        let facts = self.player_facts();
        if let Some((_, events)) = self.with_player_living(connection, &facts, |state, _, ctx| {
            plank_game::living::damage::hurt(state, ctx, source, amount)
        }) {
            self.apply_living_events(connection, events);
        }
    }

    /// `Entity.push` on the player with entity id `target` (explosions): the motion grows and
    /// the viewers get it at the next pass (`needsSync`; M10b FX2: not `hurtMarked`, so a
    /// player whose shield blocked the blast gets no `set_entity_motion` of its own).
    pub(in crate::game) fn push_player(&mut self, target: i32, motion: Vec3) {
        let Some(connection) = self.connection_of(target) else {
            return;
        };
        if let Some(player) = self.players.get_mut(&connection) {
            let body = &mut player.movement.vitals.body;
            body.motion = Vec3::new(
                body.motion.x + motion.x,
                body.motion.y + motion.y,
                body.motion.z + motion.z,
            );
            body.sync_motion = true;
            body.needs_sync = true;
        }
    }

    /// Sets the player with entity id `target` on fire for `ticks`.
    pub(in crate::game) fn ignite_player(&mut self, target: i32, ticks: i32) {
        let Some(connection) = self.connection_of(target) else {
            return;
        };
        if let Some(player) = self.players.get_mut(&connection) {
            let invulnerable = player.abilities.invulnerable;
            tick::ignite_for_ticks(&mut player.living, ticks, invulnerable);
        }
    }

    /// The connection of the player with entity id `id`.
    pub(in crate::game) fn connection_of(&self, id: i32) -> Option<ConnectionId> {
        self.players
            .iter()
            .find(|(_, player)| player.entity_id() == id)
            .map(|(connection, _)| *connection)
    }

    /// The packets of the living rules' events, in order (D23, D26, D33).
    pub(in crate::game) fn apply_living_events(
        &mut self,
        connection: ConnectionId,
        events: Vec<LivingEvent>,
    ) {
        for event in events {
            // Effect updates and removals (blend bit on a new effect) and the omen sounds
            // are EF's.
            if self.send_effect_event(connection, &event)
                || self.send_item_event(connection, &event)
            {
                continue;
            }
            let Some(player) = self.players.get_mut(&connection) else {
                return;
            };
            let entity_id = player.entity_id();
            match event {
                LivingEvent::HealthChanged => {
                    if let Some(packet) = max_health_snapshot(player) {
                        player.send(&packet);
                    }
                    // `setHealth` writes the synched health at once: the next tracker pass
                    // sends it, also for a change made between ticks (a command, an attack,
                    // a fall), not only after the next living tick (D33; S21's totem health 1,
                    // S16's victim health).
                    let health = player.living.health;
                    self.tracking.sync_health(connection, health);
                }
                LivingEvent::DamageEvent { source } => {
                    self.send_self_and_viewers(connection, &damage_event(entity_id, &source));
                }
                LivingEvent::StoppedSleeping { pos, yaw, pitch } => {
                    self.finish_wake(connection, StandUp { pos, yaw, pitch }, true, true);
                }
                LivingEvent::HurtAnimation { yaw } => player.send(&HurtAnimation {
                    entity_id: VarInt(entity_id),
                    yaw,
                }),
                LivingEvent::EntityEvent(event) => {
                    self.send_self_and_viewers(connection, &EntityEvent { entity_id, event });
                }
                LivingEvent::Sound {
                    sound,
                    volume,
                    pitch,
                    exclude_self,
                } => {
                    let pos = player.pos();
                    let except = exclude_self.then_some(connection);
                    self.send_sound_near(except, sound, pos, volume, pitch);
                }
                LivingEvent::ReleaseShoulders => self.release_shoulders(connection),
                LivingEvent::CombatEnter => player.send(&PlayerCombatEnter),
                LivingEvent::CombatEnd { duration } => player.send(&PlayerCombatEnd {
                    duration: VarInt(duration),
                }),
                // D31: `ServerPlayer.die` (DR, `player/death.rs`).
                LivingEvent::Died { source, silent } => {
                    debug!("player {entity_id} died from {}", source.kind);
                    self.player_died_from(connection, &source, silent);
                }
                // M10b's item events are `send_item_event`'s.
                LivingEvent::EffectUpdated { .. }
                | LivingEvent::EffectRemoved { .. }
                | LivingEvent::ItemCooldown { .. }
                | LivingEvent::StopUsingItem
                | LivingEvent::OthersSound { .. }
                | LivingEvent::LevelSound { .. }
                | LivingEvent::DirectSound { .. }
                | LivingEvent::MotionToTrackers(_)
                | LivingEvent::DropItem { .. } => {}
                // A shield-blocked hurt's triggers fired inside the hurt: their awards
                // go out now, before the block sound behind this marker.
                LivingEvent::FlushAwards => self.flush_awards(),
                LivingEvent::MotionChanged => {
                    // `markHurt` only: `needsSync` is the knockback's ([`PlayerCtx::finish`]).
                    player.movement.vitals.body.hurt_marked = true;
                }
                // FO (D28, D30): Paper's immediate `set_health`, the neutral consume sound and
                // entity event 9 to the eater.
                LivingEvent::HealthSync => super::using::send_health_now(player),
                LivingEvent::SourcedSound {
                    sound,
                    source,
                    volume,
                    pitch,
                    exclude_self,
                } => {
                    let pos = player.pos();
                    if let Some(sound) = SoundEventRef::registry(sound) {
                        crate::game::inventory::play_sound_now_except(
                            self,
                            sound,
                            source,
                            [pos.x, pos.y, pos.z],
                            volume,
                            pitch,
                            exclude_self.then_some(connection),
                        );
                    }
                }
                LivingEvent::OwnEntityEvent(event) => {
                    player.send(&EntityEvent { entity_id, event });
                }
            }
        }
        // Food hooks of eats that raised no event (the saturation effect outside the tick).
        if let Some(player) = self.players.get_mut(&connection) {
            super::using::send_food_syncs(player);
        }
    }

    /// Sends `packet` to the player and to everyone who tracks it.
    fn send_self_and_viewers<P: Packet + Encode>(&mut self, connection: ConnectionId, packet: &P) {
        if let Some(bytes) = encode(packet) {
            self.tracking
                .send_to_player_viewers_and_self(connection, &bytes, &mut self.players);
        }
    }

    /// The packets of M10b's living events (B40, B41, B45, B46): a disabled blocking item's
    /// cooldown and stopped use, a sound to the players in range (the player left out when
    /// `except_self`), the motion to the trackers only, at once. `false` for the other events.
    fn send_item_event(&mut self, connection: ConnectionId, event: &LivingEvent) -> bool {
        match event {
            LivingEvent::ItemCooldown { group, ticks } => {
                self.start_cooldown(connection, group, *ticks);
            }
            LivingEvent::StopUsingItem => self.stop_using_item(connection),
            LivingEvent::OthersSound {
                sound,
                source,
                pos,
                volume,
                pitch,
                except_self,
            } => {
                let except = except_self.then_some(connection);
                self.send_sourced_sound_near(except, *sound, *source, *pos, *volume, *pitch);
            }
            LivingEvent::LevelSound {
                sound,
                source,
                pos,
                volume,
                pitch,
            } => self.send_sourced_sound_near(None, *sound, *source, *pos, *volume, *pitch),
            LivingEvent::DirectSound {
                sound,
                source,
                pos,
                volume,
                pitch,
                except_self,
                ..
            } => {
                let except = except_self.then_some(connection);
                self.send_direct_sound_near(except, sound, *source, *pos, *volume, *pitch);
            }
            LivingEvent::MotionToTrackers(motion) => {
                let Some(entity_id) = self.players.get(&connection).map(Player::entity_id) else {
                    return true;
                };
                if let Some(bytes) = encode(&SetEntityMotion {
                    entity_id: VarInt(entity_id),
                    velocity: LpVec3(*motion),
                }) {
                    self.tracking
                        .send_to_player_viewers(connection, &bytes, &mut self.players);
                }
            }
            // `LivingEntity.drop(stack, true, PREDICTED)`: the main hand swings for the
            // viewers and the item spawns with the player as its thrower.
            LivingEvent::DropItem { stack } => {
                self.drop_from_player(connection, stack.clone(), true);
            }
            _ => return false,
        }
        true
    }

    /// A sound at the player in the players category: to every player but `except` within
    /// `16 × max(volume, 1)` blocks, in connection order.
    pub(in crate::game) fn send_sound_near(
        &mut self,
        except: Option<ConnectionId>,
        sound: u32,
        pos: Vec3,
        volume: f32,
        pitch: f32,
    ) {
        self.send_sourced_sound_near(except, sound, SoundSource::Players, pos, volume, pitch);
    }

    /// A sound in `source`: to every player but `except` within `16 × max(volume, 1)`
    /// blocks of `pos`, in connection order (M10b: the living rules' sounds to the others).
    pub(in crate::game) fn send_sourced_sound_near(
        &mut self,
        except: Option<ConnectionId>,
        sound: u32,
        source: SoundSource,
        pos: Vec3,
        volume: f32,
        pitch: f32,
    ) {
        // An absent or out-of-range event plays nothing: the official takes a
        // `Holder<SoundEvent>`, which always encodes.
        let Some(sound) = SoundEventRef::registry(sound) else {
            return;
        };
        self.send_sound_event_near(except, sound, source, pos, volume, pitch);
    }

    /// An inline sound (`SoundEvent` direct form) in `source`: to every player but `except`
    /// within its range (the fixed one when it has it), in connection order.
    pub(in crate::game) fn send_direct_sound_near(
        &mut self,
        except: Option<ConnectionId>,
        sound: &plank_game::world::events::DirectSound,
        source: SoundSource,
        pos: Vec3,
        volume: f32,
        pitch: f32,
    ) {
        let sound = SoundEventRef::Direct {
            location: sound.location.clone(),
            fixed_range: sound.fixed_range,
        };
        self.send_sound_event_near(except, sound, source, pos, volume, pitch);
    }

    /// [`Self::send_sourced_sound_near`] for an encoded holder: the packet goes to the
    /// players in the event's range.
    fn send_sound_event_near(
        &mut self,
        except: Option<ConnectionId>,
        sound: SoundEventRef,
        source: SoundSource,
        pos: Vec3,
        volume: f32,
        pitch: f32,
    ) {
        let range = crate::game::broadcast::sound_range(&sound, volume);
        let packet = Sound {
            sound,
            source: VarInt(source as i32),
            x: sound_coord(pos.x),
            y: sound_coord(pos.y),
            z: sound_coord(pos.z),
            volume,
            pitch,
            seed: self.block_changes.next_seed(),
        };
        // M12: only the players of the level worked on (a movement packet does not set the
        // other levels' players aside).
        let level = self.world.level;
        let mut targets: Vec<ConnectionId> = self
            .players
            .iter()
            .filter(|(_, p)| p.level() == level)
            .filter(|(id, _)| Some(**id) != except)
            .filter(|(_, p)| p.pos().distance_squared(pos) < range * range)
            .map(|(id, _)| *id)
            .collect();
        targets.sort_unstable();
        for target in targets {
            if let Some(player) = self.players.get_mut(&target) {
                player.send(&packet);
            }
        }
    }
}

/// Paper's lone `max_health` snapshot (D33): one attribute, base = the current maximum
/// (modifiers folded in), no modifiers; to the player only, at every health change.
pub(in crate::game) fn max_health_snapshot(player: &Player) -> Option<UpdateAttributes> {
    let max = player
        .living
        .attributes
        .value(plank_game::attribute::definitions::names::MAX_HEALTH);
    Some(UpdateAttributes {
        entity_id: VarInt(player.entity_id()),
        attributes: vec![AttributeSnapshot {
            attribute: VarInt(attribute_id("minecraft:max_health")?),
            base: max,
            modifiers: Vec::new(),
        }],
    })
}

/// `damage_event` for `source` hurting `entity_id` (the source's position only when no entity
/// stands behind it, as Paper sends it).
pub(in crate::game) fn damage_event(entity_id: i32, source: &DamageSource) -> DamageEvent {
    let source_type = plank_items::registry::id_of("minecraft:damage_type", &source.kind)
        .and_then(|id| i32::try_from(id).ok())
        .unwrap_or(0);
    let causing = source.causing.map(plank_game::entity::EntityRef::id);
    let direct = source.direct.map(plank_game::entity::EntityRef::id);
    DamageEvent {
        entity_id: VarInt(entity_id),
        source_type: VarInt(source_type),
        source_cause_id: OptionalVarInt(causing),
        source_direct_id: OptionalVarInt(direct),
        source_position: if causing.is_none() && direct.is_none() {
            source.position
        } else {
            None
        },
    }
}

/// `minecraft:attribute` id of `name`.
fn attribute_id(name: &str) -> Option<i32> {
    static_registry("minecraft:attribute")
        .and_then(|registry| registry.id_of(name))
        .and_then(|id| i32::try_from(id).ok())
}

fn encode<P: Packet + Encode>(packet: &P) -> Option<Bytes> {
    encode_packet(packet).ok().map(Bytes::from)
}

#[cfg(test)]
mod tests;
