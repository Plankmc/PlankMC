//! `/playsound` and `/stopsound` (level 2; vanilla `PlaySoundCommand`, `StopSoundCommand`).
//!
//! A sound is a `minecraft:sound_event` registry entry sent to every target player who can
//! hear it (same level as the source, within 16 blocks per volume unit), at the source
//! position (or a given one), with a source category, volume and pitch; past the range a
//! player hears the min-volume clamp 2 blocks toward the sound, or nothing when no min
//! volume was given. Only hearers are tracked, and none hearing is
//! `commands.playsound.failed`. Stopping removes every sound, one category, one sound, or
//! one sound of one category.
//!
//! The tree follows vanilla exactly: the `sound` argument is executable and has one literal
//! per sound source (each executable, with the `targets` → `pos` → `volume` → `pitch` →
//! `minVolume` chain), and `/stopsound` takes a `targets` argument (executable) with a `*`
//! literal and one literal per source, each followed by an optional `sound`.

use plank_brigadier::arguments::{float_min, float_range};
use plank_brigadier::{Requirement, argument, literal};
use plank_protocol::packets::play::block::{sound_coord, sound_source};
use plank_protocol::packets::play::{Sound, SoundEventRef, StopSound};
use plank_protocol::types::VarInt;
use plank_types::Vec3;
use plank_types::{Identifier, TextComponent};

use super::admin_common::players;
use crate::game::commands::arguments::{
    Coordinates, EntityArgument, IdentifierArgument, Vec3Argument, suggest_resources,
    world::{CommandWorld, PlayerView},
};
use crate::game::commands::tracker::ResponseTracker;
use crate::game::commands::tree::named_provider;
use crate::game::commands::world_impl::StateWorld;
use crate::game::commands::{
    Builder, BuilderExt, CommandOutcome, CommandRegistry, Context, Exec, command_error_key,
    command_error_key_with,
};

/// `Commands.LEVEL_GAMEMASTERS`.
const LEVEL: u8 = 2;

/// The source category of a name (`SoundSource`).
pub(crate) fn source(name: &str) -> Option<i32> {
    Some(match name {
        "master" => sound_source::MASTER,
        "music" => sound_source::MUSIC,
        "record" => sound_source::RECORDS,
        "weather" => sound_source::WEATHER,
        "block" => sound_source::BLOCKS,
        "hostile" => sound_source::HOSTILE,
        "neutral" => sound_source::NEUTRAL,
        "player" => sound_source::PLAYERS,
        "ambient" => sound_source::AMBIENT,
        "voice" => sound_source::VOICE,
        "ui" => sound_source::UI,
        _ => return None,
    })
}

/// The source category names, in registry order.
pub(crate) const SOURCES: [&str; 11] = [
    "master", "music", "record", "weather", "block", "hostile", "neutral", "player", "ambient",
    "voice", "ui",
];

/// The sound as `PlaySoundCommand`/`StopSoundCommand` make it: a direct holder of a
/// variable-range sound from the identifier. Every identifier is a sound (a resource pack
/// may define it), so there is no unknown sound.
fn sound_ref(sound: &Identifier) -> SoundEventRef {
    SoundEventRef::Direct {
        location: sound.clone(),
        fixed_range: None,
    }
}

/// `SuggestionProviders.AVAILABLE_SOUNDS`: the sound registry's entries.
fn available_sounds() -> plank_brigadier::SuggestionProvider<crate::game::commands::CommandSource> {
    named_provider("available_sounds", |_, mut builder| {
        if let Some(registry) = plank_data::registry::static_registry("minecraft:sound_event") {
            suggest_resources(registry.entries.iter().copied(), &mut builder);
        }
        Ok(builder.build())
    })
}

/// One `sound` argument: executable, with the suggestion provider.
fn sound_node() -> Builder {
    argument("sound", IdentifierArgument).suggests_shared(available_sounds())
}

pub(super) fn register(registry: &mut CommandRegistry) {
    let mut playsound = literal("playsound").requires(Requirement::Level(LEVEL));
    let mut stopsound = literal("stopsound").requires(Requirement::Level(LEVEL));

    let mut sound = sound_node().runs(registry, |context, exec| {
        play_at(context, exec, "master", None, None, 1.0, 1.0, 0.0)
    });
    // One chain per source: the literal is executable and starts its own targets chain.
    for name in SOURCES {
        let chain = source_chain(registry, name);
        sound = sound.then(
            literal(name)
                .runs(registry, move |context, exec| {
                    play_at(context, exec, name, None, None, 1.0, 1.0, 0.0)
                })
                .then(chain),
        );
    }
    playsound = playsound.then(sound);

    let mut targets = argument("targets", EntityArgument::players());
    targets = targets
        .runs(registry, |context, exec| stop(context, exec, None, None))
        .then(
            literal("*").then(sound_node().runs(registry, |context, exec| {
                let sound = context.argument::<Identifier>("sound")?.clone();
                stop(context, exec, None, Some(&sound))
            })),
        );
    for name in SOURCES {
        targets = targets.then(
            literal(name)
                .runs(registry, move |context, exec| {
                    stop(context, exec, Some(name), None)
                })
                .then(sound_node().runs(registry, move |context, exec| {
                    let sound = context.argument::<Identifier>("sound")?.clone();
                    stop(context, exec, Some(name), Some(&sound))
                })),
        );
    }
    stopsound = stopsound.then(targets);

    registry.register(playsound);
    registry.register(stopsound);
}

/// The `targets` → `pos` → `volume` → `pitch` → `minVolume` chain of one source literal.
fn source_chain(registry: &mut CommandRegistry, source_name: &'static str) -> Builder {
    argument("targets", EntityArgument::players())
        .runs(registry, move |context, exec| {
            play_at(
                context,
                exec,
                source_name,
                Some("targets"),
                None,
                1.0,
                1.0,
                0.0,
            )
        })
        .then(
            argument("pos", Vec3Argument::vec3())
                .runs(registry, move |context, exec| {
                    play_at(
                        context,
                        exec,
                        source_name,
                        Some("targets"),
                        Some("pos"),
                        1.0,
                        1.0,
                        0.0,
                    )
                })
                .then(
                    argument("volume", float_min(0.0))
                        .runs(registry, move |context, exec| {
                            let volume = *context.argument::<f32>("volume")?;
                            play_at(
                                context,
                                exec,
                                source_name,
                                Some("targets"),
                                Some("pos"),
                                volume,
                                1.0,
                                0.0,
                            )
                        })
                        .then(
                            argument("pitch", float_range(0.0, 2.0))
                                .runs(registry, move |context, exec| {
                                    let volume = *context.argument::<f32>("volume")?;
                                    let pitch = *context.argument::<f32>("pitch")?;
                                    play_at(
                                        context,
                                        exec,
                                        source_name,
                                        Some("targets"),
                                        Some("pos"),
                                        volume,
                                        pitch,
                                        0.0,
                                    )
                                })
                                .then(argument("minVolume", float_range(0.0, 1.0)).runs(
                                    registry,
                                    move |context, exec| {
                                        let volume = *context.argument::<f32>("volume")?;
                                        let pitch = *context.argument::<f32>("pitch")?;
                                        let min_volume = *context.argument::<f32>("minVolume")?;
                                        play_at(
                                            context,
                                            exec,
                                            source_name,
                                            Some("targets"),
                                            Some("pos"),
                                            volume,
                                            pitch,
                                            min_volume,
                                        )
                                    },
                                )),
                        ),
                ),
        )
}

#[allow(
    clippy::too_many_arguments,
    reason = "one call site per node of vanilla's playsound tree"
)]
fn play_at(
    context: &Context,
    exec: &mut Exec<'_>,
    source_name: &str,
    targets_name: Option<&str>,
    pos_name: Option<&str>,
    volume: f32,
    pitch: f32,
    min_volume: f32,
) -> CommandOutcome {
    let sound = context.argument::<Identifier>("sound")?.clone();
    let sound_ref = sound_ref(&sound);
    let Some(source) = source(source_name) else {
        return Err(command_error_key_with(
            "argument.sound_source.invalid",
            Vec::new(),
        ));
    };
    let targets = match targets_name {
        Some(name) => players(context, exec, name)?,
        None => exec
            .source()
            .entity
            .and_then(|connection| StateWorld::new(exec.state()).player(connection))
            .into_iter()
            .collect(),
    };
    let pos = pos_name
        .map(|name| {
            let coordinates = *context.argument::<Coordinates>(name)?;
            let source = exec.source().clone();
            Ok::<Vec3, plank_brigadier::CommandSyntaxError>(
                coordinates.position(&source, &StateWorld::new(exec.state())),
            )
        })
        .transpose()?
        .unwrap_or_else(|| exec.source().pos);
    // `SoundEvent.getRange(volume)` of the variable-range event the command builds.
    let range = if volume > 1.0 {
        16.0 * f64::from(volume)
    } else {
        16.0
    };
    let max_dist_sqr = range * range;
    let source_level = exec.source().level;
    // One seed a command, shared by every hearer: the client picks the sound's variant by it.
    let seed = exec.state().block_changes.next_seed();
    let mut tracker: ResponseTracker<PlayerView> = ResponseTracker::new();
    for target in &targets {
        if target.level != source_level {
            continue;
        }
        let Some(player) = exec.state().players.get_mut(&target.connection) else {
            continue;
        };
        let here = player.pos();
        let (delta_x, delta_y, delta_z) = (pos.x - here.x, pos.y - here.y, pos.z - here.z);
        let dist_sqr = delta_x * delta_x + delta_y * delta_y + delta_z * delta_z;
        let (at, heard) = if dist_sqr > max_dist_sqr {
            if min_volume <= 0.0 {
                continue;
            }
            let distance = dist_sqr.sqrt();
            (
                Vec3::new(
                    here.x + delta_x / distance * 2.0,
                    here.y + delta_y / distance * 2.0,
                    here.z + delta_z / distance * 2.0,
                ),
                min_volume,
            )
        } else {
            (pos, volume)
        };
        player.send(&Sound {
            sound: sound_ref.clone(),
            source: VarInt(source),
            x: sound_coord(at.x),
            y: sound_coord(at.y),
            z: sound_coord(at.z),
            volume: heard,
            pitch,
            seed,
        });
        tracker.track(target.clone(), 1);
    }
    if tracker.changed() == 0 {
        return Err(command_error_key("commands.playsound.failed", Vec::new()));
    }
    let message = if let Some(only) = tracker.only_changed() {
        TextComponent::translatable(
            "commands.playsound.success.single",
            vec![
                TextComponent::text(sound.to_string()),
                only.display_name.clone(),
            ],
        )
    } else {
        TextComponent::translatable_with(
            "commands.playsound.success.multiple",
            vec![
                TextComponent::text(sound.to_string()).into(),
                i32::try_from(tracker.changed()).unwrap_or(i32::MAX).into(),
            ],
        )
    };
    exec.success(message, true);
    Ok(tracker.total().into())
}

fn stop(
    context: &Context,
    exec: &mut Exec<'_>,
    source_category: Option<&str>,
    sound: Option<&Identifier>,
) -> CommandOutcome {
    let source = source_category
        .map(|name| {
            source(name)
                .map(VarInt)
                .ok_or_else(|| command_error_key_with("argument.sound_source.invalid", Vec::new()))
        })
        .transpose()?;
    let sound_id = sound.cloned();
    let targets = players(context, exec, "targets")?;
    for target in &targets {
        if let Some(player) = exec.state().players.get_mut(&target.connection) {
            player.send(&StopSound {
                source,
                sound: sound_id.clone(),
            });
        }
    }
    let message = match (&source, &sound) {
        (Some(source), Some(name)) => TextComponent::translatable(
            "commands.stopsound.success.source.sound",
            vec![
                TextComponent::text(name.to_string()),
                TextComponent::text(source_name(source.0)),
            ],
        ),
        (Some(source), None) => TextComponent::translatable(
            "commands.stopsound.success.source.any",
            vec![TextComponent::text(source_name(source.0))],
        ),
        (None, Some(name)) => TextComponent::translatable(
            "commands.stopsound.success.sourceless.sound",
            vec![TextComponent::text(name.to_string())],
        ),
        (None, None) => {
            TextComponent::translatable("commands.stopsound.success.sourceless.any", Vec::new())
        }
    };
    exec.success(message, true);
    Ok(i32::try_from(targets.len()).unwrap_or(i32::MAX).into())
}

fn source_name(id: i32) -> &'static str {
    usize::try_from(id)
        .ok()
        .and_then(|index| SOURCES.get(index))
        .copied()
        .unwrap_or("master")
}

#[cfg(test)]
mod tests {
    use plank_protocol::packets::play::Sound;

    use super::super::kill::tests::{decoded, two};
    use super::super::setblock::test_support::{args, key, server};
    use super::*;

    /// `/playsound` takes every identifier in both versions and sends it as a direct
    /// variable-range holder (`PlaySoundCommand` has no unknown sound).
    #[test]
    fn every_sound_name_is_a_direct_holder() {
        for name in [
            "minecraft:entity.generic.explode",
            "minecraft:intentionally_empty",
            "custom:pack.sound",
        ] {
            let id = Identifier::parse(name).unwrap();
            assert_eq!(
                sound_ref(&id),
                SoundEventRef::Direct {
                    location: id,
                    fixed_range: None
                },
                "{name}"
            );
        }
    }

    /// Only players who can hear the sound are tracked: the return, the success
    /// count and the failure are the hearers' (volume 1 reaches 16 blocks; the far
    /// player hears nothing without a min volume and the clamped sound with one).
    #[test]
    fn only_hearers_are_counted() {
        for version in [
            plank_data::GameVersion::V26_3,
            plank_data::GameVersion::V26_4,
        ] {
            plank_data::game_data::with_version(version, || {
                let (mut server, bravo) = two();
                let stored = |server: &super::super::setblock::test_support::Server| {
                    server
                        .state
                        .scoreboard
                        .board
                        .score("result", "#res")
                        .map(|score| score.value)
                };
                server.run("scoreboard objectives add result dummy");
                server.run("teleport Bravo 100 -60 0");
                server.chats();
                bravo.0.lock().unwrap().clear();
                // Bravo is 100 blocks away: only Alex hears it, so the single form
                // names him and the stored result is 1.
                server.run("execute store result score #res result run playsound minecraft:entity.generic.explode master @a ~ ~ ~ 1 1");
                let alex_sounds = decoded::<Sound>(&server.alex).len();
                let bravo_sounds = decoded::<Sound>(&bravo).len();
                let chats = server.chats();
                assert_eq!(
                    key(&chats[0]),
                    "commands.playsound.success.single",
                    "{version}: {chats:?}"
                );
                assert_eq!(
                    args(&chats[0]),
                    ["minecraft:entity.generic.explode", "Alex"],
                    "{version}"
                );
                assert_eq!(stored(&server), Some(1), "{version}");
                assert_eq!(alex_sounds, 1, "{version}");
                assert_eq!(bravo_sounds, 0, "{version}");
                // Nobody in range of a far source: the too-far failure, success 0.
                server.run("execute store success score #res result run playsound minecraft:entity.generic.explode master @a ~-100 ~ ~ 1 1");
                let chats = server.chats();
                assert_eq!(
                    key(&chats[0]),
                    "commands.playsound.failed",
                    "{version}: {chats:?}"
                );
                assert_eq!(stored(&server), Some(0), "{version}");
                server.chats();
                // With a min volume the far player hears the clamped sound at his
                // position, at that volume: both players count.
                server
                    .run("playsound minecraft:entity.generic.explode master @a ~-100 ~ ~ 1 1 0.5");
                let heard = decoded::<Sound>(&bravo);
                let chats = server.chats();
                assert_eq!(
                    key(&chats[0]),
                    "commands.playsound.success.multiple",
                    "{version}: {chats:?}"
                );
                assert_eq!(
                    args(&chats[0]),
                    ["minecraft:entity.generic.explode", "2"],
                    "{version}"
                );
                assert_eq!(heard.len(), 1, "{version}: {heard:?}");
                assert!((heard[0].volume - 0.5).abs() < 1e-6, "{version}: {heard:?}");
            });
        }
    }

    /// Every hearer of one `/playsound` gets the same seed, and the next command another.
    #[test]
    fn a_command_draws_one_seed_for_all_hearers() {
        let (mut server, bravo) = two();
        server.alex.0.lock().unwrap().clear();
        bravo.0.lock().unwrap().clear();
        let mut seeds = Vec::new();
        for _ in 0..2 {
            server.run("playsound minecraft:ambient.cave master @a ~ ~ ~");
            let alex = decoded::<Sound>(&server.alex);
            let other = decoded::<Sound>(&bravo);
            assert_eq!((alex.len(), other.len()), (1, 1));
            assert_eq!(alex[0].seed, other[0].seed);
            seeds.push(alex[0].seed);
            server.alex.0.lock().unwrap().clear();
            bravo.0.lock().unwrap().clear();
        }
        assert_ne!(seeds[0], seeds[1]);
    }

    /// A sound at the source with no targets argument reaches the source player.
    #[test]
    fn near_sound_still_plays() {
        let mut server = server();
        server.run("playsound minecraft:entity.generic.explode master");
        assert_eq!(decoded::<Sound>(&server.alex).len(), 1);
        assert_eq!(server.only_key(), "commands.playsound.success.single");
    }
}
