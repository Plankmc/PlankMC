//! `/setworldspawn [<pos: block_pos> [<rotation: rotation>]]` (level 2; vanilla
//! `SetWorldSpawnCommand`).
//!
//! The position defaults to the block containing the source's position; an explicit one
//! must be within the spawnable bounds (`argument.pos.outofbounds`). The rotation defaults to
//! the absolute `0, 0` (`WorldCoordinates.ZERO_ROTATION`). The spawn is stored with vanilla's
//! normalized angles (`RespawnData.of`) and `commands.setworldspawn.success` is broadcast
//! with six arguments: x, y, z (`Int`), the stored yaw and pitch (`Float`), and the dimension
//! id (spikes.md (c)). The result is 1. Vanilla stores the spawn with the source's
//! dimension; Plank only knows the overworld's, so a source in another level fails
//! (`require_overworld_spawn`).

use plank_brigadier::{CommandSyntaxError, Requirement, argument, literal};
use plank_types::{BlockPos, TextComponent};

use crate::game::commands::arguments::{BlockPosArgument, Coordinates, RotationArgument};
use crate::game::commands::level_change::require_overworld_spawn;
use crate::game::commands::world_impl::StateWorld;
use crate::game::commands::{BuilderExt, CommandRegistry, CommandResult, Context, Exec};

/// `Commands.LEVEL_GAMEMASTERS`.
const LEVEL: u8 = 2;

/// The dimension of Plank's only level.
const OVERWORLD: &str = "minecraft:overworld";

pub(super) fn register(registry: &mut CommandRegistry) {
    let rotation = argument("rotation", RotationArgument).runs(registry, |context, exec| {
        let pos = spawnable_pos(context, exec)?;
        let rotation = context
            .argument::<Coordinates>("rotation")?
            .rotation(exec.source());
        set_spawn(exec, pos, rotation)
    });
    let pos = argument("pos", BlockPosArgument)
        .runs(registry, |context, exec| {
            let pos = spawnable_pos(context, exec)?;
            set_spawn(exec, pos, (0.0, 0.0))
        })
        .then(rotation);
    let node = literal("setworldspawn")
        .requires(Requirement::Level(LEVEL))
        .runs(registry, |_, exec| {
            let pos = containing(exec);
            set_spawn(exec, pos, (0.0, 0.0))
        })
        .then(pos);
    registry.register(node);
}

/// `BlockPos.containing(source.getPosition())`.
pub(crate) fn containing(exec: &Exec<'_>) -> BlockPos {
    let pos = exec.source().pos;
    // `Mth.floor` to int, saturating like Java's cast.
    #[allow(clippy::cast_possible_truncation)]
    BlockPos::new(
        pos.x.floor() as i32,
        pos.y.floor() as i32,
        pos.z.floor() as i32,
    )
}

/// `BlockPosArgument.getSpawnablePos(context, "pos")`.
pub(crate) fn spawnable_pos(
    context: &Context,
    exec: &mut Exec<'_>,
) -> Result<BlockPos, plank_brigadier::CommandSyntaxError> {
    let coordinates = *context.argument::<Coordinates>("pos")?;
    let source = exec.source().clone();
    let pos = coordinates.block_pos(&source, &StateWorld::new(exec.state()));
    if BlockPosArgument::is_in_spawnable_bounds(pos) {
        Ok(pos)
    } else {
        Err(BlockPosArgument::out_of_bounds())
    }
}

/// `setSpawn`: `rotation` is `(pitch, yaw)` as the rotation argument resolves it.
fn set_spawn(
    exec: &mut Exec<'_>,
    pos: BlockPos,
    rotation: (f32, f32),
) -> Result<CommandResult, CommandSyntaxError> {
    require_overworld_spawn(exec)?;
    let (pitch, yaw) = rotation;
    let spawn = exec.state().set_world_spawn(pos, yaw, pitch);
    exec.success(
        TextComponent::translatable_with(
            "commands.setworldspawn.success",
            vec![
                pos.x.into(),
                pos.y.into(),
                pos.z.into(),
                spawn.yaw.into(),
                spawn.pitch.into(),
                OVERWORLD.into(),
            ],
        ),
        true,
    );
    Ok(1.into())
}
