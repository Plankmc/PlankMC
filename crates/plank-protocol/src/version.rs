//! Per-session version adapter (ADR 0030 amendment A1).
//!
//! The engine runs on one canonical table set ([`plank_data::version::NAME`]); a session that
//! speaks another supported release translates at the protocol boundary. Everything that crosses
//! the boundary passes through [`VersionAdapter`]:
//!
//! * the packet id, looked up by packet *name* in [`crate::version_ids`] (never assumed), and
//! * every registry id inside the payload, looked up by name in
//!   [`plank_data::translation`].
//!
//! Translation is applied to the encoded bytes: the canonical packet is decoded with its typed
//! codec, its ids are translated, and it is re-encoded for the session. A packet family without
//! a translator is copied unchanged (its payload carries no versioned id yet), and an identity
//! adapter copies the packet untouched, so a session of the canonical version sees exactly the
//! bytes the rest of the server produced.

use plank_data::game_version::GameVersion;
use plank_data::translation;
use plank_types::Identifier;

use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

use crate::packets::play::advancement::{
    AdvancementUpdate, AwardStats, DisplayInfo, UpdateAdvancements,
};
use crate::packets::play::command;
use crate::packets::play::entity::{EquipmentEntry, SetEquipment, entity_data_serializer};
use crate::packets::play::inventory::{
    ContainerClick, ContainerSetContent, ContainerSetSlot, MerchantOffer, MerchantOffers,
    SetCreativeModeSlot, SetCursorItem, SetPlayerInventory,
};
use crate::packets::play::recipe::{
    PlaceGhostRecipe, RecipeBookAdd, RecipeBookAddEntry, RecipeDisplay, RecipeDisplayEntry,
    SlotDisplay, StonecutterEntry, TrimPatternRef, UpdateRecipes,
};
use crate::packets::play::{
    AddEntity, AddTransientBlock, ArgumentParser, BlockEvent, BlockUpdate, ChunksBiomes,
    CommandNodeKind, Commands, EntityDataValue, EntityPositionSync, Explode, LevelChunkWithLight,
    LevelEvent, LevelParticles, Login, MoveEntityPos, MoveEntityPosRot, OpenScreen,
    ParticleOptions, PlayerAction, RemoveEntities, RemoveMobEffect, Respawn, SectionBlockChange,
    SectionBlocksUpdate, SetEntityData, Sound, SoundEntity, SoundEventRef, SpawnInfo, StopSound,
    Transfer, UpdateMobEffect,
};
use crate::types::{
    ByteArray, DelimitedStack, EncodedItemCost, EncodedStack, EncodedStackTemplate, HashedStack,
    HolderSet, StackForm, VarInt,
};
use crate::{
    Decode, DecodeError, Encode, EncodeError, State, decode_exact, game_rule_wire, version_ids,
};

/// Why a packet could not be translated for a session.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum TranslateError {
    /// The packet id or body could not be read.
    #[error("decode: {0}")]
    Decode(#[from] DecodeError),
    /// The translated packet could not be written.
    #[error("encode: {0}")]
    Encode(#[from] EncodeError),
    /// The packet id is not in the canonical version's table.
    #[error("unknown {direction} {state} packet id {id} in {version}")]
    UnknownPacket {
        /// `clientbound` or `serverbound`.
        direction: &'static str,
        /// Connection state.
        state: &'static str,
        /// The id on the wire.
        id: i32,
        /// The version whose table was searched.
        version: &'static str,
    },
    /// The packet exists in the canonical version but not in the session's.
    #[error("{version} has no {direction} {state} packet {name}")]
    NoSuchPacket {
        /// `clientbound` or `serverbound`.
        direction: &'static str,
        /// Connection state.
        state: &'static str,
        /// The canonical packet name.
        name: &'static str,
        /// The session version.
        version: &'static str,
    },
    /// A registry entry has no counterpart in the other version.
    #[error("{registry} id {id} does not exist in {version}")]
    NoTranslation {
        /// Registry identifier.
        registry: &'static str,
        /// The id in the source version.
        id: i32,
        /// The target version.
        version: &'static str,
    },
    /// No item-stack translator is installed (see [`crate::types::install_stack_translate`]).
    #[error("no item-stack translator installed")]
    MissingStackTranslator,
    /// An item stack could not be translated.
    #[error("item stack: {0}")]
    Stack(String),
}

/// Which way an [`IdTranslator`] maps ids.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Direction {
    /// From the canonical tables to the session's id space (clientbound).
    ToSession,
    /// From the session's id space to the canonical tables (serverbound).
    ToCanonical,
}

/// Translates registry ids for one direction, using the name-keyed tables.
#[derive(Debug, Clone)]
pub struct IdTranslator {
    canonical: GameVersion,
    session: GameVersion,
    direction: Direction,
    /// Canonical entity type name of each entity the session was told about, by runtime id
    /// (`add_entity`), so `set_entity_data` slots can be remapped per entity type.
    entities: Arc<Mutex<HashMap<i32, &'static str>>>,
}

impl IdTranslator {
    /// Whether the versions are equal, so every id maps to itself.
    pub fn is_identity(&self) -> bool {
        self.canonical == self.session
    }

    /// The version whose tables the engine uses.
    pub fn canonical(&self) -> GameVersion {
        self.canonical
    }

    /// The version of the session this translator serves.
    pub fn session(&self) -> GameVersion {
        self.session
    }

    /// Records the entity type of an entity the session was told about.
    fn remember_entity(&self, entity: i32, entity_type: i32) {
        let Some(name) =
            translation::entry_name("minecraft:entity_type", self.canonical, entity_type)
        else {
            return;
        };
        if let Ok(mut entities) = self.entities.lock() {
            entities.insert(entity, name);
        }
    }

    /// Forgets entities the session was told to remove.
    fn forget_entities(&self, entities: &[VarInt]) {
        if let Ok(mut known) = self.entities.lock() {
            for entity in entities {
                known.remove(&entity.0);
            }
        }
    }

    /// The session's slot index for a canonical synched data slot of `entity`, `None` when the
    /// session's version has no such slot and the item must be dropped.
    ///
    /// An entity the connection never announced (the session's own player) keeps its indices:
    /// its layout did not change between the releases.
    fn entity_data_index(&self, entity: i32, index: u8) -> Option<u8> {
        if self.is_identity() {
            return Some(index);
        }
        let entity = self
            .entities
            .lock()
            .ok()
            .and_then(|entities| entities.get(&entity).copied());
        match entity.and_then(translation::entity_data) {
            Some(table) => table.index(self.source(), index),
            None => Some(index),
        }
    }

    /// The other version's id for `id` in `registry`, e.g. `minecraft:block`.
    pub fn registry(&self, registry: &'static str, id: i32) -> Result<i32, TranslateError> {
        if self.is_identity() {
            return Ok(id);
        }
        let Some(table) = translation::registry(registry) else {
            return Err(TranslateError::NoTranslation {
                registry,
                id,
                version: self.target().family(),
            });
        };
        let mapped = match self.direction {
            Direction::ToSession if self.canonical == GameVersion::V26_3 => {
                table.from_26_3(id.cast_unsigned())
            }
            Direction::ToSession => table.to_26_3(id.cast_unsigned()),
            Direction::ToCanonical if self.canonical == GameVersion::V26_3 => {
                table.to_26_3(id.cast_unsigned())
            }
            Direction::ToCanonical => table.from_26_3(id.cast_unsigned()),
        };
        mapped.map_or_else(
            || {
                Err(TranslateError::NoTranslation {
                    registry,
                    id,
                    version: self.target().family(),
                })
            },
            |mapped| Ok(mapped.cast_signed()),
        )
    }

    /// The other version's id for a global block state.
    pub fn block_state(&self, id: i32) -> Result<i32, TranslateError> {
        if self.is_identity() {
            return Ok(id);
        }
        let states = &translation::BLOCK_STATES;
        let mapped = match self.direction {
            Direction::ToSession if self.canonical == GameVersion::V26_3 => {
                states.from_26_3(id.cast_unsigned())
            }
            Direction::ToSession => states.to_26_3(id.cast_unsigned()),
            Direction::ToCanonical if self.canonical == GameVersion::V26_3 => {
                states.to_26_3(id.cast_unsigned())
            }
            Direction::ToCanonical => states.from_26_3(id.cast_unsigned()),
        };
        mapped.map_or_else(
            || {
                Err(TranslateError::NoTranslation {
                    registry: "minecraft:block_state",
                    id,
                    version: self.target().family(),
                })
            },
            |mapped| Ok(mapped.cast_signed()),
        )
    }

    /// The version the ids are coming from.
    pub fn source(&self) -> GameVersion {
        match self.direction {
            Direction::ToSession => self.canonical,
            Direction::ToCanonical => self.session,
        }
    }

    /// The version ids are being translated to.
    pub fn target(&self) -> GameVersion {
        match self.direction {
            Direction::ToSession => self.session,
            Direction::ToCanonical => self.canonical,
        }
    }
}

/// The per-session adapter: canonical tables in, one session's wire bytes out.
#[derive(Debug, Clone)]
pub struct VersionAdapter {
    canonical: GameVersion,
    session: GameVersion,
    /// Entity type names announced to the session, shared with every translator of the adapter.
    entities: Arc<Mutex<HashMap<i32, &'static str>>>,
    /// The client writes the set game rule packet with registry ids (26.4.1 and later), not
    /// identifiers: the packet is translated to the canonical form at the boundary.
    game_rules_by_id: bool,
}

impl VersionAdapter {
    /// An adapter from the compiled-in canonical version to `session`.
    #[allow(
        clippy::expect_used,
        reason = "the generated version name is always a supported release"
    )]
    pub fn new(session: GameVersion) -> Self {
        let canonical = GameVersion::parse(plank_data::version::NAME)
            .expect("the compiled-in version name is a supported release");
        Self::explicit(canonical, session)
    }

    /// An adapter between two explicit versions (used by the translation tests and by tools
    /// that read another version's data).
    pub fn explicit(canonical: GameVersion, session: GameVersion) -> Self {
        Self {
            canonical,
            session,
            entities: Arc::default(),
            game_rules_by_id: false,
        }
    }

    /// The same adapter for a client that joined with `protocol`: a mode serves more than one
    /// protocol, and the few packets whose wire form changed between them are rewritten here.
    #[must_use]
    pub fn with_client_protocol(mut self, protocol: i32) -> Self {
        self.game_rules_by_id = self.is_identity() && game_rule_wire::uses_registry_ids(protocol);
        self
    }

    /// The version whose tables the engine uses.
    pub fn canonical(&self) -> GameVersion {
        self.canonical
    }

    /// The version of the session this adapter serves.
    pub fn session(&self) -> GameVersion {
        self.session
    }

    /// Whether no translation is needed.
    pub fn is_identity(&self) -> bool {
        self.canonical == self.session
    }

    /// Translates ids from the canonical tables to the session.
    pub fn ids_to_session(&self) -> IdTranslator {
        IdTranslator {
            canonical: self.canonical,
            session: self.session,
            direction: Direction::ToSession,
            entities: Arc::clone(&self.entities),
        }
    }

    /// Translates ids from the session to the canonical tables.
    pub fn ids_to_canonical(&self) -> IdTranslator {
        IdTranslator {
            canonical: self.canonical,
            session: self.session,
            direction: Direction::ToCanonical,
            entities: Arc::clone(&self.entities),
        }
    }

    /// The session's id of a canonical packet, by name.
    pub fn session_packet_id(
        &self,
        state: State,
        direction: &'static str,
        canonical_id: i32,
    ) -> Result<i32, TranslateError> {
        let state = state_name(state);
        let name = Self::packet_name(self.canonical, state, direction, canonical_id)?;
        version_ids::table(self.session.family(), state, direction)
            .and_then(|table| table.id_of(name))
            .ok_or(TranslateError::NoSuchPacket {
                direction,
                state,
                name,
                version: self.session.family(),
            })
    }

    /// The canonical id of a packet the session sent, by name.
    pub fn canonical_packet_id(
        &self,
        state: State,
        direction: &'static str,
        session_id: i32,
    ) -> Result<i32, TranslateError> {
        let state = state_name(state);
        let name = Self::packet_name(self.session, state, direction, session_id)?;
        version_ids::table(self.canonical.family(), state, direction)
            .and_then(|table| table.id_of(name))
            .ok_or(TranslateError::NoSuchPacket {
                direction,
                state,
                name,
                version: self.session.family(),
            })
    }

    fn packet_name(
        version: GameVersion,
        state: &'static str,
        direction: &'static str,
        id: i32,
    ) -> Result<&'static str, TranslateError> {
        version_ids::table(version.family(), state, direction)
            .and_then(|table| table.name_of(id))
            .ok_or(TranslateError::UnknownPacket {
                direction,
                state,
                id,
                version: version.family(),
            })
    }

    /// The bytes to send to the session for a canonical clientbound packet.
    pub fn clientbound(&self, state: State, packet: &[u8]) -> Result<Vec<u8>, TranslateError> {
        Ok(self.clientbound_cow(state, packet)?.into_owned())
    }

    /// [`Self::clientbound`], borrowing the packet when it needs no payload work and keeps
    /// its id instead of copying it.
    pub fn clientbound_cow<'a>(
        &self,
        state: State,
        packet: &'a [u8],
    ) -> Result<Cow<'a, [u8]>, TranslateError> {
        self.rewrite_cow(state, "clientbound", packet, true)
    }

    /// The canonical packet for bytes the session sent.
    pub fn serverbound(&self, state: State, packet: &[u8]) -> Result<Vec<u8>, TranslateError> {
        Ok(self.serverbound_cow(state, packet)?.into_owned())
    }

    /// [`Self::serverbound`], borrowing the packet when it needs no payload work and keeps
    /// its id instead of copying it.
    pub fn serverbound_cow<'a>(
        &self,
        state: State,
        packet: &'a [u8],
    ) -> Result<Cow<'a, [u8]>, TranslateError> {
        let packet = self.rewrite_cow(state, "serverbound", packet, false)?;
        self.game_rule_form(state, packet, false)
    }

    /// Rewrites the set game rule packet between its canonical form and the registry-id form
    /// of a 26.4.1 client (`to_session`: canonical in, wire out).
    fn game_rule_form<'a>(
        &self,
        state: State,
        packet: Cow<'a, [u8]>,
        to_session: bool,
    ) -> Result<Cow<'a, [u8]>, TranslateError> {
        if !self.game_rules_by_id || state != State::Play {
            return Ok(packet);
        }
        let (id, body) = crate::frame::split_packet_id(&packet)?;
        if id != crate::ids::play::serverbound::SET_GAME_RULE {
            return Ok(packet);
        }
        let body = if to_session {
            game_rule_wire::to_registry_ids(body)?
        } else {
            game_rule_wire::from_registry_ids(body)?
        };
        let mut out = Vec::with_capacity(VarInt::size(id) + body.len());
        VarInt(id).encode(&mut out)?;
        out.extend_from_slice(&body);
        Ok(Cow::Owned(out))
    }

    /// The bytes a session sends for a canonical serverbound packet (the client side of the
    /// boundary, used by the version-speaking test client).
    pub fn serverbound_to_session(
        &self,
        state: State,
        packet: &[u8],
    ) -> Result<Vec<u8>, TranslateError> {
        Ok(self.serverbound_to_session_cow(state, packet)?.into_owned())
    }

    /// [`Self::serverbound_to_session`], borrowing the packet when it needs no payload
    /// work and keeps its id instead of copying it.
    pub fn serverbound_to_session_cow<'a>(
        &self,
        state: State,
        packet: &'a [u8],
    ) -> Result<Cow<'a, [u8]>, TranslateError> {
        let packet = self.rewrite_cow(state, "serverbound", packet, true)?;
        self.game_rule_form(state, packet, true)
    }

    /// The canonical form of a clientbound packet the session received (the client side of the
    /// boundary, used by the version-speaking test client).
    pub fn clientbound_from_session(
        &self,
        state: State,
        packet: &[u8],
    ) -> Result<Vec<u8>, TranslateError> {
        Ok(self
            .clientbound_from_session_cow(state, packet)?
            .into_owned())
    }

    /// [`Self::clientbound_from_session`], borrowing the packet when it needs no payload
    /// work and keeps its id instead of copying it.
    pub fn clientbound_from_session_cow<'a>(
        &self,
        state: State,
        packet: &'a [u8],
    ) -> Result<Cow<'a, [u8]>, TranslateError> {
        self.rewrite_cow(state, "clientbound", packet, false)
    }

    fn rewrite_cow<'a>(
        &self,
        state: State,
        direction: &'static str,
        packet: &'a [u8],
        to_session: bool,
    ) -> Result<Cow<'a, [u8]>, TranslateError> {
        // A same-version session normally forwards bytes untouched, except for packets
        // whose in-process form is a superset of the wire form (`superset_payload`).
        if self.is_identity() && (state != State::Play || direction != "clientbound") {
            return Ok(Cow::Borrowed(packet));
        }
        let (id, body) = crate::frame::split_packet_id(packet)?;
        let state_name = state_name(state);
        let (source, target) = if to_session {
            (self.canonical, self.session)
        } else {
            (self.session, self.canonical)
        };
        let mapping = packet_mapping(source, target, state_name, direction, id);
        if self.is_identity() && !matches!(mapping, Some(mapping) if mapping.needs_payload) {
            return Ok(Cow::Borrowed(packet));
        }
        let mapping = mapping.ok_or(TranslateError::UnknownPacket {
            direction,
            state: state_name,
            id,
            version: source.family(),
        })?;
        if mapping.target_id < 0 {
            return Err(TranslateError::NoSuchPacket {
                direction,
                state: state_name,
                name: mapping.name,
                version: target.family(),
            });
        }
        let name = mapping.name;
        if !mapping.needs_payload {
            // An id-only packet: the body crosses unchanged, so it is borrowed when the id
            // also stays (with a canonical varint prefix, which the re-encoded form below
            // would produce) and copied once otherwise. Identity packets returned above.
            let prefix_len = packet.len() - body.len();
            if mapping.target_id == id && prefix_len == VarInt::size(id) {
                return Ok(Cow::Borrowed(packet));
            }
            let mut out = Vec::with_capacity(VarInt::size(mapping.target_id) + body.len());
            VarInt(mapping.target_id).encode(&mut out)?;
            out.extend_from_slice(body);
            return Ok(Cow::Owned(out));
        }
        let translator = if to_session {
            self.ids_to_session()
        } else {
            self.ids_to_canonical()
        };
        // The play login and respawn carry a superset in process (`SpawnInfo` keeps the
        // 26.3-only fields): the in-process form is always decoded as the superset, and its
        // wire form is written only when translating to a session.
        let (decode, encode) =
            if state_name == "play" && direction == "clientbound" && superset_payload(Some(name)) {
                if to_session {
                    (None, Some(target))
                } else {
                    (Some(source), None)
                }
            } else {
                (Some(source), Some(target))
            };
        let translated = crate::types::with_stack_decode_version(decode, || {
            crate::types::with_packet_encode_version(encode, || {
                translate_payload(state_name, direction, name, body, &translator)
            })
        })?
        .unwrap_or_else(|| body.to_vec());
        let mut out = Vec::with_capacity(translated.len() + 5);
        VarInt(mapping.target_id).encode(&mut out)?;
        out.extend_from_slice(&translated);
        Ok(Cow::Owned(out))
    }
}

/// Whether a play clientbound packet's in-process form is a superset of every version's wire
/// form, so even a same-version session must run it through the codec: `SpawnInfo` keeps the
/// 26.3-only hashed seed and debug flag in memory and writes only what the target version's
/// wire carries.
fn superset_payload(name: Option<&'static str>) -> bool {
    matches!(
        name,
        Some("minecraft:login" | "minecraft:respawn" | "minecraft:explode")
    )
}

/// The precomputed rewrite classification of one source packet id: its name in the source
/// version, the id the target version gives it (`-1` when the target has no such packet),
/// and whether the payload runs through a family codec instead of being copied unchanged.
#[derive(Debug, Clone, Copy)]
struct PacketMapping {
    name: &'static str,
    target_id: i32,
    needs_payload: bool,
}

/// Every `(state, direction)` combination, in the order the mapping table is built.
const PACKET_ID_COMBINATIONS: &[(&str, &str)] = &[
    ("handshake", "clientbound"),
    ("handshake", "serverbound"),
    ("status", "clientbound"),
    ("status", "serverbound"),
    ("login", "clientbound"),
    ("login", "serverbound"),
    ("configuration", "clientbound"),
    ("configuration", "serverbound"),
    ("play", "clientbound"),
    ("play", "serverbound"),
];

/// The index of a `(state, direction)` combination in [`PACKET_ID_COMBINATIONS`].
fn combination_index(state: &str, direction: &str) -> Option<usize> {
    Some(match (state, direction) {
        ("handshake", "clientbound") => 0,
        ("handshake", "serverbound") => 1,
        ("status", "clientbound") => 2,
        ("status", "serverbound") => 3,
        ("login", "clientbound") => 4,
        ("login", "serverbound") => 5,
        ("configuration", "clientbound") => 6,
        ("configuration", "serverbound") => 7,
        ("play", "clientbound") => 8,
        ("play", "serverbound") => 9,
        _ => return None,
    })
}

fn version_index(version: GameVersion) -> usize {
    match version {
        GameVersion::V26_3 => 0,
        GameVersion::V26_4 => 1,
    }
}

/// Builds the classification of every packet id of every version pair from the name tables,
/// the families list and the superset rule, indexed by source id.
fn build_packet_mappings() -> Vec<Vec<PacketMapping>> {
    let mut mappings = Vec::with_capacity(2 * 2 * PACKET_ID_COMBINATIONS.len());
    for source in [GameVersion::V26_3, GameVersion::V26_4] {
        for target in [GameVersion::V26_3, GameVersion::V26_4] {
            for &(state, direction) in PACKET_ID_COMBINATIONS {
                let Some(source_table) = version_ids::table(source.family(), state, direction)
                else {
                    mappings.push(Vec::new());
                    continue;
                };
                let target_table = version_ids::table(target.family(), state, direction);
                let mut entries = vec![
                    PacketMapping {
                        name: "",
                        target_id: -1,
                        needs_payload: false,
                    };
                    source_table.packets.len()
                ];
                for &(name, id) in source_table.packets {
                    let Ok(index) = usize::try_from(id) else {
                        continue;
                    };
                    let Some(entry) = entries.get_mut(index) else {
                        continue;
                    };
                    let needs_payload = if source == target {
                        state == "play"
                            && direction == "clientbound"
                            && superset_payload(Some(name))
                    } else {
                        TRANSLATED_FAMILIES.contains(&(state, direction, name))
                            || (state == "play"
                                && direction == "clientbound"
                                && name == "minecraft:commands")
                    };
                    *entry = PacketMapping {
                        name,
                        target_id: target_table
                            .and_then(|table| table.id_of(name))
                            .unwrap_or(-1),
                        needs_payload,
                    };
                }
                mappings.push(entries);
            }
        }
    }
    mappings
}

/// Every version pair's packet classification, built once and shared by all sessions.
static PACKET_MAPPINGS: OnceLock<Vec<Vec<PacketMapping>>> = OnceLock::new();

/// The classification of packet `id` translated from `source` to `target`, or `None` when
/// `source` has no such packet id in this state and direction.
fn packet_mapping(
    source: GameVersion,
    target: GameVersion,
    state: &str,
    direction: &str,
    id: i32,
) -> Option<&'static PacketMapping> {
    let combination = combination_index(state, direction)?;
    let pair = (version_index(source) * 2 + version_index(target)) * PACKET_ID_COMBINATIONS.len();
    let mappings = PACKET_MAPPINGS.get_or_init(build_packet_mappings);
    let entries = mappings.get(pair + combination)?;
    entries.get(usize::try_from(id).ok()?)
}

/// The packet name of a [`State`] in the generated tables.
pub const fn state_name(state: State) -> &'static str {
    match state {
        State::Handshake => "handshake",
        State::Status => "status",
        State::Login => "login",
        State::Configuration => "configuration",
        State::Play => "play",
    }
}

/// A packet whose payload carries ids that depend on the game version.
pub trait VersionTranslate {
    /// Rewrites this packet's ids for `ids`.
    fn translate(&mut self, ids: &IdTranslator) -> Result<(), TranslateError>;
}

/// Rewrites one pre-encoded stack from the source to the target version.
fn translate_stack(
    form: StackForm,
    bytes: &[u8],
    ids: &IdTranslator,
) -> Result<Vec<u8>, TranslateError> {
    let translate =
        crate::types::stack_translate().ok_or(TranslateError::MissingStackTranslator)?;
    translate(form, bytes, ids.source(), ids.target()).map_err(TranslateError::Stack)
}

impl VersionTranslate for EncodedStack {
    fn translate(&mut self, ids: &IdTranslator) -> Result<(), TranslateError> {
        if ids.is_identity() {
            return Ok(());
        }
        *self = Self::from_wire(translate_stack(StackForm::Optional, self.as_bytes(), ids)?);
        Ok(())
    }
}

impl VersionTranslate for EncodedStackTemplate {
    fn translate(&mut self, ids: &IdTranslator) -> Result<(), TranslateError> {
        if ids.is_identity() {
            return Ok(());
        }
        *self = Self::from_wire(translate_stack(StackForm::Template, self.as_bytes(), ids)?);
        Ok(())
    }
}

impl VersionTranslate for EncodedItemCost {
    fn translate(&mut self, ids: &IdTranslator) -> Result<(), TranslateError> {
        if ids.is_identity() {
            return Ok(());
        }
        *self = Self::from_wire(translate_stack(StackForm::ItemCost, self.as_bytes(), ids)?);
        Ok(())
    }
}

impl VersionTranslate for DelimitedStack {
    fn translate(&mut self, ids: &IdTranslator) -> Result<(), TranslateError> {
        if ids.is_identity() {
            return Ok(());
        }
        let mut bytes = Vec::new();
        self.encode(&mut bytes)?;
        let translated = translate_stack(StackForm::Delimited, &bytes, ids)?;
        *self = decode_exact::<DelimitedStack>(&translated)?;
        Ok(())
    }
}

impl VersionTranslate for PlayerAction {
    fn translate(&mut self, _ids: &IdTranslator) -> Result<(), TranslateError> {
        // The action ordinal is written by the packet's version context (see
        // `PlayerActionKind`), the position and face carry no registry id.
        Ok(())
    }
}

/// The registry a statistic's value comes from, by its stat type's name.
fn stat_value_registry(stat_type: &str) -> Option<&'static str> {
    Some(match stat_type {
        "minecraft:mined" => "minecraft:block",
        "minecraft:crafted"
        | "minecraft:used"
        | "minecraft:broken"
        | "minecraft:picked_up"
        | "minecraft:dropped" => "minecraft:item",
        "minecraft:killed" | "minecraft:killed_by" => "minecraft:entity_type",
        "minecraft:custom" => "minecraft:custom_stat",
        _ => return None,
    })
}

impl VersionTranslate for AwardStats {
    fn translate(&mut self, ids: &IdTranslator) -> Result<(), TranslateError> {
        let source = ids.source();
        let mut kept = Vec::with_capacity(self.stats.len());
        for stat in &self.stats {
            // The value's registry depends on the stat type, which is read in the source
            // version first.
            let Some(type_name) = plank_data::translation::entry_name(
                "minecraft:stat_type",
                source,
                stat.stat_type.0,
            ) else {
                continue;
            };
            let Some(value_registry) = stat_value_registry(type_name) else {
                continue;
            };
            let Ok(stat_type) = ids.registry("minecraft:stat_type", stat.stat_type.0) else {
                continue;
            };
            // An entry the target version does not have is left out, never sent with
            // another id.
            let Ok(value) = ids.registry(value_registry, stat.value.0) else {
                continue;
            };
            kept.push(crate::packets::play::StatValue {
                stat_type: VarInt(stat_type),
                value: VarInt(value),
                amount: stat.amount,
            });
        }
        self.stats = kept;
        Ok(())
    }
}

impl VersionTranslate for MoveEntityPos {
    fn translate(&mut self, _ids: &IdTranslator) -> Result<(), TranslateError> {
        // The stepped delta's start-immediately flag is written by the packet's version
        // context; the deltas carry no registry id.
        Ok(())
    }
}

impl VersionTranslate for MoveEntityPosRot {
    fn translate(&mut self, _ids: &IdTranslator) -> Result<(), TranslateError> {
        // Same as `MoveEntityPos`, plus the packed rotation bytes.
        Ok(())
    }
}

impl VersionTranslate for EntityPositionSync {
    fn translate(&mut self, _ids: &IdTranslator) -> Result<(), TranslateError> {
        // The head yaw is written by the packet's version context; the rest carries no
        // registry id.
        Ok(())
    }
}

impl VersionTranslate for Transfer {
    fn translate(&mut self, _ids: &IdTranslator) -> Result<(), TranslateError> {
        // The host, the port and the 26.4 properties are names, not registry ids.
        Ok(())
    }
}

/// Translates a holder set's direct entries; tags carry no id.
fn translate_holder_set(
    set: &mut HolderSet,
    registry: &'static str,
    ids: &IdTranslator,
) -> Result<(), TranslateError> {
    if let HolderSet::Direct(entries) = set {
        for entry in entries {
            *entry = ids.registry(registry, *entry)?;
        }
    }
    Ok(())
}

impl VersionTranslate for SoundEventRef {
    fn translate(&mut self, ids: &IdTranslator) -> Result<(), TranslateError> {
        if let Self::Registry(id) = self {
            let raw = *id;
            match ids.registry("minecraft:sound_event", raw) {
                Ok(translated) => *id = translated,
                Err(error) => {
                    // A sound only the source version has, with a direct form: a 26.3
                    // session's silence id becomes the direct event. The write side stays
                    // direct: `/playsound` deliberately sends a direct holder and the two
                    // cannot be told apart on the wire.
                    let entry = translation::entry_name("minecraft:sound_event", ids.source(), raw);
                    if let Some(entry) = entry
                        && entry == translation::SILENT_SOUND
                        && let Ok(location) = Identifier::parse(entry)
                    {
                        *self = Self::Direct {
                            location,
                            fixed_range: None,
                        };
                        return Ok(());
                    }
                    return Err(error);
                }
            }
        }
        Ok(())
    }
}

impl VersionTranslate for ParticleOptions {
    fn translate(&mut self, ids: &IdTranslator) -> Result<(), TranslateError> {
        match self {
            Self::Block(state) | Self::BlockParticle { state, .. } => {
                state.0 = ids.block_state(state.0)?;
            }
            Self::Item(stack) => stack.translate(ids)?,
            // The particle type id is decoded/encoded by the version the payload is read from
            // or written to; the option's shape (colour, trail, vibration) carries no id.
            Self::Simple(_)
            | Self::Trail(_)
            | Self::Vibration(_)
            | Self::EntityEffect(_)
            | Self::Power(_, _)
            | Self::CurrentDown(_)
            | Self::BubbleColumnUp(_)
            | Self::Colored { .. }
            | Self::Dust { .. }
            | Self::DustColorTransition { .. }
            | Self::Spell { .. }
            | Self::SculkCharge(_)
            | Self::Shriek(_)
            | Self::Geyser { .. }
            | Self::GeyserBase { .. }
            | Self::Named(_) => {}
        }
        Ok(())
    }
}

impl VersionTranslate for EntityDataValue {
    fn translate(&mut self, ids: &IdTranslator) -> Result<(), TranslateError> {
        match self {
            Self::BlockState(state) | Self::OptionalBlockState(Some(state)) => {
                *state = ids.block_state(*state)?;
            }
            Self::Particle(particle) => particle.translate(ids)?,
            Self::Particles(particles) => {
                for particle in particles {
                    particle.translate(ids)?;
                }
            }
            Self::VillagerData {
                kind, profession, ..
            } => {
                *kind = ids.registry("minecraft:villager_type", *kind)?;
                *profession = ids.registry("minecraft:villager_profession", *profession)?;
            }
            Self::Variant { serializer, id } => {
                // Values are plain registry ids everywhere except the wire codec
                // (the painting holder writes its id plus one there).
                if let Some((registry, _holder)) = variant_registry(*serializer) {
                    *id = ids.registry(registry, *id)?;
                }
            }
            Self::ItemStack(stack) => stack.translate(ids)?,
            // Other values carry no translated id (enum, pose and direction ids are not
            // registry entries).
            _ => {}
        }
        Ok(())
    }
}

/// The registry behind a variant serializer and whether its wire form is a holder
/// (registry id plus one, the painting variant); the stored value is always the plain
/// registry id.
fn variant_registry(serializer: i32) -> Option<(&'static str, bool)> {
    use entity_data_serializer as s;
    Some(match serializer {
        s::CAT_VARIANT => ("minecraft:cat_variant", false),
        s::CAT_SOUND_VARIANT => ("minecraft:cat_sound_variant", false),
        s::COW_VARIANT => ("minecraft:cow_variant", false),
        s::COW_SOUND_VARIANT => ("minecraft:cow_sound_variant", false),
        s::WOLF_VARIANT => ("minecraft:wolf_variant", false),
        s::WOLF_SOUND_VARIANT => ("minecraft:wolf_sound_variant", false),
        s::FROG_VARIANT => ("minecraft:frog_variant", false),
        s::PIG_VARIANT => ("minecraft:pig_variant", false),
        s::PIG_SOUND_VARIANT => ("minecraft:pig_sound_variant", false),
        s::CHICKEN_VARIANT => ("minecraft:chicken_variant", false),
        s::CHICKEN_SOUND_VARIANT => ("minecraft:chicken_sound_variant", false),
        s::ZOMBIE_NAUTILUS_VARIANT => ("minecraft:zombie_nautilus_variant", false),
        s::PAINTING_VARIANT => ("minecraft:painting_variant", true),
        _ => return None,
    })
}

impl VersionTranslate for BlockUpdate {
    fn translate(&mut self, ids: &IdTranslator) -> Result<(), TranslateError> {
        self.state.0 = ids.block_state(self.state.0)?;
        Ok(())
    }
}

impl VersionTranslate for SectionBlockChange {
    fn translate(&mut self, ids: &IdTranslator) -> Result<(), TranslateError> {
        self.state = ids.block_state(self.state)?;
        Ok(())
    }
}

impl VersionTranslate for SectionBlocksUpdate {
    fn translate(&mut self, ids: &IdTranslator) -> Result<(), TranslateError> {
        for change in &mut self.changes {
            change.translate(ids)?;
        }
        Ok(())
    }
}

impl VersionTranslate for AddTransientBlock {
    fn translate(&mut self, ids: &IdTranslator) -> Result<(), TranslateError> {
        self.block_state.0 = ids.block_state(self.block_state.0)?;
        Ok(())
    }
}

impl VersionTranslate for AddEntity {
    fn translate(&mut self, ids: &IdTranslator) -> Result<(), TranslateError> {
        let entity_type = self.entity_type.0;
        let translated = ids.registry("minecraft:entity_type", entity_type)?;
        self.entity_type.0 = translated;
        // A falling block's `data` is its block state id.
        let name = translation::entry_name("minecraft:entity_type", ids.source(), entity_type);
        if name == Some("minecraft:falling_block") {
            self.data.0 = ids.block_state(self.data.0)?;
        }
        // Remember the canonical type for the entity's later set_entity_data slots, whichever
        // side of the boundary the packet came from.
        let canonical = if ids.source() == ids.canonical {
            entity_type
        } else {
            translated
        };
        ids.remember_entity(self.entity_id.0, canonical);
        Ok(())
    }
}

impl VersionTranslate for RemoveEntities {
    fn translate(&mut self, ids: &IdTranslator) -> Result<(), TranslateError> {
        ids.forget_entities(&self.entity_ids);
        Ok(())
    }
}

impl VersionTranslate for Sound {
    fn translate(&mut self, ids: &IdTranslator) -> Result<(), TranslateError> {
        self.sound.translate(ids)
    }
}

impl VersionTranslate for SoundEntity {
    fn translate(&mut self, ids: &IdTranslator) -> Result<(), TranslateError> {
        self.sound.translate(ids)
    }
}

impl VersionTranslate for StopSound {
    fn translate(&mut self, _ids: &IdTranslator) -> Result<(), TranslateError> {
        // `sound` is an identifier rather than a registry id in both releases.
        Ok(())
    }
}

impl VersionTranslate for LevelParticles {
    fn translate(&mut self, ids: &IdTranslator) -> Result<(), TranslateError> {
        self.particle.translate(ids)
    }
}

/// The spawn info's dimension type is a synchronized-registry holder id; the codec handles
/// the fields one version dropped.
fn translate_spawn_info(spawn: &mut SpawnInfo, ids: &IdTranslator) -> Result<(), TranslateError> {
    spawn.dimension_type.0 = ids.registry("minecraft:dimension_type", spawn.dimension_type.0)?;
    Ok(())
}

impl VersionTranslate for Login {
    fn translate(&mut self, ids: &IdTranslator) -> Result<(), TranslateError> {
        translate_spawn_info(&mut self.spawn, ids)
    }
}

impl VersionTranslate for Respawn {
    fn translate(&mut self, ids: &IdTranslator) -> Result<(), TranslateError> {
        translate_spawn_info(&mut self.spawn, ids)
    }
}

impl VersionTranslate for UpdateMobEffect {
    fn translate(&mut self, ids: &IdTranslator) -> Result<(), TranslateError> {
        self.effect.0 = ids.registry("minecraft:mob_effect", self.effect.0)?;
        Ok(())
    }
}

impl VersionTranslate for RemoveMobEffect {
    fn translate(&mut self, ids: &IdTranslator) -> Result<(), TranslateError> {
        self.effect.0 = ids.registry("minecraft:mob_effect", self.effect.0)?;
        Ok(())
    }
}

impl VersionTranslate for OpenScreen {
    fn translate(&mut self, ids: &IdTranslator) -> Result<(), TranslateError> {
        self.menu_type.0 = ids.registry("minecraft:menu", self.menu_type.0)?;
        Ok(())
    }
}

impl VersionTranslate for SetEntityData {
    fn translate(&mut self, ids: &IdTranslator) -> Result<(), TranslateError> {
        if ids.is_identity() {
            return Ok(());
        }
        let entity = self.entity_id.0;
        let mut items = Vec::with_capacity(self.items.len());
        for mut item in std::mem::take(&mut self.items) {
            // A slot the session's version has no accessor for is dropped: the client indexes
            // its accessor array by the wire index, so an unknown index is out of bounds.
            let Some(index) = ids.entity_data_index(entity, item.index) else {
                continue;
            };
            item.index = index;
            item.value.translate(ids)?;
            items.push(item);
        }
        self.items = items;
        Ok(())
    }
}

impl VersionTranslate for BlockEvent {
    fn translate(&mut self, ids: &IdTranslator) -> Result<(), TranslateError> {
        self.block.0 = ids.registry("minecraft:block", self.block.0)?;
        Ok(())
    }
}

impl VersionTranslate for LevelEvent {
    fn translate(&mut self, ids: &IdTranslator) -> Result<(), TranslateError> {
        match self.event {
            // The destroy-block particles/sound, the block particles and the brush-complete
            // event carry a block state id in their data.
            2001 | 2014 | 3008 => self.data = ids.block_state(self.data)?,
            // The jukebox plays a song by its `minecraft:jukebox_song` registry id.
            1010 => self.data = ids.registry("minecraft:jukebox_song", self.data)?,
            _ => {}
        }
        Ok(())
    }
}

impl VersionTranslate for Explode {
    fn translate(&mut self, ids: &IdTranslator) -> Result<(), TranslateError> {
        // 26.3's particle and sound are not optional: a silent 26.4 source still writes a
        // sound (which 26.3 then does not play) and a particle.
        if !ids.target().at_least(GameVersion::V26_4) {
            self.explosion_particle
                .get_or_insert(ParticleOptions::EXPLOSION);
            self.explosion_sound.get_or_insert(SoundEventRef::Registry(
                crate::packets::play::explosion::explosion_sound::GENERIC_EXPLODE,
            ));
        }
        if let Some(particle) = &mut self.explosion_particle {
            particle.translate(ids)?;
        }
        if let Some(sound) = &mut self.explosion_sound {
            sound.translate(ids)?;
        }
        for weighted in &mut self.block_particles {
            weighted.info.particle.translate(ids)?;
        }
        Ok(())
    }
}

/// Entries of one block container (`PalettedContainer` of a section).
const BLOCK_CONTAINER_ENTRIES: usize = 4096;

/// Entries of one biome container of `version`: 64 in 26.3 (4×4×4 cells, also 26.4's noise
/// biomes) and 4096 in 26.4 (one per block, `Strategy.createForBiomes`). A session always runs
/// with a world of its own version, so the session's version is the byte layout.
const fn biome_container_entries(version: GameVersion) -> usize {
    match version {
        GameVersion::V26_3 => 64,
        GameVersion::V26_4 => 4096,
    }
}

/// The widest indirect biome palette of `version`: 26.3 goes to the global palette past 3
/// bits, 26.4 past 8.
const fn biome_indirect_bits(version: GameVersion) -> u8 {
    match version {
        GameVersion::V26_3 => 3,
        GameVersion::V26_4 => 8,
    }
}

/// Which registry a section's paletted container holds.
#[derive(Clone, Copy)]
enum ContainerKind {
    /// Block states, translated as global block state ids.
    Blocks,
    /// Biomes, translated as `minecraft:worldgen/biome` registry ids.
    Biomes,
}

impl VersionTranslate for LevelChunkWithLight {
    fn translate(&mut self, ids: &IdTranslator) -> Result<(), TranslateError> {
        // The sections are opaque in the packet type; each is a pair of paletted containers
        // (blocks then biomes), so the bytes are walked to the end and each container is
        // rewritten in place. The light arrays hold no registry id and are left untouched.
        self.chunk.sections.0 = translate_sections(&self.chunk.sections.0, ids)?;
        Ok(())
    }
}

impl VersionTranslate for ChunksBiomes {
    fn translate(&mut self, ids: &IdTranslator) -> Result<(), TranslateError> {
        // Each chunk's buffer is the biome containers of its sections, bottom first, with
        // no count on the wire: walk container by container to the end like the sections
        // of a chunk packet.
        for chunk in &mut self.chunks {
            let mut input = chunk.buffer.0.as_slice();
            let mut out = Vec::with_capacity(chunk.buffer.0.len());
            while !input.is_empty() {
                translate_container(&mut input, &mut out, ContainerKind::Biomes, ids)?;
            }
            chunk.buffer = ByteArray(out);
        }
        Ok(())
    }
}

/// Rewrites every id of a serialized section list (`ChunkData::sections`).
fn translate_sections(bytes: &[u8], ids: &IdTranslator) -> Result<Vec<u8>, TranslateError> {
    let mut input = bytes;
    let mut out = Vec::with_capacity(bytes.len());
    // A section is two i16 counts, then the block and the biome container. There is no count
    // on the wire, but every container is self-describing, so the list ends when input does.
    while !input.is_empty() {
        copy_bytes(&mut input, &mut out, 4)?;
        translate_container(&mut input, &mut out, ContainerKind::Blocks, ids)?;
        translate_container(&mut input, &mut out, ContainerKind::Biomes, ids)?;
    }
    Ok(out)
}

/// Copies `count` bytes from `input` to `out`.
fn copy_bytes(input: &mut &[u8], out: &mut Vec<u8>, count: usize) -> Result<(), TranslateError> {
    if input.len() < count {
        return Err(DecodeError::UnexpectedEof.into());
    }
    let (head, rest) = input.split_at(count);
    out.extend_from_slice(head);
    *input = rest;
    Ok(())
}

/// Rewrites one paletted container: the palette entries of a single-value or indirect palette,
/// or every packed value of a direct (global) palette. The packed words of an indirect palette
/// index the palette, so they are copied unchanged.
fn translate_container(
    input: &mut &[u8],
    out: &mut Vec<u8>,
    kind: ContainerKind,
    ids: &IdTranslator,
) -> Result<(), TranslateError> {
    let entries = match kind {
        ContainerKind::Blocks => BLOCK_CONTAINER_ENTRIES,
        ContainerKind::Biomes => biome_container_entries(ids.session()),
    };
    let translate = |id: i32| match kind {
        ContainerKind::Blocks => ids.block_state(id),
        ContainerKind::Biomes => ids.registry("minecraft:worldgen/biome", id),
    };

    let bits = u8::decode(input)?;
    bits.encode(out)?;
    if bits == 0 {
        // Single-value palette: one id, no packed data.
        let value = VarInt::decode(input)?.0;
        VarInt(translate(value)?).encode(out)?;
        return Ok(());
    }

    // A wide palette (blocks above 8 bits, biomes above their version's indirect maximum) is
    // the direct global palette: the wire form has no palette length or entries.
    let direct = match kind {
        ContainerKind::Blocks => bits > 8,
        ContainerKind::Biomes => bits > biome_indirect_bits(ids.session()),
    };
    let palette_len = if direct {
        0
    } else {
        let palette_len = VarInt::decode(input)?.0;
        let palette_len = usize::try_from(palette_len)
            .map_err(|_| DecodeError::InvalidLength(i64::from(palette_len)))?;
        VarInt(i32::try_from(palette_len).unwrap_or(i32::MAX)).encode(out)?;
        for _ in 0..palette_len {
            let value = VarInt::decode(input)?.0;
            VarInt(translate(value)?).encode(out)?;
        }
        palette_len
    };

    let bits = usize::from(bits);
    let per_long = 64 / bits;
    let longs = entries.div_ceil(per_long);
    if palette_len > 0 {
        // Indirect palette: the words index the translated palette.
        copy_bytes(input, out, longs * 8)?;
        return Ok(());
    }
    // Direct (global) palette: every packed value is an id of its own.
    let mask = (1u64 << bits) - 1;
    for _ in 0..longs {
        let word = u64::decode(input)?;
        let mut translated_word = 0u64;
        for slot in 0..per_long {
            if slot * bits >= 64 {
                break;
            }
            let value = i32::try_from((word >> (slot * bits)) & mask).unwrap_or(i32::MAX);
            let translated = u64::try_from(translate(value)?).unwrap_or(0);
            translated_word |= (translated & mask) << (slot * bits);
        }
        translated_word.encode(out)?;
    }
    Ok(())
}

/// The registry of argument parser types.
const ARGUMENT_TYPE_REGISTRY: &str = "minecraft:command_argument_type";

/// The name of registry `id` in `version` (see [`translation::entry_name`]).
fn registry_name(registry: &'static str, version: GameVersion, id: i32) -> Option<&'static str> {
    translation::entry_name(registry, version, id)
}

/// The id of registry entry `name` in `version` (see [`translation::entry_id`]).
fn registry_id(registry: &'static str, version: GameVersion, name: &str) -> Option<i32> {
    translation::entry_id(registry, version, name)
}

/// Reads the string kind of `brigadier:string` properties.
fn string_kind(properties: &[u8]) -> Result<i32, TranslateError> {
    let mut input = properties;
    let kind = VarInt::decode(&mut input)?.0;
    if !input.is_empty() {
        return Err(DecodeError::TrailingBytes(input.len()).into());
    }
    Ok(kind)
}

/// Translates one argument node's parser id and properties.
fn translate_command_parser(
    parser: &mut ArgumentParser,
    ids: &IdTranslator,
) -> Result<(), TranslateError> {
    let source = ids.source();
    let target = ids.target();
    let name = registry_name(ARGUMENT_TYPE_REGISTRY, source, parser.id).ok_or(
        TranslateError::NoTranslation {
            registry: ARGUMENT_TYPE_REGISTRY,
            id: parser.id,
            version: source.family(),
        },
    )?;
    // A resource argument names its registry in its properties. 26.4 merged the parsers that
    // 26.3 picks per argument, so the registry is what tells them apart on the way back.
    let named_registry = if matches!(
        name,
        "minecraft:resource"
            | "minecraft:resource_or_tag"
            | "minecraft:resource_key"
            | "minecraft:resource_or_tag_key"
            | "minecraft:resource_selector"
    ) {
        let mut input = parser.properties.as_slice();
        Identifier::decode(&mut input).ok().map(|id| id.to_string())
    } else {
        None
    };
    // The string argument changed shape: 26.3 has one parser with a kind, 26.4 has one parser
    // per kind and no properties.
    let (target_name, properties) = match name {
        "brigadier:string" => {
            let target_name = match string_kind(&parser.properties)? {
                0 => "minecraft:word",
                1 => "minecraft:quoted_string",
                2 => "minecraft:greedy_string",
                other => {
                    return Err(DecodeError::InvalidValue {
                        what: "string argument kind",
                        value: other.into(),
                    }
                    .into());
                }
            };
            (target_name, Vec::new())
        }
        "minecraft:word" | "minecraft:quoted_string" | "minecraft:greedy_string" => {
            if !parser.properties.is_empty() {
                return Err(DecodeError::TrailingBytes(parser.properties.len()).into());
            }
            let kind = match name {
                "minecraft:word" => 0,
                "minecraft:quoted_string" => 1,
                _ => 2,
            };
            let mut properties = Vec::new();
            VarInt(kind).encode(&mut properties)?;
            ("brigadier:string", properties)
        }
        other => {
            let mut input = parser.properties.as_slice();
            let properties =
                command::Props::read(command::property_layout(source, other), &mut input)?;
            if !input.is_empty() {
                return Err(DecodeError::TrailingBytes(input.len()).into());
            }
            let mut encoded = Vec::new();
            properties.write(command::property_layout(target, other), &mut encoded)?;
            (other, encoded)
        }
    };
    // A parser renamed or merged between the releases resolves through the LEGACY decisions
    // when the direct name is absent from the target version.
    let target_name = if target == GameVersion::V26_3 {
        // The registry decides which of the merged 26.3 parsers this argument had; without
        // one, the LEGACY decision is the fallback.
        legacy_parser(name, named_registry.as_deref()).unwrap_or_else(|| {
            translation::LEGACY
                .iter()
                .find(|entry| {
                    entry.registry == ARGUMENT_TYPE_REGISTRY
                        && entry.canonical.contains(&target_name)
                })
                .map_or(target_name, |entry| entry.entry)
        })
    } else if registry_id(ARGUMENT_TYPE_REGISTRY, target, target_name).is_some() {
        target_name
    } else {
        translation::LEGACY
            .iter()
            .find(|entry| entry.registry == ARGUMENT_TYPE_REGISTRY && entry.entry == target_name)
            .and_then(|entry| entry.canonical.first().copied())
            .unwrap_or(target_name)
    };
    let target_id = registry_id(ARGUMENT_TYPE_REGISTRY, target, target_name).ok_or(
        TranslateError::NoTranslation {
            registry: ARGUMENT_TYPE_REGISTRY,
            id: parser.id,
            version: target.family(),
        },
    )?;
    parser.id = target_id;
    parser.properties = properties;
    Ok(())
}

/// The 26.3 parser of a canonical resource argument, by the registry it names: 26.4 merged
/// `resource`/`resource_key` and `resource_or_tag`/`resource_or_tag_key`, which 26.3 picks per
/// argument (26.3 also has no tag form for the effect argument).
fn legacy_parser(name: &str, registry: Option<&str>) -> Option<&'static str> {
    match (name, registry?) {
        (
            "minecraft:resource",
            "minecraft:worldgen/structure"
            | "minecraft:advancement"
            | "minecraft:recipe"
            | "minecraft:worldgen/template_pool",
        ) => Some("minecraft:resource_key"),
        ("minecraft:resource_or_tag", "minecraft:worldgen/structure") => {
            Some("minecraft:resource_or_tag_key")
        }
        // 26.3's effect argument took a bare effect, and the other merged pairs keep the
        // base form 26.3 also has.
        ("minecraft:resource_or_tag", "minecraft:mob_effect") | ("minecraft:resource", _) => {
            Some("minecraft:resource")
        }
        ("minecraft:resource_or_tag", _) => Some("minecraft:resource_or_tag"),
        _ => None,
    }
}

impl VersionTranslate for Commands {
    fn translate(&mut self, ids: &IdTranslator) -> Result<(), TranslateError> {
        for node in &mut self.nodes {
            if let CommandNodeKind::Argument { parser, .. } = &mut node.kind {
                translate_command_parser(parser, ids)?;
            }
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------------------------------
// Item stacks in inventory, equipment and specialty packets
// ---------------------------------------------------------------------------------------------

impl VersionTranslate for HashedStack {
    fn translate(&mut self, ids: &IdTranslator) -> Result<(), TranslateError> {
        let Some(item) = &mut self.0 else {
            return Ok(());
        };
        item.item = ids.registry("minecraft:item", item.item)?;
        for component in &mut item.added {
            component.component_type =
                ids.registry("minecraft:data_component_type", component.component_type)?;
        }
        for removed in &mut item.removed {
            *removed = ids.registry("minecraft:data_component_type", *removed)?;
        }
        Ok(())
    }
}

impl VersionTranslate for ContainerClick {
    fn translate(&mut self, ids: &IdTranslator) -> Result<(), TranslateError> {
        for changed in &mut self.changed_slots {
            changed.stack.translate(ids)?;
        }
        self.carried.translate(ids)
    }
}

impl VersionTranslate for ContainerSetContent {
    fn translate(&mut self, ids: &IdTranslator) -> Result<(), TranslateError> {
        for stack in &mut self.items {
            stack.translate(ids)?;
        }
        self.carried.translate(ids)
    }
}

impl VersionTranslate for ContainerSetSlot {
    fn translate(&mut self, ids: &IdTranslator) -> Result<(), TranslateError> {
        self.stack.translate(ids)
    }
}

impl VersionTranslate for MerchantOffer {
    fn translate(&mut self, ids: &IdTranslator) -> Result<(), TranslateError> {
        self.buy_a.translate(ids)?;
        self.sell.translate(ids)?;
        if let Some(buy_b) = &mut self.buy_b {
            buy_b.translate(ids)?;
        }
        Ok(())
    }
}

impl VersionTranslate for MerchantOffers {
    fn translate(&mut self, ids: &IdTranslator) -> Result<(), TranslateError> {
        for offer in &mut self.offers {
            offer.translate(ids)?;
        }
        Ok(())
    }
}

impl VersionTranslate for SetCursorItem {
    fn translate(&mut self, ids: &IdTranslator) -> Result<(), TranslateError> {
        self.stack.translate(ids)
    }
}

impl VersionTranslate for SetPlayerInventory {
    fn translate(&mut self, ids: &IdTranslator) -> Result<(), TranslateError> {
        self.stack.translate(ids)
    }
}

impl VersionTranslate for SetCreativeModeSlot {
    fn translate(&mut self, ids: &IdTranslator) -> Result<(), TranslateError> {
        self.stack.translate(ids)
    }
}

impl VersionTranslate for EquipmentEntry {
    fn translate(&mut self, ids: &IdTranslator) -> Result<(), TranslateError> {
        self.stack.translate(ids)
    }
}

impl VersionTranslate for SetEquipment {
    fn translate(&mut self, ids: &IdTranslator) -> Result<(), TranslateError> {
        for entry in &mut self.entries {
            entry.translate(ids)?;
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------------------------------
// Advancements
// ---------------------------------------------------------------------------------------------

impl VersionTranslate for DisplayInfo {
    fn translate(&mut self, ids: &IdTranslator) -> Result<(), TranslateError> {
        self.icon.translate(ids)
    }
}

impl VersionTranslate for AdvancementUpdate {
    fn translate(&mut self, ids: &IdTranslator) -> Result<(), TranslateError> {
        if let Some(display) = &mut self.display {
            display.translate(ids)?;
        }
        Ok(())
    }
}

impl VersionTranslate for UpdateAdvancements {
    fn translate(&mut self, ids: &IdTranslator) -> Result<(), TranslateError> {
        for positioned in &mut self.added {
            positioned.advancement.translate(ids)?;
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------------------------------
// Recipe and slot displays
// ---------------------------------------------------------------------------------------------

impl VersionTranslate for SlotDisplay {
    fn translate(&mut self, ids: &IdTranslator) -> Result<(), TranslateError> {
        match self {
            Self::Empty | Self::AnyFuel => {}
            Self::WithAnyPotion(inner) => inner.translate(ids)?,
            Self::OnlyWithComponent { source, component } => {
                source.translate(ids)?;
                *component = ids.registry("minecraft:data_component_type", *component)?;
            }
            Self::Item(item) => *item = ids.registry("minecraft:item", *item)?,
            Self::ItemStack(stack) => stack.translate(ids)?,
            Self::Tag(set) => translate_holder_set(set, "minecraft:item", ids)?,
            Self::Dyed { dye, target } => {
                dye.translate(ids)?;
                target.translate(ids)?;
            }
            Self::SmithingTrim {
                base,
                material,
                pattern,
            } => {
                base.translate(ids)?;
                material.translate(ids)?;
                if let TrimPatternRef::Registry(id) = pattern {
                    *id = ids.registry("minecraft:trim_pattern", *id)?;
                }
            }
            Self::WithRemainder { input, remainder } => {
                input.translate(ids)?;
                remainder.translate(ids)?;
            }
            Self::Composite(contents) => {
                for display in contents {
                    display.translate(ids)?;
                }
            }
        }
        Ok(())
    }
}

impl VersionTranslate for RecipeDisplay {
    fn translate(&mut self, ids: &IdTranslator) -> Result<(), TranslateError> {
        let slots = |displays: &mut [SlotDisplay]| -> Result<(), TranslateError> {
            for display in displays {
                display.translate(ids)?;
            }
            Ok(())
        };
        match self {
            Self::CraftingShapeless {
                ingredients,
                result,
                station,
            }
            | Self::CraftingShaped {
                ingredients,
                result,
                station,
                ..
            } => {
                slots(ingredients)?;
                result.translate(ids)?;
                station.translate(ids)?;
            }
            Self::Furnace {
                ingredient,
                fuel,
                result,
                station,
                ..
            } => {
                ingredient.translate(ids)?;
                fuel.translate(ids)?;
                result.translate(ids)?;
                station.translate(ids)?;
            }
            Self::Stonecutter {
                input,
                result,
                station,
            } => {
                input.translate(ids)?;
                result.translate(ids)?;
                station.translate(ids)?;
            }
            Self::Smithing {
                template,
                base,
                addition,
                result,
                station,
            } => {
                template.translate(ids)?;
                base.translate(ids)?;
                addition.translate(ids)?;
                result.translate(ids)?;
                station.translate(ids)?;
            }
        }
        Ok(())
    }
}

impl VersionTranslate for RecipeDisplayEntry {
    fn translate(&mut self, ids: &IdTranslator) -> Result<(), TranslateError> {
        self.display.translate(ids)?;
        if let Some(requirements) = &mut self.crafting_requirements {
            for set in requirements {
                translate_holder_set(set, "minecraft:item", ids)?;
            }
        }
        Ok(())
    }
}

impl VersionTranslate for PlaceGhostRecipe {
    fn translate(&mut self, ids: &IdTranslator) -> Result<(), TranslateError> {
        self.display.translate(ids)
    }
}

impl VersionTranslate for RecipeBookAddEntry {
    fn translate(&mut self, ids: &IdTranslator) -> Result<(), TranslateError> {
        self.contents.translate(ids)
    }
}

impl VersionTranslate for RecipeBookAdd {
    fn translate(&mut self, ids: &IdTranslator) -> Result<(), TranslateError> {
        for entry in &mut self.entries {
            entry.translate(ids)?;
        }
        Ok(())
    }
}

impl VersionTranslate for StonecutterEntry {
    fn translate(&mut self, ids: &IdTranslator) -> Result<(), TranslateError> {
        translate_holder_set(&mut self.input, "minecraft:item", ids)?;
        self.display.translate(ids)
    }
}

impl VersionTranslate for UpdateRecipes {
    fn translate(&mut self, ids: &IdTranslator) -> Result<(), TranslateError> {
        for set in &mut self.property_sets {
            for item in &mut set.items {
                item.0 = ids.registry("minecraft:item", item.0)?;
            }
        }
        for entry in &mut self.stonecutter {
            entry.translate(ids)?;
        }
        Ok(())
    }
}

/// Decodes a canonical packet body, translates it and re-encodes it, or returns `None` when the
/// family has no translator yet (the body is copied unchanged).
/// The packets the adapter rewrites field by field: one entry per family, `(state,
/// direction, packet name)`.
macro_rules! families {
    ($($state:literal, $direction:literal, $name:literal => $ty:ty),* $(,)?) => {
        /// The packets the adapter rewrites field by field, `(state, direction, name)`.
        pub(crate) const TRANSLATED_FAMILIES: &[(&str, &str, &str)] = &[
            $(($state, $direction, $name)),*
        ];

        /// The same list under the name the tests use.
        #[cfg(test)]
        pub(crate) const TRANSLATED_PACKETS: &[(&str, &str, &str)] = TRANSLATED_FAMILIES;

        /// Rewrites one packet family; `None` when `name` has no family.
        fn translate_family(
            state: &'static str,
            direction: &'static str,
            name: &'static str,
            body: &[u8],
            ids: &IdTranslator,
        ) -> Result<Option<Vec<u8>>, TranslateError> {
            match (state, direction, name) {
                $(($state, $direction, $name) => {
                    let mut packet = decode_exact::<$ty>(body)?;
                    packet.translate(ids)?;
                    let mut out = Vec::with_capacity(body.len());
                    packet.encode(&mut out)?;
                    Ok(Some(out))
                })*
                _ => Ok(None),
            }
        }
    };
}

families! {
    "play", "clientbound", "minecraft:block_update" => BlockUpdate,
    "play", "clientbound", "minecraft:section_blocks_update" => SectionBlocksUpdate,
    "play", "clientbound", "minecraft:add_transient_block" => AddTransientBlock,
    "play", "clientbound", "minecraft:add_entity" => AddEntity,
    "play", "clientbound", "minecraft:entity_position_sync" => EntityPositionSync,
    "play", "clientbound", "minecraft:move_entity_pos" => MoveEntityPos,
    "play", "clientbound", "minecraft:move_entity_pos_rot" => MoveEntityPosRot,
    "play", "clientbound", "minecraft:remove_entities" => RemoveEntities,
    "play", "clientbound", "minecraft:sound" => Sound,
    "play", "clientbound", "minecraft:sound_entity" => SoundEntity,
    "play", "clientbound", "minecraft:stop_sound" => StopSound,
    "play", "clientbound", "minecraft:level_particles" => LevelParticles,
    "play", "clientbound", "minecraft:update_mob_effect" => UpdateMobEffect,
    "play", "clientbound", "minecraft:remove_mob_effect" => RemoveMobEffect,
    "play", "clientbound", "minecraft:open_screen" => OpenScreen,
    "play", "clientbound", "minecraft:set_entity_data" => SetEntityData,
    "play", "clientbound", "minecraft:block_event" => BlockEvent,
    "play", "clientbound", "minecraft:level_event" => LevelEvent,
    "play", "clientbound", "minecraft:explode" => Explode,
    "play", "clientbound", "minecraft:level_chunk_with_light" => LevelChunkWithLight,
    "play", "clientbound", "minecraft:chunks_biomes" => ChunksBiomes,
    "play", "clientbound", "minecraft:container_set_content" => ContainerSetContent,
    "play", "clientbound", "minecraft:container_set_slot" => ContainerSetSlot,
    "play", "clientbound", "minecraft:merchant_offers" => MerchantOffers,
    "play", "clientbound", "minecraft:set_cursor_item" => SetCursorItem,
    "play", "clientbound", "minecraft:set_player_inventory" => SetPlayerInventory,
    "play", "clientbound", "minecraft:set_equipment" => SetEquipment,
    "play", "clientbound", "minecraft:update_advancements" => UpdateAdvancements,
    "play", "clientbound", "minecraft:place_ghost_recipe" => PlaceGhostRecipe,
    "play", "clientbound", "minecraft:recipe_book_add" => RecipeBookAdd,
    "play", "clientbound", "minecraft:update_recipes" => UpdateRecipes,
    "play", "serverbound", "minecraft:player_action" => PlayerAction,
    "play", "serverbound", "minecraft:set_creative_mode_slot" => SetCreativeModeSlot,
    "play", "serverbound", "minecraft:container_click" => ContainerClick,
    "play", "clientbound", "minecraft:award_stats" => AwardStats,
    "play", "clientbound", "minecraft:transfer" => Transfer,
    "play", "clientbound", "minecraft:login" => Login,
    "play", "clientbound", "minecraft:respawn" => Respawn,
}

fn translate_payload(
    state: &'static str,
    direction: &'static str,
    name: &'static str,
    body: &[u8],
    ids: &IdTranslator,
) -> Result<Option<Vec<u8>>, TranslateError> {
    // The command tree's argument properties are laid out by the parser names of the version
    // the bytes came from, so the decode is version-aware.
    if state == "play" && direction == "clientbound" && name == "minecraft:commands" {
        let mut input = body;
        let mut packet = Commands::decode_for(ids.source(), &mut input)?;
        if !input.is_empty() {
            return Err(DecodeError::TrailingBytes(input.len()).into());
        }
        packet.translate(ids)?;
        let mut out = Vec::with_capacity(body.len());
        packet.encode(&mut out)?;
        return Ok(Some(out));
    }
    translate_family(state, direction, name, body, ids)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::packets::play::GlobalPos;
    use crate::{Decode, Packet, encode_packet};
    use plank_types::{BlockPos, Identifier};

    /// The first 26.3 id whose 26.4 id differs, `(26.3, 26.4)`.
    fn first_shifted_registry(registry: &str) -> (i32, i32) {
        plank_mojang::testing::install_registries().expect("official server jar");
        let table = translation::registry(registry).unwrap();
        for (old, new) in table.from_26_3.iter().enumerate() {
            if let Some(new) = new
                && usize::try_from(*new).unwrap() != old
            {
                return (i32::try_from(old).unwrap(), i32::try_from(*new).unwrap());
            }
        }
        panic!("{registry} has no shifted id");
    }

    /// A shifted particle type whose both ids are modelled simple particles (so the
    /// canonical codec accepts the source value).
    fn shifted_simple_particle() -> (i32, i32) {
        let simple = &crate::packets::play::particles::particle_type::SIMPLE;
        let table = translation::registry("minecraft:particle_type").unwrap();
        for (old, new) in table.from_26_3.iter().enumerate() {
            let old = i32::try_from(old).unwrap();
            let Some(new) = new.and_then(|new| i32::try_from(new).ok()) else {
                continue;
            };
            if old != new && simple.contains(&old) && simple.contains(&new) {
                return (old, new);
            }
        }
        panic!("no shifted simple particle");
    }

    fn first_shifted_state() -> (i32, i32) {
        for (old, new) in translation::BLOCK_STATES.from_26_3.iter().enumerate() {
            if let Some(new) = new
                && usize::try_from(*new).unwrap() != old
            {
                return (i32::try_from(old).unwrap(), i32::try_from(*new).unwrap());
            }
        }
        panic!("no shifted block state");
    }

    fn adapter() -> VersionAdapter {
        plank_mojang::testing::install_registries().expect("official server jar");
        // A non-identity adapter: the 26.3 tables as the source and the 26.4 tables as the
        // target, independent of which version is compiled in as canonical.
        VersionAdapter::explicit(GameVersion::V26_3, GameVersion::V26_4)
    }

    /// The bytes of one clientbound play packet as `version` would encode them (the packet's id
    /// from that version's table, its body from the canonical codec).
    fn encode_in<P: crate::Packet + Encode>(version: GameVersion, packet: &P) -> Vec<u8> {
        let canonical = version_ids::table(plank_data::version::NAME, "play", "clientbound")
            .unwrap()
            .name_of(P::ID)
            .unwrap();
        let id = version_ids::table(version.family(), "play", "clientbound")
            .unwrap()
            .id_of(canonical)
            .unwrap();
        let mut out = Vec::new();
        VarInt(id).encode(&mut out).unwrap();
        packet.encode(&mut out).unwrap();
        out
    }

    #[allow(
        clippy::needless_pass_by_value,
        reason = "callers pass packet literals for brevity"
    )]
    fn round_trip<P: VersionTranslate + crate::Packet + Encode + Decode + PartialEq + Clone>(
        packet: P,
    ) -> P {
        translate_with(&adapter(), &packet)
    }

    /// Translates one canonical clientbound packet with `adapter` and decodes the result.
    fn translate_with<P: VersionTranslate + crate::Packet + Encode + Decode + PartialEq>(
        adapter: &VersionAdapter,
        packet: &P,
    ) -> P {
        let bytes = encode_in(adapter.canonical(), packet);
        let translated = adapter.clientbound(State::Play, &bytes).unwrap();
        let (id, body) = crate::frame::split_packet_id(&translated).unwrap();
        let name = version_ids::table(plank_data::version::NAME, "play", "clientbound")
            .unwrap()
            .name_of(P::ID)
            .unwrap();
        assert_eq!(
            id,
            version_ids::table(adapter.session().family(), "play", "clientbound")
                .unwrap()
                .id_of(name)
                .unwrap()
        );
        decode_exact::<P>(body).unwrap()
    }

    /// An `add_entity` for `entity` with entity type `entity_type`.
    fn add_entity(entity: i32, entity_type: i32) -> AddEntity {
        AddEntity {
            entity_id: VarInt(entity),
            uuid: uuid::Uuid::nil(),
            entity_type: VarInt(entity_type),
            x: 0.0,
            y: 0.0,
            z: 0.0,
            velocity: crate::types::LpVec3::default(),
            pitch: 0,
            yaw: 0,
            head_yaw: 0,
            data: VarInt(0),
        }
    }

    /// A synched data packet with `(index, value)` items.
    fn entity_data(entity: i32, items: Vec<(u8, EntityDataValue)>) -> SetEntityData {
        SetEntityData {
            entity_id: VarInt(entity),
            items: items
                .into_iter()
                .map(|(index, value)| crate::packets::play::EntityDataItem { index, value })
                .collect(),
        }
    }

    fn entity_type(version: GameVersion, name: &str) -> i32 {
        registry_id("minecraft:entity_type", version, name).unwrap()
    }

    /// The player action ordinals cross the adapter: 26.3's nine actions keep their ordinals
    /// to and from a 26.3 session, 26.4's ten its own, and cancel to a 26.3 session is an
    /// error rather than another number.
    #[test]
    fn player_action_ordinals_translate_through_the_adapter() {
        use crate::packets::play::PlayerActionKind;

        let action = |action| PlayerAction {
            action,
            pos: BlockPos::new(0, 0, 0),
            face: 0,
            sequence: VarInt(0),
        };
        let session = VersionAdapter::new(GameVersion::V26_3);
        for (kind, ordinal) in [
            (PlayerActionKind::StartDestroyBlock, 0),
            (PlayerActionKind::ChangeDestroyDirection, 1),
            (PlayerActionKind::AbortDestroyBlock, 2),
            (PlayerActionKind::StopDestroyBlock, 3),
            (PlayerActionKind::DropAllItems, 4),
            (PlayerActionKind::DropItem, 5),
            (PlayerActionKind::ReleaseUseItem, 6),
            (PlayerActionKind::SwapItemWithOffhand, 7),
            (PlayerActionKind::Stab, 8),
        ] {
            let canonical = encode_packet(&action(kind)).unwrap();
            let sent = session
                .serverbound_to_session(State::Play, &canonical)
                .unwrap();
            let (_, body) = crate::frame::split_packet_id(&sent).unwrap();
            assert_eq!(body[0], ordinal, "{kind:?} to 26.3");
            let back = session.serverbound(State::Play, &sent).unwrap();
            assert_eq!(
                decode_exact::<PlayerAction>(&back[1..]).unwrap().action,
                kind,
                "{kind:?} from 26.3"
            );
        }
        let cancel = encode_packet(&action(PlayerActionKind::CancelUseItem)).unwrap();
        assert!(
            session
                .serverbound_to_session(State::Play, &cancel)
                .is_err(),
            "26.3 has no cancel_use_item"
        );

        let session = VersionAdapter::new(GameVersion::V26_4);
        for (kind, ordinal) in [
            (PlayerActionKind::ReleaseUseItem, 6),
            (PlayerActionKind::CancelUseItem, 7),
            (PlayerActionKind::SwapItemWithOffhand, 8),
            (PlayerActionKind::Stab, 9),
        ] {
            let canonical = encode_packet(&action(kind)).unwrap();
            let sent = session
                .serverbound_to_session(State::Play, &canonical)
                .unwrap();
            let (_, body) = crate::frame::split_packet_id(&sent).unwrap();
            assert_eq!(body[0], ordinal, "{kind:?} to 26.4");
            let back = session.serverbound(State::Play, &sent).unwrap();
            assert_eq!(
                decode_exact::<PlayerAction>(&back[1..]).unwrap().action,
                kind,
                "{kind:?} from 26.4"
            );
        }
    }

    /// Packets whose codec reads the packet version context, directly or through a field
    /// (player action, spawn info, transfer, particles, item stacks, stats): each must be
    /// translated, or a session of another version receives the canonical form.
    const VERSION_SENSITIVE: &[(&str, &str, &str)] = &[
        ("play", "serverbound", "minecraft:player_action"),
        ("play", "clientbound", "minecraft:transfer"),
        ("play", "clientbound", "minecraft:explode"),
        ("play", "clientbound", "minecraft:entity_position_sync"),
        ("play", "clientbound", "minecraft:move_entity_pos"),
        ("play", "clientbound", "minecraft:move_entity_pos_rot"),
        ("play", "clientbound", "minecraft:level_particles"),
        ("play", "clientbound", "minecraft:container_set_content"),
        ("play", "clientbound", "minecraft:container_set_slot"),
        ("play", "clientbound", "minecraft:merchant_offers"),
        ("play", "clientbound", "minecraft:set_cursor_item"),
        ("play", "clientbound", "minecraft:set_player_inventory"),
        ("play", "clientbound", "minecraft:set_equipment"),
        ("play", "serverbound", "minecraft:set_creative_mode_slot"),
        ("play", "serverbound", "minecraft:container_click"),
        ("play", "clientbound", "minecraft:award_stats"),
    ];

    /// The packets translated by a dedicated branch instead of the family table.
    const SPECIAL_PACKETS: &[(&str, &str, &str)] = &[
        ("play", "clientbound", "minecraft:commands"),
        ("play", "clientbound", "minecraft:login"),
        ("play", "clientbound", "minecraft:respawn"),
    ];

    /// Every clientbound packet whose encoder asks for the version, with a sample that sets
    /// the version-only field: a 26.3 session must read its wire form to the last byte.
    #[test]
    #[allow(
        clippy::too_many_lines,
        reason = "one case per version-dependent packet"
    )]
    fn every_version_dependent_encoder_reads_back_in_26_3() {
        use crate::packets::play::{
            DeltaStep, ExplosionParticleInfo, LevelParticles, MoveEntityPos, MoveEntityPosRot,
            PositionPath, PositionStep, StatValue, VecDelta, WeightedExplosionParticle,
        };
        use crate::types::{
            EncodedStack, install_component_value_length, with_stack_decode_version,
        };

        install_items();
        // The stack packets need the component measure; the first one installed wins.
        let _ = install_component_value_length(|component_type, value| {
            let ty = plank_items::ComponentType::from_raw(u32::try_from(component_type).ok()?)?;
            let mut reader = plank_items::wire::Reader::new(value);
            reader
                .nested(|r| plank_items::components::ComponentValue::read_wire(ty, r))
                .ok()?;
            Some(value.len() - reader.remaining().len())
        });
        let adapter = VersionAdapter::new(GameVersion::V26_3);
        let decode = |packet: &[u8], body: &[u8]| {
            let mut full = packet.to_vec();
            full.extend_from_slice(body);
            adapter.clientbound(State::Play, &full).unwrap()
        };
        let check = |name: &str, bytes: Vec<u8>, read: fn(&[u8]) -> bool| {
            let translated = decode(&bytes, &[]);
            let (_, body) = crate::frame::split_packet_id(&translated).unwrap();
            assert!(read(body), "{name}: 26.3 does not read it to the last byte");
        };
        let step = DeltaStep {
            ticks: 2,
            xa: 1,
            ya: 2,
            za: 3,
        };
        let pos = MoveEntityPos {
            entity_id: VarInt(1),
            delta: VecDelta::Stepped {
                steps: vec![step],
                start_immediately: true,
            },
            on_ground: true,
        };
        check(
            "minecraft:move_entity_pos",
            encode_packet(&pos).unwrap(),
            |body| {
                with_stack_decode_version(Some(GameVersion::V26_3), || {
                    decode_exact::<MoveEntityPos>(body)
                })
                .is_ok()
            },
        );
        let rot = MoveEntityPosRot {
            entity_id: VarInt(1),
            delta: VecDelta::Stepped {
                steps: vec![step],
                start_immediately: true,
            },
            yaw: 1,
            pitch: 2,
            on_ground: true,
        };
        check(
            "minecraft:move_entity_pos_rot",
            encode_packet(&rot).unwrap(),
            |body| {
                with_stack_decode_version(Some(GameVersion::V26_3), || {
                    decode_exact::<MoveEntityPosRot>(body)
                })
                .is_ok()
            },
        );
        let sync = EntityPositionSync {
            entity_id: VarInt(1),
            position: PositionPath::Stepped {
                steps: vec![PositionStep {
                    position: plank_types::Vec3::new(1.0, 2.0, 3.0),
                    tick_offset: VarInt(2),
                }],
                start_immediately: true,
            },
            yaw: 4.0,
            pitch: 5.0,
            head_yaw: 6.0,
            on_ground: true,
        };
        check(
            "minecraft:entity_position_sync",
            encode_packet(&sync).unwrap(),
            |body| {
                with_stack_decode_version(Some(GameVersion::V26_3), || {
                    decode_exact::<EntityPositionSync>(body)
                })
                .is_ok()
            },
        );
        let explode = Explode {
            center: plank_types::Vec3::new(1.0, 2.0, 3.0),
            radius: 4.0,
            block_count: 5,
            player_knockback: Some(plank_types::Vec3::new(0.5, 0.5, 0.5)),
            explosion_particle: Some(ParticleOptions::EXPLOSION),
            explosion_sound: Some(SoundEventRef::Registry(1)),
            block_particles: vec![WeightedExplosionParticle {
                info: ExplosionParticleInfo {
                    particle: ParticleOptions::POOF,
                    scaling: 1.0,
                    speed: 1.0,
                },
                weight: VarInt(1),
            }],
            play_sound: true,
        };
        check(
            "minecraft:explode",
            encode_packet(&explode).unwrap(),
            |body| {
                with_stack_decode_version(Some(GameVersion::V26_3), || {
                    decode_exact::<Explode>(body)
                })
                .is_ok()
            },
        );
        let particles = LevelParticles::single(ParticleOptions::CurrentDown(0.5), 0.0, 1.0, 2.0);
        check(
            "minecraft:level_particles",
            encode_packet(&particles).unwrap(),
            |body| {
                with_stack_decode_version(Some(GameVersion::V26_3), || {
                    decode_exact::<LevelParticles>(body)
                })
                .is_ok()
            },
        );
        let transfer = Transfer {
            host: "hub".to_owned(),
            port: VarInt(25565),
            properties: [("a".to_owned(), "b".to_owned())].into(),
        };
        check(
            "minecraft:transfer",
            encode_packet(&transfer).unwrap(),
            |body| {
                with_stack_decode_version(Some(GameVersion::V26_3), || {
                    decode_exact::<Transfer>(body)
                })
                .is_ok()
            },
        );
        let stats = AwardStats {
            stats: vec![StatValue {
                stat_type: VarInt(0),
                value: VarInt(0),
                amount: VarInt(1),
            }],
        };
        check(
            "minecraft:award_stats",
            encode_packet(&stats).unwrap(),
            |body| {
                with_stack_decode_version(Some(GameVersion::V26_3), || {
                    decode_exact::<AwardStats>(body)
                })
                .is_ok()
            },
        );
        let slot = ContainerSetSlot {
            container_id: VarInt(0),
            state_id: VarInt(1),
            slot: 36,
            stack: EncodedStack::from_wire(vec![1, 1, 1, 0, 3, 7]),
        };
        check(
            "minecraft:container_set_slot",
            encode_packet(&slot).unwrap(),
            |body| {
                with_stack_decode_version(Some(GameVersion::V26_3), || {
                    decode_exact::<ContainerSetSlot>(body)
                })
                .is_ok()
            },
        );
    }

    /// Every packet whose codec depends on the version is in the translation table (or has a
    /// dedicated branch), so a new one cannot be forgotten like `player_action` was.
    #[test]
    fn every_version_dependent_codec_is_translated() {
        let mut missing = Vec::new();
        for packet in VERSION_SENSITIVE {
            if !TRANSLATED_PACKETS.contains(packet) && !SPECIAL_PACKETS.contains(packet) {
                missing.push(*packet);
            }
        }
        assert!(missing.is_empty(), "not translated: {missing:?}");
    }

    #[test]
    fn identity_adapter_returns_the_same_bytes() {
        let packet = BlockUpdate {
            pos: BlockPos::new(1, 2, 3),
            state: VarInt(42),
        };
        let bytes = encode_packet(&packet).unwrap();
        let adapter = VersionAdapter::explicit(GameVersion::V26_3, GameVersion::V26_3);
        assert_eq!(adapter.clientbound(State::Play, &bytes).unwrap(), bytes);
        assert_eq!(adapter.serverbound(State::Play, &bytes).unwrap(), bytes);
    }

    #[test]
    fn level_event_data_is_translated() {
        let adapter = VersionAdapter::new(GameVersion::V26_3);
        let translate = |event: LevelEvent| {
            let canonical = encode_packet(&event).unwrap();
            let sent = adapter.clientbound(State::Play, &canonical).unwrap();
            let (_, body) = crate::frame::split_packet_id(&sent).unwrap();
            decode_exact::<LevelEvent>(body).unwrap()
        };
        // 1010: the jukebox song id.
        let (old, new) = first_shifted_registry("minecraft:jukebox_song");
        assert_eq!(
            translate(LevelEvent {
                event: 1010,
                pos: BlockPos::new(0, 0, 0),
                data: new,
                global: false
            })
            .data,
            old
        );
        // 2014 and 3008: a block state id.
        let (old, new) = first_shifted_state();
        for event in [2014, 3008] {
            assert_eq!(
                translate(LevelEvent {
                    event,
                    pos: BlockPos::new(0, 0, 0),
                    data: new,
                    global: false
                })
                .data,
                old,
                "event {event}"
            );
        }
        // Another event's data is not an id and stays as it is.
        assert_eq!(
            translate(LevelEvent {
                event: 1011,
                pos: BlockPos::new(0, 0, 0),
                data: 7,
                global: false
            })
            .data,
            7
        );
    }

    #[test]
    fn packet_ids_are_mapped_by_name_both_ways() {
        let adapter = adapter();
        let old = version_ids::table("26.3", "play", "clientbound").unwrap();
        let new = version_ids::table("26.4", "play", "clientbound").unwrap();
        // add_entity_motion exists only in 26.4 and shifts the ids after it.
        let animate = old.id_of("minecraft:animate").unwrap();
        let expected = new.id_of("minecraft:animate").unwrap();
        assert_ne!(animate, expected);
        assert_eq!(
            adapter
                .session_packet_id(State::Play, "clientbound", animate)
                .unwrap(),
            expected
        );
        assert_eq!(
            adapter
                .canonical_packet_id(State::Play, "clientbound", expected)
                .unwrap(),
            animate
        );
    }

    #[test]
    fn block_update_state_is_translated() {
        let (old, new) = first_shifted_state();
        let packet = BlockUpdate {
            pos: BlockPos::new(4, 5, 6),
            state: VarInt(old),
        };
        let translated = round_trip(packet);
        assert_eq!(translated.state.0, new);
    }

    #[test]
    fn section_blocks_update_translates_every_change() {
        let (old, new) = first_shifted_state();
        let packet = SectionBlocksUpdate {
            section: plank_types::SectionPos::new(0, 0, 0),
            changes: vec![
                SectionBlockChange {
                    x: 1,
                    y: 2,
                    z: 3,
                    state: old,
                },
                SectionBlockChange {
                    x: 4,
                    y: 5,
                    z: 6,
                    state: 0,
                },
            ],
        };
        let translated = round_trip(packet);
        assert_eq!(translated.changes[0].state, new);
        assert_eq!(translated.changes[0].x, 1);
        assert_eq!(translated.changes[1].state, 0);
    }

    #[test]
    fn add_transient_block_state_is_translated() {
        let (old, new) = first_shifted_state();
        let translated = round_trip(AddTransientBlock {
            pos: BlockPos::new(0, 0, 0),
            block_state: VarInt(old),
        });
        assert_eq!(translated.block_state.0, new);
    }

    #[test]
    fn add_entity_type_is_translated() {
        let (old, new) = first_shifted_registry("minecraft:entity_type");
        let packet = AddEntity {
            entity_id: VarInt(7),
            uuid: uuid::Uuid::nil(),
            entity_type: VarInt(old),
            x: 1.0,
            y: 2.0,
            z: 3.0,
            velocity: crate::types::LpVec3::default(),
            pitch: 0,
            yaw: 0,
            head_yaw: 0,
            data: VarInt(0),
        };
        let translated = round_trip(packet);
        assert_eq!(translated.entity_type.0, new);
        assert_eq!(translated.entity_id.0, 7);
    }

    #[test]
    fn sound_event_is_translated() {
        let (old, new) = first_shifted_registry("minecraft:sound_event");
        let packet = Sound {
            sound: SoundEventRef::Registry(old),
            source: VarInt(0),
            x: 0,
            y: 0,
            z: 0,
            volume: 1.0,
            pitch: 1.0,
            seed: 0,
        };
        let translated = round_trip(packet);
        assert_eq!(translated.sound, SoundEventRef::Registry(new));
    }

    /// A sound only 26.3 has (`minecraft:intentionally_empty`) is read as its direct form; a
    /// direct holder is never rewritten to the registry id (a `/playsound` holder is direct on
    /// purpose and the two cannot be told apart).
    #[test]
    fn a_26_3_only_sound_reads_as_direct_and_stays_direct_on_write() {
        let adapter = adapter();
        let silence_26_3 =
            plank_data::registry::static_registry_for(GameVersion::V26_3, "minecraft:sound_event")
                .unwrap()
                .id_of(translation::SILENT_SOUND)
                .unwrap();
        let mut sound = SoundEventRef::Registry(i32::try_from(silence_26_3).unwrap());
        // The test adapter's canonical tables are 26.3, so `ids_to_session` is 26.3 -> 26.4.
        sound.translate(&adapter.ids_to_session()).unwrap();
        assert_eq!(
            sound,
            SoundEventRef::Direct {
                location: Identifier::parse(translation::SILENT_SOUND).unwrap(),
                fixed_range: None,
            }
        );

        let mut direct = sound.clone();
        direct.translate(&adapter.ids_to_canonical()).unwrap();
        assert_eq!(direct, sound);
    }

    #[test]
    fn stop_sound_keeps_the_sound_identifier() {
        let sound = Identifier::minecraft("block.anvil.place").unwrap();
        let translated = round_trip(StopSound {
            source: Some(VarInt(0)),
            sound: Some(sound.clone()),
        });
        assert_eq!(translated.sound, Some(sound));
        assert_eq!(translated.source, Some(VarInt(0)));
    }

    #[test]
    fn level_particles_translates_the_particle() {
        let (old, new) = shifted_simple_particle();
        // Find a shifted particle whose 26.4 id is still a simple particle.
        let packet = LevelParticles::single(ParticleOptions::Simple(old), 0.0, 0.0, 0.0);
        let bytes = encode_in(adapter().canonical(), &packet);
        let translated = adapter().clientbound(State::Play, &bytes).unwrap();
        let (_, body) = crate::frame::split_packet_id(&translated).unwrap();
        let decoded = decode_exact::<LevelParticles>(body).unwrap();
        assert_eq!(decoded.particle, ParticleOptions::Simple(new));
    }

    /// `minecraft:mob_effect` ids did not shift between the two releases, so the effect
    /// packets translate to themselves; the path is still exercised end to end.
    #[test]
    fn mob_effect_packets_round_trip() {
        let table = translation::registry("minecraft:mob_effect").unwrap();
        assert!(
            table
                .from_26_3
                .iter()
                .enumerate()
                .all(|(old, new)| new.is_none_or(|new| usize::try_from(new).unwrap() == old))
        );
        let packet = UpdateMobEffect {
            entity_id: VarInt(1),
            effect: VarInt(3),
            amplifier: VarInt(0),
            duration: VarInt(20),
            flags: 0,
        };
        assert_eq!(round_trip(packet).effect.0, 3);
        let removed = round_trip(RemoveMobEffect {
            entity_id: VarInt(1),
            effect: VarInt(3),
        });
        assert_eq!(removed.effect.0, 3);
    }

    #[test]
    fn open_screen_menu_is_translated() {
        let (old, new) = first_shifted_registry("minecraft:menu");
        let translated = round_trip(OpenScreen {
            container_id: VarInt(1),
            menu_type: VarInt(old),
            title: plank_types::TextComponent::text("x"),
        });
        assert_eq!(translated.menu_type.0, new);
    }

    #[test]
    fn entity_data_block_state_and_particle_are_translated() {
        let (old_state, new_state) = first_shifted_state();
        let (old_particle, new_particle) = shifted_simple_particle();
        let packet = SetEntityData {
            entity_id: VarInt(9),
            items: vec![
                crate::packets::play::EntityDataItem {
                    index: 8,
                    value: EntityDataValue::BlockState(old_state),
                },
                crate::packets::play::EntityDataItem {
                    index: 9,
                    value: EntityDataValue::Particle(ParticleOptions::Simple(old_particle)),
                },
            ],
        };
        let translated = round_trip(packet);
        assert_eq!(
            translated.items[0].value,
            EntityDataValue::BlockState(new_state)
        );
        assert_eq!(
            translated.items[1].value,
            EntityDataValue::Particle(ParticleOptions::Simple(new_particle))
        );
    }

    /// The first shifted `(26.3, 26.4)` id of `registry`, or `(0, 0)` when none shifted.
    fn shifted_or_first(registry: &str) -> (i32, i32) {
        plank_mojang::testing::install_registries().expect("official server jar");
        let table = translation::registry(registry).unwrap();
        for (old, new) in table.from_26_3.iter().enumerate() {
            if let Some(new) = new
                && usize::try_from(*new).unwrap() != old
            {
                return (i32::try_from(old).unwrap(), i32::try_from(*new).unwrap());
            }
        }
        (0, 0)
    }

    #[test]
    fn entity_data_variant_ids_are_translated() {
        use crate::packets::play::EntityDataItem;
        use crate::packets::play::entity::entity_data_serializer as s;
        let cases = [
            (s::CAT_VARIANT, "minecraft:cat_variant", false),
            (s::CAT_SOUND_VARIANT, "minecraft:cat_sound_variant", false),
            (s::COW_VARIANT, "minecraft:cow_variant", false),
            (s::COW_SOUND_VARIANT, "minecraft:cow_sound_variant", false),
            (s::WOLF_VARIANT, "minecraft:wolf_variant", false),
            (s::WOLF_SOUND_VARIANT, "minecraft:wolf_sound_variant", false),
            (s::FROG_VARIANT, "minecraft:frog_variant", false),
            (s::PIG_VARIANT, "minecraft:pig_variant", false),
            (s::PIG_SOUND_VARIANT, "minecraft:pig_sound_variant", false),
            (s::CHICKEN_VARIANT, "minecraft:chicken_variant", false),
            (
                s::CHICKEN_SOUND_VARIANT,
                "minecraft:chicken_sound_variant",
                false,
            ),
            (
                s::ZOMBIE_NAUTILUS_VARIANT,
                "minecraft:zombie_nautilus_variant",
                false,
            ),
            (s::PAINTING_VARIANT, "minecraft:painting_variant", true),
        ];
        for (serializer, registry, holder) in cases {
            let (old, new) = shifted_or_first(registry);
            // Variant values are plain registry ids everywhere except the wire
            // codec, which writes the holder offset for the painting variant.
            let (wire_old, wire_new) = (old, new);
            let packet = SetEntityData {
                entity_id: VarInt(1),
                items: vec![EntityDataItem {
                    index: 0,
                    value: EntityDataValue::Variant {
                        serializer,
                        id: wire_old,
                    },
                }],
            };
            let translated = round_trip(packet);
            let EntityDataValue::Variant { id, .. } = translated.items[0].value else {
                panic!("{registry} did not stay a variant");
            };
            assert_eq!(id, wire_new, "{registry}");
            if holder {
                // The 26.3 wire form of the translated painting variant: plain id + 1.
                let mut out = Vec::new();
                translated.encode(&mut out).unwrap();
                assert_eq!(
                    out,
                    [1, 0, 34, u8::try_from(wire_new + 1).unwrap(), 0xff],
                    "{registry}"
                );
            }
        }
    }

    #[test]
    fn entity_data_villager_data_is_translated() {
        use crate::packets::play::EntityDataItem;
        let (old_kind, new_kind) = shifted_or_first("minecraft:villager_type");
        let (old_profession, new_profession) = shifted_or_first("minecraft:villager_profession");
        let packet = SetEntityData {
            entity_id: VarInt(1),
            items: vec![EntityDataItem {
                index: 0,
                value: EntityDataValue::VillagerData {
                    kind: old_kind,
                    profession: old_profession,
                    level: 2,
                },
            }],
        };
        let translated = round_trip(packet);
        assert_eq!(
            translated.items[0].value,
            EntityDataValue::VillagerData {
                kind: new_kind,
                profession: new_profession,
                level: 2,
            }
        );
    }

    /// 26.4 inserted a zombie slot, so a zombie villager's later slots moved by one.
    #[test]
    fn zombie_villager_data_slots_are_remapped_to_26_4() {
        let adapter = VersionAdapter::explicit(GameVersion::V26_3, GameVersion::V26_4);
        let entity = 7;
        let _ = translate_with(
            &adapter,
            &add_entity(
                entity,
                entity_type(GameVersion::V26_3, "minecraft:zombie_villager"),
            ),
        );
        let villager = EntityDataValue::VillagerData {
            kind: 0,
            profession: 0,
            level: 3,
        };
        let translated = translate_with(
            &adapter,
            &entity_data(
                entity,
                vec![
                    (19, EntityDataValue::Boolean(true)),
                    (20, villager.clone()),
                    (21, EntityDataValue::Boolean(false)),
                ],
            ),
        );
        let slots: Vec<(u8, EntityDataValue)> = translated
            .items
            .into_iter()
            .map(|item| (item.index, item.value))
            .collect();
        assert_eq!(
            slots,
            vec![
                (20, EntityDataValue::Boolean(true)),
                (21, villager),
                (22, EntityDataValue::Boolean(false)),
            ]
        );
    }

    /// The slot 26.4 added has no 26.3 accessor, so it is dropped; the others move back.
    #[test]
    fn zombie_villager_data_slots_are_remapped_to_26_3() {
        let adapter = VersionAdapter::explicit(GameVersion::V26_4, GameVersion::V26_3);
        let entity = 9;
        let _ = translate_with(
            &adapter,
            &add_entity(
                entity,
                entity_type(GameVersion::V26_4, "minecraft:zombie_villager"),
            ),
        );
        let villager = EntityDataValue::VillagerData {
            kind: 0,
            profession: 0,
            level: 1,
        };
        assert_eq!(
            translation::entry_name(
                "minecraft:entity_type",
                GameVersion::V26_4,
                entity_type(GameVersion::V26_4, "minecraft:zombie_villager")
            ),
            Some("minecraft:zombie_villager")
        );
        assert_eq!(
            adapter.ids_to_session().entity_data_index(entity, 20),
            Some(19)
        );
        let translated = translate_with(
            &adapter,
            &entity_data(
                entity,
                vec![
                    // DATA_FROSTBITE_CONVERSION_ID, new in 26.4.
                    (19, EntityDataValue::Boolean(true)),
                    (20, EntityDataValue::Boolean(true)),
                    (21, villager.clone()),
                    (22, EntityDataValue::Boolean(false)),
                ],
            ),
        );
        let slots: Vec<(u8, EntityDataValue)> = translated
            .items
            .into_iter()
            .map(|item| (item.index, item.value))
            .collect();
        assert_eq!(
            slots,
            vec![
                (19, EntityDataValue::Boolean(true)),
                (20, villager),
                (21, EntityDataValue::Boolean(false)),
            ]
        );
        // A plain zombie has the same 26.4 slot, also dropped for 26.3.
        let zombie = 10;
        let _ = translate_with(
            &adapter,
            &add_entity(zombie, entity_type(GameVersion::V26_4, "minecraft:zombie")),
        );
        let translated = translate_with(
            &adapter,
            &entity_data(zombie, vec![(19, EntityDataValue::Boolean(true))]),
        );
        assert!(translated.items.is_empty());
    }

    /// An entity the connection never announced (the session's own player) keeps its slots.
    #[test]
    fn unannounced_entity_keeps_its_data_slots() {
        let translated = round_trip(entity_data(
            1,
            vec![
                (8, EntityDataValue::Float(20.0)),
                (9, EntityDataValue::Int(3)),
            ],
        ));
        let indices: Vec<u8> = translated.items.iter().map(|item| item.index).collect();
        assert_eq!(indices, vec![8, 9]);
    }

    /// Removing an entity forgets its type, so a reused id falls back to identity.
    #[test]
    fn removed_entity_forgets_its_type() {
        let adapter = VersionAdapter::explicit(GameVersion::V26_4, GameVersion::V26_3);
        let entity = 11;
        let _ = translate_with(
            &adapter,
            &add_entity(
                entity,
                entity_type(GameVersion::V26_4, "minecraft:zombie_villager"),
            ),
        );
        let _ = translate_with(
            &adapter,
            &RemoveEntities {
                entity_ids: vec![VarInt(entity)],
            },
        );
        let translated = translate_with(
            &adapter,
            &entity_data(entity, vec![(20, EntityDataValue::Boolean(true))]),
        );
        assert_eq!(translated.items[0].index, 20);
    }

    fn commands_with(parser: ArgumentParser) -> Commands {
        use crate::packets::play::CommandNode;
        Commands {
            nodes: vec![
                CommandNode {
                    kind: CommandNodeKind::Root,
                    executable: false,
                    restricted: false,
                    children: vec![1],
                    redirect: None,
                },
                CommandNode {
                    kind: CommandNodeKind::Argument {
                        name: "x".to_owned(),
                        parser,
                        suggestions: None,
                    },
                    executable: true,
                    restricted: false,
                    children: Vec::new(),
                    redirect: None,
                },
            ],
            root_index: VarInt(0),
        }
    }

    fn argument_id(version: GameVersion, name: &str) -> i32 {
        registry_id(ARGUMENT_TYPE_REGISTRY, version, name).unwrap()
    }

    /// Translates one parser with `ids`.
    fn translate_argument(
        ids: &IdTranslator,
        parser: ArgumentParser,
    ) -> Result<ArgumentParser, TranslateError> {
        let mut parser = parser;
        translate_command_parser(&mut parser, ids)?;
        Ok(parser)
    }

    #[test]
    fn command_argument_ids_and_properties_are_translated() {
        let ids = adapter().ids_to_session();
        // brigadier:string greedy -> minecraft:greedy_string, kind dropped.
        let parser = translate_argument(
            &ids,
            ArgumentParser {
                id: argument_id(GameVersion::V26_3, "brigadier:string"),
                properties: varint(2),
            },
        )
        .unwrap();
        assert_eq!(
            parser.id,
            argument_id(GameVersion::V26_4, "minecraft:greedy_string")
        );
        assert!(parser.properties.is_empty());

        // A renamed parser with unchanged properties.
        let properties = vec![0x03, 0, 0, 0, 1, 0, 0, 0, 2];
        let parser = translate_argument(
            &ids,
            ArgumentParser {
                id: argument_id(GameVersion::V26_3, "brigadier:integer"),
                properties: properties.clone(),
            },
        )
        .unwrap();
        assert_eq!(
            parser.id,
            argument_id(GameVersion::V26_4, "minecraft:integer")
        );
        assert_eq!(parser.properties, properties);

        // A parser only 26.3 has resolves through its LEGACY decision.
        let mut identifier = Vec::new();
        Identifier::parse("minecraft:worldgen/biome")
            .unwrap()
            .encode(&mut identifier)
            .unwrap();
        let parser = translate_argument(
            &ids,
            ArgumentParser {
                id: argument_id(GameVersion::V26_3, "minecraft:resource_key"),
                properties: identifier,
            },
        )
        .unwrap();
        assert_eq!(
            parser.id,
            argument_id(GameVersion::V26_4, "minecraft:resource")
        );
    }

    #[test]
    fn command_argument_ids_translate_back_to_26_3() {
        let ids = adapter().ids_to_canonical();
        // word -> brigadier:string with kind 0.
        let parser = translate_argument(
            &ids,
            ArgumentParser {
                id: argument_id(GameVersion::V26_4, "minecraft:word"),
                properties: Vec::new(),
            },
        )
        .unwrap();
        assert_eq!(
            parser.id,
            argument_id(GameVersion::V26_3, "brigadier:string")
        );
        assert_eq!(parser.properties, varint(0));

        // greedy_string -> kind 2.
        let parser = translate_argument(
            &ids,
            ArgumentParser {
                id: argument_id(GameVersion::V26_4, "minecraft:greedy_string"),
                properties: Vec::new(),
            },
        )
        .unwrap();
        assert_eq!(parser.properties, varint(2));

        // A 26.4-only parser with no LEGACY decision has no 26.3 form.
        assert!(matches!(
            translate_argument(
                &ids,
                ArgumentParser {
                    id: argument_id(GameVersion::V26_4, "minecraft:pattern"),
                    properties: Vec::new(),
                }
            ),
            Err(TranslateError::NoTranslation { .. })
        ));
    }

    /// The `commands` family is wired into the payload dispatch.
    #[test]
    fn commands_packet_is_dispatched_to_the_translator() {
        let packet = commands_with(ArgumentParser {
            id: argument_id(GameVersion::V26_4, "minecraft:entity"),
            properties: vec![0x02],
        });
        let mut body = Vec::new();
        packet.encode(&mut body).unwrap();
        let adapter = VersionAdapter::explicit(GameVersion::V26_4, GameVersion::V26_3);
        let translated = translate_payload(
            "play",
            "clientbound",
            "minecraft:commands",
            &body,
            &adapter.ids_to_session(),
        )
        .unwrap();
        assert!(translated.is_some());
    }

    #[test]
    fn block_event_block_is_translated() {
        let (old, new) = first_shifted_registry("minecraft:block");
        let translated = round_trip(BlockEvent {
            pos: BlockPos::new(1, 2, 3),
            b0: 1,
            b1: 0,
            block: VarInt(old),
        });
        assert_eq!(translated.block.0, new);
    }

    #[test]
    fn explode_particles_and_sound_are_translated() {
        let (old_particle, new_particle) = shifted_simple_particle();
        let (old_sound, new_sound) = first_shifted_registry("minecraft:sound_event");
        let packet = Explode {
            center: plank_types::Vec3::new(0.0, 1.0, 2.0),
            radius: 4.0,
            block_count: 0,
            player_knockback: None,
            explosion_particle: Some(ParticleOptions::Simple(new_particle)),
            explosion_sound: Some(SoundEventRef::Registry(new_sound)),
            block_particles: Vec::new(),
            play_sound: true,
        };
        // The product direction: a 26.4 body goes to a 26.3 session.
        let adapter = VersionAdapter::new(GameVersion::V26_3);
        let bytes = encode_packet(&packet).unwrap();
        let translated = adapter.clientbound(State::Play, &bytes).unwrap();
        let (_, body) = crate::frame::split_packet_id(&translated).unwrap();
        // 26.3 body: centre (24), radius (4), block count (4), absent knockback (1), then the
        // particle id and the sound holder id + 1 as VarInts.
        assert_eq!(body[32], 0, "no knockback");
        let mut input = &body[33..];
        assert_eq!(VarInt::decode(&mut input).unwrap().0, old_particle);
        assert_eq!(VarInt::decode(&mut input).unwrap().0 - 1, old_sound);
    }

    // -----------------------------------------------------------------------------------------
    // Chunk palettes
    // -----------------------------------------------------------------------------------------

    fn varint(value: i32) -> Vec<u8> {
        let mut out = Vec::new();
        VarInt(value).encode(&mut out).unwrap();
        out
    }

    /// A single-value paletted container.
    fn single(id: i32) -> Vec<u8> {
        let mut out = vec![0];
        out.extend(varint(id));
        out
    }

    /// An indirect paletted container with `words` zero packed longs.
    fn indirect(values: &[i32], bits: u8, words: usize) -> Vec<u8> {
        let mut out = vec![bits];
        out.extend(varint(i32::try_from(values.len()).unwrap()));
        for value in values {
            out.extend(varint(*value));
        }
        out.extend(std::iter::repeat_n(0u8, words * 8));
        out
    }

    /// A direct (global) paletted container: no palette length on the wire.
    fn direct(bits: u8, words: &[u64]) -> Vec<u8> {
        let mut out = vec![bits];
        for word in words {
            word.encode(&mut out).unwrap();
        }
        out
    }

    /// One section: the two counts, then the block and the biome container.
    fn section(block: Vec<u8>, biome: Vec<u8>) -> Vec<u8> {
        let mut out = vec![0, 0, 0, 0];
        out.extend(block);
        out.extend(biome);
        out
    }

    fn chunk_packet(sections: Vec<u8>) -> LevelChunkWithLight {
        use crate::packets::play::{ChunkData, LightData};
        use crate::types::{BitSet, ByteArray};
        LevelChunkWithLight {
            x: 0,
            z: 0,
            chunk: ChunkData {
                heightmaps: Vec::new(),
                sections: ByteArray(sections),
                block_entities: Vec::new(),
            },
            light: LightData {
                sky_mask: BitSet::new(),
                block_mask: BitSet::new(),
                empty_sky_mask: BitSet::new(),
                empty_block_mask: BitSet::new(),
                sky_light: Vec::new(),
                block_light: Vec::new(),
            },
        }
    }

    fn translated_chunk(packet: &LevelChunkWithLight) -> LevelChunkWithLight {
        translated_chunk_with(&adapter(), packet)
    }

    fn translated_chunk_with(
        adapter: &VersionAdapter,
        packet: &LevelChunkWithLight,
    ) -> LevelChunkWithLight {
        let bytes = encode_in(adapter.canonical(), packet);
        let translated = adapter.clientbound(State::Play, &bytes).unwrap();
        let (_, body) = crate::frame::split_packet_id(&translated).unwrap();
        decode_exact::<LevelChunkWithLight>(body).unwrap()
    }

    #[test]
    fn chunk_single_value_palettes_are_translated() {
        let (old_state, new_state) = first_shifted_state();
        let (old_biome, new_biome) = first_shifted_registry("minecraft:worldgen/biome");
        let packet = chunk_packet(section(single(old_state), single(old_biome)));
        assert_eq!(
            translated_chunk(&packet).chunk.sections.0,
            section(single(new_state), single(new_biome))
        );
    }

    #[test]
    fn chunk_indirect_palette_is_translated_and_words_are_kept() {
        let (old_state, new_state) = first_shifted_state();
        // Bits 4: 16 values per long, 256 longs for 4096 block entries.
        let packet = chunk_packet(section(indirect(&[0, old_state], 4, 256), single(0)));
        let translated = translated_chunk(&packet);
        assert_eq!(
            translated.chunk.sections.0,
            section(indirect(&[0, new_state], 4, 256), single(0))
        );
    }

    #[test]
    fn chunk_direct_palette_translates_packed_values() {
        let (old_state, new_state) = first_shifted_state();
        // Bits 15: 4 values per long, 1024 longs; the first value is the shifted state.
        let mut words = vec![0u64; 1024];
        words[0] = u64::try_from(old_state).unwrap();
        let packet = chunk_packet(section(direct(15, &words), single(0)));
        let mut expected = vec![0u64; 1024];
        expected[0] = u64::try_from(new_state).unwrap();
        assert_eq!(
            translated_chunk(&packet).chunk.sections.0,
            section(direct(15, &expected), single(0))
        );
    }

    #[test]
    fn chunk_biome_container_is_walked_at_the_session_size() {
        let (old_biome, new_biome) = first_shifted_registry("minecraft:worldgen/biome");
        // A 26.4 session: 4096 entries, 1 bit, 64 per long, 64 longs. A 64-entry walk would
        // stop after 1 long and misread the rest of the section.
        let adapter_26_4 = VersionAdapter::explicit(GameVersion::V26_3, GameVersion::V26_4);
        // Two sections with different biome containers: a walk that over- or under-reads the
        // first one cannot land on the second section's start and reproduce both.
        let noise_biomes = section(single(0), indirect(&[0, old_biome], 1, 64));
        let hash_map_biomes = section(single(0), indirect(&[0, old_biome, old_biome], 2, 128));
        let bytes: Vec<u8> = [noise_biomes, hash_map_biomes].concat();
        let translated = translate_sections(&bytes, &adapter_26_4.ids_to_session()).unwrap();
        assert_eq!(
            translated,
            [
                section(single(0), indirect(&[0, new_biome], 1, 64)),
                section(single(0), indirect(&[0, new_biome, new_biome], 2, 128)),
            ]
            .concat()
        );
        // The walk ends exactly at the last byte: one more byte is a truncated section.
        let mut extra = bytes.clone();
        extra.push(0);
        assert!(translate_sections(&extra, &adapter_26_4.ids_to_session()).is_err());

        // A 26.3 session: 64 entries, 2 bits, 32 per long, 2 longs. The bytes carry the
        // canonical (26.4) palette id, which the adapter turns back into the 26.3 one.
        let adapter_26_3 = VersionAdapter::explicit(GameVersion::V26_4, GameVersion::V26_3);
        let packet = chunk_packet(section(single(0), indirect(&[0, new_biome], 2, 2)));
        assert_eq!(
            translated_chunk_with(&adapter_26_3, &packet)
                .chunk
                .sections
                .0,
            section(single(0), indirect(&[0, old_biome], 2, 2))
        );
    }

    #[test]
    fn chunk_light_is_not_translated() {
        let (old_state, _) = first_shifted_state();
        let packet = chunk_packet(section(single(old_state), single(0)));
        let light = packet.light.clone();
        assert_eq!(translated_chunk(&packet).light, light);
    }

    #[test]
    fn optionless_family_is_copied_unchanged() {
        // A packet family without a translator keeps its body byte for byte.
        let packet = crate::packets::play::Disconnect {
            reason: plank_types::TextComponent::text("bye"),
        };
        let adapter = adapter();
        let bytes = encode_in(adapter.canonical(), &packet);
        let translated = adapter.clientbound(State::Play, &bytes).unwrap();
        let (id, body) = crate::frame::split_packet_id(&translated).unwrap();
        let (_, canonical_body) = crate::frame::split_packet_id(&bytes).unwrap();
        assert_eq!(body, canonical_body);
        let name = version_ids::table(plank_data::version::NAME, "play", "clientbound")
            .unwrap()
            .name_of(crate::packets::play::Disconnect::ID)
            .unwrap();
        assert_eq!(
            id,
            version_ids::table(adapter.session().family(), "play", "clientbound")
                .unwrap()
                .id_of(name)
                .unwrap()
        );
    }

    #[test]
    fn global_pos_is_not_versioned() {
        // Sanity: shared payload types still round-trip through the codecs.
        let pos = GlobalPos {
            dimension: plank_types::Identifier::parse("minecraft:overworld").unwrap(),
            pos: BlockPos::new(1, 2, 3),
        };
        let mut bytes = Vec::new();
        pos.encode(&mut bytes).unwrap();
        let mut input = bytes.as_slice();
        assert_eq!(GlobalPos::decode(&mut input).unwrap(), pos);
    }

    // -----------------------------------------------------------------------------------------
    // Item stacks and recipe/slot displays (through plank-items, a dev-dependency)
    // -----------------------------------------------------------------------------------------

    /// Installs `plank-items`' stack translation once for the process.
    fn install_items() {
        fn translate(
            form: StackForm,
            stack: &[u8],
            from: GameVersion,
            to: GameVersion,
        ) -> Result<Vec<u8>, String> {
            use plank_items::translate as items;
            let result = match form {
                StackForm::Optional => items::optional_stack(stack, from, to),
                StackForm::Template => items::stack_template(stack, from, to),
                StackForm::ItemCost => items::item_cost(stack, from, to),
                StackForm::Delimited => items::delimited_stack(stack, from, to),
            };
            result.map_err(|e| e.to_string())
        }
        let _ = crate::types::install_stack_translate(translate);
    }

    /// The shifted entry as `(source id, target id)` for [`adapter`] (26.3 -> 26.4).
    fn canonical_and_session(registry: &str) -> (i32, i32) {
        first_shifted_registry(registry)
    }

    #[test]
    fn entity_data_item_stack_is_translated() {
        use crate::packets::play::EntityDataItem;
        install_items();
        let (canonical, session) = canonical_and_session("minecraft:item");
        let packet = SetEntityData {
            entity_id: VarInt(1),
            items: vec![EntityDataItem {
                index: 0,
                value: EntityDataValue::ItemStack(EncodedStack::bare(canonical, 1)),
            }],
        };
        let translated = round_trip(packet);
        let EntityDataValue::ItemStack(stack) = &translated.items[0].value else {
            panic!("the stack did not stay a stack");
        };
        assert_eq!(stack.item_and_count(), Some((session, 1)));
    }

    #[test]
    fn container_set_contents_translate_every_stack() {
        install_items();
        let (canonical, session) = canonical_and_session("minecraft:item");
        let packet = ContainerSetContent {
            container_id: VarInt(0),
            state_id: VarInt(0),
            items: vec![EncodedStack::EMPTY, EncodedStack::bare(canonical, 4)],
            carried: EncodedStack::bare(canonical, 2),
        };
        let translated = round_trip(packet);
        assert_eq!(translated.items[0], EncodedStack::EMPTY);
        assert_eq!(translated.items[1].item_and_count(), Some((session, 4)));
        assert_eq!(translated.carried.item_and_count(), Some((session, 2)));
    }

    /// An item particle's stack, with the component types of its patch, crosses to a 26.3
    /// session with that session's ids, in the particle packet and inside entity data.
    #[test]
    fn item_particles_carry_the_session_ids() {
        install_items();
        plank_mojang::testing::install_registries().expect("official server jar");
        let session = VersionAdapter::explicit(GameVersion::V26_4, GameVersion::V26_3);
        let shifted = |registry: &str| {
            let table = translation::registry(registry).unwrap();
            let (old, new) = table
                .from_26_3
                .iter()
                .enumerate()
                .find_map(|(old, new)| {
                    let old = u32::try_from(old).unwrap();
                    new.filter(|new| *new != old).map(|new| (old, new))
                })
                .unwrap();
            (i32::try_from(new).unwrap(), i32::try_from(old).unwrap())
        };
        let (item, older_item) = shifted("minecraft:item");
        let (component, older_component) = shifted("minecraft:data_component_type");
        // Count 2, nothing added, one component removed.
        let template = |item: i32, component: i32| {
            let mut bytes = Vec::new();
            for value in [item, 2, 0, 1, component] {
                VarInt(value).encode(&mut bytes).unwrap();
            }
            ParticleOptions::Item(EncodedStackTemplate::from_wire(bytes))
        };
        let expected = template(older_item, older_component);

        let mut particle = template(item, component);
        particle.translate(&session.ids_to_session()).unwrap();
        assert_eq!(particle, expected);

        let mut value = EntityDataValue::Particle(template(item, component));
        value.translate(&session.ids_to_session()).unwrap();
        assert_eq!(value, EntityDataValue::Particle(expected));
    }

    #[test]
    fn slot_display_carries_translated_stacks_and_items() {
        install_items();
        let (canonical, session) = canonical_and_session("minecraft:item");
        let ids = adapter().ids_to_session();
        let mut stack = SlotDisplay::ItemStack(EncodedStackTemplate::bare(canonical, 3));
        stack.translate(&ids).unwrap();
        let SlotDisplay::ItemStack(stack) = stack else {
            panic!("the display changed type");
        };
        assert_eq!(stack.item_and_count(), Some((session, 3)));

        let mut item = SlotDisplay::Item(canonical);
        item.translate(&ids).unwrap();
        assert_eq!(item, SlotDisplay::Item(session));
    }

    #[test]
    fn recipe_display_translates_every_slot() {
        use crate::packets::play::recipe::RecipeDisplay;
        install_items();
        let (canonical, session) = canonical_and_session("minecraft:item");
        let mut display = RecipeDisplay::Stonecutter {
            input: SlotDisplay::Item(canonical),
            result: SlotDisplay::ItemStack(EncodedStackTemplate::bare(canonical, 1)),
            station: SlotDisplay::Item(0),
        };
        display.translate(&adapter().ids_to_session()).unwrap();
        let RecipeDisplay::Stonecutter { input, station, .. } = &display else {
            panic!("the display changed type");
        };
        assert_eq!(*input, SlotDisplay::Item(session));
        assert_eq!(*station, SlotDisplay::Item(0));
    }

    // -----------------------------------------------------------------------------------------
    // Pinning the rewrite classification and bytes. The reference rewrite below is the
    // pre-existing scan-based implementation, kept in tests so a faster rewrite must
    // reproduce it exactly: the same classification for every packet id and the same bytes
    // for a corpus of real packets.
    // -----------------------------------------------------------------------------------------

    /// Every `(state, direction)` pair a connection can be in, named as in the id tables.
    const STATE_DIRECTIONS: &[(&str, &str)] = &[
        ("handshake", "clientbound"),
        ("handshake", "serverbound"),
        ("status", "clientbound"),
        ("status", "serverbound"),
        ("login", "clientbound"),
        ("login", "serverbound"),
        ("configuration", "clientbound"),
        ("configuration", "serverbound"),
        ("play", "clientbound"),
        ("play", "serverbound"),
    ];

    fn state_enum(name: &str) -> State {
        match name {
            "handshake" => State::Handshake,
            "status" => State::Status,
            "login" => State::Login,
            "configuration" => State::Configuration,
            _ => State::Play,
        }
    }

    /// The classification today's lookups give for one packet id: the target id and whether
    /// the payload runs through a family codec. In identity mode only the superset packets
    /// (play clientbound) run through a codec; otherwise the families list and the
    /// dedicated `commands` branch need payload work and every other packet is id-only.
    fn reference_classification(
        source: GameVersion,
        target: GameVersion,
        state: &'static str,
        direction: &'static str,
        id: i32,
    ) -> Result<(i32, bool), TranslateError> {
        let name = version_ids::table(source.family(), state, direction)
            .and_then(|table| table.name_of(id))
            .ok_or(TranslateError::UnknownPacket {
                direction,
                state,
                id,
                version: source.family(),
            })?;
        let target_id = version_ids::table(target.family(), state, direction)
            .and_then(|table| table.id_of(name))
            .ok_or(TranslateError::NoSuchPacket {
                direction,
                state,
                name,
                version: target.family(),
            })?;
        let needs_payload = if source == target {
            state == "play"
                && direction == "clientbound"
                && matches!(
                    name,
                    "minecraft:login" | "minecraft:respawn" | "minecraft:explode"
                )
        } else {
            TRANSLATED_PACKETS.contains(&(state, direction, name))
                || (state == "play" && direction == "clientbound" && name == "minecraft:commands")
        };
        Ok((target_id, needs_payload))
    }

    /// Today's rewrite, unchanged: the reference every later rewrite must match byte for
    /// byte, errors included.
    fn reference_rewrite(
        adapter: &VersionAdapter,
        state: State,
        direction: &'static str,
        to_session: bool,
        packet: &[u8],
    ) -> Result<Vec<u8>, TranslateError> {
        if adapter.is_identity() {
            if state != State::Play || direction != "clientbound" {
                return Ok(packet.to_vec());
            }
            let (id, _) = crate::frame::split_packet_id(packet)?;
            let name = version_ids::table(adapter.canonical().family(), "play", "clientbound")
                .and_then(|table| table.name_of(id));
            if !superset_payload(name) {
                return Ok(packet.to_vec());
            }
        }
        let (id, body) = crate::frame::split_packet_id(packet)?;
        let state_name = state_name(state);
        let (source, target) = if to_session {
            (adapter.canonical(), adapter.session())
        } else {
            (adapter.session(), adapter.canonical())
        };
        let name = VersionAdapter::packet_name(source, state_name, direction, id)?;
        let target_id = version_ids::table(target.family(), state_name, direction)
            .and_then(|table| table.id_of(name))
            .ok_or(TranslateError::NoSuchPacket {
                direction,
                state: state_name,
                name,
                version: target.family(),
            })?;
        let translator = IdTranslator {
            canonical: adapter.canonical,
            session: adapter.session,
            direction: if to_session {
                Direction::ToSession
            } else {
                Direction::ToCanonical
            },
            entities: Arc::clone(&adapter.entities),
        };
        let (decode, encode) =
            if state_name == "play" && direction == "clientbound" && superset_payload(Some(name)) {
                if to_session {
                    (None, Some(target))
                } else {
                    (Some(source), None)
                }
            } else {
                (Some(source), Some(target))
            };
        let translated = crate::types::with_stack_decode_version(decode, || {
            crate::types::with_packet_encode_version(encode, || {
                translate_payload(state_name, direction, name, body, &translator)
            })
        })?
        .unwrap_or_else(|| body.to_vec());
        let mut out = Vec::with_capacity(translated.len() + 5);
        VarInt(target_id).encode(&mut out)?;
        out.extend_from_slice(&translated);
        Ok(out)
    }

    fn production_rewrite(
        adapter: &VersionAdapter,
        state: State,
        direction: &'static str,
        to_session: bool,
        packet: &[u8],
    ) -> Result<Vec<u8>, TranslateError> {
        match (direction, to_session) {
            ("clientbound", true) => adapter.clientbound(state, packet),
            ("clientbound", false) => adapter.clientbound_from_session(state, packet),
            ("serverbound", true) => adapter.serverbound_to_session(state, packet),
            _ => adapter.serverbound(state, packet),
        }
    }

    fn assert_rewrite_matches_reference(
        adapter: &VersionAdapter,
        state: State,
        direction: &'static str,
        to_session: bool,
        packet: &[u8],
        label: &str,
    ) {
        assert_eq!(
            production_rewrite(adapter, state, direction, to_session, packet),
            reference_rewrite(adapter, state, direction, to_session, packet),
            "{label} ({direction}, to_session={to_session})"
        );
    }

    /// The adapters the pinning tests run through: both session versions against the
    /// compiled-in canonical tables, the reverse pair, and both identity adapters.
    fn pinning_adapters() -> [(&'static str, VersionAdapter); 4] {
        [
            ("canonical to 26.3", VersionAdapter::new(GameVersion::V26_3)),
            ("26.4 identity", VersionAdapter::new(GameVersion::V26_4)),
            (
                "26.3 to 26.4",
                VersionAdapter::explicit(GameVersion::V26_3, GameVersion::V26_4),
            ),
            (
                "26.3 identity",
                VersionAdapter::explicit(GameVersion::V26_3, GameVersion::V26_3),
            ),
        ]
    }

    #[test]
    fn classification_matches_todays_lookups_for_every_packet() {
        let superset = ["minecraft:login", "minecraft:respawn", "minecraft:explode"];
        let mut missing_targets = 0;
        for source in [GameVersion::V26_3, GameVersion::V26_4] {
            for target in [GameVersion::V26_3, GameVersion::V26_4] {
                for &(state, direction) in STATE_DIRECTIONS {
                    let source_table = version_ids::table(source.family(), state, direction);
                    let Some(source_table) = source_table else {
                        assert!(matches!(
                            reference_classification(source, target, state, direction, 0),
                            Err(TranslateError::UnknownPacket { .. })
                        ));
                        continue;
                    };
                    for &(name, id) in source_table.packets {
                        let expected_needs = if source == target {
                            state == "play"
                                && direction == "clientbound"
                                && superset.contains(&name)
                        } else {
                            TRANSLATED_PACKETS.contains(&(state, direction, name))
                                || (state == "play"
                                    && direction == "clientbound"
                                    && name == "minecraft:commands")
                        };
                        let expected_target = version_ids::table(target.family(), state, direction)
                            .and_then(|table| table.id_of(name));
                        let got = reference_classification(source, target, state, direction, id);
                        if let Some(target_id) = expected_target {
                            assert_eq!(
                                got.unwrap(),
                                (target_id, expected_needs),
                                "{source} -> {target} {state} {direction} {name}"
                            );
                        } else {
                            missing_targets += 1;
                            assert!(
                                matches!(got, Err(TranslateError::NoSuchPacket { .. })),
                                "{source} -> {target} {state} {direction} {name}: {got:?}"
                            );
                        }
                    }
                    for id in [-1, i32::try_from(source_table.packets.len()).unwrap()] {
                        assert!(
                            matches!(
                                reference_classification(source, target, state, direction, id),
                                Err(TranslateError::UnknownPacket { .. })
                            ),
                            "{source} -> {target} {state} {direction} id {id}"
                        );
                    }
                }
            }
        }
        assert!(
            missing_targets > 0,
            "some packets exist in one version only"
        );
    }

    #[test]
    fn precomputed_classification_matches_todays_lookups_for_every_packet() {
        for source in [GameVersion::V26_3, GameVersion::V26_4] {
            for target in [GameVersion::V26_3, GameVersion::V26_4] {
                for &(state, direction) in STATE_DIRECTIONS {
                    let len = version_ids::table(source.family(), state, direction)
                        .map_or(0, |table| table.packets.len());
                    let len = i32::try_from(len).unwrap();
                    for id in -1..=len {
                        let expected =
                            reference_classification(source, target, state, direction, id);
                        let mapping = packet_mapping(source, target, state, direction, id);
                        match (expected, mapping) {
                            (Ok((target_id, needs)), Some(mapping)) => {
                                assert_eq!(
                                    (mapping.target_id, mapping.needs_payload),
                                    (target_id, needs),
                                    "{source} -> {target} {state} {direction} id {id}"
                                );
                            }
                            (Err(TranslateError::UnknownPacket { .. }), None) => {}
                            (Err(TranslateError::NoSuchPacket { .. }), Some(mapping))
                                if mapping.target_id < 0 => {}
                            (expected, mapping) => {
                                panic!(
                                    "{source} -> {target} {state} {direction} id {id}: \
                                     expected {expected:?}, mapping {mapping:?}"
                                );
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn cow_rewrite_borrows_packets_that_keep_their_id() {
        // A same-version session borrows every packet that is not a superset packet.
        let identity = VersionAdapter::new(GameVersion::V26_4);
        let packet = packet_with_id(
            GameVersion::V26_4,
            "play",
            "clientbound",
            "minecraft:set_entity_motion",
            &[1, 2, 3],
        );
        let rewritten = identity.clientbound_cow(State::Play, &packet).unwrap();
        assert!(matches!(rewritten, Cow::Borrowed(_)));
        assert_eq!(&*rewritten, packet.as_slice());

        // A packet whose id is the same in both versions (bundle_delimiter is 0 in both)
        // and that needs no payload work is borrowed across versions too.
        let session = VersionAdapter::new(GameVersion::V26_3);
        let packet = packet_with_id(
            GameVersion::V26_4,
            "play",
            "clientbound",
            "minecraft:bundle_delimiter",
            &[9],
        );
        let rewritten = session.clientbound_cow(State::Play, &packet).unwrap();
        assert!(matches!(rewritten, Cow::Borrowed(_)), "same id, borrowed");

        // The same packet with an overlong id prefix is re-encoded (owned), exactly as the
        // reference rewrite produces it.
        let mut overlong = vec![0x80, 0x00];
        overlong.extend_from_slice(&[9]);
        let rewritten = session.clientbound_cow(State::Play, &overlong).unwrap();
        assert!(matches!(rewritten, Cow::Owned(_)), "overlong prefix, owned");
        assert_eq!(
            &*rewritten,
            reference_rewrite(&session, State::Play, "clientbound", true, &overlong)
                .unwrap()
                .as_slice()
        );

        // A changed id is owned and matches the reference bytes.
        let packet = packet_with_id(
            GameVersion::V26_4,
            "play",
            "clientbound",
            "minecraft:set_entity_motion",
            &[1, 2, 3],
        );
        let rewritten = session.clientbound_cow(State::Play, &packet).unwrap();
        assert!(matches!(rewritten, Cow::Owned(_)), "changed id, owned");
        assert_eq!(
            &*rewritten,
            reference_rewrite(&session, State::Play, "clientbound", true, &packet)
                .unwrap()
                .as_slice()
        );
    }

    fn corpus_body<T: Encode>(packet: &T) -> Vec<u8> {
        let mut out = Vec::new();
        packet.encode(&mut out).unwrap();
        out
    }

    fn packet_with_id(
        version: GameVersion,
        state: &str,
        direction: &str,
        name: &str,
        body: &[u8],
    ) -> Vec<u8> {
        let id = version_ids::table(version.family(), state, direction)
            .unwrap()
            .id_of(name)
            .unwrap();
        let mut out = Vec::new();
        VarInt(id).encode(&mut out).unwrap();
        out.extend_from_slice(body);
        out
    }

    /// One real packet of every translated family (plus the dedicated `commands` branch)
    /// and of the id-only packets the entity traffic is made of: `(state, direction,
    /// name, canonical body)`.
    #[allow(
        clippy::too_many_lines,
        reason = "one real packet per translated family"
    )]
    fn corpus_packets() -> Vec<(&'static str, &'static str, &'static str, Vec<u8>)> {
        use crate::packets::play::inventory::ClickType;
        use crate::packets::play::recipe::OptionalVarInt;
        use crate::packets::play::{
            ClientTickEnd, DeltaStep, Explode, KeepAliveResponse, MoveEntityRot, OptionalGameMode,
            PositionPath, PositionStep, RotateHead, SetEntityMotion, SetTime, StatValue, VecDelta,
            WeightedExplosionParticle,
        };
        use crate::types::{DelimitedStack, HashedStack, LpVec3};

        let spawn = SpawnInfo {
            dimension_type: VarInt(0),
            dimension: Identifier::minecraft("overworld").unwrap(),
            hashed_seed: 1,
            game_mode: VarInt(0),
            previous_game_mode: OptionalGameMode(None),
            is_debug: false,
            is_flat: true,
            last_death_location: None,
            portal_cooldown: VarInt(0),
            sea_level: VarInt(63),
        };
        let step = DeltaStep {
            ticks: 2,
            xa: 1,
            ya: 2,
            za: 3,
        };
        let empty_display = RecipeDisplay::Stonecutter {
            input: SlotDisplay::Empty,
            result: SlotDisplay::Empty,
            station: SlotDisplay::Empty,
        };
        vec![
            (
                "play",
                "clientbound",
                "minecraft:block_update",
                corpus_body(&BlockUpdate {
                    pos: BlockPos::new(1, 2, 3),
                    state: VarInt(0),
                }),
            ),
            (
                "play",
                "clientbound",
                "minecraft:section_blocks_update",
                corpus_body(&SectionBlocksUpdate {
                    section: plank_types::SectionPos::new(0, 0, 0),
                    changes: vec![SectionBlockChange {
                        x: 1,
                        y: 2,
                        z: 3,
                        state: 0,
                    }],
                }),
            ),
            (
                "play",
                "clientbound",
                "minecraft:add_transient_block",
                corpus_body(&AddTransientBlock {
                    pos: BlockPos::new(1, 2, 3),
                    block_state: VarInt(0),
                }),
            ),
            (
                "play",
                "clientbound",
                "minecraft:add_entity",
                corpus_body(&add_entity(
                    7,
                    entity_type(GameVersion::V26_4, "minecraft:zombie"),
                )),
            ),
            (
                "play",
                "clientbound",
                "minecraft:entity_position_sync",
                corpus_body(&EntityPositionSync {
                    entity_id: VarInt(1),
                    position: PositionPath::Stepped {
                        steps: vec![PositionStep {
                            position: plank_types::Vec3::new(1.0, 2.0, 3.0),
                            tick_offset: VarInt(2),
                        }],
                        start_immediately: true,
                    },
                    yaw: 4.0,
                    pitch: 5.0,
                    head_yaw: 6.0,
                    on_ground: true,
                }),
            ),
            (
                "play",
                "clientbound",
                "minecraft:move_entity_pos",
                corpus_body(&MoveEntityPos {
                    entity_id: VarInt(1),
                    delta: VecDelta::Stepped {
                        steps: vec![step],
                        start_immediately: true,
                    },
                    on_ground: true,
                }),
            ),
            (
                "play",
                "clientbound",
                "minecraft:move_entity_pos_rot",
                corpus_body(&MoveEntityPosRot {
                    entity_id: VarInt(1),
                    delta: VecDelta::Stepped {
                        steps: vec![step],
                        start_immediately: true,
                    },
                    yaw: 1,
                    pitch: 2,
                    on_ground: true,
                }),
            ),
            (
                "play",
                "clientbound",
                "minecraft:remove_entities",
                corpus_body(&RemoveEntities {
                    entity_ids: vec![VarInt(1)],
                }),
            ),
            (
                "play",
                "clientbound",
                "minecraft:sound",
                corpus_body(&Sound {
                    sound: SoundEventRef::Registry(0),
                    source: VarInt(0),
                    x: 0,
                    y: 0,
                    z: 0,
                    volume: 1.0,
                    pitch: 1.0,
                    seed: 0,
                }),
            ),
            (
                "play",
                "clientbound",
                "minecraft:sound_entity",
                corpus_body(&SoundEntity {
                    sound: SoundEventRef::Registry(0),
                    source: VarInt(0),
                    entity_id: VarInt(1),
                    volume: 1.0,
                    pitch: 1.0,
                    seed: 0,
                }),
            ),
            (
                "play",
                "clientbound",
                "minecraft:stop_sound",
                corpus_body(&StopSound {
                    source: Some(VarInt(0)),
                    sound: Some(Identifier::minecraft("block.anvil.place").unwrap()),
                }),
            ),
            (
                "play",
                "clientbound",
                "minecraft:level_particles",
                corpus_body(&LevelParticles::single(
                    ParticleOptions::Simple(0),
                    0.0,
                    0.0,
                    0.0,
                )),
            ),
            (
                "play",
                "clientbound",
                "minecraft:update_mob_effect",
                corpus_body(&UpdateMobEffect {
                    entity_id: VarInt(1),
                    effect: VarInt(3),
                    amplifier: VarInt(0),
                    duration: VarInt(20),
                    flags: 0,
                }),
            ),
            (
                "play",
                "clientbound",
                "minecraft:remove_mob_effect",
                corpus_body(&RemoveMobEffect {
                    entity_id: VarInt(1),
                    effect: VarInt(3),
                }),
            ),
            (
                "play",
                "clientbound",
                "minecraft:open_screen",
                corpus_body(&OpenScreen {
                    container_id: VarInt(1),
                    menu_type: VarInt(0),
                    title: plank_types::TextComponent::text("x"),
                }),
            ),
            (
                "play",
                "clientbound",
                "minecraft:set_entity_data",
                corpus_body(&entity_data(
                    1,
                    vec![
                        (8, EntityDataValue::Float(20.0)),
                        (9, EntityDataValue::Int(3)),
                    ],
                )),
            ),
            (
                "play",
                "clientbound",
                "minecraft:block_event",
                corpus_body(&BlockEvent {
                    pos: BlockPos::new(1, 2, 3),
                    b0: 1,
                    b1: 0,
                    block: VarInt(0),
                }),
            ),
            (
                "play",
                "clientbound",
                "minecraft:level_event",
                corpus_body(&LevelEvent {
                    event: 1010,
                    pos: BlockPos::new(0, 0, 0),
                    data: 0,
                    global: false,
                }),
            ),
            (
                "play",
                "clientbound",
                "minecraft:explode",
                corpus_body(&Explode {
                    center: plank_types::Vec3::new(0.0, 1.0, 2.0),
                    radius: 4.0,
                    block_count: 0,
                    player_knockback: None,
                    explosion_particle: Some(ParticleOptions::EXPLOSION),
                    explosion_sound: Some(SoundEventRef::Registry(1)),
                    block_particles: vec![WeightedExplosionParticle {
                        info: crate::packets::play::ExplosionParticleInfo {
                            particle: ParticleOptions::POOF,
                            scaling: 1.0,
                            speed: 1.0,
                        },
                        weight: VarInt(1),
                    }],
                    play_sound: true,
                }),
            ),
            (
                "play",
                "clientbound",
                "minecraft:level_chunk_with_light",
                corpus_body(&chunk_packet(section(single(0), single(0)))),
            ),
            (
                "play",
                "clientbound",
                "minecraft:chunks_biomes",
                corpus_body(&ChunksBiomes {
                    chunks: vec![crate::packets::play::ChunkBiomeData {
                        pos: plank_types::ChunkPos::new(0, 0),
                        buffer: ByteArray(single(0)),
                    }],
                }),
            ),
            (
                "play",
                "clientbound",
                "minecraft:container_set_content",
                corpus_body(&ContainerSetContent {
                    container_id: VarInt(0),
                    state_id: VarInt(0),
                    items: vec![EncodedStack::EMPTY, EncodedStack::bare(0, 4)],
                    carried: EncodedStack::bare(0, 2),
                }),
            ),
            (
                "play",
                "clientbound",
                "minecraft:container_set_slot",
                corpus_body(&ContainerSetSlot {
                    container_id: VarInt(0),
                    state_id: VarInt(1),
                    slot: 36,
                    stack: EncodedStack::bare(0, 1),
                }),
            ),
            (
                "play",
                "clientbound",
                "minecraft:merchant_offers",
                corpus_body(&MerchantOffers {
                    container_id: VarInt(2),
                    offers: vec![MerchantOffer {
                        buy_a: EncodedItemCost::bare(9, 3),
                        sell: EncodedStack::bare(1, 1),
                        buy_b: None,
                        out_of_stock: false,
                        uses: 1,
                        max_uses: 12,
                        xp: 5,
                        special_price_diff: -2,
                        price_multiplier: 0.05,
                        demand: 4,
                    }],
                    villager_level: VarInt(3),
                    villager_xp: VarInt(40),
                    show_progress: true,
                    can_restock: true,
                }),
            ),
            (
                "play",
                "clientbound",
                "minecraft:set_cursor_item",
                corpus_body(&SetCursorItem {
                    stack: EncodedStack::bare(0, 1),
                }),
            ),
            (
                "play",
                "clientbound",
                "minecraft:set_player_inventory",
                corpus_body(&SetPlayerInventory {
                    slot: VarInt(0),
                    stack: EncodedStack::bare(0, 1),
                }),
            ),
            (
                "play",
                "clientbound",
                "minecraft:set_equipment",
                corpus_body(&SetEquipment {
                    entity_id: VarInt(1),
                    entries: vec![EquipmentEntry {
                        slot: 0,
                        stack: EncodedStack::bare(0, 1),
                    }],
                }),
            ),
            (
                "play",
                "clientbound",
                "minecraft:update_advancements",
                corpus_body(&UpdateAdvancements {
                    reset: false,
                    added: Vec::new(),
                    removed: Vec::new(),
                    progress: Vec::new(),
                    show_advancements: true,
                }),
            ),
            (
                "play",
                "clientbound",
                "minecraft:place_ghost_recipe",
                corpus_body(&PlaceGhostRecipe {
                    container_id: VarInt(0),
                    display: empty_display.clone(),
                }),
            ),
            (
                "play",
                "clientbound",
                "minecraft:recipe_book_add",
                corpus_body(&RecipeBookAdd {
                    entries: vec![RecipeBookAddEntry {
                        contents: RecipeDisplayEntry {
                            id: VarInt(0),
                            display: empty_display,
                            group: OptionalVarInt(None),
                            category: VarInt(0),
                            crafting_requirements: None,
                        },
                        flags: 0,
                    }],
                    replace: false,
                }),
            ),
            (
                "play",
                "clientbound",
                "minecraft:update_recipes",
                corpus_body(&UpdateRecipes {
                    property_sets: Vec::new(),
                    stonecutter: Vec::new(),
                }),
            ),
            (
                "play",
                "serverbound",
                "minecraft:player_action",
                corpus_body(&PlayerAction {
                    action: crate::packets::play::PlayerActionKind::StartDestroyBlock,
                    pos: BlockPos::new(0, 0, 0),
                    face: 0,
                    sequence: VarInt(0),
                }),
            ),
            (
                "play",
                "serverbound",
                "minecraft:set_creative_mode_slot",
                corpus_body(&SetCreativeModeSlot {
                    slot: 36,
                    stack: DelimitedStack::Empty,
                }),
            ),
            (
                "play",
                "serverbound",
                "minecraft:container_click",
                corpus_body(&ContainerClick {
                    container_id: VarInt(1),
                    state_id: VarInt(3),
                    slot: -999,
                    button: 0,
                    input: ClickType::Pickup,
                    changed_slots: Vec::new(),
                    carried: HashedStack::EMPTY,
                }),
            ),
            (
                "play",
                "clientbound",
                "minecraft:award_stats",
                corpus_body(&AwardStats {
                    stats: vec![StatValue {
                        stat_type: VarInt(0),
                        value: VarInt(0),
                        amount: VarInt(1),
                    }],
                }),
            ),
            (
                "play",
                "clientbound",
                "minecraft:transfer",
                corpus_body(&Transfer {
                    host: "hub".to_owned(),
                    port: VarInt(25565),
                    properties: [("a".to_owned(), "b".to_owned())].into(),
                }),
            ),
            (
                "play",
                "clientbound",
                "minecraft:login",
                corpus_body(&Login {
                    entity_id: 1,
                    hardcore: false,
                    levels: vec![Identifier::minecraft("overworld").unwrap()],
                    max_players: VarInt(100),
                    view_distance: VarInt(10),
                    simulation_distance: VarInt(10),
                    reduced_debug_info: false,
                    show_death_screen: true,
                    do_limited_crafting: false,
                    spawn: spawn.clone(),
                    online_mode: false,
                    enforces_secure_chat: true,
                }),
            ),
            (
                "play",
                "clientbound",
                "minecraft:respawn",
                corpus_body(&Respawn {
                    spawn,
                    data_to_keep: 0,
                }),
            ),
            (
                "play",
                "clientbound",
                "minecraft:commands",
                corpus_body(&commands_with(ArgumentParser {
                    id: argument_id(GameVersion::V26_4, "minecraft:entity"),
                    properties: vec![0x02],
                })),
            ),
            // Id-only packets (no family): the entity-traffic packets and two more.
            (
                "play",
                "clientbound",
                "minecraft:set_entity_motion",
                corpus_body(&SetEntityMotion {
                    entity_id: VarInt(1),
                    velocity: LpVec3::default(),
                }),
            ),
            (
                "play",
                "clientbound",
                "minecraft:rotate_head",
                corpus_body(&RotateHead {
                    entity_id: VarInt(1),
                    head_yaw: 0,
                }),
            ),
            (
                "play",
                "clientbound",
                "minecraft:move_entity_rot",
                corpus_body(&MoveEntityRot {
                    entity_id: VarInt(1),
                    yaw: 1,
                    pitch: 2,
                    on_ground: true,
                }),
            ),
            (
                "play",
                "clientbound",
                "minecraft:keep_alive",
                corpus_body(&crate::packets::play::KeepAlive { id: 42 }),
            ),
            (
                "play",
                "clientbound",
                "minecraft:disconnect",
                corpus_body(&crate::packets::play::Disconnect {
                    reason: plank_types::TextComponent::text("bye"),
                }),
            ),
            (
                "play",
                "clientbound",
                "minecraft:set_time",
                corpus_body(&SetTime {
                    game_time: 10,
                    clocks: Vec::new(),
                }),
            ),
            (
                "play",
                "serverbound",
                "minecraft:move_player_pos",
                corpus_body(&crate::packets::play::MovePlayerPos {
                    x: 1.0,
                    y: 2.0,
                    z: 3.0,
                    flags: 1,
                }),
            ),
            (
                "play",
                "serverbound",
                "minecraft:client_tick_end",
                corpus_body(&ClientTickEnd),
            ),
            (
                "play",
                "serverbound",
                "minecraft:keep_alive",
                corpus_body(&KeepAliveResponse { id: 42 }),
            ),
        ]
    }

    #[test]
    fn rewrite_matches_the_reference_for_the_corpus() {
        plank_mojang::testing::install_registries().expect("official server jar");
        install_items();
        let corpus = corpus_packets();
        let covered: Vec<(&str, &str, &str)> = corpus
            .iter()
            .map(|(state, direction, name, _)| (*state, *direction, *name))
            .collect();
        for family in TRANSLATED_PACKETS {
            assert!(covered.contains(family), "corpus misses {family:?}");
        }
        assert!(covered.contains(&("play", "clientbound", "minecraft:commands")));
        for (adapter_label, adapter) in pinning_adapters() {
            for (state, direction, name, body) in &corpus {
                for to_session in [true, false] {
                    let source = if to_session {
                        adapter.canonical()
                    } else {
                        adapter.session()
                    };
                    let Some(table) = version_ids::table(source.family(), state, direction) else {
                        continue;
                    };
                    if table.id_of(name).is_none() {
                        continue;
                    }
                    let packet = packet_with_id(source, state, direction, name, body);
                    assert_rewrite_matches_reference(
                        &adapter,
                        state_enum(state),
                        direction,
                        to_session,
                        &packet,
                        &format!("{adapter_label} {name}"),
                    );
                }
            }
        }
    }

    #[test]
    fn rewrite_matches_the_reference_for_every_id_only_packet() {
        let body: [u8; 4] = [0x01, 0x02, 0x03, 0x04];
        for (adapter_label, adapter) in pinning_adapters() {
            for &(state, direction) in STATE_DIRECTIONS {
                for to_session in [true, false] {
                    let (source, target) = if to_session {
                        (adapter.canonical(), adapter.session())
                    } else {
                        (adapter.session(), adapter.canonical())
                    };
                    let Some(table) = version_ids::table(source.family(), state, direction) else {
                        continue;
                    };
                    for &(name, id) in table.packets {
                        let Ok((target_id, needs_payload)) =
                            reference_classification(source, target, state, direction, id)
                        else {
                            continue;
                        };
                        if needs_payload {
                            continue;
                        }
                        let mut packet = Vec::new();
                        VarInt(id).encode(&mut packet).unwrap();
                        packet.extend_from_slice(&body);
                        let label = format!("{adapter_label} {state} {direction} {name}");
                        assert_rewrite_matches_reference(
                            &adapter,
                            state_enum(state),
                            direction,
                            to_session,
                            &packet,
                            &label,
                        );
                        let produced = production_rewrite(
                            &adapter,
                            state_enum(state),
                            direction,
                            to_session,
                            &packet,
                        )
                        .unwrap();
                        let mut expected = Vec::new();
                        if adapter.is_identity() {
                            expected.extend_from_slice(&packet);
                        } else {
                            VarInt(target_id).encode(&mut expected).unwrap();
                            expected.extend_from_slice(&body);
                        }
                        assert_eq!(produced, expected, "{label}");
                    }
                }
            }
        }
    }
}
