//! `/place feature` (level 2; vanilla `PlaceCommand`).
//!
//! `feature <id> [pos]` places the configured feature `id` at `pos` (the source position when
//! absent) through the level's `FeaturePlacer` port, the way gameplay places trees. The
//! three-by-three chunks around the position must be loaded (`argument.pos.unloaded`).
//! Success is `commands.place.feature.success` (the id, the coordinates), broadcast to ops;
//! a feature that places nothing is `commands.place.feature.failed`.
//!
//! `jigsaw`, `structure` and `template` need the world generator's structure registry, the
//! template manager and a live world inside the generator, which the `ChunkGenerator` port
//! does not expose; they are not registered (see `docs/known-differences.md`).

use plank_brigadier::{Requirement, argument, literal};
use plank_game::world::BlockWorld;
use plank_game::world::features::FeatureRandom;
use plank_types::text::TranslationArg;
use plank_types::{BlockPos, TextComponent};

use crate::game::commands::arguments::{
    BlockPosArgument, ResourceKeyArgument, ResourceRef, command_error as arg_error, text_arg,
};
use crate::game::commands::{
    BuilderExt, CommandOutcome, CommandRegistry, Context, Exec, command_error_key,
};

/// `Commands.LEVEL_GAMEMASTERS`.
const LEVEL: u8 = 2;

pub(super) fn register(registry: &mut CommandRegistry) {
    let Ok(features) = plank_types::Identifier::minecraft("worldgen/feature") else {
        return;
    };
    let pos = argument("pos", BlockPosArgument).runs(registry, |context, exec| {
        let pos = super::setblock::loaded_block_pos(context, exec, "pos")?;
        place_feature(context, exec, pos)
    });
    let feature = argument("feature", ResourceKeyArgument::new(features))
        .runs(registry, |context, exec| {
            let pos = source_pos(exec);
            place_feature(context, exec, pos)
        })
        .then(pos);
    let node = literal("place")
        .requires(Requirement::Level(LEVEL))
        .then(literal("feature").then(feature));
    registry.register(node);
}

/// The block position of the source (`BlockPos.containing`).
fn source_pos(exec: &Exec<'_>) -> BlockPos {
    let pos = exec.source().pos;
    #[allow(clippy::cast_possible_truncation)] // vanilla floors to an int too
    BlockPos::new(
        pos.x.floor() as i32,
        pos.y.floor() as i32,
        pos.z.floor() as i32,
    )
}

fn place_feature(context: &Context, exec: &mut Exec<'_>, pos: BlockPos) -> CommandOutcome {
    let id = context.argument::<ResourceRef>("feature")?.id.clone();
    if plank_data::worldgen::feature(id.as_str()).is_none() {
        return Err(arg_error(
            "argument.resource_or_id.no_such_element",
            vec![
                text_arg(id.to_string()),
                text_arg("minecraft:worldgen/feature".to_owned()),
            ],
        ));
    }
    let mut world = exec.state().level_blocks();
    let chunk = pos.chunk();
    for dx in -1..=1 {
        for dz in -1..=1 {
            if world
                .chunk_at(plank_types::ChunkPos::new(chunk.x + dx, chunk.z + dz))
                .is_none()
            {
                return Err(BlockPosArgument::not_loaded());
            }
        }
    }
    let features = world.context().features.clone();
    let placed = features.place_configured(&mut world, id.as_str(), pos, FeatureRandom::Level);
    if !placed {
        return Err(command_error_key(
            "commands.place.feature.failed",
            Vec::new(),
        ));
    }
    exec.success(
        TextComponent::translatable_with(
            "commands.place.feature.success",
            vec![
                TranslationArg::Component(TextComponent::text(id.to_string())),
                TranslationArg::Int(pos.x),
                TranslationArg::Int(pos.y),
                TranslationArg::Int(pos.z),
            ],
        ),
        true,
    );
    Ok(1.into())
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use plank_game::world::BlockWorld;
    use plank_game::world::features::{FeaturePlacer, FeatureRandom};

    use super::super::setblock::test_support::server;
    use super::*;

    /// Records the configured features asked for.
    #[derive(Debug, Default)]
    struct FakeFeatures {
        calls: Mutex<Vec<(String, BlockPos)>>,
    }

    impl FeaturePlacer for FakeFeatures {
        fn place_configured(
            &self,
            _world: &mut dyn BlockWorld,
            id: &str,
            origin: BlockPos,
            _random: FeatureRandom<'_>,
        ) -> bool {
            self.calls.lock().unwrap().push((id.to_owned(), origin));
            true
        }

        fn place_placed(
            &self,
            _world: &mut dyn BlockWorld,
            _id: &str,
            _origin: BlockPos,
            _random: FeatureRandom<'_>,
        ) -> bool {
            false
        }

        fn bone_meal_features(&self, _biome: u32) -> Vec<String> {
            Vec::new()
        }
    }

    #[test]
    fn places_a_feature_at_the_source_or_a_position() {
        let mut server = server();
        let fake = Arc::new(FakeFeatures::default());
        server.state.block_changes.context.features = fake.clone();
        server.run("place feature minecraft:oak");
        assert_eq!(server.only_key(), "commands.place.feature.success");
        server.run("place feature minecraft:oak 3 -60 4");
        assert_eq!(server.only_key(), "commands.place.feature.success");
        let calls = fake.calls.lock().unwrap();
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0].0, "minecraft:oak");
        assert_eq!(calls[1].1, BlockPos::new(3, -60, 4));
    }

    #[test]
    fn unknown_features_and_unloaded_positions_fail() {
        let mut server = server();
        server.run("place feature minecraft:nope");
        assert_eq!(server.only_key(), "argument.resource_or_id.no_such_element");
        server.run("place feature minecraft:oak 20000 -60 20000");
        assert_eq!(server.only_key(), "argument.pos.unloaded");
    }

    #[test]
    fn a_feature_that_places_nothing_fails() {
        // The test world installs no feature placer: every placement fails.
        let mut server = server();
        server.run("place feature minecraft:oak");
        assert_eq!(server.only_key(), "commands.place.feature.failed");
    }
}
