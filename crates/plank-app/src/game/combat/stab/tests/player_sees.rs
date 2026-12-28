//! Creatures and carts against a player over whole server ticks, by what the player sees of it
//! in the end: health that is lost, a cart that rolls. In both modes.

use plank_data::GameVersion;
use plank_data::game_data::with_version;
use plank_nbt::{Compound, Tag};
use plank_ports::{ChunkKey, EntityLoadResult, LevelId, StoredEntities};

use super::*;

const VERSIONS: [GameVersion; 2] = [GameVersion::V26_3, GameVersion::V26_4];

impl Arena {
    /// [`Arena::new`] with an iron sword and without natural spawns.
    fn quiet() -> Self {
        let mut arena = Self::new(stack("minecraft:iron_sword", &[]), 30.5);
        arena.console("gamerule minecraft:spawn_mobs false");
        arena
    }

    fn console(&mut self, line: &str) {
        self.state.handle(
            Inbound::Console {
                line: line.to_owned(),
            },
            Instant::now(),
        );
    }

    fn send(&mut self, packet: play::Serverbound) {
        self.state.handle(
            Inbound::Packet {
                connection: ATTACKER,
                packet,
            },
            Instant::now(),
        );
    }

    /// Teleports the Attacker and confirms it, as its client does.
    fn teleport(&mut self, at: Vec3) {
        self.take(ATTACKER);
        self.console(&format!("tp Attacker {} {} {} -90 0", at.x, at.y, at.z));
        let teleport_id = decoded::<play::PlayerPosition>(&self.take(ATTACKER))
            .last()
            .unwrap()
            .teleport_id;
        self.send(play::Serverbound::AcceptTeleportation(
            play::AcceptTeleportation {
                teleport_id,
                x: at.x,
                y: at.y,
                z: at.z,
                yaw: -90.0,
                pitch: 0.0,
            },
        ));
    }

    fn only(&self, type_name: &str) -> &plank_game::entity::Entity {
        let type_id = plank_game::entity::types::type_id(type_name).unwrap();
        let mut found = self
            .state
            .block_changes
            .context
            .entities
            .iter()
            .filter(|entity| entity.base.type_id == type_id);
        let entity = found.next().unwrap();
        assert!(found.next().is_none(), "one {type_name}");
        entity
    }
}

/// A warden nobody has touched gets angry by itself, roars, and then comes and strikes.
#[test]
fn a_warden_strikes_the_player_it_roared_at() {
    for version in VERSIONS {
        with_version(version, || {
            let mut arena = Arena::quiet();
            arena.console("summon minecraft:warden 5.5 -60 0.5");
            let mut roared = false;
            let mut struck = false;
            for _ in 0..1_200 {
                arena.ticks(1);
                let entity = arena.only("minecraft:warden");
                let plank_game::entity::EntityKind::Mob(mob) = &entity.kind else {
                    unreachable!()
                };
                roared |= mob.warden_pose()
                    == plank_game::entity::mob::kinds::warden::WardenPose::Roaring;
                struck = [ATTACKER, VICTIM, OBSERVER]
                    .iter()
                    .any(|player| arena.health(*player) < 20.0);
                if struck {
                    break;
                }
            }
            assert!(roared, "{version:?}: it got angry");
            assert!(struck, "{version:?}: and struck");
        });
    }
}

/// A creature that strikes a player in Thorns armour by hand is hurt by it, and the armour
/// wears.
#[test]
fn thorns_hurt_the_creature_that_strikes_a_player() {
    for version in VERSIONS {
        with_version(version, || {
            let mut arena = Arena::quiet();
            for (slot, item) in [
                ("feet", "boots"),
                ("legs", "leggings"),
                ("chest", "chestplate"),
                ("head", "helmet"),
            ] {
                arena.console(&format!(
                    "item replace entity Attacker armor.{slot} with \
                     minecraft:diamond_{item}[minecraft:enchantments={{\"minecraft:thorns\":3}}]"
                ));
            }
            arena.console("summon minecraft:husk 2.5 -60 0.5");
            let full = arena.only("minecraft:husk").base.id;
            let full = arena.state.mob_health(full).unwrap();
            let mut hits = 0;
            let mut health = arena.health(ATTACKER);
            let mut left = full;
            for _ in 0..400 {
                arena.ticks(1);
                let now = arena.health(ATTACKER);
                if now < health {
                    hits += 1;
                }
                health = now;
                let husk = arena.only("minecraft:husk").base.id;
                left = arena.state.mob_health(husk).unwrap();
                if left < full {
                    break;
                }
            }
            assert!(hits > 0, "{version:?}: the husk struck");
            assert!(left < full, "{version:?}: and was hurt after {hits} hits");
        });
    }
}

/// A player who walks into a minecart on level rails sets it rolling; a spectator does not.
#[test]
fn a_player_on_foot_pushes_a_minecart() {
    for version in VERSIONS {
        for spectator in [false, true] {
            with_version(version, || {
                let mut arena = Arena::quiet();
                arena.console("fill 1 -60 0 15 -60 0 minecraft:rail[shape=east_west]");
                arena.console("summon minecraft:minecart 3.5 -59.9375 0.5");
                if spectator {
                    arena.console("gamemode spectator Attacker");
                }
                arena.ticks(5);
                let start = arena.only("minecraft:minecart").base.pos.x;
                arena.teleport(Vec3::new(0.5, -60.0, 0.5));
                for step in 1..=45 {
                    arena.send(play::Serverbound::MovePlayerPos(play::MovePlayerPos {
                        x: 0.5 + f64::from(step) * 0.1,
                        y: -60.0,
                        z: 0.5,
                        flags: play::move_flags::ON_GROUND,
                    }));
                    arena.send(play::Serverbound::ClientTickEnd(play::ClientTickEnd));
                    arena.ticks(1);
                }
                let walked = arena.state.players[&ATTACKER].pos().x;
                assert!(walked > 4.9, "the player walked to {walked}");
                let rolled = arena.only("minecraft:minecart").base.pos.x - start;
                if spectator {
                    assert_eq!(rolled, 0.0, "{version:?}");
                } else {
                    assert!(rolled > 1.0, "{version:?}: rolled {rolled}");
                }
            });
        }
    }
}

/// A dragon read from disk among other creatures takes the blow a client aims at its head: the
/// client numbers the parts from the dragon's own id.
#[test]
fn a_sword_hurts_a_dragon_that_was_loaded() {
    fn stored(kind: &str, uuid: i32, x: f64) -> Tag {
        let mut tag = Compound::new();
        tag.insert("id", kind);
        tag.insert("UUID", Tag::IntArray(vec![1, 2, 3, uuid]));
        tag.insert(
            "Pos",
            Tag::List(vec![Tag::Double(x), Tag::Double(-55.0), Tag::Double(8.5)]),
        );
        tag.insert("NoGravity", true);
        Tag::Compound(tag)
    }

    for version in VERSIONS {
        with_version(version, || {
            let mut arena = Arena::quiet();
            let entities = [
                stored("minecraft:pig", 1, 100.5),
                stored("minecraft:ender_dragon", 2, 104.5),
                stored("minecraft:pig", 3, 108.5),
                stored("minecraft:pig", 4, 110.5),
            ]
            .into_iter()
            .map(|tag| match tag {
                Tag::Compound(tag) => tag,
                _ => unreachable!(),
            })
            .collect();
            arena.storage.script_entities(
                ChunkKey::new(LevelId::OVERWORLD, ChunkPos::new(6, 0)),
                EntityLoadResult::Loaded(Box::new(StoredEntities {
                    entities,
                    raw: Arc::new(Compound::new()),
                })),
            );
            arena.teleport(Vec3::new(98.5, -55.0, 8.5));
            let dragon_type = plank_game::entity::types::type_id("minecraft:ender_dragon");
            for _ in 0..40 {
                arena.ticks(1);
                let store = &arena.state.block_changes.context.entities;
                if store
                    .iter()
                    .any(|e| Some(e.base.type_id) == dragon_type && e.base.tick_count > 1)
                {
                    break;
                }
            }
            let dragon = arena.only("minecraft:ender_dragon").base.id;
            // Beside the head, wherever the dragon has flown to.
            let store = &arena.state.block_changes.context.entities;
            let head = store.part_ids(dragon)[0];
            let head = store.part(head).unwrap().bounds;
            arena.teleport(Vec3::new(
                head[0] - 1.0,
                head[1] - 1.0,
                f64::midpoint(head[2], head[5]),
            ));
            let before = arena.state.mob_health(dragon).unwrap();
            arena.attack(dragon + 1);
            let lost = before - arena.state.mob_health(dragon).unwrap();
            assert!(lost > 0.0, "{version:?}: the blow took {lost}");
        });
    }
}
