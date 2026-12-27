//! Mob death (M11a design D7, LT): Paper's death order with the `entity.death` hook, and
//! `tickDeath`.
//!
//! [`die`] runs Paper's `LivingEntity.die` for a stored mob (research M2.6), in this order:
//!
//! 1. the drops are captured, not spawned: a charged creeper killer's head (Paper's
//!    `killedEntityPreEvent`, M11c1 LT), the loot table's, then the equipment's
//!    (`super::drops::capture_death_drops`; their draws happen here);
//! 2. the experience draws (`super::drops::experience`, 0 when none is awarded);
//! 3. the death sound's pitch (`getVoicePitch`, two `nextFloat` of the entity random, drawn
//!    even when nothing plays);
//! 4. the `entity.death` hook ([`crate::hooks::GameHooks::entity_death`]): a cancel revives the
//!    mob (`dead` false, health back to the maximum, nothing queued); a change sets the
//!    experience, which captured drops stay, and whether the sound plays;
//! 5. the death sound and the second sound of Thorns (not for a silent mob), the killing blow (`dead`), the `EntityDied`
//!    post-event;
//! 6. the killer's `killedEntity` (M11c1 design 3.5: the mob behind the source's causing
//!    entity, [`super::kinds::killed_entity`]); when it says no, nothing is queued and no
//!    game event is posted. Otherwise `entity_die`, then `unequip` for each dropped slot;
//! 7. the queue: the experience orbs **before** the items (each item `spawnAtLocation`: a new
//!    item entity at the mob's feet with its constructor draws and the default pickup delay),
//!    then, for a mob whose kill credit is a wither and whose killer agreed, its wither rose
//!    ([`create_wither_rose`]);
//! 8. entity event 3 and pose `DYING`.
//!
//! [`tick_death`] (`tickDeath`, from the base tick while dying) counts `deathTime` up; at 20 the
//! mob broadcasts entity event 60 and is removed as killed ([`super::remove_mob`]).
//!
//! Left to other owners: Paper's "silent death" of a kill that was not a full-damage hit
//! (the pipeline's outbox does not reach here; the sound always plays).

use plank_items::components::equippable::EquipmentSlot;
use plank_items::{ItemId, ItemStack};
use plank_types::BlockPos;

use super::spawn::SoundKind;
use super::{MobCtx, remove_mob};
use crate::attribute::definitions::names;
use crate::entity::data::DataValue;
use crate::entity::events::{DeathLine, EntityEvent};
use crate::entity::item::{self, DEFAULT_PICKUP_DELAY, SpawnSpec};
use crate::entity::players::NoPlayers;
use crate::entity::store::EntityStore;
use crate::entity::{Entity, EntityKind, EntityRef, RemovalReason};
use crate::hooks::{Decision, EntityDeath, EntityDropItem, ItemRef, Observed};
use crate::living::damage::{DamageSource, secondary_hurt_sound};
use crate::living::state::LivingState;
use crate::util::uuid::insecure_uuid;
use crate::world::BlockWorld;
use crate::world::events::SoundSource;
use crate::world::flags::UpdateFlags;
use crate::world::game_event::post_equip_event;

/// Entity event 3 (`EntityEvent.DEATH`).
pub const DEATH_EVENT: i8 = 3;
/// Entity event 60 (`EntityEvent.POOF`): the death smoke at removal.
pub const POOF_EVENT: i8 = 60;
/// The ticks a dying mob stays before it is removed.
pub const DEATH_TICKS: i32 = 20;
/// `Pose.DYING`'s ordinal.
pub const POSE_DYING: i32 = 7;

/// What the death keeps between its steps.
struct Facts {
    type_id: i32,
    baby: bool,
}

fn facts(world: &dyn BlockWorld, id: i32) -> Option<Facts> {
    let entity = world.context_ref().entities.get(id)?;
    let EntityKind::Mob(mob) = &entity.kind else {
        return None;
    };
    (entity.base.is_alive() && !mob.living.dead).then(|| Facts {
        type_id: entity.base.type_id,
        baby: mob.is_baby(),
    })
}

/// `die` of the stored mob `id`, killed by `source`. A villager first tells who saw it and
/// gives its places back (`Villager.die`), and a merchant loses its customer last
/// (`AbstractVillager.die`), also when a plugin cancels the death. A removed mob, or one
/// already dead, is left alone.
pub fn die(world: &mut dyn BlockWorld, id: i32, source: &DamageSource) {
    let Some(facts) = facts(world.as_dyn(), id) else {
        return;
    };
    if crate::entity::types::type_name(facts.type_id) == Some("minecraft:villager") {
        log_death(world, id, DeathLine::Villager);
    }
    // `Raider.die`: the raider leaves its raid, and a player that killed it is a hero,
    // before `LivingEntity.die` asks the death event: a cancelled death has left too.
    raider_leaves_raid(world, id, source);
    tell_owner(world, id);
    super::kinds::villager::tell_witnesses(world, id, source);
    super::kinds::villager::release_all_pois(world, id);
    die_as_living(world, id, source, &facts);
    super::kinds::villager::stop_trading_at_death(world, id);
}

/// Queues one of the console's lines about the death of the mob `id`; the line for a named
/// mob only when it has a custom name.
fn log_death(world: &mut dyn BlockWorld, id: i32, line: DeathLine) {
    let now = world.game_time();
    let context = world.context();
    let Some(entity) = context.entities.get(id) else {
        return;
    };
    let EntityKind::Mob(mob) = &entity.kind else {
        return;
    };
    if line == DeathLine::Named && entity.base.custom_name.is_none() {
        return;
    }
    let (credit, attackers) = referred(&context.entities, &mob.living, now);
    let event = EntityEvent::MobDied {
        line,
        victim: Box::new(entity.clone()),
        credit,
        combat: Box::new(mob.living.combat.clone()),
        attackers,
    };
    context.events.entities.push(event);
}

/// The kill credit and the records of the entities that the combat record and the credit
/// refer to, as a death message needs them.
fn referred(
    entities: &EntityStore,
    living: &LivingState,
    now: i64,
) -> (Option<EntityRef>, Vec<Entity>) {
    let credit = match living.kill_credit_at(now) {
        Some(player) => Some(EntityRef::Player(player)),
        None => living
            .last_hurt_by_mob
            .filter(|(_, stamp)| now - stamp <= crate::living::state::KILL_CREDIT_TICKS)
            .map(|(attacker, _)| attacker),
    };
    let mut ids: Vec<i32> = living
        .combat
        .entries
        .iter()
        .flat_map(|entry| [entry.source.causing, entry.source.direct])
        .chain([credit])
        .filter_map(|who| match who {
            Some(EntityRef::Stored(attacker)) => Some(attacker),
            _ => None,
        })
        .collect();
    ids.sort_unstable();
    ids.dedup();
    let records = ids
        .into_iter()
        .filter_map(|attacker| entities.get(attacker).cloned())
        .collect();
    (credit, records)
}

/// `TamableAnimal.die` before `LivingEntity.die`: with `show_death_messages` on, a tamed
/// animal's owner is told, ahead of the death's sound and drops.
fn tell_owner(world: &mut dyn BlockWorld, id: i32) {
    let now = world.game_time();
    let context = world.context();
    if !context.rules.show_death_messages {
        return;
    }
    let Some(entity) = context.entities.get(id) else {
        return;
    };
    let EntityKind::Mob(mob) = &entity.kind else {
        return;
    };
    let Some(owner) = mob.tamable_owner() else {
        return;
    };
    let living = &mob.living;
    let (credit, attackers) = referred(&context.entities, living, now);
    let event = EntityEvent::PetDied {
        id,
        owner,
        credit,
        combat: Box::new(living.combat.clone()),
        attackers,
    };
    context.events.entities.push(event);
}

/// `LivingEntity.die` (design D7); see the module documentation.
#[allow(
    clippy::too_many_lines,
    reason = "vanilla's die, one numbered step after the other"
)]
fn die_as_living(world: &mut dyn BlockWorld, id: i32, source: &DamageSource, facts: &Facts) {
    // (1) and (2): the drops and the experience, captured. Paper's `killedEntityPreEvent`
    // first: a charged creeper's head (M11c1 LT) is the first captured drop.
    let killer = match source.causing {
        Some(crate::entity::EntityRef::Stored(killer)) if killer != id => Some(killer),
        _ => None,
    };
    let skulls = killer.map_or_else(Vec::new, |k| {
        super::kinds::creeper::charged_skulls(world, k, id, source)
    });
    // `getKillCredit`, read as vanilla does before the death changes anything.
    let withered = credited_to_a_wither(world.as_dyn(), id);
    let weapon = killer_weapon(world.as_dyn(), source);
    let captured = super::drops::capture(world, id, source, weapon.as_ref());
    let emptied = worn(world.as_dyn(), id, &captured.cleared);
    super::drops::clear_slots(world, id, &captured.cleared);
    let mut drops = captured.items;
    let dropped_skulls = !skulls.is_empty();
    drops.splice(0..0, skulls);
    let mut experience = super::drops::experience(world, id);
    // (3) The death sound's pitch, drawn whether it plays or not.
    let pitch = super::living::voice_pitch_of(
        &mut world.context().entity_random,
        facts.type_id,
        facts.baby,
    );
    // Paper's death event reads the maximum health through `getAttribute`, which creates the
    // instance when the mob has none yet: new, it goes out with the next tracker pass.
    if let Some(entity) = world.context().entities.get_mut(id)
        && let EntityKind::Mob(mob) = &mut entity.kind
    {
        mob.living.attributes.touch(names::MAX_HEALTH);
    }
    // (4) The hook.
    let entity_type = crate::entity::types::type_name(facts.type_id).unwrap_or("");
    let decision = {
        let context = world.context_ref();
        context.hooks.ask(|hooks| {
            let event = EntityDeath {
                entity: id,
                entity_type,
                cause: source.kind.clone(),
                experience,
                drops: drops.iter().map(ItemRef::of).collect(),
            };
            hooks.entity_death(context.hook_scope(), &event)
        })
    };
    let mut keep = vec![true; drops.len()];
    let mut play_sound = true;
    match decision {
        Decision::Cancel => {
            revive(world, id);
            // Paper empties the dropped slots only once the event has passed.
            put_back(world, id, &emptied);
            return;
        }
        Decision::Modify(change) => {
            experience = change.experience;
            play_sound = change.play_sound;
            for (slot, kept) in keep.iter_mut().zip(change.keep) {
                *slot = kept;
            }
        }
        Decision::Allow => {}
    }
    // (5) The sound, the killing blow, the post-event.
    let mut players = NoPlayers;
    let mut cx = MobCtx {
        world: &mut *world,
        players: &mut players,
        id,
    };
    if play_sound
        && let Some(sound) = super::sounds::sound_of(cx.mob(), facts.type_id, SoundKind::Death)
    {
        let volume = super::living::mob_sound_volume(cx.mob(), facts.type_id);
        cx.sound(sound, volume, pitch);
        // The second sound belongs to the death sound (Paper's `playDeathSound`): both
        // sit inside the not-silent death-sound block (on 26.4 the death sound's own
        // silent check and the secondary's silent check give the same pair).
        if !cx.base().silent
            && let Some(sound) = secondary_hurt_sound(source)
        {
            let pos = cx.base().pos;
            cx.world.context().events.entities.push(EntityEvent::Sound {
                sound,
                source: SoundSource::Hostile,
                pos,
                volume: 1.0,
                pitch: 1.0,
                except: None,
            });
        }
    }
    // `if (this.isSleeping()) this.stopSleeping()`: Paper runs it only for a death the hook
    // did not cancel, before the drops are queued where the body then stands.
    cx.stop_sleeping();
    // `stopUsingItem`, after the death event and before the killing blow: a dying mob draws,
    // drinks and charges nothing (a mob's spear would stab on through the death animation).
    cx.mob_mut().living.use_state.stop();
    super::kinds::skeleton::sync_living_flags(&mut cx);
    // Paper logs a named mob here: a cancelled death leaves no line.
    log_death(&mut *cx.world, id, DeathLine::Named);
    // The species' own killing blow (the ender dragon keeps one health and starts dying).
    if !super::kinds::handle_killing_blow(&mut cx) {
        cx.mob_mut().living.dead = true;
    }
    let pos = cx.base().pos;
    world.context().observe(|| Observed::EntityDied {
        entity: id,
        entity_type,
        cause: source.kind.clone(),
    });
    // (6) The killer's part (Paper runs `killedEntity` after the death event).
    let drop_loot = match source.causing {
        Some(crate::entity::EntityRef::Stored(killer)) if killer != id => {
            super::kinds::killed_entity(world, killer, id, source)
        }
        _ => true,
    };
    if drop_loot {
        // `this.gameEvent(GameEvent.ENTITY_DIE)`, the dying entity as the source: only a
        // killer that agrees lets it be told, and Paper empties the dropped slots after it.
        die_event(world, id, pos);
        for (slot, stack) in &emptied {
            post_equip_event(
                world,
                crate::entity::EntityRef::Stored(id),
                *slot,
                stack,
                &ItemStack::EMPTY,
            );
        }
        // A sculk catalyst that heard the death has taken the experience.
        if world.context_ref().entities.get(id).is_some_and(
            |entity| matches!(&entity.kind, EntityKind::Mob(mob) if mob.living.skip_drop_experience),
        ) {
            experience = 0;
        }
    }
    // Paper's kill score: the `killed` statistic and `player_killed_entity` trigger of the
    // player with the kill credit go to the application here, before the drops are queued.
    if let Some(player) = credited_player(world.as_dyn(), id, source) {
        let direct_entity_type = source
            .direct
            .and_then(|entity| entity_type_name(world.as_dyn(), entity));
        let source_entity_type = source
            .causing
            .and_then(|entity| entity_type_name(world.as_dyn(), entity));
        let victim_uuid = world
            .context_ref()
            .entities
            .get(id)
            .map_or(0, |entity| entity.base.uuid);
        world
            .context()
            .events
            .entities
            .push(EntityEvent::PlayerKilledEntity {
                player,
                victim_uuid,
                entity_type: entity_type.to_owned(),
                victim_pos: pos,
                source: source.clone(),
                direct_entity_type,
                source_entity_type,
                weapon: weapon.clone(),
            });
    }
    // (7) The queue: the orbs, then the items (Paper's post-death-event tasks: the creeper's
    // `droppedSkulls` first).
    if drop_loot {
        if let Some(killer) = killer
            && dropped_skulls
        {
            super::kinds::creeper::mark_dropped_skulls(world, killer);
        }
        if experience > 0 {
            crate::entity::orb::award(world, pos, experience);
        }
        for (stack, kept) in drops.into_iter().zip(keep) {
            if kept {
                spawn_at_location(world, [pos.x, pos.y, pos.z], stack);
            }
        }
        if withered {
            create_wither_rose(world, id, pos);
        }
    }
    // (8) Entity event 3 and the dying pose.
    world
        .context()
        .events
        .entities
        .push(EntityEvent::EntityEvent {
            id,
            event: DEATH_EVENT,
        });
    if let Some(entity) = world.context().entities.get_mut(id)
        && let Some(slot) = crate::entity::data::index(entity.base.type_id, "DATA_POSE")
    {
        entity.base.data.set(slot, DataValue::Int(POSE_DYING));
    }
}

/// The player of `getKillCredit` for the mob `id`: the last player that hurt it while
/// remembered, whatever dealt the last blow, else the player behind `source`.
fn credited_player(world: &dyn BlockWorld, id: i32, source: &DamageSource) -> Option<i32> {
    let remembered = match world.context_ref().entities.get(id).map(|e| &e.kind) {
        Some(EntityKind::Mob(mob)) => mob.mob.last_hurt_by_player,
        _ => None,
    };
    match (remembered, source.causing) {
        (Some((_, player, _)), _) if player != 0 => Some(player),
        // A memory without an entity (saved, or a tame wolf's owner who was away) names its
        // player by UUID; a player who is not here gets nothing.
        (Some((uuid, ..)), _) => world
            .players()
            .iter()
            .find(|player| player.uuid == uuid)
            .map(|player| player.entity_id),
        (None, Some(crate::entity::EntityRef::Player(player))) => Some(player),
        _ => None,
    }
}

/// Whether the kill credit of the mob `id` is a wither: the last player that hurt it wins
/// while remembered, else the last mob.
fn credited_to_a_wither(world: &dyn BlockWorld, id: i32) -> bool {
    let store = &world.context_ref().entities;
    let Some(EntityKind::Mob(mob)) = store.get(id).map(|e| &e.kind) else {
        return false;
    };
    mob.mob.last_hurt_by_player.is_none()
        && matches!(
            mob.mob.last_hurt_by_mob,
            Some((crate::entity::EntityRef::Stored(by), _))
                if store.get(by).is_some_and(|by| {
                    crate::entity::types::type_name(by.base.type_id) == Some("minecraft:wither")
                })
        )
}

/// `LivingEntity.createWitherRose` for the victim `victim` at `pos`, killed to the wither's
/// credit: with `mob_griefing` a rose grows in its block when that is air and can hold one;
/// otherwise the rose drops at its feet, to be picked up at once.
pub fn create_wither_rose(world: &mut dyn BlockWorld, victim: i32, pos: plank_types::Vec3) {
    if world.context_ref().rules.mob_griefing
        && let Some(rose) = plank_data::blocks::default_state("minecraft:wither_rose")
    {
        #[allow(clippy::cast_possible_truncation, reason = "Java's floor to int")]
        let block = BlockPos::new(
            pos.x.floor() as i32,
            pos.y.floor() as i32,
            pos.z.floor() as i32,
        );
        if plank_data::blocks::is_air(world.state(block))
            && crate::blocks::families::can_survive(world.as_dyn(), rose, block)
        {
            world.set_block_default(block, rose, UpdateFlags::ALL);
            return;
        }
    }
    let Some(rose) = ItemId::from_name("minecraft:wither_rose") else {
        return;
    };
    let stack = ItemStack::of(rose, 1);
    let context = world.context();
    let item_id = context.entity_ids.next();
    let random = &mut context.entity_random;
    let uuid = insecure_uuid(random);
    let yaw = crate::entity::item::constructor_yaw(random);
    let motion = item::default_motion(random);
    let spec = SpawnSpec {
        pos: [pos.x, pos.y, pos.z],
        motion,
        pickup_delay: 0,
        thrower: None,
    };
    let event = EntityDropItem {
        entity: victim,
        item_entity: item_id,
        item: ItemRef::of(&stack),
    };
    let scope = context.hook_scope();
    if matches!(
        context
            .hooks
            .ask(|hooks| hooks.entity_drop_item(scope, &event)),
        Decision::Cancel
    ) {
        return;
    }
    crate::entity::add_fresh_entity(world, item::new_entity(item_id, uuid, stack, &spec, yaw));
}

/// The stacks the mob `id` wears in `slots`.
fn worn(
    world: &dyn BlockWorld,
    id: i32,
    slots: &[EquipmentSlot],
) -> Vec<(EquipmentSlot, ItemStack)> {
    let Some(EntityKind::Mob(mob)) = world.context_ref().entities.get(id).map(|e| &e.kind) else {
        return Vec::new();
    };
    slots
        .iter()
        .map(|&slot| (slot, mob.mob.equipment.get(slot).clone()))
        .collect()
}

/// Puts the `worn` stacks of the mob `id` back into their slots.
fn put_back(world: &mut dyn BlockWorld, id: i32, worn: &[(EquipmentSlot, ItemStack)]) {
    if let Some(EntityKind::Mob(mob)) = world.context().entities.get_mut(id).map(|e| &mut e.kind) {
        for (slot, stack) in worn {
            mob.mob.equipment.set(*slot, stack.clone());
        }
    }
}

/// The `entity_die` game event of the mob `id` dying at `pos`.
fn die_event(world: &mut dyn BlockWorld, id: i32, pos: plank_types::Vec3) {
    world.post_game_event(
        crate::world::game_event::GameEvent::ENTITY_DIE,
        pos,
        &crate::world::game_event::GameEventContext::of(crate::entity::EntityRef::Stored(id)),
    );
}

/// The main-hand stack of the player behind `source` when the application said which one
/// hit ([`super::MobTickScratch::killer_weapon`]).
fn killer_weapon(world: &dyn BlockWorld, source: &DamageSource) -> Option<ItemStack> {
    let (player, stack) = world.context_ref().mob_tick.killer_weapon.as_ref()?;
    (source.causing == Some(crate::entity::EntityRef::Player(*player))).then(|| stack.clone())
}

/// The `minecraft:entity_type` name of an entity reference (a player or a stored record).
fn entity_type_name(world: &dyn BlockWorld, entity: crate::entity::EntityRef) -> Option<String> {
    if entity.is_player() {
        return Some("minecraft:player".to_owned());
    }
    let record = world.context_ref().entities.get(entity.id())?;
    crate::entity::types::type_name(record.base.type_id).map(str::to_owned)
}

/// A cancelled death: alive again with full health, nothing queued.
fn revive(world: &mut dyn BlockWorld, id: i32) {
    let Some(entity) = world.context().entities.get_mut(id) else {
        return;
    };
    let type_id = entity.base.type_id;
    let EntityKind::Mob(mob) = &mut entity.kind else {
        return;
    };
    mob.living.dead = false;
    mob.living.health = mob.living.max_health();
    let health = mob.living.health;
    if let Some(slot) = crate::entity::data::index(type_id, "DATA_HEALTH_ID") {
        entity.base.data.set(slot, DataValue::Float(health));
    }
}

/// `spawnAtLocation(stack)`: a new item entity at `pos` (its id, then its constructor draws
/// from the entity random: UUID, yaw, the default motion) with the default pickup delay,
/// paired at once. An empty stack spawns nothing.
pub fn spawn_at_location(
    world: &mut dyn BlockWorld,
    pos: [f64; 3],
    stack: ItemStack,
) -> Option<i32> {
    if stack.is_empty() {
        return None;
    }
    let context = world.context();
    let item_id = context.entity_ids.next();
    let random = &mut context.entity_random;
    let uuid = insecure_uuid(random);
    let yaw = crate::entity::item::constructor_yaw(random);
    let motion = item::default_motion(random);
    let spec = SpawnSpec {
        pos,
        motion,
        pickup_delay: DEFAULT_PICKUP_DELAY,
        thrower: None,
    };
    Some(crate::entity::add_fresh_entity(
        world,
        item::new_entity(item_id, uuid, stack, &spec, yaw),
    ))
}

/// `tickDeath` of the stored mob `id`: `deathTime` up to 20, then entity event 60 and the
/// removal. Returns whether the mob was removed.
pub fn tick_death(world: &mut dyn BlockWorld, id: i32) -> bool {
    // M11c2 CK: a tearing-down creaking has its own 45-tick death.
    if super::kinds::creaking::tick_death(world, id) {
        return true;
    }
    if let Some(removed) = super::kinds::tick_death(world, id) {
        return removed;
    }
    let Some(entity) = world.context().entities.get_mut(id) else {
        return false;
    };
    if !entity.base.is_alive() {
        return false;
    }
    let EntityKind::Mob(mob) = &mut entity.kind else {
        return false;
    };
    mob.living.death_time += 1;
    if mob.living.death_time < DEATH_TICKS {
        return false;
    }
    world
        .context()
        .events
        .entities
        .push(EntityEvent::EntityEvent {
            id,
            event: POOF_EVENT,
        });
    remove_mob(world, id, RemovalReason::Killed);
    true
}

/// `Raider.die`'s raid part: the dead raider leaves its raid, and the killing player becomes a
/// hero of the village. Nothing for a mob that is not in a raid.
fn raider_leaves_raid(world: &mut dyn BlockWorld, id: i32, source: &DamageSource) {
    let Some(uuid) = world.context_ref().entities.get(id).map(|e| e.base.uuid) else {
        return;
    };
    let killer = match source.causing {
        Some(crate::entity::EntityRef::Player(player)) => world
            .players()
            .iter()
            .find(|facts| facts.entity_id == player)
            .map(|facts| facts.uuid),
        _ => None,
    };
    let _ = crate::village::raid_live::raider_died(world, uuid, killer);
}

#[cfg(test)]
mod tests;
