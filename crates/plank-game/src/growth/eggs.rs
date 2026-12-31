//! Mob-hatching blocks (design D14; package PL, GR §1.12's inventory): their stages run and
//! the hatch step keeps the block, so nothing is lost from saves. No mob, no hatch sound and
//! no level event 2001 (M10/M11).
//!
//! * **Turtle eggs** (random tick, on `#sand`): when the `turtle_egg_hatch_chance` attribute
//!   is above 0 and `next_float()` of the level random is below it, hatch 0 → 1 → 2 (flags 2,
//!   Paper's write before the crack sound, volume 0.7, pitch 0.9..1.1 from the tick's random);
//!   at hatch 2 the hatch runs: the hatch sound, the block removed, then for each egg a level
//!   event 2001 and a baby turtle at a fixed offset with its home at the egg. `onPlace` on
//!   sand sends level event 2012 (data 15), on every state change like vanilla's.
//! * **Sniffer eggs** (scheduled ticks): `onPlace` (every state change) sends 3009 when boosted
//!   (`#sniffer_egg_hatch_boost` below) and schedules a tick at a third of the hatch time
//!   (24000, boosted 12000: Paper's `entities.sniffer.hatch-time` and `boosted-hatch-time` at
//!   vanilla's values) plus `next_int(300)` of the level random. A tick below hatch 2 writes
//!   the next hatch (flags 2; its `onPlace` schedules the next tick) and plays the crack sound;
//!   at hatch 2 it hatches: the hatch sound, the block destroyed and a snifflet (a baby
//!   sniffer, age -48000) added at the block's centre with a yaw from the level random.
//! * **Frogspawn** (scheduled ticks): `onPlace` schedules its hatch delay (3600 to 12000)
//!   of the level random; the tick destroys an unsupported frogspawn (no drops), otherwise it hatches: the
//!   block is destroyed (level event 2001), the hatch sound plays, and 2 to 5 tadpoles are
//!   placed inside it (each drawing its position and yaw from the level random).
//! * **Dried ghasts** (random and scheduled ticks): a random tick of a waterlogged one or one
//!   with hydration above 0 schedules a tick in 5000 when none is pending (no `onPlace`).
//!   Waterlogged, the tick raises the hydration (flags 2) with `block.dried_ghast.transition`
//!   (volume 1, pitch 1) until 3, where it spawns a baby happy ghast in the block's place
//!   (the block removed, the ghastling facing the block's facing, the ghastling spawn sound);
//!   dry, it lowers the hydration (flags 2, no sound).

use plank_types::BlockPos;

use crate::blocks::families::can_survive;
use crate::blocks::families::state::{get_bool, get_int, in_static_tag, name, with_int};
use crate::blocks::sign::sound_id;
use crate::loot::random::RandomSource;
use crate::world::events::{SoundSource, WorldEvent};
use crate::world::flags::{UPDATE_LIMIT, UpdateFlags};
use crate::world::random::SimpleRandom;
use crate::world::ticks::{TickKind, has_scheduled_tick, schedule_block_tick};
use crate::world::{BlockWorld, Direction, block_id, destroy_block, relative};

/// The last hatch stage of turtle and sniffer eggs (`MAX_HATCH_LEVEL`).
pub const MAX_HATCH: i32 = 2;
/// Paper's `entities.sniffer.hatch-time` (vanilla's 24000 ticks).
pub const SNIFFER_HATCH_TIME: i32 = 24_000;
/// Paper's `entities.sniffer.boosted-hatch-time` (vanilla's 12000 ticks).
pub const SNIFFER_BOOSTED_HATCH_TIME: i32 = 12_000;
/// The random part of a sniffer egg's delay (`next_int(300)`).
const SNIFFER_RANDOM_DELAY: i32 = 300;
/// Frogspawn's hatch delay: `next_int(3600, 12000)`.
pub const FROGSPAWN_MIN_DELAY: i32 = 3600;
/// The exclusive end of frogspawn's hatch delay.
pub const FROGSPAWN_MAX_DELAY: i32 = 12_000;
/// A dried ghast's hydration step (`HYDRATION_TICK_DELAY`).
pub const DRIED_GHAST_DELAY: i32 = 5000;
/// A dried ghast's last hydration level.
const MAX_HYDRATION: i32 = 3;
/// `LevelEvent.PARTICLES_TURTLE_EGG_PLACEMENT`.
pub const TURTLE_EGG_PLACEMENT: i32 = 2012;
/// The data of [`TURTLE_EGG_PLACEMENT`].
const TURTLE_EGG_PLACEMENT_DATA: i32 = 15;
/// `LevelEvent.PARTICLES_EGG_CRACK`.
pub const EGG_CRACK: i32 = 3009;
/// The crack sounds' volume.
const CRACK_VOLUME: f32 = 0.7;

const TURTLE_EGG: &str = "minecraft:turtle_egg";
const SNIFFER_EGG: &str = "minecraft:sniffer_egg";
const FROGSPAWN: &str = "minecraft:frogspawn";
const DRIED_GHAST: &str = "minecraft:dried_ghast";

/// The random tick of turtle eggs and dried ghasts; see the module documentation.
pub fn random_tick(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    random: &mut SimpleRandom,
) {
    match name(state) {
        TURTLE_EGG => turtle_egg(world, state, pos, random),
        DRIED_GHAST => {
            let wet = get_bool(state, "waterlogged") || hydration(state) > 0;
            if wet && !has_scheduled_tick(world.as_dyn(), TickKind::Block, pos, block_id(state)) {
                schedule_block_tick(world, pos, state, DRIED_GHAST_DELAY);
            }
        }
        _ => {}
    }
}

/// The scheduled tick of sniffer eggs, frogspawn and dried ghasts; see the module
/// documentation.
pub fn tick(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
    match name(state) {
        SNIFFER_EGG => {
            let hatch = get_int(state, "hatch").unwrap_or(MAX_HATCH);
            if hatch < MAX_HATCH {
                world.set_block_default(
                    pos,
                    with_int(state, "hatch", hatch + 1),
                    UpdateFlags::CLIENTS,
                );
                let pitch = crack_pitch(&mut world.context().random);
                play_sound(
                    world,
                    pos,
                    "minecraft:block.sniffer_egg.crack",
                    CRACK_VOLUME,
                    pitch,
                );
            } else {
                // Paper's BlockFadeEvent is not in this repo's hook table: the hatch runs.
                // The hatch sound's pitch draws first, then the block goes (level event
                // 2001, no drops), then the baby sniffer at the block centre: its yaw from
                // another level draw, its age the sniffer's own snifflet start.
                let pitch = crack_pitch(&mut world.context().random);
                play_sound(
                    world,
                    pos,
                    "minecraft:block.sniffer_egg.hatch",
                    CRACK_VOLUME,
                    pitch,
                );
                destroy_block(world, pos, false, None, UPDATE_LIMIT);
                let Some(type_id) = crate::entity::types::type_id("minecraft:sniffer") else {
                    return;
                };
                let center = plank_types::Vec3::new(
                    f64::from(pos.x) + 0.5,
                    f64::from(pos.y) + 0.5,
                    f64::from(pos.z) + 0.5,
                );
                let mut sniffer = crate::entity::mob::spawn::create(world, type_id, center);
                crate::entity::mob::kinds::sniffer::set_baby(&mut sniffer);
                let yaw = crate::entity::ai::control::wrap_degrees(
                    world.context().random.next_float() * 360.0,
                );
                sniffer.base.yaw = yaw;
                sniffer.base.old_yaw = yaw;
                crate::entity::mob::spawn::add_mob(world, sniffer, crate::hooks::SpawnReason::Egg);
            }
        }
        FROGSPAWN => {
            if can_survive(world.as_dyn(), state, pos) {
                hatch_frogspawn(world, pos);
            } else {
                destroy_block(world, pos, false, None, UPDATE_LIMIT);
            }
        }
        DRIED_GHAST => {
            let level = hydration(state);
            if get_bool(state, "waterlogged") {
                if level < MAX_HYDRATION {
                    let wetter = with_int(state, "hydration", level + 1);
                    world.set_block_default(pos, wetter, UpdateFlags::CLIENTS);
                    play_sound(
                        world,
                        pos,
                        "minecraft:block.dried_ghast.transition",
                        1.0,
                        1.0,
                    );
                    // The state it had, as for the drying step.
                    post_block_event(
                        world,
                        crate::world::game_event::GameEvent::BLOCK_CHANGE,
                        pos,
                        state,
                    );
                } else {
                    hatch_ghastling(world, pos, state);
                }
            } else if level > 0 {
                let drier = with_int(state, "hydration", level - 1);
                world.set_block_default(pos, drier, UpdateFlags::CLIENTS);
                post_block_event(
                    world,
                    crate::world::game_event::GameEvent::BLOCK_CHANGE,
                    pos,
                    state,
                );
            }
        }
        _ => {}
    }
}

/// `onPlace` of turtle eggs (2012 on sand), sniffer eggs (3009 when boosted, the first
/// schedule) and frogspawn (the first schedule); dried ghasts have none. It runs on every
/// state change, like vanilla's.
pub fn on_place(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    old_state: u16,
    moved_by_piston: bool,
) {
    let _ = (old_state, moved_by_piston);
    match name(state) {
        TURTLE_EGG if on_sand(world.as_dyn(), pos) => {
            level_event(world, TURTLE_EGG_PLACEMENT, pos, TURTLE_EGG_PLACEMENT_DATA);
        }
        SNIFFER_EGG => {
            if hatch_boost(world.as_dyn(), pos) {
                level_event(world, EGG_CRACK, pos, 0);
            }
            // `gameEvent(BLOCK_PLACE, pos, Context.of(state))`: on every state change.
            post_block_event(
                world,
                crate::world::game_event::GameEvent::BLOCK_PLACE,
                pos,
                state,
            );
            schedule_sniffer_tick(world, state, pos);
        }
        FROGSPAWN => schedule_frogspawn_tick(world, state, pos),
        _ => {}
    }
}

fn turtle_egg(world: &mut dyn BlockWorld, state: u16, pos: BlockPos, random: &mut SimpleRandom) {
    let chance = world.context_ref().environment.turtle_egg_hatch_chance;
    let rolled = chance > 0.0 && world.context().random.next_float() < chance;
    if !rolled || !on_sand(world.as_dyn(), pos) {
        return;
    }
    let hatch = get_int(state, "hatch").unwrap_or(MAX_HATCH);
    if hatch < MAX_HATCH {
        world.set_block_default(
            pos,
            with_int(state, "hatch", hatch + 1),
            UpdateFlags::CLIENTS,
        );
        let pitch = crack_pitch(random);
        play_sound(
            world,
            pos,
            "minecraft:entity.turtle.egg_crack",
            CRACK_VOLUME,
            pitch,
        );
        // `gameEvent(BLOCK_CHANGE, pos, Context.of(state))`: the old state.
        post_block_event(
            world,
            crate::world::game_event::GameEvent::BLOCK_CHANGE,
            pos,
            state,
        );
    } else {
        hatch_turtle_eggs(world, state, pos, random);
    }
}

/// `TurtleEggBlock`'s hatch: the hatch sound, the block removed, then per egg a level event
/// 2001 with the old state and a baby turtle at `x + 0.3 + i·0.2, y, z + 0.3` (yaw and pitch
/// 0) whose home is the egg's block. Paper's `BlockFadeEvent` and the add's spawn event are
/// not in this repo's hook table; the turtles are added with the `EGG` reason.
fn hatch_turtle_eggs(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    random: &mut SimpleRandom,
) {
    let pitch = crack_pitch(random);
    play_sound(
        world,
        pos,
        "minecraft:entity.turtle.egg_hatch",
        CRACK_VOLUME,
        pitch,
    );
    crate::world::remove_block(world, pos, false);
    // `gameEvent(BLOCK_DESTROY, pos, Context.of(state))`: the old state.
    post_block_event(
        world,
        crate::world::game_event::GameEvent::BLOCK_DESTROY,
        pos,
        state,
    );
    let Some(type_id) = crate::entity::types::type_id("minecraft:turtle") else {
        return;
    };
    let eggs = get_int(state, "eggs").unwrap_or(1);
    for i in 0..eggs {
        level_event(world, 2001, pos, i32::from(state));
        #[allow(clippy::cast_precision_loss, reason = "an egg index below four")]
        let x = f64::from(pos.x) + 0.3 + f64::from(i) * 0.2;
        let spawn_pos = plank_types::Vec3::new(x, f64::from(pos.y), f64::from(pos.z) + 0.3);
        let mut turtle = crate::entity::mob::spawn::create(world, type_id, spawn_pos);
        crate::entity::mob::kinds::turtle::set_baby(&mut turtle);
        crate::entity::mob::kinds::turtle::set_home_pos(&mut turtle, pos);
        turtle.base.yaw = 0.0;
        turtle.base.pitch = 0.0;
        turtle.base.old_yaw = 0.0;
        turtle.base.old_pitch = 0.0;
        crate::entity::mob::spawn::add_mob(world, turtle, crate::hooks::SpawnReason::Egg);
    }
}

fn hydration(state: u16) -> i32 {
    get_int(state, "hydration").unwrap_or(0)
}

/// `DriedGhastBlock.spawnGhastling`: the block removed (no drops), a baby happy ghast at its
/// bottom centre facing the block's facing, added for the BREEDING reason (no
/// `finalizeSpawn`), then the ghastling spawn sound.
fn hatch_ghastling(world: &mut dyn BlockWorld, pos: BlockPos, state: u16) {
    crate::world::remove_block(world, pos, false);
    let Some(type_id) = crate::entity::types::type_id("minecraft:happy_ghast") else {
        return;
    };
    let spawn_at = plank_types::Vec3::new(
        f64::from(pos.x) + 0.5,
        f64::from(pos.y),
        f64::from(pos.z) + 0.5,
    );
    let mut ghastling = crate::entity::mob::spawn::create(world, type_id, spawn_at);
    crate::entity::mob::kinds::happy_ghast::set_baby(&mut ghastling);
    let rotation = crate::blocks::families::state::get_dir(state, "facing")
        .map_or(0.0, crate::blocks::families::state::to_y_rot);
    ghastling.base.yaw = rotation;
    ghastling.base.old_yaw = rotation;
    ghastling.base.pitch = 0.0;
    ghastling.base.old_pitch = 0.0;
    if let crate::entity::EntityKind::Mob(mob) = &mut ghastling.kind {
        mob.mob.body.head_yaw = rotation;
        mob.mob.body.old_head_yaw = rotation;
        mob.mob.body.body_yaw = rotation;
        mob.mob.body.old_body_yaw = rotation;
    }
    crate::entity::mob::spawn::add_mob(world, ghastling, crate::hooks::SpawnReason::Breeding);
    play_sound(world, pos, "minecraft:entity.ghastling.spawn", 1.0, 1.0);
}

/// `TurtleEggBlock.onSand`: `#sand` below.
fn on_sand(world: &dyn BlockWorld, pos: BlockPos) -> bool {
    in_static_tag(
        world.state(relative(pos, Direction::Down)),
        "minecraft:sand",
    )
}

/// `SnifferEggBlock.hatchBoost`: `#sniffer_egg_hatch_boost` below.
fn hatch_boost(world: &dyn BlockWorld, pos: BlockPos) -> bool {
    in_static_tag(
        world.state(relative(pos, Direction::Down)),
        "minecraft:sniffer_egg_hatch_boost",
    )
}

/// A third of the hatch time plus `next_int(300)` of the level random.
fn schedule_sniffer_tick(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
    let hatch_time = if hatch_boost(world.as_dyn(), pos) {
        SNIFFER_BOOSTED_HATCH_TIME
    } else {
        SNIFFER_HATCH_TIME
    };
    let delay = hatch_time / 3
        + world
            .context()
            .random
            .next_int_bounded(SNIFFER_RANDOM_DELAY);
    schedule_block_tick(world, pos, state, delay);
}

/// `next_int(3600, 12000)` of the level random.
fn schedule_frogspawn_tick(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
    let delay = world
        .context()
        .random
        .next_int_origin_bound(FROGSPAWN_MIN_DELAY, FROGSPAWN_MAX_DELAY);
    schedule_block_tick(world, pos, state, delay);
}

/// `FrogspawnBlock.hatchFrogspawn`: destroy the block (level event 2001), play the hatch
/// sound, then place the drawn count (the half-open two to six draw) of tadpoles inside
/// the block. Each tadpole draws its position (three doubles) and its yaw (the half-open
/// one to 361 draw) from the level random, then is added without
/// `finalizeSpawn` (as vanilla's `addFreshEntityWithPassengers`); its age is set to the baby
/// start explicitly. Paper's `FrogspawnHatchEvent` is not in this repo's hook table.
fn hatch_frogspawn(world: &mut dyn BlockWorld, pos: BlockPos) {
    destroy_block(world, pos, false, None, UPDATE_LIMIT);
    play_sound(world, pos, "minecraft:block.frogspawn.hatch", 1.0, 1.0);
    let Some(type_id) = crate::entity::types::type_id("minecraft:tadpole") else {
        return;
    };
    let count = world.context().random.next_int_origin_bound(2, 6);
    for _ in 0..count {
        let (x, y, z, yaw) = {
            let random = &mut world.context().random;
            let x = f64::from(pos.x) + random.next_double();
            let y = f64::from(pos.y) + random.next_double();
            let z = f64::from(pos.z) + random.next_double();
            #[allow(
                clippy::cast_precision_loss,
                reason = "the yaw bound is far below float exactness"
            )]
            let yaw = random.next_int_origin_bound(1, 361) as f32;
            (x, y, z, yaw)
        };
        let mut tadpole =
            crate::entity::mob::spawn::create(world, type_id, plank_types::Vec3::new(x, y, z));
        crate::entity::mob::kinds::tadpole::set_baby(&mut tadpole);
        tadpole.base.yaw = yaw;
        tadpole.base.old_yaw = yaw;
        if let crate::entity::EntityKind::Mob(mob) = &mut tadpole.kind {
            mob.mob.body.head_yaw = yaw;
            mob.mob.body.body_yaw = yaw;
        }
        crate::entity::mob::spawn::add_mob(world, tadpole, crate::hooks::SpawnReason::Default);
    }
}

/// The crack pitch: `0.9 + next_float() · 0.2`.
fn crack_pitch(random: &mut dyn RandomSource) -> f32 {
    0.9 + random.next_float() * 0.2
}

/// `level.playSound(null, pos, sound, BLOCKS, volume, pitch)` at the block's centre.
pub(crate) fn play_sound(
    world: &mut dyn BlockWorld,
    pos: BlockPos,
    sound: &str,
    volume: f32,
    pitch: f32,
) {
    if let Some(sound) = sound_id(sound) {
        world.context().events.push(WorldEvent::Sound {
            sound,
            source: SoundSource::Blocks,
            pos: [
                f64::from(pos.x) + 0.5,
                f64::from(pos.y) + 0.5,
                f64::from(pos.z) + 0.5,
            ],
            volume,
            pitch,
            except: None,
        });
    }
}

/// `level.levelEvent(event, pos, data)`.
fn level_event(world: &mut dyn BlockWorld, event: i32, pos: BlockPos, data: i32) {
    world.context().events.push(WorldEvent::LevelEvent {
        event,
        pos,
        data,
        global: false,
        except: None,
    });
}

/// `level.gameEvent(event, pos, Context.of(state))` at the block's centre.
fn post_block_event(
    world: &mut dyn BlockWorld,
    event: crate::world::game_event::GameEvent,
    pos: BlockPos,
    state: u16,
) {
    use crate::world::game_event::{GameEventContext, block_center, post_game_event};
    post_game_event(
        world,
        event,
        block_center(pos),
        &GameEventContext::of_state(state),
    );
}

#[cfg(test)]
mod tests {
    use plank_data::blocks::{block, default_state};

    use super::*;
    use crate::entity::mob::species::Species;
    use crate::loot::random::LegacyRandom;
    use crate::world::memory::MemoryWorld;

    fn s(name: &str) -> u16 {
        default_state(&format!("minecraft:{name}")).unwrap()
    }

    fn sw(name: &str, properties: &[(&str, &str)]) -> u16 {
        block(&format!("minecraft:{name}"))
            .unwrap()
            .state_with(properties)
            .unwrap()
    }

    const fn p(x: i32, y: i32, z: i32) -> BlockPos {
        BlockPos::new(x, y, z)
    }

    const AT: BlockPos = p(8, 64, 8);

    fn random_tick_at(world: &mut MemoryWorld, pos: BlockPos, random: &mut SimpleRandom) {
        let state = world.state(pos);
        world.behaviour().random_tick(world, state, pos, random);
    }

    /// The pending block tick of the block at `pos`, as a delay from now.
    fn pending(world: &MemoryWorld, pos: BlockPos) -> Option<i64> {
        let kind = block_id(world.state(pos));
        world
            .ticks(pos)?
            .blocks
            .scheduled()
            .iter()
            .find(|tick| tick.pos == pos && tick.kind == kind)
            .map(|tick| tick.trigger_tick - world.game_time())
    }

    /// Jumps to the game tick of the pending tick at [`AT`] and runs that tick
    /// ([`MemoryWorld::step`]; the tests' worlds have random ticks off).
    fn run_pending(world: &mut MemoryWorld) {
        let delay = pending(world, AT).expect("a pending tick");
        world.set_game_time(world.game_time() + delay - 1);
        world.step(1);
    }

    /// A world with random ticks off and `soil` under [`AT`].
    fn world_on(soil: &str) -> MemoryWorld {
        let mut world = MemoryWorld::new();
        world.context().rules.random_tick_speed = 0;
        world.put(p(8, 63, 8), s(soil));
        world
    }

    fn sounds(world: &MemoryWorld) -> Vec<(u32, f32, f32)> {
        world
            .context_ref()
            .events
            .events()
            .iter()
            .filter_map(|event| match event {
                WorldEvent::Sound {
                    sound,
                    volume,
                    pitch,
                    ..
                } => Some((*sound, *volume, *pitch)),
                _ => None,
            })
            .collect()
    }

    fn level_events(world: &MemoryWorld) -> Vec<(i32, i32)> {
        world
            .context_ref()
            .events
            .events()
            .iter()
            .filter_map(|event| match event {
                WorldEvent::LevelEvent { event, data, .. } => Some((*event, *data)),
                _ => None,
            })
            .collect()
    }

    fn hatch(world: &MemoryWorld) -> i32 {
        get_int(world.state(AT), "hatch").unwrap()
    }

    /// `TurtleEggBlock.randomTick` posts `BLOCK_CHANGE` with the old state on a crack and
    /// `BLOCK_DESTROY` with it on the final hatch; `SnifferEggBlock.onPlace` posts `BLOCK_PLACE`
    /// with the new state (it runs on every state change, the hatch advance included).
    #[test]
    fn egg_stages_post_block_vibrations() {
        let mut world = MemoryWorld::new();
        world.put(p(8, 63, 8), s("sand"));
        let egg = s("turtle_egg");
        world.put(AT, egg);
        world.listen(AT, 16);
        world.context().environment.turtle_egg_hatch_chance = 1.0;
        let mut random = SimpleRandom::new(1);
        random_tick_at(&mut world, AT, &mut random);
        let posts = world.take_game_events();
        assert_eq!(posts.len(), 1, "{posts:?}");
        assert_eq!(
            posts[0].event,
            crate::world::game_event::GameEvent::BLOCK_CHANGE
        );
        assert_eq!(posts[0].context.affected_state, Some(egg));
        // The final hatch: the block removed, BLOCK_DESTROY with the old state.
        let hatched = sw("turtle_egg", &[("hatch", "2")]);
        world.put(AT, hatched);
        random_tick_at(&mut world, AT, &mut random);
        let posts = world.take_game_events();
        assert_eq!(posts.len(), 1, "{posts:?}");
        assert_eq!(
            posts[0].event,
            crate::world::game_event::GameEvent::BLOCK_DESTROY
        );
        assert_eq!(posts[0].context.affected_state, Some(hatched));

        // Sniffer eggs: onPlace posts BLOCK_PLACE with the state.
        let mut world = MemoryWorld::new();
        world.put(AT, s("sniffer_egg"));
        world.listen(AT, 16);
        on_place(&mut world, s("sniffer_egg"), AT, 0, false);
        let posts = world.take_game_events();
        assert_eq!(posts.len(), 1, "{posts:?}");
        assert_eq!(
            posts[0].event,
            crate::world::game_event::GameEvent::BLOCK_PLACE
        );
        assert_eq!(posts[0].context.affected_state, Some(s("sniffer_egg")));
    }

    #[test]
    fn turtle_egg_cracks_then_hatches() {
        let mut world = MemoryWorld::new();
        world.put(p(8, 63, 8), s("sand"));
        world.put(AT, s("turtle_egg"));
        let mut random = SimpleRandom::new(1);

        // A chance of 0 draws nothing from the level random (the default is vanilla's 0.002).
        world.context().environment.turtle_egg_hatch_chance = 0.0;
        let level = world.context_ref().random.clone();
        random_tick_at(&mut world, AT, &mut random);
        assert_eq!(world.context_ref().random, level);
        assert_eq!(hatch(&world), 0);

        // At chance 1 every tick passes: 0 → 1 → 2, flags 2, the crack sound after the write
        // with its pitch from the tick's random.
        world.context().environment.turtle_egg_hatch_chance = 1.0;
        let crack = sound_id("minecraft:entity.turtle.egg_crack").unwrap();
        for expected in 1..=2 {
            let mut copy = random.clone();
            random_tick_at(&mut world, AT, &mut random);
            assert_eq!(hatch(&world), expected);
            let pitch = 0.9 + copy.next_float() * 0.2;
            assert_eq!(sounds(&world).last(), Some(&(crack, CRACK_VOLUME, pitch)));
        }
        assert_eq!(world.changed(), &[AT, AT]);

        // Off sand nothing cracks.
        let mut world = MemoryWorld::new();
        world.put(p(8, 63, 8), s("dirt"));
        world.put(AT, s("turtle_egg"));
        world.context().environment.turtle_egg_hatch_chance = 1.0;
        random_tick_at(&mut world, AT, &mut random);
        assert_eq!(hatch(&world), 0);

        // The placement event on sand (a direct `onPlace`: the families do not route turtle
        // eggs to it yet).
        let mut world = MemoryWorld::new();
        world.put(p(8, 63, 8), s("sand"));
        world.put(AT, s("turtle_egg"));
        on_place(&mut world, s("turtle_egg"), AT, 0, false);
        assert_eq!(level_events(&world), vec![(TURTLE_EGG_PLACEMENT, 15)]);
    }

    /// The hatch at stage 2: the hatch sound with the tick random's pitch, the block removed,
    /// one level event 2001 per egg with the old state and one baby turtle per egg at its
    /// fixed offset with its home at the egg.
    #[test]
    fn turtle_egg_hatches_babies() {
        let mut world = MemoryWorld::new();
        world.put(p(8, 63, 8), s("sand"));
        let egg = sw("turtle_egg", &[("hatch", "2"), ("eggs", "3")]);
        world.put(AT, egg);
        world.context().environment.turtle_egg_hatch_chance = 1.0;
        let mut random = SimpleRandom::new(5);
        let mut expected = random.clone();
        random_tick_at(&mut world, AT, &mut random);
        let pitch = 0.9 + expected.next_float() * 0.2;
        let hatch_sound = sound_id("minecraft:entity.turtle.egg_hatch").unwrap();
        assert_eq!(
            sounds(&world).last(),
            Some(&(hatch_sound, CRACK_VOLUME, pitch))
        );
        assert!(plank_data::blocks::is_air(world.state(AT)));
        assert_eq!(
            level_events(&world),
            vec![
                (2001, i32::from(egg)),
                (2001, i32::from(egg)),
                (2001, i32::from(egg))
            ]
        );
        assert_eq!(entities(&world, "turtle"), 3);
        let type_id = crate::entity::types::type_id("minecraft:turtle").unwrap();
        let turtles: Vec<&crate::entity::Entity> = world
            .context_ref()
            .entities
            .iter()
            .filter(|entity| entity.base.type_id == type_id)
            .collect();
        for (i, turtle) in turtles.iter().enumerate() {
            #[allow(clippy::cast_precision_loss, reason = "an egg index below four")]
            let offset = 0.3 + i as f64 * 0.2;
            assert!((turtle.base.pos.x - (8.0 + offset)).abs() < 1e-9);
            assert_eq!(turtle.base.pos.y, 64.0);
            assert!((turtle.base.pos.z - 8.3).abs() < 1e-9);
            assert_eq!(turtle.base.yaw, 0.0);
            let crate::entity::EntityKind::Mob(mob) = &turtle.kind else {
                panic!("a turtle mob");
            };
            assert_eq!(
                mob.mob.ageable.unwrap().age,
                crate::entity::mob::breeding::BABY_START_AGE
            );
            let Species::Turtle(data) = &mob.species else {
                panic!("a turtle species");
            };
            assert_eq!(data.home_pos, AT);
        }
        // No drops: the block is just removed.
        assert!(
            !world
                .context_ref()
                .events
                .events()
                .iter()
                .any(|event| matches!(event, WorldEvent::DropResources { .. }))
        );
    }

    #[test]
    fn sniffer_egg_cracks_then_hatches() {
        for (soil, boosted) in [("dirt", false), ("moss_block", true)] {
            let hatch_time = if boosted {
                SNIFFER_BOOSTED_HATCH_TIME
            } else {
                SNIFFER_HATCH_TIME
            };
            let mut world = world_on(soil);
            world.context().random = LegacyRandom::new(42);
            let mut expected = LegacyRandom::new(42);
            // Placement: 3009 when boosted, a tick at a third of the hatch time + 0..299.
            world.set_block_default(AT, s("sniffer_egg"), UpdateFlags::ALL);
            let delay = i64::from(hatch_time / 3 + expected.next_int_bounded(300));
            assert_eq!(pending(&world, AT), Some(delay), "{soil}");
            let boost_events = if boosted {
                vec![(EGG_CRACK, 0)]
            } else {
                vec![]
            };
            assert_eq!(level_events(&world), boost_events, "{soil}");
            // Two cracks: the write (its onPlace schedules the next tick, 3009 again when
            // boosted), then the crack sound with the level random's pitch.
            let crack = sound_id("minecraft:block.sniffer_egg.crack").unwrap();
            for stage in 1..=2 {
                run_pending(&mut world);
                assert_eq!(hatch(&world), stage, "{soil}");
                let delay = i64::from(hatch_time / 3 + expected.next_int_bounded(300));
                let pitch = 0.9 + expected.next_float() * 0.2;
                assert_eq!(pending(&world, AT), Some(delay), "{soil}");
                assert_eq!(sounds(&world).last(), Some(&(crack, CRACK_VOLUME, pitch)));
            }
            assert_eq!(level_events(&world).len(), if boosted { 3 } else { 0 });
            // The hatch: the hatch sound with the level random's pitch, the egg gone (2001)
            // and a snifflet added, its yaw from another level draw.
            run_pending(&mut world);
            let hatch_sound = sound_id("minecraft:block.sniffer_egg.hatch").unwrap();
            let pitch = 0.9 + expected.next_float() * 0.2;
            assert_eq!(
                sounds(&world).last(),
                Some(&(hatch_sound, CRACK_VOLUME, pitch)),
                "{soil}"
            );
            assert!(plank_data::blocks::is_air(world.state(AT)), "{soil}");
            assert_eq!(pending(&world, AT), None, "{soil}");
            assert_eq!(entities(&world, "sniffer"), 1, "{soil}");
            let yaw = crate::entity::ai::control::wrap_degrees(expected.next_float() * 360.0);
            let type_id = crate::entity::types::type_id("minecraft:sniffer").unwrap();
            let sniffer = world
                .context_ref()
                .entities
                .iter()
                .find(|entity| entity.base.type_id == type_id)
                .unwrap();
            assert_eq!(sniffer.base.yaw, yaw, "{soil}");
            let crate::entity::EntityKind::Mob(mob) = &sniffer.kind else {
                panic!("a sniffer mob");
            };
            let age = mob.mob.ageable.unwrap().age;
            // The snifflet start; the same step may already have ticked it once.
            assert!((-48000..=-47999).contains(&age), "{soil}: {age}");
            assert_eq!(world.context_ref().random, expected, "{soil}");
        }
    }

    #[test]
    fn frogspawn_hatches() {
        let mut world = world_on("water");
        // The water source sits in a stone basin, so it does not flow while ticks run.
        for basin in [
            p(7, 63, 8),
            p(9, 63, 8),
            p(8, 63, 7),
            p(8, 63, 9),
            p(8, 62, 8),
        ] {
            world.put(basin, s("stone"));
        }
        world.context().random = LegacyRandom::new(7);
        let mut expected = LegacyRandom::new(7);
        world.set_block_default(AT, s("frogspawn"), UpdateFlags::ALL);
        // Placement schedules the half-open 3600 to 12000 delay of the level random.
        let delay =
            i64::from(expected.next_int_origin_bound(FROGSPAWN_MIN_DELAY, FROGSPAWN_MAX_DELAY));
        assert_eq!(pending(&world, AT), Some(delay));
        assert_eq!(entities(&world, "tadpole"), 0);

        // The tick hatches: the block is destroyed (2001), the sound plays, and 2 to 5
        // tadpoles are placed, each drawing three doubles and its yaw from the level random.
        run_pending(&mut world);
        assert!(plank_data::blocks::is_air(world.state(AT)));
        let hatch = sound_id("minecraft:block.frogspawn.hatch").unwrap();
        assert_eq!(sounds(&world).last(), Some(&(hatch, 1.0, 1.0)));
        assert_eq!(
            level_events(&world),
            vec![(2001, i32::from(s("frogspawn")))]
        );
        let count = expected.next_int_origin_bound(2, 6);
        for _ in 0..count {
            expected.next_double();
            expected.next_double();
            expected.next_double();
            expected.next_int_origin_bound(1, 361);
        }
        assert_eq!(entities(&world, "tadpole"), usize::try_from(count).unwrap());
        assert_eq!(world.context_ref().random, expected);
        assert!(
            !world
                .context_ref()
                .events
                .events()
                .iter()
                .any(|event| matches!(event, WorldEvent::DropResources { .. }))
        );

        // Unsupported (the water gone): the tick destroys it without hatching.
        world.put(p(8, 63, 8), s("stone"));
        world.set_block_default(AT, s("frogspawn"), UpdateFlags::ALL);
        run_pending(&mut world);
        assert!(plank_data::blocks::is_air(world.state(AT)));
        assert_eq!(entities(&world, "tadpole"), usize::try_from(count).unwrap());
    }

    /// The hatch count is the official half-open two to six draw from the
    /// seeded level random, after the placement delay draw.
    #[test]
    fn frogspawn_tadpole_count_follows_the_official_draw() {
        for seed in 0..8 {
            let mut world = world_on("water");
            for basin in [
                p(7, 63, 8),
                p(9, 63, 8),
                p(8, 63, 7),
                p(8, 63, 9),
                p(8, 62, 8),
            ] {
                world.put(basin, s("stone"));
            }
            world.context().random = LegacyRandom::new(seed);
            let mut expected = LegacyRandom::new(seed);
            world.set_block_default(AT, s("frogspawn"), UpdateFlags::ALL);
            let _delay = expected.next_int_origin_bound(FROGSPAWN_MIN_DELAY, FROGSPAWN_MAX_DELAY);
            run_pending(&mut world);
            let count = expected.next_int_origin_bound(2, 6);
            assert_eq!(
                entities(&world, "tadpole"),
                usize::try_from(count).unwrap(),
                "seed {seed}"
            );
        }
    }

    /// Each tadpole yaw is the official half-open one to 361 draw, taken
    /// after its three position doubles and in the count draw order, from
    /// the seeded level random after the placement delay draw.
    #[test]
    fn frogspawn_tadpole_yaw_follows_the_official_draw() {
        for seed in 0..8 {
            let mut world = world_on("water");
            for basin in [
                p(7, 63, 8),
                p(9, 63, 8),
                p(8, 63, 7),
                p(8, 63, 9),
                p(8, 62, 8),
            ] {
                world.put(basin, s("stone"));
            }
            world.context().random = LegacyRandom::new(seed);
            let mut expected = LegacyRandom::new(seed);
            world.set_block_default(AT, s("frogspawn"), UpdateFlags::ALL);
            let _delay = expected.next_int_origin_bound(FROGSPAWN_MIN_DELAY, FROGSPAWN_MAX_DELAY);
            run_pending(&mut world);
            let count = expected.next_int_origin_bound(2, 6);
            let mut drawn_yaws = Vec::new();
            for _ in 0..count {
                expected.next_double();
                expected.next_double();
                expected.next_double();
                drawn_yaws.push(expected.next_int_origin_bound(1, 361));
            }
            #[allow(
                clippy::cast_precision_loss,
                reason = "the yaw bound is far below float exactness"
            )]
            let mut expected_yaws: Vec<f32> = drawn_yaws.iter().map(|&yaw| yaw as f32).collect();
            expected_yaws.sort_by(f32::total_cmp);
            let type_id = crate::entity::types::type_id("minecraft:tadpole").unwrap();
            let mut yaws: Vec<f32> = world
                .context_ref()
                .entities
                .iter()
                .filter(|entity| entity.base.type_id == type_id)
                .map(|entity| entity.base.yaw)
                .collect();
            assert!(
                yaws.iter().all(|yaw| {
                    (*yaw - yaw.trunc()).abs() < f32::EPSILON && (1.0..=360.0).contains(yaw)
                }),
                "seed {seed}: {yaws:?}"
            );
            yaws.sort_by(f32::total_cmp);
            assert_eq!(yaws, expected_yaws, "seed {seed}");
            assert_eq!(world.context_ref().random, expected, "seed {seed}");
        }
    }

    /// The number of stored mobs of type `name`.
    fn entities(world: &MemoryWorld, name: &str) -> usize {
        let type_id = crate::entity::types::type_id(&format!("minecraft:{name}")).unwrap();
        world
            .context_ref()
            .entities
            .iter()
            .filter(|entity| entity.base.type_id == type_id)
            .count()
    }

    #[test]
    fn dried_ghast_cycle() {
        let ghast = |hydration: i32, waterlogged: bool| {
            sw(
                "dried_ghast",
                &[
                    ("hydration", &hydration.to_string()),
                    ("waterlogged", if waterlogged { "true" } else { "false" }),
                ],
            )
        };
        let mut world = world_on("stone");
        world.put(AT, ghast(0, false));
        let mut random = SimpleRandom::new(1);
        // Dry at hydration 0: a random tick schedules nothing.
        eggs_random_tick(&mut world, &mut random);
        assert_eq!(pending(&world, AT), None);

        // Waterlogged: the random tick schedules 5000, once.
        world.put(AT, ghast(0, true));
        eggs_random_tick(&mut world, &mut random);
        assert_eq!(pending(&world, AT), Some(i64::from(DRIED_GHAST_DELAY)));
        world.set_game_time(100);
        eggs_random_tick(&mut world, &mut random);
        assert_eq!(
            pending(&world, AT),
            Some(i64::from(DRIED_GHAST_DELAY) - 100)
        );

        // Each tick raises the hydration with the transition sound, up to 3.
        let transition = sound_id("minecraft:block.dried_ghast.transition").unwrap();
        for level in 1..=3 {
            run_pending(&mut world);
            assert_eq!(world.state(AT), ghast(level, true));
            assert_eq!(sounds(&world).last(), Some(&(transition, 1.0, 1.0)));
            assert_eq!(
                pending(&world, AT),
                None,
                "the tick does not schedule itself"
            );
            eggs_random_tick(&mut world, &mut random);
        }
        assert_eq!(sounds(&world).len(), 3);

        // At 3 the next tick hatches: the block is removed, a baby happy ghast appears at its
        // bottom centre facing the block's facing (north is 180 degrees) and the spawn sound
        // plays.
        run_pending(&mut world);
        // `removeBlock` leaves the fluid of a waterlogged block: the water source stays and
        // the ghastling spawns in it.
        assert_eq!(world.state(AT), s("water"));
        assert_eq!(entities(&world, "happy_ghast"), 1);
        let spawn = sound_id("minecraft:entity.ghastling.spawn").unwrap();
        assert_eq!(sounds(&world).last(), Some(&(spawn, 1.0, 1.0)));
        let type_id = crate::entity::types::type_id("minecraft:happy_ghast").unwrap();
        let ghastling = world
            .context_ref()
            .entities
            .iter()
            .find(|entity| entity.base.type_id == type_id)
            .unwrap();
        assert_eq!(ghastling.base.pos.x, 8.5);
        assert_eq!(ghastling.base.pos.z, 8.5);
        // The float goal of the first tick may lift it out of the water a little.
        assert!(
            (64.0..=64.1).contains(&ghastling.base.pos.y),
            "{}",
            ghastling.base.pos.y
        );
        let crate::entity::EntityKind::Mob(mob) = &ghastling.kind else {
            panic!("a happy ghast mob");
        };
        assert!(mob.is_baby());

        // Out of the water it dries back down, without sounds; random ticks keep scheduling
        // while the hydration is above 0.
        let mut world = world_on("stone");
        world.put(AT, ghast(3, false));
        for level in (0..3).rev() {
            eggs_random_tick(&mut world, &mut random);
            run_pending(&mut world);
            assert_eq!(world.state(AT), ghast(level, false));
        }
        assert_eq!(pending(&world, AT), None, "dry at 0: nothing more");
        assert!(sounds(&world).is_empty());
    }

    /// A hydration step of a dried ghast, up or down, posts `BLOCK_CHANGE` with the state it
    /// had; the hatch and a dry ghast post no change.
    #[test]
    fn dried_ghast_hydration_steps_post_block_change() {
        use crate::world::game_event::{GameEvent, block_center};

        let ghast = |hydration: i32, waterlogged: bool| {
            sw(
                "dried_ghast",
                &[
                    ("hydration", &hydration.to_string()),
                    ("waterlogged", if waterlogged { "true" } else { "false" }),
                ],
            )
        };
        for (old, new) in [
            (ghast(0, true), ghast(1, true)),
            (ghast(2, true), ghast(3, true)),
            (ghast(3, false), ghast(2, false)),
            (ghast(1, false), ghast(0, false)),
        ] {
            let mut world = world_on("stone");
            world.put(AT, old);
            world.listen(AT, 16);
            tick(&mut world, old, AT);
            assert_eq!(world.state(AT), new);
            let posts = world.take_game_events();
            assert_eq!(posts.len(), 1, "{posts:?}");
            assert_eq!(posts[0].event, GameEvent::BLOCK_CHANGE);
            assert_eq!(posts[0].origin, block_center(AT));
            assert_eq!(posts[0].context.source, None);
            assert_eq!(posts[0].context.affected_state, Some(old));
        }
        for old in [ghast(0, false), ghast(3, true)] {
            let mut world = world_on("stone");
            world.put(AT, old);
            world.listen(AT, 16);
            tick(&mut world, old, AT);
            let posts = world.take_game_events();
            assert!(
                posts
                    .iter()
                    .all(|post| post.event != GameEvent::BLOCK_CHANGE),
                "{posts:?}"
            );
        }
    }

    /// The dried ghast's random tick (called directly: the families route only turtle eggs'
    /// random ticks here).
    fn eggs_random_tick(world: &mut MemoryWorld, random: &mut SimpleRandom) {
        let state = world.state(AT);
        random_tick(world, state, AT, random);
    }
}
