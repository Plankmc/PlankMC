//! Placement behaviour families: every block mapped to a family and its parameters (D14).
//!
//! Vanilla spreads placement logic over ~210 block classes. Most of them fall into a few dozen
//! *families* that share one rule (BI §3.3): an axis taken from the clicked face, a facing
//! taken from the look direction, wall-or-floor attachment, stairs, slabs, doors, connections,
//! ... [`family`] maps each block to its [`Family`], from the class name the data probe
//! recorded (`plank_data::physics::BlockPhysics::class`) and, where one class covers blocks
//! with different rules, the block's name. Every probe class is either mapped or listed in
//! [`DEFERRED`] with the milestone that will implement it (a unit test checks this); a
//! deferred block places its default state and reacts to nothing, like vanilla's base class.
//!
//! The family hooks are vanilla's:
//!
//! * [`state_for_placement`] — `getStateForPlacement` (`None` refuses the placement);
//! * [`can_survive`] — `canSurvive` (placement checks it for every block item);
//! * [`can_be_replaced`] — `canBeReplaced(state, context)`;
//! * [`update_shape`] — `updateShape`, through [`FamiliesBehaviour`], the server's
//!   [`BlockBehaviour`](super::BlockBehaviour);
//! * `setPlacedBy` (doors, beds, two-high plants) lives with the placement code
//!   (`interaction::place`), because Paper captures its writes.
//!
//! Waterloggable blocks are placed waterlogged in a water source and schedule a water tick on
//! every shape update while waterlogged (the tick is recorded, not run: D9). No family reads
//! redstone power (D10): doors, trapdoors and gates place closed and unpowered.

pub mod attach;
pub mod block_entity;
pub mod connect;
pub mod counters;
pub mod double;
pub mod facing;
pub mod plants;
pub mod stairs;
pub mod state;

#[cfg(test)]
mod tests;

use std::sync::OnceLock;

use plank_data::blocks::{BLOCKS, block_index};
use plank_types::BlockPos;

use super::BlockBehaviour;
use super::shape_update::ShapeUpdate;
use crate::interaction::place_context::PlaceContext;
use crate::world::BlockWorld;
use crate::world::ticks::{TickKind, TickPriority, schedule_tick};
use state::{get_bool, has, with_bool};

/// How a block picks its facing at placement.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FacingRule {
    /// The opposite of the player's horizontal direction (furnaces, pumpkins, ...).
    HorizontalOpposite,
    /// The player's horizontal direction (decorated pots).
    Horizontal,
    /// The opposite of the nearest look direction, six ways (dispensers, barrels).
    LookOpposite,
    /// The clicked face (shulker boxes).
    ClickedFace,
}

/// Which blocks a plant may stand on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Soil {
    /// The block below is in this block tag (`VegetationBlock.mayPlaceOn`).
    Tag(&'static str),
    /// The block below has a sturdy top (corals, leaf litter).
    SturdyTop,
}

/// A behaviour family; see the module documentation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(missing_docs)] // each variant is named after the vanilla classes it covers
pub enum Family {
    /// The default state; nothing reacts (plain `Block`).
    Plain,
    /// Not implemented yet: the default state ([`DEFERRED`] says when).
    Deferred,
    /// The default state, waterlogged in a water source (copper grates, barriers, ...).
    Waterlogged,
    /// `axis` from the clicked face (logs, pillars, chains).
    Axis,
    /// `facing` by a [`FacingRule`].
    Facing(FacingRule),
    /// `facing` clockwise of the player's direction; falls (anvils).
    Anvil,
    Stairs,
    Slab,
    Trapdoor,
    Door,
    Bed,
    /// Two-high plants (`DoublePlantBlock`, tall flowers).
    DoublePlant,
    Fence,
    FenceGate,
    Wall,
    /// Panes and bars (`IronBarsBlock`).
    Pane,
    Torch,
    WallTorch,
    StandingSign,
    WallSign,
    CeilingHangingSign,
    WallHangingSign,
    StandingBanner,
    WallBanner,
    StandingSkull,
    WallSkull,
    /// Coral plants and standing coral fans.
    CoralPlant,
    CoralWallFan,
    Ladder,
    /// Buttons, levers and grindstones (`FaceAttachedHorizontalDirectionalBlock`); grindstones
    /// need no support.
    FaceAttached {
        needs_support: bool,
    },
    Lantern,
    /// End rods and lightning rods.
    Rod,
    AmethystCluster,
    Hopper,
    Chest,
    SnowLayer,
    Candle,
    SeaPickle,
    TurtleEgg,
    /// Flower beds and leaf litter: up to four pieces, facing away from the player.
    Segmented(Soil),
    /// Plants on support (`VegetationBlock` and friends).
    Plant(Soil),
    Leaves,
    /// `snowy` from the block above (grass, podzol, mycelium).
    Snowy,
    Carpet,
    PressurePlate,
    /// Cakes and candle cakes: a solid block below.
    Cake,
    /// Hanging roots and spore blossoms: support above (`center` for spore blossoms).
    Hanging {
        center: bool,
    },
    LilyPad,
    /// Sand, gravel and friends: a fall tick is scheduled on placement and shape updates.
    Falling,
    ConcretePowder,
    /// Never replaced, not even by a fluid (end portals and gateways).
    Unreplaceable,
}

/// Probe classes that are not implemented yet, with the milestone that implements them
/// (`W5` = M7 wave 5, tier-2 families; `M9` = redstone, fluids and ticks; `M11` = mobs).
pub const DEFERRED: &[(&str, &str)] = &[
    ("AttachedStemBlock", "W5"),
    ("BambooSaplingBlock", "W5"),
    ("BambooStalkBlock", "W5"),
    ("BellBlock", "W5"),
    ("BigDripleafBlock", "W5"),
    ("BigDripleafStemBlock", "W5"),
    ("BubbleColumnBlock", "M9"),
    ("CactusBlock", "W5"),
    ("CactusFlowerBlock", "W5"),
    ("CalibratedSculkSensorBlock", "M9"),
    ("CampfireBlock", "W5"),
    ("CaveVinesBlock", "W5"),
    ("CaveVinesPlantBlock", "W5"),
    ("ChorusFlowerBlock", "W5"),
    ("ChorusPlantBlock", "W5"),
    ("CocoaBlock", "W5"),
    ("ComparatorBlock", "M9"),
    ("CopperGolemStatueBlock", "W5"),
    ("CrafterBlock", "M9"),
    ("DaylightDetectorBlock", "M9"),
    ("DetectorRailBlock", "M9"),
    ("DriedGhastBlock", "W5"),
    ("FarmlandBlock", "W5"),
    ("FireBlock", "M9"),
    ("FrogspawnBlock", "W5"),
    ("GlowLichenBlock", "W5"),
    ("HangingMossBlock", "W5"),
    ("HugeMushroomBlock", "W5"),
    ("JigsawBlock", "W5"),
    ("KelpBlock", "M9"),
    ("KelpPlantBlock", "M9"),
    ("LiquidBlock", "M9"),
    ("MangrovePropaguleBlock", "W5"),
    ("MangroveRootsBlock", "W5"),
    ("MossyCarpetBlock", "W5"),
    ("MovingPistonBlock", "M9"),
    ("MultifaceBlock", "W5"),
    ("MushroomBlock", "W5"),
    ("NetherPortalBlock", "M9"),
    ("NoteBlock", "M9"),
    ("ObserverBlock", "M9"),
    ("PathBlock", "W5"),
    ("PistonBaseBlock", "M9"),
    ("PistonHeadBlock", "M9"),
    ("PitcherCropBlock", "W5"),
    ("PointedDripstoneBlock", "M9"),
    ("PotentSulfurBlock", "W5"),
    ("PoweredRailBlock", "M9"),
    ("RailBlock", "M9"),
    ("RedstoneWireBlock", "M9"),
    ("RepeaterBlock", "M9"),
    ("ScaffoldingBlock", "W5"),
    ("SculkSensorBlock", "M9"),
    ("SculkShriekerBlock", "M9"),
    ("SculkVeinBlock", "W5"),
    ("SeagrassBlock", "M9"),
    ("ShelfBlock", "W5"),
    ("ShelfMushroomBlock", "W5"),
    ("SmallDripleafBlock", "W5"),
    ("SoulFireBlock", "M9"),
    ("SugarCaneBlock", "W5"),
    ("SulfurSpikeBlock", "W5"),
    ("TallSeagrassBlock", "M9"),
    ("TripWireBlock", "W5"),
    ("TripWireHookBlock", "W5"),
    ("TwistingVinesBlock", "W5"),
    ("TwistingVinesPlantBlock", "W5"),
    ("VineBlock", "W5"),
    ("WeatheringCopperGolemStatueBlock", "W5"),
    ("WeepingVinesBlock", "W5"),
    ("WeepingVinesPlantBlock", "W5"),
];

/// The family of a probe class, `None` for classes that need the block name or are deferred.
#[allow(clippy::too_many_lines)]
fn family_of_class(class: &str, name: &str) -> Option<Family> {
    use Family as F;
    let plant = |tag| Some(F::Plant(Soil::Tag(tag)));
    Some(match class {
        "Block"
        | "TransparentBlock"
        | "HalfTransparentBlock"
        | "StainedGlassBlock"
        | "TintedGlassBlock"
        | "DropExperienceBlock"
        | "InfestedBlock"
        | "AirBlock"
        | "AmethystBlock"
        | "BuddingAmethystBlock"
        | "CryingObsidianBlock"
        | "FlowerPotBlock"
        | "IceBlock"
        | "MagmaBlock"
        | "MudBlock"
        | "NetherrackBlock"
        | "NyliumBlock"
        | "PowderSnowBlock"
        | "SlimeBlock"
        | "HoneyBlock"
        | "SoulSandBlock"
        | "SpongeBlock"
        | "WetSpongeBlock"
        | "StructureVoidBlock"
        | "TargetBlock"
        | "TntBlock"
        | "WebBlock"
        | "RedStoneOreBlock"
        | "RootedDirtBlock"
        | "SculkBlock"
        | "SculkCatalystBlock"
        | "PumpkinBlock"
        | "CraftingTableBlock"
        | "CartographyTableBlock"
        | "SmithingTableBlock"
        | "EnchantingTableBlock"
        | "BeaconBlock"
        | "JukeboxBlock"
        | "RespawnAnchorBlock"
        | "FrostedIceBlock"
        | "CauldronBlock"
        | "LayeredCauldronBlock"
        | "LavaCauldronBlock"
        | "ComposterBlock"
        | "SpawnerBlock"
        | "TrialSpawnerBlock"
        | "StructureBlock"
        | "TestBlock"
        | "TestInstanceBlock"
        | "WeatheringCopperFullBlock"
        | "WeatheringCopperBulbBlock"
        | "CopperBulbBlock"
        | "PoweredBlock"
        | "RedstoneLampBlock"
        | "BrewingStandBlock"
        | "SnifferEggBlock"
        | "BonemealableFeaturePlacerBlock"
        | "CoralBlock" => F::Plain,
        "EndPortalBlock" | "EndGatewayBlock" => F::Unreplaceable,
        "BarrierBlock"
        | "LightBlock"
        | "ConduitBlock"
        | "HeavyCoreBlock"
        | "WaterloggedTransparentBlock"
        | "WeatheringCopperGrateBlock" => F::Waterlogged,
        "RotatedPillarBlock"
        | "InfestedRotatedPillarBlock"
        | "HayBlock"
        | "ChainBlock"
        | "WeatheringCopperChainBlock"
        | "CreakingHeartBlock" => F::Axis,
        "FurnaceBlock"
        | "SmokerBlock"
        | "BlastFurnaceBlock"
        | "CarvedPumpkinBlock"
        | "LoomBlock"
        | "StonecutterBlock"
        | "GlazedTerracottaBlock"
        | "BeehiveBlock"
        | "ChiseledBookShelfBlock"
        | "EndPortalFrameBlock"
        | "LecternBlock"
        | "EnderChestBlock"
        | "VaultBlock" => F::Facing(FacingRule::HorizontalOpposite),
        "DecoratedPotBlock" => F::Facing(FacingRule::Horizontal),
        "DispenserBlock" | "DropperBlock" | "BarrelBlock" | "CommandBlock" => {
            F::Facing(FacingRule::LookOpposite)
        }
        "ShulkerBoxBlock" => F::Facing(FacingRule::ClickedFace),
        "AnvilBlock" => F::Anvil,
        "StairBlock" | "WeatheringCopperStairBlock" => F::Stairs,
        "SlabBlock" | "WeatheringCopperSlabBlock" => F::Slab,
        "TrapDoorBlock" | "WeatheringCopperTrapDoorBlock" => F::Trapdoor,
        "DoorBlock" | "WeatheringCopperDoorBlock" => F::Door,
        "BedBlock" | "StrawBedBlock" => F::Bed,
        "DoublePlantBlock" | "TallFlowerBlock" => F::DoublePlant,
        "FenceBlock" => F::Fence,
        "FenceGateBlock" => F::FenceGate,
        "WallBlock" => F::Wall,
        "IronBarsBlock" | "StainedGlassPaneBlock" | "WeatheringCopperBarsBlock" => F::Pane,
        "TorchBlock" | "RedstoneTorchBlock" => F::Torch,
        "WallTorchBlock" | "RedstoneWallTorchBlock" => F::WallTorch,
        "StandingSignBlock" => F::StandingSign,
        "WallSignBlock" => F::WallSign,
        "CeilingHangingSignBlock" => F::CeilingHangingSign,
        "WallHangingSignBlock" => F::WallHangingSign,
        "BannerBlock" => F::StandingBanner,
        "WallBannerBlock" => F::WallBanner,
        "SkullBlock" | "WitherSkullBlock" | "PlayerHeadBlock" => F::StandingSkull,
        "WallSkullBlock"
        | "WitherWallSkullBlock"
        | "PlayerWallHeadBlock"
        | "PiglinWallSkullBlock" => F::WallSkull,
        "CoralPlantBlock" | "BaseCoralPlantBlock" | "CoralFanBlock" | "BaseCoralFanBlock" => {
            F::CoralPlant
        }
        "CoralWallFanBlock" | "BaseCoralWallFanBlock" => F::CoralWallFan,
        "LadderBlock" => F::Ladder,
        "ButtonBlock" | "LeverBlock" => F::FaceAttached {
            needs_support: true,
        },
        "GrindstoneBlock" => F::FaceAttached {
            needs_support: false,
        },
        "LanternBlock" | "WeatheringLanternBlock" => F::Lantern,
        "EndRodBlock" | "LightningRodBlock" | "WeatheringLightningRodBlock" => F::Rod,
        "AmethystClusterBlock" => F::AmethystCluster,
        "HopperBlock" => F::Hopper,
        "ChestBlock" | "TrappedChestBlock" | "CopperChestBlock" | "WeatheringCopperChestBlock" => {
            F::Chest
        }
        "SnowLayerBlock" => F::SnowLayer,
        "CandleBlock" => F::Candle,
        "SeaPickleBlock" => F::SeaPickle,
        "TurtleEggBlock" => F::TurtleEgg,
        "FlowerBedBlock" => F::Segmented(Soil::Tag("minecraft:supports_vegetation")),
        "LeafLitterBlock" => F::Segmented(Soil::SturdyTop),
        "FlowerBlock"
        | "SaplingBlock"
        | "TallGrassBlock"
        | "BushBlock"
        | "FireflyBushBlock"
        | "EyeblossomBlock"
        | "SweetBerryBushBlock" => plant("minecraft:supports_vegetation")?,
        "WitherRoseBlock" => plant("minecraft:supports_wither_rose")?,
        "DryVegetationBlock" | "ShortDryGrassBlock" | "TallDryGrassBlock" => {
            plant("minecraft:supports_dry_vegetation")?
        }
        "NetherSproutsBlock" => plant("minecraft:supports_nether_sprouts")?,
        "AzaleaBlock" => plant("minecraft:supports_azalea")?,
        "CropBlock" | "CarrotBlock" | "PotatoBlock" | "BeetrootBlock" | "TorchflowerCropBlock" => {
            plant("minecraft:supports_crops")?
        }
        "NetherWartBlock" => plant("minecraft:supports_nether_wart")?,
        "NetherRootsBlock" => match name {
            "minecraft:crimson_roots" => plant("minecraft:supports_crimson_roots")?,
            _ => plant("minecraft:supports_warped_roots")?,
        },
        "NetherFungusBlock" => match name {
            "minecraft:crimson_fungus" => plant("minecraft:supports_crimson_fungus")?,
            _ => plant("minecraft:supports_warped_fungus")?,
        },
        "StemBlock" => match name {
            "minecraft:pumpkin_stem" => plant("minecraft:supports_pumpkin_stem")?,
            _ => plant("minecraft:supports_melon_stem")?,
        },
        "LeavesBlock"
        | "TintedParticleLeavesBlock"
        | "UntintedParticleLeavesBlock"
        | "MangroveLeavesBlock" => F::Leaves,
        "GrassBlock" | "MyceliumBlock" | "SnowyBlock" => F::Snowy,
        "CarpetBlock" | "WoolCarpetBlock" => F::Carpet,
        "PressurePlateBlock" | "WeightedPressurePlateBlock" => F::PressurePlate,
        "CakeBlock" | "CandleCakeBlock" => F::Cake,
        "HangingRootsBlock" => F::Hanging { center: false },
        "SporeBlossomBlock" => F::Hanging { center: true },
        "LilyPadBlock" => F::LilyPad,
        "SandBlock" | "ColoredFallingBlock" | "BrushableBlock" | "DragonEggBlock" => F::Falling,
        "ConcretePowderBlock" => F::ConcretePowder,
        _ => return None,
    })
}

/// The family of every block, by block registry id.
fn table() -> &'static [Family] {
    static TABLE: OnceLock<Vec<Family>> = OnceLock::new();
    TABLE.get_or_init(|| {
        BLOCKS
            .iter()
            .enumerate()
            .map(|(index, block)| {
                plank_data::physics::block(index)
                    .and_then(|p| family_of_class(p.class, block.name))
                    .unwrap_or(Family::Deferred)
            })
            .collect()
    })
}

/// The family of the block of `state` ([`Family::Deferred`] for unknown states).
pub fn family(state: u16) -> Family {
    block_index(state)
        .and_then(|index| table().get(index).copied())
        .unwrap_or(Family::Deferred)
}

/// Whether the block of `state` is waterlogged.
pub fn waterlogged(state: u16) -> bool {
    get_bool(state, "waterlogged")
}

/// `waterlogged = fluid at pos is a water source`, for blocks with the property.
pub fn with_water(world: &dyn BlockWorld, state: u16, pos: BlockPos) -> u16 {
    if has(state, "waterlogged") {
        with_bool(
            state,
            "waterlogged",
            state::is_water_source(world.state(pos)),
        )
    } else {
        state
    }
}

/// `getStateForPlacement` of the block whose default state is `default` at
/// `context.clicked_pos()`; `None` refuses the placement.
pub fn state_for_placement(
    world: &dyn BlockWorld,
    default: u16,
    context: &PlaceContext<'_>,
) -> Option<u16> {
    use Family as F;
    let pos = context.clicked_pos();
    let fresh = with_water(world, default, pos);
    match family(default) {
        F::Plain | F::Deferred | F::Unreplaceable => Some(default),
        F::Waterlogged => Some(fresh),
        F::Axis
        | F::Facing(_)
        | F::Anvil
        | F::Hopper
        | F::Chest
        | F::Rod
        | F::AmethystCluster
        | F::ConcretePowder
        | F::Falling => facing::state_for_placement(world, fresh, context),
        F::Stairs | F::Slab | F::Trapdoor => stairs::state_for_placement(world, fresh, context),
        F::Door | F::Bed | F::DoublePlant => double::state_for_placement(world, fresh, context),
        F::Fence | F::FenceGate | F::Wall | F::Pane => {
            connect::state_for_placement(world, fresh, context)
        }
        F::Torch
        | F::WallTorch
        | F::StandingSign
        | F::WallSign
        | F::CeilingHangingSign
        | F::WallHangingSign
        | F::StandingBanner
        | F::WallBanner
        | F::StandingSkull
        | F::WallSkull
        | F::CoralPlant
        | F::CoralWallFan
        | F::Ladder
        | F::FaceAttached { .. }
        | F::Lantern
        | F::Hanging { .. } => attach::state_for_placement(world, fresh, context),
        F::SnowLayer | F::Candle | F::SeaPickle | F::TurtleEgg | F::Segmented(_) => {
            counters::state_for_placement(world, fresh, context)
        }
        F::Plant(_)
        | F::Leaves
        | F::Snowy
        | F::Carpet
        | F::PressurePlate
        | F::Cake
        | F::LilyPad => plants::state_for_placement(world, fresh, context),
    }
}

/// `canSurvive` of `state` at `pos`.
pub fn can_survive(world: &dyn BlockWorld, state: u16, pos: BlockPos) -> bool {
    use Family as F;
    match family(state) {
        F::Door | F::Bed | F::DoublePlant => double::can_survive(world, state, pos),
        F::Torch
        | F::WallTorch
        | F::StandingSign
        | F::WallSign
        | F::CeilingHangingSign
        | F::WallHangingSign
        | F::StandingBanner
        | F::WallBanner
        | F::CoralPlant
        | F::CoralWallFan
        | F::Ladder
        | F::FaceAttached { .. }
        | F::Lantern
        | F::Hanging { .. } => attach::can_survive(world, state, pos),
        F::AmethystCluster => facing::can_survive(world, state, pos),
        F::SnowLayer | F::Candle | F::SeaPickle | F::Segmented(_) => {
            counters::can_survive(world, state, pos)
        }
        F::Plant(_) | F::Carpet | F::PressurePlate | F::Cake | F::LilyPad => {
            plants::can_survive(world, state, pos)
        }
        _ => true,
    }
}

/// `canBeReplaced(state, context)`.
pub fn can_be_replaced(world: &dyn BlockWorld, state: u16, context: &PlaceContext<'_>) -> bool {
    use Family as F;
    match family(state) {
        F::Slab => stairs::slab_can_be_replaced(state, context),
        F::SnowLayer | F::Candle | F::SeaPickle | F::TurtleEgg | F::Segmented(_) => {
            counters::can_be_replaced(world, state, context)
        }
        F::Unreplaceable => false,
        _ => default_can_be_replaced(state, context),
    }
}

/// `BlockBehaviour.canBeReplaced`: the state is replaceable and the held item is not the
/// block's own item.
pub fn default_can_be_replaced(state: u16, context: &PlaceContext<'_>) -> bool {
    state::replaceable(state) && (context.item.is_empty() || !context.holds_item_of(state))
}

/// `updateShape`; see [`BlockBehaviour::update_shape`].
pub fn update_shape(world: &mut dyn BlockWorld, update: &ShapeUpdate) -> u16 {
    use Family as F;
    let state = update.state;
    if waterlogged(state) {
        schedule_water_tick(world, update.pos);
    }
    match family(state) {
        F::Plain
        | F::Deferred
        | F::Unreplaceable
        | F::Waterlogged
        | F::Axis
        | F::Facing(_)
        | F::Hopper
        | F::Rod
        | F::TurtleEgg => state,
        F::Anvil | F::Falling | F::ConcretePowder | F::Chest | F::AmethystCluster => {
            facing::update_shape(world, update)
        }
        F::Stairs | F::Slab | F::Trapdoor => stairs::update_shape(world, update),
        F::Door | F::Bed | F::DoublePlant => double::update_shape(world, update),
        F::Fence | F::FenceGate | F::Wall | F::Pane => connect::update_shape(world, update),
        F::Torch
        | F::WallTorch
        | F::StandingSign
        | F::WallSign
        | F::CeilingHangingSign
        | F::WallHangingSign
        | F::StandingBanner
        | F::WallBanner
        | F::StandingSkull
        | F::WallSkull
        | F::CoralPlant
        | F::CoralWallFan
        | F::Ladder
        | F::FaceAttached { .. }
        | F::Lantern
        | F::Hanging { .. } => attach::update_shape(world, update),
        F::SnowLayer | F::Candle | F::SeaPickle | F::Segmented(_) => {
            counters::update_shape(world, update)
        }
        F::Plant(_)
        | F::Leaves
        | F::Snowy
        | F::Carpet
        | F::PressurePlate
        | F::Cake
        | F::LilyPad => plants::update_shape(world, update),
    }
}

/// `onPlace`: falling blocks schedule their fall tick.
pub fn on_place(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
    if matches!(
        family(state),
        Family::Falling | Family::ConcretePowder | Family::Anvil
    ) {
        facing::schedule_fall(world, state, pos);
    }
}

/// `scheduleTick(pos, Fluids.WATER, 5)`.
pub fn schedule_water_tick(world: &mut dyn BlockWorld, pos: BlockPos) {
    schedule_tick(
        world,
        TickKind::Fluid,
        pos,
        "minecraft:water",
        WATER_TICK_DELAY,
        TickPriority::Normal,
    );
}

/// `Fluids.WATER.getTickDelay`.
pub const WATER_TICK_DELAY: i32 = 5;

/// The block behaviour the server runs: shape updates and `onPlace` by family; everything
/// else keeps vanilla's base behaviour (the trait defaults).
#[derive(Debug, Clone, Copy, Default)]
pub struct FamiliesBehaviour;

impl BlockBehaviour for FamiliesBehaviour {
    fn update_shape(&self, world: &mut dyn BlockWorld, update: &ShapeUpdate) -> u16 {
        update_shape(world, update)
    }

    fn on_place(
        &self,
        world: &mut dyn BlockWorld,
        state: u16,
        pos: BlockPos,
        old_state: u16,
        moved_by_piston: bool,
    ) {
        let _ = (old_state, moved_by_piston);
        on_place(world, state, pos);
    }
}
