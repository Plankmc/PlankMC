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
            // `LivingEntity.swing`: the swing state takes the effect-modified
            // duration and the packet goes out only when the swing starts;
            // the command still counts the living target either way.
            let modified = {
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
                match &record.kind {
                    EntityKind::Mob(mob) => {
                        let effects = &mob.living.effects;
                        let amplifier = |name: &str| {
                            effects.amplifier(plank_game::living::effects::effect_id(name))
                        };
                        plank_game::combat::strength::swing_duration(
                            duration,
                            amplifier("minecraft:haste"),
                            amplifier("minecraft:conduit_power"),
                            amplifier("minecraft:mining_fatigue"),
                        )
                    }
                    _ => duration,
                }
            };
            let started = state
                .block_changes
                .context
                .entities
                .get_mut(entity.id)
                .is_some_and(|record| plank_game::entity::start_swing(&mut record.base, modified));
            if started {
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
            }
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

    /// `SwingState.startIfAble`: a second `/swing` inside the first half of
    /// the running swing sends no packet (but still counts), and the swing
    /// state's duration is the effect-modified one: strong haste shortens
    /// it so the next swing starts a tick later, mining fatigue lengthens
    /// it so four ticks are not enough.
    #[test]
    fn swing_restarts_only_after_the_first_half() {
        let mut server = server();
        // Duration 6 with no effects, one call per tick: the swing cannot
        // restart in its first half (ticks 1..=3), at tick 4 it may.
        server.run("swing @s mainhand whack 6");
        tick(&mut server);
        server.run("swing @s mainhand whack 6");
        let own = decoded::<SwingAnimation>(&server.alex);
        assert_eq!(own.len(), 1, "the second swing did not restart: {own:?}");
        let chats = server.chats();
        assert_eq!(chats.len(), 2, "{chats:?}");
        for chat in &chats {
            assert_eq!(key(chat), "commands.swing.success.single");
        }
        for _ in 0..3 {
            tick(&mut server);
        }
        clear(&server.alex);
        server.run("swing @s mainhand whack 6");
        assert_eq!(
            decoded::<SwingAnimation>(&server.alex).len(),
            1,
            "past the first half the swing starts again"
        );
        server.chats();

        // Haste V: duration 6 - (1 + 4) = 1, so one tick later already restarts.
        server.run("effect give @s minecraft:haste 100 4");
        server.chats();
        clear(&server.alex);
        server.run("swing @s mainhand whack 6");
        tick(&mut server);
        server.run("swing @s mainhand whack 6");
        assert_eq!(
            decoded::<SwingAnimation>(&server.alex).len(),
            2,
            "haste shortened the swing state"
        );
        server.run("effect clear @s minecraft:haste");
        server.chats();

        // Mining fatigue: duration 6 + (1 + 0) * 2 = 8; four ticks in is
        // still the first half (ticks <= 4), five ticks restarts.
        server.run("effect give @s minecraft:mining_fatigue 100 0");
        server.chats();
        clear(&server.alex);
        server.run("swing @s mainhand whack 6");
        for _ in 0..4 {
            tick(&mut server);
        }
        server.run("swing @s mainhand whack 6");
        assert_eq!(
            decoded::<SwingAnimation>(&server.alex).len(),
            1,
            "mining fatigue lengthened the swing state"
        );
        tick(&mut server);
        server.run("swing @s mainhand whack 6");
        assert_eq!(
            decoded::<SwingAnimation>(&server.alex).len(),
            2,
            "past the lengthened first half the swing starts again"
        );
    }

    /// A mob's `/swing` follows the same restart rule: two calls land one
    /// packet, and a call past the first half lands the second.
    #[test]
    fn mob_swing_restarts_only_after_the_first_half() {
        let mut server = server();
        server.run("summon minecraft:cow 0 -60 0");
        for _ in 0..4 {
            tick(&mut server);
        }
        server.chats();
        clear(&server.alex);
        server.run("swing @e[type=minecraft:cow,limit=1] mainhand whack 6");
        tick(&mut server);
        server.run("swing @e[type=minecraft:cow,limit=1] mainhand whack 6");
        let cow_swings = decoded::<SwingAnimation>(&server.alex)
            .into_iter()
            .filter(|swing| packet(swing) == (0, 1, 6))
            .count();
        let chats = server.chats();
        assert_eq!(chats.len(), 2, "{chats:?}");
        assert_eq!(cow_swings, 1, "the second mob swing did not restart");
        for _ in 0..3 {
            tick(&mut server);
        }
        clear(&server.alex);
        server.run("swing @e[type=minecraft:cow,limit=1] mainhand whack 6");
        let cow_swings = decoded::<SwingAnimation>(&server.alex)
            .into_iter()
            .filter(|swing| packet(swing) == (0, 1, 6))
            .count();
        assert_eq!(
            cow_swings, 1,
            "past the first half the mob swing starts again"
        );
    }

    /// `ChunkMap.move(player)`: a teleport re-tests every tracked entity's viewers at
    /// once, so a mob swing commanded between the teleport back and the next tick still
    /// reaches the viewer (the tracker pass alone would pair him a tick late).
    #[test]
    fn mob_swing_reaches_viewer_who_just_teleported_back() {
        let mut server = server();
        server.run("summon minecraft:cow 0 -60 0");
        for _ in 0..4 {
            tick(&mut server);
        }
        server.chats();
        let cow = server
            .state
            .command_entities()
            .into_iter()
            .find(|e| e.type_id.to_string() == "minecraft:cow")
            .map(|e| e.id)
            .unwrap();
        assert_eq!(
            server.state.tracking.entity_viewers(cow),
            vec![1],
            "paired at the origin"
        );
        // Away until the cow is out of sight, then back without a tick in between.
        server.run("tp Alex 200 -60 200");
        for _ in 0..4 {
            tick(&mut server);
        }
        assert!(
            server.state.tracking.entity_viewers(cow).is_empty(),
            "unpaired while away"
        );
        server.run("tp Alex 0 -60 0");
        assert_eq!(
            server.state.tracking.entity_viewers(cow),
            vec![1],
            "the teleport itself re-pairs the cow"
        );
        clear(&server.alex);
        server.run("swing @e[type=minecraft:cow,limit=1] mainhand whack 3");
        let swings = decoded::<SwingAnimation>(&server.alex);
        assert!(
            swings
                .iter()
                .any(|s| s.entity_id.0 == cow && packet(s) == (0, 1, 3)),
            "the cow's swing reached Alex before any tick: {swings:?}"
        );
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
