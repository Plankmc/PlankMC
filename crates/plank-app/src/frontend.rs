//! Implementation of the driving ports, handed to adapters by the composition root.

use std::sync::Arc;

use plank_data::version;
use plank_ports::{
    ConfigurationPlan, ConfigurationSource, ConnectionId, GameGateway, JoinRequest, LoginDecision,
    LoginGate, ServerStatus, StatusProvider,
};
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

    fn login(&self, name: &str, authenticated: Option<GameProfile>) -> LoginDecision {
        // Vanilla `StringUtil.isValidPlayerName`: at most 16 chars in the printable ASCII range.
        if name.is_empty() || name.len() > 16 || !name.bytes().all(|b| (33..=126).contains(&b)) {
            return LoginDecision::Reject(TextComponent::translatable(
                "multiplayer.disconnect.invalid_player_data",
                vec![],
            ));
        }
        let players = self.online_players();
        if players.len() >= self.settings.max_players as usize {
            return LoginDecision::Reject(TextComponent::translatable(
                "multiplayer.disconnect.server_full",
                vec![],
            ));
        }
        LoginDecision::Accept(authenticated.unwrap_or_else(|| GameProfile::offline(name)))
    }
}

impl ConfigurationSource for Frontend {
    fn plan(&self) -> Arc<ConfigurationPlan> {
        Arc::clone(&self.plan)
    }
}

impl GameGateway for Frontend {
    fn join(&self, request: JoinRequest) {
        let _ = self.inbox.send(Inbound::Join(request));
    }

    fn packet(&self, connection: ConnectionId, packet: play::Serverbound) {
        let _ = self.inbox.send(Inbound::Packet { connection, packet });
    }

    fn leave(&self, connection: ConnectionId) {
        let _ = self.inbox.send(Inbound::Leave { connection });
    }
}
