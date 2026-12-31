//! Digging state machine with Paper's wall-clock timing (D12, BI §1.4–1.5, §2.2, §5.1;
//! spike S3).
//!
//! [`DigState`] is a player's `ServerPlayerGameMode` digging half, with Paper's changes:
//!
//! * the clock is the level's lag-compensation tick (wall-clock milliseconds / 50), taken once
//!   per tick by [`DigState::tick`]; packets handled between ticks use the value of the last
//!   tick, so a STOP is judged by real elapsed time even when the server runs slowly (S3: a
//!   STOP after 5.6 s is accepted at `/tick rate 5`);
//! * a delayed destroy (a STOP below 0.7) measures `now − start` instead of passing the start
//!   tick as the elapsed time (vanilla's bug finishes it on the next tick);
//! * unloaded chunks and out-of-range positions are acknowledged and ignored before the rules
//!   run ([`DigState::handle`] returns [`DigOutcome::default`]); digging into an unloaded chunk
//!   stops;
//! * `blockActionRestricted` is checked before the creative-tool check in `destroyBlock`, an
//!   air block is refused (with a resync), and a mismatched ABORT of a stale position clears
//!   only a loaded one;
//! * a survival player may not break a container whose loot table was never rolled (D23, a
//!   known difference): the break is refused like a cancelled `BlockBreakEvent`, and the
//!   block and its block entity are resent.
//!
//! Side effects go to the world's outbox: `block_destruction` stages to the other players
//! ([`WorldEvent::BlockDestruction`]), level events 2019/2020 (progress particles, every tick,
//! with sound every fourth) and 2001 (break effects, not to the breaker), drops as
//! [`WorldEvent::SpawnItem`]. What only the digger receives at once is returned as
//! [`DigReply`]s; the acknowledgement itself is the caller's (after every digging packet).

use plank_items::{ComponentType, ItemStack};
use plank_types::{BlockPos, GameMode, Vec3};

use super::destroy_speed::{DigConditions, destroy_progress, has_correct_tool_for_drops, tool_of};
use super::rules::{
    self, DIG_RANGE_BUFFER, IGNORE_DIG_DISTANCE, SpawnProtection, block_action_restricted,
    can_destroy_block, can_use_command_blocks, can_use_game_master_blocks, instabuild,
    is_game_master_block, within_block_interaction_range, within_world_border,
};
use crate::blocks::families::double;
use crate::entity::EntityRef;
use crate::loot::drops::{self, Breaker, DropRandom};
use crate::loot::eval::Neighbours;
use crate::world::events::WorldEvent;
use crate::world::game_event::{GameEvent, GameEventContext, block_center};
use crate::world::{self, BlockWorld};
use crate::{fire, piston};

/// Level event: break particles and sound (data: the broken state).
pub const LEVEL_EVENT_DESTROY_BLOCK: i32 = 2001;
/// Level event: digging particles.
pub const LEVEL_EVENT_DESTROY_PROGRESS: i32 = 2019;
/// Level event: digging particles and sound.
pub const LEVEL_EVENT_DESTROY_PROGRESS_SOUND: i32 = 2020;

/// The fraction of progress from which STOP breaks the block at once.
pub const STOP_THRESHOLD: f32 = 0.7;

/// Milliseconds per lag-compensation tick.
pub const MILLIS_PER_TICK: u64 = 50;

/// The lag-compensation tick of a monotonic clock reading (`millis / 50`, as Java's `int`).
pub fn lag_compensation_tick(millis: u64) -> i32 {
    // Java narrows the long to an int; the low 32 bits wrap like it does.
    #[allow(clippy::cast_possible_truncation)]
    let tick = (millis / MILLIS_PER_TICK) as u32;
    tick.cast_signed()
}

/// The digging actions of `player_action` (ordinals 0–3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DigAction {
    /// `START_DESTROY_BLOCK`.
    Start,
    /// `CHANGE_DESTROY_DIRECTION`.
    ChangeDirection,
    /// `ABORT_DESTROY_BLOCK`.
    Abort,
    /// `STOP_DESTROY_BLOCK`.
    Stop,
}

/// The digging player, as the rules need it.
#[derive(Debug, Clone, Copy)]
pub struct Digger<'a> {
    /// Entity id.
    pub entity_id: i32,
    /// UUID (the hooks name the player by both, ADR 0022).
    pub uuid: u128,
    /// Game mode.
    pub mode: GameMode,
    /// The main-hand stack.
    pub main_hand: &'a ItemStack,
    /// `isSecondaryUseActive`: the sneak key (the debug stick cycles backwards).
    pub secondary_use: bool,
    /// Speed modifiers.
    pub conditions: DigConditions,
    /// Operator level (game-master blocks).
    pub op_level: u8,
    /// Spawn protection for this player.
    pub spawn_protection: SpawnProtection,
    /// Feet position.
    pub feet: Vec3,
    /// Eye position.
    pub eyes: Vec3,
    /// `minecraft:block_interaction_range`.
    pub interaction_range: f64,
    /// The `block_drops` game rule.
    pub block_drops: bool,
}

/// Something only the digger receives, at once (before the next tick's acknowledgement).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DigReply {
    /// `block_update` with the block's current state (the client's prediction is undone).
    BlockUpdate(BlockPos),
    /// The red `build.spawn_protection` overlay for the position.
    SpawnProtection(BlockPos),
    /// Paper's "send block entities after destroy prediction": acknowledge now, then send the
    /// block entity data of the position (the client cleared it when it predicted the break).
    AckNowWithBlockEntity(BlockPos),
    /// The block entity data of the position, now (a refused delayed destroy: no
    /// acknowledgement is pending).
    BlockEntity(BlockPos),
}

/// What a digging packet or tick did beyond the outbox.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DigOutcome {
    /// Packets for the digger, in order.
    pub replies: Vec<DigReply>,
    /// Durability the main-hand tool lost (`ItemStack.mineBlock`: the `tool` component's
    /// `damage_per_block` when the block is not instant); the inventory applies it.
    pub tool_damage: i32,
    /// Food exhaustion the break cost the digger (`Block.playerDestroy`'s 0.005, only on
    /// the correct-tool non-creative path); the application applies it.
    pub exhaustion: f32,
    /// Whether a block was broken.
    pub broke: bool,
    /// The break was refused as Paper refuses a cancelled `BlockBreakEvent` (the block and
    /// its block entity are resent): by the `block.break` hook (ADR 0022), or (D23) because
    /// the block is a container whose loot table was never rolled.
    pub break_cancelled: bool,
    /// The main-hand stack after the debug stick selected a property; the inventory
    /// applies it.
    pub held_item: Option<ItemStack>,
    /// A message above the hotbar for the digger: the debug stick's property message.
    pub message: Option<(&'static str, Vec<String>)>,
}

/// A player's digging state (`ServerPlayerGameMode`'s digging fields).
#[derive(Debug, Clone, PartialEq)]
pub struct DigState {
    game_ticks: i32,
    destroy_progress_start: i32,
    is_destroying: bool,
    destroy_pos: BlockPos,
    destroy_face: u8,
    has_delayed_destroy: bool,
    delayed_destroy_pos: BlockPos,
    delayed_tick_start: i32,
    last_sent_state: i32,
}

const ORIGIN: BlockPos = BlockPos::new(0, 0, 0);

/// What the next [`DigState::tick`] has to look at.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TickWork {
    /// Nothing but the game mode's clock: no view of the world is needed.
    Idle,
    /// The crack stages of the block being dug: it reads that block and breaks nothing.
    Cracks,
    /// A delayed destroy, which may break its block in this tick.
    Delayed,
}

impl DigState {
    /// A player who is not digging; `now_tick` is the current lag-compensation tick (Paper
    /// starts the game mode's clock there).
    pub const fn new(now_tick: i32) -> Self {
        Self {
            game_ticks: now_tick,
            destroy_progress_start: 0,
            is_destroying: false,
            destroy_pos: ORIGIN,
            destroy_face: 0,
            has_delayed_destroy: false,
            delayed_destroy_pos: ORIGIN,
            delayed_tick_start: 0,
            last_sent_state: -1,
        }
    }

    /// What the next tick does, so that its caller builds no more of a world view than it
    /// reads.
    pub const fn tick_work(&self) -> TickWork {
        if self.has_delayed_destroy {
            TickWork::Delayed
        } else if self.is_destroying {
            TickWork::Cracks
        } else {
            TickWork::Idle
        }
    }

    /// The whole of an idle tick: the clock moves to `now_tick`.
    pub const fn tick_idle(&mut self, now_tick: i32) {
        self.game_ticks = now_tick;
    }

    /// Whether the player is digging a block (after START, before STOP/ABORT).
    pub const fn is_destroying(&self) -> bool {
        self.is_destroying
    }

    /// Whether a delayed destroy is running.
    pub const fn has_delayed_destroy(&self) -> bool {
        self.has_delayed_destroy
    }

    /// The block being dug.
    pub const fn destroy_pos(&self) -> BlockPos {
        self.destroy_pos
    }

    /// `handlePlayerAction` for the four digging actions, with Paper's early return: an
    /// unloaded chunk or a block out of reach is ignored (the caller still acknowledges).
    pub fn handle(
        &mut self,
        world: &mut dyn BlockWorld,
        random: &mut DropRandom,
        digger: &Digger<'_>,
        action: DigAction,
        pos: BlockPos,
        face: u8,
    ) -> DigOutcome {
        let mut out = DigOutcome::default();
        if !world.is_loaded(pos)
            || !within_block_interaction_range(
                digger.eyes,
                pos,
                digger.interaction_range,
                DIG_RANGE_BUFFER,
            )
        {
            return out;
        }
        self.handle_block_break_action(world, random, digger, action, pos, face, &mut out);
        out
    }

    /// `ServerPlayerGameMode.handleBlockBreakAction`.
    #[allow(clippy::too_many_arguments)]
    fn handle_block_break_action(
        &mut self,
        world: &mut dyn BlockWorld,
        random: &mut DropRandom,
        digger: &Digger<'_>,
        action: DigAction,
        pos: BlockPos,
        face: u8,
        out: &mut DigOutcome,
    ) {
        if !within_block_interaction_range(
            digger.eyes,
            pos,
            digger.interaction_range,
            DIG_RANGE_BUFFER,
        ) {
            // Unreachable after the early return; kept for the shape of Paper's code.
            let far = IGNORE_DIG_DISTANCE * IGNORE_DIG_DISTANCE;
            if rules::distance_to_corner_squared(digger.feet, pos) < far
                && self.is_destroying
                && action == DigAction::Abort
            {
                self.abort(world, digger, pos);
            }
            return;
        }
        let max_y = world.min_y() + world.height() - 1;
        if pos.y > max_y {
            out.replies.push(DigReply::BlockUpdate(pos));
            return;
        }
        match action {
            DigAction::Start => self.start(world, random, digger, pos, face, out),
            DigAction::ChangeDirection => self.destroy_face = face,
            DigAction::Stop => {
                if pos != self.destroy_pos {
                    return;
                }
                let ticks = self.game_ticks.wrapping_sub(self.destroy_progress_start);
                let state = world.state(pos);
                if plank_data::blocks::is_air(state) {
                    return;
                }
                let progress = progress_of(digger, state) * ticks_factor(ticks);
                if progress >= STOP_THRESHOLD {
                    self.is_destroying = false;
                    destruction(world, digger, pos, -1);
                    Self::destroy_and_ack(world, random, digger, pos, out);
                    return;
                }
                if !self.has_delayed_destroy {
                    self.is_destroying = false;
                    self.has_delayed_destroy = true;
                    self.delayed_destroy_pos = pos;
                    self.delayed_tick_start = self.destroy_progress_start;
                }
            }
            DigAction::Abort => self.abort(world, digger, pos),
        }
    }

    fn start(
        &mut self,
        world: &mut dyn BlockWorld,
        random: &mut DropRandom,
        digger: &Digger<'_>,
        pos: BlockPos,
        face: u8,
        out: &mut DigOutcome,
    ) {
        if digger.spawn_protection.protects(pos) {
            out.replies.push(DigReply::SpawnProtection(pos));
            return;
        }
        if !within_world_border(&world.world_border(), pos) {
            out.replies.push(DigReply::BlockUpdate(pos));
            out.replies.push(DigReply::AckNowWithBlockEntity(pos));
            return;
        }
        if instabuild(digger.mode) {
            Self::destroy_and_ack(world, random, digger, pos, out);
            return;
        }
        if block_action_restricted(digger.mode, digger.main_hand, world.as_dyn(), pos) {
            out.replies.push(DigReply::BlockUpdate(pos));
            return;
        }
        self.destroy_progress_start = self.game_ticks;
        let state = world.state(pos);
        let air = plank_data::blocks::is_air(state);
        // `attack` (note blocks play, redstone ore lights up); no enchantment reacts to a hit
        // block here. The progress is the one of the state before the attack, as in vanilla.
        if !air {
            world
                .behaviour()
                .attack(world, state, pos, digger.entity_id);
        }
        let progress = if air { 1.0 } else { progress_of(digger, state) };
        if !air && progress >= 1.0 {
            Self::destroy_and_ack(world, random, digger, pos, out);
            return;
        }
        if self.is_destroying {
            out.replies.push(DigReply::BlockUpdate(self.destroy_pos));
        }
        self.is_destroying = true;
        self.destroy_pos = pos;
        self.destroy_face = face;
        let stage = stage_of(progress);
        destruction(world, digger, pos, stage);
        self.last_sent_state = stage;
    }

    /// `abortDestroyBlock`, with Paper's handling of a stale position.
    fn abort(&mut self, world: &mut dyn BlockWorld, digger: &Digger<'_>, pos: BlockPos) {
        self.is_destroying = false;
        if self.destroy_pos != pos && self.destroy_pos != ORIGIN {
            if world.is_loaded(self.destroy_pos) {
                destruction(world, digger, self.destroy_pos, -1);
            }
            self.destroy_pos = ORIGIN;
        }
        destruction(world, digger, pos, -1);
    }

    /// `destroyAndAck`: a refused break resyncs the block; a break refused for a pending loot
    /// table also gets the acknowledgement at once and the block entity data (Paper's cancelled
    /// `BlockBreakEvent`, D23).
    fn destroy_and_ack(
        world: &mut dyn BlockWorld,
        random: &mut DropRandom,
        digger: &Digger<'_>,
        pos: BlockPos,
        out: &mut DigOutcome,
    ) {
        if !destroy_block(world, random, digger, pos, out) {
            out.replies.push(DigReply::BlockUpdate(pos));
            if out.break_cancelled {
                out.replies.push(DigReply::AckNowWithBlockEntity(pos));
            }
        }
    }

    /// `ServerPlayerGameMode.tick`, from the player's tick: the clock moves to `now_tick`,
    /// then a delayed destroy progresses (and may break the block) or the digging particles
    /// and crack stages are sent.
    pub fn tick(
        &mut self,
        world: &mut dyn BlockWorld,
        random: &mut DropRandom,
        digger: &Digger<'_>,
        now_tick: i32,
    ) -> DigOutcome {
        let mut out = DigOutcome::default();
        self.game_ticks = now_tick;
        // A delayed destroy has the tick to itself, even while another block is being dug.
        if self.has_delayed_destroy {
            self.advance_delayed_destroy(world, random, digger, &mut out);
        } else if self.is_destroying {
            self.show_digging(world, digger);
        }
        out
    }

    /// Progresses the block whose STOP came too early: breaks it once it is done and forgets
    /// it when it is gone.
    fn advance_delayed_destroy(
        &mut self,
        world: &mut dyn BlockWorld,
        random: &mut DropRandom,
        digger: &Digger<'_>,
        out: &mut DigOutcome,
    ) {
        let target = self.delayed_destroy_pos;
        let state = world.state(target);
        if !world.is_loaded(target) || plank_data::blocks::is_air(state) {
            self.has_delayed_destroy = false;
            return;
        }
        let spent = self.game_ticks.wrapping_sub(self.delayed_tick_start);
        if self.increment_progress(world, digger, state, target, spent) >= 1.0 {
            self.has_delayed_destroy = false;
            // Vanilla resends nothing for a refused delayed destroy; the client has
            // predicted the break, so a D23 refusal resends the block and its data.
            if !destroy_block(world, random, digger, target, out) && out.break_cancelled {
                out.replies.push(DigReply::BlockUpdate(target));
                out.replies.push(DigReply::BlockEntity(target));
            }
        }
    }

    /// Keeps the block under the held button cracking: particles every tick, with their sound
    /// on every fourth.
    fn show_digging(&mut self, world: &mut dyn BlockWorld, digger: &Digger<'_>) {
        let target = self.destroy_pos;
        if !world.is_loaded(target) {
            self.is_destroying = false;
            return;
        }
        let state = world.state(target);
        if plank_data::blocks::is_air(state) {
            destruction(world, digger, target, -1);
            self.last_sent_state = -1;
            self.is_destroying = false;
            return;
        }
        let spent = self.game_ticks.wrapping_sub(self.destroy_progress_start);
        // A new crack stage goes out before this tick's particles.
        self.increment_progress(world, digger, state, target, spent);
        let event = if spent % 4 == 0 {
            LEVEL_EVENT_DESTROY_PROGRESS_SOUND
        } else {
            LEVEL_EVENT_DESTROY_PROGRESS
        };
        world.context().events.push(WorldEvent::LevelEvent {
            event,
            pos: target,
            data: i32::from(self.destroy_face),
            global: false,
            except: None,
        });
    }

    /// `incrementDestroyProgress`: progress × (ticks + 1), a new crack stage to the others when
    /// it changed.
    fn increment_progress(
        &mut self,
        world: &mut dyn BlockWorld,
        digger: &Digger<'_>,
        state: u16,
        pos: BlockPos,
        ticks: i32,
    ) -> f32 {
        let progress = progress_of(digger, state) * ticks_factor(ticks);
        let stage = stage_of(progress);
        if stage != self.last_sent_state {
            destruction(world, digger, pos, stage);
            self.last_sent_state = stage;
        }
        progress
    }
}

fn progress_of(digger: &Digger<'_>, state: u16) -> f32 {
    destroy_progress(digger.main_hand, state, &digger.conditions)
}

/// `ticks + 1` as the float vanilla multiplies by.
fn ticks_factor(ticks: i32) -> f32 {
    // Java widens the int sum to float the same way.
    #[allow(clippy::cast_precision_loss)]
    let factor = ticks.wrapping_add(1) as f32;
    factor
}

/// `(int)(progress × 10)`: Java's saturating float-to-int cast.
fn stage_of(progress: f32) -> i32 {
    // `as` saturates like Java's narrowing (NaN gives 0 in both).
    #[allow(clippy::cast_possible_truncation)]
    let stage = (progress * 10.0) as i32;
    stage
}

/// `ServerLevel.destroyBlockProgress`: the crack stage to every other player within 32 blocks.
fn destruction(world: &mut dyn BlockWorld, digger: &Digger<'_>, pos: BlockPos, progress: i32) {
    world.context().events.push(WorldEvent::BlockDestruction {
        breaker: digger.entity_id,
        pos,
        progress,
    });
}

/// `ServerPlayerGameMode.destroyBlock` with Paper's order of checks. Returns whether the
/// break went through (a refusal makes the caller resync).
pub fn destroy_block(
    world: &mut dyn BlockWorld,
    random: &mut DropRandom,
    digger: &Digger<'_>,
    pos: BlockPos,
    out: &mut DigOutcome,
) -> bool {
    let state = world.state(pos);
    if block_action_restricted(digger.mode, digger.main_hand, world.as_dyn(), pos) {
        return false;
    }
    if digger.main_hand.item().name() == "minecraft:debug_stick" {
        debug_stick_destroy(world, digger, state, pos, out);
        return false;
    }
    if !can_destroy_block(digger.main_hand, digger.mode) {
        return false;
    }
    // ADR 0022: `block.break`, where Paper fires its `BlockBreakEvent`.
    let player = crate::hooks::PlayerRef {
        entity_id: digger.entity_id,
        uuid: digger.uuid,
    };
    let context = world.context_ref();
    let decision = context.hooks.ask(|hooks| {
        let event = crate::hooks::BlockBreak { player, pos, state };
        hooks.block_break(context.hook_scope(), &event)
    });
    if decision.is_cancelled() {
        out.break_cancelled = true;
        return false;
    }
    // A `block.break` without drop items drops nothing the break spawns (Paper captures it).
    let drop_items = decision
        .modification()
        .is_none_or(|change: crate::hooks::BreakChange| change.drop_items);
    let block_drops = digger.block_drops && drop_items;
    if plank_data::blocks::is_air(state) {
        return false;
    }
    let block_entity = world.block_entity(pos).cloned();
    // The beehive's occupants before the break (the trigger counts from them).
    let bee_count = crate::blocks::beehive::is_hive(state).then(|| {
        if let Some(live) = world.context_ref().block_entities.get(pos)
            && let crate::block_entity::LiveState::Beehive(hive) = &live.state
        {
            hive.stored.len()
        } else {
            block_entity.as_ref().map_or(0, |entity| {
                crate::block_entity::beehive::BeehiveLive::decode(&entity.nbt)
                    .stored
                    .len()
            })
        }
    });
    // Paper lets its extra command-block right break command blocks too; the other
    // game-master blocks keep level 2.
    if is_game_master_block(state)
        && !(can_use_game_master_blocks(digger.mode, digger.op_level)
            || (crate::blocks::command_block::is_command_block(state)
                && can_use_command_blocks(digger.mode, digger.op_level)))
    {
        world.block_changed(pos);
        return false;
    }
    // Breaking would destroy a locked stack: refused like every other action on it, and the
    // client gets the block and its data back.
    if block_entity.as_ref().is_some_and(drops::holds_locked_stack) {
        out.break_cancelled = true;
        return false;
    }
    // What a loot table may ask about, before this break changes anything.
    let around = Neighbours::at(world.as_dyn(), pos);
    let adjusted =
        player_will_destroy(world, digger, pos, state, block_entity.as_ref(), drop_items);
    // `playerWillDestroy` may have unpacked the live block entity (a survival shulker
    // break): the drops below read the current one, as vanilla's do.
    let block_entity = world.block_entity(pos).cloned().or(block_entity);
    let changed = world::remove_block(world, pos, false);
    if changed {
        world
            .context()
            .observe(|| crate::hooks::Observed::BlockBroken { player, pos, state });
    }
    if instabuild(digger.mode) {
        out.broke = changed;
        return true;
    }
    let tool = digger.main_hand.clone();
    let can_destroy = award_mined(world, digger, &tool, adjusted, state, changed, out);
    if changed && can_destroy {
        let digger = Digger {
            block_drops,
            ..*digger
        };
        player_destroy(
            world,
            random,
            &digger,
            pos,
            adjusted,
            block_entity.as_ref(),
            around,
            &tool,
            bee_count,
            drop_items,
        );
    }
    out.broke = changed;
    true
}

/// `ItemStack.mineBlock`'s use count and the mined statistic of `Block.playerDestroy`:
/// a tool that mined a block counts its use (the damage follows as its own outcome), and
/// a block destroyed with the correct tool awards the mined statistic and 0.005 of food
/// exhaustion. Returns whether the tool is correct for drops.
fn award_mined(
    world: &mut dyn BlockWorld,
    digger: &Digger<'_>,
    tool: &ItemStack,
    adjusted: u16,
    state: u16,
    changed: bool,
    out: &mut DigOutcome,
) -> bool {
    let can_destroy = has_correct_tool_for_drops(tool, adjusted);
    if tool_of(tool).is_some() {
        world.context().award.award(
            digger.entity_id,
            crate::stat::StatKind::Used,
            tool.item().name(),
            1,
        );
    }
    out.tool_damage += mine_block_damage(tool, adjusted);
    if changed && can_destroy {
        if let Some(block) = plank_data::blocks::block_of_state(state) {
            world.context().award.award(
                digger.entity_id,
                crate::stat::StatKind::Mined,
                block.name,
                1,
            );
        }
        out.exhaustion += 0.005;
    }
    can_destroy
}

/// `DebugStickItem.canDestroyBlock`: the stick never breaks a block; a left-click selects
/// the block's next property instead (and may change the held stack).
fn debug_stick_destroy(
    world: &mut dyn BlockWorld,
    digger: &Digger<'_>,
    state: u16,
    pos: BlockPos,
    out: &mut DigOutcome,
) {
    let mut stack = digger.main_hand.clone();
    let done = super::debug_stick::handle_interaction(
        world,
        &mut stack,
        super::debug_stick::Click {
            pos,
            state,
            cycle: false,
            backward: digger.secondary_use,
        },
        can_use_game_master_blocks(digger.mode, digger.op_level),
    );
    if stack != *digger.main_hand {
        out.held_item = Some(stack);
    }
    out.message = done.message;
}

/// `Block.playerWillDestroy`: a creative player's non-empty shulker box or filled beehive
/// drops itself first (unless `drop_items` is off);
/// a survival player's break of a shulker box unpacks its pending loot table with the
/// player; a creative player's piston head destroys its fitting base first without drops
/// ([`piston::head::player_will_destroy`]); a door's upper half, a two-high plant's upper half
/// or a bed's foot broken without drops removes the other half first without drops
/// ([`double::prevent_other_half_drop`]); then the block's own part runs
/// ([`BlockBehaviour::player_will_destroy`](crate::blocks::BlockBehaviour::player_will_destroy):
/// fire's level event 1009, M9b D39) and the break particles and sound go to everyone but the
/// breaker (none for fire and soul fire: [`fire::place::spawns_destroy_particles`]).
/// (Otherwise the other half goes with its own shape update, after the removal.)
fn player_will_destroy(
    world: &mut dyn BlockWorld,
    digger: &Digger<'_>,
    pos: BlockPos,
    state: u16,
    block_entity: Option<&plank_world::BlockEntity>,
    drop_items: bool,
) -> u16 {
    if instabuild(digger.mode)
        && drop_items
        && let Some(entity) = block_entity
    {
        drops::creative_shulker_drop(world, pos, state, entity);
        if digger.block_drops {
            drops::creative_hive_drop(world, pos, state, entity);
        }
    }
    if !instabuild(digger.mode)
        && let Some(entity) = block_entity
        && plank_items::registry::entry_of("minecraft:block_entity_type", entity.kind)
            == Some("minecraft:shulker_box")
    {
        // `ShulkerBoxBlock.playerWillDestroy`: a survival break unpacks the pending loot
        // table with the player, so the dropped box carries the rolled contents and no
        // pending table (Paper force-clears it on the stack).
        crate::loot::container::unpack_block_entity(
            world,
            pos,
            Some(crate::loot::container::Looter {
                entity: digger.entity_id,
                luck: 0.0,
            }),
        );
    }
    if instabuild(digger.mode) && piston::is_head(state) {
        piston::head::player_will_destroy(world, state, pos);
    }
    double::prevent_other_half_drop(
        world,
        pos,
        state,
        digger.entity_id,
        instabuild(digger.mode),
        has_correct_tool_for_drops(digger.main_hand, state),
    );
    let adjusted = world.behaviour().player_will_destroy(
        world,
        state,
        pos,
        digger.entity_id,
        digger.main_hand,
    );
    // M11c1 (design 3.9): `Block.playerWillDestroy` angers the piglins guarding the block.
    if crate::entity::mob::kinds::piglin::is_guarded(adjusted) {
        crate::entity::mob::kinds::piglin::anger_nearby_piglins(world, digger.entity_id, false);
    }
    if fire::place::spawns_destroy_particles(adjusted) {
        world.context().events.push(WorldEvent::LevelEvent {
            event: LEVEL_EVENT_DESTROY_BLOCK,
            pos,
            data: i32::from(adjusted),
            global: false,
            except: Some(digger.entity_id),
        });
    }
    // `Block.playerWillDestroy` posts the destroy event last.
    world.post_game_event(
        GameEvent::BLOCK_DESTROY,
        block_center(pos),
        &GameEventContext::of_entity_and_state(EntityRef::Player(digger.entity_id), adjusted),
    );
    adjusted
}

/// `ItemStack.mineBlock`: durability lost by a tool (an item with a `tool` component)
/// breaking a block. `Item.mineBlock` wears it only on blocks that are not instant;
/// `ShearsItem.mineBlock` on every block but `#fire` (short grass, leaves, ...).
fn mine_block_damage(tool: &ItemStack, state: u16) -> i32 {
    let Some(component) = tool_of(tool) else {
        return 0;
    };
    let wears = if tool.item().name() == "minecraft:shears" {
        !crate::blocks::families::state::in_static_tag(state, "minecraft:fire")
    } else {
        super::destroy_speed::hardness(state) != 0.0
    };
    if !wears || tool.has(ComponentType::UNBREAKABLE) || tool.max_damage().is_none() {
        0
    } else {
        component.damage_per_block.max(0)
    }
}

/// `Block.playerDestroy`: the drops with the breaker's tool (the exhaustion is reported
/// by the caller), plus ice's melt into water when not mined with Silk Touch over
/// something that melts it.
#[allow(
    clippy::too_many_arguments,
    reason = "one argument per fact of the break"
)]
fn player_destroy(
    world: &mut dyn BlockWorld,
    random: &mut DropRandom,
    digger: &Digger<'_>,
    pos: BlockPos,
    state: u16,
    block_entity: Option<&plank_world::BlockEntity>,
    around: Neighbours,
    tool: &ItemStack,
    bee_count: Option<usize>,
    drop_items: bool,
) {
    drops::drop_resources(
        world,
        random,
        pos,
        state,
        block_entity,
        around,
        Breaker {
            entity: Some(digger.entity_id),
            tool,
        },
        digger.block_drops,
    );
    if let Some(held) = bee_count
        && let Some(hive) = block_entity
    {
        let staying = hive_destroyed(world, digger.entity_id, pos, state, &hive.nbt, held, tool);
        if drop_items {
            bee_nest_destroyed(world, digger.entity_id, pos, state, tool, staying);
        }
    }
    // `TurtleEggBlock.playerDestroy`: the clutch comes back with one egg less.
    if plank_data::blocks::block_of_state(state).is_some_and(|b| b.name == "minecraft:turtle_egg") {
        crate::entity::push_up::decrease_eggs(world, state, pos, false);
    }
    melt_ice(world, pos, state, tool);
}

/// `BeehiveBlock.playerDestroy` after the drops: without Silk Touch the occupants come out
/// after the breaker and the bees around are angered. Returns how many occupants stayed
/// inside.
fn hive_destroyed(
    world: &mut dyn BlockWorld,
    player: i32,
    pos: BlockPos,
    state: u16,
    nbt: &plank_nbt::Compound,
    held: usize,
    tool: &ItemStack,
) -> usize {
    if has_enchantment_in(tool, "minecraft:prevents_bee_spawns_when_mining") {
        held
    } else {
        let staying =
            crate::block_entity::beehive::release_removed(world, pos, state, nbt, Some(player));
        crate::redstone::signal::update_neighbour_for_output_signal(
            world,
            pos,
            crate::world::block_id(state),
        );
        crate::blocks::beehive::anger_nearby_bees(world, pos);
        staying
    }
}

/// The destroyed-hive trigger with the tool and the occupants that stayed inside.
fn bee_nest_destroyed(
    world: &mut dyn BlockWorld,
    player: i32,
    pos: BlockPos,
    state: u16,
    tool: &ItemStack,
    staying: usize,
) {
    world.context().award.trigger_facts(
        player,
        crate::award::trigger::BEE_NEST_DESTROYED,
        crate::award::TriggerFacts {
            block_state: Some(state),
            item: Some(tool.clone()),
            num_bees: Some(i32::try_from(staying).unwrap_or(i32::MAX)),
            position: Some(Vec3::new(
                f64::from(pos.x) + 0.5,
                f64::from(pos.y) + 0.5,
                f64::from(pos.z) + 0.5,
            )),
            ..crate::award::TriggerFacts::default()
        },
    );
}

/// Whether `tool` has an enchantment of the enchantment tag `tag`.
fn has_enchantment_in(tool: &ItemStack, tag: &str) -> bool {
    let tag = plank_data::tags::registry_tag("minecraft:enchantment", tag);
    match tool.get(ComponentType::ENCHANTMENTS) {
        Some(plank_items::ComponentValue::Enchantments(enchantments)) => enchantments
            .levels
            .keys()
            .any(|e| tag.is_some_and(|t| t.contains(e.id()))),
        _ => false,
    }
}

/// `IceBlock.playerDestroy`: without an enchantment from `#prevents_ice_melting`, ice above a
/// block of `#ice_melts_when_destroyed_above` or a liquid becomes its `meltsInto` (water, or
/// air for brittle ice); where water evaporates the block is only removed.
fn melt_ice(world: &mut dyn BlockWorld, pos: BlockPos, state: u16, tool: &ItemStack) {
    let Some(block) = plank_data::physics::block_of_state(state) else {
        return;
    };
    if !crate::blocks::classes::is_ice_block(block.class) {
        return;
    }
    if has_enchantment_in(tool, "minecraft:prevents_ice_melting") {
        return;
    }
    // Where water evaporates (the Nether), vanilla only removes the block.
    if world.context_ref().environment.water_evaporates {
        crate::world::remove_block(world, pos, false);
        return;
    }
    let below = world.state(BlockPos::new(pos.x, pos.y - 1, pos.z));
    let melts_tag = plank_data::tags::registry_tag(
        "minecraft:block",
        "minecraft:ice_melts_when_destroyed_above",
    );
    let below_melts = plank_data::blocks::block_index(below)
        .and_then(|i| u32::try_from(i).ok())
        .is_some_and(|id| melts_tag.is_some_and(|t| t.contains(id)));
    let liquid = plank_data::blocks::block_of_state(below)
        .is_some_and(|b| matches!(b.name, "minecraft:water" | "minecraft:lava"));
    if (below_melts || liquid)
        && let Some(melted) =
            plank_data::blocks::default_state(crate::blocks::classes::melts_into(block.class))
    {
        world.set_block_default(pos, melted, world::flags::UpdateFlags::ALL);
    }
}

#[cfg(test)]
mod tests;
