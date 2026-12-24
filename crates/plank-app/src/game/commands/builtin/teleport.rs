//! `/teleport` and its redirect `/tp` (level 2; vanilla `TeleportCommand`).
//!
//! Forms: `<location>` and `<destination>` move the source's entity
//! (`permissions.requires.entity` otherwise); `<targets> <location> [<rotation> | facing
//! (<facingLocation> | entity <facingEntity> [<facingAnchor>])]` and `<targets>
//! <destination>` move every target. Targets, destinations and facing entities are players or
//! entities of the level's entity store (M10 D41, D43).
//!
//! Each target is teleported like vanilla's `performTeleport`: a destination outside the
//! spawnable bounds fails with `commands.teleport.invalidPosition`; relative coordinates and
//! angles become relative `player_position` flags (the value sent is the offset from the
//! target's own position or angle; the velocity of relative axes is kept); without a rotation
//! the angles stay (relative 0); the angles are wrapped to Â±180. The player is placed at once
//! and the move awaits the client's confirmation like any teleport. `facing` then turns the
//! player (`player_look_at`, from the source's anchor). Entity tracking and the locator bar see
//! the new position.
//!
//! A non-player target (`Entity.teleportTo`, in the same level or across levels, then
//! `performTeleport`'s tail) gets the absolute position and angles (a relative angle adds the
//! wrapped offset to its
//! own, the pitch is clamped to Â±90), keeps the lateral motion of relative axes only, loses
//! its vertical motion and stands on the ground; a frame, painting or leash knot moves to the
//! block containing the destination (keeping its offset in its block) and a static record's
//! stored keys follow (D41). Its viewers get `teleport_entity` at once (absolute, with the
//! motion and ground flag from before the tail, spike S1 and the M10 W4 capture), except for
//! an armor stand (none in Paper's capture); the tracker's base is not moved, so a type with an
//! update interval sends the position again at its next update, and a hanging entity at the
//! next tracker pass. `facing` then turns it (`Entity.lookAt`, no packet). Across levels the
//! tail touches only the removed original: the copy keeps its own vertical motion and ground
//! flag.
//!
//! Feedback, broadcast to ops, through vanilla's response tracker:
//! `commands.teleport.success.location.single` (display name, x, y, z as `%f` strings) or
//! `.multiple` (count, x, y, z); `commands.teleport.success.entity.single` (display name,
//! destination display name) or `.multiple` (count, destination display name). The result
//! is the number of targets.

use plank_brigadier::{CommandSyntaxError, Requirement, argument, literal};
use plank_game::entity::events::EntityEvent;
use plank_game::entity::{Entity, EntityKind};
use plank_ports::{ConnectionId, LevelId};
use plank_protocol::packets::play::{LookAtEntity, PlayerLookAt, relative};
use plank_protocol::types::VarInt;
use plank_types::text::TranslationArg;
use plank_types::{BlockPos, TextComponent, Vec3};

use crate::game::ServerState;
use crate::game::commands::arguments::world::CommandWorld;
use crate::game::commands::arguments::{
    BlockPosArgument, Coordinates, EntityAnchorArgument, EntityArgument, EntitySelector,
    RotationArgument, Vec3Argument, wrap_degrees,
};
use crate::game::commands::level_change::{
    change_entity_level, change_level, reset_target_camera, source_target, target_level, with_level,
};
use crate::game::commands::world_impl::StateWorld;
use crate::game::commands::{
    Anchor, BuilderExt, CommandOutcome, CommandRegistry, Context, Exec, command_error_key,
};
use crate::game::entities::SelectorTarget;
use crate::game::tick_rate::java_fixed;
use crate::game::tracking::PacketInput;

/// `Commands.LEVEL_GAMEMASTERS`.
const LEVEL: u8 = 2;

/// Who a `facing entity` refers to, read again when each target turns.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Facing {
    /// An online player.
    Player(ConnectionId),
    /// An entity of the store.
    Entity(i32),
}

/// What `facing` turns the targets towards (vanilla's `LookAt`).
#[derive(Debug, Clone, Copy)]
pub(crate) enum LookAt {
    /// An entity's feet or eyes, kept in view by the client.
    Entity { facing: Facing, anchor: Anchor },
    /// A position.
    Position(Vec3),
}

pub(super) fn register(registry: &mut CommandRegistry) {
    let location = argument("location", Vec3Argument::vec3()).runs(registry, |context, exec| {
        let entity = source_target(exec)?;
        to_pos(context, exec, &[entity], false, None)
    });
    let destination =
        argument("destination", EntityArgument::entity()).runs(registry, |context, exec| {
            let entity = source_target(exec)?;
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

/// `EntityArgument.getEntities(context, name)` over the level's players and entities.
fn entities(
    context: &Context,
    exec: &mut Exec<'_>,
    name: &str,
) -> Result<Vec<SelectorTarget>, CommandSyntaxError> {
    let selector = context.argument::<EntitySelector>(name)?.clone();
    let source = exec.source().clone();
    let state = exec.state();
    let entities = state.command_entities();
    selector.targets(&source, &StateWorld::new(state), &entities)
}

/// `EntityArgument.getEntity(context, name)` over the level's players and entities.
fn entity(
    context: &Context,
    exec: &mut Exec<'_>,
    name: &str,
) -> Result<SelectorTarget, CommandSyntaxError> {
    let selector = context.argument::<EntitySelector>(name)?.clone();
    let source = exec.source().clone();
    let state = exec.state();
    let entities = state.command_entities();
    selector.target(&source, &StateWorld::new(state), &entities)
}

/// A target's angles as `(pitch, yaw)`.
fn rotation_of(target: &SelectorTarget) -> (f32, f32) {
    match target {
        SelectorTarget::Player(player) => player.rot,
        SelectorTarget::Entity(entity) => entity.rot,
    }
}

fn facing_entity(context: &Context, exec: &mut Exec<'_>, anchor: Anchor) -> CommandOutcome {
    let facing = match entity(context, exec, "facingEntity")? {
        SelectorTarget::Player(player) => Facing::Player(player.connection),
        SelectorTarget::Entity(entity) => Facing::Entity(entity.id),
    };
    let targets = entities(context, exec, "targets")?;
    let look_at = LookAt::Entity { facing, anchor };
    to_pos(context, exec, &targets, false, Some(look_at))
}

/// `teleportToEntity`: every target to the destination's position and angles (absolute).
fn to_entity(context: &Context, exec: &mut Exec<'_>, targets: &[SelectorTarget]) -> CommandOutcome {
    let destination = entity(context, exec, "destination")?;
    let (pitch, yaw) = rotation_of(&destination);
    // The destination's level is the one the targets go to (`teleportToEntity`).
    let level = target_level(&destination);
    for target in targets {
        perform(
            exec,
            target,
            level,
            destination.pos(),
            0,
            (yaw, pitch),
            None,
        )?;
    }
    let count = i32::try_from(targets.len()).unwrap_or(i32::MAX);
    let message = match targets {
        [only] => TextComponent::translatable(
            "commands.teleport.success.entity.single",
            vec![
                only.display_name().clone(),
                destination.display_name().clone(),
            ],
        ),
        _ => TextComponent::translatable_with(
            "commands.teleport.success.entity.multiple",
            vec![count.into(), destination.display_name().clone().into()],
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
    targets: &[SelectorTarget],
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
        let (pitch, yaw) = angles.unwrap_or_else(|| rotation_of(target));
        // A target in another level than the source's gets the position as it is: only the
        // direction axes stay relative (`getRelatives` with `sameDimension` false).
        let relatives = if target_level(target) == source.level {
            relatives
        } else {
            relatives & !(relative::X | relative::Y | relative::Z)
        };
        perform(
            exec,
            target,
            source.level,
            pos,
            relatives,
            (yaw, pitch),
            look_at,
        )?;
    }
    let coordinate = |value: f64| TranslationArg::from(java_fixed(value, 6));
    let count = i32::try_from(targets.len()).unwrap_or(i32::MAX);
    let message = match targets {
        [only] => TextComponent::translatable_with(
            "commands.teleport.success.location.single",
            vec![
                only.display_name().clone().into(),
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

/// `performTeleport` for one target, into `level`; `angles` is `(yaw, pitch)`, each absolute
/// or, when its flag is in `relatives`, the target angle to reach from the target's current
/// one.
fn perform(
    exec: &mut Exec<'_>,
    target: &SelectorTarget,
    level: LevelId,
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
    reset_target_camera(exec, target);
    if target_level(target) != level {
        return move_to_level(exec, target, level, pos, relatives, angles);
    }
    with_level(exec, level, |exec| {
        match target {
            SelectorTarget::Player(player) => {
                perform_player(exec, player.connection, pos, relatives, angles, look_at);
            }
            SelectorTarget::Entity(entity) => {
                let anchor = exec.source().anchor;
                let state = exec.state();
                state.teleport_store_entity(entity.id, pos, relatives, angles);
                if let Some(look_at) = look_at {
                    state.entity_look_at(entity.id, anchor, look_at);
                }
            }
        }
        Ok(())
    })
}

/// `performTeleport` for a target in another level than `level`: each angle is sent as given
/// or, when its flag is in `relatives`, as the wrapped offset from the target's own, and the
/// flags go with the level change (a `tp` without a rotation arrives with the relative
/// rotation flags and zero offsets, as in vanilla).
fn move_to_level(
    exec: &mut Exec<'_>,
    target: &SelectorTarget,
    level: LevelId,
    pos: Vec3,
    relatives: i32,
    angles: (f32, f32),
) -> Result<(), CommandSyntaxError> {
    let (current_pitch, current_yaw) = rotation_of(target);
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
    let angles = (wrap_degrees(yaw), wrap_degrees(pitch));
    match target {
        SelectorTarget::Player(player) => {
            change_level(exec, player.connection, level, pos, angles, relatives)
        }
        SelectorTarget::Entity(entity) => change_entity_level(
            exec,
            target_level(target),
            entity.id,
            level,
            pos,
            (yaw, pitch),
            relatives,
        ),
    }
}

/// `performTeleport`'s player part: the change sent relative or absolute per flag.
fn perform_player(
    exec: &mut Exec<'_>,
    connection: ConnectionId,
    pos: Vec3,
    relatives: i32,
    angles: (f32, f32),
    look_at: Option<LookAt>,
) {
    // The player's current values, read now: an earlier target of the same command may have
    // been teleported to this one.
    let Some(current) = StateWorld::new(exec.state()).player(connection) else {
        return;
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
        connection,
        change,
        (wrap_degrees(yaw), wrap_degrees(pitch)),
        relatives,
    );
    if let Some(look_at) = look_at {
        state.look_at(connection, anchor, look_at);
    }
}

/// `Entity.setXRot`: the pitch modulo 360, clamped to Â±90 (a non-finite value is ignored).
fn clamp_pitch(pitch: f32, old: f32) -> f32 {
    if pitch.is_finite() {
        (pitch % 360.0).clamp(-90.0, 90.0)
    } else {
        old
    }
}

/// `Entity.lookAt`'s angles from `from` towards `target` (yaw, pitch).
#[allow(
    clippy::cast_possible_truncation,
    reason = "vanilla computes in double and narrows to float before wrapping"
)]
fn look_angles(from: Vec3, target: Vec3) -> (f32, f32) {
    let (dx, dy, dz) = (target.x - from.x, target.y - from.y, target.z - from.z);
    let lateral = (dx * dx + dz * dz).sqrt();
    let pitch = wrap_degrees(-(dy.atan2(lateral) * 180.0 / std::f64::consts::PI) as f32);
    let yaw = wrap_degrees((dz.atan2(dx) * 180.0 / std::f64::consts::PI) as f32 - 90.0);
    (yaw, pitch)
}

/// `EntityAnchorArgument.Anchor` ordinal on the wire.
fn anchor_id(anchor: Anchor) -> VarInt {
    VarInt(match anchor {
        Anchor::Feet => 0,
        Anchor::Eyes => 1,
    })
}

/// The anchor's height above the feet of an entity whose eyes are `eye_height` up
/// (`getEyeHeight` for its pose, baby state and scale).
fn anchor_height(anchor: Anchor, eye_height: f64) -> f64 {
    match anchor {
        Anchor::Feet => 0.0,
        Anchor::Eyes => eye_height,
    }
}

impl ServerState {
    /// Teleports a player for a command (`Player::command_teleport`; `angles` is `(yaw,
    /// pitch)`), then moves its chunk tickets and updates entity tracking and the locator bar
    /// like any position change.
    pub(in crate::game::commands) fn command_teleport(
        &mut self,
        connection: ConnectionId,
        change: Vec3,
        angles: (f32, f32),
        relatives: i32,
    ) {
        // `ServerPlayer.teleportTo`: a sleeping player leaves its bed first, so a relative
        // axis counts from where it then stands.
        self.wake_player(connection, true, true);
        // A player waiting for its exit from the end is moved from where it is.
        self.cancel_exit_wait(connection);
        let Some(player) = self.players.get_mut(&connection) else {
            return;
        };
        let before = player.pos();
        player.command_teleport(change, angles.0, angles.1, relatives);
        if let Some(center) = player.take_moved_chunk() {
            // `ChunkMap.skipPlayer`: a spectator generates no chunks while the rule is off.
            let ignored = player.is_spectator()
                && !self
                    .world
                    .level_state
                    .rules()
                    .get_bool("spectators_generate_chunks");
            self.world
                .chunks
                .move_player_with(connection, center, self.tick_count, ignored);
            // Moonrise schedules the moved tickets' loads at once: a client confirming the
            // teleport finds its destination loaded (not floating over unloaded chunks).
            self.world.chunks.issue_loads_now(self.storage.as_ref());
        }
        self.tracking.on_packet(
            connection,
            PacketInput::Other,
            Some(before),
            &mut self.players,
        );
        // `ChunkMap.move(player)`: the teleport re-tests every tracked entity's viewers
        // at once, not at the next tracker pass.
        self.refresh_store_viewers_after_move();
    }

    /// Teleports the store's entity `id` for a command (`Entity.teleportTo` in the same
    /// level, then `performTeleport`'s tail): `pos` and `angles` (`(yaw, pitch)`, each an
    /// absolute value or, when its flag is in `relatives`, the angle to reach from the
    /// entity's own), the lateral motion of relative axes kept, no vertical motion, on the
    /// ground; a static record's stored keys follow (D41). The index follows the new position
    /// and the viewers get `teleport_entity` at once.
    pub(crate) fn teleport_store_entity(
        &mut self,
        id: i32,
        pos: Vec3,
        relatives: i32,
        angles: (f32, f32),
    ) {
        let context = &mut self.block_changes.context;
        let Some(Entity { base, kind }) = context.entities.get_mut(id) else {
            return;
        };
        let (pos, block) = match kind {
            EntityKind::Static(stored) => stored.teleport_target(base.pos, pos),
            _ => (pos, None),
        };
        let (yaw, pitch) = angles;
        let yaw = if relatives & relative::Y_ROT != 0 {
            base.yaw + wrap_degrees(yaw - base.yaw)
        } else {
            wrap_degrees(yaw)
        };
        let pitch = if relatives & relative::X_ROT != 0 {
            base.pitch + wrap_degrees(pitch - base.pitch)
        } else {
            wrap_degrees(pitch)
        };
        // `teleportSetPosition`: the motion of absolute axes is dropped.
        base.pos = pos;
        base.old_pos = pos;
        base.forget_known_position();
        if yaw.is_finite() {
            base.yaw = yaw;
        }
        base.pitch = clamp_pitch(pitch, base.pitch);
        base.old_yaw = base.yaw;
        base.old_pitch = base.pitch;
        let keep = |flag: i32, value: f64| if relatives & flag != 0 { value } else { 0.0 };
        base.motion = Vec3::new(
            keep(relative::DELTA_X, base.motion.x),
            keep(relative::DELTA_Y, base.motion.y),
            keep(relative::DELTA_Z, base.motion.z),
        );
        // A hanging entity's `setPos` marks it for the next tracker pass (M10 W4 capture: a
        // frame's position sync follows its teleport).
        base.needs_sync = block.is_some();
        if let EntityKind::Static(stored) = kind {
            stored.write_base(base, block);
        }
        let living = plank_game::entity::types::info(base.type_id).is_some_and(|i| i.living);
        context.entities.moved(id);
        // The teleport goes out before `performTeleport`'s tail (its motion and ground flag
        // as they are now); an armor stand gets none, its tracker sends the move (M10 W4
        // capture).
        if !living {
            context
                .events
                .entities
                .push(EntityEvent::TeleportEntity { id });
            self.drain_entity_events();
        }
        // `performTeleport`'s tail: no vertical motion, on the ground.
        let Some(Entity { base, kind }) = self.block_changes.context.entities.get_mut(id) else {
            return;
        };
        base.motion.y = 0.0;
        base.on_ground = true;
        if let EntityKind::Static(stored) = kind {
            let block = stored.block_pos();
            stored.write_base(base, block);
        }
        self.refresh_store_records();
    }

    /// `LookAt.perform` for an entity of the store: its angles towards the target from the
    /// source's anchor (`Entity.lookAt`; no packet), written to a static record's stored keys.
    pub(crate) fn entity_look_at(&mut self, id: i32, from: Anchor, look_at: LookAt) {
        let Some(target) = self.look_target(look_at) else {
            return;
        };
        let eye_height = self
            .block_changes
            .context
            .entities
            .get(id)
            .map_or(0.0, plank_game::entity::mob::eye_height_of);
        let Some(Entity { base, kind }) = self.block_changes.context.entities.get_mut(id) else {
            return;
        };
        let eye = Vec3::new(
            base.pos.x,
            base.pos.y + anchor_height(from, f64::from(eye_height)),
            base.pos.z,
        );
        let (yaw, pitch) = look_angles(eye, target);
        if yaw.is_finite() {
            base.yaw = yaw;
        }
        base.pitch = clamp_pitch(pitch, base.pitch);
        base.old_yaw = base.yaw;
        base.old_pitch = base.pitch;
        // `LookAt.perform` of a mob (26.4).
        if let EntityKind::Mob(mob) = kind {
            mob.mob.body.disable_look_control_this_tick();
        }
        if let EntityKind::Static(stored) = kind {
            let block = stored.block_pos();
            stored.write_base(base, block);
        }
        self.refresh_store_records();
    }

    /// The position `look_at` refers to now (an entity's feet or eyes).
    fn look_target(&self, look_at: LookAt) -> Option<Vec3> {
        match look_at {
            LookAt::Position(pos) => Some(pos),
            LookAt::Entity {
                facing: Facing::Player(other),
                anchor,
            } => {
                let player = self.players.get(&other)?;
                let pos = player.pos();
                let height = anchor_height(anchor, player.eye_height());
                Some(Vec3::new(pos.x, pos.y + height, pos.z))
            }
            LookAt::Entity {
                facing: Facing::Entity(other),
                anchor,
            } => {
                let entity = self.block_changes.context.entities.get(other)?;
                let base = &entity.base;
                let height = anchor_height(
                    anchor,
                    f64::from(plank_game::entity::mob::eye_height_of(entity)),
                );
                Some(Vec3::new(base.pos.x, base.pos.y + height, base.pos.z))
            }
        }
    }

    /// `LookAt.perform` for a player: the server-side angles (`Entity.lookAt` from the
    /// source's anchor) and `player_look_at`.
    pub(crate) fn look_at(&mut self, connection: ConnectionId, from: Anchor, look_at: LookAt) {
        let Some(target) = self.look_target(look_at) else {
            return;
        };
        let entity = match look_at {
            LookAt::Position(_) => None,
            LookAt::Entity { facing, anchor } => {
                let entity_id = match facing {
                    Facing::Player(other) => match self.players.get(&other) {
                        Some(other) => other.entity_id(),
                        None => return,
                    },
                    Facing::Entity(id) => id,
                };
                Some(LookAtEntity {
                    entity_id: VarInt(entity_id),
                    to_anchor: anchor_id(anchor),
                })
            }
        };
        let eye_height = self
            .players
            .get(&connection)
            .map_or(0.0, crate::game::player::Player::eye_height);
        let Some(player) = self.players.get_mut(&connection) else {
            return;
        };
        player.turn_towards(anchor_height(from, eye_height), target);
        player.send(&PlayerLookAt {
            from_anchor: anchor_id(from),
            x: target.x,
            y: target.y,
            z: target.z,
            entity,
        });
    }
}

#[cfg(test)]
mod tests;
