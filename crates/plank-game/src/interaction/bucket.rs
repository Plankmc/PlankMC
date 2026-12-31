//! Buckets (M9 design D21, FL §1.18): `BucketItem.use` on the block in view (the [`clip`]
//! ray trace), filling from `pickupBlock` (water and lava sources, waterlogged blocks, bubble
//! columns, powder snow) and emptying (`emptyContents`). [`empty_contents`] and [`pickup`] are
//! also the dispensers' entry points (D29).
//!
//! # Using a bucket ([`use_item_with`])
//!
//! 1. The ray from the eyes ([`clip::hand_ray`], the player's reach) stops at sources for an
//!    empty bucket and ignores fluids for a full one; a miss passes.
//! 2. The clicked block must not be spawn protected or outside the world border
//!    (`level.mayInteract`), and adventure players need a matching `can_place_on`
//!    (`mayUseItemAt`); otherwise the use fails.
//! 3. A full bucket pours into the clicked block when that is a fluid container (waterlogging)
//!    and the bucket holds water, else into the block next to the clicked face
//!    ([`empty_contents`]); an empty bucket picks up the clicked block ([`pickup`]).
//! 4. On success the hand changes like `ItemUtils.createFilledResult`: creative players keep
//!    their stack (a filled bucket goes into their inventory unless it already holds one; an
//!    emptied bucket stays full), survival players lose one bucket and get the result in the
//!    hand, or in the inventory when more buckets are left ([`ItemUse::give`]).
//!
//! Fish buckets (M11b FI) pour their water like a water bucket, with `item.bucket.empty_fish`
//! (neutral) as the empty sound, then spawn their fish at the target block
//! ([`crate::entity::mob::kinds::fish::spawn_from_bucket`]); the hand becomes an empty bucket.
//! The sulfur cube bucket (M11c1 CU) pours nothing and releases its cube at the block next to
//! the clicked face. The other mob buckets (axolotls, tadpoles) still pass without doing anything
//! (D21): emptying one without spawning its mob would lose the mob. The powder snow bucket is a
//! block item: it places powder snow through `use_item_on` ([`super::use_on`]) and only pours
//! from dispensers here.
//!
//! # Emptying (`BucketItem.emptyContents`)
//!
//! The target takes the fluid when it is air, or when it may be replaced by fluid
//! (`replaceable` or not solid; never end portals and gateways) or is a container accepting
//! water, unless a sneaking player aimed at it (the sneaking rule). Otherwise the bucket tries
//! once more at the block next to the clicked face, this time ignoring the sneaking rule. Then:
//!
//! * where water evaporates (`gameplay/water_evaporates`), water vanishes with the
//!   `block.fire.extinguish` sound (volume 0.5, pitch `2.6 + (r − r) × 0.8` of the level
//!   random); the smoke particles are not sent (the outbox has no particle event). 26.4
//!   only does this inside the level's valid bounds (`isInValidBounds`): outside, nothing
//!   happens and the bucket keeps its water (26.3 has no such check);
//! * a container takes water through `placeLiquid` (waterlogging, campfires and candles put
//!   out), even when it was waterlogged already;
//! * anything else replaceable and not a liquid is destroyed with its drops first, then the
//!   source block is written with flags 11; pouring into a source of the same kind counts as
//!   done although nothing changes.
//!
//! Success plays `item.bucket.empty` (`empty_lava` for lava) at the block for everyone but
//! the user.
//!
//! [`clip`]: super::clip
//! [`ItemUse::give`]: super::use_on::ItemUse::give

use plank_data::physics;
use plank_items::{ItemId, ItemStack};
use plank_types::{BlockPos, GameMode};

use super::clip::{self, ClipFluid};
use super::place_context::{Hand, Hit, Placer};
use super::rules::SpawnProtection;
use super::use_on::{
    GiveItem, InteractionResult, ItemUse, SwingSource, UseContext, UseOutcome, can_place_on,
    may_interact,
};
use crate::blocks::families::state::name;
use crate::blocks::sign::sound_id;
use crate::entity::EntityRef;
use crate::fluids::state::{FluidState, fluid_state, is_water_type};
use crate::fluids::{self, EMPTY, LAVA, WATER, hold};
use crate::loot::random::RandomSource;
use crate::world::events::{SoundSource, WorldEvent};
use crate::world::flags::{UPDATE_LIMIT, UpdateFlags};
use crate::world::game_event::{GameEvent, GameEventContext, block_center};
use crate::world::{BlockWorld, destroy_block, relative};

/// What kind of bucket a stack is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Bucket {
    /// A `BucketItem` holding the fluid (`minecraft:fluid` id; [`EMPTY`] for the empty bucket).
    Fluid(u32),
    /// A fish's `MobBucketItem` (M11b FI): water and a fish.
    Fish,
    /// The axolotl's or tadpole's `MobBucketItem` (M11d AX): water and the mob.
    Mob,
    /// The sulfur cube's `MobBucketItem` (M11c1 CU): no fluid, only the cube.
    Sulfur,
    /// The `SolidBucketItem` of powder snow.
    PowderSnow,
}

/// The mob a `MobBucketItem` spawns when emptied.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BucketMob {
    /// A fish (M11b FI).
    Fish,
    /// The axolotl or tadpole (M11d AX).
    Mob,
}

/// The bucket kind of `stack`, `None` for anything else (milk buckets included: they are
/// drunk, not poured).
fn bucket_of(stack: &ItemStack) -> Option<Bucket> {
    if stack.is_empty() {
        return None;
    }
    Some(match stack.item().name() {
        "minecraft:bucket" => Bucket::Fluid(EMPTY),
        "minecraft:water_bucket" => Bucket::Fluid(WATER),
        "minecraft:lava_bucket" => Bucket::Fluid(LAVA),
        "minecraft:powder_snow_bucket" => Bucket::PowderSnow,
        "minecraft:pufferfish_bucket"
        | "minecraft:salmon_bucket"
        | "minecraft:cod_bucket"
        | "minecraft:tropical_fish_bucket" => Bucket::Fish,
        "minecraft:sulfur_cube_bucket" => Bucket::Sulfur,
        "minecraft:axolotl_bucket" | "minecraft:tadpole_bucket" => Bucket::Mob,
        _ => return None,
    })
}

/// [`use_item_with`] with the player's reach `range`, no spawn protection and nowhere to put
/// a stack for the inventory (a creative player's filled bucket, or the result of a bucket
/// taken from a larger stack, is discarded). The application calls [`use_item_with`].
pub fn use_item(
    world: &mut dyn BlockWorld,
    context: &mut UseContext<'_, '_>,
    hand: Hand,
    stack: &mut ItemStack,
    range: f64,
) -> Option<UseOutcome> {
    let _ = hand;
    use_item_with(world, context, stack, &mut ItemUse::new(range))
}

/// `BucketItem.use` (see the module documentation): `None` when the stack is not a bucket
/// that acts on `use` (the powder snow bucket included), so the other item uses run. A stack
/// for the player's inventory is left in [`ItemUse::give`].
/// Whether `stack` is a bucket item (`BucketItem` overrides `Item.use`).
pub fn has_use(stack: &ItemStack) -> bool {
    bucket_of(stack).is_some()
}

/// `BucketItem.use` of a bucket in `stack`; `None` for every other item.
pub fn use_item_with(
    world: &mut dyn BlockWorld,
    context: &mut UseContext<'_, '_>,
    stack: &mut ItemStack,
    item_use: &mut ItemUse,
) -> Option<UseOutcome> {
    let (content, spawn, empty_sound) = match bucket_of(stack)? {
        Bucket::Fluid(content) => (content, None, None),
        Bucket::Fish => (
            WATER,
            Some(BucketMob::Fish),
            Some("minecraft:item.bucket.empty_fish"),
        ),
        Bucket::Mob => (
            WATER,
            Some(BucketMob::Mob),
            crate::entity::mob::bucket::mob_empty_sound(stack.item().name()),
        ),
        Bucket::Sulfur => return Some(use_sulfur_bucket(world, context, stack, item_use)),
        Bucket::PowderSnow => return None,
    };
    let placer = context.placer;
    let mode = if content == EMPTY {
        ClipFluid::SourceOnly
    } else {
        ClipFluid::None
    };
    let (from, to) = clip::hand_ray(placer, item_use.range);
    let Some(hit) = clip::clip(world.as_dyn(), from, to, mode) else {
        return Some(UseOutcome::of(InteractionResult::Pass));
    };
    let pos = hit.pos;
    let may_use = placer.may_build() || can_place_on(stack, world.as_dyn(), pos);
    if !may_interact(item_use.protection.as_ref(), &world.world_border(), pos) || !may_use {
        return Some(UseOutcome::of(InteractionResult::Fail));
    }
    let success = UseOutcome::of(InteractionResult::Success(SwingSource::Client));
    if content != EMPTY {
        let clicked = world.state(pos);
        let target = if hold::is_container(clicked) && content == WATER {
            pos
        } else {
            relative(pos, hit.face)
        };
        let mut pourer = Pourer {
            player: Some(placer),
            protection: item_use.protection,
            refused: false,
        };
        if !pour(world, &mut pourer, content, target, Some(&hit), empty_sound) {
            item_use.event_refused = pourer.refused;
            return Some(UseOutcome::of(InteractionResult::Fail));
        }
        // `MobBucketItem.checkExtraContent`: the fish or the mob at the target block.
        match spawn {
            Some(BucketMob::Fish) => {
                crate::entity::mob::kinds::fish::spawn_from_bucket(world, stack, target);
            }
            Some(BucketMob::Mob) => {
                crate::entity::mob::bucket::spawn_mob_from_bucket(world, stack, target);
            }
            None => {}
        }
        if spawn.is_some() {
            // `checkExtraContent` posts `entity_place` after the spawn, whatever it did.
            world.post_game_event(
                GameEvent::ENTITY_PLACE,
                block_center(target),
                &GameEventContext::of(EntityRef::Player(placer.entity_id)),
            );
        }
        // `BucketItem.use` after a successful pour: the placed-block trigger for the
        // block just filled, then the used statistic.
        let placed_state = world.state(target);
        world
            .context()
            .award
            .placed_block(placer.entity_id, target, placed_state);
        world.context().award.award(
            placer.entity_id,
            crate::stat::StatKind::Used,
            stack.item().name(),
            1,
        );
        // `getEmptySuccessItem`: a creative player's full bucket is its own result, and the
        // inventory holds it already.
        if !placer.infinite_materials() {
            filled_result(stack, placer, one("minecraft:bucket"), item_use);
        }
        return Some(success);
    }
    let Some(taken) = pickup(world, Some(placer), pos) else {
        return Some(UseOutcome::of(InteractionResult::Fail));
    };
    // `BucketItem.use` after a successful pickup: the used statistic, then the
    // filled-bucket trigger with the taken stack.
    world.context().award.award(
        placer.entity_id,
        crate::stat::StatKind::Used,
        stack.item().name(),
        1,
    );
    world.context().award.trigger_item(
        placer.entity_id,
        crate::award::trigger::FILLED_BUCKET,
        &taken,
    );
    filled_result(stack, placer, taken, item_use);
    Some(success)
}

/// `ItemUtils.createFilledResult(stack, player, filled)`: a creative player keeps `stack` and
/// gets `filled` in the inventory unless an equal stack is there; otherwise one item of `stack`
/// is used and `filled` takes its place, or goes to the inventory (dropped when full) when
/// items are left.
fn filled_result(
    stack: &mut ItemStack,
    placer: &Placer,
    filled: ItemStack,
    item_use: &mut ItemUse,
) {
    if placer.infinite_materials() {
        item_use.give = Some(GiveItem {
            stack: filled,
            unless_present: true,
        });
        return;
    }
    stack.shrink(1);
    if stack.is_empty() {
        *stack = filled;
    } else {
        item_use.give = Some(GiveItem {
            stack: filled,
            unless_present: false,
        });
    }
}

/// Who pours: a player with the spawn protection that applies, or a dispenser (no player).
struct Pourer<'a> {
    player: Option<&'a Placer>,
    protection: Option<SpawnProtection>,
    /// Out: Paper's bucket event refused the cell.
    refused: bool,
}

impl<'a> Pourer<'a> {
    /// `player` with no spawn protection.
    const fn of(player: Option<&'a Placer>) -> Self {
        Self {
            player,
            protection: None,
            refused: false,
        }
    }
}

/// `DispensibleContainerItem.emptyContents`: pours the content of `bucket` at `pos` (a player
/// `user` with the `hit` that aimed it, or a dispenser with neither). Returns whether it was
/// placed. Water and lava buckets pour their fluid (see the module documentation); the powder
/// snow bucket places powder snow into air (flags 3, `item.bucket.empty_powder_snow` for
/// everyone but the user); a fish bucket pours water and spawns its fish (`checkExtraContent`,
/// M11b FI); the empty bucket and the other mob buckets place nothing.
pub fn empty_contents(
    world: &mut dyn BlockWorld,
    user: Option<&Placer>,
    bucket: &ItemStack,
    pos: BlockPos,
    hit: Option<&Hit>,
) -> bool {
    match bucket_of(bucket) {
        Some(Bucket::Fluid(content)) if content != EMPTY => {
            pour(world, &mut Pourer::of(user), content, pos, hit, None)
        }
        // `MobBucketItem`: the water, then `checkExtraContent`'s fish or mob (dispensers too).
        Some(Bucket::Fish | Bucket::Mob) => {
            let mob = bucket_of(bucket) == Some(Bucket::Mob);
            let poured = pour(
                world,
                &mut Pourer::of(user),
                WATER,
                pos,
                hit,
                Some(if mob {
                    crate::entity::mob::bucket::mob_empty_sound(bucket.item().name())
                        .unwrap_or("minecraft:item.bucket.empty")
                } else {
                    "minecraft:item.bucket.empty_fish"
                }),
            );
            if poured {
                if mob {
                    crate::entity::mob::bucket::spawn_mob_from_bucket(world, bucket, pos);
                } else {
                    crate::entity::mob::kinds::fish::spawn_from_bucket(world, bucket, pos);
                }
            }
            poured
        }
        Some(Bucket::PowderSnow) => place_powder_snow(world, user, pos),
        // `MobBucketItem` with no fluid: the empty sound, then the cube (dispensers too).
        Some(Bucket::Sulfur) => {
            play_sound(
                world,
                "minecraft:item.bucket.empty_sulfur_cube",
                SoundSource::Neutral,
                center(pos),
                1.0,
                1.0,
                user.map(|u| u.entity_id),
            );
            crate::entity::mob::kinds::sulfur_cube::spawn_from_bucket(world, bucket, pos);
            true
        }
        _ => false,
    }
}

/// `BucketItem.use` for the sulfur cube bucket (M11c1 CU): no fluid is clipped, the cube
/// appears at the block next to the clicked face with `item.bucket.empty_sulfur_cube`
/// (neutral), and the hand becomes an empty bucket.
fn use_sulfur_bucket(
    world: &mut dyn BlockWorld,
    context: &mut UseContext<'_, '_>,
    stack: &mut ItemStack,
    item_use: &mut ItemUse,
) -> UseOutcome {
    let placer = context.placer;
    let (from, to) = clip::hand_ray(placer, item_use.range);
    let Some(hit) = clip::clip(world.as_dyn(), from, to, ClipFluid::None) else {
        return UseOutcome::of(InteractionResult::Pass);
    };
    let pos = hit.pos;
    let may_use = placer.may_build() || can_place_on(stack, world.as_dyn(), pos);
    if !may_interact(item_use.protection.as_ref(), &world.world_border(), pos) || !may_use {
        return UseOutcome::of(InteractionResult::Fail);
    }
    let target = relative(pos, hit.face);
    // Paper's `PlayerBucketEmptyEvent`, also for a mob without a fluid.
    if !may_interact(item_use.protection.as_ref(), &world.world_border(), target) {
        item_use.event_refused = true;
        return UseOutcome::of(InteractionResult::Fail);
    }
    play_sound(
        world,
        "minecraft:item.bucket.empty_sulfur_cube",
        SoundSource::Neutral,
        center(target),
        1.0,
        1.0,
        Some(placer.entity_id),
    );
    crate::entity::mob::kinds::sulfur_cube::spawn_from_bucket(world, stack, target);
    // `MobBucketItem.checkExtraContent` (an empty content): `entity_place` at the target.
    world.post_game_event(
        GameEvent::ENTITY_PLACE,
        block_center(target),
        &GameEventContext::of(EntityRef::Player(placer.entity_id)),
    );
    // `BucketItem.use` counts the use of every bucket it emptied.
    world.context().award.award(
        placer.entity_id,
        crate::stat::StatKind::Used,
        stack.item().name(),
        1,
    );
    if !placer.infinite_materials() {
        filled_result(stack, placer, one("minecraft:bucket"), item_use);
    }
    UseOutcome::of(InteractionResult::Success(SwingSource::Client))
}

/// `BucketItem.emptyContents` for water or lava (`content`); see the module documentation.
/// `empty_sound` is the mob bucket's own empty sound (`item.bucket.empty_fish` or the
/// axolotl's / tadpole's), `None` for a fluid bucket.
fn pour(
    world: &mut dyn BlockWorld,
    pourer: &mut Pourer<'_>,
    content: u32,
    pos: BlockPos,
    hit: Option<&Hit>,
    empty_sound: Option<&'static str>,
) -> bool {
    let user = pourer.player;
    let state = world.state(pos);
    let may_replace = can_be_replaced_by_fluid(state);
    let sneaking = user.is_some_and(|u| u.secondary_use);
    let creative = user.is_some_and(|u| u.mode == GameMode::Creative);
    let container = hold::is_container(state);
    // Every container refuses lava (`SimpleWaterloggedBlock.canPlaceLiquid` wants water, and a
    // barrier asks it for creative players).
    let accepts = container
        && content == WATER
        && hold::can_place_liquid(state, FluidState::source(content), creative);
    let can_place = plank_data::blocks::is_air(state)
        || ((may_replace || accepts) && (!sneaking || hit.is_none()));
    if !can_place {
        return hit.is_some_and(|hit| {
            pour(
                world,
                pourer,
                content,
                relative(hit.pos, hit.face),
                None,
                empty_sound,
            )
        });
    }
    // Paper's `PlayerBucketEmptyEvent`: a player's bucket empties nothing into a cell the
    // player may not interact with.
    if user.is_some() && !may_interact(pourer.protection.as_ref(), &world.world_border(), pos) {
        pourer.refused = true;
        return false;
    }
    let except = user.map(|u| u.entity_id);
    if is_water_type(content) && world.context_ref().environment.water_evaporates {
        // 26.4: only inside the level's valid bounds; outside, the bucket keeps its water.
        if plank_data::game_data::current() == plank_data::GameVersion::V26_4
            && !world.in_valid_bounds(pos)
        {
            return false;
        }
        let random = &mut world.context().random;
        let (a, b) = (random.next_float(), random.next_float());
        let pitch = 2.6 + (a - b) * 0.8;
        play_sound(
            world,
            "minecraft:block.fire.extinguish",
            SoundSource::Blocks,
            center(pos),
            0.5,
            pitch,
            except,
        );
        return true;
    }
    if container && content == WATER {
        hold::place_liquid(world, pos, state, FluidState::source(WATER));
        play_empty_sound(world, content, pos, except, empty_sound);
        return true;
    }
    let liquid = physics::block_of_state(state).is_some_and(|b| b.liquid);
    if may_replace && !liquid {
        destroy_block(world, pos, true, None, UPDATE_LIMIT);
    }
    let source = FluidState::source(content).legacy_block();
    if !world.set_block_default(pos, source, UpdateFlags::ALL_IMMEDIATE)
        && !fluid_state(state).is_source()
    {
        return false;
    }
    play_empty_sound(world, content, pos, except, empty_sound);
    true
}

/// `BlockState.canBeReplaced(fluid)`: `replaceable` or not solid, except end portals and end
/// gateways.
fn can_be_replaced_by_fluid(state: u16) -> bool {
    if matches!(
        name(state),
        "minecraft:end_portal" | "minecraft:end_gateway"
    ) {
        return false;
    }
    physics::block_of_state(state).is_some_and(|b| b.replaceable)
        || !physics::state(state).is_some_and(|s| s.solid)
}

/// `playEmptySound`: `item.bucket.empty` or `empty_lava` at the block; a mob bucket's own
/// empty sound (`MobBucketItem`, neutral).
fn play_empty_sound(
    world: &mut dyn BlockWorld,
    content: u32,
    pos: BlockPos,
    except: Option<i32>,
    empty_sound: Option<&'static str>,
) {
    let (sound, source) = if let Some(sound) = empty_sound {
        (sound, SoundSource::Neutral)
    } else if content == LAVA {
        ("minecraft:item.bucket.empty_lava", SoundSource::Blocks)
    } else {
        ("minecraft:item.bucket.empty", SoundSource::Blocks)
    };
    play_sound(world, sound, source, center(pos), 1.0, 1.0, except);
    let context = except.map_or_else(GameEventContext::default, |id| {
        GameEventContext::of(EntityRef::Player(id))
    });
    world.post_game_event(GameEvent::FLUID_PLACE, block_center(pos), &context);
}

/// `SolidBucketItem.emptyContents`: powder snow into air inside the world (flags 3), then its
/// sound.
fn place_powder_snow(world: &mut dyn BlockWorld, user: Option<&Placer>, pos: BlockPos) -> bool {
    if !world.in_world_bounds(pos) || !plank_data::blocks::is_air(world.state(pos)) {
        return false;
    }
    let snow = plank_data::default_state!("minecraft:powder_snow").unwrap_or(0);
    world.set_block_default(pos, snow, UpdateFlags::ALL);
    play_sound(
        world,
        "minecraft:item.bucket.empty_powder_snow",
        SoundSource::Blocks,
        center(pos),
        1.0,
        1.0,
        user.map(|u| u.entity_id),
    );
    let context = user.map_or_else(GameEventContext::default, |user| {
        GameEventContext::of(EntityRef::Player(user.entity_id))
    });
    world.post_game_event(GameEvent::FLUID_PLACE, block_center(pos), &context);
    true
}

/// `BucketPickup.pickupBlock` of the block at `pos`: the filled bucket, `None` when nothing
/// can be picked up. Water and lava sources, waterlogged blocks (barriers only for creative
/// players) and bubble columns go through [`fluids::block::pickup_block_as`]; powder snow
/// becomes air (flags 11) with its break event (2001) for everyone. With a player `user` the
/// pickup sound (`item.bucket.fill`, `fill_lava`, `fill_powder_snow`) plays at the player for
/// everyone else (`player.playSound`); dispensers play none.
pub fn pickup(
    world: &mut dyn BlockWorld,
    user: Option<&Placer>,
    pos: BlockPos,
) -> Option<ItemStack> {
    let state = world.state(pos);
    if !fluids::block::is_bucket_pickup(state) {
        return None;
    }
    let (taken, sound) = if name(state) == "minecraft:powder_snow" {
        (
            Some(pickup_powder_snow(world, pos, state)),
            "minecraft:item.bucket.fill_powder_snow",
        )
    } else {
        let creative = user.is_some_and(|u| u.mode == GameMode::Creative);
        let sound = if fluid_state(state).is_lava() {
            "minecraft:item.bucket.fill_lava"
        } else {
            "minecraft:item.bucket.fill"
        };
        (
            fluids::block::pickup_block_as(world, pos, state, creative),
            sound,
        )
    };
    let taken = taken.filter(|stack| !stack.is_empty())?;
    if let Some(user) = user {
        let feet = [user.feet.x, user.feet.y, user.feet.z];
        play_sound(
            world,
            sound,
            SoundSource::Players,
            feet,
            1.0,
            1.0,
            Some(user.entity_id),
        );
        world.post_game_event(
            GameEvent::FLUID_PICKUP,
            block_center(pos),
            &GameEventContext::of(EntityRef::Player(user.entity_id)),
        );
    }
    Some(taken)
}

/// `PowderSnowBlock.pickupBlock`: air with flags 11, then level event 2001 of the snow.
fn pickup_powder_snow(world: &mut dyn BlockWorld, pos: BlockPos, state: u16) -> ItemStack {
    world.set_block_default(pos, 0, UpdateFlags::ALL_IMMEDIATE);
    world.context().events.push(WorldEvent::LevelEvent {
        event: 2001,
        pos,
        data: i32::from(state),
        global: false,
        except: None,
    });
    one("minecraft:powder_snow_bucket")
}

/// One item of `name`.
fn one(name: &str) -> ItemStack {
    ItemId::from_name(name).map_or(ItemStack::EMPTY, |item| ItemStack::of(item, 1))
}

/// The centre of the block at `pos`.
fn center(pos: BlockPos) -> [f64; 3] {
    [
        f64::from(pos.x) + 0.5,
        f64::from(pos.y) + 0.5,
        f64::from(pos.z) + 0.5,
    ]
}

/// `level.playSound(except, x, y, z, sound, source, volume, pitch)`.
fn play_sound(
    world: &mut dyn BlockWorld,
    sound: &str,
    source: SoundSource,
    pos: [f64; 3],
    volume: f32,
    pitch: f32,
    except: Option<i32>,
) {
    if let Some(sound) = sound_id(sound) {
        world.context().events.push(WorldEvent::Sound {
            sound,
            source,
            pos,
            volume,
            pitch,
            except,
        });
    }
}

#[cfg(test)]
mod tests {
    use plank_data::blocks::{block, default_state};
    use plank_types::Vec3;

    use super::*;
    use crate::blocks::families::state::get_bool;
    use crate::blocks::sign::SignEditors;
    use crate::interaction::rules::SpawnProtection;
    use crate::loot::random::LegacyRandom;
    use crate::world::memory::MemoryWorld;
    use crate::world::ticks::{TickKind, has_scheduled_tick};

    /// The user's entity id.
    const ME: i32 = 7;

    const SUCCESS: InteractionResult = InteractionResult::Success(SwingSource::Client);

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

    fn item(name: &str, count: i32) -> ItemStack {
        ItemStack::of(ItemId::from_name(name).unwrap(), count)
    }

    fn named(stack: &ItemStack) -> (&'static str, i32) {
        if stack.is_empty() {
            return ("air", 0);
        }
        (stack.item().name(), stack.count())
    }

    /// Stone at y −1 for x and z in −3..=3.
    fn floor() -> MemoryWorld {
        let mut world = MemoryWorld::new();
        for x in -3..=3 {
            for z in -3..=3 {
                world.put(p(x, -1, z), s("stone"));
            }
        }
        world
    }

    /// A player standing at y 0 with their eyes over (`x`, `z`), looking straight down.
    fn looking_down(mode: GameMode, x: f64, z: f64) -> Placer {
        Placer {
            entity_id: ME,
            uuid: 0xAB,
            mode,
            yaw: 0.0,
            pitch: 90.0,
            eyes: Vec3::new(x, 1.62, z),
            feet: Vec3::new(x, 0.0, z),
            secondary_use: false,
            op_level: 0,
        }
    }

    fn survival() -> Placer {
        looking_down(GameMode::Survival, 0.5, 0.5)
    }

    fn creative() -> Placer {
        looking_down(GameMode::Creative, 0.5, 0.5)
    }

    /// `use_item_with` for `who` holding `stack`, with the reach and protection of `item_use`.
    fn use_bucket(
        world: &mut MemoryWorld,
        who: &Placer,
        stack: &mut ItemStack,
        item_use: &mut ItemUse,
    ) -> Option<UseOutcome> {
        let mut signs = SignEditors::new();
        let mut random = LegacyRandom::new(1);
        let mut hook = |_: &mut dyn BlockWorld, _: &Placer, _: BlockPos, _: u16| None;
        let mut context = UseContext {
            luck: 0.0,
            fall_flying: false,
            placer: who,
            signs: &mut signs,
            random: &mut random,
            containers: &mut hook,
            hotbar: None,
        };
        use_item_with(world, &mut context, stack, item_use)
    }

    /// One use with a reach of 4.5 and no protection: the result and the stack for the
    /// inventory.
    fn click(
        world: &mut MemoryWorld,
        who: &Placer,
        stack: &mut ItemStack,
    ) -> (InteractionResult, Option<GiveItem>) {
        let mut item_use = ItemUse::new(4.5);
        let outcome = use_bucket(world, who, stack, &mut item_use).expect("a bucket");
        assert!(outcome.replies.is_empty());
        (outcome.result, item_use.give)
    }

    /// A sound in the outbox: name, category, position, volume, pitch, the player left out.
    #[derive(Debug, Clone, PartialEq)]
    struct Heard {
        name: String,
        source: SoundSource,
        pos: [f64; 3],
        volume: f32,
        pitch: f32,
        except: Option<i32>,
    }

    /// The sounds in the outbox, in order; the outbox is emptied.
    fn heard(world: &mut MemoryWorld) -> Vec<Heard> {
        let registry = plank_data::registry::static_registry("minecraft:sound_event").unwrap();
        world
            .context()
            .events
            .drain()
            .filter_map(|event| match event {
                WorldEvent::Sound {
                    sound,
                    source,
                    pos,
                    volume,
                    pitch,
                    except,
                } => Some(Heard {
                    name: registry.entry(sound).unwrap().to_owned(),
                    source,
                    pos,
                    volume,
                    pitch,
                    except,
                }),
                _ => None,
            })
            .collect()
    }

    /// The bucket sound `name` at the centre of `pos`, for everyone but `except`.
    fn at_block(name: &str, pos: BlockPos, except: Option<i32>) -> Heard {
        Heard {
            name: format!("minecraft:{name}"),
            source: SoundSource::Blocks,
            pos: center(pos),
            volume: 1.0,
            pitch: 1.0,
            except,
        }
    }

    /// The pickup sound `name` at the feet of `who`, for everyone else.
    fn at_feet(name: &str, who: &Placer) -> Heard {
        Heard {
            name: format!("minecraft:{name}"),
            source: SoundSource::Players,
            pos: [who.feet.x, who.feet.y, who.feet.z],
            volume: 1.0,
            pitch: 1.0,
            except: Some(who.entity_id),
        }
    }

    /// The level events in the outbox (event, position).
    fn level_events(world: &MemoryWorld) -> Vec<(i32, BlockPos)> {
        world
            .context_ref()
            .events
            .events()
            .iter()
            .filter_map(|event| match *event {
                WorldEvent::LevelEvent { event, pos, .. } => Some((event, pos)),
                _ => None,
            })
            .collect()
    }

    /// Filling a bucket fires `filled_bucket` with the taken stack and awards the used
    /// statistic; pouring one fires `placed_block` and awards its used statistic.
    #[test]
    fn fill_and_pour_award_their_triggers_and_statistics() {
        let mut world = floor();
        let awards = crate::award::RecordingAwards::default();
        world.context().award = Box::new(awards.clone());
        world.put(p(0, 0, 0), s("water"));
        let who = survival();
        let mut stack = item("bucket", 1);
        assert_eq!(click(&mut world, &who, &mut stack), (SUCCESS, None));
        assert_eq!(
            *awards.items.lock().unwrap(),
            [(
                ME,
                "minecraft:filled_bucket",
                "minecraft:water_bucket".to_owned()
            )]
        );
        let log = awards.log.lock().unwrap().clone();
        assert!(
            log.iter()
                .any(|line| line == &format!("award:{ME}:Used:minecraft:bucket:1")),
            "{log:?}"
        );
        assert_eq!(click(&mut world, &who, &mut stack), (SUCCESS, None));
        let log = awards.log.lock().unwrap().clone();
        assert!(
            log.iter()
                .any(|line| line == &format!("award:{ME}:Used:minecraft:water_bucket:1")),
            "{log:?}"
        );
        assert!(
            log.iter()
                .any(|line| line.starts_with(&format!("placed_block:{ME}:"))),
            "the pour fires placed_block: {log:?}"
        );
    }

    #[test]
    fn fill_and_empty_cases() {
        // Water on the floor: the ray ignores fluids for a full bucket, so the source goes
        // above the clicked stone, and survival gets the empty bucket back.
        let mut world = floor();
        let who = survival();
        let mut stack = item("water_bucket", 1);
        assert_eq!(click(&mut world, &who, &mut stack), (SUCCESS, None));
        assert_eq!(world.state(p(0, 0, 0)), s("water"));
        assert!(has_scheduled_tick(
            &world,
            TickKind::Fluid,
            p(0, 0, 0),
            WATER
        ));
        assert_eq!(named(&stack), ("minecraft:bucket", 1));
        assert_eq!(
            heard(&mut world),
            [at_block("item.bucket.empty", p(0, 0, 0), Some(ME))]
        );
        // The empty bucket stops at the source's surface and picks it up (flags 11), with
        // the pickup sound at the player for the others.
        assert_eq!(click(&mut world, &who, &mut stack), (SUCCESS, None));
        assert_eq!(world.state(p(0, 0, 0)), 0);
        assert_eq!(named(&stack), ("minecraft:water_bucket", 1));
        assert_eq!(heard(&mut world), [at_feet("item.bucket.fill", &who)]);
        // Nothing to pick up: the ray reaches the stone, which is not a bucket pickup.
        let mut empty = item("bucket", 1);
        assert_eq!(
            click(&mut world, &who, &mut empty).0,
            InteractionResult::Fail
        );
        assert_eq!(named(&empty), ("minecraft:bucket", 1));

        // Lava, with its own sounds.
        let mut stack = item("lava_bucket", 1);
        assert_eq!(click(&mut world, &who, &mut stack), (SUCCESS, None));
        assert_eq!(world.state(p(0, 0, 0)), s("lava"));
        assert_eq!(
            heard(&mut world),
            [at_block("item.bucket.empty_lava", p(0, 0, 0), Some(ME))]
        );
        assert_eq!(click(&mut world, &who, &mut stack), (SUCCESS, None));
        assert_eq!(named(&stack), ("minecraft:lava_bucket", 1));
        assert_eq!(heard(&mut world), [at_feet("item.bucket.fill_lava", &who)]);

        // Flowing water is not a source: the empty bucket's ray passes through it.
        world.put(p(0, 0, 0), sw("water", &[("level", "3")]));
        let mut empty = item("bucket", 1);
        assert_eq!(
            click(&mut world, &who, &mut empty).0,
            InteractionResult::Fail
        );

        // One bucket of a stack of three: the filled bucket goes to the inventory.
        world.put(p(0, 0, 0), s("water"));
        let mut stack = item("bucket", 3);
        let (result, give) = click(&mut world, &who, &mut stack);
        assert_eq!(result, SUCCESS);
        assert_eq!(named(&stack), ("minecraft:bucket", 2));
        assert_eq!(
            give,
            Some(GiveItem {
                stack: item("water_bucket", 1),
                unless_present: false
            })
        );

        // Creative players keep their stack: a filled bucket goes to the inventory unless one
        // is there, and an emptied bucket stays full.
        world.put(p(0, 0, 0), s("water"));
        let mut stack = item("bucket", 1);
        let (result, give) = click(&mut world, &creative(), &mut stack);
        assert_eq!(result, SUCCESS);
        assert_eq!(world.state(p(0, 0, 0)), 0);
        assert_eq!(named(&stack), ("minecraft:bucket", 1));
        assert_eq!(
            give,
            Some(GiveItem {
                stack: item("water_bucket", 1),
                unless_present: true
            })
        );
        let mut stack = item("water_bucket", 1);
        assert_eq!(click(&mut world, &creative(), &mut stack), (SUCCESS, None));
        assert_eq!(world.state(p(0, 0, 0)), s("water"));
        assert_eq!(named(&stack), ("minecraft:water_bucket", 1));
    }

    #[test]
    fn replaceable_targets_and_misses() {
        // Onto short grass the ray misses (outside its outline column): the grass is
        // destroyed with its drops (2001) and the source takes its place.
        let mut world = floor();
        world.put(p(1, 0, 0), s("short_grass"));
        let mut stack = item("water_bucket", 1);
        let who = looking_down(GameMode::Survival, 1.05, 0.5);
        assert_eq!(click(&mut world, &who, &mut stack), (SUCCESS, None));
        assert_eq!(world.state(p(1, 0, 0)), s("water"));
        assert_eq!(level_events(&world), [(2001, p(1, 0, 0))]);
        assert!(world.context_ref().events.events().iter().any(
            |event| matches!(event, WorldEvent::DropResources { pos, .. } if *pos == p(1, 0, 0))
        ));
        heard(&mut world);
        // A tall grass's outline is a full block: from eyes inside its upper half the hit is
        // "inside", facing up, and the water goes above the plant.
        let lower = sw("tall_grass", &[("half", "lower")]);
        let upper = sw("tall_grass", &[("half", "upper")]);
        world.put(p(2, 0, 0), lower);
        world.put(p(2, 1, 0), upper);
        let mut stack = item("water_bucket", 1);
        let who = looking_down(GameMode::Survival, 2.05, 0.5);
        assert_eq!(click(&mut world, &who, &mut stack), (SUCCESS, None));
        assert_eq!(world.state(p(2, 2, 0)), s("water"));
        assert_eq!(
            (world.state(p(2, 0, 0)), world.state(p(2, 1, 0))),
            (lower, upper)
        );
        // Poured into its lower half (a dispenser's target), the lower half is destroyed with
        // its drops, the upper half follows and the source takes the lower half.
        world.put(p(2, 0, 2), lower);
        world.put(p(2, 1, 2), upper);
        let water = item("water_bucket", 1);
        assert!(empty_contents(&mut world, None, &water, p(2, 0, 2), None));
        assert_eq!(world.state(p(2, 0, 2)), s("water"));
        assert_eq!(world.state(p(2, 1, 2)), 0);
        // Aimed at the grass itself, the water goes above it (the clicked block's face).
        world.put(p(3, -1, 0), s("grass_block"));
        world.put(p(3, 0, 0), s("short_grass"));
        let mut stack = item("water_bucket", 1);
        let who = looking_down(GameMode::Survival, 3.5, 0.5);
        assert_eq!(click(&mut world, &who, &mut stack), (SUCCESS, None));
        assert_eq!(world.state(p(3, 0, 0)), s("short_grass"));
        assert_eq!(world.state(p(3, 1, 0)), s("water"));

        // Looking into the sky: a miss passes.
        let sky = Placer {
            pitch: -90.0,
            ..survival()
        };
        let mut stack = item("water_bucket", 1);
        assert_eq!(
            click(&mut world, &sky, &mut stack).0,
            InteractionResult::Pass
        );
        assert_eq!(named(&stack), ("minecraft:water_bucket", 1));
    }

    #[test]
    fn bubble_columns_and_powder_snow_fill() {
        let mut world = floor();
        let who = survival();
        // A bubble column is a water source to the ray and gives a water bucket.
        world.put(p(0, -1, 0), s("soul_sand"));
        world.put(p(0, 0, 0), s("bubble_column"));
        let mut stack = item("bucket", 1);
        assert_eq!(click(&mut world, &who, &mut stack), (SUCCESS, None));
        assert_eq!(world.state(p(0, 0, 0)), 0);
        assert_eq!(named(&stack), ("minecraft:water_bucket", 1));
        assert_eq!(heard(&mut world), [at_feet("item.bucket.fill", &who)]);
        // Powder snow: air with flags 11, its break event for everyone, its own sound.
        world.put(p(0, -1, 0), s("stone"));
        world.put(p(0, 0, 0), s("powder_snow"));
        let mut stack = item("bucket", 1);
        assert_eq!(click(&mut world, &who, &mut stack), (SUCCESS, None));
        assert_eq!(world.state(p(0, 0, 0)), 0);
        assert_eq!(named(&stack), ("minecraft:powder_snow_bucket", 1));
        assert_eq!(level_events(&world), [(2001, p(0, 0, 0))]);
        assert_eq!(
            heard(&mut world),
            [at_feet("item.bucket.fill_powder_snow", &who)]
        );
    }

    #[test]
    fn waterlog_by_bucket() {
        let mut world = floor();
        let who = survival();
        let slab = sw("oak_slab", &[("type", "bottom")]);
        world.put(p(0, 0, 0), slab);
        // Water into the clicked container: waterlogged with flags 3, a water tick in 5.
        let mut stack = item("water_bucket", 1);
        assert_eq!(click(&mut world, &who, &mut stack), (SUCCESS, None));
        assert!(get_bool(world.state(p(0, 0, 0)), "waterlogged"));
        assert_eq!(world.state(p(0, 1, 0)), 0);
        assert!(has_scheduled_tick(
            &world,
            TickKind::Fluid,
            p(0, 0, 0),
            WATER
        ));
        assert_eq!(named(&stack), ("minecraft:bucket", 1));
        assert_eq!(
            heard(&mut world),
            [at_block("item.bucket.empty", p(0, 0, 0), Some(ME))]
        );
        // Already waterlogged: nothing changes, but the bucket still empties.
        let mut stack = item("water_bucket", 1);
        assert_eq!(click(&mut world, &who, &mut stack), (SUCCESS, None));
        assert_eq!(named(&stack), ("minecraft:bucket", 1));
        assert_eq!(world.state(p(0, 1, 0)), 0);
        heard(&mut world);
        // Drained: the ray stops at the water surface above the slab.
        let mut stack = item("bucket", 1);
        assert_eq!(click(&mut world, &who, &mut stack), (SUCCESS, None));
        assert_eq!(world.state(p(0, 0, 0)), slab);
        assert_eq!(named(&stack), ("minecraft:water_bucket", 1));
        assert_eq!(heard(&mut world), [at_feet("item.bucket.fill", &who)]);
        // A double slab refuses water: the bucket pours above it instead.
        world.put(p(0, 0, 0), sw("oak_slab", &[("type", "double")]));
        let mut stack = item("water_bucket", 1);
        assert_eq!(click(&mut world, &who, &mut stack), (SUCCESS, None));
        assert_eq!(world.state(p(0, 1, 0)), s("water"));
        world.put(p(0, 1, 0), 0);

        // Lava never goes into a container: on a chest it lands above.
        world.put(p(0, 0, 0), s("chest"));
        let mut stack = item("lava_bucket", 1);
        assert_eq!(click(&mut world, &who, &mut stack), (SUCCESS, None));
        assert!(!get_bool(world.state(p(0, 0, 0)), "waterlogged"));
        assert_eq!(world.state(p(0, 1, 0)), s("lava"));
        world.put(p(0, 1, 0), 0);
        heard(&mut world);

        // A lit campfire goes out with its sound, then the bucket's.
        world.put(p(0, 0, 0), s("campfire"));
        assert!(get_bool(world.state(p(0, 0, 0)), "lit"));
        let mut stack = item("water_bucket", 1);
        assert_eq!(click(&mut world, &who, &mut stack), (SUCCESS, None));
        let campfire = world.state(p(0, 0, 0));
        assert!(get_bool(campfire, "waterlogged") && !get_bool(campfire, "lit"));
        let names: Vec<String> = heard(&mut world).into_iter().map(|h| h.name).collect();
        assert_eq!(
            names,
            [
                "minecraft:entity.generic.extinguish_fire",
                "minecraft:item.bucket.empty"
            ]
        );

        // Barriers take and give water only for creative players.
        let barrier = s("barrier");
        world.put(p(0, 0, 0), barrier);
        let mut stack = item("water_bucket", 1);
        assert_eq!(click(&mut world, &who, &mut stack), (SUCCESS, None));
        assert_eq!(world.state(p(0, 0, 0)), barrier);
        assert_eq!(world.state(p(0, 1, 0)), s("water"));
        world.put(p(0, 1, 0), 0);
        let mut stack = item("water_bucket", 1);
        assert_eq!(click(&mut world, &creative(), &mut stack), (SUCCESS, None));
        let wet = world.state(p(0, 0, 0));
        assert!(get_bool(wet, "waterlogged"));
        let mut stack = item("bucket", 1);
        assert_eq!(
            click(&mut world, &who, &mut stack).0,
            InteractionResult::Fail
        );
        assert_eq!(world.state(p(0, 0, 0)), wet);
        let (result, give) = click(&mut world, &creative(), &mut stack);
        assert_eq!(result, SUCCESS);
        assert_eq!(world.state(p(0, 0, 0)), barrier);
        assert_eq!(give.map(|g| g.stack), Some(item("water_bucket", 1)));
    }

    #[test]
    fn sneaking_rule() {
        let mut world = floor();
        let sneaking = Placer {
            secondary_use: true,
            ..survival()
        };
        let slab = sw("oak_slab", &[("type", "bottom")]);
        world.put(p(0, 0, 0), slab);
        // A sneaking player does not waterlog the clicked block: the retry (with no hit, so no
        // sneaking rule) pours next to the clicked face.
        let mut stack = item("water_bucket", 1);
        assert_eq!(click(&mut world, &sneaking, &mut stack), (SUCCESS, None));
        assert_eq!(world.state(p(0, 0, 0)), slab);
        assert_eq!(world.state(p(0, 1, 0)), s("water"));
        // Air takes the fluid whatever the player does.
        let mut world = floor();
        let mut stack = item("water_bucket", 1);
        assert_eq!(click(&mut world, &sneaking, &mut stack), (SUCCESS, None));
        assert_eq!(world.state(p(0, 0, 0)), s("water"));
        // A replaceable block is refused once, then taken by the retry at the same place.
        let mut world = floor();
        world.put(p(1, 0, 0), s("short_grass"));
        let who = Placer {
            secondary_use: true,
            ..looking_down(GameMode::Survival, 1.05, 0.5)
        };
        let mut stack = item("water_bucket", 1);
        assert_eq!(click(&mut world, &who, &mut stack), (SUCCESS, None));
        assert_eq!(world.state(p(1, 0, 0)), s("water"));
        // The dispensers' entry point has no user, so no sneaking rule and no one left out.
        let mut world = floor();
        world.put(p(0, 0, 0), slab);
        let water = item("water_bucket", 1);
        assert!(empty_contents(&mut world, None, &water, p(0, 0, 0), None));
        assert!(get_bool(world.state(p(0, 0, 0)), "waterlogged"));
        assert_eq!(
            heard(&mut world),
            [at_block("item.bucket.empty", p(0, 0, 0), None)]
        );
    }

    #[test]
    fn pour_into_source_succeeds() {
        // The full bucket's ray passes through the source to the stone; writing the same
        // source changes nothing, yet the bucket empties with its sound.
        let mut world = floor();
        world.put(p(0, 0, 0), s("water"));
        let who = survival();
        let mut stack = item("water_bucket", 1);
        assert_eq!(click(&mut world, &who, &mut stack), (SUCCESS, None));
        assert_eq!(world.state(p(0, 0, 0)), s("water"));
        assert!(world.changed().is_empty(), "{:?}", world.changed());
        assert_eq!(named(&stack), ("minecraft:bucket", 1));
        assert_eq!(
            heard(&mut world),
            [at_block("item.bucket.empty", p(0, 0, 0), Some(ME))]
        );
        // Into flowing water the source is written; lava replaces water (a liquid is never
        // destroyed with drops).
        world.put(p(0, 0, 0), sw("water", &[("level", "3")]));
        let mut stack = item("water_bucket", 1);
        assert_eq!(click(&mut world, &who, &mut stack), (SUCCESS, None));
        assert_eq!(world.state(p(0, 0, 0)), s("water"));
        let mut stack = item("lava_bucket", 1);
        assert_eq!(click(&mut world, &who, &mut stack), (SUCCESS, None));
        assert_eq!(world.state(p(0, 0, 0)), s("lava"));
        assert!(level_events(&world).is_empty());
        // Above the build height the write fails and the use with it.
        let mut world = MemoryWorld::new();
        world.put(p(0, 319, 0), s("stone"));
        let high = Placer {
            eyes: Vec3::new(0.5, 321.62, 0.5),
            feet: Vec3::new(0.5, 320.0, 0.5),
            ..survival()
        };
        let mut stack = item("water_bucket", 1);
        assert_eq!(
            click(&mut world, &high, &mut stack).0,
            InteractionResult::Fail
        );
        assert_eq!(named(&stack), ("minecraft:water_bucket", 1));
        assert!(heard(&mut world).is_empty());
    }

    #[test]
    fn water_evaporates_where_the_dimension_says_so() {
        let mut world = floor();
        world.context().environment.water_evaporates = true;
        let who = survival();
        let mut stack = item("water_bucket", 1);
        assert_eq!(click(&mut world, &who, &mut stack), (SUCCESS, None));
        assert_eq!(world.state(p(0, 0, 0)), 0);
        assert_eq!(named(&stack), ("minecraft:bucket", 1));
        let sounds = heard(&mut world);
        assert_eq!(sounds.len(), 1);
        let hiss = &sounds[0];
        assert_eq!(hiss.name, "minecraft:block.fire.extinguish");
        assert_eq!(
            (hiss.source, hiss.pos, hiss.volume, hiss.except),
            (SoundSource::Blocks, center(p(0, 0, 0)), 0.5, Some(ME))
        );
        assert!((1.8..=3.4).contains(&hiss.pitch), "{}", hiss.pitch);
        // Lava does not evaporate.
        let mut stack = item("lava_bucket", 1);
        assert_eq!(click(&mut world, &who, &mut stack), (SUCCESS, None));
        assert_eq!(world.state(p(0, 0, 0)), s("lava"));
    }

    /// R2-B3: 26.4 only evaporates inside the level's valid bounds; outside, nothing happens
    /// and the bucket keeps its water (26.3 empties it anywhere).
    #[test]
    fn evaporating_water_outside_the_world_bounds_is_kept_only_in_26_4() {
        use plank_data::{GameVersion, game_data};

        for version in [GameVersion::V26_3, GameVersion::V26_4] {
            game_data::with_version(version, || {
                let mut world = floor();
                world.context().environment.water_evaporates = true;
                let outside = p(0, world.min_y() - 1, 0);
                let stack = item("water_bucket", 1);
                let poured = empty_contents(&mut world, Some(&survival()), &stack, outside, None);
                let sounds = heard(&mut world);
                if version == GameVersion::V26_4 {
                    assert!(!poured);
                    assert!(sounds.is_empty());
                } else {
                    assert!(poured);
                    assert_eq!(sounds.len(), 1);
                    assert_eq!(sounds[0].name, "minecraft:block.fire.extinguish");
                }
            });
        }
    }

    #[test]
    fn powder_snow_bucket() {
        let mut world = floor();
        // Used without a block target it is not a bucket: the block item rules decide.
        let mut stack = item("powder_snow_bucket", 1);
        let mut item_use = ItemUse::new(4.5);
        assert!(use_bucket(&mut world, &survival(), &mut stack, &mut item_use).is_none());
        // Dispensers pour it into air only (flags 3), with its sound for everyone.
        assert!(empty_contents(&mut world, None, &stack, p(0, 0, 0), None));
        assert_eq!(world.state(p(0, 0, 0)), s("powder_snow"));
        assert_eq!(
            heard(&mut world),
            [at_block("item.bucket.empty_powder_snow", p(0, 0, 0), None)]
        );
        assert!(!empty_contents(&mut world, None, &stack, p(0, 0, 0), None));
        assert!(!empty_contents(&mut world, None, &stack, p(0, -1, 0), None));
        // The empty bucket's entry point for dispensers picks it up without a sound.
        assert_eq!(
            pickup(&mut world, None, p(0, 0, 0)).map(|s| named(&s)),
            Some(("minecraft:powder_snow_bucket", 1))
        );
        assert!(heard(&mut world).is_empty());
        assert_eq!(pickup(&mut world, None, p(0, -1, 0)), None);
    }

    /// M11b FI: a fish bucket pours its water with the fish's empty sound (neutral), spawns its
    /// fish there from the bucket's data (`FromBucket`, the salmon's size) and leaves an empty
    /// bucket in a survival hand.
    #[test]
    fn fish_bucket_pours_water_and_spawns_its_fish() {
        use plank_items::components::{ComponentType, ComponentValue};

        use crate::entity::EntityKind;
        use crate::entity::mob::species::{SalmonSize, Species};

        let mut world = floor();
        let who = survival();
        let mut stack = item("salmon_bucket", 1);
        stack.set(ComponentType::SALMON_SIZE, ComponentValue::Enum(2));
        let (result, give) = click(&mut world, &who, &mut stack);
        assert_eq!(result, SUCCESS);
        assert_eq!(give, None);
        assert_eq!(named(&stack), ("minecraft:bucket", 1));
        assert_eq!(world.state(p(0, 0, 0)), s("water"));
        let sounds = heard(&mut world);
        assert_eq!(
            sounds.first().map(|h| (h.name.as_str(), h.source)),
            Some(("minecraft:item.bucket.empty_fish", SoundSource::Neutral))
        );
        let fish: Vec<_> = world
            .context_ref()
            .entities
            .iter()
            .filter_map(|entity| match &entity.kind {
                EntityKind::Mob(mob) => Some((entity.base.pos, mob.species.clone())),
                _ => None,
            })
            .collect();
        assert_eq!(fish.len(), 1, "{fish:?}");
        let (pos, species) = &fish[0];
        assert_eq!((pos.x, pos.y, pos.z), (0.5, 0.0, 0.5));
        match species {
            Species::Salmon(salmon) => {
                assert!(salmon.from_bucket);
                assert_eq!(salmon.size, SalmonSize::Large);
            }
            other => panic!("not a salmon: {other:?}"),
        }
    }

    #[test]
    fn mob_bucket_passes() {
        use plank_items::components::{ComponentType, ComponentValue};

        use crate::entity::EntityKind;
        use crate::entity::mob::species::Species;

        // AX: an axolotl bucket pours its water and spawns the axolotl with its variant.
        let mut world = floor();
        world.listen(p(0, 0, 0), 16);
        let mut stack = item("axolotl_bucket", 1);
        stack.set(ComponentType::AXOLOTL_VARIANT, ComponentValue::Enum(3));
        let (result, give) = click(&mut world, &survival(), &mut stack);
        assert_eq!((result, give), (SUCCESS, None));
        assert_eq!(named(&stack), ("minecraft:bucket", 1));
        assert_eq!(world.state(p(0, 0, 0)), s("water"));
        let sounds = heard(&mut world);
        assert_eq!(
            sounds.first().map(|h| (h.name.as_str(), h.source)),
            Some(("minecraft:item.bucket.empty_axolotl", SoundSource::Neutral))
        );
        let axolotls: Vec<_> = world
            .context_ref()
            .entities
            .iter()
            .filter_map(|entity| match &entity.kind {
                EntityKind::Mob(mob) => match &mob.species {
                    Species::Axolotl(data) => Some((data.variant, data.from_bucket)),
                    _ => None,
                },
                _ => None,
            })
            .collect();
        assert_eq!(
            axolotls,
            [(plank_items::components::scalar::AxolotlVariant::Cyan, true)]
        );
        // `MobBucketItem.checkExtraContent`: the release posts `entity_place` at the target,
        // with the player as source (after the water's `fluid_place`).
        assert_eq!(
            world
                .take_game_events()
                .into_iter()
                .filter(|post| post.event == crate::world::game_event::GameEvent::ENTITY_PLACE)
                .collect::<Vec<_>>(),
            [crate::world::memory::GameEventPost {
                event: crate::world::game_event::GameEvent::ENTITY_PLACE,
                origin: Vec3::new(0.5, 0.5, 0.5),
                context: crate::world::game_event::GameEventContext::of(
                    crate::entity::EntityRef::Player(ME)
                ),
            }]
        );

        // A tadpole bucket: the age comes back from the bucket data.
        let mut world = floor();
        let mut stack = item("tadpole_bucket", 1);
        let mut tag = plank_nbt::Compound::new();
        tag.insert("Age", 120);
        stack.set(
            ComponentType::BUCKET_ENTITY_DATA,
            ComponentValue::Nbt(std::sync::Arc::new(
                plank_items::components::nbt::CustomData(tag),
            )),
        );
        let (result, give) = click(&mut world, &survival(), &mut stack);
        assert_eq!((result, give), (SUCCESS, None));
        assert_eq!(world.state(p(0, 0, 0)), s("water"));
        let tadpole_age =
            world
                .context_ref()
                .entities
                .iter()
                .find_map(|entity| match &entity.kind {
                    EntityKind::Mob(mob) => match &mob.species {
                        Species::Tadpole(data) => Some(data.age),
                        _ => None,
                    },
                    _ => None,
                });
        assert_eq!(tadpole_age, Some(120));

        // The sulfur cube bucket (no fluid) posts it too.
        let mut world = floor();
        world.listen(p(0, 0, 0), 16);
        let mut sulfur = item("sulfur_cube_bucket", 1);
        let (result, give) = click(&mut world, &survival(), &mut sulfur);
        assert_eq!((result, give), (SUCCESS, None));
        assert_eq!(
            world
                .take_game_events()
                .into_iter()
                .filter(|post| post.event == crate::world::game_event::GameEvent::ENTITY_PLACE)
                .collect::<Vec<_>>(),
            [crate::world::memory::GameEventPost {
                event: crate::world::game_event::GameEvent::ENTITY_PLACE,
                origin: Vec3::new(0.5, 0.5, 0.5),
                context: crate::world::game_event::GameEventContext::of(
                    crate::entity::EntityRef::Player(ME)
                ),
            }]
        );

        // Milk is drunk, not poured.
        let mut world = floor();
        let mut milk = item("milk_bucket", 1);
        let mut item_use = ItemUse::new(4.5);
        assert!(use_bucket(&mut world, &survival(), &mut milk, &mut item_use).is_none());
    }

    #[test]
    fn spawn_protection_refuses() {
        let mut world = floor();
        let protection = SpawnProtection {
            spawn: p(0, 0, 0),
            radius: 16,
            any_ops: true,
            is_op: false,
            in_spawn_dimension: true,
        };
        let mut item_use = ItemUse {
            protection: Some(protection),
            ..ItemUse::new(4.5)
        };
        let mut stack = item("water_bucket", 1);
        let outcome = use_bucket(&mut world, &survival(), &mut stack, &mut item_use).unwrap();
        assert_eq!(outcome.result, InteractionResult::Fail);
        assert_eq!(world.state(p(0, 0, 0)), 0);
        assert_eq!(named(&stack), ("minecraft:water_bucket", 1));
        // An operator is not protected against.
        let mut item_use = ItemUse {
            protection: Some(SpawnProtection {
                is_op: true,
                ..protection
            }),
            ..ItemUse::new(4.5)
        };
        let outcome = use_bucket(&mut world, &survival(), &mut stack, &mut item_use).unwrap();
        assert_eq!(outcome.result, SUCCESS);
        // The world border refuses too.
        let border = crate::world::WorldBorder::new();
        assert!(may_interact(None, &border, p(0, 0, 0)));
        assert!(!may_interact(None, &border, p(30_000_000, 0, 0)));
        // Adventure players need a matching `can_place_on`.
        let mut world = floor();
        let mut stack = item("water_bucket", 1);
        let adventure = looking_down(GameMode::Adventure, 0.5, 0.5);
        assert_eq!(
            click(&mut world, &adventure, &mut stack).0,
            InteractionResult::Fail
        );
        assert_eq!(world.state(p(0, 0, 0)), 0);
    }

    /// Paper's bucket events refuse a cell outside the border: the bucket keeps its content.
    #[test]
    fn a_bucket_empties_nothing_outside_the_border() {
        for name in [
            "minecraft:water_bucket",
            "minecraft:lava_bucket",
            "minecraft:cod_bucket",
        ] {
            let mut world = MemoryWorld::new();
            world.put(p(7, 1, 0), s("stone"));
            let mut border = crate::world::WorldBorder::new();
            let _ = border.set_size(16.0);
            world.set_border(border);
            // From outside, at the side of the block that faces out.
            let mut who = looking_down(GameMode::Survival, 9.5, 0.5);
            who.yaw = 90.0;
            who.pitch = 0.0;
            let mut stack = item(name, 1);
            let (result, give) = click(&mut world, &who, &mut stack);
            assert_eq!(result, InteractionResult::Fail, "{name}");
            assert_eq!(world.state(p(8, 1, 0)), 0, "{name}");
            assert_eq!((stack, give), (item(name, 1), None), "{name}");
        }
    }
}
