//! Implementation of the driving ports, handed to adapters by the composition root.

use std::sync::atomic::Ordering;
use std::sync::{Arc, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

use bytes::Bytes;
use plank_ports::{
    ConfigurationPlan, ConfigurationSource, ConnectionId, GameGateway, JoinRequest, LoginAttempt,
    LoginDecision, LoginGate, Outbound, PacketHold, RconGateway, ServerStatus, SpawnGate,
    SpawnRequest, StatusProvider,
};
use plank_protocol::encode_packet;
use plank_protocol::packets::play;
use plank_types::{GameProfile, TextComponent};

use crate::configuration::build_plan;
use crate::{AppPorts, Inbound, ServerSettings, SharedState};

/// The application as seen by adapters. Cheap to clone; queueing a packet never blocks
/// the caller (a join waits once for a network credit).
#[derive(Clone)]
pub struct Frontend {
    settings: Arc<ServerSettings>,
    shared: Arc<SharedState>,
    inbox: flume::Sender<Inbound>,
    /// Network credits: one must be taken before a packet or a join is queued (see
    /// [`crate::GameInbox`]); the game loop hands each back as it receives the message.
    credit_rx: flume::Receiver<()>,
    plan: Arc<ConfigurationPlan>,
    /// The auth adapters (the profile-key set feeds the secure-chat status flag).
    ports: AppPorts,
    /// `SplitMix64` state for the status sample's window offset and shuffle (vanilla draws
    /// both from the server random).
    sample_seed: Arc<std::sync::atomic::AtomicU64>,
}

impl Frontend {
    pub(crate) fn new(
        settings: Arc<ServerSettings>,
        shared: Arc<SharedState>,
        inbox: flume::Sender<Inbound>,
        credit_rx: flume::Receiver<()>,
        ports: AppPorts,
    ) -> Self {
        // Every packet in the plan is built from generated data and bounded strings; failure
        // would be a bug in code generation, not a runtime condition.
        let plan = build_plan(
            &settings.brand,
            settings.game_version,
            settings.resource_pack.as_ref(),
            settings.bug_report_link.as_deref(),
        )
        .unwrap_or_else(|e| panic!("cannot encode the configuration plan: {e}"));
        Self {
            settings,
            shared,
            inbox,
            credit_rx,
            plan: Arc::new(plan),
            ports,
            sample_seed: Arc::new(std::sync::atomic::AtomicU64::new(
                u64::try_from(now_ms())
                    .unwrap_or(0)
                    .wrapping_mul(0x9E37_79B9_7F4A_7C15)
                    .wrapping_add(0x2545_F491_4F6C_DD1D),
            )),
        }
    }

    /// Whether the server is stopping (no new player may enter, G12).
    fn stopping(&self) -> bool {
        self.shared.stopping.load(Ordering::SeqCst)
    }

    /// The admin lists as last published by the game thread.
    fn admin(&self) -> Arc<crate::admin::AdminSnapshot> {
        Arc::clone(
            &self
                .shared
                .admin
                .read()
                .unwrap_or_else(PoisonError::into_inner),
        )
    }

    fn online_players(&self) -> Vec<(String, uuid::Uuid, bool)> {
        self.shared
            .players
            .lock()
            .map_or_default(|players| players.clone())
    }

    /// The next `SplitMix64` value for the status sample.
    fn next_sample_random(&self) -> u64 {
        let state = self
            .sample_seed
            .fetch_add(0x9E37_79B9_7F4A_7C15, Ordering::Relaxed)
            .wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
}

/// Vanilla's anonymous profile for a player whose client turned listing off
/// (`MinecraftServer.ANONYMOUS_PLAYER_PROFILE`).
const ANONYMOUS_PLAYER: (&str, uuid::Uuid) = ("Anonymous Player", uuid::Uuid::nil());

/// The server-list sample as vanilla builds it (`MinecraftServer.buildPlayerStatus`):
/// a random contiguous window of at most 12 of the players, each shown by name only when
/// their client allows listing (the anonymous profile otherwise), shuffled.
fn status_sample(
    players: &[(String, uuid::Uuid, bool)],
    next_random: &mut dyn FnMut() -> u64,
) -> Vec<(String, uuid::Uuid)> {
    let sample_size = players.len().min(12);
    if sample_size == 0 {
        return Vec::new();
    }
    let window = players.len() - sample_size;
    let offset = if window == 0 {
        0
    } else {
        usize::try_from(next_random() % (u64::try_from(window).unwrap_or(1) + 1)).unwrap_or(0)
    };
    let mut sample: Vec<(String, uuid::Uuid)> = players[offset..offset + sample_size]
        .iter()
        .map(|(name, id, allows)| {
            if *allows {
                (name.clone(), *id)
            } else {
                (ANONYMOUS_PLAYER.0.to_owned(), ANONYMOUS_PLAYER.1)
            }
        })
        .collect();
    // Fisher-Yates shuffle with the same draws.
    for i in (1..sample.len()).rev() {
        let j = usize::try_from(next_random() % (u64::try_from(i).unwrap_or(1) + 1)).unwrap_or(0);
        sample.swap(i, j);
    }
    sample
}

impl StatusProvider for Frontend {
    fn status(&self) -> ServerStatus {
        let players = self.online_players();
        ServerStatus {
            version_name: self.settings.game_version.release_name().to_owned(),
            protocol: self.settings.game_version.protocol(),
            max_players: i32::try_from(self.settings.max_players).unwrap_or(i32::MAX),
            online_players: i32::try_from(players.len()).unwrap_or(i32::MAX),
            // Vanilla samples at most 12 players, honours each client's listing choice,
            // and lists nobody at all when `hide-online-players` is on.
            sample: if self.settings.hide_online_players {
                Vec::new()
            } else {
                let mut random = || self.next_sample_random();
                status_sample(&players, &mut random)
            },
            description: self.settings.motd.clone(),
            favicon: self.settings.favicon.clone(),
            enforces_secure_chat: self.settings.enforce_secure_profile
                && self.settings.proxy_online_mode
                && self.ports.profile_keys.available(),
            contact: if self.settings.game_version == plank_data::GameVersion::V26_4 {
                self.settings.status_contact_details.clone()
            } else {
                None
            },
        }
    }
}

impl LoginGate for Frontend {
    fn online_mode(&self) -> bool {
        self.settings.online_mode
    }

    fn proxy_online_mode(&self) -> bool {
        self.settings.proxy_online_mode
    }

    fn login(&self, attempt: LoginAttempt<'_>) -> LoginDecision {
        if self.stopping() {
            return LoginDecision::Reject(server_shutdown());
        }
        // Since M5 the hello name is validated in `plank-net` (Paper's rules), so the app takes
        // the profile the network adapter produced.
        let profile = attempt
            .profile
            .unwrap_or_else(|| GameProfile::offline(attempt.name));
        // ADR 0022: `player.pre_login`, where Paper fires `AsyncPlayerPreLoginEvent` (after
        // authentication, before the admin lists).
        let decision = self.ports.hooks.ask(|hooks| {
            let event = plank_game::hooks::PreLogin {
                name: profile.name.clone(),
                uuid: profile.id.as_u128(),
                address: attempt.address.ip(),
            };
            hooks.pre_login(&event)
        });
        match decision {
            plank_game::hooks::Decision::Allow => {}
            plank_game::hooks::Decision::Cancel => {
                return LoginDecision::Reject(TextComponent::text(""));
            }
            plank_game::hooks::Decision::Modify(reason) => return LoginDecision::Reject(reason),
        }
        // M6 D12: ban, whitelist, IP ban, full, in vanilla's order (the game thread checks
        // again when the player joins). The address is the forwarded one behind a proxy.
        let online = self.online_players().len();
        match self.admin().check_login(
            &profile,
            Some(attempt.address.ip()),
            online,
            self.settings.max_players,
            now_ms(),
        ) {
            Some(reason) => LoginDecision::Reject(reason),
            None => LoginDecision::Accept(profile),
        }
    }
}

impl ConfigurationSource for Frontend {
    fn plan(&self) -> Arc<ConfigurationPlan> {
        Arc::clone(&self.plan)
    }
}

impl GameGateway for Frontend {
    fn prepare_spawn(&self, request: SpawnRequest) {
        if self.stopping() {
            // Like a join after the stop: the loop may be shutting down, so the preparation is
            // refused here with the reason a kick at shutdown gives.
            let _ = request.gate.send(SpawnGate::Refused(server_shutdown()));
            return;
        }
        let _ = self.inbox.send(Inbound::PrepareSpawn(request));
    }

    fn join(&self, request: JoinRequest) {
        if self.stopping() {
            // A player who logged in just before the stop finished configuration after it:
            // the game loop may already be in its shutdown sequence, so the join is never
            // forwarded and the connection is closed here, with the same reason a kick at
            // shutdown gives.
            if let Ok(packet) = encode_packet(&play::Disconnect {
                reason: server_shutdown(),
            }) {
                let _ = request.sink.send(Outbound::Packet(Bytes::from(packet)));
            }
            let _ = request.sink.send(Outbound::Close);
            return;
        }
        // Joins are bounded like packets: take a network credit first. This waits
        // (once per connection) until the loop receives a queued network message and
        // hands a credit back; if the loop is gone the credit channel is disconnected
        // and the send below simply goes nowhere.
        let _ = self.credit_rx.recv();
        let _ = self.inbox.send(Inbound::Join(request));
    }

    fn disconnect_duplicates(&self, profile: &GameProfile, gate: flume::Sender<()>) {
        let _ = self.inbox.send(Inbound::DisconnectDuplicates {
            profile: profile.clone(),
            gate,
        });
    }

    fn packet(
        &self,
        connection: ConnectionId,
        packet: play::Serverbound,
    ) -> Result<(), play::Serverbound> {
        self.queue_packet(connection, packet, &mut None)
    }

    fn packet_held(
        &self,
        connection: ConnectionId,
        packet: play::Serverbound,
        hold: PacketHold,
    ) -> Result<(), (play::Serverbound, PacketHold)> {
        let mut hold = Some(hold);
        match self.queue_packet(connection, packet, &mut hold) {
            Ok(()) => Ok(()),
            // The hold is only taken once the packet is queued.
            Err(packet) => match hold {
                Some(hold) => Err((packet, hold)),
                None => Ok(()),
            },
        }
    }

    fn kick(&self, connection: ConnectionId, reason: TextComponent) {
        let _ = self.inbox.send(Inbound::Kick { connection, reason });
    }

    fn leave(&self, connection: ConnectionId) {
        let _ = self.inbox.send(Inbound::Leave { connection });
    }

    fn lost(&self, connection: ConnectionId, reason: String) {
        let _ = self.inbox.send(Inbound::Lost { connection, reason });
    }
}

impl Frontend {
    /// Queues one play packet for the game loop, or hands it back when no network credit is
    /// free. `hold` is taken only when the packet is queued.
    fn queue_packet(
        &self,
        connection: ConnectionId,
        packet: play::Serverbound,
        hold: &mut Option<PacketHold>,
    ) -> Result<(), play::Serverbound> {
        // Take a network credit first: at most a bounded number of packets may be
        // queued ahead of the game thread. Taking one never blocks: with no credit
        // free the packet comes back so the async forwarder can wait and retry.
        // Everything else (storage, console, kicks, leaves) uses the inbox directly
        // and never waits on this.
        if self.credit_rx.try_recv().is_err() {
            return Err(packet);
        }
        let sent = self.shared.packet_holds.queue(hold, || {
            self.inbox
                .send(Inbound::Packet { connection, packet })
                .map_err(Box::new)
        });
        match sent {
            Ok(()) => Ok(()),
            Err(error) => match (*error).into_inner() {
                Inbound::Packet { packet, .. } => Err(packet),
                // The send above only ever queues a packet.
                _ => Ok(()),
            },
        }
    }
}

impl RconGateway for Frontend {
    fn command(&self, id: u64, command: String, reply: flume::Sender<String>) {
        // When the loop is gone the message (and `reply`) is dropped: the RCON client gets an
        // empty answer.
        let _ = self.inbox.send(Inbound::Rcon { id, command, reply });
    }
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

/// Vanilla's reason for players kicked or refused because the server is stopping.
fn server_shutdown() -> TextComponent {
    TextComponent::translatable("multiplayer.disconnect.server_shutdown", vec![])
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use plank_ports::testing::{AlwaysValidKeys, EmptyUserCache, NoKeys};
    use plank_ports::{ClientSink, SinkClosed};
    use plank_protocol::Decode;

    use super::*;

    #[derive(Clone, Default)]
    struct Recorder(Arc<Mutex<Vec<Outbound>>>);

    impl ClientSink for Recorder {
        fn send(&self, message: Outbound) -> Result<(), SinkClosed> {
            self.0.lock().map_err(|_| SinkClosed)?.push(message);
            Ok(())
        }
    }

    fn test_ports() -> AppPorts {
        AppPorts {
            profile_keys: Arc::new(NoKeys),
            user_cache: Arc::new(EmptyUserCache),
            hooks: Arc::new(plank_game::hooks::NoHooks),
            plugins: Arc::new(plank_ports::NoPlugins),
            profile_resolver: Arc::new(plank_ports::NoNetworkProfileLookup),
        }
    }

    /// A credit channel holding `count` credits (and their sender, dropped: credits
    /// are spent by the joins and packets these tests queue, never handed back).
    fn credits(count: usize) -> flume::Receiver<()> {
        let (tx, rx) = flume::bounded(count);
        for _ in 0..count {
            let _ = tx.send(());
        }
        rx
    }

    fn frontend() -> (Frontend, Arc<SharedState>, flume::Receiver<Inbound>) {
        let settings = Arc::new(ServerSettings::default());
        let shared = Arc::new(SharedState::default());
        let (tx, rx) = flume::unbounded();
        (
            Frontend::new(settings, Arc::clone(&shared), tx, credits(64), test_ports()),
            shared,
            rx,
        )
    }

    fn frontend_with(
        settings: ServerSettings,
        ports: AppPorts,
    ) -> (Frontend, flume::Receiver<Inbound>) {
        let shared = Arc::new(SharedState::default());
        let (tx, rx) = flume::unbounded();
        (
            Frontend::new(Arc::new(settings), shared, tx, credits(64), ports),
            rx,
        )
    }

    fn attempt(name: &str) -> LoginAttempt<'_> {
        LoginAttempt {
            name,
            address: "127.0.0.1:25565".parse().unwrap(),
            profile: None,
        }
    }

    fn request(sink: Recorder) -> JoinRequest {
        JoinRequest {
            connection: 7,
            profile: GameProfile::offline("Late"),
            client_info: None,
            latency_ms: 0,
            address: None,
            sink: Box::new(sink),
        }
    }

    /// Vanilla's status sample: at most 12 players, each shown by name only when their
    /// client allows listing (otherwise the anonymous profile), and none at all when
    /// `hide-online-players` is on (the online count still reports the real number).
    #[test]
    fn the_status_sample_honours_listing_choices_and_hide_online_players() {
        let (frontend, shared, _rx) = frontend();
        {
            let mut players = shared.players.lock().unwrap();
            players.push(("Listed".to_owned(), uuid::Uuid::from_u128(1), true));
            players.push(("Hidden".to_owned(), uuid::Uuid::from_u128(2), false));
        }
        let status = frontend.status();
        assert_eq!(status.online_players, 2);
        let mut names: Vec<&str> = status
            .sample
            .iter()
            .map(|(name, _)| name.as_str())
            .collect();
        names.sort_unstable();
        assert_eq!(names, ["Anonymous Player", "Listed"], "{names:?}");
        assert!(
            status
                .sample
                .iter()
                .any(|(name, id)| name == "Anonymous Player" && *id == uuid::Uuid::nil()),
            "a player who turned listing off appears as the anonymous profile"
        );

        let settings = Arc::new(ServerSettings {
            hide_online_players: true,
            ..ServerSettings::default()
        });
        let shared = Arc::new(SharedState::default());
        {
            let mut players = shared.players.lock().unwrap();
            players.push(("Listed".to_owned(), uuid::Uuid::from_u128(1), true));
        }
        let (tx, _rx) = flume::unbounded();
        let frontend = Frontend::new(settings, shared, tx, credits(64), test_ports());
        let status = frontend.status();
        assert_eq!(status.online_players, 1, "the count stays real when hidden");
        assert!(status.sample.is_empty(), "the sample is empty when hidden");
    }

    #[test]
    fn a_packet_without_a_credit_comes_back_instead_of_blocking() {
        // The network forwarder is an async task: queueing a packet must never block
        // its thread. With no credit free the packet is handed back for a later retry.
        let (tx, rx) = flume::unbounded();
        let frontend = Frontend::new(
            Arc::new(ServerSettings::default()),
            Arc::new(SharedState::default()),
            tx,
            credits(1),
            test_ports(),
        );
        let packet = play::Serverbound::Punch(play::Punch);
        assert!(frontend.packet(7, packet.clone()).is_ok());
        assert!(matches!(rx.try_recv(), Ok(Inbound::Packet { .. })));
        assert!(
            matches!(frontend.packet(7, packet), Err(play::Serverbound::Punch(_))),
            "the second packet queued without a credit instead of coming back"
        );
    }

    #[test]
    fn logins_are_rejected_while_stopping() {
        let (frontend, shared, _rx) = frontend();
        assert!(matches!(
            frontend.login(attempt("Steve")),
            LoginDecision::Accept(_)
        ));
        shared.stopping.store(true, Ordering::SeqCst);
        assert_eq!(
            frontend.login(attempt("Steve")),
            LoginDecision::Reject(server_shutdown())
        );
    }

    #[test]
    fn authenticated_profiles_are_kept() {
        let (frontend, _shared, _rx) = frontend();
        let mut profile = GameProfile::offline("Steve");
        profile.id = uuid::Uuid::from_u128(7);
        let login = LoginAttempt {
            profile: Some(profile.clone()),
            ..attempt("Steve")
        };
        assert_eq!(frontend.login(login), LoginDecision::Accept(profile));
    }

    #[test]
    fn logins_are_checked_against_the_published_lists() {
        use plank_ports::{AdminLists, BanInfo, IpBanEntry, NameAndId, PlayerBanEntry};

        use crate::admin::{AdminSnapshot, TimeZone};

        let (frontend, shared, _rx) = frontend();
        let ban = BanInfo {
            created_ms: 0,
            source: "Server".to_owned(),
            expires_ms: None,
            reason: None,
        };
        let lists = AdminLists {
            banned_players: vec![PlayerBanEntry {
                user: NameAndId::of(&GameProfile::offline("Banned")),
                ban: ban.clone(),
            }],
            banned_ips: vec![IpBanEntry {
                ip: "127.0.0.1".to_owned(),
                ban,
            }],
            ..AdminLists::default()
        };
        *shared.admin.write().unwrap() =
            Arc::new(AdminSnapshot::new(lists.clone(), true, TimeZone::UTC));
        let key = |decision: LoginDecision| match decision {
            LoginDecision::Reject(reason) => match reason.content {
                plank_types::text::Content::Translatable { key, .. } => key,
                plank_types::text::Content::Text(text) => text,
                other => panic!("unexpected content {other:?}"),
            },
            LoginDecision::Accept(profile) => format!("accepted {}", profile.name),
        };
        assert_eq!(
            key(frontend.login(attempt("Banned"))),
            "multiplayer.disconnect.banned.reason"
        );
        // The whitelist comes before the IP ban.
        assert_eq!(
            key(frontend.login(attempt("Steve"))),
            "You are not whitelisted on this server!"
        );
        *shared.admin.write().unwrap() = Arc::new(AdminSnapshot::new(lists, false, TimeZone::UTC));
        assert_eq!(
            key(frontend.login(attempt("Steve"))),
            "multiplayer.disconnect.banned_ip.reason"
        );
        let elsewhere = LoginAttempt {
            address: std::net::SocketAddr::from(([10, 0, 0, 1], 25565)),
            ..attempt("Steve")
        };
        assert_eq!(key(frontend.login(elsewhere)), "accepted Steve");
    }

    #[test]
    fn rcon_commands_reach_the_game_loop() {
        let (frontend, _shared, rx) = frontend();
        let (reply, answer) = flume::bounded(1);
        RconGateway::command(&frontend, 9, "list".to_owned(), reply);
        let Ok(Inbound::Rcon { id, command, reply }) = rx.try_recv() else {
            panic!("expected an RCON message");
        };
        assert_eq!((id, command.as_str()), (9, "list"));
        reply.send("ok".to_owned()).unwrap();
        assert_eq!(answer.recv().unwrap(), "ok");
    }

    #[test]
    fn the_app_no_longer_validates_the_hello_name() {
        // Since M5, Paper's `isReasonablePlayerName` check runs on the `hello` name in
        // `plank-net`, and only in proxy online mode. The app must accept whatever profile the
        // login gate produced.
        let (frontend, _shared, _rx) = frontend();
        for name in ["a".repeat(17), "bad name!".to_owned(), String::new()] {
            assert!(
                matches!(frontend.login(attempt(&name)), LoginDecision::Accept(_)),
                "{name:?} reached the app and must not be re-validated"
            );
        }
    }

    #[test]
    fn the_secure_chat_status_flag_needs_keys_and_proxy_online_mode() {
        let ports = |keys: Arc<dyn plank_ports::ProfileKeyAuthority>| AppPorts {
            profile_keys: keys,
            user_cache: Arc::new(EmptyUserCache),
            hooks: Arc::new(plank_game::hooks::NoHooks),
            plugins: Arc::new(plank_ports::NoPlugins),
            profile_resolver: Arc::new(plank_ports::NoNetworkProfileLookup),
        };
        let settings = ServerSettings {
            enforce_secure_profile: true,
            proxy_online_mode: true,
            ..ServerSettings::default()
        };
        let (frontend, _rx) = frontend_with(settings.clone(), ports(Arc::new(AlwaysValidKeys)));
        assert!(frontend.status().enforces_secure_chat);

        let (frontend, _rx) = frontend_with(settings, ports(Arc::new(NoKeys)));
        assert!(!frontend.status().enforces_secure_chat);

        let offline = ServerSettings {
            proxy_online_mode: false,
            ..ServerSettings::default()
        };
        let (frontend, _rx) = frontend_with(offline, ports(Arc::new(AlwaysValidKeys)));
        assert!(!frontend.status().enforces_secure_chat);
    }

    #[test]
    fn joins_while_stopping_are_kicked_and_not_forwarded() {
        let (frontend, shared, rx) = frontend();
        let sink = Recorder::default();
        frontend.join(request(sink.clone()));
        assert!(matches!(rx.try_recv(), Ok(Inbound::Join(_))));
        assert!(sink.0.lock().unwrap().is_empty());

        shared.stopping.store(true, Ordering::SeqCst);
        let sink = Recorder::default();
        frontend.join(request(sink.clone()));
        assert!(
            rx.is_empty(),
            "a join while stopping must not reach the game"
        );
        let sent = sink.0.lock().unwrap().clone();
        assert_eq!(sent.len(), 2);
        let Outbound::Packet(bytes) = &sent[0] else {
            panic!("expected a disconnect packet, got {:?}", sent[0]);
        };
        let mut body: &[u8] = bytes;
        let id = plank_protocol::types::VarInt::decode(&mut body).unwrap();
        assert_eq!(id.0, plank_protocol::ids::play::clientbound::DISCONNECT);
        let expected = encode_packet(&play::Disconnect {
            reason: server_shutdown(),
        })
        .unwrap();
        assert_eq!(bytes.as_ref(), expected.as_slice());
        assert_eq!(sent[1], Outbound::Close);
    }

    /// ADR 0022: `player.pre_login` refuses before the admin lists; a cancel has an empty
    /// reason, a change gives its own.
    #[test]
    fn pre_login_hook_can_refuse() {
        use plank_game::hooks::recording::{Answer, Call, RecordingHooks};
        use plank_game::hooks::{HookId, PreLogin};

        let hooks = Arc::new(RecordingHooks::new());
        let ports = AppPorts {
            hooks: hooks.clone(),
            ..test_ports()
        };
        let (frontend, _rx) = frontend_with(ServerSettings::default(), ports);
        assert!(matches!(
            frontend.login(attempt("Alex")),
            LoginDecision::Accept(_)
        ));
        hooks.answer(HookId::PreLogin, Answer::Cancel);
        assert_eq!(
            frontend.login(attempt("Alex")),
            LoginDecision::Reject(TextComponent::text(""))
        );
        let reason = TextComponent::text("Come back tomorrow");
        hooks.answer(HookId::PreLogin, Answer::Reason(reason.clone()));
        assert_eq!(
            frontend.login(attempt("Alex")),
            LoginDecision::Reject(reason)
        );
        let profile = GameProfile::offline("Alex");
        assert_eq!(
            hooks.calls()[0],
            Call::PreLogin(PreLogin {
                name: "Alex".to_owned(),
                uuid: profile.id.as_u128(),
                address: "127.0.0.1".parse().unwrap(),
            })
        );
    }
}
