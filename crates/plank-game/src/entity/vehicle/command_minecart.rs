//! Command block minecart (M11d MH): the `BaseCommandBlock` keys of a command cart, the
//! four-tick activator gate and the command request it queues.
//!
//! The cart's saved `Command`, `SuccessCount`, `TrackOutput`, `LastOutput`,
//! `UpdateLastExecution` and `LastExecution` live in its compound (they share the entity's
//! own `CustomName` key, like vanilla's `BaseCommandBlock`). A powered activator rail asks
//! the cart to run its command: at most once every [`ACTIVATION_DELAY`] ticks, and not twice
//! in the same level time. The domain has no command dispatcher, so it queues
//! [`EntityEvent::CommandBlock`] for the application's drain, which parses and runs it.
//!
//! The application's drain runs the command with a command-block sender: the output is
//! captured back into `LastOutput` while tracked, and each success is counted.

use plank_nbt::{Compound, Tag};

use crate::entity::EntityKind;
use crate::entity::events::EntityEvent;
use crate::world::BlockWorld;

/// `MinecartCommandBlock.ACTIVATION_DELAY`: ticks between two activator runs.
pub const ACTIVATION_DELAY: i32 = 4;
/// `BaseCommandBlock.NO_LAST_EXECUTION`.
pub const NO_LAST_EXECUTION: i64 = -1;

/// The cart's stored compound.
fn raw(world: &dyn BlockWorld, id: i32) -> Option<&Compound> {
    match &world.context_ref().entities.get(id)?.kind {
        EntityKind::Vehicle(vehicle) => Some(&vehicle.raw),
        _ => None,
    }
}

fn raw_mut(world: &mut dyn BlockWorld, id: i32) -> Option<&mut Compound> {
    match &mut world.context().entities.get_mut(id)?.kind {
        EntityKind::Vehicle(vehicle) => Some(&mut vehicle.raw),
        _ => None,
    }
}

fn data(world: &dyn BlockWorld, id: i32) -> Option<&crate::entity::vehicle::MinecartData> {
    match &world.context_ref().entities.get(id)?.kind {
        EntityKind::Vehicle(vehicle) => vehicle.minecart(),
        _ => None,
    }
}

fn data_mut(
    world: &mut dyn BlockWorld,
    id: i32,
) -> Option<&mut crate::entity::vehicle::MinecartData> {
    match &mut world.context().entities.get_mut(id)?.kind {
        EntityKind::Vehicle(vehicle) => match &mut vehicle.data {
            crate::entity::vehicle::VehicleData::Minecart(data) => Some(data),
            crate::entity::vehicle::VehicleData::Boat(_) => None,
        },
        _ => None,
    }
}

/// `BaseCommandBlock.save` over a cart compound, in place: the command, the counts and
/// the switches are always written (with the load defaults when absent), the last
/// output only while tracked, the last execution only while it updates and has run.
/// The entity's own `CustomName` key is not this function's.
pub fn write_saved_keys(out: &mut Compound) {
    let command = out.string("Command").unwrap_or_default().to_owned();
    let success_count = out.int("SuccessCount").unwrap_or(0);
    let track = out.boolean("TrackOutput").unwrap_or(true);
    let last_output = out.get("LastOutput").cloned();
    let update = out.boolean("UpdateLastExecution").unwrap_or(true);
    let last_execution = out.long("LastExecution").unwrap_or(NO_LAST_EXECUTION);
    out.insert("Command", Tag::String(command));
    out.insert("SuccessCount", Tag::Int(success_count));
    out.insert("TrackOutput", Tag::Byte(i8::from(track)));
    if track && let Some(last_output) = last_output {
        out.insert("LastOutput", last_output);
    } else {
        out.remove("LastOutput");
    }
    out.insert("UpdateLastExecution", Tag::Byte(i8::from(update)));
    if update && last_execution != NO_LAST_EXECUTION {
        out.insert("LastExecution", Tag::Long(last_execution));
    } else {
        out.remove("LastExecution");
    }
}

/// A fresh command cart's compound: [`write_saved_keys`] over an empty one.
pub fn fresh_raw() -> Compound {
    let mut out = Compound::new();
    write_saved_keys(&mut out);
    out
}

/// `BaseCommandBlock.getCommand`.
pub fn command(world: &dyn BlockWorld, id: i32) -> String {
    raw(world, id)
        .and_then(|raw| raw.string("Command"))
        .unwrap_or_default()
        .to_owned()
}

/// `BaseCommandBlock.setCommand`: the command and a cleared success count.
pub fn set_command(world: &mut dyn BlockWorld, id: i32, command: &str) {
    if let Some(raw) = raw_mut(world, id) {
        raw.insert("Command", Tag::String(command.to_owned()));
        raw.insert("SuccessCount", Tag::Int(0));
    }
    if let Some(entity) = world.context().entities.get_mut(id) {
        entity.base.needs_sync = true;
    }
}

/// `BaseCommandBlock.getSuccessCount`.
pub fn success_count(world: &dyn BlockWorld, id: i32) -> i32 {
    raw(world, id)
        .and_then(|raw| raw.int("SuccessCount"))
        .unwrap_or(0)
}

/// `BaseCommandBlock.setSuccessCount`.
pub fn set_success_count(world: &mut dyn BlockWorld, id: i32, count: i32) {
    if let Some(raw) = raw_mut(world, id) {
        raw.insert("SuccessCount", Tag::Int(count));
    }
}

/// `BaseCommandBlock.isTrackOutput` (default true).
pub fn track_output(world: &dyn BlockWorld, id: i32) -> bool {
    raw(world, id)
        .and_then(|raw| raw.boolean("TrackOutput"))
        .unwrap_or(true)
}

/// `BaseCommandBlock.setTrackOutput`.
pub fn set_track_output(world: &mut dyn BlockWorld, id: i32, track: bool) {
    if let Some(raw) = raw_mut(world, id) {
        raw.insert("TrackOutput", Tag::Byte(i8::from(track)));
    }
}

/// `BaseCommandBlock.getLastOutput`: only while the output is tracked.
pub fn last_output(world: &dyn BlockWorld, id: i32) -> Option<Tag> {
    if !track_output(world, id) {
        return None;
    }
    raw(world, id)?.get("LastOutput").cloned()
}

/// `BaseCommandBlock.setLastOutput`.
pub fn set_last_output(world: &mut dyn BlockWorld, id: i32, output: Option<Tag>) {
    if let Some(raw) = raw_mut(world, id) {
        match output {
            Some(tag) => {
                raw.insert("LastOutput", tag);
            }
            None => {
                raw.remove("LastOutput");
            }
        }
    }
    if let Some(entity) = world.context().entities.get_mut(id) {
        entity.base.needs_sync = true;
    }
}

/// `BaseCommandBlock`'s saved `LastExecution` (`-1` when never run, and when updates are
/// off: the load discards the saved time then).
pub fn last_execution(world: &dyn BlockWorld, id: i32) -> i64 {
    if !update_last_execution(world, id) {
        return NO_LAST_EXECUTION;
    }
    raw(world, id)
        .and_then(|raw| raw.long("LastExecution"))
        .unwrap_or(NO_LAST_EXECUTION)
}

/// Stores `LastExecution`.
pub fn set_last_execution(world: &mut dyn BlockWorld, id: i32, time: i64) {
    if let Some(raw) = raw_mut(world, id) {
        raw.insert("LastExecution", Tag::Long(time));
    }
}

/// `UpdateLastExecution` (default true).
pub fn update_last_execution(world: &dyn BlockWorld, id: i32) -> bool {
    raw(world, id)
        .and_then(|raw| raw.boolean("UpdateLastExecution"))
        .unwrap_or(true)
}

/// Whether `id` is a command block minecart.
fn is_command_cart(world: &dyn BlockWorld, id: i32) -> bool {
    matches!(
        world.context_ref().entities.get(id).map(|entity| &entity.kind),
        Some(EntityKind::Vehicle(vehicle))
            if vehicle.kind
                == crate::entity::vehicle::VehicleKind::Minecart(
                    crate::entity::vehicle::MinecartKind::CommandBlock
                )
    )
}

/// `handleSetCommandMinecart`'s edit of the cart `id` (after the permission check): the
/// command is set (which clears the success count), the track switch follows (off clears
/// the output), and while command blocks work the cart is updated (`onUpdated`: the
/// synched command name and last output go to the viewers). Whether `id` is a command
/// block minecart's; the caller answers and refuses.
pub fn apply_editor_edit(
    world: &mut dyn BlockWorld,
    id: i32,
    command: &str,
    track_output: bool,
    enabled: bool,
) -> bool {
    if !is_command_cart(world.as_dyn(), id) {
        return false;
    }
    if let Some(raw) = raw_mut(world, id) {
        raw.insert("Command", Tag::String(command.to_owned()));
        raw.insert("SuccessCount", Tag::Int(0));
        raw.insert("TrackOutput", Tag::Byte(i8::from(track_output)));
        if !track_output {
            raw.remove("LastOutput");
        }
    }
    if enabled && let Some(entity) = world.context().entities.get_mut(id) {
        entity.base.needs_sync = true;
    }
    true
}

/// `MinecartCommandBlock.activateMinecart`: a powered activator runs the command, at most
/// once every four ticks, through the command request the application drains.
pub fn activate(world: &mut dyn BlockWorld, id: i32, powered: bool) {
    if !powered {
        return;
    }
    let tick_count = world
        .context_ref()
        .entities
        .get(id)
        .map_or(0, |entity| entity.base.tick_count);
    let last = data(world, id).map_or(0, |data| data.last_activated);
    if tick_count - last < ACTIVATION_DELAY {
        return;
    }
    if let Some(data) = data_mut(world, id) {
        data.last_activated = tick_count;
    }
    perform_command(world, id);
}

/// `BaseCommandBlock.performCommand`: the last-execution gate, the special "Searge" output,
/// the command request and the last-execution update.
fn perform_command(world: &mut dyn BlockWorld, id: i32) {
    let time = world.game_time();
    if last_execution(world, id) == time {
        return;
    }
    let command = command(world, id);
    if command.eq_ignore_ascii_case("Searge") {
        // Vanilla returns here, before the last-execution update.
        set_last_output(world, id, Some(Tag::String("#itzlipofutzli".to_owned())));
        set_success_count(world, id, 1);
        return;
    }
    set_success_count(world, id, 0);
    if !command.is_empty() {
        // The source snapshot at activation: the rest of the cart's tick (its yaw update)
        // runs before the application drains this, and vanilla reads the rotation here.
        let (pos, rot) = world
            .context_ref()
            .entities
            .get(id)
            .map_or((plank_types::Vec3::ZERO, (0.0, 0.0)), |entity| {
                (entity.base.pos, (entity.base.pitch, entity.base.yaw))
            });
        world
            .context()
            .events
            .entities
            .push(EntityEvent::CommandBlock {
                id,
                command,
                pos,
                rot,
            });
    }
    update_execution(world, id, time);
}

/// The last-execution update: the level time, or `-1` when not updating.
fn update_execution(world: &mut dyn BlockWorld, id: i32, time: i64) {
    let stored = if update_last_execution(world, id) {
        time
    } else {
        NO_LAST_EXECUTION
    };
    set_last_execution(world, id, stored);
}

#[cfg(test)]
mod tests;
