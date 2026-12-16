//! Block physics from Plank's data probe (ADR 0013): what the vanilla data generator does not
//! report about blocks and block states.
//!
//! Per block ([`BlockPhysics`], indexed like [`crate::blocks::BLOCKS`]): destroy time
//! (hardness), explosion resistance, whether drops need the correct tool, the `replaceable`
//! property, the block's item and the clone (pick block) item of its default state, its block
//! entity type, piston push reaction, note block instrument, random offset type, the `liquid`
//! property, the next weathering stage of copper blocks, the movement floats entities read
//! (friction, speed and jump factors, fall-distance reduction, bounce restitution), the experience
//! the block drops when broken ([`Experience`]) and the vanilla class name (used to check the
//! hand-written behaviour family table, D14).
//!
//! Per state ([`StatePhysics`], shared by every state with the same facts): collision, outline,
//! occlusion and support shapes (see [`crate::shapes`]), `isFaceSturdy` for six faces × three
//! support types, `isCollisionShapeFullBlock`, the legacy `isSolid`, the redstone conductor,
//! signal source and analog output predicates, random ticking, fluid, sound type, the fire
//! block's ignite and burn odds, `ignitedByLava`, `isSuffocating` and the reasons why its shapes
//! are *dynamic*. A dynamic state's shapes depend on more than the state (its
//! position, the level or the entity asking); the tables hold vanilla's answer for an empty level
//! at the origin, without the random offset, and the behaviour must be ported by hand.

use crate::blocks::block_index;
use crate::shapes::{Aabb, Face, shape};
use crate::sound::SoundType;

/// How a block reacts to pistons (`PushReaction`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PushReaction {
    /// Pushed and pulled.
    PushPull,
    /// Pushed but never pulled.
    Push,
    /// Destroyed (dropped) when pushed.
    Popped,
    /// Blocks the piston.
    Immoveable,
    /// Ignored by pistons (entities only).
    IgnoreEntity,
}

/// The random offset of plants and similar blocks (`OffsetType`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OffsetType {
    /// No offset.
    None,
    /// Horizontal offset.
    Xz,
    /// Horizontal and vertical offset.
    Xyz,
}

/// The fluid of a block state (`FluidState.getType()`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fluid {
    /// No fluid.
    Empty,
    /// Still water (sources, including waterlogged blocks).
    Water,
    /// Flowing water.
    FlowingWater,
    /// Still lava.
    Lava,
    /// Flowing lava.
    FlowingLava,
}

impl Fluid {
    /// Whether this is no fluid.
    pub fn is_empty(self) -> bool {
        self == Fluid::Empty
    }

    /// Whether this is water (still or flowing).
    pub fn is_water(self) -> bool {
        matches!(self, Fluid::Water | Fluid::FlowingWater)
    }

    /// Whether this is lava (still or flowing).
    pub fn is_lava(self) -> bool {
        matches!(self, Fluid::Lava | Fluid::FlowingLava)
    }
}

/// The support types of `isFaceSturdy` (`SupportType`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SupportType {
    /// The whole face.
    Full = 0,
    /// The centre 4×4 of the face.
    Center = 1,
    /// The face minus a 2-pixel border.
    Rigid = 2,
}

/// The block's shapes are marked as dynamic by vanilla (`hasDynamicShape`).
pub const DYNAMIC_SHAPE: u8 = 1;
/// The block has a random offset; shapes are stored without it.
pub const DYNAMIC_OFFSET: u8 = 2;
/// A shape query or the redstone conductor predicate read the level (block entity,
/// neighbours). Shulker boxes are the only such conductors: their collision shape follows the
/// lid, so only a closed box conducts (the table holds the closed answer).
pub const DYNAMIC_LEVEL: u8 = 4;
/// A shape depends on the entity asking (collision context).
pub const DYNAMIC_ENTITY: u8 = 8;

/// The per-block facts.
#[derive(Debug, Clone, Copy, PartialEq)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "independent facts the probe reads from the game"
)]
pub struct BlockPhysics {
    /// Hardness (`destroyTime`); −1 for unbreakable blocks.
    pub destroy_time: f32,
    /// Explosion resistance.
    pub explosion_resistance: f32,
    /// Drops only when broken with the correct tool.
    pub requires_correct_tool: bool,
    /// The `replaceable` property (placement may replace the block).
    pub replaceable: bool,
    /// Vanilla marks the shapes as dynamic (`hasDynamicShape`).
    pub dynamic_shape: bool,
    /// The `liquid` property (`BlockState.liquid()`): water, lava and bubble columns. A bucket
    /// emptied into a replaceable block breaks it first (with drops) unless it is a liquid;
    /// falling blocks fall through liquids.
    pub liquid: bool,
    /// `minecraft:item` id of `Block.asItem()` (0, air, when the block has no item).
    pub item: u16,
    /// `minecraft:item` id of the default state's clone (pick block) item (0 for none).
    pub clone_item: u16,
    /// `minecraft:block_entity_type` id of the block's block entity.
    pub block_entity: Option<u16>,
    /// Piston reaction.
    pub push_reaction: PushReaction,
    /// Note block instrument (serialized name, e.g. `harp`).
    pub instrument: &'static str,
    /// Random offset type.
    pub offset: OffsetType,
    /// Largest horizontal offset (0 without an offset).
    pub max_horizontal_offset: f32,
    /// Largest vertical offset (0 without an offset).
    pub max_vertical_offset: f32,
    /// The next weathering stage (`WeatheringCopper.getNext`) as a block index, unaffected →
    /// exposed → weathered → oxidized, for the 15 copper families (block, chiseled, cut, cut
    /// slab and stairs, door, trapdoor, grate, bulb, chain, bars, lantern, chest, golem statue,
    /// lightning rod). `None` for the oxidized stage, waxed blocks and every other block.
    pub weathering_next: Option<u16>,
    /// `getFriction`: how much lateral motion an entity standing on the block keeps per tick
    /// (0.6 for most blocks; ice 0.98, blue ice 0.989, slime 0.8).
    pub friction: f32,
    /// `getSpeedFactor`: multiplies an entity's motion on (or in) the block (soul sand and honey
    /// 0.4).
    pub speed_factor: f32,
    /// `getJumpFactor`: multiplies jump power on the block (honey 0.5).
    pub jump_factor: f32,
    /// `getFallDistanceReduction`: the share of the fall distance that does not count for fall
    /// damage when landing on the block (beds 0.5).
    pub fall_distance_reduction: f32,
    /// `getBounceRestitution`: the share of the downward speed an entity keeps, reversed, when it
    /// lands on the block without sneaking (slime 1.0, beds 0.75; 0 for no bounce).
    pub bounce_restitution: f32,
    /// The experience the block drops when broken with experience allowed (ores, spawners,
    /// sculk blocks), `None` for every other block. The creaking heart's award on removal is not
    /// a break drop and is not listed.
    pub experience: Option<Experience>,
    /// Simple name of the vanilla block class (`Block`, `SlabBlock`, ...).
    pub class: &'static str,
}

/// The experience a block drops when broken: `base` plus one `nextInt(bound)` draw from the
/// level random per entry of `draws`, in order (before enchantments modify it). Coal ore is
/// `0 + nextInt(3)`, a spawner `15 + nextInt(15) + nextInt(15)`, a sculk catalyst a constant 5.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Experience {
    /// The amount when every draw returns 0.
    pub base: u8,
    /// The bounds of the `nextInt` draws, in order.
    pub draws: &'static [u8],
}

impl Experience {
    /// The smallest amount.
    pub fn min(&self) -> u32 {
        u32::from(self.base)
    }

    /// The largest amount.
    pub fn max(&self) -> u32 {
        u32::from(self.base) + self.draws.iter().map(|d| u32::from(*d) - 1).sum::<u32>()
    }
}

impl BlockPhysics {
    /// The block index of the next weathering stage (see [`BlockPhysics::weathering_next`]).
    pub fn weathering_next_index(&self) -> Option<usize> {
        self.weathering_next.map(usize::from)
    }
}

/// The per-state facts (one entry per distinct combination).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "independent facts the probe reads from the game"
)]
pub struct StatePhysics {
    /// Collision shape index.
    pub collision: u16,
    /// Outline (selection) shape index.
    pub outline: u16,
    /// Occlusion shape index (empty when the state cannot occlude).
    pub occlusion: u16,
    /// Support shape index.
    pub support: u16,
    /// `isFaceSturdy` bits: bit `face * 3 + support type`.
    pub sturdy: u32,
    /// `isCollisionShapeFullBlock`.
    pub full_collision: bool,
    /// The legacy `BlockState.isSolid()`: forced on or off by a few blocks, `false` for blocks
    /// with dynamic shapes (vanilla caches no shapes for them), otherwise a collision shape
    /// whose bounds average at least 0.7292 blocks per axis or reach a full block in height.
    pub solid: bool,
    /// `isRedstoneConductor` at the origin of an empty level: the full collision test unless the
    /// block overrides it (never for glass, leaves, ice, observers, redstone blocks, TNT, ...;
    /// always for soul sand and mud). A shulker box's answer depends on its lid
    /// ([`DYNAMIC_LEVEL`]); the table holds the closed box.
    pub conductor: bool,
    /// `isSignalSource`.
    pub signal_source: bool,
    /// `hasAnalogOutputSignal` (comparators read the block).
    pub analog_output: bool,
    /// `isRandomlyTicking`.
    pub random_ticks: bool,
    /// The fluid.
    pub fluid: Fluid,
    /// The fluid is a source.
    pub fluid_source: bool,
    /// Fluid amount (8 for sources, 1–8 for flowing fluid, 0 without fluid).
    pub fluid_amount: u8,
    /// Index into [`crate::sound::SOUND_TYPES`].
    pub sound: u8,
    /// `DYNAMIC_*` bits (0 when the shapes depend on the state alone).
    pub dynamic: u8,
    /// The fire block's ignite odds (chance to catch fire from a neighbouring fire): its table
    /// for the block, 0 for blocks it does not list and for waterlogged states.
    pub ignite_odds: u8,
    /// The fire block's burn odds (chance to be consumed by fire): its table for the block, 0
    /// for blocks it does not list and for waterlogged states.
    pub burn_odds: u8,
    /// `ignitedByLava`: lava may set fire next to or above the block.
    pub ignited_by_lava: bool,
    /// `isSuffocating` at the origin of an empty level: an entity whose eyes are inside the
    /// state takes suffocation damage (stone and sand yes; glass, leaves and slabs no). A
    /// shulker box's answer follows its lid ([`DYNAMIC_LEVEL`]); the table holds the closed box.
    pub suffocating: bool,
}

impl StatePhysics {
    #[allow(clippy::too_many_arguments, clippy::fn_params_excessive_bools)]
    pub(crate) const fn new(
        collision: u16,
        outline: u16,
        occlusion: u16,
        support: u16,
        sturdy: u32,
        full_collision: bool,
        solid: bool,
        conductor: bool,
        signal_source: bool,
        analog_output: bool,
        random_ticks: bool,
        fluid: Fluid,
        fluid_source: bool,
        fluid_amount: u8,
        sound: u8,
        dynamic: u8,
        ignite_odds: u8,
        burn_odds: u8,
        ignited_by_lava: bool,
        suffocating: bool,
    ) -> Self {
        Self {
            collision,
            outline,
            occlusion,
            support,
            sturdy,
            full_collision,
            solid,
            conductor,
            signal_source,
            analog_output,
            random_ticks,
            fluid,
            fluid_source,
            fluid_amount,
            sound,
            dynamic,
            ignite_odds,
            burn_odds,
            ignited_by_lava,
            suffocating,
        }
    }

    /// Whether fire can burn the state (`FireBlock.canBurn`: ignite odds above 0).
    pub fn can_burn(&self) -> bool {
        self.ignite_odds > 0
    }

    /// The collision boxes.
    pub fn collision_shape(&self) -> &'static [Aabb] {
        shape(self.collision)
    }

    /// The outline (selection) boxes.
    pub fn outline_shape(&self) -> &'static [Aabb] {
        shape(self.outline)
    }

    /// The occlusion boxes.
    pub fn occlusion_shape(&self) -> &'static [Aabb] {
        shape(self.occlusion)
    }

    /// The support boxes.
    pub fn support_shape(&self) -> &'static [Aabb] {
        shape(self.support)
    }

    /// `isFaceSturdy(face, support)`.
    pub fn is_face_sturdy(&self, face: Face, support: SupportType) -> bool {
        self.sturdy & (1 << (face.ordinal() * 3 + support as usize)) != 0
    }

    /// The sound type.
    pub fn sound_type(&self) -> &'static SoundType {
        &crate::sound::SOUND_TYPES[usize::from(self.sound)]
    }
}

/// The physics tables of one version, in the canonical id space.
#[derive(Clone, Copy)]
struct Tables {
    /// Per block, in `BLOCKS` order.
    blocks: &'static [BlockPhysics],
    /// The kind of every block state, by canonical state id.
    state_kinds: &'static [u16],
    /// Distinct per-state physics.
    states: &'static [StatePhysics],
}

/// The tables of `version`: 26.3's values are stored in canonical order, so the lookup is a
/// plain array index either way.
fn tables(version: crate::GameVersion) -> Tables {
    match version {
        crate::GameVersion::V26_3 => Tables {
            blocks: generated_26_3::BLOCK_PHYSICS,
            state_kinds: generated_26_3::STATE_KINDS,
            states: generated_26_3::STATE_PHYSICS,
        },
        crate::GameVersion::V26_4 => Tables {
            blocks: generated::BLOCK_PHYSICS,
            state_kinds: generated::STATE_KINDS,
            states: generated::STATE_PHYSICS,
        },
    }
}

/// The tables of the version the current thread runs.
fn current() -> Tables {
    tables(crate::game_data::current())
}

/// The physics of block `index` (its `minecraft:block` registry id).
pub fn block(index: usize) -> Option<&'static BlockPhysics> {
    current().blocks.get(index)
}

/// The physics of the block named `name`, e.g. `minecraft:stone`.
pub fn block_named(name: &str) -> Option<&'static BlockPhysics> {
    block(block_index(crate::blocks::block(name)?.default_state)?)
}

/// The physics of the block owning `state`.
pub fn block_of_state(state: u16) -> Option<&'static BlockPhysics> {
    block(block_index(state)?)
}

/// The per-state physics of `state`.
pub fn state(state: u16) -> Option<&'static StatePhysics> {
    let tables = current();
    let kind = tables.state_kinds.get(usize::from(state))?;
    tables.states.get(usize::from(*kind))
}

/// Number of distinct per-state entries.
pub fn state_kind_count() -> usize {
    current().states.len()
}

#[rustfmt::skip]
#[allow(clippy::unreadable_literal, clippy::excessive_precision)]
#[path = "generated/block_physics.rs"]
mod generated;

#[rustfmt::skip]
#[allow(clippy::unreadable_literal, clippy::excessive_precision)]
#[path = "generated/block_physics_26_3.rs"]
mod generated_26_3;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::blocks::{BLOCKS, STATE_COUNT, block as block_def, default_state, has_fluid};
    use crate::registry::static_registry;
    use crate::shapes::{EMPTY_SHAPE, FULL_SHAPE};

    fn item_name(id: u16) -> &'static str {
        static_registry("minecraft:item")
            .unwrap()
            .entry(u32::from(id))
            .unwrap()
    }

    #[test]
    fn tables_cover_every_block_and_state() {
        assert_eq!(generated::BLOCK_PHYSICS.len(), BLOCKS.len());
        assert_eq!(generated::STATE_KINDS.len(), STATE_COUNT as usize);
        for s in 0..u16::try_from(STATE_COUNT).unwrap() {
            assert!(state(s).is_some());
        }
        assert!(state(u16::try_from(STATE_COUNT).unwrap()).is_none());
    }

    /// Reads one committed data file of `version`.
    fn data(version: &str, file: &str) -> serde_json::Value {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../data")
            .join(version)
            .join(file);
        let text = std::fs::read_to_string(&path)
            .unwrap_or_else(|error| panic!("{}: {error}", path.display()));
        serde_json::from_str(&text).unwrap()
    }

    /// Every 26.3 state reads the 26.3 probe's values in 26.3 mode, so a later difference in
    /// either data file cannot slip in.
    #[test]
    #[allow(clippy::too_many_lines, reason = "one pass over every probed state")]
    fn the_26_3_mode_reads_the_26_3_probe_values() {
        let physics = data("26.3", "block_physics.json");
        let shape_list = data("26.3", "block_shapes.json");
        let sound_list = data("26.3", "sound_types.json");
        let fields: Vec<&str> = physics["state_fields"]
            .as_array()
            .unwrap()
            .iter()
            .map(|field| field.as_str().unwrap())
            .collect();
        let at = |field: &str| fields.iter().position(|known| *known == field).unwrap();
        let shapes = shape_list["shapes"].as_array().unwrap();
        let sounds = sound_list.as_array().unwrap();
        let kinds = physics["kinds"].as_array().unwrap();
        let sound_events = static_registry("minecraft:sound_event").unwrap();
        let mut states = Vec::new();
        for block in physics["blocks"].as_array().unwrap() {
            let name = block["name"].as_str().unwrap();
            for kind in block["states"].as_array().unwrap() {
                states.push((name, usize::try_from(kind.as_u64().unwrap()).unwrap()));
            }
        }

        let boxes = |kind: &serde_json::Value, field: &str| -> Vec<[f64; 6]> {
            let index = usize::try_from(kind[at(field)].as_u64().unwrap()).unwrap();
            shapes[index]
                .as_array()
                .unwrap()
                .iter()
                .map(|b| {
                    let b = b.as_array().unwrap();
                    let mut out = [0.0; 6];
                    for (slot, value) in out.iter_mut().zip(b) {
                        *slot = value.as_f64().unwrap();
                    }
                    out
                })
                .collect()
        };
        // The sound type's own name is a Java constant label (two were renamed between the
        // versions); what a client hears is the events, the volume and the pitch.
        let sound = |kind: &serde_json::Value| -> (u32, u32, Vec<String>) {
            let sound = &sounds[usize::try_from(kind[at("sound")].as_u64().unwrap()).unwrap()];
            let event = |key: &str| {
                let name = sound[key].as_str().unwrap();
                if name.is_empty() || name == "minecraft:intentionally_empty" {
                    "<empty>".to_owned()
                } else {
                    name.to_owned()
                }
            };
            #[allow(
                clippy::cast_possible_truncation,
                reason = "the probe writes float values"
            )]
            let bits = |value: &serde_json::Value| (value.as_f64().unwrap() as f32).to_bits();
            (
                bits(&sound["volume"]),
                bits(&sound["pitch"]),
                ["break", "step", "place", "hit", "fall"]
                    .map(event)
                    .to_vec(),
            )
        };

        let mut checked = 0usize;
        for (state_26_3, (block, kind)) in states.iter().enumerate() {
            let Some(state_26_4) =
                crate::translation::BLOCK_STATES.from_26_3(u32::try_from(state_26_3).unwrap())
            else {
                continue;
            };
            let kind = &kinds[*kind];
            let got = crate::game_data::with_version(crate::GameVersion::V26_3, || {
                state(u16::try_from(state_26_4).unwrap()).unwrap()
            });
            let what = format!("{block} state {state_26_3} (canonical {state_26_4})");

            assert_eq!(
                got.collision_shape(),
                boxes(kind, "collision"),
                "{what}: collision"
            );
            assert_eq!(
                got.outline_shape(),
                boxes(kind, "outline"),
                "{what}: outline"
            );
            assert_eq!(
                got.occlusion_shape(),
                boxes(kind, "occlusion"),
                "{what}: occlusion"
            );
            assert_eq!(
                got.support_shape(),
                boxes(kind, "support"),
                "{what}: support"
            );
            assert_eq!(
                got.sturdy,
                u32::try_from(kind[at("sturdy")].as_u64().unwrap()).unwrap(),
                "{what}: sturdy"
            );
            for field in [
                "full_collision",
                "solid",
                "conductor",
                "signal_source",
                "analog_output",
                "random_ticks",
                "fluid_source",
                "ignited_by_lava",
                "suffocating",
            ] {
                let expected = kind[at(field)].as_bool().unwrap();
                let actual = match field {
                    "full_collision" => got.full_collision,
                    "solid" => got.solid,
                    "conductor" => got.conductor,
                    "signal_source" => got.signal_source,
                    "analog_output" => got.analog_output,
                    "random_ticks" => got.random_ticks,
                    "fluid_source" => got.fluid_source,
                    "ignited_by_lava" => got.ignited_by_lava,
                    _ => got.suffocating,
                };
                assert_eq!(actual, expected, "{what}: {field}");
            }
            let fluid = match kind[at("fluid")].as_str().unwrap() {
                "empty" => Fluid::Empty,
                "water" => Fluid::Water,
                "flowing_water" => Fluid::FlowingWater,
                "lava" => Fluid::Lava,
                "flowing_lava" => Fluid::FlowingLava,
                other => panic!("{what}: unknown fluid {other}"),
            };
            assert_eq!(got.fluid, fluid, "{what}: fluid");
            for field in ["fluid_amount", "dynamic", "ignite_odds", "burn_odds"] {
                let expected = u8::try_from(kind[at(field)].as_u64().unwrap()).unwrap();
                let actual = match field {
                    "fluid_amount" => got.fluid_amount,
                    "dynamic" => got.dynamic,
                    "ignite_odds" => got.ignite_odds,
                    _ => got.burn_odds,
                };
                assert_eq!(actual, expected, "{what}: {field}");
            }
            let sound_type = got.sound_type();
            let events = [
                sound_type.break_sound,
                sound_type.step_sound,
                sound_type.place_sound,
                sound_type.hit_sound,
                sound_type.fall_sound,
            ]
            .map(|id| {
                if id == u32::MAX {
                    "<empty>".to_owned()
                } else {
                    sound_events.entry(id).unwrap().to_owned()
                }
            })
            .to_vec();
            assert_eq!(
                (
                    sound_type.volume.to_bits(),
                    sound_type.pitch.to_bits(),
                    events
                ),
                sound(kind),
                "{what}: sound"
            );
            checked += 1;
        }
        assert_eq!(
            checked,
            states.len(),
            "every 26.3 state has a canonical state"
        );
    }

    #[test]
    fn hardness_spot_values() {
        let hardness = |name| block_named(name).unwrap().destroy_time;
        assert!((hardness("minecraft:stone") - 1.5).abs() < f32::EPSILON);
        assert!((hardness("minecraft:obsidian") - 50.0).abs() < f32::EPSILON);
        assert!((hardness("minecraft:bedrock") + 1.0).abs() < f32::EPSILON);
        assert!(hardness("minecraft:air").abs() < f32::EPSILON);
        let resistance = block_named("minecraft:obsidian")
            .unwrap()
            .explosion_resistance;
        assert!((resistance - 1200.0).abs() < f32::EPSILON);
    }

    #[test]
    fn correct_tool_requirement() {
        assert!(
            block_named("minecraft:stone")
                .unwrap()
                .requires_correct_tool
        );
        assert!(!block_named("minecraft:dirt").unwrap().requires_correct_tool);
        assert!(
            block_named("minecraft:obsidian")
                .unwrap()
                .requires_correct_tool
        );
    }

    #[test]
    fn replaceable_property() {
        assert!(block_named("minecraft:air").unwrap().replaceable);
        assert!(block_named("minecraft:water").unwrap().replaceable);
        assert!(block_named("minecraft:short_grass").unwrap().replaceable);
        assert!(!block_named("minecraft:stone").unwrap().replaceable);
    }

    #[test]
    fn items_and_clone_items() {
        let stone = block_named("minecraft:stone").unwrap();
        assert_eq!(item_name(stone.item), "minecraft:stone");
        assert_eq!(item_name(stone.clone_item), "minecraft:stone");
        let wall_sign = block_named("minecraft:oak_wall_sign").unwrap();
        assert_eq!(item_name(wall_sign.clone_item), "minecraft:oak_sign");
        let wire = block_named("minecraft:redstone_wire").unwrap();
        assert_eq!(item_name(wire.item), "minecraft:redstone");
        assert_eq!(item_name(wire.clone_item), "minecraft:redstone");
        let carrots = block_named("minecraft:carrots").unwrap();
        assert_eq!(item_name(carrots.clone_item), "minecraft:carrot");
        assert_eq!(
            item_name(block_named("minecraft:water").unwrap().clone_item),
            "minecraft:air"
        );
    }

    #[test]
    fn block_entities() {
        let be = |name| {
            block_named(name).unwrap().block_entity.map(|id| {
                static_registry("minecraft:block_entity_type")
                    .unwrap()
                    .entry(u32::from(id))
                    .unwrap()
            })
        };
        assert_eq!(be("minecraft:chest"), Some("minecraft:chest"));
        assert_eq!(be("minecraft:oak_wall_sign"), Some("minecraft:sign"));
        assert_eq!(be("minecraft:stone"), None);
    }

    #[test]
    fn classes_and_reactions() {
        let oak_slab = block_named("minecraft:oak_slab").unwrap();
        assert_eq!(oak_slab.class, "SlabBlock");
        assert_eq!(block_named("minecraft:stone").unwrap().class, "Block");
        assert_eq!(
            block_named("minecraft:obsidian").unwrap().push_reaction,
            PushReaction::Immoveable
        );
        assert_eq!(
            block_named("minecraft:stone").unwrap().instrument,
            "basedrum"
        );
        assert_eq!(
            block_named("minecraft:poppy").unwrap().offset,
            OffsetType::Xz
        );
    }

    #[test]
    fn shapes_and_support() {
        let stone = state(default_state("minecraft:stone").unwrap()).unwrap();
        assert_eq!(stone.collision, FULL_SHAPE);
        assert!(stone.full_collision);
        for face in Face::ALL {
            for support in [SupportType::Full, SupportType::Center, SupportType::Rigid] {
                assert!(stone.is_face_sturdy(face, support));
            }
        }
        let air = state(default_state("minecraft:air").unwrap()).unwrap();
        assert_eq!(air.collision, EMPTY_SHAPE);
        assert_eq!(air.sturdy, 0);

        let slab = block_def("minecraft:oak_slab").unwrap();
        let bottom = state(slab.state_with(&[("type", "bottom")]).unwrap()).unwrap();
        assert_eq!(bottom.collision_shape(), &[[0.0, 0.0, 0.0, 1.0, 0.5, 1.0]]);
        assert!(bottom.is_face_sturdy(Face::Down, SupportType::Full));
        assert!(!bottom.is_face_sturdy(Face::Up, SupportType::Full));
        assert!(!bottom.is_face_sturdy(Face::North, SupportType::Full));

        // A poppy's outline is stored without its random offset.
        let poppy = state(default_state("minecraft:poppy").unwrap()).unwrap();
        assert_eq!(poppy.dynamic & DYNAMIC_OFFSET, DYNAMIC_OFFSET);
        assert_eq!(poppy.collision, EMPTY_SHAPE);
        let outline = poppy.outline_shape();
        assert_eq!(outline.len(), 1);
        assert!((outline[0][0] - 0.3125).abs() < 1e-12 && (outline[0][3] - 0.6875).abs() < 1e-12);
    }

    #[test]
    fn fluids_match_the_hand_written_rule() {
        for s in 0..u16::try_from(STATE_COUNT).unwrap() {
            let physics = state(s).unwrap();
            assert_eq!(!physics.fluid.is_empty(), has_fluid(s), "state {s}");
        }
        let water = state(default_state("minecraft:water").unwrap()).unwrap();
        assert_eq!(
            (water.fluid, water.fluid_source, water.fluid_amount),
            (Fluid::Water, true, 8)
        );
        let lava = block_def("minecraft:lava").unwrap();
        let flowing = state(lava.state_with(&[("level", "3")]).unwrap()).unwrap();
        assert!(flowing.fluid.is_lava() && !flowing.fluid_source);
    }

    #[test]
    fn random_ticking() {
        let wheat = block_def("minecraft:wheat").unwrap();
        assert!(
            state(wheat.state_with(&[("age", "0")]).unwrap())
                .unwrap()
                .random_ticks
        );
        assert!(
            !state(wheat.state_with(&[("age", "7")]).unwrap())
                .unwrap()
                .random_ticks
        );
        assert!(
            !state(default_state("minecraft:stone").unwrap())
                .unwrap()
                .random_ticks
        );
    }

    /// The per-state physics of the default state of `name`.
    fn default_physics(name: &str) -> &'static StatePhysics {
        state(default_state(name).unwrap()).unwrap()
    }

    /// The per-state physics of every state of `name`.
    fn all_states(name: &str) -> impl Iterator<Item = &'static StatePhysics> {
        let block = block_def(name).unwrap();
        let count = u16::try_from(block.state_count()).unwrap();
        (block.first_state..block.first_state + count).map(|s| state(s).unwrap())
    }

    /// The blocks (without `minecraft:`) for which `test` holds in at least one state.
    fn blocks_where(test: impl Fn(&StatePhysics) -> bool) -> Vec<&'static str> {
        BLOCKS
            .iter()
            .filter(|b| all_states(b.name).any(&test))
            .map(|b| b.name.trim_start_matches("minecraft:"))
            .collect()
    }

    #[test]
    fn solid_is_probed_per_state() {
        // The plank-game helper's edge cases live next to it
        // (`families::state::tests::solid_matches_vanilla_edge_cases`); here the raw table.
        assert!(default_physics("minecraft:stone").solid);
        assert!(!default_physics("minecraft:air").solid);
        // Forced on without any collision.
        assert!(default_physics("minecraft:oak_sign").solid);
        assert_eq!(default_physics("minecraft:oak_sign").collision, EMPTY_SHAPE);
        // Forced off with a full-height collision box.
        assert!(!default_physics("minecraft:ladder").solid);
    }

    #[test]
    fn conductor_overrides() {
        let conductor = |name| default_physics(name).conductor;
        // The default predicate is the full collision cube.
        assert!(conductor("minecraft:stone"));
        assert!(conductor("minecraft:target"));
        assert!(!conductor("minecraft:air"));
        assert!(!conductor("minecraft:oak_slab"));
        // Full cubes that never conduct.
        for name in [
            "minecraft:glass",
            "minecraft:white_stained_glass",
            "minecraft:tinted_glass",
            "minecraft:oak_leaves",
            "minecraft:cherry_leaves",
            "minecraft:pale_oak_leaves",
            "minecraft:observer",
            "minecraft:redstone_block",
            "minecraft:tnt",
            "minecraft:ice",
            "minecraft:glowstone",
            "minecraft:sea_lantern",
            "minecraft:beacon",
            "minecraft:piston",
            "minecraft:copper_bulb",
            "minecraft:copper_grate",
        ] {
            let physics = default_physics(name);
            assert!(physics.full_collision, "{name} is a full cube");
            assert!(!physics.conductor, "{name} never conducts");
        }
        // Not full cubes, yet always conductors.
        for name in ["minecraft:soul_sand", "minecraft:mud"] {
            let physics = default_physics(name);
            assert!(!physics.full_collision, "{name} is lower than a block");
            assert!(physics.conductor, "{name} always conducts");
        }
        // Shulker boxes: the lid decides (only a closed box conducts); the table holds the
        // closed box and flags the level read.
        for physics in all_states("minecraft:shulker_box") {
            assert!(physics.conductor);
            assert_ne!(physics.dynamic & DYNAMIC_LEVEL, 0);
        }
        // Every override the table shows, by family. Blocks that never conduct and are never a
        // full cube (bamboo, scaffolding, powder snow, moving pistons, ...) look like the default.
        let named = [
            "beacon",
            "brittle_ice",
            "chorus_flower",
            "frosted_ice",
            "glowstone",
            "ice",
            "mud",
            "observer",
            "piston",
            "redstone_block",
            "sea_lantern",
            "soul_sand",
            "sticky_piston",
            "tnt",
        ];
        for name in blocks_where(|p| p.conductor != p.full_collision) {
            assert!(
                named.contains(&name)
                    || name.ends_with("_leaves")
                    || name.ends_with("glass")
                    || name.ends_with("copper_bulb")
                    || name.ends_with("copper_grate"),
                "unexpected conductor override: {name}"
            );
        }
    }

    #[test]
    fn signal_sources() {
        for name in [
            "redstone_wire",
            "redstone_torch",
            "redstone_wall_torch",
            "lever",
            "stone_button",
            "oak_button",
            "stone_pressure_plate",
            "light_weighted_pressure_plate",
            "tripwire_hook",
            "detector_rail",
            "repeater",
            "comparator",
            "observer",
            "redstone_block",
            "target",
            "daylight_detector",
            "trapped_chest",
            "lectern",
            "jukebox",
            "lightning_rod",
            "waxed_oxidized_lightning_rod",
            "sculk_sensor",
            "calibrated_sculk_sensor",
        ] {
            assert!(
                all_states(&format!("minecraft:{name}")).all(|p| p.signal_source),
                "{name} is a signal source in every state"
            );
        }
        for name in [
            "stone",
            "air",
            "chest",
            "note_block",
            "piston",
            "dispenser",
            "redstone_lamp",
            "copper_bulb",
            "tnt",
        ] {
            assert!(
                !default_physics(&format!("minecraft:{name}")).signal_source,
                "{name}"
            );
        }
        // No block's answer depends on its state.
        for name in blocks_where(|p| p.signal_source) {
            assert!(
                all_states(&format!("minecraft:{name}")).all(|p| p.signal_source),
                "{name}"
            );
        }
    }

    #[test]
    fn analog_outputs() {
        for name in [
            "chest",
            "trapped_chest",
            "copper_chest",
            "barrel",
            "shulker_box",
            "red_shulker_box",
            "dispenser",
            "dropper",
            "hopper",
            "furnace",
            "blast_furnace",
            "smoker",
            "brewing_stand",
            "decorated_pot",
            "crafter",
            "cauldron",
            "water_cauldron",
            "lava_cauldron",
            "powder_snow_cauldron",
            "composter",
            "cake",
            "candle_cake",
            "end_portal_frame",
            "respawn_anchor",
            "beehive",
            "bee_nest",
            "jukebox",
            "chiseled_bookshelf",
            "oak_shelf",
            "lectern",
            "copper_bulb",
            "copper_golem_statue",
            "creaking_heart",
            "command_block",
            "sculk_sensor",
            "detector_rail",
        ] {
            assert!(
                all_states(&format!("minecraft:{name}")).all(|p| p.analog_output),
                "{name} has an analog output in every state"
            );
        }
        for name in [
            "stone",
            "air",
            "ender_chest",
            "redstone_block",
            "comparator",
            "note_block",
            "daylight_detector",
        ] {
            assert!(
                !default_physics(&format!("minecraft:{name}")).analog_output,
                "{name}"
            );
        }
    }

    #[test]
    fn liquid_blocks() {
        let liquid: Vec<&str> = BLOCKS
            .iter()
            .enumerate()
            .filter(|(index, _)| block(*index).unwrap().liquid)
            .map(|(_, b)| b.name)
            .collect();
        assert_eq!(
            liquid,
            [
                "minecraft:water",
                "minecraft:lava",
                "minecraft:bubble_column"
            ]
        );
        // Waterlogged blocks and water plants hold water but are not liquids.
        assert!(!block_named("minecraft:kelp").unwrap().liquid);
        assert!(!block_named("minecraft:oak_stairs").unwrap().liquid);
    }

    /// `(ignite, burn)` odds of the default state of `name`.
    fn odds(name: &str) -> (u8, u8) {
        let physics = default_physics(name);
        (physics.ignite_odds, physics.burn_odds)
    }

    #[test]
    fn flammability_spot_values() {
        for name in [
            "oak_planks",
            "spruce_planks",
            "bamboo_planks",
            "oak_slab",
            "oak_fence",
        ] {
            assert_eq!(odds(&format!("minecraft:{name}")), (5, 20), "{name}");
        }
        for name in ["oak_log", "stripped_birch_log", "oak_wood", "bamboo_block"] {
            assert_eq!(odds(&format!("minecraft:{name}")), (5, 5), "{name}");
        }
        for name in ["oak_leaves", "azalea_leaves", "white_wool", "red_wool"] {
            assert_eq!(odds(&format!("minecraft:{name}")), (30, 60), "{name}");
        }
        for name in ["white_carpet", "black_carpet"] {
            assert_eq!(odds(&format!("minecraft:{name}")), (60, 20), "{name}");
        }
        assert_eq!(odds("minecraft:tnt"), (15, 100));
        for name in [
            "stone",
            "air",
            "crimson_planks",
            "warped_stem",
            "netherrack",
            "glass",
        ] {
            assert_eq!(odds(&format!("minecraft:{name}")), (0, 0), "{name}");
            assert!(!default_physics(&format!("minecraft:{name}")).can_burn());
        }
        assert!(default_physics("minecraft:oak_planks").can_burn());
        // Waterlogged states never burn; the dry states of the same block do.
        for name in ["oak_slab", "oak_stairs", "oak_leaves", "oak_fence"] {
            let block = block_def(&format!("minecraft:{name}")).unwrap();
            let wet = state(block.state_with(&[("waterlogged", "true")]).unwrap()).unwrap();
            let dry = state(block.state_with(&[("waterlogged", "false")]).unwrap()).unwrap();
            assert_eq!((wet.ignite_odds, wet.burn_odds), (0, 0), "{name}");
            assert!(dry.ignite_odds > 0 && dry.burn_odds > 0, "{name}");
        }
    }

    #[test]
    fn ignited_by_lava_spot() {
        for name in [
            "oak_planks",
            "oak_log",
            "oak_leaves",
            "white_wool",
            "white_carpet",
            "bookshelf",
            "short_grass",
        ] {
            assert!(
                default_physics(&format!("minecraft:{name}")).ignited_by_lava,
                "{name}"
            );
        }
        for name in [
            "stone",
            "air",
            "glass",
            "crimson_planks",
            "warped_stem",
            "obsidian",
            "water",
        ] {
            assert!(
                !default_physics(&format!("minecraft:{name}")).ignited_by_lava,
                "{name}"
            );
        }
    }

    #[test]
    fn weathering_next_chain() {
        let next = |name: &str| {
            block_named(name)
                .unwrap()
                .weathering_next_index()
                .map(|index| BLOCKS[index].name)
        };
        for chain in [
            [
                "minecraft:copper_block",
                "minecraft:exposed_copper",
                "minecraft:weathered_copper",
                "minecraft:oxidized_copper",
            ],
            [
                "minecraft:cut_copper_slab",
                "minecraft:exposed_cut_copper_slab",
                "minecraft:weathered_cut_copper_slab",
                "minecraft:oxidized_cut_copper_slab",
            ],
        ] {
            for pair in chain.windows(2) {
                assert_eq!(next(pair[0]), Some(pair[1]), "{}", pair[0]);
            }
            assert_eq!(next(chain[3]), None, "{}", chain[3]);
        }
        for name in [
            "minecraft:waxed_copper_block",
            "minecraft:waxed_exposed_copper",
            "minecraft:waxed_oxidized_cut_copper_slab",
            "minecraft:stone",
            "minecraft:raw_copper_block",
        ] {
            assert_eq!(next(name), None, "{name}");
        }
        assert_eq!(
            generated::BLOCK_PHYSICS
                .iter()
                .filter(|p| p.weathering_next.is_some())
                .count(),
            15 * 3
        );
        // Every stage advances to a different block whose own chain ends within three steps.
        for (index, physics) in generated::BLOCK_PHYSICS.iter().enumerate() {
            let mut current = index;
            let mut steps = 0;
            while let Some(next) = generated::BLOCK_PHYSICS[current].weathering_next_index() {
                assert_ne!(next, current);
                current = next;
                steps += 1;
                assert!(steps <= 3, "{}", BLOCKS[index].name);
            }
            if physics.weathering_next.is_some() {
                assert!(
                    !BLOCKS[index].name.contains("waxed"),
                    "{}",
                    BLOCKS[index].name
                );
            }
        }
    }

    #[test]
    fn dynamic_blocks_are_flagged() {
        let dynamic = |name| state(default_state(name).unwrap()).unwrap().dynamic;
        assert_eq!(dynamic("minecraft:stone"), 0);
        assert_ne!(dynamic("minecraft:scaffolding") & DYNAMIC_ENTITY, 0);
        assert_ne!(dynamic("minecraft:shulker_box") & DYNAMIC_SHAPE, 0);
        assert_ne!(dynamic("minecraft:bamboo") & DYNAMIC_OFFSET, 0);
    }
    #[test]
    fn block_movement_floats() {
        let close = |a: f32, b: f32| (a - b).abs() < 1e-6;
        let b = |name| block_named(name).unwrap();
        assert!(close(b("minecraft:stone").friction, 0.6));
        assert!(close(b("minecraft:ice").friction, 0.98));
        assert!(close(b("minecraft:packed_ice").friction, 0.98));
        assert!(close(b("minecraft:blue_ice").friction, 0.989));
        let slime = b("minecraft:slime_block");
        assert!(close(slime.friction, 0.8));
        assert!(close(slime.bounce_restitution, 1.0));
        assert!(close(b("minecraft:soul_sand").speed_factor, 0.4));
        let honey = b("minecraft:honey_block");
        assert!(close(honey.speed_factor, 0.4));
        assert!(close(honey.jump_factor, 0.5));
        let bed = b("minecraft:red_bed");
        assert!(close(bed.fall_distance_reduction, 0.5));
        assert!(close(bed.bounce_restitution, 0.75));
        let stone = b("minecraft:stone");
        assert!(close(stone.speed_factor, 1.0) && close(stone.jump_factor, 1.0));
        assert!(close(stone.fall_distance_reduction, 0.0) && close(stone.bounce_restitution, 0.0));
        // Every coloured bed shares the bed's values, and so does the shelf mushroom; the straw
        // bed (its own class) has neither.
        for (index, name) in BLOCKS.iter().map(|b| b.name).enumerate() {
            let physics = block(index).unwrap();
            if physics.class == "BedBlock" {
                assert!(close(physics.fall_distance_reduction, 0.5), "{name}");
                assert!(close(physics.bounce_restitution, 0.75), "{name}");
            }
        }
        let shelf = b("minecraft:shelf_mushroom");
        assert!(close(shelf.fall_distance_reduction, 0.5));
        let straw = b("minecraft:straw_bed");
        assert!(close(straw.fall_distance_reduction, 0.0) && close(straw.bounce_restitution, 0.0));
    }

    #[test]
    fn suffocating_states() {
        let suffocating = |name| default_physics(name).suffocating;
        assert!(suffocating("minecraft:stone"));
        assert!(suffocating("minecraft:sand"));
        assert!(suffocating("minecraft:dirt"));
        assert!(!suffocating("minecraft:air"));
        assert!(!suffocating("minecraft:glass"));
        assert!(!suffocating("minecraft:oak_leaves"));
        assert!(!suffocating("minecraft:water"));
        // The default slab is the bottom half: not a full collision shape.
        assert!(!suffocating("minecraft:oak_slab"));
        let double = block_def("minecraft:oak_slab")
            .unwrap()
            .state_with(&[("type", "double")])
            .unwrap();
        assert!(state(double).unwrap().suffocating);
    }

    #[test]
    fn ore_experience_ranges() {
        let range = |name| {
            let x = block_named(name).unwrap().experience.unwrap();
            (x.min(), x.max())
        };
        assert_eq!(range("minecraft:coal_ore"), (0, 2));
        assert_eq!(range("minecraft:deepslate_coal_ore"), (0, 2));
        assert_eq!(range("minecraft:diamond_ore"), (3, 7));
        assert_eq!(range("minecraft:emerald_ore"), (3, 7));
        assert_eq!(range("minecraft:redstone_ore"), (1, 5));
        assert_eq!(range("minecraft:lapis_ore"), (2, 5));
        assert_eq!(range("minecraft:nether_quartz_ore"), (2, 5));
        assert_eq!(range("minecraft:nether_gold_ore"), (0, 1));
        assert_eq!(range("minecraft:spawner"), (15, 43));
        assert_eq!(range("minecraft:sculk_catalyst"), (5, 5));
        assert_eq!(range("minecraft:sculk"), (1, 1));
        // The spawner draws twice; uniform providers draw once.
        assert_eq!(
            block_named("minecraft:spawner")
                .unwrap()
                .experience
                .unwrap()
                .draws,
            &[15, 15]
        );
        assert_eq!(
            block_named("minecraft:coal_ore")
                .unwrap()
                .experience
                .unwrap()
                .draws,
            &[3]
        );
        assert!(
            block_named("minecraft:iron_ore")
                .unwrap()
                .experience
                .is_none()
        );
        assert!(block_named("minecraft:stone").unwrap().experience.is_none());
    }
}
