//! Beehives and bee nests (M11d BE): the live state (`bees`, `flower_pos`), the tick that
//! releases occupants and grows the honey level, and the occupant store of a bee entering.
//!
//! # Keys
//!
//! `bees` is a list of `{entity_data, ticks_in_hive, min_ticks_in_hive}` (the entity data is a
//! saved bee without [`IGNORED_BEE_TAGS`], its `HasNectar` kept) and is always written;
//! `flower_pos` is an int array of three, written only when set. A malformed entry makes the
//! whole list read empty, as vanilla's list codec does.
//!
//! # The tick
//!
//! For each stored occupant in list order, `ticks_in_hive` grows by one and, once it was
//! already above `min_ticks_in_hive` (post increment), the occupant is released when the
//! release rules allow: not during the night or rain ([`bees_stay_in_hive`]) and only with a
//! free front side, unless the release is an emergency. A released bee with nectar delivers
//! it: its nectar is cleared and the hive's honey level grows by one (two on one draw in
//! 100), up to five. After the occupants, while the hive still holds one, the level random
//! draws a double for the (client) work sound.
//!
//! # Adding and releasing
//!
//! [`add_occupant`]: below the capacity of three, the bee stops riding, ejects its
//! passengers and drops its leash; its saved data is stored and, when the hive has no flower
//! position yet or the level random says so, the bee's flower position becomes the hive's.
//! The bee is discarded and `setChanged` counted. Entering and leaving post `block_change` of the hive with
//! the bee as the source.
//!
//! `release_occupant` restores the stored entity without the ignored keys, at the front
//! side of the hive (half a block plus the bee's half width, or the block centre when the
//! front is blocked), gives it the hive position, moves its age toward zero and lowers its
//! love time by the ticks spent inside, then adds it to the level.
//!
//! A fire next to the hive ([`is_fire_nearby`]) releases every occupant at once as an
//! emergency ([`set_changed`], which vanilla's `setChanged` calls before its own work).

use plank_nbt::{Compound, Tag};
use plank_types::{BlockPos, Vec3};

use super::LiveState;
use crate::blocks::families::state::{get_dir, get_int, has, in_tag, with_int};
use crate::blocks::sign::play_block_sound;
use crate::blocks::support::collision_shape;
use crate::entity::mob::kinds::bee::BeeData;
use crate::entity::mob::spawn;
use crate::entity::mob::species::Species;
use crate::entity::{EntityKind, EntityRef, nbt as entity_nbt};
use crate::hooks::SpawnReason;
use crate::loot::random::RandomSource;
use crate::world::BlockWorld;
use crate::world::Direction;
use crate::world::flags::UpdateFlags;
use crate::world::game_event::{GameEvent, GameEventContext, block_center};

/// `BeehiveBlockEntity.MAX_OCCUPANTS`.
pub const MAX_OCCUPANTS: usize = 3;
/// [`MAX_OCCUPANTS`] as a hive's stored capacity.
const DEFAULT_MAX_BEES: i32 = 3;
/// `MIN_TICKS_BEFORE_REENTERING_HIVE`: the stay-out countdown of a bee scared by a harvest.
pub const MIN_TICKS_BEFORE_REENTERING_HIVE: i32 = 400;
/// `MIN_OCCUPATION_TICKS_NECTAR`.
pub const MIN_OCCUPATION_TICKS_NECTAR: i32 = 2400;
/// `MIN_OCCUPATION_TICKS_NECTARLESS`.
pub const MIN_OCCUPATION_TICKS_NECTARLESS: i32 = 600;

/// `beehive`'s key of the occupants.
pub const BEES: &str = "bees";
/// `beehive`'s key of the flower position.
pub const FLOWER_POS: &str = "flower_pos";

/// `BeehiveBlockEntity.MIN_OCCUPATION_TICKS_NECTARLESS`.
pub const MIN_TICKS_IN_HIVE: i32 = MIN_OCCUPATION_TICKS_NECTARLESS;

/// The bee keys the hive never stores (they belong to the world): `BeehiveBlockEntity
/// .IGNORED_BEE_TAGS`, in source order.
pub const IGNORED_BEE_TAGS: &[&str] = &[
    "Air",
    "drop_chances",
    "equipment",
    "Brain",
    "CanPickUpLoot",
    "DeathTime",
    "fall_distance",
    "FallFlying",
    "Fire",
    "HurtTime",
    "LeftHanded",
    "Motion",
    "NoGravity",
    "OnGround",
    "PortalCooldown",
    "Pos",
    "Rotation",
    "sleeping_pos",
    "CannotEnterHiveTicks",
    "TicksSincePollination",
    "CropsGrownSincePollination",
    "hive_pos",
    "Passengers",
    "leash",
    "UUID",
];

/// One stored occupant: the saved bee data and its counters.
#[derive(Debug, Clone, PartialEq)]
pub struct Occupant {
    /// The saved entity data (with its `id`, without the ignored keys).
    pub entity_data: Compound,
    /// `ticks_in_hive`.
    pub ticks_in_hive: i32,
    /// `min_ticks_in_hive`.
    pub min_ticks_in_hive: i32,
    /// Paper's `BeeData.exitTickCounter` (not saved): the attempt counter the release
    /// test reads. It starts at `ticks_in_hive` and is put back to half the minimum
    /// after a failed release when the back-off setting is on.
    pub exit_tick_counter: i32,
}

impl Occupant {
    /// Whether the stored data still says the bee carries nectar (`HasNectar`).
    pub fn has_nectar(&self) -> bool {
        self.entity_data.boolean("HasNectar").unwrap_or(false)
    }

    /// Reads the `bees` entries of `nbt`, empty when the key is missing or any entry is
    /// malformed (vanilla's list codec with `orElse(List.of())`).
    fn list_from(nbt: &Compound) -> Vec<Self> {
        let Some(entries) = nbt.list(BEES) else {
            return Vec::new();
        };
        entries
            .iter()
            .filter_map(Tag::as_compound)
            .map(Self::from_tag)
            .collect::<Option<Vec<_>>>()
            .unwrap_or_default()
    }

    /// One entry, `None` when a field is missing or of the wrong type.
    fn from_tag(entry: &Compound) -> Option<Self> {
        let entity_data = entry.compound("entity_data")?;
        entity_data.string("id")?;
        let ticks_in_hive = entry.int("ticks_in_hive")?;
        Some(Self {
            entity_data: entity_data.clone(),
            ticks_in_hive,
            min_ticks_in_hive: entry.int("min_ticks_in_hive")?,
            // The exit counter is saved nowhere: a loaded occupant starts it at its
            // real ticks in the hive.
            exit_tick_counter: ticks_in_hive,
        })
    }

    /// The entry as the list codec writes it (the record codec's field order).
    fn to_tag(&self) -> Tag {
        Tag::Compound(
            Compound::new()
                .with("entity_data", self.entity_data.clone())
                .with("ticks_in_hive", self.ticks_in_hive)
                .with("min_ticks_in_hive", self.min_ticks_in_hive),
        )
    }
}

/// Paper's per-hive capacity (`Bukkit.MaxEntities`, which plugins set).
const MAX_ENTITIES: &str = "Bukkit.MaxEntities";

/// A beehive's or bee nest's own live keys.
#[derive(Debug, Clone, PartialEq)]
pub struct BeehiveLive {
    /// The stored occupants, oldest first.
    pub stored: Vec<Occupant>,
    /// The saved flower position (`flower_pos`).
    pub saved_flower_pos: Option<BlockPos>,
    /// The hive's capacity; the block entity keeps the saved key itself.
    pub max_bees: i32,
}

impl Default for BeehiveLive {
    fn default() -> Self {
        Self {
            stored: Vec::new(),
            saved_flower_pos: None,
            max_bees: DEFAULT_MAX_BEES,
        }
    }
}

impl BeehiveLive {
    /// Decodes the keys this kind owns from a block entity's NBT (`loadAdditional`).
    pub fn decode(nbt: &Compound) -> Self {
        Self {
            stored: Occupant::list_from(nbt),
            saved_flower_pos: block_pos(nbt.int_array(FLOWER_POS)),
            max_bees: nbt.int(MAX_ENTITIES).unwrap_or(DEFAULT_MAX_BEES),
        }
    }

    /// Writes the keys this kind owns into `nbt` (`saveAdditional`): `bees` even when empty,
    /// `flower_pos` only when set.
    pub fn encode(&self, nbt: &mut Compound) {
        nbt.insert(
            BEES,
            Tag::List(self.stored.iter().map(Occupant::to_tag).collect()),
        );
        if let Some(pos) = self.saved_flower_pos {
            nbt.insert(FLOWER_POS, Tag::IntArray(vec![pos.x, pos.y, pos.z]));
        } else {
            nbt.remove(FLOWER_POS);
        }
    }

    /// `BeehiveBlockEntity.isEmpty`.
    pub fn is_empty(&self) -> bool {
        self.stored.is_empty()
    }

    /// `BeehiveBlockEntity.isFull` as Paper has it: exactly the capacity.
    pub fn is_full(&self) -> bool {
        i64::try_from(self.stored.len()).is_ok_and(|count| count == i64::from(self.max_bees))
    }

    /// Whether another bee fits (`addOccupant`).
    pub fn has_room(&self) -> bool {
        i64::try_from(self.stored.len()).is_ok_and(|count| count < i64::from(self.max_bees))
    }
}

/// An int array of three as a block position.
fn block_pos(values: Option<&[i32]>) -> Option<BlockPos> {
    match values? {
        [x, y, z] => Some(BlockPos::new(*x, *y, *z)),
        _ => None,
    }
}

/// What a release is for: `BeehiveBlockEntity.BeeReleaseStatus`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BeeReleaseStatus {
    /// The bee delivered its nectar.
    HoneyDelivered,
    /// The bee just left.
    BeeReleased,
    /// The hive was harvested, destroyed or burnt: the rules are bypassed.
    Emergency,
}

/// The `BEES_STAY_IN_HIVE` environment attribute at `pos`: the Overworld's day timeline
/// (night, day time 12542 up to 23460) and the weather layer (rain or thunder, where the
/// dimension can have weather). The Nether and the End have neither timeline nor weather,
/// so their hives release bees (M12).
pub fn bees_stay_in_hive(world: &dyn BlockWorld, _pos: BlockPos) -> bool {
    crate::environment::attributes::bees_stay_in_hive(world)
}

/// `CampfireBlock.isSmokeyPos`: scans the five blocks below `pos`; a lit campfire is smoke,
/// and the first block whose collision shape meets the smoke column stops the scan, only the
/// block directly below it then counting (a fire six blocks down under an obstruction five
/// blocks down sedates).
pub fn is_sedated(world: &dyn BlockWorld, pos: BlockPos) -> bool {
    campfire_smoke_reaches(pos, |at| Some(world.state(at))) == Some(true)
}

/// The smoke scan behind [`is_sedated`] over any block reader, `None` when a block of the
/// scanned column cannot be read; an unreadable block under an obstruction is no campfire.
pub(crate) fn campfire_smoke_reaches(
    pos: BlockPos,
    read: impl Fn(BlockPos) -> Option<u16>,
) -> Option<bool> {
    use crate::blocks::support::{is_lit_campfire, smoke_blocked};
    let at = |depth: i32| read(BlockPos::new(pos.x, pos.y - depth, pos.z));
    for depth in 1..=5 {
        let state = at(depth)?;
        let fire = is_lit_campfire(state);
        if fire || smoke_blocked(state) {
            return Some(fire || at(depth + 1).is_some_and(is_lit_campfire));
        }
    }
    Some(false)
}

/// `BeehiveBlockEntity.isFireNearby`: a fire block (not soul fire) in the 3×3×3 box around `pos`.
pub fn is_fire_nearby(world: &dyn BlockWorld, pos: BlockPos) -> bool {
    (pos.y - 1..=pos.y + 1).any(|y| {
        (pos.z - 1..=pos.z + 1).any(|z| {
            (pos.x - 1..=pos.x + 1).any(|x| {
                plank_data::blocks::block_of_state(world.state(BlockPos::new(x, y, z)))
                    .is_some_and(|block| block.name == "minecraft:fire")
            })
        })
    })
}

/// `BeehiveBlockEntity.setChanged`: a fire nearby releases every occupant first.
pub fn set_changed(world: &mut dyn BlockWorld, pos: BlockPos) {
    if is_fire_nearby(world.as_dyn(), pos) {
        let state = world.state(pos);
        empty_all_living(world, pos, state, None, BeeReleaseStatus::Emergency);
    }
    world.context().block_entities.set_changed(pos);
}

/// The block next to `pos` on `facing`.
fn relative(pos: BlockPos, facing: Direction) -> BlockPos {
    match facing {
        Direction::Down => BlockPos::new(pos.x, pos.y - 1, pos.z),
        Direction::Up => BlockPos::new(pos.x, pos.y + 1, pos.z),
        Direction::North => BlockPos::new(pos.x, pos.y, pos.z - 1),
        Direction::South => BlockPos::new(pos.x, pos.y, pos.z + 1),
        Direction::West => BlockPos::new(pos.x - 1, pos.y, pos.z),
        Direction::East => BlockPos::new(pos.x + 1, pos.y, pos.z),
    }
}

/// The horizontal step of `facing` (`Direction.getStepX`, `getStepZ`).
fn step(facing: Direction) -> (i32, i32) {
    match facing {
        Direction::North => (0, -1),
        Direction::South => (0, 1),
        Direction::West => (-1, 0),
        Direction::East => (1, 0),
        Direction::Down | Direction::Up => (0, 0),
    }
}

/// The occupant release attempt: `false` when the bee stays.
fn release_occupant(
    world: &mut dyn BlockWorld,
    pos: BlockPos,
    state: u16,
    occupant: &Occupant,
    spawned: Option<&mut Vec<i32>>,
    status: BeeReleaseStatus,
    saved_flower_pos: Option<BlockPos>,
) -> bool {
    if bees_stay_in_hive(world.as_dyn(), pos) && status != BeeReleaseStatus::Emergency {
        return false;
    }
    let facing = get_dir(state, "facing").unwrap_or(Direction::North);
    let front = relative(pos, facing);
    let front_blocked = !collision_shape(world.state(front)).is_empty();
    if front_blocked && status != BeeReleaseStatus::Emergency {
        return false;
    }
    let Some(mut entity) = create_entity(world, pos, occupant) else {
        return false;
    };
    if matches!(&entity.kind, EntityKind::Mob(mob) if matches!(mob.species, Species::Bee(_))) {
        // `snapTo`: the position at the front side, with the entity's own rotation.
        let delta = if front_blocked {
            0.0
        } else {
            0.55 + f64::from(entity.base.width) / 2.0
        };
        let (step_x, step_z) = step(facing);
        let at = Vec3::new(
            f64::from(pos.x) + 0.5 + delta * f64::from(step_x),
            f64::from(pos.y) + 0.5 - f64::from(entity.base.height) / 2.0,
            f64::from(pos.z) + 0.5 + delta * f64::from(step_z),
        );
        entity.base.pos = at;
        entity.base.old_pos = at;
    }
    // Paper keeps the reason a bee was loaded with: `BEEHIVE` names the spawn event only.
    let loaded_reason = entity.base.spawn_reason;
    // Paper adds the bee before the hive changes: a refused spawn leaves all of it as it was.
    let Some(id) = spawn::add_mob(world, entity, SpawnReason::Beehive) else {
        return false;
    };
    if let Some(entity) = world.context().entities.get_mut(id) {
        entity.base.spawn_reason = loaded_reason.or(entity.base.spawn_reason);
    }
    if let Some(flowerless) = released_bee(world, id).map(|bee| bee.flower_pos.is_none()) {
        // The flower draw comes before the honey's.
        let flower =
            saved_flower_pos.filter(|_| flowerless && world.context().random.next_float() < 0.9);
        let delivered = status == BeeReleaseStatus::HoneyDelivered;
        if let Some(bee) = released_bee(world, id) {
            if flower.is_some() {
                bee.flower_pos = flower;
            }
            if delivered {
                bee.has_nectar = false;
                bee.crops_grown_since_pollination = 0;
            }
        }
        if delivered && in_tag(state, "minecraft:beehives") && has(state, "honey_level") {
            let honey = get_int(state, "honey_level").unwrap_or(0);
            if honey < 5 {
                let increase = if world.context().random.next_int_bounded(100) == 0 {
                    2
                } else {
                    1
                };
                let increase = if honey + increase > 5 {
                    increase - 1
                } else {
                    increase
                };
                let grown = with_int(state, "honey_level", honey + increase);
                world.set_block_default(pos, grown, UpdateFlags::ALL);
            }
        }
    }
    play_block_sound(world, pos, "minecraft:block.beehive.exit");
    if let Some(spawned) = spawned {
        spawned.push(id);
    }
    // The released bee is the source, so this follows its arrival in the level.
    post_occupant_change(world, pos, id);
    true
}

/// The bee record of the entity `id`, when it is one.
fn released_bee(world: &mut dyn BlockWorld, id: i32) -> Option<&mut BeeData> {
    match &mut world.context().entities.get_mut(id)?.kind {
        EntityKind::Mob(mob) => match &mut mob.species {
            Species::Bee(bee) => Some(bee),
            _ => None,
        },
        _ => None,
    }
}

/// `block_change` of the hive at `pos`, with its state now and the bee `bee_id` as the source.
fn post_occupant_change(world: &mut dyn BlockWorld, pos: BlockPos, bee_id: i32) {
    let state = world.state(pos);
    world.post_game_event(
        GameEvent::BLOCK_CHANGE,
        block_center(pos),
        &GameEventContext::of_entity_and_state(EntityRef::Stored(bee_id), state),
    );
}

/// `Occupant.createEntity`: the stored data without the ignored keys and with a position to
/// decode at, decoded through the level's entity random; the type must be in
/// `#minecraft:beehive_inhabitors` (a bee). The bee keeps the hive position and gets the
/// release data.
fn create_entity(
    world: &mut dyn BlockWorld,
    hive_pos: BlockPos,
    occupant: &Occupant,
) -> Option<crate::entity::Entity> {
    let mut tag = occupant.entity_data.clone();
    for key in IGNORED_BEE_TAGS {
        tag.remove(key);
    }
    tag.insert(
        "Pos",
        Tag::List(vec![
            Tag::Double(f64::from(hive_pos.x) + 0.5),
            Tag::Double(f64::from(hive_pos.y)),
            Tag::Double(f64::from(hive_pos.z) + 0.5),
        ]),
    );
    let type_name = tag.string("id")?.to_owned();
    let type_id = crate::entity::types::type_id(&type_name)?;
    let inhabits =
        plank_data::tags::static_tag("minecraft:entity_type", "minecraft:beehive_inhabitors")
            .is_some_and(|t| t.contains(u32::try_from(type_id).unwrap_or(u32::MAX)));
    if !inhabits {
        return None;
    }
    let entity_random = &mut world.context().entity_random;
    let crate::entity::nbt::Decoded::Record(entity) =
        crate::entity::nbt::decode_with(&tag, entity_random)
    else {
        return None;
    };
    let mut entity = *entity;
    entity.base.id = world.context().entity_ids.next();
    entity.base.no_gravity = true;
    if let EntityKind::Mob(mob) = &mut entity.kind
        && let Species::Bee(bee) = &mut mob.species
    {
        bee.hive_pos = Some(hive_pos);
    }
    set_release_data(occupant.ticks_in_hive, &mut entity);
    Some(entity)
}

/// `setBeeReleaseData`: the age moves toward zero by `ticks` (unless age locked) and the
/// love time drops by `ticks`, floored at zero. The age goes through
/// [`crate::entity::mob::breeding::set_age_of`], so a bee that comes of age inside
/// the hive crosses with its adult box and baby flag, as `setAge` does officially.
fn set_release_data(ticks: i32, entity: &mut crate::entity::Entity) {
    let EntityKind::Mob(mob) = &entity.kind else {
        return;
    };
    let Some(ageable) = mob.mob.ageable else {
        return;
    };
    let new_age = if ageable.age_locked {
        None
    } else if ageable.age < 0 {
        Some(ageable.age.saturating_add(ticks).min(0))
    } else if ageable.age > 0 {
        Some((ageable.age - ticks).max(0))
    } else {
        None
    };
    let in_love = (ageable.in_love - ticks).max(0);
    if let Some(age) = new_age {
        crate::entity::mob::breeding::set_age_of(entity, age);
    }
    if let EntityKind::Mob(mob) = &mut entity.kind
        && let Some(ageable) = &mut mob.mob.ageable
    {
        ageable.in_love = in_love;
    }
}

/// `tickOccupants`: every stored occupant grows and, past its minimum, tries to leave.
/// Paper's `BeeData.tick` advances both counters and reads the exit counter for the
/// attempt; a failed attempt puts that counter back to half the minimum when the
/// back-off setting is on (the real ticks keep counting, so the bee still ages).
fn tick_occupants(world: &mut dyn BlockWorld, pos: BlockPos, state: u16, hive: &mut BeehiveLive) {
    let backoff = world.context_ref().rules.cooldown_failed_beehive_releases;
    let mut released_any = false;
    let mut index = 0;
    while let Some(occupant) = hive.stored.get_mut(index) {
        occupant.ticks_in_hive = occupant.ticks_in_hive.wrapping_add(1);
        // The attempt compares the exit counter as it was before this tick.
        let waited = occupant.exit_tick_counter;
        occupant.exit_tick_counter = waited.wrapping_add(1);
        if waited > occupant.min_ticks_in_hive {
            let leaving = occupant.clone();
            let status = if leaving.has_nectar() {
                BeeReleaseStatus::HoneyDelivered
            } else {
                BeeReleaseStatus::BeeReleased
            };
            if release_occupant(
                world,
                pos,
                state,
                &leaving,
                None,
                status,
                hive.saved_flower_pos,
            ) {
                released_any = true;
                hive.stored.remove(index);
                continue;
            } else if backoff {
                hive.stored[index].exit_tick_counter = hive.stored[index].min_ticks_in_hive / 2;
            }
        }
        index += 1;
    }
    if released_any {
        world.context().block_entities.set_changed(pos);
    }
}

/// The ticker of beehives and bee nests: release the ready occupants, then the work sound
/// draw while any stays.
pub fn ticker(world: &mut dyn BlockWorld, pos: BlockPos) {
    let state = world.state(pos);
    super::with_live_ticking(world, pos, |world, live| {
        let LiveState::Beehive(hive) = &mut live.state else {
            return;
        };
        tick_occupants(world, pos, state, hive);
        if !hive.stored.is_empty() && world.context().random.next_double() < 0.005 {
            play_block_sound(world, pos, "minecraft:block.beehive.work");
        }
    });
}

/// `emptyAllLivingFromHive`: release every occupant with `status`; a player within 16
/// blocks of a released bee becomes its target, or (a sedated hive) makes it stay out for
/// 400 ticks. Returns the released bee ids.
pub fn empty_all_living(
    world: &mut dyn BlockWorld,
    pos: BlockPos,
    state: u16,
    player: Option<i32>,
    status: BeeReleaseStatus,
) -> Vec<i32> {
    let taken = super::with_live(world, pos, |_, live| match &mut live.state {
        LiveState::Beehive(hive) => Some((hive.saved_flower_pos, std::mem::take(&mut hive.stored))),
        _ => None,
    });
    let (flower, occupants) = match taken {
        Some(Some((flower, occupants))) => (flower, occupants),
        Some(None) => return Vec::new(),
        None => {
            let Some(nbt) = world.block_entity(pos).map(|entity| entity.nbt.clone()) else {
                return Vec::new();
            };
            let hive = BeehiveLive::decode(&nbt);
            (hive.saved_flower_pos, hive.stored)
        }
    };
    release_all(world, pos, state, occupants, player, status, flower)
}

/// `BeehiveBlock.getDrops`: whether the drops of an explosion or a block break by the stored
/// entity `entity` let the occupants out (primed TNT, a creeper, a wither, a wither skull or
/// a TNT minecart).
pub fn releases_on_drops(world: &dyn BlockWorld, entity: i32) -> bool {
    world
        .context_ref()
        .entities
        .get(entity)
        .is_some_and(|entity| {
            matches!(
                crate::entity::types::type_name(entity.base.type_id),
                Some(
                    "minecraft:tnt"
                        | "minecraft:creeper"
                        | "minecraft:wither"
                        | "minecraft:wither_skull"
                        | "minecraft:tnt_minecart"
                )
            )
        })
}

/// `emptyAllLivingFromHive` as an emergency for a hive whose block is already gone, from the
/// data `nbt` it had. Returns how many occupants stayed (they are lost with it).
pub fn release_removed(
    world: &mut dyn BlockWorld,
    pos: BlockPos,
    state: u16,
    nbt: &Compound,
    player: Option<i32>,
) -> usize {
    let hive = BeehiveLive::decode(nbt);
    let stored = hive.stored.len();
    let spawned = release_all(
        world,
        pos,
        state,
        hive.stored,
        player,
        BeeReleaseStatus::Emergency,
        hive.saved_flower_pos,
    );
    stored - spawned.len()
}

/// Releases `occupants` (taken out of the hive) in order, returning the spawned bee ids; a
/// refused one goes back into the live hive.
fn release_all(
    world: &mut dyn BlockWorld,
    pos: BlockPos,
    state: u16,
    occupants: Vec<Occupant>,
    player: Option<i32>,
    status: BeeReleaseStatus,
    saved_flower_pos: Option<BlockPos>,
) -> Vec<i32> {
    let mut spawned = Vec::new();
    let mut refused = Vec::new();
    for occupant in occupants {
        if !release_occupant(
            world,
            pos,
            state,
            &occupant,
            Some(&mut spawned),
            status,
            saved_flower_pos,
        ) {
            refused.push(occupant);
        }
    }
    // Only the bees that left are taken out of the hive: the rest stay stored, in order.
    if !refused.is_empty() {
        super::with_live(world, pos, |_, live| {
            if let LiveState::Beehive(hive) = &mut live.state {
                hive.stored.splice(0..0, refused);
            }
        });
    }
    if spawned.is_empty() {
        return spawned;
    }
    if world.block_entity(pos).is_some() {
        world.context().block_entities.set_changed(pos);
        super::commit(world, pos);
    }
    let Some(player) = player else {
        return spawned;
    };
    let player_pos = world
        .players()
        .iter()
        .find(|facts| facts.entity_id == player)
        .map(|facts| facts.feet);
    let sedated = is_sedated(world.as_dyn(), pos);
    for &id in &spawned {
        let Some(bee_pos) = world
            .context_ref()
            .entities
            .get(id)
            .map(|entity| entity.base.pos)
        else {
            continue;
        };
        let close = player_pos.is_some_and(|player_pos| {
            let (dx, dy, dz) = (
                player_pos.x - bee_pos.x,
                player_pos.y - bee_pos.y,
                player_pos.z - bee_pos.z,
            );
            dx * dx + dy * dy + dz * dz <= 16.0
        });
        if !close {
            continue;
        }
        let mut players = crate::entity::players::NoPlayers;
        let mut cx = crate::entity::mob::MobCtx {
            world: &mut *world,
            players: &mut players,
            id,
        };
        if sedated {
            set_stay_out(cx.mob_mut(), MIN_TICKS_BEFORE_REENTERING_HIVE);
        } else {
            cx.set_target(
                Some(crate::entity::EntityRef::Player(player)),
                crate::hooks::TargetReason::Unknown,
            );
        }
    }
    spawned
}

/// `setStayOutOfHiveCountdown`.
pub fn set_stay_out(mob: &mut crate::entity::mob::Mob, ticks: i32) {
    if let Species::Bee(bee) = &mut mob.species {
        bee.stay_out_of_hive_countdown = ticks;
    }
}

/// `BeehiveBlockEntity.addOccupant`: a bee enters when there is room.
pub fn add_occupant(world: &mut dyn BlockWorld, pos: BlockPos, bee_id: i32) {
    let has_room = super::with_live(world, pos, |_, live| match &live.state {
        LiveState::Beehive(hive) => hive.has_room(),
        _ => false,
    })
    .unwrap_or(false);
    if !has_room {
        return;
    }
    let Some(entity) = world.context_ref().entities.get(bee_id) else {
        return;
    };
    let Some(mut data) = entity_nbt::encode(entity) else {
        return;
    };
    for key in IGNORED_BEE_TAGS {
        data.remove(key);
    }
    let nectar = data.boolean("HasNectar").unwrap_or(false);
    let flower = match &entity.kind {
        EntityKind::Mob(mob) => match &mob.species {
            Species::Bee(bee) => bee.flower_pos,
            _ => None,
        },
        _ => None,
    };
    let occupant = Occupant {
        entity_data: data,
        ticks_in_hive: 0,
        exit_tick_counter: 0,
        min_ticks_in_hive: if nectar {
            MIN_OCCUPATION_TICKS_NECTAR
        } else {
            MIN_OCCUPATION_TICKS_NECTARLESS
        },
    };
    let stored = super::with_live(world, pos, |world, live| {
        let LiveState::Beehive(hive) = &mut live.state else {
            return false;
        };
        if !hive.has_room() {
            return false;
        }
        if let Some(flower) = flower
            && (hive.saved_flower_pos.is_none() || world.context().random.next(1) != 0)
        {
            hive.saved_flower_pos = Some(flower);
        }
        hive.stored.push(occupant);
        true
    })
    .unwrap_or(false);
    if !stored {
        return;
    }
    play_block_sound(world, pos, "minecraft:block.beehive.enter");
    post_occupant_change(world, pos, bee_id);
    // `addOccupant`: `dropLeash` before the discard (the removal itself stops the
    // bee riding and ejects its passengers, as `stopRiding`/`ejectPassengers` do).
    crate::entity::mob::leash::drop_leash(
        world,
        bee_id,
        true,
        crate::hooks::UnleashReason::Unknown,
    );
    crate::entity::remove_entity(world, bee_id, crate::entity::RemovalReason::Discarded);
    world.context().block_entities.set_changed(pos);
}

/// `BeehiveBlock.resetHoneyLevel`: the honey level back to 0.
pub fn reset_honey_level(world: &mut dyn BlockWorld, pos: BlockPos, state: u16) {
    world.set_block_default(pos, with_int(state, "honey_level", 0), UpdateFlags::ALL);
}

#[cfg(test)]
mod tests;
