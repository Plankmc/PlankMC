//! Which blocks hold which fluid (M9 design D18, FL §1.8).
//!
//! `canHoldAnyFluid`: the block is a fluid container (`LiquidBlockContainer`) or in
//! `#minecraft:washed_away_by_fluids` (air, fire, plants, torches, redstone parts, rails,
//! carpets, water and lava themselves, ...). For containers the tag is irrelevant.
//!
//! `canHoldSpecificFluid`: containers decide (`canPlaceLiquid` with no user), every other block
//! takes anything. The containers ([`Holder`]):
//!
//! | Container | Accepts | `placeLiquid` |
//! |---|---|---|
//! | waterloggable blocks (`SimpleWaterloggedBlock`) | the water source only | `waterlogged = true` (flags 3) and a water tick, unless already waterlogged |
//! | slabs | as waterloggable, never a double slab | as waterloggable, never a double slab |
//! | barriers | only for a creative player (never for flow or dispensers) | as waterloggable |
//! | campfires | as waterloggable | also puts a lit campfire out (`lit = false`, the extinguish sound) |
//! | candles | as waterloggable | also puts lit candles out (flags 11, the candle sound) |
//! | dried ghasts | as waterloggable | also plays `block.dried_ghast.place_in_water` |
//! | kelp, kelp plants, seagrass, tall seagrass | nothing | nothing |
//!
//! So flowing fluid never enters a waterloggable block: only a cell that turns into a water
//! source (two side sources) waterlogs it.

use std::sync::OnceLock;

use plank_data::blocks::{BLOCKS, block_index};
use plank_types::BlockPos;

use super::WATER;
use super::state::FluidState;
use crate::blocks::families::state::{get, get_bool, with_bool};
use crate::blocks::sign::play_block_sound;
use crate::world::BlockWorld;
use crate::world::flags::UpdateFlags;
use crate::world::ticks::{self, TickKind, TickPriority};

/// How a block takes fluid (see the module documentation).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Holder {
    /// Fluid never enters it.
    None,
    /// In `#minecraft:washed_away_by_fluids` and not a container: flow destroys it.
    WashedAway,
    /// A waterloggable block (`SimpleWaterloggedBlock`).
    Waterloggable,
    /// A slab: waterloggable unless double.
    Slab,
    /// The barrier: waterloggable by creative players only.
    Barrier,
    /// Campfires: waterlogging puts them out.
    Campfire,
    /// Candles: waterlogging puts them out.
    Candle,
    /// The dried ghast: waterlogging plays a sound.
    DriedGhast,
    /// Kelp, kelp plants, seagrass and tall seagrass: containers that accept nothing.
    Submerged,
}

impl Holder {
    /// Whether the block is a `LiquidBlockContainer`.
    pub fn is_container(self) -> bool {
        !matches!(self, Holder::None | Holder::WashedAway)
    }
}

/// The [`Holder`] of the block of `state`.
pub fn holder(state: u16) -> Holder {
    block_index(state)
        .and_then(|index| holders().get(index).copied())
        .unwrap_or(Holder::None)
}

/// Whether the block of `state` is a fluid container (`instanceof LiquidBlockContainer`).
pub fn is_container(state: u16) -> bool {
    holder(state).is_container()
}

/// Whether the block of `state` is in `#minecraft:washed_away_by_fluids` (containers
/// included: the tag lists a few).
pub fn is_washed_away(state: u16) -> bool {
    block_index(state).is_some_and(|index| washed_away().get(index).copied().unwrap_or(false))
}

/// `canHoldAnyFluid(state)`: a fluid container or a block fluid washes away.
pub fn can_hold_any_fluid(world: &dyn BlockWorld, pos: BlockPos, state: u16) -> bool {
    let _ = (world, pos);
    holder(state) != Holder::None
}

/// `canHoldSpecificFluid(level, pos, state, fluid)`: containers decide (`canPlaceLiquid` with
/// no user), every other block takes anything.
pub fn can_hold_fluid(
    world: &dyn BlockWorld,
    pos: BlockPos,
    state: u16,
    fluid: FluidState,
) -> bool {
    let _ = (world, pos);
    !is_container(state) || can_place_liquid(state, fluid, false)
}

/// `canHoldFluid(level, pos, state, fluid)`: [`can_hold_any_fluid`] and [`can_hold_fluid`].
pub fn can_hold(world: &dyn BlockWorld, pos: BlockPos, state: u16, fluid: FluidState) -> bool {
    can_hold_any_fluid(world, pos, state) && can_hold_fluid(world, pos, state, fluid)
}

/// `LiquidBlockContainer.canPlaceLiquid(owner, level, pos, state, fluid)`: whether the
/// container `state` accepts `fluid`. 26.4 has one water id, so the fluid state (not the id)
/// says whether it is the water source the containers take; `creative_player` is whether the
/// owner is a player in creative mode (only barriers ask). `false` for a block that is not a
/// container.
pub fn can_place_liquid(state: u16, fluid: FluidState, creative_player: bool) -> bool {
    if fluid.fluid != WATER || !fluid.is_source() {
        return false;
    }
    match holder(state) {
        Holder::Waterloggable | Holder::Campfire | Holder::Candle | Holder::DriedGhast => true,
        Holder::Slab => !is_double_slab(state),
        Holder::Barrier => creative_player,
        Holder::Submerged | Holder::None | Holder::WashedAway => false,
    }
}

/// `LiquidBlockContainer.placeLiquid(level, pos, state, fluid)`: the container at `pos` (in
/// `state`) takes `fluid`. Waterloggable blocks take the water source when they are not
/// waterlogged yet: `waterlogged = true` with flags 3 (campfires and candles also go out,
/// dried ghasts play their sound) and a water tick in 5. Returns whether it took the fluid.
pub fn place_liquid(
    world: &mut dyn BlockWorld,
    pos: BlockPos,
    state: u16,
    fluid: FluidState,
) -> bool {
    let holder = holder(state);
    let accepts = match holder {
        Holder::Waterloggable
        | Holder::Barrier
        | Holder::Campfire
        | Holder::Candle
        | Holder::DriedGhast => true,
        Holder::Slab => !is_double_slab(state),
        Holder::Submerged | Holder::None | Holder::WashedAway => false,
    };
    if !accepts || get_bool(state, "waterlogged") || fluid.fluid != WATER || !fluid.is_source() {
        return false;
    }
    let wet = with_bool(state, "waterlogged", true);
    let lit = get_bool(state, "lit");
    match holder {
        Holder::Campfire => {
            // `CampfireBlock.placeLiquid`: the sound and the dowse first, then the write.
            if lit {
                play_block_sound(world, pos, "minecraft:entity.generic.extinguish_fire");
                // `CampfireBlock.douse(null, ...)`: `block_change` without a source.
                world.post_game_event(
                    crate::world::game_event::GameEvent::BLOCK_CHANGE,
                    crate::world::game_event::block_center(pos),
                    &crate::world::game_event::GameEventContext::default(),
                );
            }
            world.set_block_default(pos, with_bool(wet, "lit", false), UpdateFlags::ALL);
        }
        Holder::Candle if lit => {
            // `AbstractCandleBlock.extinguish`: `lit = false` with flags 11, then the sound.
            world.set_block_default(
                pos,
                with_bool(wet, "lit", false),
                UpdateFlags::ALL_IMMEDIATE,
            );
            play_block_sound(world, pos, "minecraft:block.candle.extinguish");
        }
        _ => {
            world.set_block_default(pos, wet, UpdateFlags::ALL);
        }
    }
    let delay = super::flow::tick_delay(world.as_dyn(), WATER);
    ticks::schedule_tick(
        world,
        TickKind::Fluid,
        pos,
        WATER,
        delay,
        TickPriority::Normal,
    );
    if holder == Holder::DriedGhast {
        play_block_sound(world, pos, "minecraft:block.dried_ghast.place_in_water");
    }
    true
}

/// A slab of type `double`.
fn is_double_slab(state: u16) -> bool {
    get(state, "type") == Some("double")
}

/// The [`Holder`] of every block, by `minecraft:block` id.
fn holders() -> &'static [Holder] {
    static HOLDERS: OnceLock<Vec<Holder>> = OnceLock::new();
    HOLDERS.get_or_init(|| {
        let washed = washed_away();
        BLOCKS
            .iter()
            .enumerate()
            .map(|(index, block)| {
                let property = |name: &str| block.properties.iter().find(|p| p.name == name);
                let name = block.name.strip_prefix("minecraft:").unwrap_or(block.name);
                if matches!(name, "kelp" | "kelp_plant" | "seagrass" | "tall_seagrass") {
                    return Holder::Submerged;
                }
                if property("waterlogged").is_some() {
                    return match name {
                        "barrier" => Holder::Barrier,
                        "campfire" | "soul_campfire" => Holder::Campfire,
                        "dried_ghast" => Holder::DriedGhast,
                        _ if name == "candle" || name.ends_with("_candle") => Holder::Candle,
                        _ if property("type").is_some_and(|p| p.values.contains(&"double")) => {
                            Holder::Slab
                        }
                        _ => Holder::Waterloggable,
                    };
                }
                if washed.get(index).copied().unwrap_or(false) {
                    Holder::WashedAway
                } else {
                    Holder::None
                }
            })
            .collect()
    })
}

/// Membership of `#minecraft:washed_away_by_fluids`, by `minecraft:block` id.
fn washed_away() -> &'static [bool] {
    static WASHED: OnceLock<Vec<bool>> = OnceLock::new();
    WASHED.get_or_init(|| {
        let mut washed = vec![false; BLOCKS.len()];
        let tag =
            plank_data::tags::registry_tag("minecraft:block", "minecraft:washed_away_by_fluids")
                .unwrap_or_else(|| {
                    panic!("generated data has no #minecraft:washed_away_by_fluids")
                });
        for id in tag.ids {
            if let Some(slot) = usize::try_from(*id).ok().and_then(|i| washed.get_mut(i)) {
                *slot = true;
            }
        }
        washed
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fluids::LAVA;
    use crate::world::events::WorldEvent;
    use crate::world::memory::MemoryWorld;
    use plank_data::blocks::{block, default_state};

    fn s(name: &str, properties: &[(&str, &str)]) -> u16 {
        let name = format!("minecraft:{name}");
        block(&name)
            .unwrap_or_else(|| panic!("{name}"))
            .state_with(properties)
            .unwrap_or_else(|| panic!("{name} {properties:?}"))
    }

    #[test]
    fn container_table_and_washed_away_tag() {
        let world = MemoryWorld::new();
        let p = BlockPos::new(0, 64, 0);
        let any = |state| can_hold_any_fluid(&world, p, state);
        let specific = |state, fluid| can_hold_fluid(&world, p, state, fluid);
        let water = FluidState::source(WATER);
        let flowing = FluidState::flowing(WATER, 7, false);
        let lava = FluidState::source(LAVA);
        // Washed away: air, plants, torches, water and lava themselves.
        for name in [
            "air",
            "torch",
            "short_grass",
            "redstone_wire",
            "water",
            "lava",
            "fire",
        ] {
            let state = default_state(&format!("minecraft:{name}")).unwrap();
            assert_eq!(holder(state), Holder::WashedAway, "{name}");
            assert!(any(state) && specific(state, flowing) && specific(state, lava));
        }
        // Neither: stone, doors, signs.
        for name in ["stone", "oak_door", "glass"] {
            let state = default_state(&format!("minecraft:{name}")).unwrap();
            assert!(!any(state), "{name}");
        }
        // Waterloggable: only the water source, even when already waterlogged (placeLiquid
        // then refuses).
        let stairs = default_state("minecraft:oak_stairs").unwrap();
        assert_eq!(holder(stairs), Holder::Waterloggable);
        assert!(any(stairs));
        assert!(specific(stairs, water));
        assert!(!specific(stairs, flowing));
        assert!(!specific(stairs, lava));
        // Containers in the tag stay containers (scaffolding, candles, light).
        let scaffolding = default_state("minecraft:scaffolding").unwrap();
        assert!(is_washed_away(scaffolding));
        assert_eq!(holder(scaffolding), Holder::Waterloggable);
        assert_eq!(
            holder(default_state("minecraft:candle").unwrap()),
            Holder::Candle
        );
        assert_eq!(
            holder(default_state("minecraft:red_candle").unwrap()),
            Holder::Candle
        );
        assert_eq!(
            holder(default_state("minecraft:candle_cake").unwrap()),
            Holder::None
        );
        // Slabs: never double.
        assert!(specific(s("oak_slab", &[("type", "top")]), water));
        assert!(!specific(s("oak_slab", &[("type", "double")]), water));
        assert!(!specific(
            s("cut_copper_slab", &[("type", "double")]),
            water
        ));
        // Barriers only for creative players; plants accept nothing.
        let barrier = default_state("minecraft:barrier").unwrap();
        assert!(!specific(barrier, water));
        assert!(can_place_liquid(barrier, water, true));
        for name in ["kelp", "kelp_plant", "seagrass", "tall_seagrass"] {
            let state = default_state(&format!("minecraft:{name}")).unwrap();
            assert_eq!(holder(state), Holder::Submerged);
            assert!(any(state) && !specific(state, water), "{name}");
        }
        // Every block with `waterlogged` is a container.
        for b in BLOCKS {
            if b.properties.iter().any(|p| p.name == "waterlogged") {
                assert!(is_container(b.default_state), "{}", b.name);
            }
        }
    }

    #[test]
    fn barriers_take_only_water_and_only_from_creative_players() {
        plank_mojang::testing::install_registries().expect("official server jar");
        // `BarrierBlock.canPlaceLiquid`: a creative player falls back to the waterloggable
        // rule (water only); anyone else is refused.
        let barrier = default_state("minecraft:barrier").unwrap();
        let water = FluidState::source(WATER);
        assert!(can_place_liquid(barrier, water, true));
        assert!(!can_place_liquid(barrier, water, false));
        assert!(!can_place_liquid(barrier, FluidState::source(LAVA), true));
        assert!(!can_place_liquid(
            barrier,
            FluidState::flowing(WATER, 7, false),
            true
        ));
    }

    #[test]
    fn place_liquid_waterlogs_and_puts_out() {
        let mut world = MemoryWorld::new();
        let p = BlockPos::new(0, 64, 0);
        let water = FluidState::source(WATER);
        let slab = s("oak_slab", &[("type", "bottom"), ("waterlogged", "false")]);
        world.put(p, slab);
        assert!(place_liquid(&mut world, p, slab, water));
        let wet = world.state(p);
        assert!(get_bool(wet, "waterlogged"));
        assert!(ticks::has_scheduled_tick(&world, TickKind::Fluid, p, WATER));
        // Already waterlogged, flowing water, a double slab: nothing.
        assert!(!place_liquid(&mut world, p, wet, water));
        assert!(!place_liquid(
            &mut world,
            p,
            slab,
            FluidState::flowing(WATER, 7, false)
        ));
        let double = s("oak_slab", &[("type", "double")]);
        world.put(p, double);
        assert!(!place_liquid(&mut world, p, double, water));
        assert_eq!(world.state(p), double);

        // A lit campfire goes out with the extinguish sound.
        let campfire = s("campfire", &[("lit", "true"), ("waterlogged", "false")]);
        let q = BlockPos::new(4, 64, 0);
        world.put(q, campfire);
        world.listen(q, 16);
        world.context().events.drain();
        assert!(place_liquid(&mut world, q, campfire, water));
        let out = world.state(q);
        assert!(get_bool(out, "waterlogged") && !get_bool(out, "lit"));
        let extinguish = crate::blocks::sign::sound_id("minecraft:entity.generic.extinguish_fire");
        assert!(world.context().events.drain().any(|e| matches!(
            e,
            WorldEvent::Sound { sound, .. } if Some(sound) == extinguish
        )));
        // `CampfireBlock.placeLiquid` douses with a null source: `block_change` at its centre.
        assert_eq!(
            world.take_game_events(),
            [crate::world::memory::GameEventPost {
                event: crate::world::game_event::GameEvent::BLOCK_CHANGE,
                origin: plank_types::Vec3::new(4.5, 64.5, 0.5),
                context: crate::world::game_event::GameEventContext::default(),
            }]
        );
        // Lit candles go out too.
        let candles = s("candle", &[("lit", "true"), ("candles", "2")]);
        let r = BlockPos::new(8, 64, 0);
        world.put(r, candles);
        assert!(place_liquid(&mut world, r, candles, water));
        let out = world.state(r);
        assert!(get_bool(out, "waterlogged") && !get_bool(out, "lit"));
        assert_eq!(get(out, "candles"), Some("2"));
        // Kelp never takes anything.
        let kelp = default_state("minecraft:kelp").unwrap();
        assert!(!place_liquid(&mut world, r, kelp, water));
    }
}
