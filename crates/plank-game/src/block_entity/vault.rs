//! Vaults (`VaultBlockEntity`, trial chambers): the reward state machine, its saved data and
//! the key that unlocks it.
//!
//! # Saved state
//!
//! A vault saves three compounds (each field optional with a default, so an absent or default
//! field is not written):
//!
//! * `config` ([`VaultConfig`]): the loot table, the activation and deactivation ranges, the
//!   key item and an optional loot table for the display item. An absent `config` is the
//!   default config (a trial key, the trial chambers reward table, ranges 4 and 4.5); a
//!   `config` that fails to decode (an activation range above the deactivation range) is the
//!   default too.
//! * `shared_data` ([`VaultSharedData`]): the display item, the connected players and the
//!   particle range. It is what the update tag sends to clients.
//! * `server_data` ([`VaultServerData`]): the rewarded players (at most 128, the oldest
//!   dropped), when state updates resume, the items left to eject and how many ejections the
//!   reward needed.
//!
//! # The state machine
//!
//! The block's `vault_state` property is the state ([`VaultState`]):
//!
//! * `inactive` and `active` re-detect the players around (within the activation range from
//!   `inactive`, the deactivation range from `active`), pause state updates for 20 ticks and
//!   become `active` when any player is connected, else `inactive`;
//! * `unlocking` pauses 20 ticks and becomes `ejecting`;
//! * `ejecting` ejects one saved item per visit (dispensed upwards with level event 3017 and
//!   the eject sound), pauses 20 ticks and, once nothing is left, marks the ejection finished
//!   and re-detects the players.
//!
//! Every transition sets the block state and runs the state's enter and exit actions: level
//! events 3015 (active) and 3016 (inactive, with the ominous flag as data 1), the insert sound
//! (unlocking), and the open and close shutter sounds (ejecting). While `active`, the display
//! item is cycled every 20 ticks from the loot table with the level random.
//!
//! # Inserting a key
//!
//! [`try_insert_key`] is the block's `useItemOn` on an `active` vault with a stack in hand: a
//! stack equal to the key item (same components, enough count) from a player not rewarded yet
//! rolls the loot table (with the player's tool and luck parameters), consumes the key, saves
//! the reward to eject, adds the player to the rewarded list and starts unlocking. A wrong
//! stack or a rewarded player fails with a sound, at most every 15 ticks (the timestamp is
//! transient, in [`VaultRuntime`]).

use plank_items::ItemStack;
use plank_nbt::{Compound, Tag};
use plank_types::BlockPos;

use crate::blocks::families::state;
use crate::loot::eval::{self, LootContext};
use crate::loot::random::{RandomSequences, RandomSource};
use crate::loot::table::LootTable;
use crate::world::flags::UpdateFlags;
use crate::world::{BlockWorld, Direction};

/// Key of the configuration compound.
pub const CONFIG: &str = "config";
/// Key of the shared data compound.
pub const SHARED_DATA: &str = "shared_data";
/// Key of the server data compound.
pub const SERVER_DATA: &str = "server_data";

/// The default loot table (`BuiltInLootTables.TRIAL_CHAMBERS_REWARD`).
pub const DEFAULT_LOOT_TABLE: &str = "minecraft:chests/trial_chambers/reward";

/// Level event: the vault became active.
pub const EVENT_ACTIVE: i32 = 3015;
/// Level event: the vault became inactive.
pub const EVENT_INACTIVE: i32 = 3016;
/// Level event: an item was ejected.
pub const EVENT_EJECTED: i32 = 3017;

/// A vault's state (the block's `vault_state` property).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VaultState {
    /// `inactive`.
    Inactive,
    /// `active`.
    Active,
    /// `unlocking`.
    Unlocking,
    /// `ejecting`.
    Ejecting,
}

impl VaultState {
    /// The serialized name.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Inactive => "inactive",
            Self::Active => "active",
            Self::Unlocking => "unlocking",
            Self::Ejecting => "ejecting",
        }
    }

    /// The state of the block state `block`.
    pub fn of(block: u16) -> Self {
        match state::get(block, "vault_state") {
            Some("active") => Self::Active,
            Some("unlocking") => Self::Unlocking,
            Some("ejecting") => Self::Ejecting,
            _ => Self::Inactive,
        }
    }

    /// `lightLevel`: the state's light (6 or 12).
    pub const fn light_level(self) -> i32 {
        match self {
            Self::Inactive => 6,
            Self::Active | Self::Unlocking | Self::Ejecting => 12,
        }
    }

    /// `tickAndGetNext`: the state after one visit of the state machine, updating the data.
    fn tick_and_get_next(
        self,
        world: &mut dyn BlockWorld,
        pos: BlockPos,
        config: &VaultConfig,
        server: &mut VaultServerData,
        shared: &mut VaultSharedData,
    ) -> Self {
        match self {
            Self::Inactive => Self::update_for_connected_players(
                world,
                pos,
                config,
                server,
                shared,
                config.activation_range,
            ),
            Self::Active => Self::update_for_connected_players(
                world,
                pos,
                config,
                server,
                shared,
                config.deactivation_range,
            ),
            Self::Unlocking => {
                server.pause_state_updating_for_twenty_ticks(world.game_time());
                Self::Ejecting
            }
            Self::Ejecting => {
                if server.items_to_eject.is_empty() {
                    server.mark_ejection_finished();
                    Self::update_for_connected_players(
                        world,
                        pos,
                        config,
                        server,
                        shared,
                        config.deactivation_range,
                    )
                } else {
                    let progress = server.ejection_progress();
                    let item = server.pop_next_item_to_eject();
                    eject_result_item(world, pos, item, progress);
                    shared.set_display_item(server.next_item_to_eject());
                    server.pause_state_updating_for_twenty_ticks(world.game_time());
                    Self::Ejecting
                }
            }
        }
    }

    /// `updateStateForConnectedPlayers`.
    fn update_for_connected_players(
        world: &mut dyn BlockWorld,
        vault_pos: BlockPos,
        vault_config: &VaultConfig,
        reward_record: &mut VaultServerData,
        visible_record: &mut VaultSharedData,
        reach: f64,
    ) -> Self {
        // The detection runs first; the connected check below reads its result.
        visible_record.update_connected_players_within_range(
            world.as_dyn(),
            vault_pos,
            reward_record,
            vault_config,
            reach,
        );
        // The pause is counted from the current game time: twenty ticks ahead.
        reward_record.pause_state_updating_for_twenty_ticks(world.game_time());
        if visible_record.has_connected_players() {
            return Self::Active;
        }
        Self::Inactive
    }

    /// `onTransition`: the exit action of the old state, then the enter action of the new one.
    fn on_transition(
        self,
        world: &mut dyn BlockWorld,
        pos: BlockPos,
        to: Self,
        config: &VaultConfig,
        shared: &mut VaultSharedData,
        ominous: bool,
    ) {
        if self == Self::Ejecting {
            play_sound(world, pos, "minecraft:block.vault.close_shutter");
        }
        match to {
            Self::Inactive => {
                shared.set_display_item(ItemStack::EMPTY);
                level_event(world, EVENT_INACTIVE, pos, i32::from(ominous));
            }
            Self::Active => {
                if !shared.has_display_item() {
                    cycle_display_item_from_loot_table(world, to, config, shared, pos);
                }
                level_event(world, EVENT_ACTIVE, pos, i32::from(ominous));
            }
            Self::Unlocking => play_sound(world, pos, "minecraft:block.vault.insert_item"),
            Self::Ejecting => play_sound(world, pos, "minecraft:block.vault.open_shutter"),
        }
    }
}

/// `VaultConfig`.
#[derive(Debug, Clone, PartialEq)]
pub struct VaultConfig {
    /// The loot table rolled when a key unlocks the vault.
    pub loot_table: String,
    /// The range within which players activate it.
    pub activation_range: f64,
    /// The range within which players keep it active.
    pub deactivation_range: f64,
    /// The item that unlocks it (an empty stack never does).
    pub key_item: ItemStack,
    /// A loot table to display instead of [`VaultConfig::loot_table`].
    pub override_loot_table_to_display: Option<String>,
}

impl Default for VaultConfig {
    fn default() -> Self {
        Self {
            loot_table: DEFAULT_LOOT_TABLE.to_owned(),
            activation_range: 4.0,
            deactivation_range: 4.5,
            key_item: ItemStack::of(
                plank_items::ItemId::from_name("minecraft:trial_key")
                    .unwrap_or(plank_items::ItemId::AIR),
                1,
            ),
            override_loot_table_to_display: None,
        }
    }
}

impl VaultConfig {
    /// The table to display (`overrideLootTableToDisplay().orElse(lootTable())`).
    pub fn display_loot_table(&self) -> &str {
        self.override_loot_table_to_display
            .as_deref()
            .unwrap_or(&self.loot_table)
    }

    /// The saved form (`CODEC`): fields at their default are omitted.
    pub(super) fn decode(nbt: &Compound) -> Self {
        let Some(config) = nbt.compound(CONFIG) else {
            return Self::default();
        };
        let default = Self::default();
        let loot_table = config
            .string("loot_table")
            .map_or_else(|| default.loot_table.clone(), str::to_owned);
        let activation_range = config
            .double("activation_range")
            .unwrap_or(default.activation_range);
        let deactivation_range = config
            .double("deactivation_range")
            .unwrap_or(default.deactivation_range);
        if activation_range > deactivation_range {
            return default;
        }
        let key_item = config
            .compound("key_item")
            .and_then(|item| ItemStack::from_nbt(item).ok())
            .unwrap_or(ItemStack::EMPTY);
        let override_loot_table_to_display = config
            .string("override_loot_table_to_display")
            .map(str::to_owned);
        Self {
            loot_table,
            activation_range,
            deactivation_range,
            key_item,
            override_loot_table_to_display,
        }
    }

    /// Writes the fields into the `config` compound of `out`, omitting defaults.
    pub fn encode(&self, out: &mut Compound) {
        let default = Self::default();
        let mut config = Compound::new();
        if self.loot_table != default.loot_table {
            config.insert("loot_table", self.loot_table.as_str());
        }
        if self.activation_range.to_bits() != default.activation_range.to_bits() {
            config.insert("activation_range", self.activation_range);
        }
        if self.deactivation_range.to_bits() != default.deactivation_range.to_bits() {
            config.insert("deactivation_range", self.deactivation_range);
        }
        if !self.key_item.is_empty()
            && let Ok(item) = self.key_item.to_nbt()
        {
            config.insert("key_item", item);
        }
        if let Some(table) = &self.override_loot_table_to_display {
            config.insert("override_loot_table_to_display", table.as_str());
        }
        if config.is_empty() {
            out.insert(CONFIG, Compound::new());
        } else {
            out.insert(CONFIG, config);
        }
    }
}

/// `VaultSharedData`: what clients see of a vault.
#[derive(Debug, Clone, PartialEq)]
pub struct VaultSharedData {
    /// The item on display.
    pub display_item: ItemStack,
    /// The players connected to it, in insertion order (a linked set).
    pub connected_players: Vec<u128>,
    /// The range of the connection particles.
    pub connected_particles_range: f64,
    /// A change not written yet.
    pub dirty: bool,
}

impl Default for VaultSharedData {
    fn default() -> Self {
        Self {
            display_item: ItemStack::EMPTY,
            connected_players: Vec::new(),
            connected_particles_range: VaultConfig::default().deactivation_range,
            dirty: false,
        }
    }
}

impl VaultSharedData {
    /// Whether an item is on display.
    pub fn has_display_item(&self) -> bool {
        !self.display_item.is_empty()
    }

    /// `setDisplayItem`: marks a change when the stack differs.
    pub fn set_display_item(&mut self, stack: ItemStack) {
        if self.display_item != stack {
            self.display_item = stack;
            self.dirty = true;
        }
    }

    /// Whether any player is connected.
    pub fn has_connected_players(&self) -> bool {
        !self.connected_players.is_empty()
    }

    /// `updateConnectedPlayersWithinRange`: the non-spectator players within `limit` of the
    /// vault (block positions, Euclidean) that were not rewarded yet.
    pub fn update_connected_players_within_range(
        &mut self,
        world: &dyn BlockWorld,
        vault_pos: BlockPos,
        reward_record: &VaultServerData,
        _config: &VaultConfig,
        reach: f64,
    ) {
        let reach_sqr = reach * reach;
        let mut nearby_unrewarded: Vec<u128> = Vec::new();
        for player in world.players() {
            if player.spectator {
                continue;
            }
            // Within reach of the vault (block positions, Euclidean) and not rewarded yet.
            let feet_cell = super::conduit::containing(player.feet);
            if block_distance_squared(vault_pos, feet_cell) < reach_sqr
                && !reward_record.rewarded_players.contains(&player.uuid)
            {
                nearby_unrewarded.push(player.uuid);
            }
        }
        // The linked set compares as a set; the order is kept for the particles and the save.
        let unchanged = nearby_unrewarded.len() == self.connected_players.len()
            && nearby_unrewarded
                .iter()
                .all(|uuid| self.connected_players.contains(uuid));
        if !unchanged {
            self.connected_players = nearby_unrewarded;
            self.dirty = true;
        }
    }

    pub(super) fn decode(nbt: &Compound) -> Self {
        let Some(shared) = nbt.compound(SHARED_DATA) else {
            return Self::default();
        };
        let default = Self::default();
        Self {
            display_item: shared
                .compound("display_item")
                .and_then(|item| ItemStack::from_nbt(item).ok())
                .unwrap_or(ItemStack::EMPTY),
            connected_players: uuids(shared, "connected_players"),
            connected_particles_range: shared
                .double("connected_particles_range")
                .unwrap_or(default.connected_particles_range),
            dirty: false,
        }
    }

    pub(super) fn encode(&self, out: &mut Compound) {
        let default = Self::default();
        let mut shared = Compound::new();
        if !self.display_item.is_empty()
            && let Ok(item) = self.display_item.to_nbt()
        {
            shared.insert("display_item", item);
        }
        if !self.connected_players.is_empty() {
            shared.insert(
                "connected_players",
                Tag::List(
                    self.connected_players
                        .iter()
                        .map(|&u| uuid_tag(u))
                        .collect(),
                ),
            );
        }
        if self.connected_particles_range.to_bits() != default.connected_particles_range.to_bits() {
            shared.insert("connected_particles_range", self.connected_particles_range);
        }
        if shared.is_empty() {
            out.insert(SHARED_DATA, Compound::new());
        } else {
            out.insert(SHARED_DATA, shared);
        }
    }
}

/// `VaultServerData`: the reward state kept on the server.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct VaultServerData {
    /// The players already rewarded, in insertion order (a linked set, at most 128).
    pub rewarded_players: Vec<u128>,
    /// When state updates resume.
    pub state_updating_resumes_at: i64,
    /// The items left to eject, last first.
    pub items_to_eject: Vec<ItemStack>,
    /// How many ejections the reward needed.
    pub total_ejections_needed: i32,
    /// A change not written yet.
    pub dirty: bool,
}

impl VaultServerData {
    /// The most players a vault remembers.
    pub const MAX_REWARDED_PLAYERS: usize = 128;

    /// Whether `uuid` was rewarded already.
    pub fn has_rewarded_player(&self, uuid: u128) -> bool {
        self.rewarded_players.contains(&uuid)
    }

    /// `addToRewardedPlayers`: the oldest is dropped past 128.
    pub fn add_rewarded_player(&mut self, uuid: u128) {
        self.rewarded_players.push(uuid);
        if self.rewarded_players.len() > Self::MAX_REWARDED_PLAYERS {
            self.rewarded_players.remove(0);
        }
        self.dirty = true;
    }

    /// Pauses state updating for twenty ticks from `now`.
    pub fn pause_state_updating_for_twenty_ticks(&mut self, now: i64) {
        self.pause_state_updating_until(now + 20);
    }

    /// `pauseStateUpdatingUntil`.
    pub fn pause_state_updating_until(&mut self, time: i64) {
        self.state_updating_resumes_at = time;
        self.dirty = true;
    }

    /// `markEjectionFinished`.
    pub fn mark_ejection_finished(&mut self) {
        self.total_ejections_needed = 0;
        self.dirty = true;
    }

    /// `setItemsToEject`.
    pub fn set_items_to_eject(&mut self, items: Vec<ItemStack>) {
        self.items_to_eject = items;
        self.total_ejections_needed = i32::try_from(self.items_to_eject.len()).unwrap_or(i32::MAX);
        self.dirty = true;
    }

    /// `getNextItemToEject`: the last one saved.
    pub fn next_item_to_eject(&self) -> ItemStack {
        self.items_to_eject
            .last()
            .cloned()
            .unwrap_or(ItemStack::EMPTY)
    }

    /// `popNextItemToEject`: the last one saved, removed.
    pub fn pop_next_item_to_eject(&mut self) -> ItemStack {
        if self.items_to_eject.is_empty() {
            return ItemStack::EMPTY;
        }
        self.dirty = true;
        self.items_to_eject.pop().unwrap_or(ItemStack::EMPTY)
    }

    /// `ejectionProgress`.
    pub fn ejection_progress(&self) -> f32 {
        if self.total_ejections_needed == 1 {
            return 1.0;
        }
        #[allow(clippy::cast_precision_loss, reason = "small counts")]
        let size = self.items_to_eject.len() as f32;
        #[allow(clippy::cast_precision_loss, reason = "small counts")]
        let total = self.total_ejections_needed as f32;
        1.0 - (size - 1.0) / (total - 1.0)
    }

    /// This data as a handle that can mark itself dirty through the world (the state
    /// machine's helper: vanilla's object is shared).
    pub(super) fn decode(nbt: &Compound) -> Self {
        let Some(server) = nbt.compound(SERVER_DATA) else {
            return Self::default();
        };
        Self {
            rewarded_players: uuids(server, "rewarded_players"),
            state_updating_resumes_at: server.long("state_updating_resumes_at").unwrap_or(0),
            items_to_eject: server
                .list("items_to_eject")
                .map_or_else(Vec::new, |items| {
                    items
                        .iter()
                        .filter_map(Tag::as_compound)
                        .filter_map(|item| ItemStack::from_nbt(item).ok())
                        .collect()
                }),
            total_ejections_needed: server.int("total_ejections_needed").unwrap_or(0),
            dirty: false,
        }
    }

    pub(super) fn encode(&self, out: &mut Compound) {
        let mut server = Compound::new();
        if !self.rewarded_players.is_empty() {
            server.insert(
                "rewarded_players",
                Tag::List(self.rewarded_players.iter().map(|&u| uuid_tag(u)).collect()),
            );
        }
        if self.state_updating_resumes_at != 0 {
            server.insert("state_updating_resumes_at", self.state_updating_resumes_at);
        }
        if !self.items_to_eject.is_empty() {
            let items: Vec<Tag> = self
                .items_to_eject
                .iter()
                .filter_map(|item| item.to_nbt().ok().map(Tag::Compound))
                .collect();
            server.insert("items_to_eject", Tag::List(items));
        }
        if self.total_ejections_needed != 0 {
            server.insert("total_ejections_needed", self.total_ejections_needed);
        }
        if server.is_empty() {
            out.insert(SERVER_DATA, Compound::new());
        } else {
            out.insert(SERVER_DATA, server);
        }
    }
}

/// The transient state of one vault.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct VaultRuntime {
    /// When a failed key insertion last played its sound.
    pub last_insert_fail_timestamp: i64,
    /// The shared data changed outside a tick (a key was inserted): the next tick sends the
    /// block update Paper's dirty-flag flush sends.
    pub pending_shared_update: bool,
}

/// The vault tick: see the module documentation.
pub fn ticker(world: &mut dyn BlockWorld, pos: BlockPos) {
    if state::name(world.state(pos)) != "minecraft:vault" {
        return;
    }
    let mut runtime = world.context().vaults.remove(&pos).unwrap_or_default();
    if runtime.pending_shared_update {
        runtime.pending_shared_update = false;
        world.block_changed(pos);
    }
    world.context().vaults.insert(pos, runtime);
    let Some(nbt) = world.block_entity(pos).map(|entity| entity.nbt.clone()) else {
        return;
    };
    let config = VaultConfig::decode(&nbt);
    let mut shared = VaultSharedData::decode(&nbt);
    let mut server = VaultServerData::decode(&nbt);
    let now = world.game_time();
    let block_state = world.state(pos);
    let ominous = state::get_bool(block_state, "ominous");
    let current = VaultState::of(block_state);
    if now % 20 == 0 && current == VaultState::Active {
        cycle_display_item_from_loot_table(world, current, &config, &mut shared, pos);
    }
    if now >= server.state_updating_resumes_at {
        let next = current.tick_and_get_next(world, pos, &config, &mut server, &mut shared);
        if next != current {
            set_vault_state(world, pos, block_state, next, &config, &mut shared, ominous);
        }
    }
    if server.dirty || shared.dirty {
        if let Some(entity) = world.block_entity_mut(pos) {
            shared.encode(&mut entity.nbt);
            server.encode(&mut entity.nbt);
        }
        if shared.dirty {
            world.block_changed(pos);
        }
        server.dirty = false;
        shared.dirty = false;
    }
}

/// `setVaultState`: the block state, then the transition's actions.
fn set_vault_state(
    world: &mut dyn BlockWorld,
    pos: BlockPos,
    current: u16,
    next: VaultState,
    config: &VaultConfig,
    shared: &mut VaultSharedData,
    ominous: bool,
) {
    let from = VaultState::of(current);
    let new_state = state::with(current, "vault_state", next.name());
    world.set_block_default(pos, new_state, UpdateFlags::ALL);
    from.on_transition(world, pos, next, config, shared, ominous);
}

/// `cycleDisplayItemFromLootTable`.
fn cycle_display_item_from_loot_table(
    world: &mut dyn BlockWorld,
    vault_state: VaultState,
    config: &VaultConfig,
    shared: &mut VaultSharedData,
    pos: BlockPos,
) {
    if !can_eject_reward(config, vault_state) {
        shared.set_display_item(ItemStack::EMPTY);
        return;
    }
    let id = config.display_loot_table().to_owned();
    let Some(table) = loot_table(&id) else {
        shared.set_display_item(ItemStack::EMPTY);
        return;
    };
    let mut random = world.context().random.clone();
    let items = {
        let context = LootContext {
            world: world.as_dyn(),
            pos,
            state: 0,
            block_entity: None,
            tool: None,
            entity_present: false,
            luck: 0.0,
            maps: world.exploration_maps(),
        };
        eval::generate(table, &context, &mut random)
    };
    world.context().random = random;
    if items.is_empty() {
        shared.set_display_item(ItemStack::EMPTY);
        return;
    }
    let index = world
        .context()
        .random
        .next_int_bounded(i32::try_from(items.len()).unwrap_or(i32::MAX));
    let item = usize::try_from(index)
        .ok()
        .and_then(|index| items.get(index).cloned())
        .unwrap_or(ItemStack::EMPTY);
    shared.set_display_item(item);
}

/// `canEjectReward`: a key item and any state but inactive.
fn can_eject_reward(config: &VaultConfig, vault_state: VaultState) -> bool {
    !config.key_item.is_empty() && vault_state != VaultState::Inactive
}

/// `isValidToInsert`: the same item and components, with enough count.
pub fn is_valid_to_insert(config: &VaultConfig, stack: &ItemStack) -> bool {
    stack.is_same_item_same_components(&config.key_item) && stack.count() >= config.key_item.count()
}

/// The result of a key insertion.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Insert {
    /// The vault took the key (the reward is saved to eject).
    Accepted,
    /// The key is not the right one.
    WrongKey,
    /// The player was rewarded already.
    Rewarded,
    /// The vault is not active or has no key item.
    NotOpen,
}

/// `VaultBlockEntity.Server.tryInsertKey`: see the module documentation. `creative` keeps the
/// key (vanilla's `ItemStack.consume` checks `hasInfiniteMaterials`).
pub fn try_insert_key(
    world: &mut dyn BlockWorld,
    pos: BlockPos,
    player: i32,
    uuid: u128,
    luck: f32,
    creative: bool,
    stack: &mut ItemStack,
) -> Insert {
    let block_state = world.state(pos);
    let vault_state = VaultState::of(block_state);
    let Some(nbt) = world.block_entity(pos).map(|entity| entity.nbt.clone()) else {
        return Insert::NotOpen;
    };
    let config = VaultConfig::decode(&nbt);
    if !can_eject_reward(&config, vault_state) {
        return Insert::NotOpen;
    }
    let mut shared = VaultSharedData::decode(&nbt);
    let mut server = VaultServerData::decode(&nbt);
    if !is_valid_to_insert(&config, stack) {
        play_insert_fail_sound(world, pos, "minecraft:block.vault.insert_item_fail");
        return Insert::WrongKey;
    }
    if server.has_rewarded_player(uuid) {
        play_insert_fail_sound(world, pos, "minecraft:block.vault.reject_rewarded_player");
        return Insert::Rewarded;
    }
    let items = resolve_items_to_eject(world, &config, pos, stack, luck);
    if items.is_empty() {
        return Insert::NotOpen;
    }
    world
        .context()
        .award
        .award(player, crate::stat::StatKind::Used, stack.item().name(), 1);
    if !creative {
        stack.shrink(config.key_item.count());
    }
    server.set_items_to_eject(items);
    shared.set_display_item(server.next_item_to_eject());
    server.pause_state_updating_until(world.game_time() + 14);
    set_vault_state(
        world,
        pos,
        block_state,
        VaultState::Unlocking,
        &config,
        &mut shared,
        state::get_bool(block_state, "ominous"),
    );
    server.add_rewarded_player(uuid);
    shared.update_connected_players_within_range(
        world.as_dyn(),
        pos,
        &server,
        &config,
        config.deactivation_range,
    );
    if let Some(entity) = world.block_entity_mut(pos) {
        shared.encode(&mut entity.nbt);
        server.encode(&mut entity.nbt);
    }
    if shared.dirty {
        world.block_changed(pos);
        let mut runtime = world.context().vaults.remove(&pos).unwrap_or_default();
        runtime.pending_shared_update = true;
        world.context().vaults.insert(pos, runtime);
    }
    Insert::Accepted
}

/// `resolveItemsToEject`: the loot table rolled with the vault parameters and its sequence.
fn resolve_items_to_eject(
    world: &mut dyn BlockWorld,
    config: &VaultConfig,
    pos: BlockPos,
    tool: &ItemStack,
    luck: f32,
) -> Vec<ItemStack> {
    let Some(table) = loot_table(&config.loot_table) else {
        return Vec::new();
    };
    let sequence = table
        .random_sequence
        .clone()
        .unwrap_or_else(|| config.loot_table.clone());
    let mut sequences =
        std::mem::replace(&mut world.context().loot_sequences, RandomSequences::new(0));
    let mut random = sequences.get(&sequence).clone();
    let items = {
        let context = LootContext {
            world: world.as_dyn(),
            pos,
            state: 0,
            block_entity: None,
            tool: Some(tool),
            entity_present: true,
            luck,
            maps: None,
        };
        eval::generate(table, &context, &mut random)
    };
    *sequences.get(&sequence) = random;
    world.context().loot_sequences = sequences;
    items
}

/// `playInsertFailSound`: at most every 15 ticks.
fn play_insert_fail_sound(world: &mut dyn BlockWorld, pos: BlockPos, sound: &str) {
    let now = world.game_time();
    let last = world
        .context_ref()
        .vaults
        .get(&pos)
        .map_or(0, |runtime| runtime.last_insert_fail_timestamp);
    if now < last + 15 {
        return;
    }
    let mut runtime = world.context().vaults.remove(&pos).unwrap_or_default();
    runtime.last_insert_fail_timestamp = now;
    world.context().vaults.insert(pos, runtime);
    play_sound(world, pos, sound);
}

/// `ejectResultItem`: the item dispensed upwards from 1.2 above the bottom centre, level event
/// 3017 and the eject sound whose pitch follows the progress.
fn eject_result_item(world: &mut dyn BlockWorld, pos: BlockPos, item: ItemStack, progress: f32) {
    if item.is_empty() {
        return;
    }
    let at = [
        f64::from(pos.x) + 0.5,
        f64::from(pos.y) + 1.2,
        f64::from(pos.z) + 0.5,
    ];
    crate::redstone::dispenser::spawn_item(world, item, 2, Direction::Up, at);
    level_event(world, EVENT_EJECTED, pos, 0);
    crate::redstone::interact::play_sound(
        world,
        pos,
        "minecraft:block.vault.eject_item",
        crate::world::events::SoundSource::Blocks,
        1.0,
        0.8 + 0.4 * progress,
        None,
    );
}

/// `levelEvent(event, pos, data)`.
pub fn level_event(world: &mut dyn BlockWorld, event: i32, pos: BlockPos, data: i32) {
    super::spawner::level_event(world, event, pos, data);
}

/// `level.playSound(null, pos, sound, BLOCKS)`.
pub fn play_sound(world: &mut dyn BlockWorld, pos: BlockPos, sound: &str) {
    crate::redstone::interact::play_sound(
        world,
        pos,
        sound,
        crate::world::events::SoundSource::Blocks,
        1.0,
        1.0,
        None,
    );
}

/// Squared distance between two block positions, as the `Vec3i` one (doubles).
fn block_distance_squared(a: BlockPos, b: BlockPos) -> f64 {
    let (dx, dy, dz) = (
        f64::from(a.x - b.x),
        f64::from(a.y - b.y),
        f64::from(a.z - b.z),
    );
    dx * dx + dy * dy + dz * dz
}

/// A UUID as the four-word int array.
pub fn uuid_tag(uuid: u128) -> Tag {
    super::conduit::uuid_tag(uuid)
}

/// Reads a list of UUID int arrays.
fn uuids(nbt: &Compound, key: &str) -> Vec<u128> {
    let Some(list) = nbt.list(key) else {
        return Vec::new();
    };
    list.iter()
        .filter_map(|tag| match tag {
            Tag::IntArray(words) => super::conduit::uuid_of(words),
            _ => None,
        })
        .collect()
}

/// The loot table `id`, from the trial chamber reward tables Plank ships.
pub fn loot_table(id: &str) -> Option<&'static LootTable> {
    crate::loot::trial_chamber::table(id)
}

#[cfg(test)]
mod tests;
