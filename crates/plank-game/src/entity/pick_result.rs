//! `Entity.getPickResult`: the item that pick block on an entity gives.

use plank_data::entities::entity_type;
use plank_items::{ItemId, ItemStack};

use super::static_entity::{StaticEntity, StaticKind, item_named_like};
use super::vehicle::VehicleKind;
use super::vehicle::record::MinecartKind;
use super::{Entity, EntityKind};
use crate::blocks::sign::DYE_COLORS;

/// The stack picking `entity` gives: a mob's spawn egg, a vehicle's or decoration's item,
/// a frame's framed item. `None` for an entity that gives nothing.
pub fn pick_result(entity: &Entity) -> Option<ItemStack> {
    match &entity.kind {
        EntityKind::Mob(_) => {
            let info = entity_type(u16::try_from(entity.base.type_id).ok()?)?;
            item(&format!("{}_spawn_egg", info.name))
        }
        EntityKind::Vehicle(vehicle) => match vehicle.kind {
            VehicleKind::Minecart(MinecartKind::CommandBlock) => {
                item("minecraft:command_block_minecart")
            }
            kind => item(&kind.drop_item()),
        },
        EntityKind::Static(stored) => static_result(stored),
        _ => None,
    }
}

fn item(name: &str) -> Option<ItemStack> {
    Some(ItemStack::of(ItemId::from_name(name)?, 1))
}

fn static_result(stored: &StaticEntity) -> Option<ItemStack> {
    match stored.kind()? {
        StaticKind::ItemFrame => frame_result(stored, "minecraft:item_frame"),
        StaticKind::GlowItemFrame => frame_result(stored, "minecraft:glow_item_frame"),
        StaticKind::Painting => item("minecraft:painting"),
        StaticKind::ArmorStand => item("minecraft:armor_stand"),
        StaticKind::EndCrystal => item("minecraft:end_crystal"),
        StaticKind::LeashKnot => item("minecraft:lead"),
        StaticKind::Cushion => {
            let color = stored
                .raw
                .string("color")
                .filter(|color| DYE_COLORS.contains(color))
                .unwrap_or("white");
            item(&format!("minecraft:{color}_cushion"))
        }
    }
}

/// A copy of the framed item, else the frame itself with its custom name.
fn frame_result(stored: &StaticEntity, frame: &str) -> Option<ItemStack> {
    let framed = stored.frame_item();
    if framed.is_empty() {
        item_named_like(frame, &stored.raw)
    } else {
        Some(framed)
    }
}
