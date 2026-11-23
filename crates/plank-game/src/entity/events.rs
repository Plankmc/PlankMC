//! The entity outbox (M10 design D5, D23): what the entity rules make visible or ask of the
//! application, in the order it happened. It lives in
//! [`crate::world::events::WorldEvents::entities`]; the application drains it after the
//! entity phase (drain 2b) and after every other phase that may spawn or hurt entities.
//!
//! Player requests ([`EntityEvent::PlayerHurt`], [`EntityEvent::PlayerPush`],
//! [`EntityEvent::PlayerIgnite`]) are applied by the application in event order, so the
//! packets of the hurt pipeline sit where vanilla's do.

use plank_types::{BlockPos, Vec3};

use super::RemovalReason;
use super::physics::movement::MoverType;
use crate::living::damage::DamageSource;
use crate::world::events::SoundSource;
use crate::world::explosion::ExplosionOutcome;

/// One entity side effect or request, in the order it happened.
#[derive(Debug, Clone, PartialEq)]
pub enum EntityEvent {
    /// An entity was added to the level: pair it with its viewers at once (`add_entity` bundle
    /// inside the spawning tick, D8). The pairing data comes from the store.
    Spawned {
        /// The entity id.
        id: i32,
    },
    /// An entity left the level: `remove_entities` to its viewers.
    Removed {
        /// The entity id.
        id: i32,
        /// Why.
        reason: RemovalReason,
    },
    /// The synched data of an entity changed outside its own tick.
    DataDirty {
        /// The entity id.
        id: i32,
    },
    /// `hurtMarked`: the motion goes to viewers (and to the player itself for a player).
    MotionSync {
        /// The entity id.
        id: i32,
    },
    /// A forced position sync at the next tracker update.
    PositionSync {
        /// The entity id.
        id: i32,
    },
    /// `take_item_entity` to the viewers of `item` (items, orbs, arrows).
    TakeItem {
        /// The picked-up entity.
        item: i32,
        /// The collector.
        collector: i32,
        /// The count reported.
        amount: i32,
    },
    /// `entity_event` (`Level.broadcastEntityEvent`).
    EntityEvent {
        /// The entity id.
        id: i32,
        /// The event id.
        event: i8,
    },
    /// A sound at a position (`playSound`), heard within `16 × max(volume, 1)` blocks.
    Sound {
        /// `minecraft:sound_event` registry id.
        sound: u32,
        /// Category.
        source: SoundSource,
        /// Position.
        pos: Vec3,
        /// Volume.
        volume: f32,
        /// Pitch.
        pitch: f32,
        /// Entity id of the player the sound is not sent to.
        except: Option<i32>,
    },
    /// `level_event` to players within 64 blocks (anvil landing 1031, breaking 1029, ...).
    LevelEvent {
        /// Event id.
        event: i32,
        /// The block.
        pos: BlockPos,
        /// Event data.
        data: i32,
    },
    /// `add_transient_block` (a landing falling block, D17) to the entity's viewers.
    AddTransientBlock {
        /// The entity whose viewers get it.
        id: i32,
        /// The block.
        pos: BlockPos,
        /// The state.
        state: u16,
    },
    /// An explosion's packet work (D20): `explode` to the players within 64 blocks.
    Explode(Box<ExplosionOutcome>),
    /// `teleport_entity` (a `/tp` of an entity, D41).
    TeleportEntity {
        /// The entity id.
        id: i32,
    },
    /// Hurt a player through the damage pipeline (D23).
    PlayerHurt {
        /// The player's entity id.
        target: i32,
        /// The source.
        source: DamageSource,
        /// The amount before the pipeline.
        amount: f32,
    },
    /// Push a player (`Entity.push`, explosions and pistons), with `hurtMarked`.
    PlayerPush {
        /// The player's entity id.
        target: i32,
        /// The motion added.
        motion: Vec3,
    },
    /// Set a player on fire (`igniteForTicks` / `igniteForSeconds`).
    PlayerIgnite {
        /// The player's entity id.
        target: i32,
        /// Fire ticks.
        ticks: i32,
    },
    /// Move a player (`Entity.move(mover, delta)`: a piston or a shulker lid, M10 design D40):
    /// the application moves the player's box with collisions (the piston clamp included).
    PlayerMove {
        /// The player's entity id.
        target: i32,
        /// Who moves the player.
        mover: MoverType,
        /// The movement asked for.
        delta: Vec3,
    },
    /// `teleportRelative(delta)` of a player (`Block.pushEntitiesUp`, D40): the application
    /// moves the player by `delta` with no collision and tells its client.
    PlayerTeleportRelative {
        /// The player's entity id.
        target: i32,
        /// The offset.
        delta: Vec3,
    },
}

/// The outbox; see the module documentation.
#[derive(Debug, Default)]
pub struct EntityEvents {
    events: Vec<EntityEvent>,
}

impl EntityEvents {
    /// An empty outbox.
    pub fn new() -> Self {
        Self::default()
    }

    /// Appends an event.
    pub fn push(&mut self, event: EntityEvent) {
        self.events.push(event);
    }

    /// The events not drained yet, in push order.
    pub fn events(&self) -> &[EntityEvent] {
        &self.events
    }

    /// Removes and returns every event, in push order.
    pub fn take(&mut self) -> Vec<EntityEvent> {
        std::mem::take(&mut self.events)
    }

    /// Whether nothing is queued.
    pub fn is_empty(&self) -> bool {
        self.events.is_empty()
    }
}
