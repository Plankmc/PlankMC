//! Blocks that move or are broken by the entities on them (M10 design D40).
//!
//! * `Block.pushEntitiesUp` ([`push_entities_up`]): a block whose collision shape grows
//!   (farmland turning into dirt, a snow layer gaining a layer, mud becoming clay, the
//!   composter) lifts the entities in the grown part: the part of the new shape the old one
//!   does not cover finds the entities by its bounds, and each is moved up by one block less
//!   how far its box, raised by one block, can fall back onto that part (`teleportRelative`,
//!   with no collision). A player's lift is a request to the application
//!   ([`EntityEvent::PlayerTeleportRelative`]).
//! * Farmland trampling ([`farmland_fall_on`]): a fall onto farmland draws `nextFloat` from the
//!   level random; below the distance less 0.5, a living entity (a player, or any with
//!   `mob_griefing`) whose `width² × height` exceeds 0.512 turns it into dirt (lifting the
//!   entities, flags 3).
//! * Turtle egg trampling ([`turtle_egg_step_on`], [`turtle_egg_fall_on`]): stepping (not
//!   carefully) breaks an egg one time in 100, falling one time in 3, for a living entity (a
//!   player, or any with `mob_griefing`): a turtle or a bat never breaks eggs by stepping and
//!   a zombie never by falling: the break sound (0.7, `0.9 + 0.2 × nextFloat`), then one egg
//!   less (flags 2, level event 2001) or the block destroyed without drops.
//!
//! The fall damage itself stays the base `fallOn` (the caller's).

use plank_data::shapes::Aabb;
use plank_types::{BlockPos, Vec3};

use crate::blocks::families::state::{get_int, name, with_int};
use crate::entity::EntityRef;
use crate::entity::events::EntityEvent;
use crate::entity::index::IndexEntry;
use crate::entity::physics::collide::{Colliders, perform_collisions};
use crate::entity::physics::inside::ContactBody;
use crate::entity::physics::shapes::{CollisionContext, collision_shape_for};
use crate::loot::random::RandomSource;
use crate::piston::entities::box_of;
use crate::world::events::SoundSource;
use crate::world::flags::{UPDATE_LIMIT, UpdateFlags};
use crate::world::{BlockWorld, destroy_block};

/// The cells of `new` (relative boxes) that `old` does not cover
/// (`Shapes.joinUnoptimized(old, new, ONLY_SECOND)`), as absolute boxes at `pos`.
fn grown_part(old: &[Aabb], new: &[Aabb], pos: BlockPos) -> Vec<Aabb> {
    let coords = [0, 1, 2].map(|axis| {
        let mut values: Vec<f64> = old
            .iter()
            .chain(new)
            .flat_map(|b| [b[axis], b[axis + 3]])
            .collect();
        values.sort_by(f64::total_cmp);
        values.dedup();
        values
    });
    let covers = |boxes: &[Aabb], centre: [f64; 3]| {
        boxes
            .iter()
            .any(|b| (0..3).all(|a| b[a] < centre[a] && centre[a] < b[a + 3]))
    };
    let origin = [f64::from(pos.x), f64::from(pos.y), f64::from(pos.z)];
    let mut cells = Vec::new();
    for x in coords[0].windows(2) {
        for y in coords[1].windows(2) {
            for z in coords[2].windows(2) {
                let centre = [
                    f64::midpoint(x[0], x[1]),
                    f64::midpoint(y[0], y[1]),
                    f64::midpoint(z[0], z[1]),
                ];
                if covers(new, centre) && !covers(old, centre) {
                    cells.push([
                        x[0] + origin[0],
                        y[0] + origin[1],
                        z[0] + origin[2],
                        x[1] + origin[0],
                        y[1] + origin[1],
                        z[1] + origin[2],
                    ]);
                }
            }
        }
    }
    cells
}

/// The bounds of a non-empty list of boxes.
fn bounds(boxes: &[Aabb]) -> Aabb {
    boxes.iter().skip(1).fold(boxes[0], |a, b| {
        [
            a[0].min(b[0]),
            a[1].min(b[1]),
            a[2].min(b[2]),
            a[3].max(b[3]),
            a[4].max(b[4]),
            a[5].max(b[5]),
        ]
    })
}

/// `Block.pushEntitiesUp(old_state, new_state, level, pos)`: lifts the entities the new
/// shape's grown part intersects; returns `new_state` (vanilla's result).
pub fn push_entities_up(
    world: &mut dyn BlockWorld,
    old_state: u16,
    new_state: u16,
    pos: BlockPos,
) -> u16 {
    let empty = CollisionContext::empty();
    let old = collision_shape_for(world.as_dyn(), old_state, pos, &empty).into_owned();
    let new = collision_shape_for(world.as_dyn(), new_state, pos, &empty).into_owned();
    let grown = grown_part(&old, &new, pos);
    if grown.is_empty() {
        return new_state;
    }
    let area = bounds(&grown);
    let entries = world.context_ref().entities.query(&area, |_| true);
    let colliders = Colliders {
        boxes: grown,
        voxels: Vec::new(),
    };
    for entry in entries {
        let Some(aabb) = box_of(world.as_dyn(), entry) else {
            continue;
        };
        let raised = [
            aabb[0],
            aabb[1] + 1.0,
            aabb[2],
            aabb[3],
            aabb[4] + 1.0,
            aabb[5],
        ];
        let offset = perform_collisions(Vec3::new(0.0, -1.0, 0.0), &raised, &colliders).y;
        teleport_relative(world, entry, Vec3::new(0.0, 1.0 + offset, 0.0));
    }
    new_state
}

/// `Entity.teleportRelative(delta)`: a stored entity's position moves (no collision); a
/// player's is a request to the application.
fn teleport_relative(world: &mut dyn BlockWorld, entry: IndexEntry, delta: Vec3) {
    match entry {
        IndexEntry::Entity(id) => {
            if let Some(entity) = world.context().entities.get_mut(id) {
                let pos = entity.base.pos;
                entity.base.pos = Vec3::new(pos.x + delta.x, pos.y + delta.y, pos.z + delta.z);
                entity.base.forget_known_position();
            }
            world.context().entities.moved(id);
        }
        IndexEntry::Player(id) => world
            .context()
            .events
            .entities
            .push(EntityEvent::PlayerTeleportRelative { target: id, delta }),
    }
}

/// The contact body of `entity` (box, living, sneaking).
fn body_of(world: &dyn BlockWorld, entity: EntityRef) -> Option<ContactBody> {
    match entity {
        EntityRef::Stored(id) => ContactBody::of_stored(world, id),
        EntityRef::Player(id) => world
            .players()
            .iter()
            .find(|p| p.entity_id == id)
            .map(ContactBody::of_player),
    }
}

/// A living entity that may break `pos` by moving: a player outside the spawn protection
/// (`mayInteract`), or any other living entity with `mob_griefing` (`FarmlandBlock.fallOn`,
/// `TurtleEggBlock.canDestroyEgg`).
fn griefs(world: &dyn BlockWorld, entity: EntityRef, body: &ContactBody, pos: BlockPos) -> bool {
    if !body.living {
        return false;
    }
    if entity.is_player() {
        return body
            .spawn_protection
            .is_none_or(|protection| !protection.protects(pos));
    }
    world.context_ref().rules.mob_griefing
}

/// `FarmlandBlock.fallOn`'s trampling (the damage is the base `fallOn`'s); see the module
/// documentation.
pub fn farmland_fall_on(
    world: &mut dyn BlockWorld,
    state: u16,
    farmland: BlockPos,
    faller: EntityRef,
    fall_distance: f64,
) {
    let draw = world.context().random.next_float();
    let tramples = f64::from(draw) < fall_distance - 0.5;
    if !tramples {
        return;
    }
    let Some(body) = body_of(world.as_dyn(), faller) else {
        return;
    };
    if griefs(world.as_dyn(), faller, &body, farmland)
        && body.width * body.width * body.height > 0.512
    {
        let flags = crate::world::game_event::SourceFlags {
            spectator: false,
            stepping_carefully: body.sneaking,
            dampens_vibrations: false,
        };
        turn_to_dirt(world, state, farmland, Some((faller, flags)));
    }
}

/// `FarmlandBlock.turnToBaseBlock`: dirt (the entities lifted), flags 3, then a `BLOCK_CHANGE`
/// game event with the new state (the source entity of a trampling, none of a random tick).
pub fn turn_to_dirt(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    source: Option<(EntityRef, crate::world::game_event::SourceFlags)>,
) {
    let Some(dirt) = plank_data::default_state!("minecraft:dirt") else {
        return;
    };
    let dirt = push_entities_up(world, state, dirt, pos);
    world.set_block_default(pos, dirt, UpdateFlags::ALL);
    let context = source.map_or_else(
        || crate::world::game_event::GameEventContext::of_state(dirt),
        |(entity, flags)| {
            crate::world::game_event::GameEventContext::of_entity_and_state(entity, dirt)
                .with_flags(flags)
        },
    );
    crate::world::game_event::post_game_event(
        world,
        crate::world::game_event::GameEvent::BLOCK_CHANGE,
        crate::world::game_event::block_center(pos),
        &context,
    );
}

/// `TurtleEggBlock.stepOn`: one time in 100, unless the entity steps carefully or is a
/// turtle or a bat.
pub fn turtle_egg_step_on(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    entity: EntityRef,
) {
    let careful = match entity {
        EntityRef::Player(id) => world
            .players()
            .iter()
            .any(|p| p.entity_id == id && p.sneaking),
        EntityRef::Stored(_) => false,
    };
    if !careful && !is_turtle_or_bat(world.as_dyn(), entity) {
        destroy_egg(world, state, pos, entity, 100);
    }
}

/// `TurtleEggBlock.fallOn`'s trampling: one time in 3 (the damage is the base `fallOn`'s),
/// never for a zombie.
pub fn turtle_egg_fall_on(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    entity: EntityRef,
) {
    if !is_zombie(world.as_dyn(), entity) {
        destroy_egg(world, state, pos, entity, 3);
    }
}

/// The `minecraft:entity_type` name of a stored entity (`None` for a player or an unknown id).
fn entity_type_name(world: &dyn BlockWorld, entity: EntityRef) -> Option<&'static str> {
    let EntityRef::Stored(id) = entity else {
        return None;
    };
    let type_id = world.context_ref().entities.get(id)?.base.type_id;
    crate::entity::types::type_name(type_id)
}

/// `entity instanceof Turtle || entity instanceof Bat`: never breaks eggs.
fn is_turtle_or_bat(world: &dyn BlockWorld, entity: EntityRef) -> bool {
    matches!(
        entity_type_name(world, entity),
        Some("minecraft:turtle" | "minecraft:bat")
    )
}

/// `entity instanceof Zombie` (the zombie, husk, drowned, zombie villager, zombified piglin
/// and frostbite): never tramples eggs by falling.
fn is_zombie(world: &dyn BlockWorld, entity: EntityRef) -> bool {
    entity_type_name(world, entity)
        .and_then(crate::entity::types::type_id)
        .is_some_and(crate::entity::types::is_zombie)
}

/// `destroyEgg(level, state, pos, entity, chance)`: the entity may break eggs, then the draw.
fn destroy_egg(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    entity: EntityRef,
    chance: i32,
) {
    if name(state) != "minecraft:turtle_egg" {
        return;
    }
    let Some(body) = body_of(world.as_dyn(), entity) else {
        return;
    };
    if !griefs(world.as_dyn(), entity, &body, pos) {
        return;
    }
    if world.context().random.next_int_bounded(chance) == 0 {
        decrease_eggs(world, state, pos, body.silent);
    }
}

/// `decreaseEggs`: the break sound, then one egg less or the block destroyed (no drops).
pub(crate) fn decrease_eggs(world: &mut dyn BlockWorld, state: u16, pos: BlockPos, silent: bool) {
    let pitch = 0.9 + world.context().random.next_float() * 0.2;
    crate::redstone::interact::play_sound(
        world,
        pos,
        "minecraft:entity.turtle.egg_break",
        SoundSource::Blocks,
        0.7,
        pitch,
        None,
    );
    let egg_count = get_int(state, "eggs").unwrap_or(1);
    if egg_count <= 1 {
        destroy_block(world, pos, false, None, UPDATE_LIMIT);
        return;
    }
    let one_fewer = with_int(state, "eggs", egg_count - 1);
    world.set_block_default(pos, one_fewer, UpdateFlags::CLIENTS);
    // One egg is gone though the block stays: the clutch as it was.
    crate::world::game_event::post_game_event(
        world,
        crate::world::game_event::GameEvent::BLOCK_DESTROY,
        crate::world::game_event::block_center(pos),
        &crate::world::game_event::GameEventContext::of_state(state),
    );
    crate::world::destroy_particles_event(world, silent, pos, state);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::blocks::families::state::get_int;
    use crate::redstone::interact::testing::{p, s, sound_names, sw};
    use crate::redstone::plate::tests::item_at;
    use crate::world::PlayerFacts;
    use crate::world::memory::MemoryWorld;

    fn y_of(world: &MemoryWorld, id: i32) -> f64 {
        world.context_ref().entities.get(id).unwrap().base.pos.y
    }

    /// D40: farmland to dirt lifts an item and a player by 1/16; a snow layer gaining a layer
    /// lifts by 2/16; a composter level lifts what is inside its bowl by its floor's rise.
    #[test]
    fn push_up_farmland_snow_composter() {
        let mut world = MemoryWorld::new();
        let farmland = p(0, 64, 0);
        world.put(farmland, s("farmland"));
        let item = item_at(&mut world, Vec3::new(0.5, 64.9375, 0.5));
        world.add_player(PlayerFacts::standing(9, Vec3::new(0.3, 64.9375, 0.3)));
        let above = item_at(&mut world, Vec3::new(0.5, 66.0, 0.5));
        let dirt = push_entities_up(&mut world, s("farmland"), s("dirt"), farmland);
        assert_eq!(dirt, s("dirt"));
        assert!((y_of(&world, item) - 65.0).abs() < 1e-9);
        assert!(
            (y_of(&world, above) - 66.0).abs() < 1e-9,
            "not in the grown part"
        );
        let lifts: Vec<Vec3> = world
            .context_ref()
            .events
            .entities
            .events()
            .iter()
            .filter_map(|e| match e {
                EntityEvent::PlayerTeleportRelative { target: 9, delta } => Some(*delta),
                _ => None,
            })
            .collect();
        assert_eq!(lifts.len(), 1);
        assert!((lifts[0].y - 0.0625).abs() < 1e-9 && lifts[0].x == 0.0);

        // Snow: two layers (collision 2/16) to three (4/16).
        let mut world = MemoryWorld::new();
        let snow = p(0, 64, 0);
        let two = sw("snow", &[("layers", "2")]);
        let three = sw("snow", &[("layers", "3")]);
        world.put(snow, two);
        let item = item_at(&mut world, Vec3::new(0.5, 64.125, 0.5));
        push_entities_up(&mut world, two, three, snow);
        assert!((y_of(&world, item) - 64.25).abs() < 1e-9);

        // Composter: 26.3's collision shape is the same at every level (the probe's table),
        // so a level more lifts nothing.
        let mut world = MemoryWorld::new();
        let composter = p(0, 64, 0);
        let empty = sw("composter", &[("level", "0")]);
        let one = sw("composter", &[("level", "1")]);
        world.put(composter, empty);
        let item = item_at(&mut world, Vec3::new(0.5, 64.125, 0.5));
        push_entities_up(&mut world, empty, one, composter);
        assert!((y_of(&world, item) - 64.125).abs() < 1e-9);
        // Nothing grows: nothing moves.
        assert_eq!(push_entities_up(&mut world, one, one, composter), one);
    }

    /// D40: farmland trampling needs a living entity (a player always, others with
    /// `mob_griefing`) big enough and a draw below the distance less 0.5.
    #[test]
    fn farmland_trample_rules() {
        let mut world = MemoryWorld::new();
        let pos = p(0, 64, 0);
        world.put(pos, s("farmland"));
        world.add_player(PlayerFacts::standing(9, Vec3::new(0.5, 64.9375, 0.5)));
        // An item never tramples (not living), but the draw is made.
        let item = item_at(&mut world, Vec3::new(0.5, 64.9375, 0.5));
        let before = world.context_ref().random.clone();
        farmland_fall_on(
            &mut world,
            s("farmland"),
            pos,
            EntityRef::Stored(item),
            10.0,
        );
        assert_eq!(world.state(pos), s("farmland"));
        assert_ne!(world.context_ref().random, before);
        // A fall of 0.5 or less never tramples.
        farmland_fall_on(&mut world, s("farmland"), pos, EntityRef::Player(9), 0.5);
        assert_eq!(world.state(pos), s("farmland"));
        // A long fall always does (the draw is below 1).
        farmland_fall_on(&mut world, s("farmland"), pos, EntityRef::Player(9), 1.5);
        assert_eq!(world.state(pos), s("dirt"));
        // The player is lifted out of the dirt.
        assert!(
            world
                .context_ref()
                .events
                .entities
                .events()
                .iter()
                .any(|e| matches!(e, EntityEvent::PlayerTeleportRelative { target: 9, .. }))
        );
    }

    /// `FarmlandBlock.turnToBaseBlock` posts `BLOCK_CHANGE` with the dirt state and the falling
    /// entity as its source.
    #[test]
    fn farmland_trample_posts_the_block_change_vibration() {
        use crate::world::game_event::{GameEvent, block_center};

        let mut world = MemoryWorld::new();
        let pos = p(0, 64, 0);
        world.put(pos, s("farmland"));
        world.add_player(PlayerFacts::standing(9, Vec3::new(0.5, 64.9375, 0.5)));
        world.listen(pos, 16);
        farmland_fall_on(&mut world, s("farmland"), pos, EntityRef::Player(9), 1.5);
        assert_eq!(world.state(pos), s("dirt"));
        let posts = world.take_game_events();
        assert_eq!(posts.len(), 1, "{posts:?}");
        assert_eq!(posts[0].event, GameEvent::BLOCK_CHANGE);
        assert_eq!(posts[0].origin, block_center(pos));
        assert_eq!(posts[0].context.affected_state, Some(s("dirt")));
        assert_eq!(posts[0].context.source, Some(EntityRef::Player(9)));
    }

    /// `FarmlandBlock.fallOn` asks `mayInteract` for a player: inside the spawn protection
    /// (radius 16 around the spawn, an op exempt, no exemption for a mob) the farmland is
    /// not trampled; `TurtleEggBlock.canDestroyEgg` has the same player rule.
    #[test]
    fn farmland_and_turtle_eggs_honour_spawn_protection() {
        let protection = crate::interaction::rules::SpawnProtection {
            spawn: p(0, 64, 0),
            radius: 16,
            any_ops: true,
            is_op: false,
            in_spawn_dimension: true,
        };
        let mut world = MemoryWorld::new();
        let pos = p(0, 64, 0);
        world.put(pos, s("farmland"));
        let mut protected = PlayerFacts::standing(9, Vec3::new(0.5, 64.9375, 0.5));
        protected.spawn_protection = Some(protection);
        world.add_player(protected);
        farmland_fall_on(&mut world, s("farmland"), pos, EntityRef::Player(9), 1.5);
        assert_eq!(world.state(pos), s("farmland"), "protected farmland stays");

        // The same player as an op is not protected.
        let mut world = MemoryWorld::new();
        world.put(pos, s("farmland"));
        let mut op = PlayerFacts::standing(9, Vec3::new(0.5, 64.9375, 0.5));
        op.spawn_protection = Some(crate::interaction::rules::SpawnProtection {
            is_op: true,
            ..protection
        });
        world.add_player(op);
        farmland_fall_on(&mut world, s("farmland"), pos, EntityRef::Player(9), 1.5);
        assert_eq!(world.state(pos), s("dirt"));

        // Turtle eggs: a protected player's fall leaves them; an unprotected one breaks one.
        for (protected, left) in [(true, true), (false, false)] {
            let mut world = MemoryWorld::new();
            let egg = sw("turtle_egg", &[("eggs", "1")]);
            world.put(pos, egg);
            let mut player = PlayerFacts::standing(9, Vec3::new(0.5, 64.4375, 0.5));
            player.spawn_protection = protected.then_some(protection);
            world.add_player(player);
            // Falling breaks one time in three: three falls with any draw can still miss, so
            // a long sequence of falls pins both sides (the draw is the level random).
            for _ in 0..200 {
                if world.state(pos) != egg {
                    break;
                }
                turtle_egg_fall_on(&mut world, egg, pos, EntityRef::Player(9));
            }
            assert_eq!(world.state(pos) != egg, !left);
        }
    }

    /// D40: turtle eggs: a player falling breaks one egg one time in 3 (the draw decides),
    /// a sneaking player stepping never; the last egg destroys the block.
    #[test]
    fn turtle_egg_trample() {
        let mut world = MemoryWorld::new();
        let pos = p(0, 64, 0);
        let eggs = sw("turtle_egg", &[("eggs", "2")]);
        world.put(pos, eggs);
        let mut sneaking = PlayerFacts::standing(9, Vec3::new(0.5, 64.4375, 0.5));
        sneaking.sneaking = true;
        world.add_player(sneaking);
        for _ in 0..200 {
            let state = world.state(pos);
            turtle_egg_step_on(&mut world, state, pos, EntityRef::Player(9));
        }
        assert_eq!(world.state(pos), eggs);
        world.add_player(PlayerFacts::standing(9, Vec3::new(0.5, 64.4375, 0.5)));
        let mut falls = 0;
        while world.state(pos) == eggs {
            turtle_egg_fall_on(&mut world, eggs, pos, EntityRef::Player(9));
            falls += 1;
            assert!(falls < 100);
        }
        assert_eq!(get_int(world.state(pos), "eggs"), Some(1));
        assert_eq!(sound_names(&world), ["minecraft:entity.turtle.egg_break"]);
        while world.state(pos) != s("air") {
            let state = world.state(pos);
            turtle_egg_fall_on(&mut world, state, pos, EntityRef::Player(9));
            falls += 1;
            assert!(falls < 200);
        }
        // An item never breaks eggs.
        world.put(pos, eggs);
        let item = item_at(&mut world, Vec3::new(0.5, 64.4375, 0.5));
        for _ in 0..50 {
            turtle_egg_fall_on(&mut world, eggs, pos, EntityRef::Stored(item));
        }
        assert_eq!(world.state(pos), eggs);
    }
    #[test]
    fn losing_one_egg_sounds_first_and_posts_the_old_clutch() {
        use crate::world::events::WorldEvent;
        use crate::world::game_event::GameEvent;

        let mut world = MemoryWorld::new();
        let pos = p(0, 64, 0);
        let eggs = sw("turtle_egg", &[("eggs", "2")]);
        world.put(pos, eggs);
        world.listen(pos, 16);
        let mut replay = world.context_ref().random.clone();
        decrease_eggs(&mut world, eggs, pos, false);
        assert_eq!(get_int(world.state(pos), "eggs"), Some(1));
        let pitch = 0.9 + replay.next_float() * 0.2;
        assert_eq!(world.context_ref().random, replay);
        let first = world.context_ref().events.events().first().cloned();
        assert!(
            matches!(first, Some(WorldEvent::Sound { pitch: p, .. }) if p.to_bits() == pitch.to_bits()),
            "{first:?}"
        );
        // The smaller clutch stands before the post, and only the particles follow it.
        let events = world.context_ref().events.events();
        assert!(
            matches!(
                events.last(),
                Some(WorldEvent::LevelEvent { event: 2001, .. })
            ),
            "{events:?}"
        );
        assert_eq!(
            world.game_event_moments(),
            [(world.state(pos), events.len() - 1)]
        );
        let posts = world.take_game_events();
        assert_eq!(posts.len(), 1, "{posts:?}");
        assert_eq!(posts[0].event, GameEvent::BLOCK_DESTROY);
        assert_eq!(posts[0].context.affected_state, Some(eggs));
    }
}
