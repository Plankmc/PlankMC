//! The game loop's inbox: one channel that carries adapter messages and storage completions
//! (`Inbound::Io`), so storage results are handled between ticks in arrival order like any
//! other message. The storage side holds only a weak sender, so it never keeps the loop alive.
//!
//! Stub: the inbox arrives with the chunk lifecycle (M3).
