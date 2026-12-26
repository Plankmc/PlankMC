//! Recipes in the game loop (M7 D28–D31): the recipe packets of the join, the recipe book
//! per player, the narrow unlock evaluator, crafting tables, recipe-book placement with
//! Paper's limits, and the awards `/recipe` uses.
//!
//! * **Join** (spike S7): `update_recipes` (pre-encoded once, shared by every player) right
//!   after `set_held_slot`; `recipe_book_settings` and `recipe_book_add` (`replace`) after the
//!   permission level. Window 0's logic becomes a crafting grid sharing the player's
//!   [`CraftingContext`] (recipe book and `limited_crafting`).
//! * **Unlocks** ([`tick`], one call in step 6b after the menus' broadcast): crafts' awards,
//!   then `inventory_changed` for every inventory slot that changed since the last tick (all
//!   occupied slots on the first tick, as vanilla's listener does when it is attached), then
//!   `enter_block` (water, for boats) and the first-tick `tick` criterion (the crafting table,
//!   highlighted without a toast). Each award sends one `recipe_book_add` (`replace=false`).
//!   Vanilla runs the inventory trigger during the broadcast itself, before the slot updates:
//!   the click handler, `/give` and the tick's menu broadcast call [`inventory_changed`]
//!   before they send a broadcast's packets, and the tick catches whatever is left.
//! * **Crafting tables**: [`open_crafting_table`] opens one (the use dispatch calls it); the
//!   tick closes it when the block is gone or out of reach (`stillValid`), and
//!   [`crafting_table_still_valid`] is part of the validity every menu operation gets
//!   (`containers::with_menus`), so a click in a table that is gone is refused. Crafting
//!   awards are sent right after the click that crafted ([`flush_crafted`]), like vanilla's
//!   `ResultSlot.onTake`, before the click's slot updates.
//! * **`place_recipe`**: Paper's packet limiter drops the 20th and later packets within 4 s;
//!   the recipe-spam throttler (+1 per packet, −1 per tick) kicks with `disconnect.spam` at
//!   20; then vanilla's checks and the placement ([`plank_game::recipe::place`]): into the
//!   crafting grid of window 0 or a crafting table, or (M9b D26) into the input of an open
//!   furnace, smoker or blast furnace, whose slots are lent with the menu's `stillValid`
//!   (`containers::with_menus`).

use std::collections::HashMap;
use std::time::{Duration, Instant};

use bytes::Bytes;
use plank_game::menu::chest::menu_type_id;
use plank_game::menu::crafting::{
    CraftingContext, crafting_menu_type, crafting_table_menu, handle_placement, player_logic,
};
use plank_game::menu::furnace as furnace_menu;
use plank_game::menu::{Menu, MenuOutput};
use plank_game::recipe::book::{RecipeBook, TypeSettings};
use plank_game::recipe::place::PostPlace;
use plank_game::recipe::{
    self, DisplayEntry, Ingredient, RecipeDisplay as GameDisplay, RecipeIdx,
    SlotDisplay as GameSlot, manager,
};
use plank_items::ItemStack;
use plank_items::wire::{Wire, Writer};
use plank_nbt::Compound;
use plank_ports::{ConnectionId, PacketLimiter};
use plank_protocol::encode_packet;
use plank_protocol::packets::play::recipe::recipe_book_flags;
use plank_protocol::packets::play::{
    self, OpenScreen, OptionalVarInt, PlaceGhostRecipe, PlaceRecipe, PropertySet, RecipeBookAdd,
    RecipeBookAddEntry, RecipeBookRemove, RecipeBookSettings, RecipeBookTypeSettings,
    RecipeDisplay, RecipeDisplayEntry, SlotDisplay, StonecutterEntry, TrimPatternRef,
    UpdateRecipes,
};
use plank_protocol::types::{EncodedStackTemplate, HolderSet, VarInt};
use plank_types::log_text;
use plank_types::{BlockPos, GameMode, Identifier, TextComponent};
use tracing::{debug, error, warn};

use super::ServerState;
use super::inventory::{InventoryState, deliver_now, player_state};
use super::player::Player;

/// Paper's `place_recipe` limiter override: a 4 s sliding window at 5.0 packets per
/// second, so the 20th packet inside the window is dropped.
const PLACE_RECIPE_INTERVAL: Duration = Duration::from_secs(4);
const PLACE_RECIPE_MAX_RATE: f64 = 5.0;
/// Paper's `spam-limiter.recipe-spam-limit` (increment 1).
const RECIPE_SPAM_LIMIT: i32 = 20;
/// Standing eye height.
const EYE_HEIGHT: f64 = 1.62_f32 as f64;
/// `block_interaction_range` and the creative bonus.
const BLOCK_INTERACTION_RANGE: f64 = 4.5;
const CREATIVE_RANGE_BONUS: f64 = 0.5;
/// `stillValid`'s extra reach.
const STILL_VALID_BUFFER: f64 = 4.0;
/// Inventory slots watched by `inventory_changed` (items, armor, off-hand).
pub(crate) const WATCHED_SLOTS: usize = 41;
/// A player's recipe state.
#[derive(Debug)]
pub(crate) struct PlayerRecipes {
    /// The recipe book and `limited_crafting`, shared with the player's crafting grids.
    pub ctx: CraftingContext,
    /// The inventory as `inventory_changed` last saw it.
    seen: Vec<ItemStack>,
    /// Paper's `place_recipe` packet limiter (sliding window, drops over the rate).
    place_limiter: PacketLimiter,
    /// Paper's recipe-spam throttler count.
    spam: i32,
    /// The crafting table the open menu belongs to.
    table: Option<(i32, BlockPos)>,
}

impl PlayerRecipes {
    /// The state of a joining player from the stored `recipeBook` compound (unknown recipe
    /// ids are dropped and logged like vanilla).
    pub fn load(stored: Option<&Compound>, name: &str) -> Self {
        let (book, dropped) = RecipeBook::load(manager(), stored);
        for id in dropped {
            error!(
                "Tried to load unrecognized recipe: {id} removed now. ({})",
                log_text(name)
            );
        }
        Self {
            ctx: CraftingContext::new(book),
            seen: vec![ItemStack::EMPTY; WATCHED_SLOTS],
            place_limiter: PacketLimiter::new(PLACE_RECIPE_INTERVAL, PLACE_RECIPE_MAX_RATE),
            spam: 0,
            table: None,
        }
    }

    /// The `recipeBook` compound for the save.
    pub fn save(&self) -> Compound {
        self.ctx.lock().book.save(manager())
    }

    /// Window 0 crafts with this player's book.
    pub fn attach(&self, inventory: &mut InventoryState) {
        inventory.menus.inventory.logic = player_logic(self.ctx.clone());
    }
}

// =============================================================================================
// Wire forms
// =============================================================================================

fn holder_set(ingredient: &Ingredient) -> HolderSet {
    match ingredient {
        Ingredient::Tag(tag) => match Identifier::parse(tag.name) {
            Ok(id) => HolderSet::Named(id),
            Err(_) => HolderSet::Direct(Vec::new()),
        },
        Ingredient::Items(items) => {
            HolderSet::Direct(items.iter().map(|i| i32::from(i.raw())).collect())
        }
    }
}

fn template(template: &plank_items::ItemStackTemplate) -> EncodedStackTemplate {
    let mut out = Vec::new();
    match template.write(&mut Writer::new(&mut out)) {
        Ok(()) => EncodedStackTemplate::from_wire(out),
        Err(e) => {
            warn!("Failed to encode a recipe result {template:?}: {e}");
            EncodedStackTemplate::bare(i32::from(template.item.raw()), template.count)
        }
    }
}

fn slot_display(slot: &GameSlot) -> SlotDisplay {
    let boxed = |s: &GameSlot| Box::new(slot_display(s));
    match slot {
        GameSlot::Empty => SlotDisplay::Empty,
        GameSlot::AnyFuel => SlotDisplay::AnyFuel,
        GameSlot::WithAnyPotion(inner) => SlotDisplay::WithAnyPotion(boxed(inner)),
        GameSlot::OnlyWithComponent(inner, ty) => SlotDisplay::OnlyWithComponent {
            source: boxed(inner),
            component: i32::from(ty.raw()),
        },
        GameSlot::Item(item) => SlotDisplay::Item(i32::from(item.raw())),
        GameSlot::ItemStack(t) => SlotDisplay::ItemStack(template(t)),
        GameSlot::Tag(ingredient) => SlotDisplay::Tag(holder_set(ingredient)),
        GameSlot::Dyed { dye, target } => SlotDisplay::Dyed {
            dye: boxed(dye),
            target: boxed(target),
        },
        GameSlot::SmithingTrim {
            base,
            material,
            pattern,
        } => SlotDisplay::SmithingTrim {
            base: boxed(base),
            material: boxed(material),
            pattern: TrimPatternRef::Registry(
                plank_data::registry::synced_registry("minecraft:trim_pattern")
                    .and_then(|r| r.id_of(pattern))
                    .and_then(|id| i32::try_from(id).ok())
                    .unwrap_or_default(),
            ),
        },
        GameSlot::Composite(list) => {
            SlotDisplay::Composite(list.iter().map(slot_display).collect())
        }
    }
}

fn recipe_display(display: &GameDisplay) -> RecipeDisplay {
    match display {
        GameDisplay::Shapeless {
            ingredients,
            result,
            station,
        } => RecipeDisplay::CraftingShapeless {
            ingredients: ingredients.iter().map(slot_display).collect(),
            result: slot_display(result),
            station: slot_display(station),
        },
        GameDisplay::Shaped {
            width,
            height,
            ingredients,
            result,
            station,
        } => RecipeDisplay::CraftingShaped {
            width: *width,
            height: *height,
            ingredients: ingredients.iter().map(slot_display).collect(),
            result: slot_display(result),
            station: slot_display(station),
        },
        GameDisplay::Furnace {
            ingredient,
            fuel,
            result,
            station,
            duration,
            experience,
        } => RecipeDisplay::Furnace {
            ingredient: slot_display(ingredient),
            fuel: slot_display(fuel),
            result: slot_display(result),
            station: slot_display(station),
            duration: *duration,
            experience: *experience,
        },
        GameDisplay::Stonecutter {
            input,
            result,
            station,
        } => RecipeDisplay::Stonecutter {
            input: slot_display(input),
            result: slot_display(result),
            station: slot_display(station),
        },
        GameDisplay::Smithing {
            template,
            base,
            addition,
            result,
            station,
        } => RecipeDisplay::Smithing {
            template: slot_display(template),
            base: slot_display(base),
            addition: slot_display(addition),
            result: slot_display(result),
            station: slot_display(station),
        },
    }
}

fn display_entry(entry: &DisplayEntry) -> RecipeDisplayEntry {
    let category = plank_data::registry::static_registry("minecraft:recipe_book_category")
        .and_then(|r| r.id_of(entry.category.name()))
        .and_then(|id| i32::try_from(id).ok())
        .unwrap_or_else(|| entry.category.id());
    RecipeDisplayEntry {
        id: VarInt(i32::try_from(entry.id).unwrap_or(i32::MAX)),
        display: recipe_display(&entry.display),
        group: OptionalVarInt(entry.group.and_then(|g| i32::try_from(g).ok())),
        category: VarInt(category),
        crafting_requirements: entry
            .requirements
            .as_ref()
            .map(|list| list.iter().map(holder_set).collect()),
    }
}

/// Every display in its wire form, by display id.
fn wire_entries() -> &'static [RecipeDisplayEntry] {
    // One slot per served version: a process may host both versions (tests), and the entry
    // list is built from version-selected recipe data.
    static ENTRIES: plank_data::game_data::PerVersion<Vec<RecipeDisplayEntry>> =
        plank_data::game_data::PerVersion::new();
    ENTRIES
        .get_or_init(|| manager().displays().iter().map(display_entry).collect())
        .as_slice()
}

/// The wire form of display `id`.
fn wire_entry(id: u32) -> Option<&'static RecipeDisplayEntry> {
    wire_entries().get(id as usize)
}

/// The `update_recipes` packet, encoded once per served version.
pub(crate) fn update_recipes_packet() -> &'static Bytes {
    // One slot per served version: the packet is built from version-selected recipe data,
    // and a single cache would send the first version's packet to the other one.
    static PACKET: plank_data::game_data::PerVersion<Bytes> =
        plank_data::game_data::PerVersion::new();
    PACKET.get_or_init(|| {
        let m = manager();
        let packet = UpdateRecipes {
            property_sets: m
                .property_sets()
                .iter()
                .filter_map(|set| {
                    Some(PropertySet {
                        key: Identifier::parse(set.key).ok()?,
                        items: set
                            .items
                            .iter()
                            .map(|i| VarInt(i32::from(i.raw())))
                            .collect(),
                    })
                })
                .collect(),
            stonecutter: m
                .stonecutter()
                .iter()
                .map(|e| StonecutterEntry {
                    input: holder_set(&e.input),
                    display: slot_display(&e.result),
                })
                .collect(),
        };
        match encode_packet(&packet) {
            Ok(bytes) => Bytes::from(bytes),
            Err(e) => {
                error!("Failed to encode update_recipes: {e}");
                Bytes::new()
            }
        }
    })
}

fn settings_packet(book: &RecipeBook) -> RecipeBookSettings {
    let s = book.settings();
    let wire = |t: TypeSettings| RecipeBookTypeSettings {
        open: t.open,
        filtering: t.filtering,
    };
    RecipeBookSettings {
        crafting: wire(s[0]),
        furnace: wire(s[1]),
        blast_furnace: wire(s[2]),
        smoker: wire(s[3]),
    }
}

/// `recipe_book_add` entries for the displays of `recipes`, with `flags(recipe)`.
fn add_entries(recipes: &[RecipeIdx], flags: impl Fn(RecipeIdx) -> u8) -> Vec<RecipeBookAddEntry> {
    let m = manager();
    recipes
        .iter()
        .flat_map(|&r| {
            let flags = flags(r);
            m.displays_of(r).iter().filter_map(move |d| {
                wire_entry(d.id).map(|contents| RecipeBookAddEntry {
                    contents: contents.clone(),
                    flags,
                })
            })
        })
        .collect()
}

// =============================================================================================
// Join, awards and removal
// =============================================================================================

/// The join packets after the held slot: `update_recipes`.
pub(crate) fn send_update_recipes(player: &mut Player) {
    let packet = update_recipes_packet().clone();
    player.send_bytes(&packet);
}

/// `sendInitialRecipeBook`: the settings, then every known recipe's displays with
/// `replace = true` (notification off, highlight when not seen yet).
pub(crate) fn send_initial_book(player: &mut Player) {
    let (settings, entries) = {
        let shared = player.recipes().ctx.lock();
        let book = &shared.book;
        let known: Vec<RecipeIdx> = book.known().collect();
        let entries = add_entries(&known, |r| {
            if book.is_highlighted(r) {
                recipe_book_flags::HIGHLIGHT
            } else {
                0
            }
        });
        (settings_packet(book), entries)
    };
    player.send(&settings);
    player.send(&RecipeBookAdd {
        entries,
        replace: true,
    });
}

/// `ServerPlayer.awardRecipes`: the unknown, non-special recipes become known and
/// highlighted, and one `recipe_book_add` lists their displays (notification when the recipe
/// shows one). Returns the number of display entries sent.
pub(crate) fn award(player: &mut Player, recipes: &[RecipeIdx], announce: bool) -> usize {
    let m = manager();
    let added = player.recipes().ctx.lock().book.add(m, recipes);
    let count = send_added(player, &added);
    for &recipe in &added {
        if let Some(recipe) = m.get(recipe).map(|r| r.id.clone()) {
            super::advancements::trigger(
                player,
                None,
                announce,
                super::advancements::TriggerEvent::RecipeUnlocked(recipe),
            );
        }
    }
    count
}

fn send_added(player: &mut Player, added: &[RecipeIdx]) -> usize {
    let m = manager();
    let entries = add_entries(added, |r| {
        let notify = m.get(r).is_some_and(|r| r.show_notification);
        recipe_book_flags::HIGHLIGHT
            | if notify {
                recipe_book_flags::NOTIFICATION
            } else {
                0
            }
    });
    let count = entries.len();
    if count > 0 {
        player.send(&RecipeBookAdd {
            entries,
            replace: false,
        });
    }
    count
}

/// `ServerPlayer.resetRecipes`: the known recipes are forgotten and one `recipe_book_remove`
/// lists their display ids. Returns the number of display ids sent.
pub(crate) fn take(player: &mut Player, recipes: &[RecipeIdx]) -> usize {
    let m = manager();
    let removed = player.recipes().ctx.lock().book.remove(recipes);
    let ids: Vec<VarInt> = removed
        .iter()
        .flat_map(|&r| m.displays_of(r))
        .map(|d| VarInt(i32::try_from(d.id).unwrap_or(i32::MAX)))
        .collect();
    let count = ids.len();
    if count > 0 {
        player.send(&RecipeBookRemove { recipes: ids });
    }
    count
}

/// Sends the `recipe_book_add` of recipes unlocked by taking a result since the last call
/// (the click handler calls this right after a click; the tick catches whatever is left): one
/// packet for all of them, like vanilla's `awardRecipes` of one take's list (a crafting result
/// awards its recipe, a furnace result every recipe of `RecipesUsed`, M9b D26).
pub(crate) fn flush_crafted(
    player: &mut Player,
    announce: bool,
) -> Vec<(plank_game::stat::StatKey, i32)> {
    let pending = player.recipes().ctx.lock().book.take_pending();
    let crafted = player.recipes().ctx.lock().book.take_pending_results();
    send_added(player, &pending);
    let mut awards = Vec::new();
    for stack in crafted {
        if !stack.is_empty() {
            awards.push((
                plank_game::stat::StatKey::new(
                    plank_game::stat::StatKind::Crafted,
                    stack.item().name(),
                ),
                stack.count(),
            ));
        }
    }
    let m = manager();
    // `triggerRecipeCrafted` fires for every take (special recipes included), before
    // the unlocks `awardRecipes` reports.
    let crafted = player.recipes().ctx.lock().book.take_pending_crafted();
    for (recipe, ingredients) in crafted {
        if let Some(id) = m.get(recipe).map(|r| r.id.clone()) {
            super::advancements::trigger(
                player,
                None,
                announce,
                super::advancements::TriggerEvent::RecipeCrafted {
                    recipe: id,
                    ingredients,
                },
            );
        }
    }
    for recipe in pending {
        if let Some(id) = m.get(recipe).map(|r| r.id.clone()) {
            super::advancements::trigger(
                player,
                None,
                announce,
                super::advancements::TriggerEvent::RecipeUnlocked(id),
            );
        }
    }
    awards
}

// =============================================================================================
// Tick
// =============================================================================================

/// Whether the player is within `stillValid` reach of the block's box.
pub(crate) fn within_reach(player: &Player, pos: BlockPos) -> bool {
    let p = player.pos();
    let eye = [p.x, p.y + EYE_HEIGHT, p.z];
    let creative = player.game_mode() == GameMode::Creative;
    let range = BLOCK_INTERACTION_RANGE
        + if creative { CREATIVE_RANGE_BONUS } else { 0.0 }
        + STILL_VALID_BUFFER;
    let min = [f64::from(pos.x), f64::from(pos.y), f64::from(pos.z)];
    let distance_sqr: f64 = (0..3)
        .map(|i| {
            let d = (min[i] - eye[i]).max(eye[i] - (min[i] + 1.0)).max(0.0);
            d * d
        })
        .sum();
    distance_sqr < range * range
}

/// The open crafting table of a player and its position, when the open menu is one.
fn open_table(player: &Player) -> Option<BlockPos> {
    let (id, pos) = player.recipes().table?;
    let menu = player.inventory().menus.open_menu()?;
    (menu.container_id() == id && menu.logic.menu_type() == crafting_menu_type()).then_some(pos)
}

/// Whether `state` is a crafting table.
pub(crate) fn is_crafting_table(state: u16) -> bool {
    plank_data::blocks::block_of_state(state).is_some_and(|b| b.name == "minecraft:crafting_table")
}

/// `CraftingMenu.stillValid` for the player's open crafting table: the block is loaded, still
/// a crafting table and within reach. `true` when no crafting table is open.
pub(crate) fn crafting_table_still_valid(state: &ServerState, connection: ConnectionId) -> bool {
    let Some((pos, valid_reach)) = state
        .players
        .get(&connection)
        .and_then(|p| open_table(p).map(|pos| (pos, within_reach(p, pos))))
    else {
        return true;
    };
    // `& 15` keeps 0..=15.
    #[allow(clippy::cast_sign_loss)]
    let (x, z) = ((pos.x & 15) as usize, (pos.z & 15) as usize);
    valid_reach
        && state
            .world
            .chunks
            .get(pos.chunk())
            .is_some_and(|chunk| is_crafting_table(chunk.block(x, pos.y, z)))
}

/// D7 step 6b, after the menus' broadcast: per player, the `limited_crafting` rule, Paper's
/// recipe-spam throttler decay, the crafting table's validity, then the unlocks.
pub(crate) fn tick(state: &mut ServerState) {
    let limited = state.world.level_state.rules().get_bool("limited_crafting");
    let announce = state
        .world
        .level_state
        .rules()
        .get_bool("show_advancement_messages");
    // Map extending needs the scale of the server-wide maps (the map data is not in the domain).
    let map_scales: HashMap<i32, i8> = state
        .maps
        .ids()
        .filter_map(|id| state.maps.get(id).map(|entry| (id, entry.data.scale)))
        .collect();
    let mut connections: Vec<ConnectionId> = state.players.keys().copied().collect();
    connections.sort_unstable();
    for connection in connections {
        if !crafting_table_still_valid(state, connection) {
            close_table(state, connection);
        }
        let awards = {
            let Some(player) = state.players.get_mut(&connection) else {
                continue;
            };
            let table_open = open_table(player).is_some();
            let recipes = player.recipes_mut();
            recipes.spam = (recipes.spam - 1).max(0);
            recipes.ctx.lock().limited_crafting = limited;
            recipes.ctx.lock().map_scales.clone_from(&map_scales);
            if !table_open {
                recipes.table = None;
            }
            let awards = flush_crafted(player, announce);
            inventory_changed(player, announce);
            super::advancements::trigger(
                player,
                None,
                announce,
                super::advancements::TriggerEvent::Tick,
            );
            awards
        };
        for (key, amount) in awards {
            state.award_stat(connection, key, amount);
        }
    }
}

/// `inventory_changed` for every watched slot that changed since the last call. Vanilla's
/// listener runs inside the menu broadcast, before the slot's update, so the menu code calls
/// this before it sends a broadcast's packets (the tick calls it again for what is left).
pub(crate) fn inventory_changed(player: &mut Player, announce: bool) {
    let current: Vec<ItemStack> = (0..WATCHED_SLOTS)
        .map(|i| player.inventory().items.client_view(i))
        .collect();
    let changed: Vec<usize> = (0..WATCHED_SLOTS)
        .filter(|&i| !plank_game::menu::same_stack(&current[i], &player.recipes().seen[i]))
        .collect();
    if changed.is_empty() {
        return;
    }
    for i in changed {
        super::advancements::trigger(
            player,
            None,
            announce,
            super::advancements::TriggerEvent::InventoryChanged(
                (!current[i].is_empty()).then(|| current[i].clone()),
            ),
        );
    }
    player.recipes_mut().seen = current;
}

// =============================================================================================
// Crafting tables
// =============================================================================================

/// Opens a crafting table at `pos` for the player (`CraftingTableBlock.useWithoutItem` →
/// `openMenu`): the previous menu closes without `container_close` (Paper, S4) with its
/// container's storage lent ([`super::containers::close_previous_menu`]), then `open_screen`
/// (`container.crafting`) and the menu's full content. The use dispatch calls this for a
/// crafting table block (spectators too: the table is a menu provider); the caller has
/// already checked the block.
pub(crate) fn open_crafting_table(
    state: &mut ServerState,
    connection: ConnectionId,
    pos: BlockPos,
) {
    let Some(player) = state.players.get_mut(&connection) else {
        return;
    };
    let ctx = player.recipes().ctx.clone();
    let id = player.inventory_mut().menus.next_container_id();
    let mut out = MenuOutput::default();
    super::containers::close_previous_menu(state, connection, &mut out);
    let Some(player) = state.players.get_mut(&connection) else {
        return;
    };
    let ps = player_state(player);
    {
        let inv = player.inventory_mut();
        inv.menus.set_open(
            crafting_table_menu(id, ctx),
            &mut inv.items,
            None,
            &ps,
            &mut out,
        );
    }
    super::inventory::send_packets(player, std::mem::take(&mut out.packets));
    player.send(&OpenScreen {
        container_id: VarInt(id),
        menu_type: VarInt(crafting_menu_type().unwrap_or_default()),
        title: TextComponent::translatable("container.crafting", vec![]),
    });
    {
        let inv = player.inventory_mut();
        inv.menus.send_all_data(&mut inv.items, None, &mut out);
    }
    player.recipes_mut().table = Some((id, pos));
    deliver_now(state, connection, out);
    // `CraftingTableBlock.useWithoutItem`: the statistic after the menu; a spectator's menu
    // provider opens the table without one.
    if !state
        .players
        .get(&connection)
        .is_some_and(Player::is_spectator)
    {
        state.award_stat(
            connection,
            plank_game::stat::StatKey::custom(
                plank_game::award::stat::INTERACT_WITH_CRAFTING_TABLE,
            ),
            1,
        );
    }
}

/// Server-side close of an invalid crafting table (`closeContainer`).
fn close_table(state: &mut ServerState, connection: ConnectionId) {
    let Some(player) = state.players.get_mut(&connection) else {
        return;
    };
    let ps = player_state(player);
    let mut out = MenuOutput::default();
    {
        let inv = player.inventory_mut();
        inv.menus.close_open(&mut inv.items, None, &ps, &mut out);
    }
    player.recipes_mut().table = None;
    deliver_now(state, connection, out);
}

// =============================================================================================
// Packets
// =============================================================================================

/// The recipe book packets; any other packet is ignored.
pub(crate) fn handle_packet(
    state: &mut ServerState,
    connection: ConnectionId,
    packet: &play::Serverbound,
) {
    use play::Serverbound as S;
    match packet {
        S::PlaceRecipe(p) => place_recipe(state, connection, p, Instant::now()),
        S::RecipeBookChangeSettings(p) => {
            if let Some(player) = state.players.get_mut(&connection) {
                let book_type = usize::try_from(p.book_type.ordinal()).unwrap_or(0);
                player.recipes().ctx.lock().book.set_settings(
                    book_type,
                    TypeSettings {
                        open: p.is_open,
                        filtering: p.is_filtering,
                    },
                );
            }
        }
        S::RecipeBookSeenRecipe(p) => {
            if let Some(player) = state.players.get_mut(&connection)
                && let Some(entry) = manager().display(p.recipe.0)
            {
                player
                    .recipes()
                    .ctx
                    .lock()
                    .book
                    .remove_highlight(entry.recipe);
            }
        }
        _ => {}
    }
}

/// `handlePlaceRecipe` with Paper's limits.
fn place_recipe(
    state: &mut ServerState,
    connection: ConnectionId,
    packet: &PlaceRecipe,
    now: Instant,
) {
    let Some(player) = state.players.get_mut(&connection) else {
        return;
    };
    if !player.recipes_mut().place_limiter.allow(now) {
        return;
    }
    let recipes = player.recipes_mut();
    recipes.spam += 1;
    if recipes.spam >= RECIPE_SPAM_LIMIT {
        player.kick(TextComponent::translatable("disconnect.spam", vec![]));
        return;
    }
    if player.is_spectator()
        || player.inventory().menus.container_menu().container_id() != packet.container_id.0
    {
        return;
    }
    if !crafting_table_still_valid(state, connection) {
        debug!("place_recipe for an invalid menu");
        return;
    }
    let Some(entry) = manager().display(packet.recipe.0) else {
        return;
    };
    let (recipe_idx, display_id) = (entry.recipe, entry.id);
    let Some(player) = state.players.get_mut(&connection) else {
        return;
    };
    let ctx = player.recipes().ctx.clone();
    if !ctx.lock().book.contains(recipe_idx) {
        return;
    }
    if manager()
        .placement(recipe_idx)
        .is_none_or(recipe::Placement::is_impossible)
    {
        debug!(
            "{} tried to place an impossible recipe",
            log_text(player.name())
        );
        return;
    }
    let creative = player.game_mode() == GameMode::Creative;
    let mut out = MenuOutput::default();
    let furnace = player
        .inventory()
        .menus
        .open_menu()
        .is_some_and(is_furnace_menu);
    let action = if furnace {
        place_in_furnace(
            state,
            connection,
            recipe_idx,
            packet.use_max_items,
            creative,
            &mut out,
        )
    } else {
        let inv = player.inventory_mut();
        let InventoryState { items, menus, .. } = inv;
        let menu: &mut Menu = match menus.open_menu_mut() {
            Some(menu) => menu,
            None => &mut menus.inventory,
        };
        handle_placement(
            menu,
            &ctx,
            items,
            recipe_idx,
            packet.use_max_items,
            creative,
            &mut out,
        )
    };
    deliver_now(state, connection, out);
    if action == Some(PostPlace::PlaceGhostRecipe)
        && let Some(entry) = wire_entry(display_id)
        && let Some(player) = state.players.get_mut(&connection)
    {
        player.send(&PlaceGhostRecipe {
            container_id: packet.container_id,
            display: entry.display.clone(),
        });
    }
}

/// Whether `menu` is a furnace, smoker or blast furnace menu (M9b D26).
fn is_furnace_menu(menu: &Menu) -> bool {
    let id = menu.logic.menu_type();
    id.is_some()
        && [
            "minecraft:furnace",
            "minecraft:smoker",
            "minecraft:blast_furnace",
        ]
        .into_iter()
        .any(|name| menu_type_id(name) == id)
}

/// The recipe book's placement into the open furnace menu (M9b D26, should): the furnace's
/// slots are lent with the menu's `stillValid` (`containers::with_menus`, which commits the
/// writes), then `AbstractFurnaceMenu.handlePlacement`. `None` when the menu is no longer
/// valid or the recipe is not of the furnace's type.
fn place_in_furnace(
    state: &mut ServerState,
    connection: ConnectionId,
    recipe: RecipeIdx,
    use_max_items: bool,
    creative: bool,
    out: &mut MenuOutput,
) -> Option<PostPlace> {
    super::containers::with_menus(state, connection, |menus, items, external, valid| {
        if !valid {
            debug!("place_recipe for an invalid menu");
            return None;
        }
        furnace_menu::handle_placement(
            menus.open_menu()?,
            external?,
            items,
            recipe,
            use_max_items,
            creative,
            out,
        )
    })
    .flatten()
}

/// Encodes a packet body (tests compare bodies with Paper's).
#[cfg(test)]
fn body<P: plank_protocol::Encode>(packet: &P) -> Vec<u8> {
    let mut out = Vec::new();
    packet.encode(&mut out).unwrap();
    out
}

#[cfg(test)]
mod tests;
