//! Fire starters (design D22; package FI): flint and steel and fire charges used on a block,
//! and the dispenser's flint and steel (TNT clicked with either is [`crate::blocks::tnt`]).
//!
//! **Use on a block** ([`use_on`], `FlintAndSteelItem.useOn` and `FireChargeItem.useOn`): an
//! unlit campfire, candle or candle cake that is not waterlogged ([`can_light`]) becomes lit;
//! otherwise, where fire can be placed at the clicked position plus the face
//! ([`place::can_be_placed_at`], facing the player's horizontal direction), the placement state
//! ([`place::get_state`]) is written there; otherwise the use fails. Flint and steel plays
//! `item.flintandsteel.use` (pitch `0.8 + nextFloat() × 0.4`) to everyone but the user, writes
//! with flags 11 and takes one durability point (none in creative); a fire charge plays
//! `item.firecharge.use` (pitch `1 + (nextFloat() − nextFloat()) × 0.2`) to everyone, writes
//! with flags 3 and shrinks by one (creative keeps it, through the use dispatch). The pitches
//! come from the use's level random, drawn before the write.
//!
//! **The dispenser's flint and steel** ([`dispense_flint_and_steel`],
//! `FlintAndSteelDispenseItemBehavior`): fire where it can be placed in front (flags 3, facing
//! the dispenser's facing), else a campfire, candle or candle cake in front is lit (flags 3),
//! else TNT in front primes (M10 design D18: no owner, the block removed with flags 3) or,
//! when `tnt_explodes` is false, the behaviour fails (level event 1001, no durability).
//! Anything else still counts as a success in 26.3, as in vanilla (the behaviour starts
//! successful and only a refused priming fails it): the dispenser clicks (1000) and the
//! item takes its durability point. In 26.4 the same nothing-to-ignite case is a failure
//! (no durability point, the failed click). Before the fire check, an exploding sulfur cube
//! in front is primed instead: 26.3 counts any such cube, 26.4 only a cube whose priming
//! took (`tnt_explodes` off falls through to the fire).

use plank_items::ItemStack;
use plank_types::BlockPos;

use super::place;
use crate::blocks::families::state::{get_bool, has, in_static_tag, name, with_bool};
use crate::blocks::families::tier2_tools::hurt_held_item;
use crate::blocks::sign::sound_id;
use crate::entity::EntityKind;
use crate::entity::EntityRef;
use crate::entity::mob::species::Species;
use crate::interaction::place::{Capture, REVERT_PLACE_FLAGS};
use crate::interaction::place_context::{Hand, Hit};
use crate::interaction::use_on::{
    InteractionResult, SwingSource, UseContext, UseOutcome, UseReply, can_build,
};
use crate::loot::random::RandomSource;
use crate::world::events::{SoundSource, WorldEvent};
use crate::world::flags::UpdateFlags;
use crate::world::game_event::{GameEvent, GameEventContext, block_center};
use crate::world::{BlockWorld, Direction, relative, remove_block};

/// The flint and steel's use sound.
pub const FLINT_AND_STEEL_SOUND: &str = "minecraft:item.flintandsteel.use";
/// The fire charge's use sound.
pub const FIRE_CHARGE_SOUND: &str = "minecraft:item.firecharge.use";

/// Whether `state` can be lit by flint and steel, a fire charge or a dispenser
/// (`CampfireBlock.canLight`, `CandleBlock.canLight`, `CandleCakeBlock.canLight`): a campfire
/// or candle that is neither lit nor waterlogged, or an unlit candle cake.
pub fn can_light(state: u16) -> bool {
    let unlit = has(state, "lit") && !get_bool(state, "lit");
    let dry = has(state, "waterlogged") && !get_bool(state, "waterlogged");
    if in_static_tag(state, "minecraft:campfires") || in_static_tag(state, "minecraft:candles") {
        unlit && dry
    } else {
        in_static_tag(state, "minecraft:candle_cakes") && unlit
    }
}

/// `level.playSound(except, pos, sound, BLOCKS, 1, pitch)` at the block's centre.
pub(crate) fn play_sound(
    world: &mut dyn BlockWorld,
    pos: BlockPos,
    sound: &str,
    pitch: f32,
    except: Option<i32>,
    source: SoundSource,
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
            volume: 1.0,
            pitch,
            except,
        });
    }
}

/// Whether the flint and steel sound plays before the block write: always in 26.3, and in
/// 26.4 only when lighting a campfire or candle (placing fire plays it after the game event).
pub(crate) fn sound_before_block(lights: bool) -> bool {
    lights || plank_data::game_data::current() != plank_data::GameVersion::V26_4
}

/// `FlintAndSteelItem.useOn` and `FireChargeItem.useOn` (the use dispatch asks only for those
/// two items); see the module documentation. Always `Some`: these items answer every click on
/// a block.
pub fn use_on(
    world: &mut dyn BlockWorld,
    context: &mut UseContext<'_, '_>,
    hand: Hand,
    stack: &mut ItemStack,
    hit: Hit,
) -> Option<UseOutcome> {
    let flint_and_steel = stack.item().name() == "minecraft:flint_and_steel";
    let placer = context.placer;
    let clicked = world.state(hit.pos);
    let lights = can_light(clicked);
    let pos = if lights {
        hit.pos
    } else {
        let target = relative(hit.pos, hit.face);
        if !place::can_be_placed_at(world.as_dyn(), target, placer.direction(), context.random) {
            return Some(UseOutcome::of(InteractionResult::Fail));
        }
        target
    };
    let in_26_4 = plank_data::game_data::current() == plank_data::GameVersion::V26_4;
    // The flint and steel sound: 26.4 plays the player's own source for everyone (the client
    // no longer plays it); 26.3 plays blocks except to the user, whose client plays it.
    let play_flint = |world: &mut dyn BlockWorld, pos, random: &mut dyn RandomSource| {
        let pitch = random.next_float() * 0.4 + 0.8;
        let (source, except) = if in_26_4 {
            (SoundSource::Players, None)
        } else {
            (SoundSource::Blocks, Some(placer.entity_id))
        };
        play_sound(world, pos, FLINT_AND_STEEL_SOUND, pitch, except, source);
    };
    if flint_and_steel {
        if sound_before_block(lights) {
            play_flint(world, pos, context.random);
        }
    } else {
        let random = &mut *context.random;
        let pitch = (random.next_float() - random.next_float()) * 0.2 + 1.0;
        play_sound(
            world,
            pos,
            FIRE_CHARGE_SOUND,
            pitch,
            None,
            SoundSource::Blocks,
        );
    }
    // The fire's state is computed after the sound, like vanilla's.
    let new_state = if lights {
        with_bool(clicked, "lit", true)
    } else {
        place::get_state(world.as_dyn(), pos)
    };
    let flags = if flint_and_steel {
        UpdateFlags::ALL_IMMEDIATE
    } else {
        UpdateFlags::ALL
    };
    // Paper's place event (`canBuild`): where the player may not interact, the fire is
    // taken back like every captured block, which the others still hear of.
    let refused = !can_build(world.as_dyn(), placer.entity_id, pos);
    if refused {
        let old = world.state(pos);
        Capture::new().set_block(world, pos, new_state, flags);
        world.set_block_default(pos, old, REVERT_PLACE_FLAGS | UpdateFlags::SKIP_POI);
    } else {
        world.set_block_default(pos, new_state, flags);
    }
    // `gameEvent(player, lights ? BLOCK_CHANGE : BLOCK_PLACE, ...)`: the flint and steel
    // reports the clicked position, the fire charge the block it set.
    let event = if lights {
        GameEvent::BLOCK_CHANGE
    } else {
        GameEvent::BLOCK_PLACE
    };
    let event_pos = if lights || flint_and_steel {
        hit.pos
    } else {
        pos
    };
    world.post_game_event(
        event,
        block_center(event_pos),
        &GameEventContext::of(EntityRef::Player(placer.entity_id)),
    );
    if flint_and_steel && !sound_before_block(lights) {
        play_flint(world, pos, context.random);
    }
    if refused {
        return Some(UseOutcome {
            result: InteractionResult::Fail,
            replies: vec![UseReply::ResyncHeldSlot { hand, all: false }],
        });
    }
    let mut replies = Vec::new();
    if flint_and_steel {
        hurt_held_item(stack, 1, placer, hand, context.random, &mut replies);
    } else {
        stack.shrink(1);
    }
    Some(UseOutcome {
        result: InteractionResult::Success(SwingSource::Client),
        replies,
    })
}

/// `tryIgniteExplosiveEntities`: the priming result of the first sulfur cube in `target`
/// that can explode (`canExplode`), `None` when there is none.
fn try_ignite_explosive(world: &mut dyn BlockWorld, target: BlockPos) -> Option<bool> {
    let aabb = [
        f64::from(target.x),
        f64::from(target.y),
        f64::from(target.z),
        f64::from(target.x) + 1.0,
        f64::from(target.y) + 1.0,
        f64::from(target.z) + 1.0,
    ];
    let candidates = world
        .context_ref()
        .entities
        .entities_in(&aabb, |entity| match &entity.kind {
            EntityKind::Mob(mob) => {
                entity.base.is_alive()
                    && mob.living.health > 0.0
                    && matches!(mob.species, Species::SulfurCube(_))
            }
            _ => false,
        });
    for id in candidates {
        if crate::entity::mob::kinds::sulfur_cube::can_explode_at(world, id) {
            return Some(crate::entity::mob::kinds::sulfur_cube::prime_time_at(
                world, id,
            ));
        }
    }
    None
}

/// `FlintAndSteelDispenseItemBehavior.execute` for a dispenser at the block behind `target`
/// facing `facing`: whether it succeeded (the caller then damages the item and clicks 1000,
/// else 1001); see the module documentation. The portal axis draw of a vertical facing comes
/// from the level random.
pub fn dispense_flint_and_steel(
    world: &mut dyn BlockWorld,
    target: BlockPos,
    facing: Direction,
) -> bool {
    // `tryIgniteExplosiveEntities` runs before the fire check in both versions: the first
    // sulfur cube in the target cell that can explode is primed. 26.3 counts any such cube
    // as ignited (its `primeTime` result is ignored); 26.4 only when the priming took.
    match try_ignite_explosive(world, target) {
        Some(true) => return true,
        Some(false) if plank_data::game_data::current() != plank_data::GameVersion::V26_4 => {
            return true;
        }
        _ => {}
    }
    let target_state = world.state(target);
    let mut random = world.context_ref().random.clone();
    let placeable = place::can_be_placed_at(world.as_dyn(), target, facing, &mut random);
    world.context().random = random;
    if placeable {
        let fire = place::get_state(world.as_dyn(), target);
        world.set_block_default(target, fire, UpdateFlags::ALL);
        world.post_game_event(
            GameEvent::BLOCK_PLACE,
            block_center(target),
            &GameEventContext::default(),
        );
        true
    } else if can_light(target_state) {
        world.set_block_default(
            target,
            with_bool(target_state, "lit", true),
            UpdateFlags::ALL,
        );
        world.post_game_event(
            GameEvent::BLOCK_CHANGE,
            block_center(target),
            &GameEventContext::default(),
        );
        true
    } else if name(target_state) == "minecraft:tnt" {
        // `TntBlock.prime(level, pos)`, then `removeBlock`; a refused priming fails.
        if crate::entity::tnt::prime(world, target, None).is_some() {
            remove_block(world, target, false);
            true
        } else {
            false
        }
    } else if plank_data::game_data::current() == plank_data::GameVersion::V26_4 {
        // 26.4's `IgniteDispenseBehavior` fails when nothing ignited.
        false
    } else {
        // 26.3: anything else leaves the behaviour's initial success.
        true
    }
}
