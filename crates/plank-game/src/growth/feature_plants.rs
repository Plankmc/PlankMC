//! Bone meal on the blocks that grow world-generation features (M12): mushrooms, nether
//! fungi, moss blocks, grass blocks and nylium. Saplings and azaleas are in [`super::sapling`].
//! Every draw comes from the level random and every feature from the
//! [`FeaturePlacer`](crate::world::features::FeaturePlacer) port.
//!
//! | Block (class) | Valid when | Success | Grows |
//! |---|---|---|---|
//! | brown and red mushrooms (`MushroomBlock`) | 4 + the cap radius (3 brown, 2 red) above inside the build height | `nextFloat() < 0.4` | removed (flags 3), the huge mushroom placed there; put back (flags 3) if it fails |
//! | crimson and warped fungi (`NetherFungusBlock`) | on their nylium, the block above inside the build height | `nextFloat() < 0.4` | the planted huge fungus at the fungus |
//! | moss and pale moss blocks (`BonemealableFeaturePlacerBlock`) | air above | always | the (pale) moss patch above |
//! | grass blocks | air above, inside the build height | always | 128 walks of grass and flowers above |
//! | crimson and warped nylium | air above, inside the build height | always | `nylium_bonemeal` above |
//!
//! The grass block's walks: walk `j` takes `j / 16` random steps from the block above
//! (x and z `nextIntBetweenInclusive(-1, 1)`, y that times `nextInt(3)` halved), stopped
//! when the block below a step is not a grass block or the step is a full collision block.
//! Where it ends, short grass grows tall one time in ten (`nextFloat() < 0.1`); air gets, one
//! time in eight (`nextFloat() < 0.125`), a random flower feature of the biome's bone meal
//! list (nothing when the list is empty), otherwise the `grass_bonemeal` placed feature.

use plank_types::BlockPos;

use crate::blocks::families::state::{is_air, name};
use crate::blocks::support::is_collision_shape_full_block;
use crate::environment::biome_zoom::biome_at;
use crate::loot::random::RandomSource;
use crate::world::features::FeatureRandom;
use crate::world::flags::UpdateFlags;
use crate::world::{BlockWorld, Direction, fluid_block, relative};

/// Mushrooms' and fungi's success roll (`nextFloat() < 0.4`, compared in `double`).
const SUCCESS: f64 = 0.4;
/// The grass block's walks.
const GRASS_ATTEMPTS: i32 = 128;
/// A walk's step count is its index divided by this.
const GRASS_STEP_DIVISOR: i32 = 16;
/// `GrassBlock.GROW_TALL_GRASS_CHANCE`.
const TALL_GRASS_CHANCE: f32 = 0.1;
/// `GrassBlock.PLACE_FLOWER_CHANCE`.
const FLOWER_CHANCE: f32 = 0.125;

/// The huge mushroom of a mushroom and its cap radius (`foliage_radius`).
fn huge_mushroom(state: u16) -> Option<(&'static str, i32)> {
    match name(state) {
        "minecraft:brown_mushroom" => Some(("minecraft:huge_brown_mushroom", 3)),
        "minecraft:red_mushroom" => Some(("minecraft:huge_red_mushroom", 2)),
        _ => None,
    }
}

/// The planted huge fungus of a fungus and the nylium it needs below.
fn huge_fungus(state: u16) -> Option<(&'static str, &'static str)> {
    match name(state) {
        "minecraft:crimson_fungus" => Some((
            "minecraft:crimson_fungus_planted",
            "minecraft:crimson_nylium",
        )),
        "minecraft:warped_fungus" => {
            Some(("minecraft:warped_fungus_planted", "minecraft:warped_nylium"))
        }
        _ => None,
    }
}

/// The patch a moss block places above itself.
fn moss_patch(state: u16) -> Option<&'static str> {
    match name(state) {
        "minecraft:moss_block" => Some("minecraft:moss_patch_bonemeal"),
        "minecraft:pale_moss_block" => Some("minecraft:pale_moss_patch_bonemeal"),
        _ => None,
    }
}

fn inside_build_height(world: &dyn BlockWorld, y: i32) -> bool {
    (world.min_y()..world.min_y() + world.height()).contains(&y)
}

fn place(world: &mut dyn BlockWorld, feature: &str, origin: BlockPos) -> bool {
    let placer = std::sync::Arc::clone(&world.context().features);
    placer.place_configured(world, feature, origin, FeatureRandom::Level)
}

/// The 0.4 roll of mushrooms and fungi on the level random.
pub fn roll(world: &mut dyn BlockWorld) -> bool {
    f64::from(world.context().random.next_float()) < SUCCESS
}

/// `MushroomBlock.isValidBonemealTarget`.
pub fn mushroom_valid(world: &dyn BlockWorld, state: u16, pos: BlockPos) -> bool {
    huge_mushroom(state).is_some_and(|(_, radius)| inside_build_height(world, pos.y + 4 + radius))
}

/// `MushroomBlock.growMushroom`: the mushroom removed (its fluid's block, flags 3), the huge
/// mushroom placed at it, and the mushroom put back (flags 3) when that fails. Whether it
/// grew.
pub fn grow_mushroom(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) -> bool {
    let Some((feature, _)) = huge_mushroom(state) else {
        return false;
    };
    let emptied = fluid_block(world.state(pos));
    world.set_block_default(pos, emptied, UpdateFlags::ALL);
    if place(world, feature, pos) {
        return true;
    }
    world.set_block_default(pos, state, UpdateFlags::ALL);
    false
}

/// `NetherFungusBlock.isValidBonemealTarget`.
pub fn fungus_valid(world: &dyn BlockWorld, state: u16, pos: BlockPos) -> bool {
    huge_fungus(state).is_some_and(|(_, nylium)| {
        name(world.state(relative(pos, Direction::Down))) == nylium
            && inside_build_height(world, pos.y + 1)
    })
}

/// `NetherFungusBlock.performBonemeal`: the planted huge fungus at the fungus.
pub fn fungus_perform(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
    if let Some((feature, _)) = huge_fungus(state) {
        place(world, feature, pos);
    }
}

/// `BonemealableFeaturePlacerBlock.isValidBonemealTarget`: air above.
pub fn moss_valid(world: &dyn BlockWorld, pos: BlockPos) -> bool {
    is_air(world.state(relative(pos, Direction::Up)))
}

/// `BonemealableFeaturePlacerBlock.performBonemeal`: the block's patch above it.
pub fn moss_perform(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
    if let Some(feature) = moss_patch(state) {
        place(world, feature, relative(pos, Direction::Up));
    }
}

/// `GrassBlock` and `NyliumBlock.isValidBonemealTarget`: air above, inside the build height.
pub fn spreader_valid(world: &dyn BlockWorld, pos: BlockPos) -> bool {
    let above = relative(pos, Direction::Up);
    is_air(world.state(above)) && inside_build_height(world, above.y)
}

/// `NyliumBlock.performBonemeal`: `nylium_bonemeal` above, inside the build height.
pub fn nylium_perform(world: &mut dyn BlockWorld, pos: BlockPos) {
    let above = relative(pos, Direction::Up);
    if inside_build_height(world.as_dyn(), above.y) {
        place(world, "minecraft:nylium_bonemeal", above);
    }
}

/// `GrassBlock.performBonemeal`; see the module documentation.
pub fn grass_perform(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
    let grass_top = relative(pos, Direction::Up);
    let ground_name = name(state);
    'walks: for walk in 0..GRASS_ATTEMPTS {
        let mut cursor = grass_top;
        for _step in 0..walk / GRASS_STEP_DIVISOR {
            // Draw order within a step is pinned: sideways, the vertical offset's two
            // draws, then the other sideways offset.
            let random = &mut world.context().random;
            let sideways = random.next_int_bounded(3) - 1;
            let vertical = (random.next_int_bounded(3) - 1) * random.next_int_bounded(3) / 2;
            let along = random.next_int_bounded(3) - 1;
            cursor = BlockPos::new(cursor.x + sideways, cursor.y + vertical, cursor.z + along);
            let below = world.state(relative(cursor, Direction::Down));
            if name(below) != ground_name {
                continue 'walks;
            }
            if is_collision_shape_full_block(world.state(cursor)) {
                continue 'walks;
            }
        }
        grass_effect(world, cursor);
    }
}

/// `GrassBlock.placeBonemealEffect` at the end of a walk.
fn grass_effect(world: &mut dyn BlockWorld, at: BlockPos) {
    let found = world.state(at);
    if name(found) == "minecraft:short_grass"
        && world.context().random.next_float() < TALL_GRASS_CHANCE
        && crate::interaction::bone_meal::is_valid_target(world, found, at)
    {
        crate::interaction::bone_meal::perform(world, found, at);
    }
    if !is_air(found) || !inside_build_height(world.as_dyn(), at.y) {
        return;
    }
    let placer = std::sync::Arc::clone(&world.context().features);
    if world.context().random.next_float() < FLOWER_CHANCE {
        let features = placer.bone_meal_features(biome_at(world.as_dyn(), at));
        if features.is_empty() {
            return;
        }
        let len = i32::try_from(features.len()).unwrap_or(i32::MAX);
        let index = world.context().random.next_int_bounded(len);
        if let Some(feature) = usize::try_from(index).ok().and_then(|i| features.get(i)) {
            placer.place_configured(world, feature, at, FeatureRandom::Level);
        }
    } else {
        placer.place_placed(world, "minecraft:grass_bonemeal", at, FeatureRandom::Level);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use super::*;
    use crate::loot::random::LegacyRandom;
    use crate::world::features::{FeaturePlacer, FeatureRandom};
    use crate::world::memory::MemoryWorld;

    /// Records the placed features asked for, without drawing from the feature's random and
    /// without offering any flower features.
    #[derive(Debug)]
    struct RecordingPlacer {
        calls: Mutex<Vec<BlockPos>>,
    }

    impl FeaturePlacer for RecordingPlacer {
        fn place_configured(
            &self,
            _world: &mut dyn BlockWorld,
            _id: &str,
            origin: BlockPos,
            _random: FeatureRandom<'_>,
        ) -> bool {
            self.calls.lock().unwrap().push(origin);
            true
        }

        fn place_placed(
            &self,
            _world: &mut dyn BlockWorld,
            _id: &str,
            origin: BlockPos,
            _random: FeatureRandom<'_>,
        ) -> bool {
            self.calls.lock().unwrap().push(origin);
            true
        }

        fn bone_meal_features(&self, _biome: u32) -> Vec<String> {
            Vec::new()
        }
    }

    /// The grass walks' draw order is pinned against a replayed random: each step draws its
    /// sideways offset, then the vertical offset's two draws, then the other sideways offset,
    /// a step off the grass abandons that walk with no further draws for it, and a finished
    /// walk draws one float for the flower chance (an empty flower list places nothing).
    /// On the flat grass plane a step survives only while it stays level: any vertical move
    /// lands where the block below is not grass.
    #[test]
    fn grass_walks_draw_in_step_order_and_abandon_off_grass() {
        let centre = BlockPos::new(0, 64, 0);
        let grass = plank_data::blocks::default_state("minecraft:grass_block").unwrap();
        let mut world = MemoryWorld::new();
        for dx in -16..=16 {
            for dz in -16..=16 {
                world.put(BlockPos::new(centre.x + dx, centre.y, centre.z + dz), grass);
            }
        }
        let placer = Arc::new(RecordingPlacer {
            calls: Mutex::new(Vec::new()),
        });
        world.context().features = placer.clone();
        world.context().random = LegacyRandom::new(11);
        grass_perform(&mut world, grass, centre);

        // Replay the same seed by hand: a walk that stays on the plane places the grass
        // feature at its end unless the flower float (< 0.125) comes up.
        let mut replay = LegacyRandom::new(11);
        let mut expected = Vec::new();
        for walk in 0..GRASS_ATTEMPTS {
            let mut cursor = relative(centre, Direction::Up);
            let mut abandoned = false;
            for _step in 0..walk / GRASS_STEP_DIVISOR {
                let dx = replay.next_int_bounded(3) - 1;
                let dy = (replay.next_int_bounded(3) - 1) * replay.next_int_bounded(3) / 2;
                let dz = replay.next_int_bounded(3) - 1;
                cursor = BlockPos::new(cursor.x + dx, cursor.y + dy, cursor.z + dz);
                if cursor.y - 1 != centre.y {
                    abandoned = true;
                    break;
                }
            }
            if abandoned {
                continue;
            }
            if replay.next_float() >= FLOWER_CHANCE {
                expected.push(cursor);
            }
        }
        assert!(!expected.is_empty());
        assert_eq!(*placer.calls.lock().unwrap(), expected);
        assert_eq!(world.context_ref().random, replay);
    }
}
