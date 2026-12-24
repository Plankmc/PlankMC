//! The wither's summon pattern (M11c2 WS): `WitherSkullBlock.checkSpawn` and vanilla's
//! `BlockPattern` match it uses.
//!
//! The pattern is three skulls (`wither_skeleton_skull` or `wither_skeleton_wall_skull`)
//! over a row of three `#minecraft:wither_summon_base_blocks` (soul sand or soul soil) over a
//! bottom row of air, base, air. It is searched from the placed skull over the 3×3×3 cube after
//! it, for every ordered pair of forwards and up faces (vanilla's `BlockPattern.find`), in
//! vanilla's walk order. On a match the pattern's blocks become air (flag 2, the break level
//! event) and a charging wither spawns at the centre of the top row plus (0.5, 0.55, 0.5),
//! facing along the pattern's axis (0 degrees for X, 90 otherwise), through the `entity.spawn`
//! hook with reason [`SpawnReason::BuildWither`]. Never on peaceful or below the world floor.

use plank_types::BlockPos;

use crate::entity::mob::spawn;
use crate::hooks::SpawnReason;
use crate::world::flags::{UPDATE_LIMIT, UpdateFlags};
use crate::world::{BlockWorld, Direction, relative};

/// The tag of the base blocks (soul sand, soul soil).
pub const SUMMON_BASE_BLOCKS: &str = "minecraft:wither_summon_base_blocks";
/// The pattern's side length.
pub const PATTERN_SIZE: i32 = 3;

/// A match of the pattern: its origin (the front-top-left corner), its forwards and up faces.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PatternMatch {
    /// `frontTopLeft`.
    pub origin: BlockPos,
    /// `forwards`.
    pub forwards: Direction,
    /// `up`.
    pub up: Direction,
}

/// `WitherSkullBlock.checkSpawn(level, pos)` for the skull placed at `pos` in `state`.
pub fn check_spawn(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
    if !is_wither_skull(state) {
        return;
    }
    if world.context_ref().environment.difficulty == 0 || pos.y < world.min_y() {
        return;
    }
    let Some(found) = find(world.as_dyn(), pos) else {
        return;
    };
    let centre = block_at(&found, 1, 2, 0);
    let yaw = if axis(found.forwards) == Axis::X {
        0.0
    } else {
        90.0
    };
    clear_pattern_blocks(world, &found);
    let at = plank_types::Vec3::new(
        f64::from(centre.x) + 0.5,
        f64::from(centre.y) + 0.55,
        f64::from(centre.z) + 0.5,
    );
    let Some(type_id) = crate::entity::types::type_id("minecraft:wither") else {
        return;
    };
    let mut entity = spawn::create(world, type_id, at);
    entity.base.yaw = yaw;
    entity.base.old_yaw = yaw;
    if let crate::entity::EntityKind::Mob(mob) = &mut entity.kind {
        mob.mob.body.head_yaw = yaw;
        mob.mob.body.body_yaw = yaw;
        mob.mob.persistence_required = false;
    }
    make_invulnerable_record(&mut entity);
    spawn::sync_data(&mut entity);
    let position = entity.base.pos;
    if let Some(id) = spawn::add_mob(world, entity, SpawnReason::BuildWither) {
        // `WitherSkullBlock.checkSpawn`: players within the box inflated by 50 get
        // the summoned trigger (vanilla fires it before the wither joins the level).
        super::golem_pattern::award_summoned(world, id, 50.0);
        world.post_game_event(
            crate::world::game_event::GameEvent::ENTITY_PLACE,
            position,
            &crate::world::game_event::GameEventContext::of(crate::entity::EntityRef::Stored(id)),
        );
    }
    update_pattern_blocks(world, &found);
}

/// `makeInvulnerable` on a record not in the level yet: 220 charge ticks, health a third, the
/// bar at 0.
pub fn make_invulnerable_record(entity: &mut crate::entity::Entity) {
    let type_id = entity.base.type_id;
    let crate::entity::EntityKind::Mob(mob) = &mut entity.kind else {
        return;
    };
    let max = mob.living.max_health();
    let health = max / 3.0;
    mob.living.health = health;
    let Some(data) = crate::entity::mob::kinds::wither::data_mut(mob) else {
        return;
    };
    data.invulnerable_ticks = crate::entity::mob::kinds::wither::INVULNERABLE_TICKS;
    data.boss.set_progress(0.0);
    if let Some(slot) = crate::entity::data::index(type_id, "DATA_ID_INV") {
        entity.base.data.set(
            slot,
            crate::entity::data::DataValue::Int(
                crate::entity::mob::kinds::wither::INVULNERABLE_TICKS,
            ),
        );
    }
    if let Some(slot) = crate::entity::data::index(type_id, "DATA_HEALTH_ID") {
        entity
            .base
            .data
            .set(slot, crate::entity::data::DataValue::Float(health));
    }
}

/// The axis of a face.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Axis {
    /// X.
    X,
    /// Y.
    Y,
    /// Z.
    Z,
}

/// The axis of `direction`.
pub fn axis(direction: Direction) -> Axis {
    let step = relative(BlockPos::new(0, 0, 0), direction);
    if step.x != 0 {
        Axis::X
    } else if step.y != 0 {
        Axis::Y
    } else {
        Axis::Z
    }
}

/// The step of a face as a vector.
fn step(direction: Direction) -> (i32, i32, i32) {
    let pos = relative(BlockPos::new(0, 0, 0), direction);
    (pos.x, pos.y, pos.z)
}

/// `BlockPattern.translateAndRotate(origin, forwards, up, right, down, forwards)`.
pub fn translate(
    origin: BlockPos,
    forwards: Direction,
    up: Direction,
    right: i32,
    down: i32,
    forward: i32,
) -> BlockPos {
    let (fx, fy, fz) = step(forwards);
    let (ux, uy, uz) = step(up);
    // `forwardsVector.cross(upVector)`.
    let (rx, ry, rz) = (fy * uz - fz * uy, fz * ux - fx * uz, fx * uy - fy * ux);
    BlockPos::new(
        origin.x + ux * -down + rx * right + fx * forward,
        origin.y + uy * -down + ry * right + fy * forward,
        origin.z + uz * -down + rz * right + fz * forward,
    )
}

/// `WitherSkullBlock.canSpawnMob(level, pos, stack)` for the skull item: at least two
/// blocks above the world floor, not on peaceful, and the base pattern (the two lower rows,
/// the skull row unconstrained) matches over `pos`.
pub fn can_spawn_mob(world: &dyn BlockWorld, pos: BlockPos) -> bool {
    pos.y >= world.min_y() + 2
        && world.context_ref().environment.difficulty != 0
        && find_base(world, pos).is_some()
}

/// `BlockPattern.find` of the base pattern (the skull row unconstrained).
pub fn find_base(world: &dyn BlockWorld, origin: BlockPos) -> Option<PatternMatch> {
    find_with(world, origin, true)
}

/// `BlockPattern.find(level, origin)`: the first match over the 3×3×3 cube after `origin`, in
/// vanilla's walk order (position x, y, z; then forwards; then up).
pub fn find(world: &dyn BlockWorld, origin: BlockPos) -> Option<PatternMatch> {
    find_with(world, origin, false)
}

fn find_with(world: &dyn BlockWorld, origin: BlockPos, base: bool) -> Option<PatternMatch> {
    for z in 0..PATTERN_SIZE {
        for y in 0..PATTERN_SIZE {
            for x in 0..PATTERN_SIZE {
                let test = BlockPos::new(origin.x + x, origin.y + y, origin.z + z);
                for forwards in Direction::ALL {
                    for up in Direction::ALL {
                        if up == forwards || up == forwards.opposite() {
                            continue;
                        }
                        let found = PatternMatch {
                            origin: test,
                            forwards,
                            up,
                        };
                        if matches(world, &found, base) {
                            return Some(found);
                        }
                    }
                }
            }
        }
    }
    None
}

/// `BlockPattern.matches`: every cell of the pattern at its translated position (with
/// `base`, the skull row is unconstrained, as in the base pattern).
fn matches(world: &dyn BlockWorld, found: &PatternMatch, base: bool) -> bool {
    for right in 0..PATTERN_SIZE {
        for down in 0..PATTERN_SIZE {
            let pos = translate(found.origin, found.forwards, found.up, right, down, 0);
            let state = world.state(pos);
            let ok = match down {
                // "^^^": the three skulls (unconstrained in the base pattern).
                0 => base || is_wither_skull(state),
                // "###": the three base blocks.
                1 => is_base(state),
                // "~#~": air, base, air.
                _ => {
                    if right == 1 {
                        is_base(state)
                    } else {
                        plank_data::blocks::is_air(state)
                    }
                }
            };
            if !ok {
                return false;
            }
        }
    }
    true
}

/// `BlockPatternMatch.getBlock(right, down, forwards)`.
pub fn block_at(found: &PatternMatch, right: i32, down: i32, forward: i32) -> BlockPos {
    translate(found.origin, found.forwards, found.up, right, down, forward)
}

/// A wither skeleton skull, standing or on a wall.
pub fn is_wither_skull(state: u16) -> bool {
    matches!(
        crate::blocks::families::state::name(state),
        "minecraft:wither_skeleton_skull" | "minecraft:wither_skeleton_wall_skull"
    )
}

/// A block of `#wither_summon_base_blocks`.
fn is_base(state: u16) -> bool {
    crate::blocks::families::state::in_tag(state, SUMMON_BASE_BLOCKS)
}

/// `CarvedPumpkinBlock.clearPatternBlocks`: every pattern block becomes air with flag 2 and
/// the break level event.
fn clear_pattern_blocks(world: &mut dyn BlockWorld, found: &PatternMatch) {
    for right in 0..PATTERN_SIZE {
        for down in 0..PATTERN_SIZE {
            let pos = block_at(found, right, down, 0);
            let old = world.state(pos);
            let air = plank_data::blocks::default_state("minecraft:air").unwrap_or(0);
            // `Level.setBlock` sends nothing when the state does not change (the already-air
            // cells of the pattern), but the break event plays for every pattern block.
            if old != air {
                world.set_block(pos, air, UpdateFlags::CLIENTS, UPDATE_LIMIT);
            }
            world
                .context()
                .events
                .push(crate::world::events::WorldEvent::LevelEvent {
                    event: 2001,
                    pos,
                    data: i32::from(old),
                    global: false,
                    except: None,
                });
        }
    }
}

/// `CarvedPumpkinBlock.updatePatternBlocks`: the neighbours of every cleared block hear it.
fn update_pattern_blocks(world: &mut dyn BlockWorld, found: &PatternMatch) {
    let air = plank_data::blocks::default_state("minecraft:air").unwrap_or(0);
    for right in 0..PATTERN_SIZE {
        for down in 0..PATTERN_SIZE {
            let pos = block_at(found, right, down, 0);
            // `Level.blockUpdated(pos, Blocks.AIR)`: a neighbour update, not a client change.
            crate::world::updater::update_neighbors_at(
                world,
                pos,
                crate::world::block_id(air),
                None,
            );
            if world.block_entity(pos).is_some() {
                world.context().block_entities.set_changed(pos);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use plank_types::{BlockPos, Vec3};

    use super::check_spawn;
    use crate::world::memory::MemoryWorld;
    use crate::world::{BlockWorld, PlayerFacts};

    fn block(name: &str) -> u16 {
        plank_data::blocks::default_state(name).unwrap()
    }

    /// `WitherSkullBlock.checkSpawn`: building the wither fires the summoned trigger
    /// (with the wither) for players within the box inflated by 50, and not beyond.
    #[test]
    fn building_a_wither_awards_the_summoned_trigger() {
        let mut world = MemoryWorld::new();
        world.context().environment.difficulty = 2;
        let awards = crate::award::RecordingAwards::default();
        world.context().award = Box::new(awards.clone());
        world.add_player(PlayerFacts::standing(7, Vec3::new(8.5, 64.0, 20.5)));
        world.add_player(PlayerFacts::standing(9, Vec3::new(8.5, 64.0, 80.5)));
        let skull = block("minecraft:wither_skeleton_skull");
        for x in 7..=9 {
            world.put(BlockPos::new(x, 66, 8), skull);
            world.put(BlockPos::new(x, 65, 8), block("minecraft:soul_sand"));
        }
        world.put(BlockPos::new(8, 64, 8), block("minecraft:soul_sand"));
        check_spawn(&mut world, skull, BlockPos::new(7, 66, 8));
        let withers = world
            .context_ref()
            .entities
            .iter()
            .filter(|entity| {
                crate::entity::types::type_name(entity.base.type_id) == Some("minecraft:wither")
            })
            .count();
        assert_eq!(withers, 1, "the wither spawned");
        let recorded = awards.facts.lock().unwrap().clone();
        assert!(
            recorded.iter().any(|(player, trigger, facts)| {
                *player == 7
                    && *trigger == crate::award::trigger::SUMMONED_ENTITY
                    && facts
                        .entity
                        .as_ref()
                        .is_some_and(|entity| entity.entity_type == "minecraft:wither")
            }),
            "the near player got the summoned trigger with the wither: {recorded:?}"
        );
        assert!(
            !recorded.iter().any(|(player, trigger, _)| {
                *player == 9 && *trigger == crate::award::trigger::SUMMONED_ENTITY
            }),
            "the far player got no summoned trigger: {recorded:?}"
        );
    }

    /// A built wither's update sends its health and its charge ticks, and no head target: the
    /// targets are never set, so they stay at their defaults.
    #[test]
    fn a_built_wither_sends_no_default_head_target() {
        let mut world = MemoryWorld::new();
        world.context().environment.difficulty = 2;
        let skull = block("minecraft:wither_skeleton_skull");
        for x in 7..=9 {
            world.put(BlockPos::new(x, 66, 8), skull);
            world.put(BlockPos::new(x, 65, 8), block("minecraft:soul_sand"));
        }
        world.put(BlockPos::new(8, 64, 8), block("minecraft:soul_sand"));
        check_spawn(&mut world, skull, BlockPos::new(7, 66, 8));
        let base = &world
            .context_ref()
            .entities
            .iter()
            .find(|entity| {
                crate::entity::types::type_name(entity.base.type_id) == Some("minecraft:wither")
            })
            .expect("the wither spawned")
            .base;
        let slot = |name| crate::entity::data::index(base.type_id, name).unwrap();
        let sent: Vec<u8> = base
            .data
            .clone()
            .pack_dirty_typed(base.type_id)
            .into_iter()
            .map(|(index, _)| index)
            .collect();
        assert_eq!(sent, [slot("DATA_HEALTH_ID"), slot("DATA_ID_INV")]);
    }
}
