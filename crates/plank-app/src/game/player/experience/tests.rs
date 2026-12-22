//! Player experience in the game loop (D15, D16, S6): the touch of one orb per tick, the
//! take-XP delay, Mending, `set_experience` and the furnace payout.

#![allow(
    clippy::unwrap_used,
    clippy::float_cmp,
    reason = "exact values in tests"
)]

use std::sync::Arc;
use std::time::Instant;

use plank_game::block_entity::LiveState;
use plank_game::entity::EntityKind;
use plank_items::{ComponentType, ComponentValue, ItemId, ItemStack};
use plank_nbt::{Compound, Tag};
use plank_ports::testing::MemoryStorage;
use plank_ports::{JoinRequest, Outbound, SpawnPoint, WorldInfo};
use plank_protocol::Decode;
use plank_protocol::ids::play::clientbound as cb;
use plank_protocol::packets::play::{self, SetExperience, TakeItemEntity};
use plank_protocol::types::VarInt;
use plank_types::{BlockPos, ChunkPos, Difficulty, GameProfile, Vec3};

use super::super::super::tests::{Channel, Recorder, pump, state_with};
use super::super::super::{Inbound, ServerState};

fn info() -> WorldInfo {
    plank_mojang::testing::install_registries().expect("official server jar");
    WorldInfo::transient(
        "world",
        5,
        SpawnPoint {
            pos: BlockPos::new(0, -60, 0),
            yaw: 0.0,
            pitch: 0.0,
            ..Default::default()
        },
        Difficulty::Easy,
        false,
    )
}

/// A server with Alex (connection 1) loaded at the spawn, the chunks around it sent, the
/// join's first ticks run and the recording cleared.
fn ready() -> (ServerState, Arc<MemoryStorage>, Channel, Recorder) {
    let (mut state, storage, channel) = state_with(2, |_| {}, info());
    let recorder = Recorder::default();
    state.handle(
        Inbound::Join(JoinRequest {
            connection: 1,
            profile: GameProfile::offline("Alex"),
            client_info: None,
            latency_ms: 0,
            address: None,
            sink: Box::new(recorder.clone()),
        }),
        Instant::now(),
    );
    pump(&mut state, &storage, &channel);
    state.tick(Instant::now());
    pump(&mut state, &storage, &channel);
    state.tick(Instant::now());
    assert!(state.players[&1].is_chunk_sent(ChunkPos::new(0, 0)));
    state.handle_packet(1, play::Serverbound::PlayerLoaded(play::PlayerLoaded));
    (state, storage, channel, recorder)
}

/// Packets sent since the last clear, as (id, body).
fn packets(recorder: &Recorder) -> Vec<(i32, Vec<u8>)> {
    recorder
        .0
        .lock()
        .unwrap()
        .iter()
        .filter_map(|m| match m {
            Outbound::Packet(bytes) => {
                let mut body: &[u8] = bytes;
                let id = VarInt::decode(&mut body).ok()?.0;
                Some((id, body.to_vec()))
            }
            _ => None,
        })
        .collect()
}

fn decoded<P: Decode>(body: &[u8]) -> P {
    let mut input = body;
    P::decode(&mut input).unwrap()
}

fn clear(recorder: &Recorder) {
    recorder.0.lock().unwrap().clear();
}

/// The experience lines since the last clear: takes (orb id), removals and `set_experience`
/// totals, in order.
fn lines(recorder: &Recorder) -> Vec<String> {
    packets(recorder)
        .into_iter()
        .filter_map(|(id, body)| match id {
            cb::TAKE_ITEM_ENTITY => {
                let take: TakeItemEntity = decoded(&body);
                Some(format!("take {} {}", take.item_id.0, take.amount.0))
            }
            cb::REMOVE_ENTITIES => Some("remove".to_owned()),
            cb::SET_EXPERIENCE => {
                let xp: SetExperience = decoded(&body);
                Some(format!("xp {} {}", xp.level.0, xp.total.0))
            }
            _ => None,
        })
        .collect()
}

/// Summons an orb worth `value` at `pos` (paired at once).
fn summon_orb(state: &mut ServerState, pos: Vec3, value: i32) -> i32 {
    let mut nbt = Compound::new();
    nbt.insert("Value", Tag::Int(value));
    nbt.insert("NoGravity", Tag::Byte(1));
    state
        .summon_entity("minecraft:experience_orb", pos, Some(&nbt))
        .unwrap()
}

fn orb_ids(state: &ServerState) -> Vec<i32> {
    state
        .block_changes
        .context
        .entities
        .iter()
        .filter(|e| matches!(e.kind, EntityKind::ExperienceOrb(_)))
        .map(plank_game::entity::Entity::id)
        .collect()
}

#[test]
fn join_sends_set_experience_once() {
    let (mut state, storage, channel) = state_with(2, |_| {}, info());
    let recorder = Recorder::default();
    state.handle(
        Inbound::Join(JoinRequest {
            connection: 1,
            profile: GameProfile::offline("Alex"),
            client_info: None,
            latency_ms: 0,
            address: None,
            sink: Box::new(recorder.clone()),
        }),
        Instant::now(),
    );
    pump(&mut state, &storage, &channel);
    for _ in 0..3 {
        state.tick(Instant::now());
    }
    // S10: the join's `set_experience 0/0/0`, then nothing while the total stays.
    assert_eq!(lines(&recorder), ["xp 0 0"]);
}

#[test]
fn one_orb_per_tick_random() {
    let (mut state, _storage, _channel, recorder) = ready();
    let feet = state.players[&1].pos();
    let orbs: Vec<i32> = (0..3).map(|_| summon_orb(&mut state, feet, 1)).collect();
    clear(&recorder);
    // The pick is the entity random's `nextInt(3)` over the touched orbs in query order.
    let order = {
        let store = &state.block_changes.context.entities;
        let area = [
            feet.x - 1.3,
            feet.y - 0.5,
            feet.z - 1.3,
            feet.x + 1.3,
            feet.y + 2.3,
            feet.z + 1.3,
        ];
        store.entities_in(&area, |e| matches!(e.kind, EntityKind::ExperienceOrb(_)))
    };
    assert_eq!(order.len(), 3);
    let mut random = state.block_changes.context.entity_random.clone();
    let expected = order[usize::try_from(random.next_int(3)).unwrap()];
    state.touch_experience_orbs(1);
    assert_eq!(
        lines(&recorder),
        [
            format!("take {expected} 1"),
            "remove".to_owned(),
            "xp 0 1".to_owned()
        ]
    );
    assert_eq!(orb_ids(&state).len(), 2);
    assert!(orbs.contains(&expected));
    // One orb per tick at most, every other tick with the delay of 2: three ticks take two.
    clear(&recorder);
    for _ in 0..3 {
        state.touch_experience_orbs(1);
    }
    let takes = lines(&recorder)
        .iter()
        .filter(|l| l.starts_with("take"))
        .count();
    assert_eq!(takes, 1);
    state.touch_experience_orbs(1);
    assert!(orb_ids(&state).is_empty());
    assert_eq!(state.players[&1].living().experience.total, 3);
}

#[test]
fn take_xp_delay_2() {
    let (mut state, _storage, _channel, recorder) = ready();
    let feet = state.players[&1].pos();
    // A merged orb (count 3) gives one point per take and stays until its last one.
    let id = summon_orb(&mut state, feet, 2);
    if let Some(EntityKind::ExperienceOrb(orb)) = state
        .block_changes
        .context
        .entities
        .get_mut(id)
        .map(|e| &mut e.kind)
    {
        orb.count = 3;
    }
    clear(&recorder);
    let mut taken_at = Vec::new();
    for tick in 0..7 {
        let before = state.players[&1].living().experience.total;
        state.touch_experience_orbs(1);
        if state.players[&1].living().experience.total != before {
            taken_at.push(tick);
        }
        assert!(state.players[&1].living().experience.take_xp_delay <= 2);
    }
    // Taken, then refused twice by the delay (2, counted down at the tick's head: 1, 0).
    assert_eq!(taken_at, [0, 2, 4]);
    assert_eq!(state.players[&1].living().experience.total, 6);
    assert_eq!(
        lines(&recorder),
        [
            format!("take {id} 1"),
            "xp 0 2".to_owned(),
            format!("take {id} 1"),
            "xp 0 4".to_owned(),
            format!("take {id} 1"),
            "remove".to_owned(),
            "xp 0 6".to_owned()
        ]
    );
    // A spectator touches nothing.
    let id = summon_orb(&mut state, feet, 1);
    state
        .players
        .get_mut(&1)
        .unwrap()
        .change_game_mode(plank_types::GameMode::Spectator);
    for _ in 0..3 {
        state.touch_experience_orbs(1);
    }
    assert_eq!(orb_ids(&state), [id]);
}

#[test]
fn mending_takes_the_points_first() {
    let (mut state, _storage, _channel, recorder) = ready();
    let mut pickaxe = ItemStack::of(ItemId::from_name("minecraft:diamond_pickaxe").unwrap(), 1);
    let mending = plank_items::registry::Ref::from_name("mending").unwrap();
    pickaxe.set(
        ComponentType::ENCHANTMENTS,
        ComponentValue::Enchantments(Arc::new(plank_items::components::records::Enchantments {
            levels: std::iter::once((mending, 1)).collect(),
        })),
    );
    pickaxe.set(ComponentType::DAMAGE, ComponentValue::Int(100));
    state
        .players
        .get_mut(&1)
        .unwrap()
        .inventory_mut()
        .items
        .set_main_hand(pickaxe);
    let feet = state.players[&1].pos();
    let id = summon_orb(&mut state, feet, 5);
    clear(&recorder);
    state.touch_experience_orbs(1);
    // S6: 2 durability per point, no experience, no `set_experience`.
    let hand = state.players[&1].inventory().items.main_hand_stack();
    assert_eq!(hand.damage(), 90);
    assert_eq!(state.players[&1].living().experience.total, 0);
    assert_eq!(
        lines(&recorder),
        [format!("take {id} 1"), "remove".to_owned()]
    );
}

#[test]
fn furnace_take_pays_and_clears() {
    let (mut state, _storage, _channel, recorder) = ready();
    let furnace = BlockPos::new(2, -60, 0);
    let furnace_state = plank_data::blocks::default_state("minecraft:furnace").unwrap();
    {
        let mut world = state.level_blocks();
        plank_game::world::BlockWorld::set_block(
            &mut world,
            furnace,
            furnace_state,
            plank_game::world::flags::UpdateFlags::ALL,
            512,
        );
        plank_game::block_entity::with_live(&mut world, furnace, |_, live| {
            if let LiveState::Furnace(_, keys) = &mut live.state {
                keys.recipes_used
                    .push(("minecraft:iron_ingot_from_smelting_raw_iron".to_owned(), 10));
            }
        });
    }
    clear(&recorder);
    state.pay_furnace_experience(1, furnace);
    // 10 × 0.7 = 7: one orb at the player's feet, paired at once; the counts are cleared.
    let feet = state.players[&1].pos();
    let ids = orb_ids(&state);
    assert_eq!(ids.len(), 1);
    let orb = state.block_changes.context.entities.get(ids[0]).unwrap();
    assert_eq!(orb.base.pos, feet);
    assert!(matches!(&orb.kind, EntityKind::ExperienceOrb(o) if o.value == 7));
    assert!(
        packets(&recorder)
            .iter()
            .any(|(id, _)| *id == cb::ADD_ENTITY)
    );
    let mut world = state.level_blocks();
    let left =
        plank_game::block_entity::with_live(&mut world, furnace, |_, live| match &live.state {
            LiveState::Furnace(_, keys) => keys.recipes_used.len(),
            _ => usize::MAX,
        });
    drop(world);
    assert_eq!(left, Some(0));
    // Paid once: a second payout finds nothing.
    state.pay_furnace_experience(1, furnace);
    assert_eq!(orb_ids(&state).len(), 1);
    // The player takes it at the next touch.
    clear(&recorder);
    state.touch_experience_orbs(1);
    assert_eq!(state.players[&1].living().experience.total, 7);
}
