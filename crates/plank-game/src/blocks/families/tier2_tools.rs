//! Tool state swaps (tier 2): axes strip logs and wood, scrape weathered copper and take wax
//! off; hoes till dirt into farmland, coarse dirt and rooted dirt into dirt; shovels flatten
//! dirt into paths (dousing a lit campfire is the campfire's own use, `tier2_campfire`).
//!
//! In 26.3 these swaps are data. An item's `block_transformer` component names an entry of
//! the `minecraft:block_transformer` registry (`axe`, `hoe`, `shovel`), a list of transforms
//! read here from the extracted registry data. `Item.useOn` runs the first transform whose
//! block state provider has an answer for the clicked block, unless the clicked face is one of
//! its disallowed faces (`BlockTransformer.transformBlock`):
//!
//! * the provider is a list of rules (a block predicate, then a provider): a plain state, or
//!   a state that copies the clicked block's matching properties (`copy_properties`);
//!   predicates test block ids or tags at an offset from the clicked block (`air` above for
//!   tilling and flattening);
//! * the new state is first shaped by its six neighbours (`updateFromNeighbourShapes`) unless
//!   the transform says otherwise (copper doors and chests keep their halves);
//! * an interaction loot table drops its items (rooted dirt drops hanging roots from the
//!   clicked face);
//! * the tool takes `item_damage_per_use` damage (Unbreaking applies, creative is spared; a
//!   broken tool makes the holder's break event);
//! * the block is set with flags 11, under Paper's capture and replay like every item use
//!   (D13); the transform's sound plays at the block for everyone but the user, then its
//!   particle level event (scrape 3005, wax off 3004), then `block_change` with the new
//!   state; a double copper chest's other half posts its change before its particle.
//!
//! A player using the main hand while holding a shield (anything with `blocks_attacks`) in the
//! off hand, without sneaking, means to block: nothing is transformed.
//!
//! Two item uses swap a state without the data: a honeycomb waxes a copper block
//! ([`wax_block`]) and shears stop a growing plant head ([`stop_plant_head`]).

use plank_data::game_data::PerVersion;
use std::collections::HashMap;

use plank_items::ItemStack;
use plank_items::components::{ComponentType, ComponentValue};
use plank_types::BlockPos;
use serde_json::Value;

use super::state::{self, dir_from_name, in_tag, step};
use crate::blocks::shape_update::ShapeUpdate;
use crate::blocks::sign;
use crate::interaction::place::Capture;
use crate::interaction::place_context::{Hand, Hit, Placer};
use crate::interaction::use_on::{InteractionResult, SwingSource, UseOutcome, UseReply};
use crate::inventory::durability::{Durability, hurt_and_break};
use crate::loot::random::RandomSource;
use crate::world::events::{SoundSource, WorldEvent};
use crate::world::flags::UpdateFlags;
use crate::world::game_event::{GameEvent, GameEventContext, block_center};
use crate::world::{BlockWorld, Direction, UPDATE_SHAPE_ORDER, relative};

/// The registry the `block_transformer` component refers to.
const REGISTRY: &str = "minecraft:block_transformer";

/// Flags of the transform's `setBlock` (all, immediate).
const TRANSFORM_FLAGS: UpdateFlags = UpdateFlags::ALL_IMMEDIATE;

/// Half the width and height of an item entity (0.25 × 0.25).
const ITEM_HALF_SIZE: f64 = 0.125;

/// Vanilla's default pickup delay of a popped item.
const POP_PICKUP_DELAY: i32 = 10;

/// The last `age` of a growing plant head, at which it stops growing.
const PLANT_HEAD_MAX_AGE: i32 = 25;

/// A block predicate of the transform rules (`BlockPredicate`).
#[derive(Debug, Clone, PartialEq)]
enum Predicate {
    /// `matching_blocks`: the block at the offset is one of these (`minecraft:block` indices).
    Blocks {
        offset: [i32; 3],
        blocks: Vec<usize>,
    },
    /// `matching_blocks` with a tag, or `matching_block_tag`.
    Tag { offset: [i32; 3], tag: String },
    /// `all_of`.
    AllOf(Vec<Predicate>),
    /// `any_of`.
    AnyOf(Vec<Predicate>),
    /// `not`.
    Not(Box<Predicate>),
    /// `true`.
    True,
    /// Anything else: never matches.
    Unknown(String),
}

/// A block state provider of the transform rules (`BlockStateProvider`).
#[derive(Debug, Clone, PartialEq)]
enum Provider {
    /// A plain state (`{id, properties}`, the simple provider).
    State(u16),
    /// `copy_properties`: the source's state with the clicked block's matching properties.
    Copy(Box<Provider>),
    /// `rule_based`: the first rule whose predicate holds and whose provider answers, else
    /// the fallback.
    Rules {
        rules: Vec<(Predicate, Provider)>,
        fallback: Option<Box<Provider>>,
    },
    /// Anything else: no answer.
    Unknown(String),
}

/// One transform (`BlockTransformData`).
#[derive(Debug, Clone, PartialEq)]
#[allow(clippy::struct_excessive_bools)] // the data's own flags
struct Transform {
    provider: Provider,
    /// Sound event identifier (`None`: the empty sound).
    sound: Option<String>,
    /// Level event of the particle (`None` for `none`).
    particle: Option<i32>,
    disallowed_faces: Vec<Direction>,
    /// Interaction loot table.
    loot: Option<String>,
    /// `drop_strategy: clicked_face` (else from the middle).
    drop_from_face: bool,
    update_from_neighbors: bool,
    /// `transform_type: copper_chest`.
    copper_chest: bool,
    consume_on_use: bool,
    item_damage_per_use: i32,
}

/// The transforms of every registry entry, parsed from the extracted registry data.
fn transformers() -> &'static HashMap<&'static str, Vec<Transform>> {
    static TABLE: PerVersion<HashMap<&'static str, Vec<Transform>>> = PerVersion::new();
    #[cfg(test)]
    plank_mojang::testing::install_registries().expect("official server jar");
    TABLE.get_or_init(|| {
        plank_data::registry::registry_data(REGISTRY)
            .unwrap_or(&[])
            .iter()
            .filter_map(|(name, json)| {
                let value: Value = serde_json::from_str(json).ok()?;
                let transforms = value.as_array()?.iter().map(parse_transform).collect();
                Some((*name, transforms))
            })
            .collect()
    })
}

fn parse_transform(value: &Value) -> Transform {
    let text = |key: &str| value.get(key).and_then(Value::as_str);
    let flag =
        |key: &str, default: bool| value.get(key).and_then(Value::as_bool).unwrap_or(default);
    let particle = match text("particle") {
        Some("scrape") => Some(3005),
        Some("wax_on") => Some(3003),
        Some("wax_off") => Some(3004),
        _ => None,
    };
    let disallowed_faces = value
        .get("disallowed_faces")
        .and_then(Value::as_array)
        .map_or_default(|faces| {
            faces
                .iter()
                .filter_map(|f| f.as_str().and_then(dir_from_name))
                .collect()
        });
    Transform {
        provider: value
            .get("block_state_provider")
            .map_or(Provider::Unknown(String::new()), parse_provider),
        sound: text("sound").map(str::to_owned),
        particle,
        disallowed_faces,
        loot: text("loot").map(str::to_owned),
        drop_from_face: text("drop_strategy") == Some("clicked_face"),
        update_from_neighbors: flag("update_from_neighbors", true),
        copper_chest: text("transform_type") == Some("copper_chest"),
        consume_on_use: flag("consume_on_use", true),
        item_damage_per_use: value
            .get("item_damage_per_use")
            .and_then(Value::as_i64)
            .and_then(|d| i32::try_from(d).ok())
            .unwrap_or(0),
    }
}

/// Strips `minecraft:` from a type name.
fn kind(value: &Value) -> Option<&str> {
    let kind = value.get("type")?.as_str()?;
    Some(kind.strip_prefix("minecraft:").unwrap_or(kind))
}

/// A block state written as `{id, properties}` (or a bare id).
fn parse_state(value: &Value) -> Option<u16> {
    let (id, properties) = match value {
        Value::String(id) => (id.as_str(), None),
        _ => (value.get("id")?.as_str()?, value.get("properties")),
    };
    let mut result = state::default_of(id)?;
    if let Some(Value::Object(properties)) = properties {
        for (name, v) in properties {
            if let Some(v) = v.as_str() {
                result = state::with(result, name, v);
            }
        }
    }
    Some(result)
}

fn parse_provider(value: &Value) -> Provider {
    match kind(value) {
        None => {
            parse_state(value).map_or_else(|| Provider::Unknown(value.to_string()), Provider::State)
        }
        Some("simple_state_provider") => value
            .get("state")
            .and_then(parse_state)
            .map_or_else(|| Provider::Unknown(value.to_string()), Provider::State),
        Some("copy_properties") => Provider::Copy(Box::new(
            value
                .get("source")
                .map_or(Provider::Unknown(String::new()), parse_provider),
        )),
        Some("rule_based") => Provider::Rules {
            rules: value
                .get("rules")
                .and_then(Value::as_array)
                .map_or_default(|rules| {
                    rules
                        .iter()
                        .map(|rule| {
                            (
                                rule.get("if_true").map_or(Predicate::True, parse_predicate),
                                rule.get("then")
                                    .map_or(Provider::Unknown(String::new()), parse_provider),
                            )
                        })
                        .collect()
                }),
            fallback: value.get("fallback").map(|f| Box::new(parse_provider(f))),
        },
        Some(other) => Provider::Unknown(other.to_owned()),
    }
}

fn parse_offset(value: &Value) -> [i32; 3] {
    let mut offset = [0; 3];
    if let Some(list) = value.get("offset").and_then(Value::as_array) {
        for (slot, v) in offset.iter_mut().zip(list) {
            *slot = v.as_i64().and_then(|v| i32::try_from(v).ok()).unwrap_or(0);
        }
    }
    offset
}

/// The `minecraft:block` index of block `name`.
fn block_index_of(name: &str) -> Option<usize> {
    plank_data::blocks::block(name).and_then(|b| plank_data::blocks::block_index(b.default_state))
}

/// `matching_blocks`' `blocks`: an id, a `#tag`, or a list of ids.
fn parse_blocks(offset: [i32; 3], blocks: &Value) -> Predicate {
    match blocks {
        Value::String(tag) if tag.starts_with('#') => Predicate::Tag {
            offset,
            tag: tag[1..].to_owned(),
        },
        Value::String(id) => Predicate::Blocks {
            offset,
            blocks: block_index_of(id).into_iter().collect(),
        },
        Value::Array(ids) => Predicate::Blocks {
            offset,
            blocks: ids
                .iter()
                .filter_map(|id| id.as_str().and_then(block_index_of))
                .collect(),
        },
        other => Predicate::Unknown(other.to_string()),
    }
}

fn parse_predicate(value: &Value) -> Predicate {
    let offset = parse_offset(value);
    let list = |key: &str| {
        value
            .get(key)
            .and_then(Value::as_array)
            .map_or_default(|items| items.iter().map(parse_predicate).collect())
    };
    match kind(value) {
        Some("matching_blocks") => value
            .get("blocks")
            .map_or(Predicate::Unknown(String::new()), |b| {
                parse_blocks(offset, b)
            }),
        Some("matching_block_tag") => match value.get("tag").and_then(Value::as_str) {
            Some(tag) => Predicate::Tag {
                offset,
                tag: tag.to_owned(),
            },
            None => Predicate::Unknown(value.to_string()),
        },
        Some("all_of") => Predicate::AllOf(list("predicates")),
        Some("any_of") => Predicate::AnyOf(list("predicates")),
        Some("not") => Predicate::Not(Box::new(
            value
                .get("predicate")
                .map_or(Predicate::True, parse_predicate),
        )),
        Some("true") => Predicate::True,
        other => Predicate::Unknown(other.unwrap_or_default().to_owned()),
    }
}

fn offset_pos(pos: BlockPos, offset: [i32; 3]) -> BlockPos {
    BlockPos::new(pos.x + offset[0], pos.y + offset[1], pos.z + offset[2])
}

impl Predicate {
    fn test(&self, world: &dyn BlockWorld, pos: BlockPos) -> bool {
        match self {
            Self::Blocks { offset, blocks } => {
                plank_data::blocks::block_index(world.state(offset_pos(pos, *offset)))
                    .is_some_and(|index| blocks.contains(&index))
            }
            Self::Tag { offset, tag } => in_tag(world.state(offset_pos(pos, *offset)), tag),
            Self::AllOf(all) => all.iter().all(|p| p.test(world, pos)),
            Self::AnyOf(any) => any.iter().any(|p| p.test(world, pos)),
            Self::Not(inner) => !inner.test(world, pos),
            Self::True => true,
            Self::Unknown(_) => false,
        }
    }

    #[cfg(test)]
    fn is_known(&self) -> bool {
        match self {
            Self::AllOf(all) | Self::AnyOf(all) => all.iter().all(Self::is_known),
            Self::Not(inner) => inner.is_known(),
            Self::Unknown(_) => false,
            _ => true,
        }
    }
}

impl Provider {
    /// `getOptionalState` at `pos`.
    fn optional_state(&self, world: &dyn BlockWorld, pos: BlockPos) -> Option<u16> {
        match self {
            Self::State(state) => Some(*state),
            Self::Copy(source) => source
                .optional_state(world, pos)
                .map(|target| with_properties_of(target, world.state(pos))),
            Self::Rules { rules, fallback } => rules
                .iter()
                .filter(|(predicate, _)| predicate.test(world, pos))
                .find_map(|(_, then)| then.optional_state(world, pos))
                .or_else(|| fallback.as_ref()?.optional_state(world, pos)),
            Self::Unknown(_) => None,
        }
    }

    #[cfg(test)]
    fn is_known(&self) -> bool {
        match self {
            Self::State(_) => true,
            Self::Copy(source) => source.is_known(),
            Self::Rules { rules, fallback } => {
                rules
                    .iter()
                    .all(|(p, then)| p.is_known() && then.is_known())
                    && fallback.as_ref().is_none_or(|f| f.is_known())
            }
            Self::Unknown(_) => false,
        }
    }
}

/// `target.withPropertiesOf(from)`: every property of `target`'s block that `from` also has,
/// copied by name.
pub fn with_properties_of(target: u16, from: u16) -> u16 {
    let (Some(target_block), Some(from_block)) = (state::block(target), state::block(from)) else {
        return target;
    };
    let mut result = target;
    for property in target_block.properties {
        if from_block
            .properties
            .iter()
            .any(|p| p.name == property.name)
            && let Some(value) = state::get(from, property.name)
        {
            result = state::with(result, property.name, value);
        }
    }
    result
}

/// The registry entry named by a stack's `block_transformer` component.
pub fn transformer_of(stack: &ItemStack) -> Option<&'static str> {
    match stack.get(ComponentType::BLOCK_TRANSFORMER) {
        Some(ComponentValue::Ref(id)) => plank_items::registry::entry_of(REGISTRY, *id),
        _ => None,
    }
}

/// `Block.updateFromNeighbourShapes`: `state` at `pos` shaped by each neighbour in
/// [`UPDATE_SHAPE_ORDER`].
pub fn update_from_neighbour_shapes(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) -> u16 {
    let mut shaped = state;
    for direction in UPDATE_SHAPE_ORDER {
        let neighbor_pos = relative(pos, direction);
        let neighbor_state = world.state(neighbor_pos);
        shaped = super::update_shape(
            world,
            &ShapeUpdate {
                pos,
                state: shaped,
                direction,
                neighbor_pos,
                neighbor_state,
            },
        );
    }
    shaped
}

/// `ItemStack.hurtAndBreak(amount, player, hand)` of a used tool: Unbreaking through the
/// level random, creative players spared; a broken tool records the holder's break event.
pub fn hurt_held_item(
    stack: &mut ItemStack,
    amount: i32,
    placer: &Placer,
    hand: Hand,
    random: &mut dyn RandomSource,
    replies: &mut Vec<UseReply>,
) {
    if amount <= 0 {
        return;
    }
    if hurt_and_break(stack, amount, placer.infinite_materials(), random) == Durability::Broke {
        replies.push(UseReply::ItemBroke { hand });
    }
}

/// `level.playSound(user, pos, sound, BLOCKS, 1, 1)`: at the block's centre, for everyone but
/// the user.
pub fn play_sound_except(world: &mut dyn BlockWorld, pos: BlockPos, sound: &str, except: i32) {
    if let Some(sound) = sign::sound_id(sound) {
        world.context().events.push(WorldEvent::Sound {
            sound,
            source: SoundSource::Blocks,
            pos: [
                f64::from(pos.x) + 0.5,
                f64::from(pos.y) + 0.5,
                f64::from(pos.z) + 0.5,
            ],
            volume: 1.0,
            pitch: 1.0,
            except: Some(except),
        });
    }
}

/// `level.levelEvent(except, event, pos, 0)`.
pub fn level_event(world: &mut dyn BlockWorld, event: i32, pos: BlockPos, except: Option<i32>) {
    world.context().events.push(WorldEvent::LevelEvent {
        event,
        pos,
        data: 0,
        global: false,
        except,
    });
}

/// `Block.popResourceFromFace`: an item spawned just outside `face` of `pos`, pushed out of
/// it, with the default pickup delay.
fn pop_from_face(
    world: &mut dyn BlockWorld,
    random: &mut dyn RandomSource,
    pos: BlockPos,
    face: Direction,
    stack: ItemStack,
) {
    let [sx, sy, sz] = step(face);
    // Along the face's axis the item sits just outside it; across, at a random offset.
    let mut along = |s: i32| {
        if s == 0 {
            random.next_double_between(-0.25, 0.25)
        } else {
            f64::from(s) * (0.5 + ITEM_HALF_SIZE)
        }
    };
    let x = f64::from(pos.x) + 0.5 + along(sx);
    let y = f64::from(pos.y) + 0.5 + along(sy) - ITEM_HALF_SIZE;
    let z = f64::from(pos.z) + 0.5 + along(sz);
    let mut push = |s: i32, low: f64, high: f64, extra: f64| {
        if s == 0 {
            random.next_double_between(low, high)
        } else {
            f64::from(s) * 0.1 + extra
        }
    };
    let motion = [
        push(sx, -0.1, 0.1, 0.0),
        push(sy, 0.0, 0.1, 0.1),
        push(sz, -0.1, 0.1, 0.0),
    ];
    world.context().events.push(WorldEvent::SpawnItem {
        pos: [x, y, z],
        stack,
        motion: Some(motion),
        pickup_delay: POP_PICKUP_DELAY,
        thrower: None,
        owner: None,
    });
}

/// The items of an interaction loot table. Only the one vanilla transform uses is known: one
/// hanging roots (`till/rooted_dirt`); the interaction tables are not in the extracted loot.
fn interaction_loot(table: &str) -> Vec<ItemStack> {
    match table {
        "minecraft:till/rooted_dirt" => plank_items::ItemId::from_name("minecraft:hanging_roots")
            .map_or_default(|id| vec![ItemStack::of(id, 1)]),
        _ => Vec::new(),
    }
}

/// `BlockTransformer.transformBlock` for the stack in `hand` (see the module documentation):
/// `None` when the stack has no transformer or no transform applies (`PASS`).
pub fn transform_block(
    world: &mut dyn BlockWorld,
    placer: &Placer,
    random: &mut dyn RandomSource,
    hand: Hand,
    stack: &mut ItemStack,
    other_hand: &ItemStack,
    hit: Hit,
) -> Option<UseOutcome> {
    transform_block_named(
        world,
        placer,
        random,
        hand,
        stack,
        other_hand,
        hit,
        transformer_of(stack)?,
    )
}

/// [`transform_block`] with the registry entry named directly (26.4's dispenser honeycomb
/// behaviour carries the `honeycomb` transformer, not a component on the item).
#[allow(
    clippy::too_many_arguments,
    reason = "vanilla's transformBlock reads the same context"
)]
pub fn transform_block_named(
    world: &mut dyn BlockWorld,
    placer: &Placer,
    random: &mut dyn RandomSource,
    hand: Hand,
    stack: &mut ItemStack,
    other_hand: &ItemStack,
    hit: Hit,
    transformer: &str,
) -> Option<UseOutcome> {
    let transforms = transformers().get(transformer)?;
    let blocking_intent = hand == Hand::Main
        && other_hand.has(ComponentType::BLOCKS_ATTACKS)
        && !placer.secondary_use;
    if blocking_intent {
        return None;
    }
    let pos = hit.pos;
    let (transform, new_state) = transforms.iter().find_map(|transform| {
        if transform.disallowed_faces.contains(&hit.face) {
            return None;
        }
        let state = transform.provider.optional_state(world.as_dyn(), pos)?;
        Some((transform, state))
    })?;
    let shaped = if transform.update_from_neighbors {
        update_from_neighbour_shapes(world, new_state, pos)
    } else {
        new_state
    };
    let old = world.state(pos);
    let mut replies = Vec::new();
    if let Some(table) = &transform.loot {
        for item in interaction_loot(table) {
            if transform.drop_from_face {
                pop_from_face(world, random, pos, hit.face, item);
            } else {
                world.context().events.push(WorldEvent::SpawnItem {
                    pos: [
                        f64::from(pos.x) + 0.5,
                        f64::from(pos.y) + 0.5 - ITEM_HALF_SIZE,
                        f64::from(pos.z) + 0.5,
                    ],
                    stack: item,
                    motion: None,
                    pickup_delay: POP_PICKUP_DELAY,
                    thrower: None,
                    owner: None,
                });
            }
        }
    }
    if stack.max_stack_size() > 1 {
        // `consume(n, player)`: a stackable transformer is used up unless the holder has
        // infinite materials.
        if transform.consume_on_use && !placer.infinite_materials() {
            stack.shrink(1);
        }
    } else {
        hurt_held_item(
            stack,
            transform.item_damage_per_use,
            placer,
            hand,
            random,
            &mut replies,
        );
    }
    let mut capture = Capture::new();
    capture.set_block(world, pos, shaped, TRANSFORM_FLAGS);
    capture.replay(world);
    if let Some(sound) = &transform.sound {
        play_sound_except(world, pos, sound, placer.entity_id);
    }
    // `BlockTransformer.transformBlock`: the particle, then `BLOCK_CHANGE` with the new
    // state; a paired copper chest half posts its change before its particle.
    let context = |affected: u16| {
        if placer.entity_id >= 0 {
            GameEventContext::of_entity_and_state(
                crate::entity::EntityRef::Player(placer.entity_id),
                affected,
            )
        } else {
            GameEventContext::of_state(affected)
        }
    };
    if let Some(event) = transform.particle {
        level_event(world, event, pos, Some(placer.entity_id));
    }
    world.post_game_event(GameEvent::BLOCK_CHANGE, block_center(pos), &context(shaped));
    if transform.copper_chest
        && in_tag(old, "minecraft:copper_chests")
        && state::get(old, "type").is_some_and(|t| t != "single")
        && let Some(connected) = super::facing::chest_connected_direction(old)
    {
        let neighbour = relative(pos, connected);
        world.post_game_event(
            GameEvent::BLOCK_CHANGE,
            block_center(neighbour),
            &context(world.state(neighbour)),
        );
        if let Some(event) = transform.particle {
            level_event(world, event, neighbour, Some(placer.entity_id));
        }
    }
    Some(UseOutcome {
        result: InteractionResult::Success(SwingSource::Client),
        replies,
    })
}

/// `HoneycombItem.getWaxed`: the waxed twin of a copper block with the state's properties.
pub fn waxed_state(state: u16) -> Option<u16> {
    let path = state::name(state).strip_prefix("minecraft:")?;
    let waxed = state::default_of(&format!("minecraft:waxed_{path}"))?;
    Some(with_properties_of(waxed, state))
}

/// `HoneycombItem.useOn`: waxes the clicked copper block under Paper's capture and replay,
/// with `block_change`, level event 3003 and the wax sound for everyone but the user; a
/// double chest's other half gets them too, the sound again at the clicked half. `None`
/// for a block without a waxed twin. A cancelled `entity.change_block` (Paper) passes and
/// resends a survival player's held slot.
pub fn wax_block(
    world: &mut dyn BlockWorld,
    placer: &Placer,
    hand: Hand,
    stack: &mut ItemStack,
    hit: Hit,
) -> Option<UseOutcome> {
    let pos = hit.pos;
    let old = world.state(pos);
    let waxed = waxed_state(old)?;
    let event = crate::hooks::EntityChangeBlock {
        entity: placer.entity_id,
        pos,
        to: waxed,
        cancelled: false,
    };
    let context = world.context_ref();
    let scope = context.hook_scope();
    match context
        .hooks
        .ask(|hooks| hooks.entity_change_block(scope, &event))
    {
        crate::hooks::Decision::Allow | crate::hooks::Decision::Modify(true) => {}
        crate::hooks::Decision::Cancel | crate::hooks::Decision::Modify(false) => {
            let mut outcome = UseOutcome::of(InteractionResult::Pass);
            if !placer.infinite_materials() {
                outcome
                    .replies
                    .push(UseReply::ResyncHeldSlot { hand, all: false });
            }
            return Some(outcome);
        }
    }
    stack.shrink(1);
    let mut capture = Capture::new();
    capture.set_block(world, pos, waxed, TRANSFORM_FLAGS);
    capture.replay(world);
    let other_half = (is_copper_chest(old) && state::get(old, "type") != Some("single"))
        .then(|| super::facing::chest_connected_direction(old))
        .flatten()
        .map(|direction| relative(pos, direction));
    for half in [Some(pos), other_half].into_iter().flatten() {
        let context = GameEventContext::of_entity_and_state(
            crate::entity::EntityRef::Player(placer.entity_id),
            world.state(half),
        );
        world.post_game_event(GameEvent::BLOCK_CHANGE, block_center(half), &context);
        level_event(
            world,
            sign::LEVEL_EVENT_WAX_ON,
            half,
            Some(placer.entity_id),
        );
        play_sound_except(world, pos, sign::WAX_ON_SOUND, placer.entity_id);
    }
    Some(UseOutcome::of(InteractionResult::Success(
        SwingSource::Client,
    )))
}

/// `ShearsItem.useOn`: a kelp or vine head that may still grow goes to its last age, with
/// the crop sound for everyone but the user, `block_change` and one damage on the shears.
/// `None` for anything else.
pub fn stop_plant_head(
    world: &mut dyn BlockWorld,
    placer: &Placer,
    random: &mut dyn RandomSource,
    hand: Hand,
    stack: &mut ItemStack,
    hit: Hit,
) -> Option<UseOutcome> {
    let pos = hit.pos;
    let old = world.state(pos);
    if !matches!(
        state::name(old),
        "minecraft:kelp"
            | "minecraft:weeping_vines"
            | "minecraft:twisting_vines"
            | "minecraft:cave_vines"
    ) || state::get_int(old, "age").is_none_or(|age| age >= PLANT_HEAD_MAX_AGE)
    {
        return None;
    }
    play_sound_except(
        world,
        pos,
        "minecraft:block.growing_plant.crop",
        placer.entity_id,
    );
    let stopped = state::with_int(old, "age", PLANT_HEAD_MAX_AGE);
    let mut capture = Capture::new();
    capture.set_block(world, pos, stopped, UpdateFlags::ALL);
    capture.replay(world);
    let context = GameEventContext::of_entity_and_state(
        crate::entity::EntityRef::Player(placer.entity_id),
        stopped,
    );
    world.post_game_event(GameEvent::BLOCK_CHANGE, block_center(pos), &context);
    let mut outcome = UseOutcome::of(InteractionResult::Success(SwingSource::Client));
    hurt_held_item(stack, 1, placer, hand, random, &mut outcome.replies);
    Some(outcome)
}

/// Whether `state` is a copper chest (`CopperChestBlock.chestCanConnectTo`).
pub fn is_copper_chest(state: u16) -> bool {
    in_tag(state, "minecraft:copper_chests") && state::has(state, "type")
}

/// Whether `state` is a waxed copper chest (its block name carries the wax).
fn is_waxed_copper_chest(state: u16) -> bool {
    state::name(state).starts_with("minecraft:waxed_")
}

/// The weather stage of a copper chest block (`WeatherState` ordinal, wax aside):
/// unaffected 0, exposed 1, weathered 2, oxidized 3.
fn copper_weather_ordinal(state: u16) -> u8 {
    let name = state::name(state);
    if name.contains("oxidized") {
        3
    } else if name.contains("weathered") {
        2
    } else {
        u8::from(name.contains("exposed"))
    }
}

/// `CopperChestBlock`'s unwaxing of one half (`HoneycombItem.WAX_OFF_BY_BLOCK`): the
/// unwaxed block with the state's properties, or the state itself when it is not waxed
/// (or has no unwaxed counterpart).
fn unwaxed_chest_state(state: u16) -> u16 {
    let Some(unwaxed) = state::name(state).strip_prefix("minecraft:waxed_") else {
        return state;
    };
    match state::default_of(&format!("minecraft:{unwaxed}")) {
        Some(default) => with_properties_of(default, state),
        None => state,
    }
}

/// `CopperChestBlock.getLeastOxidizedChestOfConnectedBlocks` for a chest of state
/// `state` about to be placed (or grown from a copper block) at `pos`: when it pairs
/// (`type` is not single) with a copper chest half, the placed half takes the block of
/// the least-oxidized stage of the pair, unwaxing both halves first when only one is
/// waxed. The partner half follows through [`copper_chest_update`] on the neighbour
/// update the placement sends it.
pub fn least_oxidized_placement(world: &dyn BlockWorld, state: u16, pos: BlockPos) -> u16 {
    if !is_copper_chest(state) || state::get(state, "type") == Some("single") {
        return state;
    }
    let Some(direction) = super::facing::chest_connected_direction(state) else {
        return state;
    };
    let connected = world.state(relative(pos, direction));
    if !is_copper_chest(connected) {
        return state;
    }
    let (updated, connected_state) =
        if is_waxed_copper_chest(state) == is_waxed_copper_chest(connected) {
            (state, connected)
        } else {
            (unwaxed_chest_state(state), unwaxed_chest_state(connected))
        };
    let least = if copper_weather_ordinal(updated) <= copper_weather_ordinal(connected_state) {
        state::name(updated)
    } else {
        state::name(connected_state)
    };
    state::default_of(least).map_or(updated, |default| with_properties_of(default, updated))
}

/// `CopperChestBlock.updateShape`: chest pairing in which any copper chest connects to any
/// other (whatever their weathering or wax), then a paired half takes the block of its
/// partner when the partner changes (scraping or waxing one half of a double chest changes
/// both).
pub fn copper_chest_update(update: &ShapeUpdate) -> u16 {
    let state = update.state;
    let neighbour = update.neighbor_state;
    let direction = update.direction;
    let mut result = state;
    if is_copper_chest(neighbour) && state::is_horizontal(direction) {
        let neighbour_type = state::get(neighbour, "type").unwrap_or("single");
        if state::get(state, "type") == Some("single")
            && neighbour_type != "single"
            && state::get(state, "facing") == state::get(neighbour, "facing")
            && super::facing::chest_connected_direction(neighbour) == Some(direction.opposite())
        {
            let opposite = if neighbour_type == "left" {
                "right"
            } else {
                "left"
            };
            result = state::with(state, "type", opposite);
        }
    } else if super::facing::chest_connected_direction(state) == Some(direction)
        && state::get(state, "type") != Some("single")
    {
        result = state::with(state, "type", "single");
    }
    if is_copper_chest(neighbour)
        && state::get(result, "type") != Some("single")
        && super::facing::chest_connected_direction(result) == Some(direction)
    {
        return with_properties_of(state::default_state(neighbour), result);
    }
    result
}

/// `DoorBlock.updateShape` towards the other half when that half is a door of another block
/// (a copper door half just scraped or unwaxed): this half becomes that door, keeping its own
/// `half` (vanilla accepts any door there; the tier-1 rule only accepts the same block).
pub fn door_half_follows(update: &ShapeUpdate) -> Option<u16> {
    let state = update.state;
    let half = state::get(state, "half")?;
    let towards_other = if half == "lower" {
        Direction::Up
    } else {
        Direction::Down
    };
    let neighbour = update.neighbor_state;
    (update.direction == towards_other
        && !state::same_block(neighbour, state)
        && super::family(neighbour) == super::Family::Door
        && state::get(neighbour, "half").is_some_and(|h| h != half))
    .then(|| state::with(neighbour, "half", half))
}

/// Whether every transform of every entry was understood (a data check for the tests).
#[cfg(test)]
pub(super) fn all_transforms_known() -> Vec<String> {
    let mut unknown = Vec::new();
    for (name, transforms) in transformers() {
        for (i, t) in transforms.iter().enumerate() {
            if !t.provider.is_known() {
                unknown.push(format!("{name}[{i}]"));
            }
        }
    }
    unknown
}

/// The number of transforms of a registry entry (for the tests).
#[cfg(test)]
pub(super) fn transform_count(name: &str) -> usize {
    transformers().get(name).map_or(0, Vec::len)
}
