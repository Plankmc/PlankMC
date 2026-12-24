//! Player interaction with blocks: the `player_action` dispatch (digging here; drops, hand
//! swaps and item release are other packages'), `use_item_on` and `use_item` (placement and block
//! use, `use_item_on`, `use_item`), `sign_update` (`sign`), `edit_book` (`book`) and the
//! command block editors' saves (`command_block`).
//!
//! The rules live in `plank_game::interaction`; this module adapts them to the server: it keeps
//! each player's digging state and the drop random, builds the [`Digger`] view of a player,
//! sends the digger's direct replies (resyncs, the spawn protection overlay, Paper's early
//! acknowledgement) and acknowledges every digging packet (D7 step 9a sends the ack).
//!
//! Every tick it also prepares the world outbox for the broadcast: removed blocks'
//! [`WorldEvent::DropResources`](plank_game::world::events::WorldEvent) records become item
//! spawns, and the sections whose blocks changed are reported to storage for their points of
//! interest (D11).

mod book;
mod command_block;
mod dig;
pub(crate) mod limits;
mod sign;
#[cfg(test)]
mod tests;
mod use_item;
mod use_item_on;

use std::sync::Arc;
use std::time::Instant;

use plank_game::entity::mob::held::{HeldGift, HeldUse};
use plank_game::hooks::{Interact, InteractAction, ItemRef, PlayerRef};
use plank_game::interaction::destroy_speed::{DigConditions, MiningAttributes};
use plank_game::interaction::dig::{DigState, Digger, lag_compensation_tick};
use plank_game::interaction::place_context::Hand;
use plank_game::interaction::rules::{SpawnProtection, eyes_in_water};
use plank_game::inventory::durability::{Durability, hurt_and_break};
use plank_game::loot::DropRandom;
use plank_items::ItemStack;
use plank_ports::{ChunkKey, ConnectionId, PoiInvalidation};
use plank_protocol::packets::play::command::EntityEvent;
use plank_protocol::packets::play::{PlayerAction, PlayerActionKind};
use plank_types::{BlockPos, ChunkPos, Vec3};
use rustc_hash::FxHashMap;
use tracing::trace;

use super::ServerState;
use super::block_world::{BlockChanges, LevelBlocks};
use super::chunks::ChunkManager;

/// `EntityEvent.MAINHAND_BREAK`: the main-hand item broke.
const MAINHAND_BREAK_EVENT: i8 = 47;

/// The interaction state the server keeps between ticks.
#[derive(Debug)]
pub(crate) struct InteractionState {
    /// Digging state per player, created on first use.
    digs: FxHashMap<ConnectionId, DigState>,
    /// The level's random.
    random: DropRandom,
    /// Paper's `use_item_on`/`use_item` spam limiter per player (M7 W4-L).
    place_limits: FxHashMap<ConnectionId, limits::PlaceLimiter>,
    /// Who may edit which sign (M7 W4-L).
    signs: plank_game::blocks::sign::SignEditors,
    /// The digging views built, `(with players, bare)`: the tests of the idle tick read it.
    #[cfg(test)]
    dig_views: (u32, u32),
}

impl InteractionState {
    /// Nothing dug yet in a world with `world_seed`.
    pub fn new(world_seed: i64) -> Self {
        // Vanilla seeds the level random from the clock; any seed is as good.
        let level_seed = world_seed ^ 0x2545_F491_4F6C_DD1D;
        Self {
            digs: FxHashMap::default(),
            random: DropRandom::new(level_seed),
            place_limits: FxHashMap::default(),
            signs: plank_game::blocks::sign::SignEditors::new(),
            #[cfg(test)]
            dig_views: (0, 0),
        }
    }

    /// The level's random (`Level.random`: Unbreaking's draws, among others).
    pub(in crate::game) fn level_random(&mut self) -> &mut plank_game::loot::random::LegacyRandom {
        &mut self.random.level
    }
}

/// A [`BlockWorld`](plank_game::world::BlockWorld) over the chunks for digging (no obstacle
/// boxes: breaking never checks them), borrowing only the fields it needs so the rest of the
/// state stays usable.
fn blocks<'a>(
    chunks: &'a mut ChunkManager,
    changes: &'a mut BlockChanges,
    game_time: i64,
) -> LevelBlocks<'a> {
    LevelBlocks::new(chunks, changes, game_time, Vec::new())
}

/// The view a player's digging works on: [`blocks`] with the level's players (who broke the
/// block: `playerWillDestroy` angers piglins, awards experience, asks the game mode) and the
/// structure search and map store (a loot chest broken unopened rolls its maps). The level
/// random comes beside it.
fn dig_blocks(state: &mut ServerState) -> (LevelBlocks<'_>, &mut DropRandom) {
    #[cfg(test)]
    {
        state.interaction.dig_views.0 += 1;
    }
    let players = state.player_facts();
    let game_time = state.game_time();
    let generator = Arc::clone(&state.world.generator);
    let dimension = super::map::dimension_name(state.world.level);
    let maps = super::map::MapSeam::new(
        Arc::clone(&generator),
        &mut state.maps,
        &mut state.map_index,
        dimension,
    );
    let view = blocks(&mut state.world.chunks, &mut state.block_changes, game_time)
        .with_players(players)
        .with_maps(maps)
        .with_generator(generator);
    (view, &mut state.interaction.random)
}

/// The view of a digging tick that only shows the cracks: [`blocks`] alone, since it reads the
/// dug block and writes events (no players, maps or generator).
fn crack_blocks(state: &mut ServerState) -> (LevelBlocks<'_>, &mut DropRandom) {
    #[cfg(test)]
    {
        state.interaction.dig_views.1 += 1;
    }
    let game_time = state.game_time();
    let view = blocks(&mut state.world.chunks, &mut state.block_changes, game_time);
    (view, &mut state.interaction.random)
}

/// `before` as `hurtAndBreak` leaves a stack that broke: one item at its maximum damage.
fn broken_stack(before: &ItemStack) -> ItemStack {
    let mut worn = before.clone();
    worn.set(
        plank_items::components::ComponentType::DAMAGE,
        plank_items::components::ComponentValue::Int(worn.max_damage().unwrap_or(0)),
    );
    worn
}

impl ServerState {
    /// `handlePlayerAction`: actions 0–3 (digging) here; the others belong to the item entity
    /// (4, 5) and inventory (6, 7, 8) packages, merged into this dispatch by the lead.
    pub(super) fn handle_player_action(&mut self, connection: ConnectionId, packet: PlayerAction) {
        use plank_game::interaction::dig::DigAction;
        let action = match packet.action {
            PlayerActionKind::StartDestroyBlock => DigAction::Start,
            PlayerActionKind::ChangeDestroyDirection => DigAction::ChangeDirection,
            PlayerActionKind::AbortDestroyBlock => DigAction::Abort,
            PlayerActionKind::StopDestroyBlock => DigAction::Stop,
            other => {
                trace!("connection {connection}: player action {other:?} not handled yet");
                return;
            }
        };
        self.handle_dig(
            connection,
            action,
            packet.pos,
            packet.face,
            packet.sequence.0,
        );
    }

    /// The lag-compensation tick now (`millis / 50` of the loop's monotonic clock).
    fn lag_tick(&self, now: Instant) -> i32 {
        let millis =
            u64::try_from(now.duration_since(self.started).as_millis()).unwrap_or(u64::MAX);
        lag_compensation_tick(millis)
    }

    /// D7 step 6b: every player's digging tick (`ServerPlayerGameMode.tick`) at this tick's
    /// lag-compensation clock. Block changes made here are broadcast next tick, like vanilla.
    ///
    /// The tick's level events and crack stages go out at once: Paper sends them from the
    /// player's entity tick, which runs before the connection tick that sends the
    /// acknowledgements, so the first digging particles of a START reach the digger before
    /// its acknowledgement. Drops stay in the outbox for the next broadcast.
    pub(super) fn tick_digging(&mut self, now: Instant) {
        let now_tick = self.lag_tick(now);
        // M12: a parked player (in another level) keeps their digging state for their own
        // level's tick; only players who left lose it.
        let mut gone: Vec<ConnectionId> = self.interaction.digs.keys().copied().collect();
        gone.retain(|id| !self.is_placed(*id));
        for id in gone {
            self.interaction.digs.remove(&id);
        }
        let players = &self.players;
        let mut ids: Vec<ConnectionId> = self
            .interaction
            .digs
            .keys()
            .copied()
            .filter(|id| players.contains_key(id))
            .collect();
        ids.sort_unstable();
        for connection in ids {
            self.tick_dig(connection, now_tick);
        }
        let items = super::broadcast::dispatch_events(
            &mut self.block_changes,
            &mut self.players,
            self.world.level,
            false,
            i32::from(self.settings.view_distance) * 16,
        );
        for item in items {
            self.block_changes.context.events.push(item);
        }
    }

    /// Before the broadcast (D7 step 6a): drops of removed blocks become item spawns, and the
    /// sections whose blocks changed go to storage for their points of interest.
    pub(super) fn prepare_world_outbox(&mut self) {
        let block_drops = self.game_rule_bool("block_drops");
        let game_time = self.game_time();
        let mut view = blocks(&mut self.world.chunks, &mut self.block_changes, game_time);
        plank_game::loot::resolve_drop_resources(
            &mut view,
            &mut self.interaction.random,
            block_drops,
        );
        self.forward_poi_invalidations();
    }

    /// D11: the changed sections, per chunk, as `PoiInvalidation`s. The outbox records
    /// sections, not positions; each section is given by its lowest corner, which storage
    /// uses only to find the section (Paper rebuilds a `Valid:0b` section from its blocks).
    fn forward_poi_invalidations(&mut self) {
        let sections = self.block_changes.context.events.take_poi_sections();
        if sections.is_empty() {
            return;
        }
        let mut per_chunk: Vec<(ChunkPos, Vec<BlockPos>)> = Vec::new();
        for section in sections {
            let corner = BlockPos::new(section.x << 4, section.y << 4, section.z << 4);
            let chunk = section.chunk();
            // Terrain that is not saved says nothing about the stored chunk's points.
            if !self.world.chunks.is_persistent(chunk) {
                continue;
            }
            match per_chunk.iter_mut().find(|(c, _)| *c == chunk) {
                Some((_, positions)) => positions.push(corner),
                None => per_chunk.push((chunk, vec![corner])),
            }
        }
        for (chunk, changed) in per_chunk {
            let request = self.storage.invalidate_poi(
                ChunkKey::new(self.world.level, chunk),
                PoiInvalidation { changed },
            );
            self.world.chunks.note_poi_request(chunk, request);
        }
    }

    /// The player's main-hand stack (a locked stack counts as empty, D19).
    fn main_hand(&self, connection: ConnectionId) -> ItemStack {
        self.players
            .get(&connection)
            .map_or_else(ItemStack::default, |player| {
                player.inventory().items.main_hand_stack()
            })
    }

    /// Wears the player's main-hand tool by `amount` (`ItemStack.hurtAndBreak` with the
    /// level random for Unbreaking; creative players are spared). A tool that breaks is
    /// removed and entity event 47 (`MAINHAND_BREAK`: the break sound and particles) goes to
    /// the player and everyone tracking them; the new stack reaches the player with the next
    /// menu broadcast and the trackers with the equipment update that follows it.
    fn damage_main_hand(&mut self, connection: ConnectionId, amount: i32) {
        if amount == 0 {
            return;
        }
        let Some(player) = self.players.get_mut(&connection) else {
            return;
        };
        let infinite_materials = player.game_mode() == plank_types::GameMode::Creative;
        let items = &mut player.inventory_mut().items;
        if items.main_hand().is_locked() {
            return;
        }
        let mut stack = items.main_hand_stack();
        // The breaking hit empties the stack, so the stack before it is kept for the
        // trigger and the award.
        let before = stack.clone();
        let random = &mut self.interaction.random.level;
        let result = hurt_and_break(&mut stack, amount, infinite_materials, random);
        if result == Durability::Unchanged {
            return;
        }
        items.set_main_hand(stack.clone());
        let mut worn = stack.clone();
        if result == Durability::Broke {
            self.broadcast_entity_event_and_self(connection, MAINHAND_BREAK_EVENT);
            worn = broken_stack(&before);
        }
        self.report_wear(connection, worn);
    }

    /// The lent hand back after an interaction with a mob (see
    /// [`plank_game::entity::mob::held`]): the stack as the mob's rules left it (nothing for a
    /// creative player unless the hand got another stack, as `Player.interactOn` restores the
    /// count), its damage, the filled-bucket trigger and the items the player receives.
    ///
    /// The changed stack reaches the player with the next menu broadcast.
    pub(in crate::game) fn take_back_hand(
        &mut self,
        connection: ConnectionId,
        before: &ItemStack,
        held: HeldUse,
    ) {
        let hand = held.hand;
        let changed = held.replaced || (!held.creative && held.stack != *before);
        if changed {
            self.store_hand_stack(connection, hand, held.stack.clone());
        }
        if held.wear > 0 {
            self.damage_hand_item(connection, hand, &held.stack, held.wear);
        }
        // `Bucketable.bucketMobPickup`: a caught fish or sulfur cube in a bucket fires the
        // filled-bucket trigger with the filled stack.
        if let Some(filled) = held.filled {
            self.trigger_now(
                connection,
                crate::game::advancements::TriggerEvent::Facts {
                    trigger: plank_game::award::trigger::FILLED_BUCKET,
                    facts: Box::new(plank_game::award::TriggerFacts {
                        item: Some(filled),
                        ..plank_game::award::TriggerFacts::default()
                    }),
                },
            );
        }
        for gift in held.gifts {
            let (stack, unless_present) = match gift {
                HeldGift::OrDrop(stack) => (stack, false),
                HeldGift::UnlessPresent(stack) => (stack, true),
                HeldGift::Add(mut stack) => {
                    let creative = held.creative;
                    if let Some(player) = self.players.get_mut(&connection) {
                        player.inventory_mut().items.add(&mut stack, creative);
                    }
                    continue;
                }
            };
            self.give_after_use(
                connection,
                plank_game::interaction::use_on::GiveItem {
                    stack,
                    unless_present,
                },
            );
        }
    }

    /// The held slot, or the whole inventory with `all`, to the client again after a
    /// refused interaction with a mob.
    pub(in crate::game) fn resync_hand(
        &mut self,
        connection: ConnectionId,
        off_hand: bool,
        all: bool,
    ) {
        self.resync_held_slot(connection, off_hand, all);
    }

    /// M11b FI: Paper's refused `PlayerBucketEntityEvent` on `connection`'s `hand` (`before`,
    /// the water bucket): the whole inventory again for a creative player or a stack of more
    /// than one, else the held slot (the client already swapped its bucket).
    pub(in crate::game) fn refuse_bucket_entity(
        &mut self,
        connection: ConnectionId,
        hand: Hand,
        before: &ItemStack,
    ) {
        let creative = self
            .players
            .get(&connection)
            .is_some_and(|player| player.game_mode() == plank_types::GameMode::Creative);
        let all = creative || before.count() > 1;
        self.resync_held_slot(connection, hand == Hand::Off, all);
    }

    /// `hurtAndBreak(amount, player, hand)` of the `before` stack in `hand` (a creative player's
    /// is spared): the stack stored back, the hand's break event when it broke.
    pub(in crate::game) fn damage_hand_item(
        &mut self,
        connection: ConnectionId,
        hand: Hand,
        before: &ItemStack,
        amount: i32,
    ) {
        let Some(player) = self.players.get(&connection) else {
            return;
        };
        let infinite_materials = player.game_mode() == plank_types::GameMode::Creative;
        let mut stack = before.clone();
        let random = &mut self.interaction.random.level;
        let result = hurt_and_break(&mut stack, amount, infinite_materials, random);
        if result == Durability::Unchanged {
            return;
        }
        self.store_hand_stack(connection, hand, stack.clone());
        let mut worn = stack;
        if result == Durability::Broke {
            let event = match hand {
                Hand::Main => MAINHAND_BREAK_EVENT,
                Hand::Off => use_item_on::OFFHAND_BREAK_EVENT,
            };
            self.broadcast_entity_event_and_self(connection, event);
            worn = broken_stack(before);
        }
        self.report_wear(connection, worn);
    }

    /// `ItemStack.hurtAndBreak`'s tail for `worn` (the stack with its new damage, a broken
    /// one at its maximum): the `item_durability_changed` trigger, and the `broken`
    /// statistic (`onEquippedItemBroken`).
    fn report_wear(&mut self, connection: ConnectionId, worn: ItemStack) {
        let remaining = worn
            .max_damage()
            .map_or(0, |max| max.saturating_sub(worn.damage()));
        let broken = (remaining == 0).then(|| worn.item().name().to_owned());
        self.trigger(
            connection,
            super::advancements::TriggerEvent::ItemDurabilityChanged {
                item: worn,
                durability: remaining,
            },
        );
        if let Some(item) = broken {
            self.award_stat(
                connection,
                plank_game::stat::StatKey::new(plank_game::stat::StatKind::Broken, item),
                1,
            );
        }
    }

    /// `ServerLevel.broadcastEntityEvent` for a player: to the player and every player
    /// tracking them.
    fn broadcast_entity_event_and_self(&mut self, connection: ConnectionId, event: i8) {
        let Some(player) = self.players.get(&connection) else {
            return;
        };
        let entity_id = player.entity_id();
        let percentage = self.settings.broadcast_range_percentage();
        let mut targets: Vec<ConnectionId> = self
            .players
            .values()
            .filter(|viewer| {
                viewer.connection_id() == connection
                    || super::tracking::can_see(
                        viewer,
                        player,
                        percentage,
                        i32::from(self.settings.view_distance),
                    )
            })
            .map(super::player::Player::connection_id)
            .collect();
        targets.sort_unstable();
        for target in targets {
            if let Some(viewer) = self.players.get_mut(&target) {
                viewer.send(&EntityEvent { entity_id, event });
            }
        }
    }

    /// The view of a player the digging rules need, or `None` when they are gone.
    #[allow(
        clippy::cast_possible_truncation,
        reason = "vanilla casts the double attribute value to float"
    )]
    fn digger_of<'a>(
        &self,
        connection: ConnectionId,
        main_hand: &'a ItemStack,
    ) -> Option<Digger<'a>> {
        let player = self.players.get(&connection)?;
        let feet = player.pos();
        // `getEyePosition`: the pose's eye height (crouching, swimming, ...).
        let eyes = Vec3::new(feet.x, feet.y + player.eye_height(), feet.z);
        let uuid = player.uuid();
        let spawn_point = self.world.level_state.spawn();
        let spawn = spawn_point.pos;
        let any_ops = self.admin.snapshot().ops().next().is_some();
        let in_water = eyes_in_water_at(&self.world.chunks, eyes);
        let attribute = |name: &str| player.living().attributes.value(name) as f32;
        Some(Digger {
            entity_id: player.entity_id(),
            uuid: uuid.as_u128(),
            mode: player.game_mode(),
            main_hand,
            secondary_use: self.tracking.is_holding_shift(connection),
            conditions: DigConditions {
                attributes: MiningAttributes {
                    // `getAttributeValue` of the live map: `/attribute` writes it, and the
                    // equipment modifiers (the held item's Efficiency) are already in it.
                    mining_efficiency: attribute("minecraft:mining_efficiency"),
                    block_break_speed: attribute("minecraft:block_break_speed"),
                    submerged_mining_speed: attribute("minecraft:submerged_mining_speed"),
                },
                eyes_in_water: in_water,
                on_ground: player.facts_on_ground(),
                effect_factors: plank_game::living::effects::behaviour::dig_speed_factors(
                    &player.living().effects,
                ),
            },
            op_level: self.op_level(uuid),
            spawn_protection: SpawnProtection {
                spawn,
                radius: self.settings.spawn_protection,
                any_ops,
                is_op: self.is_op(uuid),
                in_spawn_dimension: player.level() == spawn_point.level,
            },
            feet,
            eyes,
            interaction_range: player
                .living()
                .attributes
                .value("minecraft:block_interaction_range"),
            block_drops: self.game_rule_bool("block_drops"),
        })
    }
}

impl ServerState {
    /// ADR 0022: asks `player.interact` for a use of `hand` holding `stack`; `true` when a
    /// hook cancelled it.
    fn interact_cancelled(
        &self,
        connection: ConnectionId,
        action: InteractAction,
        hand: Hand,
        stack: &ItemStack,
    ) -> bool {
        let Some(player) = self.players.get(&connection) else {
            return false;
        };
        let who = PlayerRef {
            entity_id: player.entity_id(),
            uuid: player.uuid().as_u128(),
        };
        let scope = self.hook_scope();
        self.ports
            .hooks
            .ask(|hooks| {
                let event = Interact {
                    player: who,
                    action,
                    main_hand: hand == Hand::Main,
                    item: (!stack.is_empty()).then(|| ItemRef::of(stack)),
                };
                hooks.interact(scope, &event)
            })
            .is_cancelled()
    }
}

/// `isEyeInFluid(WATER)` over the loaded chunks.
fn eyes_in_water_at(chunks: &ChunkManager, eyes: Vec3) -> bool {
    let state_at = |pos: BlockPos| {
        // `& 15` keeps 0..=15.
        #[allow(clippy::cast_sign_loss)]
        let (x, z) = ((pos.x & 15) as usize, (pos.z & 15) as usize);
        chunks
            .get(pos.chunk())
            .map_or(0, |chunk| chunk.block(x, pos.y, z))
    };
    eyes_in_water(&state_at, eyes)
}
