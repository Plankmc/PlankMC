//! The saved fields of a command block (`BaseCommandBlock.save`/`load` over
//! `CommandBlockEntity.saveAdditional`/`loadAdditional`), hand-derived from vanilla.

use plank_nbt::{Compound, Tag};
use plank_types::TextComponent;

use super::*;

fn text_tag(text: &str) -> Tag {
    encode_component(&NbtOps, &TextComponent::text(text)).unwrap()
}

#[test]
fn decode_defaults_match_load() {
    // Every key missing: vanilla's defaults.
    let fields = Fields::decode(&Compound::new());
    assert_eq!(fields, Fields::fresh(false));
    assert_eq!(fields.name(), TextComponent::text("@"));
    assert_eq!(fields.last_output_component(), TextComponent::text(""));
}

#[test]
fn round_trip_keeps_every_field() {
    let mut fields = Fields::fresh(true);
    fields.command = "say hi".to_owned();
    fields.success_count = 3;
    fields.custom_name = Some(text_tag("Box"));
    fields.last_output = Some(text_tag("[10:11:12] hi"));
    fields.last_execution = 1234;
    fields.powered = true;
    fields.condition_met = true;
    let mut nbt = Compound::new();
    fields.encode(&mut nbt);
    assert_eq!(Fields::decode(&nbt), fields);
    assert_eq!(fields.name(), TextComponent::text("Box"));
}

#[test]
fn encode_drops_what_load_would_not_read() {
    // Untracked output is not saved, and a stale key goes with it.
    let mut fields = Fields::fresh(false);
    fields.track_output = false;
    fields.last_output = Some(text_tag("stale"));
    fields.update_last_execution = false;
    fields.last_execution = 99;
    let mut nbt = Compound::new().with("LastOutput", text_tag("stale"));
    fields.encode(&mut nbt);
    assert!(!nbt.contains_key("LastOutput"), "untracked output saved");
    assert!(!nbt.contains_key("LastExecution"), "unupdated run saved");
    assert_eq!(Fields::decode(&nbt).last_output, None);
    assert_eq!(Fields::decode(&nbt).last_execution, NO_LAST_EXECUTION);

    // Tracked but never run: no LastExecution key.
    let mut nbt = Compound::new();
    Fields::fresh(false).encode(&mut nbt);
    assert!(!nbt.contains_key("LastExecution"));
    assert!(!nbt.contains_key("LastOutput"));
    assert!(!nbt.contains_key("CustomName"));
}

#[test]
fn decode_gates_output_and_execution_on_the_switches() {
    // Vanilla reads LastOutput only while tracking and LastExecution only while updating,
    // even when the keys are present.
    let nbt = Compound::new()
        .with("TrackOutput", Tag::Byte(0))
        .with("LastOutput", text_tag("hi"))
        .with("UpdateLastExecution", Tag::Byte(0))
        .with("LastExecution", Tag::Long(7));
    let fields = Fields::decode(&nbt);
    assert_eq!(fields.last_output, None);
    assert_eq!(fields.last_execution, NO_LAST_EXECUTION);
}

#[test]
fn fresh_fields_by_block() {
    // The chain block is automatic; the repeating and impulse blocks need redstone
    // (`Blocks` registers chain with `automatic` true, the other two false).
    for (name, auto) in [
        ("minecraft:command_block", false),
        ("minecraft:repeating_command_block", false),
        ("minecraft:chain_command_block", true),
    ] {
        let state = plank_data::blocks::default_state(name).unwrap();
        assert!(is_command_block(state), "{name}");
        assert_eq!(automatic_of(state), auto, "{name}");
        let fields = Fields::fresh_fields(auto);
        assert_eq!(fields.byte("auto"), Some(i8::from(auto)), "{name}");
        assert_eq!(Fields::decode(&fields), Fields::fresh(auto), "{name}");
    }
    assert_eq!(
        mode_of(plank_data::blocks::default_state("minecraft:command_block").unwrap()),
        Mode::Redstone
    );
    assert_eq!(
        mode_of(plank_data::blocks::default_state("minecraft:repeating_command_block").unwrap()),
        Mode::Auto
    );
    assert_eq!(
        mode_of(plank_data::blocks::default_state("minecraft:chain_command_block").unwrap()),
        Mode::Sequence
    );
}

// =============================================================================================
// Behaviour: power edges, scheduled ticks and placement, on a `MemoryWorld`.
// =============================================================================================

use plank_data::blocks::{block, default_state};
use plank_types::BlockPos;

use crate::entity::events::EntityEvent;
use crate::world::flags::UpdateFlags;
use crate::world::memory::MemoryWorld;
use crate::world::ticks::{TickKind, TickPriority, has_scheduled_tick, schedule_tick};
use crate::world::{BlockWorld, block_id};

fn sw(name: &str, facing: &str, conditional: bool) -> u16 {
    block(&format!("minecraft:{name}"))
        .unwrap()
        .state_with(&[
            ("facing", facing),
            ("conditional", if conditional { "true" } else { "false" }),
        ])
        .unwrap()
}

fn p(x: i32, y: i32, z: i32) -> BlockPos {
    BlockPos::new(x, y, z)
}

fn place(world: &mut MemoryWorld, pos: BlockPos, state: u16) {
    assert!(world.set_block_default(pos, state, UpdateFlags::ALL));
}

fn set_tag(world: &mut MemoryWorld, pos: BlockPos, key: &str, tag: Tag) {
    world
        .block_entity_mut(pos)
        .unwrap()
        .nbt
        .insert(key.to_owned(), tag);
}

fn tag(world: &MemoryWorld, pos: BlockPos, key: &str) -> Option<Tag> {
    world.block_entity(pos)?.nbt.get(key).cloned()
}

fn fields_at(world: &MemoryWorld, pos: BlockPos) -> Fields {
    fields(world, pos).unwrap()
}

/// The positions whose execution the tick queued for the application, in order.
fn queued(world: &mut MemoryWorld) -> Vec<BlockPos> {
    world
        .context()
        .events
        .entities
        .take()
        .into_iter()
        .filter_map(|event| match event {
            EntityEvent::CommandBlockRun { pos } => Some(pos),
            _ => None,
        })
        .collect()
}

fn schedule(world: &mut MemoryWorld, pos: BlockPos, delay: i32) {
    let state = world.state(pos);
    assert!(schedule_tick(
        world,
        TickKind::Block,
        pos,
        block_id(state),
        delay,
        TickPriority::Normal,
    ));
}

fn scheduled(world: &MemoryWorld, pos: BlockPos) -> bool {
    has_scheduled_tick(world, TickKind::Block, pos, block_id(world.state(pos)))
}

const POWER: &str = "redstone_block";

/// An impulse block runs one tick after power rises, marks its condition at the schedule,
/// and does not run again while the power stays or falls.
#[test]
fn impulse_runs_once_on_the_rising_edge() {
    let mut world = MemoryWorld::new();
    let impulse = p(0, 64, 0);
    place(&mut world, impulse, sw("command_block", "east", false));
    set_tag(&mut world, impulse, "Command", Tag::String("say hi".into()));
    place(&mut world, p(-1, 64, 0), s_of(POWER));
    assert!(scheduled(&world, impulse), "the rising edge schedules");
    assert!(
        fields_at(&world, impulse).condition_met,
        "marked unconditional at the schedule"
    );
    assert!(
        queued(&mut world).is_empty(),
        "nothing runs before the tick"
    );
    world.step(1);
    assert_eq!(queued(&mut world), [impulse], "runs one tick later");
    assert!(
        !scheduled(&world, impulse),
        "an impulse does not reschedule"
    );
    // Power stays, then falls: no second run.
    world.step(3);
    assert!(queued(&mut world).is_empty());
    place(&mut world, p(-1, 64, 0), 0);
    world.step(2);
    assert!(
        queued(&mut world).is_empty(),
        "the falling edge runs nothing"
    );
    assert!(!fields_at(&world, impulse).powered);
}

/// A conditional impulse checks the block behind it (against its facing) when power rises:
/// scheduled either way, but the tick runs it only when the mark held, and a failed
/// condition zeroes its success count.
#[test]
fn conditional_impulse_reads_the_block_behind() {
    let mut world = MemoryWorld::new();
    let (behind, impulse) = (p(0, 64, 0), p(1, 64, 0));
    place(&mut world, behind, sw("command_block", "east", false));
    place(&mut world, impulse, sw("command_block", "east", true));
    set_tag(&mut world, impulse, "Command", Tag::String("say hi".into()));
    set_tag(&mut world, impulse, "SuccessCount", Tag::Int(7));
    // Behind has succeeded: the condition is met and the tick runs the block.
    set_tag(&mut world, behind, "SuccessCount", Tag::Int(2));
    place(&mut world, p(1, 65, 0), s_of(POWER));
    assert_eq!(tag(&world, impulse, "conditionMet"), Some(Tag::Byte(1)));
    world.step(1);
    assert_eq!(queued(&mut world), [impulse]);
    // Behind failed: still scheduled, but the tick zeroes the count and runs nothing.
    place(&mut world, p(1, 65, 0), 0);
    set_tag(&mut world, behind, "SuccessCount", Tag::Int(0));
    place(&mut world, p(1, 65, 0), s_of(POWER));
    assert_eq!(tag(&world, impulse, "conditionMet"), Some(Tag::Byte(0)));
    world.step(1);
    assert!(queued(&mut world).is_empty());
    assert_eq!(fields_at(&world, impulse).success_count, 0);
    // Behind is not a command block at all: the condition cannot be met.
    place(&mut world, behind, 0);
    place(&mut world, p(1, 65, 0), 0);
    place(&mut world, p(1, 65, 0), s_of(POWER));
    assert_eq!(tag(&world, impulse, "conditionMet"), Some(Tag::Byte(0)));
}

fn s_of(name: &str) -> u16 {
    default_state(&format!("minecraft:{name}")).unwrap()
}

/// A repeating block that needs redstone (`auto` off) runs every tick while powered, once
/// more on the tick after the power falls, and then stops.
#[test]
fn repeating_needs_redstone_runs_while_powered() {
    let mut world = MemoryWorld::new();
    let clock = p(0, 64, 0);
    place(
        &mut world,
        clock,
        sw("repeating_command_block", "east", false),
    );
    set_tag(&mut world, clock, "Command", Tag::String("say tick".into()));
    set_tag(&mut world, clock, "auto", Tag::Byte(0));
    place(&mut world, p(0, 65, 0), s_of(POWER));
    assert!(scheduled(&world, clock));
    world.step(1);
    assert_eq!(queued(&mut world), [clock]);
    assert!(scheduled(&world, clock), "rescheduled while powered");
    world.step(1);
    assert_eq!(queued(&mut world), [clock]);
    place(&mut world, p(0, 65, 0), 0);
    world.step(1);
    assert_eq!(
        queued(&mut world),
        [clock],
        "the tick after the fall still runs"
    );
    assert!(!scheduled(&world, clock), "then it stops");
    world.step(2);
    assert!(queued(&mut world).is_empty());
}

/// A repeating block's tick judges by the mark of the previous tick (`wasConditionMet`):
/// the first tick only marks and reschedules, the second runs.
#[test]
fn repeating_tick_uses_the_previous_mark() {
    let mut world = MemoryWorld::new();
    let clock = p(0, 64, 0);
    place(
        &mut world,
        clock,
        sw("repeating_command_block", "east", false),
    );
    set_tag(&mut world, clock, "Command", Tag::String("say tick".into()));
    // Automatic (as the editor's Always Active switch leaves it), unpowered, never marked.
    set_tag(&mut world, clock, "auto", Tag::Byte(1));
    schedule(&mut world, clock, 1);
    world.step(1);
    assert!(queued(&mut world).is_empty(), "was not met yet");
    assert!(fields_at(&world, clock).condition_met, "now marked");
    assert!(scheduled(&world, clock), "automatic reschedules");
    world.step(1);
    assert_eq!(queued(&mut world), [clock]);
    assert!(scheduled(&world, clock));
}

/// An automatic repeating block ignores a neighbour's rise (the early return in
/// `setPoweredAndUpdate`), and a chain block never schedules from power.
#[test]
fn automatic_and_chain_ignore_power_edges() {
    let mut world = MemoryWorld::new();
    let clock = p(0, 64, 0);
    place(
        &mut world,
        clock,
        sw("repeating_command_block", "east", false),
    );
    // An automatic repeating block (the editor's Always Active switch).
    set_tag(&mut world, clock, "auto", Tag::Byte(1));
    place(&mut world, p(-1, 64, 0), s_of(POWER));
    assert!(fields_at(&world, clock).powered, "the power is recorded");
    assert!(!scheduled(&world, clock), "but nothing is scheduled");

    let chain = p(3, 64, 0);
    place(&mut world, chain, sw("chain_command_block", "east", false));
    place(&mut world, p(3, 65, 0), s_of(POWER));
    assert!(fields_at(&world, chain).powered);
    assert!(!scheduled(&world, chain));

    // A chain block's own scheduled tick runs nothing (its tick is the sequence mode).
    set_tag(&mut world, chain, "conditionMet", Tag::Byte(1));
    set_tag(&mut world, chain, "Command", Tag::String("say hi".into()));
    schedule(&mut world, chain, 1);
    world.step(1);
    assert!(
        queued(&mut world).is_empty(),
        "a chain tick executes nothing"
    );
}

/// `setPlacedBy`: without block-entity data the track switch takes the
/// `send_command_feedback` rule and the block takes its own `auto`; the neighbour power at
/// placement is then recorded like a rising edge. With data, the switches stand.
#[test]
fn set_placed_by_takes_the_rule_and_the_power() {
    let mut world = MemoryWorld::new();
    world.context().rules.send_command_feedback = false;
    let impulse = p(0, 64, 0);
    place(&mut world, impulse, sw("command_block", "east", false));
    place(&mut world, p(0, 65, 0), s_of(POWER));
    let placed_state = world.state(impulse);
    set_placed_by(&mut world, placed_state, impulse, false);
    let got = fields_at(&world, impulse);
    assert!(!got.track_output, "track follows the rule");
    assert!(got.powered, "placed powered");
    assert!(scheduled(&world, impulse), "and scheduled");

    // With block-entity data the track switch is left alone.
    let other = p(3, 64, 0);
    place(&mut world, other, sw("command_block", "east", false));
    let placed_state = world.state(other);
    set_placed_by(&mut world, placed_state, other, true);
    assert!(fields_at(&world, other).track_output);
    set_placed_by(&mut world, placed_state, other, false);
    assert!(!fields_at(&world, other).track_output);
    assert!(
        !fields_at(&world, other).auto,
        "an impulse is not automatic"
    );
}

/// The editor edit (`handleSetCommandBlock` after its permission check): the block state
/// becomes the packet's mode with the old facing and the packet's conditional, the same
/// block entity keeps its other fields, the command is set (success count cleared), the
/// track switch and automatic follow the packet, untracked output is dropped, and the
/// automatic and mode-switch schedules fire like vanilla's.
#[test]
fn editor_edit_changes_mode_and_fields_keeping_the_entity() {
    let mut world = MemoryWorld::new();
    let pos = p(0, 64, 0);
    place(&mut world, pos, sw("command_block", "east", false));
    set_tag(&mut world, pos, "Command", Tag::String("old".into()));
    set_tag(&mut world, pos, "SuccessCount", Tag::Int(5));
    world
        .block_entity_mut(pos)
        .unwrap()
        .nbt
        .insert("CustomName".to_owned(), text_tag("Box"));
    let edit = EditorEdit {
        command: "say new".to_owned(),
        mode: Mode::Auto,
        track_output: false,
        conditional: true,
        automatic: true,
    };
    assert!(apply_editor_edit(&mut world, pos, &edit));
    assert_eq!(
        world.state(pos),
        sw("repeating_command_block", "east", true),
        "the mode and conditional follow the packet, the facing stays"
    );
    let got = fields_at(&world, pos);
    assert_eq!(got.command, "say new");
    assert_eq!(got.success_count, 0, "setting a command clears the count");
    assert!(!got.track_output);
    assert!(got.custom_name.is_some(), "the same block entity survives");
    assert!(got.auto);
    assert!(
        scheduled(&world, pos),
        "the false-to-true automatic switch schedules while unpowered"
    );

    // A sequence edit never schedules from the automatic switch, and untracked output
    // set by hand is dropped by the track switch going off.
    set_tag(&mut world, pos, "LastOutput", text_tag("stale"));
    set_tag(&mut world, pos, "auto", Tag::Byte(0));
    let edit = EditorEdit {
        command: String::new(),
        mode: Mode::Sequence,
        track_output: false,
        conditional: false,
        automatic: true,
    };
    assert!(apply_editor_edit(&mut world, pos, &edit));
    assert_eq!(world.state(pos), sw("chain_command_block", "east", false));
    let got = fields_at(&world, pos);
    assert_eq!(got.command, "");
    assert_eq!(got.last_output, None, "untracked output is cleared");
    assert!(got.auto, "the packet's automatic is stored");

    // Another block (or a missing block entity) is not an editor target.
    let stone = p(2, 64, 0);
    place(&mut world, stone, s_of("stone"));
    assert!(!apply_editor_edit(&mut world, stone, &edit));
    assert_eq!(world.state(stone), s_of("stone"));
}

/// The two schedules of the editor edit: switching the mode to AUTO while powered or
/// automatic schedules through `onModeSwitch`, while the automatic switch alone never
/// schedules a sequence (chain) block.
#[test]
fn editor_edit_schedules_on_the_mode_switch_only() {
    let mut world = MemoryWorld::new();
    let chain = p(0, 64, 0);
    place(&mut world, chain, sw("chain_command_block", "east", false));
    set_tag(&mut world, chain, "powered", Tag::Byte(1));
    let edit = EditorEdit {
        command: "say tick".to_owned(),
        mode: Mode::Auto,
        track_output: true,
        conditional: false,
        automatic: false,
    };
    assert!(apply_editor_edit(&mut world, chain, &edit));
    assert!(scheduled(&world, chain), "onModeSwitch schedules AUTO");
    assert!(fields_at(&world, chain).condition_met);

    let impulse = p(3, 64, 0);
    place(&mut world, impulse, sw("command_block", "east", false));
    let edit = EditorEdit {
        command: "say tick".to_owned(),
        mode: Mode::Sequence,
        track_output: true,
        conditional: false,
        automatic: true,
    };
    assert!(apply_editor_edit(&mut world, impulse, &edit));
    assert!(
        !scheduled(&world, impulse),
        "a chain block is never scheduled by its automatic switch"
    );
}
