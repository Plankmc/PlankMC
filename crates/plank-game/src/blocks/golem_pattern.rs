//! Golem building patterns (M11d IG, the copper golem by M11d CG): a carved pumpkin or jack
//! o lantern placed on a body of blocks summons a golem.
//!
//! **Snow golem**: a pumpkin head over two snow blocks (the pattern is one column of three:
//! pumpkin, snow, snow). **Iron golem**: a pumpkin head over a T of four iron blocks (three in
//! a row below the head, one below the middle of them). **Copper golem**: a pumpkin head over
//! one copper block (any block of `#minecraft:copper`, waxed included): the golem spawns at
//! the pumpkin's cell with the block's oxidation stage (a waxed block through its unwaxed
//! form, anything else unaffected) and its spawn sound, and the copper block becomes the
//! copper chest of that stage facing the pumpkin's facing. The pattern search is vanilla's
//! `BlockPattern.find`: origins in the 3 × 3 × 3 cube starting at the pumpkin (x fastest,
//! then y, then z), forwards in `Direction` order, then up in `Direction` order (not
//! parallel), with the pattern's first aisle at the origin and later aisles opposite the up
//! vector. The first match wins, trying the snow pattern before the iron one.
//!
//! On a match every pattern cell becomes air with client updates and a level event 2001 of
//! its old state, the golem is spawned at the pattern's spawn cell (the bottom snow block, or
//! the bottom middle iron block) at `+0.5 / +0.05 / +0.5` with yaw 0, an iron golem player
//! created, through the `entity.spawn` hook with `BUILD_SNOWMAN` or `BUILD_IRONGOLEM`; then
//! every cell tells its neighbours. Nearby players get the summoned-entity trigger.

use plank_types::{BlockPos, Vec3};

use crate::entity::mob::spawn;
use crate::entity::{EntityKind, mob::species::Species};
use crate::hooks::SpawnReason;
use crate::world::flags::UPDATE_LIMIT;
use crate::world::flags::UpdateFlags;
use crate::world::{BlockWorld, Direction, relative};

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

/// What a pattern's body cell accepts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Body {
    /// One block name.
    Block(&'static str),
    /// Any block of `#minecraft:copper`.
    Copper,
}

/// One golem pattern: the aisle rows (row 0 the top), the body block.
struct Pattern {
    rows: &'static [&'static str],
    body: Body,
}

/// The snow golem: a pumpkin over two snow blocks.
const SNOW: Pattern = Pattern {
    rows: &["^", "#", "#"],
    body: Body::Block("minecraft:snow_block"),
};

/// The iron golem: a pumpkin over a T of four iron blocks.
const IRON: Pattern = Pattern {
    rows: &["~^~", "###", "~#~"],
    body: Body::Block("minecraft:iron_block"),
};

/// The copper golem: a pumpkin over one copper block.
const COPPER: Pattern = Pattern {
    rows: &["^", "#"],
    body: Body::Copper,
};

/// The base patterns of `canSpawnGolem`: the bodies alone, the head row unconstrained.
const SNOW_BASE: Pattern = Pattern {
    rows: &[" ", "#", "#"],
    body: Body::Block("minecraft:snow_block"),
};

/// The iron base pattern.
const IRON_BASE: Pattern = Pattern {
    rows: &["~ ~", "###", "~#~"],
    body: Body::Block("minecraft:iron_block"),
};

/// The copper base pattern.
const COPPER_BASE: Pattern = Pattern {
    rows: &[" ", "#"],
    body: Body::Copper,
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
            // A space is unconstrained (the base patterns' head row).
            ' ' => true,
            '^' => is_pumpkin_head(state),
            '#' => match self.body {
                Body::Block(name) => block_name(state) == name,
                Body::Copper => {
                    crate::blocks::families::state::in_static_tag(state, "minecraft:copper")
                }
            },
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

/// `CarvedPumpkinBlock.canSpawnGolem`: whether a pumpkin head at `pos` would complete a
/// golem pattern (the base patterns: snow, then iron, then copper).
pub fn can_spawn_golem(world: &dyn BlockWorld, pos: BlockPos) -> bool {
    SNOW_BASE.find(world, pos).is_some()
        || IRON_BASE.find(world, pos).is_some()
        || COPPER_BASE.find(world, pos).is_some()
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
    if let Some(found) = COPPER.find(world, pos) {
        let copper_pos = found.block(0, 1, 0);
        let pumpkin_pos = found.block(0, 0, 0);
        // The pattern's states are read before the cells become air.
        let copper_state = world.state(copper_pos);
        let facing = plank_data::blocks::property_of(world.state(pumpkin_pos), "facing")
            .unwrap_or("north")
            .to_owned();
        let weather = copper_weather(copper_state);
        let cleared = clear_pattern(world, &COPPER, &found);
        let golem = spawn_golem(
            world,
            "minecraft:copper_golem",
            pumpkin_pos,
            false,
            SpawnReason::BuildCopperGolem,
        );
        replace_copper_block_with_chest(world, copper_pos, &facing, copper_state);
        // `copperGolem.spawn(weatherState)`: the stage and the spawn sound.
        copper_golem_spawn(world, golem, weather);
        update_pattern(world, &cleared);
        return true;
    }
    false
}

/// `getWeatherStateFromPattern`: the copper block's weathering age, a waxed block's through
/// its unwaxed form, else unaffected.
fn copper_weather(state: u16) -> crate::entity::mob::kinds::copper_golem::WeatherState {
    use crate::entity::mob::kinds::copper_golem::WeatherState;
    if let Some(age) = crate::blocks::weathering::age(state) {
        return WeatherState::of_ordinal(usize::from(age));
    }
    let name = block_name(state);
    if let Some(unwaxed) = name.strip_prefix("minecraft:waxed_")
        && let Some(block) = plank_data::blocks::block(&format!("minecraft:{unwaxed}"))
        && let Some(age) = crate::blocks::weathering::age(block.default_state)
    {
        return WeatherState::of_ordinal(usize::from(age));
    }
    WeatherState::Unaffected
}

/// `replaceCopperBlockWithChest` (`CopperChestBlock.getFromCopperBlock`): the copper
/// block becomes the copper chest of its stage, facing the pumpkin, paired with a
/// single copper chest neighbour on either side (`getChestType`) and at the pair's
/// least-oxidized stage. `copper_state` is the block's state read before the pattern
/// was cleared.
fn replace_copper_block_with_chest(
    world: &mut dyn BlockWorld,
    pos: BlockPos,
    facing: &str,
    copper_state: u16,
) {
    use crate::blocks::families::state::{clockwise, counter_clockwise, get, get_dir, with};
    use crate::blocks::families::tier2_tools;
    let copper = block_name(copper_state);
    // The plain copper block maps to the plain copper chest (the fallback).
    let chest = match copper {
        "minecraft:exposed_copper" => "minecraft:exposed_copper_chest",
        "minecraft:weathered_copper" => "minecraft:weathered_copper_chest",
        "minecraft:oxidized_copper" => "minecraft:oxidized_copper_chest",
        "minecraft:waxed_copper_block" => "minecraft:waxed_copper_chest",
        "minecraft:waxed_exposed_copper" => "minecraft:waxed_exposed_copper_chest",
        "minecraft:waxed_weathered_copper" => "minecraft:waxed_weathered_copper_chest",
        "minecraft:waxed_oxidized_copper" => "minecraft:waxed_oxidized_copper_chest",
        _ => "minecraft:copper_chest",
    };
    let Some(chest_block) = plank_data::blocks::block(chest) else {
        return;
    };
    let Some(state) = chest_block.state_with(&[("facing", facing)]) else {
        return;
    };
    let Some(facing_dir) = get_dir(state, "facing") else {
        return;
    };
    let partner_facing = |direction: Direction| {
        let neighbour = world.state(relative(pos, direction));
        (tier2_tools::is_copper_chest(neighbour) && get(neighbour, "type") == Some("single"))
            .then(|| get_dir(neighbour, "facing"))
            .flatten()
    };
    let kind = if partner_facing(clockwise(facing_dir)) == Some(facing_dir) {
        "left"
    } else if partner_facing(counter_clockwise(facing_dir)) == Some(facing_dir) {
        "right"
    } else {
        "single"
    };
    let state =
        tier2_tools::least_oxidized_placement(world.as_dyn(), with(state, "type", kind), pos);
    world.set_block(pos, state, UpdateFlags::ALL, UPDATE_LIMIT);
}

/// `copperGolem.spawn(weatherState)`: the stage (with its synched value) and the spawn sound.
fn copper_golem_spawn(
    world: &mut dyn BlockWorld,
    id: Option<i32>,
    weather: crate::entity::mob::kinds::copper_golem::WeatherState,
) {
    use crate::entity::mob::kinds::copper_golem;
    use crate::entity::{EntityKind, mob::species::Species};
    let Some(id) = id else {
        return;
    };
    let pos = {
        let Some(entity) = world.context().entities.get_mut(id) else {
            return;
        };
        if let EntityKind::Mob(mob) = &mut entity.kind
            && let Species::CopperGolem(data) = &mut mob.species
        {
            data.weather_state = weather;
            copper_golem::sync_data(entity.base.type_id, data, &mut entity.base.data);
        }
        entity.base.pos
    };
    if let Some(sound) = crate::entity::mob::sounds::sound_id("minecraft:entity.copper_golem.spawn")
    {
        world
            .context()
            .events
            .entities
            .push(crate::entity::events::EntityEvent::Sound {
                sound,
                source: crate::world::events::SoundSource::Neutral,
                pos,
                volume: 1.0,
                pitch: 1.0,
                except: None,
            });
    }
}

/// `clearPatternBlocks`: every cell becomes air with client updates, its old state kept for
/// the level event and the neighbour update.
fn clear_pattern(
    world: &mut dyn BlockWorld,
    pattern: &Pattern,
    found: &PatternMatch,
) -> Vec<(BlockPos, u16)> {
    let air = plank_data::default_state!("minecraft:air").unwrap_or(0);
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
    let air = plank_data::default_state!("minecraft:air").unwrap_or(0);
    for (pos, old) in cleared {
        crate::world::notify_neighbors(world, *pos, *old, air);
    }
}

/// `CriteriaTriggers.SUMMONED_ENTITY.trigger(player, summoned)` for every player whose
/// box intersects the summoned entity's box inflated by `inflate` (`getEntitiesOfClass`
/// of the inflated bounding box): the golem's 5, the wither's 50.
pub(crate) fn award_summoned(world: &mut dyn BlockWorld, id: i32, inflate: f64) {
    let Some(entity) = world.context_ref().entities.get(id) else {
        return;
    };
    let fact = crate::entity::mob::tame::fact_of(entity);
    let area = entity.bounding_box();
    let inflated = [
        area[0] - inflate,
        area[1] - inflate,
        area[2] - inflate,
        area[3] + inflate,
        area[4] + inflate,
        area[5] + inflate,
    ];
    let players: Vec<i32> = world
        .players()
        .iter()
        .filter(|player| {
            let theirs = player.bounding_box;
            theirs[0] < inflated[3]
                && theirs[3] > inflated[0]
                && theirs[1] < inflated[4]
                && theirs[4] > inflated[1]
                && theirs[2] < inflated[5]
                && theirs[5] > inflated[2]
        })
        .map(|player| player.entity_id)
        .collect();
    for player in players {
        world.context().award.trigger_facts(
            player,
            crate::award::trigger::SUMMONED_ENTITY,
            crate::award::TriggerFacts {
                entity: Some(fact.clone()),
                ..crate::award::TriggerFacts::default()
            },
        );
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
) -> Option<i32> {
    let type_id = crate::entity::types::type_id(name)?;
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
    let added = spawn::add_mob(world, golem, reason);
    if let Some(id) = added {
        // `spawnGolemInWorld`: the nearby players get the summoned trigger, then the
        // pattern blocks are updated by the caller.
        award_summoned(world, id, 5.0);
    }
    added
}
