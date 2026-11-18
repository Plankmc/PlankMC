//! Where items come from: the world outbox, players' drop key and creative drops.
//!
//! # Outbox events (`WorldEvent`, `plank_game::world::events`)
//!
//! * `SpawnItem { pos, stack, motion, pickup_delay }` spawns one item **at `pos` exactly**
//!   (the emitter applies its own offsets, e.g. `plank_game::entity::item::container_scatter`
//!   for broken containers); `motion: None` means the constructor's random motion
//!   (`default_motion`). Not subject to the `block_drops` game rule.
//! * `DropResources { pos, state, block_entity, breaker }` is `Block.dropResources`: the block's
//!   loot ([`ServerState::block_loot`], package J's loot engine) popped with vanilla's
//!   `popResource` offsets, motion and 10-tick delay, when the `block_drops` game rule is on.
//!
//! Both are drained right after the outbox's packet side effects (D7 step 6a) and in push
//! order, so an item's pairing bundle follows the break's `level_event` like in Paper.
//!
//! # Player drops
//!
//! * `player_action` 4 (`DROP_ALL_ITEMS`) and 5 (`DROP_ITEM`), not for spectators:
//!   `removeFromSelected`, then `LivingEntity.drop`: viewers see the main hand swing, the item
//!   starts at the hand along the look direction with a 40-tick delay and the player as
//!   thrower. Paper kicks a player whose `DROP_ITEM` count in one tick reaches 20 after the
//!   first ("You dropped your items too quickly (Hacking?)"); `DROP_ALL_ITEMS` is not limited.
//! * Creative drops (`set_creative_mode_slot` with slot −1, package I's handler) go through
//!   [`ServerState::creative_drop`]: vanilla's `TickThrottler(20, 1480)`, a drop over the
//!   threshold is logged and ignored.

use plank_game::entity::item::{SpawnSpec, default_motion, player_drop, pop_resource};
use plank_game::world::events::WorldEvent;
use plank_items::ItemStack;
use plank_ports::ConnectionId;
use plank_types::{BlockPos, TextComponent};
use plank_world::BlockEntity;
use tracing::{debug, warn};

use super::super::ServerState;
use super::inventory_of;

/// Paper's per-tick `DROP_ITEM` limit (the drop that brings the count to it kicks).
const MAX_DROPS_PER_TICK: u32 = 20;
/// Eye height of a standing player.
const STANDING_EYE_HEIGHT: f64 = 1.62;
/// Eye height of a crouching player.
const CROUCHING_EYE_HEIGHT: f64 = 1.27;
/// The kick text of the drop limit (a literal in Paper).
const DROP_SPAM_KICK: &str = "You dropped your items too quickly (Hacking?)";

/// Paper's `lastDropTick`/`dropCount` of one player.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct DropRate {
    last_tick: u64,
    count: u32,
}

impl Default for DropRate {
    /// Paper starts at the tick the connection was created; Plank starts the count at the
    /// player's first drop instead (the difference only shows in the join tick).
    fn default() -> Self {
        Self {
            last_tick: u64::MAX,
            count: 0,
        }
    }
}

impl DropRate {
    /// Counts a `DROP_ITEM` in `tick`; `false` when the player must be kicked.
    pub fn allow(&mut self, tick: u64) -> bool {
        if self.last_tick == tick {
            self.count += 1;
            self.count < MAX_DROPS_PER_TICK
        } else {
            self.last_tick = tick;
            self.count = 0;
            true
        }
    }
}

/// Vanilla's `dropSpamThrottler` (`TickThrottler(20, 1480)`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct CreativeDropThrottle {
    count: i32,
}

impl CreativeDropThrottle {
    const STEP: i32 = 20;
    const THRESHOLD: i32 = 1480;

    /// One tick: the count decays by one.
    pub fn tick(&mut self) {
        if self.count > 0 {
            self.count -= 1;
        }
    }

    /// `isUnderThreshold`, then `increment` when it was: whether this drop may happen.
    pub fn try_drop(&mut self) -> bool {
        if self.count < Self::THRESHOLD {
            self.count += Self::STEP;
            true
        } else {
            false
        }
    }
}

impl ServerState {
    /// Spawns the items of the outbox's item events, in order (see the module documentation).
    pub(crate) fn spawn_from_events(&mut self, events: Vec<WorldEvent>) {
        for event in events {
            match event {
                WorldEvent::SpawnItem {
                    pos,
                    stack,
                    motion,
                    pickup_delay,
                } => {
                    let motion =
                        motion.unwrap_or_else(|| default_motion(&mut self.entities.random));
                    let spawn = SpawnSpec {
                        pos,
                        motion,
                        pickup_delay,
                        thrower: None,
                    };
                    self.spawn_item(stack, &spawn);
                }
                WorldEvent::DropResources {
                    pos,
                    state,
                    block_entity,
                    breaker,
                } => {
                    let stacks = self.block_loot(pos, state, block_entity.as_ref(), breaker);
                    if !self.game_rule_bool("block_drops") {
                        continue;
                    }
                    for stack in stacks {
                        if stack.is_empty() {
                            continue;
                        }
                        let spawn = pop_resource(pos, &mut self.entities.random);
                        self.spawn_item(stack, &spawn);
                    }
                }
                _ => {}
            }
        }
    }

    /// The loot of a broken block (`Block.getDrops` with the breaker's tool). Package J's loot
    /// engine plugs in here (lead, at the W3 merge); until then blocks drop nothing.
    fn block_loot(
        &self,
        pos: BlockPos,
        state: u16,
        block_entity: Option<&BlockEntity>,
        breaker: Option<i32>,
    ) -> Vec<ItemStack> {
        let _ = (block_entity, breaker, &self.players);
        debug!("no loot engine yet: block {state} at {pos} drops nothing");
        Vec::new()
    }

    /// `player_action` `DROP_ITEM` (`all == false`) or `DROP_ALL_ITEMS` (`all == true`), with
    /// Paper's drop limit (see the module documentation).
    pub(crate) fn drop_from_hand(&mut self, connection: ConnectionId, all: bool) {
        let tick = self.tick_count;
        let Some(player) = self.players.get_mut(&connection) else {
            return;
        };
        // `handlePlayerAction` runs once the client has loaded; spectators do not drop.
        if !player.client_loaded() || player.is_spectator() {
            return;
        }
        if !all
            && !self
                .entities
                .drop_rates
                .entry(connection)
                .or_default()
                .allow(tick)
        {
            warn!("{} dropped their items too quickly!", player.name());
            player.kick(TextComponent::text(DROP_SPAM_KICK));
            return;
        }
        let Some(inventory) = inventory_of(player) else {
            return;
        };
        let removed = inventory.remove_from_selected(all);
        self.drop_from_player(connection, removed, true);
    }

    /// `LivingEntity.drop(stack, thrownFromHand, PREDICTED)` for a player: nothing for an empty
    /// stack; else the viewers see the main hand swing and the item is spawned at the hand
    /// (see [`player_drop`]), with the player as thrower when `thrown_from_hand`. Returns the
    /// item's entity id. Package I's menu code drops through this too (clicks outside, `THROW`,
    /// closing with a carried stack).
    pub(crate) fn drop_from_player(
        &mut self,
        connection: ConnectionId,
        stack: ItemStack,
        thrown_from_hand: bool,
    ) -> Option<i32> {
        if stack.is_empty() {
            return None;
        }
        let crouching = self.tracking.is_crouching(connection);
        let player = self.players.get(&connection)?;
        let pos = player.pos();
        let eye = if crouching {
            CROUCHING_EYE_HEIGHT
        } else {
            STANDING_EYE_HEIGHT
        };
        let thrower = thrown_from_hand.then(|| player.uuid().as_u128());
        let look = (player.yaw(), player.pitch());
        self.tracking.swing_main_hand(connection, &mut self.players);
        let spawn = player_drop(
            [pos.x, pos.y, pos.z],
            pos.y + eye,
            look,
            false,
            thrower,
            &mut self.entities.random,
        );
        self.spawn_item(stack, &spawn)
    }

    /// A creative "throw out of the inventory" (`set_creative_mode_slot` with a negative slot
    /// and a valid stack): dropped from the hand unless the throttle is over its threshold
    /// (logged and ignored). Returns whether the stack was dropped.
    #[allow(
        dead_code,
        reason = "package I's creative slot handler calls it (M7 W3 merge)"
    )]
    pub(crate) fn creative_drop(&mut self, connection: ConnectionId, stack: ItemStack) -> bool {
        let allowed = self
            .entities
            .creative_drops
            .entry(connection)
            .or_default()
            .try_drop();
        if !allowed {
            if let Some(player) = self.players.get(&connection) {
                warn!(
                    "Player {} was dropping items too fast in creative mode, ignoring.",
                    player.name()
                );
            }
            return false;
        }
        self.drop_from_player(connection, stack, true);
        true
    }
}
