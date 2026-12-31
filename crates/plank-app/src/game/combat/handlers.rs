//! Attack, interact and spectator packets (M10 design D35, D36, D38): validation in vanilla's
//! order with Paper's additions (immobile players, client loaded, spectators, Paper's self
//! kick, the target and the border, the ranges, the held item, the invalid-entity kick,
//! `minimum_attack_charge`), the interact's sneak flag, Paper's post-action equipment
//! detection and the spectator camera.
//!
//! # `attack` (CB §1.3, S20)
//!
//! In order: a dead player is ignored (Paper's immobile check); the client must have loaded
//! and the player must not be a spectator; attacking oneself kicks with Paper's literal
//! `Cannot interact with self!`; the target must exist with its block inside the world
//! border; the eye-to-box distance must lie between `min − margin − 3` and `max + margin + 3`
//! (the held item's `attack_range`, else 0 and `entity_interaction_range` with no margin:
//! 6 in survival, 8 in creative); a held `piercing_weapon` does nothing; an item entity, an
//! experience orb or an arrow kicks with `multiplayer.disconnect.invalid_entity_attacked`; the
//! held item must be enabled and not refused by `minimum_attack_charge` (five ticks ahead).
//! Every failure is silent. Then:
//!
//! * a player target goes through the melee resolver (`plank_game::combat::attack`, MR) with
//!   the strength `getAttackStrengthScale(0.5)` read before `onAttack` resets the attack
//!   ticker, and its effects are applied (`apply.rs`);
//! * an armor stand wobbles for a survival or adventure attacker (D38 amendment, S20): entity
//!   event 32 to its viewers, then the attack sound chosen by strength (`attack.strong` above
//!   0.9, else `attack.weak`) through the resolver's sound fan-out; breaking it stays M11;
//! * any other static entity and primed TNT accept the attack and nothing happens (D38); a
//!   falling block is not attackable.
//!
//! * M11a: a mob goes through the melee resolver like a player (`apply.rs` hurts it through
//!   its stored living state).
//!
//! Paper's `update-equipment-on-player-actions` then runs the equipment detection at packet
//! time ([`ServerState::detect_equipment_updates`]), which also resets the strength when the
//! main hand now holds a different item (D36).
//!
//! # `interact` (CB §1.8, S20)
//!
//! A dead player is ignored; the client must have loaded (spectators may interact); a
//! non-spectator interacting with itself is kicked like an attack; the packet's sneak flag
//! sets the shift key even when the target is missing (flag 0x02 at the next tracker pass,
//! the crouching pose a tick later); the target must exist, inside the border, with the
//! squared eye-to-box distance strictly below `(entity_interaction_range + 3)²`, and the
//! hand's item must be enabled. `interactOn` passes for every M10 target (an armor stand's
//! slot chosen by the location relative to its feet is M11), so nothing swings; the
//! equipment detection runs as after an attack.
//!
//! M11a (design §4, §5 TK): on a mob, Paper's `PlayerInteractEntityEvent` comes first
//! (`player.interact_entity`; a cancel resends the mob's data and equipment to the player and
//! nothing happens); then a named name tag names the mob and a spawn egg of its own type
//! spawns a baby (`spawnOffspringFromSpawnEgg`); then the leash rules; otherwise the
//! species' use runs
//! (`plank_game::entity::mob::kinds::interact`: milking, brushing, else the breeding core). A
//! success the server swings for swings the hand for the player and its viewers; its events
//! go out at once.
//!
//! # `spectator_action` (CB §1.9)
//!
//! A spectator asks to watch a pickable entity within reach (squared distance below
//! `(entity_interaction_range + 3)²`, inside the border): it is teleported there and sent
//! `set_camera` with the id; a request without a target, or for the entity already watched,
//! does nothing. The camera then follows the target (`player/camera.rs`).

use plank_data::entities::entity_type_id;
use plank_data::shapes::Aabb;
use plank_game::attribute::definitions::names;
use plank_game::blocks::families::state as block_state;
use plank_game::combat::attack::{self, AttackerSnapshot, TargetSnapshot, sounds};
use plank_game::combat::strength::{self, ATTACK_TICKS_AHEAD, AttackStrength, StrengthEvent};
use plank_game::entity::mob::held::{HeldUse, Refused};
use plank_game::entity::mob::{MobCtx, kinds, tame};
use plank_game::entity::static_entity::{self, StaticKind, cushion};
use plank_game::entity::store::Visibility;
use plank_game::entity::vehicle::Use;
use plank_game::entity::{EntityKind, EntityRef};
use plank_game::hooks::{InteractEntity, PlayerRef};
use plank_game::interaction::place_context::Hand;
use plank_game::interaction::rules::{distance_to_box_squared, within_world_border};
use plank_game::interaction::shoot::SPIN_ATTACK_DAMAGE;
use plank_game::interaction::use_on::{InteractionResult, SwingSource, may_interact};
use plank_game::living::effects::effect_id;
use plank_game::world::BlockWorld;
use plank_game::world::game_event::GameEvent;
use plank_items::ItemStack;
use plank_items::components::{ComponentType, ComponentValue};
use plank_items::creative::is_item_enabled;
use plank_ports::ConnectionId;
use plank_protocol::packets::play::entity::{hand as entity_hand, swing_type};
use plank_protocol::packets::play::{self, SwingAnimation};
use plank_protocol::types::VarInt;
use plank_types::log_text;
use plank_types::{BlockPos, GameMode, TextComponent, Vec3};

use super::super::ServerState;
use super::super::entities::spawn_egg_type;
use super::super::inventory::equipment;
use super::super::player::Player;

#[cfg(test)]
mod tests;

/// The arm swing's duration in ticks (`swing_animation`).
const SWING_DURATION: i32 = 6;

/// Paper's kick of a player attacking or interacting with itself (a literal text).
const SELF_INTERACTION_KICK: &str = "Cannot interact with self!";
/// The kick of an attack on an item entity, an experience orb or an arrow.
const INVALID_ENTITY_ATTACKED: &str = "multiplayer.disconnect.invalid_entity_attacked";
/// Paper's `misc.client-interaction-leniency-distance` (vanilla's buffer, 3.0).
const INTERACTION_BUFFER: f64 = 3.0;
/// The attack strength above which an attack is "strong" (`Player.attack`).
const STRONG_ATTACK: f32 = 0.9;
/// The player's box half width (`EntityDimensions` keeps floats: 0.6f / 2 widened).
const PLAYER_HALF_WIDTH: f64 = 0.300_000_011_920_928_96;
/// The standing box height (1.8f widened).
const STANDING_HEIGHT: f64 = 1.799_999_952_316_284_2;
/// The crouching box height (1.5f).
const CROUCHING_HEIGHT: f64 = 1.5;
/// The standing eye height (1.62f widened).
const STANDING_EYE_HEIGHT: f64 = 1.620_000_004_768_371_6;
/// The crouching eye height (1.27f widened).
const CROUCHING_EYE_HEIGHT: f64 = 1.269_999_980_926_513_7;

/// The entity types whose attack kicks besides items and orbs (`AbstractArrow.isAttackable` is
/// false for every arrow).
const ARROWS: [&str; 3] = [
    "minecraft:arrow",
    "minecraft:spectral_arrow",
    "minecraft:trident",
];

/// What the handlers need to know about a target.
#[derive(Debug, Clone, PartialEq)]
struct Target {
    /// The target as the rules name it.
    entity: EntityRef,
    kind: TargetKind,
    bounding_box: Aabb,
    /// `blockPosition()` (the border check).
    block_pos: BlockPos,
}

/// The stack the interacted-with trigger reads: none for a success without its item
/// (`wasItemInteraction`).
fn used_item(result: InteractionResult, stack: ItemStack) -> ItemStack {
    if matches!(result, InteractionResult::SuccessWithoutItem(_)) {
        ItemStack::EMPTY
    } else {
        stack
    }
}

/// Whether the client fills a container itself on this click (`clientPredictsInteraction`).
fn predicts_filled_result(type_name: &str, item: &str) -> bool {
    match item {
        "minecraft:bucket" => matches!(type_name, "minecraft:cow" | "minecraft:mooshroom"),
        "minecraft:bowl" => type_name == "minecraft:mooshroom",
        "minecraft:water_bucket" => matches!(
            type_name,
            "minecraft:axolotl"
                | "minecraft:cod"
                | "minecraft:pufferfish"
                | "minecraft:salmon"
                | "minecraft:tadpole"
                | "minecraft:tropical_fish"
                | "minecraft:sulfur_cube"
        ),
        _ => false,
    }
}

/// The types that extend `AbstractHorse`.
fn is_horse_family(type_name: &str) -> bool {
    matches!(
        type_name,
        "minecraft:horse"
            | "minecraft:donkey"
            | "minecraft:mule"
            | "minecraft:llama"
            | "minecraft:trader_llama"
            | "minecraft:skeleton_horse"
            | "minecraft:zombie_horse"
            | "minecraft:camel"
            | "minecraft:camel_husk"
    )
}

/// The kinds of target the handlers tell apart.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TargetKind {
    /// A player (spectators included: the hurt refuses them).
    Player,
    /// An item entity, an experience orb or an arrow: attacking it kicks.
    Invalid,
    /// An armor stand (`Invulnerable` when the tag is set).
    ArmorStand { invulnerable: bool },
    /// v1.0: an item frame, glow item frame or painting: the attack hurts it with no damage
    /// (`skipAttackInteraction`).
    Hanging,
    /// A cushion: an attack hurts it as a frame is hurt, a use sits on it.
    Cushion,
    /// A falling block (`isAttackable` is false: an attack does nothing, not even `onAttack`).
    FallingBlock,
    /// Any other static entity or primed TNT: attackable, nothing happens (D38).
    Inert,
    /// A display or a marker: nothing picks it, and an attack sent for it is harmless.
    Unpickable,
    /// An interaction: a click is recorded, and only its response makes an attack go on.
    Interaction,
    /// M11a: a mob, a living target like a player.
    Mob,
    /// M11d SK-V: a boat or minecart (attackable: the vehicle damage rules).
    Vehicle,
    /// M11c2 DF: an end crystal, which explodes when hit.
    EndCrystal,
    /// A fireball, small fireball or wind charge (`#redirectable_projectile`, M10b B48): the
    /// attack deflects it ([`ServerState::redirect_projectile`]).
    Redirectable,
    /// M11c1 GS: a shulker bullet, which any hurt destroys.
    ShulkerBullet,
}

impl TargetKind {
    /// `isPickable` for the spectator camera: items, orbs, displays and markers are not.
    const fn pickable(self) -> bool {
        !matches!(self, Self::Invalid | Self::Unpickable)
    }
}

/// Whether `packet` goes to [`ServerState::handle_combat_packet`].
pub(in crate::game) fn is_combat_packet(packet: &play::Serverbound) -> bool {
    use play::Serverbound as S;
    match packet {
        S::Attack(_) | S::Interact(_) | S::SpectatorAction(_) | S::ClientCommand(_) => true,
        S::PlayerAction(action) => matches!(
            action.action,
            play::PlayerActionKind::ReleaseUseItem | play::PlayerActionKind::Stab
        ),
        _ => false,
    }
}

impl ServerState {
    /// Routes the serverbound `attack`, `interact`, `spectator_action` and `client_command`
    /// packets and the `player_action` release and stab to their handlers (M10 W0 dispatch).
    pub(in crate::game) fn handle_combat_packet(
        &mut self,
        connection: ConnectionId,
        packet: &play::Serverbound,
    ) {
        use play::Serverbound as S;
        match packet {
            S::Attack(packet) => self.handle_attack(connection, packet.entity_id.0),
            S::Interact(packet) => self.handle_interact(
                connection,
                packet.entity_id.0,
                i32::from(packet.hand == play::InteractionHand::OffHand),
                packet.location.0,
                packet.using_secondary_action,
            ),
            S::SpectatorAction(packet) => self.handle_spectator_action(connection, packet.target.0),
            S::ClientCommand(packet)
                if packet.action == play::ClientCommandAction::PerformRespawn =>
            {
                self.respawn_player(connection);
            }
            S::ClientCommand(packet)
                if packet.action == play::ClientCommandAction::RequestStats =>
            {
                // `ServerStatsCounter.sendStats`.
                if let Some(player) = self.players.get_mut(&connection) {
                    super::super::stats::send_dirty(player);
                }
            }
            S::ClientCommand(packet)
                if packet.action == play::ClientCommandAction::RequestGameruleValues =>
            {
                self.send_game_rule_values(connection);
            }
            S::PlayerAction(action) if action.action == play::PlayerActionKind::ReleaseUseItem => {
                self.release_using_item(connection);
                // Paper's `RELEASE_USE_ITEM` case detects the equipment changes at once (a
                // crossbow's `charged_projectiles` follow its own loading sound).
                self.detect_equipment_updates(connection);
            }
            S::PlayerAction(action) if action.action == play::PlayerActionKind::Stab => {
                self.handle_stab(connection);
            }
            _ => {}
        }
    }

    /// Serverbound `attack` (id 1): `connection` attacks the entity `target` (see the module
    /// documentation).
    pub(in crate::game) fn handle_attack(&mut self, connection: ConnectionId, target: i32) {
        let Some(player) = self.players.get(&connection) else {
            return;
        };
        if player.is_dead() || !player.client_loaded() || player.is_spectator() {
            return;
        }
        if target == player.entity_id() {
            self.kick(connection, TextComponent::text(SELF_INTERACTION_KICK));
            return;
        }
        self.attack_target(connection, target);
        self.detect_equipment_updates(connection);
    }

    /// `Player.doAutoAttackOnTouch`: `attack` on what the Riptide spin ran into, without the
    /// attack packet's reach and charge checks.
    pub(in crate::game) fn spin_attack_touch(
        &mut self,
        connection: ConnectionId,
        victim: EntityRef,
    ) {
        let Some(target) = self.combat_target(victim.id()) else {
            return;
        };
        let Some(player) = self.players.get(&connection) else {
            return;
        };
        let attack_speed = player.living().attributes.value(names::ATTACK_SPEED);
        let ticker = self.tracking.attack_strength(connection);
        self.perform_attack(connection, &target, ticker, attack_speed);
    }

    /// The checks of `attack` after the self kick, then the attack itself.
    fn attack_target(&mut self, connection: ConnectionId, target: i32) {
        let Some(target) = self
            .combat_target(target)
            .or_else(|| self.part_target(target))
            .filter(|t| within_world_border(&self.world.border(), t.block_pos))
        else {
            return;
        };
        let Some(player) = self.players.get(&connection) else {
            return;
        };
        let weapon = player.main_hand_stack();
        let creative = player.game_mode() == GameMode::Creative;
        let attributes = &player.living().attributes;
        let entity_range = attributes.value(names::ENTITY_INTERACTION_RANGE);
        let attack_speed = attributes.value(names::ATTACK_SPEED);
        let eye = self.eye_position(connection, player);
        if !within_attack_range(&weapon, creative, entity_range, eye, &target.bounding_box) {
            return;
        }
        if strength::is_piercing_weapon(&weapon) {
            return;
        }
        if target.kind == TargetKind::Invalid {
            tracing::warn!(
                "{} tried to attack an invalid entity",
                log_text(player.name())
            );
            self.kick(
                connection,
                TextComponent::translatable(INVALID_ENTITY_ATTACKED, vec![]),
            );
            return;
        }
        let ticker = self.tracking.attack_strength(connection);
        let minimum = strength::minimum_attack_charge(&weapon);
        if !is_item_enabled(weapon.item())
            || ticker.cannot_attack_with(attack_speed, minimum, ATTACK_TICKS_AHEAD)
        {
            return;
        }
        self.perform_attack(connection, &target, ticker, attack_speed);
    }

    /// `Player.attack(target)` after the handler's checks.
    #[allow(
        clippy::too_many_lines,
        reason = "one arm per target kind, each in the attack's order"
    )]
    fn perform_attack(
        &mut self,
        connection: ConnectionId,
        target: &Target,
        ticker: AttackStrength,
        attack_speed: f64,
    ) {
        let strength = ticker.scale(attack_speed, 0.5);
        match target.kind {
            TargetKind::Player | TargetKind::Mob => {
                let Some(attacker) = self.attacker_snapshot(connection, strength) else {
                    return;
                };
                // M11a: a mob's type and equipment reach the damage enchantments.
                // A part has its parent's type and equipment.
                let parent = match target.entity {
                    EntityRef::Stored(id) => {
                        let store = &self.block_changes.context.entities;
                        store.part(id).map(|part| part.parent)
                    }
                    EntityRef::Player(_) => None,
                };
                let facts = match target.entity {
                    EntityRef::Stored(id) => {
                        self.mob_facts(parent.unwrap_or(id)).map(|(facts, _)| facts)
                    }
                    EntityRef::Player(_) => None,
                };
                let target = TargetSnapshot {
                    target: target.entity,
                    bounding_box: target.bounding_box,
                    living: true,
                    part: parent.is_some(),
                    attackable: true,
                    facts,
                };
                let effects = attack::attack(
                    &attacker,
                    &target,
                    &mut self.block_changes.context.entity_random,
                );
                self.tracking
                    .strength_event(connection, StrengthEvent::Attack);
                self.apply_attack(connection, effects);
            }
            // What takes the attack itself and is no mob: the armor stand's wobble and
            // break, the vehicle damage rules, the crystal's explosion, the bullet.
            // `ArmorStand.skipAttackInteraction`: a stand where the player may not interact
            // takes nothing of the attack.
            TargetKind::ArmorStand { .. }
                if !self.may_interact_with_stand(connection, target.entity.id()) => {}
            TargetKind::ArmorStand { .. }
            | TargetKind::Vehicle
            | TargetKind::EndCrystal
            | TargetKind::ShulkerBullet => {
                let id = target.entity.id();
                self.attack_record(connection, id, target.bounding_box, strength);
            }
            // v1.0: `skipAttackInteraction`: where the player may interact, the hit hurts
            // the frame, painting or cushion and the attack ends (no cooldown is spent); one
            // that refuses the hurt lets the attack go on against it.
            TargetKind::Hanging | TargetKind::Cushion => {
                let id = target.entity.id();
                if self.may_interact_with_static(connection, id)
                    && !self.hurt_static(connection, id)
                {
                    self.attack_harmless(connection, target, strength);
                }
            }
            // A leash knot is block-attached too: the same `skipAttackInteraction`.
            TargetKind::Inert if self.is_block_attached(target.entity.id()) => {
                let id = target.entity.id();
                if self.may_interact_with_static(connection, id)
                    && !self.hurt_static(connection, id)
                {
                    self.attack_harmless(connection, target, strength);
                }
            }
            TargetKind::Inert => {
                self.tracking
                    .strength_event(connection, StrengthEvent::Attack);
            }
            TargetKind::Unpickable | TargetKind::Interaction => {
                self.attack_harmless(connection, target, strength);
            }
            // M10b (B48): AIM_DEFLECT along the attacker's look (SM).
            TargetKind::Redirectable => {
                self.tracking
                    .strength_event(connection, StrengthEvent::Attack);
                self.redirect_projectile(connection, target.entity.id());
            }
            TargetKind::FallingBlock | TargetKind::Invalid => {}
        }
    }

    /// Whether the record `id` is a `BlockAttachedEntity` (frame, painting, knot, cushion).
    pub(super) fn is_block_attached(&self, id: i32) -> bool {
        self.block_changes
            .context
            .entities
            .get(id)
            .is_some_and(|entity| {
                matches!(entity.kind, EntityKind::Static(_))
                    && StaticKind::of_type(entity.base.type_id)
                        .is_some_and(StaticKind::is_block_attached)
            })
    }

    /// `ServerLevel.mayInteract` of the block the static entity `id` belongs to; `false` for a
    /// record that names no block, which no rule can hurt.
    pub(super) fn may_interact_with_static(&mut self, connection: ConnectionId, id: i32) -> bool {
        let Some(block) = self
            .block_changes
            .context
            .entities
            .get(id)
            .and_then(|entity| match &entity.kind {
                EntityKind::Static(stored) => stored.block_pos(),
                _ => None,
            })
        else {
            return false;
        };
        let protection = self.spawn_protection_of(connection);
        let world = self.level_blocks();
        may_interact(protection.as_ref(), &world.world_border(), block)
    }

    /// `level.mayInteract(player, stand.blockPosition())` for the armor stand `id`: its record
    /// has no attached block, so the block its position is in counts.
    pub(super) fn may_interact_with_stand(&mut self, connection: ConnectionId, id: i32) -> bool {
        let Some(block) = self
            .block_changes
            .context
            .entities
            .get(id)
            .map(|entity| entity.base.block_pos())
        else {
            return false;
        };
        let protection = self.spawn_protection_of(connection);
        let world = self.level_blocks();
        may_interact(protection.as_ref(), &world.world_border(), block)
    }

    /// `Player.attack` of an entity whose hurt fails: the cooldown restarts, then the
    /// sprint knockback sound of a charged sprinter and the sound of a harmless hit. An
    /// interaction without a response stops the attack before any of it
    /// (`skipAttackInteraction`).
    fn attack_harmless(&mut self, connection: ConnectionId, target: &Target, strength: f32) {
        if target.kind == TargetKind::Interaction
            && !self.record_interaction_attack(connection, target.entity.id())
        {
            return;
        }
        let Some(attacker) = self.attacker_snapshot(connection, strength) else {
            return;
        };
        self.tracking
            .strength_event(connection, StrengthEvent::Attack);
        #[allow(
            clippy::cast_possible_truncation,
            reason = "vanilla's (float) attack damage"
        )]
        let base = attacker.attack_damage as f32;
        let enchanted = plank_game::enchant::modify_damage(
            &attacker.weapon,
            Some(target.entity),
            &attack::damage_source(&attacker),
            base,
            &mut self.block_changes.context.entity_random,
        );
        let scaled = base * (0.2 + strength * strength * 0.8);
        if scaled <= 0.0 && (enchanted - base) * strength <= 0.0 {
            return;
        }
        let knockback =
            (attacker.sprinting && strength > STRONG_ATTACK).then_some(sounds::KNOCKBACK);
        for name in knockback.into_iter().chain([sounds::NODAMAGE]) {
            if let Some(sound) = sound_id(name) {
                self.attack_sound(connection, sound);
            }
        }
    }

    /// `Interaction.skipAttackInteraction`: records the attack and fires
    /// `player_hurt_entity`; whether the interaction answers it.
    pub(super) fn record_interaction_attack(&mut self, connection: ConnectionId, id: i32) -> bool {
        let Some(player) = self.players.get(&connection) else {
            return false;
        };
        let uuid = player.uuid().as_u128();
        let now = self.game_time();
        let Some(entity) = self.block_changes.context.entities.get_mut(id) else {
            return false;
        };
        let EntityKind::Interaction(interaction) = &mut entity.kind else {
            return false;
        };
        interaction.record_attack(uuid, now);
        let response = interaction.response;
        let victim = tame::fact_of(entity);
        self.refresh_store_records();
        // One point of generic damage with no entity behind it.
        let damage = plank_game::award::DamageFact {
            damage_type: "minecraft:generic".to_owned(),
            direct: None,
            source: None,
            is_direct: true,
            dealt: 1.0,
            taken: 1.0,
            blocked: false,
        };
        self.trigger_now(
            connection,
            super::super::advancements::TriggerEvent::Facts {
                trigger: plank_game::award::trigger::PLAYER_HURT_ENTITY,
                facts: Box::new(plank_game::award::TriggerFacts {
                    entity: Some(victim),
                    damage: Some(damage),
                    ..plank_game::award::TriggerFacts::default()
                }),
            },
        );
        response
    }

    /// `Interaction.interact`: records the use and fires `player_interacted_with_entity` with
    /// the used stack. The server swings nothing and changes no item.
    fn use_interaction(&mut self, connection: ConnectionId, id: i32, hand: i32, stack: ItemStack) {
        if self.entity_use_cancelled(connection, id, hand) {
            return;
        }
        let Some(player) = self.players.get(&connection) else {
            return;
        };
        let uuid = player.uuid().as_u128();
        let now = self.game_time();
        let Some(entity) = self.block_changes.context.entities.get_mut(id) else {
            return;
        };
        let EntityKind::Interaction(interaction) = &mut entity.kind else {
            return;
        };
        interaction.record_interaction(uuid, now);
        let fact = tame::fact_of(entity);
        self.refresh_store_records();
        self.trigger_interacted_with(connection, stack, Some(fact));
    }

    /// Hurts the static entity `id` with `player_attack` caused by the player of `connection`
    /// (amount 0: the rules read only the source); whether the hurt counted.
    pub(super) fn hurt_static(&mut self, connection: ConnectionId, id: i32) -> bool {
        let Some(player) = self.players.get(&connection).map(Player::entity_id) else {
            return false;
        };
        let mut source = plank_game::living::damage::DamageSource::of("minecraft:player_attack");
        source.direct = Some(EntityRef::Player(player));
        source.causing = Some(EntityRef::Player(player));
        self.hurt_static_with(id, &source)
    }

    /// The hurt of the static entity `id` with `source`, its events sent at once.
    pub(super) fn hurt_static_with(
        &mut self,
        id: i32,
        source: &plank_game::living::damage::DamageSource,
    ) -> bool {
        let facts = self.player_facts();
        let hurt = {
            let mut world = self.level_blocks().with_players(facts);
            static_entity::hurt(&mut world, id, source)
        };
        self.drain_entity_events();
        hurt
    }

    /// What the melee resolver reads about the attacking player.
    pub(super) fn attacker_snapshot(
        &mut self,
        connection: ConnectionId,
        strength: f32,
    ) -> Option<AttackerSnapshot> {
        let sprinting = self.tracking.is_sprinting(connection);
        let on_climbable = self.on_climbable(connection);
        let fall_flying = self.is_fall_flying(connection);
        let riding = self
            .players
            .get(&connection)?
            .vehicle()
            .map(|_| self.known_movement_of(connection));
        let player = self.players.get_mut(&connection)?;
        let vitals = player.vitals_mut();
        let in_water = vitals.body.was_touching_water;
        // `knownMovement`: the last accepted move's delta (none since the last living tick
        // counts as standing still).
        let known_lateral_speed_sqr = riding.map_or_else(
            || {
                vitals.movements.last().map_or(0.0, |(from, to)| {
                    let (dx, dz) = (to.x - from.x, to.z - from.z);
                    dx * dx + dz * dz
                })
            },
            |movement| movement.x * movement.x + movement.z * movement.z,
        );
        let living = player.living();
        let attributes = &living.attributes;
        // `Player.attack` during a Riptide spin: its damage and its trident.
        let attack_damage = if player.is_auto_spin_attack() {
            f64::from(SPIN_ATTACK_DAMAGE)
        } else {
            attributes.value(names::ATTACK_DAMAGE)
        };
        let weapon = player.weapon_stack();
        let main_hand = Some(player.main_hand_stack()).filter(|held| *held != weapon);
        Some(AttackerSnapshot {
            id: player.entity_id(),
            pos: player.pos(),
            yaw: player.yaw(),
            weapon,
            main_hand,
            attack_damage,
            attack_knockback: attributes.value(names::ATTACK_KNOCKBACK),
            strength,
            fall_distance: living.fall_distance,
            // `Player.canCriticalAttack`, `isSweepAttack` and the enchantments' flags read
            // the one `onGround` field, which the player's own server tick writes too.
            on_ground: player.facts_on_ground(),
            on_climbable,
            in_water,
            blind: living.effects.has(effect_id("minecraft:blindness")),
            passenger: player.vehicle().is_some(),
            sprinting,
            known_lateral_speed_sqr,
            movement_speed: attributes.value(names::MOVEMENT_SPEED),
            fall_flying,
        })
    }

    /// Whether the player is gliding (shared flag 7, M10b B31): a gliding attacker cannot smash
    /// with a mace (B43) or lunge (B47).
    pub(super) fn is_fall_flying(&self, connection: ConnectionId) -> bool {
        self.players
            .get(&connection)
            .is_some_and(crate::game::player::Player::is_fall_flying)
    }

    /// `LivingEntity.onClimbable` of a player: the block at its feet is `#climbable`, or an
    /// open trapdoor above a ladder facing the same way; never for a spectator.
    pub(in crate::game) fn on_climbable(&mut self, connection: ConnectionId) -> bool {
        let Some(player) = self.players.get(&connection) else {
            return false;
        };
        if player.is_spectator() {
            return false;
        }
        let pos = block_of(player.pos());
        let blocks = self.level_blocks();
        let state = blocks.state(pos);
        if block_state::in_static_tag(state, "minecraft:climbable") {
            return true;
        }
        if !block_state::name(state).ends_with("_trapdoor") || !block_state::get_bool(state, "open")
        {
            return false;
        }
        let below = blocks.state(BlockPos::new(pos.x, pos.y - 1, pos.z));
        block_state::name(below) == "minecraft:ladder"
            && block_state::get_dir(below, "facing") == block_state::get_dir(state, "facing")
    }

    /// Serverbound `interact` (id 26): `connection` interacts with `target` with `hand` (an
    /// `InteractionHand` id) at `location` (relative to the target), sneaking or not (see the
    /// module documentation).
    pub(in crate::game) fn handle_interact(
        &mut self,
        connection: ConnectionId,
        target: i32,
        hand: i32,
        location: Vec3,
        sneaking: bool,
    ) {
        let Some(player) = self.players.get(&connection) else {
            return;
        };
        if player.is_dead() || !player.client_loaded() {
            return;
        }
        if target == player.entity_id() && !player.is_spectator() {
            self.kick(connection, TextComponent::text(SELF_INTERACTION_KICK));
            return;
        }
        self.tracking.set_shift_key(connection, sneaking);
        self.interact_target(connection, target, hand, location, sneaking);
        self.detect_equipment_updates(connection);
    }

    /// The checks of `interact` after the shift key, then `interactOn` (PASS for every M10
    /// target: nothing happens and nothing swings).
    fn interact_target(
        &mut self,
        connection: ConnectionId,
        target: i32,
        hand: i32,
        location: Vec3,
        sneaking: bool,
    ) {
        let Some(target) = self
            .combat_target(target)
            .filter(|t| within_world_border(&self.world.border(), t.block_pos))
        else {
            return;
        };
        let Some(player) = self.players.get(&connection) else {
            return;
        };
        if !self.within_interaction_range(connection, player, &target.bounding_box) {
            return;
        }
        let stack = if hand == 1 {
            player.off_hand_stack()
        } else {
            player.main_hand_stack()
        };
        if !is_item_enabled(stack.item()) {
            return;
        }
        // `Player.interactOn` asks `isSpectator` first: a spectator opens a `MenuProvider`'s
        // menu (the container vehicles) and returns, with no cooldown check.
        let spectator = player.is_spectator();
        if spectator {
            if target.kind == TargetKind::Vehicle {
                let id = target.entity.id();
                // Each opener passes for the other family of vehicle.
                super::super::containers::open_chest_boat(self, connection, id);
                let _ = super::super::containers::open_entity_container(self, connection, id);
            }
            return;
        }
        // 26.4 `Player.interactOn`: an item on cooldown refuses the interaction (26.3 has no
        // check here; `use_item` has one in both).
        if plank_data::game_data::current() == plank_data::GameVersion::V26_4
            && self.on_cooldown(connection, &stack)
        {
            return;
        }
        if target.kind == TargetKind::Mob && !player.is_spectator() {
            self.interact_mob(connection, target.entity.id(), hand, &stack, sneaking);
            return;
        }
        // M11d MC/BT: a boat or minecart takes the player as its rider, a furnace cart fuel.
        if target.kind == TargetKind::Vehicle && !player.is_spectator() {
            self.interact_vehicle(connection, target.entity.id(), hand, sneaking, &stack);
            return;
        }
        if target.kind == TargetKind::Cushion {
            self.interact_cushion(connection, target.entity.id(), hand, sneaking);
            return;
        }
        if target.kind == TargetKind::Interaction {
            self.use_interaction(connection, target.entity.id(), hand, stack);
            return;
        }
        // v1.0: an item frame turns or takes the item, an armor stand swaps the clicked slot.
        if matches!(
            target.kind,
            TargetKind::Hanging | TargetKind::ArmorStand { .. }
        ) {
            if !player.is_spectator() {
                self.interact_static(
                    connection,
                    target.entity.id(),
                    target.kind,
                    hand,
                    &stack,
                    location,
                );
            }
            return;
        }
        // M11d LD: a leash knot moves the player's mobs to it (or its mobs back).
        let knot = self
            .block_changes
            .context
            .entities
            .get(target.entity.id())
            .is_some_and(|entity| {
                plank_game::entity::static_entity::StaticKind::of_type(entity.base.type_id)
                    == Some(plank_game::entity::static_entity::StaticKind::LeashKnot)
            });
        if knot && !player.is_spectator() {
            let player_id = player.entity_id();
            if self.shear_knot(connection, target.entity.id(), hand, &stack) {
                return;
            }
            let moved = {
                let (mut world, _players) = self.entity_phase_parts();
                plank_game::entity::mob::leash::interact_knot(
                    &mut world,
                    target.entity.id(),
                    EntityRef::Player(player_id),
                    sneaking,
                    hand == 0,
                )
            };
            self.drain_entity_events();
            if moved {
                self.swing_for_server(connection, hand);
            }
            return;
        }
        // `interactOn`: every M10 target passes (static entities' uses are M11).
        tracing::trace!("connection {connection}: interact_on passes");
    }

    /// The plugin event of a use of the entity `id`; whether a plugin cancelled it (or the
    /// player is gone).
    fn entity_use_cancelled(&mut self, connection: ConnectionId, id: i32, hand: i32) -> bool {
        let Some(player) = self.players.get(&connection) else {
            return true;
        };
        let who = PlayerRef {
            entity_id: player.entity_id(),
            uuid: player.uuid().as_u128(),
        };
        let scope = self.hook_scope();
        self.block_changes
            .context
            .hooks
            .ask(|hooks| {
                let event = InteractEntity {
                    player: who,
                    entity: EntityRef::Stored(id),
                    main_hand: hand == 0,
                };
                hooks.interact_entity(scope, &event)
            })
            .is_cancelled()
    }

    /// `interactOn` of a cushion ([`cushion::interact`]).
    fn interact_cushion(&mut self, connection: ConnectionId, id: i32, hand: i32, sneaking: bool) {
        let Some(player_id) = self.players.get(&connection).map(Player::entity_id) else {
            return;
        };
        if self.entity_use_cancelled(connection, id, hand) {
            return;
        }
        let result = {
            let (mut world, mut players) = self.entity_phase_parts();
            cushion::interact(&mut world, &mut players, id, player_id, sneaking)
        };
        self.drain_entity_events();
        self.refresh_store_records();
        if result == InteractionResult::Success(SwingSource::Server) {
            self.swing_for_server_and_self(connection, hand);
        }
    }

    /// v1.0: `interactOn` of an item frame (`ItemFrame.interact`) or an armor stand
    /// (`ArmorStand.interactAt`): Paper's interact event first, then the rules; an accepted
    /// use swings the arm.
    fn interact_static(
        &mut self,
        connection: ConnectionId,
        id: i32,
        kind: TargetKind,
        hand: i32,
        stack: &ItemStack,
        location: Vec3,
    ) {
        let Some(player) = self.players.get(&connection) else {
            return;
        };
        let player_id = player.entity_id();
        let creative = player.game_mode() == GameMode::Creative;
        if self.entity_use_cancelled(connection, id, hand) {
            return;
        }
        let place_hand = if hand == 1 { Hand::Off } else { Hand::Main };
        let facts = self.player_facts();
        if kind == TargetKind::Hanging {
            // A framed map that leaves the frame (taken out or replaced) drops its marker.
            let framed = self.frame_map_id(id);
            let used = {
                let mut world = self.level_blocks().with_players(facts);
                static_entity::hanging::interact_frame(&mut world, id, player_id, stack)
            };
            self.drain_entity_events();
            if let Some((map_id, pos)) = framed
                && self.frame_map_id(id).is_none_or(|(now, _)| now != map_id)
            {
                self.map_removed_from_frame(map_id, pos, id);
            }
            match used {
                static_entity::hanging::FrameUse::Pass => {}
                static_entity::hanging::FrameUse::Filled => {
                    self.consume_hand_item(connection, place_hand);
                    self.swing_for_server(connection, hand);
                }
                static_entity::hanging::FrameUse::Rotated => {
                    self.swing_for_server(connection, hand);
                }
            }
            return;
        }
        let names = stack.item().name() == "minecraft:name_tag";
        let outcome = {
            let mut world = self.level_blocks().with_players(facts);
            static_entity::armor_stand::interact(&mut world, id, creative, names, stack, location)
        };
        self.drain_entity_events();
        // `NameTagItem.interactLivingEntity`: a name tag the stand's own use left alone
        // (the stand passes on name tags) names it.
        if outcome.result == static_entity::armor_stand::StandUse::Pass
            && names
            && self.name_tag_on(connection, id, place_hand, stack)
        {
            // The item's own use of the stand (`interactLivingEntity`).
            self.post_entity_interact(connection, id);
            // `sidedSuccess`: the client already swung its arm.
            return;
        }
        if outcome.result != static_entity::armor_stand::StandUse::Success {
            return;
        }
        if let Some(held) = outcome.hand {
            self.set_hand_item(connection, place_hand, held);
        }
        // `SUCCESS_SERVER`: the swing reaches the actor too.
        self.swing_for_server_and_self(connection, hand);
    }

    /// `NameTagItem.interactLivingEntity`: a name tag whose `custom_name` component is a
    /// non-empty text names a living entity that is not a player (a mob becomes persistent,
    /// an armor stand's stored name changes); the hand loses the tag unless creative.
    /// Returns whether the entity was named.
    fn name_tag_on(
        &mut self,
        connection: ConnectionId,
        id: i32,
        hand: Hand,
        stack: &ItemStack,
    ) -> bool {
        let Some(tag) = plank_game::entity::name_tag::name_of(stack) else {
            return false;
        };
        let applied = {
            let facts = self.player_facts();
            let mut world = self.level_blocks().with_players(facts);
            plank_game::entity::name_tag::apply(&mut world, id, &tag)
        };
        if !applied {
            return false;
        }
        // The synched name slot of the entity (a mob's DATA_CUSTOM_NAME): the serializer's
        // payload is an optional component, `true` then the network NBT of the text.
        let type_id = self
            .block_changes
            .context
            .entities
            .get(id)
            .map(|entity| entity.base.type_id);
        if let Some(type_id) = type_id
            && let Some(slot) = plank_game::entity::data::index(type_id, "DATA_CUSTOM_NAME")
            && let Some(ComponentValue::Text(text)) = stack.get(ComponentType::CUSTOM_NAME)
            && let Some(component) = text.component()
        {
            use plank_protocol::Encode;
            let mut payload = Vec::new();
            if Some(component).encode(&mut payload).is_ok()
                && let Some(entity) = self.block_changes.context.entities.get_mut(id)
            {
                entity
                    .base
                    .data
                    .set(slot, plank_game::entity::data::DataValue::Encoded(payload));
            }
        }
        self.consume_hand_item(connection, hand);
        true
    }

    /// M11d MC/BT: `interactOn` of a boat or minecart. Paper's interact event first, then the
    /// shared vehicle use ([`plank_game::entity::vehicle::interact`]): a mount or an accepted
    /// item swings the arm, an accepted item is consumed. A cancelled event leaves the
    /// vehicle as it is.
    fn interact_vehicle(
        &mut self,
        connection: ConnectionId,
        id: i32,
        hand: i32,
        sneaking: bool,
        stack: &ItemStack,
    ) {
        let Some(player_id) = self.players.get(&connection).map(Player::entity_id) else {
            return;
        };
        if self.entity_use_cancelled(connection, id, hand) {
            return;
        }
        // `Entity.interact`'s leash branches come before a boat's menu and seats.
        if self.interact_leash(connection, id, hand, stack, sneaking) {
            return;
        }
        // M11d BT: a chest boat opens its menu when the player is sneaking or cannot take a
        // seat; otherwise the ride below runs.
        if self.chest_boat_use(connection, id, sneaking) {
            self.swing_for_server(connection, hand);
            return;
        }
        let outcome = {
            let (mut world, mut players) = self.entity_phase_parts();
            plank_game::entity::vehicle::interact(
                &mut world,
                &mut players,
                id,
                player_id,
                sneaking,
                stack,
            )
        };
        match outcome {
            Use::Pass => {}
            Use::Mounted | Use::Clicked => self.swing_for_server(connection, hand),
            Use::OpenContainer => {
                super::super::containers::open_and_announce(self, connection, id, |state| {
                    super::super::containers::open_entity_container(state, connection, id);
                });
                self.swing_for_server(connection, hand);
            }
            // The command block cart's editor is the client's, opened from the cart's
            // synched command and last output; the server only consumes the click for a
            // player with the command-block right.
            Use::CommandBlock => {
                let facts = self
                    .players
                    .get(&connection)
                    .map(|player| (player.game_mode(), player.uuid()));
                if let Some((mode, uuid)) = facts
                    && plank_game::interaction::rules::can_use_command_blocks(
                        mode,
                        self.op_level(uuid),
                    )
                {
                    self.swing_for_server(connection, hand);
                }
            }
            Use::ItemUsed => {
                let place_hand = if hand == 1 { Hand::Off } else { Hand::Main };
                self.consume_hand_item(connection, place_hand);
                self.swing_for_server(connection, hand);
            }
        }
    }

    /// `AbstractChestBoat.interact`'s container part (M11d BT): a chest boat opens its
    /// three-row menu unless the player could take a seat and is not sneaking. Whether the
    /// click was handled.
    fn chest_boat_use(&mut self, connection: ConnectionId, id: i32, sneaking: bool) -> bool {
        let chest = self
            .block_changes
            .context
            .entities
            .get(id)
            .is_some_and(|entity| {
                matches!(&entity.kind, EntityKind::Vehicle(vehicle)
                    if matches!(vehicle.kind, plank_game::entity::vehicle::VehicleKind::Boat { chest: true, .. }))
            });
        if !chest {
            return false;
        }
        let can_board = {
            let world = self.level_blocks();
            world.context_ref().entities.get(id).is_some_and(|entity| {
                plank_game::entity::vehicle::boat::can_add_passenger(&world, entity) == Some(true)
            })
        };
        if !sneaking && can_board {
            return false;
        }
        super::super::containers::open_and_announce(self, connection, id, |state| {
            super::super::containers::open_chest_boat(state, connection, id);
        });
        true
    }

    /// M11a: `interactOn` of a mob (see the module documentation).
    #[allow(
        clippy::too_many_lines,
        reason = "one branch per mob interaction rule, in vanilla order"
    )]
    fn interact_mob(
        &mut self,
        connection: ConnectionId,
        id: i32,
        hand: i32,
        stack: &ItemStack,
        sneaking: bool,
    ) {
        let Some(player) = self.players.get(&connection) else {
            return;
        };
        let who = PlayerRef {
            entity_id: player.entity_id(),
            uuid: player.uuid().as_u128(),
        };
        let player_id = player.entity_id();
        let creative = player.game_mode() == GameMode::Creative;
        let scope = self.hook_scope();
        let cancelled = self
            .block_changes
            .context
            .hooks
            .ask(|hooks| {
                let event = InteractEntity {
                    player: who,
                    entity: EntityRef::Stored(id),
                    main_hand: hand == 0,
                };
                hooks.interact_entity(scope, &event)
            })
            .is_cancelled();
        if cancelled {
            self.resend_after_cancelled_interact(connection, id, hand, stack);
            return;
        }
        // Before the alive test, the leash rules and the mob's own interaction.
        if let Some(entity) = self.block_changes.context.entities.get_mut(id)
            && let EntityKind::Mob(mob) = &mut entity.kind
        {
            kinds::keep_on_use(mob);
        }
        // `Mob.interact` passes for a mob that is not alive, and so does each item's own
        // use on it (`interactLivingEntity`): nothing happens.
        if !self.mob_alive(id) {
            return;
        }
        // `Mob.checkAndHandleImportantInteractions`: before the leash rules and the mob's own
        // interaction.
        if self.important_mob_interaction(connection, id, hand, stack) {
            return;
        }
        let place_hand = if hand == 1 { Hand::Off } else { Hand::Main };
        // M11d LD: `Entity.interact`'s leash branches, before the mob's own interaction.
        if self.interact_leash(connection, id, hand, stack, sneaking) {
            return;
        }
        // M11d HA: a sneaking player opens an adult mount's screen (`HasCustomInventoryScreen`)
        // instead of using the item on it.
        if sneaking && self.open_mount_screen_on_use(connection, id) {
            // Vanilla opens it from `mobInteract`, so the click was consumed.
            self.post_entity_interact(connection, id);
            self.swing_for_server(connection, hand);
            return;
        }
        // `CriteriaTriggers.PLAYER_INTERACTED_WITH_ENTITY`: the entity as it was and the
        // hand stack it was used with, fired below when the interaction consumes.
        let interact_fact = self
            .block_changes
            .context
            .entities
            .get(id)
            .map(plank_game::entity::mob::tame::fact_of);
        // The statistics and triggers read the hand's stack as it was.
        let interact_item = self.hand_stack_of(connection, place_hand);
        // M11e ME: vanilla's `mobInteract` generates the offers before deciding to open
        // the merchant screen.
        super::super::village::merchant::prepare_interaction(self, id, interact_item.item());
        let held = HeldUse::new(player_id, place_hand, interact_item.clone(), creative);
        self.block_changes.context.held_use = Some(held);
        let result = {
            let (mut world, mut players) = self.entity_phase_parts();
            let mut cx = MobCtx {
                world: &mut world,
                players: &mut players,
                id,
            };
            kinds::interact(&mut cx, player_id, place_hand)
        };
        // The mob's rules changed the lent stack; the hand takes it here.
        if let Some(held) = self.block_changes.context.held_use.take() {
            let refused = held.refused;
            self.take_back_hand(connection, &interact_item, held);
            match refused {
                // Paper's refused `PlayerBucketEntityEvent`: the hand and the fish again.
                Some(Refused::BucketEntity) => {
                    self.refuse_bucket_entity(connection, place_hand, &interact_item);
                    self.resend_mob(connection, id);
                }
                Some(Refused::Milking) => {
                    self.resync_hand(connection, place_hand == Hand::Off, true);
                }
                None => {}
            }
        }
        if result.consumes_action() {
            self.trigger_interacted_with(
                connection,
                used_item(result, interact_item),
                interact_fact,
            );
        }
        self.drain_entity_events();
        // M11e ME: the interaction started a trade (the villager or trader set its trading
        // player): open the merchant screen, as `openTradingScreen` does inside `mobInteract`.
        if super::super::village::merchant::trading_started(self, id, player_id) {
            super::super::village::merchant::open_merchant_screen(self, connection, id);
        }
        if matches!(
            result,
            InteractionResult::Success(SwingSource::Server)
                | InteractionResult::SuccessWithoutItem(SwingSource::Server)
        ) {
            // `SUCCESS_SERVER`: the client did not predict the swing, so the server sends it
            // to the actor too (vanilla's `sendToSelf`).
            self.swing_for_server_and_self(connection, hand);
        }
    }

    /// A name tag, or a spawn egg of the mob's own type, used on the mob `id`; whether it
    /// took the click. A tag without a name, and a mob that has no baby, leave the click to
    /// the rest.
    fn important_mob_interaction(
        &mut self,
        connection: ConnectionId,
        id: i32,
        hand: i32,
        stack: &ItemStack,
    ) -> bool {
        let names = stack.item().name() == "minecraft:name_tag";
        let egg = spawn_egg_type(stack);
        if !names && (egg.is_none() || egg != self.store_type(id)) {
            return false;
        }
        let fact = self
            .block_changes
            .context
            .entities
            .get(id)
            .map(plank_game::entity::mob::tame::fact_of);
        let place_hand = if hand == 1 { Hand::Off } else { Hand::Main };
        let taken = if names {
            self.name_tag_on(connection, id, place_hand, stack)
        } else {
            self.spawn_egg_offspring(connection, id, place_hand)
                .is_some()
        };
        if !taken {
            return false;
        }
        self.post_entity_interact(connection, id);
        self.trigger_interacted_with(connection, stack.clone(), fact);
        self.drain_entity_events();
        // The client predicts the swing of a name tag, not of an egg.
        if !names {
            self.swing_for_server_and_self(connection, hand);
        }
        true
    }

    /// `CriteriaTriggers.PLAYER_INTERACTED_WITH_ENTITY` with the used stack and the entity as
    /// it was.
    fn trigger_interacted_with(
        &mut self,
        connection: ConnectionId,
        item: ItemStack,
        entity: Option<plank_game::award::EntityFact>,
    ) {
        self.trigger_now(
            connection,
            super::super::advancements::TriggerEvent::Facts {
                trigger: plank_game::award::trigger::PLAYER_INTERACTED_WITH_ENTITY,
                facts: Box::new(plank_game::award::TriggerFacts {
                    item: Some(item),
                    entity,
                    ..plank_game::award::TriggerFacts::default()
                }),
            },
        );
    }

    /// M11d LD: the leash branches of `Entity.interact` (attach, detach, shears) and the hand's
    /// change; whether they took the interaction. A vehicle they pass on stays usable: a lead
    /// on a boat another player holds still seats the player.
    fn interact_leash(
        &mut self,
        connection: ConnectionId,
        id: i32,
        hand: i32,
        stack: &ItemStack,
        sneaking: bool,
    ) -> bool {
        let Some(player) = self.players.get(&connection) else {
            return false;
        };
        let player_id = player.entity_id();
        let player_uuid = player.uuid().as_u128();
        let place_hand = if hand == 1 { Hand::Off } else { Hand::Main };
        let leash = {
            let (mut world, _players) = self.entity_phase_parts();
            plank_game::entity::mob::leash::interact(
                &mut world,
                id,
                EntityRef::Player(player_id),
                player_uuid,
                sneaking,
                hand == 0,
                stack,
            )
        };
        let Some(outcome) = leash else {
            return false;
        };
        if outcome.tied {
            self.consume_hand_item(connection, place_hand);
        } else if outcome.shears {
            let before = self.hand_stack_of(connection, place_hand);
            self.damage_hand_item(connection, place_hand, &before, 1);
        }
        if outcome.result.consumes_action() {
            let fact = self
                .block_changes
                .context
                .entities
                .get(id)
                .map(plank_game::entity::mob::tame::fact_of);
            self.trigger_interacted_with(
                connection,
                used_item(outcome.result, stack.clone()),
                fact,
            );
        }
        self.drain_entity_events();
        if let InteractionResult::Success(SwingSource::Server)
        | InteractionResult::SuccessWithoutItem(SwingSource::Server) = outcome.result
        {
            self.swing_for_server(connection, hand);
        }
        outcome.result.consumes_action()
            || !self
                .block_changes
                .context
                .entities
                .get(id)
                .is_some_and(|entity| matches!(entity.kind, EntityKind::Vehicle(_)))
    }

    /// Shears on a fence knot cut its leads (`LeashFenceKnotEntity.interact`); whether one
    /// was cut.
    fn shear_knot(
        &mut self,
        connection: ConnectionId,
        knot: i32,
        hand: i32,
        stack: &ItemStack,
    ) -> bool {
        let Some(player_id) = self.players.get(&connection).map(Player::entity_id) else {
            return false;
        };
        if stack.item().name() != "minecraft:shears" {
            return false;
        }
        // The knot goes with its last lead: what the trigger reads is taken first.
        let fact = self
            .block_changes
            .context
            .entities
            .get(knot)
            .map(plank_game::entity::mob::tame::fact_of);
        let cut = {
            let (mut world, _players) = self.entity_phase_parts();
            plank_game::entity::mob::leash::shear_knot(
                &mut world,
                knot,
                EntityRef::Player(player_id),
            )
        };
        if !cut {
            return false;
        }
        let place_hand = if hand == 1 { Hand::Off } else { Hand::Main };
        let before = self.hand_stack_of(connection, place_hand);
        self.damage_hand_item(connection, place_hand, &before, 1);
        self.trigger_interacted_with(connection, stack.clone(), fact);
        self.drain_entity_events();
        true
    }

    /// `isAlive` of the stored mob `id`.
    fn mob_alive(&self, id: i32) -> bool {
        self.block_changes
            .context
            .entities
            .get(id)
            .is_some_and(|entity| {
                entity.base.is_alive()
                    && matches!(&entity.kind, EntityKind::Mob(mob) if mob.living.health > 0.0)
            })
    }

    /// Paper's cancelled `PlayerInteractEntityEvent`: the player's slot again (the whole
    /// inventory when the client predicted a filled container), the mob's data, and for an
    /// allay or a horse its equipment and the whole inventory.
    fn resend_after_cancelled_interact(
        &mut self,
        connection: ConnectionId,
        id: i32,
        hand: i32,
        stack: &ItemStack,
    ) {
        let off_hand = hand == 1;
        let type_name = self
            .store_type(id)
            .and_then(plank_game::entity::types::type_name)
            .unwrap_or_default();
        let creative = self
            .players
            .get(&connection)
            .is_some_and(|player| player.game_mode() == GameMode::Creative);
        let predicted = (stack.count() > 1 || creative)
            && predicts_filled_result(type_name, stack.item().name());
        self.resync_hand(connection, off_hand, predicted);
        self.resend_mob(connection, id);
        let whole = type_name == "minecraft:allay" || is_horse_family(type_name);
        if whole
            && let Some(packet) =
                super::super::entities::mob_all_equipment_packet(&self.block_changes.context, id)
            && let Some(player) = self.players.get_mut(&connection)
        {
            player.send_bytes(&packet);
        }
        self.resync_hand(connection, off_hand, whole);
    }

    /// `entity_interact` at the entity `id`, for a click that consumed outside the species'
    /// use: a name tag or spawn egg, a mount screen.
    fn post_entity_interact(&mut self, connection: ConnectionId, id: i32) {
        let Some(at) = self
            .block_changes
            .context
            .entities
            .get(id)
            .map(|entity| entity.base.pos)
        else {
            return;
        };
        self.post_player_game_event(connection, GameEvent::ENTITY_INTERACT, at, None);
    }

    /// The stack in `hand` of the player on `connection`.
    fn hand_stack_of(&self, connection: ConnectionId, hand: Hand) -> ItemStack {
        self.players
            .get(&connection)
            .map_or_else(ItemStack::default, |player| match hand {
                Hand::Main => player.main_hand_stack(),
                Hand::Off => player.off_hand_stack(),
            })
    }

    /// M11d HA: opens the mount screen of an adult horse-family or camel mob on a sneak-use;
    /// whether it did. A ridden horse refuses (its `mobInteract` skips the screen while it is
    /// a vehicle), a camel never does.
    fn open_mount_screen_on_use(&mut self, connection: ConnectionId, id: i32) -> bool {
        let (opens, ridden) = {
            let Some(entity) = self.block_changes.context.entities.get(id) else {
                return false;
            };
            let EntityKind::Mob(mob) = &entity.kind else {
                return false;
            };
            let camel = matches!(
                &mob.species,
                plank_game::entity::mob::species::Species::Camel(_)
                    | plank_game::entity::mob::species::Species::CamelHusk(_)
            );
            (
                plank_game::entity::mob::kinds::horse::opens_mount_screen(mob),
                !camel && !entity.base.passenger_ids.is_empty(),
            )
        };
        if !opens || ridden {
            return false;
        }
        super::super::containers::open_mount_screen(self, connection, id);
        true
    }

    /// The type of the store's entity `id`.
    fn store_type(&self, id: i32) -> Option<i32> {
        self.block_changes
            .context
            .entities
            .get(id)
            .map(|e| e.base.type_id)
    }

    /// Paper's resend after a cancelled entity interaction: the mob's data and equipment to the
    /// player (`refreshEntityData`, the equipment).
    fn resend_mob(&mut self, connection: ConnectionId, id: i32) {
        let packets = super::super::entities::mob_resync_packets(&self.block_changes.context, id);
        if let Some(player) = self.players.get_mut(&connection) {
            for packet in &packets {
                player.send_bytes(packet);
            }
        }
    }

    /// `swing(hand, true)`: the viewers and the player itself see the hand swing.
    /// M11d: the successful interaction's swing. Paper's `swing(hand, sendToSelf = false)`
    /// reaches the other players only: the client already animates its own hand.
    fn swing_for_server(&mut self, connection: ConnectionId, hand: i32) {
        let hand_id = if hand == 1 {
            entity_hand::OFF_HAND
        } else {
            entity_hand::MAIN_HAND
        };
        self.tracking
            .swing_hand(connection, hand_id, &mut self.players);
    }

    /// The swing of a server-only interaction (`SUCCESS_SERVER`): the viewers get it and so
    /// does the actor (vanilla's `sendToSelf = true`, as the client predicted nothing).
    fn swing_for_server_and_self(&mut self, connection: ConnectionId, hand: i32) {
        let hand_id = if hand == 1 {
            entity_hand::OFF_HAND
        } else {
            entity_hand::MAIN_HAND
        };
        self.tracking
            .swing_hand(connection, hand_id, &mut self.players);
        if let Some(player) = self.players.get_mut(&connection) {
            let packet = SwingAnimation {
                entity_id: VarInt(player.entity_id()),
                hand: VarInt(hand_id),
                kind: VarInt(swing_type::WHACK),
                duration: VarInt(SWING_DURATION),
            };
            player.send(&packet);
        }
    }

    /// Serverbound `spectator_action` (id 63): a spectator asks to watch the entity `target`
    /// (without one, nothing happens).
    pub(in crate::game) fn handle_spectator_action(
        &mut self,
        connection: ConnectionId,
        target: Option<i32>,
    ) {
        let Some(player) = self.players.get(&connection) else {
            return;
        };
        let Some(id) = target.filter(|_| player.is_spectator()) else {
            return;
        };
        let own = player.entity_id();
        let Some(target) = self.combat_target(id).filter(|t| {
            within_world_border(&self.world.border(), t.block_pos) && t.kind.pickable()
        }) else {
            return;
        };
        if !self.within_interaction_range(connection, player, &target.bounding_box)
            || player.camera().unwrap_or(own) == id
        {
            return;
        }
        if id == own {
            self.reset_camera(connection);
            return;
        }
        let pos = self
            .players
            .values()
            .find(|other| other.entity_id() == id)
            .map(Player::pos)
            .or_else(|| {
                let store = &self.block_changes.context.entities;
                store.get(id).map(|entity| entity.base.pos)
            });
        if let Some(pos) = pos {
            self.watch_entity(connection, id, pos);
        }
    }

    /// `player_action` STAB (status 8): the spear's jab (M10b B45, [`ServerState::perform_stab`]).
    pub(in crate::game) fn handle_stab(&mut self, connection: ConnectionId) {
        self.perform_stab(connection);
    }

    /// Paper's post-action `detectEquipmentUpdates` (and the tick's): a main hand that now
    /// holds a different item than the trackers were last shown resets both strength tickers
    /// (D36, S17; the same item with other components does not), then the equipment changes
    /// go to the trackers and swap the attribute modifiers (`inventory::equipment`).
    pub(in crate::game) fn detect_equipment_updates(&mut self, connection: ConnectionId) {
        // The location effects first: what they wear off a stack is in what is recorded and
        // sent below.
        self.run_equipment_location(connection);
        let Some(player) = self.players.get(&connection) else {
            return;
        };
        let last = &player.inventory().last_equipment[0];
        let current = equipment::current_equipment(player);
        if strength::main_hand_item_changed(last, &current[0]) {
            self.tracking
                .strength_event(connection, StrengthEvent::MainHandItemChanged);
        }
        equipment::detect_changes(
            &mut self.players,
            connection,
            self.settings.broadcast_range_percentage(),
            i32::from(self.settings.view_distance),
        );
    }

    /// `getEntityOrPart` for an attack: a child hitbox of a loaded multipart mob, with its
    /// own box. The client aims at these; the mob itself is not pickable.
    fn part_target(&self, id: i32) -> Option<Target> {
        let store = &self.block_changes.context.entities;
        let part = store.part(id)?;
        if !store
            .visibility(part.parent)
            .is_some_and(Visibility::is_loaded)
        {
            return None;
        }
        store.get(part.parent).filter(|e| e.base.is_alive())?;
        Some(Target {
            entity: EntityRef::Stored(id),
            kind: TargetKind::Mob,
            bounding_box: part.bounds,
            block_pos: block_of(part.pos),
        })
    }

    /// The entity `id` as a combat target: an online player whose body is still there, or a
    /// loaded, living record of the entity store.
    fn combat_target(&self, id: i32) -> Option<Target> {
        if let Some((connection, player)) = self
            .players
            .iter()
            .find(|(_, player)| player.entity_id() == id && !player.body_removed())
        {
            let pos = player.pos();
            let height = if self.tracking.is_crouching(*connection) {
                CROUCHING_HEIGHT
            } else {
                STANDING_HEIGHT
            };
            return Some(Target {
                entity: EntityRef::Player(id),
                kind: TargetKind::Player,
                bounding_box: [
                    pos.x - PLAYER_HALF_WIDTH,
                    pos.y,
                    pos.z - PLAYER_HALF_WIDTH,
                    pos.x + PLAYER_HALF_WIDTH,
                    pos.y + height,
                    pos.z + PLAYER_HALF_WIDTH,
                ],
                block_pos: block_of(pos),
            });
        }
        let store = &self.block_changes.context.entities;
        if !store.visibility(id).is_some_and(Visibility::is_loaded) {
            return None;
        }
        let entity = store.get(id).filter(|e| e.base.is_alive())?;
        let kind = match &entity.kind {
            EntityKind::Item(_) | EntityKind::ExperienceOrb(_) => TargetKind::Invalid,
            EntityKind::FallingBlock(_) => TargetKind::FallingBlock,
            EntityKind::Static(stored) if stored.kind() == Some(StaticKind::Cushion) => {
                TargetKind::Cushion
            }
            EntityKind::Static(stored)
                if matches!(
                    stored.kind(),
                    Some(StaticKind::ItemFrame | StaticKind::GlowItemFrame | StaticKind::Painting)
                ) =>
            {
                TargetKind::Hanging
            }
            EntityKind::Static(_) if is_type(entity.base.type_id, "minecraft:armor_stand") => {
                TargetKind::ArmorStand {
                    invulnerable: entity.base.invulnerable,
                }
            }
            // M11c2 DF: a crystal is hit and explodes.
            EntityKind::Static(_)
                if plank_game::entity::static_entity::end_crystal::is_end_crystal(entity) =>
            {
                TargetKind::EndCrystal
            }
            EntityKind::Static(_)
                if ARROWS.iter().any(|name| is_type(entity.base.type_id, name)) =>
            {
                TargetKind::Invalid
            }
            // M10b (B48): arrows and tridents kick; redirectable projectiles deflect; the other
            // projectiles and clouds are attackable with no effect.
            EntityKind::Projectile(projectile) if projectile.kind.is_arrow() => TargetKind::Invalid,
            EntityKind::Projectile(projectile) if projectile.kind.is_redirectable() => {
                TargetKind::Redirectable
            }
            EntityKind::Projectile(projectile)
                if matches!(
                    projectile.kind,
                    plank_game::entity::projectile::ProjectileKind::ShulkerBullet(_)
                ) =>
            {
                TargetKind::ShulkerBullet
            }
            EntityKind::PrimedTnt(_)
            | EntityKind::Static(_)
            | EntityKind::Projectile(_)
            | EntityKind::AreaEffectCloud(_)
            | EntityKind::Lightning(_)
            | EntityKind::Fangs(_)
            | EntityKind::OminousItemSpawner(_) => TargetKind::Inert,
            EntityKind::Display(_) | EntityKind::Marker => TargetKind::Unpickable,
            EntityKind::Interaction(_) => TargetKind::Interaction,
            // M11a: a mob is a living target.
            EntityKind::Mob(_) => TargetKind::Mob,
            // M11d SK-V: a boat or minecart takes the vehicle damage rules.
            EntityKind::Vehicle(_) => TargetKind::Vehicle,
        };
        Some(Target {
            entity: EntityRef::Stored(id),
            kind,
            bounding_box: entity.bounding_box(),
            block_pos: entity.base.block_pos(),
        })
    }

    /// `getEyePosition()` of a player (crouching lowers the eyes).
    pub(super) fn eye_position(&self, connection: ConnectionId, player: &Player) -> Vec3 {
        let eye = if self.tracking.is_crouching(connection) {
            CROUCHING_EYE_HEIGHT
        } else {
            STANDING_EYE_HEIGHT
        };
        let feet = player.pos();
        Vec3::new(feet.x, feet.y + eye, feet.z)
    }

    /// `isWithinEntityInteractionRange(box, 3.0)`: the squared eye-to-box distance strictly
    /// below `(entity_interaction_range + 3)²`.
    pub(crate) fn within_interaction_range(
        &self,
        connection: ConnectionId,
        player: &Player,
        bounding_box: &Aabb,
    ) -> bool {
        let range = player
            .living()
            .attributes
            .value(names::ENTITY_INTERACTION_RANGE);
        within_interaction(range, self.eye_position(connection, player), bounding_box)
    }

    /// Kicks the player with `reason`.
    fn kick(&mut self, connection: ConnectionId, reason: TextComponent) {
        if let Some(player) = self.players.get_mut(&connection) {
            player.kick(reason);
        }
    }
}

/// `isWithinEntityInteractionRange`'s test: the squared eye-to-box distance strictly below
/// `(range + 3)²`.
fn within_interaction(range: f64, eye: Vec3, bounding_box: &Aabb) -> bool {
    let reach = range + INTERACTION_BUFFER;
    distance_to_box_squared(bounding_box, eye) < reach * reach
}

/// `isWithinAttackRange(stack, box, 3.0)`: the eye-to-box distance between `min − margin − 3`
/// and `max + margin + 3`, with the stack's `attack_range` (its creative reach for a creative
/// player) or `AttackRange.defaultFor(player)` (0, `entity_interaction_range`, no margin).
fn within_attack_range(
    stack: &ItemStack,
    creative: bool,
    entity_range: f64,
    eye: Vec3,
    bounding_box: &Aabb,
) -> bool {
    let (min, max, margin) = match stack.get(ComponentType::ATTACK_RANGE) {
        Some(ComponentValue::AttackRange(range)) if creative => (
            f64::from(range.min_creative_reach),
            f64::from(range.max_creative_reach),
            f64::from(range.hitbox_margin),
        ),
        Some(ComponentValue::AttackRange(range)) => (
            f64::from(range.min_reach),
            f64::from(range.max_reach),
            f64::from(range.hitbox_margin),
        ),
        _ => (0.0, entity_range, 0.0),
    };
    let distance = distance_to_box_squared(bounding_box, eye).sqrt();
    distance >= min - margin - INTERACTION_BUFFER && distance <= max + margin + INTERACTION_BUFFER
}

/// Whether the `minecraft:entity_type` id `type_id` is `name`.
fn is_type(type_id: i32, name: &str) -> bool {
    entity_type_id(name).is_some_and(|id| i32::from(id) == type_id)
}

/// `Entity.blockPosition`: the floored position.
#[allow(
    clippy::cast_possible_truncation,
    reason = "saturating, like Java's `Mth.floor`"
)]
fn block_of(pos: Vec3) -> BlockPos {
    BlockPos::new(
        pos.x.floor() as i32,
        pos.y.floor() as i32,
        pos.z.floor() as i32,
    )
}

/// The `minecraft:sound_event` id of `name`.
fn sound_id(name: &str) -> Option<u32> {
    plank_data::registry::static_registry("minecraft:sound_event")?.id_of(name)
}
