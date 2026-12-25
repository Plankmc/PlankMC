//! What a player who comes into range later is paired with: a mob's effect values and a
//! vehicle's synced values, and that the players who had the entity get each change once,
//! also a change back to the default.

use std::sync::Arc;
use std::time::Instant;

use plank_data::GameVersion;
use plank_game::entity::EntityKind;
use plank_game::entity::mob;
use plank_game::entity::vehicle::boat::set_paddle_state;
use plank_game::living::damage::DamageSource;
use plank_game::living::effects::{MobEffectInstance, add_effect, effect_id};
use plank_nbt::{Compound, Tag};
use plank_ports::testing::MemoryStorage;
use plank_protocol::ids::play::clientbound as cb;
use plank_protocol::packets::play::{self, EntityDataValue, ParticleOptions, SetEntityData};
use plank_types::{GameProfile, Vec3};

use super::super::tests::{Channel, Recorder, pump};
use super::super::{Inbound, JoinRequest, ServerState};
use super::tests::{decode, packets, ready};

/// The shared flags' invisible and glowing bits.
const INVISIBLE: u8 = 1 << 5;
const GLOWING: u8 = 1 << 6;

/// A server with `Alex` near the mob and `Bob` sent away, out of its tracking range.
struct Scene {
    state: ServerState,
    storage: Arc<MemoryStorage>,
    channel: Channel,
    alex: Recorder,
    bob: Recorder,
    home: Vec3,
    /// Where the entity under test goes, in a force-loaded chunk.
    at: Vec3,
}

impl Scene {
    fn new() -> Self {
        let (mut state, storage, channel, alex) = ready(|_| {});
        let bob = Recorder::default();
        state.handle(
            Inbound::Join(JoinRequest {
                connection: 2,
                profile: GameProfile::offline("Bob"),
                client_info: None,
                latency_ms: 0,
                address: None,
                sink: Box::new(bob.clone()),
            }),
            Instant::now(),
        );
        let home = state.players[&1].pos();
        let at = Vec3::new(home.x + 2.0, home.y, home.z);
        let mut scene = Self {
            state,
            storage,
            channel,
            alex,
            bob,
            home,
            at,
        };
        scene.ticks(3);
        scene
            .state
            .handle_packet(2, play::Serverbound::PlayerLoaded(play::PlayerLoaded));
        #[allow(clippy::cast_possible_truncation)]
        let (x, z) = (at.x.floor() as i64, at.z.floor() as i64);
        scene
            .state
            .console_command(&format!("forceload add {x} {z}"));
        scene.send_away("Bob");
        scene
    }

    fn ticks(&mut self, count: u32) {
        for _ in 0..count {
            pump(&mut self.state, &self.storage, &self.channel);
            self.state.tick(Instant::now());
        }
    }

    fn send_away(&mut self, name: &str) {
        let Vec3 { x, y, z } = self.home;
        self.state
            .console_command(&format!("tp {name} {} {y} {z}", x + 140.0));
        self.ticks(5);
    }

    fn bring_back(&mut self, name: &str) {
        let Vec3 { x, y, z } = self.home;
        self.state
            .console_command(&format!("tp {name} {x} {y} {z}"));
        self.ticks(5);
    }

    fn clear(&self) {
        self.alex.0.lock().unwrap().clear();
        self.bob.0.lock().unwrap().clear();
    }

    fn summon(&mut self, name: &str, nbt: &Compound) -> i32 {
        let id = self.state.summon_entity(name, self.at, Some(nbt)).unwrap();
        self.ticks(5);
        id
    }

    fn give(&mut self, id: i32, effect: &str, ambient: bool) {
        self.give_for(id, effect, 6000, ambient);
    }

    fn give_for(&mut self, id: i32, effect: &str, duration: i32, ambient: bool) {
        let mut world = self.state.level_blocks();
        mob::living::with_living(&mut world, id, |living, ctx| {
            let mut instance = MobEffectInstance::new(effect_id(effect), duration, 0);
            instance.ambient = ambient;
            add_effect(living, ctx, instance);
        });
    }
}

fn pig() -> Compound {
    Compound::new().with("NoAI", true)
}

/// The `set_entity_data` packets `recorder` got for the entity `id`, each as its items.
fn data_packets(recorder: &Recorder, id: i32) -> Vec<Vec<(u8, EntityDataValue)>> {
    packets(recorder)
        .iter()
        .filter(|(kind, _)| *kind == cb::SET_ENTITY_DATA)
        .map(|(_, body)| decode::<SetEntityData>(body))
        .filter(|data| data.entity_id.0 == id)
        .map(|data| data.items.into_iter().map(|i| (i.index, i.value)).collect())
        .collect()
}

/// Every value `recorder` got for index `index` of the entity `id`, in order.
fn values(recorder: &Recorder, id: i32, index: u8) -> Vec<EntityDataValue> {
    data_packets(recorder, id)
        .into_iter()
        .flatten()
        .filter(|(i, _)| *i == index)
        .map(|(_, value)| value)
        .collect()
}

/// The last value `recorder` holds for the shared flags; the default when never sent.
fn flags(recorder: &Recorder, id: i32) -> u8 {
    match values(recorder, id, 0).last() {
        Some(EntityDataValue::Byte(flags)) => *flags,
        None => 0,
        other => panic!("{other:?}"),
    }
}

fn particle_count(recorder: &Recorder, id: i32) -> usize {
    match values(recorder, id, 10).last() {
        Some(EntityDataValue::Particles(list)) => list.len(),
        None => 0,
        other => panic!("{other:?}"),
    }
}

fn in_both_versions(test: impl Fn()) {
    for version in [GameVersion::V26_3, GameVersion::V26_4] {
        plank_data::game_data::with_version(version, &test);
    }
}

/// Invisibility, glowing and their particles given while no player is in range: the first
/// one to come is paired with them.
#[test]
fn effects_given_with_nobody_in_range_are_in_the_pairing() {
    in_both_versions(|| {
        let mut scene = Scene::new();
        let id = scene.summon("minecraft:pig", &pig());
        scene.send_away("Alex");
        scene.give(id, "minecraft:invisibility", false);
        scene.give(id, "minecraft:glowing", false);
        scene.ticks(3);
        scene.clear();
        scene.bring_back("Bob");
        assert_eq!(flags(&scene.bob, id), INVISIBLE | GLOWING);
        assert_eq!(particle_count(&scene.bob, id), 2);
        assert!(
            values(&scene.bob, id, 11).is_empty(),
            "not ambient: default"
        );
    });
}

/// A player who has the mob gets the change once and nothing when a second one comes; the
/// second one is paired with every value, the ambience too.
#[test]
fn a_second_viewer_is_paired_with_the_effects_the_first_got_once() {
    in_both_versions(|| {
        let mut scene = Scene::new();
        let id = scene.summon("minecraft:pig", &pig());
        scene.clear();
        scene.give(id, "minecraft:invisibility", true);
        scene.ticks(3);
        assert_eq!(
            values(&scene.alex, id, 0),
            [EntityDataValue::Byte(INVISIBLE)]
        );
        assert_eq!(values(&scene.alex, id, 10).len(), 1);
        assert_eq!(
            values(&scene.alex, id, 11),
            [EntityDataValue::Boolean(true)]
        );
        scene.clear();
        scene.bring_back("Bob");
        assert_eq!(flags(&scene.bob, id), INVISIBLE);
        assert_eq!(particle_count(&scene.bob, id), 1);
        assert_eq!(values(&scene.bob, id, 11), [EntityDataValue::Boolean(true)]);
        assert!(
            data_packets(&scene.alex, id).is_empty(),
            "nothing for Alex: {:?}",
            data_packets(&scene.alex, id)
        );
    });
}

/// Cleared effects are not in a later pairing. The ambience flag stays as it was
/// (`removeEffectParticles` empties the list only).
#[test]
fn cleared_effects_are_not_in_a_later_pairing() {
    in_both_versions(|| {
        let mut scene = Scene::new();
        let id = scene.summon("minecraft:pig", &pig());
        scene.give(id, "minecraft:invisibility", true);
        scene.give(id, "minecraft:glowing", true);
        scene.ticks(3);
        scene.clear();
        scene
            .state
            .console_command("effect clear @e[type=minecraft:pig]");
        scene.ticks(3);
        assert_eq!(values(&scene.alex, id, 0), [EntityDataValue::Byte(0)]);
        assert_eq!(
            values(&scene.alex, id, 10),
            [EntityDataValue::Particles(Vec::new())]
        );
        scene.clear();
        scene.bring_back("Bob");
        assert_eq!(flags(&scene.bob, id), 0);
        assert!(values(&scene.bob, id, 10).is_empty());
        assert_eq!(values(&scene.bob, id, 11), [EntityDataValue::Boolean(true)]);
    });
}

/// A mob loaded with a saved effect (a new tracker): the player in range gets the values, and
/// a later one is paired with them.
#[test]
fn a_loaded_mobs_effects_reach_both_viewers() {
    in_both_versions(|| {
        let mut scene = Scene::new();
        scene.clear();
        let effect = Compound::new()
            .with("id", "minecraft:invisibility")
            .with("duration", 6000);
        let id = scene.summon(
            "minecraft:pig",
            &pig().with("active_effects", Tag::List(vec![Tag::Compound(effect)])),
        );
        assert_eq!(flags(&scene.alex, id), INVISIBLE);
        assert_eq!(particle_count(&scene.alex, id), 1);
        scene.clear();
        scene.bring_back("Bob");
        assert_eq!(flags(&scene.bob, id), INVISIBLE);
        assert_eq!(particle_count(&scene.bob, id), 1);
    });
}

/// The entity's own glowing tag outlives the effects' flag update (`isCurrentlyGlowing`).
#[test]
fn a_glowing_tag_stays_glowing() {
    in_both_versions(|| {
        let mut scene = Scene::new();
        scene.clear();
        let id = scene.summon("minecraft:pig", &pig().with("Glowing", true));
        assert_eq!(flags(&scene.alex, id), GLOWING);
        scene.give(id, "minecraft:speed", false);
        scene.ticks(3);
        assert_eq!(flags(&scene.alex, id), GLOWING);
        scene.clear();
        scene.bring_back("Bob");
        assert_eq!(flags(&scene.bob, id), GLOWING);
    });
}

/// A lit furnace cart: the player in range is told once, also when the cart is pushed
/// afterwards, and a later one is paired with the flag.
#[test]
fn a_later_viewer_sees_a_lit_furnace_cart() {
    in_both_versions(|| {
        let mut scene = Scene::new();
        scene.clear();
        let id = scene.summon(
            "minecraft:furnace_minecart",
            &Compound::new().with("Fuel", Tag::Short(3000)),
        );
        let slot = plank_game::entity::data::index(
            i32::from(plank_data::entities::entity_type_id("minecraft:furnace_minecart").unwrap()),
            "DATA_ID_FUEL",
        )
        .unwrap();
        assert_eq!(
            values(&scene.alex, id, slot),
            [EntityDataValue::Boolean(true)]
        );
        scene.clear();
        for _ in 0..3 {
            let store = &mut scene.state.block_changes.context.entities;
            store.get_mut(id).unwrap().base.needs_sync = true;
            scene.ticks(1);
        }
        scene.bring_back("Bob");
        assert!(values(&scene.alex, id, slot).is_empty(), "once is enough");
        assert_eq!(
            values(&scene.bob, id, slot).first(),
            Some(&EntityDataValue::Boolean(true))
        );
    });
}

/// An effect that ran out is not in a later pairing.
#[test]
fn an_expired_effect_is_not_in_a_later_pairing() {
    in_both_versions(|| {
        let mut scene = Scene::new();
        let id = scene.summon("minecraft:pig", &pig());
        scene.clear();
        scene.give_for(id, "minecraft:invisibility", 3, false);
        scene.ticks(8);
        assert_eq!(flags(&scene.alex, id), 0);
        assert_eq!(particle_count(&scene.alex, id), 0);
        assert!(!values(&scene.alex, id, 10).is_empty(), "it was there");
        scene.clear();
        scene.bring_back("Bob");
        assert_eq!(flags(&scene.bob, id), 0);
        assert!(values(&scene.bob, id, 10).is_empty());
    });
}

/// An effect whose particle carries no colour goes through the record's stored bytes.
#[test]
fn a_simple_particle_is_in_a_later_pairing() {
    in_both_versions(|| {
        let mut scene = Scene::new();
        let id = scene.summon("minecraft:pig", &pig());
        scene.clear();
        scene.give(id, "minecraft:oozing", false);
        scene.ticks(3);
        let sent = values(&scene.alex, id, 10);
        assert!(
            matches!(
                sent.as_slice(),
                [EntityDataValue::Particles(list)]
                    if matches!(list.as_slice(), [ParticleOptions::Simple(_)])
            ),
            "{sent:?}"
        );
        scene.clear();
        scene.bring_back("Bob");
        assert_eq!(values(&scene.bob, id, 10), sent);
    });
}

/// `/data merge` that replaces the effects is compared with the values the mob holds: an
/// ambience and a particle list that no longer apply are not left behind.
#[test]
fn merged_effects_replace_the_values_the_mob_held() {
    in_both_versions(|| {
        let mut scene = Scene::new();
        let id = scene.summon("minecraft:pig", &pig());
        scene.give(id, "minecraft:invisibility", true);
        scene.ticks(3);
        scene.clear();
        scene.state.console_command(
            "data merge entity @e[type=minecraft:pig,limit=1] \
             {active_effects:[{id:\"minecraft:oozing\",duration:600}]}",
        );
        scene.ticks(3);
        assert_eq!(
            values(&scene.alex, id, 11),
            [EntityDataValue::Boolean(false)]
        );
        assert_eq!(particle_count(&scene.alex, id), 1);
        scene.clear();
        scene.bring_back("Bob");
        assert!(values(&scene.bob, id, 11).is_empty(), "the default");
        assert_eq!(particle_count(&scene.bob, id), 1);
        assert_eq!(flags(&scene.bob, id), 0);
    });
}

/// The index of the synced value `name` of the type `kind`.
fn index_of(kind: &str, name: &str) -> u8 {
    let type_id = i32::from(plank_data::entities::entity_type_id(kind).unwrap());
    plank_game::entity::data::index(type_id, name).unwrap()
}

/// A boat's paddles going on and off, and from both to one: each change reaches the viewer,
/// also the change to the default; a pass without a change sends nothing; a later viewer is
/// paired with the present state.
#[test]
fn every_paddle_change_reaches_the_viewers() {
    in_both_versions(|| {
        let mut scene = Scene::new();
        let id = scene.summon("minecraft:oak_boat", &Compound::new());
        // A frozen boat keeps its paddles: an unridden one clears them in its tick.
        scene.state.tick_rate.freeze_command(true);
        scene.ticks(2);
        let left = index_of("minecraft:oak_boat", "DATA_ID_PADDLE_LEFT");
        let right = index_of("minecraft:oak_boat", "DATA_ID_PADDLE_RIGHT");
        let (on, off) = (
            EntityDataValue::Boolean(true),
            EntityDataValue::Boolean(false),
        );
        for (paddles, expected) in [
            ((true, true), vec![(left, on.clone()), (right, on.clone())]),
            (
                (false, false),
                vec![(left, off.clone()), (right, off.clone())],
            ),
            ((true, false), vec![(left, on.clone())]),
        ] {
            scene.clear();
            let mut world = scene.state.level_blocks();
            assert!(set_paddle_state(&mut world, id, paddles.0, paddles.1));
            drop(world);
            scene.ticks(1);
            assert_eq!(data_packets(&scene.alex, id), [expected], "{paddles:?}");
        }
        scene.clear();
        let store = &mut scene.state.block_changes.context.entities;
        store.get_mut(id).unwrap().base.needs_sync = true;
        scene.ticks(3);
        assert!(data_packets(&scene.alex, id).is_empty(), "nothing changed");
        scene.bring_back("Bob");
        assert_eq!(values(&scene.bob, id, left).first(), Some(&on));
        assert!(values(&scene.bob, id, right).is_empty(), "the default");
    });
}

/// Sets, or with `None` removes, the stored key `key` of the vehicle `id`.
fn set_stored(scene: &mut Scene, id: i32, key: &str, value: Option<Tag>) {
    let store = &mut scene.state.block_changes.context.entities;
    let EntityKind::Vehicle(vehicle) = &mut store.get_mut(id).unwrap().kind else {
        panic!("not a vehicle");
    };
    match value {
        Some(value) => {
            vehicle.raw.insert(key, value);
        }
        None => {
            vehicle.raw.remove(key);
        }
    }
}

/// Values a stored vehicle holds only while they are set go back to their default when the
/// key goes, also one removed before the first update after the pairing.
#[test]
fn a_removed_vehicle_value_is_sent_as_its_default() {
    in_both_versions(|| {
        let mut scene = Scene::new();
        let cart = scene.summon("minecraft:minecart", &Compound::new());
        let offset = index_of("minecraft:minecart", "DATA_ID_DISPLAY_OFFSET");
        scene.clear();
        set_stored(&mut scene, cart, "DisplayOffset", Some(Tag::Int(20)));
        scene.ticks(1);
        set_stored(&mut scene, cart, "DisplayOffset", None);
        scene.ticks(1);
        assert_eq!(
            values(&scene.alex, cart, offset),
            [EntityDataValue::Int(20), EntityDataValue::Int(6)]
        );

        scene.clear();
        let boat = scene
            .state
            .summon_entity(
                "minecraft:oak_boat",
                scene.at,
                Some(&Compound::new().with("CustomName", "Argo")),
            )
            .unwrap();
        set_stored(&mut scene, boat, "CustomName", None);
        scene.ticks(3);
        let name = index_of("minecraft:oak_boat", "DATA_CUSTOM_NAME");
        assert_eq!(
            values(&scene.alex, boat, name).last(),
            Some(&EntityDataValue::OptionalComponent(None))
        );
    });
}

/// `effect clear` and a `/data merge` between two tracker passes: the merge's load keeps the
/// change the clear left to sync.
#[test]
fn a_merge_right_after_a_clear_still_syncs_the_clear() {
    in_both_versions(|| {
        let mut scene = Scene::new();
        let id = scene.summon("minecraft:pig", &pig());
        scene.give(id, "minecraft:invisibility", false);
        scene.ticks(3);
        scene.clear();
        scene
            .state
            .console_command("effect clear @e[type=minecraft:pig]");
        scene
            .state
            .console_command("data merge entity @e[type=minecraft:pig,limit=1] {Tags:[\"x\"]}");
        scene.ticks(3);
        assert_eq!(flags(&scene.alex, id), 0);
        assert_eq!(
            values(&scene.alex, id, 10),
            [EntityDataValue::Particles(Vec::new())]
        );
        scene.clear();
        scene.bring_back("Bob");
        assert_eq!(flags(&scene.bob, id), 0);
        assert!(values(&scene.bob, id, 10).is_empty());
    });
}

/// `/data merge` on a hit, paddled boat sends what the merge changes: the values no stored
/// key holds stay as they are.
#[test]
fn a_merge_keeps_a_vehicles_hit_and_paddle_values() {
    in_both_versions(|| {
        let mut scene = Scene::new();
        let id = scene.summon("minecraft:oak_boat", &Compound::new());
        scene.state.tick_rate.freeze_command(true);
        let mut world = scene.state.level_blocks();
        assert!(set_paddle_state(&mut world, id, true, false));
        plank_game::entity::vehicle::tick::hurt(
            &mut world,
            id,
            &DamageSource::of("minecraft:player_attack"),
            1.0,
            false,
        );
        drop(world);
        scene.ticks(3);
        scene.clear();
        scene
            .state
            .console_command("data merge entity @e[type=minecraft:oak_boat,limit=1] {Glowing:1b}");
        scene.ticks(3);
        assert_eq!(
            data_packets(&scene.alex, id),
            [vec![(0, EntityDataValue::Byte(GLOWING))]]
        );
    });
}
