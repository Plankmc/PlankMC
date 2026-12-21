//! Selector, `entity`, `game_profile` and `message` tests.

use plank_brigadier::{ArgumentType, StringReader, SuggestionsBuilder};
use plank_ports::LevelId;
use plank_types::text::{Content, TextComponent};
use plank_types::{GameMode, Vec3};
use uuid::Uuid;

use super::super::test_support::{console, failure, failure_for, parse_with, player_source, value};
use super::super::world::TestWorld;
use super::super::{
    EntityArgument, GameProfileArgument, GameProfileTarget, MessageArgument, ParsedMessage,
    PlayerView, parser_id,
};
use super::*;
use crate::game::commands::CommandSource;

fn selector(input: &str) -> EntitySelector {
    value::<EntitySelector, _>(&EntityArgument::entities(), input)
}

/// Alice (creative) at the origin, Bob 10 blocks east looking down, Carol in another level,
/// Dave 6 blocks west.
fn world() -> TestWorld {
    let mut alice = PlayerView::new(1, Uuid::from_u128(1), "Alice", Vec3::new(0.0, 64.0, 0.0));
    alice.game_mode = GameMode::Creative;
    let mut bob = PlayerView::new(2, Uuid::from_u128(2), "Bob", Vec3::new(10.0, 64.0, 0.0));
    bob.rot = (45.0, 170.0);
    let mut carol = PlayerView::new(3, Uuid::from_u128(3), "Carol", Vec3::new(4.0, 64.0, 0.0));
    carol.level = LevelId(1);
    let dave = PlayerView::new(4, Uuid::from_u128(4), "Dave", Vec3::new(-6.0, 64.0, 0.0));
    TestWorld::with_players(vec![alice, bob, carol, dave])
}

fn names(players: &[PlayerView]) -> Vec<&str> {
    players.iter().map(|p| p.name.as_str()).collect()
}

fn find(input: &str, source: &CommandSource) -> Vec<String> {
    selector(input)
        .find_entities(source, &world())
        .unwrap_or_else(|e| panic!("{input}: {}", e.message()))
        .into_iter()
        .map(|p| p.name)
        .collect()
}

fn origin_console() -> CommandSource {
    CommandSource::console(LevelId::OVERWORLD, Vec3::new(0.0, 64.0, 0.0))
}

#[test]
fn selector_types() {
    let all = selector("@a");
    assert_eq!(all.max_results(), i32::MAX);
    assert!(!all.includes_entities());
    assert!(all.uses_selector());
    assert!(selector("@e").includes_entities());
    assert_eq!(selector("@p").max_results(), 1);
    assert_eq!(selector("@p").order(), Order::Nearest);
    assert_eq!(selector("@r").order(), Order::Random);
    assert!(selector("@s").is_self_selector());
    assert_eq!(selector("@n").order(), Order::Nearest);
    assert!(
        selector("@e")
            .predicates()
            .contains(&SelectorPredicate::Alive)
    );
    assert!(
        !selector("@p")
            .predicates()
            .contains(&SelectorPredicate::Alive)
    );
    assert!(!selector("@e[type=player]").includes_entities());
    assert!(selector("@e[type=!player]").includes_entities());
    assert!(!selector("@e[gamemode=creative]").includes_entities());
}

#[test]
fn names_and_uuids() {
    let named = selector("Steve");
    assert_eq!(named.player_name(), Some("Steve"));
    assert_eq!(named.max_results(), 1);
    assert!(!named.uses_selector());
    assert_eq!(selector("\"Some One\"").player_name(), Some("Some One"));
    let by_uuid = selector("dd12be42-52a9-4a91-a8a1-11c01849e498");
    assert_eq!(
        by_uuid.entity_uuid().map(|u| u.to_string()).as_deref(),
        Some("dd12be42-52a9-4a91-a8a1-11c01849e498")
    );
    assert!(by_uuid.includes_entities());
    let entities = EntityArgument::entities();
    assert_eq!(
        failure(&entities, ""),
        ("argument.entity.invalid".into(), vec![], Some(0))
    );
    assert_eq!(
        failure(&entities, "abcdefghijklmnopq"),
        ("argument.entity.invalid".into(), vec![], Some(0))
    );
    // Sixteen characters is still a name.
    assert_eq!(
        selector("abcdefghijklmnop").player_name(),
        Some("abcdefghijklmnop")
    );
}

#[test]
#[allow(clippy::too_many_lines, reason = "one case per vanilla error")]
fn parse_errors_have_vanilla_keys_and_positions() {
    let entities = EntityArgument::entities();
    let cases: &[(&str, &str, &[&str], usize)] = &[
        ("@", "argument.entity.selector.missing", &[], 1),
        ("@x", "argument.entity.selector.unknown", &["@x"], 1),
        ("@a[", "argument.entity.options.unterminated", &[], 3),
        ("@a[foo=1]", "argument.entity.options.unknown", &["foo"], 3),
        (
            "@s[limit=1]",
            "argument.entity.options.inapplicable",
            &["limit"],
            3,
        ),
        (
            "@s[sort=nearest]",
            "argument.entity.options.inapplicable",
            &["sort"],
            3,
        ),
        (
            "@a[name=a,name=b]",
            "argument.entity.options.inapplicable",
            &["name"],
            10,
        ),
        (
            "@a[name=!a,name=b]",
            "argument.entity.options.inapplicable",
            &["name"],
            16,
        ),
        (
            "@a[distance=-1]",
            "argument.entity.options.distance.negative",
            &[],
            12,
        ),
        (
            "@a[distance=..-1]",
            "argument.entity.options.distance.negative",
            &[],
            12,
        ),
        (
            "@a[level=-1]",
            "argument.entity.options.level.negative",
            &[],
            9,
        ),
        (
            "@a[limit=0]",
            "argument.entity.options.limit.toosmall",
            &[],
            9,
        ),
        (
            "@a[sort=up]",
            "argument.entity.options.sort.irreversible",
            &["up"],
            8,
        ),
        (
            "@a[gamemode=god]",
            "argument.entity.options.mode.invalid",
            &["god"],
            12,
        ),
        (
            "@a[gamemode=creative,gamemode=survival]",
            "argument.entity.options.inapplicable",
            &["gamemode"],
            21,
        ),
        (
            "@a[type=foo]",
            "argument.entity.options.type.invalid",
            &["minecraft:foo"],
            8,
        ),
        (
            "@a[type=cow,type=pig]",
            "argument.entity.options.inapplicable",
            &["type"],
            12,
        ),
        ("@a[x]", "argument.entity.options.valueless", &["x"], 3),
        (
            "@a[x=1 y=2]",
            "argument.entity.options.unterminated",
            &[],
            7,
        ),
        (
            "@a[x=1,x=2]",
            "argument.entity.options.inapplicable",
            &["x"],
            7,
        ),
        ("@a[x=a]", "parsing.double.expected", &[], 5),
        ("@a[distance=5..1]", "argument.range.swapped", &[], 12),
        ("@a[scores={a=1]", "parsing.expected", &["="], 14),
        ("@a[nbt=[1]]", "argument.nbt.expected.compound", &[], 10),
        ("@a[type=#]", "argument.id.invalid", &[], 9),
    ];
    for (input, key, args, cursor) in cases {
        let args: Vec<String> = args.iter().map(|a| (*a).to_owned()).collect();
        assert_eq!(
            failure(&entities, input),
            ((*key).to_owned(), args, Some(*cursor)),
            "{input}"
        );
    }
}

#[test]
fn every_option_parses() {
    for input in [
        "@a[name=Alice]",
        "@a[name=!Alice,name=!Bob]",
        "@a[name=\"Some One\"]",
        "@a[distance=..5]",
        "@a[distance=1.5..]",
        "@a[level=3..]",
        "@a[x=1,y=2,z=3,dx=4,dy=5,dz=6]",
        "@a[x_rotation=-90..0,y_rotation=170..-170]",
        "@a[limit=3,sort=nearest]",
        "@a[sort=furthest]",
        "@a[sort=random]",
        "@a[sort=arbitrary]",
        "@a[gamemode=!survival,gamemode=!creative]",
        "@a[team=red]",
        "@a[team=!]",
        "@e[type=cow]",
        "@e[type=!cow,type=!pig]",
        "@e[type=#minecraft:skeletons,type=!#minecraft:raiders]",
        "@a[tag=a,tag=!b,tag=]",
        "@a[nbt={OnGround:1b},nbt=!{Air:300s}]",
        "@a[scores={kills=1..,deaths=..5}]",
        "@a[scores={}]",
        "@a[advancements={story/root=true,adventure/kill_a_mob={killed_zombie=false}}]",
        "@a[predicate=foo:bar,predicate=!baz]",
        "@a[ name = Alice , limit = 1 ]",
        "@a[]",
        "@e[type=player,gamemode=creative,limit=1,sort=nearest,distance=..10]",
    ] {
        selector(input);
    }
    for example in ArgumentType::<CommandSource>::examples(&EntityArgument::entities()) {
        // Vanilla's `@e[type=foo]` example names an unknown type: it fails there too.
        if example.contains("foo") {
            continue;
        }
        selector(&example);
    }
}

#[test]
fn non_ops_cannot_use_selectors() {
    let member = player_source(0, Vec3::ZERO);
    assert_eq!(
        failure_for(&EntityArgument::players(), &member, "@a"),
        (
            "argument.entity.selector.not_allowed".into(),
            vec![],
            Some(0)
        )
    );
    // Names still work.
    assert!(parse_with(&EntityArgument::player(), &member, "Alice").is_ok());
    // A selector parsed by an op fails at execution for a non-op source.
    let parsed = selector("@a");
    let error = parsed.find_players(&member, &world()).unwrap_err();
    assert_eq!(
        error.error_type().translation_key(),
        "argument.entity.selector.not_allowed"
    );
    assert_eq!(error.cursor(), None);
    // Level 2 is enough.
    assert!(
        parse_with(
            &EntityArgument::players(),
            &player_source(2, Vec3::ZERO),
            "@a"
        )
        .is_ok()
    );
}

#[test]
fn single_and_players_only_checks_reset_to_zero() {
    assert_eq!(
        failure(&EntityArgument::player(), "@a"),
        ("argument.player.toomany".into(), vec![], Some(0))
    );
    assert_eq!(
        failure(&EntityArgument::entity(), "@e"),
        ("argument.entity.toomany".into(), vec![], Some(0))
    );
    assert_eq!(
        failure(&EntityArgument::players(), "@e"),
        ("argument.player.entities".into(), vec![], Some(0))
    );
    // Vanilla resets to the start of the whole input, not of the argument.
    let mut reader = StringReader::new("tp @e");
    reader.set_cursor(3);
    let error = ArgumentType::<CommandSource>::parse_with_source(
        &EntityArgument::players(),
        &mut reader,
        &console(),
    )
    .unwrap_err();
    assert_eq!(error.cursor(), Some(0));
    assert!(parse_with(&EntityArgument::players(), &console(), "@s").is_ok());
    assert!(
        parse_with(
            &EntityArgument::player(),
            &console(),
            "@e[type=player,limit=1]"
        )
        .is_ok()
    );
    assert!(parse_with(&EntityArgument::player(), &console(), "@a[limit=1]").is_ok());
}

#[test]
fn evaluation_over_players() {
    let source = origin_console();
    // `@a` walks the player list in join order.
    assert_eq!(find("@a", &source), ["Alice", "Bob", "Carol", "Dave"]);
    // `@e` walks the loaded levels (Carol's level is not loaded in the test world).
    assert_eq!(find("@e", &source), ["Alice", "Bob", "Dave"]);
    assert_eq!(find("@p", &source), ["Alice"]);
    assert_eq!(find("@n", &source), ["Alice"]);
    assert_eq!(
        find("@a[sort=nearest]", &source),
        ["Alice", "Carol", "Dave", "Bob"]
    );
    assert_eq!(find("@a[sort=furthest,limit=2]", &source), ["Bob", "Dave"]);
    assert_eq!(find("@a[limit=2]", &source), ["Alice", "Bob"]);
    // `distance` limits to the source's level.
    assert_eq!(find("@a[distance=..5]", &source), ["Alice"]);
    assert_eq!(find("@a[distance=5..]", &source), ["Bob", "Dave"]);
    assert_eq!(find("@a[x=10,distance=..1]", &source), ["Bob"]);
    assert_eq!(find("@a[dx=1,dy=1,dz=1]", &source), ["Alice"]);
    assert_eq!(find("@a[x=-7,dx=2]", &source), ["Dave"]);
    assert_eq!(find("@a[gamemode=creative]", &source), ["Alice"]);
    assert_eq!(
        find("@a[gamemode=!creative]", &source),
        ["Bob", "Carol", "Dave"]
    );
    assert_eq!(find("@a[name=Bob]", &source), ["Bob"]);
    assert_eq!(
        find("@a[name=!Bob,name=!Dave]", &source),
        ["Alice", "Carol"]
    );
    assert_eq!(find("@a[x_rotation=40..50]", &source), ["Bob"]);
    assert_eq!(find("@a[y_rotation=160..-160]", &source), ["Bob"]);
    assert_eq!(find("@a[level=0]", &source).len(), 4);
    assert!(find("@a[level=1..]", &source).is_empty());
    assert!(find("@a[type=!player]", &source).is_empty());
    assert!(find("@e[type=cow]", &source).is_empty());
    assert_eq!(find("@e[type=player]", &source).len(), 4);
    assert!(find("@e[type=#minecraft:skeletons]", &source).is_empty());
    assert_eq!(find("@e[type=!#minecraft:skeletons]", &source).len(), 3);
}

#[test]
fn options_needing_missing_systems() {
    let source = origin_console();
    // No teams and no tags: empty names match everyone.
    assert_eq!(find("@a[team=]", &source).len(), 4);
    assert!(find("@a[team=!]", &source).is_empty());
    assert!(find("@a[team=red]", &source).is_empty());
    assert_eq!(find("@a[team=!red]", &source).len(), 4);
    assert_eq!(find("@a[tag=]", &source).len(), 4);
    assert!(find("@a[tag=vip]", &source).is_empty());
    assert_eq!(find("@a[tag=!vip]", &source).len(), 4);
    // With no NBT, scores or progress in the snapshot: an empty compound matches nothing
    // (there is no NBT to compare), its negation everyone; a missing score never matches.
    assert!(find("@a[nbt={}]", &source).is_empty());
    assert_eq!(find("@a[nbt=!{}]", &source).len(), 4);
    assert!(find("@a[scores={kills=1}]", &source).is_empty());
    assert_eq!(find("@a[scores={}]", &source).len(), 4);
    assert!(find("@a[advancements={story/root=true}]", &source).is_empty());
    assert!(find("@a[predicate=foo:bar]", &source).is_empty());
    assert!(find("@a[predicate=!foo:bar]", &source).is_empty());
}

#[test]
fn self_names_uuids_and_random() {
    let world = world();
    let console = origin_console();
    assert!(
        selector("@s")
            .find_entities(&console, &world)
            .unwrap()
            .is_empty()
    );
    let bob = CommandSource::player(
        2,
        "Bob",
        TextComponent::text("Bob"),
        Vec3::new(10.0, 64.0, 0.0),
        (0.0, 0.0),
        LevelId::OVERWORLD,
        crate::game::commands::PermissionSet::OWNER,
    );
    assert_eq!(
        names(&selector("@s").find_players(&bob, &world).unwrap()),
        ["Bob"]
    );
    assert!(
        selector("@s[gamemode=creative]")
            .find_players(&bob, &world)
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        names(&selector("alice").find_players(&console, &world).unwrap()),
        ["Alice"]
    );
    assert!(
        selector("Zed")
            .find_players(&console, &world)
            .unwrap()
            .is_empty()
    );
    let uuid = Uuid::from_u128(3).to_string();
    assert_eq!(
        names(&selector(&uuid).find_entities(&console, &world).unwrap()),
        ["Carol"]
    );
    assert_eq!(
        selector("@r").find_players(&console, &world).unwrap().len(),
        1
    );
    assert_eq!(
        selector("@a[sort=random]")
            .find_players(&console, &world)
            .unwrap()
            .len(),
        4
    );
}

#[test]
fn single_and_non_empty_lookups() {
    plank_mojang::testing::install_lang().expect("official server jar");
    let world = world();
    let source = origin_console();
    let error = selector("@a").player(&source, &world).unwrap_err();
    assert_eq!(
        error.error_type().translation_key(),
        "argument.entity.notfound.player"
    );
    let error = selector("@e").entity(&source, &world).unwrap_err();
    assert_eq!(
        error.error_type().translation_key(),
        "argument.entity.toomany"
    );
    let error = selector("@a[name=Zed]")
        .players(&source, &world)
        .unwrap_err();
    assert_eq!(error.message(), "No player was found");
    let error = selector("@e[type=cow]")
        .entities(&source, &world)
        .unwrap_err();
    assert_eq!(error.message(), "No entity was found");
    assert_eq!(
        selector("@p").player(&source, &world).unwrap().name,
        "Alice"
    );
}

#[test]
fn joined_names_use_a_grey_separator() {
    let world = world();
    let players = selector("@a[limit=2]")
        .find_players(&origin_console(), &world)
        .unwrap();
    let joined = join_names(&players);
    assert_eq!(joined.to_plain_string(), "Alice, Bob");
    assert_eq!(joined.extra.len(), 3);
    assert_eq!(join_names(&[]).to_plain_string(), "");
    assert_eq!(join_names(&players[..1]), players[0].display_name);
}

#[test]
fn suggestions() {
    let texts = |input: &str, source: &CommandSource, names: &[String]| -> Vec<String> {
        let builder = SuggestionsBuilder::new(input, 0);
        EntityArgument::suggest(&builder, source, names)
            .list()
            .iter()
            .map(|s| s.apply(input))
            .collect()
    };
    let online = vec!["Alice".to_owned(), "Bob".to_owned()];
    let all = texts("", &console(), &online);
    for expected in ["@a", "@e", "@n", "@p", "@r", "@s", "Alice", "Bob"] {
        assert!(all.contains(&expected.to_owned()), "{expected} in {all:?}");
    }
    assert_eq!(
        texts("", &player_source(0, Vec3::ZERO), &online),
        ["Alice", "Bob"]
    );
    assert_eq!(texts("Al", &console(), &online), ["Alice"]);
    assert_eq!(texts("@a", &console(), &online), ["@a["]);
    let keys = texts("@a[", &console(), &online);
    assert!(keys.contains(&"@a[limit=".to_owned()), "{keys:?}");
    assert!(!texts("@s[", &console(), &online).contains(&"@s[limit=".to_owned()));
    assert_eq!(
        texts("@a[limit=1", &console(), &online),
        ["@a[limit=1,", "@a[limit=1]"]
    );
    assert_eq!(
        texts("@a[sort=f", &console(), &online),
        ["@a[sort=furthest"]
    );
    assert_eq!(texts("@a[gamemode=", &console(), &online).len(), 8);
    assert!(
        texts("@e[type=pl", &console(), &online).contains(&"@e[type=minecraft:player".to_owned())
    );
}

#[test]
fn wire_flags() {
    let flags = |argument: EntityArgument| {
        let wire = ArgumentType::<CommandSource>::wire(&argument).unwrap();
        assert_eq!(wire.parser, "minecraft:entity");
        assert_eq!(parser_id(&wire.parser), parser_id("minecraft:entity"));
        wire.properties
    };
    assert_eq!(flags(EntityArgument::entity()), [0x01]);
    assert_eq!(flags(EntityArgument::entities()), [0x00]);
    assert_eq!(flags(EntityArgument::player()), [0x03]);
    assert_eq!(flags(EntityArgument::players()), [0x02]);
    let wire = ArgumentType::<CommandSource>::wire(&GameProfileArgument).unwrap();
    assert_eq!(wire.parser, "minecraft:game_profile");
    assert_eq!(
        (parser_id(&wire.parser), wire.properties.len()),
        (parser_id("minecraft:game_profile"), 0)
    );
    let wire = ArgumentType::<CommandSource>::wire(&MessageArgument).unwrap();
    assert_eq!(wire.parser, "minecraft:message");
    assert_eq!(parser_id(&wire.parser), parser_id("minecraft:message"));
}

#[test]
fn game_profiles() {
    let target = value::<GameProfileTarget, _>(&GameProfileArgument, "Some_Name");
    assert_eq!(target, GameProfileTarget::Name("Some_Name".into()));
    // Raw text up to the next space, quotes included.
    let (parsed, cursor) = parse_with(&GameProfileArgument, &console(), "\"a b\" rest").unwrap();
    assert_eq!(
        parsed.downcast_ref::<GameProfileTarget>(),
        Some(&GameProfileTarget::Name("\"a".into()))
    );
    assert_eq!(cursor, 2);
    assert_eq!(
        failure(&GameProfileArgument, "@e"),
        ("argument.player.entities".into(), vec![], Some(2))
    );
    let target = value::<GameProfileTarget, _>(&GameProfileArgument, "@a[gamemode=creative]");
    let players = target
        .selected_players(&origin_console(), &world())
        .unwrap()
        .unwrap();
    assert_eq!(players, [("Alice".to_owned(), Uuid::from_u128(1))]);
    let target = value::<GameProfileTarget, _>(&GameProfileArgument, "@a[name=Zed]");
    let error = target
        .selected_players(&origin_console(), &world())
        .unwrap()
        .unwrap_err();
    assert_eq!(
        error.error_type().translation_key(),
        "argument.entity.notfound.player"
    );
    assert!(
        GameProfileTarget::Name("x".into())
            .selected_players(&origin_console(), &world())
            .is_none()
    );
    assert_eq!(
        failure_for(&GameProfileArgument, &player_source(0, Vec3::ZERO), "@a"),
        (
            "argument.entity.selector.not_allowed".into(),
            vec![],
            Some(0)
        )
    );
}

#[test]
fn messages_expand_selectors() {
    let world = world();
    let source = origin_console();
    let message = value::<ParsedMessage, _>(&MessageArgument, "hi @a[limit=2]!");
    assert_eq!(message.text(), "hi @a[limit=2]!");
    assert_eq!(message.parts().len(), 1);
    assert_eq!((message.parts()[0].start, message.parts()[0].end), (3, 14));
    let resolved = message.resolve(&source, &world).unwrap();
    assert_eq!(resolved.to_plain_string(), "hi Alice, Bob!");
    assert!(matches!(&resolved.content, Content::Text(t) if t == "hi "));
    // Unknown or missing selector types stay text; other selector errors fail.
    let message = value::<ParsedMessage, _>(&MessageArgument, "mail me @ home or @x");
    assert!(message.parts().is_empty());
    assert_eq!(
        failure(&MessageArgument, "hey @a[").0,
        "argument.entity.options.unterminated"
    );
    // A selector with no match becomes empty text.
    let message = value::<ParsedMessage, _>(&MessageArgument, "@a[name=Zed] x");
    assert_eq!(
        message.resolve(&source, &world).unwrap().to_plain_string(),
        " x"
    );
    // Non-ops get the literal text, and their `@` is not parsed at all.
    let member = player_source(0, Vec3::ZERO);
    let (parsed, _) = parse_with(&MessageArgument, &member, "hey @a[").unwrap();
    let message = parsed.downcast_ref::<ParsedMessage>().unwrap();
    assert!(message.parts().is_empty());
    assert_eq!(
        message.resolve(&member, &world).unwrap(),
        TextComponent::text("hey @a[")
    );
    // UTF-16 positions.
    let message = value::<ParsedMessage, _>(&MessageArgument, "😀 @p");
    assert_eq!((message.parts()[0].start, message.parts()[0].end), (3, 5));
    assert_eq!(
        message.resolve(&source, &world).unwrap().to_plain_string(),
        "😀 Alice"
    );
    for example in ArgumentType::<CommandSource>::examples(&MessageArgument) {
        value::<ParsedMessage, _>(&MessageArgument, &example);
    }
}

#[test]
fn messages_are_capped_at_256_units() {
    let long = "a".repeat(257);
    let (key, args, cursor) = failure(&MessageArgument, &long);
    assert_eq!(key, "argument.message.too_long");
    assert_eq!(args, ["257", "256"]);
    assert_eq!(cursor, None);
    assert!(parse_with(&MessageArgument, &console(), &"a".repeat(256)).is_ok());
    let parsed = ParsedMessage::parse(&mut StringReader::new("plain"), false).unwrap();
    assert_eq!(parsed.text(), "plain");
}

/// Non-player entities for the M10 selector tests: two items, a TNT and a tagged orb.
fn store_entities() -> Vec<EntityTargetView> {
    let entity = |id: i32, ty: &str, name: &str, x: f64| EntityTargetView {
        id,
        uuid: Uuid::from_u128(100 + u128::from(id.unsigned_abs())),
        type_id: plank_types::Identifier::parse(ty).unwrap(),
        name: name.to_owned(),
        display_name: TextComponent::text(name),
        pos: Vec3::new(x, 64.0, 0.0),
        rot: (0.0, 0.0),
        width: 0.25,
        height: 0.25,
        level: LevelId::OVERWORLD,
        tags: Vec::new(),
        alive: true,
        team_name: String::new(),
        scores: std::collections::BTreeMap::new(),
        nbt: None,
        eye_height: 0.0,
    };
    let mut orb = entity(13, "minecraft:experience_orb", "Experience Orb", 2.0);
    orb.tags = vec!["shiny".to_owned()];
    vec![
        entity(10, "minecraft:item", "Stone", 3.0),
        entity(11, "minecraft:tnt", "Primed TNT", -20.0),
        entity(12, "minecraft:item", "Dirt", 7.0),
        orb,
    ]
}

fn targets(input: &str) -> Vec<String> {
    selector(input)
        .find_targets(&origin_console(), &world(), &store_entities())
        .unwrap_or_else(|e| panic!("{input}: {}", e.message()))
        .into_iter()
        .map(|target| match target {
            SelectorTarget::Player(player) => player.name,
            SelectorTarget::Entity(entity) => entity.name,
        })
        .collect()
}

/// A mixed selector scans a level in its entity lookup order (entity id), players among
/// the entities: on a distance tie the lower id comes first, for the default sort and for
/// `sort=nearest`, whichever kind it is.
#[test]
fn mixed_selectors_scan_in_entity_id_order() {
    let cow = |id: i32| EntityTargetView {
        id,
        uuid: Uuid::from_u128(100),
        type_id: plank_types::Identifier::parse("minecraft:cow").unwrap(),
        name: "Cow".to_owned(),
        display_name: TextComponent::text("Cow"),
        pos: Vec3::new(5.0, 64.0, 0.0),
        rot: (0.0, 0.0),
        width: 0.9,
        height: 1.4,
        level: LevelId::OVERWORLD,
        tags: vec!["test".to_owned()],
        alive: true,
        team_name: String::new(),
        scores: std::collections::BTreeMap::new(),
        nbt: None,
        eye_height: 1.3,
    };
    let player = |id: i32| {
        let mut player = PlayerView::new(1, Uuid::from_u128(1), "Alice", Vec3::new(5.0, 64.0, 0.0));
        player.entity_id = id;
        player.tags = vec!["test".to_owned()];
        player
    };
    let source = CommandSource::console(LevelId::OVERWORLD, Vec3::new(5.0, 64.0, 0.0));
    let find = |world: &TestWorld, entities: &[EntityTargetView], input: &str| -> Vec<String> {
        selector(input)
            .find_targets(&source, world, entities)
            .unwrap_or_else(|e| panic!("{input}: {}", e.message()))
            .into_iter()
            .map(|target| match target {
                SelectorTarget::Player(player) => player.name,
                SelectorTarget::Entity(entity) => entity.name,
            })
            .collect()
    };
    // The cow spawned before the player joined.
    let world = TestWorld::with_players(vec![player(20)]);
    assert_eq!(find(&world, &[cow(10)], "@e[tag=test,limit=1]"), ["Cow"]);
    assert_eq!(
        find(&world, &[cow(10)], "@e[tag=test,sort=nearest,limit=1]"),
        ["Cow"]
    );
    // The player joined before the cow spawned.
    let world = TestWorld::with_players(vec![player(10)]);
    assert_eq!(find(&world, &[cow(20)], "@e[tag=test,limit=1]"), ["Alice"]);
    assert_eq!(
        find(&world, &[cow(20)], "@e[tag=test,sort=nearest,limit=1]"),
        ["Alice"]
    );
}

#[test]
fn selector_type_distance_limit_sort() {
    // `@e` scans the level's entity lookup order: players and entities interleaved by
    // entity id (the players here have id 0, the entities 10 to 13).
    assert_eq!(
        targets("@e"),
        [
            "Alice",
            "Bob",
            "Dave",
            "Stone",
            "Primed TNT",
            "Dirt",
            "Experience Orb"
        ]
    );
    // `type=`: exact, inverted and tags.
    assert_eq!(targets("@e[type=item]"), ["Stone", "Dirt"]);
    assert_eq!(
        targets("@e[type=!item]"),
        ["Alice", "Bob", "Dave", "Primed TNT", "Experience Orb"]
    );
    // `type=player` is a players-only selector: every level, like `@a`.
    assert_eq!(
        targets("@e[type=player]"),
        ["Alice", "Bob", "Carol", "Dave"]
    );
    // `distance=` from the source (the origin).
    assert_eq!(
        targets("@e[distance=..5]"),
        ["Alice", "Stone", "Experience Orb"]
    );
    assert_eq!(targets("@e[type=item,distance=4..]"), ["Dirt"]);
    // `limit=` and `sort=`.
    assert_eq!(targets("@e[type=item,limit=1]"), ["Stone"]);
    assert_eq!(
        targets("@e[sort=nearest,limit=3]"),
        ["Alice", "Experience Orb", "Stone"]
    );
    assert_eq!(targets("@e[sort=furthest,limit=1]"), ["Primed TNT"]);
    assert_eq!(targets("@n[type=!player]"), ["Experience Orb"]);
    // Tags, names, and the player-only options.
    assert_eq!(targets("@e[tag=shiny]"), ["Experience Orb"]);
    assert_eq!(targets("@e[name=Dirt]"), ["Dirt"]);
    // `gamemode` makes a players-only selector (every level).
    assert_eq!(targets("@e[gamemode=!creative]"), ["Bob", "Carol", "Dave"]);
    // A box (`dx`) and the UUID of an entity.
    assert_eq!(
        targets("@e[x=2,y=64,z=0,dx=2,dy=1,dz=1]"),
        ["Stone", "Experience Orb"]
    );
    assert_eq!(
        targets("00000000-0000-0000-0000-00000000006f"),
        ["Primed TNT"]
    );
    // `@a` and players-only selectors never return entities.
    assert_eq!(targets("@a[distance=..5]"), ["Alice"]);
    // The single and non-empty lookups.
    let source = origin_console();
    let none = selector("@e[type=tnt,distance=..1]");
    assert!(none.targets(&source, &world(), &store_entities()).is_err());
    let one = selector("@e[type=tnt,limit=1]");
    let target = one.target(&source, &world(), &store_entities()).unwrap();
    assert_eq!(target.entity_id(), Some(11));
    let many = selector("@e[type=item]");
    assert!(many.target(&source, &world(), &store_entities()).is_err());
    assert_eq!(
        join_target_names(&many.targets(&source, &world(), &store_entities()).unwrap()),
        join_components(
            vec![TextComponent::text("Stone"), TextComponent::text("Dirt")],
            &TextComponent::text(", ").color(TextColor::Named(NamedColor::Gray)),
        )
    );
}

#[test]
fn scores_team_nbt_and_advancements_filters() {
    use std::collections::{BTreeMap, BTreeSet};

    use plank_nbt::Compound;
    use plank_types::Identifier;

    use super::super::world::AdvancementProgressView;

    // Alice is on red with stage=3 and a known advancement done; Bob is teamless.
    let mut scored_world = world();
    scored_world.players[0].team_name = "red".to_owned();
    scored_world.players[0].scores = BTreeMap::from([("stage".to_owned(), 3)]);
    scored_world.players[0].nbt = Some(Compound::new().with(
        "inventory",
        plank_nbt::Tag::List(vec![plank_nbt::Tag::Compound(
            Compound::new().with("id", "minecraft:stone"),
        )]),
    ));
    let root = Identifier::parse("minecraft:story/root").unwrap();
    scored_world.players[0].advancements = BTreeMap::from([(
        root.clone(),
        AdvancementProgressView {
            done: true,
            done_criteria: BTreeSet::from(["crafting_table".to_owned()]),
        },
    )]);
    let source = origin_console();
    let find_scored = |input: &str| -> Vec<String> {
        selector(input)
            .find_entities(&source, &scored_world)
            .unwrap_or_else(|e| panic!("{input}: {}", e.message()))
            .into_iter()
            .map(|p| p.name)
            .collect()
    };
    assert_eq!(find_scored("@a[team=red]"), ["Alice"]);
    assert_eq!(find_scored("@a[team=]"), ["Bob", "Carol", "Dave"]);
    assert_eq!(find_scored("@a[team=!red]"), ["Bob", "Carol", "Dave"]);
    assert_eq!(find_scored("@a[scores={stage=3}]"), ["Alice"]);
    assert_eq!(find_scored("@a[scores={stage=2..}]"), ["Alice"]);
    assert!(find_scored("@a[scores={stage=5}]").is_empty());
    assert!(find_scored("@a[scores={missing=0}]").is_empty());
    assert_eq!(
        find_scored("@a[nbt={inventory:[{id:\"minecraft:stone\"}]}]"),
        ["Alice"]
    );
    assert_eq!(
        find_scored("@a[nbt=!{inventory:[{id:\"minecraft:stone\"}]}]"),
        ["Bob", "Carol", "Dave"]
    );
    assert_eq!(
        find_scored("@a[advancements={minecraft:story/root=true}]"),
        ["Alice"]
    );
    assert_eq!(
        find_scored("@a[advancements={minecraft:story/root=false}]"),
        ["Bob", "Carol", "Dave"]
    );
    assert_eq!(
        find_scored("@a[advancements={minecraft:story/root={crafting_table=true}}]"),
        ["Alice"]
    );
    assert!(
        find_scored("@a[advancements={minecraft:story/root={crafting_table=false}}]")
            .contains(&"Bob".to_owned())
    );
    // A criterion the advancement does not have never matches, and neither does an
    // advancement the manager does not know.
    assert!(
        find_scored("@a[advancements={minecraft:story/root={no_such_criterion=false}}]").is_empty()
    );
    assert!(find_scored("@a[advancements={minecraft:no/such=true}]").is_empty());

    // Entities carry scores, a team and NBT too; advancements never match them.
    let mut entities = store_entities();
    entities[0].team_name = "blue".to_owned();
    entities[0].scores = BTreeMap::from([("stage".to_owned(), 3)]);
    entities[0].nbt = Some(Compound::new().with("Age", 4_i16));
    let find_entities = |input: &str| -> Vec<String> {
        selector(input)
            .find_targets(&source, &scored_world, &entities)
            .unwrap_or_else(|e| panic!("{input}: {}", e.message()))
            .into_iter()
            .map(|target| match target {
                SelectorTarget::Player(player) => player.name,
                SelectorTarget::Entity(entity) => entity.name,
            })
            .collect()
    };
    assert_eq!(find_entities("@e[team=blue]"), ["Stone"]);
    assert_eq!(find_entities("@e[scores={stage=3}]"), ["Alice", "Stone"]);
    assert_eq!(find_entities("@e[nbt={Age:4s}]"), ["Stone"]);
    // `advancements` makes the selector players-only, as in vanilla.
    assert_eq!(
        find_entities("@e[advancements={minecraft:story/root=false}]"),
        ["Bob", "Carol", "Dave"]
    );
}
