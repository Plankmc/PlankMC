//! Normal mob spawners (M11b design D10): `BaseSpawner` as Paper runs it, a block-entity state
//! machine ticked by [`crate::world::be_tickers`] that adds mobs through the ordinary
//! construct/finalize/add path with [`SpawnReason::Spawner`].
//!
//! # Saved state
//!
//! [`Spawner::decode`] reads the keys of `BaseSpawner.load` with Paper's int overrides:
//! `Paper.Delay` (else the short `Delay`, default 20), `Paper.MinSpawnDelay` /
//! `Paper.MaxSpawnDelay` (else `MinSpawnDelay` 200 / `MaxSpawnDelay` 800), `SpawnCount` 4,
//! `MaxNearbyEntities` 6, `RequiredPlayerRange` 16, `SpawnRange` 4, the `SpawnData` compound
//! (the entity to spawn, optional `custom_spawn_rules` and `equipment`) and the weighted
//! `SpawnPotentials`. A missing potentials list is vanilla's one-entry list of the spawn data
//! (or of an empty one); entries that are not a compound with a non-negative `weight` and a
//! `data` compound holding an `entity` compound are skipped, and a list whose weights overflow
//! is empty. Numbers read leniently (any numeric tag), anything else is the default.
//!
//! [`Spawner::encode`] writes the keys back into the block entity's NBT in place, so keys it
//! does not own (and a malformed `SpawnData` it could not read) stay as they were: the shorts
//! (clamped to `Short.MAX_VALUE`) plus `Paper.Delay` and the two `Paper.*SpawnDelay` ints only
//! while a value exceeds a short (a stale override is removed: it would win at the next load),
//! the spawn data when there is one, and always `SpawnPotentials` (`BaseSpawner.save`: a
//! spawner set with `SpawnData` only saves the one-entry list it was read with).
//!
//! # The tick (`BaseSpawner.serverTick` with Paper's patches)
//!
//! An impossible spawner (`SpawnCount` or `MaxNearbyEntities` at most 0) does nothing. Paper's
//! tick rate is its default, [`TICK_RATE`] 1, which makes its countdown the vanilla one. The
//! spawner works only while the `spawner_blocks_work` rule is on and an alive non-spectator
//! player stands within `RequiredPlayerRange` of the block's centre (a negative range reaches
//! everywhere, 0 nowhere; every Plank player affects spawning). A delay below −1 is reset
//! first, then a positive delay counts down by one; at 0 or −1 the batch runs.
//!
//! The batch fixes one spawn data (drawing a potential from the level random `L` when none is
//! set), then for each of `SpawnCount` members: the entity's `id` must name a type (else the
//! delay resets and the batch ends); the position is the entity's explicit `Pos`, else five
//! `L` draws (`nextDouble − nextDouble` for x, `nextInt(3) − 1` for y, two more for z) around
//! the block; the type's spawn box must be free of collisions; the custom light rules (no
//! monster on peaceful, block and sky light in range) or the type's placement rule
//! ([`placement::check_type_rule`] with `L`) must pass; then the `entity.pre_spawn` hook
//! (cancel: this member is skipped and the delay will reset; abort: the batch ends the same
//! way). A type Plank does not simulate fails here like a failed construction. The mob is
//! constructed (the entity random `E`; an id-only entity uses the constructor, otherwise the
//! NBT is decoded at the position), then the exact-type count in the block's box grown by
//! `SpawnRange` reaching `MaxNearbyEntities` resets the delay and ends the batch. A yaw from
//! `L`, the mob's rule (without custom rules) and the obstruction check follow; an id-only
//! entity is finalized for `SPAWNER`. The member then marks the batch for a reset and goes
//! through [`spawn::add_mob`] (the `entity.spawn` hook: a cancel skips the member, Paper's
//! `SpawnerSpawnEvent`); an added mob gives level event 2004 at the spawner and its spawn
//! animation (entity event 20). After the batch, the delay resets when a member was marked.
//!
//! The reset (`delay`): `MinSpawnDelay` when `MaxSpawnDelay <= MinSpawnDelay`, else
//! `min + L.nextInt(max − min)`; then one weighted potential from `L` becomes the spawn data
//! (the block is sent again) and block event (1, 0) is queued.
//!
//! Delay changes are written quietly (vanilla changes them without `setChanged`).
//!
//! # Known gaps
//!
//! The spawn data's `equipment` table is kept but not applied; passengers in the entity NBT are
//! not spawned; the `ENTITY_PLACE` game event has no listeners in Plank.

use plank_nbt::{Compound, Tag};
use plank_types::{BlockPos, Vec3};

use crate::entity::events::EntityEvent;
use crate::entity::index::IndexEntry;
use crate::entity::mob::species::Species;
use crate::entity::mob::{placement, spawn};
use crate::entity::physics::collide::no_collision;
use crate::entity::physics::shapes::CollisionContext;
use crate::entity::types::{type_id, type_name};
use crate::entity::{Entity, EntityKind, EntityRef};
use crate::hooks::{PreEntitySpawn, PreSpawnDecision, SpawnReason};
use crate::loot::random::{LegacyRandom, RandomSource};
use crate::world::BlockWorld;
use crate::world::game_event::{GameEvent, GameEventContext, block_center};
use crate::world::light;

/// `DEFAULT_SPAWN_DELAY`.
pub const DEFAULT_DELAY: i32 = 20;
/// `DEFAULT_MIN_SPAWN_DELAY`.
pub const DEFAULT_MIN_DELAY: i32 = 200;
/// `DEFAULT_MAX_SPAWN_DELAY`.
pub const DEFAULT_MAX_DELAY: i32 = 800;
/// `DEFAULT_SPAWN_COUNT`.
pub const DEFAULT_SPAWN_COUNT: i32 = 4;
/// `DEFAULT_MAX_NEARBY_ENTITIES`.
pub const DEFAULT_MAX_NEARBY: i32 = 6;
/// `DEFAULT_REQUIRED_PLAYER_RANGE`.
pub const DEFAULT_REQUIRED_PLAYER_RANGE: i32 = 16;
/// `DEFAULT_SPAWN_RANGE`.
pub const DEFAULT_SPAWN_RANGE: i32 = 4;
/// Paper's `tick-rates.mob-spawner` default.
pub const TICK_RATE: i32 = 1;
/// The block event of a delay reset (`EVENT_SPAWN`).
pub const EVENT_SPAWN: i32 = 1;
/// The level event of a spawner spawn (the spawner's smoke and flames).
pub const LEVEL_EVENT_SPAWNED: i32 = 2004;
/// `Mob.spawnAnim`'s entity event (the poof).
pub const ENTITY_EVENT_SPAWN_ANIM: i8 = 20;

/// The saved state of a normal mob spawner; see the module documentation.
#[derive(Debug, Clone, PartialEq)]
pub struct Spawner {
    /// `spawnDelay`.
    pub delay: i32,
    /// `minSpawnDelay`.
    pub min_delay: i32,
    /// `maxSpawnDelay`.
    pub max_delay: i32,
    /// `spawnCount`.
    pub spawn_count: i32,
    /// `maxNearbyEntities`.
    pub max_nearby: i32,
    /// `requiredPlayerRange`.
    pub required_player_range: i32,
    /// `spawnRange`.
    pub spawn_range: i32,
    /// `nextSpawnData`: the `SpawnData` compound (`entity`, optional `custom_spawn_rules` and
    /// `equipment`).
    pub spawn_data: Option<Compound>,
    /// `spawnPotentials`: weights and `SpawnData` compounds.
    pub potentials: Vec<(i32, Compound)>,
}

impl Default for Spawner {
    fn default() -> Self {
        Self {
            delay: DEFAULT_DELAY,
            min_delay: DEFAULT_MIN_DELAY,
            max_delay: DEFAULT_MAX_DELAY,
            spawn_count: DEFAULT_SPAWN_COUNT,
            max_nearby: DEFAULT_MAX_NEARBY,
            required_player_range: DEFAULT_REQUIRED_PLAYER_RANGE,
            spawn_range: DEFAULT_SPAWN_RANGE,
            spawn_data: None,
            potentials: Vec::new(),
        }
    }
}

impl Spawner {
    /// `BaseSpawner.load` with Paper's int overrides (see the module documentation).
    pub fn decode(nbt: &Compound) -> Self {
        let int_or = |paper: Option<&str>, key: &str, default: i32| {
            paper
                .and_then(|paper| int_tag(nbt, paper))
                .or_else(|| nbt.int(key))
                .unwrap_or(default)
        };
        let delay = int_tag(nbt, "Paper.Delay")
            .or_else(|| nbt.short("Delay").map(i32::from))
            .unwrap_or(DEFAULT_DELAY);
        let spawn_data = nbt
            .compound("SpawnData")
            .filter(|data| is_spawn_data(data))
            .cloned();
        let potentials = match nbt.list("SpawnPotentials") {
            Some(list) => decode_potentials(list),
            None => vec![(
                1,
                spawn_data
                    .clone()
                    .unwrap_or_else(|| Compound::new().with("entity", Compound::new())),
            )],
        };
        Self {
            delay,
            min_delay: int_or(
                Some("Paper.MinSpawnDelay"),
                "MinSpawnDelay",
                DEFAULT_MIN_DELAY,
            ),
            max_delay: int_or(
                Some("Paper.MaxSpawnDelay"),
                "MaxSpawnDelay",
                DEFAULT_MAX_DELAY,
            ),
            spawn_count: int_or(None, "SpawnCount", DEFAULT_SPAWN_COUNT),
            max_nearby: int_or(None, "MaxNearbyEntities", DEFAULT_MAX_NEARBY),
            required_player_range: int_or(
                None,
                "RequiredPlayerRange",
                DEFAULT_REQUIRED_PLAYER_RANGE,
            ),
            spawn_range: int_or(None, "SpawnRange", DEFAULT_SPAWN_RANGE),
            spawn_data,
            potentials,
        }
    }

    /// `BaseSpawner.save` with Paper's int overrides, into `out` in place (see the module
    /// documentation).
    pub fn encode(&self, out: &mut Compound) {
        if self.delay > i32::from(i16::MAX) {
            out.insert("Paper.Delay", Tag::Int(self.delay));
        } else {
            out.remove("Paper.Delay");
        }
        out.insert("Delay", Tag::Short(short(self.delay)));
        if self.min_delay > i32::from(i16::MAX) || self.max_delay > i32::from(i16::MAX) {
            out.insert("Paper.MinSpawnDelay", Tag::Int(self.min_delay));
            out.insert("Paper.MaxSpawnDelay", Tag::Int(self.max_delay));
        } else {
            out.remove("Paper.MinSpawnDelay");
            out.remove("Paper.MaxSpawnDelay");
        }
        out.insert("MinSpawnDelay", Tag::Short(short(self.min_delay)));
        out.insert("MaxSpawnDelay", Tag::Short(short(self.max_delay)));
        out.insert("SpawnCount", Tag::Short(short(self.spawn_count)));
        out.insert("MaxNearbyEntities", Tag::Short(short(self.max_nearby)));
        out.insert(
            "RequiredPlayerRange",
            Tag::Short(short(self.required_player_range)),
        );
        out.insert("SpawnRange", Tag::Short(short(self.spawn_range)));
        if let Some(data) = &self.spawn_data {
            out.insert("SpawnData", data.clone());
        }
        out.insert(
            "SpawnPotentials",
            Tag::List(
                self.potentials
                    .iter()
                    .map(|(weight, data)| {
                        Tag::Compound(
                            Compound::new()
                                .with("data", data.clone())
                                .with("weight", *weight),
                        )
                    })
                    .collect(),
            ),
        );
    }

    /// `getOrCreateNextSpawnData`: the spawn data, drawing one potential from `l` when none is
    /// set (an empty entity when the list is empty). True when it was created (vanilla sends
    /// the block again).
    fn ensure_spawn_data(&mut self, l: &mut dyn RandomSource) -> bool {
        if self.spawn_data.is_some() {
            return false;
        }
        let data = pick_weighted(&self.potentials, l)
            .unwrap_or_else(|| Compound::new().with("entity", Compound::new()));
        self.spawn_data = Some(data);
        true
    }
}

/// Java's `(short) Math.min(Short.MAX_VALUE, value)`.
#[allow(
    clippy::cast_possible_truncation,
    reason = "Java's narrowing cast of the clamped value"
)]
const fn short(value: i32) -> i16 {
    let clamped = if value > i16::MAX as i32 {
        i16::MAX as i32
    } else {
        value
    };
    clamped as i16
}

/// An int-typed key only (`getIntOr` on Paper's override keys, which Paper writes as ints).
fn int_tag(nbt: &Compound, key: &str) -> Option<i32> {
    nbt.int(key)
}

/// Whether `data` decodes as `SpawnData` (it has an `entity` compound).
pub(crate) fn is_spawn_data(data: &Compound) -> bool {
    data.compound("entity").is_some()
}

/// A `SpawnData` weighted list (see the module documentation).
pub(crate) fn decode_potentials(list: &[Tag]) -> Vec<(i32, Compound)> {
    let entries: Vec<(i32, Compound)> = list
        .iter()
        .filter_map(|tag| {
            let entry = tag.as_compound()?;
            let weight = entry.int("weight")?;
            let data = entry.compound("data").filter(|data| is_spawn_data(data))?;
            (weight >= 0).then(|| (weight, data.clone()))
        })
        .collect();
    let total = entries
        .iter()
        .try_fold(0_i32, |sum, (weight, _)| sum.checked_add(*weight));
    if total.is_none() {
        return Vec::new();
    }
    entries
}

/// `WeightedList.getRandom`: nothing (no draw) when the total weight is 0, else one
/// `nextInt(total)` and the entry it falls in.
pub(crate) fn pick_weighted<T: Clone>(
    entries: &[(i32, T)],
    random: &mut dyn RandomSource,
) -> Option<T> {
    let total = entries
        .iter()
        .try_fold(0_i32, |sum, (weight, _)| sum.checked_add(*weight))?;
    if total <= 0 {
        return None;
    }
    let mut selection = random.next_int_bounded(total);
    entries.iter().find_map(|(weight, value)| {
        selection -= weight;
        (selection < 0).then(|| value.clone())
    })
}

/// `Mth.wrapDegrees` of a float.
pub(crate) fn wrap_degrees(degrees: f32) -> f32 {
    let mut wrapped = degrees % 360.0;
    if wrapped >= 180.0 {
        wrapped -= 360.0;
    }
    if wrapped < -180.0 {
        wrapped += 360.0;
    }
    wrapped
}

/// The entity's explicit `Pos` (`Vec3.CODEC`: three numbers), when it has one.
pub(crate) fn explicit_pos(entity: &Compound) -> Option<Vec3> {
    match entity.numbers("Pos").as_deref() {
        Some(&[x, y, z]) => Some(Vec3::new(x, y, z)),
        _ => None,
    }
}

/// The five-draw random position around `spawner` within `range` (`L` order: x's two
/// doubles, y's `nextInt(3)`, z's two doubles).
pub(crate) fn random_pos(spawner: BlockPos, range: i32, l: &mut dyn RandomSource) -> Vec3 {
    let range = f64::from(range);
    let x = f64::from(spawner.x) + (l.next_double() - l.next_double()) * range + 0.5;
    let y = f64::from(spawner.y + l.next_int_bounded(3) - 1);
    let z = f64::from(spawner.z) + (l.next_double() - l.next_double()) * range + 0.5;
    Vec3::new(x, y, z)
}

/// `BlockPos.containing`.
pub(crate) fn containing(pos: Vec3) -> BlockPos {
    #[allow(
        clippy::cast_possible_truncation,
        reason = "Mth.floor of a coordinate in the world's range"
    )]
    BlockPos::new(
        pos.x.floor() as i32,
        pos.y.floor() as i32,
        pos.z.floor() as i32,
    )
}

/// `EntityType.getSpawnAABB(x, y, z)` is free of collisions (`Level.noCollision`).
pub(crate) fn spawn_box_free(world: &dyn BlockWorld, kind: i32, pos: Vec3) -> bool {
    crate::entity::types::spawn_aabb(kind, pos.x, pos.y, pos.z)
        .is_some_and(|aabb| no_collision(world, &aabb, &CollisionContext::empty()))
}

/// Whether the type's category is not `MONSTER` (`MobCategory.isFriendly`).
pub(crate) fn is_friendly(kind: i32) -> bool {
    u16::try_from(kind)
        .ok()
        .and_then(plank_data::entities::entity_type)
        .is_none_or(|t| t.category != plank_data::entities::MobCategory::Monster)
}

/// `SpawnData.CustomSpawnRules.isValidPosition`: block and sky light at `pos` within the
/// inclusive limits (`block_light_limit`, `sky_light_limit`: an int or `{min_inclusive,
/// max_inclusive}`, default 0 to 15). `None` when the spawn data has no custom rules.
pub(crate) fn custom_rules_pass(
    world: &dyn BlockWorld,
    data: &Compound,
    pos: BlockPos,
) -> Option<bool> {
    let rules = data.compound("custom_spawn_rules")?;
    let limit = |key: &str| match rules.get(key) {
        Some(Tag::Compound(range)) => (
            range.int("min_inclusive").unwrap_or(0),
            range.int("max_inclusive").unwrap_or(15),
        ),
        Some(tag) => tag.to_int().map_or((0, 15), |value| (value, value)),
        None => (0, 15),
    };
    let (block_min, block_max) = limit("block_light_limit");
    let (sky_min, sky_max) = limit("sky_light_limit");
    let block = light::block_light(world, pos);
    let sky = light::sky_light(world, pos);
    Some((block_min..=block_max).contains(&block) && (sky_min..=sky_max).contains(&sky))
}

/// The mob of `entity` (the spawn data's entity compound) at `at`: an id-only compound is
/// constructed, any other is decoded at `at` (its rotation kept). `None` for a type Plank does
/// not simulate or NBT that does not decode to a mob (a failed `loadEntityRecursive`).
pub(crate) fn construct(
    world: &mut dyn BlockWorld,
    kind: i32,
    entity: &Compound,
    at: Vec3,
) -> Option<Entity> {
    if !Species::for_type(kind).has_runtime_codec() {
        return None;
    }
    if entity.len() == 1 {
        return Some(spawn::create(world, kind, at));
    }
    let stored = entity.clone().with(
        "Pos",
        Tag::List(vec![
            Tag::Double(at.x),
            Tag::Double(at.y),
            Tag::Double(at.z),
        ]),
    );
    let context = world.context();
    match crate::entity::nbt::decode_with(&stored, &mut context.entity_random) {
        crate::entity::nbt::Decoded::Record(mut mob) if matches!(mob.kind, EntityKind::Mob(_)) => {
            mob.base.id = context.entity_ids.next();
            mob.base.old_pos = at;
            Some(*mob)
        }
        _ => None,
    }
}

/// Sets the yaw drawn from `L` (`nextFloat × 360`, wrapped) and pitch 0, and copies the yaw to
/// the head and body.
pub(crate) fn set_spawn_yaw(mob: &mut Entity, yaw: f32) {
    let yaw = wrap_degrees(yaw);
    mob.base.yaw = yaw;
    mob.base.old_yaw = yaw;
    mob.base.pitch = 0.0;
    if let EntityKind::Mob(state) = &mut mob.kind {
        state.mob.body.head_yaw = yaw;
        state.mob.body.body_yaw = yaw;
    }
}

/// `broadcastEntityEvent(entity, event)`.
pub(crate) fn entity_event(world: &mut dyn BlockWorld, id: i32, event: i8) {
    world
        .context()
        .events
        .entities
        .push(EntityEvent::EntityEvent { id, event });
}

/// `level.levelEvent(event, pos, data)`.
pub(crate) fn level_event(world: &mut dyn BlockWorld, event: i32, pos: BlockPos, data: i32) {
    crate::redstone::dispenser::level_event(world, event, pos, data);
}

/// Whether the block entity at `pos` is a mob spawner's.
fn is_spawner(world: &dyn BlockWorld, pos: BlockPos) -> bool {
    world.block_entity(pos).is_some_and(|entity| {
        plank_items::registry::entry_of("minecraft:block_entity_type", entity.kind)
            == Some("minecraft:mob_spawner")
    })
}

/// `hasNearbyAlivePlayerThatAffectsSpawning` at the centre of `pos`.
pub(crate) fn near_player(world: &dyn BlockWorld, pos: BlockPos, range: i32) -> bool {
    let (cx, cy, cz) = (
        f64::from(pos.x) + 0.5,
        f64::from(pos.y) + 0.5,
        f64::from(pos.z) + 0.5,
    );
    let range = f64::from(range);
    world.players().iter().any(|player| {
        if !player.alive || player.spectator {
            return false;
        }
        let (dx, dy, dz) = (player.feet.x - cx, player.feet.y - cy, player.feet.z - cz);
        range < 0.0 || dx * dx + dy * dy + dz * dz < range * range
    })
}

/// The spawner tick: see the module documentation.
pub fn ticker(world: &mut dyn BlockWorld, pos: BlockPos) {
    if !is_spawner(world.as_dyn(), pos) {
        return;
    }
    let Some(nbt) = world.block_entity(pos).map(|entity| &entity.nbt) else {
        return;
    };
    // Cheap reads first: most spawners wait for a player.
    let count = nbt.int("SpawnCount").unwrap_or(DEFAULT_SPAWN_COUNT);
    let nearby = nbt.int("MaxNearbyEntities").unwrap_or(DEFAULT_MAX_NEARBY);
    if count <= 0 || nearby <= 0 {
        return;
    }
    let range = nbt
        .int("RequiredPlayerRange")
        .unwrap_or(DEFAULT_REQUIRED_PLAYER_RANGE);
    if !near_player(world.as_dyn(), pos, range) || !world.context_ref().rules.spawner_blocks_work {
        return;
    }
    let mut spawner = Spawner::decode(nbt);
    let before = spawner.clone();
    let mut resend = server_tick(world, pos, &mut spawner, None);
    if spawner != before {
        if let Some(entity) = world.block_entity_quiet_mut(pos) {
            spawner.encode(&mut entity.nbt);
        } else {
            resend = false;
        }
    }
    if resend {
        world.block_changed(pos);
    }
}

/// One `serverTick` past the player and rule checks. True when the spawn data was set
/// (`setNextSpawnData`: the block is sent again). `entity` is the spawner entity's id for a
/// minecart spawner (its delay-reset event is an entity event), `None` for a block.
pub(crate) fn server_tick(
    world: &mut dyn BlockWorld,
    pos: BlockPos,
    spawner: &mut Spawner,
    entity: Option<i32>,
) -> bool {
    let mut resend = false;
    if spawner.delay < -TICK_RATE {
        resend |= reset_delay(world, pos, spawner, entity);
    }
    if spawner.delay > 0 {
        spawner.delay -= TICK_RATE;
        return resend;
    }
    let mut l = world.context_ref().random.clone();
    resend |= spawner.ensure_spawn_data(&mut l);
    world.context().random = l;
    let Some(data) = spawner.spawn_data.clone() else {
        return resend;
    };
    match run_batch(world, pos, spawner, &data) {
        Batch::Reset => resend |= reset_delay(world, pos, spawner, entity),
        Batch::Keep => {}
    }
    resend
}

/// How a batch ended.
enum Batch {
    /// The delay resets (`delay(level, pos)`).
    Reset,
    /// Nothing was marked: the spawner tries again next tick.
    Keep,
}

/// The members of one batch (see the module documentation).
#[allow(
    clippy::too_many_lines,
    reason = "the member loop keeps Paper's check order and draw order together"
)]
fn run_batch(
    world: &mut dyn BlockWorld,
    pos: BlockPos,
    spawner: &Spawner,
    data: &Compound,
) -> Batch {
    let reason = SpawnReason::Spawner;
    let empty = Compound::new();
    let entity_tag = data.compound("entity").unwrap_or(&empty);
    let custom = data.contains_key("custom_spawn_rules");
    let id_only = entity_tag.len() == 1 && entity_tag.string("id").is_some();
    let mut marked = false;
    for _ in 0..spawner.spawn_count {
        let Some((kind, name)) = entity_tag
            .string("id")
            .and_then(type_id)
            .and_then(|kind| Some((kind, type_name(kind)?)))
        else {
            return Batch::Reset;
        };
        let at = match explicit_pos(entity_tag) {
            Some(at) => at,
            None => random_pos(pos, spawner.spawn_range, &mut world.context().random),
        };
        if !(at.x.is_finite() && at.y.is_finite() && at.z.is_finite()) {
            continue;
        }
        if !spawn_box_free(world.as_dyn(), kind, at) {
            continue;
        }
        let block = containing(at);
        if custom {
            if !is_friendly(kind) && world.context_ref().environment.difficulty == 0 {
                continue;
            }
            if custom_rules_pass(world.as_dyn(), data, block) == Some(false) {
                continue;
            }
        } else if Species::for_type(kind).has_runtime_codec() {
            let mut l = world.context_ref().random.clone();
            let ok = placement::check_type_rule(world.as_dyn(), kind, reason, block, &mut l);
            world.context().random = l;
            if !ok {
                continue;
            }
        }
        let context = world.context_ref();
        if context.hooks.active() {
            let decision = context.hooks.pre_entity_spawn(
                context.hook_scope(),
                &PreEntitySpawn {
                    entity_type: name,
                    pos: at,
                    reason,
                },
            );
            match decision {
                PreSpawnDecision::Allow => {}
                PreSpawnDecision::Cancel => {
                    marked = true;
                    continue;
                }
                PreSpawnDecision::Abort => {
                    marked = true;
                    break;
                }
            }
        }
        let Some(mut mob) = construct(world, kind, entity_tag, at) else {
            return Batch::Reset;
        };
        if nearby_count(
            world.as_dyn(),
            pos,
            spawner.spawn_range,
            kind,
            spawner.max_nearby,
        ) >= spawner.max_nearby
        {
            return Batch::Reset;
        }
        let yaw = world.context().random.next_float() * 360.0;
        set_spawn_yaw(&mut mob, yaw);
        let mut l = world.context_ref().random.clone();
        let fits = (custom || placement::check_mob_rule(world.as_dyn(), &mob, reason, &mut l))
            && placement::check_obstruction(world.as_dyn(), &mob);
        world.context().random = l;
        if !fits {
            continue;
        }
        if id_only {
            spawn::finalize_spawn(
                world,
                &mut mob,
                reason,
                &mut spawn::SpawnGroupData::default(),
            );
        }
        marked = true;
        let Some(id) = spawn::add_mob(world, mob, reason) else {
            continue;
        };
        level_event(world, LEVEL_EVENT_SPAWNED, pos, 0);
        entity_event(world, id, ENTITY_EVENT_SPAWN_ANIM);
        world.post_game_event(
            GameEvent::ENTITY_PLACE,
            block_center(pos),
            &GameEventContext::of(EntityRef::Stored(id)),
        );
    }
    if marked { Batch::Reset } else { Batch::Keep }
}

/// The entities of type `kind` in the spawner's block box grown by `range` (`getEntities`
/// with the exact class), counted up to `cap`.
fn nearby_count(world: &dyn BlockWorld, pos: BlockPos, range: i32, kind: i32, cap: i32) -> i32 {
    let range = f64::from(range);
    let area = [
        f64::from(pos.x) - range,
        f64::from(pos.y) - range,
        f64::from(pos.z) - range,
        f64::from(pos.x) + 1.0 + range,
        f64::from(pos.y) + 1.0 + range,
        f64::from(pos.z) + 1.0 + range,
    ];
    let store = &world.context_ref().entities;
    let mut count = 0;
    store.query_each_of(
        &area,
        |type_id, player| !player && type_id == kind,
        |entry, entity| {
            if matches!(entry, IndexEntry::Entity(_)) && entity.is_some() && count < cap {
                count += 1;
            }
        },
    );
    count
}

/// `delay(level, pos)`: the new delay from `L`, a potential drawn from `L` as the spawn data,
/// and the delayed broadcast (a block event at `pos` for a block, an entity event on the
/// cart for a minecart spawner). True when the spawn data was set.
fn reset_delay(
    world: &mut dyn BlockWorld,
    pos: BlockPos,
    spawner: &mut Spawner,
    entity: Option<i32>,
) -> bool {
    let mut l: LegacyRandom = world.context_ref().random.clone();
    if spawner.max_delay <= spawner.min_delay {
        spawner.delay = spawner.min_delay;
    } else {
        let span = spawner.max_delay.wrapping_sub(spawner.min_delay);
        // Java throws on a non-positive bound (an overflowing span); Plank keeps the minimum.
        let offset = if span > 0 {
            l.next_int_bounded(span)
        } else {
            0
        };
        spawner.delay = spawner.min_delay.wrapping_add(offset);
    }
    let selected = pick_weighted(&spawner.potentials, &mut l);
    world.context().random = l;
    let resend = selected.is_some();
    if let Some(data) = selected {
        spawner.spawn_data = Some(data);
    }
    if let Some(id) = entity {
        #[allow(
            clippy::cast_possible_truncation,
            reason = "the event id is a small constant"
        )]
        entity_event(world, id, EVENT_SPAWN as i8);
    } else {
        let state = world.state(pos);
        crate::world::block_events::block_event(world, pos, state, EVENT_SPAWN, 0);
    }
    resend
}

/// What a spawn egg did to a spawner ([`configure_entity`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EggOnSpawner {
    /// The block at the position has no spawner block entity: the egg spawns normally.
    NotASpawner,
    /// `spawner_blocks_work` is off: the egg fails (`advMode.notEnabled.spawner`).
    Disabled,
    /// The spawner now spawns the egg's type; the egg is consumed.
    Configured,
}

/// `SpawnEggItem.useOn` on a normal or trial spawner (Paper): with the `spawner_blocks_work`
/// rule on, a normal spawner's spawn data (drawn from its potentials with `L` when unset)
/// gets the egg's type and the block is sent again; a trial spawner takes the type through
/// [`super::trial_spawner::override_entity`]. Both count a `setChanged` (the chunk becomes
/// unsaved).
///
/// `entity_data` is the egg's `entity_data` tag (without `id`) when an operator uses an egg
/// that has the component (every default egg has it, empty): vanilla's `setEntityData`, which
/// writes the `id` and merges the tag into the spawn data's entity. Otherwise `setEntityId`
/// writes the `id` only and, with `CraftBukkit`'s patch, clears the potentials.
///
/// Vanilla's spawn data is the very object of the potential it was drawn from (or the list's
/// only entry, when the list was built from it on load), so writing into it changes that
/// entry too. Plank stores both as copies and takes the first entry equal to the spawn data
/// for that object.
pub fn configure_entity(
    world: &mut dyn BlockWorld,
    pos: BlockPos,
    kind: i32,
    entity_data: Option<&Compound>,
) -> EggOnSpawner {
    let block_entity = world.block_entity(pos).and_then(|entity| {
        plank_items::registry::entry_of("minecraft:block_entity_type", entity.kind)
    });
    let trial = match block_entity {
        Some("minecraft:mob_spawner") => false,
        Some("minecraft:trial_spawner") => true,
        _ => return EggOnSpawner::NotASpawner,
    };
    if !world.context_ref().rules.spawner_blocks_work {
        return EggOnSpawner::Disabled;
    }
    let Some(name) = type_name(kind) else {
        return EggOnSpawner::Disabled;
    };
    if trial {
        super::trial_spawner::override_entity(world, pos, name, entity_data);
    } else {
        let Some(nbt) = world.block_entity(pos).map(|entity| &entity.nbt) else {
            return EggOnSpawner::NotASpawner;
        };
        let mut spawner = Spawner::decode(nbt);
        let mut l = world.context_ref().random.clone();
        spawner.ensure_spawn_data(&mut l);
        world.context().random = l;
        let shared = spawner.spawn_data.as_ref().and_then(|data| {
            spawner
                .potentials
                .iter()
                .position(|(_, potential)| potential == data)
        });
        if let Some(data) = &mut spawner.spawn_data {
            load_entity_data(data.compound_entry("entity"), name, entity_data);
        }
        match entity_data {
            Some(_) => {
                if let (Some(index), Some(data)) = (shared, &spawner.spawn_data) {
                    spawner.potentials[index].1 = data.clone();
                }
            }
            None => spawner.potentials.clear(),
        }
        if let Some(entity) = world.block_entity_mut(pos) {
            spawner.encode(&mut entity.nbt);
        }
    }
    world.block_changed(pos);
    EggOnSpawner::Configured
}

/// `TypedEntityData.loadInto(SpawnData)` (or `setEntityId` without data): the `id`, then the
/// data merged in.
pub(crate) fn load_entity_data(entity: &mut Compound, name: &str, data: Option<&Compound>) {
    entity.insert("id", name);
    if let Some(data) = data {
        merge(entity, data);
    }
}

/// `CompoundTag.merge`: compounds merge recursively, anything else is replaced by a copy.
pub(crate) fn merge(into: &mut Compound, from: &Compound) {
    for (key, value) in from.iter() {
        if let Tag::Compound(from) = value
            && let Some(nested) = into.compound_mut(key)
        {
            merge(nested, from);
            continue;
        }
        into.insert(key, value.clone());
    }
}

#[cfg(test)]
mod tests;
