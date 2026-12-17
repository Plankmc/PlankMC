//! `status` state: server list ping.

use plank_types::TextComponent;
use serde_json::{Map, Value, json};
use uuid::Uuid;

use crate::ids::status::{clientbound as cb, serverbound as sb};
use crate::packets::serverbound_enum;
use crate::{Decode, Encode, Packet};

/// The information shown in the multiplayer server list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerStatus {
    /// Version name shown when the client is incompatible.
    pub version_name: String,
    /// Protocol version.
    pub protocol: i32,
    /// Maximum player count.
    pub max_players: i32,
    /// Online player count.
    pub online_players: i32,
    /// Up to 12 `(name, uuid)` entries shown on hover.
    pub sample: Vec<(String, Uuid)>,
    /// The MOTD.
    pub description: TextComponent,
    /// `data:image/png;base64,...` 64×64 icon.
    pub favicon: Option<String>,
    /// Whether the server enforces secure chat.
    pub enforces_secure_chat: bool,
    /// Optional contact text shown by clients that support it (`status-contact-details`).
    pub contact: Option<String>,
}

impl ServerStatus {
    /// The JSON vanilla's `ServerStatus.CODEC` produces, in the codec's field order. Fields with
    /// default values (no favicon, `enforcesSecureChat: false`) are omitted.
    pub fn to_json(&self) -> String {
        let mut players = Map::new();
        players.insert("max".into(), json!(self.max_players));
        players.insert("online".into(), json!(self.online_players));
        if !self.sample.is_empty() {
            let sample: Vec<Value> = self
                .sample
                .iter()
                .map(|(name, id)| json!({"id": id.hyphenated().to_string(), "name": name}))
                .collect();
            players.insert("sample".into(), Value::Array(sample));
        }
        let mut root = Map::new();
        root.insert("description".into(), self.description.to_json());
        root.insert("players".into(), Value::Object(players));
        root.insert(
            "version".into(),
            json!({"name": self.version_name, "protocol": self.protocol}),
        );
        if let Some(favicon) = &self.favicon {
            root.insert("favicon".into(), Value::String(favicon.clone()));
        }
        if self.enforces_secure_chat {
            root.insert("enforcesSecureChat".into(), Value::Bool(true));
        }
        if let Some(contact) = &self.contact {
            root.insert("contact".into(), Value::String(contact.clone()));
        }
        Value::Object(root).to_string()
    }
}

/// `minecraft:status_request` (serverbound, empty).
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode, Packet)]
#[packet(id = sb::STATUS_REQUEST)]
pub struct StatusRequest;

/// `minecraft:ping_request` (serverbound).
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode, Packet)]
#[packet(id = sb::PING_REQUEST)]
pub struct PingRequest {
    /// Arbitrary value echoed back by the server.
    pub payload: i64,
}

/// `minecraft:status_response` (clientbound): the server status as JSON.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode, Packet)]
#[packet(id = cb::STATUS_RESPONSE)]
pub struct StatusResponse {
    /// `{"version":…,"players":…,"description":…,"favicon":…,"enforcesSecureChat":…}`
    pub json: String,
}

/// `minecraft:pong_response` (clientbound).
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode, Packet)]
#[packet(id = cb::PONG_RESPONSE)]
pub struct PongResponse {
    /// The payload of the ping request.
    pub payload: i64,
}

serverbound_enum! {
    /// Serverbound packets of the status state.
    pub enum Serverbound {
        StatusRequest(StatusRequest),
        PingRequest(PingRequest),
    }
}

/// Clientbound packets of the status state (decoded by test clients).
#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(missing_docs)]
pub enum Clientbound {
    StatusResponse(StatusResponse),
    PongResponse(PongResponse),
}

impl Clientbound {
    /// Decodes a whole packet (`VarInt id` + body).
    pub fn decode_packet(packet: &[u8]) -> Result<Self, crate::DecodeError> {
        let (id, body) = crate::frame::split_packet_id(packet)?;
        match id {
            cb::STATUS_RESPONSE => crate::decode_exact(body).map(Self::StatusResponse),
            cb::PONG_RESPONSE => crate::decode_exact(body).map(Self::PongResponse),
            other => Err(crate::DecodeError::InvalidValue {
                what: "status packet id",
                value: other.into(),
            }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn status(contact: Option<&str>) -> ServerStatus {
        ServerStatus {
            version_name: "26.4".to_owned(),
            protocol: 778,
            max_players: 20,
            online_players: 0,
            sample: Vec::new(),
            description: TextComponent::text("test"),
            favicon: None,
            enforces_secure_chat: false,
            contact: contact.map(str::to_owned),
        }
    }

    #[test]
    fn contact_is_written_only_when_it_has_text() {
        let json: Value = serde_json::from_str(&status(None).to_json()).unwrap();
        assert!(json.get("contact").is_none(), "{json}");
        let json: Value =
            serde_json::from_str(&status(Some("admin@example.org")).to_json()).unwrap();
        assert_eq!(json["contact"], "admin@example.org");
    }
}
