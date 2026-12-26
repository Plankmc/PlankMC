//! Generated clientbound packet corpus for the packet oracle (see `tools/packet-oracle`).
//!
//! Encodes values that cover each variant and each optional present/absent of the nested
//! types the tests rarely reach, with Plank's own codecs, into a `.frames` file the oracle
//! decodes with the vanilla client's codecs. Run it and the oracle with `cargo xtask
//! packet-oracle` (or directly):
//!
//! ```text
//! cargo run -p plank-testkit --example packet-corpus --features packet-tap -- 26.4
//! cargo xtask packet-oracle --reencode --version 26.4
//! ```
//!
//! The output directory is `$PLANK_PACKET_TAP` (default `target/packet-tap`), under the
//! subfolder of the version written for (`26.3` or `26.4`).
//!
//! The packets are written for the version the engine is compiled for, or for the one given as
//! the first argument (`-- 26.3`), through the same boundary (`VersionAdapter`) a session of that
//! version uses.

#[cfg(feature = "packet-tap")]
#[allow(
    clippy::print_stderr,
    clippy::expect_used,
    clippy::too_many_lines,
    reason = "a corpus generator reports what it wrote and lists each case"
)]
mod corpus {
    mod coverage;

    use std::collections::BTreeMap;
    use std::fmt::Write as _;

    use anyhow::{Context, Result, ensure};
    use plank_data::GameVersion;
    use plank_net::tap::FrameWriter;
    use plank_protocol::packets::play::GlobalPos;
    use plank_protocol::packets::play::advancement::{
        AdvancementProgress, AdvancementUpdate, CriterionEntry, CriterionProgress, DisplayInfo,
        PositionedAdvancement, ProgressEntry, UpdateAdvancements,
    };
    use plank_protocol::packets::play::block::{
        BlockChangedAck, BlockDestruction, BlockEntityData, BlockEvent, BlockUpdate, LevelEvent,
        OpenSignEditor, SectionBlockChange, SectionBlocksUpdate, SignSide, Sound, SoundEventRef,
        StopSound,
    };
    use plank_protocol::packets::play::boss::{
        BossBarColor, BossBarOverlay, BossEvent, BossEventOperation,
    };
    use plank_protocol::packets::play::debug::{DebugEvent, DebugEventValue};
    use plank_protocol::packets::play::entity::{
        AddEntity, Animate, AttributeModifier, AttributeSnapshot, DeltaStep, EntityEvent,
        EntityPositionSync, EquipmentEntry, MoveEntityPos, MoveEntityPosRot, MoveEntityRot,
        MoveVehicle, PlayerRotation, PositionMoveRotation, PositionPath, PositionStep,
        ProjectilePower, RemoveEntities, RotateHead, SetCamera, SetEntityLink, SetEntityMotion,
        SetEquipment, SetPassengers, SoundEntity, SwingAnimation, TakeItemEntity, TeleportEntity,
        UpdateAttributes, VecDelta,
    };
    use plank_protocol::packets::play::entity::{EntityDataItem, EntityDataValue, SetEntityData};
    use plank_protocol::packets::play::inventory::{
        ContainerClose, ContainerSetContent, ContainerSetData, ContainerSetSlot, MerchantOffer,
        MerchantOffers, MountScreenOpen,
    };
    use plank_protocol::packets::play::light::LIGHT_ARRAY_LEN;
    use plank_protocol::packets::play::living::{
        Cooldown, HurtAnimation, PlayerCombatEnd, PlayerCombatKill, RemoveMobEffect, SetExperience,
        SetHealth, UpdateMobEffect,
    };
    use plank_protocol::packets::play::particles::{
        LevelParticles, ParticleOptions, PositionSource, TrailParticle, VibrationParticle,
    };
    use plank_protocol::packets::play::recipe::{
        PlaceGhostRecipe, RecipeBookRemove, RecipeDisplay, SlotDisplay, TrimPattern, TrimPatternRef,
    };
    use plank_protocol::packets::play::scoreboard::{
        NumberFormat, ObjectiveMode, RenderType, SetObjective, SetPlayerTeam, SetScore, TeamMode,
        TeamParameters,
    };
    use plank_protocol::packets::play::title::Transfer;
    use plank_protocol::packets::play::title::{
        ClearTitles, SetActionBarText, SetSubtitleText, SetTitleText, SetTitlesAnimation,
    };
    use plank_protocol::packets::play::{
        AwardStats, ChangeDifficulty, ChunkBatchFinished, ClockState, CustomPayload, Disconnect,
        DisplaySlot, GameEvent, InitializeBorder, KeepAlive, LightUpdate, LookAtEntity,
        MapDecoration, MapItemData, MapPatch, OpenScreen, PlayerInfoRemove, PlayerLookAt,
        PostEffects, ResetScore, SetBorderCenter, SetBorderLerpSize, SetBorderSize,
        SetBorderWarningDelay, SetBorderWarningDistance, SetChunkCacheCenter, SetChunkCacheRadius,
        SetCursorItem, SetDefaultSpawnPosition, SetDisplayObjective, SetHeldSlot,
        SetPlayerInventory, SetSimulationDistance, SetTime, SidebarTeam, StatValue, SystemChat,
        TickingState, TickingStep,
    };
    use plank_protocol::types::{
        BitSet, BoundedRawBytes, BoundedString, ByteArray, EncodedItemCost, EncodedStack,
        EncodedStackTemplate, HolderSet, LpVec3, Nbt, RawBytes, VarInt, VarLong,
    };
    use plank_protocol::version::VersionAdapter;
    use plank_protocol::{Encode, Packet, State, encode_packet};
    use plank_types::{BlockPos, SectionPos, TextComponent, Vec3};
    use uuid::Uuid;

    const BAR_U128: u128 = 0x2c52_9f98_76bc_3d80_aef8_9634_b44a_ee4b;

    fn bar() -> Uuid {
        Uuid::from_u128(BAR_U128)
    }

    fn id(path: &str) -> plank_types::Identifier {
        plank_types::Identifier::minecraft(path).expect("valid identifier")
    }

    struct Corpus {
        writer: FrameWriter,
        packets: usize,
        adapter: VersionAdapter,
        /// `<record index> TAB <text>` lines: what Plank meant with a record, by name.
        names: String,
        /// The last packet was not written, so it has no record to name.
        skipped: bool,
        /// Packets a server would drop because the adapter refuses them, counted by name and reason.
        dropped: BTreeMap<(String, String), usize>,
        /// Packets about entries the session's version does not have.
        absent: usize,
    }

    impl Corpus {
        fn push<P: Packet + Encode>(&mut self, packet: &P) -> Result<()> {
            self.push_in(State::Play, packet)
        }

        fn push_in<P: Packet + Encode>(&mut self, state: State, packet: &P) -> Result<()> {
            let bytes = encode_packet(packet)?;
            self.push_canonical(state, &bytes)
        }

        /// Writes bytes that are already in the session's form (the login state is not
        /// translated: a connection writes each version's packets directly).
        fn push_raw(&mut self, state: State, bytes: &[u8]) -> Result<()> {
            self.writer.write(state, bytes)?;
            self.packets += 1;
            self.skipped = false;
            Ok(())
        }

        fn is_26_4(&self) -> bool {
            self.adapter.session() == GameVersion::V26_4
        }
    }

    pub fn run() -> Result<()> {
        let version = match std::env::args().nth(1) {
            Some(name) => GameVersion::parse(&name)
                .with_context(|| format!("unknown Minecraft version {name}"))?,
            None => GameVersion::parse(plank_data::version::NAME).context("engine version")?,
        };
        // As the server does at its start: item defaults and other data are read per version.
        plank_data::game_data::install(version);
        ensure!(
            plank_data::game_data::current() == version,
            "the game data is not that of {version}"
        );
        eprintln!("packet corpus: session version and game data {version}");
        let dir = plank_net::tap::directory().join(version.family());
        let path = std::path::Path::new(&dir).join("corpus.frames");
        let mut corpus = Corpus {
            writer: FrameWriter::create(&path)?,
            packets: 0,
            adapter: VersionAdapter::new(version),
            names: String::new(),
            skipped: false,
            dropped: BTreeMap::new(),
            absent: 0,
        };
        connection(&mut corpus)?;
        boss(&mut corpus)?;
        advancements(&mut corpus)?;
        particles(&mut corpus)?;
        entity_data(&mut corpus)?;
        item_components(&mut corpus)?;
        inventory(&mut corpus)?;
        scoreboards(&mut corpus)?;
        teams(&mut corpus)?;
        scores(&mut corpus)?;
        blocks(&mut corpus)?;
        entities(&mut corpus)?;
        living(&mut corpus)?;
        titles(&mut corpus)?;
        reachable(&mut corpus)?;
        displays(&mut corpus)?;
        chunks(&mut corpus)?;
        misc(&mut corpus)?;
        coverage::run(&mut corpus, std::path::Path::new(&dir))?;
        std::fs::write(
            std::path::Path::new(&dir).join("corpus.frames.names"),
            &corpus.names,
        )?;
        let dropped =
            corpus
                .dropped
                .iter()
                .fold(String::new(), |mut text, ((name, reason), count)| {
                    let _ = writeln!(text, "{name}\t{count}\t{reason}");
                    text
                });
        std::fs::write(std::path::Path::new(&dir).join("corpus.drops"), dropped)?;
        eprintln!(
            "packet corpus: {} {} packets in {}; {} packets dropped, {} about entries the version \
             does not have",
            corpus.packets,
            version.family(),
            path.display(),
            corpus.dropped.values().sum::<usize>(),
            corpus.absent
        );
        Ok(())
    }

    /// The login and configuration packets a connection sends before play, in their own states.
    fn connection(corpus: &mut Corpus) -> Result<()> {
        use plank_protocol::packets::configuration;
        use plank_protocol::packets::login;

        if corpus.is_26_4() {
            login_26_4(corpus)?;
        } else {
            let request = login::EncryptionRequest {
                server_id: BoundedString::from(""),
                public_key: ByteArray(vec![1, 2, 3, 4]),
                challenge: ByteArray(vec![5, 6, 7, 8]),
                should_authenticate: true,
            };
            corpus.push_raw(State::Login, &encode_packet(&request)?)?;
            let compression = login::LoginCompression {
                threshold: VarInt(256),
            };
            corpus.push_raw(State::Login, &encode_packet(&compression)?)?;
            let disconnect = login::LoginDisconnect {
                reason: plank_protocol::text::JsonText(TextComponent::text("closed")),
            };
            corpus.push_raw(State::Login, &encode_packet(&disconnect)?)?;
        }
        corpus.push_in(
            State::Login,
            &login::CustomQuery {
                transaction_id: VarInt(7),
                channel: plank_types::Identifier::new("velocity", "player_info")
                    .expect("valid identifier"),
                payload: BoundedRawBytes(vec![1, 2, 3]),
            },
        )?;
        corpus.push_in(
            State::Configuration,
            &configuration::Disconnect {
                reason: TextComponent::text("disconnect"),
            },
        )?;
        corpus.push_in(State::Configuration, &configuration::KeepAlive { id: 42 })?;
        Ok(())
    }

    /// The login packets of 26.4: its key exchange and the option packets.
    fn login_26_4(corpus: &mut Corpus) -> Result<()> {
        use plank_protocol::packets::login::{LoginDisconnect, v26_4};
        use plank_protocol::session_crypto::SessionKeyPair;
        use plank_protocol::text::JsonText;
        use plank_protocol::types::BoundedByteArray;

        fn push<T: Encode>(corpus: &mut Corpus, name: &str, body: &T) -> Result<()> {
            let id = plank_protocol::version_ids::table("26.4", "login", "clientbound")
                .and_then(|table| table.id_of(name))
                .with_context(|| format!("no login packet {name}"))?;
            let mut bytes = Vec::new();
            VarInt(id).encode(&mut bytes)?;
            body.encode(&mut bytes)?;
            corpus.push_raw(State::Login, &bytes)
        }

        let key = SessionKeyPair::from_secret([7; 32]);
        for should_authenticate in [true, false] {
            push(
                corpus,
                "minecraft:key",
                &v26_4::KeyRequest {
                    salt: 0x0123_4567_89ab_cdef,
                    server_id: BoundedString::from("server"),
                    public_key: BoundedByteArray(key.public_key_der()),
                    should_authenticate,
                },
            )?;
        }
        for options in [0, 1, 2, 3].map(v26_4::Options) {
            push(
                corpus,
                "minecraft:apply_options",
                &v26_4::ApplyOptions { options },
            )?;
        }
        push(
            corpus,
            "minecraft:setup_compression",
            &v26_4::SetupCompression {
                threshold: VarInt(256),
            },
        )?;
        push(
            corpus,
            "minecraft:login_disconnect",
            &LoginDisconnect {
                reason: JsonText(TextComponent::text("closed")),
            },
        )?;
        for signed in [true, false] {
            let mut profile = plank_types::GameProfile::offline("Steve");
            profile.properties = vec![plank_types::ProfileProperty {
                name: "textures".to_owned(),
                value: "e30=".to_owned(),
                signature: signed.then(|| "c2ln".to_owned()),
            }];
            push(
                corpus,
                "minecraft:login_finished",
                &v26_4::LoginFinished {
                    profile,
                    session_id: bar(),
                    options: v26_4::Options::COMPRESSION,
                },
            )?;
        }
        Ok(())
    }

    /// The clientbound packets a live connection sends from a send path the suites rarely reach.
    fn reachable(corpus: &mut Corpus) -> Result<()> {
        corpus.push(&DebugEvent {
            event: DebugEventValue::NeighborUpdate(BlockPos::new(1, -2, 3)),
        })?;
        corpus.push(&MountScreenOpen {
            container_id: VarInt(1),
            inventory_columns: VarInt(9),
            entity_id: 5,
        })?;
        corpus.push(&MerchantOffers {
            container_id: VarInt(1),
            offers: vec![MerchantOffer {
                buy_a: EncodedItemCost::bare(1, 2),
                sell: EncodedStack::bare(2, 1),
                buy_b: Some(EncodedItemCost::bare(3, 1)),
                out_of_stock: false,
                uses: 1,
                max_uses: 4,
                xp: 3,
                special_price_diff: 0,
                price_multiplier: 1.0,
                demand: 0,
            }],
            villager_level: VarInt(2),
            villager_xp: VarInt(10),
            show_progress: true,
            can_restock: true,
        })?;
        corpus.push(&PlaceGhostRecipe {
            container_id: VarInt(1),
            display: RecipeDisplay::CraftingShapeless {
                ingredients: vec![SlotDisplay::Empty, SlotDisplay::Item(1)],
                result: SlotDisplay::Item(2),
                station: SlotDisplay::AnyFuel,
            },
        })?;
        corpus.push(&PlayerLookAt {
            from_anchor: VarInt(1),
            x: 1.5,
            y: 64.0,
            z: -2.5,
            entity: Some(LookAtEntity {
                entity_id: VarInt(5),
                to_anchor: VarInt(0),
            }),
        })?;
        corpus.push(&PlayerLookAt {
            from_anchor: VarInt(0),
            x: 0.0,
            y: 0.0,
            z: 0.0,
            entity: None,
        })?;
        corpus.push(&RecipeBookRemove {
            recipes: vec![VarInt(1), VarInt(2)],
        })?;
        corpus.push(&Transfer {
            host: "localhost".to_owned(),
            port: VarInt(25565),
            properties: std::collections::BTreeMap::new(),
        })?;
        Ok(())
    }

    /// Every recipe and slot display variant, with nested displays and both trim pattern holders.
    fn displays(corpus: &mut Corpus) -> Result<()> {
        let slots = [
            SlotDisplay::Empty,
            SlotDisplay::AnyFuel,
            SlotDisplay::WithAnyPotion(Box::new(SlotDisplay::Item(1))),
            SlotDisplay::OnlyWithComponent {
                source: Box::new(SlotDisplay::Item(2)),
                component: 3,
            },
            SlotDisplay::Item(4),
            SlotDisplay::ItemStack(EncodedStackTemplate::bare(5, 2)),
            SlotDisplay::Tag(HolderSet::Direct(vec![6, 7])),
            SlotDisplay::Tag(HolderSet::Named(id("planks"))),
            SlotDisplay::Dyed {
                dye: Box::new(SlotDisplay::Item(8)),
                target: Box::new(SlotDisplay::Item(9)),
            },
            SlotDisplay::SmithingTrim {
                base: Box::new(SlotDisplay::Item(10)),
                material: Box::new(SlotDisplay::Item(11)),
                pattern: TrimPatternRef::Registry(1),
            },
            SlotDisplay::SmithingTrim {
                base: Box::new(SlotDisplay::Item(10)),
                material: Box::new(SlotDisplay::Item(11)),
                pattern: TrimPatternRef::Direct(Box::new(TrimPattern {
                    asset_id: id("wild"),
                    description: TextComponent::text("Wild"),
                    decal: false,
                })),
            },
            SlotDisplay::WithRemainder {
                input: Box::new(SlotDisplay::Item(12)),
                remainder: Box::new(SlotDisplay::Item(13)),
            },
            SlotDisplay::Composite(vec![SlotDisplay::Item(14), SlotDisplay::Empty]),
        ];
        let displays = [
            RecipeDisplay::CraftingShapeless {
                ingredients: vec![slots[0].clone(), slots[4].clone()],
                result: slots[5].clone(),
                station: slots[1].clone(),
            },
            RecipeDisplay::CraftingShaped {
                width: 2,
                height: 2,
                ingredients: slots[..4].to_vec(),
                result: slots[6].clone(),
                station: slots[1].clone(),
            },
            RecipeDisplay::Furnace {
                ingredient: slots[4].clone(),
                fuel: slots[1].clone(),
                result: slots[7].clone(),
                station: slots[1].clone(),
                duration: 200,
                experience: 0.5,
            },
            RecipeDisplay::Stonecutter {
                input: slots[8].clone(),
                result: slots[9].clone(),
                station: slots[1].clone(),
            },
            RecipeDisplay::Smithing {
                template: slots[10].clone(),
                base: slots[11].clone(),
                addition: slots[12].clone(),
                result: slots[3].clone(),
                station: slots[1].clone(),
            },
        ];
        for display in displays {
            corpus.push(&PlaceGhostRecipe {
                container_id: VarInt(1),
                display,
            })?;
        }
        Ok(())
    }

    /// Every boss bar operation, colour, overlay and flag combination.
    fn boss(corpus: &mut Corpus) -> Result<()> {
        for color in BossBarColor::ALL {
            for overlay in BossBarOverlay::ALL {
                for flags in 0..8u8 {
                    corpus.push(&BossEvent {
                        id: bar(),
                        operation: BossEventOperation::Add {
                            name: TextComponent::text("Boss"),
                            progress: f32::from(flags) / 7.0,
                            color,
                            overlay,
                            darken_screen: flags & 1 != 0,
                            play_boss_music: flags & 2 != 0,
                            create_world_fog: flags & 4 != 0,
                        },
                    })?;
                }
            }
        }
        for operation in [
            BossEventOperation::Remove,
            BossEventOperation::UpdateProgress(0.0),
            BossEventOperation::UpdateProgress(0.5),
            BossEventOperation::UpdateProgress(1.0),
            BossEventOperation::UpdateName(TextComponent::text("Name")),
            BossEventOperation::UpdateName(TextComponent::translatable("boss.name", vec![])),
        ] {
            corpus.push(&BossEvent {
                id: bar(),
                operation,
            })?;
        }
        for color in BossBarColor::ALL {
            for overlay in BossBarOverlay::ALL {
                corpus.push(&BossEvent {
                    id: bar(),
                    operation: BossEventOperation::UpdateStyle { color, overlay },
                })?;
            }
        }
        for flags in 0..8u8 {
            corpus.push(&BossEvent {
                id: bar(),
                operation: BossEventOperation::UpdateProperties {
                    darken_screen: flags & 1 != 0,
                    play_boss_music: flags & 2 != 0,
                    create_world_fog: flags & 4 != 0,
                },
            })?;
        }
        Ok(())
    }

    /// Advancement displays with the background present and absent (the presence is a flag
    /// bit, not a byte), every frame type and flag combination, parent absent, display absent,
    /// and criteria obtained or not.
    fn advancements(corpus: &mut Corpus) -> Result<()> {
        for flags in 0..16i32 {
            for background in [false, true] {
                for parent in [false, true] {
                    for display in [false, true] {
                        corpus.push(&UpdateAdvancements {
                            reset: flags & 1 != 0,
                            added: vec![PositionedAdvancement {
                                id: id("test/root"),
                                advancement: AdvancementUpdate {
                                    parent: parent.then(|| id("test/parent")),
                                    display: display.then(|| DisplayInfo {
                                        title: TextComponent::text("Title"),
                                        description: TextComponent::translatable(
                                            "test.description",
                                            vec![TextComponent::text("arg")],
                                        ),
                                        icon: EncodedStackTemplate::bare(1, 1),
                                        frame: VarInt(flags % 3),
                                        flags: flags & 6,
                                        background: background
                                            .then(|| id("textures/gui/background")),
                                    }),
                                    requirements: vec![vec!["criterion".to_owned()], Vec::new()],
                                    sends_telemetry_event: flags & 2 != 0,
                                },
                                x: 0.0,
                                y: 1.5,
                            }],
                            removed: if flags & 4 != 0 {
                                vec![id("test/gone"), id("test/also_gone")]
                            } else {
                                Vec::new()
                            },
                            progress: vec![ProgressEntry {
                                id: id("test/root"),
                                progress: AdvancementProgress {
                                    criteria: vec![
                                        CriterionEntry {
                                            name: "criterion".to_owned(),
                                            progress: CriterionProgress(Some(1_234)),
                                        },
                                        CriterionEntry {
                                            name: "pending".to_owned(),
                                            progress: CriterionProgress(None),
                                        },
                                    ],
                                },
                            }],
                            show_advancements: flags & 8 != 0,
                        })?;
                    }
                }
            }
        }
        // An empty update (nothing added, removed or progressed).
        corpus.push(&UpdateAdvancements {
            reset: false,
            added: Vec::new(),
            removed: Vec::new(),
            progress: Vec::new(),
            show_advancements: true,
        })?;
        Ok(())
    }

    /// Every modelled particle option, with count 0 (velocity mode) and a burst, and every
    /// randomization type.
    fn particles(corpus: &mut Corpus) -> Result<()> {
        let mut options = vec![
            ParticleOptions::Trail(TrailParticle {
                target: Vec3::new(1.0, 2.0, 3.0),
                color: 0x11_22_33,
                duration: VarInt(20),
            }),
            ParticleOptions::Vibration(VibrationParticle {
                destination: PositionSource::Block(BlockPos::new(1, 2, 3).pack()),
                arrival_ticks: VarInt(5),
            }),
            ParticleOptions::Vibration(VibrationParticle {
                destination: PositionSource::Entity {
                    id: VarInt(7),
                    y_offset: 0.5,
                },
                arrival_ticks: VarInt(0),
            }),
            ParticleOptions::EntityEffect(0xFF_11_22_33),
            ParticleOptions::EntityEffect(0x00_22_33_44),
            ParticleOptions::Block(VarInt(1)),
            ParticleOptions::Block(VarInt(100)),
            ParticleOptions::BlockParticle {
                type_id: plank_protocol::packets::play::particles::particle_type::FALLING_DUST,
                state: VarInt(1),
            },
            ParticleOptions::Colored {
                type_id: plank_protocol::packets::play::particles::particle_type::FLASH,
                argb: 0xFF_11_22_33,
            },
            ParticleOptions::Dust {
                color: 0x00FF_0000,
                scale: 1.5,
            },
            ParticleOptions::DustColorTransition {
                from: 0x0011_2233,
                to: 0x0044_5566,
                scale: 0.5,
            },
            ParticleOptions::Spell {
                type_id: plank_protocol::packets::play::particles::particle_type::EFFECT,
                color: -1,
                power: 0.5,
            },
            ParticleOptions::Item(plank_protocol::types::EncodedStackTemplate::bare(1, 1)),
            ParticleOptions::SculkCharge(0.25),
            ParticleOptions::Shriek(VarInt(7)),
            ParticleOptions::Geyser {
                type_id: plank_protocol::packets::play::particles::particle_type::GEYSER,
                water_blocks: 3,
            },
            ParticleOptions::GeyserBase {
                type_id: plank_protocol::packets::play::particles::particle_type::GEYSER_BASE,
                water_blocks: 2,
                burst_impulse_base: 0.75,
            },
            ParticleOptions::CurrentDown(0.5),
            ParticleOptions::BubbleColumnUp(0.25),
        ];
        options.extend(
            plank_protocol::packets::play::particles::particle_type::SIMPLE
                .iter()
                .copied()
                .filter(|id| {
                    plank_data::registry::entry_in_version(
                        "minecraft:particle_type",
                        u32::try_from(*id).unwrap_or(u32::MAX),
                    )
                })
                .map(ParticleOptions::Simple),
        );
        for particle in options {
            for count in [0, 1, 5] {
                for randomization in 0..3 {
                    corpus.push(&LevelParticles {
                        particle: particle.clone(),
                        override_limiter: count == 1,
                        always_show: count == 5,
                        x: 0.5,
                        y: 64.0,
                        z: -1.5,
                        x_dist: 0.25,
                        y_dist: 0.5,
                        z_dist: 0.0,
                        x_max_speed: 0.1,
                        y_max_speed: 0.2,
                        z_max_speed: 0.3,
                        count: VarInt(count),
                        randomization: VarInt(randomization),
                    })?;
                }
            }
        }
        Ok(())
    }

    /// Every modelled entity data serializer, with each optional present and absent.
    fn entity_data(corpus: &mut Corpus) -> Result<()> {
        let mut values = vec![
            EntityDataValue::Byte(0),
            EntityDataValue::Byte(255),
            EntityDataValue::Int(-1),
            EntityDataValue::Int(i32::MAX),
            EntityDataValue::Long(i64::MIN),
            EntityDataValue::Float(1.5),
            EntityDataValue::String("hello".to_owned()),
            EntityDataValue::Component(TextComponent::text("component")),
            EntityDataValue::OptionalComponent(None),
            EntityDataValue::OptionalComponent(Some(TextComponent::text("some"))),
            EntityDataValue::ItemStack(EncodedStack::EMPTY),
            EntityDataValue::ItemStack(EncodedStack::bare(1, 1)),
            EntityDataValue::Boolean(true),
            EntityDataValue::Rotations([1.0, 2.0, 3.0]),
            EntityDataValue::BlockPos(BlockPos::new(1, 2, 3)),
            EntityDataValue::OptionalBlockPos(None),
            EntityDataValue::OptionalBlockPos(Some(BlockPos::new(-1, 64, 3))),
            EntityDataValue::Direction(3),
            EntityDataValue::OptionalLivingEntityReference(None),
            EntityDataValue::OptionalLivingEntityReference(Some(Uuid::from_u128(7))),
            EntityDataValue::BlockState(0),
            EntityDataValue::BlockState(100),
            EntityDataValue::OptionalBlockState(None),
            EntityDataValue::OptionalBlockState(Some(5)),
            EntityDataValue::Particle(ParticleOptions::DAMAGE_INDICATOR),
            EntityDataValue::Particles(vec![
                ParticleOptions::EXPLOSION,
                ParticleOptions::EntityEffect(0xFF_00_00_00),
            ]),
            EntityDataValue::VillagerData {
                kind: 0,
                profession: 1,
                level: 2,
            },
            EntityDataValue::OptionalUnsignedInt(None),
            EntityDataValue::OptionalUnsignedInt(Some(7)),
            EntityDataValue::Pose(1),
            EntityDataValue::Variant {
                serializer: 21,
                id: 0,
            },
            EntityDataValue::OptionalGlobalPos(None),
            EntityDataValue::OptionalGlobalPos(Some(GlobalPos {
                dimension: id("overworld"),
                pos: BlockPos::new(0, 64, 0),
            })),
            EntityDataValue::Enum {
                serializer: 35,
                id: 1,
            },
            EntityDataValue::Vector3([1.0, 2.0, 3.0]),
            EntityDataValue::Quaternion([0.0, 0.0, 0.0, 1.0]),
        ];
        // Every registry-backed variant serializer (id 0 is valid in every registry; a
        // painting variant is a holder, so its first entry is 1) and every enum serializer
        // with each of its ordinals, plus every pose.
        for serializer in 21..=32 {
            values.push(EntityDataValue::Variant { serializer, id: 0 });
        }
        values.push(EntityDataValue::Variant {
            serializer: 34,
            id: 1,
        });
        for (serializer, ordinals) in [
            (35, 6),  // sniffer state
            (36, 4),  // armadillo state
            (37, 5),  // copper golem state
            (38, 4),  // weathering copper state
            (42, 2),  // humanoid arm
            (43, 16), // dye color
        ] {
            for id in 0..ordinals {
                values.push(EntityDataValue::Enum { serializer, id });
            }
        }
        for id in 0..=7 {
            values.push(EntityDataValue::Pose(id));
        }
        let items = values
            .into_iter()
            .enumerate()
            .map(|(index, value)| EntityDataItem {
                index: u8::try_from(index).expect("fits"),
                value,
            })
            .collect();
        corpus.push(&SetEntityData {
            entity_id: VarInt(42),
            items,
        })?;
        // No data at all: just the entity id and the end marker.
        corpus.push(&SetEntityData {
            entity_id: VarInt(42),
            items: Vec::new(),
        })?;
        Ok(())
    }

    /// Item stacks with data components: every item's default stack (every default component
    /// type with a valid value), each default type once removed (its absent form), and a simple
    /// value for the types no default carries, kept only when the type's schema encodes it.
    fn item_components(corpus: &mut Corpus) -> Result<()> {
        use plank_items::components::ComponentValue;
        use plank_items::ops::JsonOps;
        use plank_items::{ComponentType, ItemId, ItemStack};
        use plank_testkit::stacks::encode_stack;
        use serde_json::json;

        let stone = ItemId::from_name("minecraft:stone").context("stone")?;
        let items: Vec<ItemId> = plank_items::defaults::raw_json()?
            .iter()
            .filter_map(|(name, _)| ItemId::from_name(name))
            .collect();
        let slot = |corpus: &mut Corpus, stack: &ItemStack| -> Result<()> {
            let packet = ContainerSetSlot {
                container_id: VarInt(0),
                state_id: VarInt(0),
                slot: 36,
                stack: encode_stack(stack)?,
            };
            let components: Vec<&str> = stack.patch().entries().map(|(ty, _)| ty.name()).collect();
            corpus.push_slot(&packet, stack.item().name(), &components)
        };
        for item in &items {
            let stack = ItemStack::of(*item, 1);
            if !stack.is_empty() {
                slot(corpus, &stack)?;
            }
        }
        let mut removed = std::collections::BTreeSet::new();
        for item in &items {
            for (ty, value) in plank_items::defaults::of(*item).iter() {
                if !removed.insert(ty) {
                    continue;
                }
                // A default value travels only on an item that does not have it by itself.
                let mut stack = ItemStack::of(stone, 1);
                stack.set(ty, value.clone());
                slot(corpus, &stack)?;
                let mut stack = ItemStack::of(*item, 1);
                stack.remove(ty);
                slot(corpus, &stack)?;
            }
        }
        let candidates = [
            ComponentValue::Unit,
            ComponentValue::Int(1),
            ComponentValue::Float(1.0),
            ComponentValue::Bool(true),
            ComponentValue::Id(id("test")),
            ComponentValue::Enum(0),
            ComponentValue::Ref(0),
        ];
        // The types with a structured value and no default on any item.
        let structured = json!({
            "minecraft:custom_data": {"key": 1},
            "minecraft:custom_name": {"text": "Name", "color": "red"},
            "minecraft:can_place_on": {"blocks": "minecraft:stone"},
            "minecraft:can_break": [{"blocks": ["minecraft:dirt", "minecraft:stone"]}],
            "minecraft:custom_model_data": {"floats": [1.5], "flags": [true], "strings": ["a"], "colors": [255]},
            "minecraft:written_book_content": {"title": "Title", "author": "Author", "pages": ["One"]},
            "minecraft:trim": {"material": "minecraft:iron", "pattern": "minecraft:coast"},
            "minecraft:block_entity_data": {"id": "minecraft:chest", "x": 1},
            "minecraft:lodestone_tracker": {
                "target": {"dimension": "minecraft:overworld", "pos": [1, 2, 3]},
                "tracked": true
            },
            "minecraft:firework_explosion": {"shape": "star", "colors": [255], "has_trail": true},
            "minecraft:profile": {"name": "Player"},
            "minecraft:sulfur_cube_content": {"id": "minecraft:stone"},
            "minecraft:lock": {"items": "minecraft:stone"},
            "minecraft:container_loot": {"loot_table": "minecraft:chests/simple_dungeon"}
        });
        for ty in ComponentType::all() {
            if removed.contains(&ty) {
                continue;
            }
            if let Some(value) = structured.get(ty.name()) {
                let mut stack = ItemStack::of(stone, 1);
                match ComponentValue::decode(ty, &JsonOps, value) {
                    Ok(value) => {
                        stack.set(ty, value);
                        slot(corpus, &stack)?;
                    }
                    Err(error) => {
                        eprintln!(
                            "packet corpus: no value for the component {}: {error}",
                            ty.name()
                        );
                    }
                }
                continue;
            }
            let mut sent = false;
            for candidate in &candidates {
                let mut stack = ItemStack::of(stone, 1);
                stack.set(ty, candidate.clone());
                if encode_stack(&stack).is_ok() {
                    slot(corpus, &stack)?;
                    sent = true;
                    break;
                }
            }
            if !sent {
                eprintln!("packet corpus: no value for the component {}", ty.name());
            }
        }
        Ok(())
    }

    /// Item stacks in slots and menus: empty, plain, and a full container.
    fn inventory(corpus: &mut Corpus) -> Result<()> {
        for stack in [
            EncodedStack::EMPTY,
            EncodedStack::bare(1, 1),
            EncodedStack::bare(1, 64),
            EncodedStack::bare(100, 16),
        ] {
            corpus.push(&ContainerSetSlot {
                container_id: VarInt(0),
                state_id: VarInt(3),
                slot: 36,
                stack: stack.clone(),
            })?;
        }
        corpus.push(&ContainerSetContent {
            container_id: VarInt(1),
            state_id: VarInt(4),
            items: vec![
                EncodedStack::bare(1, 1),
                EncodedStack::EMPTY,
                EncodedStack::bare(100, 2),
            ],
            carried: EncodedStack::bare(2, 3),
        })?;
        corpus.push(&ContainerSetData {
            container_id: VarInt(1),
            id: 0,
            value: 200,
        })?;
        corpus.push(&ContainerClose {
            container_id: VarInt(1),
        })?;
        Ok(())
    }

    /// Objectives with every number format kind (and none).
    fn scoreboards(corpus: &mut Corpus) -> Result<()> {
        for format in [
            None,
            Some(NumberFormat::Blank),
            Some(NumberFormat::Styled(plank_types::text::Style::default())),
            Some(NumberFormat::Fixed(TextComponent::text("fixed"))),
        ] {
            for mode in [
                ObjectiveMode::Add,
                ObjectiveMode::Change,
                ObjectiveMode::Remove,
            ] {
                let shows = mode != ObjectiveMode::Remove;
                corpus.push(&SetObjective {
                    name: "objective".to_owned(),
                    mode,
                    display_name: shows.then(|| TextComponent::text("Objective")),
                    render_type: shows.then_some(RenderType::Hearts),
                    number_format: format.clone(),
                })?;
            }
        }
        Ok(())
    }

    /// Every team mode with every options flag, three colours, players present and absent, and
    /// each nametag visibility and collision rule.
    fn teams(corpus: &mut Corpus) -> Result<()> {
        let parameters =
            |flags: u8, color: Option<i32>, nametag: &str, collision: &str| TeamParameters {
                display_name: TextComponent::text("Team"),
                friendly_fire: flags & 1 != 0,
                see_friendly_invisibles: flags & 2 != 0,
                nametag_visibility: nametag.to_owned(),
                collision_rule: collision.to_owned(),
                color: color.map(VarInt),
                prefix: TextComponent::text("["),
                suffix: TextComponent::text("]"),
            };
        for mode in [
            TeamMode::Add,
            TeamMode::Remove,
            TeamMode::Change,
            TeamMode::Join,
            TeamMode::Leave,
        ] {
            for flags in 0..4u8 {
                for color in [None, Some(0), Some(1), Some(15)] {
                    corpus.push(&SetPlayerTeam {
                        team: "team".to_owned(),
                        mode,
                        parameters: Some(parameters(flags, color, "always", "always")),
                        players: Some(vec!["Alpha".to_owned(), "Bravo".to_owned()]),
                    })?;
                }
            }
            corpus.push(&SetPlayerTeam {
                team: "team".to_owned(),
                mode,
                parameters: Some(parameters(0, None, "always", "always")),
                players: None,
            })?;
        }
        for (nametag, collision) in [
            ("always", "always"),
            ("never", "never"),
            ("hide_for_other_teams", "push_other_teams"),
            ("hide_for_own_team", "push_own_team"),
        ] {
            corpus.push(&SetPlayerTeam {
                team: "team".to_owned(),
                mode: TeamMode::Change,
                parameters: Some(parameters(3, Some(5), nametag, collision)),
                players: None,
            })?;
        }
        Ok(())
    }

    /// Scores with and without a display name, each number format kind, and both reset forms.
    fn scores(corpus: &mut Corpus) -> Result<()> {
        for display in [None, Some(TextComponent::text("Seven"))] {
            for format in [
                None,
                Some(NumberFormat::Blank),
                Some(NumberFormat::Styled(plank_types::text::Style::default())),
                Some(NumberFormat::Fixed(TextComponent::text("fixed"))),
            ] {
                corpus.push(&SetScore {
                    owner: "Alex".to_owned(),
                    objective: "objective".to_owned(),
                    value: VarInt(7),
                    display_name: display.clone(),
                    number_format: format,
                })?;
            }
        }
        Ok(())
    }

    /// Block, section and level events.
    fn blocks(corpus: &mut Corpus) -> Result<()> {
        let pos = BlockPos::new(1, 64, -3);
        for sequence in [0, 1, i32::MAX] {
            corpus.push(&BlockChangedAck {
                sequence: VarInt(sequence),
            })?;
        }
        for progress in [0u8, 5, 10] {
            corpus.push(&BlockDestruction {
                entity_id: VarInt(7),
                pos,
                progress,
            })?;
        }
        // `block_entity_data` uses `ByteBufCodecs.TRUSTED_COMPOUND_TAG`, which rejects a
        // bare TAG_End ("Expected non-null compound tag"); an empty update tag is `0A 00`.
        for data in [
            Nbt(Some(plank_nbt::Tag::Compound(plank_nbt::Compound::new()))),
            Nbt(Some(plank_nbt::Tag::Compound(
                plank_nbt::Compound::new()
                    .with("id", plank_nbt::Tag::String("minecraft:chest".to_owned())),
            ))),
        ] {
            corpus.push(&BlockEntityData {
                pos,
                kind: VarInt(1),
                data,
            })?;
        }
        // The packet that opens a command block's editor: its `saveCustomOnly` tag (the
        // block's fields, a tracked last output and a custom name).
        let command_kind = plank_data::registry::static_registry("minecraft:block_entity_type")
            .and_then(|registry| registry.id_of("minecraft:command_block"))
            .unwrap_or(0);
        corpus.push(&BlockEntityData {
            pos,
            kind: VarInt(i32::try_from(command_kind).unwrap_or(i32::MAX)),
            data: Nbt(Some(plank_nbt::Tag::Compound(
                plank_nbt::Compound::new()
                    .with("Command", "scoreboard players set #a clk 1")
                    .with("SuccessCount", 3)
                    .with("CustomName", "{\"text\":\"Box\"}")
                    .with("TrackOutput", true)
                    .with("LastOutput", "[12:00:00] done")
                    .with("UpdateLastExecution", true)
                    .with("LastExecution", 1234i64)
                    .with("powered", false)
                    .with("conditionMet", true)
                    .with("auto", true),
            ))),
        })?;
        corpus.push(&BlockEvent {
            pos,
            b0: 1,
            b1: 2,
            block: VarInt(9),
        })?;
        for state in [0, 1, 100] {
            corpus.push(&BlockUpdate {
                pos,
                state: VarInt(state),
            })?;
        }
        corpus.push(&SectionBlocksUpdate {
            section: SectionPos::new(0, 4, 0),
            changes: vec![
                SectionBlockChange {
                    x: 0,
                    y: 0,
                    z: 0,
                    state: 1,
                },
                SectionBlockChange {
                    x: 15,
                    y: 15,
                    z: 15,
                    state: 100,
                },
            ],
        })?;
        for event in [1000, 1001, 2000] {
            corpus.push(&LevelEvent {
                event,
                pos,
                data: 0,
                global: event == 2000,
            })?;
        }
        corpus.push(&OpenSignEditor {
            pos,
            side: SignSide::Front,
        })?;
        corpus.push(&OpenSignEditor {
            pos,
            side: SignSide::Back,
        })?;
        for sound in [
            SoundEventRef::Registry(0),
            SoundEventRef::Direct {
                location: id("block.note_block.harp"),
                fixed_range: None,
            },
            SoundEventRef::Direct {
                location: id("block.note_block.harp"),
                fixed_range: Some(16.0),
            },
        ] {
            corpus.push(&Sound {
                sound,
                source: VarInt(0),
                x: 1,
                y: 64,
                z: -3,
                volume: 1.0,
                pitch: 1.5,
                seed: 42,
            })?;
        }
        for (source, sound) in [
            (None, None),
            (Some(VarInt(0)), None),
            (None, Some(id("ui.button.click"))),
            (Some(VarInt(3)), Some(id("music.overworld"))),
        ] {
            corpus.push(&StopSound { source, sound })?;
        }
        Ok(())
    }

    /// Entity lifecycle, movement and attribute packets.
    fn entities(corpus: &mut Corpus) -> Result<()> {
        corpus.push(&AddEntity {
            entity_id: VarInt(1),
            uuid: Uuid::from_u128(9),
            entity_type: VarInt(72),
            x: 0.5,
            y: -58.0,
            z: 0.5,
            velocity: LpVec3::ZERO,
            pitch: 0,
            yaw: 64,
            head_yaw: -64,
            data: VarInt(0),
        })?;
        corpus.push(&RemoveEntities {
            entity_ids: vec![VarInt(1), VarInt(2)],
        })?;
        corpus.push(&SetPassengers {
            vehicle: VarInt(1),
            passengers: vec![VarInt(2), VarInt(3)],
        })?;
        corpus.push(&SetEntityLink { source: 1, dest: 2 })?;
        for delta in [
            VecDelta::ZERO,
            VecDelta::Linear {
                xa: 1,
                ya: -2,
                za: 3,
            },
            VecDelta::Stepped {
                steps: vec![
                    DeltaStep {
                        ticks: 1,
                        xa: 10,
                        ya: 20,
                        za: 30,
                    },
                    DeltaStep {
                        ticks: 2,
                        xa: -10,
                        ya: 0,
                        za: 0,
                    },
                ],
                start_immediately: false,
            },
        ] {
            corpus.push(&MoveEntityPos {
                entity_id: VarInt(1),
                delta: delta.clone(),
                on_ground: true,
            })?;
            corpus.push(&MoveEntityPosRot {
                entity_id: VarInt(1),
                delta,
                yaw: 10,
                pitch: -20,
                on_ground: false,
            })?;
        }
        corpus.push(&MoveEntityRot {
            entity_id: VarInt(1),
            on_ground: true,
            yaw: 90,
            pitch: 45,
        })?;
        corpus.push(&RotateHead {
            entity_id: VarInt(1),
            head_yaw: -90,
        })?;
        for position in [
            PositionPath::Linear(Vec3::new(1.0, 2.0, 3.0)),
            PositionPath::Stepped {
                steps: vec![
                    PositionStep {
                        position: Vec3::new(0.0, 1.0, 2.0),
                        tick_offset: VarInt(1),
                    },
                    PositionStep {
                        position: Vec3::new(3.0, 4.0, 5.0),
                        tick_offset: VarInt(2),
                    },
                ],
                start_immediately: false,
            },
        ] {
            corpus.push(&EntityPositionSync {
                entity_id: VarInt(1),
                position,
                yaw: 1.0,
                pitch: 2.0,
                head_yaw: 3.0,
                on_ground: true,
            })?;
        }
        corpus.push(&UpdateAttributes {
            entity_id: VarInt(1),
            attributes: vec![
                AttributeSnapshot {
                    attribute: VarInt(0),
                    base: 20.0,
                    modifiers: vec![
                        AttributeModifier {
                            id: id("test/boost"),
                            amount: 1.5,
                            operation: VarInt(0),
                        },
                        AttributeModifier {
                            id: id("test/multiply"),
                            amount: -2.0,
                            operation: VarInt(2),
                        },
                    ],
                },
                AttributeSnapshot {
                    attribute: VarInt(1),
                    base: 0.1,
                    modifiers: Vec::new(),
                },
            ],
        })?;
        for action in 0..4u8 {
            corpus.push(&Animate {
                entity_id: VarInt(1),
                action,
            })?;
        }
        for hand in 0..2 {
            corpus.push(&SwingAnimation {
                entity_id: VarInt(1),
                hand: VarInt(hand),
                kind: VarInt(1),
                duration: VarInt(6),
            })?;
        }
        corpus.push(&SetEntityMotion {
            entity_id: VarInt(1),
            velocity: LpVec3(Vec3::new(0.1, -0.5, 2.0)),
        })?;
        corpus.push(&TakeItemEntity {
            item_id: VarInt(1),
            player_id: VarInt(2),
            amount: VarInt(3),
        })?;
        corpus.push(&SetEquipment {
            entity_id: VarInt(1),
            entries: vec![
                EquipmentEntry {
                    slot: 0,
                    stack: EncodedStack::bare(1, 1),
                },
                EquipmentEntry {
                    slot: 5,
                    stack: EncodedStack::bare(100, 2),
                },
            ],
        })?;
        corpus.push(&PlayerRotation {
            y_rot: 90.0,
            relative_y: false,
            x_rot: 45.0,
            relative_x: true,
        })?;
        for event in [0i8, 3, 35, -1] {
            corpus.push(&EntityEvent {
                entity_id: 1,
                event,
            })?;
        }
        for relatives in [0, 1, 0x1F] {
            corpus.push(&TeleportEntity {
                entity_id: VarInt(1),
                change: PositionMoveRotation {
                    position: Vec3::new(1.0, 2.0, 3.0),
                    delta: Vec3::new(0.0, -0.1, 0.0),
                    yaw: 90.0,
                    pitch: 45.0,
                },
                relatives,
                on_ground: true,
            })?;
        }
        corpus.push(&MoveVehicle {
            x: 1.0,
            y: 2.0,
            z: 3.0,
            yaw: 4.0,
            pitch: 5.0,
        })?;
        corpus.push(&SetCamera {
            camera_id: VarInt(2),
        })?;
        corpus.push(&SoundEntity {
            sound: SoundEventRef::Registry(0),
            source: VarInt(0),
            entity_id: VarInt(1),
            volume: 1.0,
            pitch: 1.0,
            seed: 7,
        })?;
        corpus.push(&ProjectilePower {
            entity_id: VarInt(1),
            acceleration_power: 0.5,
        })?;
        Ok(())
    }

    /// Player health, experience, effects and combat.
    fn living(corpus: &mut Corpus) -> Result<()> {
        for (health, food, saturation) in [(20.0f32, 20, 5.0f32), (0.0, 0, 0.0), (7.5, 13, 2.25)] {
            corpus.push(&SetHealth {
                health,
                food: VarInt(food),
                saturation,
            })?;
        }
        corpus.push(&SetExperience {
            progress: 0.5,
            level: VarInt(3),
            total: VarInt(100),
        })?;
        corpus.push(&HurtAnimation {
            entity_id: VarInt(1),
            yaw: 90.0,
        })?;
        corpus.push(&PlayerCombatEnd {
            duration: VarInt(20),
        })?;
        corpus.push(&PlayerCombatKill {
            player_id: VarInt(1),
            message: TextComponent::text("died"),
        })?;
        for flags in 0..4u8 {
            corpus.push(&UpdateMobEffect {
                entity_id: VarInt(1),
                effect: VarInt(1),
                amplifier: VarInt(2),
                duration: VarInt(100),
                flags,
            })?;
        }
        corpus.push(&RemoveMobEffect {
            entity_id: VarInt(1),
            effect: VarInt(1),
        })?;
        corpus.push(&Cooldown {
            group: id("test/group"),
            duration: VarInt(20),
        })?;
        Ok(())
    }

    /// Title and action bar text.
    fn titles(corpus: &mut Corpus) -> Result<()> {
        for text in [
            TextComponent::text("Title"),
            TextComponent::translatable("test.title", Vec::new()),
        ] {
            corpus.push(&SetTitleText { text: text.clone() })?;
            corpus.push(&SetSubtitleText { text: text.clone() })?;
            corpus.push(&SetActionBarText { text })?;
        }
        corpus.push(&SetTitlesAnimation {
            fade_in: 10,
            stay: 70,
            fade_out: 20,
        })?;
        corpus.push(&ClearTitles { reset_times: true })?;
        corpus.push(&ClearTitles { reset_times: false })?;
        // A show_dialog click event, by reference and inline (the dialog itself is registry data).
        let inline = plank_types::text::NbtValue::Compound(vec![
            (
                "type".to_owned(),
                plank_types::text::NbtValue::String("minecraft:notice".to_owned()),
            ),
            (
                "title".to_owned(),
                plank_types::text::NbtValue::String("Dialog".to_owned()),
            ),
        ]);
        for dialog in [
            plank_types::text::DialogRef::Reference(id("server_links")),
            plank_types::text::DialogRef::Inline(Box::new(inline)),
        ] {
            corpus.push(&SystemChat {
                content: TextComponent::text("dialog")
                    .click(plank_types::text::ClickEvent::ShowDialog(dialog)),
                overlay: false,
            })?;
        }
        Ok(())
    }

    /// Chunk and light data: section blobs with the single, indirect and global palettes of
    /// blocks and biomes, one block entity of every type, and light masks with and without
    /// arrays.
    fn chunks(corpus: &mut Corpus) -> Result<()> {
        use plank_protocol::packets::play::{
            ChunkBlockEntity, ChunkData, LevelChunkWithLight, LightData,
        };
        use plank_world::{ContainerKind, Palette, PalettedContainer};
        use plank_worldgen::pipeline::{GeneratorSpec, NoiseChunkGenerator};

        fn container(container: &PalettedContainer, out: &mut Vec<u8>) {
            let storage = container.storage();
            out.push(u8::try_from(storage.bits()).expect("bits fit"));
            let id = |value: u32| VarInt(i32::try_from(value).unwrap_or(i32::MAX));
            match container.palette() {
                Palette::Single(value) => id(*value).encode(out).expect("single palette"),
                Palette::Indirect(values) => {
                    VarInt(i32::try_from(values.len()).expect("palette length"))
                        .encode(out)
                        .expect("palette length");
                    for value in values {
                        id(*value).encode(out).expect("palette entry");
                    }
                }
                Palette::Global => {}
            }
            for word in storage.words() {
                i64::from_ne_bytes(word.to_ne_bytes())
                    .encode(out)
                    .expect("storage word");
            }
        }

        // A real generated 26.4 terrain chunk at a biome border (seed 1234567890, chunk
        // 10,-20), so the official 26.4 reader reads real block biome containers, not only
        // the synthetic ones below. Four of its sections replace the synthetic ones.
        let generated = if corpus.is_26_4() {
            // The generator's structure registry reads the template pools.
            plank_mojang::testing::install_templates().expect("structure templates");
            let generator = NoiseChunkGenerator::new(
                1_234_567_890,
                GeneratorSpec::overworld().expect("overworld spec"),
            )
            .expect("noise generator");
            Some(
                generator.terrain_chunk(plank_types::ChunkPos::new(10, -20), generator.dimension()),
            )
        } else {
            None
        };
        // 24 sections, cycling single, indirect and global palettes for blocks and biomes.
        let mut sections = Vec::new();
        for index in 0..24usize {
            if let Some(chunk) = &generated
                && let Some(section) = chunk.sections().get(index)
                && !matches!(section.biomes().palette(), Palette::Single(_))
            {
                // A section with a real biome border: several block biomes in one palette.
                section.non_air_count().encode(&mut sections)?;
                section.fluid_count().encode(&mut sections)?;
                container(section.blocks(), &mut sections);
                container(section.biomes(), &mut sections);
                continue;
            }
            let blocks = match index % 4 {
                0 => PalettedContainer::filled(ContainerKind::BlockStates, 0),
                1 => {
                    let mut c = PalettedContainer::filled(ContainerKind::BlockStates, 0);
                    c.set(0, 1);
                    c.set(1, 2);
                    c.set(2, 3);
                    c
                }
                2 => {
                    let mut c = PalettedContainer::filled(ContainerKind::BlockStates, 0);
                    for i in 0..600u16 {
                        c.set(usize::from(i) * 6, u32::from(i) * 7 + 1);
                    }
                    c
                }
                _ => PalettedContainer::filled(ContainerKind::BlockStates, 100),
            };
            // The session's own biome layout: 64 cells in 26.3, 4096 blocks in 26.4. The
            // adapter translates palette ids, not the layout, so the corpus writes what the
            // session reads.
            let biome_kind = ContainerKind::section_biomes(corpus.adapter.session());
            let biomes = match index % 3 {
                0 => PalettedContainer::filled(biome_kind, 41),
                1 => {
                    let mut c = PalettedContainer::filled(biome_kind, 41);
                    c.set(0, 1);
                    c.set(1, 2);
                    c
                }
                _ => {
                    let mut c = PalettedContainer::filled(biome_kind, 41);
                    // 26.3 reaches the global palette with 64 distinct values; 26.4's
                    // registry is too small to leave the hash-map palette, so it repeats 64.
                    for i in 0..biome_kind.size() {
                        let value = if corpus.is_26_4() {
                            u32::try_from(i % 64).expect("biome")
                        } else {
                            u32::try_from(i).expect("biome")
                        };
                        c.set(i, value);
                    }
                    c
                }
            };
            i16::try_from(index).expect("count").encode(&mut sections)?;
            i16::try_from(index).expect("count").encode(&mut sections)?;
            container(&blocks, &mut sections);
            container(&biomes, &mut sections);
        }

        // One block entity of every type with no update tag: the single TAG_End byte of
        // `Nbt(None)`, which the 26.3 jar's `BlockEntityInfo` codec
        // (`ByteBufCodecs.OPTIONAL_COMPOUND_TAG`) decodes to an empty optional and vanilla
        // itself writes when the update tag is empty. One entry with an empty compound keeps
        // the optional-present empty variant covered too (the codec accepts both), plus one
        // with content.
        let mut block_entities = Vec::new();
        if let Some(registry) = plank_data::registry::static_registry("minecraft:block_entity_type")
        {
            for index in 0..registry.entries.len() {
                let Ok(kind) = i32::try_from(index) else {
                    break;
                };
                block_entities.push(ChunkBlockEntity {
                    packed_xz: u8::try_from((index % 16) * 16 + (index / 16) % 16)
                        .expect("packed xz"),
                    y: i16::try_from(index / 256).unwrap_or(0) - 64,
                    kind: VarInt(kind),
                    data: Nbt(None),
                });
            }
        }
        block_entities.push(ChunkBlockEntity {
            packed_xz: 1,
            y: 1,
            kind: VarInt(0),
            data: Nbt(Some(plank_nbt::Tag::Compound(plank_nbt::Compound::new()))),
        });
        block_entities.push(ChunkBlockEntity {
            packed_xz: 0,
            y: 0,
            kind: VarInt(0),
            data: Nbt(Some(plank_nbt::Tag::Compound(
                plank_nbt::Compound::new()
                    .with("id", plank_nbt::Tag::String("minecraft:chest".to_owned())),
            ))),
        });

        let array = || ByteArray(vec![0xAB; LIGHT_ARRAY_LEN]);
        for (sky, block, empty_sky, empty_block) in [
            (true, true, false, false),
            (false, false, true, true),
            (true, false, true, false),
            (false, true, false, true),
        ] {
            let mut light = LightData {
                sky_mask: BitSet::new(),
                block_mask: BitSet::new(),
                empty_sky_mask: BitSet::new(),
                empty_block_mask: BitSet::new(),
                sky_light: Vec::new(),
                block_light: Vec::new(),
            };
            for index in 0..3 {
                if sky {
                    light.sky_mask.set(index);
                    light.sky_light.push(array());
                }
                if block {
                    light.block_mask.set(index);
                    light.block_light.push(array());
                }
                if empty_sky {
                    light.empty_sky_mask.set(index);
                }
                if empty_block {
                    light.empty_block_mask.set(index);
                }
            }
            corpus.push(&LevelChunkWithLight {
                x: 2,
                z: -3,
                chunk: ChunkData {
                    heightmaps: Vec::new(),
                    sections: ByteArray(sections.clone()),
                    block_entities: block_entities.clone(),
                },
                light: light.clone(),
            })?;
            corpus.push(&LightUpdate {
                x: VarInt(2),
                z: VarInt(-3),
                light,
            })?;
        }
        Ok(())
    }

    /// Small fixed-layout packets: keep-alives, border, time, chat, menus, maps and light.
    fn misc(corpus: &mut Corpus) -> Result<()> {
        corpus.push(&KeepAlive { id: 42 })?;
        for difficulty in 0..4 {
            corpus.push(&ChangeDifficulty {
                difficulty: VarInt(difficulty),
                locked: difficulty % 2 == 1,
            })?;
        }
        for slot in [0, 8, -1] {
            corpus.push(&SetHeldSlot { slot: VarInt(slot) })?;
        }
        corpus.push(&SetChunkCacheCenter {
            x: VarInt(2),
            z: VarInt(-3),
        })?;
        corpus.push(&SetChunkCacheRadius { radius: VarInt(10) })?;
        corpus.push(&SetSimulationDistance {
            distance: VarInt(8),
        })?;
        for event in [0u8, 1, 3, 13] {
            corpus.push(&GameEvent { event, param: 0.5 })?;
        }
        for frozen in [false, true] {
            corpus.push(&TickingState {
                tick_rate: 20.0,
                frozen,
            })?;
        }
        corpus.push(&TickingStep { steps: VarInt(5) })?;
        corpus.push(&SetTime {
            game_time: 1234,
            clocks: vec![ClockState {
                clock: VarInt(0),
                total_ticks: VarLong(6000),
                partial_tick: 0.5,
                rate: 1.0,
            }],
        })?;
        corpus.push(&InitializeBorder {
            center_x: 0.0,
            center_z: 0.0,
            old_size: 100.0,
            new_size: 200.0,
            lerp_time: VarLong(20),
            absolute_max_size: VarInt(29_999_984),
            warning_blocks: VarInt(5),
            warning_time: VarInt(15),
        })?;
        corpus.push(&SetBorderCenter {
            center_x: 1.5,
            center_z: -1.5,
        })?;
        corpus.push(&SetBorderLerpSize {
            old_size: 10.0,
            new_size: 20.0,
            lerp_time: VarLong(5),
        })?;
        corpus.push(&SetBorderSize { size: 42.0 })?;
        corpus.push(&SetBorderWarningDelay {
            warning_delay: VarInt(10),
        })?;
        corpus.push(&SetBorderWarningDistance {
            warning_blocks: VarInt(3),
        })?;
        corpus.push(&SetDefaultSpawnPosition {
            dimension: id("overworld"),
            pos: BlockPos::new(0, 64, 0),
            yaw: 90.0,
            pitch: 0.0,
        })?;
        corpus.push(&ChunkBatchFinished {
            batch_size: VarInt(16),
        })?;
        for overlay in [false, true] {
            corpus.push(&SystemChat {
                content: TextComponent::text("hello"),
                overlay,
            })?;
        }
        corpus.push(&CustomPayload {
            channel: id("plank_test"),
            data: RawBytes(b"plank".to_vec()),
        })?;
        corpus.push(&Disconnect {
            reason: TextComponent::translatable("multiplayer.disconnect.kicked", Vec::new()),
        })?;
        corpus.push(&SetCursorItem {
            stack: EncodedStack::bare(1, 1),
        })?;
        corpus.push(&SetPlayerInventory {
            slot: VarInt(36),
            stack: EncodedStack::bare(1, 1),
        })?;
        corpus.push(&OpenScreen {
            container_id: VarInt(1),
            menu_type: VarInt(0),
            title: TextComponent::text("Chest"),
        })?;
        for slot in [
            DisplaySlot::List,
            DisplaySlot::Sidebar,
            DisplaySlot::BelowName,
            DisplaySlot::Team(SidebarTeam::Black),
        ] {
            corpus.push(&SetDisplayObjective {
                slot,
                objective: "objective".to_owned(),
            })?;
        }
        corpus.push(&ResetScore {
            owner: "Alex".to_owned(),
            objective: Some("objective".to_owned()),
        })?;
        corpus.push(&ResetScore {
            owner: "Alex".to_owned(),
            objective: None,
        })?;
        corpus.push(&AwardStats {
            stats: vec![StatValue {
                stat_type: VarInt(0),
                value: VarInt(0),
                amount: VarInt(1),
            }],
        })?;
        corpus.push(&PlayerInfoRemove {
            profile_ids: vec![Uuid::from_u128(1), Uuid::from_u128(2)],
        })?;
        for patch in [false, true] {
            corpus.push(&MapItemData {
                map_id: 1,
                scale: 2,
                locked: patch,
                decorations: Some(vec![
                    MapDecoration {
                        kind: 0,
                        x: 1,
                        y: -2,
                        rot: 3,
                        name: None,
                    },
                    MapDecoration {
                        kind: 5,
                        x: -1,
                        y: 2,
                        rot: 0,
                        name: Some(plank_nbt::Tag::String("marker".to_owned())),
                    },
                ]),
                patch: patch.then(|| MapPatch {
                    start_x: 0,
                    start_y: 0,
                    width: 2,
                    height: 2,
                    colors: vec![1, 2, 3, 4],
                }),
            })?;
        }
        corpus.push(&MapItemData {
            map_id: 2,
            scale: 0,
            locked: false,
            decorations: None,
            patch: None,
        })?;
        let mut sky_mask = BitSet::new();
        sky_mask.set(5);
        let mut empty_block_mask = BitSet::new();
        empty_block_mask.set(0);
        empty_block_mask.set(9);
        corpus.push(&LightUpdate {
            x: VarInt(-1),
            z: VarInt(2),
            light: plank_protocol::packets::play::LightData {
                sky_mask,
                block_mask: BitSet::new(),
                empty_sky_mask: BitSet::new(),
                empty_block_mask,
                sky_light: vec![ByteArray(vec![0xF0; LIGHT_ARRAY_LEN])],
                block_light: Vec::new(),
            },
        })?;
        corpus.push(&PostEffects {
            effects: Vec::new(),
        })?;
        Ok(())
    }
}

#[cfg(feature = "packet-tap")]
fn main() -> anyhow::Result<()> {
    // Only what the server installs: a packet it would drop must be dropped here too.
    plank_app::install_protocol_hooks();
    // The corpus is built packet by packet from the synchronized registries' entry
    // lists, which are read from the official server jars.
    plank_mojang::testing::install_registries()?;
    corpus::run()
}

#[cfg(not(feature = "packet-tap"))]
fn main() -> anyhow::Result<()> {
    anyhow::bail!("packet corpus: run with --features packet-tap")
}
