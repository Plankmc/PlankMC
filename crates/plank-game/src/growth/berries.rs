//! Sweet berry bushes (design D11; package CR, GR §1.3): growth by random tick, and the
//! harvest by use.
//!
//! * **Growth** (`SweetBerryBushBlock.randomTick`): below age 3, Spigot's 1/5 roll
//!   (`nextFloat() < modifier / (100 · 5)` in `float`, the modifier at 100,
//!   [`GROWTH_MODIFIER`](super::crops::GROWTH_MODIFIER)) from the random-tick random, then
//!   raw light (no darkening) of at least 9 at the block **above**: age + 1 with flags 2.
//! * **Harvest** (`useWithoutItem`, any game mode but spectator, main hand): at age 2 or 3
//!   the bush drops its harvest table (`harvest/sweet_berry_bush`: one berry at age 3, then
//!   one or two), each stack popped at the bush ([`pop_resource`]), plays
//!   `block.sweet_berry_bush.pick_berries` (block source, volume 1, pitch 0.8 + 0.4 ·
//!   `nextFloat()` from the level random) and is set to age 1 with flags 2; the click
//!   succeeds. At age 0 or 1 the click is not the bush's.
//! * Bone meal on a bush below age 3 (`useItemOn`) passes the click to the item
//!   ([`use_item_on`]), so the bush grows instead of being harvested.
//!
//! The one-or-two comes from the table's random sequence
//! `minecraft:harvest/sweet_berry_bush` of the level. Item entities spawn only while the
//! `block_drops` game rule is on (the positions are drawn either way).

use plank_items::ItemStack;
use plank_types::BlockPos;

use super::crops::{GROWTH_LIGHT, float_chance};
use crate::blocks::families::state::{get_int, with_int};
use crate::blocks::sign::sound_id;
use crate::interaction::place_context::Hit;
use crate::interaction::use_on::{InteractionResult, SwingSource, UseContext, UseOutcome};
use crate::loot::pop_resource;
use crate::world::events::{SoundSource, WorldEvent};
use crate::world::flags::UpdateFlags;
use crate::world::light::raw_brightness;
use crate::world::random::SimpleRandom;
use crate::world::{BlockWorld, Direction, relative};

/// The maximum age of a sweet berry bush.
pub const MAX_AGE: i32 = 3;
/// A harvested bush goes back to this age.
pub const HARVESTED_AGE: i32 = 1;
/// A bush grows on one random tick in this many.
const GROWTH_ODDS: f32 = 5.0;
/// The harvest table, which is also the id of its random sequence.
pub const HARVEST_SEQUENCE: &str = "minecraft:harvest/sweet_berry_bush";
/// The harvest's sound.
const PICK_SOUND: &str = "minecraft:block.sweet_berry_bush.pick_berries";

fn age(state: u16) -> i32 {
    get_int(state, "age").unwrap_or(0)
}

/// The random tick of a sweet berry bush; see the module documentation.
pub fn random_tick(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    random: &mut SimpleRandom,
) {
    let stage = age(state);
    // A ripe bush draws nothing; the light is read only after a winning roll.
    if stage >= MAX_AGE {
        return;
    }
    if random.next_float() >= float_chance(GROWTH_ODDS) {
        return;
    }
    let above = relative(pos, Direction::Up);
    if raw_brightness(world.as_dyn(), above, 0) < GROWTH_LIGHT {
        return;
    }
    let grown = with_int(state, "age", stage + 1);
    world.set_block_default(pos, grown, UpdateFlags::CLIENTS);
    // `gameEvent(BLOCK_CHANGE, pos, Context.of(newState))`.
    post_block_event(world, pos, grown, None);
}

/// `SweetBerryBushBlock.useItemOn`: bone meal on a bush below age 3 passes the click on to
/// the item; `None` (vanilla's empty-hand interaction) otherwise.
pub fn use_item_on(stack: &ItemStack, state: u16) -> Option<UseOutcome> {
    (age(state) < MAX_AGE && !stack.is_empty() && stack.item().name() == "minecraft:bone_meal")
        .then(|| UseOutcome::of(InteractionResult::Pass))
}

/// `SweetBerryBushBlock.useWithoutItem`: the harvest; `None` when the click is not the
/// bush's (age 0 or 1).
pub fn use_without_item(
    world: &mut dyn BlockWorld,
    context: &mut UseContext<'_, '_>,
    state: u16,
    hit: Hit,
) -> Option<UseOutcome> {
    let age = age(state);
    if age <= HARVESTED_AGE {
        return None;
    }
    let pos = hit.pos;
    let block_drops = world.context_ref().rules.block_drops;
    let drops =
        crate::loot::interact::roll_block_interact(world, HARVEST_SEQUENCE, pos, state, None);
    for stack in drops {
        if let Some(item) = pop_resource(context.random, pos, stack, block_drops) {
            world.context().events.push(item);
        }
    }
    let pitch = 0.8_f32 + context.random.next_float() * 0.4_f32;
    if let Some(sound) = sound_id(PICK_SOUND) {
        world.context().events.push(WorldEvent::Sound {
            sound,
            source: SoundSource::Blocks,
            pos: [
                f64::from(pos.x) + 0.5,
                f64::from(pos.y) + 0.5,
                f64::from(pos.z) + 0.5,
            ],
            volume: 1.0,
            pitch,
            except: None,
        });
    }
    let picked = with_int(state, "age", HARVESTED_AGE);
    world.set_block_default(pos, picked, UpdateFlags::CLIENTS);
    // `gameEvent(BLOCK_CHANGE, pos, Context.of(player, newState))`.
    post_block_event(
        world,
        pos,
        picked,
        Some(crate::entity::EntityRef::Player(context.placer.entity_id)),
    );
    Some(UseOutcome::of(InteractionResult::Success(
        SwingSource::Client,
    )))
}

/// `level.gameEvent(BLOCK_CHANGE, pos, Context.of(source, state))` at the block's centre.
fn post_block_event(
    world: &mut dyn BlockWorld,
    pos: BlockPos,
    state: u16,
    source: Option<crate::entity::EntityRef>,
) {
    use crate::world::game_event::{GameEvent, GameEventContext, block_center, post_game_event};
    let context = source.map_or_else(
        || GameEventContext::of_state(state),
        |entity| GameEventContext::of_entity_and_state(entity, state),
    );
    post_game_event(world, GameEvent::BLOCK_CHANGE, block_center(pos), &context);
}

/// `isValidBonemealTarget` (M9b design D34; package BM): a bush below age 3 (bone meal
/// always succeeds on it).
pub fn is_valid_bonemeal_target(state: u16) -> bool {
    age(state) < MAX_AGE
}

/// `performBonemeal`: age + 1 (at most 3) with flags 2, no draw.
pub fn perform_bonemeal(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
    let grown = (age(state) + 1).min(MAX_AGE);
    world.set_block_default(pos, with_int(state, "age", grown), UpdateFlags::CLIENTS);
}

#[cfg(test)]
mod tests {
    use plank_data::blocks::default_state;
    use plank_items::ItemId;
    use plank_types::{GameMode, Vec3};

    use super::*;
    use crate::blocks::sign::SignEditors;
    use crate::interaction::place_context::{Hand, Placer};
    use crate::interaction::use_on::{ContainerUse, use_item_on as use_on_block};
    use crate::loot::random::{LegacyRandom, RandomSequences, RandomSource, sequence};
    use crate::world::memory::MemoryWorld;

    fn s(name: &str) -> u16 {
        default_state(&format!("minecraft:{name}")).unwrap()
    }

    const fn p(x: i32, y: i32, z: i32) -> BlockPos {
        BlockPos::new(x, y, z)
    }

    /// The bush's position.
    const B: BlockPos = p(8, 64, 8);

    /// The stacks of the harvest table for a bush of `age` (2 or 3), written out as the
    /// oracle of the roll: one berry at age 3, then `nextInt(2) + 1` from `random`.
    fn harvest_drops(age: i32, random: &mut dyn RandomSource) -> Vec<ItemStack> {
        let berries = ItemId::from_name("minecraft:sweet_berries").unwrap();
        let mut stacks = Vec::with_capacity(2);
        if age == MAX_AGE {
            stacks.push(ItemStack::of(berries, 1));
        }
        stacks.push(ItemStack::of(berries, random.next_int_in_range(1, 2)));
        stacks
    }

    fn bush(age: i32) -> u16 {
        with_int(s("sweet_berry_bush"), "age", age)
    }

    fn player(mode: GameMode) -> Placer {
        Placer {
            entity_id: 7,
            uuid: 0xAB,
            mode,
            yaw: 0.0,
            pitch: 60.0,
            eyes: Vec3::new(8.5, 65.62, 6.5),
            feet: Vec3::new(8.5, 64.0, 6.5),
            secondary_use: false,
            op_level: 0,
        }
    }

    /// A click on the bush with `stack` in the main hand (the whole use dispatch), with the
    /// use's level random seeded with `seed`; the outcome and the events it pushed.
    fn click(
        world: &mut MemoryWorld,
        mode: GameMode,
        stack: &mut ItemStack,
        seed: i64,
    ) -> (UseOutcome, Vec<WorldEvent>) {
        let who = player(mode);
        let mut signs = SignEditors::new();
        let mut random = LegacyRandom::new(seed);
        let mut no_containers = |_: &mut dyn BlockWorld, _: &Placer, _: BlockPos, _: u16| None;
        let containers: &mut ContainerUse<'_> = &mut no_containers;
        let mut context = UseContext {
            luck: 0.0,
            fall_flying: false,
            placer: &who,
            signs: &mut signs,
            random: &mut random,
            containers,
            hotbar: None,
        };
        let hit = Hit {
            pos: B,
            face: Direction::North,
            location: Vec3::new(8.5, 64.5, 8.0),
            inside: false,
        };
        let outcome = use_on_block(
            world,
            &mut context,
            Hand::Main,
            stack,
            &ItemStack::EMPTY,
            hit,
        );
        let events = world.context().events.drain().collect();
        (outcome, events)
    }

    /// Below age 3, the 1/5 float roll from the random-tick random, then raw light of at
    /// least 9 above the bush (no darkening): age + 1 with flags 2.
    #[test]
    fn berry_growth() {
        let mut world = MemoryWorld::new();
        world.put(relative(B, Direction::Down), s("grass_block"));
        world.context().environment.sky_darken = 11;
        let mut random = SimpleRandom::new(5);
        for tick in 0..200 {
            world.put(B, bush(0));
            let mut replay = random.clone();
            random_tick(&mut world, bush(0), B, &mut random);
            let grows = replay.next_float() < 0.2_f32;
            assert_eq!(world.state(B) == bush(1), grows, "tick {tick}");
            assert_eq!(random, replay, "tick {tick}");
        }
        // The rate, from age 2.
        let n = 100_000;
        let mut random = SimpleRandom::new(1);
        let mut count = 0_u32;
        for _ in 0..n {
            world.put(B, bush(2));
            random_tick(&mut world, bush(2), B, &mut random);
            if world.state(B) == bush(3) {
                count += 1;
            }
        }
        let sigma = (f64::from(n) * 0.2 * 0.8).sqrt();
        assert!((f64::from(count) - f64::from(n) * 0.2).abs() <= 5.0 * sigma);
        // The light read is above the bush: 8 there stops it (the roll is still drawn), the
        // bush's own light does not matter; a mature bush does not draw.
        world.set_sky_light(relative(B, Direction::Up), 8);
        world.set_sky_light(B, 15);
        let mut random = SimpleRandom::new(2);
        for _ in 0..500 {
            world.put(B, bush(0));
            random_tick(&mut world, bush(0), B, &mut random);
            assert_eq!(world.state(B), bush(0));
        }
        world.set_sky_light(relative(B, Direction::Up), 9);
        world.set_sky_light(B, 0);
        world.put(B, bush(0));
        let mut random = SimpleRandom::new(3);
        while world.state(B) == bush(0) {
            random_tick(&mut world, bush(0), B, &mut random);
        }
        assert_eq!(world.state(B), bush(1));
        let mut random = SimpleRandom::new(4);
        let before = random.clone();
        world.put(B, bush(3));
        random_tick(&mut world, bush(3), B, &mut random);
        assert_eq!(random, before);
    }

    /// `SweetBerryBushBlock.randomTick` posts `BLOCK_CHANGE` with the new state after growing,
    /// and `useWithoutItem` posts it with the player and the harvested state (vanilla 26.3
    /// and 26.4).
    #[test]
    fn sweet_berry_posts_block_change_vibrations() {
        use crate::world::game_event::GameEvent;

        let mut world = MemoryWorld::new();
        world.put(relative(B, Direction::Down), s("grass_block"));
        world.listen(B, 16);
        world.put(B, bush(0));
        let mut random = SimpleRandom::new(5);
        while world.state(B) == bush(0) {
            random_tick(&mut world, bush(0), B, &mut random);
        }
        let posts = world.take_game_events();
        assert_eq!(posts.len(), 1, "{posts:?}");
        assert_eq!(posts[0].event, GameEvent::BLOCK_CHANGE);
        assert_eq!(posts[0].context.affected_state, Some(bush(1)));

        // The harvest: the player source with the new age.
        world.put(B, bush(3));
        let mut stack = ItemStack::EMPTY;
        let _ = click(&mut world, GameMode::Survival, &mut stack, 1);
        let posts = world.take_game_events();
        assert_eq!(posts.len(), 1, "{posts:?}");
        assert_eq!(posts[0].event, GameEvent::BLOCK_CHANGE);
        assert_eq!(posts[0].context.affected_state, Some(bush(1)));
        assert_eq!(
            posts[0].context.source,
            Some(crate::entity::EntityRef::Player(7))
        );
    }

    /// The harvest: at age 2 one stack of one or two berries, at age 3 one berry and a
    /// stack of one or two (from the level's harvest sequence), each popped around the
    /// bush's centre; the pick sound with its
    /// pitch from the level random; age 1 with flags 2; a client-predicted success. Age 0
    /// and 1 pass; bone meal below age 3 passes to the item.
    #[test]
    fn berry_harvest() {
        let berries = ItemId::from_name("minecraft:sweet_berries").unwrap();
        let pick = sound_id(PICK_SOUND).unwrap();
        // Seeds far apart (the first draws of neighbouring seeds lie close together).
        let mut seeds = LegacyRandom::new(42);
        for (age, adventure) in [(2, false), (3, false), (3, true)] {
            let mut counts = [0_u32; 2];
            // One store across the rounds, as one level keeps it.
            let mut sequences = RandomSequences::new(0);
            let mut replayed = sequence(0, HARVEST_SEQUENCE);
            for _ in 0..40 {
                let seed = seeds.next_long();
                let mut world = MemoryWorld::new();
                world.put(relative(B, Direction::Down), s("grass_block"));
                world.put(B, bush(age));
                let mode = if adventure {
                    GameMode::Adventure
                } else {
                    GameMode::Survival
                };
                let mut hand = ItemStack::EMPTY;
                std::mem::swap(&mut world.context().loot_sequences, &mut sequences);
                let (outcome, events) = click(&mut world, mode, &mut hand, seed);
                std::mem::swap(&mut world.context().loot_sequences, &mut sequences);
                assert_eq!(
                    outcome.result,
                    InteractionResult::Success(SwingSource::Client)
                );
                assert_eq!(world.state(B), bush(1));
                assert_eq!(world.changed(), [B]);

                // The expected draws on a copy of the level random.
                let mut replay = LegacyRandom::new(seed);
                let mut expected = harvest_drops(age, &mut replayed);
                let mut spawns = Vec::new();
                for stack in expected.drain(..) {
                    spawns.push(pop_resource(&mut replay, B, stack, true).unwrap());
                }
                let pitch = 0.8_f32 + replay.next_float() * 0.4_f32;
                let mut wanted = spawns;
                wanted.push(WorldEvent::Sound {
                    sound: pick,
                    source: SoundSource::Blocks,
                    pos: [8.5, 64.5, 8.5],
                    volume: 1.0,
                    pitch,
                    except: None,
                });
                assert_eq!(events, wanted, "age {age} seed {seed}");

                let stacks: Vec<i32> = events
                    .iter()
                    .filter_map(|event| match event {
                        WorldEvent::SpawnItem { pos, stack, .. } => {
                            assert_eq!(stack.item(), berries);
                            for (axis, centre) in pos.iter().zip([8.5, 64.5 - 0.125, 8.5]) {
                                assert!((axis - centre).abs() <= 0.25);
                            }
                            Some(stack.count())
                        }
                        _ => None,
                    })
                    .collect();
                let last = *stacks.last().unwrap();
                assert!((1..=2).contains(&last));
                counts[usize::try_from(last - 1).unwrap()] += 1;
                if age == 3 {
                    assert_eq!(stacks.len(), 2);
                    assert_eq!(stacks[0], 1);
                } else {
                    assert_eq!(stacks.len(), 1);
                }
                assert!((0.8..1.2).contains(&pitch));
            }
            assert!(counts[0] > 5 && counts[1] > 5, "age {age}: {counts:?}");
        }

        // Age 0 and 1: nothing (the click passes, the item use has nothing to do).
        for age in [0, 1] {
            let mut world = MemoryWorld::new();
            world.put(B, bush(age));
            let mut hand = ItemStack::EMPTY;
            let (outcome, events) = click(&mut world, GameMode::Survival, &mut hand, 1);
            assert_eq!(outcome.result, InteractionResult::Pass, "age {age}");
            assert!(events.is_empty());
            assert_eq!(world.state(B), bush(age));
        }

        // Any other item in the hand harvests too (the empty-hand interaction runs).
        let mut world = MemoryWorld::new();
        world.put(B, bush(3));
        let mut hand = ItemStack::of(ItemId::from_name("minecraft:wheat_seeds").unwrap(), 4);
        let (outcome, _) = click(&mut world, GameMode::Survival, &mut hand, 2);
        assert!(outcome.result.consumes_action());
        assert_eq!(world.state(B), bush(1));
        assert_eq!(hand.count(), 4);

        // Bone meal below age 3 passes to the item; at age 3 the bush takes the click.
        let bone_meal = ItemStack::of(ItemId::from_name("minecraft:bone_meal").unwrap(), 1);
        for age in 0..MAX_AGE {
            assert_eq!(
                use_item_on(&bone_meal, bush(age)).map(|o| o.result),
                Some(InteractionResult::Pass)
            );
        }
        assert_eq!(use_item_on(&bone_meal, bush(MAX_AGE)), None);
        assert_eq!(use_item_on(&ItemStack::EMPTY, bush(1)), None);
        assert_eq!(use_item_on(&hand, bush(1)), None);
    }

    /// With the level's random sequences, the one-or-two comes from the world-seeded
    /// `minecraft:harvest/sweet_berry_bush` sequence (positions and the pitch still from the
    /// level random); with `block_drops` off nothing spawns, the positions are drawn anyway
    /// (the pitch is the same).
    #[test]
    fn berry_harvest_sequence_and_block_drops() {
        const WORLD_SEED: i64 = 12_345;
        let pick = sound_id(PICK_SOUND).unwrap();
        // One store across the rounds, as one level keeps it.
        let mut sequences = RandomSequences::new(WORLD_SEED);
        let mut replay_sequence = sequence(WORLD_SEED, HARVEST_SEQUENCE);
        for (round, seed) in [7_i64, 99, 4_242, 1_000_003].into_iter().enumerate() {
            let mut world = MemoryWorld::new();
            world.put(B, bush(3));
            let mut hand = ItemStack::EMPTY;
            std::mem::swap(&mut world.context().loot_sequences, &mut sequences);
            let (_, events) = click(&mut world, GameMode::Survival, &mut hand, seed);
            std::mem::swap(&mut world.context().loot_sequences, &mut sequences);
            let mut level = LegacyRandom::new(seed);
            let mut wanted: Vec<WorldEvent> = harvest_drops(3, &mut replay_sequence)
                .into_iter()
                .map(|stack| pop_resource(&mut level, B, stack, true).unwrap())
                .collect();
            let pitch = 0.8_f32 + level.next_float() * 0.4_f32;
            wanted.push(WorldEvent::Sound {
                sound: pick,
                source: SoundSource::Blocks,
                pos: [8.5, 64.5, 8.5],
                volume: 1.0,
                pitch,
                except: None,
            });
            assert_eq!(events, wanted, "round {round}");
        }

        let mut world = MemoryWorld::new();
        world.context().rules.block_drops = false;
        world.put(B, bush(3));
        let mut hand = ItemStack::EMPTY;
        let (outcome, events) = click(&mut world, GameMode::Survival, &mut hand, 5);
        assert!(outcome.result.consumes_action());
        assert_eq!(world.state(B), bush(1));
        let mut level = LegacyRandom::new(5);
        for stack in harvest_drops(3, &mut sequence(0, HARVEST_SEQUENCE)) {
            assert!(pop_resource(&mut level, B, stack, true).is_some());
        }
        let pitch = 0.8_f32 + level.next_float() * 0.4_f32;
        assert_eq!(
            events,
            [WorldEvent::Sound {
                sound: pick,
                source: SoundSource::Blocks,
                pos: [8.5, 64.5, 8.5],
                volume: 1.0,
                pitch,
                except: None,
            }]
        );
    }

    /// The harvest table draws from the level's random sequences, the ones `/loot` and
    /// `/random` use.
    #[test]
    fn berry_harvest_draws_from_the_level_sequences() {
        let mut world = MemoryWorld::new();
        world.context().loot_sequences = RandomSequences::new(77);
        world.put(B, bush(3));
        let mut hand = ItemStack::EMPTY;
        click(&mut world, GameMode::Survival, &mut hand, 5);
        let mut fresh = sequence(77, HARVEST_SEQUENCE);
        let _ = fresh.next_int_bounded(2);
        assert_eq!(
            world
                .context()
                .loot_sequences
                .get(HARVEST_SEQUENCE)
                .next_long(),
            fresh.next_long()
        );
    }
}
