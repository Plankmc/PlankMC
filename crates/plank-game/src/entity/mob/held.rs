//! The hand of a player who uses an item on a mob: the real stack, lent for one interaction.
//!
//! The official `mobInteract` methods change the held stack themselves (`consume`, `split`,
//! `shrink`, `hurtAndBreak`, `usePlayerItem`, `createFilledResult`, `setItemInHand`), so
//! each kind does the same here, at the official place. The application lends the stack in
//! [`crate::world::WorldContext::held_use`] before the interaction, then writes it back with
//! its damage, the items the player receives and the filled-bucket trigger.
//!
//! `Player.interactOn` puts the count back for a creative player, so the application writes
//! nothing back for one unless the interaction replaced the stack in the hand.
//!
//! Without a lent hand (a dispenser, a rule's own test) the changes are dropped.

use plank_items::components::{ComponentType, ComponentValue};
use plank_items::{ItemId, ItemStack};

use super::MobCtx;
use super::species::Species;
use crate::interaction::place_context::Hand;

/// An item the player receives from an interaction.
#[derive(Debug, Clone, PartialEq)]
pub enum HeldGift {
    /// `Inventory.add`, dropped at the player when it does not fit.
    OrDrop(ItemStack),
    /// A creative player's filled result: added unless the inventory holds an equal stack.
    UnlessPresent(ItemStack),
    /// `Player.addItem`: what does not fit is not dropped.
    Add(ItemStack),
}

/// What the client must be sent again after a plugin refused an event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refused {
    /// `player.bucket_entity`: the hand and the mob.
    BucketEntity,
    /// A cancelled milking: the whole inventory (`sendAllDataToRemote`).
    Milking,
}

/// The lent hand of one interaction.
#[derive(Debug, Clone, PartialEq)]
pub struct HeldUse {
    /// The player's entity id.
    pub player: i32,
    /// The used hand.
    pub hand: Hand,
    /// The stack in that hand, as the interaction leaves it.
    pub stack: ItemStack,
    /// `hasInfiniteMaterials`.
    pub creative: bool,
    /// `setItemInHand` put another stack there.
    pub replaced: bool,
    /// The damage `hurtAndBreak` asks of the stack.
    pub wear: i32,
    /// The items the player receives, in order.
    pub gifts: Vec<HeldGift>,
    /// The filled bucket of a mob picked up (`CriteriaTriggers.FILLED_BUCKET`).
    pub filled: Option<ItemStack>,
    /// The event a plugin refused, if any.
    pub refused: Option<Refused>,
}

impl HeldUse {
    /// The hand `hand` of `player`, holding `stack`.
    pub const fn new(player: i32, hand: Hand, stack: ItemStack, creative: bool) -> Self {
        Self {
            player,
            hand,
            stack,
            creative,
            replaced: false,
            wear: 0,
            gifts: Vec::new(),
            filled: None,
            refused: None,
        }
    }

    /// `ItemStack.consume(amount, player)`: a creative player keeps the stack.
    fn consume(&mut self, amount: i32) {
        if !self.creative {
            self.stack.shrink(amount);
        }
    }

    /// `ItemUtils.createFilledResult` and the `setItemInHand` of its result.
    fn fill(&mut self, filled: ItemStack, limit_creative: bool) {
        if limit_creative && self.creative {
            self.gifts.push(HeldGift::UnlessPresent(filled));
            return;
        }
        self.consume(1);
        if self.stack.is_empty() {
            self.stack = filled;
            self.replaced = true;
        } else {
            self.gifts.push(HeldGift::OrDrop(filled));
        }
    }
}

impl MobCtx<'_> {
    fn held_use(&mut self) -> Option<&mut HeldUse> {
        self.world.context().held_use.as_mut()
    }

    /// The stack in `hand` of `player`: the lent one, else one of the item the player facts
    /// name.
    pub fn held_stack(&self, player: i32, hand: Hand) -> ItemStack {
        if let Some(held) = &self.world.context_ref().held_use
            && held.player == player
            && held.hand == hand
        {
            return held.stack.clone();
        }
        let item = super::steer::held_item(self.world.as_dyn(), player, hand);
        if item == ItemId::AIR {
            ItemStack::EMPTY
        } else {
            ItemStack::of(item, 1)
        }
    }

    /// `itemStack.consume(1, player)`.
    pub(crate) fn consume_held(&mut self) {
        if let Some(held) = self.held_use() {
            held.consume(1);
        }
    }

    /// `itemStack.shrink(1)`.
    pub(crate) fn shrink_held(&mut self) {
        if let Some(held) = self.held_use() {
            held.stack.shrink(1);
        }
    }

    /// `itemStack.split(1)`: one item of the held stack, with its components.
    pub(crate) fn split_held(&mut self, player: i32, hand: Hand) -> ItemStack {
        let one = self.held_stack(player, hand).copy_with_count(1);
        self.shrink_held();
        one
    }

    /// `itemStack.consumeAndReturn(1, player)`.
    pub(crate) fn take_held(&mut self, player: i32, hand: Hand) -> ItemStack {
        let one = self.held_stack(player, hand).copy_with_count(1);
        self.consume_held();
        one
    }

    /// `itemStack.hurtAndBreak(amount, player, hand)`.
    pub(crate) fn wear_held(&mut self, amount: i32) {
        if let Some(held) = self.held_use() {
            held.wear += amount;
        }
    }

    /// `ItemUtils.createFilledResult(itemStack, player, filled, limitCreativeStackSize)`.
    pub(crate) fn fill_held(&mut self, filled: ItemStack, limit_creative: bool) {
        if let Some(held) = self.held_use() {
            held.fill(filled, limit_creative);
        }
    }

    /// `Bucketable.bucketMobPickup`'s hand part: the filled bucket and its trigger.
    pub(crate) fn fill_bucket_with_mob(&mut self, bucket: ItemStack) {
        if let Some(held) = self.held_use() {
            held.filled = Some(bucket.clone());
            held.fill(bucket, false);
        }
    }

    /// The `player.bucket_entity` hook refused the pickup.
    pub(crate) fn refuse_held_bucket(&mut self) {
        if let Some(held) = self.held_use() {
            held.refused = Some(Refused::BucketEntity);
        }
    }

    /// A cancelled milking: the player's inventory goes out again.
    pub(crate) fn resync_held(&mut self) {
        if let Some(held) = self.held_use() {
            held.refused = Some(Refused::Milking);
        }
    }

    /// `player.addItem(stack)`.
    pub(crate) fn add_to_player(&mut self, stack: ItemStack) {
        if let Some(held) = self.held_use() {
            held.gifts.push(HeldGift::Add(stack));
        }
    }

    /// `Mob.usePlayerItem`, with the axolotl's and the nautilus's own: one item is used up
    /// and its `use_remainder` follows; their bucket foods leave a water bucket.
    pub(crate) fn use_player_item(&mut self) {
        let Some(item) = self
            .world
            .context_ref()
            .held_use
            .as_ref()
            .map(|held| held.stack.item())
        else {
            return;
        };
        let water_bucket = match &self.mob().species {
            Species::Axolotl(_) => item.name() == "minecraft:tropical_fish_bucket",
            Species::Nautilus(_) | Species::ZombieNautilus(_) => {
                super::kinds::abstract_nautilus::is_bucket_food(item)
            }
            _ => false,
        };
        if water_bucket {
            if let Some(id) = ItemId::from_name("minecraft:water_bucket") {
                self.fill_held(ItemStack::of(id, 1), true);
            }
            return;
        }
        let Some(held) = self.held_use() else {
            return;
        };
        let remainder = match held.stack.get(ComponentType::USE_REMAINDER) {
            Some(ComponentValue::UseRemainder(template)) => Some(template.create()),
            _ => None,
        };
        let before = held.stack.count();
        held.consume(1);
        if let Some(remainder) = remainder
            && !held.creative
            && held.stack.count() < before
        {
            if held.stack.is_empty() {
                held.stack = remainder;
                held.replaced = true;
            } else {
                held.gifts.push(HeldGift::OrDrop(remainder));
            }
        }
    }
}
