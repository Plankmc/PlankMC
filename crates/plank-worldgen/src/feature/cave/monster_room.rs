//! `minecraft:monster_room` (vanilla `MonsterRoomFeature`): a cobblestone dungeon with a
//! spawner and up to two loot chests.

use plank_game::loot::random::RandomSource;
use plank_game::world::Direction;
use plank_nbt::{Compound, Tag};
use plank_types::BlockPos;

use super::super::level::{FeatureLevel, offset, step};
use super::super::provider::{property, with_property};
use super::super::{FeatureContext, Placer};
use super::{
    HORIZONTAL, direction_name, is_block, is_solid, is_solid_render, known, safe_set_block,
};
use crate::random::Random;

/// The spawner mobs (`MonsterRoomFeature.MOBS`).
const MOBS: [&str; 4] = [
    "minecraft:skeleton",
    "minecraft:zombie",
    "minecraft:zombie",
    "minecraft:spider",
];

/// `BuiltInLootTables.SIMPLE_DUNGEON`.
const SIMPLE_DUNGEON: &str = "minecraft:chests/simple_dungeon";

#[derive(Debug)]
pub(super) struct MonsterRoom;

/// The predicate the room's writes use: anything outside `#features_cannot_replace`.
fn replaceable(state: u16) -> bool {
    !known().features_cannot_replace.contains(state)
}

const fn clockwise(direction: Direction) -> Direction {
    match direction {
        Direction::North => Direction::East,
        Direction::East => Direction::South,
        Direction::South => Direction::West,
        Direction::West => Direction::North,
        other => other,
    }
}

fn facing_of(state: u16) -> Direction {
    match property(state, "facing") {
        Some("south") => Direction::South,
        Some("west") => Direction::West,
        Some("east") => Direction::East,
        _ => Direction::North,
    }
}

/// `StructurePiece.reorient`: faces a chest away from its only solid neighbour, or away
/// from solid blocks starting from its default facing.
fn reorient(level: &FeatureLevel<'_>, pos: BlockPos, state: u16) -> u16 {
    let chest = known().chest;
    let mut solid_neighbour = None;
    for direction in HORIZONTAL {
        let neighbour = level.block(step(pos, direction));
        if is_block(neighbour, chest) {
            return state;
        }
        if is_solid_render(neighbour) {
            if solid_neighbour.is_some() {
                solid_neighbour = None;
                break;
            }
            solid_neighbour = Some(direction);
        }
    }
    if let Some(direction) = solid_neighbour {
        return with_property(state, "facing", direction_name(direction.opposite()));
    }
    let mut lock = facing_of(state);
    if is_solid_render(level.block(step(pos, lock))) {
        lock = lock.opposite();
    }
    if is_solid_render(level.block(step(pos, lock))) {
        lock = clockwise(lock);
    }
    if is_solid_render(level.block(step(pos, lock))) {
        lock = lock.opposite();
    }
    with_property(state, "facing", direction_name(lock))
}

/// Whether the block entity at `pos` is a `RandomizableContainer` (the chest just placed).
fn is_randomizable_container(level: &mut FeatureLevel<'_>, pos: BlockPos) -> bool {
    level.block_entity_mut(pos).is_some_and(|entity| {
        matches!(
            plank_game::blocks::families::block_entity::kind_name(entity.kind),
            "minecraft:chest" | "minecraft:trapped_chest" | "minecraft:barrel"
        )
    })
}

/// `RandomizableContainer.setBlockEntityLootTable`: a loot table and a seed drawn from
/// `random`. Paper saves the (empty) `Items` list next to the loot table, so it stays.
fn set_loot_table(level: &mut FeatureLevel<'_>, random: &mut Random, pos: BlockPos) {
    if !is_randomizable_container(level, pos) {
        return;
    }
    let seed = random.next_long();
    if let Some(entity) = level.block_entity_mut(pos) {
        entity
            .nbt
            .insert("LootTable", Tag::String(SIMPLE_DUNGEON.to_owned()));
        if seed != 0 {
            entity.nbt.insert("LootTableSeed", Tag::Long(seed));
        }
    }
}

/// `SpawnerBlockEntity.setEntityId`: a fresh spawner's saved fields with `SpawnData` set to
/// `mob`.
fn set_spawner_mob(level: &mut FeatureLevel<'_>, random: &mut Random, pos: BlockPos) {
    let is_spawner = level.block_entity_mut(pos).is_some_and(|entity| {
        plank_game::blocks::families::block_entity::kind_name(entity.kind)
            == "minecraft:mob_spawner"
    });
    if !is_spawner {
        return;
    }
    let mob = MOBS[usize::try_from(random.next_int_bounded(4)).unwrap_or(0)];
    if let Some(entity) = level.block_entity_mut(pos) {
        let nbt = &mut entity.nbt;
        nbt.insert("Delay", Tag::Short(20));
        nbt.insert("MinSpawnDelay", Tag::Short(200));
        nbt.insert("MaxSpawnDelay", Tag::Short(800));
        nbt.insert("SpawnCount", Tag::Short(4));
        nbt.insert("MaxNearbyEntities", Tag::Short(6));
        nbt.insert("RequiredPlayerRange", Tag::Short(16));
        nbt.insert("SpawnRange", Tag::Short(4));
        let mut entity_tag = Compound::new();
        entity_tag.insert("id", Tag::String(mob.to_owned()));
        let mut spawn_data = Compound::new();
        spawn_data.insert("entity", Tag::Compound(entity_tag));
        nbt.insert("SpawnData", Tag::Compound(spawn_data));
        nbt.insert("SpawnPotentials", Tag::List(Vec::new()));
    }
}

/// The room's horizontal reach: the wall ring sits one block beyond it.
#[derive(Clone, Copy)]
struct RoomExtent {
    reach_x: i32,
    reach_z: i32,
}

impl RoomExtent {
    /// Draws the room size. Draw order matters: the x reach is drawn before the z reach.
    fn draw(random: &mut Random) -> Self {
        let reach_x = random.next_int_bounded(2) + 2;
        let reach_z = random.next_int_bounded(2) + 2;
        Self { reach_x, reach_z }
    }

    const fn west(self) -> i32 {
        -self.reach_x - 1
    }

    const fn east(self) -> i32 {
        self.reach_x + 1
    }

    const fn north(self) -> i32 {
        -self.reach_z - 1
    }

    const fn south(self) -> i32 {
        self.reach_z + 1
    }

    /// Whether a horizontal offset lies on the wall ring.
    const fn on_rim(self, dx: i32, dz: i32) -> bool {
        dx == self.west() || dx == self.east() || dz == self.north() || dz == self.south()
    }
}

/// How many of the four horizontal neighbours of a position are solid.
fn solid_wall_count(level: &FeatureLevel<'_>, pos: BlockPos) -> usize {
    HORIZONTAL
        .into_iter()
        .filter(|direction| is_solid(level.block(step(pos, *direction))))
        .count()
}

impl MonsterRoom {
    /// Walks the room volume counting wall holes at floor level. Scan order is
    /// x, then y from the floor underside to the ceiling, then z. A missing block
    /// in the underside or ceiling layer aborts the whole survey at once.
    fn survey(level: &FeatureLevel<'_>, origin: BlockPos, extent: RoomExtent) -> Option<i32> {
        let mut holes = 0;
        for dx in extent.west()..=extent.east() {
            for dy in -1..=4 {
                for dz in extent.north()..=extent.south() {
                    let pos = offset(origin, dx, dy, dz);
                    let solid = is_solid(level.block(pos));
                    if (dy == -1 || dy == 4) && !solid {
                        return None;
                    }
                    if extent.on_rim(dx, dz)
                        && dy == 0
                        && level.is_empty(pos)
                        && level.is_empty(offset(pos, 0, 1, 0))
                    {
                        holes += 1;
                    }
                }
            }
        }
        Some(holes)
    }

    /// Finishes one cell of the room shell: wall cells become cobblestone (mossy
    /// sometimes on the floor underside, the only place that draws), cells under
    /// open air become cave air, and interior cells are hollowed out.
    fn build_cell(
        level: &mut FeatureLevel<'_>,
        random: &mut Random,
        origin: BlockPos,
        extent: RoomExtent,
        dx: i32,
        dy: i32,
        dz: i32,
    ) {
        let known = known();
        let pos = offset(origin, dx, dy, dz);
        let state = level.block(pos);
        if extent.on_rim(dx, dz) || dy == -1 {
            if pos.y >= level.min_y() && !is_solid(level.block(offset(pos, 0, -1, 0))) {
                level.set_block(pos, known.cave_air, 2);
            } else if is_solid(state) && !is_block(state, known.chest) {
                let wall = if dy == -1 && random.next_int_bounded(4) != 0 {
                    known.mossy_cobblestone
                } else {
                    known.cobblestone
                };
                safe_set_block(level, pos, wall, replaceable);
            }
        } else if !is_block(state, known.chest) && !is_block(state, known.spawner) {
            safe_set_block(level, pos, known.cave_air, replaceable);
        }
    }

    /// Builds the whole shell from the ceiling underside down to the floor, so
    /// each layer is written before the one below it is read.
    fn build_room(
        level: &mut FeatureLevel<'_>,
        random: &mut Random,
        origin: BlockPos,
        extent: RoomExtent,
    ) {
        for dx in extent.west()..=extent.east() {
            for dy in (-1..=3).rev() {
                for dz in extent.north()..=extent.south() {
                    Self::build_cell(level, random, origin, extent, dx, dy, dz);
                }
            }
        }
    }

    /// One chest attempt: draws the x offset before the z offset, then places a
    /// loot chest only when the spot is empty and touches exactly one solid wall.
    fn try_chest(
        level: &mut FeatureLevel<'_>,
        random: &mut Random,
        origin: BlockPos,
        extent: RoomExtent,
    ) -> bool {
        let x = origin.x + random.next_int_bounded(extent.reach_x * 2 + 1) - extent.reach_x;
        let z = origin.z + random.next_int_bounded(extent.reach_z * 2 + 1) - extent.reach_z;
        let chest_pos = BlockPos::new(x, origin.y, z);
        if !level.is_empty(chest_pos) {
            return false;
        }
        if solid_wall_count(level, chest_pos) != 1 {
            return false;
        }
        let chest = reorient(level, chest_pos, known().chest_state);
        safe_set_block(level, chest_pos, chest, replaceable);
        set_loot_table(level, random, chest_pos);
        true
    }
}

impl Placer for MonsterRoom {
    fn place(
        &self,
        context: &mut FeatureContext<'_, '_>,
        random: &mut Random,
        origin: BlockPos,
    ) -> bool {
        let level: &mut FeatureLevel<'_> = context.level;
        let extent = RoomExtent::draw(random);
        let Some(holes) = Self::survey(level, origin, extent) else {
            return false;
        };
        if !(1..=5).contains(&holes) {
            return false;
        }
        Self::build_room(level, random, origin, extent);
        for _ in 0..2 {
            for _ in 0..3 {
                if Self::try_chest(level, random, origin, extent) {
                    break;
                }
            }
        }
        // The spawner goes in last, and its mob is chosen only once it stands.
        safe_set_block(level, origin, known().spawner_state, replaceable);
        set_spawner_mob(level, random, origin);
        true
    }
}
