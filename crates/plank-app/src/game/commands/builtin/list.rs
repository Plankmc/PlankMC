//! `/list [uuids]` (level 0; vanilla `ListPlayersCommand`).
//!
//! `commands.list.players` with the player count, `max-players` and the players in join
//! order (`ComponentUtils.formatList`: grey `, ` separators): display names, or with `uuids`
//! `commands.list.nameAndId` (name, UUID). Sent to the source only; the result is the count.

use plank_brigadier::literal;
use plank_types::TextComponent;
use plank_types::text::{NamedColor, TextColor};

use crate::game::chat;
use crate::game::commands::{BuilderExt, CommandRegistry, CommandResult, Exec};

pub(super) fn register(registry: &mut CommandRegistry) {
    let uuids = literal("uuids").runs(registry, |_, exec| Ok(list(exec, true)));
    let node = literal("list")
        .runs(registry, |_, exec| Ok(list(exec, false)))
        .then(uuids);
    registry.register(node);
}

fn list(exec: &mut Exec<'_>, uuids: bool) -> CommandResult {
    let state = exec.state();
    let mut players: Vec<_> = state.players.values().collect();
    // `PlayerList.getPlayers()` is in join order; entity ids grow with each join.
    players.sort_by_key(|player| player.entity_id());
    let names: Vec<TextComponent> = players
        .iter()
        .map(|player| {
            if uuids {
                TextComponent::translatable(
                    "commands.list.nameAndId",
                    vec![
                        TextComponent::text(player.name()),
                        TextComponent::text(player.uuid().to_string()),
                    ],
                )
            } else {
                let base = chat::display_name(player.name(), player.uuid());
                match crate::game::scoreboard::team_for_holder(
                    &state.scoreboard.board,
                    player.name(),
                ) {
                    Some(team) => crate::game::scoreboard::apply_team_format(
                        &base,
                        TextComponent::text(player.name()),
                        &team,
                    ),
                    None => base,
                }
            }
        })
        .collect();
    let count = i32::try_from(names.len()).unwrap_or(i32::MAX);
    let max = state.settings.max_players;
    let message = TextComponent::translatable_with(
        "commands.list.players",
        vec![
            count.into(),
            i32::try_from(max).unwrap_or(i32::MAX).into(),
            format_list(names).into(),
        ],
    );
    exec.success(message, false);
    count.into()
}

/// `ComponentUtils.formatList(values, DEFAULT_SEPARATOR)`: empty text for none, the only value
/// itself, else an empty text holding the values separated by grey `, `.
pub(crate) fn format_list(values: Vec<TextComponent>) -> TextComponent {
    if values.len() <= 1 {
        return values
            .into_iter()
            .next()
            .unwrap_or_else(|| TextComponent::text(""));
    }
    let separator = TextComponent::text(", ").color(TextColor::Named(NamedColor::Gray));
    let mut result = TextComponent::text("");
    for (index, value) in values.into_iter().enumerate() {
        if index > 0 {
            result = result.append(separator.clone());
        }
        result = result.append(value);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::commands::render_english;

    #[test]
    fn lists_format_like_vanilla() {
        assert_eq!(format_list(vec![]), TextComponent::text(""));
        assert_eq!(
            format_list(vec![TextComponent::text("A")]),
            TextComponent::text("A")
        );
        let three = format_list(vec![
            TextComponent::text("A"),
            TextComponent::text("B"),
            TextComponent::text("C"),
        ]);
        assert_eq!(render_english(&three), "A, B, C");
        assert_eq!(three.extra.len(), 5);
        assert_eq!(
            three.extra[1].style.color,
            Some(TextColor::Named(NamedColor::Gray))
        );
    }
}
