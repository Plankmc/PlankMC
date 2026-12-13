//! `/worldborder` (level 2; vanilla `WorldBorderCommand`): the border of the source's level.
//!
//! * `add <distance> [time]` / `set <distance> [time]`: the new diameter (at least 1, at most
//!   59,999,968), moving over `time` ticks when given. Errors: `set.failed.nochange` (already
//!   that size), `.small`, `.big`. Messages: `set.grow` / `set.shrink` (formatted size,
//!   seconds) or `set.immediate`; the result is the size change truncated to an int.
//! * `center <pos>`: the centre (`vec2`), `center.failed` when unchanged and `set.failed.far`
//!   beyond ±29,999,984; `center.success` (both coordinates to two decimals).
//! * `damage amount <damagePerBlock>` / `damage buffer <distance>`: the damage per block and
//!   the safe zone; `.failed` when unchanged, else the success message. The result is the
//!   value truncated to an int.
//! * `warning distance <distance>` / `warning time <time>`: `.failed` when unchanged, else
//!   the success message (blocks, or seconds for ticks); the result is the value.
//! * `get`: `worldborder.get` with the size to no decimals; the result is `floor(size + 0.5)`.
//!
//! Every change except damage and safe zone is broadcast to the level's players as its
//! packet. Formatted numbers follow Java's `String.format(Locale.ROOT, ...)`.

use plank_brigadier::arguments::{double_range, get_double, get_float, get_integer, integer_min, float_min};
use plank_brigadier::{Requirement, argument, literal};
use plank_types::TextComponent;
use plank_types::text::TranslationArg;

use crate::game::commands::arguments::{Coordinates, TimeArgument, Vec2Argument};
use crate::game::commands::world_impl::StateWorld;
use crate::game::commands::{
    Builder, BuilderExt, CommandOutcome, CommandRegistry, CommandResult, Exec,
    command_error_key, command_error_key_with,
};
use crate::game::world::World;
use plank_game::world::border::MAX_SIZE;

/// `Commands.LEVEL_GAMEMASTERS`.
const LEVEL: u8 = 2;

pub(super) fn register(registry: &mut CommandRegistry) {
    let distance = || argument("distance", double_range(-MAX_SIZE, MAX_SIZE));
    let time = || argument("time", TimeArgument::with_minimum(0));
    let add = literal("add")
        .then(
            distance()
                .runs(registry, |context, exec| {
                    add_size(exec, get_double(context, "distance")?)
                })
                .then(time().runs(registry, |context, exec| {
                    let border = border_of(exec);
                    add_size_with(
                        exec,
                        get_double(context, "distance")?,
                        border.lerp_time() + i64::from(get_integer(context, "time")?),
                    )
                })),
        );
    let set = literal("set").then(
        distance()
            .runs(registry, |context, exec| {
                set_size(exec, get_double(context, "distance")?, 0)
            })
            .then(time().runs(registry, |context, exec| {
                set_size(
                    exec,
                    get_double(context, "distance")?,
                    i64::from(get_integer(context, "time")?),
                )
            })),
    );
    let center = literal("center").then(
        argument("pos", Vec2Argument::vec2()).runs(registry, |context, exec| {
            let source = context.source().clone();
            let world = StateWorld::new(exec.state());
            let (x, z) = context
                .argument::<Coordinates>("pos")?
                .horizontal(&source, &world);
            set_center(exec, f64::from(x), f64::from(z))
        }),
    );
    let damage = literal("damage")
        .then(
            literal("amount").then(argument("damagePerBlock", float_min(0.0)).runs(
                registry,
                |context, exec| set_damage_amount(exec, get_float(context, "damagePerBlock")?),
            )),
        )
        .then(
            literal("buffer").then(argument("distance", float_min(0.0)).runs(
                registry,
                |context, exec| set_damage_buffer(exec, get_float(context, "distance")?),
            )),
        );
    let get = literal("get").runs(registry, |_, exec| Ok(get_size(exec)));
    let warning = literal("warning")
        .then(
            literal("distance").then(argument("distance", integer_min(0)).runs(
                registry,
                |context, exec| set_warning_distance(exec, get_integer(context, "distance")?),
            )),
        )
        .then(
            literal("time").then(argument("time", TimeArgument::with_minimum(0)).runs(
                registry,
                |context, exec| set_warning_time(exec, get_integer(context, "time")?),
            )),
        );
    let node: Builder = literal("worldborder")
        .requires(Requirement::Level(LEVEL))
        .then(add)
        .then(set)
        .then(center)
        .then(damage)
        .then(get)
        .then(warning);
    registry.register(node);
}

/// A Java-style `String.format(Locale.ROOT, "%.<places>f", value)` (`HALF_UP` rounding, as
/// Java's formatter does).
fn java_format(value: f64, places: usize) -> String {
    use std::fmt::Write as _;

    let factor = 10f64.powi(i32::try_from(places).unwrap_or(0));
    let scaled = value * factor;
    let rounded = if scaled >= 0.0 {
        (scaled + 0.5).floor()
    } else {
        (scaled - 0.5).ceil()
    };
    let negative = rounded < 0.0;
    let magnitude = rounded.abs();
    let integer = (magnitude / factor).floor();
    let fraction = (magnitude - integer * factor).round();
    let mut text = String::new();
    if negative {
        text.push('-');
    }
    let _ = write!(text, "{integer:.0}");
    if places > 0 {
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let fraction = fraction as u64;
        text.push('.');
        let _ = write!(text, "{fraction:0places$}");
    }
    text
}

/// The border of the level worked on (commands run in the source's level).
fn border_of(exec: &mut Exec<'_>) -> plank_game::world::WorldBorder {
    let level = exec.source().level;
    exec.state()
        .level_world(level)
        .map_or_else(plank_game::world::WorldBorder::new, World::border)
}

/// `formatTicksToSeconds`: `"%.2f"` of ticks / 20.
fn seconds(ticks: i64) -> String {
    #[allow(clippy::cast_precision_loss, reason = "Java divides the long as a double")]
    java_format(ticks as f64 / 20.0, 2)
}

fn text(value: &str) -> TextComponent {
    TextComponent::text(value.to_owned())
}

fn add_size(exec: &mut Exec<'_>, distance: f64) -> CommandOutcome {
    let current = border_of(exec).size();
    set_size(exec, current + distance, 0)
}

fn add_size_with(exec: &mut Exec<'_>, distance: f64, ticks: i64) -> CommandOutcome {
    let current = border_of(exec).size();
    set_size(exec, current + distance, ticks)
}

/// `setSize(source, distance, ticks)`.
#[allow(clippy::float_cmp, reason = "vanilla compares the sizes exactly")]
fn set_size(exec: &mut Exec<'_>, distance: f64, ticks: i64) -> CommandOutcome {
    let level = exec.source().level;
    let current = border_of(exec).size();
    if current == distance {
        return Err(command_error_key(
            "commands.worldborder.set.failed.nochange",
            Vec::new(),
        ));
    }
    if distance < 1.0 {
        return Err(command_error_key(
            "commands.worldborder.set.failed.small",
            Vec::new(),
        ));
    }
    if distance > MAX_SIZE {
        return Err(command_error_key_with(
            "commands.worldborder.set.failed.big",
            vec![TranslationArg::Float(5.999_997e7_f32)],
        ));
    }
    let game_time = exec.state().game_time();
    let change = {
        let Some(world) = exec.state().level_world_mut(level) else {
            return Ok(0.into());
        };
        let border = &mut world.chunks.world_border;
        if ticks > 0 {
            border.lerp_size_between(current, distance, ticks, game_time)
        } else {
            border.set_size(distance)
        }
    };
    exec.state().broadcast_border(level, change);
    let formatted = java_format(distance, 1);
    let message = if ticks > 0 {
        let key = if distance > current {
            "commands.worldborder.set.grow"
        } else {
            "commands.worldborder.set.shrink"
        };
        TextComponent::translatable(key, vec![text(&formatted), text(&seconds(ticks))])
    } else {
        TextComponent::translatable("commands.worldborder.set.immediate", vec![text(&formatted)])
    };
    exec.success(message, true);
    #[allow(
        clippy::cast_possible_truncation,
        reason = "Java's double-to-int cast of the change"
    )]
    Ok(((distance - current) as i32).into())
}

#[allow(clippy::float_cmp, reason = "vanilla compares the centres exactly")]
fn set_center(exec: &mut Exec<'_>, x: f64, z: f64) -> CommandOutcome {
    let level = exec.source().level;
    let border = border_of(exec);
    if border.center_x() == x && border.center_z() == z {
        return Err(command_error_key(
            "commands.worldborder.center.failed",
            Vec::new(),
        ));
    }
    if x.abs() > plank_game::world::border::MAX_CENTER_COORDINATE
        || z.abs() > plank_game::world::border::MAX_CENTER_COORDINATE
    {
        return Err(command_error_key_with(
            "commands.worldborder.set.failed.far",
            vec![TranslationArg::Double(
                plank_game::world::border::MAX_CENTER_COORDINATE,
            )],
        ));
    }
    let change = {
        let Some(world) = exec.state().level_world_mut(level) else {
            return Ok(0.into());
        };
        world.chunks.world_border.set_center(x, z)
    };
    exec.state().broadcast_border(level, change);
    exec.success(
        TextComponent::translatable(
            "commands.worldborder.center.success",
            vec![text(&java_format(x, 2)), text(&java_format(z, 2))],
        ),
        true,
    );
    Ok(0.into())
}

#[allow(clippy::float_cmp, reason = "vanilla compares the damage exactly")]
fn set_damage_amount(exec: &mut Exec<'_>, damage: f32) -> CommandOutcome {
    let border = border_of(exec);
    let damage = f64::from(damage);
    if border.damage_per_block() == damage {
        return Err(command_error_key(
            "commands.worldborder.damage.amount.failed",
            Vec::new(),
        ));
    }
    let level = exec.source().level;
    if let Some(world) = exec.state().level_world_mut(level) {
        world.chunks.world_border.set_damage_per_block(damage);
    }
    exec.success(
        TextComponent::translatable(
            "commands.worldborder.damage.amount.success",
            vec![text(&java_format(damage, 2))],
        ),
        true,
    );
    #[allow(
        clippy::cast_possible_truncation,
        reason = "Java's float-to-int cast"
    )]
    Ok((damage as i32).into())
}

#[allow(clippy::float_cmp, reason = "vanilla compares the safe zone exactly")]
fn set_damage_buffer(exec: &mut Exec<'_>, distance: f32) -> CommandOutcome {
    let border = border_of(exec);
    let distance = f64::from(distance);
    if border.safe_zone() == distance {
        return Err(command_error_key(
            "commands.worldborder.damage.buffer.failed",
            Vec::new(),
        ));
    }
    let level = exec.source().level;
    if let Some(world) = exec.state().level_world_mut(level) {
        world.chunks.world_border.set_safe_zone(distance);
    }
    exec.success(
        TextComponent::translatable(
            "commands.worldborder.damage.buffer.success",
            vec![text(&java_format(distance, 2))],
        ),
        true,
    );
    #[allow(
        clippy::cast_possible_truncation,
        reason = "Java's float-to-int cast"
    )]
    Ok((distance as i32).into())
}

fn set_warning_distance(exec: &mut Exec<'_>, distance: i32) -> CommandOutcome {
    let border = border_of(exec);
    if border.warning_blocks() == distance {
        return Err(command_error_key(
            "commands.worldborder.warning.distance.failed",
            Vec::new(),
        ));
    }
    let level = exec.source().level;
    let change = {
        let Some(world) = exec.state().level_world_mut(level) else {
            return Ok(0.into());
        };
        world.chunks.world_border.set_warning_blocks(distance)
    };
    exec.state().broadcast_border(level, change);
    exec.success(
        TextComponent::translatable_with(
            "commands.worldborder.warning.distance.success",
            vec![distance.into()],
        ),
        true,
    );
    Ok(distance.into())
}

fn set_warning_time(exec: &mut Exec<'_>, ticks: i32) -> CommandOutcome {
    let border = border_of(exec);
    if border.warning_time() == ticks {
        return Err(command_error_key(
            "commands.worldborder.warning.time.failed",
            Vec::new(),
        ));
    }
    let level = exec.source().level;
    let change = {
        let Some(world) = exec.state().level_world_mut(level) else {
            return Ok(0.into());
        };
        world.chunks.world_border.set_warning_time(ticks)
    };
    exec.state().broadcast_border(level, change);
    exec.success(
        TextComponent::translatable(
            "commands.worldborder.warning.time.success",
            vec![text(&seconds(i64::from(ticks)))],
        ),
        true,
    );
    Ok(ticks.into())
}

fn get_size(exec: &mut Exec<'_>) -> CommandResult {
    let size = border_of(exec).size();
    exec.success(
        TextComponent::translatable("commands.worldborder.get", vec![text(&java_format(size, 0))]),
        false,
    );
    #[allow(
        clippy::cast_possible_truncation,
        reason = "Mth.floor saturates like the cast"
    )]
    let result = (size + 0.5).floor() as i32;
    result.into()
}
