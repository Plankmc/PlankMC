//! Plugin hooks and post-events (ADR 0022, `docs/plugin-hooks.md`).
//!
//! A **hook** is a synchronous question asked at a named point, before a mechanic commits:
//! the answer is a [`Decision`] that lets it run ([`Decision::Allow`]), stops it
//! ([`Decision::Cancel`]) or changes one of its values ([`Decision::Modify`]). An
//! **observer** learns what happened after the fact through an [`Observed`] post-event.
//!
//! The domain defines the [`GameHooks`] trait and calls it from inside the rules (a block
//! placement, a damage step, a block break); the application calls the same trait at its own
//! points (login, join and quit, chat, commands, item drops and pickups). Both reach it through
//! [`crate::world::WorldContext::hooks`], an `Arc<dyn GameHooks>` the composition root installs
//! like the other injected ports ([`crate::world::features::FeaturePlacer`],
//! [`crate::entity::players::PlayerPort`]). Its default, [`NoHooks`], allows everything and
//! observes nothing, so a server without plugins behaves byte for byte as before.
//!
//! The API is coarse on purpose: events carry ids and plain values (entity ids, UUIDs, block
//! states, positions, item ids and counts, strings), never references into game state, so a
//! future host can copy them across a WASM or JVM boundary. Every call also gets a [`Scope`]:
//! the level the event happens in, never a global server, so a region-threaded driver (M13)
//! can call hooks from several regions at once.
//!
//! Non-cancellable events (join, quit, death) document that a [`Decision::Cancel`] is treated
//! as [`Decision::Allow`].
//!
//! M11a (design §4) adds the mob hooks: spawn, target, death, breeding, love mode, age lock,
//! transform, combust, mob drops and pickups, door breaking, turtle-egg trampling, bow shots,
//! projectile launches, pathfinding, jumps, player-entity interaction, milking and egg
//! hatching, with their post-events. Each owner package wires its rows.
//!
//! M11b WPS adds the witch's potion hooks (ready, consume, throw), a mob's block change
//! (`EntityChangeBlockEvent`, a sheep's grazing, an enderman's pick-up and placement),
//! shearing, and the sheep's dye and regrowth.

pub mod recording;

use std::net::IpAddr;

use plank_items::ItemStack;
use plank_types::{BlockPos, TextComponent, Vec3};

use crate::entity::{EntityRef, RemovalReason};

/// A hook's answer.
#[derive(Debug, Clone, PartialEq, Default)]
pub enum Decision<M = ()> {
    /// Go on unchanged.
    #[default]
    Allow,
    /// Stop the mechanic; it rolls back what it already did, as the hook's documentation says.
    Cancel,
    /// Go on with this value instead of the original one.
    Modify(M),
}

impl<M> Decision<M> {
    /// Whether the mechanic must stop.
    pub const fn is_cancelled(&self) -> bool {
        matches!(self, Self::Cancel)
    }

    /// The replacement value, `None` for [`Decision::Allow`] and [`Decision::Cancel`].
    pub fn modification(self) -> Option<M> {
        match self {
            Self::Modify(value) => Some(value),
            Self::Allow | Self::Cancel => None,
        }
    }
}

/// Where an event happens: the level, never a global server (Folia's region rule, M13).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Scope {
    /// The level's key, e.g. `minecraft:overworld`.
    pub level: &'static str,
}

impl Scope {
    /// The scope of a level.
    pub const fn level(level: &'static str) -> Self {
        Self { level }
    }
}

/// A player, by entity id and UUID.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PlayerRef {
    /// The player's entity id in its level.
    pub entity_id: i32,
    /// The player's UUID.
    pub uuid: u128,
}

/// An item stack as hooks see it: the item id and the count (components are not copied).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ItemRef {
    /// The item id, e.g. `minecraft:stone`.
    pub item: &'static str,
    /// The count.
    pub count: i32,
}

impl ItemRef {
    /// The id and count of `stack`.
    pub fn of(stack: &ItemStack) -> Self {
        Self {
            item: stack.item().name(),
            count: stack.count(),
        }
    }
}

/// The stable ids of the hook points, as the catalogue (`docs/plugin-hooks.md`) lists them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum HookId {
    /// `player.pre_login`: Paper's `AsyncPlayerPreLoginEvent`.
    PreLogin,
    /// `player.join`: `PlayerJoinEvent`.
    Join,
    /// `player.quit`: `PlayerQuitEvent`.
    Quit,
    /// `player.chat`: `AsyncChatEvent`.
    Chat,
    /// `player.command`: `PlayerCommandPreprocessEvent`.
    Command,
    /// `block.break`: `BlockBreakEvent`.
    BlockBreak,
    /// `block.place`: `BlockPlaceEvent` and `BlockMultiPlaceEvent`.
    BlockPlace,
    /// `player.interact`: `PlayerInteractEvent`.
    Interact,
    /// `entity.damage`: `EntityDamageEvent`.
    Damage,
    /// `player.death`: `PlayerDeathEvent`.
    Death,
    /// `player.drop_item`: `PlayerDropItemEvent`.
    DropItem,
    /// `player.pickup_item`: `PlayerAttemptPickupItemEvent` / `EntityPickupItemEvent`.
    PickupItem,
    // M11a (design §4).
    /// `entity.spawn`: `CreatureSpawnEvent`.
    EntitySpawn,
    /// `entity.pre_spawn`: Paper's pre-spawn event.
    PreEntitySpawn,
    /// `entity.target`: `EntityTargetLivingEntityEvent`.
    EntityTarget,
    /// `entity.death`: `EntityDeathEvent` (non-player).
    EntityDeath,
    /// `entity.breed`: `EntityBreedEvent`.
    EntityBreed,
    /// `entity.enter_love_mode`: `EntityEnterLoveModeEvent`.
    EnterLoveMode,
    /// `player.toggle_age_lock`: `PlayerToggleEntityAgeLockEvent`.
    ToggleAgeLock,
    /// `entity.transform`: `EntityTransformEvent`.
    EntityTransform,
    /// `entity.combust`: `EntityCombustEvent` / `EntityCombustByEntityEvent`.
    EntityCombust,
    /// `entity.drop_item`: `EntityDropItemEvent`.
    EntityDropItem,
    /// `entity.pickup_item`: `EntityPickupItemEvent` (mobs).
    EntityPickupItem,
    /// `entity.break_door`: `EntityBreakDoorEvent`.
    EntityBreakDoor,
    /// `entity.interact`: `EntityInteractEvent`.
    EntityInteract,
    /// `entity.shoot_bow`: `EntityShootBowEvent`.
    EntityShootBow,
    /// `projectile.launch`: `ProjectileLaunchEvent`.
    ProjectileLaunch,
    /// `entity.pathfind`: `EntityPathfindEvent`.
    EntityPathfind,
    /// `entity.jump`: `EntityJumpEvent`.
    EntityJump,
    /// `player.interact_entity`: `PlayerInteractEntityEvent`.
    InteractEntity,
    /// `player.bucket_fill`: `PlayerBucketFillEvent`.
    BucketFill,
    /// `player.egg_throw`: `PlayerEggThrowEvent`.
    EggThrow,
    // M11b ES (enderman and slime).
    /// `entity.teleport`: `EntityTeleportEvent` (a mob's random teleport).
    EntityTeleport,
    /// `entity.change_block`: `EntityChangeBlockEvent` (an enderman's pick-up and placement).
    EntityChangeBlock,
    /// `entity.enderman_escape`: Paper's `EndermanEscapeEvent`.
    EndermanEscape,
    /// `entity.enderman_attack_player`: Paper's `EndermanAttackPlayerEvent`.
    EndermanAttackPlayer,
    /// `entity.slime_split`: `SlimeSplitEvent`.
    SlimeSplit,
    /// `entity.slime_pathfind`: Paper's slime pathfinder events (`SlimeTargetLivingEntityEvent`,
    /// `SlimeSwimEvent`, `SlimeWanderEvent`, `SlimeChangeDirectionEvent`).
    SlimePathfind,
    // M11b (CS).
    /// `entity.explosion_prime`: `ExplosionPrimeEvent` (a creeper about to explode).
    ExplosionPrime,
    /// `entity.creeper_ignite`: Paper's `CreeperIgniteEvent`.
    CreeperIgnite,
    // M11b (BJ).
    /// `entity.bat_toggle_sleep`: `BatToggleSleepEvent`.
    BatToggleSleep,
    // M11b FI.
    /// `player.bucket_entity`: `PlayerBucketEntityEvent` (`PlayerBucketFishEvent`).
    BucketEntity,
    /// `entity.puffer_fish_state_change`: `PufferFishStateChangeEvent`.
    PufferFishStateChange,
    // M11b WPS.
    /// `player.shear_entity`: `PlayerShearEntityEvent`.
    ShearEntity,
    /// `block.shear_entity`: `BlockShearEntityEvent`.
    BlockShearEntity,
    /// `entity.sheep_dye_wool`: `SheepDyeWoolEvent`.
    SheepDyeWool,
    /// `entity.sheep_regrow_wool`: `SheepRegrowWoolEvent`.
    SheepRegrowWool,
    /// `entity.witch_ready_potion`: `WitchReadyPotionEvent`.
    WitchReadyPotion,
    /// `entity.witch_consume_potion`: `WitchConsumePotionEvent`.
    WitchConsumePotion,
    /// `entity.witch_throw_potion`: `WitchThrowPotionEvent`.
    WitchThrowPotion,
    // M11d SK-R.
    /// `entity.vehicle_enter`: `VehicleEnterEvent`.
    VehicleEnter,
    /// `entity.mount`: `EntityMountEvent`.
    EntityMount,
    /// `entity.dismount`: `EntityDismountEvent`.
    EntityDismount,
    /// `entity.vehicle_exit`: `VehicleExitEvent`.
    VehicleExit,
    // M11d LD.
    /// `entity.leash`: `PlayerLeashEntityEvent`.
    Leash,
    /// `entity.unleash`: `EntityUnleashEvent`.
    Unleash,
    // M11e SK-W (villagers and raids).
    /// `villager.acquire_trade`: `VillagerAcquireTradeEvent`.
    VillagerAcquireTrade,
    /// `villager.replenish_trade`: `VillagerReplenishTradeEvent`.
    VillagerReplenishTrade,
    /// `villager.career_change`: `VillagerCareerChangeEvent`.
    VillagerCareerChange,
    /// `raid.trigger`: `RaidTriggerEvent`.
    RaidTrigger,
    /// `raid.spawn_wave`: `RaidSpawnWaveEvent` (observed).
    RaidSpawnWave,
    /// `raid.finish`: `RaidFinishEvent` (observed).
    RaidFinish,
    /// `raid.stop`: `RaidStopEvent` (observed).
    RaidStop,
    /// `bell.ring`: `BellRingEvent`.
    BellRing,
    /// `bell.resonate`: `BellResonateEvent`.
    BellResonate,
    // M11e ME (merchant menu).
    /// `inventory.trade_select`: `TradeSelectEvent`.
    TradeSelect,
    /// `player.trade`: Paper's `PlayerTradeEvent` (`PlayerPurchaseEvent`).
    PlayerTrade,
    // M11d BT.
    /// `inventory.open`: `InventoryOpenEvent`.
    InventoryOpen,
    // M11d TT.
    /// `entity.turtle_go_home`: Paper's `TurtleGoHomeEvent`.
    TurtleGoHome,
    /// `entity.turtle_start_digging`: Paper's `TurtleStartDiggingEvent`.
    TurtleStartDigging,
    /// `entity.turtle_lay_egg`: Paper's `TurtleLayEggEvent`.
    TurtleLayEgg,
    /// `entity.fertilize_egg`: Paper's `EntityFertilizeEggEvent`.
    EntityFertilizeEgg,
    // M11d HC.
    /// `entity.skeleton_horse_trap`: Paper's `SkeletonHorseTrapEvent`.
    SkeletonHorseTrap,
}

impl HookId {
    /// The catalogue id.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::PreLogin => "player.pre_login",
            Self::Join => "player.join",
            Self::Quit => "player.quit",
            Self::Chat => "player.chat",
            Self::Command => "player.command",
            Self::BlockBreak => "block.break",
            Self::BlockPlace => "block.place",
            Self::Interact => "player.interact",
            Self::Damage => "entity.damage",
            Self::Death => "player.death",
            Self::DropItem => "player.drop_item",
            Self::PickupItem => "player.pickup_item",
            Self::EntitySpawn => "entity.spawn",
            Self::PreEntitySpawn => "entity.pre_spawn",
            Self::EntityTarget => "entity.target",
            Self::EntityDeath => "entity.death",
            Self::EntityBreed => "entity.breed",
            Self::EnterLoveMode => "entity.enter_love_mode",
            Self::ToggleAgeLock => "player.toggle_age_lock",
            Self::EntityTransform => "entity.transform",
            Self::EntityCombust => "entity.combust",
            Self::EntityDropItem => "entity.drop_item",
            Self::EntityPickupItem => "entity.pickup_item",
            Self::EntityBreakDoor => "entity.break_door",
            Self::EntityInteract => "entity.interact",
            Self::EntityShootBow => "entity.shoot_bow",
            Self::ProjectileLaunch => "projectile.launch",
            Self::EntityPathfind => "entity.pathfind",
            Self::EntityJump => "entity.jump",
            Self::InteractEntity => "player.interact_entity",
            Self::BucketFill => "player.bucket_fill",
            Self::EggThrow => "player.egg_throw",
            Self::EntityTeleport => "entity.teleport",
            Self::EntityChangeBlock => "entity.change_block",
            Self::EndermanEscape => "entity.enderman_escape",
            Self::EndermanAttackPlayer => "entity.enderman_attack_player",
            Self::SlimeSplit => "entity.slime_split",
            Self::SlimePathfind => "entity.slime_pathfind",
            Self::ExplosionPrime => "entity.explosion_prime",
            Self::CreeperIgnite => "entity.creeper_ignite",
            Self::BatToggleSleep => "entity.bat_toggle_sleep",
            Self::BucketEntity => "player.bucket_entity",
            Self::PufferFishStateChange => "entity.puffer_fish_state_change",
            Self::ShearEntity => "player.shear_entity",
            Self::BlockShearEntity => "block.shear_entity",
            Self::SheepDyeWool => "entity.sheep_dye_wool",
            Self::SheepRegrowWool => "entity.sheep_regrow_wool",
            Self::WitchReadyPotion => "entity.witch_ready_potion",
            Self::WitchConsumePotion => "entity.witch_consume_potion",
            Self::WitchThrowPotion => "entity.witch_throw_potion",
            Self::VehicleEnter => "entity.vehicle_enter",
            Self::EntityMount => "entity.mount",
            Self::EntityDismount => "entity.dismount",
            Self::VehicleExit => "entity.vehicle_exit",
            Self::Leash => "entity.leash",
            Self::Unleash => "entity.unleash",
            Self::VillagerAcquireTrade => "villager.acquire_trade",
            Self::VillagerReplenishTrade => "villager.replenish_trade",
            Self::VillagerCareerChange => "villager.career_change",
            Self::RaidTrigger => "raid.trigger",
            Self::RaidSpawnWave => "raid.spawn_wave",
            Self::RaidFinish => "raid.finish",
            Self::RaidStop => "raid.stop",
            Self::BellRing => "bell.ring",
            Self::BellResonate => "bell.resonate",
            Self::TradeSelect => "inventory.trade_select",
            Self::PlayerTrade => "player.trade",
            Self::InventoryOpen => "inventory.open",
            Self::TurtleGoHome => "entity.turtle_go_home",
            Self::TurtleStartDigging => "entity.turtle_start_digging",
            Self::TurtleLayEgg => "entity.turtle_lay_egg",
            Self::EntityFertilizeEgg => "entity.fertilize_egg",
            Self::SkeletonHorseTrap => "entity.skeleton_horse_trap",
        }
    }
}

/// `player.pre_login`: a login after authentication, before the admin lists are checked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreLogin {
    /// The name the client sent.
    pub name: String,
    /// The profile's UUID.
    pub uuid: u128,
    /// The client's address (the forwarded one behind a proxy).
    pub address: IpAddr,
}

/// `player.join`: a player entered the game; the join message is about to be broadcast.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Join {
    /// The player.
    pub player: PlayerRef,
    /// The player's name.
    pub name: String,
    /// The yellow join message.
    pub message: TextComponent,
}

/// `player.quit`: a player left; the left message is about to be broadcast.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Quit {
    /// The player.
    pub player: PlayerRef,
    /// The player's name.
    pub name: String,
    /// The yellow left message.
    pub message: TextComponent,
}

/// `player.chat`: a chat message passed the secure chat checks and is about to be broadcast.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Chat {
    /// The sender.
    pub player: PlayerRef,
    /// The message text.
    pub message: String,
}

/// `player.command`: a player's command line, without the leading `/`, before it runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Command {
    /// The player.
    pub player: PlayerRef,
    /// The command line.
    pub command: String,
}

/// `block.break`: a player is about to break a block.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BlockBreak {
    /// The player.
    pub player: PlayerRef,
    /// The block.
    pub pos: BlockPos,
    /// Its state.
    pub state: u16,
}

/// What a `block.break` hook may change.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BreakChange {
    /// Whether the block drops its items (Paper's `setDropItems`).
    pub drop_items: bool,
}

/// `block.place`: a block item placed blocks, still captured (no update has run yet).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlockPlace {
    /// The player.
    pub player: PlayerRef,
    /// The clicked block.
    pub against: BlockPos,
    /// Every captured position with its new state, in capture order (a door or a bed has
    /// two).
    pub placed: Vec<(BlockPos, u16)>,
    /// The main hand (else the off hand).
    pub main_hand: bool,
}

/// What a `player.interact` is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InteractAction {
    /// A use on a block (Paper's `RIGHT_CLICK_BLOCK`).
    RightClickBlock {
        /// The clicked block.
        pos: BlockPos,
        /// The clicked face (0 down to 5 east).
        face: u8,
    },
    /// A use in the air (`RIGHT_CLICK_AIR`).
    RightClickAir,
}

/// `player.interact`: a player uses a hand on a block or in the air, before anything runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Interact {
    /// The player.
    pub player: PlayerRef,
    /// The action.
    pub action: InteractAction,
    /// The main hand (else the off hand).
    pub main_hand: bool,
    /// The held item, `None` for an empty hand.
    pub item: Option<ItemRef>,
}

/// `entity.damage`: a living entity is about to take damage (past the invulnerability and
/// damage-cooldown gates, before armor, blocking and absorption).
#[derive(Debug, Clone, PartialEq)]
pub struct Damage {
    /// The victim.
    pub victim: EntityRef,
    /// The damage type, e.g. `minecraft:fall`.
    pub cause: String,
    /// The entity behind the damage, if any.
    pub causing: Option<EntityRef>,
    /// The amount the step would deal.
    pub amount: f32,
}

/// `player.death`: a player died; nothing of the death has run yet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Death {
    /// The player.
    pub player: PlayerRef,
    /// The killing damage type.
    pub cause: String,
    /// The death message (shown when `show_death_messages` is on).
    pub message: TextComponent,
    /// Whether the inventory stays (`keep_inventory`, or a spectator).
    pub keep_inventory: bool,
    /// The experience points dropped as orbs.
    pub experience: i32,
}

/// What a `player.death` hook may change.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeathChange {
    /// The death message; `None` shows none.
    pub message: Option<TextComponent>,
    /// Whether the inventory stays (no drops).
    pub keep_inventory: bool,
    /// The experience points dropped as orbs.
    pub experience: i32,
}

/// `player.drop_item`: a player throws a stack; the item entity is not in the level yet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DropItem {
    /// The player.
    pub player: PlayerRef,
    /// The stack.
    pub item: ItemRef,
}

/// `player.pickup_item`: a player touches an item entity it may pick up.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PickupItem {
    /// The player.
    pub player: PlayerRef,
    /// The item entity.
    pub item_entity: i32,
    /// The entity's stack.
    pub item: ItemRef,
}

// =============================================================================================
// M11a: mobs (design §4)
// =============================================================================================

/// Why a mob was spawned (Paper's `CreatureSpawnEvent.SpawnReason`, the reasons M11a uses).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SpawnReason {
    /// `NATURAL`.
    Natural,
    /// `CHUNK_GEN`.
    ChunkGen,
    /// `SPAWNER`.
    Spawner,
    /// `SPAWNER_EGG`.
    SpawnerEgg,
    /// `DISPENSE_EGG`.
    DispenseEgg,
    /// `EGG` (a thrown egg's chicks).
    Egg,
    /// `BREEDING`.
    Breeding,
    /// `REINFORCEMENTS`.
    Reinforcements,
    /// `MOUNT` (jockeys).
    Mount,
    /// `DROWNED` (a conversion).
    Drowned,
    /// `FROZEN` (a conversion).
    Frozen,
    /// `COMMAND`.
    Command,
    /// `DEFAULT`.
    Default,
    /// `TRIAL_SPAWNER`.
    TrialSpawner,
    /// `SLIME_SPLIT`.
    SlimeSplit,
    /// `EXPLOSION`.
    Explosion,
    /// `BUCKET` (a fish emptied from its bucket; M11b FI).
    Bucket,
    /// `LIGHTNING` (M11c1: a struck pig's zombified piglin).
    Lightning,
    /// `PATROL` (M11c1: the patrol spawner).
    Patrol,
    /// `JOCKEY` (M11c1: a camel husk or a zombie nautilus under its rider).
    Jockey,
    /// `SILVERFISH_BLOCK` (M11c1: an infested block's silverfish).
    SilverfishBlock,
    /// `ENDER_PEARL` (M11c1: a pearl's endermite).
    EnderPearl,
    /// `SPELL` (M11c1: an evoker's vexes).
    Spell,
    /// `POTION_EFFECT` (M11c1: the oozing and infested effects).
    PotionEffect,
    /// `PIGLIN_ZOMBIFIED` (M11c1: a piglin's or hoglin's zombification).
    PiglinZombified,
    /// `INFECTION` (M11e VC: a villager turned by a zombie).
    Infection,
    /// `RAID` (M11e: a raid wave's raider).
    Raid,
    /// `MOB_SUMMONED` (M11e BR: a village's summoned iron golem).
    MobSummoned,
    /// `VILLAGE_INVASION` (M11e SP: a village siege's zombie).
    VillageInvasion,
    /// `BUILD_IRONGOLEM` (M11d IG: a pumpkin pattern's iron golem).
    BuildIronGolem,
    /// `BUILD_SNOWMAN` (M11d IG: a pumpkin pattern's snow golem).
    BuildSnowman,
    /// `BUILD_COPPER_GOLEM` (M11d CG: a pumpkin pattern's copper golem).
    BuildCopperGolem,
    /// `BUILD_WITHER` (M11c2: a wither skull pattern).
    BuildWither,
    /// `TRIGGERED` (M11c2 WD: a shrieker's warden, which emerges).
    Triggered,
    /// `STRUCTURE` (a nether portal's zombified piglin).
    Structure,
    /// `NETHER_PORTAL` (a nether portal's zombified piglin; Paper's spawn-event name for the
    /// portal's `STRUCTURE` finalize reason).
    NetherPortal,
    /// `ENCHANTMENT` (the `summon_entity` enchantment effect).
    Enchantment,
    /// `CURED` (a villager cured of zombification).
    Cured,
    /// `OCELOT_BABY` (an ocelot's baby).
    OcelotBaby,
    /// `TRAP` (a skeleton-horse trap).
    Trap,
    /// `SHOULDER_ENTITY` (a parrot climbing on a shoulder).
    ShoulderEntity,
    /// `SHEARED` (a mooshroom's red cow).
    Sheared,
    /// `BEEHIVE` (a bee leaving a hive).
    Beehive,
    /// `METAMORPHOSIS` (a tadpole becoming a frog).
    Metamorphosis,
    /// `DUPLICATION` (an allay duplicating itself).
    Duplication,
    /// `OMINOUS_ITEM_SPAWNER` (an ominous item spawner's projectile mob).
    OminousItemSpawner,
    /// `REANIMATE` (a copper golem statue turning back).
    Reanimate,
    /// `REHYDRATION` (a husk rehydrated out of water).
    Rehydration,
    /// `CUSTOM` (spawned by a plugin).
    Custom,
}

impl SpawnReason {
    /// The name Paper writes for this reason (`Paper.SpawnReason`, the Bukkit enum name).
    /// A village-summoned golem's finalize reason is `MOB_SUMMONED`, whose spawn-event name
    /// is `VILLAGE_DEFENSE`.
    pub const fn paper_name(self) -> &'static str {
        match self {
            Self::Natural => "NATURAL",
            Self::ChunkGen => "CHUNK_GEN",
            Self::Spawner => "SPAWNER",
            Self::SpawnerEgg => "SPAWNER_EGG",
            Self::DispenseEgg => "DISPENSE_EGG",
            Self::Egg => "EGG",
            Self::Breeding => "BREEDING",
            Self::Reinforcements => "REINFORCEMENTS",
            Self::Mount => "MOUNT",
            Self::Drowned => "DROWNED",
            Self::Frozen => "FROZEN",
            Self::Command => "COMMAND",
            Self::Default => "DEFAULT",
            Self::TrialSpawner => "TRIAL_SPAWNER",
            Self::SlimeSplit => "SLIME_SPLIT",
            Self::Explosion => "EXPLOSION",
            Self::Bucket => "BUCKET",
            Self::Lightning => "LIGHTNING",
            Self::Patrol => "PATROL",
            Self::Jockey => "JOCKEY",
            Self::SilverfishBlock => "SILVERFISH_BLOCK",
            Self::EnderPearl => "ENDER_PEARL",
            Self::Spell => "SPELL",
            Self::PotionEffect => "POTION_EFFECT",
            Self::PiglinZombified => "PIGLIN_ZOMBIFIED",
            Self::Infection => "INFECTION",
            Self::Raid => "RAID",
            Self::VillageInvasion => "VILLAGE_INVASION",
            Self::MobSummoned => "VILLAGE_DEFENSE",
            Self::BuildIronGolem => "BUILD_IRONGOLEM",
            Self::BuildSnowman => "BUILD_SNOWMAN",
            Self::BuildCopperGolem => "BUILD_COPPERGOLEM",
            Self::BuildWither => "BUILD_WITHER",
            Self::Triggered => "TRIGGERED",
            Self::Structure => "STRUCTURE",
            Self::NetherPortal => "NETHER_PORTAL",
            Self::Enchantment => "ENCHANTMENT",
            Self::Cured => "CURED",
            Self::OcelotBaby => "OCELOT_BABY",
            Self::Trap => "TRAP",
            Self::ShoulderEntity => "SHOULDER_ENTITY",
            Self::Sheared => "SHEARED",
            Self::Beehive => "BEEHIVE",
            Self::Metamorphosis => "METAMORPHOSIS",
            Self::Duplication => "DUPLICATION",
            Self::OminousItemSpawner => "OMINOUS_ITEM_SPAWNER",
            Self::Reanimate => "REANIMATE",
            Self::Rehydration => "REHYDRATION",
            Self::Custom => "CUSTOM",
        }
    }

    /// The reason named `name` in a saved `Paper.SpawnReason`, `None` for a name Paper's
    /// enum does not have (its load logs the bad name and falls back to the load default).
    pub fn from_paper_name(name: &str) -> Option<Self> {
        Some(match name {
            "NATURAL" => Self::Natural,
            "CHUNK_GEN" => Self::ChunkGen,
            "SPAWNER" => Self::Spawner,
            "SPAWNER_EGG" => Self::SpawnerEgg,
            "DISPENSE_EGG" => Self::DispenseEgg,
            "EGG" => Self::Egg,
            "BREEDING" => Self::Breeding,
            "REINFORCEMENTS" => Self::Reinforcements,
            "MOUNT" => Self::Mount,
            "DROWNED" => Self::Drowned,
            "FROZEN" => Self::Frozen,
            "COMMAND" => Self::Command,
            "DEFAULT" => Self::Default,
            "TRIAL_SPAWNER" => Self::TrialSpawner,
            "SLIME_SPLIT" => Self::SlimeSplit,
            "EXPLOSION" => Self::Explosion,
            "BUCKET" => Self::Bucket,
            "LIGHTNING" => Self::Lightning,
            "PATROL" => Self::Patrol,
            "JOCKEY" => Self::Jockey,
            "SILVERFISH_BLOCK" => Self::SilverfishBlock,
            "ENDER_PEARL" => Self::EnderPearl,
            "SPELL" => Self::Spell,
            "POTION_EFFECT" => Self::PotionEffect,
            "PIGLIN_ZOMBIFIED" => Self::PiglinZombified,
            "INFECTION" => Self::Infection,
            "RAID" => Self::Raid,
            "VILLAGE_INVASION" => Self::VillageInvasion,
            "VILLAGE_DEFENSE" => Self::MobSummoned,
            "BUILD_IRONGOLEM" => Self::BuildIronGolem,
            "BUILD_SNOWMAN" => Self::BuildSnowman,
            "BUILD_COPPERGOLEM" => Self::BuildCopperGolem,
            "BUILD_WITHER" => Self::BuildWither,
            "TRIGGERED" => Self::Triggered,
            "STRUCTURE" => Self::Structure,
            "NETHER_PORTAL" => Self::NetherPortal,
            "ENCHANTMENT" => Self::Enchantment,
            "CURED" => Self::Cured,
            "OCELOT_BABY" => Self::OcelotBaby,
            "TRAP" => Self::Trap,
            "SHOULDER_ENTITY" => Self::ShoulderEntity,
            "SHEARED" => Self::Sheared,
            "BEEHIVE" => Self::Beehive,
            "METAMORPHOSIS" => Self::Metamorphosis,
            "DUPLICATION" => Self::Duplication,
            "OMINOUS_ITEM_SPAWNER" => Self::OminousItemSpawner,
            "REANIMATE" => Self::Reanimate,
            "REHYDRATION" => Self::Rehydration,
            "CUSTOM" => Self::Custom,
            _ => return None,
        })
    }
}

/// `entity.pre_spawn`: a candidate passed placement but has not been constructed.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PreEntitySpawn {
    /// The candidate type, e.g. `minecraft:zombie`.
    pub entity_type: &'static str,
    /// The candidate position.
    pub pos: Vec3,
    /// Why it would spawn.
    pub reason: SpawnReason,
}

/// The outcome of a pre-construction spawn hook.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum PreSpawnDecision {
    /// Continue with construction.
    #[default]
    Allow,
    /// Cancel this candidate and continue the group.
    Cancel,
    /// Abort the rest of this group.
    Abort,
}

/// Why a mob's target changes (Paper's `EntityTargetEvent.TargetReason`, the reasons M11a
/// uses).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TargetReason {
    /// `CLOSEST_PLAYER`.
    ClosestPlayer,
    /// `CLOSEST_ENTITY`.
    ClosestEntity,
    /// `TARGET_ATTACKED_ENTITY`.
    TargetAttackedEntity,
    /// `TARGET_ATTACKED_NEARBY_ENTITY`.
    TargetAttackedNearbyEntity,
    /// `REINFORCEMENT_TARGET`.
    ReinforcementTarget,
    /// `TEMPT`.
    Tempt,
    /// `FOLLOW_LEADER`.
    FollowLeader,
    /// `FORGOT_TARGET`.
    ForgotTarget,
    /// `TARGET_DIED`.
    TargetDied,
    /// `TARGET_INVALID`.
    TargetInvalid,
    /// `TARGET_OTHER_LEVEL` (M11c1).
    TargetOtherLevel,
    /// `OWNER_ATTACKED_TARGET` (M11c1: a vex copying its owner's target).
    OwnerAttackedTarget,
    /// `UNKNOWN`.
    Unknown,
}

/// Why an entity turns into another (Paper's `EntityTransformEvent.TransformReason`, the
/// reasons M11a uses).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TransformReason {
    /// `CURED`.
    Cured,
    /// `FROZEN`.
    Frozen,
    /// `INFECTION`.
    Infection,
    /// `DROWNED` (a husk to a zombie, a zombie to a drowned).
    Drowned,
    /// `SPLIT` (a slime's children).
    Split,
    /// `LIGHTNING` (M11c1: a struck pig or villager).
    Lightning,
    /// `PIGLIN_ZOMBIFIED` (M11c1: a piglin or a hoglin outside the nether).
    PiglinZombified,
    /// `UNKNOWN`.
    Unknown,
}

/// `entity.spawn`: a mob is about to be added to the level (after `finalizeSpawn`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EntitySpawn {
    /// The new entity's id.
    pub entity: i32,
    /// Its type, e.g. `minecraft:zombie`.
    pub entity_type: &'static str,
    /// Where.
    pub pos: Vec3,
    /// Why.
    pub reason: SpawnReason,
}

/// `entity.target`: a mob's target is about to change.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EntityTarget {
    /// The mob.
    pub entity: i32,
    /// The new target, `None` to forget it.
    pub target: Option<EntityRef>,
    /// Why.
    pub reason: TargetReason,
}

/// `entity.death`: a mob died (non-player); its drops and experience are captured and
/// nothing is spawned yet (design D7).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntityDeath {
    /// The mob.
    pub entity: i32,
    /// Its type.
    pub entity_type: &'static str,
    /// The killing damage type.
    pub cause: String,
    /// The experience to drop.
    pub experience: i32,
    /// The captured drops, in drop order.
    pub drops: Vec<ItemRef>,
}

/// What an `entity.death` hook may change.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntityDeathChange {
    /// The experience to drop.
    pub experience: i32,
    /// Per captured drop, whether it stays in the list.
    pub keep: Vec<bool>,
    /// Whether the death sound plays.
    pub play_sound: bool,
}

/// `entity.breed`: two animals made a child; the child is not added yet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EntityBreed {
    /// The mother (this animal).
    pub mother: i32,
    /// The father (the partner).
    pub father: i32,
    /// The child's entity id.
    pub child: i32,
    /// The player who fed them, if any.
    pub breeder: Option<EntityRef>,
    /// The experience to drop.
    pub experience: i32,
}

/// `entity.enter_love_mode`: an animal is about to fall in love.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EnterLoveMode {
    /// The animal.
    pub entity: i32,
    /// The player who fed it, if any.
    pub cause: Option<EntityRef>,
    /// The love ticks.
    pub ticks: i32,
}

/// `player.toggle_age_lock`: a player is about to lock or unlock an animal's age.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ToggleAgeLock {
    /// The player.
    pub player: PlayerRef,
    /// The animal.
    pub entity: i32,
    /// Whether the age becomes locked.
    pub lock: bool,
}

/// `entity.bat_toggle_sleep`: a bat is about to wake up or to start resting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BatToggleSleep {
    /// The bat.
    pub entity: i32,
    /// Whether it wakes up (`true`) or starts resting (`false`).
    pub awake: bool,
}

// M11c1 SK: lightning, piglins, phantoms and spellcasters (design 3.8).

/// Why lightning struck (Paper's `LightningStrikeEvent.Cause`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LightningCause {
    /// `WEATHER`: a thunderstorm's strike.
    Weather,
    /// `TRIDENT`: a Channeling trident.
    Trident,
    /// `COMMAND`: `/summon`.
    Command,
    /// `ENCHANTMENT`: an enchantment effect.
    Enchantment,
    /// `TRAP`: a skeleton horse trap.
    Trap,
    /// `CUSTOM`: a plugin.
    Custom,
    /// `UNKNOWN`.
    Unknown,
}

/// `weather.lightning_strike`: a bolt is about to be added to the level.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LightningStrike {
    /// The bolt's entity id.
    pub bolt: i32,
    /// Where it strikes.
    pub pos: Vec3,
    /// Whether it is only a visual effect (no fire, no damage).
    pub visual_only: bool,
    /// Why.
    pub cause: LightningCause,
}

/// Why a creeper's power changes (Paper's `CreeperPowerEvent.PowerCause`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PowerCause {
    /// `LIGHTNING`.
    Lightning,
    /// `SET_ON`.
    SetOn,
    /// `SET_OFF`.
    SetOff,
}

/// `entity.creeper_power`: a creeper is about to be charged.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CreeperPower {
    /// The creeper.
    pub entity: i32,
    /// The bolt that struck it, if any.
    pub bolt: Option<i32>,
    /// Why.
    pub cause: PowerCause,
}

/// `entity.zap` (`EntityZapEvent`, `PigZapEvent` for a pig): a struck entity is about to turn
/// into another.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EntityZap {
    /// The struck entity.
    pub entity: i32,
    /// The bolt.
    pub bolt: i32,
    /// The type it turns into, e.g. `minecraft:zombified_piglin`.
    pub replacement_type: &'static str,
}

/// Why a block catches fire (Paper's `BlockIgniteEvent.IgniteCause`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum IgniteCause {
    /// `LIGHTNING`.
    Lightning,
    /// `SPREAD`.
    Spread,
    /// `LAVA`.
    Lava,
    /// `FLINT_AND_STEEL`.
    FlintAndSteel,
    /// `FIREBALL`.
    Fireball,
    /// `EXPLOSION`.
    Explosion,
    /// `ARROW`.
    Arrow,
    /// `ENDER_CRYSTAL`.
    EnderCrystal,
}

/// `block.ignite`: a block is about to be set on fire.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BlockIgnite {
    /// The block that catches fire.
    pub pos: BlockPos,
    /// Why.
    pub cause: IgniteCause,
    /// The entity behind it (the bolt for lightning), if any.
    pub entity: Option<EntityRef>,
}

/// `entity.piglin_barter`: a piglin is about to throw its barter's outcome.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PiglinBarter {
    /// The piglin.
    pub entity: i32,
    /// The item it admired.
    pub input: ItemRef,
    /// The outcome it rolled.
    pub outcome: Vec<ItemRef>,
}

/// `entity.phantom_pre_spawn` (`PhantomPreSpawnEvent`): a phantom passed the spawner's checks
/// and is about to be created.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PhantomPreSpawn {
    /// Where it would spawn.
    pub pos: Vec3,
    /// The player whose insomnia spawns it.
    pub player: i32,
}

/// A spellcaster's spell (Paper's `Spellcaster.Spell`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Spell {
    /// `NONE`.
    None,
    /// `SUMMON_VEX`.
    SummonVex,
    /// `FANGS`.
    Fangs,
    /// `WOLOLO`.
    Wololo,
    /// `DISAPPEAR`.
    Disappear,
    /// `BLINDNESS`.
    Blindness,
}

/// `entity.spell_cast`: a spellcaster is about to cast a spell.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SpellCast {
    /// The spellcaster.
    pub entity: i32,
    /// The spell.
    pub spell: Spell,
}

/// `entity.transform`: an entity is about to turn into another type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EntityTransform {
    /// The converting entity.
    pub from: i32,
    /// The type it turns into.
    pub to_type: &'static str,
    /// Why.
    pub reason: TransformReason,
}

/// `entity.combust`: an entity is about to be set on fire.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EntityCombust {
    /// The entity.
    pub entity: EntityRef,
    /// The entity that set it on fire (`EntityCombustByEntityEvent`), if any.
    pub combuster: Option<EntityRef>,
    /// The fire duration in seconds.
    pub seconds: f32,
}

/// `entity.explosion_prime`: an entity is about to explode (a creeper whose fuse ran out).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ExplosionPrime {
    /// The exploding entity.
    pub entity: i32,
    /// The explosion radius.
    pub radius: f32,
    /// Whether the explosion sets fires.
    pub fire: bool,
}

/// `entity.creeper_ignite`: a creeper's ignited flag is about to change (flint and steel,
/// fire charges).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CreeperIgnite {
    /// The creeper.
    pub entity: i32,
    /// The new value of the flag.
    pub ignited: bool,
}

/// `entity.drop_item`: a mob drops an item (an egg, a scute, a swapped-out pickup); the item
/// entity is not in the level yet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EntityDropItem {
    /// The mob.
    pub entity: i32,
    /// The item entity's id.
    pub item_entity: i32,
    /// The stack.
    pub item: ItemRef,
}

/// `entity.pickup_item`: a mob is about to pick up an item entity.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EntityPickupItem {
    /// The mob.
    pub entity: i32,
    /// The item entity.
    pub item_entity: i32,
    /// The entity's stack.
    pub item: ItemRef,
    /// The count left on the ground.
    pub remaining: i32,
}

/// `entity.break_door`: a mob is about to break a door.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EntityBreakDoor {
    /// The mob.
    pub entity: i32,
    /// The door.
    pub pos: BlockPos,
    /// Its state.
    pub state: u16,
}

/// `entity.teleport`: a mob is about to teleport (`randomTeleport`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EntityTeleport {
    /// The mob.
    pub entity: i32,
    /// Where it is.
    pub from: Vec3,
    /// Where it goes.
    pub to: Vec3,
}

/// `entity.change_block`: a mob is about to change a block (a sheep eating grass, an enderman's
/// pick-up and placement). Paper
/// calls it even when the rule forbids the change, as an event that starts cancelled.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EntityChangeBlock {
    /// The mob.
    pub entity: i32,
    /// The block.
    pub pos: BlockPos,
    /// The state it becomes.
    pub to: u16,
    /// Whether the event starts cancelled (`mob_griefing` off).
    pub cancelled: bool,
}

/// Why an enderman escapes (Paper's `EndermanEscapeEvent.Reason`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EscapeReason {
    /// `RUNAWAY`: daylight.
    Runaway,
    /// `INDIRECT`: a projectile or a thrown potion.
    Indirect,
    /// `CRITICAL_HIT`: a hurt without a living attacker.
    CriticalHit,
    /// `STARE`: a staring player close by.
    Stare,
    /// `DROWN`: water.
    Drown,
}

/// `entity.enderman_escape`: an enderman is about to teleport away.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EndermanEscape {
    /// The enderman.
    pub entity: i32,
    /// Why.
    pub reason: EscapeReason,
}

/// `entity.enderman_attack_player`: whether a player's stare angers an enderman.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EndermanAttackPlayer {
    /// The enderman.
    pub entity: i32,
    /// The player's entity id.
    pub player: i32,
    /// Whether the player stares at it without a disguise (vanilla's answer).
    pub stared: bool,
}

/// `entity.slime_split`: a dying slime is about to split.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SlimeSplit {
    /// The slime.
    pub entity: i32,
    /// The number of children.
    pub count: i32,
}

/// What a slime's goal is about to do (Paper's four slime pathfinder events).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SlimeAction {
    /// `SlimeTargetLivingEntityEvent`: keep attacking the target.
    Target(EntityRef),
    /// `SlimeSwimEvent`: float in a liquid.
    Swim,
    /// `SlimeWanderEvent`: keep on jumping.
    Wander,
    /// `SlimeChangeDirectionEvent`: turn to the yaw.
    ChangeDirection(f32),
}

/// `entity.slime_pathfind`: a slime's goal is about to run.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SlimePathfind {
    /// The slime.
    pub entity: i32,
    /// What it does.
    pub action: SlimeAction,
}

/// `entity.interact`: a mob is about to physically interact with a block (a turtle egg).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EntityInteract {
    /// The mob.
    pub entity: i32,
    /// The block.
    pub pos: BlockPos,
    /// Its state.
    pub state: u16,
}

/// `entity.shoot_bow`: a mob shoots a bow; the arrow is not in the level yet.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EntityShootBow {
    /// The shooter.
    pub entity: i32,
    /// The arrow's entity id.
    pub projectile: i32,
    /// The bow.
    pub bow: Option<ItemRef>,
    /// The draw force.
    pub force: f32,
}

/// `projectile.launch`: a projectile is about to enter the level (mob shots in M11a).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProjectileLaunch {
    /// The projectile.
    pub projectile: i32,
    /// Its type.
    pub projectile_type: &'static str,
    /// The shooter, if any.
    pub shooter: Option<EntityRef>,
}

/// `entity.pathfind`: a mob is about to compute a path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EntityPathfind {
    /// The mob.
    pub entity: i32,
    /// The target entity, when it paths to one.
    pub target: Option<EntityRef>,
    /// The target position.
    pub pos: BlockPos,
}

/// `entity.jump`: a mob is about to jump from the ground.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EntityJump {
    /// The mob.
    pub entity: i32,
}

/// `player.interact_entity`: a player uses a hand on an entity, before anything runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InteractEntity {
    /// The player.
    pub player: PlayerRef,
    /// The entity.
    pub entity: EntityRef,
    /// The main hand (else the off hand).
    pub main_hand: bool,
}

/// `player.bucket_fill`: a player fills a bucket (from an entity when milking).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BucketFill {
    /// The player.
    pub player: PlayerRef,
    /// The entity milked, if any.
    pub entity: Option<EntityRef>,
    /// The block filled from, if any.
    pub pos: Option<BlockPos>,
    /// The empty bucket.
    pub bucket: ItemRef,
    /// The filled result.
    pub result: ItemRef,
    /// The main hand (else the off hand).
    pub main_hand: bool,
}

/// `player.egg_throw`: a thrown egg hit something.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EggThrow {
    /// The thrower.
    pub player: PlayerRef,
    /// The egg entity.
    pub egg: i32,
    /// Whether chicks hatch.
    pub hatching: bool,
    /// How many hatch.
    pub count: i32,
    /// The type that hatches.
    pub entity_type: &'static str,
}

/// `player.bucket_entity`: a player is about to catch a fish in a water bucket; the fish is
/// still in the level.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BucketEntity {
    /// The player.
    pub player: PlayerRef,
    /// The fish.
    pub entity: i32,
    /// Its type.
    pub entity_type: &'static str,
    /// The water bucket.
    pub bucket: ItemRef,
    /// The filled bucket.
    pub result: ItemRef,
    /// The main hand (else the off hand).
    pub main_hand: bool,
}

/// `entity.puffer_fish_state_change`: a pufferfish is about to puff up or down.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PufferFishStateChange {
    /// The pufferfish.
    pub entity: i32,
    /// The new puff state (0 small, 1 mid, 2 full).
    pub new_state: i32,
}

/// `player.shear_entity`: a player is about to shear a mob.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ShearEntity {
    /// The player.
    pub player: PlayerRef,
    /// The mob.
    pub entity: i32,
    /// The shears.
    pub item: ItemRef,
    /// The main hand (else the off hand).
    pub main_hand: bool,
}

/// `block.shear_entity`: a dispenser is about to shear a mob (Paper's
/// `BlockShearEntityEvent`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BlockShearEntity {
    /// The dispenser.
    pub block: BlockPos,
    /// The mob.
    pub entity: i32,
    /// The shears.
    pub item: ItemRef,
}

/// `entity.sheep_dye_wool`: a player is about to dye a sheep.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SheepDyeWool {
    /// The sheep.
    pub entity: i32,
    /// The player.
    pub player: Option<PlayerRef>,
    /// The new dye id (0 white to 15 black).
    pub color: u8,
}

/// `entity.sheep_regrow_wool`: a sheep that ate is about to regrow its wool.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SheepRegrowWool {
    /// The sheep.
    pub entity: i32,
}

/// `entity.witch_ready_potion`, `entity.witch_consume_potion`: a witch is about to start or
/// finish drinking a potion.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WitchPotion {
    /// The witch.
    pub entity: i32,
    /// The potion item.
    pub item: ItemRef,
    /// The base potion, e.g. `minecraft:healing`.
    pub potion: Option<&'static str>,
}

/// `entity.witch_throw_potion`: a witch is about to throw a splash potion at its target.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WitchThrowPotion {
    /// The witch.
    pub entity: i32,
    /// The target.
    pub target: EntityRef,
    /// The base potion of the splash potion.
    pub potion: &'static str,
}

/// `entity.vehicle_enter`: a living entity is about to enter a vehicle
/// (`VehicleEnterEvent`, cancellable).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VehicleEnter {
    /// The vehicle's entity id.
    pub vehicle: i32,
    /// The entering entity (a player id or a stored entity id).
    pub passenger: i32,
}

/// `entity.mount`: a rider is about to mount a vehicle (`EntityMountEvent`, cancellable).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EntityMount {
    /// The rider (a player id or a stored entity id).
    pub rider: i32,
    /// The vehicle's entity id.
    pub vehicle: i32,
}

/// `entity.dismount`: a passenger is about to leave a vehicle (`EntityDismountEvent`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EntityDismount {
    /// The passenger (a player id or a stored entity id).
    pub passenger: i32,
    /// The vehicle's entity id.
    pub vehicle: i32,
    /// Whether a cancel is honoured: false when Paper forces the dismount (teleport).
    pub cancellable: bool,
}

/// `entity.vehicle_exit`: a passenger is about to leave a vehicle (`VehicleExitEvent`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VehicleExit {
    /// The vehicle's entity id.
    pub vehicle: i32,
    /// The leaving entity (a player id or a stored entity id).
    pub passenger: i32,
    /// Whether a cancel is honoured: false when Paper forces the dismount (teleport).
    pub cancellable: bool,
}

/// `inventory.open`: a player is about to open a container's menu (`InventoryOpenEvent`,
/// cancellable). The holder is an entity for now (a chest boat); block menus are not wired.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InventoryOpen {
    /// The player opening it.
    pub player: PlayerRef,
    /// The entity whose container opens.
    pub entity: i32,
}

/// `entity.leash`: a player is about to leash `entity` to `holder` (`PlayerLeashEntityEvent`,
/// cancellable).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Leash {
    /// The player doing it.
    pub player: PlayerRef,
    /// The entity being leashed.
    pub entity: EntityRef,
    /// The holder (the player, another entity or a knot).
    pub holder: EntityRef,
    /// The hand used.
    pub main_hand: bool,
}

/// Why an `entity.unleash` happens (Paper's `EntityUnleashEvent.UnleashReason`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnleashReason {
    /// The holder died or left for good.
    HolderGone,
    /// The leashed entity itself died or left.
    LeashedGone,
    /// A player cut it.
    PlayerUnleash,
    /// The entity was over the snap distance.
    Distance,
    /// Anything else (a mob that starts riding, a knot removed).
    Unknown,
}

/// `entity.unleash`: a leash is about to be cut (`EntityUnleashEvent`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Unleash {
    /// The leashed entity.
    pub entity: EntityRef,
    /// Why.
    pub reason: UnleashReason,
    /// Whether a lead item drops.
    pub drop: bool,
}

/// `villager.acquire_trade`: a villager or wandering trader is about to gain an offer
/// (`VillagerAcquireTradeEvent`, cancellable).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VillagerAcquireTrade {
    /// The merchant.
    pub villager: i32,
    /// The profession's `minecraft:villager_profession` registry id.
    pub profession: i32,
    /// The villager's level (1 to 5).
    pub level: i32,
    /// The index of the offer in the trade table it comes from (the owning package defines
    /// it).
    pub trade: i32,
}

/// `villager.replenish_trade`: a restock is about to refresh a merchant's offer
/// (`VillagerReplenishTradeEvent`, cancellable).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VillagerReplenishTrade {
    /// The merchant.
    pub villager: i32,
    /// The index of the offer in the merchant's list.
    pub offer: i32,
    /// The uses left before the restock.
    pub uses: i32,
}

/// Why a villager's career changes (Paper's `VillagerCareerChangeEvent.ChangeReason`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CareerChangeReason {
    /// `EMPLOYED`: the villager gained employment.
    Employed,
    /// `LOSING_JOB`: it lost its job (too little experience, its job site gone).
    LosingJob,
}

/// `villager.career_change`: a villager is about to change profession
/// (`VillagerCareerChangeEvent`, cancellable).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VillagerCareerChange {
    /// The villager.
    pub villager: i32,
    /// The new profession's `minecraft:villager_profession` registry id.
    pub profession: i32,
    /// Why.
    pub reason: CareerChangeReason,
}

/// `raid.trigger`: a raid is about to start (`RaidTriggerEvent`, cancellable).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RaidTrigger {
    /// The raid.
    pub raid: i32,
    /// The player whose omen starts it.
    pub player: PlayerRef,
    /// The village centre.
    pub center: BlockPos,
    /// The omen level it starts at.
    pub omen_level: i32,
}

/// Why a raid stopped (Paper's `RaidStopEvent.Reason`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RaidStopReason {
    /// `PEACE`: the difficulty became peaceful.
    Peace,
    /// `TIMEOUT`: it ran too long without a result.
    Timeout,
    /// `FINISHED`: it finished.
    Finished,
    /// `UNSPAWNABLE`: no place could spawn its raiders.
    Unspawnable,
    /// `NOT_IN_VILLAGE`: its centre is no longer a village.
    NotInVillage,
}

/// `bell.ring`: a bell is about to ring (`BellRingEvent`, cancellable).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BellRing {
    /// The bell.
    pub pos: BlockPos,
    /// The hit direction.
    pub direction: crate::world::Direction,
    /// The entity that rang it, if any.
    pub entity: Option<i32>,
}

/// `bell.resonate`: a bell's resonance is about to reveal entities (`BellResonateEvent`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BellResonate {
    /// The bell.
    pub pos: BlockPos,
    /// The entities to reveal (entity ids); the hook may change the list.
    pub entities: Vec<i32>,
}

/// `inventory.trade_select`: the player picked an entry of a merchant's trade list
/// (`TradeSelectEvent`, cancellable; a cancel resends the whole menu).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TradeSelect {
    /// The player.
    pub player: PlayerRef,
    /// The merchant entity.
    pub merchant: i32,
    /// The selected offer index.
    pub index: i32,
}

/// What a `player.trade` hook may change: the trade to execute and the two flags
/// (`PlayerPurchaseEvent`'s setters; the offer replacement is Paper's `setTrade`).
#[derive(Debug, Clone, PartialEq)]
pub struct TradeChange {
    /// The offer to execute instead of the selected one, when replaced.
    pub offer: Option<crate::village::offers::Offer>,
    /// Whether the trade counts as a use (`increaseTradeUses`).
    pub increase_trade_uses: bool,
    /// Whether the trade rewards experience (`rewardExp`).
    pub reward_exp: bool,
}

/// `player.trade`: a player is about to take a merchant's result (`PlayerTradeEvent`, or
/// `PlayerPurchaseEvent` for a custom merchant; both cancellable).
#[derive(Debug, Clone, PartialEq)]
pub struct PlayerTrade {
    /// The player.
    pub player: PlayerRef,
    /// The merchant entity.
    pub merchant: i32,
    /// The offer about to be executed.
    pub offer: crate::village::offers::Offer,
    /// Whether the trade will count as a use.
    pub increase_trade_uses: bool,
    /// Whether the trade will reward experience.
    pub reward_exp: bool,
}

/// `entity.turtle_go_home`: a turtle is about to go home (Paper's `TurtleGoHomeEvent`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TurtleGoHome {
    /// The turtle.
    pub entity: i32,
}

/// `entity.turtle_start_digging`: a turtle on its egg spot is about to start digging
/// (Paper's `TurtleStartDiggingEvent`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TurtleStartDigging {
    /// The turtle.
    pub entity: i32,
    /// The egg's block.
    pub pos: BlockPos,
}

/// `entity.turtle_lay_egg`: a turtle finished digging (Paper's `TurtleLayEggEvent`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TurtleLayEgg {
    /// The turtle.
    pub entity: i32,
    /// The egg's block.
    pub pos: BlockPos,
    /// How many eggs (1 to 4).
    pub egg_count: i32,
}

/// `entity.fertilize_egg`: two turtles bred, the mother about to carry its egg (Paper's
/// `EntityFertilizeEggEvent`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EntityFertilizeEgg {
    /// The mother (the animal that ran the breed goal).
    pub mother: i32,
    /// The father.
    pub father: i32,
}

/// `entity.skeleton_horse_trap`: a player came near a trapped skeleton horse (Paper's
/// `SkeletonHorseTrapEvent`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkeletonHorseTrap {
    /// The skeleton horse.
    pub horse: i32,
    /// The players close enough to trigger it (`getEligibleHumans`).
    pub eligible_players: Vec<PlayerRef>,
}

/// What a `player.egg_throw` hook may change.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HatchChange {
    /// Whether chicks hatch.
    pub hatching: bool,
    /// How many hatch.
    pub count: i32,
    /// The type that hatches.
    pub entity_type: &'static str,
}

/// A post-event: what happened, delivered after the fact to [`GameHooks::observe`].
#[derive(Debug, Clone, PartialEq)]
pub enum Observed {
    /// A player entered the game.
    Joined(PlayerRef),
    /// A player left.
    Quit(PlayerRef),
    /// A chat message was broadcast.
    ChatSent {
        /// The sender.
        player: PlayerRef,
        /// The text broadcast.
        message: String,
    },
    /// A player's command ran.
    CommandRun {
        /// The player.
        player: PlayerRef,
        /// The command line that ran.
        command: String,
    },
    /// A player broke a block.
    BlockBroken {
        /// The player.
        player: PlayerRef,
        /// The block.
        pos: BlockPos,
        /// Its state before the break.
        state: u16,
    },
    /// A player placed blocks.
    BlockPlaced {
        /// The player.
        player: PlayerRef,
        /// The positions and their new states.
        placed: Vec<(BlockPos, u16)>,
    },
    /// A living entity took damage.
    Damaged {
        /// The victim.
        victim: EntityRef,
        /// The damage type.
        cause: String,
        /// The damage dealt after every reduction.
        dealt: f32,
    },
    /// A player died.
    Died(PlayerRef),
    /// A player threw an item.
    ItemDropped {
        /// The player.
        player: PlayerRef,
        /// The new item entity.
        item_entity: i32,
        /// The stack.
        item: ItemRef,
    },
    /// A player picked up (part of) an item entity.
    ItemPickedUp {
        /// The player.
        player: PlayerRef,
        /// The item entity.
        item_entity: i32,
        /// The stack before the pickup.
        item: ItemRef,
    },
    /// A player registered a plugin channel (`minecraft:register`).
    ChannelRegistered {
        /// The player.
        player: PlayerRef,
        /// The channel.
        channel: String,
    },
    /// A player unregistered a plugin channel (`minecraft:unregister`).
    ChannelUnregistered {
        /// The player.
        player: PlayerRef,
        /// The channel.
        channel: String,
    },
    // M11a (design §4).
    /// A mob entered the level.
    EntitySpawned {
        /// The mob.
        entity: i32,
        /// Its type.
        entity_type: &'static str,
        /// Why.
        reason: SpawnReason,
    },
    /// A mob's target changed.
    TargetChanged {
        /// The mob.
        entity: i32,
        /// The new target.
        target: Option<EntityRef>,
        /// Why.
        reason: TargetReason,
    },
    /// A mob died.
    EntityDied {
        /// The mob.
        entity: i32,
        /// Its type.
        entity_type: &'static str,
        /// The killing damage type.
        cause: String,
    },
    /// Two animals made a child.
    Bred {
        /// The mother.
        mother: i32,
        /// The father.
        father: i32,
        /// The child.
        child: i32,
        /// The player who fed them, if any.
        breeder: Option<EntityRef>,
    },
    /// An entity turned into another.
    Transformed {
        /// The old entity.
        from: i32,
        /// The new entity.
        to: i32,
        /// Why.
        reason: TransformReason,
    },
    /// A mob dropped an item.
    ItemDroppedByEntity {
        /// The mob.
        entity: i32,
        /// The new item entity.
        item_entity: i32,
        /// The stack.
        item: ItemRef,
    },
    /// A mob picked up (part of) an item entity.
    ItemPickedUpByEntity {
        /// The mob.
        entity: i32,
        /// The item entity.
        item_entity: i32,
        /// The stack before the pickup.
        item: ItemRef,
    },
    /// A mob left the level (Paper's `EntityRemoveEvent`; no hook).
    EntityRemoved {
        /// The mob.
        entity: i32,
        /// Why.
        cause: RemovalReason,
    },
    // M11e SK-W (villagers and raids).
    /// A raid spawned a wave (Paper's `RaidSpawnWaveEvent`).
    RaidWaveSpawned {
        /// The raid.
        raid: i32,
        /// The wave index (`groupsSpawned`).
        wave: i32,
        /// The wave's leader, if one.
        leader: Option<i32>,
        /// The raiders of the wave.
        raiders: Vec<i32>,
    },
    /// A raid finished and made its winners heroes (Paper's `RaidFinishEvent`).
    RaidFinished {
        /// The raid.
        raid: i32,
        /// The winners.
        winners: Vec<PlayerRef>,
    },
    /// A raid stopped (Paper's `RaidStopEvent`).
    RaidStopped {
        /// The raid.
        raid: i32,
        /// Why.
        reason: RaidStopReason,
    },
}

/// `server.tick_end` (Paper's `ServerTickEndEvent`): the level finished a tick. Read-only: the
/// world is lent for the call.
#[derive(Clone, Copy)]
pub struct TickEnd<'a> {
    /// The game time after the tick.
    pub game_time: i64,
    /// The level, for reading.
    pub world: &'a dyn crate::world::BlockWorld,
}

impl std::fmt::Debug for TickEnd<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TickEnd")
            .field("game_time", &self.game_time)
            .finish_non_exhaustive()
    }
}

/// The hooks the game asks and the observer it tells; see the module documentation. Every
/// method has a default that allows or ignores, so a host implements only what it listens to.
///
/// Calls are synchronous, on the thread that runs the event's level. Implementations must
/// not block for long: a slow hook stalls the tick.
pub trait GameHooks: std::fmt::Debug + Send + Sync {
    /// Whether any hook may answer something other than [`Decision::Allow`]. `false` lets a
    /// call site skip building the event ([`NoHooks`]); defaults to `true`.
    fn active(&self) -> bool {
        true
    }

    /// Whether post-events are wanted; `false` keeps the outbox free of them. Defaults to
    /// `false`.
    fn observes(&self) -> bool {
        false
    }

    /// A post-event ([`Observed`]).
    fn observe(&self, scope: Scope, event: &Observed) {
        let _ = (scope, event);
    }

    /// `player.pre_login` (cancellable). [`Decision::Cancel`] refuses the login with an empty
    /// reason; [`Decision::Modify`] refuses it with the given reason. Called off the game
    /// thread, before the player has a level.
    fn pre_login(&self, event: &PreLogin) -> Decision<TextComponent> {
        let _ = event;
        Decision::Allow
    }

    /// `player.join` (not cancellable): [`Decision::Modify`] replaces the join message, `None`
    /// broadcasts none.
    fn join(&self, scope: Scope, event: &Join) -> Decision<Option<TextComponent>> {
        let _ = (scope, event);
        Decision::Allow
    }

    /// `player.quit` (not cancellable): [`Decision::Modify`] replaces the left message, `None`
    /// broadcasts none.
    fn quit(&self, scope: Scope, event: &Quit) -> Decision<Option<TextComponent>> {
        let _ = (scope, event);
        Decision::Allow
    }

    /// `player.chat` (cancellable): [`Decision::Cancel`] broadcasts nothing;
    /// [`Decision::Modify`] broadcasts the new text as the message's unsigned content.
    fn chat(&self, scope: Scope, event: &Chat) -> Decision<String> {
        let _ = (scope, event);
        Decision::Allow
    }

    /// `player.command` (cancellable): [`Decision::Cancel`] runs nothing (the spam counter
    /// still counts it); [`Decision::Modify`] runs the new command line.
    fn command(&self, scope: Scope, event: &Command) -> Decision<String> {
        let _ = (scope, event);
        Decision::Allow
    }

    /// `block.break` (cancellable): [`Decision::Cancel`] leaves the block and resends it and
    /// its block entity to the player; [`Decision::Modify`] can suppress the drops.
    fn block_break(&self, scope: Scope, event: &BlockBreak) -> Decision<BreakChange> {
        let _ = (scope, event);
        Decision::Allow
    }

    /// `block.place` (cancellable): [`Decision::Cancel`] reverts every captured write, keeps
    /// the stack and resyncs the held slot. [`Decision::Modify`] is ignored.
    fn block_place(&self, scope: Scope, event: &BlockPlace) -> Decision {
        let _ = (scope, event);
        Decision::Allow
    }

    /// `player.interact` (cancellable): [`Decision::Cancel`] skips the use (the clicked
    /// blocks and the held slot are resent). [`Decision::Modify`] is ignored.
    fn interact(&self, scope: Scope, event: &Interact) -> Decision {
        let _ = (scope, event);
        Decision::Allow
    }

    /// `entity.damage` (cancellable): [`Decision::Cancel`] refuses the hurt with nothing
    /// changed; [`Decision::Modify`] deals the given amount instead.
    fn damage(&self, scope: Scope, event: &Damage) -> Decision<f32> {
        let _ = (scope, event);
        Decision::Allow
    }

    /// `player.death` (not cancellable): [`Decision::Modify`] changes the message, the
    /// inventory drops and the experience.
    fn death(&self, scope: Scope, event: &Death) -> Decision<DeathChange> {
        let _ = (scope, event);
        Decision::Allow
    }

    /// `player.drop_item` (cancellable): [`Decision::Cancel`] puts the stack back in the
    /// inventory. [`Decision::Modify`] is ignored.
    fn drop_item(&self, scope: Scope, event: &DropItem) -> Decision {
        let _ = (scope, event);
        Decision::Allow
    }

    /// `player.pickup_item` (cancellable): [`Decision::Cancel`] leaves the item where it is.
    /// [`Decision::Modify`] is ignored.
    fn pickup_item(&self, scope: Scope, event: &PickupItem) -> Decision {
        let _ = (scope, event);
        Decision::Allow
    }

    // M11a (design §4): mobs. The owner package of each hook wires its call.

    /// `entity.pre_spawn`: [`PreSpawnDecision::Cancel`] skips one candidate and
    /// [`PreSpawnDecision::Abort`] stops the current pack.
    fn pre_entity_spawn(&self, scope: Scope, event: &PreEntitySpawn) -> PreSpawnDecision {
        let _ = (scope, event);
        PreSpawnDecision::Allow
    }

    /// `entity.spawn` (cancellable): [`Decision::Cancel`] discards the entity and its
    /// passengers before they are added. [`Decision::Modify`] is ignored.
    fn entity_spawn(&self, scope: Scope, event: &EntitySpawn) -> Decision {
        let _ = (scope, event);
        Decision::Allow
    }

    /// `entity.target` (cancellable): [`Decision::Cancel`] keeps the target unchanged;
    /// [`Decision::Modify`] sets another target (validated again).
    fn entity_target(&self, scope: Scope, event: &EntityTarget) -> Decision<Option<EntityRef>> {
        let _ = (scope, event);
        Decision::Allow
    }

    /// `entity.death` (cancellable): [`Decision::Cancel`] keeps the mob alive at full health
    /// with nothing dropped; [`Decision::Modify`] changes the experience, the drops kept and
    /// the death sound.
    fn entity_death(&self, scope: Scope, event: &EntityDeath) -> Decision<EntityDeathChange> {
        let _ = (scope, event);
        Decision::Allow
    }

    /// `entity.breed` (cancellable): [`Decision::Cancel`] resets the love and spawns no child
    /// (its draws stay); [`Decision::Modify`] changes the experience.
    fn entity_breed(&self, scope: Scope, event: &EntityBreed) -> Decision<i32> {
        let _ = (scope, event);
        Decision::Allow
    }

    /// `entity.enter_love_mode` (cancellable): [`Decision::Cancel`] leaves the animal out of
    /// love (the food is already used); [`Decision::Modify`] changes the love ticks.
    fn enter_love_mode(&self, scope: Scope, event: &EnterLoveMode) -> Decision<i32> {
        let _ = (scope, event);
        Decision::Allow
    }

    /// `player.toggle_age_lock` (cancellable): [`Decision::Cancel`] changes nothing.
    /// [`Decision::Modify`] is ignored.
    fn toggle_age_lock(&self, scope: Scope, event: &ToggleAgeLock) -> Decision {
        let _ = (scope, event);
        Decision::Allow
    }

    /// `entity.transform` (cancellable): [`Decision::Cancel`] skips the conversion and resets
    /// its timer. [`Decision::Modify`] is ignored.
    fn entity_transform(&self, scope: Scope, event: &EntityTransform) -> Decision {
        let _ = (scope, event);
        Decision::Allow
    }

    /// `entity.combust` (cancellable): [`Decision::Cancel`] sets no fire;
    /// [`Decision::Modify`] changes the seconds.
    fn entity_combust(&self, scope: Scope, event: &EntityCombust) -> Decision<f32> {
        let _ = (scope, event);
        Decision::Allow
    }

    /// `entity.explosion_prime` (cancellable): [`Decision::Cancel`] keeps the entity (a
    /// creeper's fuse restarts and it is no longer ignited); [`Decision::Modify`] changes the
    /// radius and the fire flag.
    fn explosion_prime(&self, scope: Scope, event: &ExplosionPrime) -> Decision<(f32, bool)> {
        let _ = (scope, event);
        Decision::Allow
    }

    /// `entity.creeper_ignite` (cancellable): [`Decision::Cancel`] leaves the flag;
    /// [`Decision::Modify`] sets the given value instead.
    fn creeper_ignite(&self, scope: Scope, event: &CreeperIgnite) -> Decision<bool> {
        let _ = (scope, event);
        Decision::Allow
    }

    /// `entity.drop_item` (cancellable): [`Decision::Cancel`] does not add the item.
    /// [`Decision::Modify`] is ignored.
    fn entity_drop_item(&self, scope: Scope, event: &EntityDropItem) -> Decision {
        let _ = (scope, event);
        Decision::Allow
    }

    /// `entity.pickup_item` (cancellable): [`Decision::Cancel`] leaves the item where it is.
    /// [`Decision::Modify`] is ignored.
    fn entity_pickup_item(&self, scope: Scope, event: &EntityPickupItem) -> Decision {
        let _ = (scope, event);
        Decision::Allow
    }

    /// `entity.break_door` (cancellable): [`Decision::Cancel`] keeps the door and restarts
    /// the goal. [`Decision::Modify`] is ignored.
    fn entity_break_door(&self, scope: Scope, event: &EntityBreakDoor) -> Decision {
        let _ = (scope, event);
        Decision::Allow
    }

    /// `entity.interact` (cancellable): [`Decision::Cancel`] skips the interaction (retried
    /// next tick). [`Decision::Modify`] is ignored.
    fn entity_interact(&self, scope: Scope, event: &EntityInteract) -> Decision {
        let _ = (scope, event);
        Decision::Allow
    }

    /// `entity.shoot_bow` (cancellable): [`Decision::Cancel`] discards the arrow with no
    /// sound. [`Decision::Modify`] is ignored.
    fn entity_shoot_bow(&self, scope: Scope, event: &EntityShootBow) -> Decision {
        let _ = (scope, event);
        Decision::Allow
    }

    /// `projectile.launch` (cancellable): [`Decision::Cancel`] removes the projectile.
    /// [`Decision::Modify`] is ignored.
    fn projectile_launch(&self, scope: Scope, event: &ProjectileLaunch) -> Decision {
        let _ = (scope, event);
        Decision::Allow
    }

    /// `entity.pathfind` (cancellable): [`Decision::Cancel`] drops that target.
    /// [`Decision::Modify`] is ignored.
    fn entity_pathfind(&self, scope: Scope, event: &EntityPathfind) -> Decision {
        let _ = (scope, event);
        Decision::Allow
    }

    /// `entity.jump` (cancellable): [`Decision::Cancel`] clears the jump.
    /// [`Decision::Modify`] is ignored.
    fn entity_jump(&self, scope: Scope, event: &EntityJump) -> Decision {
        let _ = (scope, event);
        Decision::Allow
    }

    /// `player.interact_entity` (cancellable): [`Decision::Cancel`] skips the use; the
    /// entity's metadata, equipment and leash are resent. [`Decision::Modify`] is ignored.
    fn interact_entity(&self, scope: Scope, event: &InteractEntity) -> Decision {
        let _ = (scope, event);
        Decision::Allow
    }

    /// `player.bucket_fill` (cancellable): [`Decision::Cancel`] keeps the empty bucket and
    /// resends the inventory. [`Decision::Modify`] is ignored.
    fn bucket_fill(&self, scope: Scope, event: &BucketFill) -> Decision {
        let _ = (scope, event);
        Decision::Allow
    }

    /// `player.egg_throw` (not cancellable): [`Decision::Modify`] changes the hatching.
    fn egg_throw(&self, scope: Scope, event: &EggThrow) -> Decision<HatchChange> {
        let _ = (scope, event);
        Decision::Allow
    }

    // M11b ES: enderman and slime.

    /// `entity.teleport` (cancellable): [`Decision::Cancel`] keeps the mob where it is (the
    /// teleport fails); [`Decision::Modify`] moves it to another destination.
    fn entity_teleport(&self, scope: Scope, event: &EntityTeleport) -> Decision<Vec3> {
        let _ = (scope, event);
        Decision::Allow
    }

    /// `entity.change_block` (cancellable, may start cancelled): [`Decision::Allow`] keeps
    /// the starting state ([`EntityChangeBlock::cancelled`]), [`Decision::Cancel`] stops the
    /// change and [`Decision::Modify`] sets whether it happens (`setCancelled(!value)`). A
    /// cancelled change still counts as eaten for a sheep.
    fn entity_change_block(&self, scope: Scope, event: &EntityChangeBlock) -> Decision<bool> {
        let _ = (scope, event);
        Decision::Allow
    }

    /// `entity.enderman_escape` (cancellable): [`Decision::Cancel`] keeps the enderman from
    /// teleporting away. [`Decision::Modify`] is ignored.
    fn enderman_escape(&self, scope: Scope, event: &EndermanEscape) -> Decision {
        let _ = (scope, event);
        Decision::Allow
    }

    /// `entity.enderman_attack_player`: whether the player angers the enderman. The event
    /// starts cancelled when the player does not stare ([`EndermanAttackPlayer::stared`]):
    /// [`Decision::Allow`] keeps that answer, [`Decision::Cancel`] refuses and
    /// [`Decision::Modify`] answers the value.
    fn enderman_attack_player(&self, scope: Scope, event: &EndermanAttackPlayer) -> Decision<bool> {
        let _ = (scope, event);
        Decision::Allow
    }

    /// `entity.slime_split` (cancellable): [`Decision::Cancel`] (or a count of 0 or less)
    /// splits nothing; [`Decision::Modify`] changes the number of children.
    fn slime_split(&self, scope: Scope, event: &SlimeSplit) -> Decision<i32> {
        let _ = (scope, event);
        Decision::Allow
    }

    /// `entity.slime_pathfind` (cancellable): [`Decision::Cancel`] stops the goal (or, for a
    /// new direction, keeps the old one); [`Decision::Modify`] sets the new direction's yaw.
    fn slime_pathfind(&self, scope: Scope, event: &SlimePathfind) -> Decision<f32> {
        let _ = (scope, event);
        Decision::Allow
    }

    // M11b BJ: the bat.

    /// `entity.bat_toggle_sleep` (cancellable): [`Decision::Cancel`] keeps the bat as it is
    /// (the wake-up sound is not played). [`Decision::Modify`] is ignored.
    fn bat_toggle_sleep(&self, scope: Scope, event: &BatToggleSleep) -> Decision {
        let _ = (scope, event);
        Decision::Allow
    }

    // M11b FI: the fish.

    /// `player.bucket_entity` (cancellable): [`Decision::Cancel`] keeps the fish and the water
    /// bucket (the use fails; the application resends the hand and the fish).
    /// [`Decision::Modify`] is ignored.
    fn bucket_entity(&self, scope: Scope, event: &BucketEntity) -> Decision {
        let _ = (scope, event);
        Decision::Allow
    }

    /// `entity.puffer_fish_state_change` (cancellable): [`Decision::Cancel`] keeps the state
    /// and holds the inflate counter or deflate timer for the tick. [`Decision::Modify`] is
    /// ignored.
    fn puffer_fish_state_change(&self, scope: Scope, event: &PufferFishStateChange) -> Decision {
        let _ = (scope, event);
        Decision::Allow
    }

    // M11b WPS: the witch and the sheep.

    /// `player.shear_entity` (cancellable): [`Decision::Cancel`] leaves the mob unsheared, the
    /// shears undamaged and the interaction passing. Changing the drops is not supported.
    fn shear_entity(&self, scope: Scope, event: &ShearEntity) -> Decision {
        let _ = (scope, event);
        Decision::Allow
    }

    /// `block.shear_entity` (cancellable): [`Decision::Cancel`] leaves this mob unsheared and
    /// the dispenser goes on to the next one in front, its shears undamaged. Changing the
    /// drops is not supported.
    fn block_shear_entity(&self, scope: Scope, event: &BlockShearEntity) -> Decision {
        let _ = (scope, event);
        Decision::Allow
    }

    /// `entity.sheep_dye_wool` (cancellable): [`Decision::Cancel`] keeps the colour and the
    /// dye (the dye sound already played); [`Decision::Modify`] sets another dye id.
    fn sheep_dye_wool(&self, scope: Scope, event: &SheepDyeWool) -> Decision<u8> {
        let _ = (scope, event);
        Decision::Allow
    }

    /// `entity.sheep_regrow_wool` (cancellable): [`Decision::Cancel`] skips the whole of
    /// `ate` (the wool stays sheared and a lamb does not grow).
    fn sheep_regrow_wool(&self, scope: Scope, event: &SheepRegrowWool) -> Decision {
        let _ = (scope, event);
        Decision::Allow
    }

    /// `entity.witch_ready_potion` (cancellable): [`Decision::Cancel`] puts an empty hand in
    /// place of the potion (the witch still "drinks" for 0 ticks, with its sound and slowdown,
    /// as Paper's empty stack does). Changing the potion is not supported.
    fn witch_ready_potion(&self, scope: Scope, event: &WitchPotion) -> Decision {
        let _ = (scope, event);
        Decision::Allow
    }

    /// `entity.witch_consume_potion` (cancellable): [`Decision::Cancel`] drinks no effect (the
    /// potion is still gone). Changing the potion is not supported.
    fn witch_consume_potion(&self, scope: Scope, event: &WitchPotion) -> Decision {
        let _ = (scope, event);
        Decision::Allow
    }

    /// `entity.witch_throw_potion` (cancellable): [`Decision::Cancel`] throws nothing and plays
    /// no sound. Changing the potion is not supported.
    fn witch_throw_potion(&self, scope: Scope, event: &WitchThrowPotion) -> Decision {
        let _ = (scope, event);
        Decision::Allow
    }

    // M11c1 SK: lightning, piglins, phantoms and spellcasters.

    /// `weather.lightning_strike` (cancellable): [`Decision::Cancel`] adds no bolt.
    /// [`Decision::Modify`] is ignored.
    fn weather_lightning_strike(&self, scope: Scope, event: &LightningStrike) -> Decision {
        let _ = (scope, event);
        Decision::Allow
    }

    /// `entity.creeper_power` (cancellable): [`Decision::Cancel`] leaves the creeper
    /// uncharged. [`Decision::Modify`] is ignored.
    fn creeper_power(&self, scope: Scope, event: &CreeperPower) -> Decision {
        let _ = (scope, event);
        Decision::Allow
    }

    /// `entity.zap` (cancellable): [`Decision::Cancel`] keeps the struck entity as it is.
    /// [`Decision::Modify`] is ignored.
    fn entity_zap(&self, scope: Scope, event: &EntityZap) -> Decision {
        let _ = (scope, event);
        Decision::Allow
    }

    /// `block.ignite` (cancellable): [`Decision::Cancel`] places no fire. [`Decision::Modify`]
    /// is ignored.
    fn block_ignite(&self, scope: Scope, event: &BlockIgnite) -> Decision {
        let _ = (scope, event);
        Decision::Allow
    }

    /// `entity.piglin_barter` (cancellable): [`Decision::Cancel`] throws nothing (the admired
    /// item is gone). Changing the outcome is not supported.
    fn piglin_barter(&self, scope: Scope, event: &PiglinBarter) -> Decision {
        let _ = (scope, event);
        Decision::Allow
    }

    /// `entity.phantom_pre_spawn`: [`PreSpawnDecision::Cancel`] skips one phantom and
    /// [`PreSpawnDecision::Abort`] stops the player's group.
    fn phantom_pre_spawn(&self, scope: Scope, event: &PhantomPreSpawn) -> PreSpawnDecision {
        let _ = (scope, event);
        PreSpawnDecision::Allow
    }

    /// `entity.spell_cast` (cancellable): [`Decision::Cancel`] casts nothing.
    /// [`Decision::Modify`] is ignored.
    fn spell_cast(&self, scope: Scope, event: &SpellCast) -> Decision {
        let _ = (scope, event);
        Decision::Allow
    }

    // M11d SK-R: mounting.

    /// `entity.vehicle_enter` (cancellable): [`Decision::Cancel`] refuses the mount with
    /// nothing changed. [`Decision::Modify`] is ignored.
    fn vehicle_enter(&self, scope: Scope, event: &VehicleEnter) -> Decision {
        let _ = (scope, event);
        Decision::Allow
    }

    /// `entity.mount` (cancellable), after `entity.vehicle_enter`: [`Decision::Cancel`]
    /// refuses the mount with nothing changed. [`Decision::Modify`] is ignored.
    fn entity_mount(&self, scope: Scope, event: &EntityMount) -> Decision {
        let _ = (scope, event);
        Decision::Allow
    }

    /// `entity.dismount` (cancellable when [`EntityDismount::cancellable`]): [`Decision::Cancel`]
    /// keeps the passenger riding. [`Decision::Modify`] is ignored.
    fn entity_dismount(&self, scope: Scope, event: &EntityDismount) -> Decision {
        let _ = (scope, event);
        Decision::Allow
    }

    /// `entity.vehicle_exit` (cancellable when [`VehicleExit::cancellable`]), before
    /// `entity.dismount`: [`Decision::Cancel`] keeps the passenger riding.
    /// [`Decision::Modify`] is ignored.
    fn vehicle_exit(&self, scope: Scope, event: &VehicleExit) -> Decision {
        let _ = (scope, event);
        Decision::Allow
    }

    // M11d LD: leashing.

    /// `entity.leash` (cancellable): [`Decision::Cancel`] does not attach (the lead is kept).
    /// [`Decision::Modify`] is ignored.
    fn leash(&self, scope: Scope, event: &Leash) -> Decision {
        let _ = (scope, event);
        Decision::Allow
    }

    /// `entity.unleash`: [`Decision::Cancel`] keeps the leash, except when the holder or the
    /// leashed entity is gone (Paper ignores it then); [`Decision::Modify`] sets whether a
    /// lead item drops.
    fn unleash(&self, scope: Scope, event: &Unleash) -> Decision<bool> {
        let _ = (scope, event);
        Decision::Allow
    }

    // M11e SK-W: villagers and raids.

    /// `villager.acquire_trade` (cancellable): [`Decision::Cancel`] drops the new offer.
    /// [`Decision::Modify`] is ignored.
    fn villager_acquire_trade(&self, scope: Scope, event: &VillagerAcquireTrade) -> Decision {
        let _ = (scope, event);
        Decision::Allow
    }

    // M11d BT: containers.

    /// `inventory.open` (cancellable): [`Decision::Cancel`] does not open the menu (the
    /// window id is still spent, as Paper's `openMenu` does). [`Decision::Modify`] is
    /// ignored.
    fn inventory_open(&self, scope: Scope, event: &InventoryOpen) -> Decision {
        let _ = (scope, event);
        Decision::Allow
    }

    /// `villager.replenish_trade` (cancellable): [`Decision::Cancel`] skips the reset;
    /// [`Decision::Modify`] counts as not cancelled (Paper never reads the bonus).
    fn villager_replenish_trade(
        &self,
        scope: Scope,
        event: &VillagerReplenishTrade,
    ) -> Decision<i32> {
        let _ = (scope, event);
        Decision::Allow
    }

    // M11d TT: turtles.

    /// `entity.turtle_go_home` (cancellable): [`Decision::Cancel`] keeps the go-home goal from
    /// starting.
    fn turtle_go_home(&self, scope: Scope, event: &TurtleGoHome) -> Decision {
        let _ = (scope, event);
        Decision::Allow
    }

    /// `villager.career_change` (cancellable): [`Decision::Cancel`] keeps the profession;
    /// [`Decision::Modify`] sets another `minecraft:villager_profession` registry id.
    fn villager_career_change(&self, scope: Scope, event: &VillagerCareerChange) -> Decision<i32> {
        let _ = (scope, event);
        Decision::Allow
    }

    /// `entity.turtle_start_digging` (cancellable): [`Decision::Cancel`] does not start the
    /// dig and leaves the egg flag alone.
    fn turtle_start_digging(&self, scope: Scope, event: &TurtleStartDigging) -> Decision {
        let _ = (scope, event);
        Decision::Allow
    }

    /// `raid.trigger` (cancellable): [`Decision::Cancel`] starts no raid. [`Decision::Modify`]
    /// is ignored.
    fn raid_trigger(&self, scope: Scope, event: &RaidTrigger) -> Decision {
        let _ = (scope, event);
        Decision::Allow
    }

    /// `entity.turtle_lay_egg` (cancellable): [`Decision::Cancel`] places no egg (the turtle
    /// still ends its laying and enters love); [`Decision::Modify`] sets the egg count.
    fn turtle_lay_egg(&self, scope: Scope, event: &TurtleLayEgg) -> Decision<i32> {
        let _ = (scope, event);
        Decision::Allow
    }

    /// `server.tick_end`: a level finished a tick (called by hosts that opt in, such as the
    /// in-memory replay world; the lockstep extension listens to it).
    fn tick_end(&self, scope: Scope, event: &TickEnd<'_>) {
        let _ = (scope, event);
    }

    /// `bell.ring` (cancellable): [`Decision::Cancel`] does not ring the bell (the click still
    /// swings). [`Decision::Modify`] is ignored.
    fn bell_ring(&self, scope: Scope, event: &BellRing) -> Decision {
        let _ = (scope, event);
        Decision::Allow
    }

    /// `bell.resonate`: [`Decision::Modify`] replaces the entities the resonance reveals.
    fn bell_resonate(&self, scope: Scope, event: &BellResonate) -> Decision<Vec<i32>> {
        let _ = (scope, event);
        Decision::Allow
    }

    /// `entity.fertilize_egg` (cancellable): [`Decision::Cancel`] leaves the mother without an
    /// egg (the breed bookkeeping already ran, a known difference from Paper's early return).
    fn entity_fertilize_egg(&self, scope: Scope, event: &EntityFertilizeEgg) -> Decision {
        let _ = (scope, event);
        Decision::Allow
    }

    /// `inventory.trade_select` (cancellable): [`Decision::Cancel`] keeps the merchant's
    /// selection and resends the menu, as Paper's cancelled `TradeSelectEvent` does.
    fn trade_select(&self, scope: Scope, event: &TradeSelect) -> Decision {
        let _ = (scope, event);
        Decision::Allow
    }

    /// `player.trade` (cancellable): [`Decision::Cancel`] deletes the taken result and resends
    /// the menu and the offers; [`Decision::Modify`] replaces the offer and the two flags.
    fn player_trade(&self, scope: Scope, event: &PlayerTrade) -> Decision<TradeChange> {
        let _ = (scope, event);
        Decision::Allow
    }

    // M11d HC: skeleton horses.

    /// `entity.skeleton_horse_trap` (cancellable): [`Decision::Cancel`] leaves the skeleton
    /// horse trapped and spawns nothing. [`Decision::Modify`] is ignored.
    fn skeleton_horse_trap(&self, scope: Scope, event: &SkeletonHorseTrap) -> Decision {
        let _ = (scope, event);
        Decision::Allow
    }
}

impl dyn GameHooks + '_ {
    /// Asks a hook only when the hooks are [`GameHooks::active`]: with [`NoHooks`] the event is
    /// never built.
    pub fn ask<M>(&self, ask: impl FnOnce(&Self) -> Decision<M>) -> Decision<M> {
        if self.active() {
            ask(self)
        } else {
            Decision::Allow
        }
    }

    /// Delivers a post-event only when the hooks [`GameHooks::observes`]: with [`NoHooks`] the
    /// event is never built.
    pub fn tell(&self, scope: Scope, event: impl FnOnce() -> Observed) {
        if self.observes() {
            self.observe(scope, &event());
        }
    }
}

/// No plugins: every hook allows, nothing is observed, and no event is built.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoHooks;

impl GameHooks for NoHooks {
    fn active(&self) -> bool {
        false
    }
}
