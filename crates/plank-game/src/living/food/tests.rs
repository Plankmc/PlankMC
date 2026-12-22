//! Food and exhaustion (M10 design D28; S10).

#![allow(
    clippy::float_cmp,
    clippy::unwrap_used,
    reason = "exact values in tests"
)]

use plank_items::ItemStack;
use plank_items::components::equippable::EquipmentSlot;
use plank_types::Vec3;

use super::*;
use crate::living::tick::{self, HealthSync, PlayerBody, TickInput, TickStep};
use crate::living::{Abilities, LivingEvents};
use crate::world::memory::MemoryWorld;
use crate::world::{BlockWorld, Environment, PlayerFacts};

const ID: i32 = 3;

struct Ctx<'a> {
    world: &'a mut MemoryWorld,
    abilities: Abilities,
    events: LivingEvents,
    empty: ItemStack,
}

impl LivingCtx for Ctx<'_> {
    fn entity_id(&self) -> i32 {
        ID
    }

    fn world(&mut self) -> &mut dyn BlockWorld {
        self.world
    }

    fn equipment(&self, _slot: EquipmentSlot) -> &ItemStack {
        &self.empty
    }

    fn abilities(&self) -> Abilities {
        self.abilities
    }

    fn events(&mut self) -> &mut LivingEvents {
        &mut self.events
    }
}

fn world(difficulty: i32) -> MemoryWorld {
    let mut world = MemoryWorld::new();
    world.set_environment(Environment {
        difficulty,
        ..Environment::default()
    });
    world.add_player(PlayerFacts::standing(ID, Vec3::new(0.5, 0.0, 0.5)));
    world
}

/// One `FoodData.tick`: the starvation hurt and the events.
fn food_tick(
    world: &mut MemoryWorld,
    state: &mut LivingState,
    abilities: Abilities,
) -> (Option<TickHurt>, Vec<LivingEvent>) {
    let mut ctx = Ctx {
        world,
        abilities,
        events: LivingEvents::new(),
        empty: ItemStack::EMPTY,
    };
    let hurt = tick(state, &mut ctx);
    (hurt, ctx.events.take())
}

fn syncs(events: &[LivingEvent]) -> usize {
    events
        .iter()
        .filter(|e| **e == LivingEvent::HealthSync)
        .count()
}

/// D28: at most one 4.0 chunk per tick, saturation first, then food (not on peaceful);
/// exhaustion caps at 40.
#[test]
fn exhaustion_chunks_one_per_tick() {
    let mut world = world(2);
    let mut state = LivingState::new_player();
    state.food.saturation = 1.0;
    state.food.exhaustion = 12.5;
    let mut seen = Vec::new();
    for _ in 0..4 {
        food_tick(&mut world, &mut state, Abilities::default());
        seen.push((
            state.food.exhaustion,
            state.food.saturation,
            state.food.food_level,
        ));
    }
    assert_eq!(
        seen,
        [
            (8.5, 0.0, 20),
            (4.5, 0.0, 19),
            (0.5, 0.0, 18),
            (0.5, 0.0, 18)
        ]
    );
    // Exactly 4.0 is not over the drop.
    state.food.exhaustion = 4.0;
    food_tick(&mut world, &mut state, Abilities::default());
    assert_eq!((state.food.exhaustion, state.food.food_level), (4.0, 18));

    state.food.add_exhaustion(100.0);
    assert_eq!(state.food.exhaustion, MAX_EXHAUSTION);

    // Peaceful: the chunk is paid, the food stays.
    let mut peaceful = self::world(0);
    let mut state = LivingState::new_player();
    state.food.saturation = 0.0;
    state.food.exhaustion = 5.0;
    food_tick(&mut peaceful, &mut state, Abilities::default());
    assert_eq!((state.food.exhaustion, state.food.food_level), (1.0, 20));
}

/// D28: fast regeneration every 10 ticks at food 20 with saturation (−min(sat, 6) paid as
/// exhaustion), slow every 80 at ≥ 18, starvation every 80 at 0 by difficulty; without
/// `natural_health_regeneration` nothing heals.
#[test]
fn fast_slow_regen_starvation_by_difficulty() {
    let mut world = world(2);
    let mut state = LivingState::new_player();
    state.health = 10.0;
    for _ in 0..9 {
        food_tick(&mut world, &mut state, Abilities::default());
    }
    assert_eq!(state.health, 10.0);
    food_tick(&mut world, &mut state, Abilities::default());
    assert_eq!(state.health, 10.0 + 5.0 / 6.0);
    assert_eq!((state.food.exhaustion, state.food.tick_timer), (5.0, 0));

    // Slow: food 18, no saturation: +1 at the 80th tick, 6.0 exhaustion.
    let mut state = LivingState::new_player();
    state.health = 10.0;
    state.food.food_level = 18;
    state.food.saturation = 0.0;
    for _ in 0..79 {
        food_tick(&mut world, &mut state, Abilities::default());
    }
    assert_eq!(state.health, 10.0);
    food_tick(&mut world, &mut state, Abilities::default());
    assert_eq!((state.health, state.food.exhaustion), (11.0, 6.0));

    // Food 17: no regeneration, the timer resets.
    state.food.food_level = 17;
    state.food.exhaustion = 0.0;
    state.food.tick_timer = 50;
    food_tick(&mut world, &mut state, Abilities::default());
    assert_eq!((state.health, state.food.tick_timer), (11.0, 0));

    // The rule off: no regeneration.
    world.context().rules.natural_health_regeneration = false;
    let mut state = LivingState::new_player();
    state.health = 10.0;
    for _ in 0..20 {
        food_tick(&mut world, &mut state, Abilities::default());
    }
    assert_eq!(state.health, 10.0);

    // Starvation every 80 ticks at food 0: easy above 10, normal above 1, hard always.
    let starved = |difficulty: i32, health: f32| {
        let mut world = self::world(difficulty);
        let mut state = LivingState::new_player();
        state.health = health;
        state.food.food_level = 0;
        state.food.saturation = 0.0;
        let mut hurts = Vec::new();
        for tick in 1..=160 {
            if let (Some(hurt), _) = food_tick(&mut world, &mut state, Abilities::default()) {
                hurts.push((tick, hurt.kind));
            }
        }
        hurts
    };
    let starve = || STARVE.to_owned();
    assert_eq!(starved(1, 10.0), []);
    // Easy stops at 10 health.
    assert_eq!(starved(1, 11.0), [(80, starve())]);
    assert_eq!(starved(2, 2.0), [(80, starve())]);
    assert_eq!(starved(2, 1.0), []);
    // Hard goes on below 2 health.
    assert_eq!(starved(3, 2.0), [(80, starve()), (160, starve())]);
}

/// D33: peaceful regeneration (heal, saturation +1, food +1) runs in `aiStep`, before
/// `FoodData.tick`, which then sees the raised food.
#[test]
fn peaceful_regen_before_food_tick() {
    let mut world = world(0);
    let mut state = LivingState::new_player();
    state.health = 15.0;
    state.food.food_level = 17;
    state.food.saturation = 0.0;
    let mut body = PlayerBody::new_player();
    body.tick_count = 19;
    tick::common_tick_body(&mut body);
    let mut ctx = Ctx {
        world: &mut world,
        abilities: Abilities::default(),
        events: LivingEvents::new(),
        empty: ItemStack::EMPTY,
    };
    let input = TickInput::standing(Vec3::new(0.5, 0.0, 0.5));
    let report = tick::player_tick(&mut state, &mut body, &mut ctx, &input);
    let position = |step| report.steps.iter().position(|s| *s == step).unwrap();
    assert!(position(TickStep::PeacefulRegeneration) < position(TickStep::Food));
    assert_eq!(state.health, 16.0);
    assert_eq!((state.food.food_level, state.food.saturation), (18, 1.0));
    // Food 18 and hurt after the peaceful step: the slow timer counted this tick.
    assert_eq!(state.food.tick_timer, 1);
}

/// Paper: regeneration exhaustion goes through `causeFoodExhaustion`, so a creative
/// (invulnerable) player heals without paying.
#[test]
fn paper_regen_exhaustion_not_creative() {
    let mut world = world(2);
    let creative = Abilities {
        invulnerable: true,
        instabuild: true,
        may_fly: true,
        flying: false,
    };
    let mut state = LivingState::new_player();
    state.health = 10.0;
    for _ in 0..10 {
        food_tick(&mut world, &mut state, creative);
    }
    assert_eq!(state.health, 10.0 + 5.0 / 6.0);
    assert_eq!(state.food.exhaustion, 0.0);

    cause_food_exhaustion(&mut state, true, 3.0);
    assert_eq!(state.food.exhaustion, 0.0);
    cause_food_exhaustion(&mut state, false, 3.0);
    assert_eq!(state.food.exhaustion, 3.0);
}

/// S10: a food decrement sends `set_health` at once (the tick's check adds an identical
/// second one); at food 0 the hook still fires once with nothing changed; a saturation
/// decrease alone sends nothing; every eat fires the hook.
#[test]
fn paper_food_decrement_set_health() {
    let mut world = world(2);
    let mut state = LivingState::new_player();
    let mut sync = HealthSync::new();
    sync.check(&state);
    state.food.saturation = 2.0;
    state.food.exhaustion = 4.5;
    let (_, events) = food_tick(&mut world, &mut state, Abilities::default());
    assert_eq!(syncs(&events), 0);
    assert_eq!(
        sync.check(&state),
        None,
        "saturation 2 → 1 alone is not sent"
    );
    state.food.exhaustion = 4.5;
    food_tick(&mut world, &mut state, Abilities::default());
    assert_eq!(
        sync.check(&state),
        Some((20.0, 20, 0.0)),
        "saturation reaching 0 is"
    );

    state.food.exhaustion = 4.5;
    let (_, events) = food_tick(&mut world, &mut state, Abilities::default());
    assert_eq!(syncs(&events), 1);
    assert_eq!(
        sync.check(&state),
        Some((20.0, 19, 0.0)),
        "the tick's second send"
    );

    state.food.food_level = 0;
    sync.check(&state);
    state.food.exhaustion = 4.5;
    let (_, events) = food_tick(&mut world, &mut state, Abilities::default());
    assert_eq!(syncs(&events), 1);
    assert_eq!(state.food.food_level, 0);
    assert_eq!(sync.check(&state), None);

    state.food.eat(5, 0.6);
    assert_eq!((state.food.food_level, state.food.saturation), (5, 5.0));
    state.food.eat(20, 0.6);
    assert_eq!((state.food.food_level, state.food.saturation), (20, 20.0));
    assert_eq!(state.food.take_syncs(), 2);
    assert_eq!(state.food.take_syncs(), 0);
}

/// The exhaustion chunk is paid before the regeneration checks read saturation and food:
/// spending it can shrink the fast heal, and draining the last saturation hands the tick to
/// the slow timer instead of healing.
#[test]
fn exhaustion_chunk_before_regeneration() {
    let mut world = world(2);
    let mut state = LivingState::new_player();
    state.health = 10.0;
    state.food.saturation = 2.0;
    state.food.exhaustion = 5.0;
    state.food.tick_timer = FAST_REGEN_TICKS - 1;
    food_tick(&mut world, &mut state, Abilities::default());
    // Chunk first: saturation 2 -> 1, so the fast heal spends 1 (heals 1/6), exhaustion 1 + 1.
    assert_eq!(state.health, 10.0 + 1.0 / 6.0);
    assert_eq!(
        (
            state.food.saturation,
            state.food.exhaustion,
            state.food.tick_timer
        ),
        (1.0, 2.0, 0)
    );

    let mut state = LivingState::new_player();
    state.health = 10.0;
    state.food.saturation = 0.5;
    state.food.exhaustion = 5.0;
    state.food.tick_timer = FAST_REGEN_TICKS - 1;
    food_tick(&mut world, &mut state, Abilities::default());
    // Chunk first: saturation drains to 0, no fast heal; the slow timer counts instead.
    assert_eq!(state.health, 10.0);
    assert_eq!(
        (
            state.food.saturation,
            state.food.exhaustion,
            state.food.tick_timer
        ),
        (0.0, 1.0, FAST_REGEN_TICKS)
    );
}

/// D28: the four keys with vanilla's types and defaults.
#[test]
fn food_keys_round_trip() {
    let mut nbt = Compound::new();
    nbt.insert("foodLevel", Tag::Int(13));
    nbt.insert("foodTickTimer", Tag::Int(7));
    nbt.insert("foodSaturationLevel", Tag::Float(2.5));
    nbt.insert("foodExhaustionLevel", Tag::Float(1.25));
    let food = FoodData::from_nbt(&nbt);
    assert_eq!(
        (
            food.food_level,
            food.tick_timer,
            food.saturation,
            food.exhaustion
        ),
        (13, 7, 2.5, 1.25)
    );
    let mut out = Compound::new();
    food.write_nbt(&mut out);
    for key in KEYS {
        assert_eq!(out.get(key), nbt.get(key), "{key}");
    }
    assert_eq!(FoodData::from_nbt(&Compound::new()), FoodData::default());
}
