//! `minecraft:lightning_bolt` (M11c1 LT, design 4.6): the bolt, its strikes, fire, rods,
//! copper cleaning and thunder hits.
//!
//! A bolt is never saved (its type is not serialisable) and is tracked like any other non-mob
//! entity (the add-entity packet; its thunder and impact sounds are the client's own).
//!
//! **Creation** ([`create`]): the entity id, the UUID, then the bolt's own draws from the
//! entity random `E`: the shape seed (`nextLong`) and the flashes (`nextInt(3) + 1`); life 2.
//! [`strike`] adds it through Paper's `strikeLightning` (the `weather.lightning_strike` hook,
//! [`crate::hooks::GameHooks::weather_lightning_strike`]; a cancelled strike adds nothing).
//!
//! **The tick** ([`tick`], after the common entity tick):
//! 1. at life 2: on normal and hard, fire at the bolt's block and at four random neighbours
//!    ([`spawn_fire`]); the lightning rod at the strike position (the block containing the
//!    feet less 10⁻⁶ in y) is struck ([`crate::blocks::lightning_rod::on_lightning_strike`]);
//!    the copper there is cleaned ([`clear_copper`]); the `lightning_strike` game event is not
//!    emitted (no game events in the domain);
//! 2. life − 1; below 0, a bolt without flashes left is discarded (the `lightning_strike`
//!    advancement trigger is not modelled); otherwise, when life is below `−E.nextInt(10)`, one
//!    flash is spent, life is 1, the seed is redrawn (`E.nextLong`) and fire is set at the
//!    bolt's block only;
//! 3. while life ≥ 0 and the bolt is not visual only: every living-or-not entity alive in the
//!    box (±3 horizontally, −3 to +9 vertically; players included, the bolt excluded) takes
//!    the thunder hit ([`thunder_hit`]) in query order, and joins the hit set.
//!
//! **Fire** ([`spawn_fire`]): nothing for a visual-only bolt or where
//! `fire_spread_radius_around_player` forbids it; otherwise at the bolt's block, then at each
//! extra source (offsets `E.nextInt(3) − 1` for x, y, z), fire (`BaseFireBlock.getState`) is
//! set (flags 3) where the block is air and the fire survives, through Paper's
//! `block.ignite` hook (cause `LIGHTNING`).
//!
//! **Copper** ([`clear_copper`], from the level random `L`): a struck weathering block returns
//! to its first stage (Paper's `entity.change_block` hook); a struck weathering or waxed block
//! then runs `L.nextInt(3) + 3` walks of `L.nextInt(8) + 1` steps, each step taking the first
//! weathering block among up to 10 random blocks of the 3×3×3 cube around the walker (three
//! `L.nextInt(3)` each, drawn lazily) back one stage, with the electric spark level event.
//!
//! **Thunder hits** ([`thunder_hit`]): a cushion breaks; frames, paintings, leash knots and
//! armor stands ignore the bolt; a mob's species may handle it
//! ([`crate::entity::mob::kinds::thunder_hit`]: the creeper's charge, the pig's conversion);
//! otherwise the base `Entity.thunderHit` ([`base_hit`]): the fire ticks + 1, and when that
//! makes them 0, Paper's combust event (`entity.combust` by the bolt; a cancel takes the tick
//! back) then fire for 8 seconds; then 5 `lightning_bolt` damage.

use plank_nbt::Compound;
use plank_types::{BlockPos, Vec3};

use super::index::IndexEntry;
use super::players::{HitKnockback, PlayerChange, PlayerHit, PlayerPort};
use super::static_entity::{StaticKind, cushion};
use super::{Entity, EntityBase, EntityKind, EntityRef, RemovalReason};
use crate::blocks::families::state::is_air;
use crate::blocks::{lightning_rod, weathering};
use crate::hooks::{
    BlockIgnite, Decision, EntityChangeBlock, EntityCombust, IgniteCause, LightningCause,
    LightningStrike,
};
use crate::living::damage::DamageSource;
use crate::loot::random::RandomSource;
use crate::util::java_random::JavaRandom;
use crate::util::uuid::insecure_uuid;
use crate::world::events::WorldEvent;
use crate::world::flags::UpdateFlags;
use crate::world::game_event::{GameEvent, GameEventContext};
use crate::world::{BlockWorld, can_spread_fire_around};

/// `LightningBolt.START_LIFE`.
pub const START_LIFE: i32 = 2;
/// `DAMAGE_RADIUS`: the entities within this distance of the strike are hit.
pub const DAMAGE_RADIUS: f64 = 3.0;
/// `DETECTION_RADIUS`.
pub const DETECTION_RADIUS: f64 = 15.0;
/// The damage of a thunder hit.
pub const DAMAGE: f32 = 5.0;
/// The seconds of fire a thunder hit sets.
pub const FIRE_SECONDS: f32 = 8.0;
/// The extra fire sources of the first tick on normal and hard.
pub const EXTRA_FIRE_SOURCES: i32 = 4;
/// The random blocks a copper-cleaning step tries.
const STEP_TRIES: i32 = 10;

/// What a struck entity's `thunderHit` did (the species dispatch,
/// [`crate::entity::mob::kinds::thunder_hit`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThunderOutcome {
    /// The species has no `thunderHit` of its own: the base `Entity.thunderHit` runs (the
    /// fire and the 5 lightning damage).
    Base,
    /// The species handled the strike itself (a charged creeper, a converted pig).
    Handled,
}

/// The bolt's record (`LightningBolt`'s fields).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LightningBolt {
    /// `life`: ticks of the current flash (starts at [`START_LIFE`]).
    pub life: i32,
    /// `seed`: the client's shape seed.
    pub seed: i64,
    /// `flashes`: the flashes still to come.
    pub flashes: i32,
    /// `visualOnly`: no fire, no damage.
    pub visual_only: bool,
    /// `cause`: the player whose Channeling trident called it, if any.
    pub cause: Option<i32>,
    /// `hitEntities`: the entities already struck.
    pub hit: Vec<i32>,
    /// `blocksSetOnFire`.
    pub blocks_set_on_fire: i32,
}

impl LightningBolt {
    /// The constructor: life 2, then the seed and the flashes from the entity random `e`.
    pub fn new(e: &mut JavaRandom) -> Self {
        let seed = e.next_long();
        let flashes = e.next_int(3) + 1;
        Self {
            life: START_LIFE,
            seed,
            flashes,
            ..Self::default()
        }
    }
}

/// Whether bolts are simulated: a summoned bolt is created and ticks.
pub const SIMULATED: bool = true;

fn type_id() -> i32 {
    super::types::type_id("minecraft:lightning_bolt").unwrap_or(0)
}

/// `EntityTypes.LIGHTNING_BOLT.create` at `pos`: a new entity id, the UUID and the bolt's draws
/// from `E` (not added).
pub fn create(world: &mut dyn BlockWorld, pos: Vec3) -> Entity {
    let context = world.context();
    let id = context.entity_ids.next();
    let uuid = insecure_uuid(&mut context.entity_random);
    let bolt = LightningBolt::new(&mut context.entity_random);
    Entity {
        base: EntityBase::new(id, uuid, type_id(), pos, 0.0, 0.0),
        kind: EntityKind::Lightning(bolt),
    }
}

/// Creates a bolt at `pos` and adds it through Paper's `strikeLightning(bolt, cause)`: the
/// `weather.lightning_strike` hook may cancel it. `player` is the bolt's `cause` (a Channeling
/// trident's owner). The bolt's id, `None` when the hook cancelled it.
pub fn strike(
    world: &mut dyn BlockWorld,
    pos: Vec3,
    visual_only: bool,
    player: Option<i32>,
    cause: LightningCause,
) -> Option<i32> {
    // The weather's trap roll already made its bolt visual only: the skeleton horse trap
    // spawns its horse before the bolt (decision L7, `ServerLevel.tickThunder`).
    if visual_only && cause == LightningCause::Weather {
        crate::entity::mob::kinds::skeleton_horse::trap::spawn_trap_horse(world, pos);
    }
    let mut entity = create(world, pos);
    if let EntityKind::Lightning(bolt) = &mut entity.kind {
        bolt.visual_only = visual_only;
        bolt.cause = player;
    }
    let event = LightningStrike {
        bolt: entity.base.id,
        pos,
        visual_only,
        cause,
    };
    let context = world.context_ref();
    let scope = context.hook_scope();
    if matches!(
        context
            .hooks
            .ask(|hooks| hooks.weather_lightning_strike(scope, &event)),
        Decision::Cancel
    ) {
        return None;
    }
    Some(super::add_fresh_entity(world, entity))
}

/// Decodes a stored bolt (`/summon`): the constructor's draws from `e` (the UUID, the seed and
/// the flashes), then the common keys (a stored `UUID` replaces the drawn one).
pub fn decode(stored: &Compound, type_id: i32, e: &mut JavaRandom) -> Option<Box<Entity>> {
    let uuid = insecure_uuid(e);
    let bolt = LightningBolt::new(e);
    let mut base = super::nbt::decode_common(stored, type_id, &[])?;
    if base.uuid == 0 {
        base.uuid = uuid;
    }
    Some(Box::new(Entity {
        base,
        kind: EntityKind::Lightning(bolt),
    }))
}

fn bolt(world: &dyn BlockWorld, id: i32) -> Option<(&EntityBase, &LightningBolt)> {
    let entity = world.context_ref().entities.get(id)?;
    match &entity.kind {
        EntityKind::Lightning(bolt) => Some((&entity.base, bolt)),
        _ => None,
    }
}

fn bolt_mut(world: &mut dyn BlockWorld, id: i32) -> Option<&mut LightningBolt> {
    match &mut world.context().entities.get_mut(id)?.kind {
        EntityKind::Lightning(bolt) => Some(bolt),
        _ => None,
    }
}

/// `getStrikePosition`: the block containing the feet less 10⁻⁶ in y.
#[allow(clippy::cast_possible_truncation, reason = "Mth.floor")]
fn strike_position(pos: Vec3) -> BlockPos {
    BlockPos::new(
        pos.x.floor() as i32,
        (pos.y - 1.0e-6).floor() as i32,
        pos.z.floor() as i32,
    )
}

/// The bolt's tick (see the module documentation).
pub fn tick(world: &mut dyn BlockWorld, players: &mut dyn PlayerPort, id: i32) {
    let Some((pos, life)) = bolt(world.as_dyn(), id).map(|(base, record)| (base.pos, record.life))
    else {
        return;
    };
    if life == START_LIFE {
        if world.context_ref().environment.difficulty >= 2 {
            spawn_fire(world, id, EXTRA_FIRE_SOURCES);
        }
        let strike_pos = strike_position(pos);
        let below = world.state(strike_pos);
        if lightning_rod::is_rod(below) {
            lightning_rod::on_lightning_strike(world, below, strike_pos);
        }
        clear_copper(world, strike_pos, id);
        world.post_game_event(
            GameEvent::LIGHTNING_STRIKE,
            pos,
            &GameEventContext::of(EntityRef::Stored(id)),
        );
    }
    let Some(record) = bolt_mut(world, id) else {
        return;
    };
    record.life -= 1;
    if record.life < 0 {
        if record.flashes == 0 {
            fire_lightning_strike(world, players, id);
            super::remove_entity(world, id, RemovalReason::Discarded);
            return;
        }
        let threshold = -world.context().entity_random.next_int(10);
        let Some(record) = bolt_mut(world, id) else {
            return;
        };
        if record.life < threshold {
            record.flashes -= 1;
            record.life = 1;
            let seed = world.context().entity_random.next_long();
            if let Some(record) = bolt_mut(world, id) {
                record.seed = seed;
            }
            spawn_fire(world, id, 0);
        }
    }
    let Some((p, life, visual_only)) =
        bolt(world.as_dyn(), id).map(|(base, record)| (base.pos, record.life, record.visual_only))
    else {
        return;
    };
    if life < 0 || visual_only {
        return;
    }
    let aabb = [
        p.x - DAMAGE_RADIUS,
        p.y - DAMAGE_RADIUS,
        p.z - DAMAGE_RADIUS,
        p.x + DAMAGE_RADIUS,
        p.y + 6.0 + DAMAGE_RADIUS,
        p.z + DAMAGE_RADIUS,
    ];
    let targets: Vec<EntityRef> = world
        .context_ref()
        .entities
        .query(&aabb, |entry| match entry {
            IndexEntry::Entity(other) => other != id && stored_alive(world.as_dyn(), other),
            IndexEntry::Player(player) => players.living(player).is_some_and(|l| l.alive),
        })
        .into_iter()
        .map(|entry| match entry {
            IndexEntry::Entity(other) => EntityRef::Stored(other),
            IndexEntry::Player(player) => EntityRef::Player(player),
        })
        .collect();
    for target in &targets {
        thunder_hit(world, players, *target, id);
    }
    fire_channeled(world, players, id, &targets);
    if let Some(record) = bolt_mut(world, id) {
        for target in targets {
            if !record.hit.contains(&target.id()) {
                record.hit.push(target.id());
            }
        }
    }
}

/// `CriteriaTriggers.CHANNELED_LIGHTNING`: the cause player's bolt struck `targets`.
fn fire_channeled(
    world: &mut dyn BlockWorld,
    players: &dyn PlayerPort,
    id: i32,
    targets: &[EntityRef],
) {
    let Some(cause) = bolt(world.as_dyn(), id).and_then(|(_, record)| record.cause) else {
        return;
    };
    let victims: Vec<crate::award::EntityFact> = targets
        .iter()
        .map(|target| match target {
            EntityRef::Player(player) => crate::award::EntityFact {
                entity_type: "minecraft:player".to_owned(),
                position: players.living(*player).map(|living| living.feet),
                ..crate::award::EntityFact::default()
            },
            EntityRef::Stored(other) => world.context_ref().entities.get(*other).map_or_else(
                || crate::award::EntityFact::of("minecraft:unknown"),
                crate::entity::mob::tame::fact_of,
            ),
        })
        .collect();
    world.context().award.trigger_facts(
        cause,
        crate::award::trigger::CHANNELED_LIGHTNING,
        crate::award::TriggerFacts {
            victims,
            ..crate::award::TriggerFacts::default()
        },
    );
}

/// `CriteriaTriggers.LIGHTNING_STRIKE` as the bolt leaves: every player within 256
/// blocks gets it with the bolt and the alive entities around it that it did not hit.
fn fire_lightning_strike(world: &mut dyn BlockWorld, players: &dyn PlayerPort, id: i32) {
    let Some((base, record)) = bolt(world.as_dyn(), id) else {
        return;
    };
    let bolt_pos = base.pos;
    let blocks_set_on_fire = record.blocks_set_on_fire;
    let hit: Vec<i32> = record.hit.clone();
    let aabb = [
        bolt_pos.x - DETECTION_RADIUS,
        bolt_pos.y - DETECTION_RADIUS,
        bolt_pos.z - DETECTION_RADIUS,
        bolt_pos.x + DETECTION_RADIUS,
        bolt_pos.y + 6.0 + DETECTION_RADIUS,
        bolt_pos.z + DETECTION_RADIUS,
    ];
    let viewers: Vec<EntityRef> = world
        .context_ref()
        .entities
        .query(&aabb, |entry| match entry {
            IndexEntry::Entity(other) => {
                other != id && !hit.contains(&other) && stored_alive(world.as_dyn(), other)
            }
            IndexEntry::Player(player) => {
                !hit.contains(&player) && players.living(player).is_some_and(|l| l.alive)
            }
        })
        .into_iter()
        .map(|entry| match entry {
            IndexEntry::Entity(other) => EntityRef::Stored(other),
            IndexEntry::Player(player) => EntityRef::Player(player),
        })
        .collect();
    let viewer_facts: Vec<crate::award::EntityFact> = viewers
        .iter()
        .map(|target| match target {
            EntityRef::Player(player) => crate::award::EntityFact {
                entity_type: "minecraft:player".to_owned(),
                position: players.living(*player).map(|living| living.feet),
                ..crate::award::EntityFact::default()
            },
            EntityRef::Stored(other) => world.context_ref().entities.get(*other).map_or_else(
                || crate::award::EntityFact::of("minecraft:unknown"),
                crate::entity::mob::tame::fact_of,
            ),
        })
        .collect();
    let nearby_players: Vec<(i32, Vec3)> = world
        .players()
        .iter()
        .map(|facts| (facts.entity_id, facts.feet))
        .collect();
    for (player_id, feet) in nearby_players {
        if feet.distance_squared(bolt_pos) >= 256.0 * 256.0 {
            continue;
        }
        let lightning = crate::award::EntityFact {
            entity_type: "minecraft:lightning_bolt".to_owned(),
            position: Some(bolt_pos),
            distance_delta: Some(Vec3::new(
                bolt_pos.x - feet.x,
                bolt_pos.y - feet.y,
                bolt_pos.z - feet.z,
            )),
            blocks_set_on_fire: Some(blocks_set_on_fire),
            ..crate::award::EntityFact::default()
        };
        world.context().award.trigger_facts(
            player_id,
            crate::award::trigger::LIGHTNING_STRIKE,
            crate::award::TriggerFacts {
                lightning: Some(lightning),
                victims: viewer_facts.clone(),
                ..crate::award::TriggerFacts::default()
            },
        );
    }
}

/// `Entity.isAlive` of a stored entity: in the level and, for a mob, with health left.
fn stored_alive(world: &dyn BlockWorld, id: i32) -> bool {
    world
        .context_ref()
        .entities
        .get(id)
        .is_some_and(|entity| match &entity.kind {
            EntityKind::Mob(mob) => entity.base.is_alive() && mob.living.health > 0.0,
            _ => entity.base.is_alive(),
        })
}

/// `spawnFire(additionalSources)` of the bolt `id` (see the module documentation).
pub fn spawn_fire(world: &mut dyn BlockWorld, id: i32, additional: i32) {
    let Some((at, visual_only)) =
        bolt(world.as_dyn(), id).map(|(base, record)| (base.block_pos(), record.visual_only))
    else {
        return;
    };
    if visual_only {
        return;
    }
    if !can_spread_fire_around(world.as_dyn(), at) {
        return;
    }
    let mut set = i32::from(place_fire(world, id, at));
    for _ in 0..additional {
        let e = &mut world.context().entity_random;
        let (dx, dy, dz) = (e.next_int(3) - 1, e.next_int(3) - 1, e.next_int(3) - 1);
        let near = BlockPos::new(at.x + dx, at.y + dy, at.z + dz);
        set += i32::from(place_fire(world, id, near));
    }
    if let Some(record) = bolt_mut(world, id) {
        record.blocks_set_on_fire += set;
    }
}

/// One fire source: air where the fire survives, through `block.ignite`.
fn place_fire(world: &mut dyn BlockWorld, bolt: i32, pos: BlockPos) -> bool {
    let fire = crate::fire::place::get_state(world.as_dyn(), pos);
    if !is_air(world.state(pos)) || !crate::fire::place::can_survive(world.as_dyn(), fire, pos) {
        return false;
    }
    let event = BlockIgnite {
        pos,
        cause: IgniteCause::Lightning,
        entity: Some(EntityRef::Stored(bolt)),
    };
    let context = world.context_ref();
    let scope = context.hook_scope();
    if matches!(
        context.hooks.ask(|hooks| hooks.block_ignite(scope, &event)),
        Decision::Cancel
    ) {
        return false;
    }
    world.set_block_default(pos, fire, UpdateFlags::ALL);
    true
}

/// Paper's `EntityChangeBlockEvent` of the bolt turning `pos` into `to`: whether it happens.
fn may_change(world: &dyn BlockWorld, bolt: i32, pos: BlockPos, to: u16) -> bool {
    let event = EntityChangeBlock {
        entity: bolt,
        pos,
        to,
        cancelled: false,
    };
    let context = world.context_ref();
    let scope = context.hook_scope();
    match context
        .hooks
        .ask(|hooks| hooks.entity_change_block(scope, &event))
    {
        Decision::Cancel => false,
        Decision::Modify(happens) => happens,
        Decision::Allow => true,
    }
}

/// Whether `state` is waxed copper (`HoneycombItem.WAX_OFF_BY_BLOCK` holds it).
fn is_waxed(state: u16) -> bool {
    plank_data::blocks::block_index(state)
        .and_then(|index| plank_data::blocks::BLOCKS.get(index))
        .is_some_and(|block| block.name.starts_with("minecraft:waxed_"))
}

/// `clearCopperOnLightningStrike` (see the module documentation).
pub fn clear_copper(world: &mut dyn BlockWorld, struck: BlockPos, bolt: i32) {
    let state = world.state(struck);
    let weathers = weathering::is_weathering(state);
    if !weathers && !is_waxed(state) {
        return;
    }
    if weathers {
        let first = weathering::first_stage(state);
        if may_change(world.as_dyn(), bolt, struck, first) {
            world.set_block_default(struck, first, UpdateFlags::ALL);
        }
    }
    let walks = world.context().random.next_int_bounded(3) + 3;
    for _ in 0..walks {
        let steps = world.context().random.next_int_bounded(8) + 1;
        let mut walker = struck;
        for _ in 0..steps {
            match clean_step(world, walker, bolt) {
                Some(next) => walker = next,
                None => break,
            }
        }
    }
}

/// `randomStepCleaningCopper`: the first weathering block among up to 10 random blocks of the
/// cube around `pos` goes back one stage (with the spark event); `None` when none was found.
fn clean_step(world: &mut dyn BlockWorld, pos: BlockPos, bolt: i32) -> Option<BlockPos> {
    for _ in 0..STEP_TRIES {
        let random = &mut world.context().random;
        let candidate = BlockPos::new(
            pos.x - 1 + random.next_int_bounded(3),
            pos.y - 1 + random.next_int_bounded(3),
            pos.z - 1 + random.next_int_bounded(3),
        );
        let state = world.state(candidate);
        if !weathering::is_weathering(state) {
            continue;
        }
        if let Some(previous) = weathering::previous_stage(state)
            && may_change(world.as_dyn(), bolt, candidate, previous)
        {
            world.set_block_default(candidate, previous, UpdateFlags::ALL);
        }
        world.context().events.push(WorldEvent::LevelEvent {
            event: lightning_rod::ELECTRIC_SPARK_EVENT,
            pos: candidate,
            data: -1,
            global: false,
            except: None,
        });
        return Some(candidate);
    }
    None
}

/// `target.thunderHit(level, bolt)`: a mob's species first, else [`base_hit`]. A cushion
/// breaks by its own rule; frames, paintings, leash knots and armor stands ignore the bolt.
pub fn thunder_hit(
    world: &mut dyn BlockWorld,
    players: &mut dyn PlayerPort,
    target: EntityRef,
    bolt: i32,
) {
    if let EntityRef::Stored(id) = target
        && let Some(EntityKind::Static(stored)) =
            world.context_ref().entities.get(id).map(|e| &e.kind)
    {
        match stored.kind() {
            Some(StaticKind::Cushion) => return cushion::thunder_hit(world, id, bolt),
            Some(
                StaticKind::ItemFrame
                | StaticKind::GlowItemFrame
                | StaticKind::Painting
                | StaticKind::LeashKnot
                | StaticKind::ArmorStand,
            ) => return,
            _ => {}
        }
    }
    if let EntityRef::Stored(id) = target
        && matches!(
            world.context_ref().entities.get(id).map(|e| &e.kind),
            Some(EntityKind::Mob(_))
        )
    {
        let mut cx = crate::entity::mob::MobCtx {
            world: &mut *world,
            players: &mut *players,
            id,
        };
        if crate::entity::mob::kinds::thunder_hit(&mut cx, bolt) == ThunderOutcome::Handled {
            return;
        }
    }
    base_hit(world, players, target, bolt);
}

/// The combust event of a thunder hit: the seconds of fire, `None` when cancelled.
fn combust(world: &dyn BlockWorld, target: EntityRef, bolt: i32) -> Option<f32> {
    let event = EntityCombust {
        entity: target,
        combuster: Some(EntityRef::Stored(bolt)),
        seconds: FIRE_SECONDS,
    };
    let context = world.context_ref();
    let scope = context.hook_scope();
    match context
        .hooks
        .ask(|hooks| hooks.entity_combust(scope, &event))
    {
        Decision::Cancel => None,
        Decision::Modify(seconds) => Some(seconds),
        Decision::Allow => Some(FIRE_SECONDS),
    }
}

/// The base `Entity.thunderHit` of `target` struck by the bolt `bolt` (see the module
/// documentation).
pub fn base_hit(
    world: &mut dyn BlockWorld,
    players: &mut dyn PlayerPort,
    target: EntityRef,
    bolt: i32,
) {
    let source = DamageSource::of("minecraft:lightning_bolt");
    match target {
        EntityRef::Player(player) => {
            let Some(living) = players.living(player) else {
                return;
            };
            let ticks = living.fire_ticks + 1;
            players.apply(world, player, PlayerChange::SetFireTicks(ticks));
            if ticks == 0 {
                match combust(world.as_dyn(), target, bolt) {
                    Some(seconds) => players.apply(world, player, PlayerChange::Ignite { seconds }),
                    None => players.apply(world, player, PlayerChange::SetFireTicks(ticks - 1)),
                }
            }
            let hit = PlayerHit {
                source,
                amount: DAMAGE,
                knockback: HitKnockback::FromSource,
            };
            players.hurt(world, player, &hit);
        }
        EntityRef::Stored(id) => {
            let Some(entity) = world.context().entities.get_mut(id) else {
                return;
            };
            entity.base.remaining_fire_ticks += 1;
            if entity.base.remaining_fire_ticks == 0 {
                let seconds = combust(world.as_dyn(), target, bolt);
                let Some(entity) = world.context().entities.get_mut(id) else {
                    return;
                };
                match seconds {
                    Some(seconds) => {
                        let burning_time = match &entity.kind {
                            EntityKind::Mob(mob) => {
                                mob.living.attributes.value("minecraft:burning_time")
                            }
                            _ => 1.0,
                        };
                        #[allow(clippy::cast_possible_truncation, reason = "Java's floors")]
                        let ticks = (f64::from((seconds * 20.0).floor() as i32) * burning_time)
                            .floor() as i32;
                        if entity.base.remaining_fire_ticks < ticks {
                            entity.base.remaining_fire_ticks = ticks;
                        }
                    }
                    None => entity.base.remaining_fire_ticks -= 1,
                }
            }
            crate::world::explosion::hurt_stored(world, id, &source, DAMAGE);
        }
    }
}

#[cfg(test)]
mod tests;
