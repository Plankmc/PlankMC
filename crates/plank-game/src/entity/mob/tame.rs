//! Shared tame and owner state (M11d design §3.4, SK-M): the semantic owner, tame and
//! sitting values with a lossless `Owner` codec.
//!
//! Kinds do not share one key set. The tamable base stores `Owner` and `Sitting`; the
//! abstract horse stores `Owner` and `Tame` (it writes no `Sitting`); some kinds have no
//! owner at all. [`TameKeys`] names the keys a caller uses, so no kind assumes another's.
//!
//! `Owner` is the four-int array of the vanilla UUID codec (big-endian: the most
//! significant bits first). A tag that is not that canonical form - a short array, another
//! type or the legacy player-name string - is kept verbatim in [`TameData::raw_owner`] and
//! written back unchanged on save. Resolving an offline player name is deliberately not
//! done here: it needs the server's profile cache, which this seam does not touch.
//!
//! Not here yet (the remaining tame core): the `tame(player)` event hook, the owner
//! hurt/target bookkeeping, `want_to_attack`, heart events and each kind's synched flag
//! mapping.

use plank_nbt::{Compound, Tag};
use plank_types::{BlockPos, Vec3};

use super::MobCtx;
use super::anger::{uuid_from_ints, uuid_to_ints};
use crate::entity::EntityRef;
use crate::entity::ai::LivingFacts;
use crate::entity::ai::path::types::{PathType, raw_path_type};
use crate::entity::ai::targeting;
use crate::entity::physics::collide::no_collision;
use crate::entity::physics::shapes::CollisionContext;

/// `TamableAnimal.TELEPORT_WHEN_DISTANCE_IS_SQ`: the squared distance (12 blocks) above
/// which a pet teleports to its owner.
pub const TELEPORT_WHEN_DISTANCE_IS_SQ: f64 = 144.0;

/// The keys a kind stores its tame state under.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TameKeys {
    /// The owner UUID key (`Owner` in both the tamable base and the abstract horse).
    pub owner: &'static str,
    /// The sit key, when the kind has one (`Sitting` in the tamable base).
    pub sitting: Option<&'static str>,
    /// The separate tamed flag, when the kind has one (`Tame` in the abstract horse).
    pub tame: Option<&'static str>,
}

impl TameKeys {
    /// The tamable base: `Owner`, `Sitting`, and the tamed state derived from the owner.
    pub const TAMABLE: Self = Self {
        owner: "Owner",
        sitting: Some("Sitting"),
        tame: None,
    };

    /// The abstract horse: `Owner` and `Tame`; the source writes no `Sitting` key.
    pub const ABSTRACT_HORSE: Self = Self {
        owner: "Owner",
        sitting: None,
        tame: Some("Tame"),
    };
}

/// A mob's semantic tame state and the unread `Owner` tag.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TameData {
    /// The owner's UUID, when `Owner` is a canonical four-int array.
    pub owner: Option<u128>,
    /// The tamed flag: the stored `Tame` when the kind has one, else whether it has an
    /// owner.
    pub tame: bool,
    /// `Sitting` (the ordered-to-sit flag).
    pub sitting: bool,
    /// The `Owner` tag exactly as read when it is not a canonical UUID.
    raw_owner: Option<Tag>,
}

impl TameData {
    /// `readAdditionalSaveData` of the tamable base.
    pub fn load(&mut self, nbt: &Compound) {
        self.load_with(nbt, TameKeys::TAMABLE);
    }

    /// Reads the keys named by `keys`.
    pub fn load_with(&mut self, nbt: &Compound, keys: TameKeys) {
        self.owner = None;
        self.raw_owner = None;
        if let Some(tag) = nbt.get(keys.owner) {
            match owner_of(tag) {
                Some(uuid) => self.owner = Some(uuid),
                None => self.raw_owner = Some(tag.clone()),
            }
        }
        self.sitting = keys
            .sitting
            .and_then(|key| nbt.boolean(key))
            .unwrap_or(false);
        self.tame = match keys.tame {
            Some(key) => nbt.boolean(key).unwrap_or(false),
            None => self.owner.is_some(),
        };
    }

    /// `addAdditionalSaveData` of the tamable base.
    pub fn save(&self, out: &mut Compound) {
        self.save_with(out, TameKeys::TAMABLE);
    }

    /// Writes the keys named by `keys` in the source order: `Tame` (if the kind has it),
    /// then `Owner`, then `Sitting` (if the kind has it).
    pub fn save_with(&self, out: &mut Compound, keys: TameKeys) {
        if let Some(key) = keys.tame {
            out.insert(key, self.tame);
        }
        match (&self.raw_owner, self.owner) {
            // A malformed tag round trips unchanged; it is never rewritten as a UUID.
            (Some(raw), _) => {
                out.insert(keys.owner, raw.clone());
            }
            (None, Some(uuid)) => {
                out.insert(keys.owner, Tag::IntArray(uuid_to_ints(uuid).to_vec()));
            }
            (None, None) => {}
        }
        if let Some(key) = keys.sitting {
            out.insert(key, self.sitting);
        }
    }

    /// The `Owner` tag kept verbatim, when it was not a canonical UUID.
    pub fn raw_owner(&self) -> Option<&Tag> {
        self.raw_owner.as_ref()
    }

    /// Sets the semantic owner and drops any raw tag kept from a malformed one.
    pub fn set_owner(&mut self, owner: Option<u128>) {
        self.owner = owner;
        self.raw_owner = None;
    }

    /// `isOwnedBy(uuid)`.
    pub const fn is_owned_by(&self, uuid: u128) -> bool {
        match self.owner {
            Some(owner) => owner == uuid,
            None => false,
        }
    }

    /// `getOwner()`: the loaded entity with the owner UUID, a player of the level first,
    /// then a stored entity through the store's UUID index. `None` when the owner is not
    /// loaded (offline, another level, an unloaded chunk); callers must then neither
    /// crash nor teleport.
    pub fn owner_entity(&self, cx: &MobCtx<'_>) -> Option<EntityRef> {
        let uuid = self.owner?;
        if let Some(player) = cx.world.players().iter().find(|player| player.uuid == uuid) {
            return Some(EntityRef::Player(player.entity_id));
        }
        cx.world
            .context_ref()
            .entities
            .id_of_uuid(uuid)
            .map(EntityRef::Stored)
    }

    /// `isOwnedBy(entity)`: whether `entity` is the loaded owner.
    pub fn is_owned_by_entity(&self, cx: &MobCtx<'_>, entity: EntityRef) -> bool {
        self.owner_entity(cx) == Some(entity)
    }

    /// `unableToMoveToOwner()`: ordered to sit, riding, leashed, or the owner is a
    /// spectator.
    pub fn unable_to_move_to_owner(&self, cx: &MobCtx<'_>) -> bool {
        self.sitting
            || cx.base().vehicle.is_some()
            || cx.mob().mob.leash.is_some()
            || self
                .owner_entity(cx)
                .is_some_and(|owner| is_spectator(cx, owner))
    }

    /// `shouldTryTeleportToOwner()`: an owner is loaded and the squared distance to it is
    /// at least 144. Draws nothing.
    pub fn should_try_teleport_to_owner(&self, cx: &MobCtx<'_>) -> bool {
        let Some(owner) = self.owner_entity(cx) else {
            return false;
        };
        let Some(owner_pos) = position_of(cx, owner) else {
            return false;
        };
        cx.base().pos.distance_squared(owner_pos) >= TELEPORT_WHEN_DISTANCE_IS_SQ
    }

    /// `tryToTeleportToOwner()`: ten attempts around the owner's block position, the
    /// entity random drawing x, z, then y only when the horizontal offset is at least 2
    /// on one axis; the first free spot wins. False without a loaded owner or when every
    /// spot is blocked. An offline owner draws nothing.
    pub fn teleport_to_owner(&self, cx: &mut MobCtx<'_>) -> bool {
        self.teleport_to_owner_with(cx, false)
    }

    /// [`TameData::teleport_to_owner`] with `canFlyToOwner` (the parrot flies to its
    /// owner over leaves).
    pub fn teleport_to_owner_with(&self, cx: &mut MobCtx<'_>, can_fly: bool) -> bool {
        let Some(owner) = self.owner_entity(cx) else {
            return false;
        };
        let Some(owner_pos) = position_of(cx, owner) else {
            return false;
        };
        let center = block_pos_of(owner_pos);
        for _ in 0..10 {
            let xd = cx.e().next_int(7) - 3;
            let zd = cx.e().next_int(7) - 3;
            if xd.abs() >= 2 || zd.abs() >= 2 {
                let yd = cx.e().next_int(3) - 1;
                let target = BlockPos::new(center.x + xd, center.y + yd, center.z + zd);
                if maybe_teleport_to(cx, target, can_fly) {
                    return true;
                }
            }
        }
        false
    }

    /// `canAttack(target)`: the owner is never a target, else the base rule.
    pub fn can_attack(&self, cx: &MobCtx<'_>, target: &LivingFacts) -> bool {
        !self.is_owned_by_entity(cx, target.entity) && targeting::can_attack(cx, target)
    }
}

/// The advancement fact of a stored mob: its type, baby flag, variant component (cat,
/// wolf or frog), equipment by slot and position, for the tame and interact triggers.
pub fn fact_of(entity: &crate::entity::Entity) -> crate::award::EntityFact {
    use plank_items::components::equippable::EquipmentSlot;
    let entity_type = crate::entity::types::type_name(entity.base.type_id)
        .unwrap_or("minecraft:unknown")
        .to_owned();
    let mut fact = crate::award::EntityFact {
        entity_type,
        position: Some(entity.base.pos),
        on_ground: Some(entity.base.on_ground),
        ..crate::award::EntityFact::default()
    };
    let crate::entity::EntityKind::Mob(mob) = &entity.kind else {
        return fact;
    };
    fact.is_baby = Some(mob.is_baby());
    let mut variant = |key: &str, value: &'static str| {
        fact.components.push((
            key.to_owned(),
            if value.contains(':') {
                value.to_owned()
            } else {
                format!("minecraft:{value}")
            },
        ));
    };
    match &mob.species {
        super::species::Species::Cat(data) => variant("minecraft:cat/variant", data.variant),
        super::species::Species::Wolf(data) => variant("minecraft:wolf/variant", data.variant),
        super::species::Species::Frog(data) => variant("minecraft:frog/variant", data.variant),
        _ => {}
    }
    for (slot, name) in [
        (EquipmentSlot::Mainhand, "mainhand"),
        (EquipmentSlot::Offhand, "offhand"),
        (EquipmentSlot::Feet, "feet"),
        (EquipmentSlot::Legs, "legs"),
        (EquipmentSlot::Chest, "chest"),
        (EquipmentSlot::Head, "head"),
        (EquipmentSlot::Body, "body"),
        (EquipmentSlot::Saddle, "saddle"),
    ] {
        let stack = mob.mob.equipment.get(slot).clone();
        if !stack.is_empty() {
            fact.equipment.push((name.to_owned(), stack));
        }
    }
    fact
}

/// [`fact_of`] of the mob behind a context, with only the type when it left the store.
pub fn fact_of_cx(cx: &MobCtx<'_>) -> crate::award::EntityFact {
    cx.entity().map_or_else(
        || {
            crate::award::EntityFact::of(
                crate::entity::types::type_name(cx.type_id()).unwrap_or("minecraft:unknown"),
            )
        },
        fact_of,
    )
}

/// The UUID of an `Owner` tag, `None` unless it is the canonical four-int array.
pub(crate) fn owner_of(tag: &Tag) -> Option<u128> {
    match tag {
        Tag::IntArray(parts) => match parts.as_slice() {
            [a, b, c, d] => Some(uuid_from_ints([*a, *b, *c, *d])),
            _ => None,
        },
        _ => None,
    }
}

/// The position of the loaded entity `entity`.
fn position_of(cx: &MobCtx<'_>, entity: EntityRef) -> Option<Vec3> {
    match entity {
        EntityRef::Player(id) => cx
            .world
            .players()
            .iter()
            .find(|player| player.entity_id == id)
            .map(|player| player.feet),
        EntityRef::Stored(id) => cx
            .world
            .context_ref()
            .entities
            .get(id)
            .map(|entity| entity.base.pos),
    }
}

/// Whether the loaded entity `entity` is a spectator.
fn is_spectator(cx: &MobCtx<'_>, entity: EntityRef) -> bool {
    match entity {
        EntityRef::Player(id) => cx
            .world
            .players()
            .iter()
            .any(|player| player.entity_id == id && player.spectator),
        EntityRef::Stored(_) => false,
    }
}

/// `Mth.floor` of a position: the block position of an entity.
fn block_pos_of(pos: Vec3) -> BlockPos {
    #[allow(
        clippy::cast_possible_truncation,
        reason = "saturating, like Java's Mth.floor"
    )]
    BlockPos::new(
        pos.x.floor() as i32,
        pos.y.floor() as i32,
        pos.z.floor() as i32,
    )
}

/// `maybeTeleportTo(x, y, z)`: the position rule, then the mob snaps there (keeping its
/// rotation, the index following the position) and the navigation is left to stop on its
/// next move.
fn maybe_teleport_to(cx: &mut MobCtx<'_>, pos: BlockPos, can_fly: bool) -> bool {
    if !can_teleport_to(cx, pos, can_fly) {
        return false;
    }
    let yaw = cx.base().yaw;
    let pitch = cx.base().pitch;
    let target = Vec3::new(
        f64::from(pos.x) + 0.5,
        f64::from(pos.y),
        f64::from(pos.z) + 0.5,
    );
    if let Some(entity) = cx.world.context().entities.get_mut(cx.id) {
        entity.base.pos = target;
        entity.base.yaw = yaw;
        entity.base.pitch = pitch;
        // A teleport is a position sync, not a motion update.
        entity.base.sync_position = true;
        entity.base.forget_known_position();
    }
    cx.world.context().entities.moved(cx.id);
    true
}

/// `canTeleportTo(pos)`: walkable ground, no leaves under it unless the mob flies to its
/// owner, and the mob's box moved by the integer block offset collides with nothing.
fn can_teleport_to(cx: &mut MobCtx<'_>, pos: BlockPos, can_fly: bool) -> bool {
    let from = cx.base().block_pos();
    if crate::entity::ai::random_pos::static_path_type(cx.world, from, pos) != PathType::Walkable {
        return false;
    }
    let below = BlockPos::new(pos.x, pos.y - 1, pos.z);
    if !can_fly && raw_path_type(cx.world.as_dyn(), below) == PathType::Leaves {
        return false;
    }
    let delta = [
        f64::from(pos.x - from.x),
        f64::from(pos.y - from.y),
        f64::from(pos.z - from.z),
    ];
    let mut moved = cx.base().bounding_box();
    for (i, d) in [delta[0], delta[1], delta[2], delta[0], delta[1], delta[2]]
        .into_iter()
        .enumerate()
    {
        moved[i] += d;
    }
    no_collision(cx.world.as_dyn(), &moved, &CollisionContext::empty())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entity::players::NoPlayers;
    use crate::world::BlockWorld;
    use crate::world::PlayerFacts;
    use crate::world::memory::MemoryWorld;

    const OWNER: u128 = 0x0123_4567_89ab_cdef_0123_4567_89ab_cdef;

    fn owner_tag(uuid: u128) -> Tag {
        Tag::IntArray(crate::entity::mob::anger::uuid_to_ints(uuid).to_vec())
    }

    #[test]
    fn m11d_tame_reads_a_missing_owner() {
        let mut data = TameData::default();
        data.load(&Compound::new());
        assert_eq!(data, TameData::default());
        assert!(!data.tame);
        assert!(!data.sitting);
        assert_eq!(data.raw_owner(), None);
        let mut out = Compound::new();
        data.save(&mut out);
        // The tamable base always writes Sitting, even false.
        assert_eq!(out, Compound::new().with("Sitting", false));
    }

    #[test]
    fn m11d_tame_reads_a_known_owner() {
        let nbt = Compound::new()
            .with("Owner", owner_tag(OWNER))
            .with("Sitting", true);
        let mut data = TameData::default();
        data.load(&nbt);
        assert_eq!(data.owner, Some(OWNER));
        assert!(data.tame, "a tamable mob with an owner is tamed");
        assert!(data.sitting);
        assert!(data.is_owned_by(OWNER));
        assert!(!data.is_owned_by(OWNER ^ 1));
        assert_eq!(data.raw_owner(), None);
        let mut out = Compound::new();
        data.save(&mut out);
        assert_eq!(out, nbt, "the known owner round trips");
    }

    #[test]
    fn m11d_tame_preserves_a_malformed_owner() {
        for raw in [
            Tag::IntArray(vec![1, 2, 3]),
            Tag::IntArray(vec![1, 2, 3, 4, 5]),
            Tag::Int(7),
            Tag::String("Notch".to_owned()),
        ] {
            let nbt = Compound::new()
                .with("Owner", raw.clone())
                .with("Sitting", false);
            let mut data = TameData::default();
            data.load(&nbt);
            assert_eq!(data.owner, None, "{raw:?} is not a UUID");
            assert!(!data.tame, "{raw:?} leaves the mob untamed");
            assert_eq!(data.raw_owner(), Some(&raw));
            let mut out = Compound::new();
            data.save(&mut out);
            assert_eq!(out.get("Owner"), Some(&raw), "the raw Owner round trips");
        }
    }

    #[test]
    fn m11d_tame_reads_the_horse_keys() {
        let nbt = Compound::new()
            .with("Tame", true)
            .with("Owner", owner_tag(OWNER))
            .with("Sitting", true);
        let mut data = TameData::default();
        data.load_with(&nbt, TameKeys::ABSTRACT_HORSE);
        assert_eq!(data.owner, Some(OWNER));
        assert!(data.tame);
        assert!(!data.sitting, "the abstract horse has no Sitting key");
        let mut out = Compound::new();
        data.save_with(&mut out, TameKeys::ABSTRACT_HORSE);
        assert_eq!(
            out,
            Compound::new()
                .with("Tame", true)
                .with("Owner", owner_tag(OWNER))
        );
    }

    #[test]
    fn m11d_tame_set_owner_drops_the_raw_tag() {
        let mut data = TameData::default();
        data.load(&Compound::new().with("Owner", Tag::String("Notch".to_owned())));
        assert!(data.raw_owner().is_some());
        data.set_owner(Some(5));
        assert_eq!(data.raw_owner(), None);
        let mut out = Compound::new();
        data.save(&mut out);
        assert_eq!(out.get("Owner"), Some(&owner_tag(5)));
    }

    fn stone(world: &mut MemoryWorld, x: i32, y: i32, z: i32) {
        let state = plank_data::blocks::default_state("minecraft:stone").unwrap();
        world.put(plank_types::BlockPos::new(x, y, z), state);
    }

    fn pet_cx<'a>(world: &'a mut MemoryWorld, players: &'a mut NoPlayers, pet: i32) -> MobCtx<'a> {
        MobCtx {
            world,
            players,
            id: pet,
        }
    }

    #[test]
    fn m11d_seam_mob_tame_owner_lookup_finds_a_stored_entity() {
        let mut world = MemoryWorld::new();
        let owner = world.add_mob("minecraft:zombie", Vec3::new(0.5, 64.0, 0.5));
        let pet = world.add_mob("minecraft:wolf", Vec3::new(3.5, 64.0, 0.5));
        let owner_uuid = world.context_ref().entities.get(owner).unwrap().base.uuid;
        let mut data = TameData::default();
        data.set_owner(Some(owner_uuid));
        let mut players = NoPlayers;
        let cx = pet_cx(&mut world, &mut players, pet);
        assert_eq!(data.owner_entity(&cx), Some(EntityRef::Stored(owner)));
        assert!(data.is_owned_by_entity(&cx, EntityRef::Stored(owner)));
        assert!(!data.is_owned_by_entity(&cx, EntityRef::Stored(pet)));
    }

    #[test]
    fn m11d_seam_mob_tame_owner_lookup_finds_a_player() {
        let mut world = MemoryWorld::new();
        world.add_player(PlayerFacts::standing(5, Vec3::new(0.5, 64.0, 0.5)));
        let pet = world.add_mob("minecraft:wolf", Vec3::new(3.5, 64.0, 0.5));
        let mut data = TameData::default();
        data.set_owner(Some(5));
        let mut players = NoPlayers;
        let cx = pet_cx(&mut world, &mut players, pet);
        assert_eq!(data.owner_entity(&cx), Some(EntityRef::Player(5)));
    }

    #[test]
    fn m11d_seam_mob_tame_offline_owner_does_not_teleport() {
        let mut world = MemoryWorld::new();
        world.seed_randoms(42, 7, 9);
        let pet = world.add_mob("minecraft:wolf", Vec3::new(30.5, 64.0, 0.5));
        let mut data = TameData::default();
        data.set_owner(Some(0xDEAD_BEEF));
        let mut players = NoPlayers;
        let mut cx = pet_cx(&mut world, &mut players, pet);
        assert_eq!(data.owner_entity(&cx), None, "the owner is offline");
        assert!(!data.should_try_teleport_to_owner(&cx));
        let mut untouched = cx.e().clone();
        assert!(!data.teleport_to_owner(&mut cx));
        assert_eq!(
            cx.e().next_int(1000),
            untouched.next_int(1000),
            "an offline owner draws nothing"
        );
        assert_eq!(cx.base().pos, Vec3::new(30.5, 64.0, 0.5));
    }

    #[test]
    fn m11d_seam_mob_tame_teleports_next_to_the_owner() {
        let mut world = MemoryWorld::new();
        world.add_player(PlayerFacts::standing(5, Vec3::new(0.5, 64.0, 0.5)));
        let pet = world.add_mob("minecraft:wolf", Vec3::new(30.5, 64.0, 0.5));
        for x in -6..=6 {
            for z in -6..=6 {
                stone(&mut world, x, 63, z);
            }
        }
        let mut data = TameData::default();
        data.set_owner(Some(5));
        let mut players = NoPlayers;
        let mut cx = pet_cx(&mut world, &mut players, pet);
        assert!(data.should_try_teleport_to_owner(&cx));
        assert!(data.teleport_to_owner(&mut cx));
        let pos = cx.base().pos;
        assert_eq!(pos.y, 64.0, "the floor is at 63");
        let target = block_pos_of(pos);
        let (dx, dz) = (target.x, target.z);
        assert!(
            dx.abs() >= 2 || dz.abs() >= 2,
            "the spot is at least 2 blocks away on one axis"
        );
        assert!(dx.abs() <= 3 && dz.abs() <= 3, "and at most 3 on both");
        assert_eq!(
            cx.world
                .context_ref()
                .entities
                .index()
                .chunk_of(crate::entity::index::IndexEntry::Entity(pet)),
            Some(plank_types::BlockPos::new(dx, 64, dz).chunk()),
            "the spatial index follows the teleport"
        );
    }

    #[test]
    fn m11d_seam_mob_tame_teleport_draw_order_when_every_spot_is_blocked() {
        let mut world = MemoryWorld::new();
        world.seed_randoms(1234, 7, 9);
        world.add_player(PlayerFacts::standing(5, Vec3::new(0.5, 64.0, 0.5)));
        let pet = world.add_mob("minecraft:wolf", Vec3::new(30.5, 64.0, 0.5));
        let mut data = TameData::default();
        data.set_owner(Some(5));
        let mut players = NoPlayers;
        let mut cx = pet_cx(&mut world, &mut players, pet);
        // No floor: every candidate is OPEN, never WALKABLE.
        let mut expected = cx.e().clone();
        for _ in 0..10 {
            let xd = expected.next_int(7) - 3;
            let zd = expected.next_int(7) - 3;
            if xd.abs() >= 2 || zd.abs() >= 2 {
                expected.next_int(3);
            }
        }
        assert!(!data.teleport_to_owner(&mut cx));
        assert_eq!(
            cx.e().next_int(1000),
            expected.next_int(1000),
            "ten attempts, x and z always, y only off the centre"
        );
        assert_eq!(cx.base().pos, Vec3::new(30.5, 64.0, 0.5));
    }

    #[test]
    fn m11d_seam_mob_tame_can_attack_excludes_the_owner() {
        let mut world = MemoryWorld::new();
        let owner_facts = PlayerFacts::standing(5, Vec3::new(0.5, 64.0, 0.5));
        world.add_player(owner_facts);
        let pet = world.add_mob("minecraft:wolf", Vec3::new(3.5, 64.0, 0.5));
        let other = world.add_mob("minecraft:zombie", Vec3::new(6.5, 64.0, 0.5));
        let mut data = TameData::default();
        data.set_owner(Some(5));
        let mut players = NoPlayers;
        let cx = pet_cx(&mut world, &mut players, pet);
        let owner = crate::entity::mob::player_facts(&owner_facts);
        let other =
            crate::entity::mob::mob_facts(cx.world.context_ref().entities.get(other).unwrap())
                .unwrap();
        assert!(!data.can_attack(&cx, &owner), "never its owner");
        assert!(data.can_attack(&cx, &other), "another mob is a target");
    }
}
