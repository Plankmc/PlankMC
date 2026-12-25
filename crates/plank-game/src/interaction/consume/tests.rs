//! Eating and consumables (M10 design D29, D30; S15).

#![allow(
    clippy::float_cmp,
    clippy::unwrap_used,
    reason = "exact values in tests"
)]

use plank_items::components::equippable::EquipmentSlot;
use plank_items::{ComponentType, ComponentValue, ItemId, ItemStack};
use plank_types::BlockPos;

use super::*;
use crate::interaction::place_context::Hand;
use crate::inventory::use_state::{self, FLAG_USING};
use crate::living::effects::effect_id;
use crate::living::{Abilities, LivingEvents};
use crate::util::java_random::JavaRandom;
use crate::world::PlayerFacts;
use crate::world::memory::MemoryWorld;

const ID: i32 = 5;

struct Ctx<'a> {
    world: &'a mut MemoryWorld,
    main: ItemStack,
    off: ItemStack,
    empty: ItemStack,
    abilities: Abilities,
    events: LivingEvents,
    silent: bool,
    kind: &'static str,
}

impl LivingCtx for Ctx<'_> {
    fn entity_id(&self) -> i32 {
        ID
    }

    fn world(&mut self) -> &mut dyn BlockWorld {
        self.world
    }

    fn equipment(&self, slot: EquipmentSlot) -> &ItemStack {
        match slot {
            EquipmentSlot::Mainhand => &self.main,
            EquipmentSlot::Offhand => &self.off,
            _ => &self.empty,
        }
    }

    fn abilities(&self) -> Abilities {
        self.abilities
    }

    fn is_silent(&self) -> bool {
        self.silent
    }

    fn entity_type(&self) -> &'static str {
        self.kind
    }

    fn events(&mut self) -> &mut LivingEvents {
        &mut self.events
    }

    fn set_equipment(&mut self, slot: EquipmentSlot, stack: ItemStack) {
        match slot {
            EquipmentSlot::Mainhand => self.main = stack,
            EquipmentSlot::Offhand => self.off = stack,
            _ => {}
        }
    }
}

fn stack(name: &str, count: i32) -> ItemStack {
    plank_mojang::testing::install_registries().expect("official server jar");
    ItemStack::of(
        ItemId::from_name(&format!("minecraft:{name}")).unwrap(),
        count,
    )
}

fn hungry() -> LivingState {
    let mut state = LivingState::new_player();
    state.food.food_level = 10;
    state.food.saturation = 0.0;
    state
}

/// A player eating from the main hand, tick by tick.
struct Eating {
    world: MemoryWorld,
    state: LivingState,
    main: ItemStack,
    abilities: Abilities,
}

impl Eating {
    fn new(state: LivingState, main: ItemStack) -> Self {
        let mut world = MemoryWorld::new();
        world.add_player(PlayerFacts::standing(ID, Vec3::new(0.5, 0.0, 0.5)));
        Self {
            world,
            state,
            main,
            abilities: Abilities::default(),
        }
    }

    fn start(&mut self) -> ConsumeStart {
        let main = self.main.clone();
        start_consuming(
            &mut self.state,
            Hand::Main,
            &main,
            self.abilities.invulnerable,
        )
    }

    /// One living tick's item-use update: its events.
    fn tick(&mut self) -> Vec<LivingEvent> {
        let mut ctx = Ctx {
            world: &mut self.world,
            main: self.main.clone(),
            off: ItemStack::EMPTY,
            empty: ItemStack::EMPTY,
            abilities: self.abilities,
            events: LivingEvents::new(),
            silent: false,
            kind: "minecraft:player",
        };
        use_state::updating_using_item(&mut self.state, &mut ctx);
        self.main = ctx.main;
        ctx.events.take()
    }

    /// Ticks until the use ends: the update index and events of each tick.
    fn run(&mut self) -> Vec<(usize, Vec<LivingEvent>)> {
        let mut out = Vec::new();
        for k in 0..200 {
            if !self.state.use_state.is_using() {
                break;
            }
            out.push((k, self.tick()));
        }
        out
    }
}

/// The update indices with a use-tick sound (to the others only).
fn use_sounds(ticks: &[(usize, Vec<LivingEvent>)]) -> Vec<usize> {
    ticks
        .iter()
        .flat_map(|(k, events)| {
            events
                .iter()
                .filter(|e| {
                    matches!(
                        e,
                        LivingEvent::Sound {
                            exclude_self: true,
                            ..
                        }
                    )
                })
                .map(move |_| *k)
        })
        .collect()
}

/// D30, S15: the use-tick sound from the first tick past 0.21875 of the use time, then every
/// 4 ticks; one more in the completion (`onConsume`). Bread: 32 ticks, the first at update 8;
/// honey: 40 ticks, the first at update 12.
#[test]
fn eat_cadence_after_7_every_4() {
    let mut bread = Eating::new(hungry(), stack("bread", 4));
    assert_eq!(bread.start(), ConsumeStart::Started(32));
    let ticks = bread.run();
    assert_eq!(ticks.len(), 32, "completes in the 32nd update");
    assert_eq!(use_sounds(&ticks), [8, 12, 16, 20, 24, 28, 31]);
    for (_, events) in &ticks {
        for event in events {
            if let LivingEvent::Sound {
                volume,
                exclude_self: true,
                ..
            } = event
            {
                assert!(*volume == 0.5 || *volume == 1.0);
            }
        }
    }

    let mut honey = Eating::new(hungry(), stack("honey_bottle", 1));
    assert_eq!(honey.start(), ConsumeStart::Started(40));
    let ticks = honey.run();
    assert_eq!(use_sounds(&ticks)[0], 12);
    assert_eq!(*use_sounds(&ticks).last().unwrap(), 39);
}

/// D30, S15: the completion tick: entity event 9 to the eater, the last use-tick sound, the
/// consume sound through the user (volume 1; neutral in 26.3), Paper's immediate `set_health`
/// from the eating, the burp (volume 0.5, everyone); +5 food and 6 saturation; one bread
/// less; the using flag cleared.
#[test]
fn eat_completion_order() {
    use plank_data::{GameVersion, game_data};

    for version in [GameVersion::V26_3, GameVersion::V26_4] {
        game_data::with_version(version, || {
            eat_completion_order_in(version);
        });
    }
}

fn eat_completion_order_in(version: plank_data::GameVersion) {
    use plank_data::GameVersion;

    let mut bread = Eating::new(hungry(), stack("bread", 4));
    bread.start();
    let ticks = bread.run();
    let (_, last) = ticks.last().unwrap();
    let eat = named_sound("minecraft:entity.generic.eat").unwrap();
    let burp = named_sound(BURP).unwrap();
    let shape: Vec<String> = last
        .iter()
        .map(|event| match event {
            LivingEvent::OwnEntityEvent(id) => format!("event {id}"),
            LivingEvent::Sound {
                sound,
                volume,
                exclude_self,
                ..
            } => {
                let name = if *sound == eat {
                    "eat"
                } else if *sound == burp {
                    "burp"
                } else {
                    "?"
                };
                format!("{name} players {volume} others_only={exclude_self}")
            }
            LivingEvent::SourcedSound {
                sound,
                source,
                volume,
                exclude_self,
                ..
            } => format!(
                "{} {source:?} {volume} others_only={exclude_self}",
                if *sound == eat {
                    "eat"
                } else if *sound == burp {
                    "burp"
                } else {
                    "?"
                }
            ),
            LivingEvent::LevelSound {
                sound,
                source,
                volume,
                ..
            } => format!(
                "{} {source:?} {volume}",
                if *sound == eat {
                    "eat"
                } else if *sound == burp {
                    "burp"
                } else {
                    "?"
                }
            ),
            LivingEvent::HealthSync => "set_health".to_owned(),
            other => format!("{other:?}"),
        })
        .collect();
    assert_eq!(shape[0], "event 9");
    assert!(shape[1].starts_with("eat players") && shape[1].ends_with("others_only=true"));
    let (eat_expect, burp_expect) = if version == GameVersion::V26_4 {
        (
            "eat Players 1 others_only=true",
            "burp players 0.5 others_only=true",
        )
    } else {
        ("eat Neutral 1", "burp Players 0.5")
    };
    assert_eq!(
        shape[2..],
        [
            eat_expect.to_owned(),
            "set_health".to_owned(),
            burp_expect.to_owned(),
        ]
    );
    assert_eq!(
        (bread.state.food.food_level, bread.state.food.saturation),
        (15, 6.0)
    );
    assert_eq!(bread.main, stack("bread", 3));
    assert_eq!(bread.state.use_state.living_flags() & FLAG_USING, 0);
    assert!(
        bread.state.use_state.after_use.is_empty(),
        "bread: no cooldown"
    );
}

/// D30: `canEat`: below 20 food, `can_always_eat` (chorus fruit, golden apples), the
/// invulnerable ability; items without food (milk, potions) always.
#[test]
fn can_always_eat() {
    let full = LivingState::new_player();
    for (item, can) in [
        ("bread", false),
        ("chorus_fruit", true),
        ("golden_apple", true),
        ("milk_bucket", true),
        ("honey_bottle", true),
        ("cooked_beef", false),
    ] {
        assert_eq!(can_consume(&full, &stack(item, 1), false), can, "{item}");
    }
    assert!(can_consume(&full, &stack("bread", 1), true), "creative");
    assert!(can_consume(&hungry(), &stack("bread", 1), false));

    let mut refused = Eating::new(LivingState::new_player(), stack("bread", 1));
    assert_eq!(refused.start(), ConsumeStart::Refused);
    assert!(!refused.state.use_state.is_using());
    let mut stone = Eating::new(hungry(), stack("stone", 1));
    assert_eq!(stone.start(), ConsumeStart::NotConsumable);
}

/// S15: a golden apple adds 4 food and 9.6 saturation, then regeneration II (100 ticks) and
/// absorption I (2400) after Paper's immediate `set_health` (the tick's comes later).
#[test]
fn golden_apple_effects() {
    let mut apple = Eating::new(hungry(), stack("golden_apple", 1));
    apple.start();
    let ticks = apple.run();
    let (_, last) = ticks.last().unwrap();
    assert_eq!(
        (apple.state.food.food_level, apple.state.food.saturation),
        (14, 9.6)
    );
    let regeneration = apple
        .state
        .effects
        .get(effect_id("minecraft:regeneration"))
        .unwrap();
    assert_eq!((regeneration.amplifier, regeneration.duration), (1, 100));
    let absorption = apple
        .state
        .effects
        .get(effect_id("minecraft:absorption"))
        .unwrap();
    assert_eq!((absorption.amplifier, absorption.duration), (0, 2400));
    let sync = last
        .iter()
        .position(|e| *e == LivingEvent::HealthSync)
        .unwrap();
    let first_effect = last
        .iter()
        .position(|e| matches!(e, LivingEvent::EffectUpdated { .. }))
        .unwrap();
    assert!(sync < first_effect);
    assert!(apple.main.is_empty());
}

/// D30: chorus fruit leaves its teleport and the packet of its 20-tick cooldown, which runs;
/// the search lands within 8 blocks sideways on the first floor below, never in a wall.
#[test]
fn chorus_teleport_search() {
    let mut chorus = Eating::new(LivingState::new_player(), stack("chorus_fruit", 2));
    assert_eq!(chorus.start(), ConsumeStart::Started(32));
    chorus.run();
    assert_eq!(
        chorus.state.use_state.after_use,
        [
            AfterUse::Teleport {
                diameter: 16.0,
                directional_particles: true,
                silent: false,
            },
            AfterUse::Cooldown {
                group: "minecraft:chorus_fruit".to_owned(),
                ticks: 20,
            },
        ]
    );

    let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
    let mut world = MemoryWorld::new();
    for x in -10..=10 {
        for z in -10..=10 {
            world.put(BlockPos::new(x, -61, z), stone);
        }
    }
    let origin = Vec3::new(0.5, -60.0, 0.5);
    for _ in 0..20 {
        let target = teleport_randomly(&mut world, origin, origin, 0.6, 1.8, 16.0).unwrap();
        assert!((target.x - origin.x).abs() <= 8.0 && (target.z - origin.z).abs() <= 8.0);
        assert!(target.y >= -60.0 && target.y < -59.0, "{target:?}");
    }
    // Buried: no free box anywhere.
    let mut walls = MemoryWorld::new();
    for x in -10..=10 {
        for z in -10..=10 {
            for y in -64..-50 {
                walls.put(BlockPos::new(x, y, z), stone);
            }
        }
    }
    assert_eq!(
        teleport_randomly(
            &mut walls,
            Vec3::new(0.5, -60.0, 0.5),
            Vec3::new(0.5, -60.0, 0.5),
            0.6,
            1.8,
            16.0
        ),
        None
    );
}

/// R2-B2: the teleport keeps `directional_particles`, and a silent user only skips its sound
/// in 26.4 (`isSilent` is not read in 26.3).
#[test]
fn chorus_teleport_keeps_its_direction_and_silence() {
    use plank_data::{GameVersion, game_data};

    for version in [GameVersion::V26_3, GameVersion::V26_4] {
        for silent in [false, true] {
            game_data::with_version(version, || {
                let mut world = MemoryWorld::new();
                world.add_player(PlayerFacts::standing(ID, Vec3::new(0.5, 0.0, 0.5)));
                let mut ctx = Ctx {
                    world: &mut world,
                    main: ItemStack::EMPTY,
                    off: ItemStack::EMPTY,
                    empty: ItemStack::EMPTY,
                    abilities: Abilities::default(),
                    events: LivingEvents::new(),
                    silent,
                    kind: "minecraft:player",
                };
                let mut state = LivingState::new_player();
                for directional_particles in [false, true] {
                    apply_consume_effect(
                        &mut state,
                        &mut ctx,
                        &ConsumeEffect::TeleportRandomly {
                            diameter: 16.0,
                            directional_particles,
                        },
                    );
                }
                let expected_silent = version == GameVersion::V26_4 && silent;
                assert_eq!(
                    state.use_state.after_use,
                    [
                        AfterUse::Teleport {
                            diameter: 16.0,
                            directional_particles: false,
                            silent: expected_silent,
                        },
                        AfterUse::Teleport {
                            diameter: 16.0,
                            directional_particles: true,
                            silent: expected_silent,
                        },
                    ],
                    "{version:?} silent {silent}"
                );
            });
        }
    }
}

/// D30, S15: milk clears every effect (one removal each), no food sounds or `set_health`, the
/// bucket stays in the hand.
#[test]
fn milk_clears() {
    let mut state = LivingState::new_player();
    let speed = effect_id("minecraft:speed");
    let poison = effect_id("minecraft:poison");
    state.effects.add(MobEffectInstance::new(speed, 600, 1));
    state.effects.add(MobEffectInstance::new(poison, 600, 0));
    let mut milk = Eating::new(state, stack("milk_bucket", 1));
    assert_eq!(milk.start(), ConsumeStart::Started(32));
    let ticks = milk.run();
    let (_, last) = ticks.last().unwrap();
    assert!(milk.state.effects.is_empty());
    let removed = last
        .iter()
        .filter(|e| matches!(e, LivingEvent::EffectRemoved { .. }))
        .count();
    assert_eq!(removed, 2);
    assert!(!last.contains(&LivingEvent::HealthSync));
    assert!(
        !last
            .iter()
            .any(|e| matches!(e, LivingEvent::SourcedSound { .. }))
    );
    assert_eq!(milk.main, stack("bucket", 1));
}

/// D30: `use_remainder`: an emptied stack becomes its remainder (bowl), a stack of several
/// keeps the rest and hands the remainder out; honey removes poison; creative players keep
/// the item and get no remainder.
#[test]
fn bowl_and_bottle_remainders() {
    let mut stew = Eating::new(hungry(), stack("mushroom_stew", 1));
    stew.start();
    stew.run();
    assert_eq!(stew.main, stack("bowl", 1));
    assert_eq!(stew.state.food.food_level, 16);

    let mut state = hungry();
    let poison = effect_id("minecraft:poison");
    state.effects.add(MobEffectInstance::new(poison, 600, 0));
    let mut honey = Eating::new(state, stack("honey_bottle", 2));
    honey.start();
    honey.run();
    assert_eq!(honey.main, stack("honey_bottle", 1));
    assert_eq!(
        honey.state.use_state.after_use,
        [AfterUse::Give(stack("glass_bottle", 1))]
    );
    assert!(!honey.state.effects.has(poison));
    assert_eq!(
        (honey.state.food.food_level, honey.state.food.saturation),
        (16, 1.2)
    );

    let mut creative = Eating::new(hungry(), stack("mushroom_stew", 1));
    creative.abilities = Abilities {
        invulnerable: true,
        instabuild: true,
        may_fly: true,
        flying: false,
    };
    creative.start();
    creative.run();
    assert_eq!(creative.main, stack("mushroom_stew", 1));
    assert!(creative.state.use_state.after_use.is_empty());
}

/// The ominous bottle's `ominous_bottle_amplifier` listener: bad omen of the component's
/// amplifier for 120000 ticks, no particles but an icon, then the consumable's dispose sound.
#[test]
fn ominous_bottle_gives_bad_omen() {
    let mut bottle = Eating::new(hungry(), stack("ominous_bottle", 1));
    bottle.main.set(
        ComponentType::OMINOUS_BOTTLE_AMPLIFIER,
        ComponentValue::Int(3),
    );
    assert_eq!(bottle.start(), ConsumeStart::Started(32));
    let ticks = bottle.run();
    let (_, last) = ticks.last().unwrap();
    let bad = effect_id("minecraft:bad_omen");
    let effect = bottle.state.effects.active.get(&bad).expect("the bad omen");
    assert_eq!((effect.duration, effect.amplifier), (120_000, 3));
    assert!(!effect.visible && effect.show_icon, "no particles, an icon");
    assert!(
        last.iter()
            .any(|e| matches!(e, LivingEvent::EffectUpdated { .. }))
    );
    assert!(bottle.main.is_empty(), "no remainder");
}

/// D29: another item in the used hand stops the use at the next update (nothing eaten); the
/// same item with another count goes on.
#[test]
fn swap_stops_use() {
    let mut bread = Eating::new(hungry(), stack("bread", 4));
    bread.start();
    bread.tick();
    bread.main = stack("bread", 2);
    bread.tick();
    assert!(bread.state.use_state.is_using());
    bread.main = stack("apple", 4);
    bread.tick();
    assert!(!bread.state.use_state.is_using());
    assert_eq!(bread.state.food.food_level, 10);
}

/// A missing sound draws no random numbers: vanilla draws the consume volume, pitch and
/// seed only when the holder is present.
#[test]
fn a_missing_sound_draws_no_random_numbers() {
    let apple = stack("apple", 1);
    let consumable = consumable(&apple).unwrap().as_ref().clone();
    let no_sound = Consumable {
        sound: None,
        ..consumable.clone()
    };
    let with_sound = consumable;
    let food = food(&apple).unwrap().as_ref().clone();

    let mut world = MemoryWorld::new();
    world.context().entity_random = JavaRandom::new(99);
    let mut ctx = Ctx {
        world: &mut world,
        main: apple,
        off: ItemStack::EMPTY,
        empty: ItemStack::EMPTY,
        abilities: Abilities::default(),
        events: LivingEvents::new(),
        silent: false,
        kind: "minecraft:player",
    };

    // The use-tick sound: 26.4 draws nothing for an absent sound; 26.3 draws the eat
    // volume, eat pitch and drink pitch before resolving the sound.
    let apple_stack = stack("apple", 1);
    plank_data::game_data::with_version(plank_data::GameVersion::V26_4, || {
        let before = ctx.world.context().entity_random.state();
        emit_sound(&mut ctx, &no_sound, &apple_stack);
        assert_eq!(
            ctx.world.context().entity_random.state(),
            before,
            "no sound on the use tick draws nothing in 26.4"
        );
        emit_sound(&mut ctx, &with_sound, &apple_stack);
        assert_ne!(
            ctx.world.context().entity_random.state(),
            before,
            "a present sound draws in 26.4"
        );
    });
    let before = ctx.world.context().entity_random.clone();
    emit_sound(&mut ctx, &no_sound, &apple_stack);
    let mut expected = before;
    let _ = expected.next_boolean();
    let _ = triangle(&mut expected, 1.0, 0.2);
    let _ = expected.next_float();
    assert_eq!(
        ctx.world.context().entity_random.state(),
        expected.state(),
        "26.3 draws all three before resolving"
    );

    // The consume sound of eating (the burp below it is always drawn in this player Ctx).
    let mut state = hungry();
    let before = ctx.world.context().entity_random.clone();
    eat_food(&mut state, &mut ctx, &no_sound, &food);
    let mut expected = before;
    let _ = expected.next_float(); // the burp's pitch
    assert_eq!(
        ctx.world.context().entity_random.state(),
        expected.state(),
        "no sound when eating draws nothing beyond the burp"
    );
    let before = ctx.world.context().entity_random.clone();
    eat_food(&mut state, &mut ctx, &with_sound, &food);
    let mut expected = before;
    let _ = triangle(&mut expected, 1.0, 0.4);
    let _ = expected.next_float(); // the burp's pitch
    assert_eq!(
        ctx.world.context().entity_random.state(),
        expected.state(),
        "a present sound when eating draws its pitch"
    );
}

/// `FoodProperties.onConsume`: 26.3 plays the consume sound (neutral) and the burp (players)
/// through the level even for a silent user; 26.4 plays them through the user (its own
/// source, nothing when silent) while still drawing both pitches.
#[test]
fn food_sounds_go_through_the_user_in_26_4_and_a_silent_player_is_heard() {
    use plank_data::{GameVersion, game_data};

    let apple = stack("apple", 1);
    let consumable = consumable(&apple).unwrap().as_ref().clone();
    let food = food(&apple).unwrap().as_ref().clone();
    let burp = named_sound(BURP).unwrap();

    let run = |version: GameVersion, silent: bool| {
        game_data::with_version(version, || {
            let mut world = MemoryWorld::new();
            world.context().entity_random = JavaRandom::new(7);
            let mut ctx = Ctx {
                world: &mut world,
                main: apple.clone(),
                off: ItemStack::EMPTY,
                empty: ItemStack::EMPTY,
                abilities: Abilities::default(),
                events: LivingEvents::new(),
                silent,
                kind: "minecraft:player",
            };
            let mut state = hungry();
            let before = ctx.world.context().entity_random.clone();
            eat_food(&mut state, &mut ctx, &consumable, &food);
            let events = ctx.events.take();
            let mut expected = before;
            let _ = triangle(&mut expected, 1.0, 0.4);
            let _ = expected.next_float();
            assert_eq!(
                ctx.world.context().entity_random.state(),
                expected.state(),
                "both pitches are drawn in either version"
            );
            events
        })
    };
    let eat_sound = |events: &[LivingEvent]| {
        events.iter().find_map(|event| match event {
            LivingEvent::SourcedSound { sound, source, .. } => {
                Some((*sound, format!("{source:?}")))
            }
            LivingEvent::LevelSound { sound, source, .. } => Some((*sound, format!("{source:?}"))),
            _ => None,
        })
    };
    let eat = named_sound("minecraft:entity.generic.eat").unwrap();
    // 26.3: neutral through the level, burp through the level; silence changes nothing.
    for events in [
        run(GameVersion::V26_3, true),
        run(GameVersion::V26_3, false),
    ] {
        assert_eq!(eat_sound(&events), Some((eat, "Neutral".to_owned())));
        assert!(events.iter().any(|event| matches!(event,
            LivingEvent::LevelSound { sound, .. } if *sound == burp)));
    }
    // 26.4: the user's own source. `Player.playSound` does not read the silent flag, so a
    // silent player is heard like any other.
    for silent in [false, true] {
        let events = run(GameVersion::V26_4, silent);
        assert_eq!(eat_sound(&events), Some((eat, "Players".to_owned())));
        assert!(
            events.iter().any(|event| matches!(event,
                LivingEvent::Sound { sound, .. } if *sound == burp)),
            "26.4 burp, silent {silent}: {events:?}"
        );
    }
}

/// `Consumable.emitParticlesAndSounds`: the wandering trader's drink sounds override the
/// consumable's (milk and any other drink alike, both versions); 26.3 draws the eat volume,
/// eat pitch and drink pitch before choosing, 26.4 draws only the chosen branch and nothing
/// when the resolved sound is absent.
#[test]
fn consume_sound_override_and_draws_by_version() {
    use plank_data::{GameVersion, game_data};

    let milk = stack("milk_bucket", 1);
    let milk_consumable = consumable(&milk).unwrap().as_ref().clone();
    assert_eq!(milk_consumable.animation, ItemUseAnimation::Drink);
    let apple = stack("apple", 1);
    let apple_consumable = consumable(&apple).unwrap().as_ref().clone();

    let run =
        |version: GameVersion, kind: &'static str, consumable: &Consumable, item: &ItemStack| {
            game_data::with_version(version, || {
                let mut world = MemoryWorld::new();
                world.context().entity_random = JavaRandom::new(11);
                let mut ctx = Ctx {
                    world: &mut world,
                    main: item.clone(),
                    off: ItemStack::EMPTY,
                    empty: ItemStack::EMPTY,
                    abilities: Abilities::default(),
                    events: LivingEvents::new(),
                    silent: false,
                    kind,
                };
                let before = ctx.world.context().entity_random.clone();
                emit_sound(&mut ctx, consumable, item);
                let events = ctx.events.take();
                let after = ctx.world.context().entity_random.clone();
                (before, after, events)
            })
        };
    let sound_of = |events: &[LivingEvent]| {
        events.iter().find_map(|event| match event {
            LivingEvent::Sound { sound, volume, .. } => Some((*sound, *volume)),
            _ => None,
        })
    };
    let drink_milk = named_sound("minecraft:entity.wandering_trader.drink_milk").unwrap();
    let drink_potion = named_sound("minecraft:entity.wandering_trader.drink_potion").unwrap();

    for version in [GameVersion::V26_3, GameVersion::V26_4] {
        // The trader drinking milk: its own sound, the drink volume 0.5.
        let (_, _, events) = run(
            version,
            "minecraft:wandering_trader",
            &milk_consumable,
            &milk,
        );
        assert_eq!(
            sound_of(&events),
            Some((drink_milk, 0.5)),
            "{version:?} milk"
        );
        // The trader drinking anything else: the potion sound.
        let (_, _, events) = run(
            version,
            "minecraft:wandering_trader",
            &apple_consumable,
            &apple,
        );
        assert_eq!(
            sound_of(&events).map(|(sound, _)| sound),
            Some(drink_potion),
            "{version:?} other"
        );
        // A player drinking milk: the consumable's own sound.
        let (_, _, events) = run(version, "minecraft:player", &milk_consumable, &milk);
        let generic_drink = named_sound("minecraft:entity.generic.drink").unwrap();
        assert_eq!(
            sound_of(&events),
            Some((generic_drink, 0.5)),
            "{version:?} player milk"
        );
    }

    // Draws: 26.4 drink draws only the pitch; 26.3 drink draws the eat volume, the eat
    // pitch and the drink pitch.
    let (before, after, _) = run(
        GameVersion::V26_4,
        "minecraft:player",
        &milk_consumable,
        &milk,
    );
    let mut expected = before.clone();
    let _ = expected.next_float();
    assert_eq!(
        after.state(),
        expected.state(),
        "26.4 drink draws one float"
    );
    let (before, after, _) = run(
        GameVersion::V26_3,
        "minecraft:player",
        &milk_consumable,
        &milk,
    );
    let mut expected = before.clone();
    let _ = expected.next_boolean();
    let _ = triangle(&mut expected, 1.0, 0.2);
    let _ = expected.next_float();
    assert_eq!(
        after.state(),
        expected.state(),
        "26.3 drink draws all three"
    );
}

/// The eat volume is `nextBoolean() ? 0.5 : 1.0` in both versions: with a fixed seed the
/// drawn bit decides it (seed 42's first boolean is true, so the volume is 0.5, not 1.0).
#[test]
fn eat_volume_follows_next_boolean() {
    use plank_data::{GameVersion, game_data};

    let apple = stack("apple", 1);
    let apple_consumable = consumable(&apple).unwrap().as_ref().clone();
    assert_eq!(apple_consumable.animation, ItemUseAnimation::Eat);
    let volume_for = |version: GameVersion, seed: i64| {
        game_data::with_version(version, || {
            let mut world = MemoryWorld::new();
            world.context().entity_random = JavaRandom::new(seed);
            let mut ctx = Ctx {
                world: &mut world,
                main: apple.clone(),
                off: ItemStack::EMPTY,
                empty: ItemStack::EMPTY,
                abilities: Abilities::default(),
                events: LivingEvents::new(),
                silent: false,
                kind: "minecraft:player",
            };
            emit_sound(&mut ctx, &apple_consumable, &apple);
            match &ctx.events.take()[..] {
                [LivingEvent::Sound { volume, .. }] => *volume,
                other => panic!("one sound expected: {other:?}"),
            }
        })
    };
    // Small consecutive seeds all give true first (their scrambled seeds share the top bit
    // after one step), so step through the seed space.
    let false_seed = (0..10000)
        .map(|i| i * 7919)
        .find(|&seed| !JavaRandom::new(seed).next_boolean())
        .expect("a seed whose first boolean is false");
    for version in [GameVersion::V26_3, GameVersion::V26_4] {
        assert_eq!(volume_for(version, 42), 0.5, "{version:?} boolean true");
        assert_eq!(
            volume_for(version, false_seed),
            1.0,
            "{version:?} boolean false"
        );
    }
}

/// `PotionContents.applyToLivingEntity` passes the drinking player as source and owner,
/// so a drunk Harming is `indirectMagic(player, player)`: with pvp off the drinker
/// cannot harm even themselves; with pvp on the damage is theirs (killer and death
/// message included).
#[test]
fn a_drunk_harming_potion_uses_the_drinker_as_attacker() {
    use plank_items::components::potion::PotionContents;
    use plank_items::registry::Ref;

    fn drinker(pvp: bool) -> (LivingState, Ctx<'static>) {
        // The ctx borrows nothing: the world is leaked for the test's scope.
        let world: &'static mut MemoryWorld = Box::leak(Box::new(MemoryWorld::new()));
        world.add_player(PlayerFacts::standing(ID, Vec3::new(0.5, 0.0, 0.5)));
        world.context().rules.pvp = pvp;
        let ctx = Ctx {
            world,
            main: ItemStack::EMPTY,
            off: ItemStack::EMPTY,
            empty: ItemStack::EMPTY,
            abilities: Abilities::default(),
            events: LivingEvents::new(),
            silent: false,
            kind: "minecraft:player",
        };
        (LivingState::new_player(), ctx)
    }

    let contents = PotionContents {
        potion: Ref::from_name("minecraft:harming"),
        ..PotionContents::default()
    };
    let (mut state, mut ctx) = drinker(false);
    drink_potion(&mut state, &mut ctx, &contents);
    assert_eq!(
        state.health, 20.0,
        "pvp off: the drinker cannot harm themselves"
    );

    let (mut state, mut ctx) = drinker(true);
    drink_potion(&mut state, &mut ctx, &contents);
    assert_eq!(state.health, 14.0, "pvp on: 6 of instant damage");
    let (source, _) = state.last_damage.expect("the harm is remembered");
    assert_eq!(source.kind, "minecraft:indirect_magic");
    assert_eq!(source.causing, Some(EntityRef::Player(ID)));
    assert_eq!(source.direct, Some(EntityRef::Player(ID)));
}

/// Every applier copies a component effect through the copy constructor, which keeps
/// only the details: a custom effect's `hidden_effect` chain is not applied (both
/// versions).
#[test]
fn a_copied_component_effect_drops_its_hidden_chain() {
    use plank_items::components::potion::{
        EffectDetails, MobEffectInstance as ComponentEffect, PotionContents,
    };
    use plank_items::registry::Ref;

    let details =
        |duration: i32, amplifier: i32, hidden: Option<Box<EffectDetails>>| EffectDetails {
            amplifier,
            duration,
            ambient: false,
            show_particles: true,
            show_icon: true,
            hidden_effect: hidden,
        };
    let contents = PotionContents {
        custom_effects: vec![ComponentEffect {
            effect: Ref::from_name("minecraft:speed").unwrap(),
            details: details(100, 1, Some(Box::new(details(1_000, 0, None)))),
        }],
        ..PotionContents::default()
    };
    let world: &'static mut MemoryWorld = Box::leak(Box::new(MemoryWorld::new()));
    world.add_player(PlayerFacts::standing(ID, Vec3::new(0.5, 0.0, 0.5)));
    let mut ctx = Ctx {
        world,
        main: ItemStack::EMPTY,
        off: ItemStack::EMPTY,
        empty: ItemStack::EMPTY,
        abilities: Abilities::default(),
        events: LivingEvents::new(),
        silent: false,
        kind: "minecraft:player",
    };
    let mut state = LivingState::new_player();
    drink_potion(&mut state, &mut ctx, &contents);
    let speed = effect_id("minecraft:speed");
    let applied = state.effects.get(speed).expect("speed applied");
    assert_eq!((applied.duration, applied.amplifier), (100, 1));
    assert!(applied.hidden.is_none(), "the hidden chain is dropped");
}

/// A resource pack's inline consumable sound is kept with its fixed range, in both
/// versions: the direct event is not looked up by name in the registry.
#[test]
fn inline_consumable_sound_keeps_its_range() {
    use plank_data::{GameVersion, game_data};
    use plank_items::components::records::SoundEventDirect;
    use plank_items::registry::Holder;

    let apple = stack("apple", 1);
    let mut component = consumable(&apple).unwrap().as_ref().clone();
    let location = plank_types::Identifier::parse("plank:custom.eat").unwrap();
    component.sound = Some(Holder::Direct(Box::new(SoundEventDirect {
        sound_id: location.clone(),
        range: Some(4.0),
    })));
    for version in [GameVersion::V26_3, GameVersion::V26_4] {
        game_data::with_version(version, || {
            let mut world = MemoryWorld::new();
            world.context().entity_random = JavaRandom::new(11);
            let mut ctx = Ctx {
                world: &mut world,
                main: apple.clone(),
                off: ItemStack::EMPTY,
                empty: ItemStack::EMPTY,
                abilities: Abilities::default(),
                events: LivingEvents::new(),
                silent: false,
                kind: "minecraft:player",
            };
            emit_sound(&mut ctx, &component, &apple);
            let events = ctx.events.take();
            let [
                LivingEvent::DirectSound {
                    sound,
                    source,
                    volume,
                    except_self,
                    ..
                },
            ] = events.as_slice()
            else {
                panic!("{version:?}: one inline sound: {events:?}");
            };
            assert_eq!(sound.location, location);
            assert_eq!(sound.fixed_range, Some(4.0));
            assert_eq!(*source, crate::world::events::SoundSource::Players);
            assert!(*volume == 0.5 || *volume == 1.0);
            assert!(*except_self);
        });
    }
}

/// An inline food sound keeps its event's source and position under the registry rule:
/// 26.3 plays it through the level (neutral, even for a silent user), 26.4 through the user
/// (its own source; a player is heard even when silent).
#[test]
fn inline_food_sound_follows_the_registry_rule() {
    use crate::world::events::SoundSource;
    use plank_data::{GameVersion, game_data};
    use plank_items::components::records::SoundEventDirect;
    use plank_items::registry::Holder;

    let apple = stack("apple", 1);
    let mut component = consumable(&apple).unwrap().as_ref().clone();
    let location = plank_types::Identifier::parse("plank:custom.eat").unwrap();
    component.sound = Some(Holder::Direct(Box::new(SoundEventDirect {
        sound_id: location.clone(),
        range: Some(4.0),
    })));
    let food = food(&apple).unwrap().as_ref().clone();
    let run = |version: GameVersion, silent: bool| {
        game_data::with_version(version, || {
            let mut world = MemoryWorld::new();
            world.context().entity_random = JavaRandom::new(7);
            let mut ctx = Ctx {
                world: &mut world,
                main: apple.clone(),
                off: ItemStack::EMPTY,
                empty: ItemStack::EMPTY,
                abilities: Abilities::default(),
                events: LivingEvents::new(),
                silent,
                kind: "minecraft:player",
            };
            let mut state = hungry();
            eat_food(&mut state, &mut ctx, &component, &food);
            ctx.events.take()
        })
    };
    let direct = |events: &[LivingEvent]| {
        events.iter().find_map(|event| match event {
            LivingEvent::DirectSound {
                sound,
                source,
                pos,
                level_played,
                ..
            } => Some((sound.location.clone(), *source, *pos, *level_played)),
            _ => None,
        })
    };
    // 26.3: the level plays it, neutral, for a silent user too.
    assert_eq!(
        direct(&run(GameVersion::V26_3, true)),
        Some((location.clone(), SoundSource::Neutral, Vec3::ZERO, true))
    );
    // 26.4: the user plays it; a player's `playSound` does not read the silent flag.
    for silent in [true, false] {
        assert_eq!(
            direct(&run(GameVersion::V26_4, silent)),
            Some((location.clone(), SoundSource::Players, Vec3::ZERO, false)),
            "silent {silent}"
        );
    }
}

#[test]
fn a_consumable_without_use_time_is_left_to_the_caller() {
    let mut apple = stack("apple", 1);
    let timed = consumable(&apple).unwrap().as_ref().clone();
    apple.set(
        ComponentType::CONSUMABLE,
        ComponentValue::Consumable(std::sync::Arc::new(Consumable {
            consume_seconds: 0.0,
            ..timed
        })),
    );
    let mut eating = Eating::new(hungry(), apple);
    assert_eq!(eating.start(), ConsumeStart::Instant);
    assert!(!eating.state.use_state.is_using());
}
