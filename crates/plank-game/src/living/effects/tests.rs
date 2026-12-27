//! Tests of the status effects (M10 design D27, S14). The damage pipeline and the food rules
//! belong to other packages, so the hurts, heals and food changes are checked as the
//! [`TickAction`] each tick decides.

use std::sync::OnceLock;

use plank_items::ItemStack;
use plank_items::components::equippable::EquipmentSlot;
use plank_nbt::{Compound, Tag};
use plank_types::{BlockPos, Vec3};

use super::behaviour::{TickAction, names_of, should_apply_tick, tick_action};
use super::*;
use crate::attribute::Operation;
use crate::living::{Abilities, LivingEvents};
use crate::world::BlockWorld;
use crate::world::events::WorldEvent;
use crate::world::memory::MemoryWorld;

struct Ctx {
    world: MemoryWorld,
    events: LivingEvents,
    abilities: Abilities,
    kind: &'static str,
    head: Option<ItemStack>,
    body: Option<ItemStack>,
    silent: bool,
}

impl Ctx {
    fn new() -> Self {
        Self {
            world: MemoryWorld::new(),
            events: LivingEvents::new(),
            abilities: Abilities::default(),
            kind: "minecraft:player",
            head: None,
            body: None,
            silent: false,
        }
    }

    fn of(kind: &'static str) -> Self {
        Self {
            kind,
            ..Self::new()
        }
    }

    fn take(&mut self) -> Vec<LivingEvent> {
        self.events.take()
    }
}

impl LivingCtx for Ctx {
    fn entity_id(&self) -> i32 {
        1
    }

    fn entity_type(&self) -> &'static str {
        self.kind
    }

    fn is_silent(&self) -> bool {
        self.silent
    }

    fn world(&mut self) -> &mut dyn BlockWorld {
        &mut self.world
    }

    fn equipment(&self, slot: EquipmentSlot) -> &ItemStack {
        static EMPTY: OnceLock<ItemStack> = OnceLock::new();
        let worn = match slot {
            EquipmentSlot::Head => self.head.as_ref(),
            EquipmentSlot::Body => self.body.as_ref(),
            _ => None,
        };
        worn.unwrap_or_else(|| EMPTY.get_or_init(|| ItemStack::EMPTY))
    }

    fn abilities(&self) -> Abilities {
        self.abilities
    }

    fn events(&mut self) -> &mut LivingEvents {
        &mut self.events
    }
}

fn id(name: &str) -> u32 {
    effect_id(&format!("minecraft:{name}"))
}

/// The id of a particle type, looked up by name (ids are the canonical tables').
fn particle(name: &str) -> u32 {
    plank_data::registry::static_registry("minecraft:particle_type")
        .and_then(|registry| registry.id_of(name))
        .unwrap()
}

fn instance(name: &str, duration: i32, amplifier: i32) -> MobEffectInstance {
    MobEffectInstance::new(id(name), duration, amplifier)
}

fn ticks(state: &mut LivingState, ctx: &mut Ctx, n: usize) {
    for _ in 0..n {
        tick_effects(state, ctx);
    }
}

fn updated(effect: u32) -> LivingEvent {
    LivingEvent::EffectUpdated {
        effect,
        source: None,
    }
}

/// `addEffect(effect, source)`: the source rides the added/updated event (the effects
/// changed trigger reads it); the single-argument form carries none, as vanilla's does.
#[test]
fn an_added_effect_carries_its_source() {
    let mut state = LivingState::new_player();
    let mut ctx = Ctx::new();
    let source = crate::entity::EntityRef::Stored(9);
    assert!(add_effect_with_source(
        &mut state,
        &mut ctx,
        instance("regeneration", 100, 0),
        Some(source),
    ));
    assert_eq!(
        ctx.take(),
        vec![LivingEvent::EffectUpdated {
            effect: id("regeneration"),
            source: Some(source),
        }]
    );
    // An update from the same source carries it too; a plain add carries none.
    assert!(add_effect_with_source(
        &mut state,
        &mut ctx,
        instance("regeneration", 200, 0),
        Some(source),
    ));
    assert_eq!(
        ctx.take(),
        vec![LivingEvent::EffectUpdated {
            effect: id("regeneration"),
            source: Some(source),
        }]
    );
    assert!(add_effect(&mut state, &mut ctx, instance("speed", 100, 0),));
    assert_eq!(ctx.take(), vec![updated(id("speed"))]);
}

/// `MobEffect.onEffectAdded`: 26.3 plays the added sound even for a silent entity (a level
/// sound at it); 26.4 skips it for a silent entity.
#[test]
fn effect_added_sound_skips_silent_only_in_26_4() {
    use plank_data::{GameVersion, game_data};

    let run = |version: GameVersion, silent: bool| {
        game_data::with_version(version, || {
            let mut state = LivingState::new_player();
            let mut ctx = Ctx::new();
            ctx.silent = silent;
            assert!(add_effect(
                &mut state,
                &mut ctx,
                instance("bad_omen", 100, 0),
            ));
            ctx.take()
        })
    };
    let has_sound = |events: &[LivingEvent]| {
        events.iter().any(|event| {
            matches!(
                event,
                LivingEvent::LevelSound { .. } | LivingEvent::Sound { .. }
            )
        })
    };
    assert!(
        has_sound(&run(GameVersion::V26_3, true)),
        "26.3 silent keeps it"
    );
    assert!(
        !has_sound(&run(GameVersion::V26_4, true)),
        "26.4 silent skips it"
    );
    assert!(has_sound(&run(GameVersion::V26_3, false)));
    assert!(has_sound(&run(GameVersion::V26_4, false)));
}

fn removed(effect: u32) -> LivingEvent {
    LivingEvent::EffectRemoved { effect }
}

#[test]
fn update_rules_and_hidden_chain() {
    // A stronger, shorter effect takes over; the weaker one waits in the hidden chain.
    let mut strength = instance("strength", 800, 0);
    assert!(strength.update(&instance("strength", 100, 1)));
    assert_eq!((strength.amplifier, strength.duration), (1, 100));
    let hidden = strength.hidden.as_deref().unwrap();
    assert_eq!((hidden.amplifier, hidden.duration), (0, 800));
    // Weaker and shorter: refused.
    let before = strength.clone();
    assert!(!strength.update(&instance("strength", 50, 0)));
    assert_eq!(strength, before);
    // Same amplifier, longer: extended.
    assert!(strength.update(&instance("strength", 300, 1)));
    assert_eq!(strength.duration, 300);
    // Weaker and longer: joins the hidden chain (no change reported).
    assert!(!strength.update(&instance("strength", 2000, 0)));
    assert_eq!(strength.hidden.as_deref().unwrap().duration, 2000);
    // Flags follow the new instance.
    let mut flags = instance("speed", 100, 0);
    assert!(flags.update(&MobEffectInstance::with_flags(
        id("speed"),
        50,
        0,
        false,
        false
    )));
    assert!(!flags.visible && !flags.show_icon);
    assert_eq!(flags.duration, 100);

    // In the living entity: one update without blend for the takeover, then the downgrade.
    let (mut state, mut ctx) = (LivingState::new_player(), Ctx::new());
    let effect = id("strength");
    assert!(add_effect(
        &mut state,
        &mut ctx,
        instance("strength", 800, 0)
    ));
    assert!(add_effect(
        &mut state,
        &mut ctx,
        instance("strength", 100, 1)
    ));
    assert!(!add_effect(
        &mut state,
        &mut ctx,
        instance("strength", 50, 0)
    ));
    assert_eq!(ctx.take(), [updated(effect), updated(effect)]);
    let first = state.effects.take_wire(effect).unwrap();
    assert_eq!(
        (first.amplifier, first.duration, first.flags()),
        (0, 800, 0b1110)
    );
    let second = state.effects.take_wire(effect).unwrap();
    assert_eq!(
        (second.amplifier, second.duration, second.flags()),
        (1, 100, 0b0110)
    );
    assert_eq!(
        state
            .attributes
            .modifier("minecraft:attack_damage", "minecraft:effect.strength")
            .unwrap()
            .amount,
        6.0
    );
    ticks(&mut state, &mut ctx, 100);
    assert_eq!(
        ctx.take(),
        [updated(effect)],
        "a downgrade, never a removal"
    );
    let wire = state.effects.take_wire(effect).unwrap();
    assert_eq!(
        (wire.amplifier, wire.duration, wire.flags()),
        (0, 700, 0b0110)
    );
    assert_eq!(
        state
            .attributes
            .modifier("minecraft:attack_damage", "minecraft:effect.strength")
            .unwrap()
            .amount,
        3.0
    );
}

#[test]
fn paper_hidden_collapse() {
    // Two links run out together: Paper collapses both at once (vanilla leaves a
    // zero-duration amplifier 1 for a tick).
    let mut top = instance("speed", 10, 2);
    let mut middle = instance("speed", 10, 1);
    middle.hidden = Some(Box::new(instance("speed", 50, 0)));
    top.hidden = Some(Box::new(middle));
    for _ in 0..10 {
        top.tick_down();
    }
    assert!(top.downgrade_to_hidden());
    assert_eq!((top.amplifier, top.duration), (0, 40));
    assert!(top.hidden.is_none());
    // Nothing to collapse into: the effect simply ends.
    let mut alone = instance("speed", 1, 0);
    alone.tick_down();
    assert!(!alone.downgrade_to_hidden());
    assert!(!alone.has_remaining_duration());
}

#[test]
fn intervals_base_shift_amplifier() {
    let (regen, poison, wither) = (id("regeneration"), id("poison"), id("wither"));
    assert!(should_apply_tick(regen, 100, 0) && !should_apply_tick(regen, 99, 0));
    assert!(should_apply_tick(regen, 75, 1) && !should_apply_tick(regen, 74, 1));
    assert!(should_apply_tick(poison, 25, 0) && !should_apply_tick(poison, 26, 0));
    assert!(should_apply_tick(poison, 120, 1)); // 25 >> 1 = 12 (S14: poison II at 120)
    assert!(should_apply_tick(wither, 30, 2) && !should_apply_tick(wither, 35, 2));
    // `50 >> 6` is 0: every tick; the shift distance is masked to 5 bits like Java's.
    assert!((1..10).all(|d| should_apply_tick(regen, d, 6)));
    assert!(!should_apply_tick(regen, 49, 32) && should_apply_tick(regen, 50, 32));
    // Every tick: hunger and absorption; instant effects while any duration is left.
    assert!(should_apply_tick(id("hunger"), 7, 0));
    assert!(should_apply_tick(id("absorption"), 7, 0));
    assert!(should_apply_tick(id("instant_health"), 1, 0));
    assert!(!should_apply_tick(id("instant_health"), 0, 0));
    assert!(should_apply_tick(id("saturation"), 3, 0));
    // Raid omen on its last tick; no tick for the others.
    assert!(should_apply_tick(id("raid_omen"), 1, 0) && !should_apply_tick(id("raid_omen"), 2, 0));
    assert!(!should_apply_tick(id("speed"), 100, 0));
    assert!(!should_apply_tick(id("weaving"), 100, 0));
}

#[test]
fn poison_stops_at_1() {
    let mut state = LivingState::new_player();
    let poison = id("poison");
    state.health = 3.0;
    assert_eq!(
        tick_action(&state, false, poison, 1),
        TickAction::Hurt {
            kind: "minecraft:magic",
            amount: 1.0
        }
    );
    state.health = 1.0;
    assert_eq!(tick_action(&state, false, poison, 1), TickAction::Nothing);
    // The effect stays at 1 health and runs out normally.
    let mut ctx = Ctx::new();
    add_effect(&mut state, &mut ctx, instance("poison", 120, 1));
    ticks(&mut state, &mut ctx, 60);
    assert_eq!(state.effects.get(poison).unwrap().duration, 60);
    ticks(&mut state, &mut ctx, 60);
    assert!(!state.effects.has(poison));
    assert_eq!(ctx.take(), [updated(poison), removed(poison)]);
}

#[test]
fn wither_regen_cadence() {
    let applied = |effect: u32, amplifier: i32, from: i32| {
        (1..=from)
            .rev()
            .filter(|&d| should_apply_tick(effect, d, amplifier))
            .collect::<Vec<_>>()
    };
    assert_eq!(applied(id("wither"), 0, 120), [120, 80, 40]);
    assert_eq!(applied(id("regeneration"), 1, 100), [100, 75, 50, 25]);
    let mut state = LivingState::new_player();
    let regen = id("regeneration");
    assert_eq!(tick_action(&state, false, regen, 0), TickAction::Nothing);
    state.health = 19.0;
    assert_eq!(tick_action(&state, false, regen, 0), TickAction::Heal(1.0));
    assert_eq!(
        tick_action(&state, false, id("wither"), 0),
        TickAction::Hurt {
            kind: "minecraft:wither",
            amount: 1.0
        }
    );
}

#[test]
fn instant_health_damage() {
    let state = LivingState::new_player();
    let (health, damage) = (id("instant_health"), id("instant_damage"));
    assert_eq!(tick_action(&state, false, health, 0), TickAction::Heal(4.0));
    assert_eq!(tick_action(&state, false, health, 1), TickAction::Heal(8.0));
    // `4 << 29` overflows to a negative int: nothing healed.
    assert_eq!(
        tick_action(&state, false, health, 29),
        TickAction::Heal(0.0)
    );
    assert_eq!(
        tick_action(&state, false, damage, 0),
        TickAction::Hurt {
            kind: "minecraft:magic",
            amount: 6.0
        }
    );
    assert_eq!(
        tick_action(&state, false, damage, 2),
        TickAction::Hurt {
            kind: "minecraft:magic",
            amount: 24.0
        }
    );
    // `/effect give … instant_health` gives duration 1: applied and removed in the next tick
    // (S10: `update_mob_effect … dur 1`, then `remove_mob_effect`).
    let (mut state, mut ctx) = (LivingState::new_player(), Ctx::new());
    add_effect(&mut state, &mut ctx, instance("instant_health", 1, 0));
    assert_eq!(state.effects.take_wire(health).unwrap().duration, 1);
    tick_effects(&mut state, &mut ctx);
    // Healing always calls `setHealth`, which raises the change even at full health (S10:
    // Paper's lone max_health snapshot goes out then).
    assert_eq!(
        ctx.take(),
        [updated(health), LivingEvent::HealthChanged, removed(health)]
    );
    assert!(state.effects.is_empty());
}

#[test]
fn absorption_start_and_removal() {
    let (mut state, mut ctx) = (LivingState::new_player(), Ctx::new());
    let absorption = id("absorption");
    add_effect(&mut state, &mut ctx, instance("absorption", 1200, 0));
    assert_eq!(state.absorption, 4.0);
    assert_eq!(state.attributes.value("minecraft:max_absorption"), 4.0);
    // A stronger one raises both; a weaker refused one still "starts" without lowering it.
    add_effect(&mut state, &mut ctx, instance("absorption", 2400, 1));
    assert_eq!(state.absorption, 8.0);
    add_effect(&mut state, &mut ctx, instance("absorption", 100, 0));
    assert_eq!(state.absorption, 8.0);
    ticks(&mut state, &mut ctx, 5);
    assert!(state.effects.has(absorption));
    ctx.take();
    // Absorption used up: removed in the next effect tick, with the modifier.
    state.absorption = 0.0;
    tick_effects(&mut state, &mut ctx);
    assert_eq!(ctx.take(), [removed(absorption)]);
    assert!(!state.effects.has(absorption));
    assert_eq!(state.attributes.value("minecraft:max_absorption"), 0.0);
    // Removing the effect clamps what is left to the lower maximum.
    add_effect(&mut state, &mut ctx, instance("absorption", 1200, 0));
    remove_effect(&mut state, &mut ctx, absorption);
    assert_eq!(state.absorption, 0.0);
}

#[test]
fn health_boost_clamps_on_removal() {
    let (mut state, mut ctx) = (LivingState::new_player(), Ctx::new());
    let boost = id("health_boost");
    add_effect(&mut state, &mut ctx, instance("health_boost", 600, 1));
    assert_eq!(state.attributes.value("minecraft:max_health"), 28.0);
    state.health = 28.0;
    ctx.take();
    assert!(remove_effect(&mut state, &mut ctx, boost));
    assert_eq!(state.health, 20.0);
    assert_eq!(ctx.take(), [LivingEvent::HealthChanged, removed(boost)]);
    // Health under the new maximum is kept.
    add_effect(&mut state, &mut ctx, instance("health_boost", 600, 0));
    state.health = 12.0;
    remove_effect(&mut state, &mut ctx, boost);
    assert_eq!(state.health, 12.0);
}

#[test]
fn saturation_hunger_food() {
    let state = LivingState::new_player();
    assert_eq!(
        tick_action(&state, false, id("saturation"), 1),
        TickAction::Eat {
            nutrition: 2,
            saturation: 1.0
        }
    );
    assert_eq!(
        tick_action(&state, false, id("hunger"), 0),
        TickAction::Exhaust(0.005)
    );
    assert_eq!(
        tick_action(&state, false, id("hunger"), 49),
        TickAction::Exhaust(0.005 * 50.0)
    );
    // `causeFoodExhaustion` does nothing for an invulnerable (creative) player.
    assert_eq!(
        tick_action(&state, true, id("hunger"), 0),
        TickAction::Nothing
    );
    // Saturation is instantaneous: given with its duration in ticks, gone after them.
    let (mut state, mut ctx) = (LivingState::new_player(), Ctx::new());
    add_effect(&mut state, &mut ctx, instance("saturation", 1, 19));
    tick_effects(&mut state, &mut ctx);
    assert!(state.effects.is_empty());
}

#[test]
fn modifiers_from_data_scaled() {
    let (mut state, mut ctx) = (LivingState::new_player(), Ctx::new());
    add_effect(&mut state, &mut ctx, instance("speed", 600, 1));
    let speed = state
        .attributes
        .modifier("minecraft:movement_speed", "minecraft:effect.speed")
        .unwrap()
        .clone();
    assert!((speed.amount - 0.4).abs() < 1e-6);
    assert_eq!(speed.operation, Operation::AddMultipliedTotal);
    // Permanent: saved with the attributes (S14 shows the same id on the wire).
    let mut out = Compound::new();
    state.attributes.write_nbt(&mut out);
    assert!(format!("{out:?}").contains("minecraft:effect.speed"));
    add_effect(&mut state, &mut ctx, instance("strength", 600, 2));
    assert_eq!(
        state
            .attributes
            .modifier("minecraft:attack_damage", "minecraft:effect.strength")
            .unwrap()
            .amount,
        9.0
    );
    add_effect(&mut state, &mut ctx, instance("jump_boost", 600, 0));
    assert_eq!(
        state
            .attributes
            .modifier(
                "minecraft:safe_fall_distance",
                "minecraft:effect.jump_boost"
            )
            .unwrap()
            .amount,
        1.0
    );
    remove_all_effects(&mut state, &mut ctx);
    assert!(
        !state
            .attributes
            .has_modifier("minecraft:movement_speed", "minecraft:effect.speed")
    );
    // The syncable attributes changed: the tracker sends them.
    assert!(
        state
            .attributes
            .take_dirty()
            .contains(&"minecraft:movement_speed".to_owned())
    );
}

#[test]
fn refresh_every_600() {
    let (mut state, mut ctx) = (LivingState::new_player(), Ctx::new());
    let luck = id("luck");
    add_effect(&mut state, &mut ctx, instance("luck", 1200, 0));
    state.effects.take_wire(luck);
    ctx.take();
    let mut refreshed = Vec::new();
    for _ in 0..1200 {
        tick_effects(&mut state, &mut ctx);
        for event in ctx.take() {
            if event == updated(luck) {
                let wire = state.effects.take_wire(luck).unwrap();
                refreshed.push((wire.duration, wire.flags()));
            }
        }
    }
    // Resent at remaining 600 only (not at 0: the effect ended), without blend.
    assert_eq!(refreshed, [(600, 0b0110)]);
    assert!(!state.effects.has(luck));
    // An infinite effect is never refreshed.
    add_effect(&mut state, &mut ctx, instance("luck", INFINITE_DURATION, 0));
    ctx.take();
    ticks(&mut state, &mut ctx, 1300);
    assert!(ctx.take().is_empty());
    assert_eq!(state.effects.take_wire(luck).unwrap().duration, -1);
}

#[test]
fn paper_deferred_adds() {
    let (mut state, mut ctx) = (LivingState::new_player(), Ctx::new());
    let (speed, haste, luck) = (id("speed"), id("haste"), id("luck"));
    add_effect(&mut state, &mut ctx, instance("speed", 600, 0));
    ctx.take();
    // While the effects tick (a wither death saved by a totem), adds and removes wait.
    state.effects.ticking = true;
    assert!(add_effect(&mut state, &mut ctx, instance("haste", 600, 0)));
    assert!(remove_effect(&mut state, &mut ctx, speed));
    assert!(add_effect(&mut state, &mut ctx, instance("luck", 600, 0)));
    assert!(state.effects.has(speed) && !state.effects.has(haste));
    assert!(ctx.take().is_empty());
    // After the loop, in call order.
    tick_effects(&mut state, &mut ctx);
    assert_eq!(ctx.take(), [updated(haste), removed(speed), updated(luck)]);
    assert_eq!(state.effects.ordered_ids(), [haste, luck]);
    assert!(state.effects.take_wire(haste).unwrap().blend);
}

#[test]
fn flags_invisible_glowing() {
    let (mut state, mut ctx) = (LivingState::new_player(), Ctx::new());
    add_effect(&mut state, &mut ctx, instance("invisibility", 600, 0));
    assert!(
        !state.effects.data().invisible,
        "synced right before the next tracker pass"
    );
    state.effects.take_data_changes();
    assert!(state.effects.data().invisible && !state.effects.data().glowing);
    add_effect(&mut state, &mut ctx, instance("glowing", 600, 0));
    state.effects.take_data_changes();
    assert!(state.effects.data().invisible && state.effects.data().glowing);
    remove_effect(&mut state, &mut ctx, id("invisibility"));
    state.effects.take_data_changes();
    assert!(!state.effects.data().invisible && state.effects.data().glowing);
    remove_all_effects(&mut state, &mut ctx);
    state.effects.take_data_changes();
    assert!(!state.effects.data().invisible && !state.effects.data().glowing);
}

#[test]
fn particles_and_ambience_data() {
    let (mut state, mut ctx) = (LivingState::new_player(), Ctx::new());
    add_effect(&mut state, &mut ctx, instance("speed", 600, 1));
    // `hideParticles`: left out of the list (Paper, W5 living suite).
    add_effect(
        &mut state,
        &mut ctx,
        MobEffectInstance::with_flags(id("jump_boost"), 600, 0, false, false),
    );
    let changes = state.effects.take_data_changes();
    assert_eq!(
        changes.particles.unwrap(),
        [EffectParticle::Colored(0xFF33_EBFF)]
    );
    assert_eq!(changes.ambient, None, "all-ambient stays false");
    // Nothing changed: nothing to send (a tick without a change leaves the effects clean).
    tick_effects(&mut state, &mut ctx);
    assert_eq!(
        state.effects.take_data_changes(),
        EffectsDataChanges::default()
    );
    // Only ambient effects: alpha 38 and the ambience flag; weaving has its own particle.
    remove_all_effects(&mut state, &mut ctx);
    add_effect(
        &mut state,
        &mut ctx,
        MobEffectInstance::with_flags(id("haste"), 600, 0, true, true),
    );
    let changes = state.effects.take_data_changes();
    assert_eq!(
        changes.particles.unwrap(),
        [EffectParticle::Colored(0x26D9_C043)]
    );
    assert_eq!(changes.ambient, Some(true));
    add_effect(&mut state, &mut ctx, instance("weaving", 600, 0));
    let changes = state.effects.take_data_changes();
    assert_eq!(
        changes.particles.unwrap(),
        [
            EffectParticle::Colored(0x26D9_C043),
            EffectParticle::Simple(particle("minecraft:item_cobweb"))
        ]
    );
    // 26.3's literal particle id, from the 26.3 registry.
    assert_eq!(
        plank_data::registry::static_registry_for(
            plank_data::GameVersion::V26_3,
            "minecraft:particle_type"
        )
        .unwrap()
        .id_of("minecraft:item_cobweb"),
        Some(63)
    );
    assert_eq!(changes.ambient, Some(false));
    // Every effect gone: an empty list, the ambience left as it was.
    remove_all_effects(&mut state, &mut ctx);
    let changes = state.effects.take_data_changes();
    assert_eq!(changes.particles, Some(Vec::new()));
    assert_eq!(changes.ambient, None);
    // `areAllEffectsAmbient` counts only visible effects: an invisible non-ambient one
    // (bad omen) leaves the ambience true.
    add_effect(
        &mut state,
        &mut ctx,
        MobEffectInstance::with_flags(id("bad_omen"), 120_000, 0, false, false),
    );
    let changes = state.effects.take_data_changes();
    assert_eq!(changes.ambient, Some(true));
}

/// An instant effect added between two tracker passes shows its colour at the first pass and
/// an empty list at the next, after the effect tick removed it (Paper, W5 living suite).
#[test]
fn instant_effect_shows_for_one_pass() {
    let (mut state, mut ctx) = (LivingState::new_player(), Ctx::new());
    add_effect(&mut state, &mut ctx, instance("instant_health", 1, 0));
    let changes = state.effects.take_data_changes();
    assert_eq!(
        changes.particles.unwrap(),
        [EffectParticle::Colored(0xFFF8_2423)]
    );
    tick_effects(&mut state, &mut ctx);
    assert!(!state.effects.has(id("instant_health")));
    assert_eq!(
        state.effects.take_data_changes().particles,
        Some(Vec::new())
    );
}

#[test]
fn resent_on_respawn() {
    let (mut state, mut ctx) = (LivingState::new_player(), Ctx::new());
    add_effect(&mut state, &mut ctx, instance("speed", 600, 1));
    add_effect(
        &mut state,
        &mut ctx,
        MobEffectInstance::with_flags(id("haste"), INFINITE_DURATION, 0, false, false),
    );
    let wires = state.effects.resend_wires();
    assert_eq!(
        wires
            .iter()
            .map(|w| (w.effect, w.amplifier, w.duration, w.flags()))
            .collect::<Vec<_>>(),
        [(id("speed"), 1, 600, 0b0110), (id("haste"), 0, -1, 0)]
    );
    // The NBT keeps them, in order, and a reload syncs them at the first tick.
    let mut out = Compound::new();
    state.effects.write_nbt(&mut out);
    let mut loaded = LivingState::new_player();
    loaded.effects = Effects::from_nbt(&out);
    assert_eq!(loaded.effects.resend_wires(), wires);
    assert_eq!(
        loaded.effects.take_data_changes().particles.unwrap().len(),
        1,
        "haste's particles are hidden"
    );
}

#[test]
fn nbt_active_effects_form() {
    let mut strength = instance("strength", 100, 1);
    strength.hidden = Some(Box::new(instance("strength", 800, 0)));
    let mut effects = Effects::default();
    effects.add(strength);
    effects.add(MobEffectInstance::with_flags(
        id("luck"),
        40,
        200,
        true,
        false,
    ));
    let mut out = Compound::new();
    effects.write_nbt(&mut out);
    let text = format!("{out:?}");
    assert!(text.contains("hidden_effect"));
    let loaded = Effects::from_nbt(&out);
    assert_eq!(loaded.active, effects.active);
    assert_eq!(loaded.get(id("luck")).unwrap().amplifier, 200);
    let mut empty = Compound::new();
    Effects::default().write_nbt(&mut empty);
    assert!(empty.is_empty());
}

#[test]
fn weaving_cobwebs_on_death() {
    let (mut state, mut ctx) = (LivingState::new_player(), Ctx::new());
    let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
    let cobweb = plank_data::blocks::default_state("minecraft:cobweb").unwrap();
    for x in -2..=2 {
        for z in -2..=2 {
            ctx.world.put(BlockPos::new(x, -61, z), stone);
        }
    }
    let weaving = id("weaving");
    add_effect(&mut state, &mut ctx, instance("weaving", 600, 0));
    ctx.take();
    on_body_removed(
        &mut state,
        &mut ctx,
        Body {
            feet: Vec3::new(0.5, -60.0, 0.5),
            height: 0.2,
            player: true,
        },
    );
    let webs: Vec<BlockPos> = ctx
        .world
        .context_ref()
        .events
        .events()
        .iter()
        .filter_map(|event| match event {
            WorldEvent::LevelEvent {
                event: 3018, pos, ..
            } => Some(*pos),
            _ => None,
        })
        .collect();
    assert!((2..=3).contains(&webs.len()), "{webs:?}");
    for pos in &webs {
        // On the floor, around the body, a cobweb each.
        assert_eq!(pos.y, -60);
        assert!(pos.x.abs() <= 1 && pos.z.abs() <= 1);
        assert_eq!(ctx.world.state(*pos), cobweb);
    }
    assert_eq!(ctx.take(), [removed(weaving)]);
    assert!(state.effects.is_empty());
}

#[test]
fn m11_effects_inert() {
    let (mut state, mut ctx) = (LivingState::new_player(), Ctx::new());
    let names = [
        "oozing",
        "infested",
        "bad_omen",
        "raid_omen",
        "trial_omen",
        "hero_of_the_village",
        "wind_charged",
        "conduit_power",
        "dolphins_grace",
    ];
    for name in names {
        add_effect(&mut state, &mut ctx, instance(name, 100, 0));
    }
    ctx.take();
    let before = state.clone();
    ticks(&mut state, &mut ctx, 20);
    on_hurt(
        &mut state,
        &mut ctx,
        &DamageSource::of("minecraft:generic"),
        1.0,
    );
    for name in names {
        assert_eq!(state.effects.get(id(name)).unwrap().duration, 80, "{name}");
    }
    assert_eq!(state.health, before.health);
    assert_eq!(state.food, before.food);
    // Only the omen sounds of the adds and nothing since.
    assert!(ctx.take().is_empty());
    assert!(
        ctx.world.context_ref().events.events().is_empty(),
        "nothing spawned or placed"
    );
    assert_eq!(names_of::RAID_OMEN, "minecraft:raid_omen");
    // Every vanilla effect exists, as many as the registry has.
    assert_eq!(
        plank_data::effects::MOB_EFFECTS.len(),
        plank_data::registry::static_registry("minecraft:mob_effect")
            .unwrap()
            .len()
    );
    // 26.3's literal count, from the 26.3 registry.
    assert_eq!(
        plank_data::registry::static_registry_for(
            plank_data::GameVersion::V26_3,
            "minecraft:mob_effect"
        )
        .unwrap()
        .len(),
        40
    );
}

#[test]
fn dig_speed_from_haste_and_fatigue() {
    use super::behaviour::{DigSpeedFactors, dig_speed_factors};
    let mut effects = Effects::default();
    assert_eq!(dig_speed_factors(&effects), DigSpeedFactors::default());
    effects.add(instance("haste", 600, 0));
    assert_eq!(
        dig_speed_factors(&effects),
        DigSpeedFactors {
            haste: 1.2,
            fatigue: 1.0
        }
    );
    effects.add(instance("conduit_power", 600, 4));
    assert_eq!(
        dig_speed_factors(&effects),
        DigSpeedFactors {
            haste: 2.0,
            fatigue: 1.0
        }
    );
    // `Player.getDestroySpeed`: `(float) Math.pow(0.3, amplifier + 1)`, with no cap:
    // level III is 0.027, level V is 0.00243.
    effects.add(instance("mining_fatigue", 600, 2));
    assert_eq!(
        dig_speed_factors(&effects),
        DigSpeedFactors {
            haste: 2.0,
            fatigue: 0.027
        }
    );
    effects.add(instance("mining_fatigue", 600, 4));
    assert_eq!(
        dig_speed_factors(&effects),
        DigSpeedFactors {
            haste: 2.0,
            fatigue: 0.00243
        }
    );
}

#[test]
fn the_freezing_effect_freezes_every_tick_up_to_the_cap() {
    let (mut state, mut ctx) = (LivingState::new_player(), Ctx::new());
    assert!(should_apply_tick(id("freezing"), 100, 0));
    assert!(add_effect(
        &mut state,
        &mut ctx,
        instance("freezing", 100, 0)
    ));
    ticks(&mut state, &mut ctx, 3);
    assert_eq!(state.ticks_frozen, 3);
    state.ticks_frozen = crate::living::tick::TICKS_REQUIRED_TO_FREEZE;
    ticks(&mut state, &mut ctx, 1);
    assert_eq!(
        state.ticks_frozen,
        crate::living::tick::TICKS_REQUIRED_TO_FREEZE
    );
}

#[test]
fn the_freezing_effect_is_refused_for_immune_entities() {
    plank_mojang::testing::install_registries().expect("official server jar");
    plank_data::game_data::with_version(plank_data::GameVersion::V26_4, || {
        use super::behaviour;
        assert!(behaviour::immune_to_freezing("minecraft:zombie"));
        assert!(behaviour::immune_to_freezing("minecraft:frostbite"));
        assert!(!behaviour::immune_to_freezing("minecraft:cow"));
        let (mut state, mut ctx) = (LivingState::new_player(), Ctx::new());
        ctx.kind = "minecraft:zombie";
        assert!(!add_effect(
            &mut state,
            &mut ctx,
            instance("freezing", 100, 0)
        ));
        ctx.kind = "minecraft:cow";
        assert!(add_effect(
            &mut state,
            &mut ctx,
            instance("freezing", 100, 0)
        ));
    });
}

#[test]
fn freeze_immune_wearables_stop_the_freezing_effect() {
    let (mut state, mut ctx) = (LivingState::new_player(), Ctx::new());
    let leather = plank_items::ItemId::from_name("minecraft:leather_helmet").unwrap();
    ctx.head = Some(ItemStack::of(leather, 1));
    assert!(add_effect(
        &mut state,
        &mut ctx,
        instance("freezing", 100, 0)
    ));
    ticks(&mut state, &mut ctx, 2);
    assert_eq!(state.ticks_frozen, 0, "the leather helmet stops it");
    ctx.head = None;
    ticks(&mut state, &mut ctx, 2);
    assert_eq!(state.ticks_frozen, 2);
}

#[test]
fn leather_horse_armour_stops_the_freezing_effect_of_a_horse() {
    let (mut state, mut ctx) = (LivingState::new_player(), Ctx::of("minecraft:horse"));
    let leather = plank_items::ItemId::from_name("minecraft:leather_horse_armor").unwrap();
    ctx.body = Some(ItemStack::of(leather, 1));
    assert!(add_effect(
        &mut state,
        &mut ctx,
        instance("freezing", 100, 0)
    ));
    ticks(&mut state, &mut ctx, 2);
    assert_eq!(state.ticks_frozen, 0, "the armour stops it");
    ctx.body = None;
    ticks(&mut state, &mut ctx, 2);
    assert_eq!(state.ticks_frozen, 2);
}

fn takes(kind: &'static str, effect: &str) -> bool {
    let (mut state, mut ctx) = (LivingState::new_player(), Ctx::of(kind));
    add_effect(&mut state, &mut ctx, instance(effect, 600, 0)) && state.effects.has(id(effect))
}

#[test]
fn immunities_by_tag_and_class_in_every_add_path() {
    // `ignores_poison_and_regen` (the undead): poison and regeneration only.
    for kind in [
        "minecraft:zombie",
        "minecraft:skeleton",
        "minecraft:phantom",
    ] {
        assert!(
            !takes(kind, "poison") && !takes(kind, "regeneration"),
            "{kind}"
        );
        assert!(takes(kind, "infested") && takes(kind, "oozing") && takes(kind, "speed"));
    }
    // `immune_to_infested` (the silverfish) and `immune_to_oozing` (the slime): one effect.
    assert!(!takes("minecraft:silverfish", "infested"));
    assert!(takes("minecraft:silverfish", "poison") && takes("minecraft:silverfish", "oozing"));
    assert!(!takes("minecraft:slime", "oozing"));
    assert!(takes("minecraft:slime", "poison") && takes("minecraft:slime", "infested"));
    // Class rules (Paper's options keep their defaults, true).
    for kind in ["minecraft:spider", "minecraft:cave_spider"] {
        assert!(!takes(kind, "poison") && takes(kind, "wither") && takes(kind, "regeneration"));
    }
    assert!(!takes("minecraft:wither_skeleton", "wither"));
    assert!(!takes("minecraft:wither_skeleton", "poison"), "undead");
    assert!(!takes("minecraft:parched", "weakness") && takes("minecraft:parched", "speed"));
    for kind in ["minecraft:nautilus", "minecraft:zombie_nautilus"] {
        assert!(!takes(kind, "poison") && takes(kind, "wither"), "{kind}");
    }
    // The wither takes nothing through `addEffect`, but only wither is refused by
    // `canBeAffected`.
    for effect in ["speed", "poison", "wither"] {
        assert!(!takes("minecraft:wither", effect), "{effect}");
    }
    assert!(!can_be_affected("minecraft:wither", id("wither")));
    assert!(can_be_affected("minecraft:wither", id("speed")));
    // The ender dragon's `addEffect` returns false for everything (Paper lets only a
    // plugin through), while `canBeAffected` still accepts: instant health and damage
    // reach it through `applyInstantaneousEffect`, not through an add.
    for effect in ["speed", "poison", "weakness", "wither"] {
        assert!(!takes("minecraft:ender_dragon", effect), "{effect}");
    }
    assert!(can_be_affected("minecraft:ender_dragon", id("speed")));
    // A mob that takes them, and the player.
    for kind in ["minecraft:cow", "minecraft:player"] {
        for effect in ["poison", "regeneration", "infested", "oozing", "wither"] {
            assert!(takes(kind, effect), "{kind} {effect}");
        }
    }
}

#[test]
fn a_refused_add_while_effects_tick_is_decided_when_it_is_replayed() {
    let (mut state, mut ctx) = (LivingState::new_player(), Ctx::of("minecraft:zombie"));
    state.effects.ticking = true;
    // Paper answers true now and refuses at the replay.
    assert!(add_effect(&mut state, &mut ctx, instance("poison", 600, 0)));
    assert!(add_effect(&mut state, &mut ctx, instance("speed", 600, 0)));
    tick_effects(&mut state, &mut ctx);
    assert!(!state.effects.has(id("poison")) && state.effects.has(id("speed")));
}

#[test]
fn effects_read_from_a_save_are_not_filtered() {
    // The source puts `active_effects` straight into the map: a zombie keeps poison.
    let mut nbt = Compound::new();
    let mut source = Effects::default();
    source.add(instance("poison", 600, 0));
    source.write_nbt(&mut nbt);
    let loaded = Effects::from_nbt(&nbt);
    assert!(loaded.has(id("poison")));
    // And the same instance is refused when it is added now.
    assert!(!takes("minecraft:zombie", "poison"));
}

#[test]
fn an_effect_only_the_other_version_has_is_dropped_from_a_save() {
    // 26.4 added freezing; a 26.3 server's registry codec has no entry for it.
    let freezing = id("freezing");
    let mut nbt = Compound::new();
    nbt.insert(
        KEY,
        Tag::List(vec![Tag::Compound(
            Compound::new()
                .with("id", "minecraft:freezing")
                .with("duration", Tag::Int(100))
                .with("amplifier", Tag::Byte(0)),
        )]),
    );
    plank_data::game_data::with_version(plank_data::GameVersion::V26_3, || {
        assert!(!Effects::from_nbt(&nbt).has(freezing));
    });
    plank_data::game_data::with_version(plank_data::GameVersion::V26_4, || {
        assert!(Effects::from_nbt(&nbt).has(freezing));
    });
}
