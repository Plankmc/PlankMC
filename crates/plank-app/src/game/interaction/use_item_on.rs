//! `use_item_on`: Paper's `handleUseItemOn` (BI §1.7, §2.1; D13).
//!
//! In order: Paper's spam limiter drops the packet **before** the acknowledgement; a client
//! that has not loaded is ignored; the sequence is acknowledged (a negative one kicks); a
//! non-finite hit, a block out of reach (+1 block) or a hit location more than one block from
//! the clicked block's centre end the handling silently. A block above or below the build
//! height gets the `build.tooHigh` or `build.tooLow` overlay and nothing else (no resync).
//! For a block within the build height, spawn protection sends its overlay and the world
//! border refuses quietly; otherwise the rules run
//! ([`plank_game::interaction::use_on::use_item_on`]): block use, then the item, with Paper's
//! capture and replay.
//!
//! What the player sees, in order: the sign editor (`block_update` of the sign and
//! `open_sign_editor`) when a sign was placed or clicked; a clicked sign's commands and
//! dialogs; Paper's held-slot resync of a
//! spectator's click on a block without a menu; the world events of the use right away (the
//! place sound for the others, ...); the menu the block opened (its open sound,
//! `open_screen`, the full content and Paper's off-hand slot, spike S4); then, twice
//! (vanilla's handler repeats the block), either the `build.tooHigh` overlay (a top-face
//! click at the top limit with a block item that did nothing; in the second block also
//! `build.tooLow` for such a bottom-face click at the bottom limit) or the arm swing of a
//! successful use; finally the two resync `block_update`s of the clicked block and the block
//! next to the clicked face. The placed block reaches everybody with the next chunk
//! broadcast, then the acknowledgement.
//!
//! # Menus
//!
//! A block's `useWithoutItem` (and a spectator's `getMenuProvider`) reaches the rules'
//! container hook when no block family consumed the click ([`block_menu`]): crafting tables,
//! the M7 containers, and furnaces, smokers, blast furnaces and brewing stands (M9b D30;
//! `game::containers`, decided by `plank_game::container::use_block`) consume it with
//! `SUCCESS`; so does a lectern with a book (its book's menu, M9b D35), while one without a
//! book consumes it (`CONSUME`) and gives spectators no menu. The rules hold the world while
//! they run, so the hook only records what to open ([`BlockMenu`]); the handler opens it once
//! the rules returned and the use's world events went out, before the arm swings and the
//! resyncs, which is where vanilla's `openMenu` inside the block's use puts its packets.
//! Opening the menu leaves the world events of the opening (the lid's block event, the
//! barrel's state) to the next broadcast, like vanilla's block events.
//!
//! The game-master blocks outside command blocks ([`menu_outside_m7`]: structure,
//! jigsaw and test blocks) have client-side screens. Their click is consumed with
//! vanilla's result for a player with the game-master right when the block entity is
//! there, so a held block is not placed against them; no menu packet follows, and the
//! screen reads the block entity data the chunk and block updates carry. Command
//! blocks send their block entity data instead ([`BlockMenu::CommandBlock`], the packet
//! the client opens its editor from). The rules skip block use for a sneaking player with
//! something in a hand, like for every block.

use plank_data::shapes::{Aabb, Face};
use plank_game::container::UseBlock;
use plank_game::entity::mob::egg_config::Egg;
use plank_game::hooks::InteractAction;
use plank_game::interaction::consume;
use plank_game::interaction::place::block_of_item;
use plank_game::interaction::place_context::{Hand, Hit, Placer};
use plank_game::interaction::rules::{
    DEFAULT_BLOCK_INTERACTION_RANGE, SpawnProtection, can_use_command_blocks,
    can_use_game_master_blocks, is_game_master_block, within_block_interaction_range,
    within_world_border,
};
use plank_game::interaction::use_on::{
    self, GiveItem, InteractionResult, SwingSource, UseContext, UseOutcome, UseReply,
};
use plank_game::inventory::player::SELECTION_SIZE;
use plank_game::world::BlockWorld;
use plank_game::world::game_event::{GameEvent, block_center};
use plank_items::ItemStack;
use plank_ports::ConnectionId;
use plank_protocol::packets::play::block::InteractionHand;
use plank_protocol::packets::play::entity::{hand, swing_type};
use plank_protocol::packets::play::{
    BlockEntityData, BlockUpdate, DialogHolder, OpenSignEditor, ShowDialog, SignSide,
    SwingAnimation, SystemChat, UseItemOn,
};
use plank_protocol::text::nbt_value_to_tag;
use plank_protocol::types::{Nbt, VarInt};
use plank_types::text::{DialogRef, NamedColor, TextColor, TranslationArg};
use plank_types::{BlockPos, GameMode, TextComponent, Vec3};
use plank_types::{log_line, log_text};

use super::super::ServerState;
use super::super::block_world::LevelBlocks;
use super::super::commands::arguments::{is_readable_dialog, registry_entries};
use super::super::commands::{PermissionSet, Sender};
use super::super::containers::{self, Containers};
use super::super::entities::spawn_egg_type;
use super::super::player::Player;
use super::super::recipes::{self, is_crafting_table};
use super::super::workstations;
use super::dig::spawn_protection_message;
use super::limits::{INCOMING_PACKET_THRESHOLD_MS, check_sequence};
use plank_game::block_entity::spawner::EggOnSpawner;

/// `ServerGamePacketListenerImpl`'s hit-location tolerance around the clicked block's centre.
const MAX_HIT_DISTANCE_FROM_CENTER: f64 = 1.000_000_1;
/// Duration of the default arm swing.
const SWING_DURATION: i32 = 6;
/// The permission level of a sign's click command (`GAMEMASTER`).
const SIGN_COMMAND_LEVEL: u8 = 2;

/// A menu a block use opens once the rules have returned (see the module documentation).
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum BlockMenu {
    /// A container's answer: open, locked, blocked, ... (never `UseBlock::Pass`).
    Container(Box<UseBlock>),
    /// The crafting table at this position.
    CraftingTable(BlockPos),
    /// The lectern at this position, with a book (M9b D35).
    Lectern(BlockPos),
    /// A workstation (v1 menus) at this position.
    Station(BlockPos, workstations::StationKind),
    /// A command block at this position: its block entity data opens the client editor.
    CommandBlock(BlockPos),
    /// A block use the server opens no menu for ([`menu_outside_m7`]'s game-master
    /// blocks, whose screens are the client's, or a lectern without a book): the click
    /// is consumed with this result.
    Unimplemented(InteractionResult),
}

impl BlockMenu {
    /// The result the block's use returns to the rules.
    const fn result(&self) -> InteractionResult {
        match self {
            Self::Container(_)
            | Self::CraftingTable(_)
            | Self::Lectern(_)
            | Self::Station(..)
            | Self::CommandBlock(_) => InteractionResult::Success(SwingSource::Client),
            Self::Unimplemented(result) => *result,
        }
    }
}

/// What the handler sends after the use, once per repeated block of vanilla's handler.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AfterUse {
    /// `build.tooHigh` overlay with the top limit.
    TooHigh,
    /// `build.tooLow` overlay with the bottom limit.
    TooLow,
    /// The arm swing of a successful use.
    Swing(SwingSource),
    /// Nothing.
    Nothing,
}

/// The build height of a level: its lowest and highest block y.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct BuildLimits {
    /// `getMinY`.
    pub min_y: i32,
    /// `getMaxY`.
    pub max_y: i32,
}

/// One of the two "build limit or swing" blocks of `handleUseItemOn` (`second` for the
/// second one). A block placement that did nothing gets `build.tooHigh` on a top face at the
/// top limit in both blocks, and `build.tooLow` on a bottom face at the bottom limit in the
/// second one only (vanilla's handler checks the bottom only there); a successful use swings.
pub(crate) fn after_use(
    face: Face,
    result: InteractionResult,
    y: i32,
    limits: BuildLimits,
    placement_attempt: bool,
    second: bool,
) -> AfterUse {
    let refused_placement = !result.consumes_action() && placement_attempt;
    if refused_placement && face == Face::Up && y >= limits.max_y {
        AfterUse::TooHigh
    } else if second && refused_placement && face == Face::Down && y <= limits.min_y {
        AfterUse::TooLow
    } else if result.swing() == SwingSource::None {
        AfterUse::Nothing
    } else {
        AfterUse::Swing(result.swing())
    }
}

/// `wasBlockPlacementAttempt`: a block item or a bucket; from 26.4 also flint and steel and a
/// fire charge.
pub(crate) fn was_block_placement_attempt(stack: &ItemStack) -> bool {
    if stack.is_empty() {
        return false;
    }
    let name = stack.item().name();
    if block_of_item(stack).is_some()
        || (name.ends_with("bucket") && name != "minecraft:milk_bucket")
    {
        return true;
    }
    plank_data::game_data::current().at_least(plank_data::GameVersion::V26_4)
        && matches!(name, "minecraft:flint_and_steel" | "minecraft:fire_charge")
}

/// Whether `stack` is an end crystal (`EndCrystalItem`).
fn is_end_crystal_item(stack: &ItemStack) -> bool {
    stack.item().name() == "minecraft:end_crystal"
}

/// The `build.tooHigh` overlay (`ServerPlayer.sendBuildLimitMessage`): red, with the limit.
pub(crate) fn too_high_message(max_y: i32) -> TextComponent {
    build_limit_message("build.tooHigh", max_y)
}

/// The `build.tooLow` overlay (`ServerPlayer.sendBuildLimitMessage`): red, with the limit.
pub(crate) fn too_low_message(min_y: i32) -> TextComponent {
    build_limit_message("build.tooLow", min_y)
}

fn build_limit_message(key: &str, limit: i32) -> TextComponent {
    TextComponent::translatable_with(key, vec![TranslationArg::Int(limit)])
        .color(TextColor::Named(NamedColor::Red))
}

impl ServerState {
    /// The limiter, the loaded check and the acknowledgement shared by `use_item_on` and
    /// `use_item`. `false` when the packet must not be handled further.
    pub(super) fn admit_use_packet(&mut self, connection: ConnectionId, sequence: i32) -> bool {
        let Some(player) = self.players.get(&connection) else {
            return false;
        };
        // Paper's limiter runs first: a dropped packet is not even acknowledged.
        let now = u64::try_from(super::super::now_ms()).unwrap_or(0);
        let limiter = self.interaction.place_limits.entry(connection).or_default();
        if !limiter.check(now, INCOMING_PACKET_THRESHOLD_MS) {
            return false;
        }
        if !player.client_loaded() {
            return false;
        }
        if !check_sequence(&mut self.block_changes, connection, sequence) {
            if let Some(player) = self.players.get_mut(&connection) {
                player.kick(TextComponent::text("Expected packet sequence nr >= 0"));
            }
            return false;
        }
        true
    }

    /// `Player.blockInteractionRange`: the attribute, the creative mode modifier included.
    pub(super) fn block_range_of(&self, connection: ConnectionId) -> f64 {
        self.players
            .get(&connection)
            .map_or(DEFAULT_BLOCK_INTERACTION_RANGE, |player| {
                player
                    .living()
                    .attributes
                    .value("minecraft:block_interaction_range")
            })
    }

    /// The rules' view of a player using an item, looking at `yaw`/`pitch`.
    pub(super) fn placer_of(
        &self,
        connection: ConnectionId,
        yaw: f32,
        pitch: f32,
    ) -> Option<Placer> {
        let player = self.players.get(&connection)?;
        let feet = player.pos();
        // `getEyePosition`: every pose's eye height (crouching, swimming, sleeping),
        // scaled by the scale attribute.
        let eye_height = player.eye_height();
        let uuid = player.uuid();
        Some(Placer {
            entity_id: player.entity_id(),
            uuid: uuid.as_u128(),
            mode: player.game_mode(),
            yaw,
            pitch,
            eyes: Vec3::new(feet.x, feet.y + eye_height, feet.z),
            feet,
            // `isSecondaryUseActive`: the shift key, whatever the pose.
            secondary_use: self.tracking.is_holding_shift(connection),
            op_level: self.op_level(uuid),
        })
    }

    /// The stack in a hand for the rules (a locked stack counts as empty).
    pub(in crate::game) fn hand_stack(&self, connection: ConnectionId, hand: Hand) -> ItemStack {
        self.players
            .get(&connection)
            .map_or_else(ItemStack::default, |player| match hand {
                Hand::Main => player.main_hand_stack(),
                Hand::Off => player.off_hand_stack(),
            })
    }

    /// Writes a hand's stack back after a use changed it (locked slots are never written).
    pub(super) fn store_hand_stack(
        &mut self,
        connection: ConnectionId,
        hand: Hand,
        stack: ItemStack,
    ) {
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

    /// Bounding boxes, in their pose and scale, of the players that block building (not
    /// spectators, nor a dead body already removed), then of the
    /// entities with `blocksBuilding` (alive): mobs (M11a), boats and minecarts, armor stands,
    /// end crystals, primed TNT and falling blocks (v1.0). Items, experience orbs, projectiles,
    /// frames, paintings and clouds do not block.
    fn building_obstacles(&self) -> Vec<Aabb> {
        let mobs =
            super::super::block_world::building_entity_boxes(&self.block_changes.context.entities);
        let mut boxes: Vec<Aabb> = self
            .players
            .values()
            .filter(|p| !p.is_spectator() && !p.body_removed())
            .map(|p| p.pose_box(p.pos()))
            .collect();
        boxes.extend(mobs);
        boxes
    }

    /// Sends the world outbox now (sounds and level events of a use reach the other players
    /// before the arm swings, like Paper's immediate sends); item spawns follow, then the
    /// entity outbox (M10: a primed TNT's spawn and `entity.tnt.primed` sound reach everyone
    /// before the clicker's resyncs and the TNT block's removal broadcast, as in Paper).
    pub(in crate::game) fn flush_world_events(&mut self) {
        self.prepare_world_outbox();
        let items = super::super::broadcast::dispatch_events(
            &mut self.block_changes,
            &mut self.players,
            self.world.level,
            true,
            i32::from(self.settings.view_distance) * 16,
        );
        self.spawn_from_events(items);
        self.drain_entity_events();
    }

    /// Runs a use of `connection`'s player with the rules' context: the level (players block
    /// building), the sign editors, the level random, the container hook, the loot random
    /// sequences and a copy of the hotbar (a powered shelf swaps with it; not lent while a
    /// hotbar slot is locked). A hotbar the rules changed is written back.
    /// Returns the rules' answer and the menu the hook recorded, which the caller opens
    /// ([`ServerState::open_block_menu`]).
    pub(super) fn run_use<T>(
        &mut self,
        connection: ConnectionId,
        placer: &Placer,
        f: impl FnOnce(&mut LevelBlocks<'_>, &mut UseContext<'_, '_>) -> T,
    ) -> (T, Option<BlockMenu>) {
        let obstacles = self.building_obstacles();
        let game_time = self.game_time();
        // Vanilla's level holds every entity: the player facts are what a game event posted
        // by the use resolves its source against (a shrieker hearing a sensor's click, for
        // example).
        let players = self.level_inputs().players;
        let online: Vec<u128> = self.players.values().map(|p| p.uuid().as_u128()).collect();
        // Container locks test the main hand (`getMainHandItem`), whichever hand is used.
        let main_hand = self.hand_stack(connection, Hand::Main);
        let fall_flying = self
            .players
            .get(&connection)
            .is_some_and(super::super::player::Player::is_fall_flying);
        let luck = self.luck_of(connection);
        let mut hotbar = self.hotbar(connection);
        let before = hotbar.clone();
        let mut menu = None;
        // M10 D30: the user lent to a cake for the use (FO).
        self.block_changes.context.eater = self.cake_eater(connection);
        // The placing player's name, lent for the use so a placed structure block takes
        // it as its author (`createdBy`).
        self.block_changes.context.placer_name =
            self.players.get(&connection).map(|p| p.name().to_owned());
        let result = {
            let mut world = LevelBlocks::new(
                &mut self.world.chunks,
                &mut self.block_changes,
                game_time,
                obstacles,
            )
            .with_players(players)
            .with_generator(std::sync::Arc::clone(&self.world.generator));
            let interaction = &mut self.interaction;
            let levels = &self.levels;
            interaction
                .signs
                .retain_existing(&world, &|uuid| online.contains(&uuid), &|uuid| {
                    levels.is_away(uuid)
                });
            let containers = &self.containers;
            let mut hook =
                |world: &mut dyn BlockWorld, placer: &Placer, pos: BlockPos, state: u16| {
                    let found = block_menu(
                        containers, &*world, placer, &main_hand, game_time, pos, state,
                    )?;
                    let result = found.result();
                    menu = Some(found);
                    Some(result)
                };
            let mut context = UseContext {
                luck,
                fall_flying,
                placer,
                signs: &mut interaction.signs,
                random: &mut interaction.random.level,
                containers: &mut hook,
                hotbar: hotbar.as_mut(),
            };
            f(&mut world, &mut context)
        };
        if let Some(hotbar) = hotbar.filter(|hotbar| Some(hotbar) != before.as_ref()) {
            self.store_hotbar(connection, hotbar);
        }
        if let Some(eater) = self.block_changes.context.eater.take()
            && eater.slices > 0
        {
            self.feed_cake_slices(connection, eater.slices);
        }
        self.block_changes.context.placer_name = None;
        (result, menu)
    }

    /// A copy of the player's hotbar (inventory slots 0–8); `None` when a slot is locked (an
    /// undecodable stack that must not move) or the player is gone.
    fn hotbar(&self, connection: ConnectionId) -> Option<[ItemStack; SELECTION_SIZE]> {
        let items = &self.players.get(&connection)?.inventory().items;
        let mut hotbar: [ItemStack; SELECTION_SIZE] = Default::default();
        for (index, slot) in hotbar.iter_mut().enumerate() {
            *slot = items.stack(index)?;
        }
        Some(hotbar)
    }

    /// Writes back a hotbar the rules changed (a powered shelf's swap); the player's tick
    /// sends the changed slots (`broadcastChanges`), as for any inventory change.
    fn store_hotbar(&mut self, connection: ConnectionId, hotbar: [ItemStack; SELECTION_SIZE]) {
        let Some(player) = self.players.get_mut(&connection) else {
            return;
        };
        let items = &mut player.inventory_mut().items;
        for (index, stack) in hotbar.into_iter().enumerate() {
            if items.stack(index).as_ref() != Some(&stack) {
                items.set_stack(index, stack);
            }
        }
    }

    /// Opens what a block use recorded (see the module documentation).
    pub(super) fn open_block_menu(&mut self, connection: ConnectionId, menu: BlockMenu) {
        match menu {
            BlockMenu::Container(decision) => {
                containers::apply_use(self, connection, *decision);
            }
            BlockMenu::CraftingTable(pos) => recipes::open_crafting_table(self, connection, pos),
            BlockMenu::Lectern(pos) => containers::open_lectern(self, connection, pos),
            BlockMenu::Station(pos, kind) => workstations::open(self, connection, pos, kind),
            BlockMenu::CommandBlock(pos) => self.open_command_block(connection, pos),
            BlockMenu::Unimplemented(_) => {}
        }
    }

    /// `ServerPlayer.openCommandBlock`: the block entity's custom data (`saveCustomOnly`:
    /// the command block's saved fields, no metadata) goes to the player as
    /// `block_entity_data`; the client opens its editor from that packet.
    pub(super) fn open_command_block(&mut self, connection: ConnectionId, pos: BlockPos) {
        let Some(player) = self.players.get_mut(&connection) else {
            return;
        };
        let Some(chunk) = self.world.chunks.get(pos.chunk()) else {
            return;
        };
        let Some(entity) = chunk
            .block_entities()
            .get(plank_world::LocalPos::from_block(pos.x, pos.y, pos.z))
        else {
            return;
        };
        let fields = plank_game::blocks::command_block::Fields::decode(&entity.nbt);
        let mut tag = plank_nbt::Compound::new();
        fields.encode(&mut tag);
        player.send(&BlockEntityData {
            pos,
            kind: VarInt(i32::try_from(entity.kind).unwrap_or(i32::MAX)),
            data: Nbt(Some(plank_nbt::Tag::Compound(tag))),
        });
    }

    /// Sends the direct replies of a use (the sign editor, a tool's break event).
    pub(super) fn send_use_replies(&mut self, connection: ConnectionId, outcome: &UseOutcome) {
        // One command view for the whole list: a click command may move the player to another
        // level, where the replies after it still have to reach them.
        let opened = outcome
            .replies
            .iter()
            .any(|reply| matches!(reply, UseReply::SignCommand { .. }))
            && self.open_command_view();
        for reply in &outcome.replies {
            match reply {
                UseReply::SignCommand { pos, command } => {
                    self.run_sign_command(connection, *pos, command);
                }
                UseReply::ShowDialog(dialog) => self.show_sign_dialog(connection, dialog),
                UseReply::SignActionsDisabled => {
                    let content =
                        TextComponent::translatable("sign.click_actions_disabled", vec![])
                            .color(TextColor::Named(NamedColor::Red));
                    self.send_overlay(connection, content);
                }
                UseReply::ItemBroke { hand } => {
                    let event = match hand {
                        Hand::Main => super::MAINHAND_BREAK_EVENT,
                        Hand::Off => OFFHAND_BREAK_EVENT,
                    };
                    self.broadcast_entity_event_and_self(connection, event);
                }
                UseReply::ResyncHeldSlot { hand, all } => {
                    self.resync_held_slot(connection, *hand == Hand::Off, *all);
                }
                UseReply::OpenSignEditor { pos, front } => {
                    let state = self.block_state_or_void(*pos);
                    if let Some(player) = self.players.get_mut(&connection) {
                        player.send(&BlockUpdate {
                            pos: *pos,
                            state: VarInt(i32::from(state)),
                        });
                        player.send(&OpenSignEditor {
                            pos: *pos,
                            side: if *front {
                                SignSide::Front
                            } else {
                                SignSide::Back
                            },
                        });
                    }
                }
                // M10 D32: beds and respawn anchors set the spawn (DR, `player/respawn.rs`).
                UseReply::SetRespawn { pos, anchor } => {
                    self.set_respawn_from_block(connection, *pos, *anchor);
                }
                UseReply::Message { key, args, overlay } => {
                    self.send_player_message(connection, key, args, *overlay);
                }
                // The bed's sleep (M11d CT's state, started here).
                UseReply::StartSleep { pos } => self.start_sleep(connection, *pos),
                UseReply::TooHigh { limit } => {
                    self.send_overlay(connection, too_high_message(*limit));
                }
                UseReply::StartUsing { hand } => self.start_brushing(connection, *hand),
                // Read by the click itself ([`ServerState::eat_after_placement`]).
                UseReply::EatHeld { .. } => {}
                // A stack the use hands to the player (`createFilledResult`'s inventory
                // part, a book taken out of a chiseled bookshelf): into the inventory, or
                // dropped from the player when it does not fit; `unless_present` skips an
                // equal stack already held (the creative filled result).
                UseReply::GiveItem {
                    stack,
                    unless_present,
                } => {
                    self.give_after_use(
                        connection,
                        GiveItem {
                            stack: stack.clone(),
                            unless_present: *unless_present,
                        },
                    );
                }
            }
        }
        if opened {
            self.close_command_view();
        }
    }

    /// A sign's `run_command` line: run as the player from the sign block's centre with the
    /// gamemaster level and no output.
    fn run_sign_command(&mut self, connection: ConnectionId, pos: BlockPos, command: &str) {
        let Some(mut source) = self.player_source(connection) else {
            return;
        };
        tracing::info!(
            "{} issued server command: /{}",
            log_text(&source.text_name),
            log_line(command)
        );
        source.sender = Sender::Null;
        // The sign's level, wherever a command before this one moved the player.
        source.level = self.world.level;
        source.pos = Vec3::new(
            f64::from(pos.x) + 0.5,
            f64::from(pos.y) + 0.5,
            f64::from(pos.z) + 0.5,
        );
        source.rot = (0.0, 0.0);
        source.permissions = PermissionSet::level_based(SIGN_COMMAND_LEVEL);
        self.dispatch_command(source, command, None);
    }

    /// A sign's `show_dialog` line; a dialog the running version does not have, or an
    /// inline one the dialog codec refuses, shows nothing.
    fn show_sign_dialog(&mut self, connection: ConnectionId, dialog: &DialogRef) {
        let holder = match dialog {
            DialogRef::Reference(id) => {
                let id = id.to_string();
                let entries = registry_entries("minecraft:dialog").unwrap_or_default();
                let index = entries.iter().position(|entry| *entry == id);
                let Some(index) = index.and_then(|index| u32::try_from(index).ok()) else {
                    return;
                };
                DialogHolder::Reference(index)
            }
            DialogRef::Inline(value) => {
                let tag = nbt_value_to_tag(value);
                if !is_readable_dialog(&tag) {
                    return;
                }
                DialogHolder::Direct(tag)
            }
        };
        if let Some(player) = self.players.get_mut(&connection) {
            player.send(&ShowDialog { dialog: holder });
        }
    }

    /// Paper's resync after a refused interaction: the container menu's `forceHeldSlot`, or
    /// `sendAllDataToRemote` when `all` (the client predicted the interaction).
    pub(super) fn resync_held_slot(&mut self, connection: ConnectionId, off_hand: bool, all: bool) {
        let mut out = plank_game::menu::MenuOutput::default();
        containers::with_menus(self, connection, |menus, items, external, _| {
            if all {
                menus.send_all_data(items, external, &mut out);
            } else {
                menus.force_held_slot(items, external, off_hand, &mut out);
            }
        });
        if let Some(player) = self.players.get_mut(&connection) {
            super::super::inventory::deliver_to(
                player,
                &mut self.block_changes.context.events,
                out,
            );
        }
    }

    /// `swing(hand, sendToSelf)`: viewers get the swing of that hand when one may start; a
    /// server-side swing also goes to the player.
    pub(super) fn swing(&mut self, connection: ConnectionId, hand: Hand, source: SwingSource) {
        if source == SwingSource::None {
            return;
        }
        let hand_id = match hand {
            Hand::Main => hand::MAIN_HAND,
            Hand::Off => hand::OFF_HAND,
        };
        self.tracking
            .swing_hand(connection, hand_id, &mut self.players);
        if source == SwingSource::Server
            && let Some(player) = self.players.get_mut(&connection)
        {
            let packet = SwingAnimation {
                entity_id: VarInt(player.entity_id()),
                hand: VarInt(hand_id),
                kind: VarInt(swing_type::WHACK),
                duration: VarInt(SWING_DURATION),
            };
            player.send(&packet);
        }
    }

    /// `level.getBlockState(pos)` for a resync: void air outside the build height.
    pub(in crate::game) fn block_state_or_void(&self, pos: BlockPos) -> u16 {
        let dimension = self.world.chunks.dimension();
        let y = pos.y - dimension.min_y;
        if y < 0 || y >= dimension.height {
            return plank_data::blocks::default_state("minecraft:void_air").unwrap_or(0);
        }
        // `& 15` keeps 0..=15.
        #[allow(clippy::cast_sign_loss)]
        let (x, z) = ((pos.x & 15) as usize, (pos.z & 15) as usize);
        self.world
            .chunks
            .get(pos.chunk())
            .map_or(0, |chunk| chunk.block(x, pos.y, z))
    }

    /// Paper's `handleUseItemOn`; see the module documentation.
    pub(in crate::game) fn handle_use_item_on(
        &mut self,
        connection: ConnectionId,
        packet: &UseItemOn,
    ) {
        if !self.admit_use_packet(connection, packet.sequence.0) {
            return;
        }
        let hand = match packet.hand {
            InteractionHand::MainHand => Hand::Main,
            InteractionHand::OffHand => Hand::Off,
        };
        let location = packet.hit.location();
        if !(location.x.is_finite() && location.y.is_finite() && location.z.is_finite()) {
            return;
        }
        let pos = packet.hit.pos;
        let Some(player) = self.players.get(&connection) else {
            return;
        };
        let Some(placer) = self.placer_of(connection, player.yaw(), player.pitch()) else {
            return;
        };
        if !within_block_interaction_range(placer.eyes, pos, self.block_range_of(connection), 1.0) {
            return;
        }
        let center = [
            f64::from(pos.x) + 0.5,
            f64::from(pos.y) + 0.5,
            f64::from(pos.z) + 0.5,
        ];
        if (location.x - center[0]).abs() >= MAX_HIT_DISTANCE_FROM_CENTER
            || (location.y - center[1]).abs() >= MAX_HIT_DISTANCE_FROM_CENTER
            || (location.z - center[2]).abs() >= MAX_HIT_DISTANCE_FROM_CENTER
        {
            return;
        }
        let face = Face::ALL[usize::from(packet.hit.face.min(5))];
        let dimension = self.world.chunks.dimension();
        let limits = BuildLimits {
            min_y: dimension.min_y,
            max_y: dimension.min_y + dimension.height - 1,
        };
        // Outside the build height: the overlay alone, no resync.
        if pos.y > limits.max_y {
            self.send_overlay(connection, too_high_message(limits.max_y));
            return;
        }
        if pos.y < limits.min_y {
            self.send_overlay(connection, too_low_message(limits.min_y));
            return;
        }
        let uuid = player.uuid();
        let spawn = self.world.level_state.spawn();
        let protection = SpawnProtection {
            spawn: spawn.pos,
            radius: self.settings.spawn_protection,
            any_ops: self.admin.snapshot().ops().next().is_some(),
            is_op: self.is_op(uuid),
            in_spawn_dimension: player.level() == spawn.level,
        };
        if protection.protects(pos) {
            self.send_overlay(connection, spawn_protection_message(pos));
        } else if within_world_border(&self.world.border(), pos) {
            self.use_on_block(connection, &placer, hand, face, packet, limits);
        }
        let next = plank_game::world::relative(pos, face);
        for resync in [pos, next] {
            let state = self.block_state_or_void(resync);
            if let Some(player) = self.players.get_mut(&connection) {
                player.send(&BlockUpdate {
                    pos: resync,
                    state: VarInt(i32::from(state)),
                });
            }
        }
    }

    /// A red overlay message to the player.
    fn send_overlay(&mut self, connection: ConnectionId, content: TextComponent) {
        if let Some(player) = self.players.get_mut(&connection) {
            player.send(&SystemChat {
                content,
                overlay: true,
            });
        }
    }

    /// `gameMode.useItemOn` and what the handler does with its result.
    fn use_on_block(
        &mut self,
        connection: ConnectionId,
        placer: &Placer,
        hand: Hand,
        face: Face,
        packet: &UseItemOn,
        limits: BuildLimits,
    ) {
        let before = self.hand_stack(connection, hand);
        let other_hand = self.hand_stack(
            connection,
            if hand == Hand::Main {
                Hand::Off
            } else {
                Hand::Main
            },
        );
        let hit = Hit {
            pos: packet.hit.pos,
            face,
            location: packet.hit.location(),
            inside: packet.hit.inside,
        };
        // ADR 0022: `player.interact` (`RIGHT_CLICK_BLOCK`). A cancel skips the use; Paper then
        // sends the whole inventory (`updateInventory`), and the caller resends both blocks.
        let action = InteractAction::RightClickBlock {
            pos: hit.pos,
            face: packet.hit.face.min(5),
        };
        if self.interact_cancelled(connection, action, hand, &before) {
            self.resync_held_slot(connection, hand == Hand::Off, true);
            return;
        }
        // `MapItem.useOn`: a filled map on a banner toggles its marker.
        if let Some(toggled) = self.toggle_map_banner(&before, hit.pos) {
            if toggled {
                self.swing(connection, hand, SwingSource::Client);
            }
            return;
        }
        let mut stack = before.clone();
        // `player.getCooldowns().isOnCooldown(itemStack)`: the item's `useOn` is skipped, the
        // block's own use is not.
        let on_cooldown = self.on_cooldown(connection, &before);
        let ((mut outcome, item_used), menu) =
            self.run_use(connection, placer, |world, context| {
                use_on::use_item_on_with(
                    world,
                    context,
                    hand,
                    &mut stack,
                    &other_hand,
                    hit,
                    on_cooldown,
                )
            });
        // `ItemStack.useOn` after a successful item interaction: the remainder, then the
        // cooldown.
        if item_used && matches!(outcome.result, InteractionResult::Success(_)) {
            self.apply_after_use_components(connection, &before, &mut stack);
        }
        if stack != before {
            self.store_hand_stack(connection, hand, stack);
        }
        // M11a: `SpawnEggItem.useOn` when nothing before it took the click.
        // `ItemStack.useOn` passes before any item's rule for a player who may not build.
        let may_use = placer.mode != GameMode::Spectator
            && (placer.may_build() || self.may_use_item_on(&before, hit.pos));
        if !on_cooldown
            && outcome.result == InteractionResult::Pass
            && may_use
            && let Some(type_id) = spawn_egg_type(&before)
        {
            let operator = self
                .players
                .get(&connection)
                .is_some_and(|player| self.is_op(player.uuid()));
            let entity_data = operator.then(|| spawn_egg_data(&before)).flatten();
            outcome.result = self.use_spawn_egg(
                connection,
                hand,
                type_id,
                entity_data.as_ref(),
                hit.pos,
                face,
            );
        }
        // M11c2 DF: `EndCrystalItem.useOn` when nothing before it took the click.
        if !on_cooldown
            && outcome.result == InteractionResult::Pass
            && may_use
            && is_end_crystal_item(&before)
        {
            outcome.result = self.use_end_crystal(connection, hand, hit.pos);
        }
        let eats = outcome
            .replies
            .iter()
            .any(|reply| matches!(reply, UseReply::EatHeld { .. }));
        if eats {
            outcome.result = self.eat_after_placement(connection, hand, &before, hit.pos);
        }
        // M12: a working anchor that is already the spawn answers `CONSUME`.
        self.anchor_use_result(connection, &mut outcome);
        self.send_use_replies(connection, &outcome);
        self.flush_world_events();
        if let Some(menu) = menu {
            self.open_block_menu(connection, menu);
        }
        let placement_attempt = was_block_placement_attempt(&before);
        for second in [false, true] {
            let y = hit.pos.y;
            match after_use(face, outcome.result, y, limits, placement_attempt, second) {
                AfterUse::TooHigh => self.send_overlay(connection, too_high_message(limits.max_y)),
                AfterUse::TooLow => self.send_overlay(connection, too_low_message(limits.min_y)),
                AfterUse::Swing(source) => self.swing(connection, hand, source),
                AfterUse::Nothing => {}
            }
        }
    }
}

impl ServerState {
    /// `Item.use` of the food in `hand` after its block was not placed: `CONSUME` when the
    /// player may eat it now, which counts the item's use and the click on the block, else
    /// `FAIL`.
    fn eat_after_placement(
        &mut self,
        connection: ConnectionId,
        hand: Hand,
        before: &ItemStack,
        pos: BlockPos,
    ) -> InteractionResult {
        let hungry = self.players.get(&connection).is_some_and(|player| {
            consume::can_consume(player.living(), before, player.is_invulnerable())
        });
        if !hungry {
            return InteractionResult::Fail;
        }
        self.start_consuming(connection, hand, before);
        self.item_used_on_block(connection, pos, before);
        InteractionResult::Consume
    }

    /// The statistic and the `item_used_on_block` criterion of an item that consumed a click
    /// outside the block rules.
    fn item_used_on_block(&mut self, connection: ConnectionId, pos: BlockPos, stack: &ItemStack) {
        self.award_stat(
            connection,
            plank_game::stat::StatKey::new(plank_game::stat::StatKind::Used, stack.item().name()),
            1,
        );
        let Some(id) = self.players.get(&connection).map(Player::entity_id) else {
            return;
        };
        let state = self.block_state_or_void(pos);
        self.level_blocks()
            .context()
            .award
            .item_used_on_block(id, pos, state, stack);
    }

    /// `ItemStack.canPlaceOnBlockInAdventureMode` of the block at `pos`.
    fn may_use_item_on(&mut self, stack: &ItemStack, pos: BlockPos) -> bool {
        use_on::can_place_on(stack, &self.level_blocks(), pos)
    }

    /// M11a: `SpawnEggItem.useOn` of an egg of `type_id` clicked on `pos`'s `face`: a type
    /// that may not spawn here (a monster on peaceful) fails; the mob spawns in the clicked
    /// block when its collision shape is empty, else in the block next to the clicked face
    /// (moved down onto its support, [`ServerState::spawn_from_egg_with_stack`]), and the egg is
    /// consumed. On a normal or trial spawner (M11b) the egg sets the spawner's entity
    /// instead ([`plank_game::block_entity::spawner::configure_entity`]) and is consumed;
    /// with `spawner_blocks_work` off it fails with `advMode.notEnabled.spawner`.
    /// `entity_data` is the egg's `entity_data` tag when an operator uses it (vanilla's
    /// `setEntityData` on a spawner).
    fn use_spawn_egg(
        &mut self,
        connection: ConnectionId,
        hand: Hand,
        type_id: i32,
        entity_data: Option<&plank_nbt::Compound>,
        pos: BlockPos,
        face: Face,
    ) -> InteractionResult {
        let monster = u16::try_from(type_id)
            .ok()
            .and_then(plank_data::entities::entity_type)
            .is_some_and(|t| t.category == plank_data::entities::MobCategory::Monster);
        if monster && self.block_changes.context.environment.difficulty == 0 {
            return InteractionResult::Fail;
        }
        let configured = {
            let mut world = self.level_blocks();
            plank_game::block_entity::spawner::configure_entity(
                &mut world,
                pos,
                type_id,
                entity_data,
            )
        };
        match configured {
            EggOnSpawner::NotASpawner => {}
            EggOnSpawner::Disabled => {
                if let Some(player) = self.players.get_mut(&connection) {
                    player.send(&SystemChat {
                        content: TextComponent::translatable("advMode.notEnabled.spawner", vec![]),
                        overlay: false,
                    });
                }
                return InteractionResult::Fail;
            }
            EggOnSpawner::Configured => {
                self.egg_used(connection, hand, pos);
                let center = block_center(pos);
                self.post_player_game_event(connection, GameEvent::BLOCK_CHANGE, center, None);
                self.consume_hand_item(connection, hand);
                return InteractionResult::Success(SwingSource::Client);
            }
        }
        let state = self.block_state_or_void(pos);
        let spawn_pos = if plank_game::blocks::support::collision_shape(state).is_empty() {
            pos
        } else {
            let (dx, dy, dz) = match face {
                Face::Down => (0, -1, 0),
                Face::Up => (0, 1, 0),
                Face::North => (0, 0, -1),
                Face::South => (0, 0, 1),
                Face::West => (-1, 0, 0),
                Face::East => (1, 0, 0),
            };
            BlockPos::new(pos.x + dx, pos.y + dy, pos.z + dz)
        };
        let moved_up = spawn_pos != pos && face == Face::Up;
        let stack = self.hand_stack(connection, hand);
        let egg = Egg {
            stack: &stack,
            may_place_nbt: self.may_place_nbt(connection),
        };
        if self
            .spawn_from_egg_with_stack(type_id, spawn_pos, true, moved_up, egg)
            .is_none()
        {
            return InteractionResult::Fail;
        }
        self.egg_used(connection, hand, pos);
        self.strip_egg_data(connection, hand, type_id);
        self.consume_hand_item(connection, hand);
        let center = block_center(spawn_pos);
        self.post_player_game_event(connection, GameEvent::ENTITY_PLACE, center, None);
        InteractionResult::Success(SwingSource::Client)
    }

    /// `ItemStack.useOn`'s bookkeeping of a spawn egg that took the click on `pos`.
    fn egg_used(&mut self, connection: ConnectionId, hand: Hand, pos: BlockPos) {
        let egg = self.hand_stack(connection, hand);
        self.item_used_on_block(connection, pos, &egg);
    }

    /// `EndCrystalItem.useOn` at `pos`: on obsidian or bedrock with an empty block above and
    /// no entity in the two blocks there, a crystal is placed (bottom hidden) and the fight
    /// checks whether it completes the respawn ritual. The item is consumed and, as
    /// `ItemStack.useOn` does for a successful item interaction, its use is counted.
    fn use_end_crystal(
        &mut self,
        connection: ConnectionId,
        hand: Hand,
        pos: BlockPos,
    ) -> InteractionResult {
        let below = self.block_state_or_void(pos);
        let base = plank_data::blocks::block_of_state(below).map(|block| block.name);
        if !matches!(base, Some("minecraft:obsidian" | "minecraft:bedrock")) {
            return InteractionResult::Fail;
        }
        let above = BlockPos::new(pos.x, pos.y + 1, pos.z);
        if !plank_data::blocks::is_air(self.block_state_or_void(above)) {
            return InteractionResult::Fail;
        }
        let box_min = Vec3::new(f64::from(above.x), f64::from(above.y), f64::from(above.z));
        let aabb = [
            box_min.x,
            box_min.y,
            box_min.z,
            box_min.x + 1.0,
            box_min.y + 2.0,
            box_min.z + 1.0,
        ];
        // `level.getEntities(null, box)`: records and player proxies alike, no predicate.
        let entities = &self.block_changes.context.entities;
        if !entities.entities_in(&aabb, |_| true).is_empty()
            || !entities.players_in(&aabb).is_empty()
        {
            return InteractionResult::Fail;
        }
        let mut nbt = plank_nbt::Compound::new();
        nbt.insert("ShowBottom", false);
        let at = Vec3::new(box_min.x + 0.5, box_min.y, box_min.z + 0.5);
        if self
            .summon_entity("minecraft:end_crystal", at, Some(&nbt))
            .is_err()
        {
            return InteractionResult::Fail;
        }
        let center = block_center(above);
        self.post_player_game_event(connection, GameEvent::ENTITY_PLACE, center, None);
        self.consume_hand_item(connection, hand);
        self.try_respawn_end_dragon();
        self.award_stat(
            connection,
            plank_game::stat::StatKey::new(
                plank_game::stat::StatKind::Used,
                "minecraft:end_crystal",
            ),
            1,
        );
        InteractionResult::Success(SwingSource::Client)
    }
}

/// The inventory index of the off-hand slot.
const OFF_HAND_INDEX: usize = 40;

/// `EntityEvent.OFFHAND_BREAK`: the off-hand item broke (sound and particles).
pub(super) const OFFHAND_BREAK_EVENT: i8 = 48;

/// The container hook of block use (`useWithoutItem` of a block with a menu, or a
/// spectator's `getMenuProvider`): the menu a click on `pos` (`state`) opens, `None` when the
/// block has no M7 menu (D22) and the dispatch goes on. A crafting table opens for everyone,
/// spectators included (its menu provider); a lectern opens its book's menu when it has one
/// (`useWithoutItem`'s `SUCCESS`; without a book `CONSUME`, and no menu provider for
/// spectators); the containers decide with `plank_game::container::use_block`.
fn block_menu(
    containers: &Containers,
    world: &dyn BlockWorld,
    placer: &Placer,
    main_hand: &ItemStack,
    game_time: i64,
    pos: BlockPos,
    state: u16,
) -> Option<BlockMenu> {
    if is_crafting_table(state) {
        return Some(BlockMenu::CraftingTable(pos));
    }
    if let Some(kind) = workstations::StationKind::of_block(state) {
        return Some(BlockMenu::Station(pos, kind));
    }
    let spectator = placer.mode == GameMode::Spectator;
    if plank_data::physics::block_of_state(state).is_some_and(|block| block.class == LECTERN_CLASS)
    {
        let has_book = plank_game::blocks::families::state::get_bool(state, "has_book");
        return match (has_book, spectator) {
            (true, _) => Some(BlockMenu::Lectern(pos)),
            (false, false) => Some(BlockMenu::Unimplemented(InteractionResult::Consume)),
            (false, true) => None,
        };
    }
    // `CommandBlock.useWithoutItem`: a player with the command-block right gets the
    // block entity data of the block (its editor is the client's).
    if plank_game::blocks::command_block::is_command_block(state)
        && can_use_command_blocks(placer.mode, placer.op_level)
        && world.block_entity(pos).is_some()
    {
        return Some(BlockMenu::CommandBlock(pos));
    }
    match containers.decide(world, pos, spectator, main_hand, game_time) {
        UseBlock::Pass => menu_outside_m7(world, placer, pos, state).map(BlockMenu::Unimplemented),
        decision => Some(BlockMenu::Container(Box::new(decision))),
    }
}

/// Probe classes of the blocks whose `useWithoutItem` opens a container menu that Plank does
/// not implement yet (vanilla returns `SUCCESS`, and their `getMenuProvider` lets spectators
/// in). Furnaces, smokers, blast furnaces and brewing stands left it in M9b (D30): the
/// containers open them; lecterns too (D35, [`block_menu`]).
pub(crate) const MENU_CLASSES_OUTSIDE_M7: &[&str] = &[];

/// The probe class of lecterns: their menu opens only with a book on them ([`block_menu`]).
const LECTERN_CLASS: &str = "LecternBlock";

/// `useWithoutItem` of a block whose menu the server does not open: the result vanilla
/// returns, so that the click is consumed (and a held block is not placed against the
/// block), or `None` when vanilla passes.
///
/// * The classes of [`MENU_CLASSES_OUTSIDE_M7`]: `SUCCESS`.
/// * The other game-master blocks (structure, jigsaw and test blocks): `SUCCESS` for a player
///   who may use them (creative, op level 2) when the block entity is there. Their screens are
///   the client's, opened from the block entity data the chunk and block updates carry.
///   Command blocks are not here: [`block_menu`] sends their data itself.
pub(crate) fn menu_outside_m7(
    world: &dyn BlockWorld,
    placer: &Placer,
    pos: BlockPos,
    state: u16,
) -> Option<InteractionResult> {
    let class = plank_data::physics::block_of_state(state)?.class;
    if MENU_CLASSES_OUTSIDE_M7.contains(&class) {
        return Some(InteractionResult::Success(SwingSource::Client));
    }
    (is_game_master_block(state)
        && !plank_game::blocks::command_block::is_command_block(state)
        && can_use_game_master_blocks(placer.mode, placer.op_level)
        && world.block_entity(pos).is_some())
    .then_some(InteractionResult::Success(SwingSource::Client))
}

/// The `entity_data` tag (without `id`) of a spawn egg that has the component.
fn spawn_egg_data(stack: &ItemStack) -> Option<plank_nbt::Compound> {
    match stack.get(plank_items::components::ComponentType::ENTITY_DATA) {
        Some(plank_items::components::ComponentValue::EntityData(data)) => Some(data.tag.clone()),
        _ => None,
    }
}

#[cfg(test)]
mod tests;
