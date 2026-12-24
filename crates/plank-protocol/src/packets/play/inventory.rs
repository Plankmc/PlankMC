//! Inventory and menu packets of the play state: the held slot, creative slots, pick block,
//! container clicks and the clientbound menu synchronisation.
//!
//! Stacks cross this crate pre-encoded (design D5): clientbound stacks are
//! [`EncodedStack`]s, the creative stack is a [`DelimitedStack`] and clicked stacks are
//! [`HashedStack`]s.

use plank_types::{BlockPos, TextComponent};

use crate::ids::play::{clientbound as cb, serverbound as sb};
use crate::types::{
    BoundedString, DelimitedStack, EncodedItemCost, EncodedStack, HashedStack, VarInt,
};
use crate::{Decode, DecodeError, Encode, EncodeError, Packet};

// =============================================================================================
// Serverbound
// =============================================================================================

/// `minecraft:set_carried_item`: the selected hotbar slot (a `Short`; 0..=8 is valid).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Encode, Decode, Packet)]
#[packet(id = sb::SET_CARRIED_ITEM)]
pub struct SetCarriedItem {
    /// Hotbar slot.
    pub slot: i16,
}

/// `minecraft:set_creative_mode_slot`: a creative player put a stack in a window-0 slot (or
/// dropped it, with a negative slot).
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode, Packet)]
#[packet(id = sb::SET_CREATIVE_MODE_SLOT)]
pub struct SetCreativeModeSlot {
    /// Inventory menu slot (1..=45 valid), negative to drop.
    pub slot: i16,
    /// The stack, structurally decoded (validated by `plank-items`).
    pub stack: DelimitedStack,
}

/// `minecraft:pick_item_from_block` (middle click on a block).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Encode, Decode, Packet)]
#[packet(id = sb::PICK_ITEM_FROM_BLOCK)]
pub struct PickItemFromBlock {
    /// The block.
    pub pos: BlockPos,
    /// Ctrl held: copy block entity data (creative only).
    pub include_data: bool,
}

/// `minecraft:pick_item_from_entity` (middle click on an entity).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Encode, Decode, Packet)]
#[packet(id = sb::PICK_ITEM_FROM_ENTITY)]
pub struct PickItemFromEntity {
    /// The entity id.
    pub entity_id: VarInt,
    /// Ctrl held.
    pub include_data: bool,
}

/// `ContainerInput`: the kind of a [`ContainerClick`] (a `VarInt` id; unknown ids decode as
/// [`Self::Pickup`], like vanilla).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum ClickType {
    /// 0: left/right click.
    #[default]
    Pickup,
    /// 1: shift click.
    QuickMove,
    /// 2: number key or off-hand key swap.
    Swap,
    /// 3: middle click (creative clone).
    Clone,
    /// 4: drop key.
    Throw,
    /// 5: drag (quick craft) start, slot and end.
    QuickCraft,
    /// 6: double click.
    PickupAll,
}

impl ClickType {
    const ALL: [Self; 7] = [
        Self::Pickup,
        Self::QuickMove,
        Self::Swap,
        Self::Clone,
        Self::Throw,
        Self::QuickCraft,
        Self::PickupAll,
    ];

    /// The wire id.
    #[allow(clippy::cast_possible_truncation, clippy::cast_possible_wrap)] // at most 6
    pub fn id(self) -> i32 {
        Self::ALL.iter().position(|&kind| kind == self).unwrap_or(0) as i32
    }

    /// The kind of a wire id (`OutOfBoundsStrategy.ZERO`).
    pub fn from_id(id: i32) -> Self {
        usize::try_from(id)
            .ok()
            .and_then(|i| Self::ALL.get(i).copied())
            .unwrap_or(Self::Pickup)
    }
}

impl Encode for ClickType {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), EncodeError> {
        VarInt(self.id()).encode(out)
    }
}

impl Decode for ClickType {
    fn decode(input: &mut &[u8]) -> Result<Self, DecodeError> {
        Ok(Self::from_id(VarInt::decode(input)?.0))
    }
}

/// Most changed slots a [`ContainerClick`] may carry.
pub const MAX_CHANGED_SLOTS: usize = 128;

/// One slot the client changed in a [`ContainerClick`], with its new content as the client
/// predicts it.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
pub struct ChangedSlot {
    /// Menu slot index.
    pub slot: i16,
    /// The predicted stack.
    pub stack: HashedStack,
}

/// `minecraft:container_click`.
#[derive(Debug, Clone, PartialEq, Eq, Packet)]
#[packet(id = sb::CONTAINER_CLICK)]
pub struct ContainerClick {
    /// The menu (0 = player inventory).
    pub container_id: VarInt,
    /// The client's last known state id (15 bits).
    pub state_id: VarInt,
    /// Clicked slot; -999 outside the window, -1 for some drag packets.
    pub slot: i16,
    /// Mouse button or key (meaning depends on [`Self::input`]).
    pub button: i8,
    /// Kind of click.
    pub input: ClickType,
    /// Slots the client changed, at most [`MAX_CHANGED_SLOTS`], in wire order (vanilla reads
    /// them into a map, so a repeated slot keeps only its last stack there).
    pub changed_slots: Vec<ChangedSlot>,
    /// The carried stack as the client predicts it.
    pub carried: HashedStack,
}

impl Encode for ContainerClick {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), EncodeError> {
        if self.changed_slots.len() > MAX_CHANGED_SLOTS {
            return Err(EncodeError::CollectionTooLarge(self.changed_slots.len()));
        }
        self.container_id.encode(out)?;
        self.state_id.encode(out)?;
        self.slot.encode(out)?;
        self.button.encode(out)?;
        self.input.encode(out)?;
        self.changed_slots.encode(out)?;
        self.carried.encode(out)
    }
}

impl Decode for ContainerClick {
    fn decode(input: &mut &[u8]) -> Result<Self, DecodeError> {
        let container_id = VarInt::decode(input)?;
        let state_id = VarInt::decode(input)?;
        let slot = i16::decode(input)?;
        let button = i8::decode(input)?;
        let click = ClickType::decode(input)?;
        let count = VarInt::decode(input)?.0;
        let count = usize::try_from(count)
            .ok()
            .filter(|&n| n <= MAX_CHANGED_SLOTS && n <= input.len())
            .ok_or(DecodeError::InvalidLength(count.into()))?;
        let mut changed_slots = Vec::with_capacity(count);
        for _ in 0..count {
            changed_slots.push(ChangedSlot::decode(input)?);
        }
        Ok(Self {
            container_id,
            state_id,
            slot,
            button,
            input: click,
            changed_slots,
            carried: HashedStack::decode(input)?,
        })
    }
}

/// `minecraft:container_close` (serverbound). Vanilla ignores the id and closes whatever menu is
/// open.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Encode, Decode, Packet)]
#[packet(id = sb::CONTAINER_CLOSE)]
pub struct ServerboundContainerClose {
    /// The menu.
    pub container_id: VarInt,
}

/// `minecraft:container_button_click`: a menu button (enchanting, stonecutter, loom, lectern).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Encode, Decode, Packet)]
#[packet(id = sb::CONTAINER_BUTTON_CLICK)]
pub struct ContainerButtonClick {
    /// The menu.
    pub container_id: VarInt,
    /// Button id (menu specific).
    pub button_id: VarInt,
}

/// `minecraft:container_slot_state_changed`: a crafter slot was toggled.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Encode, Decode, Packet)]
#[packet(id = sb::CONTAINER_SLOT_STATE_CHANGED)]
pub struct ContainerSlotStateChanged {
    /// Menu slot index.
    pub slot_id: VarInt,
    /// The menu.
    pub container_id: VarInt,
    /// Enabled.
    pub new_state: bool,
}

/// `minecraft:bundle_item_selected`: the entry of a bundle the player scrolled to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Encode, Packet)]
#[packet(id = sb::BUNDLE_ITEM_SELECTED)]
pub struct BundleItemSelected {
    /// Menu slot of the bundle.
    pub slot_id: VarInt,
    /// Selected entry, -1 for none.
    pub selected_item_index: VarInt,
}

impl Decode for BundleItemSelected {
    fn decode(input: &mut &[u8]) -> Result<Self, DecodeError> {
        let slot_id = VarInt::decode(input)?;
        let selected_item_index = VarInt::decode(input)?;
        // The official packet throws for any negative index but -1 (the connection is
        // closed on a decoding error).
        if selected_item_index.0 < 0 && selected_item_index.0 != -1 {
            return Err(DecodeError::InvalidValue {
                what: "bundle selected item index",
                value: i64::from(selected_item_index.0),
            });
        }
        Ok(Self {
            slot_id,
            selected_item_index,
        })
    }
}

/// `minecraft:select_trade`: the player picked an entry of a merchant's trade list.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Encode, Decode, Packet)]
#[packet(id = sb::SELECT_TRADE)]
pub struct SelectTrade {
    /// Index of the selected offer.
    pub item: VarInt,
}

/// `minecraft:rename_item`: the anvil screen's name field changed.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode, Packet)]
#[packet(id = sb::RENAME_ITEM)]
pub struct RenameItem {
    /// The name typed (a string of at most 32767 characters).
    pub name: BoundedString<32767>,
}

/// Maximum pages of an edited book (`ServerboundEditBookPacket`).
pub const MAX_BOOK_PAGES: usize = 100;
/// Maximum characters of an edited book page, in UTF-16 units.
pub const MAX_BOOK_PAGE_CHARS: usize = 1024;
/// Maximum characters of a signed book's title, in UTF-16 units.
pub const MAX_BOOK_TITLE_CHARS: usize = 32;

/// `minecraft:edit_book`: the pages of a book and quill in a slot, and the title when the
/// player signs it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditBook {
    /// The inventory slot: the hotbar 0..=8 or the off hand 40 are accepted.
    pub slot: VarInt,
    /// The pages: at most [`MAX_BOOK_PAGES`], each at most [`MAX_BOOK_PAGE_CHARS`] characters.
    pub pages: Vec<String>,
    /// The title, at most [`MAX_BOOK_TITLE_CHARS`] characters, when the book is signed.
    pub title: Option<String>,
}

impl Encode for EditBook {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), EncodeError> {
        self.slot.encode(out)?;
        if self.pages.len() > MAX_BOOK_PAGES {
            return Err(EncodeError::CollectionTooLarge(self.pages.len()));
        }
        let len = i32::try_from(self.pages.len())
            .map_err(|_| EncodeError::CollectionTooLarge(self.pages.len()))?;
        VarInt(len).encode(out)?;
        for page in &self.pages {
            crate::types::write_string(page, MAX_BOOK_PAGE_CHARS, out)?;
        }
        match &self.title {
            Some(title) => {
                true.encode(out)?;
                crate::types::write_string(title, MAX_BOOK_TITLE_CHARS, out)
            }
            None => false.encode(out),
        }
    }
}

impl Decode for EditBook {
    fn decode(input: &mut &[u8]) -> Result<Self, DecodeError> {
        let slot = VarInt::decode(input)?;
        let len = crate::codec::read_length(input)?;
        if len > MAX_BOOK_PAGES {
            return Err(DecodeError::InvalidLength(
                i64::try_from(len).unwrap_or(i64::MAX),
            ));
        }
        let mut pages = Vec::with_capacity(len);
        for _ in 0..len {
            pages.push(crate::types::read_string(input, MAX_BOOK_PAGE_CHARS)?);
        }
        let title = if bool::decode(input)? {
            Some(crate::types::read_string(input, MAX_BOOK_TITLE_CHARS)?)
        } else {
            None
        };
        Ok(Self { slot, pages, title })
    }
}

impl Packet for EditBook {
    const ID: i32 = sb::EDIT_BOOK;
    const NAME: &'static str = "EditBook";
}

/// `minecraft:set_beacon`: the effects picked on the beacon screen (`minecraft:mob_effect`
/// registry ids).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Encode, Decode, Packet)]
#[packet(id = sb::SET_BEACON)]
pub struct SetBeacon {
    /// The primary effect.
    pub primary: Option<VarInt>,
    /// The secondary effect.
    pub secondary: Option<VarInt>,
}

// =============================================================================================
// Clientbound
// =============================================================================================

/// `minecraft:container_close` (clientbound): the server closed a menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Encode, Decode, Packet)]
#[packet(id = cb::CONTAINER_CLOSE)]
pub struct ContainerClose {
    /// The menu.
    pub container_id: VarInt,
}

/// `minecraft:container_set_content`: every slot of a menu and the carried stack.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode, Packet)]
#[packet(id = cb::CONTAINER_SET_CONTENT)]
pub struct ContainerSetContent {
    /// The menu.
    pub container_id: VarInt,
    /// The menu's state id after this send.
    pub state_id: VarInt,
    /// Every slot, in menu order.
    pub items: Vec<EncodedStack>,
    /// The carried (cursor) stack.
    pub carried: EncodedStack,
}

/// `minecraft:container_set_data`: one data slot of a menu (furnace progress, enchantment
/// seeds, ...).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Encode, Decode, Packet)]
#[packet(id = cb::CONTAINER_SET_DATA)]
pub struct ContainerSetData {
    /// The menu.
    pub container_id: VarInt,
    /// Data slot index.
    pub id: i16,
    /// Value.
    pub value: i16,
}

/// `minecraft:container_set_slot`: one slot of a menu.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode, Packet)]
#[packet(id = cb::CONTAINER_SET_SLOT)]
pub struct ContainerSetSlot {
    /// The menu.
    pub container_id: VarInt,
    /// The menu's state id after this send.
    pub state_id: VarInt,
    /// Menu slot index.
    pub slot: i16,
    /// The stack.
    pub stack: EncodedStack,
}

/// `minecraft:open_screen`: opens a menu.
#[derive(Debug, Clone, PartialEq, Encode, Decode, Packet)]
#[packet(id = cb::OPEN_SCREEN)]
pub struct OpenScreen {
    /// The new menu's id (1..=100).
    pub container_id: VarInt,
    /// `minecraft:menu` registry id.
    pub menu_type: VarInt,
    /// Window title.
    pub title: TextComponent,
}

/// One trade of a [`MerchantOffers`] packet (`MerchantOffer.STREAM_CODEC`): the two costs, the
/// sold stack and the pricing state.
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
pub struct MerchantOffer {
    /// The first cost (`ItemCost`).
    pub buy_a: EncodedItemCost,
    /// What the trade sells.
    pub sell: EncodedStack,
    /// The optional second cost.
    pub buy_b: Option<EncodedItemCost>,
    /// Whether every use is taken (the wire's exhausted flag).
    pub out_of_stock: bool,
    /// Uses taken so far.
    pub uses: i32,
    /// Uses the trade allows.
    pub max_uses: i32,
    /// Experience the trade awards.
    pub xp: i32,
    /// The special price adjustment (gossip, hero of the village, demand).
    pub special_price_diff: i32,
    /// How much demand moves the price.
    pub price_multiplier: f32,
    /// The accumulated demand.
    pub demand: i32,
}

/// `minecraft:merchant_offers`: the trade list and level state of an open merchant screen.
#[derive(Debug, Clone, PartialEq, Encode, Decode, Packet)]
#[packet(id = cb::MERCHANT_OFFERS)]
pub struct MerchantOffers {
    /// The menu.
    pub container_id: VarInt,
    /// The trades, in list order.
    pub offers: Vec<MerchantOffer>,
    /// The merchant's level (1 for a wandering trader).
    pub villager_level: VarInt,
    /// Its experience.
    pub villager_xp: VarInt,
    /// Whether the client shows the level progress bar.
    pub show_progress: bool,
    /// Whether the merchant can restock.
    pub can_restock: bool,
}

/// `minecraft:mount_screen_open`: opens a mount's inventory screen (the horse's saddle and
/// armour slots, the chest rows of a chested mount).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Encode, Decode, Packet)]
#[packet(id = cb::MOUNT_SCREEN_OPEN)]
pub struct MountScreenOpen {
    /// The new menu's id (1..=100).
    pub container_id: VarInt,
    /// The mount's inventory columns (0 without a chest).
    pub inventory_columns: VarInt,
    /// The mount's entity id.
    pub entity_id: i32,
}

/// `minecraft:set_cursor_item`: the carried stack, outside any `stateId` bookkeeping.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode, Packet)]
#[packet(id = cb::SET_CURSOR_ITEM)]
pub struct SetCursorItem {
    /// The stack.
    pub stack: EncodedStack,
}

/// `minecraft:set_player_inventory`: one slot of the player's `Inventory` (not a menu slot),
/// applied by the client directly.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode, Packet)]
#[packet(id = cb::SET_PLAYER_INVENTORY)]
pub struct SetPlayerInventory {
    /// `Inventory` index (0..=8 hotbar, 9..=35 main, 36..=39 armor, 40 off hand).
    pub slot: VarInt,
    /// The stack.
    pub stack: EncodedStack,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decode_exact;
    use crate::packets::play::Serverbound;
    use crate::types::{
        DelimitedComponent, DelimitedItem, HashedComponent, HashedItem, MAX_HASHED_COMPONENTS,
    };
    use crate::{Packet, encode_packet};
    use bytes::Bytes;
    use proptest::prelude::*;
    use std::fmt::Debug;

    fn enc<T: Encode>(value: &T) -> Vec<u8> {
        let mut out = Vec::new();
        value.encode(&mut out).unwrap();
        out
    }

    fn round_trip<T: Encode + Decode + PartialEq + Debug>(value: &T) -> Vec<u8> {
        let bytes = enc(value);
        assert_eq!(&decode_exact::<T>(&bytes).unwrap(), value);
        bytes
    }

    fn serverbound<T: Encode + Packet>(packet: &T) -> Serverbound {
        Serverbound::decode_packet(&encode_packet(packet).unwrap()).unwrap()
    }

    fn hashed(item: i32, count: i32) -> HashedStack {
        HashedStack(Some(HashedItem {
            item,
            count,
            added: vec![HashedComponent {
                component_type: 5,
                hash: -2,
            }],
            removed: vec![9],
        }))
    }

    #[test]
    fn set_carried_item_is_a_short() {
        let packet = SetCarriedItem { slot: 8 };
        assert_eq!(round_trip(&packet), [0, 8]);
        assert_eq!(serverbound(&packet), Serverbound::SetCarriedItem(packet));
    }

    #[test]
    fn creative_slot_with_delimited_components() {
        let packet = SetCreativeModeSlot {
            slot: 36,
            stack: DelimitedStack::Item(DelimitedItem {
                item: 1,
                count: 64,
                added: vec![DelimitedComponent {
                    component_type: 3,
                    value: Bytes::from_static(&[0x2A]),
                }],
                removed: vec![7],
            }),
        };
        let bytes = round_trip(&packet);
        assert_eq!(bytes, [0, 36, 64, 1, 1, 1, 3, 1, 0x2A, 7]);
        assert_eq!(
            serverbound(&packet),
            Serverbound::SetCreativeModeSlot(packet.clone())
        );
        // The regular form drops the length prefixes.
        assert_eq!(
            packet.stack.to_encoded().as_bytes(),
            [64, 1, 1, 1, 3, 0x2A, 7]
        );
        // Empty and negative counts are the empty stack; drop with slot -1.
        let drop = decode_exact::<SetCreativeModeSlot>(&[0xFF, 0xFF, 0]).unwrap();
        assert_eq!(drop.slot, -1);
        assert_eq!(drop.stack, DelimitedStack::Empty);
        assert_eq!(
            decode_exact::<DelimitedStack>(&[0xFF, 0xFF, 0xFF, 0xFF, 0x0F]).unwrap(),
            DelimitedStack::Empty
        );
        // A value length beyond the packet is rejected.
        assert!(decode_exact::<DelimitedStack>(&[1, 1, 1, 0, 3, 9, 0x2A]).is_err());
    }

    #[test]
    fn pick_packets_layout() {
        let block = PickItemFromBlock {
            pos: BlockPos::new(0, 0, 0),
            include_data: true,
        };
        assert_eq!(round_trip(&block), [0, 0, 0, 0, 0, 0, 0, 0, 1]);
        assert_eq!(serverbound(&block), Serverbound::PickItemFromBlock(block));
        let entity = PickItemFromEntity {
            entity_id: VarInt(300),
            include_data: false,
        };
        assert_eq!(round_trip(&entity), [0xAC, 0x02, 0]);
        assert_eq!(
            serverbound(&entity),
            Serverbound::PickItemFromEntity(entity)
        );
    }

    #[test]
    fn container_click_layout() {
        let packet = ContainerClick {
            container_id: VarInt(1),
            state_id: VarInt(3),
            slot: -999,
            button: 0,
            input: ClickType::Pickup,
            changed_slots: vec![ChangedSlot {
                slot: 4,
                stack: hashed(20, 2),
            }],
            carried: HashedStack::EMPTY,
        };
        let bytes = round_trip(&packet);
        let mut expected = vec![1, 3];
        expected.extend_from_slice(&(-999i16).to_be_bytes());
        expected.extend_from_slice(&[0, 0, 1, 0, 4]);
        expected.extend_from_slice(&[1, 20, 2, 1, 5, 0xFF, 0xFF, 0xFF, 0xFE, 1, 9]);
        expected.push(0);
        assert_eq!(bytes, expected);
        assert_eq!(
            serverbound(&packet),
            Serverbound::ContainerClick(packet.clone())
        );
        // Unknown click types are pickups.
        let mut forged = bytes.clone();
        forged[5] = 42;
        assert_eq!(
            decode_exact::<ContainerClick>(&forged).unwrap().input,
            ClickType::Pickup
        );
        // More than 128 changed slots are rejected.
        let mut too_many = vec![1, 3, 0, 0, 0, 0, 129, 1];
        too_many.extend(std::iter::repeat_n(0, 129 * 3 + 1));
        assert!(decode_exact::<ContainerClick>(&too_many).is_err());
        let big = ContainerClick {
            changed_slots: vec![
                ChangedSlot {
                    slot: 0,
                    stack: HashedStack::EMPTY
                };
                MAX_CHANGED_SLOTS + 1
            ],
            ..packet
        };
        assert!(big.encode(&mut Vec::new()).is_err());
    }

    #[test]
    fn hashed_stack_limits() {
        let mut bytes = vec![1, 1, 1];
        bytes.extend_from_slice(&[0x81, 0x02]); // 257 added
        bytes.extend(std::iter::repeat_n(0, 257 * 5 + 1));
        assert!(decode_exact::<HashedStack>(&bytes).is_err());
        let full = HashedStack(Some(HashedItem {
            item: 1,
            count: 1,
            added: Vec::new(),
            removed: vec![1; MAX_HASHED_COMPONENTS],
        }));
        round_trip(&full);
        let over = HashedStack(Some(HashedItem {
            removed: vec![1; MAX_HASHED_COMPONENTS + 1],
            ..full.0.unwrap()
        }));
        assert!(over.encode(&mut Vec::new()).is_err());
    }

    #[test]
    fn other_serverbound_container_packets() {
        let close = ServerboundContainerClose {
            container_id: VarInt(2),
        };
        assert_eq!(round_trip(&close), [2]);
        assert_eq!(serverbound(&close), Serverbound::ContainerClose(close));
        let button = ContainerButtonClick {
            container_id: VarInt(2),
            button_id: VarInt(1),
        };
        assert_eq!(round_trip(&button), [2, 1]);
        assert_eq!(
            serverbound(&button),
            Serverbound::ContainerButtonClick(button)
        );
        let state = ContainerSlotStateChanged {
            slot_id: VarInt(4),
            container_id: VarInt(2),
            new_state: true,
        };
        assert_eq!(round_trip(&state), [4, 2, 1]);
        assert_eq!(
            serverbound(&state),
            Serverbound::ContainerSlotStateChanged(state)
        );
        let bundle = BundleItemSelected {
            slot_id: VarInt(10),
            selected_item_index: VarInt(-1),
        };
        assert_eq!(round_trip(&bundle), [10, 0xFF, 0xFF, 0xFF, 0xFF, 0x0F]);
        assert_eq!(
            serverbound(&bundle),
            Serverbound::BundleItemSelected(bundle)
        );
        // Any negative index but -1 is refused, like the official packet's constructor.
        assert!(decode_exact::<BundleItemSelected>(&[10, 0xFE, 0xFF, 0xFF, 0xFF, 0x0F]).is_err());
    }

    #[test]
    fn clientbound_container_packets_layout() {
        let stone = EncodedStack::bare(1, 64);
        let content = ContainerSetContent {
            container_id: VarInt(0),
            state_id: VarInt(1),
            items: vec![EncodedStack::EMPTY, stone.clone()],
            carried: EncodedStack::EMPTY,
        };
        assert_eq!(round_trip(&content), [0, 1, 2, 0, 64, 1, 0, 0, 0]);
        let slot = ContainerSetSlot {
            container_id: VarInt(0),
            state_id: VarInt(2),
            slot: 45,
            stack: stone.clone(),
        };
        assert_eq!(round_trip(&slot), [0, 2, 0, 45, 64, 1, 0, 0]);
        assert_eq!(
            round_trip(&ContainerSetData {
                container_id: VarInt(3),
                id: 1,
                value: -1,
            }),
            [3, 0, 1, 0xFF, 0xFF]
        );
        assert_eq!(
            round_trip(&ContainerClose {
                container_id: VarInt(3)
            }),
            [3]
        );
        assert_eq!(
            round_trip(&SetCursorItem {
                stack: stone.clone()
            }),
            [64, 1, 0, 0]
        );
        assert_eq!(
            round_trip(&SetPlayerInventory {
                slot: VarInt(40),
                stack: EncodedStack::EMPTY,
            }),
            [40, 0]
        );
        let screen = OpenScreen {
            container_id: VarInt(1),
            menu_type: VarInt(2),
            title: TextComponent::text("Chest"),
        };
        let bytes = round_trip(&screen);
        assert_eq!(bytes[..2], [1, 2]);
        assert_eq!(
            round_trip(&MountScreenOpen {
                container_id: VarInt(7),
                inventory_columns: VarInt(0),
                entity_id: 42,
            }),
            [7, 0, 0, 0, 0, 42],
            "the container id, the columns and the mount's int id"
        );
    }

    #[test]
    fn rename_item_and_set_beacon_layout() {
        let rename = RenameItem {
            name: BoundedString("ab".to_owned()),
        };
        assert_eq!(round_trip(&rename), [2, b'a', b'b']);
        assert_eq!(serverbound(&rename), Serverbound::RenameItem(rename));
        let beacon = SetBeacon {
            primary: Some(VarInt(1)),
            secondary: None,
        };
        assert_eq!(round_trip(&beacon), [1, 1, 0]);
        assert_eq!(serverbound(&beacon), Serverbound::SetBeacon(beacon));
    }

    #[test]
    fn edit_book_round_trips_with_and_without_title() {
        let signed = EditBook {
            slot: VarInt(0),
            pages: vec!["one".to_owned(), "two".to_owned()],
            title: Some("Title".to_owned()),
        };
        assert_eq!(
            round_trip(&signed),
            [
                0, 2, 3, b'o', b'n', b'e', 3, b't', b'w', b'o', 1, 5, b'T', b'i', b't', b'l', b'e'
            ]
        );
        assert_eq!(serverbound(&signed), Serverbound::EditBook(signed));
        let unsigned = EditBook {
            slot: VarInt(40),
            pages: Vec::new(),
            title: None,
        };
        assert_eq!(round_trip(&unsigned), [40, 0, 0]);
        assert_eq!(serverbound(&unsigned), Serverbound::EditBook(unsigned));
    }

    #[test]
    fn edit_book_accepts_the_limits() {
        let full = EditBook {
            slot: VarInt(0),
            pages: vec!["a".repeat(MAX_BOOK_PAGE_CHARS); MAX_BOOK_PAGES],
            title: Some("t".repeat(MAX_BOOK_TITLE_CHARS)),
        };
        round_trip(&full);
    }

    #[test]
    fn edit_book_refuses_over_the_limits() {
        let edit = |pages: i32, page_len: Option<i32>, title_len: Option<i32>| {
            let mut bytes = Vec::new();
            VarInt(0).encode(&mut bytes).unwrap();
            VarInt(pages).encode(&mut bytes).unwrap();
            for _ in 0..pages {
                let len = page_len.unwrap_or(0);
                VarInt(len).encode(&mut bytes).unwrap();
                bytes.extend(std::iter::repeat_n(b'a', usize::try_from(len).unwrap()));
            }
            match title_len {
                None => false.encode(&mut bytes).unwrap(),
                Some(len) => {
                    true.encode(&mut bytes).unwrap();
                    VarInt(len).encode(&mut bytes).unwrap();
                    bytes.extend(std::iter::repeat_n(b'a', usize::try_from(len).unwrap()));
                }
            }
            bytes
        };
        // One page more than 100.
        let too_many = edit(i32::try_from(MAX_BOOK_PAGES).unwrap() + 1, None, None);
        assert!(decode_exact::<EditBook>(&too_many).is_err());
        // One character more than a page holds.
        let long_page = edit(
            1,
            Some(i32::try_from(MAX_BOOK_PAGE_CHARS).unwrap() + 1),
            None,
        );
        assert!(decode_exact::<EditBook>(&long_page).is_err());
        // One character more than a title holds.
        let long_title = edit(
            0,
            None,
            Some(i32::try_from(MAX_BOOK_TITLE_CHARS).unwrap() + 1),
        );
        assert!(decode_exact::<EditBook>(&long_title).is_err());
        // The limits themselves decode.
        let at_limits = edit(
            i32::try_from(MAX_BOOK_PAGES).unwrap(),
            Some(i32::try_from(MAX_BOOK_PAGE_CHARS).unwrap()),
            Some(i32::try_from(MAX_BOOK_TITLE_CHARS).unwrap()),
        );
        assert!(decode_exact::<EditBook>(&at_limits).is_ok());
    }

    #[test]
    fn merchant_packets_layout() {
        let select = SelectTrade { item: VarInt(3) };
        assert_eq!(round_trip(&select), [3]);
        assert_eq!(serverbound(&select), Serverbound::SelectTrade(select));
        let offers = MerchantOffers {
            container_id: VarInt(2),
            offers: vec![MerchantOffer {
                buy_a: EncodedItemCost::bare(9, 3),
                sell: EncodedStack::bare(1, 1),
                buy_b: None,
                out_of_stock: false,
                uses: 1,
                max_uses: 12,
                xp: 5,
                special_price_diff: -2,
                price_multiplier: 0.05,
                demand: 4,
            }],
            villager_level: VarInt(3),
            villager_xp: VarInt(40),
            show_progress: true,
            can_restock: true,
        };
        let bytes = round_trip(&offers);
        assert_eq!(
            &bytes[..4],
            [2, 1, 9, 3],
            "container, count, cost item, count"
        );
        assert!(
            bytes.ends_with(&[3, 40, 1, 1]),
            "level, xp, progress, restock"
        );
    }

    proptest! {
        #[test]
        fn container_click_round_trip(
            container in 0..101i32,
            state in 0..32768i32,
            slot in any::<i16>(),
            button in any::<i8>(),
            input in 0..7i32,
            changed in proptest::collection::vec(
                (any::<i16>(), proptest::option::of((1..1700i32, 1..100i32, any::<i32>()))),
                0..6,
            ),
        ) {
            let packet = ContainerClick {
                container_id: VarInt(container),
                state_id: VarInt(state),
                slot,
                button,
                input: ClickType::from_id(input),
                changed_slots: changed
                    .into_iter()
                    .map(|(slot, stack)| ChangedSlot {
                        slot,
                        stack: HashedStack(stack.map(|(item, count, hash)| HashedItem {
                            item,
                            count,
                            added: vec![HashedComponent { component_type: 1, hash }],
                            removed: Vec::new(),
                        })),
                    })
                    .collect(),
                carried: hashed(1, 1),
            };
            prop_assert_eq!(decode_exact::<ContainerClick>(&enc(&packet)).unwrap(), packet);
        }

        #[test]
        fn delimited_stack_round_trip(
            item in 1..1700i32,
            count in 1..100i32,
            added in proptest::collection::btree_map(
                0..122i32,
                proptest::collection::vec(any::<u8>(), 0..20),
                0..5,
            ),
            removed in proptest::collection::btree_set(0..122i32, 0..5),
        ) {
            // A decoded stack lists each type once, added or removed.
            let removed: Vec<i32> = removed
                .into_iter()
                .filter(|component_type| !added.contains_key(component_type))
                .collect();
            let stack = DelimitedStack::Item(DelimitedItem {
                item,
                count,
                added: added
                    .into_iter()
                    .map(|(component_type, value)| DelimitedComponent {
                        component_type,
                        value: value.into(),
                    })
                    .collect(),
                removed,
            });
            prop_assert_eq!(decode_exact::<DelimitedStack>(&enc(&stack)).unwrap(), stack);
        }
    }
}
