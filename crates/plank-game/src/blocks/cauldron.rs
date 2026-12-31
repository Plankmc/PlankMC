//! Cauldrons (design D18, D33; package DC in W2, CA in W3): filling by precipitation, the
//! fill by a dripping stalactite's scheduled tick, and the hand interactions
//! (`AbstractCauldronBlock.useItemOn` over the four `CauldronInteractions` dispatchers:
//! buckets and bottles in and out, and washing dyed leather armour, banners and shulker
//! boxes in water, each at most one level per click).
//!
//! Precipitation (`CauldronBlock.handlePrecipitation`, `LayeredCauldronBlock.handlePrecipitation`)
//! draws one `nextFloat` from the level random first ([`should_handle_precipitation`]: below
//! 0.05 under rain, 0.1 under snow, never without precipitation):
//!
//! * an empty cauldron that passes becomes a water cauldron (rain) or a powder snow cauldron
//!   (snow), level 1, `setBlockAndUpdate`;
//! * a water cauldron under rain or a powder snow cauldron under snow that passes and is below
//!   level 3 gains a level (`setBlockAndUpdate`); the draw is made even when it is full or of
//!   the other kind;
//! * a lava cauldron does nothing and draws nothing.
//!
//! The drip (`AbstractCauldronBlock.tick`, D33): a dripping stalactite schedules a block tick
//! of the cauldron's block at 50 + the fall distance ([`crate::blocks::dripstone`]). The tick
//! looks for the first free-hanging stalactite tip within 10 above, through blocks a drip
//! passes, and the fluid above that stalactite's root; a cauldron that can take it
//! ([`can_receive_drip`]: an empty one any fluid, a water cauldron water) receives it:
//!
//! * an empty cauldron becomes a water cauldron of level 1 (level event 1047) or a lava
//!   cauldron (level event 1046);
//! * a water cauldron below level 3 gains a level (level event 1047); a full one stays;
//!
//! written with `setBlockAndUpdate`. The tick runs only while the block is still the one it
//! was scheduled for (a cauldron filled by rain meanwhile ignores it).
//!
//! Paper's `CauldronLevelChangeEvent` (the cancellable event its patches wrap every level
//! change in) is not modelled (D2): without plugins every change stands, as in vanilla.
//! The level changes post their game events: `block_change` (with the new state) for the
//! precipitation, drip and lowering writes, and `fluid_place` / `fluid_pickup` (from no
//! entity) for the hand interactions.

use std::sync::Arc;

use plank_items::components::{ComponentType, ComponentValue};
use plank_items::{ItemId, ItemStack};
use plank_types::BlockPos;

use crate::blocks::dripstone::{self, DripFluid};
use crate::blocks::families::state::{default_of, get_int, with_int};
use crate::blocks::reactor::{CauldronKind, Reactor, reactor};
use crate::blocks::sign::play_block_sound;
use crate::fluids::state::fluid_state;
use crate::interaction::place_context::{Hit, Placer};
use crate::interaction::use_on::{
    InteractionResult, SwingSource, UseContext, UseOutcome, UseReply,
};
use crate::loot::random::RandomSource;
use crate::stat::{StatKind, custom};
use crate::world::events::WorldEvent;
use crate::world::flags::UpdateFlags;
use crate::world::game_event::{GameEvent, GameEventContext, block_center};
use crate::world::precipitation::Precipitation;
use crate::world::{BlockWorld, Direction, relative};

/// Level event of water dripping into a cauldron (`SOUND_DRIP_WATER_INTO_CAULDRON`).
pub const LEVEL_EVENT_DRIP_WATER: i32 = 1047;

/// Level event of lava dripping into a cauldron (`SOUND_DRIP_LAVA_INTO_CAULDRON`).
pub const LEVEL_EVENT_DRIP_LAVA: i32 = 1046;

/// The chance that rain fills an empty cauldron or raises a water cauldron's level per hit.
pub const RAIN_FILL_CHANCE: f32 = 0.05;

/// The chance that snow fills an empty cauldron or raises a powder snow cauldron's level per
/// hit.
pub const POWDER_SNOW_FILL_CHANCE: f32 = 0.1;

/// The level of a full layered cauldron.
pub const MAX_FILL_LEVEL: i32 = 3;

/// `CauldronBlock.shouldHandlePrecipitation`: one `nextFloat` of the level random below the
/// kind's chance; `false` without drawing for no precipitation.
pub fn should_handle_precipitation(world: &mut dyn BlockWorld, kind: Precipitation) -> bool {
    let chance = match kind {
        Precipitation::Rain => RAIN_FILL_CHANCE,
        Precipitation::Snow => POWDER_SNOW_FILL_CHANCE,
        Precipitation::None => return false,
    };
    world.context().random.next_float() < chance
}

/// `handlePrecipitation` of a cauldron; see the module documentation.
pub fn handle_precipitation(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    kind: Precipitation,
) {
    let Reactor::Cauldron(cauldron) = reactor(state) else {
        return;
    };
    let new_state = match cauldron {
        CauldronKind::Empty => {
            if !should_handle_precipitation(world, kind) {
                return;
            }
            let filled = match kind {
                Precipitation::Rain => plank_data::default_state!("minecraft:water_cauldron"),
                Precipitation::Snow => plank_data::default_state!("minecraft:powder_snow_cauldron"),
                Precipitation::None => None,
            };
            let Some(filled) = filled else {
                return;
            };
            filled
        }
        CauldronKind::Water | CauldronKind::PowderSnow => {
            let own = if cauldron == CauldronKind::Water {
                Precipitation::Rain
            } else {
                Precipitation::Snow
            };
            let level = get_int(state, "level").unwrap_or(MAX_FILL_LEVEL);
            if !should_handle_precipitation(world, kind) || level == MAX_FILL_LEVEL || kind != own {
                return;
            }
            with_int(state, "level", level + 1)
        }
        CauldronKind::Lava => return,
    };
    world.set_block_default(pos, new_state, UpdateFlags::ALL);
    // `CauldronBlock` posts from no entity; `LayeredCauldronBlock` with the new state.
    let context = if cauldron == CauldronKind::Empty {
        GameEventContext::default()
    } else {
        GameEventContext::of_state(new_state)
    };
    world.post_game_event(GameEvent::BLOCK_CHANGE, block_center(pos), &context);
}

/// `canReceiveStalactiteDrip`: an empty cauldron takes either fluid, a water cauldron water;
/// powder snow and lava cauldrons (and other blocks) take nothing.
pub fn can_receive_drip(state: u16, fluid: DripFluid) -> bool {
    match reactor(state) {
        Reactor::Cauldron(CauldronKind::Empty) => true,
        Reactor::Cauldron(CauldronKind::Water) => fluid == DripFluid::Water,
        _ => false,
    }
}

/// The scheduled tick: the drip of a stalactite above fills it (see the module
/// documentation).
pub fn tick(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
    let Some(tip) = dripstone::find_stalactite_tip_above_cauldron(world.as_dyn(), pos) else {
        return;
    };
    let Some(fluid) = dripstone::cauldron_fill_fluid(world.as_dyn(), tip) else {
        return;
    };
    if !can_receive_drip(state, fluid) {
        return;
    }
    let (new_state, event) = match (reactor(state), fluid) {
        (Reactor::Cauldron(CauldronKind::Empty), DripFluid::Water) => (
            plank_data::default_state!("minecraft:water_cauldron"),
            LEVEL_EVENT_DRIP_WATER,
        ),
        (Reactor::Cauldron(CauldronKind::Empty), DripFluid::Lava) => (
            plank_data::default_state!("minecraft:lava_cauldron"),
            LEVEL_EVENT_DRIP_LAVA,
        ),
        (Reactor::Cauldron(CauldronKind::Water), _) => {
            let level = get_int(state, "level").unwrap_or(MAX_FILL_LEVEL);
            if level >= MAX_FILL_LEVEL {
                return;
            }
            (
                Some(with_int(state, "level", level + 1)),
                LEVEL_EVENT_DRIP_WATER,
            )
        }
        _ => return,
    };
    let Some(new_state) = new_state else {
        return;
    };
    world.set_block_default(pos, new_state, UpdateFlags::ALL);
    world.post_game_event(
        GameEvent::BLOCK_CHANGE,
        block_center(pos),
        &GameEventContext::of_state(new_state),
    );
    world.context().events.push(WorldEvent::LevelEvent {
        event,
        pos,
        data: 0,
        global: false,
        except: None,
    });
}

/// `LayeredCauldronBlock.lowerFillLevel`: one level less (level 1 leaves an empty
/// cauldron), `setBlockAndUpdate`, then `block_change` with the new state. Returns the
/// new state.
pub fn lower_fill_level(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) -> u16 {
    let level = get_int(state, "level").unwrap_or(1);
    let new_state = if level <= 1 {
        plank_data::default_state!("minecraft:cauldron").unwrap_or(state)
    } else {
        with_int(state, "level", level - 1)
    };
    world.set_block_default(pos, new_state, UpdateFlags::ALL);
    world.post_game_event(
        GameEvent::BLOCK_CHANGE,
        block_center(pos),
        &GameEventContext::of_state(new_state),
    );
    new_state
}

/// One item of `name` (empty when the registry lacks it).
fn one(name: &str) -> ItemStack {
    ItemId::from_name(name).map_or(ItemStack::EMPTY, |item| ItemStack::of(item, 1))
}

/// The state of a layered cauldron block at `level`.
fn layered(name: &str, level: i32) -> u16 {
    default_of(name).map_or(0, |state| with_int(state, "level", level))
}

/// Whether `stack` is in the item tag `tag` (the dispatcher's tag entries).
fn in_item_tag(stack: &ItemStack, tag: &str) -> bool {
    !stack.is_empty()
        && plank_data::tags::registry_tag("minecraft:item", tag)
            .is_some_and(|tag| tag.contains(u32::from(stack.item().raw())))
}

/// `CauldronInteractions`' award pair: the custom cauldron stat, then the used item (or
/// the custom stat alone for the washing interactions).
fn award_cauldron(world: &mut dyn BlockWorld, placer: &Placer, stat: &'static str, used: &str) {
    world.context().award.award_stat(placer.entity_id, stat, 1);
    world
        .context()
        .award
        .award(placer.entity_id, StatKind::Used, used, 1);
}

/// `ItemUtils.createFilledResult(stack, player, filled, limit_creative_stack_size)`, with
/// the inventory part as a [`UseReply::GiveItem`] for the application: with the limit a
/// creative hand keeps its stack and the result is given unless an equal stack is held;
/// without it a creative hand also keeps its stack (the consume spares infinite materials)
/// and the result is always given; a survival hand loses one item and either holds the
/// result or gives it.
fn filled_result(
    placer: &Placer,
    stack: &mut ItemStack,
    filled: ItemStack,
    limit_creative: bool,
    replies: &mut Vec<UseReply>,
) {
    if placer.infinite_materials() {
        replies.push(UseReply::GiveItem {
            stack: filled,
            unless_present: limit_creative,
        });
        return;
    }
    stack.shrink(1);
    if stack.is_empty() {
        *stack = filled;
    } else {
        replies.push(UseReply::GiveItem {
            stack: filled,
            unless_present: false,
        });
    }
}

/// The shared tail of the bucket and bottle writes: the new state (`setBlockAndUpdate`),
/// the sound for everyone, then the fluid game event from no entity.
fn set_fluid(
    world: &mut dyn BlockWorld,
    pos: BlockPos,
    new_state: u16,
    sound: &str,
    event: GameEvent,
) {
    world.set_block_default(pos, new_state, UpdateFlags::ALL);
    play_block_sound(world, pos, sound);
    world.post_game_event(event, block_center(pos), &GameEventContext::default());
}

/// `CauldronInteractions.fillBucket`: a bucket scooped out of a cauldron that can fill it
/// (`can_fill`); [`InteractionResult::TryWithEmptyHand`] otherwise.
#[allow(
    clippy::too_many_arguments,
    reason = "the dispatcher's fill parameters"
)]
fn fill_bucket(
    world: &mut dyn BlockWorld,
    placer: &Placer,
    stack: &mut ItemStack,
    pos: BlockPos,
    filled: ItemStack,
    can_fill: bool,
    sound: &str,
    replies: &mut Vec<UseReply>,
) -> InteractionResult {
    if !can_fill {
        return InteractionResult::TryWithEmptyHand;
    }
    let used = stack.item().name();
    filled_result(placer, stack, filled, true, replies);
    award_cauldron(world, placer, custom::USE_CAULDRON, used);
    set_fluid(
        world,
        pos,
        plank_data::default_state!("minecraft:cauldron").unwrap_or(0),
        sound,
        GameEvent::FLUID_PICKUP,
    );
    InteractionResult::Success(SwingSource::Client)
}

/// `CauldronInteractions.emptyBucket`: a full bucket poured into the cauldron, becoming
/// `new_state` at level 3 (or the lava cauldron), with an empty bucket back.
fn empty_bucket(
    world: &mut dyn BlockWorld,
    placer: &Placer,
    stack: &mut ItemStack,
    pos: BlockPos,
    new_state: u16,
    sound: &str,
    replies: &mut Vec<UseReply>,
) -> InteractionResult {
    let used = stack.item().name();
    filled_result(placer, stack, one("minecraft:bucket"), true, replies);
    award_cauldron(world, placer, custom::FILL_CAULDRON, used);
    set_fluid(world, pos, new_state, sound, GameEvent::FLUID_PLACE);
    InteractionResult::Success(SwingSource::Client)
}

/// Whether water holds over `pos` (`isUnderWater`): the fluid state one block above is
/// in the water tag (a water source or flowing water, waterlogged blocks included).
fn under_water(world: &dyn BlockWorld, pos: BlockPos) -> bool {
    fluid_state(world.state(relative(pos, Direction::Up))).is_water()
}

/// `filledBucketInteraction` of the default bucket entries (every dispatcher): pouring a
/// lava or powder snow bucket under water is consumed with no change; water pours always.
fn pour_bucket(
    world: &mut dyn BlockWorld,
    placer: &Placer,
    stack: &mut ItemStack,
    pos: BlockPos,
    replies: &mut Vec<UseReply>,
) -> InteractionResult {
    match stack.item().name() {
        "minecraft:water_bucket" => empty_bucket(
            world,
            placer,
            stack,
            pos,
            layered("minecraft:water_cauldron", MAX_FILL_LEVEL),
            "minecraft:item.bucket.empty",
            replies,
        ),
        "minecraft:lava_bucket" if !under_water(world.as_dyn(), pos) => empty_bucket(
            world,
            placer,
            stack,
            pos,
            plank_data::default_state!("minecraft:lava_cauldron").unwrap_or(0),
            "minecraft:item.bucket.empty_lava",
            replies,
        ),
        "minecraft:powder_snow_bucket" if !under_water(world.as_dyn(), pos) => empty_bucket(
            world,
            placer,
            stack,
            pos,
            layered("minecraft:powder_snow_cauldron", MAX_FILL_LEVEL),
            "minecraft:item.bucket.empty_powder_snow",
            replies,
        ),
        "minecraft:lava_bucket" | "minecraft:powder_snow_bucket" => InteractionResult::Consume,
        _ => InteractionResult::TryWithEmptyHand,
    }
}

/// Whether `name` is a standing banner item (`Items.BANNER`: the sixteen colours, never
/// the wall banners).
fn is_banner(name: &str) -> bool {
    name.ends_with("_banner") && !name.ends_with("_wall_banner")
}

/// Whether `name` is a dyed shulker box item (`Items.DYED_SHULKER_BOX`).
fn is_dyed_shulker(name: &str) -> bool {
    name != "minecraft:shulker_box" && name.ends_with("_shulker_box")
}

/// `AbstractCauldronBlock.useItemOn`: the dispatcher's interaction for the held stack
/// (`CauldronInteractions`; see the module documentation). `None` for a block that is not
/// a cauldron; a cauldron answers every click, with
/// [`InteractionResult::TryWithEmptyHand`] for the stacks its dispatcher does not take.
/// `stack` is the used hand's stack, changed in place by the filled results.
#[allow(
    clippy::too_many_lines,
    reason = "one dispatcher arm per cauldron kind"
)]
pub fn use_item_on(
    world: &mut dyn BlockWorld,
    context: &UseContext<'_, '_>,
    stack: &mut ItemStack,
    state: u16,
    hit: Hit,
) -> Option<UseOutcome> {
    let Reactor::Cauldron(kind) = reactor(state) else {
        return None;
    };
    let placer = context.placer;
    let pos = hit.pos;
    let item_name = stack.item().name();
    let level = get_int(state, "level").unwrap_or(MAX_FILL_LEVEL);
    let mut replies: Vec<UseReply> = Vec::new();
    let result = match kind {
        CauldronKind::Empty => match item_name {
            "minecraft:potion" if crate::interaction::bottle::is_water_bottle(stack) => {
                let used = item_name;
                filled_result(
                    placer,
                    stack,
                    one("minecraft:glass_bottle"),
                    true,
                    &mut replies,
                );
                award_cauldron(world, placer, custom::USE_CAULDRON, used);
                set_fluid(
                    world,
                    pos,
                    plank_data::default_state!("minecraft:water_cauldron").unwrap_or(0),
                    "minecraft:item.bottle.empty",
                    GameEvent::FLUID_PLACE,
                );
                InteractionResult::Success(SwingSource::Client)
            }
            _ => pour_bucket(world, placer, stack, pos, &mut replies),
        },
        CauldronKind::Water => {
            if in_item_tag(stack, "minecraft:cauldron_can_remove_dye") {
                // `dyedItemIteration`: the dye comes off in place, one level down.
                if stack.has(ComponentType::DYED_COLOR) {
                    stack.remove(ComponentType::DYED_COLOR);
                    world
                        .context()
                        .award
                        .award_stat(placer.entity_id, custom::CLEAN_ARMOR, 1);
                    lower_fill_level(world, state, pos);
                    InteractionResult::Success(SwingSource::Client)
                } else {
                    InteractionResult::TryWithEmptyHand
                }
            } else {
                match item_name {
                    "minecraft:bucket" => fill_bucket(
                        world,
                        placer,
                        stack,
                        pos,
                        one("minecraft:water_bucket"),
                        level == MAX_FILL_LEVEL,
                        "minecraft:item.bucket.fill",
                        &mut replies,
                    ),
                    "minecraft:glass_bottle" => {
                        let used = item_name;
                        filled_result(
                            placer,
                            stack,
                            crate::interaction::bottle::water_bottle(),
                            true,
                            &mut replies,
                        );
                        award_cauldron(world, placer, custom::USE_CAULDRON, used);
                        lower_fill_level(world, state, pos);
                        play_block_sound(world, pos, "minecraft:item.bottle.fill");
                        world.post_game_event(
                            GameEvent::FLUID_PICKUP,
                            block_center(pos),
                            &GameEventContext::default(),
                        );
                        InteractionResult::Success(SwingSource::Client)
                    }
                    "minecraft:potion"
                        if level != MAX_FILL_LEVEL
                            && crate::interaction::bottle::is_water_bottle(stack) =>
                    {
                        let used = item_name;
                        filled_result(
                            placer,
                            stack,
                            one("minecraft:glass_bottle"),
                            true,
                            &mut replies,
                        );
                        award_cauldron(world, placer, custom::USE_CAULDRON, used);
                        set_fluid(
                            world,
                            pos,
                            with_int(state, "level", level + 1),
                            "minecraft:item.bottle.empty",
                            GameEvent::FLUID_PLACE,
                        );
                        InteractionResult::Success(SwingSource::Client)
                    }
                    "minecraft:water_bucket"
                    | "minecraft:lava_bucket"
                    | "minecraft:powder_snow_bucket" => {
                        pour_bucket(world, placer, stack, pos, &mut replies)
                    }
                    _ if is_banner(item_name) => {
                        let mut layers = match stack.get(ComponentType::BANNER_PATTERNS) {
                            Some(ComponentValue::BannerPatterns(layers)) => (**layers).clone(),
                            _ => Vec::new(),
                        };
                        if layers.is_empty() {
                            InteractionResult::TryWithEmptyHand
                        } else {
                            layers.pop();
                            let mut cleaned = stack.copy_with_count(1);
                            cleaned.set(
                                ComponentType::BANNER_PATTERNS,
                                ComponentValue::BannerPatterns(Arc::new(layers)),
                            );
                            filled_result(placer, stack, cleaned, false, &mut replies);
                            world.context().award.award_stat(
                                placer.entity_id,
                                custom::CLEAN_BANNER,
                                1,
                            );
                            lower_fill_level(world, state, pos);
                            InteractionResult::Success(SwingSource::Client)
                        }
                    }
                    _ if is_dyed_shulker(item_name) => {
                        let cleaned = ItemStack::new(
                            ItemId::from_name("minecraft:shulker_box").unwrap_or(ItemId::AIR),
                            1,
                            stack.patch().clone(),
                        );
                        filled_result(placer, stack, cleaned, false, &mut replies);
                        world.context().award.award_stat(
                            placer.entity_id,
                            custom::CLEAN_SHULKER_BOX,
                            1,
                        );
                        lower_fill_level(world, state, pos);
                        InteractionResult::Success(SwingSource::Client)
                    }
                    _ => InteractionResult::TryWithEmptyHand,
                }
            }
        }
        CauldronKind::Lava => match item_name {
            "minecraft:bucket" => fill_bucket(
                world,
                placer,
                stack,
                pos,
                one("minecraft:lava_bucket"),
                true,
                "minecraft:item.bucket.fill_lava",
                &mut replies,
            ),
            "minecraft:water_bucket" | "minecraft:lava_bucket" | "minecraft:powder_snow_bucket" => {
                pour_bucket(world, placer, stack, pos, &mut replies)
            }
            _ => InteractionResult::TryWithEmptyHand,
        },
        CauldronKind::PowderSnow => match item_name {
            "minecraft:bucket" => fill_bucket(
                world,
                placer,
                stack,
                pos,
                one("minecraft:powder_snow_bucket"),
                level == MAX_FILL_LEVEL,
                "minecraft:item.bucket.fill_powder_snow",
                &mut replies,
            ),
            "minecraft:water_bucket" | "minecraft:lava_bucket" | "minecraft:powder_snow_bucket" => {
                pour_bucket(world, placer, stack, pos, &mut replies)
            }
            _ => InteractionResult::TryWithEmptyHand,
        },
    };
    Some(UseOutcome { result, replies })
}

#[cfg(test)]
mod tests {
    use plank_data::blocks::default_state;

    use super::*;
    use crate::loot::random::LegacyRandom;
    use crate::world::memory::MemoryWorld;

    fn s(name: &str) -> u16 {
        default_state(&format!("minecraft:{name}")).unwrap()
    }

    const C: BlockPos = BlockPos::new(8, 64, 8);

    /// Every cauldron kind under every precipitation, over many seeds: one draw against the
    /// kind's chance (none for lava or without precipitation), the fill only for an empty
    /// cauldron or a layered one of the matching kind below level 3.
    #[test]
    fn handle_precipitation_draws_then_fills() {
        let water = |level: i32| with_int(s("water_cauldron"), "level", level);
        let snow = |level: i32| with_int(s("powder_snow_cauldron"), "level", level);
        let cases = [
            (s("cauldron"), Precipitation::Rain, Some(water(1))),
            (s("cauldron"), Precipitation::Snow, Some(snow(1))),
            (s("cauldron"), Precipitation::None, None),
            (water(1), Precipitation::Rain, Some(water(2))),
            (water(2), Precipitation::Rain, Some(water(3))),
            (water(3), Precipitation::Rain, None),
            (water(1), Precipitation::Snow, None),
            (snow(1), Precipitation::Snow, Some(snow(2))),
            (snow(2), Precipitation::Snow, Some(snow(3))),
            (snow(3), Precipitation::Snow, None),
            (snow(2), Precipitation::Rain, None),
            (s("lava_cauldron"), Precipitation::Rain, None),
            (s("lava_cauldron"), Precipitation::Snow, None),
        ];
        for (state, kind, filled) in cases {
            let mut fills = 0;
            // Sequential seeds give `java.util.Random` nearly equal first floats: draw them.
            let mut seeds = LegacyRandom::new(1234);
            for _ in 0..400 {
                let seed = seeds.next_long();
                let mut world = MemoryWorld::new();
                world.put(C, state);
                world.context().random = LegacyRandom::new(seed);
                let mut replay = LegacyRandom::new(seed);
                let draws = kind != Precipitation::None && state != s("lava_cauldron");
                let passes = draws
                    && replay.next_float()
                        < if kind == Precipitation::Rain {
                            0.05
                        } else {
                            0.1
                        };
                handle_precipitation(&mut world, state, C, kind);
                assert_eq!(
                    world.context_ref().random,
                    replay,
                    "{state} {kind:?}: draws"
                );
                match filled {
                    Some(new) if passes => {
                        assert_eq!(world.state(C), new, "{state} {kind:?} seed {seed}");
                        assert_eq!(world.changed(), &[C], "flags 3 send it");
                        fills += 1;
                    }
                    _ => {
                        assert_eq!(world.state(C), state, "{state} {kind:?} seed {seed}");
                        assert!(world.changed().is_empty());
                    }
                }
            }
            if filled.is_some() {
                assert!(fills > 0, "{state} {kind:?} fills sometimes");
            }
        }
    }

    /// The level events in the outbox: `(event, pos)`.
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

    /// A free-hanging stalactite tip of `block` at (8, 70, 8) under a root at 71 with
    /// `above` at 72; the tick of `cauldron` at `C` (six below the tip); returns the state
    /// after the tick and the level events.
    fn drip_tick(block: &str, above: u16, cauldron: u16) -> (u16, Vec<(i32, BlockPos)>) {
        let mut world = MemoryWorld::new();
        world.put(BlockPos::new(8, 72, 8), above);
        world.put(BlockPos::new(8, 71, 8), s("stone"));
        world.put(
            BlockPos::new(8, 70, 8),
            crate::blocks::families::state::with(s(block), "vertical_direction", "down"),
        );
        world.put(C, cauldron);
        tick(&mut world, cauldron, C);
        (world.state(C), level_events(&world))
    }

    #[test]
    fn drip_tick_fills_by_kind() {
        let water = |level: i32| with_int(s("water_cauldron"), "level", level);
        let drip = |event| vec![(event, C)];
        let cases = [
            (
                "pointed_dripstone",
                s("water"),
                s("cauldron"),
                water(1),
                drip(1047),
            ),
            (
                "pointed_dripstone",
                s("lava"),
                s("cauldron"),
                s("lava_cauldron"),
                drip(1046),
            ),
            (
                "pointed_dripstone",
                s("mud"),
                s("cauldron"),
                water(1),
                drip(1047),
            ),
            (
                "pointed_dripstone",
                s("water"),
                water(1),
                water(2),
                drip(1047),
            ),
            ("pointed_dripstone", s("water"), water(3), water(3), vec![]),
            ("pointed_dripstone", s("lava"), water(1), water(1), vec![]),
            (
                "pointed_dripstone",
                s("water"),
                s("powder_snow_cauldron"),
                s("powder_snow_cauldron"),
                vec![],
            ),
            (
                "pointed_dripstone",
                s("lava"),
                s("lava_cauldron"),
                s("lava_cauldron"),
                vec![],
            ),
            (
                "pointed_dripstone",
                s("stone"),
                s("cauldron"),
                s("cauldron"),
                vec![],
            ),
            (
                "pointed_dripstone",
                with_int(s("water"), "level", 1),
                s("cauldron"),
                s("cauldron"),
                vec![],
            ),
            // Any free-hanging speleothem tip carries the fluid at the tick.
            (
                "sulfur_spike",
                s("water"),
                s("cauldron"),
                water(1),
                drip(1047),
            ),
        ];
        for (block, above, cauldron, after, events) in cases {
            assert_eq!(
                drip_tick(block, above, cauldron),
                (after, events),
                "{block} under {above}, cauldron {cauldron}"
            );
        }
    }

    /// No tip above, a blocked path, a waterlogged tip: nothing.
    #[test]
    fn drip_tick_needs_a_free_tip() {
        let mut world = MemoryWorld::new();
        world.put(C, s("cauldron"));
        tick(&mut world, s("cauldron"), C);
        assert_eq!(world.state(C), s("cauldron"));
        let mut world = MemoryWorld::new();
        world.put(BlockPos::new(8, 72, 8), s("water"));
        world.put(BlockPos::new(8, 71, 8), s("stone"));
        let tip = crate::blocks::families::state::with(
            s("pointed_dripstone"),
            "vertical_direction",
            "down",
        );
        world.put(BlockPos::new(8, 70, 8), tip);
        world.put(BlockPos::new(8, 67, 8), s("glass"));
        world.put(C, s("cauldron"));
        tick(&mut world, s("cauldron"), C);
        assert_eq!(world.state(C), s("cauldron"));
        world.put(BlockPos::new(8, 67, 8), s("air"));
        world.put(
            BlockPos::new(8, 70, 8),
            crate::blocks::families::state::with_bool(tip, "waterlogged", true),
        );
        tick(&mut world, s("cauldron"), C);
        assert_eq!(world.state(C), s("cauldron"));
        assert!(level_events(&world).is_empty());
    }

    // ---- The hand interactions (`CauldronInteractions`) ----

    use std::sync::{Arc, Mutex};

    use plank_items::components::deep::BannerLayer;
    use plank_items::components::scalar::DyeColor;
    use plank_items::registry::{BannerPatterns, Holder, Ref};
    use plank_items::{ComponentType, ComponentValue, ItemId, ItemStack};
    use plank_types::{GameMode, Vec3};

    use crate::blocks::sign::SignEditors;
    use crate::interaction::place_context::{Hand, Hit, Placer};
    use crate::interaction::use_on::{
        InteractionResult, SwingSource, UseContext, UseOutcome, UseReply, use_item_on,
    };
    use crate::world::Direction;
    use crate::world::game_event::GameEvent;

    const ME: i32 = 7;
    const SUCCESS: InteractionResult = InteractionResult::Success(SwingSource::Client);

    /// Recorded awards: `(player, "kind:value", amount)` in call order.
    type AwardRows = Arc<Mutex<Vec<(i32, String, i32)>>>;

    /// An award sink recording the statistics the cauldron rules award and ignoring
    /// every trigger method on purpose, written out one by one (the sink trait has no
    /// defaults).
    #[derive(Debug, Default)]
    struct RecordingStatsIgnoringTriggers {
        rows: AwardRows,
    }

    impl crate::award::AwardSink for RecordingStatsIgnoringTriggers {
        fn award_stat(&mut self, player: i32, stat: &'static str, amount: i32) {
            self.rows
                .lock()
                .unwrap()
                .push((player, format!("custom:{stat}"), amount));
        }

        fn award(&mut self, player: i32, kind: crate::stat::StatKind, value: &str, amount: i32) {
            self.rows
                .lock()
                .unwrap()
                .push((player, format!("{}:{value}", kind.name()), amount));
        }

        fn trigger(&mut self, _player: i32, _trigger: &'static str) {}

        fn placed_block(&mut self, _player: i32, _pos: BlockPos, _state: u16) {}

        fn item_used_on_block(
            &mut self,
            _player: i32,
            _pos: BlockPos,
            _state: u16,
            _item: &ItemStack,
        ) {
        }

        fn consume_item(&mut self, _player: i32, _item: &ItemStack) {}

        fn trigger_item(&mut self, _player: i32, _trigger: &'static str, _item: &ItemStack) {}

        fn trigger_entity(&mut self, _player: i32, _trigger: &'static str, _entity_type: &str) {}

        fn trigger_loot(&mut self, _player: i32, _loot_table: &str) {}

        fn trigger_beacon(&mut self, _player: i32, _level: i32) {}

        fn bred_animals(
            &mut self,
            _player: i32,
            _child: Option<&str>,
            _parent: &str,
            _partner: &str,
        ) {
        }

        fn tamed_animal(&mut self, _player: i32, _animal: &crate::award::EntityFact) {}

        fn villager_trade(&mut self, _player: i32) {}

        fn trigger_facts(
            &mut self,
            _player: i32,
            _trigger: &'static str,
            _facts: crate::award::TriggerFacts,
        ) {
        }
    }

    fn item(name: &str, count: i32) -> ItemStack {
        ItemStack::of(ItemId::from_name(name).unwrap(), count)
    }

    fn named(stack: &ItemStack) -> (&'static str, i32) {
        if stack.is_empty() {
            (stack.item().name(), 0)
        } else {
            (stack.item().name(), stack.count())
        }
    }

    fn water_level(level: i32) -> u16 {
        with_int(s("water_cauldron"), "level", level)
    }

    fn powder_level(level: i32) -> u16 {
        with_int(s("powder_snow_cauldron"), "level", level)
    }

    /// A world with `state` at `C` (and `above` over it), a recording award sink and a
    /// game-event listener at the cauldron, with the setup output cleared.
    fn hand_world(state: u16, above: Option<u16>) -> (MemoryWorld, AwardRows) {
        let mut world = MemoryWorld::new();
        let rows: AwardRows = Arc::new(Mutex::new(Vec::new()));
        world.context().award = Box::new(RecordingStatsIgnoringTriggers {
            rows: Arc::clone(&rows),
        });
        world.put(C, state);
        if let Some(above) = above {
            world.put(BlockPos::new(C.x, C.y + 1, C.z), above);
        }
        world.listen(C, 16);
        world.take_game_events();
        world.context().events.drain().for_each(drop);
        (world, rows)
    }

    /// One click on the cauldron at `C` (top face) with `held` in `hand`.
    fn click(
        world: &mut MemoryWorld,
        held: &mut ItemStack,
        mode: GameMode,
        hand: Hand,
    ) -> UseOutcome {
        let who = Placer {
            entity_id: ME,
            uuid: 0xAB,
            mode,
            yaw: 0.0,
            pitch: 90.0,
            eyes: Vec3::new(8.5, 66.62, 8.5),
            feet: Vec3::new(8.5, 65.0, 8.5),
            secondary_use: false,
            op_level: 0,
        };
        let mut signs = SignEditors::new();
        let mut random = LegacyRandom::new(1);
        let mut hook = |_: &mut dyn BlockWorld, _: &Placer, _: BlockPos, _: u16| None;
        let mut context = UseContext {
            luck: 0.0,
            fall_flying: false,
            placer: &who,
            signs: &mut signs,
            random: &mut random,
            containers: &mut hook,
            hotbar: None,
        };
        use_item_on(
            world,
            &mut context,
            hand,
            held,
            &ItemStack::EMPTY,
            Hit {
                pos: C,
                face: Direction::Up,
                location: Vec3::new(8.5, 65.0, 8.5),
                inside: false,
            },
        )
    }

    fn sounds(world: &mut MemoryWorld) -> Vec<String> {
        let registry = plank_data::registry::static_registry("minecraft:sound_event").unwrap();
        world
            .context()
            .events
            .drain()
            .filter_map(|event| match event {
                WorldEvent::Sound { sound, .. } => registry.entry(sound).map(ToOwned::to_owned),
                _ => None,
            })
            .collect()
    }

    /// The game events posted at the cauldron, in order: `(event, affected state)`.
    fn posts(world: &mut MemoryWorld) -> Vec<(GameEvent, Option<u16>)> {
        world
            .take_game_events()
            .into_iter()
            .map(|post| (post.event, post.context.affected_state))
            .collect()
    }

    fn stats(rows: &AwardRows) -> Vec<(i32, String, i32)> {
        rows.lock().unwrap().clone()
    }

    fn custom(name: &str) -> (i32, String, i32) {
        (ME, format!("custom:minecraft:{name}"), 1)
    }

    fn used(item_name: &str) -> (i32, String, i32) {
        (ME, format!("minecraft:used:minecraft:{item_name}"), 1)
    }

    /// Buckets in and out by hand for every fluid, the under-water refusal for lava and
    /// powder snow, and the level gate for scooping.
    #[test]
    #[allow(clippy::too_many_lines, reason = "one bucket case per fluid")]
    fn buckets_fill_and_empty_by_hand() {
        // Water bucket into an empty cauldron: full water cauldron, an empty bucket back.
        let (mut world, rows) = hand_world(s("cauldron"), None);
        let mut held = item("minecraft:water_bucket", 1);
        let outcome = click(&mut world, &mut held, GameMode::Survival, Hand::Main);
        assert_eq!(outcome.result, SUCCESS);
        assert_eq!(world.state(C), water_level(3));
        assert_eq!(named(&held), ("minecraft:bucket", 1));
        assert_eq!(sounds(&mut world), ["minecraft:item.bucket.empty"]);
        assert_eq!(
            posts(&mut world),
            [(GameEvent::FLUID_PLACE, None)],
            "the fluid-place game event, from no entity"
        );
        assert_eq!(
            stats(&rows),
            [custom("fill_cauldron"), used("water_bucket")]
        );

        // The bucket back out of a full water cauldron; below level 3 it passes.
        let (mut world, rows) = hand_world(water_level(3), None);
        let mut held = item("minecraft:bucket", 1);
        let outcome = click(&mut world, &mut held, GameMode::Survival, Hand::Main);
        assert_eq!(outcome.result, SUCCESS);
        assert_eq!(world.state(C), s("cauldron"));
        assert_eq!(named(&held), ("minecraft:water_bucket", 1));
        assert_eq!(sounds(&mut world), ["minecraft:item.bucket.fill"]);
        assert_eq!(posts(&mut world), [(GameEvent::FLUID_PICKUP, None)]);
        assert_eq!(stats(&rows), [custom("use_cauldron"), used("bucket")]);

        let (mut world, rows) = hand_world(water_level(2), None);
        let mut held = item("minecraft:bucket", 1);
        let outcome = click(&mut world, &mut held, GameMode::Survival, Hand::Main);
        assert!(!outcome.result.consumes_action(), "{outcome:?}");
        assert_eq!(world.state(C), water_level(2));
        assert_eq!(named(&held), ("minecraft:bucket", 1));
        assert!(sounds(&mut world).is_empty());
        assert!(posts(&mut world).is_empty());
        assert!(stats(&rows).is_empty());

        // Lava in and out (the scoop needs no level).
        let (mut world, rows) = hand_world(s("cauldron"), None);
        let mut held = item("minecraft:lava_bucket", 1);
        let outcome = click(&mut world, &mut held, GameMode::Survival, Hand::Main);
        assert_eq!(outcome.result, SUCCESS);
        assert_eq!(world.state(C), s("lava_cauldron"));
        assert_eq!(named(&held), ("minecraft:bucket", 1));
        assert_eq!(sounds(&mut world), ["minecraft:item.bucket.empty_lava"]);
        assert_eq!(posts(&mut world), [(GameEvent::FLUID_PLACE, None)]);
        assert_eq!(stats(&rows), [custom("fill_cauldron"), used("lava_bucket")]);

        let held_lava = item("minecraft:lava_bucket", 1);
        let (mut world, rows) = hand_world(s("lava_cauldron"), None);
        let mut held = item("minecraft:bucket", 1);
        let outcome = click(&mut world, &mut held, GameMode::Survival, Hand::Main);
        assert_eq!(outcome.result, SUCCESS);
        assert_eq!(world.state(C), s("cauldron"));
        assert_eq!(held, held_lava);
        assert_eq!(sounds(&mut world), ["minecraft:item.bucket.fill_lava"]);
        assert_eq!(posts(&mut world), [(GameEvent::FLUID_PICKUP, None)]);
        assert_eq!(stats(&rows), [custom("use_cauldron"), used("bucket")]);

        // Powder snow in and out (level 3 to scoop).
        let (mut world, rows) = hand_world(s("cauldron"), None);
        let mut held = item("minecraft:powder_snow_bucket", 1);
        let outcome = click(&mut world, &mut held, GameMode::Survival, Hand::Main);
        assert_eq!(outcome.result, SUCCESS);
        assert_eq!(world.state(C), powder_level(3));
        assert_eq!(named(&held), ("minecraft:bucket", 1));
        assert_eq!(
            sounds(&mut world),
            ["minecraft:item.bucket.empty_powder_snow"]
        );
        assert_eq!(posts(&mut world), [(GameEvent::FLUID_PLACE, None)]);
        assert_eq!(
            stats(&rows),
            [custom("fill_cauldron"), used("powder_snow_bucket")]
        );

        let (mut world, rows) = hand_world(powder_level(3), None);
        let mut held = item("minecraft:bucket", 1);
        let outcome = click(&mut world, &mut held, GameMode::Survival, Hand::Main);
        assert_eq!(outcome.result, SUCCESS);
        assert_eq!(world.state(C), s("cauldron"));
        assert_eq!(named(&held), ("minecraft:powder_snow_bucket", 1));
        assert_eq!(
            sounds(&mut world),
            ["minecraft:item.bucket.fill_powder_snow"]
        );
        assert_eq!(posts(&mut world), [(GameEvent::FLUID_PICKUP, None)]);
        assert_eq!(stats(&rows), [custom("use_cauldron"), used("bucket")]);

        // Lava and powder snow buckets refuse under water (consumed, nothing happens);
        // a water bucket still fills.
        for held_name in ["lava_bucket", "powder_snow_bucket"] {
            let (mut world, rows) = hand_world(s("cauldron"), Some(s("water")));
            let mut held = item(&format!("minecraft:{held_name}"), 1);
            let outcome = click(&mut world, &mut held, GameMode::Survival, Hand::Main);
            assert_eq!(
                outcome.result,
                InteractionResult::Consume,
                "{held_name} under water"
            );
            assert_eq!(world.state(C), s("cauldron"));
            assert_eq!(named(&held), (held.item().name(), 1));
            assert!(sounds(&mut world).is_empty(), "{held_name}");
            assert!(posts(&mut world).is_empty(), "{held_name}");
            assert!(stats(&rows).is_empty(), "{held_name}");
        }
        let (mut world, _) = hand_world(s("cauldron"), Some(s("water")));
        let mut held = item("minecraft:water_bucket", 1);
        let outcome = click(&mut world, &mut held, GameMode::Survival, Hand::Main);
        assert_eq!(outcome.result, SUCCESS);
        assert_eq!(world.state(C), water_level(3));

        // Creative: the hand keeps its bucket and the filled cauldron still awards.
        let (mut world, rows) = hand_world(s("cauldron"), None);
        let mut held = item("minecraft:water_bucket", 1);
        let outcome = click(&mut world, &mut held, GameMode::Creative, Hand::Main);
        assert_eq!(outcome.result, SUCCESS);
        assert_eq!(named(&held), ("minecraft:water_bucket", 1));
        assert_eq!(
            outcome.replies,
            [UseReply::GiveItem {
                stack: item("minecraft:bucket", 1),
                unless_present: true,
            }]
        );
        assert_eq!(
            stats(&rows),
            [custom("fill_cauldron"), used("water_bucket")]
        );
    }

    /// A water potion of `count`.
    fn water_potion(count: i32) -> ItemStack {
        crate::interaction::bottle::water_bottle().copy_with_count(count)
    }

    /// Bottles by hand: water in (empty cauldron and layered), water out (one level),
    /// the refusals, and the filled-result hand rules.
    #[test]
    #[allow(clippy::too_many_lines, reason = "one bottle case per direction")]
    fn bottles_fill_and_empty_by_hand() {
        // Into an empty cauldron: level 1.
        let (mut world, rows) = hand_world(s("cauldron"), None);
        let mut held = water_potion(1);
        let outcome = click(&mut world, &mut held, GameMode::Survival, Hand::Main);
        assert_eq!(outcome.result, SUCCESS);
        assert_eq!(world.state(C), water_level(1));
        assert_eq!(named(&held), ("minecraft:glass_bottle", 1));
        assert_eq!(sounds(&mut world), ["minecraft:item.bottle.empty"]);
        assert_eq!(posts(&mut world), [(GameEvent::FLUID_PLACE, None)]);
        assert_eq!(stats(&rows), [custom("use_cauldron"), used("potion")]);

        // A non-water potion into an empty cauldron passes.
        let (mut world, rows) = hand_world(s("cauldron"), None);
        let mut held = item("minecraft:potion", 1);
        held.set(
            ComponentType::POTION_CONTENTS,
            ComponentValue::PotionContents(Arc::new(
                plank_items::components::potion::PotionContents {
                    potion: Ref::from_name("minecraft:strength"),
                    ..plank_items::components::potion::PotionContents::default()
                },
            )),
        );
        let outcome = click(&mut world, &mut held, GameMode::Survival, Hand::Main);
        assert!(!outcome.result.consumes_action(), "{outcome:?}");
        assert_eq!(world.state(C), s("cauldron"));
        assert!(stats(&rows).is_empty());

        // Into a layered water cauldron: one level up, but a full one refuses the potion.
        let (mut world, rows) = hand_world(water_level(1), None);
        let mut held = water_potion(1);
        let outcome = click(&mut world, &mut held, GameMode::Survival, Hand::Main);
        assert_eq!(outcome.result, SUCCESS);
        assert_eq!(world.state(C), water_level(2));
        assert_eq!(named(&held), ("minecraft:glass_bottle", 1));
        assert_eq!(sounds(&mut world), ["minecraft:item.bottle.empty"]);
        assert_eq!(posts(&mut world), [(GameEvent::FLUID_PLACE, None)]);
        assert_eq!(stats(&rows), [custom("use_cauldron"), used("potion")]);

        let (mut world, rows) = hand_world(water_level(3), None);
        let mut held = water_potion(1);
        let outcome = click(&mut world, &mut held, GameMode::Survival, Hand::Main);
        assert!(!outcome.result.consumes_action(), "{outcome:?}");
        assert_eq!(world.state(C), water_level(3));
        assert!(stats(&rows).is_empty());

        // Out with a glass bottle: one level down (block_change from `lowerFillLevel`,
        // then the fluid pickup), the bottle becoming a water bottle.
        let (mut world, rows) = hand_world(water_level(2), None);
        let mut held = item("minecraft:glass_bottle", 2);
        let outcome = click(&mut world, &mut held, GameMode::Survival, Hand::Main);
        assert_eq!(outcome.result, SUCCESS);
        assert_eq!(world.state(C), water_level(1));
        assert_eq!(named(&held), ("minecraft:glass_bottle", 1));
        assert_eq!(
            outcome.replies,
            [UseReply::GiveItem {
                stack: water_potion(1),
                unless_present: false,
            }]
        );
        assert_eq!(sounds(&mut world), ["minecraft:item.bottle.fill"]);
        assert_eq!(
            posts(&mut world),
            [
                (GameEvent::BLOCK_CHANGE, Some(water_level(1))),
                (GameEvent::FLUID_PICKUP, None),
            ]
        );
        assert_eq!(stats(&rows), [custom("use_cauldron"), used("glass_bottle")]);

        // From level 1 the cauldron empties; the off hand works too.
        let (mut world, _rows) = hand_world(water_level(1), None);
        let mut held = item("minecraft:glass_bottle", 1);
        let outcome = click(&mut world, &mut held, GameMode::Survival, Hand::Off);
        assert_eq!(outcome.result, SUCCESS);
        assert_eq!(world.state(C), s("cauldron"));
        assert!(crate::interaction::bottle::is_water_bottle(&held));
        assert_eq!(
            posts(&mut world),
            [
                (GameEvent::BLOCK_CHANGE, Some(s("cauldron"))),
                (GameEvent::FLUID_PICKUP, None),
            ]
        );

        // Creative: the bottle stays and the filled one is given.
        let (mut world, _) = hand_world(water_level(1), None);
        let mut held = item("minecraft:glass_bottle", 1);
        let outcome = click(&mut world, &mut held, GameMode::Creative, Hand::Main);
        assert_eq!(outcome.result, SUCCESS);
        assert_eq!(named(&held), ("minecraft:glass_bottle", 1));
        assert_eq!(
            outcome.replies,
            [UseReply::GiveItem {
                stack: water_potion(1),
                unless_present: true,
            }]
        );
        assert_eq!(world.state(C), s("cauldron"));
    }

    /// Washing in water: dyed leather (the dye component comes off), banners (the last
    /// layer comes off) and dyed shulker boxes (the undyed box, components kept); each
    /// lowers the water by one level with no sound; the misses pass.
    #[test]
    #[allow(clippy::too_many_lines, reason = "one washing case per item kind")]
    fn washing_dye_banner_and_shulker_by_hand() {
        // Dyed leather armour.
        let (mut world, rows) = hand_world(water_level(2), None);
        let mut held = item("minecraft:leather_chestplate", 1);
        held.set(ComponentType::DYED_COLOR, ComponentValue::Int(0x0000_FF00));
        let outcome = click(&mut world, &mut held, GameMode::Survival, Hand::Main);
        assert_eq!(outcome.result, SUCCESS);
        assert_eq!(world.state(C), water_level(1));
        assert_eq!(held.get(ComponentType::DYED_COLOR), None);
        assert!(sounds(&mut world).is_empty());
        assert_eq!(
            posts(&mut world),
            [(GameEvent::BLOCK_CHANGE, Some(water_level(1)))]
        );
        assert_eq!(stats(&rows), [custom("clean_armor")]);

        // Undyed leather, and dyed leather on a non-water cauldron, pass.
        let (mut world, rows) = hand_world(water_level(2), None);
        let mut held = item("minecraft:leather_chestplate", 1);
        let outcome = click(&mut world, &mut held, GameMode::Survival, Hand::Main);
        assert!(!outcome.result.consumes_action(), "{outcome:?}");
        assert_eq!(world.state(C), water_level(2));
        assert!(stats(&rows).is_empty());

        let (mut world, rows) = hand_world(s("cauldron"), None);
        let mut held = item("minecraft:leather_boots", 1);
        held.set(ComponentType::DYED_COLOR, ComponentValue::Int(7));
        let outcome = click(&mut world, &mut held, GameMode::Survival, Hand::Main);
        assert!(!outcome.result.consumes_action(), "{outcome:?}");
        assert_eq!(world.state(C), s("cauldron"));
        assert!(stats(&rows).is_empty());

        // A banner loses its last pattern layer; one layer left in hand.
        let layer = |pattern: u32, color: DyeColor| BannerLayer {
            pattern: Holder::Reference(Ref::<BannerPatterns>::from_id(pattern).unwrap()),
            color,
        };
        let patterned = |layers: Vec<BannerLayer>| {
            let mut banner = item("minecraft:white_banner", 1);
            banner.set(
                ComponentType::BANNER_PATTERNS,
                ComponentValue::BannerPatterns(Arc::new(layers)),
            );
            banner
        };
        let layers_of = |banner: &ItemStack| match banner.get(ComponentType::BANNER_PATTERNS) {
            Some(ComponentValue::BannerPatterns(layers)) => (**layers).clone(),
            _ => Vec::new(),
        };
        let (mut world, rows) = hand_world(water_level(1), None);
        let mut held = patterned(vec![layer(0, DyeColor::Red), layer(1, DyeColor::Blue)]);
        let outcome = click(&mut world, &mut held, GameMode::Survival, Hand::Main);
        assert_eq!(outcome.result, SUCCESS);
        assert_eq!(world.state(C), s("cauldron"));
        assert_eq!(layers_of(&held), [layer(0, DyeColor::Red)]);
        assert!(sounds(&mut world).is_empty());
        assert_eq!(
            posts(&mut world),
            [(GameEvent::BLOCK_CHANGE, Some(s("cauldron")))]
        );
        assert_eq!(stats(&rows), [custom("clean_banner")]);

        // A banner with two copies: one washed one goes to the inventory.
        let (mut world, rows) = hand_world(water_level(3), None);
        let mut held = patterned(vec![layer(0, DyeColor::Red)]);
        held.set_count(2);
        let outcome = click(&mut world, &mut held, GameMode::Survival, Hand::Main);
        assert_eq!(outcome.result, SUCCESS);
        assert_eq!(world.state(C), water_level(2));
        assert_eq!(held.count(), 1);
        assert_eq!(layers_of(&held), [layer(0, DyeColor::Red)]);
        assert_eq!(
            outcome.replies,
            [UseReply::GiveItem {
                stack: patterned(Vec::new()).copy_with_count(1),
                unless_present: false,
            }]
        );
        assert_eq!(stats(&rows), [custom("clean_banner")]);

        // A dyed shulker box becomes the plain box, keeping its components.
        let (mut world, rows) = hand_world(water_level(2), None);
        let mut held = item("minecraft:red_shulker_box", 1);
        held.set(ComponentType::REPAIR_COST, ComponentValue::Int(3));
        let outcome = click(&mut world, &mut held, GameMode::Survival, Hand::Main);
        assert_eq!(outcome.result, SUCCESS);
        assert_eq!(world.state(C), water_level(1));
        assert_eq!(named(&held), ("minecraft:shulker_box", 1));
        assert_eq!(
            held.get(ComponentType::REPAIR_COST),
            Some(&ComponentValue::Int(3))
        );
        assert!(sounds(&mut world).is_empty());
        assert_eq!(
            posts(&mut world),
            [(GameEvent::BLOCK_CHANGE, Some(water_level(1)))]
        );
        assert_eq!(stats(&rows), [custom("clean_shulker_box")]);

        // An empty hand passes (the plain shulker box and a plain banner are block
        // items: after the try-with-empty-hand they place above the cauldron, as in
        // vanilla, which the placement path owns).
        let (mut world, rows) = hand_world(water_level(2), None);
        let mut held = ItemStack::EMPTY;
        let outcome = click(&mut world, &mut held, GameMode::Survival, Hand::Main);
        assert!(!outcome.result.consumes_action(), "{outcome:?}");
        assert_eq!(world.state(C), water_level(2));
        assert!(stats(&rows).is_empty());
    }
}
