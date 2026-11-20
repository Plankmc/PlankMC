//! The M9 reaction table (M9 design D36): which block reacts to ticks, neighbour changes,
//! block events and redstone, by block.
//!
//! [`Reactor`] is orthogonal to the placement [`Family`](super::families::Family): a family
//! decides how a block is placed and how its shape follows its neighbours, a reactor what it
//! does when the world ticks or changes around it. The table is built once from the probe
//! class (and, where one class covers different blocks, the name), like the family table.
//! [`FamiliesBehaviour`](super::families::FamiliesBehaviour) implements every
//! [`BlockBehaviour`](super::BlockBehaviour) hook as a `match` on [`reactor`] that calls the
//! owning module (fluids, redstone, pistons, the ticked families, containers).
//!
//! The table is complete for M9; the per-block bodies arrive with their packages.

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
    /// Leaves (the `distance` tick).
    Leaves,
    /// Sugar cane, cactus and cactus flowers (the survival tick).
    Stalk,
    /// Chorus plants and flowers (the survival tick).
    Chorus,
    /// Farmland and dirt paths (the tick back to dirt).
    Tilled,
    /// Scaffolding (the distance tick).
    Scaffolding,
    /// Falling blocks (their tick does nothing until M10).
    Falling,
    /// A block whose only M9 reaction is its analog output (comparator input).
    Analog(AnalogKind),
    /// No M9 reaction.
    None,
}

/// Which analog output a [`Reactor::Analog`] block has (RS §1.5).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AnalogKind {
    /// Shulker boxes (a container in the live store).
    ShulkerBox,
    /// Furnaces, smokers, blast furnaces and brewing stands: containers outside the live store
    /// until M9b (read from their NBT).
    NbtContainer,
    /// Empty, water, lava and powder snow cauldrons.
    Cauldron,
    /// The composter.
    Composter,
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
    /// Lecterns.
    Lectern,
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
    /// Jukeboxes (0 until M9b plays discs).
    Jukebox,
}

/// The reactor of a probe class (`name` is the block's identifier).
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
        "SandBlock"
        | "ColoredFallingBlock"
        | "BrushableBlock"
        | "DragonEggBlock"
        | "ConcretePowderBlock"
        | "AnvilBlock" => R::Falling,
        "ShulkerBoxBlock" => R::Analog(A::ShulkerBox),
        "FurnaceBlock" | "SmokerBlock" | "BlastFurnaceBlock" | "BrewingStandBlock" => {
            R::Analog(A::NbtContainer)
        }
        "CauldronBlock" | "LayeredCauldronBlock" | "LavaCauldronBlock" => R::Analog(A::Cauldron),
        "ComposterBlock" => R::Analog(A::Composter),
        "CakeBlock" => R::Analog(A::Cake),
        "CandleCakeBlock" => R::Analog(A::CandleCake),
        "EndPortalFrameBlock" => R::Analog(A::EndPortalFrame),
        "RespawnAnchorBlock" => R::Analog(A::RespawnAnchor),
        "BeehiveBlock" => R::Analog(A::Beehive),
        "ChiseledBookShelfBlock" => R::Analog(A::ChiseledBookshelf),
        "LecternBlock" => R::Analog(A::Lectern),
        "CopperGolemStatueBlock" | "WeatheringCopperGolemStatueBlock" => {
            R::Analog(A::CopperGolemStatue)
        }
        "CreakingHeartBlock" => R::Analog(A::CreakingHeart),
        "CommandBlock" => R::Analog(A::CommandBlock),
        "SculkSensorBlock" | "CalibratedSculkSensorBlock" => R::Analog(A::SculkSensor),
        "DecoratedPotBlock" => R::Analog(A::DecoratedPot),
        "JukeboxBlock" => R::Analog(A::Jukebox),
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
            ("sand", R::Falling),
            ("anvil", R::Falling),
            ("white_concrete_powder", R::Falling),
            ("shulker_box", R::Analog(A::ShulkerBox)),
            ("furnace", R::Analog(A::NbtContainer)),
            ("water_cauldron", R::Analog(A::Cauldron)),
            ("composter", R::Analog(A::Composter)),
            ("cake", R::Analog(A::Cake)),
            ("lectern", R::Analog(A::Lectern)),
            ("jukebox", R::Analog(A::Jukebox)),
            ("stone", R::None),
            ("air", R::None),
        ] {
            assert_eq!(of(name), expected, "{name}");
        }
    }
}
