//! `use_item_on` and `use_item` dispatch: block use first, then the held item (BI §1.6,
//! §2.1, `ServerPlayerGameMode.useItemOn`/`useItem`).
//!
//! [`use_item_on`]:
//!
//! 1. spectators only open menus (the container hook) and do nothing else;
//! 2. unless the player sneaks with something in a hand, the clicked block reacts first:
//!    its `useItemOn` (redstone ore and note blocks through [`redstone::interact`]; sign
//!    applicators; a hanging sign item clicked under a hanging sign passes through; lecterns;
//!    a shovel douses a lit campfire), then, for the main hand, its `useWithoutItem` (sign
//!    editor, doors, trapdoors and fence gates opened by hand, the redstone blocks through
//!    [`redstone::interact`], and containers and other menu blocks through
//!    [`ContainerUse`]);
//! 3. otherwise the item is used on the block (`ItemStack.useOn`): adventure players need a
//!    matching `can_place_on`; block items place their block with Paper's capture and
//!    replay ([`super::place`]); items with a `block_transformer` (axes, hoes, shovels) swap
//!    the clicked block's state, also under the capture; creative players keep their count.
//!
//! [`use_item`] handles items used without a block target: buckets
//! ([`super::bucket::use_item`], M9) and the items that place on water (lily pads, frogspawn).
//!
//! Containers are another package's: the app passes `plank_game::container::use_block` (or
//! anything with the [`ContainerUse`] signature) and it is asked whenever a block's
//! `useWithoutItem` would run and no family here consumed the click.

use plank_items::ItemStack;
use plank_items::components::{ComponentType, ComponentValue};
use plank_types::{BlockPos, GameMode, Vec3};

use super::place::{Placed, place_block_item};
use super::place_context::{Hand, Hit, Placer};
use crate::blocks::families::state::{self, get, get_bool, get_dir, name, with_bool, with_dir};
use crate::blocks::families::{self, Family, family, tier2_campfire, tier2_lectern, tier2_tools};
use crate::blocks::sign::{self, Applicator, SignEditors};
use crate::loot::random::RandomSource;
use crate::redstone;
use crate::world::events::{SoundSource, WorldEvent};
use crate::world::flags::UpdateFlags;
use crate::world::{BlockWorld, Direction, relative};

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
    /// Refused.
    Fail,
    /// The block wants the empty-hand interaction to run (`TRY_WITH_EMPTY_HAND`).
    TryWithEmptyHand,
    /// Done, with an arm swing.
    Success(SwingSource),
    /// Done, without a swing (`CONSUME`).
    Consume,
}

impl InteractionResult {
    /// `consumesAction`.
    pub const fn consumes_action(self) -> bool {
        matches!(self, Self::Success(_) | Self::Consume)
    }

    /// The swing of a success.
    pub const fn swing(self) -> SwingSource {
        match self {
            Self::Success(source) => source,
            _ => SwingSource::None,
        }
    }
}

/// A reply the server sends to the user directly.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UseReply {
    /// `block_update` of the sign, then `open_sign_editor` for this side.
    OpenSignEditor {
        /// The sign.
        pos: BlockPos,
        /// The front side.
        front: bool,
    },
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
    const fn of(result: InteractionResult) -> Self {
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
/// pitches) and the container hook.
pub struct UseContext<'a, 'h> {
    /// The player.
    pub placer: &'a Placer,
    /// Sign editor rights.
    pub signs: &'a mut SignEditors,
    /// The level random.
    pub random: &'a mut dyn RandomSource,
    /// Containers (package M).
    pub containers: &'a mut ContainerUse<'h>,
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
    let placer = context.placer;
    let pos = hit.pos;
    let state = world.state(pos);
    if placer.mode == GameMode::Spectator {
        let result = (context.containers)(world, placer, pos, state);
        if result.is_none() && !is_portal(state) {
            // Paper: a spectator's click on a block without a menu is an interaction
            // cancelled for the block: the held slot is resent and the click counts as a
            // (predicted) success.
            return UseOutcome {
                result: InteractionResult::Success(SwingSource::Client),
                replies: vec![UseReply::ResyncHeldSlot {
                    hand,
                    all: client_predicts_interaction(placer, state, stack),
                }],
            };
        }
        return UseOutcome::of(if result.is_some_and(InteractionResult::consumes_action) {
            InteractionResult::Consume
        } else {
            InteractionResult::Pass
        });
    }
    let something_in_hands = !stack.is_empty() || !other_hand.is_empty();
    let suppress_block = placer.secondary_use && something_in_hands;
    if !suppress_block {
        let outcome = block_use_item_on(world, context, hand, stack, state, hit);
        let result = outcome.result;
        if result.consumes_action() {
            return outcome;
        }
        if result == InteractionResult::TryWithEmptyHand && hand == Hand::Main {
            let outcome = block_use_without_item(world, context, state, hit);
            if outcome.result.consumes_action() {
                return outcome;
            }
        }
    }
    if stack.is_empty() {
        return UseOutcome::of(InteractionResult::Pass);
    }
    let before = stack.clone();
    let used = item_use_on(world, context, hand, stack, other_hand, hit);
    if placer.infinite_materials() {
        // `hasInfiniteMaterials`: the count is restored after the use.
        *stack = before.copy_with_count(before.count());
    }
    used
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
    let Placed { result, replies } =
        place_block_item(world, placer, hand, stack, hit, context.signs, true);
    if result.consumes_action() {
        return UseOutcome { result, replies };
    }
    if let Some(transformed) =
        tier2_tools::transform_block(world, placer, context.random, hand, stack, other_hand, hit)
    {
        return transformed;
    }
    UseOutcome { result, replies }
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
    if let Some(outcome) = redstone::interact::use_item_on(world, context, hand, stack, state, hit)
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
    UseOutcome::of(sign_use_item_on(world, context, stack, state, hit))
}

/// `SignBlock.useItemOn`: applicators (dyes, glow and ink sacs, honeycomb); a hanging sign
/// item clicked under a ceiling hanging sign passes through.
fn sign_use_item_on(
    world: &mut dyn BlockWorld,
    context: &mut UseContext<'_, '_>,
    stack: &mut ItemStack,
    state: u16,
    hit: Hit,
) -> InteractionResult {
    if !sign::is_sign(state) {
        return InteractionResult::TryWithEmptyHand;
    }
    let pos = hit.pos;
    let Some(entity) = world.block_entity(pos) else {
        return InteractionResult::Pass;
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
        return InteractionResult::Pass;
    }
    let applicator = Applicator::of_item(stack.item().name()).filter(|_| !stack.is_empty());
    let Some(applicator) = applicator.filter(|_| placer.may_build()) else {
        return InteractionResult::TryWithEmptyHand;
    };
    if sign::is_waxed(&entity.nbt) || context.signs.other_is_editing(pos, placer.uuid) {
        return InteractionResult::TryWithEmptyHand;
    }
    let front = sign::is_facing_front(state, pos, placer.feet);
    if !sign::apply(world, pos, front, applicator) {
        return InteractionResult::TryWithEmptyHand;
    }
    if !placer.infinite_materials() {
        stack.shrink(1);
    }
    InteractionResult::Success(SwingSource::Client)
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
        _ => {
            if let Some(outcome) = redstone::interact::use_without_item(world, context, state, hit)
            {
                return outcome;
            }
            UseOutcome::of(
                (context.containers)(world, placer, pos, state).unwrap_or(InteractionResult::Pass),
            )
        }
    }
}

/// `SignBlock.useWithoutItem`: a waxed sign plays its refusal sound; otherwise the editor
/// opens on the side the player faces, when nobody else edits it, the player may build and
/// the side holds only plain text.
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
    if sign::is_waxed(&entity.nbt) {
        sign::play_block_sound(world, pos, sign::waxed_fail_sound(state));
        return UseOutcome::of(InteractionResult::Success(SwingSource::Server));
    }
    let text = sign::text(&entity.nbt, front);
    if !signs.other_is_editing(pos, placer.uuid)
        && placer.may_build()
        && sign::has_editable_text(&text)
    {
        signs.allow(pos, placer.uuid);
        return UseOutcome {
            result: InteractionResult::Success(SwingSource::Server),
            replies: vec![UseReply::OpenSignEditor { pos, front }],
        };
    }
    UseOutcome::of(InteractionResult::Pass)
}

/// The wood family of a door, trapdoor or gate, for its sounds.
fn wood_sound_family(block: &str) -> &'static str {
    if block.contains("cherry") {
        "cherry_wood"
    } else if block.contains("bamboo") {
        "bamboo_wood"
    } else if block.contains("crimson") || block.contains("warped") {
        "nether_wood"
    } else if block.contains("copper") {
        "copper"
    } else {
        "wooden"
    }
}

/// The open or close sound of a door, trapdoor or fence gate.
fn toggle_sound(state: u16, open: bool) -> String {
    let block = name(state);
    let wood = wood_sound_family(block);
    let suffix = if open { "open" } else { "close" };
    match family(state) {
        Family::Door => format!("minecraft:block.{wood}_door.{suffix}"),
        Family::Trapdoor => format!("minecraft:block.{wood}_trapdoor.{suffix}"),
        _ => {
            if wood == "wooden" || wood == "copper" {
                format!("minecraft:block.fence_gate.{suffix}")
            } else {
                format!("minecraft:block.{wood}_fence_gate.{suffix}")
            }
        }
    }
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
    if let Some(sound) = sign::sound_id(&toggle_sound(state, open)) {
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
    InteractionResult::Success(SwingSource::Client)
}

/// `ServerPlayerGameMode.useItem`: items used without a block target. Buckets fill and empty
/// ([`super::bucket::use_item`]); lily pads and frogspawn are placed on the water source the
/// player looks at (`PlaceOnWaterBlockItem`); other items do nothing to blocks.
pub fn use_item(
    world: &mut dyn BlockWorld,
    context: &mut UseContext<'_, '_>,
    hand: Hand,
    stack: &mut ItemStack,
    range: f64,
) -> UseOutcome {
    let placer = context.placer;
    if placer.mode == GameMode::Spectator || stack.is_empty() {
        return UseOutcome::of(InteractionResult::Pass);
    }
    if let Some(outcome) = super::bucket::use_item(world, context, hand, stack, range) {
        return outcome;
    }
    let Some(block) = super::place::block_of_item(stack) else {
        return UseOutcome::of(InteractionResult::Pass);
    };
    if !matches!(name(block), "minecraft:lily_pad" | "minecraft:frogspawn") {
        return UseOutcome::of(InteractionResult::Pass);
    }
    let Some(water) = water_source_in_view(world.as_dyn(), placer, range) else {
        return UseOutcome::of(InteractionResult::Pass);
    };
    let hit = Hit {
        pos: relative(water.pos, Direction::Up),
        face: water.face,
        location: water.location,
        inside: false,
    };
    let count = stack.count();
    let placed = place_block_item(world, placer, hand, stack, hit, context.signs, false);
    if placer.infinite_materials() && !stack.is_empty() {
        stack.set_count(count);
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
/// instead of the held slot.
fn client_predicts_interaction(placer: &Placer, state: u16, stack: &ItemStack) -> bool {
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
    (water_potion && state::in_tag(state, "minecraft:convertible_to_mud"))
        || (name(state) == "minecraft:lodestone" && item == "minecraft:compass")
        || bucket
        || item == "minecraft:glass_bottle"
}

/// The look vector of a yaw and pitch (`calculateViewVector`).
pub fn view_vector(yaw: f32, pitch: f32) -> Vec3 {
    let pitch = f64::from(pitch).to_radians();
    let yaw = f64::from(-yaw).to_radians();
    let (yaw_sin, yaw_cos) = yaw.sin_cos();
    let (pitch_sin, pitch_cos) = pitch.sin_cos();
    Vec3::new(yaw_sin * pitch_cos, -pitch_sin, yaw_cos * pitch_cos)
}

/// `getPlayerPOVHitResult(level, player, SOURCE_ONLY)`, simplified: walks the blocks along
/// the look ray and returns the first water source it meets, unless a block outline stops
/// the ray first.
fn water_source_in_view(world: &dyn BlockWorld, placer: &Placer, range: f64) -> Option<Hit> {
    let start = placer.eyes;
    let dir = view_vector(placer.yaw, placer.pitch);
    let steps = (range * 20.0).ceil();
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let steps = steps as u32;
    let mut last: Option<BlockPos> = None;
    for i in 0..=steps {
        let t = f64::from(i) / 20.0;
        let point = Vec3::new(
            start.x + dir.x * t,
            start.y + dir.y * t,
            start.z + dir.z * t,
        );
        #[allow(clippy::cast_possible_truncation)]
        let pos = BlockPos::new(
            point.x.floor() as i32,
            point.y.floor() as i32,
            point.z.floor() as i32,
        );
        if last == Some(pos) {
            continue;
        }
        last = Some(pos);
        let s = world.state(pos);
        if state::is_water_source(s) && get(s, "level").is_none_or(|l| l == "0") {
            return Some(Hit {
                pos,
                face: Direction::Up,
                location: point,
                inside: false,
            });
        }
        if !crate::blocks::support::collision_shape(s).is_empty()
            || plank_data::physics::state(s).is_some_and(|p| !p.outline_shape().is_empty())
        {
            return None;
        }
    }
    None
}
