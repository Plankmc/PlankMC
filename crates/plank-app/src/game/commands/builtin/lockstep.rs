//! `/lockstep` (test only, ADR 0029): registered only when `ServerSettings::lockstep` is set.
//! See `game/lockstep.rs` for the sub-commands.

use plank_brigadier::arguments::{
    get_integer, get_long, get_string, integer, integer_range, long_arg, word,
};
use plank_brigadier::{Requirement, argument, literal};
use plank_types::TextComponent;

use crate::game::commands::{BuilderExt, CommandRegistry, CommandResult, Exec};

/// `Commands.LEVEL_OWNERS`.
const LEVEL: u8 = 4;

fn reply(exec: &mut Exec<'_>, result: Result<String, &'static str>) -> CommandResult {
    match result {
        Ok(text) => {
            exec.success(TextComponent::text(text), false);
            1.into()
        }
        Err(text) => {
            exec.success(TextComponent::text(format!("error: {text}")), false);
            0.into()
        }
    }
}

pub(in crate::game) fn register(registry: &mut CommandRegistry) {
    let init = literal("init").runs(registry, |_, exec| {
        let result = exec.state().lockstep_init().map(|()| "init".to_owned());
        Ok(reply(exec, result))
    });
    let status = literal("status").runs(registry, |_, exec| {
        let text = exec.state().lockstep_status();
        Ok(reply(exec, Ok(text)))
    });
    let seed = literal("seed").then(argument("seed", long_arg()).runs(
        registry,
        |context, exec| {
            let seed = get_long(context, "seed")?;
            let result = exec
                .state()
                .lockstep_seed(seed)
                .map(|()| "seeded".to_owned());
            Ok(reply(exec, result))
        },
    ));
    let levelstate = literal("levelstate").runs(registry, |_, exec| {
        let result = exec.state().lockstep_level_state();
        Ok(reply(exec, result))
    });
    let force = literal("force").then(argument("x1", integer()).then(
        argument("z1", integer()).then(argument("x2", integer()).then(
            argument("z2", integer()).runs(registry, |context, exec| {
                let x1 = get_integer(context, "x1")?;
                let z1 = get_integer(context, "z1")?;
                let x2 = get_integer(context, "x2")?;
                let z2 = get_integer(context, "z2")?;
                let result = exec
                    .state()
                    .lockstep_force(x1, z1, x2, z2)
                    .map(|n| format!("forced {n}"));
                Ok(reply(exec, result))
            }),
        )),
    ));
    let begin = literal("begin").then(argument("seed", long_arg()).then(
        argument("ticks", integer_range(1, 1_000_000)).then(argument("name", word()).runs(
            registry,
            |context, exec| {
                let seed = get_long(context, "seed")?;
                let ticks = u32::try_from(get_integer(context, "ticks")?).unwrap_or(1);
                let name = get_string(context, "name")?;
                let result = exec
                    .state()
                    .lockstep_begin(seed, ticks, &name)
                    .map(|()| format!("begun {name}"));
                Ok(reply(exec, result))
            },
        )),
    ));
    let node = literal("lockstep")
        .requires(Requirement::Level(LEVEL))
        .then(init)
        .then(status)
        .then(seed)
        .then(levelstate)
        .then(force)
        .then(begin);
    registry.register(node);
}
