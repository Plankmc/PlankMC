//! Splash and lingering potions (M10b design B24, B25; PJ §1.8; X1 S11), and the potion
//! contents helpers the potion rules share ([`color`], [`all_effects`], ...).
//!
//! # The tick
//!
//! The throwable tick with gravity 0.05 (`throwable::flight`); a hit runs `onHit`
//! (`throwable::hit_target`: no entity damage) and then the splash, in Paper's order
//! (Paper's `AbstractThrownPotion.splash`; X1 S11):
//!
//! 1. Water (`affectEntitiesAround`, for potions in `#extinguishes_entities`,
//!    `#hurts_water_sensitive_entities` or `#rehydrates_axolotls`): the living entities in the
//!    potion's box inflated (4, 2, 4) that are burning (or water-sensitive: mobs, M11) and
//!    whose position is within 4 blocks are collected; then, for a block hit of a potion in
//!    `#douses_fire`, the fires are doused (Paper moved this out of `onHitBlock`): the block on
//!    the hit face, the hit block itself and the face block's four side neighbours (fire
//!    destroyed, candles put out, lit campfires doused with level event 1009); then each
//!    collected burning entity is extinguished (`entity.generic.extinguish_fire` at it, then
//!    its fire cleared).
//! 2. The potion (`onHitAsPotion`, which Paper always runs): a splash potion applies its
//!    effects to the living entities (players and mobs, no spectators, none dead) in the same box around the hit point, each
//!    by the squared distance `d²` between the potion's box and the entity's box inflated by
//!    the tick-count margin: below 16, `scale = 1 − √d² / 4`; instant effects apply with that
//!    scale ([`instant_effect`]), the others last `(int)(scale × duration ×
//!    potion_duration_scale + 0.5)` ticks and are skipped when that is 20 or less. A lingering
//!    potion prepares its cloud ([`crate::entity::cloud::spawn_from_potion`]); Paper makes none
//!    for a potion without effects.
//! 3. Level event 2007 and 1054 when the base potion has an instant effect, else 2002 and
//!    1053 (the sound event unless the potion is silent), data the potion colour ([`color`]),
//!    at the potion's block.
//! 4. The discard; then the cloud is added (Paper pairs it after the two level events, X1 S11).
//!
//! The block changes reach clients at the next broadcast (X1 S11: after the potion's removal).

use plank_items::ItemStack;
use plank_items::components::potion::{EffectDetails, PotionContents};
use plank_items::components::{ComponentType, ComponentValue};
use plank_types::{BlockPos, Vec3};

use super::hit::{self, MoveHit};
use super::motion::POTION_GRAVITY;
use super::throwable::{SPLASH_EVENT, SPLASH_SOUND_EVENT, flight, hit_target, level_event};
use super::{ProjectileKind, get, owner};
use crate::blocks::families::state::{get as property, in_static_tag, with_bool};
use crate::entity::events::EntityEvent;
use crate::entity::players::{PlayerChange, PlayerPort};
use crate::entity::potion_targets::{
    WaterCandidate, add_effect, extinguish_stored, indirect_magic, instant_effect, java_hash_order,
    rehydrate, targets_in, water_candidate_mobs,
};
use crate::entity::{EntityRef, RemovalReason, remove_entity};
use crate::interaction::clip::ColliderHit;
use crate::living::effects::MobEffectInstance;
use crate::living::effects::behaviour::is_instantaneous;
use crate::world::events::{SoundSource, WorldEvent};
use crate::world::flags::{UPDATE_LIMIT, UpdateFlags};
use crate::world::game_event::{GameEvent, GameEventContext, block_center};
use crate::world::{BlockWorld, Direction, relative};

/// `PotionContents.BASE_POTION_COLOR`: the colour of contents without a visible effect.
pub const BASE_POTION_COLOR: i32 = -13_083_194;
/// Level event 2007 (`PARTICLES_INSTANT_POTION_SPLASH`).
pub const INSTANT_SPLASH_EVENT: i32 = 2007;
/// Level event 1054 (`SOUND_INSTANT_POTION_SPLASH`).
pub const INSTANT_SPLASH_SOUND_EVENT: i32 = 1054;
/// Level event 1009 (`SOUND_EXTINGUISH_FIRE`): a campfire doused by water.
pub const DOUSE_EVENT: i32 = 1009;
/// The sound of a burning entity put out.
pub const EXTINGUISH_SOUND: &str = "minecraft:entity.generic.extinguish_fire";
/// The splash's reach: the squared distance below which an entity is affected.
pub const SPLASH_RANGE_SQR: f64 = 16.0;
/// A splashed effect lasting this many ticks or fewer is not applied (`endsWithin(20)`).
pub const MIN_SPLASH_DURATION: i32 = 20;

/// The potion tags of water's splash.
pub const DOUSES_FIRE: &str = "minecraft:douses_fire";
/// Potions that put out burning entities.
pub const EXTINGUISHES_ENTITIES: &str = "minecraft:extinguishes_entities";
/// Potions that hurt water-sensitive entities.
pub const HURTS_WATER_SENSITIVE_ENTITIES: &str = "minecraft:hurts_water_sensitive_entities";
/// Potions that rehydrate axolotls.
pub const REHYDRATES_AXOLOTLS: &str = "minecraft:rehydrates_axolotls";

/// One splash or lingering potion tick; see the module documentation.
pub fn tick(world: &mut dyn BlockWorld, players: &mut dyn PlayerPort, id: i32) {
    let Some(hit) = flight(world, players, id, POTION_GRAVITY) else {
        return;
    };
    if hit_target(world, players, id, &hit, false) {
        splash(world, players, id, &hit);
    }
}

// =============================================================================================
// Potion contents
// =============================================================================================

/// The `potion_contents` of `stack` (empty contents without the component).
pub fn contents_of(stack: &ItemStack) -> PotionContents {
    match stack.get(ComponentType::POTION_CONTENTS) {
        Some(ComponentValue::PotionContents(contents)) => (**contents).clone(),
        _ => PotionContents::default(),
    }
}

/// The `potion_duration_scale` of `stack` (1.0 without the component).
pub fn duration_scale_of(stack: &ItemStack) -> f32 {
    match stack.get(ComponentType::POTION_DURATION_SCALE) {
        Some(ComponentValue::Float(scale)) => *scale,
        _ => 1.0,
    }
}

/// The base potion's registry id.
fn base_id(contents: &PotionContents) -> Option<u16> {
    contents.potion.and_then(|p| u16::try_from(p.id()).ok())
}

/// `PotionContents.getAllEffects`: the base potion's effects, then the custom ones.
pub fn all_effects(contents: &PotionContents) -> Vec<MobEffectInstance> {
    let mut effects = Vec::new();
    if let Some(potion) = base_id(contents).and_then(plank_data::effects::potion) {
        for effect in potion.effects {
            effects.push(MobEffectInstance {
                ambient: effect.ambient,
                visible: effect.visible,
                show_icon: effect.show_icon,
                ..MobEffectInstance::new(
                    u32::from(effect.effect),
                    effect.duration,
                    i32::from(effect.amplifier),
                )
            });
        }
    }
    for custom in &contents.custom_effects {
        effects.push(instance_of(custom.effect.id(), &custom.details));
    }
    effects
}

/// A custom effect as a living effect instance.
fn instance_of(effect: u32, details: &EffectDetails) -> MobEffectInstance {
    MobEffectInstance {
        effect,
        duration: details.duration,
        amplifier: details.amplifier,
        ambient: details.ambient,
        visible: details.show_particles,
        show_icon: details.show_icon,
        // The copy constructor keeps only the details: no hidden chain.
        hidden: None,
    }
}

/// `PotionContents.hasEffects`: custom effects, or a base potion with effects.
pub fn has_effects(contents: &PotionContents) -> bool {
    !contents.custom_effects.is_empty()
        || base_id(contents)
            .and_then(plank_data::effects::potion)
            .is_some_and(|potion| !potion.effects.is_empty())
}

/// `Potion.hasInstantEffects` of the base potion (custom effects do not count).
pub fn has_instant_effects(contents: &PotionContents) -> bool {
    base_id(contents)
        .and_then(plank_data::effects::potion)
        .is_some_and(|potion| {
            potion
                .effects
                .iter()
                .any(|effect| is_instantaneous(u32::from(effect.effect)))
        })
}

/// `PotionContents.is(tag)`: a base potion in the `minecraft:potion` tag `tag`, with no custom
/// effects.
pub fn is_tagged(contents: &PotionContents, tag: &str) -> bool {
    contents.custom_effects.is_empty()
        && contents.potion.is_some_and(|potion| {
            plank_data::tags::registry_tag("minecraft:potion", tag)
                .is_some_and(|tag| tag.contains(potion.id()))
        })
}

/// `PotionContents.getColor`: the custom colour, else the visible effects' colours averaged
/// with the weight amplifier + 1 (integer division per channel, opaque), else
/// [`BASE_POTION_COLOR`]. The splash level events' data, the tipped arrows' and the clouds'
/// colour.
pub fn color(contents: &PotionContents) -> i32 {
    if let Some(color) = contents.custom_color {
        return color;
    }
    let (mut r, mut g, mut b, mut total) = (0_i32, 0_i32, 0_i32, 0_i32);
    for effect in all_effects(contents) {
        if !effect.visible {
            continue;
        }
        let Some(color) = u16::try_from(effect.effect)
            .ok()
            .and_then(plank_data::effects::mob_effect)
            .map(|e| e.color)
        else {
            continue;
        };
        let weight = effect.amplifier.wrapping_add(1);
        let channel = |shift: u32| i32::try_from((color >> shift) & 0xFF).unwrap_or(0);
        r += weight * channel(16);
        g += weight * channel(8);
        b += weight * channel(0);
        total += weight;
    }
    if total == 0 {
        return BASE_POTION_COLOR;
    }
    let argb = 0xFF00_0000_u32
        | ((r / total).cast_unsigned() & 0xFF) << 16
        | ((g / total).cast_unsigned() & 0xFF) << 8
        | ((b / total).cast_unsigned() & 0xFF);
    argb.cast_signed()
}

// =============================================================================================
// The splash
// =============================================================================================

/// What the splash reads about the potion before it leaves.
struct Splash {
    id: i32,
    owner: Option<EntityRef>,
    stack: ItemStack,
    lingering: bool,
    pos: Vec3,
    bounding_box: [f64; 6],
    block_pos: BlockPos,
    silent: bool,
    margin: f64,
}

/// `AbstractThrownPotion.onHit` after `Projectile.onHit` (Paper's `splash`; see the module
/// documentation).
fn splash(world: &mut dyn BlockWorld, players: &mut dyn PlayerPort, id: i32, hit: &MoveHit) {
    let Some(entity) = world.context_ref().entities.get(id) else {
        return;
    };
    let Some(projectile) = get(world.as_dyn(), id) else {
        return;
    };
    let (stack, lingering) = match &projectile.kind {
        ProjectileKind::SplashPotion(thrown) => (thrown.stack.clone(), false),
        ProjectileKind::LingeringPotion(thrown) => (thrown.stack.clone(), true),
        _ => return,
    };
    let splash = Splash {
        id,
        owner: owner(world.as_dyn(), &*players, id),
        stack,
        lingering,
        pos: entity.base.pos,
        bounding_box: entity.base.bounding_box(),
        block_pos: entity.base.block_pos(),
        silent: entity.base.silent,
        margin: hit::margin(entity.base.tick_count),
    };
    // `AbstractThrownPotion.onHit` calls `super.onHit` first: the landing post precedes
    // the potion's own effects.
    super::hurting::land_event(world, id, hit);
    let contents = contents_of(&splash.stack);
    affect_entities_around(world, players, &splash, &contents, hit);
    let cloud = if splash.lingering {
        lingering_cloud(world.as_dyn(), players, id, &splash, &contents, hit)
    } else {
        apply_splash(world, players, id, &splash, &contents);
        None
    };
    let (event, sound) = if has_instant_effects(&contents) {
        (INSTANT_SPLASH_EVENT, INSTANT_SPLASH_SOUND_EVENT)
    } else {
        (SPLASH_EVENT, SPLASH_SOUND_EVENT)
    };
    // Paper adds the cloud before the splash events and the potion's removal.
    if let Some((pos, owner)) = cloud {
        crate::entity::cloud::spawn_from_potion(world, pos, owner, &splash.stack);
    }
    level_event(world, event, splash.block_pos, color(&contents));
    if !splash.silent {
        level_event(world, sound, splash.block_pos, 0);
    }
    remove_entity(world, id, RemovalReason::Discarded);
}

/// `AABB.inflate(x, y, z)`.
fn inflate(b: &[f64; 6], x: f64, y: f64, z: f64) -> [f64; 6] {
    [b[0] - x, b[1] - y, b[2] - z, b[3] + x, b[4] + y, b[5] + z]
}

/// `AABB.distanceToSqr(AABB)`: the squared gap between two boxes (0 when they overlap).
pub fn box_distance_sqr(a: &[f64; 6], b: &[f64; 6]) -> f64 {
    let gap = |axis: usize| (a[axis] - b[axis + 3]).max(b[axis] - a[axis + 3]).max(0.0);
    (0..3).map(|axis| gap(axis) * gap(axis)).sum()
}

/// `affectEntitiesAround` with Paper's order (step 1 of the module documentation).
fn affect_entities_around(
    world: &mut dyn BlockWorld,
    players: &mut dyn PlayerPort,
    splash: &Splash,
    contents: &PotionContents,
    hit: &MoveHit,
) {
    let extinguishes = is_tagged(contents, EXTINGUISHES_ENTITIES);
    let hurts = is_tagged(contents, HURTS_WATER_SENSITIVE_ENTITIES);
    let rehydrates = is_tagged(contents, REHYDRATES_AXOLOTLS);
    // Paper collects the entities first: a map of the ones to hurt (copied into an unordered
    // set for the event, so no order of Paper's is known there), sets of the ones to put out
    // and to rehydrate, all hashed by UUID (see `potion_targets`).
    let mut to_hurt = Vec::new();
    let mut to_extinguish = Vec::new();
    let mut to_rehydrate = Vec::new();
    if extinguishes || hurts || rehydrates {
        let area = inflate(&splash.bounding_box, 4.0, 2.0, 4.0);
        let mut candidates = Vec::new();
        // Players are never water-sensitive: only the burning ones are candidates.
        for player in world.context_ref().entities.players_in(&area) {
            let Some(living) = players.living(player) else {
                continue;
            };
            if living.fire_ticks > 0 {
                candidates.push(WaterCandidate {
                    entity: EntityRef::Player(player),
                    uuid: living.uuid,
                    feet: living.feet,
                    on_fire: true,
                    alive: living.alive,
                    sensitive: false,
                    axolotl: false,
                    source: SoundSource::Players,
                });
            }
        }
        candidates.extend(water_candidate_mobs(&*world, &area));
        for candidate in candidates {
            let d = candidate.feet;
            let (dx, dy, dz) = (d.x - splash.pos.x, d.y - splash.pos.y, d.z - splash.pos.z);
            if rehydrates && candidate.axolotl {
                to_rehydrate.push((candidate.uuid, candidate));
            }
            if dx * dx + dy * dy + dz * dz < SPLASH_RANGE_SQR {
                if hurts && candidate.sensitive {
                    to_hurt.push((candidate.uuid, candidate));
                }
                if extinguishes && candidate.on_fire && candidate.alive {
                    to_extinguish.push((candidate.uuid, candidate));
                }
            }
        }
    }
    if let MoveHit::Block(block) = hit
        && is_tagged(contents, DOUSES_FIRE)
    {
        douse_fires(world, block, splash.owner, splash.id);
    }
    let potion = EntityRef::Stored(splash.id);
    for candidate in java_hash_order(to_hurt) {
        if let EntityRef::Stored(id) = candidate.entity {
            let source = indirect_magic(potion, splash.owner);
            crate::entity::physics::inside::hurt_stored_with_players(
                world, players, id, &source, 1.0,
            );
        }
    }
    for candidate in java_hash_order(to_extinguish) {
        match candidate.entity {
            EntityRef::Player(player) => {
                // `Entity.extinguishFire`: 26.4 plays at most once per 20 ticks.
                let on_cooldown = plank_data::game_data::current()
                    == plank_data::GameVersion::V26_4
                    && players.extinguish_cooldown(player) > 0;
                if !on_cooldown {
                    let random = &mut world.context().entity_random;
                    let first = random.next_float();
                    let second = random.next_float();
                    let pitch = 1.6 + (first - second) * 0.4;
                    if let Some(sound) = crate::blocks::sign::sound_id(EXTINGUISH_SOUND) {
                        world.context().events.entities.push(EntityEvent::Sound {
                            sound,
                            source: SoundSource::Players,
                            pos: candidate.feet,
                            volume: 0.7,
                            pitch,
                            except: None,
                        });
                    }
                }
                players.apply(world, player, PlayerChange::Extinguish);
            }
            EntityRef::Stored(_) => extinguish_stored(world, &candidate),
        }
    }
    for candidate in java_hash_order(to_rehydrate) {
        if let EntityRef::Stored(id) = candidate.entity {
            rehydrate(world, id);
        }
    }
}

/// The dousing of a water splash on a block (`douseFire` on the face block, the hit block and
/// the face block's four side neighbours, north, east, south, west).
fn douse_fires(
    world: &mut dyn BlockWorld,
    block: &ColliderHit,
    owner: Option<EntityRef>,
    potion: i32,
) {
    let face = block.hit.face;
    let effect = relative(block.hit.pos, face);
    douse_fire(world, effect, owner, potion);
    douse_fire(world, relative(effect, face.opposite()), owner, potion);
    for side in [
        Direction::North,
        Direction::East,
        Direction::South,
        Direction::West,
    ] {
        douse_fire(world, relative(effect, side), owner, potion);
    }
}

/// `douseFire(pos)`: fire destroyed by the potion (no particles for fire), a lit candle or candle cake put
/// out (flags 11, then `block.candle.extinguish`), a lit campfire doused (level event 1009,
/// then unlit with flags 3). The candle's `block_change` has no source; the campfire's is
/// blamed on `owner`, the thrower, and comes before its write.
fn douse_fire(world: &mut dyn BlockWorld, pos: BlockPos, owner: Option<EntityRef>, potion: i32) {
    let state = world.state(pos);
    let lit = property(state, "lit") == Some("true");
    if in_static_tag(state, "minecraft:fire") {
        crate::world::destroy_block(world, pos, false, Some(potion), UPDATE_LIMIT);
    } else if lit
        && (in_static_tag(state, "minecraft:candles")
            || in_static_tag(state, "minecraft:candle_cakes"))
    {
        crate::blocks::candle::extinguish(world, None, state, pos);
    } else if lit && in_static_tag(state, "minecraft:campfires") {
        world.context().events.push(WorldEvent::LevelEvent {
            event: DOUSE_EVENT,
            pos,
            data: 0,
            global: false,
            except: None,
        });
        let context = thrower_context(world.as_dyn(), owner);
        world.post_game_event(GameEvent::BLOCK_CHANGE, block_center(pos), &context);
        world.set_block_default(pos, with_bool(state, "lit", false), UpdateFlags::ALL);
    }
}

/// The context of an event the thrower caused: no source without one, and a player's
/// spectator and sneaking facts.
fn thrower_context(world: &dyn BlockWorld, owner: Option<EntityRef>) -> GameEventContext {
    let mut context = owner.map_or_else(GameEventContext::default, GameEventContext::of);
    if let Some(EntityRef::Player(id)) = owner
        && let Some(player) = world.players().iter().find(|p| p.entity_id == id)
    {
        context.source_flags.spectator = player.spectator;
        context.source_flags.stepping_carefully = player.sneaking;
    }
    context
}

/// `ThrownSplashPotion.onHitAsPotion` (step 2 of the module documentation).
fn apply_splash(
    world: &mut dyn BlockWorld,
    players: &mut dyn PlayerPort,
    id: i32,
    splash: &Splash,
    contents: &PotionContents,
) {
    let effects = all_effects(contents);
    let duration_scale = f64::from(duration_scale_of(&splash.stack));
    let area = inflate(&splash.bounding_box, 4.0, 2.0, 4.0);
    let margin = splash.margin;
    // Every living entity in reach, by its UUID's `HashMap` order (Paper keeps them in one).
    let mut reached = Vec::new();
    for target in targets_in(&*world, &*players, &area) {
        let target_box = inflate(&target.bounding_box, margin, margin, margin);
        let d = box_distance_sqr(&splash.bounding_box, &target_box);
        if d < SPLASH_RANGE_SQR {
            reached.push((target.uuid, (target, 1.0 - d.sqrt() / 4.0)));
        }
    }
    let reached = java_hash_order(reached);
    if reached.is_empty() {
        return;
    }
    let owner = owner(world.as_dyn(), players, id);
    let effect_source = owner.unwrap_or(EntityRef::Stored(id));
    for (target, scale) in reached {
        for effect in &effects {
            if is_instantaneous(effect.effect) {
                instant_effect(
                    world,
                    players,
                    &target,
                    effect.effect,
                    effect.amplifier,
                    scale,
                    EntityRef::Stored(id),
                    owner,
                );
            } else {
                let duration = splash_duration(effect.duration, scale, duration_scale);
                let applied = MobEffectInstance {
                    ambient: effect.ambient,
                    visible: effect.visible,
                    show_icon: effect.visible,
                    ..MobEffectInstance::new(effect.effect, duration, effect.amplifier)
                };
                if !ends_within(&applied, MIN_SPLASH_DURATION) {
                    add_effect(world, players, &target, applied, effect_source);
                }
            }
        }
    }
}

/// A splashed effect's duration: `(int)(scale × duration × duration_scale + 0.5)`, infinite and
/// zero durations kept (`mapDuration`).
#[allow(
    clippy::cast_possible_truncation,
    reason = "Java's saturating (int) cast of a double"
)]
pub fn splash_duration(duration: i32, scale: f64, duration_scale: f64) -> i32 {
    if duration == crate::living::effects::INFINITE_DURATION || duration == 0 {
        return duration;
    }
    (scale * f64::from(duration) * duration_scale + 0.5) as i32
}

/// `MobEffectInstance.endsWithin(ticks)`: not infinite and at most `ticks` left.
fn ends_within(effect: &MobEffectInstance, ticks: i32) -> bool {
    effect.duration != crate::living::effects::INFINITE_DURATION && effect.duration <= ticks
}

/// `ThrownLingeringPotion.onHitAsPotion`'s cloud, to add after the potion's removal: where (the
/// hit entity's position, or the potion's) and its owner (a living owner: a player); `None`
/// for a potion without effects (Paper).
fn lingering_cloud(
    world: &dyn BlockWorld,
    players: &dyn PlayerPort,
    id: i32,
    splash: &Splash,
    contents: &PotionContents,
    hit: &MoveHit,
) -> Option<(Vec3, Option<u128>)> {
    if !has_effects(contents) {
        return None;
    }
    let pos = match hit {
        MoveHit::Entity(entity_hit) => match entity_hit.entity {
            EntityRef::Player(player) => players.living(player).map(|l| l.feet),
            EntityRef::Stored(record) => {
                world.context_ref().entities.get(record).map(|e| e.base.pos)
            }
        },
        MoveHit::Block(_) => None,
    }
    .unwrap_or(splash.pos);
    let owner = match owner(world, players, id) {
        Some(EntityRef::Player(player)) => players.living(player).map(|l| l.uuid),
        _ => None,
    };
    Some((pos, owner))
}
