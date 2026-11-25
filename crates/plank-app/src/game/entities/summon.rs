//! `/summon`'s spawn (M10 design D43): the kind codec or a static record from the type and
//! the optional NBT, refused for non-summonable types, added to the store and paired at once.
//!
//! Vanilla's `SummonCommand.createEntity`: the position must be in the spawnable bounds; the
//! NBT gets the type's `id` and goes through the entity codecs (`EntityType.loadEntityRecursive`)
//! with the command's position written over its `Pos` (`snapTo`, the rotation kept); a taken
//! UUID refuses the summon. Every simulated kind (an item needs a non-empty `Item` and a loaded
//! chunk; M10b's projectiles and area effect clouds through their codecs) and the static
//! kinds (D41) go to the entity store; types Plank does not simulate yet (mobs) are refused
//! with `commands.summon.failed`.

use plank_data::entities::{entity_type_id, entity_type_named};
use plank_game::entity::nbt::{self, Decoded};
use plank_game::entity::static_entity::{StaticEntity, StaticKind};
use plank_game::entity::{Entity, EntityBase, EntityKind};
use plank_nbt::{Compound, Tag};
use plank_types::{BlockPos, Vec3};
use uuid::Uuid;

use super::super::ServerState;

/// Why a summon failed (`commands.summon.failed`, `.uuid`, `.invalidPosition`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SummonError {
    /// The type cannot be summoned (or is not simulated yet).
    Failed,
    /// The UUID is taken.
    DuplicateUuid,
    /// The position is outside the world.
    InvalidPosition,
}

/// `Level.isInSpawnableBounds`: inside ±30 000 000 laterally and ±20 000 000 vertically.
fn in_spawnable_bounds(pos: BlockPos) -> bool {
    (-20_000_000..20_000_000).contains(&pos.y)
        && (-30_000_000..30_000_000).contains(&pos.x)
        && (-30_000_000..30_000_000).contains(&pos.z)
}

/// `BlockPos.containing`.
#[allow(clippy::cast_possible_truncation)] // saturating, like Java's `Mth.floor`
fn containing(pos: Vec3) -> BlockPos {
    BlockPos::new(
        pos.x.floor() as i32,
        pos.y.floor() as i32,
        pos.z.floor() as i32,
    )
}

/// The static kinds (D41): frames, paintings, armor stands, minecarts, boats, end crystals,
/// leash knots ([`StaticKind::of_class`]; other decorations, such as mannequins, are not).
fn is_static(class: &str) -> bool {
    StaticKind::of_class(class).is_some()
}

fn doubles(v: Vec3) -> Tag {
    Tag::List(vec![Tag::Double(v.x), Tag::Double(v.y), Tag::Double(v.z)])
}

/// The `UUID` int array of `uuid` (most significant word first).
fn uuid_tag(uuid: u128) -> Tag {
    let bytes = uuid.to_be_bytes();
    Tag::IntArray(
        bytes
            .as_chunks::<4>()
            .0
            .iter()
            .map(|w| i32::from_be_bytes(*w))
            .collect(),
    )
}

/// The `UUID` of a stored compound (four ints), if any.
fn stored_uuid(raw: &Compound) -> Option<u128> {
    match raw.get("UUID") {
        Some(Tag::IntArray(words)) if words.len() == 4 => Some(
            words
                .iter()
                .fold(0_u128, |acc, w| (acc << 32) | u128::from(w.cast_unsigned())),
        ),
        _ => None,
    }
}

impl ServerState {
    /// Summons an entity of type `type_name` at `pos` with `nbt`; its entity id.
    pub(crate) fn summon_entity(
        &mut self,
        type_name: &str,
        pos: Vec3,
        nbt: Option<&Compound>,
    ) -> Result<i32, SummonError> {
        if !in_spawnable_bounds(containing(pos)) {
            return Err(SummonError::InvalidPosition);
        }
        let info = entity_type_named(type_name).ok_or(SummonError::Failed)?;
        let type_id = entity_type_id(type_name).ok_or(SummonError::Failed)?;
        if !info.summonable {
            return Err(SummonError::Failed);
        }
        let mut tag = nbt.cloned().unwrap_or_default();
        tag.insert("id", Tag::String(type_name.to_owned()));
        tag.insert("Pos", doubles(pos));
        if info.class == "item.ItemEntity" {
            return self.summon_item(&tag, pos);
        }
        let mut entity = match nbt::decode(&tag) {
            Decoded::Record(record) => {
                let mut entity = *record;
                // A static record keeps its compound as its disk form: a summon without a
                // UUID gets one there too.
                if let EntityKind::Static(stored) = &mut entity.kind
                    && entity.base.uuid == 0
                {
                    entity.base.uuid = Uuid::new_v4().as_u128();
                    stored.raw.insert("UUID", uuid_tag(entity.base.uuid));
                }
                entity
            }
            Decoded::Opaque(mut raw) if is_static(info.class) => {
                let mut base =
                    EntityBase::new(0, 0, i32::from(type_id), pos, info.width, info.height);
                base.uuid = stored_uuid(&raw).unwrap_or(0);
                if base.uuid == 0 {
                    base.uuid = Uuid::new_v4().as_u128();
                    raw.insert("UUID", uuid_tag(base.uuid));
                }
                Entity {
                    base,
                    kind: EntityKind::Static(StaticEntity { raw }),
                }
            }
            Decoded::Opaque(_) => return Err(SummonError::Failed),
        };
        // `snapTo`: the command's position, the rotation kept.
        entity.base.pos = pos;
        entity.base.old_pos = pos;
        if entity.base.uuid != 0 && self.uuid_in_use(entity.base.uuid) {
            return Err(SummonError::DuplicateUuid);
        }
        let id = self.add_store_entity(entity);
        self.refresh_store_records();
        Ok(id)
    }

    /// An item for `/summon`: decoded with the item codec, at `pos`, in a loaded chunk, paired
    /// at once; its stack data goes out again with its first update (D8).
    fn summon_item(&mut self, tag: &Compound, pos: Vec3) -> Result<i32, SummonError> {
        let Decoded::Record(record) = nbt::decode(tag) else {
            return Err(SummonError::Failed);
        };
        let mut entity = *record;
        if self.world.chunks.get(containing(pos).chunk()).is_none() {
            return Err(SummonError::Failed);
        }
        entity.base.pos = pos;
        entity.base.old_pos = pos;
        if entity.base.uuid != 0 && self.uuid_in_use(entity.base.uuid) {
            return Err(SummonError::DuplicateUuid);
        }
        if let EntityKind::Item(item) = &mut entity.kind {
            item.data_dirty = true;
        }
        let id = self.add_store_entity(entity);
        self.refresh_store_records();
        Ok(id)
    }
}
