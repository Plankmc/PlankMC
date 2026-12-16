//! Item stacks in captured and scripted packets, through `plank-items` (M7 design D5).
//!
//! `plank-protocol` carries clientbound stacks pre-encoded ([`EncodedStack`]): to find where a
//! stack ends it must measure each added component value, which only `plank-items` can do.
//! This module passes that measure explicitly ([`component_value_length`] to
//! [`EncodedStack::read_with`]) in its own body decoders ([`decode_container_set_content`],
//! [`decode_container_set_slot`], [`decode_set_cursor_item`], [`decode_set_player_inventory`],
//! [`decode_set_equipment`]), so a capture never depends on process-wide state. Packets whose
//! stacks sit deep inside other values (entity data, recipe displays) decode through their
//! `Decode` impls, which read the process-wide measure: call [`install`] once first.
//!
//! The other direction builds what a vanilla client sends: [`hashed`] (the `HashedStack` of a
//! `container_click`, with `plank-items`' CRC32C component hashes) and [`delimited`] (the
//! length-prefixed stack of `set_creative_mode_slot`).
//!
//! [`MenuView`] follows the menus a client sees (open screen, contents, slots, carried stack
//! and state ids) from a trace, decoding every stack into an [`ItemStack`].

use std::collections::BTreeMap;

use anyhow::{Context, Result, anyhow, ensure};
use plank_data::GameVersion;
use plank_items::components::ComponentValue;
use plank_items::registry::IdTranslation;
use plank_items::wire::{Reader, decode_optional_stack};
use plank_items::{ComponentType, ItemId, ItemStack};
use plank_protocol::State;
use plank_protocol::packets::play::{
    ContainerSetContent, ContainerSetSlot, EquipmentEntry, SetCursorItem, SetEquipment,
    SetPlayerInventory,
};
use plank_protocol::types::{
    DelimitedComponent, DelimitedItem, DelimitedStack, EncodedStack, HashedComponent, HashedItem,
    HashedStack, VarInt, install_component_value_length, with_stack_decode_version,
};
use plank_protocol::{Decode, decode_exact};

use crate::client::{Captured, JoinTrace};

/// The byte length of one component value at the start of `value` (the
/// [`plank_protocol::types::ComponentValueLength`] measure), read with the component's
/// `plank-items` stream codec. `None` for an unknown type or a value `plank-items` cannot read
/// (a type not modelled yet, or malformed bytes).
pub fn component_value_length(component_type: i32, value: &[u8]) -> Option<usize> {
    let ty = ComponentType::from_raw(u32::try_from(component_type).ok()?)?;
    let canonical = plank_data::translation::canonical_version();
    let from = plank_protocol::types::stack_decode_version().unwrap_or(canonical);
    let mut reader = if from == canonical {
        Reader::new(value)
    } else {
        Reader::with_translation(value, IdTranslation::new(from, canonical))
    };
    reader.nested(|r| ComponentValue::read_wire(ty, r)).ok()?;
    Some(value.len() - reader.remaining().len())
}

/// Installs [`component_value_length`] as the process-wide measure of `plank-protocol`, so the
/// `Decode` impls of packets with nested stacks (entity data, recipe displays) work. Returns
/// whether it was installed now (false when a measure was already installed; the first one
/// wins).
pub fn install() -> bool {
    install_component_value_length(component_value_length)
}

/// Reads one optional stack from `input`, measuring components with `plank-items`.
pub fn read_stack(input: &mut &[u8]) -> Result<EncodedStack> {
    EncodedStack::read_with(input, Some(component_value_length)).context("reading a stack")
}

/// Reads one optional stack as `version` encodes it (component type ids are translated to the
/// canonical tables while measuring each component).
pub fn read_stack_in(version: plank_data::GameVersion, input: &mut &[u8]) -> Result<EncodedStack> {
    plank_protocol::types::with_stack_decode_version(Some(version), || read_stack(input))
}

/// Decodes a pre-encoded stack into an [`ItemStack`] (the patch normalised against the item's
/// defaults).
pub fn decode_stack(stack: &EncodedStack) -> Result<ItemStack> {
    decode_optional_stack(stack.as_bytes()).map_err(|e| anyhow!("decoding a stack: {e}"))
}

/// Encodes an [`ItemStack`] in the clientbound optional form.
pub fn encode_stack(stack: &ItemStack) -> Result<EncodedStack> {
    plank_items::wire::encode_optional_stack(stack)
        .map(EncodedStack::from_wire)
        .map_err(|e| anyhow!("encoding a stack: {e}"))
}

/// A bare stack of `count` × the item named `name` (`minecraft:` may be omitted).
pub fn stack(name: &str, count: i32) -> Result<ItemStack> {
    let item = ItemId::from_name(name).with_context(|| format!("unknown item {name}"))?;
    Ok(ItemStack::of(item, count))
}

/// The item registry id of `name`.
pub fn item_id(name: &str) -> Result<i32> {
    let item = ItemId::from_name(name).with_context(|| format!("unknown item {name}"))?;
    Ok(i32::from(item.raw()))
}

/// The `HashedStack` a vanilla client sends for `stack` in `container_click`: item, count,
/// the CRC32C hash of every added component and the removed types. Fails when a component
/// cannot be hashed (transient or kept raw).
pub fn hashed(stack: &ItemStack) -> Result<HashedStack> {
    if stack.is_empty() {
        return Ok(HashedStack::EMPTY);
    }
    let hashed = plank_items::hash::hash_stack(stack)
        .with_context(|| format!("a component of {stack:?} cannot be hashed"))?;
    Ok(HashedStack(Some(HashedItem {
        item: hashed.item,
        count: hashed.count,
        added: hashed
            .added
            .iter()
            .map(|&(component_type, hash)| HashedComponent {
                component_type,
                hash,
            })
            .collect(),
        removed: hashed.removed.to_vec(),
    })))
}

/// The length-prefixed stack a creative client sends in `set_creative_mode_slot`.
pub fn delimited(stack: &ItemStack) -> Result<DelimitedStack> {
    if stack.is_empty() {
        return Ok(DelimitedStack::Empty);
    }
    let patch = stack.patch();
    let mut added = Vec::new();
    for (ty, value) in patch.added() {
        let mut bytes = Vec::new();
        value
            .write_wire(ty, &mut plank_items::wire::Writer::new(&mut bytes))
            .map_err(|e| anyhow!("encoding {ty}: {e}"))?;
        added.push(DelimitedComponent {
            component_type: i32::from(ty.raw()),
            value: bytes.into(),
        });
    }
    Ok(DelimitedStack::Item(DelimitedItem {
        item: i32::from(stack.item().raw()),
        count: stack.count(),
        added,
        removed: patch.removed().map(|ty| i32::from(ty.raw())).collect(),
    }))
}

// ---------------------------------------------------------------------------------------------
// Body decoders with an explicit measure
// ---------------------------------------------------------------------------------------------

fn varint(input: &mut &[u8]) -> Result<VarInt> {
    Ok(VarInt::decode(input)?)
}

fn finish<T>(input: &[u8], value: T, what: &str) -> Result<T> {
    ensure!(
        input.is_empty(),
        "{what}: {} bytes left after the body",
        input.len()
    );
    Ok(value)
}

/// Decodes a `container_set_content` body.
pub fn decode_container_set_content(body: &[u8]) -> Result<ContainerSetContent> {
    let mut input = body;
    let container_id = varint(&mut input)?;
    let state_id = varint(&mut input)?;
    let count = usize::try_from(varint(&mut input)?.0).context("negative slot count")?;
    ensure!(count <= input.len(), "slot count {count} exceeds the body");
    let mut items = Vec::with_capacity(count);
    for _ in 0..count {
        items.push(read_stack(&mut input)?);
    }
    let carried = read_stack(&mut input)?;
    finish(
        input,
        ContainerSetContent {
            container_id,
            state_id,
            items,
            carried,
        },
        "container_set_content",
    )
}

/// Decodes a `container_set_slot` body.
pub fn decode_container_set_slot(body: &[u8]) -> Result<ContainerSetSlot> {
    let mut input = body;
    let container_id = varint(&mut input)?;
    let state_id = varint(&mut input)?;
    let slot = i16::decode(&mut input)?;
    let stack = read_stack(&mut input)?;
    finish(
        input,
        ContainerSetSlot {
            container_id,
            state_id,
            slot,
            stack,
        },
        "container_set_slot",
    )
}

/// Decodes a `set_cursor_item` body.
pub fn decode_set_cursor_item(body: &[u8]) -> Result<SetCursorItem> {
    let mut input = body;
    let stack = read_stack(&mut input)?;
    finish(input, SetCursorItem { stack }, "set_cursor_item")
}

/// Decodes a `set_player_inventory` body.
pub fn decode_set_player_inventory(body: &[u8]) -> Result<SetPlayerInventory> {
    let mut input = body;
    let slot = varint(&mut input)?;
    let stack = read_stack(&mut input)?;
    finish(
        input,
        SetPlayerInventory { slot, stack },
        "set_player_inventory",
    )
}

/// Decodes a `set_equipment` body.
pub fn decode_set_equipment(body: &[u8]) -> Result<SetEquipment> {
    let mut input = body;
    let entity_id = varint(&mut input)?;
    let mut entries = Vec::new();
    loop {
        let raw = u8::decode(&mut input)?;
        let slot = raw & 0x7F;
        ensure!(slot <= 7, "equipment slot {slot}");
        entries.push(EquipmentEntry {
            slot,
            stack: read_stack(&mut input)?,
        });
        if raw & 0x80 == 0 {
            break;
        }
    }
    finish(input, SetEquipment { entity_id, entries }, "set_equipment")
}

/// Decodes a `container_set_content` body as `version` encodes its stacks.
pub fn decode_container_set_content_in(
    version: GameVersion,
    body: &[u8],
) -> Result<ContainerSetContent> {
    with_stack_decode_version(Some(version), || decode_container_set_content(body))
}

/// Decodes a `container_set_slot` body as `version` encodes its stack.
pub fn decode_container_set_slot_in(version: GameVersion, body: &[u8]) -> Result<ContainerSetSlot> {
    with_stack_decode_version(Some(version), || decode_container_set_slot(body))
}

/// Decodes a `set_cursor_item` body as `version` encodes its stack.
pub fn decode_set_cursor_item_in(version: GameVersion, body: &[u8]) -> Result<SetCursorItem> {
    with_stack_decode_version(Some(version), || decode_set_cursor_item(body))
}

/// Decodes a `set_player_inventory` body as `version` encodes its stack.
pub fn decode_set_player_inventory_in(
    version: GameVersion,
    body: &[u8],
) -> Result<SetPlayerInventory> {
    with_stack_decode_version(Some(version), || decode_set_player_inventory(body))
}

/// Decodes a captured body with its packet's `Decode` impl (nested stacks need [`install`]).
pub fn decode_body<T: Decode>(body: &[u8]) -> Result<T> {
    Ok(decode_exact(body)?)
}

// ---------------------------------------------------------------------------------------------
// Client-side menu view
// ---------------------------------------------------------------------------------------------

/// One menu as the client sees it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Menu {
    /// `minecraft:menu` registry id (`None` for the player inventory, window 0).
    pub menu_type: Option<i32>,
    /// The state id of the last full or single-slot send.
    pub state_id: i32,
    /// Every slot, in menu order (empty until the first `container_set_content`).
    pub slots: Vec<ItemStack>,
}

/// The menus and the carried stack a client would show after a trace (vanilla
/// `ClientPacketListener` bookkeeping, simplified: the container id selects the menu, the open
/// screen replaces the previous non-zero menu and `container_close` drops it).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct MenuView {
    /// Menus by container id; 0 is the player inventory.
    pub menus: BTreeMap<i32, Menu>,
    /// The open non-zero container, if any.
    pub open: Option<i32>,
    /// The carried (cursor) stack.
    pub carried: ItemStack,
    /// The player's selected hotbar slot.
    pub selected: i32,
    /// Packets whose stacks `plank-items` could not read (a component type it does not model
    /// yet): their state id was still applied, their stacks were not. One line per packet.
    pub skipped: Vec<String>,
}

impl MenuView {
    /// The view after every play packet of `trace`. A packet with a stack `plank-items` cannot
    /// read is listed in [`MenuView::skipped`] (its state id still counts) instead of failing
    /// the whole view.
    pub fn from_trace(trace: &JoinTrace) -> Result<Self> {
        let mut view = Self::default();
        for packet in trace.in_state(State::Play) {
            if let Err(e) = view.apply_for(packet, trace.version) {
                if matches!(
                    packet.name_for(trace.version),
                    "minecraft:container_set_content" | "minecraft:container_set_slot"
                ) {
                    let mut input = packet.body.as_slice();
                    if let (Ok(id), Ok(state_id)) = (varint(&mut input), varint(&mut input)) {
                        view.menus.entry(id.0).or_default().state_id = state_id.0;
                    }
                }
                view.skipped.push(format!("{}: {e:#}", packet.name()));
            }
        }
        Ok(view)
    }

    /// Applies one captured packet of a 26.3 session (packets that do not touch menus are
    /// ignored).
    pub fn apply(&mut self, packet: &Captured) -> Result<()> {
        self.apply_for(packet, GameVersion::V26_3)
    }

    /// Applies one captured packet of a `version` session: the packet is recognised by its
    /// name in that version. Its stacks are read in the canonical form, because the client
    /// normalizes a session's play packets before the trace stores them (see
    /// [`crate::client::TestClient`]).
    pub fn apply_for(&mut self, packet: &Captured, version: GameVersion) -> Result<()> {
        if packet.state != State::Play {
            return Ok(());
        }
        match packet.name_for(version) {
            "minecraft:open_screen" => {
                let mut input = packet.body.as_slice();
                let id = varint(&mut input)?.0;
                let menu_type = varint(&mut input)?.0;
                if let Some(old) = self.open.take() {
                    self.menus.remove(&old);
                }
                self.menus.insert(
                    id,
                    Menu {
                        menu_type: Some(menu_type),
                        ..Menu::default()
                    },
                );
                self.open = Some(id);
            }
            "minecraft:container_close" => {
                let id = decode_exact::<VarInt>(&packet.body)?.0;
                if self.open == Some(id) {
                    self.open = None;
                    self.menus.remove(&id);
                }
            }
            "minecraft:container_set_content" => {
                let content = decode_container_set_content(&packet.body)?;
                let menu = self.menus.entry(content.container_id.0).or_default();
                menu.state_id = content.state_id.0;
                menu.slots = content
                    .items
                    .iter()
                    .map(decode_stack)
                    .collect::<Result<_>>()?;
                self.carried = decode_stack(&content.carried)?;
            }
            "minecraft:container_set_slot" => {
                let set = decode_container_set_slot(&packet.body)?;
                let stack = decode_stack(&set.stack)?;
                match set.container_id.0 {
                    // Id -1 sets the carried stack (legacy form; 26.3 sends set_cursor_item).
                    -1 => self.carried = stack,
                    id => {
                        let menu = self.menus.entry(id).or_default();
                        menu.state_id = set.state_id.0;
                        let slot = usize::try_from(set.slot).context("negative slot")?;
                        if menu.slots.len() <= slot {
                            menu.slots.resize(slot + 1, ItemStack::EMPTY);
                        }
                        menu.slots[slot] = stack;
                    }
                }
            }
            "minecraft:set_cursor_item" => {
                self.carried = decode_stack(&decode_set_cursor_item(&packet.body)?.stack)?;
            }
            "minecraft:set_player_inventory" => {
                let set = decode_set_player_inventory(&packet.body)?;
                let menu_slot = inventory_to_menu_slot(set.slot.0)
                    .with_context(|| format!("inventory slot {}", set.slot.0))?;
                let menu = self.menus.entry(0).or_default();
                if menu.slots.len() <= menu_slot {
                    menu.slots.resize(menu_slot + 1, ItemStack::EMPTY);
                }
                menu.slots[menu_slot] = decode_stack(&set.stack)?;
            }
            "minecraft:set_held_slot" => {
                self.selected = decode_exact::<VarInt>(&packet.body)?.0;
            }
            _ => {}
        }
        Ok(())
    }

    /// The state id of container `id` (0 when nothing was received for it).
    pub fn state_id(&self, id: i32) -> i32 {
        self.menus.get(&id).map_or(0, |m| m.state_id)
    }

    /// Slot `slot` of container `id`, empty when unknown.
    pub fn slot(&self, id: i32, slot: usize) -> ItemStack {
        self.menus
            .get(&id)
            .and_then(|m| m.slots.get(slot))
            .cloned()
            .unwrap_or(ItemStack::EMPTY)
    }
}

/// The inventory-menu (window 0) slot of a player `Inventory` index: hotbar 0..=8 → 36..=44,
/// main 9..=35 → 9..=35, armor 36..=39 (feet..head) → 8..=5, off hand 40 → 45.
pub fn inventory_to_menu_slot(index: i32) -> Option<usize> {
    let slot = match index {
        0..=8 => index + 36,
        9..=35 => index,
        36..=39 => 44 - index,
        40 => 45,
        _ => return None,
    };
    usize::try_from(slot).ok()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use plank_items::components::ComponentValue;
    use plank_protocol::Encode;
    use plank_protocol::ids_26_3::play::clientbound as cb;

    use super::*;

    fn enc<T: Encode>(value: &T) -> Vec<u8> {
        let mut out = Vec::new();
        value.encode(&mut out).unwrap();
        out
    }

    #[test]
    fn measures_scalar_components() {
        // damage (3) is a VarInt: the value, then bytes of whatever follows.
        assert_eq!(component_value_length(3, &[0x10, 0xAA]), Some(1));
        assert_eq!(component_value_length(3, &[0x80, 0x01, 0xAA]), Some(2));
        // Unknown type ids and truncated values have no length.
        assert_eq!(component_value_length(500, &[0]), None);
        assert_eq!(component_value_length(-1, &[0]), None);
        assert_eq!(component_value_length(3, &[0x80]), None);
    }

    #[test]
    fn stacks_with_components_round_trip_through_the_explicit_measure() {
        let mut sword = stack("diamond_sword", 1).unwrap();
        sword.set(ComponentType::DAMAGE, ComponentValue::Int(5));
        let encoded = encode_stack(&sword).unwrap();
        let mut body = enc(&VarInt(0));
        body.extend(enc(&VarInt(3)));
        body.extend(enc(&2_i16));
        body.extend_from_slice(encoded.as_bytes());
        let set = decode_container_set_slot(&body).unwrap();
        assert_eq!(set.slot, 2);
        assert_eq!(set.stack, encoded);
        assert_eq!(decode_stack(&set.stack).unwrap(), sword);
        // A trailing byte is refused.
        body.push(0);
        assert!(decode_container_set_slot(&body).is_err());
    }

    #[test]
    fn hashed_and_delimited_forms() {
        assert_eq!(hashed(&ItemStack::EMPTY).unwrap(), HashedStack::EMPTY);
        let stone = stack("stone", 3).unwrap();
        let HashedStack(Some(item)) = hashed(&stone).unwrap() else {
            panic!("empty");
        };
        assert_eq!((item.item, item.count), (item_id("stone").unwrap(), 3));
        assert!(item.added.is_empty() && item.removed.is_empty());

        let mut sword = stack("diamond_sword", 1).unwrap();
        sword.set(ComponentType::DAMAGE, ComponentValue::Int(5));
        let HashedStack(Some(item)) = hashed(&sword).unwrap() else {
            panic!("empty");
        };
        assert_eq!(item.added.len(), 1);
        assert_eq!(item.added[0].component_type, 3);
        let DelimitedStack::Item(d) = delimited(&sword).unwrap() else {
            panic!("empty");
        };
        assert_eq!(d.added.len(), 1);
        assert_eq!(&d.added[0].value[..], [5]);
        // The delimited form without length prefixes is the optional stack form.
        assert_eq!(
            DelimitedStack::Item(d).to_encoded(),
            encode_stack(&sword).unwrap()
        );
    }

    #[test]
    fn unreadable_stacks_skip_the_packet_but_keep_its_state_id() {
        // container_set_slot window 0, state id 9, slot 36: one stone whose patch adds an
        // unknown component type (200), which nothing can measure.
        let mut body = enc(&VarInt(0));
        body.extend(enc(&VarInt(9)));
        body.extend(enc(&36_i16));
        body.extend(enc(&VarInt(1)));
        body.extend(enc(&VarInt(item_id("stone").unwrap())));
        body.extend([1, 0, 0xC8, 0x01, 0]);
        let trace = JoinTrace {
            packets: vec![Captured {
                state: State::Play,
                id: cb::CONTAINER_SET_SLOT,
                body,
            }],
            ..JoinTrace::default()
        };
        let view = MenuView::from_trace(&trace).unwrap();
        assert_eq!(view.state_id(0), 9);
        assert_eq!(view.skipped.len(), 1);
        assert!(view.slot(0, 36).is_empty());
    }

    #[test]
    fn inventory_slots_map_to_menu_slots() {
        assert_eq!(inventory_to_menu_slot(0), Some(36));
        assert_eq!(inventory_to_menu_slot(8), Some(44));
        assert_eq!(inventory_to_menu_slot(9), Some(9));
        assert_eq!(inventory_to_menu_slot(36), Some(8));
        assert_eq!(inventory_to_menu_slot(39), Some(5));
        assert_eq!(inventory_to_menu_slot(40), Some(45));
        assert_eq!(inventory_to_menu_slot(41), None);
    }

    #[test]
    fn menu_view_follows_contents_slots_and_cursor() {
        let stone = encode_stack(&stack("stone", 2).unwrap()).unwrap();
        let mut content = enc(&VarInt(0));
        content.extend(enc(&VarInt(1)));
        content.extend(enc(&VarInt(46)));
        for i in 0..46 {
            if i == 36 {
                content.extend_from_slice(stone.as_bytes());
            } else {
                content.push(0);
            }
        }
        content.push(0);
        let packets = [
            Captured {
                state: State::Play,
                id: cb::CONTAINER_SET_CONTENT,
                body: content,
            },
            Captured {
                state: State::Play,
                id: cb::SET_CURSOR_ITEM,
                body: stone.as_bytes().to_vec(),
            },
            Captured {
                state: State::Play,
                id: cb::OPEN_SCREEN,
                body: {
                    let mut b = enc(&VarInt(3));
                    b.extend(enc(&VarInt(2)));
                    // A plain string text component (network NBT string tag).
                    b.extend([8, 0, 1, b'x']);
                    b
                },
            },
        ];
        let mut view = MenuView::default();
        for p in &packets {
            view.apply(p).unwrap();
        }
        assert_eq!(view.state_id(0), 1);
        assert_eq!(view.slot(0, 36), stack("stone", 2).unwrap());
        assert_eq!(view.carried, stack("stone", 2).unwrap());
        assert_eq!(view.open, Some(3));
        view.apply(&Captured {
            state: State::Play,
            id: cb::CONTAINER_CLOSE,
            body: vec![3],
        })
        .unwrap();
        assert_eq!(view.open, None);
        assert!(!view.menus.contains_key(&3));
    }
}

/// The source stack at `offset`: its translated canonical bytes and its encoded length.
fn normal_stack(
    bytes: &[u8],
    offset: usize,
    from: plank_data::GameVersion,
    to: plank_data::GameVersion,
) -> Option<(Vec<u8>, usize)> {
    let mut probe = &bytes[offset..];
    let before = probe.len();
    let stack = read_stack_in(from, &mut probe).ok()?;
    let len = before - probe.len();
    let canonical = plank_items::translate::optional_stack(stack.as_bytes(), from, to).ok()?;
    Some((canonical, len))
}

/// The translated bytes of every remaining stack when they all translate (no locked stack).
fn all_normal_stacks(
    bytes: &[u8],
    offset: usize,
    remaining: usize,
    from: plank_data::GameVersion,
    to: plank_data::GameVersion,
) -> Option<Vec<Vec<u8>>> {
    let mut at = offset;
    let mut out = Vec::with_capacity(remaining);
    for index in 0..remaining {
        let (canonical, len) = normal_stack(bytes, at, from, to)?;
        at += len;
        out.push(canonical);
        if index + 1 == remaining && at != bytes.len() {
            return None;
        }
    }
    (at == bytes.len()).then_some(out)
}

fn solve_stacks(
    bytes: &[u8],
    offset: usize,
    remaining: usize,
    from: plank_data::GameVersion,
    to: plank_data::GameVersion,
    failed: &mut std::collections::HashSet<(usize, usize)>,
) -> Option<Vec<Vec<u8>>> {
    if remaining == 0 {
        return (offset == bytes.len()).then(Vec::new);
    }
    if failed.contains(&(offset, remaining)) || offset >= bytes.len() {
        return None;
    }
    if let Some((canonical, len)) = normal_stack(bytes, offset, from, to)
        && let Some(mut rest) = solve_stacks(bytes, offset + len, remaining - 1, from, to, failed)
    {
        rest.insert(0, canonical);
        return Some(rest);
    }
    // A stack with an unmodelled component cannot be translated: keep its bytes raw and
    // find the split whose suffix translates. Trying the all-normal suffix first keeps a
    // wrong split from claiming interior bytes as further raw stacks.
    for len in 1..=bytes.len() - offset {
        if let Some(mut rest) = all_normal_stacks(bytes, offset + len, remaining - 1, from, to) {
            rest.insert(0, bytes[offset..offset + len].to_vec());
            return Some(rest);
        }
    }
    failed.insert((offset, remaining));
    None
}

/// Normalizes a `container_set_content` body from `from` ids to `to` ids when a stack cannot be
/// decoded (a locked stack component, or any component `plank-items` does not model). Every
/// stack that translates is rewritten; an untranslatable stack keeps its raw bytes and the
/// search finds the split that lets all the other stacks decode. Returns `None` if no split
/// works.
pub fn normalize_container_set_content(
    body: &[u8],
    from: plank_data::GameVersion,
    to: plank_data::GameVersion,
) -> Option<Vec<u8>> {
    let mut input = body;
    let _container = VarInt::decode(&mut input).ok()?;
    let _state = VarInt::decode(&mut input).ok()?;
    let count = usize::try_from(VarInt::decode(&mut input).ok()?.0).ok()?;
    let prefix_len = body.len() - input.len();
    let total = count.checked_add(1)?;
    let out_stacks = solve_stacks(
        input,
        0,
        total,
        from,
        to,
        &mut std::collections::HashSet::new(),
    )?;
    let mut out = Vec::with_capacity(body.len());
    out.extend_from_slice(&body[..prefix_len]);
    for stack in out_stacks {
        out.extend_from_slice(&stack);
    }
    Some(out)
}
#[cfg(test)]
mod normalize_tests {
    use super::*;

    /// The 63 stacks of the Paper-saved chest Y: a locked stack at index 0, then decodable
    /// stacks (session 26.3 wire bytes).
    const PAPER_CHEST_Y: &str = "010101000f010102090000000101040800067b613a31627d0201000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000019a08020003090d0121020da301000003010100060a010004626f6c6401080005636f6c6f7200037265640800047465787400035265640001f709010035010d00000001dc0a0100390154000141000108000170000002f10a0100470201020100ff0000000000010101001001030a706c616e6b3a746573744000000000000000000100000000";

    fn unhex(text: &str) -> Vec<u8> {
        (0..text.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&text[i..i + 2], 16).unwrap())
            .collect()
    }

    #[test]
    fn locked_stack_is_kept_raw_while_the_rest_translate() {
        let stacks = unhex(PAPER_CHEST_Y);
        let mut body = vec![2, 1, 63];
        body.extend_from_slice(&stacks);
        let out = normalize_container_set_content(
            &body,
            plank_data::GameVersion::V26_3,
            plank_data::GameVersion::V26_4,
        )
        .expect("the chest normalizes");
        assert_eq!(&out[..3], &body[..3]);
        assert_ne!(out, body, "the decodable stacks are translated");
        assert_eq!(&out[3..27], &body[3..27], "the locked stack stays raw");
        let mut probe = &out[27..];
        for index in 0..63 {
            read_stack(&mut probe).unwrap_or_else(|e| panic!("canonical stack {index}: {e:#}"));
        }
        assert!(probe.is_empty());
    }
}
