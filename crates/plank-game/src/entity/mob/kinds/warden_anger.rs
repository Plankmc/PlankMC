//! `AngerManagement` and `AngerLevel` (M11c2 WD): the warden's anger table.
//!
//! Vanilla keeps an `Object2IntOpenHashMap<Entity>` of live suspects, an
//! `Object2IntOpenHashMap<UUID>` of anger whose entity is not in the level (saved, converted
//! back when it returns) and a list of suspects sorted by [`AngerLevel`] preference. Plank
//! keeps the suspects as a list of [`Suspect`]s (entity, UUID, anger) because a save has no
//! level to ask the UUID from; the sorted `suspects` list holds the same entities in
//! vanilla's order.
//!
//! Every anger tick (every 20 game ticks, from the warden's `customServerAiStep`) a suspect
//! anger decays by 1 while it is above 1 and its entity is still valid and in the level;
//! otherwise it is dropped (its anger moved to the UUID table when the entity merely left).
//! `increase` clamps the live anger to 150 before adding a saved UUID anger, exactly as
//! vanilla does (so a returning suspect can start above 150).

use crate::entity::EntityRef;
use crate::world::BlockWorld;

/// `AngerManagement.CONVERSION_DELAY`.
pub const CONVERSION_DELAY: i32 = 2;
/// `AngerManagement.MAX_ANGER`.
pub const MAX_ANGER: i32 = 150;

/// `AngerLevel`: the three levels by minimum anger (calm 0, agitated 40, angry 80).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum AngerLevel {
    /// `CALM`.
    #[default]
    Calm,
    /// `AGITATED`.
    Agitated,
    /// `ANGRY`.
    Angry,
}

impl AngerLevel {
    /// `byAnger(anger)`: the level with the highest minimum anger the value reaches.
    pub const fn by_anger(anger: i32) -> Self {
        if anger >= Self::Angry.minimum_anger() {
            Self::Angry
        } else if anger >= Self::Agitated.minimum_anger() {
            Self::Agitated
        } else {
            Self::Calm
        }
    }

    /// `getMinimumAnger`.
    pub const fn minimum_anger(self) -> i32 {
        match self {
            Self::Calm => 0,
            Self::Agitated => 40,
            Self::Angry => 80,
        }
    }

    /// `isAngry`.
    pub const fn is_angry(self) -> bool {
        matches!(self, Self::Angry)
    }

    /// `getAmbientSound`.
    pub fn ambient_sound(self) -> Option<u32> {
        let name = match self {
            Self::Calm => "minecraft:entity.warden.ambient",
            Self::Agitated => "minecraft:entity.warden.agitated",
            Self::Angry => "minecraft:entity.warden.angry",
        };
        super::super::sounds::sound_id(name)
    }

    /// `getListeningSound`.
    pub fn listening_sound(self) -> Option<u32> {
        let name = match self {
            Self::Calm => "minecraft:entity.warden.listening",
            Self::Agitated | Self::Angry => "minecraft:entity.warden.listening_angry",
        };
        super::super::sounds::sound_id(name)
    }
}

/// One live suspect: the entity, its UUID (for the save) and its anger.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Suspect {
    /// The entity.
    pub entity: EntityRef,
    /// `Entity.getUUID`.
    pub uuid: u128,
    /// The anger at it.
    pub anger: i32,
}

/// One entity's anger table (`AngerManagement`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AngerManagement {
    /// `conversionDelay` (vanilla draws it 0..=2 from an unseeded thread-local random at
    /// construction; Plank starts at 0, which only shifts a returning suspect's conversion).
    pub conversion_delay: i32,
    /// `highestAnger`, refreshed by the sort.
    pub highest_anger: i32,
    /// `suspects`, in the sort's order.
    pub suspects: Vec<EntityRef>,
    /// `angerBySuspect` with the UUIDs.
    pub table: Vec<Suspect>,
    /// `angerByUuid` as (uuid, anger) pairs.
    pub anger_by_uuid: Vec<(u128, i32)>,
}

impl AngerManagement {
    /// `new AngerManagement(filter, angerByUuid)`.
    pub fn new(anger_by_uuid: Vec<(u128, i32)>) -> Self {
        Self {
            conversion_delay: 0,
            highest_anger: 0,
            suspects: Vec::new(),
            table: Vec::new(),
            anger_by_uuid,
        }
    }

    /// The anger of `entity`, 0 when it is not a suspect.
    pub fn anger_of(&self, entity: EntityRef) -> i32 {
        self.table
            .iter()
            .find(|s| s.entity == entity)
            .map_or(0, |s| s.anger)
    }

    fn put(&mut self, entity: EntityRef, uuid: u128, anger: i32) {
        match self.table.iter_mut().find(|s| s.entity == entity) {
            Some(suspect) => {
                suspect.anger = anger;
                if uuid != 0 {
                    suspect.uuid = uuid;
                }
            }
            None => self.table.push(Suspect {
                entity,
                uuid,
                anger,
            }),
        }
    }

    fn remove(&mut self, entity: EntityRef) -> i32 {
        match self.table.iter().position(|s| s.entity == entity) {
            Some(index) => self.table.remove(index).anger,
            None => 0,
        }
    }

    fn remove_uuid(&mut self, uuid: u128) -> i32 {
        match self.anger_by_uuid.iter().position(|(u, _)| *u == uuid) {
            Some(index) => self.anger_by_uuid.remove(index).1,
            None => 0,
        }
    }

    /// `createUuidAngerPairs`: the live suspects then the UUID table.
    pub fn uuid_anger_pairs(&self) -> Vec<(u128, i32)> {
        let mut pairs: Vec<(u128, i32)> = self
            .suspects
            .iter()
            .map(|&entity| {
                let suspect = self.table.iter().find(|s| s.entity == entity);
                match suspect {
                    Some(suspect) => (suspect.uuid, suspect.anger),
                    None => (0, 0),
                }
            })
            .collect();
        pairs.extend(self.anger_by_uuid.iter().copied());
        pairs
    }

    /// The saved form (`AngerManagement.codec`): `{suspects: [{uuid: [I;a,b,c,d], anger}]}`,
    /// an empty compound when nothing is a suspect.
    pub fn encode(&self, out: &mut plank_nbt::Compound) {
        let mut anger = plank_nbt::Compound::new();
        let pairs = self.uuid_anger_pairs();
        if !pairs.is_empty() {
            let suspects: Vec<plank_nbt::Tag> = pairs
                .into_iter()
                .map(|(uuid, anger_value)| {
                    let mut entry = plank_nbt::Compound::new();
                    entry.insert("uuid", crate::entity::item::uuid_tag(uuid));
                    entry.insert("anger", anger_value);
                    plank_nbt::Tag::Compound(entry)
                })
                .collect();
            anger.insert("suspects", plank_nbt::Tag::List(suspects));
        }
        out.insert("anger", plank_nbt::Tag::Compound(anger));
    }

    /// Reads [`AngerManagement::encode`]; an absent or malformed `anger` is an empty table.
    pub fn decode(nbt: &plank_nbt::Compound) -> Self {
        let mut serialized = Vec::new();
        if let Some(plank_nbt::Tag::Compound(anger)) = nbt.get("anger")
            && let Some(plank_nbt::Tag::List(suspects)) = anger.get("suspects")
        {
            for suspect in suspects {
                let plank_nbt::Tag::Compound(suspect) = suspect else {
                    continue;
                };
                let uuid = match suspect.get("uuid") {
                    Some(plank_nbt::Tag::IntArray(ints)) => uuid_from_ints(ints),
                    _ => None,
                };
                if let (Some(uuid), Some(anger)) = (uuid, suspect.int("anger")) {
                    serialized.push((uuid, anger));
                }
            }
        }
        Self::new(serialized)
    }

    /// `tick(level, validEntity)` of the warden `id`.
    pub fn tick(&mut self, world: &mut dyn BlockWorld, id: i32) {
        self.conversion_delay -= 1;
        if self.conversion_delay <= 0 {
            self.convert_from_uuids(world);
            self.conversion_delay = CONVERSION_DELAY;
        }

        for (_, anger) in &mut self.anger_by_uuid {
            *anger -= 1;
        }
        self.anger_by_uuid.retain(|(_, anger)| *anger > 1);

        let snapshot = self.table.clone();
        for suspect in snapshot {
            let valid = super::warden::can_target_entity(world, id, suspect.entity);
            let removal = entity_removal_reason(world, suspect.entity);
            if suspect.anger > 1 && valid && removal.is_none() {
                self.put(suspect.entity, suspect.uuid, suspect.anger - 1);
            } else {
                self.suspects.retain(|e| *e != suspect.entity);
                self.remove(suspect.entity);
                if suspect.anger > 1 && removal.is_some() {
                    match self
                        .anger_by_uuid
                        .iter_mut()
                        .find(|(u, _)| *u == suspect.uuid)
                    {
                        Some((_, value)) => *value = suspect.anger - 1,
                        None => self.anger_by_uuid.push((suspect.uuid, suspect.anger - 1)),
                    }
                }
            }
        }

        self.sort();
    }

    /// `convertFromUuids(level)`: a UUID whose entity is in the level becomes a suspect.
    fn convert_from_uuids(&mut self, world: &mut dyn BlockWorld) {
        let pending: Vec<(u128, i32)> = self.anger_by_uuid.clone();
        for (uuid, anger) in pending {
            if let Some(entity) = entity_by_uuid(world, uuid) {
                self.put(entity, uuid, anger);
                self.suspects.push(entity);
                self.remove_uuid(uuid);
            }
        }
    }

    /// `sortAndUpdateHighestAnger`: sorts the suspects and refreshes the highest anger.
    fn sort(&mut self) {
        let table = self.table.clone();
        let anger = |entity: EntityRef| {
            table
                .iter()
                .find(|s| s.entity == entity)
                .map_or(0, |s| s.anger)
        };
        self.suspects.sort_by(|a, b| {
            if a == b {
                return std::cmp::Ordering::Equal;
            }
            let (anger1, anger2) = (anger(*a), anger(*b));
            let angry1 = AngerLevel::by_anger(anger1).is_angry();
            let angry2 = AngerLevel::by_anger(anger2).is_angry();
            if angry1 != angry2 {
                return if angry1 {
                    std::cmp::Ordering::Less
                } else {
                    std::cmp::Ordering::Greater
                };
            }
            let player1 = matches!(a, EntityRef::Player(_));
            let player2 = matches!(b, EntityRef::Player(_));
            if player1 != player2 {
                return if player1 {
                    std::cmp::Ordering::Less
                } else {
                    std::cmp::Ordering::Greater
                };
            }
            anger2.cmp(&anger1)
        });
        self.highest_anger = self
            .suspects
            .iter()
            .map(|&entity| anger(entity))
            .max()
            .unwrap_or(0);
    }

    /// `increaseAnger(entity, increment)`: the clamped live anger (a new suspect first takes
    /// its saved UUID anger, unclamped), then the highest anger refresh. Returns the new
    /// anger.
    pub fn increase_anger(
        &mut self,
        suspect: EntityRef,
        suspect_uuid: u128,
        added_anger: i32,
    ) -> i32 {
        let first_time_seen = !self.table.iter().any(|entry| entry.entity == suspect);
        let live_anger =
            if let Some(slot) = self.table.iter().position(|entry| entry.entity == suspect) {
                let entry = &mut self.table[slot];
                entry.anger = (entry.anger + added_anger).min(MAX_ANGER);
                entry.anger
            } else {
                let fresh_anger = added_anger.min(MAX_ANGER);
                self.table.push(Suspect {
                    entity: suspect,
                    uuid: suspect_uuid,
                    anger: fresh_anger,
                });
                fresh_anger
            };
        let mut total_anger = live_anger;
        if first_time_seen {
            // Its saved anger joins on top of the clamped live anger.
            let saved_anger = self.remove_uuid(suspect_uuid);
            total_anger += saved_anger;
            self.put(suspect, suspect_uuid, total_anger);
            self.suspects.push(suspect);
        }
        // Vanilla sorts after every increase (`sortAndUpdateHighestAnger`), so the active
        // entity is the top suspect at once, not only after the next anger tick.
        self.sort();
        total_anger
    }

    /// `clearAnger(entity)`.
    pub fn clear_anger(&mut self, entity: EntityRef) {
        self.remove(entity);
        self.suspects.retain(|e| *e != entity);
        self.sort();
    }

    /// `getActiveAnger(currentTarget)`: the highest anger with no target, else the target's.
    pub fn get_active_anger(&self, current_target: Option<EntityRef>) -> i32 {
        match current_target {
            None => self.highest_anger,
            Some(target) => self.anger_of(target),
        }
    }

    /// `getActiveEntity`: the first suspect (in sorted order) that passes the warden's
    /// target filter.
    pub fn get_active_entity(&self, world: &mut dyn BlockWorld, id: i32) -> Option<EntityRef> {
        self.suspects
            .iter()
            .copied()
            .find(|&entity| super::warden::can_target_entity(world, id, entity))
    }
}

/// `UUIDUtil` of four ints, most significant first (the item NBT helper).
fn uuid_from_ints(ints: &[i32]) -> Option<u128> {
    let [a, b, c, d] = ints else {
        return None;
    };
    let part = |value: i32| u128::from(value.cast_unsigned());
    Some((part(*a) << 96) | (part(*b) << 64) | (part(*c) << 32) | part(*d))
}

/// The entity's UUID (`Entity.getUUID`) from the level.
pub fn uuid_of(world: &dyn BlockWorld, entity: EntityRef) -> Option<u128> {
    match entity {
        EntityRef::Player(id) => world
            .players()
            .iter()
            .find(|player| player.entity_id == id)
            .map(|player| player.uuid),
        EntityRef::Stored(id) => world.context_ref().entities.get(id).map(|e| e.base.uuid),
    }
}

/// `ServerLevel.getEntity(uuid)`: a player of the level, else a stored entity.
pub fn entity_by_uuid(world: &dyn BlockWorld, uuid: u128) -> Option<EntityRef> {
    if let Some(player) = world.players().iter().find(|player| player.uuid == uuid) {
        return Some(EntityRef::Player(player.entity_id));
    }
    world
        .context_ref()
        .entities
        .iter()
        .find(|entity| entity.base.uuid == uuid)
        .map(|entity| EntityRef::Stored(entity.base.id))
}

/// `Entity.getRemovalReason`: `Some` once the entity left the level (Plank cannot tell an
/// unloaded entity from a dead one here; both read as removed).
pub fn entity_removal_reason(
    world: &dyn BlockWorld,
    entity: EntityRef,
) -> Option<crate::entity::RemovalReason> {
    match entity {
        EntityRef::Player(id) => {
            if world.players().iter().any(|player| player.entity_id == id) {
                None
            } else {
                Some(crate::entity::RemovalReason::Discarded)
            }
        }
        EntityRef::Stored(id) => world
            .context_ref()
            .entities
            .get(id)
            .map_or(Some(crate::entity::RemovalReason::Discarded), |e| {
                e.base.removal
            }),
    }
}
