//! The workstation menus in the game loop (v1 menus): anvil, enchanting table, grindstone,
//! stonecutter, smithing table, loom, cartography table and beacon.
//!
//! Using one of these blocks opens its domain menu (`plank_game::menu::*`) over local slots,
//! like the crafting table: no storage is lent, the inputs live in the menu and go back to the
//! inventory when it closes. This module keeps what the menus cannot know:
//!
//! * the [`Station`] a player has open: the block it opened, which kind it is, and the
//!   [`WorkContext`] the menu shares with the application;
//! * `stillValid`: the block is still of the kind and within `block_interaction_range + 4`
//!   ([`still_valid`], part of the validity every menu operation gets; [`tick`] closes menus
//!   that stopped being valid);
//! * the player facts the menus read (experience level, creative mode, the enchantment seed)
//!   refreshed before every menu operation ([`refresh`]), and the effects they ask for after
//!   it ([`drain`]): charging levels, sounds, level events, the anvil's damage roll,
//!   experience orbs;
//! * the serverbound packets only these menus use: `rename_item` ([`rename`]),
//!   `container_button_click` ([`button_click`]) and `set_beacon` ([`set_beacon`]).

use plank_game::entity::falling_block::damaged_anvil;
use plank_game::menu::workstation::{Pitch, WorkContext, WorkEffect};
use plank_game::menu::{Menu, MenuOutput};
use plank_game::world::BlockWorld;
use plank_game::world::events::{SoundSource, WorldEvent};
use plank_game::world::flags::UpdateFlags;
use plank_ports::ConnectionId;
use plank_protocol::packets::play::OpenScreen;
use plank_protocol::types::VarInt;
use plank_types::{BlockPos, GameMode, TextComponent};

use super::ServerState;
use super::containers::{close_previous_menu, open_container_id, with_menus};
use super::inventory::{deliver_now, player_state, send_packets};
use super::recipes::within_reach;

/// The workstation kinds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StationKind {
    /// An anvil, chipped or damaged.
    Anvil,
    /// An enchanting table.
    EnchantingTable,
    /// A grindstone.
    Grindstone,
    /// A stonecutter.
    Stonecutter,
    /// A smithing table.
    SmithingTable,
    /// A loom.
    Loom,
    /// A cartography table.
    CartographyTable,
    /// A beacon.
    Beacon,
}

impl StationKind {
    /// The station a block state is, if any.
    pub(crate) fn of_block(state: u16) -> Option<Self> {
        match plank_data::blocks::block_of_state(state)?.name {
            "minecraft:anvil" | "minecraft:chipped_anvil" | "minecraft:damaged_anvil" => {
                Some(Self::Anvil)
            }
            "minecraft:enchanting_table" => Some(Self::EnchantingTable),
            "minecraft:grindstone" => Some(Self::Grindstone),
            "minecraft:stonecutter" => Some(Self::Stonecutter),
            "minecraft:smithing_table" => Some(Self::SmithingTable),
            "minecraft:loom" => Some(Self::Loom),
            "minecraft:cartography_table" => Some(Self::CartographyTable),
            "minecraft:beacon" => Some(Self::Beacon),
            _ => None,
        }
    }

    /// The menu's title (the block's display name in vanilla's `SimpleMenuProvider`).
    fn title(self) -> TextComponent {
        let key = match self {
            Self::Anvil => "container.repair",
            Self::EnchantingTable => "container.enchant",
            Self::Grindstone => "container.grindstone_title",
            Self::Stonecutter => "container.stonecutter",
            Self::SmithingTable => "container.upgrade",
            Self::Loom => "container.loom",
            Self::CartographyTable => "container.cartography_table",
            Self::Beacon => "container.beacon",
        };
        TextComponent::translatable(key, Vec::new())
    }

    /// The menu with window id `id` for a player with enchantment seed `seed`.
    fn menu(self, id: i32, ctx: WorkContext, seed: i32) -> Menu {
        match self {
            Self::Anvil => plank_game::menu::anvil::new_menu(id, ctx),
            Self::EnchantingTable => plank_game::menu::enchanting::new_menu(id, ctx, seed),
            Self::Grindstone => plank_game::menu::grindstone::new_menu(id, ctx),
            Self::Stonecutter => plank_game::menu::stonecutter::new_menu(id, ctx),
            Self::SmithingTable => plank_game::menu::smithing::new_menu(id, ctx),
            Self::Loom => plank_game::menu::loom::new_menu(id, ctx),
            Self::CartographyTable => plank_game::menu::cartography::new_menu(id, ctx),
            Self::Beacon => plank_game::menu::beacon::new_menu(id, ctx),
        }
    }
}

/// The workstation a player has open.
#[derive(Debug, Clone)]
pub(crate) struct Station {
    /// The menu's window id.
    pub container_id: i32,
    /// The block.
    pub pos: BlockPos,
    /// What it is.
    pub kind: StationKind,
    /// The link between the menu and the application.
    pub ctx: WorkContext,
}

/// Whether `menu` is one of the workstations' menus.
fn is_station_menu(menu: &Menu) -> bool {
    let Some(menu_type) = menu.logic.menu_type() else {
        return false;
    };
    [
        "minecraft:anvil",
        "minecraft:enchantment",
        "minecraft:grindstone",
        "minecraft:stonecutter",
        "minecraft:smithing",
        "minecraft:loom",
        "minecraft:cartography_table",
        "minecraft:beacon",
    ]
    .into_iter()
    .any(|name| plank_game::menu::chest::menu_type_id(name) == Some(menu_type))
}

/// The station `connection` has open, when its open menu is that station's.
fn open_station(state: &ServerState, connection: ConnectionId) -> Option<Station> {
    let station = state.containers.stations.get(&connection)?;
    let player = state.players.get(&connection)?;
    (open_container_id(player) == Some(station.container_id)).then(|| station.clone())
}

/// The beacon's `ContainerData`: pyramid level and the two powers of the block entity.
fn refresh_beacon(state: &mut ServerState, pos: BlockPos, ctx: &WorkContext) {
    use plank_game::block_entity::beacon::{levels, primary_power, secondary_power};
    use plank_game::menu::beacon::encode_effect;
    let world = state.level_blocks();
    ctx.lock().beacon = [
        levels(&world, pos),
        encode_effect(primary_power(&world, pos)),
        encode_effect(secondary_power(&world, pos)),
    ];
}

/// Opens the station of `kind` at `pos` for the player (`openMenu`): the previous menu closes
/// without `container_close` (Paper, S4), then `open_screen` and the menu's full content.
pub(crate) fn open(
    state: &mut ServerState,
    connection: ConnectionId,
    pos: BlockPos,
    kind: StationKind,
) {
    // An enchanting table shows its custom name (`Nameable.getDisplayName`).
    let custom_name = if matches!(kind, StationKind::EnchantingTable | StationKind::Beacon) {
        let world = state.level_blocks();
        world
            .block_entity(pos)
            .and_then(|entity| plank_game::container::block_entity::custom_name(&entity.nbt))
    } else {
        None
    };
    let Some(player) = state.players.get_mut(&connection) else {
        return;
    };
    let random_seed = player.inventory_mut().random().next_long();
    let ctx = WorkContext::new(
        player.living().experience.level,
        player.game_mode() == GameMode::Creative,
        player.living().experience.seed,
        random_seed,
    );
    // The menu's result takes award the `crafted` statistic into the player's book.
    ctx.set_book(player.recipes().ctx.clone());
    let id = player.inventory_mut().menus.next_container_id();
    let mut out = MenuOutput::default();
    close_previous_menu(state, connection, &mut out);
    let Some(player) = state.players.get_mut(&connection) else {
        return;
    };
    let ps = player_state(player);
    let seed = player.living().experience.seed;
    if kind == StationKind::Beacon {
        refresh_beacon(state, pos, &ctx);
    }
    let Some(player) = state.players.get_mut(&connection) else {
        return;
    };
    let menu = kind.menu(id, ctx.clone(), seed);
    let menu_type = menu.logic.menu_type().unwrap_or_default();
    {
        let inv = player.inventory_mut();
        inv.menus
            .set_open(menu, &mut inv.items, None, &ps, &mut out);
    }
    send_packets(player, std::mem::take(&mut out.packets));
    player.send(&OpenScreen {
        container_id: VarInt(id),
        menu_type: VarInt(menu_type),
        title: custom_name.unwrap_or_else(|| kind.title()),
    });
    {
        let inv = player.inventory_mut();
        inv.menus.send_all_data(&mut inv.items, None, &mut out);
    }
    state.containers.stations.insert(
        connection,
        Station {
            container_id: id,
            pos,
            kind,
            ctx,
        },
    );
    deliver_now(state, connection, out);
    award_interact_stat(state, connection, pos, kind);
}

/// The `interact_with_*` statistic each workstation's `useWithoutItem` awards after
/// `openMenu` (the enchanting table has none); a spectator's menu provider opens the menu
/// without one, and the beacon only counts when its block entity is there
/// (`instanceof BeaconBlockEntity`).
fn award_interact_stat(
    state: &mut ServerState,
    connection: ConnectionId,
    pos: BlockPos,
    kind: StationKind,
) {
    use plank_game::award::stat;

    if state
        .players
        .get(&connection)
        .is_some_and(super::player::Player::is_spectator)
    {
        return;
    }
    let stat = match kind {
        StationKind::Anvil => stat::INTERACT_WITH_ANVIL,
        StationKind::Grindstone => stat::INTERACT_WITH_GRINDSTONE,
        StationKind::Stonecutter => stat::INTERACT_WITH_STONECUTTER,
        StationKind::SmithingTable => stat::INTERACT_WITH_SMITHING_TABLE,
        StationKind::Loom => stat::INTERACT_WITH_LOOM,
        StationKind::CartographyTable => stat::INTERACT_WITH_CARTOGRAPHY_TABLE,
        StationKind::Beacon => {
            if state.level_blocks().block_entity(pos).is_none() {
                return;
            }
            stat::INTERACT_WITH_BEACON
        }
        StationKind::EnchantingTable => return,
    };
    state.award_stat(connection, plank_game::stat::StatKey::custom(stat), 1);
}

/// Refreshes the player facts the open station's menu reads (before every menu operation).
pub(crate) fn refresh(state: &mut ServerState, connection: ConnectionId) {
    let Some(station) = open_station(state, connection) else {
        return;
    };
    if let Some(player) = state.players.get(&connection) {
        let experience = &player.living().experience;
        station
            .ctx
            .refresh(experience.level, player.game_mode() == GameMode::Creative);
    }
    station.ctx.lock().game_time = state.game_time();
    if station.kind == StationKind::Beacon {
        refresh_beacon(state, station.pos, &station.ctx);
    }
    if station.kind == StationKind::CartographyTable {
        let maps = state
            .maps
            .ids()
            .filter_map(|id| {
                state
                    .maps
                    .get(id)
                    .map(|entry| (id, (entry.data.scale, entry.data.locked)))
            })
            .collect();
        station.ctx.lock().maps = maps;
    }
    if station.kind == StationKind::EnchantingTable {
        let pos = station.pos;
        let bookshelves = plank_game::menu::enchanting::count_bookshelves(&|dx, dy, dz| {
            state.block_state_or_void(BlockPos::new(pos.x + dx, pos.y + dy, pos.z + dz))
        });
        station.ctx.lock().bookshelves = bookshelves;
    }
}

/// `stillValid` of the open station's menu: the block is still of the kind and the player is
/// within `block_interaction_range + 4` of it. Without a station, true for every menu but a
/// workstation's: that one works only with its block.
pub(crate) fn still_valid(state: &ServerState, connection: ConnectionId) -> bool {
    let Some(station) = open_station(state, connection) else {
        return !state
            .players
            .get(&connection)
            .and_then(|player| player.inventory().menus.open_menu())
            .is_some_and(is_station_menu);
    };
    let Some(player) = state.players.get(&connection) else {
        return false;
    };
    let block = state.block_state_or_void(station.pos);
    StationKind::of_block(block) == Some(station.kind) && within_reach(player, station.pos)
}

/// Forgets the station of a player whose menu closed.
pub(crate) fn forget(state: &mut ServerState, connection: ConnectionId) {
    let open = state.players.get(&connection).and_then(open_container_id);
    if state
        .containers
        .stations
        .get(&connection)
        .is_some_and(|station| open != Some(station.container_id))
    {
        state.containers.stations.remove(&connection);
    }
}

/// D7 step 6b: closes the menus whose station stopped being valid (`closeContainer`).
pub(crate) fn tick(state: &mut ServerState) {
    // A parked player's menu waits for its own level's tick.
    let mut connections: Vec<ConnectionId> = state
        .containers
        .stations
        .keys()
        .copied()
        .filter(|connection| !state.is_parked(*connection))
        .collect();
    connections.sort_unstable();
    for connection in connections {
        forget(state, connection);
        if !state.containers.stations.contains_key(&connection) || still_valid(state, connection) {
            continue;
        }
        let Some(player) = state.players.get(&connection) else {
            continue;
        };
        let ps = player_state(player);
        let mut out = MenuOutput::default();
        with_menus(state, connection, |menus, items, external, _| {
            menus.close_open(items, external, &ps, &mut out);
        });
        deliver_now(state, connection, out);
        state.containers.stations.remove(&connection);
    }
}

/// Performs what the open station's menu asked for during the last operation.
pub(crate) fn drain(state: &mut ServerState, connection: ConnectionId) {
    let Some(station) = state.containers.stations.get(&connection).cloned() else {
        return;
    };
    for effect in station.ctx.take_effects() {
        perform(state, connection, &station, effect);
    }
}

fn block_center(pos: BlockPos) -> [f64; 3] {
    [
        f64::from(pos.x) + 0.5,
        f64::from(pos.y) + 0.5,
        f64::from(pos.z) + 0.5,
    ]
}

fn level_event(state: &mut ServerState, event: i32, pos: BlockPos) {
    let mark = state.outbox_len();
    state
        .block_changes
        .context
        .events
        .push(WorldEvent::LevelEvent {
            event,
            pos,
            data: 0,
            global: false,
            except: None,
        });
    state.drain_phase_outbox(mark);
}

#[allow(clippy::needless_pass_by_value)]
fn perform(
    state: &mut ServerState,
    connection: ConnectionId,
    station: &Station,
    effect: WorkEffect,
) {
    match effect {
        WorkEffect::ChargeLevels(levels) => {
            if let Some(player) = state.players.get_mut(&connection) {
                player.living_mut().experience.give_levels(-levels);
            }
        }
        WorkEffect::AnvilUsed => anvil_used(state, connection, station.pos),
        WorkEffect::LevelEvent(event) => level_event(state, event, station.pos),
        WorkEffect::Sound {
            name,
            volume,
            pitch,
        } => {
            let Some(sound) = plank_data::registry::static_registry("minecraft:sound_event")
                .and_then(|registry| registry.id_of(name))
            else {
                return;
            };
            let pitch = match pitch {
                Pitch::Fixed(pitch) => pitch,
                Pitch::EnchantRandom => {
                    use plank_game::loot::random::RandomSource;
                    state.interaction.level_random().next_float() * 0.1 + 0.9
                }
            };
            let mark = state.outbox_len();
            state.block_changes.context.events.push(WorldEvent::Sound {
                sound,
                source: SoundSource::Blocks,
                pos: block_center(station.pos),
                volume,
                pitch,
                except: None,
            });
            state.drain_phase_outbox(mark);
        }
        WorkEffect::EnchantPerformed { levels, seed } => {
            if let Some(player) = state.players.get_mut(&connection) {
                player
                    .living_mut()
                    .experience
                    .on_enchantment_performed(levels, seed);
            }
        }
        WorkEffect::ExperienceOrbs(amount) => {
            let pos = block_center(station.pos);
            let mark = state.outbox_len();
            state
                .block_changes
                .context
                .events
                .push(WorldEvent::AwardExperience {
                    pos: plank_types::Vec3::new(pos[0], pos[1], pos[2]),
                    amount,
                });
            state.drain_phase_outbox(mark);
        }
        WorkEffect::BeaconEffects { primary, secondary } => {
            let mut world = state.level_blocks();
            plank_game::block_entity::beacon::set_effects(
                &mut world,
                station.pos,
                primary,
                secondary,
            );
        }
    }
}

/// `AnvilMenu.onTake`'s block part: a survival player has a 12 % chance to damage the anvil
/// (broken: level event 1029, damaged: 1030, one stage worse); every other use plays 1030.
fn anvil_used(state: &mut ServerState, connection: ConnectionId, pos: BlockPos) {
    let block = state.block_state_or_void(pos);
    let Some(player) = state.players.get_mut(&connection) else {
        return;
    };
    let creative = player.game_mode() == GameMode::Creative;
    let is_anvil = StationKind::of_block(block) == Some(StationKind::Anvil);
    let damaged = !creative && is_anvil && player.inventory_mut().random().next_float() < 0.12;
    if !damaged {
        level_event(state, 1030, pos);
        return;
    }
    let mark = state.outbox_len();
    {
        let mut world = state.level_blocks();
        match damaged_anvil(block) {
            None => {
                plank_game::world::remove_block(&mut world, pos, false);
            }
            Some(next) => {
                plank_game::world::set_block(&mut world, pos, next, UpdateFlags::CLIENTS, 512);
            }
        }
    }
    state.drain_phase_outbox(mark);
    let broke = damaged_anvil(block).is_none();
    level_event(state, if broke { 1029 } else { 1030 }, pos);
}

/// `handleRenameItem`: the anvil screen's name field changed.
pub(crate) fn rename(state: &mut ServerState, connection: ConnectionId, name: &str) {
    if open_station(state, connection).is_none() || !still_valid(state, connection) {
        return;
    }
    let mut out = MenuOutput::default();
    with_menus(state, connection, |menus, items, _, _| {
        if menus.rename_item(items, name, &mut out) {
            menus.broadcast_changes(items, None, &mut out);
        }
    });
    deliver_now(state, connection, out);
}

/// `handleContainerButtonClick` for a station's menu. Returns whether the packet was for the
/// open station (the lectern and other button menus are the caller's).
pub(crate) fn button_click(
    state: &mut ServerState,
    connection: ConnectionId,
    container_id: i32,
    button: i32,
) -> bool {
    let Some(station) = open_station(state, connection) else {
        return false;
    };
    if station.container_id != container_id {
        return false;
    }
    let Some(player) = state.players.get(&connection) else {
        return true;
    };
    let ps = player_state(player);
    if player.is_spectator() || ps.immobile || !still_valid(state, connection) {
        return true;
    }
    let mut out = MenuOutput::default();
    with_menus(state, connection, |menus, items, _, _| {
        if menus.click_menu_button(items, &ps, button, &mut out) {
            menus.broadcast_changes(items, None, &mut out);
        }
    });
    deliver_now(state, connection, out);
    true
}

/// `handleSetBeaconPacket`; see [`StationKind`].
pub(crate) fn set_beacon(
    state: &mut ServerState,
    connection: ConnectionId,
    primary: Option<i32>,
    secondary: Option<i32>,
) {
    // A menu that is not a valid beacon's ignores the packet (`stillValid` is checked).
    let Some(station) = open_station(state, connection) else {
        return;
    };
    if station.kind != StationKind::Beacon || !still_valid(state, connection) {
        return;
    }
    let mut out = MenuOutput::default();
    with_menus(state, connection, |menus, items, _, _| {
        if menus.set_beacon_effects(items, primary, secondary) == Some(true) {
            menus.broadcast_changes(items, None, &mut out);
        }
    });
    deliver_now(state, connection, out);
}
