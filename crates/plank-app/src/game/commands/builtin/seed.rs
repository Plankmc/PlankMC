//! `/seed` (level 2 on a dedicated server; vanilla `SeedCommand`): `commands.seed.success`
//! with the seed as a copy-to-clipboard text (`ComponentUtils.copyOnClickText`), to the
//! source only. The result is the seed narrowed to `int`.

use plank_brigadier::{Requirement, literal};
use plank_types::TextComponent;
use plank_types::text::{ClickEvent, HoverEvent, NamedColor, TextColor};

use crate::game::commands::{BuilderExt, CommandRegistry};

/// `Commands.LEVEL_GAMEMASTERS` (dedicated servers check permissions).
const LEVEL: u8 = 2;

pub(super) fn register(registry: &mut CommandRegistry) {
    let node = literal("seed")
        .requires(Requirement::Level(LEVEL))
        .runs(registry, |_, exec| {
            let seed = exec.state().seed();
            exec.success(
                TextComponent::translatable(
                    "commands.seed.success",
                    vec![copy_on_click_text(&seed.to_string())],
                ),
                false,
            );
            // Java's `(int) seed`.
            #[allow(clippy::cast_possible_truncation)]
            let result = seed as i32;
            Ok(result.into())
        });
    registry.register(node);
}

/// `ComponentUtils.copyOnClickText`: `chat.square_brackets` around a green literal that
/// copies itself on click, shows `chat.copy.click` on hover and inserts itself on
/// shift-click.
pub(crate) fn copy_on_click_text(text: &str) -> TextComponent {
    let inner = TextComponent::text(text)
        .color(TextColor::Named(NamedColor::Green))
        .click(ClickEvent::CopyToClipboard(text.to_owned()))
        .hover(HoverEvent::ShowText(Box::new(TextComponent::translatable(
            "chat.copy.click",
            vec![],
        ))))
        .insertion(text);
    TextComponent::translatable("chat.square_brackets", vec![inner])
}
