//! Game-mode, adventure, spawn-protection and range rules (D12, BI §2.2–2.3, §7).

use plank_data::physics::SupportType;
use plank_data::shapes::{Aabb, Face};
use plank_items::components::predicate::{AdventurePredicate, BlockPredicate, ValueMatcher};
use plank_items::{ComponentType, ComponentValue, ItemStack};
use plank_nbt::Tag;
use plank_types::{BlockPos, GameMode, Vec3};

use super::destroy_speed::{state_in, tool_of};
use crate::world::{BlockWorld, WorldBorder};

/// `Level.SHORT_PARTICLE_CLIP_RANGE`: Paper ignores digging packets for blocks this far (or
/// farther) from the player's feet, without even aborting.
pub const IGNORE_DIG_DISTANCE: f64 = 32.0;

/// Half the side of the default world border (`5.999997E7 / 2`).
pub const WORLD_BORDER_RADIUS: i32 = 29_999_984;

/// Default `minecraft:block_interaction_range`.
pub const DEFAULT_BLOCK_INTERACTION_RANGE: f64 = 4.5;

/// The digging range buffer (`isWithinBlockInteractionRange(pos, 1.0)`).
pub const DIG_RANGE_BUFFER: f64 = 1.0;

/// Op level needed for game-master blocks (`Permissions.COMMANDS_GAMEMASTER`).
pub const GAME_MASTER_OP_LEVEL: u8 = 2;

/// `Abilities.mayBuild` of a game mode: survival and creative build, adventure and spectator
/// do not.
pub const fn may_build(mode: GameMode) -> bool {
    matches!(mode, GameMode::Survival | GameMode::Creative)
}

/// `Abilities.instabuild`: creative breaks at once and drops nothing.
pub const fn instabuild(mode: GameMode) -> bool {
    matches!(mode, GameMode::Creative)
}

/// `Player.blockActionRestricted`: spectators may never act on blocks; adventure players
/// only with a main-hand stack whose `can_break` matches the block.
pub fn block_action_restricted(
    mode: GameMode,
    main_hand: &ItemStack,
    world: &dyn BlockWorld,
    pos: BlockPos,
) -> bool {
    match mode {
        GameMode::Survival | GameMode::Creative => false,
        GameMode::Spectator => true,
        GameMode::Adventure => {
            main_hand.is_empty() || !can_break_in_adventure(main_hand, world, pos)
        }
    }
}

/// `ItemStack.canBreakBlockInAdventureMode`: the stack's `can_break` has a predicate that
/// matches the block (state and block entity data; `AdventureModePredicate` ignores the
/// component matchers).
pub fn can_break_in_adventure(stack: &ItemStack, world: &dyn BlockWorld, pos: BlockPos) -> bool {
    match stack.get(ComponentType::CAN_BREAK) {
        Some(ComponentValue::AdventurePredicate(predicate)) => {
            adventure_matches(predicate, world, pos)
        }
        _ => false,
    }
}

/// `AdventureModePredicate.test`: any predicate matches.
pub fn adventure_matches(
    predicate: &AdventurePredicate,
    world: &dyn BlockWorld,
    pos: BlockPos,
) -> bool {
    predicate
        .predicates
        .iter()
        .any(|p| block_predicate_matches(p, world, pos))
}

/// `BlockPredicate.matches(BlockInWorld)`: blocks, state properties and block entity data.
pub fn block_predicate_matches(
    predicate: &BlockPredicate,
    world: &dyn BlockWorld,
    pos: BlockPos,
) -> bool {
    let state = world.state(pos);
    if let Some(blocks) = &predicate.blocks
        && !state_in(state, blocks)
    {
        return false;
    }
    if let Some(properties) = &predicate.state {
        for (name, matcher) in &properties.properties {
            let matcher = match matcher {
                ValueMatcher::Exact(v) => crate::loot::table::PropertyMatcher::Exact(v.clone()),
                ValueMatcher::Range { min, max } => crate::loot::table::PropertyMatcher::Range {
                    min: min.clone(),
                    max: max.clone(),
                },
            };
            let block_matcher = crate::loot::table::BlockMatcher {
                blocks: None,
                state: std::iter::once((name.clone(), matcher)).collect(),
            };
            if !crate::loot::eval::block_matches(&block_matcher, state) {
                return false;
            }
        }
    }
    if let Some(expected) = &predicate.nbt {
        let Some(entity) = world.block_entity(pos) else {
            return false;
        };
        if !compare_nbt(
            &Tag::Compound(expected.clone()),
            &Tag::Compound(entity.saved_nbt().into_owned()),
        ) {
            return false;
        }
    }
    true
}

/// `NbtUtils.compareNbt(expected, actual, partialListMatches = true)`: every key of an expected
/// compound matches in the actual one; every element of an expected (non-empty) list is
/// matched by some element of the actual list; other values are equal.
pub fn compare_nbt(expected: &Tag, actual: &Tag) -> bool {
    match (expected, actual) {
        (Tag::Compound(e), Tag::Compound(a)) => {
            a.len() >= e.len()
                && e.iter()
                    .all(|(key, value)| a.get(key).is_some_and(|v| compare_nbt(value, v)))
        }
        (Tag::List(e), Tag::List(a)) => {
            if e.is_empty() {
                return a.is_empty();
            }
            a.len() >= e.len() && e.iter().all(|x| a.iter().any(|y| compare_nbt(x, y)))
        }
        _ => expected == actual,
    }
}

/// `Item.canDestroyBlock`: in creative, a stack whose `tool` forbids creative breaking
/// (swords, tridents, maces) cannot break blocks.
pub fn can_destroy_block(stack: &ItemStack, mode: GameMode) -> bool {
    !(instabuild(mode) && tool_of(stack).is_some_and(|t| !t.can_destroy_blocks_in_creative))
}

/// `GameMasterBlock`: command, structure, jigsaw and test blocks.
pub fn is_game_master_block(state: u16) -> bool {
    plank_data::blocks::block_of_state(state).is_some_and(|b| {
        matches!(
            b.name,
            "minecraft:command_block"
                | "minecraft:chain_command_block"
                | "minecraft:repeating_command_block"
                | "minecraft:structure_block"
                | "minecraft:jigsaw"
                | "minecraft:test_block"
                | "minecraft:test_instance_block"
        )
    })
}

/// `Player.canUseGameMasterBlocks`: creative and op level 2.
pub const fn can_use_game_master_blocks(mode: GameMode, op_level: u8) -> bool {
    instabuild(mode) && op_level >= GAME_MASTER_OP_LEVEL
}

/// Whether a player may open or edit a command block or command minecart, or break one:
/// vanilla asks [`can_use_game_master_blocks`] at every one of those gates, so a creative
/// level-1 operator is refused. (Paper adds a plugin permission with an OP default;
/// Plank follows the vanilla level rule.)
pub const fn can_use_command_blocks(mode: GameMode, op_level: u8) -> bool {
    can_use_game_master_blocks(mode, op_level)
}

/// The spawn protection settings and the player's standing (`DedicatedServer
/// .isUnderSpawnProtection`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SpawnProtection {
    /// The level's spawn block.
    pub spawn: BlockPos,
    /// `spawn-protection` (0 or less: off).
    pub radius: i32,
    /// Whether anyone is an operator (an empty op list turns protection off).
    pub any_ops: bool,
    /// Whether this player is an operator (ops are exempt).
    pub is_op: bool,
    /// Whether the level is the spawn's dimension.
    pub in_spawn_dimension: bool,
}

impl SpawnProtection {
    /// Whether `pos` is protected for this player: the square `max(|dx|, |dz|) ≤ radius`.
    pub fn protects(&self, pos: BlockPos) -> bool {
        if !self.in_spawn_dimension || !self.any_ops || self.is_op || self.radius <= 0 {
            return false;
        }
        let dx = (i64::from(pos.x) - i64::from(self.spawn.x)).abs();
        let dz = (i64::from(pos.z) - i64::from(self.spawn.z)).abs();
        dx.max(dz) <= i64::from(self.radius)
    }
}

/// `WorldBorder.isWithinBounds(BlockPos)` of `border`.
pub fn within_world_border(border: &WorldBorder, pos: BlockPos) -> bool {
    border.is_within_bounds_block(pos)
}

/// `AABB.distanceToSqr(point)`: squared distance from `point` to the box (0 inside).
pub fn distance_to_box_squared(aabb: &Aabb, point: Vec3) -> f64 {
    let axis = |p: f64, min: f64, max: f64| (min - p).max(0.0).max(p - max);
    let dx = axis(point.x, aabb[0], aabb[3]);
    let dy = axis(point.y, aabb[1], aabb[4]);
    let dz = axis(point.z, aabb[2], aabb[5]);
    dx * dx + dy * dy + dz * dz
}

/// `Player.isWithinBlockInteractionRange(pos, buffer)`: the block's unit box is closer to the
/// eyes than `range + buffer`.
pub fn within_block_interaction_range(eyes: Vec3, pos: BlockPos, range: f64, buffer: f64) -> bool {
    let (x, y, z) = (f64::from(pos.x), f64::from(pos.y), f64::from(pos.z));
    let max = range + buffer;
    distance_to_box_squared(&[x, y, z, x + 1.0, y + 1.0, z + 1.0], eyes) < max * max
}

/// `Entity.distanceToSqr(x, y, z)` from the feet to the block's corner, as Paper's 32-block
/// digging cut-off measures it.
pub fn distance_to_corner_squared(feet: Vec3, pos: BlockPos) -> f64 {
    let dx = feet.x - f64::from(pos.x);
    let dy = feet.y - f64::from(pos.y);
    let dz = feet.z - f64::from(pos.z);
    dx * dx + dy * dy + dz * dz
}

/// Eye height of a standing player: the float 1.62 widened (`getEyeY` adds a float).
pub const STANDING_EYE_HEIGHT: f64 = 1.620_000_004_768_371_6;

/// `Entity.isEyeInFluid(WATER)` of the fluid pass ([`crate::entity::physics::fluid`]): the eyes
/// are inside the water surface of the block containing them.
pub fn eyes_in_water(state_at: &dyn Fn(BlockPos) -> u16, eyes: Vec3) -> bool {
    // `BlockPos.containing`: floors of in-world coordinates. The cell below the eye's is
    // scanned too, as the official box walk does: it can only reach the eye when the eye sits
    // exactly on its full surface.
    #[allow(clippy::cast_possible_truncation)]
    let (x, z, eye_y) = (
        eyes.x.floor() as i32,
        eyes.z.floor() as i32,
        eyes.y.floor() as i32,
    );
    for y in [eye_y - 1, eye_y] {
        let pos = BlockPos::new(x, y, z);
        let Some(physics) = plank_data::physics::state(state_at(pos)) else {
            continue;
        };
        if !physics.fluid.is_water() {
            continue;
        }
        let above = plank_data::physics::state(state_at(BlockPos::new(x, y + 1, z)));
        // `FluidState.getHeightForCamera`: a source under a sturdy ceiling is a full block;
        // otherwise `getHeight`, a full block under the same fluid, else amount / 9.
        let full_above = above.is_some_and(|a| a.fluid.is_water());
        let ceiling = physics.fluid_source
            && above.is_some_and(|a| a.is_face_sturdy(Face::Down, SupportType::Full));
        let height = if ceiling || full_above {
            1.0
        } else {
            f64::from(physics.fluid_amount) / 9.0
        };
        // `eyeY >= fluidBottom` and the inclusive surface test.
        if eyes.y >= f64::from(y) && eyes.y <= f64::from(y) + height {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::world::memory::MemoryWorld;
    use plank_data::blocks::default_state;
    use plank_items::ItemId;

    #[test]
    fn spawn_protection_square_ops_and_radius() {
        let protection = SpawnProtection {
            spawn: BlockPos::new(0, 64, 0),
            radius: 16,
            any_ops: true,
            is_op: false,
            in_spawn_dimension: true,
        };
        assert!(protection.protects(BlockPos::new(16, 0, -16)));
        assert!(!protection.protects(BlockPos::new(17, 0, 0)));
        assert!(
            !SpawnProtection {
                is_op: true,
                ..protection
            }
            .protects(BlockPos::new(0, 0, 0))
        );
        assert!(
            !SpawnProtection {
                any_ops: false,
                ..protection
            }
            .protects(BlockPos::new(0, 0, 0))
        );
        assert!(
            !SpawnProtection {
                radius: 0,
                ..protection
            }
            .protects(BlockPos::new(0, 0, 0))
        );
    }

    #[test]
    fn range_measures_from_eyes_to_the_block_box() {
        let eyes = Vec3::new(0.5, 1.62, 0.5);
        assert!(within_block_interaction_range(
            eyes,
            BlockPos::new(5, 1, 0),
            4.5,
            1.0
        ));
        // 5.5 blocks to the near face: not < 5.5.
        assert!(!within_block_interaction_range(
            eyes,
            BlockPos::new(6, 1, 0),
            4.5,
            1.0
        ));
        let border = WorldBorder::new();
        assert!(within_world_border(
            &border,
            BlockPos::new(29_999_983, 0, -29_999_984)
        ));
        assert!(!within_world_border(
            &border,
            BlockPos::new(29_999_984, 0, 0)
        ));
    }

    #[test]
    fn game_modes_and_tools() {
        let world = MemoryWorld::new();
        let pos = BlockPos::new(0, 0, 0);
        let pick = ItemStack::of(ItemId::from_name("minecraft:diamond_pickaxe").unwrap(), 1);
        let sword = ItemStack::of(ItemId::from_name("minecraft:diamond_sword").unwrap(), 1);
        assert!(!block_action_restricted(
            GameMode::Survival,
            &ItemStack::EMPTY,
            &world,
            pos
        ));
        assert!(block_action_restricted(
            GameMode::Spectator,
            &pick,
            &world,
            pos
        ));
        assert!(block_action_restricted(
            GameMode::Adventure,
            &ItemStack::EMPTY,
            &world,
            pos
        ));
        assert!(block_action_restricted(
            GameMode::Adventure,
            &pick,
            &world,
            pos
        ));
        assert!(!can_destroy_block(&sword, GameMode::Creative));
        assert!(can_destroy_block(&sword, GameMode::Survival));
        assert!(can_destroy_block(&pick, GameMode::Creative));
        assert!(is_game_master_block(
            default_state("minecraft:command_block").unwrap()
        ));
        assert!(!is_game_master_block(
            default_state("minecraft:stone").unwrap()
        ));
        assert!(can_use_game_master_blocks(GameMode::Creative, 2));
        assert!(!can_use_game_master_blocks(GameMode::Survival, 4));
        // Command blocks use the same gamemaster right as every other game-master
        // block: a creative level-1 operator is refused (vanilla `canUseGameMasterBlocks`).
        assert!(!can_use_command_blocks(GameMode::Creative, 1));
        assert!(can_use_command_blocks(GameMode::Creative, 2));
        assert!(!can_use_command_blocks(GameMode::Creative, 0));
        assert!(!can_use_command_blocks(GameMode::Survival, 4));
        assert!(!can_use_command_blocks(GameMode::Spectator, 4));
        assert!(!can_use_game_master_blocks(GameMode::Creative, 1));
    }

    #[test]
    fn adventure_can_break_matches_blocks_and_state() {
        use plank_items::codec::Codec;
        use plank_items::ops::JsonOps;
        let mut world = MemoryWorld::new();
        let pos = BlockPos::new(1, 2, 3);
        world.put(pos, default_state("minecraft:stone").unwrap());
        let predicate = AdventurePredicate::decode(
            &JsonOps,
            &serde_json::json!({"blocks": ["minecraft:stone", "minecraft:dirt"]}),
        )
        .unwrap();
        let mut stack = ItemStack::of(ItemId::from_name("minecraft:stick").unwrap(), 1);
        stack.set(
            ComponentType::CAN_BREAK,
            ComponentValue::AdventurePredicate(std::sync::Arc::new(predicate)),
        );
        assert!(!block_action_restricted(
            GameMode::Adventure,
            &stack,
            &world,
            pos
        ));
        world.put(pos, default_state("minecraft:oak_planks").unwrap());
        assert!(block_action_restricted(
            GameMode::Adventure,
            &stack,
            &world,
            pos
        ));
    }

    #[test]
    fn nbt_comparison_is_partial() {
        let actual = Tag::Compound(
            plank_nbt::Compound::new()
                .with("a", 1i32)
                .with("list", Tag::List(vec![Tag::Int(1), Tag::Int(2)])),
        );
        let expected =
            Tag::Compound(plank_nbt::Compound::new().with("list", Tag::List(vec![Tag::Int(2)])));
        assert!(compare_nbt(&expected, &actual));
        let wrong = Tag::Compound(plank_nbt::Compound::new().with("a", 2i32));
        assert!(!compare_nbt(&wrong, &actual));
    }

    #[test]
    fn eyes_in_water_needs_the_surface_above_the_eyes() {
        let mut world = MemoryWorld::new();
        let water = default_state("minecraft:water").unwrap();
        let stone = default_state("minecraft:stone").unwrap();
        world.put(BlockPos::new(0, 1, 0), water);
        let in_water = |world: &MemoryWorld, eyes| eyes_in_water(&|pos| world.state(pos), eyes);
        // Source water is 8/9 high: eyes at 1.5 are under it.
        assert!(in_water(&world, Vec3::new(0.5, 1.5, 0.5)));
        // Eyes at 1.95 are above 1 + 8/9 = 1.888...: not submerged.
        assert!(!in_water(&world, Vec3::new(0.5, 1.95, 0.5)));
        // Eyes at 2.05 are above it too.
        assert!(!in_water(&world, Vec3::new(0.5, 2.05, 0.5)));
        // With water above, the block counts as full.
        world.put(BlockPos::new(0, 2, 0), water);
        assert!(in_water(&world, Vec3::new(0.5, 2.05, 0.5)));
        // A source under a sturdy ceiling is a full block for the eye test
        // (`getHeightForCamera`).
        world.put(BlockPos::new(0, 2, 0), stone);
        assert!(in_water(&world, Vec3::new(0.5, 2.0, 0.5)));
        assert!(!in_water(&world, Vec3::new(0.5, 2.05, 0.5)));
    }
}
