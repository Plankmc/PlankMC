//! `/fetchprofile name|id|entity ...` (level 2; vanilla
//! `FetchProfileCommand`): resolves a profile and reports it with
//! copy-to-clipboard and run-command click actions. The name and id lookups
//! run on a worker thread (never the game thread) through the profile
//! resolver port; the entity form reads an avatar's profile at once. Every
//! form returns 1, sends its feedback to the source only, and reports a
//! failed lookup or serialization as a failure message.

use std::sync::Arc;

use plank_brigadier::arguments::greedy_string;
use plank_brigadier::{Requirement, argument, literal};
use plank_game::entity::static_entity::StaticEntity;
use plank_items::codec::Codec;
use plank_items::ops::NbtOps;
use plank_ports::{ConnectionId, IoCompletion, ProfileLookup, ResolvedProfile};
use plank_types::text::{
    ClickEvent, Content, NamedColor, ObjectContent, ObjectInfo, TextColor, TranslationArg,
};
use plank_types::{GameProfile, ProfileBody, ResolvableProfile, SkinPatch, TextComponent};
use uuid::Uuid;

use super::admin_common::tr;
use crate::game::ServerState;
use crate::game::commands::arguments::world::CommandWorld;
use crate::game::commands::arguments::{EntityArgument, EntitySelector, UuidArgument};
use crate::game::commands::world_impl::StateWorld;
use crate::game::commands::{
    BuilderExt, CommandOutcome, CommandRegistry, CommandResult, Context, Exec, Feedback,
    command_error_key_with,
};
use crate::game::entities::SelectorTarget;

/// `Commands.LEVEL_GAMEMASTERS`.
const LEVEL: u8 = 2;

pub(super) fn register(registry: &mut CommandRegistry) {
    let by_name = literal("name").then(argument("name", greedy_string()).runs(
        registry,
        |context, exec| {
            let name = context.argument::<String>("name")?.clone();
            Ok(resolve(
                exec,
                ProfileQuery::ByName(name.clone()),
                "commands.fetchprofile.name.success",
                "commands.fetchprofile.name.failure",
                TextComponent::text(name),
            ))
        },
    ));
    let by_id = literal("id").then(
        argument("id", UuidArgument).runs(registry, |context, exec| {
            let id = *context.argument::<Uuid>("id")?;
            Ok(resolve(
                exec,
                ProfileQuery::ById(id),
                "commands.fetchprofile.id.success",
                "commands.fetchprofile.id.failure",
                TextComponent::text(id.to_string()),
            ))
        }),
    );
    let by_entity = literal("entity")
        .then(argument("entity", EntityArgument::entity()).runs(registry, print_for_entity));
    registry.register(
        literal("fetchprofile")
            .requires(Requirement::Level(LEVEL))
            .then(by_name)
            .then(by_id)
            .then(by_entity),
    );
}

/// What an off-thread lookup asks the resolver.
#[derive(Debug, Clone)]
enum ProfileQuery {
    ByName(String),
    ById(Uuid),
}

impl ProfileQuery {
    fn fetch(&self, resolver: &dyn ProfileLookup) -> Option<ResolvedProfile> {
        match self {
            Self::ByName(name) => resolver.fetch_by_name(name),
            Self::ById(id) => resolver.fetch_by_id(*id),
        }
    }
}

/// `resolveName` / `resolveId`: the lookup runs on its own thread and the
/// answer comes back through the io sink as a pending completion; the
/// command returns 1 at once.
fn resolve(
    exec: &mut Exec<'_>,
    query: ProfileQuery,
    success_key: &'static str,
    failure_key: &'static str,
    argument: TextComponent,
) -> CommandResult {
    let Some(sink) = exec.state().io_sink.clone() else {
        // No loop to complete through (an embedding without one): the lookup
        // cannot run, which is the failure the source would hear anyway.
        exec.failure(TextComponent::translatable_with(
            failure_key,
            vec![TranslationArg::Component(argument)],
        ));
        return 1.into();
    };
    let result = exec.pending(move |exec, completion| {
        let profile = completion
            .downcast::<Option<ResolvedProfile>>()
            .map_or(None, |boxed| *boxed);
        match profile {
            Some(found) => {
                report(exec, success_key, &argument, &resolved_profile(&found));
            }
            None => {
                exec.failure(TextComponent::translatable_with(
                    failure_key,
                    vec![TranslationArg::Component(argument)],
                ));
            }
        }
        Ok(1.into())
    });
    if let CommandResult::Pending(token) = result {
        let resolver = Arc::clone(&exec.state().ports.profile_resolver);
        let err_sink = Arc::clone(&sink);
        let spawned = std::thread::Builder::new()
            .name("plank-fetchprofile".to_owned())
            .spawn(move || {
                let found = query.fetch(resolver.as_ref());
                sink.complete(IoCompletion::ProfileFetched {
                    token: token.0,
                    result: found,
                });
            });
        if spawned.is_err() {
            err_sink.complete(IoCompletion::ProfileFetched {
                token: token.0,
                result: None,
            });
        }
    }
    result
}

/// `printForEntity`: an avatar's profile at once, or the no-profile error.
fn print_for_entity(context: &Context, exec: &mut Exec<'_>) -> CommandOutcome {
    let selector = context.argument::<EntitySelector>("entity")?.clone();
    let source = exec.source().clone();
    let (target, display) = {
        let state = exec.state();
        let entities = state.command_entities();
        let target = selector.target(&source, &StateWorld::new(state), &entities)?;
        let display = target.display_name().clone();
        (target, display)
    };
    let profile = match &target {
        SelectorTarget::Player(player) => {
            let state = exec.state();
            state
                .players
                .get(&player.connection)
                .map_or_else(empty_profile, |p| resolved_game_profile(p.game_profile()))
        }
        SelectorTarget::Entity(entity) if entity.type_id.as_str() == "minecraft:mannequin" => {
            mannequin_profile(exec, entity)
        }
        SelectorTarget::Entity(_) => {
            return Err(command_error_key_with(
                "commands.fetchprofile.no_profile",
                vec![TranslationArg::Component(display)],
            ));
        }
    };
    report(
        exec,
        "commands.fetchprofile.entity.success",
        &display,
        &profile,
    );
    Ok(1.into())
}

/// A mannequin's stored profile (`Mannequin.getProfile`), the empty static
/// profile when it has none.
fn mannequin_profile(
    exec: &mut Exec<'_>,
    entity: &crate::game::entities::EntityTargetView,
) -> ResolvableProfile {
    crate::game::commands::level_change::with_level(exec, entity.level, |exec| {
        let state = exec.state();
        let Some(record) = state.block_changes.context.entities.get(entity.id) else {
            return empty_profile();
        };
        let plank_game::entity::EntityKind::Static(stored) = &record.kind else {
            return empty_profile();
        };
        stored_profile(stored)
    })
}

/// The `profile` of a stored mannequin, the empty static profile when it has none.
fn stored_profile(stored: &StaticEntity) -> ResolvableProfile {
    stored
        .raw
        .get("profile")
        .and_then(|tag| ResolvableProfile::decode(&NbtOps, tag).ok())
        .unwrap_or_else(empty_profile)
}

/// `FetchProfileCommand.printForAvatar` for pick block with data.
impl ServerState {
    /// Sends `to` the profile of the player on `avatar`.
    pub(in crate::game) fn print_player_profile(&mut self, to: ConnectionId, avatar: ConnectionId) {
        let Some(source) = self.player_source(avatar) else {
            return;
        };
        let Some(player) = self.players.get(&avatar) else {
            return;
        };
        let profile = resolved_game_profile(player.game_profile());
        self.send_avatar_profile(to, &source.display_name, &profile);
    }

    /// Sends `to` the profile of the entity `id` when it is a mannequin.
    pub(in crate::game) fn print_mannequin_profile(&mut self, to: ConnectionId, id: i32) {
        let Some(record) = self.block_changes.context.entities.get(id) else {
            return;
        };
        let plank_game::entity::EntityKind::Static(stored) = &record.kind else {
            return;
        };
        if stored.type_name() != Some("minecraft:mannequin") {
            return;
        }
        let profile = stored_profile(stored);
        let Some(display) = self.entity_display_name(id) else {
            return;
        };
        self.send_avatar_profile(to, &display, &profile);
    }

    fn send_avatar_profile(
        &mut self,
        to: ConnectionId,
        display: &TextComponent,
        profile: &ResolvableProfile,
    ) {
        let Some(source) = self.player_source(to) else {
            return;
        };
        let feedback =
            match profile_message("commands.fetchprofile.entity.success", display, profile) {
                Ok(message) => Feedback::Success {
                    message,
                    broadcast: false,
                },
                Err(error) => Feedback::Failure(serialize_message(&error)),
            };
        self.deliver_feedback(&source, feedback, &mut String::new());
    }
}

/// `ResolvableProfile.createResolved(gameProfile)`.
fn resolved_game_profile(profile: &GameProfile) -> ResolvableProfile {
    ResolvableProfile {
        body: ProfileBody::Complete(profile.clone()),
        skin: SkinPatch::default(),
    }
}

/// `createResolved` of a looked-up profile.
fn resolved_profile(found: &ResolvedProfile) -> ResolvableProfile {
    resolved_game_profile(&GameProfile {
        id: found.id,
        name: found.name.clone(),
        properties: found.properties.clone(),
    })
}

/// `reportResolvedProfile`: the success message, or the serialization failure.
fn report(
    exec: &mut Exec<'_>,
    message_key: &str,
    argument: &TextComponent,
    profile: &ResolvableProfile,
) {
    match profile_message(message_key, argument, profile) {
        Ok(message) => exec.success(message, false),
        Err(error) => serialize_failure(exec, &error),
    }
}

/// The success message with its four click actions, or why the profile cannot be written.
fn profile_message(
    message_key: &str,
    argument: &TextComponent,
    profile: &ResolvableProfile,
) -> Result<TextComponent, String> {
    let encoded_profile = plank_nbt::snbt::tag_to_string(
        &profile.encode(&NbtOps).map_err(|error| error.to_string())?,
    );
    let mut head = TextComponent::text("");
    head.content = Content::Object(Box::new(ObjectContent {
        info: ObjectInfo::Player {
            player: profile.clone(),
            hat: true,
        },
        fallback: None,
    }));
    let encoded_component = plank_nbt::snbt::tag_to_string(&plank_protocol::text::to_nbt(&head));
    let actions = [
        TextComponent::translatable("commands.fetchprofile.copy_component", Vec::new())
            .click(ClickEvent::CopyToClipboard(encoded_profile.clone())),
        TextComponent::translatable("commands.fetchprofile.give_item", Vec::new()).click(
            ClickEvent::RunCommand(format!(
                "give @s minecraft:player_head[profile={encoded_profile}]"
            )),
        ),
        TextComponent::translatable("commands.fetchprofile.summon_mannequin", Vec::new()).click(
            ClickEvent::RunCommand(format!(
                "summon minecraft:mannequin ~ ~ ~ {{profile:{encoded_profile}}}"
            )),
        ),
        TextComponent::translatable_with(
            "commands.fetchprofile.copy_text",
            vec![TranslationArg::Component(
                head.color(TextColor::Named(NamedColor::White)),
            )],
        )
        .click(ClickEvent::CopyToClipboard(encoded_component)),
    ];
    let mut clickable = TextComponent::text("");
    for (i, action) in actions.into_iter().enumerate() {
        if i > 0 {
            clickable = clickable.append(TextComponent::text(" "));
        }
        clickable = clickable.append(TextComponent::translatable_with(
            "chat.square_brackets",
            vec![TranslationArg::Component(
                action.color(TextColor::Named(NamedColor::Green)),
            )],
        ));
    }
    Ok(TextComponent::translatable_with(
        message_key,
        vec![
            TranslationArg::Component(argument.clone()),
            TranslationArg::Component(clickable),
        ],
    ))
}

/// The `commands.fetchprofile.failed_to_serialize` failure.
fn serialize_failure(exec: &mut Exec<'_>, message: &str) {
    exec.failure(serialize_message(message));
}

fn serialize_message(message: &str) -> TextComponent {
    TextComponent::translatable_with(
        "commands.fetchprofile.failed_to_serialize",
        vec![TranslationArg::Component(TextComponent::text(
            message.to_owned(),
        ))],
    )
}

/// The empty static profile (`ResolvableProfile.Static.EMPTY`).
fn empty_profile() -> ResolvableProfile {
    ResolvableProfile {
        body: ProfileBody::Partial {
            name: None,
            id: None,
            properties: Vec::new(),
        },
        skin: SkinPatch::default(),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use plank_ports::{IoCompletionSink, ProfileLookup, ResolvedProfile};
    use plank_protocol::packets::play::SystemChat;
    use plank_types::ProfileProperty;
    use uuid::Uuid;

    use super::super::kill::tests::{decoded, two};
    use super::super::setblock::test_support::{args, key, server};

    type TestServer = super::super::setblock::test_support::Server;

    /// A stand-in resolver: one known name and id, nothing else.
    struct FakeResolver;

    impl ProfileLookup for FakeResolver {
        fn fetch_by_name(&self, name: &str) -> Option<ResolvedProfile> {
            (name == "Notch").then(found)
        }

        fn fetch_by_id(&self, id: Uuid) -> Option<ResolvedProfile> {
            (id == found().id).then(found)
        }
    }

    fn found() -> ResolvedProfile {
        ResolvedProfile {
            id: Uuid::parse_str("069a79f4-44e9-4726-a5be-fca90e38aaf5").unwrap(),
            name: "Notch".to_owned(),
            properties: vec![ProfileProperty {
                name: "textures".to_owned(),
                value: "dGV4dHVyZXM=".to_owned(),
                signature: Some("c2ln".to_owned()),
            }],
        }
    }

    /// A sink that records completions for the test to deliver.
    #[derive(Default)]
    struct RecordingSink {
        completions: RecordedFetches,
    }

    type RecordedFetches = Arc<Mutex<Vec<(u64, Option<ResolvedProfile>)>>>;

    impl IoCompletionSink for RecordingSink {
        fn complete(&self, completion: plank_ports::IoCompletion) {
            if let plank_ports::IoCompletion::ProfileFetched { token, result } = completion {
                self.completions.lock().unwrap().push((token, result));
            }
        }
    }

    fn install(server: &mut TestServer) -> Arc<RecordingSink> {
        let sink = Arc::new(RecordingSink::default());
        server.state.ports.profile_resolver = Arc::new(FakeResolver);
        server.state.io_sink = Some(sink.clone());
        sink
    }

    /// Delivers recorded completions to the game until `arrived` holds.
    fn pump_fetches(server: &mut TestServer, sink: &Arc<RecordingSink>) {
        for _ in 0..200 {
            let mut done = sink.completions.lock().unwrap();
            if !done.is_empty() {
                let (token, result) = done.remove(0);
                drop(done);
                server.state.handle(
                    crate::game::Inbound::Io(plank_ports::IoCompletion::ProfileFetched {
                        token,
                        result,
                    }),
                    std::time::Instant::now(),
                );
                return;
            }
            drop(done);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        panic!("the lookup never completed");
    }

    /// Name and id lookups against the stand-in: the success report with its
    /// click actions, and the unknown-name and unknown-id failures.
    #[test]
    fn by_name_and_id() {
        for version in [
            plank_data::GameVersion::V26_3,
            plank_data::GameVersion::V26_4,
        ] {
            plank_data::game_data::with_version(version, || {
                let mut server = server();
                let sink = install(&mut server);

                server.run("fetchprofile name Notch");
                pump_fetches(&mut server, &sink);
                let chats = server.chats();
                assert_eq!(chats.len(), 1, "{version}: {chats:?}");
                assert_eq!(
                    key(&chats[0]),
                    "commands.fetchprofile.name.success",
                    "{version}"
                );
                let rendered = args(&chats[0]);
                assert_eq!(rendered[0], "Notch", "{version}");
                assert!(
                    rendered[1].contains("Copy Component"),
                    "{version}: click actions present: {rendered:?}"
                );

                server.run("fetchprofile name Nobody");
                pump_fetches(&mut server, &sink);
                let chats = server.chats();
                assert_eq!(
                    key(&chats[0]),
                    "commands.fetchprofile.name.failure",
                    "{version}"
                );
                assert_eq!(args(&chats[0]), ["Nobody"], "{version}");

                server.run("fetchprofile id 069a79f4-44e9-4726-a5be-fca90e38aaf5");
                pump_fetches(&mut server, &sink);
                assert_eq!(
                    server.only_key(),
                    "commands.fetchprofile.id.success",
                    "{version}"
                );

                server.run("fetchprofile id 00000000-0000-0000-0000-000000000001");
                pump_fetches(&mut server, &sink);
                let chats = server.chats();
                assert_eq!(
                    key(&chats[0]),
                    "commands.fetchprofile.id.failure",
                    "{version}"
                );
                assert_eq!(
                    args(&chats[0]),
                    ["00000000-0000-0000-0000-000000000001"],
                    "{version}"
                );
            });
        }
    }

    /// The entity form: a player's own profile, and a cow's refusal.
    #[test]
    fn by_entity() {
        let mut server = server();
        server.run("fetchprofile entity @s");
        let chats = server.chats();
        assert_eq!(chats.len(), 1, "{chats:?}");
        assert_eq!(key(&chats[0]), "commands.fetchprofile.entity.success");
        assert!(args(&chats[0])[0].contains("Alex"), "{chats:?}");

        // A mannequin record as a chunk load leaves it (`/summon` refuses
        // mannequins by design D43, so the record is filed directly).
        {
            let type_id = plank_data::entities::entity_type_id("minecraft:mannequin").unwrap();
            let base = plank_game::entity::EntityBase::new(
                999_001,
                0x1234,
                i32::from(type_id),
                plank_types::Vec3::new(0.0, -60.0, 0.0),
                0.6,
                1.8,
            );
            let raw = plank_nbt::Compound::new()
                .with("id", "minecraft:mannequin")
                .with(
                    "profile",
                    plank_nbt::Compound::new()
                        .with("name", "Alex")
                        .with("id", vec![1, 2, 3, 4]),
                );
            server
                .state
                .block_changes
                .context
                .entities
                .add(plank_game::entity::Entity {
                    base,
                    kind: plank_game::entity::EntityKind::Static(
                        plank_game::entity::static_entity::StaticEntity { raw },
                    ),
                });
        }
        server.run("fetchprofile entity @e[type=minecraft:mannequin,limit=1]");
        let chats = server.chats();
        assert_eq!(chats.len(), 1, "{chats:?}");
        assert_eq!(key(&chats[0]), "commands.fetchprofile.entity.success");

        server.run("summon minecraft:cow 0 -60 0");
        server.chats();
        server.run("fetchprofile entity @e[type=minecraft:cow,limit=1]");
        let chats = server.chats();
        assert_eq!(chats.len(), 1, "{chats:?}");
        assert_eq!(key(&chats[0]), "commands.fetchprofile.no_profile");
    }

    /// Without level 2 the command is not in the tree.
    #[test]
    fn level_zero_has_no_fetchprofile_command() {
        let (mut server, bravo) = two();
        server.state.player_command(2, "fetchprofile entity @s");
        let chats = decoded::<SystemChat>(&bravo);
        assert_eq!(chats.len(), 1, "{chats:?}");
        assert_eq!(key(&chats[0].content), "command.unknown.command");
    }
}
