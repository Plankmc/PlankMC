//! BE's hive tests: the occupant codec and the `hive.digest` oracle replay.

#![allow(clippy::unwrap_used, reason = "test data")]

use std::fmt::Write as _;

use plank_nbt::{Compound, Tag};
use plank_types::{BlockPos, Vec3};
use sha2::{Digest, Sha256};

use super::*;
use crate::block_entity::{LiveState, ensure, with_live};
use crate::entity::{EntityKind, RemovalReason};
use crate::loot::random::LegacyRandom;
use crate::world::BlockWorld;
use crate::world::flags::UpdateFlags;
use crate::world::memory::MemoryWorld;

/// The oracle's fixture origin.
const ORIGIN: BlockPos = BlockPos::new(64, 64, 64);
/// The level random seed of every case (`seed ^ 0xC0FFEE`).
const LSEED: i64 = 12_648_430;
/// The oracle's block flags (`MobSupport.FLAGS`): clients, known shape, no drops, no block
/// entity side effects, no `onPlace`.
const ORACLE_FLAGS: UpdateFlags = UpdateFlags(818);
/// The hive's z in the fixture.
const HIVE_Z: i32 = 8;

/// One scripted event of a case.
#[derive(Clone, Copy, Debug)]
enum Event {
    /// `time set`.
    Time(i64),
    /// `setWeatherParameters` raining or clear.
    Weather(bool),
    /// A stone block in front, or air.
    Block(bool),
    /// A fire in front, or air.
    Fire(bool),
    /// `hive.setChanged()`.
    SetChanged,
    /// `hive.storeBee(new Occupant(entity data, ticks, min))`.
    Store { ticks: i32, min: i32, nectar: bool },
    /// A real bee created above the hive, given a saved flower position or not, then
    /// `addOccupant`.
    AddBee(bool),
}

/// One case: its label, the fixture x and the case index.
struct Case {
    label: &'static str,
    x: i32,
    index: i32,
}

/// The four cases of `hive.fx`, in order.
const CASES: [Case; 4] = [
    Case {
        label: "day_mixed",
        x: 2,
        index: 0,
    },
    Case {
        label: "night_day",
        x: 6,
        index: 1,
    },
    Case {
        label: "rain_clear",
        x: 10,
        index: 2,
    },
    Case {
        label: "emergency_fire",
        x: 14,
        index: 3,
    },
];

/// The scripted events at tick `t` of the case `label` (`HiveGolden.events`).
#[allow(
    clippy::match_same_arms,
    clippy::too_many_lines,
    reason = "the oracle's scripted case table"
)]
fn script(label: &str, t: i32) -> Vec<Event> {
    let mut events = Vec::new();
    match label {
        "day_mixed" => match t {
            0 => {
                events.push(Event::Time(1000));
                events.push(Event::Store {
                    ticks: 0,
                    min: 600,
                    nectar: false,
                });
                events.push(Event::Store {
                    ticks: 0,
                    min: 1000,
                    nectar: true,
                });
                events.push(Event::Store {
                    ticks: 0,
                    min: 2400,
                    nectar: true,
                });
            }
            700 => events.push(Event::AddBee(true)),
            710 => events.push(Event::AddBee(false)),
            1100 => events.push(Event::AddBee(false)),
            1110 => events.push(Event::AddBee(true)),
            _ => {}
        },
        "night_day" => match t {
            0 => {
                events.push(Event::Time(18000));
                events.push(Event::Store {
                    ticks: 0,
                    min: 0,
                    nectar: false,
                });
            }
            100 => events.push(Event::Time(1000)),
            200 => {
                events.push(Event::Time(18000));
                events.push(Event::Store {
                    ticks: 0,
                    min: 0,
                    nectar: false,
                });
            }
            300 => events.push(Event::Time(1000)),
            400 => {
                events.push(Event::Block(true));
                events.push(Event::Store {
                    ticks: 0,
                    min: 0,
                    nectar: false,
                });
            }
            500 => events.push(Event::Block(false)),
            600 => events.push(Event::Store {
                ticks: 0,
                min: 0,
                nectar: true,
            }),
            700 => events.push(Event::AddBee(true)),
            _ => {}
        },
        "rain_clear" => match t {
            0 => events.push(Event::Time(1000)),
            10 => events.push(Event::Weather(true)),
            30 => events.push(Event::Store {
                ticks: 0,
                min: 0,
                nectar: false,
            }),
            300 => events.push(Event::Weather(false)),
            400 => events.push(Event::Store {
                ticks: 0,
                min: 0,
                nectar: true,
            }),
            500 => events.push(Event::Weather(true)),
            520 => events.push(Event::Store {
                ticks: 0,
                min: 0,
                nectar: false,
            }),
            700 => events.push(Event::Weather(false)),
            _ => {}
        },
        "emergency_fire" => match t {
            0 => {
                events.push(Event::Time(18000));
                events.push(Event::Store {
                    ticks: 0,
                    min: 0,
                    nectar: false,
                });
                events.push(Event::Store {
                    ticks: 0,
                    min: 0,
                    nectar: true,
                });
            }
            50 => {
                events.push(Event::Fire(true));
                events.push(Event::SetChanged);
            }
            60 => events.push(Event::Fire(false)),
            100 => events.push(Event::Store {
                ticks: 0,
                min: 0,
                nectar: false,
            }),
            150 => {
                events.push(Event::Fire(true));
                events.push(Event::SetChanged);
            }
            160 => events.push(Event::Fire(false)),
            200 => {
                events.push(Event::Time(1000));
                events.push(Event::Store {
                    ticks: 0,
                    min: 0,
                    nectar: false,
                });
            }
            300 => events.push(Event::AddBee(true)),
            _ => {}
        },
        _ => panic!("unknown case {label}"),
    }
    events
}

/// The first eight bytes of the SHA-256 of `text`, hex.
fn hash(text: &str) -> String {
    let digest = Sha256::digest(text.as_bytes());
    digest[..8].iter().fold(String::new(), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    })
}

/// `Long.toHexString(Double.doubleToRawLongBits(v))`.
fn hex_double(v: f64) -> String {
    format!("{:x}", v.to_bits())
}

/// `MobSupport.stateName`: the block name, then the sorted property values in brackets.
fn state_name(state: u16) -> String {
    let Some(block) = plank_data::blocks::block_of_state(state) else {
        return "minecraft:air".to_owned();
    };
    let mut values: Vec<String> = block
        .property_values(state)
        .unwrap_or_default()
        .into_iter()
        .map(|(name, value)| format!("{name}={value}"))
        .collect();
    values.sort();
    if values.is_empty() {
        block.name.to_owned()
    } else {
        format!("{}[{}]", block.name, values.join(","))
    }
}

/// The hive's live entry, decoded if needed.
fn hive(world: &mut MemoryWorld, pos: BlockPos) -> BeehiveLive {
    ensure(world, pos);
    match world
        .context_ref()
        .block_entities
        .get(pos)
        .map(|live| &live.state)
    {
        Some(LiveState::Beehive(hive)) => hive.clone(),
        other => panic!("not a beehive: {other:?}"),
    }
}

/// `CampfireBlock.isSmokeyPos`: a lit campfire within five blocks below sedates, but the
/// first block whose collision shape meets the central smoke column stops the scan, and only
/// the block directly below it is then checked (stone can hide a campfire).
#[test]
fn m11d_be_smoke_is_blocked_by_a_collision_shape() {
    use crate::redstone::interact::testing::{p, s, sw};

    let mut world = MemoryWorld::new();
    let hive = p(0, 70, 0);
    let lit = sw("campfire", &[("lit", "true")]);
    // A lit campfire five blocks down is smoke; a stone above it is not in the way.
    world.put(p(0, 65, 0), lit);
    assert!(is_sedated(world.as_dyn(), hive));
    // Stone directly below the hive hides it: the official check stops there.
    world.put(p(0, 69, 0), s("stone"));
    assert!(
        !is_sedated(world.as_dyn(), hive),
        "stone hides the campfire"
    );
    // A campfire directly below the obstruction still counts.
    world.put(p(0, 68, 0), lit);
    assert!(is_sedated(world.as_dyn(), hive));
    // One block further down does not: the check reads only that block below.
    world.put(p(0, 68, 0), s("stone"));
    world.put(p(0, 67, 0), lit);
    assert!(!is_sedated(world.as_dyn(), hive));
    // An unlit campfire never sedates.
    let mut world = MemoryWorld::new();
    world.put(p(0, 65, 0), sw("campfire", &[("lit", "false")]));
    assert!(!is_sedated(world.as_dyn(), hive));
}

/// `BEES_STAY_IN_HIVE` is an environment attribute: the Overworld's `day` timeline keeps bees
/// in at night and the weather layer in rain, but the Nether and the End tag none of those
/// timelines (`#in_nether` and `#in_end` hold only `#universal`), so their hives release bees
/// at Overworld midnight (`EnvironmentAttributes.BEES_STAY_IN_HIVE`; the day timeline).
#[test]
fn m11d_be_bees_stay_in_hive_only_in_the_overworld() {
    use crate::redstone::interact::testing::p;

    let mut world = MemoryWorld::new();
    world.context().environment.day_time = 18_000;
    assert!(
        bees_stay_in_hive(world.as_dyn(), p(0, 64, 0)),
        "the overworld keeps bees in at night"
    );
    world.context().environment.dimension = "minecraft:the_nether";
    assert!(
        !bees_stay_in_hive(world.as_dyn(), p(0, 64, 0)),
        "the nether has no day timeline"
    );
    world.context().environment.dimension = "minecraft:the_end";
    assert!(!bees_stay_in_hive(world.as_dyn(), p(0, 64, 0)));
    // Rain sets it only where the dimension can have weather.
    world.context().environment.day_time = 1000;
    world.context().environment.rain_level = 0.5;
    assert!(!bees_stay_in_hive(world.as_dyn(), p(0, 64, 0)));
    world.context().environment.dimension = "minecraft:overworld";
    assert!(bees_stay_in_hive(world.as_dyn(), p(0, 64, 0)));
}

/// The `V` line of tick `t`.
fn v_line(
    world: &mut MemoryWorld,
    pos: BlockPos,
    label: &str,
    index: i32,
    t: i32,
    day_time: i64,
    rain_level: f32,
) -> String {
    let hive = hive(world, pos);
    let occ: Vec<String> = hive
        .stored
        .iter()
        .map(|occupant| {
            format!(
                "{}/{}/{}",
                occupant.ticks_in_hive,
                occupant.min_ticks_in_hive,
                i32::from(occupant.has_nectar())
            )
        })
        .collect();
    let honey =
        crate::blocks::families::state::get_int(world.state(pos), "honey_level").unwrap_or(0);
    let flower = hive.saved_flower_pos.map_or_else(
        || "-".to_owned(),
        |flower| format!("{},{},{}", flower.x, flower.y, flower.z),
    );
    let _ = (day_time, rain_level);
    let stay = crate::block_entity::beehive::bees_stay_in_hive(world.as_dyn(), pos);
    let front = BlockPos::new(pos.x, pos.y, pos.z - 1);
    format!(
        "V dm_hive {label} {index} {t} n={} occ={} honey={honey} flower={flower} stay={} front={}",
        hive.stored.len(),
        if occ.is_empty() {
            "-".to_owned()
        } else {
            occ.join(",")
        },
        i32::from(stay),
        state_name(world.state(front))
    )
}

/// The `X` lines of the bees released by the tick that just ran, which are then discarded.
fn x_lines_of(world: &mut MemoryWorld, label: &str, index: i32) -> Vec<String> {
    let mut bees: Vec<(i32, Vec3, bool, i32)> = Vec::new();
    for entity in world.context_ref().entities.iter() {
        let EntityKind::Mob(mob) = &entity.kind else {
            continue;
        };
        let crate::entity::mob::species::Species::Bee(data) = &mob.species else {
            continue;
        };
        bees.push((
            entity.base.id,
            entity.base.pos,
            data.has_nectar,
            mob.mob.ageable.as_ref().map_or(0, |ageable| ageable.age),
        ));
    }
    if bees.is_empty() {
        return Vec::new();
    }
    bees.sort_by_key(|bee| bee.0);
    let text: Vec<String> = bees
        .iter()
        .map(|(_, pos, nectar, age)| {
            format!(
                "{},{},{} n={} age={age}",
                hex_double(pos.x),
                hex_double(pos.y),
                hex_double(pos.z),
                i32::from(*nectar)
            )
        })
        .collect();
    let ids: Vec<i32> = bees.iter().map(|bee| bee.0).collect();
    for id in ids {
        crate::entity::remove_entity(world, id, RemovalReason::Discarded);
    }
    vec![format!(
        "X dm_hive {label} {index} released={} [{}]",
        bees.len(),
        text.join(";")
    )]
}

/// The occupant codec: the list round trips, a malformed entry empties the list, and the
/// flower position is written only when set.
#[test]
fn m11d_be_occupant_codec_round_trips() {
    let data = Compound::new()
        .with("id", "minecraft:bee")
        .with("HasNectar", true);
    let live = BeehiveLive {
        stored: vec![Occupant {
            entity_data: data,
            ticks_in_hive: 12,
            min_ticks_in_hive: 2400,
            exit_tick_counter: 12,
        }],
        saved_flower_pos: Some(BlockPos::new(3, 4, 5)),
        ..BeehiveLive::default()
    };
    let mut out = Compound::new();
    live.encode(&mut out);
    assert_eq!(BeehiveLive::decode(&out), live);
    assert_eq!(
        out.int_array(FLOWER_POS),
        Some(&[3, 4, 5][..]),
        "flower_pos as an int array"
    );
    // An empty hive still writes the list, no flower key.
    let mut empty = Compound::new();
    BeehiveLive::default().encode(&mut empty);
    assert_eq!(empty.list(BEES).map(<[_]>::len), Some(0));
    assert_eq!(empty.get(FLOWER_POS), None);
    // A malformed entry empties the whole list.
    let broken = Compound::new().with(
        BEES,
        Tag::List(vec![Tag::Compound(
            Compound::new().with("ticks_in_hive", 3),
        )]),
    );
    assert!(BeehiveLive::decode(&broken).stored.is_empty());
}

/// A bee carrying nectar is stored with `HasNectar` kept and the nectar minimum, and the bee
/// leaves the world.
#[test]
fn m11d_be_a_nectar_bee_is_stored_with_the_nectar_minimum() {
    let mut world = MemoryWorld::new();
    let pos = BlockPos::new(0, 64, 0);
    let nest = plank_data::blocks::block("minecraft:bee_nest")
        .unwrap()
        .state_with(&[("facing", "north"), ("honey_level", "0")])
        .unwrap();
    world.set_block_default(pos, nest, UpdateFlags::ALL);
    let id = world.add_mob("minecraft:bee", Vec3::new(0.5, 64.0, 1.5));
    let EntityKind::Mob(mob) = &mut world.context().entities.get_mut(id).unwrap().kind else {
        panic!("not a mob");
    };
    let crate::entity::mob::species::Species::Bee(data) = &mut mob.species else {
        panic!("not a bee");
    };
    data.set_has_nectar(true);
    add_occupant(&mut world, pos, id);
    let stored_hive = hive(&mut world, pos);
    assert_eq!(stored_hive.stored.len(), 1);
    assert!(
        stored_hive.stored[0].has_nectar(),
        "the stored data keeps HasNectar"
    );
    assert_eq!(
        stored_hive.stored[0].min_ticks_in_hive,
        MIN_OCCUPATION_TICKS_NECTAR
    );
    assert!(
        world.context_ref().entities.get(id).is_none(),
        "the bee is discarded"
    );
    // The stay ends after 2401 ticks: it leaves once (never twice) and the honey grows.
    for _ in 0..2402 {
        ticker(&mut world, pos);
    }
    let bees = world
        .context_ref()
        .entities
        .iter()
        .filter(|entity| match &entity.kind {
            EntityKind::Mob(mob) => {
                matches!(mob.species, crate::entity::mob::species::Species::Bee(_))
            }
            _ => false,
        })
        .count();
    assert_eq!(bees, 1, "exactly one bee is released");
    assert_eq!(
        crate::blocks::families::state::get_int(world.state(pos), "honey_level"),
        Some(1),
        "the release grows the honey"
    );
    assert!(hive(&mut world, pos).stored.is_empty());
}

/// Paper's failed-release back-off (on by default): an occupant whose night release
/// fails waits half its minimum again before the exit counter lets it try, even
/// though its real ticks in the hive keep counting.
#[test]
fn failed_release_backs_off_to_half_the_minimum() {
    let mut world = MemoryWorld::new();
    let pos = BlockPos::new(0, 64, 0);
    let hive_state = plank_data::blocks::default_state("minecraft:beehive").unwrap();
    world.set_block_default(pos, hive_state, UpdateFlags::ALL);
    world.context().environment.day_time = 18000;
    with_live(&mut world, pos, |_, live| {
        let LiveState::Beehive(hive) = &mut live.state else {
            return;
        };
        let mut data = Compound::new();
        data.insert("id", "minecraft:bee");
        data.insert("NoAI", true);
        hive.stored.push(Occupant {
            entity_data: data,
            ticks_in_hive: 11,
            min_ticks_in_hive: 10,
            exit_tick_counter: 11,
        });
    });
    // The night tick tries and fails (the bees stay in).
    ticker(&mut world, pos);
    assert_eq!(
        hive(&mut world, pos).stored.len(),
        1,
        "still inside at night"
    );
    // Day returns: with the back-off (exit counter reset to 10 / 2 = 5) the bee
    // waits six more ticks before the counter passes the minimum again.
    world.context().environment.day_time = 1000;
    for _ in 0..6 {
        ticker(&mut world, pos);
    }
    assert_eq!(
        hive(&mut world, pos).stored.len(),
        1,
        "the back-off holds the bee inside"
    );
    ticker(&mut world, pos);
    assert_eq!(
        hive(&mut world, pos).stored.len(),
        0,
        "the seventh day tick releases it"
    );

    // With the setting off (the official server's behaviour) the failed night
    // release retries on the first day tick.
    let mut world = MemoryWorld::new();
    world.context().rules.cooldown_failed_beehive_releases = false;
    let pos = BlockPos::new(0, 64, 0);
    world.set_block_default(pos, hive_state, UpdateFlags::ALL);
    world.context().environment.day_time = 18000;
    with_live(&mut world, pos, |_, live| {
        let LiveState::Beehive(hive) = &mut live.state else {
            return;
        };
        let mut data = Compound::new();
        data.insert("id", "minecraft:bee");
        data.insert("NoAI", true);
        hive.stored.push(Occupant {
            entity_data: data,
            ticks_in_hive: 11,
            min_ticks_in_hive: 10,
            exit_tick_counter: 11,
        });
    });
    ticker(&mut world, pos);
    world.context().environment.day_time = 1000;
    ticker(&mut world, pos);
    assert_eq!(
        hive(&mut world, pos).stored.len(),
        0,
        "without the back-off the first day tick releases it"
    );
}

/// The anger box is the hive block's cube inflated (8, 6, 8): [pos-8, pos+9] on
/// each axis. A player 7.7 west is inside it; a player 9.3 east is outside it.
#[test]
fn anger_box_is_the_block_cube_inflated() {
    let pos = BlockPos::new(64, 64, 64);
    let angered = |player_x: f64| -> bool {
        let mut world = MemoryWorld::new();
        let hive_state = plank_data::blocks::default_state("minecraft:beehive").unwrap();
        world.set_block_default(pos, hive_state, UpdateFlags::ALL);
        let bee = world.add_mob("minecraft:bee", Vec3::new(64.5, 64.5, 64.5));
        world.add_player(crate::world::PlayerFacts::standing(
            5,
            Vec3::new(player_x, 64.5, 64.5),
        ));
        crate::blocks::beehive::anger_nearby_bees(&mut world, pos);
        let entity = world.context_ref().entities.get(bee).unwrap();
        let EntityKind::Mob(mob) = &entity.kind else {
            panic!("not a mob")
        };
        mob.mob.target.is_some()
    };
    assert!(angered(64.0 - 7.7), "7.7 west is inside [pos-8, pos+9]");
    assert!(!angered(64.0 + 9.3), "9.3 east is outside [pos-8, pos+9]");
}

/// A baby bee that grows up inside the hive leaves as an adult: age 0 with the
/// adult box and the baby flag cleared (`AgeableMob.setAge` crossing zero).
#[test]
fn a_baby_bee_grown_in_the_hive_leaves_as_an_adult() {
    let mut world = MemoryWorld::new();
    let pos = BlockPos::new(0, 64, 0);
    let hive_state = plank_data::blocks::default_state("minecraft:beehive").unwrap();
    world.set_block_default(pos, hive_state, UpdateFlags::ALL);
    world.context().environment.day_time = 1000;
    with_live(&mut world, pos, |_, live| {
        let LiveState::Beehive(hive) = &mut live.state else {
            return;
        };
        let mut data = Compound::new();
        data.insert("id", "minecraft:bee");
        data.insert("Age", -1000);
        data.insert("NoAI", true);
        hive.stored.push(Occupant {
            entity_data: data,
            ticks_in_hive: 1500,
            min_ticks_in_hive: 600,
            exit_tick_counter: 1500,
        });
    });
    ticker(&mut world, pos);
    assert!(hive(&mut world, pos).stored.is_empty(), "the bee left");
    let released_id = world
        .context_ref()
        .entities
        .iter()
        .find_map(|entity| match &entity.kind {
            EntityKind::Mob(mob)
                if matches!(mob.species, crate::entity::mob::species::Species::Bee(_)) =>
            {
                Some(entity.base.id)
            }
            _ => None,
        })
        .expect("the released bee");
    let adult_width = {
        let fresh = world.add_mob("minecraft:bee", Vec3::new(3.5, 64.0, 0.5));
        world.context_ref().entities.get(fresh).unwrap().base.width
    };
    let bee = world.context_ref().entities.get(released_id).unwrap();
    let EntityKind::Mob(mob) = &bee.kind else {
        panic!("not a mob")
    };
    assert_eq!(mob.mob.ageable.map_or(-1, |ageable| ageable.age), 0);
    assert_eq!(
        bee.base.width, adult_width,
        "the adult box, not the baby box"
    );
    let baby_slot = crate::entity::data::index(bee.base.type_id, "DATA_BABY_ID").unwrap();
    assert_ne!(
        bee.base.data.get(baby_slot),
        Some(&crate::entity::data::DataValue::Boolean(true)),
        "the synched baby flag is cleared"
    );
}

/// A leashed bee entering its hive drops its lead (`BeehiveBlockEntity.addOccupant`
/// calls `dropLeash` before storing it), instead of the lead vanishing with the bee.
#[test]
fn a_leashed_bee_drops_its_lead_when_entering_the_hive() {
    let mut world = MemoryWorld::new();
    let pos = BlockPos::new(0, 64, 0);
    let hive_state = plank_data::blocks::default_state("minecraft:beehive").unwrap();
    world.set_block_default(pos, hive_state, UpdateFlags::ALL);
    let bee = world.add_mob("minecraft:bee", Vec3::new(0.5, 65.0, 0.5));
    if let EntityKind::Mob(mob) = &mut world.context().entities.get_mut(bee).unwrap().kind {
        mob.mob.leash = Some(crate::entity::leash::LeashData::new(
            crate::entity::leash::Holder::Entity(42),
        ));
    }
    add_occupant(&mut world, pos, bee);
    assert_eq!(
        hive(&mut world, pos).stored.len(),
        1,
        "the bee entered the hive"
    );
    let leads = world
        .context_ref()
        .entities
        .iter()
        .filter(|entity| match &entity.kind {
            EntityKind::Item(item) => item.stack().item().name() == "minecraft:lead",
            _ => false,
        })
        .count();
    assert_eq!(leads, 1, "the lead dropped in the world");
}

/// Summons a bee carrying nectar at `bee_pos`, stores it in the hive at `pos` and returns
/// the bee's id.
fn store_a_nectar_bee(world: &mut MemoryWorld, pos: BlockPos, bee_pos: Vec3) -> i32 {
    let id = world.add_mob("minecraft:bee", bee_pos);
    let EntityKind::Mob(mob) = &mut world.context().entities.get_mut(id).unwrap().kind else {
        panic!("not a mob");
    };
    let crate::entity::mob::species::Species::Bee(data) = &mut mob.species else {
        panic!("not a bee");
    };
    data.set_has_nectar(true);
    add_occupant(world, pos, id);
    id
}

/// The hive's honey level at `pos`.
fn honey(world: &mut MemoryWorld, pos: BlockPos) -> i32 {
    crate::blocks::families::state::get_int(world.state(pos), "honey_level").unwrap_or(0)
}

/// A reload between ticks keeps the occupant's counters: the same stay ends at the same
/// tick and the honey grows once, never from the reload itself.
#[test]
fn m11d_be_a_reload_between_ticks_adds_no_honey() {
    let mut world = MemoryWorld::new();
    let pos = BlockPos::new(0, 64, 0);
    let nest = plank_data::blocks::block("minecraft:bee_nest")
        .unwrap()
        .state_with(&[("facing", "north"), ("honey_level", "0")])
        .unwrap();
    world.set_block_default(pos, nest, UpdateFlags::ALL);
    world.context().environment.day_time = 6000;
    let _ = store_a_nectar_bee(&mut world, pos, Vec3::new(0.5, 64.0, 1.5));
    for _ in 0..100 {
        ticker(&mut world, pos);
    }
    let before = hive(&mut world, pos);
    assert_eq!(before.stored[0].ticks_in_hive, 100);
    world.context().block_entities.unload_chunk(pos.chunk());
    let after = hive(&mut world, pos);
    assert_eq!(after, before, "the counters survive the reload");
    for _ in 0..2302 {
        ticker(&mut world, pos);
    }
    assert!(hive(&mut world, pos).stored.is_empty());
    assert_eq!(honey(&mut world, pos), 1, "one delivery in all");
}

/// The `hive.digest` oracle: each case is replayed for 2400 ticks and the hash of its
/// H/V/X/R lines must be the committed one.
#[test]
#[allow(
    clippy::too_many_lines,
    reason = "the case replay and the event script"
)]
fn m11d_be_hive_digest_matches_the_oracle() {
    let expected = crate::entity::ai::oracle_d::hive_digest();
    let mut day_time = 18000_i64;
    let mut rain_level = 0.0_f32;
    let mut raining = false;
    for case in &CASES {
        let mut world = MemoryWorld::new();
        // The oracle is the official server, where a failed release retries next
        // tick: run it with Paper's back-off setting off, expectation unchanged.
        world.context().rules.cooldown_failed_beehive_releases = false;
        let pos = BlockPos::new(ORIGIN.x + case.x, ORIGIN.y, ORIGIN.z + HIVE_Z);
        let state = plank_data::blocks::default_state("minecraft:beehive").unwrap();
        world.set_block_default(pos, state, ORACLE_FLAGS);
        world.context().random = LegacyRandom::new(LSEED);
        world.context().environment.day_time = day_time;
        let mut v_lines = vec![format!(
            "H dm_hive {} {} pos={},0,{} facing=north ticks=2400 seed=0 lseed={LSEED}",
            case.label, case.index, case.x, HIVE_Z
        )];
        let mut x_lines = Vec::new();
        for t in 0..=2400 {
            world.context().environment.day_time = day_time;
            world.context().environment.rain_level = rain_level;
            world.context().environment.raining = raining;
            v_lines.push(v_line(
                &mut world, pos, case.label, case.index, t, day_time, rain_level,
            ));
            if t == 2400 {
                break;
            }
            for event in script(case.label, t) {
                match event {
                    Event::Time(time) => day_time = time,
                    Event::Weather(value) => raining = value,
                    Event::Block(solid) => {
                        let front = BlockPos::new(pos.x, pos.y, pos.z - 1);
                        let state = if solid {
                            plank_data::blocks::default_state("minecraft:stone").unwrap()
                        } else {
                            plank_data::blocks::default_state("minecraft:air").unwrap_or(0)
                        };
                        world.set_block_default(front, state, ORACLE_FLAGS);
                    }
                    Event::Fire(lit) => {
                        let front = BlockPos::new(pos.x, pos.y, pos.z - 1);
                        let state = if lit {
                            plank_data::blocks::default_state("minecraft:fire").unwrap()
                        } else {
                            plank_data::blocks::default_state("minecraft:air").unwrap_or(0)
                        };
                        world.set_block_default(front, state, ORACLE_FLAGS);
                    }
                    Event::SetChanged => crate::block_entity::beehive::set_changed(&mut world, pos),
                    Event::Store { ticks, min, nectar } => {
                        with_live(&mut world, pos, |_, live| {
                            let LiveState::Beehive(hive) = &mut live.state else {
                                return;
                            };
                            let mut data = Compound::new();
                            data.insert("HasNectar", nectar);
                            data.insert("NoAI", true);
                            data.insert("id", "minecraft:bee");
                            hive.stored.push(Occupant {
                                entity_data: data,
                                ticks_in_hive: ticks,
                                min_ticks_in_hive: min,
                                exit_tick_counter: ticks,
                            });
                        });
                    }
                    Event::AddBee(flower) => {
                        let at = Vec3::new(
                            f64::from(pos.x) + 0.5,
                            f64::from(pos.y) + 1.0,
                            f64::from(pos.z) + 0.5,
                        );
                        let bee_type = crate::entity::types::type_id("minecraft:bee").unwrap();
                        let mut entity =
                            crate::entity::mob::spawn::create(&mut world, bee_type, at);
                        if let EntityKind::Mob(mob) = &mut entity.kind {
                            mob.mob.no_ai = true;
                            if flower
                                && let crate::entity::mob::species::Species::Bee(bee) =
                                    &mut mob.species
                            {
                                bee.flower_pos =
                                    Some(BlockPos::new(pos.x + 3, pos.y + 1, pos.z + 3));
                            }
                        }
                        let id = crate::entity::add_fresh_entity(&mut world, entity);
                        crate::block_entity::beehive::add_occupant(&mut world, pos, id);
                        // The oracle's bee was never in the level: a full hive leaves it
                        // unadded, so drop whatever the hive did not take.
                        if world.context_ref().entities.get(id).is_some() {
                            crate::entity::remove_entity(&mut world, id, RemovalReason::Discarded);
                        }
                    }
                }
            }
            // The weather cycle's rain level step (the weather flags are scripted; the
            // advance-weather rule is off in the oracle, so the level random is untouched).
            if raining {
                rain_level = (rain_level + 0.01_f32).min(1.0);
            } else {
                rain_level = (rain_level - 0.01_f32).max(0.0);
            }
            // The events changed the level; the tick that follows sees them.
            world.context().environment.day_time = day_time;
            world.context().environment.rain_level = rain_level;
            world.context().environment.raining = raining;
            world.step(1);
            x_lines.extend(x_lines_of(&mut world, case.label, case.index));
        }
        let fingerprint = format!(
            "R dm_hive {} {} lr={:x}",
            case.label,
            case.index,
            world.context().random.next_long()
        );
        // The digest script joins the H line, every V line, every X line, then R.
        let mut lines = v_lines;
        lines.extend(x_lines);
        lines.push(fingerprint);
        let text = lines.join("\n");
        let want = expected
            .get(&format!("dm_hive:{}", case.label))
            .unwrap_or_else(|| panic!("no digest for {}", case.label));
        let got = hash(&text);
        assert_eq!(&got, want, "{}", case.label);
    }
}

/// Paper's `Bukkit.MaxEntities` is the hive's capacity (3 without it).
#[test]
fn a_hive_takes_bees_up_to_its_saved_capacity() {
    let stored_after_one_more = |max: Option<i32>| {
        let mut world = MemoryWorld::new();
        let pos = BlockPos::new(0, 64, 0);
        let state = plank_data::blocks::default_state("minecraft:beehive").unwrap();
        world.set_block_default(pos, state, UpdateFlags::ALL);
        let bee = Compound::new()
            .with("entity_data", Compound::new().with("id", "minecraft:bee"))
            .with("ticks_in_hive", 0)
            .with("min_ticks_in_hive", 600);
        let entity = world.block_entity_mut(pos).unwrap();
        entity
            .nbt
            .insert(BEES, Tag::List(vec![Tag::Compound(bee); 3]));
        if let Some(max) = max {
            entity.nbt.insert("Bukkit.MaxEntities", max);
        }
        let id = world.add_mob("minecraft:bee", Vec3::new(0.5, 65.0, 0.5));
        add_occupant(&mut world, pos, id);
        hive(&mut world, pos).stored.len()
    };
    assert_eq!(stored_after_one_more(None), 3);
    assert_eq!(stored_after_one_more(Some(2)), 3);
    assert_eq!(stored_after_one_more(Some(5)), 4);
}

/// A bee nest at `pos` with two bees inside.
fn filled_nest(world: &mut MemoryWorld, pos: BlockPos) {
    let nest = plank_data::blocks::default_state("minecraft:bee_nest").unwrap();
    world.set_block_default(pos, nest, UpdateFlags::ALL);
    ensure(world, pos);
    with_live(world, pos, |_, live| {
        let LiveState::Beehive(hive) = &mut live.state else {
            panic!("not a beehive");
        };
        hive.stored = (0..2)
            .map(|_| Occupant {
                entity_data: Compound::new().with("id", "minecraft:bee"),
                ticks_in_hive: 0,
                min_ticks_in_hive: 600,
                exit_tick_counter: 0,
            })
            .collect();
    });
    crate::block_entity::write_through(world, pos);
}

fn bee_count(world: &MemoryWorld) -> usize {
    world
        .context_ref()
        .entities
        .iter()
        .filter(|entity| {
            matches!(&entity.kind, EntityKind::Mob(mob)
                if crate::entity::mob::kinds::bee::is_bee(&mob.species))
        })
        .count()
}

/// Removing a hive does not let its bees out: of the block breaks, only a wither's (like the
/// drops of TNT or a creeper) releases them.
#[test]
fn only_some_block_breaks_release_the_bees() {
    use crate::loot::drops::{DropRandom, resolve_drop_resources};

    let pos = BlockPos::new(2, 64, 2);
    let far = Vec3::new(12.5, 64.0, 12.5);

    let mut world = MemoryWorld::new();
    filled_nest(&mut world, pos);
    world.set_block_default(pos, 0, UpdateFlags::ALL);
    assert_eq!(bee_count(&world), 0, "setblock");

    for (breaker, bees) in [
        (None, 0),
        (Some("minecraft:ravager"), 0),
        (Some("minecraft:wither"), 2),
    ] {
        let mut world = MemoryWorld::new();
        filled_nest(&mut world, pos);
        let id = breaker.map(|name| world.add_mob(name, far));
        assert!(crate::world::destroy_block(
            &mut world,
            pos,
            true,
            id,
            crate::world::flags::UPDATE_LIMIT,
        ));
        resolve_drop_resources(&mut world, &mut DropRandom::new(1), true);
        assert_eq!(bee_count(&world), bees, "{breaker:?}");
    }
}

/// `BeehiveBlock.updateShape` and `isFireNearby`: fire releases the bees, soul fire (no
/// `FireBlock`) does not.
#[test]
fn fire_next_to_a_hive_releases_the_bees() {
    let pos = BlockPos::new(2, 64, 2);
    let beside = BlockPos::new(3, 64, 2);
    let below = BlockPos::new(3, 63, 2);
    let block = |name: &str| plank_data::blocks::default_state(name).unwrap();
    for (ground, fire, bees) in [
        ("minecraft:stone", "minecraft:fire", 2),
        ("minecraft:soul_sand", "minecraft:soul_fire", 0),
    ] {
        let mut world = MemoryWorld::new();
        filled_nest(&mut world, pos);
        world.put(below, block(ground));
        world.set_block_default(beside, block(fire), UpdateFlags::ALL);
        assert_eq!(world.state(beside), block(fire));
        assert_eq!(bee_count(&world), bees, "{fire}: the shape update");
        // A `setChanged` next to the fire behaves the same.
        set_changed(&mut world, pos);
        assert_eq!(bee_count(&world), bees, "{fire}: set changed");
    }
}

/// Every occupant past its minimum of 10 leaves at once; one exactly at it stays this tick.
#[test]
fn every_due_occupant_leaves_in_the_same_tick() {
    let mut world = MemoryWorld::new();
    let pos = BlockPos::new(0, 64, 0);
    let hive_state = plank_data::blocks::default_state("minecraft:beehive").unwrap();
    world.set_block_default(pos, hive_state, UpdateFlags::ALL);
    world.context().environment.day_time = 1000;
    with_live(&mut world, pos, |_, live| {
        let LiveState::Beehive(hive) = &mut live.state else {
            return;
        };
        for counter in [11, 11, 10, 0, 11] {
            let mut data = Compound::new();
            data.insert("id", "minecraft:bee");
            data.insert("NoAI", true);
            hive.stored.push(Occupant {
                entity_data: data,
                ticks_in_hive: counter,
                min_ticks_in_hive: 10,
                exit_tick_counter: counter,
            });
        }
    });
    ticker(&mut world, pos);
    let left: Vec<i32> = hive(&mut world, pos)
        .stored
        .iter()
        .map(|occupant| occupant.ticks_in_hive)
        .collect();
    assert_eq!(left, [11, 1]);
}

/// `CampfireBlock.isSmokeyPos`: the scan ends five blocks down.
#[test]
fn smoke_reaches_five_blocks_and_no_further() {
    use crate::redstone::interact::testing::{p, sw};

    let lit = sw("campfire", &[("lit", "true")]);
    let hive = p(0, 70, 0);
    let mut world = MemoryWorld::new();
    world.put(p(0, 64, 0), lit);
    assert!(!is_sedated(world.as_dyn(), hive));
    world.put(p(0, 65, 0), lit);
    assert!(is_sedated(world.as_dyn(), hive));
}
