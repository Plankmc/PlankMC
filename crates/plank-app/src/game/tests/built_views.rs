//! A command or a tab completion builds only the views it reads: of players, of their
//! advancement progress and of stored entities.

use plank_protocol::ids::play::clientbound as cb;
use plank_protocol::packets::play::command::{ChatCommand, CommandSuggestion, CommandSuggestions};
use plank_protocol::packets::play::{Serverbound, SystemChat};
use plank_protocol::types::BoundedString;

use super::*;
use crate::game::commands::{built, render_english};

/// Views of players, of advancement progress and of entities built while `act` runs.
fn count(act: impl FnOnce()) -> (usize, usize, usize) {
    for counter in [&built::PLAYERS, &built::PROGRESS, &built::ENTITIES] {
        counter.with(|count| count.set(0));
    }
    act();
    (
        built::PLAYERS.with(std::cell::Cell::get),
        built::PROGRESS.with(std::cell::Cell::get),
        built::ENTITIES.with(std::cell::Cell::get),
    )
}

struct Scene {
    state: ServerState,
    storage: Arc<MemoryStorage>,
    channel: Channel,
    players: Vec<Recorder>,
}

impl Scene {
    /// Alex, an operator, with Bea and Cleo, who have no rights; two tagged cows.
    fn new() -> Self {
        let (mut state, storage, channel) = state(2);
        let players = ["Alex", "Bea", "Cleo"]
            .iter()
            .zip(1..)
            .map(|(name, id)| join(&mut state, &storage, &channel, id, name))
            .collect();
        let mut scene = Self {
            state,
            storage,
            channel,
            players,
        };
        scene.ticks(20);
        for line in [
            "op Alex",
            "tag Cleo add friend",
            "summon minecraft:cow 1.5 -60 1.5 {Tags:[\"herd\"],NoAI:1b}",
            "summon minecraft:cow 2.5 -60 1.5 {Tags:[\"herd\"],NoAI:1b}",
        ] {
            scene.console(line);
        }
        scene.ticks(2);
        scene.clear();
        scene
    }

    fn ticks(&mut self, count: usize) {
        for _ in 0..count {
            self.state.tick(Instant::now());
            pump(&mut self.state, &self.storage, &self.channel);
        }
    }

    fn clear(&self) {
        for player in &self.players {
            player.0.lock().unwrap().clear();
        }
    }

    /// Runs a console line and returns its answer.
    fn console(&mut self, line: &str) -> String {
        let (reply, answer) = flume::bounded(1);
        self.state.handle(
            Inbound::Rcon {
                id: 1,
                command: line.to_owned(),
                reply,
            },
            Instant::now(),
        );
        answer.try_recv().unwrap()
    }

    fn send(&mut self, connection: ConnectionId, packet: Serverbound) {
        self.state
            .handle(Inbound::Packet { connection, packet }, Instant::now());
    }

    fn command(&mut self, connection: ConnectionId, text: &str) {
        let command = BoundedString(text.to_owned());
        self.send(
            connection,
            Serverbound::ChatCommand(ChatCommand { command }),
        );
    }

    /// The bodies of the packets with `id` the player has received.
    fn received(&self, connection: ConnectionId, id: i32) -> Vec<Vec<u8>> {
        let player = &self.players[usize::try_from(connection - 1).unwrap()];
        let messages = player.0.lock().unwrap();
        messages
            .iter()
            .filter_map(|message| match message {
                Outbound::Packet(bytes) => {
                    let mut body: &[u8] = bytes;
                    let found = VarInt::decode(&mut body).ok()?.0;
                    (found == id).then(|| body.to_vec())
                }
                _ => None,
            })
            .collect()
    }

    /// The suggestions for `text` typed by the player, and what was built for them.
    fn complete(&mut self, connection: ConnectionId, text: &str) -> (Vec<String>, [usize; 3]) {
        self.ticks(2);
        self.clear();
        let request = CommandSuggestion {
            id: VarInt(1),
            command: BoundedString(text.to_owned()),
        };
        let built = count(|| {
            self.send(connection, Serverbound::CommandSuggestion(request));
        });
        let texts = self
            .received(connection, cb::COMMAND_SUGGESTIONS)
            .iter()
            .flat_map(|body| {
                CommandSuggestions::decode(&mut body.as_slice())
                    .unwrap()
                    .suggestions
            })
            .map(|suggestion| suggestion.text)
            .collect();
        (texts, [built.0, built.1, built.2])
    }
}

#[test]
fn a_private_message_builds_no_advancement_progress() {
    let mut scene = Scene::new();
    let built = count(|| scene.command(2, "msg Cleo hello"));
    assert_eq!((built.1, built.2), (0, 0), "{built:?}");
    assert!(built.0 <= 1, "one player was named: {built:?}");
    let told: Vec<String> = scene
        .received(3, cb::SYSTEM_CHAT)
        .iter()
        .map(|body| render_english(&SystemChat::decode(&mut body.as_slice()).unwrap().content))
        .collect();
    let player_chat =
        scene.received(3, cb::PLAYER_CHAT).len() + scene.received(3, cb::DISGUISED_CHAT).len();
    assert!(!told.is_empty() || player_chat > 0, "Cleo was told nothing");
}

#[test]
fn completing_a_name_without_rights_builds_nothing() {
    let mut scene = Scene::new();
    for text in ["/msg ", "/tag @e remove ", "/msg advancements tag "] {
        let (_, built) = scene.complete(2, text);
        assert_eq!(built, [0, 0, 0], "{text}");
    }
    let (names, _) = scene.complete(2, "/msg ");
    assert_eq!(names, ["Alex", "Bea", "Cleo"]);
}

#[test]
fn completing_a_name_builds_no_entities_for_an_operator_either() {
    let mut scene = Scene::new();
    let (_, built) = scene.complete(1, "/msg ");
    assert_eq!(built, [0, 0, 0]);
}

#[test]
fn completing_the_tags_of_targets_still_reads_them() {
    let mut scene = Scene::new();
    let (tags, built) = scene.complete(1, "/tag @e remove ");
    assert_eq!(tags, ["friend", "herd"]);
    assert!(built[2] >= 2 && built[1] == 0, "{built:?}");
    let (tags, _) = scene.complete(1, "/tag Cleo remove ");
    assert_eq!(tags, ["friend"]);
    let (tags, built) = scene.complete(
        1,
        "/tag @a[advancements={minecraft:story/root=false}] remove ",
    );
    assert_eq!(tags, ["friend"]);
    assert!(built[1] >= 3, "{built:?}");
}

#[test]
fn a_selector_reads_advancement_progress_only_when_it_asks() {
    let mut scene = Scene::new();
    let built = count(|| {
        scene.console("tellraw @a \"x\"");
    });
    assert_eq!(built.1, 0, "{built:?}");
    let mut answer = String::new();
    let built = count(|| {
        answer = scene.console("execute if entity @a[advancements={minecraft:story/root=false}]");
    });
    assert_eq!(answer, "Test passed. Count: 3");
    assert!(built.1 >= 3, "{built:?}");
}
