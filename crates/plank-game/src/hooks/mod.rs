//! Plugin hooks and post-events (ADR 0022, `docs/plugin-hooks.md`).
//!
//! A **hook** is a synchronous question asked at a named point, before a mechanic commits:
//! the answer is a [`Decision`] that lets it run ([`Decision::Allow`]), stops it
//! ([`Decision::Cancel`]) or changes one of its values ([`Decision::Modify`]). An
//! **observer** learns what happened after the fact through an [`Observed`] post-event.
//!
//! The domain defines the [`GameHooks`] trait and calls it from inside the rules (a block
//! placement, a damage step, a block break); the application calls the same trait at its own
//! points (login, join and quit, chat, commands, item drops and pickups). Both reach it through
//! [`crate::world::WorldContext::hooks`], an `Arc<dyn GameHooks>` the composition root installs
//! like the other injected ports ([`crate::world::features::FeaturePlacer`],
//! [`crate::entity::players::PlayerPort`]). Its default, [`NoHooks`], allows everything and
//! observes nothing, so a server without plugins behaves byte for byte as before.
//!
//! The API is coarse on purpose: events carry ids and plain values (entity ids, UUIDs, block
//! states, positions, item ids and counts, strings), never references into game state, so a
//! future host can copy them across a WASM or JVM boundary. Every call also gets a [`Scope`]:
//! the level the event happens in, never a global server, so a region-threaded driver (M13)
//! can call hooks from several regions at once.
//!
//! Non-cancellable events (join, quit, death) document that a [`Decision::Cancel`] is treated
//! as [`Decision::Allow`].

pub mod recording;

use std::net::IpAddr;

use plank_items::ItemStack;
use plank_types::{BlockPos, TextComponent};

use crate::entity::EntityRef;

/// A hook's answer.
#[derive(Debug, Clone, PartialEq, Default)]
pub enum Decision<M = ()> {
    /// Go on unchanged.
    #[default]
    Allow,
    /// Stop the mechanic; it rolls back what it already did, as the hook's documentation says.
    Cancel,
    /// Go on with this value instead of the original one.
    Modify(M),
}

impl<M> Decision<M> {
    /// Whether the mechanic must stop.
    pub const fn is_cancelled(&self) -> bool {
        matches!(self, Self::Cancel)
    }

    /// The replacement value, `None` for [`Decision::Allow`] and [`Decision::Cancel`].
    pub fn modification(self) -> Option<M> {
        match self {
            Self::Modify(value) => Some(value),
            Self::Allow | Self::Cancel => None,
        }
    }
}

/// Where an event happens: the level, never a global server (Folia's region rule, M13).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Scope {
    /// The level's key, e.g. `minecraft:overworld`.
    pub level: &'static str,
}

impl Scope {
    /// The scope of a level.
    pub const fn level(level: &'static str) -> Self {
        Self { level }
    }
}

/// A player, by entity id and UUID.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PlayerRef {
    /// The player's entity id in its level.
    pub entity_id: i32,
    /// The player's UUID.
    pub uuid: u128,
}

/// An item stack as hooks see it: the item id and the count (components are not copied).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ItemRef {
    /// The item id, e.g. `minecraft:stone`.
    pub item: &'static str,
    /// The count.
    pub count: i32,
}

impl ItemRef {
    /// The id and count of `stack`.
    pub fn of(stack: &ItemStack) -> Self {
        Self {
            item: stack.item().name(),
            count: stack.count(),
        }
    }
}

/// The stable ids of the hook points, as the catalogue (`docs/plugin-hooks.md`) lists them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum HookId {
    /// `player.pre_login`: Paper's `AsyncPlayerPreLoginEvent`.
    PreLogin,
    /// `player.join`: `PlayerJoinEvent`.
    Join,
    /// `player.quit`: `PlayerQuitEvent`.
    Quit,
    /// `player.chat`: `AsyncChatEvent`.
    Chat,
    /// `player.command`: `PlayerCommandPreprocessEvent`.
    Command,
    /// `block.break`: `BlockBreakEvent`.
    BlockBreak,
    /// `block.place`: `BlockPlaceEvent` and `BlockMultiPlaceEvent`.
    BlockPlace,
    /// `player.interact`: `PlayerInteractEvent`.
    Interact,
    /// `entity.damage`: `EntityDamageEvent`.
    Damage,
    /// `player.death`: `PlayerDeathEvent`.
    Death,
    /// `player.drop_item`: `PlayerDropItemEvent`.
    DropItem,
    /// `player.pickup_item`: `PlayerAttemptPickupItemEvent` / `EntityPickupItemEvent`.
    PickupItem,
}

impl HookId {
    /// The catalogue id.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::PreLogin => "player.pre_login",
            Self::Join => "player.join",
            Self::Quit => "player.quit",
            Self::Chat => "player.chat",
            Self::Command => "player.command",
            Self::BlockBreak => "block.break",
            Self::BlockPlace => "block.place",
            Self::Interact => "player.interact",
            Self::Damage => "entity.damage",
            Self::Death => "player.death",
            Self::DropItem => "player.drop_item",
            Self::PickupItem => "player.pickup_item",
        }
    }
}

/// `player.pre_login`: a login after authentication, before the admin lists are checked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreLogin {
    /// The name the client sent.
    pub name: String,
    /// The profile's UUID.
    pub uuid: u128,
    /// The client's address (the forwarded one behind a proxy).
    pub address: IpAddr,
}

/// `player.join`: a player entered the game; the join message is about to be broadcast.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Join {
    /// The player.
    pub player: PlayerRef,
    /// The player's name.
    pub name: String,
    /// The yellow join message.
    pub message: TextComponent,
}

/// `player.quit`: a player left; the left message is about to be broadcast.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Quit {
    /// The player.
    pub player: PlayerRef,
    /// The player's name.
    pub name: String,
    /// The yellow left message.
    pub message: TextComponent,
}

/// `player.chat`: a chat message passed the secure chat checks and is about to be broadcast.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Chat {
    /// The sender.
    pub player: PlayerRef,
    /// The message text.
    pub message: String,
}

/// `player.command`: a player's command line, without the leading `/`, before it runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Command {
    /// The player.
    pub player: PlayerRef,
    /// The command line.
    pub command: String,
}

/// `block.break`: a player is about to break a block.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BlockBreak {
    /// The player.
    pub player: PlayerRef,
    /// The block.
    pub pos: BlockPos,
    /// Its state.
    pub state: u16,
}

/// What a `block.break` hook may change.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BreakChange {
    /// Whether the block drops its items (Paper's `setDropItems`).
    pub drop_items: bool,
}

/// `block.place`: a block item placed blocks, still captured (no update has run yet).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlockPlace {
    /// The player.
    pub player: PlayerRef,
    /// The clicked block.
    pub against: BlockPos,
    /// Every captured position with its new state, in capture order (a door or a bed has
    /// two).
    pub placed: Vec<(BlockPos, u16)>,
    /// The main hand (else the off hand).
    pub main_hand: bool,
}

/// What a `player.interact` is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InteractAction {
    /// A use on a block (Paper's `RIGHT_CLICK_BLOCK`).
    RightClickBlock {
        /// The clicked block.
        pos: BlockPos,
        /// The clicked face (0 down to 5 east).
        face: u8,
    },
    /// A use in the air (`RIGHT_CLICK_AIR`).
    RightClickAir,
}

/// `player.interact`: a player uses a hand on a block or in the air, before anything runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Interact {
    /// The player.
    pub player: PlayerRef,
    /// The action.
    pub action: InteractAction,
    /// The main hand (else the off hand).
    pub main_hand: bool,
    /// The held item, `None` for an empty hand.
    pub item: Option<ItemRef>,
}

/// `entity.damage`: a living entity is about to take damage (past the invulnerability and
/// damage-cooldown gates, before armor, blocking and absorption).
#[derive(Debug, Clone, PartialEq)]
pub struct Damage {
    /// The victim.
    pub victim: EntityRef,
    /// The damage type, e.g. `minecraft:fall`.
    pub cause: String,
    /// The entity behind the damage, if any.
    pub causing: Option<EntityRef>,
    /// The amount the step would deal.
    pub amount: f32,
}

/// `player.death`: a player died; nothing of the death has run yet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Death {
    /// The player.
    pub player: PlayerRef,
    /// The killing damage type.
    pub cause: String,
    /// The death message (shown when `show_death_messages` is on).
    pub message: TextComponent,
    /// Whether the inventory stays (`keep_inventory`, or a spectator).
    pub keep_inventory: bool,
    /// The experience points dropped as orbs.
    pub experience: i32,
}

/// What a `player.death` hook may change.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeathChange {
    /// The death message; `None` shows none.
    pub message: Option<TextComponent>,
    /// Whether the inventory stays (no drops).
    pub keep_inventory: bool,
    /// The experience points dropped as orbs.
    pub experience: i32,
}

/// `player.drop_item`: a player throws a stack; the item entity is not in the level yet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DropItem {
    /// The player.
    pub player: PlayerRef,
    /// The stack.
    pub item: ItemRef,
}

/// `player.pickup_item`: a player touches an item entity it may pick up.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PickupItem {
    /// The player.
    pub player: PlayerRef,
    /// The item entity.
    pub item_entity: i32,
    /// The entity's stack.
    pub item: ItemRef,
}

/// A post-event: what happened, delivered after the fact to [`GameHooks::observe`].
#[derive(Debug, Clone, PartialEq)]
pub enum Observed {
    /// A player entered the game.
    Joined(PlayerRef),
    /// A player left.
    Quit(PlayerRef),
    /// A chat message was broadcast.
    ChatSent {
        /// The sender.
        player: PlayerRef,
        /// The text broadcast.
        message: String,
    },
    /// A player's command ran.
    CommandRun {
        /// The player.
        player: PlayerRef,
        /// The command line that ran.
        command: String,
    },
    /// A player broke a block.
    BlockBroken {
        /// The player.
        player: PlayerRef,
        /// The block.
        pos: BlockPos,
        /// Its state before the break.
        state: u16,
    },
    /// A player placed blocks.
    BlockPlaced {
        /// The player.
        player: PlayerRef,
        /// The positions and their new states.
        placed: Vec<(BlockPos, u16)>,
    },
    /// A living entity took damage.
    Damaged {
        /// The victim.
        victim: EntityRef,
        /// The damage type.
        cause: String,
        /// The damage dealt after every reduction.
        dealt: f32,
    },
    /// A player died.
    Died(PlayerRef),
    /// A player threw an item.
    ItemDropped {
        /// The player.
        player: PlayerRef,
        /// The new item entity.
        item_entity: i32,
        /// The stack.
        item: ItemRef,
    },
    /// A player picked up (part of) an item entity.
    ItemPickedUp {
        /// The player.
        player: PlayerRef,
        /// The item entity.
        item_entity: i32,
        /// The stack before the pickup.
        item: ItemRef,
    },
    /// A player registered a plugin channel (`minecraft:register`).
    ChannelRegistered {
        /// The player.
        player: PlayerRef,
        /// The channel.
        channel: String,
    },
    /// A player unregistered a plugin channel (`minecraft:unregister`).
    ChannelUnregistered {
        /// The player.
        player: PlayerRef,
        /// The channel.
        channel: String,
    },
}

/// The hooks the game asks and the observer it tells; see the module documentation. Every
/// method has a default that allows or ignores, so a host implements only what it listens to.
///
/// Calls are synchronous, on the thread that runs the event's level. Implementations must
/// not block for long: a slow hook stalls the tick.
pub trait GameHooks: std::fmt::Debug + Send + Sync {
    /// Whether any hook may answer something other than [`Decision::Allow`]. `false` lets a
    /// call site skip building the event ([`NoHooks`]); defaults to `true`.
    fn active(&self) -> bool {
        true
    }

    /// Whether post-events are wanted; `false` keeps the outbox free of them. Defaults to
    /// `false`.
    fn observes(&self) -> bool {
        false
    }

    /// A post-event ([`Observed`]).
    fn observe(&self, scope: Scope, event: &Observed) {
        let _ = (scope, event);
    }

    /// `player.pre_login` (cancellable). [`Decision::Cancel`] refuses the login with an empty
    /// reason; [`Decision::Modify`] refuses it with the given reason. Called off the game
    /// thread, before the player has a level.
    fn pre_login(&self, event: &PreLogin) -> Decision<TextComponent> {
        let _ = event;
        Decision::Allow
    }

    /// `player.join` (not cancellable): [`Decision::Modify`] replaces the join message, `None`
    /// broadcasts none.
    fn join(&self, scope: Scope, event: &Join) -> Decision<Option<TextComponent>> {
        let _ = (scope, event);
        Decision::Allow
    }

    /// `player.quit` (not cancellable): [`Decision::Modify`] replaces the left message, `None`
    /// broadcasts none.
    fn quit(&self, scope: Scope, event: &Quit) -> Decision<Option<TextComponent>> {
        let _ = (scope, event);
        Decision::Allow
    }

    /// `player.chat` (cancellable): [`Decision::Cancel`] broadcasts nothing;
    /// [`Decision::Modify`] broadcasts the new text as the message's unsigned content.
    fn chat(&self, scope: Scope, event: &Chat) -> Decision<String> {
        let _ = (scope, event);
        Decision::Allow
    }

    /// `player.command` (cancellable): [`Decision::Cancel`] runs nothing (the spam counter
    /// still counts it); [`Decision::Modify`] runs the new command line.
    fn command(&self, scope: Scope, event: &Command) -> Decision<String> {
        let _ = (scope, event);
        Decision::Allow
    }

    /// `block.break` (cancellable): [`Decision::Cancel`] leaves the block and resends it and
    /// its block entity to the player; [`Decision::Modify`] can suppress the drops.
    fn block_break(&self, scope: Scope, event: &BlockBreak) -> Decision<BreakChange> {
        let _ = (scope, event);
        Decision::Allow
    }

    /// `block.place` (cancellable): [`Decision::Cancel`] reverts every captured write, keeps
    /// the stack and resyncs the held slot. [`Decision::Modify`] is ignored.
    fn block_place(&self, scope: Scope, event: &BlockPlace) -> Decision {
        let _ = (scope, event);
        Decision::Allow
    }

    /// `player.interact` (cancellable): [`Decision::Cancel`] skips the use (the clicked
    /// blocks and the held slot are resent). [`Decision::Modify`] is ignored.
    fn interact(&self, scope: Scope, event: &Interact) -> Decision {
        let _ = (scope, event);
        Decision::Allow
    }

    /// `entity.damage` (cancellable): [`Decision::Cancel`] refuses the hurt with nothing
    /// changed; [`Decision::Modify`] deals the given amount instead.
    fn damage(&self, scope: Scope, event: &Damage) -> Decision<f32> {
        let _ = (scope, event);
        Decision::Allow
    }

    /// `player.death` (not cancellable): [`Decision::Modify`] changes the message, the
    /// inventory drops and the experience.
    fn death(&self, scope: Scope, event: &Death) -> Decision<DeathChange> {
        let _ = (scope, event);
        Decision::Allow
    }

    /// `player.drop_item` (cancellable): [`Decision::Cancel`] puts the stack back in the
    /// inventory. [`Decision::Modify`] is ignored.
    fn drop_item(&self, scope: Scope, event: &DropItem) -> Decision {
        let _ = (scope, event);
        Decision::Allow
    }

    /// `player.pickup_item` (cancellable): [`Decision::Cancel`] leaves the item where it is.
    /// [`Decision::Modify`] is ignored.
    fn pickup_item(&self, scope: Scope, event: &PickupItem) -> Decision {
        let _ = (scope, event);
        Decision::Allow
    }
}

impl dyn GameHooks + '_ {
    /// Asks a hook only when the hooks are [`GameHooks::active`]: with [`NoHooks`] the event is
    /// never built.
    pub fn ask<M>(&self, ask: impl FnOnce(&Self) -> Decision<M>) -> Decision<M> {
        if self.active() {
            ask(self)
        } else {
            Decision::Allow
        }
    }

    /// Delivers a post-event only when the hooks [`GameHooks::observes`]: with [`NoHooks`] the
    /// event is never built.
    pub fn tell(&self, scope: Scope, event: impl FnOnce() -> Observed) {
        if self.observes() {
            self.observe(scope, &event());
        }
    }
}

/// No plugins: every hook allows, nothing is observed, and no event is built.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoHooks;

impl GameHooks for NoHooks {
    fn active(&self) -> bool {
        false
    }
}
