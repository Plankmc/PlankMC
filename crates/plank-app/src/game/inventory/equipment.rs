//! Equipment other players see (D24): `LivingEntity.detectEquipmentUpdates` (entity event 55
//! for a pure hand swap, `set_equipment` for the rest, to the players tracking the player but
//! not to the player), the pairing entry list, and Paper's `OVERSIZED` sanitising of stacks
//! sent to other players: a `container` component is sent empty, `bundle_contents` becomes
//! paper stacks whose counts stand for the bundle's fullness, and `charged_projectiles` shows
//! one arrow or one firework rocket.
//!
//! Every changed slot also swaps its attribute modifiers on the player's attribute map (M10
//! D21: `collectEquipmentChanges` removes the old stack's and adds the new stack's, a pure hand
//! swap included); the tracker syncs the dirty attributes at its next pass.

use std::sync::Arc;

use plank_game::menu::same_stack;
use plank_items::components::container::{BundleContents, ContainerContents};
use plank_items::components::equippable::EquipmentSlot;
use plank_items::wire::Writer;
use plank_items::{
    ComponentPatch, ComponentType, ComponentValue, ItemId, ItemStack, ItemStackTemplate,
};
use plank_ports::ConnectionId;
use plank_protocol::packets::play::command::EntityEvent;
use plank_protocol::packets::play::entity::{EquipmentEntry, SetEquipment};
use plank_protocol::types::{EncodedStack, VarInt};
use rustc_hash::FxHashMap;

use super::encode_stack;
use crate::game::player::Player;
use crate::game::tracking::can_see;

/// Entity event of a main hand / off-hand exchange (`LivingEntity.handleHandSwap`).
pub(crate) const HAND_SWAP_EVENT: i8 = 55;

/// The equipment slots in [`current_equipment`]'s order (`EquipmentSlot.VALUES`).
const SLOTS: [EquipmentSlot; 8] = [
    EquipmentSlot::Mainhand,
    EquipmentSlot::Offhand,
    EquipmentSlot::Feet,
    EquipmentSlot::Legs,
    EquipmentSlot::Chest,
    EquipmentSlot::Head,
    EquipmentSlot::Body,
    EquipmentSlot::Saddle,
];

/// The equipment of a player in `EquipmentSlot` order (main hand, off-hand, feet, legs,
/// chest, head, body, saddle), as other players are shown it (locked stacks bare).
pub(crate) fn current_equipment(player: &Player) -> [ItemStack; 8] {
    let inv = &player.inventory().items;
    [
        inv.main_hand().client_view(),
        inv.client_view(40),
        inv.client_view(36),
        inv.client_view(37),
        inv.client_view(38),
        inv.client_view(39),
        inv.client_view(41),
        inv.client_view(42),
    ]
}

/// The item of each slot of [`current_equipment`]'s order, without building the stacks:
/// what `current_equipment(player).map(ItemStack::item)` gives.
pub(crate) fn current_equipment_items(player: &Player) -> [ItemId; 8] {
    let inv = &player.inventory().items;
    [
        item_of(inv.main_hand()),
        item_of(inv.get(40)),
        item_of(inv.get(36)),
        item_of(inv.get(37)),
        item_of(inv.get(38)),
        item_of(inv.get(39)),
        item_of(inv.get(41)),
        item_of(inv.get(42)),
    ]
}

/// What `slot.client_view().item()` is, without the stack.
fn item_of(slot: &plank_items::slot::ItemSlot) -> ItemId {
    match slot {
        plank_items::slot::ItemSlot::Empty => ItemId::AIR,
        plank_items::slot::ItemSlot::Stack(stack) => stack.item(),
        plank_items::slot::ItemSlot::Locked(raw) => raw.item.unwrap_or(ItemId::AIR),
    }
}

/// `ServerEntity.sendPairingData`'s `set_equipment`: every non-empty slot, or nothing.
/// The pairing bundle (`tracking.rs`) sends it after `update_attributes`.
pub(crate) fn pairing_packet(player: &Player) -> Option<SetEquipment> {
    let entries: Vec<EquipmentEntry> = current_equipment(player)
        .iter()
        .enumerate()
        .filter(|(_, stack)| !stack.is_empty())
        .map(|(ordinal, stack)| entry(ordinal, stack))
        .collect();
    (!entries.is_empty()).then(|| SetEquipment {
        entity_id: VarInt(player.entity_id()),
        entries,
    })
}

fn entry(ordinal: usize, stack: &ItemStack) -> EquipmentEntry {
    EquipmentEntry {
        slot: u8::try_from(ordinal).unwrap_or(0),
        stack: sanitized(stack),
    }
}

/// Takes away what the equipment last seen gave the player's attributes and forgets it, so
/// that the next detection treats whatever is worn then as new. For a respawn that drops the
/// inventory: the player keeps its attributes, and the trackers pair it anew.
pub(crate) fn forget_worn(player: &mut Player) {
    let worn = std::mem::replace(
        &mut player.inventory_mut().last_equipment,
        std::array::from_fn(|_| ItemStack::EMPTY),
    );
    let attributes = &mut player.living_mut().attributes;
    for (slot, stack) in SLOTS.iter().zip(&worn) {
        plank_game::attribute::equipment::apply_change(attributes, *slot, stack, &ItemStack::EMPTY);
    }
}

/// `detectEquipmentUpdates` for one player: compares the equipment with what the trackers
/// were last told and sends the differences.
pub(crate) fn detect_changes(
    players: &mut FxHashMap<ConnectionId, Player>,
    connection: ConnectionId,
    broadcast_range_percentage: i32,
    server_view_distance: i32,
) {
    let Some(player) = players.get_mut(&connection) else {
        return;
    };
    let current = current_equipment(player);
    let entity_id = player.entity_id();
    let last = &mut player.inventory_mut().last_equipment;
    let mut changed: Vec<usize> = (0..8)
        .filter(|&i| !same_stack(&current[i], &last[i]))
        .collect();
    if changed.is_empty() {
        return;
    }
    // The attribute modifiers of every changed slot, in slot order (S19: applied when the
    // change is detected, synced at the next tracker pass).
    let attribute_changes: Vec<(EquipmentSlot, ItemStack, ItemStack)> = changed
        .iter()
        .map(|&i| (SLOTS[i], last[i].clone(), current[i].clone()))
        .collect();
    let mut swap = false;
    if changed.contains(&0)
        && changed.contains(&1)
        && same_stack(&current[0], &last[1])
        && same_stack(&current[1], &last[0])
    {
        swap = true;
        changed.retain(|&i| i > 1);
        last[0] = current[0].clone();
        last[1] = current[1].clone();
    }
    for &i in &changed {
        last[i] = current[i].clone();
    }
    let attributes = &mut player.living_mut().attributes;
    for (slot, old, new) in &attribute_changes {
        plank_game::attribute::equipment::apply_change(attributes, *slot, old, new);
    }
    let viewers: Vec<ConnectionId> = {
        let Some(player) = players.get(&connection) else {
            return;
        };
        players
            .values()
            .filter(|viewer| {
                can_see(
                    viewer,
                    player,
                    broadcast_range_percentage,
                    server_view_distance,
                )
            })
            .map(Player::connection_id)
            .collect()
    };
    if viewers.is_empty() {
        return;
    }
    let equipment = (!changed.is_empty()).then(|| SetEquipment {
        entity_id: VarInt(entity_id),
        entries: changed.iter().map(|&i| entry(i, &current[i])).collect(),
    });
    for viewer in viewers {
        let Some(viewer) = players.get_mut(&viewer) else {
            continue;
        };
        if swap {
            viewer.send(&EntityEvent {
                entity_id,
                event: HAND_SWAP_EVENT,
            });
        }
        if let Some(packet) = &equipment {
            viewer.send(packet);
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Paper's OVERSIZED sanitiser
// ---------------------------------------------------------------------------------------------

/// A stack as sent to other players.
pub(crate) fn sanitized(stack: &ItemStack) -> EncodedStack {
    let patch = stack.patch();
    let needs = patch
        .added()
        .any(|(ty, value)| sanitize_value(ty, value).is_some());
    if !needs {
        return encode_stack(stack);
    }
    let mut copy = ComponentPatch::new();
    for (ty, value) in patch.entries() {
        match value {
            Some(value) => copy.set(
                ty,
                sanitize_value(ty, value).unwrap_or_else(|| value.clone()),
            ),
            None => copy.remove(ty),
        }
    }
    let mut out = Vec::new();
    let mut w = Writer::new(&mut out);
    w.var_int(stack.count());
    w.var_int(i32::from(stack.item().raw()));
    match copy.write_wire(&mut w) {
        Ok(()) => EncodedStack::from_wire(out),
        Err(_) => encode_stack(stack),
    }
}

/// The replacement of one patch value, if the sanitiser changes it.
fn sanitize_value(ty: ComponentType, value: &ComponentValue) -> Option<ComponentValue> {
    match (ty, value) {
        (ComponentType::CONTAINER, ComponentValue::Container(_)) => {
            Some(ComponentValue::Container(Arc::new(ContainerContents {
                items: Vec::new(),
            })))
        }
        (ComponentType::CHARGED_PROJECTILES, ComponentValue::ChargedProjectiles(items))
            if !items.is_empty() =>
        {
            let firework = ItemId::from_name("minecraft:firework_rocket");
            let shown = if items.iter().any(|t| Some(t.item) == firework) {
                firework
            } else {
                ItemId::from_name("minecraft:arrow")
            };
            shown.map(|item| {
                ComponentValue::ChargedProjectiles(Arc::new(vec![ItemStackTemplate::of(item)]))
            })
        }
        (ComponentType::BUNDLE_CONTENTS, ComponentValue::BundleContents(contents))
            if !contents.is_empty() =>
        {
            let paper = ItemId::from_name("minecraft:paper")?;
            let mut size = bundle_fullness(contents.items());
            let mut shown = Vec::new();
            if size <= 64 {
                shown.push(paper_stack(paper, size.max(1)));
            } else {
                while size > 0 {
                    let count = size.min(64);
                    shown.push(paper_stack(paper, count));
                    size -= count;
                }
            }
            Some(ComponentValue::BundleContents(Arc::new(
                BundleContents::new(shown),
            )))
        }
        _ => None,
    }
}

fn paper_stack(paper: ItemId, count: i32) -> ItemStackTemplate {
    let mut template = ItemStackTemplate::of(paper);
    template.count = count;
    template
}

/// `Mth.mulAndTruncate(weight, 64)` of a bundle's contents (`BundleContents.weight`).
fn bundle_fullness(items: &[ItemStackTemplate]) -> i32 {
    let (num, den) = content_weight(items, 0).unwrap_or((1, 1));
    i32::try_from(num.saturating_mul(64) / den.max(1)).unwrap_or(i32::MAX)
}

fn gcd(mut a: u128, mut b: u128) -> u128 {
    while b != 0 {
        (a, b) = (b, a % b);
    }
    a.max(1)
}

fn add((an, ad): (u128, u128), (bn, bd): (u128, u128)) -> Option<(u128, u128)> {
    let num = an.checked_mul(bd)?.checked_add(bn.checked_mul(ad)?)?;
    let den = ad.checked_mul(bd)?;
    let g = gcd(num, den);
    Some((num / g, den / g))
}

fn content_weight(items: &[ItemStackTemplate], depth: usize) -> Option<(u128, u128)> {
    if depth > 64 {
        return None;
    }
    let mut total = (0, 1);
    for template in items {
        let one = item_weight(template, depth)?;
        let count = u128::try_from(template.count.max(0)).ok()?;
        total = add(total, (one.0.checked_mul(count)?, one.1))?;
    }
    Some(total)
}

fn item_weight(template: &ItemStackTemplate, depth: usize) -> Option<(u128, u128)> {
    let stack = template.create();
    if let Some(ComponentValue::BundleContents(inner)) = stack.get(ComponentType::BUNDLE_CONTENTS) {
        return add(content_weight(inner.items(), depth + 1)?, (1, 16));
    }
    if matches!(stack.get(ComponentType::BEES), Some(ComponentValue::Bees(bees)) if !bees.is_empty())
    {
        return Some((1, 1));
    }
    Some((1, u128::try_from(stack.max_stack_size().max(1)).ok()?))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(name: &str, count: i32) -> ItemStack {
        plank_mojang::testing::install_registries().expect("official server jar");
        ItemStack::of(ItemId::from_name(name).unwrap(), count)
    }

    #[test]
    fn plain_stacks_are_not_touched() {
        let stone = item("minecraft:stone", 3);
        assert_eq!(sanitized(&stone), encode_stack(&stone));
    }

    #[test]
    fn shulker_contents_are_hidden() {
        let mut shulker = item("minecraft:shulker_box", 1);
        shulker.set(
            ComponentType::CONTAINER,
            ComponentValue::Container(Arc::new(ContainerContents {
                items: vec![Some(ItemStackTemplate::of(
                    ItemId::from_name("minecraft:diamond").unwrap(),
                ))],
            })),
        );
        let sent = plank_items::wire::decode_optional_stack(sanitized(&shulker).as_bytes())
            .expect("decodes");
        match sent.get(ComponentType::CONTAINER) {
            Some(ComponentValue::Container(contents)) => assert!(contents.items.is_empty()),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn overflowing_bundle_becomes_several_paper_stacks() {
        // 20 ender pearls: weight 20/16 > 1, so `Mth.mulAndTruncate(weight, 64)` is 80 and
        // the sanitised contents are two paper stacks, 64 and 16.
        let mut pearls = ItemStackTemplate::of(ItemId::from_name("minecraft:ender_pearl").unwrap());
        pearls.count = 20;
        let mut bundle = item("minecraft:bundle", 1);
        bundle.set(
            ComponentType::BUNDLE_CONTENTS,
            ComponentValue::BundleContents(Arc::new(BundleContents::new(vec![pearls]))),
        );
        let sent = plank_items::wire::decode_optional_stack(sanitized(&bundle).as_bytes())
            .expect("decodes");
        match sent.get(ComponentType::BUNDLE_CONTENTS) {
            Some(ComponentValue::BundleContents(contents)) => {
                let paper = ItemId::from_name("minecraft:paper").unwrap();
                assert_eq!(contents.len(), 2);
                assert_eq!(contents.items()[0].item, paper);
                assert_eq!(contents.items()[0].count, 64);
                assert_eq!(contents.items()[1].item, paper);
                assert_eq!(contents.items()[1].count, 16);
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn bundle_becomes_paper_by_fullness() {
        plank_mojang::testing::install_registries().expect("official server jar");
        let mut bundle = item("minecraft:bundle", 1);
        let mut pearls = ItemStackTemplate::of(ItemId::from_name("minecraft:ender_pearl").unwrap());
        pearls.count = 8;
        bundle.set(
            ComponentType::BUNDLE_CONTENTS,
            ComponentValue::BundleContents(Arc::new(BundleContents::new(vec![pearls]))),
        );
        // 8 of 16 ender pearls: half full, 32 paper.
        let sent = plank_items::wire::decode_optional_stack(sanitized(&bundle).as_bytes())
            .expect("decodes");
        match sent.get(ComponentType::BUNDLE_CONTENTS) {
            Some(ComponentValue::BundleContents(contents)) => {
                assert_eq!(contents.len(), 1);
                assert_eq!(
                    contents.items()[0].item,
                    ItemId::from_name("minecraft:paper").unwrap()
                );
                assert_eq!(contents.items()[0].count, 32);
            }
            other => panic!("{other:?}"),
        }
    }
}
