//! `/summon`'s spawn (M10 design D43): the kind codec or a static record from the type and
//! the optional NBT, refused for non-summonable types, added to the store and paired at once.
//!
//! Vanilla's `SummonCommand.createEntity`: the position must be in the spawnable bounds; the
//! NBT gets the type's `id` and goes through the entity codecs (`EntityType.loadEntityRecursive`)
//! with the command's position written over its `Pos` (`snapTo`, the rotation kept); a taken
//! UUID refuses the summon. Every simulated kind (an item needs a non-empty `Item` and a loaded
//! chunk; M10b's projectiles and area effect clouds through their codecs) and the static
//! kinds (D41) go to the entity store; types Plank does not simulate yet (mobs outside M11a's
//! six) are refused with `commands.summon.failed`.
//!
//! M11a (design §5 TK): a simulated mob is decoded with its constructor draws from the
//! level's entity random (design D5), runs `finalizeSpawn` (reason `COMMAND`) only when the
//! command gave no NBT, and is added through the `entity.spawn` hook
//! (`tryAddFreshEntityWithPassengers`: a cancelled spawn fails like a taken UUID). A summon
//! plays no ambient sound. Every UUID the summon draws comes from the entity random too
//! (design D1).

use plank_data::entities::{entity_type_id, entity_type_named};
use plank_game::blocks::support::collision_shape;
use plank_game::entity::mob::Mob;
use plank_game::entity::mob::spawn::{self as mob_spawn, SpawnGroupData};
use plank_game::entity::mob::species::Species;
use plank_game::entity::nbt::{self, Decoded};
use plank_game::entity::static_entity::{StaticEntity, StaticKind};
use plank_game::entity::{Entity, EntityBase, EntityKind};
use plank_game::hooks::SpawnReason;
use plank_game::interaction::place_context::Hand;
use plank_game::loot::random::RandomSource;
use plank_game::util::uuid::insecure_uuid;
use plank_game::world::BlockWorld;
use plank_items::ItemStack;
use plank_items::components::{ComponentType, ComponentValue};
use plank_nbt::{Compound, Tag};
use plank_ports::ConnectionId;
use plank_types::{BlockPos, GameMode, Vec3};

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

/// The inventory index of the off-hand slot.
const OFF_HAND_INDEX: usize = 40;

/// The entity type a spawn egg spawns (`SpawnEggItem.getType`): its `entity_data` type, else
/// the type its item is named after (`minecraft:<type>_spawn_egg`); `None` for any other item.
pub(crate) fn spawn_egg_type(stack: &ItemStack) -> Option<i32> {
    let name = stack.item().name();
    let path = name
        .strip_prefix("minecraft:")?
        .strip_suffix("_spawn_egg")?;
    if let Some(ComponentValue::EntityData(data)) = stack.get(ComponentType::ENTITY_DATA) {
        return i32::try_from(data.kind.id()).ok();
    }
    entity_type_id(&format!("minecraft:{path}")).map(i32::from)
}

/// `setBaby(true)`: an ageable mob's age becomes −24000, a zombie's baby flag is set; false
/// for a mob that cannot be a baby.
fn make_baby(mob: &mut Mob) -> bool {
    match &mut mob.species {
        Species::Zombie(data) | Species::Husk(data) => {
            data.baby = true;
            true
        }
        _ => match &mut mob.mob.ageable {
            Some(ageable) => {
                ageable.age = -24_000;
                true
            }
            None => false,
        },
    }
}

/// `Mth.wrapDegrees` for a float.
fn wrap_degrees(degrees: f32) -> f32 {
    let mut wrapped = degrees % 360.0;
    if wrapped >= 180.0 {
        wrapped -= 360.0;
    }
    if wrapped < -180.0 {
        wrapped += 360.0;
    }
    wrapped
}

/// `EntityType.getYOffset`: with the entity's box one block above `spawn_pos`, `1 +` its
/// move down (at most 1, or 2 when `moved_up`) onto the collision boxes of `spawn_pos` (and
/// the block below it when `moved_up`) under its box.
fn egg_y_offset(
    world: &dyn BlockWorld,
    spawn_pos: BlockPos,
    moved_up: bool,
    entity: &Entity,
) -> f64 {
    let half = f64::from(entity.base.width) / 2.0;
    let (x, z) = (f64::from(spawn_pos.x) + 0.5, f64::from(spawn_pos.z) + 0.5);
    let bottom = f64::from(spawn_pos.y) + 1.0;
    let reach: f64 = if moved_up { 2.0 } else { 1.0 };
    let mut movement = -reach;
    let blocks = if moved_up {
        vec![
            spawn_pos,
            BlockPos::new(spawn_pos.x, spawn_pos.y - 1, spawn_pos.z),
        ]
    } else {
        vec![spawn_pos]
    };
    for block in blocks {
        let (bx, by, bz) = (f64::from(block.x), f64::from(block.y), f64::from(block.z));
        for shape in collision_shape(world.state(block)) {
            let overlaps = shape[0] + bx < x + half
                && shape[3] + bx > x - half
                && shape[2] + bz < z + half
                && shape[5] + bz > z - half;
            let top = shape[4] + by;
            if overlaps && top <= bottom + 1.0E-7 {
                movement = movement.max(top - bottom);
            }
        }
    }
    1.0 + movement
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
        let decoded = nbt::decode_with(&tag, &mut self.block_changes.context.entity_random);
        let mut entity = match decoded {
            Decoded::Record(record) if matches!(record.kind, EntityKind::Mob(_)) => {
                return self.summon_mob(*record, pos, nbt.is_none());
            }
            Decoded::Record(record) => {
                let mut entity = *record;
                // A static record keeps its compound as its disk form: a summon without a
                // UUID gets one there too.
                if let EntityKind::Static(stored) = &mut entity.kind
                    && entity.base.uuid == 0
                {
                    entity.base.uuid = insecure_uuid(&mut self.block_changes.context.entity_random);
                    stored.raw.insert("UUID", uuid_tag(entity.base.uuid));
                }
                entity
            }
            Decoded::Opaque(mut raw) if is_static(info.class) => {
                let mut base =
                    EntityBase::new(0, 0, i32::from(type_id), pos, info.width, info.height);
                base.uuid = stored_uuid(&raw).unwrap_or(0);
                if base.uuid == 0 {
                    base.uuid = insecure_uuid(&mut self.block_changes.context.entity_random);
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

    /// A simulated mob for `/summon` (see the module documentation): at `pos` (its rotation
    /// kept), finalized when `finalize` (no NBT given), added through the `entity.spawn` hook
    /// and paired at once.
    fn summon_mob(
        &mut self,
        mut entity: Entity,
        pos: Vec3,
        finalize: bool,
    ) -> Result<i32, SummonError> {
        entity.base.pos = pos;
        entity.base.old_pos = pos;
        if entity.base.uuid != 0 && self.uuid_in_use(entity.base.uuid) {
            return Err(SummonError::DuplicateUuid);
        }
        // M11b (design D11): `loadEntityRecursive`'s simulated passengers, made right after
        // the vehicle (their constructor draws), at the command's position.
        let mut riders =
            nbt::take_passenger_records(&mut entity, &mut self.block_changes.context.entity_random);
        let added = {
            let mut world = self.level_blocks();
            entity.base.id = world.context().entity_ids.next();
            for rider in &mut riders {
                rider.base.id = world.context().entity_ids.next();
                rider.base.pos = pos;
                rider.base.old_pos = pos;
                plank_game::entity::mount::link(rider, &mut entity);
            }
            if finalize {
                let mut group = SpawnGroupData::default();
                mob_spawn::finalize_spawn(
                    &mut world,
                    &mut entity,
                    SpawnReason::Command,
                    &mut group,
                );
            }
            let added = mob_spawn::add_mob(&mut world, entity, SpawnReason::Command);
            // `addFreshEntityWithPassengers`: a refused vehicle leaves its riders out too.
            if added.is_some() {
                for rider in riders {
                    if matches!(rider.kind, EntityKind::Mob(_)) {
                        mob_spawn::add_mob(&mut world, rider, SpawnReason::Command);
                    } else {
                        plank_game::entity::add_fresh_entity(&mut world, rider);
                    }
                }
            }
            added
        };
        self.push_chunk_levels();
        self.drain_entity_events();
        added.ok_or(SummonError::DuplicateUuid)
    }

    /// M11a: `SpawnEggItem.useOn`'s spawn (`EntityType.spawn` with `tryMoveDown`): the mob of
    /// type `type_id` at the centre of `spawn_pos`, moved down onto what it stands on
    /// (`getYOffset`, looking one block further down when `moved_up`), its yaw from the level
    /// random, finalized for `SPAWNER_EGG`, added through the `entity.spawn` hook, then its
    /// ambient sound; its events go out at once. `None` when nothing was added (a type that is
    /// not a simulated mob, a cancelled spawn).
    pub(crate) fn spawn_from_egg(
        &mut self,
        type_id: i32,
        spawn_pos: BlockPos,
        moved_up: bool,
    ) -> Option<i32> {
        let mut world = self.level_blocks();
        let center = Vec3::new(
            f64::from(spawn_pos.x) + 0.5,
            f64::from(spawn_pos.y),
            f64::from(spawn_pos.z) + 0.5,
        );
        let mut entity = mob_spawn::create(&mut world, type_id, center);
        if !matches!(entity.kind, EntityKind::Mob(_)) {
            return None;
        }
        let y_offset = egg_y_offset(&world, spawn_pos, moved_up, &entity);
        let pos = Vec3::new(center.x, center.y + y_offset, center.z);
        let yaw = wrap_degrees(world.context().random.next_float() * 360.0);
        entity.base.pos = pos;
        entity.base.old_pos = pos;
        entity.base.yaw = yaw;
        entity.base.old_yaw = yaw;
        entity.base.pitch = 0.0;
        if let EntityKind::Mob(mob) = &mut entity.kind {
            mob.mob.body.head_yaw = yaw;
            mob.mob.body.body_yaw = yaw;
        }
        let mut group = SpawnGroupData::default();
        mob_spawn::finalize_spawn(&mut world, &mut entity, SpawnReason::SpawnerEgg, &mut group);
        let added = mob_spawn::add_mob(&mut world, entity, SpawnReason::SpawnerEgg);
        if let Some(id) = added {
            mob_spawn::play_ambient_sound(&mut world, id);
        }
        drop(world);
        self.push_chunk_levels();
        self.drain_entity_events();
        added
    }

    /// M11a: `SpawnEggItem.spawnOffspringFromSpawnEgg` for the mob `parent` of the egg's own
    /// type: a new mob of its type (an ageable parent's offspring) made a baby at the parent's
    /// position with no rotation, added for `SPAWNER_EGG`, and the egg consumed from `hand`
    /// unless the player has infinite materials. `None` when no baby was added.
    pub(crate) fn spawn_egg_offspring(
        &mut self,
        connection: ConnectionId,
        parent: i32,
        hand: Hand,
    ) -> Option<i32> {
        let (type_id, pos) = {
            let parent = self.block_changes.context.entities.get(parent)?;
            (parent.base.type_id, parent.base.pos)
        };
        let added = {
            let mut world = self.level_blocks();
            let mut entity = mob_spawn::create(&mut world, type_id, pos);
            let EntityKind::Mob(mob) = &mut entity.kind else {
                return None;
            };
            if !make_baby(mob) {
                return None;
            }
            let (width, height, _) =
                plank_game::entity::mob::dimensions(type_id, &mob.species, true);
            entity.base.width = width;
            entity.base.height = height;
            entity.base.yaw = 0.0;
            entity.base.old_yaw = 0.0;
            entity.base.pitch = 0.0;
            if let EntityKind::Mob(mob) = &mut entity.kind {
                mob.mob.body.head_yaw = 0.0;
                mob.mob.body.body_yaw = 0.0;
            }
            mob_spawn::sync_data(&mut entity);
            mob_spawn::add_mob(&mut world, entity, SpawnReason::SpawnerEgg)
        };
        self.push_chunk_levels();
        self.drain_entity_events();
        if added.is_some() {
            self.consume_hand_item(connection, hand);
        }
        added
    }

    /// `ItemStack.consume(1, player)` on `connection`'s `hand`: one item fewer, unless the
    /// player has infinite materials (creative).
    pub(crate) fn consume_hand_item(&mut self, connection: ConnectionId, hand: Hand) {
        let Some(player) = self.players.get_mut(&connection) else {
            return;
        };
        if player.game_mode() == GameMode::Creative {
            return;
        }
        let mut stack = match hand {
            Hand::Main => player.main_hand_stack(),
            Hand::Off => player.off_hand_stack(),
        };
        stack.shrink(1);
        let items = &mut player.inventory_mut().items;
        match hand {
            Hand::Main => {
                items.set_main_hand(stack);
            }
            Hand::Off => {
                if !items.off_hand().is_locked() {
                    items.set_stack(OFF_HAND_INDEX, stack);
                }
            }
        }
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
