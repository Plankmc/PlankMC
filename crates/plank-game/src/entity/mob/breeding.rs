//! The generic breeding core (M11a design D2, GL, M2.10): age and age-up, forced age, the
//! age lock, love, mating, the child spawn and feeding, with design D8's particle draws.
//!
//! Every ageable mob of M11a is an `Animal`, so the `AgeableMob` and `Animal` parts run
//! together for any mob with [`super::state::AgeableState`].
//!
//! Hooks (ADR 0022): `entity.enter_love_mode` in [`set_in_love`], `entity.breed` (then the
//! `Bred` post-event once the child is added) in [`spawn_child`], `player.toggle_age_lock`
//! in [`interact`].
//!
//! The player's item is not consumed here: the player port has no change for it. The caller
//! of [`interact`] consumes one item of `hand` (`usePlayerItem`: creative keeps it, and the
//! `use_remainder` replaces it) when the result consumes the action. Statistics and
//! advancements of the love cause are the application's.

use plank_types::Vec3;

use super::{Mob, MobCtx, scale_of, scaled_dimensions};
use crate::entity::ai::AiCx;
use crate::entity::{Entity, EntityKind, EntityRef};
use crate::hooks::{
    Decision, EnterLoveMode, EntityBreed, Observed, PlayerRef, SpawnReason, ToggleAgeLock,
};
use crate::interaction::place_context::Hand;
use crate::interaction::use_on::{InteractionResult, SwingSource};
use crate::living::damage::{DamageSource, HurtOutcome};
use crate::world::BlockWorld;
use crate::world::events::{SoundSource, WorldEvent};

/// `AgeableMob.BABY_START_AGE`.
pub const BABY_START_AGE: i32 = -24000;
/// `Animal.PARENT_AGE_AFTER_BREEDING`.
pub const PARENT_AGE: i32 = 6000;
/// `Animal.setInLove`'s love ticks.
pub const LOVE_TICKS: i32 = 600;
/// `AgeableMob.FORCED_AGE_PARTICLE_TICKS`.
const FORCED_AGE_PARTICLE_TICKS: i32 = 40;
/// `AgeableMob.AGE_LOCK_COOLDOWN_TICKS`.
pub const AGE_LOCK_COOLDOWN: i32 = 40;
/// Entity event 18 (`IN_LOVE_HEARTS`).
const IN_LOVE_HEARTS: i8 = 18;

/// What a kind's `getBreedOffspring` makes.
#[derive(Debug)]
pub enum BreedOffspring {
    /// The core's generic child: the parent's type, the generic variant copy.
    Generic,
    /// A child the kind created and set up (another species for a mule, a horse's
    /// genetics), boxed to keep the enum small.
    Child(Box<Entity>),
    /// No child: the kind's `on_bred` spawns what the breeding makes instead (an egg,
    /// tadpoles).
    None,
}

/// `getAge()`: 0 for a mob without an age.
pub fn age(mob: &Mob) -> i32 {
    mob.mob.ageable.map_or(0, |ageable| ageable.age)
}

/// `isInLove()`.
pub fn is_in_love(mob: &Mob) -> bool {
    mob.mob.ageable.is_some_and(|ageable| ageable.in_love > 0)
}

/// `canFallInLove`: not in love (the armadillo's "not scared" is its own).
pub fn can_fall_in_love(mob: &Mob) -> bool {
    mob.mob.ageable.is_some_and(|ageable| ageable.in_love <= 0)
}

/// `canAgeUp`: a baby whose age is not locked and whose species may age (the skeleton horse
/// and the zombie horse never do).
pub fn can_age_up(mob: &Mob) -> bool {
    mob.mob
        .ageable
        .is_some_and(|ageable| ageable.age < 0 && !ageable.age_locked)
        && super::kinds::can_age_up(mob)
}

/// `canMate(partner)`: another animal of the same breed class (the exact same type, except
/// the horse family: a horse and a donkey accept each other, a mule or an undead horse never
/// mates), both in love.
pub fn can_mate(cx: &MobCtx<'_>, partner_id: i32) -> bool {
    if partner_id == cx.id {
        return false;
    }
    let Some(partner_entity) = cx.world.context_ref().entities.get(partner_id) else {
        return false;
    };
    let EntityKind::Mob(partner_mob) = &partner_entity.kind else {
        return false;
    };
    // The breed must match before either side's love counts; the kind's own
    // conditions (the sniffer's states, say) have the last word.
    if !super::kinds::breed_class_matches(&cx.mob().species, &partner_mob.species) {
        return false;
    }
    if !is_in_love(cx.mob()) {
        return false;
    }
    if !is_in_love(partner_mob) {
        return false;
    }
    super::kinds::can_mate(cx, partner_id)
}

/// `setAge(age)` on a mob record: crossing 0 either way flips the baby flag and refreshes
/// the box (`ageBoundaryReached`; mobs never ride in M11a). Returns whether the baby
/// boundary was crossed.
pub fn set_age_of(entity: &mut Entity, age: i32) -> bool {
    let type_id = entity.base.type_id;
    let EntityKind::Mob(mob) = &mut entity.kind else {
        return false;
    };
    let Some(ageable) = mob.mob.ageable.as_mut() else {
        return false;
    };
    let old = ageable.age;
    ageable.age = age;
    if (old < 0) == (age < 0) {
        return false;
    }
    let (width, height, _) = scaled_dimensions(type_id, &mob.species, age < 0, scale_of(mob));
    entity.base.width = width;
    entity.base.height = height;
    // M11c1 HG: the hoglin's `ageBoundaryReached` (its attack damage).
    super::kinds::hoglin::age_boundary_reached(mob);
    // M11d GT: the goat's `ageBoundaryReached` (its attack damage).
    super::kinds::goat::age_boundary_reached(mob);
    // M11c1 CU: the sulfur cube grows to size 2 when it comes of age.
    let grew = super::kinds::sulfur_cube::age_boundary_reached(entity, age);
    if !grew {
        super::spawn::sync_data(entity);
    }
    true
}

/// [`set_age_of`] on the stored mob `id`, running the gift-loot boundary drops (the
/// turtle's scute) of a crossing.
pub(crate) fn set_age(world: &mut dyn BlockWorld, id: i32, age: i32) {
    let size = cube_size(world, id);
    let crossed = world
        .context()
        .entities
        .get_mut(id)
        .is_some_and(|entity| set_age_of(entity, age));
    if size != cube_size(world, id) {
        crate::entity::physics::fluid::splash_after_resize(world, id);
    }
    if crossed {
        super::kinds::turtle::age_boundary_reached(world, id);
    }
}

/// The size of the stored cube `id`; `None` for another mob.
fn cube_size(world: &dyn BlockWorld, id: i32) -> Option<i32> {
    let entity = world.context_ref().entities.get(id)?;
    super::kinds::slime::size_in(entity)
}

/// The ageable fields of the stored mob `id`, mutable.
fn ageable_mut(world: &mut dyn BlockWorld, id: i32) -> Option<&mut super::state::AgeableState> {
    match world.context().entities.get_mut(id).map(|e| &mut e.kind) {
        Some(EntityKind::Mob(mob)) => mob.mob.ageable.as_mut(),
        _ => None,
    }
}

/// `ageUp(seconds, forced)`: the age grows by `seconds × 20` up to 0; a forced age-up
/// remembers the gain in `forcedAge` and starts the 40-tick particle timer; reaching 0 sets
/// the age to the forced age.
pub fn age_up(cx: &mut MobCtx<'_>, grow_seconds: i32, forced_growth: bool) {
    let starting_age = age(cx.mob());
    // The ceiling comes first: growth never carries a baby past adulthood, and only
    // the growth that fits under it is what a forced age-up remembers.
    let capped_age = (starting_age + grow_seconds * 20).min(0);
    let fitting_growth = capped_age - starting_age;
    set_age(cx.world, cx.id, capped_age);
    // Only a forced growth-up is remembered, and only a stopped timer restarts.
    if forced_growth && let Some(ageable) = ageable_mut(cx.world, cx.id) {
        ageable.forced_age += fitting_growth;
        if ageable.forced_age_timer == 0 {
            ageable.forced_age_timer = FORCED_AGE_PARTICLE_TICKS;
        }
    }
    // Reaching adulthood hands the age over to the remembered forced age, read now
    // that the accumulation above has landed.
    if age(cx.mob()) == 0 {
        let remembered_age = cx.mob().mob.ageable.map_or(0, |ageable| ageable.forced_age);
        set_age(cx.world, cx.id, remembered_age);
    }
}

/// `getSpeedUpSecondsWhenFeeding(ticksUntilAdult)`: a tenth of the remaining whole seconds.
pub fn speed_up_seconds_when_feeding(ticks_until_adult: i32) -> i32 {
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_precision_loss,
        reason = "vanilla's float math and (int) cast"
    )]
    let seconds = ((ticks_until_adult / 20) as f32 * 0.1) as i32;
    seconds
}

/// The age step of `AgeableMob.aiStep` (and Paper's inactive tick, design D12): an alive
/// baby that can age up gets one tick older, an adult on breeding cooldown one tick closer
/// to 0.
pub fn age_step(cx: &mut MobCtx<'_>) {
    if !cx.is_alive() {
        return;
    }
    let mob = cx.mob();
    if mob.mob.ageable.is_none() {
        return;
    }
    let current = age(mob);
    if can_age_up(mob) {
        set_age(cx.world, cx.id, current + 1);
    } else if current > 0 {
        set_age(cx.world, cx.id, current - 1);
    }
}

/// `getRandomX(1)`, `getRandomY(..)` and `getRandomZ(1)` of a particle: three `E` doubles.
fn particle_position_draws(cx: &mut MobCtx<'_>) {
    let random = cx.e();
    random.next_double();
    random.next_double();
    random.next_double();
}

/// The breeding part of `Mob.aiStep` (`AgeableMob.aiStep`, `Animal.aiStep`), after the rest
/// of `aiStep`: the forced-age particles (three `E` doubles every 4 ticks while the timer
/// runs), the age step, the age-lock particles (three doubles every 2 ticks while the
/// cooldown runs); then love is lost at any age but 0 and counts down, with the heart draws
/// (three gaussians, three doubles) every 10 ticks. Plank sends none of these particles.
pub fn ai_step(cx: &mut MobCtx<'_>) {
    let Some(ageable) = cx.mob().mob.ageable else {
        return;
    };
    if ageable.forced_age_timer > 0 {
        if ageable.forced_age_timer % 4 == 0 {
            particle_position_draws(cx);
        }
        if let Some(ageable) = ageable_mut(cx.world, cx.id) {
            ageable.forced_age_timer -= 1;
        }
    }
    age_step(cx);
    let cooldown = cx
        .mob()
        .mob
        .ageable
        .map_or(0, |ageable| ageable.age_lock_cooldown);
    if cooldown > 0 {
        if cooldown % 2 == 0 {
            particle_position_draws(cx);
        }
        if let Some(ageable) = ageable_mut(cx.world, cx.id) {
            ageable.age_lock_cooldown -= 1;
        }
    }
    let Some(ageable) = ageable_mut(cx.world, cx.id) else {
        return;
    };
    if ageable.age != 0 {
        ageable.in_love = 0;
    }
    if ageable.in_love > 0 {
        ageable.in_love -= 1;
        if ageable.in_love % 10 == 0 {
            let random = cx.e();
            random.next_gaussian();
            random.next_gaussian();
            random.next_gaussian();
            particle_position_draws(cx);
        }
    }
}

/// `Animal.customServerAiStep`: a mob that is not an adult falls out of love.
pub fn custom_server_ai_step(cx: &mut AiCx<'_, '_>) {
    let id = cx.mob.id;
    if let Some(ageable) = ageable_mut(cx.mob.world, id)
        && ageable.age != 0
    {
        ageable.in_love = 0;
    }
}

/// `Animal.actuallyHurt`'s love reset: Paper resets love only when the damage went through.
pub fn on_hurt(cx: &mut MobCtx<'_>, _source: &DamageSource, outcome: &HurtOutcome) {
    if outcome.hurt
        && let Some(ageable) = ageable_mut(cx.world, cx.id)
    {
        ageable.in_love = 0;
    }
}

/// The UUID of the player `id` (through the port).
fn player_uuid(cx: &MobCtx<'_>, id: i32) -> Option<u128> {
    cx.players.living(id).map(|living| living.uuid)
}

/// The entity id of the player in this level with `uuid` (`getLoveCause`).
fn player_with_uuid(cx: &MobCtx<'_>, uuid: u128) -> Option<i32> {
    cx.world
        .players()
        .iter()
        .map(|player| player.entity_id)
        .find(|id| player_uuid(cx, *id) == Some(uuid))
}

/// `Animal.mobInteract` then `AgeableMob.mobInteract`: food makes an adult (age 0) that can
/// fall in love fall in love (`SUCCESS_SERVER`) or a baby that can age up grow by a tenth of
/// its remaining time (`SUCCESS`); a golden dandelion on a baby (not of
/// `#minecraft:cannot_be_age_locked`, cooldown over) toggles the age lock after Paper's
/// `player.toggle_age_lock` hook. See the module documentation for the item.
pub fn interact(cx: &mut MobCtx<'_>, player_id: i32, hand: Hand) -> InteractionResult {
    let Some(player_facts) = cx
        .world
        .players()
        .iter()
        .find(|facts| facts.entity_id == player_id)
        .copied()
    else {
        return InteractionResult::Pass;
    };
    if cx.mob().mob.ageable.is_none() {
        return InteractionResult::Pass;
    }
    let held_item = player_facts.hands[match hand {
        Hand::Main => 0,
        Hand::Off => 1,
    }];
    let current_age = age(cx.mob());
    if super::kinds::is_food_for_mob(cx.mob(), cx.type_id(), held_item)
        && let Some(outcome) = feeding_outcome(cx, player_id, current_age)
    {
        return outcome;
    }
    if can_use_golden_dandelion(cx, held_item) {
        return toggle_age_lock(cx, player_id);
    }
    InteractionResult::Pass
}

/// Whether feeding the held food makes this mob fall in love or grow (the love case
/// first), with the eating sound played either way.
fn feeding_outcome(
    cx: &mut MobCtx<'_>,
    player_id: i32,
    current_age: i32,
) -> Option<InteractionResult> {
    if current_age == 0 && super::kinds::can_fall_in_love(cx.mob()) {
        cx.use_player_item();
        set_in_love(cx, Some(player_id));
        super::kinds::play_eating_sound(cx);
        return Some(InteractionResult::Success(SwingSource::Server));
    }
    if can_age_up(cx.mob()) {
        cx.use_player_item();
        age_up(cx, speed_up_seconds_when_feeding(-current_age), true);
        super::kinds::play_eating_sound(cx);
        return Some(InteractionResult::Success(SwingSource::Client));
    }
    None
}

/// `AgeableMob.canUseGoldenDandelion`.
fn can_use_golden_dandelion(cx: &MobCtx<'_>, item: plank_items::ItemId) -> bool {
    let Some(ageable) = cx.mob().mob.ageable else {
        return false;
    };
    let dandelion = plank_items::ItemId::from_name("minecraft:golden_dandelion");
    dandelion == Some(item)
        && ageable.age < 0
        && ageable.age_lock_cooldown == 0
        && !entity_type_tagged(cx.type_id(), "minecraft:cannot_be_age_locked")
}

/// Whether the entity type `type_id` is in the entity type tag `tag`.
fn entity_type_tagged(type_id: i32, tag: &str) -> bool {
    let (Some(tag), Ok(id)) = (
        plank_data::tags::registry_tag("minecraft:entity_type", tag),
        u32::try_from(type_id),
    ) else {
        return false;
    };
    tag.contains(id)
}

/// The age lock toggle: the hook (a cancel still answers `SUCCESS`), then the lock flipped,
/// the age back to the baby start, the 40-tick cooldown, persistence when locked, and the
/// golden dandelion sound.
fn toggle_age_lock(cx: &mut MobCtx<'_>, player: i32) -> InteractionResult {
    let locked = cx
        .mob()
        .mob
        .ageable
        .is_some_and(|ageable| ageable.age_locked);
    let event = ToggleAgeLock {
        player: PlayerRef {
            entity_id: player,
            uuid: player_uuid(cx, player).unwrap_or(0),
        },
        entity: cx.id,
        lock: !locked,
    };
    let hooks = cx.hooks();
    let scope = cx.world.context_ref().hook_scope();
    if matches!(
        hooks.ask(|hooks| hooks.toggle_age_lock(scope, &event)),
        Decision::Cancel
    ) {
        return InteractionResult::Success(SwingSource::Client);
    }
    if let Some(ageable) = ageable_mut(cx.world, cx.id) {
        ageable.age_locked = !locked;
    }
    cx.consume_held();
    set_age(cx.world, cx.id, BABY_START_AGE);
    if let Some(ageable) = ageable_mut(cx.world, cx.id) {
        ageable.age_lock_cooldown = AGE_LOCK_COOLDOWN;
    }
    if let Some(entity) = cx.world.context().entities.get_mut(cx.id) {
        if !locked && let EntityKind::Mob(mob) = &mut entity.kind {
            mob.mob.persistence_required = true;
        }
        super::spawn::sync_data(entity);
    }
    let name = if locked {
        "minecraft:item.golden_dandelion.unuse"
    } else {
        "minecraft:item.golden_dandelion.use"
    };
    // 26.4 skips the sound for a silent mob; 26.3 always plays it.
    let silent =
        cx.base().silent && plank_data::game_data::current() == plank_data::GameVersion::V26_4;
    if let Some(sound) = crate::combat::attack::sound_id(name)
        && !silent
    {
        let pos = cx.base().block_pos();
        cx.world.context().events.push(WorldEvent::Sound {
            sound,
            source: SoundSource::Players,
            pos: [
                f64::from(pos.x) + 0.5,
                f64::from(pos.y) + 0.5,
                f64::from(pos.z) + 0.5,
            ],
            volume: 1.0,
            pitch: 1.0,
            except: None,
        });
    }
    InteractionResult::Success(SwingSource::Client)
}

/// `setInLove(player)` with Paper's `entity.enter_love_mode` hook (a cancel leaves it out of
/// love; a change sets the love ticks): love for 600 ticks, the player remembered as the love
/// cause, entity event 18.
pub fn set_in_love(cx: &mut MobCtx<'_>, player: Option<i32>) {
    let event = EnterLoveMode {
        entity: cx.id,
        cause: player.map(EntityRef::Player),
        ticks: LOVE_TICKS,
    };
    let hooks = cx.hooks();
    let scope = cx.world.context_ref().hook_scope();
    let ticks = match hooks.ask(|hooks| hooks.enter_love_mode(scope, &event)) {
        Decision::Allow => LOVE_TICKS,
        Decision::Cancel => return,
        Decision::Modify(ticks) => ticks,
    };
    let uuid = player.and_then(|id| player_uuid(cx, id));
    if let Some(ageable) = ageable_mut(cx.world, cx.id) {
        ageable.in_love = ticks;
        if let Some(uuid) = uuid {
            ageable.love_cause = Some(uuid);
        }
    }
    cx.entity_event(IN_LOVE_HEARTS);
}

/// `spawnChildFromBreeding(partner)` as Paper has it: the child made (`getBreedOffspring`:
/// the constructor's draws, then a cow's or chicken's variant from either parent by
/// `E.nextBoolean()`), a baby at this parent with rotation 0; the experience
/// `E.nextInt(7) + 1`; the `entity.breed` hook (a cancel resets both loves, no child); then
/// both parents at age 6000 out of love, entity event 18, the orb when `mob_drops` and the
/// experience is positive, and the child added (`BREEDING`, the `entity.spawn` hook) with the
/// `Bred` post-event. The child's id, `None` when nothing was added.
pub fn spawn_child(cx: &mut MobCtx<'_>, partner: i32) -> Option<i32> {
    spawn_child_with(cx, partner, super::kinds::get_breed_offspring)
}

/// [`spawn_child`] with the offspring source given: the kind hook in the game, a test's
/// own `BreedOffspring` in the breeding tests.
#[allow(clippy::too_many_lines)] // the child, the event, the rewards and the stats
pub fn spawn_child_with(
    cx: &mut MobCtx<'_>,
    partner: i32,
    offspring: impl FnOnce(&mut MobCtx<'_>, i32) -> BreedOffspring,
) -> Option<i32> {
    let type_id = cx.type_id();
    let pos = cx.base().pos;
    let mut child = match offspring(cx, partner) {
        BreedOffspring::Generic => {
            let mut child = super::spawn::create(cx.world, type_id, pos);
            copy_variant(cx, partner, &mut child);
            Some(child)
        }
        BreedOffspring::Child(child) => Some(*child),
        BreedOffspring::None => None,
    };
    if let Some(child) = &mut child {
        set_age_of(child, BABY_START_AGE);
        super::kinds::hoglin::breed_offspring(child);
        child.base.pos = pos;
        child.base.old_pos = pos;
        child.base.yaw = 0.0;
        child.base.pitch = 0.0;
        child.base.old_yaw = 0.0;
        child.base.old_pitch = 0.0;
        // Paper's `snapTo` also sets the head rotation (vanilla keeps the constructor's).
        if let EntityKind::Mob(mob) = &mut child.kind {
            mob.mob.body.head_yaw = 0.0;
        }
    }
    let child_id = child.as_ref().map(|child| child.base.id);
    let partner_cause = match cx
        .world
        .context_ref()
        .entities
        .get(partner)
        .map(|e| &e.kind)
    {
        Some(EntityKind::Mob(other)) => other.mob.ageable.and_then(|ageable| ageable.love_cause),
        _ => None,
    };
    let own_cause = cx.mob().mob.ageable.and_then(|ageable| ageable.love_cause);
    let breeder = own_cause
        .and_then(|uuid| player_with_uuid(cx, uuid))
        .or_else(|| partner_cause.and_then(|uuid| player_with_uuid(cx, uuid)))
        .map(EntityRef::Player);
    let experience = cx.e().next_int(7) + 1;
    // Paper's `EntityFertilizeEggEvent` for the egg layers (the turtle's breed goal,
    // the frog, the sniffer), asked before any bookkeeping: a cancel resets both
    // loves (the factory does) and stops the breeding — no ageing, no orb, no
    // statistic, no egg. The experience draw above already happened, as the
    // factory draws it before calling the event.
    let fertilizes_egg = child_id.is_none()
        && matches!(
            cx.mob().species,
            super::species::Species::Turtle(_)
                | super::species::Species::Frog(_)
                | super::species::Species::Sniffer(_)
        );
    if fertilizes_egg {
        let event = crate::hooks::EntityFertilizeEgg {
            mother: cx.id,
            father: partner,
        };
        let hooks = cx.hooks();
        let scope = cx.world.context_ref().hook_scope();
        if matches!(
            hooks.ask(|hooks| hooks.entity_fertilize_egg(scope, &event)),
            Decision::Cancel
        ) {
            for id in [cx.id, partner] {
                if let Some(ageable) = ageable_mut(cx.world, id) {
                    ageable.in_love = 0;
                }
            }
            return None;
        }
    }
    let event = EntityBreed {
        mother: cx.id,
        father: partner,
        child: child_id.unwrap_or(0),
        breeder,
        experience,
    };
    let hooks = cx.hooks();
    let scope = cx.world.context_ref().hook_scope();
    let experience = if child_id.is_some() {
        match hooks.ask(|hooks| hooks.entity_breed(scope, &event)) {
            Decision::Allow => experience,
            Decision::Cancel => {
                for id in [cx.id, partner] {
                    if let Some(ageable) = ageable_mut(cx.world, id) {
                        ageable.in_love = 0;
                    }
                }
                return None;
            }
            Decision::Modify(experience) => experience,
        }
    } else {
        // The event names a child; a kind with no child (an egg) fires no event here.
        experience
    };
    for id in [cx.id, partner] {
        set_age(cx.world, id, PARENT_AGE);
        if let Some(ageable) = ageable_mut(cx.world, id) {
            ageable.in_love = 0;
        }
    }
    // The turtle's breed goal sends no heart event; the shared finalize does.
    if !matches!(cx.mob().species, super::species::Species::Turtle(_)) {
        cx.entity_event(IN_LOVE_HEARTS);
    }
    if experience > 0 && cx.rules().mob_drops {
        spawn_orb(cx.world, pos, experience);
    }
    let mother = cx.id;
    let id = if let Some(child) = child {
        // Paper's `finalizeSpawnChildFromBreeding` awards the statistic and fires
        // the trigger before the child is added: a refused spawn (a cancelled
        // `entity.spawn`) still leaves both, with the parents aged and the orb
        // already spawned above.
        if let Some(EntityRef::Player(breeder)) = breeder {
            let child_type =
                crate::entity::types::type_name(child.base.type_id).unwrap_or("minecraft:unknown");
            let partner_type = cx
                .world
                .context_ref()
                .entities
                .get(partner)
                .map(|entity| entity.base.type_id)
                .and_then(crate::entity::types::type_name)
                .unwrap_or("minecraft:unknown");
            let parent_type =
                crate::entity::types::type_name(type_id).unwrap_or("minecraft:unknown");
            let world = &mut *cx.world;
            world
                .context()
                .award
                .award_stat(breeder, crate::stat::custom::ANIMALS_BRED, 1);
            world.context().award.bred_animals(
                breeder,
                Some(child_type),
                parent_type,
                partner_type,
            );
        }
        super::spawn::add_mob(cx.world, child, SpawnReason::Breeding)?
    } else {
        // `finalizeSpawnChildFromBreeding` with no offspring (the turtle's egg, the
        // frog's pregnancy, the sniffer's egg): the breeder still gets the statistic
        // and the trigger, with no child.
        if let Some(EntityRef::Player(breeder)) = breeder {
            let parent_type =
                crate::entity::types::type_name(type_id).unwrap_or("minecraft:unknown");
            let partner_type = cx
                .world
                .context_ref()
                .entities
                .get(partner)
                .map(|entity| entity.base.type_id)
                .and_then(crate::entity::types::type_name)
                .unwrap_or("minecraft:unknown");
            let world = &mut *cx.world;
            world
                .context()
                .award
                .award_stat(breeder, crate::stat::custom::ANIMALS_BRED, 1);
            world
                .context()
                .award
                .bred_animals(breeder, None, parent_type, partner_type);
        }
        super::kinds::on_bred(cx, partner, None);
        return None;
    };
    cx.world.context().observe(|| Observed::Bred {
        mother,
        father: partner,
        child: id,
        breeder,
    });
    super::kinds::on_bred(cx, partner, Some(id));
    Some(id)
}

/// `getBreedOffspring`'s variant: a cow, chicken or pig child takes this parent's variant
/// when `E.nextBoolean()`, else the partner's; a lamb takes the parents' mixed colour
/// ([`super::kinds::sheep::mixed_color`]: a crafted mix, else `L.nextBoolean()`).
fn copy_variant(cx: &mut MobCtx<'_>, partner: i32, child: &mut Entity) {
    use super::species::Species;
    if let Species::Sheep(own) = &cx.mob().species {
        let own = own.color;
        let theirs = match cx
            .world
            .context_ref()
            .entities
            .get(partner)
            .map(|e| &e.kind)
        {
            Some(EntityKind::Mob(other)) => match &other.species {
                Species::Sheep(data) => Some(data.color),
                _ => None,
            },
            _ => None,
        };
        let Some(theirs) = theirs else {
            return;
        };
        let color = super::kinds::sheep::mixed_color(own, theirs, cx.l());
        if let EntityKind::Mob(mob) = &mut child.kind
            && let Species::Sheep(data) = &mut mob.species
        {
            data.color = color;
        }
        super::spawn::sync_data(child);
        return;
    }
    let own = match &cx.mob().species {
        Species::Cow(data) => Some(data.variant),
        Species::Chicken(data) => Some(data.variant),
        Species::Pig(data) => Some(data.variant),
        _ => None,
    };
    let Some(own) = own else {
        return;
    };
    let theirs = match cx
        .world
        .context_ref()
        .entities
        .get(partner)
        .map(|e| &e.kind)
    {
        Some(EntityKind::Mob(other)) => match &other.species {
            Species::Cow(data) => Some(data.variant),
            Species::Chicken(data) => Some(data.variant),
            Species::Pig(data) => Some(data.variant),
            _ => None,
        },
        _ => None,
    };
    let Some(theirs) = theirs else {
        return;
    };
    let variant = if cx.e().next_boolean() { own } else { theirs };
    if let EntityKind::Mob(mob) = &mut child.kind {
        match &mut mob.species {
            Species::Cow(data) => data.variant = variant,
            Species::Chicken(data) => data.variant = variant,
            Species::Pig(data) => data.variant = variant,
            _ => {}
        }
    }
}

/// Paper's `new ExperienceOrb(level, pos, Vec3.ZERO, value, BREED, ...)` added at once: the
/// UUID, the yaw (`E.nextFloat() × 360`) and the random motion (three `E` doubles), no merge
/// with nearby orbs. Nothing in an unloaded chunk.
fn spawn_orb(world: &mut dyn BlockWorld, pos: Vec3, value: i32) {
    if !world.is_loaded(crate::entity::ai::goal::target::block_of(pos)) {
        return;
    }
    let context = world.context();
    let id = context.entity_ids.next();
    let random = &mut context.entity_random;
    let uuid = crate::util::uuid::insecure_uuid(random);
    let yaw = random.next_float() * 360.0;
    let x = (random.next_double() * 0.2 - 0.1) * 2.0;
    let y = random.next_double() * 0.2 * 2.0;
    let z = (random.next_double() * 0.2 - 0.1) * 2.0;
    let orb = crate::entity::orb::new_entity(id, uuid, pos, value, Vec3::new(x, y, z), yaw);
    crate::entity::add_fresh_entity(world, orb);
}

#[cfg(test)]
#[path = "breeding_tests.rs"]
mod tests;
