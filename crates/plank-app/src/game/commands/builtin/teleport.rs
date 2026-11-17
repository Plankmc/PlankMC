//! `/teleport` and its redirect `/tp` (level 2; vanilla `TeleportCommand`).
//!
//! Forms: `<location>` and `<destination>` move the source's entity
//! (`permissions.requires.entity` otherwise); `<targets> <location> [<rotation> | facing
//! (<facingLocation> | entity <facingEntity> [<facingAnchor>])]` and `<targets>
//! <destination>` move every target.
//!
//! Each target is teleported like vanilla's `performTeleport`: a destination outside the
//! spawnable bounds fails with `commands.teleport.invalidPosition`; relative coordinates and
//! angles become relative `player_position` flags (the value sent is the offset from the
//! target's own position or angle; the velocity of relative axes is kept); without a rotation
//! the angles stay (relative 0); the angles are wrapped to ±180. The player is placed at once
//! and the move awaits the client's confirmation like any teleport. `facing` then turns the
//! player (`player_look_at`, from the source's anchor). Entity tracking and the locator bar see
//! the new position.
//!
//! Feedback, broadcast to ops, through vanilla's response tracker:
//! `commands.teleport.success.location.single` (display name, x, y, z as `%f` strings) or
//! `.multiple` (count, x, y, z); `commands.teleport.success.entity.single` (display name,
//! destination display name) or `.multiple` (count, destination display name). The result
//! is the number of targets.

use plank_brigadier::{CommandSyntaxError, Requirement, argument, literal};
use plank_ports::ConnectionId;
use plank_protocol::packets::play::{LookAtEntity, PlayerLookAt, relative};
use plank_protocol::types::VarInt;
use plank_types::text::TranslationArg;
use plank_types::{BlockPos, TextComponent, Vec3};

use crate::game::ServerState;
use crate::game::commands::arguments::world::{CommandWorld, PLAYER_EYE_HEIGHT, PlayerView};
use crate::game::commands::arguments::{
    BlockPosArgument, Coordinates, EntityAnchorArgument, EntityArgument, EntitySelector,
    RotationArgument, Vec3Argument, wrap_degrees,
};
use crate::game::commands::world_impl::StateWorld;
use crate::game::commands::{
    Anchor, BuilderExt, CommandOutcome, CommandRegistry, Context, Exec, command_error_key,
};
use crate::game::tick_rate::java_fixed;
use crate::game::tracking::PacketInput;

/// `Commands.LEVEL_GAMEMASTERS`.
const LEVEL: u8 = 2;

/// What `facing` turns the targets towards (vanilla's `LookAt`).
#[derive(Debug, Clone, Copy)]
enum LookAt {
    /// An entity's feet or eyes, kept in view by the client.
    Entity {
        connection: ConnectionId,
        anchor: Anchor,
    },
    /// A position.
    Position(Vec3),
}

pub(super) fn register(registry: &mut CommandRegistry) {
    let location = argument("location", Vec3Argument::vec3()).runs(registry, |context, exec| {
        let entity = source_entity(exec)?;
        to_pos(context, exec, &[entity], false, None)
    });
    let destination =
        argument("destination", EntityArgument::entity()).runs(registry, |context, exec| {
            let entity = source_entity(exec)?;
            to_entity(context, exec, &[entity])
        });

    let facing_anchor =
        argument("facingAnchor", EntityAnchorArgument).runs(registry, |context, exec| {
            let anchor = *context.argument::<Anchor>("facingAnchor")?;
            facing_entity(context, exec, anchor)
        });
    let facing_entity_node = argument("facingEntity", EntityArgument::entity())
        .runs(registry, |context, exec| {
            facing_entity(context, exec, Anchor::Feet)
        })
        .then(facing_anchor);
    let facing_location =
        argument("facingLocation", Vec3Argument::vec3()).runs(registry, |context, exec| {
            let coordinates = *context.argument::<Coordinates>("facingLocation")?;
            let source = exec.source().clone();
            let pos = coordinates.position(&source, &StateWorld::new(exec.state()));
            let targets = entities(context, exec, "targets")?;
            to_pos(context, exec, &targets, false, Some(LookAt::Position(pos)))
        });
    let facing = literal("facing")
        .then(literal("entity").then(facing_entity_node))
        .then(facing_location);
    let rotation = argument("rotation", RotationArgument).runs(registry, |context, exec| {
        let targets = entities(context, exec, "targets")?;
        to_pos(context, exec, &targets, true, None)
    });
    let targets_location = argument("location", Vec3Argument::vec3())
        .runs(registry, |context, exec| {
            let targets = entities(context, exec, "targets")?;
            to_pos(context, exec, &targets, false, None)
        })
        .then(rotation)
        .then(facing);
    let targets_destination =
        argument("destination", EntityArgument::entity()).runs(registry, |context, exec| {
            let targets = entities(context, exec, "targets")?;
            to_entity(context, exec, &targets)
        });
    let targets = argument("targets", EntityArgument::entities())
        .then(targets_location)
        .then(targets_destination);

    let node = literal("teleport")
        .requires(Requirement::Level(LEVEL))
        .then(location)
        .then(destination)
        .then(targets);
    let teleport = registry.register(node);
    registry.register(
        literal("tp")
            .requires(Requirement::Level(LEVEL))
            .redirect(teleport),
    );
}

/// The source's entity (`getEntityOrException`).
fn source_entity(exec: &mut Exec<'_>) -> Result<PlayerView, CommandSyntaxError> {
    let entity = exec.source().entity;
    entity
        .and_then(|connection| StateWorld::new(exec.state()).player(connection))
        .ok_or_else(|| command_error_key("permissions.requires.entity", vec![]))
}

/// `EntityArgument.getEntities(context, name)`.
fn entities(
    context: &Context,
    exec: &mut Exec<'_>,
    name: &str,
) -> Result<Vec<PlayerView>, CommandSyntaxError> {
    let selector = context.argument::<EntitySelector>(name)?.clone();
    let source = exec.source().clone();
    selector.entities(&source, &StateWorld::new(exec.state()))
}

/// `EntityArgument.getEntity(context, name)`.
fn entity(
    context: &Context,
    exec: &mut Exec<'_>,
    name: &str,
) -> Result<PlayerView, CommandSyntaxError> {
    let selector = context.argument::<EntitySelector>(name)?.clone();
    let source = exec.source().clone();
    selector.entity(&source, &StateWorld::new(exec.state()))
}

fn facing_entity(context: &Context, exec: &mut Exec<'_>, anchor: Anchor) -> CommandOutcome {
    let facing = entity(context, exec, "facingEntity")?;
    let targets = entities(context, exec, "targets")?;
    let look_at = LookAt::Entity {
        connection: facing.connection,
        anchor,
    };
    to_pos(context, exec, &targets, false, Some(look_at))
}

/// `teleportToEntity`: every target to the destination's position and angles (absolute).
fn to_entity(context: &Context, exec: &mut Exec<'_>, targets: &[PlayerView]) -> CommandOutcome {
    let destination = entity(context, exec, "destination")?;
    let (pitch, yaw) = destination.rot;
    for target in targets {
        perform(exec, target, destination.pos, 0, (yaw, pitch), None)?;
    }
    let count = i32::try_from(targets.len()).unwrap_or(i32::MAX);
    let message = match targets {
        [only] => TextComponent::translatable(
            "commands.teleport.success.entity.single",
            vec![only.display_name.clone(), destination.display_name.clone()],
        ),
        _ => TextComponent::translatable_with(
            "commands.teleport.success.entity.multiple",
            vec![count.into(), destination.display_name.clone().into()],
        ),
    };
    exec.success(message, true);
    Ok(count.into())
}

/// `teleportToPos`: the `location` argument resolved once against the source, the angles
/// from the `rotation` argument when `with_rotation`, else kept.
fn to_pos(
    context: &Context,
    exec: &mut Exec<'_>,
    targets: &[PlayerView],
    with_rotation: bool,
    look_at: Option<LookAt>,
) -> CommandOutcome {
    let destination = *context.argument::<Coordinates>("location")?;
    let source = exec.source().clone();
    let pos = destination.position(&source, &StateWorld::new(exec.state()));
    let rotation = if with_rotation {
        Some(*context.argument::<Coordinates>("rotation")?)
    } else {
        None
    };
    // `getRelatives`: relative coordinates keep that axis' velocity and become relative
    // flags (the level is always the same); without a rotation both angles are relative.
    let mut relatives = 0;
    for (is_relative, delta, axis) in [
        (destination.is_x_relative(), relative::DELTA_X, relative::X),
        (destination.is_y_relative(), relative::DELTA_Y, relative::Y),
        (destination.is_z_relative(), relative::DELTA_Z, relative::Z),
    ] {
        if is_relative {
            relatives |= delta | axis;
        }
    }
    match rotation {
        None => relatives |= relative::X_ROT | relative::Y_ROT,
        Some(rotation) => {
            if rotation.is_y_relative() {
                relatives |= relative::Y_ROT;
            }
            if rotation.is_x_relative() {
                relatives |= relative::X_ROT;
            }
        }
    }
    let angles = rotation.map(|rotation| rotation.rotation(&source));
    for target in targets {
        let (pitch, yaw) = angles.unwrap_or(target.rot);
        perform(exec, target, pos, relatives, (yaw, pitch), look_at)?;
    }
    let coordinate = |value: f64| TranslationArg::from(java_fixed(value, 6));
    let count = i32::try_from(targets.len()).unwrap_or(i32::MAX);
    let message = match targets {
        [only] => TextComponent::translatable_with(
            "commands.teleport.success.location.single",
            vec![
                only.display_name.clone().into(),
                coordinate(pos.x),
                coordinate(pos.y),
                coordinate(pos.z),
            ],
        ),
        _ => TextComponent::translatable_with(
            "commands.teleport.success.location.multiple",
            vec![
                count.into(),
                coordinate(pos.x),
                coordinate(pos.y),
                coordinate(pos.z),
            ],
        ),
    };
    exec.success(message, true);
    Ok(count.into())
}

/// `performTeleport` for one player; `angles` is `(yaw, pitch)`, each absolute or, when its
/// flag is in `relatives`, the target angle to reach from the player's current one.
fn perform(
    exec: &mut Exec<'_>,
    target: &PlayerView,
    pos: Vec3,
    relatives: i32,
    angles: (f32, f32),
    look_at: Option<LookAt>,
) -> Result<(), CommandSyntaxError> {
    // `BlockPos.containing`, saturating like Java's cast.
    #[allow(clippy::cast_possible_truncation)]
    let block = BlockPos::new(
        pos.x.floor() as i32,
        pos.y.floor() as i32,
        pos.z.floor() as i32,
    );
    if !BlockPosArgument::is_in_spawnable_bounds(block) {
        return Err(command_error_key(
            "commands.teleport.invalidPosition",
            vec![],
        ));
    }
    // The player's current values, read now: an earlier target of the same command may have
    // been teleported to this one.
    let Some(current) = StateWorld::new(exec.state()).player(target.connection) else {
        return Ok(());
    };
    let (current_pitch, current_yaw) = current.rot;
    let offset = |flag: i32, value: f64, base: f64| {
        if relatives & flag != 0 {
            value - base
        } else {
            value
        }
    };
    let change = Vec3::new(
        offset(relative::X, pos.x, current.pos.x),
        offset(relative::Y, pos.y, current.pos.y),
        offset(relative::Z, pos.z, current.pos.z),
    );
    let (yaw, pitch) = angles;
    let yaw = if relatives & relative::Y_ROT != 0 {
        yaw - current_yaw
    } else {
        yaw
    };
    let pitch = if relatives & relative::X_ROT != 0 {
        pitch - current_pitch
    } else {
        pitch
    };
    let anchor = exec.source().anchor;
    let state = exec.state();
    state.command_teleport(
        target.connection,
        change,
        (wrap_degrees(yaw), wrap_degrees(pitch)),
        relatives,
    );
    if let Some(look_at) = look_at {
        state.look_at(target.connection, anchor, look_at);
    }
    Ok(())
}

/// `EntityAnchorArgument.Anchor` ordinal on the wire.
fn anchor_id(anchor: Anchor) -> VarInt {
    VarInt(match anchor {
        Anchor::Feet => 0,
        Anchor::Eyes => 1,
    })
}

/// The anchor's height above the feet of a standing player.
fn anchor_height(anchor: Anchor) -> f64 {
    match anchor {
        Anchor::Feet => 0.0,
        Anchor::Eyes => PLAYER_EYE_HEIGHT,
    }
}

impl ServerState {
    /// Teleports a player for a command (`Player::command_teleport`; `angles` is `(yaw,
    /// pitch)`), then moves its chunk tickets and updates entity tracking and the locator bar
    /// like any position change.
    fn command_teleport(
        &mut self,
        connection: ConnectionId,
        change: Vec3,
        angles: (f32, f32),
        relatives: i32,
    ) {
        let Some(player) = self.players.get_mut(&connection) else {
            return;
        };
        let before = player.pos();
        player.command_teleport(change, angles.0, angles.1, relatives);
        if let Some(center) = player.take_moved_chunk() {
            self.world
                .chunks
                .move_player(connection, center, self.tick_count);
        }
        self.tracking.on_packet(
            connection,
            PacketInput::Other,
            Some(before),
            &mut self.players,
        );
    }

    /// `LookAt.perform` for a player: the server-side angles (`Entity.lookAt` from the
    /// source's anchor) and `player_look_at`.
    fn look_at(&mut self, connection: ConnectionId, from: Anchor, look_at: LookAt) {
        let (target, entity) = match look_at {
            LookAt::Position(pos) => (pos, None),
            LookAt::Entity {
                connection: other,
                anchor,
            } => {
                let Some(other) = self.players.get(&other) else {
                    return;
                };
                let pos = other.pos();
                let target = Vec3::new(pos.x, pos.y + anchor_height(anchor), pos.z);
                let entity = LookAtEntity {
                    entity_id: VarInt(other.entity_id()),
                    to_anchor: anchor_id(anchor),
                };
                (target, Some(entity))
            }
        };
        let Some(player) = self.players.get_mut(&connection) else {
            return;
        };
        player.turn_towards(anchor_height(from), target);
        player.send(&PlayerLookAt {
            from_anchor: anchor_id(from),
            x: target.x,
            y: target.y,
            z: target.z,
            entity,
        });
    }
}
