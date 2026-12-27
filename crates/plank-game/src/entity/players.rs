//! The player port of the entity phase (M10b design B9): what a projectile's tick reads about a
//! player and asks of them **at once**, the way vanilla calls the victim's `hurtServer` inside
//! the projectile's tick and reads the result (a bounce or a discard, piercing, Loyalty's dealt
//! damage, a pearl's teleport).
//!
//! M10's deferred [`super::events::EntityEvent::PlayerHurt`] cannot answer, so
//! [`super::tick_entities`] takes a `&mut dyn` [`PlayerPort`]. The application implements it
//! (`plank-app`'s `game/entities/player_port.rs`, package PX): its implementation **drains the
//! entity outbox before** it runs a hurt or a change, so the packets interleave in vanilla's
//! order (X1 S4: `damage_event`, the hurt sound, `game_event 6`, `entity.arrow.hit`,
//! `remove_entities`). Explosions, falling blocks and the other M10 users keep `PlayerHurt`.
//! [`crate::world::memory::MemoryPlayers`] is the domain tests' implementation; [`NoPlayers`]
//! is a level without players.

use plank_data::shapes::Aabb;
use plank_items::ItemStack;
use plank_types::{BlockPos, Vec3};

use super::EntityRef;
use crate::living::damage::{DamageSource, HurtOutcome};
use crate::living::effects::MobEffectInstance;
use crate::world::BlockWorld;

/// What a projectile reads about a player (B9): the facts the hit, owner and pickup rules need.
#[derive(Debug, Clone, PartialEq)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "independent facts of the player"
)]
pub struct PlayerLiving {
    /// The player's entity id.
    pub entity_id: i32,
    /// The player's UUID (owners are stored by UUID, B10).
    pub uuid: u128,
    /// Alive (not dead or dying, the body not removed).
    pub alive: bool,
    /// A spectator (never hit, never picks up).
    pub spectator: bool,
    /// A creative player (`hasInfiniteMaterials`: `CREATIVE_ONLY` pickups).
    pub creative: bool,
    /// `remainingFireTicks` (a burning arrow's ignition is restored on a refused hurt, B16).
    pub fire_ticks: i32,
    /// Arrows stuck in the player (living data index 12).
    pub arrow_count: i32,
    /// Blocking with a `blocks_attacks` item past its block delay (B40).
    pub blocking: bool,
    /// Gliding (`isFallFlying`, shared flag bit 7; B31).
    pub fall_flying: bool,
    /// On the ground (the last accepted move).
    pub on_ground: bool,
    /// Feet position.
    pub feet: Vec3,
    /// The box (standing or crouching).
    pub bounding_box: Aabb,
    /// The eye position.
    pub eyes: Vec3,
    /// The server-side motion.
    pub motion: Vec3,
    /// Yaw.
    pub yaw: f32,
    /// Pitch.
    pub pitch: f32,
    /// `getHealth()` (a witch picks its potion by it, M11b).
    pub health: f32,
    /// The active effects' ids (`hasEffect`, M11b).
    pub effects: Vec<u32>,
    /// The active effects as `(id, amplifier, duration)` (M11c1 GS: the elder guardian's
    /// curse reads the amplifier and the ticks left).
    pub effect_levels: Vec<(u32, i32, i32)>,
    /// `lastHurtByMob` and its timestamp (M11d WF: the owner-hurt-by target goal).
    pub last_hurt_by: Option<(EntityRef, i32)>,
    /// `lastHurtMob` and its timestamp (M11d WF: the owner-hurt target goal).
    pub last_hurt: Option<(EntityRef, i32)>,
    /// `minecraft:knockback_resistance` (a projectile's Punch push scales by
    /// `max(0, 1 −` it: `AbstractArrow.doKnockback`).
    pub knockback_resistance: f64,
    /// `getScale()` (the player's `minecraft:scale` as a float; its vehicle
    /// attachment point scales by it).
    pub scale: f32,
}

/// The knockback of a hurt asked through the port (B16).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum HitKnockback {
    /// The pipeline's default: 0.4 away from the source's position (M10's rule).
    FromSource,
    /// The `(x, z)` handed to `LivingEntity.knockback` (the victim is pushed along `−(x, z)`):
    /// a projectile's own hurt knockback direction negated, i.e. minus the
    /// projectile's lateral motion for arrows, tridents and the like (potions and fireworks
    /// use [`HitKnockback::FromSource`]: victim minus projectile is the default).
    Direction {
        /// Direction x.
        x: f64,
        /// Direction z.
        z: f64,
    },
    /// No knockback at all (an ender pearl's 5 damage, B21).
    None,
}

/// One hurt asked through [`PlayerPort::hurt`].
#[derive(Debug, Clone, PartialEq)]
pub struct PlayerHit {
    /// The source.
    pub source: DamageSource,
    /// The amount before the pipeline.
    pub amount: f32,
    /// The knockback direction.
    pub knockback: HitKnockback,
}

/// One change asked through [`PlayerPort::apply`], applied at once.
#[derive(Debug, Clone, PartialEq)]
pub enum PlayerChange {
    /// `setRemainingFireTicks(ticks)` (a refused burning-arrow hurt restores the fire, B16).
    SetFireTicks(i32),
    /// `igniteForSeconds(seconds)` (a burning arrow, a small fireball).
    Ignite {
        /// Seconds of fire.
        seconds: f32,
    },
    /// `setArrowCount(count + 1)` (a non-piercing arrow that hurt the player, B16).
    AddArrow,
    /// `setStingerCount(count + 1)` (a bee's sting that hurt the player).
    AddStinger,
    /// `addEffect(effect, source)` (tipped and spectral arrows, splash potions, clouds).
    AddEffect {
        /// The effect.
        effect: MobEffectInstance,
        /// The entity behind it (the projectile's owner, or the projectile).
        source: Option<EntityRef>,
    },
    /// `removeEffect(effect)` (M11d AX: an axolotl's support clears Mining Fatigue).
    RemoveEffect {
        /// `minecraft:mob_effect` registry id.
        effect: u32,
    },
    /// `MobEffect.applyInstantaneousEffect(source, owner, player, amplifier, scale)` (a splash
    /// potion's or a cloud's instant effect, B24, B25): applied at once, the health amount
    /// scaled by `scale` (instant health and harm; the others as one effect tick).
    InstantEffect {
        /// `minecraft:mob_effect` registry id.
        effect: u32,
        /// Amplifier.
        amplifier: i32,
        /// The health scale (a splash's distance scale, a cloud's 0.5).
        scale: f64,
        /// The entity behind it (the potion or the cloud).
        source: Option<EntityRef>,
        /// Its owner (`getOwner`): the cause of an instant harm.
        owner: Option<EntityRef>,
    },
    /// `Entity.push(motion)` with `hurtMarked`.
    Push(Vec3),
    /// `setDeltaMovement(motion)` with no `hurtMarked`: the server-side motion only, no sync to
    /// the client or the trackers (a firework rocket boosting its gliding holder, B31).
    SetMotion(Vec3),
    /// `LivingEntity.knockback(strength, x, z)` (Punch, the trident).
    Knockback {
        /// Strength.
        strength: f64,
        /// Direction x.
        x: f64,
        /// Direction z.
        z: f64,
    },
    /// A teleport of the player (an ender pearl's, B21): `player_position` to the client.
    Teleport {
        /// The destination.
        pos: Vec3,
        /// Keep the yaw and pitch.
        keep_rotation: bool,
        /// Keep the motion and rotation delta (`Relative.DELTA`): `ServerPlayer.teleportTo`'s
        /// set, which `dismountTo` reaches.
        keep_delta: bool,
    },
    /// `clearFire` / `extinguishFire` (a water splash, B24).
    Extinguish,
    /// The impulse context (B29): impact at `impact`, grace 40.
    SetImpulse {
        /// The impact position.
        impact: Vec3,
    },
    /// `change_item_damage` of a post-attack effect (Thorns): the item in `slot`
    /// takes `amount` damage (`hurtAndBreak`, through Unbreaking).
    DamageEquipment {
        /// The equipment slot.
        slot: plank_items::components::equippable::EquipmentSlot,
        /// The durability amount.
        amount: i32,
    },
    /// `setPortalCooldown()`: the player's dimension-changing delay (an ender pearl on portal
    /// cooldown passes it to its owner, M12 Q3).
    SetPortalCooldown,
}

/// A player sleeping in a bed (M11d CT): the bed's block position and the sleep timer.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SleepInfo {
    /// The bed block the player lies in.
    pub pos: BlockPos,
    /// `sleepTimer` (ticks spent sleeping).
    pub timer: i32,
}

/// A connected player the level does not hold (M12 Q3): in another level, or out of every
/// level (watching the end credits).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools, reason = "four independent facts")]
pub struct PlayerElsewhere {
    /// `isAlive`: neither dead nor removed.
    pub alive: bool,
    /// `wonGame`: watching the end credits.
    pub won_game: bool,
    /// `seenCredits`.
    pub seen_credits: bool,
    /// Alive and on its way to another level, not there yet (the official server moves it
    /// in one step).
    pub changing_level: bool,
}

/// The entity phase's port to the players (B9); see the module documentation.
pub trait PlayerPort {
    /// The player with entity id `player`, `None` when there is none in the level.
    fn living(&self, player: i32) -> Option<PlayerLiving>;
    /// `hurtServer` of the player now, through the damage pipeline (the outbox drained
    /// first by the application). A missing player refuses.
    fn hurt(&mut self, world: &mut dyn BlockWorld, player: i32, hit: &PlayerHit) -> HurtOutcome;
    /// Applies `change` to the player now (the outbox drained first by the application).
    fn apply(&mut self, world: &mut dyn BlockWorld, player: i32, change: PlayerChange);
    /// `applyItemBlocking(level, source, amount)` of the player now, with the blocking item's
    /// effects: the damage it takes off. 0 by default and for a missing player.
    fn apply_item_blocking(
        &mut self,
        world: &mut dyn BlockWorld,
        player: i32,
        source: &DamageSource,
        amount: f32,
    ) -> f32 {
        let _ = (world, player, source, amount);
        0.0
    }
    /// `setLastHurtMob(target)` on `player` now (an arrow's or wind charge's owner):
    /// a living target is remembered, anything else clears the memory. Does nothing by
    /// default; a port that tracks the memory overrides it.
    fn set_last_hurt_mob(&mut self, _world: &mut dyn BlockWorld, _player: i32, _target: EntityRef) {
    }
    /// The player's `extinguishSoundCooldown` (26.4): ticks until the fire-extinguished
    /// sound may play again. Zero by default.
    fn extinguish_cooldown(&self, player: i32) -> i32 {
        let _ = player;
        0
    }
    /// The player's equipment stacks in `EQUIPMENT_ORDER` (the victim-equipment half
    /// of a projectile hit's post-attack effects: Thorns). Empty by default: a port
    /// that does not track equipment runs no victim-equipment effects.
    fn equipment(&self, player: i32) -> Vec<ItemStack> {
        let _ = player;
        Vec::new()
    }
    /// The connected player with UUID `uuid` when the level does not hold it (M12 Q3: an
    /// ender pearl's owner in another level, vanilla's `getPlayerInAnyDimension` and
    /// `findOwnerIncludingDeadPlayer`). `None` by default.
    fn player_elsewhere(&self, uuid: u128) -> Option<PlayerElsewhere> {
        let _ = uuid;
        None
    }
    /// The entity id `player` rides, if any (M11d SK-R: the player side of a rider link).
    /// `None` by default: a port that does not track riding yet.
    fn vehicle(&self, player: i32) -> Option<i32> {
        let _ = player;
        None
    }
    /// Sets the entity id `player` rides, or clears it with `None` (M11d SK-R). Does nothing
    /// by default; a port through which players mount must override both methods.
    fn set_vehicle(&mut self, player: i32, vehicle: Option<i32>) {
        let _ = (player, vehicle);
    }
    /// Whether `player`'s main arm is the left one (`getMainArm`); the right one by default.
    fn left_handed(&self, player: i32) -> bool {
        let _ = player;
        false
    }
    /// The movement keys `player` last sent (M11d SK-R: the rider's input of a ridden mob).
    /// Empty by default: a port that does not track the player-input packet.
    fn ride_input(&self, player: i32) -> super::riding::RideInput {
        let _ = player;
        super::riding::RideInput::default()
    }
    /// Stores the player-input packet's keys for `player` (M11d SK-R). Does nothing by
    /// default; a port through which players ride must override both methods.
    fn set_ride_input(&mut self, player: i32, input: super::riding::RideInput) {
        let _ = (player, input);
    }
    /// `Entity.isShiftKeyDown`: the player's own shift flag, which boarding and the sneak
    /// dismount read. It differs from [`Self::ride_input`]'s `sneak`, the client's last
    /// input, after an interact or a release. By default the input's.
    fn shift_key_down(&self, player: i32) -> bool {
        self.ride_input(player).sneak
    }
    /// Paper's `Player.rideTick` after a sneaking rider got off: the shift flag is cleared
    /// (`setShiftKeyDown(false)`). The client's last input stays, so the flag comes back only
    /// when the client's shift key changes. Does nothing by default.
    fn release_sneak(&mut self, player: i32) {
        let _ = player;
    }
    /// The player's `boardingCooldown` (ticks until it may board a vehicle
    /// without force again; `Entity.removePassenger` sets 60 on every
    /// passenger, players included). 0 by default.
    fn boarding_cooldown(&self, player: i32) -> i32 {
        let _ = player;
        0
    }
    /// Sets the player's `boardingCooldown`. Does nothing by default; a port
    /// through which players ride must override both methods.
    fn set_boarding_cooldown(&mut self, player: i32, ticks: i32) {
        let _ = (player, ticks);
    }
    /// The jump charge (0 to 100) the last riding-jump command gave for `player` (M11d
    /// SK-R's jump bar). 0 by default.
    fn jump_power(&self, player: i32) -> f32 {
        let _ = player;
        0.0
    }
    /// Stores the jump charge for `player` (0 clears it). Does nothing by default.
    fn set_jump_power(&mut self, player: i32, power: f32) {
        let _ = (player, power);
    }
    /// `LivingEntity.rideTick` of the player rider `player`, with `Player.tick`'s ground
    /// flag: no motion, no fall distance and not on the ground. Does nothing by default.
    fn ride_tick(&mut self, player: i32) {
        let _ = player;
    }
    /// `Entity.setPos` of a player rider (M11d SK-R): follows the vehicle's attachment
    /// point with no packet (the client predicts it). Does nothing by default.
    fn move_rider(&mut self, player: i32, pos: Vec3) {
        let _ = (player, pos);
    }
    /// The position of the player `player`, before [`Self::move_rider`] moves it (the riding
    /// statistics' start). `None` by default.
    fn position(&self, player: i32) -> Option<Vec3> {
        let _ = player;
        None
    }
    /// `ServerPlayer.startRiding`'s `connection.teleport(position, ZERO, 0, 0)` with the
    /// rotation relative: the rider's current position goes to its client (M11d). Does
    /// nothing by default.
    fn teleport_rider(&mut self, player: i32) {
        let _ = player;
    }
    /// `ServerPlayer.startRiding`'s `sendActiveEffects` of a living vehicle. Does nothing
    /// by default.
    fn ride_effects(
        &mut self,
        player: i32,
        vehicle: i32,
        effects: &[crate::living::effects::EffectWire],
    ) {
        let _ = (player, vehicle, effects);
    }
    /// `ServerPlayer.removeVehicle`'s packets to the player that left `vehicle`: the
    /// removal of each of its `effects`, then `set_passengers` with the `passengers` it
    /// has now (the outbox drained first by the application). Does nothing by default.
    fn left_vehicle(
        &mut self,
        world: &mut dyn BlockWorld,
        player: i32,
        vehicle: i32,
        passengers: &[i32],
        effects: &[u32],
    ) {
        let _ = (world, player, vehicle, passengers, effects);
    }
    /// `ServerPlayer.startRiding`'s and `removeVehicle`'s own
    /// `ClientboundSetPassengersPacket` to the rider's client: `vehicle`'s passenger list
    /// as it now is (`passengers`). Does nothing by default.
    fn send_passengers(&mut self, player: i32, vehicle: i32, passengers: &[i32]) {
        let _ = (player, vehicle, passengers);
    }
    /// `AbstractBoat.positionRider`'s turn of the player rider `player` on a boat (M11d BT):
    /// the yaw turns with the boat's `delta_rotation`, then the body yaw clamps it to 105
    /// degrees ([`super::vehicle::boat::turn_rider_yaw`]). Returns the clamp's correction
    /// (`onPassengerTurned` adds it to `yRotO`). Does nothing by default.
    fn turn_rider(&mut self, player: i32, delta_rotation: f32, body_yaw: f32) -> f32 {
        let _ = (player, delta_rotation, body_yaw);
        0.0
    }
    /// The shoulder entities of `player` (`ShoulderEntityLeft`/`ShoulderEntityRight`), empty
    /// by default (M11d SK-M: round trip only until PR makes them live).
    fn shoulders(&self, player: i32) -> super::mob::shoulder::ShoulderData {
        let _ = player;
        super::mob::shoulder::ShoulderData::default()
    }
    /// Stores the shoulder entities of `player`. Does nothing by default.
    fn set_shoulders(&mut self, player: i32, shoulders: super::mob::shoulder::ShoulderData) {
        let _ = (player, shoulders);
    }
    /// The game time the last shoulder entity sat on `player` (M11d PR: the 20-tick
    /// release cooldown). 0 by default.
    fn shoulder_time(&self, player: i32) -> i64 {
        let _ = player;
        0
    }
    /// Stores the game time of the last shoulder landing. Does nothing by default.
    fn set_shoulder_time(&mut self, player: i32, time: i64) {
        let _ = (player, time);
    }
    /// The bed `player` sleeps in, `None` when awake (M11d CT: the cat's relax-on-owner
    /// goal). `None` by default: a port without sleeping.
    fn sleeping(&self, player: i32) -> Option<SleepInfo> {
        let _ = player;
        None
    }
    /// Takes the sleep `player` woke from since the last call (M11d CT: the wake-up
    /// notification the cat's morning gift reads), `None` when nothing woke. `None` by
    /// default.
    fn take_wake_up(&mut self, player: i32) -> Option<SleepInfo> {
        let _ = player;
        None
    }
    /// The warden spawn tracker of the player (M11c2 SC), `None` when the level has no such
    /// player.
    fn warden_tracker(&self, player: i32) -> Option<crate::blocks::sculk::warden::WardenTracker> {
        let _ = player;
        None
    }
    /// Sets the player's warden spawn tracker now (M11c2 SC).
    fn set_warden_tracker(
        &mut self,
        world: &mut dyn BlockWorld,
        player: i32,
        tracker: crate::blocks::sculk::warden::WardenTracker,
    ) {
        let _ = (world, player, tracker);
    }
}

/// A level without players: no facts, every hurt refused, every change dropped.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoPlayers;

impl PlayerPort for NoPlayers {
    fn living(&self, player: i32) -> Option<PlayerLiving> {
        let _ = player;
        None
    }

    fn hurt(&mut self, world: &mut dyn BlockWorld, player: i32, hit: &PlayerHit) -> HurtOutcome {
        let _ = (world, player, hit);
        HurtOutcome::default()
    }

    fn apply(&mut self, world: &mut dyn BlockWorld, player: i32, change: PlayerChange) {
        let _ = (world, player, change);
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::float_cmp, reason = "test data")]
mod tests {
    use plank_nbt::{Compound, Tag};
    use plank_types::Vec3;

    use super::*;
    use crate::entity::nbt::{self, Decoded};
    use crate::entity::{EntityKind, add_fresh_entity};
    use crate::world::PlayerFacts;
    use crate::world::memory::MemoryWorld;

    fn arrow_compound() -> Compound {
        plank_mojang::testing::install_registries().expect("official server jar");
        let mut stored = Compound::new();
        stored.insert("id", Tag::String("minecraft:arrow".to_owned()));
        stored.insert(
            "Pos",
            Tag::List(vec![Tag::Double(0.5), Tag::Double(65.0), Tag::Double(0.5)]),
        );
        stored.insert(
            "Motion",
            Tag::List(vec![Tag::Double(0.0), Tag::Double(0.0), Tag::Double(0.0)]),
        );
        stored.insert("life", Tag::Short(12));
        stored.insert("pickup", Tag::Byte(1));
        stored.insert("NoGravity", Tag::Byte(1));
        stored.insert("Paper.Origin", Tag::String("kept".to_owned()));
        stored
    }

    /// W1a seams (B8, B14): a stored arrow decodes into a projectile record whose own keys
    /// round-trip as stored; the entity phase routes it to the arrow tick, which leaves a
    /// motionless arrow without gravity where it is.
    #[test]
    fn projectile_record_round_trips_and_ticks() {
        let stored = arrow_compound();
        let Decoded::Record(record) = nbt::decode(&stored) else {
            panic!("an arrow decodes into a record");
        };
        let EntityKind::Projectile(projectile) = &record.kind else {
            panic!("an arrow is a projectile");
        };
        assert!(projectile.kind.is_arrow());
        let encoded = nbt::encode(&record).unwrap();
        for key in ["life", "pickup", "Paper.Origin"] {
            assert_eq!(encoded.get(key), stored.get(key), "{key}");
        }

        let mut world = MemoryWorld::new();
        let mut entity = *record;
        entity.base.id = world.context().entity_ids.next();
        let id = add_fresh_entity(&mut world, entity);
        world.step(3);
        let ticked = world.context_ref().entities.get(id).unwrap();
        assert_eq!(ticked.base.tick_count, 3);
        assert_eq!(ticked.base.pos, Vec3::new(0.5, 65.0, 0.5));
    }

    /// B9: the domain tests' port hurts at once and applies changes at once (a teleport moves
    /// the facts); a missing player refuses.
    #[test]
    fn memory_port_hurts_and_changes_at_once() {
        let mut world = MemoryWorld::new();
        world.add_player(PlayerFacts::standing(5, Vec3::new(0.5, 64.0, 0.5)));
        let mut players = world.memory_players().clone();
        let living = players.living(5).unwrap();
        assert!(living.alive && !living.spectator && !living.blocking);
        assert_eq!(living.uuid, 5);

        let mut source = crate::living::damage::DamageSource::of("minecraft:arrow");
        source.position = Some(Vec3::new(10.5, 64.0, 0.5));
        let hit = PlayerHit {
            source,
            amount: 4.0,
            knockback: HitKnockback::Direction { x: -1.0, z: 0.0 },
        };
        let outcome = players.hurt(&mut world, 5, &hit);
        assert!(outcome.hurt);
        let player = players.get(5).unwrap();
        assert_eq!(player.state.health, 16.0);
        assert_eq!(players.hurt(&mut world, 6, &hit), HurtOutcome::default());

        players.apply(&mut world, 5, PlayerChange::AddArrow);
        players.apply(
            &mut world,
            5,
            PlayerChange::Teleport {
                pos: Vec3::new(3.5, 70.0, 0.5),
                keep_rotation: true,
                keep_delta: false,
            },
        );
        let living = players.living(5).unwrap();
        assert_eq!(living.arrow_count, 1);
        assert_eq!(living.feet, Vec3::new(3.5, 70.0, 0.5));
        assert_eq!(living.eyes, Vec3::new(3.5, 71.62, 0.5));
        assert!(NoPlayers.living(5).is_none());
    }
}
