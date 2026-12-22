//! `/place feature|jigsaw|structure|template` (level 2; vanilla `PlaceCommand`).
//!
//! * `feature <id> [pos]`: a configured feature through the level's `FeaturePlacer` port,
//!   after checking the 3x3 chunks around the position are loaded.
//! * `structure <id> [pos]`: the structure's start generated at the chunk of the position
//!   (the world generator's structure registry), then its pieces placed chunk by chunk.
//! * `jigsaw <pool> <target> <max_depth> [pos]`: a jigsaw structure grown from `pool`
//!   anchored on the jigsaw named `target`, placed piece by piece.
//! * `template <id> [pos] [rotation] [mirror] [integrity] [seed]`: a structure template from
//!   the built-in template loader, with vanilla's rotation (`none`, `clockwise_90`, `180`,
//!   `counterclockwise_90`), mirror (`none`, `left_right`, `front_back`), integrity and
//!   placement seed.
//!
//! The three world-writing kinds go through the `ChunkGenerator` port's placement methods
//! with a [`PlaceLevel`] over the live level: writes are applied with their update flags,
//! changed block entities and scheduled ticks are replayed, and spawned entities are summoned
//! afterwards. Every kind checks its registry id and reports vanilla's messages.

use std::sync::Arc;

use plank_brigadier::{
    CommandSyntaxError, Requirement, argument, arguments::float_range, arguments::get_integer,
    arguments::integer, arguments::integer_range, literal,
};
use plank_game::loot::random::RandomSource;
use plank_game::world::BlockWorld;
use plank_game::world::features::FeatureRandom;
use plank_game::world::flags::{UPDATE_LIMIT, UpdateFlags};
use plank_game::world::ticks::{TickKind, TickPriority, schedule_tick};
use plank_nbt::{Compound, Tag};
use plank_ports::{LevelRandomState, PlaceLevel, PlaceOutcome};
use plank_types::text::TranslationArg;
use plank_types::{BlockPos, ChunkPos, Identifier, TextComponent, Vec3};
use plank_world::Chunk;

use crate::game::ServerState;
use crate::game::block_world::LevelBlocks;
use crate::game::commands::arguments::{
    BlockPosArgument, FeatureArgument, IdentifierArgument, ResourceKeyArgument, ResourceRef,
    TemplateMirrorArgument, TemplateRotationArgument, command_error, suggest_resources, text_arg,
};
use crate::game::commands::{
    Builder, BuilderExt, CommandOutcome, CommandRegistry, Context, Exec, command_error_key,
    command_error_key_with,
};

/// `Commands.LEVEL_GAMEMASTERS`.
const LEVEL: u8 = 2;

pub(super) fn register(registry: &mut CommandRegistry) {
    let mut node = literal("place").requires(Requirement::Level(LEVEL));
    if let Ok(id) = Identifier::minecraft("worldgen/structure") {
        node = node.then(literal("structure").then(structure_tree(registry, id)));
    }
    if let Ok(id) = Identifier::minecraft("worldgen/template_pool") {
        node = node.then(literal("jigsaw").then(jigsaw_tree(registry, id)));
    }
    node = node.then(literal("feature").then(feature_tree(registry)));
    node = node.then(literal("template").then(template_tree(registry)));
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

/// Vanilla's message for a `/place` outcome: `failed` is the command's failure key, and an
/// unloaded structure or template position is `argument.pos.unloaded`.
fn require_placed(outcome: PlaceOutcome, failed: &'static str) -> Result<(), CommandSyntaxError> {
    match outcome {
        PlaceOutcome::Placed => Ok(()),
        PlaceOutcome::NotLoaded => Err(BlockPosArgument::not_loaded()),
        PlaceOutcome::Failed => Err(command_error_key(failed, Vec::new())),
    }
}

// =============================================================================================
// feature
// =============================================================================================
fn feature_tree(registry: &mut CommandRegistry) -> Builder {
    let pos = argument("pos", BlockPosArgument).runs(registry, |context, exec| {
        let pos = super::setblock::loaded_block_pos(context, exec, "pos")?;
        place_feature(context, exec, pos)
    });
    argument("feature", FeatureArgument)
        .runs(registry, |context, exec| {
            let pos = source_pos(exec);
            place_feature(context, exec, pos)
        })
        .then(pos)
}

fn place_feature(context: &Context, exec: &mut Exec<'_>, pos: BlockPos) -> CommandOutcome {
    let id = context.argument::<ResourceRef>("feature")?.id.clone();
    if plank_data::worldgen::feature(id.as_str()).is_none() {
        return Err(no_such_element(
            id.to_string(),
            "minecraft:worldgen/feature",
        ));
    }
    let mut world = exec.state().level_blocks();
    let chunk = pos.chunk();
    for dx in -1..=1 {
        for dz in -1..=1 {
            if world
                .chunk_at(ChunkPos::new(chunk.x + dx, chunk.z + dz))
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

// =============================================================================================
// structure
// =============================================================================================

fn structure_tree(registry: &mut CommandRegistry, registry_id: Identifier) -> Builder {
    let pos = argument("pos", BlockPosArgument).runs(registry, |context, exec| {
        let pos = super::setblock::loaded_block_pos(context, exec, "pos")?;
        place_structure(context, exec, pos)
    });
    argument(
        "structure",
        ResourceKeyArgument::new(registry_id).resource_in_26_4(),
    )
    .runs(registry, |context, exec| {
        let pos = source_pos(exec);
        place_structure(context, exec, pos)
    })
    .then(pos)
}

fn place_structure(context: &Context, exec: &mut Exec<'_>, pos: BlockPos) -> CommandOutcome {
    let id = context.argument::<ResourceRef>("structure")?.id.clone();
    if plank_data::worldgen::structure(id.as_str()).is_none() {
        return Err(key_error(
            id.to_string(),
            "minecraft:worldgen/structure",
            "commands.place.structure.invalid",
        ));
    }
    let generator = Arc::clone(&exec.state().world.generator);
    let (outcome, entities) = {
        let mut level = CommandLevel::new(exec.state());
        let outcome = generator.place_structure(id.as_str(), pos, &mut level);
        let entities = std::mem::take(&mut level.entities);
        let random = level.random.clone();
        drop(level);
        exec.state().block_changes.context.random = random;
        (outcome, entities)
    };
    spawn_entities(exec.state(), entities);
    require_placed(outcome, "commands.place.structure.failed")?;
    exec.success(
        TextComponent::translatable_with(
            "commands.place.structure.success",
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

// =============================================================================================
// jigsaw
// =============================================================================================

fn jigsaw_tree(registry: &mut CommandRegistry, pool_id: Identifier) -> Builder {
    let position = argument("position", BlockPosArgument).runs(registry, |context, exec| {
        let pos = super::setblock::loaded_block_pos(context, exec, "position")?;
        place_jigsaw(context, exec, pos)
    });
    let max_depth = argument("max_depth", integer_range(1, 20))
        .runs(registry, |context, exec| {
            let pos = source_pos(exec);
            place_jigsaw(context, exec, pos)
        })
        .then(position);
    let target = argument("target", IdentifierArgument).then(max_depth);
    argument("pool", ResourceKeyArgument::new(pool_id).resource_in_26_4()).then(target)
}

fn place_jigsaw(context: &Context, exec: &mut Exec<'_>, pos: BlockPos) -> CommandOutcome {
    let pool = context.argument::<ResourceRef>("pool")?.id.clone();
    let target = context.argument::<Identifier>("target")?.clone();
    let max_depth = get_integer(context, "max_depth")?;
    if plank_data::worldgen::template_pool(pool.as_str()).is_none() {
        return Err(key_error(
            pool.to_string(),
            "minecraft:worldgen/template_pool",
            "commands.place.jigsaw.invalid",
        ));
    }
    // The origin chunk must be loaded even when the position defaulted to the source
    // (an explicit position was already loaded-checked while parsing).
    if exec.state().level_blocks().chunk_at(pos.chunk()).is_none() {
        return Err(BlockPosArgument::not_loaded());
    }
    let generator = Arc::clone(&exec.state().world.generator);
    let (outcome, entities) = {
        let mut level = CommandLevel::new(exec.state());
        let outcome =
            generator.place_jigsaw(pool.as_str(), target.as_str(), max_depth, pos, &mut level);
        let entities = std::mem::take(&mut level.entities);
        let random = level.random.clone();
        drop(level);
        exec.state().block_changes.context.random = random;
        (outcome, entities)
    };
    spawn_entities(exec.state(), entities);
    require_placed(outcome, "commands.place.jigsaw.failed")?;
    exec.success(
        TextComponent::translatable_with(
            "commands.place.jigsaw.success",
            vec![
                TranslationArg::Int(pos.x),
                TranslationArg::Int(pos.y),
                TranslationArg::Int(pos.z),
            ],
        ),
        true,
    );
    Ok(1.into())
}

// =============================================================================================
// template
// =============================================================================================

fn template_tree(registry: &mut CommandRegistry) -> Builder {
    // Every extended form carries the explicit `pos` argument (loaded-checked), exactly
    // as vanilla's registration does; only the bare `template` form defaults to the source.
    let strict = literal("strict").runs(registry, |context, exec| {
        let pos = super::setblock::loaded_block_pos(context, exec, "pos")?;
        place_template(context, exec, pos, true)
    });
    let seed = argument("seed", integer())
        .runs(registry, |context, exec| {
            let pos = super::setblock::loaded_block_pos(context, exec, "pos")?;
            place_template(context, exec, pos, false)
        })
        .then(strict);
    let integrity = argument("integrity", float_range(0.0, 1.0))
        .runs(registry, |context, exec| {
            let pos = super::setblock::loaded_block_pos(context, exec, "pos")?;
            place_template(context, exec, pos, false)
        })
        .then(seed);
    let mirror = argument("mirror", TemplateMirrorArgument)
        .runs(registry, |context, exec| {
            let pos = super::setblock::loaded_block_pos(context, exec, "pos")?;
            place_template(context, exec, pos, false)
        })
        .then(integrity);
    let rotation = argument("rotation", TemplateRotationArgument)
        .runs(registry, |context, exec| {
            let pos = super::setblock::loaded_block_pos(context, exec, "pos")?;
            place_template(context, exec, pos, false)
        })
        .then(mirror);
    let pos = argument("pos", BlockPosArgument).runs(registry, |context, exec| {
        let pos = super::setblock::loaded_block_pos(context, exec, "pos")?;
        place_template(context, exec, pos, false)
    });
    let with_pos = pos.then(rotation);
    argument("template", IdentifierArgument)
        .suggests(|_context, mut builder| {
            match super::admin_common::structure_template_names() {
                Some(ids) => suggest_resources(ids.iter().map(String::as_str), &mut builder),
                None => {
                    suggest_resources(plank_data::worldgen::structure_template_ids(), &mut builder);
                }
            }
            Ok(builder.build())
        })
        .runs(registry, |context, exec| {
            let pos = source_pos(exec);
            place_template(context, exec, pos, false)
        })
        .then(with_pos)
}

fn rotation_code(context: &Context) -> u8 {
    context.argument::<u8>("rotation").copied().unwrap_or(0)
}

/// The mirror argument as the port's code.
fn mirror_code(context: &Context) -> u8 {
    context.argument::<u8>("mirror").copied().unwrap_or(0)
}

fn place_template(
    context: &Context,
    exec: &mut Exec<'_>,
    pos: BlockPos,
    strict: bool,
) -> CommandOutcome {
    let id = context.argument::<Identifier>("template")?.clone();
    // The template manager resolves the id (the cache, the world's generated folder,
    // then the game's jar), exactly as a structure block load does.
    let Some(resolved) = crate::game::structure_blocks::command_template(exec.state(), id.as_str())
    else {
        return Err(command_error_key_with(
            "commands.place.template.invalid",
            vec![TranslationArg::Component(TextComponent::text(
                id.to_string(),
            ))],
        ));
    };
    let rotation = rotation_code(context);
    let mirror = mirror_code(context);
    let integrity = context
        .argument::<f32>("integrity")
        .map_or(1.0, |value| *value);
    let seed = context
        .argument::<i32>("seed")
        .map_or(0, |value| i64::from(*value));
    let generator = Arc::clone(&exec.state().world.generator);
    let (outcome, entities) = {
        let mut level = CommandLevel::new(exec.state());
        let outcome = match &resolved.source {
            crate::game::structure_blocks::TemplateSource::Nbt(nbt) => generator
                .place_template_nbt(
                    nbt, pos, rotation, mirror, integrity, seed, strict, &mut level,
                ),
            crate::game::structure_blocks::TemplateSource::Jar(jar_id) => generator.place_template(
                jar_id, pos, rotation, mirror, integrity, seed, strict, &mut level,
            ),
        };
        let entities = std::mem::take(&mut level.entities);
        let random = level.random.clone();
        drop(level);
        exec.state().block_changes.context.random = random;
        (outcome, entities)
    };
    spawn_entities(exec.state(), entities);
    require_placed(outcome, "commands.place.template.failed")?;
    exec.success(
        TextComponent::translatable_with(
            "commands.place.template.success",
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

/// The structure and pool getters of 26.3 (`commands.place.structure.invalid` and
/// `commands.place.jigsaw.invalid`, the id alone); 26.4's checked resources refuse an
/// unknown id while parsing, so the resource error here is only the fallback.
fn key_error(id: String, registry: &str, invalid_key: &'static str) -> CommandSyntaxError {
    if plank_data::game_data::current().at_least(plank_data::GameVersion::V26_4) {
        command_error_key(
            "argument.resource.not_found",
            vec![TextComponent::text(id), TextComponent::text(registry)],
        )
    } else {
        command_error_key(invalid_key, vec![TextComponent::text(id)])
    }
}

/// The feature's registry error (see `argument.resource_or_id`).
fn no_such_element(id: String, registry: &str) -> CommandSyntaxError {
    command_error(
        "argument.resource_or_id.no_such_element",
        vec![text_arg(id), text_arg(registry.to_owned())],
    )
}

// =============================================================================================
// The live level
// =============================================================================================

/// The live level a `/place` (and a structure block load) writes through: the loaded
/// chunks of the current level, the level random, and the entities the world-generation
/// code spawns.
pub(crate) struct CommandLevel<'a> {
    world: LevelBlocks<'a>,
    pub(crate) random: plank_game::loot::random::LegacyRandom,
    pub(crate) entities: Vec<Compound>,
    seed: i64,
    zoom_seed: i64,
    sea_level: i32,
}

impl<'a> CommandLevel<'a> {
    pub(crate) fn new(state: &'a mut ServerState) -> Self {
        let random = state.block_changes.context.random.clone();
        let zoom_seed = state.block_changes.context.environment.biome_zoom_seed;
        let sea_level = state.block_changes.context.environment.sea_level;
        let seed = state.world.level_state.seed();
        let world = state.level_blocks();
        Self {
            world,
            random,
            entities: Vec::new(),
            seed,
            zoom_seed,
            sea_level,
        }
    }
}

impl PlaceLevel for CommandLevel<'_> {
    fn chunk(&mut self, pos: ChunkPos) -> Option<Chunk> {
        self.world.chunk_at(pos).cloned()
    }

    fn set_block(&mut self, pos: BlockPos, state: u16, flags: u32) -> bool {
        self.world
            .set_block(pos, state, UpdateFlags(flags), UPDATE_LIMIT)
    }

    // Paper skips the block entity's `setChanged` when a template goes into a live level,
    // so no game event follows (a shelf posts none here).
    fn set_block_entity(&mut self, pos: BlockPos, nbt: Compound) {
        if let Some(entity) = self.world.block_entity_mut(pos) {
            entity.nbt = nbt;
        }
    }

    fn add_entity(&mut self, nbt: Compound) {
        self.entities.push(nbt);
    }

    fn schedule_block_tick(&mut self, pos: BlockPos, block: u32, delay: i32) {
        schedule_tick(
            &mut self.world,
            TickKind::Block,
            pos,
            block,
            delay,
            TickPriority::Normal,
        );
    }

    fn schedule_fluid_tick(&mut self, pos: BlockPos, fluid: u32, delay: i32) {
        schedule_tick(
            &mut self.world,
            TickKind::Fluid,
            pos,
            fluid,
            delay,
            TickPriority::Normal,
        );
    }

    fn min_y(&self) -> i32 {
        self.world.min_y()
    }

    fn height(&self) -> i32 {
        self.world.height()
    }

    fn sea_level(&self) -> i32 {
        self.sea_level
    }

    fn biome_zoom_seed(&self) -> i64 {
        self.zoom_seed
    }

    fn seed(&self) -> i64 {
        self.seed
    }

    fn next_random(&mut self) -> i64 {
        self.random.next_long()
    }

    fn level_random_state(&mut self) -> LevelRandomState {
        LevelRandomState {
            state: self.random.state(),
            float_double: self.random.float_double(),
        }
    }

    fn set_level_random_state(&mut self, state: LevelRandomState) {
        let random = plank_game::loot::random::LegacyRandom::from_state(state.state);
        self.random = if state.float_double {
            random.with_float_double()
        } else {
            random
        };
    }
}

/// Spawns the entities world generation asked for (after the level borrow ended).
pub(crate) fn spawn_entities(state: &mut ServerState, entities: Vec<Compound>) {
    for nbt in entities {
        let Some(type_name) = nbt.string("id").map(str::to_owned) else {
            continue;
        };
        let pos = entity_pos(&nbt).unwrap_or(Vec3::ZERO);
        let _spawned = state.summon_entity(&type_name, pos, Some(&nbt));
    }
}

/// The `Pos` list of an entity compound.
fn entity_pos(nbt: &Compound) -> Option<Vec3> {
    let values: Vec<f64> = nbt
        .list("Pos")?
        .iter()
        .filter_map(|tag| match tag {
            Tag::Double(value) => Some(*value),
            Tag::Float(value) => Some(f64::from(*value)),
            _ => None,
        })
        .collect();
    let [x, y, z, ..] = values.as_slice() else {
        return None;
    };
    Some(Vec3::new(*x, *y, *z))
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use plank_game::world::BlockWorld;
    use plank_game::world::features::{FeaturePlacer, FeatureRandom};

    use super::super::setblock::test_support::{args, key, server};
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

    #[test]
    fn unknown_registry_ids_fail_before_placing() {
        let mut server = server();
        server.run("place structure minecraft:nope");
        assert_eq!(server.only_key(), "commands.place.structure.invalid");
        server.run("place jigsaw minecraft:nope minecraft:empty 1");
        assert_eq!(server.only_key(), "commands.place.jigsaw.invalid");
        server.run("place template minecraft:nope");
        assert_eq!(server.only_key(), "commands.place.template.invalid");
    }

    /// 26.3 resolves the structure and pool keys in its getters
    /// (`commands.place.structure.invalid`, `commands.place.jigsaw.invalid`); 26.4's
    /// checked resources refuse an unknown id while parsing.
    #[test]
    fn unknown_structure_and_pool_errors_follow_the_version() {
        {
            let mut server = server();
            server.run("place structure minecraft:nope");
            let chats = server.chats();
            assert_eq!(key(&chats[0]), "commands.place.structure.invalid");
            assert_eq!(args(&chats[0]), ["minecraft:nope"]);
            server.run("place jigsaw minecraft:nope minecraft:empty 1");
            let chats = server.chats();
            assert_eq!(key(&chats[0]), "commands.place.jigsaw.invalid");
            assert_eq!(args(&chats[0]), ["minecraft:nope"]);
        }
        let mut server = server();
        plank_data::game_data::with_version(plank_data::GameVersion::V26_4, || {
            server.run("place structure minecraft:nope");
            let chats = server.chats();
            assert_eq!(key(&chats[0]), "argument.resource.not_found");
            assert_eq!(
                args(&chats[0]),
                ["minecraft:nope", "minecraft:worldgen/structure"]
            );
            server.run("place jigsaw minecraft:nope minecraft:empty 1");
            let chats = server.chats();
            assert_eq!(key(&chats[0]), "argument.resource.not_found");
            assert_eq!(
                args(&chats[0]),
                ["minecraft:nope", "minecraft:worldgen/template_pool"]
            );
        });
    }

    /// A one-block template file in the world's generated folder.
    fn mark_template() -> Compound {
        let ints =
            |values: [i32; 3]| Tag::List(values.iter().map(|value| Tag::Int(*value)).collect());
        Compound::new()
            .with("size", ints([1, 1, 1]))
            .with(
                "palette",
                Tag::List(vec![Tag::Compound(
                    Compound::new().with("id", "minecraft:stone"),
                )]),
            )
            .with(
                "blocks",
                Tag::List(vec![Tag::Compound(
                    Compound::new()
                        .with("pos", ints([0, 0, 0]))
                        .with("state", 0),
                )]),
            )
            .with("entities", Tag::List(Vec::new()))
            .with("DataVersion", 5023)
    }

    /// `/place template` resolves a build saved by a structure block (the world's
    /// generated folder) ahead of the jar's templates, like the template manager.
    #[test]
    fn place_template_places_a_saved_build() {
        use plank_ports::WorldStorage as _;
        let mut server = server();
        assert!(
            server
                .storage
                .save_structure_template("test:mark", &mark_template())
        );
        server.run("place template test:mark 8 -60 8");
        assert_eq!(server.only_key(), "commands.place.template.success");
        assert_eq!(
            server.block(BlockPos::new(8, -60, 8)),
            plank_data::blocks::default_state("minecraft:stone").unwrap()
        );
    }

    /// The extended forms (rotation, and the full form through `strict`) place at the
    /// explicitly given position, not at the command source.
    #[test]
    fn extended_template_forms_use_the_given_position() {
        use plank_ports::WorldStorage as _;
        let mut server = server();
        assert!(
            server
                .storage
                .save_structure_template("test:mark", &mark_template())
        );
        let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
        server.run("place template test:mark 8 -60 8 clockwise_90");
        assert_eq!(server.only_key(), "commands.place.template.success");
        assert_eq!(server.block(BlockPos::new(8, -60, 8)), stone);
        assert_ne!(server.block(BlockPos::new(0, -60, 0)), stone);

        server.run("place template test:mark 9 -60 9 clockwise_90 none 1.0 7 strict");
        assert_eq!(server.only_key(), "commands.place.template.success");
        assert_eq!(server.block(BlockPos::new(9, -60, 9)), stone);
    }

    /// A `/place jigsaw` whose position defaults to the (remote) source checks that the
    /// origin chunk is loaded before resolving the layout, like every other form.
    #[test]
    fn place_jigsaw_defaults_check_the_origin_chunk_is_loaded() {
        let mut server = server();
        server.run(
            "execute positioned 20000 -60 20000 run place jigsaw \
             minecraft:village/plains/town_centers minecraft:bottom 1",
        );
        assert_eq!(server.only_key(), "argument.pos.unloaded");
    }

    #[test]
    fn invalid_rotation_and_mirror_are_refused() {
        let mut server = server();
        server.run("place template minecraft:igloo/bottom 0 -60 0 upside_down");
        assert_eq!(server.only_key(), "argument.enum.invalid");
        server.run("place template minecraft:igloo/bottom 0 -60 0 none backwards");
        assert_eq!(server.only_key(), "argument.enum.invalid");
    }
}
