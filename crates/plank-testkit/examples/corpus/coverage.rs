//! The rest of the corpus: the packets the first part has no case for, and one packet per entry
//! of the registries whose ids travel in packets, each with the name Plank means. The oracle
//! prints what the client reads with registry names and compares.

use anyhow::{Context, Result};
use plank_data::GameVersion;
use plank_protocol::packets::configuration;
use plank_protocol::packets::play::advancement::{AwardStats, StatValue};
use plank_protocol::packets::play::block::{
    BlockEntityData, BlockUpdate, LevelEvent, Sound, SoundEventRef,
};
use plank_protocol::packets::play::chat::{
    ChatTypeBound, DisguisedChat, FilterMask, MessageSignature, PackedSignature, PlayerChat,
    ProfilePublicKeyData, RemoteChatSessionData, SignedMessageBody,
};
use plank_protocol::packets::play::command::{CommandSuggestions, SuggestionEntry};
use plank_protocol::packets::play::entity::{
    AddEntity, AddTransientBlock, AttributeModifier, AttributeSnapshot, BundleDelimiter,
    EquipmentEntry, SetEquipment, UpdateAttributes,
};
use plank_protocol::packets::play::explosion::Explode;
use plank_protocol::packets::play::inventory::ContainerSetSlot;
use plank_protocol::packets::play::living::{DamageEvent, PlayerCombatEnter, UpdateMobEffect};
use plank_protocol::packets::play::particles::ParticleOptions;
use plank_protocol::packets::play::recipe::{
    OptionalVarInt, PropertySet, RecipeBookAdd, RecipeBookAddEntry, RecipeBookSettings,
    RecipeBookTypeSettings, RecipeDisplay, RecipeDisplayEntry, SlotDisplay, StonecutterEntry,
    UpdateRecipes,
};
use plank_protocol::packets::play::waypoint::{
    TrackedWaypoint, Waypoint, WaypointData, WaypointIcon, WaypointId, WaypointOperation,
};
use plank_protocol::packets::play::{
    ChunkBatchStart, GlobalPos, Login, OpenScreen, OptionalGameMode, PlayerAbilities,
    PlayerInfoEntry, PlayerInfoUpdate, PlayerPosition, Respawn, SpawnInfo,
};
use plank_protocol::packets::status::{PongResponse, ServerStatus, StatusResponse};
use plank_protocol::types::{BoundedByteArray, EncodedStack, HolderSet, LpVec3, VarInt};
use plank_protocol::version::TranslateError;
use plank_protocol::{Encode, State, encode_packet};
use plank_types::{BlockPos, TextComponent, Vec3};
use uuid::Uuid;

use super::{Corpus, bar, id};

pub fn run(corpus: &mut Corpus, dir: &std::path::Path) -> Result<()> {
    status(dir, corpus.adapter.session())?;
    configuration_packets(corpus)?;
    spawning(corpus)?;
    players(corpus)?;
    chat(corpus)?;
    explosions(corpus)?;
    recipes(corpus)?;
    waypoints(corpus)?;
    small(corpus)?;
    registries(corpus)
}

/// The status packets, which the packet tap does not record: the file uses state byte 3, read
/// only by `cargo xtask packet-check`.
fn status(dir: &std::path::Path, version: plank_data::GameVersion) -> Result<()> {
    let status =
        |sample: Vec<(String, Uuid)>, favicon: Option<String>, secure: bool| ServerStatus {
            version_name: version.release_name().to_owned(),
            protocol: version.protocol(),
            max_players: 20,
            online_players: 1,
            sample,
            description: TextComponent::text("A server"),
            favicon,
            enforces_secure_chat: secure,
            contact: None,
        };
    let mut bytes = b"PKTF\x01".to_vec();
    let mut record = |packet: Vec<u8>| -> Result<()> {
        bytes.push(3);
        bytes.extend_from_slice(&u32::try_from(packet.len())?.to_be_bytes());
        bytes.extend_from_slice(&packet);
        Ok(())
    };
    for status in [
        status(Vec::new(), None, false),
        status(
            vec![("Steve".to_owned(), bar())],
            Some("data:image/png;base64,iVBORw0KGgo=".to_owned()),
            true,
        ),
    ] {
        record(encode_packet(&StatusResponse {
            json: status.to_json(),
        })?)?;
    }
    record(encode_packet(&PongResponse {
        payload: 0x0102_0304_0506_0708,
    })?)?;
    std::fs::write(dir.join("status.frames"), bytes)?;
    Ok(())
}

fn configuration_packets(corpus: &mut Corpus) -> Result<()> {
    corpus.push_in(State::Configuration, &configuration::FinishConfiguration)?;
    Ok(())
}

fn level_event(corpus: &mut Corpus, event: i32, data: i32) -> Result<()> {
    corpus.push(&LevelEvent {
        event,
        pos: BlockPos::new(1, 2, 3),
        data,
        global: false,
    })
}

fn spawn_info(level: &str, mode: i32) -> SpawnInfo {
    SpawnInfo {
        dimension_type: VarInt(0),
        dimension: id(level),
        hashed_seed: 0x1234_5678_9abc_def0,
        game_mode: VarInt(mode),
        previous_game_mode: OptionalGameMode(None),
        is_debug: false,
        is_flat: false,
        last_death_location: None,
        portal_cooldown: VarInt(0),
        sea_level: VarInt(63),
    }
}

fn spawning(corpus: &mut Corpus) -> Result<()> {
    let modes = ["SURVIVAL", "CREATIVE", "ADVENTURE", "SPECTATOR"];
    let mut spawns = Vec::new();
    for (mode, name) in (0i32..).zip(modes) {
        spawns.push((spawn_info("overworld", mode), Some(name)));
        let mut previous = spawn_info("the_nether", 0);
        previous.previous_game_mode = OptionalGameMode(u8::try_from(mode).ok());
        spawns.push((previous, Some(name)));
    }
    let mut full = spawn_info("the_end", 1);
    full.is_flat = true;
    full.is_debug = true;
    full.last_death_location = Some(GlobalPos {
        dimension: id("overworld"),
        pos: BlockPos::new(-5, 70, 9),
    });
    full.portal_cooldown = VarInt(300);
    full.sea_level = VarInt(-10);
    spawns.push((full, None));
    for (spawn, name) in spawns {
        corpus.push(&Login {
            entity_id: 77,
            hardcore: true,
            levels: vec![id("overworld"), id("the_nether"), id("the_end")],
            max_players: VarInt(20),
            view_distance: VarInt(10),
            simulation_distance: VarInt(8),
            reduced_debug_info: false,
            show_death_screen: true,
            do_limited_crafting: false,
            spawn: spawn.clone(),
            online_mode: true,
            enforces_secure_chat: false,
        })?;
        if let Some(name) = name {
            corpus.meant(name);
        }
        for data_to_keep in [0, 1, 2, 3] {
            corpus.push(&Respawn {
                spawn: spawn.clone(),
                data_to_keep,
            })?;
        }
    }
    for relative in [0, 0x1ff] {
        corpus.push(&PlayerPosition {
            teleport_id: VarInt(5),
            x: 1.5,
            y: 64.0,
            z: -2.5,
            delta_x: 0.1,
            delta_y: 0.2,
            delta_z: 0.3,
            yaw: 90.0,
            pitch: -10.0,
            relative,
        })?;
    }
    for flags in 0..16 {
        corpus.push(&PlayerAbilities {
            flags,
            fly_speed: 0.05,
            walk_speed: 0.1,
        })?;
    }
    Ok(())
}

fn players(corpus: &mut Corpus) -> Result<()> {
    let mut profile = plank_types::GameProfile::offline("Steve");
    profile.properties = vec![plank_types::ProfileProperty {
        name: "textures".to_owned(),
        value: "e30=".to_owned(),
        signature: Some("c2ln".to_owned()),
    }];
    let full = PlayerInfoEntry {
        profile,
        chat_session: None,
        game_mode: 2,
        listed: true,
        latency: 42,
        display_name: Some(TextComponent::text("Shown")),
        list_order: 3,
        show_hat: true,
    };
    let bare = PlayerInfoEntry {
        display_name: None,
        listed: false,
        show_hat: false,
        game_mode: 0,
        ..full.clone()
    };
    let entries = vec![full, bare];
    for action in 0..8 {
        corpus.push(&PlayerInfoUpdate {
            actions: 1 << action,
            entries: entries.clone(),
        })?;
    }
    corpus.push(&PlayerInfoUpdate {
        actions: 0xff,
        entries: entries.clone(),
    })?;
    corpus.meant("ADVENTURE");
    Ok(())
}

fn chat(corpus: &mut Corpus) -> Result<()> {
    let registry = Corpus::synced("minecraft:chat_type")?;
    let signature = |byte: u8| MessageSignature(Box::new([byte; 256]));
    for (index, name) in (0i32..).zip(registry) {
        for target in [None, Some(TextComponent::text("target"))] {
            let chat_type = ChatTypeBound {
                chat_type: index,
                name: TextComponent::text("sender"),
                target_name: target,
            };
            corpus.push(&DisguisedChat {
                message: TextComponent::text("hidden"),
                chat_type,
            })?;
            corpus.meant(name);
        }
    }
    for (filter_mask, last_seen, signed, unsigned) in [
        (FilterMask::PassThrough, Vec::new(), None, None),
        (
            FilterMask::FullyFiltered,
            vec![PackedSignature::Id(3), PackedSignature::Full(signature(9))],
            Some(signature(1)),
            Some(TextComponent::text("unsigned")),
        ),
        (
            FilterMask::PartiallyFiltered(vec![0b101]),
            vec![PackedSignature::Id(0)],
            Some(signature(2)),
            None,
        ),
    ] {
        corpus.push(&PlayerChat {
            global_index: VarInt(7),
            sender: bar(),
            index: VarInt(2),
            signature: signed,
            body: SignedMessageBody {
                content: "content".to_owned(),
                timestamp: 1_765_900_000_123,
                salt: -5,
                last_seen,
            },
            unsigned_content: unsigned,
            filter_mask,
            chat_type: ChatTypeBound {
                chat_type: 0,
                name: TextComponent::text("sender"),
                target_name: None,
            },
        })?;
    }
    Ok(())
}

fn explosions(corpus: &mut Corpus) -> Result<()> {
    let center = Vec3::new(1.0, 2.0, 3.0);
    for knockback in [None, Some(Vec3::new(0.5, 0.25, -0.5))] {
        for play_sound in [true, false] {
            let mut explode = Explode::new(
                center,
                4.0,
                12,
                knockback,
                ParticleOptions::EXPLOSION_EMITTER,
            );
            explode.play_sound = play_sound;
            corpus.push(&explode)?;
            corpus.meant("minecraft:explosion_emitter");
            // `ServerLevel.explode`: 26.4 sends a silent source's explosion without a sound,
            // 26.3 with the sound and the play flag off.
            let silent = !play_sound && corpus.adapter.session().at_least(GameVersion::V26_4);
            corpus.meant(if silent {
                "explosionSound=none"
            } else {
                "minecraft:entity.generic.explode"
            });
        }
    }
    let mut direct = Explode::new(center, 1.0, 0, None, ParticleOptions::EXPLOSION);
    direct.explosion_sound = Some(SoundEventRef::Direct {
        location: id("custom"),
        fixed_range: Some(16.0),
    });
    direct.block_particles.clear();
    corpus.push(&direct)
}

fn recipes(corpus: &mut Corpus) -> Result<()> {
    let display = RecipeDisplay::Stonecutter {
        input: SlotDisplay::Item(1),
        result: SlotDisplay::Item(2),
        station: SlotDisplay::AnyFuel,
    };
    let categories = Corpus::builtin("minecraft:recipe_book_category")?;
    for (category, name) in (0i32..).zip(categories) {
        for (group, requirements, flags) in [
            (None, None, 0),
            (
                Some(4),
                Some(vec![
                    HolderSet::Direct(vec![1, 2]),
                    HolderSet::Named(id("planks")),
                ]),
                3,
            ),
        ] {
            corpus.push(&RecipeBookAdd {
                entries: vec![RecipeBookAddEntry {
                    contents: RecipeDisplayEntry {
                        id: VarInt(9),
                        display: display.clone(),
                        group: OptionalVarInt(group),
                        category: VarInt(category),
                        crafting_requirements: requirements,
                    },
                    flags,
                }],
                replace: flags == 0,
            })?;
            corpus.meant(name);
        }
    }
    let settings = |open, filtering| RecipeBookTypeSettings { open, filtering };
    corpus.push(&RecipeBookSettings {
        crafting: settings(true, false),
        furnace: settings(false, true),
        blast_furnace: settings(true, true),
        smoker: settings(false, false),
    })?;
    corpus.push(&UpdateRecipes {
        property_sets: vec![PropertySet {
            key: id("smithing_base"),
            items: vec![VarInt(1), VarInt(2)],
        }],
        stonecutter: vec![StonecutterEntry {
            input: HolderSet::Direct(vec![1]),
            display: SlotDisplay::Item(3),
        }],
    })
}

fn waypoints(corpus: &mut Corpus) -> Result<()> {
    let waypoint = |id: WaypointId, color, data| TrackedWaypoint {
        id,
        icon: WaypointIcon {
            color,
            ..WaypointIcon::default_style()
        },
        data,
    };
    for (operation, name) in [
        (WaypointOperation::Track, "TRACK"),
        (WaypointOperation::Untrack, "UNTRACK"),
        (WaypointOperation::Update, "UPDATE"),
    ] {
        for data in [
            WaypointData::Empty,
            WaypointData::Vec3i {
                x: 1,
                y: -2,
                z: 300,
            },
            WaypointData::Chunk { x: -4, z: 5 },
            WaypointData::Azimuth(1.25),
        ] {
            for (id, color) in [
                (WaypointId::Uuid(bar()), None),
                (WaypointId::Name("named".to_owned()), Some(0x11_22_33)),
            ] {
                corpus.push(&Waypoint {
                    operation,
                    waypoint: waypoint(id, color, data),
                })?;
                corpus.meant(name);
            }
        }
    }
    Ok(())
}

fn small(corpus: &mut Corpus) -> Result<()> {
    corpus.push(&BundleDelimiter)?;
    corpus.push(&ChunkBatchStart)?;
    corpus.push(&PlayerCombatEnter)?;
    corpus.push(&AddTransientBlock {
        pos: BlockPos::new(1, 2, 3),
        block_state: VarInt(1),
    })?;
    corpus.push(&CommandSuggestions {
        id: VarInt(3),
        start: VarInt(1),
        length: VarInt(4),
        suggestions: vec![
            SuggestionEntry {
                text: "one".to_owned(),
                tooltip: None,
            },
            SuggestionEntry {
                text: "two".to_owned(),
                tooltip: Some(TextComponent::text("tip")),
            },
        ],
    })?;
    // Written by id in the engine: the packed chunk position.
    let mut forget = Vec::new();
    VarInt(plank_protocol::ids::play::clientbound::FORGET_LEVEL_CHUNK).encode(&mut forget)?;
    plank_types::ChunkPos::new(-3, 8)
        .pack()
        .encode(&mut forget)?;
    corpus.push_canonical(State::Play, &forget)?;
    corpus.meant("x=-3, z=8");
    for (cause, direct, position) in [
        (None, None, None),
        (Some(5), Some(0), None),
        (None, None, Some(Vec3::new(1.0, 2.0, 3.0))),
    ] {
        corpus.push(&DamageEvent {
            entity_id: VarInt(3),
            source_type: VarInt(1),
            source_cause_id: OptionalVarInt(cause),
            source_direct_id: OptionalVarInt(direct),
            source_position: position,
        })?;
    }
    for (event, data) in [(1000, 0), (2001, 1), (3021, 7)] {
        level_event(corpus, event, data)?;
    }
    Ok(())
}

/// One packet per registry entry that a packet can name by id.
fn registries(corpus: &mut Corpus) -> Result<()> {
    for (index, name) in (0i32..).zip(Corpus::builtin("minecraft:entity_type")?) {
        corpus.push(&AddEntity {
            entity_id: VarInt(1000 + index),
            uuid: bar(),
            entity_type: VarInt(index),
            x: 1.0,
            y: 2.0,
            z: 3.0,
            velocity: LpVec3(Vec3::new(0.0, 0.0, 0.0)),
            pitch: 1,
            yaw: 2,
            head_yaw: 3,
            data: VarInt(0),
        })?;
        corpus.meant(name);
    }
    for (index, name) in (0i32..).zip(Corpus::builtin("minecraft:sound_event")?) {
        corpus.push(&Sound {
            sound: SoundEventRef::Registry(index),
            source: VarInt(index % 11),
            x: 8,
            y: 16,
            z: 24,
            volume: 1.0,
            pitch: 1.0,
            seed: 5,
        })?;
        corpus.meant(name);
    }
    for (index, name) in (0i32..).zip(Corpus::builtin("minecraft:menu")?) {
        corpus.push(&OpenScreen {
            container_id: VarInt(1),
            menu_type: VarInt(index),
            title: TextComponent::text("menu"),
        })?;
        corpus.meant(name);
    }
    for (index, name) in (0i32..).zip(Corpus::builtin("minecraft:mob_effect")?) {
        corpus.push(&UpdateMobEffect {
            entity_id: VarInt(1),
            effect: VarInt(index),
            amplifier: VarInt(1),
            duration: VarInt(-1),
            flags: 7,
        })?;
        corpus.meant(name);
    }
    for (index, name) in (0i32..).zip(Corpus::builtin("minecraft:attribute")?) {
        corpus.push(&UpdateAttributes {
            entity_id: VarInt(1),
            attributes: vec![AttributeSnapshot {
                attribute: VarInt(index),
                base: 1.5,
                modifiers: vec![AttributeModifier {
                    id: id("sprinting"),
                    amount: 0.3,
                    operation: VarInt(index % 3),
                }],
            }],
        })?;
        corpus.meant(name);
        corpus.meant(
            ["ADD_VALUE", "ADD_MULTIPLIED_BASE", "ADD_MULTIPLIED_TOTAL"]
                [usize::try_from(index % 3)?],
        );
    }
    for (index, name) in (0i32..).zip(Corpus::builtin("minecraft:block_entity_type")?) {
        corpus.push(&BlockEntityData {
            pos: BlockPos::new(1, 2, 3),
            kind: VarInt(index),
            data: plank_protocol::types::Nbt(Some(plank_nbt::Tag::Compound(
                plank_nbt::Compound::new(),
            ))),
        })?;
        corpus.meant(name);
    }
    for (index, name) in (0i32..).zip(Corpus::synced("minecraft:damage_type")?) {
        corpus.push(&DamageEvent {
            entity_id: VarInt(3),
            source_type: VarInt(index),
            source_cause_id: OptionalVarInt(None),
            source_direct_id: OptionalVarInt(None),
            source_position: None,
        })?;
        corpus.meant(name);
    }
    for (index, name) in (0i32..).zip(Corpus::synced("minecraft:dimension_type")?) {
        let mut spawn = spawn_info("overworld", 0);
        spawn.dimension_type = VarInt(index);
        corpus.push(&Respawn {
            spawn,
            data_to_keep: 0,
        })?;
        corpus.meant(name);
    }
    for (index, name) in (0i32..).zip(Corpus::builtin("minecraft:item")?) {
        if index == 0 {
            continue;
        }
        let packet = ContainerSetSlot {
            container_id: VarInt(0),
            state_id: VarInt(1),
            slot: 36,
            stack: EncodedStack::bare(index, 1),
        };
        corpus.push_slot(&packet, name, &[])?;
        corpus.meant(name);
    }
    // The default state of every block, through the block's own name.
    for name in Corpus::builtin("minecraft:block")? {
        let state = plank_data::blocks::default_state(name)
            .with_context(|| format!("no default state for {name}"))?;
        corpus.push(&BlockUpdate {
            pos: BlockPos::new(1, 2, 3),
            state: VarInt(i32::from(state)),
        })?;
        corpus.meant(&format!("Block{{{name}}}"));
        // The level events whose data is a block state: destroyed (2001, 2014) and brushed (3008).
        for event in [2001, 2014, 3008] {
            level_event(corpus, event, i32::from(state))?;
            corpus.meant(&format!("Block{{{name}}}"));
        }
    }
    for (index, name) in (0i32..).zip(Corpus::synced("minecraft:jukebox_song")?) {
        level_event(corpus, 1010, index)?;
        corpus.meant(&format!("Song{{{name}}}"));
    }
    for (index, stat_type) in (0i32..).zip(Corpus::builtin("minecraft:stat_type")?) {
        let values = match *stat_type {
            "minecraft:mined" => "minecraft:block",
            "minecraft:killed" | "minecraft:killed_by" => "minecraft:entity_type",
            "minecraft:custom" => "minecraft:custom_stat",
            _ => "minecraft:item",
        };
        for (value, name) in (0i32..).zip(Corpus::builtin(values)?).skip(1) {
            if values != "minecraft:custom_stat" && value % 97 != 1 {
                continue;
            }
            corpus.push(&AwardStats {
                stats: vec![StatValue {
                    stat_type: VarInt(index),
                    value: VarInt(value),
                    amount: VarInt(3),
                }],
            })?;
            corpus.meant(name);
        }
    }
    for (slot, name) in (0u8..).zip([
        "MAINHAND", "OFFHAND", "FEET", "LEGS", "CHEST", "HEAD", "BODY", "SADDLE",
    ]) {
        corpus.push(&SetEquipment {
            entity_id: VarInt(1),
            entries: vec![EquipmentEntry {
                slot,
                stack: EncodedStack::bare(1, 1),
            }],
        })?;
        corpus.meant(name);
    }
    let session = RemoteChatSessionData {
        session_id: bar(),
        public_key: ProfilePublicKeyData {
            expires_at: 1_765_900_000_123,
            key: BoundedByteArray(
                plank_testkit::client::ChatSigner::fixture()
                    .public_der()
                    .to_vec(),
            ),
            key_signature: BoundedByteArray(vec![3; 512]),
        },
    };
    corpus.push(&PlayerInfoUpdate {
        actions: 1 << 1,
        entries: vec![PlayerInfoEntry {
            profile: plank_types::GameProfile::offline("Alex"),
            chat_session: Some(session),
            game_mode: 0,
            listed: true,
            latency: 0,
            display_name: None,
            list_order: 0,
            show_hat: false,
        }],
    })
}

/// Whether the translation table lists `name` as an entry that 26.3 does not have.
fn only_26_4(registry: &str, name: &str) -> Result<bool> {
    let table = plank_data::translation::registry(registry)
        .with_context(|| format!("translation of {registry}"))?;
    Ok(table.only_26_4.contains(&name))
}

impl Corpus {
    /// The text the oracle must find in what the client reads from the last packet.
    fn meant(&mut self, text: &str) {
        use std::fmt::Write as _;
        if !self.skipped {
            let _ = writeln!(self.names, "{}\t{text}", self.packets - 1);
        }
    }

    /// The names of a built-in registry of the engine, in id order. A 26.3 session has other
    /// ids, so it proves the translation; packets about its missing entries are not written.
    fn builtin(name: &str) -> Result<&'static [&'static str]> {
        Ok(plank_data::registry::static_registry(name)
            .with_context(|| format!("registry {name}"))?
            .entries)
    }

    fn synced(name: &str) -> Result<&'static [&'static str]> {
        Ok(plank_data::registry::synced_registry(name)
            .with_context(|| format!("registry {name}"))?
            .entries)
    }

    /// Writes a slot packet whose stack is `item` with these components in its patch. The item
    /// translator has no typed error for an entry the session's version lacks, so the translation
    /// table decides: a refused stack that names such an entry is about the entry, any other
    /// refused stack is a packet the server drops.
    pub(super) fn push_slot(
        &mut self,
        packet: &ContainerSetSlot,
        item: &str,
        components: &[&str],
    ) -> Result<()> {
        let bytes = encode_packet(packet)?;
        let refused = matches!(
            self.adapter.clientbound(State::Play, &bytes),
            Err(TranslateError::Stack(_))
        );
        let missing = only_26_4("minecraft:item", item)?
            || components
                .iter()
                .map(|name| only_26_4("minecraft:data_component_type", name))
                .collect::<Result<Vec<_>>>()?
                .contains(&true);
        if refused && missing {
            self.absent += 1;
            self.skipped = true;
            return Ok(());
        }
        self.push_canonical(State::Play, &bytes)
    }

    /// Writes a canonical packet in the session's form, or records why a server drops it.
    pub(super) fn push_canonical(&mut self, state: State, bytes: &[u8]) -> Result<()> {
        match self.adapter.clientbound(state, bytes) {
            Ok(bytes) => self.push_raw(state, &bytes),
            Err(TranslateError::NoTranslation { .. }) => {
                self.absent += 1;
                self.skipped = true;
                Ok(())
            }
            Err(error) => {
                let (id, _) = plank_protocol::frame::split_packet_id(bytes)?;
                let name = plank_protocol::version_ids::table(
                    plank_data::version::NAME,
                    plank_protocol::version::state_name(state),
                    "clientbound",
                )
                .and_then(|table| table.name_of(id))
                .unwrap_or("unknown");
                *self
                    .dropped
                    .entry((name.to_owned(), error.to_string()))
                    .or_default() += 1;
                self.skipped = true;
                Ok(())
            }
        }
    }
}
