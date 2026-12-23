//! Container blocks: block entity contents, opening and opener counting (D22, D23).
//!
//! The M7 storage containers are chests (plain, trapped and the eight copper chests, single or
//! double), barrels, ender chests, the 17 shulker boxes, dispensers, droppers and hoppers (the
//! last three as storage only); M9b adds furnaces, smokers, blast furnaces and brewing stands
//! with their menus (design D30). This module decides what using one does ([`use_block`]); the
//! viewers are counted by [`openers`] (rechecks are scheduled block ticks, M9 D17), and the
//! decoded contents ([`block_entity`]) live in the level's block-entity store
//! ([`crate::block_entity`], D15), written through to the chunk on every committed change.
//!
//! # The use entry point
//!
//! [`use_block`] is the container part of vanilla's `useWithoutItem` (and, for spectators, of
//! `ServerPlayerGameMode.useItemOn`'s `getMenuProvider` branch). The use dispatch (W4-L, the
//! app's `use_item_on`) calls it when the block's own use runs, i.e. after the held item did
//! not consume the click and unless the player is sneaking with something in either hand:
//!
//! ```text
//! plank_game::container::use_block(world: &dyn BlockWorld, pos: BlockPos, opener: &Opener)
//!     -> UseBlock
//! ```
//!
//! [`UseBlock::Pass`] means the block is not an M7 container (the dispatch goes on, D22);
//! every other answer is `InteractionResult.SUCCESS` (`CONSUME` for spectators). In the
//! application, the use dispatch's container hook asks it (through `game::containers`, which
//! knows the shulker lids) while the block rules run, and performs the answer (the opening,
//! or the locked or spectator message) once they have returned.
//!
//! # Rules
//!
//! * Chests open only when the block above is not a redstone conductor (the probe's flag, M9
//!   D33; a shulker box only with a closed lid; no cats in Plank); a double chest needs both
//!   halves free. The halves combine when the neighbour in the connected direction is the
//!   same block with the opposite `type` and the same `facing`, is loaded and has its block
//!   entity; otherwise the chest opens as a single one. The `right` half provides slots 0–26
//!   and its custom name wins ([`resolve_chest`]).
//! * Ender chests need the same free space above; each player sees their own items.
//! * Shulker boxes open when their lid has room ([`shulker_lid_free`]) or is not closed.
//! * A `lock` that the main-hand stack does not satisfy refuses with `container.isLocked`.
//! * A pending `LootTable` does not stop the opening: the application rolls it with the player
//!   just before the menu opens (`createMenu` unpacks it). Spectators get
//!   `container.spectatorCantOpen`, like vanilla.
//!   Furnaces and brewing stands have no loot table (they are not randomizable containers):
//!   only their lock is checked.

pub mod block_entity;
pub mod faces;
pub mod insert;
pub mod openers;

use std::sync::Arc;

use plank_data::shapes::Aabb;
use plank_items::ItemStack;
use plank_nbt::Compound;
use plank_types::{BlockPos, TextComponent, Vec3};
use plank_world::BlockEntity;

use crate::interaction::rules::within_block_interaction_range;
use crate::menu::{Menu, SharedData};
use crate::world::BlockWorld;

/// The extra distance a container stays usable at (`Container.stillValidBlockEntity`).
pub const STILL_VALID_BUFFER: f64 = 4.0;

/// A copper chest's weathering stage (it picks the open and close sounds).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Weather {
    /// Unaffected.
    Unaffected,
    /// Exposed.
    Exposed,
    /// Weathered.
    Weathered,
    /// Oxidized.
    Oxidized,
}

/// The storage containers of M7, and the M9b containers with menus.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ContainerKind {
    /// `minecraft:chest`.
    Chest,
    /// `minecraft:trapped_chest`.
    TrappedChest,
    /// A copper chest (waxed or not).
    CopperChest(Weather),
    /// `minecraft:barrel`.
    Barrel,
    /// `minecraft:ender_chest` (the items are the player's).
    EnderChest,
    /// A shulker box of any colour.
    ShulkerBox,
    /// `minecraft:dispenser`.
    Dispenser,
    /// `minecraft:dropper`.
    Dropper,
    /// `minecraft:hopper`.
    Hopper,
    /// `minecraft:furnace` (M9b D30).
    Furnace,
    /// `minecraft:smoker`.
    Smoker,
    /// `minecraft:blast_furnace`.
    BlastFurnace,
    /// `minecraft:brewing_stand`.
    BrewingStand,
}

/// The menu a container opens.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MenuKind {
    /// `generic_9x3`: a single chest, a barrel or an ender chest.
    Generic9x3,
    /// `generic_9x6`: a double chest.
    Generic9x6,
    /// `generic_3x3`: a dispenser or dropper.
    Generic3x3,
    /// `hopper`.
    Hopper,
    /// `shulker_box`.
    ShulkerBox,
    /// `furnace` (M9b D30).
    Furnace,
    /// `smoker`.
    Smoker,
    /// `blast_furnace`.
    BlastFurnace,
    /// `brewing_stand`.
    BrewingStand,
    /// `lectern` (M9b D35).
    Lectern,
    /// `jukebox` (26.4): a single chest above a jukebox, with its playlist position data slot.
    Jukebox,
}

impl MenuKind {
    /// Number of container slots.
    pub const fn container_slots(self) -> usize {
        match self {
            Self::Generic9x3 | Self::ShulkerBox | Self::Jukebox => 27,
            Self::Generic9x6 => 54,
            Self::Generic3x3 => 9,
            Self::Hopper | Self::BrewingStand => 5,
            Self::Furnace | Self::Smoker | Self::BlastFurnace => 3,
            Self::Lectern => 1,
        }
    }

    /// Whether the menu has data slots its block entity's live keys fill (furnaces, brewing
    /// stands: [`MenuKind::new_menu_with`]).
    pub const fn has_data(self) -> bool {
        matches!(
            self,
            Self::Furnace | Self::Smoker | Self::BlastFurnace | Self::BrewingStand | Self::Jukebox
        )
    }

    /// A new menu of this kind with window id `container_id` (data slots showing zeros).
    pub fn new_menu(self, container_id: i32) -> Menu {
        let data = match self {
            Self::BrewingStand => crate::menu::brewing::empty_data(),
            Self::Jukebox => crate::menu::jukebox::empty_data(),
            _ => crate::menu::furnace::empty_data(),
        };
        self.new_menu_with(container_id, data)
    }

    /// A new menu of this kind with window id `container_id`, its data slots (furnaces and
    /// brewing stands; ignored otherwise) showing `data`.
    pub fn new_menu_with(self, container_id: i32, data: Arc<SharedData>) -> Menu {
        use crate::menu::{brewing, furnace};
        match self {
            Self::Generic9x3 => crate::menu::chest::new_menu(container_id, 3),
            Self::Generic9x6 => crate::menu::chest::new_menu(container_id, 6),
            Self::Generic3x3 => crate::menu::generic_3x3::new_menu(container_id),
            Self::Hopper => crate::menu::hopper::new_menu(container_id),
            Self::ShulkerBox => crate::menu::shulker::new_menu(container_id),
            Self::Furnace => furnace::new_menu(container_id, "minecraft:furnace", data),
            Self::Smoker => furnace::new_menu(container_id, "minecraft:smoker", data),
            Self::BlastFurnace => furnace::new_menu(container_id, "minecraft:blast_furnace", data),
            Self::BrewingStand => brewing::new_menu(container_id, data),
            Self::Lectern => crate::menu::lectern::new_menu(container_id),
            Self::Jukebox => crate::menu::jukebox::new_menu(container_id, data),
        }
    }
}

impl ContainerKind {
    /// The container of a block state, if it is one of M7's.
    pub fn of_state(state: u16) -> Option<Self> {
        let name = plank_data::blocks::block_of_state(state)?.name;
        let name = name.strip_prefix("minecraft:")?;
        Some(match name {
            "chest" => Self::Chest,
            "trapped_chest" => Self::TrappedChest,
            "barrel" => Self::Barrel,
            "ender_chest" => Self::EnderChest,
            "dispenser" => Self::Dispenser,
            "dropper" => Self::Dropper,
            "hopper" => Self::Hopper,
            "furnace" => Self::Furnace,
            "smoker" => Self::Smoker,
            "blast_furnace" => Self::BlastFurnace,
            "brewing_stand" => Self::BrewingStand,
            _ if name.ends_with("shulker_box") => Self::ShulkerBox,
            _ if name.ends_with("copper_chest") => {
                let stage = name.strip_prefix("waxed_").unwrap_or(name);
                Self::CopperChest(match stage {
                    "exposed_copper_chest" => Weather::Exposed,
                    "weathered_copper_chest" => Weather::Weathered,
                    "oxidized_copper_chest" => Weather::Oxidized,
                    _ => Weather::Unaffected,
                })
            }
            _ => return None,
        })
    }

    /// Chests of any kind (they pair into double chests).
    pub const fn is_chest(self) -> bool {
        matches!(
            self,
            Self::Chest | Self::TrappedChest | Self::CopperChest(_)
        )
    }

    /// Whether the block entity holds the items (all but the ender chest).
    pub const fn has_items(self) -> bool {
        !matches!(self, Self::EnderChest)
    }

    /// Whether a pending `LootTable` keeps a spectator out (`RandomizableContainer`): every M7
    /// container but the ender chest; not furnaces and brewing stands.
    pub const fn randomizable(self) -> bool {
        !matches!(
            self,
            Self::EnderChest
                | Self::Furnace
                | Self::Smoker
                | Self::BlastFurnace
                | Self::BrewingStand
        )
    }

    /// Whether the viewers are counted with `ContainerOpenersCounter` (with rechecks).
    pub const fn counts_openers(self) -> bool {
        matches!(
            self,
            Self::Chest
                | Self::TrappedChest
                | Self::CopperChest(_)
                | Self::Barrel
                | Self::EnderChest
        )
    }

    /// Number of slots of the block entity.
    pub const fn size(self) -> usize {
        match self {
            Self::Dispenser | Self::Dropper => 9,
            Self::Hopper | Self::BrewingStand => 5,
            Self::Furnace | Self::Smoker | Self::BlastFurnace => 3,
            Self::EnderChest => 0,
            _ => 27,
        }
    }

    /// The `minecraft:block_entity_type` of the block.
    pub const fn block_entity_type(self) -> &'static str {
        match self {
            Self::Chest | Self::CopperChest(_) => "minecraft:chest",
            Self::TrappedChest => "minecraft:trapped_chest",
            Self::Barrel => "minecraft:barrel",
            Self::EnderChest => "minecraft:ender_chest",
            Self::ShulkerBox => "minecraft:shulker_box",
            Self::Dispenser => "minecraft:dispenser",
            Self::Dropper => "minecraft:dropper",
            Self::Hopper => "minecraft:hopper",
            Self::Furnace => "minecraft:furnace",
            Self::Smoker => "minecraft:smoker",
            Self::BlastFurnace => "minecraft:blast_furnace",
            Self::BrewingStand => "minecraft:brewing_stand",
        }
    }

    /// The translation key of the default title.
    pub const fn default_title(self) -> &'static str {
        match self {
            Self::Chest | Self::TrappedChest | Self::CopperChest(_) => "container.chest",
            Self::Barrel => "container.barrel",
            Self::EnderChest => "container.enderchest",
            Self::ShulkerBox => "container.shulkerBox",
            Self::Dispenser => "container.dispenser",
            Self::Dropper => "container.dropper",
            Self::Hopper => "container.hopper",
            Self::Furnace => "container.furnace",
            Self::Smoker => "container.smoker",
            Self::BlastFurnace => "container.blast_furnace",
            Self::BrewingStand => "container.brewing",
        }
    }

    /// The menu of a single container of this kind.
    pub const fn menu(self) -> MenuKind {
        match self {
            Self::ShulkerBox => MenuKind::ShulkerBox,
            Self::Dispenser | Self::Dropper => MenuKind::Generic3x3,
            Self::Hopper => MenuKind::Hopper,
            Self::Furnace => MenuKind::Furnace,
            Self::Smoker => MenuKind::Smoker,
            Self::BlastFurnace => MenuKind::BlastFurnace,
            Self::BrewingStand => MenuKind::BrewingStand,
            _ => MenuKind::Generic9x3,
        }
    }

    /// Whether an empty `Items` list is left out of the compound (shulker boxes).
    pub const fn omits_empty_items(self) -> bool {
        matches!(self, Self::ShulkerBox)
    }

    /// The open and close sounds, for the containers that play them.
    pub const fn sounds(self) -> Option<(&'static str, &'static str)> {
        Some(match self {
            Self::Chest | Self::TrappedChest => {
                ("minecraft:block.chest.open", "minecraft:block.chest.close")
            }
            Self::CopperChest(Weather::Weathered) => (
                "minecraft:block.copper_chest_weathered.open",
                "minecraft:block.copper_chest_weathered.close",
            ),
            Self::CopperChest(Weather::Oxidized) => (
                "minecraft:block.copper_chest_oxidized.open",
                "minecraft:block.copper_chest_oxidized.close",
            ),
            Self::CopperChest(_) => (
                "minecraft:block.copper_chest.open",
                "minecraft:block.copper_chest.close",
            ),
            Self::Barrel => (
                "minecraft:block.barrel.open",
                "minecraft:block.barrel.close",
            ),
            Self::EnderChest => (
                "minecraft:block.ender_chest.open",
                "minecraft:block.ender_chest.close",
            ),
            Self::ShulkerBox => (
                "minecraft:block.shulker_box.open",
                "minecraft:block.shulker_box.close",
            ),
            Self::Dispenser
            | Self::Dropper
            | Self::Hopper
            | Self::Furnace
            | Self::Smoker
            | Self::BlastFurnace
            | Self::BrewingStand => return None,
        })
    }

    /// Whether `entity` is this container's block entity.
    pub fn owns(self, entity: &BlockEntity) -> bool {
        plank_items::registry::entry_of("minecraft:block_entity_type", entity.kind)
            == Some(self.block_entity_type())
    }
}

/// What a menu shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Target {
    /// A block entity's items; a double chest has two (`first` is the `right` half).
    Block {
        /// The single container, or the first half.
        first: BlockPos,
        /// The second half of a double chest.
        second: Option<BlockPos>,
    },
    /// The player's ender chest items, opened at an ender chest block.
    EnderChest {
        /// The ender chest block.
        pos: BlockPos,
    },
    /// A container entity's items (M11d MH: a chest or hopper minecart, a chest boat): its
    /// entity id. No block is involved, so [`Target::positions`] is empty.
    Entity {
        /// The stored entity id.
        id: i32,
    },
}

impl Target {
    /// The blocks involved, first half first.
    pub fn positions(&self) -> impl Iterator<Item = BlockPos> + '_ {
        let (first, second) = match *self {
            Self::Block { first, second } => (Some(first), second),
            Self::EnderChest { pos } => (Some(pos), None),
            Self::Entity { .. } => (None, None),
        };
        first.into_iter().chain(second)
    }

    /// The container entity's id, for an entity target.
    pub const fn entity(&self) -> Option<i32> {
        match *self {
            Self::Entity { id } => Some(id),
            _ => None,
        }
    }

    /// Whether `pos` is one of the blocks.
    pub fn contains(&self, pos: BlockPos) -> bool {
        self.positions().any(|p| p == pos)
    }
}

/// A container to open.
#[derive(Debug, Clone, PartialEq)]
pub struct OpenRequest {
    /// The container kind (of the first half for a double chest).
    pub kind: ContainerKind,
    /// What the menu shows.
    pub target: Target,
    /// The menu.
    pub menu: MenuKind,
    /// The window title.
    pub title: TextComponent,
}

/// The facts about the player [`use_block`] needs.
#[derive(Clone, Copy)]
pub struct Opener<'a> {
    /// Spectator mode.
    pub spectator: bool,
    /// The main-hand stack (locks).
    pub main_hand: &'a ItemStack,
    /// Whether a shulker box's lid at the position is closed (`AnimationStatus.CLOSED`);
    /// the application tracks lids of open shulker boxes.
    pub shulker_closed: &'a dyn Fn(BlockPos) -> bool,
}

/// The result of using a container block.
#[derive(Debug, Clone, PartialEq)]
pub enum UseBlock {
    /// Not an M7 container: the dispatch goes on (`PASS`).
    Pass,
    /// Used without opening anything (`SUCCESS`): blocked chest, shulker lid without room,
    /// missing block entity.
    Consumed,
    /// Locked (`sendChestLockedNotifications`): `container.isLocked` with `title` in the
    /// action bar, `block.chest.locked` at `sound_pos` (volume 1, pitch 1). A window id is
    /// spent.
    Locked {
        /// The container's display name.
        title: TextComponent,
        /// Where the locked sound plays.
        sound_pos: [f64; 3],
    },
    /// A spectator cannot open it (a pending loot table): `container.spectatorCantOpen` in
    /// red in the action bar. A window id is spent.
    SpectatorCantOpen,
    /// Open this menu.
    Open(OpenRequest),
}

/// The step of a direction name (`north`, `up`, ...).
pub fn facing_step(direction: &str) -> (i32, i32, i32) {
    match direction {
        "north" => (0, 0, -1),
        "south" => (0, 0, 1),
        "west" => (-1, 0, 0),
        "east" => (1, 0, 0),
        "up" => (0, 1, 0),
        "down" => (0, -1, 0),
        _ => (0, 0, 0),
    }
}

const fn clockwise(direction: &str) -> Option<&'static str> {
    Some(match direction.as_bytes() {
        b"north" => "east",
        b"east" => "south",
        b"south" => "west",
        b"west" => "north",
        _ => return None,
    })
}

const fn counter_clockwise(direction: &str) -> Option<&'static str> {
    Some(match direction.as_bytes() {
        b"north" => "west",
        b"west" => "south",
        b"south" => "east",
        b"east" => "north",
        _ => return None,
    })
}

/// `ChestBlock.getConnectedDirection`: where the other half of a chest is (the clockwise side
/// of `facing` for a `left` half, the counter-clockwise side otherwise).
pub fn connected_direction(state: u16) -> Option<&'static str> {
    let facing = plank_data::blocks::property_of(state, "facing")?;
    if plank_data::blocks::property_of(state, "type") == Some("left") {
        clockwise(facing)
    } else {
        counter_clockwise(facing)
    }
}

fn offset(pos: BlockPos, (dx, dy, dz): (i32, i32, i32)) -> BlockPos {
    BlockPos::new(pos.x + dx, pos.y + dy, pos.z + dz)
}

/// `ChestBlock.getConnectedBlockPos`: where the other half of the chest `state` at `pos`
/// is; `None` for a single chest and for any other block.
pub fn other_chest_half(pos: BlockPos, state: u16) -> Option<BlockPos> {
    ContainerKind::of_state(state).filter(|kind| kind.is_chest())?;
    if plank_data::blocks::property_of(state, "type").unwrap_or("single") == "single" {
        return None;
    }
    connected_direction(state).map(|direction| offset(pos, facing_step(direction)))
}

/// `ChestBlock.isChestBlockedAt`: [`is_chest_blocked_by_block`] or a sitting cat on top
/// ([`is_cat_sitting_on_chest`]).
pub fn is_chest_blocked(world: &dyn BlockWorld, pos: BlockPos) -> bool {
    is_chest_blocked_by_block(world, pos) || is_cat_sitting_on_chest(world, pos)
}

/// `ChestBlock.isBlockedChestByBlock`: a redstone conductor above, asked through the
/// behaviour's [`is_conductor`](crate::blocks::BlockBehaviour::is_conductor) hook (the probe's
/// flag, M9 D33; a shulker box only with a closed lid). An unloaded block above reads as air.
pub fn is_chest_blocked_by_block(world: &dyn BlockWorld, pos: BlockPos) -> bool {
    let above = offset(pos, (0, 1, 0));
    world.is_loaded(above)
        && world
            .behaviour()
            .is_conductor(world, world.state(above), above)
}

/// `ChestBlock.isCatSittingOnChest`: a cat whose box meets the block above `pos` is in its
/// sitting pose.
pub fn is_cat_sitting_on_chest(world: &dyn BlockWorld, pos: BlockPos) -> bool {
    let (x, y, z) = (f64::from(pos.x), f64::from(pos.y), f64::from(pos.z));
    let above: Aabb = [x, y + 1.0, z, x + 1.0, y + 2.0, z + 1.0];
    !world
        .context_ref()
        .entities
        .entities_in(&above, |entity| {
            matches!(
                &entity.kind,
                crate::entity::EntityKind::Mob(mob)
                    if matches!(
                        &mob.species,
                        crate::entity::mob::species::Species::Cat(cat) if cat.in_sitting_pose
                    )
            )
        })
        .is_empty()
}

/// `ShulkerBoxBlock.canOpen` when the lid is closed: the half block the lid sweeps while
/// opening (`Shulker.getProgressDeltaAabb(1, facing, 0, 0.5)`, deflated by 1e-6) must not
/// collide with the neighbour's collision shape.
pub fn shulker_lid_free(world: &dyn BlockWorld, pos: BlockPos, state: u16) -> bool {
    let facing = plank_data::blocks::property_of(state, "facing").unwrap_or("up");
    let step = facing_step(facing);
    let axis = |s: i32| match s {
        1 => (1.0, 1.5),
        -1 => (-0.5, 0.0),
        _ => (0.0, 1.0),
    };
    let (x, y, z) = (axis(step.0), axis(step.1), axis(step.2));
    let eps = 1.0e-6;
    let lid: Aabb = [
        x.0 + eps,
        y.0 + eps,
        z.0 + eps,
        x.1 - eps,
        y.1 - eps,
        z.1 - eps,
    ];
    let neighbour = offset(pos, step);
    if !world.is_loaded(neighbour) {
        return true;
    }
    let Some(physics) = plank_data::physics::state(world.state(neighbour)) else {
        return true;
    };
    let shift = [f64::from(step.0), f64::from(step.1), f64::from(step.2)];
    !physics.collision_shape().iter().any(|b| {
        (0..3).all(|axis| {
            let min = b[axis] + shift[axis];
            let max = b[axis + 3] + shift[axis];
            min < lid[axis + 3] && lid[axis] < max
        })
    })
}

/// A chest resolved with its neighbour (`ChestBlock.combine`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChestCombine {
    /// No menu: missing block entity or blocked.
    None,
    /// A single chest.
    Single(BlockPos),
    /// A double chest: `first` is the `right` half.
    Double {
        /// The `right` half.
        first: BlockPos,
        /// The `left` half.
        second: BlockPos,
    },
}

/// `DoubleBlockCombiner.combineWithNeigbour` for chests, with the blocked check unless
/// `ignore_blocked`. An unloaded neighbour leaves the chest single (Paper does not load
/// chunks for it).
pub fn resolve_chest(
    world: &dyn BlockWorld,
    pos: BlockPos,
    state: u16,
    ignore_blocked: bool,
) -> ChestCombine {
    let Some(kind) = ContainerKind::of_state(state).filter(|k| k.is_chest()) else {
        return ChestCombine::None;
    };
    let blocked = |p: BlockPos| !ignore_blocked && is_chest_blocked(world, p);
    let has_entity = |p: BlockPos| world.block_entity(p).is_some_and(|e| kind.owns(e));
    if !has_entity(pos) || blocked(pos) {
        return ChestCombine::None;
    }
    let chest_type = plank_data::blocks::property_of(state, "type").unwrap_or("single");
    if chest_type == "single" {
        return ChestCombine::Single(pos);
    }
    let Some(direction) = connected_direction(state) else {
        return ChestCombine::Single(pos);
    };
    let neighbour = offset(pos, facing_step(direction));
    if !world.is_loaded(neighbour) {
        return ChestCombine::Single(pos);
    }
    let other = world.state(neighbour);
    let same_block =
        plank_data::blocks::block_index(other) == plank_data::blocks::block_index(state);
    let other_type = plank_data::blocks::property_of(other, "type").unwrap_or("single");
    if same_block
        && other_type != "single"
        && other_type != chest_type
        && plank_data::blocks::property_of(other, "facing")
            == plank_data::blocks::property_of(state, "facing")
    {
        if blocked(neighbour) {
            return ChestCombine::None;
        }
        if has_entity(neighbour) {
            return if chest_type == "right" {
                ChestCombine::Double {
                    first: pos,
                    second: neighbour,
                }
            } else {
                ChestCombine::Double {
                    first: neighbour,
                    second: pos,
                }
            };
        }
    }
    ChestCombine::Single(pos)
}

fn nbt_at(world: &dyn BlockWorld, pos: BlockPos) -> Option<&Compound> {
    world.block_entity(pos).map(|e| &e.nbt)
}

fn title_of(nbt: &Compound, kind: ContainerKind) -> TextComponent {
    block_entity::custom_name(nbt)
        .unwrap_or_else(|| TextComponent::translatable(kind.default_title(), Vec::new()))
}

fn centre(pos: BlockPos) -> [f64; 3] {
    [
        f64::from(pos.x) + 0.5,
        f64::from(pos.y) + 0.5,
        f64::from(pos.z) + 0.5,
    ]
}

/// The container part of using the block at `pos`; see the module documentation.
pub fn use_block(world: &dyn BlockWorld, pos: BlockPos, opener: &Opener<'_>) -> UseBlock {
    let state = world.state(pos);
    let Some(kind) = ContainerKind::of_state(state) else {
        return UseBlock::Pass;
    };
    match kind {
        ContainerKind::EnderChest => {
            // Spectators reach blocks through `getMenuProvider`, which ender chests lack.
            if opener.spectator {
                return UseBlock::Pass;
            }
            let has_entity = world.block_entity(pos).is_some_and(|e| kind.owns(e));
            if !has_entity || is_chest_blocked_by_block(world, pos) {
                return UseBlock::Consumed;
            }
            UseBlock::Open(OpenRequest {
                kind,
                target: Target::EnderChest { pos },
                menu: MenuKind::Generic9x3,
                title: TextComponent::translatable(kind.default_title(), Vec::new()),
            })
        }
        _ if kind.is_chest() => match resolve_chest(world, pos, state, false) {
            ChestCombine::None => UseBlock::Consumed,
            ChestCombine::Single(first) => open_single(world, first, kind, opener),
            ChestCombine::Double { first, second } => open_double(world, first, second, opener),
        },
        ContainerKind::ShulkerBox => {
            let has_entity = world.block_entity(pos).is_some_and(|e| kind.owns(e));
            if !has_entity {
                return UseBlock::Consumed;
            }
            // Spectators skip the lid check (`getMenuProvider`).
            if !opener.spectator
                && (opener.shulker_closed)(pos)
                && !shulker_lid_free(world, pos, state)
            {
                return UseBlock::Consumed;
            }
            open_single(world, pos, kind, opener)
        }
        _ => {
            if !world.block_entity(pos).is_some_and(|e| kind.owns(e)) {
                return UseBlock::Consumed;
            }
            open_single(world, pos, kind, opener)
        }
    }
}

/// `RandomizableContainerBlockEntity.createMenu` for one block entity.
fn open_single(
    world: &dyn BlockWorld,
    pos: BlockPos,
    kind: ContainerKind,
    opener: &Opener<'_>,
) -> UseBlock {
    let Some(nbt) = nbt_at(world, pos) else {
        return UseBlock::Consumed;
    };
    let title = title_of(nbt, kind);
    let loot = kind.randomizable() && block_entity::has_loot_table(nbt);
    if loot && opener.spectator {
        return UseBlock::SpectatorCantOpen;
    }
    if !block_entity::lock_allows(nbt, opener.main_hand, opener.spectator) {
        return UseBlock::Locked {
            title,
            sound_pos: centre(pos),
        };
    }
    UseBlock::Open(OpenRequest {
        kind,
        target: Target::Block {
            first: pos,
            second: None,
        },
        menu: menu_for_single(world, pos, kind),
        title,
    })
}

/// The menu of a single container (26.4, `ChestBlockEntity.createMenu`): a single chest
/// with a jukebox block entity below it opens the jukebox (playlist) menu over the chest;
/// every other single container opens its own. (A double chest's provider bypasses this.)
fn menu_for_single(world: &dyn BlockWorld, pos: BlockPos, kind: ContainerKind) -> MenuKind {
    if plank_data::game_data::current() == plank_data::GameVersion::V26_4
        && kind.is_chest()
        && world
            .block_entity(offset(pos, (0, -1, 0)))
            .is_some_and(|entity| {
                plank_items::registry::entry_of("minecraft:block_entity_type", entity.kind)
                    == Some("minecraft:jukebox")
            })
    {
        return MenuKind::Jukebox;
    }
    kind.menu()
}

/// The double chest menu provider of `ChestBlock`.
fn open_double(
    world: &dyn BlockWorld,
    first: BlockPos,
    second: BlockPos,
    opener: &Opener<'_>,
) -> UseBlock {
    let (Some(a), Some(b)) = (nbt_at(world, first), nbt_at(world, second)) else {
        return UseBlock::Consumed;
    };
    let kind = ContainerKind::of_state(world.state(first)).unwrap_or(ContainerKind::Chest);
    let title = block_entity::custom_name(a)
        .or_else(|| block_entity::custom_name(b))
        .unwrap_or_else(|| TextComponent::translatable("container.chestDouble", Vec::new()));
    let loot = block_entity::has_loot_table(a) || block_entity::has_loot_table(b);
    if loot && opener.spectator {
        return UseBlock::SpectatorCantOpen;
    }
    let unlocked = block_entity::lock_allows(a, opener.main_hand, opener.spectator)
        && block_entity::lock_allows(b, opener.main_hand, opener.spectator);
    if !unlocked {
        let mut sound_pos = centre(first);
        if let Some(direction) = connected_direction(world.state(first)) {
            let (dx, _, dz) = facing_step(direction);
            sound_pos[0] += f64::from(dx) / 2.0;
            sound_pos[2] += f64::from(dz) / 2.0;
        }
        return UseBlock::Locked { title, sound_pos };
    }
    UseBlock::Open(OpenRequest {
        kind,
        target: Target::Block {
            first,
            second: Some(second),
        },
        menu: MenuKind::Generic9x6,
        title,
    })
}

/// `state` with its `open` property set (barrels); `None` when the block has none.
pub fn with_open(state: u16, open: bool) -> Option<u16> {
    let block = plank_data::blocks::block_of_state(state)?;
    let mut properties = block.property_values(state)?;
    let value = if open { "true" } else { "false" };
    let entry = properties.iter_mut().find(|(name, _)| *name == "open")?;
    entry.1 = value;
    block.state_with(&properties)
}

/// `Player.isWithinBlockInteractionRange(pos, 4.0)`: the distance part of `stillValid`.
pub fn within_still_valid_range(eyes: Vec3, pos: BlockPos, interaction_range: f64) -> bool {
    within_block_interaction_range(eyes, pos, interaction_range, STILL_VALID_BUFFER)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::world::memory::MemoryWorld;
    use plank_items::ItemId;
    use plank_nbt::Tag;

    fn state(name: &str, props: &[(&str, &str)]) -> u16 {
        plank_data::blocks::block(name)
            .unwrap()
            .state_with(props)
            .unwrap()
    }

    fn above(pos: BlockPos) -> BlockPos {
        offset(pos, (0, 1, 0))
    }

    fn entity(kind: &str, pos: BlockPos) -> BlockEntity {
        let id = plank_data::registry::static_registry("minecraft:block_entity_type")
            .and_then(|r| r.id_of(kind))
            .unwrap();
        BlockEntity::new_at(id, pos.x, pos.y, pos.z).unwrap()
    }

    fn place(world: &mut MemoryWorld, pos: BlockPos, state: u16, kind: &str) {
        world.put(pos, state);
        world.put_block_entity(pos, entity(kind, pos));
    }

    fn opener(main_hand: &ItemStack) -> Opener<'_> {
        Opener {
            spectator: false,
            main_hand,
            shulker_closed: &|_| true,
        }
    }

    fn open(world: &MemoryWorld, pos: BlockPos, opener: &Opener<'_>) -> OpenRequest {
        match use_block(world, pos, opener) {
            UseBlock::Open(request) => request,
            other => panic!("not opened: {other:?}"),
        }
    }

    #[test]
    fn kinds_sounds_and_menus_exist() {
        let of =
            |name: &str| ContainerKind::of_state(plank_data::blocks::default_state(name).unwrap());
        assert_eq!(of("minecraft:chest"), Some(ContainerKind::Chest));
        assert_eq!(
            of("minecraft:trapped_chest"),
            Some(ContainerKind::TrappedChest)
        );
        assert_eq!(
            of("minecraft:waxed_oxidized_copper_chest"),
            Some(ContainerKind::CopperChest(Weather::Oxidized))
        );
        assert_eq!(
            of("minecraft:lime_shulker_box"),
            Some(ContainerKind::ShulkerBox)
        );
        assert_eq!(of("minecraft:furnace"), Some(ContainerKind::Furnace));
        assert_eq!(
            of("minecraft:blast_furnace"),
            Some(ContainerKind::BlastFurnace)
        );
        assert_eq!(of("minecraft:smoker"), Some(ContainerKind::Smoker));
        assert_eq!(
            of("minecraft:brewing_stand"),
            Some(ContainerKind::BrewingStand)
        );
        assert_eq!(of("minecraft:composter"), None);
        assert_eq!(of("minecraft:stone"), None);
        let sounds = plank_data::registry::static_registry("minecraft:sound_event").unwrap();
        for kind in [
            ContainerKind::Chest,
            ContainerKind::CopperChest(Weather::Weathered),
            ContainerKind::CopperChest(Weather::Oxidized),
            ContainerKind::CopperChest(Weather::Exposed),
            ContainerKind::Barrel,
            ContainerKind::EnderChest,
            ContainerKind::ShulkerBox,
        ] {
            let (open, close) = kind.sounds().unwrap();
            assert!(sounds.id_of(open).is_some(), "{open}");
            assert!(sounds.id_of(close).is_some(), "{close}");
        }
        assert!(sounds.id_of("minecraft:block.chest.locked").is_some());
    }

    #[test]
    fn double_chest_right_half_first_and_title_rule() {
        let mut world = MemoryWorld::new();
        // Facing north, a right half's partner is to the west (counter-clockwise).
        let right = BlockPos::new(1, 64, 0);
        let left = BlockPos::new(0, 64, 0);
        place(
            &mut world,
            right,
            state("minecraft:chest", &[("facing", "north"), ("type", "right")]),
            "minecraft:chest",
        );
        place(
            &mut world,
            left,
            state("minecraft:chest", &[("facing", "north"), ("type", "left")]),
            "minecraft:chest",
        );
        let empty = ItemStack::EMPTY;
        for clicked in [left, right] {
            let request = open(&world, clicked, &opener(&empty));
            assert_eq!(request.menu, MenuKind::Generic9x6);
            assert_eq!(
                request.target,
                Target::Block {
                    first: right,
                    second: Some(left)
                }
            );
            assert_eq!(
                request.title,
                TextComponent::translatable("container.chestDouble", Vec::new())
            );
        }
        // The second half's custom name is used when the first has none; the first's wins.
        world
            .block_entity_mut(left)
            .unwrap()
            .nbt
            .insert(block_entity::CUSTOM_NAME, "Second");
        assert_eq!(
            open(&world, right, &opener(&empty)).title,
            TextComponent::text("Second")
        );
        world
            .block_entity_mut(right)
            .unwrap()
            .nbt
            .insert(block_entity::CUSTOM_NAME, "First");
        assert_eq!(
            open(&world, left, &opener(&empty)).title,
            TextComponent::text("First")
        );
        // A trapped chest next to it does not pair.
        world.put(
            left,
            state(
                "minecraft:trapped_chest",
                &[("facing", "north"), ("type", "left")],
            ),
        );
        assert_eq!(
            open(&world, right, &opener(&empty)).menu,
            MenuKind::Generic9x3
        );
    }

    #[test]
    fn unloaded_partner_leaves_a_single_chest() {
        let mut world = MemoryWorld::new();
        // Facing north, a left half at x = 15 has its partner at x = 16, in the next chunk.
        let pos = BlockPos::new(15, 64, 0);
        place(
            &mut world,
            pos,
            state("minecraft:chest", &[("facing", "north"), ("type", "left")]),
            "minecraft:chest",
        );
        world.unload(BlockPos::new(16, 64, 0).chunk());
        let empty = ItemStack::EMPTY;
        let request = open(&world, pos, &opener(&empty));
        assert_eq!(request.menu, MenuKind::Generic9x3);
        assert_eq!(
            request.target,
            Target::Block {
                first: pos,
                second: None
            }
        );
        assert_eq!(
            request.title,
            TextComponent::translatable("container.chest", Vec::new())
        );
    }

    #[test]
    fn blocked_chests_and_ender_chests_do_not_open() {
        let mut world = MemoryWorld::new();
        let pos = BlockPos::new(0, 64, 0);
        place(
            &mut world,
            pos,
            state("minecraft:chest", &[]),
            "minecraft:chest",
        );
        let ender = BlockPos::new(4, 64, 0);
        place(
            &mut world,
            ender,
            state("minecraft:ender_chest", &[]),
            "minecraft:ender_chest",
        );
        let empty = ItemStack::EMPTY;
        // Glass does not block, stone does.
        world.put(above(pos), state("minecraft:glass", &[]));
        assert!(matches!(
            use_block(&world, pos, &opener(&empty)),
            UseBlock::Open(_)
        ));
        world.put(above(pos), state("minecraft:stone", &[]));
        world.put(above(ender), state("minecraft:stone", &[]));
        assert_eq!(use_block(&world, pos, &opener(&empty)), UseBlock::Consumed);
        assert_eq!(
            use_block(&world, ender, &opener(&empty)),
            UseBlock::Consumed
        );
        world.put(above(ender), 0);
        let request = open(&world, ender, &opener(&empty));
        assert_eq!(request.target, Target::EnderChest { pos: ender });
        assert_eq!(
            request.title,
            TextComponent::translatable("container.enderchest", Vec::new())
        );
        let spectator = Opener {
            spectator: true,
            ..opener(&empty)
        };
        assert_eq!(use_block(&world, ender, &spectator), UseBlock::Pass);
    }

    #[test]
    fn blocked_chest_uses_probe_conductor() {
        let mut world = MemoryWorld::new();
        let pos = BlockPos::new(0, 64, 0);
        place(
            &mut world,
            pos,
            state("minecraft:chest", &[]),
            "minecraft:chest",
        );
        let blocked = |world: &mut MemoryWorld, name: &str| {
            world.put(above(pos), state(name, &[]));
            is_chest_blocked(world, pos)
        };
        // Full blocks that do not conduct (M7 approximated these with a name list).
        for name in [
            "minecraft:glass",
            "minecraft:redstone_block",
            "minecraft:observer",
            "minecraft:tnt",
            "minecraft:ice",
            "minecraft:oak_leaves",
            "minecraft:glowstone",
        ] {
            assert!(!blocked(&mut world, name), "{name}");
        }
        // Conductors, including soul sand and mud, which are not full cubes.
        for name in [
            "minecraft:stone",
            "minecraft:soul_sand",
            "minecraft:mud",
            "minecraft:oak_planks",
        ] {
            assert!(blocked(&mut world, name), "{name}");
        }
        // Non-full blocks do not.
        assert!(!blocked(&mut world, "minecraft:oak_fence"));
        assert!(!blocked(&mut world, "minecraft:air"));
        // A shulker box conducts only while its lid is closed (read from the live store).
        let shulker = above(pos);
        place(
            &mut world,
            shulker,
            state("minecraft:shulker_box", &[]),
            "minecraft:shulker_box",
        );
        assert!(is_chest_blocked(&world, pos));
        openers::start_open(&mut world, shulker, 4.5, None);
        // The lid opens with its block event (M9b D35), not with the opener count alone.
        assert!(is_chest_blocked(&world, pos));
        let lid = world.state(shulker);
        assert!(openers::trigger_event(&mut world, lid, shulker, 1, 1));
        assert!(!is_chest_blocked(&world, pos));
    }

    #[test]
    fn sitting_cat_blocks_chests_but_not_ender_chests() {
        let mut world = MemoryWorld::new();
        let pos = BlockPos::new(0, 64, 0);
        place(
            &mut world,
            pos,
            state("minecraft:chest", &[]),
            "minecraft:chest",
        );
        let ender = BlockPos::new(4, 64, 0);
        place(
            &mut world,
            ender,
            state("minecraft:ender_chest", &[]),
            "minecraft:ender_chest",
        );
        let empty = ItemStack::EMPTY;
        let cat = world.add_mob("minecraft:cat", Vec3::new(0.5, 65.0, 0.5));
        // A standing cat does not block.
        assert!(!is_cat_sitting_on_chest(&world, pos));
        assert!(matches!(
            use_block(&world, pos, &opener(&empty)),
            UseBlock::Open(_)
        ));
        set_cat_sitting(&mut world, cat, true);
        assert!(is_cat_sitting_on_chest(&world, pos));
        assert_eq!(use_block(&world, pos, &opener(&empty)), UseBlock::Consumed);
        // Ender chests only check the block above, not cats.
        let ender_cat = world.add_mob("minecraft:cat", Vec3::new(4.5, 65.0, 0.5));
        set_cat_sitting(&mut world, ender_cat, true);
        assert!(matches!(
            use_block(&world, ender, &opener(&empty)),
            UseBlock::Open(_)
        ));
    }

    /// Sets the cat `id`'s sitting pose, as `Cat.setInSittingPose` does.
    fn set_cat_sitting(world: &mut MemoryWorld, id: i32, value: bool) {
        use crate::entity::EntityKind;
        use crate::entity::mob::species::Species;
        let entity = world.context().entities.get_mut(id).unwrap();
        let EntityKind::Mob(mob) = &mut entity.kind else {
            panic!("a cat is a mob");
        };
        let Species::Cat(cat) = &mut mob.species else {
            panic!("a cat");
        };
        cat.in_sitting_pose = value;
    }

    #[test]
    fn loot_table_containers_open_and_spectators_are_refused() {
        let mut world = MemoryWorld::new();
        let pos = BlockPos::new(0, 64, 0);
        place(
            &mut world,
            pos,
            state("minecraft:barrel", &[]),
            "minecraft:barrel",
        );
        world
            .block_entity_mut(pos)
            .unwrap()
            .nbt
            .insert(block_entity::LOOT_TABLE, "minecraft:chests/simple_dungeon");
        let empty = ItemStack::EMPTY;
        // The application rolls the table with the player just before the menu opens.
        assert!(matches!(
            use_block(&world, pos, &opener(&empty)),
            UseBlock::Open(_)
        ));
        let spectator = Opener {
            spectator: true,
            ..opener(&empty)
        };
        assert_eq!(
            use_block(&world, pos, &spectator),
            UseBlock::SpectatorCantOpen
        );
    }

    #[test]
    fn locked_container_reports_title_and_centre() {
        let mut world = MemoryWorld::new();
        let pos = BlockPos::new(2, 64, 3);
        place(
            &mut world,
            pos,
            state("minecraft:dispenser", &[]),
            "minecraft:dispenser",
        );
        world.block_entity_mut(pos).unwrap().nbt.insert(
            block_entity::LOCK,
            Compound::new().with("items", Tag::String("minecraft:stick".into())),
        );
        let empty = ItemStack::EMPTY;
        assert_eq!(
            use_block(&world, pos, &opener(&empty)),
            UseBlock::Locked {
                title: TextComponent::translatable("container.dispenser", Vec::new()),
                sound_pos: [2.5, 64.5, 3.5],
            }
        );
        let stick = ItemStack::of(ItemId::from_name("minecraft:stick").unwrap(), 1);
        assert_eq!(
            open(&world, pos, &opener(&stick)).menu,
            MenuKind::Generic3x3
        );
    }

    #[test]
    fn shulker_lid_needs_room_when_closed() {
        let mut world = MemoryWorld::new();
        let pos = BlockPos::new(0, 64, 0);
        place(
            &mut world,
            pos,
            state("minecraft:shulker_box", &[("facing", "up")]),
            "minecraft:shulker_box",
        );
        let empty = ItemStack::EMPTY;
        assert_eq!(
            open(&world, pos, &opener(&empty)).menu,
            MenuKind::ShulkerBox
        );
        // A bottom slab above leaves no room for the lid; a top slab does.
        world.put(
            above(pos),
            state("minecraft:stone_slab", &[("type", "bottom")]),
        );
        assert_eq!(use_block(&world, pos, &opener(&empty)), UseBlock::Consumed);
        let open_lid = Opener {
            shulker_closed: &|_| false,
            ..opener(&empty)
        };
        assert!(matches!(
            use_block(&world, pos, &open_lid),
            UseBlock::Open(_)
        ));
        world.put(
            above(pos),
            state("minecraft:stone_slab", &[("type", "top")]),
        );
        assert!(matches!(
            use_block(&world, pos, &opener(&empty)),
            UseBlock::Open(_)
        ));
    }

    #[test]
    fn non_containers_pass() {
        let mut world = MemoryWorld::new();
        let pos = BlockPos::new(0, 64, 0);
        for name in [
            "minecraft:composter",
            "minecraft:lectern",
            "minecraft:stone",
        ] {
            world.put(pos, state(name, &[]));
            let empty = ItemStack::EMPTY;
            assert_eq!(
                use_block(&world, pos, &opener(&empty)),
                UseBlock::Pass,
                "{name}"
            );
        }
    }

    /// M9b D30: furnaces, smokers, blast furnaces and brewing stands open their menus with
    /// their titles; a loot table does not keep them closed, a lock does, a missing block
    /// entity consumes the click.
    #[test]
    fn furnaces_and_brewing_stands_open_their_menus() {
        let mut world = MemoryWorld::new();
        let pos = BlockPos::new(0, 64, 0);
        let empty = ItemStack::EMPTY;
        for (name, menu, title) in [
            ("furnace", MenuKind::Furnace, "container.furnace"),
            ("smoker", MenuKind::Smoker, "container.smoker"),
            (
                "blast_furnace",
                MenuKind::BlastFurnace,
                "container.blast_furnace",
            ),
            ("brewing_stand", MenuKind::BrewingStand, "container.brewing"),
        ] {
            let block = format!("minecraft:{name}");
            world.take_block_entity(pos);
            world.put(pos, state(&block, &[]));
            assert_eq!(
                use_block(&world, pos, &opener(&empty)),
                UseBlock::Consumed,
                "{name}"
            );
            place(&mut world, pos, state(&block, &[]), &block);
            let request = open(&world, pos, &opener(&empty));
            assert_eq!(request.menu, menu, "{name}");
            assert_eq!(
                request.title,
                TextComponent::translatable(title, Vec::new())
            );
            assert!(menu.has_data());
            assert_eq!(menu.new_menu(1).logic.data_slots(), vec![0; 4]);
            // Not randomizable: a loot table key is ignored. Spectators open it too.
            let mut world_loot = MemoryWorld::new();
            place(&mut world_loot, pos, state(&block, &[]), &block);
            world_loot
                .block_entity_mut(pos)
                .unwrap()
                .nbt
                .insert("LootTable", "minecraft:chests/simple_dungeon");
            open(&world_loot, pos, &opener(&empty));
            let spectator = Opener {
                spectator: true,
                ..opener(&empty)
            };
            open(&world_loot, pos, &spectator);
            // A lock that the hand does not satisfy refuses.
            world_loot.block_entity_mut(pos).unwrap().nbt.insert(
                "lock",
                Tag::Compound(Compound::new().with("items", "minecraft:diamond")),
            );
            assert!(matches!(
                use_block(&world_loot, pos, &opener(&empty)),
                UseBlock::Locked { .. }
            ));
        }
        let data = SharedData::new(&[5, 6, 7, 8]);
        let menu = MenuKind::Furnace.new_menu_with(1, Arc::clone(&data));
        assert_eq!(menu.logic.data_slots(), vec![5, 6, 7, 8]);
        assert!(!MenuKind::Hopper.has_data());
    }

    /// 26.4: a single chest above a jukebox opens the jukebox (playlist) menu instead of
    /// the generic chest menu; a double chest still opens the six-row menu, and in 26.3
    /// every chest opens its generic menu.
    #[test]
    fn chest_above_a_jukebox_opens_the_jukebox_menu_in_26_4() {
        let mut world = MemoryWorld::new();
        let jukebox_pos = BlockPos::new(0, 64, 0);
        let chest_pos = BlockPos::new(0, 65, 0);
        place(
            &mut world,
            jukebox_pos,
            state("minecraft:jukebox", &[]),
            "minecraft:jukebox",
        );
        place(
            &mut world,
            chest_pos,
            state("minecraft:chest", &[]),
            "minecraft:chest",
        );
        let empty = ItemStack::EMPTY;
        plank_data::game_data::with_version(plank_data::GameVersion::V26_4, || {
            let request = open(&world, chest_pos, &opener(&empty));
            assert_eq!(request.menu, MenuKind::Jukebox);
            assert_eq!(
                request.target,
                Target::Block {
                    first: chest_pos,
                    second: None
                }
            );
            assert_eq!(
                request.title,
                TextComponent::translatable("container.chest", Vec::new())
            );
            assert!(MenuKind::Jukebox.has_data());
            assert_eq!(MenuKind::Jukebox.container_slots(), 27);
        });
        plank_data::game_data::with_version(plank_data::GameVersion::V26_3, || {
            let request = open(&world, chest_pos, &opener(&empty));
            assert_eq!(
                request.menu,
                MenuKind::Generic9x3,
                "26.3 keeps the chest menu"
            );
        });
        // A trapped chest above the jukebox opens the playlist menu too.
        let trapped_pos = BlockPos::new(4, 65, 0);
        place(
            &mut world,
            BlockPos::new(4, 64, 0),
            state("minecraft:jukebox", &[]),
            "minecraft:jukebox",
        );
        place(
            &mut world,
            trapped_pos,
            state("minecraft:trapped_chest", &[]),
            "minecraft:trapped_chest",
        );
        plank_data::game_data::with_version(plank_data::GameVersion::V26_4, || {
            assert_eq!(
                open(&world, trapped_pos, &opener(&empty)).menu,
                MenuKind::Jukebox
            );
        });
        // A double chest above the jukebox opens the six-row menu, in both versions:
        // facing north, the right half is east of the left half.
        let right = BlockPos::new(1, 65, 0);
        let left = BlockPos::new(0, 65, 0);
        place(
            &mut world,
            right,
            state("minecraft:chest", &[("facing", "north"), ("type", "right")]),
            "minecraft:chest",
        );
        place(
            &mut world,
            left,
            state("minecraft:chest", &[("facing", "north"), ("type", "left")]),
            "minecraft:chest",
        );
        plank_data::game_data::with_version(plank_data::GameVersion::V26_4, || {
            assert_eq!(
                open(&world, left, &opener(&empty)).menu,
                MenuKind::Generic9x6,
                "a double chest above a jukebox"
            );
        });
        // A single chest with no jukebox below opens the generic menu in 26.4 too.
        let lone = BlockPos::new(8, 65, 0);
        place(
            &mut world,
            lone,
            state("minecraft:chest", &[]),
            "minecraft:chest",
        );
        plank_data::game_data::with_version(plank_data::GameVersion::V26_4, || {
            assert_eq!(
                open(&world, lone, &opener(&empty)).menu,
                MenuKind::Generic9x3
            );
        });
    }
}
