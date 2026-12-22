//! The ender dragon's boss bar (`EnderDragonFight`'s `dragonEvent`): pink, the progress
//! overlay, boss music and world fog on, the sky not darkened. The fight manager (DF) owns the
//! bar's lifetime and its viewers (every player of the end within 192 blocks of the island's
//! centre, refreshed every 20 ticks); the dragon's own health and name feed it.
//!
//! Confirmed against `EnderDragonFight` (the design's "purple" was wrong: the bar is pink,
//! `BossBarColor.PINK` ordinal 0).

use crate::entity::EntityBase;
use crate::entity::boss_bar::{BossBarColor, BossBarOverlay, ServerBossEvent};
use plank_types::TextComponent;

/// The dragon's boss bar name (`entity.minecraft.ender_dragon`).
pub fn name() -> TextComponent {
    TextComponent::translatable("entity.minecraft.ender_dragon", Vec::new())
}

/// The dragon's boss bar for id `id`: pink, progress overlay, boss music and world fog, no
/// darkened sky (`new ServerBossEvent(name, PINK, PROGRESS)` then the three setters).
pub fn boss_bar(id: u128) -> ServerBossEvent {
    let mut event = ServerBossEvent::new(id, name(), BossBarColor::Pink, BossBarOverlay::Progress);
    event.set_play_boss_music(true);
    event.set_create_world_fog(true);
    event
}

/// `Entity.getDisplayName` for a dragon with a custom name: the decoded component, `None`
/// when it has no custom name (or it does not decode, where vanilla would show its name).
pub fn custom_name(base: &EntityBase) -> Option<TextComponent> {
    use plank_items::components::text::decode_component;
    use plank_items::ops::NbtOps;
    base.custom_name
        .as_ref()
        .and_then(|tag| decode_component(&NbtOps, tag, 0).ok())
}

/// The bar's progress: `health / maxHealth`.
pub fn progress(health: f32, max_health: f32) -> f32 {
    if max_health <= 0.0 {
        0.0
    } else {
        health / max_health
    }
}

/// The color the dragon's bar uses, for the tests of BB's seam.
pub const COLOR: BossBarColor = BossBarColor::Pink;
/// The overlay the dragon's bar uses.
pub const OVERLAY: BossBarOverlay = BossBarOverlay::Progress;
