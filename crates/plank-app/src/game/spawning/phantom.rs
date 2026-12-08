//! The phantom spawner (M11c1 PH): Paper's rewrite of `PhantomSpawner`, ticked once per level
//! tick by [`super::custom`]. The constants are `plank_game::world::paper_defaults`'s.
//!
//! It counts down (`nextTick`); when due, the next attempt is `60 + L.nextInt(60)` seconds
//! away. Needing a sky darkening of at least 5 (always in a skyless dimension), it visits the
//! level's players in order and, for each non-spectator, non-creative one at or above the sea
//! level who sees the sky, draws in this order from the level random `L`: the local
//! difficulty against `nextFloat × 3`, then `nextInt(clamp(time since rest, 1, max))` against
//! the insomnia start, then the offsets of the spawn block (20 up plus `nextInt(15)`, east
//! `−10 + nextInt(21)`, south `−10 + nextInt(21)`), and, when that block is a valid empty
//! spawn block, the group size `1 + nextInt(difficulty id + 1)`. Each phantom of the group goes
//! through `entity.phantom_pre_spawn` (a cancel skips it, an abort ends the group), is created
//! at the block's centre with Paper's `spawningEntity` set to the player, finalized with the
//! group's shared data and added.

use plank_game::entity::mob::kinds::phantom;
use plank_game::entity::mob::kinds::zombie::valid_empty;
use plank_game::entity::mob::spawn::{self, SpawnGroupData};
use plank_game::hooks::{PhantomPreSpawn, PreSpawnDecision, SpawnReason};
use plank_game::loot::random::RandomSource;
use plank_game::world::difficulty::DifficultyInstance;
use plank_game::world::light::{MAX_LIGHT, sky_light};
use plank_game::world::paper_defaults::{
    PHANTOM_EXCLUDE_CREATIVE, PHANTOM_INSOMNIA_START_TICKS, PHANTOM_SPAWN_ATTEMPT_MAX_SECONDS,
    PHANTOM_SPAWN_ATTEMPT_MIN_SECONDS,
};
use plank_game::world::{BlockWorld, PlayerFacts};
use plank_types::{BlockPos, GameMode, Vec3};

/// The sky darkening from which phantoms spawn.
const MIN_SKY_DARKEN: i32 = 5;

/// `PhantomSpawner`'s state.
#[derive(Debug, Default)]
pub(crate) struct PhantomSpawner {
    /// `nextTick`: ticks to the next attempt.
    pub(crate) next_tick: i32,
}

impl PhantomSpawner {
    /// `tick(level, spawnEnemies)`: the number of phantoms it spawned.
    pub(crate) fn tick(
        &mut self,
        world: &mut dyn BlockWorld,
        players: &[PlayerFacts],
        spawn_enemies: bool,
    ) -> i32 {
        if !spawn_enemies || !world.context_ref().rules.spawn_phantoms {
            return 0;
        }
        self.next_tick -= 1;
        if self.next_tick > 0 {
            return 0;
        }
        let span = PHANTOM_SPAWN_ATTEMPT_MAX_SECONDS - PHANTOM_SPAWN_ATTEMPT_MIN_SECONDS + 1;
        let seconds =
            PHANTOM_SPAWN_ATTEMPT_MIN_SECONDS + world.context().random.next_int_bounded(span);
        self.next_tick += seconds * 20;
        let environment = world.context_ref().environment;
        if environment.sky_darken < MIN_SKY_DARKEN && environment.has_skylight {
            return 0;
        }
        let mut spawned = 0;
        for player in players {
            if player.spectator
                || (PHANTOM_EXCLUDE_CREATIVE && player.game_mode == GameMode::Creative)
            {
                continue;
            }
            match try_player(world, player) {
                Pass::Spawned(count) => spawned += count,
                Pass::Skip => {}
            }
        }
        spawned
    }
}

/// What one player's turn came to.
enum Pass {
    /// Nothing spawned for this player.
    Skip,
    /// This many phantoms were added.
    Spawned(i32),
}

/// The block holding `pos`.
#[allow(clippy::cast_possible_truncation, reason = "Mth.floor of a coordinate")]
fn block_of(pos: Vec3) -> BlockPos {
    BlockPos::new(
        pos.x.floor() as i32,
        pos.y.floor() as i32,
        pos.z.floor() as i32,
    )
}

/// One player's part of the spawner (see the module documentation).
fn try_player(world: &mut dyn BlockWorld, player: &PlayerFacts) -> Pass {
    let player_pos = block_of(player.feet);
    let environment = world.context_ref().environment;
    if environment.has_skylight
        && !(player_pos.y >= environment.sea_level
            && sky_light(world.as_dyn(), player_pos) >= MAX_LIGHT)
    {
        return Pass::Skip;
    }
    let difficulty = DifficultyInstance::at(world.as_dyn(), player_pos);
    let roll = world.context().random.next_float() * 3.0;
    if !difficulty.is_harder_than(roll) {
        return Pass::Skip;
    }
    let value = player.time_since_rest.max(1);
    if world.context().random.next_int_bounded(value) < PHANTOM_INSOMNIA_START_TICKS {
        return Pass::Skip;
    }
    let up = 20 + world.context().random.next_int_bounded(15);
    let east = -10 + world.context().random.next_int_bounded(21);
    let south = -10 + world.context().random.next_int_bounded(21);
    let spawn_pos = BlockPos::new(player_pos.x + east, player_pos.y + up, player_pos.z + south);
    if !valid_empty(world.as_dyn(), spawn_pos) {
        return Pass::Skip;
    }
    let group_size = 1 + world.context().random.next_int_bounded(difficulty.base + 1);
    let mut group = SpawnGroupData::default();
    let mut spawned = 0;
    for _ in 0..group_size {
        let decision = {
            let context = world.context_ref();
            if context.hooks.active() {
                context.hooks.phantom_pre_spawn(
                    context.hook_scope(),
                    &PhantomPreSpawn {
                        pos: Vec3::new(
                            f64::from(spawn_pos.x),
                            f64::from(spawn_pos.y),
                            f64::from(spawn_pos.z),
                        ),
                        player: player.entity_id,
                    },
                )
            } else {
                PreSpawnDecision::Allow
            }
        };
        match decision {
            PreSpawnDecision::Allow => {}
            PreSpawnDecision::Cancel => continue,
            PreSpawnDecision::Abort => break,
        }
        let Some(type_id) = plank_game::entity::types::type_id("minecraft:phantom") else {
            break;
        };
        let at = Vec3::new(
            f64::from(spawn_pos.x) + 0.5,
            f64::from(spawn_pos.y),
            f64::from(spawn_pos.z) + 0.5,
        );
        let mut entity = spawn::create(world, type_id, at);
        entity.base.yaw = 0.0;
        entity.base.old_yaw = 0.0;
        entity.base.pitch = 0.0;
        if let plank_game::entity::EntityKind::Mob(mob) = &mut entity.kind {
            mob.mob.body.head_yaw = 0.0;
            mob.mob.body.body_yaw = 0.0;
            if let Some(data) = phantom::data_mut(&mut mob.species) {
                data.spawning_entity = Some(player.uuid);
            }
        }
        spawn::finalize_with(
            world,
            &mut entity,
            SpawnReason::Natural,
            &mut group,
            difficulty,
        );
        if spawn::add_mob(world, entity, SpawnReason::Natural).is_some() {
            spawned += 1;
        }
    }
    Pass::Spawned(spawned)
}

#[cfg(test)]
mod tests;
