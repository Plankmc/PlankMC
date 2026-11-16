//! Implementation of the driving ports, handed to adapters by the composition root.

use std::sync::Arc;
use std::sync::atomic::Ordering;

use bytes::Bytes;
use plank_data::version;
use plank_ports::{
    ConfigurationPlan, ConfigurationSource, ConnectionId, GameGateway, JoinRequest, LoginAttempt,
    LoginDecision, LoginGate, Outbound, ServerStatus, StatusProvider,
};
use plank_protocol::encode_packet;
use plank_protocol::packets::play;
use plank_types::{GameProfile, TextComponent};

use crate::configuration::build_plan;
use crate::{AppPorts, Inbound, ServerSettings, SharedState};

/// The application as seen by adapters. Cheap to clone; all methods are non-blocking.
#[derive(Clone)]
pub struct Frontend {
    settings: Arc<ServerSettings>,
    shared: Arc<SharedState>,
    inbox: flume::Sender<Inbound>,
    plan: Arc<ConfigurationPlan>,
    /// The auth adapters (the profile-key set feeds the secure-chat status flag).
    ports: AppPorts,
}

impl Frontend {
    pub(crate) fn new(
        settings: Arc<ServerSettings>,
        shared: Arc<SharedState>,
        inbox: flume::Sender<Inbound>,
        ports: AppPorts,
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
            ports,
        }
    }

    /// Whether the server is stopping (no new player may enter, G12).
    fn stopping(&self) -> bool {
        self.shared.stopping.load(Ordering::SeqCst)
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
            enforces_secure_chat: self.settings.enforce_secure_profile
                && self.settings.proxy_online_mode
                && self.ports.profile_keys.available(),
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
        let name = attempt.name;
        let players = self.online_players();
        if players.len() >= self.settings.max_players as usize {
            return LoginDecision::Reject(TextComponent::translatable(
                "multiplayer.disconnect.server_full",
                vec![],
            ));
        }
        LoginDecision::Accept(
            attempt
                .profile
                .unwrap_or_else(|| GameProfile::offline(name)),
        )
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
        }
    }

    fn frontend() -> (Frontend, Arc<SharedState>, flume::Receiver<Inbound>) {
        let settings = Arc::new(ServerSettings::default());
        let shared = Arc::new(SharedState::default());
        let (tx, rx) = flume::unbounded();
        (
            Frontend::new(settings, Arc::clone(&shared), tx, test_ports()),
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
        (Frontend::new(Arc::new(settings), shared, tx, ports), rx)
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
            address: None,
            sink: Box::new(sink),
        }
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
}
