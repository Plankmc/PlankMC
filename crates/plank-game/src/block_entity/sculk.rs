//! The sculk family's block entities (M11c2 SC): the sensor (calibrated included), the
//! shrieker and the catalyst, as live records of
//! [`crate::block_entity::BlockEntityStore`].
//!
//! # Records
//!
//! [`SculkLive`] is one live entry: a [`SculkKind`] holding the owner's own listener
//! ([`VibrationListener`] for a sensor or shrieker, the catalyst's [`CatalystListener`]).
//! The listener object lives here, in the owner's record: the game event registry only keeps
//! the owner's [`ListenerKey`](crate::world::game_event::ListenerKey) and the metadata of the
//! section index, so no shared mutable object graph exists between the domain stores.
//!
//! The vibration state saves under `listener` and is read back on load; the sensor's
//! `last_vibration_frequency` and the shrieker's warning tracker keys are written straight to
//! the block entity NBT by the block rules (the analog output reads them from there), so this
//! record owns only the listener.
//!
//! # Registration
//!
//! [`crate::block_entity::ensure`] registers a sculk block entity's listener in the level's
//! [`GameEventListenerRegistry`](crate::world::game_event::GameEventListenerRegistry) when it
//! decodes it, and a delivery to a key whose block entity is gone unregisters it again.
//! Block-entity listeners are [`DeliveryMode::ByDistance`]: the dispatcher hands them over
//! nearest first.

use plank_nbt::Compound;
use plank_types::BlockPos;

use crate::blocks::sculk::{
    SCULK_CATALYST, SCULK_SHRIEKER, SculkSpreader, catalyst, sensor, shrieker,
};
use crate::entity::EntityRef;
use crate::loot::random::LegacyRandom;
use crate::world::BlockWorld;
use crate::world::game_event::{
    DeliveryMode, GameEvent, GameEventContext, GameEventListener, PositionSource, VibrationData,
    VibrationListener, VibrationTag, VibrationUser,
};

/// The custom fields a fresh sculk block entity of type `kind_name` saves: the sensor's
/// `last_vibration_frequency` and `listener`, the shrieker's `warning_level` and `listener`,
/// the catalyst's empty `cursors`.
pub fn default_fields(nbt: &mut Compound, kind_name: &str) {
    match kind_name {
        "minecraft:sculk_sensor" | "minecraft:calibrated_sculk_sensor" => {
            nbt.insert("last_vibration_frequency", 0i32);
            nbt.insert("listener", VibrationData::new().encode());
        }
        "minecraft:sculk_shrieker" => {
            nbt.insert("warning_level", 0i32);
            nbt.insert("listener", VibrationData::new().encode());
        }
        "minecraft:sculk_catalyst" => SculkSpreader::level().save(nbt),
        _ => {}
    }
}

/// The live record of a sculk block entity.
#[derive(Debug, Clone, PartialEq)]
pub struct SculkLive {
    /// Which block entity it is and its own state.
    pub kind: SculkKind,
}

/// The three kinds of sculk block entity.
#[derive(Debug, Clone, PartialEq)]
pub enum SculkKind {
    /// A sculk sensor or calibrated sculk sensor.
    Sensor(SensorLive),
    /// A sculk shrieker.
    Shrieker(ShriekerLive),
    /// A sculk catalyst.
    Catalyst(CatalystLive),
}

/// A sensor's live state: its vibration listener (the `last_vibration_frequency` is NBT).
#[derive(Debug)]
pub struct SensorLive {
    /// Whether it is the calibrated sensor.
    pub calibrated: bool,
    /// The vibration listener.
    pub listener: VibrationListener<SensorUser>,
}

/// A shrieker's live state: its vibration listener (its warning tracker is NBT).
#[derive(Debug)]
pub struct ShriekerLive {
    /// The vibration listener.
    pub listener: VibrationListener<ShriekerUser>,
}

/// A catalyst's live state: its listener, which owns the spreader.
#[derive(Debug, Clone, PartialEq)]
pub struct CatalystLive {
    /// The catalyst listener.
    pub listener: CatalystListener,
}

impl Clone for SensorLive {
    fn clone(&self) -> Self {
        let mut listener = VibrationListener::new(*self.listener.user());
        *listener.data_mut() = self.listener.data().clone();
        Self {
            calibrated: self.calibrated,
            listener,
        }
    }
}

impl PartialEq for SensorLive {
    fn eq(&self, other: &Self) -> bool {
        self.calibrated == other.calibrated
            && self.listener.data() == other.listener.data()
            && self.listener.user() == other.listener.user()
    }
}

impl Clone for ShriekerLive {
    fn clone(&self) -> Self {
        let mut listener = VibrationListener::new(*self.listener.user());
        *listener.data_mut() = self.listener.data().clone();
        Self { listener }
    }
}

impl PartialEq for ShriekerLive {
    fn eq(&self, other: &Self) -> bool {
        self.listener.data() == other.listener.data()
            && self.listener.user() == other.listener.user()
    }
}

impl SculkLive {
    /// Decodes the live state of a sculk block entity of type `kind_name` at `pos`.
    pub fn decode(kind_name: &str, nbt: &Compound, pos: BlockPos) -> Option<Self> {
        let kind = match kind_name {
            "minecraft:sculk_sensor" | "minecraft:calibrated_sculk_sensor" => {
                let calibrated = kind_name == "minecraft:calibrated_sculk_sensor";
                // Paper's `Paper.ListenerRange` replaces the sensor's radius.
                let radius =
                    nbt.int("Paper.ListenerRange")
                        .unwrap_or(if calibrated { 16 } else { 8 });
                let mut listener = VibrationListener::new(SensorUser {
                    pos,
                    calibrated,
                    radius,
                });
                if let Some(data) = nbt.compound("listener") {
                    *listener.data_mut() = VibrationData::decode(data);
                }
                SculkKind::Sensor(SensorLive {
                    calibrated,
                    listener,
                })
            }
            "minecraft:sculk_shrieker" => {
                let mut listener = VibrationListener::new(ShriekerUser { pos });
                if let Some(data) = nbt.compound("listener") {
                    *listener.data_mut() = VibrationData::decode(data);
                }
                SculkKind::Shrieker(ShriekerLive { listener })
            }
            "minecraft:sculk_catalyst" => {
                let mut spreader = SculkSpreader::level();
                spreader.load(nbt);
                SculkKind::Catalyst(CatalystLive {
                    listener: CatalystListener { pos, spreader },
                })
            }
            _ => return None,
        };
        Some(Self { kind })
    }

    /// Writes the keys this record owns into the block entity NBT.
    pub fn encode(&self, nbt: &mut Compound) {
        match &self.kind {
            SculkKind::Sensor(sensor) => {
                nbt.insert("listener", sensor.listener.data().encode());
            }
            SculkKind::Shrieker(shrieker) => {
                nbt.insert("listener", shrieker.listener.data().encode());
            }
            SculkKind::Catalyst(catalyst) => catalyst.listener.spreader.save(nbt),
        }
    }

    /// The listener radius of the registry entry.
    pub fn listener_range(&self) -> i32 {
        match &self.kind {
            SculkKind::Sensor(sensor) => sensor.listener.user().radius,
            SculkKind::Shrieker(_) | SculkKind::Catalyst(_) => 8,
        }
    }

    /// The delivery mode of the registry entry: vibration receivers are by distance.
    pub const fn delivery_mode(&self) -> DeliveryMode {
        DeliveryMode::ByDistance
    }

    /// One tick of the block entity (the vibration tick, the spreader's cursors).
    pub fn tick(&mut self, world: &mut dyn BlockWorld, pos: BlockPos) {
        match &mut self.kind {
            SculkKind::Sensor(sensor) => sensor.listener.tick(world),
            SculkKind::Shrieker(shrieker) => shrieker.listener.tick(world),
            SculkKind::Catalyst(catalyst) => {
                catalyst.listener.spreader.update_cursors(world, pos, true);
            }
        }
    }

    /// Hands one game event to this block entity's listener.
    pub fn handle(
        &mut self,
        world: &mut dyn BlockWorld,
        event: GameEvent,
        context: &GameEventContext,
        origin: plank_types::Vec3,
    ) -> bool {
        match &mut self.kind {
            SculkKind::Sensor(sensor) => sensor.listener.handle(world, event, context, origin),
            SculkKind::Shrieker(shrieker) => {
                shrieker.listener.handle(world, event, context, origin)
            }
            SculkKind::Catalyst(catalyst) => {
                catalyst.listener.handle(world, event, context, origin)
            }
        }
    }
}

/// The vibration user of a sculk sensor (`SculkSensorBlockEntity.VibrationUser`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SensorUser {
    /// The sensor's position.
    pub pos: BlockPos,
    /// Whether it is the calibrated sensor.
    pub calibrated: bool,
    /// The listener radius: 8, or 16 when calibrated, unless the sensor saves its own.
    pub radius: i32,
}

impl VibrationUser for SensorUser {
    fn listener_radius(&self) -> i32 {
        self.radius
    }

    fn position_source(&self) -> PositionSource {
        PositionSource::Block(self.pos)
    }

    fn can_trigger_avoid_vibration(&self) -> bool {
        true
    }

    fn can_receive(
        &mut self,
        world: &mut dyn BlockWorld,
        pos: BlockPos,
        event: GameEvent,
        context: &GameEventContext,
    ) -> bool {
        sensor::can_receive(
            world.as_dyn(),
            self.pos,
            pos,
            self.calibrated,
            event,
            context,
        )
    }

    fn on_receive(
        &mut self,
        world: &mut dyn BlockWorld,
        _pos: BlockPos,
        event: GameEvent,
        source: Option<EntityRef>,
        _projectile_owner: Option<EntityRef>,
        distance: f32,
    ) {
        let state = world.state(self.pos);
        if !sensor::can_activate(state) {
            return;
        }
        let frequency = i32::from(event.frequency());
        set_last_vibration_frequency(world, self.pos, frequency);
        let power = crate::world::game_event::vibration::redstone_strength_for_distance(
            distance,
            self.listener_radius(),
        );
        sensor::activate(world, source, self.pos, state, power, frequency);
    }

    fn on_data_changed(&mut self, world: &mut dyn BlockWorld) {
        world.context().block_entities.set_changed(self.pos);
    }

    fn requires_adjacent_chunks_to_be_ticking(&self) -> bool {
        true
    }
}

/// Writes the sensor's `last_vibration_frequency` to its NBT (the analog output reads it).
pub fn set_last_vibration_frequency(world: &mut dyn BlockWorld, pos: BlockPos, frequency: i32) {
    if let Some(entity) = world.block_entity_quiet_mut(pos) {
        entity.nbt.insert("last_vibration_frequency", frequency);
    }
}

/// The vibration user of a sculk shrieker (`SculkShriekerBlockEntity.VibrationUser`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ShriekerUser {
    /// The shrieker's position.
    pub pos: BlockPos,
}

impl VibrationUser for ShriekerUser {
    fn listener_radius(&self) -> i32 {
        8
    }

    fn position_source(&self) -> PositionSource {
        PositionSource::Block(self.pos)
    }

    fn can_receive(
        &mut self,
        world: &mut dyn BlockWorld,
        _pos: BlockPos,
        _event: GameEvent,
        context: &GameEventContext,
    ) -> bool {
        !crate::blocks::families::state::get_bool(world.state(self.pos), "shrieking")
            && shrieker::try_get_player(world.as_dyn(), context.source).is_some()
    }

    fn on_receive(
        &mut self,
        world: &mut dyn BlockWorld,
        _pos: BlockPos,
        _event: GameEvent,
        source: Option<EntityRef>,
        projectile_owner: Option<EntityRef>,
        _distance: f32,
    ) {
        let player = shrieker::try_get_player(world.as_dyn(), projectile_owner.or(source));
        shrieker::try_shriek(world, self.pos, player);
    }

    fn listenable_events(&self) -> VibrationTag {
        VibrationTag::ShriekerCanListen
    }

    fn on_data_changed(&mut self, world: &mut dyn BlockWorld) {
        world.context().block_entities.set_changed(self.pos);
    }

    fn requires_adjacent_chunks_to_be_ticking(&self) -> bool {
        true
    }
}

/// The catalyst's listener (`SculkCatalystBlockEntity.CatalystListener`): it hears
/// `entity_die` and turns a mob's experience into charge cursors.
#[derive(Debug, Clone, PartialEq)]
pub struct CatalystListener {
    /// The catalyst's position.
    pub pos: BlockPos,
    /// The charge cursors.
    pub spreader: SculkSpreader,
}

impl GameEventListener for CatalystListener {
    fn handle(
        &mut self,
        world: &mut dyn BlockWorld,
        event: GameEvent,
        context: &GameEventContext,
        source_position: plank_types::Vec3,
    ) -> bool {
        if event != GameEvent::ENTITY_DIE {
            return false;
        }
        let Some(EntityRef::Stored(id)) = context.source else {
            return false;
        };
        let Some(consumed) = world.context_ref().entities.get(id).and_then(|entity| {
            if let crate::entity::EntityKind::Mob(mob) = &entity.kind {
                Some(mob.living.skip_drop_experience)
            } else {
                None
            }
        }) else {
            return false;
        };
        if !consumed {
            // `mob.getExperienceReward(level, killer)`: drawn here, at the event, whatever the
            // player credit or the mob_drops rule; the later drop skips it.
            let experience_would_drop = crate::entity::mob::drops::experience_reward(world, id);
            if crate::entity::mob::drops::should_drop_experience(world.as_dyn(), id)
                && experience_would_drop > 0
            {
                let at = BlockPos::new(
                    crate::world::game_event::registry::floor_to_i32(source_position.x),
                    crate::world::game_event::registry::floor_to_i32(source_position.y + 0.5),
                    crate::world::game_event::registry::floor_to_i32(source_position.z),
                );
                self.spreader.add_cursors(at, experience_would_drop);
                award_sculk_kill(world, id);
            }
            if let Some(entity) = world.context().entities.get_mut(id)
                && let crate::entity::EntityKind::Mob(mob) = &mut entity.kind
            {
                mob.living.skip_drop_experience = true;
            }
            let pos = self.pos;
            let state = world.state(pos);
            let mut random = std::mem::replace(&mut world.context().random, LegacyRandom::new(0));
            catalyst::bloom(world, pos, state, &mut random);
            world.context().random = random;
        }
        true
    }
}

/// `CatalystListener.tryAwardItSpreadsAdvancement`: the player that last hurt the mob
/// gets the kill trigger, with the mob and its last damage source.
fn award_sculk_kill(world: &mut dyn BlockWorld, id: i32) {
    let Some(entity) = world.context_ref().entities.get(id) else {
        return;
    };
    let crate::entity::EntityKind::Mob(mob) = &entity.kind else {
        return;
    };
    let Some((EntityRef::Player(player), _)) = mob.mob.last_hurt_by_mob else {
        return;
    };
    let source = mob.living.last_damage.as_ref().map_or_else(
        || crate::living::damage::DamageSource {
            kind: "minecraft:player_attack".to_owned(),
            direct: Some(EntityRef::Player(player)),
            causing: Some(EntityRef::Player(player)),
            position: None,
        },
        |(source, _)| source.clone(),
    );
    let ref_fact = |reference: Option<EntityRef>| match reference {
        Some(EntityRef::Player(owner)) => Some(crate::award::EntityFact {
            entity_type: "minecraft:player".to_owned(),
            position: world
                .players()
                .iter()
                .find(|facts| facts.entity_id == owner)
                .map(|facts| facts.feet),
            ..crate::award::EntityFact::default()
        }),
        Some(EntityRef::Stored(other)) => world
            .context_ref()
            .entities
            .get(other)
            .map(crate::entity::mob::tame::fact_of),
        None => None,
    };
    let mob_fact = crate::entity::mob::tame::fact_of(entity);
    let damage_fact = crate::award::DamageFact {
        damage_type: source.kind.clone(),
        direct: ref_fact(source.direct),
        source: ref_fact(source.causing),
        is_direct: source.direct == source.causing,
        dealt: 0.0,
        taken: 0.0,
        blocked: false,
    };
    world.context().award.trigger_facts(
        player,
        crate::award::trigger::KILL_MOB_NEAR_SCULK_CATALYST,
        crate::award::TriggerFacts {
            entity: Some(mob_fact),
            damage: Some(damage_fact),
            ..crate::award::TriggerFacts::default()
        },
    );
}

/// Routes one delivery to the live sculk block entity at `pos` (the entry of a key whose
/// block entity is gone does nothing until its chunk unloads). Called by
/// [`crate::world::BlockWorld::handle_game_event`].
pub fn handle_game_event(
    world: &mut dyn BlockWorld,
    pos: BlockPos,
    event: GameEvent,
    context: &GameEventContext,
    origin: plank_types::Vec3,
) -> bool {
    if super::ensure(world, pos).is_none() {
        return false;
    }
    let Some(mut live) = world.context().block_entities.take(pos) else {
        return false;
    };
    let handled = if let super::LiveState::Sculk(sculk) = &mut live.state {
        sculk.handle(world, event, context, origin)
    } else {
        world.context().block_entities.put(pos, live);
        return false;
    };
    world.context().block_entities.put(pos, live);
    super::commit(world, pos);
    handled
}

/// Runs the block entity tick of a sculk block entity at `pos` (the be ticker's dispatch).
pub fn ticker(world: &mut dyn BlockWorld, pos: BlockPos) {
    super::with_live_ticking(world, pos, |world, live| {
        if let super::LiveState::Sculk(sculk) = &mut live.state {
            sculk.tick(world, pos);
        }
    });
}

/// A sensor's forced vibration (`VibrationSystem.Listener.forceScheduleVibration`), from a
/// player or mob stepping on it: adds the signal as a selector candidate at the next tick.
pub fn force_schedule_vibration(
    world: &mut dyn BlockWorld,
    pos: BlockPos,
    event: GameEvent,
    context: &GameEventContext,
    origin: plank_types::Vec3,
) {
    if super::ensure(world, pos).is_none() {
        return;
    }
    let Some(mut live) = world.context().block_entities.take(pos) else {
        return;
    };
    if let super::LiveState::Sculk(SculkLive {
        kind: SculkKind::Sensor(sensor),
    }) = &mut live.state
        && let Some(destination) = sensor.listener.user().position(world.as_dyn())
    {
        let source = context.source.and_then(|entity| {
            crate::world::game_event::vibration::entity_uuid(world.as_dyn(), entity)
        });
        let info =
            crate::world::game_event::VibrationInfo::new(event, origin, destination, source, None);
        let tick = world.game_time();
        sensor
            .listener
            .data_mut()
            .selector_mut()
            .add_candidate(info, tick);
    }
    world.context().block_entities.put(pos, live);
}

/// The catalyst's name, so the module is reachable from the family's routing.
pub const CATALYST_BLOCK: &str = SCULK_CATALYST;
/// The shrieker's name.
pub const SHRIEKER_BLOCK: &str = SCULK_SHRIEKER;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::world::memory::MemoryWorld;
    use plank_types::Vec3;

    fn s(name: &str) -> u16 {
        plank_data::blocks::default_state(&format!("minecraft:{name}")).unwrap()
    }

    fn kind(name: &str) -> u32 {
        let full = if name.contains(':') {
            name.to_owned()
        } else {
            format!("minecraft:{name}")
        };
        plank_items::registry::id_of("minecraft:block_entity_type", &full).unwrap()
    }

    fn with_block_entity(world: &mut MemoryWorld, pos: BlockPos, block: &str, entity: &str) {
        world.put(pos, s(block));
        world.put_block_entity(
            pos,
            plank_world::BlockEntity::new_at(kind(entity), pos.x, pos.y, pos.z).unwrap(),
        );
    }

    #[test]
    fn a_sensor_registers_hears_a_step_and_activates() {
        let mut world = MemoryWorld::new();
        let pos = BlockPos::new(0, 0, 0);
        with_block_entity(&mut world, pos, "sculk_sensor", "sculk_sensor");
        assert!(crate::block_entity::ensure(&mut world, pos).is_some());
        let dimension = world.context_ref().environment.dimension;
        let key = crate::world::game_event::ListenerKey::block_entity(dimension, pos);
        assert!(world.context_ref().game_events.contains(key));

        world.set_game_time(0);
        world.post_game_event(
            GameEvent::STEP,
            Vec3::new(3.5, 0.5, 0.5),
            &GameEventContext::default(),
        );
        for _ in 0..8 {
            let now = world.game_time() + 1;
            world.set_game_time(now);
            ticker(&mut world, pos);
        }
        let state = world.state(pos);
        assert_eq!(
            crate::blocks::families::state::get(state, "sculk_sensor_phase"),
            Some("active")
        );
        // Distance 3 at radius 8: 15 - floor(15 / 8 * 3) = 10.
        assert_eq!(
            crate::blocks::families::state::get_int(state, "power"),
            Some(10)
        );
    }

    #[test]
    fn the_saved_form_round_trips_through_a_block_entity() {
        let mut world = MemoryWorld::new();
        let pos = BlockPos::new(1, 2, 3);
        with_block_entity(
            &mut world,
            pos,
            "calibrated_sculk_sensor",
            "calibrated_sculk_sensor",
        );
        let generation = crate::block_entity::ensure(&mut world, pos).unwrap();
        let live = world.context().block_entities.get_mut(pos).unwrap();
        let crate::block_entity::LiveState::Sculk(sculk) = &mut live.state else {
            panic!("a sculk live state");
        };
        let SculkKind::Sensor(sensor) = &mut sculk.kind else {
            panic!("a sensor");
        };
        sensor.listener.data_mut().set_travel_time(7);
        let mut saved = Compound::new();
        live.encode(&mut saved).unwrap();
        assert!(saved.compound("listener").is_some());
        let decoded = SculkLive::decode("minecraft:calibrated_sculk_sensor", &saved, pos).unwrap();
        let SculkKind::Sensor(sensor) = &decoded.kind else {
            panic!("a sensor");
        };
        assert_eq!(sensor.listener.data().travel_time(), 7);
        assert_eq!(sensor.listener.user().listener_radius(), 16);
        assert!(generation > 0);
    }

    #[test]
    fn a_calibrated_sensor_filters_by_its_back_signal() {
        let mut world = MemoryWorld::new();
        let pos = BlockPos::new(0, 0, 0);
        with_block_entity(
            &mut world,
            pos,
            "calibrated_sculk_sensor",
            "calibrated_sculk_sensor",
        );
        let state = plank_data::blocks::block("minecraft:calibrated_sculk_sensor")
            .unwrap()
            .state_with(&[("facing", "north")])
            .unwrap();
        world.put(pos, state);
        // The back of a north-facing sensor is south; a redstone block there powers it 15.
        world.put(BlockPos::new(0, 0, 1), s("redstone_block"));
        assert_eq!(sensor::back_signal(&world, pos, state), 15);
        let context = GameEventContext::default();
        // A step (frequency 1) is filtered out, a death (frequency 15) is not.
        assert!(!sensor::can_receive(
            &world,
            pos,
            pos,
            true,
            GameEvent::STEP,
            &context
        ));
        assert!(sensor::can_receive(
            &world,
            pos,
            pos,
            true,
            GameEvent::ENTITY_DIE,
            &context
        ));
        // The plain sensor ignores the back signal.
        assert!(sensor::can_receive(
            &world,
            pos,
            pos,
            false,
            GameEvent::STEP,
            &context
        ));
    }

    #[test]
    fn a_catalyst_turns_a_death_into_cursors_and_blooms() {
        let mut world = MemoryWorld::new();
        let catalyst_pos = BlockPos::new(0, 0, 0);
        with_block_entity(&mut world, catalyst_pos, "sculk_catalyst", "sculk_catalyst");
        assert!(crate::block_entity::ensure(&mut world, catalyst_pos).is_some());
        // A zombie dying five blocks away with five experience pending.
        let ty = crate::entity::types::type_id("minecraft:zombie").unwrap();
        let mut entity =
            crate::entity::mob::spawn::create(&mut world, ty, Vec3::new(5.5, 0.5, 0.5));
        crate::entity::mob::spawn::sync_data(&mut entity);
        let id = crate::entity::add_fresh_entity(&mut world, entity);
        world.post_game_event(
            GameEvent::ENTITY_DIE,
            Vec3::new(5.5, 0.5, 0.5),
            &GameEventContext::of(EntityRef::Stored(id)),
        );
        // The catalyst added a cursor at the death position (floored, half a block up), took
        // the experience and bloomed.
        let live = world
            .context_ref()
            .block_entities
            .get(catalyst_pos)
            .unwrap();
        let crate::block_entity::LiveState::Sculk(SculkLive {
            kind: SculkKind::Catalyst(catalyst),
        }) = &live.state
        else {
            panic!("a catalyst live state");
        };
        assert_eq!(catalyst.listener.spreader.cursors().len(), 1);
        let cursor = &catalyst.listener.spreader.cursors()[0];
        assert_eq!(cursor.charge, 5);
        assert_eq!(cursor.pos, BlockPos::new(5, 1, 0));
        let crate::entity::EntityKind::Mob(mob) =
            &world.context_ref().entities.get(id).unwrap().kind
        else {
            panic!("a mob");
        };
        assert!(mob.living.skip_drop_experience);
        assert!(crate::blocks::families::state::get_bool(
            world.state(catalyst_pos),
            "bloom"
        ));
    }

    /// A mob killed by a player near the catalyst awards the kill trigger to the player
    /// that last hurt it.
    #[test]
    fn a_player_kill_near_the_catalyst_awards_its_trigger() {
        let mut world = MemoryWorld::new();
        let awards = crate::award::RecordingAwards::default();
        world.context().award = Box::new(awards.clone());
        world.add_player(crate::world::PlayerFacts::standing(
            7,
            Vec3::new(0.5, 0.5, 0.5),
        ));
        let catalyst_pos = BlockPos::new(0, 0, 0);
        with_block_entity(&mut world, catalyst_pos, "sculk_catalyst", "sculk_catalyst");
        assert!(crate::block_entity::ensure(&mut world, catalyst_pos).is_some());
        let ty = crate::entity::types::type_id("minecraft:zombie").unwrap();
        let mut entity =
            crate::entity::mob::spawn::create(&mut world, ty, Vec3::new(5.5, 0.5, 0.5));
        crate::entity::mob::spawn::sync_data(&mut entity);
        let id = crate::entity::add_fresh_entity(&mut world, entity);
        {
            let entity = world.context().entities.get_mut(id).unwrap();
            let crate::entity::EntityKind::Mob(mob) = &mut entity.kind else {
                panic!("a mob");
            };
            mob.mob.last_hurt_by_mob = Some((crate::entity::EntityRef::Player(7), 0));
            mob.living.last_damage = Some((
                crate::living::damage::DamageSource {
                    kind: "minecraft:player_attack".to_owned(),
                    direct: Some(crate::entity::EntityRef::Player(7)),
                    causing: Some(crate::entity::EntityRef::Player(7)),
                    position: None,
                },
                0,
            ));
        }
        world.post_game_event(
            GameEvent::ENTITY_DIE,
            Vec3::new(5.5, 0.5, 0.5),
            &GameEventContext::of(EntityRef::Stored(id)),
        );
        let recorded = awards.facts.lock().unwrap().clone();
        assert_eq!(recorded.len(), 1, "{recorded:?}");
        let (player, trigger, facts) = &recorded[0];
        assert_eq!(
            (*player, *trigger),
            (7, "minecraft:kill_mob_near_sculk_catalyst")
        );
        assert_eq!(
            facts.entity.as_ref().unwrap().entity_type,
            "minecraft:zombie"
        );
    }

    /// Paper's `Paper.ListenerRange` replaces a sensor's radius.
    #[test]
    fn a_sensor_listens_at_its_saved_range() {
        let phase_after_a_step = |range: Option<i32>| {
            let mut world = MemoryWorld::new();
            let pos = BlockPos::new(0, 0, 0);
            with_block_entity(&mut world, pos, "sculk_sensor", "sculk_sensor");
            if let Some(range) = range {
                let entity = world.block_entity_mut(pos).unwrap();
                entity.nbt.insert("Paper.ListenerRange", range);
            }
            assert!(crate::block_entity::ensure(&mut world, pos).is_some());
            world.set_game_time(0);
            world.post_game_event(
                GameEvent::STEP,
                Vec3::new(12.5, 0.5, 0.5),
                &GameEventContext::default(),
            );
            for _ in 0..20 {
                let now = world.game_time() + 1;
                world.set_game_time(now);
                ticker(&mut world, pos);
            }
            crate::blocks::families::state::get_int(world.state(pos), "power")
        };
        assert_eq!(phase_after_a_step(None), Some(0));
        // Distance 12 at radius 16: 15 - floor(15 / 16 * 12) = 4.
        assert_eq!(phase_after_a_step(Some(16)), Some(4));
    }
}
