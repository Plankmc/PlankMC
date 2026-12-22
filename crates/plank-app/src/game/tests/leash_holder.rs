//! A player who holds a leash and stops being a holder: the mob cuts it at its next tick and
//! the lead drops at the mob (`Leashable.tickLeash` with a holder that cannot interact with
//! the level). A change of dimension alone keeps it, and so does a server stop.

use plank_game::entity::EntityKind;
use plank_game::entity::leash::{Holder, LeashData};
use plank_ports::LevelId;
use plank_protocol::packets::play::{PlayerLoaded, Serverbound};
use plank_types::{GameMode, Vec3};

use super::levels::{run, saved_in, state_with_levels, three_levels};
use super::*;
use crate::game::player::LevelTransition;

struct Scene {
    state: ServerState,
    storage: Arc<MemoryStorage>,
    channel: Channel,
    cow: i32,
}

/// Alex holds a cow on a leash in the overworld; Bea stands beside them and keeps the cow's
/// chunk loaded whatever Alex does.
fn scene() -> Scene {
    let (mut state, storage, channel) = state_with_levels(three_levels(), &[LevelId::NETHER]);
    storage.script_player(uuid_of("Alex"), saved_in(1));
    storage.script_player(uuid_of("Bea"), saved_in(1));
    join(&mut state, &storage, &channel, 1, "Alex");
    join(&mut state, &storage, &channel, 2, "Bea");
    run(&mut state, &storage, &channel, 8);
    let cow = state
        .summon_entity("minecraft:cow", Vec3::new(3.5, -60.0, 0.5), None)
        .expect("a cow");
    let holder = Holder::Entity(uuid_of("Alex").as_u128());
    let entity = state.block_changes.context.entities.get_mut(cow).unwrap();
    let EntityKind::Mob(mob) = &mut entity.kind else {
        panic!("a mob");
    };
    mob.mob.leash = Some(LeashData::new(holder));
    run(&mut state, &storage, &channel, 2);
    let scene = Scene {
        state,
        storage,
        channel,
        cow,
    };
    assert!(scene.leashed(), "the leash holds while Alex stands there");
    scene
}

impl Scene {
    fn run(&mut self, ticks: usize) {
        run(&mut self.state, &self.storage, &self.channel, ticks);
    }

    fn leashed(&self) -> bool {
        let entity = self.state.block_changes.context.entities.get(self.cow);
        let EntityKind::Mob(mob) = &entity.expect("the cow is loaded").kind else {
            panic!("a mob");
        };
        mob.mob.leash.as_ref().and_then(LeashData::holder).is_some()
    }

    fn leads(&self) -> usize {
        self.state
            .block_changes
            .context
            .entities
            .iter()
            .filter(|entity| match &entity.kind {
                EntityKind::Item(item) => item.stack().item().name() == "minecraft:lead",
                _ => false,
            })
            .count()
    }

    fn move_to_nether(&mut self) {
        let there = LevelTransition::new(LevelId::NETHER, Vec3::new(0.5, 64.0, 0.5), 0.0, 0.0);
        self.state.change_level(1, there);
        assert_eq!(self.state.player_level(1), Some(LevelId::NETHER));
        self.run(3);
        // Until the client has loaded the new level nothing hurts the player, `/kill` too.
        self.state.handle(
            Inbound::Packet {
                connection: 1,
                packet: Serverbound::PlayerLoaded(PlayerLoaded),
            },
            Instant::now(),
        );
    }

    fn quit(&mut self) {
        self.state
            .handle(Inbound::Leave { connection: 1 }, Instant::now());
        self.run(2);
    }

    fn assert_dropped(&self, when: &str) {
        assert!(!self.leashed(), "{when}: the leash is cut");
        assert_eq!(self.leads(), 1, "{when}: one lead at the cow");
    }
}

#[test]
fn a_holder_that_quits_drops_the_lead() {
    let mut scene = scene();
    scene.quit();
    scene.assert_dropped("quit");
}

#[test]
fn a_holder_that_quits_drops_no_lead_without_entity_drops() {
    let mut scene = scene();
    scene.state.console_command("gamerule entity_drops false");
    scene.run(1);
    scene.quit();
    assert!(!scene.leashed());
    assert_eq!(scene.leads(), 0);
}

#[test]
fn a_change_of_dimension_alone_keeps_the_leash() {
    let mut scene = scene();
    scene.move_to_nether();
    scene.run(5);
    assert!(scene.leashed(), "the holder is alive elsewhere");
    assert_eq!(scene.leads(), 0);
}

#[test]
fn a_holder_that_quits_from_another_dimension_drops_the_lead() {
    let mut scene = scene();
    scene.move_to_nether();
    scene.quit();
    scene.assert_dropped("quit in the nether");
}

#[test]
fn a_holder_that_dies_in_another_dimension_drops_the_lead() {
    let mut scene = scene();
    scene.move_to_nether();
    scene.state.in_level(LevelId::NETHER, false, |state| {
        state.console_command("kill Alex");
    });
    scene.run(2);
    scene.assert_dropped("death in the nether");
}

#[test]
fn a_holder_turned_spectator_in_another_dimension_drops_the_lead() {
    let mut scene = scene();
    scene.move_to_nether();
    scene.state.set_player_game_mode(1, GameMode::Spectator);
    scene.run(2);
    scene.assert_dropped("spectator in the nether");
}

/// The stop disconnects the players after the last tick: the mob is saved tied, and after
/// the restart it relinks or times out.
#[test]
fn a_server_stop_keeps_the_leash_on_the_mob() {
    let mut scene = scene();
    scene.state.shutdown();
    assert!(scene.leashed());
    assert_eq!(scene.leads(), 0);
}
