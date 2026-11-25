//! Redstone (M9 design D24–D29, RS): vanilla's default evaluator, no orientations.
//!
//! * [`signal`], [`analog`]: the signal model over the behaviour hooks, conductors, the
//!   output-signal step and analog outputs (comparator inputs);
//! * [`wire`]: redstone wire;
//! * components: [`torch`], [`lever`], [`button`], [`lamp`], [`bulb`], [`note`], [`bell`],
//!   [`openable`] (powered doors, trapdoors and gates), [`trapped`], [`ore`], [`hopper`];
//! * diodes: [`diode`], [`repeater`], [`comparator`], and the [`observer`];
//! * [`dispenser`] (dispensers and droppers) and the [`crafter`];
//! * [`daylight`]: the daylight detector (M9b);
//! * [`interact`]: the redstone blocks' `useItemOn` and `useWithoutItem`, asked by
//!   [`crate::interaction::use_on`] before containers.
//!
//! The hooks of [`BlockBehaviour`](crate::blocks::BlockBehaviour) reach these modules through
//! [`crate::blocks::reactor`]. W0 stubs; packages R2–R5 and R8 fill them.

pub mod analog;
pub mod bell;
pub mod bulb;
pub mod button;
pub mod comparator;
pub mod crafter;
pub mod daylight;
pub mod diode;
pub mod dispense_projectile;
pub mod dispenser;
pub mod hopper;
pub mod interact;
pub mod lamp;
pub mod lever;
pub mod note;
pub mod observer;
pub mod openable;
pub mod ore;
pub mod plate;
pub mod repeater;
pub mod signal;
pub mod torch;
pub mod trapped;
pub mod tripwire;
pub mod wire;

/// The level's redstone state ([`WorldContext::redstone`](crate::world::WorldContext)).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RedstoneState {
    /// Wires do not signal while one computes its own power (vanilla's global
    /// `shouldSignal` switch, kept per level).
    pub wires_muted: bool,
    /// The redstone torches' recent toggles (the burnout list; not saved).
    pub torch_toggles: Vec<torch::Toggle>,
}
