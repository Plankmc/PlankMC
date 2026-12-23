//! A tamed animal's death tells its owner.

use plank_ports::LevelId;
use plank_protocol::ids::play::clientbound as cb;
use plank_protocol::packets::play::SystemChat;

use super::levels::{run, state_with_levels, three_levels};
use super::*;

fn console(state: &mut ServerState, line: &str) {
    state.handle(
        Inbound::Console {
            line: line.to_owned(),
        },
        Instant::now(),
    );
}

/// `Owner` as the int array of `name`'s offline UUID.
fn owner(name: &str) -> String {
    let uuid = uuid_of(name).as_u128();
    let part = |shift: u32| {
        u32::try_from((uuid >> shift) & 0xffff_ffff)
            .unwrap()
            .cast_signed()
    };
    format!(
        "Owner:[I;{},{},{},{}]",
        part(96),
        part(64),
        part(32),
        part(0)
    )
}

/// The death messages `client` received.
fn deaths(client: &Recorder) -> Vec<String> {
    decoded::<SystemChat>(client)
        .into_iter()
        .map(|chat| format!("{:?}", chat.content))
        .filter(|text| text.contains("death."))
        .collect()
}

/// A server with Alex and Steve in the overworld.
fn two_players() -> (ServerState, Arc<MemoryStorage>, Channel, Recorder, Recorder) {
    let (mut state, storage, rx) = state(2);
    let alex = join(&mut state, &storage, &rx, 1, "Alex");
    let steve = request_join(&mut state, 2, "Steve");
    run(&mut state, &storage, &rx, 5);
    console(&mut state, "setblock 0 -61 0 minecraft:stone");
    (state, storage, rx, alex, steve)
}

/// Summons a `kind` with `nbt` and kills it with `command`.
fn die(
    state: &mut ServerState,
    storage: &MemoryStorage,
    channel: &Channel,
    kind: &str,
    nbt: &str,
    command: &str,
) {
    console(
        state,
        &format!("summon minecraft:{kind} 0.5 -60 0.5 {{{nbt}}}"),
    );
    run(state, storage, channel, 2);
    console(
        state,
        &command.replace("PET", &format!("@e[type={kind},limit=1]")),
    );
    run(state, storage, channel, 2);
}

#[test]
fn the_owner_reads_how_each_tamed_kind_died() {
    for kind in ["wolf", "cat", "parrot", "nautilus", "zombie_nautilus"] {
        let (mut state, storage, rx, alex, steve) = two_players();
        let nbt = format!("{},NoAI:1b,CustomName:\"Rex\"", owner("Alex"));
        die(&mut state, &storage, &rx, kind, &nbt, "kill PET");
        let messages = deaths(&alex);
        assert_eq!(messages.len(), 1, "{kind}: {messages:?}");
        assert!(
            messages[0].contains("death.attack.genericKill") && messages[0].contains("Rex"),
            "{kind}: {messages:?}"
        );
        assert_eq!(deaths(&steve), Vec::<String>::new(), "{kind}");
    }
}

#[test]
fn the_message_comes_before_the_death_sound() {
    let (mut state, storage, rx, alex, _steve) = two_players();
    console(
        &mut state,
        &format!(
            "summon minecraft:wolf 0.5 -60 0.5 {{{},NoAI:1b}}",
            owner("Alex")
        ),
    );
    run(&mut state, &storage, &rx, 2);
    let before = alex.packet_ids().len();
    console(&mut state, "kill @e[type=wolf,limit=1]");
    run(&mut state, &storage, &rx, 2);
    let after = alex.packet_ids().split_off(before);
    let message = after.iter().position(|id| *id == cb::SYSTEM_CHAT);
    let sound = after
        .iter()
        .position(|id| *id == cb::SOUND || *id == cb::SOUND_ENTITY);
    assert!(sound.is_some(), "{after:?}");
    assert!(message.is_some() && message < sound, "{after:?}");
}

#[test]
fn the_message_names_the_player_who_killed_the_pet() {
    let (mut state, storage, rx, alex, steve) = two_players();
    let nbt = format!("{},NoAI:1b", owner("Alex"));
    die(
        &mut state,
        &storage,
        &rx,
        "wolf",
        &nbt,
        "damage PET 100 minecraft:player_attack by Steve",
    );
    let messages = deaths(&alex);
    assert_eq!(messages.len(), 1, "{messages:?}");
    assert!(messages[0].contains("death.attack.player") && messages[0].contains("Steve"));
    assert_eq!(deaths(&steve), Vec::<String>::new());
}

#[test]
fn a_fall_tells_the_owner() {
    let (mut state, storage, rx, alex, _steve) = two_players();
    console(
        &mut state,
        &format!(
            "summon minecraft:wolf 0.5 -45 0.5 {{{},Health:1.0f}}",
            owner("Alex")
        ),
    );
    run(&mut state, &storage, &rx, 60);
    let messages = deaths(&alex);
    assert_eq!(messages.len(), 1, "{messages:?}");
    assert!(messages[0].contains("death.fell") || messages[0].contains("death.attack.fall"));
}

#[test]
fn no_message_for_an_untamed_animal_a_horse_or_with_the_rule_off() {
    let (mut state, storage, rx, alex, steve) = two_players();
    die(&mut state, &storage, &rx, "wolf", "NoAI:1b", "kill PET");
    let nbt = format!("{},Tame:1b,NoAI:1b", owner("Alex"));
    die(&mut state, &storage, &rx, "horse", &nbt, "kill PET");
    console(&mut state, "gamerule show_death_messages false");
    let nbt = format!("{},NoAI:1b", owner("Alex"));
    die(&mut state, &storage, &rx, "cat", &nbt, "kill PET");
    assert_eq!(deaths(&alex), Vec::<String>::new());
    assert_eq!(deaths(&steve), Vec::<String>::new());
}

#[test]
fn no_message_for_an_owner_who_is_offline() {
    let (mut state, storage, rx, alex, steve) = two_players();
    let nbt = format!("{},NoAI:1b", owner("Herobrine"));
    die(&mut state, &storage, &rx, "wolf", &nbt, "kill PET");
    assert_eq!(deaths(&alex), Vec::<String>::new());
    assert_eq!(deaths(&steve), Vec::<String>::new());
}

#[test]
fn an_owner_in_another_level_is_told() {
    let (mut state, storage, rx) = state_with_levels(three_levels(), &[LevelId::NETHER]);
    let mut stored = stored_player();
    stored.dimension = Some("minecraft:the_nether".to_owned());
    storage.script_player(uuid_of("Alex"), loaded(stored));
    let alex = request_join(&mut state, 1, "Alex");
    let steve = request_join(&mut state, 2, "Steve");
    run(&mut state, &storage, &rx, 10);
    assert_eq!(state.player_level(1), Some(LevelId::NETHER));
    console(&mut state, "setblock 0 -61 0 minecraft:stone");
    let nbt = format!("{},NoAI:1b", owner("Alex"));
    die(&mut state, &storage, &rx, "wolf", &nbt, "kill PET");
    assert_eq!(deaths(&alex).len(), 1);
    assert_eq!(deaths(&steve), Vec::<String>::new());
}

/// Summons a tamed wolf of Alex's named Rex, ten chunks' corner away from the players, and
/// the attacker `kind` with `nbt` beside it.
fn wolf_and_attacker(
    state: &mut ServerState,
    storage: &MemoryStorage,
    channel: &Channel,
    kind: &str,
    nbt: &str,
) {
    console(state, "setblock 20 -61 20 minecraft:stone");
    console(state, "setblock 21 -61 20 minecraft:stone");
    console(
        state,
        &format!(
            "summon minecraft:wolf 20.5 -60 20.5 {{{},NoAI:1b,CustomName:\"Rex\",Health:1.0f}}",
            owner("Alex")
        ),
    );
    console(
        state,
        &format!("summon minecraft:{kind} 21.5 -60 20.5 {{{nbt}}}"),
    );
    run(state, storage, channel, 1);
}

/// The messages that name the wolf.
fn about_rex(client: &Recorder) -> Vec<String> {
    let mut messages = deaths(client);
    messages.retain(|text| text.contains("Rex"));
    messages
}

#[test]
fn a_creeper_that_exploded_is_still_named() {
    let (mut state, storage, rx, alex, _steve) = two_players();
    wolf_and_attacker(
        &mut state,
        &storage,
        &rx,
        "creeper",
        "NoAI:1b,Fuse:5,ignited:1b,CustomName:\"Boom\"",
    );
    run(&mut state, &storage, &rx, 20);
    let messages = about_rex(&alex);
    assert_eq!(messages.len(), 1, "{messages:?}");
    assert!(
        messages[0].contains("death.attack.explosion.player") && messages[0].contains("Boom"),
        "{messages:?}"
    );
}

#[test]
fn a_mob_and_its_named_weapon_are_named() {
    let (mut state, storage, rx, alex, _steve) = two_players();
    let weapon = "equipment:{mainhand:{id:\"minecraft:stick\",count:1,\
                  components:{\"minecraft:custom_name\":\"Twig\"}}}";
    wolf_and_attacker(
        &mut state,
        &storage,
        &rx,
        "zombie",
        &format!("NoAI:1b,CustomName:\"Bob\",{weapon}"),
    );
    console(
        &mut state,
        "damage @e[type=wolf,limit=1] 100 minecraft:mob_attack by @e[type=zombie,limit=1]",
    );
    run(&mut state, &storage, &rx, 2);
    let messages = about_rex(&alex);
    assert_eq!(messages.len(), 1, "{messages:?}");
    assert!(
        ["death.attack.mob.item", "Bob", "Twig"]
            .iter()
            .all(|part| messages[0].contains(part)),
        "{messages:?}"
    );
}

/// A dead owner is told while their body is still in the level, as the official lookup finds
/// them, and not once it is gone.
#[test]
fn a_dead_owner_is_told_until_the_body_is_gone() {
    let (mut state, storage, rx, alex, _steve) = two_players();
    let nbt = format!("{},NoAI:1b,CustomName:\"Rex\"", owner("Alex"));
    // A client that has not loaded cannot be hurt: the 60-tick fallback passes first.
    run(&mut state, &storage, &rx, 70);
    console(&mut state, "kill Alex");
    run(&mut state, &storage, &rx, 1);
    assert!(state.players[&1].living().dead);
    die(&mut state, &storage, &rx, "wolf", &nbt, "kill PET");
    assert_eq!(about_rex(&alex).len(), 1);
    run(&mut state, &storage, &rx, 30);
    die(&mut state, &storage, &rx, "cat", &nbt, "kill PET");
    assert_eq!(about_rex(&alex).len(), 1, "no body, no message");
}

/// An owner whose exit from the end waits for chunks is alive and is told.
#[test]
fn an_owner_waiting_to_leave_the_end_is_told() {
    let (mut state, storage, rx, alex, _steve) = two_players();
    state.players.get_mut(&1).unwrap().await_exit(Vec::new());
    let nbt = format!("{},NoAI:1b", owner("Alex"));
    die(&mut state, &storage, &rx, "wolf", &nbt, "kill PET");
    assert_eq!(deaths(&alex).len(), 1);
}
