//! Points of interest: the type registry's metadata and the occupancy hooks (M11e SK-W).
//!
//! [`PoiKind`] is the `minecraft:point_of_interest_type` registry with the two numbers every
//! point of interest carries in `PoiTypes.java`: the maximum number of tickets (how many
//! entities may claim it at once) and the valid search range. The registry itself is the
//! generated data registry; this module only adds what the data does not hold.
//!
//! [`PoiOccupancyHooks`] is the seam between PO's manager and the rest of the game: the
//! manager asks before it hands out a ticket and reports when one is taken or returned. The
//! neutral implementation allows every claim and reports nothing, so it neither changes the
//! ticket accounting nor draws from any random.

use plank_types::BlockPos;

/// One point-of-interest type, in `minecraft:point_of_interest_type` registry order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PoiKind {
    /// `minecraft:armorer` (a blast furnace).
    Armorer,
    /// `minecraft:butcher` (a smoker).
    Butcher,
    /// `minecraft:cartographer` (a cartography table).
    Cartographer,
    /// `minecraft:cleric` (a brewing stand).
    Cleric,
    /// `minecraft:farmer` (a composter).
    Farmer,
    /// `minecraft:fisherman` (a barrel).
    Fisherman,
    /// `minecraft:fletcher` (a fletching table).
    Fletcher,
    /// `minecraft:leatherworker` (any cauldron).
    Leatherworker,
    /// `minecraft:librarian` (a lectern).
    Librarian,
    /// `minecraft:mason` (a stonecutter).
    Mason,
    /// `minecraft:shepherd` (a loom).
    Shepherd,
    /// `minecraft:toolsmith` (a smithing table).
    Toolsmith,
    /// `minecraft:weaponsmith` (a grindstone).
    Weaponsmith,
    /// `minecraft:home` (a bed head).
    Home,
    /// `minecraft:meeting` (a bell).
    Meeting,
    /// `minecraft:beehive`.
    Beehive,
    /// `minecraft:bee_nest`.
    BeeNest,
    /// `minecraft:nether_portal`.
    NetherPortal,
    /// `minecraft:lodestone`.
    Lodestone,
    /// `minecraft:test_instance`.
    TestInstance,
    /// `minecraft:lightning_rod`.
    LightningRod,
}

impl PoiKind {
    /// Every type, in registry order.
    pub const ALL: [Self; 21] = [
        Self::Armorer,
        Self::Butcher,
        Self::Cartographer,
        Self::Cleric,
        Self::Farmer,
        Self::Fisherman,
        Self::Fletcher,
        Self::Leatherworker,
        Self::Librarian,
        Self::Mason,
        Self::Shepherd,
        Self::Toolsmith,
        Self::Weaponsmith,
        Self::Home,
        Self::Meeting,
        Self::Beehive,
        Self::BeeNest,
        Self::NetherPortal,
        Self::Lodestone,
        Self::TestInstance,
        Self::LightningRod,
    ];

    /// The type's registry name, e.g. `minecraft:home`.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Armorer => "minecraft:armorer",
            Self::Butcher => "minecraft:butcher",
            Self::Cartographer => "minecraft:cartographer",
            Self::Cleric => "minecraft:cleric",
            Self::Farmer => "minecraft:farmer",
            Self::Fisherman => "minecraft:fisherman",
            Self::Fletcher => "minecraft:fletcher",
            Self::Leatherworker => "minecraft:leatherworker",
            Self::Librarian => "minecraft:librarian",
            Self::Mason => "minecraft:mason",
            Self::Shepherd => "minecraft:shepherd",
            Self::Toolsmith => "minecraft:toolsmith",
            Self::Weaponsmith => "minecraft:weaponsmith",
            Self::Home => "minecraft:home",
            Self::Meeting => "minecraft:meeting",
            Self::Beehive => "minecraft:beehive",
            Self::BeeNest => "minecraft:bee_nest",
            Self::NetherPortal => "minecraft:nether_portal",
            Self::Lodestone => "minecraft:lodestone",
            Self::TestInstance => "minecraft:test_instance",
            Self::LightningRod => "minecraft:lightning_rod",
        }
    }

    /// The type named `name` (`minecraft:` optional), `None` for an unknown name.
    pub fn from_name(name: &str) -> Option<Self> {
        let path = name.strip_prefix("minecraft:").unwrap_or(name);
        Some(match path {
            "armorer" => Self::Armorer,
            "butcher" => Self::Butcher,
            "cartographer" => Self::Cartographer,
            "cleric" => Self::Cleric,
            "farmer" => Self::Farmer,
            "fisherman" => Self::Fisherman,
            "fletcher" => Self::Fletcher,
            "leatherworker" => Self::Leatherworker,
            "librarian" => Self::Librarian,
            "mason" => Self::Mason,
            "shepherd" => Self::Shepherd,
            "toolsmith" => Self::Toolsmith,
            "weaponsmith" => Self::Weaponsmith,
            "home" => Self::Home,
            "meeting" => Self::Meeting,
            "beehive" => Self::Beehive,
            "bee_nest" => Self::BeeNest,
            "nether_portal" => Self::NetherPortal,
            "lodestone" => Self::Lodestone,
            "test_instance" => Self::TestInstance,
            "lightning_rod" => Self::LightningRod,
            _ => return None,
        })
    }

    /// `PoiType.maxTickets()`: how many entities may hold a ticket at once.
    pub const fn max_tickets(self) -> i32 {
        match self {
            // The meeting point is shared; every job site and the home are exclusive.
            Self::Meeting => 32,
            Self::Home => 1,
            _ => {
                if self.is_job_site() {
                    1
                } else {
                    0
                }
            }
        }
    }

    /// `PoiType.validRange()`: the distance from which the point is searched.
    pub const fn valid_range(self) -> i32 {
        match self {
            Self::Meeting => 6,
            _ => 1,
        }
    }

    /// Whether the type is an acquirable job site (`#minecraft:acquirable_job_site`).
    pub const fn is_job_site(self) -> bool {
        matches!(
            self,
            Self::Armorer
                | Self::Butcher
                | Self::Cartographer
                | Self::Cleric
                | Self::Farmer
                | Self::Fisherman
                | Self::Fletcher
                | Self::Leatherworker
                | Self::Librarian
                | Self::Mason
                | Self::Shepherd
                | Self::Toolsmith
                | Self::Weaponsmith
        )
    }

    /// Whether the type is a village point (`#minecraft:village`): every job site, the home
    /// and the meeting point.
    pub const fn is_village(self) -> bool {
        self.is_job_site() || matches!(self, Self::Home | Self::Meeting)
    }
}

/// What PO's manager asks the game before it takes or returns a ticket (M11e SK-W).
///
/// The manager owns the ticket accounting; the hooks let another subsystem see a claim it
/// would otherwise miss (a job or home change, a raid's bell). Implementations must not
/// change the world from here, and the neutral one does nothing.
pub trait PoiOccupancyHooks {
    /// Whether `entity` may take a ticket at `pos`: `false` refuses the claim.
    fn can_acquire(&mut self, kind: PoiKind, pos: BlockPos, entity: i32) -> bool {
        let _ = (kind, pos, entity);
        true
    }

    /// A ticket at `pos` was taken by `entity`.
    fn acquired(&mut self, kind: PoiKind, pos: BlockPos, entity: i32) {
        let _ = (kind, pos, entity);
    }

    /// `entity` returned its ticket at `pos`.
    fn released(&mut self, kind: PoiKind, pos: BlockPos, entity: i32) {
        let _ = (kind, pos, entity);
    }
}

/// The neutral occupancy hooks: every claim is allowed and nothing is observed.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoPoiOccupancy;

impl PoiOccupancyHooks for NoPoiOccupancy {}
