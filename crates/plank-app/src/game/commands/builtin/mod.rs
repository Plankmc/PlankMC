//! The built-in commands, one file each, registered in vanilla's order
//! (`Commands` constructor, `V/commands/Commands.java:193-305`) so the tree's child order
//! matches.

use super::CommandRegistry;

pub(crate) mod admin_common;
mod advancement;
mod attribute;
mod ban;
mod ban_ip;
mod banlist;
mod bossbar;
mod clear;
mod clone;
mod damage;
mod data;
mod defaultgamemode;
mod deop;
mod difficulty;
pub(crate) mod effect;
mod execute;
mod experience;
mod fill;
mod forceload;
mod gamemode;
mod gamerule;
pub(crate) mod give;
mod help;
mod item;
mod kick;
mod kill;
mod list;
mod locate;
pub(super) mod lockstep;
mod me;
mod msg;
mod op;
mod pardon;
mod pardon_ip;
mod place;
mod plank;
mod recipe;
mod save_all;
pub(crate) use save_all::save_everything;
mod save_off;
mod save_on;
mod say;
mod scoreboard;
mod seed;
mod setblock;
mod setworldspawn;
mod sound;
mod spawnpoint;
mod stop;
mod stopwatch;
mod summon;
mod team;
mod teleport;
mod tellraw;
mod tick;
mod time;
mod title;
mod transfer;
mod trigger;
mod version;
mod waypoint;
mod weather;
mod whitelist;
mod worldborder;

/// Registers every built-in command. Keep vanilla's registration order: it is the order of
/// the root's children in the `commands` packet and in `help`.
pub fn register_all(registry: &mut CommandRegistry) {
    // M10 (design D43): the entity and living commands' stubs register nothing until their
    // owners fill them; their calls already sit in vanilla's order.
    advancement::register(registry);
    attribute::register(registry);
    execute::register(registry);
    clear::register(registry);
    clone::register(registry);
    damage::register(registry);
    data::register(registry);
    defaultgamemode::register(registry);
    difficulty::register(registry);
    effect::register(registry);
    me::register(registry);
    experience::register(registry);
    fill::register(registry);
    forceload::register(registry);
    gamemode::register(registry);
    gamerule::register(registry);
    give::register(registry);
    help::register(registry);
    item::register(registry);
    kick::register(registry);
    kill::register(registry);
    list::register(registry);
    locate::register(registry);
    msg::register(registry);
    place::register(registry);
    recipe::register(registry);
    say::register(registry);
    seed::register(registry);
    version::register(registry);
    setblock::register(registry);
    spawnpoint::register(registry);
    setworldspawn::register(registry);
    sound::register(registry);
    stopwatch::register(registry);
    summon::register(registry);
    teleport::register(registry);
    tellraw::register(registry);
    tick::register(registry);
    time::register(registry);
    title::register(registry);
    waypoint::register(registry);
    weather::register(registry);
    bossbar::register(registry);
    scoreboard::register(registry);
    team::register(registry);
    trigger::register(registry);
    worldborder::register(registry);
    // Dedicated server only (`commandSelection.includeDedicated`).
    ban_ip::register(registry);
    banlist::register(registry);
    ban::register(registry);
    deop::register(registry);
    op::register(registry);
    pardon::register(registry);
    pardon_ip::register(registry);
    save_all::register(registry);
    save_off::register(registry);
    save_on::register(registry);
    stop::register(registry);
    transfer::register(registry);
    plank::register(registry);
    whitelist::register(registry);
}
