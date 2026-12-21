//! Command blocks: the saved fields of `BaseCommandBlock` and `CommandBlockEntity`, and
//! the mode, facing and conditional facts of their states (vanilla `CommandBlock`).
//!
//! The block entity's fields live in its NBT compound, written quietly (vanilla changes
//! them without `setChanged`, except `setCommand`): [`Fields::decode`] is
//! `BaseCommandBlock.load` with `CommandBlockEntity.loadAdditional`'s defaults, and
//! [`Fields::encode`] is the matching `save`: `LastOutput` only while the output is
//! tracked, `LastExecution` only while it updates and has run, `CustomName` only when set.
//! A fresh block entity takes its `auto` from its block (the chain block is automatic;
//! see [`automatic_of`]).
//!
//! The tick and neighbour behaviour that reads these fields lives in this module too
//! (`neighbor_changed`, `tick`, `set_placed_by`); running a command needs the application's
//! dispatcher, so an execution is queued as
//! [`EntityEvent::CommandBlockRun`](crate::entity::events::EntityEvent::CommandBlockRun)
//! and the application performs the block's command and its chain.
//!
//! Whether command blocks run is the `command_blocks_work` game rule (the official
//! `isCommandBlockEnabled`); neither the official server nor Paper has an
//! `enable-command-block` server property. The source permission level is set by the
//! application (`[command-blocks] permissions-level`, gamemaster by default).

use plank_items::components::text::{decode_component, encode_component};
use plank_items::ops::NbtOps;
use plank_nbt::{Compound, Tag};
use plank_types::{BlockPos, TextComponent};

use super::families::state;
use crate::entity::events::EntityEvent;
use crate::redstone::signal::{has_neighbor_signal, update_neighbour_for_output_signal};
use crate::world::flags::UpdateFlags;
use crate::world::ticks::{TickKind, TickPriority, schedule_tick};
use crate::world::{BlockWorld, Direction, block_id, relative};

/// `BaseCommandBlock.NO_LAST_EXECUTION`: the mark of a block that never ran (or does not
/// record its runs).
pub const NO_LAST_EXECUTION: i64 = -1;

/// The default name of a command block with no custom name (`@`).
pub const DEFAULT_NAME: &str = "@";

/// `CommandBlockEntity.Mode`, by the block of the state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// The chain command block (`SEQUENCE`): run only from a predecessor's chain.
    Sequence,
    /// The repeating command block (`AUTO`).
    Auto,
    /// The impulse command block (`REDSTONE`): run on a rising power edge.
    Redstone,
}

/// Whether `state` is one of the three command blocks.
pub fn is_command_block(state: u16) -> bool {
    matches!(
        state::name(state),
        "minecraft:command_block"
            | "minecraft:repeating_command_block"
            | "minecraft:chain_command_block"
    )
}

/// The mode of `state` (`CommandBlockEntity.getMode`).
pub fn mode_of(state: u16) -> Mode {
    match state::name(state) {
        "minecraft:repeating_command_block" => Mode::Auto,
        "minecraft:chain_command_block" => Mode::Sequence,
        _ => Mode::Redstone,
    }
}

/// The `automatic` a block was registered with (`Blocks`): only the chain block is
/// automatic; the repeating and impulse blocks start needing redstone.
pub fn automatic_of(state: u16) -> bool {
    state::name(state) == "minecraft:chain_command_block"
}

/// The `facing` of `state` (the default state faces north).
pub fn facing_of(state: u16) -> Direction {
    state::get_dir(state, "facing").unwrap_or(Direction::North)
}

/// The `conditional` of `state`.
pub fn conditional_of(state: u16) -> bool {
    state::get_bool(state, "conditional")
}

/// The saved fields of a command block entity (`BaseCommandBlock` plus the block entity's
/// own `powered`, `conditionMet` and `auto`).
#[derive(Debug, Clone, PartialEq)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "independent switches of the saved keys"
)]
pub struct Fields {
    /// `Command`.
    pub command: String,
    /// `SuccessCount`.
    pub success_count: i32,
    /// `CustomName`, when set, as its saved component tag.
    pub custom_name: Option<Tag>,
    /// `TrackOutput` (default true).
    pub track_output: bool,
    /// `LastOutput`, when tracked and set, as its saved component tag.
    pub last_output: Option<Tag>,
    /// `UpdateLastExecution` (default true).
    pub update_last_execution: bool,
    /// `LastExecution` (`-1` when it never ran or does not update).
    pub last_execution: i64,
    /// `powered`.
    pub powered: bool,
    /// `conditionMet`.
    pub condition_met: bool,
    /// `auto`.
    pub auto: bool,
}

/// A saved component tag decoded the way `parseCustomNameSafe` reads it: the component, or
/// nothing when it does not parse.
fn text_tag(tag: Option<&Tag>) -> Option<Tag> {
    let tag = tag?;
    let component = decode_component(&NbtOps, tag, 0).ok()?;
    encode_component(&NbtOps, &component).ok()
}

impl Fields {
    /// `BaseCommandBlock.load` and `CommandBlockEntity.loadAdditional` over `nbt`, with
    /// their defaults for missing keys.
    pub fn decode(nbt: &Compound) -> Self {
        let track_output = nbt.boolean("TrackOutput").unwrap_or(true);
        let update_last_execution = nbt.boolean("UpdateLastExecution").unwrap_or(true);
        Self {
            command: nbt.string("Command").unwrap_or_default().to_owned(),
            success_count: nbt.int("SuccessCount").unwrap_or(0),
            custom_name: text_tag(nbt.get("CustomName")),
            track_output,
            last_output: if track_output {
                text_tag(nbt.get("LastOutput"))
            } else {
                None
            },
            update_last_execution,
            last_execution: if update_last_execution {
                nbt.long("LastExecution").unwrap_or(NO_LAST_EXECUTION)
            } else {
                NO_LAST_EXECUTION
            },
            powered: nbt.boolean("powered").unwrap_or(false),
            condition_met: nbt.boolean("conditionMet").unwrap_or(false),
            auto: nbt.boolean("auto").unwrap_or(false),
        }
    }

    /// A fresh block entity's fields, with `auto` from its block ([`automatic_of`]).
    pub fn fresh(auto: bool) -> Self {
        Self {
            command: String::new(),
            success_count: 0,
            custom_name: None,
            track_output: true,
            last_output: None,
            update_last_execution: true,
            last_execution: NO_LAST_EXECUTION,
            powered: false,
            condition_met: false,
            auto,
        }
    }

    /// `BaseCommandBlock.save` and `CommandBlockEntity.saveAdditional`, into `out` in
    /// place: keys that would not be saved are removed, so a stale `LastOutput` or
    /// `LastExecution` does not survive a change of the switches.
    pub fn encode(&self, out: &mut Compound) {
        out.insert("Command", Tag::String(self.command.clone()));
        out.insert("SuccessCount", Tag::Int(self.success_count));
        match &self.custom_name {
            Some(name) => {
                out.insert("CustomName", name.clone());
            }
            None => {
                out.remove("CustomName");
            }
        }
        out.insert("TrackOutput", Tag::Byte(i8::from(self.track_output)));
        if self.track_output {
            match &self.last_output {
                Some(output) => {
                    out.insert("LastOutput", output.clone());
                }
                None => {
                    out.remove("LastOutput");
                }
            }
        } else {
            out.remove("LastOutput");
        }
        out.insert(
            "UpdateLastExecution",
            Tag::Byte(i8::from(self.update_last_execution)),
        );
        if self.update_last_execution && self.last_execution != NO_LAST_EXECUTION {
            out.insert("LastExecution", Tag::Long(self.last_execution));
        } else {
            out.remove("LastExecution");
        }
        out.insert("powered", Tag::Byte(i8::from(self.powered)));
        out.insert("conditionMet", Tag::Byte(i8::from(self.condition_met)));
        out.insert("auto", Tag::Byte(i8::from(self.auto)));
    }

    /// The fields a fresh block entity of a block with automatic `auto` saves.
    pub fn fresh_fields(auto: bool) -> Compound {
        let mut out = Compound::new();
        Self::fresh(auto).encode(&mut out);
        out
    }

    /// `BaseCommandBlock.getName`: the custom name, or `@`.
    pub fn name(&self) -> TextComponent {
        self.custom_name
            .as_ref()
            .and_then(|tag| decode_component(&NbtOps, tag, 0).ok())
            .unwrap_or_else(|| TextComponent::text(DEFAULT_NAME))
    }

    /// The `lastOutput` component (`getLastOutput`): empty when none was recorded.
    pub fn last_output_component(&self) -> TextComponent {
        self.last_output
            .as_ref()
            .and_then(|tag| decode_component(&NbtOps, tag, 0).ok())
            .unwrap_or_else(|| TextComponent::text(""))
    }
}

/// The fields of the command block entity at `pos`, when it has one.
pub fn fields(world: &dyn BlockWorld, pos: BlockPos) -> Option<Fields> {
    world
        .block_entity(pos)
        .map(|entity| Fields::decode(&entity.nbt))
}

/// Writes `fields` back into the block entity at `pos`, quietly (the chunk does not become
/// unsaved, as vanilla changes these fields without `setChanged`).
pub fn write_fields(world: &mut dyn BlockWorld, pos: BlockPos, fields: &Fields) {
    if let Some(entity) = world.block_entity_quiet_mut(pos) {
        fields.encode(&mut entity.nbt);
    }
}

/// Changes one part of the fields at `pos` and writes them back quietly.
pub fn with_fields<R>(
    world: &mut dyn BlockWorld,
    pos: BlockPos,
    change: impl FnOnce(&mut Fields) -> R,
) -> Option<R> {
    let mut fields = fields(world.as_dyn(), pos)?;
    let result = change(&mut fields);
    write_fields(world, pos, &fields);
    Some(result)
}

/// `CommandBlockEntity.markConditionMet`: an unconditional block's condition is met; a
/// conditional one's is met only when the command block behind it (against its facing)
/// exists and its success count is above zero. The result is stored in `conditionMet`.
pub fn mark_condition_met(world: &mut dyn BlockWorld, pos: BlockPos) -> bool {
    let state = world.state(pos);
    let met = if conditional_of(state) {
        let behind = relative(pos, facing_of(state).opposite());
        is_command_block(world.state(behind))
            && fields(world.as_dyn(), behind).is_some_and(|behind| behind.success_count > 0)
    } else {
        true
    };
    with_fields(world, pos, |this| {
        this.condition_met = met;
    })
    .is_some_and(|()| met)
}

/// `CommandBlockEntity.scheduleTick`: mark the condition, then schedule for the next tick.
fn schedule_marked(world: &mut dyn BlockWorld, pos: BlockPos, state: u16) {
    mark_condition_met(world, pos);
    schedule_plain(world, pos, state);
}

/// `level.scheduleTick(pos, block, 1)` with the normal priority.
fn schedule_plain(world: &mut dyn BlockWorld, pos: BlockPos, state: u16) {
    schedule_tick(
        world,
        TickKind::Block,
        pos,
        block_id(state),
        1,
        TickPriority::Normal,
    );
}

/// `CommandBlockEntity.setAutomatic`: on a false-to-true switch while unpowered and not in
/// sequence mode, the block is marked and scheduled for the next tick.
pub fn set_automatic(world: &mut dyn BlockWorld, pos: BlockPos, auto: bool) {
    let state = world.state(pos);
    let Some(previous) = with_fields(world, pos, |fields| {
        let previous = fields.auto;
        fields.auto = auto;
        previous
    }) else {
        return;
    };
    let powered = fields(world.as_dyn(), pos).is_some_and(|fields| fields.powered);
    if !previous && auto && !powered && mode_of(state) != Mode::Sequence {
        schedule_marked(world, pos, state);
    }
}

/// `CommandBlockEntity.onModeSwitch`: a switch to the AUTO mode while powered or
/// automatic marks the condition and schedules the next tick.
pub fn on_mode_switch(world: &mut dyn BlockWorld, pos: BlockPos) {
    let state = world.state(pos);
    if mode_of(state) != Mode::Auto {
        return;
    }
    let Some(current) = fields(world.as_dyn(), pos) else {
        return;
    };
    if current.powered || current.auto {
        schedule_marked(world, pos, state);
    }
}

/// One editor save (`ServerboundSetCommandBlockPacket` after the permission check).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditorEdit {
    /// The typed command.
    pub command: String,
    /// The picked mode.
    pub mode: Mode,
    /// Whether the output is tracked.
    pub track_output: bool,
    /// Whether the block is conditional.
    pub conditional: bool,
    /// Whether the block is automatic.
    pub automatic: bool,
}

/// `handleSetCommandBlock`'s edit of the block at `pos`: the state becomes the edit's
/// mode block with the old facing and conditional, keeping the same block entity (and
/// its other fields); the command is set (which clears the success count and, through
/// `setChanged`, updates the neighbour output signal), the track switch follows (off
/// clears the output), then the automatic switch and a mode switch schedule like
/// vanilla's. Whether the block entity at `pos` is a command block's; the caller sends
/// the updated block (`onUpdated`) only while command blocks work.
pub fn apply_editor_edit(world: &mut dyn BlockWorld, pos: BlockPos, edit: &EditorEdit) -> bool {
    let state = world.state(pos);
    if !is_command_block(state) {
        return false;
    }
    let Some(saved) = world.block_entity(pos).cloned() else {
        return false;
    };
    let is_command_entity = plank_data::registry::static_registry("minecraft:block_entity_type")
        .and_then(|registry| registry.entry(saved.kind))
        == Some("minecraft:command_block");
    if !is_command_entity {
        return false;
    }
    let old_mode = mode_of(state);
    let facing = facing_of(state);
    let base_name = match edit.mode {
        Mode::Sequence => "minecraft:chain_command_block",
        Mode::Auto => "minecraft:repeating_command_block",
        Mode::Redstone => "minecraft:command_block",
    };
    let Some(base) = state::default_of(base_name) else {
        return false;
    };
    let new_state = state::with_bool(
        state::with_dir(base, "facing", facing),
        "conditional",
        edit.conditional,
    );
    if new_state != state {
        // `Level.setBlock(pos, state, 2)`, then the same block entity back with its new
        // state: a fresh entity the block change made is replaced by the saved one.
        world.set_block_default(pos, new_state, UpdateFlags::CLIENTS);
        let kept = world
            .block_entity(pos)
            .is_some_and(|entity| entity.kind == saved.kind && entity.nbt == saved.nbt);
        if !kept {
            world.put_block_entity(pos, saved);
        }
    }
    let Some(mut current) = fields(world.as_dyn(), pos) else {
        return false;
    };
    current.command.clone_from(&edit.command);
    current.success_count = 0;
    current.track_output = edit.track_output;
    if !edit.track_output {
        current.last_output = None;
    }
    // `CommandBlockEntity.setCommand` calls `setChanged`: the chunk becomes unsaved and
    // the neighbour output signal refreshes (the success count just cleared).
    if let Some(entity) = world.block_entity_mut(pos) {
        current.encode(&mut entity.nbt);
    }
    let now = world.state(pos);
    update_neighbour_for_output_signal(world, pos, block_id(now));
    set_automatic(world, pos, edit.automatic);
    if old_mode != edit.mode {
        on_mode_switch(world, pos);
    }
    true
}

/// `CommandBlock.neighborChanged`'s power update: `setPoweredAndUpdate` with the signal
/// any neighbour gives the block (`hasNeighborSignal`).
pub fn neighbor_changed(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
    let powered = has_neighbor_signal(world.as_dyn(), pos);
    set_powered_and_update(world, pos, state, powered);
}

/// `CommandBlock.setPoweredAndUpdate`: a rising edge on a block that is neither automatic
/// nor a chain block marks the condition and schedules the next tick.
pub fn set_powered_and_update(
    world: &mut dyn BlockWorld,
    pos: BlockPos,
    state: u16,
    is_powered: bool,
) {
    let Some(was_powered) = with_fields(world, pos, |fields| {
        let was = fields.powered;
        fields.powered = is_powered;
        was
    }) else {
        return;
    };
    if is_powered == was_powered {
        return;
    }
    if is_powered {
        let automatic = fields(world.as_dyn(), pos).is_some_and(|fields| fields.auto);
        if automatic || mode_of(state) == Mode::Sequence {
            return;
        }
        schedule_marked(world, pos, state);
    }
}

/// `CommandBlock.tick`: the repeating (`AUTO`) block marks first and runs on the previous
/// mark, rescheduling while powered or automatic; the impulse (`REDSTONE`) block runs on
/// its mark; a failed condition on a conditional block zeroes its success count. Running
/// (and the chain after it) is the application's
/// ([`EntityEvent::CommandBlockRun`]); the neighbour output signal is updated here unless
/// the block executed, in which case the application updates it after the chain.
pub fn tick(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
    let Some(before) = fields(world.as_dyn(), pos) else {
        return;
    };
    let was_met = before.condition_met;
    let mut executed = false;
    match mode_of(state) {
        Mode::Auto => {
            mark_condition_met(world, pos);
            if was_met {
                executed = true;
            } else if conditional_of(state) {
                with_fields(world, pos, |fields| {
                    fields.success_count = 0;
                });
            }
            if before.powered || before.auto {
                schedule_plain(world, pos, state);
            }
        }
        Mode::Redstone => {
            if was_met {
                executed = true;
            } else if conditional_of(state) {
                with_fields(world, pos, |fields| {
                    fields.success_count = 0;
                });
            }
        }
        Mode::Sequence => {}
    }
    if executed {
        world
            .context()
            .events
            .entities
            .push(EntityEvent::CommandBlockRun { pos });
    } else {
        update_neighbour_for_output_signal(world, pos, block_id(state));
    }
}

/// `CommandBlock.setPlacedBy`: placed without block-entity data, the track switch takes
/// the `send_command_feedback` rule and `auto` the block's own; then the neighbour signal
/// at placement updates the power like a neighbour change.
pub fn set_placed_by(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    has_block_entity_data: bool,
) {
    if fields(world.as_dyn(), pos).is_none() {
        return;
    }
    if !has_block_entity_data {
        let track = world.context_ref().rules.send_command_feedback;
        with_fields(world, pos, |fields| {
            fields.track_output = track;
        });
        set_automatic(world, pos, automatic_of(state));
    }
    let powered = has_neighbor_signal(world.as_dyn(), pos);
    set_powered_and_update(world, pos, state, powered);
}

#[cfg(test)]
mod tests;
