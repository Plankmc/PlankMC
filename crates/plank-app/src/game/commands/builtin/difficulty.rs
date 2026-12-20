//! `/difficulty [peaceful|easy|normal|hard]` (level 2; vanilla `DifficultyCommand`).
//!
//! * `difficulty`: `commands.difficulty.query` with the difficulty's display name, to the
//!   source only; the result is the difficulty id.
//! * `difficulty <d>`: the same difficulty (of the source's level, Paper's per-level
//!   difficulty) fails with `commands.difficulty.failure`; otherwise that level's
//!   difficulty is set ignoring the lock (`setDifficulty(level, d, true)`; hardcore worlds
//!   stay hard) and `commands.difficulty.success` is broadcast. The result is 0.

use plank_brigadier::{Requirement, literal};
use plank_types::{Difficulty, TextComponent};

use crate::game::commands::{BuilderExt, CommandOutcome, CommandRegistry, Exec, command_error_key};

/// `Commands.LEVEL_GAMEMASTERS`.
const LEVEL: u8 = 2;

/// `Difficulty.values()`, in id order.
const DIFFICULTIES: [Difficulty; 4] = [
    Difficulty::Peaceful,
    Difficulty::Easy,
    Difficulty::Normal,
    Difficulty::Hard,
];

pub(super) fn register(registry: &mut CommandRegistry) {
    let mut node = literal("difficulty");
    for difficulty in DIFFICULTIES {
        let child = literal(difficulty.name()).runs(registry, move |_, exec| set(exec, difficulty));
        node = node.then(child);
    }
    let node = node
        .requires(Requirement::Level(LEVEL))
        .runs(registry, |_, exec| {
            let difficulty = exec.state().difficulty();
            exec.success(
                TextComponent::translatable(
                    "commands.difficulty.query",
                    vec![display_name(difficulty)],
                ),
                false,
            );
            Ok(i32::from(difficulty.id()).into())
        });
    registry.register(node);
}

/// `Difficulty.getDisplayName()`: `options.difficulty.<name>`.
pub(crate) fn display_name(difficulty: Difficulty) -> TextComponent {
    TextComponent::translatable(format!("options.difficulty.{}", difficulty.name()), vec![])
}

fn set(exec: &mut Exec<'_>, difficulty: Difficulty) -> CommandOutcome {
    if exec.state().difficulty() == difficulty {
        return Err(command_error_key(
            "commands.difficulty.failure",
            vec![display_name(difficulty)],
        ));
    }
    exec.state().set_difficulty(difficulty, true);
    exec.success(
        TextComponent::translatable(
            "commands.difficulty.success",
            vec![display_name(difficulty)],
        ),
        true,
    );
    Ok(0.into())
}
