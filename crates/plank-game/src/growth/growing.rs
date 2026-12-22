//! Growing plants (design D12; package PL, GR §1.4): the heads of kelp, twisting, weeping and
//! cave vines, and the glow berry harvest by use on cave vines.
//!
//! **Growth.** A head below age 25 grows when `next_double()` of the random tick's random is
//! below its chance (kelp 0.14, the vines 0.1; Spigot's per-plant modifiers at 100 leave them
//! as they are) and the block in its growth direction (up for kelp and twisting vines, down
//! for weeping and cave vines) can take it: air for the vines, the water block (a source or
//! flowing water, not a waterlogged block) for kelp. The new head is the old one with its age
//! plus one (`setBlockAndUpdate`; the old head becomes a body through its shape update). A new
//! cave vines head gets `berries` when `next_float()` of the level random is below 0.11
//! (Paper's `getGrowIntoState` with the level random and the `glow-berry` modifier at 100).
//! A placed head's random age is the families' (FA).
//!
//! **Harvest** (`CaveVines.use`, head or body). With berries: one glow berry from
//! `harvest/cave_vine` popped at the block (`Block.popResource`), the pick sound
//! (`block.cave_vines.pick_berries`, volume 1, pitch 0.8..1.2), then `berries` cleared with
//! [`UpdateFlags::CLIENTS`]; the click is a success. Without berries the click is not taken.
//! Both draws use the level random, positions first. A fox picks the same way.

use plank_types::BlockPos;

use crate::blocks::families::state::{get_bool, get_int, is_air, name, with_bool, with_int};
use crate::blocks::reactor::{GrowingKind, Reactor, reactor};
use crate::interaction::place_context::Hit;
use crate::interaction::use_on::{InteractionResult, SwingSource, UseContext, UseOutcome};
use crate::loot::drops::pop_resource;
use crate::loot::random::RandomSource;
use crate::world::flags::UpdateFlags;
use crate::world::game_event::{GameEvent, GameEventContext, block_center, post_game_event};
use crate::world::random::SimpleRandom;
use crate::world::{BlockWorld, Direction, relative};

/// `GrowingPlantHeadBlock.MAX_AGE`: a head at this age no longer grows.
pub const MAX_AGE: i32 = 25;
/// Spigot's `growth.kelp-modifier`, `twisting-vines-modifier`, `weeping-vines-modifier` and
/// `cave-vines-modifier` (default 100).
const HEAD_MODIFIER: f64 = 100.0;
/// Kelp's growth chance per random tick.
const KELP_CHANCE: f64 = 0.14;
/// The vines' growth chance per random tick.
const VINES_CHANCE: f64 = 0.1;
/// Spigot's `growth.glow-berry-modifier` (default 100).
const GLOW_BERRY_MODIFIER: f32 = 100.0;
/// The chance of a new cave vines head with berries.
const BERRIES_CHANCE: f32 = 0.11;
/// The pitch range of the pick sound.
const PICK_PITCH: (f32, f32) = (0.8, 1.2);

const WATER: &str = "minecraft:water";
/// The table of the berry a harvested vine drops.
const HARVEST_TABLE: &str = "minecraft:harvest/cave_vine";
const PICK_SOUND: &str = "minecraft:block.cave_vines.pick_berries";

/// The growth direction of `kind`.
const fn growth_direction(kind: GrowingKind) -> Direction {
    match kind {
        GrowingKind::Kelp | GrowingKind::TwistingVines => Direction::Up,
        GrowingKind::WeepingVines | GrowingKind::CaveVines => Direction::Down,
    }
}

/// `growPerTickProbability` in Paper's form: `(modifier / 100) · chance`.
fn growth_chance(kind: GrowingKind) -> f64 {
    let chance = match kind {
        GrowingKind::Kelp => KELP_CHANCE,
        _ => VINES_CHANCE,
    };
    (HEAD_MODIFIER / 100.0) * chance
}

/// `canGrowInto`: the water block for kelp, air for the vines.
fn can_grow_into(kind: GrowingKind, state: u16) -> bool {
    match kind {
        GrowingKind::Kelp => name(state) == WATER,
        _ => is_air(state),
    }
}

/// The random tick of a growing plant's head of `kind`; see the module documentation.
pub fn head_random_tick(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    random: &mut SimpleRandom,
    kind: GrowingKind,
) {
    let Some(age) = get_int(state, "age") else {
        return;
    };
    if age >= MAX_AGE || random.next_double() >= growth_chance(kind) {
        return;
    }
    let growth_pos = relative(pos, growth_direction(kind));
    if !can_grow_into(kind, world.state(growth_pos)) {
        return;
    }
    let mut grown = with_int(state, "age", age + 1);
    if kind == GrowingKind::CaveVines {
        let berries = BERRIES_CHANCE * (GLOW_BERRY_MODIFIER / 100.0);
        grown = with_bool(
            grown,
            "berries",
            world.context().random.next_float() < berries,
        );
    }
    world.set_block_default(growth_pos, grown, UpdateFlags::ALL);
}

/// `CaveVines.use`: the glow berry harvest from cave vines (head or body); `None` when the
/// vines have no berries (the click is not taken). See the module documentation.
pub fn use_without_item(
    world: &mut dyn BlockWorld,
    context: &mut UseContext<'_, '_>,
    state: u16,
    hit: Hit,
) -> Option<UseOutcome> {
    if !get_bool(state, "berries") {
        return None;
    }
    let picker = crate::entity::EntityRef::Player(context.placer.entity_id);
    harvest_glow_berry(world, context.random, hit.pos, state, picker);
    Some(UseOutcome::of(InteractionResult::Success(
        SwingSource::Client,
    )))
}

/// The harvest of `CaveVines.use` by `picker` (a player or a fox) of vines with berries:
/// [`drop_glow_berries`], then [`clear_glow_berries`].
pub fn harvest_glow_berry(
    world: &mut dyn BlockWorld,
    random: &mut dyn RandomSource,
    pos: BlockPos,
    state: u16,
    picker: crate::entity::EntityRef,
) {
    drop_glow_berries(world, random, pos, state);
    clear_glow_berries(world, pos, state, picker);
}

/// The first half of the harvest: the `harvest/cave_vine` table popped at the block and the
/// pick sound, both drawing from the level random `random`.
pub fn drop_glow_berries(
    world: &mut dyn BlockWorld,
    random: &mut dyn RandomSource,
    pos: BlockPos,
    state: u16,
) {
    let drops = crate::loot::interact::roll_block_interact(world, HARVEST_TABLE, pos, state, None);
    // `block_drops` off spawns nothing; the positions are drawn either way.
    let block_drops = world.context_ref().rules.block_drops;
    for drop in drops {
        if let Some(event) = pop_resource(random, pos, drop, block_drops) {
            world.context().events.push(event);
        }
    }
    let pitch = random.next_float_between(PICK_PITCH.0, PICK_PITCH.1);
    super::eggs::play_sound(world, pos, PICK_SOUND, 1.0, pitch);
}

/// The second half: the berries cleared, which draws from the level's own random.
pub fn clear_glow_berries(
    world: &mut dyn BlockWorld,
    pos: BlockPos,
    state: u16,
    picker: crate::entity::EntityRef,
) {
    let picked = with_bool(state, "berries", false);
    world.set_block_default(pos, picked, UpdateFlags::CLIENTS);
    // `gameEvent(BLOCK_CHANGE, pos, Context.of(sourceEntity, newState))`.
    let context = GameEventContext::of_entity_and_state(picker, picked);
    post_game_event(world, GameEvent::BLOCK_CHANGE, block_center(pos), &context);
}

// --- Bone meal (M9b design D34; package BM) ----------------------------------------------

/// Bone meal on twisting and weeping vines grows another block while `next_double()` stays
/// below a chance that starts at 1 and shrinks by this factor each time
/// (`NetherVines.BONEMEAL_GROW_PROBABILITY_DECREASE_RATE`).
const NETHER_VINES_BONEMEAL_DECREASE: f64 = 0.826;

/// The growing plant `state` belongs to, and whether it is the head.
fn part(state: u16) -> Option<(GrowingKind, bool)> {
    match reactor(state) {
        Reactor::GrowingHead(kind) => Some((kind, true)),
        Reactor::GrowingBody(kind) => Some((kind, false)),
        Reactor::Kelp => Some((GrowingKind::Kelp, true)),
        Reactor::KelpPlant => Some((GrowingKind::Kelp, false)),
        _ => None,
    }
}

/// Whether `y` is inside the build height (`isInsideBuildHeight`).
fn inside_build_height(world: &dyn BlockWorld, y: i32) -> bool {
    (world.min_y()..world.min_y() + world.height()).contains(&y)
}

/// `GrowingPlantBodyBlock.getHeadPos` (`BlockUtil.getTopConnectedBlock`): past the run of
/// the body block `body` in the growth direction, the position of the plant's head, if that
/// is where the run ends.
fn head_of(
    world: &dyn BlockWorld,
    body: u16,
    pos: BlockPos,
    kind: GrowingKind,
) -> Option<BlockPos> {
    let direction = growth_direction(kind);
    let mut forward = relative(pos, direction);
    loop {
        let state = world.state(forward);
        if name(state) == name(body) {
            forward = relative(forward, direction);
            continue;
        }
        return (part(state) == Some((kind, true))).then_some(forward);
    }
}

/// `isValidBonemealTarget` of growing plants (bone meal always succeeds on them): cave vines
/// (head or body) without berries; kelp, twisting and weeping vines when the block in front
/// of the head (the clicked head, or the head the clicked body's run ends in) can take a new
/// head and is inside the build height.
pub fn is_valid_bonemeal_target(world: &dyn BlockWorld, state: u16, pos: BlockPos) -> bool {
    let Some((kind, head)) = part(state) else {
        return false;
    };
    if kind == GrowingKind::CaveVines {
        return !get_bool(state, "berries");
    }
    let head_pos = if head {
        Some(pos)
    } else {
        head_of(world, state, pos, kind)
    };
    head_pos.is_some_and(|head_pos| {
        let growth = relative(head_pos, growth_direction(kind));
        can_grow_into(kind, world.state(growth)) && inside_build_height(world, growth.y)
    })
}

/// `performBonemeal` of growing plants, drawing from the level random: cave vines get
/// `berries` (flags 2); otherwise the head (a body passes the bone meal to its head) grows
/// new heads in front of it (`setBlockAndUpdate`), each one age older (at most 25), while the
/// block in front can take one and is inside the build height: one block for kelp, for
/// twisting and weeping vines as many as `next_double()` draws stay below 1, 0.826,
/// 0.826², ...
pub fn perform_bonemeal(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
    let Some((kind, head)) = part(state) else {
        return;
    };
    if kind == GrowingKind::CaveVines {
        world.set_block_default(pos, with_bool(state, "berries", true), UpdateFlags::CLIENTS);
        return;
    }
    if head {
        grow_head(world, state, pos, kind);
    } else if let Some(head_pos) = head_of(world.as_dyn(), state, pos, kind) {
        let head_state = world.state(head_pos);
        grow_head(world, head_state, head_pos, kind);
    }
}

/// `GrowingPlantHeadBlock.performBonemeal` for the head `state` at `pos`.
fn grow_head(world: &mut dyn BlockWorld, state: u16, pos: BlockPos, kind: GrowingKind) {
    let direction = growth_direction(kind);
    let mut forward = relative(pos, direction);
    let mut next_age = (get_int(state, "age").unwrap_or(0) + 1).min(MAX_AGE);
    let blocks = match kind {
        GrowingKind::TwistingVines | GrowingKind::WeepingVines => {
            let random = &mut world.context().random;
            let mut chance = 1.0;
            let mut count = 0;
            while random.next_double() < chance {
                chance *= NETHER_VINES_BONEMEAL_DECREASE;
                count += 1;
            }
            count
        }
        GrowingKind::Kelp | GrowingKind::CaveVines => 1,
    };
    let mut grown = 0;
    while grown < blocks
        && can_grow_into(kind, world.state(forward))
        && inside_build_height(world.as_dyn(), forward.y)
    {
        world.set_block_default(forward, with_int(state, "age", next_age), UpdateFlags::ALL);
        forward = relative(forward, direction);
        next_age = (next_age + 1).min(MAX_AGE);
        grown += 1;
    }
}

#[cfg(test)]
mod tests {
    use plank_data::blocks::{block, default_state};
    use plank_items::{ItemId, ItemStack};
    use plank_types::{GameMode, Vec3};

    use super::*;
    use crate::blocks::sign::{SignEditors, sound_id};
    use crate::interaction::place_context::{Hand, Placer};
    use crate::interaction::use_on::use_item_on;
    use crate::loot::random::LegacyRandom;
    use crate::world::events::WorldEvent;
    use crate::world::memory::MemoryWorld;

    fn s(name: &str) -> u16 {
        default_state(&format!("minecraft:{name}")).unwrap()
    }

    fn sw(name: &str, properties: &[(&str, &str)]) -> u16 {
        block(&format!("minecraft:{name}"))
            .unwrap()
            .state_with(properties)
            .unwrap()
    }

    const fn p(x: i32, y: i32, z: i32) -> BlockPos {
        BlockPos::new(x, y, z)
    }

    fn random_tick_at(world: &mut MemoryWorld, pos: BlockPos, random: &mut SimpleRandom) {
        let state = world.state(pos);
        world.behaviour().random_tick(world, state, pos, random);
    }

    /// A random whose first `next_double` satisfies `accept`.
    fn seed_where(accept: impl Fn(f64) -> bool) -> SimpleRandom {
        (0..1_000_000)
            .map(SimpleRandom::new)
            .find(|random| accept(random.clone().next_double()))
            .unwrap()
    }

    /// The head of `kind` at age 3 hanging under or standing on stone at (8, 64, 8).
    fn head_world(kind: GrowingKind) -> (MemoryWorld, BlockPos, BlockPos) {
        let mut world = MemoryWorld::new();
        let head = p(8, 64, 8);
        let support = relative(head, growth_direction(kind).opposite());
        world.put(support, s("stone"));
        let name = match kind {
            GrowingKind::Kelp => "kelp",
            GrowingKind::TwistingVines => "twisting_vines",
            GrowingKind::WeepingVines => "weeping_vines",
            GrowingKind::CaveVines => "cave_vines",
        };
        world.put(head, sw(name, &[("age", "3")]));
        if kind == GrowingKind::Kelp {
            world.put(relative(head, Direction::Up), s("water"));
        }
        (world, head, relative(head, growth_direction(kind)))
    }

    #[test]
    fn growing_head_probabilities() {
        let kinds = [
            (GrowingKind::Kelp, KELP_CHANCE, "kelp_plant"),
            (
                GrowingKind::TwistingVines,
                VINES_CHANCE,
                "twisting_vines_plant",
            ),
            (
                GrowingKind::WeepingVines,
                VINES_CHANCE,
                "weeping_vines_plant",
            ),
            (GrowingKind::CaveVines, VINES_CHANCE, "cave_vines_plant"),
        ];
        for (kind, chance, body) in kinds {
            // A roll just under the chance grows one block with age + 1; the old head turns
            // into the body.
            let (mut world, head, next) = head_world(kind);
            random_tick_at(&mut world, head, &mut seed_where(|d| d < chance));
            assert_eq!(get_int(world.state(next), "age"), Some(4), "{kind:?}");
            assert_eq!(
                name(world.state(head)),
                format!("minecraft:{body}"),
                "{kind:?}"
            );
            // A roll at or above it does nothing.
            let (mut world, head, next) = head_world(kind);
            let before = world.state(next);
            random_tick_at(&mut world, head, &mut seed_where(|d| d >= chance));
            assert_eq!(world.state(next), before, "{kind:?}");
            // Age 25 draws nothing and never grows.
            let (mut world, head, next) = head_world(kind);
            world.put(head, with_int(world.state(head), "age", MAX_AGE));
            let mut random = seed_where(|d| d < chance);
            let untouched = random.clone();
            random_tick_at(&mut world, head, &mut random);
            assert_eq!(world.state(next), before, "{kind:?}");
            assert_eq!(random, untouched, "{kind:?}");
        }

        // Seeded rates over many ticks agree with the chances within 5σ.
        let rates = [
            (GrowingKind::Kelp, KELP_CHANCE),
            (GrowingKind::WeepingVines, VINES_CHANCE),
        ];
        for (kind, chance) in rates {
            let (mut world, head, next) = head_world(kind);
            let (head_state, before) = (world.state(head), world.state(next));
            let mut random = SimpleRandom::new(12_345);
            let trials = 100_000_u32;
            let mut grown = 0_u32;
            for _ in 0..trials {
                random_tick_at(&mut world, head, &mut random);
                if world.state(next) != before {
                    grown += 1;
                    world.put(head, head_state);
                    world.put(next, before);
                }
            }
            let expected = f64::from(trials) * chance;
            let sigma = (expected * (1.0 - chance)).sqrt();
            assert!(
                (f64::from(grown) - expected).abs() <= 5.0 * sigma,
                "{kind:?}: {grown} of {trials}"
            );
        }
    }

    #[test]
    fn kelp_needs_water_source() {
        let grows = |above: u16| {
            let (mut world, head, next) = head_world(GrowingKind::Kelp);
            world.put(next, above);
            random_tick_at(&mut world, head, &mut seed_where(|d| d < KELP_CHANCE));
            name(world.state(next)) == "minecraft:kelp"
        };
        // The water block: a source or flowing water.
        assert!(grows(s("water")));
        assert!(grows(sw("water", &[("level", "3")])));
        // Not air, nor water held by another block (seagrass, a waterlogged slab).
        assert!(!grows(s("air")));
        assert!(!grows(s("seagrass")));
        assert!(!grows(sw("oak_slab", &[("waterlogged", "true")])));
    }

    fn placer() -> Placer {
        Placer {
            entity_id: 7,
            uuid: 0xAB,
            mode: GameMode::Survival,
            yaw: 0.0,
            pitch: -60.0,
            eyes: Vec3::new(8.5, 63.0, 7.0),
            feet: Vec3::new(8.5, 61.38, 7.0),
            secondary_use: false,
            op_level: 0,
        }
    }

    /// The empty-hand use of the block at `pos` through the whole dispatch.
    fn use_empty_hand(
        world: &mut MemoryWorld,
        pos: BlockPos,
        random: &mut LegacyRandom,
    ) -> UseOutcome {
        let who = placer();
        let mut signs = SignEditors::new();
        let mut hook = |_: &mut dyn BlockWorld, _: &Placer, _: BlockPos, _: u16| None;
        let mut context = UseContext {
            luck: 0.0,
            fall_flying: false,
            placer: &who,
            signs: &mut signs,
            random,
            containers: &mut hook,
            hotbar: None,
        };
        let hit = Hit {
            pos,
            face: Direction::Down,
            location: Vec3::new(
                f64::from(pos.x) + 0.5,
                f64::from(pos.y),
                f64::from(pos.z) + 0.5,
            ),
            inside: false,
        };
        let mut stack = ItemStack::EMPTY;
        use_item_on(
            world,
            &mut context,
            Hand::Main,
            &mut stack,
            &ItemStack::EMPTY,
            hit,
        )
    }

    #[test]
    fn cave_vines_berries() {
        // Growth: the new head's berries come from the level random at 0.11.
        for berries in [true, false] {
            let (mut world, head, next) = head_world(GrowingKind::CaveVines);
            let seed = (0..1_000_000)
                .find(|&seed| (LegacyRandom::new(seed).next_float() < BERRIES_CHANCE) == berries)
                .unwrap();
            world.context().random = LegacyRandom::new(seed);
            random_tick_at(&mut world, head, &mut seed_where(|d| d < VINES_CHANCE));
            assert_eq!(get_bool(world.state(next), "berries"), berries);
            // The body keeps the old head's berries (none here).
            assert!(!get_bool(world.state(head), "berries"));
        }

        // Harvest from a body with berries: one glow berry at the block, the pick sound,
        // berries cleared (sent to clients), the click a success.
        let mut world = MemoryWorld::new();
        let pos = p(8, 64, 8);
        world.put(p(8, 65, 8), s("stone"));
        world.put(pos, sw("cave_vines_plant", &[("berries", "true")]));
        let mut random = LegacyRandom::new(5);
        let mut expected = random.clone();
        let outcome = use_empty_hand(&mut world, pos, &mut random);
        assert_eq!(
            outcome.result,
            InteractionResult::Success(SwingSource::Client)
        );
        assert!(!get_bool(world.state(pos), "berries"));
        assert_eq!(world.changed(), &[pos]);
        let x = 8.5 + expected.next_double_between(-0.25, 0.25);
        let y = 64.5 + expected.next_double_between(-0.25, 0.25) - 0.125;
        let z = 8.5 + expected.next_double_between(-0.25, 0.25);
        let pitch = expected.next_float_between(0.8, 1.2);
        let events = world.context_ref().events.events();
        let Some(WorldEvent::SpawnItem { pos: at, stack, .. }) = events.first() else {
            panic!("no item: {events:?}");
        };
        assert_eq!(*at, [x, y, z]);
        assert_eq!(
            stack.item(),
            ItemId::from_name("minecraft:glow_berries").unwrap()
        );
        assert_eq!(stack.count(), 1);
        let Some(WorldEvent::Sound {
            sound,
            pitch: heard,
            volume,
            ..
        }) = events.get(1)
        else {
            panic!("no sound: {events:?}");
        };
        assert_eq!(*sound, sound_id(PICK_SOUND).unwrap());
        assert!((heard - pitch).abs() < f32::EPSILON && (volume - 1.0).abs() < f32::EPSILON);
        assert_eq!(random, expected);

        // With `block_drops` off no berry spawns; the position is still drawn.
        let mut world = MemoryWorld::new();
        world.put(p(8, 65, 8), s("stone"));
        world.put(pos, sw("cave_vines_plant", &[("berries", "true")]));
        world.context().rules.block_drops = false;
        let mut random = LegacyRandom::new(5);
        let outcome = use_empty_hand(&mut world, pos, &mut random);
        assert!(outcome.result.consumes_action());
        assert!(!get_bool(world.state(pos), "berries"));
        let events = world.context_ref().events.events();
        assert!(
            !events
                .iter()
                .any(|event| matches!(event, WorldEvent::SpawnItem { .. })),
            "{events:?}"
        );
        let Some(WorldEvent::Sound { pitch: heard, .. }) = events.first() else {
            panic!("no sound: {events:?}");
        };
        assert!((heard - pitch).abs() < f32::EPSILON);
        assert_eq!(random, expected);

        // Without berries the click passes and nothing happens.
        let mut world = MemoryWorld::new();
        world.put(p(8, 65, 8), s("stone"));
        world.put(pos, sw("cave_vines", &[("berries", "false")]));
        let outcome = use_empty_hand(&mut world, pos, &mut LegacyRandom::new(5));
        assert_eq!(outcome.result, InteractionResult::Pass);
        assert!(world.context_ref().events.events().is_empty());
    }

    /// `CaveVines.use` posts `BLOCK_CHANGE` with the player and the berryless state.
    #[test]
    fn cave_vine_harvest_posts_the_block_change_vibration() {
        use crate::world::game_event::GameEvent;

        let mut world = MemoryWorld::new();
        let pos = p(8, 64, 8);
        world.put(p(8, 65, 8), s("stone"));
        world.put(pos, sw("cave_vines_plant", &[("berries", "true")]));
        world.listen(pos, 16);
        use_empty_hand(&mut world, pos, &mut LegacyRandom::new(5));
        let posts = world.take_game_events();
        assert_eq!(posts.len(), 1, "{posts:?}");
        assert_eq!(posts[0].event, GameEvent::BLOCK_CHANGE);
        assert_eq!(
            posts[0].context.affected_state,
            Some(sw("cave_vines_plant", &[("berries", "false")]))
        );
        assert_eq!(
            posts[0].context.source,
            Some(crate::entity::EntityRef::Player(7))
        );
    }
}
