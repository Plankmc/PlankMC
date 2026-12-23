//! The item-use kinds (M10b design B32, M10 design D29 extended): what a used stack is
//! ([`kind`]), how long its use lasts ([`use_duration`]), whether its use starts ([`start`]),
//! its per-tick work ([`on_use_tick`]) and its release ([`release_using`]).
//!
//! The kinds follow vanilla's `Item.use` overrides, then the components: bows, crossbows and
//! tridents by item (their classes), spyglasses and goat horns by item, then a `consumable`,
//! a `blocks_attacks` item (shields) and a `kinetic_weapon` (spears). Bows, crossbows,
//! tridents, shields and spears are used for 72000 ticks.
//!
//! Starting (`Item.use` until `startUsingItem`): a consumable starts through
//! [`super::consume::start_consuming`] (the caller runs it first), so [`start`] leaves it; a
//! bow needs ammunition or infinite materials; a crossbow already charged is not *used* (its
//! shot is [`super::shoot::use_item`]), one with ammunition resets the shared charging-sound
//! flags and starts; a trident starts unless [`super::shoot::trident_refused`]; a shield always
//! starts; a spear starts and plays its use sound ([`crate::combat::spear::use_start`]). An item
//! on cooldown never reaches this (the caller refuses it silently, M10 D29). The spyglass and
//! the goat horn are classified but not started (no package of M10b owns them).
//!
//! The per-tick work and the release dispatch into the owners' modules: a consumable's sounds
//! ([`super::consume::on_use_tick`]), the crossbow's charge
//! ([`super::shoot::crossbow_use_tick`]), the spear's kinetic charge
//! ([`crate::combat::spear::kinetic_tick`]); the bow's and the trident's release
//! ([`super::shoot::release_bow`], [`super::shoot::release_trident`]); the crossbow only
//! reports on release (`useOnRelease`: the use ticks once more).

use plank_items::{ComponentType, ComponentValue, ItemStack};

use super::bundle;
use super::consume;
use super::instrument;
use super::place_context::Hand;
use super::shoot;
use crate::inventory::cooldowns;
use crate::inventory::durability::{self, Durability};
use crate::inventory::use_state::slot_of;
use crate::living::LivingEvent;
use crate::living::{LivingCtx, LivingState};
use crate::world::events::SoundSource;
use crate::world::game_event::{GameEvent, GameEventContext};

/// The use duration of bows, crossbows, tridents, shields and spears (ticks).
pub const LONG_USE: i32 = 72000;

/// `SpyglassItem.USE_DURATION`: how long the spyglass is used (ticks).
pub const SPYGLASS_USE: i32 = 1200;

/// What kind of use a stack has (B32).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UseKind {
    /// A `consumable` (food, potions, ...; M10 D30).
    Consumable,
    /// `minecraft:bow`.
    Bow,
    /// `minecraft:crossbow`.
    Crossbow,
    /// `minecraft:trident`.
    Trident,
    /// A `blocks_attacks` item (shields).
    Shield,
    /// A `kinetic_weapon` (spears).
    Spear,
    /// `minecraft:spyglass`.
    Spyglass,
    /// `minecraft:goat_horn` (not started in M10b).
    GoatHorn,
    /// `minecraft:brush` (started by `useOn`, never by `use`).
    Brush,
    /// `minecraft:bundle` (its contents are thrown while it is used).
    Bundle,
    /// Nothing to use.
    None,
}

impl UseKind {
    /// `useOnRelease`: the use is meant to end with a release (the crossbow).
    pub const fn use_on_release(self) -> bool {
        matches!(self, Self::Crossbow)
    }
}

/// The use kind of `stack` (B32; see the module documentation for the order).
pub fn kind(stack: &ItemStack) -> UseKind {
    if stack.is_empty() {
        return UseKind::None;
    }
    match stack.item().name() {
        "minecraft:bow" => return UseKind::Bow,
        "minecraft:crossbow" => return UseKind::Crossbow,
        "minecraft:trident" => return UseKind::Trident,
        "minecraft:spyglass" => return UseKind::Spyglass,
        "minecraft:goat_horn" => return UseKind::GoatHorn,
        "minecraft:brush" => return UseKind::Brush,
        _ => {}
    }
    // Every bundle item has the bundle class, dyed ones included: its default
    // `bundle_contents` component says so, not the item name.
    if stack
        .defaults()
        .get(ComponentType::BUNDLE_CONTENTS)
        .is_some()
    {
        return UseKind::Bundle;
    }
    if consume::consumable(stack).is_some() {
        UseKind::Consumable
    } else if stack.has(ComponentType::BLOCKS_ATTACKS) {
        UseKind::Shield
    } else if stack.has(ComponentType::KINETIC_WEAPON) {
        UseKind::Spear
    } else {
        UseKind::None
    }
}

/// The use duration of `stack` in ticks (`getUseDuration`): 72000 for bows, crossbows,
/// tridents, shields and spears, the spyglass's 1200, a goat horn's instrument duration
/// (seconds × 20), a consumable's consume time, `None` for the rest.
pub fn use_duration(stack: &ItemStack) -> Option<i32> {
    match kind(stack) {
        UseKind::Bow | UseKind::Crossbow | UseKind::Trident | UseKind::Shield | UseKind::Spear => {
            Some(LONG_USE)
        }
        UseKind::Consumable => consume::use_duration(stack),
        UseKind::Brush => Some(200),
        UseKind::Bundle => Some(bundle::USE_DURATION),
        UseKind::Spyglass => Some(SPYGLASS_USE),
        UseKind::GoatHorn => Some(instrument_ticks(stack)),
        UseKind::None => None,
    }
}

/// `InstrumentItem.getUseDuration`: the instrument's seconds in ticks, 0 without one.
#[allow(
    clippy::cast_possible_truncation,
    reason = "vanilla's (int) cast of the tick count"
)]
fn instrument_ticks(stack: &ItemStack) -> i32 {
    instrument::of(stack).map_or(0, |instrument| {
        (instrument.use_duration * 20.0).floor() as i32
    })
}

/// Whether the item's class overrides `Item.use`, so the default consumable action never
/// runs for it: the items [`kind`] starts for their own use (a bow, a trident, a bundle, ...).
/// The instant classes (throwers, a fishing rod, a bucket, ...) are asked where they live.
pub fn overrides_default_use(stack: &ItemStack) -> bool {
    matches!(
        kind(stack),
        UseKind::Bow
            | UseKind::Crossbow
            | UseKind::Trident
            | UseKind::Spyglass
            | UseKind::GoatHorn
            | UseKind::Brush
            | UseKind::Bundle
    )
}

/// Whether a crossbow holds charged projectiles (`CrossbowItem.isCharged`).
pub fn is_charged(stack: &ItemStack) -> bool {
    matches!(
        stack.get(ComponentType::CHARGED_PROJECTILES),
        Some(ComponentValue::ChargedProjectiles(list)) if !list.is_empty()
    )
}

/// How a `use_item` on a used-over-time item went (B32).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UseStart {
    /// Not an item [`start`] starts (consumables, a charged crossbow, the rest): the other
    /// item rules go on.
    NotUsed,
    /// The use cannot start (`FAIL`: no ammunition, a trident about to break, Riptide out of
    /// water): nothing is sent.
    Refused,
    /// The use started (`startUsingItem`): the living flags with the next tracker pass and
    /// the used stack's `set_equipment` to the trackers.
    Started,
}

/// `Item.use` up to `startUsingItem` for `stack` in `hand` (B32; see the module
/// documentation).
pub fn start(
    state: &mut LivingState,
    ctx: &mut dyn LivingCtx,
    hand: Hand,
    stack: &ItemStack,
) -> UseStart {
    let infinite = ctx.abilities().instabuild;
    let kind = kind(stack);
    let starts = match kind {
        UseKind::Bow => infinite || shoot::find_ammunition(ctx, stack).is_some(),
        UseKind::Crossbow => {
            if is_charged(stack) {
                return UseStart::NotUsed;
            }
            let loadable = infinite || shoot::find_ammunition(ctx, stack).is_some();
            if loadable {
                ctx.world().context().crossbow_sounds = crate::world::CrossbowSoundFlags::default();
            }
            loadable
        }
        UseKind::Trident => !shoot::trident_refused(ctx, stack),
        UseKind::Shield | UseKind::Spear | UseKind::Bundle => true,
        UseKind::Spyglass => {
            play_use_sound(ctx, "minecraft:item.spyglass.use", SoundSource::Players);
            award_used(ctx, stack);
            true
        }
        UseKind::GoatHorn => {
            let Some(instrument) = instrument::of(stack) else {
                // `InstrumentItem.use`: a horn without an instrument fails.
                return UseStart::Refused;
            };
            #[allow(
                clippy::cast_possible_truncation,
                reason = "vanilla's (int) cast of the tick count"
            )]
            let ticks = (instrument.use_duration * 20.0).floor() as i32;
            // `InstrumentItem.use` starts the use before it plays: the start vibration
            // precedes the instrument-play event (the tail's start then does nothing).
            state.use_state.start(hand, stack.clone(), ticks);
            crate::inventory::use_state::flush_use_vibrations_ctx(state, ctx);
            if let Some(sound) = instrument::sound_id(&instrument.sound) {
                ctx.events().push(LivingEvent::SourcedSound {
                    sound,
                    source: SoundSource::Records,
                    volume: instrument.range / 16.0,
                    pitch: 1.0,
                    exclude_self: false,
                });
            }
            let id = ctx.entity_id();
            let pos = ctx.position();
            ctx.world().post_game_event(
                GameEvent::INSTRUMENT_PLAY,
                pos,
                &GameEventContext::of(crate::entity::EntityRef::Player(id)),
            );
            if instrument.durability_damage > 0 {
                let mut damaged = stack.clone();
                let infinite = ctx.abilities().instabuild;
                let changed = durability::hurt_and_break(
                    &mut damaged,
                    instrument.durability_damage,
                    infinite,
                    &mut ctx.world().context().entity_random,
                );
                if changed != Durability::Unchanged {
                    ctx.set_equipment(slot_of(hand), damaged);
                }
            }
            ctx.events().push(LivingEvent::ItemCooldown {
                group: cooldowns::group_of(stack),
                ticks,
            });
            award_used(ctx, stack);
            true
        }
        UseKind::Consumable | UseKind::Brush | UseKind::None => {
            return UseStart::NotUsed;
        }
    };
    if !starts {
        return UseStart::Refused;
    }
    state
        .use_state
        .start(hand, stack.clone(), use_duration(stack).unwrap_or(LONG_USE));
    // `startUsingItem`'s vibration goes out with the start (`causeUseVibration`).
    crate::inventory::use_state::flush_use_vibrations_ctx(state, ctx);
    if kind == UseKind::Spear {
        crate::combat::spear::use_start(ctx, stack);
    }
    UseStart::Started
}

/// `ItemStack.onUseTick` of the stack in use, `remaining` ticks before the countdown (B32):
/// the consumable's sounds for any stack carrying one, then the kinetic weapon's hits when
/// the stack has one, else the item's own per-tick work (the crossbow's charge, the brush,
/// the bundle's throws).
pub fn on_use_tick(
    state: &mut LivingState,
    ctx: &mut dyn LivingCtx,
    stack: &ItemStack,
    remaining: i32,
) {
    // `Consumable.shouldEmitParticlesAndSounds` runs before the item's own tick and is not
    // exclusive with it.
    consume::on_use_tick(state, ctx, stack);
    // `if (kineticWeapon != null && !level.isClientSide()) ... else getItem().onUseTick(...)`.
    if stack.has(ComponentType::KINETIC_WEAPON) {
        crate::combat::spear::kinetic_tick(state, ctx, stack, remaining);
        return;
    }
    match kind(stack) {
        UseKind::Crossbow => shoot::crossbow_use_tick(state, ctx, stack, remaining),
        UseKind::Brush => crate::block_entity::brushable::on_use_tick(state, ctx, stack, remaining),
        UseKind::Bundle => bundle::on_use_tick(state, ctx, stack, remaining),
        _ => {}
    }
}

/// `Item.releaseUsing` of the stack in use with `remaining` ticks left (B32): the bow shoots,
/// the trident is thrown, the spyglass plays its stop sound; the others do nothing.
pub fn release_using(
    state: &mut LivingState,
    ctx: &mut dyn LivingCtx,
    stack: &ItemStack,
    remaining: i32,
) {
    match kind(stack) {
        UseKind::Bow => shoot::release_bow(state, ctx, stack, remaining),
        UseKind::Trident => shoot::release_trident(state, ctx, stack, remaining),
        UseKind::Spyglass => stop_spyglass(ctx),
        _ => {}
    }
}

/// `Item.finishUsingItem` of a completed use: the spyglass stops with its sound; the
/// consumable's own finish runs after this (the others do nothing).
pub fn finish_using(ctx: &mut dyn LivingCtx, stack: &ItemStack) {
    if kind(stack) == UseKind::Spyglass {
        stop_spyglass(ctx);
    }
}

/// `SpyglassItem.stopUsing`: the stop sound.
fn stop_spyglass(ctx: &mut dyn LivingCtx) {
    play_use_sound(
        ctx,
        "minecraft:item.spyglass.stop_using",
        SoundSource::Players,
    );
}

/// The spyglass's sounds (to everyone nearby, the user included); 26.3 plays them through
/// `Player.playSound`, which does not read the silent flag.
fn play_use_sound(ctx: &mut dyn LivingCtx, name: &str, source: SoundSource) {
    if ctx.is_silent() && (!ctx.is_player() || crate::living::mutes_own_sound(true)) {
        return;
    }
    if let Some(sound) = consume::named_sound(name) {
        ctx.events().push(LivingEvent::SourcedSound {
            sound,
            source,
            volume: 1.0,
            pitch: 1.0,
            exclude_self: false,
        });
    }
}

/// `Player.awardStat(Stats.ITEM_USED.get(item))` of a use.
fn award_used(ctx: &mut dyn LivingCtx, stack: &ItemStack) {
    let player = ctx.entity_id();
    let item = stack.item().name();
    ctx.world()
        .context()
        .award
        .award(player, crate::stat::StatKind::Used, item, 1);
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "test data")]
mod tests {
    use plank_items::ItemId;

    use super::*;

    fn stack(name: &str) -> ItemStack {
        plank_mojang::testing::install_registries().expect("official server jar");
        ItemStack::of(ItemId::from_name(name).unwrap(), 1)
    }

    /// B32: the classification and the durations.
    #[test]
    fn use_kinds_and_durations() {
        let cases = [
            ("minecraft:bow", UseKind::Bow, Some(LONG_USE)),
            ("minecraft:crossbow", UseKind::Crossbow, Some(LONG_USE)),
            ("minecraft:trident", UseKind::Trident, Some(LONG_USE)),
            ("minecraft:shield", UseKind::Shield, Some(LONG_USE)),
            ("minecraft:iron_spear", UseKind::Spear, Some(LONG_USE)),
            ("minecraft:spyglass", UseKind::Spyglass, Some(SPYGLASS_USE)),
            ("minecraft:goat_horn", UseKind::GoatHorn, Some(140)),
            ("minecraft:bread", UseKind::Consumable, Some(32)),
            ("minecraft:stone", UseKind::None, None),
        ];
        for (name, expected, duration) in cases {
            let item = stack(name);
            assert_eq!(kind(&item), expected, "{name}");
            assert_eq!(use_duration(&item), duration, "{name}");
        }
        // A dyed bundle is a bundle item too: its default components say so, not its name.
        let red = stack("minecraft:red_bundle");
        assert_eq!(kind(&red), UseKind::Bundle);
        assert_eq!(
            use_duration(&red),
            Some(crate::interaction::bundle::USE_DURATION)
        );
        assert_eq!(kind(&ItemStack::EMPTY), UseKind::None);
        assert!(!is_charged(&stack("minecraft:crossbow")));
        assert!(UseKind::Crossbow.use_on_release());
        assert!(!UseKind::Bow.use_on_release());
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "test data")]
mod use_start_tests {
    use plank_items::components::equippable::EquipmentSlot;
    use plank_types::Vec3;

    use super::*;
    use crate::living::{Abilities, LivingEvents};
    use crate::world::memory::MemoryWorld;
    use crate::world::{BlockWorld, PlayerFacts};

    const ID: i32 = 5;

    struct Ctx {
        world: MemoryWorld,
        main: ItemStack,
        events: LivingEvents,
        silent: bool,
    }

    impl LivingCtx for Ctx {
        fn entity_id(&self) -> i32 {
            ID
        }

        fn world(&mut self) -> &mut dyn BlockWorld {
            &mut self.world
        }

        fn equipment(&self, slot: EquipmentSlot) -> &ItemStack {
            if slot == EquipmentSlot::Mainhand {
                &self.main
            } else {
                crate::living::empty_stack()
            }
        }

        fn abilities(&self) -> Abilities {
            Abilities::default()
        }

        fn events(&mut self) -> &mut LivingEvents {
            &mut self.events
        }

        fn is_silent(&self) -> bool {
            self.silent
        }
    }

    fn stack(name: &str) -> ItemStack {
        ItemStack::of(plank_items::ItemId::from_name(name).unwrap(), 1)
    }

    /// A silent player's spyglass: 26.3 plays it through `Player.playSound`, which does not
    /// read the flag; 26.4 goes through `Entity.playSound(sound)`, which does.
    #[test]
    fn a_silent_players_spyglass_by_version() {
        use plank_data::{GameVersion, game_data};

        for (version, heard) in [(GameVersion::V26_3, 2), (GameVersion::V26_4, 0)] {
            game_data::with_version(version, || {
                let mut ctx = Ctx {
                    world: MemoryWorld::new(),
                    main: ItemStack::EMPTY,
                    events: LivingEvents::default(),
                    silent: true,
                };
                play_use_sound(
                    &mut ctx,
                    "minecraft:item.spyglass.use",
                    SoundSource::Players,
                );
                stop_spyglass(&mut ctx);
                assert_eq!(ctx.events.take().len(), heard, "{version:?}");
            });
        }
    }

    #[test]
    fn spyglass_and_goat_horn_start_and_sound() {
        let awards = crate::award::RecordingAwards::default();
        let mut world = MemoryWorld::new();
        world.add_player(PlayerFacts::standing(ID, Vec3::new(0.5, 0.0, 0.5)));
        world.listen(plank_types::BlockPos::new(0, 0, 0), 16);
        world.context().award = Box::new(awards.clone());
        let mut state = LivingState::new_player();
        let mut ctx = Ctx {
            world,
            main: ItemStack::EMPTY,
            events: LivingEvents::default(),
            silent: false,
        };
        let logged = |awards: &crate::award::RecordingAwards| awards.log.lock().unwrap().clone();

        // The spyglass: a 1200-tick use that starts with its sound and the item use.
        let spyglass = stack("minecraft:spyglass");
        ctx.main = spyglass.clone();
        assert_eq!(
            start(&mut state, &mut ctx, Hand::Main, &spyglass),
            UseStart::Started
        );
        assert_eq!(state.use_state.remaining, SPYGLASS_USE);
        assert!(matches!(
            ctx.events.take().as_slice(),
            [LivingEvent::SourcedSound {
                source: SoundSource::Players,
                ..
            }]
        ));
        assert!(logged(&awards).contains(&"award:5:Used:minecraft:spyglass:1".to_owned()));
        // The release and the completion both stop it with the stop sound.
        release_using(&mut state, &mut ctx, &spyglass, 1199);
        assert!(matches!(
            ctx.events.take().as_slice(),
            [LivingEvent::SourcedSound {
                source: SoundSource::Players,
                ..
            }]
        ));
        finish_using(&mut ctx, &spyglass);
        assert!(matches!(
            ctx.events.take().as_slice(),
            [LivingEvent::SourcedSound { .. }]
        ));
        state.use_state.release();
        // The spyglass use's boundary vibrations: start at its start, finish at the stop.
        crate::inventory::use_state::flush_use_vibrations_ctx(&mut state, &mut ctx);
        assert_eq!(
            ctx.world
                .take_game_events()
                .iter()
                .map(|post| post.event)
                .collect::<Vec<_>>(),
            [
                GameEvent::ITEM_INTERACT_START,
                GameEvent::ITEM_INTERACT_FINISH
            ]
        );

        // The goat horn: a 140-tick use, its instrument sound at range/16, the
        // instrument_play game event, a 140-tick cooldown and the item use.
        let horn = stack("minecraft:goat_horn");
        ctx.main = horn.clone();
        assert_eq!(
            start(&mut state, &mut ctx, Hand::Main, &horn),
            UseStart::Started
        );
        assert_eq!(state.use_state.remaining, 140);
        assert_eq!(
            ctx.events.take(),
            [
                LivingEvent::SourcedSound {
                    sound: crate::interaction::consume::named_sound(
                        "minecraft:item.goat_horn.sound.0"
                    )
                    .unwrap(),
                    source: SoundSource::Records,
                    volume: 16.0,
                    pitch: 1.0,
                    exclude_self: false,
                },
                LivingEvent::ItemCooldown {
                    group: "minecraft:goat_horn".to_owned(),
                    ticks: 140,
                },
            ]
        );
        assert!(logged(&awards).contains(&"award:5:Used:minecraft:goat_horn:1".to_owned()));
        let posts = ctx.world.take_game_events();
        assert_eq!(
            posts.iter().map(|post| post.event).collect::<Vec<_>>(),
            [GameEvent::ITEM_INTERACT_START, GameEvent::INSTRUMENT_PLAY]
        );
        assert_eq!(
            posts[0].context.source,
            Some(crate::entity::EntityRef::Player(ID))
        );
    }
}
