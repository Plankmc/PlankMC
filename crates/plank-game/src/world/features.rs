//! The [`FeaturePlacer`] port (M12): configured world-generation features placed into the
//! live world by gameplay — trees from saplings, huge mushrooms, huge fungi and azalea trees
//! from bone meal, and the vegetation bone meal spreads on moss blocks, grass blocks and
//! nylium.
//!
//! The rules (this crate) decide what grows and when, as vanilla's `TreeGrower`,
//! `MushroomBlock` and the other bone meal targets do; the feature algorithms live in the
//! world-generation adapter, which implements this port over the live world. Every block a
//! feature writes goes through [`BlockWorld::set_block`] of the world it is given, in the
//! feature's order and with the feature's flags, so Paper's tree capture
//! ([`super::tree_capture`]) records them like any other write.
//!
//! [`WorldContext::features`](super::WorldContext::features) holds the port. Its default,
//! [`NoFeatures`], places nothing: every feature fails, as an obstructed tree does.

use plank_types::BlockPos;

use super::BlockWorld;
use super::end_spikes::{END_SPIKE_Y, EndSpike};
use super::random::SimpleRandom;
use crate::loot::random::RandomSource;

/// The random a feature draws from: vanilla passes the caller's `RandomSource`.
#[derive(Debug)]
pub enum FeatureRandom<'r> {
    /// The level random ([`WorldContext::random`](super::WorldContext::random)): bone meal.
    /// The adapter takes it from the world it is given and stores it back afterwards.
    Level,
    /// The random of random ticks (Paper's `SimpleRandom`): a sapling's random tick.
    Tick(&'r mut SimpleRandom),
}

impl FeatureRandom<'_> {
    /// The same random, borrowed again (to hand it to a feature and keep it).
    pub fn reborrow(&mut self) -> FeatureRandom<'_> {
        match self {
            FeatureRandom::Level => FeatureRandom::Level,
            FeatureRandom::Tick(random) => FeatureRandom::Tick(random),
        }
    }

    /// Runs `draw` on this random (the level random taken from `world`).
    pub fn with<T>(
        &mut self,
        world: &mut dyn BlockWorld,
        draw: impl FnOnce(&mut dyn RandomSource) -> T,
    ) -> T {
        match self {
            FeatureRandom::Level => draw(&mut world.context().random),
            FeatureRandom::Tick(random) => draw(&mut **random),
        }
    }
}

/// Places configured features into the live world; see the module documentation.
pub trait FeaturePlacer: std::fmt::Debug + Send + Sync {
    /// `Feature.place(level, generator, random, origin)` of the configured feature `id`
    /// (`minecraft:` included): whether it placed. Unknown ids place nothing.
    fn place_configured(
        &self,
        world: &mut dyn BlockWorld,
        id: &str,
        origin: BlockPos,
        random: FeatureRandom<'_>,
    ) -> bool;

    /// `PlacedFeature.place(level, generator, random, origin)` of the placed feature `id`:
    /// its placement modifiers, then its configured feature at every position they give.
    fn place_placed(
        &self,
        world: &mut dyn BlockWorld,
        id: &str,
        origin: BlockPos,
        random: FeatureRandom<'_>,
    ) -> bool;

    /// The `end_spike` feature configured with the one `spike`, its crystal's
    /// invulnerability and beam target (the dragon's respawn ritual). The default, for
    /// placers that only know configured features, asks for the world's spike of that chunk.
    fn place_end_spike(
        &self,
        world: &mut dyn BlockWorld,
        spike: EndSpike,
        invulnerable: bool,
        beam_target: Option<BlockPos>,
        random: FeatureRandom<'_>,
    ) -> bool {
        let _ = (invulnerable, beam_target);
        let origin = BlockPos::new(spike.center_x, END_SPIKE_Y, spike.center_z);
        self.place_configured(world, "minecraft:end_spike", origin, random)
    }

    /// `BiomeGenerationSettings.getBoneMealFeatures` of `biome` (a `minecraft:worldgen/biome`
    /// id): the configured features of its decoration, nested ones included, that are in
    /// `#minecraft:can_spawn_from_bone_meal`, in decoration order, repeats kept.
    fn bone_meal_features(&self, biome: u32) -> Vec<String>;
}

/// The placer of a world without features: nothing is ever placed.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoFeatures;

impl FeaturePlacer for NoFeatures {
    fn place_configured(
        &self,
        _: &mut dyn BlockWorld,
        _: &str,
        _: BlockPos,
        _: FeatureRandom<'_>,
    ) -> bool {
        false
    }

    fn place_placed(
        &self,
        _: &mut dyn BlockWorld,
        _: &str,
        _: BlockPos,
        _: FeatureRandom<'_>,
    ) -> bool {
        false
    }

    fn bone_meal_features(&self, _: u32) -> Vec<String> {
        Vec::new()
    }
}

/// `WeightedList.getRandom`: `nextInt(total)` over `(item, weight)` entries, walking the
/// cumulative weights; an empty list (total 0) draws nothing.
pub fn weighted<'a, R: RandomSource + ?Sized>(
    entries: &[(&'a str, i32)],
    random: &mut R,
) -> Option<&'a str> {
    let total: i32 = entries.iter().map(|(_, weight)| weight).sum();
    if total <= 0 {
        return None;
    }
    let mut selection = random.next_int_bounded(total);
    for (item, weight) in entries {
        selection -= weight;
        if selection < 0 {
            return Some(item);
        }
    }
    None
}
