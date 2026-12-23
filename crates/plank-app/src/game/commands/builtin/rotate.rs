//! `/rotate <target> <rotation>` and `/rotate <target> facing ...` (level 2; vanilla
//! `RotateCommand`): `forceSetRotation` of one entity — a player's client also gets the
//! `player_rotation` packet with the original relative flags — or vanilla's `LookAt`
//! towards a position or an entity's anchor.

use plank_brigadier::{Requirement, argument, literal};
use plank_protocol::packets::play::PlayerRotation;
use plank_types::TextComponent;

use super::teleport::{Facing, LookAt};
use crate::game::ServerState;
use crate::game::commands::arguments::world::CommandWorld;
use crate::game::commands::arguments::{
    Coordinates, EntityAnchorArgument, EntityArgument, EntitySelector, RotationArgument,
    Vec3Argument,
};
use crate::game::commands::level_change::{target_level, with_level};
use crate::game::commands::world_impl::StateWorld;
use crate::game::commands::{Anchor, BuilderExt, CommandOutcome, CommandRegistry, Context, Exec};
use crate::game::entities::SelectorTarget;

/// `Commands.LEVEL_GAMEMASTERS`.
const LEVEL: u8 = 2;

pub(super) fn register(registry: &mut CommandRegistry) {
    let facing_entity = argument("facingEntity", EntityArgument::entity())
        .runs(registry, |context, exec| {
            facing(context, exec, Anchor::Feet)
        })
        .then(
            argument("facingAnchor", EntityAnchorArgument).runs(registry, |context, exec| {
                let anchor = *context.argument::<Anchor>("facingAnchor")?;
                facing(context, exec, anchor)
            }),
        );
    let facing = literal("facing")
        .then(literal("entity").then(facing_entity))
        .then(
            argument("facingLocation", Vec3Argument::vec3()).runs(registry, |context, exec| {
                let target = target(context, exec)?;
                let coordinates = *context.argument::<Coordinates>("facingLocation")?;
                let source = exec.source().clone();
                let pos = coordinates.position(&source, &StateWorld::new(exec.state()));
                perform(exec, &target, LookAt::Position(pos));
                Ok(1.into())
            }),
        );
    let rotation = argument("rotation", RotationArgument).runs(registry, rotate);
    let target = argument("target", EntityArgument::entity())
        .then(rotation)
        .then(facing);
    registry.register(
        literal("rotate")
            .requires(Requirement::Level(LEVEL))
            .then(target),
    );
}

/// `EntityArgument.getEntity` over the level's players and entities.
fn target(
    context: &Context,
    exec: &mut Exec<'_>,
) -> Result<SelectorTarget, plank_brigadier::CommandSyntaxError> {
    let selector = context.argument::<EntitySelector>("target")?.clone();
    let source = exec.source().clone();
    let state = exec.state();
    let entities = state.command_entities();
    selector.target(&source, &StateWorld::new(state), &entities)
}

/// `RotateCommand.rotate(source, entity, Coordinates)` through `forceSetRotation`.
fn rotate(context: &Context, exec: &mut Exec<'_>) -> CommandOutcome {
    let target = target(context, exec)?;
    let coordinates = *context.argument::<Coordinates>("rotation")?;
    let source = exec.source().clone();
    let (pitch, yaw) = coordinates.rotation(&source);
    let relative_x = coordinates.is_x_relative();
    let relative_y = coordinates.is_y_relative();
    let (current_pitch, current_yaw) = match &target {
        SelectorTarget::Player(player) => player.rot,
        SelectorTarget::Entity(entity) => entity.rot,
    };
    // The command's own deltas; `forceSetRotation` adds the current angles back when
    // the flag is relative, and clamps the pitch.
    let y_arg = if relative_y { yaw - current_yaw } else { yaw };
    let x_arg = if relative_x {
        pitch - current_pitch
    } else {
        pitch
    };
    let absolute_yaw = if relative_y {
        current_yaw + y_arg
    } else {
        y_arg
    };
    // `calculateAbsolute` clamps the pitch before any wrap: 400 degrees is 90.
    let absolute_pitch = (if relative_x {
        current_pitch + x_arg
    } else {
        x_arg
    })
    .clamp(-90.0, 90.0);
    with_level(exec, target_level(&target), |exec| {
        force_rotation(
            exec.state(),
            &target,
            absolute_yaw,
            absolute_pitch,
            PlayerRotation {
                y_rot: y_arg,
                relative_y,
                x_rot: x_arg,
                relative_x,
            },
        );
    });
    exec.success(success_message(&target), true);
    Ok(1.into())
}

/// `Entity.forceSetRotation` (and `ServerPlayer`'s packet) of one target.
fn force_rotation(
    state: &mut ServerState,
    target: &SelectorTarget,
    yaw: f32,
    pitch: f32,
    packet: PlayerRotation,
) {
    match target {
        SelectorTarget::Player(player) => {
            if let Some(player) = state.players.get_mut(&player.connection) {
                player.force_set_rotation(yaw, pitch);
                player.send(&packet);
            }
        }
        SelectorTarget::Entity(entity) => {
            let Some(record) = state.block_changes.context.entities.get_mut(entity.id) else {
                return;
            };
            record.base.yaw = yaw;
            record.base.pitch = pitch;
            record.base.old_yaw = yaw;
            record.base.old_pitch = pitch;
            // `forceSetRotation` also sets the head yaw (`setYHeadRot`).
            if let plank_game::entity::EntityKind::Mob(mob) = &mut record.kind {
                mob.mob.body.head_yaw = yaw;
                mob.mob.body.disable_look_control_this_tick();
            }
            if let plank_game::entity::EntityKind::Static(stored) = &mut record.kind {
                let block = stored.block_pos();
                stored.write_base(&record.base, block);
            }
            state.refresh_store_records();
        }
    }
}

/// `RotateCommand`'s facing-entity forms.
fn facing(context: &Context, exec: &mut Exec<'_>, anchor: Anchor) -> CommandOutcome {
    let target = target(context, exec)?;
    let selector = context.argument::<EntitySelector>("facingEntity")?.clone();
    let source = exec.source().clone();
    let state = exec.state();
    let entities = state.command_entities();
    let facing_target = selector.target(&source, &StateWorld::new(state), &entities)?;
    let facing = match &facing_target {
        SelectorTarget::Player(player) => Facing::Player(player.connection),
        SelectorTarget::Entity(entity) => Facing::Entity(entity.id),
    };
    perform(exec, &target, LookAt::Entity { facing, anchor });
    Ok(1.into())
}

/// `LookAt.perform(source, entity)` and the success feedback.
fn perform(exec: &mut Exec<'_>, target: &SelectorTarget, look_at: LookAt) {
    let from = exec.source().anchor;
    with_level(exec, target_level(target), |exec| match target {
        SelectorTarget::Player(player) => {
            exec.state().look_at(player.connection, from, look_at);
        }
        SelectorTarget::Entity(entity) => {
            exec.state().entity_look_at(entity.id, from, look_at);
        }
    });
    exec.success(success_message(target), true);
}

fn success_message(target: &SelectorTarget) -> TextComponent {
    TextComponent::translatable(
        "commands.rotate.success",
        vec![target.display_name().clone()],
    )
}

#[cfg(test)]
mod tests {
    use plank_protocol::packets::play::PlayerRotation;

    use super::super::kill::tests::{clear, decoded, two};
    use super::super::setblock::test_support::{args, key, server};

    fn yaw_of(server: &super::super::setblock::test_support::Server, connection: u64) -> f32 {
        server.state.players[&connection].yaw()
    }

    fn pitch_of(server: &super::super::setblock::test_support::Server, connection: u64) -> f32 {
        server.state.players[&connection].pitch()
    }

    /// Absolute and relative rotations of a player, with the packet the client gets —
    /// in both versions.
    #[test]
    fn player_rotations() {
        for version in [
            plank_data::GameVersion::V26_3,
            plank_data::GameVersion::V26_4,
        ] {
            plank_data::game_data::with_version(version, || {
                let (mut server, bravo) = two();
                server.run("rotate Bravo 90 45");
                assert_eq!(yaw_of(&server, 2), 90.0, "{version}");
                assert_eq!(pitch_of(&server, 2), 45.0, "{version}");
                let packets = decoded::<PlayerRotation>(&bravo);
                assert_eq!(packets.len(), 1, "{version}: {packets:?}");
                assert_eq!(
                    packets[0],
                    PlayerRotation {
                        y_rot: 90.0,
                        relative_y: false,
                        x_rot: 45.0,
                        relative_x: false,
                    },
                    "{version}"
                );
                let chats = server.chats();
                assert_eq!(key(&chats[0]), "commands.rotate.success", "{version}");
                assert_eq!(args(&chats[0]), ["Bravo"], "{version}");

                // Relative resolves against the source rotation (Alex faces 0, 0): the
                // packet carries the delta from Bravo's own angles.
                clear(&bravo);
                server.run("rotate Bravo ~10 ~-5");
                assert_eq!(yaw_of(&server, 2), 10.0, "{version}");
                assert_eq!(pitch_of(&server, 2), -5.0, "{version}");
                let packets = decoded::<PlayerRotation>(&bravo);
                assert_eq!(
                    packets[0],
                    PlayerRotation {
                        y_rot: -80.0,
                        relative_y: true,
                        x_rot: -50.0,
                        relative_x: true,
                    },
                    "{version}"
                );

                // Pitch clamps at 90.
                server.run("rotate Bravo 0 200");
                assert_eq!(pitch_of(&server, 2), 90.0, "{version}");
            });
        }
    }

    /// Facing a position and an entity (feet by default, eyes on request).
    #[test]
    fn facing() {
        let (mut server, _bravo) = two();
        server.run("tp Bravo 10 -60 10");
        server.chats();
        // Towards (0,-60,0) from (10,-60,10): yaw 135.
        server.run("rotate Bravo facing entity @s");
        let yaw = yaw_of(&server, 2);
        assert!((yaw - 135.0).abs() < 0.01, "yaw {yaw}");
        // Towards a position at feet level from the feet anchor: same yaw, no pitch.
        server.run("rotate Bravo facing 0 -60 0");
        assert!((yaw_of(&server, 2) - 135.0).abs() < 0.01);
        assert!(
            pitch_of(&server, 2).abs() < 0.01,
            "pitch {}",
            pitch_of(&server, 2)
        );
        // Ten blocks below: a down pitch of atan(10 / ~14.14).
        server.run("rotate Bravo facing 0 -70 0");
        let pitch = pitch_of(&server, 2);
        assert!((pitch - 35.26).abs() < 0.1, "pitch {pitch}");
        // The eyes anchor of the facing entity.
        server.chats();
        server.run("rotate Bravo facing entity @s eyes");
        assert_eq!(server.only_key(), "commands.rotate.success");
    }

    /// `PositionMoveRotation.calculateAbsolute` clamps the pitch to Â±90 before
    /// `Entity.setXRot` sees it: 400 becomes 90 (and -400 becomes -90), while
    /// the client's packet keeps the raw value. `forceSetRotation` also turns a mob's head with its
    /// body (`setYHeadRot`): the head of a mob without AI follows at once.
    #[test]
    fn pitch_clamps_before_any_wrap_and_turns_the_mob_head() {
        let (mut pair, bravo) = two();
        pair.run("rotate Bravo 0 400");
        assert_eq!(pitch_of(&pair, 2), 90.0);
        assert_eq!(decoded::<PlayerRotation>(&bravo)[0].x_rot, 400.0);
        pair.run("rotate Bravo 0 -400");
        assert_eq!(pitch_of(&pair, 2), -90.0);
        // A relative pitch over the edge: from 80, `~20` of Bravo's own rotation.
        pair.run("rotate Bravo 0 80");
        clear(&bravo);
        pair.run("execute as Bravo at @s run rotate @s ~ ~20");
        assert_eq!(pitch_of(&pair, 2), 90.0);
        assert_eq!(decoded::<PlayerRotation>(&bravo)[0].x_rot, 20.0);

        let mut solo = server();
        solo.run("summon minecraft:cow 0 -60 0");
        solo.chats();
        solo.run("rotate @e[type=minecraft:cow,limit=1] 30 400");
        let cow = solo
            .state
            .command_entities()
            .into_iter()
            .find(|e| e.type_id.to_string() == "minecraft:cow")
            .unwrap();
        assert_eq!(cow.rot, (90.0, 30.0), "pitch 400 clamps to 90");
        let record = solo
            .state
            .block_changes
            .context
            .entities
            .get(cow.id)
            .unwrap();
        let plank_game::entity::EntityKind::Mob(mob) = &record.kind else {
            panic!("the cow is a mob");
        };
        assert_eq!(mob.mob.body.head_yaw, 30.0, "the head turns with the body");
        solo.run("rotate @e[type=minecraft:cow,limit=1] 0 -400");
        let cow = solo
            .state
            .command_entities()
            .into_iter()
            .find(|e| e.type_id.to_string() == "minecraft:cow")
            .unwrap();
        assert_eq!(cow.rot, (-90.0, 0.0), "pitch -400 clamps to -90");
    }

    /// 26.4's `Mob.forceSetRotation` and `LookAt` switch the mob's look control off until
    /// its next tick; 26.3 has no such switch.
    #[test]
    fn a_turned_mob_rests_its_look_control_in_26_4() {
        for version in [
            plank_data::GameVersion::V26_3,
            plank_data::GameVersion::V26_4,
        ] {
            plank_data::game_data::with_version(version, || {
                let mut server = server();
                server.run("summon minecraft:cow 0 -60 0");
                let id = server.state.command_entities()[0].id;
                let off = |server: &super::super::setblock::test_support::Server| {
                    let record = server.state.block_changes.context.entities.get(id);
                    let Some(plank_game::entity::EntityKind::Mob(mob)) = record.map(|r| &r.kind)
                    else {
                        panic!("the cow is a mob");
                    };
                    mob.mob.body.override_look_control
                };
                for command in [
                    "rotate @e[type=minecraft:cow,limit=1] 30 10",
                    "rotate @e[type=minecraft:cow,limit=1] facing 5 -60 5",
                    "tp @e[type=minecraft:cow,limit=1] 0 -60 0 facing 5 -60 5",
                ] {
                    server.run(command);
                    let is_26_4 = version == plank_data::GameVersion::V26_4;
                    assert_eq!(off(&server), is_26_4, "{version}: {command}");
                    server.state.tick(std::time::Instant::now());
                    assert!(!off(&server), "{version}: after the tick, {command}");
                }
            });
        }
    }

    /// A stored entity rotates too (no packet).
    #[test]
    fn a_mob_rotates() {
        let mut server = server();
        server.run("summon minecraft:cow 0 -60 0");
        server.chats();
        server.run("rotate @e[type=minecraft:cow,limit=1] 30 10");
        let chats = server.chats();
        assert_eq!(key(&chats[0]), "commands.rotate.success");
        assert_eq!(args(&chats[0]), ["Cow"]);
        let cow = server
            .state
            .command_entities()
            .into_iter()
            .find(|e| e.type_id.to_string() == "minecraft:cow")
            .unwrap();
        assert_eq!(cow.rot, (10.0, 30.0));
    }
}
