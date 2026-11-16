//! `/setworldspawn [<pos: block_pos> [<rotation: rotation>]]` (level 2; vanilla
//! `SetWorldSpawnCommand`).
//!
//! The position defaults to the block containing the source's position; an explicit one
//! must be within the spawnable bounds (`argument.pos.outofbounds`). The rotation defaults to
//! the absolute `0, 0` (`WorldCoordinates.ZERO_ROTATION`). The spawn is stored with vanilla's
//! normalized angles (`RespawnData.of`) and `commands.setworldspawn.success` is broadcast
//! with six arguments: x, y, z, the stored yaw and pitch, and the dimension id (spikes.md
//! (c)). The result is 1.
//!
//! The arguments are sent as text: Plank's `TextComponent` has no numeric translation
//! arguments yet, so x/y/z and the angles are not NBT `Int`/`Float` on the wire (same
//! rendering, different bytes).

use plank_brigadier::java::format_float;
use plank_brigadier::{Requirement, argument, literal};
use plank_types::{BlockPos, TextComponent};

use crate::game::commands::arguments::{BlockPosArgument, Coordinates, RotationArgument};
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
        Ok(set_spawn(exec, pos, rotation))
    });
    let pos = argument("pos", BlockPosArgument)
        .runs(registry, |context, exec| {
            let pos = spawnable_pos(context, exec)?;
            Ok(set_spawn(exec, pos, (0.0, 0.0)))
        })
        .then(rotation);
    let node = literal("setworldspawn")
        .requires(Requirement::Level(LEVEL))
        .runs(registry, |_, exec| {
            let pos = containing(exec);
            Ok(set_spawn(exec, pos, (0.0, 0.0)))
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
fn set_spawn(exec: &mut Exec<'_>, pos: BlockPos, rotation: (f32, f32)) -> CommandResult {
    let (pitch, yaw) = rotation;
    let spawn = exec.state().set_world_spawn(pos, yaw, pitch);
    exec.success(
        TextComponent::translatable(
            "commands.setworldspawn.success",
            vec![
                TextComponent::text(pos.x.to_string()),
                TextComponent::text(pos.y.to_string()),
                TextComponent::text(pos.z.to_string()),
                TextComponent::text(format_float(spawn.yaw)),
                TextComponent::text(format_float(spawn.pitch)),
                TextComponent::text(OVERWORLD),
            ],
        ),
        true,
    );
    1.into()
}
