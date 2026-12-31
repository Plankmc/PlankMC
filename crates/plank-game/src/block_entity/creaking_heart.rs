//! Creaking hearts (M11c2 CK): the live state of a `minecraft:creaking_heart` block entity,
//! its ticker, the creaking it protects and the resin trail it spreads.
//!
//! The heart links to one creaking by UUID (saved `creaking`). While the block state is not
//! uprooted it ticks every tick: it updates its comparator signal from the distance to the
//! creaking, runs its hurt emitter (the 100-tick sound and particle show after a hit), and
//! every 20 to 25 ticks it refreshes its block state and either spawns a protector (awake,
//! monsters spawning, not peaceful, a player within 32) or checks the linked one (removed
//! when the day comes and it is not persistent, more than 34 blocks away or stuck in a
//! player).
//!
//! A hit on the creaking runs [`creaking_hurt`]: the heart draws its clump count and spreads
//! resin clumps over the pale oak logs around it. Removing the heart removes the protector:
//! torn down on a plain removal, killed with the twitch death for a player or an explosion.
//!
//! Draws: the spawn attempts and their position (`L`), the resin spread's shuffled directions
//! (`L`), the hurt emitter's particles (`L`), the state update interval (`L.nextInt(5)`).

use plank_nbt::Compound;
use plank_types::{BlockPos, Vec3};

use super::{LiveState, with_live_ticking};
use crate::blocks::creaking_heart::{AWAKE, PALE_OAK_LOGS, STATE, UPROOTED, heart_state};
use crate::blocks::families::state::{dir_name, get_bool, in_static_tag, with, with_bool};
use crate::entity::mob::kinds::creaking;
use crate::entity::mob::spawn;
use crate::entity::{EntityKind, EntityRef};
use crate::hooks::SpawnReason;
use crate::loot::random::{LegacyRandom, RandomSource};
use crate::world::events::SoundSource;
use crate::world::flags::UpdateFlags;
use crate::world::game_event::events::{GameEvent, GameEventContext};
use crate::world::{BlockWorld, Direction, block_id};

/// `CreakingHeartBlockEntity.PLAYER_DETECTION_RANGE`.
pub const PLAYER_DETECTION_RANGE: f64 = 32.0;
/// `CreakingHeartBlockEntity.CREAKING_ROAMING_RADIUS`.
pub const CREAKING_ROAMING_RADIUS: i32 = 32;
/// `CreakingHeartBlockEntity.DISTANCE_CREAKING_TOO_FAR`.
pub const DISTANCE_CREAKING_TOO_FAR: f64 = 34.0;
/// `CreakingHeartBlockEntity.SPAWN_RANGE_XZ`.
pub const SPAWN_RANGE_XZ: i32 = 16;
/// `CreakingHeartBlockEntity.SPAWN_RANGE_Y`.
pub const SPAWN_RANGE_Y: i32 = 8;
/// `CreakingHeartBlockEntity.ATTEMPTS_PER_SPAWN`.
pub const ATTEMPTS_PER_SPAWN: i32 = 5;
/// `CreakingHeartBlockEntity.UPDATE_TICKS`.
pub const UPDATE_TICKS: i32 = 20;
/// `CreakingHeartBlockEntity.UPDATE_TICKS_VARIANCE`.
pub const UPDATE_TICKS_VARIANCE: i32 = 5;
/// `CreakingHeartBlockEntity.HURT_CALL_TOTAL_TICKS`.
pub const HURT_CALL_TOTAL_TICKS: i32 = 100;
/// `CreakingHeartBlockEntity.NUMBER_OF_HURT_CALLS`.
pub const NUMBER_OF_HURT_CALLS: i32 = 10;
/// `CreakingHeartBlockEntity.HURT_CALL_INTERVAL`.
pub const HURT_CALL_INTERVAL: i32 = 10;
/// `CreakingHeartBlockEntity.MAX_DEPTH`.
pub const MAX_DEPTH: usize = 2;
/// `CreakingHeartBlockEntity.MAX_COUNT`.
pub const MAX_COUNT: usize = 64;
/// `CreakingHeartBlockEntity.TICKS_GRACE_PERIOD`.
pub const TICKS_GRACE_PERIOD: i64 = 30;
/// The saved key of the linked creaking.
pub const CREAKING: &str = "creaking";
/// `MultifaceBlock.WATERLOGGED`.
const WATERLOGGED: &str = "waterlogged";
/// The resin clump block.
pub const RESIN_CLUMP: &str = "minecraft:resin_clump";

/// A creaking heart's own live keys and its transient tick state.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CreakingHeartLive {
    /// The linked creaking's UUID (`creaking`).
    pub creaking: Option<u128>,
    /// Whether the link names a live creaking of this session (`Either.left`); a loaded or
    /// lost link waits for [`TICKS_GRACE_PERIOD`] before it is cleared.
    pub linked_live: bool,
    /// `ticksExisted`.
    pub ticks_existed: i64,
    /// `ticker`: ticks to the next state update (negative: due).
    pub ticker: i32,
    /// `emitter`: ticks of the hurt show left.
    pub emitter: i32,
    /// `emitterTarget`: where the hurt sound travels from.
    pub emitter_target: Option<Vec3>,
    /// `outputSignal`: the comparator value last set.
    pub output_signal: i32,
}

impl CreakingHeartLive {
    /// `loadAdditional`: the saved creaking UUID (a loaded link is not live).
    pub fn decode(nbt: &Compound) -> Self {
        let creaking = nbt.int_array(CREAKING).and_then(|parts| match parts {
            [a, b, c, d] => Some(parts_uuid([*a, *b, *c, *d])),
            _ => None,
        });
        let mut live = Self {
            creaking,
            ..Self::default()
        };
        if live.creaking.is_some() {
            live.linked_live = false;
            live.ticks_existed = 0;
        }
        live
    }

    /// `saveAdditional`: the creaking UUID when linked.
    pub fn encode(&self, nbt: &mut Compound) {
        match self.creaking {
            Some(uuid) => {
                nbt.insert(CREAKING, crate::entity::item::uuid_tag(uuid));
            }
            None => {
                nbt.remove(CREAKING);
            }
        }
    }

    /// `clearCreakingInfo`.
    fn clear_creaking(&mut self) {
        self.creaking = None;
        self.linked_live = false;
    }
}

/// A four-int UUID tag as a `u128`.
fn parts_uuid(parts: [i32; 4]) -> u128 {
    parts.into_iter().fold(0u128, |acc, part| {
        (acc << 32) | u128::from(part.cast_unsigned())
    })
}

/// `Vec3.atCenterOf(pos)`.
fn center(pos: BlockPos) -> Vec3 {
    Vec3::new(
        f64::from(pos.x) + 0.5,
        f64::from(pos.y) + 0.5,
        f64::from(pos.z) + 0.5,
    )
}

/// `Vec3.atBottomCenterOf(pos)`.
fn bottom_center(pos: BlockPos) -> Vec3 {
    Vec3::new(
        f64::from(pos.x) + 0.5,
        f64::from(pos.y),
        f64::from(pos.z) + 0.5,
    )
}

/// Runs `f` with the level random taken out (a block entity tick is not inside the level's
/// borrow of it).
fn with_random<R>(
    world: &mut dyn BlockWorld,
    f: impl FnOnce(&mut dyn BlockWorld, &mut LegacyRandom) -> R,
) -> R {
    let mut random = world.context_ref().random.clone();
    let result = f(world, &mut random);
    world.context().random = random;
    result
}

/// The ticker of a creaking heart block entity (only registered while its state is not
/// uprooted).
pub fn ticker(world: &mut dyn BlockWorld, pos: BlockPos) {
    with_random(world, |world, random| {
        with_live_ticking(world, pos, |world, live| {
            let LiveState::CreakingHeart(heart) = &mut live.state else {
                return;
            };
            server_tick(world, pos, heart, random);
        });
    });
}

/// `CreakingHeartBlockEntity.serverTick`.
fn server_tick(
    world: &mut dyn BlockWorld,
    pos: BlockPos,
    heart: &mut CreakingHeartLive,
    random: &mut LegacyRandom,
) {
    heart.ticks_existed += 1;
    let state = world.state(pos);
    let signal = compute_analog_output_signal(world, pos, heart);
    if heart.output_signal != signal {
        heart.output_signal = signal;
        crate::redstone::signal::update_neighbour_for_output_signal(world, pos, block_id(state));
    }
    tick_emitter(world, pos, heart, random);
    let due = heart.ticker < 0;
    heart.ticker -= 1;
    if !due {
        return;
    }
    heart.ticker = random.next_int_bounded(UPDATE_TICKS_VARIANCE) + UPDATE_TICKS;
    let updated = update_creaking_state(world, state, pos, heart);
    if updated != state {
        world.set_block_default(pos, updated, UpdateFlags::ALL);
        if heart_state(updated) == UPROOTED {
            return;
        }
    }
    tick_protector(world, pos, heart, random, updated);
}

/// The hurt emitter of `serverTick`: the sound travelling towards the creaking every 10
/// ticks for 50 ticks of the 100, and its particle draws.
fn tick_emitter(
    world: &mut dyn BlockWorld,
    pos: BlockPos,
    heart: &mut CreakingHeartLive,
    random: &mut LegacyRandom,
) {
    if heart.emitter <= 0 {
        return;
    }
    if heart.emitter > 50 {
        emit_particles(world, pos, heart, 1, true, random);
        emit_particles(world, pos, heart, 1, false, random);
    }
    if heart.emitter % HURT_CALL_INTERVAL == 0
        && let Some(target) = heart.emitter_target
    {
        if let Some(id) = protector(world, heart) {
            heart.emitter_target = Some(entity_center(world, id).unwrap_or(target));
        }
        let emitter_target = heart.emitter_target.unwrap_or(target);
        let heart_position = center(pos);
        #[allow(clippy::cast_precision_loss, reason = "the emitter count")]
        let progress = 0.2 + 0.8 * (HURT_CALL_TOTAL_TICKS - heart.emitter) as f32 / 100.0;
        let progress = f64::from(progress);
        // `heartPosition.subtract(target).scale(progress).add(target)`.
        let sound_location = Vec3::new(
            emitter_target.x + (heart_position.x - emitter_target.x) * progress,
            emitter_target.y + (heart_position.y - emitter_target.y) * progress,
            emitter_target.z + (heart_position.z - emitter_target.z) * progress,
        );
        #[allow(
            clippy::cast_possible_truncation,
            reason = "Java's Mth.floor of a sound position"
        )]
        let sound_pos = BlockPos::new(
            sound_location.x.floor() as i32,
            sound_location.y.floor() as i32,
            sound_location.z.floor() as i32,
        );
        #[allow(clippy::cast_precision_loss, reason = "the emitter count")]
        let volume = heart.emitter as f32 / 2.0 / 100.0 + 0.5;
        play_sound(
            world,
            sound_pos,
            "minecraft:block.creaking_heart.hurt",
            volume,
        );
    }
    heart.emitter -= 1;
}

/// The spawn or the protector check of `serverTick`, after the state update.
fn tick_protector(
    world: &mut dyn BlockWorld,
    pos: BlockPos,
    heart: &mut CreakingHeartLive,
    random: &mut LegacyRandom,
    updated: u16,
) {
    if heart.creaking.is_none() {
        if heart_state(updated) == AWAKE
            && spawning_monsters(world)
            && world.context_ref().environment.difficulty != 0
            && nearest_player(world, pos, PLAYER_DETECTION_RANGE).is_some()
            && let Some(id) = spawn_protector(world, pos, random)
        {
            let uuid = world
                .context_ref()
                .entities
                .get(id)
                .map_or(0, |entity| entity.base.uuid);
            heart.creaking = Some(uuid);
            heart.linked_live = true;
            // The creaking's spawn sound, then the heart's.
            {
                let mut players = crate::entity::players::NoPlayers;
                let mut cx = crate::entity::mob::MobCtx {
                    world: &mut *world,
                    players: &mut players,
                    id,
                };
                if let Some(sound) =
                    crate::entity::mob::sounds::sound_id("minecraft:entity.creaking.spawn")
                {
                    // `makeSound` draws the voice pitch (two entity random floats).
                    let pitch = crate::entity::mob::sounds::voice_pitch(&mut cx);
                    cx.sound(sound, 1.0, pitch);
                }
            }
            play_sound(world, pos, "minecraft:block.creaking_heart.spawn", 1.0);
            world.context().block_entities.set_changed(pos);
        }
    } else if let Some(id) = protector(world, heart) {
        let active = world.context_ref().environment.creaking_active;
        let persistent = world.context_ref().entities.get(id).is_some_and(
            |entity| matches!(&entity.kind, EntityKind::Mob(mob) if mob.mob.persistence_required),
        );
        if (!active && !persistent)
            || distance_to_creaking(world, pos, id) > DISTANCE_CREAKING_TOO_FAR
            || player_is_stuck_in_you(world, id)
        {
            remove_protector(world, pos, heart, None);
        }
    }
}

/// The nearest player within `range` of `pos`, spectators left out (`getNearestPlayer(..., false)`).
fn nearest_player(world: &dyn BlockWorld, pos: BlockPos, range: f64) -> Option<i32> {
    let mut best: Option<(f64, i32)> = None;
    let (x, y, z) = (f64::from(pos.x), f64::from(pos.y), f64::from(pos.z));
    for facts in world.players() {
        if facts.spectator {
            continue;
        }
        let (dx, dy, dz) = (facts.feet.x - x, facts.feet.y - y, facts.feet.z - z);
        let distance = dx * dx + dy * dy + dz * dz;
        if distance < range * range && best.is_none_or(|(nearest, _)| distance < nearest) {
            best = Some((distance, facts.entity_id));
        }
    }
    best.map(|(_, id)| id)
}

/// `ServerLevel.isSpawningMonsters`: both game rules on.
fn spawning_monsters(world: &dyn BlockWorld) -> bool {
    let rules = world.context_ref().rules;
    rules.spawn_mobs && rules.spawn_monsters
}

/// `CreakingHeartBlockEntity.updateCreakingState`.
fn update_creaking_state(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    heart: &CreakingHeartLive,
) -> u16 {
    if !has_required_logs(world.as_dyn(), state, pos) && heart.creaking.is_none() {
        return with(state, STATE, UPROOTED);
    }
    let active = world.context_ref().environment.creaking_active;
    with(state, STATE, if active { AWAKE } else { "dormant" })
}

/// `CreakingHeartBlock.hasRequiredLogs` (the block module owns the rule; this is the same).
fn has_required_logs(world: &dyn BlockWorld, state: u16, pos: BlockPos) -> bool {
    crate::blocks::creaking_heart::has_required_logs(world, state, pos)
}

/// `distanceToCreaking`: the creaking's distance to the heart's bottom centre, 0 without one.
fn distance_to_creaking(world: &dyn BlockWorld, pos: BlockPos, id: i32) -> f64 {
    let Some(entity) = world.context_ref().entities.get(id) else {
        return 0.0;
    };
    let at = bottom_center(pos);
    let (dx, dy, dz) = (
        entity.base.pos.x - at.x,
        entity.base.pos.y - at.y,
        entity.base.pos.z - at.z,
    );
    (dx * dx + dy * dy + dz * dz).sqrt()
}

/// The centre of the creaking's box.
fn entity_center(world: &dyn BlockWorld, id: i32) -> Option<Vec3> {
    let box_ = world.context_ref().entities.get(id)?.base.bounding_box();
    Some(Vec3::new(
        f64::midpoint(box_[0], box_[3]),
        f64::midpoint(box_[1], box_[4]),
        f64::midpoint(box_[2], box_[5]),
    ))
}

/// `Creaking.playerIsStuckInYou`: a player's eye inside the creaking's box five times in a
/// row.
fn player_is_stuck_in_you(world: &mut dyn BlockWorld, id: i32) -> bool {
    let (players, box_, counter) = {
        let Some(entity) = world.context_ref().entities.get(id) else {
            return false;
        };
        let box_ = entity.base.bounding_box();
        let EntityKind::Mob(mob) = &entity.kind else {
            return false;
        };
        let players: Vec<EntityRef> = mob
            .ai
            .as_deref()
            .and_then(|ai| ai.brain.as_deref())
            .map_or_else(Vec::new, |brain| {
                brain
                    .memories
                    .entities(crate::entity::ai::brain::memory::MemoryId::NearestPlayers)
                    .to_vec()
            });
        let counter = mob
            .species
            .creaking()
            .map_or(0, |data| data.player_stuck_counter);
        (players, box_, counter)
    };
    let mut counter = counter;
    if players.is_empty() {
        counter = 0;
    } else {
        let eyes = world
            .players()
            .iter()
            .map(|facts| (facts.entity_id, facts.eyes))
            .collect::<Vec<_>>();
        for player in players {
            let EntityRef::Player(player_id) = player else {
                continue;
            };
            let Some((_, eye)) = eyes.iter().find(|(id, _)| *id == player_id) else {
                continue;
            };
            if contains(&box_, *eye) {
                counter += 1;
                set_stuck_counter(world, id, counter);
                return counter > creaking::MAX_PLAYER_STUCK_COUNTER;
            }
        }
        counter = 0;
    }
    set_stuck_counter(world, id, counter);
    false
}

/// Writes the creaking's player stuck counter.
fn set_stuck_counter(world: &mut dyn BlockWorld, id: i32, counter: i32) {
    if let Some(EntityKind::Mob(mob)) = world.context().entities.get_mut(id).map(|e| &mut e.kind)
        && let Some(data) = mob.species.creaking_mut()
    {
        data.player_stuck_counter = counter;
    }
}

/// `AABB.contains(Vec3)`: inside, the maximum exclusive.
fn contains(box_: &[f64; 6], point: Vec3) -> bool {
    point.x >= box_[0]
        && point.x < box_[3]
        && point.y >= box_[1]
        && point.y < box_[4]
        && point.z >= box_[2]
        && point.z < box_[5]
}

/// `computeAnalogOutputSignal`: 15 − floor(distance clamped to 32 / 32 × 15) with a protector,
/// 0 without one.
fn compute_analog_output_signal(
    world: &mut dyn BlockWorld,
    pos: BlockPos,
    heart: &mut CreakingHeartLive,
) -> i32 {
    let Some(id) = protector(world, heart) else {
        return 0;
    };
    let distance = distance_to_creaking(world.as_dyn(), pos, id);
    let scaled = distance.clamp(0.0, f64::from(CREAKING_ROAMING_RADIUS))
        / f64::from(CREAKING_ROAMING_RADIUS);
    #[allow(
        clippy::cast_possible_truncation,
        reason = "Java's (int) of a value below 15"
    )]
    let value = 15 - (scaled * 15.0).floor() as i32;
    value
}

/// `getCreakingProtector`: the linked creaking's entity id, resolving the saved UUID.
fn protector(world: &mut dyn BlockWorld, heart: &mut CreakingHeartLive) -> Option<i32> {
    let uuid = heart.creaking?;
    let found = world
        .context_ref()
        .entities
        .iter()
        .find(|entity| {
            entity.base.uuid == uuid
                && matches!(&entity.kind, EntityKind::Mob(mob) if matches!(mob.species, crate::entity::mob::species::Species::Creaking(_)))
        })
        .map(|entity| entity.base.id);
    if let Some(id) = found {
        heart.linked_live = true;
        return Some(id);
    }
    if heart.linked_live {
        heart.linked_live = false;
        heart.ticks_existed = 0;
    } else if heart.ticks_existed >= TICKS_GRACE_PERIOD {
        heart.clear_creaking();
    }
    None
}

/// `isProtector(creaking)`: the heart at `pos` links to creaking `id`.
pub fn is_protector(world: &mut dyn BlockWorld, pos: BlockPos, id: i32) -> bool {
    with_heart(world, pos, |world, heart| {
        protector(world, heart) == Some(id)
    })
    .unwrap_or(false)
}

/// `creakingHurt()`: the heart shows the hit and spreads resin clumps.
pub fn creaking_hurt(world: &mut dyn BlockWorld, pos: BlockPos, player: i32) {
    let _ = player;
    with_random(world, |world, random| {
        with_heart(world, pos, |world, heart| {
            if heart.emitter > 0 {
                return;
            }
            emit_particles(world, pos, heart, 20, false, random);
            let state = world.state(pos);
            if heart_state(state) == AWAKE {
                let clumps = random.next_int_bounded(2) + 2;
                for _ in 0..clumps {
                    if let Some(placed) = spread_resin(world, pos, random) {
                        play_sound(world, placed, "minecraft:block.resin.place", 1.0);
                        world.post_game_event(
                            GameEvent::BLOCK_PLACE,
                            Vec3::new(
                                f64::from(placed.x) + 0.5,
                                f64::from(placed.y) + 0.5,
                                f64::from(placed.z) + 0.5,
                            ),
                            &GameEventContext::of_state(state),
                        );
                    }
                }
            }
            heart.emitter = HURT_CALL_TOTAL_TICKS;
            heart.emitter_target = heart
                .creaking
                .and_then(|uuid| {
                    world
                        .context_ref()
                        .entities
                        .iter()
                        .find(|entity| entity.base.uuid == uuid)
                        .map(|entity| entity.base.id)
                })
                .and_then(|id| entity_center(world.as_dyn(), id));
            world.context().block_entities.set_changed(pos);
        });
    });
}

/// `spreadResin`: the breadth-first search from the heart over pale oak logs, placing one
/// resin clump face; the position placed, if any.
fn spread_resin(
    world: &mut dyn BlockWorld,
    pos: BlockPos,
    random: &mut LegacyRandom,
) -> Option<BlockPos> {
    let mut queue: std::collections::VecDeque<(BlockPos, usize)> =
        std::collections::VecDeque::new();
    let mut visited: Vec<BlockPos> = Vec::new();
    queue.push_back((pos, 0));
    let mut count = 0;
    let mut placed = None;
    while let Some((current, depth)) = queue.pop_front() {
        if visited.contains(&current) {
            continue;
        }
        visited.push(current);
        let status = {
            let state = world.state(current);
            if in_static_tag(state, PALE_OAK_LOGS) {
                process_log(world, current, random, &mut placed)
            } else {
                Status::Accept
            }
        };
        match status {
            Status::Stop => break,
            Status::Accept => {}
        }
        count += 1;
        if count >= MAX_COUNT {
            break;
        }
        if depth < MAX_DEPTH {
            let mut directions = Direction::ALL;
            shuffle(&mut directions, random);
            for direction in directions {
                let neighbour = crate::world::relative(current, direction);
                if in_static_tag(world.state(neighbour), PALE_OAK_LOGS) {
                    queue.push_back((neighbour, depth + 1));
                }
            }
        }
    }
    placed
}

/// The status of a visited node (`BlockPos.TraversalNodeStatus`).
#[derive(Clone, Copy, PartialEq, Eq)]
enum Status {
    Accept,
    Stop,
}

/// The node processor of the resin spread at a log: tries each shuffled direction; air or
/// source water becomes a resin clump, an existing clump without the opposite face gets it
/// (and stops the search).
fn process_log(
    world: &mut dyn BlockWorld,
    pos: BlockPos,
    random: &mut LegacyRandom,
    placed: &mut Option<BlockPos>,
) -> Status {
    let mut directions = Direction::ALL;
    shuffle(&mut directions, random);
    for direction in directions {
        let neighbour_pos = crate::world::relative(pos, direction);
        let mut neighbour = world.state(neighbour_pos);
        let opposite = direction.opposite();
        if crate::blocks::families::state::is_air(neighbour) {
            neighbour = plank_data::default_state!(RESIN_CLUMP).unwrap_or(neighbour);
        } else if crate::blocks::families::state::is_water_source(neighbour)
            && let Some(clump) = plank_data::default_state!(RESIN_CLUMP)
        {
            neighbour = with_bool(clump, WATERLOGGED, true);
        }
        let is_clump = crate::blocks::families::state::same_block(
            neighbour,
            plank_data::default_state!(RESIN_CLUMP).unwrap_or(neighbour),
        );
        if is_clump && !get_bool(neighbour, dir_name(opposite)) {
            let updated = with_bool(neighbour, dir_name(opposite), true);
            world.set_block_default(neighbour_pos, updated, UpdateFlags::ALL);
            *placed = Some(neighbour_pos);
            return Status::Stop;
        }
    }
    Status::Accept
}

/// `Util.shuffle(list, random)`: Fisher–Yates from the end.
fn shuffle(list: &mut [Direction], random: &mut LegacyRandom) {
    for i in (2..=list.len()).rev() {
        let swap_to =
            usize::try_from(random.next_int_bounded(i32::try_from(i).unwrap_or(i32::MAX)))
                .unwrap_or(0);
        list.swap(i - 1, swap_to);
    }
}

/// `emitParticles(count, towardsCreaking)`: the draws of the trail particles (no client
/// particles in the domain, but the random stream must match vanilla).
fn emit_particles(
    world: &mut dyn BlockWorld,
    pos: BlockPos,
    heart: &CreakingHeartLive,
    count: i32,
    towards_creaking: bool,
    random: &mut LegacyRandom,
) {
    let Some(uuid) = heart.creaking else {
        return;
    };
    let Some(entity) = world
        .context_ref()
        .entities
        .iter()
        .find(|entity| entity.base.uuid == uuid)
    else {
        return;
    };
    let box_ = entity.base.bounding_box();
    let (x_size, y_size, z_size) = (box_[3] - box_[0], box_[4] - box_[1], box_[5] - box_[2]);
    let corner = Vec3::new(f64::from(pos.x), f64::from(pos.y), f64::from(pos.z));
    for _ in 0..count {
        let mut source = Vec3::new(
            box_[0] + random.next_double() * x_size,
            box_[1] + random.next_double() * y_size,
            box_[2] + random.next_double() * z_size,
        );
        let mut destination = Vec3::new(
            corner.x + random.next_double(),
            corner.y + random.next_double(),
            corner.z + random.next_double(),
        );
        if towards_creaking {
            std::mem::swap(&mut source, &mut destination);
        }
        let _ = random.next_int_bounded(40);
    }
}

/// `level.playSound(null, pos, sound, BLOCKS, volume, 1.0)`.
fn play_sound(world: &mut dyn BlockWorld, pos: BlockPos, sound: &str, volume: f32) {
    crate::redstone::interact::play_sound(
        world,
        pos,
        sound,
        SoundSource::Blocks,
        volume,
        1.0,
        None,
    );
}

/// `SpawnUtil.trySpawnMob(creaking, SPAWNER, level, pos, 5, 16, 8,
/// ON_TOP_OF_COLLIDER_NO_LEAVES, true)`: the spawned creaking's id.
fn spawn_protector(
    world: &mut dyn BlockWorld,
    pos: BlockPos,
    random: &mut LegacyRandom,
) -> Option<i32> {
    let type_id = crate::entity::types::type_id("minecraft:creaking")?;
    for _ in 0..ATTEMPTS_PER_SPAWN {
        let dx = random.next_int_between_inclusive(-SPAWN_RANGE_XZ, SPAWN_RANGE_XZ);
        let dz = random.next_int_between_inclusive(-SPAWN_RANGE_XZ, SPAWN_RANGE_XZ);
        let mut search = BlockPos::new(pos.x + dx, pos.y + SPAWN_RANGE_Y, pos.z + dz);
        if !move_to_possible_spawn_position(world.as_dyn(), SPAWN_RANGE_Y, &mut search) {
            continue;
        }
        let at = Vec3::new(
            f64::from(search.x) + 0.5,
            f64::from(search.y),
            f64::from(search.z) + 0.5,
        );
        if !no_collision_at(world.as_dyn(), type_id, at) {
            continue;
        }
        let mut entity = spawn::create(world, type_id, at);
        let rules = crate::entity::mob::placement::check_type_rule(
            world.as_dyn(),
            type_id,
            SpawnReason::Spawner,
            search,
            random,
        );
        if !rules || !crate::entity::mob::placement::check_obstruction(world.as_dyn(), &entity) {
            entity.base.removal = Some(crate::entity::RemovalReason::Discarded);
            continue;
        }
        let Some(id) = spawn::add_mob(world, entity, SpawnReason::Spawner) else {
            continue;
        };
        spawn::play_ambient_sound(world, id);
        // The block entity sets it transient (the home position).
        if let Some(EntityKind::Mob(mob)) =
            world.context().entities.get_mut(id).map(|e| &mut e.kind)
            && let Some(data) = mob.species.creaking_mut()
        {
            data.home_pos = Some(pos);
        }
        // `broadcastEntityEvent(spawnedCreaking, 60)`: the spawn poof.
        let mut players = crate::entity::players::NoPlayers;
        let mut cx = crate::entity::mob::MobCtx {
            world: &mut *world,
            players: &mut players,
            id,
        };
        // The home position is synched home_pos data: the client needs it.
        creaking::sync_cx(&mut cx);
        cx.game_event(GameEvent::ENTITY_PLACE);
        cx.entity_event(60);
        return Some(id);
    }
    None
}

/// `EntityType.getSpawnAABB(x, y, z)`: the type's box at a position.
fn spawn_aabb(type_id: i32, at: Vec3) -> [f64; 6] {
    let (width, height, _) = crate::entity::types::info(type_id).map_or((0.0, 0.0, 0.0), |info| {
        (info.width, info.height, info.eye_height)
    });
    let half = f64::from(width) / 2.0;
    [
        at.x - half,
        at.y,
        at.z - half,
        at.x + half,
        at.y + f64::from(height),
        at.z + half,
    ]
}

/// `level.noCollision(entityType.getSpawnAABB(...))`.
fn no_collision_at(world: &dyn BlockWorld, type_id: i32, at: Vec3) -> bool {
    let aabb = spawn_aabb(type_id, at);
    crate::entity::physics::collide::no_collision(
        world,
        &aabb,
        &crate::entity::physics::shapes::CollisionContext::empty(),
    )
}

/// `SpawnUtil.moveToPossibleSpawnPosition` with `ON_TOP_OF_COLLIDER_NO_LEAVES`.
fn move_to_possible_spawn_position(
    world: &dyn BlockWorld,
    spawn_range_y: i32,
    search: &mut BlockPos,
) -> bool {
    let mut above = *search;
    let mut above_state = world.state(above);
    // Java: `for (y = spawnRangeY; y >= -spawnRangeY; y--)`.
    for _ in (-spawn_range_y..=spawn_range_y).rev() {
        *search = BlockPos::new(search.x, search.y - 1, search.z);
        above = BlockPos::new(search.x, search.y + 1, search.z);
        let current = world.state(*search);
        if can_spawn_on(world, *search, current, above, above_state) {
            *search = BlockPos::new(search.x, search.y + 1, search.z);
            return true;
        }
        above_state = current;
    }
    false
}

/// `ON_TOP_OF_COLLIDER_NO_LEAVES`: the block above has no collision and the block below is a
/// full upward face and not leaves.
fn can_spawn_on(
    world: &dyn BlockWorld,
    pos: BlockPos,
    state: u16,
    above: BlockPos,
    above_state: u16,
) -> bool {
    let _ = (world, pos, above);
    crate::blocks::support::collision_shape(above_state).is_empty()
        && !in_static_tag(state, "minecraft:leaves")
        && crate::blocks::support::is_face_full(
            crate::blocks::support::collision_shape(state),
            Direction::Up,
        )
}

// =============================================================================================
// The block entity's public parts
// =============================================================================================

/// `getAnalogOutputSignal` of the live heart at `pos` (0 when it is not live).
pub fn output_signal(world: &mut dyn BlockWorld, pos: BlockPos) -> i32 {
    let Some(live) = world.context_ref().block_entities.get(pos) else {
        return 0;
    };
    match &live.state {
        LiveState::CreakingHeart(heart) => heart.output_signal,
        _ => 0,
    }
}

/// [`with_live`](super::with_live) of the heart at `pos`, exposing its own state.
pub fn with_heart<R>(
    world: &mut dyn BlockWorld,
    pos: BlockPos,
    f: impl FnOnce(&mut dyn BlockWorld, &mut CreakingHeartLive) -> R,
) -> Option<R> {
    let mut f = Some(f);
    if let Some(result) = super::with_live(world, pos, |world, live| {
        let LiveState::CreakingHeart(heart) = &mut live.state else {
            return None;
        };
        Some((f.take()?)(world, heart))
    })
    .flatten()
    {
        return Some(result);
    }
    // The block is already gone from the state (a removal's side effects run after the
    // write): the saved NBT is still there, and its keys are current (write-through).
    let entity = world.block_entity(pos).cloned()?;
    let mut heart = CreakingHeartLive::decode(&entity.nbt);
    Some((f.take()?)(world, &mut heart))
}

/// `removeProtector(source)`: tears the linked creaking down (no source) or kills it.
pub fn remove_protector(
    world: &mut dyn BlockWorld,
    pos: BlockPos,
    heart: &mut CreakingHeartLive,
    source: Option<&crate::living::damage::DamageSource>,
) {
    if let Some(id) = protector(world, heart) {
        match source {
            None => creaking::tear_down(world, id),
            Some(source) => {
                creaking::creaking_death_effects(world, id, source);
                creaking::set_tearing_down(world, id);
                if let Some(EntityKind::Mob(mob)) =
                    world.context().entities.get_mut(id).map(|e| &mut e.kind)
                {
                    mob.living.health = 0.0;
                }
            }
        }
        heart.clear_creaking();
        world.context().block_entities.set_changed(pos);
    }
}

#[cfg(test)]
mod tests {
    use plank_types::Vec3;

    use super::*;
    use crate::block_entity::ensure;
    use crate::blocks::creaking_heart::{AXIS, NATURAL};
    use crate::living::damage::DamageSource;
    use crate::world::be_tickers;
    use crate::world::memory::MemoryWorld;

    const AXIS_Y_AWAKE: &[(&str, &str)] = &[(AXIS, "y"), (STATE, AWAKE), (NATURAL, "false")];

    fn heart_block(properties: &[(&str, &str)]) -> u16 {
        plank_data::blocks::block(crate::blocks::creaking_heart::NAME)
            .unwrap()
            .state_with(properties)
            .unwrap()
    }

    fn kind() -> u32 {
        plank_data::registry::static_registry("minecraft:block_entity_type")
            .unwrap()
            .id_of("minecraft:creaking_heart")
            .unwrap()
    }

    fn stone() -> u16 {
        plank_data::blocks::default_state("minecraft:stone").unwrap()
    }

    fn log() -> u16 {
        plank_data::blocks::block("minecraft:pale_oak_log")
            .unwrap()
            .state_with(&[("axis", "y")])
            .unwrap()
    }

    /// A flat stone floor, the heart between two pale oak logs at night (or not), a player
    /// 8 blocks east and the heart's block entity with its ticker.
    fn world_with_heart(active: bool) -> (MemoryWorld, BlockPos) {
        let mut world = MemoryWorld::new();
        let pos = BlockPos::new(0, 64, 0);
        for x in -20..=20 {
            for z in -20..=20 {
                world.put(BlockPos::new(x, 63, z), stone());
            }
        }
        world.put(BlockPos::new(0, 63, 0), log());
        world.put(BlockPos::new(0, 65, 0), log());
        world.put(pos, heart_block(AXIS_Y_AWAKE));
        world.put_block_entity(
            pos,
            plank_world::BlockEntity::new_at(kind(), 0, 64, 0).unwrap(),
        );
        world.context().tickers.add(pos, kind());
        world.fill_sky_light(0);
        world.context().environment.creaking_active = active;
        world.context().environment.day_time = if active { 18_000 } else { 6_000 };
        world.context().environment.difficulty = 2;
        world.add_player(crate::world::PlayerFacts::standing(
            100,
            Vec3::new(8.5, 64.0, 0.5),
        ));
        (world, pos)
    }

    /// Runs the block-entity tickers `count` times.
    fn tick(world: &mut MemoryWorld, count: usize) {
        for _ in 0..count {
            be_tickers::run(world);
        }
    }

    fn creakings(world: &MemoryWorld) -> Vec<i32> {
        world
            .context_ref()
            .entities
            .iter()
            .filter(|entity| {
                matches!(&entity.kind, EntityKind::Mob(mob) if matches!(mob.species, crate::entity::mob::species::Species::Creaking(_)))
            })
            .map(|entity| entity.base.id)
            .collect()
    }

    fn linked(world: &mut MemoryWorld, pos: BlockPos) -> Option<u128> {
        with_heart(world, pos, |_, heart| heart.creaking).flatten()
    }

    #[test]
    fn spawn_gates() {
        let (mut world, pos) = world_with_heart(true);
        let mut random = crate::loot::random::LegacyRandom::new(0);
        let dx = random.next_int_between_inclusive(-SPAWN_RANGE_XZ, SPAWN_RANGE_XZ);
        let dz = random.next_int_between_inclusive(-SPAWN_RANGE_XZ, SPAWN_RANGE_XZ);
        let mut search = BlockPos::new(pos.x + dx, pos.y + SPAWN_RANGE_Y, pos.z + dz);
        assert!(
            move_to_possible_spawn_position(&world, SPAWN_RANGE_Y, &mut search),
            "position from {dx},{dz}"
        );
        let at = Vec3::new(
            f64::from(search.x) + 0.5,
            f64::from(search.y),
            f64::from(search.z) + 0.5,
        );
        let type_id = crate::entity::types::type_id("minecraft:creaking").unwrap();
        assert!(
            no_collision_at(&world, type_id, at),
            "collision at {search:?}"
        );
        let mut l = crate::loot::random::LegacyRandom::new(0);
        assert!(
            crate::entity::mob::placement::check_type_rule(
                &world,
                type_id,
                SpawnReason::Spawner,
                search,
                &mut l
            ),
            "rule at {search:?}"
        );
        let entity = spawn::create(&mut world, type_id, at);
        assert!(
            crate::entity::mob::placement::check_obstruction(&world, &entity),
            "obstruction"
        );
        assert!(
            spawn::add_mob(&mut world, entity, SpawnReason::Spawner).is_some(),
            "added"
        );
    }

    #[test]
    fn codec_round_trips_the_creaking_uuid() {
        let mut nbt = Compound::new();
        let empty = CreakingHeartLive::decode(&nbt);
        assert_eq!(empty.creaking, None);
        empty.encode(&mut nbt);
        assert!(nbt.get(CREAKING).is_none());

        let uuid = 0x0123_4567_89ab_cdef_0123_4567_89ab_cdef;
        let heart = CreakingHeartLive {
            creaking: Some(uuid),
            linked_live: true,
            ticks_existed: 5,
            ..CreakingHeartLive::default()
        };
        heart.encode(&mut nbt);
        let decoded = CreakingHeartLive::decode(&nbt);
        assert_eq!(decoded.creaking, Some(uuid));
        // A loaded link is not live.
        assert!(!decoded.linked_live);
        assert_eq!(decoded.ticks_existed, 0);
        // The tag is the entity codec's four-int array.
        assert_eq!(
            nbt.get(CREAKING),
            Some(&crate::entity::item::uuid_tag(uuid))
        );
    }

    #[test]
    fn awake_heart_spawns_and_links_one_creaking() {
        let (mut world, pos) = world_with_heart(true);
        tick(&mut world, 3);
        let spawned = creakings(&world);
        let state_after = heart_state(world.state(pos));
        let live = with_heart(&mut world, pos, |_, heart| {
            (heart.ticker, heart.ticks_existed, heart.creaking)
        });
        let all = world.context_ref().entities.iter().count();
        assert_eq!(
            spawned.len(),
            1,
            "state={state_after} live={live:?} entities={all}"
        );
        let id = spawned[0];
        let uuid = world.context_ref().entities.get(id).unwrap().base.uuid;
        assert_eq!(linked(&mut world, pos), Some(uuid));
        // The creaking is transient: its home is the heart.
        let EntityKind::Mob(mob) = &world.context_ref().entities.get(id).unwrap().kind else {
            unreachable!()
        };
        assert_eq!(mob.species.creaking().unwrap().home_pos, Some(pos));
        // A second update does not spawn another (one protector per heart).
        tick(&mut world, 30);
        assert_eq!(creakings(&world).len(), 1);
        // The comparator signal follows the distance: 15 − floor(min(d,32)/32 × 15).
        let at = world.context_ref().entities.get(id).unwrap().base.pos;
        let d = (at.distance_squared(Vec3::new(0.5, 64.0, 0.5))).sqrt();
        #[allow(
            clippy::cast_possible_truncation,
            reason = "Java's (int) of a value below 15"
        )]
        let expected = 15 - (d.clamp(0.0, 32.0) / 32.0 * 15.0).floor() as i32;
        assert_eq!(output_signal(&mut world, pos), expected);
    }

    /// The spawned protector is told to the game as `entity_place` at its own position.
    #[test]
    fn a_spawned_creaking_posts_entity_place() {
        let (mut world, _) = world_with_heart(true);
        world.listen(BlockPos::new(3, 64, 3), 32);
        tick(&mut world, 3);
        let id = creakings(&world)[0];
        let at = world.context_ref().entities.get(id).unwrap().base.pos;
        let posts: Vec<_> = world
            .take_game_events()
            .into_iter()
            .filter(|post| post.event == GameEvent::ENTITY_PLACE)
            .map(|post| (post.origin, post.context))
            .collect();
        assert_eq!(posts, [(at, GameEventContext::of(EntityRef::Stored(id)))]);
    }

    #[test]
    fn day_tears_the_protector_down() {
        let (mut world, pos) = world_with_heart(true);
        tick(&mut world, 3);
        assert_eq!(creakings(&world).len(), 1);
        world.context().environment.creaking_active = false;
        tick(&mut world, 30);
        assert!(creakings(&world).is_empty());
        assert_eq!(linked(&mut world, pos), None);
    }

    #[test]
    fn a_distant_creaking_is_removed() {
        let (mut world, _pos) = world_with_heart(true);
        tick(&mut world, 3);
        let id = creakings(&world)[0];
        let far = Vec3::new(80.5, 64.0, 0.5);
        if let Some(entity) = world.context().entities.get_mut(id) {
            entity.base.pos = far;
        }
        tick(&mut world, 30);
        assert!(creakings(&world).is_empty());
    }

    #[test]
    fn removal_with_a_source_kills_the_protector() {
        let (mut world, pos) = world_with_heart(true);
        tick(&mut world, 3);
        let id = creakings(&world)[0];
        let source = DamageSource::of("minecraft:player_attack");
        with_heart(&mut world, pos, |world, heart| {
            remove_protector(world, pos, heart, Some(&source));
        });
        let EntityKind::Mob(mob) = &world.context_ref().entities.get(id).unwrap().kind else {
            unreachable!()
        };
        assert!(mob.species.creaking().unwrap().is_tearing_down);
        assert_eq!(mob.living.health, 0.0);
        assert_eq!(linked(&mut world, pos), None);
    }

    #[test]
    fn a_hurt_creaking_spreads_resin() {
        let (mut world, pos) = world_with_heart(true);
        // A log east of the heart, everything else stone but one air pocket east of it.
        world.put(BlockPos::new(1, 64, 0), log());
        for x in -3..=4 {
            for y in 62..=67 {
                for z in -3..=3 {
                    let at = BlockPos::new(x, y, z);
                    if at == pos || at == BlockPos::new(1, 64, 0) || at == BlockPos::new(2, 64, 0) {
                        continue;
                    }
                    world.put(at, stone());
                }
            }
        }
        world.put(
            BlockPos::new(2, 64, 0),
            plank_data::blocks::default_state("minecraft:air").unwrap(),
        );
        let id = world.add_mob("minecraft:creaking", Vec3::new(8.5, 64.0, 0.5));
        let uuid = world.context_ref().entities.get(id).unwrap().base.uuid;
        with_heart(&mut world, pos, |_, heart| {
            heart.creaking = Some(uuid);
            heart.linked_live = true;
        });
        world.context().random = crate::loot::random::LegacyRandom::new(0);
        creaking_hurt(&mut world, pos, 100);
        let resin = world.state(BlockPos::new(2, 64, 0));
        assert_eq!(
            crate::blocks::families::state::name(resin),
            RESIN_CLUMP,
            "a resin clump east of the log"
        );
        assert!(get_bool(resin, "west"), "its face towards the log");
        with_heart(&mut world, pos, |_, heart| {
            assert_eq!(heart.emitter, HURT_CALL_TOTAL_TICKS);
            assert!(heart.emitter_target.is_some());
        });
    }

    #[test]
    fn breaking_the_heart_tears_the_protector_down() {
        let (mut world, pos) = world_with_heart(true);
        tick(&mut world, 3);
        let id = creakings(&world)[0];
        let air = plank_data::blocks::default_state("minecraft:air").unwrap();
        world.set_block_default(pos, air, UpdateFlags::ALL);
        assert!(
            world.context_ref().entities.get(id).is_none(),
            "the protector is discarded with its heart"
        );
    }

    #[test]
    fn the_uprooted_state_has_no_ticker() {
        let mut world = MemoryWorld::new();
        let kind = kind();
        let env = crate::world::Environment::default();
        let uprooted = heart_block(&[(AXIS, "y"), (STATE, UPROOTED), (NATURAL, "false")]);
        let dormant = heart_block(&[(AXIS, "y"), (STATE, "dormant"), (NATURAL, "false")]);
        assert!(!be_tickers::ticks(kind, uprooted, &env));
        assert!(be_tickers::ticks(kind, dormant, &env));
        // The live entry decodes from the saved NBT and writes the link back.
        let pos = BlockPos::new(0, 64, 0);
        world.put(pos, dormant);
        world.put_block_entity(
            pos,
            plank_world::BlockEntity::new_at(kind, 0, 64, 0).unwrap(),
        );
        assert!(ensure(&mut world, pos).is_some());
    }
}
