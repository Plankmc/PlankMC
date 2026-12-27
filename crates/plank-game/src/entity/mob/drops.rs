//! Mob drops (M11a design §5 DR): entity loot tables through the random sequences (design
//! D6), equipment drops and the experience (design D7 order).
//!
//! [`capture_death_drops`] is step 1 of Paper's death order: the loot table rolls (its own
//! random sequence, or a fresh random seeded with `DeathLootTableSeed`), then
//! `dropCustomDeathLoot` runs over the equipment slots with the entity random; the items are
//! returned, nothing is spawned. [`experience`] is step 2: the experience draws. The caller
//! (the death sequence) runs the death-sound draws after both.
//!
//! The loot context carries the dying mob, the damage source's causing and direct entities
//! and the last player attacker (`killed_by_player`: the timer within the last 100 ticks and
//! the player itself, found on the server; a conversion drops the identity). Looting
//! reads the attacker's main hand: a stored mob attacker has it in its equipment; a player's
//! main-hand stack is not in the world facts (only its item id), so a caller that knows it
//! passes it to [`capture`], and the game damage paths that hold the player port (the
//! projectiles) fill the killer-weapon scratch from it instead
//! ([`crate::entity::physics::inside::hurt_stored_with_players`]).

use plank_items::components::equippable::EquipmentSlot;
use plank_items::{ComponentType, ComponentValue, ItemStack};
use plank_types::Vec3;

use super::MobCtx;
use super::equipment::{DropChances, Equipment};
use crate::enchant::condition::{EntityFacts, block_containing};
use crate::enchant::location::facts_from_world;
use crate::enchant::{EQUIPMENT_ORDER, prevents_equipment_drop, process_equipment_drop_chance};
use crate::entity::players::NoPlayers;
use crate::entity::{EntityKind, EntityRef};
use crate::inventory::durability::is_damageable;
use crate::living::damage::DamageSource;
use crate::loot::entity::{default_table_id, roll};
use crate::loot::eval::EntityRoll;
use crate::util::java_random::JavaRandom;
use crate::world::BlockWorld;

/// What [`capture`] collected: the drops (loot table first, then the equipment's) and the
/// equipment slots whose item is among them.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DeathDrops {
    /// The stacks, in drop order.
    pub items: Vec<ItemStack>,
    /// The slots dropped (Paper clears them after the death event passes).
    pub cleared: Vec<EquipmentSlot>,
}

/// The species facts the rewards read.
#[derive(Debug, Clone, Copy)]
#[allow(clippy::struct_excessive_bools, reason = "independent species facts")]
struct SpeciesKind {
    monster: bool,
    /// A vanilla `Monster` (by class, not by entity category): its `shouldDropLoot`
    /// ignores age, every other mob's does not.
    monster_class: bool,
    /// `Hoglin.shouldDropExperience`: at any age.
    hoglin: bool,
    animal: bool,
    zombie: bool,
    jockey: bool,
    /// `Tadpole.shouldDropExperience`: never.
    tadpole: bool,
}

/// The facts of the dying mob that the drops read.
struct Dying {
    name: &'static str,
    kind: SpeciesKind,
    baby: bool,
    equipment: Equipment,
    chances: DropChances,
    table: Option<(String, i64)>,
    /// `lastHurtByPlayerMemoryTime > 0`: experience and the equipment gate.
    recent_player: bool,
    /// The player of the kill window, as `(uuid, entity id)`: a zero UUID stands for a
    /// player known by the id.
    hurt_by: Option<(u128, i32)>,
    origin: Vec3,
}

impl Dying {
    fn read(world: &dyn BlockWorld, id: i32) -> Option<Self> {
        let entity = world.context_ref().entities.get(id)?;
        let EntityKind::Mob(mob) = &entity.kind else {
            return None;
        };
        let name = crate::entity::types::type_name(entity.base.type_id)?;
        let monster = mob.species.is_monster()
            || crate::entity::types::info(entity.base.type_id)
                .is_some_and(|info| info.category == plank_data::entities::MobCategory::Monster);
        // A `WaterAnimal`'s reward is an adult animal's (FI: the fish).
        let animal = mob.species.is_ageable()
            || mob.mob.ageable.is_some()
            || super::kinds::fish::is_fish(&mob.species);
        Some(Self {
            name,
            kind: SpeciesKind {
                monster,
                monster_class: mob.species.is_monster(),
                hoglin: matches!(&mob.species, super::species::Species::Hoglin(_)),
                animal,
                zombie: mob.species.zombie().is_some(),
                jockey: matches!(&mob.species, super::species::Species::Chicken(c) if c.jockey),
                tadpole: matches!(&mob.species, super::species::Species::Tadpole(_)),
            },
            baby: mob.is_baby(),
            equipment: mob.mob.equipment.clone(),
            chances: mob.mob.drop_chances,
            table: mob.mob.death_loot_table.clone(),
            recent_player: mob
                .mob
                .last_hurt_by_player
                .is_some_and(|(_, _, time)| time > 0),
            hurt_by: mob
                .mob
                .last_hurt_by_player
                .filter(|&(_, _, time)| time > 0)
                .map(|(uuid, player, _)| (uuid, player)),
            origin: entity.base.pos,
        })
    }

    /// `shouldDropLoot`: a vanilla `Monster` always, any other mob unless it is a baby.
    /// The hoglin is an `Animal` in a monster category, so a baby hoglin drops no loot
    /// (its experience override is separate, in [`Self::should_drop_experience`]).
    const fn should_drop_loot(&self) -> bool {
        self.kind.monster_class || !self.baby
    }

    /// `shouldDropExperience`: a `Monster` and the hoglin always, a tadpole never, any other
    /// mob (a slime too) unless it is a baby.
    const fn should_drop_experience(&self) -> bool {
        !self.kind.tadpole && (self.kind.monster_class || self.kind.hoglin || !self.baby)
    }
}

/// The facts of an entity of the damage source for a loot context: its world facts, a player's
/// main hand from `weapon` (the world facts of a player hold only the item id).
fn source_facts(
    world: &dyn BlockWorld,
    entity: EntityRef,
    weapon: Option<&ItemStack>,
) -> Option<EntityFacts> {
    // A player in another level is still the source's entity.
    let away = match entity {
        EntityRef::Player(player) => world
            .context_ref()
            .away_players
            .iter()
            .find(|p| p.entity_id == player),
        EntityRef::Stored(_) => None,
    };
    let mut facts = match facts_from_world(world, entity) {
        Some(facts) => facts,
        None => away?.facts(),
    };
    if let EntityRef::Player(player) = entity {
        let stack = match weapon {
            Some(weapon) => weapon.clone(),
            None => world
                .players()
                .iter()
                .find(|p| p.entity_id == player)
                .map(|p| ItemStack::new(p.hands[0], 1, plank_items::ComponentPatch::EMPTY))
                .or_else(|| away.map(|p| p.main_hand.clone()))
                .unwrap_or(ItemStack::EMPTY),
        };
        if !stack.is_empty() {
            facts.equipment.push((EquipmentSlot::Mainhand, stack));
        }
    }
    Some(facts)
}

/// The entity facts of a damage source: the causing and the direct entity, the second a
/// copy of the first when they are one.
fn source_entities(
    world: &dyn BlockWorld,
    source: &DamageSource,
    weapon: Option<&ItemStack>,
) -> (Option<EntityFacts>, Option<EntityFacts>) {
    let attacker = source.causing.and_then(|e| source_facts(world, e, weapon));
    let direct = match (source.direct, source.causing) {
        (Some(d), Some(c)) if d == c => attacker.clone(),
        (Some(d), _) => source_facts(world, d, None),
        _ => None,
    };
    (attacker, direct)
}

/// `getLastHurtByPlayer`: the facts and the luck of the kill window's player, in whichever
/// level the player is; `None` when it left the server.
fn last_damage_player(world: &dyn BlockWorld, dying: &Dying) -> Option<(EntityFacts, f32)> {
    let (uuid, id) = dying.hurt_by?;
    // The UUID is 0 until the application fills it in; the entity id names the player then.
    let here = world
        .players()
        .iter()
        .find(|p| {
            if uuid == 0 {
                p.entity_id == id
            } else {
                p.uuid == uuid
            }
        })
        .map(|p| (EntityRef::Player(p.entity_id), p.luck));
    let (entity, luck) = here.or_else(|| {
        world
            .context_ref()
            .away_players
            .iter()
            .find(|p| {
                if uuid == 0 {
                    p.entity_id == id
                } else {
                    p.uuid == uuid
                }
            })
            .map(|p| (EntityRef::Player(p.entity_id), p.luck))
    })?;
    let facts = source_facts(world, entity, None)?;
    Some((facts, luck))
}

/// A further table rolled for the dying mob `victim` (`dropFromLootTable(level, source,
/// false, table)`): the death roll's parameters and the victim's table seed, without a
/// last damage player or its luck.
pub(super) fn roll_for_victim(
    world: &mut dyn BlockWorld,
    table_id: &str,
    victim: i32,
    source: &DamageSource,
) -> Vec<ItemStack> {
    let Some(dying) = Dying::read(world.as_dyn(), victim) else {
        return Vec::new();
    };
    let Some(this) = facts_from_world(world.as_dyn(), EntityRef::Stored(victim)) else {
        return Vec::new();
    };
    let (attacker, direct) = source_entities(world.as_dyn(), source, None);
    let params = EntityRoll {
        this: &this,
        attacker: attacker.as_ref(),
        direct_attacker: direct.as_ref(),
        source: Some(source),
        killed_by_player: false,
        attacking_player: None,
    };
    let seed = dying.table.as_ref().map_or(0, |(_, seed)| *seed);
    let origin = block_containing(dying.origin);
    roll(world, table_id, seed, &params, origin, 0.0)
}

/// The drops of the dying stored mob `id` killed by `source`: the loot table's, then the
/// equipment's (their draws happen here; nothing is spawned). The dropped equipment slots are
/// cleared at once; use [`capture`] to clear them later.
pub fn capture_death_drops(
    world: &mut dyn BlockWorld,
    id: i32,
    source: &DamageSource,
) -> Vec<ItemStack> {
    let drops = capture(world, id, source, None);
    clear_slots(world, id, &drops.cleared);
    drops.items
}

/// Empties `slots` of the mob `id` (the deferred clear of Paper's death order).
pub fn clear_slots(world: &mut dyn BlockWorld, id: i32, slots: &[EquipmentSlot]) {
    if let Some(EntityKind::Mob(mob)) = world.context().entities.get_mut(id).map(|e| &mut e.kind) {
        for slot in slots {
            mob.mob.equipment.set(*slot, ItemStack::EMPTY);
        }
    }
}

/// `dropAllDeathLoot` without spawning (Paper's capture): the loot table's stacks, then
/// `dropCustomDeathLoot`'s equipment. `killer_weapon` is the main-hand stack of the source's
/// causing entity when it is a player and the caller knows it (Looting, Fire Aspect's
/// `smelts_loot` on the direct attacker). The equipment slots are not cleared.
pub fn capture(
    world: &mut dyn BlockWorld,
    id: i32,
    source: &DamageSource,
    killer_weapon: Option<&ItemStack>,
) -> DeathDrops {
    let mut out = DeathDrops::default();
    let Some(dying) = Dying::read(world.as_dyn(), id) else {
        return out;
    };
    if !dying.should_drop_loot() || !world.context_ref().rules.mob_drops {
        return out;
    }
    let Some(this) = facts_from_world(world.as_dyn(), EntityRef::Stored(id)) else {
        return out;
    };
    let (attacker, direct) = source_entities(world.as_dyn(), source, killer_weapon);
    // `lastHurtByPlayerMemoryTime > 0` decides the player's kill for the equipment and the
    // experience. The loot table also needs the player itself (`getLastHurtByPlayer`, from the
    // server's player list): one who left is no killer. The one found, in this level or
    // another, is `attacking_player` and gives the roll its luck.
    let player_killed = dying.recent_player;
    let last_player = last_damage_player(world.as_dyn(), &dying);
    let luck = last_player.as_ref().map_or(0.0, |(_, luck)| *luck);
    let killed_by_player = player_killed && last_player.is_some();

    // The loot table (its own random sequence, or the death seed).
    let (table_id, seed) = match &dying.table {
        Some((table, seed)) => (table.clone(), *seed),
        None => (default_table_id(dying.name), 0),
    };
    let params = EntityRoll {
        this: &this,
        attacker: attacker.as_ref(),
        direct_attacker: direct.as_ref(),
        source: Some(source),
        killed_by_player,
        attacking_player: last_player.as_ref().map(|(facts, _)| facts),
    };
    let origin = block_containing(dying.origin);
    out.items = roll(world, &table_id, seed, &params, origin, luck);

    // `Mob.dropCustomDeathLoot`: the equipment, from the entity random.
    let mut random = std::mem::replace(&mut world.context().entity_random, JavaRandom::new(0));
    for slot in EQUIPMENT_ORDER {
        let stack = dying.equipment.get(slot);
        // Paper's `guaranteedToDropUndamaged`: a fox's mouth item drops as it is, no draw.
        if slot == EquipmentSlot::Mainhand && dying.name == "minecraft:fox" {
            if !stack.is_empty() {
                out.items.push(stack.clone());
                out.cleared.push(slot);
            }
            continue;
        }
        let base_chance = dying.chances.get(slot);
        if base_chance == 0.0 {
            continue;
        }
        let preserved = base_chance > 1.0;
        if stack.is_empty() || prevents_equipment_drop(stack) || !(player_killed || preserved) {
            continue;
        }
        let chance = process_equipment_drop_chance(
            &this,
            attacker.as_ref(),
            direct.as_ref(),
            source,
            base_chance,
            &mut random,
        );
        if random.next_float() >= chance {
            continue;
        }
        let mut dropped = stack.clone();
        if !preserved && is_damageable(&dropped) {
            let max = dropped.max_damage().unwrap_or(0);
            let inner = random.next_int((max - 3).max(1));
            let damage = max - random.next_int(1 + inner);
            dropped.set(ComponentType::DAMAGE, ComponentValue::Int(damage));
        }
        out.items.push(dropped);
        out.cleared.push(slot);
    }
    world.context().entity_random = random;
    // ES: `Enderman.dropCustomDeathLoot`'s carried block, after the equipment.
    super::kinds::enderman::capture_carried_drops(world, id, &mut out.items);
    // M11c1 PG: `Piglin.dropCustomDeathLoot`'s inventory, after the equipment.
    super::kinds::piglin::capture_inventory_drops(world, id, &mut out.items);
    // M11d HA: `AbstractHorse.dropEquipment`'s chest inventory.
    super::kinds::abstract_horse::capture_inventory_drops(world, id, &mut out.items);
    // M11c2 WS: `WitherBoss.dropCustomDeathLoot`'s nether star.
    super::kinds::wither::capture_custom_drops(world.as_dyn(), id, &mut out.items);
    // M11d AL: `Allay.dropEquipment`'s inventory, then its guaranteed main hand.
    super::kinds::allay::capture_drops(world, id, &mut out.items, &mut out.cleared);
    out
}

/// The experience the dying stored mob `id` drops (its draws in design D7's order): zero
/// unless a player hurt it within 100 ticks, it may drop experience and `mob_drops` is on.
pub fn experience(world: &mut dyn BlockWorld, id: i32) -> i32 {
    let Some(dying) = Dying::read(world.as_dyn(), id) else {
        return 0;
    };
    if !dying.recent_player
        || !dying.should_drop_experience()
        || !world.context_ref().rules.mob_drops
    {
        return 0;
    }
    kind_reward(world, id)
}

/// `LivingEntity.getExperienceReward`: the mob's reward, drawn from the entity random, with
/// no player-credit or game-rule gate (a sculk catalyst consumes it when it hears the death).
pub fn experience_reward(world: &mut dyn BlockWorld, id: i32) -> i32 {
    if Dying::read(world.as_dyn(), id).is_none() {
        return 0;
    }
    kind_reward(world, id)
}

/// `getBaseExperienceReward` as the kind of the stored mob `id` has it.
fn kind_reward(world: &mut dyn BlockWorld, id: i32) -> i32 {
    super::kinds::experience_reward(&mut MobCtx {
        world,
        players: &mut NoPlayers,
        id,
    })
}

/// `Mob.shouldDropExperience`: a monster always, any other mob unless it is a baby.
pub fn should_drop_experience(world: &dyn BlockWorld, id: i32) -> bool {
    Dying::read(world, id).is_none_or(|dying| dying.should_drop_experience())
}

/// `getBaseExperienceReward` of the mob `cx` is running for, when its class adds nothing of
/// its own: an animal 1 to 3 (a chicken jockey 10), a `Monster` [`mob_experience_reward`]
/// of 5 (a baby zombie's 5 first becomes 12, `(int) (5 × 2.5)`), any other mob 0.
pub fn base_experience_reward(cx: &mut MobCtx<'_>) -> i32 {
    let Some(dying) = Dying::read(cx.world.as_dyn(), cx.id) else {
        return 0;
    };
    let kind = &dying.kind;
    if kind.animal {
        return if kind.jockey {
            10
        } else if dying.baby {
            0
        } else {
            1 + cx.e().next_int(3)
        };
    }
    if !kind.monster {
        return 0;
    }
    let reward = if kind.zombie && dying.baby { 12 } else { 5 };
    with_equipment_bonus(reward, &dying.equipment, dying.chances, cx.e())
}

/// `Mob.getBaseExperienceReward` for a class whose `xpReward` is `reward`.
pub fn mob_experience_reward(cx: &mut MobCtx<'_>, reward: i32) -> i32 {
    let Some(dying) = Dying::read(cx.world.as_dyn(), cx.id) else {
        return 0;
    };
    with_equipment_bonus(reward, &dying.equipment, dying.chances, cx.e())
}

/// A reward above zero grows by 1 to 3 for each worn item that is not preserved (the saddle
/// aside).
fn with_equipment_bonus(
    mut reward: i32,
    equipment: &Equipment,
    chances: DropChances,
    random: &mut JavaRandom,
) -> i32 {
    if reward <= 0 {
        return reward;
    }
    for slot in EQUIPMENT_ORDER {
        if slot == EquipmentSlot::Saddle {
            continue;
        }
        if !equipment.get(slot).is_empty() && chances.get(slot) <= 1.0 {
            reward += 1 + random.next_int(3);
        }
    }
    reward
}

#[cfg(test)]
mod tests {
    use plank_items::{ItemId, ItemStack};
    use plank_types::Vec3;

    use super::*;
    use crate::entity::EntityKind;
    use crate::loot::random::{RandomSequences, RandomSource, sequence};
    use crate::loot::tests::tool;
    use crate::world::BlockWorld;
    use crate::world::memory::MemoryWorld;
    use crate::world::{AwayPlayer, PlayerFacts};

    const AT: Vec3 = Vec3::new(64.5, 64.0, 64.5);

    fn item(name: &str) -> ItemId {
        plank_mojang::testing::install_registries().expect("official server jar");
        ItemId::from_name(name).unwrap_or_else(|| panic!("no item {name}"))
    }

    fn count_of(items: &[ItemStack], name: &str) -> i32 {
        items
            .iter()
            .filter(|s| s.item() == item(name))
            .map(ItemStack::count)
            .sum()
    }

    fn world(seed: i64) -> MemoryWorld {
        let mut world = MemoryWorld::new();
        world.context().loot_sequences = RandomSequences::new(seed);
        world.add_player(PlayerFacts::standing(1, Vec3::new(60.0, 64.0, 60.0)));
        world
    }

    fn mob(world: &mut MemoryWorld, id: i32) -> &mut super::super::Mob {
        match &mut world.context().entities.get_mut(id).unwrap().kind {
            EntityKind::Mob(mob) => mob,
            _ => panic!("not a mob"),
        }
    }

    /// Marks the mob as hurt by player 1, who is in the level, within the last 100 ticks.
    fn hurt_by_player(world: &mut MemoryWorld, id: i32) {
        world.add_player(crate::world::PlayerFacts::standing(1, AT));
        mob(world, id).mob.last_hurt_by_player = Some((0, 1, 100));
    }

    fn by_player() -> DamageSource {
        let mut source = DamageSource::of("minecraft:player_attack");
        source.causing = Some(EntityRef::Player(1));
        source.direct = Some(EntityRef::Player(1));
        source
    }

    /// The zombie table's draws for a table seed: `rotten_flesh` `uniform(0, 2)` (plus
    /// Looting's `nextFloat`), then the iron-carrot-potato pool's chance and pick.
    fn zombie_mirror(seed: i64, killed: bool, looting: i32) -> (i32, Option<&'static str>) {
        let mut random = sequence(seed, "minecraft:entities/zombie");
        let mut flesh = random.next_int_in_range(0, 2);
        if looting > 0 {
            #[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
            let grown = (looting as f32 * random.next_float() + 0.5).floor() as i32;
            flesh += grown;
        }
        let mut rare = None;
        if killed {
            #[allow(clippy::cast_precision_loss)]
            let chance = if looting > 0 {
                0.035 + 0.01 * (looting - 1) as f32
            } else {
                0.025
            };
            if random.next_float() < chance {
                rare = Some(match random.next_int_bounded(3) {
                    0 => "minecraft:iron_ingot",
                    1 => "minecraft:carrot",
                    _ => "minecraft:potato",
                });
            }
        }
        (flesh, rare)
    }

    fn check_zombie(seed: i64, killed: bool, looting: i32, weapon: Option<&ItemStack>) {
        let mut world = world(seed);
        let id = world.add_mob("minecraft:zombie", AT);
        if killed {
            hurt_by_player(&mut world, id);
        }
        let drops = capture(&mut world, id, &by_player(), weapon);
        let (flesh, rare) = zombie_mirror(seed, killed, looting);
        assert_eq!(
            count_of(&drops.items, "minecraft:rotten_flesh"),
            flesh,
            "seed {seed}"
        );
        let others: Vec<_> = drops
            .items
            .iter()
            .filter(|s| s.item() != item("minecraft:rotten_flesh"))
            .collect();
        assert_eq!(others.len(), usize::from(rare.is_some()), "seed {seed}");
        if let Some(name) = rare {
            assert_eq!(others[0].item(), item(name), "seed {seed}");
        }
    }

    /// D6: a zombie's loot rolls from its own random sequence, in the table's draw order, with
    /// and without a player's kill.
    #[test]
    fn zombie_loot_follows_its_sequence() {
        for seed in 0..40 {
            check_zombie(seed, false, 0, None);
            check_zombie(seed, true, 0, None);
        }
    }

    /// Successive rolls continue one sequence (the table's `random_sequence`).
    #[test]
    fn successive_rolls_continue_the_sequence() {
        let mut world = world(5);
        let first = world.add_mob("minecraft:zombie", AT);
        let second = world.add_mob("minecraft:zombie", AT);
        let a = capture(&mut world, first, &by_player(), None);
        let b = capture(&mut world, second, &by_player(), None);
        let mut random = sequence(5, "minecraft:entities/zombie");
        let n1 = random.next_int_in_range(0, 2);
        let n2 = random.next_int_in_range(0, 2);
        assert_eq!(count_of(&a.items, "minecraft:rotten_flesh"), n1);
        assert_eq!(count_of(&b.items, "minecraft:rotten_flesh"), n2);
    }

    /// A non-zero `DeathLootTableSeed` rolls a fresh random seeded with it, whatever the
    /// sequence did before.
    #[test]
    fn death_loot_table_seed_is_a_fresh_random() {
        let mut world = world(9);
        let id = world.add_mob("minecraft:zombie", AT);
        mob(&mut world, id).mob.death_loot_table =
            Some(("minecraft:entities/zombie".to_owned(), 1234));
        let drops = capture(&mut world, id, &by_player(), None);
        let mut random = crate::loot::random::LegacyRandom::new(1234);
        assert_eq!(
            count_of(&drops.items, "minecraft:rotten_flesh"),
            random.next_int_in_range(0, 2)
        );
        // The zombie's own sequence was not touched.
        let id = world.add_mob("minecraft:zombie", AT);
        let drops = capture(&mut world, id, &by_player(), None);
        assert_eq!(
            count_of(&drops.items, "minecraft:rotten_flesh"),
            sequence(9, "minecraft:entities/zombie").next_int_in_range(0, 2)
        );
    }

    /// Looting on the killer's main hand: `enchanted_count_increase` adds `round(level × u)`
    /// with `u` a `nextFloat`, and the rare chance rises to `0.035 + 0.01 × (level − 1)`.
    #[test]
    fn looting_raises_counts_and_chances() {
        let sword = tool("minecraft:diamond_sword", &[("looting", 3)]);
        for seed in 0..40 {
            check_zombie(seed, true, 3, Some(&sword));
        }
    }

    /// A pillager captain (patrol leader wearing the ominous banner, no raid) drops one
    /// ominous bottle whose amplifier is the pillager sequence's first `uniform(0, 4)` draw;
    /// a patrol leader without the banner, a banner wearer who does not lead, and a captain
    /// in a raid drop none (`type_specific/raider` asks for `is_captain` and no raid).
    #[test]
    fn pillager_captain_drops_the_ominous_bottle() {
        use plank_items::components::equippable::EquipmentSlot as Slot;
        use plank_items::{ComponentType, ComponentValue};

        fn pillager(world: &mut MemoryWorld, leader: bool, banner: bool, raid: Option<i32>) -> i32 {
            let id = world.add_mob("minecraft:pillager", AT);
            let data = mob(world, id);
            let raider = data.species.raider_mut().unwrap();
            raider.patrol_leader = leader;
            raider.raid = raid;
            if banner {
                data.mob.equipment.set(
                    Slot::Head,
                    crate::entity::mob::kinds::illager::ominous_banner(),
                );
                data.mob.drop_chances.set(Slot::Head, 2.0);
            }
            hurt_by_player(world, id);
            id
        }

        for seed in 0..5 {
            let mut world = world(seed);
            let id = pillager(&mut world, true, true, None);
            let drops = capture(&mut world, id, &by_player(), None);
            assert_eq!(
                count_of(&drops.items, "minecraft:ominous_bottle"),
                1,
                "seed {seed}"
            );
            let bottle = drops
                .items
                .iter()
                .find(|s| s.item() == item("minecraft:ominous_bottle"))
                .unwrap();
            let expected = sequence(seed, "minecraft:entities/pillager").next_int_in_range(0, 4);
            assert_eq!(
                bottle.get(ComponentType::OMINOUS_BOTTLE_AMPLIFIER),
                Some(&ComponentValue::Int(expected)),
                "seed {seed}"
            );
        }
        for (leader, banner, raid) in [
            (false, true, None),
            (true, false, None),
            (true, true, Some(1)),
        ] {
            let mut world = world(0);
            let id = pillager(&mut world, leader, banner, raid);
            let drops = capture(&mut world, id, &by_player(), None);
            assert_eq!(
                count_of(&drops.items, "minecraft:ominous_bottle"),
                0,
                "leader {leader} banner {banner} raid {raid:?}"
            );
        }
    }

    /// The `vehicle` sub-predicate reads the mount: a baby zombie on a chicken (a chicken
    /// jockey) killed by a player drops the lava chicken disc, a zombie on a zombie horse
    /// rolls its red mushrooms and a husk on a camel husk its rabbit feet, each drawing
    /// from the table's sequence in pool order; unmounted riders draw nothing for them.
    #[test]
    fn vehicle_loot_follows_the_mount() {
        fn mount(world: &mut MemoryWorld, rider: i32, vehicle: i32) {
            assert!(crate::entity::mount::mount(world, rider, vehicle));
        }

        // The disc: always, for a baby jockey killed by a player; never for an adult.
        for baby in [true, false] {
            let mut world = world(3);
            let chicken = world.add_mob("minecraft:chicken", AT);
            let zombie = world.add_mob("minecraft:zombie", AT);
            if baby
                && let super::super::species::Species::Zombie(data) =
                    &mut mob(&mut world, zombie).species
            {
                data.baby = true;
            }
            mount(&mut world, zombie, chicken);
            hurt_by_player(&mut world, zombie);
            let drops = capture(&mut world, zombie, &by_player(), None);
            assert_eq!(
                count_of(&drops.items, "minecraft:music_disc_lava_chicken"),
                i32::from(baby),
                "baby {baby}"
            );
        }

        // The zombie horse's mushrooms: flesh `uniform(0, 2)`, then mushrooms
        // `uniform(0, 1)`, then the rare pool's chance and pick.
        for seed in 0..30 {
            let mut world = world(seed);
            let horse = world.add_mob("minecraft:zombie_horse", AT);
            let zombie = world.add_mob("minecraft:zombie", AT);
            mount(&mut world, zombie, horse);
            hurt_by_player(&mut world, zombie);
            let drops = capture(&mut world, zombie, &by_player(), None);
            let mut random = sequence(seed, "minecraft:entities/zombie");
            assert_eq!(
                count_of(&drops.items, "minecraft:rotten_flesh"),
                random.next_int_in_range(0, 2),
                "seed {seed}"
            );
            assert_eq!(
                count_of(&drops.items, "minecraft:red_mushroom"),
                random.next_int_in_range(0, 1),
                "seed {seed}"
            );
            let rare = random.next_float() < 0.025;
            if rare {
                random.next_int_bounded(3);
            }
        }

        // The camel husk's rabbit feet, in the husk table's pool order.
        for seed in 0..30 {
            let mut world = world(seed);
            let camel = world.add_mob("minecraft:camel_husk", AT);
            let husk = world.add_mob("minecraft:husk", AT);
            mount(&mut world, husk, camel);
            hurt_by_player(&mut world, husk);
            let drops = capture(&mut world, husk, &by_player(), None);
            let mut random = sequence(seed, "minecraft:entities/husk");
            assert_eq!(
                count_of(&drops.items, "minecraft:rotten_flesh"),
                random.next_int_in_range(0, 2),
                "seed {seed}"
            );
            assert_eq!(
                count_of(&drops.items, "minecraft:rabbit_foot"),
                random.next_int_in_range(0, 1),
                "seed {seed}"
            );
        }

        // Unmounted: no mushrooms and no feet on any seed.
        for seed in 0..10 {
            {
                let mut world = world(seed);
                let zombie = world.add_mob("minecraft:zombie", AT);
                hurt_by_player(&mut world, zombie);
                let drops = capture(&mut world, zombie, &by_player(), None);
                assert_eq!(count_of(&drops.items, "minecraft:red_mushroom"), 0);
            }
            {
                let mut world = world(seed);
                let husk = world.add_mob("minecraft:husk", AT);
                hurt_by_player(&mut world, husk);
                let drops = capture(&mut world, husk, &by_player(), None);
                assert_eq!(count_of(&drops.items, "minecraft:rabbit_foot"), 0);
            }
        }
    }

    /// A baby hoglin drops no loot and does not advance the hoglin sequence (a hoglin is an
    /// `Animal` in a monster category: `shouldDropLoot` is `!isBaby` outside the vanilla
    /// `Monster` class), while its experience still follows the hoglin override (3 for a
    /// baby, 5 for an adult); the next adult rolls the sequence's first draw.
    #[test]
    fn baby_hoglin_drops_no_loot() {
        let mut world = world(4);
        let baby = world.add_mob("minecraft:hoglin", AT);
        if let Some(ageable) = &mut mob(&mut world, baby).mob.ageable {
            ageable.age = -24000;
        }
        hurt_by_player(&mut world, baby);
        assert!(
            capture(&mut world, baby, &by_player(), None)
                .items
                .is_empty(),
            "a baby hoglin drops nothing"
        );
        assert_eq!(
            experience(&mut world, baby),
            3,
            "a baby hoglin's experience"
        );

        let adult = world.add_mob("minecraft:hoglin", AT);
        hurt_by_player(&mut world, adult);
        let drops = capture(&mut world, adult, &by_player(), None);
        let expected = sequence(4, "minecraft:entities/hoglin").next_int_in_range(2, 4);
        assert_eq!(
            count_of(&drops.items, "minecraft:porkchop"),
            expected,
            "the baby's death drew nothing from the sequence"
        );
        assert_eq!(experience(&mut world, adult), 5);
    }

    /// A slime is no `Monster`: a baby one drops neither loot nor experience.
    #[test]
    fn a_baby_slime_drops_nothing() {
        let mut world = world(3);
        let slime = world.add_mob("minecraft:slime", AT);
        if let Some(ageable) = &mut mob(&mut world, slime).mob.ageable {
            ageable.age = -24000;
        }
        hurt_by_player(&mut world, slime);
        assert!(mob(&mut world, slime).is_baby());
        assert!(
            capture(&mut world, slime, &by_player(), None)
                .items
                .is_empty()
        );
        assert_eq!(experience(&mut world, slime), 0);
    }

    /// An adult cow drops leather and beef; a burning one drops cooked beef (`furnace_smelt`);
    /// a baby drops nothing and gives no experience.
    #[test]
    fn cow_loot_smelts_on_fire_and_babies_drop_nothing() {
        let mut world = world(3);
        let cow = world.add_mob("minecraft:cow", AT);
        let raw = capture(&mut world, cow, &by_player(), None);
        assert!(count_of(&raw.items, "minecraft:beef") >= 1);
        assert_eq!(count_of(&raw.items, "minecraft:cooked_beef"), 0);

        let burning = world.add_mob("minecraft:cow", AT);
        world
            .context()
            .entities
            .get_mut(burning)
            .unwrap()
            .base
            .remaining_fire_ticks = 40;
        let cooked = capture(&mut world, burning, &by_player(), None);
        assert!(count_of(&cooked.items, "minecraft:cooked_beef") >= 1);
        assert_eq!(count_of(&cooked.items, "minecraft:beef"), 0);

        let baby = world.add_mob("minecraft:cow", AT);
        if let Some(ageable) = &mut mob(&mut world, baby).mob.ageable {
            ageable.age = -24000;
        }
        assert!(
            capture(&mut world, baby, &by_player(), None)
                .items
                .is_empty()
        );
        hurt_by_player(&mut world, baby);
        assert_eq!(experience(&mut world, baby), 0);
    }

    /// The armadillo has a table without pools: nothing drops.
    #[test]
    fn armadillo_table_is_empty() {
        let mut world = world(1);
        let id = world.add_mob("minecraft:armadillo", AT);
        assert!(capture(&mut world, id, &by_player(), None).items.is_empty());
    }

    /// `mob_drops` off: no loot, no experience.
    #[test]
    fn mob_drops_gamerule_off() {
        let mut world = world(1);
        world.context().rules.mob_drops = false;
        let id = world.add_mob("minecraft:zombie", AT);
        hurt_by_player(&mut world, id);
        assert!(capture(&mut world, id, &by_player(), None).items.is_empty());
        assert_eq!(experience(&mut world, id), 0);
    }

    /// Equipment: a plain slot drops only for a player's kill and `nextFloat < chance`,
    /// damaged by `max − nextInt(1 + nextInt(...))`; a preserved slot (chance above 1) always
    /// drops, undamaged, and the slot clears.
    #[test]
    fn equipment_drops() {
        let bow = ItemStack::of(item("minecraft:bow"), 1);
        for seed in 0..30 {
            let mut world = world(0);
            let id = world.add_mob("minecraft:skeleton", AT);
            mob(&mut world, id)
                .mob
                .equipment
                .set(EquipmentSlot::Mainhand, bow.clone());
            // No player hit: a plain slot never drops and draws nothing.
            world.seed_randoms(seed, 0, 0);
            let peaceful = capture(&mut world, id, &DamageSource::of("minecraft:generic"), None);
            assert_eq!(count_of(&peaceful.items, "minecraft:bow"), 0);
            assert_eq!(
                world.context().entity_random.next_long(),
                JavaRandom::new(seed).next_long(),
                "no draw"
            );

            world.seed_randoms(seed, 0, 0);
            hurt_by_player(&mut world, id);
            let drops = capture(&mut world, id, &by_player(), None);
            let mut mirror = JavaRandom::new(seed);
            let dropped = mirror.next_float() < 0.085;
            assert_eq!(
                count_of(&drops.items, "minecraft:bow"),
                i32::from(dropped),
                "{seed}"
            );
            if dropped {
                let max = bow.max_damage().unwrap();
                let inner = mirror.next_int((max - 3).max(1));
                let damage = max - mirror.next_int(1 + inner);
                let stack = drops
                    .items
                    .iter()
                    .find(|s| s.item() == item("minecraft:bow"))
                    .unwrap();
                assert_eq!(stack.damage(), damage);
                assert_eq!(drops.cleared, vec![EquipmentSlot::Mainhand]);
            }
        }
        let mut world = world(0);
        let id = world.add_mob("minecraft:skeleton", AT);
        mob(&mut world, id)
            .mob
            .equipment
            .set(EquipmentSlot::Mainhand, bow.clone());
        mob(&mut world, id)
            .mob
            .drop_chances
            .set(EquipmentSlot::Mainhand, 2.0);
        let items = capture_death_drops(&mut world, id, &DamageSource::of("minecraft:generic"));
        let stack = items
            .iter()
            .find(|s| s.item() == item("minecraft:bow"))
            .unwrap();
        assert_eq!(stack.damage(), 0);
        assert!(
            mob(&mut world, id)
                .mob
                .equipment
                .get(EquipmentSlot::Mainhand)
                .is_empty()
        );
    }

    /// Looting adds 1% per level to the equipment chance for a player's kill.
    #[test]
    fn looting_raises_the_equipment_chance() {
        let sword = tool("minecraft:diamond_sword", &[("looting", 3)]);
        let mut world = world(0);
        let id = world.add_mob("minecraft:skeleton", AT);
        let facts = source_facts(world.as_dyn(), EntityRef::Player(1), Some(&sword)).unwrap();
        let this = facts_from_world(world.as_dyn(), EntityRef::Stored(id)).unwrap();
        let mut random = JavaRandom::new(1);
        let chance = process_equipment_drop_chance(
            &this,
            Some(&facts),
            Some(&facts),
            &by_player(),
            0.085,
            &mut random,
        );
        assert!((chance - 0.115).abs() < 1e-6, "{chance}");
    }

    /// M2.6: a baby zombie gives 12, an adult 5, plus 1 to 3 per worn item; an animal 1 to 3;
    /// no experience without a recent player hit.
    #[test]
    fn experience_amounts() {
        let mut world = world(0);
        let zombie = world.add_mob("minecraft:zombie", AT);
        assert_eq!(experience(&mut world, zombie), 0, "no player hit");
        hurt_by_player(&mut world, zombie);
        assert_eq!(experience(&mut world, zombie), 5);

        let helmet = ItemStack::of(item("minecraft:iron_helmet"), 1);
        mob(&mut world, zombie)
            .mob
            .equipment
            .set(EquipmentSlot::Head, helmet);
        world.seed_randoms(8, 0, 0);
        let mut mirror = JavaRandom::new(8);
        assert_eq!(experience(&mut world, zombie), 5 + 1 + mirror.next_int(3));
        // A preserved item counts for nothing.
        mob(&mut world, zombie)
            .mob
            .drop_chances
            .set(EquipmentSlot::Head, 2.0);
        assert_eq!(experience(&mut world, zombie), 5);

        let baby = world.add_mob("minecraft:zombie", AT);
        if let super::super::species::Species::Zombie(data) = &mut mob(&mut world, baby).species {
            data.baby = true;
        }
        hurt_by_player(&mut world, baby);
        assert_eq!(experience(&mut world, baby), 12);

        let cow = world.add_mob("minecraft:cow", AT);
        hurt_by_player(&mut world, cow);
        world.seed_randoms(2, 0, 0);
        let mut mirror = JavaRandom::new(2);
        assert_eq!(experience(&mut world, cow), 1 + mirror.next_int(3));

        let jockey = world.add_mob("minecraft:chicken", AT);
        if let super::super::species::Species::Chicken(data) = &mut mob(&mut world, jockey).species
        {
            data.jockey = true;
        }
        hurt_by_player(&mut world, jockey);
        assert_eq!(experience(&mut world, jockey), 10);
    }

    /// `ConversionType.SINGLE.convert` carries only `lastHurtByPlayerMemoryTime`, not
    /// the player: a skeleton hit by a player just before it turns into a stray still
    /// drops experience when the stray dies inside the credit window, but the loot
    /// table's `killed_by_player` pool (the stray's tipped arrow) does not roll,
    /// because no `LAST_DAMAGE_PLAYER` parameter is set.
    #[test]
    fn conversion_keeps_the_player_damage_credit_for_experience() {
        let mut world = world(0);
        let skeleton = world.add_mob("minecraft:skeleton", AT);
        hurt_by_player(&mut world, skeleton);
        let stray_type = crate::entity::types::type_id("minecraft:stray").unwrap();
        let mut players = crate::entity::players::NoPlayers;
        let stray = {
            let mut cx = super::super::MobCtx {
                world: &mut world,
                players: &mut players,
                id: skeleton,
            };
            super::super::convert::convert_to_with(
                &mut cx,
                stray_type,
                crate::hooks::TransformReason::Frozen,
                super::super::convert::ConversionParams::single(true, true),
                |_, _| {},
            )
            .expect("the stray")
        };
        assert_eq!(
            mob(&mut world, stray).mob.last_hurt_by_player,
            Some((0, -1, 100)),
            "the timer carried over without the attacker's identity"
        );
        assert_eq!(
            experience(&mut world, stray),
            5,
            "the stray drops experience"
        );
        let drops = capture(&mut world, stray, &by_player(), None);
        assert_eq!(
            count_of(&drops.items, "minecraft:tipped_arrow"),
            0,
            "no killed_by_player loot without the attacker identity"
        );
    }

    /// `resolvePlayerResponsibleForDamage`: a tame wolf's owner (player 1, UUID 1) is
    /// remembered for 100 ticks, so the victim drops experience; a wolf that is not tame,
    /// or tame with no owner reference, clears the memory.
    #[test]
    fn wolf_hurt_credits_the_owner() {
        fn tame_wolf(world: &mut MemoryWorld, owner: Option<u128>, tame: bool) -> i32 {
            let wolf = world.add_mob("minecraft:wolf", AT);
            if let super::super::species::Species::Wolf(data) = &mut mob(world, wolf).species {
                data.tame.set_owner(owner);
                data.tame.tame = tame;
            }
            wolf
        }
        fn wolf_source(wolf: i32) -> DamageSource {
            let mut source = DamageSource::of("minecraft:mob_attack");
            source.causing = Some(EntityRef::Stored(wolf));
            source.direct = Some(EntityRef::Stored(wolf));
            source
        }
        // Tame with owner: credit.
        let mut w = world(0);
        let wolf = tame_wolf(&mut w, Some(1), true);
        let zombie = w.add_mob("minecraft:zombie", AT);
        assert!(
            crate::entity::mob::living::hurt_stored(&mut w, zombie, &wolf_source(wolf), 1.0).hurt
        );
        assert_eq!(
            mob(&mut w, zombie).mob.last_hurt_by_player,
            Some((1, 1, 100))
        );
        assert_eq!(experience(&mut w, zombie), 5);
        // Not tame: no credit (and an existing memory stands).
        let mut w = world(0);
        let wolf = tame_wolf(&mut w, Some(1), false);
        let zombie = w.add_mob("minecraft:zombie", AT);
        mob(&mut w, zombie).mob.last_hurt_by_player = Some((1, 1, 50));
        assert!(
            crate::entity::mob::living::hurt_stored(&mut w, zombie, &wolf_source(wolf), 1.0).hurt
        );
        assert_eq!(
            mob(&mut w, zombie).mob.last_hurt_by_player,
            Some((1, 1, 50))
        );
        // Tame but no owner reference: the memory is cleared.
        let mut w = world(0);
        let wolf = tame_wolf(&mut w, None, true);
        let zombie = w.add_mob("minecraft:zombie", AT);
        mob(&mut w, zombie).mob.last_hurt_by_player = Some((1, 1, 50));
        assert!(
            crate::entity::mob::living::hurt_stored(&mut w, zombie, &wolf_source(wolf), 1.0).hurt
        );
        assert_eq!(mob(&mut w, zombie).mob.last_hurt_by_player, None);
        assert_eq!(experience(&mut w, zombie), 0);
    }

    /// CU: the `cube_mob` size predicate. A magma cube of size 2 or more can drop magma cream
    /// (a player's kill), a tiny one never does; a slime drops slimeballs only at size 1.
    #[test]
    fn cube_loot_follows_the_size() {
        let mut cream = (0, 0);
        let mut balls = (0, 0);
        for seed in 0..60 {
            for (size, slot) in [(1, 0), (4, 1)] {
                let mut w = world(seed);
                let id = w.add_mob("minecraft:magma_cube", AT);
                crate::entity::mob::kinds::slime::set_size(mob(&mut w, id), size, true);
                hurt_by_player(&mut w, id);
                let drops = capture(&mut w, id, &by_player(), None);
                let n = count_of(&drops.items, "minecraft:magma_cream");
                if slot == 0 {
                    cream.0 += n;
                } else {
                    cream.1 += n;
                }
                let mut w = world(seed);
                let id = w.add_mob("minecraft:slime", AT);
                crate::entity::mob::kinds::slime::set_size(mob(&mut w, id), size, true);
                hurt_by_player(&mut w, id);
                let drops = capture(&mut w, id, &by_player(), None);
                let n = count_of(&drops.items, "minecraft:slime_ball");
                if slot == 0 {
                    balls.0 += n;
                } else {
                    balls.1 += n;
                }
            }
        }
        assert_eq!(cream.0, 0, "no cream from a tiny magma cube");
        assert!(cream.1 > 0, "a big one drops cream");
        assert!(balls.0 > 0, "a tiny slime drops slimeballs");
        assert_eq!(balls.1, 0, "no slimeballs from a big slime");
    }

    /// Every entity and gift table decodes (unsupported species predicates never match).
    #[test]
    fn every_entity_table_decodes() {
        plank_mojang::testing::install_registries().expect("official server jar");
        let tables = crate::loot::entity::entity_tables();
        assert!(tables.errors().is_empty(), "{:?}", tables.errors());
        assert!(tables.len() >= 112, "{}", tables.len());
        assert!(crate::loot::entity::entity_table("minecraft:gameplay/chicken_lay").is_some());
        assert!(crate::loot::entity::entity_table("minecraft:brush/armadillo").is_some());
    }

    /// `LivingEntity.dropFromLootTable`: the roll has the luck of the last damage player.
    /// With luck 5 the fishing table (junk weight 10, quality -2) gives only fish to a
    /// mob that is not a hook in open water.
    #[test]
    fn death_loot_rolls_with_the_luck_of_the_last_damage_player() {
        let mut world = world(3);
        let mut lucky = PlayerFacts::standing(2, Vec3::new(60.0, 64.0, 60.0));
        lucky.luck = 5.0;
        world.add_player(lucky);
        let fishes = plank_data::tags::registry_tag("minecraft:item", "minecraft:fishes")
            .expect("the fishes tag");
        for index in 1..=60_i64 {
            // Spread seeds: neighbouring ones give nearly the same first draw.
            let seed = index * 1_000_003_000_007;
            let id = world.add_mob("minecraft:zombie", AT);
            let state = &mut mob(&mut world, id).mob;
            state.death_loot_table = Some(("minecraft:gameplay/fishing".to_owned(), seed));
            state.last_hurt_by_player = Some((0, 2, 100));
            let drops = capture(&mut world, id, &DamageSource::of("minecraft:fall"), None);
            assert!(!drops.items.is_empty(), "seed {seed}");
            for stack in &drops.items {
                assert!(
                    fishes.contains(u32::from(stack.item().raw())),
                    "seed {seed}: {}",
                    stack.item().name()
                );
            }
        }
    }

    /// `dropFromLootTable` passes `killed_by_player` only with a `getLastHurtByPlayer` on the
    /// server: a player who left gives a blaze no rod, one in another level does.
    #[test]
    fn a_player_who_left_the_server_is_no_killer() {
        // The stored UUID, and the 0 the application has not filled in yet.
        let rods = |online: bool, stored: u128| {
            (0..40)
                .map(|seed| {
                    let mut world = world(seed);
                    let id = world.add_mob("minecraft:blaze", AT);
                    mob(&mut world, id).mob.last_hurt_by_player = Some((stored, 9, 100));
                    if online {
                        world.context().away_players = vec![away(9, 7, 0.0, None)];
                    }
                    let drops = capture(&mut world, id, &DamageSource::of("minecraft:fall"), None);
                    count_of(&drops.items, "minecraft:blaze_rod")
                })
                .sum::<i32>()
        };
        assert_eq!(rods(false, 7), 0);
        assert!(rods(true, 7) > 0);
        assert!(rods(true, 0) > 0);
    }

    /// A player in another level: entity id `id`, at `AT`, with `main_hand`.
    fn away(id: i32, uuid: u128, luck: f32, main_hand: Option<ItemStack>) -> AwayPlayer {
        AwayPlayer {
            uuid,
            entity_id: id,
            luck,
            feet: AT,
            half_width: 0.3,
            height: 1.8,
            on_ground: true,
            sneaking: false,
            creative_flying: false,
            game_mode: plank_types::GameMode::Survival,
            input: crate::entity::riding::RideInput::default(),
            main_hand: main_hand.unwrap_or(ItemStack::EMPTY),
        }
    }

    /// The luck, the entity and the Looting of a killer in another level count as those of
    /// one here (`getLastHurtByPlayer` and the source's entity are found in any level).
    #[test]
    fn a_killer_in_another_level_gives_its_luck_and_looting() {
        let sword = tool("minecraft:diamond_sword", &[("looting", 3)]);
        for seed in 0..20 {
            let mut world = world(seed);
            world.context().away_players = vec![away(2, 7, 5.0, Some(sword.clone()))];
            let id = world.add_mob("minecraft:zombie", AT);
            mob(&mut world, id).mob.last_hurt_by_player = Some((7, 2, 100));
            let (facts, luck) = {
                let dying = Dying::read(world.as_dyn(), id).expect("a mob");
                last_damage_player(world.as_dyn(), &dying).expect("the killer")
            };
            assert_eq!(luck.to_bits(), 5.0_f32.to_bits());
            assert_eq!(facts.pos, AT);
            let mut source = DamageSource::of("minecraft:player_attack");
            source.causing = Some(EntityRef::Player(2));
            source.direct = Some(EntityRef::Player(2));
            let drops = capture(&mut world, id, &source, None);
            let (flesh, rare) = zombie_mirror(seed, true, 3);
            assert_eq!(
                count_of(&drops.items, "minecraft:rotten_flesh"),
                flesh,
                "{seed}"
            );
            if let Some(rare) = rare {
                assert_eq!(count_of(&drops.items, rare), 1, "{seed}");
            }
        }
    }

    /// A chested donkey, mule, llama or trader llama drops the chest it wears after its cargo;
    /// one without a chest drops none.
    #[test]
    fn a_chested_animal_drops_its_chest() {
        use super::super::species::Species;
        for name in ["donkey", "mule", "llama", "trader_llama"] {
            for chested in [true, false] {
                let mut world = world(0);
                let id = world.add_mob(&format!("minecraft:{name}"), AT);
                match &mut mob(&mut world, id).species {
                    Species::Donkey(data) => data.chest.chested = chested,
                    Species::Mule(data) => data.chest.chested = chested,
                    Species::Llama(data) => data.chested = chested,
                    Species::TraderLlama(data) => data.llama.chested = chested,
                    _ => panic!("{name}"),
                }
                hurt_by_player(&mut world, id);
                let drops = capture(&mut world, id, &by_player(), None);
                assert_eq!(
                    count_of(&drops.items, "minecraft:chest"),
                    i32::from(chested),
                    "{name} chested {chested}"
                );
            }
        }
    }

    /// An inclusive range of experience points.
    type Points = (i32, i32);

    /// What each mob of either release gives a player that kills it, grown and as a baby
    /// (`None`: the kind has no baby), from the official classes' `xpReward`,
    /// `getBaseExperienceReward` and `shouldDropExperience`.
    const EXPERIENCE: &[(&str, Points, Option<Points>)] = &[
        ("allay", (0, 0), None),
        ("armadillo", (1, 3), Some((0, 0))),
        ("axolotl", (1, 3), Some((0, 0))),
        ("bat", (0, 0), None),
        ("bee", (1, 3), Some((0, 0))),
        ("blaze", (10, 10), None),
        ("bogged", (5, 5), None),
        ("breeze", (10, 10), None),
        ("camel", (1, 3), Some((0, 0))),
        ("camel_husk", (1, 3), None),
        ("cat", (1, 3), Some((0, 0))),
        ("cave_spider", (5, 5), None),
        ("chicken", (1, 3), Some((0, 0))),
        ("cod", (1, 3), None),
        ("copper_golem", (0, 0), None),
        ("cow", (1, 3), Some((0, 0))),
        ("creaking", (0, 0), None),
        ("creeper", (5, 5), None),
        ("dolphin", (1, 3), Some((0, 0))),
        ("donkey", (1, 3), Some((0, 0))),
        ("drowned", (5, 5), Some((12, 12))),
        ("elder_guardian", (10, 10), None),
        ("ender_dragon", (0, 0), None),
        ("enderman", (5, 5), None),
        ("endermite", (3, 3), None),
        ("evoker", (10, 10), None),
        ("fox", (1, 3), Some((0, 0))),
        ("frog", (1, 3), None),
        ("frostbite", (5, 5), Some((12, 12))),
        ("ghast", (5, 5), None),
        ("giant", (5, 5), None),
        ("glow_squid", (1, 3), Some((0, 0))),
        ("goat", (1, 3), Some((0, 0))),
        ("guardian", (10, 10), None),
        ("happy_ghast", (1, 3), Some((0, 0))),
        ("hoglin", (5, 5), Some((3, 3))),
        ("horse", (1, 3), Some((0, 0))),
        ("husk", (5, 5), Some((12, 12))),
        ("illusioner", (5, 5), None),
        ("iron_golem", (0, 0), None),
        ("llama", (1, 3), Some((0, 0))),
        ("magma_cube", (1, 1), None),
        ("mooshroom", (1, 3), Some((0, 0))),
        ("mule", (1, 3), Some((0, 0))),
        ("nautilus", (1, 3), Some((0, 0))),
        ("ocelot", (1, 3), Some((0, 0))),
        ("panda", (1, 3), Some((0, 0))),
        ("parched", (5, 5), None),
        ("parrot", (1, 3), None),
        ("phantom", (5, 5), None),
        ("pig", (1, 3), Some((0, 0))),
        ("piglin", (5, 5), Some((5, 5))),
        ("piglin_brute", (20, 20), None),
        ("pillager", (5, 5), None),
        ("polar_bear", (1, 3), Some((0, 0))),
        ("pufferfish", (1, 3), None),
        ("rabbit", (1, 3), Some((0, 0))),
        ("ravager", (20, 20), None),
        ("salmon", (1, 3), None),
        ("sheep", (1, 3), Some((0, 0))),
        ("shulker", (5, 5), None),
        ("silverfish", (5, 5), None),
        ("skeleton", (5, 5), None),
        ("skeleton_horse", (1, 3), Some((0, 0))),
        ("slime", (1, 1), Some((0, 0))),
        ("sniffer", (1, 3), Some((0, 0))),
        ("snow_golem", (0, 0), None),
        ("spider", (5, 5), None),
        ("squid", (1, 3), Some((0, 0))),
        ("stray", (5, 5), None),
        ("strider", (1, 3), Some((0, 0))),
        ("sulfur_cube", (1, 2), Some((0, 0))),
        ("tadpole", (0, 0), Some((0, 0))),
        ("trader_llama", (1, 3), Some((0, 0))),
        ("tropical_fish", (1, 3), None),
        ("turtle", (1, 3), Some((0, 0))),
        ("vex", (3, 3), None),
        ("villager", (0, 0), Some((0, 0))),
        ("vindicator", (5, 5), None),
        ("wandering_trader", (0, 0), Some((0, 0))),
        ("warden", (5, 5), None),
        ("witch", (5, 5), None),
        ("wither", (50, 50), None),
        ("wither_skeleton", (5, 5), None),
        ("wolf", (1, 3), Some((0, 0))),
        ("zoglin", (5, 5), Some((5, 5))),
        ("zombie", (5, 5), Some((12, 12))),
        ("zombie_horse", (1, 3), Some((0, 0))),
        ("zombie_nautilus", (1, 3), None),
        ("zombie_villager", (5, 5), Some((12, 12))),
        ("zombified_piglin", (5, 5), Some((12, 12))),
    ];

    /// The lowest and highest of many experience draws of the mob `id`.
    fn points(world: &mut MemoryWorld, id: i32) -> Points {
        let draws: Vec<i32> = (0..60).map(|_| experience(world, id)).collect();
        let low = draws.iter().copied().min().unwrap_or_default();
        let high = draws.iter().copied().max().unwrap_or_default();
        (low, high)
    }

    /// Makes the mob a baby where its kind has one.
    fn make_baby(mob: &mut super::super::Mob) -> bool {
        use super::super::species::Species;
        if let Some(zombie) = mob.species.zombie_mut() {
            zombie.baby = true;
            return true;
        }
        let can = mob.species.can_be_a_baby();
        match &mut mob.species {
            Species::Zoglin(data) => data.baby = true,
            Species::Piglin(data) => data.baby = true,
            _ => match &mut mob.mob.ageable {
                Some(ageable) if can => ageable.age = -24_000,
                _ => return false,
            },
        }
        true
    }

    /// Every entity type of the registry that is a mob has its own experience, in both
    /// releases; a new type fails until it is listed.
    #[test]
    fn every_mob_gives_its_own_experience() {
        use super::super::species::Species;
        plank_mojang::testing::install_registries().expect("official server jar");
        let mut wrong = Vec::new();
        for version in [
            plank_data::GameVersion::V26_3,
            plank_data::GameVersion::V26_4,
        ] {
            plank_data::game_data::with_version(version, || {
                let mut seen = 0;
                for ty in 0.. {
                    let Some(name) = crate::entity::types::type_name(ty) else {
                        break;
                    };
                    let short = name.trim_start_matches("minecraft:");
                    if Species::for_type(ty) == Species::Generic {
                        let living = crate::entity::types::info(ty).is_some_and(|t| t.living);
                        assert!(
                            !living || ["armor_stand", "mannequin", "player"].contains(&short),
                            "{name} is not listed"
                        );
                        continue;
                    }
                    let Some(&(_, grown, baby)) =
                        EXPERIENCE.iter().find(|(listed, ..)| *listed == short)
                    else {
                        panic!("{name} is not listed");
                    };
                    seen += 1;
                    let mut world = world(1);
                    let id = world.add_mob(name, AT);
                    hurt_by_player(&mut world, id);
                    let got = points(&mut world, id);
                    if got != grown {
                        wrong.push(format!("{version:?} {short}: {got:?}, not {grown:?}"));
                    }
                    let young = make_baby(mob(&mut world, id)).then(|| points(&mut world, id));
                    if young != baby {
                        wrong.push(format!("{version:?} baby {short}: {young:?}, not {baby:?}"));
                    }
                }
                assert_eq!(seen, EXPERIENCE.len(), "{version:?}: a listed type is gone");
            });
        }
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    }

    /// Worn items that may drop add 1 to 3 each, for a mob whose own reward is above zero;
    /// the cubes' reward is their size.
    #[test]
    fn equipment_and_size_change_the_experience() {
        use super::super::species::Species;
        let sword = ItemStack::of(item("minecraft:iron_sword"), 1);
        for (name, expected) in [
            ("skeleton", (6, 8)),
            ("blaze", (11, 13)),
            ("breeze", (11, 13)),
            ("warden", (6, 8)),
            ("piglin_brute", (21, 23)),
            ("evoker", (11, 13)),
            ("vex", (4, 6)),
            ("creaking", (0, 0)),
            ("piglin", (5, 5)),
            ("cow", (1, 3)),
        ] {
            let mut world = world(1);
            let id = world.add_mob(&format!("minecraft:{name}"), AT);
            hurt_by_player(&mut world, id);
            let equipment = &mut mob(&mut world, id).mob.equipment;
            for slot in EQUIPMENT_ORDER {
                equipment.set(slot, ItemStack::EMPTY);
            }
            equipment.set(EquipmentSlot::Mainhand, sword.clone());
            assert_eq!(points(&mut world, id), expected, "{name}");
        }
        for (name, size) in [("slime", 4), ("magma_cube", 2)] {
            let mut world = world(1);
            let id = world.add_mob(&format!("minecraft:{name}"), AT);
            hurt_by_player(&mut world, id);
            match &mut mob(&mut world, id).species {
                Species::Slime(data) => data.size = size,
                Species::MagmaCube(data) => data.cube.size = size,
                _ => panic!("{name}"),
            }
            assert_eq!(points(&mut world, id), (size, size), "{name}");
        }
    }

    /// A sculk catalyst asks for the reward with no player's credit: a tadpole has one, of an
    /// ordinary water animal, but never drops it.
    #[test]
    fn a_tadpole_has_a_reward_it_never_drops() {
        let mut world = world(1);
        let id = world.add_mob("minecraft:tadpole", AT);
        assert!((1..=3).contains(&experience_reward(&mut world, id)));
        assert!(!should_drop_experience(&world, id));
    }
}
