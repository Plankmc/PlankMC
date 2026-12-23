//! `/particle <name> [<pos> [<delta> <speed> <count> [force|normal [<viewers>]]]]`
//! (level 2; vanilla `ParticleCommand`): sends one `level_particles` packet per viewer in
//! range (32 blocks, 512 with `force`) in the source's level; nobody seeing it is the
//! failure. Paper has no patch here.

use plank_brigadier::arguments::{float_min, integer_min};
use plank_brigadier::{Requirement, argument, literal};
use plank_protocol::packets::play::LevelParticles;
use plank_protocol::packets::play::particles::{ParticleOptions, particle_randomization};
use plank_protocol::types::VarInt;
use plank_types::{TextComponent, Vec3};

use super::admin_common::players;
use crate::game::commands::arguments::world::{CommandWorld, PlayerView};
use crate::game::commands::arguments::{
    Coordinates, EntityArgument, ParticleArgument, Vec3Argument,
};
use crate::game::commands::world_impl::StateWorld;
use crate::game::commands::{
    BuilderExt, CommandOutcome, CommandRegistry, Context, Exec, command_error_key,
};

/// `Commands.LEVEL_GAMEMASTERS`.
const LEVEL: u8 = 2;

pub(super) fn register(registry: &mut CommandRegistry) {
    let viewers_force = argument("viewers", EntityArgument::players())
        .runs(registry, |context, exec| {
            send_named(context, exec, true, true)
        });
    let force = literal("force")
        .runs(registry, |context, exec| {
            send_named(context, exec, true, false)
        })
        .then(viewers_force);
    let viewers_normal = argument("viewers", EntityArgument::players())
        .runs(registry, |context, exec| {
            send_named(context, exec, false, true)
        });
    let normal = literal("normal")
        .runs(registry, |context, exec| {
            send_named(context, exec, false, false)
        })
        .then(viewers_normal);
    let count = argument("count", integer_min(0))
        .runs(registry, |context, exec| {
            send_named(context, exec, false, false)
        })
        .then(force)
        .then(normal);
    let speed = argument("speed", float_min(0.0)).then(count);
    let delta = argument("delta", Vec3Argument::new(false)).then(speed);
    let pos = argument("pos", Vec3Argument::vec3())
        .runs(registry, |context, exec| {
            let particle = client_particle(context)?;
            let position = position_of(context, exec, "pos")?;
            deliver(exec, &particle, position, Vec3::ZERO, 0.0, 0, false, None)
        })
        .then(delta);
    let name = argument("name", ParticleArgument)
        .runs(registry, |context, exec| {
            let particle = client_particle(context)?;
            deliver(
                exec,
                &particle,
                exec.source().pos,
                Vec3::ZERO,
                0.0,
                0,
                false,
                None,
            )
        })
        .then(pos);
    registry.register(
        literal("particle")
            .requires(Requirement::Level(LEVEL))
            .then(name),
    );
}

fn client_particle(
    context: &Context,
) -> Result<ParticleOptions, plank_brigadier::CommandSyntaxError> {
    Ok(context.argument::<ParticleOptions>("name")?.clone())
}

fn position_of(
    context: &Context,
    exec: &mut Exec<'_>,
    name: &str,
) -> Result<Vec3, plank_brigadier::CommandSyntaxError> {
    let coordinates = *context.argument::<Coordinates>(name)?;
    let source = exec.source().clone();
    Ok(coordinates.position(&source, &StateWorld::new(exec.state())))
}

/// The count-and-after nodes: every field is named by now.
fn send_named(
    context: &Context,
    exec: &mut Exec<'_>,
    forced: bool,
    named_viewers: bool,
) -> CommandOutcome {
    let particle = client_particle(context)?;
    let pos = position_of(context, exec, "pos")?;
    let delta = position_of(context, exec, "delta")?;
    let speed = *context.argument::<f32>("speed")?;
    let count = *context.argument::<i32>("count")?;
    let viewers = if named_viewers {
        Some(players(context, exec, "viewers")?)
    } else {
        None
    };
    deliver(exec, &particle, pos, delta, speed, count, forced, viewers)
}

/// `ParticleCommand.sendParticles`: one packet per viewer in range in the source's
/// level; nobody seeing it is `commands.particle.failed`.
#[allow(clippy::too_many_arguments)]
#[allow(
    clippy::cast_possible_truncation,
    reason = "vanilla narrows the delta and speed to float"
)]
fn deliver(
    exec: &mut Exec<'_>,
    particle: &ParticleOptions,
    pos: Vec3,
    delta: Vec3,
    speed: f32,
    count: i32,
    forced: bool,
    viewers: Option<Vec<PlayerView>>,
) -> CommandOutcome {
    let source = exec.source().clone();
    let viewers = match viewers {
        Some(viewers) => viewers,
        None => StateWorld::new(exec.state()).players(),
    };
    let range = if forced { 512.0 } else { 32.0 };
    let mut result = 0;
    for viewer in &viewers {
        if viewer.level != source.level {
            continue;
        }
        let centre = Vec3::new(
            viewer.pos.x.floor() + 0.5,
            viewer.pos.y.floor() + 0.5,
            viewer.pos.z.floor() + 0.5,
        );
        if centre.distance_squared(pos) >= range * range {
            continue;
        }
        let packet = LevelParticles {
            particle: particle.clone(),
            override_limiter: forced,
            always_show: false,
            x: pos.x,
            y: pos.y,
            z: pos.z,
            x_dist: delta.x as f32,
            y_dist: delta.y as f32,
            z_dist: delta.z as f32,
            x_max_speed: speed,
            y_max_speed: speed,
            z_max_speed: speed,
            count: VarInt(count),
            randomization: VarInt(particle_randomization::DEFAULT),
        };
        if let Some(player) = exec.state().players.get_mut(&viewer.connection) {
            player.send(&packet);
            result += 1;
        }
    }
    if result == 0 {
        return Err(command_error_key("commands.particle.failed", Vec::new()));
    }
    exec.success(
        TextComponent::translatable(
            "commands.particle.success",
            vec![TextComponent::text(type_name(particle))],
        ),
        true,
    );
    Ok(result.into())
}

/// The registry name of a parsed particle (the success message's argument).
fn type_name(particle: &ParticleOptions) -> String {
    match particle {
        ParticleOptions::Named(name) => name.clone(),
        _ => plank_data::registry::static_registry("minecraft:particle_type")
            .and_then(|registry| registry.entry(u32::try_from(particle.type_id()).ok()?))
            .map_or_else(|| particle.type_id().to_string(), str::to_owned),
    }
}

#[cfg(test)]
mod tests {
    use plank_protocol::packets::play::LevelParticles;
    use plank_protocol::packets::play::particles::ParticleOptions;

    use super::super::kill::tests::{decoded, two};
    use super::super::setblock::test_support::{args, key, server};

    /// An item particle reaches a 26.3 session with the item's 26.3 id.
    #[test]
    fn an_item_particle_keeps_its_item_on_26_3() {
        use plank_data::GameVersion;
        use plank_protocol::types::VarInt;
        use plank_protocol::{Decode, Packet};

        let (mut server, _bravo) = two();
        crate::install_protocol_hooks();
        server.run("particle minecraft:item{item:\"minecraft:armadillo_scute\"} ~ ~ ~");
        let body = super::super::kill::tests::packets(&server.alex)
            .into_iter()
            .find_map(|(id, body)| (id == LevelParticles::ID).then_some(body))
            .expect("the particle packet");
        let mut packet = Vec::new();
        plank_protocol::Encode::encode(&VarInt(LevelParticles::ID), &mut packet).unwrap();
        packet.extend(body);
        let adapter = plank_protocol::version::VersionAdapter::new(GameVersion::V26_3);
        let sent = adapter
            .clientbound(plank_protocol::State::Play, &packet)
            .unwrap();
        let (_, mut body) = plank_protocol::frame::split_packet_id(&sent).unwrap();
        let _particle_type = VarInt::decode(&mut body).unwrap();
        let item = VarInt::decode(&mut body).unwrap().0;
        let scute = |version| {
            plank_data::registry::static_registry_for(version, "minecraft:item")
                .and_then(|registry| registry.id_of("minecraft:armadillo_scute"))
                .and_then(|id| i32::try_from(id).ok())
                .unwrap()
        };
        assert_ne!(scute(GameVersion::V26_3), scute(GameVersion::V26_4));
        assert_eq!(item, scute(GameVersion::V26_3));
    }

    /// The default position and viewers: the source sees its own particle; a far-away
    /// only viewer is the failure, and `force` reaches him.
    #[test]
    fn sending_and_ranges() {
        for version in [
            plank_data::GameVersion::V26_3,
            plank_data::GameVersion::V26_4,
        ] {
            plank_data::game_data::with_version(version, || {
                let (mut server, bravo) = two();
                server.run("particle minecraft:smoke");
                let packets = decoded::<LevelParticles>(&server.alex);
                assert_eq!(packets.len(), 1, "{version}: {packets:?}");
                assert_eq!(
                    packets[0].particle,
                    ParticleOptions::Simple(72),
                    "{version}"
                );
                assert_eq!(packets[0].count.0, 0, "{version}");
                let chats = server.chats();
                assert_eq!(key(&chats[0]), "commands.particle.success", "{version}");
                assert_eq!(args(&chats[0]), ["minecraft:smoke"], "{version}");

                // Bravo a hundred blocks away: normal cannot reach him, force can.
                server.run("tp Bravo 100 -60 0");
                server.chats();
                server.run("particle minecraft:smoke 0 -60 0 0 0 0 1 1 normal Bravo");
                assert_eq!(server.only_key(), "commands.particle.failed", "{version}");
                server.run("particle minecraft:smoke 0 -60 0 0 0 0 1 1 force Bravo");
                let chats = server.chats();
                assert_eq!(key(&chats[0]), "commands.particle.success", "{version}");
                let packets = decoded::<LevelParticles>(&bravo);
                assert!(
                    packets.iter().any(|p| p.override_limiter),
                    "{version}: {packets:?}"
                );
            });
        }
    }

    /// Delta, speed and count reach the packet; options ride along.
    #[test]
    fn fields_reach_the_packet() {
        let mut server = server();
        server.run("particle minecraft:dust{color:16_711_680,scale:2} 1 -60 3 0.5 -1 0.25 7 3");
        let packets = decoded::<LevelParticles>(&server.alex);
        assert_eq!(packets.len(), 1, "{packets:?}");
        let packet = &packets[0];
        assert_eq!(
            packet.particle,
            ParticleOptions::Dust {
                color: 16_711_680,
                scale: 2.0
            }
        );
        // The coordinates centre on the block.
        assert_eq!((packet.x, packet.y, packet.z), (1.5, -60.0, 3.5));
        assert_eq!(
            (packet.x_dist, packet.y_dist, packet.z_dist),
            (0.5, -1.0, 0.25)
        );
        assert_eq!(
            (packet.x_max_speed, packet.y_max_speed, packet.z_max_speed),
            (7.0, 7.0, 7.0)
        );
        assert_eq!(packet.count.0, 3);
        assert!(!packet.override_limiter);
    }
}
