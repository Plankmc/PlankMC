//! What a save writes after a command changed an entity: the entity as it is, also when no
//! tick ran since the command (the console of a paused server, a stop right after a command,
//! two commands between ticks).

use std::sync::Arc;
use std::time::Instant;

use plank_nbt::{Compound, Tag};
use plank_ports::testing::MemoryStorage;
use plank_types::ChunkPos;

use super::super::commands::builtin::save_as_autosave;
use super::super::tests::{Channel, pump, state_full, test_ports};
use super::super::{Inbound, ServerState};
use super::tests::{info, key};

/// Ticks that load the forced chunk, and reach the pause of an empty server (19 ticks).
const SETUP_TICKS: usize = 30;
/// Where nothing is loaded.
const AWAY: &str = "[100.5d,70.0d,-30.5d]";

/// The ways a server writes the entities of a chunk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Save {
    All,
    Flush,
    Stop,
    /// The save of the whole server an empty server makes as it pauses.
    Pause,
    /// The periodic save of one chunk.
    Autosave,
    /// The save of a chunk that leaves.
    Unload,
}

#[derive(Debug, Clone, Copy)]
struct Scene {
    save: Save,
    /// A tick between the last save and the command.
    before: bool,
    /// A tick between the command and the save.
    after: bool,
    paused: bool,
}

/// A command and what it leaves in the records of the chunk.
struct Change {
    command: &'static str,
    /// Holds for the saved records once the command's change is in them.
    done: fn(&[Compound]) -> bool,
}

fn of<'a>(saved: &'a [Compound], id: &str) -> Option<&'a Compound> {
    saved.iter().find(|entity| entity.string("id") == Some(id))
}

fn pig(saved: &[Compound]) -> Option<&Compound> {
    of(saved, "minecraft:pig")
}

fn tagged(entity: &Compound, tag: &str) -> bool {
    entity
        .list("Tags")
        .is_some_and(|tags| tags.contains(&Tag::String(tag.to_owned())))
}

/// Whether the armor stand holds something on its head.
fn helmet(saved: &[Compound]) -> Option<&str> {
    of(saved, "minecraft:armor_stand")?
        .compound("equipment")?
        .compound("head")?
        .string("id")
}

fn max_health(saved: &[Compound]) -> Option<f64> {
    pig(saved)?.list("attributes")?.iter().find_map(|tag| {
        let Tag::Compound(attribute) = tag else {
            return None;
        };
        (attribute.string("id") == Some("minecraft:max_health"))
            .then(|| attribute.double("base"))
            .flatten()
    })
}

const CHANGES: [Change; 14] = [
    Change {
        command: "data merge entity @e[type=pig,limit=1] {CustomName:\"New\"}",
        done: |saved| pig(saved).and_then(|p| p.string("CustomName")) == Some("New"),
    },
    Change {
        command: "data modify entity @e[type=pig,limit=1] Tags append value \"new\"",
        done: |saved| pig(saved).is_some_and(|p| tagged(p, "new")),
    },
    Change {
        command: "data remove entity @e[type=pig,limit=1] CustomName",
        done: |saved| pig(saved).is_some_and(|p| p.get("CustomName").is_none()),
    },
    Change {
        command: "execute store result entity @e[type=marker,limit=1] data.v int 7 run \
                  data get entity @e[type=marker,limit=1] data.k",
        done: |saved| {
            of(saved, "minecraft:marker")
                .and_then(|m| m.compound("data"))
                .and_then(|data| data.int("v"))
                == Some(7)
        },
    },
    Change {
        command: "item replace entity @e[type=armor_stand,limit=1] armor.head with \
                  minecraft:diamond_helmet",
        done: |saved| helmet(saved) == Some("minecraft:diamond_helmet"),
    },
    Change {
        command: "loot replace entity @e[type=armor_stand,limit=1] armor.head loot \
                  {pools:[{rolls:1,entries:[{type:\"minecraft:item\",name:\"minecraft:stick\"}]}]}",
        done: |saved| helmet(saved) == Some("minecraft:stick"),
    },
    Change {
        command: "effect give @e[type=pig,limit=1] minecraft:speed 1000",
        done: |saved| pig(saved).is_some_and(|p| p.list("active_effects").is_some()),
    },
    Change {
        command: "attribute @e[type=pig,limit=1] minecraft:max_health base set 33",
        done: |saved| max_health(saved) == Some(33.0),
    },
    Change {
        command: "damage @e[type=pig,limit=1] 1",
        done: |saved| pig(saved).and_then(|p| p.float("Health")) == Some(9.0),
    },
    Change {
        command: "enchant @e[type=zombie,limit=1] minecraft:sharpness",
        done: |saved| {
            of(saved, "minecraft:zombie")
                .and_then(|z| z.compound("equipment"))
                .and_then(|e| e.compound("mainhand"))
                .is_some_and(|item| item.compound("components").is_some())
        },
    },
    Change {
        command: "tag @e[type=pig,limit=1] add new",
        done: |saved| pig(saved).is_some_and(|p| tagged(p, "new")),
    },
    Change {
        command: "kill @e[type=marker]",
        done: |saved| !saved.is_empty() && of(saved, "minecraft:marker").is_none(),
    },
    Change {
        command: "summon minecraft:cow 0.5 -60 0.5 {NoAI:1b,NoGravity:1b}",
        done: |saved| of(saved, "minecraft:cow").is_some(),
    },
    Change {
        command: "data merge entity @e[type=pig,limit=1] {Motion:[0.0d,0.5d,0.0d]}",
        done: |saved| {
            pig(saved)
                .and_then(|p| p.list("Motion"))
                .is_some_and(|m| m.get(1) == Some(&Tag::Double(0.5)))
        },
    },
];

fn console(state: &mut ServerState, line: &str) {
    state.handle(
        Inbound::Console {
            line: line.to_owned(),
        },
        Instant::now(),
    );
}

fn tick(state: &mut ServerState, storage: &MemoryStorage, channel: &Channel) {
    state.tick(Instant::now());
    pump(state, storage, channel);
}

fn saved(storage: &MemoryStorage, pos: ChunkPos) -> Vec<Compound> {
    storage
        .entities(key(pos))
        .map_or_else(Vec::new, |save| save.entities.clone())
}

/// An empty server whose forced chunk [0, 0] holds a pig, a marker, an armor stand and a
/// zombie with a sword, all saved.
fn server(scene: Scene) -> (ServerState, Arc<MemoryStorage>, Channel) {
    let (mut state, storage, channel) = state_full(
        2,
        |tuning| {
            tuning.chunk_unload_delay_ticks = 2;
            if scene.save == Save::Autosave {
                tuning.autosave_period_ticks = 3;
            }
        },
        info(),
        |settings| settings.pause_when_empty_seconds = i32::from(scene.paused),
        test_ports(),
    );
    console(&mut state, "forceload add 0 0");
    for _ in 0..SETUP_TICKS {
        tick(&mut state, &storage, &channel);
    }
    for command in [
        "gamerule spawn_mobs false",
        "summon minecraft:pig 0.5 -60 0.5 {NoAI:1b,NoGravity:1b,CustomName:\"Old\"}",
        "summon minecraft:marker 0.5 -60 0.5 {data:{k:1}}",
        "summon minecraft:armor_stand 0.5 -60 0.5 {NoGravity:1b}",
        "summon minecraft:zombie 0.5 -60 0.5 {NoAI:1b,NoGravity:1b,PersistenceRequired:1b,\
         equipment:{mainhand:{id:\"minecraft:iron_sword\",count:1}}}",
    ] {
        console(&mut state, command);
    }
    tick(&mut state, &storage, &channel);
    console(&mut state, "save-all");
    pump(&mut state, &storage, &channel);
    assert_eq!(
        saved(&storage, ChunkPos::new(0, 0)).len(),
        4,
        "{scene:?}: the setup is on disk"
    );
    (state, storage, channel)
}

/// Runs `change` in `scene` and returns what the chunk's slot holds afterwards.
fn after(scene: Scene, change: &str) -> Vec<Compound> {
    let (mut state, storage, channel) = server(scene);
    if scene.before {
        tick(&mut state, &storage, &channel);
    }
    console(&mut state, change);
    if scene.after {
        tick(&mut state, &storage, &channel);
    }
    match scene.save {
        Save::All => console(&mut state, "save-all"),
        Save::Flush => console(&mut state, "save-all flush"),
        Save::Stop => state.shutdown(),
        Save::Pause => save_as_autosave(&mut state),
        Save::Autosave => {
            for _ in 0..12 {
                tick(&mut state, &storage, &channel);
            }
        }
        Save::Unload => {
            console(&mut state, "forceload remove 0 0");
            for _ in 0..40 {
                tick(&mut state, &storage, &channel);
            }
        }
    }
    pump(&mut state, &storage, &channel);
    saved(&storage, ChunkPos::new(0, 0))
}

/// Runs every case, each on a server of its own, and reports all that fail: a record that
/// does not show the change, a record written twice, or a failed assertion.
fn check(cases: impl IntoIterator<Item = (Scene, &'static Change)>) {
    let mut failures = Vec::new();
    for (scene, change) in cases {
        let run = std::panic::AssertUnwindSafe(|| after(scene, change.command));
        match std::panic::catch_unwind(run) {
            Ok(records) => {
                let mut uuids: Vec<String> = records
                    .iter()
                    .map(|record| format!("{:?}", record.get("UUID")))
                    .collect();
                let count = uuids.len();
                uuids.sort();
                uuids.dedup();
                if !(change.done)(&records) {
                    failures.push(format!("LOST {scene:?}: {}", change.command));
                } else if uuids.len() != count {
                    failures.push(format!("TWICE {scene:?}: {}", change.command));
                }
            }
            Err(panic) => {
                let text = panic
                    .downcast_ref::<String>()
                    .map_or("", |text| text.lines().next().unwrap_or_default());
                failures.push(format!("PANIC {scene:?}: {} {text}", change.command));
            }
        }
    }
    assert!(
        failures.is_empty(),
        "{} failures:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

fn scene(save: Save, before: bool, after: bool, paused: bool) -> Scene {
    Scene {
        save,
        before,
        after,
        paused,
    }
}

/// Every command that changes an entity, then a save with no tick in between.
#[test]
fn every_command_is_saved_by_a_save_right_after_it() {
    check(CHANGES.iter().flat_map(|change| {
        [Save::All, Save::Flush, Save::Stop]
            .into_iter()
            .flat_map(move |save| {
                [false, true].map(|paused| (scene(save, false, false, paused), change))
            })
    }));
}

/// One change through every way of saving, with and without ticks around the command.
#[test]
fn every_save_writes_the_change() {
    let mut cases = Vec::new();
    for change in [&CHANGES[0], &CHANGES[11], &CHANGES[12]] {
        for save in [
            Save::All,
            Save::Flush,
            Save::Stop,
            Save::Pause,
            Save::Autosave,
            Save::Unload,
        ] {
            for paused in [false, true] {
                // A paused server makes no periodic save, and its ticks refresh nothing.
                if paused && save == Save::Autosave {
                    continue;
                }
                for before in [false, true] {
                    for after in [false, true] {
                        cases.push((scene(save, before, after, paused), change));
                    }
                }
            }
        }
    }
    check(cases);
}

/// A command that moves an entity where nothing is loaded: it is stored there once, and no
/// longer where it was.
#[test]
fn a_position_written_into_an_unloaded_chunk_is_stored_once() {
    for save in [Save::All, Save::Flush, Save::Stop] {
        for paused in [false, true] {
            let command = format!("data merge entity @e[type=pig,limit=1] {{Pos:{AWAY}}}");
            let (mut state, storage, channel) = server(scene(save, false, false, paused));
            console(&mut state, &command);
            match save {
                Save::Stop => state.shutdown(),
                Save::Flush => console(&mut state, "save-all flush"),
                _ => console(&mut state, "save-all"),
            }
            pump(&mut state, &storage, &channel);
            let home = saved(&storage, ChunkPos::new(0, 0));
            let away = saved(&storage, ChunkPos::new(6, -2));
            assert_eq!(
                (pig(&home).is_some(), pig(&away).is_some(), home.len()),
                (false, true, 3),
                "{save:?} paused={paused}"
            );
        }
    }
}

/// A chunk that left keeps its records in the store until the next entity phase. They were
/// written as it left: a later change and save, or a refresh, does not bring them back into
/// the map, so no entity is written a second time.
#[test]
fn a_chunk_that_left_is_not_written_again_after_a_change() {
    use plank_game::entity::item::{SpawnSpec, new_entity};
    use plank_items::{ItemId, ItemStack};

    plank_mojang::testing::install_registries().expect("official server jar");
    let stone = ItemId::from_name("minecraft:stone").unwrap();
    let mut store = super::EntityStore::new();
    for (id, x) in [(1, 3.5), (2, 83.5)] {
        let spec = SpawnSpec {
            pos: [x, 64.0, 5.5],
            motion: [0.0; 3],
            pickup_delay: 0,
            thrower: None,
        };
        let stack = ItemStack::of(stone, 1);
        store.add(new_entity(
            id,
            u128::from(id.unsigned_abs()),
            stack,
            &spec,
            0.0,
        ));
    }
    let gone = ChunkPos::new(0, 0);
    let stays = ChunkPos::new(5, 0);
    let mut items = super::ItemStore::default();
    items.refresh_records(&store);
    assert_eq!(items.encode_chunk(gone, Some(&store)).len(), 1);

    items.unload_chunk(gone);
    store.get_mut(2).unwrap().base.tags.push("new".to_owned());
    assert!(items.encode_chunk(gone, Some(&store)).is_empty());
    let kept = items.encode_chunk(stays, Some(&store));
    assert_eq!(kept.len(), 1);
    assert!(tagged(&kept[0], "new"));

    items.refresh_records(&store);
    assert!(items.encode_chunk(gone, Some(&store)).is_empty());
    let mut ids = super::AutosaveEntityIds::default();
    assert!(
        items
            .encode_autosave_chunk(gone, Some(&store), &mut ids)
            .is_empty()
    );
}
