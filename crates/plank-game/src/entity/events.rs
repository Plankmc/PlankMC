//! The entity outbox (M10 design D5, D23): what the entity rules make visible or ask of the
//! application, in the order it happened. It lives in
//! [`crate::world::events::WorldEvents::entities`]; the application drains it after the
//! entity phase (drain 2b) and after every other phase that may spawn or hurt entities.
//!
//! Player requests ([`EntityEvent::PlayerHurt`], [`EntityEvent::PlayerPush`],
//! [`EntityEvent::PlayerIgnite`]) are applied by the application in event order, so the
//! packets of the hurt pipeline sit where vanilla's do.
//!
//! M10b (design B5, B9, B22) adds [`EntityEvent::SoundEntity`] (`sound_entity`: the trident's
//! throw and Riptide), [`EntityEvent::GameEventTo`] (`game_event` 6 to an owning player) and
//! [`EntityEvent::PearlTicket`] (an ender pearl's chunk ticket). Projectiles hurt and change
//! players through [`super::players::PlayerPort`] instead of the player requests; a player the
//! port killed dies at [`EntityEvent::PlayerDied`]'s place in the outbox.
//!
//! M11c2 (BB) adds [`EntityEvent::BossBar`]: one boss bar operation for one player, queued by
//! the bar's owner ([`super::boss_bar`]).

use plank_items::ItemStack;
use plank_types::{BlockPos, ChunkPos, Vec3};
use rustc_hash::FxHashSet;

use super::RemovalReason;
use super::physics::movement::MoverType;
use crate::living::damage::DamageSource;
use crate::world::events::SoundSource;
use crate::world::explosion::ExplosionOutcome;

/// A console line about a death.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeathLine {
    /// `Villager.die`: before the death event is asked.
    Villager,
    /// `LivingEntity.die`, a mob with a custom name: once the death event let it happen.
    Named,
}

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
    /// M11d LD: the leash link of an entity changed (`set_entity_link` to its viewers); the
    /// holder is 0 when it was unleashed.
    LeashLink {
        /// The leashed entity id.
        id: i32,
        /// The holder's entity id, 0 for none.
        holder: i32,
    },
    /// A map left the frame that held it (`ItemFrame.removeFramedMap`): its marker goes from
    /// the map's saved data.
    FramedMapRemoved {
        /// The map id.
        map: i32,
        /// The frame's block.
        pos: BlockPos,
        /// The frame's entity id.
        entity: i32,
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
    /// `swing_animation` of a mob's hand to its viewers (`Mob.swingForAttack`).
    SwingAnimation {
        /// The entity id.
        id: i32,
        /// The hand (`InteractionHand` id).
        hand: i32,
        /// The `SwingAnimationType` id.
        kind: i32,
        /// The duration in ticks.
        duration: i32,
    },
    /// `entity_event` (`Level.broadcastEntityEvent`).
    EntityEvent {
        /// The entity id.
        id: i32,
        /// The event id.
        event: i8,
    },
    /// M11a: `damage_event` of a stored living entity (`broadcastDamageEvent` after a full
    /// hurt), to its viewers, at the hurt's place among the entity's other events.
    DamageEvent {
        /// The entity id.
        id: i32,
        /// The source.
        source: DamageSource,
    },
    /// A villager or a mob with a custom name dies: one of the console's lines about it.
    MobDied {
        /// Which line.
        line: DeathLine,
        /// The mob at the death.
        victim: Box<super::Entity>,
        /// The kill credit at the death.
        credit: Option<super::EntityRef>,
        /// The mob's combat record at the death.
        combat: Box<crate::living::combat_tracker::CombatTracker>,
        /// The records of the entities that record and the credit refer to.
        attackers: Vec<super::Entity>,
    },
    /// Lightning turns a villager into a witch: the console's line (`Villager.thunderHit`).
    VillagerStruck {
        /// The villager as the bolt hit it.
        victim: Box<super::Entity>,
        /// The bolt's entity id.
        bolt: i32,
        /// Where the bolt is.
        bolt_pos: Vec3,
    },
    /// A tamable animal with an owner died (`TamableAnimal.die`): its owner reads the death
    /// message, when a player of this server.
    PetDied {
        /// The animal's entity id.
        id: i32,
        /// The owner's UUID.
        owner: u128,
        /// The kill credit at the death.
        credit: Option<super::EntityRef>,
        /// The animal's combat record at the death.
        combat: Box<crate::living::combat_tracker::CombatTracker>,
        /// The records of the entities that record and the credit refer to, as they were at
        /// the death: some leave the level before the event is handled.
        attackers: Vec<super::Entity>,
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
    /// A sound sent inline (`playSeededSound` with a direct holder): its location and
    /// optional fixed range, heard within the event's range.
    DirectSound {
        /// The inline event.
        sound: crate::world::events::DirectSound,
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
    /// The fall damage of a player passenger of a landing vehicle (`causeFallDamage`
    /// propagated by `Entity.propagateFallToPassengers`): the application computes the
    /// player's own damage from the fall and runs its pipeline.
    PlayerFall {
        /// The player's entity id.
        target: i32,
        /// The landing's fall.
        fall: crate::entity::physics::movement::FallDamage,
    },
    /// Push a player (`Entity.push`, explosions and pistons), with `hurtMarked`.
    PlayerPush {
        /// The player's entity id.
        target: i32,
        /// The motion added.
        motion: Vec3,
    },
    /// A potent sulfur geyser under a player: the fall distance is clamped and, with
    /// `launch`, the server-side motion rises while its vertical part is below
    /// `max_motion_y`. No velocity packet: the client launches itself.
    PlayerGeyser {
        /// The player's entity id.
        target: i32,
        /// Whether the motion is pushed (not for a flying or riding player).
        launch: bool,
        /// The vertical motion from which the push stops.
        max_motion_y: f64,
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
    /// `sound_entity` (118) to the viewers of `entity` (and the player itself, unless it is
    /// `except`), heard within `16 × max(volume, 1)` blocks (M10b B4, B5: the trident's throw
    /// and Riptide). PX sends it.
    SoundEntity {
        /// `minecraft:sound_event` registry id.
        sound: u32,
        /// Category.
        source: SoundSource,
        /// The entity the sound follows (a player or a record).
        entity: i32,
        /// Volume.
        volume: f32,
        /// Pitch.
        pitch: f32,
        /// Entity id of the player the sound is not sent to.
        except: Option<i32>,
    },
    /// `game_event` to one player only (M10b B5, B16: event 6 `ARROW_HIT_PLAYER`, value 0, to
    /// the owning player whose arrow hit another player). PX sends it.
    GameEventTo {
        /// The player's entity id.
        player: i32,
        /// The game event id.
        event: u8,
        /// Its value.
        value: f32,
    },
    /// A live ender pearl asks for an `ender_pearl` ticket (radius 2, 40-tick timeout) at
    /// `chunk` (M10b B22: its timer ran out or it changed chunk). PP applies it.
    PearlTicket {
        /// The owner's UUID.
        owner: u128,
        /// The pearl's chunk.
        chunk: ChunkPos,
    },
    /// An ender pearl hit while its player owner is in another level (M12 Q3,
    /// `ThrownEnderpearl.onHit` across levels): the application moves the owner to `pos` in
    /// the pearl's level, then lands it (the portal cooldown when `cooldown`, the fall
    /// distance and impulse reset, 5 `ender_pearl` damage and the teleport sound).
    PearlOwnerTravel {
        /// The owner's UUID.
        owner: u128,
        /// The pearl's start-of-tick position.
        pos: Vec3,
        /// The pearl was on portal cooldown (`owner.setPortalCooldown()`).
        cooldown: bool,
    },
    /// The stored entity's portal fired (M12 Q2, Paper's `postTick` `handlePortal`): the
    /// application finds the destination and moves the entity.
    Portal {
        /// The entity id.
        id: i32,
        /// The portal type.
        kind: crate::fire::portal::process::PortalKind,
        /// The portal block it entered.
        entry: BlockPos,
    },
    /// `ThrownEnderpearl.onInsideBlock`: a thrown pearl inside an end gateway forwards the
    /// block to its player owner (`ServerPlayer.onInsideBlock`). The application runs the
    /// owner's `enter_block` trigger and, with `reset_fall`, resets its fall distance (26.4:
    /// an end gateway is a fall-damage-resetting portal).
    PlayerInsideBlock {
        /// The owner's entity id.
        player: i32,
        /// The block state the pearl is inside.
        state: u16,
        /// Whether the owner's fall distance resets (26.4 only).
        reset_fall: bool,
    },
    /// A boss bar operation for one player (M11c2 BB): the bar's owner queued it, the
    /// application sends the `boss_event` packet. Boxed: the add operation carries the whole
    /// bar state (name component included) and would dwarf every other variant.
    BossBar(Box<super::boss_bar::BossBarUpdate>),
    /// A villager gives back a place of another level, or one whose records are not loaded
    /// (`Villager.releasePoi`): the application finds the level and loads the records.
    ReleasePoi {
        /// The level the memory names.
        dimension: String,
        /// The place and what may stand there.
        claim: super::mob::kinds::villager::PoiClaim,
    },
    /// A player killed a stored mob (`ServerPlayer.awardKillScore` and
    /// `CriteriaTriggers.PLAYER_KILLED_ENTITY`): the application awards the kill statistic and
    /// runs the advancement trigger at this place in the outbox, before the death drops and
    /// the dying entity event (Paper's kill-credit order).
    PlayerKilledEntity {
        /// The killer player's entity id.
        player: i32,
        /// The victim's UUID (its scoreboard name, for team-kill criteria).
        victim_uuid: u128,
        /// The victim's entity type name.
        entity_type: String,
        /// The victim's position (for the killing blow's distance facts).
        victim_pos: Vec3,
        /// The killing damage source.
        source: DamageSource,
        /// The direct entity's type (the projectile, or the attacker).
        direct_entity_type: Option<String>,
        /// The causing entity's type (the shooter, or the attacker).
        source_entity_type: Option<String>,
        /// The killer's main-hand weapon, when the hurt came from a melee attack.
        weapon: Option<ItemStack>,
    },
    /// A player the player port's hurt killed (M10b B9): `ServerPlayer.die` needs the whole
    /// game state (drops, the death message, the orbs), which the entity phase has lent out,
    /// so the port queues the death at the hurt's place and the drain runs it there, before
    /// what the projectile did after the hurt.
    PlayerDied {
        /// The player's entity id.
        target: i32,
        /// The killing source.
        source: DamageSource,
        /// Paper's `silentDeath` (no death sound).
        silent: bool,
    },
    /// M11d MH: a command block entity (a minecart) runs `command`. The dispatcher lives in
    /// the application, so the domain queues the request and the drain parses and runs it.
    /// `pos` and `rot` are the cart's at activation: vanilla runs the command inline there,
    /// before the rest of the cart's tick moves it and turns it.
    CommandBlock {
        /// The entity id.
        id: i32,
        /// The command, without its leading slash.
        command: String,
        /// The cart's position at activation.
        pos: Vec3,
        /// The cart's `(pitch, yaw)` at activation.
        rot: (f32, f32),
    },
    /// A command block's scheduled tick decided to execute it (and its chain): the
    /// application performs the command at `pos` and walks the chain from there.
    CommandBlockRun {
        /// The block.
        pos: BlockPos,
    },
    /// A structure block's power rose (`StructureBlock.neighborChanged`): the application
    /// saves or loads its template, unloads a corner's, or does nothing for a data marker.
    StructureBlockTrigger {
        /// The block.
        pos: BlockPos,
    },
    /// A mob effect a block gives a player (`player.addEffect(...)`: a beacon's or a conduit's
    /// power). The application adds it to the player's effect map.
    PlayerEffect {
        /// The player's entity id.
        target: i32,
        /// The effect instance.
        effect: crate::living::effects::MobEffectInstance,
    },
    /// A player passenger leaves its vehicle
    /// ([`crate::entity::mount::release_player`]); queued ahead of a vehicle's
    /// [`EntityEvent::Removed`], so the rider's packets come before the removal.
    RiderRelease(Box<crate::entity::mount::RiderRelease>),
    /// A living vehicle's effect changed (`sendEffectToPassengers`, `onEffectsRemoved`).
    RiderEffect {
        /// The vehicle.
        vehicle: i32,
        /// Its player passengers.
        riders: Vec<i32>,
        /// The effect added or updated, or the id of the one removed.
        change: Result<crate::living::effects::EffectWire, u32>,
    },
    /// A witnessed kill changed a trading witness's reputation (`onReputationEventFrom`'s
    /// tail in the death handling): the application recomputes the merchant's special
    /// prices, updates its sell item and resends the offers, here in the death's own tick
    /// and before the death's later packets.
    MerchantPrices {
        /// The merchant (the witness villager) entity id.
        merchant: i32,
        /// The trading player's entity id.
        player: i32,
    },
}

/// The outbox; see the module documentation.
#[derive(Debug, Default)]
pub struct EntityEvents {
    events: Vec<EntityEvent>,
    /// The stored entities the players' hurts among [`Self::events`] name: every removal of
    /// an entity asks for them.
    hurt_by: FxHashSet<i32>,
    /// The entities a queued player's hurt names that left the store before the hurt was
    /// applied: the official damage source holds the entity itself, so its name, kind and
    /// the rest can still be read.
    departed: Vec<super::Entity>,
}

/// Adds the stored entities `event` names as direct or causing entity of a player's hurt.
fn note_hurt(hurt_by: &mut FxHashSet<i32>, event: &EntityEvent) {
    if let EntityEvent::PlayerHurt { source, .. } = event {
        for entity in [source.direct, source.causing].into_iter().flatten() {
            if let super::EntityRef::Stored(id) = entity {
                hurt_by.insert(id);
            }
        }
    }
}

impl EntityEvents {
    /// An empty outbox.
    pub fn new() -> Self {
        Self::default()
    }

    /// Appends an event.
    pub fn push(&mut self, event: EntityEvent) {
        note_hurt(&mut self.hurt_by, &event);
        self.events.push(event);
    }

    /// Whether a queued player's hurt has the stored entity `id` as its direct or causing
    /// entity.
    pub(super) fn hurt_names(&self, id: i32) -> bool {
        self.hurt_by.contains(&id)
    }

    /// Keeps `entity`, which left the store while [`Self::hurt_names`] it.
    pub(super) fn keep_departed(&mut self, entity: super::Entity) {
        self.departed.push(entity);
    }

    /// The entity `id` as it left the store, when a player's hurt queued before named it. A
    /// live entity is read from the store instead.
    pub fn departed(&self, id: i32) -> Option<&super::Entity> {
        self.departed.iter().find(|entity| entity.base.id == id)
    }

    /// Lets the departed entities go whose hurts are no longer queued; a level asks once a
    /// tick, so they stay readable for whatever a hurt leads to (a death and its credit).
    pub fn forget_departed(&mut self) {
        let mut departed = std::mem::take(&mut self.departed);
        departed.retain(|entity| self.hurt_names(entity.base.id));
        self.departed = departed;
    }

    /// The events not drained yet, in push order.
    pub fn events(&self) -> &[EntityEvent] {
        &self.events
    }

    /// Removes and returns every event, in push order.
    pub fn take(&mut self) -> Vec<EntityEvent> {
        self.hurt_by.clear();
        std::mem::take(&mut self.events)
    }

    /// Removes and returns the events `keep` accepts, in push order; the rest stay queued
    /// in order for a later drain.
    pub fn take_matching(&mut self, keep: impl Fn(&EntityEvent) -> bool) -> Vec<EntityEvent> {
        let mut taken = Vec::new();
        let mut left = Vec::new();
        for event in std::mem::take(&mut self.events) {
            if keep(&event) {
                taken.push(event);
            } else {
                left.push(event);
            }
        }
        self.hurt_by.clear();
        for event in &left {
            note_hurt(&mut self.hurt_by, event);
        }
        self.events = left;
        taken
    }

    /// Whether nothing is queued.
    pub fn is_empty(&self) -> bool {
        self.events.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::super::EntityRef;
    use super::*;

    fn hurt(target: i32, direct: i32, causing: i32) -> EntityEvent {
        EntityEvent::PlayerHurt {
            target,
            source: DamageSource {
                direct: Some(EntityRef::Stored(direct)),
                causing: Some(EntityRef::Stored(causing)),
                ..DamageSource::of("minecraft:explosion")
            },
            amount: 1.0,
        }
    }

    /// The names of the queued hurts follow every way in and out of the outbox.
    #[test]
    fn a_hurt_names_its_entities_while_it_is_queued() {
        let mut events = EntityEvents::new();
        events.push(hurt(1, 10, 11));
        events.push(hurt(2, 10, 12));
        assert!([10, 11, 12].iter().all(|id| events.hurt_names(*id)));
        assert!(!events.hurt_names(1), "the hurt player is not its source");

        let first = events
            .take_matching(|event| matches!(event, EntityEvent::PlayerHurt { target: 1, .. }));
        assert_eq!(first.len(), 1);
        assert!(events.hurt_names(10) && events.hurt_names(12));
        assert!(!events.hurt_names(11));

        assert_eq!(events.take().len(), 1);
        assert!(!events.hurt_names(10) && !events.hurt_names(12));
    }
}
