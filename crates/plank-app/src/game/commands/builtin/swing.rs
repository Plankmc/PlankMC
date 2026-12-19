//! `/swing [<targets> [<hand> [<animation> [<duration>]]]]` (level 2; vanilla
//! `SwingCommand`): makes living targets swing the given hand with the given animation;
//! non-living targets are counted by the response tracker and reported when none swung.

use plank_brigadier::{Requirement, argument, literal};
use plank_game::entity::EntityKind;
use plank_game::entity::events::EntityEvent;
use plank_game::entity::static_entity::StaticKind;
use plank_protocol::packets::play::entity::hand;
use plank_types::TextComponent;

use crate::game::ServerState;
use crate::game::commands::arguments::world::CommandWorld;
use crate::game::commands::arguments::{
    EntityArgument, EntitySelector, SwingAnimationArgument, TimeArgument,
};
use crate::game::commands::level_change::{source_target, target_level, with_level};
use crate::game::commands::tracker::ResponseTracker;
use crate::game::commands::world_impl::StateWorld;
use crate::game::commands::{
    Builder, BuilderExt, CommandOutcome, CommandRegistry, Context, Exec, command_error_key,
};
use crate::game::entities::SelectorTarget;

/// `Commands.LEVEL_GAMEMASTERS`.
const LEVEL: u8 = 2;
/// `SwingAnimation.DEFAULT`: whack for 6 ticks.
const DEFAULT_KIND: i32 = 1;
const DEFAULT_DURATION: i32 = 6;

pub(super) fn register(registry: &mut CommandRegistry) {
    let node = literal("swing")
        .requires(Requirement::Level(LEVEL))
        .runs(registry, |_, exec| {
            let target = source_target(exec)?;
            swing_targets(
                exec,
                &[target],
                hand::MAIN_HAND,
                DEFAULT_KIND,
                DEFAULT_DURATION,
            )
        })
        .then(
            argument("targets", EntityArgument::entities())
                .runs(registry, |context, exec| {
                    let targets = targets(context, exec)?;
                    swing_targets(
                        exec,
                        &targets,
                        hand::MAIN_HAND,
                        DEFAULT_KIND,
                        DEFAULT_DURATION,
                    )
                })
                .then(hand_swing(registry, "mainhand", hand::MAIN_HAND))
                .then(hand_swing(registry, "offhand", hand::OFF_HAND)),
        );
    registry.register(node);
}

/// `<hand> [<animation> [<duration>]]`.
fn hand_swing(registry: &mut CommandRegistry, name: &'static str, hand_id: i32) -> Builder {
    literal(name)
        .runs(registry, move |context, exec| {
            let targets = targets(context, exec)?;
            swing_targets(exec, &targets, hand_id, DEFAULT_KIND, DEFAULT_DURATION)
        })
        .then(
            argument("animation", SwingAnimationArgument)
                .runs(registry, move |context, exec| {
                    let targets = targets(context, exec)?;
                    let kind = *context.argument::<i32>("animation")?;
                    swing_targets(exec, &targets, hand_id, kind, DEFAULT_DURATION)
                })
                .then(argument("duration", TimeArgument::with_minimum(1)).runs(
                    registry,
                    move |context, exec| {
                        let targets = targets(context, exec)?;
                        let kind = *context.argument::<i32>("animation")?;
                        let duration = *context.argument::<i32>("duration")?;
                        swing_targets(exec, &targets, hand_id, kind, duration)
                    },
                )),
        )
}

/// `EntityArgument.getEntities` over the level's players and entities.
fn targets(
    context: &Context,
    exec: &mut Exec<'_>,
) -> Result<Vec<SelectorTarget>, plank_brigadier::CommandSyntaxError> {
    let selector = context.argument::<EntitySelector>("targets")?.clone();
    let source = exec.source().clone();
    let state = exec.state();
    let entities = state.command_entities();
    selector.targets(&source, &StateWorld::new(state), &entities)
}

/// `SwingCommand.swing`: living targets swing; none swinging is the failure.
fn swing_targets(
    exec: &mut Exec<'_>,
    targets: &[SelectorTarget],
    hand_id: i32,
    kind: i32,
    duration: i32,
) -> CommandOutcome {
    let mut tracker: ResponseTracker<SelectorTarget> = ResponseTracker::new();
    for target in targets {
        let swung = with_level(exec, target_level(target), |exec| {
            swing_one(exec.state(), target, hand_id, kind, duration)
        });
        if swung {
            tracker.track(target.clone(), 1);
        } else {
            tracker.track(target.clone(), 0);
        }
    }
    if tracker.changed() == 0 {
        return Err(command_error_key(
            "commands.swing.failed.notliving",
            Vec::new(),
        ));
    }
    let message = match tracker.only_changed() {
        Some(only) => TextComponent::translatable(
            "commands.swing.success.single",
            vec![only.display_name().clone()],
        ),
        None => TextComponent::translatable_with(
            "commands.swing.success.multiple",
            vec![plank_types::text::TranslationArg::Int(
                i32::try_from(tracker.changed()).unwrap_or(i32::MAX),
            )],
        ),
    };
    exec.success(message, true);
    Ok(tracker.total().into())
}

/// Whether `target` is a living entity whose swing was sent.
fn swing_one(
    state: &mut ServerState,
    target: &SelectorTarget,
    hand_id: i32,
    kind: i32,
    duration: i32,
) -> bool {
    match target {
        SelectorTarget::Player(player) => {
            state.tracking.command_swing(
                player.connection,
                hand_id,
                kind,
                duration,
                &mut state.players,
            );
            true
        }
        SelectorTarget::Entity(entity) => {
            let Some(record) = state.block_changes.context.entities.get(entity.id) else {
                return false;
            };
            let living = match &record.kind {
                EntityKind::Mob(_) => true,
                EntityKind::Static(stored) => stored.kind() == Some(StaticKind::ArmorStand),
                _ => false,
            };
            if !living || record.base.removal.is_some() {
                return false;
            }
            state
                .block_changes
                .context
                .events
                .entities
                .push(EntityEvent::SwingAnimation {
                    id: entity.id,
                    hand: hand_id,
                    kind,
                    duration,
                });
            state.drain_entity_events();
            true
        }
    }
}

#[cfg(test)]
mod tests {
    use plank_protocol::packets::play::SwingAnimation;

    use plank_protocol::ids::play::clientbound as cb;

    use super::super::kill::tests::{clear, decoded, ids, tick, two};
    use super::super::setblock::test_support::{args, key, server};

    fn packet(swing: &SwingAnimation) -> (i32, i32, i32) {
        (swing.hand.0, swing.kind.0, swing.duration.0)
    }

    /// The source form, the targets form, hand/animation/duration, and the invalid
    /// animation parse error — in both versions.
    #[test]
    fn swings() {
        for version in [
            plank_data::GameVersion::V26_3,
            plank_data::GameVersion::V26_4,
        ] {
            plank_data::game_data::with_version(version, || {
                let (mut server, bravo) = two();
                // `swing` with no targets: the source, main hand, whack for 6.
                server.run("swing");
                let own = decoded::<SwingAnimation>(&server.alex);
                assert_eq!(own.len(), 1, "{version}: {own:?}");
                assert_eq!(packet(&own[0]), (0, 1, 6), "{version}");
                let chats = server.chats();
                assert_eq!(key(&chats[0]), "commands.swing.success.single", "{version}");
                assert_eq!(args(&chats[0]), ["Alex"], "{version}");
                clear(&server.alex);
                clear(&bravo);

                // Another player: he sees it himself (sent to self) and Alex sees it.
                server.run("swing Bravo");
                let seen = decoded::<SwingAnimation>(&bravo);
                assert_eq!(seen.len(), 1, "{version}: {seen:?}");
                assert_eq!(packet(&seen[0]), (0, 1, 6), "{version}");
                assert_eq!(
                    decoded::<SwingAnimation>(&server.alex).len(),
                    1,
                    "{version}"
                );
                clear(&server.alex);
                clear(&bravo);

                // Hand, animation and duration.
                server.run("swing @s offhand stab 10");
                let own = decoded::<SwingAnimation>(&server.alex);
                assert_eq!(own.len(), 1, "{version}: {own:?}");
                assert_eq!(packet(&own[0]), (1, 2, 10), "{version}");
                clear(&server.alex);

                // `none` with the default duration.
                server.run("swing @s mainhand none");
                let own = decoded::<SwingAnimation>(&server.alex);
                assert_eq!(packet(&own[0]), (0, 0, 6), "{version}");

                // An unknown animation does not parse.
                server.chats();
                server.run("swing @s mainhand bogus");
                assert_eq!(
                    server.only_key(),
                    "argument.swing_animation.invalid",
                    "{version}"
                );

                // Several living targets: the multiple form counts them.
                server.run("swing @a");
                let chats = server.chats();
                assert_eq!(
                    key(&chats[0]),
                    "commands.swing.success.multiple",
                    "{version}"
                );
                assert_eq!(args(&chats[0]), ["2"], "{version}");
            });
        }
    }

    /// A mob swings for its viewers; a boat (not living) brings the failure.
    #[test]
    fn mob_swings_and_boat_fails() {
        let mut server = server();
        server.run("summon minecraft:cow 0 -60 0");
        server.run("summon minecraft:oak_boat 1 -60 1");
        for _ in 0..4 {
            tick(&mut server);
        }
        server.chats();
        server.run("swing @e[type=minecraft:oak_boat,limit=1]");
        assert_eq!(server.only_key(), "commands.swing.failed.notliving");
        clear(&server.alex);
        server.run("swing @e[type=minecraft:cow,limit=1]");
        let cow = server
            .state
            .command_entities()
            .into_iter()
            .find(|e| e.type_id.to_string() == "minecraft:cow")
            .map(|e| e.id)
            .unwrap();
        let swings = decoded::<SwingAnimation>(&server.alex);
        let chats = server.chats();
        assert_eq!(key(&chats[0]), "commands.swing.success.single");
        assert_eq!(args(&chats[0]), ["Cow"]);
        assert!(
            swings
                .iter()
                .any(|s| s.entity_id.0 == cow && packet(s) == (0, 1, 6)),
            "the cow's swing reached Alex: {swings:?} (ids {:?}, viewers {:?})",
            ids(&server.alex),
            server.state.tracking.entity_viewers(cow)
        );
    }
}
