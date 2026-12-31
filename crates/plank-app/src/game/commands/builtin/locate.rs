//! `/locate structure|biome|poi` (level 2; vanilla `LocateCommand`).
//!
//! `structure` asks the level's generator for the nearest valid start of the structure within
//! 100 chunks (`commands.locate.structure.not_found`). In 26.3 the argument is the unchecked
//! `resource_or_tag_key`: any id or `#tag` parses and the command answers
//! `commands.locate.structure.invalid` for an unknown one. In 26.4 it is the checked
//! `resource_or_tag`: an unknown id or tag fails while parsing. A tag expands to the member
//! structures of the structure tag. `biome` and `poi` take the checked element-or-tag in
//! both versions, so an unknown id or tag is refused while parsing; a tag searches all its
//! members. `biome` asks the generator for the first biome in vanilla's spiral within 6400
//! blocks, sampling every 32 blocks horizontally and 64 vertically
//! (`commands.locate.biome.not_found`). `poi` searches the source level's point-of-interest
//! index within 256 blocks, any occupancy (`commands.locate.poi.not_found`).
//!
//! Each success is `commands.locate.<kind>.success` (the requested name — a found tag member
//! in parentheses after the tag — the coordinates as a green `[x, y, z]` with a click to
//! teleport, the distance), sent to the source only. A structure and a POI report the
//! horizontal distance and print `~` for Y; a biome includes Y.

use plank_brigadier::{Requirement, argument, literal};
use plank_game::village::poi::{Occupancy, PoiKind};
use plank_game::world::BlockWorld;
use plank_types::text::{ClickEvent, HoverEvent, NamedColor, TextColor, TranslationArg};
use plank_types::{BlockPos, Identifier, TextComponent};

use crate::game::commands::arguments::{
    ResourceOrTagArgument, ResourceOrTagKeyArgument, ResourceOrTagRef,
};
use crate::game::commands::{
    BuilderExt, CommandOutcome, CommandRegistry, Context, Exec, command_error_key,
    command_error_key_with,
};

/// `Commands.LEVEL_GAMEMASTERS`.
const LEVEL: u8 = 2;

/// `LocateCommand.MAX_STRUCTURE_SEARCH_RADIUS`, in chunks.
const MAX_STRUCTURE_SEARCH_RADIUS: i32 = 100;
/// `LocateCommand.MAX_BIOME_SEARCH_RADIUS`, in blocks.
const MAX_BIOME_SEARCH_RADIUS: i32 = 6400;
/// `LocateCommand.BIOME_SAMPLE_RESOLUTION_HORIZONTAL`.
const BIOME_SAMPLE_RESOLUTION_HORIZONTAL: i32 = 32;
/// `LocateCommand.BIOME_SAMPLE_RESOLUTION_VERTICAL`.
const BIOME_SAMPLE_RESOLUTION_VERTICAL: i32 = 64;
/// `LocateCommand.POI_SEARCH_RADIUS`.
const POI_SEARCH_RADIUS: i32 = 256;

pub(super) fn register(registry: &mut CommandRegistry) {
    let Ok(biomes) = Identifier::minecraft("worldgen/biome") else {
        return;
    };
    let Ok(poi_types) = Identifier::minecraft("point_of_interest_type") else {
        return;
    };
    let Ok(structures) = Identifier::minecraft("worldgen/structure") else {
        return;
    };
    let structure = argument(
        "structure",
        ResourceOrTagKeyArgument::new(structures).checked_in_26_4(),
    )
    .runs(registry, locate_structure);
    let biome = argument("biome", ResourceOrTagArgument::new(biomes)).runs(registry, locate_biome);
    let poi = argument("poi", ResourceOrTagArgument::new(poi_types)).runs(registry, locate_poi);
    let node = literal("locate")
        .requires(Requirement::Level(LEVEL))
        .then(literal("structure").then(structure))
        .then(literal("biome").then(biome))
        .then(literal("poi").then(poi));
    registry.register(node);
}

/// The block position of the source (`BlockPos.containing`).
fn source_pos(exec: &mut Exec<'_>) -> BlockPos {
    let pos = exec.source().pos;
    #[allow(clippy::cast_possible_truncation)] // vanilla floors to an int too
    BlockPos::new(
        pos.x.floor() as i32,
        pos.y.floor() as i32,
        pos.z.floor() as i32,
    )
}

fn locate_structure(context: &Context, exec: &mut Exec<'_>) -> CommandOutcome {
    let reference = context.argument::<ResourceOrTagRef>("structure")?.clone();
    let printable = reference.printable();
    let Some(targets) = structure_targets(&reference) else {
        return Err(unknown_structure(&reference, &printable));
    };
    let origin = source_pos(exec);
    let border = exec.state().world.border();
    let found = exec.state().world.generator().locate_structure(
        &targets,
        origin,
        MAX_STRUCTURE_SEARCH_RADIUS,
        &|chunk| border.is_chunk_in_bounds(chunk),
    );
    let Some((pos, found_id)) = found else {
        return Err(not_found("structure", &printable));
    };
    // Vanilla names the element itself, or the tag with the found member in parentheses.
    let found_name = if reference.tag {
        format!("{printable} ({found_id})")
    } else {
        printable
    };
    let distance = horizontal_distance(origin, pos);
    let message = TextComponent::translatable_with(
        "commands.locate.structure.success",
        vec![
            TranslationArg::Component(TextComponent::text(found_name)),
            TranslationArg::Component(coordinates(pos, false)),
            TranslationArg::Int(distance),
        ],
    );
    exec.success(message, false);
    Ok(distance.into())
}

/// The structures a known element or tag names: the element alone, or the structure tag's
/// members in tag order. `None` when the id or tag is unknown to the running version.
fn structure_targets(reference: &ResourceOrTagRef) -> Option<Vec<Identifier>> {
    if reference.tag {
        let version = plank_data::game_data::current();
        let tag = plank_data::tags::structure_tag(version, reference.id.as_str())?;
        let structures = plank_data::worldgen::current_tables().structures;
        Some(
            tag.ids
                .iter()
                .filter_map(|&index| {
                    let name = structures.get(usize::try_from(index).ok()?)?.0;
                    Identifier::parse(name).ok()
                })
                .collect(),
        )
    } else if plank_data::worldgen::structure(reference.id.as_str()).is_some() {
        Some(vec![reference.id.clone()])
    } else {
        None
    }
}

/// The unknown-name error: 26.3's getter (`commands.locate.structure.invalid` with the
/// printable name); 26.4's checked argument refused an unknown name while parsing, so
/// its argument error here is only the fallback.
fn unknown_structure(
    reference: &ResourceOrTagRef,
    printable: &str,
) -> plank_brigadier::CommandSyntaxError {
    if plank_data::game_data::current().at_least(plank_data::GameVersion::V26_4) {
        let key = if reference.tag {
            "argument.resource_tag.not_found"
        } else {
            "argument.resource.not_found"
        };
        command_error_key(
            key,
            vec![
                TextComponent::text(reference.id.to_string()),
                TextComponent::text(reference.registry.to_string()),
            ],
        )
    } else {
        command_error_key_with(
            "commands.locate.structure.invalid",
            vec![TranslationArg::Component(TextComponent::text(
                printable.to_owned(),
            ))],
        )
    }
}

fn locate_biome(context: &Context, exec: &mut Exec<'_>) -> CommandOutcome {
    let reference = context.argument::<ResourceOrTagRef>("biome")?.clone();
    let printable = reference.printable();
    let targets = biome_targets(&reference);
    let origin = source_pos(exec);
    let found = exec.state().world.generator().locate_biome(
        &targets,
        origin,
        MAX_BIOME_SEARCH_RADIUS,
        BIOME_SAMPLE_RESOLUTION_HORIZONTAL,
        BIOME_SAMPLE_RESOLUTION_VERTICAL,
    );
    let Some((pos, found_id)) = found else {
        return Err(not_found("biome", &printable));
    };
    // Vanilla names the element itself, or the tag with the found member in parentheses.
    let found_name = if reference.tag {
        format!("{printable} ({found_id})")
    } else {
        printable
    };
    let distance = distance(origin, pos);
    let message = TextComponent::translatable_with(
        "commands.locate.biome.success",
        vec![
            TranslationArg::Component(TextComponent::text(found_name)),
            TranslationArg::Component(coordinates(pos, true)),
            TranslationArg::Int(distance),
        ],
    );
    exec.success(message, false);
    Ok(distance.into())
}

/// The biomes a known element or tag names: the element alone, or the tag's members in tag
/// order.
fn biome_targets(reference: &ResourceOrTagRef) -> Vec<Identifier> {
    if !reference.tag {
        return vec![reference.id.clone()];
    }
    let Some(tag) =
        plank_data::tags::registry_tag(reference.registry.as_str(), reference.id.as_str())
    else {
        return Vec::new();
    };
    let Some(registry) = plank_data::registry::synced_registry(reference.registry.as_str()) else {
        return Vec::new();
    };
    tag.ids
        .iter()
        .filter_map(|&id| {
            let name = registry.entry(id)?;
            Identifier::parse(name).ok()
        })
        .collect()
}

fn locate_poi(context: &Context, exec: &mut Exec<'_>) -> CommandOutcome {
    let reference = context.argument::<ResourceOrTagRef>("poi")?.clone();
    let printable = reference.printable();
    let kinds = poi_kinds(&reference);
    let center = source_pos(exec);
    let found = exec.state().level_blocks().poi_find_closest(
        &|kind| kinds.contains(&kind),
        center,
        POI_SEARCH_RADIUS,
        Occupancy::Any,
    );
    let Some((kind, pos)) = found else {
        return Err(not_found("poi", &printable));
    };
    // Vanilla names the element itself, or the tag with the found member in parentheses.
    let found_name = if reference.tag {
        format!("{printable} ({})", kind.name())
    } else {
        printable
    };
    let distance = horizontal_distance(center, pos);
    let message = TextComponent::translatable_with(
        "commands.locate.poi.success",
        vec![
            TranslationArg::Component(TextComponent::text(found_name)),
            TranslationArg::Component(coordinates(pos, false)),
            TranslationArg::Int(distance),
        ],
    );
    exec.success(message, false);
    Ok(distance.into())
}

/// The point-of-interest types a known element or tag names: the element alone, or the
/// tag's members in tag order.
fn poi_kinds(reference: &ResourceOrTagRef) -> Vec<PoiKind> {
    if !reference.tag {
        return PoiKind::from_name(reference.id.as_str())
            .into_iter()
            .collect();
    }
    let Some(tag) =
        plank_data::tags::registry_tag(reference.registry.as_str(), reference.id.as_str())
    else {
        return Vec::new();
    };
    let Some(registry) = plank_data::registry::static_registry(reference.registry.as_str()) else {
        return Vec::new();
    };
    tag.ids
        .iter()
        .filter_map(|&id| PoiKind::from_name(registry.entry(id)?))
        .collect()
}

/// `commands.locate.<kind>.not_found`.
fn not_found(kind: &str, name: &str) -> plank_brigadier::CommandSyntaxError {
    let key = match kind {
        "structure" => "commands.locate.structure.not_found",
        "biome" => "commands.locate.biome.not_found",
        _ => "commands.locate.poi.not_found",
    };
    command_error_key_with(
        key,
        vec![TranslationArg::Component(TextComponent::text(
            name.to_owned(),
        ))],
    )
}

/// `Mth.floor(dist(x1, z1, x2, z2))`.
fn horizontal_distance(a: BlockPos, b: BlockPos) -> i32 {
    let dx = f64::from(b.x - a.x);
    let dz = f64::from(b.z - a.z);
    #[allow(clippy::cast_possible_truncation)] // vanilla floors the distance
    {
        (dx * dx + dz * dz).sqrt().floor() as i32
    }
}

/// `Mth.floor(sqrt(distSqr))` in 3D.
fn distance(a: BlockPos, b: BlockPos) -> i32 {
    let dx = f64::from(b.x - a.x);
    let dy = f64::from(b.y - a.y);
    let dz = f64::from(b.z - a.z);
    #[allow(clippy::cast_possible_truncation)] // vanilla floors the distance
    {
        (dx * dx + dy * dy + dz * dz).sqrt().floor() as i32
    }
}

/// The green `[x, y, z]` coordinates with a click to teleport and a hover tooltip.
fn coordinates(pos: BlockPos, include_y: bool) -> TextComponent {
    let y = if include_y {
        TranslationArg::Int(pos.y)
    } else {
        TranslationArg::Component(TextComponent::text("~"))
    };
    let inner = TextComponent::translatable_with(
        "chat.coordinates",
        vec![TranslationArg::Int(pos.x), y, TranslationArg::Int(pos.z)],
    );
    let mut component = TextComponent::translatable("chat.square_brackets", vec![inner]);
    component.style.color = Some(TextColor::Named(NamedColor::Green));
    let displayed_y = if include_y {
        pos.y.to_string()
    } else {
        "~".to_owned()
    };
    component.style.click_event = Some(ClickEvent::SuggestCommand(format!(
        "/tp @s {} {} {}",
        pos.x, displayed_y, pos.z
    )));
    component.style.hover_event = Some(HoverEvent::ShowText(Box::new(
        TextComponent::translatable("chat.coordinates.tooltip", Vec::new()),
    )));
    component
}

/// A shape check: the three kinds hang directly under `locate`.
#[cfg(test)]
mod shape {
    use plank_protocol::packets::play::command::CommandNodeKind;

    use crate::game::commands::CommandRegistry;
    use crate::game::commands::tree::commands_packet;

    #[test]
    fn locates_three_kinds() {
        let registry = CommandRegistry::vanilla();
        let packet = commands_packet(registry.dispatcher(), 4);
        let mut found = Vec::new();
        for root in &packet.nodes[0].children {
            let node = &packet.nodes[usize::try_from(*root).unwrap()];
            if let CommandNodeKind::Literal { name } = &node.kind
                && name == "locate"
            {
                for child in &node.children {
                    if let CommandNodeKind::Literal { name } =
                        &packet.nodes[usize::try_from(*child).unwrap()].kind
                    {
                        found.push(name.clone());
                    }
                }
            }
        }
        found.sort();
        assert_eq!(found, ["biome", "poi", "structure"]);
    }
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

    #[test]
    fn a_generator_that_knows_no_biomes_reports_not_found() {
        // The test generator does not implement the biome search.
        let mut server = server();
        server.run("locate biome minecraft:plains");
        let chats = server.chats();
        assert_eq!(key(&chats[0]), "commands.locate.biome.not_found");
    }

    /// A `#tag` of the biome registry is a checked argument in both versions (26.3 and 26.4
    /// both declare `resource_or_tag` here): an unknown tag fails while parsing, and a known
    /// one is searched and named with its `#`.
    #[test]
    fn biome_ids_and_tags_follow_the_version() {
        for version in [
            plank_data::GameVersion::V26_3,
            plank_data::GameVersion::V26_4,
        ] {
            plank_data::game_data::with_version(version, || {
                let mut server = server();
                server.run("locate biome minecraft:plains");
                let chats = server.chats();
                assert_eq!(key(&chats[0]), "commands.locate.biome.not_found");
                assert_eq!(args(&chats[0]), ["minecraft:plains"]);
                server.run("locate biome #minecraft:is_forest");
                let chats = server.chats();
                assert_eq!(key(&chats[0]), "commands.locate.biome.not_found");
                assert_eq!(args(&chats[0]), ["#minecraft:is_forest"]);
                server.run("locate biome #minecraft:nope");
                let chats = server.chats();
                assert_eq!(key(&chats[0]), "argument.resource_tag.not_found");
                assert_eq!(
                    args(&chats[0]),
                    ["minecraft:nope", "minecraft:worldgen/biome"]
                );
            });
        }
    }

    /// A `#tag` of the point-of-interest registry is a checked argument in both versions:
    /// the search covers every member, and the success names the tag with the member found.
    #[test]
    fn poi_ids_and_tags_follow_the_version() {
        for version in [
            plank_data::GameVersion::V26_3,
            plank_data::GameVersion::V26_4,
        ] {
            plank_data::game_data::with_version(version, || {
                let mut server = server();
                server.run("setblock 4 -60 0 bell");
                server.chats();
                server.run("locate poi minecraft:meeting");
                let chats = server.chats();
                assert_eq!(key(&chats[0]), "commands.locate.poi.success");
                assert_eq!(args(&chats[0])[0], "minecraft:meeting");
                server.run("locate poi #minecraft:village");
                let chats = server.chats();
                assert_eq!(key(&chats[0]), "commands.locate.poi.success");
                assert_eq!(args(&chats[0])[0], "#minecraft:village (minecraft:meeting)");
                server.run("locate poi #minecraft:nope");
                let chats = server.chats();
                assert_eq!(key(&chats[0]), "argument.resource_tag.not_found");
                assert_eq!(
                    args(&chats[0]),
                    ["minecraft:nope", "minecraft:point_of_interest_type"]
                );
            });
        }
    }

    /// The point-of-interest tag expands to every member of the registry tag.
    #[test]
    fn a_poi_tag_expands_to_its_members() {
        use plank_game::village::poi::PoiKind;
        use plank_types::Identifier;
        plank_mojang::testing::install_registries().expect("official server jar");

        let reference = super::ResourceOrTagRef {
            registry: Identifier::minecraft("point_of_interest_type").unwrap(),
            id: Identifier::minecraft("village").unwrap(),
            tag: true,
        };
        let kinds = super::poi_kinds(&reference);
        assert!(kinds.contains(&PoiKind::Meeting));
        assert!(kinds.contains(&PoiKind::Farmer));
        assert!(!kinds.contains(&PoiKind::Beehive));
    }

    /// The biome tag expands to every member of the registry tag, in tag order.
    #[test]
    fn a_biome_tag_expands_to_its_members() {
        use plank_types::Identifier;
        plank_mojang::testing::install_registries().expect("official server jar");

        let reference = super::ResourceOrTagRef {
            registry: Identifier::minecraft("worldgen/biome").unwrap(),
            id: Identifier::minecraft("is_forest").unwrap(),
            tag: true,
        };
        let targets = super::biome_targets(&reference);
        let tag = plank_data::tags::registry_tag("minecraft:worldgen/biome", "minecraft:is_forest")
            .expect("the forest tag");
        assert_eq!(targets.len(), tag.ids.len());
        assert!(targets.contains(&Identifier::minecraft("forest").unwrap()));
        assert!(!targets.contains(&Identifier::minecraft("plains").unwrap()));
    }

    #[test]
    fn reports_a_missing_structure_in_a_flat_world() {
        let mut server = server();
        server.run("locate structure minecraft:village_plains");
        let chats = server.chats();
        assert_eq!(key(&chats[0]), "commands.locate.structure.not_found");
    }

    #[test]
    fn unknown_structure_ids_are_rejected() {
        let mut server = server();
        server.run("locate structure minecraft:nope");
        let chats = server.chats();
        assert_eq!(key(&chats[0]), "commands.locate.structure.invalid");
    }

    /// 26.3 reads any structure id or `#tag` and its getter answers
    /// `commands.locate.structure.invalid` for an unknown one; 26.4's checked
    /// `resource_or_tag` refuses an unknown id or tag while parsing. A known id or
    /// tag reaches the search (a `not_found` in the flat test world).
    #[test]
    fn structure_ids_and_tags_follow_the_version() {
        {
            let mut server = server();
            server.run("locate structure minecraft:nope");
            let chats = server.chats();
            assert_eq!(key(&chats[0]), "commands.locate.structure.invalid");
            assert_eq!(args(&chats[0]), ["minecraft:nope"]);
            server.run("locate structure #minecraft:nope");
            let chats = server.chats();
            assert_eq!(key(&chats[0]), "commands.locate.structure.invalid");
            assert_eq!(args(&chats[0]), ["#minecraft:nope"]);
            server.run("locate structure minecraft:village_plains");
            let chats = server.chats();
            assert_eq!(key(&chats[0]), "commands.locate.structure.not_found");
            assert_eq!(args(&chats[0]), ["minecraft:village_plains"]);
            server.run("locate structure #minecraft:village");
            let chats = server.chats();
            assert_eq!(key(&chats[0]), "commands.locate.structure.not_found");
            assert_eq!(args(&chats[0]), ["#minecraft:village"]);
        }
        let mut server = server();
        plank_data::game_data::with_version(plank_data::GameVersion::V26_4, || {
            server.run("locate structure minecraft:nope");
            let chats = server.chats();
            assert_eq!(key(&chats[0]), "argument.resource.not_found");
            assert_eq!(
                args(&chats[0]),
                ["minecraft:nope", "minecraft:worldgen/structure"]
            );
            server.run("locate structure #minecraft:nope");
            let chats = server.chats();
            assert_eq!(key(&chats[0]), "argument.resource_tag.not_found");
            assert_eq!(
                args(&chats[0]),
                ["minecraft:nope", "minecraft:worldgen/structure"]
            );
            server.run("locate structure minecraft:village_plains");
            let chats = server.chats();
            assert_eq!(key(&chats[0]), "commands.locate.structure.not_found");
            assert_eq!(args(&chats[0]), ["minecraft:village_plains"]);
            server.run("locate structure #minecraft:village");
            let chats = server.chats();
            assert_eq!(key(&chats[0]), "commands.locate.structure.not_found");
            assert_eq!(args(&chats[0]), ["#minecraft:village"]);
        });
    }

    #[test]
    fn unknown_biome_and_poi_ids_are_argument_errors() {
        let mut server = server();
        server.run("locate biome minecraft:nope");
        assert_eq!(server.only_key(), "argument.resource.not_found");
        server.run("locate poi minecraft:nope");
        assert_eq!(server.only_key(), "argument.resource.not_found");
    }

    #[test]
    fn permission_is_required() {
        let mut server = server();
        let uuid = plank_types::GameProfile::offline("Alex").id;
        let _ = server.state.admin.deop(uuid, &[]);
        server.run("locate poi minecraft:meeting");
        let chats = server.chats();
        assert_ne!(key(&chats[0]), "commands.locate.poi.success");
    }

    #[test]
    fn the_structure_argument_is_completed() {
        use crate::game::commands::suggest::suggest;

        let server = server();
        for version in [
            plank_data::GameVersion::V26_3,
            plank_data::GameVersion::V26_4,
        ] {
            plank_data::game_data::with_version(version, || {
                let texts = |input: &str| -> Vec<String> {
                    let source = server.state.player_source(1).unwrap();
                    let registry = std::sync::Arc::clone(&server.state.commands);
                    let answer = suggest(registry.dispatcher(), source, 1, input);
                    let answer = answer.expect("suggestions");
                    answer.suggestions.into_iter().map(|e| e.text).collect()
                };
                let locate = texts("locate structure ");
                for wanted in ["minecraft:ancient_city", "#minecraft:village"] {
                    assert!(locate.contains(&wanted.to_owned()), "{wanted}: {locate:?}");
                }
                // `vil` also matches a later word of a tag's name.
                let tags = texts("locate structure #vil");
                assert!(tags.contains(&"#minecraft:village".to_owned()), "{tags:?}");
                assert!(tags.iter().all(|t| t.starts_with('#')), "{tags:?}");
                let place = texts("place structure ");
                assert!(
                    place.contains(&"minecraft:ancient_city".to_owned()),
                    "{place:?}"
                );
                assert!(!place.iter().any(|t| t.starts_with('#')), "{place:?}");
            });
        }
    }
}
