//! Respawn anchors (M10 design D32): charging with glowstone (the charge sound), setting the
//! spawn where vanilla allows it, and in the overworld a charged anchor's use explodes (power
//! 5, fire, through [`crate::world::explosion`]).
//!
//! * `useItemOn` with glowstone below 4 charges adds one (`charges + 1` with flags 3, the
//!   `block.respawn_anchor.charge` sound at the centre, one glowstone used unless creative).
//!   A main-hand click without glowstone is passed on when the off hand holds it
//!   ([`leaves_to_off_hand`]), so the off hand's click charges.
//! * `useWithoutItem` of an empty anchor passes. Where anchors work
//!   (`gameplay/respawn_anchor_works`: the nether) it sets the spawn
//!   ([`UseReply::SetRespawn`]; the application answers `CONSUME`, without the swing, when
//!   the spawn is already there); everywhere else (the overworld, the end) the block is
//!   removed and a fire explosion of power 5 goes off at its centre with the
//!   `bad_respawn_point` source, decaying drops when `block_explosion_drop_decay` is on.
//!   Water that would flow into the anchor's cell (a horizontal neighbour or water above)
//!   gives that cell water's blast resistance, as vanilla's damage calculator does.

use plank_items::ItemStack;
use plank_types::Vec3;

use crate::blocks::families::state::{get_int, name, with_int};
use crate::blocks::sign::play_block_sound;
use crate::entity::EntityRef;
use crate::interaction::place_context::{Hand, Hit};
use crate::interaction::use_on::{
    InteractionResult, SwingSource, UseContext, UseOutcome, UseReply,
};
use crate::living::damage::DamageSource;
use crate::living::respawn::respawn_anchor_works;
use crate::world::explosion::{self, ExplosionParams};
use crate::world::flags::UpdateFlags;
use crate::world::game_event::{GameEvent, GameEventContext, block_center};
use crate::world::{BlockWorld, Direction, remove_block};

/// `RespawnAnchorBlock.MAX_CHARGES`.
pub const MAX_CHARGES: i32 = 4;
/// The explosion's power.
const EXPLOSION_POWER: f32 = 5.0;

/// Whether a main-hand click on `state` without fuel is passed on to the off hand:
/// `useItemOn` answers `PASS` when the off hand holds glowstone and the anchor takes a charge
/// (a main hand holding glowstone charges it itself).
pub fn leaves_to_off_hand(state: u16, other_hand: &ItemStack) -> bool {
    name(state) == "minecraft:respawn_anchor"
        && other_hand.item().name() == "minecraft:glowstone"
        && !other_hand.is_empty()
        && get_int(state, "charges").unwrap_or(0) < MAX_CHARGES
}

/// `RespawnAnchorBlock.useItemOn` (glowstone charges it); `None` for a click it does not
/// take.
pub fn use_item_on(
    world: &mut dyn BlockWorld,
    context: &mut UseContext<'_, '_>,
    hand: Hand,
    stack: &mut ItemStack,
    state: u16,
    hit: Hit,
) -> Option<UseOutcome> {
    let _ = hand;
    let charges = get_int(state, "charges").unwrap_or(0);
    if stack.item().name() != "minecraft:glowstone" || charges >= MAX_CHARGES {
        return None;
    }
    world.set_block_default(
        hit.pos,
        with_int(state, "charges", charges + 1),
        UpdateFlags::ALL,
    );
    play_block_sound(world, hit.pos, "minecraft:block.respawn_anchor.charge");
    world.post_game_event(
        GameEvent::BLOCK_CHANGE,
        block_center(hit.pos),
        &GameEventContext::of_entity_and_state(
            EntityRef::Player(context.placer.entity_id),
            with_int(state, "charges", charges + 1),
        ),
    );
    if !context.placer.infinite_materials() {
        stack.shrink(1);
    }
    Some(UseOutcome::of(InteractionResult::Success(
        SwingSource::Client,
    )))
}

/// `RespawnAnchorBlock.useWithoutItem` (set the spawn, or explode outside the nether);
/// `None` for a click it does not take.
pub fn use_without_item(
    world: &mut dyn BlockWorld,
    context: &mut UseContext<'_, '_>,
    state: u16,
    hit: Hit,
) -> Option<UseOutcome> {
    let _ = context;
    if name(state) != "minecraft:respawn_anchor" || get_int(state, "charges").unwrap_or(0) == 0 {
        return None;
    }
    let result = InteractionResult::Success(SwingSource::Server);
    if respawn_anchor_works(world.context_ref().environment.dimension) {
        return Some(UseOutcome {
            result,
            replies: vec![UseReply::SetRespawn {
                pos: hit.pos,
                anchor: true,
            }],
        });
    }
    explode(world, hit.pos);
    Some(UseOutcome::of(result))
}

/// `RespawnAnchorBlock.explode`: the block removed, then a fire explosion of power 5 at its
/// centre; when water would flow into the vacated cell (a horizontal neighbour or water
/// above), that cell resists the blast like water.
pub fn explode(world: &mut dyn BlockWorld, pos: plank_types::BlockPos) {
    remove_block(world, pos, false);
    let resistance =
        water_resists_blast(world, pos).then_some(crate::world::explosion::FLUID_RESISTANCE);
    bad_respawn_point_explosion_at(world, pos, resistance);
}

/// Whether water would flow into the cell of `pos`: a horizontal neighbour that would flow
/// there, or water above. The anchor's cell then resists the blast like water.
fn water_resists_blast(world: &dyn BlockWorld, pos: plank_types::BlockPos) -> bool {
    let any_water_neighbours = [
        Direction::North,
        Direction::South,
        Direction::East,
        Direction::West,
    ]
    .into_iter()
    .any(|direction| is_water_that_would_flow(world, crate::world::relative(pos, direction)));
    any_water_neighbours
        || crate::fluids::state::fluid_state(
            world.state(crate::world::relative(pos, Direction::Up)),
        )
        .is_water()
}

/// `RespawnAnchorBlock.isWaterThatWouldFlow`: water at `pos` that would spread from there -
/// a source, or a flowing water of amount at least 2 with no water below it.
fn is_water_that_would_flow(world: &dyn BlockWorld, pos: plank_types::BlockPos) -> bool {
    let water_in = |at| crate::fluids::state::fluid_state(world.state(at));
    let fluid = water_in(pos);
    // A thin flow only spreads sideways while there is no water under it to fall into.
    fluid.is_water()
        && (fluid.is_source()
            || (fluid.amount >= 2
                && !water_in(crate::world::relative(pos, Direction::Down)).is_water()))
}

/// The explosion of a respawn block used where it does not work (an anchor outside the
/// nether, a bed outside the overworld): fire, power 5, at the centre of `pos`, with the
/// `bad_respawn_point` source and `ExplosionInteraction.BLOCK`.
pub fn bad_respawn_point_explosion(world: &mut dyn BlockWorld, pos: plank_types::BlockPos) {
    bad_respawn_point_explosion_at(world, pos, None);
}

/// [`bad_respawn_point_explosion`] with the anchor's water-resisted cell, if any.
fn bad_respawn_point_explosion_at(
    world: &mut dyn BlockWorld,
    pos: plank_types::BlockPos,
    resistance: Option<f32>,
) {
    let center = Vec3::new(
        f64::from(pos.x) + 0.5,
        f64::from(pos.y) + 0.5,
        f64::from(pos.z) + 0.5,
    );
    // `ExplosionInteraction.BLOCK`: destroy, with decay under `block_explosion_drop_decay`
    // (TN's mapping); `explode` sends the `explode` packet work itself.
    let interaction = explosion::block_interaction(&world.context_ref().rules);
    let mut source = DamageSource::of("minecraft:bad_respawn_point");
    source.position = Some(center);
    explosion::explode(
        world,
        ExplosionParams {
            center,
            radius: EXPLOSION_POWER,
            fire: true,
            interaction,
            source: None,
            damage_source: Some(source),
            damage: explosion::ExplosionDamage {
                resistance_override: resistance.map(|value| (pos, value)),
                ..explosion::ExplosionDamage::DEFAULT
            },
            particles: crate::world::explosion::ExplosionVisuals::DEFAULT,
            sets_impulse: false,
            indirect_source: None,
        },
    );
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, reason = "tests")]

    use plank_data::blocks::block;
    use plank_types::{BlockPos, GameMode};

    use super::*;
    use crate::blocks::sign::{SignEditors, sound_id};
    use crate::interaction::place_context::Placer;
    use crate::interaction::use_on::ContainerUse;
    use crate::loot::random::LegacyRandom;
    use crate::world::Direction;
    use crate::world::events::WorldEvent;
    use crate::world::memory::MemoryWorld;

    fn anchor(charges: i32) -> u16 {
        block("minecraft:respawn_anchor")
            .unwrap()
            .state_with(&[("charges", &charges.to_string())])
            .unwrap()
    }

    const P: BlockPos = BlockPos::new(0, 0, 0);

    fn click(
        world: &mut MemoryWorld,
        mode: GameMode,
        stack: Option<&mut ItemStack>,
    ) -> Option<UseOutcome> {
        let placer = Placer {
            entity_id: 1,
            uuid: 1,
            mode,
            yaw: 0.0,
            pitch: 0.0,
            eyes: Vec3::new(2.5, 1.62, 0.5),
            feet: Vec3::new(2.5, 0.0, 0.5),
            secondary_use: false,
            op_level: 0,
        };
        let mut signs = SignEditors::new();
        let mut random = LegacyRandom::new(1);
        let mut no_containers = |_: &mut dyn BlockWorld, _: &Placer, _: BlockPos, _: u16| None;
        let containers: &mut ContainerUse<'_> = &mut no_containers;
        let mut context = UseContext {
            luck: 0.0,
            fall_flying: false,
            placer: &placer,
            signs: &mut signs,
            random: &mut random,
            containers,
            hotbar: None,
        };
        let state = world.state(P);
        let hit = Hit {
            pos: P,
            face: Direction::Up,
            location: Vec3::new(0.5, 1.0, 0.5),
            inside: false,
        };
        match stack {
            Some(stack) => use_item_on(world, &mut context, Hand::Main, stack, state, hit),
            None => use_without_item(world, &mut context, state, hit),
        }
    }

    fn glowstone(count: i32) -> ItemStack {
        ItemStack::of(
            plank_items::ItemId::from_name("minecraft:glowstone").unwrap(),
            count,
        )
    }

    #[test]
    fn anchor_charges_with_glowstone() {
        let mut world = MemoryWorld::new();
        world.put(P, anchor(3));
        world.listen(P, 16);
        let mut stack = glowstone(2);
        let outcome = click(&mut world, GameMode::Survival, Some(&mut stack)).unwrap();
        assert_eq!(
            outcome.result,
            InteractionResult::Success(SwingSource::Client)
        );
        assert_eq!(get_int(world.state(P), "charges"), Some(4));
        assert_eq!(stack.count(), 1);
        // GX: the charge posts `block_change` with the player and the new state.
        let posts = world.take_game_events();
        assert_eq!(posts.len(), 1);
        assert_eq!(posts[0].event, GameEvent::BLOCK_CHANGE);
        assert_eq!(posts[0].origin, block_center(P));
        assert_eq!(posts[0].context.source, Some(EntityRef::Player(1)));
        assert_eq!(posts[0].context.affected_state, Some(anchor(4)));
        let charge = sound_id("minecraft:block.respawn_anchor.charge").unwrap();
        assert!(
            world
                .context_ref()
                .events
                .events()
                .iter()
                .any(|e| matches!(e, WorldEvent::Sound { sound, .. } if *sound == charge))
        );
        // Full: the click goes on; creative keeps its glowstone.
        assert!(click(&mut world, GameMode::Survival, Some(&mut stack)).is_none());
        world.put(P, anchor(0));
        click(&mut world, GameMode::Creative, Some(&mut stack)).unwrap();
        assert_eq!(stack.count(), 1);
    }

    /// M12: in the nether a charged anchor sets the spawn (no charge used, no explosion); in
    /// the end it explodes like in the overworld.
    #[test]
    fn anchor_sets_the_spawn_in_the_nether_only() {
        let mut world = MemoryWorld::new();
        world.set_environment(crate::world::Environment {
            dimension: "minecraft:the_nether",
            ..crate::world::Environment::default()
        });
        world.put(P, anchor(2));
        let outcome = click(&mut world, GameMode::Survival, None).unwrap();
        assert_eq!(
            outcome.replies,
            [UseReply::SetRespawn {
                pos: P,
                anchor: true
            }]
        );
        assert_eq!(world.state(P), anchor(2));
        world.set_environment(crate::world::Environment {
            dimension: "minecraft:the_end",
            ..crate::world::Environment::default()
        });
        let outcome = click(&mut world, GameMode::Survival, None).unwrap();
        assert!(outcome.replies.is_empty());
        assert!(crate::blocks::families::state::is_air(world.state(P)));
    }

    #[test]
    fn anchor_explodes_in_overworld() {
        let mut world = MemoryWorld::new();
        // Empty: the click passes.
        world.put(P, anchor(0));
        assert!(click(&mut world, GameMode::Survival, None).is_none());
        assert_eq!(world.state(P), anchor(0));
        // Charged: the block is removed and the explosion goes off (no spawn set).
        world.put(P, anchor(2));
        let outcome = click(&mut world, GameMode::Survival, None).unwrap();
        assert!(outcome.replies.is_empty());
        assert!(crate::blocks::families::state::is_air(world.state(P)));
    }

    fn water_state(level: Option<i32>) -> u16 {
        level.map_or_else(
            || plank_data::blocks::default_state("minecraft:water").unwrap(),
            |level| {
                block("minecraft:water")
                    .unwrap()
                    .state_with(&[("level", &level.to_string())])
                    .unwrap()
            },
        )
    }

    /// `RespawnAnchorBlock.isWaterThatWouldFlow`: a source would flow, flowing water only
    /// with an amount of at least 2 and no water below.
    #[test]
    fn water_that_would_flow() {
        let mut world = MemoryWorld::new();
        let at = BlockPos::new(0, 1, 0);
        world.put(at, water_state(None));
        assert!(is_water_that_would_flow(&world, at));
        // Level 6 is an amount of 2: it would flow sideways; level 7 (1) would not.
        world.put(at, water_state(Some(6)));
        assert!(is_water_that_would_flow(&world, at));
        world.put(at, water_state(Some(7)));
        assert!(!is_water_that_would_flow(&world, at));
        // Water below keeps it from spreading.
        world.put(at, water_state(Some(6)));
        world.put(
            crate::world::relative(at, Direction::Down),
            water_state(None),
        );
        assert!(!is_water_that_would_flow(&world, at));
        // Not water at all.
        world.put(
            at,
            plank_data::blocks::default_state("minecraft:stone").unwrap(),
        );
        assert!(!is_water_that_would_flow(&world, at));
    }

    /// `RespawnAnchorBlock.explode`: water that would enter the anchor's cell (above it, or
    /// from a side that would flow) gives the cell water's blast resistance, so the blast
    /// breaks no block at all; dry, it does.
    #[test]
    fn water_contains_the_anchor_blast() {
        fn broken_blocks(wet: bool) -> usize {
            let mut world = MemoryWorld::new();
            world.context().random = LegacyRandom::new(6);
            let glass = plank_data::blocks::default_state("minecraft:glass").unwrap();
            for x in -3..=3 {
                for y in -3..=3 {
                    for z in -3..=3 {
                        let pos = BlockPos::new(x, y, z);
                        if pos != P {
                            world.put(pos, glass);
                        }
                    }
                }
            }
            world.put(P, anchor(1));
            let water = crate::world::relative(P, Direction::Up);
            if wet {
                world.put(water, water_state(None));
            }
            explode(&mut world, P);
            let mut broken = 0;
            for x in -3..=3 {
                for y in -3..=3 {
                    for z in -3..=3 {
                        let pos = BlockPos::new(x, y, z);
                        if pos != P
                            && pos != water
                            && crate::blocks::families::state::is_air(world.state(pos))
                        {
                            broken += 1;
                        }
                    }
                }
            }
            broken
        }
        assert!(broken_blocks(false) > 0, "the dry blast breaks the glass");
        assert_eq!(broken_blocks(true), 0, "the water contains the blast");
    }
}
