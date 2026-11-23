//! The entity store (M10 design D5, D7): every simulated and static entity of the level, the
//! tick list and the spatial index, held in [`crate::world::WorldContext::entities`].
//!
//! The tick list is an ordered set: an entity is appended when it becomes TICKING and removed
//! in place when it leaves (D7). Players are not records; the application files them in the
//! index as proxies ([`EntityStore::add_player`], [`EntityStore::move_player`]) with their
//! boxes, so every "first match" query sees them in Moonrise's order (D6).
//!
//! W0 stub: records by id, the tick list in insertion order and the stub index; visibility
//! (HIDDEN / TRACKED / TICKING) and chunk slots come with ES (W1).

use std::collections::BTreeMap;

use plank_data::shapes::Aabb;
use plank_types::Vec3;

use super::index::{EntityIndex, IndexEntry};
use super::{Entity, RemovalReason};

/// The store; see the module documentation.
#[derive(Debug, Default)]
pub struct EntityStore {
    entities: BTreeMap<i32, Entity>,
    /// The tick list, in order (D7).
    tick_list: Vec<i32>,
    index: EntityIndex,
    /// The players' boxes, by entity id (their proxies' exact box test).
    player_boxes: BTreeMap<i32, Aabb>,
    /// Spigot's `max-tnt-per-tick` counter (D18): primed TNT ticked this tick, reset by the
    /// application after step 6b′.
    pub tnt_ticked: u32,
}

impl EntityStore {
    /// An empty store.
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds `entity` (`addFreshEntity` / a load): stored, indexed and appended to the tick
    /// list. Returns its id. A record with the same id is replaced.
    pub fn add(&mut self, entity: Entity) -> i32 {
        let id = entity.id();
        self.index.insert(IndexEntry::Entity(id), entity.base.pos);
        if !self.tick_list.contains(&id) {
            self.tick_list.push(id);
        }
        self.entities.insert(id, entity);
        id
    }

    /// The entity with id `id`.
    pub fn get(&self, id: i32) -> Option<&Entity> {
        self.entities.get(&id)
    }

    /// The entity with id `id`, mutable. Call [`EntityStore::moved`] after changing its
    /// position.
    pub fn get_mut(&mut self, id: i32) -> Option<&mut Entity> {
        self.entities.get_mut(&id)
    }

    /// Removes the entity with id `id` for `reason` (`Entity.setRemoved`): out of the index
    /// and the tick list (in place), its removal recorded on the returned record.
    pub fn remove(&mut self, id: i32, reason: RemovalReason) -> Option<Entity> {
        let mut entity = self.entities.remove(&id)?;
        entity.base.removal = Some(reason);
        self.index.remove(IndexEntry::Entity(id));
        self.tick_list.retain(|&ticking| ticking != id);
        Some(entity)
    }

    /// The entity `id` changed its position: its index entry follows.
    pub fn moved(&mut self, id: i32) {
        if let Some(entity) = self.entities.get(&id) {
            self.index.moved(IndexEntry::Entity(id), entity.base.pos);
        }
    }

    /// The tick list, in order (D7).
    pub fn tick_list(&self) -> &[i32] {
        &self.tick_list
    }

    /// Every record, by entity id.
    pub fn iter(&self) -> impl Iterator<Item = &Entity> {
        self.entities.values()
    }

    /// The number of records.
    pub fn len(&self) -> usize {
        self.entities.len()
    }

    /// Whether the store has no record.
    pub fn is_empty(&self) -> bool {
        self.entities.is_empty()
    }

    /// The entries whose box intersects `aabb` and that `predicate` accepts, in the index's
    /// query order (D6), players included.
    pub fn query(
        &self,
        aabb: &Aabb,
        mut predicate: impl FnMut(IndexEntry) -> bool,
    ) -> Vec<IndexEntry> {
        self.index
            .candidates(aabb)
            .into_iter()
            .filter(|entry| {
                let found = match entry {
                    IndexEntry::Entity(id) => self.entities.get(id).map(Entity::bounding_box),
                    IndexEntry::Player(id) => self.player_boxes.get(id).copied(),
                };
                found.is_some_and(|b| intersects(&b, aabb))
            })
            .filter(|entry| predicate(*entry))
            .collect()
    }

    /// A player joined (or respawned) with `bounding_box`: their proxy is filed (D6).
    pub fn add_player(&mut self, id: i32, bounding_box: Aabb) {
        self.index
            .insert(IndexEntry::Player(id), feet(&bounding_box));
        self.player_boxes.insert(id, bounding_box);
    }

    /// A player's accepted move changed their box: their proxy follows (D6).
    pub fn move_player(&mut self, id: i32, bounding_box: Aabb) {
        self.index
            .moved(IndexEntry::Player(id), feet(&bounding_box));
        self.player_boxes.insert(id, bounding_box);
    }

    /// A player left: their proxy goes.
    pub fn remove_player(&mut self, id: i32) {
        self.index.remove(IndexEntry::Player(id));
        self.player_boxes.remove(&id);
    }

    /// Resets Spigot's TNT counter (after step 6b′, D18).
    pub fn reset_tnt_counter(&mut self) {
        self.tnt_ticked = 0;
    }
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
