//! [`RecordingHooks`]: test support that logs every hook call and post-event and answers what
//! a test told it to. Not for production use.

use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard, PoisonError};

use plank_types::TextComponent;

use super::{
    BatToggleSleep, BlockBreak, BlockPlace, BreakChange, BucketEntity, BucketFill, Chat, Command,
    CreeperIgnite, Damage, Death, DeathChange, Decision, DropItem, EggThrow, EnterLoveMode,
    EntityBreakDoor, EntityBreed, EntityCombust, EntityDeath, EntityDeathChange, EntityDropItem,
    EntityInteract, EntityJump, EntityPathfind, EntityPickupItem, EntityShootBow, EntitySpawn,
    EntityTarget, EntityTransform, ExplosionPrime, GameHooks, HatchChange, HookId, Interact,
    InteractEntity, InventoryOpen, Join, Leash, Observed, PickupItem, PreLogin, ProjectileLaunch,
    PufferFishStateChange, Quit, Scope, ShearEntity, SheepDyeWool, SheepRegrowWool, ToggleAgeLock,
    Unleash, WitchPotion, WitchThrowPotion,
};
use super::{
    BellResonate, BellRing, BlockShearEntity, EndermanAttackPlayer, EndermanEscape,
    EntityChangeBlock, EntityFertilizeEgg, EntityTeleport, RaidTrigger, SkeletonHorseTrap,
    SlimePathfind, SlimeSplit, TurtleGoHome, TurtleLayEgg, TurtleStartDigging,
    VillagerAcquireTrade, VillagerCareerChange, VillagerReplenishTrade,
};
use crate::entity::EntityRef;

/// One hook call, with its event.
#[derive(Debug, Clone, PartialEq)]
pub enum Call {
    /// `player.pre_login`.
    PreLogin(PreLogin),
    /// `player.join`.
    Join(Scope, Join),
    /// `player.quit`.
    Quit(Scope, Quit),
    /// `player.chat`.
    Chat(Scope, Chat),
    /// `player.command`.
    Command(Scope, Command),
    /// `block.break`.
    BlockBreak(Scope, BlockBreak),
    /// `block.place`.
    BlockPlace(Scope, BlockPlace),
    /// `player.interact`.
    Interact(Scope, Interact),
    /// `entity.damage`.
    Damage(Scope, Damage),
    /// `player.death`.
    Death(Scope, Death),
    /// `player.drop_item`.
    DropItem(Scope, DropItem),
    /// `player.pickup_item`.
    PickupItem(Scope, PickupItem),
    // M11a (design §4).
    /// `entity.spawn`.
    EntitySpawn(Scope, EntitySpawn),
    /// `entity.target`.
    EntityTarget(Scope, EntityTarget),
    /// `entity.death`.
    EntityDeath(Scope, EntityDeath),
    /// `entity.breed`.
    EntityBreed(Scope, EntityBreed),
    /// `entity.enter_love_mode`.
    EnterLoveMode(Scope, EnterLoveMode),
    /// `player.toggle_age_lock`.
    ToggleAgeLock(Scope, ToggleAgeLock),
    /// `entity.bat_toggle_sleep`.
    BatToggleSleep(Scope, BatToggleSleep),
    /// `entity.transform`.
    EntityTransform(Scope, EntityTransform),
    /// `entity.combust`.
    EntityCombust(Scope, EntityCombust),
    /// `entity.drop_item`.
    EntityDropItem(Scope, EntityDropItem),
    /// `entity.pickup_item`.
    EntityPickupItem(Scope, EntityPickupItem),
    /// `entity.break_door`.
    EntityBreakDoor(Scope, EntityBreakDoor),
    /// `entity.interact`.
    EntityInteract(Scope, EntityInteract),
    /// `entity.shoot_bow`.
    EntityShootBow(Scope, EntityShootBow),
    /// `projectile.launch`.
    ProjectileLaunch(Scope, ProjectileLaunch),
    /// `entity.pathfind`.
    EntityPathfind(Scope, EntityPathfind),
    /// `entity.jump`.
    EntityJump(Scope, EntityJump),
    /// `player.interact_entity`.
    InteractEntity(Scope, InteractEntity),
    /// `player.bucket_fill`.
    BucketFill(Scope, BucketFill),
    /// `player.egg_throw`.
    EggThrow(Scope, EggThrow),
    // M11b ES.
    /// `entity.teleport`.
    EntityTeleport(Scope, EntityTeleport),
    /// `entity.change_block`.
    EntityChangeBlock(Scope, EntityChangeBlock),
    /// `entity.enderman_escape`.
    EndermanEscape(Scope, EndermanEscape),
    /// `entity.enderman_attack_player`.
    EndermanAttackPlayer(Scope, EndermanAttackPlayer),
    /// `entity.slime_split`.
    SlimeSplit(Scope, SlimeSplit),
    /// `entity.slime_pathfind`.
    SlimePathfind(Scope, SlimePathfind),
    // M11b CS.
    /// `entity.explosion_prime`.
    ExplosionPrime(Scope, ExplosionPrime),
    /// `entity.creeper_ignite`.
    CreeperIgnite(Scope, CreeperIgnite),
    // M11b FI.
    /// `player.bucket_entity`.
    BucketEntity(Scope, BucketEntity),
    /// `entity.puffer_fish_state_change`.
    PufferFishStateChange(Scope, PufferFishStateChange),
    // M11b WPS.
    /// `player.shear_entity`.
    ShearEntity(Scope, ShearEntity),
    /// `block.shear_entity`.
    BlockShearEntity(Scope, BlockShearEntity),
    /// `entity.sheep_dye_wool`.
    SheepDyeWool(Scope, SheepDyeWool),
    /// `entity.sheep_regrow_wool`.
    SheepRegrowWool(Scope, SheepRegrowWool),
    /// `entity.witch_ready_potion`.
    WitchReadyPotion(Scope, WitchPotion),
    /// `entity.witch_consume_potion`.
    WitchConsumePotion(Scope, WitchPotion),
    /// `entity.witch_throw_potion`.
    WitchThrowPotion(Scope, WitchThrowPotion),
    // M11d LD.
    /// `entity.leash`.
    Leash(Scope, Leash),
    /// `entity.unleash`.
    Unleash(Scope, Unleash),
    // M11e SK-W.
    /// `villager.acquire_trade`.
    VillagerAcquireTrade(Scope, VillagerAcquireTrade),
    /// `villager.replenish_trade`.
    VillagerReplenishTrade(Scope, VillagerReplenishTrade),
    /// `villager.career_change`.
    VillagerCareerChange(Scope, VillagerCareerChange),
    /// `raid.trigger`.
    RaidTrigger(Scope, RaidTrigger),
    /// `bell.ring`.
    BellRing(Scope, BellRing),
    /// `bell.resonate`.
    BellResonate(Scope, BellResonate),
    // M11d BT.
    /// `inventory.open`.
    InventoryOpen(Scope, InventoryOpen),
    // M11d TT.
    /// `entity.turtle_go_home`.
    TurtleGoHome(Scope, TurtleGoHome),
    /// `entity.turtle_start_digging`.
    TurtleStartDigging(Scope, TurtleStartDigging),
    /// `entity.turtle_lay_egg`.
    TurtleLayEgg(Scope, TurtleLayEgg),
    /// `entity.fertilize_egg`.
    EntityFertilizeEgg(Scope, EntityFertilizeEgg),
    // M11d HC.
    /// `entity.skeleton_horse_trap`.
    SkeletonHorseTrap(Scope, SkeletonHorseTrap),
}

impl Call {
    /// The hook point of the call.
    pub const fn id(&self) -> HookId {
        match self {
            Self::PreLogin(_) => HookId::PreLogin,
            Self::Join(..) => HookId::Join,
            Self::Quit(..) => HookId::Quit,
            Self::Chat(..) => HookId::Chat,
            Self::Command(..) => HookId::Command,
            Self::BlockBreak(..) => HookId::BlockBreak,
            Self::BlockPlace(..) => HookId::BlockPlace,
            Self::Interact(..) => HookId::Interact,
            Self::Damage(..) => HookId::Damage,
            Self::Death(..) => HookId::Death,
            Self::DropItem(..) => HookId::DropItem,
            Self::PickupItem(..) => HookId::PickupItem,
            Self::EntitySpawn(..) => HookId::EntitySpawn,
            Self::EntityTarget(..) => HookId::EntityTarget,
            Self::EntityDeath(..) => HookId::EntityDeath,
            Self::EntityBreed(..) => HookId::EntityBreed,
            Self::EnterLoveMode(..) => HookId::EnterLoveMode,
            Self::ToggleAgeLock(..) => HookId::ToggleAgeLock,
            Self::EntityTransform(..) => HookId::EntityTransform,
            Self::EntityCombust(..) => HookId::EntityCombust,
            Self::EntityDropItem(..) => HookId::EntityDropItem,
            Self::EntityPickupItem(..) => HookId::EntityPickupItem,
            Self::EntityBreakDoor(..) => HookId::EntityBreakDoor,
            Self::EntityInteract(..) => HookId::EntityInteract,
            Self::EntityShootBow(..) => HookId::EntityShootBow,
            Self::ProjectileLaunch(..) => HookId::ProjectileLaunch,
            Self::EntityPathfind(..) => HookId::EntityPathfind,
            Self::EntityJump(..) => HookId::EntityJump,
            Self::InteractEntity(..) => HookId::InteractEntity,
            Self::BucketFill(..) => HookId::BucketFill,
            Self::EggThrow(..) => HookId::EggThrow,
            Self::EntityTeleport(..) => HookId::EntityTeleport,
            Self::EntityChangeBlock(..) => HookId::EntityChangeBlock,
            Self::EndermanEscape(..) => HookId::EndermanEscape,
            Self::EndermanAttackPlayer(..) => HookId::EndermanAttackPlayer,
            Self::SlimeSplit(..) => HookId::SlimeSplit,
            Self::SlimePathfind(..) => HookId::SlimePathfind,
            Self::ExplosionPrime(..) => HookId::ExplosionPrime,
            Self::CreeperIgnite(..) => HookId::CreeperIgnite,
            Self::BatToggleSleep(..) => HookId::BatToggleSleep,
            Self::BucketEntity(..) => HookId::BucketEntity,
            Self::PufferFishStateChange(..) => HookId::PufferFishStateChange,
            Self::ShearEntity(..) => HookId::ShearEntity,
            Self::BlockShearEntity(..) => HookId::BlockShearEntity,
            Self::SheepDyeWool(..) => HookId::SheepDyeWool,
            Self::SheepRegrowWool(..) => HookId::SheepRegrowWool,
            Self::WitchReadyPotion(..) => HookId::WitchReadyPotion,
            Self::WitchConsumePotion(..) => HookId::WitchConsumePotion,
            Self::WitchThrowPotion(..) => HookId::WitchThrowPotion,
            Self::Leash(..) => HookId::Leash,
            Self::Unleash(..) => HookId::Unleash,
            Self::VillagerAcquireTrade(..) => HookId::VillagerAcquireTrade,
            Self::VillagerReplenishTrade(..) => HookId::VillagerReplenishTrade,
            Self::VillagerCareerChange(..) => HookId::VillagerCareerChange,
            Self::RaidTrigger(..) => HookId::RaidTrigger,
            Self::BellRing(..) => HookId::BellRing,
            Self::BellResonate(..) => HookId::BellResonate,
            Self::InventoryOpen(..) => HookId::InventoryOpen,
            Self::TurtleGoHome(..) => HookId::TurtleGoHome,
            Self::TurtleStartDigging(..) => HookId::TurtleStartDigging,
            Self::TurtleLayEgg(..) => HookId::TurtleLayEgg,
            Self::EntityFertilizeEgg(..) => HookId::EntityFertilizeEgg,
            Self::SkeletonHorseTrap(..) => HookId::SkeletonHorseTrap,
        }
    }
}

/// What a [`RecordingHooks`] answers at one hook point.
#[derive(Debug, Clone, PartialEq)]
pub enum Answer {
    /// [`Decision::Cancel`].
    Cancel,
    /// `Modify` with a text (chat, command).
    Text(String),
    /// `Modify` with a component (pre-login's refusal reason).
    Reason(TextComponent),
    /// `Modify` with a message or none (join, quit).
    Message(Option<TextComponent>),
    /// `Modify` with an amount (damage).
    Amount(f32),
    /// `Modify` of a block break.
    Break(BreakChange),
    /// `Modify` of a death.
    Death(DeathChange),
    // M11a (design §4).
    /// `Modify` with a target (`entity.target`).
    Target(Option<EntityRef>),
    /// `Modify` with an integer (`entity.breed` experience, `entity.enter_love_mode` ticks).
    Int(i32),
    /// `Modify` of a mob's death (`entity.death`).
    EntityDeath(EntityDeathChange),
    /// `Modify` of an egg's hatching (`player.egg_throw`).
    Hatch(HatchChange),
    // M11b ES and CS.
    /// `Modify` with a position (`entity.teleport`).
    Pos(plank_types::Vec3),
    /// `Modify` with a flag (`entity.enderman_attack_player`, `entity.creeper_ignite`,
    /// `entity.change_block`: whether the change happens).
    Bool(bool),
    /// `Modify` of an explosion's radius and fire flag (`entity.explosion_prime`).
    Explosion(f32, bool),
    /// `Modify` with a dye id (`entity.sheep_dye_wool`).
    Dye(u8),
    // M11e SK-W.
    /// `Modify` with an entity list (`bell.resonate`).
    Entities(Vec<i32>),
}

/// Logs every call and post-event; answers [`Decision::Allow`] unless told otherwise with
/// [`RecordingHooks::answer`]. An answer of the wrong kind for a hook allows.
#[derive(Debug, Default)]
pub struct RecordingHooks {
    calls: Mutex<Vec<Call>>,
    observed: Mutex<Vec<(Scope, Observed)>>,
    answers: Mutex<HashMap<HookId, Answer>>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl RecordingHooks {
    /// Hooks that allow everything and record.
    pub fn new() -> Self {
        Self::default()
    }

    /// From now on, answer `answer` at `hook`.
    pub fn answer(&self, hook: HookId, answer: Answer) {
        lock(&self.answers).insert(hook, answer);
    }

    /// From now on, allow at `hook` again.
    pub fn allow(&self, hook: HookId) {
        lock(&self.answers).remove(&hook);
    }

    /// The calls so far, in order.
    pub fn calls(&self) -> Vec<Call> {
        lock(&self.calls).clone()
    }

    /// The calls of one hook point so far.
    pub fn calls_of(&self, hook: HookId) -> Vec<Call> {
        lock(&self.calls)
            .iter()
            .filter(|call| call.id() == hook)
            .cloned()
            .collect()
    }

    /// The post-events so far, in order.
    pub fn observed(&self) -> Vec<Observed> {
        lock(&self.observed)
            .iter()
            .map(|(_, event)| event.clone())
            .collect()
    }

    /// Forgets the calls and post-events (the answers stay).
    pub fn clear(&self) {
        lock(&self.calls).clear();
        lock(&self.observed).clear();
    }

    fn record<M>(&self, call: Call, modify: impl FnOnce(Answer) -> Option<M>) -> Decision<M> {
        let hook = call.id();
        lock(&self.calls).push(call);
        match lock(&self.answers).get(&hook).cloned() {
            None => Decision::Allow,
            Some(Answer::Cancel) => Decision::Cancel,
            Some(answer) => modify(answer).map_or(Decision::Allow, Decision::Modify),
        }
    }
}

impl GameHooks for RecordingHooks {
    fn observes(&self) -> bool {
        true
    }

    fn observe(&self, scope: Scope, event: &Observed) {
        lock(&self.observed).push((scope, event.clone()));
    }

    fn pre_login(&self, event: &PreLogin) -> Decision<TextComponent> {
        self.record(Call::PreLogin(event.clone()), |answer| match answer {
            Answer::Reason(reason) => Some(reason),
            _ => None,
        })
    }

    fn join(&self, scope: Scope, event: &Join) -> Decision<Option<TextComponent>> {
        self.record(Call::Join(scope, event.clone()), |answer| match answer {
            Answer::Message(message) => Some(message),
            _ => None,
        })
    }

    fn quit(&self, scope: Scope, event: &Quit) -> Decision<Option<TextComponent>> {
        self.record(Call::Quit(scope, event.clone()), |answer| match answer {
            Answer::Message(message) => Some(message),
            _ => None,
        })
    }

    fn chat(&self, scope: Scope, event: &Chat) -> Decision<String> {
        self.record(Call::Chat(scope, event.clone()), |answer| match answer {
            Answer::Text(text) => Some(text),
            _ => None,
        })
    }

    fn command(&self, scope: Scope, event: &Command) -> Decision<String> {
        self.record(Call::Command(scope, event.clone()), |answer| match answer {
            Answer::Text(text) => Some(text),
            _ => None,
        })
    }

    fn block_break(&self, scope: Scope, event: &BlockBreak) -> Decision<BreakChange> {
        self.record(Call::BlockBreak(scope, *event), |answer| match answer {
            Answer::Break(change) => Some(change),
            _ => None,
        })
    }

    fn block_place(&self, scope: Scope, event: &BlockPlace) -> Decision {
        self.record(Call::BlockPlace(scope, event.clone()), |_| None)
    }

    fn interact(&self, scope: Scope, event: &Interact) -> Decision {
        self.record(Call::Interact(scope, *event), |_| None)
    }

    fn damage(&self, scope: Scope, event: &Damage) -> Decision<f32> {
        self.record(Call::Damage(scope, event.clone()), |answer| match answer {
            Answer::Amount(amount) => Some(amount),
            _ => None,
        })
    }

    fn death(&self, scope: Scope, event: &Death) -> Decision<DeathChange> {
        self.record(Call::Death(scope, event.clone()), |answer| match answer {
            Answer::Death(change) => Some(change),
            _ => None,
        })
    }

    fn drop_item(&self, scope: Scope, event: &DropItem) -> Decision {
        self.record(Call::DropItem(scope, *event), |_| None)
    }

    fn pickup_item(&self, scope: Scope, event: &PickupItem) -> Decision {
        self.record(Call::PickupItem(scope, *event), |_| None)
    }

    fn entity_spawn(&self, scope: Scope, event: &EntitySpawn) -> Decision {
        self.record(Call::EntitySpawn(scope, *event), |_| None)
    }

    fn entity_target(&self, scope: Scope, event: &EntityTarget) -> Decision<Option<EntityRef>> {
        self.record(Call::EntityTarget(scope, *event), |answer| match answer {
            Answer::Target(target) => Some(target),
            _ => None,
        })
    }

    fn entity_death(&self, scope: Scope, event: &EntityDeath) -> Decision<EntityDeathChange> {
        self.record(
            Call::EntityDeath(scope, event.clone()),
            |answer| match answer {
                Answer::EntityDeath(change) => Some(change),
                _ => None,
            },
        )
    }

    fn entity_breed(&self, scope: Scope, event: &EntityBreed) -> Decision<i32> {
        self.record(Call::EntityBreed(scope, *event), |answer| match answer {
            Answer::Int(value) => Some(value),
            _ => None,
        })
    }

    fn enter_love_mode(&self, scope: Scope, event: &EnterLoveMode) -> Decision<i32> {
        self.record(Call::EnterLoveMode(scope, *event), |answer| match answer {
            Answer::Int(value) => Some(value),
            _ => None,
        })
    }

    fn toggle_age_lock(&self, scope: Scope, event: &ToggleAgeLock) -> Decision {
        self.record(Call::ToggleAgeLock(scope, *event), |_| None)
    }

    fn entity_transform(&self, scope: Scope, event: &EntityTransform) -> Decision {
        self.record(Call::EntityTransform(scope, *event), |_| None)
    }

    fn entity_combust(&self, scope: Scope, event: &EntityCombust) -> Decision<f32> {
        self.record(Call::EntityCombust(scope, *event), |answer| match answer {
            Answer::Amount(seconds) => Some(seconds),
            _ => None,
        })
    }

    fn entity_drop_item(&self, scope: Scope, event: &EntityDropItem) -> Decision {
        self.record(Call::EntityDropItem(scope, *event), |_| None)
    }

    fn entity_pickup_item(&self, scope: Scope, event: &EntityPickupItem) -> Decision {
        self.record(Call::EntityPickupItem(scope, *event), |_| None)
    }

    fn entity_break_door(&self, scope: Scope, event: &EntityBreakDoor) -> Decision {
        self.record(Call::EntityBreakDoor(scope, *event), |_| None)
    }

    fn entity_interact(&self, scope: Scope, event: &EntityInteract) -> Decision {
        self.record(Call::EntityInteract(scope, *event), |_| None)
    }

    fn entity_shoot_bow(&self, scope: Scope, event: &EntityShootBow) -> Decision {
        self.record(Call::EntityShootBow(scope, *event), |_| None)
    }

    fn projectile_launch(&self, scope: Scope, event: &ProjectileLaunch) -> Decision {
        self.record(Call::ProjectileLaunch(scope, *event), |_| None)
    }

    fn entity_pathfind(&self, scope: Scope, event: &EntityPathfind) -> Decision {
        self.record(Call::EntityPathfind(scope, *event), |_| None)
    }

    fn entity_jump(&self, scope: Scope, event: &EntityJump) -> Decision {
        self.record(Call::EntityJump(scope, *event), |_| None)
    }

    fn interact_entity(&self, scope: Scope, event: &InteractEntity) -> Decision {
        self.record(Call::InteractEntity(scope, *event), |_| None)
    }

    fn bucket_fill(&self, scope: Scope, event: &BucketFill) -> Decision {
        self.record(Call::BucketFill(scope, *event), |_| None)
    }

    fn egg_throw(&self, scope: Scope, event: &EggThrow) -> Decision<HatchChange> {
        self.record(Call::EggThrow(scope, *event), |answer| match answer {
            Answer::Hatch(change) => Some(change),
            _ => None,
        })
    }

    fn entity_teleport(&self, scope: Scope, event: &EntityTeleport) -> Decision<plank_types::Vec3> {
        self.record(Call::EntityTeleport(scope, *event), |answer| match answer {
            Answer::Pos(pos) => Some(pos),
            _ => None,
        })
    }

    fn entity_change_block(&self, scope: Scope, event: &EntityChangeBlock) -> Decision<bool> {
        self.record(
            Call::EntityChangeBlock(scope, *event),
            |answer| match answer {
                Answer::Bool(value) => Some(value),
                _ => None,
            },
        )
    }

    fn enderman_escape(&self, scope: Scope, event: &EndermanEscape) -> Decision {
        self.record(Call::EndermanEscape(scope, *event), |_| None)
    }

    fn enderman_attack_player(&self, scope: Scope, event: &EndermanAttackPlayer) -> Decision<bool> {
        self.record(
            Call::EndermanAttackPlayer(scope, *event),
            |answer| match answer {
                Answer::Bool(value) => Some(value),
                _ => None,
            },
        )
    }

    fn slime_split(&self, scope: Scope, event: &SlimeSplit) -> Decision<i32> {
        self.record(Call::SlimeSplit(scope, *event), |answer| match answer {
            Answer::Int(value) => Some(value),
            _ => None,
        })
    }

    fn slime_pathfind(&self, scope: Scope, event: &SlimePathfind) -> Decision<f32> {
        self.record(Call::SlimePathfind(scope, *event), |answer| match answer {
            Answer::Amount(value) => Some(value),
            _ => None,
        })
    }

    fn explosion_prime(&self, scope: Scope, event: &ExplosionPrime) -> Decision<(f32, bool)> {
        self.record(Call::ExplosionPrime(scope, *event), |answer| match answer {
            Answer::Explosion(radius, fire) => Some((radius, fire)),
            _ => None,
        })
    }

    fn creeper_ignite(&self, scope: Scope, event: &CreeperIgnite) -> Decision<bool> {
        self.record(Call::CreeperIgnite(scope, *event), |answer| match answer {
            Answer::Bool(value) => Some(value),
            _ => None,
        })
    }

    fn bat_toggle_sleep(&self, scope: Scope, event: &BatToggleSleep) -> Decision {
        self.record(Call::BatToggleSleep(scope, *event), |_| None)
    }

    fn bucket_entity(&self, scope: Scope, event: &BucketEntity) -> Decision {
        self.record(Call::BucketEntity(scope, *event), |_| None)
    }

    fn puffer_fish_state_change(&self, scope: Scope, event: &PufferFishStateChange) -> Decision {
        self.record(Call::PufferFishStateChange(scope, *event), |_| None)
    }

    fn shear_entity(&self, scope: Scope, event: &ShearEntity) -> Decision {
        self.record(Call::ShearEntity(scope, *event), |_| None)
    }

    fn block_shear_entity(&self, scope: Scope, event: &BlockShearEntity) -> Decision {
        self.record(Call::BlockShearEntity(scope, *event), |_| None)
    }

    fn sheep_dye_wool(&self, scope: Scope, event: &SheepDyeWool) -> Decision<u8> {
        self.record(Call::SheepDyeWool(scope, *event), |answer| match answer {
            Answer::Dye(color) => Some(color),
            _ => None,
        })
    }

    fn sheep_regrow_wool(&self, scope: Scope, event: &SheepRegrowWool) -> Decision {
        self.record(Call::SheepRegrowWool(scope, *event), |_| None)
    }

    fn witch_ready_potion(&self, scope: Scope, event: &WitchPotion) -> Decision {
        self.record(Call::WitchReadyPotion(scope, *event), |_| None)
    }

    fn witch_consume_potion(&self, scope: Scope, event: &WitchPotion) -> Decision {
        self.record(Call::WitchConsumePotion(scope, *event), |_| None)
    }

    fn witch_throw_potion(&self, scope: Scope, event: &WitchThrowPotion) -> Decision {
        self.record(Call::WitchThrowPotion(scope, *event), |_| None)
    }

    fn leash(&self, scope: Scope, event: &Leash) -> Decision {
        self.record(Call::Leash(scope, *event), |_| None)
    }

    fn unleash(&self, scope: Scope, event: &Unleash) -> Decision<bool> {
        self.record(Call::Unleash(scope, *event), |answer| match answer {
            Answer::Bool(value) => Some(value),
            _ => None,
        })
    }

    fn villager_acquire_trade(&self, scope: Scope, event: &VillagerAcquireTrade) -> Decision {
        self.record(Call::VillagerAcquireTrade(scope, event.clone()), |_| None)
    }

    fn villager_replenish_trade(
        &self,
        scope: Scope,
        event: &VillagerReplenishTrade,
    ) -> Decision<i32> {
        self.record(
            Call::VillagerReplenishTrade(scope, *event),
            |answer| match answer {
                Answer::Int(value) => Some(value),
                _ => None,
            },
        )
    }

    fn villager_career_change(&self, scope: Scope, event: &VillagerCareerChange) -> Decision<i32> {
        self.record(
            Call::VillagerCareerChange(scope, *event),
            |answer| match answer {
                Answer::Int(value) => Some(value),
                _ => None,
            },
        )
    }

    fn raid_trigger(&self, scope: Scope, event: &RaidTrigger) -> Decision {
        self.record(Call::RaidTrigger(scope, *event), |_| None)
    }

    fn bell_ring(&self, scope: Scope, event: &BellRing) -> Decision {
        self.record(Call::BellRing(scope, *event), |_| None)
    }

    fn bell_resonate(&self, scope: Scope, event: &BellResonate) -> Decision<Vec<i32>> {
        self.record(
            Call::BellResonate(scope, event.clone()),
            |answer| match answer {
                Answer::Entities(entities) => Some(entities),
                _ => None,
            },
        )
    }

    fn inventory_open(&self, scope: Scope, event: &InventoryOpen) -> Decision {
        self.record(Call::InventoryOpen(scope, *event), |_| None)
    }

    fn turtle_go_home(&self, scope: Scope, event: &TurtleGoHome) -> Decision {
        self.record(Call::TurtleGoHome(scope, *event), |_| None)
    }

    fn turtle_start_digging(&self, scope: Scope, event: &TurtleStartDigging) -> Decision {
        self.record(Call::TurtleStartDigging(scope, *event), |_| None)
    }

    fn turtle_lay_egg(&self, scope: Scope, event: &TurtleLayEgg) -> Decision<i32> {
        self.record(Call::TurtleLayEgg(scope, *event), |answer| match answer {
            Answer::Int(count) => Some(count),
            _ => None,
        })
    }

    fn entity_fertilize_egg(&self, scope: Scope, event: &EntityFertilizeEgg) -> Decision {
        self.record(Call::EntityFertilizeEgg(scope, *event), |_| None)
    }

    fn skeleton_horse_trap(&self, scope: Scope, event: &SkeletonHorseTrap) -> Decision {
        self.record(Call::SkeletonHorseTrap(scope, event.clone()), |_| None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hooks::{ItemRef, NoHooks, PlayerRef};

    const SCOPE: Scope = Scope::level("minecraft:overworld");
    const ALEX: PlayerRef = PlayerRef {
        entity_id: 7,
        uuid: 42,
    };

    fn chat(text: &str) -> Chat {
        Chat {
            player: ALEX,
            message: text.to_owned(),
        }
    }

    #[test]
    fn no_hooks_allow_and_build_nothing() {
        let hooks: &dyn GameHooks = &NoHooks;
        assert!(!hooks.active());
        assert!(!hooks.observes());
        let decision: Decision<String> = hooks.ask(|_| unreachable!("NoHooks builds no event"));
        assert_eq!(decision, Decision::Allow);
        hooks.tell(SCOPE, || unreachable!("NoHooks builds no post-event"));
        assert_eq!(NoHooks.chat(SCOPE, &chat("hi")), Decision::Allow);
    }

    #[test]
    fn recording_logs_and_answers() {
        let hooks = RecordingHooks::new();
        assert_eq!(hooks.chat(SCOPE, &chat("a")), Decision::Allow);
        hooks.answer(HookId::Chat, Answer::Cancel);
        assert_eq!(hooks.chat(SCOPE, &chat("b")), Decision::Cancel);
        hooks.answer(HookId::Chat, Answer::Text("c".into()));
        assert_eq!(
            hooks.chat(SCOPE, &chat("b")),
            Decision::Modify("c".to_owned())
        );
        // An answer of the wrong kind allows.
        hooks.answer(HookId::Chat, Answer::Amount(1.0));
        assert_eq!(hooks.chat(SCOPE, &chat("d")), Decision::Allow);
        hooks.allow(HookId::Chat);
        assert_eq!(hooks.calls_of(HookId::Chat).len(), 4);
        assert!(hooks.calls_of(HookId::Damage).is_empty());

        let dynamic: &dyn GameHooks = &hooks;
        dynamic.tell(SCOPE, || Observed::Joined(ALEX));
        let item = ItemRef {
            item: "minecraft:stone",
            count: 1,
        };
        dynamic.tell(SCOPE, || Observed::ItemDropped {
            player: ALEX,
            item_entity: 3,
            item,
        });
        assert_eq!(hooks.observed().len(), 2);
        hooks.clear();
        assert!(hooks.calls().is_empty() && hooks.observed().is_empty());
    }

    #[test]
    fn decision_helpers() {
        assert!(Decision::<()>::Cancel.is_cancelled());
        assert!(!Decision::<()>::Allow.is_cancelled());
        assert_eq!(Decision::Modify(3).modification(), Some(3));
        assert_eq!(Decision::<i32>::Cancel.modification(), None);
        assert_eq!(HookId::BlockPlace.as_str(), "block.place");
    }
}
