//! End configured features (M12 rest, package F1): the obsidian spikes with their crystals and
//! cages (`end_spike`), the arrival platform (`end_platform`), return gateways
//! (`end_gateway`), outer islands (`end_island`), chorus plants (`chorus_plant`) and the exit
//! portal frame (`end_podium`).
//!
//! The dragon fight places the podium and the gateways later; it reaches them through
//! [`place_end_podium`] and [`place_end_gateway`], and the spikes through [`end_spikes`].

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

use serde_json::{Map, Value};

use plank_data::blocks;
use plank_game::loot::random::RandomSource;
use plank_game::world::Direction;
use plank_nbt::{Compound, Tag};
use plank_types::BlockPos;

use super::config::FeatureKind;
use super::level::{FeatureLevel, UPDATE_ALL, UPDATE_CLIENTS, offset, step};
use super::nether::{between_closed, block_name, default_state, field, same_block};
use super::provider::with_property;
use super::{FeatureContext, FeatureError, Placer, Resolver, invalid};
use crate::random::Random;

/// Decodes the feature types of this family; `None` for other types.
pub(super) fn decode(
    kind: FeatureKind,
    value: &Value,
    _resolver: &mut Resolver<'_>,
) -> Result<Option<Arc<dyn Placer>>, FeatureError> {
    let object = value
        .as_object()
        .ok_or_else(|| invalid("feature must be an object"))?;
    let placer: Arc<dyn Placer> = match kind {
        FeatureKind::EndSpike => Arc::new(EndSpikeFeature::decode(object)?),
        FeatureKind::EndPlatform => Arc::new(EndPlatform),
        FeatureKind::EndGateway => Arc::new(EndGateway::decode(object)?),
        FeatureKind::EndIsland => Arc::new(EndIsland),
        FeatureKind::ChorusPlant => Arc::new(ChorusPlant),
        FeatureKind::EndPodium => Arc::new(EndPodium {
            active: match object.get("active") {
                None => false,
                Some(value) => value
                    .as_bool()
                    .ok_or_else(|| invalid("end_podium active must be a boolean"))?,
            },
        }),
        _ => return Ok(None),
    };
    Ok(Some(placer))
}

fn int_or(object: &Map<String, Value>, name: &str, default: i32) -> Result<i32, FeatureError> {
    object.get(name).map_or(Ok(default), |value| {
        value
            .as_i64()
            .and_then(|value| i32::try_from(value).ok())
            .ok_or_else(|| invalid(format!("feature field '{name}' must be an integer")))
    })
}

fn block_pos(value: &Value) -> Result<BlockPos, FeatureError> {
    let coordinates = value
        .as_array()
        .filter(|values| values.len() == 3)
        .and_then(|values| {
            values
                .iter()
                .map(|value| value.as_i64().and_then(|value| i32::try_from(value).ok()))
                .collect::<Option<Vec<_>>>()
        })
        .ok_or_else(|| invalid("a block position must be three integers"))?;
    Ok(BlockPos::new(
        coordinates[0],
        coordinates[1],
        coordinates[2],
    ))
}

fn bool_or(object: &Map<String, Value>, name: &str, default: bool) -> Result<bool, FeatureError> {
    object.get(name).map_or(Ok(default), |value| {
        value
            .as_bool()
            .ok_or_else(|| invalid(format!("feature field '{name}' must be a boolean")))
    })
}

// --- end_spike ---------------------------------------------------------------------------------

pub use plank_game::world::end_spikes::EndSpike;

/// The ten spikes of a world (`EndSpikeFeature.getSpikesForLevel`). The world seed picks a
/// 16-bit key, and the key shuffles the spike sizes; results are cached per key, as vanilla's
/// spike cache does.
pub fn end_spikes(seed: i64) -> Arc<[EndSpike]> {
    static CACHE: OnceLock<Mutex<HashMap<i64, Arc<[EndSpike]>>>> = OnceLock::new();
    let key = plank_game::world::end_spikes::spike_key(seed);
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Ok(cache) = cache.lock()
        && let Some(found) = cache.get(&key)
    {
        return Arc::clone(found);
    }
    let spikes = spikes_for_key(key);
    if let Ok(mut cache) = cache.lock() {
        cache.insert(key, Arc::clone(&spikes));
    }
    spikes
}

/// `SpikeCacheLoader.load`, shared with the dragon fight through the domain crate.
fn spikes_for_key(key: i64) -> Arc<[EndSpike]> {
    plank_game::world::end_spikes::spikes_for_key(key).into()
}

/// `end_spike`: the spikes whose axis is in the origin's chunk, either listed in the
/// configuration or (when the list is empty) the world's own.
#[derive(Debug)]
struct EndSpikeFeature {
    spikes: Vec<EndSpike>,
    crystal_invulnerable: bool,
    crystal_beam_target: Option<BlockPos>,
}

impl EndSpikeFeature {
    fn decode(object: &Map<String, Value>) -> Result<Self, FeatureError> {
        let spikes = field(object, "spikes")?
            .as_array()
            .ok_or_else(|| invalid("end_spike spikes must be an array"))?
            .iter()
            .map(|spike| {
                let spike = spike
                    .as_object()
                    .ok_or_else(|| invalid("an end spike must be an object"))?;
                Ok(EndSpike {
                    center_x: int_or(spike, "centerX", 0)?,
                    center_z: int_or(spike, "centerZ", 0)?,
                    radius: int_or(spike, "radius", 0)?,
                    height: int_or(spike, "height", 0)?,
                    guarded: bool_or(spike, "guarded", false)?,
                })
            })
            .collect::<Result<Vec<_>, FeatureError>>()?;
        Ok(Self {
            spikes,
            crystal_invulnerable: bool_or(object, "crystal_invulnerable", false)?,
            crystal_beam_target: object
                .get("crystal_beam_target")
                .map(block_pos)
                .transpose()?,
        })
    }
}

impl Placer for EndSpikeFeature {
    fn place(
        &self,
        context: &mut FeatureContext<'_, '_>,
        random: &mut Random,
        origin: BlockPos,
    ) -> bool {
        let level = &mut *context.level;
        let world;
        let spikes: &[EndSpike] = if self.spikes.is_empty() {
            world = end_spikes(level.seed());
            &world
        } else {
            &self.spikes
        };
        for spike in spikes {
            if spike.is_center_within_chunk(origin) {
                place_spike(
                    level,
                    random,
                    spike,
                    self.crystal_invulnerable,
                    self.crystal_beam_target,
                );
            }
        }
        true
    }
}

/// `EndSpikeFeature.placeSpike`: the obsidian column (clearing the air above Y 65 around it),
/// the cage when guarded, and the crystal on a bedrock block with fire.
pub(crate) fn place_spike(
    level: &mut FeatureLevel<'_>,
    random: &mut Random,
    spike: &EndSpike,
    invulnerable: bool,
    beam_target: Option<BlockPos>,
) {
    let obsidian = default_state("minecraft:obsidian");
    let air = default_state("minecraft:air");
    fill_spike_column(level, spike, obsidian, air);
    if spike.guarded {
        build_spike_cage(level, spike);
    }
    place_spike_crystal(level, random, spike, invulnerable, beam_target);
}

/// The spike's obsidian column: inside the squared radius below the spike's height,
/// with the air above the clearing height emptied around it the rest of the box.
fn fill_spike_column(level: &mut FeatureLevel<'_>, spike: &EndSpike, obsidian: u16, air: u16) {
    let radius = spike.radius;
    let column_base = BlockPos::new(
        spike.center_x - radius,
        level.min_y(),
        spike.center_z - radius,
    );
    let column_top = BlockPos::new(
        spike.center_x + radius,
        spike.height + 10,
        spike.center_z + radius,
    );
    let reach = i64::from(radius) * i64::from(radius) + 1;
    for pos in between_closed(column_base, column_top) {
        let east_offset = i64::from(pos.x - spike.center_x);
        let south_offset = i64::from(pos.z - spike.center_z);
        if east_offset * east_offset + south_offset * south_offset <= reach && pos.y < spike.height
        {
            level.set_block(pos, obsidian, UPDATE_ALL);
        } else if pos.y > 65 {
            level.set_block(pos, air, UPDATE_ALL);
        }
    }
}

/// The iron bar cage over a guarded spike's crystal: the four side walls and the lid,
/// each bar joined to the neighbours its position connects to.
fn build_spike_cage(level: &mut FeatureLevel<'_>, spike: &EndSpike) {
    let bars = default_state("minecraft:iron_bars");
    let flag = |value: bool| if value { "true" } else { "false" };
    for east in -2..=2 {
        for south in -2..=2 {
            for rise in 0..=3 {
                let on_east_west_face = east == -2 || east == 2;
                let on_north_south_face = south == -2 || south == 2;
                let is_lid = rise == 3;
                if !(on_east_west_face || on_north_south_face || is_lid) {
                    continue;
                }
                let runs_north_south = on_east_west_face || is_lid;
                let runs_east_west = on_north_south_face || is_lid;
                let mut state = with_property(bars, "north", flag(runs_north_south && south != -2));
                state = with_property(state, "south", flag(runs_north_south && south != 2));
                state = with_property(state, "west", flag(runs_east_west && east != -2));
                state = with_property(state, "east", flag(runs_east_west && east != 2));
                let pos = BlockPos::new(
                    spike.center_x + east,
                    spike.height + rise,
                    spike.center_z + south,
                );
                level.set_block(pos, state, UPDATE_ALL);
            }
        }
    }
}

/// The spike's crystal on its bedrock block, with fire above: the yaw draw comes
/// after every block of the spike was placed, and the bedrock lands before the fire.
fn place_spike_crystal(
    level: &mut FeatureLevel<'_>,
    random: &mut Random,
    spike: &EndSpike,
    invulnerable: bool,
    beam_target: Option<BlockPos>,
) {
    let yaw = random.next_float() * 360.0;
    level.add_entity(end_crystal(spike, yaw, invulnerable, beam_target));
    let crystal_pos = BlockPos::new(spike.center_x, spike.height + 1, spike.center_z);
    level.set_block(
        offset(crystal_pos, 0, -1, 0),
        default_state("minecraft:bedrock"),
        UPDATE_ALL,
    );
    let fire = plank_game::fire::place::get_state(&*level, crystal_pos);
    level.set_block(crystal_pos, fire, UPDATE_ALL);
}

/// The saved form of a spike's end crystal (`Entity.save` of a fresh `EndCrystal` snapped to
/// the spike top); the random UUID is left out, as for every generated entity.
fn end_crystal(
    spike: &EndSpike,
    yaw: f32,
    invulnerable: bool,
    beam_target: Option<BlockPos>,
) -> Compound {
    let doubles = |values: [f64; 3]| Tag::List(values.into_iter().map(Tag::Double).collect());
    let mut nbt = Compound::new()
        .with("id", "minecraft:end_crystal")
        .with(
            "Pos",
            doubles([
                f64::from(spike.center_x) + 0.5,
                f64::from(spike.height + 1),
                f64::from(spike.center_z) + 0.5,
            ]),
        )
        .with("Motion", doubles([0.0; 3]))
        .with(
            "Rotation",
            Tag::List(vec![Tag::Float(yaw), Tag::Float(0.0)]),
        )
        .with("fall_distance", 0.0f64)
        .with("Fire", 0i16)
        .with("Air", 300i16)
        .with("OnGround", false)
        .with("Invulnerable", invulnerable)
        .with("Paper.GeneratedByDragonFight", true)
        .with("PortalCooldown", 0i32);
    if let Some(target) = beam_target {
        nbt.insert("beam_target", vec![target.x, target.y, target.z]);
    }
    nbt.insert("ShowBottom", true);
    nbt
}

// --- end_platform ------------------------------------------------------------------------------

/// `end_platform`: the 5×5 obsidian floor at the arrival point with three blocks of air above.
#[derive(Debug)]
struct EndPlatform;

impl Placer for EndPlatform {
    fn place(
        &self,
        context: &mut FeatureContext<'_, '_>,
        _: &mut Random,
        origin: BlockPos,
    ) -> bool {
        place_end_platform(context.level, origin);
        true
    }
}

/// `EndPlatformFeature.createEndPlatform` without dropping resources: every block of the
/// platform that is not already obsidian (floor) or air (above) is set.
pub fn place_end_platform(level: &mut FeatureLevel<'_>, origin: BlockPos) {
    let obsidian = default_state("minecraft:obsidian");
    let air = default_state("minecraft:air");
    for dz in -2..=2 {
        for dx in -2..=2 {
            for dy in -1..3 {
                let pos = offset(origin, dx, dy, dz);
                let block = if dy == -1 { obsidian } else { air };
                if !same_block(level.block(pos), block) {
                    level.set_block(pos, block, UPDATE_ALL);
                }
            }
        }
    }
}

// --- end_gateway -------------------------------------------------------------------------------

/// `end_gateway`: a gateway block in a bedrock frame, with a fixed exit when configured.
#[derive(Debug)]
struct EndGateway {
    exit: Option<BlockPos>,
    exact: bool,
}

impl EndGateway {
    fn decode(object: &Map<String, Value>) -> Result<Self, FeatureError> {
        let exact = field(object, "exact")?
            .as_bool()
            .ok_or_else(|| invalid("end_gateway exact must be a boolean"))?;
        Ok(Self {
            exit: object.get("exit").map(block_pos).transpose()?,
            exact,
        })
    }
}

impl Placer for EndGateway {
    fn place(
        &self,
        context: &mut FeatureContext<'_, '_>,
        _: &mut Random,
        origin: BlockPos,
    ) -> bool {
        place_end_gateway(
            context.level,
            origin,
            self.exit.map(|exit| (exit, self.exact)),
        );
        true
    }
}

/// `EndGatewayFeature.place`: the gateway at `origin` inside its 3×5×3 frame (bedrock caps and
/// cross arms, air elsewhere). With `exit`, the gateway's block entity gets that exit and its
/// exact-teleport flag.
pub fn place_end_gateway(
    level: &mut FeatureLevel<'_>,
    origin: BlockPos,
    exit: Option<(BlockPos, bool)>,
) {
    let gateway = default_state("minecraft:end_gateway");
    let bedrock = default_state("minecraft:bedrock");
    let air = default_state("minecraft:air");
    for pos in between_closed(offset(origin, -1, -2, -1), offset(origin, 1, 2, 1)) {
        let same_x = pos.x == origin.x;
        let same_y = pos.y == origin.y;
        let same_z = pos.z == origin.z;
        let cap = (pos.y - origin.y).abs() == 2;
        if same_x && same_y && same_z {
            level.set_block(pos, gateway, UPDATE_ALL);
            if let Some(entity) = level.block_entity_mut(pos) {
                // `TheEndGatewayBlockEntity.saveAdditional` always writes the age.
                if !entity.nbt.contains_key("Age") {
                    entity.nbt.insert("Age", 0i64);
                }
                if let Some((target, exact)) = exit {
                    entity
                        .nbt
                        .insert("exit_portal", vec![target.x, target.y, target.z]);
                    if exact {
                        entity.nbt.insert("ExactTeleport", true);
                    } else {
                        entity.nbt.remove("ExactTeleport");
                    }
                }
            }
        } else if same_y {
            level.set_block(pos, air, UPDATE_ALL);
        } else if (cap && same_x && same_z) || ((same_x || same_z) && !cap) {
            level.set_block(pos, bedrock, UPDATE_ALL);
        } else {
            level.set_block(pos, air, UPDATE_ALL);
        }
    }
}

// --- end_island --------------------------------------------------------------------------------

/// `end_island`: a stack of shrinking end stone discs, hanging down from the origin.
#[derive(Debug)]
struct EndIsland;

impl Placer for EndIsland {
    #[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)] // Java's float maths
    fn place(
        &self,
        context: &mut FeatureContext<'_, '_>,
        random: &mut Random,
        origin: BlockPos,
    ) -> bool {
        let level = &mut *context.level;
        let end_stone = default_state("minecraft:end_stone");
        let mut size = random.next_int_bounded(3) as f32 + 4.0;
        let mut y = 0;
        while size > 0.5 {
            let low = (-size).floor() as i32;
            let high = size.ceil() as i32;
            for x in low..=high {
                for z in low..=high {
                    if ((x * x + z * z) as f32) <= (size + 1.0) * (size + 1.0) {
                        level.set_block(offset(origin, x, y, z), end_stone, UPDATE_ALL);
                    }
                }
            }
            size -= random.next_int_bounded(2) as f32 + 0.5;
            y -= 1;
        }
        true
    }
}

// --- chorus_plant ------------------------------------------------------------------------------

/// `chorus_plant`: a chorus tree (`ChorusFlowerBlock.generatePlant` with a spread of 8) on an
/// air block above a chorus-supporting block.
#[derive(Debug)]
struct ChorusPlant;

/// `Direction.Plane.HORIZONTAL`: north, east, south, west.
const HORIZONTAL: [Direction; 4] = [
    Direction::North,
    Direction::East,
    Direction::South,
    Direction::West,
];

fn supports_chorus(state: u16) -> bool {
    let block = super::blockset::block_index(state);
    plank_data::tags::canonical_tag_contains(
        plank_data::game_data::current(),
        "minecraft:block",
        "minecraft:supports_chorus_plant",
        block,
    )
}

impl Placer for ChorusPlant {
    fn place(
        &self,
        context: &mut FeatureContext<'_, '_>,
        random: &mut Random,
        origin: BlockPos,
    ) -> bool {
        let level = &mut *context.level;
        if level.is_empty(origin) && supports_chorus(level.block(offset(origin, 0, -1, 0))) {
            let plant = connected_plant(level, origin);
            level.set_block(origin, plant, UPDATE_CLIENTS);
            spread_chorus(level, origin, random, origin, 8, 0);
            true
        } else {
            false
        }
    }
}

/// `ChorusPlantBlock.getStateWithConnections`: a chorus plant joined to the chorus plants and
/// flowers around it (and, below, to a supporting block).
fn connected_plant(level: &FeatureLevel<'_>, pos: BlockPos) -> u16 {
    let joins = |state: u16| {
        matches!(
            block_name(state),
            "minecraft:chorus_plant" | "minecraft:chorus_flower"
        )
    };
    let flag = |value: bool| if value { "true" } else { "false" };
    let mut state = default_state("minecraft:chorus_plant");
    let below = level.block(offset(pos, 0, -1, 0));
    state = with_property(state, "down", flag(joins(below) || supports_chorus(below)));
    for (direction, name) in [
        (Direction::Up, "up"),
        (Direction::North, "north"),
        (Direction::East, "east"),
        (Direction::South, "south"),
        (Direction::West, "west"),
    ] {
        state = with_property(state, name, flag(joins(level.block(step(pos, direction)))));
    }
    state
}

/// `allNeighborsEmpty`: the four horizontal neighbours, except `ignore`, are air.
fn all_neighbors_empty(level: &FeatureLevel<'_>, pos: BlockPos, ignore: Option<Direction>) -> bool {
    HORIZONTAL
        .into_iter()
        .filter(|direction| Some(*direction) != ignore)
        .all(|direction| level.is_empty(step(pos, direction)))
}

/// Grows one chorus run upward from its base, then sideways runs from the run's top;
/// a run that grows no sideways stem ends in a flower.
fn spread_chorus(
    level: &mut FeatureLevel<'_>,
    current: BlockPos,
    random: &mut Random,
    start: BlockPos,
    max_spread: i32,
    depth: i32,
) {
    let Some(run_height) = raise_chorus_run(level, current, random, depth) else {
        return;
    };
    let run_top = offset(current, 0, run_height, 0);
    let mut grew_sideways = false;
    if depth < 4 {
        // Draw order matters: the stem count first, then one direction per attempted stem.
        let mut stem_attempts = random.next_int_bounded(4);
        if depth == 0 {
            stem_attempts += 1;
        }
        for _ in 0..stem_attempts {
            let side_direction =
                HORIZONTAL[usize::try_from(random.next_int_bounded(4)).unwrap_or(0)];
            let frame = (run_top, start, max_spread, depth, side_direction);
            if try_sideways_run(level, random, frame) {
                grew_sideways = true;
            }
        }
    }
    if !grew_sideways {
        let flower = with_property(default_state("minecraft:chorus_flower"), "age", "5");
        level.set_block(run_top, flower, UPDATE_CLIENTS);
    }
}

/// Raises one upward run from `current`; `None` when a cell above the base is hemmed
/// in, which ends the whole growth (no sideways runs and no flower follow).
fn raise_chorus_run(
    level: &mut FeatureLevel<'_>,
    current: BlockPos,
    random: &mut Random,
    depth: i32,
) -> Option<i32> {
    // Draw order matters: the run length is drawn before any sideways draws in the caller.
    let mut run_height = random.next_int_bounded(4) + 1;
    if depth == 0 {
        run_height += 1;
    }
    for step_index in 0..run_height {
        let upward = offset(current, 0, step_index + 1, 0);
        if !all_neighbors_empty(level, upward, None) {
            return None;
        }
        let upward_state = connected_plant(level, upward);
        level.set_block(upward, upward_state, UPDATE_CLIENTS);
        let below = offset(upward, 0, -1, 0);
        let below_state = connected_plant(level, below);
        level.set_block(below, below_state, UPDATE_CLIENTS);
    }
    Some(run_height)
}

/// Tries one sideways stem from the top of a run, the direction already drawn by the
/// caller. On success the sideways cell and the cell back toward the run are placed,
/// and only then does the next run grow from the sideways cell.
fn try_sideways_run(
    level: &mut FeatureLevel<'_>,
    random: &mut Random,
    frame: (BlockPos, BlockPos, i32, i32, Direction),
) -> bool {
    let (run_top, anchor, spread_limit, depth, side_direction) = frame;
    let sideways_cell = step(run_top, side_direction);
    if (sideways_cell.x - anchor.x).abs() >= spread_limit
        || (sideways_cell.z - anchor.z).abs() >= spread_limit
        || !level.is_empty(sideways_cell)
        || !level.is_empty(offset(sideways_cell, 0, -1, 0))
        || !all_neighbors_empty(level, sideways_cell, Some(side_direction.opposite()))
    {
        return false;
    }
    // Placement order matters: sideways cell, then the cell back toward the run, then the run above it.
    let sideways_state = connected_plant(level, sideways_cell);
    level.set_block(sideways_cell, sideways_state, UPDATE_CLIENTS);
    let back_cell = step(sideways_cell, side_direction.opposite());
    let back_state = connected_plant(level, back_cell);
    level.set_block(back_cell, back_state, UPDATE_CLIENTS);
    spread_chorus(
        level,
        sideways_cell,
        random,
        anchor,
        spread_limit,
        depth + 1,
    );
    true
}

// --- end_podium --------------------------------------------------------------------------------

/// `end_podium`: the exit portal frame.
#[derive(Debug)]
struct EndPodium {
    active: bool,
}

impl Placer for EndPodium {
    fn place(
        &self,
        context: &mut FeatureContext<'_, '_>,
        _: &mut Random,
        origin: BlockPos,
    ) -> bool {
        place_end_podium(context.level, origin, self.active);
        true
    }
}

/// `EndPodiumFeature.place`: the exit portal at `origin` (its centre, at the portal's Y): a
/// bedrock bowl with an end stone rim below, the air cleared above, the bedrock pillar with
/// its four torches, and (when `active`) end portal blocks in the bowl. An active podium
/// replaces blocks as `destroyBlock` does (without the item drops, which generation does not
/// keep).
pub fn place_end_podium(level: &mut FeatureLevel<'_>, origin: BlockPos, active: bool) {
    let bedrock = default_state("minecraft:bedrock");
    let end_stone = default_state("minecraft:end_stone");
    let air = default_state("minecraft:air");
    let portal = default_state("minecraft:end_portal");
    let min = offset(origin, -4, -1, -4);
    let max = offset(origin, 4, 32, 4);
    for pos in between_closed(min, max) {
        let (dx, dy, dz) = (
            f64::from(pos.x - origin.x),
            f64::from(pos.y - origin.y),
            f64::from(pos.z - origin.z),
        );
        let distance = dx * dx + dy * dy + dz * dz;
        let inside_rim = distance < 2.5 * 2.5;
        if !inside_rim && distance >= 3.5 * 3.5 {
            continue;
        }
        if pos.y < origin.y {
            if inside_rim {
                level.set_block(pos, bedrock, UPDATE_ALL);
            } else if active {
                replace_destroying(level, pos, end_stone);
            } else {
                level.set_block(pos, end_stone, UPDATE_ALL);
            }
        } else if pos.y > origin.y {
            if active {
                replace_destroying(level, pos, air);
            } else {
                level.set_block(pos, air, UPDATE_ALL);
            }
        } else if !inside_rim {
            level.set_block(pos, bedrock, UPDATE_ALL);
        } else if active {
            replace_destroying(level, pos, portal);
        } else {
            level.set_block(pos, air, UPDATE_ALL);
        }
    }
    for y in 0..4 {
        level.set_block(offset(origin, 0, y, 0), bedrock, UPDATE_ALL);
    }
    let pillar = offset(origin, 0, 2, 0);
    let torch = default_state("minecraft:wall_torch");
    for (face, facing) in [
        (Direction::North, "north"),
        (Direction::East, "east"),
        (Direction::South, "south"),
        (Direction::West, "west"),
    ] {
        level.set_block(
            step(pillar, face),
            with_property(torch, "facing", facing),
            UPDATE_ALL,
        );
    }
}

/// `dropPreviousAndSetBlock`: unless the block is already `state`'s block, destroy it (set air
/// when it is not air) and set `state`.
fn replace_destroying(level: &mut FeatureLevel<'_>, pos: BlockPos, state: u16) {
    let current = level.block(pos);
    if same_block(current, state) {
        return;
    }
    if !blocks::is_air(current) {
        level.set_block(pos, default_state("minecraft:air"), UPDATE_ALL);
    }
    level.set_block(pos, state, UPDATE_ALL);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spikes_sit_on_a_circle_with_every_size_once() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let spikes = end_spikes(0);
        assert_eq!(spikes.len(), 10);
        let mut heights: Vec<_> = spikes.iter().map(|spike| spike.height).collect();
        heights.sort_unstable();
        assert_eq!(
            heights,
            (0..10).map(|size| 76 + size * 3).collect::<Vec<_>>()
        );
        assert_eq!((spikes[0].center_x, spikes[0].center_z), (42, 0));
        assert_eq!((spikes[5].center_x, spikes[5].center_z), (-42, -1));
        assert_eq!(spikes.iter().filter(|spike| spike.guarded).count(), 2);
        assert!(Arc::ptr_eq(&spikes, &end_spikes(0)));
    }

    /// Paper marks every crystal this feature places as generated by the dragon fight, so
    /// its invulnerable-crystal fix can recognise it later.
    #[test]
    fn spike_crystals_carry_the_generated_tag() {
        let spike = EndSpike {
            center_x: 42,
            center_z: 0,
            radius: 2,
            height: 76,
            guarded: false,
        };
        let nbt = end_crystal(&spike, 0.0, true, None);
        assert_eq!(nbt.boolean("Paper.GeneratedByDragonFight"), Some(true));
    }
}
