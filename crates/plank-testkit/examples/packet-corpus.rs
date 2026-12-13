//! Generated clientbound packet corpus for the packet oracle (see `tools/packet-oracle`).
//!
//! Encodes values that cover each variant and each optional present/absent of the nested
//! types the tests rarely reach, with Plank's own codecs, into a `.frames` file the oracle
//! decodes with the vanilla client's codecs. Run it and the oracle with `cargo xtask
//! packet-oracle` (or directly):
//!
//! ```text
//! cargo run -p plank-testkit --example packet-corpus --features packet-tap
//! cargo xtask packet-oracle --reencode
//! ```
//!
//! The output directory is `$PLANK_PACKET_TAP` (default `target/packet-tap`).

#[cfg(feature = "packet-tap")]
#[allow(
    clippy::print_stderr,
    reason = "a corpus generator reports what it wrote"
)]
mod corpus {
    use anyhow::Result;
    use plank_net::tap::FrameWriter;
    use plank_protocol::packets::play::GlobalPos;
    use plank_protocol::packets::play::advancement::{
        AdvancementProgress, AdvancementUpdate, CriterionEntry, CriterionProgress, DisplayInfo,
        PositionedAdvancement, ProgressEntry, UpdateAdvancements,
    };
    use plank_protocol::packets::play::boss::{
        BossBarColor, BossBarOverlay, BossEvent, BossEventOperation,
    };
    use plank_protocol::packets::play::entity::{EntityDataItem, EntityDataValue, SetEntityData};
    use plank_protocol::packets::play::inventory::{
        ContainerClose, ContainerSetContent, ContainerSetData, ContainerSetSlot,
    };
    use plank_protocol::packets::play::particles::{
        LevelParticles, ParticleOptions, PositionSource, TrailParticle, VibrationParticle,
    };
    use plank_protocol::packets::play::scoreboard::{
        NumberFormat, ObjectiveMode, RenderType, SetObjective, SetPlayerTeam, SetScore, TeamMode,
        TeamParameters,
    };
    use plank_protocol::types::{EncodedStack, EncodedStackTemplate, VarInt};
    use plank_protocol::{Encode, Packet, State, encode_packet};
    use plank_types::{BlockPos, TextComponent, Vec3};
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
    }

    impl Corpus {
        fn push<P: Packet + Encode>(&mut self, packet: &P) -> Result<()> {
            let bytes = encode_packet(packet)?;
            self.writer.write(State::Play, &bytes)?;
            self.packets += 1;
            Ok(())
        }
    }

    pub fn run() -> Result<()> {
        let dir = plank_net::tap::directory();
        let path = std::path::Path::new(&dir).join("corpus.frames");
        let mut corpus = Corpus {
            writer: FrameWriter::create(&path)?,
            packets: 0,
        };
        boss(&mut corpus)?;
        advancements(&mut corpus)?;
        particles(&mut corpus)?;
        entity_data(&mut corpus)?;
        inventory(&mut corpus)?;
        scoreboards(&mut corpus)?;
        teams(&mut corpus)?;
        scores(&mut corpus)?;
        eprintln!(
            "packet corpus: {} packets in {}",
            corpus.packets,
            path.display()
        );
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
                                        flags: flags & !1,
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
        ];
        options.extend(
            plank_protocol::packets::play::particles::particle_type::SIMPLE
                .iter()
                .map(|id| ParticleOptions::Simple(*id)),
        );
        for particle in options {
            for count in [0, 1, 5] {
                for randomization in 0..3 {
                    corpus.push(&LevelParticles {
                        particle,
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
        let values = vec![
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
}

#[cfg(feature = "packet-tap")]
fn main() -> anyhow::Result<()> {
    corpus::run()
}

#[cfg(not(feature = "packet-tap"))]
fn main() -> anyhow::Result<()> {
    anyhow::bail!("packet corpus: run with --features packet-tap")
}
