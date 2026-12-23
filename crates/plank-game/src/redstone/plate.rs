//! Pressure plates (M10 design D39): wooden plates count every entity not ignoring block
//! triggers (items included), stone plates living entities (players), light and heavy
//! weighted plates the count (`ceil(min(count, max) / max × 15)`), queried through the
//! index in its order; pressed time 20, weighted 10; `entity_inside` checks while unpowered,
//! the scheduled re-checks, the click sounds.
//!
//! `checkPressed`: the plate's touch box (`(1, 0, 1)` to `(15, 4, 15)` sixteenths) is queried
//! for entities that are not spectators and do not ignore block triggers; a changed signal is
//! written with flags 2, then the plate and the block below get six-neighbour updates; the
//! click-on sound plays when it got pressed, the click-off sound when it got released (volume
//! 1, pitch 1, like the M9 buttons: the variation lives in the client's sound definitions);
//! a pressed plate schedules its re-check. A press and a release post their game events.
//! Paper's interact events change nothing without plugins.
//!
//! Who ignores block triggers: spectators, and the stored entities of
//! [`ignores_block_triggers`].

use plank_data::shapes::Aabb;
use plank_types::BlockPos;

use crate::blocks::families::state::{get_bool, get_int, name, with_bool, with_int};
use crate::blocks::reactor::PlateKind;
use crate::entity::index::IndexEntry;
use crate::entity::physics::inside::InsideEffectCollector;
use crate::entity::static_entity::{StaticKind, armor_stand};
use crate::entity::{Entity, EntityKind, EntityRef};
use crate::redstone::interact::play_sound;
use crate::redstone::signal::MAX_SIGNAL;
use crate::world::events::SoundSource;
use crate::world::flags::UpdateFlags;
use crate::world::game_event::{GameEvent, GameEventContext, block_center};
use crate::world::ticks::schedule_block_tick;
use crate::world::{BlockWorld, Direction, block_id, relative, updater};

/// `BasePressurePlateBlock.TOUCH_AABB`: `Block.box(1, 0, 1, 15, 4, 15)`.
const TOUCH_AABB: Aabb = [0.0625, 0.0, 0.0625, 0.9375, 0.25, 0.9375];

/// `getPressedTime` of the plain plates.
pub const PRESSED_TIME: i32 = 20;

/// `getPressedTime` of the weighted plates.
pub const WEIGHTED_PRESSED_TIME: i32 = 10;

/// The weighted plates' `maxWeight`: light (gold) 15, heavy (iron) 150.
pub const fn max_weight(kind: PlateKind) -> i32 {
    match kind {
        PlateKind::Light => 15,
        PlateKind::Heavy => 150,
        PlateKind::Everything | PlateKind::Mobs => 0,
    }
}

/// `getPressedTime`.
pub const fn pressed_time(kind: PlateKind) -> i32 {
    match kind {
        PlateKind::Light | PlateKind::Heavy => WEIGHTED_PRESSED_TIME,
        PlateKind::Everything | PlateKind::Mobs => PRESSED_TIME,
    }
}

/// `getSignalForState`: `power` for weighted plates, 15 when `powered` for the others.
pub fn signal_for_state(kind: PlateKind, state: u16) -> i32 {
    match kind {
        PlateKind::Light | PlateKind::Heavy => get_int(state, "power").unwrap_or(0),
        PlateKind::Everything | PlateKind::Mobs => {
            if get_bool(state, "powered") {
                MAX_SIGNAL
            } else {
                0
            }
        }
    }
}

/// `setSignalForState`.
fn set_signal_for_state(kind: PlateKind, state: u16, signal: i32) -> u16 {
    match kind {
        PlateKind::Light | PlateKind::Heavy => with_int(state, "power", signal),
        PlateKind::Everything | PlateKind::Mobs => with_bool(state, "powered", signal > 0),
    }
}

/// `!isIgnoringBlockTriggers` joined with `EntitySelector.NO_SPECTATORS`: whether the entry
/// may trigger a block. Players are read from [`BlockWorld::players`] (spectators do not; a
/// player without facts counts); stored entities do unless [`ignores_block_triggers`].
pub fn triggers_blocks(world: &dyn BlockWorld, entry: IndexEntry) -> bool {
    match entry {
        IndexEntry::Entity(id) => world
            .context_ref()
            .entities
            .get(id)
            .is_none_or(|entity| !ignores_block_triggers(entity)),
        IndexEntry::Player(id) => world
            .players()
            .iter()
            .find(|facts| facts.entity_id == id)
            .is_none_or(|facts| !facts.spectator),
    }
}

/// `Entity.isIgnoringBlockTriggers` of a record: displays, interactions, markers, ominous
/// item spawners, marker armor stands and bats.
fn ignores_block_triggers(entity: &Entity) -> bool {
    match &entity.kind {
        EntityKind::Display(_)
        | EntityKind::Interaction(_)
        | EntityKind::Marker
        | EntityKind::OminousItemSpawner(_) => true,
        EntityKind::Static(stored) => {
            stored.kind() == Some(StaticKind::ArmorStand) && armor_stand::is_marker(&stored.raw)
        }
        EntityKind::Mob(_) => {
            crate::entity::types::type_name(entity.base.type_id) == Some("minecraft:bat")
        }
        _ => false,
    }
}

/// Whether the entry is a living entity (players are; stored records by their type).
pub fn is_living(world: &dyn BlockWorld, entry: IndexEntry) -> bool {
    match entry {
        IndexEntry::Player(_) => true,
        IndexEntry::Entity(id) => world
            .context_ref()
            .entities
            .get(id)
            .and_then(|entity| u16::try_from(entity.base.type_id).ok())
            .and_then(plank_data::entities::entity_type)
            .is_some_and(plank_data::entities::EntityType::is_living),
    }
}

/// The entries in `aabb` (absolute) that may trigger blocks and that `filter` accepts, in the
/// index's query order.
pub fn triggering_entities(
    world: &dyn BlockWorld,
    aabb: &Aabb,
    mut filter: impl FnMut(IndexEntry) -> bool,
) -> Vec<IndexEntry> {
    world
        .context_ref()
        .entities
        .query(aabb, |entry| triggers_blocks(world, entry) && filter(entry))
}

/// `box` (relative to a block) moved to `pos`.
pub fn at_block(aabb: &Aabb, pos: BlockPos) -> Aabb {
    let (x, y, z) = (f64::from(pos.x), f64::from(pos.y), f64::from(pos.z));
    [
        aabb[0] + x,
        aabb[1] + y,
        aabb[2] + z,
        aabb[3] + x,
        aabb[4] + y,
        aabb[5] + z,
    ]
}

/// `getSignalStrength`: 15 when an entity (a living one for stone plates) is on the plate;
/// the weighted count for weighted plates.
pub fn signal_strength(world: &dyn BlockWorld, kind: PlateKind, pos: BlockPos) -> i32 {
    let aabb = at_block(&TOUCH_AABB, pos);
    let pressed = |found: Vec<IndexEntry>| if found.is_empty() { 0 } else { MAX_SIGNAL };
    match kind {
        PlateKind::Everything => pressed(triggering_entities(world, &aabb, |_| true)),
        PlateKind::Mobs => pressed(triggering_entities(world, &aabb, |entry| {
            is_living(world, entry)
        })),
        PlateKind::Light | PlateKind::Heavy => {
            let max = max_weight(kind);
            let count = i32::try_from(triggering_entities(world, &aabb, |_| true).len())
                .unwrap_or(i32::MAX)
                .min(max);
            weighted_signal(count, max)
        }
    }
}

/// `ceil(min(count, max) / max × 15)` in `float`, 0 for no entity.
#[allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    reason = "small counts; vanilla's float maths and Mth.ceil"
)]
pub fn weighted_signal(count: i32, max: i32) -> i32 {
    if count <= 0 || max <= 0 {
        return 0;
    }
    let share = count.min(max) as f32 / max as f32;
    (share * 15.0).ceil() as i32
}

/// The plate's `BlockSetType` click sound (`block.<family>_pressure_plate.click_<on|off>`).
fn click_sound(kind: PlateKind, state: u16, pressed: bool) -> String {
    let block = name(state);
    let family = match kind {
        PlateKind::Light | PlateKind::Heavy => "metal",
        PlateKind::Mobs => "stone",
        PlateKind::Everything if block.contains("cherry") => "cherry_wood",
        PlateKind::Everything if block.contains("bamboo") => "bamboo_wood",
        PlateKind::Everything if block.contains("crimson") || block.contains("warped") => {
            "nether_wood"
        }
        PlateKind::Everything => "wooden",
    };
    let suffix = if pressed { "on" } else { "off" };
    format!("minecraft:block.{family}_pressure_plate.click_{suffix}")
}

/// `updateNeighbours`: six-neighbour updates around the plate, then around the block below.
fn update_neighbours(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
    let block = block_id(state);
    updater::update_neighbors_at(world, pos, block, None);
    updater::update_neighbors_at(world, relative(pos, Direction::Down), block, None);
}

/// `checkPressed(entity, level, pos, state, oldSignal)`; see the module documentation.
fn check_pressed(
    world: &mut dyn BlockWorld,
    kind: PlateKind,
    plate_state: u16,
    plate_pos: BlockPos,
    signal_before: i32,
    triggering_entity: Option<EntityRef>,
) {
    let measured_signal = signal_strength(world.as_dyn(), kind, plate_pos);
    let was_on_before = signal_before > 0;
    let is_on_now = measured_signal > 0;
    let level_changed = signal_before != measured_signal;
    if level_changed {
        let updated_state = set_signal_for_state(kind, plate_state, measured_signal);
        world.set_block_default(plate_pos, updated_state, UpdateFlags::CLIENTS);
        update_neighbours(world, updated_state, plate_pos);
    }
    let on_off_switched = is_on_now != was_on_before;
    if on_off_switched {
        announce_transition(
            world,
            kind,
            plate_state,
            plate_pos,
            is_on_now,
            triggering_entity,
        );
    }
    if is_on_now {
        schedule_block_tick(world, plate_pos, plate_state, pressed_time(kind));
    }
}

/// A plate transition's click sound, then its game event.
fn announce_transition(
    world: &mut dyn BlockWorld,
    kind: PlateKind,
    plate_state: u16,
    plate_pos: BlockPos,
    now_on: bool,
    triggering_entity: Option<EntityRef>,
) {
    let click_name = click_sound(kind, plate_state, now_on);
    play_sound(
        world,
        plate_pos,
        &click_name,
        SoundSource::Blocks,
        1.0,
        1.0,
        None,
    );
    let posted_event = if now_on {
        GameEvent::BLOCK_ACTIVATE
    } else {
        GameEvent::BLOCK_DEACTIVATE
    };
    let event_context =
        triggering_entity.map_or_else(GameEventContext::default, GameEventContext::of);
    world.post_game_event(posted_event, block_center(plate_pos), &event_context);
}

/// `BasePressurePlateBlock.entityInside`: an unpowered plate checks whether it is pressed.
pub fn entity_inside(
    world: &mut dyn BlockWorld,
    kind: PlateKind,
    state: u16,
    pos: BlockPos,
    entity: EntityRef,
    collector: &mut InsideEffectCollector,
) {
    let _ = collector;
    let signal = signal_for_state(kind, state);
    if signal == 0 {
        check_pressed(world, kind, state, pos, signal, Some(entity));
    }
}

/// `BasePressurePlateBlock.tick`: the scheduled re-check of a pressed plate.
pub fn tick(world: &mut dyn BlockWorld, kind: PlateKind, state: u16, pos: BlockPos) {
    let signal = signal_for_state(kind, state);
    if signal > 0 {
        check_pressed(world, kind, state, pos, signal, None);
    }
}

/// `isSignalSource`: always.
pub fn is_signal_source(kind: PlateKind, state: u16) -> bool {
    let _ = (kind, state);
    true
}

/// `getSignal`: the plate's power.
pub fn signal(kind: PlateKind, state: u16, direction: Direction) -> i32 {
    let _ = direction;
    signal_for_state(kind, state)
}

/// `getDirectSignal`: the power up (into the block below).
pub fn direct_signal(kind: PlateKind, state: u16, direction: Direction) -> i32 {
    if direction == Direction::Up {
        signal_for_state(kind, state)
    } else {
        0
    }
}

/// `affectNeighborsAfterRemoval`: a powered plate tells its neighbours and the block below,
/// unless a piston moved it.
pub fn affect_neighbors_after_removal(
    world: &mut dyn BlockWorld,
    kind: PlateKind,
    old_state: u16,
    pos: BlockPos,
    moved_by_piston: bool,
) {
    if !moved_by_piston && signal_for_state(kind, old_state) > 0 {
        update_neighbours(world, old_state, pos);
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use plank_types::Vec3;

    use super::*;
    use crate::entity::add_fresh_entity;
    use crate::entity::item::SpawnSpec;
    use crate::redstone::interact::testing::{clear_events, p, s, sound_names};
    use crate::world::PlayerFacts;
    use crate::world::memory::MemoryWorld;
    use crate::world::ticks::TickKind;
    use crate::world::ticks::has_scheduled_tick;

    /// A stone item record at `pos` (its id from the world's allocator).
    pub(crate) fn item_at(world: &mut MemoryWorld, pos: Vec3) -> i32 {
        let id = world.context().entity_ids.next();
        let stack = plank_items::ItemStack::of(
            plank_items::ItemId::from_name("minecraft:stone").unwrap(),
            1,
        );
        let spawn = SpawnSpec {
            pos: [pos.x, pos.y, pos.z],
            motion: [0.0; 3],
            pickup_delay: 10,
            thrower: None,
        };
        let entity: Entity = crate::entity::item::new_entity(
            id,
            0x5000 + u128::from(id.unsigned_abs()),
            stack,
            &spawn,
            0.0,
        );
        add_fresh_entity(world, entity)
    }

    fn plate_world(name: &str) -> (MemoryWorld, BlockPos, PlateKind) {
        let mut world = MemoryWorld::new();
        let pos = p(0, 64, 0);
        world.put(p(0, 63, 0), s("stone"));
        world.put(pos, s(name));
        let kind = match crate::blocks::reactor::reactor(s(name)) {
            crate::blocks::reactor::Reactor::PressurePlate(kind) => kind,
            other => panic!("{name}: {other:?}"),
        };
        (world, pos, kind)
    }

    fn press(world: &mut MemoryWorld, kind: PlateKind, pos: BlockPos) {
        let state = world.state(pos);
        let mut collector = InsideEffectCollector::new();
        entity_inside(
            world,
            kind,
            state,
            pos,
            EntityRef::Stored(0),
            &mut collector,
        );
    }

    fn retick(world: &mut MemoryWorld, kind: PlateKind, pos: BlockPos) {
        let state = world.state(pos);
        tick(world, kind, state, pos);
    }

    /// D39: a wooden plate counts items and players; a spectator does not press it.
    #[test]
    fn wooden_plate_items_and_players() {
        let (mut world, pos, kind) = plate_world("oak_pressure_plate");
        assert_eq!(kind, PlateKind::Everything);
        press(&mut world, kind, pos);
        assert_eq!(signal_for_state(kind, world.state(pos)), 0, "nothing on it");
        let item = item_at(&mut world, Vec3::new(0.5, 64.0, 0.5));
        press(&mut world, kind, pos);
        assert_eq!(signal_for_state(kind, world.state(pos)), 15);
        assert_eq!(
            sound_names(&world),
            ["minecraft:block.wooden_pressure_plate.click_on"]
        );
        assert!(has_scheduled_tick(
            &world,
            TickKind::Block,
            pos,
            block_id(world.state(pos))
        ));
        // The item leaves: the re-check releases it.
        crate::entity::remove_entity(&mut world, item, crate::entity::RemovalReason::Discarded);
        clear_events(&mut world);
        retick(&mut world, kind, pos);
        assert_eq!(signal_for_state(kind, world.state(pos)), 0);
        assert_eq!(
            sound_names(&world),
            ["minecraft:block.wooden_pressure_plate.click_off"]
        );
        // A player presses it; a spectator does not.
        let mut spectator = PlayerFacts::standing(40, Vec3::new(0.5, 64.0, 0.5));
        spectator.spectator = true;
        world.add_player(spectator);
        press(&mut world, kind, pos);
        assert_eq!(signal_for_state(kind, world.state(pos)), 0);
        world.add_player(PlayerFacts::standing(41, Vec3::new(0.2, 64.0, 0.2)));
        press(&mut world, kind, pos);
        assert_eq!(signal_for_state(kind, world.state(pos)), 15);
        assert_eq!(direct_signal(kind, world.state(pos), Direction::Up), 15);
        assert_eq!(direct_signal(kind, world.state(pos), Direction::North), 0);
    }

    /// GX: a press posts `block_activate` with the entity on the plate as source; the release
    /// noticed by the re-check posts `block_deactivate` with no source.
    #[test]
    fn plate_posts_activate_and_deactivate() {
        let (mut world, pos, kind) = plate_world("oak_pressure_plate");
        world.listen(pos, 16);
        let item = item_at(&mut world, Vec3::new(0.5, 64.0, 0.5));
        let state = world.state(pos);
        let mut collector = InsideEffectCollector::new();
        entity_inside(
            &mut world,
            kind,
            state,
            pos,
            EntityRef::Stored(item),
            &mut collector,
        );
        let events = world.take_game_events();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].event, GameEvent::BLOCK_ACTIVATE);
        assert_eq!(events[0].origin, Vec3::new(0.5, 64.5, 0.5));
        assert_eq!(events[0].context.source, Some(EntityRef::Stored(item)));
        crate::entity::remove_entity(&mut world, item, crate::entity::RemovalReason::Discarded);
        retick(&mut world, kind, pos);
        let events = world.take_game_events();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].event, GameEvent::BLOCK_DEACTIVATE);
        assert_eq!(events[0].context, GameEventContext::default());
    }

    /// D39: a stone plate ignores items and is pressed by players (living entities).
    #[test]
    fn stone_plate_living_only() {
        let (mut world, pos, kind) = plate_world("stone_pressure_plate");
        assert_eq!(kind, PlateKind::Mobs);
        item_at(&mut world, Vec3::new(0.5, 64.0, 0.5));
        press(&mut world, kind, pos);
        assert_eq!(signal_for_state(kind, world.state(pos)), 0);
        assert!(sound_names(&world).is_empty());
        world.add_player(PlayerFacts::standing(41, Vec3::new(0.5, 64.0, 0.5)));
        press(&mut world, kind, pos);
        assert_eq!(signal_for_state(kind, world.state(pos)), 15);
        assert_eq!(
            sound_names(&world),
            ["minecraft:block.stone_pressure_plate.click_on"]
        );
    }

    /// D39: the weighted plates' `ceil(min(n, max) / max × 15)`, through the touch box.
    #[test]
    fn weighted_plate_counts() {
        for (n, light, heavy) in [
            (0, 0, 0),
            (1, 1, 1),
            (2, 2, 1),
            (14, 14, 2),
            (15, 15, 2),
            (16, 15, 2),
            (11, 11, 2),
            (100, 15, 10),
            (150, 15, 15),
            (200, 15, 15),
        ] {
            assert_eq!(weighted_signal(n, 15), light, "light {n}");
            assert_eq!(weighted_signal(n, 150), heavy, "heavy {n}");
        }
        let (mut world, pos, kind) = plate_world("light_weighted_pressure_plate");
        for _ in 0..3 {
            item_at(&mut world, Vec3::new(0.5, 64.0, 0.5));
        }
        // Outside the touch box (beyond 15/16 on X): not counted.
        item_at(&mut world, Vec3::new(1.2, 64.0, 0.5));
        press(&mut world, kind, pos);
        assert_eq!(
            world.state(pos),
            with_int(s("light_weighted_pressure_plate"), "power", 3)
        );
        assert_eq!(
            sound_names(&world),
            ["minecraft:block.metal_pressure_plate.click_on"]
        );
        // A pressed plate ignores `entity_inside`; its re-check follows the count.
        item_at(&mut world, Vec3::new(0.5, 64.0, 0.5));
        press(&mut world, kind, pos);
        assert_eq!(signal_for_state(kind, world.state(pos)), 3);
        retick(&mut world, kind, pos);
        assert_eq!(signal_for_state(kind, world.state(pos)), 4);
    }

    /// D39: plain plates re-check after 20 ticks, weighted ones after 10; the world's
    /// scheduled tick releases the plate once the entity is gone.
    #[test]
    fn plate_timings_20_10() {
        assert_eq!(pressed_time(PlateKind::Everything), 20);
        assert_eq!(pressed_time(PlateKind::Mobs), 20);
        assert_eq!(pressed_time(PlateKind::Light), 10);
        assert_eq!(pressed_time(PlateKind::Heavy), 10);
        for (name, delay) in [
            ("oak_pressure_plate", 20),
            ("heavy_weighted_pressure_plate", 10),
        ] {
            let (mut world, pos, kind) = plate_world(name);
            let item = item_at(&mut world, Vec3::new(0.5, 64.0, 0.5));
            press(&mut world, kind, pos);
            assert!(signal_for_state(kind, world.state(pos)) > 0);
            crate::entity::remove_entity(&mut world, item, crate::entity::RemovalReason::Discarded);
            world.step(u32::try_from(delay - 1).unwrap());
            assert!(signal_for_state(kind, world.state(pos)) > 0, "{name} early");
            world.step(1);
            assert_eq!(
                signal_for_state(kind, world.state(pos)),
                0,
                "{name} at {delay}"
            );
        }
    }

    /// The record a stored `name` at `pos` with the keys of `extra` decodes into, added to
    /// `world`.
    pub(crate) fn stored_at(
        world: &mut MemoryWorld,
        name: &str,
        pos: Vec3,
        extra: &plank_nbt::Compound,
    ) -> i32 {
        use crate::entity::nbt::{Decoded, decode};
        use plank_nbt::Tag;

        let mut stored = plank_nbt::Compound::new().with("id", name).with(
            "Pos",
            Tag::List(vec![
                Tag::Double(pos.x),
                Tag::Double(pos.y),
                Tag::Double(pos.z),
            ]),
        );
        for (key, value) in extra.iter() {
            stored.insert(key, value.clone());
        }
        let Decoded::Record(mut record) = decode(&stored) else {
            panic!("{name} decodes into a record");
        };
        record.base.id = world.context().entity_ids.next();
        add_fresh_entity(world, *record)
    }

    /// Every stored entity that ignores block triggers, added at `pos`.
    pub(crate) fn non_triggering(world: &mut MemoryWorld, pos: Vec3) -> Vec<i32> {
        let none = plank_nbt::Compound::new();
        let marker_stand = plank_nbt::Compound::new().with("Marker", true);
        let mut ids: Vec<i32> = [
            "minecraft:block_display",
            "minecraft:item_display",
            "minecraft:text_display",
            "minecraft:interaction",
            "minecraft:marker",
            "minecraft:ominous_item_spawner",
        ]
        .into_iter()
        .map(|name| stored_at(world, name, pos, &none))
        .collect();
        ids.push(stored_at(
            world,
            "minecraft:armor_stand",
            pos,
            &marker_stand,
        ));
        ids.push(world.add_mob("minecraft:bat", pos));
        ids
    }

    /// Displays, interactions, markers, marker stands, bats and ominous item spawners never
    /// press a plate and are not counted by a weighted one.
    #[test]
    fn plates_ignore_entities_that_ignore_block_triggers() {
        for name in [
            "oak_pressure_plate",
            "stone_pressure_plate",
            "light_weighted_pressure_plate",
        ] {
            let (mut world, pos, kind) = plate_world(name);
            let ids = non_triggering(&mut world, Vec3::new(0.5, 64.0, 0.5));
            for id in ids {
                let state = world.state(pos);
                let mut collector = InsideEffectCollector::new();
                entity_inside(
                    &mut world,
                    kind,
                    state,
                    pos,
                    EntityRef::Stored(id),
                    &mut collector,
                );
            }
            assert_eq!(signal_for_state(kind, world.state(pos)), 0, "{name}");
        }
        let (mut world, pos, kind) = plate_world("light_weighted_pressure_plate");
        non_triggering(&mut world, Vec3::new(0.5, 64.0, 0.5));
        item_at(&mut world, Vec3::new(0.5, 64.0, 0.5));
        press(&mut world, kind, pos);
        assert_eq!(
            signal_for_state(kind, world.state(pos)),
            1,
            "the item alone"
        );
    }
}
