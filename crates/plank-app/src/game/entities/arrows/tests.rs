//! The players' touch of arrows (M10b design B17): `take_item_entity` then `remove_entities`
//! to the arrow's viewers, the stack in the inventory; a shaking arrow and a `DISALLOWED` one
//! stay.

#![allow(clippy::unwrap_used, reason = "test data")]

use plank_data::entities::{entity_type_id, entity_type_named};
use plank_game::entity::projectile::{Pickup, Projectile};
use plank_game::entity::{Entity, EntityBase, EntityKind};
use plank_items::{ItemId, ItemStack};
use plank_protocol::ids::play::clientbound as cb;
use plank_protocol::packets::play;
use plank_protocol::types::VarInt;
use plank_types::Vec3;

use super::super::super::ServerState;
use super::super::tests::{decode, packets, ready};

fn arrows(count: i32) -> ItemStack {
    ItemStack::of(ItemId::from_name("minecraft:arrow").unwrap(), count)
}

/// An arrow record in ground at the player's feet with `pickup` and `shake`.
fn grounded_arrow(state: &mut ServerState, pickup: Pickup, shake: i32) -> i32 {
    let name = "minecraft:arrow";
    let info = entity_type_named(name).unwrap();
    let at = state.players[&1].pos();
    let mut projectile = Projectile::for_type(name).unwrap();
    let arrow = projectile.kind.arrow_mut().unwrap();
    arrow.in_ground = true;
    arrow.pickup = pickup;
    arrow.shake = shake;
    let mut entity = Entity {
        base: EntityBase::new(
            0,
            0,
            i32::from(entity_type_id(name).unwrap()),
            Vec3::new(at.x + 0.5, at.y, at.z),
            info.width,
            info.height,
        ),
        kind: EntityKind::Projectile(Box::new(projectile)),
    };
    entity.base.no_gravity = true;
    state.add_store_entity(entity)
}

fn in_store(state: &ServerState, id: i32) -> bool {
    state.block_changes.context.entities.get(id).is_some()
}

#[test]
fn autosave_keeps_an_arrow_in_its_current_chunk_after_a_direct_move() {
    use plank_game::entity::nbt::{self, Decoded};

    let (mut state, _, _, _) = ready(|_| {});
    let id = grounded_arrow(&mut state, Pickup::Allowed, 0);
    let store = &mut state.block_changes.context.entities;
    let arrow = store.get_mut(id).unwrap();
    let before = arrow.base.block_pos().chunk();
    // Projectile movement can write the position without notifying the spatial index.
    arrow.base.pos.x += 16.0;
    let after = arrow.base.block_pos().chunk();
    let position = arrow.base.pos;
    assert_ne!(before, after);

    let items = &mut state.world.chunks.items;
    items.refresh_records(store);
    let mut ids = crate::game::entities::AutosaveEntityIds::default();
    let saved = items.encode_autosave_chunk(after, Some(store), &mut ids);
    let mut arrows = saved
        .iter()
        .filter(|c| c.string("id") == Some("minecraft:arrow"));
    let Decoded::Record(reloaded) = nbt::decode(arrows.next().expect("the moved arrow is saved"))
    else {
        panic!("the saved arrow must be reloadable");
    };
    assert_eq!(reloaded.base.pos, position);
    assert!(arrows.next().is_none(), "the arrow must not be duplicated");
    assert!(
        items
            .encode_autosave_chunk(before, Some(store), &mut ids)
            .iter()
            .all(|c| c.string("id") != Some("minecraft:arrow"))
    );
}

/// B17: an `ALLOWED` arrow in ground with no shake is taken: `take_item_entity` (count 1) then
/// `remove_entities` to its viewers, one arrow in the inventory, the record gone.
#[test]
fn take_item_then_remove() {
    let (mut state, _storage, _channel, recorder) = ready(|_| {});
    let id = grounded_arrow(&mut state, Pickup::Allowed, 0);
    recorder.0.lock().unwrap().clear();
    state.touch_projectiles(1);
    assert!(!in_store(&state, id));
    let sent = packets(&recorder);
    let order: Vec<i32> = sent
        .iter()
        .map(|(k, _)| *k)
        .filter(|k| [cb::TAKE_ITEM_ENTITY, cb::REMOVE_ENTITIES].contains(k))
        .collect();
    assert_eq!(order, [cb::TAKE_ITEM_ENTITY, cb::REMOVE_ENTITIES]);
    let take = sent
        .iter()
        .find(|(k, _)| *k == cb::TAKE_ITEM_ENTITY)
        .unwrap();
    let take: play::TakeItemEntity = decode(&take.1);
    assert_eq!((take.item_id, take.amount), (VarInt(id), VarInt(1)));
    let items = &state.players[&1].inventory().items;
    assert_eq!(items.stack(0), Some(arrows(1)));
}

/// B17: a shaking arrow and a `DISALLOWED` one are not picked up.
#[test]
fn shaking_or_disallowed_arrows_stay() {
    let (mut state, _storage, _channel, recorder) = ready(|_| {});
    let shaking = grounded_arrow(&mut state, Pickup::Allowed, 3);
    let disallowed = grounded_arrow(&mut state, Pickup::Disallowed, 0);
    recorder.0.lock().unwrap().clear();
    state.touch_projectiles(1);
    assert!(in_store(&state, shaking) && in_store(&state, disallowed));
    assert!(
        !packets(&recorder)
            .iter()
            .any(|(k, _)| *k == cb::TAKE_ITEM_ENTITY)
    );
    assert_eq!(
        state.players[&1].inventory().items.stack(0),
        Some(ItemStack::EMPTY)
    );
}
