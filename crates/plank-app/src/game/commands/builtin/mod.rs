//! The built-in commands, one file each, registered in vanilla's order
//! (`Commands` constructor, `V/commands/Commands.java:193-305`) so the tree's child order
//! matches.

use super::CommandRegistry;

mod help;
mod list;
mod stop;

/// Registers every built-in command. Keep vanilla's registration order: it is the order of
/// the root's children in the `commands` packet and in `help`.
pub fn register_all(registry: &mut CommandRegistry) {
    help::register(registry);
    list::register(registry);
    stop::register(registry);
}
