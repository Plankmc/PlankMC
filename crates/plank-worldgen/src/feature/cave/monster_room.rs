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

impl Placer for MonsterRoom {
    fn place(
        &self,
        context: &mut FeatureContext<'_, '_>,
        random: &mut Random,
        origin: BlockPos,
    ) -> bool {
        let level: &mut FeatureLevel<'_> = context.level;
        let known = known();
        let xr = random.next_int_bounded(2) + 2;
        let (min_x, max_x) = (-xr - 1, xr + 1);
        let zr = random.next_int_bounded(2) + 2;
        let (min_z, max_z) = (-zr - 1, zr + 1);
        let mut holes = 0;
        for dx in min_x..=max_x {
            for dy in -1..=4 {
                for dz in min_z..=max_z {
                    let pos = offset(origin, dx, dy, dz);
                    let solid = is_solid(level.block(pos));
                    if (dy == -1 || dy == 4) && !solid {
                        return false;
                    }
                    if (dx == min_x || dx == max_x || dz == min_z || dz == max_z)
                        && dy == 0
                        && level.is_empty(pos)
                        && level.is_empty(offset(pos, 0, 1, 0))
                    {
                        holes += 1;
                    }
                }
            }
        }
        if !(1..=5).contains(&holes) {
            return false;
        }
        for dx in min_x..=max_x {
            for dy in (-1..=3).rev() {
                for dz in min_z..=max_z {
                    let pos = offset(origin, dx, dy, dz);
                    let state = level.block(pos);
                    if dx == min_x || dy == -1 || dz == min_z || dx == max_x || dz == max_z {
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
            }
        }
        for _ in 0..2 {
            for _ in 0..3 {
                let x = origin.x + random.next_int_bounded(xr * 2 + 1) - xr;
                let z = origin.z + random.next_int_bounded(zr * 2 + 1) - zr;
                let chest_pos = BlockPos::new(x, origin.y, z);
                if !level.is_empty(chest_pos) {
                    continue;
                }
                let walls = HORIZONTAL
                    .into_iter()
                    .filter(|direction| is_solid(level.block(step(chest_pos, *direction))))
                    .count();
                if walls == 1 {
                    let chest = reorient(level, chest_pos, known.chest_state);
                    safe_set_block(level, chest_pos, chest, replaceable);
                    set_loot_table(level, random, chest_pos);
                    break;
                }
            }
        }
        safe_set_block(level, origin, known.spawner_state, replaceable);
        set_spawner_mob(level, random, origin);
        true
    }
}
