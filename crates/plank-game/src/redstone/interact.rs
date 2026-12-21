//! The redstone blocks' use by a player (M9 design D26–D28): [`crate::interaction::use_on`] asks
//! here first, before signs, doors and containers.
//!
//! * `useItemOn`: redstone ore lights up whatever the hand holds; a note block passes a mob
//!   head placed on its top;
//! * `useWithoutItem`: levers, buttons, note blocks (cycle `note`), redstone ore, bells (rung
//!   when clicked on their ringing side), the wire's dot/cross toggle, repeater delays and
//!   comparator modes.
//!
//! Also here: [`play_sound`], the block sound the components play.

use plank_items::ItemStack;
use plank_types::BlockPos;

use super::{bell, button, comparator, lever, note, ore, repeater, wire};
use crate::blocks::reactor::{Reactor, reactor};
use crate::blocks::sign::sound_id;
use crate::interaction::place_context::{Hand, Hit};
use crate::interaction::use_on::{InteractionResult, UseContext, UseOutcome};
use crate::world::BlockWorld;
use crate::world::events::{SoundSource, WorldEvent};

fn outcome(result: InteractionResult) -> UseOutcome {
    UseOutcome {
        result,
        replies: Vec::new(),
    }
}

/// The clicked redstone block's `useItemOn`; `None` for blocks that are not redstone's.
pub fn use_item_on(
    world: &mut dyn BlockWorld,
    context: &mut UseContext<'_, '_>,
    hand: Hand,
    stack: &mut ItemStack,
    state: u16,
    hit: Hit,
) -> Option<UseOutcome> {
    let placer = context.placer;
    match reactor(state) {
        Reactor::RedstoneOre => Some(outcome(ore::use_item_on(
            world, placer, hand, stack, state, &hit,
        ))),
        Reactor::NoteBlock => Some(outcome(note::use_item_on(
            world, placer, hand, stack, state, &hit,
        ))),
        _ => None,
    }
}

/// The clicked redstone block's `useWithoutItem`; `None` for blocks that are not redstone's.
pub fn use_without_item(
    world: &mut dyn BlockWorld,
    context: &mut UseContext<'_, '_>,
    state: u16,
    hit: Hit,
) -> Option<UseOutcome> {
    let placer = context.placer;
    let pos = hit.pos;
    let result = match reactor(state) {
        Reactor::Wire => wire::use_without_item(world, placer, state, pos),
        Reactor::Lever => lever::use_without_item(world, placer, state, pos),
        Reactor::Button => button::use_without_item(world, placer, state, pos),
        Reactor::NoteBlock => note::use_without_item(world, placer, state, pos),
        Reactor::RedstoneOre => ore::use_without_item(world, placer, state, pos),
        Reactor::Repeater => repeater::use_without_item(world, placer, state, pos),
        Reactor::Comparator => comparator::use_without_item(world, placer, state, pos),
        Reactor::Bell => bell::use_without_item(world, placer, state, &hit),
        _ => return None,
    };
    Some(outcome(result))
}

/// `level.playSound(except, pos, sound, source, volume, pitch)`: `sound` (a full
/// `minecraft:sound_event` identifier) at the centre of `pos`, for every player in range but
/// `except`. A name missing from the registry plays nothing.
pub fn play_sound(
    world: &mut dyn BlockWorld,
    pos: BlockPos,
    sound: &str,
    source: SoundSource,
    volume: f32,
    pitch: f32,
    except: Option<i32>,
) {
    if let Some(sound) = sound_id(sound) {
        world.context().events.push(WorldEvent::Sound {
            sound,
            source,
            pos: [
                f64::from(pos.x) + 0.5,
                f64::from(pos.y) + 0.5,
                f64::from(pos.z) + 0.5,
            ],
            volume,
            pitch,
            except,
        });
    }
}

/// Helpers shared by the component tests (R4).
#[cfg(test)]
pub(crate) mod testing {
    use std::sync::Mutex;

    use plank_data::blocks::{block, default_state};
    use plank_types::{BlockPos, GameMode, Vec3};
    use plank_world::BlockEntity;

    use super::lever;
    use crate::blocks::families::state::{dir_name, get_bool};
    use crate::blocks::{BlockBehaviour, ShapeUpdate, vanilla};
    use crate::interaction::place_context::Placer;
    use crate::world::events::{SoundSource, WorldEvent};
    use crate::world::flags::UpdateFlags;
    use crate::world::memory::MemoryWorld;
    use crate::world::precipitation::Precipitation;
    use crate::world::random::SimpleRandom;
    use crate::world::{BlockWorld, Direction};

    /// The default state of `minecraft:<name>`.
    pub fn s(name: &str) -> u16 {
        default_state(&format!("minecraft:{name}")).unwrap()
    }

    /// A state of `minecraft:<name>` with the given properties (the others default).
    pub fn sw(name: &str, properties: &[(&str, &str)]) -> u16 {
        block(&format!("minecraft:{name}"))
            .unwrap()
            .state_with(properties)
            .unwrap()
    }

    /// A block position.
    pub const fn p(x: i32, y: i32, z: i32) -> BlockPos {
        BlockPos::new(x, y, z)
    }

    /// A survival player with entity id 7, standing south of the origin, looking north.
    pub fn placer() -> Placer {
        Placer {
            entity_id: 7,
            uuid: 0xAB,
            mode: GameMode::Survival,
            yaw: 180.0,
            pitch: 0.0,
            eyes: Vec3::new(0.5, 1.62, 3.5),
            feet: Vec3::new(0.5, 0.0, 3.5),
            secondary_use: false,
            op_level: 0,
        }
    }

    /// Stone at y −1 around the origin.
    pub fn stone_floor(world: &mut MemoryWorld) {
        for x in -4..=4 {
            for z in -4..=4 {
                world.put(p(x, -1, z), s("stone"));
            }
        }
    }

    /// Puts an unpowered lever on the `side` face of `block` and returns its position.
    pub fn lever_on_side(world: &mut MemoryWorld, block: BlockPos, side: Direction) -> BlockPos {
        let pos = crate::world::relative(block, side);
        let (face, facing) = match side {
            Direction::Up => ("floor", "north"),
            Direction::Down => ("ceiling", "north"),
            horizontal => ("wall", dir_name(horizontal)),
        };
        world.put(pos, sw("lever", &[("face", face), ("facing", facing)]));
        pos
    }

    /// Puts an unpowered floor lever on stone next to `target`, on its `side`, and returns its
    /// position (for targets a lever cannot hang on: its weak signal reaches them).
    pub fn lever_beside(world: &mut MemoryWorld, target: BlockPos, side: Direction) -> BlockPos {
        let pos = crate::world::relative(target, side);
        let floor = crate::world::relative(pos, Direction::Down);
        world.put(floor, s("stone"));
        lever_on_side(world, floor, Direction::Up)
    }

    /// Pulls the lever at `lever` (its `useWithoutItem`).
    pub fn pull(world: &mut MemoryWorld, lever: BlockPos) {
        let state = world.state(lever);
        let powered = get_bool(state, "powered");
        lever::use_without_item(world, &placer(), state, lever);
        assert_ne!(get_bool(world.state(lever), "powered"), powered);
    }

    /// Writes `state` at `pos` with flags 3 (as a player or a contraption would).
    pub fn set(world: &mut MemoryWorld, pos: BlockPos, state: u16) {
        world.set_block_default(pos, state, UpdateFlags::ALL);
    }

    /// A sound in the outbox: name, category, volume, pitch, the player left out.
    #[derive(Debug, Clone, PartialEq)]
    pub struct Heard {
        pub name: String,
        pub source: SoundSource,
        pub volume: f32,
        pub pitch: f32,
        pub except: Option<i32>,
    }

    /// The name of a `minecraft:sound_event` id.
    pub fn sound_name(id: u32) -> String {
        plank_data::registry::static_registry("minecraft:sound_event")
            .and_then(|registry| registry.entry(id))
            .unwrap_or("?")
            .to_owned()
    }

    /// The sounds in the outbox, in push order.
    pub fn sounds(world: &MemoryWorld) -> Vec<Heard> {
        world
            .context_ref()
            .events
            .events()
            .iter()
            .filter_map(|event| match *event {
                WorldEvent::Sound {
                    sound,
                    source,
                    volume,
                    pitch,
                    except,
                    ..
                } => Some(Heard {
                    name: sound_name(sound),
                    source,
                    volume,
                    pitch,
                    except,
                }),
                _ => None,
            })
            .collect()
    }

    /// The names of the sounds in the outbox, in push order.
    pub fn sound_names(world: &MemoryWorld) -> Vec<String> {
        sounds(world).into_iter().map(|heard| heard.name).collect()
    }

    /// The level events in the outbox: position and event id.
    pub fn level_events(world: &MemoryWorld) -> Vec<(BlockPos, i32)> {
        world
            .context_ref()
            .events
            .events()
            .iter()
            .filter_map(|event| match *event {
                WorldEvent::LevelEvent { pos, event, .. } => Some((pos, event)),
                _ => None,
            })
            .collect()
    }

    /// The `block_event`s in the outbox: position, block name, `b0`, `b1`.
    pub fn block_event_packets(world: &MemoryWorld) -> Vec<(BlockPos, &'static str, u8, u8)> {
        world
            .context_ref()
            .events
            .events()
            .iter()
            .filter_map(|event| match *event {
                WorldEvent::BlockEvent { pos, block, b0, b1 } => {
                    let name = plank_data::blocks::BLOCKS
                        .get(usize::try_from(block).ok()?)
                        .map_or("?", |b| b.name);
                    Some((pos, name, b0, b1))
                }
                _ => None,
            })
            .collect()
    }

    /// Empties the outbox.
    pub fn clear_events(world: &mut MemoryWorld) {
        world.context().events.drain();
    }

    /// The vanilla behaviour, recording the position of every `neighborChanged` in order.
    #[derive(Debug, Default)]
    pub struct Traced {
        log: Mutex<Vec<BlockPos>>,
    }

    impl Traced {
        /// A traced behaviour for a `MemoryWorld` (leaked: behaviours are `'static`).
        pub fn leak() -> &'static Traced {
            Box::leak(Box::default())
        }

        /// The positions updated since the last call.
        pub fn take(&self) -> Vec<BlockPos> {
            std::mem::take(&mut *self.log.lock().unwrap())
        }
    }

    /// The six neighbours of `pos` in the neighbour update order (W E D U N S).
    pub fn six(pos: BlockPos) -> Vec<BlockPos> {
        crate::world::UPDATE_ORDER
            .iter()
            .map(|&d| crate::world::relative(pos, d))
            .collect()
    }

    impl BlockBehaviour for Traced {
        fn update_shape(&self, world: &mut dyn BlockWorld, update: &ShapeUpdate) -> u16 {
            vanilla().update_shape(world, update)
        }

        fn neighbor_changed(
            &self,
            world: &mut dyn BlockWorld,
            state: u16,
            pos: BlockPos,
            source_block: u32,
            moved_by_piston: bool,
        ) {
            self.log.lock().unwrap().push(pos);
            vanilla().neighbor_changed(world, state, pos, source_block, moved_by_piston);
        }

        fn on_place(
            &self,
            world: &mut dyn BlockWorld,
            state: u16,
            pos: BlockPos,
            old_state: u16,
            moved_by_piston: bool,
        ) {
            vanilla().on_place(world, state, pos, old_state, moved_by_piston);
        }

        fn affect_neighbors_after_removal(
            &self,
            world: &mut dyn BlockWorld,
            old_state: u16,
            pos: BlockPos,
            moved_by_piston: bool,
        ) {
            vanilla().affect_neighbors_after_removal(world, old_state, pos, moved_by_piston);
        }

        fn pre_remove_side_effects(
            &self,
            world: &mut dyn BlockWorld,
            pos: BlockPos,
            old_state: u16,
            block_entity: &BlockEntity,
        ) {
            vanilla().pre_remove_side_effects(world, pos, old_state, block_entity);
        }

        fn update_indirect_neighbour_shapes(
            &self,
            world: &mut dyn BlockWorld,
            state: u16,
            pos: BlockPos,
            flags: UpdateFlags,
            limit: i32,
        ) {
            vanilla().update_indirect_neighbour_shapes(world, state, pos, flags, limit);
        }

        fn tick(&self, world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
            vanilla().tick(world, state, pos);
        }

        fn random_tick(
            &self,
            world: &mut dyn BlockWorld,
            state: u16,
            pos: BlockPos,
            random: &mut SimpleRandom,
        ) {
            vanilla().random_tick(world, state, pos, random);
        }

        fn fluid_tick(&self, world: &mut dyn BlockWorld, pos: BlockPos, state: u16, fluid: u32) {
            vanilla().fluid_tick(world, pos, state, fluid);
        }

        fn trigger_event(
            &self,
            world: &mut dyn BlockWorld,
            state: u16,
            pos: BlockPos,
            b0: i32,
            b1: i32,
        ) -> bool {
            vanilla().trigger_event(world, state, pos, b0, b1)
        }

        fn handle_precipitation(
            &self,
            world: &mut dyn BlockWorld,
            state: u16,
            pos: BlockPos,
            kind: Precipitation,
        ) {
            vanilla().handle_precipitation(world, state, pos, kind);
        }

        fn set_placed_by(
            &self,
            world: &mut dyn BlockWorld,
            state: u16,
            pos: BlockPos,
            placer: Option<&Placer>,
            item: Option<&plank_items::ItemStack>,
        ) {
            vanilla().set_placed_by(world, state, pos, placer, item);
        }

        fn attack(&self, world: &mut dyn BlockWorld, state: u16, pos: BlockPos, player: i32) {
            vanilla().attack(world, state, pos, player);
        }

        fn is_signal_source(&self, state: u16) -> bool {
            vanilla().is_signal_source(state)
        }

        fn signal(
            &self,
            world: &dyn BlockWorld,
            state: u16,
            pos: BlockPos,
            direction: Direction,
        ) -> i32 {
            vanilla().signal(world, state, pos, direction)
        }

        fn direct_signal(
            &self,
            world: &dyn BlockWorld,
            state: u16,
            pos: BlockPos,
            direction: Direction,
        ) -> i32 {
            vanilla().direct_signal(world, state, pos, direction)
        }

        fn has_analog_output(&self, state: u16) -> bool {
            vanilla().has_analog_output(state)
        }

        fn analog_output(&self, world: &mut dyn BlockWorld, state: u16, pos: BlockPos) -> i32 {
            vanilla().analog_output(world, state, pos)
        }

        fn is_conductor(&self, world: &dyn BlockWorld, state: u16, pos: BlockPos) -> bool {
            vanilla().is_conductor(world, state, pos)
        }

        fn wire_connects(&self, state: u16, direction: Option<Direction>) -> bool {
            vanilla().wire_connects(state, direction)
        }
    }
}

#[cfg(test)]
mod tests {
    use plank_items::{ItemId, ItemStack};
    use plank_types::BlockPos;

    use super::testing::{p, placer, s, set, stone_floor};
    use super::*;
    use crate::blocks::families::state::get_bool;
    use crate::blocks::sign::SignEditors;
    use crate::interaction::place_context::Placer;
    use crate::interaction::use_on::{ContainerUse, SwingSource};
    use crate::loot::random::LegacyRandom;
    use crate::world::Direction;
    use crate::world::memory::MemoryWorld;
    use plank_types::Vec3;

    fn top(pos: BlockPos) -> Hit {
        Hit {
            pos,
            face: Direction::Up,
            location: Vec3::new(
                f64::from(pos.x) + 0.5,
                f64::from(pos.y) + 1.0,
                f64::from(pos.z) + 0.5,
            ),
            inside: false,
        }
    }

    /// `ServerPlayerGameMode.useItemOn` through the interaction module, with `item` (or an
    /// empty hand) in the main hand.
    fn use_on(world: &mut MemoryWorld, who: &Placer, item: Option<&str>, hit: Hit) -> UseOutcome {
        let mut signs = SignEditors::new();
        let mut random = LegacyRandom::new(1);
        let mut no_containers = |_: &mut dyn BlockWorld, _: &Placer, _: BlockPos, _: u16| None;
        let containers: &mut ContainerUse<'_> = &mut no_containers;
        let mut context = UseContext {
            luck: 0.0,
            fall_flying: false,
            placer: who,
            signs: &mut signs,
            random: &mut random,
            containers,
            sequences: None,
            hotbar: None,
        };
        let mut stack = item.map_or(ItemStack::EMPTY, |name| {
            ItemStack::of(ItemId::from_name(name).unwrap(), 1)
        });
        crate::interaction::use_on::use_item_on(
            world,
            &mut context,
            Hand::Main,
            &mut stack,
            &ItemStack::EMPTY,
            hit,
        )
    }

    #[test]
    fn dispatch_reaches_the_components() {
        let mut world = MemoryWorld::new();
        stone_floor(&mut world);
        let who = placer();
        // Lever: pulled by an empty hand.
        let lever = p(0, 0, 0);
        set(&mut world, lever, s("lever"));
        let outcome = use_on(&mut world, &who, None, top(lever));
        assert_eq!(
            outcome.result,
            InteractionResult::Success(SwingSource::Client)
        );
        assert!(get_bool(world.state(lever), "powered"));
        // Redstone ore: lit by a stick (not a block item): a success.
        let ore = p(2, 0, 0);
        set(&mut world, ore, s("redstone_ore"));
        let outcome = use_on(&mut world, &who, Some("minecraft:stick"), top(ore));
        assert_eq!(
            outcome.result,
            InteractionResult::Success(SwingSource::Client)
        );
        assert!(get_bool(world.state(ore), "lit"));
        // A block item that fits on top passes, so the block is placed after the ore lit.
        let other = p(-2, 0, 0);
        set(&mut world, other, s("deepslate_redstone_ore"));
        let outcome = use_on(&mut world, &who, Some("minecraft:stone"), top(other));
        assert!(get_bool(world.state(other), "lit"));
        assert_eq!(world.state(p(-2, 1, 0)), s("stone"));
        assert!(outcome.result.consumes_action());
        // Note block: an empty hand tunes it.
        let note = p(0, 0, 2);
        set(&mut world, note, s("note_block"));
        let outcome = use_on(&mut world, &who, None, top(note));
        assert_eq!(
            outcome.result,
            InteractionResult::Success(SwingSource::Client)
        );
        assert_eq!(
            crate::blocks::families::state::get(world.state(note), "note"),
            Some("1")
        );
    }
}
