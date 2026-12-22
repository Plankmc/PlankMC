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
use plank_game::entity::mob::Mob;
use plank_game::entity::mob::egg_config;
use plank_game::entity::mob::spawn::{self as mob_spawn, SpawnGroupData};
use plank_game::entity::mob::species::Species;
use plank_game::entity::nbt::{self, Decoded};
use plank_game::entity::static_entity::{StaticEntity, StaticKind};
use plank_game::entity::{Entity, EntityBase, EntityKind};
use plank_game::hooks::SpawnReason;
use plank_game::interaction::place_context::Hand;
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
    /// The type cannot be summoned.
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
/// leash knots, cushions ([`StaticKind::of_class`]; other decorations, such as mannequins,
/// are not).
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
        // `SummonCommand.createEntity` creates the entity at the origin and loads its tag,
        // which carries no `Pos` of the command, before `snapTo` moves it to `pos`. The
        // decode therefore reads the origin when the NBT has no `Pos` of its own, so a
        // species whose load falls back to its position (the turtle's home) sees what
        // vanilla sees; the record's position is set to `pos` after the decode.
        if !tag.contains_key("Pos") {
            tag.insert("Pos", doubles(Vec3::ZERO));
        }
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
        // Paper's constructor stores a fireball's `isIncendiary` now: a large one reads
        // `mob_griefing`, a small one keeps the abstract default true.
        if let EntityKind::Projectile(projectile) = &mut entity.kind {
            let mob_griefing = self.block_changes.context.rules.mob_griefing;
            projectile.on_constructed(mob_griefing);
        }
        // `snapTo`: the command's position, the rotation kept.
        entity.base.pos = pos;
        entity.base.old_pos = pos;
        // A hanging static entity derives its block from its position
        // (`BlockAttachedEntity.setPos` recalculates the bounding box): the decode read the
        // origin, so the position and the block are written for the command's position.
        let Entity { base, kind } = &mut entity;
        if let EntityKind::Static(stored) = kind {
            let block = stored.block_pos().map(|_| containing(base.pos));
            stored.snap_to(base.pos, block);
        }
        if entity.base.uuid != 0 && self.uuid_in_use(entity.base.uuid) {
            return Err(SummonError::DuplicateUuid);
        }
        let mut riders =
            nbt::take_passenger_records(&mut entity, &mut self.block_changes.context.entity_random);
        if riders.is_empty() {
            let id = self.add_store_entity(entity);
            self.refresh_store_records();
            return Ok(id);
        }
        // `loadEntityRecursive`: the simulated passengers of a stored vehicle (a minecart, a
        // boat) are made right after it, at the command's position, and ride it from the
        // start, like the passengers of a mob vehicle ([`Self::summon_mob`]).
        let id = self.add_store_entity_unpaired(entity);
        let mob_griefing = self.block_changes.context.rules.mob_griefing;
        for rider in &mut riders {
            if let EntityKind::Projectile(projectile) = &mut rider.kind {
                projectile.on_constructed(mob_griefing);
            }
            let rider_id = self.block_changes.context.entity_ids.next();
            rider.base.id = rider_id;
            rider.base.pos = pos;
            rider.base.old_pos = pos;
            rider.base.vehicle = Some(id);
            if let Some(vehicle) = self.block_changes.context.entities.get_mut(id) {
                vehicle.base.passenger_ids.push(rider_id);
            }
        }
        self.pair_store_entity(id);
        {
            let mut world = self.level_blocks();
            for rider in riders {
                if matches!(rider.kind, EntityKind::Mob(_)) {
                    mob_spawn::add_mob(&mut world, rider, SpawnReason::Command);
                } else {
                    plank_game::entity::add_fresh_entity(&mut world, rider);
                }
            }
        }
        self.push_chunk_levels();
        self.drain_entity_events();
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

    /// M11a: `SpawnEggItem`'s spawn (`EntityType.spawn`, [`mob_spawn::spawn_from_egg`]) of the
    /// mob of type `type_id` at `spawn_pos` for `SPAWNER_EGG`: moved down onto what it stands on
    /// when `try_move_down` (looking one block further down when `moved_up`); its events go out
    /// at once. `None` when nothing was added (a type that is not a simulated mob, a cancelled
    /// spawn).
    pub(crate) fn spawn_from_egg(
        &mut self,
        type_id: i32,
        spawn_pos: BlockPos,
        try_move_down: bool,
        moved_up: bool,
    ) -> Option<i32> {
        self.spawn_from_egg_with_stack(
            type_id,
            spawn_pos,
            try_move_down,
            moved_up,
            egg_config::Egg {
                stack: &ItemStack::EMPTY,
                may_place_nbt: false,
            },
        )
    }

    /// [`ServerState::spawn_from_egg`] of `egg`: its components and `entity_data` configure
    /// the mob.
    pub(crate) fn spawn_from_egg_with_stack(
        &mut self,
        type_id: i32,
        spawn_pos: BlockPos,
        try_move_down: bool,
        moved_up: bool,
        egg: egg_config::Egg<'_>,
    ) -> Option<i32> {
        let added = mob_spawn::spawn_from_egg_with_stack(
            &mut self.level_blocks(),
            type_id,
            spawn_pos,
            try_move_down,
            moved_up,
            SpawnReason::SpawnerEgg,
            egg,
        );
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
        let stack = self.players.get(&connection).map(|player| match hand {
            Hand::Main => player.main_hand_stack(),
            Hand::Off => player.off_hand_stack(),
        })?;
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
            // The egg's components only: a baby takes no `entity_data`.
            egg_config::apply_components(&mut entity, &stack);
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

    /// Puts `stack` into the player's `hand` (`setItemInHand`).
    pub(crate) fn set_hand_item(&mut self, connection: ConnectionId, hand: Hand, stack: ItemStack) {
        let Some(player) = self.players.get_mut(&connection) else {
            return;
        };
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

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use plank_game::entity::data::index;
    use plank_items::ItemId;
    use plank_items::components::text::Text;

    use super::*;
    use crate::game::entities::tests::ready;

    /// `spawnOffspringFromSpawnEgg`: the baby takes the egg's components (the name is synced
    /// with it); the parent stays unnamed.
    #[test]
    fn an_egg_used_on_a_mob_names_the_baby() {
        let (mut state, _storage, _channel, _recorder) = ready(|_| {});
        let at = state.players[&1].pos();
        let parent = state
            .summon_entity("minecraft:cow", Vec3::new(at.x + 2.0, at.y, at.z), None)
            .unwrap();
        let egg = ItemId::from_name("minecraft:cow_spawn_egg").unwrap();
        let mut stack = ItemStack::of(egg, 1);
        stack.set(
            ComponentType::CUSTOM_NAME,
            ComponentValue::Text(Arc::new(Text::literal("Calf"))),
        );
        state.set_hand_item(1, Hand::Main, stack);
        let baby = state
            .spawn_egg_offspring(1, parent, Hand::Main)
            .expect("a baby");
        let entities = &state.block_changes.context.entities;
        let baby = &entities.get(baby).unwrap().base;
        assert_eq!(baby.custom_name, Some(Tag::String("Calf".into())));
        let slot = index(baby.type_id, "DATA_CUSTOM_NAME").unwrap();
        assert!(baby.data.get(slot).is_some());
        assert_eq!(entities.get(parent).unwrap().base.custom_name, None);
    }
}
