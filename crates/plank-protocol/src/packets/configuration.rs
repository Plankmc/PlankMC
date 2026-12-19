//! `configuration` state: feature flags, registries and tags before entering play.

use plank_types::{Identifier, TextComponent};
use uuid::Uuid;

use crate::ids::configuration::{clientbound as cb, serverbound as sb};
use crate::packets::serverbound_enum;
use crate::types::{BoundedString, Nbt, RawBytes, VarInt};
use crate::{Decode, DecodeError, Encode, EncodeError, Packet};

// --- shared payloads ------------------------------------------------------------------------

/// A data pack the client may already know (`KnownPack`).
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
pub struct KnownPack {
    /// Namespace, e.g. `minecraft`.
    pub namespace: String,
    /// Pack id, e.g. `core`.
    pub id: String,
    /// Version, e.g. `26.3`.
    pub version: String,
}

/// One registry entry: its id and, unless the client knows it from a known pack, its data.
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
pub struct RegistryEntry {
    /// Entry identifier.
    pub id: Identifier,
    /// Entry data as network NBT; `None` when the client has it from a known pack.
    pub data: Option<Nbt>,
}

/// The tags of one registry: `(tag id, entry network ids)`.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
pub struct RegistryTags {
    /// Registry identifier.
    pub registry: Identifier,
    /// Tags of the registry.
    pub tags: Vec<TagEntries>,
}

/// One tag and its entries.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
pub struct TagEntries {
    /// Tag identifier (without `#`).
    pub name: Identifier,
    /// Network ids of the entries.
    pub entries: Vec<VarInt>,
}

// --- clientbound ------------------------------------------------------------------------------

/// `minecraft:custom_payload` (clientbound): a plugin channel message, e.g. `minecraft:brand`.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode, Packet)]
#[packet(id = cb::CUSTOM_PAYLOAD)]
pub struct CustomPayload {
    /// Channel identifier.
    pub channel: Identifier,
    /// Channel data (rest of the packet).
    pub data: RawBytes,
}

/// `minecraft:disconnect` (clientbound). In this state the reason is NBT text.
#[derive(Debug, Clone, PartialEq, Encode, Packet)]
#[packet(id = cb::DISCONNECT)]
pub struct Disconnect {
    /// Disconnect reason.
    pub reason: TextComponent,
}

/// `minecraft:finish_configuration` (clientbound, empty).
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode, Packet)]
#[packet(id = cb::FINISH_CONFIGURATION)]
pub struct FinishConfiguration;

/// `minecraft:keep_alive` (clientbound).
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode, Packet)]
#[packet(id = cb::KEEP_ALIVE)]
pub struct KeepAlive {
    /// Challenge the client must echo.
    pub id: i64,
}

/// `minecraft:resource_pack_push` (clientbound): offer the server resource pack. The hash
/// is capped at 40 characters, as vanilla's packet constructor enforces.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode, Packet)]
#[packet(id = cb::RESOURCE_PACK_PUSH)]
pub struct ResourcePackPush {
    /// Pack id.
    pub id: Uuid,
    /// Pack URL.
    pub url: String,
    /// Pack SHA-1 (empty when none was configured).
    pub hash: BoundedString<40>,
    /// Whether declining the pack disconnects the client.
    pub required: bool,
    /// Prompt shown with the pack offer, when configured.
    pub prompt: Option<TextComponent>,
}

/// The resource pack answer actions (`ServerboundResourcePackPacket.Action` ordinals).
pub mod resource_pack_action {
    /// The pack loaded successfully.
    pub const SUCCESSFULLY_LOADED: i32 = 0;
    /// The player refused the pack.
    pub const DECLINED: i32 = 1;
    /// The download failed.
    pub const FAILED_DOWNLOAD: i32 = 2;
    /// The player accepted; the download is still running (not terminal).
    pub const ACCEPTED: i32 = 3;
    /// The pack downloaded; applying it is still pending (not terminal).
    pub const DOWNLOADED: i32 = 4;
    /// The pack URL was invalid.
    pub const INVALID_URL: i32 = 5;
    /// Reloading with the pack failed.
    pub const FAILED_RELOAD: i32 = 6;
    /// The pack was discarded.
    pub const DISCARDED: i32 = 7;

    /// Whether the action ends the configuration-phase pack task: every action except
    /// `ACCEPTED` and `DOWNLOADED`.
    pub const fn is_terminal(action: i32) -> bool {
        action != ACCEPTED && action != DOWNLOADED
    }
}

/// `minecraft:registry_data` (clientbound): the entries of one synchronized registry.
#[derive(Debug, Clone, PartialEq, Encode, Decode, Packet)]
#[packet(id = cb::REGISTRY_DATA)]
pub struct RegistryData {
    /// Registry identifier.
    pub registry: Identifier,
    /// Entries in network id order.
    pub entries: Vec<RegistryEntry>,
}

/// `minecraft:update_enabled_features` (clientbound): enabled feature flags.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode, Packet)]
#[packet(id = cb::UPDATE_ENABLED_FEATURES)]
pub struct UpdateEnabledFeatures {
    /// Feature flag identifiers, normally `[minecraft:vanilla]`.
    pub features: Vec<Identifier>,
}

/// `minecraft:update_tags` (clientbound): every network tag.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode, Packet)]
#[packet(id = cb::UPDATE_TAGS)]
pub struct UpdateTags {
    /// Tags per registry.
    pub registries: Vec<RegistryTags>,
}

/// One server link entry's type: a known link type by id, or a custom display name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ServerLinkType {
    /// A known link type (`ServerLinks.KnownLinkType` id; bug report is 0).
    Known(VarInt),
    /// A custom link shown under this component.
    Custom(Box<TextComponent>),
}

impl Encode for ServerLinkType {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), EncodeError> {
        match self {
            // The either codec: true is the left (known type), false the right (custom).
            ServerLinkType::Known(id) => {
                out.push(1);
                id.encode(out)
            }
            ServerLinkType::Custom(name) => {
                out.push(0);
                name.encode(out)
            }
        }
    }
}

impl Decode for ServerLinkType {
    fn decode(input: &mut &[u8]) -> Result<Self, DecodeError> {
        let known: bool = Decode::decode(input)?;
        if known {
            Ok(Self::Known(Decode::decode(input)?))
        } else {
            Ok(Self::Custom(Box::new(Decode::decode(input)?)))
        }
    }
}

/// One server link: its type and the (untrusted) target string.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
pub struct ServerLinkEntry {
    /// Known type or custom display name.
    pub link_type: ServerLinkType,
    /// The link target.
    pub link: String,
}

/// `minecraft:server_links` (clientbound): the server links shown in the pause menu.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode, Packet)]
#[packet(id = cb::SERVER_LINKS)]
pub struct ServerLinks {
    /// The links (untrusted form: known type or custom name, plus the target string).
    pub entries: Vec<ServerLinkEntry>,
}

/// `minecraft:select_known_packs` (clientbound): the packs the server can omit data for.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode, Packet)]
#[packet(id = cb::SELECT_KNOWN_PACKS)]
pub struct SelectKnownPacksRequest {
    /// Packs offered by the server.
    pub packs: Vec<KnownPack>,
}

// --- serverbound ------------------------------------------------------------------------------

/// Client settings (`ClientInformation`), sent in configuration and play.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
pub struct ClientInformation {
    /// Language code, e.g. `en_us`.
    pub language: BoundedString<16>,
    /// Requested view distance in chunks.
    pub view_distance: i8,
    /// 0 full, 1 system messages only, 2 hidden.
    pub chat_visibility: VarInt,
    /// Whether chat colors are enabled.
    pub chat_colors: bool,
    /// Displayed skin parts bit mask.
    pub skin_parts: u8,
    /// 0 left, 1 right.
    pub main_hand: VarInt,
    /// Whether text filtering is enabled.
    pub text_filtering: bool,
    /// Whether the player may appear in the server list sample.
    pub allows_listing: bool,
    /// 0 all, 1 decreased, 2 minimal.
    pub particle_status: VarInt,
}

/// `minecraft:client_information` (serverbound).
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode, Packet)]
#[packet(id = sb::CLIENT_INFORMATION)]
pub struct ClientInformationPacket(pub ClientInformation);

/// `minecraft:custom_payload` (serverbound).
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode, Packet)]
#[packet(id = sb::CUSTOM_PAYLOAD)]
pub struct ServerboundCustomPayload {
    /// Channel identifier.
    pub channel: Identifier,
    /// Channel data (rest of the packet).
    pub data: RawBytes,
}

/// `minecraft:finish_configuration` (serverbound, empty): acknowledges the switch to play.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode, Packet)]
#[packet(id = sb::FINISH_CONFIGURATION)]
pub struct FinishConfigurationAck;

/// `minecraft:keep_alive` (serverbound).
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode, Packet)]
#[packet(id = sb::KEEP_ALIVE)]
pub struct KeepAliveResponse {
    /// The echoed challenge.
    pub id: i64,
}

/// `minecraft:pong` (serverbound).
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode, Packet)]
#[packet(id = sb::PONG)]
pub struct Pong {
    /// The echoed ping id.
    pub id: i32,
}

/// `minecraft:resource_pack` (serverbound): resource pack status.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode, Packet)]
#[packet(id = sb::RESOURCE_PACK)]
pub struct ResourcePackResponse {
    /// Pack id.
    pub id: Uuid,
    /// Status action.
    pub action: VarInt,
}

/// `minecraft:select_known_packs` (serverbound): the offered packs the client knows.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode, Packet)]
#[packet(id = sb::SELECT_KNOWN_PACKS)]
pub struct SelectKnownPacksResponse {
    /// Packs known by the client.
    pub packs: Vec<KnownPack>,
}

/// `minecraft:accept_code_of_conduct` (serverbound, empty).
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode, Packet)]
#[packet(id = sb::ACCEPT_CODE_OF_CONDUCT)]
pub struct AcceptCodeOfConduct;

serverbound_enum! {
    /// Serverbound packets of the configuration state.
    pub enum Serverbound {
        ClientInformation(ClientInformationPacket),
        CustomPayload(ServerboundCustomPayload),
        FinishConfiguration(FinishConfigurationAck),
        KeepAlive(KeepAliveResponse),
        Pong(Pong),
        ResourcePack(ResourcePackResponse),
        SelectKnownPacks(SelectKnownPacksResponse),
        AcceptCodeOfConduct(AcceptCodeOfConduct),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{decode_exact, encode_packet};

    #[test]
    fn registry_data_without_entry_data() {
        let packet = RegistryData {
            registry: Identifier::parse("minecraft:dimension_type").unwrap(),
            entries: vec![RegistryEntry {
                id: Identifier::parse("minecraft:overworld").unwrap(),
                data: None,
            }],
        };
        let bytes = encode_packet(&packet).unwrap();
        assert_eq!(bytes[0], 7); // registry_data id in 26.3
        let decoded: RegistryData = decode_exact(&bytes[1..]).unwrap();
        assert_eq!(decoded, packet);
        assert_eq!(*bytes.last().unwrap(), 0); // `has data` = false
    }

    #[test]
    fn resource_pack_push_roundtrip() {
        let packet = ResourcePackPush {
            id: Uuid::from_u128(1),
            url: "https://example.com/pack.zip".to_owned(),
            hash: BoundedString("0123456789abcdef0123456789abcdef01234567".to_owned()),
            required: true,
            prompt: Some(TextComponent::text("hi")),
        };
        let bytes = encode_packet(&packet).unwrap();
        assert_eq!(bytes[0], 9); // resource_pack_push id in 26.4
        let decoded: ResourcePackPush = decode_exact(&bytes[1..]).unwrap();
        assert_eq!(decoded, packet);
        // Answer actions: only accepted and downloaded are not terminal.
        assert!(resource_pack_action::is_terminal(
            resource_pack_action::DECLINED
        ));
        assert!(!resource_pack_action::is_terminal(
            resource_pack_action::ACCEPTED
        ));
        assert!(!resource_pack_action::is_terminal(
            resource_pack_action::DOWNLOADED
        ));
        assert!(resource_pack_action::is_terminal(
            resource_pack_action::DISCARDED
        ));
    }

    #[test]
    fn server_links_roundtrip() {
        let packet = ServerLinks {
            entries: vec![
                ServerLinkEntry {
                    link_type: ServerLinkType::Known(VarInt(0)),
                    link: "https://example.com/bugs".to_owned(),
                },
                ServerLinkEntry {
                    link_type: ServerLinkType::Custom(Box::new(TextComponent::text("site"))),
                    link: "https://example.com".to_owned(),
                },
            ],
        };
        let bytes = encode_packet(&packet).unwrap();
        assert_eq!(bytes[0], 17); // server_links id in 26.4
        let decoded: ServerLinks = decode_exact(&bytes[1..]).unwrap();
        assert_eq!(decoded, packet);
    }

    #[test]
    fn known_packs_roundtrip() {
        let packet = SelectKnownPacksResponse {
            packs: vec![KnownPack {
                namespace: "minecraft".into(),
                id: "core".into(),
                version: "26.3".into(),
            }],
        };
        let bytes = encode_packet(&packet).unwrap();
        assert_eq!(
            Serverbound::decode_packet(&bytes).unwrap(),
            Serverbound::SelectKnownPacks(packet)
        );
    }
}
