//! The sculk shrieker (M11c2 SC): vanilla's `SculkShriekerBlock` and the warning tracker of
//! its block entity.
//!
//! A player stepping on a shrieker, or a vibration from a player arriving at it, makes it
//! [`try_shriek`]: when `can_summon` and not peaceful, it warns (the player's warden spawn
//! tracker in vanilla; here the shrieker's own saved counters, see [`try_warn`]), then
//! `shriek`s: the `shrieking` state, a 90-tick tick, level event 3007 and the `shriek` game
//! event. The tick ends the shrieking and [`try_respond`]s: with a warning level and a free
//! warden spot it asks [`ShriekWarden`](crate::world::game_event::ShriekWarden) to summon one
//! (WD installs the real implementation), otherwise it plays the reply sound.
//!
//! # Warning tracker
//!
//! Vanilla keeps a [`WardenSpawnTracker`] on every player (`ticksSinceLastWarning`,
//! `warningLevel`, `cooldownTicks`; one warning per 200 ticks, the level decreases every
//! 12000). Plank has no player tracker yet, so SC keeps those three counters in the
//! shrieker's block entity NBT (`warning_level` is vanilla's own shrieker key; the other two
//! are saved here as a known difference). WD may move them to the player later.

use plank_types::BlockPos;

use crate::blocks::families::state;
use crate::blocks::sculk::SCULK_SHRIEKER;
use crate::entity::EntityRef;
use crate::loot::random::RandomSource;
use crate::world::BlockWorld;
use crate::world::flags::UpdateFlags;
use crate::world::game_event::{GameEvent, GameEventContext};
use crate::world::ticks::schedule_block_tick;

/// `SculkShriekerBlockEntity.SHRIEKING_TICKS`.
pub const SHRIEKING_TICKS: i32 = 90;
/// `WardenSpawnTracker.MAX_WARNING_LEVEL`.
pub const MAX_WARNING_LEVEL: i32 = 4;
/// `WardenSpawnTracker.WARNING_LEVEL_INCREASE_COOLDOWN`.
pub const WARNING_LEVEL_INCREASE_COOLDOWN: i32 = 200;
/// `WardenSpawnTracker.DECREASE_WARNING_LEVEL_EVERY_INTERVAL`.
pub const DECREASE_WARNING_LEVEL_EVERY_INTERVAL: i32 = 12000;
/// `WardenSpawnTracker.PLAYER_SEARCH_RADIUS`.
pub const PLAYER_SEARCH_RADIUS: f64 = 16.0;
/// `WardenSpawnTracker.WARNING_CHECK_DIAMETER`: the box the nearby-warden check covers.
pub const WARNING_CHECK_DIAMETER: f64 = 48.0;
/// `SculkShriekerBlockEntity.WARNING_SOUND_RADIUS`.
pub const WARNING_SOUND_RADIUS: i32 = 10;
/// `SculkShriekerBlockEntity.DARKNESS_RADIUS` (applied by WD).
pub const DARKNESS_RADIUS: i32 = 40;

/// The NBT keys of the warning tracker.
pub const WARNING_LEVEL: &str = "warning_level";
/// Ticks since the last warning (a `WardenSpawnTracker` key saved on the shrieker here).
pub const TICKS_SINCE_LAST_WARNING: &str = "ticks_since_last_warning";
/// The warning cooldown (a `WardenSpawnTracker` key saved on the shrieker here).
pub const COOLDOWN_TICKS: &str = "cooldown_ticks";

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

/// `WardenSpawnTracker.tick` of the shrieker's tracker: the warning level decreases every
/// 12000 ticks, the cooldown counts down every tick.
pub fn tick_tracker(world: &mut dyn BlockWorld, pos: BlockPos) {
    let Some(entity) = world.block_entity(pos) else {
        return;
    };
    let ticks_since = entity.nbt.int(TICKS_SINCE_LAST_WARNING).unwrap_or(0);
    let warning = entity.nbt.int(WARNING_LEVEL).unwrap_or(0);
    let cooldown = entity.nbt.int(COOLDOWN_TICKS).unwrap_or(0);
    let (warning, ticks_since) = if ticks_since >= DECREASE_WARNING_LEVEL_EVERY_INTERVAL {
        ((warning - 1).clamp(0, MAX_WARNING_LEVEL), 0)
    } else {
        (warning, ticks_since + 1)
    };
    let cooldown = if cooldown > 0 { cooldown - 1 } else { 0 };
    if let Some(entity) = world.block_entity_quiet_mut(pos) {
        entity.nbt.insert(TICKS_SINCE_LAST_WARNING, ticks_since);
        entity.nbt.insert(WARNING_LEVEL, warning);
        entity.nbt.insert(COOLDOWN_TICKS, cooldown);
    }
}

/// `SculkShriekerBlockEntity.tryShriek`: warns (or skips the warning when it cannot respond)
/// and shrieks.
pub fn try_shriek(world: &mut dyn BlockWorld, pos: BlockPos, player: Option<EntityRef>) {
    let Some(_player) = player else {
        return;
    };
    let state = world.state(pos);
    if state::get_bool(state, "shrieking") {
        return;
    }
    set_warning(world, pos, 0);
    if !can_respond(world.as_dyn(), state) || try_warn(world, pos) {
        shriek(world, pos, state, player);
    }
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

/// `SculkShriekerBlockEntity.canRespond`: can summon, not peaceful, warden spawning on (the
/// `doWardenSpawning` game rule is not in Plank's rules yet: WD owns it).
pub fn can_respond(world: &dyn BlockWorld, state: u16) -> bool {
    state::get_bool(state, "can_summon") && world.context_ref().environment.difficulty != 0
}

/// `SculkShriekerBlockEntity.tryRespond`: summon a warden at warning 4, or play the reply
/// sound; the darkness around is WD's.
pub fn try_respond(world: &mut dyn BlockWorld, pos: BlockPos) {
    let state = world.state(pos);
    let warning = warning_level(world.as_dyn(), pos);
    if !can_respond(world.as_dyn(), state) || warning <= 0 {
        return;
    }
    if !try_summon_warden(world, pos, warning) {
        play_warden_reply_sound(world, pos, warning);
    }
}

/// `SculkShriekerBlockEntity.trySummonWarden`: at warning 4, the level's
/// [`ShriekWarden`](crate::world::game_event::ShriekWarden).
pub fn try_summon_warden(world: &mut dyn BlockWorld, pos: BlockPos, warning: i32) -> bool {
    if warning < MAX_WARNING_LEVEL {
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
    let x = pos.x + random.next_int_bounded(2 * WARNING_SOUND_RADIUS + 1) - WARNING_SOUND_RADIUS;
    let y = pos.y + random.next_int_bounded(2 * WARNING_SOUND_RADIUS + 1) - WARNING_SOUND_RADIUS;
    let z = pos.z + random.next_int_bounded(2 * WARNING_SOUND_RADIUS + 1) - WARNING_SOUND_RADIUS;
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

/// `WardenSpawnTracker.tryWarn`: no nearby warden, no cooldown, then one warning level up and
/// a 200-tick cooldown; the new warning level. The tracker is the shrieker's (see the module
/// documentation), not the player's.
pub fn try_warn(world: &mut dyn BlockWorld, pos: BlockPos) -> bool {
    if has_nearby_warden(world.as_dyn(), pos) {
        return false;
    }
    let Some(entity) = world.block_entity(pos) else {
        return false;
    };
    let cooldown = entity.nbt.int(COOLDOWN_TICKS).unwrap_or(0);
    if cooldown > 0 {
        return false;
    }
    let warning = entity.nbt.int(WARNING_LEVEL).unwrap_or(0);
    let warning = (warning + 1).clamp(0, MAX_WARNING_LEVEL);
    if let Some(entity) = world.block_entity_quiet_mut(pos) {
        entity.nbt.insert(TICKS_SINCE_LAST_WARNING, 0);
        entity
            .nbt
            .insert(COOLDOWN_TICKS, WARNING_LEVEL_INCREASE_COOLDOWN);
        entity.nbt.insert(WARNING_LEVEL, warning);
    }
    true
}

/// The warning level saved by the shrieker at `pos`.
pub fn warning_level(world: &dyn BlockWorld, pos: BlockPos) -> i32 {
    world
        .block_entity(pos)
        .and_then(|entity| entity.nbt.int(WARNING_LEVEL))
        .unwrap_or(0)
}

fn set_warning(world: &mut dyn BlockWorld, pos: BlockPos, level: i32) {
    if let Some(entity) = world.block_entity_quiet_mut(pos) {
        entity.nbt.insert(WARNING_LEVEL, level);
    }
}

/// `WardenSpawnTracker.hasNearbyWarden`: a warden in the 48-block box around the shrieker.
fn has_nearby_warden(world: &dyn BlockWorld, pos: BlockPos) -> bool {
    let center = (
        f64::from(pos.x) + 0.5,
        f64::from(pos.y) + 0.5,
        f64::from(pos.z) + 0.5,
    );
    world.context_ref().entities.iter().any(|entity| {
        let p = entity.base.pos;
        (p.x - center.0).abs() < WARNING_CHECK_DIAMETER / 2.0
            && (p.y - center.1).abs() < WARNING_CHECK_DIAMETER / 2.0
            && (p.z - center.2).abs() < WARNING_CHECK_DIAMETER / 2.0
            && crate::entity::types::type_name(entity.base.type_id) == Some("minecraft:warden")
    })
}

/// `SculkShriekerBlockEntity.tryGetPlayer`: the player of a source entity, through its
/// projectile owner.
pub fn try_get_player(world: &dyn BlockWorld, source: Option<EntityRef>) -> Option<EntityRef> {
    let source = source?;
    if matches!(source, EntityRef::Player(_)) {
        return Some(source);
    }
    let EntityRef::Stored(id) = source else {
        return None;
    };
    let entity = world.context_ref().entities.get(id)?;
    let owner = match &entity.kind {
        crate::entity::EntityKind::Projectile(projectile) => projectile.common.owner,
        crate::entity::EntityKind::Item(item) => item.owner,
        _ => None,
    }?;
    let owner = crate::world::game_event::vibration::entity_by_uuid(world, owner)?;
    matches!(owner, EntityRef::Player(_)).then_some(owner)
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
    fn warning_tracker_counts_up_and_decays() {
        let mut world = MemoryWorld::new();
        let pos = p(0, 0, 0);
        shrieker(&mut world, pos, true);
        assert!(try_warn(&mut world, pos));
        assert_eq!(warning_level(&world, pos), 1);
        // On cooldown: no second warning.
        assert!(!try_warn(&mut world, pos));
        for _ in 0..WARNING_LEVEL_INCREASE_COOLDOWN {
            tick_tracker(&mut world, pos);
        }
        assert!(try_warn(&mut world, pos));
        assert_eq!(warning_level(&world, pos), 2);
        // The level decreases after 12000 ticks without a warning (the check runs at the
        // start of the 12001st tick).
        for _ in 0..=DECREASE_WARNING_LEVEL_EVERY_INTERVAL {
            tick_tracker(&mut world, pos);
        }
        assert_eq!(warning_level(&world, pos), 1);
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
    fn a_nearby_warden_blocks_the_warning() {
        let mut world = MemoryWorld::new();
        let pos = p(0, 0, 0);
        shrieker(&mut world, pos, true);
        // A warden ten blocks away: `hasNearbyWarden` refuses the warning.
        assert!(!has_nearby_warden(&world, pos));
        let warden = crate::entity::types::type_id("minecraft:warden").unwrap();
        let state = plank_data::blocks::default_state("minecraft:tnt").unwrap();
        let entity = crate::entity::Entity {
            base: crate::entity::EntityBase::new(
                1,
                0x100,
                warden,
                plank_types::Vec3::new(10.5, 0.5, 10.5),
                0.98,
                0.98,
            ),
            kind: crate::entity::EntityKind::PrimedTnt(crate::entity::tnt::PrimedTnt::new(
                state, None,
            )),
        };
        world.context().entities.add(entity);
        assert!(has_nearby_warden(&world, pos));
        assert!(!try_warn(&mut world, pos));
        assert_eq!(warning_level(&world, pos), 0);
    }
}
