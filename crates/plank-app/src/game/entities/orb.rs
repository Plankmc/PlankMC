//! Experience orbs in the game loop (M10 design D15; spike S6): their tracker view (the
//! generic one with the synched value at index 8 taken from the record) and the player's touch
//! of one orb per tick.
//!
//! [`ServerState::touch_one_orb`] is `Player.aiStep`'s orb part (step 6b″): the orbs whose box
//! meets the player's box inflated by (1, 0.5, 1), in the store's query order, among those the
//! trackers already show, and one of them picked with the entity random (`Util.getRandom`,
//! drawn even when the delay then refuses it). `playerTouch`: with the take-XP delay at 0 it
//! becomes 2, `take_item_entity` (count 1) goes to the orb's viewers, Mending repairs the
//! equipment (`plank_game::entity::orb::repair_player_items`; the new stacks reach the player
//! with the next menu broadcast), the rest become experience points, and the orb's count drops:
//! at 0 it leaves the store and its `remove_entities` goes out at once (S6: `take`, `remove`,
//! then the tick's `set_experience`).

use plank_game::enchant::EQUIPMENT_ORDER;
use plank_game::entity::orb::{DATA_VALUE, repair_player_items};
use plank_game::entity::{Entity, EntityKind, RemovalReason};
use plank_game::living::experience::TAKE_XP_DELAY;
use plank_items::components::equippable::EquipmentSlot;
use plank_items::{ItemSlot, ItemStack};
use plank_ports::ConnectionId;
use plank_protocol::packets::play::{EntityDataItem, EntityDataValue, TakeItemEntity};
use plank_protocol::types::VarInt;

use super::super::ServerState;
use super::super::player::Player;
use super::super::tracking::EntityView;
use super::{encode, generic_view, tracking_range, type_info};

/// Half the width of a player's box.
const PLAYER_HALF_WIDTH: f64 = 0.3;
/// Height of a standing player's box.
const PLAYER_HEIGHT: f64 = 1.8;
/// Height of a crouching player's box.
const CROUCHING_HEIGHT: f64 = 1.5;

/// The tracker view of an orb: the generic view, with the orb's value at index 8 when the
/// record does not hold it (a loaded or summoned orb).
pub(super) fn view(entity: &Entity) -> Option<EntityView> {
    let EntityKind::ExperienceOrb(orb) = &entity.kind else {
        return None;
    };
    let range = type_info(entity.base.type_id).and_then(|info| tracking_range(info.tracking))?;
    let mut view = generic_view(entity, range);
    if !view.data.iter().any(|item| item.index == DATA_VALUE) {
        let at = view.data.partition_point(|item| item.index < DATA_VALUE);
        view.data.insert(
            at,
            EntityDataItem {
                index: DATA_VALUE,
                value: EntityDataValue::Int(orb.value),
            },
        );
    }
    Some(view)
}

/// Writes a changed equipment slot into the player's inventory.
fn write_equipment(player: &mut Player, slot: EquipmentSlot, stack: ItemStack) {
    let items = &mut player.inventory_mut().items;
    let index = match slot {
        EquipmentSlot::Mainhand => {
            items.set_main_hand(stack);
            return;
        }
        EquipmentSlot::Offhand => 40,
        EquipmentSlot::Feet => 36,
        EquipmentSlot::Legs => 37,
        EquipmentSlot::Chest => 38,
        EquipmentSlot::Head => 39,
        EquipmentSlot::Body => 41,
        EquipmentSlot::Saddle => 42,
    };
    items.set(index, ItemSlot::from_stack(stack));
}

impl ServerState {
    /// `Player.aiStep`'s touch of experience orbs for the player on `connection`; see the
    /// module documentation. Returns whether an orb was taken.
    pub(in crate::game) fn touch_one_orb(&mut self, connection: ConnectionId) -> bool {
        let crouching = self.tracking.is_crouching(connection);
        let Some(player) = self.players.get(&connection) else {
            return false;
        };
        if player.is_spectator()
            || player.is_disconnected()
            || !player.client_loaded()
            || player.living().is_dead_or_dying()
        {
            return false;
        }
        let pos = player.pos();
        let height = if crouching {
            CROUCHING_HEIGHT
        } else {
            PLAYER_HEIGHT
        };
        let area = [
            pos.x - PLAYER_HALF_WIDTH - 1.0,
            pos.y - 0.5,
            pos.z - PLAYER_HALF_WIDTH - 1.0,
            pos.x + PLAYER_HALF_WIDTH + 1.0,
            pos.y + height + 0.5,
            pos.z + PLAYER_HALF_WIDTH + 1.0,
        ];
        let tracked = &self.entities.store_tracked;
        let touching: Vec<i32> = self
            .block_changes
            .context
            .entities
            .entities_in(&area, |entity| {
                entity.base.is_alive() && matches!(entity.kind, EntityKind::ExperienceOrb(_))
            })
            .into_iter()
            .filter(|id| tracked.contains(id))
            .collect();
        if touching.is_empty() {
            return false;
        }
        let len = i32::try_from(touching.len()).unwrap_or(i32::MAX);
        let random = &mut self.block_changes.context.entity_random;
        let pick = usize::try_from(random.next_int(len)).unwrap_or(0);
        let id = touching[pick.min(touching.len() - 1)];
        self.player_touch_orb(connection, id)
    }

    /// `ExperienceOrb.playerTouch` of the orb `id` by the player on `connection`.
    fn player_touch_orb(&mut self, connection: ConnectionId, id: i32) -> bool {
        let Some(value) = self
            .block_changes
            .context
            .entities
            .get(id)
            .and_then(|entity| match &entity.kind {
                EntityKind::ExperienceOrb(orb) => Some(orb.value),
                _ => None,
            })
        else {
            return false;
        };
        let Some(player) = self.players.get_mut(&connection) else {
            return false;
        };
        let experience = &mut player.living_mut().experience;
        if experience.take_xp_delay != 0 {
            return false;
        }
        experience.take_xp_delay = TAKE_XP_DELAY;
        let collector = player.entity_id();
        // `Player.take(orb, 1)`.
        if let Some(packet) = encode(&TakeItemEntity {
            item_id: VarInt(id),
            player_id: VarInt(collector),
            amount: VarInt(1),
        }) {
            self.tracking
                .send_to_entity_viewers(id, &packet, &mut self.players);
        }
        // Mending first, then the points left.
        let Some(player) = self.players.get_mut(&connection) else {
            return false;
        };
        let mut equipment = crate::game::inventory::equipment::current_equipment(player);
        let mut changed = [false; 8];
        let left = repair_player_items(
            &mut equipment,
            value,
            &mut self.block_changes.context.entity_random,
            &mut changed,
        );
        for ((slot, stack), changed) in EQUIPMENT_ORDER.iter().zip(equipment).zip(changed) {
            if changed {
                write_equipment(player, *slot, stack);
            }
        }
        if left > 0 {
            player.living_mut().experience.give_points(left);
        }
        // The count; the last one leaves the level at once.
        let store = &mut self.block_changes.context.entities;
        let emptied = match store.get_mut(id).map(|entity| &mut entity.kind) {
            Some(EntityKind::ExperienceOrb(orb)) => {
                orb.count -= 1;
                orb.count <= 0
            }
            _ => false,
        };
        if emptied {
            store.remove(id, RemovalReason::Discarded);
            self.entities.store_tracked.swap_remove(&id);
            self.tracking.remove_entity(id, &mut self.players);
            self.refresh_store_records();
        }
        true
    }
}
