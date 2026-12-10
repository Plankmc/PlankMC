//! Golem building patterns (M11d IG): a carved pumpkin or jack o lantern placed on a body of
//! blocks summons a golem.
//!
//! **Snow golem**: a pumpkin head over two snow blocks (the pattern is one column of three:
//! pumpkin, snow, snow). **Iron golem**: a pumpkin head over a T of four iron blocks (three in
//! a row below the head, one below the middle of them). The pattern search is vanilla's
//! `BlockPattern.find`: origins in the 3 × 3 × 3 cube starting at the pumpkin (x fastest,
//! then y, then z), forwards in `Direction` order, then up in `Direction` order (not
//! parallel), with the pattern's first aisle at the origin and later aisles opposite the up
//! vector. The first match wins, trying the snow pattern before the iron one.
//!
//! On a match every pattern cell becomes air with client updates and a level event 2001 of
//! its old state, the golem is spawned at the pattern's spawn cell (the bottom snow block, or
//! the bottom middle iron block) at `+0.5 / +0.05 / +0.5` with yaw 0, an iron golem player
//! created, through the `entity.spawn` hook with `BUILD_SNOWMAN` or `BUILD_IRONGOLEM`; then
//! every cell tells its neighbours. The advancement trigger is not ported.

use plank_types::{BlockPos, Vec3};

use crate::entity::mob::spawn;
use crate::entity::{EntityKind, mob::species::Species};
use crate::hooks::SpawnReason;
use crate::world::flags::UPDATE_LIMIT;
use crate::world::flags::UpdateFlags;
use crate::world::{BlockWorld, Direction};

/// The step vector of a direction.
fn step(direction: Direction) -> (i32, i32, i32) {
    match direction {
        Direction::Down => (0, -1, 0),
        Direction::Up => (0, 1, 0),
        Direction::North => (0, 0, -1),
        Direction::South => (0, 0, 1),
        Direction::West => (-1, 0, 0),
        Direction::East => (1, 0, 0),
    }
}

/// `Vec3i.cross(a, b)`.
fn cross(a: (i32, i32, i32), b: (i32, i32, i32)) -> (i32, i32, i32) {
    (
        a.1 * b.2 - a.2 * b.1,
        a.2 * b.0 - a.0 * b.2,
        a.0 * b.1 - a.1 * b.0,
    )
}

/// `BlockPattern.translateAndRotate`: the cell at (`right`, `down`, `forwards`) of a match.
fn translate(
    origin: BlockPos,
    forwards: Direction,
    up: Direction,
    right: i32,
    down: i32,
    forward: i32,
) -> BlockPos {
    let f = step(forwards);
    let u = step(up);
    let r = cross(f, u);
    BlockPos::new(
        origin.x + u.0 * -down + r.0 * right + f.0 * forward,
        origin.y + u.1 * -down + r.1 * right + f.1 * forward,
        origin.z + u.2 * -down + r.2 * right + f.2 * forward,
    )
}

/// The name of the block of a state.
fn block_name(state: u16) -> &'static str {
    plank_data::blocks::block_of_state(state).map_or("", |block| block.name)
}

/// Whether `state` is a carved pumpkin or a jack o lantern (the pattern's head).
pub fn is_pumpkin_head(state: u16) -> bool {
    matches!(
        block_name(state),
        "minecraft:carved_pumpkin" | "minecraft:jack_o_lantern"
    )
}

/// A matched pattern: its front-top-left cell and orientation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PatternMatch {
    /// `frontTopLeft`.
    pub origin: BlockPos,
    /// `forwards`.
    pub forwards: Direction,
    /// `up`.
    pub up: Direction,
}

impl PatternMatch {
    /// `getBlock(right, down, forwards)`.
    pub fn block(&self, right: i32, down: i32, forwards: i32) -> BlockPos {
        translate(self.origin, self.forwards, self.up, right, down, forwards)
    }
}

/// One golem pattern: the aisle rows (row 0 the top), the body block name.
struct Pattern {
    rows: &'static [&'static str],
    body: &'static str,
}

/// The snow golem: a pumpkin over two snow blocks.
const SNOW: Pattern = Pattern {
    rows: &["^", "#", "#"],
    body: "minecraft:snow_block",
};

/// The iron golem: a pumpkin over a T of four iron blocks.
const IRON: Pattern = Pattern {
    rows: &["~^~", "###", "~#~"],
    body: "minecraft:iron_block",
};

impl Pattern {
    /// The width of the pattern.
    fn width(&self) -> i32 {
        self.rows
            .first()
            .map_or(0, |row| i32::try_from(row.len()).unwrap_or(0))
    }

    /// The height of the pattern.
    fn height(&self) -> i32 {
        i32::try_from(self.rows.len()).unwrap_or(0)
    }

    /// The character at (`x`, `y`) of the pattern.
    fn cell(&self, x: i32, y: i32) -> Option<char> {
        let row = self.rows.get(usize::try_from(y).ok()?)?;
        row.chars().nth(usize::try_from(x).ok()?)
    }

    /// Whether the cell at `pos` satisfies the pattern character `cell`.
    fn cell_matches(&self, world: &dyn BlockWorld, pos: BlockPos, cell: char) -> bool {
        let state = world.state(pos);
        match cell {
            '^' => is_pumpkin_head(state),
            '#' => block_name(state) == self.body,
            '~' => crate::blocks::families::state::is_air(state),
            _ => false,
        }
    }

    /// `BlockPattern.matches` for a given origin and orientation.
    fn matches(
        &self,
        world: &dyn BlockWorld,
        origin: BlockPos,
        forwards: Direction,
        up: Direction,
    ) -> bool {
        for x in 0..self.width() {
            for y in 0..self.height() {
                let Some(cell) = self.cell(x, y) else {
                    return false;
                };
                let pos = translate(origin, forwards, up, x, y, 0);
                if !self.cell_matches(world, pos, cell) {
                    return false;
                }
            }
        }
        true
    }

    /// `BlockPattern.find`: the first match in vanilla's search order.
    fn find(&self, world: &dyn BlockWorld, origin: BlockPos) -> Option<PatternMatch> {
        let distance = self.width().max(self.height()).max(1);
        for z in 0..distance {
            for y in 0..distance {
                for x in 0..distance {
                    let test = BlockPos::new(origin.x + x, origin.y + y, origin.z + z);
                    for forwards in Direction::ALL {
                        for up in Direction::ALL {
                            if up == forwards || up == forwards.opposite() {
                                continue;
                            }
                            if self.matches(world, test, forwards, up) {
                                return Some(PatternMatch {
                                    origin: test,
                                    forwards,
                                    up,
                                });
                            }
                        }
                    }
                }
            }
        }
        None
    }
}

/// `CarvedPumpkinBlock.onPlace`: a pumpkin head placed over a new block tries the golem
/// patterns (snow first, then iron). Returns whether a golem was built.
pub fn on_placed(world: &mut dyn BlockWorld, state: u16, pos: BlockPos, old_state: u16) -> bool {
    if !is_pumpkin_head(state) || block_name(old_state) == block_name(state) {
        return false;
    }
    if let Some(found) = SNOW.find(world, pos) {
        let cleared = clear_pattern(world, &SNOW, &found);
        spawn_golem(
            world,
            "minecraft:snow_golem",
            found.block(0, 2, 0),
            false,
            SpawnReason::BuildSnowman,
        );
        update_pattern(world, &cleared);
        return true;
    }
    if let Some(found) = IRON.find(world, pos) {
        let cleared = clear_pattern(world, &IRON, &found);
        spawn_golem(
            world,
            "minecraft:iron_golem",
            found.block(1, 2, 0),
            true,
            SpawnReason::BuildIronGolem,
        );
        update_pattern(world, &cleared);
        return true;
    }
    false
}

/// `clearPatternBlocks`: every cell becomes air with client updates, its old state kept for
/// the level event and the neighbour update.
fn clear_pattern(
    world: &mut dyn BlockWorld,
    pattern: &Pattern,
    found: &PatternMatch,
) -> Vec<(BlockPos, u16)> {
    let air = plank_data::blocks::default_state("minecraft:air").unwrap_or(0);
    let mut cleared = Vec::new();
    for x in 0..pattern.width() {
        for y in 0..pattern.height() {
            let pos = found.block(x, y, 0);
            let old = world.state(pos);
            world.set_block(pos, air, UpdateFlags::CLIENTS, UPDATE_LIMIT);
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
            cleared.push((pos, old));
        }
    }
    cleared
}

/// `updatePatternBlocks`: every cleared cell tells its neighbours it is now air.
fn update_pattern(world: &mut dyn BlockWorld, cleared: &[(BlockPos, u16)]) {
    let air = plank_data::blocks::default_state("minecraft:air").unwrap_or(0);
    for (pos, old) in cleared {
        crate::world::notify_neighbors(world, *pos, *old, air);
    }
}

/// `spawnGolemInWorld`'s golem: created, snapped to the cell, player created for an iron
/// golem, added through the spawn hook with `reason`.
fn spawn_golem(
    world: &mut dyn BlockWorld,
    name: &str,
    cell: BlockPos,
    player_created: bool,
    reason: SpawnReason,
) {
    let Some(type_id) = crate::entity::types::type_id(name) else {
        return;
    };
    let at = Vec3::new(
        f64::from(cell.x) + 0.5,
        f64::from(cell.y) + 0.05,
        f64::from(cell.z) + 0.5,
    );
    let mut golem = spawn::create(world, type_id, at);
    golem.base.yaw = 0.0;
    golem.base.pitch = 0.0;
    if let EntityKind::Mob(mob) = &mut golem.kind {
        mob.mob.body.head_yaw = 0.0;
        mob.mob.body.body_yaw = 0.0;
        if player_created && let Species::IronGolem(data) = &mut mob.species {
            data.player_created = true;
        }
    }
    spawn::sync_data(&mut golem);
    spawn::add_mob(world, golem, reason);
}
