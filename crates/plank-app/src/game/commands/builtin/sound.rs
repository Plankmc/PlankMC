//! `/playsound` and `/stopsound` (level 2; vanilla `PlaySoundCommand`, `StopSoundCommand`).
//!
//! A sound is a `minecraft:sound_event` registry entry sent to every target player at the
//! source position (or a given one), with a source category, volume and pitch. Stopping
//! removes every sound, one category, one sound, or one sound of one category.

use plank_brigadier::arguments::{float_range, word};
use plank_brigadier::{Requirement, argument, literal};
use plank_protocol::packets::play::block::{sound_coord, sound_source};
use plank_protocol::packets::play::{Sound, SoundEventRef, StopSound};
use plank_protocol::types::VarInt;
use plank_types::Vec3;
use plank_types::{Identifier, TextComponent};

use super::admin_common::players;
use crate::game::commands::arguments::{Coordinates, EntityArgument, Vec3Argument};
use crate::game::commands::world_impl::StateWorld;
use crate::game::commands::{
    BuilderExt, CommandOutcome, CommandRegistry, Context, Exec, command_error_key_with,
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
        "players" => sound_source::PLAYERS,
        "ambient" => sound_source::AMBIENT,
        "voice" => sound_source::VOICE,
        "ui" => sound_source::UI,
        _ => return None,
    })
}

/// The source category names, in registry order.
pub(crate) const SOURCES: [&str; 11] = [
    "master", "music", "record", "weather", "block", "hostile", "neutral", "players", "ambient",
    "voice", "ui",
];

fn sound_ref(name: &str) -> Option<SoundEventRef> {
    let registry = plank_data::registry::static_registry("minecraft:sound_event")?;
    registry
        .id_of(name)
        .and_then(|id| i32::try_from(id).ok())
        .map(SoundEventRef::Registry)
}

pub(super) fn register(registry: &mut CommandRegistry) {
    let min_volume =
        argument("minVolume", float_range(0.0, 1.0)).runs(registry, |context, exec| {
            let min_volume = *context.argument::<f32>("minVolume")?;
            play(context, exec, min_volume)
        });
    let pitch = argument("pitch", float_range(0.5, 2.0)).runs(registry, |context, exec| {
        let pitch = *context.argument::<f32>("pitch")?;
        play_at(context, exec, None, 1.0, pitch, 1.0)
    });
    let volume = argument("volume", float_range(0.0, 1.0)).runs(registry, |context, exec| {
        let volume = *context.argument::<f32>("volume")?;
        play_at(context, exec, None, volume, 1.0, 1.0)
    });
    let pos = argument("pos", Vec3Argument::new(false)).runs(registry, |context, exec| {
        let source = exec.source().clone();
        let pos = context
            .argument::<Coordinates>("pos")?
            .position(&source, &StateWorld::new(exec.state()));
        play_at(context, exec, Some(pos), 1.0, 1.0, 1.0)
    });
    let target = argument("targets", EntityArgument::players())
        .then(pos)
        .then(volume)
        .then(pitch)
        .then(min_volume);
    let playsound = literal("playsound")
        .requires(Requirement::Level(LEVEL))
        .then(argument("sound", word()).then(argument("source", word()).then(target)));

    let stopsound_sound = argument("sound", word()).runs(registry, |context, exec| {
        let sound = context.argument::<String>("sound")?.clone();
        stop(context, exec, Some(sound))
    });
    let stopsound_source = argument("source", word())
        .runs(registry, |context, exec| stop(context, exec, None))
        .then(stopsound_sound);
    let stopsound = literal("stopsound")
        .requires(Requirement::Level(LEVEL))
        .then(argument("targets", EntityArgument::players()).then(stopsound_source));

    registry.register(playsound);
    registry.register(stopsound);
}

fn play(context: &Context, exec: &mut Exec<'_>, min_volume: f32) -> CommandOutcome {
    play_at(context, exec, None, 1.0, 1.0, min_volume)
}

fn play_at(
    context: &Context,
    exec: &mut Exec<'_>,
    pos: Option<Vec3>,
    volume: f32,
    pitch: f32,
    min_volume: f32,
) -> CommandOutcome {
    let sound = context.argument::<String>("sound")?.clone();
    let source_category = context.argument::<String>("source")?.clone();
    let Some(sound_ref) = sound_ref(&sound) else {
        return Err(command_error_key_with(
            "argument.sound.invalid",
            vec![TextComponent::text(sound).into()],
        ));
    };
    let Some(source) = source(&source_category) else {
        return Err(command_error_key_with(
            "argument.sound_source.invalid",
            Vec::new(),
        ));
    };
    let targets = players(context, exec, "targets")?;
    let origin = pos.unwrap_or_else(|| exec.source().pos);
    let mut played = 0;
    for target in &targets {
        let Some(player) = exec.state().players.get_mut(&target.connection) else {
            continue;
        };
        // A target farther than one block from the source hears at least `minVolume`.
        let distance = player.pos().distance_squared(origin).sqrt();
        let heard = if distance > 1.0 {
            volume.max(min_volume)
        } else {
            volume
        };
        player.send(&Sound {
            sound: sound_ref.clone(),
            source: VarInt(source),
            x: sound_coord(origin.x),
            y: sound_coord(origin.y),
            z: sound_coord(origin.z),
            volume: heard,
            pitch,
            seed: 0,
        });
        played += 1;
    }
    let message = match targets.as_slice() {
        [only] => TextComponent::translatable(
            "commands.playsound.success.single",
            vec![TextComponent::text(sound), only.display_name.clone()],
        ),
        _ => TextComponent::translatable_with(
            "commands.playsound.success.multiple",
            vec![TextComponent::text(sound).into(), played.into()],
        ),
    };
    exec.success(message, true);
    Ok(played.into())
}

fn stop(context: &Context, exec: &mut Exec<'_>, sound: Option<String>) -> CommandOutcome {
    let source = context
        .argument::<String>("source")
        .ok()
        .map(|name| {
            self::source(name)
                .map(VarInt)
                .ok_or_else(|| command_error_key_with("argument.sound_source.invalid", Vec::new()))
        })
        .transpose()?;
    let sound = sound
        .map(|name| {
            sound_ref(&name)
                .map(|sound| (name.clone(), sound))
                .ok_or_else(|| {
                    command_error_key_with(
                        "argument.sound.invalid",
                        vec![TextComponent::text(name).into()],
                    )
                })
        })
        .transpose()?;
    let sound_id = sound
        .as_ref()
        .map(|(name, _)| {
            Identifier::parse(name).map_err(|_| {
                command_error_key_with(
                    "argument.sound.invalid",
                    vec![TextComponent::text(name.clone()).into()],
                )
            })
        })
        .transpose()?;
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
        (Some(source), Some((name, _))) => TextComponent::translatable(
            "commands.stopsound.success.source.sound",
            vec![
                TextComponent::text(name.clone()),
                TextComponent::text(source_name(source.0)),
            ],
        ),
        (Some(source), None) => TextComponent::translatable(
            "commands.stopsound.success.source.any",
            vec![TextComponent::text(source_name(source.0))],
        ),
        (None, Some((name, _))) => TextComponent::translatable(
            "commands.stopsound.success.sourceless.sound",
            vec![TextComponent::text(name.clone())],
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
