//! Where items come from: the world outbox, players' drop key and creative drops.
//!
//! # Outbox events (`WorldEvent`, `plank_game::world::events`)
//!
//! * `SpawnItem { pos, stack, motion, pickup_delay, thrower, owner }` spawns one item **at
//!   `pos` exactly** (the emitter applies its own offsets, e.g.
//!   `plank_game::loot::drops::scatter` for broken containers); `motion: None`
//!   means the constructor's random motion (`default_motion`). Not subject to the
//!   `block_drops` game rule.
//! * `DropResources` never gets here: the loot engine turns it into `SpawnItem`s before the
//!   broadcast (`interaction::prepare_world_outbox`), so each broken block drops once.
//!
//! * `AwardExperience { pos, amount }` (M10 D16) awards a broken block's or furnace's
//!   experience after the items queued before it: the orbs are added and paired then.
//!
//! `SpawnItem`s are drained right after the outbox's packet side effects (D7 step 6a) and in
//! push order, so an item's pairing bundle follows the break's `level_event` like in Paper.
//!
//! # Player drops
//!
//! * `player_action` 4 (`DROP_ALL_ITEMS`) and 5 (`DROP_ITEM`), not for spectators: the
//!   inventory's `drop_selected` (`removeFromSelected`), then `LivingEntity.drop`: viewers see the main hand swing, the item
//!   starts at the hand along the look direction with a 40-tick delay and the player as
//!   thrower. Paper kicks a player whose `DROP_ITEM` count in one tick reaches 20 after the
//!   first ("You dropped your items too quickly (Hacking?)"); `DROP_ALL_ITEMS` is not limited.
//! * Creative drops (`set_creative_mode_slot` with a negative slot, the inventory handler) go
//!   through [`ServerState::creative_drop`]: vanilla's `TickThrottler(20, 1480)`, a drop over the
//!   threshold is logged and ignored.

use std::sync::Arc;

use plank_game::entity::item::{SpawnSpec, player_drop};
use plank_game::hooks::{self, ItemRef, Observed, PlayerRef};
use plank_game::world::events::WorldEvent;
use plank_items::ItemStack;
use plank_ports::ConnectionId;
use plank_types::TextComponent;
use plank_types::log_text;
use tracing::warn;

use super::super::ServerState;
use super::super::inventory::handlers::drop_selected;

/// Paper's per-tick `DROP_ITEM` limit (the drop that brings the count to it kicks).
const MAX_DROPS_PER_TICK: u32 = 20;
/// Eye height of a standing player (1.62f widened, like `getEyeY`).
const STANDING_EYE_HEIGHT: f64 = 1.620_000_004_768_371_6;
/// Eye height of a crouching player (1.27f widened).
const CROUCHING_EYE_HEIGHT: f64 = 1.269_999_980_926_513_7;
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
                    thrower,
                    owner,
                    motion_drawn,
                } => {
                    // The constructor's random motion is drawn after the UUID and the yaw.
                    let motion = motion.unwrap_or(plank_game::entity::item::RANDOM_MOTION);
                    let spawn = SpawnSpec {
                        pos,
                        motion,
                        pickup_delay,
                        thrower,
                    };
                    let id = if motion_drawn {
                        self.spawn_item(stack, &spawn)
                    } else {
                        self.spawn_item_replacing_motion(stack, &spawn)
                    };
                    if let (Some(id), Some(owner)) = (id, owner)
                        && let Some(plank_game::entity::Entity {
                            kind: plank_game::entity::EntityKind::Item(item),
                            ..
                        }) = self.block_changes.context.entities.get_mut(id)
                    {
                        item.owner = Some(owner);
                    }
                }
                WorldEvent::DropResources { pos, .. } => {
                    // Resolved by the loot engine before the broadcast; reaching this point
                    // would be a wiring bug, and rolling the loot here could drop twice.
                    warn!("unresolved block drops at {pos} were ignored");
                }
                WorldEvent::AwardExperience { pos, amount } => self.award_after_items(pos, amount),
                // A sound that followed an item spawn in the outbox, sent after it
                // (`dispatch_events`' `defer_late_sounds`).
                WorldEvent::Sound {
                    sound,
                    source,
                    pos,
                    volume,
                    pitch,
                    except,
                } => crate::game::broadcast::send_sound_event(
                    &mut self.players,
                    &mut self.block_changes,
                    sound,
                    source,
                    pos,
                    volume,
                    pitch,
                    except,
                ),
                _ => {}
            }
        }
    }

    /// `ExperienceOrb.award` of a queued [`WorldEvent::AwardExperience`], after the item spawns
    /// before it: the new orbs get their ids now and are paired at once, so viewers get the
    /// items' spawn bundles, then the orbs', and the first tracker pass resends their synched
    /// data in that id order (Paper's order, M10 D16, S6).
    fn award_after_items(&mut self, pos: plank_types::Vec3, amount: i32) {
        let mut world = self.level_blocks();
        let added = plank_game::entity::orb::award_unpaired(&mut world, pos, amount);
        drop(world);
        if added.is_empty() {
            return;
        }
        self.push_chunk_levels();
        for id in added {
            self.pair_store_entity(id);
        }
        self.refresh_store_records();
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
            warn!(
                "{} dropped their items too quickly!",
                log_text(player.name())
            );
            player.kick(TextComponent::text(DROP_SPAM_KICK));
            return;
        }
        drop_selected(self, connection, all);
    }

    /// `LivingEntity.drop(stack, thrownFromHand, PREDICTED)` for a player: nothing for an empty
    /// stack; else the viewers see the main hand swing and the item is spawned at the hand
    /// (see [`player_drop`]), with the player as thrower when `thrown_from_hand`. Returns the
    /// item's entity id. Menu drops (clicks outside, `THROW`, closing with a carried stack)
    /// go through the outbox instead (`inventory::drop_event`).
    pub(crate) fn drop_from_player(
        &mut self,
        connection: ConnectionId,
        stack: ItemStack,
        thrown_from_hand: bool,
    ) -> Option<i32> {
        if stack.is_empty() {
            return None;
        }
        let (name, count) = (stack.item().name(), stack.count());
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
        let who = PlayerRef {
            entity_id: player.entity_id(),
            uuid: player.uuid().as_u128(),
        };
        self.tracking.swing_main_hand(connection, &mut self.players);
        let spawn = player_drop(
            [pos.x, pos.y, pos.z],
            pos.y + eye,
            look,
            false,
            thrower,
            &mut self.block_changes.context.entity_random,
        );
        // ADR 0022: `player.drop_item`, where Paper fires `PlayerDropItemEvent` (after the
        // swing and the item's motion, before the item enters the level).
        let scope = self.hook_scope();
        let item = ItemRef::of(&stack);
        let hooks = Arc::clone(&self.ports.hooks);
        if self.drop_refused(who, item) {
            self.put_back(connection, stack, thrown_from_hand);
            return None;
        }
        let id = self.spawn_item(stack, &spawn);
        if let Some(item_entity) = id {
            hooks.tell(scope, || Observed::ItemDropped {
                player: who,
                item_entity,
                item,
            });
            if thrown_from_hand {
                self.award_drop(connection, name, count);
            }
        }
        id
    }

    /// Whether `player.drop_item` cancels `player`'s drop of `item`.
    pub(crate) fn drop_refused(&mut self, player: PlayerRef, item: ItemRef) -> bool {
        let scope = self.hook_scope();
        self.ports
            .hooks
            .ask(|hooks| {
                let event = hooks::DropItem { player, item };
                hooks.drop_item(scope, &event)
            })
            .is_cancelled()
    }

    /// `ServerPlayer.drop` of a stack thrown from the hand (the drop key, a creative drop, a
    /// menu throw): the item's `dropped` statistic and the `drop` statistic.
    pub(crate) fn award_drop(&mut self, connection: ConnectionId, item: &str, count: i32) {
        self.award_stat(
            connection,
            plank_game::stat::StatKey::new(plank_game::stat::StatKind::Dropped, item),
            count,
        );
        self.award_stat(
            connection,
            plank_game::stat::StatKey::custom(plank_game::stat::custom::DROP),
            1,
        );
    }

    /// Paper's return of a cancelled drop: into the empty main hand, onto a similar main-hand
    /// stack when one item was thrown from the hand and it has room, else wherever it fits.
    pub(crate) fn put_back(
        &mut self,
        connection: ConnectionId,
        stack: ItemStack,
        thrown_from_hand: bool,
    ) {
        let Some(player) = self.players.get_mut(&connection) else {
            return;
        };
        let items = &mut player.inventory_mut().items;
        let selected = usize::from(items.selected());
        let in_hand = items.stack(selected).unwrap_or(ItemStack::EMPTY);
        if thrown_from_hand && in_hand.is_empty() {
            items.set_stack(selected, stack);
        } else if thrown_from_hand
            && in_hand.is_same_item_same_components(&stack)
            && in_hand.count() < in_hand.max_stack_size()
            && stack.count() == 1
        {
            let mut grown = in_hand;
            grown.grow(1);
            items.set_stack(selected, grown);
        } else {
            let mut rest = stack;
            items.add(&mut rest, false);
        }
    }

    /// A creative "throw out of the inventory" (`set_creative_mode_slot` with a negative slot
    /// and a valid stack): dropped from the hand unless the throttle is over its threshold
    /// (logged and ignored). Returns whether the stack was dropped.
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
                    log_text(player.name())
                );
            }
            return false;
        }
        self.drop_from_player(connection, stack, true);
        true
    }
}
