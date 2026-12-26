//! `use_item`: Paper's `handleUseItem` (an item used without a block target).
//!
//! The limiter, the loaded check and the acknowledgement work as for `use_item_on`. The
//! player's rotation is taken from the packet for the use, wrapped like vanilla's (which snaps
//! the player to it).
//! Buckets fill and empty (M9 design D21) and lily pads and frogspawn are placed on the water
//! the player looks at; both aim with the server's ray trace over the player's
//! `block_interaction_range` (4.5, 5 in creative mode, as the attribute says) and respect the level's spawn
//! protection. An item on cooldown passes silently, and a consumable (food, potions, milk,
//! honey, stews, chorus fruit) starts its use (M10 D29, D30; `player/using.rs`).
//!
//! M10b (B32–B35): a bow, a crossbow that is not charged, a trident, a shield or a spear
//! starts its use (`player/using.rs`); the instant throwers, a charged crossbow and a
//! firework while gliding go through `plank_game::interaction::shoot::use_item`, which reads
//! the player's known movement, ground and gliding flags ([`ItemUse::shooter`]). A thrower's
//! `use_cooldown` (ender pearl 20, wind charge 10) starts after the use's entity events and
//! before the slot (X1 S2: `add_entity`, the throw sound, `cooldown`, the slot). A written
//! book or a book and quill counts as "used" and succeeds with a client swing; a stack with
//! written book content also receives `open_book`, and the content is not resolved (Paper's
//! default).
//!
//! What the players see, in order (Paper's `useItem`):
//!
//! 1. the direct replies of the use (a refused lily pad resends the held slot);
//! 2. the use's world events at once: bucket sounds for everyone but the user, the break
//!    event of picked-up powder snow, drops of blocks a bucket replaced;
//! 3. a stack for the inventory (`ItemUtils.createFilledResult`): a creative player's filled
//!    bucket unless the inventory holds one already, or the filled bucket of one taken from a
//!    stack of several; when it does not fit it is thrown from the player (the others see the
//!    arm swing);
//! 4. when the held stack changed, the inventory menu at once: Paper forces the held slot when
//!    the client predicted the use (`MCUtil.clientPredictsInteraction` with air: buckets in a
//!    stack of several or in creative mode), then sends the menu's changes
//!    (`inventoryMenu.broadcastChanges`, which replaces vanilla's `sendAllDataToRemote`);
//! 5. the arm swing of a successful use for the players tracking the user (and for the user
//!    too when the server swings).
//!
//! No block is resent; the changed blocks go out with the next chunk broadcast, then the
//! acknowledgement.

use plank_game::entity::mob::egg_config::{self, Egg};
use plank_game::hooks::InteractAction;
use plank_game::interaction::clip::{self, ClipFluid};
use plank_game::interaction::ender_eye;
use plank_game::interaction::item_use;
use plank_game::interaction::place_context::{Hand, Placer};
use plank_game::interaction::rules::SpawnProtection;
use plank_game::interaction::shoot::ShooterMotion;
use plank_game::interaction::use_on::{self, GiveItem, InteractionResult, ItemUse, SwingSource};
use plank_game::inventory::cooldowns;
use plank_game::inventory::player::{CONTAINER_SIZE, PlayerInventory};
use plank_game::menu::MenuOutput;
use plank_game::stat::{StatKey, StatKind};
use plank_game::world::game_event::{GameEvent, block_center};
use plank_items::components::ComponentType;
use plank_items::{ComponentValue, ItemStack};
use plank_ports::ConnectionId;
use plank_protocol::packets::play::block::InteractionHand;
use plank_protocol::packets::play::{OpenBook, UseItem};
use plank_types::GameMode;

use super::super::ServerState;
use super::super::containers;
use super::super::entities::spawn_egg_type;
use super::super::inventory::{deliver_now, deliver_to};

/// `Blocks.AIR.defaultBlockState()`.
const AIR: u16 = 0;

impl ServerState {
    /// Paper's `handleUseItem`; see the module documentation.
    pub(in crate::game) fn handle_use_item(&mut self, connection: ConnectionId, packet: &UseItem) {
        if !self.admit_use_packet(connection, packet.sequence.0) {
            return;
        }
        let hand = match packet.hand {
            InteractionHand::MainHand => Hand::Main,
            InteractionHand::OffHand => Hand::Off,
        };
        let (yaw, pitch) = if packet.yaw.is_finite() && packet.pitch.is_finite() {
            // `Mth.wrapDegrees` of both; `absSnapRotationTo` clamps the pitch. The ray's sine
            // table lookups depend on the wrapped angles. The player takes the rotation
            // before the use, so a drawn item released later shoots along it.
            let (yaw, pitch) = (
                wrap_degrees(packet.yaw),
                wrap_degrees(packet.pitch).clamp(-90.0, 90.0),
            );
            if let Some(player) = self.players.get_mut(&connection) {
                player.snap_rotation(yaw, pitch);
            }
            (yaw, pitch)
        } else {
            let Some(player) = self.players.get(&connection) else {
                return;
            };
            (player.yaw(), player.pitch())
        };
        let Some(placer) = self.placer_of(connection, yaw, pitch) else {
            return;
        };
        let before = self.hand_stack(connection, hand);
        if before.is_empty() {
            return;
        }
        // `EmptyMapItem.use`: an empty map becomes a filled map of this level.
        if self.try_use_empty_map_in_air(connection, hand, &placer, &before) {
            return;
        }
        // ADR 0022: `player.interact` (`RIGHT_CLICK_AIR`). A cancel skips the use and sends
        // the whole inventory, as Paper's `updateInventory`.
        if self.interact_cancelled(connection, InteractAction::RightClickAir, hand, &before) {
            self.resync_held_slot(connection, hand == Hand::Off, true);
            return;
        }
        let mut stack = before.clone();
        if placer.mode != GameMode::Spectator {
            // An item cooling down passes silently (M10 D29, S15).
            if self.on_cooldown(connection, &before) {
                return;
            }
            // A written book or a book and quill counts as "used" and succeeds with a client
            // swing. A stack with written book content also opens the book screen; the item is
            // never changed and the content is not resolved (Paper's default).
            // A knowledge book is consumed, then its recipe list is checked and learned.
            if self.try_use_knowledge_book(connection, hand, &before) {
                return;
            }
            if self.try_use_book(connection, hand, &before) {
                return;
            }
            // A consumable starts its use (D30) only for an item whose class leaves `use`
            // to it: an item with its own use (a thrower, a fishing rod, a bucket, ...)
            // runs that instead. Nothing goes out now; the living flags follow with the
            // tracker pass. Books are handled above, so a consumable component on a book
            // does nothing. Then `Item.use`'s equippable branch comes before
            // blocks_attacks and kinetic weapons.
            if !Self::item_class_use(&before) && self.start_consuming(connection, hand, &before) {
                return;
            }
            if self.try_equip_from_use(connection, hand, &mut stack, &before, &placer)
                || self.start_using(connection, hand, &before)
            {
                return;
            }
            // M11d RD: `FoodOnAStickItem.use`: a boost of the mob the player controls, or
            // the official's counted use when it does not start.
            if self.use_on_a_stick(connection, hand, &mut stack, &placer, &before) {
                return;
            }
        }
        let range = self.block_range_of(connection);
        let mut item_use = ItemUse {
            protection: self.spawn_protection_of(connection),
            shooter: self.shooter_motion(connection),
            luck: self.luck_of(connection),
            ..ItemUse::new(range)
        };
        // `EnderEyeItem.use` starts using the eye before it looks for a stronghold, unless
        // the ray ends on a portal frame.
        let eye_use = placer.mode != GameMode::Spectator
            && before.item().name() == "minecraft:ender_eye"
            && !ender_eye::aims_at_frame(&self.level_blocks(), &placer, range);
        if eye_use {
            self.start_item_use(connection, hand, 0);
        }
        // An item used without a block target never reaches a block's menu.
        let (mut outcome, _) = self.run_use(connection, &placer, |world, context| {
            use_on::use_item_with(world, context, hand, &mut stack, &mut item_use)
        });
        // M11b: `SpawnEggItem.use` (an egg aimed at a fluid source).
        if outcome.result == InteractionResult::Pass
            && placer.mode != GameMode::Spectator
            && let Some(type_id) = spawn_egg_type(&before)
        {
            outcome.result = self.use_spawn_egg_on_fluid(connection, hand, type_id, &placer, range);
        }
        self.send_use_replies(connection, &outcome);
        self.flush_world_events();
        // M10b B35 (X1 S2): `ItemStack.use`'s `applyAfterUseComponentSideEffects` of a
        // successful instant use: the remainder, then the cooldown, after the entity and
        // sound and before the slot.
        if matches!(outcome.result, InteractionResult::Success(_))
            && item_use::use_duration(&before).is_none()
        {
            self.apply_after_use_components(connection, &before, &mut stack);
        }
        if let Some(give) = item_use.give.take() {
            self.give_after_use(connection, give);
        }
        if stack != before {
            self.store_hand_stack(connection, hand, stack);
            // A player who is using the item gets the slot with the next inventory tick.
            if !eye_use {
                self.sync_inventory_after_use(connection, &placer, hand, &before);
            }
        }
        // `success.shouldSwing()`: a predicted swing goes to the trackers only.
        self.swing(connection, hand, outcome.result.swing());
    }

    fn try_use_empty_map_in_air(
        &mut self,
        connection: ConnectionId,
        hand: Hand,
        placer: &Placer,
        before: &ItemStack,
    ) -> bool {
        if placer.mode == GameMode::Spectator
            || before.item().name() != "minecraft:map"
            || !self.use_empty_map(connection, hand)
        {
            return false;
        }
        // `EmptyMapItem.use`: the item's use.
        self.award_stat(connection, StatKey::new(StatKind::Used, "minecraft:map"), 1);
        self.sync_inventory_after_use(connection, placer, hand, before);
        self.swing(connection, hand, SwingSource::Server);
        true
    }

    /// `FoodOnAStickItem.use`: when the player rides a mob it controls and `stack` steers it,
    /// the mob boosts and the stack wears (or becomes a fishing rod); otherwise the official
    /// counts the item's use and passes. Whether a boost started.
    fn use_on_a_stick(
        &mut self,
        connection: ConnectionId,
        hand: Hand,
        stack: &mut ItemStack,
        placer: &Placer,
        before: &ItemStack,
    ) -> bool {
        if super::super::riding::try_use_on_a_stick(
            self,
            connection,
            stack,
            placer.mode == GameMode::Creative,
        ) {
            self.store_hand_stack(connection, hand, stack.clone());
            self.report_stick_wear(connection, hand, before, stack);
            self.sync_inventory_after_use(connection, placer, hand, before);
            self.swing(connection, hand, SwingSource::Server);
            return true;
        }
        if matches!(
            before.item().name(),
            "minecraft:carrot_on_a_stick" | "minecraft:warped_fungus_on_a_stick"
        ) {
            self.award_stat(
                connection,
                StatKey::new(StatKind::Used, before.item().name()),
                1,
            );
        }
        false
    }

    /// The wear half of `hurtAndConvertOnBreak` for a boost that turned `before` into
    /// `after`: the break event and what `hurtAndBreak` reports. A stick that broke is
    /// already the fishing rod here; a spared one is unchanged.
    fn report_stick_wear(
        &mut self,
        connection: ConnectionId,
        hand: Hand,
        before: &ItemStack,
        after: &ItemStack,
    ) {
        if after == before {
            return;
        }
        let mut worn = after.clone();
        if after.item() != before.item() {
            let event = match hand {
                Hand::Main => super::MAINHAND_BREAK_EVENT,
                Hand::Off => super::use_item_on::OFFHAND_BREAK_EVENT,
            };
            self.broadcast_entity_event_and_self(connection, event);
            worn = super::broken_stack(before);
        }
        self.report_wear(connection, worn);
    }

    /// `KnowledgeBookItem.use`: one book is consumed first; an empty recipe list or an id the
    /// recipe manager does not know answers `FAIL` (no swing), a valid one awards every recipe
    /// and counts the book's use, answering `SUCCESS` with the client's swing.
    fn try_use_knowledge_book(
        &mut self,
        connection: ConnectionId,
        hand: Hand,
        stack: &ItemStack,
    ) -> bool {
        if stack.item().name() != "minecraft:knowledge_book" {
            return false;
        }
        let ids: Vec<plank_types::Identifier> = match stack.get(ComponentType::RECIPES) {
            Some(plank_items::components::ComponentValue::Recipes(ids)) => ids.as_ref().clone(),
            _ => Vec::new(),
        };
        // `itemStack.consume(1, player)`, before the list is even read.
        self.consume_hand_item(connection, hand);
        if ids.is_empty() {
            return true;
        }
        let manager = plank_game::recipe::manager();
        let Some(recipes) = ids
            .iter()
            .map(|id| manager.by_id(id.as_str()))
            .collect::<Option<Vec<_>>>()
        else {
            return true;
        };
        let announce = self.game_rules().get_bool("show_advancement_messages");
        if let Some(player) = self.players.get_mut(&connection) {
            super::super::recipes::award(player, &recipes, announce);
        }
        self.award_stat(
            connection,
            StatKey::new(StatKind::Used, "minecraft:knowledge_book"),
            1,
        );
        self.swing(connection, hand, SwingSource::Client);
        true
    }

    /// Books used in the air: award the "used" statistic and, when the stack carries
    /// written book content, open the book screen. The content is not resolved (Paper's default).
    fn try_use_book(&mut self, connection: ConnectionId, hand: Hand, stack: &ItemStack) -> bool {
        let name = stack.item().name();
        if name != "minecraft:written_book" && name != "minecraft:writable_book" {
            return false;
        }
        self.award_stat(connection, StatKey::new(StatKind::Used, name), 1);
        if stack.has(ComponentType::WRITTEN_BOOK_CONTENT)
            && let Some(player) = self.players.get_mut(&connection)
        {
            let hand_packet = match hand {
                Hand::Main => InteractionHand::MainHand,
                Hand::Off => InteractionHand::OffHand,
            };
            player.send(&OpenBook { hand: hand_packet });
        }
        self.swing(connection, hand, SwingSource::Client);
        true
    }

    /// `Item.use`'s equippable branch of a player: a swappable equippable is swapped with its
    /// equipment slot (`Equippable.swapWithEquipmentSlot`): the item use is counted, the worn
    /// stack goes back to the hand or the inventory (thrown when it does not fit), the equip
    /// sound plays and the armor slot posts its game event. `true` when the branch answered
    /// (also a refused swap: vanilla returns its FAIL), so the other item rules do not run.
    fn try_equip_from_use(
        &mut self,
        connection: ConnectionId,
        hand: Hand,
        stack: &mut ItemStack,
        before: &ItemStack,
        placer: &Placer,
    ) -> bool {
        use plank_game::entity::EntityRef;
        use plank_game::inventory::player::EquipSwap;
        use plank_game::world::BlockWorld;
        use plank_game::world::game_event::{GameEvent, GameEventContext};
        use plank_items::components::equippable::EquipmentSlot;

        let Some(equippable) = plank_game::menu::slot::equippable(stack) else {
            return false;
        };
        if !equippable.swappable {
            return false;
        }
        let Some(player) = self.players.get_mut(&connection) else {
            return true;
        };
        let creative = player.game_mode() == GameMode::Creative;
        let worn = player
            .inventory()
            .items
            .equipment_slot(equippable.slot)
            .stack()
            .cloned()
            .unwrap_or_default();
        let swap = player
            .inventory_mut()
            .items
            .swap_with_equipment_slot(stack, creative);
        let EquipSwap::Swapped {
            slot,
            equipped,
            dropped,
        } = swap
        else {
            return true;
        };
        // `Stats.ITEM_USED.get(inHand.getItem())`: the item that was used.
        self.award_stat(
            connection,
            StatKey::new(StatKind::Used, before.item().name()),
            1,
        );
        // `setItemSlot`: the equip sound, then the game event of a humanoid armor slot
        // (`Player.doesEmitEquipEvent`).
        let mut out = MenuOutput::default();
        plank_game::menu::on_equip_item(slot, &worn, &equipped, &mut out);
        if matches!(
            slot,
            EquipmentSlot::Feet | EquipmentSlot::Legs | EquipmentSlot::Chest | EquipmentSlot::Head
        ) && let Some(player) = self.players.get(&connection)
        {
            let event = if plank_game::menu::slot::equippable(&equipped).is_some() {
                GameEvent::EQUIP
            } else {
                GameEvent::UNEQUIP
            };
            let (pos, id) = (player.pos(), player.entity_id());
            let mut world = self.level_blocks();
            world.post_game_event(event, pos, &GameEventContext::of(EntityRef::Player(id)));
        }
        if let Some(dropped) = dropped {
            self.drop_from_player(connection, dropped, false);
        }
        self.store_hand_stack(connection, hand, stack.clone());
        self.sync_inventory_after_use(connection, placer, hand, before);
        self.detect_equipment_updates(connection);
        deliver_now(self, connection, out);
        // `InteractionResult.SUCCESS`: the client predicted the swing.
        self.swing(connection, hand, SwingSource::Client);
        true
    }

    /// M11b: `SpawnEggItem.use`: the ray over `range` stops at fluid sources; a miss passes;
    /// a type that may not spawn here (a monster on peaceful) fails; a block that is not a
    /// liquid passes; spawn protection or a player who may not build fails; otherwise the mob
    /// spawns in the liquid block for `SPAWNER_EGG` (nothing below it to move down onto) and the
    /// egg is consumed.
    fn use_spawn_egg_on_fluid(
        &mut self,
        connection: ConnectionId,
        hand: Hand,
        type_id: i32,
        placer: &Placer,
        range: f64,
    ) -> InteractionResult {
        let (from, to) = clip::hand_ray(placer, range);
        let hit = {
            let world = self.level_blocks();
            clip::clip(&world, from, to, ClipFluid::SourceOnly)
        };
        let Some(hit) = hit else {
            return InteractionResult::Pass;
        };
        let monster = u16::try_from(type_id)
            .ok()
            .and_then(plank_data::entities::entity_type)
            .is_some_and(|t| t.category == plank_data::entities::MobCategory::Monster);
        if monster && self.block_changes.context.environment.difficulty == 0 {
            return InteractionResult::Fail;
        }
        let state = self.block_state_or_void(hit.pos);
        if !matches!(
            plank_game::blocks::families::state::name(state),
            "minecraft:water" | "minecraft:lava"
        ) {
            return InteractionResult::Pass;
        }
        let protected = self
            .spawn_protection_of(connection)
            .is_some_and(|protection| protection.protects(hit.pos));
        if protected || !placer.may_build() {
            return InteractionResult::Fail;
        }
        let stack = self.hand_stack(connection, hand);
        let egg = Egg {
            stack: &stack,
            may_place_nbt: self.may_place_nbt(connection),
        };
        if self
            .spawn_from_egg_with_stack(type_id, hit.pos, false, false, egg)
            .is_none()
        {
            return InteractionResult::Fail;
        }
        self.strip_egg_data(connection, hand, type_id);
        // `SpawnEggItem.use`: the spawned mob counts the egg's use.
        let egg = stack.item().name();
        self.award_stat(connection, StatKey::new(StatKind::Used, egg), 1);
        self.consume_hand_item(connection, hand);
        let center = block_center(hit.pos);
        self.post_player_game_event(connection, GameEvent::ENTITY_PLACE, center, None);
        InteractionResult::Success(SwingSource::Client)
    }

    /// Paper filters the protected keys out of the egg's own `entity_data` when its user
    /// lacks `minecraft.nbt.place`, so the eggs left in the stack lose them too.
    pub(super) fn strip_egg_data(&mut self, connection: ConnectionId, hand: Hand, type_id: i32) {
        if self.may_place_nbt(connection) {
            return;
        }
        let mut stack = self.hand_stack(connection, hand);
        let applied = matches!(
            stack.get(ComponentType::ENTITY_DATA),
            Some(ComponentValue::EntityData(data))
                if i32::try_from(data.kind.id()) == Ok(type_id)
        );
        if applied {
            egg_config::strip_protected_data(&mut stack);
            self.store_hand_stack(connection, hand, stack);
        }
    }

    /// Whether the player holds `minecraft.nbt.place` (an operator by default), with which a
    /// spawn egg applies its operator-only entity data.
    pub(super) fn may_place_nbt(&self, connection: ConnectionId) -> bool {
        self.players
            .get(&connection)
            .is_some_and(|player| self.is_op(player.uuid()))
    }

    /// What a throw reads about the player (M10b B11, B30): the known movement, on the
    /// ground, gliding.
    fn shooter_motion(&mut self, connection: ConnectionId) -> ShooterMotion {
        let known_movement = self.known_movement_of(connection);
        self.players
            .get(&connection)
            .map_or_else(ShooterMotion::default, |player| ShooterMotion {
                known_movement,
                on_ground: player.on_ground(),
                fall_flying: player.is_fall_flying(),
                // `Entity.getY(0.5)`: half the pose's bounding-box height (an ender
                // eye spawns there).
                half_height: player.half_height(),
            })
    }

    /// `Player.getLuck`: the player's `luck` attribute (a fishing rod's reel-in adds it).
    pub(super) fn luck_of(&self, connection: ConnectionId) -> f32 {
        self.players
            .get(&connection)
            .map_or(0.0, |player| player.living().luck())
    }

    /// The level's spawn protection as it applies to the player (`isUnderSpawnProtection`).
    pub(in crate::game) fn spawn_protection_of(
        &self,
        connection: ConnectionId,
    ) -> Option<SpawnProtection> {
        let player = self.players.get(&connection)?;
        let uuid = player.uuid();
        let spawn = self.world.level_state.spawn();
        Some(SpawnProtection {
            spawn: spawn.pos,
            radius: self.settings.spawn_protection,
            any_ops: self.admin.snapshot().ops().next().is_some(),
            is_op: self.is_op(uuid),
            in_spawn_dimension: player.level() == spawn.level,
        })
    }

    /// `ItemUtils.createFilledResult`'s inventory part: a creative player's stack is added
    /// unless an equal one is there (`Inventory.contains`; what does not fit is destroyed);
    /// otherwise what does not fit is thrown from the player (`drop(stack, false, PREDICTED)`).
    /// `ItemStack.applyAfterUseComponentSideEffects`: the pre-use stack's `use_remainder`
    /// when the use lowered the count (none with infinite materials), then its
    /// `use_cooldown`.
    pub(super) fn apply_after_use_components(
        &mut self,
        connection: ConnectionId,
        before: &ItemStack,
        stack: &mut ItemStack,
    ) {
        let infinite = self
            .players
            .get(&connection)
            .is_some_and(|player| player.game_mode() == GameMode::Creative);
        if !infinite
            && stack.count() < before.count()
            && let Some(ComponentValue::UseRemainder(template)) =
                before.get(ComponentType::USE_REMAINDER)
        {
            let remainder = template.create();
            if stack.is_empty() {
                *stack = remainder;
            } else {
                self.give_after_use(
                    connection,
                    GiveItem {
                        stack: remainder,
                        unless_present: false,
                    },
                );
            }
        }
        if let Some((group, ticks)) = cooldowns::use_cooldown(before) {
            self.start_cooldown(connection, &group, ticks);
        }
    }

    pub(super) fn give_after_use(&mut self, connection: ConnectionId, give: GiveItem) {
        let Some(player) = self.players.get_mut(&connection) else {
            return;
        };
        let infinite_materials = player.game_mode() == GameMode::Creative;
        let items = &mut player.inventory_mut().items;
        let mut stack = give.stack;
        if give.unless_present {
            if !inventory_contains(items, &stack) {
                items.add(&mut stack, infinite_materials);
            }
            return;
        }
        if !items.add(&mut stack, infinite_materials) {
            self.drop_from_player(connection, stack, false);
        }
    }

    /// Whether the item's class has its own `use`, so the default consumable action never
    /// runs for it (the uses this handler runs before and after the consumable check).
    fn item_class_use(stack: &ItemStack) -> bool {
        let name = stack.item().name();
        item_use::overrides_default_use(stack)
            || plank_game::interaction::shoot::overrides_default_use(stack)
            || plank_game::interaction::bucket::has_use(stack)
            || plank_game::interaction::boat::has_use(stack)
            || matches!(
                name,
                "minecraft:glass_bottle" | "minecraft:lily_pad" | "minecraft:frogspawn"
            )
            || spawn_egg_type(stack).is_some()
    }

    /// The end of Paper's `useItem` when the held stack changed: the held slot forced when the
    /// client predicted the use, then the inventory menu's changes, sent at once.
    fn sync_inventory_after_use(
        &mut self,
        connection: ConnectionId,
        placer: &Placer,
        hand: Hand,
        before: &ItemStack,
    ) {
        let predicted = use_on::client_predicts_interaction(placer, AIR, before);
        let mut out = MenuOutput::default();
        containers::with_menus(self, connection, |menus, items, external, _| {
            if predicted {
                menus.force_held_slot(items, external, hand == Hand::Off, &mut out);
            }
            menus.broadcast_inventory_changes(items, &mut out);
        });
        if let Some(player) = self.players.get_mut(&connection) {
            deliver_to(player, &mut self.block_changes.context.events, out);
        }
    }
}

/// `Mth.wrapDegrees(float)`: into `[-180, 180)`.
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

/// `Inventory.contains(stack)`: a slot (items, armour, off hand) holds the same item with the
/// same components.
fn inventory_contains(items: &PlayerInventory, stack: &ItemStack) -> bool {
    (0..CONTAINER_SIZE).any(|index| {
        items
            .stack(index)
            .is_some_and(|held| !held.is_empty() && held.is_same_item_same_components(stack))
    })
}

#[cfg(test)]
mod tests;
