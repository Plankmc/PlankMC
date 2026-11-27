//! Tree decorators (`TreeDecorator` and its eleven vanilla kinds).

use std::collections::HashSet;
use std::sync::Arc;

use serde_json::Value;

use plank_game::loot::random::RandomSource;
use plank_game::world::Direction;
use plank_types::BlockPos;
use plank_world::HeightmapKind;

use super::super::level::FeatureLevel;
use super::super::predicate::is_replaceable;
use super::super::provider::{BlockStateProvider, with_property};
use super::super::{ConfiguredFeature, FeatureContext, Resolver};
use super::{
    ALL, FeatureError, HORIZONTAL, Obj, TREE_FLAGS, block_is, clockwise, invalid, is_air, is_logs,
    named, off, random_horizontal, rel, shuffle,
};
use crate::feature::hashset::JavaHashSet;
use crate::random::Random;

/// Where decoration writes go: tracked in the tree's decoration set, or plain (fallen trees).
pub(super) enum DecorationSink<'s> {
    Tracked(&'s mut JavaHashSet),
    Plain,
}

/// `TreeDecorator.Context`: the tree's positions sorted by Y (ties in set order).
pub(super) struct DecoratorContext<'s> {
    logs: Vec<BlockPos>,
    leaves: Vec<BlockPos>,
    roots: Vec<BlockPos>,
    sink: DecorationSink<'s>,
}

fn sorted(set: &JavaHashSet) -> Vec<BlockPos> {
    let mut list = set.to_vec();
    list.sort_by_key(|pos| pos.y);
    list
}

impl<'s> DecoratorContext<'s> {
    pub(super) fn new(
        logs: &JavaHashSet,
        leaves: &JavaHashSet,
        roots: &JavaHashSet,
        sink: DecorationSink<'s>,
    ) -> Self {
        Self {
            logs: sorted(logs),
            leaves: sorted(leaves),
            roots: sorted(roots),
            sink,
        }
    }

    fn set_block(&mut self, level: &mut FeatureLevel<'_>, pos: BlockPos, state: u16) {
        if let DecorationSink::Tracked(set) = &mut self.sink {
            set.insert(pos);
        }
        level.set_block(pos, state, TREE_FLAGS);
    }

    fn place_vine(&mut self, level: &mut FeatureLevel<'_>, pos: BlockPos, side: &str) {
        let state = with_property(named("minecraft:vine"), side, "true");
        self.set_block(level, pos, state);
    }

    /// `TreeFeature.getLowestTrunkOrRootOfTree`.
    fn lowest_trunk_or_root(&self) -> Vec<BlockPos> {
        if self.roots.is_empty() {
            self.logs.clone()
        } else if !self.logs.is_empty() && self.roots[0].y == self.logs[0].y {
            let mut list = self.logs.clone();
            list.extend_from_slice(&self.roots);
            list
        } else {
            self.roots.clone()
        }
    }
}

#[derive(Debug)]
pub(super) enum Decorator {
    Beehive(f32),
    Cocoa(f32),
    TrunkVine,
    LeaveVine(f32),
    AlterGround(BlockStateProvider),
    AttachedToLeaves {
        probability: f32,
        exclusion_xz: i32,
        exclusion_y: i32,
        provider: BlockStateProvider,
        required_empty: i32,
        directions: Vec<Direction>,
    },
    AttachedToLogs {
        probability: f32,
        provider: BlockStateProvider,
        directions: Vec<Direction>,
    },
    PlaceOnGround {
        tries: i32,
        radius: i32,
        height: i32,
        provider: BlockStateProvider,
    },
    CreakingHeart(f32),
    PaleMoss {
        leaves: f32,
        trunk: f32,
        ground: f32,
        patch: Option<Arc<ConfiguredFeature>>,
    },
    ShelfMushroom(f32),
}

impl Decorator {
    pub(super) fn decode_list(
        value: &Value,
        resolver: &mut Resolver<'_>,
    ) -> Result<Vec<Self>, FeatureError> {
        value
            .as_array()
            .ok_or_else(|| invalid("decorators must be a list"))?
            .iter()
            .map(|value| Self::decode(Obj::of(value)?, resolver))
            .collect()
    }

    fn decode(value: Obj<'_>, resolver: &mut Resolver<'_>) -> Result<Self, FeatureError> {
        Ok(match value.kind()? {
            "beehive" => Self::Beehive(value.float("probability")?),
            "cocoa" => Self::Cocoa(value.float("probability")?),
            "trunk_vine" => Self::TrunkVine,
            "leave_vine" => Self::LeaveVine(value.float("probability")?),
            "alter_ground" => Self::AlterGround(value.provider("provider")?),
            "attached_to_leaves" => Self::AttachedToLeaves {
                probability: value.float("probability")?,
                exclusion_xz: value.int("exclusion_radius_xz")?,
                exclusion_y: value.int("exclusion_radius_y")?,
                provider: value.provider("block_provider")?,
                required_empty: value.int("required_empty_blocks")?,
                directions: value.directions("directions")?,
            },
            "attached_to_logs" => Self::AttachedToLogs {
                probability: value.float("probability")?,
                provider: value.provider("block_provider")?,
                directions: value.directions("directions")?,
            },
            "place_on_ground" => Self::PlaceOnGround {
                tries: value.int_or("tries", 128)?,
                radius: value.int_or("radius", 2)?,
                height: value.int_or("height", 1)?,
                provider: value.provider("block_state_provider")?,
            },
            "creaking_heart" => Self::CreakingHeart(value.float("probability")?),
            "pale_moss" => Self::PaleMoss {
                leaves: value.float("leaves_probability")?,
                trunk: value.float("trunk_probability")?,
                ground: value.float("ground_probability")?,
                patch: resolver
                    .configured(&Value::String("minecraft:pale_moss_patch".to_owned()))
                    .ok(),
            },
            "shelf_mushroom" => Self::ShelfMushroom(value.float("probability")?),
            other => return Err(invalid(format!("unknown tree decorator '{other}'"))),
        })
    }

    #[allow(clippy::too_many_lines, reason = "one arm per vanilla decorator")]
    pub(super) fn place(
        &self,
        context: &mut FeatureContext<'_, '_>,
        random: &mut Random,
        d: &mut DecoratorContext<'_>,
    ) {
        match self {
            Self::Beehive(probability) => beehive(*probability, context.level, random, d),
            Self::Cocoa(probability) => {
                if random.next_float() >= *probability || d.logs.is_empty() {
                    return;
                }
                let tree_y = d.logs[0].y;
                for pos in d.logs.clone() {
                    if pos.y - tree_y > 2 {
                        continue;
                    }
                    for direction in HORIZONTAL {
                        if random.next_float() <= 0.25 {
                            let cocoa = rel(pos, direction.opposite(), 1);
                            if is_air(context.level.block(cocoa)) {
                                let age = random.next_int_bounded(3).to_string();
                                let state = with_property(named("minecraft:cocoa"), "age", &age);
                                let state = with_property(state, "facing", dir_name(direction));
                                d.set_block(context.level, cocoa, state);
                            }
                        }
                    }
                }
            }
            Self::TrunkVine => {
                for pos in d.logs.clone() {
                    for (direction, side) in [
                        (Direction::West, "east"),
                        (Direction::East, "west"),
                        (Direction::North, "south"),
                        (Direction::South, "north"),
                    ] {
                        if random.next_int_bounded(3) > 0 {
                            let at = rel(pos, direction, 1);
                            if is_air(context.level.block(at)) {
                                d.place_vine(context.level, at, side);
                            }
                        }
                    }
                }
            }
            Self::LeaveVine(probability) => {
                for pos in d.leaves.clone() {
                    for (direction, side) in [
                        (Direction::West, "east"),
                        (Direction::East, "west"),
                        (Direction::North, "south"),
                        (Direction::South, "north"),
                    ] {
                        if random.next_float() < *probability {
                            let at = rel(pos, direction, 1);
                            if is_air(context.level.block(at)) {
                                d.place_vine(context.level, at, side);
                                let mut below = off(at, 0, -1, 0);
                                let mut remaining = 4;
                                while is_air(context.level.block(below)) && remaining > 0 {
                                    d.place_vine(context.level, below, side);
                                    below = off(below, 0, -1, 0);
                                    remaining -= 1;
                                }
                            }
                        }
                    }
                }
            }
            Self::AlterGround(provider) => {
                let positions = d.lowest_trunk_or_root();
                let Some(first) = positions.first() else {
                    return;
                };
                let min_y = first.y;
                for pos in positions.iter().filter(|pos| pos.y == min_y) {
                    let level = &mut *context.level;
                    alter_circle(provider, level, random, d, off(*pos, -1, 0, -1));
                    alter_circle(provider, level, random, d, off(*pos, 2, 0, -1));
                    alter_circle(provider, level, random, d, off(*pos, -1, 0, 2));
                    alter_circle(provider, level, random, d, off(*pos, 2, 0, 2));
                    for _ in 0..5 {
                        let placement = random.next_int_bounded(64);
                        let (xx, zz) = (placement % 8, placement / 8);
                        if xx == 0 || xx == 7 || zz == 0 || zz == 7 {
                            alter_circle(
                                provider,
                                level,
                                random,
                                d,
                                off(*pos, -3 + xx, 0, -3 + zz),
                            );
                        }
                    }
                }
            }
            Self::AttachedToLeaves {
                probability,
                exclusion_xz,
                exclusion_y,
                provider,
                required_empty,
                directions,
            } => {
                let mut blacklist = HashSet::new();
                let mut leaves = d.leaves.clone();
                shuffle(&mut leaves, random);
                for leaf in leaves {
                    let direction = pick(directions, random);
                    let placement = rel(leaf, direction, 1);
                    if blacklist.contains(&placement) || random.next_float() >= *probability {
                        continue;
                    }
                    let empty = (1..=*required_empty)
                        .all(|i| is_air(context.level.block(rel(leaf, direction, i))));
                    if !empty {
                        continue;
                    }
                    for x in -exclusion_xz..=*exclusion_xz {
                        for y in -exclusion_y..=*exclusion_y {
                            for z in -exclusion_xz..=*exclusion_xz {
                                blacklist.insert(off(placement, x, y, z));
                            }
                        }
                    }
                    let state = provider.state(context.level, random, placement);
                    d.set_block(context.level, placement, state);
                }
            }
            Self::AttachedToLogs {
                probability,
                provider,
                directions,
            } => {
                let mut logs = d.logs.clone();
                shuffle(&mut logs, random);
                for log in logs {
                    let direction = pick(directions, random);
                    let placement = rel(log, direction, 1);
                    if random.next_float() <= *probability && is_air(context.level.block(placement))
                    {
                        let state = provider.state(context.level, random, placement);
                        d.set_block(context.level, placement, state);
                    }
                }
            }
            Self::PlaceOnGround {
                tries,
                radius,
                height,
                provider,
            } => {
                let positions = d.lowest_trunk_or_root();
                let Some(&origin) = positions.first() else {
                    return;
                };
                let min_y = origin.y;
                let (mut min_x, mut max_x, mut min_z, mut max_z) =
                    (origin.x, origin.x, origin.z, origin.z);
                for pos in &positions {
                    if pos.y == min_y {
                        min_x = min_x.min(pos.x);
                        max_x = max_x.max(pos.x);
                        min_z = min_z.min(pos.z);
                        max_z = max_z.max(pos.z);
                    }
                }
                let (bx0, bx1) = (min_x - radius, max_x + radius);
                let (by0, by1) = (min_y - height, min_y + height);
                let (bz0, bz1) = (min_z - radius, max_z + radius);
                for _ in 0..*tries {
                    let x = bx0 + random.next_int_bounded(bx1 - bx0 + 1);
                    let y = by0 + random.next_int_bounded(by1 - by0 + 1);
                    let z = bz0 + random.next_int_bounded(bz1 - bz0 + 1);
                    let pos = BlockPos::new(x, y, z);
                    let above = off(pos, 0, 1, 0);
                    let level = &mut *context.level;
                    let above_state = level.block(above);
                    if (is_air(above_state) || block_is(above_state, "minecraft:vine"))
                        && is_solid_render(level.block(pos))
                        && level.height_at(HeightmapKind::MotionBlockingNoLeaves, x, z) <= above.y
                    {
                        let state = provider.state(level, random, above);
                        d.set_block(level, above, state);
                    }
                }
            }
            Self::CreakingHeart(probability) => {
                if d.logs.is_empty() || random.next_float() >= *probability {
                    return;
                }
                let mut logs = d.logs.clone();
                shuffle(&mut logs, random);
                let level = &mut *context.level;
                let target = logs.into_iter().find(|pos| {
                    ALL.iter()
                        .all(|direction| is_logs(level.block(rel(*pos, *direction, 1))))
                });
                if let Some(target) = target {
                    let state = named("minecraft:creaking_heart");
                    let state = with_property(state, "creaking_heart_state", "dormant");
                    let state = with_property(state, "natural", "true");
                    d.set_block(level, target, state);
                }
            }
            Self::PaleMoss {
                leaves,
                trunk,
                ground,
                patch,
            } => {
                let mut logs = d.logs.clone();
                shuffle(&mut logs, random);
                let Some(&first) = logs.first() else {
                    return;
                };
                let origin = logs
                    .iter()
                    .fold(first, |min, pos| if pos.y < min.y { *pos } else { min });
                if random.next_float() < *ground
                    && let Some(patch) = patch
                {
                    patch.place(context, random, off(origin, 0, 1, 0));
                }
                for pos in d.logs.clone() {
                    if random.next_float() < *trunk {
                        let down = off(pos, 0, -1, 0);
                        if is_air(context.level.block(down)) {
                            moss_hanger(context.level, random, d, down);
                        }
                    }
                }
                for pos in d.leaves.clone() {
                    if random.next_float() < *leaves {
                        let down = off(pos, 0, -1, 0);
                        if is_air(context.level.block(down)) {
                            moss_hanger(context.level, random, d, down);
                        }
                    }
                }
            }
            Self::ShelfMushroom(probability) => {
                if random.next_float() >= *probability || d.logs.is_empty() {
                    return;
                }
                shelf_mushroom(context.level, random, d);
            }
        }
    }
}

fn dir_name(direction: Direction) -> &'static str {
    match direction {
        Direction::Down => "down",
        Direction::Up => "up",
        Direction::North => "north",
        Direction::South => "south",
        Direction::West => "west",
        Direction::East => "east",
    }
}

/// `Util.getRandom(list, random)`.
fn pick(list: &[Direction], random: &mut Random) -> Direction {
    let len = i32::try_from(list.len()).unwrap_or(1);
    list[usize::try_from(random.next_int_bounded(len)).unwrap_or(0)]
}

fn is_solid_render(state: u16) -> bool {
    plank_data::light::properties(state)
        .is_some_and(|p| p.flags & plank_data::light::SOLID_RENDER != 0)
}

fn beehive(
    probability: f32,
    level: &mut FeatureLevel<'_>,
    random: &mut Random,
    d: &mut DecoratorContext<'_>,
) {
    if d.logs.is_empty() || random.next_float() >= probability {
        return;
    }
    let first_log = d.logs[0];
    let last_log = d.logs[d.logs.len() - 1];
    let hive_y = if let Some(leaf) = d.leaves.first() {
        (leaf.y - 1).max(first_log.y + 1)
    } else {
        (first_log.y + 1 + random.next_int_bounded(3)).min(last_log.y)
    };
    // SPAWN_DIRECTIONS: the horizontal directions except north (the opposite of the facing).
    let mut placements: Vec<BlockPos> = d
        .logs
        .iter()
        .filter(|pos| pos.y == hive_y)
        .flat_map(|pos| {
            [Direction::East, Direction::South, Direction::West]
                .into_iter()
                .map(|direction| rel(*pos, direction, 1))
        })
        .collect();
    if placements.is_empty() {
        return;
    }
    shuffle(&mut placements, random);
    let Some(hive) = placements.into_iter().find(|pos| {
        is_air(level.block(*pos)) && is_air(level.block(rel(*pos, Direction::South, 1)))
    }) else {
        return;
    };
    let state = with_property(named("minecraft:bee_nest"), "facing", "south");
    d.set_block(level, hive, state);
    if level.block(hive) != state || level.block_entity_mut(hive).is_none() {
        return;
    }
    let bees = 2 + random.next_int_bounded(2);
    let mut list = Vec::new();
    for _ in 0..bees {
        let ticks = random.next_int_bounded(599);
        let mut entity = plank_nbt::Compound::new();
        entity.insert("id", plank_nbt::Tag::String("minecraft:bee".to_owned()));
        let mut bee = plank_nbt::Compound::new();
        bee.insert("entity_data", plank_nbt::Tag::Compound(entity));
        bee.insert("min_ticks_in_hive", plank_nbt::Tag::Int(600));
        bee.insert("ticks_in_hive", plank_nbt::Tag::Int(ticks));
        list.push(plank_nbt::Tag::Compound(bee));
    }
    if let Some(entity) = level.block_entity_mut(hive) {
        entity.nbt.insert("bees", plank_nbt::Tag::List(list));
    }
}

fn alter_circle(
    provider: &BlockStateProvider,
    level: &mut FeatureLevel<'_>,
    random: &mut Random,
    d: &mut DecoratorContext<'_>,
    pos: BlockPos,
) {
    for xx in -2i32..=2 {
        for zz in -2i32..=2 {
            if xx.abs() != 2 || zz.abs() != 2 {
                alter_block(provider, level, random, d, off(pos, xx, 0, zz));
            }
        }
    }
}

fn alter_block(
    provider: &BlockStateProvider,
    level: &mut FeatureLevel<'_>,
    random: &mut Random,
    d: &mut DecoratorContext<'_>,
    pos: BlockPos,
) {
    for dy in (-3..=2).rev() {
        let cursor = off(pos, 0, dy, 0);
        if let Some(state) = provider.optional_state(level, random, cursor) {
            d.set_block(level, cursor, state);
            break;
        }
        if !is_air(level.block(cursor)) && dy < 0 {
            break;
        }
    }
}

fn moss_hanger(
    level: &mut FeatureLevel<'_>,
    random: &mut Random,
    d: &mut DecoratorContext<'_>,
    mut pos: BlockPos,
) {
    let moss = named("minecraft:pale_hanging_moss");
    while is_air(level.block(off(pos, 0, -1, 0))) && random.next_float() >= 0.5 {
        d.set_block(level, pos, with_property(moss, "tip", "false"));
        pos = off(pos, 0, -1, 0);
    }
    d.set_block(level, pos, with_property(moss, "tip", "true"));
}

fn shelf_mushroom(level: &mut FeatureLevel<'_>, random: &mut Random, d: &mut DecoratorContext<'_>) {
    let logs = d.logs.clone();
    let first = logs[0];
    let last = logs[logs.len() - 1];
    if first.y == last.y {
        let directions = if first.x == last.x {
            [Direction::East, Direction::West]
        } else {
            [Direction::North, Direction::South]
        };
        for log in &logs {
            for facing in directions {
                if random.next_float() <= 0.25 {
                    let at = rel(*log, facing, 1);
                    if shelf_replaceable(level, at)
                        && !shelf_adjacent(level, at)
                        && !shelf_adjacent(level, *log)
                    {
                        place_shelf(level, random, d, at, facing);
                    }
                }
            }
        }
    } else {
        let first_dir = random_horizontal(random);
        let directions = [first_dir, clockwise(first_dir)];
        let base_y = first.y;
        for log in &logs {
            let dy = log.y - base_y;
            if !(1..=4).contains(&dy) {
                continue;
            }
            for facing in directions {
                if random.next_float() > 0.25 {
                    continue;
                }
                let at = rel(*log, facing, 1);
                if !shelf_replaceable(level, at) {
                    continue;
                }
                if block_is(level.block(off(at, 0, -1, 0)), "minecraft:shelf_mushroom") {
                    continue;
                }
                place_shelf(level, random, d, at, facing);
                break;
            }
        }
    }
}

fn place_shelf(
    level: &mut FeatureLevel<'_>,
    random: &mut Random,
    d: &mut DecoratorContext<'_>,
    pos: BlockPos,
    facing: Direction,
) {
    let age = random.next_int_bounded(2).to_string();
    let state = with_property(named("minecraft:shelf_mushroom"), "age", &age);
    let state = with_property(state, "facing", dir_name(facing));
    d.set_block(level, pos, state);
}

fn shelf_adjacent(level: &FeatureLevel<'_>, pos: BlockPos) -> bool {
    HORIZONTAL.iter().any(|direction| {
        block_is(
            level.block(rel(pos, *direction, 1)),
            "minecraft:shelf_mushroom",
        )
    })
}

fn shelf_replaceable(level: &FeatureLevel<'_>, pos: BlockPos) -> bool {
    let water = |p: BlockPos| block_is(level.block(p), "minecraft:water");
    is_replaceable(level.block(pos))
        && !(water(pos)
            || water(off(pos, 1, 0, 0))
            || water(off(pos, -1, 0, 0))
            || water(off(pos, 0, 0, -1))
            || water(off(pos, 0, 0, 1)))
}
