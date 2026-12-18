//! The reaction table (M9 design D36, M9b design D39): which block reacts to ticks, neighbour
//! changes, block events and redstone, by block.
//!
//! [`Reactor`] is orthogonal to the placement [`Family`](super::families::Family): a family
//! decides how a block is placed and how its shape follows its neighbours, a reactor what it
//! does when the world ticks or changes around it. The table is built once from the probe
//! class (and, where one class covers different blocks, the name), like the family table.
//! [`FamiliesBehaviour`](super::families::FamiliesBehaviour) implements every
//! [`BlockBehaviour`](super::BlockBehaviour) hook as a `match` on [`reactor`] that calls the
//! owning module (fluids, redstone, pistons, the ticked families, containers).
//!
//! The table is complete for M9 and M9b; the M9b bodies arrive with their packages (the W0
//! routing calls their stubs). M10 (design D46) adds pressure plates, tripwire strings, the
//! falling blocks by kind, TNT, cakes, respawn anchors and big dripleaf.

use std::sync::OnceLock;

use plank_data::blocks::{BLOCKS, block_index};

/// What a block does when the world ticks or changes around it; see the module documentation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reactor {
    /// Water and lava (`LiquidBlock`).
    Liquid,
    /// Bubble columns.
    BubbleColumn,
    /// Sponges.
    Sponge,
    /// Wet sponges.
    WetSponge,
    /// Seagrass.
    Seagrass,
    /// Tall seagrass.
    TallSeagrass,
    /// Kelp (the head).
    Kelp,
    /// Kelp plants (the body).
    KelpPlant,
    /// Redstone wire.
    Wire,
    /// Redstone torches and wall torches.
    RedstoneTorch,
    /// Repeaters.
    Repeater,
    /// Comparators.
    Comparator,
    /// Observers.
    Observer,
    /// Levers.
    Lever,
    /// Buttons.
    Button,
    /// The redstone block (`PoweredBlock`).
    RedstoneBlock,
    /// Redstone lamps.
    Lamp,
    /// Copper bulbs, all eight.
    CopperBulb,
    /// Note blocks.
    NoteBlock,
    /// Bells (rung by power).
    Bell,
    /// Doors (opened by power).
    Door,
    /// Trapdoors (opened by power).
    Trapdoor,
    /// Fence gates (opened by power).
    FenceGate,
    /// Trapped chests (a signal source, and an opener container).
    TrappedChest,
    /// Chests of every kind, barrels and ender chests: opener rechecks and lid events.
    OpenerContainer,
    /// Hoppers (`enabled`).
    Hopper,
    /// Redstone ore and deepslate redstone ore.
    RedstoneOre,
    /// Dispensers.
    Dispenser,
    /// Droppers.
    Dropper,
    /// The crafter.
    Crafter,
    /// Pistons and sticky pistons.
    PistonBase {
        /// A sticky piston.
        sticky: bool,
    },
    /// Piston heads.
    PistonHead,
    /// The moving piston block.
    MovingPiston,
    /// Leaves (the `distance` tick; decay by random tick, M9b).
    Leaves,
    /// Sugar cane, cactus and cactus flowers (the survival tick; growth, M9b).
    Stalk,
    /// Chorus plants and flowers (the survival tick; the flower's growth, M9b).
    Chorus,
    /// Farmland and dirt paths (the tick back to dirt; farmland's moisture, M9b).
    Tilled,
    /// Scaffolding (the distance tick).
    Scaffolding,
    /// Falling blocks, by kind (M10 design D17; their fall tick stays in
    /// [`crate::blocks::families::ticked::falling`]).
    Falling(FallingKind),
    /// A block whose only M9 reaction is its analog output (comparator input).
    Analog(AnalogKind),
    // M9b (design D39).
    /// Wheat, carrots, potatoes, beetroots, torchflower and pitcher crops.
    Crop,
    /// Pumpkin and melon stems.
    Stem,
    /// Attached pumpkin and melon stems.
    AttachedStem,
    /// Nether wart.
    NetherWart,
    /// Sweet berry bushes.
    SweetBerry,
    /// Cocoa.
    Cocoa,
    /// Bamboo (the stalk).
    Bamboo,
    /// The bamboo sapling.
    BambooSapling,
    /// The head of a growing plant (twisting, weeping and cave vines; kelp is [`Reactor::Kelp`]).
    GrowingHead(GrowingKind),
    /// The body of a growing plant (kelp plants are [`Reactor::KelpPlant`]).
    GrowingBody(GrowingKind),
    /// Vines.
    Vine,
    /// Brown and red mushrooms.
    Mushroom,
    /// Saplings.
    Sapling,
    /// Mangrove propagules.
    Propagule,
    /// Open and closed eyeblossoms.
    Eyeblossom,
    /// Potted open and closed eyeblossoms.
    PottedEyeblossom,
    /// Turtle eggs.
    TurtleEgg,
    /// Sniffer eggs.
    SnifferEgg,
    /// Frogspawn.
    Frogspawn,
    /// Dried ghasts.
    DriedGhast,
    /// Grass blocks and mycelium (spread and decay).
    SpreadingSnowy,
    /// Crimson and warped nylium.
    Nylium,
    /// Ice.
    Ice,
    /// Snow layers.
    SnowLayer,
    /// Frosted ice.
    FrostedIce,
    /// Brittle ice (26.4).
    BrittleIce,
    /// Fire.
    Fire,
    /// Soul fire.
    SoulFire,
    /// The nether portal block.
    NetherPortal,
    /// Living corals (the dead variants do not react).
    Coral(CoralKind),
    /// Budding amethyst.
    BuddingAmethyst,
    /// Weathering copper blocks without another reaction (full blocks, stairs, slabs, grates,
    /// chains, bars, lanterns, lightning rods). Weathering bulbs, doors, trapdoors, chests and
    /// golem statues keep their own reactor and weather too.
    Weathering,
    /// Pointed dripstone and sulfur spikes.
    Speleothem,
    /// Cauldrons.
    Cauldron(CauldronKind),
    /// The composter.
    Composter,
    /// Furnaces, smokers and blast furnaces.
    Furnace,
    /// Brewing stands.
    BrewingStand,
    /// Campfires and soul campfires.
    Campfire,
    /// The daylight detector.
    DaylightDetector,
    /// Rails (detector rails stay inert until M10).
    Rail(RailKind),
    /// Jukeboxes.
    Jukebox,
    /// Lecterns.
    Lectern,
    /// Shelves.
    Shelf,
    /// The end gateway.
    EndGateway,
    // M10 (design D46).
    /// Pressure plates, by kind (D39).
    PressurePlate(PlateKind),
    /// Tripwire strings (D39).
    Tripwire,
    /// TNT (D18).
    Tnt,
    /// Cakes and candle cakes (D30; their analog output is unchanged).
    Cake,
    /// Respawn anchors (D32; their analog output is unchanged).
    RespawnAnchor,
    /// Big dripleaf (D39; the stem has no reaction).
    BigDripleaf,
    /// No reaction.
    None,
}

/// Which falling block a [`Reactor::Falling`] is (M10 design D17).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FallingKind {
    /// Sand, red sand, gravel and the other colored falling blocks.
    Plain,
    /// Suspicious sand and gravel (`BrushableBlock`).
    Brushable,
    /// The dragon egg (delay 5, teleports).
    DragonEgg,
    /// Concrete powder (hardens in water).
    ConcretePowder,
    /// Anvils (damage and chipping).
    Anvil,
}

/// Which pressure plate a [`Reactor::PressurePlate`] is (M10 design D39).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlateKind {
    /// Wooden plates: every entity not ignoring block triggers.
    Everything,
    /// Stone and polished blackstone plates: living entities.
    Mobs,
    /// The light weighted plate (gold, max 15).
    Light,
    /// The heavy weighted plate (iron, max 150).
    Heavy,
}

/// Which growing plant a [`Reactor::GrowingHead`] or [`Reactor::GrowingBody`] is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GrowingKind {
    /// Kelp (its head's random tick is routed with this kind).
    Kelp,
    /// Twisting vines.
    TwistingVines,
    /// Weeping vines.
    WeepingVines,
    /// Cave vines.
    CaveVines,
}

/// Which living coral a [`Reactor::Coral`] is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CoralKind {
    /// Coral blocks.
    Block,
    /// Coral plants.
    Plant,
    /// Standing coral fans.
    Fan,
    /// Coral wall fans.
    WallFan,
}

/// Which cauldron a [`Reactor::Cauldron`] is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CauldronKind {
    /// The empty cauldron.
    Empty,
    /// The water cauldron.
    Water,
    /// The lava cauldron.
    Lava,
    /// The powder snow cauldron.
    PowderSnow,
}

/// Which rail a [`Reactor::Rail`] is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RailKind {
    /// The plain rail (curves, the T switch).
    Plain,
    /// The powered rail.
    Powered,
    /// The activator rail.
    Activator,
    /// The detector rail: its family stays deferred (M10); only its removal updates
    /// (`BaseRailBlock.affectNeighborsAfterRemoval`) are routed to [`crate::rail`].
    Detector,
}

/// Which analog output a [`Reactor::Analog`] block has (RS §1.5). The M9b blocks with an analog
/// output (furnaces, brewing stands, cauldrons, the composter, lecterns, jukeboxes) have their
/// own reactor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AnalogKind {
    /// Shulker boxes (a container in the live store).
    ShulkerBox,
    /// Cakes.
    Cake,
    /// Candle cakes.
    CandleCake,
    /// End portal frames.
    EndPortalFrame,
    /// Respawn anchors.
    RespawnAnchor,
    /// Beehives and bee nests.
    Beehive,
    /// Chiseled bookshelves.
    ChiseledBookshelf,
    /// Copper golem statues.
    CopperGolemStatue,
    /// The creaking heart.
    CreakingHeart,
    /// Command blocks.
    CommandBlock,
    /// Sculk sensors, calibrated included.
    SculkSensor,
    /// Decorated pots.
    DecoratedPot,
}

/// The reactor of a probe class (`name` is the block's identifier).
#[allow(clippy::too_many_lines)]
fn reactor_of_class(class: &str, name: &str) -> Reactor {
    use AnalogKind as A;
    use Reactor as R;
    match class {
        "LiquidBlock" => R::Liquid,
        "BubbleColumnBlock" => R::BubbleColumn,
        "SpongeBlock" => R::Sponge,
        "WetSpongeBlock" => R::WetSponge,
        "SeagrassBlock" => R::Seagrass,
        "TallSeagrassBlock" => R::TallSeagrass,
        "KelpBlock" => R::Kelp,
        "KelpPlantBlock" => R::KelpPlant,
        "RedstoneWireBlock" => R::Wire,
        "RedstoneTorchBlock" | "RedstoneWallTorchBlock" => R::RedstoneTorch,
        "RepeaterBlock" => R::Repeater,
        "ComparatorBlock" => R::Comparator,
        "ObserverBlock" => R::Observer,
        "LeverBlock" => R::Lever,
        "ButtonBlock" => R::Button,
        "PoweredBlock" => R::RedstoneBlock,
        "RedstoneLampBlock" => R::Lamp,
        "CopperBulbBlock" | "WeatheringCopperBulbBlock" => R::CopperBulb,
        "NoteBlock" => R::NoteBlock,
        "BellBlock" => R::Bell,
        "DoorBlock" | "WeatheringCopperDoorBlock" => R::Door,
        "TrapDoorBlock" | "WeatheringCopperTrapDoorBlock" => R::Trapdoor,
        "FenceGateBlock" => R::FenceGate,
        "TrappedChestBlock" => R::TrappedChest,
        "ChestBlock"
        | "CopperChestBlock"
        | "WeatheringCopperChestBlock"
        | "BarrelBlock"
        | "EnderChestBlock" => R::OpenerContainer,
        "HopperBlock" => R::Hopper,
        "RedStoneOreBlock" => R::RedstoneOre,
        "DispenserBlock" => R::Dispenser,
        "DropperBlock" => R::Dropper,
        "CrafterBlock" => R::Crafter,
        "PistonBaseBlock" => R::PistonBase {
            sticky: name == "minecraft:sticky_piston",
        },
        "PistonHeadBlock" => R::PistonHead,
        "MovingPistonBlock" => R::MovingPiston,
        "LeavesBlock"
        | "TintedParticleLeavesBlock"
        | "UntintedParticleLeavesBlock"
        | "MangroveLeavesBlock" => R::Leaves,
        "SugarCaneBlock" | "CactusBlock" | "CactusFlowerBlock" => R::Stalk,
        "ChorusPlantBlock" | "ChorusFlowerBlock" => R::Chorus,
        "FarmlandBlock" | "PathBlock" => R::Tilled,
        "ScaffoldingBlock" => R::Scaffolding,
        "SandBlock" | "ColoredFallingBlock" => R::Falling(FallingKind::Plain),
        "BrushableBlock" => R::Falling(FallingKind::Brushable),
        "DragonEggBlock" => R::Falling(FallingKind::DragonEgg),
        "ConcretePowderBlock" => R::Falling(FallingKind::ConcretePowder),
        "AnvilBlock" => R::Falling(FallingKind::Anvil),
        "ShulkerBoxBlock" => R::Analog(A::ShulkerBox),
        "CakeBlock" | "CandleCakeBlock" => R::Cake,
        "EndPortalFrameBlock" => R::Analog(A::EndPortalFrame),
        "RespawnAnchorBlock" => R::RespawnAnchor,
        "BeehiveBlock" => R::Analog(A::Beehive),
        "ChiseledBookShelfBlock" => R::Analog(A::ChiseledBookshelf),
        "CopperGolemStatueBlock" | "WeatheringCopperGolemStatueBlock" => {
            R::Analog(A::CopperGolemStatue)
        }
        "CreakingHeartBlock" => R::Analog(A::CreakingHeart),
        "CommandBlock" => R::Analog(A::CommandBlock),
        "SculkSensorBlock" | "CalibratedSculkSensorBlock" => R::Analog(A::SculkSensor),
        "DecoratedPotBlock" => R::Analog(A::DecoratedPot),
        _ => m9b_reactor_of_class(class, name),
    }
}

/// The M9b reactors (design D39).
fn m9b_reactor_of_class(class: &str, name: &str) -> Reactor {
    use GrowingKind as G;
    use Reactor as R;
    match class {
        "CropBlock"
        | "CarrotBlock"
        | "PotatoBlock"
        | "BeetrootBlock"
        | "TorchflowerCropBlock"
        | "PitcherCropBlock" => R::Crop,
        "StemBlock" => R::Stem,
        "AttachedStemBlock" => R::AttachedStem,
        "NetherWartBlock" => R::NetherWart,
        "SweetBerryBushBlock" => R::SweetBerry,
        "CocoaBlock" => R::Cocoa,
        "BambooStalkBlock" => R::Bamboo,
        "BambooSaplingBlock" => R::BambooSapling,
        "TwistingVinesBlock" => R::GrowingHead(G::TwistingVines),
        "WeepingVinesBlock" => R::GrowingHead(G::WeepingVines),
        "CaveVinesBlock" => R::GrowingHead(G::CaveVines),
        "TwistingVinesPlantBlock" => R::GrowingBody(G::TwistingVines),
        "WeepingVinesPlantBlock" => R::GrowingBody(G::WeepingVines),
        "CaveVinesPlantBlock" => R::GrowingBody(G::CaveVines),
        "VineBlock" => R::Vine,
        "MushroomBlock" => R::Mushroom,
        "SaplingBlock" => R::Sapling,
        "MangrovePropaguleBlock" => R::Propagule,
        "EyeblossomBlock" => R::Eyeblossom,
        "FlowerPotBlock"
            if matches!(
                name,
                "minecraft:potted_open_eyeblossom" | "minecraft:potted_closed_eyeblossom"
            ) =>
        {
            R::PottedEyeblossom
        }
        "TurtleEggBlock" => R::TurtleEgg,
        "SnifferEggBlock" => R::SnifferEgg,
        "FrogspawnBlock" => R::Frogspawn,
        "DriedGhastBlock" => R::DriedGhast,
        "GrassBlock" | "MyceliumBlock" => R::SpreadingSnowy,
        "NyliumBlock" => R::Nylium,
        "IceBlock" => R::Ice,
        "SnowLayerBlock" => R::SnowLayer,
        "FrostedIceBlock" => R::FrostedIce,
        "BrittleIceBlock" => R::BrittleIce,
        "FireBlock" => R::Fire,
        "SoulFireBlock" => R::SoulFire,
        "NetherPortalBlock" => R::NetherPortal,
        "CoralBlock" => R::Coral(CoralKind::Block),
        "CoralPlantBlock" => R::Coral(CoralKind::Plant),
        "CoralFanBlock" => R::Coral(CoralKind::Fan),
        "CoralWallFanBlock" => R::Coral(CoralKind::WallFan),
        "BuddingAmethystBlock" => R::BuddingAmethyst,
        "WeatheringCopperFullBlock"
        | "WeatheringCopperStairBlock"
        | "WeatheringCopperSlabBlock"
        | "WeatheringCopperGrateBlock"
        | "WeatheringCopperChainBlock"
        | "WeatheringCopperBarsBlock"
        | "WeatheringLanternBlock"
        | "WeatheringLightningRodBlock" => R::Weathering,
        "PointedDripstoneBlock" | "SulfurSpikeBlock" | "IcicleBlock" => R::Speleothem,
        "CauldronBlock" => R::Cauldron(CauldronKind::Empty),
        "LayeredCauldronBlock" if name == "minecraft:powder_snow_cauldron" => {
            R::Cauldron(CauldronKind::PowderSnow)
        }
        "LayeredCauldronBlock" => R::Cauldron(CauldronKind::Water),
        "LavaCauldronBlock" => R::Cauldron(CauldronKind::Lava),
        "ComposterBlock" => R::Composter,
        "FurnaceBlock" | "SmokerBlock" | "BlastFurnaceBlock" => R::Furnace,
        "BrewingStandBlock" => R::BrewingStand,
        "CampfireBlock" => R::Campfire,
        "DaylightDetectorBlock" => R::DaylightDetector,
        "RailBlock" => R::Rail(RailKind::Plain),
        "PoweredRailBlock" if name == "minecraft:activator_rail" => R::Rail(RailKind::Activator),
        "PoweredRailBlock" => R::Rail(RailKind::Powered),
        "DetectorRailBlock" => R::Rail(RailKind::Detector),
        "JukeboxBlock" => R::Jukebox,
        "LecternBlock" => R::Lectern,
        "ShelfBlock" => R::Shelf,
        "EndGatewayBlock" => R::EndGateway,
        _ => m10_reactor_of_class(class, name),
    }
}

/// The M10 reactors (design D46).
fn m10_reactor_of_class(class: &str, name: &str) -> Reactor {
    use Reactor as R;
    match class {
        "PressurePlateBlock"
            if matches!(
                name,
                "minecraft:stone_pressure_plate" | "minecraft:polished_blackstone_pressure_plate"
            ) =>
        {
            R::PressurePlate(PlateKind::Mobs)
        }
        "PressurePlateBlock" => R::PressurePlate(PlateKind::Everything),
        "WeightedPressurePlateBlock" if name == "minecraft:light_weighted_pressure_plate" => {
            R::PressurePlate(PlateKind::Light)
        }
        "WeightedPressurePlateBlock" => R::PressurePlate(PlateKind::Heavy),
        "TripWireBlock" => R::Tripwire,
        "TntBlock" => R::Tnt,
        "BigDripleafBlock" | "BigDripleafStemBlock" => R::BigDripleaf,
        _ => R::None,
    }
}

/// The reactor of every block, by block registry id.
fn table() -> &'static [Reactor] {
    static TABLE: OnceLock<Vec<Reactor>> = OnceLock::new();
    TABLE.get_or_init(|| {
        BLOCKS
            .iter()
            .enumerate()
            .map(|(index, block)| {
                plank_data::physics::block(index)
                    .map_or(Reactor::None, |p| reactor_of_class(p.class, block.name))
            })
            .collect()
    })
}

/// The reactor of the block of `state` ([`Reactor::None`] for unknown states).
pub fn reactor(state: u16) -> Reactor {
    block_index(state)
        .and_then(|index| table().get(index).copied())
        .unwrap_or(Reactor::None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use plank_data::blocks::default_state;

    fn of(name: &str) -> Reactor {
        reactor(default_state(&format!("minecraft:{name}")).unwrap())
    }

    #[test]
    fn m9_blocks_have_their_reactor() {
        use AnalogKind as A;
        use Reactor as R;
        for (name, expected) in [
            ("water", R::Liquid),
            ("lava", R::Liquid),
            ("bubble_column", R::BubbleColumn),
            ("sponge", R::Sponge),
            ("wet_sponge", R::WetSponge),
            ("seagrass", R::Seagrass),
            ("tall_seagrass", R::TallSeagrass),
            ("kelp", R::Kelp),
            ("kelp_plant", R::KelpPlant),
            ("redstone_wire", R::Wire),
            ("redstone_torch", R::RedstoneTorch),
            ("redstone_wall_torch", R::RedstoneTorch),
            ("repeater", R::Repeater),
            ("comparator", R::Comparator),
            ("observer", R::Observer),
            ("lever", R::Lever),
            ("stone_button", R::Button),
            ("redstone_block", R::RedstoneBlock),
            ("redstone_lamp", R::Lamp),
            ("copper_bulb", R::CopperBulb),
            ("waxed_oxidized_copper_bulb", R::CopperBulb),
            ("note_block", R::NoteBlock),
            ("bell", R::Bell),
            ("iron_door", R::Door),
            ("oak_trapdoor", R::Trapdoor),
            ("oak_fence_gate", R::FenceGate),
            ("trapped_chest", R::TrappedChest),
            ("chest", R::OpenerContainer),
            ("barrel", R::OpenerContainer),
            ("ender_chest", R::OpenerContainer),
            ("copper_chest", R::OpenerContainer),
            ("hopper", R::Hopper),
            ("redstone_ore", R::RedstoneOre),
            ("deepslate_redstone_ore", R::RedstoneOre),
            ("dispenser", R::Dispenser),
            ("dropper", R::Dropper),
            ("crafter", R::Crafter),
            ("piston", R::PistonBase { sticky: false }),
            ("sticky_piston", R::PistonBase { sticky: true }),
            ("piston_head", R::PistonHead),
            ("moving_piston", R::MovingPiston),
            ("oak_leaves", R::Leaves),
            ("sugar_cane", R::Stalk),
            ("cactus", R::Stalk),
            ("chorus_flower", R::Chorus),
            ("farmland", R::Tilled),
            ("dirt_path", R::Tilled),
            ("scaffolding", R::Scaffolding),
            ("sand", R::Falling(FallingKind::Plain)),
            ("anvil", R::Falling(FallingKind::Anvil)),
            (
                "white_concrete_powder",
                R::Falling(FallingKind::ConcretePowder),
            ),
            ("shulker_box", R::Analog(A::ShulkerBox)),
            ("cake", R::Cake),
            ("stone", R::None),
            ("air", R::None),
        ] {
            assert_eq!(of(name), expected, "{name}");
        }
    }

    #[test]
    fn m9b_blocks_have_their_reactor() {
        use Reactor as R;
        for (name, expected) in [
            ("wheat", R::Crop),
            ("pitcher_crop", R::Crop),
            ("melon_stem", R::Stem),
            ("attached_pumpkin_stem", R::AttachedStem),
            ("nether_wart", R::NetherWart),
            ("sweet_berry_bush", R::SweetBerry),
            ("cocoa", R::Cocoa),
            ("bamboo", R::Bamboo),
            ("bamboo_sapling", R::BambooSapling),
            ("cave_vines", R::GrowingHead(GrowingKind::CaveVines)),
            (
                "weeping_vines_plant",
                R::GrowingBody(GrowingKind::WeepingVines),
            ),
            ("vine", R::Vine),
            ("red_mushroom", R::Mushroom),
            ("oak_sapling", R::Sapling),
            ("mangrove_propagule", R::Propagule),
            ("open_eyeblossom", R::Eyeblossom),
            ("potted_closed_eyeblossom", R::PottedEyeblossom),
            ("potted_poppy", R::None),
            ("turtle_egg", R::TurtleEgg),
            ("sniffer_egg", R::SnifferEgg),
            ("frogspawn", R::Frogspawn),
            ("dried_ghast", R::DriedGhast),
            ("grass_block", R::SpreadingSnowy),
            ("mycelium", R::SpreadingSnowy),
            ("warped_nylium", R::Nylium),
            ("ice", R::Ice),
            ("snow", R::SnowLayer),
            ("frosted_ice", R::FrostedIce),
            ("brittle_ice", R::BrittleIce),
            ("fire", R::Fire),
            ("soul_fire", R::SoulFire),
            ("nether_portal", R::NetherPortal),
            ("tube_coral_block", R::Coral(CoralKind::Block)),
            ("brain_coral", R::Coral(CoralKind::Plant)),
            ("fire_coral_fan", R::Coral(CoralKind::Fan)),
            ("horn_coral_wall_fan", R::Coral(CoralKind::WallFan)),
            ("dead_tube_coral_block", R::None),
            ("budding_amethyst", R::BuddingAmethyst),
            ("copper_block", R::Weathering),
            ("exposed_cut_copper_stairs", R::Weathering),
            ("copper_lantern", R::Weathering),
            ("waxed_copper_block", R::None),
            ("pointed_dripstone", R::Speleothem),
            ("sulfur_spike", R::Speleothem),
            ("icicle", R::Speleothem),
            ("cauldron", R::Cauldron(CauldronKind::Empty)),
            ("water_cauldron", R::Cauldron(CauldronKind::Water)),
            ("lava_cauldron", R::Cauldron(CauldronKind::Lava)),
            (
                "powder_snow_cauldron",
                R::Cauldron(CauldronKind::PowderSnow),
            ),
            ("composter", R::Composter),
            ("furnace", R::Furnace),
            ("smoker", R::Furnace),
            ("blast_furnace", R::Furnace),
            ("brewing_stand", R::BrewingStand),
            ("soul_campfire", R::Campfire),
            ("daylight_detector", R::DaylightDetector),
            ("rail", R::Rail(RailKind::Plain)),
            ("powered_rail", R::Rail(RailKind::Powered)),
            ("activator_rail", R::Rail(RailKind::Activator)),
            ("detector_rail", R::Rail(RailKind::Detector)),
            ("jukebox", R::Jukebox),
            ("lectern", R::Lectern),
            ("oak_shelf", R::Shelf),
            ("end_gateway", R::EndGateway),
        ] {
            assert_eq!(of(name), expected, "{name}");
        }
    }

    #[test]
    fn m10_blocks_have_their_reactor() {
        use Reactor as R;
        for (name, expected) in [
            (
                "oak_pressure_plate",
                R::PressurePlate(PlateKind::Everything),
            ),
            ("stone_pressure_plate", R::PressurePlate(PlateKind::Mobs)),
            (
                "polished_blackstone_pressure_plate",
                R::PressurePlate(PlateKind::Mobs),
            ),
            (
                "light_weighted_pressure_plate",
                R::PressurePlate(PlateKind::Light),
            ),
            (
                "heavy_weighted_pressure_plate",
                R::PressurePlate(PlateKind::Heavy),
            ),
            ("tripwire", R::Tripwire),
            ("tnt", R::Tnt),
            ("cake", R::Cake),
            ("white_candle_cake", R::Cake),
            ("respawn_anchor", R::RespawnAnchor),
            ("big_dripleaf", R::BigDripleaf),
            ("big_dripleaf_stem", R::BigDripleaf),
            ("gravel", R::Falling(FallingKind::Plain)),
            ("suspicious_sand", R::Falling(FallingKind::Brushable)),
            ("dragon_egg", R::Falling(FallingKind::DragonEgg)),
        ] {
            assert_eq!(of(name), expected, "{name}");
        }
    }
}
