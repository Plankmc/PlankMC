//! `/effect give|clear` (level 2; vanilla `EffectCommands`, M10 design D27, D43), and the
//! application's side of a player's status effects.
//!
//! * `give <targets> <effect> [<seconds> [<amplifier> [<hideParticles>]]]` and
//!   `give <targets> <effect> infinite [<amplifier> [<hideParticles>]]`: seconds 1..=1000000
//!   (30 by default; an instantaneous effect takes the number as ticks, 1 by default),
//!   amplifier 0..=255, particles and icon hidden together. `commands.effect.give.failed` when
//!   no target took it (a weaker, shorter effect is refused silently, S14); otherwise
//!   `commands.effect.give.success.single` (effect, target, whole seconds) or `.multiple`
//!   (effect, number of targets, whole seconds); the result is the number of targets that
//!   took it.
//! * `clear [<targets> [<effect>]]`: every effect (`commands.effect.clear.everything.*`) or
//!   one (`commands.effect.clear.specific.*`), the source entity without targets
//!   (`permissions.requires.entity` otherwise); failures `…everything.failed` and
//!   `…specific.failed`.
//!
//! Feedback is broadcast to ops. Targets are every entity of the selector: a living one
//! (a player or a mob, and an armor stand, which is a `LivingEntity` in vanilla but cannot
//! hold an effect in Plank, see `docs/known-differences.md`) takes the effect through the
//! mob living rules or the player's port; any other entity counts with 0 in 26.4 and is not
//! tracked at all in 26.3, as `EffectCommands` does it in each version. The messages name
//! the target's display name, mobs included.
//!
//! The application's side ([`ServerState::with_living`] and the helpers below): a living port
//! over the level for one player, `update_mob_effect` (with the domain's flags, the blend bit
//! only on a new effect) and `remove_mob_effect` to the affected player only, the omen sounds,
//! the join and respawn resend, and the synched particle list and ambience (living indices 10
//! and 11) for the tracker.

use std::sync::OnceLock;

use plank_brigadier::arguments::{bool_arg, get_bool, get_integer, integer_range};
use plank_brigadier::{CommandSyntaxError, Requirement, argument, literal};
use plank_game::entity::EntityKind;
use plank_game::entity::static_entity::StaticKind;
use plank_game::living::effects::{self, EffectParticle, EffectWire, MobEffectInstance, effect_id};
use plank_game::living::{Abilities, LivingCtx, LivingEvent, LivingEvents, LivingState};
use plank_game::world::BlockWorld;
use plank_game::world::events::SoundSource;
use plank_items::ItemStack;
use plank_items::components::equippable::EquipmentSlot;
use plank_ports::ConnectionId;
use plank_protocol::packets::play::{
    EntityDataItem, EntityDataValue, ParticleOptions, RemoveMobEffect, UpdateMobEffect,
};
use plank_protocol::types::VarInt;
use plank_types::text::TranslationArg;
use plank_types::{GameMode, Identifier, TextComponent};

use crate::game::ServerState;
use crate::game::block_world::LevelBlocks;
use crate::game::commands::arguments::world::CommandWorld;
use crate::game::commands::arguments::{
    EntityArgument, EntitySelector, ResourceOrTagArgument, ResourceOrTagRef, command_error,
    text_arg,
};
use crate::game::commands::level_change::{source_target, target_level, with_level};
use crate::game::commands::tracker::ResponseTracker;
use crate::game::commands::world_impl::StateWorld;
use crate::game::commands::{
    Builder, BuilderExt, CommandOutcome, CommandRegistry, Context, Exec, command_error_key,
    command_error_key_with,
};
use crate::game::entities::SelectorTarget;

/// `Commands.LEVEL_GAMEMASTERS`.
const LEVEL: u8 = 2;

/// Living index of the effect particles (`DATA_EFFECT_PARTICLES`).
#[allow(
    dead_code,
    reason = "M10 seam: PL's tracker sends the effect data (living indices 10 and 11)"
)]
pub(in crate::game) const DATA_EFFECT_PARTICLES: u8 = 10;
/// Living index of the ambience flag (`DATA_EFFECT_AMBIENCE_ID`).
#[allow(
    dead_code,
    reason = "M10 seam: PL's tracker sends the effect data (living indices 10 and 11)"
)]
pub(in crate::game) const DATA_EFFECT_AMBIENCE: u8 = 11;

/// `<hideParticles>` after `<amplifier>`: the seconds argument, or `seconds` (infinite).
fn hide_node(registry: &mut CommandRegistry, seconds: Option<i32>) -> Builder {
    argument("hideParticles", bool_arg()).runs(registry, move |context, exec| {
        let seconds = seconds.map_or_else(|| get_integer(context, "seconds"), Ok)?;
        let amplifier = get_integer(context, "amplifier")?;
        let hide = get_bool(context, "hideParticles")?;
        give(context, exec, Some(seconds), amplifier, !hide)
    })
}

pub(super) fn register(registry: &mut CommandRegistry) {
    let timed = argument("seconds", integer_range(1, 1_000_000))
        .runs(registry, |context, exec| {
            let seconds = get_integer(context, "seconds")?;
            give(context, exec, Some(seconds), 0, true)
        })
        .then(
            argument("amplifier", integer_range(0, 255))
                .runs(registry, |context, exec| {
                    let seconds = get_integer(context, "seconds")?;
                    let amplifier = get_integer(context, "amplifier")?;
                    give(context, exec, Some(seconds), amplifier, true)
                })
                .then(hide_node(registry, None)),
        );
    let infinite = literal("infinite")
        .runs(registry, |context, exec| {
            give(context, exec, Some(-1), 0, true)
        })
        .then(
            argument("amplifier", integer_range(0, 255))
                .runs(registry, |context, exec| {
                    let amplifier = get_integer(context, "amplifier")?;
                    give(context, exec, Some(-1), amplifier, true)
                })
                .then(hide_node(registry, Some(-1))),
        );
    let give_node = literal("give").then(
        argument("targets", EntityArgument::entities()).then(
            argument("effect", effect_argument())
                .runs(registry, |context, exec| give(context, exec, None, 0, true))
                .then(timed)
                .then(infinite),
        ),
    );
    let clear_node = literal("clear")
        .runs(registry, |_, exec| {
            let target = source_target(exec)?;
            clear_all(exec, &[target])
        })
        .then(
            argument("targets", EntityArgument::entities())
                .runs(registry, |context, exec| {
                    let targets = targets(context, exec)?;
                    clear_all(exec, &targets)
                })
                .then(
                    argument("effect", effect_argument()).runs(registry, |context, exec| {
                        let targets = targets(context, exec)?;
                        clear_one(exec, &targets, &effect_ref(context)?)
                    }),
                ),
        );
    let node = literal("effect")
        .requires(Requirement::Level(LEVEL))
        .then(clear_node)
        .then(give_node);
    registry.register(node);
}

fn effect_argument() -> ResourceOrTagArgument {
    // 26.4 takes an effect or a tag of effects; 26.3's parser has no tag form (the tag is
    // refused below when the running version is 26.3).
    ResourceOrTagArgument::new(
        Identifier::minecraft("mob_effect").unwrap_or_else(|_| unreachable!("a valid registry id")),
    )
    .element_only_in_26_3()
}

/// `EntityArgument.getEntities`: the players and the store's entities the selector matches.
fn targets(
    context: &Context,
    exec: &mut Exec<'_>,
) -> Result<Vec<SelectorTarget>, CommandSyntaxError> {
    let selector = context.argument::<EntitySelector>("targets")?.clone();
    let source = exec.source().clone();
    let state = exec.state();
    let entities = state.command_entities();
    selector.targets(&source, &StateWorld::new(state), &entities)
}

/// `entity instanceof LivingEntity`: a player, a mob, or an armor stand (a `LivingEntity` in
/// vanilla, kept as a static record in Plank). The target's own level is asked for its
/// record, not the level the command runs in.
fn is_living(exec: &mut Exec<'_>, target: &SelectorTarget) -> bool {
    match target {
        SelectorTarget::Player(_) => true,
        SelectorTarget::Entity(entity) => with_level(exec, target_level(target), |exec| {
            exec.state()
                .level_blocks()
                .context_ref()
                .entities
                .get(entity.id)
                .is_some_and(|record| {
                    matches!(&record.kind, EntityKind::Mob(_))
                        || matches!(&record.kind, EntityKind::Static(stored)
                            if stored.kind() == Some(StaticKind::ArmorStand))
                })
        }),
    }
}

/// `LivingEntity.addEffect(instance, source)` on one target: the player port or the mob
/// living rule. `false` for a target that is not a living entity or refuses it.
fn give_one(exec: &mut Exec<'_>, target: &SelectorTarget, instance: &MobEffectInstance) -> bool {
    with_level(exec, target_level(target), |exec| match target {
        SelectorTarget::Player(player) => exec
            .state()
            .with_living(player.connection, |state, ctx| {
                effects::add_effect(state, ctx, instance.clone())
            })
            .unwrap_or(false),
        SelectorTarget::Entity(entity) => {
            let changed = {
                let mut world = exec.state().level_blocks();
                plank_game::entity::mob::living::give_effect(
                    &mut world,
                    entity.id,
                    instance.clone(),
                )
            };
            exec.state().drain_entity_events();
            changed
        }
    })
}

/// `LivingEntity.removeEffect(effect)` on one target.
fn clear_one_of(exec: &mut Exec<'_>, target: &SelectorTarget, effect: u32) -> bool {
    with_level(exec, target_level(target), |exec| match target {
        SelectorTarget::Player(player) => exec
            .state()
            .with_living(player.connection, |state, ctx| {
                effects::remove_effect(state, ctx, effect)
            })
            .unwrap_or(false),
        SelectorTarget::Entity(entity) => {
            let changed = {
                let mut world = exec.state().level_blocks();
                plank_game::entity::mob::living::clear_effect(&mut world, entity.id, effect)
            };
            exec.state().drain_entity_events();
            changed
        }
    })
}

/// `LivingEntity.removeAllEffects()` on one target.
fn clear_every(exec: &mut Exec<'_>, target: &SelectorTarget) -> bool {
    with_level(exec, target_level(target), |exec| match target {
        SelectorTarget::Player(player) => exec
            .state()
            .with_living(player.connection, effects::remove_all_effects)
            .unwrap_or(false),
        SelectorTarget::Entity(entity) => {
            let changed = {
                let mut world = exec.state().level_blocks();
                plank_game::entity::mob::living::clear_all_effects(&mut world, entity.id)
            };
            exec.state().drain_entity_events();
            changed
        }
    })
}

/// The parsed effect: its registry id and translatable name.
#[derive(Clone)]
struct Effect {
    id: u32,
    name: TextComponent,
}

fn effect_ref(context: &Context) -> Result<Vec<Effect>, CommandSyntaxError> {
    let resource = context.argument::<ResourceOrTagRef>("effect")?;
    let ids: Vec<Identifier> = if resource.tag {
        if !plank_data::game_data::current().at_least(plank_data::GameVersion::V26_4) {
            // 26.3 parses a bare effect id only: a tag is not a resource there.
            return Err(command_error(
                "argument.resource.not_found",
                vec![
                    text_arg(resource.printable()),
                    text_arg(resource.registry.to_string()),
                ],
            ));
        }
        let registry = plank_data::registry::static_registry(resource.registry.as_str());
        let tag = plank_data::tags::registry_tag(resource.registry.as_str(), resource.id.as_str());
        match tag.zip(registry) {
            Some((tag, registry)) => tag
                .ids
                .iter()
                .filter_map(|id| registry.entry(*id))
                .filter_map(|name| Identifier::parse(name).ok())
                .collect(),
            None => Vec::new(),
        }
    } else {
        vec![resource.id.clone()]
    };
    Ok(ids
        .into_iter()
        .map(|id| {
            let name = id.to_string();
            Effect {
                id: effect_id(&name),
                // `MobEffect.getDisplayName`: `effect.<namespace>.<path>`.
                name: TextComponent::translatable(
                    format!("effect.{}", name.replacen(':', ".", 1)),
                    vec![],
                ),
            }
        })
        .collect())
}

fn count(n: usize) -> i32 {
    i32::try_from(n).unwrap_or(i32::MAX)
}

/// `giveEffect(source, targets, effect, seconds, amplifier, showParticles)`.
#[allow(
    clippy::too_many_lines,
    clippy::if_not_else,
    reason = "one command with its 26.3 and 26.4 response forms, the 26.3 one first"
)]
fn give(
    context: &Context,
    exec: &mut Exec<'_>,
    seconds: Option<i32>,
    amplifier: i32,
    visible: bool,
) -> CommandOutcome {
    let targets = targets(context, exec)?;
    let effects = effect_ref(context)?;
    let modern = plank_data::game_data::current().at_least(plank_data::GameVersion::V26_4);
    if modern && effects.is_empty() {
        return Err(command_error_key("commands.effect.no_effects", vec![]));
    }
    let effect = effects
        .first()
        .cloned()
        .ok_or_else(|| command_error_key("commands.effect.give.failed", vec![]))?;
    let mut tracker: ResponseTracker<SelectorTarget> = ResponseTracker::new();
    for target in &targets {
        let living = is_living(exec, target);
        let mut added = 0;
        if living {
            for effect in &effects {
                // Each effect of a tag keeps its own duration rule.
                let instant = effects::behaviour::is_instantaneous(effect.id);
                let duration = match seconds {
                    Some(seconds) if instant || seconds == -1 => seconds,
                    Some(seconds) => seconds * 20,
                    None if instant => 1,
                    None => 600,
                };
                let instance =
                    MobEffectInstance::with_flags(effect.id, duration, amplifier, false, visible);
                // An instant effect can kill: the death runs in the target's own level.
                if give_one(exec, target, &instance) {
                    added += 1;
                }
            }
        }
        // 26.3 tracks only the living entities; 26.4 tracks every target (0 otherwise).
        if modern || living {
            tracker.track(target.clone(), added);
        }
    }
    let message = if !modern {
        // 26.3: one effect, named with the duration in whole seconds (which the translations
        // do not show), and the tracker's non-zero targets.
        if tracker.changed() == 0 {
            return Err(command_error_key("commands.effect.give.failed", vec![]));
        }
        let instant = effects::behaviour::is_instantaneous(effect.id);
        let duration = match seconds {
            Some(seconds) if instant || seconds == -1 => seconds,
            Some(seconds) => seconds * 20,
            None if instant => 1,
            None => 600,
        };
        let seconds = TranslationArg::Int(duration / 20);
        if let Some(only) = tracker.only_changed() {
            TextComponent::translatable_with(
                "commands.effect.give.success.single",
                vec![
                    effect.name.into(),
                    only.display_name().clone().into(),
                    seconds,
                ],
            )
        } else {
            TextComponent::translatable_with(
                "commands.effect.give.success.multiple",
                vec![
                    effect.name.into(),
                    TranslationArg::Int(count(tracker.changed())),
                    seconds,
                ],
            )
        }
    } else {
        if tracker.total() == 0 {
            return Err(if let Some(only) = tracker.only() {
                command_error_key_with(
                    "commands.effect.give.failed.single",
                    vec![
                        TranslationArg::Int(count(effects.len())),
                        only.display_name().clone().into(),
                    ],
                )
            } else {
                command_error_key_with(
                    "commands.effect.give.failed.multiple",
                    vec![
                        TranslationArg::Int(count(effects.len())),
                        TranslationArg::Int(count(tracker.count())),
                    ],
                )
            });
        }
        // The success message carries the total that changed, not the size of the tag.
        if let Some(only) = tracker.only_changed() {
            TextComponent::translatable_with(
                "commands.effect.give.success.single",
                vec![
                    TranslationArg::Int(tracker.total()),
                    only.display_name().clone().into(),
                ],
            )
        } else {
            TextComponent::translatable_with(
                "commands.effect.give.success.multiple",
                vec![
                    TranslationArg::Int(tracker.total()),
                    TranslationArg::Int(count(tracker.changed())),
                ],
            )
        }
    };
    exec.success(message, true);
    Ok(tracker.total().into())
}

/// `clearEffects(source, targets)`.
fn clear_all(exec: &mut Exec<'_>, targets: &[SelectorTarget]) -> CommandOutcome {
    let modern = plank_data::game_data::current().at_least(plank_data::GameVersion::V26_4);
    let mut tracker: ResponseTracker<SelectorTarget> = ResponseTracker::new();
    for target in targets {
        let living = is_living(exec, target);
        let removed = clear_every(exec, target);
        // 26.3 tracks only the living entities; 26.4 tracks every target.
        if modern || living {
            tracker.track_changed(target.clone(), removed);
        }
    }
    if tracker.changed() == 0 {
        return Err(command_error_key(
            "commands.effect.clear.everything.failed",
            vec![],
        ));
    }
    let message = if let Some(only) = tracker.only_changed() {
        TextComponent::translatable(
            "commands.effect.clear.everything.success.single",
            vec![only.display_name().clone()],
        )
    } else {
        TextComponent::translatable_with(
            "commands.effect.clear.everything.success.multiple",
            vec![TranslationArg::Int(count(tracker.changed()))],
        )
    };
    exec.success(message, true);
    Ok(tracker.total().into())
}

/// `clearEffect(source, targets, effect)`.
#[allow(
    clippy::if_not_else,
    reason = "the 26.3 form is written first, as in the source"
)]
fn clear_one(
    exec: &mut Exec<'_>,
    targets: &[SelectorTarget],
    effects: &[Effect],
) -> CommandOutcome {
    let modern = plank_data::game_data::current().at_least(plank_data::GameVersion::V26_4);
    if modern && effects.is_empty() {
        return Err(command_error_key("commands.effect.no_effects", vec![]));
    }
    let mut tracker: ResponseTracker<SelectorTarget> = ResponseTracker::new();
    for target in targets {
        let living = is_living(exec, target);
        let mut removed = 0;
        if living {
            for effect in effects {
                if clear_one_of(exec, target, effect.id) {
                    removed += 1;
                }
            }
        }
        // 26.3 tracks only the living entities; 26.4 tracks every target (0 otherwise).
        if modern || living {
            tracker.track(target.clone(), removed);
        }
    }
    let message = if !modern {
        // 26.3: the effect is named, and the tracker's non-zero targets.
        if tracker.changed() == 0 {
            return Err(command_error_key(
                "commands.effect.clear.specific.failed",
                vec![],
            ));
        }
        let effect = &effects[0];
        if let Some(only) = tracker.only_changed() {
            TextComponent::translatable(
                "commands.effect.clear.specific.success.single",
                vec![effect.name.clone(), only.display_name().clone()],
            )
        } else {
            TextComponent::translatable_with(
                "commands.effect.clear.specific.success.multiple",
                vec![
                    effect.name.clone().into(),
                    TranslationArg::Int(count(tracker.changed())),
                ],
            )
        }
    } else {
        if tracker.total() == 0 {
            return Err(if let Some(only) = tracker.only() {
                command_error_key(
                    "commands.effect.clear.specific.failed.single",
                    vec![only.display_name().clone()],
                )
            } else {
                command_error_key_with(
                    "commands.effect.clear.specific.failed.multiple",
                    vec![TranslationArg::Int(count(tracker.count()))],
                )
            });
        }
        if let Some(only) = tracker.only_changed() {
            TextComponent::translatable_with(
                "commands.effect.clear.specific.success.single",
                vec![
                    TranslationArg::Int(tracker.total()),
                    only.display_name().clone().into(),
                ],
            )
        } else {
            TextComponent::translatable_with(
                "commands.effect.clear.specific.success.multiple",
                vec![
                    TranslationArg::Int(tracker.total()),
                    TranslationArg::Int(count(tracker.changed())),
                ],
            )
        }
    };
    exec.success(message, true);
    Ok(tracker.total().into())
}

/// The living port of one player over the level (effects read neither armor nor the body
/// slots, so only the hands are carried).
struct PlayerLiving<'a> {
    world: LevelBlocks<'a>,
    entity_id: i32,
    hands: [ItemStack; 2],
    abilities: Abilities,
    main_arm_is_right: bool,
    has_shoulders: bool,
    silent: bool,
    /// The bed the player sleeps in, and where the player is.
    sleeping: Option<plank_types::BlockPos>,
    position: plank_types::Vec3,
    yaw: f32,
    pitch: f32,
    events: LivingEvents,
}

impl LivingCtx for PlayerLiving<'_> {
    fn entity_id(&self) -> i32 {
        self.entity_id
    }

    fn world(&mut self) -> &mut dyn BlockWorld {
        &mut self.world
    }

    fn equipment(&self, slot: EquipmentSlot) -> &ItemStack {
        static EMPTY: OnceLock<ItemStack> = OnceLock::new();
        match slot {
            EquipmentSlot::Mainhand => &self.hands[0],
            EquipmentSlot::Offhand => &self.hands[1],
            _ => EMPTY.get_or_init(|| ItemStack::EMPTY),
        }
    }

    fn abilities(&self) -> Abilities {
        self.abilities
    }

    fn main_arm_is_right(&self) -> bool {
        self.main_arm_is_right
    }

    fn is_silent(&self) -> bool {
        self.silent
    }

    fn has_shoulder_entities(&self) -> bool {
        self.has_shoulders
    }

    fn position(&self) -> plank_types::Vec3 {
        self.position
    }

    fn is_sleeping(&self) -> bool {
        self.sleeping.is_some()
    }

    fn stop_sleeping(&mut self) {
        let Some(bed) = self.sleeping.take() else {
            return;
        };
        let stand = crate::game::player::stand_up(
            &mut self.world,
            bed,
            self.position,
            self.yaw,
            self.pitch,
        );
        self.position = stand.pos;
        self.events.push(LivingEvent::StoppedSleeping {
            pos: stand.pos,
            yaw: stand.yaw,
            pitch: stand.pitch,
        });
    }

    fn events(&mut self) -> &mut LivingEvents {
        &mut self.events
    }
}

impl ServerState {
    /// Runs `act` on the living state of the player at `connection` with a living port over
    /// the level, then sends the effect events it raised ([`Self::send_effect_event`]); the
    /// other living events are returned in order for the caller. `None` without that player.
    pub(in crate::game) fn with_living_events<R>(
        &mut self,
        connection: ConnectionId,
        act: impl FnOnce(&mut LivingState, &mut dyn LivingCtx) -> R,
    ) -> Option<(R, Vec<LivingEvent>)> {
        let player = self.players.get_mut(&connection)?;
        let mut living = std::mem::take(player.living_mut());
        let entity_id = player.entity_id();
        let hands = [player.main_hand_stack(), player.off_hand_stack()];
        let main_arm_is_right = player.main_hand() == 1;
        let has_shoulders = !player.shoulders().is_empty();
        let silent = player.flags().silent;
        let sleeping = player.sleeping().map(|sleep| sleep.pos);
        let (position, yaw, pitch) = (player.pos(), player.yaw(), player.pitch());
        let mode = player.game_mode();
        let creative = mode == GameMode::Creative;
        let privileged = creative || mode == GameMode::Spectator;
        let abilities = Abilities {
            invulnerable: privileged,
            flying: player.is_flying(),
            may_fly: privileged,
            instabuild: creative,
        };
        let mut ctx = PlayerLiving {
            world: self.level_blocks(),
            entity_id,
            hands,
            abilities,
            main_arm_is_right,
            has_shoulders,
            silent,
            sleeping,
            position,
            yaw,
            pitch,
            events: LivingEvents::new(),
        };
        let result = act(&mut living, &mut ctx);
        let events = ctx.events.take();
        drop(ctx);
        if let Some(player) = self.players.get_mut(&connection) {
            *player.living_mut() = living;
        }
        let others = events
            .into_iter()
            .filter(|event| !self.send_effect_event(connection, event))
            .collect();
        Some((result, others))
    }

    /// [`Self::with_living_events`] for a command: the other living events go out as the
    /// living tick sends them ([`Self::apply_living_events`]), so an instant effect's health
    /// change sends Paper's lone `max_health` snapshot at once (`set_health` itself follows
    /// from the living tick's comparison).
    pub(in crate::game) fn with_living<R>(
        &mut self,
        connection: ConnectionId,
        act: impl FnOnce(&mut LivingState, &mut dyn LivingCtx) -> R,
    ) -> Option<R> {
        let (result, others) = self.with_living_events(connection, act)?;
        self.apply_living_events(connection, others);
        Some(result)
    }

    /// Sends what an effect event of the player at `connection` means: `update_mob_effect`
    /// (the event's snapshot, [`effects::Effects::take_wire`]) or `remove_mob_effect` to the
    /// player only, or an omen's sound at the player. `false` for any other event.
    pub(in crate::game) fn send_effect_event(
        &mut self,
        connection: ConnectionId,
        event: &LivingEvent,
    ) -> bool {
        let Some(player) = self.players.get_mut(&connection) else {
            return false;
        };
        let entity_id = VarInt(player.entity_id());
        match *event {
            LivingEvent::EffectUpdated { effect, .. } => {
                if let Some(wire) = player.living_mut().effects.take_wire(effect) {
                    player.send(&update_packet(entity_id, &wire));
                }
                true
            }
            LivingEvent::EffectRemoved { effect } => {
                player.send(&RemoveMobEffect {
                    entity_id,
                    effect: VarInt(i32::try_from(effect).unwrap_or(i32::MAX)),
                });
                true
            }
            LivingEvent::Sound {
                sound,
                volume,
                pitch,
                exclude_self: false,
            } => {
                let pos = player.pos();
                crate::game::inventory::play_sound_now(
                    self,
                    sound,
                    SoundSource::Players,
                    [pos.x, pos.y, pos.z],
                    volume,
                    pitch,
                );
                true
            }
            _ => false,
        }
    }

    /// The join and respawn resend: `update_mob_effect` without the blend bit for every
    /// active effect of the player at `connection`, in effect order.
    #[allow(
        dead_code,
        reason = "M10 seam: the join (PL) and the respawn (DR) resend the effects"
    )]
    pub(in crate::game) fn resend_player_effects(&mut self, connection: ConnectionId) {
        let Some(player) = self.players.get_mut(&connection) else {
            return;
        };
        let entity_id = VarInt(player.entity_id());
        for wire in player.living().effects.resend_wires() {
            player.send(&update_packet(entity_id, &wire));
        }
    }
}

pub(in crate::game) fn update_packet(entity_id: VarInt, wire: &EffectWire) -> UpdateMobEffect {
    UpdateMobEffect {
        entity_id,
        effect: VarInt(i32::try_from(wire.effect).unwrap_or(i32::MAX)),
        amplifier: VarInt(wire.amplifier),
        duration: VarInt(wire.duration),
        flags: wire.flags(),
    }
}

/// The particle option of an effect particle.
#[allow(
    dead_code,
    reason = "M10 seam: PL's tracker sends the effect data (living indices 10 and 11)"
)]
pub(in crate::game) fn particle_option(particle: EffectParticle) -> ParticleOptions {
    match particle {
        EffectParticle::Colored(argb) => ParticleOptions::EntityEffect(argb),
        EffectParticle::Simple(id) => ParticleOptions::Simple(i32::try_from(id).unwrap_or(0)),
    }
}

/// The synched values the effects set since the last call, as entity data items (living
/// index 10, the particle list; index 11, the ambience), in index order: the tracker sends
/// them to the player and its trackers with the rest of the entity's data. Invisibility and
/// glowing ([`effects::EffectsData`]) go into the shared flags.
#[allow(
    dead_code,
    reason = "M10 seam: PL's tracker sends the effect data (living indices 10 and 11)"
)]
pub(in crate::game) fn take_effect_data(living: &mut LivingState) -> Vec<EntityDataItem> {
    let changes = living.effects.take_data_changes();
    let mut items = Vec::new();
    if let Some(particles) = changes.particles {
        items.push(EntityDataItem {
            index: DATA_EFFECT_PARTICLES,
            value: EntityDataValue::Particles(particles.into_iter().map(particle_option).collect()),
        });
    }
    if let Some(ambient) = changes.ambient {
        items.push(EntityDataItem {
            index: DATA_EFFECT_AMBIENCE,
            value: EntityDataValue::Boolean(ambient),
        });
    }
    items
}

#[cfg(test)]
mod tests {
    use plank_ports::Outbound;
    use plank_protocol::Decode;
    use plank_protocol::ids::play::clientbound as cb;
    use plank_protocol::packets::play::UpdateAttributes;

    use super::super::setblock::test_support::{Server, args, key, server};
    use super::*;

    /// Alex's `update_mob_effect` and `remove_mob_effect` packets since the recording was last
    /// cleared (by [`Server::chats`]): `(effect, amplifier, duration, flags)`, flags `None` for
    /// a removal.
    fn effect_packets(server: &Server) -> Vec<(u32, i32, i32, Option<u8>)> {
        let recorded = server.alex.0.lock().unwrap();
        recorded
            .iter()
            .filter_map(|m| match m {
                Outbound::Packet(bytes) => {
                    let mut body: &[u8] = bytes;
                    let id = VarInt::decode(&mut body).ok()?.0;
                    match id {
                        cb::UPDATE_MOB_EFFECT => {
                            let p = UpdateMobEffect::decode(&mut body).ok()?;
                            Some((
                                u32::try_from(p.effect.0).ok()?,
                                p.amplifier.0,
                                p.duration.0,
                                Some(p.flags),
                            ))
                        }
                        cb::REMOVE_MOB_EFFECT => {
                            let p = RemoveMobEffect::decode(&mut body).ok()?;
                            Some((u32::try_from(p.effect.0).ok()?, 0, 0, None))
                        }
                        _ => None,
                    }
                }
                _ => None,
            })
            .collect()
    }

    fn rendered(server: &mut Server) -> Vec<(String, Vec<String>)> {
        server
            .chats()
            .iter()
            .map(|chat| (key(chat), args(chat)))
            .collect()
    }

    fn id(name: &str) -> u32 {
        effect_id(&format!("minecraft:{name}"))
    }

    #[test]
    fn effect_command_give_clear_feedback() {
        let mut server = server();
        server.run("effect give Alex minecraft:speed 30 1");
        // Default flags: visible, icon, blend (S14).
        assert_eq!(
            effect_packets(&server),
            [(id("speed"), 1, 600, Some(0b1110))]
        );
        assert_eq!(
            rendered(&mut server),
            [(
                "commands.effect.give.success.single".to_owned(),
                vec![
                    "effect.minecraft.speed".to_owned(),
                    "Alex".to_owned(),
                    "30".to_owned()
                ]
            )]
        );
        // A stronger one updates without the blend bit; a weaker, shorter one is refused
        // with no packet.
        server.run("effect give Alex speed 10 3 true");
        assert_eq!(
            effect_packets(&server),
            [(id("speed"), 3, 200, Some(0b0000))]
        );
        server.chats();
        server.run("effect give Alex speed 5 0 true");
        assert!(effect_packets(&server).is_empty());
        assert_eq!(server.only_key(), "commands.effect.give.failed");
        // `hideParticles`: blend only; infinite: -1; instantaneous: ticks, 1 by default.
        server.run("effect give Alex minecraft:haste infinite 2 true");
        assert_eq!(
            effect_packets(&server),
            [(id("haste"), 2, -1, Some(0b1000))]
        );
        server.chats();
        server.run("effect give Alex minecraft:instant_health");
        assert_eq!(
            effect_packets(&server),
            [(id("instant_health"), 0, 1, Some(0b1110))]
        );
        server.chats();
        server.run("effect give Alex minecraft:saturation 7");
        assert_eq!(effect_packets(&server)[0].2, 7, "instantaneous: ticks");
        server.chats();
        server.run("effect give Alex minecraft:luck");
        assert_eq!(effect_packets(&server)[0].2, 600, "30 seconds by default");
        server.chats();
        let living = server.state.players[&1].living();
        let amount = living
            .attributes
            .modifier("minecraft:movement_speed", "minecraft:effect.speed")
            .map(|m| m.amount)
            .unwrap();
        assert!((amount - 0.8).abs() < 1e-6, "{amount}");
        // Clear one, then every effect: one removal per effect, in effect order.
        server.run("effect clear Alex speed");
        assert_eq!(effect_packets(&server), [(id("speed"), 0, 0, None)]);
        assert_eq!(
            rendered(&mut server),
            [(
                "commands.effect.clear.specific.success.single".to_owned(),
                vec!["effect.minecraft.speed".to_owned(), "Alex".to_owned()]
            )]
        );
        server.run("effect clear Alex speed");
        assert_eq!(server.only_key(), "commands.effect.clear.specific.failed");
        server.run("effect clear");
        let removals: Vec<u32> = effect_packets(&server).iter().map(|p| p.0).collect();
        assert_eq!(
            removals,
            [
                id("haste"),
                id("instant_health"),
                id("saturation"),
                id("luck")
            ]
        );
        assert_eq!(
            rendered(&mut server),
            [(
                "commands.effect.clear.everything.success.single".to_owned(),
                vec!["Alex".to_owned()]
            )]
        );
        server.run("effect clear Alex");
        assert_eq!(server.only_key(), "commands.effect.clear.everything.failed");
        server.run("effect give Alex minecraft:nope");
        assert_eq!(server.only_key(), "argument.resource.not_found");
        server.run("effect give Nobody minecraft:speed");
        assert_eq!(server.only_key(), "argument.entity.notfound.entity");
    }

    /// The effect command reaches a mob: the pig takes the effect through the mob living
    /// rules and the feedback names it; clear one and clear all take it back.
    #[test]
    fn effect_command_reaches_a_mob() {
        let mut server = server();
        let at = plank_types::Vec3::new(0.5, -60.0, 0.5);
        let pig = server
            .state
            .summon_entity("minecraft:pig", at, None)
            .unwrap();
        let effects = |server: &Server| -> Vec<u32> {
            match &server
                .state
                .block_changes
                .context
                .entities
                .get(pig)
                .unwrap()
                .kind
            {
                EntityKind::Mob(mob) => mob.living.effects.active.keys().copied().collect(),
                other => panic!("{other:?}"),
            }
        };
        server.run("effect give @e[type=minecraft:pig] minecraft:speed 30 1");
        assert_eq!(effects(&server), [id("speed")]);
        assert_eq!(
            rendered(&mut server),
            [(
                "commands.effect.give.success.single".to_owned(),
                vec![
                    "effect.minecraft.speed".to_owned(),
                    "Pig".to_owned(),
                    "30".to_owned()
                ]
            )]
        );
        server.run("effect clear @e[type=minecraft:pig] minecraft:speed");
        assert!(effects(&server).is_empty());
        assert_eq!(
            rendered(&mut server),
            [(
                "commands.effect.clear.specific.success.single".to_owned(),
                vec!["effect.minecraft.speed".to_owned(), "Pig".to_owned()]
            )]
        );
        server.run("effect give @e[type=minecraft:pig] minecraft:haste 30");
        server.chats();
        server.run("effect clear @e[type=minecraft:pig]");
        assert!(effects(&server).is_empty());
        assert_eq!(
            rendered(&mut server),
            [(
                "commands.effect.clear.everything.success.single".to_owned(),
                vec!["Pig".to_owned()]
            )]
        );
        // Clearing again fails: nothing was removed.
        server.run("effect clear @e[type=minecraft:pig]");
        assert_eq!(server.only_key(), "commands.effect.clear.everything.failed");
        // A non-living target: tracked with 0 in 26.4, not tracked at all in 26.3.
        let boat = server
            .state
            .summon_entity(
                "minecraft:oak_boat",
                plank_types::Vec3::new(2.5, -60.0, 0.5),
                None,
            )
            .unwrap();
        assert!(boat > 0);
        server.run("effect give @e[type=minecraft:oak_boat] minecraft:speed");
        assert_eq!(server.only_key(), "commands.effect.give.failed");
        plank_data::game_data::with_version(plank_data::GameVersion::V26_4, || {
            server.run("effect give @e[type=minecraft:oak_boat] minecraft:speed");
        });
        assert_eq!(server.only_key(), "commands.effect.give.failed.single");
        // An armor stand is a LivingEntity in vanilla, but Plank's static stand has no
        // living state: it counts as a target and changes nothing (known difference).
        let stand = server
            .state
            .summon_entity(
                "minecraft:armor_stand",
                plank_types::Vec3::new(3.5, -60.0, 0.5),
                None,
            )
            .unwrap();
        assert!(stand > 0);
        plank_data::game_data::with_version(plank_data::GameVersion::V26_4, || {
            server.run("effect give @e[type=minecraft:armor_stand] minecraft:speed");
        });
        assert_eq!(server.only_key(), "commands.effect.give.failed.single");
    }

    /// A mob in another level is a living target: its record is asked for in its own level,
    /// not the one the command runs in. Give, clear one and clear all reach the nether pig
    /// from an overworld command, in both versions.
    #[test]
    fn a_mob_in_another_level_is_living() {
        use plank_ports::LevelId;

        use crate::game::commands::builtin::setblock::test_support::join;
        use crate::game::tests::levels::{run, saved_in, state_with_levels, three_levels};

        let (mut state, storage, channel) = state_with_levels(three_levels(), &[LevelId::NETHER]);
        storage.script_player(plank_types::GameProfile::offline("Alex").id, saved_in(1));
        let _alex = join(&mut state, &storage, &channel, 1, "Alex");
        run(&mut state, &storage, &channel, 8);
        // A pig in the nether; the command runs as Alex in the overworld.
        let pig = state
            .in_level(LevelId::NETHER, false, |state| {
                state.summon_entity(
                    "minecraft:pig",
                    plank_types::Vec3::new(0.5, 64.0, 0.5),
                    None,
                )
            })
            .unwrap()
            .unwrap();
        let effects = |state: &mut ServerState| -> Vec<u32> {
            state
                .in_level(LevelId::NETHER, false, |state| {
                    let world = state.level_blocks();
                    match &world.context_ref().entities.get(pig).unwrap().kind {
                        EntityKind::Mob(mob) => mob.living.effects.active.keys().copied().collect(),
                        other => panic!("{other:?}"),
                    }
                })
                .unwrap()
        };
        for version in [
            plank_data::GameVersion::V26_3,
            plank_data::GameVersion::V26_4,
        ] {
            plank_data::game_data::with_version(version, || {
                state.console_command("effect give @e[type=minecraft:pig] minecraft:speed 30");
                assert_eq!(effects(&mut state), [id("speed")], "{version}");
                state.console_command("effect clear @e[type=minecraft:pig] minecraft:speed");
                assert!(effects(&mut state).is_empty(), "{version}");
                state.console_command("effect give @e[type=minecraft:pig] minecraft:haste 30");
                state.console_command("effect clear @e[type=minecraft:pig]");
                assert!(effects(&mut state).is_empty(), "{version}");
            });
        }
    }

    /// The content gate: a name only 26.4 has is unknown to a 26.3 session in every command
    /// argument (item, block, entity type, effect), with the official error, and works in
    /// 26.4.
    #[test]
    fn a_name_only_in_26_4_is_refused_in_26_3() {
        let mut server = server();
        for (command, error) in [
            ("give Alex ice_ball", "argument.item.id.invalid"),
            ("setblock 0 -60 0 icicle", "argument.block.id.invalid"),
            ("summon frostbite", "argument.resource.not_found"),
            ("effect give Alex freezing", "argument.resource.not_found"),
        ] {
            server.run(command);
            assert_eq!(server.only_key(), error, "{command}");
            server.chats();
        }
        plank_data::game_data::with_version(plank_data::GameVersion::V26_4, || {
            for (command, success) in [
                ("give Alex ice_ball", "commands.give.success"),
                ("setblock 0 -60 0 icicle", "commands.setblock.success"),
                ("summon frostbite", "commands.summon.success"),
                ("effect give Alex freezing", "commands.effect.give.success"),
            ] {
                server.run(command);
                let chats = server.chats();
                let first = chats.first().map_or_else(String::new, key);
                assert!(first.starts_with(success), "{command}: {first} ({chats:?})");
            }
        });
    }

    #[test]
    fn effect_data_for_the_tracker_and_the_resend() {
        let mut server = server();
        server.run("effect give Alex minecraft:speed 30 1");
        server.run("effect give Alex minecraft:weaving 30 0 true");
        server.chats();
        // Synced right before the tracker pass; weaving's hidden particles are left out.
        let living = server.state.players.get_mut(&1).unwrap().living_mut();
        let items = take_effect_data(living);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].index, DATA_EFFECT_PARTICLES);
        assert_eq!(
            items[0].value,
            EntityDataValue::Particles(vec![ParticleOptions::EntityEffect(0xFF33_EBFF)])
        );
        server.state.with_living(1, effects::tick_effects);
        let living = server.state.players.get_mut(&1).unwrap().living_mut();
        assert!(take_effect_data(living).is_empty(), "nothing changed");
        server.state.resend_player_effects(1);
        assert_eq!(
            effect_packets(&server),
            [
                (id("speed"), 1, 599, Some(0b0110)),
                (id("weaving"), 0, 599, Some(0b0000))
            ]
        );
    }
    /// The command path forwards the living events that are not the effects': clearing
    /// Health Boost lowers the maximum health below the health, whose change sends Paper's
    /// lone `max_health` snapshot at once, as the living tick does.
    #[test]
    fn a_health_change_from_the_command_sends_the_max_health_snapshot() {
        let mut server = server();
        server.run("effect give Alex minecraft:health_boost 30 0");
        server
            .state
            .players
            .get_mut(&1)
            .unwrap()
            .living_mut()
            .health = 24.0;
        server.chats();
        server.run("effect clear Alex minecraft:health_boost");
        assert!((server.state.players[&1].living().health - 20.0).abs() < 1e-6);
        let recorded = server.alex.0.lock().unwrap();
        let snapshots: Vec<UpdateAttributes> = recorded
            .iter()
            .filter_map(|m| match m {
                Outbound::Packet(bytes) => {
                    let mut body: &[u8] = bytes;
                    let id = VarInt::decode(&mut body).ok()?.0;
                    (id == cb::UPDATE_ATTRIBUTES)
                        .then(|| UpdateAttributes::decode(&mut body).ok())
                        .flatten()
                }
                _ => None,
            })
            .collect();
        assert_eq!(snapshots.len(), 1, "{snapshots:?}");
        let [only] = snapshots[0].attributes.as_slice() else {
            panic!("one attribute: {snapshots:?}");
        };
        assert!(only.modifiers.is_empty());
        assert!((only.base - 20.0).abs() < 1e-9);
    }
}
