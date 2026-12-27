//! The entity store (M10 design D5, D7): every simulated and static entity of the level, the
//! tick list and the spatial index, held in [`crate::world::WorldContext::entities`].
//!
//! The tick list is an ordered set: an entity is appended when it becomes TICKING (added in an
//! entity-ticking chunk, its chunk becoming entity ticking, moving into one) and removed in
//! place when it leaves (D7, Moonrise's ordered set). An entity's visibility is its chunk's
//! level ([`Visibility`]): HIDDEN entities (in a chunk with no loaded slices) are neither
//! ticked nor found by queries and stay in the store until their chunk loads (they become
//! visible again) or the application saves them with that chunk
//! ([`EntityStore::hidden_chunks`], [`EntityStore::unload_chunk`]). Chunk levels are pushed by
//! the application ([`EntityStore::set_chunk_level`]) or, until it does, pulled from the world
//! by the entity phase (see [`super::index`]).
//!
//! Players are not records; the application files them in the index as proxies
//! ([`EntityStore::add_player`], [`EntityStore::move_player`]) with their boxes, so every
//! "first match" query sees them in Moonrise's order (D6). Proxies never join the tick list.
//!
//! Visibility changes of existing records (not adds and removals, which the outbox carries)
//! are kept for the application's trackers ([`EntityStore::take_visibility_changes`]).

use std::collections::{BTreeMap, BTreeSet};

use rustc_hash::{FxHashMap, FxHashSet};

use plank_data::shapes::Aabb;
use plank_types::{ChunkPos, Vec3};

use super::activation::{ActivationFacts, ActivationState, Activity};
pub use super::index::Visibility;
use super::index::{EntityIndex, IndexEntry, Kind, UNKNOWN_KIND};
use super::multipart::{PartList, part_damage};
use super::{Entity, RemovalReason};

/// A record's visibility changed (its chunk's level changed, or it moved into a chunk of
/// another level).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VisibilityChange {
    /// The entity id.
    pub id: i32,
    /// The visibility before.
    pub from: Visibility,
    /// The visibility after.
    pub to: Visibility,
}

/// A record that moved, or was added, where no chunk is loaded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stray {
    /// The chunk the record is in now.
    pub to: ChunkPos,
    /// The chunk it moved out of (`None` for a new record).
    pub from: Option<ChunkPos>,
}

/// One child hitbox filed in the store (`ServerLevel.dragonParts`), by part id (M11c2 MP).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PartRef {
    /// The part's entity id (reserved after its parent's).
    pub id: i32,
    /// The parent entity's id.
    pub parent: i32,
    /// The part's index in its parent's list.
    pub index: u8,
    /// The part's position (bottom centre).
    pub pos: Vec3,
    /// The part's exact box.
    pub bounds: Aabb,
    /// Whether a hit goes to the parent undiminished (the dragon's head and neck).
    pub head_like: bool,
}

/// What a raider of a raid left the store with: the raid still counts it until its cleanup.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DepartedRaider {
    /// Its health.
    pub health: f32,
    /// Whether it led a patrol.
    pub patrol_leader: bool,
}

/// The store; see the module documentation.
#[derive(Debug, Default)]
pub struct EntityStore {
    /// The removed raiders of a raid, by UUID, until the raid's cleanup takes them.
    departed_raiders: FxHashMap<u128, DepartedRaider>,
    /// The records by id, boxed so a lookup touches a small table (M11a performance).
    entities: FxHashMap<i32, Slot>,
    /// The ids of the records, ascending (the iteration order of [`EntityStore::iter`]).
    ids: BTreeSet<i32>,
    /// The record ids by UUID (M11d SK-M: the owner and reference lookup is a map read,
    /// never a scan of every record).
    uuids: FxHashMap<u128, i32>,
    /// The tick list, in order (D7).
    tick_list: Vec<i32>,
    /// The ids in the tick list (its membership test, which the entity phase asks for every
    /// entity).
    ticking: FxHashSet<i32>,
    /// Entities whose tick is held for one entity phase (the application sets it from the
    /// portal journeys waiting in this level; see [`EntityStore::set_frozen`]).
    frozen: FxHashSet<i32>,
    index: EntityIndex,
    /// The players' boxes, by entity id (their proxies' exact box test).
    player_boxes: BTreeMap<i32, Aabb>,
    /// Every entity id a player of this store had. Ids are never used twice, so a passenger
    /// id in this set is a player even while it has no proxy.
    players_seen: FxHashSet<i32>,
    /// Visibility changes not taken yet.
    changes: Vec<VisibilityChange>,
    /// The strays not taken yet.
    strayed: Vec<Stray>,
    /// Spigot's `max-tnt-per-tick` counter (D18): primed TNT ticked this tick, reset by the
    /// application after step 6b′.
    pub tnt_ticked: u32,
    /// Paper's activation range for the level (D7, EA): the server tick, set by the
    /// application every tick, and what is kept per entity.
    pub activation: ActivationState,
    /// The mobs with a navigation (`ServerLevel.navigatingMobs`, M11a design §2), in insertion
    /// order (vanilla's hash set order is harmless, P7).
    navigating: Vec<i32>,
    /// M11c2 MP: the child hitboxes filed by part id (`ServerLevel.dragonParts`).
    parts: FxHashMap<i32, PartRef>,
    /// The part ids of each multipart parent, in part order.
    parts_of: FxHashMap<i32, Vec<i32>>,
    /// Changes whenever a record may have changed ([`EntityStore::records_stamp`]).
    stamp: RecordsStamp,
}

/// A value of [`EntityStore::records_stamp`]: equal stamps mean the same store with no record
/// added, removed or borrowed mutably in between.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RecordsStamp {
    /// Unique per store (from a process-wide counter).
    store: u64,
    /// Bumped by every record mutation.
    changes: u64,
}

impl Default for RecordsStamp {
    fn default() -> Self {
        static NEXT_STORE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        Self {
            store: NEXT_STORE.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            changes: 0,
        }
    }
}

impl EntityStore {
    /// An empty store.
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds `entity` (`addFreshEntity` / a load): stored, appended to its section's list in the
    /// index and, when its chunk is entity ticking, to the tick list. Returns its id. A record
    /// with the same id is replaced (removed first, so it is appended again).
    pub fn add(&mut self, entity: Entity) -> i32 {
        self.touch_records();
        let id = entity.id();
        let uuid = entity.base.uuid;
        if self.entities.contains_key(&id) {
            self.remove(id, RemovalReason::Discarded);
        }
        // M11c2 MP: the child hitboxes of a multipart entity are filed after its own entry.
        let parts = match &entity.kind {
            super::EntityKind::Mob(mob) => mob.mob.parts.clone(),
            _ => None,
        };
        self.index.insert_kind(
            IndexEntry::Entity(id),
            entity.base.pos,
            (entity.base.type_id, false),
        );
        if let Some(chunk) = self.index.chunk_of(IndexEntry::Entity(id)) {
            self.note_stray(chunk, None, self.index.chunk_level(chunk));
        }
        if self.index.visibility(IndexEntry::Entity(id)) == Some(Visibility::Ticking)
            && self.ticking.insert(id)
        {
            self.tick_list.push(id);
        }
        if matches!(entity.kind, super::EntityKind::Mob(_)) {
            self.add_navigating(id);
        }
        self.entities.insert(
            id,
            Slot {
                type_id: entity.base.type_id,
                entity: Box::new(entity),
            },
        );
        self.ids.insert(id);
        self.uuids.insert(uuid, id);
        if let Some(parts) = parts {
            self.sync_parts(id, &parts);
        }
        id
    }

    /// The id of the record with UUID `uuid`, if it is in the store (M11d SK-M: the owner
    /// lookup of a pet).
    pub fn id_of_uuid(&self, uuid: u128) -> Option<i32> {
        self.uuids.get(&uuid).copied()
    }

    /// Files the mob `id` as navigating (once).
    pub fn add_navigating(&mut self, id: i32) {
        if !self.navigating.contains(&id) {
            self.navigating.push(id);
        }
    }

    /// Takes the mob `id` off the navigating list (in place).
    pub fn remove_navigating(&mut self, id: i32) {
        self.navigating.retain(|&other| other != id);
    }

    /// The navigating mobs, in insertion order.
    pub fn navigating(&self) -> &[i32] {
        &self.navigating
    }

    /// A stamp of the records' state: it changes with every [`EntityStore::add`],
    /// [`EntityStore::get_mut`] and [`EntityStore::remove`] (conservatively: a mutable borrow
    /// counts as a change), so a caller can skip recomputing something derived from the
    /// records while it stays the same.
    pub fn records_stamp(&self) -> RecordsStamp {
        self.stamp
    }

    fn touch_records(&mut self) {
        self.stamp.changes = self.stamp.changes.wrapping_add(1);
    }

    /// The entity with id `id`.
    pub fn get(&self, id: i32) -> Option<&Entity> {
        self.entities.get(&id).map(|slot| &*slot.entity)
    }

    /// The entity with id `id`, mutable. Call [`EntityStore::moved`] after changing its
    /// position.
    pub fn get_mut(&mut self, id: i32) -> Option<&mut Entity> {
        self.touch_records();
        self.entities.get_mut(&id).map(|slot| &mut *slot.entity)
    }

    /// Removes the entity with id `id` for `reason` (`Entity.setRemoved`): out of the index
    /// and the tick list (in place), its removal recorded on the returned record.
    pub fn remove(&mut self, id: i32, reason: RemovalReason) -> Option<Entity> {
        self.touch_records();
        let mut entity = *self.entities.remove(&id)?.entity;
        self.remove_parts(id);
        self.ids.remove(&id);
        if self.uuids.get(&entity.base.uuid) == Some(&id) {
            self.uuids.remove(&entity.base.uuid);
        }
        if matches!(entity.kind, super::EntityKind::Mob(_)) {
            self.remove_navigating(id);
        }
        entity.base.removal = Some(reason);
        if let super::EntityKind::Mob(mob) = &entity.kind
            && let Some(raider) = mob.species.raider()
            && raider.raid.is_some()
        {
            let departed = DepartedRaider {
                health: mob.living.health,
                patrol_leader: raider.patrol_leader,
            };
            self.departed_raiders.insert(entity.base.uuid, departed);
        }
        self.index.remove(IndexEntry::Entity(id));
        self.leave_tick_list(id);
        self.activation.forget(id);
        Some(entity)
    }

    /// What the raider `uuid` left with, while its raid has not cleaned it up.
    pub fn departed_raider(&self, uuid: u128) -> Option<DepartedRaider> {
        self.departed_raiders.get(&uuid).copied()
    }

    /// [`Self::departed_raider`], forgotten from now on.
    pub fn forget_departed_raider(&mut self, uuid: u128) -> Option<DepartedRaider> {
        self.departed_raiders.remove(&uuid)
    }

    /// `ActivationRange.activateEntities` for this tick: every player's box against every
    /// loaded record (hidden ones are never found), the vertical reach being the level's
    /// `height`.
    pub fn update_activation(&mut self, height: i32) {
        let players: Vec<Aabb> = self.player_boxes.values().copied().collect();
        // Any order: each entity's outcome depends on the players only.
        let candidates: Vec<(i32, i32, Aabb)> = self
            .entities
            .values()
            .map(|slot| &*slot.entity)
            .filter(|e| self.visibility(e.id()).is_some_and(Visibility::is_loaded))
            .map(|e| (e.id(), e.base.type_id, e.bounding_box()))
            .collect();
        let distance = self.activation.simulation_distance();
        self.activation
            .activate(&players, &candidates, distance, height);
    }

    /// `ActivationRange.checkIfActive` for the record `id` (after its `commonTick`); an
    /// unknown id is active.
    pub fn check_activation(&mut self, id: i32) -> Activity {
        match self.get(id) {
            Some(entity) => {
                let facts = ActivationFacts::of_entity(entity);
                self.activation.check(&facts)
            }
            None => Activity::Active,
        }
    }

    /// The entity `id` changed its position: its index entry follows (appended to its new
    /// section's list when the section changed), and its visibility follows its new chunk's
    /// level (D7: moving into a chunk with no loaded slices hides it).
    pub fn moved(&mut self, id: i32) {
        let Some(entity) = self.get(id) else {
            return;
        };
        if let Some(moved) = self.index.moved(IndexEntry::Entity(id), entity.base.pos) {
            if moved.from_chunk != moved.to_chunk {
                self.note_stray(moved.to_chunk, Some(moved.from_chunk), moved.to);
            }
            if moved.from != moved.to {
                self.transition(id, moved.from, moved.to);
            }
        }
    }

    /// Keeps `to` when the chunk, at `level`, is not known to be loaded.
    fn note_stray(&mut self, to: ChunkPos, from: Option<ChunkPos>, level: Visibility) {
        if !(self.index.levels_pushed() && level.is_loaded()) {
            self.strayed.push(Stray { to, from });
        }
    }

    /// Whether [`EntityStore::drain_strayed`] has anything to give.
    pub fn has_strayed(&self) -> bool {
        !self.strayed.is_empty()
    }

    /// The strays since the last call, in order.
    pub fn drain_strayed(&mut self) -> impl Iterator<Item = Stray> + '_ {
        self.strayed.drain(..)
    }

    /// M11c2 MP: files (or re-files) the child hitboxes of multipart parent `parent` after
    /// its tick: each part takes an index entry of its own id at its position, of the
    /// parent's type, and the store keeps its exact box and the parent it routes to. Parts
    /// that left the list are removed. Nothing happens when `parent` is not in the store.
    pub fn sync_parts<const N: usize>(&mut self, parent: i32, list: &PartList<N>) {
        let Some(slot) = self.entities.get(&parent) else {
            return;
        };
        let type_id = slot.type_id;
        let ids: Vec<i32> = list.ids().collect();
        if let Some(old) = self.parts_of.get(&parent).cloned() {
            for id in old {
                if !ids.contains(&id) {
                    self.unfile_part(id);
                }
            }
        }
        for (index, part) in list.parts().iter().enumerate() {
            let entry = PartRef {
                id: part.id,
                parent,
                index: u8::try_from(index).unwrap_or(u8::MAX),
                pos: part.pos,
                bounds: part.bounds,
                head_like: part.takes_full_damage(),
            };
            if self.parts.contains_key(&part.id) {
                let _moved = self.index.moved(IndexEntry::Entity(part.id), part.pos);
            } else {
                self.index
                    .insert_kind(IndexEntry::Entity(part.id), part.pos, (type_id, false));
            }
            self.parts.insert(part.id, entry);
        }
        self.parts_of.insert(parent, ids);
    }

    /// M11c2 MP: removes every child hitbox of multipart parent `parent` from the index and
    /// the registry (the parent left the level).
    pub fn remove_parts(&mut self, parent: i32) {
        if let Some(ids) = self.parts_of.remove(&parent) {
            for id in ids {
                self.parts.remove(&id);
                self.index.remove(IndexEntry::Entity(id));
            }
        }
    }

    /// Takes part `id` out of the index and the registry.
    fn unfile_part(&mut self, id: i32) {
        let Some(part) = self.parts.remove(&id) else {
            return;
        };
        self.index.remove(IndexEntry::Entity(id));
        if let Some(ids) = self.parts_of.get_mut(&part.parent) {
            ids.retain(|other| *other != id);
        }
    }

    /// The child hitbox filed with id `id` (M11c2 MP).
    pub fn part(&self, id: i32) -> Option<PartRef> {
        self.parts.get(&id).copied()
    }

    /// Whether `id` is a child hitbox rather than a record or a player.
    pub fn is_part(&self, id: i32) -> bool {
        self.parts.contains_key(&id)
    }

    /// The record `id` belongs to: itself for a record, its parent for a child hitbox.
    pub fn resolve(&self, id: i32) -> Option<i32> {
        if self.entities.contains_key(&id) {
            Some(id)
        } else {
            self.parts.get(&id).map(|part| part.parent)
        }
    }

    /// The part ids of multipart parent `parent`, in part order.
    pub fn part_ids(&self, parent: i32) -> &[i32] {
        self.parts_of.get(&parent).map_or(&[], Vec::as_slice)
    }

    /// The child hitboxes inside `aabb`, parents in id order and parts in part order
    /// (`ServerLevel.dragonParts`; its hash-map order is not reproduced, P7).
    pub fn parts_in(&self, aabb: &Aabb) -> Vec<PartRef> {
        self.parts_of
            .values()
            .flatten()
            .filter_map(|id| self.parts.get(id))
            .filter(|part| intersects(&part.bounds, aabb))
            .copied()
            .collect()
    }

    /// Routes a hit on `id` to the damage its living parent takes (M11c2 MP): a child hitbox
    /// gives its parent and the part's rule ([`part_damage`]); a hit on the parent itself is
    /// the body's hit (`EnderDragon.hurtServer` always hurts `this.body`), so it keeps its own
    /// id and takes the body's rule. `None` for anything else.
    pub fn part_route(&self, id: i32, damage: f32) -> Option<(i32, f32)> {
        if let Some(part) = self.parts.get(&id) {
            return Some((part.parent, part_damage(part.head_like, damage)));
        }
        if !self.parts_of.contains_key(&id) {
            return None;
        }
        // The body is never head-like, so its rule is the general one.
        Some((id, part_damage(false, damage)))
    }

    /// The tick list, in order (D7).
    pub fn tick_list(&self) -> &[i32] {
        &self.tick_list
    }

    /// Holds the tick of `ids` for the next entity phase(s) until the set is replaced: a
    /// portal traveller waiting for its destination does not tick in the source level (it
    /// stays in the store, tracked and saved as usual). The application sets the set from
    /// its waiting journeys before each phase and clears it after.
    pub fn set_frozen(&mut self, ids: impl IntoIterator<Item = i32>) {
        self.frozen = ids.into_iter().collect();
    }

    /// Whether `id`'s tick is currently held ([`EntityStore::set_frozen`]).
    pub fn is_frozen(&self, id: i32) -> bool {
        self.frozen.contains(&id)
    }

    /// Whether the entity `id` is in the tick list.
    pub fn is_ticking(&self, id: i32) -> bool {
        self.ticking.contains(&id)
    }

    /// The visibility of the entity `id` (its chunk's level).
    pub fn visibility(&self, id: i32) -> Option<Visibility> {
        self.index.visibility(IndexEntry::Entity(id))
    }

    /// Whether a fresh entity `id` is announced (`addFreshEntity`'s `Spawned`): its chunk is
    /// loaded, or the application pushes levels and has not pushed one for its chunk yet (no
    /// entry was there before). The application pushes that level before it pairs the entity,
    /// so an entity spawned into a loaded chunk that held none pairs at once too.
    pub fn announces_spawn(&self, id: i32) -> bool {
        let Some(chunk) = self.index.chunk_of(IndexEntry::Entity(id)) else {
            return false;
        };
        self.index.chunk_level(chunk).is_loaded()
            || (self.index.levels_pushed() && !self.index.level_known(chunk))
    }

    /// Every record, by entity id.
    pub fn iter(&self) -> impl Iterator<Item = &Entity> {
        self.ids.iter().filter_map(|id| self.get(*id))
    }

    /// Every record, in the map's own order (not the entity id order of
    /// [`EntityStore::iter`]): for callers whose result does not depend on the order, so the
    /// per-id lookups of the ordered walk are not paid.
    pub fn values(&self) -> impl Iterator<Item = &Entity> {
        self.entities.values().map(|slot| &*slot.entity)
    }

    /// The number of records.
    pub fn len(&self) -> usize {
        self.entities.len()
    }

    /// Whether the store has no record.
    pub fn is_empty(&self) -> bool {
        self.entities.is_empty()
    }

    /// The spatial index (read only).
    pub const fn index(&self) -> &EntityIndex {
        &self.index
    }

    /// The entries whose box intersects `aabb` and that `predicate` accepts, in the index's
    /// query order (D6), players included. Hidden entities are never found.
    pub fn query(
        &self,
        aabb: &Aabb,
        mut predicate: impl FnMut(IndexEntry) -> bool,
    ) -> Vec<IndexEntry> {
        let mut out = Vec::new();
        self.query_each(aabb, |entry, _| {
            if predicate(entry) {
                out.push(entry);
            }
        });
        out
    }

    /// Visits what [`EntityStore::query`] finds (before any predicate), in the same order, with
    /// the record of each entity entry (`None` for a player proxy), without collecting.
    pub fn query_each(&self, aabb: &Aabb, visit: impl FnMut(IndexEntry, Option<&Entity>)) {
        self.query_each_of(aabb, |_, _| true, visit);
    }

    /// [`EntityStore::query_each`] limited to the entries whose entity type id (and whether
    /// they are a player proxy) `of` accepts, tested before the record is read or its box is
    /// tested (Moonrise's per-class entity lists: a query for one class never touches the
    /// others). Player proxies have the `minecraft:player` type id.
    pub fn query_each_of(
        &self,
        aabb: &Aabb,
        of: impl FnMut(i32, bool) -> bool,
        mut visit: impl FnMut(IndexEntry, Option<&Entity>),
    ) {
        let player_type = player_type_id();
        let of = std::cell::RefCell::new(of);
        let accepts = |kinds: &[(Kind, u32)]| {
            let mut of = of.borrow_mut();
            kinds
                .iter()
                .any(|&(kind, _)| kind == UNKNOWN_KIND || of(kind.0, kind.1))
        };
        self.index
            .for_each_candidate_in(aabb, accepts, |entry| match entry {
                IndexEntry::Entity(id) => {
                    if let Some(slot) = self.entities.get(&id) {
                        if (of.borrow_mut())(slot.type_id, false)
                            && intersects(&slot.entity.bounding_box(), aabb)
                        {
                            visit(entry, Some(&slot.entity));
                        }
                    } else if let Some(part) = self.parts.get(&id)
                        && let Some(parent) = self.entities.get(&part.parent)
                        && intersects(&part.bounds, aabb)
                        && (of.borrow_mut())(parent.type_id, false)
                    {
                        // M11c2 MP: a child hitbox is visited without a record of its own;
                        // its parent's record is the one the caller resolves it to.
                        visit(entry, None);
                    }
                }
                IndexEntry::Player(id) => {
                    if (of.borrow_mut())(player_type, true)
                        && self
                            .player_boxes
                            .get(&id)
                            .is_some_and(|b| intersects(b, aabb))
                    {
                        visit(entry, None);
                    }
                }
            });
    }

    /// The records (not players) whose box intersects `aabb` and that `predicate` accepts,
    /// by id, in query order (`getEntities(except, box, predicate)`), then the child hitboxes
    /// of multipart entities (M11c2 MP, vanilla's `dragonParts` loop: the predicate sees the
    /// parent as their entity and each id resolves to it with [`EntityStore::resolve`]).
    pub fn entities_in(&self, aabb: &Aabb, mut predicate: impl FnMut(&Entity) -> bool) -> Vec<i32> {
        let mut out: Vec<i32> = self
            .query(aabb, |entry| match entry {
                IndexEntry::Entity(id) => self.get(id).is_some_and(&mut predicate),
                IndexEntry::Player(_) => false,
            })
            .into_iter()
            .map(IndexEntry::id)
            .collect();
        for part in self.parts_in(aabb) {
            if let Some(parent) = self.get(part.parent)
                && predicate(parent)
            {
                out.push(part.id);
            }
        }
        out
    }

    /// The players whose box intersects `aabb`, by entity id, in query order.
    pub fn players_in(&self, aabb: &Aabb) -> Vec<i32> {
        self.query(aabb, |entry| matches!(entry, IndexEntry::Player(_)))
            .into_iter()
            .map(IndexEntry::id)
            .collect()
    }

    /// A player joined (or respawned) with `bounding_box`: their proxy is filed (D6).
    pub fn add_player(&mut self, id: i32, bounding_box: Aabb) {
        self.note_player(id);
        self.index.insert_kind(
            IndexEntry::Player(id),
            feet(&bounding_box),
            (player_type_id(), true),
        );
        self.player_boxes.insert(id, bounding_box);
    }

    /// Records that `id` is a player's entity id (before it is made a passenger).
    pub fn note_player(&mut self, id: i32) {
        self.players_seen.insert(id);
    }

    /// `countPlayerPassengers`: the players riding `entity`, directly or through a rider.
    pub fn player_passengers(&self, entity: &Entity) -> usize {
        entity
            .base
            .passenger_ids
            .iter()
            .map(|id| {
                if self.players_seen.contains(id) {
                    1
                } else {
                    self.get(*id)
                        .map_or(0, |rider| self.player_passengers(rider))
                }
            })
            .sum()
    }

    /// Whether `entity` belongs to a stack that carries exactly one player: that player's
    /// data holds the stack and the chunk's record leaves it out (`Entity.shouldBeSaved`).
    pub fn travels_with_player(&self, entity: &Entity) -> bool {
        let mut root = entity;
        while let Some(up) = root.base.vehicle.and_then(|id| self.get(id)) {
            root = up;
        }
        !root.base.passenger_ids.is_empty() && self.player_passengers(root) == 1
    }

    /// A player's accepted move changed their box: their proxy follows (D6).
    pub fn move_player(&mut self, id: i32, bounding_box: Aabb) {
        if self
            .index
            .moved(IndexEntry::Player(id), feet(&bounding_box))
            .is_none()
        {
            self.index.insert_kind(
                IndexEntry::Player(id),
                feet(&bounding_box),
                (player_type_id(), true),
            );
        }
        self.player_boxes.insert(id, bounding_box);
    }

    /// A player left: their proxy goes.
    pub fn remove_player(&mut self, id: i32) {
        self.index.remove(IndexEntry::Player(id));
        self.player_boxes.remove(&id);
    }

    /// The entity ids of the filed player proxies, ascending.
    pub fn player_ids(&self) -> Vec<i32> {
        self.player_boxes.keys().copied().collect()
    }

    /// The level of the chunk at `chunk` changed (pushed by the application's chunk manager:
    /// [`Visibility::Hidden`] when it unloads or has no loaded slices, [`Visibility::Tracked`]
    /// at FULL, [`Visibility::Ticking`] when entity ticking). Its records change visibility in
    /// the chunk's insertion order: those becoming TICKING are appended to the tick list,
    /// those leaving it are removed in place (D7). The first push ends pull mode: records in
    /// chunks never pushed become hidden.
    pub fn set_chunk_level(&mut self, chunk: ChunkPos, level: Visibility) {
        let first_push = !self.index.levels_pushed();
        let (old, entries) = self.index.set_chunk_level(chunk, level);
        self.apply_level(old, level, &entries);
        if first_push {
            for other in self.index.occupied_chunks() {
                if !self.index.level_known(other) {
                    let entries = self.index.entries_in_chunk(other);
                    self.apply_level(Visibility::Ticking, Visibility::Hidden, &entries);
                }
            }
        }
    }

    /// The level of the chunk at `chunk` as the store sees it.
    pub fn chunk_level(&self, chunk: ChunkPos) -> Visibility {
        self.index.chunk_level(chunk)
    }

    /// Whether the application pushes chunk levels (the entity phase no longer pulls them).
    pub const fn levels_pushed(&self) -> bool {
        self.index.levels_pushed()
    }

    /// Pull mode only: refreshes the level of every chunk holding an entry with `level_of`
    /// (the entity phase's lifecycle step, from the world). Does nothing once the application
    /// pushes levels.
    pub fn pull_chunk_levels(&mut self, mut level_of: impl FnMut(ChunkPos) -> Visibility) {
        if self.index.levels_pushed() {
            return;
        }
        for chunk in self.index.occupied_chunks() {
            let level = level_of(chunk);
            let (old, entries) = self.index.pull_chunk_level(chunk, level);
            self.apply_level(old, level, &entries);
        }
    }

    /// The chunks occupied by an entry (record or player proxy), in chunk order.
    pub fn occupied_chunks(&self) -> Vec<ChunkPos> {
        self.index.occupied_chunks()
    }

    /// Sets the level's height so entries above or below it are filed in its edge sections.
    pub fn set_height(&mut self, min_y: i32, height: i32) {
        self.index.set_height(min_y, height);
    }

    /// The records in the chunk at `chunk` (the chunk of their current position), by id, in
    /// the chunk's insertion order: what the application saves with that chunk (D9).
    pub fn entities_in_chunk(&self, chunk: ChunkPos) -> Vec<i32> {
        self.index
            .entries_in_chunk(chunk)
            .into_iter()
            .filter_map(|entry| match entry {
                // M11c2 MP: child hitboxes are not records (they are never saved).
                IndexEntry::Entity(id) if self.entities.contains_key(&id) => Some(id),
                IndexEntry::Entity(_) | IndexEntry::Player(_) => None,
            })
            .collect()
    }

    /// The chunks that hold hidden records (entities that moved into a chunk with no loaded
    /// slices), in chunk order: the application saves them with those chunks (D7).
    pub fn hidden_chunks(&self) -> Vec<ChunkPos> {
        self.index
            .occupied_chunks()
            .into_iter()
            .filter(|&chunk| self.index.chunk_level(chunk) == Visibility::Hidden)
            .filter(|&chunk| !self.entities_in_chunk(chunk).is_empty())
            .collect()
    }

    /// The chunk at `chunk` unloads: its records leave the store (`UNLOADED_TO_CHUNK`) and
    /// are returned in the chunk's insertion order, each vehicle followed by its riders, for
    /// the application to save (D9). The chunk's level is the caller's to push.
    pub fn unload_chunk(&mut self, chunk: ChunkPos) -> Vec<Entity> {
        let mut leaving = Vec::new();
        for id in self.entities_in_chunk(chunk) {
            let Some(entity) = self.get(id) else {
                continue;
            };
            // A rider is saved in its vehicle: it goes when the vehicle does. A stack that
            // travels with its player stays (`ChunkEntitySlices.unload` removes only what it
            // saves).
            let rides = entity
                .base
                .vehicle
                .is_some_and(|vehicle| self.get(vehicle).is_some());
            if !rides && !self.travels_with_player(entity) {
                self.stack_ids(id, &mut leaving);
            }
        }
        leaving
            .into_iter()
            .filter_map(|id| self.remove(id, RemovalReason::UnloadedToChunk))
            .collect()
    }

    /// `id` and every stored rider of it, riders of riders included, wherever they stand
    /// (`getIndirectPassengers`).
    pub fn stack_ids(&self, id: i32, out: &mut Vec<i32>) {
        let Some(entity) = self.get(id) else {
            return;
        };
        out.push(id);
        for &rider in &entity.base.passenger_ids {
            self.stack_ids(rider, out);
        }
    }

    /// The visibility changes of existing records since the last call, in order.
    pub fn take_visibility_changes(&mut self) -> Vec<VisibilityChange> {
        std::mem::take(&mut self.changes)
    }

    /// Resets Spigot's TNT counter (after step 6b′, D18).
    pub fn reset_tnt_counter(&mut self) {
        self.tnt_ticked = 0;
    }

    fn apply_level(&mut self, old: Visibility, new: Visibility, entries: &[IndexEntry]) {
        if old == new {
            return;
        }
        for entry in entries {
            if let IndexEntry::Entity(id) = *entry
                && self.entities.contains_key(&id)
            {
                self.transition(id, old, new);
            }
        }
    }

    fn transition(&mut self, id: i32, from: Visibility, to: Visibility) {
        if from == to {
            return;
        }
        if to == Visibility::Ticking {
            if self.ticking.insert(id) {
                self.tick_list.push(id);
            }
        } else if from == Visibility::Ticking {
            self.leave_tick_list(id);
        }
        self.changes.push(VisibilityChange { id, from, to });
    }

    fn leave_tick_list(&mut self, id: i32) {
        if self.ticking.remove(&id)
            && let Some(i) = self.tick_list.iter().position(|&ticking| ticking == id)
        {
            self.tick_list.remove(i);
        }
    }
}

/// One record of the store, with its entity type id beside the box so type-filtered queries
/// skip the others without reading them.
#[derive(Debug)]
struct Slot {
    /// `entity.base.type_id` (an entity never changes type; a conversion is a new record).
    type_id: i32,
    entity: Box<Entity>,
}

/// The `minecraft:entity_type` id of players (looked up once).
pub fn player_type_id() -> i32 {
    static ID: std::sync::OnceLock<i32> = std::sync::OnceLock::new();
    *ID.get_or_init(|| super::types::type_id("minecraft:player").unwrap_or(-1))
}

/// The bottom centre of a box.
fn feet(aabb: &Aabb) -> Vec3 {
    Vec3::new(
        f64::midpoint(aabb[0], aabb[3]),
        aabb[1],
        f64::midpoint(aabb[2], aabb[5]),
    )
}

fn intersects(a: &Aabb, b: &Aabb) -> bool {
    a[0] < b[3] && a[3] > b[0] && a[1] < b[4] && a[4] > b[1] && a[2] < b[5] && a[5] > b[2]
}
