//! The sculk shrieker (M11c2 SC): vanilla's `SculkShriekerBlock` and the warning level of its
//! block entity.
//!
//! A player stepping on a shrieker, or a vibration from a player arriving at it, makes it
//! [`try_shriek`]: when `can_summon` and not peaceful, it warns through the players' warden
//! spawn trackers ([`crate::blocks::sculk::warden`]), then `shriek`s: the `shrieking` state, a
//! 90-tick tick, level event 3007 and the `shriek` game event. The tick ends the shrieking
//! and [`try_respond`]s: with a warning level and a free warden spot it asks
//! [`ShriekWarden`](crate::world::game_event::ShriekWarden) to summon one (WD installs the
//! real implementation), otherwise it plays the reply sound.
//!
//! The shrieker saves the last warning level (`warning_level`), as vanilla does; the tracker
//! itself is the player's (saved in the player data).

use plank_types::{BlockPos, Vec3};

use crate::blocks::families::state;
use crate::blocks::sculk::SCULK_SHRIEKER;
use crate::blocks::sculk::warden;
use crate::entity::EntityRef;
use crate::loot::random::RandomSource;
use crate::world::BlockWorld;
use crate::world::flags::UpdateFlags;
use crate::world::game_event::{GameEvent, GameEventContext};
use crate::world::ticks::schedule_block_tick;

/// `SculkShriekerBlockEntity.SHRIEKING_TICKS`.
pub const SHRIEKING_TICKS: i32 = 90;
/// `SculkShriekerBlockEntity.WARNING_SOUND_RADIUS`.
pub const WARNING_SOUND_RADIUS: i32 = 10;
/// `SculkShriekerBlockEntity.DARKNESS_RADIUS` (applied by WD).
pub const DARKNESS_RADIUS: i32 = 40;

/// The shrieker's saved warning level.
pub const WARNING_LEVEL: &str = "warning_level";

/// `SculkShriekerBlock.stepOn`: a player on the shrieker makes it shriek.
pub fn step_on(world: &mut dyn BlockWorld, _state: u16, pos: BlockPos, entity: EntityRef) {
    if let Some(player) = try_get_player(world.as_dyn(), Some(entity)) {
        try_shriek(world, pos, Some(player));
    }
}

/// `SculkShriekerBlock.tick`: the shrieking ends and the block responds.
pub fn tick(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
    if !state::get_bool(state, "shrieking") {
        return;
    }
    world.set_block_default(
        pos,
        state::with_bool(state, "shrieking", false),
        UpdateFlags::ALL,
    );
    try_respond(world, pos);
}

/// `SculkShriekerBlockEntity.tryShriek`: warns (or skips the warning when it cannot respond)
/// and shrieks.
pub fn try_shriek(world: &mut dyn BlockWorld, pos: BlockPos, player: Option<EntityRef>) {
    let Some(player) = player else {
        return;
    };
    let state = world.state(pos);
    if state::get_bool(state, "shrieking") {
        return;
    }
    set_warning(world, pos, 0);
    if !can_respond(world.as_dyn(), state) || try_warn(world, pos, player.id()).is_some() {
        shriek(world, pos, state, Some(player));
    }
}

/// `SculkShriekerBlockEntity.tryToWarn`: the players' warden spawn trackers warn, and the
/// shrieker keeps the new warning level.
pub fn try_warn(world: &mut dyn BlockWorld, pos: BlockPos, trigger: i32) -> Option<i32> {
    let level = warden::try_warn(world, pos, trigger);
    if let Some(level) = level {
        set_warning(world, pos, level);
    }
    level
}

/// `SculkShriekerBlockEntity.shriek`: the shrieking state, the 90-tick tick, level event
/// 3007 and the `shriek` game event.
fn shriek(world: &mut dyn BlockWorld, pos: BlockPos, state: u16, source: Option<EntityRef>) {
    let shrieking = state::with_bool(state, "shrieking", true);
    world.set_block_default(pos, shrieking, UpdateFlags::ALL);
    schedule_block_tick(world, pos, shrieking, SHRIEKING_TICKS);
    world
        .context()
        .events
        .push(crate::world::events::WorldEvent::LevelEvent {
            event: 3007,
            pos,
            data: 0,
            global: false,
            except: None,
        });
    let context = source.map_or_else(GameEventContext::default, GameEventContext::of);
    world.post_game_event(
        GameEvent::SHRIEK,
        crate::world::game_event::block_center(pos),
        &context,
    );
}

/// `SculkShriekerBlockEntity.canRespond`: can summon, not peaceful, warden spawning on.
pub fn can_respond(world: &dyn BlockWorld, state: u16) -> bool {
    state::get_bool(state, "can_summon")
        && world.context_ref().environment.difficulty != 0
        && world.context_ref().rules.spawn_wardens
}

/// `SculkShriekerBlockEntity.tryRespond`: summon a warden at warning 4, or play the reply
/// sound, then the darkness around (applied by the application, which holds the player port).
pub fn try_respond(world: &mut dyn BlockWorld, pos: BlockPos) {
    let state = world.state(pos);
    try_respond_with_state(world, pos, state);
}

/// [`try_respond`] with the state known: the removal hook runs after the block was replaced,
/// so it hands the removed state in.
fn try_respond_with_state(world: &mut dyn BlockWorld, pos: BlockPos, state: u16) {
    let warning = warning_level(world.as_dyn(), pos);
    if !can_respond(world.as_dyn(), state) || warning <= 0 {
        return;
    }
    if !try_summon_warden(world, pos, warning) {
        play_warden_reply_sound(world, pos, warning);
    }
    // `Warden.applyDarknessAround(level, Vec3.atCenterOf(pos), null, 40)`: no player port in a
    // block tick, so the pulse waits in the level's outbox for the entity phase.
    world
        .context()
        .darkness_pulses
        .push(crate::world::DarknessPulse {
            position: Vec3::new(
                f64::from(pos.x) + 0.5,
                f64::from(pos.y) + 0.5,
                f64::from(pos.z) + 0.5,
            ),
            radius: DARKNESS_RADIUS,
            source: None,
        });
}

/// `SculkShriekerBlockEntity.preRemoveSideEffects`: a shrieking shrieker that is removed
/// still runs its pending response (the block is already replaced, so the old state comes in).
pub fn pre_remove_side_effects(world: &mut dyn BlockWorld, pos: BlockPos, state: u16) {
    if state::get_bool(state, "shrieking") {
        try_respond_with_state(world, pos, state);
    }
}

/// `SculkShriekerBlockEntity.trySummonWarden`: at warning 4, the level's
/// [`ShriekWarden`](crate::world::game_event::ShriekWarden).
pub fn try_summon_warden(world: &mut dyn BlockWorld, pos: BlockPos, warning: i32) -> bool {
    if warning < warden::MAX_WARNING_LEVEL {
        return false;
    }
    let summon = world.context_ref().shriek_warden.clone();
    summon.try_summon(world, pos, warning)
}

/// `SculkShriekerBlockEntity.playWardenReplySound`: a sound per warning level, at a random
/// offset of up to 10 blocks on each axis (three draws of the level random).
fn play_warden_reply_sound(world: &mut dyn BlockWorld, pos: BlockPos, warning: i32) {
    let sound = match warning {
        1 => "minecraft:entity.warden.nearby_close",
        2 => "minecraft:entity.warden.nearby_closer",
        3 => "minecraft:entity.warden.nearby_closest",
        4 => "minecraft:entity.warden.listening_angry",
        _ => return,
    };
    let Some(sound) = crate::blocks::sign::sound_id(sound) else {
        return;
    };
    let random = &mut world.context().random;
    let x = pos.x + random.next_int_between_inclusive(-WARNING_SOUND_RADIUS, WARNING_SOUND_RADIUS);
    let y = pos.y + random.next_int_between_inclusive(-WARNING_SOUND_RADIUS, WARNING_SOUND_RADIUS);
    let z = pos.z + random.next_int_between_inclusive(-WARNING_SOUND_RADIUS, WARNING_SOUND_RADIUS);
    world
        .context()
        .events
        .push(crate::world::events::WorldEvent::Sound {
            sound,
            source: crate::world::events::SoundSource::Hostile,
            pos: [f64::from(x) + 0.5, f64::from(y) + 0.5, f64::from(z) + 0.5],
            volume: 5.0,
            pitch: 1.0,
            except: None,
        });
}

/// The warning level saved by the shrieker at `pos`.
pub fn warning_level(world: &dyn BlockWorld, pos: BlockPos) -> i32 {
    world
        .block_entity(pos)
        .and_then(|entity| entity.nbt.int(WARNING_LEVEL))
        .unwrap_or(0)
}

/// Writes the shrieker's saved warning level.
pub fn set_warning(world: &mut dyn BlockWorld, pos: BlockPos, level: i32) {
    if let Some(entity) = world.block_entity_quiet_mut(pos) {
        entity.nbt.insert(WARNING_LEVEL, level);
    }
}

/// `SculkShriekerBlockEntity.tryGetPlayer`: the player of a source entity, through its
/// projectile owner. A block-attached entity or armor stand is then resolved through its
/// last damage source (`getLastDamagingEntity`), which survives the record's removal;
/// Paper backports this to 26.3 as well.
pub fn try_get_player(world: &dyn BlockWorld, source: Option<EntityRef>) -> Option<EntityRef> {
    let source = source?;
    if matches!(source, EntityRef::Player(_)) {
        return Some(source);
    }
    let EntityRef::Stored(id) = source else {
        return None;
    };
    if let Some(entity) = world.context_ref().entities.get(id) {
        let owner = match &entity.kind {
            crate::entity::EntityKind::Projectile(projectile) => projectile.common.owner,
            crate::entity::EntityKind::Item(item) => item.owner,
            _ => None,
        };
        if let Some(owner) = owner
            && let Some(owner) = crate::world::game_event::vibration::entity_by_uuid(world, owner)
            && matches!(owner, EntityRef::Player(_))
        {
            return Some(owner);
        }
    }
    if let Some((last, _)) = world.context_ref().removed_last_damage.get(&id)
        && let Some(causing) = last.causing
        && matches!(causing, EntityRef::Player(_))
    {
        return Some(causing);
    }
    None
}

/// The shrieker state's top face height (`SculkShriekerBlock.TOP_Y`) is 0.5: the collision
/// column is 8 pixels.
pub const TOP_Y: f64 = 0.5;

/// The shrieker's block name, for the families' routing.
pub const BLOCK: &str = SCULK_SHRIEKER;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::world::memory::MemoryWorld;

    fn p(x: i32, y: i32, z: i32) -> BlockPos {
        BlockPos::new(x, y, z)
    }

    fn shrieker(world: &mut MemoryWorld, pos: BlockPos, can_summon: bool) -> u16 {
        let state = state::with_bool(
            state::default_of(SCULK_SHRIEKER).unwrap(),
            "can_summon",
            can_summon,
        );
        world.put(pos, state);
        world.put_block_entity(
            pos,
            plank_world::BlockEntity::new_at(
                plank_items::registry::id_of(
                    "minecraft:block_entity_type",
                    "minecraft:sculk_shrieker",
                )
                .unwrap(),
                pos.x,
                pos.y,
                pos.z,
            )
            .unwrap(),
        );
        state
    }

    #[test]
    fn shriek_sets_the_state_and_plays_the_level_event() {
        let mut world = MemoryWorld::new();
        world.set_game_time(20);
        let pos = p(0, 0, 0);
        let state = shrieker(&mut world, pos, false);
        // can_summon false: the shriek happens without a warning.
        try_shriek(&mut world, pos, Some(EntityRef::Player(1)));
        assert!(state::get_bool(world.state(pos), "shrieking"));
        let events: Vec<crate::world::events::WorldEvent> =
            world.context().events.drain().collect();
        assert!(events.iter().any(|event| matches!(
            event,
            crate::world::events::WorldEvent::LevelEvent { event: 3007, pos: at, .. } if *at == pos
        )));
        // The 90-tick tick then ends the shrieking.
        world.set_game_time(20 + i64::from(SHRIEKING_TICKS));
        tick(&mut world, state::with_bool(state, "shrieking", true), pos);
        assert!(!state::get_bool(world.state(pos), "shrieking"));
    }

    #[test]
    fn a_player_vibration_warns_the_player_tracker() {
        let mut world = MemoryWorld::new();
        let pos = p(0, 0, 0);
        shrieker(&mut world, pos, true);
        world.add_player(crate::world::PlayerFacts::standing(
            7,
            plank_types::Vec3::new(4.0, 0.0, 0.0),
        ));
        assert_eq!(try_warn(&mut world, pos, 7), Some(1));
        assert_eq!(warning_level(&world, pos), 1);
        let updates = world.context_ref().warden_tracker_updates.clone();
        assert_eq!(updates.len(), 1);
        assert_eq!(updates[0].0, 7);
        assert!(updates[0].1.on_cooldown());
        // The cooldown refuses the next warning.
        assert_eq!(try_warn(&mut world, pos, 7), None);
    }

    /// `SculkShriekerBlockEntity.preRemoveSideEffects`: a shrieking shrieker broken while
    /// sounding still responds (the reply sound and the Darkness around it); one that is not
    /// shrieking does nothing.
    #[test]
    fn a_removed_shrieker_keeps_its_pending_response() {
        let mut world = MemoryWorld::new();
        world.context().random = crate::loot::random::LegacyRandom::new(1);
        let pos = p(0, 0, 0);
        let state = shrieker(&mut world, pos, true);
        world.put(pos, state::with_bool(state, "shrieking", true));
        set_warning(&mut world, pos, 1);
        world.set_block_default(pos, 0, UpdateFlags::ALL);
        let reply = crate::blocks::sign::sound_id("minecraft:entity.warden.nearby_close").unwrap();
        assert!(
            world
                .context_ref()
                .events
                .events()
                .iter()
                .any(|event| matches!(
                    event,
                    crate::world::events::WorldEvent::Sound { sound, .. } if *sound == reply
                )),
            "the pending response plays its reply sound"
        );
        assert_eq!(world.context_ref().darkness_pulses.len(), 1);
        assert_eq!(
            world.context_ref().darkness_pulses[0].radius,
            DARKNESS_RADIUS
        );

        // Not shrieking: no response.
        let mut world = MemoryWorld::new();
        let state = shrieker(&mut world, pos, true);
        set_warning(&mut world, pos, 1);
        assert!(!state::get_bool(state, "shrieking"));
        world.set_block_default(pos, 0, UpdateFlags::ALL);
        assert!(world.context_ref().events.events().is_empty());
        assert!(world.context_ref().darkness_pulses.is_empty());
    }

    #[test]
    fn a_removed_hanging_entity_resolves_its_attacker_in_both_versions() {
        use crate::living::damage::DamageSource;
        for version in [
            plank_data::GameVersion::V26_3,
            plank_data::GameVersion::V26_4,
        ] {
            plank_data::game_data::with_version(version, || {
                let mut world = MemoryWorld::new();
                let mut source = DamageSource::of("minecraft:player_attack");
                source.causing = Some(EntityRef::Player(3));
                crate::entity::static_entity::hanging::record_last_damage(&mut world, 11, &source);
                assert_eq!(
                    try_get_player(&world, Some(EntityRef::Stored(11))),
                    Some(EntityRef::Player(3)),
                    "{version:?}"
                );
            });
        }
    }
}
