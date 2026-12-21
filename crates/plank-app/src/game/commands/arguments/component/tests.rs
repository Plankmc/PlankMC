//! `component` and `style` tests.

use plank_brigadier::{ArgumentType, SuggestionsBuilder};
use plank_ports::LevelId;
use plank_types::Vec3;
use plank_types::text::{ClickEvent, Content, NamedColor, Style, TextColor, TextComponent};
use uuid::Uuid;

use super::super::parser_id;
use super::super::test_support::{failure, parse_with, player_source, value};
use super::super::world::{PlayerView, TestWorld};
use super::*;
use crate::game::commands::CommandSource;

fn component(input: &str) -> ParsedComponent {
    value::<ParsedComponent, _>(&ComponentArgument, input)
}

fn world() -> TestWorld {
    TestWorld::with_players(vec![
        PlayerView::new(1, Uuid::from_u128(1), "Alice", Vec3::ZERO),
        PlayerView::new(2, Uuid::from_u128(2), "Bob", Vec3::new(3.0, 0.0, 0.0)),
    ])
}

fn console() -> CommandSource {
    CommandSource::console(LevelId::OVERWORLD, Vec3::ZERO)
}

#[test]
fn snbt_and_json_forms() {
    assert_eq!(
        component("\"hello world\"").raw(),
        TextComponent::text("hello world")
    );
    assert_eq!(
        component("'hello world'").raw(),
        TextComponent::text("hello world")
    );
    assert_eq!(component("hello").raw(), TextComponent::text("hello"));
    let styled = component("{text:\"hi\",color:red,bold:true}").raw();
    assert_eq!(
        styled,
        TextComponent::text("hi")
            .color(TextColor::Named(NamedColor::Red))
            .bold_for_test()
    );
    let json = component(r#"{"text":"hi","color":"red","bold":true}"#).raw();
    assert_eq!(json, styled);
    let list = component("[\"a\",{text:\"b\"}]").raw();
    assert_eq!(list.to_plain_string(), "ab");
    let translated = component("{translate:\"chat.type.text\",with:[\"A\",1,{text:\"B\"}]}").raw();
    let Content::Translatable { key, args, .. } = &translated.content else {
        panic!("{translated:?}")
    };
    assert_eq!(key, "chat.type.text");
    assert_eq!(args.len(), 3);
    assert_eq!(args[1], TextComponent::text("1").into());
    let clickable = component(
        "{text:\"x\",click_event:{action:\"suggest_command\",command:\"/help\"},extra:[\"y\"]}",
    )
    .raw();
    assert_eq!(
        clickable.style.click_event,
        Some(ClickEvent::SuggestCommand("/help".into()))
    );
    assert_eq!(clickable.extra, [TextComponent::text("y")]);
    let typed = component("{type:\"text\",text:\"t\"}").raw();
    assert_eq!(typed, TextComponent::text("t"));
    for example in ArgumentType::<CommandSource>::examples(&ComponentArgument) {
        component(&example);
    }
}

trait BoldForTest {
    fn bold_for_test(self) -> Self;
}

impl BoldForTest for TextComponent {
    fn bold_for_test(mut self) -> Self {
        self.style.bold = Some(true);
        self
    }
}

#[test]
fn invalid_components() {
    let cases = [
        "[]",
        "1",
        "{}",
        "{text:\"a\",extra:[]}",
        "{type:\"nope\",text:\"a\"}",
        "{selector:\"@q\"}",
        "{selector:\"@a extra\"}",
        "{text:\"a\",color:\"nocolor\"}",
    ];
    for input in cases {
        let (key, args, cursor) = failure(&ComponentArgument, input);
        assert_eq!(key, "argument.component.invalid", "{input}");
        assert_eq!(args.len(), 1, "{input}");
        assert_eq!(cursor, Some(0), "{input}");
    }
    let (_, args, _) = failure(&ComponentArgument, "{selector:\"@q\"}");
    assert!(
        args[0].starts_with("Invalid selector component: @q: "),
        "{args:?}"
    );
    // SNBT errors keep their own keys and positions.
    let (key, _, cursor) = failure(&ComponentArgument, "\"abc");
    assert_eq!(
        (key.as_str(), cursor),
        ("snbt.parser.invalid_string_contents", Some(4))
    );
    let (key, args, cursor) = failure(&ComponentArgument, "{text:\"a\"");
    assert_eq!(
        (key.as_str(), cursor),
        ("argument.literal.incorrect", Some(9))
    );
    assert_eq!(args, [","]);
}

#[test]
fn the_component_ends_where_the_snbt_value_ends() {
    let (_, cursor) = parse_with(&ComponentArgument, &console(), "\"a\" rest").unwrap();
    assert_eq!(cursor, 3);
}

#[test]
fn selectors_resolve_to_names() {
    let world = world();
    let parsed = component("[\"Hi \",{selector:\"@a\"},\"!\"]");
    assert_eq!(parsed.raw().to_plain_string(), "Hi @a!");
    let resolved = parsed.resolve(&console(), &world).unwrap();
    assert_eq!(resolved.to_plain_string(), "Hi Alice, Bob!");
    let custom = component("{selector:\"@a\",separator:\" & \",color:gold}");
    let resolved = custom.resolve(&console(), &world).unwrap();
    assert_eq!(resolved.to_plain_string(), "Alice & Bob");
    assert_eq!(
        resolved.style.color,
        Some(TextColor::Named(NamedColor::Gold))
    );
    let none = component("{selector:\"@a[name=Zed]\"}");
    assert_eq!(
        none.resolve(&console(), &world).unwrap().to_plain_string(),
        ""
    );
    // Selector contents need the selector permission when resolved.
    let error = parsed
        .resolve(&player_source(0, Vec3::ZERO), &world)
        .unwrap_err();
    assert_eq!(
        error.error_type().translation_key(),
        "argument.entity.selector.not_allowed"
    );
    // Unresolvable contents become empty text.
    let score = component("{score:{name:\"x\",objective:\"y\"},extra:[\"z\"]}");
    assert_eq!(
        score.resolve(&console(), &world).unwrap().to_plain_string(),
        "z"
    );
}

#[test]
fn a_wildcard_score_resolves_for_the_recipient() {
    use plank_game::scoreboard::{NumberFormat, Objective, RenderType};

    let mut world = world();
    world.scoreboard.add_objective(Objective {
        name: "points".to_owned(),
        criteria: "dummy".to_owned(),
        display_name: TextComponent::text("points"),
        render_type: RenderType::Integer,
        display_auto_update: false,
        number_format: None,
    });
    world.scoreboard.set_score("points", "Alice", 7);
    world.scoreboard.set_score("points", "Bob", 3);
    let wildcard = component("{score:{name:\"*\",objective:\"points\"}}");
    assert_eq!(
        wildcard
            .resolve_for(&console(), &world, Some("Alice"))
            .unwrap()
            .to_plain_string(),
        "7"
    );
    assert_eq!(
        wildcard
            .resolve_for(&console(), &world, Some("Bob"))
            .unwrap()
            .to_plain_string(),
        "3"
    );
    // Without a resolving entity the wildcard stays unresolved.
    assert_eq!(
        wildcard
            .resolve(&console(), &world)
            .unwrap()
            .to_plain_string(),
        ""
    );
    // A named holder keeps its own score.
    let named = component("{score:{name:\"Bob\",objective:\"points\"}}");
    assert_eq!(
        named.resolve(&console(), &world).unwrap().to_plain_string(),
        "3"
    );
    // The objective's number format styles the value; a score's own format wins.
    world
        .scoreboard
        .objective_mut("points")
        .unwrap()
        .number_format = Some(NumberFormat::Fixed(TextComponent::text("many")));
    assert_eq!(
        named.resolve(&console(), &world).unwrap().to_plain_string(),
        "many"
    );
    world
        .scoreboard
        .score_mut("points", "Bob")
        .unwrap()
        .number_format = Some(NumberFormat::Styled(Style {
        color: Some(TextColor::Named(NamedColor::Red)),
        ..Style::default()
    }));
    assert_eq!(
        named.resolve(&console(), &world).unwrap().style.color,
        Some(TextColor::Named(NamedColor::Red))
    );
}

#[test]
fn styles() {
    let style = value::<Style, _>(&StyleArgument, "{bold: true, color: 'red'}");
    assert_eq!(style.bold, Some(true));
    assert_eq!(style.color, Some(TextColor::Named(NamedColor::Red)));
    assert_eq!(value::<Style, _>(&StyleArgument, "{}"), Style::default());
    let (key, _, cursor) = failure(&StyleArgument, "\"x\"");
    assert_eq!((key.as_str(), cursor), ("argument.style.invalid", Some(0)));
    for example in ArgumentType::<CommandSource>::examples(&StyleArgument) {
        value::<Style, _>(&StyleArgument, &example);
    }
}

#[test]
fn suggestions_come_from_the_grammar() {
    let builder = SuggestionsBuilder::new("{text:\"a\"", 0);
    let texts: Vec<String> = snbt_suggestions(&builder)
        .list()
        .iter()
        .map(|s| s.text().to_owned())
        .collect();
    assert!(
        texts.contains(&"}".to_owned()) && texts.contains(&",".to_owned()),
        "{texts:?}"
    );
}

#[test]
fn score_nbt_keybind_and_object_contents() {
    use std::collections::BTreeMap;

    use plank_types::Identifier;
    use plank_types::text::{Content, ObjectInfo};

    use super::super::world::TestWorld;

    let mut scored = world();
    scored.formatted_scores = BTreeMap::from([(
        ("coins".to_owned(), "Alice".to_owned()),
        TextComponent::text("12"),
    )]);
    scored.storage_data = BTreeMap::from([(
        "m:ui".to_owned(),
        plank_nbt::Compound::new().with("msg", "hi").with(
            "styled",
            plank_nbt::Tag::Compound(plank_nbt::Compound::new().with("text", "yo")),
        ),
    )]);
    scored.players[0].nbt = Some(plank_nbt::Compound::new().with("greeting", "hello"));

    // Keybind and object contents are valid components now.
    let keybind = component("{keybind:\"key.jump\"}");
    assert_eq!(
        keybind.raw().content,
        Content::Keybind("key.jump".to_owned())
    );
    let atlas = component("{object:\"atlas\",sprite:\"minecraft:stone\"}");
    assert!(matches!(
        atlas.raw().content,
        Content::Object(ref object) if object.info == ObjectInfo::Atlas { atlas: Identifier::parse("minecraft:blocks").unwrap(), sprite: Identifier::parse("minecraft:stone").unwrap() }
    ));
    let head = component("{object:\"player\",player:\"Steve\"}");
    assert!(matches!(
        head.raw().content,
        Content::Object(ref object) if matches!(object.info, ObjectInfo::Player { .. })
    ));

    // Score contents read the formatted score of the named holder.
    let by_name = component("{score:{name:\"Alice\",objective:\"coins\"}}");
    assert_eq!(
        by_name
            .resolve(&console(), &scored)
            .unwrap()
            .to_plain_string(),
        "12"
    );
    let by_self = component("{score:{name:\"@s\",objective:\"coins\"}}");
    let alice = player_source(2, Vec3::ZERO);
    assert_eq!(
        by_self.resolve(&alice, &scored).unwrap().to_plain_string(),
        "12"
    );
    // A selector matching several entities is an error, as vanilla's is.
    let many = component("{score:{name:\"@a\",objective:\"coins\"}}");
    let error = many.resolve(&console(), &scored).unwrap_err();
    assert_eq!(
        error.error_type().translation_key(),
        "argument.entity.toomany"
    );
    // A missing objective or score is empty text.
    let missing = component("{score:{name:\"Alice\",objective:\"nope\"}}");
    assert_eq!(
        missing
            .resolve(&console(), &scored)
            .unwrap()
            .to_plain_string(),
        ""
    );

    // NBT contents read storage and the source entity, quoted like vanilla's visitor.
    let stored = component("{nbt:\"msg\",storage:\"m:ui\"}");
    assert_eq!(
        stored
            .resolve(&console(), &scored)
            .unwrap()
            .to_plain_string(),
        "\"hi\""
    );
    let interpreted = component("{nbt:\"styled\",storage:\"m:ui\",interpret:true}");
    assert_eq!(
        interpreted
            .resolve(&console(), &scored)
            .unwrap()
            .to_plain_string(),
        "yo"
    );
    let from_entity = component("{nbt:\"greeting\",entity:\"@s\"}");
    assert_eq!(
        from_entity
            .resolve(&alice, &scored)
            .unwrap()
            .to_plain_string(),
        "\"hello\""
    );
    // `interpret` and `plain` together are rejected at parse time.
    let (key, _, _) = failure(
        &ComponentArgument,
        "{nbt:\"greeting\",entity:\"@s\",interpret:true,plain:true}",
    );
    assert_eq!(key, "argument.component.invalid");
    let _ = Identifier::parse("minecraft:blocks").unwrap();
}

/// A block source reads the block entity's compound at the coordinates the same way
/// the storage and entity sources do (the visitor's quoting, `interpret` parsing).
#[test]
fn nbt_block_contents_read_the_block_entity() {
    use std::collections::BTreeMap;

    let mut scored = world();
    scored.block_data = BTreeMap::from([(
        (5, 64, 5),
        plank_nbt::Compound::new().with("msg", "hi").with(
            "styled",
            plank_nbt::Tag::Compound(plank_nbt::Compound::new().with("text", "yo")),
        ),
    )]);
    let from_block = component("{nbt:\"msg\",block:\"5 64 5\"}");
    assert_eq!(
        from_block
            .resolve(&console(), &scored)
            .unwrap()
            .to_plain_string(),
        "\"hi\""
    );
    let block_interpreted = component("{nbt:\"styled\",block:\"5 64 5\",interpret:true}");
    assert_eq!(
        block_interpreted
            .resolve(&console(), &scored)
            .unwrap()
            .to_plain_string(),
        "yo"
    );
    let from_nowhere = component("{nbt:\"msg\",block:\"6 64 5\"}");
    assert_eq!(
        from_nowhere
            .resolve(&console(), &scored)
            .unwrap()
            .to_plain_string(),
        ""
    );
}

#[test]
fn wire_names() {
    let wire = ArgumentType::<CommandSource>::wire(&ComponentArgument).unwrap();
    assert_eq!(wire.parser, "minecraft:component");
    assert_eq!(parser_id(&wire.parser), parser_id("minecraft:component"));
    let wire = ArgumentType::<CommandSource>::wire(&StyleArgument).unwrap();
    assert_eq!(wire.parser, "minecraft:style");
    assert_eq!(parser_id(&wire.parser), parser_id("minecraft:style"));
}
