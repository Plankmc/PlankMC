//! M7 client actions of a [`Session`]: digging, using items, signs, the held slot, creative
//! slots, container clicks, closing menus, pick block, drops, the hand swap and recipe
//! placement (M7 design §3 W2-X, BI §9.1).
//!
//! The packets are shaped like a vanilla 26.3 client's:
//!
//! * Every block prediction (`player_action` START/STOP, `use_item_on`, `use_item`) takes the
//!   next sequence number of the session, starting at 1, like the client's prediction counter.
//!   ABORT and the non-digging actions carry sequence 0, as the client sends them without a
//!   prediction (ABORT names the dug block with face down unless a face is given).
//! * Drops and the hand swap send `player_action` at the origin with face down.
//! * Clicks carry the menu's last state id as the client saw it (from the trace through
//!   [`MenuView`]) unless the caller overrides it, and every predicted slot and the carried
//!   stack as `plank-items` hashes ([`stacks::hashed`]).
//!
//! Nothing waits for the server: call [`Session::pump_until_quiet`] (or a `pump_*` method)
//! after an action to collect its packets. [`Session::dig_for`] is the exception: it keeps
//! pumping while it holds the block, like a player holding the button.

use std::time::Duration;

use anyhow::{Context, Result};
use plank_items::ItemStack;
use plank_protocol::packets::play::{
    BundleItemSelected, ChangedSlot, ClickType, ContainerClick, InteractionHand, MovePlayerRot,
    PickItemFromBlock, PickItemFromEntity, PlaceRecipe, PlayerAction, PlayerActionKind,
    ServerboundContainerClose, SetCarriedItem, SetCreativeModeSlot, SignSide, SignUpdate, UseItem,
    UseItemOn, move_flags,
};
use plank_protocol::types::{BlockHitResult, VarInt, direction};
use plank_types::BlockPos;

use crate::client::Session;
use crate::stacks::{self, MenuView};

/// The cursor (hit point relative to the block) at the centre of `face` of a block, where a
/// player looking straight at that face hits it.
pub fn face_centre(face: u8) -> [f32; 3] {
    match face {
        direction::DOWN => [0.5, 0.0, 0.5],
        direction::UP => [0.5, 1.0, 0.5],
        direction::NORTH => [0.5, 0.5, 0.0],
        direction::SOUTH => [0.5, 0.5, 1.0],
        direction::WEST => [0.0, 0.5, 0.5],
        _ => [1.0, 0.5, 0.5],
    }
}

/// A `container_click` to send with [`Session::click`].
#[derive(Debug, Clone, Default)]
pub struct Click {
    /// The menu (0 = player inventory).
    pub container_id: i32,
    /// Clicked slot (-999 outside the window).
    pub slot: i16,
    /// Mouse button or key.
    pub button: i8,
    /// Kind of click.
    pub input: ClickType,
    /// Slots whose content the client predicts changed, with the predicted stacks.
    pub changed: Vec<(i16, ItemStack)>,
    /// The carried stack the client predicts after the click.
    pub carried: ItemStack,
    /// The state id to send; `None` sends the menu's last state id from the trace.
    pub state_id: Option<i32>,
}

impl Click {
    /// A left (`button` 0) or right (1) `PICKUP` click on `slot` of `container_id`.
    pub fn pickup(container_id: i32, slot: i16, button: i8) -> Self {
        Self {
            container_id,
            slot,
            button,
            ..Self::default()
        }
    }

    /// Sets the predicted change of one slot.
    #[must_use]
    pub fn changed(mut self, slot: i16, stack: ItemStack) -> Self {
        self.changed.push((slot, stack));
        self
    }

    /// Sets the predicted carried stack.
    #[must_use]
    pub fn carrying(mut self, stack: ItemStack) -> Self {
        self.carried = stack;
        self
    }

    /// Sets the kind of click.
    #[must_use]
    pub fn input(mut self, input: ClickType) -> Self {
        self.input = input;
        self
    }

    /// Overrides the state id.
    #[must_use]
    pub fn state_id(mut self, state_id: i32) -> Self {
        self.state_id = Some(state_id);
        self
    }
}

impl Session {
    /// The next prediction sequence number (1 for the first action of the session).
    fn next_sequence(&mut self) -> i32 {
        self.sequence += 1;
        self.sequence
    }

    /// The last prediction sequence number sent (0 before the first prediction).
    pub fn last_sequence(&self) -> i32 {
        self.sequence
    }

    /// Sends one `player_action` with an explicit sequence number.
    pub async fn player_action(
        &mut self,
        action: PlayerActionKind,
        pos: BlockPos,
        face: u8,
        sequence: i32,
    ) -> Result<()> {
        self.send(&PlayerAction {
            action,
            pos,
            face,
            sequence: VarInt(sequence),
        })
        .await
    }

    /// Starts digging `pos` on `face` (`START_DESTROY_BLOCK` with a new sequence). Creative
    /// players and insta-mined blocks break on this packet alone. Returns the sequence.
    pub async fn start_dig(&mut self, pos: BlockPos, face: u8) -> Result<i32> {
        let sequence = self.next_sequence();
        self.player_action(PlayerActionKind::StartDestroyBlock, pos, face, sequence)
            .await?;
        Ok(sequence)
    }

    /// Finishes digging (`STOP_DESTROY_BLOCK` with a new sequence). Returns the sequence.
    pub async fn stop_dig(&mut self, pos: BlockPos, face: u8) -> Result<i32> {
        let sequence = self.next_sequence();
        self.player_action(PlayerActionKind::StopDestroyBlock, pos, face, sequence)
            .await?;
        Ok(sequence)
    }

    /// Stops digging without breaking (`ABORT_DESTROY_BLOCK`, sequence 0, like the client).
    pub async fn abort(&mut self, pos: BlockPos, face: u8) -> Result<()> {
        self.player_action(PlayerActionKind::AbortDestroyBlock, pos, face, 0)
            .await
    }

    /// Digs `pos` like a player holding the button: START, `hold` of real time spent reading
    /// (keep-alives answered), then STOP. Paper times digging with the wall clock, so `hold` is
    /// what decides whether STOP is accepted. Returns the STOP sequence.
    pub async fn dig_for(&mut self, pos: BlockPos, face: u8, hold: Duration) -> Result<i32> {
        self.start_dig(pos, face).await?;
        self.pump_for(hold).await?;
        self.stop_dig(pos, face).await
    }

    /// Uses the item in `hand` on face `face` of `pos` with the hit point `cursor` (relative
    /// to `pos`). Returns the sequence.
    pub async fn use_item_on(
        &mut self,
        hand: InteractionHand,
        pos: BlockPos,
        face: u8,
        cursor: [f32; 3],
    ) -> Result<i32> {
        self.use_item_on_hit(
            hand,
            BlockHitResult {
                pos,
                face,
                cursor,
                inside: false,
                world_border_hit: false,
            },
        )
        .await
    }

    /// Sends `use_item_on` with a full hit result. Returns the sequence.
    pub async fn use_item_on_hit(
        &mut self,
        hand: InteractionHand,
        hit: BlockHitResult,
    ) -> Result<i32> {
        let sequence = self.next_sequence();
        self.send(&UseItemOn {
            hand,
            hit,
            sequence: VarInt(sequence),
        })
        .await?;
        Ok(sequence)
    }

    /// Uses the main-hand item on the centre of `face` of `pos` (placing a block against it).
    pub async fn place_against(&mut self, pos: BlockPos, face: u8) -> Result<i32> {
        self.use_item_on(InteractionHand::MainHand, pos, face, face_centre(face))
            .await
    }

    /// Uses the item in `hand` without a target, looking at `yaw`/`pitch`. Returns the
    /// sequence.
    pub async fn use_item(&mut self, hand: InteractionHand, yaw: f32, pitch: f32) -> Result<i32> {
        let sequence = self.next_sequence();
        self.send(&UseItem {
            hand,
            sequence: VarInt(sequence),
            yaw,
            pitch,
        })
        .await?;
        Ok(sequence)
    }

    /// Sends the text of one side of the sign at `pos`.
    pub async fn sign_update(
        &mut self,
        pos: BlockPos,
        front: bool,
        lines: [&str; 4],
    ) -> Result<()> {
        self.send(&SignUpdate {
            pos,
            lines: lines.map(str::to_owned),
            side: if front {
                SignSide::Front
            } else {
                SignSide::Back
            },
        })
        .await
    }

    /// Selects hotbar slot `slot` (0..=8 valid; others test the server's check).
    pub async fn set_carried_item(&mut self, slot: i16) -> Result<()> {
        self.send(&SetCarriedItem { slot }).await
    }

    /// Puts `stack` in inventory-menu slot `slot` as a creative player (a negative slot
    /// drops it).
    pub async fn creative_slot(&mut self, slot: i16, stack: &ItemStack) -> Result<()> {
        let stack = stacks::delimited(stack)?;
        self.send(&SetCreativeModeSlot { slot, stack }).await
    }

    /// The menus as the client sees them after everything received so far.
    pub fn menu_view(&self) -> Result<MenuView> {
        MenuView::from_trace(self.trace())
    }

    /// Sends a `container_click` with `plank-items` hashes of the predicted stacks.
    pub async fn click(&mut self, click: &Click) -> Result<()> {
        let state_id = match click.state_id {
            Some(id) => id,
            None => self
                .menu_view()
                .context("reading the menu state id from the trace")?
                .state_id(click.container_id),
        };
        let changed_slots = click
            .changed
            .iter()
            .map(|(slot, stack)| {
                Ok(ChangedSlot {
                    slot: *slot,
                    stack: stacks::hashed(stack)?,
                })
            })
            .collect::<Result<Vec<_>>>()?;
        self.send(&ContainerClick {
            container_id: VarInt(click.container_id),
            state_id: VarInt(state_id),
            slot: click.slot,
            button: click.button,
            input: click.input,
            changed_slots,
            carried: stacks::hashed(&click.carried)?,
        })
        .await
    }

    /// Selects entry `selected` of the bundle in menu slot `slot` (`bundle_item_selected`,
    /// what a client sends when the player scrolls in the bundle's tooltip).
    pub async fn select_bundle_item(&mut self, slot: i16, selected: i32) -> Result<()> {
        self.send(&BundleItemSelected {
            slot_id: VarInt(i32::from(slot)),
            selected_item_index: VarInt(selected),
        })
        .await
    }

    /// Closes menu `container_id` (`container_close`).
    pub async fn close(&mut self, container_id: i32) -> Result<()> {
        self.send(&ServerboundContainerClose {
            container_id: VarInt(container_id),
        })
        .await
    }

    /// Middle-clicks the block at `pos` (`include_data`: Ctrl held).
    pub async fn pick_block(&mut self, pos: BlockPos, include_data: bool) -> Result<()> {
        self.send(&PickItemFromBlock { pos, include_data }).await
    }

    /// Middle-clicks entity `entity_id`.
    pub async fn pick_entity(&mut self, entity_id: i32, include_data: bool) -> Result<()> {
        self.send(&PickItemFromEntity {
            entity_id: VarInt(entity_id),
            include_data,
        })
        .await
    }

    /// Drops one item (Q) or the whole selected stack (Ctrl+Q) from the main hand.
    pub async fn drop_item(&mut self, whole_stack: bool) -> Result<()> {
        let action = if whole_stack {
            PlayerActionKind::DropAllItems
        } else {
            PlayerActionKind::DropItem
        };
        self.player_action(action, BlockPos::new(0, 0, 0), direction::DOWN, 0)
            .await
    }

    /// Drops one item (Q) `count` times in one socket write, so the server handles every drop
    /// in the same tick (Paper's per-tick drop limit).
    pub async fn drop_items_at_once(&mut self, count: usize) -> Result<()> {
        let drop = PlayerAction {
            action: PlayerActionKind::DropItem,
            pos: BlockPos::new(0, 0, 0),
            face: direction::DOWN,
            sequence: VarInt(0),
        };
        self.send_batch(&vec![drop; count]).await
    }

    /// Swaps the main-hand and off-hand stacks (F).
    pub async fn swap_hands(&mut self) -> Result<()> {
        self.player_action(
            PlayerActionKind::SwapItemWithOffhand,
            BlockPos::new(0, 0, 0),
            direction::DOWN,
            0,
        )
        .await
    }

    /// Clicks recipe display `recipe` in the book of menu `container_id` (`use_max_items`:
    /// Shift held).
    pub async fn place_recipe(
        &mut self,
        container_id: i32,
        recipe: i32,
        use_max_items: bool,
    ) -> Result<()> {
        self.send(&PlaceRecipe {
            container_id: VarInt(container_id),
            recipe: VarInt(recipe),
            use_max_items,
        })
        .await
    }

    /// Turns to `yaw`/`pitch` (on ground), as the client does before an action aimed at a
    /// block; placement of directional blocks depends on it.
    pub async fn look(&mut self, yaw: f32, pitch: f32) -> Result<()> {
        self.send(&MovePlayerRot {
            yaw,
            pitch,
            flags: move_flags::ON_GROUND,
        })
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn face_centres_lie_on_their_face() {
        assert_eq!(face_centre(direction::UP), [0.5, 1.0, 0.5]);
        assert_eq!(face_centre(direction::DOWN), [0.5, 0.0, 0.5]);
        assert_eq!(face_centre(direction::NORTH)[2], 0.0);
        assert_eq!(face_centre(direction::SOUTH)[2], 1.0);
        assert_eq!(face_centre(direction::WEST)[0], 0.0);
        assert_eq!(face_centre(direction::EAST)[0], 1.0);
    }

    #[test]
    fn click_builder() {
        let click = Click::pickup(0, 36, 1)
            .changed(36, ItemStack::EMPTY)
            .carrying(ItemStack::EMPTY)
            .input(ClickType::QuickMove)
            .state_id(7);
        assert_eq!(click.slot, 36);
        assert_eq!(click.button, 1);
        assert_eq!(click.changed.len(), 1);
        assert_eq!(click.input, ClickType::QuickMove);
        assert_eq!(click.state_id, Some(7));
    }
}
