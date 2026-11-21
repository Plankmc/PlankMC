//! Rail shape solving (design D32; package RD): connections from the shape, counted
//! neighbours, the curve tie-breaks, slopes, and Paper's "Fix some rails connecting
//! improperly" (states read back from the world, neighbours re-validated before connecting).
//!
//! A [`RailState`] is vanilla's `RailState`: a rail's position, the state it works on and the
//! cells its shape points at (its *connections*; a slope's high side one block up). A
//! connection is *soft* until the rail found there (at the cell, above it or below it)
//! connects back; [`RailState::place`] solves a rail's shape from its four sides and then
//! lets each connected neighbour re-solve toward it.
//!
//! Paper's fix, which Plank follows (D32 amendment, spike S8 cases G and H): a rail is
//! *valid* while its position still holds its block; connecting does nothing when either rail
//! is invalid; placing stops right after its own write when the rail is gone, and only valid
//! neighbours connect; the state handed back is the world's ([`update_dir`]).

use plank_types::BlockPos;

use crate::blocks::families::state::{get, name, same_block, with};
use crate::redstone::signal;
use crate::world::flags::UpdateFlags;
use crate::world::{BlockWorld, Direction, relative};

/// `RailShape`: the `shape` property of the rail blocks (straight rails have no curves).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RailShape {
    /// `north_south`.
    NorthSouth,
    /// `east_west`.
    EastWest,
    /// `ascending_east`: up toward the east.
    AscendingEast,
    /// `ascending_west`.
    AscendingWest,
    /// `ascending_north`.
    AscendingNorth,
    /// `ascending_south`.
    AscendingSouth,
    /// `south_east` (plain rails only).
    SouthEast,
    /// `south_west`.
    SouthWest,
    /// `north_west`.
    NorthWest,
    /// `north_east`.
    NorthEast,
}

impl RailShape {
    /// Every shape, in the property's order.
    pub const ALL: [Self; 10] = [
        Self::NorthSouth,
        Self::EastWest,
        Self::AscendingEast,
        Self::AscendingWest,
        Self::AscendingNorth,
        Self::AscendingSouth,
        Self::SouthEast,
        Self::SouthWest,
        Self::NorthWest,
        Self::NorthEast,
    ];

    /// The property value.
    pub const fn name(self) -> &'static str {
        match self {
            Self::NorthSouth => "north_south",
            Self::EastWest => "east_west",
            Self::AscendingEast => "ascending_east",
            Self::AscendingWest => "ascending_west",
            Self::AscendingNorth => "ascending_north",
            Self::AscendingSouth => "ascending_south",
            Self::SouthEast => "south_east",
            Self::SouthWest => "south_west",
            Self::NorthWest => "north_west",
            Self::NorthEast => "north_east",
        }
    }

    /// The shape of a property value.
    pub fn from_name(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|shape| shape.name() == value)
    }

    /// `isSlope`.
    pub const fn is_slope(self) -> bool {
        self.high_side().is_some()
    }

    /// The side a slope rises toward (its high side); `None` for flat shapes.
    pub const fn high_side(self) -> Option<Direction> {
        match self {
            Self::AscendingEast => Some(Direction::East),
            Self::AscendingWest => Some(Direction::West),
            Self::AscendingNorth => Some(Direction::North),
            Self::AscendingSouth => Some(Direction::South),
            _ => None,
        }
    }
}

/// `BaseRailBlock.isRail(state)`: the four rail blocks (detector rails included: they count as
/// rails for their neighbours, D32).
pub fn is_rail(state: u16) -> bool {
    crate::blocks::is_rail(state)
}

/// `BaseRailBlock.isStraight()`: powered, activator and detector rails have no curves.
pub fn is_straight(state: u16) -> bool {
    matches!(
        name(state),
        "minecraft:powered_rail" | "minecraft:activator_rail" | "minecraft:detector_rail"
    )
}

/// The `shape` of a rail state (`north_south` for anything else).
pub fn shape(state: u16) -> RailShape {
    get(state, "shape")
        .and_then(RailShape::from_name)
        .unwrap_or(RailShape::NorthSouth)
}

/// `state` with its `shape` set (unchanged when the block has no such shape).
#[must_use]
pub fn with_shape(state: u16, shape: RailShape) -> u16 {
    with(state, "shape", shape.name())
}

/// `BaseRailBlock.updateDir(level, pos, state, first)` with Paper's fix: solves the shape of the
/// rail `state` at `pos` ([`RailState::place`], with the position's neighbour signal for the
/// curve tie-break and the current shape as the default) and returns the state the world holds
/// at `pos` afterwards, which may be another block when the rail was removed meanwhile.
pub fn update_dir(world: &mut dyn BlockWorld, pos: BlockPos, state: u16, first: bool) -> u16 {
    let current = shape(state);
    let has_signal = signal::has_neighbor_signal(world.as_dyn(), pos);
    let mut rail = RailState::new(pos, state);
    rail.place(world, has_signal, first, current);
    world.state(pos)
}

/// Vanilla's `RailState` with Paper's fix; see the module documentation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RailState {
    pos: BlockPos,
    state: u16,
    straight: bool,
    connections: Vec<BlockPos>,
}

impl RailState {
    /// The rail `state` at `pos`, connected where its shape points.
    pub fn new(pos: BlockPos, state: u16) -> Self {
        let mut rail = Self {
            pos,
            state,
            straight: is_straight(state),
            connections: Vec::with_capacity(3),
        };
        rail.update_connections(shape(state));
        rail
    }

    /// The rail's position.
    pub const fn pos(&self) -> BlockPos {
        self.pos
    }

    /// The cells the rail connects to (after a solve or a connection, the neighbours'
    /// positions where they connect back).
    pub fn connections(&self) -> &[BlockPos] {
        &self.connections
    }

    /// The two cells `shape` points at, in vanilla's order.
    fn update_connections(&mut self, shape: RailShape) {
        let at = |direction| relative(self.pos, direction);
        let up = |pos| relative(pos, Direction::Up);
        let (north, south) = (at(Direction::North), at(Direction::South));
        let (west, east) = (at(Direction::West), at(Direction::East));
        let pair = match shape {
            RailShape::NorthSouth => [north, south],
            RailShape::EastWest => [west, east],
            RailShape::AscendingEast => [west, up(east)],
            RailShape::AscendingWest => [up(west), east],
            RailShape::AscendingNorth => [up(north), south],
            RailShape::AscendingSouth => [north, up(south)],
            RailShape::SouthEast => [east, south],
            RailShape::SouthWest => [west, south],
            RailShape::NorthWest => [west, north],
            RailShape::NorthEast => [east, north],
        };
        self.connections.clear();
        self.connections.extend(pair);
    }

    /// `removeSoftConnections`: each connection whose rail connects back is moved to that
    /// rail's position; the others are dropped.
    fn remove_soft_connections(&mut self, world: &dyn BlockWorld) {
        let mut i = 0;
        while i < self.connections.len() {
            match rail_near(world, self.connections[i]) {
                Some(rail) if rail.connects_to(self) => {
                    self.connections[i] = rail.pos;
                    i += 1;
                }
                _ => {
                    self.connections.remove(i);
                }
            }
        }
    }

    /// `connectsTo`: one of this rail's connections is in the column of `rail`.
    fn connects_to(&self, rail: &Self) -> bool {
        self.has_connection(rail.pos)
    }

    /// `hasConnection`: a connection in the column of `pos` (any height).
    fn has_connection(&self, pos: BlockPos) -> bool {
        self.connections
            .iter()
            .any(|connection| connection.x == pos.x && connection.z == pos.z)
    }

    /// `countPotentialConnections`: the horizontal sides with a rail at the cell, above it or
    /// below it (the plain rail's T switch needs exactly three).
    pub fn count_potential_connections(&self, world: &dyn BlockWorld) -> usize {
        HORIZONTAL
            .into_iter()
            .filter(|&direction| has_rail(world, relative(self.pos, direction)))
            .count()
    }

    /// `canConnectTo`: this rail already connects to `rail` or has a free end.
    fn can_connect_to(&self, rail: &Self) -> bool {
        self.connects_to(rail) || self.connections.len() != 2
    }

    /// Paper's `isValid`: the rail's position still holds its block.
    fn is_valid(&self, world: &dyn BlockWorld) -> bool {
        same_block(world.state(self.pos), self.state)
    }

    /// `connectTo` (Paper: nothing when either rail is gone): adds `rail` to the connections,
    /// takes the shape the connections give (straight, a plain rail's curve, or a slope toward
    /// a side whose cell one block up holds a rail) and writes it with flags 3. Writing the
    /// state the world already holds does nothing.
    fn connect_to(&mut self, world: &mut dyn BlockWorld, rail: &Self) {
        if !self.is_valid(world.as_dyn()) || !rail.is_valid(world.as_dyn()) {
            return;
        }
        self.connections.push(rail.pos);
        let at = |direction| relative(self.pos, direction);
        let n = self.has_connection(at(Direction::North));
        let s = self.has_connection(at(Direction::South));
        let w = self.has_connection(at(Direction::West));
        let e = self.has_connection(at(Direction::East));
        let mut shape = None;
        if n || s {
            shape = Some(RailShape::NorthSouth);
        }
        if w || e {
            shape = Some(RailShape::EastWest);
        }
        if !self.straight {
            if s && e && !n && !w {
                shape = Some(RailShape::SouthEast);
            }
            if s && w && !n && !e {
                shape = Some(RailShape::SouthWest);
            }
            if n && w && !s && !e {
                shape = Some(RailShape::NorthWest);
            }
            if n && e && !s && !w {
                shape = Some(RailShape::NorthEast);
            }
        }
        let shape = slope(world.as_dyn(), self.pos, shape).unwrap_or(RailShape::NorthSouth);
        self.state = with_shape(self.state, shape);
        world.set_block_default(self.pos, self.state, UpdateFlags::ALL);
    }

    /// `hasNeighborRail`: a rail at `pos` (or above or below it) that, once its soft
    /// connections are dropped, can connect to this one.
    fn has_neighbor_rail(&self, world: &dyn BlockWorld, pos: BlockPos) -> bool {
        let Some(mut neighbour) = rail_near(world, pos) else {
            return false;
        };
        neighbour.remove_soft_connections(world);
        neighbour.can_connect_to(self)
    }

    /// `RailState.place` with Paper's fix (D32): the shape from the four sides that hold a rail
    /// able to connect — one axis gives the straight shape; for a plain rail a lone corner
    /// pair gives that curve; all four sides or a T keep `default_shape` and the plain rail
    /// takes the curve tie-break (`has_signal`: S-E, S-W, N-E, N-W overriding in that order;
    /// otherwise N-W, N-E, S-W, S-E); a straight shape becomes a slope toward a side whose cell
    /// one block up holds a rail; nothing found keeps `default_shape`. When `first` or the
    /// world holds another state, the rail writes itself (flags 3), stops if it is gone, and
    /// each valid connected neighbour that can connect back re-solves toward it.
    pub fn place(
        &mut self,
        world: &mut dyn BlockWorld,
        has_signal: bool,
        first: bool,
        default_shape: RailShape,
    ) {
        let at = |direction| relative(self.pos, direction);
        let n = self.has_neighbor_rail(world.as_dyn(), at(Direction::North));
        let s = self.has_neighbor_rail(world.as_dyn(), at(Direction::South));
        let w = self.has_neighbor_rail(world.as_dyn(), at(Direction::West));
        let e = self.has_neighbor_rail(world.as_dyn(), at(Direction::East));
        let north_or_south = n || s;
        let west_or_east = w || e;
        let mut shape = None;
        if north_or_south && !west_or_east {
            shape = Some(RailShape::NorthSouth);
        }
        if west_or_east && !north_or_south {
            shape = Some(RailShape::EastWest);
        }
        let (south_east, south_west) = (s && e, s && w);
        let (north_east, north_west) = (n && e, n && w);
        if !self.straight {
            if south_east && !n && !w {
                shape = Some(RailShape::SouthEast);
            }
            if south_west && !n && !e {
                shape = Some(RailShape::SouthWest);
            }
            if north_west && !s && !e {
                shape = Some(RailShape::NorthWest);
            }
            if north_east && !s && !w {
                shape = Some(RailShape::NorthEast);
            }
        }
        if shape.is_none() {
            if north_or_south && west_or_east {
                shape = Some(default_shape);
            } else if north_or_south {
                shape = Some(RailShape::NorthSouth);
            } else if west_or_east {
                shape = Some(RailShape::EastWest);
            }
            if !self.straight {
                let tie_break = if has_signal {
                    [
                        (south_east, RailShape::SouthEast),
                        (south_west, RailShape::SouthWest),
                        (north_east, RailShape::NorthEast),
                        (north_west, RailShape::NorthWest),
                    ]
                } else {
                    [
                        (north_west, RailShape::NorthWest),
                        (north_east, RailShape::NorthEast),
                        (south_west, RailShape::SouthWest),
                        (south_east, RailShape::SouthEast),
                    ]
                };
                for (pair, curve) in tie_break {
                    if pair {
                        shape = Some(curve);
                    }
                }
            }
        }
        let shape = slope(world.as_dyn(), self.pos, shape).unwrap_or(default_shape);
        self.update_connections(shape);
        self.state = with_shape(self.state, shape);
        if !first && world.state(self.pos) == self.state {
            return;
        }
        world.set_block_default(self.pos, self.state, UpdateFlags::ALL);
        // Paper: a rail removed by its own write connects nothing toward the empty cell.
        if !self.is_valid(world.as_dyn()) {
            return;
        }
        for i in 0..self.connections.len() {
            let Some(mut neighbour) = rail_near(world.as_dyn(), self.connections[i]) else {
                continue;
            };
            if !neighbour.is_valid(world.as_dyn()) {
                continue;
            }
            neighbour.remove_soft_connections(world.as_dyn());
            if neighbour.can_connect_to(self) {
                neighbour.connect_to(world, self);
            }
        }
    }
}

/// `Direction.Plane.HORIZONTAL`.
const HORIZONTAL: [Direction; 4] = [
    Direction::North,
    Direction::East,
    Direction::South,
    Direction::West,
];

/// A rail at `pos`, above it or below it.
fn has_rail(world: &dyn BlockWorld, pos: BlockPos) -> bool {
    [
        pos,
        relative(pos, Direction::Up),
        relative(pos, Direction::Down),
    ]
    .into_iter()
    .any(|at| is_rail(world.state(at)))
}

/// `getRail`: the rail at `pos`, else above it, else below it.
fn rail_near(world: &dyn BlockWorld, pos: BlockPos) -> Option<RailState> {
    [
        pos,
        relative(pos, Direction::Up),
        relative(pos, Direction::Down),
    ]
    .into_iter()
    .find_map(|at| {
        let state = world.state(at);
        is_rail(state).then(|| RailState::new(at, state))
    })
}

/// The slope step shared by `place` and `connectTo`: a north-south shape ascends north when
/// the cell north of `pos` one block up holds a rail, then south when the south one does (the
/// later check wins); east-west likewise, east first, then west.
fn slope(world: &dyn BlockWorld, pos: BlockPos, shape: Option<RailShape>) -> Option<RailShape> {
    let rail_above =
        |direction| is_rail(world.state(relative(relative(pos, direction), Direction::Up)));
    match shape {
        Some(RailShape::NorthSouth) => {
            let mut shape = RailShape::NorthSouth;
            if rail_above(Direction::North) {
                shape = RailShape::AscendingNorth;
            }
            if rail_above(Direction::South) {
                shape = RailShape::AscendingSouth;
            }
            Some(shape)
        }
        Some(RailShape::EastWest) => {
            let mut shape = RailShape::EastWest;
            if rail_above(Direction::East) {
                shape = RailShape::AscendingEast;
            }
            if rail_above(Direction::West) {
                shape = RailShape::AscendingWest;
            }
            Some(shape)
        }
        other => other,
    }
}
