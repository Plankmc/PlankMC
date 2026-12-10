//! The merchant menu (`MerchantMenu`, M11e SK-W): the two inputs and the result over the
//! merchant's own storage, then the player's inventory.
//!
//! | Menu slot | Content |
//! |---|---|
//! | 0 | first input |
//! | 1 | second input |
//! | 2 | result |
//! | 3 .. 39 | main inventory (9-35), then hotbar (0-8) |
//!
//! The menu type is `minecraft:merchant`. The server sends the offers in the clientbound
//! `minecraft:merchant_offers` packet and reads the selection from the serverbound
//! `minecraft:select_trade` packet; ME owns both, the session, the transactions and the
//! result slot. This seam reserves the type id and the layout only.

use plank_items::ItemStack;

use super::chest::menu_type_id as registry_menu_type;
use super::{Access, MenuCore, MenuLogic, MenuOutput, PlayerState};

/// The first input slot (`MerchantMenu.SLOT_PAYMENT_1`).
pub const SLOT_INPUT_1: usize = 0;
/// The second input slot (`MerchantMenu.SLOT_PAYMENT_2`).
pub const SLOT_INPUT_2: usize = 1;
/// The result slot (`MerchantMenu.SLOT_MERCHANT_RESULT`).
pub const SLOT_RESULT: usize = 2;
/// The first player slot: after the three merchant slots (`SLOT_COUNT`).
pub const PLAYER_START: usize = 3;
/// The menu's slot count: three merchant slots and the player's 36.
pub const SLOT_COUNT: usize = PLAYER_START + 36;

/// The `minecraft:merchant` menu id.
pub fn menu_type_id() -> Option<i32> {
    registry_menu_type("minecraft:merchant")
}

/// The merchant menu's rules. Neutral: the type resolves and no quick move happens until ME
/// implements it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct MerchantMenu;

impl MenuLogic for MerchantMenu {
    fn menu_type(&self) -> Option<i32> {
        menu_type_id()
    }

    fn quick_move_stack(
        &mut self,
        core: &mut MenuCore,
        access: &mut Access<'_>,
        player: &PlayerState,
        index: usize,
        out: &mut MenuOutput,
    ) -> ItemStack {
        let _ = (core, access, player, index, out);
        ItemStack::EMPTY
    }
}
