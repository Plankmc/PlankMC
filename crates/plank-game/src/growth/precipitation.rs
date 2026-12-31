//! The block side of precipitation (design D18; package DC, TK §1.7, GR §1.8): freezing water
//! and piling snow layers up to the `max_snow_accumulation_height` rule, driven by
//! [`crate::world::precipitation::tick_column`] over the rules of [`crate::world::weather`];
//! the cauldrons' fill is [`crate::blocks::cauldron::handle_precipitation`].
//!
//! * [`freeze`]: the block below the column's top becomes ice (`setBlockAndUpdate`) when the
//!   biome would freeze it there ([`should_freeze`] with the four-side check), rain or not;
//! * [`pile_snow`]: while raining and the rule is above 0, where the biome snows at the top
//!   ([`should_snow`]: cold enough, block light below 10, air or a snow layer that survives
//!   there), a snow layer gains one layer below `min(rule, 8)` or one layer is placed (flags
//!   3); a layer added to a snow layer pushes entities up first ([`crate::entity::push_up`],
//!   M10 design D40). A snow layer never becomes the motion-blocking top,
//!   so the layers grow in place up to the cap (S7).
//!
//! Paper sends these writes through `BlockFormEvent`, which is not modelled (D2).

use plank_types::BlockPos;

use crate::blocks::families::state::{get_int, with_int};
use crate::world::flags::UpdateFlags;
use crate::world::weather::{should_freeze, should_snow};
use crate::world::{BlockWorld, block_id};

/// The most layers a snow layer block holds (`SnowLayerBlock.MAX_HEIGHT`).
pub const MAX_SNOW_LAYERS: i32 = 8;

/// Turns the block at `below` into ice when the biome `biome` freezes it there
/// (`Biome.shouldFreeze(level, pos)`, neighbours checked); whether it did.
pub fn freeze(world: &mut dyn BlockWorld, biome: u32, below: BlockPos) -> bool {
    if !should_freeze(world, biome, below, true) {
        return false;
    }
    let Some(ice) = plank_data::default_state!("minecraft:ice") else {
        return false;
    };
    world.set_block_default(below, ice, UpdateFlags::ALL)
}

/// The snow step of `tickPrecipitation` at the column's `top` in biome `biome` (the caller
/// checks that it rains): a layer more on a snow layer below the cap `min(rule, 8)`, or one
/// layer where there was none; whether it wrote.
pub fn pile_snow(world: &mut dyn BlockWorld, biome: u32, top: BlockPos) -> bool {
    let rule = world.context_ref().rules.max_snow_accumulation_height;
    if rule <= 0 || !should_snow(world, biome, top) {
        return false;
    }
    let Some(snow) = plank_data::default_state!("minecraft:snow") else {
        return false;
    };
    let state = world.state(top);
    if block_id(state) == block_id(snow) {
        let layers = get_int(state, "layers").unwrap_or(MAX_SNOW_LAYERS);
        if layers >= rule.min(MAX_SNOW_LAYERS) {
            return false;
        }
        let grown = with_int(state, "layers", layers + 1);
        let grown = crate::entity::push_up::push_entities_up(world, state, grown, top);
        world.set_block_default(top, grown, UpdateFlags::ALL)
    } else {
        world.set_block_default(top, snow, UpdateFlags::ALL)
    }
}

/// A [`BlockWorld`] over a [`MemoryWorld`](crate::world::memory::MemoryWorld) for the tests of
/// D9 and D18: chunks it hides report themselves unloaded (and lend no chunk) while their
/// blocks stay readable, and a chunk it is lent answers [`BlockWorld::chunk_at`] in place of
/// the inner one (a chunk whose stored heightmaps are stale).
#[cfg(test)]
pub(crate) mod view {
    use std::collections::{HashMap, HashSet};

    use plank_data::shapes::Aabb;
    use plank_types::{BlockPos, ChunkPos};
    use plank_world::{BlockEntity, BlockWrite, Chunk, ScheduledTicks};

    use crate::blocks::BlockBehaviour;
    use crate::world::memory::MemoryWorld;
    use crate::world::{BlockWorld, ContainerViewer, PlayerFacts, WorldContext};

    /// See the module documentation.
    #[derive(Debug)]
    pub(crate) struct View {
        inner: MemoryWorld,
        hidden: HashSet<ChunkPos>,
        lent: HashMap<ChunkPos, Chunk>,
    }

    impl View {
        /// A view that shows `inner` as it is.
        pub(crate) fn new(inner: MemoryWorld) -> Self {
            Self {
                inner,
                hidden: HashSet::new(),
                lent: HashMap::new(),
            }
        }

        /// Reports the chunk at `pos` as not loaded; its blocks stay readable.
        pub(crate) fn hide(&mut self, pos: ChunkPos) {
            self.hidden.insert(pos);
        }

        /// Answers [`BlockWorld::chunk_at`] with `chunk` at its position.
        pub(crate) fn lend(&mut self, chunk: Chunk) {
            self.lent.insert(chunk.pos(), chunk);
        }
    }

    impl BlockWorld for View {
        fn as_dyn(&self) -> &dyn BlockWorld {
            self
        }

        fn as_dyn_mut(&mut self) -> &mut dyn BlockWorld {
            self
        }

        fn min_y(&self) -> i32 {
            self.inner.min_y()
        }

        fn height(&self) -> i32 {
            self.inner.height()
        }

        fn is_loaded(&self, pos: BlockPos) -> bool {
            !self.hidden.contains(&pos.chunk()) && self.inner.is_loaded(pos)
        }

        fn state(&self, pos: BlockPos) -> u16 {
            self.inner.state(pos)
        }

        fn write_state(&mut self, pos: BlockPos, state: u16) -> Option<BlockWrite> {
            if self.hidden.contains(&pos.chunk()) {
                return None;
            }
            self.inner.write_state(pos, state)
        }

        fn block_entity(&self, pos: BlockPos) -> Option<&BlockEntity> {
            self.inner.block_entity(pos)
        }

        fn block_entity_mut(&mut self, pos: BlockPos) -> Option<&mut BlockEntity> {
            self.inner.block_entity_mut(pos)
        }

        fn block_entity_quiet_mut(&mut self, pos: BlockPos) -> Option<&mut BlockEntity> {
            self.inner.block_entity_quiet_mut(pos)
        }

        fn put_block_entity(&mut self, pos: BlockPos, entity: BlockEntity) -> Option<BlockEntity> {
            self.inner.put_block_entity(pos, entity)
        }

        fn take_block_entity(&mut self, pos: BlockPos) -> Option<BlockEntity> {
            self.inner.take_block_entity(pos)
        }

        fn block_changed(&mut self, pos: BlockPos) {
            self.inner.block_changed(pos);
        }

        fn obstructing(&self, aabb: &Aabb) -> bool {
            self.inner.obstructing(aabb)
        }

        fn ticks(&self, pos: BlockPos) -> Option<&ScheduledTicks> {
            if self.hidden.contains(&pos.chunk()) {
                return None;
            }
            self.inner.ticks(pos)
        }

        fn ticks_mut(&mut self, pos: BlockPos) -> Option<&mut ScheduledTicks> {
            if self.hidden.contains(&pos.chunk()) {
                return None;
            }
            self.inner.ticks_mut(pos)
        }

        fn game_time(&self) -> i64 {
            self.inner.game_time()
        }

        fn context(&mut self) -> &mut WorldContext {
            self.inner.context()
        }

        fn context_ref(&self) -> &WorldContext {
            self.inner.context_ref()
        }

        fn behaviour(&self) -> &'static dyn BlockBehaviour {
            self.inner.behaviour()
        }

        fn chunk_at(&self, pos: ChunkPos) -> Option<&Chunk> {
            if self.hidden.contains(&pos) {
                return None;
            }
            self.lent.get(&pos).or_else(|| self.inner.chunk_at(pos))
        }

        fn is_block_ticking(&self, pos: ChunkPos) -> bool {
            !self.hidden.contains(&pos) && self.inner.is_block_ticking(pos)
        }

        fn container_viewers(&self) -> &[ContainerViewer] {
            self.inner.container_viewers()
        }

        fn players(&self) -> &[PlayerFacts] {
            self.inner.players()
        }

        fn meeting_point_near(&self, center: BlockPos, radius: i32) -> Option<BlockPos> {
            self.inner.meeting_point_near(center, radius)
        }
    }
}

#[cfg(test)]
mod tests {
    use plank_data::blocks::{block, default_state};

    use super::*;
    use crate::environment::climate;
    use crate::loot::random::{LegacyRandom, RandomSource};
    use crate::world::memory::MemoryWorld;
    use crate::world::precipitation::tick_column;

    fn s(name: &str) -> u16 {
        default_state(&format!("minecraft:{name}")).unwrap()
    }

    fn sw(name: &str, properties: &[(&str, &str)]) -> u16 {
        block(&format!("minecraft:{name}"))
            .unwrap()
            .state_with(properties)
            .unwrap()
    }

    const fn p(x: i32, y: i32, z: i32) -> BlockPos {
        BlockPos::new(x, y, z)
    }

    fn biome(name: &str) -> u32 {
        climate::biome_id(&format!("minecraft:{name}")).unwrap()
    }

    /// A world of one biome with the 3 × 3 chunks around the origin chunk created (so the biome
    /// zoom never reads an uncreated neighbour).
    fn biome_world(name: &str) -> MemoryWorld {
        let mut world = MemoryWorld::new();
        world.fill_biome(biome(name));
        for cx in -1..=1 {
            for cz in -1..=1 {
                world.put(p(cx * 16, 0, cz * 16), 0);
            }
        }
        world
    }

    fn snow(layers: i32) -> u16 {
        with_int(s("snow"), "layers", layers)
    }

    /// Freezing needs no rain (S7): a cold biome's water source at the column's top becomes
    /// ice with flags 3 when it is not surrounded by water on its four sides and its block
    /// light is below 10; a warm biome, a surrounded source, flowing water and a lit source
    /// stay. Without rain no snow falls and nothing else happens.
    #[test]
    fn freeze_without_rain() {
        let water = p(8, 63, 8);
        let column = |world: &mut MemoryWorld| {
            world.put(p(8, 62, 8), s("stone"));
            world.put(water, s("water"));
        };
        let mut world = biome_world("snowy_plains");
        column(&mut world);
        assert!(!world.context_ref().environment.raining);
        tick_column(&mut world, 8, 8);
        assert_eq!(world.state(water), s("ice"));
        assert!(world.changed().contains(&water));
        // The ice is the top now: further ticks leave the column alone (no snow in clear
        // weather).
        for _ in 0..20 {
            tick_column(&mut world, 8, 8);
        }
        assert_eq!(world.state(water), s("ice"));
        assert_eq!(world.state(p(8, 64, 8)), 0);
        // Freezing does not use the level random.
        let mut world = biome_world("snowy_plains");
        column(&mut world);
        let before = world.context_ref().random.clone();
        tick_column(&mut world, 8, 8);
        assert_eq!(world.context_ref().random, before);
        // A warm biome: water stays.
        let mut world = biome_world("plains");
        column(&mut world);
        tick_column(&mut world, 8, 8);
        assert_eq!(world.state(water), s("water"));
        // Surrounded on four sides: stays; the sides themselves are not surrounded and freeze
        // when their column ticks.
        let mut world = biome_world("snowy_plains");
        column(&mut world);
        for side in [p(7, 63, 8), p(9, 63, 8), p(8, 63, 7), p(8, 63, 9)] {
            world.put(p(side.x, 62, side.z), s("stone"));
            world.put(side, s("water"));
        }
        tick_column(&mut world, 8, 8);
        assert_eq!(world.state(water), s("water"));
        tick_column(&mut world, 9, 8);
        assert_eq!(world.state(p(9, 63, 8)), s("ice"));
        // Block light 10: stays; 9: freezes.
        let mut world = biome_world("snowy_plains");
        column(&mut world);
        world.set_block_light(water, 10);
        tick_column(&mut world, 8, 8);
        assert_eq!(world.state(water), s("water"));
        world.set_block_light(water, 9);
        tick_column(&mut world, 8, 8);
        assert_eq!(world.state(water), s("ice"));
        // Flowing water never freezes.
        let mut world = biome_world("snowy_plains");
        world.put(p(8, 62, 8), s("stone"));
        world.put(water, sw("water", &[("level", "3")]));
        tick_column(&mut world, 8, 8);
        assert_eq!(world.state(water), sw("water", &[("level", "3")]));
        // The frozen ocean's frozen modifier: base temperature 0 freezes outside its warm
        // patches (S7's map, row z = -28: x 8..=27 water, 28..=71 ice).
        let mut world = MemoryWorld::new();
        world.fill_biome(biome("frozen_ocean"));
        world.set_sea_level(-63);
        for cx in -1..=4 {
            for cz in -3..=0 {
                world.put(p(cx * 16, 0, cz * 16), 0);
            }
        }
        for (x, frozen) in [(12, false), (16, false), (36, true), (50, true)] {
            world.put(p(x, -61, -28), s("stone"));
            world.put(p(x, -60, -28), s("water"));
            tick_column(&mut world, x, -28);
            let expected = if frozen { s("ice") } else { s("water") };
            assert_eq!(world.state(p(x, -60, -28)), expected, "x {x}");
        }
    }

    /// Under rain in a snowy biome, layers pile up at the column's top to `min(rule, 8)` with
    /// flags 3 (S7: exactly 1, 3 and 8, never above an 8-layer snow); rule 0 places nothing;
    /// clear weather and a warm biome neither; a block light of 10 at the top stops it.
    #[test]
    fn snow_piles_to_rule_cap() {
        let top = p(8, 64, 8);
        let mut world = biome_world("snowy_plains");
        world.put(p(8, 63, 8), s("grass_block"));
        world.context().environment.raining = true;
        world.context().rules.max_snow_accumulation_height = 0;
        for _ in 0..10 {
            tick_column(&mut world, 8, 8);
        }
        assert_eq!(world.state(top), 0, "rule 0: no snow");
        for (rule, expected) in [(1, 1), (3, 3), (8, 8), (20, 8)] {
            world.context().rules.max_snow_accumulation_height = rule;
            for _ in 0..12 {
                tick_column(&mut world, 8, 8);
            }
            assert_eq!(world.state(top), snow(expected), "rule {rule}");
            assert_eq!(world.state(p(8, 65, 8)), 0, "nothing piles above");
        }
        assert!(world.changed().contains(&top));
        // Piling snow does not use the level random.
        let mut world = biome_world("snowy_plains");
        world.put(p(8, 63, 8), s("grass_block"));
        world.context().environment.raining = true;
        let before = world.context_ref().random.clone();
        tick_column(&mut world, 8, 8);
        assert_eq!(world.state(top), snow(1));
        assert_eq!(world.context_ref().random, before);
        // A layer placed by hand is raised the same way, but never past the rule.
        let mut world = biome_world("snowy_plains");
        world.put(p(8, 63, 8), s("stone"));
        world.put(top, snow(5));
        world.context().environment.raining = true;
        world.context().rules.max_snow_accumulation_height = 3;
        tick_column(&mut world, 8, 8);
        assert_eq!(world.state(top), snow(5));
        // Clear weather, a warm biome, or a lit top: nothing.
        for (name, raining, light) in [
            ("snowy_plains", false, 0),
            ("plains", true, 0),
            ("snowy_plains", true, 10),
        ] {
            let mut world = biome_world(name);
            world.put(p(8, 63, 8), s("grass_block"));
            world.context().environment.raining = raining;
            world.set_block_light(top, light);
            for _ in 0..10 {
                tick_column(&mut world, 8, 8);
            }
            assert_eq!(
                world.state(top),
                0,
                "{name} raining {raining} light {light}"
            );
        }
        // Nothing to stand on (a flower at the top): no snow.
        let mut world = biome_world("snowy_plains");
        world.put(p(8, 63, 8), s("grass_block"));
        world.put(top, s("dandelion"));
        world.context().environment.raining = true;
        tick_column(&mut world, 8, 8);
        assert_eq!(world.state(top), s("dandelion"));
    }

    /// The states a cauldron goes through over `states.len()` hits that draw `nextFloat` from a
    /// level random seeded 77, filling with `filled` below `chance`.
    fn replay_fill(states: &[u16], filled: &str, chance: f32) -> LegacyRandom {
        let mut replay = LegacyRandom::new(77);
        let mut expected = s("cauldron");
        for (hit, &state) in states.iter().enumerate() {
            if replay.next_float() < chance {
                expected = if expected == s("cauldron") {
                    s(filled)
                } else {
                    let level = get_int(expected, "level").unwrap();
                    with_int(expected, "level", (level + 1).min(3))
                };
            }
            assert_eq!(state, expected, "{filled}: hit {hit}");
        }
        replay
    }

    /// Cauldrons below the column's top fill under rain and snow only while it rains, by the
    /// biome's precipitation at the cauldron: one level-random draw per hit (0.05 rain, 0.1
    /// snow), water in rain, powder snow in snow, up to level 3; a roofed cauldron, a desert
    /// and clear weather draw nothing.
    #[test]
    fn cauldrons_fill_rain_snow() {
        let cauldron = p(8, 64, 8);
        let run = |name: &str, raining: bool, hits: usize| {
            let mut world = biome_world(name);
            world.put(p(8, 63, 8), s("stone"));
            world.put(cauldron, s("cauldron"));
            world.context().environment.raining = raining;
            world.context().random = LegacyRandom::new(77);
            let mut states = Vec::new();
            for _ in 0..hits {
                tick_column(&mut world, 8, 8);
                states.push(world.state(cauldron));
            }
            (world, states)
        };
        // Rain in plains and snow on snowy plains: replay the draws exactly.
        for (name, filled, chance) in [
            ("plains", "water_cauldron", 0.05),
            ("snowy_plains", "powder_snow_cauldron", 0.1),
        ] {
            let (world, states) = run(name, true, 300);
            let replay = replay_fill(&states, filled, chance);
            assert_eq!(
                world.context_ref().random,
                replay,
                "{name}: one draw per hit"
            );
            assert_eq!(world.state(cauldron), sw(filled, &[("level", "3")]));
        }
        // Clear weather, or a desert under rain: no draw, no fill.
        for (name, raining) in [("plains", false), ("desert", true)] {
            let (world, states) = run(name, raining, 100);
            assert!(states.iter().all(|&state| state == s("cauldron")), "{name}");
            assert_eq!(world.context_ref().random, LegacyRandom::new(77), "{name}");
        }
        // A water cauldron in the snow draws but never fills.
        let mut world = biome_world("snowy_plains");
        world.put(p(8, 63, 8), s("stone"));
        world.put(cauldron, sw("water_cauldron", &[("level", "1")]));
        world.context().environment.raining = true;
        let before = world.context_ref().random.clone();
        for _ in 0..100 {
            tick_column(&mut world, 8, 8);
        }
        assert_eq!(
            world.state(cauldron),
            sw("water_cauldron", &[("level", "1")])
        );
        assert_ne!(world.context_ref().random, before);
        // Under a roof the roof is the top: the cauldron neither fills nor draws.
        let mut world = biome_world("plains");
        world.put(p(8, 63, 8), s("stone"));
        world.put(cauldron, s("cauldron"));
        world.put(p(8, 70, 8), s("stone"));
        world.context().environment.raining = true;
        let before = world.context_ref().random.clone();
        for _ in 0..100 {
            tick_column(&mut world, 8, 8);
        }
        assert_eq!(world.state(cauldron), s("cauldron"));
        assert_eq!(world.context_ref().random, before);
    }

    /// S7's windswept hills (temperature 0.2, sea level −63): cauldrons at y −60 and −40 fill
    /// with water, the one at y 15 with powder snow (the height-adjusted temperature at the
    /// cauldron decides).
    #[test]
    fn cauldrons_follow_s7_temperatures() {
        let mut world = MemoryWorld::new();
        world.fill_biome(biome("windswept_hills"));
        world.set_sea_level(-63);
        for cx in -2..=1 {
            for cz in -1..=2 {
                world.put(p(cx * 16, 0, cz * 16), 0);
            }
        }
        world.context().environment.raining = true;
        let s7 = [
            (p(-6, -60, 10), "water_cauldron"),
            (p(-10, -60, 10), "water_cauldron"),
            (p(-6, -40, 14), "water_cauldron"),
            (p(-6, 15, 18), "powder_snow_cauldron"),
        ];
        for (pos, _) in s7 {
            world.put(p(pos.x, pos.y - 1, pos.z), s("stone"));
            world.put(pos, s("cauldron"));
        }
        for _ in 0..400 {
            for (pos, _) in s7 {
                tick_column(&mut world, pos.x, pos.z);
            }
        }
        for (pos, kind) in s7 {
            assert_eq!(world.state(pos), sw(kind, &[("level", "3")]), "{pos}");
        }
    }
}
