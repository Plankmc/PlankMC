//! The block mutation seam and its side-effect outbox (D6, D8, D9).
//!
//! [`BlockWorld`] is the only way game rules read and change blocks. The application
//! implements its storage half over the loaded chunks (`plank-app`'s `game/block_world.rs`);
//! the rules half ([`BlockWorld::set_block`], [`destroy_block`], [`remove_block`], ...) is
//! written once here, after vanilla's `Level.setBlock` and `LevelChunk.setBlockState` (BI
//! §4.1):
//!
//! 1. bounds and loaded checks; the chunk write ([`BlockWorld::write_state`]), which reports
//!    the old state and whether the section's emptiness or the light properties changed
//!    (recorded as [`LightWork`]);
//! 2. when the block (not just the state) changed: the old block entity's side effects
//!    (unless [`UpdateFlags::SKIP_BLOCK_ENTITY_SIDE_EFFECTS`]) and its removal, then
//!    `affectNeighborsAfterRemoval` (with [`UpdateFlags::NEIGHBORS`] or a piston move);
//! 3. `onPlace` (unless [`UpdateFlags::SKIP_ON_PLACE`]), then the new block entity: a
//!    mismatched one is replaced, a missing one created;
//! 4. if the state is still the one written: the client update ([`UpdateFlags::CLIENTS`]),
//!    neighbour updates ([`UpdateFlags::NEIGHBORS`]) followed by the output-signal step for a
//!    state with an analog output ([`notify_neighbors`]), shape updates of the six neighbours
//!    (unless [`UpdateFlags::KNOWN_SHAPE`] or the limit is spent) and the POI record.
//!
//! Side effects go to the [`WorldEvents`] outbox of the [`WorldContext`], which also holds
//! what lives as long as the level: the neighbour updater, the scheduled-tick counter and
//! runners, block events, block-entity tickers, the live block-entity store, the randoms, the
//! rules and the redstone state (M9 design D37).
//!
//! M9 adds the tick machinery around it: [`ticks`] (scheduled ticks), [`block_events`],
//! [`be_tickers`], [`random_ticks`] with [`precipitation`], [`random`] and the phase driver
//! [`level`].
//!
//! M9b (design D4, D5, D8, D40) adds the reads the growth, fire and ticker rules make: the
//! level's [`Environment`] snapshot and the players ([`BlockWorld::players`],
//! [`can_spread_fire_around`]), [`light`] (brightness as Paper's light engine answers it) and
//! [`weather`] (precipitation at a position), and the quiet block-entity mutator
//! ([`BlockWorld::block_entity_quiet_mut`]).
//!
//! M10 (design D5, D46) adds the entity store ([`WorldContext::entities`]), the level's entity
//! random ([`WorldContext::entity_random`]), the shared entity id allocator
//! ([`WorldContext::entity_ids`]), the statistics port ([`WorldContext::award`]), the
//! entity-facing [`PlayerFacts`], the entity and living game rules in [`Rules`] and
//! [`explosion`].
//!
//! M10b (design B9, B21, B34) adds [`Rules::ender_pearls_vanish_on_death`], the crossbows'
//! shared sound flags ([`WorldContext::crossbow_sounds`]) and the domain tests' player port
//! ([`memory::MemoryPlayers`]).
//!
//! M11a (design §2) adds the mobs' level state: the path type cache
//! ([`WorldContext::path_cache`]), the entity loot sequences ([`WorldContext::loot_sequences`]),
//! the brains' shuffle random ([`WorldContext::shuffle_random`]), the mob tick's scratch
//! ([`WorldContext::mob_tick`]), local [`difficulty`], and the facts mobs read in [`Rules`],
//! [`Environment`] and [`PlayerFacts`].

pub mod be_tickers;
pub mod block_events;
pub mod border;
pub mod difficulty;
pub mod end_spikes;
pub mod events;
pub mod explosion;
pub mod features;
pub mod flags;
pub mod game_event;
pub mod level;
pub mod light;
pub mod memory;
pub mod paper_defaults;
pub mod post_process;
pub mod precipitation;
pub mod random;
pub mod random_ticks;
pub mod thunder;
pub mod ticks;
pub mod tree_capture;
pub mod updater;
pub mod weather;

use plank_data::shapes::Aabb;
use plank_types::{BlockPos, ChunkPos, UnsupportedSettings, Vec3};
use plank_world::{BlockEntity, BlockWrite, Chunk, ScheduledTicks};

pub use border::WorldBorder;
pub use plank_data::shapes::Face as Direction;

use crate::award::{AwardSink, NoAwards};
use crate::block_entity::BlockEntityStore;
use crate::blocks::{self, BlockBehaviour};
use crate::entity::EntityIds;
use crate::entity::store::EntityStore;
use crate::loot::random::{LegacyRandom, RandomSequences, RandomSource};
use crate::redstone::RedstoneState;
use crate::util::java_random::JavaRandom;
use be_tickers::BlockEntityTickers;
use block_events::BlockEvents;
use events::{LightWork, WorldEvent, WorldEvents};
use flags::{DEFAULT_MAX_CHAINED_NEIGHBOR_UPDATES, UPDATE_LIMIT, UpdateFlags};
use random::{PositionLcg, SimpleRandom};
use ticks::level::{DEFAULT_MAX_TICKS, LevelTicks};
use updater::NeighborUpdater;

/// Neighbour update order (`NeighborUpdater.UPDATE_ORDER`): W E D U N S.
pub const UPDATE_ORDER: [Direction; 6] = [
    Direction::West,
    Direction::East,
    Direction::Down,
    Direction::Up,
    Direction::North,
    Direction::South,
];

/// Shape update order (`BlockBehaviour.UPDATE_SHAPE_ORDER`): W E N S D U.
pub const UPDATE_SHAPE_ORDER: [Direction; 6] = [
    Direction::West,
    Direction::East,
    Direction::North,
    Direction::South,
    Direction::Down,
    Direction::Up,
];

/// The block next to `pos` in `direction`.
pub const fn relative(pos: BlockPos, direction: Direction) -> BlockPos {
    let (dx, dy, dz) = match direction {
        Direction::Down => (0, -1, 0),
        Direction::Up => (0, 1, 0),
        Direction::North => (0, 0, -1),
        Direction::South => (0, 0, 1),
        Direction::West => (-1, 0, 0),
        Direction::East => (1, 0, 0),
    };
    BlockPos::new(pos.x + dx, pos.y + dy, pos.z + dz)
}

/// The `minecraft:block` registry id of the block of `state` (`u32::MAX` for an unknown
/// state, which equals no real block).
pub fn block_id(state: u16) -> u32 {
    plank_data::blocks::block_index(state)
        .and_then(|i| u32::try_from(i).ok())
        .unwrap_or(u32::MAX)
}

/// A connected player in another level: what a death's loot can read of its killer. Kept in
/// step with the players at every level view, so it holds plain values;
/// [`AwayPlayer::facts`] builds the predicates' view of it when a death asks.
#[derive(Debug, Clone, PartialEq)]
pub struct AwayPlayer {
    /// The profile id.
    pub uuid: u128,
    /// The entity id.
    pub entity_id: i32,
    /// The luck attribute.
    pub luck: f32,
    /// The feet.
    pub feet: Vec3,
    /// Half the width of the bounding box.
    pub half_width: f64,
    /// The height of the bounding box in the current pose.
    pub height: f64,
    /// Whether it stands on the ground.
    pub on_ground: bool,
    /// Whether it sneaks.
    pub sneaking: bool,
    /// Whether it flies in creative mode.
    pub creative_flying: bool,
    /// The game mode.
    pub game_mode: plank_types::GameMode,
    /// The keys of the last player-input packet.
    pub input: crate::entity::riding::RideInput,
    /// The main-hand stack (Looting).
    pub main_hand: plank_items::ItemStack,
}

impl AwayPlayer {
    /// What entity predicates read of the player.
    pub fn facts(&self) -> crate::enchant::condition::EntityFacts {
        let (feet, half) = (self.feet, self.half_width);
        crate::enchant::location::player_entity_facts(
            self.entity_id,
            feet,
            [
                feet.x - half,
                feet.y,
                feet.z - half,
                feet.x + half,
                feet.y + self.height,
                feet.z + half,
            ],
            self.on_ground,
            self.sneaking,
            self.creative_flying,
            self.game_mode,
            self.input,
        )
    }
}

/// What the rules keep for as long as the level lives (M9 design D37).
#[derive(Debug)]
pub struct WorldContext {
    /// The level's monster spawning flag (the chunk source's `spawnEnemies`): the rules
    /// `spawn_mobs` and `spawn_monsters` as they were at the last refresh (the level's load, a
    /// change of its difficulty, a change of `spawn_monsters`), not as they are now. The
    /// natural monsters and the custom spawners read it.
    pub spawning_monsters: bool,
    /// The outbox.
    pub events: WorldEvents,
    /// The neighbour updater.
    pub updater: NeighborUpdater,
    /// The next scheduled tick's sub-tick order (`LevelTicks` `nextSubTickCount`).
    pub sub_tick: i64,
    /// The runner of scheduled block ticks (D4).
    pub block_ticks: LevelTicks,
    /// The runner of scheduled fluid ticks (D4).
    pub fluid_ticks: LevelTicks,
    /// Queued block events (D8).
    pub block_events: BlockEvents,
    /// Block-entity tickers (D9).
    pub tickers: BlockEntityTickers,
    /// The live block-entity store (D15).
    pub block_entities: BlockEntityStore,
    /// The level random (`LegacyRandom`, D12): block ticks, sound pitches, dispensers.
    pub random: LegacyRandom,
    /// The random of random ticks and the precipitation trigger (D12).
    pub tick_random: SimpleRandom,
    /// The position generator of precipitation hits (D11).
    pub position_lcg: PositionLcg,
    /// `handlingTick`: set from the block ticks to the end of the block events (D38).
    pub handling_tick: bool,
    /// The game rules the rules read (D13), refreshed by the application.
    pub rules: Rules,
    /// The scoreboard team rules (alliances, friendly fire, collision and visibility),
    /// refreshed by the application.
    pub teams: crate::scoreboard::TeamRules,
    /// The dimension's attributes and the level's time and weather facts (D13, D22; M9b D4),
    /// refreshed by the application.
    pub environment: Environment,
    /// Wires muted and the torches' burnout list (D25, D27).
    pub redstone: RedstoneState,
    /// The entity store: records, tick list and spatial index (M10 D5, D6).
    pub entities: EntityStore,
    /// Mob IDs whose last player attacker still needs its persistent UUID.
    pub pending_hurt_by_player: std::collections::BTreeSet<i32>,
    /// Team moves queued by conversions for the application's board (see
    /// [`crate::scoreboard::TeamTransfer`]).
    pub pending_team_transfers: Vec<crate::scoreboard::TeamTransfer>,
    /// The server's players in the other levels, as of the last world view
    /// (`PlayerList.getPlayer` and `getEntityInAnyDimension` find them):
    /// [`crate::world::BlockWorld::players`] lists this level's only.
    pub away_players: Vec<AwayPlayer>,
    /// The level's entity random (M10 D3): every entity draw (item yaw and scatter, orb
    /// motion, TNT launch angles, knockback fallback, ...). Unseeded on a real server.
    pub entity_random: JavaRandom,
    /// The entity id allocator, shared with the application's players (M10 D5).
    pub entity_ids: EntityIds,
    /// Statistics and advancement triggers (M10 D4): a no-op sink in M10.
    pub award: Box<dyn AwardSink>,
    /// The player of the block use in progress as a cake reads and feeds them (M10 D30): lent
    /// by the application for one use, `None` otherwise.
    pub eater: Option<crate::blocks::cake::Eater>,
    /// The hand of the player using an item on a mob: lent by the application for one
    /// interaction, `None` otherwise.
    pub held_use: Option<crate::entity::mob::held::HeldUse>,
    /// The plain-text name of the player placing a block in progress, as a structure block
    /// reads it for its `author` (`StructureBlock.setPlacedBy`'s `createdBy`): lent by the
    /// application for one use, `None` otherwise.
    pub placer_name: Option<String>,
    /// The crossbow's charging sound flags (M10b B34, X1 S10): fields of vanilla's shared
    /// `CrossbowItem` instance, so one pair per server, not per player.
    pub crossbow_sounds: CrossbowSoundFlags,
    /// The 26.3 optional dispense behaviours' success flags (the brush's and the TNT
    /// behaviour's shared instances): a failed brush or refused TNT turns its flag off
    /// and nothing in those behaviours turns the brush's back on.
    pub optional_success: OptionalSuccessFlags,
    /// The world-generation features gameplay places (M12: trees, huge mushrooms and fungi,
    /// bone meal vegetation): [`features::NoFeatures`] until the application installs the
    /// adapter.
    pub features: std::sync::Arc<dyn features::FeaturePlacer>,
    /// The end gateways' teleport cooldowns (M12 Q2: `TheEndGatewayBlockEntity.teleportCooldown`,
    /// transient as in vanilla), by position, with the gateway's age when it was stored; a
    /// gateway without a matching entry was just loaded and has no cooldown
    /// ([`crate::block_entity::gateway`]).
    pub gateway_cooldowns: std::collections::HashMap<BlockPos, (i64, i64)>,
    /// The beacons' transient beam state (V1: `BeaconBlockEntity`'s sections and scan position),
    /// by position.
    pub beacon_beams:
        std::collections::HashMap<BlockPos, crate::block_entity::beacon::BeaconRuntime>,
    /// The conduits' transient state (V1: tick count, activity, frame blocks, next short
    /// ambient sound), by position.
    pub conduits: std::collections::HashMap<BlockPos, crate::block_entity::conduit::ConduitRuntime>,
    /// The vaults' transient state (V1: the last failed insertion's time), by position.
    pub vaults: std::collections::HashMap<BlockPos, crate::block_entity::vault::VaultRuntime>,
    /// The plugin hooks (ADR 0022): [`crate::hooks::NoHooks`] until the application installs
    /// the host. Shared by every level.
    pub hooks: std::sync::Arc<dyn crate::hooks::GameHooks>,
    // M11a (design §2).
    /// The path type cache of the level's pathfinding (PF): invalidated by block changes.
    pub path_cache: crate::entity::ai::path::cache::PathTypeCache,
    /// The entity loot tables' random sequences (design D6), seeded with the world seed by
    /// the application.
    pub loot_sequences: RandomSequences,
    /// The brains' shuffle random (design D14: every `ShufflingList` draws from it). Seeded
    /// after [`WorldContext::entity_random`], so the earlier seeds stay as they were.
    pub shuffle_random: JavaRandom,
    /// The stand-in for the JVM's static `Random` that `Collections.shuffle(list)` uses
    /// (M11e BA): the source's stream is seeded nondeterministically and shared by every
    /// shuffle, so it cannot be reproduced; this per-level stream keeps those shuffles off
    /// the entity random. Seeded after [`WorldContext::shuffle_random`].
    pub jvm_shuffle_random: JavaRandom,
    /// What the tick of one mob keeps aside (the detached mob, its pending block updates, the
    /// reusable path node arena; design §3.1).
    pub mob_tick: crate::entity::mob::MobTickScratch,
    /// Paper's per-category despawn distances and distance shape.
    pub despawn_ranges: DespawnRanges,
    /// The level's raid runtimes (M11e RV): membership by UUID, wave leaders, boss bars and
    /// each raid's private random. Transient (the saved data is the application's
    /// [`RaidLevel`](crate::village::raid_store::RaidLevel)); a reload rebuilds it.
    pub raids: crate::village::raid::RaidRuntimes,
    /// The raid raiders' book (M11e): what the cleanup keeps of each raid's raiders. Transient.
    pub raid_book: crate::village::raid_live::RaidBook,
    // M11c2 (GE).
    /// The game event listeners of the level, by chunk section.
    pub game_events: game_event::GameEventListenerRegistry,
    /// Vibration particles sent by listeners, drained by the application.
    pub vibration_particles: Vec<game_event::VibrationParticle>,
    /// The shrieker-to-warden summon (the warden kind's [`crate::entity::mob::kinds::warden::WardenSummoner`]).
    pub shriek_warden: std::sync::Arc<dyn game_event::ShriekWarden>,
    /// Darkness pulses queued by rules that hold no player port (the shrieker, M11c2 WD):
    /// the application drains them into the players while it holds the port.
    pub darkness_pulses: Vec<DarknessPulse>,
    /// The end fight's signals from the entity rules to the application's fight manager
    /// (DF), drained each tick: the dragon's death, which the saved data alone cannot see.
    pub end_fight_events: Vec<EndFightEvent>,
    /// The warden spawn tracker changes the sculk shriekers asked for (M11c2 SC), applied to
    /// the players by the application and cleared after.
    pub warden_tracker_updates: Vec<(i32, crate::blocks::sculk::warden::WardenTracker)>,
    /// The omen changes a trial spawner asked for while it saw a player (M11): the
    /// application applies them to the players and clears them.
    pub omen_updates: Vec<OmenUpdate>,
    /// The last damage source of a removed block-attached entity or armor stand, by entity
    /// id with the game time it was recorded: the sculk shrieker resolves such an entity to
    /// its attacker through it after the record has left the store (Paper's rule, in 26.3
    /// by its backport and in 26.4). Entries older than 600 ticks are pruned on insert.
    pub removed_last_damage:
        std::collections::HashMap<i32, (crate::living::damage::DamageSource, i64)>,
    /// The equipment a rule with no player port put on a player (a dispenser's equip
    /// behaviour): the application applies them to the players and clears them.
    pub player_equipment_updates: Vec<PlayerEquipmentUpdate>,
}

/// An omen change queued in [`WorldContext::omen_updates`] by a rule with no player port (the
/// trial spawner's player detection): the application applies it while it holds the players.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OmenUpdate {
    /// The player's entity id.
    pub player: i32,
    /// Remove `minecraft:bad_omen` (`transformBadOmenIntoTrialOmen`).
    pub remove_bad_omen: bool,
    /// Add `minecraft:trial_omen` with this duration, or 0 for none.
    pub trial_omen: i32,
}

/// One equipment stack a rule with no player port put on a player: the application writes
/// it into the player's slot (`LivingEntity.setItemSlot`).
#[derive(Debug, Clone, PartialEq)]
pub struct PlayerEquipmentUpdate {
    /// The player's entity id.
    pub player: i32,
    /// The equipment slot it goes into.
    pub slot: plank_items::components::equippable::EquipmentSlot,
    /// The stack (one item).
    pub stack: plank_items::ItemStack,
    /// Where the player stood as it was put on him: it lies there when he is gone.
    pub pos: plank_types::Vec3,
}

/// A darkness pulse queued in [`WorldContext::darkness_pulses`] by a rule with no player port
/// (the shrieker, M11c2 WD): the application applies it to the players around.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DarknessPulse {
    /// Where the pulse comes from.
    pub position: Vec3,
    /// Its radius in blocks.
    pub radius: i32,
    /// The entity behind it, if any.
    pub source: Option<crate::entity::EntityRef>,
}

/// A signal from the entity rules to the end's fight manager (DF).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum EndFightEvent {
    /// The dragon `id` (UUID `uuid`) finished its death animation and leaves the level: the
    /// fight activates the exit portal, spawns the egg and gateway and marks the kill.
    DragonKilled {
        /// The dragon's entity id.
        id: i32,
        /// The dragon's UUID, to check it is the fight's own dragon.
        uuid: u128,
    },
    /// A crystal `id` (UUID `uuid`) was destroyed by something other than the fight's own
    /// crystal attack (an explosion, an arrow, `/damage`): the fight reacts as
    /// `EndCrystal.onDestroyedBy` does, aborting the respawn ritual or telling the dragon.
    CrystalDestroyed {
        /// The crystal's entity id.
        id: i32,
        /// The crystal's UUID (`EntityReference` on disk).
        uuid: u128,
        /// The crystal's position when it broke (its exact position, for the hurt source).
        pos: Vec3,
        /// The player the damage source names as its entity, if any.
        player: Option<i32>,
        /// Whether the dragon was already told inside the hurt (the official
        /// `onDestroyedBy` runs synchronously there); the fight then only counts or
        /// aborts, without telling the dragon again.
        dragon_told: bool,
    },
}

/// The 26.3 `OptionalDispenseItemBehavior.success` fields of the two behaviours that
/// never set it back to true on their quiet paths (the brush, and TNT eaten by a sulfur
/// cube): both start true (the field's initial value) and live for the whole server.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OptionalSuccessFlags {
    /// The brush behaviour's flag: cleared by every failed brush, never restored.
    pub brush: bool,
    /// The TNT behaviour's flag: cleared by a refused priming, restored by a spawn.
    pub tnt: bool,
}

impl Default for OptionalSuccessFlags {
    fn default() -> Self {
        Self {
            brush: true,
            tnt: true,
        }
    }
}

/// `CrossbowItem.startSoundPlayed` and `midLoadSoundPlayed` (M10b B34): one pair for the whole
/// server (X1 S10: two players charging at once hear one start and one middle sound in total).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CrossbowSoundFlags {
    /// The start sound played (at 20 % of the charge).
    pub start: bool,
    /// The middle sound played (at 50 % of the charge).
    pub middle: bool,
}

impl Default for WorldContext {
    fn default() -> Self {
        Self::new(DEFAULT_MAX_CHAINED_NEIGHBOR_UPDATES, 0)
    }
}

impl WorldContext {
    /// Lockstep test mode (ADR 0029): the entity random, the level random, the random-tick
    /// random and the brains' shuffle random restart from `seed`, and every entity ticks (no
    /// activation range), as on the reference server with its ranges at 0. Only the test mode
    /// calls this: in normal play the shuffle random keeps its clock seed.
    pub fn seed_lockstep(&mut self, seed: i64) {
        self.entity_random = JavaRandom::new(seed).with_float_double();
        self.random = LegacyRandom::new(seed).with_float_double();
        self.tick_random = random::SimpleRandom::new(seed);
        self.shuffle_random = JavaRandom::new(seed);
        self.entities.activation.disable();
    }

    /// A context whose updater caps runs at `max_chained_neighbor_updates`, with its randoms
    /// seeded from `seed` (the application seeds it from the clock, like vanilla).
    pub fn new(max_chained_neighbor_updates: i32, seed: i64) -> Self {
        let mut seeder = LegacyRandom::new(seed);
        Self {
            spawning_monsters: true,
            events: WorldEvents::new(),
            updater: NeighborUpdater::new(max_chained_neighbor_updates),
            sub_tick: 0,
            block_ticks: LevelTicks::new(DEFAULT_MAX_TICKS),
            fluid_ticks: LevelTicks::new(DEFAULT_MAX_TICKS),
            block_events: BlockEvents::new(),
            tickers: BlockEntityTickers::new(),
            block_entities: BlockEntityStore::new(),
            random: LegacyRandom::new(seeder.next_long()).with_float_double(),
            tick_random: SimpleRandom::new(seeder.next_long()),
            position_lcg: PositionLcg::new(seeder.next_int()),
            handling_tick: false,
            rules: Rules::default(),
            teams: crate::scoreboard::TeamRules::default(),
            environment: Environment::default(),
            redstone: RedstoneState::default(),
            entities: EntityStore::new(),
            pending_hurt_by_player: std::collections::BTreeSet::new(),
            pending_team_transfers: Vec::new(),
            away_players: Vec::new(),
            // Drawn after the M9 randoms, so their seeds stay as they were.
            entity_random: JavaRandom::new(seeder.next_long()).with_float_double(),
            entity_ids: EntityIds::new(),
            award: Box::new(NoAwards),
            eater: None,
            held_use: None,
            placer_name: None,
            crossbow_sounds: CrossbowSoundFlags::default(),
            optional_success: OptionalSuccessFlags::default(),
            features: std::sync::Arc::new(features::NoFeatures),
            gateway_cooldowns: std::collections::HashMap::new(),
            beacon_beams: std::collections::HashMap::new(),
            conduits: std::collections::HashMap::new(),
            vaults: std::collections::HashMap::new(),
            hooks: std::sync::Arc::new(crate::hooks::NoHooks),
            path_cache: crate::entity::ai::path::cache::PathTypeCache::default(),
            loot_sequences: RandomSequences::new(0),
            // Drawn after the entity random, so the earlier seeds stay as they were.
            shuffle_random: JavaRandom::new(seeder.next_long()),
            // The JVM shuffle stand-in, drawn last so every earlier seed stays.
            jvm_shuffle_random: JavaRandom::new(seeder.next_long()),
            mob_tick: crate::entity::mob::MobTickScratch::default(),
            despawn_ranges: DespawnRanges::default(),
            raids: crate::village::raid::RaidRuntimes::new(),
            raid_book: crate::village::raid_live::RaidBook::default(),
            // M11c2 (GE).
            game_events: game_event::GameEventListenerRegistry::new(),
            vibration_particles: Vec::new(),
            shriek_warden: std::sync::Arc::new(crate::entity::mob::kinds::warden::WardenSummoner),
            darkness_pulses: Vec::new(),
            end_fight_events: Vec::new(),
            warden_tracker_updates: Vec::new(),
            omen_updates: Vec::new(),
            removed_last_damage: std::collections::HashMap::new(),
            player_equipment_updates: Vec::new(),
        }
    }

    /// The hooks' scope of this level (ADR 0022): the level's key.
    pub const fn hook_scope(&self) -> crate::hooks::Scope {
        crate::hooks::Scope::level(self.environment.dimension)
    }

    /// Queues a post-event for the hooks' observer when it wants them (ADR 0022); the
    /// application delivers it when it drains the outbox. With [`crate::hooks::NoHooks`]
    /// nothing is built.
    pub fn observe(&mut self, event: impl FnOnce() -> crate::hooks::Observed) {
        if self.hooks.observes() {
            self.events.observed.push(event());
        }
    }
}

/// The game rules the block rules read (M9 design D13; M9b design D4; M10 design D46).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools)] // independent boolean game rules
pub struct Rules {
    /// `random_tick_speed` (vanilla default 3).
    pub random_tick_speed: i32,
    /// `water_source_conversion` (default on).
    pub water_source_conversion: bool,
    /// `lava_source_conversion` (default off).
    pub lava_source_conversion: bool,
    /// `fire_spread_radius_around_player` (default 128; −1 everywhere, 0 never;
    /// [`can_spread_fire_around`]).
    pub fire_spread_radius_around_player: i32,
    /// `max_snow_accumulation_height` (default 1).
    pub max_snow_accumulation_height: i32,
    /// `spread_vines` (default on).
    pub spread_vines: bool,
    /// `block_drops` (default on): whether `Block.popResource` spawns its item (harvests and
    /// bone meal's popped items read it here).
    pub block_drops: bool,
    // M10 (design D46).
    /// `entity_drops` (default on): falling blocks' items, static entities' drops.
    pub entity_drops: bool,
    /// `mob_griefing` (default on): item damage from mob sources, farmland trampling by
    /// non-players.
    pub mob_griefing: bool,
    /// `tnt_explodes` (default on).
    pub tnt_explodes: bool,
    /// `tnt_explosion_drop_decay` (default off).
    pub tnt_explosion_drop_decay: bool,
    /// `block_explosion_drop_decay` (default on).
    pub block_explosion_drop_decay: bool,
    /// `mob_explosion_drop_decay` (default on).
    pub mob_explosion_drop_decay: bool,
    /// `projectiles_can_break_blocks` (default on; M10b).
    pub projectiles_can_break_blocks: bool,
    /// `fall_damage` (default on).
    pub fall_damage: bool,
    /// `fire_damage` (default on).
    pub fire_damage: bool,
    /// `drowning_damage` (default on).
    pub drowning_damage: bool,
    /// `freeze_damage` (default on).
    pub freeze_damage: bool,
    /// `natural_health_regeneration` (default on).
    pub natural_health_regeneration: bool,
    /// `keep_inventory` (default off).
    pub keep_inventory: bool,
    /// `show_death_messages` (default on).
    pub show_death_messages: bool,
    /// `immediate_respawn` (default off).
    pub immediate_respawn: bool,
    /// `pvp` (default on).
    pub pvp: bool,
    /// `respawn_radius` (default 10).
    pub respawn_radius: i32,
    /// `max_entity_cramming` (default 24).
    pub max_entity_cramming: i32,
    /// `mob_drops` (default on): the player loot table on death.
    pub mob_drops: bool,
    // M10b (design B21).
    /// `ender_pearls_vanish_on_death` (default on): a dead player's pearls vanish.
    pub ender_pearls_vanish_on_death: bool,
    // M11a (design §2).
    /// `universal_anger` (default off).
    pub universal_anger: bool,
    /// `forgive_dead_players` (default on; M11c1 HG `StopBeingAngryIfTargetDead`, ZF neutral anger).
    pub forgive_dead_players: bool,
    /// `doMobSpawning` (default on).
    pub spawn_mobs: bool,
    /// Whether hostile spawning is enabled for this level.
    pub spawn_monsters: bool,
    /// `spawn_phantoms` (default on; M11c1 PH).
    pub spawn_phantoms: bool,
    /// Whether normal and trial spawner block entities work.
    pub spawner_blocks_work: bool,
    /// `spawn_patrols` (default on; M11c1 IP: the patrol spawner).
    pub spawn_patrols: bool,
    /// `spawn_wandering_traders` (default on; M11e WT: the wandering trader spawner).
    pub spawn_wandering_traders: bool,
    /// `raids` (default on; M11e: a raid ticks and a raid omen starts one).
    pub raids: bool,
    /// `spawn_wardens` (default on; M11c2 WD: the shrieker's warden).
    pub spawn_wardens: bool,
    /// `show_advancement_messages` (default on): completing an advancement is announced in chat.
    pub show_advancement_messages: bool,
    /// Paper's `entities.behavior.cooldown-failed-beehive-releases` (default on): a hive
    /// occupant whose release failed waits half its minimum again before trying to
    /// leave. Not a game rule (the official game-rule table has no such entry); the
    /// level setting carries Paper's default until a configuration surface exposes it.
    pub cooldown_failed_beehive_releases: bool,
    /// `send_command_feedback` (default on): a command block placed without block-entity
    /// data takes it as its `TrackOutput` (`CommandBlock.setPlacedBy`).
    pub send_command_feedback: bool,
    /// `global_sound_events` (default on): a global level event reaches every player
    /// (`ServerLevel.globalLevelEvent`).
    pub global_sound_events: bool,
}

impl Default for Rules {
    fn default() -> Self {
        Self {
            random_tick_speed: 3,
            water_source_conversion: true,
            lava_source_conversion: false,
            fire_spread_radius_around_player: 128,
            max_snow_accumulation_height: 1,
            spread_vines: true,
            block_drops: true,
            entity_drops: true,
            mob_griefing: true,
            tnt_explodes: true,
            tnt_explosion_drop_decay: false,
            block_explosion_drop_decay: true,
            mob_explosion_drop_decay: true,
            projectiles_can_break_blocks: true,
            fall_damage: true,
            fire_damage: true,
            drowning_damage: true,
            freeze_damage: true,
            natural_health_regeneration: true,
            keep_inventory: false,
            show_death_messages: true,
            immediate_respawn: false,
            pvp: true,
            respawn_radius: 10,
            max_entity_cramming: 24,
            mob_drops: true,
            ender_pearls_vanish_on_death: true,
            universal_anger: false,
            forgive_dead_players: true,
            spawn_mobs: true,
            spawn_monsters: true,
            spawn_phantoms: true,
            spawner_blocks_work: true,
            spawn_patrols: true,
            spawn_wandering_traders: true,
            raids: true,
            spawn_wardens: true,
            show_advancement_messages: true,
            cooldown_failed_beehive_releases: true,
            send_command_feedback: true,
            global_sound_events: true,
        }
    }
}

/// The distance shape used by Paper's despawn ranges.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum DespawnShape {
    /// Euclidean distance in all three axes.
    #[default]
    Sphere,
    /// Horizontal distance plus an independent vertical component.
    Cylinder,
}

/// Paper's soft and hard despawn ranges, indexed by mob category.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DespawnRanges {
    /// Soft ranges: beyond this, an idle mob may randomly despawn.
    pub soft: [i32; 8],
    /// Hard ranges: beyond this, an eligible mob despawns immediately.
    pub hard: [i32; 8],
    /// How the range components are compared.
    pub shape: DespawnShape,
}

impl Default for DespawnRanges {
    fn default() -> Self {
        Self {
            soft: [32; 8],
            hard: [128; 8],
            shape: DespawnShape::Sphere,
        }
    }
}

/// The level facts the block rules read (M9 design D13, D22; M9b design D4).
///
/// The dimension's facts (the first four fields) are refreshed whenever the application builds
/// a view of the level; the level's facts (sea level and seed) and its time and weather facts
/// are computed once per tick after the clocks and weather (M9b D41), so every phase of a tick
/// sees one value. The default is an overworld at the start of a clear day on Easy.
#[derive(Debug, Clone, Copy, PartialEq)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "independent facts of the dimension and the weather"
)]
pub struct Environment {
    /// The dimension type id, e.g. `minecraft:the_nether` (M12: the bed rule and the respawn
    /// anchors read its attributes).
    pub dimension: &'static str,
    /// The level's dimension key (`Level.dimension()`), e.g. `minecraft:overworld`: the
    /// dimension a `GlobalPos` names (a lodestone compass, a respawn configuration). Equal to
    /// [`Environment::dimension`] for every vanilla dimension, different for a custom
    /// dimension type.
    pub level_id: &'static str,
    /// `gameplay/fast_lava` (the nether).
    pub fast_lava: bool,
    /// `gameplay/water_evaporates` (the nether).
    pub water_evaporates: bool,
    /// The dimension type's `has_skylight`.
    pub has_skylight: bool,
    /// The dimension type's `infiniburn` block tag (without `#`), e.g.
    /// `minecraft:infiniburn_overworld`.
    pub infiniburn: &'static str,
    /// The generator's sea level (flat −63, noise 63).
    pub sea_level: i32,
    /// The hashed world seed of the biome zoom (`BiomeManager.obfuscateSeed`).
    pub biome_zoom_seed: i64,
    /// The world seed (`getSeed`), read by the features placed into the live world.
    pub world_seed: i64,
    /// `skyDarken`: `(int) (15 − gameplay/sky_light_level)` (M9b D6; 0 until the attribute
    /// layers are evaluated).
    pub sky_darken: i32,
    /// `visual/sun_angle`, in degrees.
    pub sun_angle: f32,
    /// `gameplay/eyeblossom_open`: open, closed, or neither (`None`, the default state).
    pub eyeblossom_open: Option<bool>,
    /// `gameplay/turtle_egg_hatch_chance` (vanilla's default 0.002 when no timeline lifts it).
    pub turtle_egg_hatch_chance: f32,
    /// `Level.isRaining`: the dimension can have weather and the rain level is above 0.2.
    pub raining: bool,
    /// `Level.isThundering`: the dimension can have weather and the thunder level is above 0.9.
    pub thundering: bool,
    /// The rain level, 0–1.
    pub rain_level: f32,
    /// The thunder level times the rain level, 0–1 (`Level.getThunderLevel`, which already
    /// multiplies by the rain level).
    pub thunder_level: f32,
    /// The difficulty id (0 peaceful, 1 easy, 2 normal, 3 hard).
    pub difficulty: i32,
    // M11a (design D9, D10).
    /// The level's day time (`getDayTime`; local difficulty).
    pub day_time: i64,
    /// The moon brightness (`getMoonBrightness`; local difficulty).
    pub moon_brightness: f32,
    /// `gameplay/monsters_burn`: monsters of `#minecraft:burn_in_daylight` burn in daylight.
    pub monsters_burn: bool,
    /// `gameplay/piglins_zombify` (M11c1 HG): piglins and hoglins zombify here (on outside
    /// the nether).
    pub piglins_zombify: bool,
    /// `gameplay/creaking_active` (M11c2 CK): creaking hearts are awake (at night).
    pub creaking_active: bool,
    /// `gameplay/nether_portal_spawns_piglin`: a nether portal's random tick can spawn a
    /// zombified piglin (true in the nether and the end).
    pub nether_portal_spawns_piglin: bool,
    /// Paper's `environment.nether-ceiling-void-damage-height` (disabled, `None`, by
    /// default): refreshed from the server settings by the application.
    pub nether_ceiling_void_damage_height: Option<i32>,
    /// Spigot's `enable-zombie-pigmen-portal-spawns` (default true): nether portals
    /// spawn zombified piglins on their random tick. Refreshed from the settings.
    pub enable_zombie_pigmen_portal_spawns: bool,
    /// Paper's `entities.behavior.nerf-pigmen-from-nether-portals` (default false):
    /// portal-spawned piglins are unaware. Refreshed from the settings.
    pub nerf_pigmen_from_nether_portals: bool,
    /// Paper's `unsupported-settings` (all off by default). Refreshed from the settings.
    pub unsupported: UnsupportedSettings,
    /// Whether the server loads the end (`allow-end`): without it an end portal leads
    /// nowhere. Refreshed from the server's levels.
    pub end_loaded: bool,
}

impl Environment {
    /// Whether `y` is at or above the nether ceiling height (Paper's ceiling branch of
    /// `checkBelowWorld`, and its portal search and creation limits): only in the nether,
    /// only when the setting is a height.
    pub fn at_nether_ceiling_void(&self, y: f64) -> bool {
        self.dimension == "minecraft:the_nether"
            && self
                .nether_ceiling_void_damage_height
                .is_some_and(|height| y >= f64::from(height))
    }
}

impl Default for Environment {
    fn default() -> Self {
        Self {
            dimension: "minecraft:overworld",
            level_id: "minecraft:overworld",
            fast_lava: false,
            water_evaporates: false,
            has_skylight: true,
            infiniburn: "minecraft:infiniburn_overworld",
            sea_level: 63,
            biome_zoom_seed: 0,
            world_seed: 0,
            sky_darken: 0,
            sun_angle: 0.0,
            eyeblossom_open: None,
            turtle_egg_hatch_chance: 0.002,
            raining: false,
            thundering: false,
            rain_level: 0.0,
            thunder_level: 0.0,
            difficulty: 1,
            day_time: 0,
            moon_brightness: 0.0,
            monsters_burn: false,
            piglins_zombify: true,
            creaking_active: false,
            nether_portal_spawns_piglin: false,
            nether_ceiling_void_damage_height: None,
            enable_zombie_pigmen_portal_spawns: true,
            nerf_pigmen_from_nether_portals: false,
            unsupported: UnsupportedSettings::default(),
            end_loaded: true,
        }
    }
}

/// A player in the level, as the fire, growth and entity rules see them (M9b design D4; M10
/// design D5): the application builds the snapshot when it creates a block world, like
/// [`ContainerViewer`]s.
#[derive(Debug, Clone, Copy, PartialEq)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "independent facts of the player"
)]
pub struct PlayerFacts {
    /// The player's entity id.
    pub entity_id: i32,
    /// The id of the player's scoreboard team (`crate::scoreboard::TeamRules`), `None` when
    /// teamless.
    pub team: Option<u16>,
    /// The player's feet position (`Entity.position`).
    pub feet: Vec3,
    /// The player's box (standing or crouching).
    pub bounding_box: Aabb,
    /// The eye position.
    pub eyes: Vec3,
    /// The game mode.
    pub game_mode: plank_types::GameMode,
    /// Alive (not dead or dying).
    pub alive: bool,
    /// `Entity.invulnerableTime` (the temporary invulnerability window; `isInvulnerable`).
    pub invulnerable_time: i32,
    /// The permanent `Invulnerable` flag.
    pub invulnerable: bool,
    /// `isSilent()`.
    pub silent: bool,
    /// Sneaking (the shift key is down).
    pub sneaking: bool,
    /// Flying in creative (`abilities.flying`).
    pub creative_flying: bool,
    /// Whether the player is a spectator.
    pub spectator: bool,
    /// On the ground (the last accepted move).
    pub on_ground: bool,
    /// `isInPowderSnow` (set by the player's inside pass: any touched powder snow, not only
    /// the feet block).
    pub in_powder_snow: bool,
    /// The entity id of the vehicle the player rides (M11d SK-R: the player side of a rider
    /// link; 26.4's explosion rules read it as `isPassenger`), `None` when it rides nothing.
    pub vehicle: Option<i32>,
    /// `getLastClientInput`: the keys of the last player-input packet.
    pub input: crate::entity::riding::RideInput,
    // M11a (design §2): what mobs read about players.
    /// Sprinting.
    pub sprinting: bool,
    /// `isSwimming()`: the swimming pose (sprinting with the eyes under water, kept while in
    /// water), not merely sprinting in water.
    pub swimming: bool,
    /// Invisible (the invisibility effect).
    pub invisible: bool,
    /// The item ids in the main hand and the off hand.
    pub hands: [plank_items::ItemId; 2],
    /// The item id in the head slot.
    pub head: plank_items::ItemId,
    /// The item ids in the armour slots, feet to head (M11c1 PG: the gold rule).
    pub armor: [plank_items::ItemId; 4],
    /// The player's UUID (M11b: trial spawners save the players they detected).
    pub uuid: u128,
    /// The player's effective view distance in chunks (the chunk view's radius): entity
    /// tracking, and the boss bars of tracked bosses, stop at it.
    pub view_distance: i32,
    /// `Stats.TIME_SINCE_REST` in ticks (M11c1 PH: the phantom spawner's insomnia).
    pub time_since_rest: i32,
    /// The player's warden spawn tracker (M11c2 SC: the shrieker's warning levels).
    pub warden_tracker: crate::blocks::sculk::warden::WardenTracker,
    /// The bad omen amplifier, if the effect is active (the trial spawner converts it into a
    /// trial omen when it sees the player).
    pub bad_omen: Option<i32>,
    /// The trial omen's remaining duration, if the effect is active.
    pub trial_omen: Option<i32>,
    /// The spawn protection as it applies to this player (`isUnderSpawnProtection`), when the
    /// level has a spawn point; the application fills it from its settings and op list.
    pub spawn_protection: Option<crate::interaction::rules::SpawnProtection>,
    /// `minecraft:knockback_resistance` (a projectile's Punch push scales by
    /// `1 −` it; the entity rules read it for players through the port).
    pub knockback_resistance: f64,
    /// `minecraft:explosion_knockback_resistance` (Blast Protection; an explosion's
    /// push scales by `1 −` it).
    pub explosion_knockback_resistance: f64,
    /// `minecraft:block_interaction_range` (the brush's view ray reads it).
    pub block_interaction_range: f64,
    /// The movement the player's client last reported (`lastKnownClientMovement`): of the
    /// player, or of the vehicle it steers ([`crate::entity::riding::player_known_movement`]
    /// for `getKnownMovement`).
    pub known_movement: Vec3,
    /// `Player.getLuck`: the luck attribute, which death and archaeology loot read.
    pub luck: f32,
}

impl PlayerFacts {
    /// A standing survival player at `feet`: box 0.6 by 1.8, eyes at 1.62, alive, on the
    /// ground (tests and the facts' defaults).
    pub fn standing(entity_id: i32, feet: Vec3) -> Self {
        Self {
            entity_id,
            team: None,
            feet,
            bounding_box: [
                feet.x - 0.3,
                feet.y,
                feet.z - 0.3,
                feet.x + 0.3,
                feet.y + 1.8,
                feet.z + 0.3,
            ],
            eyes: Vec3::new(feet.x, feet.y + 1.62, feet.z),
            game_mode: plank_types::GameMode::Survival,
            alive: true,
            invulnerable_time: 0,
            invulnerable: false,
            silent: false,
            sneaking: false,
            creative_flying: false,
            spectator: false,
            on_ground: true,
            in_powder_snow: false,
            vehicle: None,
            input: crate::entity::riding::RideInput::default(),
            sprinting: false,
            swimming: false,
            invisible: false,
            hands: [plank_items::ItemId::AIR; 2],
            head: plank_items::ItemId::AIR,
            armor: [plank_items::ItemId::AIR; 4],
            uuid: u128::from(entity_id.cast_unsigned()),
            view_distance: 10,
            time_since_rest: 0,
            warden_tracker: crate::blocks::sculk::warden::WardenTracker::default(),
            bad_omen: None,
            trial_omen: None,
            spawn_protection: None,
            knockback_resistance: 0.0,
            explosion_knockback_resistance: 0.0,
            block_interaction_range: 4.5,
            known_movement: Vec3::ZERO,
            luck: 0.0,
        }
    }
}

/// A player who has a container menu open, as the opener rechecks see them (M9 design D17):
/// the application builds the snapshot when it creates a block world.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ContainerViewer {
    /// The player's entity id.
    pub entity_id: i32,
    /// The container block the menu shows.
    pub target: BlockPos,
    /// The other half, when the menu shows a double chest.
    pub other_half: Option<BlockPos>,
    /// The player's eye position.
    pub eyes: Vec3,
    /// The player's `minecraft:block_interaction_range`.
    pub interaction_range: f64,
}

/// A level's blocks, block entities and scheduled ticks, as the game rules see them.
///
/// Required methods are storage (implemented by the application over its chunks); provided
/// methods are the rules and should not be overridden.
pub trait BlockWorld {
    /// This world as a trait object (implementations return `self`).
    fn as_dyn(&self) -> &dyn BlockWorld;
    /// This world as a mutable trait object (implementations return `self`).
    fn as_dyn_mut(&mut self) -> &mut dyn BlockWorld;

    /// The entities a move can collide with: the context's, unless a view of the blocks
    /// alone lends the level's store.
    fn collider_entities(&self) -> &crate::entity::store::EntityStore {
        &self.context_ref().entities
    }

    /// Lowest block Y.
    fn min_y(&self) -> i32;
    /// Height in blocks.
    fn height(&self) -> i32;
    /// Whether the chunk of `pos` is loaded and usable.
    fn is_loaded(&self, pos: BlockPos) -> bool;
    /// The state at `pos`: air in unloaded chunks and outside the build height.
    fn state(&self, pos: BlockPos) -> u16;
    /// The highest block of column `(x, z)` in the world surface, ocean floor and motion
    /// blocking heightmaps, one below the lowest block where none matches; `None` when the
    /// world keeps no current heightmaps for it (the caller reads the blocks).
    fn column_tops(&self, _x: i32, _z: i32) -> Option<[i32; 3]> {
        None
    }
    /// Whether stored entities of the chunk of `pos` still wait to join the entity store, so
    /// that a search for entities would miss them.
    fn entities_pending(&self, _pos: BlockPos) -> bool {
        false
    }
    /// Writes a state into a loaded chunk like [`plank_world::Chunk::set_block_state`].
    fn write_state(&mut self, pos: BlockPos, state: u16) -> Option<BlockWrite>;
    /// The block entity at `pos`.
    fn block_entity(&self, pos: BlockPos) -> Option<&BlockEntity>;
    /// The block entity at `pos`, mutable (the chunk becomes unsaved). Drops the live entry
    /// at `pos` ([`BlockEntityStore::invalidate`], D15).
    fn block_entity_mut(&mut self, pos: BlockPos) -> Option<&mut BlockEntity>;
    /// The block entity at `pos`, mutable, quietly: neither drops the live entry at `pos` nor
    /// makes the chunk unsaved (M9b design D23). Tickers write the keys they own through it
    /// on every tick that changes them, as vanilla changes them without `setChanged`.
    fn block_entity_quiet_mut(&mut self, pos: BlockPos) -> Option<&mut BlockEntity>;
    /// Stores a block entity at `pos`, returning the one it replaced. Drops the live entry at
    /// `pos` (D15).
    fn put_block_entity(&mut self, pos: BlockPos, entity: BlockEntity) -> Option<BlockEntity>;
    /// Removes the block entity at `pos`. Drops the live entry at `pos` (D15).
    fn take_block_entity(&mut self, pos: BlockPos) -> Option<BlockEntity>;
    /// `sendBlockUpdated`: queue `pos` for the next chunk broadcast.
    fn block_changed(&mut self, pos: BlockPos);
    /// `BlockEntity.setChanged`'s `sendBlockUpdated` without a state change: only the
    /// block entity data goes out, no `block_update` (a decorated pot's item change).
    /// The default queues a full block change.
    fn block_entity_changed(&mut self, pos: BlockPos) {
        self.block_changed(pos);
    }
    /// Whether an entity that blocks building (a player, not a spectator) intersects `aabb`
    /// (absolute coordinates).
    fn obstructing(&self, aabb: &Aabb) -> bool;
    /// The scheduled ticks of the chunk of `pos`, when loaded.
    fn ticks(&self, pos: BlockPos) -> Option<&ScheduledTicks>;
    /// The scheduled ticks of the chunk of `pos`, mutable (the chunk becomes unsaved).
    fn ticks_mut(&mut self, pos: BlockPos) -> Option<&mut ScheduledTicks>;
    /// The level's game time.
    fn game_time(&self) -> i64;
    /// The level's world border (vanilla `Level.getWorldBorder`). A world that has none
    /// answers with vanilla's default border.
    fn world_border(&self) -> WorldBorder {
        WorldBorder::new()
    }
    /// The rules' long-lived state ([`WorldContext`]).
    fn context(&mut self) -> &mut WorldContext;
    /// The rules' long-lived state, read-only.
    fn context_ref(&self) -> &WorldContext;

    /// The exploration-map seam of this world (the structure search and the map store),
    /// when the level has maps. The loot engine holds the world shared while it applies
    /// functions, so the seam changes its state behind interior mutability. The default
    /// makes no maps.
    fn exploration_maps(&self) -> Option<&dyn crate::exploration::ExplorationMaps> {
        None
    }
    /// `ServerLevel.findNearestMapStructure(#minecraft:eye_of_ender_located, pos, 100,
    /// false)`: the reference position of the nearest stronghold start within 100 chunks
    /// of `pos`, when this level can locate structures. The default locates none.
    fn find_nearest_eye_structure(&self, _pos: BlockPos) -> Option<BlockPos> {
        None
    }
    /// `ServerLevel.findNearestMapStructure(#minecraft:dolphin_located, pos, 50, false)`:
    /// the treasure a fed dolphin leads to, when this level can locate structures.
    fn find_nearest_dolphin_structure(&self, _pos: BlockPos) -> Option<BlockPos> {
        None
    }
    /// The per-block behaviour (normally [`blocks::vanilla`]).
    fn behaviour(&self) -> &'static dyn BlockBehaviour;
    /// The loaded chunk at `pos` (the random-tick lists of its sections).
    fn chunk_at(&self, pos: ChunkPos) -> Option<&Chunk>;
    /// Whether the chunk at `pos` is block ticking (D5): scheduled ticks, block events and
    /// block entities run there.
    fn is_block_ticking(&self, pos: ChunkPos) -> bool;
    /// Whether the chunk at `pos` is entity ticking (D5, `isPositionEntityTicking`): the
    /// smaller area where entities move. A world that does not tell them apart answers like
    /// [`Self::is_block_ticking`].
    fn is_entity_ticking(&self, pos: ChunkPos) -> bool {
        self.is_block_ticking(pos)
    }
    /// The players with a container menu open (D17), as of the world's creation.
    fn container_viewers(&self) -> &[ContainerViewer];
    /// The players in the level (M9b D4), as of the world's creation.
    fn players(&self) -> &[PlayerFacts];

    /// Whether [`state`](BlockWorld::state) is exactly the block of the chunk
    /// [`chunk_at`](BlockWorld::chunk_at) answers, and air without one. A pass that reads many
    /// blocks may then keep a section of that chunk (the explosion's rays).
    fn state_reads_chunks(&self) -> bool {
        false
    }

    /// Paper's `getBlockStateIfLoaded`: the state at `pos`, `None` in an unloaded chunk.
    fn state_if_loaded(&self, pos: BlockPos) -> Option<u16> {
        self.is_loaded(pos).then(|| self.state(pos))
    }

    /// Visits [`BlockWorld::state_if_loaded`] of every position from `min` to `max`
    /// (inclusive), Y then Z then X ascending, skipping unloaded ones. Worlds backed by
    /// chunks override it to look each chunk up once ([`for_each_chunk_state`]): the entity
    /// physics reads its collision boxes this way.
    fn for_each_state(&self, min: BlockPos, max: BlockPos, visit: &mut dyn FnMut(BlockPos, u16)) {
        for y in min.y..=max.y {
            for z in min.z..=max.z {
                for x in min.x..=max.x {
                    let pos = BlockPos::new(x, y, z);
                    if let Some(state) = self.state_if_loaded(pos) {
                        visit(pos, state);
                    }
                }
            }
        }
    }

    /// `Level.setBlock(pos, state, flags, limit)`; see the module documentation. Returns
    /// whether the state was written (vanilla's result).
    fn set_block(&mut self, pos: BlockPos, state: u16, flags: UpdateFlags, limit: i32) -> bool {
        set_block(self.as_dyn_mut(), pos, state, flags, limit)
    }

    /// `Level.setBlock(pos, state, flags)` with the default limit (512).
    fn set_block_default(&mut self, pos: BlockPos, state: u16, flags: UpdateFlags) -> bool {
        set_block(self.as_dyn_mut(), pos, state, flags, UPDATE_LIMIT)
    }

    /// Whether Paper's `captureTreeGeneration` is on for this world ([`tree_capture`]): its
    /// writes are recorded instead of applied.
    fn captures_trees(&self) -> bool {
        false
    }

    /// The states recorded by Paper's tree capture so far, in first-write order (empty when
    /// [`BlockWorld::captures_trees`] is off). A feature placed over the live world reads
    /// them on top of the loaded chunks.
    fn captured_states(&self) -> Vec<(BlockPos, u16)> {
        Vec::new()
    }

    /// The lightning rods (the `lightning_rod` point of interest: every state of
    /// `#lightning_rods`) whose X and Z lie within `radius` of `center`'s, in the sections from
    /// `(center.y − radius) >> 4` to `(center.y + radius) >> 4` (M11c1 decision L6, Paper's
    /// point-of-interest walk). The default reads the loaded chunks
    /// ([`crate::blocks::lightning_rod::scan_rods`]); the server's level answers from its
    /// point-of-interest index.
    fn lightning_rods_in_square(&self, center: BlockPos, radius: i32) -> Vec<BlockPos> {
        crate::blocks::lightning_rod::scan_rods(self.as_dyn(), center, radius)
    }

    /// `PoiManager.find` for a `minecraft:meeting` point within `radius` of `center` (the
    /// wandering trader spawner's reference position): the first in the source's query order,
    /// `None` when none is indexed. A level with a POI index answers it
    /// ([`PoiManager::find_meeting_point`](crate::village::poi::PoiManager::find_meeting_point));
    /// a view without one answers `None`.
    fn meeting_point_near(&self, center: BlockPos, radius: i32) -> Option<BlockPos>;

    /// The level's point-of-interest index, when the level keeps one (M11e BJ and BR: the
    /// villager job claims, the breeding bed claim and the golem agreement read village
    /// points of interest). The default answers `None`; a level that owns a
    /// [`PoiManager`](crate::village::poi::PoiManager) answers it here (the application wires
    /// its live `PoiLevel`). Searches see only the sections the caller loaded, like vanilla's
    /// `getOrLoad` after its chunk loads.
    fn poi_manager(&mut self) -> Option<&mut crate::village::poi::PoiManager> {
        None
    }

    /// `PoiManager.getType(pos)`: the point-of-interest type at `pos` when its section is
    /// loaded. The default has no POI index; the server's level answers from its POI store.
    fn poi_type(&self, pos: BlockPos) -> Option<crate::village::poi::PoiKind> {
        let _ = pos;
        None
    }

    /// `PoiManager.findAllWithType`: the positions of `kind` within `radius` of `center`
    /// accepted by `filter`, in the manager's scan order. The default has no POI index.
    fn poi_find_all_with_type(
        &self,
        kind: crate::village::poi::PoiKind,
        filter: &mut dyn FnMut(BlockPos) -> bool,
        center: BlockPos,
        radius: i32,
        occupancy: crate::village::poi::Occupancy,
    ) -> Vec<BlockPos> {
        let _ = (kind, filter, center, radius, occupancy);
        Vec::new()
    }

    /// `PoiManager.findClosestWithType`: the closest record whose type `matches` within
    /// `radius` of `center`, and its type (the first of the scan order on a tie). The default
    /// has no POI index.
    fn poi_find_closest(
        &self,
        matches: &dyn Fn(crate::village::poi::PoiKind) -> bool,
        center: BlockPos,
        radius: i32,
        occupancy: crate::village::poi::Occupancy,
    ) -> Option<(crate::village::poi::PoiKind, BlockPos)> {
        let _ = (matches, center, radius, occupancy);
        None
    }

    /// `PoiManager.sectionsToVillage`: the section's distance level to the nearest village
    /// center (`MAX_VILLAGE_DISTANCE + 1` when there is none, the empty manager's answer).
    fn poi_sections_to_village(&self, pos: plank_types::SectionPos) -> i32 {
        let _ = pos;
        crate::village::poi::MAX_VILLAGE_DISTANCE + 1
    }

    /// The level's raids (M11e RV): the `minecraft:raids` saved data, for the raider goals.
    /// The default answers `None`; a level that owns a
    /// [`RaidLevel`](crate::village::raid_store::RaidLevel) answers it here. The transient
    /// runtimes are in [`WorldContext::raids`].
    ///
    /// The villager raid brain (M11e RB) reads the raid at a position through
    /// `crate::village::raid::raid_at` over this seam and the runtimes.
    fn raid_level(&mut self) -> Option<&mut dyn crate::village::raid_store::RaidLevel> {
        None
    }

    /// The level's raids saved data for a read through a shared view (the omen rules ask the
    /// level what raid is near a player without changing it). The default has none.
    fn raid_store(&self) -> Option<&crate::village::raid_store::RaidsStore> {
        None
    }

    /// The occupied village points of interest within `radius` of `center`, in the manager's
    /// query order (`PoiManager.getInRange` over `#minecraft:village` with `IS_OCCUPIED`: the
    /// raid's village centre is their average). The default has no POI index.
    fn village_pois_in_range(&self, center: BlockPos, radius: i32) -> Vec<BlockPos> {
        let _ = (center, radius);
        Vec::new()
    }

    /// The beehives and bee nests (the `beehive` and `bee_nest` points of interest) whose X
    /// and Z lie within `radius` of `center`'s, in the sections from `(center.y - radius) >>
    /// 4` to `(center.y + radius) >> 4` (M11d BE: the bee's hive locator, Paper's
    /// point-of-interest walk). The default knows none; the server's level answers from its
    /// point-of-interest index.
    fn bee_hives_in_square(&self, center: BlockPos, radius: i32) -> Vec<BlockPos> {
        let _ = (center, radius);
        Vec::new()
    }

    /// Posts a game event at `origin` (M11c2 GE): the listeners of the level hear it.
    ///
    /// A no-op when no listener is registered, so emitters can call it everywhere.
    fn post_game_event(
        &mut self,
        event: game_event::GameEvent,
        origin: Vec3,
        context: &game_event::GameEventContext,
    ) -> bool {
        game_event::post_game_event(self.as_dyn_mut(), event, origin, context)
    }

    /// Hands one game event delivery to its owner (M11c2 GE), which updates its own record
    /// (a sculk block entity's vibration data, a warden's) and returns whether it handled it.
    ///
    /// The default ignores it: a level whose block entities or entities hold listeners
    /// overrides this and routes the delivery by [`Delivery::key`](game_event::Delivery).
    fn handle_game_event(
        &mut self,
        delivery: game_event::Delivery,
        event: game_event::GameEvent,
        context: &game_event::GameEventContext,
        origin: Vec3,
    ) -> bool {
        game_event::route_delivery(self.as_dyn_mut(), delivery, event, context, origin)
    }

    /// `Level.isInsideBuildHeight`.
    fn inside_build_height(&self, y: i32) -> bool {
        let above_floor = i64::from(y) - i64::from(self.min_y());
        (0..i64::from(self.height())).contains(&above_floor)
    }

    /// `Level.isInValidBounds`: inside the build height, in a chunk a level can hold. Block
    /// reads and writes ask this; the world border is no part of it.
    fn in_valid_bounds(&self, pos: BlockPos) -> bool {
        let valid = |block: i32| (block >> 4).unsigned_abs() <= MAX_CHUNK_COORDINATE;
        self.inside_build_height(pos.y) && valid(pos.x) && valid(pos.z)
    }

    /// `Level.isInWorldBounds`: inside the build height and the fixed limit of 30,000,000
    /// blocks. Commands, explosion rays and a few items ask this; the world border is no
    /// part of it either.
    fn in_world_bounds(&self, pos: BlockPos) -> bool {
        let limit = -WORLD_LIMIT..WORLD_LIMIT;
        self.inside_build_height(pos.y) && limit.contains(&pos.x) && limit.contains(&pos.z)
    }
}

/// `Level.MAX_LEVEL_SIZE`.
pub const WORLD_LIMIT: i32 = 30_000_000;

/// `ChunkPyramid.MAX_CHUNK_COORDINATE_VALUE`: the last chunk of the packed block coordinates
/// (2,097,151) less the margin generation needs, (32 + 12 + 1) × 2 chunks.
const MAX_CHUNK_COORDINATE: u32 = 2_097_061;

/// `ServerLevel.canSpreadFireAround` (M9b design D4; FL §1.14): `fire_spread_radius_around_player`
/// −1 allows it everywhere; otherwise some player who is not a spectator must stand closer
/// (Euclidean, from the feet) than the radius to the block's lower corner, so a radius of 0
/// or less allows it nowhere.
pub fn can_spread_fire_around(world: &dyn BlockWorld, pos: BlockPos) -> bool {
    let radius = world.context_ref().rules.fire_spread_radius_around_player;
    if radius == -1 {
        return true;
    }
    let corner = Vec3::new(f64::from(pos.x), f64::from(pos.y), f64::from(pos.z));
    world.players().iter().any(|player| {
        let (dx, dy, dz) = (
            player.feet.x - corner.x,
            player.feet.y - corner.y,
            player.feet.z - corner.z,
        );
        !player.spectator && (dx * dx + dy * dy + dz * dz).sqrt() < f64::from(radius)
    })
}

/// [`BlockWorld::for_each_state`] over chunks: `chunk_of` answers `None` for an unloaded
/// chunk and `Some(None)` for a loaded one with no data (air), and is asked once per chunk
/// run instead of once per block.
pub fn for_each_chunk_state<'c>(
    min: BlockPos,
    max: BlockPos,
    mut chunk_of: impl FnMut(ChunkPos) -> Option<Option<&'c Chunk>>,
    visit: &mut dyn FnMut(BlockPos, u16),
) {
    if min.x > max.x {
        return;
    }
    let mut cached: Option<(ChunkPos, Option<Option<&'c Chunk>>)> = None;
    for y in min.y..=max.y {
        for z in min.z..=max.z {
            let mut start = min.x;
            loop {
                let end = max.x.min(start | 15);
                let chunk_pos = BlockPos::new(start, y, z).chunk();
                let chunk = match cached {
                    Some((at, chunk)) if at == chunk_pos => chunk,
                    _ => {
                        let chunk = chunk_of(chunk_pos);
                        cached = Some((chunk_pos, chunk));
                        chunk
                    }
                };
                if let Some(chunk) = chunk {
                    // `& 15` keeps each local coordinate in 0..=15.
                    #[allow(clippy::cast_sign_loss)]
                    let (lx, lz) = ((start & 15) as usize, (z & 15) as usize);
                    let row = (start..=end).map(|x| BlockPos::new(x, y, z));
                    match chunk {
                        Some(chunk) if chunk.has_debug_blocks() => {
                            for (x, pos) in (lx..).zip(row) {
                                visit(pos, chunk.block(x, y, lz));
                            }
                        }
                        Some(chunk) => {
                            #[cfg(test)]
                            tests::SECTION_SELECTIONS.with(|n| n.set(n.get() + 1));
                            let offset = i64::from(y) - i64::from(chunk.min_y());
                            let section = usize::try_from(offset).ok().and_then(|offset| {
                                Some((chunk.sections().get(offset >> 4)?, offset & 15))
                            });
                            if let Some((section, ly)) = section {
                                for (x, pos) in (lx..).zip(row) {
                                    visit(pos, section.block(x, ly, lz));
                                }
                            } else {
                                for pos in row {
                                    visit(pos, 0);
                                }
                            }
                        }
                        None => {
                            for pos in row {
                                visit(pos, 0);
                            }
                        }
                    }
                }
                if end == max.x {
                    break;
                }
                start = end + 1;
            }
        }
    }
}

/// `Level.setBlock`; see the module documentation.
pub fn set_block(
    world: &mut dyn BlockWorld,
    pos: BlockPos,
    state: u16,
    flags: UpdateFlags,
    limit: i32,
) -> bool {
    if !world.in_valid_bounds(pos) || !world.is_loaded(pos) {
        return false;
    }
    let Some(write) = world.write_state(pos, state) else {
        return false;
    };
    if !place_in_chunk(world, pos, state, flags, write) {
        return false;
    }
    if world.state(pos) != state {
        return true;
    }
    let old = write.old;
    if flags.contains(UpdateFlags::CLIENTS) {
        world.block_changed(pos);
        // M11a: `PathNavigation` hears the change (Paper's `update-pathfinding-on-block-update`).
        crate::entity::ai::navigation::on_block_updated(world, pos, old, state);
    }
    if flags.contains(UpdateFlags::NEIGHBORS) {
        notify_neighbors(world, pos, old, state);
    }
    if !flags.contains(UpdateFlags::KNOWN_SHAPE) && limit > 0 {
        let neighbour_flags = flags.without(UpdateFlags::SUPPRESS_DROPS | UpdateFlags::NEIGHBORS);
        let behaviour = world.behaviour();
        behaviour.update_indirect_neighbour_shapes(world, old, pos, neighbour_flags, limit - 1);
        blocks::shape_update::update_neighbour_shapes(
            world,
            state,
            pos,
            neighbour_flags,
            limit - 1,
        );
        behaviour.update_indirect_neighbour_shapes(world, state, pos, neighbour_flags, limit - 1);
    }
    if !flags.contains(UpdateFlags::SKIP_POI) {
        world.context().events.poi_changed(pos.section());
    }
    true
}

/// Step 7 of `setBlock` with [`UpdateFlags::NEIGHBORS`] (`notifyAndUpdatePhysics`, RS §1.2):
/// the six neighbours hear that the `old` block changed, then, when `state` (the new state)
/// has an analog output, the comparators around `pos` are told
/// ([`crate::redstone::signal::update_neighbour_for_output_signal`]).
pub fn notify_neighbors(world: &mut dyn BlockWorld, pos: BlockPos, old: u16, state: u16) {
    updater::update_neighbors_at(world, pos, block_id(old), None);
    if world.behaviour().has_analog_output(state) {
        crate::redstone::signal::update_neighbour_for_output_signal(world, pos, block_id(state));
    }
}

/// `ServerLevel.updateNeighboursOnBlockSet(pos, oldState)` (what `/setblock` and `/fill` run
/// after placing, unless `strict`): a replaced block tells its neighbours it is gone
/// (`affectNeighborsAfterRemoval`), the six neighbours get a neighbour update from the new
/// block, then the output-signal step for a new state with an analog output (RS §1.2).
pub fn update_neighbours_on_block_set(world: &mut dyn BlockWorld, pos: BlockPos, old: u16) {
    let new = world.state(pos);
    if block_id(old) != block_id(new) {
        world
            .behaviour()
            .affect_neighbors_after_removal(world, old, pos, false);
    }
    updater::update_neighbors_at(world, pos, block_id(new), None);
    if world.behaviour().has_analog_output(new) {
        crate::redstone::signal::update_neighbour_for_output_signal(world, pos, block_id(new));
    }
}

/// The rules part of `LevelChunk.setBlockState` after the section write: light work, block
/// entity removal and creation, `affectNeighborsAfterRemoval`, `onPlace`. Returns `false`
/// when a side effect replaced the block (vanilla returns `null`).
fn place_in_chunk(
    world: &mut dyn BlockWorld,
    pos: BlockPos,
    state: u16,
    flags: UpdateFlags,
    write: BlockWrite,
) -> bool {
    let old = write.old;
    let events = &mut world.context().events;
    if let Some(empty) = write.emptiness {
        events.push_light(LightWork::SectionEmptiness {
            section: pos.section(),
            empty,
        });
    }
    if write.light_changed {
        events.push_light(LightWork::CheckBlock(pos));
    }
    let new_block = block_id(state);
    let block_changed = block_id(old) != new_block;
    let moved_by_piston = flags.contains(UpdateFlags::MOVE_BY_PISTON);
    let behaviour = world.behaviour();
    if block_changed && blocks::has_block_entity(old) && !blocks::keeps_block_entity(state, old) {
        if !flags.contains(UpdateFlags::SKIP_BLOCK_ENTITY_SIDE_EFFECTS)
            && let Some(entity) = world.block_entity(pos).cloned()
        {
            // The drops would leave out a locked stack: the block stays.
            if crate::loot::drops::holds_locked_stack(&entity) {
                world.write_state(pos, old);
                return false;
            }
            behaviour.pre_remove_side_effects(world, pos, old, &entity);
        }
        if let Some(removed) = world.take_block_entity(pos) {
            crate::block_entity::set_removed(world, pos, &removed);
        }
    }
    if (block_changed || blocks::is_rail(state))
        && (flags.contains(UpdateFlags::NEIGHBORS) || moved_by_piston)
    {
        behaviour.affect_neighbors_after_removal(world, old, pos, moved_by_piston);
    }
    if block_id(world.state(pos)) != new_block {
        return false;
    }
    if !flags.contains(UpdateFlags::SKIP_ON_PLACE) {
        behaviour.on_place(world, state, pos, old, moved_by_piston);
    }
    if let Some(kind) = plank_world::expected_block_entity(state)
        && block_id(world.state(pos)) == new_block
    {
        ensure_block_entity(world, pos, state, kind);
    }
    true
}

/// The block entity part of `LevelChunk.setBlockState`: a block entity of another type is
/// dropped with a warning event, and a missing one is created fresh, with the fields a fresh
/// vanilla block entity saves (`Items: []` for a chest, the empty texts of a sign, ...; see
/// [`blocks::families::block_entity::default_fields`]). Every block entity a block change
/// creates comes from here: placement, commands (`/setblock`, `/fill`) and shape updates.
///
/// A block entity that stays re-evaluates its ticker for the new state
/// (`updateBlockEntityTicker`, M9b D24): [`be_tickers::ticks`] may depend on the state.
fn ensure_block_entity(world: &mut dyn BlockWorld, pos: BlockPos, state: u16, kind: u32) {
    match world.block_entity(pos).map(|entity| entity.kind) {
        Some(existing) if existing == kind => {
            let context = world.context();
            context
                .tickers
                .update(pos, kind, state, &context.environment);
            return;
        }
        Some(existing) => {
            world
                .context()
                .events
                .push(WorldEvent::MismatchedBlockEntity {
                    pos,
                    kind: existing,
                    state,
                });
            world.take_block_entity(pos);
        }
        None => {}
    }
    if let Some(entity) = blocks::families::block_entity::new_for_block(kind, state, pos) {
        world.put_block_entity(pos, entity);
    }
}

/// `Block.updateOrDestroy`: applies a shape update's result. Air destroys the block (with
/// drops unless [`UpdateFlags::SUPPRESS_DROPS`]); another state is set with the flags minus
/// `SUPPRESS_DROPS`.
pub fn update_or_destroy(
    world: &mut dyn BlockWorld,
    old_state: u16,
    new_state: u16,
    pos: BlockPos,
    flags: UpdateFlags,
    limit: i32,
) {
    if new_state == old_state {
        return;
    }
    if plank_data::blocks::is_air(new_state) {
        destroy_block(
            world,
            pos,
            !flags.contains(UpdateFlags::SUPPRESS_DROPS),
            None,
            limit,
        );
    } else {
        set_block(
            world,
            pos,
            new_state,
            flags.without(UpdateFlags::SUPPRESS_DROPS),
            limit,
        );
    }
}

/// `LevelEvent.playParticlesAndSoundDestroyBlock`: the destroy particles and sound (2001)
/// for everyone, except that a silent entity in 26.4 sends the particles-only event (2014).
pub fn destroy_particles_event(
    world: &mut dyn BlockWorld,
    silent: bool,
    pos: BlockPos,
    state: u16,
) {
    let event = if silent && plank_data::game_data::current() == plank_data::GameVersion::V26_4 {
        2014
    } else {
        2001
    };
    world.context().events.push(WorldEvent::LevelEvent {
        event,
        pos,
        data: i32::from(state),
        global: false,
        except: None,
    });
}

/// `Level.destroyBlock`: break particles and sound for everyone (level event 2001, none for
/// fire and soul fire: [`crate::fire::place::spawns_destroy_particles`]), the drops when
/// `drop` ([`WorldEvent::DropResources`]), then the block becomes its fluid (or air) with
/// [`UpdateFlags::ALL`]. `false` for air or when nothing was written.
pub fn destroy_block(
    world: &mut dyn BlockWorld,
    pos: BlockPos,
    drop: bool,
    breaker: Option<i32>,
    limit: i32,
) -> bool {
    let state = world.state(pos);
    if plank_data::blocks::is_air(state)
        || crate::loot::drops::keeps_locked_stack(world.as_dyn(), pos)
    {
        return false;
    }
    if crate::fire::place::spawns_destroy_particles(state) {
        world.context().events.push(WorldEvent::LevelEvent {
            event: 2001,
            pos,
            data: i32::from(state),
            global: false,
            except: None,
        });
    }
    if drop {
        let record = WorldEvent::drop_resources(world, pos, state, breaker);
        world.context().events.push(record);
    }
    let destroyed = set_block(world, pos, fluid_block(state), UpdateFlags::ALL, limit);
    if destroyed {
        // `Level.destroyBlock`'s game event, with the breaker as its source entity.
        let context = breaker.map_or_else(
            || game_event::GameEventContext::of_state(state),
            |id| {
                game_event::GameEventContext::of_entity_and_state(
                    crate::entity::EntityRef::Stored(id),
                    state,
                )
            },
        );
        world.post_game_event(
            game_event::GameEvent::BLOCK_DESTROY,
            game_event::block_center(pos),
            &context,
        );
    }
    destroyed
}

/// `Level.removeBlock`: replaces the block with its fluid (or air), flags 3 (plus 64 for a
/// piston move).
pub fn remove_block(world: &mut dyn BlockWorld, pos: BlockPos, moved_by_piston: bool) -> bool {
    let state = world.state(pos);
    let mut flags = UpdateFlags::ALL;
    if moved_by_piston {
        flags |= UpdateFlags::MOVE_BY_PISTON;
    }
    set_block(world, pos, fluid_block(state), flags, UPDATE_LIMIT)
}

/// `getFluidState().createLegacyBlock()`: what a block leaves behind when removed. Water and
/// lava blocks keep their state, except that levels 9–15 (the same falling fluid as level 8)
/// come back as level 8; waterlogged and other water-holding blocks leave a water source,
/// everything else air ([`crate::fluids::state::FluidState::legacy_block`]).
pub fn fluid_block(state: u16) -> u16 {
    crate::fluids::state::fluid_state(state).legacy_block()
}

#[cfg(test)]
mod tests;
