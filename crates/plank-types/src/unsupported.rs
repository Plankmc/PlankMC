//! The techniques Paper shuts that an operator may open.

/// The keys of Paper's `unsupported-settings` that Plank follows, with Paper's names and
/// meaning. All are false by default.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "Paper's independent switches"
)]
pub struct UnsupportedSettings {
    /// `allow-piston-duplication`: a piston moves what it read before the move began.
    pub allow_piston_duplication: bool,
    /// `allow-unsafe-end-portal-teleportation`: a falling block that crosses an end portal
    /// still finishes its tick on the side it left.
    pub allow_unsafe_end_portal_teleportation: bool,
    /// `allow-headless-pistons`: a blast on a moving head leaves the base.
    pub allow_headless_pistons: bool,
    /// `allow-permanent-block-break-exploits`: bedrock, portal frames and the like are no
    /// longer protected.
    pub allow_permanent_block_break_exploits: bool,
}
