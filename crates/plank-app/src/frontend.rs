//! Implementation of the driving ports, handed to adapters by the composition root.

use std::sync::atomic::Ordering;
use std::sync::{Arc, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

use bytes::Bytes;
use plank_data::version;
use plank_ports::{
    ConfigurationPlan, ConfigurationSource, ConnectionId, GameGateway, JoinRequest, LoginAttempt,
    LoginDecision, LoginGate, Outbound, RconGateway, ServerStatus, StatusProvider,
};
use plank_protocol::encode_packet;
use plank_protocol::packets::play;
use plank_types::{GameProfile, TextComponent};

use crate::configuration::build_plan;
use crate::{Inbound, ServerSettings, SharedState};

/// The application as seen by adapters. Cheap to clone; all methods are non-blocking.
#[derive(Clone)]
pub struct Frontend {
    settings: Arc<ServerSettings>,
    shared: Arc<SharedState>,
    inbox: flume::Sender<Inbound>,
    plan: Arc<ConfigurationPlan>,
}

impl Frontend {
    pub(crate) fn new(
        settings: Arc<ServerSettings>,
        shared: Arc<SharedState>,
        inbox: flume::Sender<Inbound>,
    ) -> Self {
        // Every packet in the plan is built from generated data and bounded strings; failure
        // would be a bug in code generation, not a runtime condition.
        let plan = build_plan(&settings.brand)
            .unwrap_or_else(|e| panic!("cannot encode the configuration plan: {e}"));
        Self {
            settings,
            shared,
            inbox,
            plan: Arc::new(plan),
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

    fn online_players(&self) -> Vec<(String, uuid::Uuid)> {
        self.shared
            .players
            .lock()
            .map_or_default(|players| players.clone())
    }
}

impl StatusProvider for Frontend {
    fn status(&self) -> ServerStatus {
        let players = self.online_players();
        ServerStatus {
            version_name: version::NAME.to_owned(),
            protocol: version::PROTOCOL,
            max_players: i32::try_from(self.settings.max_players).unwrap_or(i32::MAX),
            online_players: i32::try_from(players.len()).unwrap_or(i32::MAX),
            // Vanilla samples at most 12 players.
            sample: players.into_iter().take(12).collect(),
            description: self.settings.motd.clone(),
            favicon: self.settings.favicon.clone(),
            enforces_secure_chat: self.settings.enforce_secure_profile && self.settings.online_mode,
        }
    }
}

impl LoginGate for Frontend {
    fn online_mode(&self) -> bool {
        self.settings.online_mode
    }

    fn login(&self, attempt: &LoginAttempt) -> LoginDecision {
        let name = attempt.name.as_str();
        if self.stopping() {
            return LoginDecision::Reject(server_shutdown());
        }
        // Vanilla `StringUtil.isValidPlayerName`: at most 16 chars in the printable ASCII range.
        if name.is_empty() || name.len() > 16 || !name.bytes().all(|b| (33..=126).contains(&b)) {
            return LoginDecision::Reject(TextComponent::translatable(
                "multiplayer.disconnect.invalid_player_data",
                vec![],
            ));
        }
        let profile = attempt
            .profile
            .clone()
            .unwrap_or_else(|| GameProfile::offline(name));
        // M6 D12: ban, whitelist, IP ban, full, in vanilla's order (the game thread checks
        // again when the player joins).
        let online = self.online_players().len();
        match self.admin().check_login(
            &profile,
            Some(attempt.address),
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
        let _ = self.inbox.send(Inbound::Join(request));
    }

    fn packet(&self, connection: ConnectionId, packet: play::Serverbound) {
        let _ = self.inbox.send(Inbound::Packet { connection, packet });
    }

    fn leave(&self, connection: ConnectionId) {
        let _ = self.inbox.send(Inbound::Leave { connection });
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

    fn frontend() -> (Frontend, Arc<SharedState>, flume::Receiver<Inbound>) {
        let settings = Arc::new(ServerSettings::default());
        let shared = Arc::new(SharedState::default());
        let (tx, rx) = flume::unbounded();
        (Frontend::new(settings, Arc::clone(&shared), tx), shared, rx)
    }

    fn request(sink: Recorder) -> JoinRequest {
        JoinRequest {
            connection: 7,
            profile: GameProfile::offline("Late"),
            client_info: None,
            address: None,
            sink: Box::new(sink),
        }
    }

    fn attempt(name: &str) -> LoginAttempt {
        LoginAttempt {
            name: name.to_owned(),
            profile: None,
            address: std::net::Ipv4Addr::LOCALHOST.into(),
        }
    }

    #[test]
    fn logins_are_rejected_while_stopping() {
        let (frontend, shared, _rx) = frontend();
        assert_eq!(
            frontend.login(&attempt("Steve")),
            LoginDecision::Accept(GameProfile::offline("Steve"))
        );
        shared.stopping.store(true, Ordering::SeqCst);
        assert_eq!(
            frontend.login(&attempt("Steve")),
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
        assert_eq!(frontend.login(&login), LoginDecision::Accept(profile));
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
            },
            LoginDecision::Accept(profile) => format!("accepted {}", profile.name),
        };
        assert_eq!(
            key(frontend.login(&attempt("Banned"))),
            "multiplayer.disconnect.banned.reason"
        );
        // The whitelist comes before the IP ban.
        assert_eq!(
            key(frontend.login(&attempt("Steve"))),
            "You are not whitelisted on this server!"
        );
        *shared.admin.write().unwrap() = Arc::new(AdminSnapshot::new(lists, false, TimeZone::UTC));
        assert_eq!(
            key(frontend.login(&attempt("Steve"))),
            "multiplayer.disconnect.banned_ip.reason"
        );
        let elsewhere = LoginAttempt {
            address: std::net::Ipv4Addr::new(10, 0, 0, 1).into(),
            ..attempt("Steve")
        };
        assert_eq!(key(frontend.login(&elsewhere)), "accepted Steve");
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
}
