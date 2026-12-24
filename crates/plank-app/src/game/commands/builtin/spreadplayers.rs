//! `/spreadplayers <center> <spreadDistance> <maxRange> [under <maxHeight>]
//! <respectTeams> <targets>` (level 2; vanilla `SpreadPlayersCommand`, Paper's patch
//! only restamps the teleport cause): the spreading search of the official command —
//! random starts in the box, neighbours push apart, unsafe spots re-roll — then every
//! target teleports to its (team's) spot at the safe height. The random draws differ
//! per run; the distances, range and heights are compared.

use plank_brigadier::arguments::{bool_arg, float_min, integer};
use plank_brigadier::{Requirement, argument, literal};
use plank_game::loot::random::{RandomSource as _, Seed128, Xoroshiro};
use plank_game::world::BlockWorld;
use plank_ports::LevelId;
use plank_types::text::TranslationArg;
use plank_types::{BlockPos, ChunkPos, TextComponent, Vec3};

use crate::game::ServerState;
use crate::game::commands::arguments::world::CommandWorld;
use crate::game::commands::arguments::{Coordinates, EntityArgument, EntitySelector, Vec2Argument};
use crate::game::commands::level_change::{
    change_entity_level, change_level, reset_target_camera, target_level, with_level,
};
use crate::game::commands::world_impl::StateWorld;
use crate::game::commands::{
    BuilderExt, CommandOutcome, CommandRegistry, Context, Exec, command_error_key_with,
};
use crate::game::entities::SelectorTarget;

/// `Commands.LEVEL_GAMEMASTERS`.
const LEVEL: u8 = 2;
/// `SpreadPlayersCommand.MAX_ITERATION_COUNT`.
const MAX_ITERATIONS: usize = 10_000;

pub(super) fn register(registry: &mut CommandRegistry) {
    let targets_plain = argument("targets", EntityArgument::entities())
        .runs(registry, |context, exec| spread(context, exec, None));
    let respect_plain = argument("respectTeams", bool_arg()).then(targets_plain);
    let under = literal("under").then(argument("maxHeight", integer()).then(
        argument("respectTeams", bool_arg()).then(
            argument("targets", EntityArgument::entities()).runs(registry, |context, exec| {
                let max_height = *context.argument::<i32>("maxHeight")?;
                spread(context, exec, Some(max_height))
            }),
        ),
    ));
    let max_range = argument("maxRange", float_min(1.0))
        .then(respect_plain)
        .then(under);
    let spread_distance = argument("spreadDistance", float_min(0.0)).then(max_range);
    let center = argument("center", Vec2Argument::vec2()).then(spread_distance);
    registry.register(
        literal("spreadplayers")
            .requires(Requirement::Level(LEVEL))
            .then(center),
    );
}

/// `EntityArgument.getEntities` over the level's players and entities.
fn targets(
    context: &Context,
    exec: &mut Exec<'_>,
) -> Result<Vec<SelectorTarget>, plank_brigadier::CommandSyntaxError> {
    let selector = context.argument::<EntitySelector>("targets")?.clone();
    let source = exec.source().clone();
    let state = exec.state();
    let entities = state.command_entities();
    selector.targets(&source, &StateWorld::new(state), &entities)
}

/// The team key of a target (`None` for the teamless: vanilla's null team, shared by
/// teamless players and non-players alike).
fn team_key(state: &ServerState, target: &SelectorTarget) -> Option<String> {
    let SelectorTarget::Player(player) = target else {
        return None;
    };
    state
        .scoreboard
        .board
        .all_teams()
        .find(|team| team.players.contains(&player.name))
        .map(|team| team.name.clone())
}

#[allow(
    clippy::too_many_lines,
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    reason = "vanilla narrows the centre to float; counts are small"
)]
/// `SpreadPlayersCommand.spreadPlayers`.
fn spread(context: &Context, exec: &mut Exec<'_>, max_height_arg: Option<i32>) -> CommandOutcome {
    let targets = targets(context, exec)?;
    let center = *context.argument::<Coordinates>("center")?;
    let source = exec.source().clone();
    let center_pos = center.position(&source, &StateWorld::new(exec.state()));
    let (center_x, center_z) = (center_pos.x, center_pos.z);
    let spread_distance = f64::from(*context.argument::<f32>("spreadDistance")?);
    let max_range = f64::from(*context.argument::<f32>("maxRange")?);
    let respect_teams = *context.argument::<bool>("respectTeams")?;
    let level = source.level;
    let (min_y, max_y) = level_bounds(level);
    let max_height = max_height_arg.unwrap_or(max_y + 1);
    if max_height < min_y {
        return Err(command_error_key_with(
            "commands.spreadplayers.failed.invalid.height",
            vec![TranslationArg::Int(max_height), TranslationArg::Int(min_y)],
        ));
    }
    // One position per team (the first member's encounter order) or per target.
    let keys: Vec<Option<String>> = if respect_teams {
        let mut seen: Vec<Option<String>> = Vec::new();
        for target in &targets {
            let key = team_key(exec.state(), target);
            if !seen.contains(&key) {
                seen.push(key);
            }
        }
        seen
    } else {
        vec![None; targets.len()]
    };
    let assignment: Vec<usize> = if respect_teams {
        targets
            .iter()
            .map(|target| {
                let key = team_key(exec.state(), target);
                keys.iter().position(|k| *k == key).unwrap_or(0)
            })
            .collect()
    } else {
        (0..targets.len()).collect()
    };

    let (min_x, min_z, max_x, max_z) = (
        center_x - max_range,
        center_z - max_range,
        center_x + max_range,
        center_z + max_range,
    );
    let seed_base = (crate::game::now_ms().cast_unsigned()
        ^ exec.state().tick_count.wrapping_mul(0x9E37_79B9_7F4A_7C15))
    .cast_signed();
    let seed = Seed128::upgrade(seed_base);
    let mut random = Xoroshiro::from_seed128(seed);
    let mut positions: Vec<SpreadPosition> = (0..keys.len())
        .map(|_| SpreadPosition::randomized(&mut random, min_x, min_z, max_x, max_z))
        .collect();

    let average = with_level(exec, level, |exec| {
        let state = exec.state();
        let storage = std::sync::Arc::clone(&state.storage);
        let generator = std::sync::Arc::clone(&state.world.generator);
        let now = state.tick_count;
        let spawn_ys: Vec<i32>;
        {
            let mut world = state.level_blocks();
            let mut ensured: Option<ChunkPos> = None;
            // Official `getBlockState`: the chunk of each column read is loaded
            // or generated on the spot, so a candidate outside the loaded area
            // reads real terrain instead of air.
            let mut read = |pos: BlockPos| -> u16 {
                let chunk = pos.chunk();
                if ensured != Some(chunk) {
                    world.ensure_chunk(chunk, &*storage, &*generator, now);
                    ensured = Some(chunk);
                }
                world.state(pos)
            };
            spread_positions(
                &mut read,
                &mut random,
                center_x,
                center_z,
                spread_distance,
                (min_x, min_z, max_x, max_z),
                max_height,
                min_y,
                &mut positions,
                respect_teams,
            )?;
            spawn_ys = positions
                .iter()
                .map(|pos| pos.spawn_y(&mut read, max_height, min_y))
                .collect();
        }
        // `setPlayerPositions`: the average closest distance to another spot.
        let mut total = 0.0f64;
        for &index in &assignment {
            let mut closest = f64::MAX;
            for (other_index, other) in positions.iter().enumerate() {
                if other_index != index {
                    closest = closest.min(positions[index].distance(other));
                }
            }
            total += closest;
        }
        for (target, &index) in targets.iter().zip(&assignment) {
            let position = &positions[index];
            let dest = Vec3::new(
                position.x.floor() + 0.5,
                f64::from(spawn_ys[index]),
                position.z.floor() + 0.5,
            );
            teleport_target(exec, target, level, dest);
        }
        Ok::<f64, plank_brigadier::CommandSyntaxError>(if targets.len() < 2 {
            0.0
        } else {
            total / targets.len() as f64
        })
    })?;

    let key = if respect_teams {
        "commands.spreadplayers.success.teams"
    } else {
        "commands.spreadplayers.success.entities"
    };
    exec.success(
        TextComponent::translatable_with(
            key,
            vec![
                TranslationArg::Int(i32::try_from(positions.len()).unwrap_or(i32::MAX)),
                TranslationArg::Float(center_x as f32),
                TranslationArg::Float(center_z as f32),
                TranslationArg::Component(TextComponent::text(format!("{average:.2}"))),
            ],
        ),
        true,
    );
    Ok(i32::try_from(positions.len()).unwrap_or(i32::MAX).into())
}

fn level_bounds(level: LevelId) -> (i32, i32) {
    let name = level.name().unwrap_or("minecraft:overworld");
    match plank_data::dimension::dimension_type(name) {
        Some(dimension) => (dimension.min_y, dimension.min_y + dimension.height - 1),
        None => (-64, 319),
    }
}

/// One spot being spread (`SpreadPlayersCommand.Position`).
#[derive(Debug, Clone, Copy)]
struct SpreadPosition {
    x: f64,
    z: f64,
}

impl SpreadPosition {
    fn randomized(random: &mut Xoroshiro, min_x: f64, min_z: f64, max_x: f64, max_z: f64) -> Self {
        Self {
            x: next_double_between(random, min_x, max_x),
            z: next_double_between(random, min_z, max_z),
        }
    }

    fn distance(&self, other: &Self) -> f64 {
        let dx = self.x - other.x;
        let dz = self.z - other.z;
        (dx * dx + dz * dz).sqrt()
    }

    fn clamp(&mut self, min_x: f64, min_z: f64, max_x: f64, max_z: f64) -> bool {
        let x_bound = crossed_bound(self.x, min_x, max_x);
        let z_bound = crossed_bound(self.z, min_z, max_z);
        self.x = x_bound.unwrap_or(self.x);
        self.z = z_bound.unwrap_or(self.z);
        x_bound.is_some() || z_bound.is_some()
    }

    /// `Position.getSpawnY`: the first solid top with two air blocks above, from above
    /// `maxHeight` down; `maxHeight + 1` when there is none. `read` is the
    /// ensuring block read (see `spread`).
    #[allow(clippy::cast_possible_truncation, reason = "a block position")]
    fn spawn_y(&self, read: &mut dyn FnMut(BlockPos) -> u16, max_height: i32, min_y: i32) -> i32 {
        let (x, z) = (self.x.floor() as i32, self.z.floor() as i32);
        let above_limit = max_height + 1;
        // Read downwards: the two cells at the top, then one per step to the minimum.
        let heights = [above_limit, max_height]
            .into_iter()
            .chain((min_y..max_height).rev());
        let mut air_above: u32 = 0;
        for y in heights {
            if is_air(read(BlockPos::new(x, y, z))) {
                air_above += 1;
            } else if air_above >= 2 {
                return y + 1;
            } else {
                air_above = 0;
            }
        }
        above_limit
    }

    /// `Position.isSafe`: the spawn block can be teleported onto (and is not liquid).
    #[allow(clippy::cast_possible_truncation, reason = "a block position")]
    fn is_safe(&self, read: &mut dyn FnMut(BlockPos) -> u16, max_height: i32, min_y: i32) -> bool {
        let y = self.spawn_y(read, max_height, min_y) - 1;
        if y >= max_height {
            return false;
        }
        let pos = BlockPos::new(self.x.floor() as i32, y, self.z.floor() as i32);
        let state = read(pos);
        // Vanilla's `!state.liquid()`: the LiquidBlock flag, only water and lava
        // themselves (a waterlogged slab's fluid does not count).
        !is_liquid_block(state) && can_teleport_to(state)
    }
}

/// The bound `value` lies beyond, if any. The lower one is tested first, so it wins when
/// the two cross.
fn crossed_bound(value: f64, min: f64, max: f64) -> Option<f64> {
    if value < min {
        Some(min)
    } else if value > max {
        Some(max)
    } else {
        None
    }
}

fn is_air(state: u16) -> bool {
    plank_data::blocks::is_air(state)
}

/// `BlockBehaviour.Properties.liquid` (`BlockState.liquid()`): only the water and
/// lava blocks themselves carry it.
fn is_liquid_block(state: u16) -> bool {
    plank_data::blocks::block_of_state(state)
        .is_some_and(|block| matches!(block.name, "minecraft:water" | "minecraft:lava"))
}

/// `BlockTags.ENTITIES_CAN_TELEPORT_TO` membership of the state (the fluid check is `has_fluid`).
fn can_teleport_to(state: u16) -> bool {
    let Some(block) = plank_data::blocks::block_index(state) else {
        return false;
    };
    plank_data::tags::registry_tag("minecraft:block", "minecraft:entities_can_teleport_to")
        .is_some_and(|tag| tag.contains(u32::try_from(block).unwrap_or(u32::MAX)))
}

/// `Mth.nextDouble(random, min, max)`.
fn next_double_between(random: &mut Xoroshiro, min: f64, max: f64) -> f64 {
    min + random.next_double() * (max - min)
}

/// `SpreadPlayersCommand.spreadPositions` (the 10000-iteration search).
#[allow(clippy::too_many_arguments)]
#[allow(
    clippy::float_cmp,
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    reason = "the f64::MAX sentinel of vanilla's minDistance; the centre narrows to float in messages"
)]
fn spread_positions(
    read: &mut dyn FnMut(BlockPos) -> u16,
    random: &mut Xoroshiro,
    center_x: f64,
    center_z: f64,
    spread_distance: f64,
    bounds: (f64, f64, f64, f64),
    max_height: i32,
    min_y: i32,
    positions: &mut [SpreadPosition],
    respect_teams: bool,
) -> Result<(), plank_brigadier::CommandSyntaxError> {
    let (min_x, min_z, max_x, max_z) = bounds;
    let reroll =
        |random: &mut Xoroshiro| SpreadPosition::randomized(random, min_x, min_z, max_x, max_z);
    let mut unsettled = true;
    let mut closest = f64::MAX;
    let mut passes = 0usize;
    while passes < MAX_ITERATIONS && unsettled {
        unsettled = false;
        closest = f64::MAX;
        // Spots move in place: later ones see the earlier moves of the same pass.
        for index in 0..positions.len() {
            if let Some((mean_x, mean_z)) =
                crowding(positions, index, spread_distance, &mut closest)
            {
                let length = (mean_x * mean_x + mean_z * mean_z).sqrt();
                let spot = &mut positions[index];
                if length > 0.0 {
                    spot.x -= mean_x / length;
                    spot.z -= mean_z / length;
                } else {
                    *spot = reroll(random);
                }
                unsettled = true;
            }
            if positions[index].clamp(min_x, min_z, max_x, max_z) {
                unsettled = true;
            }
        }
        // The ground is only looked at once nothing crowds or leaves the box.
        if !unsettled {
            for spot in positions.iter_mut() {
                if !spot.is_safe(read, max_height, min_y) {
                    *spot = reroll(random);
                    unsettled = true;
                }
            }
        }
        passes += 1;
    }
    // Reaching the cap fails, even when the last pass settled.
    if passes < MAX_ITERATIONS {
        return Ok(());
    }
    let key = if respect_teams {
        "commands.spreadplayers.failed.teams"
    } else {
        "commands.spreadplayers.failed.entities"
    };
    // Still `f64::MAX` when there was no other spot to measure.
    if closest == f64::MAX {
        closest = 0.0;
    }
    Err(command_error_key_with(
        key,
        vec![
            TranslationArg::Int(i32::try_from(positions.len()).unwrap_or(i32::MAX)),
            TranslationArg::Float(center_x as f32),
            TranslationArg::Float(center_z as f32),
            TranslationArg::Component(TextComponent::text(format!("{closest:.2}"))),
        ],
    ))
}

/// The mean offset from spot `index` to the spots nearer than `spread_distance`, if there
/// are any; `closest` takes the distance to every other spot.
#[allow(clippy::cast_precision_loss, reason = "a count of spots")]
fn crowding(
    positions: &[SpreadPosition],
    index: usize,
    spread_distance: f64,
    closest: &mut f64,
) -> Option<(f64, f64)> {
    let spot = positions[index];
    let mut near = 0usize;
    // Sums in spot order, divided once at the end.
    let (mut sum_x, mut sum_z) = (0.0f64, 0.0f64);
    for (other_index, other) in positions.iter().enumerate() {
        if other_index == index {
            continue;
        }
        let distance = spot.distance(other);
        *closest = closest.min(distance);
        if distance < spread_distance {
            near += 1;
            sum_x += other.x - spot.x;
            sum_z += other.z - spot.z;
        }
    }
    if near == 0 {
        return None;
    }
    Some((sum_x / near as f64, sum_z / near as f64))
}

/// Teleports one target to its spread spot in the source level.
fn teleport_target(exec: &mut Exec<'_>, target: &SelectorTarget, level: LevelId, dest: Vec3) {
    reset_target_camera(exec, target);
    match target {
        SelectorTarget::Player(player) => {
            let _ = change_level(
                exec,
                player.connection,
                level,
                dest,
                (player.rot.1, player.rot.0),
                0,
            );
        }
        SelectorTarget::Entity(entity) => {
            let angles = (entity.rot.1, entity.rot.0);
            if target_level(target) == level {
                // Official `Entity.teleport` picks `teleportSameDimension`: no copy.
                with_level(exec, level, |exec| {
                    exec.state()
                        .teleport_store_entity(entity.id, dest, 0, angles);
                });
            } else {
                let _ = change_entity_level(
                    exec,
                    target_level(target),
                    entity.id,
                    level,
                    dest,
                    angles,
                    0,
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::kill::tests::two;
    use super::super::setblock::test_support::{args, key, server};

    fn cows(server: &mut super::super::setblock::test_support::Server) -> Vec<(f64, f64, f64)> {
        server
            .state
            .command_entities()
            .into_iter()
            .filter(|e| e.type_id.to_string() == "minecraft:cow")
            .map(|e| (e.pos.x, e.pos.y, e.pos.z))
            .collect()
    }

    fn floor(server: &mut super::super::setblock::test_support::Server) {
        server.run("fill -8 -61 -8 8 -61 8 minecraft:stone");
        server.chats();
    }

    /// Entities spread over a floor, at least the spread distance apart.
    #[test]
    fn spreads_entities() {
        for version in [
            plank_data::GameVersion::V26_3,
            plank_data::GameVersion::V26_4,
        ] {
            plank_data::game_data::with_version(version, || {
                let mut server = server();
                floor(&mut server);
                server.run("summon minecraft:cow 0 -60 0");
                server.run("summon minecraft:cow 1 -60 1");
                server.chats();
                server.run("spreadplayers 0 0 1 10 false @e[type=minecraft:cow]");
                let chats = server.chats();
                assert_eq!(
                    key(&chats[0]),
                    "commands.spreadplayers.success.entities",
                    "{version}: {chats:?}"
                );
                assert_eq!(args(&chats[0])[0], "2", "{version}");
                let spots = cows(&mut server);
                assert_eq!(spots.len(), 2, "{version}");
                for (x, y, z) in &spots {
                    assert_eq!(*y, -60.0, "{version}: {x} {y} {z}");
                    // The official teleport is `floor(position) + 0.5`, so a spot clamped
                    // to the range's edge reaches maxRange + 0.5.
                    assert!(x.abs() <= 10.5 && z.abs() <= 10.5, "{version}: {x} {z}");
                }
                let dx = spots[0].0 - spots[1].0;
                let dz = spots[0].2 - spots[1].2;
                assert!(
                    (dx * dx + dz * dz).sqrt() >= 0.99,
                    "{version}: spots {spots:?}"
                );
            });
        }
    }

    /// A target in the source level is a same-level teleport (official `Entity.teleport`
    /// picks `teleportSameDimension`): the entity keeps its id and its leash.
    #[test]
    fn same_level_keeps_the_entity_and_its_leash() {
        use plank_game::entity::EntityKind;
        use plank_game::entity::leash::LeashData;

        let mut server = server();
        floor(&mut server);
        // A loaded holder, so a dimension change would drop the lead.
        server.run("summon minecraft:armor_stand 2 -60 2 {UUID:[I;1,2,3,4]}");
        server.run("summon minecraft:cow 0 -60 0 {leash:{UUID:[I;1,2,3,4]}}");
        server.chats();
        let cow = |server: &mut super::super::setblock::test_support::Server| {
            server
                .state
                .block_changes
                .context
                .entities
                .iter()
                .find(|e| {
                    plank_game::entity::types::type_name(e.base.type_id) == Some("minecraft:cow")
                })
                .map(|e| {
                    let leash = match &e.kind {
                        EntityKind::Mob(mob) => mob.mob.leash.as_ref().and_then(LeashData::holder),
                        _ => None,
                    };
                    (e.id(), leash)
                })
                .unwrap()
        };
        let (id, leash) = cow(&mut server);
        assert!(leash.is_some(), "the cow starts leashed");
        server.run("spreadplayers 0 0 1 10 false @e[type=minecraft:cow]");
        let (new_id, new_leash) = cow(&mut server);
        assert_eq!(new_id, id, "the same entity moved");
        assert_eq!(new_leash, leash, "the leash stays");
    }

    /// Teams move together: one position per team.
    #[test]
    fn teams_stay_together() {
        let (mut server, _bravo) = two();
        floor(&mut server);
        server.run("team add red");
        server.run("team join red @a");
        server.chats();
        server.run("spreadplayers 0 0 2 20 true @a");
        let chats = server.chats();
        assert_eq!(key(&chats[0]), "commands.spreadplayers.success.teams");
        assert_eq!(args(&chats[0])[0], "1");
        let alex = server.state.players[&1].pos();
        let bravo = server.state.players[&2].pos();
        assert_eq!(
            (alex.x, alex.y, alex.z),
            (bravo.x, bravo.y, bravo.z),
            "the team shares one spot"
        );
        // Without teams the same players count individually.
        server.run("spreadplayers 0 0 2 20 false @a");
        let chats = server.chats();
        assert_eq!(key(&chats[0]), "commands.spreadplayers.success.entities");
        assert_eq!(args(&chats[0])[0], "2");
    }

    /// An impossible spread distance fails after the iteration cap.
    #[test]
    fn too_close_fails() {
        let mut server = server();
        floor(&mut server);
        server.run("summon minecraft:cow 0 -60 0");
        server.run("summon minecraft:cow 1 -60 1");
        server.chats();
        server.run("spreadplayers 0 0 1000 5 false @e[type=minecraft:cow]");
        let chats = server.chats();
        assert_eq!(key(&chats[0]), "commands.spreadplayers.failed.entities");
        assert_eq!(args(&chats[0])[0], "2");
    }

    /// With no safe ground anywhere, every spot re-rolls until the cap.
    #[test]
    fn no_ground_fails() {
        let mut server = server();
        server.run("summon minecraft:cow 0 -60 0");
        server.chats();
        server.run("spreadplayers 0 0 1 10 false @e[type=minecraft:cow]");
        assert_eq!(server.only_key(), "commands.spreadplayers.failed.entities");
    }

    /// A waterlogged slab is a safe spot: `liquid()` is only the water and lava blocks
    /// themselves, not every state with a fluid.
    #[test]
    fn waterlogged_floor_is_safe() {
        let mut server = server();
        server.run("fill -8 -61 -8 8 -61 8 minecraft:oak_slab[waterlogged=true]");
        server.run("summon minecraft:cow 0 -60 0");
        server.chats();
        server.run("spreadplayers 0 0 1 10 false @e[type=minecraft:cow]");
        let chats = server.chats();
        assert_eq!(
            key(&chats[0]),
            "commands.spreadplayers.success.entities",
            "{chats:?}"
        );
        assert_eq!(cows(&mut server)[0].1, -60.0);
    }

    /// The height guard and the `under` form.
    #[test]
    fn heights() {
        let mut server = server();
        floor(&mut server);
        server.run("summon minecraft:cow 0 -60 0");
        server.chats();
        server.run("spreadplayers 0 0 1 10 under -100 false @e[type=minecraft:cow]");
        let chats = server.chats();
        assert_eq!(
            key(&chats[0]),
            "commands.spreadplayers.failed.invalid.height"
        );
        assert_eq!(args(&chats[0]), ["-100", "-64"]);
        server.run("spreadplayers 0 0 1 10 under -60 false @e[type=minecraft:cow]");
        let chats = server.chats();
        assert_eq!(key(&chats[0]), "commands.spreadplayers.success.entities");
        assert_eq!(cows(&mut server)[0].1, -60.0);
    }

    /// A generator whose chunks are stone up to y=-61 (spawn height -60), for the
    /// unloaded-chunk test: the harness generator makes empty (all-air) chunks.
    struct GroundGenerator;

    impl plank_ports::ChunkGenerator for GroundGenerator {
        fn generate(
            &self,
            pos: plank_types::ChunkPos,
            dimension: &'static plank_data::dimension::DimensionType,
        ) -> plank_world::Chunk {
            let mut chunk = plank_world::Chunk::empty(pos, dimension, 0);
            let stone = plank_data::blocks::default_state("minecraft:stone").unwrap_or(0);
            for x in 0..16 {
                for z in 0..16 {
                    for y in dimension.min_y..=-61 {
                        let _ = chunk.set_block_state(x, y, z, stone);
                    }
                }
            }
            chunk
        }

        fn spawn_height(&self, _dimension: &'static plank_data::dimension::DimensionType) -> i32 {
            -60
        }
    }

    /// A candidate chunk already on its way (a player's load is in flight) is
    /// waited for, not re-rolled: the official read blocks until its chunk is
    /// there, so the spread finds the ground instead of failing after the cap.
    #[test]
    fn waits_for_a_candidate_chunk_in_flight() {
        let mut server = server();
        server.state.world.generator = std::sync::Arc::new(GroundGenerator);
        server.run("summon minecraft:cow 0 -60 0");
        server.chats();
        let pos = plank_types::ChunkPos::new(6, 6);
        server.state.world.chunks.add_player(2, pos, 0);
        {
            let storage = std::sync::Arc::clone(&server.state.storage);
            let generator = std::sync::Arc::clone(&server.state.world.generator);
            let ctx = crate::game::chunks::ChunkCtx {
                storage: &*storage,
                generator: &*generator,
                game_time: 0,
                entities: None,
            };
            server.state.world.chunks.tick(0, &ctx);
        }
        assert!(
            matches!(
                server.state.world.chunks.state(pos),
                Some(crate::game::chunks::HolderState::Loading { .. })
            ),
            "{:?}",
            server.state.world.chunks.state(pos)
        );
        server.run("spreadplayers 100 100 1 1 false @e[type=minecraft:cow]");
        let chats = server.chats();
        assert_eq!(
            key(&chats[0]),
            "commands.spreadplayers.success.entities",
            "{chats:?}"
        );
    }

    /// Candidates outside the loaded chunks are loaded or generated to read their
    /// top block (official `getBlockState`): a wide spread succeeds out in the
    /// ungenerated terrain and leaves the landing chunk loaded.
    #[test]
    #[allow(clippy::cast_possible_truncation, reason = "test coordinates")]
    fn spreads_into_unloaded_chunks() {
        let mut server = server();
        server.state.world.generator = std::sync::Arc::new(GroundGenerator);
        server.run("summon minecraft:cow 0 -60 0");
        server.chats();
        server.run("spreadplayers 0 0 1 500 false @e[type=minecraft:cow]");
        let chats = server.chats();
        assert_eq!(
            key(&chats[0]),
            "commands.spreadplayers.success.entities",
            "{chats:?}"
        );
        let spots = cows(&mut server);
        assert_eq!(spots.len(), 1, "{spots:?}");
        let (x, y, z) = spots[0];
        assert_eq!(y, -60.0, "standing on the generated ground: {spots:?}");
        // The official teleport is `floor(position) + 0.5`, so a spot clamped to the
        // range's edge reaches maxRange + 0.5, and the landing column is the floor
        // column (a truncating cast differs at negative chunk borders).
        assert!(x.abs() <= 500.5 && z.abs() <= 500.5, "{spots:?}");
        let land_chunk =
            plank_types::BlockPos::new(x.floor() as i32, y.floor() as i32, z.floor() as i32)
                .chunk();
        assert!(
            server.state.world.chunks.get(land_chunk).is_some(),
            "the landing chunk at {land_chunk} was generated and kept"
        );
    }

    /// Where both bounds are crossed, the lower one wins; either axis alone reports a change.
    #[test]
    fn clamp_prefers_the_lower_bound_and_reports_either_axis() {
        let clamped = |x: f64, z: f64, bounds: (f64, f64, f64, f64)| {
            let mut position = super::SpreadPosition { x, z };
            let changed = position.clamp(bounds.0, bounds.1, bounds.2, bounds.3);
            (position.x, position.z, changed)
        };
        let overlapping = (2.0, 3.0, -2.0, -3.0);
        assert_eq!(clamped(0.0, 0.0, overlapping), (2.0, 3.0, true));
        assert_eq!(clamped(5.0, 5.0, overlapping), (-2.0, -3.0, true));
        let plain = (-1.0, -1.0, 1.0, 1.0);
        assert_eq!(clamped(0.0, 0.0, plain), (0.0, 0.0, false));
        assert_eq!(clamped(-1.0, 1.0, plain), (-1.0, 1.0, false));
        assert_eq!(clamped(-4.0, 0.0, plain), (-1.0, 0.0, true));
        assert_eq!(clamped(0.0, 4.0, plain), (0.0, 1.0, true));
        assert_eq!(clamped(4.0, -4.0, plain), (1.0, -1.0, true));
    }

    /// The cells are read downwards, one per step, never below the minimum height; the answer
    /// is the cell above the first solid one that has two air cells over it.
    #[test]
    fn spawn_height_reads_downwards() {
        let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
        let scan = |solid: &[i32], max_height: i32, min_y: i32| {
            let mut reads = Vec::new();
            let mut read = |pos: plank_types::BlockPos| {
                assert_eq!((pos.x, pos.z), (-3, 2));
                reads.push(pos.y);
                if solid.contains(&pos.y) { stone } else { 0 }
            };
            let position = super::SpreadPosition { x: -2.5, z: 2.5 };
            let y = position.spawn_y(&mut read, max_height, min_y);
            (y, reads)
        };
        assert_eq!(scan(&[0], 4, -4), (1, vec![5, 4, 3, 2, 1, 0]));
        // A solid cell without two air cells above it does not count.
        assert_eq!(scan(&[4, 2, 0], 4, -4).0, 5);
        assert_eq!(scan(&[4, 1], 4, -4).0, 2);
        assert_eq!(scan(&[-4], 0, -4), (-3, vec![1, 0, -1, -2, -3, -4]));
        assert_eq!(scan(&[], 0, -2), (1, vec![1, 0, -1, -2]));
        // Too low to step down at all: the two starting cells only.
        assert_eq!(scan(&[], -4, -4), (-3, vec![-3, -4]));
    }

    /// The search itself, from a fixed seed: where the spots end and how many draws it took.
    #[test]
    fn spread_search_keeps_its_arithmetic_and_draws() {
        use plank_game::loot::random::{RandomSource as _, Seed128, Xoroshiro};

        plank_mojang::testing::install_registries().expect("official server jar");

        let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
        let water = plank_data::blocks::default_state("minecraft:water").unwrap();
        let mut random = Xoroshiro::from_seed128(Seed128::upgrade(12345));
        let mut read = |pos: plank_types::BlockPos| match pos.y {
            0 if pos.x < 0 => water,
            0 => stone,
            _ => 0,
        };
        let mut positions: Vec<super::SpreadPosition> = [
            (1.0, 1.0),
            (1.0, 1.0),
            (1.5, 1.2),
            (3.0, 3.0),
            (-4.0, 2.0),
            (5.0, -5.0),
        ]
        .map(|(x, z)| super::SpreadPosition { x, z })
        .to_vec();
        super::spread_positions(
            &mut read,
            &mut random,
            0.0,
            0.0,
            2.5,
            (-5.0, -5.0, 5.0, 5.0),
            4,
            -4,
            &mut positions,
            false,
        )
        .unwrap();
        let spots: Vec<(f64, f64)> = positions.iter().map(|p| (p.x, p.z)).collect();
        let expected = vec![
            (0.387_026_964_522_493_9, -4.054_616_774_549_033),
            (2.494_771_409_259_066_7, 2.195_593_498_444_595),
            (4.334_370_887_778_693, -0.206_519_509_254_429_02),
            (4.090_656_117_552_149, 4.676_413_824_142_584),
            (1.240_152_775_588_928, -0.719_032_557_386_166_2),
            (5.0, -5.0),
        ];
        assert_eq!(
            (spots, random.next_long()),
            (expected, 6_849_793_655_635_597_528)
        );
    }

    /// The failure after the iteration cap names the targets or teams, the centre and the
    /// closest distance of the last pass (0 when there was no other spot).
    #[test]
    fn spread_search_failure_reports_the_closest_distance() {
        use plank_game::loot::random::{RandomSource as _, Seed128, Xoroshiro};
        use plank_types::TextComponent;
        use plank_types::text::TranslationArg;

        plank_mojang::testing::install_registries().expect("official server jar");
        let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
        let fail = |count: usize, max_x: f64, respect_teams: bool| {
            let mut random = Xoroshiro::from_seed128(Seed128::upgrade(7));
            let mut read = |pos: plank_types::BlockPos| if pos.y == 0 { stone } else { 0 };
            let mut positions = vec![super::SpreadPosition { x: 0.0, z: 0.0 }; count];
            let error = super::spread_positions(
                &mut read,
                &mut random,
                1.5,
                -2.0,
                100.0,
                (0.0, 0.0, max_x, 0.0),
                if count == 1 { -4 } else { 4 },
                -4,
                &mut positions,
                respect_teams,
            )
            .unwrap_err();
            (format!("{:?}", error.raw_message()), random.next_long())
        };
        let expected = |key: &'static str, count: i32, closest: &str| {
            let error = crate::game::commands::command_error_key_with(
                key,
                vec![
                    TranslationArg::Int(count),
                    TranslationArg::Float(1.5),
                    TranslationArg::Float(-2.0),
                    TranslationArg::Component(TextComponent::text(closest.to_owned())),
                ],
            );
            format!("{:?}", error.raw_message())
        };
        let entities = "commands.spreadplayers.failed.entities";
        let teams = "commands.spreadplayers.failed.teams";
        // The third case is one spot that never finds ground: no other spot to measure.
        assert_eq!(
            (fail(2, 0.0, false), fail(2, 1.0, false), fail(1, 0.0, true)),
            (
                (expected(entities, 2, "0.00"), -614_075_058_195_126_945),
                (expected(entities, 2, "1.00"), 4_190_106_153_678_085_083),
                (expected(teams, 1, "0.00"), 96_084_619_320_421_466),
            )
        );
    }
}
