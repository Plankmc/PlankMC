//! `/waypoint list` and `/waypoint modify <waypoint> color|style ...`
//! (level 2; vanilla `WaypointCommand`): the locator-bar transmitters of the
//! source's level, and their icon color and style. A modify untracks and
//! retracks the transmitter (in its own level, Paper's patch), so every
//! receiver gets the untrack and track packets with the new icon. Successes
//! go to the source only and return 0.

use plank_brigadier::{Requirement, argument, literal};
use plank_types::Identifier;
use plank_types::TextComponent;

use super::admin_common::tr;
use super::list::format_list;
use crate::game::commands::arguments::world::CommandWorld;
use crate::game::commands::arguments::{
    EntityArgument, EntitySelector, HexColorArgument, IdentifierArgument, TeamColorArgument,
};
use crate::game::commands::world_impl::StateWorld;
use crate::game::commands::{
    BuilderExt, CommandOutcome, CommandRegistry, Context, Exec, command_error_key,
};
use crate::game::entities::SelectorTarget;

/// `Commands.LEVEL_GAMEMASTERS`.
const LEVEL: u8 = 2;

pub(super) fn register(registry: &mut CommandRegistry) {
    let color = literal("color")
        .then(
            argument("color", TeamColorArgument).runs(registry, |context, exec| {
                let target = target(context, exec, "waypoint")?;
                let color = *context.argument::<plank_game::scoreboard::TeamColor>("color")?;
                mutate(exec, &target, |icon| {
                    icon.color = Some(color.rgb());
                })?;
                exec.success(
                    TextComponent::translatable_with(
                        "commands.waypoint.modify.color",
                        vec![plank_types::text::TranslationArg::Component(
                            TextComponent::text(color.name().to_owned()).color(text_color(color)),
                        )],
                    ),
                    false,
                );
                Ok(0.into())
            }),
        )
        .then(
            literal("hex").then(argument("color", HexColorArgument).runs(
                registry,
                |context, exec| {
                    let target = target(context, exec, "waypoint")?;
                    let color = *context.argument::<u32>("color")?;
                    mutate(exec, &target, |icon| {
                        icon.color = Some(color);
                    })?;
                    exec.success(
                        TextComponent::translatable_with(
                            "commands.waypoint.modify.color",
                            vec![plank_types::text::TranslationArg::Component(
                                TextComponent::text(format!("{:06X}", color & 0x00FF_FFFF))
                                    .color(plank_types::text::TextColor::Rgb(color & 0x00FF_FFFF)),
                            )],
                        ),
                        false,
                    );
                    Ok(0.into())
                },
            )),
        )
        .then(literal("reset").runs(registry, |context, exec| {
            let target = target(context, exec, "waypoint")?;
            mutate(exec, &target, |icon| {
                icon.color = None;
            })?;
            exec.success(tr("commands.waypoint.modify.color.reset"), false);
            Ok(0.into())
        }));
    let style = literal("style")
        .then(literal("reset").runs(registry, |context, exec| {
            let target = target(context, exec, "waypoint")?;
            mutate(exec, &target, |icon| {
                icon.style = plank_game::living::WaypointIcon::default().style;
            })?;
            exec.success(tr("commands.waypoint.modify.style"), false);
            Ok(0.into())
        }))
        .then(
            literal("set").then(argument("style", IdentifierArgument).runs(
                registry,
                |context, exec| {
                    let target = target(context, exec, "waypoint")?;
                    let style = context.argument::<Identifier>("style")?.clone();
                    mutate(exec, &target, |icon| {
                        icon.style = style;
                    })?;
                    exec.success(tr("commands.waypoint.modify.style"), false);
                    Ok(0.into())
                },
            )),
        );
    let waypoint = argument("waypoint", EntityArgument::entity())
        .then(color)
        .then(style);
    let modify = literal("modify").then(waypoint);
    let list = literal("list").runs(registry, |context, exec| Ok(list_waypoints(context, exec)));
    registry.register(
        literal("waypoint")
            .requires(Requirement::Level(LEVEL))
            .then(list)
            .then(modify),
    );
}

/// The `TextColor` of a team color in the success message (its named format).
fn text_color(color: plank_game::scoreboard::TeamColor) -> plank_types::text::TextColor {
    plank_types::text::TextColor::Named(match color {
        plank_game::scoreboard::TeamColor::Black => plank_types::text::NamedColor::Black,
        plank_game::scoreboard::TeamColor::DarkBlue => plank_types::text::NamedColor::DarkBlue,
        plank_game::scoreboard::TeamColor::DarkGreen => plank_types::text::NamedColor::DarkGreen,
        plank_game::scoreboard::TeamColor::DarkAqua => plank_types::text::NamedColor::DarkAqua,
        plank_game::scoreboard::TeamColor::DarkRed => plank_types::text::NamedColor::DarkRed,
        plank_game::scoreboard::TeamColor::DarkPurple => plank_types::text::NamedColor::DarkPurple,
        plank_game::scoreboard::TeamColor::Gold => plank_types::text::NamedColor::Gold,
        plank_game::scoreboard::TeamColor::Gray => plank_types::text::NamedColor::Gray,
        plank_game::scoreboard::TeamColor::DarkGray => plank_types::text::NamedColor::DarkGray,
        plank_game::scoreboard::TeamColor::Blue => plank_types::text::NamedColor::Blue,
        plank_game::scoreboard::TeamColor::Green => plank_types::text::NamedColor::Green,
        plank_game::scoreboard::TeamColor::Aqua => plank_types::text::NamedColor::Aqua,
        plank_game::scoreboard::TeamColor::Red => plank_types::text::NamedColor::Red,
        plank_game::scoreboard::TeamColor::LightPurple => {
            plank_types::text::NamedColor::LightPurple
        }
        plank_game::scoreboard::TeamColor::Yellow => plank_types::text::NamedColor::Yellow,
        plank_game::scoreboard::TeamColor::White => plank_types::text::NamedColor::White,
    })
}

/// `WaypointArgument.getWaypoint`: the single entity, `argument.waypoint.invalid`
/// when it does not transmit a waypoint (is not a living entity).
fn target(
    context: &Context,
    exec: &mut Exec<'_>,
    name: &str,
) -> Result<SelectorTarget, plank_brigadier::CommandSyntaxError> {
    let selector = context.argument::<EntitySelector>(name)?.clone();
    let source = exec.source().clone();
    let state = exec.state();
    let entities = state.command_entities();
    let target = selector.target(&source, &StateWorld::new(state), &entities)?;
    if !is_transmitter(&target) {
        return Err(command_error_key("argument.waypoint.invalid", Vec::new()));
    }
    Ok(target)
}

/// Whether `target` is a waypoint transmitter (a living entity: every player,
/// and every stored entity whose type has an attribute supplier, vanilla's
/// `LivingEntity`).
fn is_transmitter(target: &SelectorTarget) -> bool {
    match target {
        SelectorTarget::Player(_) => true,
        SelectorTarget::Entity(entity) => {
            plank_data::entities::entity_type_named(entity.type_id.as_str())
                .is_some_and(plank_data::entities::EntityType::is_living)
        }
    }
}

/// Applies `f` to the target's icon, untracking and retracking the
/// transmitter in its own level (Paper's `mutateIcon`): a player's or a
/// mob transmitter's links are remade at once with the new icon.
fn mutate(
    exec: &mut Exec<'_>,
    target: &SelectorTarget,
    f: impl FnOnce(&mut plank_game::living::WaypointIcon),
) -> Result<(), plank_brigadier::CommandSyntaxError> {
    let invalid = || command_error_key("argument.waypoint.invalid", Vec::new());
    match target {
        SelectorTarget::Player(player) => {
            let connection = player.connection;
            let Some(player) = exec.state().players.get_mut(&connection) else {
                return Err(invalid());
            };
            f(&mut player.living_mut().waypoint_icon);
            exec.state().remake_player_waypoint(connection);
            Ok(())
        }
        SelectorTarget::Entity(entity) => {
            let id = entity.id;
            let result =
                crate::game::commands::level_change::with_level(exec, entity.level, |exec| {
                    let state = exec.state();
                    let Some(record) = state.block_changes.context.entities.get_mut(id) else {
                        return Err(invalid());
                    };
                    match &mut record.kind {
                        plank_game::entity::EntityKind::Mob(mob) => {
                            f(&mut mob.living.waypoint_icon);
                            Ok(())
                        }
                        plank_game::entity::EntityKind::Static(stored) => {
                            let mut icon = plank_game::living::WaypointIcon::from_compound(
                                stored.raw.compound("locator_bar_icon"),
                            );
                            f(&mut icon);
                            if icon.has_data() {
                                stored.raw.insert(
                                    "locator_bar_icon",
                                    plank_nbt::Tag::Compound(icon.to_compound()),
                                );
                            } else {
                                stored.raw.remove("locator_bar_icon");
                            }
                            Ok(())
                        }
                        _ => Err(invalid()),
                    }
                });
            if result.is_ok() {
                // A mob transmitter's links are remade with the new icon
                // (a static record has none and the remake is a no-op).
                exec.state().remake_mob_waypoint(id);
            }
            result
        }
    }
}

/// Whether the entity `id` in the level being worked on transmits (its
/// instance `waypoint_transmit_range` is positive), and its icon color.
fn record_facts(state: &crate::game::ServerState, id: i32) -> Option<(bool, Option<u32>)> {
    let record = state.block_changes.context.entities.get(id)?;
    match &record.kind {
        plank_game::entity::EntityKind::Mob(mob) => Some((
            mob.living
                .attributes
                .value("minecraft:waypoint_transmit_range")
                > 0.0,
            mob.living.waypoint_icon.color,
        )),
        plank_game::entity::EntityKind::Static(stored) => {
            let base = u16::try_from(record.base.type_id)
                .ok()
                .and_then(plank_data::entities::entity_type)
                .and_then(|t| t.attribute_base_named("minecraft:waypoint_transmit_range"))
                .unwrap_or(0.0);
            Some((
                base > 0.0,
                plank_game::living::WaypointIcon::from_compound(
                    stored.raw.compound("locator_bar_icon"),
                )
                .color,
            ))
        }
        _ => None,
    }
}

/// One `list` entry: the feedback display name with the teleport suggestion,
/// the coordinates hover and the icon's color (white when it has none, from
/// vanilla's `orElse(-1)` through `TextColor.fromRgb`).
fn list_entry(
    display: TextComponent,
    pos: plank_types::Vec3,
    color: Option<u32>,
    dimension: &str,
) -> TextComponent {
    #[allow(clippy::cast_possible_truncation)] // vanilla floors to a block position
    let (x, y, z) = (
        pos.x.floor() as i32,
        pos.y.floor() as i32,
        pos.z.floor() as i32,
    );
    display
        .click(plank_types::text::ClickEvent::SuggestCommand(format!(
            "/execute in {dimension} run tp @s {x} {y} {z}"
        )))
        .hover(plank_types::text::HoverEvent::ShowText(Box::new(
            TextComponent::translatable("chat.coordinates.tooltip", Vec::new()),
        )))
        .color(plank_types::text::TextColor::Rgb(
            color.map_or(0x00FF_FFFF, |c| c & 0x00FF_FFFF),
        ))
}

/// `listWaypoints`: the transmitters of the source's level (players, and
/// living entities whose type transmits: a positive
/// `waypoint_transmit_range` base).
fn list_waypoints(context: &Context, exec: &mut Exec<'_>) -> crate::game::commands::CommandResult {
    let _ = context;
    let level = exec.source().level;
    let dimension = level.name().unwrap_or("minecraft:overworld").to_owned();
    // Player icon colors come from the players themselves (the views carry none).
    let mut entries: Vec<TextComponent> = Vec::new();
    {
        let state = exec.state();
        let mut connections: Vec<_> = state
            .players
            .iter()
            .filter(|(_, p)| p.level() == level)
            .map(|(c, _)| *c)
            .collect();
        connections.sort_unstable();
        for connection in connections {
            if let Some(player) = state.players.get(&connection)
                // `WaypointManager.transmitters` holds only entities whose
                // transmit range is positive, players included.
                && player
                    .living()
                    .attributes
                    .value("minecraft:waypoint_transmit_range")
                    > 0.0
            {
                let board = &state.scoreboard.board;
                entries.push(list_entry(
                    crate::game::scoreboard::player_display_name(
                        board,
                        player.name(),
                        player.uuid(),
                    ),
                    player.pos(),
                    player.living().waypoint_icon.color,
                    &dimension,
                ));
            }
        }
    }
    let entities: Vec<_> = exec
        .state()
        .command_entities()
        .into_iter()
        .filter(|entity| entity.level == level)
        .collect();
    if !entities.is_empty() {
        let facts: std::collections::BTreeMap<i32, (bool, Option<u32>)> =
            crate::game::commands::level_change::with_level(exec, level, |exec| {
                let state = exec.state();
                entities
                    .iter()
                    .filter_map(|entity| {
                        record_facts(state, entity.id).map(|facts| (entity.id, facts))
                    })
                    .collect()
            });
        for entity in &entities {
            if let Some((true, color)) = facts.get(&entity.id) {
                entries.push(list_entry(
                    entity.display_name.clone(),
                    entity.pos,
                    *color,
                    &dimension,
                ));
            }
        }
    }
    if entries.is_empty() {
        exec.success(
            TextComponent::translatable_with(
                "commands.waypoint.list.empty",
                vec![plank_types::text::TranslationArg::Component(
                    TextComponent::text(dimension),
                )],
            ),
            false,
        );
        return 0.into();
    }
    let count = i32::try_from(entries.len()).unwrap_or(i32::MAX);
    exec.success(
        TextComponent::translatable_with(
            "commands.waypoint.list.success",
            vec![
                plank_types::text::TranslationArg::Int(count),
                plank_types::text::TranslationArg::Component(TextComponent::text(dimension)),
                plank_types::text::TranslationArg::Component(format_list(entries)),
            ],
        ),
        false,
    );
    count.into()
}

#[cfg(test)]
mod tests {
    use plank_protocol::packets::play::SystemChat;

    use super::super::kill::tests::{decoded, two};
    use super::super::setblock::test_support::{args, key, server};

    /// Every modify branch on the executing player, in both versions, and
    /// the stored icon each one leaves.
    #[test]
    fn modify_branches() {
        for version in [
            plank_data::GameVersion::V26_3,
            plank_data::GameVersion::V26_4,
        ] {
            plank_data::game_data::with_version(version, || {
                let mut server = server();
                let color = |server: &super::super::setblock::test_support::Server| {
                    server.state.players[&1].living().waypoint_icon.color
                };
                assert_eq!(color(&server), None, "{version}");

                server.run("waypoint modify @s color red");
                let chats = server.chats();
                assert_eq!(chats.len(), 1, "{version}: {chats:?}");
                assert_eq!(
                    key(&chats[0]),
                    "commands.waypoint.modify.color",
                    "{version}"
                );
                assert_eq!(args(&chats[0]), ["red"], "{version}");
                assert_eq!(color(&server), Some(0x00FF_5555), "{version}");

                server.run("waypoint modify @s color hex 00ff00");
                let chats = server.chats();
                assert_eq!(
                    key(&chats[0]),
                    "commands.waypoint.modify.color",
                    "{version}"
                );
                assert_eq!(args(&chats[0]), ["00FF00"], "{version}");
                assert_eq!(color(&server), Some(0xFF00_FF00), "{version}");

                server.run("waypoint modify @s color hex f00");
                assert_eq!(
                    server.only_key(),
                    "commands.waypoint.modify.color",
                    "{version}"
                );
                assert_eq!(color(&server), Some(0xFFFF_0000), "{version}");

                server.run("waypoint modify @s color reset");
                assert_eq!(
                    server.only_key(),
                    "commands.waypoint.modify.color.reset",
                    "{version}"
                );
                assert_eq!(color(&server), None, "{version}");

                server.run("waypoint modify @s style set test:bowtie");
                assert_eq!(
                    server.only_key(),
                    "commands.waypoint.modify.style",
                    "{version}"
                );
                assert_eq!(
                    server.state.players[&1]
                        .living()
                        .waypoint_icon
                        .style
                        .as_str(),
                    "test:bowtie",
                    "{version}"
                );

                server.run("waypoint modify @s style reset");
                assert_eq!(
                    server.only_key(),
                    "commands.waypoint.modify.style",
                    "{version}"
                );
                assert_eq!(
                    server.state.players[&1]
                        .living()
                        .waypoint_icon
                        .style
                        .as_str(),
                    "minecraft:default",
                    "{version}"
                );

                // A non-living entity is not a waypoint.
                server.run("summon minecraft:arrow 0 -60 0");
                server.chats();
                server.run("waypoint modify @e[type=minecraft:arrow,limit=1] color red");
                assert_eq!(server.only_key(), "argument.waypoint.invalid", "{version}");

                // No single entity: the selector errors.
                server.run("waypoint modify @e[type=minecraft:arrow] color red");
                server.chats();
                server.run("waypoint modify Nobody color red");
                let chats = server.chats();
                assert_eq!(chats.len(), 1, "{version}: {chats:?}");
                assert_eq!(
                    key(&chats[0]),
                    "argument.entity.notfound.entity",
                    "{version}"
                );
            });
        }
    }

    /// `/waypoint list` over the source level, and its empty form from a
    /// level without transmitters.
    #[test]
    fn list_transmitters() {
        let mut server = server();
        server.run("waypoint list");
        let chats = server.chats();
        assert_eq!(chats.len(), 1, "{chats:?}");
        assert_eq!(key(&chats[0]), "commands.waypoint.list.success");
        let listed = args(&chats[0]);
        assert_eq!(listed[0], "1");
        assert_eq!(listed[1], "minecraft:overworld");
        assert!(listed[2].contains("Alex"), "{listed:?}");

        // A cow is a living waypoint an icon can be set on, but with the
        // default transmit range of 0 it is not a transmitter and stays out
        // of the list (only players transmit by default).
        server.run("summon minecraft:cow 0 -60 0");
        server.chats();
        server.run("waypoint modify @e[type=minecraft:cow,limit=1] color hex 123456");
        assert_eq!(server.only_key(), "commands.waypoint.modify.color");
        server.run("waypoint list");
        let chats = server.chats();
        assert_eq!(key(&chats[0]), "commands.waypoint.list.success");
        let listed = args(&chats[0]);
        assert_eq!(listed[0], "1");
        assert!(listed[2].contains("Alex"), "{listed:?}");

        // A player whose transmit range is set to 0 leaves the transmitters
        // (`WaypointManager.transmitters` tracks only positive ranges), so
        // the list takes its empty form.
        server.run("attribute @s minecraft:waypoint_transmit_range base set 0");
        server.chats();
        server.run("waypoint list");
        let chats = server.chats();
        assert_eq!(key(&chats[0]), "commands.waypoint.list.empty", "{chats:?}");
        assert_eq!(args(&chats[0]), ["minecraft:overworld"]);
    }

    /// A modify re-sends the waypoint with the new icon: the other player
    /// sees the untrack and the track carrying the color.
    #[test]
    fn modify_resends_the_waypoint() {
        use plank_protocol::packets::play::Waypoint;
        let (mut server, _bravo) = two();
        server.run("waypoint modify Bravo color red");
        // Bravo is the source: the untrack and retrack go to Alex. (Decoded
        // before `chats()`, which drains the recorder.)
        let sent = decoded::<Waypoint>(&server.alex);
        assert!(
            sent.iter()
                .any(|packet| packet.waypoint.icon.color == Some(0x00FF_5555)),
            "the track carries the new color: {sent:?}"
        );
    }

    /// Sets the summoned cow's `waypoint_transmit_range` base directly.
    fn set_cow_range(server: &mut super::super::setblock::test_support::Server, value: f64) {
        let id = server
            .state
            .command_entities()
            .iter()
            .find(|e| e.type_id.as_str() == "minecraft:cow")
            .map(|e| e.id)
            .expect("the cow");
        let record = server
            .state
            .block_changes
            .context
            .entities
            .get_mut(id)
            .expect("the cow record");
        let plank_game::entity::EntityKind::Mob(mob) = &mut record.kind else {
            panic!("the cow is a mob");
        };
        mob.living
            .attributes
            .set_base("minecraft:waypoint_transmit_range", value);
    }

    /// A mob whose transmit range is raised above zero (by `/attribute`)
    /// is tracked like a player: its track reaches the players, and
    /// dropping the range back to zero untracks it.
    #[test]
    fn a_transmitting_mob_is_tracked() {
        use plank_protocol::packets::play::{Waypoint, WaypointData, WaypointOperation};

        let (mut server, _bravo) = two();
        server.run("summon minecraft:cow 0 -60 0");
        server.chats();
        for _ in 0..3 {
            super::super::kill::tests::tick(&mut server);
        }
        super::super::kill::tests::clear(&server.alex);
        // Range zero by default: no track yet (Bravo stands still, so no
        // player waypoint packets either).
        let sent = decoded::<Waypoint>(&server.alex);
        assert!(
            sent.is_empty(),
            "no waypoint packets at range zero: {sent:?}"
        );

        // Raise the cow's transmit range directly (`/attribute` resolves
        // players only today; the mob form is foundation work in flight).
        set_cow_range(&mut server, 100.0);
        for _ in 0..3 {
            super::super::kill::tests::tick(&mut server);
        }
        let sent = decoded::<Waypoint>(&server.alex);
        assert!(
            sent.iter().any(|p| p.operation == WaypointOperation::Track
                && matches!(p.waypoint.data, WaypointData::Vec3i { .. })),
            "the cow is tracked at range 100: {sent:?}"
        );

        // And the list sees it now.
        server.run("waypoint list");
        let chats = server.chats();
        assert_eq!(key(&chats[0]), "commands.waypoint.list.success");
        assert_eq!(args(&chats[0])[0], "3");

        set_cow_range(&mut server, 0.0);
        super::super::kill::tests::clear(&server.alex);
        for _ in 0..3 {
            super::super::kill::tests::tick(&mut server);
        }
        let sent = decoded::<Waypoint>(&server.alex);
        assert!(
            sent.iter()
                .any(|p| p.operation == WaypointOperation::Untrack),
            "the cow is untracked at range zero: {sent:?}"
        );
    }

    /// Teleports `connection` one block along as Alex (a player's waypoint
    /// links refresh when its position passes through the tracker, as on a
    /// movement packet; these harness players never send those).
    fn nudge(server: &mut super::super::setblock::test_support::Server, connection: u64) {
        let pos = server.state.players[&connection].pos();
        let name = server.state.players[&connection].name().to_owned();
        server.run(&format!("tp {name} {} {} {}", pos.x + 1.0, pos.y, pos.z));
    }

    /// A player transmits at its `waypoint_transmit_range`: dropping it to
    /// zero untracks the player for the others, restoring it tracks again.
    #[test]
    fn a_player_at_zero_transmit_range_is_untracked() {
        use plank_protocol::packets::play::{Waypoint, WaypointOperation};

        let (mut server, _bravo) = two();
        for _ in 0..3 {
            super::super::kill::tests::tick(&mut server);
        }
        // Bravo's link to Alex formed at Bravo's first tick during the join;
        // from here the range attribute drives it.
        super::super::kill::tests::clear(&server.alex);
        server.run("attribute Bravo minecraft:waypoint_transmit_range base set 0");
        assert_eq!(
            server.state.players[&2]
                .living()
                .attributes
                .value("minecraft:waypoint_transmit_range"),
            0.0
        );
        nudge(&mut server, 2);
        let sent = decoded::<Waypoint>(&server.alex);
        assert!(
            sent.iter()
                .any(|p| p.operation == WaypointOperation::Untrack),
            "Bravo untracked at range zero: {sent:?}"
        );
        server.chats();
        super::super::kill::tests::clear(&server.alex);
        server.run("attribute Bravo minecraft:waypoint_transmit_range base set 60000000");
        nudge(&mut server, 2);
        let sent = decoded::<Waypoint>(&server.alex);
        assert!(
            sent.iter().any(|p| p.operation == WaypointOperation::Track),
            "Bravo tracked again at the restored range: {sent:?}"
        );
    }

    /// Without level 2 the command is not in the tree.
    #[test]
    fn level_zero_has_no_waypoint_command() {
        let (mut server, bravo) = two();
        server.state.player_command(2, "waypoint list");
        let chats = decoded::<SystemChat>(&bravo);
        assert_eq!(chats.len(), 1, "{chats:?}");
        assert_eq!(key(&chats[0].content), "command.unknown.command");
    }
}
