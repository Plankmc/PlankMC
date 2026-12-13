//! `/locate poi <poi>` (level 2; vanilla `LocateCommand`).
//!
//! Searches the source level's point-of-interest index within 256 blocks of the source
//! position, any occupancy, and reports the closest record of the type with
//! `commands.locate.poi.success` (the type, the coordinates, the horizontal distance) or
//! `commands.locate.poi.not_found`.
//!
//! `/locate structure` and `/locate biome` are not registered yet: they need the world
//! generator (structure placement and the biome source), which the `ChunkGenerator` port does
//! not expose.

use plank_brigadier::{Requirement, argument, literal};
use plank_game::village::poi::{Occupancy, PoiKind};
use plank_game::world::BlockWorld;
use plank_types::text::TranslationArg;
use plank_types::text::{ClickEvent, HoverEvent, NamedColor, TextColor};
use plank_types::{BlockPos, Identifier, TextComponent};

use crate::game::commands::arguments::{ResourceArgument, ResourceRef};
use crate::game::commands::{
    BuilderExt, CommandOutcome, CommandRegistry, Context, Exec, command_error_key_with,
};

/// `Commands.LEVEL_GAMEMASTERS`.
const LEVEL: u8 = 2;

/// `LocateCommand.POI_SEARCH_RADIUS`.
const POI_SEARCH_RADIUS: i32 = 256;

pub(super) fn register(registry: &mut CommandRegistry) {
    let Ok(poi_types) = Identifier::minecraft("point_of_interest_type") else {
        return;
    };
    let poi = argument("poi", ResourceArgument::new(poi_types))
        .runs(registry, |context, exec| locate_poi(context, exec));
    let node = literal("locate")
        .requires(Requirement::Level(LEVEL))
        .then(literal("poi").then(poi));
    registry.register(node);
}

fn locate_poi(context: &Context, exec: &mut Exec<'_>) -> CommandOutcome {
    let id = context.argument::<ResourceRef>("poi")?.id.clone();
    let printable = id.to_string();
    let Some(kind) = PoiKind::from_name(id.as_str()) else {
        return Err(not_found(&printable));
    };
    let source = exec.source().clone();
    let origin = source.pos;
    #[allow(clippy::cast_possible_truncation)] // vanilla floors to an int too
    let center = BlockPos::new(
        origin.x.floor() as i32,
        origin.y.floor() as i32,
        origin.z.floor() as i32,
    );
    let found = exec.state().level_blocks().poi_find_closest(
        kind,
        center,
        POI_SEARCH_RADIUS,
        Occupancy::Any,
    );
    let Some(pos) = found else {
        return Err(not_found(&printable));
    };
    let dx = f64::from(pos.x - center.x);
    let dz = f64::from(pos.z - center.z);
    #[allow(clippy::cast_possible_truncation)] // vanilla floors the distance
    let distance = (dx * dx + dz * dz).sqrt().floor() as i32;
    exec.success(
        TextComponent::translatable_with(
            "commands.locate.poi.success",
            vec![
                TranslationArg::Component(TextComponent::text(printable)),
                TranslationArg::Component(coordinates(pos)),
                TranslationArg::Int(distance),
            ],
        ),
        false,
    );
    Ok(distance.into())
}

/// `commands.locate.poi.not_found` (the requested name).
fn not_found(name: &str) -> plank_brigadier::CommandSyntaxError {
    command_error_key_with(
        "commands.locate.poi.not_found",
        vec![TranslationArg::Component(TextComponent::text(
            name.to_owned(),
        ))],
    )
}

/// The green `[x, ~, z]` coordinates with a click to teleport and a hover tooltip.
fn coordinates(pos: BlockPos) -> TextComponent {
    let inner = TextComponent::translatable_with(
        "chat.coordinates",
        vec![
            TranslationArg::Int(pos.x),
            TranslationArg::Component(TextComponent::text("~")),
            TranslationArg::Int(pos.z),
        ],
    );
    let mut component = TextComponent::translatable("chat.square_brackets", vec![inner]);
    component.style.color = Some(TextColor::Named(NamedColor::Green));
    component.style.click_event = Some(ClickEvent::SuggestCommand(format!(
        "/tp @s {} ~ {}",
        pos.x, pos.z
    )));
    component.style.hover_event = Some(HoverEvent::ShowText(Box::new(
        TextComponent::translatable("chat.coordinates.tooltip", Vec::new()),
    )));
    component
}

#[cfg(test)]
mod tests {
    use super::super::setblock::test_support::{args, key, server};

    #[test]
    fn locates_a_poi() {
        let mut server = server();
        server.run("setblock 4 -60 0 bell");
        server.chats();
        server.run("locate poi minecraft:meeting");
        let chats = server.chats();
        assert_eq!(key(&chats[0]), "commands.locate.poi.success");
        assert_eq!(args(&chats[0])[0], "minecraft:meeting");
    }

    #[test]
    fn reports_a_missing_poi() {
        let mut server = server();
        server.run("locate poi minecraft:meeting");
        let chats = server.chats();
        assert_eq!(key(&chats[0]), "commands.locate.poi.not_found");
    }
}
