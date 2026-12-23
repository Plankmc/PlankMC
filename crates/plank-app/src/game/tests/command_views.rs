//! A command run by a level's tick (command blocks, command minecarts) sees and reaches the
//! players and entities of every level. Each case runs with nobody else in the other levels
//! and with `Cara` in the nether, and expects the same of everyone else.

use plank_game::blocks::command_block;
use plank_game::world::BlockWorld as _;
use plank_game::world::flags::UpdateFlags;
use plank_nbt::Tag;
use plank_ports::LevelId;
use plank_protocol::ids::play::clientbound as cb;
use plank_protocol::packets::play::{
    BossEvent, DisguisedChat, PlayerLoaded, Respawn, Serverbound, SystemChat,
};
use plank_types::{BlockPos, Vec3};

use super::dimension::{all, clear};
use super::levels::{NETHER_UUID, run, saved_in, state_with_levels, three_levels};
use super::*;
use crate::Inbound;
use crate::game::player::{LevelChange, LevelTransition};

const ALEX: ConnectionId = 1;
const BEA: ConnectionId = 2;
const CARA: ConnectionId = 3;
const OVERWORLD: LevelId = LevelId::OVERWORLD;
const NETHER: LevelId = LevelId::NETHER;

/// The command block of the overworld, and the one of the nether.
const HERE: BlockPos = BlockPos::new(4, -50, 4);
const THERE: BlockPos = BlockPos::new(4, 70, 4);

struct Scene {
    state: ServerState,
    storage: Arc<MemoryStorage>,
    channel: Channel,
    alex: Recorder,
    bea: Recorder,
    cara: Option<Recorder>,
}

impl Scene {
    /// `Alex` and `Bea` in the overworld, `Cara` in the nether when `elsewhere`; the
    /// nether's spawn chunk is force loaded, so it ticks either way.
    fn new(elsewhere: bool) -> Self {
        let (mut state, storage, channel) = state_with_levels(three_levels(), &[NETHER]);
        for (name, uuid) in [("Alex", 1), ("Bea", 1), ("Cara", NETHER_UUID)] {
            storage.script_player(uuid_of(name), saved_in(uuid));
        }
        let alex = join(&mut state, &storage, &channel, ALEX, "Alex");
        let bea = join(&mut state, &storage, &channel, BEA, "Bea");
        let cara = elsewhere.then(|| join(&mut state, &storage, &channel, CARA, "Cara"));
        state.console_command("execute in minecraft:the_nether run forceload add 0 0");
        run(&mut state, &storage, &channel, 8);
        for connection in [ALEX, BEA, CARA] {
            if state.players.contains_key(&connection) {
                state.handle(
                    Inbound::Packet {
                        connection,
                        packet: Serverbound::PlayerLoaded(PlayerLoaded),
                    },
                    Instant::now(),
                );
            }
        }
        let mut scene = Self {
            state,
            storage,
            channel,
            alex,
            bea,
            cara,
        };
        scene.clear();
        scene
    }

    fn clear(&mut self) {
        for recorder in [Some(&self.alex), Some(&self.bea), self.cara.as_ref()]
            .into_iter()
            .flatten()
        {
            clear(recorder);
        }
    }

    fn run(&mut self, ticks: usize) {
        run(&mut self.state, &self.storage, &self.channel, ticks);
        assert!(!self.state.players_parked());
    }

    /// A command block of `kind` facing east at `pos`; a chain block is automatic.
    fn place(&mut self, level: LevelId, pos: BlockPos, kind: &str, command: &str) {
        self.state
            .in_level(level, false, |state| {
                let mut world = state.level_blocks();
                let block = plank_data::blocks::block(&format!("minecraft:{kind}"))
                    .unwrap()
                    .state_with(&[("facing", "east"), ("conditional", "false")])
                    .unwrap();
                assert!(world.set_block_default(pos, block, UpdateFlags::ALL));
                let nbt = &mut world.block_entity_mut(pos).unwrap().nbt;
                nbt.insert("Command", Tag::String(command.into()));
                if kind == "chain_command_block" {
                    nbt.insert("auto", Tag::Byte(1));
                }
            })
            .unwrap();
    }

    /// An impulse block at `pos` and the chain behind it, one block for each command.
    fn chain(&mut self, level: LevelId, pos: BlockPos, commands: &[&str]) {
        for (step, command) in (0..).zip(commands) {
            let kind = if step == 0 {
                "command_block"
            } else {
                "chain_command_block"
            };
            self.place(
                level,
                BlockPos::new(pos.x + step, pos.y, pos.z),
                kind,
                command,
            );
        }
    }

    fn set(&mut self, level: LevelId, pos: BlockPos, block: &str) {
        let block = plank_data::blocks::default_state(block).unwrap();
        self.state
            .in_level(level, false, |state| {
                state
                    .level_blocks()
                    .set_block_default(pos, block, UpdateFlags::ALL)
            })
            .unwrap();
    }

    /// Powers the block at `pos` and runs the ticks its command needs.
    fn fire(&mut self, level: LevelId, pos: BlockPos) {
        let above = BlockPos::new(pos.x, pos.y + 1, pos.z);
        self.set(level, above, "minecraft:redstone_block");
        self.run(3);
    }

    fn successes(&mut self, level: LevelId, pos: BlockPos) -> i32 {
        self.state
            .in_level(level, false, |state| {
                command_block::fields(&state.level_blocks(), pos).map(|f| f.success_count)
            })
            .flatten()
            .expect("a command block")
    }

    /// Moves a player between ticks (test setup).
    fn move_to(&mut self, connection: ConnectionId, level: LevelId) {
        let y = if level == NETHER { 64.0 } else { -60.0 };
        let transition = LevelTransition::new(level, Vec3::new(0.5, y, 0.5), 0.0, 0.0);
        assert_eq!(
            self.state.change_level(connection, transition),
            LevelChange::Moved
        );
        self.run(4);
        self.clear();
    }

    fn entities(&mut self, level: LevelId, name: &str) -> usize {
        let type_id = plank_game::entity::types::type_id(name).unwrap();
        self.state
            .in_level(level, false, |state| {
                state
                    .block_changes
                    .context
                    .entities
                    .iter()
                    .filter(|entity| entity.base.type_id == type_id)
                    .count()
            })
            .unwrap()
    }
}

fn both(test: impl Fn(Scene, bool)) {
    for elsewhere in [false, true] {
        test(Scene::new(elsewhere), elsewhere);
    }
}

fn says(recorder: &Recorder, text: &str) -> bool {
    all::<SystemChat>(recorder)
        .iter()
        .any(|chat| chat.content.to_plain_string() == text)
}

/// Where the first packet with `id` is in what `recorder` got.
fn position_of(recorder: &Recorder, id: i32) -> usize {
    recorder
        .packet_ids()
        .iter()
        .position(|sent| *sent == id)
        .unwrap_or_else(|| panic!("packet {id} was not sent"))
}

#[test]
fn messages_and_gifts_reach_players_of_every_level_in_command_order() {
    both(|mut scene, _| {
        scene.chain(
            OVERWORLD,
            HERE,
            &[
                "tellraw @a \"one\"",
                "say two",
                "title @a title \"three\"",
                "give @a minecraft:dirt",
            ],
        );
        scene.fire(OVERWORLD, HERE);
        for step in 0..4 {
            let pos = BlockPos::new(HERE.x + step, HERE.y, HERE.z);
            assert_eq!(scene.successes(OVERWORLD, pos), 1, "block {step}");
        }
        for recorder in [Some(&scene.alex), Some(&scene.bea), scene.cara.as_ref()]
            .into_iter()
            .flatten()
        {
            assert!(says(recorder, "one"));
            assert_eq!(all::<DisguisedChat>(recorder).len(), 1);
            let one = position_of(recorder, cb::SYSTEM_CHAT);
            let two = position_of(recorder, cb::DISGUISED_CHAT);
            let three = position_of(recorder, cb::SET_TITLE_TEXT);
            assert!(one < two && two < three, "{one} {two} {three}");
        }
        for connection in [ALEX, BEA, CARA] {
            if let Some(player) = scene.state.players.get(&connection) {
                let items = &player.inventory().items;
                assert!(
                    (0..46).any(|slot| !items.client_view(slot).is_empty()),
                    "{}",
                    player.name()
                );
            }
        }
    });
}

#[test]
fn a_block_of_another_level_selects_the_overworlds_players() {
    both(|mut scene, _| {
        scene.chain(NETHER, THERE, &["tellraw @a \"from below\""]);
        scene.fire(NETHER, THERE);
        assert_eq!(scene.successes(NETHER, THERE), 1);
        assert!(says(&scene.alex, "from below"));
        assert!(says(&scene.bea, "from below"));
        if let Some(cara) = &scene.cara {
            assert!(says(cara, "from below"));
        }
    });
}

/// A block moves `Bea` from `start` to `end`, its level earlier or later in the tick than
/// either; the chain after it still reaches everyone.
fn moves(block: LevelId, start: LevelId, end: LevelId) {
    both(|mut scene, _| {
        if start != OVERWORLD {
            scene.move_to(BEA, start);
        }
        let pos = if block == OVERWORLD { HERE } else { THERE };
        let y = if end == NETHER { 64.0 } else { -60.0 };
        let level = end.name().unwrap();
        scene.chain(
            block,
            pos,
            &[
                &format!("execute in {level} run tp Bea 0.5 {y} 0.5"),
                "tellraw @a \"moved\"",
            ],
        );
        scene.fire(block, pos);
        let what = format!("{block:?} moves {start:?} to {end:?}");
        assert_eq!(scene.successes(block, pos), 1, "{what}");
        assert_eq!(scene.state.player_level(BEA), Some(end), "{what}");
        assert_eq!(all::<Respawn>(&scene.bea).len(), 1, "{what}");
        assert!(says(&scene.bea, "moved"), "{what}");
        assert!(says(&scene.alex, "moved"), "{what}");
        scene.run(10);
        assert_eq!(scene.state.players[&BEA].level(), end, "{what}");
    });
}

#[test]
fn a_block_moves_a_player_of_its_level_to_a_later_level() {
    moves(OVERWORLD, OVERWORLD, NETHER);
}

#[test]
fn a_block_moves_a_player_of_its_level_to_an_earlier_level() {
    moves(NETHER, NETHER, OVERWORLD);
}

#[test]
fn a_block_brings_a_player_of_a_later_level_into_its_own() {
    moves(OVERWORLD, NETHER, OVERWORLD);
}

#[test]
fn a_block_brings_a_player_of_an_earlier_level_into_its_own() {
    moves(NETHER, OVERWORLD, NETHER);
}

/// Command blocks hold the gamemaster level, so they can kill (and not kick).
#[test]
fn a_block_kills_players_of_its_level_and_of_an_earlier_one() {
    both(|mut scene, _| {
        scene.chain(OVERWORLD, HERE, &["kill Bea"]);
        scene.fire(OVERWORLD, HERE);
        assert!(scene.state.players[&BEA].is_dead());
        scene.chain(NETHER, THERE, &["kill Alex"]);
        scene.fire(NETHER, THERE);
        assert!(scene.state.players[&ALEX].is_dead());
        scene.run(10);
    });
}

#[test]
fn a_block_kills_a_player_of_a_later_level() {
    let mut scene = Scene::new(true);
    scene.chain(OVERWORLD, HERE, &["kill Cara"]);
    scene.fire(OVERWORLD, HERE);
    assert_eq!(scene.successes(OVERWORLD, HERE), 1);
    assert!(scene.state.players[&CARA].is_dead());
    assert_eq!(scene.state.player_level(CARA), Some(NETHER));
    scene.run(10);
}

#[test]
fn a_block_moves_and_kills_entities_of_other_levels() {
    both(|mut scene, _| {
        scene
            .state
            .console_command("summon minecraft:pig 0.5 -60 0.5");
        scene.chain(
            OVERWORLD,
            HERE,
            &["execute in minecraft:the_nether run tp @e[type=minecraft:pig] 4.5 70 8.5"],
        );
        scene.fire(OVERWORLD, HERE);
        assert_eq!(
            scene.entities(OVERWORLD, "minecraft:pig"),
            0,
            "to a later level"
        );
        assert_eq!(scene.entities(NETHER, "minecraft:pig"), 1);

        scene.chain(
            NETHER,
            THERE,
            &["execute in minecraft:overworld run tp @e[type=minecraft:pig] 4.5 -50 8.5"],
        );
        scene.fire(NETHER, THERE);
        assert_eq!(
            scene.entities(NETHER, "minecraft:pig"),
            0,
            "to an earlier level"
        );
        assert_eq!(scene.entities(OVERWORLD, "minecraft:pig"), 1);

        let second = BlockPos::new(4, -50, 6);
        scene
            .state
            .console_command("execute in minecraft:the_nether run summon minecraft:pig 4.5 70 8.5");
        scene.chain(OVERWORLD, second, &["kill @e[type=minecraft:pig]"]);
        scene.fire(OVERWORLD, second);
        assert_eq!(scene.successes(OVERWORLD, second), 1);
        // The bodies leave after the death animation.
        scene.run(30);
        assert_eq!(scene.entities(OVERWORLD, "minecraft:pig"), 0);
        assert_eq!(scene.entities(NETHER, "minecraft:pig"), 0);
    });
}

const CART: &str = "minecraft:command_block_minecart";

/// A command cart with `command` on a powered activator rail of the overworld.
fn cart(scene: &mut Scene, command: &str) {
    scene.set(
        OVERWORLD,
        BlockPos::new(4, -51, 4),
        "minecraft:redstone_block",
    );
    scene.set(OVERWORLD, HERE, "minecraft:activator_rail");
    scene.state.console_command(&format!(
        "summon {CART} 4.5 -50 4.5 {{Command:'{command}'}}"
    ));
    scene.run(8);
}

#[test]
fn a_cart_reaches_players_of_every_level() {
    both(|mut scene, _| {
        cart(&mut scene, "tellraw @a \"cart\"");
        assert!(says(&scene.alex, "cart"));
        if let Some(cara) = &scene.cara {
            assert!(says(cara, "cart"));
        }
    });
}

#[test]
fn a_cart_whose_command_removes_it() {
    both(|mut scene, _| {
        cart(&mut scene, &format!("kill @e[type={CART}]"));
        scene.run(30);
        assert_eq!(scene.entities(OVERWORLD, CART), 0);
        assert_eq!(scene.entities(NETHER, CART), 0);
    });
}

#[test]
fn a_cart_whose_command_moves_it_to_another_level() {
    both(|mut scene, _| {
        cart(
            &mut scene,
            "execute in minecraft:the_nether run tp @s 4.5 70 8.5",
        );
        scene.run(10);
        assert_eq!(scene.entities(OVERWORLD, CART), 0);
        assert_eq!(scene.entities(NETHER, CART), 1);
    });
}

#[test]
fn a_block_that_removes_itself_or_empties_its_level() {
    both(|mut scene, _| {
        scene.chain(
            OVERWORLD,
            HERE,
            &[
                "setblock 4 -50 4 minecraft:air",
                "execute in minecraft:the_nether run setblock 8 70 8 minecraft:stone",
                "execute in minecraft:the_nether run tp @a 0.5 64 0.5",
                "tellraw @a \"all gone\"",
            ],
        );
        scene.fire(OVERWORLD, HERE);
        assert_eq!(scene.state.player_level(ALEX), Some(NETHER));
        assert_eq!(scene.state.player_level(BEA), Some(NETHER));
        assert!(says(&scene.alex, "all gone"));
        scene.run(20);
    });
}

#[test]
fn a_boss_bar_changed_by_a_block_reaches_viewers_of_every_level() {
    both(|mut scene, _| {
        scene.state.console_command("bossbar add minecraft:x \"x\"");
        scene
            .state
            .console_command("bossbar set minecraft:x players @a");
        scene.run(1);
        scene.clear();
        scene.chain(OVERWORLD, HERE, &["bossbar set minecraft:x value 5"]);
        scene.fire(OVERWORLD, HERE);
        assert_eq!(all::<BossEvent>(&scene.alex).len(), 1);
        if let Some(cara) = &scene.cara {
            assert_eq!(all::<BossEvent>(cara).len(), 1);
        }
    });
}

/// Command blocks that tick one after another share one view of every player: moving the
/// players back and forth costs once for the run, not once for each command.
#[test]
fn consecutive_command_blocks_share_one_view() {
    let mut scene = Scene::new(true);
    let blocks: Vec<BlockPos> = (0..4)
        .map(|row| BlockPos::new(4, -50, 4 + 2 * row))
        .collect();
    for pos in &blocks {
        scene.place(
            OVERWORLD,
            *pos,
            "repeating_command_block",
            "tellraw @a \"again\"",
        );
    }
    for pos in &blocks {
        scene.set(
            OVERWORLD,
            BlockPos::new(pos.x, pos.y + 1, pos.z),
            "minecraft:redstone_block",
        );
    }
    scene.run(3);
    scene.clear();
    let views = scene.state.command_views;
    scene.run(1);
    // One view for the four blocks.
    assert_eq!(scene.state.command_views - views, 1);
    assert_eq!(all::<SystemChat>(scene.cara.as_ref().unwrap()).len(), 4);
}

/// A level change the level's tick queued earlier (an ender pearl whose owner is in another
/// level) happens before a later command's move of the same player, which therefore stays.
#[test]
fn a_commands_move_comes_after_a_level_change_queued_before_it() {
    for command in [
        "execute in minecraft:the_nether run tp Bea 5.5 70 5.5",
        "execute in minecraft:overworld run tp Bea 5.5 -50 5.5",
    ] {
        let mut scene = Scene::new(false);
        scene.move_to(BEA, NETHER);
        let uuid = uuid_of("Bea").as_u128();
        scene
            .state
            .in_level(OVERWORLD, true, |state| {
                state.pearl_owner_travel(uuid, Vec3::new(0.5, -60.0, 0.5), false);
                state.console_command(command);
            })
            .unwrap();
        scene.state.run_queued_level_work();
        scene.run(4);
        let player = &scene.state.players[&BEA];
        let level = if command.contains("the_nether") {
            NETHER
        } else {
            OVERWORLD
        };
        assert_eq!(player.level(), level, "{command}");
        assert_eq!((player.pos().x, player.pos().z), (5.5, 5.5), "{command}");
    }
}

/// A sign's click lines share one view: a first line that moves the clicker to another
/// level leaves the lines after it still reaching them, run in the sign's level.
#[test]
fn a_signs_later_lines_reach_a_clicker_its_first_line_moved() {
    let mut scene = Scene::new(true);
    let feet = scene.state.players[&ALEX].pos();
    #[allow(clippy::cast_possible_truncation, reason = "a block position")]
    let sign = BlockPos::new(
        feet.x.floor() as i32 + 2,
        feet.y.floor() as i32,
        feet.z.floor() as i32,
    );
    scene.set(
        OVERWORLD,
        BlockPos::new(sign.x, sign.y - 1, sign.z),
        "minecraft:stone",
    );
    scene.set(OVERWORLD, sign, "minecraft:oak_sign");
    let line = |action: &str, key: &str, value: &str| {
        let click = plank_nbt::Compound::new()
            .with("action", action)
            .with(key, value);
        Tag::Compound(
            plank_nbt::Compound::new()
                .with("text", "x")
                .with("click_event", Tag::Compound(click)),
        )
    };
    let messages = vec![
        line(
            "run_command",
            "command",
            "execute in minecraft:the_nether run tp @s 0.5 64 0.5",
        ),
        line("run_command", "command", "setblock 4 -40 4 minecraft:stone"),
        line("show_dialog", "dialog", "minecraft:server_links"),
        line("run_command", "command", "say after"),
    ];
    let mut world = scene.state.level_blocks();
    let entity = world.block_entity_mut(sign).expect("the sign's entity");
    let mut front = plank_game::blocks::sign::text(&entity.nbt, true);
    front.insert("messages", Tag::List(messages));
    entity.nbt.insert("front_text", Tag::Compound(front));
    entity.nbt.insert("allow_op_features", Tag::Byte(1));
    drop(world);
    scene.run(1);
    scene.clear();
    scene.state.handle(
        Inbound::Packet {
            connection: ALEX,
            packet: Serverbound::UseItemOn(plank_protocol::packets::play::UseItemOn {
                hand: plank_protocol::packets::play::InteractionHand::MainHand,
                hit: plank_protocol::types::BlockHitResult {
                    pos: sign,
                    face: 1,
                    cursor: [0.5, 1.0, 0.5],
                    inside: false,
                    world_border_hit: false,
                },
                sequence: plank_protocol::types::VarInt(1),
            }),
        },
        Instant::now(),
    );
    assert_eq!(scene.state.player_level(ALEX), Some(NETHER));
    assert!(scene.alex.packet_ids().contains(&cb::SHOW_DIALOG));
    let block = scene
        .state
        .in_level(OVERWORLD, false, |state| {
            state.block_state_at(BlockPos::new(4, -40, 4))
        })
        .unwrap();
    assert_eq!(
        block,
        plank_data::blocks::default_state("minecraft:stone").unwrap()
    );
}

/// A text display's selector names a player of another level when the display's text is
/// resolved by a level's tick.
#[test]
fn a_text_display_loaded_by_a_tick_names_a_player_of_another_level() {
    plank_mojang::testing::install_lang().expect("official server jar");
    let mut scene = Scene::new(true);
    let pos = ChunkPos::new(20, 20);
    let display = plank_nbt::Compound::new()
        .with("id", "minecraft:text_display")
        .with(
            "Pos",
            Tag::List(vec![
                Tag::Double(321.5),
                Tag::Double(-59.0),
                Tag::Double(321.5),
            ]),
        )
        .with("UUID", Tag::IntArray(vec![5, 6, 7, 8]))
        .with(
            "text",
            plank_nbt::Compound::new().with("selector", "@a[name=Cara]"),
        );
    scene.storage.script_entities(
        plank_ports::ChunkKey::new(OVERWORLD, pos),
        plank_ports::EntityLoadResult::Loaded(Box::new(plank_ports::StoredEntities {
            entities: vec![display],
            raw: Arc::new(plank_nbt::Compound::new()),
        })),
    );
    scene.state.console_command("forceload add 320 320");
    scene.run(10);
    let (reply, answer) = flume::unbounded();
    scene.state.rcon_command(
        1,
        "data get entity @e[type=minecraft:text_display,limit=1] text",
        reply,
    );
    let answer = answer.try_recv().expect("an answer");
    assert!(answer.contains("Cara"), "{answer}");
}
