//! Player experience in the game loop (M10 design D15, D16; spike S6): the experience part of
//! the player living tick (step 6b″), the level-up sound, `set_experience`, the payout of a
//! furnace's result and the awards of the application's own rules.
//!
//! [`ServerState::touch_experience_orbs`] runs, per player after the touch of items:
//! `Player.tick`'s head (the clock and the take-XP delay,
//! [`plank_game::living::experience::Experience::tick`]), the touch of one orb
//! ([`ServerState::touch_one_orb`]), then what the tick sends: the level-up sound a gain
//! queued (`entity.player.levelup` at the player, players category, to everyone within 16
//! blocks, the player included) and `set_experience` when the total changed since the last
//! send (the first tick after a join sends one, S10).
//!
//! Known difference: Paper sends `set_health` after the touch (both in `doTick`); here the
//! living tick's `set_health` precedes the touch, so a tick that both heals and takes an orb
//! sends `set_health` before `take_item_entity`.

use plank_game::block_entity::furnace::{RECIPES_USED, pop_recipe_experience};
use plank_game::block_entity::{LiveState, with_live};
use plank_game::entity::events::EntityEvent;
use plank_game::world::BlockWorld;
use plank_game::world::events::SoundSource;
use plank_nbt::{Compound, Tag};
use plank_ports::ConnectionId;
use plank_protocol::packets::play::SetExperience;
use plank_protocol::types::VarInt;
use plank_types::{BlockPos, Vec3};

use super::super::ServerState;

impl ServerState {
    /// The experience part of `connection`'s living tick (step 6b″); see the module
    /// documentation.
    pub(in crate::game) fn touch_experience_orbs(&mut self, connection: ConnectionId) {
        let Some(player) = self.players.get_mut(&connection) else {
            return;
        };
        player.living_mut().experience.tick();
        self.touch_one_orb(connection);
        self.sync_experience(connection);
    }

    /// The level-up sound a gain queued, then `set_experience` when the total changed.
    pub(in crate::game) fn sync_experience(&mut self, connection: ConnectionId) {
        self.play_level_up(connection);
        let Some(player) = self.players.get_mut(&connection) else {
            return;
        };
        if let Some((progress, level, total)) = player.living_mut().experience.take_sync() {
            player.send(&SetExperience {
                progress,
                level: VarInt(level),
                total: VarInt(total),
            });
        }
    }

    /// `giveExperienceLevels`' sound, when one is queued: `entity.player.levelup` at the player
    /// for everyone within 16 blocks (`playSound(null, …)`).
    pub(in crate::game) fn play_level_up(&mut self, connection: ConnectionId) {
        let Some(player) = self.players.get_mut(&connection) else {
            return;
        };
        let Some(volume) = player.living_mut().experience.take_level_up() else {
            return;
        };
        let pos = player.pos();
        let Some(sound) = plank_game::blocks::sign::sound_id("minecraft:entity.player.levelup")
        else {
            return;
        };
        self.block_changes
            .context
            .events
            .entities
            .push(EntityEvent::Sound {
                sound,
                source: SoundSource::Players,
                pos,
                volume,
                pitch: 1.0,
                except: None,
            });
        self.drain_entity_events();
    }

    /// `ExperienceOrb.award` from an application rule (a death's experience, a furnace's
    /// result): the orbs are added to the level and paired at once.
    #[allow(
        dead_code,
        reason = "M10 seam: DR's death experience awards through it"
    )]
    pub(in crate::game) fn award_experience(&mut self, pos: Vec3, amount: i32) {
        if amount <= 0 {
            return;
        }
        let mut world = self.level_blocks();
        plank_game::entity::orb::award(&mut world, pos, amount);
        drop(world);
        self.drain_entity_events();
    }

    /// `awardUsedRecipesAndPopExperience`'s experience for the player on `connection`, who took
    /// a result from the furnace at `furnace` (`FurnaceAwards::take_payouts` said so): the
    /// live furnace's `RecipesUsed` is cleared and paid at the player's feet, the orbs paired at
    /// once (S6: 3 × 0.7 → two orbs of 1). The recipe book part is the menu's.
    pub(in crate::game) fn pay_furnace_experience(
        &mut self,
        connection: ConnectionId,
        furnace: BlockPos,
    ) {
        let Some(feet) = self.players.get(&connection).map(super::Player::pos) else {
            return;
        };
        let mut world = self.level_blocks();
        let used = with_live(&mut world, furnace, |_, live| match &mut live.state {
            LiveState::Furnace(_, keys) => keys.take_recipes_used(),
            _ => Vec::new(),
        })
        .unwrap_or_default();
        if !used.is_empty() {
            // `recipesUsed.clear()` without `setChanged` (the take made the chunk unsaved):
            // written through quietly, so a save or a later break does not pay them again.
            if let Some(entity) = world.block_entity_quiet_mut(furnace) {
                entity
                    .nbt
                    .insert(RECIPES_USED, Tag::Compound(Compound::new()));
            }
            pop_recipe_experience(&mut world, feet, &used, true);
        }
        drop(world);
        self.drain_entity_events();
    }
}

#[cfg(test)]
mod tests;
