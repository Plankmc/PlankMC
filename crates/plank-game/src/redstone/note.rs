//! Note blocks (M9 design D27, RS §1.10): the instrument from the blocks above and below (mob
//! heads included), use cycles `note`, attack plays, a rising power edge plays; `trigger_event`
//! plays the sound and sends the block event.
//!
//! * Instrument (`setInstrument`, at placement and on every shape update from above or below):
//!   the instrument of the block above when it works above a note block (mob heads, player
//!   heads); otherwise the one of the block below, harp when that one only works above. A
//!   block's instrument is the probe's (`BlockPhysics::instrument`); the three kinds of
//!   instrument are a hand table ([`InstrumentKind`], D33).
//! * `playNote`: queues the block event `(0, 0)` when the instrument works above a note block
//!   or the block above is air. Use cycles `note` (flags 3) then plays; a left click plays; a
//!   rising power edge plays, then `powered` follows the signal (flags 3).
//! * `triggerEvent` (in the block-event phase, D8): the instrument's sound at the block's
//!   centre, category `record`, volume 3, pitch `2^((note − 12) / 12)` for tunable instruments
//!   (computed in double precision and rounded once to `f32`, as Paper does; 1 otherwise). A
//!   player head plays the `note_block_sound` of its block entity inline by name (a direct
//!   holder, registered name or not: [`WorldEvent::DirectSound`]) and sends nothing without a
//!   valid one.
//!
//! Placement and shape updates are routed from `Family::NoteBlock`.

use plank_items::ItemStack;
use plank_types::{BlockPos, Identifier};

use super::interact::play_sound;
use crate::blocks::families::state::{get, get_bool, get_int, is_air, with, with_bool, with_int};
use crate::blocks::shape_update::ShapeUpdate;
use crate::entity::EntityRef;
use crate::interaction::place_context::{Hand, Hit, PlaceContext, Placer};
use crate::interaction::use_on::{InteractionResult, SwingSource};
use crate::redstone::signal::has_neighbor_signal;
use crate::world::block_events::block_event;
use crate::world::events::{SoundSource, WorldEvent};
use crate::world::flags::UpdateFlags;
use crate::world::game_event::{GameEvent, GameEventContext, block_center};
use crate::world::{BlockWorld, Direction, relative};

/// The note-block sound's volume.
pub const NOTE_VOLUME: f32 = 3.0;
/// The highest `note`; the next use wraps to 0.
pub const MAX_NOTE: i32 = 24;
/// Items that pass a click on the note block's top so they can be placed there (mob heads).
const TOP_INSTRUMENTS: &str = "minecraft:noteblock_top_instruments";
/// The block entity key of a player head's note-block sound.
const NOTE_BLOCK_SOUND: &str = "note_block_sound";

/// The type of a note-block instrument (`NoteBlockInstrument.Type`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstrumentKind {
    /// Chosen by the block below; tunable.
    BaseBlock,
    /// A mob head on top; plays its mob's sound at pitch 1.
    MobHead,
    /// A player head on top; plays the head's own sound at pitch 1.
    Custom,
}

/// The kind of the instrument named `instrument` (the `instrument` property's value).
pub fn instrument_kind(instrument: &str) -> InstrumentKind {
    match instrument {
        "zombie" | "skeleton" | "creeper" | "dragon" | "wither_skeleton" | "piglin" => {
            InstrumentKind::MobHead
        }
        "custom_head" => InstrumentKind::Custom,
        _ => InstrumentKind::BaseBlock,
    }
}

/// `worksAboveNoteBlock`: the instrument is chosen from above (mob and player heads).
fn works_above_note_block(instrument: &str) -> bool {
    instrument_kind(instrument) != InstrumentKind::BaseBlock
}

/// The sound of an instrument without a custom sound.
fn instrument_sound(instrument: &str) -> String {
    match instrument_kind(instrument) {
        InstrumentKind::MobHead => {
            let mob = if instrument == "dragon" {
                "ender_dragon"
            } else {
                instrument
            };
            format!("minecraft:block.note_block.imitate.{mob}")
        }
        InstrumentKind::BaseBlock | InstrumentKind::Custom => {
            format!("minecraft:block.note_block.{instrument}")
        }
    }
}

/// `BlockState.instrument()`: the instrument the block of `state` gives a note block.
pub fn block_instrument(state: u16) -> &'static str {
    plank_data::blocks::block_index(state)
        .and_then(plank_data::physics::block)
        .map_or("harp", |physics| physics.instrument)
}

/// `getPitchFromNote`: `2^((note − 12) / 12)` in double precision, rounded once to `f32`
/// (`f32::powf` would give 0.5297315 for note 1; Paper sends 0.5297316).
pub fn pitch_from_note(note: i32) -> f32 {
    #[allow(clippy::cast_possible_truncation)]
    let pitch = 2.0_f64.powf(f64::from(note - 12) / 12.0) as f32;
    pitch
}

/// `setInstrument`: `state` with the instrument the blocks above and below give it.
fn with_instrument(world: &dyn BlockWorld, pos: BlockPos, state: u16) -> u16 {
    let above = block_instrument(world.state(relative(pos, Direction::Up)));
    if works_above_note_block(above) {
        return with(state, "instrument", above);
    }
    let below = block_instrument(world.state(relative(pos, Direction::Down)));
    let instrument = if works_above_note_block(below) {
        "harp"
    } else {
        below
    };
    with(state, "instrument", instrument)
}

/// `getStateForPlacement` (note blocks): the default state with its instrument.
pub fn state_for_placement(
    world: &dyn BlockWorld,
    state: u16,
    context: &PlaceContext<'_>,
) -> Option<u16> {
    Some(with_instrument(world, context.clicked_pos(), state))
}

/// `updateShape` (note blocks): a change above or below recomputes the instrument.
pub fn update_shape(world: &mut dyn BlockWorld, update: &ShapeUpdate) -> u16 {
    if matches!(update.direction, Direction::Up | Direction::Down) {
        with_instrument(world.as_dyn(), update.pos, update.state)
    } else {
        update.state
    }
}

/// `playNote`: queues the block event `(0, 0)` unless a base instrument is muffled by a block
/// on top, then posts `note_block_play`.
fn play_note(world: &mut dyn BlockWorld, state: u16, pos: BlockPos, source: Option<EntityRef>) {
    let instrument = get(state, "instrument").unwrap_or("harp");
    if works_above_note_block(instrument) || is_air(world.state(relative(pos, Direction::Up))) {
        block_event(world, pos, state, 0, 0);
        let context = source.map_or_else(GameEventContext::default, GameEventContext::of);
        world.post_game_event(GameEvent::NOTE_BLOCK_PLAY, block_center(pos), &context);
        // `level.gameEvent(source, GameEvent.NOTE_BLOCK_PLAY, pos)`: the allay's vibration
        // listener is not registered with the GE seam yet, so it is asked directly.
        crate::entity::mob::kinds::allay::on_note_block_play(world, pos);
    }
}

/// `neighborChanged` (note blocks): a power change plays on the rising edge, then writes
/// `powered` (flags 3).
pub fn neighbor_changed(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    source_block: u32,
    moved_by_piston: bool,
) {
    let _ = (source_block, moved_by_piston);
    let signal = has_neighbor_signal(world.as_dyn(), pos);
    if signal == get_bool(state, "powered") {
        return;
    }
    if signal {
        play_note(world, state, pos, None);
    }
    world.set_block_default(pos, with_bool(state, "powered", signal), UpdateFlags::ALL);
}

/// `triggerEvent` (note blocks): plays the instrument's sound; `true` sends the
/// `block_event` packet. `false` for a player head without a sound.
pub fn trigger_event(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    b0: i32,
    b1: i32,
) -> bool {
    let _ = (b0, b1);
    let instrument = get(state, "instrument").unwrap_or("harp");
    let kind = instrument_kind(instrument);
    let pitch = if kind == InstrumentKind::BaseBlock {
        pitch_from_note(get_int(state, "note").unwrap_or(0))
    } else {
        1.0
    };
    if kind == InstrumentKind::Custom {
        // `Holder.direct(SoundEvent.createVariableRangeEvent(id))`: always inline.
        let Some(location) = custom_sound(world.as_dyn(), pos) else {
            return false;
        };
        world.context().events.push(WorldEvent::DirectSound {
            sound: crate::world::events::DirectSound {
                location,
                fixed_range: None,
            },
            source: SoundSource::Records,
            pos: [
                f64::from(pos.x) + 0.5,
                f64::from(pos.y) + 0.5,
                f64::from(pos.z) + 0.5,
            ],
            volume: NOTE_VOLUME,
            pitch,
            except: None,
        });
        return true;
    }
    play_sound(
        world,
        pos,
        &instrument_sound(instrument),
        SoundSource::Records,
        NOTE_VOLUME,
        pitch,
        None,
    );
    true
}

/// `getCustomSoundId`: the `note_block_sound` of the skull block entity above, `None` without
/// one or when it is not a valid identifier (the skull does not load it).
fn custom_sound(world: &dyn BlockWorld, pos: BlockPos) -> Option<Identifier> {
    let skull = plank_data::registry::static_registry("minecraft:block_entity_type")?
        .id_of("minecraft:skull")?;
    let entity = world.block_entity(relative(pos, Direction::Up))?;
    if entity.kind != skull {
        return None;
    }
    Identifier::parse(entity.nbt.string(NOTE_BLOCK_SOUND)?).ok()
}

/// `attack` (note blocks): a player started digging the block, which plays it.
pub fn attack(world: &mut dyn BlockWorld, state: u16, pos: BlockPos, player: i32) {
    play_note(world, state, pos, Some(EntityRef::Player(player)));
    // `NoteBlock.attack` awards the play statistic after the note.
    world
        .context()
        .award
        .award_stat(player, crate::award::stat::PLAY_NOTEBLOCK, 1);
}

/// `useWithoutItem` (note blocks): cycles `note` (flags 3) and plays.
pub fn use_without_item(
    world: &mut dyn BlockWorld,
    placer: &Placer,
    state: u16,
    pos: BlockPos,
) -> InteractionResult {
    let note = get_int(state, "note").unwrap_or(0);
    let state = with_int(state, "note", if note >= MAX_NOTE { 0 } else { note + 1 });
    world.set_block_default(pos, state, UpdateFlags::ALL);
    play_note(world, state, pos, Some(EntityRef::Player(placer.entity_id)));
    // `NoteBlock.useWithoutItem` awards the tune statistic.
    world
        .context()
        .award
        .award_stat(placer.entity_id, crate::award::stat::TUNE_NOTEBLOCK, 1);
    InteractionResult::Success(SwingSource::Client)
}

/// `useItemOn` (note blocks): a mob head clicked on the top passes (it is placed there);
/// anything else asks for the empty-hand use.
pub fn use_item_on(
    world: &mut dyn BlockWorld,
    placer: &Placer,
    hand: Hand,
    stack: &ItemStack,
    state: u16,
    hit: &Hit,
) -> InteractionResult {
    let _ = (world, placer, hand, state);
    let top_instrument = !stack.is_empty()
        && plank_data::tags::registry_tag("minecraft:item", TOP_INSTRUMENTS)
            .is_some_and(|tag| tag.contains(u32::from(stack.item().raw())));
    if top_instrument && hit.face == Direction::Up {
        InteractionResult::Pass
    } else {
        InteractionResult::TryWithEmptyHand
    }
}

#[cfg(test)]
mod tests {
    use plank_items::{ItemId, ItemStack};
    use plank_types::Vec3;

    use super::*;
    use crate::blocks::sign::sound_id;
    use crate::redstone::interact::testing::{
        Heard, block_event_packets, clear_events, lever_on_side, p, placer, s, set, sounds, sw,
    };
    use crate::world::block_events::BlockEventRecord;
    use crate::world::block_id;
    use crate::world::memory::MemoryWorld;

    fn instrument(world: &MemoryWorld, pos: BlockPos) -> &'static str {
        get(world.state(pos), "instrument").unwrap()
    }

    fn queued(world: &MemoryWorld) -> Vec<BlockEventRecord> {
        world.context_ref().block_events.records().to_vec()
    }

    fn note_event(pos: BlockPos) -> BlockEventRecord {
        BlockEventRecord {
            pos,
            block: block_id(s("note_block")),
            b0: 0,
            b1: 0,
        }
    }

    #[test]
    fn pitch_is_rounded_once_from_double_precision() {
        // The golden `m9_note_block_event_and_sound`: note 1 sounds at 0.5297316.
        assert_eq!(pitch_from_note(1).to_bits(), 0.529_731_6_f32.to_bits());
        assert_eq!(pitch_from_note(12), 1.0);
        assert_eq!(pitch_from_note(0), 0.5);
        assert_eq!(pitch_from_note(24), 2.0);
        for note in 0..=MAX_NOTE {
            #[allow(clippy::cast_possible_truncation)]
            let expected = (2.0_f64).powf(f64::from(note - 12) / 12.0) as f32;
            assert_eq!(pitch_from_note(note).to_bits(), expected.to_bits());
        }
    }

    #[test]
    fn every_instrument_has_its_sound() {
        let block = plank_data::blocks::block("minecraft:note_block").unwrap();
        let values = block
            .properties
            .iter()
            .find(|p| p.name == "instrument")
            .unwrap()
            .values;
        assert_eq!(values.len(), 27);
        for &value in values {
            if instrument_kind(value) == InstrumentKind::Custom {
                continue;
            }
            let sound = instrument_sound(value);
            assert!(sound_id(&sound).is_some(), "{value}: {sound}");
        }
        assert_eq!(
            instrument_kind("trumpet_oxidized"),
            InstrumentKind::BaseBlock
        );
        assert_eq!(instrument_kind("piglin"), InstrumentKind::MobHead);
        assert_eq!(
            instrument_sound("dragon"),
            "minecraft:block.note_block.imitate.ender_dragon"
        );
        assert_eq!(block_instrument(s("stone")), "basedrum");
        assert_eq!(block_instrument(s("zombie_head")), "zombie");
        assert_eq!(block_instrument(s("zombie_wall_head")), "harp");
        assert_eq!(block_instrument(s("player_head")), "custom_head");
        assert_eq!(block_instrument(s("air")), "harp");
    }

    #[test]
    fn note_instrument_use_attack_power_event() {
        let mut world = MemoryWorld::new();
        let note = p(0, 0, 0);
        world.put(p(0, -1, 0), s("stone"));
        // The instrument follows the block below through shape updates.
        set(&mut world, note, s("note_block"));
        set(&mut world, p(0, -1, 0), s("oak_planks"));
        assert_eq!(instrument(&world, note), "bass");
        set(&mut world, p(0, -1, 0), s("stone"));
        assert_eq!(instrument(&world, note), "basedrum");
        // Use cycles the note and queues the event; nothing sounds before the block events.
        let state = world.state(note);
        let result = use_without_item(&mut world, &placer(), state, note);
        assert_eq!(result, InteractionResult::Success(SwingSource::Client));
        assert_eq!(get(world.state(note), "note"), Some("1"));
        assert_eq!(queued(&world), [note_event(note)]);
        assert!(sounds(&world).is_empty());
        // The block-event phase: the sound (record, volume 3, the golden pitch), then the packet.
        world.step(1);
        assert_eq!(
            sounds(&world),
            [Heard {
                name: "minecraft:block.note_block.basedrum".into(),
                source: SoundSource::Records,
                volume: 3.0,
                pitch: 0.529_731_6,
                except: None,
            }]
        );
        assert_eq!(
            block_event_packets(&world),
            [(note, "minecraft:note_block", 0, 0)]
        );
        let events = world.context_ref().events.events();
        assert!(matches!(
            events[events.len() - 2],
            crate::world::events::WorldEvent::Sound { .. }
        ));
        // Attack plays the current note.
        clear_events(&mut world);
        let state = world.state(note);
        attack(&mut world, state, note, 7);
        assert_eq!(queued(&world), [note_event(note)]);
        world.step(1);
        assert_eq!(sounds(&world).len(), 1);
        // A rising power edge plays and sets `powered`; the falling edge only clears it.
        clear_events(&mut world);
        let lever = lever_on_side(&mut world, note, Direction::East);
        crate::redstone::interact::testing::pull(&mut world, lever);
        assert!(get_bool(world.state(note), "powered"));
        assert_eq!(queued(&world), [note_event(note)]);
        crate::redstone::interact::testing::pull(&mut world, lever);
        assert!(!get_bool(world.state(note), "powered"));
        assert_eq!(queued(&world), [note_event(note)]);
        world.step(1);
        assert_eq!(block_event_packets(&world).len(), 1);
        // A block on top muffles a base instrument: no event at all.
        clear_events(&mut world);
        set(&mut world, p(0, 1, 0), s("stone"));
        let state = world.state(note);
        use_without_item(&mut world, &placer(), state, note);
        assert_eq!(get(world.state(note), "note"), Some("2"));
        assert!(queued(&world).is_empty());
        // The note wraps from 24 to 0.
        world.put(note, with_int(world.state(note), "note", 24));
        let state = world.state(note);
        use_without_item(&mut world, &placer(), state, note);
        assert_eq!(get(world.state(note), "note"), Some("0"));
    }

    /// GX: using a note block posts `note_block_play` with the player; a muffled note posts
    /// nothing.
    #[test]
    fn note_block_posts_note_block_play() {
        let mut world = MemoryWorld::new();
        let note = p(0, 0, 0);
        world.put(p(0, -1, 0), s("stone"));
        world.put(note, s("note_block"));
        world.listen(note, 16);
        let state = world.state(note);
        use_without_item(&mut world, &placer(), state, note);
        let posts = world.take_game_events();
        assert_eq!(posts.len(), 1);
        assert_eq!(posts[0].event, GameEvent::NOTE_BLOCK_PLAY);
        assert_eq!(posts[0].origin, Vec3::new(0.5, 0.5, 0.5));
        assert_eq!(posts[0].context.source, Some(EntityRef::Player(7)));
        // A block on top muffles a base instrument: no event.
        world.put(p(0, 1, 0), s("stone"));
        let state = world.state(note);
        use_without_item(&mut world, &placer(), state, note);
        assert!(world.game_events().is_empty());
    }

    #[test]
    fn placement_reads_above_then_below() {
        let mut world = MemoryWorld::new();
        world.put(p(0, -1, 0), s("glass"));
        let stack = ItemStack::of(ItemId::from_name("minecraft:note_block").unwrap(), 1);
        let who = placer();
        let hit = Hit {
            pos: p(0, -1, 0),
            face: Direction::Up,
            location: Vec3::new(0.5, 0.0, 0.5),
            inside: false,
        };
        let context = PlaceContext::new(&world, &who, Hand::Main, &stack, hit);
        let placed = state_for_placement(&world, s("note_block"), &context).unwrap();
        assert_eq!(get(placed, "instrument"), Some("hat"));
        // A head below only works above: harp.
        world.put(p(0, -1, 0), s("creeper_head"));
        let placed = state_for_placement(&world, s("note_block"), &context).unwrap();
        assert_eq!(get(placed, "instrument"), Some("harp"));
        // A head above wins.
        world.put(p(0, 1, 0), s("skeleton_skull"));
        let placed = state_for_placement(&world, s("note_block"), &context).unwrap();
        assert_eq!(get(placed, "instrument"), Some("skeleton"));
    }

    #[test]
    fn head_note_sound() {
        let mut world = MemoryWorld::new();
        let note = p(0, 0, 0);
        world.put(p(0, -1, 0), s("stone"));
        set(&mut world, note, sw("note_block", &[("note", "5")]));
        // A zombie head on top: its sound at pitch 1, whatever the note.
        set(&mut world, p(0, 1, 0), s("zombie_head"));
        assert_eq!(instrument(&world, note), "zombie");
        let state = world.state(note);
        attack(&mut world, state, note, 7);
        world.step(1);
        let heard = sounds(&world);
        assert_eq!(heard.len(), 1);
        assert_eq!(heard[0].name, "minecraft:block.note_block.imitate.zombie");
        assert_eq!((heard[0].volume, heard[0].pitch), (3.0, 1.0));
        // A player head without a sound: the event runs but sends and plays nothing.
        clear_events(&mut world);
        set(&mut world, p(0, 1, 0), s("player_head"));
        assert_eq!(instrument(&world, note), "custom_head");
        let state = world.state(note);
        attack(&mut world, state, note, 7);
        assert_eq!(queued(&world), [note_event(note)]);
        world.step(1);
        assert!(queued(&world).is_empty());
        assert!(sounds(&world).is_empty());
        assert!(block_event_packets(&world).is_empty());
        // With a `note_block_sound`, that sound inline by name (registered or not) at pitch 1,
        // and the packet.
        for (sound, location) in [
            ("entity.pig.ambient", "minecraft:entity.pig.ambient"),
            ("plank:custom.tune", "plank:custom.tune"),
        ] {
            clear_events(&mut world);
            let mut head = world.block_entity(p(0, 1, 0)).cloned().unwrap();
            head.nbt.insert(NOTE_BLOCK_SOUND, sound);
            world.put_block_entity(p(0, 1, 0), head);
            let state = world.state(note);
            attack(&mut world, state, note, 7);
            world.step(1);
            assert!(sounds(&world).is_empty());
            assert_eq!(
                direct_sounds(&world),
                [(location.to_owned(), SoundSource::Records, 3.0, 1.0)]
            );
            assert_eq!(
                block_event_packets(&world),
                [(note, "minecraft:note_block", 0, 0)]
            );
        }
        // A name that is not an identifier is not loaded: nothing, like no sound at all.
        clear_events(&mut world);
        let mut head = world.block_entity(p(0, 1, 0)).cloned().unwrap();
        head.nbt.insert(NOTE_BLOCK_SOUND, "Not An Id");
        world.put_block_entity(p(0, 1, 0), head);
        let state = world.state(note);
        attack(&mut world, state, note, 7);
        world.step(1);
        assert!(direct_sounds(&world).is_empty());
        assert!(block_event_packets(&world).is_empty());
    }

    /// The inline sounds in the outbox: `(location, source, volume, pitch)`.
    fn direct_sounds(world: &MemoryWorld) -> Vec<(String, SoundSource, f32, f32)> {
        world
            .context_ref()
            .events
            .events()
            .iter()
            .filter_map(|event| match event {
                WorldEvent::DirectSound {
                    sound,
                    source,
                    volume,
                    pitch,
                    ..
                } => Some((sound.location.to_string(), *source, *volume, *pitch)),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn mob_head_item_passes_on_the_top_only() {
        let mut world = MemoryWorld::new();
        let note = p(0, 0, 0);
        world.put(note, s("note_block"));
        let head = ItemStack::of(ItemId::from_name("minecraft:zombie_head").unwrap(), 1);
        let stick = ItemStack::of(ItemId::from_name("minecraft:stick").unwrap(), 1);
        let hit = |face| Hit {
            pos: note,
            face,
            location: Vec3::new(0.5, 1.0, 0.5),
            inside: false,
        };
        let state = world.state(note);
        let who = placer();
        let mut use_with = |stack: &ItemStack, face| {
            use_item_on(&mut world, &who, Hand::Main, stack, state, &hit(face))
        };
        assert_eq!(use_with(&head, Direction::Up), InteractionResult::Pass);
        assert_eq!(
            use_with(&head, Direction::North),
            InteractionResult::TryWithEmptyHand
        );
        assert_eq!(
            use_with(&stick, Direction::Up),
            InteractionResult::TryWithEmptyHand
        );
        assert_eq!(
            use_with(&ItemStack::EMPTY, Direction::Up),
            InteractionResult::TryWithEmptyHand
        );
    }
}
