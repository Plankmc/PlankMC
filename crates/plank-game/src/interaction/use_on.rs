//! `use_item_on` and `use_item` dispatch: block use first, then the held item (BI §1.6,
//! §2.1, `ServerPlayerGameMode.useItemOn`/`useItem`).
//!
//! [`use_item_on`]:
//!
//! 1. spectators only open menus (the container hook) and do nothing else;
//! 2. unless the player sneaks with something in a hand, the clicked block reacts first:
//!    its `useItemOn` (redstone ore and note blocks through [`redstone::interact`]; sign
//!    applicators; a hanging sign item clicked under a hanging sign passes through; lecterns;
//!    a shovel douses a lit campfire; cauldrons take buckets, bottles and washing), then, for
//!    the main hand, its `useWithoutItem` (sign
//!    editor, doors, trapdoors and fence gates opened by hand, a moving piston without its
//!    block entity removed, the redstone blocks through [`redstone::interact`], and
//!    containers and other menu blocks through [`ContainerUse`]);
//! 3. otherwise the item is used on the block (`ItemStack.useOn`): adventure players need a
//!    matching `can_place_on`; block items place their block with Paper's capture and
//!    replay ([`super::place`]); items with a `block_transformer` (axes, hoes, shovels) swap
//!    the clicked block's state, also under the capture; creative players keep their count.
//!
//!    The powder snow bucket places powder snow like a block item, with its own sound
//!    (`item.bucket.empty_powder_snow`), and survival players get an empty bucket back.
//!
//! The M9b blocks and items (design D39) join each step in vanilla's order, through their
//! owners' modules: the block's `useItemOn` (`m9b_block_use_item_on`: campfire food,
//! composter items, jukebox discs, lectern books, TNT with flint and steel or a fire charge),
//! its `useWithoutItem` (`m9b_use_without_item`: the daylight detector, sweet berry and cave
//! vine harvests, the composter at level 8, the lectern's menu, the jukebox's eject, the
//! shelf's swap) and the item's `useOn` (`m9b_item_use_on`: bone meal, flint and steel, fire
//! charges). Each answers `None` for a click it does not take, and the M9 path goes on.
//! Honeycombs wax copper blocks, shears stop a plant head and cushion items are placed. A
//! main-hand click on a fence ties the player's led mobs before the held item's turn, and
//! one with a light item cycles a light block.
//!
//! A sign's click actions are read here and run by the application ([`UseReply`]).
//!
//! The M10 blocks (design D46) join the same two steps first (`m10_block_use_item_on`: TNT
//! with flint and steel or a fire charge, cakes, respawn anchors; `m10_use_without_item`:
//! cakes, beds as spawn points, respawn anchors, the dragon egg), through
//! [`crate::blocks::tnt`], [`crate::blocks::cake`], [`crate::blocks::respawn_anchor`],
//! [`crate::blocks::bed_spawn`] and [`crate::blocks::falling`].
//!
//! [`use_item_with`] handles items used without a block target: buckets
//! ([`super::bucket::use_item_with`], M9 D21), glass bottles
//! ([`super::bottle::use_item_with`]) and the items that place on water (lily pads,
//! frogspawn), which aim with the same ray trace ([`super::clip`]) as buckets.
//!
//! Containers are another package's: the app passes `plank_game::container::use_block` (or
//! anything with the [`ContainerUse`] signature) and it is asked whenever a block's
//! `useWithoutItem` would run and no family here consumed the click.

use plank_items::ItemStack;
use plank_items::components::{ComponentType, ComponentValue};
use plank_types::text::{ClickEvent, DialogRef};
use plank_types::{BlockPos, GameMode};

use super::clip::{self, ClipFluid};
use super::place::{Placed, REVERT_PLACE_FLAGS, place_block_item};
use super::place_context::{Hand, Hit, PlaceContext, Placer};
use super::rules::{SpawnProtection, within_world_border};
use crate::block_entity::{campfire, jukebox, lectern};
use crate::blocks::families::state::{self, get_bool, get_dir, name, with_bool, with_dir};
use crate::blocks::families::{self, Family, family, tier2_campfire, tier2_lectern, tier2_tools};
use crate::blocks::reactor::{AnalogKind, GrowingKind, Reactor, reactor};
use crate::blocks::sign::{self, Applicator, SignEditors};
use crate::blocks::{composter, shelf};
use crate::entity::EntityRef;
use crate::loot::random::RandomSource;
use crate::world::events::{SoundSource, WorldEvent};
use crate::world::flags::UpdateFlags;
use crate::world::game_event::{GameEvent, GameEventContext, SourceFlags, block_center};
use crate::world::{BlockWorld, Direction, relative, remove_block};
use crate::{fire, redstone};

/// Who swings the arm after a successful interaction (`InteractionResult.SwingSource`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SwingSource {
    /// Nobody.
    None,
    /// The client predicted it: the server swings for the players tracking the user.
    Client,
    /// The server swings, for the user too.
    Server,
}

/// `InteractionResult`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InteractionResult {
    /// Nothing happened; the next handler may try.
    Pass,
    /// Plank-internal: a mob kind answered `Pass` without calling its `super`
    /// (`mobInteract` returned, for example, `fedFood`'s result directly). The mob
    /// dispatcher turns it into [`InteractionResult::Pass`] without running the
    /// shared `Animal` path the plain `Pass` would trigger.
    PassNoSuper,
    /// Refused.
    Fail,
    /// The block wants the empty-hand interaction to run (`TRY_WITH_EMPTY_HAND`).
    TryWithEmptyHand,
    /// Done, with an arm swing.
    Success(SwingSource),
    /// Done, with an arm swing, without using the hand item (`SUCCESS.withoutItem`):
    /// the application must not treat the answer as an item use. The wolf's sitting
    /// toggle answers this officially; the cat's toggle and the panda's wake-up (both
    /// plain `SUCCESS` officially, with no item use on those paths) take it here too,
    /// because the application infers a plain success on food as a use.
    SuccessWithoutItem(SwingSource),
    /// Done, without a swing (`CONSUME`).
    Consume,
}

impl InteractionResult {
    /// `consumesAction`.
    pub const fn consumes_action(self) -> bool {
        matches!(
            self,
            Self::Success(_) | Self::SuccessWithoutItem(_) | Self::Consume
        )
    }

    /// The swing of a success.
    pub const fn swing(self) -> SwingSource {
        match self {
            Self::Success(source) | Self::SuccessWithoutItem(source) => source,
            _ => SwingSource::None,
        }
    }
}

/// A reply the server sends to the user directly.
#[derive(Debug, Clone, PartialEq)]
pub enum UseReply {
    /// `block_update` of the sign, then `open_sign_editor` for this side.
    OpenSignEditor {
        /// The sign.
        pos: BlockPos,
        /// The front side.
        front: bool,
    },
    /// A sign's `run_command` line: the application runs it as the user from the sign at
    /// `pos`.
    SignCommand {
        /// The sign.
        pos: BlockPos,
        /// The command, without its leading slash.
        command: String,
    },
    /// A sign's `show_dialog` line.
    ShowDialog(DialogRef),
    /// The sign has click actions but not `allow_op_features`: the red
    /// `sign.click_actions_disabled` overlay.
    SignActionsDisabled,
    /// The tool in this hand broke while used (`onEquippedItemBroken`): the break entity event
    /// goes to the user and the players tracking them.
    ItemBroke {
        /// The hand that held it.
        hand: Hand,
    },
    /// Paper's resync after a refused interaction ("fix inventory desync"): the container
    /// menu's `forceHeldSlot(hand)`, or all of its data when the client predicted the
    /// interaction (`MCUtil.clientPredictsInteraction`).
    ResyncHeldSlot {
        /// The hand used.
        hand: Hand,
        /// Send the whole container menu instead.
        all: bool,
    },
    /// A bed or a respawn anchor sets the user's spawn point at `pos` with the user's angles
    /// (`setRespawnPosition`, not forced, M10 D32): `block.minecraft.set_spawn` to the user when
    /// the position changed (and the anchor's set-spawn sound).
    SetRespawn {
        /// The bed's head or the anchor.
        pos: BlockPos,
        /// A respawn anchor (angles 0, the set-spawn sound).
        anchor: bool,
    },
    /// A message to the user: `displayClientMessage` above the hotbar when `overlay`, else in
    /// the chat (the bed's refusals, M10 D32; the debug stick's property messages).
    Message {
        /// The translation key.
        key: &'static str,
        /// The translation arguments, in order.
        args: Vec<String>,
        /// Above the hotbar.
        overlay: bool,
    },
    /// A bed the user may sleep in: the application starts the sleep at the bed's head `pos`
    /// (`ServerPlayer.startSleepInBed`'s `super` call, the sleep itself).
    StartSleep {
        /// The bed's head.
        pos: BlockPos,
    },
    /// A stack taken out of a block into the user's inventory
    /// (`Inventory.add`, dropped from the player when it does not fit: a chiseled
    /// bookshelf's book).
    GiveItem {
        /// The stack.
        stack: ItemStack,
        /// Skip it when the inventory already holds an equal stack (a creative player's
        /// filled result: `Inventory.contains`, same item and components).
        unless_present: bool,
    },
    /// The placement ran past the top of the world (`sendBuildLimitMessage`): the
    /// `build.tooHigh` overlay with this limit (a scaffolding column's end above the
    /// build height).
    TooHigh {
        /// The highest block y (`minY + height − 1`).
        limit: i32,
    },
    /// The item starts a held use (`startUsingItem`): a brush clicked on a block in
    /// view. The application starts the use with the held stack.
    StartUsing {
        /// The hand that holds the item.
        hand: Hand,
    },
    /// A block item that is also food placed nothing: `BlockItem.useOn` starts `Item.use`.
    /// The application starts eating when the player can, and the click is then consumed.
    EatHeld {
        /// The hand that holds the item.
        hand: Hand,
    },
}

/// What a use did.
#[derive(Debug, Clone, PartialEq)]
pub struct UseOutcome {
    /// The result (decides the arm swing and the build-limit overlay).
    pub result: InteractionResult,
    /// Direct replies, in order.
    pub replies: Vec<UseReply>,
}

impl UseOutcome {
    /// A result without replies.
    pub const fn of(result: InteractionResult) -> Self {
        Self {
            result,
            replies: Vec::new(),
        }
    }
}

/// The container hook: a block's `useWithoutItem` (or a spectator's `getMenuProvider`) for
/// blocks with menus. `Some(result)` when it handled the click (`Consume` or `Success`),
/// `None` for blocks it does not know. Package M's `plank_game::container::use_block` has
/// this shape: `(world, user, clicked block, its state) -> Option<InteractionResult>`.
pub type ContainerUse<'h> =
    dyn FnMut(&mut dyn BlockWorld, &Placer, BlockPos, u16) -> Option<InteractionResult> + 'h;

/// The user's side of one use: their hands, the sign editors, the level random (sound
/// pitches), the container hook, the hotbar and their luck.
pub struct UseContext<'a, 'h> {
    /// The player.
    pub placer: &'a Placer,
    /// Sign editor rights.
    pub signs: &'a mut SignEditors,
    /// The level random.
    pub random: &'a mut dyn RandomSource,
    /// Containers (package M).
    pub containers: &'a mut ContainerUse<'h>,
    /// The player's hotbar (inventory slots 0–8), which a powered shelf swaps with
    /// ([`crate::blocks::shelf::swap_hotbar`]); `None` when the caller cannot lend it, the
    /// powered shelf then only consumes the click.
    pub hotbar: Option<&'a mut [ItemStack; 9]>,
    /// Whether the player glides (`isFallFlying`): a firework rocket's `useOn` then passes, so
    /// the `use` that follows attaches the rocket.
    pub fall_flying: bool,
    /// The player's `luck` attribute (`Player.getLuck`): a vault's key roll reads it.
    pub luck: f32,
}

/// The game event context of the player using an item: the source with the spectator and
/// sneaking facts listeners filter on.
pub(super) fn player_event_context(placer: &Placer) -> GameEventContext {
    GameEventContext::of(EntityRef::Player(placer.entity_id)).with_flags(SourceFlags {
        spectator: placer.mode == GameMode::Spectator,
        stepping_carefully: placer.secondary_use,
        dampens_vibrations: false,
    })
}

/// `ServerPlayerGameMode.useItemOn` (see the module documentation). `stack` is the stack in
/// `hand` and is changed in place (consumed items, worn tools); `other_hand` is the stack in
/// the other hand.
pub fn use_item_on(
    world: &mut dyn BlockWorld,
    context: &mut UseContext<'_, '_>,
    hand: Hand,
    stack: &mut ItemStack,
    other_hand: &ItemStack,
    hit: Hit,
) -> UseOutcome {
    use_item_on_with(world, context, hand, stack, other_hand, hit, false).0
}

/// [`use_item_on`] with `on_cooldown`: the held stack is cooling down, so `ItemStack.useOn`
/// is skipped (the block's own use still runs), as `ServerPlayerGameMode.useItemOn` does.
/// Returns the outcome and whether the item's `useOn` ran.
pub fn use_item_on_with(
    world: &mut dyn BlockWorld,
    context: &mut UseContext<'_, '_>,
    hand: Hand,
    stack: &mut ItemStack,
    other_hand: &ItemStack,
    hit: Hit,
    on_cooldown: bool,
) -> (UseOutcome, bool) {
    let placer = context.placer;
    let pos = hit.pos;
    let state = world.state(pos);
    if placer.mode == GameMode::Spectator {
        let result = (context.containers)(world, placer, pos, state);
        if result.is_none() && !is_portal(state) {
            // Paper: a spectator's click on a block without a menu is an interaction
            // cancelled for the block: the held slot is resent and the click counts as a
            // (predicted) success.
            return (
                UseOutcome {
                    result: InteractionResult::Success(SwingSource::Client),
                    replies: vec![UseReply::ResyncHeldSlot {
                        hand,
                        all: client_predicts_interaction(placer, state, stack),
                    }],
                },
                false,
            );
        }
        return (
            UseOutcome::of(if result.is_some_and(InteractionResult::consumes_action) {
                InteractionResult::Consume
            } else {
                InteractionResult::Pass
            }),
            false,
        );
    }
    let something_in_hands = !stack.is_empty() || !other_hand.is_empty();
    let original = stack.clone();
    let suppress_block = placer.secondary_use && something_in_hands;
    // What a block that did not take the click still left to do (a sign's commands ahead
    // of a cancelled one).
    let mut carried = Vec::new();
    if !suppress_block {
        let outcome = if hand == Hand::Main
            && crate::blocks::respawn_anchor::leaves_to_off_hand(state, other_hand)
        {
            UseOutcome::of(InteractionResult::Pass)
        } else {
            block_use_item_on(world, context, hand, stack, state, hit)
        };
        let result = outcome.result;
        if result.consumes_action() {
            world
                .context()
                .award
                .item_used_on_block(placer.entity_id, pos, state, &original);
            return (outcome, false);
        }
        if result == InteractionResult::TryWithEmptyHand && hand == Hand::Main {
            let outcome = block_use_without_item(world, context, state, hit);
            if outcome.result.consumes_action() {
                return (outcome, false);
            }
            carried = outcome.replies;
        }
    }
    if stack.is_empty() || on_cooldown {
        let outcome = UseOutcome {
            result: InteractionResult::Pass,
            replies: carried,
        };
        return (outcome, false);
    }
    let before = stack.clone();
    let mut used = item_use_on(world, context, hand, stack, other_hand, hit);
    if !carried.is_empty() {
        carried.append(&mut used.replies);
        used.replies = carried;
    }
    if placer.infinite_materials() {
        // `hasInfiniteMaterials`: the count is restored after the use.
        *stack = before.copy_with_count(before.count());
    }
    if used.result.consumes_action() {
        world
            .context()
            .award
            .item_used_on_block(placer.entity_id, pos, state, &original);
    }
    // `ItemStack.useOn`: the item used, when the use succeeded.
    if matches!(used.result, InteractionResult::Success(_)) {
        world.context().award.award(
            placer.entity_id,
            crate::stat::StatKind::Used,
            before.item().name(),
            1,
        );
    }
    (used, true)
}

/// `ItemStack.useOn` with Paper's capture: the adventure-mode `can_place_on` check, then the
/// item's `useOn`: block items place their block (`BlockItem.useOn`), and an item with a
/// `block_transformer` (axes, hoes, shovels) transforms the clicked block when that did not
/// consume the click (`Item.useOn`, [`tier2_tools::transform_block`]).
fn item_use_on(
    world: &mut dyn BlockWorld,
    context: &mut UseContext<'_, '_>,
    hand: Hand,
    stack: &mut ItemStack,
    other_hand: &ItemStack,
    hit: Hit,
) -> UseOutcome {
    let placer = context.placer;
    if !placer.may_build() && !can_place_on(stack, world.as_dyn(), hit.pos) {
        return UseOutcome::of(InteractionResult::Pass);
    }
    if let Some(outcome) = m9b_item_use_on(world, context, hand, stack, hit) {
        return outcome;
    }
    // `HoneycombItem.useOn`: waxes a copper block.
    if stack.item().name() == "minecraft:honeycomb"
        && let Some(outcome) = tier2_tools::wax_block(world, placer, hand, stack, hit.pos)
    {
        return outcome;
    }
    // M11d LD: a lead on a fence ties the player's mobs to a knot there.
    if super::lead::is_lead(stack)
        && let Some(outcome) = super::lead::use_on(world, placer, hit.pos)
    {
        return outcome;
    }
    // `CompassItem.useOn`: a compass clicked on a lodestone locks onto it.
    if let Some(outcome) = super::compass::use_on(world, context, stack, hit) {
        return outcome;
    }
    let powder_snow_bucket = stack.item().name() == "minecraft:powder_snow_bucket";
    let events_before = world.context_ref().events.events().len();
    let Placed {
        result,
        replies,
        refused,
    } = place_block_item(world, placer, hand, stack, hit, context.signs, true);
    if result.consumes_action() {
        if powder_snow_bucket {
            solid_bucket_placed(world, placer, stack, events_before);
        }
        return UseOutcome { result, replies };
    }
    if let Some(transformed) =
        tier2_tools::transform_block(world, placer, context.random, hand, stack, other_hand, hit)
    {
        return transformed;
    }
    // `BlockItem.useOn`: nothing placed by the block rules and nothing else done, a
    // consumable is used. A placement `block.place` refused had succeeded there.
    let mut replies = replies;
    if !refused
        && super::place::block_of_item(stack).is_some()
        && super::consume::consumable(stack).is_some()
    {
        replies.push(UseReply::EatHeld { hand });
    }
    UseOutcome { result, replies }
}

/// The `useOn` of the M9b items (D39): bone meal ([`super::bone_meal::use_on`]), flint and
/// steel and fire charges ([`fire::starter::use_on`]), and M10b's firework rockets
/// ([`super::shoot::use_on`], B30); `None` for other items or when nothing was done.
fn m9b_item_use_on(
    world: &mut dyn BlockWorld,
    context: &mut UseContext<'_, '_>,
    hand: Hand,
    stack: &mut ItemStack,
    hit: Hit,
) -> Option<UseOutcome> {
    // `DebugStickItem.useOn`: a right-click selects the block's next property (the
    // previous one when sneaking). Without game-master rights it fails.
    if stack.item().name() == "minecraft:debug_stick" {
        let placer = context.placer;
        let state = world.state(hit.pos);
        let done = super::debug_stick::handle_interaction(
            world,
            stack,
            super::debug_stick::Click {
                pos: hit.pos,
                state,
                cycle: true,
                backward: placer.secondary_use,
            },
            super::rules::can_use_game_master_blocks(placer.mode, placer.op_level),
        );
        return Some(UseOutcome {
            result: if done.handled {
                // `InteractionResult.SUCCESS` is client-predicted.
                InteractionResult::Success(SwingSource::Client)
            } else {
                InteractionResult::Fail
            },
            replies: match done.message {
                Some((key, args)) => vec![UseReply::Message {
                    key,
                    args,
                    overlay: true,
                }],
                None => Vec::new(),
            },
        });
    }
    match stack.item().name() {
        "minecraft:bone_meal" => super::bone_meal::use_on(world, context, hand, stack, hit),
        "minecraft:potion" => super::potion::use_on(world, context, hand, stack, hit),
        "minecraft:shears" => {
            tier2_tools::stop_plant_head(world, context.placer, context.random, hand, stack, hit)
        }
        name if name.ends_with("_cushion") => {
            crate::entity::static_entity::cushion::use_item(world, context.placer, hand, stack, hit)
        }
        "minecraft:flint_and_steel" | "minecraft:fire_charge" => {
            fire::starter::use_on(world, context, hand, stack, hit)
        }
        "minecraft:firework_rocket" => super::shoot::use_on(world, context, hand, stack, hit),
        // `EnderEyeItem.useOn`: an eye into an empty end portal frame.
        "minecraft:ender_eye" => super::ender_eye::use_on(world, context.placer, hand, stack, hit),
        // `BrushItem.useOn`: always consumes; the held use starts only when the
        // view ray finds a block (the application's `start_brushing`).
        "minecraft:brush" => {
            // `BrushItem.useOn` starts the use only when the view ray (over the player's
            // `block_interaction_range`, with pickable entities stopping it) finds a block.
            let range = world
                .players()
                .iter()
                .find(|player| player.entity_id == context.placer.entity_id)
                .map_or(
                    if context.placer.infinite_materials() {
                        5.0
                    } else {
                        4.5
                    },
                    |player| player.block_interaction_range,
                );
            let found =
                crate::block_entity::brushable::brush_hit(world.as_dyn(), context.placer, range)
                    .is_some();
            Some(UseOutcome {
                result: InteractionResult::Consume,
                replies: if found {
                    vec![UseReply::StartUsing { hand }]
                } else {
                    Vec::new()
                },
            })
        }
        // v1.0: item frames, paintings and armor stands.
        "minecraft:item_frame"
        | "minecraft:glow_item_frame"
        | "minecraft:painting"
        | "minecraft:armor_stand" => {
            crate::entity::static_entity::place::use_on(world, context.placer, hand, stack, hit)
        }
        _ if crate::entity::vehicle::record::MinecartKind::of_item(stack.item().name())
            .is_some() =>
        {
            minecart_item_use_on(world, context.placer, stack, hit)
        }
        _ => None,
    }
}

/// `MinecartItem.useOn`: a minecart item clicked on a rail spawns its cart at the rail's
/// centre (0.0625 above it, half a block more on a slope), posts `entity_place` at the rail
/// with the state under it, and is used; on anything else the use fails. In creative the count is restored by [`use_item_on`].
#[allow(
    clippy::unnecessary_wraps,
    reason = "the caller's dispatch is by item name; the outcome is always produced here"
)]
fn minecart_item_use_on(
    world: &mut dyn BlockWorld,
    placer: &Placer,
    stack: &mut ItemStack,
    hit: Hit,
) -> Option<UseOutcome> {
    let state = world.state(hit.pos);
    if !crate::blocks::is_rail(state) {
        return Some(UseOutcome::of(InteractionResult::Fail));
    }
    // 26.4: the cart's type is the stack's `entity_data` type; absent or not a minecart fails.
    let Some(kind) = crate::entity::vehicle::VehicleKind::minecart_of_stack(stack) else {
        return Some(UseOutcome::of(InteractionResult::Fail));
    };
    let offset = if crate::rail::state::shape(state).is_slope() {
        0.5
    } else {
        0.0
    };
    let pos = plank_types::Vec3::new(
        f64::from(hit.pos.x) + 0.5,
        f64::from(hit.pos.y) + 0.0625 + offset,
        f64::from(hit.pos.z) + 0.5,
    );
    let added = crate::entity::vehicle::minecart::spawn_from_stack(
        world,
        kind,
        pos,
        plank_types::Vec3::ZERO,
        stack,
    );
    if added.is_some() {
        let below = world.state(relative(hit.pos, Direction::Down));
        let context = player_event_context(placer).with_state(below);
        world.post_game_event(GameEvent::ENTITY_PLACE, block_center(hit.pos), &context);
    }
    stack.shrink(1);
    Some(UseOutcome::of(InteractionResult::Success(
        SwingSource::Client,
    )))
}

/// `SolidBucketItem.useOn` after its block was placed: Paper's replay played the item's place
/// sound (`getPlaceSound` is `item.bucket.empty_powder_snow`, with the placed block's volume
/// and pitch), so the block sound [`place_block_item`] pushed after `events_before` takes its
/// id; then the hand holds `getEmptySuccessItem`: one empty bucket in survival (the rest of
/// a larger stack would be lost, like vanilla's), the stack itself in creative.
fn solid_bucket_placed(
    world: &mut dyn BlockWorld,
    placer: &Placer,
    stack: &mut ItemStack,
    events_before: usize,
) {
    if let Some(bucket_sound) = sign::sound_id("minecraft:item.bucket.empty_powder_snow") {
        let events = &mut world.context().events;
        let mut all: Vec<WorldEvent> = events.drain().collect();
        let place_sound = all.iter_mut().skip(events_before).rev().find(|event| {
            matches!(event, WorldEvent::Sound { except, .. } if *except == Some(placer.entity_id))
        });
        if let Some(WorldEvent::Sound { sound, .. }) = place_sound {
            *sound = bucket_sound;
        }
        for event in all {
            events.push(event);
        }
    }
    if !placer.infinite_materials()
        && let Some(bucket) = plank_items::ItemId::from_name("minecraft:bucket")
    {
        *stack = ItemStack::of(bucket, 1);
    }
}

/// `ItemStack.canPlaceOnBlockInAdventureMode`.
pub fn can_place_on(stack: &ItemStack, world: &dyn BlockWorld, pos: BlockPos) -> bool {
    match stack.get(ComponentType::CAN_PLACE_ON) {
        Some(ComponentValue::AdventurePredicate(predicate)) => {
            super::rules::adventure_matches(predicate, world, pos)
        }
        _ => false,
    }
}

/// The clicked block's `useItemOn`: sign applicators, lecterns
/// ([`tier2_lectern::use_item_on`]) and campfires doused by a shovel
/// ([`tier2_campfire::use_item_on`]); everything else asks for the empty-hand interaction.
fn block_use_item_on(
    world: &mut dyn BlockWorld,
    context: &mut UseContext<'_, '_>,
    hand: Hand,
    stack: &mut ItemStack,
    state: u16,
    hit: Hit,
) -> UseOutcome {
    // Paper: a light block takes a click only from a light item that may be used there.
    if name(state) == "minecraft:light" {
        let against = relative(hit.pos, hit.face.opposite());
        let holds_light = stack.item().name() == "minecraft:light"
            && (context.placer.may_build() || can_place_on(stack, world.as_dyn(), against));
        return UseOutcome::of(if holds_light {
            InteractionResult::TryWithEmptyHand
        } else {
            InteractionResult::Pass
        });
    }
    if let Some(outcome) = redstone::interact::use_item_on(world, context, hand, stack, state, hit)
    {
        return outcome;
    }
    // A vault takes a key while active (its state machine ejects the reward); without
    // its block entity the click asks for the empty hand, as in vanilla.
    if state::name(state) == "minecraft:vault" {
        let vault_state = crate::block_entity::vault::VaultState::of(state);
        if !stack.is_empty() && vault_state == crate::block_entity::vault::VaultState::Active {
            if world.block_entity(hit.pos).is_none() {
                return UseOutcome::of(InteractionResult::TryWithEmptyHand);
            }
            let placer = context.placer;
            crate::block_entity::vault::try_insert_key(
                world,
                hit.pos,
                placer.entity_id,
                placer.uuid,
                context.luck,
                placer.infinite_materials(),
                stack,
            );
            return UseOutcome::of(InteractionResult::Success(SwingSource::Server));
        }
        return UseOutcome::of(InteractionResult::TryWithEmptyHand);
    }
    // Cauldrons: buckets, bottles and washing by hand (`CauldronInteractions`).
    if let Some(outcome) = crate::blocks::cauldron::use_item_on(world, context, stack, state, hit) {
        return outcome;
    }
    if let Some(outcome) = m10_block_use_item_on(world, context, hand, stack, state, hit) {
        return outcome;
    }
    if let Some(outcome) = m9b_block_use_item_on(world, context, hand, stack, state, hit) {
        return outcome;
    }
    // M11d BE: a full beehive's shears and bottle harvest.
    if let Some(outcome) =
        crate::blocks::beehive::use_item_on(world, context, hand, stack, state, hit)
    {
        return outcome;
    }
    // Shears carve a pumpkin (`PumpkinBlock.useItemOn`).
    if let Some(outcome) =
        crate::blocks::pumpkin::use_item_on(world, context, hand, stack, state, hit)
    {
        return outcome;
    }
    // An empty hand puts out a lit candle (`CandleBlock.useItemOn`).
    if let Some(outcome) = crate::blocks::candle::use_item_on(world, context, stack, state, hit) {
        return outcome;
    }
    // M11d CG: a copper golem statue's pose cycle and the axe that gives the golem back.
    if let Some(outcome) =
        crate::blocks::golem_statue::use_item_on(world, context, hand, stack, state, hit)
    {
        return outcome;
    }
    match family(state) {
        Family::Lectern => {
            return UseOutcome::of(tier2_lectern::use_item_on(state, hand, stack));
        }
        Family::Campfire => {
            let placer = context.placer;
            return tier2_campfire::use_item_on(
                world,
                placer,
                context.random,
                hand,
                stack,
                state,
                hit.pos,
            )
            .unwrap_or(UseOutcome::of(InteractionResult::TryWithEmptyHand));
        }
        _ => {}
    }
    sign_use_item_on(world, context, stack, state, hit)
}

/// The `useItemOn` of the M9b blocks (D39): campfire food, composter items, jukebox discs,
/// lectern books and TNT with flint and steel or a fire charge; `None` for other blocks or a
/// click they do not take.
fn m9b_block_use_item_on(
    world: &mut dyn BlockWorld,
    context: &mut UseContext<'_, '_>,
    hand: Hand,
    stack: &mut ItemStack,
    state: u16,
    hit: Hit,
) -> Option<UseOutcome> {
    // The empty flower pot first: its useItemOn is not a reactor, and a pottable block
    // item fills it instead of being placed.
    if let Some(outcome) = crate::blocks::flower_pot::use_item_on(world, context, stack, state, hit)
    {
        return Some(outcome);
    }
    match reactor(state) {
        Reactor::Campfire => campfire::use_item_on(world, context, hand, stack, state, hit),
        Reactor::Composter => composter::use_item_on(world, context, hand, stack, state, hit),
        Reactor::Jukebox => jukebox::use_item_on(world, context, hand, stack, state, hit),
        Reactor::Lectern => lectern::use_item_on(world, context, hand, stack, state, hit),
        Reactor::SweetBerry => crate::growth::berries::use_item_on(stack, state),
        Reactor::Shelf => {
            crate::blocks::shelf::use_item_on(world, context, hand, stack, state, hit)
        }
        Reactor::Analog(AnalogKind::ChiseledBookshelf) => {
            crate::blocks::bookshelf::use_item_on(world, context, hand, stack, state, hit)
        }
        Reactor::Analog(AnalogKind::DecoratedPot) => {
            crate::blocks::decorated_pot::use_item_on(world, context, hand, stack, state, hit)
        }
        _ => None,
    }
}

/// The `useItemOn` of the M10 blocks (design D46): TNT with flint and steel or a fire charge,
/// cakes and candle cakes, respawn anchors; `None` for other blocks or a click they do not
/// take.
fn m10_block_use_item_on(
    world: &mut dyn BlockWorld,
    context: &mut UseContext<'_, '_>,
    hand: Hand,
    stack: &mut ItemStack,
    state: u16,
    hit: Hit,
) -> Option<UseOutcome> {
    use crate::blocks::{cake, respawn_anchor, tnt};
    match reactor(state) {
        Reactor::Tnt
            if matches!(
                stack.item().name(),
                "minecraft:flint_and_steel" | "minecraft:fire_charge"
            ) =>
        {
            tnt::use_item_on(world, context, hand, stack, state, hit)
        }
        Reactor::Cake => cake::use_item_on(world, context, hand, stack, state, hit),
        Reactor::RespawnAnchor => {
            respawn_anchor::use_item_on(world, context, hand, stack, state, hit)
        }
        _ => None,
    }
}

/// The `useWithoutItem` of the M10 blocks (design D46): cakes, beds as spawn points, respawn
/// anchors and the dragon egg; `None` for other blocks or a click they do not take.
fn m10_use_without_item(
    world: &mut dyn BlockWorld,
    context: &mut UseContext<'_, '_>,
    state: u16,
    hit: Hit,
) -> Option<UseOutcome> {
    use crate::blocks::reactor::FallingKind;
    use crate::blocks::{bed_spawn, cake, falling, respawn_anchor};
    match reactor(state) {
        Reactor::Cake => cake::use_without_item(world, context, state, hit),
        Reactor::RespawnAnchor => respawn_anchor::use_without_item(world, context, state, hit),
        Reactor::Falling(FallingKind::DragonEgg) => {
            falling::dragon_egg_use(world, context, state, hit)
        }
        _ if family(state) == Family::Bed => {
            bed_spawn::use_without_item(world, context, state, hit)
        }
        _ => None,
    }
}

/// `SignBlock.useItemOn`: applicators (dyes, glow and ink sacs, honeycomb), then the
/// side's click actions; a hanging sign item clicked under a ceiling hanging sign passes
/// through.
fn sign_use_item_on(
    world: &mut dyn BlockWorld,
    context: &mut UseContext<'_, '_>,
    stack: &mut ItemStack,
    state: u16,
    hit: Hit,
) -> UseOutcome {
    let empty_hand = || UseOutcome::of(InteractionResult::TryWithEmptyHand);
    if !sign::is_sign(state) {
        return empty_hand();
    }
    let pos = hit.pos;
    let Some(entity) = world.block_entity(pos) else {
        return UseOutcome::of(InteractionResult::Pass);
    };
    let placer = context.placer;
    // A hanging sign item clicked under a ceiling hanging sign places below it.
    if family(state) == Family::CeilingHangingSign
        && hit.face == Direction::Down
        && super::place::block_of_item(stack).is_some_and(|b| {
            matches!(
                family(b),
                Family::CeilingHangingSign | Family::WallHangingSign
            )
        })
    {
        return UseOutcome::of(InteractionResult::Pass);
    }
    let applicator = Applicator::of_item(stack.item().name()).filter(|_| !stack.is_empty());
    let Some(applicator) = applicator.filter(|_| placer.may_build()) else {
        return empty_hand();
    };
    if sign::is_waxed(&entity.nbt) || context.signs.other_is_editing(pos, placer.uuid) {
        return empty_hand();
    }
    let front = sign::is_facing_front(state, pos, placer.feet);
    if !sign::apply(world, pos, front, applicator) {
        return empty_hand();
    }
    let mut outcome = UseOutcome::of(InteractionResult::Success(SwingSource::Client));
    run_click_actions(world.as_dyn(), placer, pos, front, &mut outcome.replies);
    // `SignBlock.useItemOn` after a successful apply: the item-used statistic, then
    // `block_change` at the sign with the player and the sign's state (this handler
    // returns before the shared award below, so it awards here, once).
    world.context().award.award(
        placer.entity_id,
        crate::stat::StatKind::Used,
        stack.item().name(),
        1,
    );
    world.post_game_event(
        crate::world::game_event::GameEvent::BLOCK_CHANGE,
        crate::world::game_event::block_center(pos),
        &crate::world::game_event::GameEventContext::of_entity_and_state(
            crate::entity::EntityRef::Player(placer.entity_id),
            state,
        ),
    );
    if !placer.infinite_materials() {
        stack.shrink(1);
    }
    outcome
}

/// `SignBlockEntity.executeClickCommandsIfPresent` for one side: the replies that run each
/// line's click action, in order, or the refusal when the sign has no op features. Whether
/// the side had any action; `false` as soon as a command is cancelled.
fn run_click_actions(
    world: &dyn BlockWorld,
    placer: &Placer,
    pos: BlockPos,
    front: bool,
    replies: &mut Vec<UseReply>,
) -> bool {
    let Some(entity) = world.block_entity(pos) else {
        return false;
    };
    let allowed = sign::allows_op_features(&entity.nbt);
    let mut any = false;
    for event in sign::click_events(&entity.nbt, front) {
        match event {
            ClickEvent::RunCommand(command) => {
                if allowed {
                    let Some(command) = sign_command(world, placer, &command) else {
                        return false;
                    };
                    replies.push(UseReply::SignCommand { pos, command });
                }
            }
            ClickEvent::ShowDialog(dialog) => {
                if allowed {
                    replies.push(UseReply::ShowDialog(dialog));
                }
            }
            ClickEvent::Custom { id, payload } => {
                if allowed {
                    tracing::debug!("Received custom click action {id} with payload {payload:?}");
                }
            }
            _ => continue,
        }
        any = true;
    }
    if any && !allowed {
        replies.push(UseReply::SignActionsDisabled);
    }
    any
}

/// Paper's `PlayerSignCommandPreprocessEvent`, a `PlayerCommandPreprocessEvent`: the line
/// to run, `None` when cancelled.
fn sign_command(world: &dyn BlockWorld, placer: &Placer, command: &str) -> Option<String> {
    let command = command.strip_prefix('/').unwrap_or(command).to_owned();
    let event = crate::hooks::Command {
        player: placer.player(),
        command: command.clone(),
    };
    let context = world.context_ref();
    let scope = context.hook_scope();
    match context.hooks.ask(|hooks| hooks.command(scope, &event)) {
        crate::hooks::Decision::Allow => Some(command),
        crate::hooks::Decision::Modify(changed) => Some(changed),
        crate::hooks::Decision::Cancel => None,
    }
}

/// The clicked block's `useWithoutItem`.
fn block_use_without_item(
    world: &mut dyn BlockWorld,
    context: &mut UseContext<'_, '_>,
    state: u16,
    hit: Hit,
) -> UseOutcome {
    let placer = context.placer;
    let pos = hit.pos;
    match family(state) {
        Family::StandingSign
        | Family::WallSign
        | Family::CeilingHangingSign
        | Family::WallHangingSign => {
            sign_use_without_item(world, context.signs, placer, state, pos)
        }
        Family::Door | Family::Trapdoor | Family::FenceGate => {
            UseOutcome::of(toggle_open(world, context, state, pos))
        }
        Family::MovingPiston => UseOutcome::of(moving_piston_use(world, pos)),
        _ if name(state) == "minecraft:light" => {
            UseOutcome::of(light_use(world, placer, state, pos))
        }
        _ => {
            // `FenceBlock.useWithoutItem`: the player's leashed mobs are tied to the fence,
            // whatever the hand holds.
            if let Some(outcome) = super::lead::use_on(world, placer, pos) {
                return outcome;
            }
            if let Some(outcome) =
                crate::blocks::flower_pot::use_without_item(world, context, state, hit)
            {
                return outcome;
            }
            if let Some(outcome) = redstone::interact::use_without_item(world, context, state, hit)
            {
                return outcome;
            }
            if let Some(outcome) = m10_use_without_item(world, context, state, hit) {
                return outcome;
            }
            if let Some(outcome) = m9b_use_without_item(world, context, state, hit) {
                return outcome;
            }
            UseOutcome::of(
                (context.containers)(world, placer, pos, state).unwrap_or(InteractionResult::Pass),
            )
        }
    }
}

/// The `useWithoutItem` of the M9b blocks (D39): the daylight detector, the sweet berry and
/// cave vine harvests, the composter at level 8, the lectern's menu, the jukebox's eject and
/// the shelf's swap; `None` for other blocks or a click they do not take.
fn m9b_use_without_item(
    world: &mut dyn BlockWorld,
    context: &mut UseContext<'_, '_>,
    state: u16,
    hit: Hit,
) -> Option<UseOutcome> {
    use crate::growth::{berries, growing};
    match reactor(state) {
        Reactor::DaylightDetector => {
            redstone::daylight::use_without_item(world, context, state, hit)
        }
        Reactor::SweetBerry => berries::use_without_item(world, context, state, hit),
        Reactor::GrowingHead(GrowingKind::CaveVines)
        | Reactor::GrowingBody(GrowingKind::CaveVines) => {
            growing::use_without_item(world, context, state, hit)
        }
        Reactor::Composter => composter::use_without_item(world, context, state, hit),
        Reactor::Lectern => lectern::use_without_item(world, context, state, hit),
        Reactor::Jukebox => jukebox::use_without_item(world, context, state, hit),
        Reactor::Shelf => shelf::use_without_item(world, context, state, hit),
        Reactor::Analog(AnalogKind::ChiseledBookshelf) => {
            crate::blocks::bookshelf::use_without_item(world, context, state, hit)
        }
        Reactor::Analog(AnalogKind::DecoratedPot) => {
            crate::blocks::decorated_pot::use_without_item(world, context, state, hit)
        }
        _ => None,
    }
}

/// `MovingPistonBlock.useWithoutItem`: a moving piston without its block entity (left by an
/// edited save or a command) is removed (`removeBlock`: air, flags 3) and the click is
/// consumed; one with its block entity passes.
fn moving_piston_use(world: &mut dyn BlockWorld, pos: BlockPos) -> InteractionResult {
    if world.block_entity(pos).is_some() {
        return InteractionResult::Pass;
    }
    remove_block(world, pos, false);
    InteractionResult::Consume
}

/// `LightBlock.useWithoutItem`: a game master steps the level (15 wraps to 0); anyone else
/// consumes the click.
fn light_use(
    world: &mut dyn BlockWorld,
    placer: &Placer,
    state: u16,
    pos: BlockPos,
) -> InteractionResult {
    if !super::rules::can_use_game_master_blocks(placer.mode, placer.op_level) {
        return InteractionResult::Consume;
    }
    let level = state::get_int(state, "level").unwrap_or(15);
    let next = state::with_int(state, "level", (level + 1) % 16);
    world.set_block_default(pos, next, UpdateFlags::CLIENTS);
    InteractionResult::Success(SwingSource::Server)
}

/// `SignBlock.useWithoutItem`: the side's click actions run; a waxed sign then plays its
/// refusal sound; a side without actions opens the editor when nobody else edits it, the
/// player may build and it holds only plain text.
fn sign_use_without_item(
    world: &mut dyn BlockWorld,
    signs: &mut SignEditors,
    placer: &Placer,
    state: u16,
    pos: BlockPos,
) -> UseOutcome {
    let Some(entity) = world.block_entity(pos) else {
        return UseOutcome::of(InteractionResult::Pass);
    };
    let front = sign::is_facing_front(state, pos, placer.feet);
    let waxed = sign::is_waxed(&entity.nbt);
    let editable = sign::has_editable_text(&sign::text(&entity.nbt, front));
    let mut outcome = UseOutcome::of(InteractionResult::Success(SwingSource::Server));
    let ran = run_click_actions(world.as_dyn(), placer, pos, front, &mut outcome.replies);
    if waxed {
        sign::play_block_sound(world, pos, sign::waxed_fail_sound(state));
    } else if !ran {
        if !signs.other_is_editing(pos, placer.uuid) && placer.may_build() && editable {
            signs.allow(pos, placer.uuid);
            outcome
                .replies
                .push(UseReply::OpenSignEditor { pos, front });
        } else {
            outcome.result = InteractionResult::Pass;
        }
    }
    outcome
}

/// `useWithoutItem` of doors, trapdoors and fence gates: opened or closed by hand (iron
/// doors and trapdoors refuse), with their sound for everyone but the player.
fn toggle_open(
    world: &mut dyn BlockWorld,
    context: &mut UseContext<'_, '_>,
    state: u16,
    pos: BlockPos,
) -> InteractionResult {
    let block = name(state);
    if matches!(block, "minecraft:iron_door" | "minecraft:iron_trapdoor") {
        return InteractionResult::Pass;
    }
    let placer = context.placer;
    let open = !get_bool(state, "open");
    let (new_state, flags) = match family(state) {
        Family::FenceGate => {
            let mut s = state;
            if open {
                let direction = placer.direction();
                if get_dir(s, "facing") == Some(direction.opposite()) {
                    s = with_dir(s, "facing", direction);
                }
            }
            (with_bool(s, "open", open), UpdateFlags(10))
        }
        Family::Door => (with_bool(state, "open", open), UpdateFlags(10)),
        _ => (with_bool(state, "open", open), UpdateFlags::CLIENTS),
    };
    world.set_block_default(pos, new_state, flags);
    if family(state) == Family::Trapdoor && families::waterlogged(new_state) {
        families::schedule_water_tick(world, pos);
    }
    let pitch = context.random.next_float() * 0.1 + 0.9;
    if let Some(sound) = sign::sound_id(&redstone::openable::toggle_sound(state, open)) {
        world.context().events.push(WorldEvent::Sound {
            sound,
            source: SoundSource::Blocks,
            pos: [
                f64::from(pos.x) + 0.5,
                f64::from(pos.y) + 0.5,
                f64::from(pos.z) + 0.5,
            ],
            volume: 1.0,
            pitch,
            except: Some(placer.entity_id),
        });
    }
    let event = if open {
        GameEvent::BLOCK_OPEN
    } else {
        GameEvent::BLOCK_CLOSE
    };
    world.post_game_event(
        event,
        block_center(pos),
        &GameEventContext::of(EntityRef::Player(placer.entity_id)),
    );
    InteractionResult::Success(SwingSource::Client)
}

/// What `useItem` needs besides the player and the hand, and what it hands back to the
/// application (M9 design D21).
#[derive(Debug, Clone, PartialEq)]
pub struct ItemUse {
    /// The player's `block_interaction_range` (4.5, 5 in creative mode).
    pub range: f64,
    /// The spawn protection `level.mayInteract` applies; `None` protects nothing.
    pub protection: Option<SpawnProtection>,
    /// Out: a stack `ItemUtils.createFilledResult` puts into the player's inventory.
    pub give: Option<GiveItem>,
    /// What a throw reads about the thrower beyond the placer (M10b B11, B30; filled by the
    /// application for `use_item`).
    pub shooter: super::shoot::ShooterMotion,
    /// The player's `luck` attribute (`Player.getLuck`; filled by the application for
    /// `use_item`): a fishing rod's reel-in adds it to the hook's luck.
    pub luck: f32,
    /// Out: Paper's bucket event refused the cell the content was going to.
    pub event_refused: bool,
}

impl ItemUse {
    /// A use with `range` and no spawn protection.
    pub const fn new(range: f64) -> Self {
        Self {
            range,
            protection: None,
            give: None,
            shooter: super::shoot::ShooterMotion {
                known_movement: plank_types::Vec3::ZERO,
                on_ground: false,
                fall_flying: false,
                half_height: super::shoot::DEFAULT_HALF_HEIGHT,
            },
            luck: 0.0,
            event_refused: false,
        }
    }
}

/// A stack for the player's inventory (`Inventory.add`; dropped by the player when it does not
/// fit, `player.drop(stack, false, PREDICTED)`: the arm swings for the others only).
#[derive(Debug, Clone, PartialEq)]
pub struct GiveItem {
    /// The stack.
    pub stack: ItemStack,
    /// Skip it when the inventory already holds an equal stack (a creative player's filled
    /// bucket: `Inventory.contains`, same item and components).
    pub unless_present: bool,
}

/// `ServerLevel.mayInteract(player, pos)`: `pos` is not spawn protected for the player and lies
/// inside the world border.
pub fn may_interact(
    protection: Option<&SpawnProtection>,
    border: &crate::world::WorldBorder,
    pos: BlockPos,
) -> bool {
    protection.is_none_or(|p| !p.protects(pos)) && within_world_border(border, pos)
}

/// Paper's `canBuild`, which its place and bucket events ask of every cell a player puts
/// something into: [`may_interact`] with the spawn protection of the player `player` as the
/// level knows it.
pub fn can_build(world: &dyn BlockWorld, player: i32, pos: BlockPos) -> bool {
    let protection = world
        .players()
        .iter()
        .find(|facts| facts.entity_id == player)
        .and_then(|facts| facts.spawn_protection);
    may_interact(protection.as_ref(), &world.world_border(), pos)
}

/// [`use_item_with`] with no spawn protection.
pub fn use_item(
    world: &mut dyn BlockWorld,
    context: &mut UseContext<'_, '_>,
    hand: Hand,
    stack: &mut ItemStack,
    range: f64,
) -> UseOutcome {
    use_item_with(world, context, hand, stack, &mut ItemUse::new(range))
}

/// `ServerPlayerGameMode.useItem`: items used without a block target. The shooter items (M10b
/// B30, B34, B35: the instant throwers, a charged crossbow, a firework while gliding) go to
/// [`super::shoot::use_item`]; buckets fill and empty ([`super::bucket::use_item_with`]); glass
/// bottles fill from a dragon breath cloud or water ([`super::bottle::use_item_with`]); lily
/// pads and frogspawn are placed on the water the player looks at (`PlaceOnWaterBlockItem`,
/// `place_on_water`); other items do nothing to blocks.
pub fn use_item_with(
    world: &mut dyn BlockWorld,
    context: &mut UseContext<'_, '_>,
    hand: Hand,
    stack: &mut ItemStack,
    item_use: &mut ItemUse,
) -> UseOutcome {
    let placer = context.placer;
    if placer.mode == GameMode::Spectator || stack.is_empty() {
        return UseOutcome::of(InteractionResult::Pass);
    }
    if let Some(outcome) = super::shoot::use_item(world, context, hand, stack, item_use) {
        return outcome;
    }
    if let Some(mut outcome) = super::bucket::use_item_with(world, context, stack, item_use) {
        // Paper's cancelled bucket event resends the whole menu.
        if item_use.event_refused {
            outcome
                .replies
                .push(UseReply::ResyncHeldSlot { hand, all: true });
        }
        return outcome;
    }
    // v1 end fight: `BottleItem.use` (dragon breath from a cloud, water from a source).
    if let Some(outcome) = super::bottle::use_item_with(world, context, stack, item_use) {
        return outcome;
    }
    // M11d BT: `BoatItem.use` places a boat.
    if let Some(outcome) = super::boat::use_item(world, context, stack, item_use.range) {
        return outcome;
    }
    let Some(block) = super::place::block_of_item(stack) else {
        return UseOutcome::of(InteractionResult::Pass);
    };
    if !matches!(name(block), "minecraft:lily_pad" | "minecraft:frogspawn") {
        return UseOutcome::of(InteractionResult::Pass);
    }
    place_on_water(world, context, hand, stack, item_use)
}

/// `PlaceOnWaterBlockItem.use`: the ray trace with `SOURCE_ONLY` (a miss counts as aimed at
/// the cell where the ray ended), moved up one block, then `BlockItem.useOn` there without
/// capture and without a place sound (Paper plays it only from `ItemStack.useOn`'s replay).
/// The block must survive where it goes, so it lands on water sources and ice.
///
/// Paper then fires its `BlockPlaceEvent`, whose `canBuild` is `mayInteract` of the placed
/// block (spawn protection and world border): where it refuses the block is reverted
/// ([`REVERT_PLACE_FLAGS`]), the held slot is resent (`forceHeldSlot`) and the use fails
/// without using the item.
fn place_on_water(
    world: &mut dyn BlockWorld,
    context: &mut UseContext<'_, '_>,
    hand: Hand,
    stack: &mut ItemStack,
    item_use: &ItemUse,
) -> UseOutcome {
    let placer = context.placer;
    let (from, to) = clip::hand_ray(placer, item_use.range);
    let aimed = clip::clip(world.as_dyn(), from, to, ClipFluid::SourceOnly)
        .unwrap_or_else(|| clip::miss(from, to));
    let hit = Hit {
        pos: relative(aimed.pos, Direction::Up),
        ..aimed
    };
    let held = stack.clone();
    let target = PlaceContext::new(world.as_dyn(), placer, hand, &held, hit).clicked_pos();
    let previous = world.state(target);
    let placed = place_block_item(world, placer, hand, stack, hit, context.signs, false);
    let refused = !may_interact(item_use.protection.as_ref(), &world.world_border(), target);
    if placed.result.consumes_action() && refused {
        world.set_block_default(target, previous, REVERT_PLACE_FLAGS);
        *stack = held;
        return UseOutcome {
            result: InteractionResult::Fail,
            replies: vec![UseReply::ResyncHeldSlot { hand, all: false }],
        };
    }
    // 26.4 `PlaceOnFluidBlockItem.use`: a successful item interaction counts the use
    // (26.3's `PlaceOnWaterBlockItem.use` has no award).
    if plank_data::game_data::current() == plank_data::GameVersion::V26_4
        && matches!(placed.result, InteractionResult::Success(_))
    {
        world.context().award.award(
            placer.entity_id,
            crate::stat::StatKind::Used,
            held.item().name(),
            1,
        );
    }
    UseOutcome {
        result: placed.result,
        replies: placed.replies,
    }
}

/// `state.getBlock() instanceof Portal`: Paper does not cancel a spectator's click on these.
fn is_portal(state: u16) -> bool {
    matches!(
        name(state),
        "minecraft:nether_portal" | "minecraft:end_portal" | "minecraft:end_gateway"
    )
}

/// Paper's `MCUtil.clientPredictsInteraction(player, state, stack)`: whether the client
/// changed its inventory itself for this click, so a refused click resends the whole menu
/// instead of the held slot (and a used item forces the held slot, with air as `state`).
pub fn client_predicts_interaction(placer: &Placer, state: u16, stack: &ItemStack) -> bool {
    let class = plank_data::physics::block_of_state(state).map_or("", |b| b.class);
    if class == "FlowerPotBlock" && name(state) != "minecraft:flower_pot" {
        return true;
    }
    // The other cases need more than one item or infinite materials.
    if stack.count() <= 1 && !placer.infinite_materials() {
        return false;
    }
    let item = stack.item().name();
    let water_potion = matches!(
        item,
        "minecraft:potion" | "minecraft:splash_potion" | "minecraft:lingering_potion"
    ) && matches!(
        stack.get(ComponentType::POTION_CONTENTS),
        Some(ComponentValue::PotionContents(contents))
            if contents.potion.is_some_and(|p| p.name() == "minecraft:water")
    );
    let bucket = matches!(
        item,
        "minecraft:bucket"
            | "minecraft:water_bucket"
            | "minecraft:lava_bucket"
            | "minecraft:pufferfish_bucket"
            | "minecraft:salmon_bucket"
            | "minecraft:cod_bucket"
            | "minecraft:tropical_fish_bucket"
            | "minecraft:axolotl_bucket"
            | "minecraft:sulfur_cube_bucket"
            | "minecraft:tadpole_bucket"
    );
    (water_potion && state::in_static_tag(state, "minecraft:convertible_to_mud"))
        || (name(state) == "minecraft:lodestone" && item == "minecraft:compass")
        || bucket
        || item == "minecraft:glass_bottle"
}

#[cfg(test)]
mod tests {
    use plank_data::blocks::{block, default_state};
    use plank_types::Vec3;

    use super::*;
    use crate::loot::random::LegacyRandom;
    use crate::piston::moving::{self, MovingPiston};
    use crate::world::memory::MemoryWorld;

    /// The user's entity id.
    const ME: i32 = 7;

    const SUCCESS: InteractionResult = InteractionResult::Success(SwingSource::Client);

    fn s(name: &str) -> u16 {
        default_state(&format!("minecraft:{name}")).unwrap()
    }

    fn sw(name: &str, properties: &[(&str, &str)]) -> u16 {
        block(&format!("minecraft:{name}"))
            .unwrap()
            .state_with(properties)
            .unwrap()
    }

    const fn p(x: i32, y: i32, z: i32) -> BlockPos {
        BlockPos::new(x, y, z)
    }

    fn item(name: &str, count: i32) -> ItemStack {
        ItemStack::of(plank_items::ItemId::from_name(name).unwrap(), count)
    }

    /// A player standing at y 0 with their eyes over (`x`, `z`), looking straight down.
    fn looking_down(mode: GameMode, x: f64, z: f64) -> Placer {
        Placer {
            entity_id: ME,
            uuid: 0xAB,
            mode,
            yaw: 0.0,
            pitch: 90.0,
            eyes: Vec3::new(x, 1.62, z),
            feet: Vec3::new(x, 0.0, z),
            secondary_use: false,
            op_level: 0,
        }
    }

    /// Runs `f` with a use context for `who` and no container hook.
    fn with_context<T>(who: &Placer, f: impl FnOnce(&mut UseContext<'_, '_>) -> T) -> T {
        let mut signs = SignEditors::new();
        let mut random = LegacyRandom::new(1);
        let mut hook = |_: &mut dyn BlockWorld, _: &Placer, _: BlockPos, _: u16| None;
        let mut context = UseContext {
            luck: 0.0,
            fall_flying: false,
            placer: who,
            signs: &mut signs,
            random: &mut random,
            containers: &mut hook,
            hotbar: None,
        };
        f(&mut context)
    }

    /// `use_item_with` for `who` holding `stack` in the main hand.
    fn use_held(
        world: &mut MemoryWorld,
        who: &Placer,
        stack: &mut ItemStack,
        item_use: &mut ItemUse,
    ) -> UseOutcome {
        with_context(who, |context| {
            use_item_with(world, context, Hand::Main, stack, item_use)
        })
    }

    /// The top face of `pos`, clicked in its centre.
    fn top(pos: BlockPos) -> Hit {
        Hit {
            pos,
            face: Direction::Up,
            location: Vec3::new(
                f64::from(pos.x) + 0.5,
                f64::from(pos.y) + 1.0,
                f64::from(pos.z) + 0.5,
            ),
            inside: false,
        }
    }

    /// A sound in the outbox: name, position, volume, pitch, the player left out.
    #[derive(Debug, Clone, PartialEq)]
    struct Heard {
        name: String,
        pos: [f64; 3],
        volume: f32,
        pitch: f32,
        except: Option<i32>,
    }

    /// The sounds in the outbox, in order.
    fn sounds(world: &MemoryWorld) -> Vec<Heard> {
        let registry = plank_data::registry::static_registry("minecraft:sound_event").unwrap();
        world
            .context_ref()
            .events
            .events()
            .iter()
            .filter_map(|event| match *event {
                WorldEvent::Sound {
                    sound,
                    pos,
                    volume,
                    pitch,
                    except,
                    ..
                } => Some(Heard {
                    name: registry.entry(sound).unwrap().to_owned(),
                    pos,
                    volume,
                    pitch,
                    except,
                }),
                _ => None,
            })
            .collect()
    }

    /// The level events in the world outbox, in order: (event, pos, data, global).
    fn level_events(world: &MemoryWorld) -> Vec<(i32, BlockPos, i32, bool)> {
        world
            .context_ref()
            .events
            .events()
            .iter()
            .filter_map(|event| match event {
                WorldEvent::LevelEvent {
                    event,
                    pos,
                    data,
                    global,
                    ..
                } => Some((*event, *pos, *data, *global)),
                _ => None,
            })
            .collect()
    }

    /// An end portal frame state.
    fn frame(facing: &str, eye: bool) -> u16 {
        sw(
            "end_portal_frame",
            &[
                ("facing", facing),
                ("eye", if eye { "true" } else { "false" }),
            ],
        )
    }

    /// `EnderEyeItem.useOn`: an empty frame gains the eye (state change, one eye used,
    /// level event 1503); a filled frame passes.
    #[test]
    fn ender_eye_inserts_into_an_empty_frame() {
        let mut world = MemoryWorld::new();
        let at = p(0, -1, 0);
        world.put(at, frame("north", false));
        let who = looking_down(GameMode::Survival, 0.5, 0.5);
        let mut stack = item("minecraft:ender_eye", 2);
        let outcome = with_context(&who, |context| {
            use_item_on(
                &mut world,
                context,
                Hand::Main,
                &mut stack,
                &ItemStack::EMPTY,
                top(at),
            )
        });
        assert_eq!(outcome.result, SUCCESS);
        assert_eq!(world.state(at), frame("north", true));
        assert_eq!(stack.count(), 1);
        assert_eq!(level_events(&world), [(1503, at, 0, false)]);
        // A filled frame passes: no second eye is used.
        let mut stack = item("minecraft:ender_eye", 1);
        let outcome = with_context(&who, |context| {
            use_item_on(
                &mut world,
                context,
                Hand::Main,
                &mut stack,
                &ItemStack::EMPTY,
                top(at),
            )
        });
        assert_eq!(outcome.result, InteractionResult::Pass);
        assert_eq!(stack.count(), 1);
        assert_eq!(level_events(&world).len(), 1);
    }

    /// Paper's `EntityChangeBlockEvent` cancel: the eye stays and the frame is unchanged.
    #[test]
    fn ender_eye_insertion_can_be_cancelled() {
        use std::sync::Arc;

        use crate::hooks::HookId;
        use crate::hooks::recording::{Answer, RecordingHooks};

        let mut world = MemoryWorld::new();
        let at = p(0, -1, 0);
        world.put(at, frame("north", false));
        let hooks = Arc::new(RecordingHooks::new());
        hooks.answer(HookId::EntityChangeBlock, Answer::Cancel);
        world.context().hooks = hooks;
        let who = looking_down(GameMode::Survival, 0.5, 0.5);
        let mut stack = item("minecraft:ender_eye", 1);
        let outcome = with_context(&who, |context| {
            use_item_on(
                &mut world,
                context,
                Hand::Main,
                &mut stack,
                &ItemStack::EMPTY,
                top(at),
            )
        });
        assert_eq!(outcome.result, InteractionResult::Pass);
        assert_eq!(world.state(at), frame("north", false));
        assert_eq!(stack.count(), 1);
        assert!(level_events(&world).is_empty());
    }

    /// The 5×5 frame ring with its centre at (2, -1, 2): every frame filled facing the
    /// centre but `empty`, which keeps its no-eye state.
    fn frame_ring(world: &mut MemoryWorld, empty: BlockPos) {
        for x in 0..=4 {
            for z in 0..=4 {
                let pos = p(x, -1, z);
                let state = if (1..=3).contains(&x) && (1..=3).contains(&z) {
                    continue;
                } else if z == 0 && (1..=3).contains(&x) {
                    frame("south", pos != empty)
                } else if z == 4 && (1..=3).contains(&x) {
                    frame("north", pos != empty)
                } else if x == 0 && (1..=3).contains(&z) {
                    frame("east", pos != empty)
                } else if x == 4 && (1..=3).contains(&z) {
                    frame("west", pos != empty)
                } else {
                    frame("north", false)
                };
                world.put(pos, state);
            }
        }
    }

    /// Completing the ring opens the portal: the interior (including a stone cell, which
    /// is destroyed for its drop) becomes end portal blocks, with the fill event 1503
    /// and the global spawn event 1038 at the centre.
    #[test]
    fn ender_eye_completing_the_ring_opens_the_portal() {
        let mut world = MemoryWorld::new();
        let clicked = p(2, -1, 0);
        frame_ring(&mut world, clicked);
        world.put(p(2, -1, 2), s("stone"));
        let who = looking_down(GameMode::Survival, 2.5, 2.5);
        let mut stack = item("minecraft:ender_eye", 1);
        let outcome = with_context(&who, |context| {
            use_item_on(
                &mut world,
                context,
                Hand::Main,
                &mut stack,
                &ItemStack::EMPTY,
                top(clicked),
            )
        });
        assert_eq!(outcome.result, SUCCESS);
        assert_eq!(world.state(clicked), frame("south", true));
        for x in 1..=3 {
            for z in 1..=3 {
                assert_eq!(world.state(p(x, -1, z)), s("end_portal"), "({x}, {z})");
            }
        }
        // The stone cell was destroyed with its drop before becoming portal.
        assert!(
            world
                .context_ref()
                .events
                .events()
                .iter()
                .any(|event| matches!(
                    event,
                    WorldEvent::DropResources { pos, .. } if *pos == p(2, -1, 2)
                ))
        );
        let events = level_events(&world);
        assert!(events.contains(&(1503, clicked, 0, false)), "{events:?}");
        assert!(events.contains(&(1038, p(2, -1, 2), 0, true)), "{events:?}");
    }

    fn small_border(world: &mut MemoryWorld) {
        let mut border = crate::world::WorldBorder::new();
        let _ = border.set_size(16.0);
        world.set_border(border);
    }

    /// The side of `pos` that faces out of a border ending east of it.
    fn east(pos: BlockPos) -> Hit {
        Hit {
            pos,
            face: Direction::East,
            location: Vec3::new(
                f64::from(pos.x) + 1.0,
                f64::from(pos.y) + 0.5,
                f64::from(pos.z) + 0.5,
            ),
            inside: false,
        }
    }

    /// `name` used on the outward side of a block just inside the border: the result, what
    /// stands outside afterwards and the stack.
    fn use_outward(name: &str) -> (InteractionResult, u16, ItemStack) {
        let mut world = MemoryWorld::new();
        let (clicked, target) = (p(7, 0, 0), p(8, 0, 0));
        world.put(clicked, s("stone"));
        world.put(p(8, -1, 0), s("stone"));
        small_border(&mut world);
        let who = looking_down(GameMode::Survival, 7.5, 0.5);
        let mut stack = item(name, 1);
        let outcome = with_context(&who, |context| {
            use_item_on(
                &mut world,
                context,
                Hand::Main,
                &mut stack,
                &ItemStack::EMPTY,
                east(clicked),
            )
        });
        (outcome.result, world.state(target), stack)
    }

    /// Paper's place event refuses a cell outside the border (`canBuild`).
    #[test]
    fn nothing_is_built_outside_the_border() {
        for name in [
            "minecraft:stone",
            "minecraft:oak_door",
            "minecraft:torch",
            "minecraft:flint_and_steel",
            "minecraft:fire_charge",
            "minecraft:powder_snow_bucket",
        ] {
            let (result, state, stack) = use_outward(name);
            assert_ne!(result, SUCCESS, "{name}");
            assert_eq!(state, 0, "{name}");
            assert_eq!(stack, item(name, 1), "{name}");
        }
    }

    /// The portal is part of the use of the eye: Paper's place event takes all of it back
    /// when one of its cells is outside the border.
    #[test]
    fn no_portal_is_opened_across_the_border() {
        let mut world = MemoryWorld::new();
        let clicked = p(2, -1, 0);
        frame_ring(&mut world, clicked);
        let before = world.state(clicked);
        let mut border = crate::world::WorldBorder::new();
        let _ = border.set_center(-5.5, 0.0);
        let _ = border.set_size(16.0);
        world.set_border(border);
        let who = looking_down(GameMode::Survival, 2.5, 2.5);
        let mut stack = item("minecraft:ender_eye", 1);
        let outcome = with_context(&who, |context| {
            use_item_on(
                &mut world,
                context,
                Hand::Main,
                &mut stack,
                &ItemStack::EMPTY,
                top(clicked),
            )
        });
        assert_ne!(outcome.result, SUCCESS);
        assert_eq!(world.state(clicked), before);
        assert_eq!(world.state(p(1, -1, 1)), 0);
        assert_eq!(stack.count(), 1);
    }

    /// Protection of the square 16 blocks around (`x`, `z`) against a player who is no
    /// operator.
    fn protected(x: i32, z: i32) -> SpawnProtection {
        SpawnProtection {
            spawn: p(x, 0, z),
            radius: 16,
            any_ops: true,
            is_op: false,
            in_spawn_dimension: true,
        }
    }

    fn with_protection(world: &mut MemoryWorld, protection: SpawnProtection) {
        let mut facts = crate::world::PlayerFacts::standing(ME, Vec3::new(17.5, 0.0, 0.5));
        facts.spawn_protection = Some(protection);
        world.set_players(vec![facts]);
    }

    fn resends_held(replies: &[UseReply]) -> bool {
        replies
            .iter()
            .any(|reply| matches!(reply, UseReply::ResyncHeldSlot { .. }))
    }

    /// `name` in `hand` used on the west side of the block at x = 17, the last one outside
    /// the protected square: the outcome, what stands at x = 16 afterwards and the stack.
    fn use_inward(
        name: &str,
        hand: Hand,
        protection: SpawnProtection,
    ) -> (UseOutcome, u16, ItemStack) {
        let mut world = MemoryWorld::new();
        let (clicked, target) = (p(17, 0, 0), p(16, 0, 0));
        world.put(clicked, s("stone"));
        world.put(p(16, -1, 0), s("stone"));
        with_protection(&mut world, protection);
        let who = looking_down(GameMode::Survival, 17.5, 0.5);
        let mut stack = item(name, 1);
        let hit = Hit {
            pos: clicked,
            face: Direction::West,
            location: Vec3::new(17.0, 0.5, 0.5),
            inside: false,
        };
        let outcome = with_context(&who, |context| {
            use_item_on(
                &mut world,
                context,
                hand,
                &mut stack,
                &ItemStack::EMPTY,
                hit,
            )
        });
        (outcome, world.state(target), stack)
    }

    const BUILDERS: [&str; 6] = [
        "minecraft:stone",
        "minecraft:oak_door",
        "minecraft:torch",
        "minecraft:flint_and_steel",
        "minecraft:fire_charge",
        "minecraft:powder_snow_bucket",
    ];

    /// Paper's place event asks `mayInteract` for every placed cell, not only the clicked.
    #[test]
    fn nothing_is_built_into_the_protected_square() {
        for name in BUILDERS {
            for hand in [Hand::Main, Hand::Off] {
                let (outcome, state, stack) = use_inward(name, hand, protected(0, 0));
                assert_ne!(outcome.result, SUCCESS, "{name}");
                assert_eq!(state, 0, "{name}");
                assert_eq!(stack, item(name, 1), "{name}");
                assert!(resends_held(&outcome.replies), "{name}");
            }
        }
    }

    #[test]
    fn operators_and_no_protection_build_there() {
        let op = SpawnProtection {
            is_op: true,
            ..protected(0, 0)
        };
        let off = SpawnProtection {
            radius: 0,
            ..protected(0, 0)
        };
        for protection in [op, off] {
            for name in BUILDERS {
                let (_, state, _) = use_inward(name, Hand::Main, protection);
                assert_ne!(state, 0, "{name}");
            }
        }
    }

    #[test]
    fn no_portal_is_opened_into_the_protected_square() {
        let mut world = MemoryWorld::new();
        let clicked = p(2, -1, 0);
        frame_ring(&mut world, clicked);
        let before = world.state(clicked);
        // The square starts at z = 2: the clicked frame is outside it, portal cells are not.
        with_protection(&mut world, protected(2, 18));
        let who = looking_down(GameMode::Survival, 2.5, 2.5);
        let mut stack = item("minecraft:ender_eye", 1);
        let outcome = with_context(&who, |context| {
            use_item_on(
                &mut world,
                context,
                Hand::Main,
                &mut stack,
                &ItemStack::EMPTY,
                top(clicked),
            )
        });
        assert_ne!(outcome.result, SUCCESS);
        assert!(resends_held(&outcome.replies));
        assert_eq!(world.state(clicked), before);
        assert_eq!(world.state(p(1, -1, 1)), 0);
        assert_eq!(stack.count(), 1);
    }

    /// Paper's bucket event asks `mayInteract` for the cell that takes the content, and a
    /// cancelled one resends the whole menu.
    #[test]
    fn a_bucket_empties_nothing_into_the_protected_square() {
        for name in [
            "minecraft:water_bucket",
            "minecraft:lava_bucket",
            "minecraft:cod_bucket",
            "minecraft:sulfur_cube_bucket",
        ] {
            let mut world = MemoryWorld::new();
            world.put(p(17, 1, 0), s("stone"));
            with_protection(&mut world, protected(0, 0));
            // From the west, at the side of the block that faces the square.
            let mut who = looking_down(GameMode::Survival, 14.5, 0.5);
            who.yaw = -90.0;
            who.pitch = 0.0;
            let mut stack = item(name, 1);
            let mut item_use = ItemUse {
                protection: Some(protected(0, 0)),
                ..ItemUse::new(4.5)
            };
            let outcome = use_held(&mut world, &who, &mut stack, &mut item_use);
            assert_eq!(outcome.result, InteractionResult::Fail, "{name}");
            assert_eq!(world.state(p(16, 1, 0)), 0, "{name}");
            assert_eq!(stack, item(name, 1), "{name}");
            assert!(
                outcome.replies.contains(&UseReply::ResyncHeldSlot {
                    hand: Hand::Main,
                    all: true
                }),
                "{name}: {:?}",
                outcome.replies
            );
            assert!(
                world.context_ref().entities.iter().next().is_none(),
                "{name}"
            );
        }
    }

    /// A ring missing another eye stays closed: the clicked frame fills, the interior is
    /// untouched and no spawn event fires.
    #[test]
    fn ender_eye_in_an_incomplete_ring_opens_nothing() {
        let mut world = MemoryWorld::new();
        let clicked = p(2, -1, 0);
        frame_ring(&mut world, p(2, -1, 4));
        // The clicked frame is filled in the ring above; empty it again.
        world.put(clicked, frame("south", false));
        let who = looking_down(GameMode::Survival, 2.5, 2.5);
        let mut stack = item("minecraft:ender_eye", 1);
        let outcome = with_context(&who, |context| {
            use_item_on(
                &mut world,
                context,
                Hand::Main,
                &mut stack,
                &ItemStack::EMPTY,
                top(clicked),
            )
        });
        assert_eq!(outcome.result, SUCCESS);
        assert_eq!(world.state(clicked), frame("south", true));
        assert_eq!(world.state(p(1, -1, 1)), 0);
        assert_eq!(world.state(p(2, -1, 4)), frame("north", false));
        assert!(
            level_events(&world)
                .iter()
                .all(|(event, ..)| *event != 1038),
            "{:?}",
            level_events(&world)
        );
    }

    /// ADR 0022: `block.place` sees the captured door halves; a cancel reverts both, keeps
    /// the stack, resyncs the held slot and plays no sound.
    #[test]
    fn place_hook_sees_the_capture_and_cancel_reverts_it() {
        use std::sync::Arc;

        use crate::hooks::recording::{Answer, Call, RecordingHooks};
        use crate::hooks::{HookId, Observed};

        let who = looking_down(GameMode::Survival, 3.5, 0.5);
        let place = |hooks: &Arc<RecordingHooks>| {
            let mut world = MemoryWorld::new();
            world.put(p(0, -1, 0), s("stone"));
            world.context().hooks = hooks.clone();
            let mut stack = item("minecraft:oak_door", 2);
            let outcome = with_context(&who, |context| {
                use_item_on(
                    &mut world,
                    context,
                    Hand::Main,
                    &mut stack,
                    &ItemStack::EMPTY,
                    top(p(0, -1, 0)),
                )
            });
            (world, stack, outcome)
        };

        let hooks = Arc::new(RecordingHooks::new());
        let (mut world, stack, outcome) = place(&hooks);
        assert_eq!(outcome.result, SUCCESS);
        assert_eq!(stack.count(), 1);
        let (lower, upper) = (world.state(p(0, 0, 0)), world.state(p(0, 1, 0)));
        assert_ne!(lower, 0);
        assert_ne!(upper, 0);
        let calls = hooks.calls_of(HookId::BlockPlace);
        let [Call::BlockPlace(_, event)] = calls.as_slice() else {
            panic!("one block.place call: {calls:?}");
        };
        assert_eq!(event.player, who.player());
        assert_eq!(event.against, p(0, -1, 0));
        assert!(event.main_hand);
        assert_eq!(event.placed.len(), 2);
        assert!(event.placed.contains(&(p(0, 0, 0), lower)));
        assert!(event.placed.iter().any(|&(pos, state)| pos == p(0, 1, 0)
            && crate::blocks::families::state::same_block(state, upper)));
        assert!(matches!(
            world.context().events.observed.as_slice(),
            [Observed::BlockPlaced { placed, .. }] if placed.len() == 2
        ));

        let hooks = Arc::new(RecordingHooks::new());
        hooks.answer(HookId::BlockPlace, Answer::Cancel);
        let (mut world, stack, outcome) = place(&hooks);
        assert_eq!(
            outcome,
            UseOutcome {
                result: InteractionResult::Fail,
                replies: vec![UseReply::ResyncHeldSlot {
                    hand: Hand::Main,
                    all: false
                }],
            }
        );
        assert_eq!(stack.count(), 2);
        assert_eq!(world.state(p(0, 0, 0)), 0);
        assert_eq!(world.state(p(0, 1, 0)), 0);
        assert!(sounds(&world).is_empty());
        assert!(world.context().events.observed.is_empty());
    }

    #[test]
    fn lily_pad_uses_clip() {
        let mut world = MemoryWorld::new();
        for x in -3..=3 {
            world.put(p(x, -2, 0), s("stone"));
        }
        world.put(p(0, -1, 0), s("water"));
        world.put(p(1, -1, 0), s("water"));
        world.put(p(2, -1, 0), sw("water", &[("level", "1")]));
        world.put(p(-2, -1, 0), s("ice"));
        // Straight down onto a source: the ray stops at its surface, the pad goes on top
        // without a place sound and survival uses one.
        let mut stack = item("lily_pad", 2);
        let who = looking_down(GameMode::Survival, 0.5, 0.5);
        let outcome = use_held(&mut world, &who, &mut stack, &mut ItemUse::new(4.5));
        assert_eq!(outcome, UseOutcome::of(SUCCESS));
        assert_eq!(world.state(p(0, 0, 0)), s("lily_pad"));
        assert_eq!(stack.count(), 1);
        assert!(sounds(&world).is_empty());
        // Flowing water does not stop the ray: it reaches the stone, and the pad cannot
        // survive in the flowing water above it.
        let who = looking_down(GameMode::Survival, 2.5, 0.5);
        let outcome = use_held(&mut world, &who, &mut stack, &mut ItemUse::new(4.5));
        assert!(!outcome.result.consumes_action(), "{outcome:?}");
        assert_eq!(world.state(p(2, -1, 0)), sw("water", &[("level", "1")]));
        assert_eq!(world.state(p(2, 0, 0)), 0);
        assert_eq!(stack.count(), 1);
        // Ice holds a pad too; creative players keep their count.
        let who = looking_down(GameMode::Creative, -1.5, 0.5);
        let outcome = use_held(&mut world, &who, &mut stack, &mut ItemUse::new(4.5));
        assert_eq!(outcome.result, SUCCESS);
        assert_eq!(world.state(p(-2, 0, 0)), s("lily_pad"));
        assert_eq!(stack.count(), 1);
        // A miss aims at the cell where the ray ended: nothing survives in the air.
        let sky = Placer {
            pitch: -90.0,
            ..looking_down(GameMode::Survival, 0.5, 0.5)
        };
        let outcome = use_held(&mut world, &sky, &mut stack, &mut ItemUse::new(4.5));
        assert!(!outcome.result.consumes_action(), "{outcome:?}");
        assert_eq!(world.state(p(0, 7, 0)), 0);
        // Out of reach: the ray ends a block above the water and nothing is placed.
        let far = Placer {
            eyes: Vec3::new(1.5, 5.0, 0.5),
            ..looking_down(GameMode::Survival, 1.5, 0.5)
        };
        let outcome = use_held(&mut world, &far, &mut stack, &mut ItemUse::new(4.5));
        assert!(!outcome.result.consumes_action(), "{outcome:?}");
        assert_eq!((world.state(p(1, 0, 0)), world.state(p(1, 1, 0))), (0, 0));
        // Vanilla's quirk: a miss that ends inside the water's cell, above its surface,
        // still counts as aimed at that cell, so the pad lands on the water.
        world.put(p(-1, -1, 0), s("water"));
        let short = Placer {
            eyes: Vec3::new(-0.5, 4.45, 0.5),
            ..looking_down(GameMode::Creative, -0.5, 0.5)
        };
        let outcome = use_held(&mut world, &short, &mut stack, &mut ItemUse::new(4.5));
        assert_eq!(outcome.result, SUCCESS);
        assert_eq!(world.state(p(-1, 0, 0)), s("lily_pad"));

        // Paper's place event refuses a spawn-protected cell: the pad is reverted, the held
        // slot resent and nothing used.
        let mut protected = ItemUse {
            protection: Some(SpawnProtection {
                spawn: p(0, 0, 0),
                radius: 16,
                any_ops: true,
                is_op: false,
                in_spawn_dimension: true,
            }),
            ..ItemUse::new(4.5)
        };
        let who = looking_down(GameMode::Survival, 1.5, 0.5);
        let outcome = use_held(&mut world, &who, &mut stack, &mut protected);
        assert_eq!(
            outcome,
            UseOutcome {
                result: InteractionResult::Fail,
                replies: vec![UseReply::ResyncHeldSlot {
                    hand: Hand::Main,
                    all: false
                }],
            }
        );
        assert_eq!(world.state(p(1, 0, 0)), 0);
        assert_eq!(stack.count(), 1);
    }

    /// `PlaceOnFluidBlockItem.use` (26.4) counts the item's use after a successful
    /// placement; 26.3's `PlaceOnWaterBlockItem.use` has no such award.
    #[test]
    fn lily_pad_placement_counts_the_use_only_in_26_4() {
        use crate::award::RecordingAwards;

        let mut world = MemoryWorld::new();
        for x in -3..=3 {
            world.put(p(x, -2, 0), s("stone"));
        }
        world.put(p(0, -1, 0), s("water"));
        let awards = RecordingAwards::default();
        world.context().award = Box::new(awards.clone());
        let count = || {
            awards
                .log
                .lock()
                .unwrap()
                .iter()
                .filter(|line| line.as_str() == "award:7:Used:minecraft:lily_pad:1")
                .count()
        };
        let mut stack = item("lily_pad", 2);
        let who = looking_down(GameMode::Survival, 0.5, 0.5);
        let outcome = use_held(&mut world, &who, &mut stack, &mut ItemUse::new(4.5));
        assert_eq!(outcome.result, SUCCESS);
        assert_eq!(count(), 0, "26.3 has no award");
        world.put(p(0, 0, 0), 0);
        plank_data::game_data::with_version(plank_data::GameVersion::V26_4, || {
            let outcome = use_held(&mut world, &who, &mut stack, &mut ItemUse::new(4.5));
            assert_eq!(outcome.result, SUCCESS);
        });
        assert_eq!(count(), 1, "26.4 counts it");
    }

    /// M11d BT: a boat item places a boat where the ray hits (water included), facing the
    /// player; an entity in the pick path or a blocked spot refuses; creative keeps the
    /// stack.
    #[test]
    fn boat_item_places_a_boat() {
        let boat_ids = |world: &MemoryWorld| -> Vec<i32> {
            world
                .context_ref()
                .entities
                .iter()
                .filter(|e| {
                    matches!(&e.kind, crate::entity::EntityKind::Vehicle(v)
                        if matches!(v.kind, crate::entity::vehicle::VehicleKind::Boat { .. }))
                })
                .map(|e| e.base.id)
                .collect()
        };
        let mut world = MemoryWorld::new();
        world.put(p(0, -1, 0), s("stone"));
        let who = looking_down(GameMode::Survival, 0.5, 0.5);
        let mut stack = item("oak_boat", 2);
        let outcome = use_held(&mut world, &who, &mut stack, &mut ItemUse::new(4.5));
        assert_eq!(outcome.result, SUCCESS);
        assert_eq!(stack.count(), 1);
        let ids = boat_ids(&world);
        assert_eq!(ids.len(), 1, "one boat placed");
        let boat = world.context_ref().entities.get(ids[0]).unwrap();
        // The ray's tiny residual z (Mth's cosine table) moves the hit off the exact centre.
        assert!(
            (boat.base.pos.x - 0.5).abs() < 1.0e-9
                && boat.base.pos.y == 0.0
                && (boat.base.pos.z - 0.5).abs() < 1.0e-9,
            "{:?}",
            boat.base.pos
        );
        assert_eq!(boat.base.yaw, 0.0, "facing the player");

        // Water stops the ray too: the boat lands on its surface.
        let mut wet = MemoryWorld::new();
        wet.put(p(0, -1, 0), s("stone"));
        wet.put(p(0, 0, 0), s("water"));
        let mut stack = item("oak_boat", 1);
        let outcome = use_held(&mut wet, &who, &mut stack, &mut ItemUse::new(4.5));
        assert_eq!(outcome.result, SUCCESS);
        assert_eq!(stack.count(), 0);
        let ids = boat_ids(&wet);
        assert_eq!(ids.len(), 1);
        let boat = wet.context_ref().entities.get(ids[0]).unwrap();
        assert!(
            (boat.base.pos.y - f64::from(8.0_f32 / 9.0)).abs() < 1.0e-6,
            "{:?}",
            boat.base.pos
        );

        // An entity in the pick path passes: nothing placed, stack kept.
        let mut held = MemoryWorld::new();
        held.put(p(0, -1, 0), s("stone"));
        held.add_mob("minecraft:zombie", Vec3::new(0.5, 0.0, 0.5));
        let mut stack = item("oak_boat", 2);
        let outcome = use_held(&mut held, &who, &mut stack, &mut ItemUse::new(4.5));
        assert_eq!(outcome.result, InteractionResult::Pass);
        assert_eq!(stack.count(), 2);
        assert!(boat_ids(&held).is_empty());

        // A blocked landing fails: a wall where the boat would sit.
        let mut walled = MemoryWorld::new();
        walled.put(p(1, 0, 0), s("stone"));
        walled.put(p(1, 1, 0), s("stone"));
        let east = Placer {
            yaw: -90.0,
            pitch: 0.0,
            ..looking_down(GameMode::Survival, 0.5, 0.5)
        };
        let mut stack = item("oak_boat", 1);
        let outcome = use_held(&mut walled, &east, &mut stack, &mut ItemUse::new(4.5));
        assert_eq!(outcome.result, InteractionResult::Fail);
        assert_eq!(stack.count(), 1);
        assert!(boat_ids(&walled).is_empty());

        // Creative keeps the stack.
        let mut creative = MemoryWorld::new();
        creative.put(p(0, -1, 0), s("stone"));
        let creative_who = looking_down(GameMode::Creative, 0.5, 0.5);
        let mut stack = item("oak_boat", 2);
        let outcome = use_held(
            &mut creative,
            &creative_who,
            &mut stack,
            &mut ItemUse::new(4.5),
        );
        assert_eq!(outcome.result, SUCCESS);
        assert_eq!(stack.count(), 2);
        assert_eq!(boat_ids(&creative).len(), 1);

        // A non-boat item passes to the other rules.
        let mut stick = item("stick", 1);
        let outcome = use_held(&mut world, &who, &mut stick, &mut ItemUse::new(4.5));
        assert_eq!(outcome.result, InteractionResult::Pass);
    }

    /// 26.4 `BoatItem`/`MinecartItem`: the spawned type comes from the stack's
    /// `entity_data` component (absent or not a boat/minecart type fails); 26.3 uses the
    /// item's own type.
    #[test]
    #[allow(
        clippy::too_many_lines,
        reason = "both items, both versions, three cases each"
    )]
    fn boat_and_minecart_types_come_from_entity_data_in_26_4() {
        use std::sync::Arc;

        use plank_data::{GameVersion, game_data};
        use plank_items::components::nbt::TypedData;
        use plank_items::components::{ComponentType, ComponentValue};
        use plank_items::registry::{EntityTypes, Ref};

        use crate::entity::vehicle::VehicleKind;
        use crate::entity::vehicle::record::{BoatWood, MinecartKind};

        fn with_entity_data(stack: &mut ItemStack, type_name: &str) {
            let data = TypedData::<EntityTypes>::new(
                Ref::from_name(type_name).unwrap(),
                plank_nbt::Compound::new(),
            );
            stack.set(
                ComponentType::ENTITY_DATA,
                ComponentValue::EntityData(Arc::new(data)),
            );
        }
        fn boat_kinds(world: &MemoryWorld) -> Vec<crate::entity::vehicle::VehicleKind> {
            world
                .context_ref()
                .entities
                .iter()
                .filter_map(|e| match &e.kind {
                    crate::entity::EntityKind::Vehicle(v) => Some(v.kind),
                    _ => None,
                })
                .collect()
        }
        let boat_run = |version: GameVersion, data: Option<&str>| {
            game_data::with_version(version, || {
                let mut world = MemoryWorld::new();
                world.put(p(0, -1, 0), s("stone"));
                let who = looking_down(GameMode::Survival, 0.5, 0.5);
                let mut stack = item("oak_boat", 2);
                match data {
                    Some(name) => with_entity_data(&mut stack, name),
                    None => stack.remove(ComponentType::ENTITY_DATA),
                }
                let outcome = use_held(&mut world, &who, &mut stack, &mut ItemUse::new(4.5));
                (outcome.result, boat_kinds(&world), stack.count())
            })
        };
        let plain_boat = VehicleKind::Boat {
            wood: BoatWood::Oak,
            chest: false,
        };
        let chest_boat = VehicleKind::Boat {
            wood: BoatWood::Oak,
            chest: true,
        };
        assert_eq!(
            boat_run(GameVersion::V26_3, Some("minecraft:oak_chest_boat")),
            (SUCCESS, vec![plain_boat], 1),
            "26.3 ignores the component"
        );
        assert_eq!(
            boat_run(GameVersion::V26_4, Some("minecraft:oak_chest_boat")),
            (SUCCESS, vec![chest_boat], 1),
            "26.4 reads the component"
        );
        assert_eq!(
            boat_run(GameVersion::V26_4, None),
            (InteractionResult::Fail, vec![], 2),
            "26.4 without entity data fails"
        );

        let cart_run = |version: GameVersion, data: Option<&str>| {
            game_data::with_version(version, || {
                let mut world = MemoryWorld::new();
                world.put(p(0, 0, 0), s("rail"));
                let who = looking_down(GameMode::Survival, 0.5, 0.5);
                let mut stack = item("minecart", 1);
                match data {
                    Some(name) => with_entity_data(&mut stack, name),
                    None => stack.remove(ComponentType::ENTITY_DATA),
                }
                let outcome = with_context(&who, |context| {
                    use_item_on(
                        &mut world,
                        context,
                        Hand::Main,
                        &mut stack,
                        &ItemStack::EMPTY,
                        top(p(0, 0, 0)),
                    )
                });
                (outcome.result, boat_kinds(&world))
            })
        };
        assert_eq!(
            cart_run(GameVersion::V26_3, Some("minecraft:chest_minecart")),
            (SUCCESS, vec![VehicleKind::Minecart(MinecartKind::Rideable)]),
            "26.3 ignores the component"
        );
        assert_eq!(
            cart_run(GameVersion::V26_4, Some("minecraft:chest_minecart")),
            (SUCCESS, vec![VehicleKind::Minecart(MinecartKind::Chest)]),
            "26.4 reads the component"
        );
        assert_eq!(
            cart_run(GameVersion::V26_4, None),
            (InteractionResult::Fail, vec![]),
            "26.4 without entity data fails"
        );
    }

    #[test]
    fn powder_snow_bucket() {
        let mut world = MemoryWorld::new();
        world.put(p(0, -1, 0), s("stone"));
        world.put(p(1, -1, 0), s("stone"));
        // Placed like a block item, with the bucket's sound (the block's volume and pitch) at
        // the clicked block for the others; survival gets the empty bucket.
        let who = looking_down(GameMode::Survival, 0.5, 0.5);
        let mut stack = item("powder_snow_bucket", 1);
        let outcome = with_context(&who, |context| {
            use_item_on(
                &mut world,
                context,
                Hand::Main,
                &mut stack,
                &ItemStack::EMPTY,
                top(p(0, -1, 0)),
            )
        });
        assert_eq!(outcome.result, SUCCESS);
        assert_eq!(world.state(p(0, 0, 0)), s("powder_snow"));
        assert_eq!(
            (stack.item().name(), stack.count()),
            ("minecraft:bucket", 1)
        );
        assert_eq!(
            sounds(&world),
            [Heard {
                name: "minecraft:item.bucket.empty_powder_snow".to_owned(),
                pos: [0.5, -0.5, 0.5],
                volume: 1.0,
                pitch: 0.8,
                except: Some(ME)
            }]
        );
        // Creative players keep it.
        let who = looking_down(GameMode::Creative, 1.5, 0.5);
        let mut stack = item("powder_snow_bucket", 1);
        let outcome = with_context(&who, |context| {
            use_item_on(
                &mut world,
                context,
                Hand::Main,
                &mut stack,
                &ItemStack::EMPTY,
                top(p(1, -1, 0)),
            )
        });
        assert_eq!(outcome.result, SUCCESS);
        assert_eq!(world.state(p(1, 0, 0)), s("powder_snow"));
        assert_eq!(
            (stack.item().name(), stack.count()),
            ("minecraft:powder_snow_bucket", 1)
        );
        // Used without a block target it does nothing.
        let mut stack = item("powder_snow_bucket", 1);
        let outcome = use_held(&mut world, &who, &mut stack, &mut ItemUse::new(5.0));
        assert_eq!(outcome.result, InteractionResult::Pass);
    }

    /// Clicks `stack` on the top face of `pos` for `who`.
    fn click_item(
        world: &mut MemoryWorld,
        who: &Placer,
        stack: &mut ItemStack,
        pos: BlockPos,
    ) -> UseOutcome {
        with_context(who, |context| {
            use_item_on(
                world,
                context,
                Hand::Main,
                stack,
                &ItemStack::EMPTY,
                top(pos),
            )
        })
    }

    /// The tracker of a compass stack.
    fn tracker_of(stack: &ItemStack) -> plank_items::components::records::LodestoneTracker {
        use plank_items::components::{ComponentType, ComponentValue};

        match stack.get(ComponentType::LODESTONE_TRACKER) {
            Some(ComponentValue::LodestoneTracker(tracker)) => (**tracker).clone(),
            other => panic!("no lodestone tracker: {other:?}"),
        }
    }

    /// `CompassItem.useOn`: a compass clicked on a lodestone binds to it in place (the
    /// tracker component, the lock sound, the used statistic); another block binds nothing.
    #[test]
    fn compass_binds_to_a_lodestone() {
        use plank_items::components::records::{GlobalPos, LodestoneTracker, Pos};

        let mut world = MemoryWorld::new();
        world.put(p(0, 0, 0), s("lodestone"));
        let awards = crate::award::RecordingAwards::default();
        world.context().award = Box::new(awards.clone());
        let who = looking_down(GameMode::Survival, 0.5, 0.5);

        // One compass: the held stack itself becomes the bound compass.
        let mut stack = item("compass", 1);
        let outcome = click_item(&mut world, &who, &mut stack, p(0, 0, 0));
        assert_eq!(outcome.result, SUCCESS);
        assert_eq!(stack.item().name(), "minecraft:compass");
        assert_eq!(stack.count(), 1);
        assert_eq!(
            tracker_of(&stack),
            LodestoneTracker {
                target: Some(GlobalPos {
                    dimension: plank_types::Identifier::parse("minecraft:overworld").unwrap(),
                    pos: Pos { x: 0, y: 0, z: 0 },
                }),
                tracked: true,
            }
        );
        assert!(outcome.replies.is_empty());
        assert_eq!(
            sounds(&world),
            [Heard {
                name: "minecraft:item.lodestone_compass.lock".to_owned(),
                pos: [0.5, 0.5, 0.5],
                volume: 1.0,
                pitch: 1.0,
                except: None
            }]
        );
        let log = awards.log.lock().unwrap().clone();
        assert!(
            log.iter()
                .any(|line| line == &format!("award:{ME}:Used:minecraft:compass:1")),
            "{log:?}"
        );
        assert!(
            log.iter()
                .any(|line| line.starts_with(&format!("item_used_on_block:{ME}:"))),
            "{log:?}"
        );

        // A compass on anything else is not bound and keeps its stack.
        let mut stack = item("compass", 1);
        let outcome = click_item(&mut world, &who, &mut stack, p(5, 5, 5));
        assert_eq!(outcome.result, InteractionResult::Pass);
        assert!(
            stack
                .get(plank_items::components::ComponentType::LODESTONE_TRACKER)
                .is_none()
        );
    }

    /// The binding of a stack (one is used, a bound compass goes to the inventory) and of a
    /// creative player (the stack stays), with the level's dimension key written.
    #[test]
    fn a_compass_stack_binds_into_a_new_compass() {
        use plank_items::components::ComponentType;

        let mut world = MemoryWorld::new();
        world.put(p(0, 0, 0), s("lodestone"));
        let who = looking_down(GameMode::Survival, 0.5, 0.5);

        // A stack of two: one is used and a bound compass goes to the inventory.
        let mut stack = item("compass", 2);
        let outcome = click_item(&mut world, &who, &mut stack, p(0, 0, 0));
        assert_eq!(outcome.result, SUCCESS);
        assert_eq!(stack.count(), 1);
        assert!(stack.get(ComponentType::LODESTONE_TRACKER).is_none());
        let [UseReply::GiveItem { stack: given, .. }] = outcome.replies.as_slice() else {
            panic!("one bound compass to the inventory: {:?}", outcome.replies);
        };
        assert_eq!(given.count(), 1);
        assert_eq!(given.item().name(), "minecraft:compass");
        assert!(tracker_of(given).tracked);

        // Creative keeps the compass and gets the bound one.
        let who = looking_down(GameMode::Creative, 0.5, 0.5);
        let mut stack = item("compass", 1);
        let outcome = click_item(&mut world, &who, &mut stack, p(0, 0, 0));
        assert_eq!(outcome.result, SUCCESS);
        assert_eq!(stack.count(), 1);
        assert!(stack.get(ComponentType::LODESTONE_TRACKER).is_none());
        assert!(matches!(
            outcome.replies.as_slice(),
            [UseReply::GiveItem { .. }]
        ));

        // The level's dimension is the one written (not the dimension type's name).
        world.context().environment.level_id = "plank:custom_level";
        let who = looking_down(GameMode::Survival, 0.5, 0.5);
        let mut stack = item("compass", 1);
        click_item(&mut world, &who, &mut stack, p(0, 0, 0));
        assert_eq!(
            tracker_of(&stack).target.unwrap().dimension,
            plank_types::Identifier::parse("plank:custom_level").unwrap()
        );
    }

    #[test]
    fn moving_piston_without_its_block_entity_is_removed() {
        let mut world = MemoryWorld::new();
        let who = looking_down(GameMode::Survival, 0.5, 0.5);
        let click = |world: &mut MemoryWorld, pos: BlockPos| {
            let mut empty = ItemStack::EMPTY;
            with_context(&who, |context| {
                use_item_on(
                    world,
                    context,
                    Hand::Main,
                    &mut empty,
                    &ItemStack::EMPTY,
                    top(pos),
                )
            })
        };
        world.put(p(0, 0, 0), s("moving_piston"));
        assert_eq!(
            click(&mut world, p(0, 0, 0)).result,
            InteractionResult::Consume
        );
        assert_eq!(world.state(p(0, 0, 0)), 0);
        // With its block entity the click passes and the block stays.
        let moving_state = s("moving_piston");
        world.put(p(1, 0, 0), moving_state);
        moving::create(
            &mut world,
            p(1, 0, 0),
            MovingPiston::new(s("stone"), Direction::North, true, false),
        );
        assert!(world.block_entity(p(1, 0, 0)).is_some());
        assert_eq!(
            click(&mut world, p(1, 0, 0)).result,
            InteractionResult::Pass
        );
        assert_eq!(world.state(p(1, 0, 0)), moving_state);
    }

    /// GX: opening a fence gate by hand posts `block_open` with the player as source, closing
    /// it `block_close`.
    #[test]
    fn gate_use_posts_open_and_close() {
        let mut world = MemoryWorld::new();
        world.put(p(0, -1, 0), s("stone"));
        let gate = p(0, 0, 0);
        world.put(gate, sw("oak_fence_gate", &[("facing", "south")]));
        world.listen(gate, 16);
        let who = looking_down(GameMode::Survival, 0.5, 0.5);
        for event in [GameEvent::BLOCK_OPEN, GameEvent::BLOCK_CLOSE] {
            let mut empty = ItemStack::EMPTY;
            let outcome = with_context(&who, |context| {
                use_item_on(
                    &mut world,
                    context,
                    Hand::Main,
                    &mut empty,
                    &ItemStack::EMPTY,
                    top(gate),
                )
            });
            assert!(outcome.result.consumes_action());
            let posts = world.take_game_events();
            assert_eq!(posts.len(), 1);
            assert_eq!(posts[0].event, event);
            assert_eq!(posts[0].origin, block_center(gate));
            assert_eq!(posts[0].context.source, Some(EntityRef::Player(ME)));
        }
    }

    /// `PumpkinBlock.useItemOn`: shears carve a pumpkin into a carved pumpkin facing the
    /// clicked side (the opposite of the player's facing from a top or bottom click),
    /// dropping four pumpkin seeds just outside that face with the carve sound, wearing
    /// the shears by one, posting `shear` and counting the shears used.
    #[test]
    fn shears_carve_a_pumpkin() {
        let awards = crate::award::RecordingAwards::default();
        let mut world = MemoryWorld::new();
        world.context().award = Box::new(awards.clone());
        let pos = p(0, 0, 0);
        world.put(pos, s("pumpkin"));
        world.listen(pos, 16);
        let mut stack = item("minecraft:shears", 1);
        // Yaw 0 faces south: from the top face the carved pumpkin faces north.
        let who = Placer {
            yaw: 0.0,
            ..looking_down(GameMode::Survival, 0.5, 0.5)
        };
        let outcome = with_context(&who, |context| {
            use_item_on(
                &mut world,
                context,
                Hand::Main,
                &mut stack,
                &ItemStack::EMPTY,
                top(pos),
            )
        });
        assert_eq!(outcome.result, SUCCESS);
        assert_eq!(
            world.state(pos),
            sw("carved_pumpkin", &[("facing", "north")])
        );
        assert_eq!(stack.damage(), 1);
        let heard = sounds(&world);
        assert_eq!(heard.len(), 1);
        assert_eq!(
            (heard[0].name.as_str(), heard[0].volume, heard[0].pitch),
            ("minecraft:block.pumpkin.carve", 1.0, 1.0)
        );
        let drops: Vec<_> = world
            .context()
            .events
            .drain()
            .filter_map(|event| match event {
                WorldEvent::SpawnItem {
                    stack,
                    pos,
                    motion,
                    pickup_delay,
                    ..
                } => Some((stack, pos, motion, pickup_delay)),
                _ => None,
            })
            .collect();
        assert_eq!(drops.len(), 1);
        assert_eq!(drops[0].0, item("minecraft:pumpkin_seeds", 4));
        let at = drops[0].1;
        assert!(
            (at[0] - 0.5).abs() < 1e-9 && (at[1] - 0.1).abs() < 1e-9 && (at[2] + 0.15).abs() < 1e-9,
            "{at:?}"
        );
        // `PumpkinBlock.useItemOn` adds a plain item entity: `setDefaultPickUpDelay` is never
        // called.
        assert_eq!(drops[0].3, 0);
        let motion = drops[0].2.expect("a thrown item");
        assert_eq!(motion[1], 0.05);
        assert!((0.0..0.02).contains(&motion[0]), "{motion:?}");
        assert!((-0.05..-0.03).contains(&motion[2]), "{motion:?}");
        let posts = world.take_game_events();
        assert_eq!(posts.len(), 1);
        assert_eq!(posts[0].event, GameEvent::SHEAR);
        assert_eq!(posts[0].origin, block_center(pos));
        let log = awards.log.lock().unwrap().clone();
        assert!(
            log.iter()
                .any(|line| line == "award:7:Used:minecraft:shears:1"),
            "{log:?}"
        );
    }

    /// Shears on a pumpkin's side face make the carved pumpkin face that way, and the
    /// seeds leave that face.
    #[test]
    fn shears_carve_a_pumpkin_from_a_side() {
        let mut world = MemoryWorld::new();
        let pos = p(0, 0, 0);
        world.put(pos, s("pumpkin"));
        let mut stack = item("minecraft:shears", 1);
        let who = Placer {
            yaw: 0.0,
            ..looking_down(GameMode::Survival, 0.5, 0.5)
        };
        let hit = Hit {
            pos,
            face: Direction::East,
            location: Vec3::new(1.0, 0.5, 0.5),
            inside: false,
        };
        let outcome = with_context(&who, |context| {
            use_item_on(
                &mut world,
                context,
                Hand::Main,
                &mut stack,
                &ItemStack::EMPTY,
                hit,
            )
        });
        assert_eq!(outcome.result, SUCCESS);
        assert_eq!(
            world.state(pos),
            sw("carved_pumpkin", &[("facing", "east")])
        );
        assert_eq!(stack.damage(), 1);
        let seed_at = world
            .context()
            .events
            .drain()
            .find_map(|event| match event {
                WorldEvent::SpawnItem { pos, .. } => Some(pos),
                _ => None,
            });
        let at = seed_at.expect("seeds from the east face");
        assert!(
            (at[0] - 1.15).abs() < 1e-9 && (at[1] - 0.1).abs() < 1e-9 && (at[2] - 0.5).abs() < 1e-9,
            "{at:?}"
        );
    }

    /// `CandleBlock.useItemOn`: an empty hand puts out a lit candle (flags 11, the
    /// extinguish sound, a `block_change` game event from the player); a player who may
    /// not build leaves it lit.
    #[test]
    fn an_empty_hand_puts_out_a_lit_candle() {
        let mut world = MemoryWorld::new();
        let pos = p(0, 0, 0);
        world.put(pos, sw("candle", &[("lit", "true")]));
        world.listen(pos, 16);
        let mut empty = ItemStack::EMPTY;
        let who = looking_down(GameMode::Survival, 0.5, 0.5);
        let outcome = with_context(&who, |context| {
            use_item_on(
                &mut world,
                context,
                Hand::Main,
                &mut empty,
                &ItemStack::EMPTY,
                top(pos),
            )
        });
        assert_eq!(outcome.result, SUCCESS);
        assert!(!get_bool(world.state(pos), "lit"));
        let heard = sounds(&world);
        assert_eq!(heard.len(), 1);
        assert_eq!(heard[0].name, "minecraft:block.candle.extinguish");
        let posts = world.take_game_events();
        assert_eq!(posts.len(), 1);
        assert_eq!(posts[0].event, GameEvent::BLOCK_CHANGE);
        assert_eq!(posts[0].context.source, Some(EntityRef::Player(ME)));
        // An adventure player may not build: the candle stays lit.
        world.put(pos, sw("candle", &[("lit", "true")]));
        let mut lit = ItemStack::EMPTY;
        let who = looking_down(GameMode::Adventure, 0.5, 0.5);
        let outcome = with_context(&who, |context| {
            use_item_on(
                &mut world,
                context,
                Hand::Main,
                &mut lit,
                &ItemStack::EMPTY,
                top(pos),
            )
        });
        assert!(!outcome.result.consumes_action(), "{outcome:?}");
        assert!(get_bool(world.state(pos), "lit"));
    }

    #[test]
    fn a_water_bottle_turns_mud_blocks_into_mud() {
        use plank_data::{GameVersion, game_data};

        for version in [GameVersion::V26_3, GameVersion::V26_4] {
            game_data::with_version(version, || {
                water_bottle_turns_dirt_into_mud();
                water_bottle_creative_swap();
            });
        }
        water_bottle_bottom_face_does_nothing();
    }

    fn water_bottle_turns_dirt_into_mud() {
        use crate::interaction::bottle::water_bottle;
        use crate::world::events::Particle;
        use crate::world::game_event::GameEventContext;

        let who = looking_down(GameMode::Survival, 0.5, 0.5);
        let mut world = MemoryWorld::new();
        world.put(p(0, 0, 0), s("dirt"));
        // A listener so the posted game event is recorded.
        world.listen(p(0, 0, 0), 16);
        let mut stack = water_bottle();
        let outcome = with_context(&who, |context| {
            use_item_on(
                &mut world,
                context,
                Hand::Main,
                &mut stack,
                &ItemStack::EMPTY,
                top(p(0, 0, 0)),
            )
        });
        assert_eq!(outcome.result, SUCCESS);
        assert_eq!(world.state(p(0, 0, 0)), s("mud"));
        assert_eq!(
            (stack.item().name(), stack.count()),
            ("minecraft:glass_bottle", 1)
        );
        assert!(outcome.replies.is_empty());
        // The splash, then the empty bottle, both at the block for everyone.
        let heard = sounds(&world);
        assert_eq!(
            heard,
            [
                Heard {
                    name: "minecraft:entity.generic.splash".to_owned(),
                    pos: [0.5, 0.5, 0.5],
                    volume: 1.0,
                    pitch: 1.0,
                    except: None,
                },
                Heard {
                    name: "minecraft:item.bottle.empty".to_owned(),
                    pos: [0.5, 0.5, 0.5],
                    volume: 1.0,
                    pitch: 1.0,
                    except: None,
                },
            ]
        );
        let splash =
            plank_items::registry::id_of("minecraft:particle_type", "minecraft:splash").unwrap();
        let particles: Vec<_> = world
            .context_ref()
            .events
            .events()
            .iter()
            .filter_map(|event| match event {
                WorldEvent::Particles {
                    particle,
                    pos,
                    dist,
                    max_speed,
                    count,
                    ..
                } => Some((*particle, *pos, *dist, *max_speed, *count)),
                _ => None,
            })
            .collect();
        assert_eq!(particles.len(), 5);
        for (particle, pos, dist, max_speed, count) in particles {
            assert_eq!(particle, Particle::Simple(splash));
            assert_eq!((dist, max_speed, count), ([0.0; 3], [1.0; 3], 1));
            assert_eq!(pos[1], 1.0);
            assert!((0.0..1.0).contains(&pos[0]) && (0.0..1.0).contains(&pos[2]));
        }
        let posts = world.take_game_events();
        assert_eq!(posts.len(), 1);
        assert_eq!(posts[0].event, GameEvent::FLUID_PLACE);
        assert_eq!(posts[0].origin, block_center(p(0, 0, 0)));
        assert_eq!(posts[0].context, GameEventContext::default());
    }

    /// Creative keeps the bottle; 26.3's `createFilledResult` hands it a glass bottle unless
    /// already held, 26.4's use remainder does nothing for it.
    fn water_bottle_creative_swap() {
        use crate::interaction::bottle::water_bottle;

        let mut world = MemoryWorld::new();
        world.put(p(0, 0, 0), s("dirt"));
        let mut stack = water_bottle();
        let outcome = with_context(&looking_down(GameMode::Creative, 0.5, 0.5), |context| {
            use_item_on(
                &mut world,
                context,
                Hand::Main,
                &mut stack,
                &ItemStack::EMPTY,
                top(p(0, 0, 0)),
            )
        });
        assert_eq!(outcome.result, SUCCESS);
        assert_eq!(world.state(p(0, 0, 0)), s("mud"));
        assert_eq!(stack, water_bottle());
        let expected = if plank_data::game_data::current() == plank_data::GameVersion::V26_4 {
            Vec::new()
        } else {
            vec![UseReply::GiveItem {
                stack: item("minecraft:glass_bottle", 1),
                unless_present: true,
            }]
        };
        assert_eq!(outcome.replies, expected);
    }

    /// The bottom face does nothing.
    fn water_bottle_bottom_face_does_nothing() {
        use crate::interaction::bottle::water_bottle;

        let who = looking_down(GameMode::Survival, 0.5, 0.5);
        let mut world = MemoryWorld::new();
        world.put(p(0, 0, 0), s("dirt"));
        let mut stack = water_bottle();
        let outcome = with_context(&who, |context| {
            use_item_on(
                &mut world,
                context,
                Hand::Main,
                &mut stack,
                &ItemStack::EMPTY,
                Hit {
                    face: Direction::Down,
                    ..top(p(0, 0, 0))
                },
            )
        });
        assert_eq!(outcome.result, InteractionResult::Pass);
        assert_eq!(world.state(p(0, 0, 0)), s("dirt"));
        assert_eq!(stack, water_bottle());
        assert!(sounds(&world).is_empty());
    }

    #[test]
    fn doors_and_gates_toggle_with_their_sounds() {
        let mut world = MemoryWorld::new();
        world.put(p(0, -1, 0), s("stone"));
        world.put(p(0, 0, 0), sw("bamboo_fence_gate", &[("facing", "south")]));
        world.put(p(1, -1, 0), s("stone"));
        world.put(p(1, 0, 0), sw("oak_fence_gate", &[("facing", "south")]));
        let who = looking_down(GameMode::Survival, 0.5, 0.5);
        for (pos, sound) in [
            (p(0, 0, 0), "minecraft:block.bamboo_wood_fence_gate.open"),
            (p(1, 0, 0), "minecraft:block.fence_gate.open"),
        ] {
            world.context().events.drain();
            let mut empty = ItemStack::EMPTY;
            let outcome = with_context(&who, |context| {
                use_item_on(
                    &mut world,
                    context,
                    Hand::Main,
                    &mut empty,
                    &ItemStack::EMPTY,
                    top(pos),
                )
            });
            assert_eq!(outcome.result, SUCCESS);
            assert!(get_bool(world.state(pos), "open"));
            let heard = sounds(&world);
            assert_eq!(heard.len(), 1);
            assert_eq!((heard[0].name.as_str(), heard[0].except), (sound, Some(ME)));
        }
    }

    /// `SignBlock.useItemOn`: a dye that changes the text colour awards the item-used
    /// statistic and posts `block_change` at the sign with the player and the sign's
    /// state, before the dye is consumed.
    #[test]
    fn sign_dye_posts_block_change_and_awards_the_use() {
        use plank_nbt::Tag;

        use crate::award::RecordingAwards;
        use crate::entity::EntityRef;
        use crate::world::game_event::{GameEvent, block_center};

        let mut world = MemoryWorld::new();
        let pos = p(0, 0, 0);
        let sign_state = sw("oak_sign", &[("rotation", "0")]);
        world.put(pos, sign_state);
        let kind = plank_data::registry::static_registry("minecraft:block_entity_type")
            .and_then(|r| r.id_of("minecraft:sign"))
            .unwrap();
        let mut entity =
            crate::blocks::families::block_entity::new_with_defaults(kind, pos.x, pos.y, pos.z)
                .unwrap();
        let mut front = crate::blocks::sign::text(&entity.nbt, true);
        front.insert("messages", Tag::List(vec![Tag::String("Hello".to_owned())]));
        entity.nbt.insert("front_text", Tag::Compound(front));
        world.put_block_entity(pos, entity);
        world.listen(pos, 16);
        let awards = RecordingAwards::default();
        world.context().award = Box::new(awards.clone());

        let who = looking_down(GameMode::Survival, 0.5, 3.5);
        let mut dye = item("minecraft:red_dye", 2);
        let outcome = with_context(&who, |context| {
            use_item_on(
                &mut world,
                context,
                Hand::Main,
                &mut dye,
                &ItemStack::EMPTY,
                top(pos),
            )
        });
        assert_eq!(outcome.result, SUCCESS);
        assert_eq!(dye.count(), 1, "the dye is consumed");
        let posts = world.take_game_events();
        assert_eq!(
            posts.iter().map(|post| post.event).collect::<Vec<_>>(),
            [GameEvent::BLOCK_CHANGE]
        );
        assert_eq!(posts[0].origin, block_center(pos));
        assert_eq!(posts[0].context.source, Some(EntityRef::Player(ME)));
        assert_eq!(posts[0].context.affected_state, Some(sign_state));
        let log = awards.log.lock().unwrap().clone();
        assert!(
            log.contains(&"award:7:Used:minecraft:red_dye:1".to_owned()),
            "the item-used statistic is awarded once: {log:?}"
        );
        assert_eq!(
            log.iter().filter(|line| line.contains(":Used:")).count(),
            1,
            "exactly one item-used award: {log:?}"
        );
    }

    /// `BoatItem.use` and `MinecartItem.useOn` post `entity_place`: the boat at the ray's
    /// hit with no state, the cart at the rail's block centre with the state under the rail.
    #[test]
    fn boats_and_minecarts_post_entity_place() {
        let mut world = MemoryWorld::new();
        world.put(p(0, -1, 0), s("stone"));
        world.listen(p(0, 4, 0), 16);
        let who = looking_down(GameMode::Survival, 0.5, 0.5);
        let mut stack = item("oak_boat", 1);
        let outcome = use_held(&mut world, &who, &mut stack, &mut ItemUse::new(4.5));
        assert_eq!(outcome.result, SUCCESS);
        let posts = world.take_game_events();
        assert_eq!(posts.len(), 1, "{posts:?}");
        assert_eq!(posts[0].event, GameEvent::ENTITY_PLACE);
        assert!(posts[0].origin.distance_squared(Vec3::new(0.5, 0.0, 0.5)) < 1.0e-8);
        assert_eq!(posts[0].context.source, Some(EntityRef::Player(ME)));
        assert_eq!(posts[0].context.affected_state, None);

        let mut world = MemoryWorld::new();
        world.put(p(0, -1, 0), s("white_wool"));
        world.put(p(0, 0, 0), s("rail"));
        world.listen(p(0, 4, 0), 16);
        let who = Placer {
            secondary_use: true,
            ..looking_down(GameMode::Survival, 0.5, 0.5)
        };
        let mut stack = item("minecart", 1);
        let outcome = with_context(&who, |context| {
            use_item_on(
                &mut world,
                context,
                Hand::Main,
                &mut stack,
                &ItemStack::EMPTY,
                top(p(0, 0, 0)),
            )
        });
        assert_eq!(outcome.result, SUCCESS);
        let posts = world.take_game_events();
        assert_eq!(posts.len(), 1, "{posts:?}");
        assert_eq!(posts[0].event, GameEvent::ENTITY_PLACE);
        assert_eq!(posts[0].origin, block_center(p(0, 0, 0)));
        assert_eq!(posts[0].context.source, Some(EntityRef::Player(ME)));
        assert_eq!(posts[0].context.affected_state, Some(s("white_wool")));
        assert!(posts[0].context.source_flags.stepping_carefully);
    }

    fn item_with(name: &str, components: plank_nbt::Compound) -> ItemStack {
        plank_mojang::testing::install_registries().expect("official server jar");
        let stored = plank_nbt::Compound::new()
            .with("id", name)
            .with("count", 1)
            .with("components", components);
        ItemStack::from_nbt(&stored).unwrap()
    }

    /// Places `stack` on a stone block through a use packet; the block is at (0, 0, 0).
    fn place_on_stone(mut stack: ItemStack) -> plank_nbt::Compound {
        let who = looking_down(GameMode::Survival, 3.5, 0.5);
        let mut world = MemoryWorld::new();
        world.put(p(0, -1, 0), s("stone"));
        let outcome = with_context(&who, |context| {
            use_item_on(
                &mut world,
                context,
                Hand::Main,
                &mut stack,
                &ItemStack::EMPTY,
                top(p(0, -1, 0)),
            )
        });
        assert_eq!(outcome.result, SUCCESS);
        world.block_entity(p(0, 0, 0)).unwrap().nbt.clone()
    }

    fn contained(slot: i32, name: &str, count: i32) -> plank_nbt::Tag {
        let item = plank_nbt::Compound::new()
            .with("id", name)
            .with("count", count);
        let entry = plank_nbt::Compound::new()
            .with("slot", slot)
            .with("item", item);
        plank_nbt::Tag::List(vec![plank_nbt::Tag::Compound(entry)])
    }

    fn component_kept(nbt: &plank_nbt::Compound, key: &str) -> bool {
        nbt.compound("components")
            .is_some_and(|kept| kept.contains_key(key))
    }

    /// A decorated pot takes slot 0 of the item's `container` as its item; its own item and
    /// sherds come from the components alone.
    #[test]
    fn a_placed_decorated_pot_takes_the_first_slot_of_its_container() {
        use plank_nbt::Compound;
        let filled =
            Compound::new().with("minecraft:container", contained(0, "minecraft:diamond", 64));
        let nbt = place_on_stone(item_with("minecraft:decorated_pot", filled));
        let held = nbt.compound("item").expect("the pot holds the stack");
        assert_eq!(held.string("id"), Some("minecraft:diamond"));
        assert_eq!(held.int("count"), Some(64));
        assert!(!component_kept(&nbt, "minecraft:container"));

        let stored = Compound::new().with("id", "minecraft:decorated_pot").with(
            "item",
            Compound::new()
                .with("id", "minecraft:stone")
                .with("count", 1),
        );
        let later = Compound::new()
            .with("minecraft:container", contained(1, "minecraft:diamond", 1))
            .with("minecraft:block_entity_data", stored);
        let nbt = place_on_stone(item_with("minecraft:decorated_pot", later));
        assert_eq!(nbt.get("item"), None);
        assert!(!component_kept(&nbt, "minecraft:container"));
    }

    /// Only a container that fills from loot tables takes `container_loot`.
    #[test]
    fn container_loot_stays_a_component_on_a_furnace() {
        use plank_nbt::Compound;
        let loot = || {
            Compound::new().with(
                "minecraft:container_loot",
                Compound::new().with("loot_table", "minecraft:chests/simple_dungeon"),
            )
        };
        let chest = place_on_stone(item_with("minecraft:chest", loot()));
        assert!(chest.string("LootTable").is_some());
        assert!(!component_kept(&chest, "minecraft:container_loot"));
        let furnace = place_on_stone(item_with("minecraft:furnace", loot()));
        assert_eq!(furnace.get("LootTable"), None);
        assert!(component_kept(&furnace, "minecraft:container_loot"));
    }

    /// A head saves its name as `custom_name`; other block entities as `CustomName`.
    #[test]
    fn a_named_head_saves_its_name_under_custom_name() {
        let named = || plank_nbt::Compound::new().with("minecraft:custom_name", "Head");
        for head in ["minecraft:player_head", "minecraft:zombie_head"] {
            let nbt = place_on_stone(item_with(head, named()));
            assert_eq!(nbt.string("custom_name"), Some("Head"), "{head}");
            assert_eq!(nbt.get("CustomName"), None, "{head}");
        }
        let chest = place_on_stone(item_with("minecraft:chest", named()));
        assert_eq!(chest.string("CustomName"), Some("Head"));
        assert_eq!(chest.get("custom_name"), None);
    }

    /// The level events in the outbox with the player left out: (event, pos, except).
    fn level_events_except(world: &MemoryWorld) -> Vec<(i32, BlockPos, Option<i32>)> {
        world
            .context_ref()
            .events
            .events()
            .iter()
            .filter_map(|event| match event {
                WorldEvent::LevelEvent {
                    event, pos, except, ..
                } => Some((*event, *pos, *except)),
                _ => None,
            })
            .collect()
    }

    const WAX_SOUND: &str = "minecraft:item.honeycomb.wax_on";

    /// `HoneycombItem.useOn`: the waxed twin keeps the state's properties (both halves of a
    /// door), one honeycomb is used, the wax sound and level event 3003 reach everyone but
    /// the user and `block_change` is posted; blocks without a waxed twin pass.
    #[test]
    fn honeycomb_waxes_copper_blocks_keeping_properties() {
        let awards = crate::award::RecordingAwards::default();
        let mut world = MemoryWorld::new();
        world.context().award = Box::new(awards.clone());
        let stairs = p(0, 0, 0);
        let properties = [("facing", "east"), ("half", "top"), ("shape", "straight")];
        world.put(stairs, sw("cut_copper_stairs", &properties));
        world.listen(stairs, 16);
        let who = looking_down(GameMode::Survival, 0.5, 0.5);
        let mut stack = item("minecraft:honeycomb", 3);
        let outcome = click_item(&mut world, &who, &mut stack, stairs);
        assert_eq!(outcome.result, SUCCESS);
        assert_eq!(
            world.state(stairs),
            sw("waxed_cut_copper_stairs", &properties)
        );
        assert_eq!(stack.count(), 2);
        let heard = sounds(&world);
        assert_eq!(
            heard,
            [Heard {
                name: WAX_SOUND.to_owned(),
                pos: [0.5, 0.5, 0.5],
                volume: 1.0,
                pitch: 1.0,
                except: Some(ME),
            }]
        );
        assert_eq!(level_events_except(&world), [(3003, stairs, Some(ME))]);
        let posts = world.take_game_events();
        assert_eq!(posts.len(), 1, "{posts:?}");
        assert_eq!(posts[0].event, GameEvent::BLOCK_CHANGE);
        assert_eq!(posts[0].context.source, Some(EntityRef::Player(ME)));
        assert_eq!(posts[0].context.affected_state, Some(world.state(stairs)));
        let log = awards.log.lock().unwrap().clone();
        assert!(
            log.contains(&"award:7:Used:minecraft:honeycomb:1".to_owned()),
            "{log:?}"
        );

        // Waxed already, and not copper: nothing happens.
        for (name, pos) in [("waxed_cut_copper_stairs", stairs), ("stone", p(2, 0, 0))] {
            world.put(pos, s(name));
            world.context().events.drain();
            let outcome = click_item(&mut world, &who, &mut stack, pos);
            assert_eq!(outcome.result, InteractionResult::Pass, "{name}");
            assert_eq!(world.state(pos), s(name));
            assert_eq!(stack.count(), 2);
            assert!(sounds(&world).is_empty());
        }

        // A door's other half follows; creative keeps the stack. Sneaking, so the door is
        // not opened first.
        let lower = p(4, 0, 0);
        let upper = p(4, 1, 0);
        let half = |block: &str, half: &str| sw(block, &[("facing", "west"), ("half", half)]);
        world.put(p(4, -1, 0), s("stone"));
        world.put(lower, half("copper_door", "lower"));
        world.put(upper, half("copper_door", "upper"));
        let creative = Placer {
            secondary_use: true,
            ..looking_down(GameMode::Creative, 4.5, 0.5)
        };
        let mut stack = item("minecraft:honeycomb", 1);
        let outcome = click_item(&mut world, &creative, &mut stack, lower);
        assert_eq!(outcome.result, SUCCESS);
        assert_eq!(world.state(lower), half("waxed_copper_door", "lower"));
        assert_eq!(world.state(upper), half("waxed_copper_door", "upper"));
        assert_eq!(stack.count(), 1);
    }

    /// Waxing one half of a double copper chest waxes both and keeps their contents; each
    /// half gets its game event and level event, and the sound plays twice at the clicked
    /// half.
    #[test]
    fn honeycomb_waxes_a_double_copper_chest() {
        use plank_nbt::Tag;

        let mut world = MemoryWorld::new();
        let left = p(0, 0, 0);
        let right = p(1, 0, 0);
        let chest = |block: &str, kind: &str| sw(block, &[("facing", "north"), ("type", kind)]);
        world.put(left, chest("copper_chest", "left"));
        world.put(right, chest("copper_chest", "right"));
        let kind = plank_data::registry::static_registry("minecraft:block_entity_type")
            .and_then(|r| r.id_of("minecraft:chest"))
            .unwrap();
        for pos in [left, right] {
            let mut entity =
                crate::blocks::families::block_entity::new_with_defaults(kind, pos.x, pos.y, pos.z)
                    .unwrap();
            entity.nbt.insert("CustomName", Tag::String("kept".into()));
            world.put_block_entity(pos, entity);
        }
        world.listen(left, 16);
        let who = Placer {
            secondary_use: true,
            ..looking_down(GameMode::Survival, 0.5, 0.5)
        };
        let mut stack = item("minecraft:honeycomb", 2);
        let outcome = click_item(&mut world, &who, &mut stack, left);
        assert_eq!(outcome.result, SUCCESS);
        assert_eq!(world.state(left), chest("waxed_copper_chest", "left"));
        assert_eq!(world.state(right), chest("waxed_copper_chest", "right"));
        assert_eq!(stack.count(), 1);
        for pos in [left, right] {
            let entity = world.block_entity(pos).expect("the chest keeps its entity");
            assert_eq!(entity.nbt.string("CustomName"), Some("kept"));
        }
        let heard = sounds(&world);
        assert_eq!(
            heard
                .iter()
                .map(|h| (h.name.as_str(), h.pos))
                .collect::<Vec<_>>(),
            [(WAX_SOUND, [0.5, 0.5, 0.5]); 2]
        );
        assert_eq!(
            level_events_except(&world),
            [(3003, left, Some(ME)), (3003, right, Some(ME))]
        );
        let posts = world.take_game_events();
        assert_eq!(
            posts.iter().map(|post| post.origin).collect::<Vec<_>>(),
            [block_center(left), block_center(right)]
        );
    }

    /// Paper's `EntityChangeBlockEvent` cancel: the block and the honeycomb stay, and a
    /// survival player gets the held slot resent.
    #[test]
    fn honeycomb_waxing_can_be_cancelled() {
        use std::sync::Arc;

        use crate::hooks::HookId;
        use crate::hooks::recording::{Answer, RecordingHooks};

        let mut world = MemoryWorld::new();
        let pos = p(0, 0, 0);
        world.put(pos, s("copper_block"));
        let hooks = Arc::new(RecordingHooks::new());
        hooks.answer(HookId::EntityChangeBlock, Answer::Cancel);
        world.context().hooks = hooks;
        for (mode, resync) in [(GameMode::Survival, true), (GameMode::Creative, false)] {
            let who = looking_down(mode, 0.5, 0.5);
            let mut stack = item("minecraft:honeycomb", 2);
            let outcome = click_item(&mut world, &who, &mut stack, pos);
            assert_eq!(outcome.result, InteractionResult::Pass);
            assert_eq!(world.state(pos), s("copper_block"));
            assert_eq!(stack.count(), 2);
            assert_eq!(
                outcome.replies,
                if resync {
                    vec![UseReply::ResyncHeldSlot {
                        hand: Hand::Main,
                        all: false,
                    }]
                } else {
                    Vec::new()
                },
                "{mode:?}"
            );
            assert!(sounds(&world).is_empty());
        }
    }

    /// `ShearsItem.useOn`: a growing plant head goes to its last age so it stops growing;
    /// the shears take one damage.
    #[test]
    fn shears_stop_a_growing_plant_head() {
        let mut world = MemoryWorld::new();
        let pos = p(0, 0, 0);
        world.listen(pos, 16);
        let who = looking_down(GameMode::Survival, 0.5, 0.5);
        for head in ["kelp", "weeping_vines", "twisting_vines", "cave_vines"] {
            world.put(pos, sw(head, &[("age", "3")]));
            world.context().events.drain();
            let mut stack = item("minecraft:shears", 1);
            let outcome = click_item(&mut world, &who, &mut stack, pos);
            assert_eq!(outcome.result, SUCCESS, "{head}");
            assert_eq!(world.state(pos), sw(head, &[("age", "25")]), "{head}");
            assert_eq!(stack.damage(), 1, "{head}");
            let heard = sounds(&world);
            assert_eq!(
                heard
                    .iter()
                    .map(|h| (h.name.as_str(), h.except))
                    .collect::<Vec<_>>(),
                [("minecraft:block.growing_plant.crop", Some(ME))],
                "{head}"
            );
            let posts = world.take_game_events();
            assert_eq!(posts.len(), 1, "{head}: {posts:?}");
            assert_eq!(posts[0].event, GameEvent::BLOCK_CHANGE);
            assert_eq!(posts[0].context.affected_state, Some(world.state(pos)));
        }
        // At its last age already, or a body block: nothing.
        for state in [sw("kelp", &[("age", "25")]), s("kelp_plant")] {
            world.put(pos, state);
            let mut stack = item("minecraft:shears", 1);
            let outcome = click_item(&mut world, &who, &mut stack, pos);
            assert_eq!(outcome.result, InteractionResult::Pass);
            assert_eq!((world.state(pos), stack.damage()), (state, 0));
        }
        // Creative shears are not worn.
        world.put(pos, sw("kelp", &[("age", "0")]));
        let creative = looking_down(GameMode::Creative, 0.5, 0.5);
        let mut stack = item("minecraft:shears", 1);
        assert_eq!(
            click_item(&mut world, &creative, &mut stack, pos).result,
            SUCCESS
        );
        assert_eq!(stack.damage(), 0);
        // Cave vines with berries: the harvest comes first; sneaking cuts and keeps them.
        let berries = sw("cave_vines", &[("age", "3"), ("berries", "true")]);
        world.put(pos, berries);
        let mut stack = item("minecraft:shears", 1);
        click_item(&mut world, &who, &mut stack, pos);
        assert_eq!(
            world.state(pos),
            sw("cave_vines", &[("age", "3"), ("berries", "false")])
        );
        assert_eq!(stack.damage(), 0);
        world.put(pos, berries);
        let sneaking = Placer {
            secondary_use: true,
            ..looking_down(GameMode::Survival, 0.5, 0.5)
        };
        click_item(&mut world, &sneaking, &mut stack, pos);
        assert_eq!(
            world.state(pos),
            sw("cave_vines", &[("age", "25"), ("berries", "true")])
        );
    }

    /// A world with a fence at `(2, 0, 0)` and a cow led by the player `ME`.
    fn fence_and_led_cow(fence: &str) -> (MemoryWorld, BlockPos, i32) {
        use crate::entity::mob::leash;
        use crate::world::PlayerFacts;

        let mut world = MemoryWorld::new();
        for x in -1..5 {
            for z in -1..3 {
                world.put(p(x, -1, z), s("stone"));
            }
        }
        let pos = p(2, 0, 0);
        world.put(pos, s(fence));
        world.add_player(PlayerFacts::standing(ME, Vec3::new(0.5, 0.0, 0.5)));
        let cow = world.add_mob("minecraft:cow", Vec3::new(1.5, 0.0, 1.5));
        assert!(leash::set_leashed_to(
            &mut world,
            cow,
            EntityRef::Player(ME)
        ));
        (world, pos, cow)
    }

    /// `FenceBlock.useWithoutItem`: a click with the main hand on a fence ties the player's
    /// led mobs to a knot, whatever the held item; without such mobs it passes.
    #[test]
    fn a_fence_click_ties_led_mobs() {
        use crate::entity::leash::Holder;
        use crate::entity::mob::leash;

        let who = Placer {
            uuid: u128::from(ME.cast_unsigned()),
            ..looking_down(GameMode::Survival, 0.5, 0.5)
        };
        let click = |world: &mut MemoryWorld, who: &Placer, hand: Hand, held: &str, pos| {
            let mut stack = if held.is_empty() {
                ItemStack::EMPTY
            } else {
                item(held, 1)
            };
            with_context(who, |context| {
                use_item_on(
                    world,
                    context,
                    hand,
                    &mut stack,
                    &ItemStack::EMPTY,
                    top(pos),
                )
            })
        };
        let tied = |world: &MemoryWorld, pos| leash::leashables_held_by(world, Holder::Knot(pos));

        for (fence, held) in [
            ("oak_fence", ""),
            ("oak_fence", "minecraft:stick"),
            ("nether_brick_fence", ""),
        ] {
            let (mut world, pos, cow) = fence_and_led_cow(fence);
            let outcome = click(&mut world, &who, Hand::Main, held, pos);
            assert_eq!(
                outcome.result,
                InteractionResult::Success(SwingSource::Server),
                "{fence} {held}"
            );
            assert!(leash::find_knot(&world, pos).is_some());
            assert_eq!(tied(&world, pos), [cow]);
        }

        // The off hand does not tie, nor a sneaking player with something in hand.
        let (mut world, pos, _) = fence_and_led_cow("oak_fence");
        let outcome = click(&mut world, &who, Hand::Off, "", pos);
        assert_eq!(outcome.result, InteractionResult::Pass);
        let sneaking = Placer {
            secondary_use: true,
            ..who
        };
        let outcome = click(&mut world, &sneaking, Hand::Main, "minecraft:stick", pos);
        assert_eq!(outcome.result, InteractionResult::Pass);
        assert!(leash::find_knot(&world, pos).is_none());
        // Nobody led: the click passes and leaves no knot.
        let (mut world, pos, cow) = fence_and_led_cow("oak_fence");
        leash::drop_leash(
            &mut world,
            cow,
            false,
            crate::hooks::UnleashReason::PlayerUnleash,
        );
        let outcome = click(&mut world, &who, Hand::Main, "", pos);
        assert_eq!(outcome.result, InteractionResult::Pass);
        assert!(leash::find_knot(&world, pos).is_none());
        // A fence gate is no fence: it opens.
        let (mut world, pos, _) = fence_and_led_cow("oak_fence_gate");
        click(&mut world, &who, Hand::Main, "", pos);
        assert!(get_bool(world.state(pos), "open"));
        assert!(leash::find_knot(&world, pos).is_none());
    }

    /// `LightBlock` as Paper has it: only a light item in the clicking hand reaches the
    /// block, a game master then cycles its level, anyone else consumes the click.
    #[test]
    fn light_block_cycles_for_game_masters_holding_light() {
        let mut world = MemoryWorld::new();
        let pos = p(0, 0, 0);
        let light = |level: &str| sw("light", &[("level", level), ("waterlogged", "false")]);
        let master = Placer {
            op_level: 2,
            ..looking_down(GameMode::Creative, 0.5, 0.5)
        };
        for (from, to) in [("3", "4"), ("15", "0")] {
            world.put(pos, light(from));
            let mut stack = item("minecraft:light", 1);
            let outcome = click_item(&mut world, &master, &mut stack, pos);
            assert_eq!(
                outcome.result,
                InteractionResult::Success(SwingSource::Server)
            );
            assert_eq!(world.state(pos), light(to));
        }
        // Not a game master: consumed, neither cycled nor built against.
        for who in [
            looking_down(GameMode::Creative, 0.5, 0.5),
            Placer {
                op_level: 4,
                ..looking_down(GameMode::Survival, 0.5, 0.5)
            },
        ] {
            world.put(pos, light("7"));
            let mut stack = item("minecraft:light", 1);
            let outcome = click_item(&mut world, &who, &mut stack, pos);
            assert_eq!(outcome.result, InteractionResult::Consume);
            assert_eq!((world.state(pos), stack.count()), (light("7"), 1));
            assert_eq!(world.state(p(0, 1, 0)), 0);
        }
        // An empty hand and another item leave the block alone.
        world.put(pos, light("7"));
        let mut empty = ItemStack::EMPTY;
        let outcome = click_item(&mut world, &master, &mut empty, pos);
        assert_eq!(outcome.result, InteractionResult::Pass);
        let mut stack = item("minecraft:stick", 1);
        let outcome = click_item(&mut world, &master, &mut stack, pos);
        assert_eq!(outcome.result, InteractionResult::Pass);
        assert_eq!(world.state(pos), light("7"));
    }

    /// An oak sign at `(0, 0, 0)` whose front first line runs a command.
    fn click_sign(world: &mut MemoryWorld, waxed: bool) -> BlockPos {
        use plank_nbt::{Compound, Tag};

        let pos = p(0, 0, 0);
        world.put(pos, sw("oak_sign", &[("rotation", "0")]));
        let kind = plank_data::registry::static_registry("minecraft:block_entity_type")
            .and_then(|r| r.id_of("minecraft:sign"))
            .unwrap();
        let mut entity =
            crate::blocks::families::block_entity::new_with_defaults(kind, pos.x, pos.y, pos.z)
                .unwrap();
        let line = Compound::new().with("text", "go").with(
            "click_event",
            Tag::Compound(
                Compound::new()
                    .with("action", "run_command")
                    .with("command", "say hi"),
            ),
        );
        let mut front = crate::blocks::sign::text(&entity.nbt, true);
        front.insert(
            "messages",
            Tag::List(vec![
                Tag::Compound(line),
                Tag::Compound(Compound::new().with("text", "")),
                Tag::Compound(Compound::new().with("text", "")),
                Tag::Compound(Compound::new().with("text", "")),
            ]),
        );
        entity.nbt.insert("front_text", Tag::Compound(front));
        entity.nbt.insert("is_waxed", Tag::Byte(i8::from(waxed)));
        entity.nbt.insert("allow_op_features", Tag::Byte(1));
        world.put_block_entity(pos, entity);
        pos
    }

    /// `SignBlock.useWithoutItem`: a side with a click command does not open the editor,
    /// and a waxed one still plays its refusal sound.
    #[test]
    fn a_sign_with_a_click_command_does_not_open_the_editor() {
        let who = looking_down(GameMode::Survival, 0.5, 3.5);
        for waxed in [false, true] {
            let mut world = MemoryWorld::new();
            let pos = click_sign(&mut world, waxed);
            let mut empty = ItemStack::EMPTY;
            let outcome = click_item(&mut world, &who, &mut empty, pos);
            assert_eq!(
                outcome.result,
                InteractionResult::Success(SwingSource::Server)
            );
            assert!(
                !outcome
                    .replies
                    .iter()
                    .any(|reply| matches!(reply, UseReply::OpenSignEditor { .. })),
                "waxed {waxed}: {:?}",
                outcome.replies
            );
            assert_eq!(sounds(&world).len(), usize::from(waxed));
        }
    }

    /// `HoneycombItem.tryApplyToSign`: waxing a sign plays the wax sound for everyone with
    /// level event 3003.
    #[test]
    fn waxing_a_sign_plays_the_wax_sound() {
        let mut world = MemoryWorld::new();
        let pos = click_sign(&mut world, false);
        let who = looking_down(GameMode::Survival, 0.5, 3.5);
        let mut stack = item("minecraft:honeycomb", 1);
        let outcome = click_item(&mut world, &who, &mut stack, pos);
        assert_eq!(outcome.result, SUCCESS);
        assert_eq!(level_events_except(&world), [(3003, pos, None)]);
        assert_eq!(
            sounds(&world)
                .iter()
                .map(|h| (h.name.as_str(), h.except))
                .collect::<Vec<_>>(),
            [(WAX_SOUND, None)]
        );
    }
}
