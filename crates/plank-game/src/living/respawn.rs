//! Respawn data (M10 design D31, D32): the player's respawn configuration (key `respawn`:
//! dimension, position, angles, forced), the last death location (`LastDeathLocation`) and
//! the respawn position search (`findRespawnPositionAndUseSpawnBlock`).
//!
//! * The codec follows vanilla's: `respawn` is `{dimension, pos: [I; x, y, z], yaw, pitch}`
//!   with `forced` only when set; `LastDeathLocation` is a global position `{dimension, pos}`.
//!   Both keep their dimension (M12): the configuration names the level the player respawns
//!   in ([`RespawnData::config_dimension`]).
//! * [`find_respawn`] answers where a respawning player appears in the configuration's level:
//!   a charged respawn anchor where anchors work (`gameplay/respawn_anchor_works`, the nether;
//!   never in the overworld, S9: even a forced anchor is no respawn block there), a bed whose
//!   rule lets it set the spawn there (`gameplay/bed_rule`, the overworld) at its stand-up
//!   position facing the bed, a forced point whose block and the block above it let a player
//!   respawn inside (+0.5, +0.1, +0.5 with the stored angles; a forced bed whose block is gone
//!   falls back to this, S9), else [`RespawnTarget::Missing`] (`game_event` 0); no
//!   configuration is the world spawn.
//! * [`bed_rule`] and [`respawn_anchor_works`] read a dimension type's attributes (vanilla's
//!   `EnvironmentAttributes.BED_RULE`, `STRAW_BED_RULE` and `RESPAWN_ANCHOR_WORKS`; no vanilla
//!   biome overrides them, so the dimension's value holds everywhere).
//! * [`world_spawn_position`] is the world spawn with the `respawn_radius` fuzz: the
//!   `(2r + 1)²` columns around the spawn visited in a coprime stride from a random start, the
//!   first with a standing surface and room for a player.

use plank_data::game_data::PerVersion;
use plank_nbt::{Compound, Tag};
use plank_types::{BlockPos, ChunkPos, Vec3};
use plank_world::HeightmapKind;
use serde_json::Value as Json;

use crate::blocks::families::state::{self, get_dir, get_int, in_tag, name, with_int};
use crate::entity::collider::collidable;
use crate::entity::mob::kinds::happy_ghast;
use crate::entity::physics::collide::{no_block_collision, no_collision};
use crate::entity::physics::shapes::CollisionContext;
use crate::entity::{Entity, EntityKind};
use crate::world::flags::UpdateFlags;
use crate::world::{BlockWorld, Direction};

/// `BlockPos.offset`.
trait Offset {
    fn offset(self, x: i32, y: i32, z: i32) -> BlockPos;
}

impl Offset for BlockPos {
    fn offset(self, x: i32, y: i32, z: i32) -> BlockPos {
        BlockPos::new(self.x + x, self.y + y, self.z + z)
    }
}

/// The keys of the respawn data.
pub const KEYS: [&str; 2] = ["respawn", "LastDeathLocation"];

/// The overworld's dimension, where a configuration or death location without one is.
pub const OVERWORLD: &str = "minecraft:overworld";

/// `ServerPlayer.RespawnConfig`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RespawnConfig {
    /// The block (bed, anchor, or the forced position).
    pub pos: BlockPos,
    /// The stored yaw.
    pub yaw: f32,
    /// The stored pitch.
    pub pitch: f32,
    /// Set by `/spawnpoint` (no block needed).
    pub forced: bool,
}

/// The player's respawn data.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RespawnData {
    /// The respawn configuration, `None` for the world spawn.
    pub config: Option<RespawnConfig>,
    /// `LastDeathLocation`'s position.
    pub last_death: Option<BlockPos>,
    /// The dimension of the configuration (`None`: overworld).
    config_dimension: Option<String>,
    /// The dimension of `LastDeathLocation` (`None`: overworld).
    last_death_dimension: Option<String>,
}

impl RespawnData {
    /// Reads the keys; malformed values are dropped, as vanilla's codecs do.
    pub fn from_nbt(nbt: &Compound) -> Self {
        let mut data = Self::default();
        if let Some(respawn) = nbt.compound("respawn")
            && let Some((dimension, pos)) = global_pos(respawn)
        {
            data.config = Some(RespawnConfig {
                pos,
                yaw: respawn.float("yaw").unwrap_or(0.0),
                pitch: respawn.float("pitch").unwrap_or(0.0),
                forced: respawn.boolean("forced").unwrap_or(false),
            });
            data.config_dimension = (dimension != OVERWORLD).then_some(dimension);
        }
        if let Some((dimension, pos)) = nbt.compound("LastDeathLocation").and_then(global_pos) {
            data.last_death = Some(pos);
            data.last_death_dimension = (dimension != OVERWORLD).then_some(dimension);
        }
        data
    }

    /// Writes the keys (`forced` only when set).
    pub fn write_nbt(&self, out: &mut Compound) {
        if let Some(config) = self.config {
            let mut respawn = Compound::new()
                .with("dimension", self.config_dimension())
                .with("pos", pos_tag(config.pos))
                .with("yaw", config.yaw)
                .with("pitch", config.pitch);
            if config.forced {
                respawn.insert("forced", true);
            }
            out.insert("respawn", Tag::Compound(respawn));
        }
        if let Some(pos) = self.last_death {
            let dimension = self.last_death_dimension.as_deref().unwrap_or(OVERWORLD);
            out.insert(
                "LastDeathLocation",
                Tag::Compound(
                    Compound::new()
                        .with("dimension", dimension)
                        .with("pos", pos_tag(pos)),
                ),
            );
        }
    }

    /// The dimension of the configuration (`RespawnConfig.getDimensionOrDefault`: the
    /// overworld without one).
    pub fn config_dimension(&self) -> &str {
        self.config_dimension.as_deref().unwrap_or(OVERWORLD)
    }

    /// The configuration when it is in the overworld.
    pub fn overworld_config(&self) -> Option<RespawnConfig> {
        self.config_in(OVERWORLD)
    }

    /// The configuration when it is in `dimension`.
    pub fn config_in(&self, dimension: &str) -> Option<RespawnConfig> {
        self.config.filter(|_| self.config_dimension() == dimension)
    }

    /// `setRespawnPosition(config, …)` in the overworld; see [`Self::set_config_in`].
    pub fn set_config(&mut self, config: Option<RespawnConfig>) -> bool {
        self.set_config_in(OVERWORLD, config)
    }

    /// `setRespawnPosition(config, …)` with a configuration in `dimension` (`None` clears
    /// it). Returns whether the position changed (`isSamePosition`: dimension and block),
    /// which decides `block.minecraft.set_spawn`.
    pub fn set_config_in(&mut self, dimension: &str, config: Option<RespawnConfig>) -> bool {
        let same = match (self.config, config) {
            (Some(old), Some(new)) => old.pos == new.pos && self.config_dimension() == dimension,
            _ => false,
        };
        self.config = config;
        self.config_dimension =
            (config.is_some() && dimension != OVERWORLD).then(|| dimension.to_owned());
        !same
    }

    /// Whether the configuration is the block `pos` in `dimension` (`isSamePosition`).
    pub fn is_config_at(&self, dimension: &str, pos: BlockPos) -> bool {
        self.config_in(dimension)
            .is_some_and(|config| config.pos == pos)
    }

    /// Records the death location (`LastDeathLocation`) in the overworld.
    pub fn set_last_death(&mut self, pos: BlockPos) {
        self.set_last_death_in(OVERWORLD, pos);
    }

    /// Records the death location (`LastDeathLocation`) in `dimension`.
    pub fn set_last_death_in(&mut self, dimension: &str, pos: BlockPos) {
        self.last_death = Some(pos);
        self.last_death_dimension = (dimension != OVERWORLD).then(|| dimension.to_owned());
    }

    /// `LastDeathLocation` as `(dimension, position)`.
    pub fn last_death_location(&self) -> Option<(String, BlockPos)> {
        self.last_death.map(|pos| {
            (
                self.last_death_dimension
                    .clone()
                    .unwrap_or_else(|| OVERWORLD.to_owned()),
                pos,
            )
        })
    }
}

/// A `GlobalPos`: `dimension` and a 3-int `pos`.
fn global_pos(compound: &Compound) -> Option<(String, BlockPos)> {
    let dimension = compound.string("dimension")?.to_owned();
    let pos = match compound.int_array("pos")? {
        [x, y, z] => BlockPos::new(*x, *y, *z),
        _ => return None,
    };
    Some((dimension, pos))
}

fn pos_tag(pos: BlockPos) -> Tag {
    Tag::IntArray(vec![pos.x, pos.y, pos.z])
}

/// Where a respawning player appears (`findRespawnPositionAndUseSpawnBlock`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum RespawnTarget {
    /// At a respawn block or the forced position: feet position and angles.
    Block {
        /// Feet position.
        pos: plank_types::Vec3,
        /// Yaw.
        yaw: f32,
        /// Pitch.
        pitch: f32,
        /// A respawn anchor's charge was used (the deplete sound goes to the player).
        anchor: bool,
    },
    /// The configured block is missing or obstructed: the world spawn, with `game_event` 0.
    Missing,
    /// No configuration: the world spawn with the radius fuzz.
    WorldSpawn,
}

/// The respawn position for `data` in the overworld (consuming an anchor charge when used),
/// where respawn anchors never work; see [`find_respawn`].
pub fn respawn_target(world: &mut dyn BlockWorld, data: &RespawnData) -> RespawnTarget {
    find_respawn(world, data, OVERWORLD)
}

/// `findRespawnAndUseSpawnBlock` for the configuration of `data` when it is in `dimension`
/// (the level `world` shows), consuming an anchor charge when used; no configuration, or one
/// in another dimension, is [`RespawnTarget::WorldSpawn`].
pub fn find_respawn(
    world: &mut dyn BlockWorld,
    data: &RespawnData,
    dimension: &str,
) -> RespawnTarget {
    find_respawn_with(world, data, dimension, true)
}

/// [`find_respawn`] with `consumeSpawnBlock` (M12 Q2: leaving the end through its portal
/// uses an anchor without consuming a charge).
pub fn find_respawn_with(
    world: &mut dyn BlockWorld,
    data: &RespawnData,
    dimension: &str,
    use_charge: bool,
) -> RespawnTarget {
    let Some(config) = data.config_in(dimension) else {
        return RespawnTarget::WorldSpawn;
    };
    let pos = config.pos;
    let block = world.state(pos);
    if name(block) == "minecraft:respawn_anchor" {
        let charges = get_int(block, "charges").unwrap_or(0);
        if respawn_anchor_works(dimension) && (config.forced || charges > 0) {
            let Some(feet) = anchor_stand_up(world.as_dyn(), pos) else {
                return RespawnTarget::Missing;
            };
            if !config.forced && use_charge {
                world.set_block_default(
                    pos,
                    with_int(block, "charges", charges - 1),
                    UpdateFlags::ALL,
                );
            }
            return RespawnTarget::Block {
                pos: feet,
                yaw: look_yaw(feet, pos),
                pitch: 0.0,
                anchor: true,
            };
        }
    } else if is_bed(block)
        && bed_rule(dimension, false)
            .can_set_spawn
            .test(world.as_dyn())
    {
        let facing = get_dir(block, "facing").unwrap_or(Direction::North);
        return match bed_stand_up(world.as_dyn(), pos, facing, config.yaw) {
            Some(feet) => RespawnTarget::Block {
                pos: feet,
                yaw: look_yaw(feet, pos),
                pitch: 0.0,
                anchor: false,
            },
            None => RespawnTarget::Missing,
        };
    }
    if !config.forced {
        return RespawnTarget::Missing;
    }
    let above = world.state(pos.offset(0, 1, 0));
    if possible_to_respawn_in(block) && possible_to_respawn_in(above) {
        RespawnTarget::Block {
            pos: Vec3::new(
                f64::from(pos.x) + 0.5,
                f64::from(pos.y) + 0.1,
                f64::from(pos.z) + 0.5,
            ),
            yaw: config.yaw,
            pitch: config.pitch,
            anchor: false,
        }
    } else {
        RespawnTarget::Missing
    }
}

/// `BedRule.Rule`: when a bed lets a player sleep or set the spawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BedCondition {
    /// `always`.
    Always,
    /// `when_dark` (`Level.isDarkOutside`: the sky darkened by 4 or more).
    WhenDark,
    /// `never`.
    Never,
}

impl BedCondition {
    fn parse(json: Option<&Json>) -> Self {
        match json.and_then(Json::as_str) {
            Some("always") => Self::Always,
            Some("when_dark") => Self::WhenDark,
            _ => Self::Never,
        }
    }

    /// `Rule.test(level)` in the level `world` shows.
    pub fn test(self, world: &dyn BlockWorld) -> bool {
        match self {
            Self::Always => true,
            Self::WhenDark => world.context_ref().environment.sky_darken >= 4,
            Self::Never => false,
        }
    }
}

/// `BedRule`: what using a bed does in a dimension.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools, reason = "the attribute's own fields")]
pub struct BedRule {
    /// `can_sleep`.
    pub can_sleep: BedCondition,
    /// `can_set_spawn`.
    pub can_set_spawn: BedCondition,
    /// `destroy_on_use`: using the bed destroys it (a bed explodes).
    pub destroy_on_use: bool,
    /// `destroy_on_leave`: leaving the bed destroys it.
    pub destroy_on_leave: bool,
    /// `error_message`'s translation key, when it is a translatable text.
    pub error_message: Option<&'static str>,
}

impl BedRule {
    /// `BedRule.CAN_SLEEP_WHEN_DARK`, the attribute's default.
    pub const CAN_SLEEP_WHEN_DARK: Self = Self {
        can_sleep: BedCondition::WhenDark,
        can_set_spawn: BedCondition::Always,
        destroy_on_use: false,
        destroy_on_leave: false,
        error_message: Some("block.minecraft.bed.no_sleep"),
    };

    /// `BedRule.DESTROY_ON_LEAVE`, the straw bed attribute's default.
    pub const DESTROY_ON_LEAVE: Self = Self {
        can_sleep: BedCondition::WhenDark,
        can_set_spawn: BedCondition::Never,
        destroy_on_use: false,
        destroy_on_leave: true,
        error_message: Some("block.minecraft.bed.no_sleep"),
    };

    fn parse(json: &Json) -> Self {
        let flag = |key: &str| json.get(key).and_then(Json::as_bool).unwrap_or(false);
        // Parsed once per dimension type for the whole run (`spawn_block_facts`).
        let error_message = json
            .get("error_message")
            .and_then(|message| message.get("translate"))
            .and_then(Json::as_str)
            .map(|key| &*Box::leak(key.to_owned().into_boxed_str()));
        Self {
            can_sleep: BedCondition::parse(json.get("can_sleep")),
            can_set_spawn: BedCondition::parse(json.get("can_set_spawn")),
            destroy_on_use: flag("destroy_on_use"),
            destroy_on_leave: flag("destroy_on_leave"),
            error_message,
        }
    }
}

/// The spawn-block attributes of one dimension type.
#[derive(Debug, Clone, Copy)]
struct SpawnBlockFacts {
    bed: BedRule,
    straw_bed: BedRule,
    anchors_work: bool,
}

/// The spawn-block attributes of the dimension type `dimension`, from the registry data.
fn spawn_block_facts(dimension: &str) -> Option<SpawnBlockFacts> {
    static FACTS: PerVersion<Vec<(&'static str, SpawnBlockFacts)>> = PerVersion::new();
    FACTS
        .get_or_init(|| {
            plank_data::registry::registry_data("minecraft:dimension_type")
                .unwrap_or_default()
                .iter()
                .filter_map(|(id, json)| {
                    let json: Json = serde_json::from_str(json).ok()?;
                    let attributes = json.get("attributes");
                    let attribute = |key: &str| attributes.and_then(|map| map.get(key));
                    let rule = |key: &str, default: BedRule| {
                        attribute(key).map_or(default, BedRule::parse)
                    };
                    Some((
                        *id,
                        SpawnBlockFacts {
                            bed: rule("minecraft:gameplay/bed_rule", BedRule::CAN_SLEEP_WHEN_DARK),
                            straw_bed: rule(
                                "minecraft:gameplay/straw_bed_rule",
                                BedRule::DESTROY_ON_LEAVE,
                            ),
                            anchors_work: attribute("minecraft:gameplay/respawn_anchor_works")
                                .and_then(Json::as_bool)
                                .unwrap_or(false),
                        },
                    ))
                })
                .collect()
        })
        .iter()
        .find(|(id, _)| *id == dimension)
        .map(|(_, facts)| *facts)
}

/// The bed rule of `dimension` (`gameplay/bed_rule`, or `gameplay/straw_bed_rule` for a
/// straw bed); the attribute's default for a dimension the data does not know.
pub fn bed_rule(dimension: &str, straw: bool) -> BedRule {
    match (spawn_block_facts(dimension), straw) {
        (Some(facts), false) => facts.bed,
        (Some(facts), true) => facts.straw_bed,
        (None, false) => BedRule::CAN_SLEEP_WHEN_DARK,
        (None, true) => BedRule::DESTROY_ON_LEAVE,
    }
}

/// `RespawnAnchorBlock.canSetSpawn`: `gameplay/respawn_anchor_works` of `dimension` (the
/// nether's; `false`, the default, elsewhere).
pub fn respawn_anchor_works(dimension: &str) -> bool {
    spawn_block_facts(dimension).is_some_and(|facts| facts.anchors_work)
}

/// Whether the state is a bed the running version has (every `AbstractBedBlock`, the straw
/// bed included), not only the blocks of `#minecraft:beds`.
fn is_bed(state: u16) -> bool {
    crate::blocks::families::family(state) == crate::blocks::families::Family::Bed
}

/// `Block.isPossibleToRespawnInThis`: neither solid nor a liquid; banners, signs and pressure
/// plates always.
pub fn possible_to_respawn_in(state: u16) -> bool {
    let block = name(state);
    if block.ends_with("_banner") || block.ends_with("_sign") || block.ends_with("_pressure_plate")
    {
        return true;
    }
    // `BlockState.liquid()`: water, lava and bubble columns (the `liquid` block property).
    let liquid = plank_data::physics::block_of_state(state).is_some_and(|block| block.liquid);
    !state::is_solid(state) && !liquid
}

/// The yaw of a body at `feet` looking at the bottom centre of `towards`
/// (`RespawnPosAngle.of` and `LivingEntity.stopSleeping`): the 3D direction normalized,
/// the official arc tangent, the FLOAT pi as divisor, narrowed to float at the end. A spot
/// straight east of a bed therefore looks at 89.999992, not 90.
#[allow(
    clippy::cast_possible_truncation,
    reason = "vanilla narrows the angle to float"
)]
pub fn look_yaw(feet: Vec3, towards: BlockPos) -> f32 {
    let dx = f64::from(towards.x) + 0.5 - feet.x;
    let dy = f64::from(towards.y) - feet.y;
    let dz = f64::from(towards.z) + 0.5 - feet.z;
    let length = (dx * dx + dy * dy + dz * dz).sqrt();
    let (x, z) = if length < 1.0E-5 {
        (0.0, 0.0)
    } else {
        (dx / length, dz / length)
    };
    let radians_to_degrees = f64::from(std::f32::consts::PI);
    wrap_degrees(crate::util::mth::atan2(z, x) * 180.0 / radians_to_degrees - 90.0) as f32
}

/// `AbstractBedBlock.getSleepHeight` of the bed state `state` at `pos`, as an absolute Y:
/// the top of the collision shape, `None` for an empty shape. A straw bed's head takes its
/// foot's shape and has none without its foot (`StrawBedBlock.getSleepHeight`).
pub fn bed_sleep_height(world: &dyn BlockWorld, state: u16, pos: BlockPos) -> Option<f64> {
    let mut lies_on = state;
    if name(state) == "minecraft:straw_bed" && state::get(state, "part") == Some("head") {
        let (x, z) = match get_dir(state, "facing")? {
            Direction::North => (0, 1),
            Direction::South => (0, -1),
            Direction::West => (1, 0),
            Direction::East => (-1, 0),
            Direction::Down | Direction::Up => return None,
        };
        lies_on = world.state(pos.offset(x, 0, z));
        if name(lies_on) != "minecraft:straw_bed" || state::get(lies_on, "part") != Some("foot") {
            return None;
        }
    }
    let shape = crate::blocks::support::collision_shape(lies_on);
    let max_y = shape.iter().map(|box_| box_[4]).reduce(f64::max)?;
    Some(f64::from(pos.y) + max_y)
}

/// The bed's part of `LivingEntity.stopSleeping` for a body of `who` facing `yaw`, whose
/// sleeping position is `bed`: the bed is freed, then `onStopSleeping` (a straw bed breaks),
/// then `findStandUpPosition`, or the spot above the bed when there is none. Returns where
/// the body stands and the yaw looking back at the bed, `None` when `bed` holds no bed
/// block (the body then gets up where it lies).
pub fn leave_bed(
    world: &mut dyn BlockWorld,
    bed: BlockPos,
    yaw: f32,
    who: Dismount,
) -> Option<(Vec3, f32)> {
    let state = world.state(bed);
    if crate::blocks::families::family(state) != crate::blocks::families::Family::Bed {
        return None;
    }
    let awake = state::with_bool(state, "occupied", false);
    world.set_block_default(bed, awake, UpdateFlags::ALL);
    let dimension = world.context_ref().environment.dimension;
    let straw = name(state) == "minecraft:straw_bed";
    if bed_rule(dimension, straw).destroy_on_leave {
        crate::blocks::sign::play_block_sound(world, bed, "minecraft:block.straw_bed.break_leave");
        world.set_block_default(bed, 0, UpdateFlags::ALL);
    }
    let facing = get_dir(state, "facing").unwrap_or(Direction::North);
    let stand = bed_stand_up_for(world.as_dyn(), bed, facing, yaw, who).unwrap_or_else(|| {
        Vec3::new(
            f64::from(bed.x) + 0.5,
            f64::from(bed.y + 1) + 0.1,
            f64::from(bed.z) + 0.5,
        )
    });
    Some((stand, look_yaw(stand, bed)))
}

/// `Mth.wrapDegrees` for doubles.
fn wrap_degrees(degrees: f64) -> f64 {
    let mut wrapped = degrees % 360.0;
    if wrapped >= 180.0 {
        wrapped -= 360.0;
    }
    if wrapped < -180.0 {
        wrapped += 360.0;
    }
    wrapped
}

/// `Direction.isFacingAngle(yaw)`.
fn is_facing_angle(direction: Direction, yaw: f32) -> bool {
    let radians = yaw.to_radians();
    let [x, _, z] = state::step(direction);
    #[allow(clippy::cast_precision_loss, reason = "unit steps")]
    let dot = x as f32 * -radians.sin() + z as f32 * radians.cos();
    dot > 0.0
}

/// `BedBlock.findStandUpPosition` for a player at the bed block `pos` facing `facing`, with
/// the stored `yaw` choosing the side.
pub fn bed_stand_up(
    world: &dyn BlockWorld,
    pos: BlockPos,
    facing: Direction,
    yaw: f32,
) -> Option<Vec3> {
    bed_stand_up_for(world, pos, facing, yaw, Dismount::PLAYER)
}

/// What `findSafeDismountLocation` reads of the entity type that gets out: the box of its
/// default dimensions and its dangers.
#[derive(Debug, Clone, Copy)]
pub struct Dismount {
    /// The type's width.
    pub width: f64,
    /// The type's height.
    pub height: f64,
    /// Burning blocks are no danger to it (`fireImmune`).
    pub fire_immune: bool,
    /// A player also refuses the `invalid_spawn_inside` blocks.
    pub player: bool,
}

impl Dismount {
    /// A player's own dimensions and dangers.
    pub const PLAYER: Self = Self {
        width: 0.6,
        height: 1.8,
        fire_immune: false,
        player: true,
    };
}

/// `BedBlock.findStandUpPosition` for `who` ([`bed_stand_up`]).
pub fn bed_stand_up_for(
    world: &dyn BlockWorld,
    pos: BlockPos,
    facing: Direction,
    yaw: f32,
    who: Dismount,
) -> Option<Vec3> {
    let right = state::clockwise(facing);
    let side = if is_facing_angle(right, yaw) {
        state::counter_clockwise(facing)
    } else {
        right
    };
    let surround = bed_surround_offsets(facing, side);
    let above = bed_above_offsets(facing);
    if is_bed(world.state(pos.offset(0, -1, 0))) {
        // A bunk bed.
        let below = pos.offset(0, -1, 0);
        return stand_up_at(world, pos, &surround, true, who)
            .or_else(|| stand_up_at(world, below, &surround, true, who))
            .or_else(|| stand_up_at(world, pos, &above, true, who))
            .or_else(|| stand_up_at(world, pos, &surround, false, who))
            .or_else(|| stand_up_at(world, below, &surround, false, who))
            .or_else(|| stand_up_at(world, pos, &above, false, who));
    }
    let all: Vec<[i32; 2]> = surround.iter().chain(above.iter()).copied().collect();
    stand_up_at(world, pos, &all, true, who).or_else(|| stand_up_at(world, pos, &all, false, who))
}

/// `bedSurroundStandUpOffsets`.
fn bed_surround_offsets(facing: Direction, side: Direction) -> [[i32; 2]; 10] {
    let [fx, _, fz] = state::step(facing);
    let [sx, _, sz] = state::step(side);
    [
        [sx, sz],
        [sx - fx, sz - fz],
        [sx - fx * 2, sz - fz * 2],
        [-fx * 2, -fz * 2],
        [-sx - fx * 2, -sz - fz * 2],
        [-sx - fx, -sz - fz],
        [-sx, -sz],
        [-sx + fx, -sz + fz],
        [fx, fz],
        [sx + fx, sz + fz],
    ]
}

/// `bedAboveStandUpOffsets`.
fn bed_above_offsets(facing: Direction) -> [[i32; 2]; 2] {
    let [fx, _, fz] = state::step(facing);
    [[0, 0], [-fx, -fz]]
}

/// `findStandUpPositionAtOffset`.
fn stand_up_at(
    world: &dyn BlockWorld,
    pos: BlockPos,
    offsets: &[[i32; 2]],
    avoid_danger: bool,
    who: Dismount,
) -> Option<Vec3> {
    offsets
        .iter()
        .find_map(|[x, z]| safe_dismount(world, pos.offset(*x, 0, *z), avoid_danger, who))
}

/// `RespawnAnchorBlock.findStandUpPosition`: the eight neighbours around the anchor, the same
/// one block lower, one block higher, then the block above.
pub fn anchor_stand_up(world: &dyn BlockWorld, pos: BlockPos) -> Option<Vec3> {
    const AROUND: [[i32; 2]; 8] = [
        [0, -1],
        [-1, 0],
        [0, 1],
        [1, 0],
        [-1, -1],
        [1, -1],
        [-1, 1],
        [1, 1],
    ];
    let offsets: Vec<[i32; 3]> = [0, -1, 1]
        .iter()
        .flat_map(|dy| AROUND.iter().map(move |[x, z]| [*x, *dy, *z]))
        .chain(std::iter::once([0, 1, 0]))
        .collect();
    let at = |avoid_danger: bool| {
        offsets.iter().find_map(|[x, y, z]| {
            let at = pos.offset(*x, *y, *z);
            safe_dismount(world, at, avoid_danger, Dismount::PLAYER)
        })
    };
    at(true).or_else(|| at(false))
}

/// `DismountHelper.findSafeDismountLocation` for `who` at the block `pos`.
fn safe_dismount(
    world: &dyn BlockWorld,
    pos: BlockPos,
    avoid_danger: bool,
    who: Dismount,
) -> Option<Vec3> {
    let here = world.state(pos);
    if avoid_danger && is_dangerous(here, who.fire_immune) {
        return None;
    }
    let below = pos.offset(0, -1, 0);
    let floor = floor_height(here, world.state(below))?;
    if avoid_danger && floor <= 0.0 && is_dangerous(world.state(below), who.fire_immune) {
        return None;
    }
    let feet = Vec3::new(
        f64::from(pos.x) + 0.5,
        f64::from(pos.y) + floor,
        f64::from(pos.z) + 0.5,
    );
    if !can_dismount_to(world, feet, who.width, who.height) {
        return None;
    }
    let invalid = |state: u16| in_tag(state, "minecraft:invalid_spawn_inside");
    if who.player && (invalid(here) || invalid(world.state(pos.offset(0, 1, 0)))) {
        return None;
    }
    Some(feet)
}

/// `DismountHelper.canDismountTo` for a passenger box `width` × `height` at `feet`: no block
/// collision there. M11d SK-R reuses it for the mount seam's dismount search.
pub(crate) fn can_dismount_to(world: &dyn BlockWorld, feet: Vec3, width: f64, height: f64) -> bool {
    let half = width / 2.0;
    let box_ = [
        feet.x - half,
        feet.y,
        feet.z - half,
        feet.x + half,
        feet.y + height,
        feet.z + half,
    ];
    no_collision(world, &box_, &CollisionContext::empty())
}

/// `getBlockFloorHeight` over the non-climbable collision shapes of the block and the one
/// below; `None` when it is not a valid floor (`isBlockFloorValid`). `pub(crate)`: M11d
/// SK-R's dismount search reuses it.
/// The top of a state's non-climbable collision shape (`getBlockFloorHeight`
/// of one block: `None` for an empty shape).
pub(crate) fn shape_top(state: u16) -> Option<f64> {
    non_climbable_shape(state)
        .iter()
        .map(|b| b[4])
        .fold(None, |max: Option<f64>, y| {
            Some(max.map_or(y, |m| m.max(y)))
        })
}

pub(crate) fn floor_height(here: u16, below: u16) -> Option<f64> {
    let top = shape_top;
    let height = match top(here) {
        Some(height) => height,
        None => match top(below) {
            Some(below) if below >= 1.0 => below - 1.0,
            _ => return None,
        },
    };
    (height < 1.0).then_some(height)
}

/// `DismountHelper.nonClimbableShape`: the collision shape unless the block is climbable or
/// an open trapdoor.
fn non_climbable_shape(state: u16) -> &'static [[f64; 6]] {
    let open_trapdoor = name(state).ends_with("_trapdoor") && state::get_bool(state, "open");
    if in_tag(state, "minecraft:climbable") || open_trapdoor {
        return &[];
    }
    plank_data::physics::state(state).map_or(&[], |p| p.collision_shape())
}

/// `EntityType.isBlockDangerous`: burning blocks (unless the type is fire immune), wither
/// roses, sweet berry bushes, cacti and powder snow.
fn is_dangerous(state: u16, fire_immune: bool) -> bool {
    let block = name(state);
    let lit_campfire = block.ends_with("campfire") && state::get_bool(state, "lit");
    let burning = in_tag(state, "minecraft:fire")
        || lit_campfire
        || matches!(
            block,
            "minecraft:lava" | "minecraft:magma_block" | "minecraft:lava_cauldron"
        );
    (!fire_immune && burning)
        || matches!(
            block,
            "minecraft:wither_rose"
                | "minecraft:sweet_berry_bush"
                | "minecraft:cactus"
                | "minecraft:powder_snow"
        )
}

/// A standing player's box (0.6 × 1.8) at `feet`.
fn player_box(feet: Vec3) -> [f64; 6] {
    [
        feet.x - 0.3,
        feet.y,
        feet.z - 0.3,
        feet.x + 0.3,
        feet.y + 1.8,
        feet.z + 0.3,
    ]
}

/// `getCoprime` with Paper's fix (MC-302446): the first stride from 17 that is coprime to
/// the whole candidate area, so an area divisible by 17 (a 51×51 square) is sampled whole
/// instead of revisiting one seventeenth of its columns.
const fn coprime(count: i32) -> i32 {
    if count <= 16 {
        return count - 1;
    }
    let mut stride = 17;
    while gcd(stride, count) != 1 {
        stride += 1;
    }
    stride
}

/// The greatest common divisor (Euclid).
const fn gcd(mut a: i32, mut b: i32) -> i32 {
    while b != 0 {
        let rest = a % b;
        a = b;
        b = rest;
    }
    a
}

/// `PlayerSpawnFinder.ABSOLUTE_MAX_ATTEMPTS`: how many candidate columns the walk tries.
const MAX_SPAWN_ATTEMPTS: i32 = 1024;

/// `findSpawn`'s radius against the world border: the floored distance to the border caps
/// the radius, and a distance of at most 1 forces the radius to 1.
pub fn spawn_radius_for_border(radius: i32, distance_to_border: f64) -> i32 {
    let mut radius = radius.max(0);
    #[allow(
        clippy::cast_possible_truncation,
        reason = "Mth.floor saturates like the cast"
    )]
    let distance = distance_to_border.floor() as i32;
    if distance < radius {
        radius = distance;
    }
    if distance <= 1 {
        radius = 1;
    }
    radius
}

/// `fixupSpawnHeight`: from `pos`, up out of collision and liquid, then down to the floor,
/// as the bottom centre of the result. The way up stops at the highest block layer
/// (`LevelHeightAccessor.getMaxY`).
pub fn fixup_spawn_height(world: &dyn BlockWorld, pos: BlockPos) -> Vec3 {
    let min_y = world.min_y();
    let max_y = min_y + world.height() - 1;
    let mut y = pos.y;
    while !fits(world, bottom_centre(pos.x, y, pos.z)) && y < max_y {
        y += 1;
    }
    y -= 1;
    while fits(world, bottom_centre(pos.x, y, pos.z)) && y > min_y {
        y -= 1;
    }
    y += 1;
    bottom_centre(pos.x, y, pos.z)
}

/// The bottom centre of the block `(x, y, z)`.
fn bottom_centre(x: i32, y: i32, z: i32) -> Vec3 {
    Vec3::new(f64::from(x) + 0.5, f64::from(y), f64::from(z) + 0.5)
}

/// `noCollisionNoLiquid`: whether a standing player's box at `feet` meets no block
/// collision, no water or lava block and no entity that can be collided with (a boat, a
/// shulker). The world border takes no part (the official call names no entity). A
/// waterlogged block or a water plant counts only by its own shape: the official test
/// gives a whole cube to liquid blocks alone.
fn fits(world: &dyn BlockWorld, feet: Vec3) -> bool {
    let aabb = player_box(feet);
    no_block_collision(world, &aabb, &CollisionContext::empty())
        && !liquid_block_in(world, &aabb)
        && !collidable_entity_in(world, &aabb)
}

/// Whether a water or lava block meets `aabb`.
fn liquid_block_in(world: &dyn BlockWorld, aabb: &[f64; 6]) -> bool {
    #[allow(
        clippy::cast_possible_truncation,
        reason = "block coordinates of a box inside the world"
    )]
    let range = |axis: usize| (aabb[axis].floor() as i32)..(aabb[axis + 3].ceil() as i32);
    range(0).any(|x| {
        range(1).any(|y| {
            range(2).any(|z| {
                matches!(
                    name(world.state(BlockPos::new(x, y, z))),
                    "minecraft:water" | "minecraft:lava"
                )
            })
        })
    })
}

/// `EntityGetter.getEntityCollisions` of no entity: whether a stored entity that can be
/// collided with meets `aabb`.
fn collidable_entity_in(world: &dyn BlockWorld, aabb: &[f64; 6]) -> bool {
    const INFLATE: f64 = 1.0e-7;
    let meets = |other: [f64; 6]| {
        (0..3).all(|axis| {
            aabb[axis] - INFLATE < other[axis + 3] && aabb[axis + 3] + INFLATE > other[axis]
        })
    };
    !world
        .context_ref()
        .entities
        .entities_in(aabb, |entity| {
            (collidable(entity) || stays_still(entity)) && meets(entity.bounding_box())
        })
        .is_empty()
}

/// `HappyGhast.canBeCollidedWith` of no entity: a live adult on its still timeout.
fn stays_still(entity: &Entity) -> bool {
    let EntityKind::Mob(mob) = &entity.kind else {
        return false;
    };
    entity.base.is_alive()
        && !mob.is_baby()
        && happy_ghast::data(mob).is_some_and(|data| data.still_timeout > 0)
}

/// Where a walk over the `respawn_radius` square stands.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SpawnStep {
    /// The position is decided.
    Found(Vec3),
    /// The next column to test is in this chunk, which is not loaded.
    NeedsChunk(ChunkPos),
}

/// The walk of `PlayerSpawnFinder` over the `(2r + 1)²` columns around a suggested spawn
/// block: sampled from a random start below the area in a stride coprime to the whole area
/// (Paper, MC-302446), for at most [`MAX_SPAWN_ATTEMPTS`] attempts, the first whose surface
/// a player can stand on with room above; [`fixup_spawn_height`] at the suggestion when
/// none fits. First joins and world-spawn respawns both run it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SpawnSearch {
    spawn: BlockPos,
    radius: i32,
    ceiling: Option<i32>,
    first: i32,
    next: i32,
}

impl SpawnSearch {
    /// A walk of `radius` around `spawn` from the start `start(area)`, a fresh random below
    /// `area`. `ceiling` is the generator's spawn height in a level with a ceiling, `None`
    /// elsewhere ([`spawn_candidate`]).
    pub fn new(
        spawn: BlockPos,
        radius: i32,
        ceiling: Option<i32>,
        start: impl FnOnce(i32) -> i32,
    ) -> Self {
        let radius = radius.max(0);
        let mut search = Self {
            spawn,
            radius,
            ceiling,
            first: 0,
            next: 0,
        };
        search.first = start(search.area());
        search
    }

    fn diameter(&self) -> i32 {
        self.radius.saturating_mul(2).saturating_add(1)
    }

    fn area(&self) -> i32 {
        self.diameter().saturating_mul(self.diameter())
    }

    fn attempts(&self) -> i32 {
        self.area().min(MAX_SPAWN_ATTEMPTS)
    }

    /// The column of attempt `step`.
    fn column(&self, step: i32) -> (i32, i32) {
        let area = self.area();
        let index = (i64::from(self.first) + i64::from(coprime(area)) * i64::from(step))
            .rem_euclid(i64::from(area));
        let index = i32::try_from(index).unwrap_or(0);
        let diameter = self.diameter();
        (
            self.spawn.x + index % diameter - self.radius,
            self.spawn.z + index / diameter - self.radius,
        )
    }

    /// Tests the columns not yet tested, as far as they are loaded. Vanilla loads (or
    /// generates) each candidate's chunk before testing it
    /// (`PlayerSpawnFinder.scheduleCandidate`); a caller that cannot load synchronously
    /// loads the named chunk and calls again. A tested column is not tested again.
    pub fn advance(&mut self, world: &dyn BlockWorld) -> SpawnStep {
        let loaded = |x: i32, z: i32| world.is_loaded(BlockPos::new(x, world.min_y(), z));
        while self.next < self.attempts() {
            let (x, z) = self.column(self.next);
            if !loaded(x, z) {
                return SpawnStep::NeedsChunk(BlockPos::new(x, 0, z).chunk());
            }
            if let Some(feet) = spawn_candidate(world, x, z, self.ceiling) {
                return SpawnStep::Found(feet);
            }
            self.next += 1;
        }
        // No candidate: the height fix-up reads the spawn column.
        if !loaded(self.spawn.x, self.spawn.z) {
            return SpawnStep::NeedsChunk(self.spawn.chunk());
        }
        SpawnStep::Found(fixup_spawn_height(world, self.spawn))
    }

    /// The position in a world whose candidate chunks are loaded: an unloaded column is
    /// rejected.
    fn position(&self, world: &dyn BlockWorld) -> Vec3 {
        (self.next..self.attempts())
            .find_map(|step| {
                let (x, z) = self.column(step);
                spawn_candidate(world, x, z, self.ceiling)
            })
            .unwrap_or_else(|| fixup_spawn_height(world, self.spawn))
    }
}

/// The world spawn with the `respawn_radius` fuzz (`adjustSpawnLocation`), in a world whose
/// candidate chunks are loaded: a [`SpawnSearch`] from the start `start(area)`.
pub fn world_spawn_position(
    world: &dyn BlockWorld,
    spawn: BlockPos,
    radius: i32,
    ceiling: Option<i32>,
    start: impl FnOnce(i32) -> i32,
) -> Vec3 {
    SpawnSearch::new(spawn, radius, ceiling, start).position(world)
}

/// The chunk [`world_spawn_position`] with the same arguments would read before its answer
/// is final, when that chunk is not loaded; `None` when every chunk the walk needs is.
pub fn world_spawn_unloaded_chunk(
    world: &dyn BlockWorld,
    spawn: BlockPos,
    radius: i32,
    ceiling: Option<i32>,
    first: i32,
) -> Option<ChunkPos> {
    match SpawnSearch::new(spawn, radius, ceiling, |_| first).advance(world) {
        SpawnStep::NeedsChunk(chunk) => Some(chunk),
        SpawnStep::Found(_) => None,
    }
}

/// One candidate column of the spawn search (`getLevelRespawnPos` and
/// `noCollisionNoLiquid`): the bottom centre above the column's surface when a player fits
/// there, `None` otherwise. `ceiling` is the generator's spawn height in a level with a
/// ceiling, where the surface is looked for from there down and never on the roof.
pub fn spawn_candidate(
    world: &dyn BlockWorld,
    x: i32,
    z: i32,
    ceiling: Option<i32>,
) -> Option<Vec3> {
    let y = surface(world, x, z, ceiling)?;
    let feet = bottom_centre(x, y, z);
    fits(world, feet).then_some(feet)
}

/// `getLevelRespawnPos`: the feet height above a column's surface. The scan starts one
/// above the highest motion-blocking block (in a level with a ceiling, above `ceiling`) and
/// goes down to the first block whose collision shape covers its top face. A fluid on the
/// way, liquid covering the column, a column without a motion-blocking block or an unloaded
/// one give none.
fn surface(world: &dyn BlockWorld, x: i32, z: i32, ceiling: Option<i32>) -> Option<i32> {
    let min = world.min_y();
    if !world.is_loaded(BlockPos::new(x, min, z)) {
        return None;
    }
    // The heights of the three heightmaps the official test reads, `min - 1` when none.
    let (mut world_surface, mut ocean_floor, mut motion) = (min - 1, min - 1, min - 1);
    for y in (min..min + world.height()).rev() {
        let state = world.state(BlockPos::new(x, y, z));
        if state::is_air(state) {
            continue;
        }
        if world_surface < min {
            world_surface = y;
        }
        if motion < min && HeightmapKind::MotionBlocking.matches(state) {
            motion = y;
        }
        if HeightmapKind::OceanFloor.matches(state) {
            ocean_floor = y;
            break;
        }
    }
    let top = ceiling.unwrap_or(motion);
    if top < min || (world_surface <= top && world_surface > ocean_floor) {
        return None;
    }
    for y in (min..=top + 1).rev() {
        let state = world.state(BlockPos::new(x, y, z));
        if !state::fluid_empty(state) {
            return None;
        }
        if full_top(state) {
            return Some(y + 1);
        }
    }
    None
}

/// `Block.isFaceFull(collisionShape, UP)`: one box covers the whole top face.
fn full_top(state: u16) -> bool {
    plank_data::physics::state(state).is_some_and(|p| {
        p.collision_shape()
            .iter()
            .any(|b| b[0] <= 0.0 && b[2] <= 0.0 && b[3] >= 1.0 && b[5] >= 1.0 && b[4] >= 1.0)
    })
}

#[cfg(test)]
mod tests;
