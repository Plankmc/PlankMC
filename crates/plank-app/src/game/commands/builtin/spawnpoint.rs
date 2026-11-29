//! `/spawnpoint [<targets> [<pos> [<angle>]]]` (level 2; vanilla `SetSpawnCommand`, M10 design D32,
//! D43).
//!
//! Without targets the source's player (`permissions.requires.player` otherwise); the position
//! defaults to the block containing the source's position (an explicit one must be spawnable,
//! `argument.pos.outofbounds`), the rotation to `0, 0`. Every target gets a **forced** respawn
//! point in the source's level (M12) with the wrapped yaw and the clamped pitch, without a
//! message (S9:
//! a forced point respawns at +(0.5, 0.1, 0.5) with its angles, even once its block is gone).
//! `commands.spawnpoint.success.single` (x, y, z, yaw, pitch, dimension, target) or `.multiple`
//! (…, the count) is broadcast to ops; the result is the number of targets.

use plank_brigadier::{CommandSyntaxError, Requirement, argument, literal};
use plank_game::living::respawn::{OVERWORLD, RespawnConfig};
use plank_types::text::TranslationArg;
use plank_types::{BlockPos, TextComponent};

use super::admin_common::players;
use super::gamemode::source_player;
use super::setworldspawn::{containing, spawnable_pos};
use crate::game::commands::arguments::world::PlayerView;
use crate::game::commands::arguments::{
    BlockPosArgument, Coordinates, EntityArgument, RotationArgument, wrap_degrees,
};
use crate::game::commands::{BuilderExt, CommandRegistry, CommandResult, Context, Exec};

/// `Commands.LEVEL_GAMEMASTERS`.
const LEVEL: u8 = 2;

pub(super) fn register(registry: &mut CommandRegistry) {
    let rotation = argument("rotation", RotationArgument).runs(registry, |context, exec| {
        let targets = players(context, exec, "targets")?;
        let pos = spawnable_pos(context, exec)?;
        let rotation = context
            .argument::<Coordinates>("rotation")?
            .rotation(exec.source());
        set_spawn(exec, &targets, pos, rotation)
    });
    let pos = argument("pos", BlockPosArgument)
        .runs(registry, |context, exec| {
            let targets = players(context, exec, "targets")?;
            let pos = spawnable_pos(context, exec)?;
            set_spawn(exec, &targets, pos, (0.0, 0.0))
        })
        .then(rotation);
    let targets = argument("targets", EntityArgument::players())
        .runs(registry, |context: &Context, exec| {
            let targets = players(context, exec, "targets")?;
            let pos = containing(exec);
            set_spawn(exec, &targets, pos, (0.0, 0.0))
        })
        .then(pos);
    let node = literal("spawnpoint")
        .requires(Requirement::Level(LEVEL))
        .runs(registry, |_, exec| {
            let target = source_player(exec)?;
            let pos = containing(exec);
            set_spawn(exec, &[target], pos, (0.0, 0.0))
        })
        .then(targets);
    registry.register(node);
}

/// `setSpawn(source, targets, pos, rotation)`: `rotation` is `(pitch, yaw)` as the rotation
/// argument resolves it.
#[allow(clippy::unnecessary_wraps, reason = "the command handlers' result")]
fn set_spawn(
    exec: &mut Exec<'_>,
    targets: &[PlayerView],
    pos: BlockPos,
    rotation: (f32, f32),
) -> Result<CommandResult, CommandSyntaxError> {
    let dimension = exec.source().level.name().unwrap_or(OVERWORLD);
    let (pitch, yaw) = rotation;
    let yaw = wrap_degrees(yaw);
    let pitch = pitch.clamp(-90.0, 90.0);
    let state = exec.state();
    for target in targets {
        if let Some(player) = state.players.get_mut(&target.connection) {
            player.living_mut().respawn.set_config_in(
                dimension,
                Some(RespawnConfig {
                    pos,
                    yaw,
                    pitch,
                    forced: true,
                }),
            );
        }
    }
    let mut args: Vec<TranslationArg> = vec![
        pos.x.into(),
        pos.y.into(),
        pos.z.into(),
        yaw.into(),
        pitch.into(),
        dimension.into(),
    ];
    let key = if let [only] = targets {
        args.push(only.display_name.clone().into());
        "commands.spawnpoint.success.single"
    } else {
        args.push(TranslationArg::Int(
            i32::try_from(targets.len()).unwrap_or(i32::MAX),
        ));
        "commands.spawnpoint.success.multiple"
    };
    exec.success(TextComponent::translatable_with(key, args), true);
    Ok(i32::try_from(targets.len()).unwrap_or(i32::MAX).into())
}

#[cfg(test)]
mod tests;
