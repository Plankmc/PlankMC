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
//!   [`BlockBehaviour`];
//! * `setPlacedBy` (doors, beds, two-high plants) lives with the placement code
//!   (`interaction::place`), because Paper captures its writes; the M9 blocks' `setPlacedBy`
//!   (diodes, pistons) is the [`BlockBehaviour::set_placed_by`](super::BlockBehaviour) hook.
//!
//! Every other hook of [`FamiliesBehaviour`] (ticks, neighbour changes, block events,
//! redstone) dispatches on the M9 reaction table ([`super::reactor`]), which is orthogonal to
//! the family. The M9 blocks that also need placement (wire, diodes, observers, pistons, note
//! blocks, lamps, liquids, bubble columns, water plants, the crafter) have families routed to
//! the same modules ([`crate::fluids`], [`crate::redstone`], [`crate::piston`]).
//!
//! Waterloggable blocks are placed waterlogged in a water source and schedule a water tick on
//! shape updates while waterlogged (unless the update removes a block whose class checks
//! survival first, [`update_shape`]). Doors, trapdoors, fence gates and lamps read redstone
//! power when placed (M9 R4, `redstone::openable` and `redstone::lamp`).
//!
//! The `tier2_*` modules hold the tier-2 families of D14 (W5): multiface sheets and vines,
//! mushroom blocks, chorus, scaffolding, campfires, lecterns, bells, tripwire, farmland and
//! paths, sugar cane and cactus, cocoa, jigsaw blocks and frogspawn, and the tool state swaps
//! of axes, hoes and shovels (`tier2_tools`, which also lets copper chests and doors follow
//! their scraped or unwaxed other half).
//!
//! M9b (design D39) maps the classes M9 deferred: the plants ([`growth_plants`]: bamboo,
//! growing plants, pitcher crops, attached stems, propagules, small dripleaf, hanging moss,
//! mossy carpets, shelf mushrooms, mushrooms, dried ghasts), pointed dripstone and sulfur
//! spikes ([`dripstone`]), fire and soul fire and the nether portal ([`crate::fire`]), rails
//! ([`crate::rail`]), the daylight detector ([`crate::redstone::daylight`]) and shelves
//! ([`crate::blocks::shelf`]); living corals schedule their death from [`coral`]. Only M10's and
//! M11's classes stay deferred.
//!
//! M10 (design D46) maps big dripleaf ([`crate::blocks::dripleaf`]), keeps only detector rails
//! (vehicles, M11 or later) and M11's sculk deferred, and routes the entity hooks
//! (`entity_inside`, `step_on`, `fall_on`, `update_entity_movement_after_fall_on`,
//! `collision_shape_for`) and the explosion hooks to [`crate::blocks::contact`],
//! [`crate::redstone::plate`], [`crate::redstone::tripwire`], [`crate::blocks::tnt`],
//! [`crate::blocks::dripleaf`] and [`crate::entity::physics::shapes`]. The M9b plants' and coral blocks' `setPlacedBy` (a head's
//! random age, the small dripleaf's upper half, the mossy carpet's topper, the dried ghast's
//! sound, a dry coral block's death tick) is the [`BlockBehaviour::set_placed_by`] hook, and
//! crops and mushrooms read the light where they stand ([`crate::world::light`]).

pub mod attach;
pub mod block_entity;
pub mod connect;
pub mod coral;
pub mod counters;
pub mod double;
pub mod dripstone;
pub mod facing;
pub mod growth_plants;
pub mod plants;
pub mod potent_sulfur;
pub mod stairs;
pub mod state;
pub mod ticked;
pub mod tier2_bell;
pub mod tier2_campfire;
pub mod tier2_chorus;
pub mod tier2_lectern;
pub mod tier2_misc;
pub mod tier2_multiface;
pub mod tier2_mushroom;
pub mod tier2_scaffolding;
pub mod tier2_stalks;
pub mod tier2_tilled;
pub mod tier2_tools;
pub mod tier2_tripwire;
pub mod water_plants;

#[cfg(test)]
mod tests;
#[cfg(test)]
mod tier2_tests;

use std::borrow::Cow;
use std::sync::OnceLock;

use plank_data::blocks::{BLOCKS, block_index};
use plank_data::shapes::Aabb;
use plank_types::{BlockPos, Vec3};

use super::reactor::{AnalogKind, GrowingKind, RailKind, Reactor, reactor};
use super::shape_update::ShapeUpdate;
use super::{BlockBehaviour, ProjectileFacts};
use super::{
    amethyst, cauldron, composter, coral as coral_blocks, projectile_hit, shelf, weathering,
};
use crate::block_entity::{gateway, jukebox, lectern};
use crate::entity::EntityRef;
use crate::entity::physics::inside::InsideEffectCollector;
use crate::entity::physics::movement::FallDamage;
use crate::entity::physics::shapes::CollisionContext;
use crate::growth;
use crate::interaction::place_context::{Hit, PlaceContext, Placer};
use crate::redstone::{
    bell, bulb, button, comparator, crafter, daylight, diode, dispenser, hopper, lamp, lever, note,
    observer, openable, ore, plate, repeater, signal, torch, trapped, tripwire, wire,
};
use crate::world::explosion::{BlockInteraction, ExplosionDrops, ExplosionParams};
use crate::world::flags::UpdateFlags;
use crate::world::precipitation::Precipitation;
use crate::world::random::SimpleRandom;
use crate::world::ticks::{TickKind, TickPriority, schedule_tick};
use crate::world::{BlockWorld, Direction};
use crate::{container, fluids};
use crate::{fire, piston, rail};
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
    /// Potent sulfur: its state follows the water above and the geyser below
    /// ([`potent_sulfur`]).
    PotentSulfur,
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
    /// Glow lichen, sculk veins and resin clumps (`MultifaceBlock`).
    Multiface,
    Vine,
    /// Mushroom blocks and stems (`HugeMushroomBlock`).
    HugeMushroom,
    ChorusPlant,
    ChorusFlower,
    Scaffolding,
    Campfire,
    Lectern,
    Bell,
    TripWire,
    TripWireHook,
    /// Farmland and dirt paths: dirt under a solid block.
    Tilled,
    SugarCane,
    Cactus,
    CactusFlower,
    Cocoa,
    Jigsaw,
    Frogspawn,
    // M9 (design D36): placement and shapes routed to the M9 modules.
    /// Water and lava.
    Liquid,
    BubbleColumn,
    /// Seagrass, tall seagrass, kelp and kelp plants.
    WaterPlant,
    /// Redstone wire.
    Wire,
    Repeater,
    Comparator,
    Observer,
    /// Pistons and sticky pistons.
    Piston,
    PistonHead,
    MovingPiston,
    NoteBlock,
    /// Redstone lamps (lit at placement by power).
    Lamp,
    Crafter,
    // M9b (design D39): the classes M9 deferred, routed to their owners.
    /// Bamboo (the stalk).
    Bamboo,
    BambooSapling,
    /// Twisting, weeping and cave vines (the heads).
    GrowingHead,
    /// Twisting, weeping and cave vines plants (the bodies).
    GrowingBody,
    PitcherCrop,
    AttachedStem,
    /// Mangrove propagules.
    Propagule,
    SmallDripleaf,
    HangingMoss,
    MossyCarpet,
    ShelfMushroom,
    /// Brown and red mushrooms.
    Mushroom,
    DriedGhast,
    /// Pointed dripstone and sulfur spikes.
    Speleothem,
    /// Fire and soul fire.
    Fire,
    NetherPortal,
    /// Rails, powered rails and activator rails.
    Rail,
    DaylightDetector,
    Shelf,
    /// Big dripleaf and its stem (M10 D39; until RS fills it, as when deferred).
    BigDripleaf,
}

/// Probe classes that are not implemented yet, with the milestone that implements them
/// (`M10` = entities; `M11` = mobs and sculk; `M12` = world generation features).
pub const DEFERRED: &[(&str, &str)] = &[];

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
        | "BrittleIceBlock"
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
        | "WeatheringCopperGrateBlock"
        | "MangroveRootsBlock"
        | "SculkSensorBlock"
        | "SculkShriekerBlock" => F::Waterlogged,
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
        | "EnderChestBlock"
        | "VaultBlock"
        | "CopperGolemStatueBlock"
        | "WeatheringCopperGolemStatueBlock" => F::Facing(FacingRule::HorizontalOpposite),
        "DecoratedPotBlock" | "CalibratedSculkSensorBlock" => F::Facing(FacingRule::Horizontal),
        "DispenserBlock" | "DropperBlock" | "BarrelBlock" | "CommandBlock" => {
            F::Facing(FacingRule::LookOpposite)
        }
        // Lightning rods face the clicked side, with no end-rod flip
        // (`LightningRodBlock.getStateForPlacement`).
        "ShulkerBoxBlock" | "LightningRodBlock" | "WeatheringLightningRodBlock" => {
            F::Facing(FacingRule::ClickedFace)
        }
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
        "EndRodBlock" => F::Rod,
        "AmethystClusterBlock" | "IceCrystalBlock" => F::AmethystCluster,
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
        // Tier 2 (W5).
        "MultifaceBlock" | "GlowLichenBlock" | "SculkVeinBlock" => F::Multiface,
        "VineBlock" => F::Vine,
        "HugeMushroomBlock" => F::HugeMushroom,
        "ChorusPlantBlock" => F::ChorusPlant,
        "ChorusFlowerBlock" => F::ChorusFlower,
        "ScaffoldingBlock" => F::Scaffolding,
        "CampfireBlock" => F::Campfire,
        "LecternBlock" => F::Lectern,
        "BellBlock" => F::Bell,
        "TripWireBlock" => F::TripWire,
        "TripWireHookBlock" => F::TripWireHook,
        "FarmlandBlock" | "PathBlock" => F::Tilled,
        "SugarCaneBlock" => F::SugarCane,
        "CactusBlock" => F::Cactus,
        "CactusFlowerBlock" => F::CactusFlower,
        "CocoaBlock" => F::Cocoa,
        "JigsawBlock" => F::Jigsaw,
        "FrogspawnBlock" => F::Frogspawn,
        // M9 (design D36).
        "LiquidBlock" => F::Liquid,
        "BubbleColumnBlock" => F::BubbleColumn,
        "SeagrassBlock" | "TallSeagrassBlock" | "KelpBlock" | "KelpPlantBlock" => F::WaterPlant,
        "RedstoneWireBlock" => F::Wire,
        "RepeaterBlock" => F::Repeater,
        "ComparatorBlock" => F::Comparator,
        "ObserverBlock" => F::Observer,
        "PistonBaseBlock" => F::Piston,
        "PistonHeadBlock" => F::PistonHead,
        "MovingPistonBlock" => F::MovingPiston,
        "NoteBlock" => F::NoteBlock,
        "RedstoneLampBlock" => F::Lamp,
        "CrafterBlock" => F::Crafter,
        // M9b (design D39).
        "BambooStalkBlock" => F::Bamboo,
        "BambooSaplingBlock" => F::BambooSapling,
        "TwistingVinesBlock" | "WeepingVinesBlock" | "CaveVinesBlock" => F::GrowingHead,
        "TwistingVinesPlantBlock" | "WeepingVinesPlantBlock" | "CaveVinesPlantBlock" => {
            F::GrowingBody
        }
        "PitcherCropBlock" => F::PitcherCrop,
        "AttachedStemBlock" => F::AttachedStem,
        "MangrovePropaguleBlock" => F::Propagule,
        "SmallDripleafBlock" => F::SmallDripleaf,
        "HangingMossBlock" => F::HangingMoss,
        "MossyCarpetBlock" => F::MossyCarpet,
        "ShelfMushroomBlock" => F::ShelfMushroom,
        "MushroomBlock" => F::Mushroom,
        "DriedGhastBlock" => F::DriedGhast,
        "PointedDripstoneBlock" | "SulfurSpikeBlock" | "IcicleBlock" => F::Speleothem,
        "FireBlock" | "SoulFireBlock" => F::Fire,
        "NetherPortalBlock" => F::NetherPortal,
        "RailBlock" | "PoweredRailBlock" | "DetectorRailBlock" => F::Rail,
        "DaylightDetectorBlock" => F::DaylightDetector,
        "ShelfBlock" => F::Shelf,
        "BigDripleafBlock" | "BigDripleafStemBlock" => F::BigDripleaf,
        "PotentSulfurBlock" => F::PotentSulfur,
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
#[allow(clippy::too_many_lines, reason = "one arm per family")]
pub fn state_for_placement(
    world: &dyn BlockWorld,
    default: u16,
    context: &PlaceContext<'_>,
) -> Option<u16> {
    use Family as F;
    let pos = context.clicked_pos();
    let fresh = with_water(world, default, pos);
    // M11c2 CK: the creaking heart takes the clicked axis and updates its state from the
    // logs around it.
    if super::creaking_heart::is_heart(default) {
        let axis_state = facing::state_for_placement(world, fresh, context)?;
        return Some(super::creaking_heart::placement_state(
            world, axis_state, pos,
        ));
    }
    // `JukeboxBlock.getStateForPlacement` (26.4): the playlist mode of the container above.
    if reactor(default) == Reactor::Jukebox {
        return Some(jukebox::placement_state(world, fresh, pos));
    }
    match family(default) {
        F::Plain
        | F::Deferred
        | F::Unreplaceable
        | F::SugarCane
        | F::Cactus
        | F::CactusFlower
        | F::Liquid
        | F::BubbleColumn
        | F::PistonHead
        | F::MovingPiston => Some(default),
        F::Waterlogged => Some(fresh),
        F::PotentSulfur => Some(potent_sulfur::valid_block_state(world, default, pos)),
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
        F::Multiface | F::Vine => tier2_multiface::state_for_placement(world, fresh, context),
        F::HugeMushroom => Some(tier2_mushroom::state_for_placement(world, fresh, context)),
        F::ChorusPlant | F::ChorusFlower => {
            Some(tier2_chorus::state_for_placement(world, fresh, context))
        }
        F::Scaffolding => Some(tier2_scaffolding::state_for_placement(
            world, fresh, context,
        )),
        F::Campfire => Some(tier2_campfire::state_for_placement(world, fresh, context)),
        F::Lectern => Some(tier2_lectern::state_for_placement(fresh, context)),
        F::Bell => tier2_bell::state_for_placement(world, fresh, context),
        F::TripWire => Some(tier2_tripwire::wire_placement(world, fresh, context)),
        F::TripWireHook => tier2_tripwire::hook_placement(world, fresh, context),
        F::Tilled => Some(tier2_tilled::state_for_placement(world, fresh, pos)),
        F::Cocoa | F::Jigsaw | F::Frogspawn => {
            tier2_misc::state_for_placement(world, fresh, context)
        }
        F::WaterPlant => water_plants::state_for_placement(world, fresh, context),
        F::Wire => wire::state_for_placement(world, fresh, context),
        F::Repeater => repeater::state_for_placement(world, fresh, context),
        F::Comparator => comparator::state_for_placement(world, fresh, context),
        F::Observer => observer::state_for_placement(world, fresh, context),
        F::Piston => piston::base::state_for_placement(world, fresh, context),
        F::NoteBlock => note::state_for_placement(world, fresh, context),
        F::Lamp => lamp::state_for_placement(world, fresh, context),
        F::Crafter => crafter::state_for_placement(world, fresh, context),
        F::Bamboo
        | F::BambooSapling
        | F::GrowingHead
        | F::GrowingBody
        | F::PitcherCrop
        | F::AttachedStem
        | F::Propagule
        | F::SmallDripleaf
        | F::HangingMoss
        | F::MossyCarpet
        | F::ShelfMushroom
        | F::Mushroom
        | F::DriedGhast => growth_plants::state_for_placement(world, fresh, context),
        F::Speleothem => dripstone::state_for_placement(world, fresh, context),
        F::Fire => fire::place::state_for_placement(world, fresh, context),
        F::NetherPortal => fire::portal::state_for_placement(world, fresh, context),
        F::Rail => rail::state_for_placement(world, fresh, context),
        F::DaylightDetector => daylight::state_for_placement(world, fresh, context),
        F::Shelf => shelf::state_for_placement(world, fresh, context),
        F::BigDripleaf => crate::blocks::dripleaf::state_for_placement(world, default, context),
    }
}

/// Whether `family` is one of the plant families of [`growth_plants`].
const fn is_growth_plant(family: Family) -> bool {
    matches!(
        family,
        Family::Bamboo
            | Family::BambooSapling
            | Family::GrowingHead
            | Family::GrowingBody
            | Family::PitcherCrop
            | Family::AttachedStem
            | Family::Propagule
            | Family::SmallDripleaf
            | Family::HangingMoss
            | Family::MossyCarpet
            | Family::ShelfMushroom
            | Family::Mushroom
            | Family::DriedGhast
    )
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
        F::Multiface | F::Vine => tier2_multiface::can_survive(world, state, pos),
        F::ChorusPlant | F::ChorusFlower => tier2_chorus::can_survive(world, state, pos),
        F::Scaffolding => tier2_scaffolding::can_survive(world, pos),
        F::Bell => tier2_bell::can_survive(world, state, pos),
        F::TripWireHook => tier2_tripwire::hook_can_survive(world, state, pos),
        F::Tilled => tier2_tilled::can_survive(world, state, pos),
        F::SugarCane | F::Cactus | F::CactusFlower => tier2_stalks::can_survive(world, state, pos),
        F::Cocoa | F::Frogspawn => tier2_misc::can_survive(world, state, pos),
        F::WaterPlant => water_plants::can_survive(world, state, pos),
        F::BubbleColumn => fluids::bubble::can_survive(world, state, pos),
        F::Wire => wire::can_survive(world, state, pos),
        F::Repeater | F::Comparator => diode::can_survive(world, state, pos),
        F::PistonHead => piston::head::can_survive(world, state, pos),
        family if is_growth_plant(family) => growth_plants::can_survive(world, state, pos),
        F::Speleothem => dripstone::can_survive(world, state, pos),
        F::BigDripleaf => crate::blocks::dripleaf::survives(world, state, pos),
        F::Fire => fire::place::can_survive(world, state, pos),
        F::Rail => rail::can_survive(world, state, pos),
        _ => true,
    }
}

/// `canBeReplaced(state, context)`.
pub fn can_be_replaced(world: &dyn BlockWorld, state: u16, context: &PlaceContext<'_>) -> bool {
    use Family as F;
    match family(state) {
        // `ScaffoldingBlock.canBeReplaced`: the held item is scaffolding.
        F::Scaffolding => context.holds_item_of(state),
        F::Slab => stairs::slab_can_be_replaced(state, context),
        F::SnowLayer | F::Candle | F::SeaPickle | F::TurtleEgg | F::Segmented(_) => {
            counters::can_be_replaced(world, state, context)
        }
        F::Unreplaceable => false,
        F::Multiface | F::Vine => tier2_multiface::can_be_replaced(world, state, context),
        _ => default_can_be_replaced(state, context),
    }
}

/// `BlockBehaviour.canBeReplaced`: the state is replaceable and the held item is not the
/// block's own item.
pub fn default_can_be_replaced(state: u16, context: &PlaceContext<'_>) -> bool {
    state::replaceable(state) && (context.item.is_empty() || !context.holds_item_of(state))
}

/// `updateShape`; see [`BlockBehaviour::update_shape`].
///
/// A waterlogged state schedules its water tick where its vanilla class does (FL §5 audit):
/// most classes schedule it first, whatever the shape update does next; the classes that
/// check survival first (`water_tick_after_survival`) schedule it only when the block stays.
#[allow(clippy::too_many_lines, reason = "one arm per family")]
pub fn update_shape(world: &mut dyn BlockWorld, update: &ShapeUpdate) -> u16 {
    use Family as F;
    let state = update.state;
    // M11c2 CK: the creaking heart schedules its 1-tick state check on any shape update.
    if super::creaking_heart::is_heart(state) {
        return super::creaking_heart::update_shape(world, update);
    }
    // `JukeboxBlock.updateShape` (26.4): the playlist mode follows the block above.
    if reactor(state) == Reactor::Jukebox {
        return jukebox::update_shape(world, update);
    }
    // `BeehiveBlock.updateShape`: a fire beside a hive drives its bees out.
    if plank_data::blocks::block_of_state(world.state(update.neighbor_pos))
        .is_some_and(|block| block.name == "minecraft:fire")
        && super::beehive::is_hive(state)
    {
        crate::block_entity::beehive::empty_all_living(
            world,
            update.pos,
            state,
            None,
            crate::block_entity::beehive::BeeReleaseStatus::Emergency,
        );
    }
    let water_after_survival = waterlogged(state) && water_tick_after_survival(state);
    if waterlogged(state) && !water_after_survival {
        schedule_water_tick(world, update.pos);
    }
    let new_state = match family(state) {
        // Living coral blocks schedule their death while dry (D19).
        F::Plain if matches!(reactor(state), Reactor::Coral(_)) => {
            coral::update_shape(world, update)
        }
        F::Plain
        | F::Deferred
        | F::Unreplaceable
        | F::Waterlogged
        | F::Axis
        | F::Facing(_)
        | F::Hopper
        | F::Rod
        | F::TurtleEgg
        | F::Lectern
        | F::Jigsaw
        | F::Piston
        | F::MovingPiston
        | F::Lamp
        | F::Crafter
        | F::DaylightDetector
        | F::Shelf => state,
        F::PotentSulfur => potent_sulfur::update_shape(world, state, update.pos),
        F::BigDripleaf => crate::blocks::dripleaf::update_shape(world, update),
        F::Chest if tier2_tools::is_copper_chest(state) => tier2_tools::copper_chest_update(update),
        F::Anvil | F::Falling | F::ConcretePowder | F::Chest | F::AmethystCluster => {
            facing::update_shape(world, update)
        }
        F::Stairs | F::Slab | F::Trapdoor => stairs::update_shape(world, update),
        F::Door => tier2_tools::door_half_follows(update)
            .unwrap_or_else(|| double::update_shape(world, update)),
        F::Bed | F::DoublePlant => double::update_shape(world, update),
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
        | F::Ladder
        | F::FaceAttached { .. }
        | F::Lantern
        | F::Hanging { .. } => attach::update_shape(world, update),
        F::CoralPlant | F::CoralWallFan => coral::update_shape(world, update),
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
        F::Multiface | F::Vine => tier2_multiface::update_shape(world, update),
        F::HugeMushroom => tier2_mushroom::update_shape(update),
        F::ChorusPlant | F::ChorusFlower => tier2_chorus::update_shape(world, update),
        F::Scaffolding => {
            tier2_scaffolding::schedule_check(world, update.pos);
            state
        }
        F::Campfire => tier2_campfire::update_shape(state, update.direction, update.neighbor_state),
        F::Bell => tier2_bell::update_shape(world, update),
        F::TripWire => tier2_tripwire::wire_update(update),
        F::TripWireHook => tier2_tripwire::hook_update(world.as_dyn(), update),
        F::Tilled => tier2_tilled::update_shape(world, update),
        F::SugarCane | F::Cactus | F::CactusFlower => tier2_stalks::update_shape(world, update),
        F::Cocoa | F::Frogspawn => tier2_misc::update_shape(world, update),
        F::Liquid => fluids::block::update_shape(world, update),
        F::BubbleColumn => fluids::bubble::update_shape(world, update),
        F::WaterPlant => water_plants::update_shape(world, update),
        F::Wire => wire::update_shape(world, update),
        F::Repeater => repeater::update_shape(world, update),
        F::Comparator => comparator::update_shape(world, update),
        F::Observer => observer::update_shape(world, update),
        F::PistonHead => piston::head::update_shape(world, update),
        F::NoteBlock => note::update_shape(world, update),
        F::Bamboo
        | F::BambooSapling
        | F::GrowingHead
        | F::GrowingBody
        | F::PitcherCrop
        | F::AttachedStem
        | F::Propagule
        | F::SmallDripleaf
        | F::HangingMoss
        | F::MossyCarpet
        | F::ShelfMushroom
        | F::Mushroom
        | F::DriedGhast => growth_plants::update_shape(world, update),
        F::Speleothem => dripstone::update_shape(world, update),
        F::Fire => fire::place::update_shape(world, update),
        F::NetherPortal => fire::portal::update_shape(world, update),
        F::Rail => rail::update_shape(world, update),
    };
    if water_after_survival && !state::is_air(new_state) {
        schedule_water_tick(world, update.pos);
    }
    new_state
}

/// Whether the vanilla class of the waterloggable `state` checks survival before it schedules
/// the water tick of a waterlogged state, so that a block the shape update removes schedules
/// none: sea pickles, ladders, the four kinds of signs, hanging roots and the living corals
/// (plants, fans and wall fans; dead corals schedule first). In these classes the update
/// returns air exactly when that first check fails.
fn water_tick_after_survival(state: u16) -> bool {
    use Family as F;
    match family(state) {
        F::BigDripleaf
        | F::SeaPickle
        | F::Ladder
        | F::StandingSign
        | F::WallSign
        | F::CeilingHangingSign
        | F::WallHangingSign
        | F::Hanging { center: false } => true,
        F::CoralPlant | F::CoralWallFan => {
            plank_data::physics::block_of_state(state).is_some_and(|b| {
                matches!(
                    b.class,
                    "CoralPlantBlock" | "CoralFanBlock" | "CoralWallFanBlock"
                )
            })
        }
        _ => false,
    }
}

/// `BeehiveBlock.onExplosionHit`: the base hit, whose drops let the bees out for some
/// sources, then the anger of the bees around (a wind charge's too).
fn hive_explosion_hit(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    explosion: &ExplosionParams,
    drops: &mut ExplosionDrops,
) {
    if explosion.interaction != BlockInteraction::TriggerBlock
        && let Some(crate::entity::EntityRef::Stored(source)) = explosion.source
        && crate::block_entity::beehive::releases_on_drops(world.as_dyn(), source)
    {
        crate::block_entity::beehive::empty_all_living(
            world,
            pos,
            state,
            None,
            crate::block_entity::beehive::BeeReleaseStatus::Emergency,
        );
    }
    crate::world::explosion::default_on_explosion_hit(world, state, pos, explosion, drops);
    crate::blocks::beehive::anger_nearby_bees(world, pos);
}

/// `onPlace`: falling blocks schedule their fall tick, scaffolding its distance check, potent
/// sulfur starts its geyser.
pub fn on_place(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
    match family(state) {
        Family::Falling | Family::ConcretePowder | Family::Anvil => {
            facing::schedule_fall(world, state, pos);
        }
        Family::Scaffolding => tier2_scaffolding::schedule_check(world, pos),
        Family::PotentSulfur => crate::block_entity::potent_sulfur::on_place(world, state, pos),
        _ => {}
    }
}

/// `scheduleTick(pos, Fluids.WATER, 5)`.
pub fn schedule_water_tick(world: &mut dyn BlockWorld, pos: BlockPos) {
    schedule_tick(
        world,
        TickKind::Fluid,
        pos,
        fluids::WATER,
        WATER_TICK_DELAY,
        TickPriority::Normal,
    );
}

/// `Fluids.WATER.getTickDelay`.
pub const WATER_TICK_DELAY: i32 = 5;

/// The block behaviour the server runs: shape updates and placement by family, every other
/// hook by the reaction table ([`reactor`]); a hook nothing reacts to keeps vanilla's base
/// behaviour (the trait default). The M9b reactors route to their owners' modules (D39).
#[derive(Debug, Clone, Copy, Default)]
pub struct FamiliesBehaviour;

impl BlockBehaviour for FamiliesBehaviour {
    fn update_shape(&self, world: &mut dyn BlockWorld, update: &ShapeUpdate) -> u16 {
        update_shape(world, update)
    }

    fn neighbor_changed(
        &self,
        world: &mut dyn BlockWorld,
        state: u16,
        pos: BlockPos,
        source_block: u32,
        moved_by_piston: bool,
    ) {
        use Reactor as R;
        let (source, moved) = (source_block, moved_by_piston);
        match reactor(state) {
            R::Liquid => fluids::block::neighbor_changed(world, state, pos),
            R::Sponge => fluids::sponge::neighbor_changed(world, state, pos),
            R::Wire => wire::neighbor_changed(world, state, pos, source, moved),
            R::RedstoneTorch => torch::neighbor_changed(world, state, pos, source, moved),
            R::Repeater => repeater::neighbor_changed(world, state, pos, source, moved),
            R::Comparator => comparator::neighbor_changed(world, state, pos, source, moved),
            R::Lamp => lamp::neighbor_changed(world, state, pos, source, moved),
            R::CopperBulb => bulb::neighbor_changed(world, state, pos, source, moved),
            R::NoteBlock => note::neighbor_changed(world, state, pos, source, moved),
            R::Bell => bell::neighbor_changed(world, state, pos, source, moved),
            R::Door | R::Trapdoor | R::FenceGate => {
                openable::neighbor_changed(world, state, pos, source, moved);
            }
            R::Hopper => hopper::neighbor_changed(world, state, pos, source, moved),
            R::Dispenser | R::Dropper => {
                dispenser::neighbor_changed(world, state, pos, source, moved);
            }
            R::Crafter => crafter::neighbor_changed(world, state, pos, source, moved),
            R::PistonBase { .. } => {
                piston::base::neighbor_changed(world, state, pos, source, moved);
            }
            R::PistonHead => piston::head::neighbor_changed(world, state, pos, source, moved),
            R::FrostedIce => growth::ice::neighbor_changed(world, state, pos, source, moved),
            R::Rail(_) => rail::neighbor_changed(world, state, pos, source, moved),
            R::Shelf => shelf::neighbor_changed(world, state, pos, source, moved),
            R::Jukebox => jukebox::neighbor_changed(world, state, pos),
            R::Tnt => crate::blocks::tnt::neighbor_changed(world, state, pos),
            R::BigDripleaf => crate::blocks::dripleaf::neighbor_changed(world, state, pos),
            R::Analog(AnalogKind::CommandBlock) => {
                super::command_block::neighbor_changed(world, state, pos);
            }
            _ if super::structure_block::is_structure_block(state) => {
                super::structure_block::neighbor_changed(world, pos);
            }
            _ => {}
        }
    }

    fn on_place(
        &self,
        world: &mut dyn BlockWorld,
        state: u16,
        pos: BlockPos,
        old_state: u16,
        moved_by_piston: bool,
    ) {
        use Reactor as R;
        // `CarvedPumpkinBlock.onPlace`: a placed pumpkin head tries the golem patterns.
        if super::golem_pattern::is_pumpkin_head(state) {
            super::golem_pattern::on_placed(world, state, pos, old_state);
        }
        on_place(world, state, pos);
        let (old, moved) = (old_state, moved_by_piston);
        match reactor(state) {
            R::Liquid => fluids::block::on_place(world, state, pos, old),
            R::BubbleColumn => fluids::bubble::on_place(world, state, pos),
            R::Sponge => fluids::sponge::on_place(world, state, pos, old),
            R::WetSponge => fluids::sponge::wet_on_place(world, state, pos),
            R::Wire => wire::on_place(world, state, pos, old, moved),
            R::RedstoneTorch => torch::on_place(world, state, pos, old, moved),
            R::Repeater => repeater::on_place(world, state, pos, old, moved),
            R::Comparator => comparator::on_place(world, state, pos, old, moved),
            R::Observer => observer::on_place(world, state, pos, old, moved),
            R::CopperBulb => bulb::on_place(world, state, pos, old, moved),
            R::Hopper => hopper::on_place(world, state, pos, old, moved),
            R::PistonBase { .. } => piston::base::on_place(world, state, pos, old, moved),
            R::Fire | R::SoulFire => fire::place::on_place(world, state, pos, old, moved),
            R::FrostedIce => growth::ice::on_place(world, state, pos, old, moved),
            R::SnifferEgg | R::Frogspawn | R::DriedGhast | R::TurtleEgg => {
                growth::eggs::on_place(world, state, pos, old, moved);
            }
            R::Composter => composter::on_place(world, state, pos, old, moved),
            R::Coral(_) => coral::on_place(world, state, pos, old, moved),
            R::Rail(RailKind::Detector) => {
                rail::detector::on_place(world, state, pos, old, moved);
            }
            R::Rail(_) => rail::on_place(world, state, pos, old, moved),
            R::Shelf => shelf::on_place(world, state, pos, old, moved),
            R::Tnt => crate::blocks::tnt::on_place(world, state, pos, old),
            R::Tripwire => tripwire::on_place(world, state, pos, old),
            // M10b (B38a): a target placed powered resets.
            _ if projectile_hit::is_target(state) => {
                projectile_hit::target_on_place(world, state, pos, old);
            }
            // M11c1 LT: a rod placed powered schedules its tick.
            _ if super::lightning_rod::is_rod(state) => {
                super::lightning_rod::on_place(world, state, pos, old);
            }
            // M11c2 SC: a placed powered sensor resets its power.
            _ if super::sculk::is_sensor(state) => {
                super::sculk::sensor::on_place(world, state, pos, old, moved);
            }
            _ => {}
        }
    }

    fn affect_neighbors_after_removal(
        &self,
        world: &mut dyn BlockWorld,
        old_state: u16,
        pos: BlockPos,
        moved_by_piston: bool,
    ) {
        use Reactor as R;
        let (old, moved) = (old_state, moved_by_piston);
        match reactor(old_state) {
            R::Wire => wire::affect_neighbors_after_removal(world, old, pos, moved),
            R::RedstoneTorch => torch::affect_neighbors_after_removal(world, old, pos, moved),
            R::Repeater | R::Comparator => {
                diode::affect_neighbors_after_removal(world, old, pos, moved);
            }
            R::Observer => observer::affect_neighbors_after_removal(world, old, pos, moved),
            R::Lever => lever::affect_neighbors_after_removal(world, old, pos, moved),
            R::Button => button::affect_neighbors_after_removal(world, old, pos, moved),
            R::PistonHead => piston::head::affect_neighbors_after_removal(world, old, pos, moved),
            R::MovingPiston => {
                piston::moving::affect_neighbors_after_removal(world, old, pos, moved);
            }
            // Containers tell the comparators around them (`updateNeighboursAfterDestroy`).
            R::TrappedChest
            | R::OpenerContainer
            | R::Hopper
            | R::Dispenser
            | R::Dropper
            | R::Crafter
            | R::Furnace
            | R::BrewingStand
            | R::Cauldron(_)
            | R::Composter
            | R::Jukebox
            | R::Lectern
            | R::Analog(_)
            | R::Cake
            | R::RespawnAnchor => {
                crate::redstone::analog::affect_neighbors_after_removal(world, old, pos, moved);
            }
            R::Rail(_) => rail::affect_neighbors_after_removal(world, old, pos, moved),
            R::Shelf => shelf::affect_neighbors_after_removal(world, old, pos, moved),
            R::PressurePlate(kind) => {
                plate::affect_neighbors_after_removal(world, kind, old, pos, moved);
            }
            R::Tripwire => tripwire::affect_neighbors_after_removal(world, old, pos, moved),
            _ if tripwire::is_hook(old) => {
                tripwire::hook_affect_neighbors_after_removal(world, old, pos, moved);
            }
            _ if super::lightning_rod::is_rod(old) => {
                super::lightning_rod::affect_neighbors_after_removal(world, old, pos);
            }
            _ => {}
        }
    }

    fn update_indirect_neighbour_shapes(
        &self,
        world: &mut dyn BlockWorld,
        state: u16,
        pos: BlockPos,
        flags: UpdateFlags,
        limit: i32,
    ) {
        if reactor(state) == Reactor::Wire {
            wire::update_indirect_neighbour_shapes(world, state, pos, flags, limit);
        }
    }

    fn tick(&self, world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
        use Reactor as R;
        // M11c2 SC: the sculk sensor, shrieker and catalyst own their scheduled ticks.
        if crate::blocks::sculk::handles_block_entity(state) {
            crate::blocks::sculk::tick(world, state, pos);
            return;
        }
        match reactor(state) {
            R::Liquid => fluids::block::tick(world, state, pos),
            R::BubbleColumn => fluids::bubble::tick(world, state, pos),
            R::Seagrass | R::TallSeagrass | R::Kelp | R::KelpPlant => {
                water_plants::tick(world, state, pos);
            }
            R::RedstoneTorch => torch::tick(world, state, pos),
            R::Repeater => repeater::tick(world, state, pos),
            R::Comparator => comparator::tick(world, state, pos),
            R::Observer => observer::tick(world, state, pos),
            R::Button => button::tick(world, state, pos),
            R::Lamp => lamp::tick(world, state, pos),
            R::Dispenser | R::Dropper => dispenser::tick(world, state, pos),
            R::Crafter => crafter::tick(world, state, pos),
            R::TrappedChest | R::OpenerContainer => container::openers::tick(world, state, pos),
            R::Leaves => ticked::leaves(world, state, pos),
            R::Stalk => ticked::stalk(world, state, pos),
            R::Chorus => ticked::chorus(world, state, pos),
            R::Tilled => ticked::tilled(world, state, pos),
            R::Scaffolding => ticked::scaffolding(world, state, pos),
            R::Falling(_) => ticked::falling(world, state, pos),
            R::PressurePlate(kind) => plate::tick(world, kind, state, pos),
            R::Tripwire => tripwire::tick(world, state, pos),
            R::BigDripleaf => crate::blocks::dripleaf::tick(world, state, pos),
            R::Fire => fire::tick::tick(world, state, pos),
            R::Bamboo | R::GrowingHead(_) | R::GrowingBody(_) => {
                growth_plants::tick(world, state, pos);
            }
            R::Eyeblossom | R::PottedEyeblossom => growth::eyeblossom::tick(world, state, pos),
            R::SnifferEgg | R::Frogspawn | R::DriedGhast => growth::eggs::tick(world, state, pos),
            R::FrostedIce => growth::ice::tick(world, state, pos),
            R::Coral(_) => coral_blocks::tick(world, state, pos),
            R::Speleothem => dripstone::tick(world, state, pos),
            R::Cauldron(_) => cauldron::tick(world, state, pos),
            R::Composter => composter::tick(world, state, pos),
            R::Lectern => lectern::tick(world, state, pos),
            R::Rail(RailKind::Detector) => rail::detector::tick(world, state, pos),
            // M11c2 CK: the heart's scheduled state check.
            R::Analog(AnalogKind::CreakingHeart) => {
                super::creaking_heart::tick(world, state, pos);
            }
            // Command blocks: mark, execute (through the application) and reschedule.
            R::Analog(AnalogKind::CommandBlock) => {
                super::command_block::tick(world, state, pos);
            }
            // Hanging moss has no reaction of its own: its survival tick comes with its
            // family.
            _ if family(state) == Family::HangingMoss => growth_plants::tick(world, state, pos),
            _ if tripwire::is_hook(state) => tripwire::hook_tick(world, state, pos),
            _ if projectile_hit::is_target(state) => projectile_hit::target_tick(world, state, pos),
            _ if super::lightning_rod::is_rod(state) => {
                super::lightning_rod::tick(world, state, pos);
            }
            _ => {}
        }
    }

    fn random_tick(
        &self,
        world: &mut dyn BlockWorld,
        state: u16,
        pos: BlockPos,
        random: &mut SimpleRandom,
    ) {
        use Reactor as R;
        match reactor(state) {
            R::RedstoneOre => ore::random_tick(world, state, pos, random),
            R::Liquid => fluids::lava::random_tick(world, state, pos, random),
            R::Crop | R::Stem | R::NetherWart | R::Cocoa => {
                growth::crops::random_tick(world, state, pos, random);
            }
            R::SweetBerry => growth::berries::random_tick(world, state, pos, random),
            R::Tilled => growth::farmland::random_tick(world, state, pos, random),
            R::Stalk => growth::stalks::random_tick(world, state, pos, random),
            R::Bamboo | R::BambooSapling => growth::bamboo::random_tick(world, state, pos, random),
            R::GrowingHead(kind) => {
                growth::growing::head_random_tick(world, state, pos, random, kind);
            }
            R::Kelp => {
                growth::growing::head_random_tick(world, state, pos, random, GrowingKind::Kelp);
            }
            R::Vine => growth::vines::random_tick(world, state, pos, random),
            R::Chorus => growth::chorus::random_tick(world, state, pos, random),
            R::Mushroom => growth::mushroom::random_tick(world, state, pos, random),
            R::Sapling | R::Propagule => growth::sapling::random_tick(world, state, pos, random),
            R::Eyeblossom | R::PottedEyeblossom => {
                growth::eyeblossom::random_tick(world, state, pos, random);
            }
            R::TurtleEgg | R::DriedGhast => growth::eggs::random_tick(world, state, pos, random),
            R::SpreadingSnowy | R::Nylium => growth::spread::random_tick(world, state, pos, random),
            R::Leaves => growth::leaves::random_tick(world, state, pos, random),
            R::Ice | R::SnowLayer | R::FrostedIce => {
                growth::ice::random_tick(world, state, pos, random);
            }
            R::NetherPortal => fire::portal::random_tick(world, state, pos, random),
            R::BuddingAmethyst => amethyst::random_tick(world, state, pos, random),
            // Weathering bulbs, doors, trapdoors, chests and golem statues keep their reactor.
            R::Weathering
            | R::CopperBulb
            | R::Door
            | R::Trapdoor
            | R::OpenerContainer
            | R::Analog(AnalogKind::CopperGolemStatue)
                if weathering::is_weathering(state) =>
            {
                weathering::random_tick(world, state, pos, random);
            }
            R::Speleothem => super::dripstone::random_tick(world, state, pos, random),
            _ => {}
        }
    }

    fn fluid_tick(&self, world: &mut dyn BlockWorld, pos: BlockPos, state: u16, fluid: u32) {
        fluids::tick(world, pos, state, fluid);
    }

    fn trigger_event(
        &self,
        world: &mut dyn BlockWorld,
        state: u16,
        pos: BlockPos,
        b0: i32,
        b1: i32,
    ) -> bool {
        use Reactor as R;
        match reactor(state) {
            R::NoteBlock => note::trigger_event(world, state, pos, b0, b1),
            R::Bell => bell::trigger_event(world, state, pos, b0, b1),
            R::PistonBase { .. } => piston::base::trigger_event(world, state, pos, b0, b1),
            R::TrappedChest | R::OpenerContainer | R::Analog(AnalogKind::ShulkerBox) => {
                container::openers::trigger_event(world, state, pos, b0, b1)
            }
            R::EndGateway => gateway::trigger_event(world, state, pos, b0, b1),
            // `DecoratedPotBlockEntity.triggerEvent`: event 1 with a wobble style
            // (0 positive, 1 negative) starts the wobble.
            R::Analog(AnalogKind::DecoratedPot) => b0 == 1 && (0..2).contains(&b1),
            // `PotentSulfurBlock.triggerEvent`: the geyser's start goes to the clients.
            _ => family(state) == Family::PotentSulfur,
        }
    }

    fn handle_precipitation(
        &self,
        world: &mut dyn BlockWorld,
        state: u16,
        pos: BlockPos,
        kind: Precipitation,
    ) {
        if let Reactor::Cauldron(_) = reactor(state) {
            cauldron::handle_precipitation(world, state, pos, kind);
        }
    }

    fn player_will_destroy(
        &self,
        world: &mut dyn BlockWorld,
        state: u16,
        pos: BlockPos,
        player: i32,
        tool: &plank_items::ItemStack,
    ) -> u16 {
        if super::creaking_heart::is_heart(state) {
            // M11c2 CK: the player kills the heart's protector and a natural heart awards
            // experience.
            super::creaking_heart::player_will_destroy(world, state, pos, player);
            return state;
        }
        match reactor(state) {
            Reactor::Fire | Reactor::SoulFire => {
                fire::place::player_will_destroy(world, state, pos, player);
            }
            Reactor::Tnt => crate::blocks::tnt::player_will_destroy(world, state, pos, player),
            // `TripWireBlock.playerWillDestroy`: shears in the main hand disarm the
            // string (flags 260) and post the `shear` game event before the break.
            Reactor::Tripwire => {
                if tool.item().name() == "minecraft:shears" {
                    world.set_block_default(
                        pos,
                        with_bool(state, "disarmed", true),
                        UpdateFlags::NONE,
                    );
                    world.post_game_event(
                        crate::world::game_event::GameEvent::SHEAR,
                        crate::world::game_event::block_center(pos),
                        &crate::world::game_event::GameEventContext::of(EntityRef::Player(player)),
                    );
                }
            }
            // `DecoratedPotBlock.playerWillDestroy`: a main-hand tool of
            // `#breaks_decorated_pots` without an enchantment of
            // `#prevents_decorated_pot_shattering` cracks the pot (flags 260), so its loot
            // table drops the sherds instead of the intact pot.
            Reactor::Analog(AnalogKind::DecoratedPot) => {
                let breaks = plank_data::tags::registry_tag(
                    "minecraft:item",
                    "minecraft:breaks_decorated_pots",
                );
                let prevents = plank_data::tags::registry_tag(
                    "minecraft:enchantment",
                    "minecraft:prevents_decorated_pot_shattering",
                );
                let shatters = !tool.is_empty()
                    && breaks.is_some_and(|tag| tag.contains(u32::from(tool.item().raw())));
                let protected = match tool.get(plank_items::ComponentType::ENCHANTMENTS) {
                    Some(plank_items::ComponentValue::Enchantments(enchantments)) => enchantments
                        .levels
                        .keys()
                        .any(|e| prevents.is_some_and(|tag| tag.contains(e.id()))),
                    _ => false,
                };
                if shatters && !protected {
                    let cracked = with_bool(state, "cracked", true);
                    world.set_block_default(pos, cracked, UpdateFlags::NONE);
                    return cracked;
                }
            }
            _ => {}
        }
        state
    }

    fn set_placed_by(
        &self,
        world: &mut dyn BlockWorld,
        state: u16,
        pos: BlockPos,
        placer: Option<&Placer>,
        item: Option<&plank_items::ItemStack>,
    ) {
        match reactor(state) {
            Reactor::Repeater => repeater::set_placed_by(world, state, pos, placer),
            Reactor::Comparator => comparator::set_placed_by(world, state, pos, placer),
            Reactor::PistonBase { .. } => piston::base::set_placed_by(world, state, pos, placer),
            Reactor::Crafter => crafter::set_placed_by(world, state, pos, placer),
            Reactor::Analog(AnalogKind::CommandBlock) => {
                super::command_block::set_placed_by(
                    world,
                    state,
                    pos,
                    item.is_some_and(|stack| {
                        stack
                            .get(plank_items::components::ComponentType::BLOCK_ENTITY_DATA)
                            .is_some()
                    }),
                );
            }
            _ if super::structure_block::is_structure_block(state) => {
                super::structure_block::set_placed_by(world, pos);
            }
            // A placed kelp head draws its random age (`growth_plants::placement_head_age`).
            Reactor::Kelp => growth_plants::draw_head_age(world),
            Reactor::Coral(_) => coral::set_placed_by(world, state, pos),
            Reactor::Jukebox => jukebox::set_placed_by(world, state, pos),
            _ if tripwire::is_hook(state) => tripwire::hook_set_placed_by(world, state, pos),
            _ if matches!(family(state), Family::StandingSkull | Family::WallSkull) => {
                crate::blocks::wither_build::check_spawn(world, state, pos);
            }
            _ if is_growth_plant(family(state)) => {
                growth_plants::set_placed_by(world, state, pos);
            }
            _ => {}
        }
    }

    fn attack(&self, world: &mut dyn BlockWorld, state: u16, pos: BlockPos, player: i32) {
        match reactor(state) {
            Reactor::NoteBlock => note::attack(world, state, pos, player),
            Reactor::RedstoneOre => ore::attack(world, state, pos, player),
            Reactor::Falling(super::reactor::FallingKind::DragonEgg) => {
                crate::blocks::falling::dragon_egg_attack(world, state, pos);
            }
            _ => {}
        }
    }

    fn is_signal_source(&self, state: u16) -> bool {
        use Reactor as R;
        if crate::blocks::sculk::is_sensor(state) {
            return true;
        }
        match reactor(state) {
            R::Wire => wire::is_signal_source(state),
            R::RedstoneTorch => torch::is_signal_source(state),
            R::Repeater => repeater::is_signal_source(state),
            R::Comparator => comparator::is_signal_source(state),
            R::Observer => observer::is_signal_source(state),
            R::Lever => lever::is_signal_source(state),
            R::Button => button::is_signal_source(state),
            R::TrappedChest => trapped::is_signal_source(state),
            R::RedstoneBlock => signal::powered_block_is_signal_source(state),
            R::DaylightDetector => daylight::is_signal_source(state),
            R::Lectern => lectern::is_signal_source(state),
            R::Jukebox => jukebox::is_signal_source(state),
            R::PressurePlate(kind) => plate::is_signal_source(kind, state),
            R::Rail(RailKind::Detector) => rail::detector::is_signal_source(state),
            _ if tripwire::is_hook(state) => tripwire::hook_is_signal_source(state),
            _ => projectile_hit::is_target(state) || super::lightning_rod::is_rod(state),
        }
    }

    fn signal(
        &self,
        world: &dyn BlockWorld,
        state: u16,
        pos: BlockPos,
        direction: Direction,
    ) -> i32 {
        use Reactor as R;
        if crate::blocks::sculk::is_sensor(state) {
            return crate::blocks::sculk::sensor::signal(world, state, pos, direction);
        }
        match reactor(state) {
            R::Wire => wire::signal(world, state, pos, direction),
            R::RedstoneTorch => torch::signal(world, state, pos, direction),
            R::Repeater => repeater::signal(world, state, pos, direction),
            R::Comparator => comparator::signal(world, state, pos, direction),
            R::Observer => observer::signal(world, state, pos, direction),
            R::Lever => lever::signal(world, state, pos, direction),
            R::Button => button::signal(world, state, pos, direction),
            R::TrappedChest => trapped::signal(world, state, pos, direction),
            R::RedstoneBlock => signal::powered_block_signal(state, direction),
            R::DaylightDetector => daylight::signal(world, state, pos, direction),
            R::Lectern => lectern::signal(world, state, pos, direction),
            R::Jukebox => jukebox::signal(world, state, pos, direction),
            R::PressurePlate(kind) => plate::signal(kind, state, direction),
            R::Rail(RailKind::Detector) => rail::detector::signal(state),
            _ if tripwire::is_hook(state) => tripwire::hook_signal(state, direction),
            _ if projectile_hit::is_target(state) => projectile_hit::target_signal(state),
            _ if super::lightning_rod::is_rod(state) => super::lightning_rod::signal(state),
            _ => 0,
        }
    }

    fn direct_signal(
        &self,
        world: &dyn BlockWorld,
        state: u16,
        pos: BlockPos,
        direction: Direction,
    ) -> i32 {
        use Reactor as R;
        if crate::blocks::sculk::is_sensor(state) {
            return crate::blocks::sculk::sensor::direct_signal(world, state, pos, direction);
        }
        match reactor(state) {
            R::Wire => wire::direct_signal(world, state, pos, direction),
            R::RedstoneTorch => torch::direct_signal(world, state, pos, direction),
            R::Repeater => repeater::direct_signal(world, state, pos, direction),
            R::Comparator => comparator::direct_signal(world, state, pos, direction),
            R::Observer => observer::direct_signal(world, state, pos, direction),
            R::Lever => lever::direct_signal(world, state, pos, direction),
            R::Button => button::direct_signal(world, state, pos, direction),
            R::TrappedChest => trapped::direct_signal(world, state, pos, direction),
            R::Lectern => lectern::direct_signal(world, state, pos, direction),
            R::PressurePlate(kind) => plate::direct_signal(kind, state, direction),
            R::Rail(RailKind::Detector) => rail::detector::direct_signal(state, direction),
            _ if tripwire::is_hook(state) => tripwire::hook_direct_signal(state, direction),
            _ if super::lightning_rod::is_rod(state) => {
                super::lightning_rod::direct_signal(state, direction)
            }
            _ => 0,
        }
    }

    fn has_analog_output(&self, state: u16) -> bool {
        crate::redstone::analog::has_analog_output(state)
    }

    fn analog_output(&self, world: &mut dyn BlockWorld, state: u16, pos: BlockPos) -> i32 {
        crate::redstone::analog::analog_output(world, state, pos)
    }

    fn wire_connects(&self, state: u16, direction: Option<Direction>) -> bool {
        match reactor(state) {
            Reactor::Wire => true,
            Reactor::Repeater => repeater::wire_connects(state, direction),
            Reactor::Observer => observer::wire_connects(state, direction),
            _ => direction.is_some() && self.is_signal_source(state),
        }
    }

    // M10 (design D46).

    fn entity_inside(
        &self,
        world: &mut dyn BlockWorld,
        state: u16,
        pos: BlockPos,
        entity: EntityRef,
        precise: bool,
        collector: &mut InsideEffectCollector,
    ) {
        match reactor(state) {
            Reactor::PressurePlate(kind) => {
                plate::entity_inside(world, kind, state, pos, entity, collector);
            }
            Reactor::Tripwire => tripwire::entity_inside(world, state, pos, entity, collector),
            // M10b (B39): wooden buttons pressed by arrows.
            Reactor::Button => button::entity_inside(world, state, pos),
            Reactor::Rail(RailKind::Detector) => {
                rail::detector::entity_inside(world, state, pos);
            }
            Reactor::BigDripleaf => {
                crate::blocks::dripleaf::entity_inside(
                    world, state, pos, entity, precise, collector,
                );
            }
            _ => {
                crate::blocks::contact::entity_inside(
                    world, state, pos, entity, precise, collector,
                );
            }
        }
    }

    fn step_on(&self, world: &mut dyn BlockWorld, state: u16, pos: BlockPos, entity: EntityRef) {
        if crate::blocks::sculk::handles_block_entity(state) {
            crate::blocks::sculk::step_on(world, state, pos, entity);
            return;
        }
        match reactor(state) {
            Reactor::RedstoneOre => ore::step_on(world, state, pos, entity),
            Reactor::BrittleIce => crate::blocks::brittle_ice::step_on(world, state, pos, entity),
            _ => crate::blocks::contact::step_on(world, state, pos, entity),
        }
    }

    fn fall_on(
        &self,
        world: &mut dyn BlockWorld,
        state: u16,
        pos: BlockPos,
        entity: EntityRef,
        fall_distance: f64,
    ) -> FallDamage {
        crate::blocks::contact::fall_on(world, state, pos, entity, fall_distance)
    }

    fn update_entity_movement_after_fall_on(
        &self,
        world: &dyn BlockWorld,
        state: u16,
        motion: Vec3,
        living: bool,
        suppresses_bounce: bool,
    ) -> Vec3 {
        crate::blocks::contact::update_entity_movement_after_fall_on(
            world,
            state,
            motion,
            living,
            suppresses_bounce,
        )
    }

    fn collision_shape_for(
        &self,
        world: &dyn BlockWorld,
        state: u16,
        pos: BlockPos,
        context: &CollisionContext,
    ) -> Cow<'static, [Aabb]> {
        crate::entity::physics::shapes::collision_shape_for(world, state, pos, context)
    }

    // M10b (design B28): a TRIGGER explosion's reactions (doors, trapdoors, gates, buttons,
    // levers, bells, candles); every other hit keeps the base.
    fn on_explosion_hit(
        &self,
        world: &mut dyn BlockWorld,
        state: u16,
        pos: BlockPos,
        explosion: &ExplosionParams,
        drops: &mut ExplosionDrops,
    ) {
        if explosion.interaction == BlockInteraction::TriggerBlock
            && crate::blocks::wind_trigger::reacts(state)
        {
            crate::blocks::wind_trigger::on_explosion_hit(world, state, pos, explosion, drops);
        } else if crate::blocks::creaking_heart::is_heart(state) {
            // M11c2 CK: the explosion kills the heart's protector and may award experience.
            crate::blocks::creaking_heart::on_explosion_hit(world, state, pos, explosion, drops);
        } else if crate::blocks::beehive::is_hive(state) {
            hive_explosion_hit(world, state, pos, explosion, drops);
        } else {
            crate::world::explosion::default_on_explosion_hit(world, state, pos, explosion, drops);
        }
    }

    fn pre_remove_side_effects(
        &self,
        world: &mut dyn BlockWorld,
        pos: BlockPos,
        old_state: u16,
        block_entity: &plank_world::BlockEntity,
    ) {
        if crate::blocks::creaking_heart::is_heart(old_state) {
            crate::blocks::creaking_heart::pre_remove_side_effects(world, pos);
        }
        if crate::blocks::sculk::is_shrieker(old_state) {
            // `SculkShriekerBlockEntity.preRemoveSideEffects`: a pending response still runs.
            crate::blocks::sculk::shrieker::pre_remove_side_effects(world, pos, old_state);
        }
        crate::loot::drops::on_block_entity_removed(world, pos, old_state, block_entity);
    }

    fn drop_from_explosion(&self, state: u16, explosion: &ExplosionParams) -> bool {
        match reactor(state) {
            Reactor::Tnt => crate::blocks::tnt::drop_from_explosion(state, explosion),
            _ => true,
        }
    }

    fn was_exploded(
        &self,
        world: &mut dyn BlockWorld,
        state: u16,
        pos: BlockPos,
        explosion: &ExplosionParams,
    ) {
        if reactor(state) == Reactor::Tnt {
            crate::blocks::tnt::was_exploded(world, state, pos, explosion);
        }
    }

    // M10b (design B38): target, TNT, campfires, candles, candle cakes, chorus flowers,
    // decorated pots, pointed dripstone, bells, the amethyst family and big dripleaf.
    fn on_projectile_hit(
        &self,
        world: &mut dyn BlockWorld,
        state: u16,
        hit: &Hit,
        projectile: &ProjectileFacts,
    ) {
        if projectile_hit::reacts(state) {
            projectile_hit::on_projectile_hit(world, state, hit, projectile);
        }
    }
}
