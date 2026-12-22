//! Species wiring (M11a design §3.6): dispatches each species hook to its kind file (ZS:
//! [`zombie`], [`husk`], [`skeleton`]; CC: [`cow`], [`chicken`], [`armadillo`]; M11b CS:
//! [`creeper`], [`spider`], [`cave_spider`]; ES: [`enderman`], [`slime`]; BJ: [`bat`]; FI:
//! [`fish`], [`cod`], [`salmon`], [`pufferfish`], [`tropical_fish`]; AQ: [`squid`],
//! [`glow_squid`]; WPS: [`witch`], [`pig`], [`sheep`]), with the generic `Mob` and `Animal` parts
//! (the breeding core) around them. This file is SK's; the kind files are their owners'.
//!
//! M11c1 SK adds the 31 new kinds as one `Which` arm, `Which::C1`, whose hooks all go
//! through the `c1!` dispatch to their kind files, the shared [`illager`] base and the
//! spellcasters' [`spellcaster`] base.
//!
//! M11d SK-M tranche A adds the horse family and the llamas as `Which::D1`, dispatched by
//! `d1!` to their kind files; [`abstract_horse`] holds their shared data.
//!
//! M11e SK-K adds the villager and the wandering trader as `Which::E1`, dispatched by `e1!`
//! to their kind files through the shared hook table of `e1`.

pub mod armadillo;
pub mod bat;
pub mod cave_spider;
pub mod chicken;
pub mod cod;
pub mod cow;
pub mod creeper;
pub mod enderman;
pub mod fish;
pub mod glow_squid;
pub mod husk;
pub mod pig;
pub mod pufferfish;
pub mod salmon;
pub mod sheep;
pub mod skeleton;
pub mod slime;
pub mod spider;
pub mod squid;
pub mod tropical_fish;
pub mod witch;
pub mod zombie;

// M11c1 SK: the new kinds and the illager bases.
pub mod blaze;
pub mod bogged;
pub mod camel;
pub mod camel_husk;
pub mod drowned;
pub mod elder_guardian;
pub mod ender_dragon;
pub mod endermite;
pub mod evoker;
pub mod ghast;
pub mod giant;
pub mod guardian;
pub mod hoglin;
pub mod illager;
pub mod illusioner;
pub mod magma_cube;
pub mod parched;
pub mod phantom;
pub mod piglin;
pub mod piglin_ai;
pub mod piglin_brute;
pub mod piglin_brute_ai;
pub mod pillager;
pub mod ravager;
pub mod shulker;
pub mod silverfish;
pub mod spellcaster;
pub mod stray;
pub mod strider;
pub mod sulfur_cube;
pub mod vex;
pub mod vindicator;
pub mod wither;
pub mod wither_skeleton;
pub mod zoglin;
pub mod zombie_nautilus;
pub mod zombie_villager;
pub mod zombified_piglin;

// M11d SK-M: the horse family and the llamas (tranche A).
pub mod abstract_chested_horse;
pub mod abstract_horse;
mod d1;
pub mod donkey;
pub mod horse;
pub mod llama;
pub mod mule;
pub mod skeleton_horse;
pub mod trader_llama;
pub mod zombie_horse;

// M11d SK-M tranche B: the wolf, cat, ocelot and camel species.
pub mod camel_species;
pub mod cat;
pub mod ocelot;
pub mod wolf;

// M11d SK-M tranche C: the fox, rabbit, turtle, frog, tadpole and parrot species.
pub mod fox;
pub mod frog;
pub mod frostbite;
pub mod parrot;
pub mod rabbit;
pub mod tadpole;
pub mod turtle;

// M11d SK-M tranche D: the axolotl, goat, polar bear, bee, panda and the two golems.
pub mod axolotl;
pub mod bee;
pub mod goat;
pub mod iron_golem;
pub mod panda;
pub mod polar_bear;
pub mod snow_golem;

// M11d SK-M tranche E: the sniffer, allay, happy ghast, nautilus, dolphin, mooshroom and
// copper golem.
pub mod abstract_nautilus;
pub mod allay;
pub mod copper_golem;
pub mod dolphin;
pub mod happy_ghast;
pub mod mooshroom;
pub mod nautilus;
pub mod sniffer;

// M11d SK-M: the seam's focused tests.
#[cfg(test)]
mod m11d_seam_tests;
// The animal-class fix: each missing Animal kind's feeding and love behaviour.
#[cfg(test)]
mod animal_love_tests;
#[cfg(test)]
mod game_event_animal_tests;
#[cfg(test)]
mod game_event_golem_tests;
// M11c2.
pub mod breeze;
pub mod breeze_ai;
// M11c2: the new kinds (`Which::C2`).
pub mod creaking;
pub mod warden;
pub mod warden_ai;
pub mod warden_anger;
pub mod warden_sensors;

// M11e SK-K: the villager and wandering trader family, its hook table and the seam's tests.
mod e1;
#[cfg(test)]
mod m11e_seam_tests;
pub mod villager;
pub mod wandering_trader;

use plank_items::ItemId;
use plank_items::components::equippable::EquipmentSlot;

use super::breeding;
use super::sounds::MobSoundSet;
use super::spawn::{Finalize, SpawnGroupData};
use super::species::Species;
use super::{Mob, MobCtx};
use crate::entity::EntityRef;
use crate::entity::ai::LivingFacts;
use crate::entity::ai::brain::Brain;
use crate::entity::ai::control::{MoveControl, SmoothSwimming};
use crate::entity::ai::{AiCx, MobAi};
use crate::entity::data::SynchedData;
use crate::entity::lightning::ThunderOutcome;
use crate::interaction::place_context::Hand;
use crate::interaction::use_on::InteractionResult;
use crate::living::LivingCtx;
use crate::living::damage::{DamageSource, HurtOutcome};
use crate::util::java_random::JavaRandom;
use crate::world::BlockWorld;
use crate::world::game_event::GameEvent;
use plank_items::ItemStack;
use plank_types::Vec3;

/// `Mob.getMaxHeadYRot`'s default.
pub const DEFAULT_MAX_HEAD_YAW: f32 = 75.0;

/// The species of a record, without its fields.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Which {
    Generic,
    Zombie,
    Husk,
    Frostbite,
    Skeleton,
    Cow,
    Chicken,
    Armadillo,
    Creeper,
    Spider,
    CaveSpider,
    Enderman,
    Slime,
    Witch,
    Pig,
    Sheep,
    Squid,
    GlowSquid,
    Cod,
    Salmon,
    Pufferfish,
    TropicalFish,
    Bat,
    /// An M11c1 kind.
    C1(C1),
    /// An M11d kind.
    D1(D1),
    /// An M11e kind.
    E1(E1),
    /// An M11c2 kind.
    C2(C2),
}

/// The M11c1 kinds, without their fields.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum C1 {
    Drowned,
    ZombieVillager,
    ZombifiedPiglin,
    Giant,
    Stray,
    Bogged,
    Parched,
    WitherSkeleton,
    Silverfish,
    Endermite,
    MagmaCube,
    SulfurCube,
    Hoglin,
    Zoglin,
    Guardian,
    ElderGuardian,
    Shulker,
    CamelHusk,
    ZombieNautilus,
    Piglin,
    PiglinBrute,
    Blaze,
    Ghast,
    Strider,
    Pillager,
    Vindicator,
    Ravager,
    Evoker,
    Vex,
    Illusioner,
    Phantom,
    /// M11c2 WS: the wither.
    Wither,
}

/// The M11c2 kinds, without their fields.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum C2 {
    Breeze,
    Creaking,
    Warden,
}

/// Calls `<kind file>::$hook(args)` for an M11c2 kind.
macro_rules! c2 {
    ($kind:expr, $hook:ident($($arg:expr),* $(,)?)) => {
        match $kind {
            C2::Breeze => breeze::$hook($($arg),*),
            C2::Creaking => creaking::$hook($($arg),*),
            C2::Warden => warden::$hook($($arg),*),
        }
    };
}

/// Calls `<kind file>::$hook(args)` for an M11c1 kind.
macro_rules! c1 {
    ($kind:expr, $hook:ident($($arg:expr),* $(,)?)) => {
        match $kind {
            C1::Drowned => drowned::$hook($($arg),*),
            C1::ZombieVillager => zombie_villager::$hook($($arg),*),
            C1::ZombifiedPiglin => zombified_piglin::$hook($($arg),*),
            C1::Giant => giant::$hook($($arg),*),
            C1::Stray => stray::$hook($($arg),*),
            C1::Bogged => bogged::$hook($($arg),*),
            C1::Parched => parched::$hook($($arg),*),
            C1::WitherSkeleton => wither_skeleton::$hook($($arg),*),
            C1::Silverfish => silverfish::$hook($($arg),*),
            C1::Endermite => endermite::$hook($($arg),*),
            C1::MagmaCube => magma_cube::$hook($($arg),*),
            C1::SulfurCube => sulfur_cube::$hook($($arg),*),
            C1::Hoglin => hoglin::$hook($($arg),*),
            C1::Zoglin => zoglin::$hook($($arg),*),
            C1::Guardian => guardian::$hook($($arg),*),
            C1::ElderGuardian => elder_guardian::$hook($($arg),*),
            C1::Shulker => shulker::$hook($($arg),*),
            C1::CamelHusk => camel_husk::$hook($($arg),*),
            C1::ZombieNautilus => zombie_nautilus::$hook($($arg),*),
            C1::Piglin => piglin::$hook($($arg),*),
            C1::PiglinBrute => piglin_brute::$hook($($arg),*),
            C1::Blaze => blaze::$hook($($arg),*),
            C1::Ghast => ghast::$hook($($arg),*),
            C1::Strider => strider::$hook($($arg),*),
            C1::Pillager => pillager::$hook($($arg),*),
            C1::Vindicator => vindicator::$hook($($arg),*),
            C1::Ravager => ravager::$hook($($arg),*),
            C1::Evoker => evoker::$hook($($arg),*),
            C1::Vex => vex::$hook($($arg),*),
            C1::Illusioner => illusioner::$hook($($arg),*),
            C1::Phantom => phantom::$hook($($arg),*),
            C1::Wither => wither::$hook($($arg),*),
        }
    };
}

/// The M11d kinds of this round and their hook tables, from one list: the enum and its
/// dispatch cannot drift apart.
macro_rules! d1_kinds {
    ($($variant:ident => $module:ident),* $(,)?) => {
        /// The M11d kinds of the SK-M family, without their fields.
        #[derive(Clone, Copy, PartialEq, Eq, Debug)]
        enum D1 {
            $($variant),*
        }

        impl D1 {
            /// The kind's hook table.
            fn hooks(self) -> &'static dyn d1::Hooks {
                match self {
                    $(D1::$variant => &$module::Hooks),*
                }
            }
        }
    };
}

d1_kinds! {
    Horse => horse,
    Donkey => donkey,
    Mule => mule,
    SkeletonHorse => skeleton_horse,
    ZombieHorse => zombie_horse,
    Llama => llama,
    TraderLlama => trader_llama,
    Wolf => wolf,
    Cat => cat,
    Ocelot => ocelot,
    Camel => camel_species,
    Fox => fox,
    Rabbit => rabbit,
    Turtle => turtle,
    Frog => frog,
    Tadpole => tadpole,
    Parrot => parrot,
    Axolotl => axolotl,
    Goat => goat,
    PolarBear => polar_bear,
    Bee => bee,
    Panda => panda,
    IronGolem => iron_golem,
    SnowGolem => snow_golem,
    Sniffer => sniffer,
    Allay => allay,
    HappyGhast => happy_ghast,
    Nautilus => nautilus,
    Dolphin => dolphin,
    Mooshroom => mooshroom,
    CopperGolem => copper_golem,
}

/// Calls the hook table method `$hook` of an M11d kind.
macro_rules! d1 {
    ($kind:expr, $hook:ident($($arg:expr),* $(,)?)) => {
        $kind.hooks().$hook($($arg),*)
    };
}

/// The M11e kinds of this slice and their hook tables, from one list: the enum and its
/// dispatch cannot drift apart.
macro_rules! e1_kinds {
    ($($variant:ident => $module:ident),* $(,)?) => {
        /// The M11e kinds of the SK-K family, without their fields.
        #[derive(Clone, Copy, PartialEq, Eq, Debug)]
        enum E1 {
            $($variant),*
        }

        impl E1 {
            /// The kind's hook table.
            fn hooks(self) -> &'static dyn e1::Hooks {
                match self {
                    $(E1::$variant => &$module::Hooks),*
                }
            }
        }
    };
}

e1_kinds! {
    Villager => villager,
    WanderingTrader => wandering_trader,
}

/// Calls the hook table method `$hook` of an M11e kind.
macro_rules! e1 {
    ($kind:expr, $hook:ident($($arg:expr),* $(,)?)) => {
        $kind.hooks().$hook($($arg),*)
    };
}

impl Which {
    const fn of(species: &Species) -> Self {
        match species {
            // M11c2 MP seam: the dragon's own kind is DE's; neutral hooks until then.
            Species::Generic | Species::EnderDragon(_) => Self::Generic,
            Species::Zombie(_) => Self::Zombie,
            Species::Husk(_) => Self::Husk,
            Species::Frostbite(_) => Self::Frostbite,
            Species::Skeleton(_) => Self::Skeleton,
            Species::Cow(_) => Self::Cow,
            Species::Chicken(_) => Self::Chicken,
            Species::Armadillo(_) => Self::Armadillo,
            Species::Creeper(_) => Self::Creeper,
            Species::Spider(_) => Self::Spider,
            Species::CaveSpider(_) => Self::CaveSpider,
            Species::Enderman(_) => Self::Enderman,
            Species::Slime(_) => Self::Slime,
            Species::Witch(_) => Self::Witch,
            Species::Pig(_) => Self::Pig,
            Species::Sheep(_) => Self::Sheep,
            Species::Squid(_) => Self::Squid,
            Species::GlowSquid(_) => Self::GlowSquid,
            Species::Cod(_) => Self::Cod,
            Species::Salmon(_) => Self::Salmon,
            Species::Pufferfish(_) => Self::Pufferfish,
            Species::TropicalFish(_) => Self::TropicalFish,
            Species::Bat(_) => Self::Bat,
            Species::Drowned(_) => Self::C1(C1::Drowned),
            Species::ZombieVillager(_) => Self::C1(C1::ZombieVillager),
            Species::ZombifiedPiglin(_) => Self::C1(C1::ZombifiedPiglin),
            Species::Giant(_) => Self::C1(C1::Giant),
            Species::Stray(_) => Self::C1(C1::Stray),
            Species::Bogged(_) => Self::C1(C1::Bogged),
            Species::Parched(_) => Self::C1(C1::Parched),
            Species::WitherSkeleton(_) => Self::C1(C1::WitherSkeleton),
            Species::Silverfish(_) => Self::C1(C1::Silverfish),
            Species::Endermite(_) => Self::C1(C1::Endermite),
            Species::MagmaCube(_) => Self::C1(C1::MagmaCube),
            Species::SulfurCube(_) => Self::C1(C1::SulfurCube),
            Species::Hoglin(_) => Self::C1(C1::Hoglin),
            Species::Zoglin(_) => Self::C1(C1::Zoglin),
            Species::Guardian(_) => Self::C1(C1::Guardian),
            Species::ElderGuardian(_) => Self::C1(C1::ElderGuardian),
            Species::Shulker(_) => Self::C1(C1::Shulker),
            Species::CamelHusk(_) => Self::C1(C1::CamelHusk),
            Species::ZombieNautilus(_) => Self::C1(C1::ZombieNautilus),
            Species::Piglin(_) => Self::C1(C1::Piglin),
            Species::PiglinBrute(_) => Self::C1(C1::PiglinBrute),
            Species::Blaze(_) => Self::C1(C1::Blaze),
            Species::Ghast(_) => Self::C1(C1::Ghast),
            Species::Strider(_) => Self::C1(C1::Strider),
            Species::Pillager(_) => Self::C1(C1::Pillager),
            Species::Vindicator(_) => Self::C1(C1::Vindicator),
            Species::Ravager(_) => Self::C1(C1::Ravager),
            Species::Evoker(_) => Self::C1(C1::Evoker),
            Species::Vex(_) => Self::C1(C1::Vex),
            Species::Illusioner(_) => Self::C1(C1::Illusioner),
            Species::Phantom(_) => Self::C1(C1::Phantom),
            Species::Horse(_) => Self::D1(D1::Horse),
            Species::Donkey(_) => Self::D1(D1::Donkey),
            Species::Mule(_) => Self::D1(D1::Mule),
            Species::SkeletonHorse(_) => Self::D1(D1::SkeletonHorse),
            Species::ZombieHorse(_) => Self::D1(D1::ZombieHorse),
            Species::Llama(_) => Self::D1(D1::Llama),
            Species::TraderLlama(_) => Self::D1(D1::TraderLlama),
            Species::Wolf(_) => Self::D1(D1::Wolf),
            Species::Cat(_) => Self::D1(D1::Cat),
            Species::Ocelot(_) => Self::D1(D1::Ocelot),
            Species::Camel(_) => Self::D1(D1::Camel),
            Species::Fox(_) => Self::D1(D1::Fox),
            Species::Rabbit(_) => Self::D1(D1::Rabbit),
            Species::Turtle(_) => Self::D1(D1::Turtle),
            Species::Frog(_) => Self::D1(D1::Frog),
            Species::Tadpole(_) => Self::D1(D1::Tadpole),
            Species::Parrot(_) => Self::D1(D1::Parrot),
            Species::Axolotl(_) => Self::D1(D1::Axolotl),
            Species::Goat(_) => Self::D1(D1::Goat),
            Species::PolarBear(_) => Self::D1(D1::PolarBear),
            Species::Bee(_) => Self::D1(D1::Bee),
            Species::Panda(_) => Self::D1(D1::Panda),
            Species::IronGolem(_) => Self::D1(D1::IronGolem),
            Species::SnowGolem(_) => Self::D1(D1::SnowGolem),
            Species::Sniffer(_) => Self::D1(D1::Sniffer),
            Species::Allay(_) => Self::D1(D1::Allay),
            Species::HappyGhast(_) => Self::D1(D1::HappyGhast),
            Species::Nautilus(_) => Self::D1(D1::Nautilus),
            Species::Dolphin(_) => Self::D1(D1::Dolphin),
            Species::Mooshroom(_) => Self::D1(D1::Mooshroom),
            Species::CopperGolem(_) => Self::D1(D1::CopperGolem),
            Species::Villager(_) => Self::E1(E1::Villager),
            Species::WanderingTrader(_) => Self::E1(E1::WanderingTrader),
            Species::Breeze(_) => Self::C2(C2::Breeze),
            Species::Warden(_) => Self::C2(C2::Warden),
            Species::Wither(_) => Self::C1(C1::Wither),
            Species::Creaking(_) => Self::C2(C2::Creaking),
        }
    }

    /// An `Animal` (the breeding core applies).
    const fn is_animal(self) -> bool {
        matches!(
            self,
            Self::Cow
                | Self::Chicken
                | Self::Armadillo
                | Self::Pig
                | Self::Sheep
                // M11d WF/FO/SN/GT/PN/NT/DM: the wolf, fox, sniffer, goat, polar bear, panda,
                // nautilus and mooshroom are Animals.
                // M11d CT: the cat is an Animal (its breeding feeding falls in love like any
                // other animal's).
                // M11d FR: the frog is an Animal.
                // The rest of the official `Animal` subclasses: the horse family and the
                // camels through `AbstractHorse`, the llamas through `AbstractChestedHorse`,
                // the parrot through `TamableAnimal`, and the plain animal kinds.
                | Self::D1(
                    D1::Wolf
                        | D1::Fox
                        | D1::Sniffer
                        | D1::Goat
                        | D1::PolarBear
                        | D1::Panda
                        | D1::Nautilus
                        | D1::Cat
                        | D1::Frog
                        | D1::Mooshroom
                        | D1::Horse
                        | D1::Donkey
                        | D1::Mule
                        | D1::SkeletonHorse
                        | D1::ZombieHorse
                        | D1::Llama
                        | D1::TraderLlama
                        | D1::Ocelot
                        | D1::Camel
                        | D1::Rabbit
                        | D1::Turtle
                        | D1::Parrot
                        | D1::Axolotl
                        | D1::Bee
                        | D1::HappyGhast,
                )
                | Self::C1(C1::Hoglin | C1::Strider | C1::CamelHusk | C1::ZombieNautilus)
        )
    }
}

/// `registerGoals` (and the brain of a brain mob) of a fresh mob of `species`.
pub fn register_goals(species: &Species, ai: &mut MobAi, type_id: i32) {
    match Which::of(species) {
        Which::Zombie => zombie::register_goals(ai, type_id),
        Which::Husk => husk::register_goals(ai, type_id),
        Which::Frostbite => frostbite::register_goals(ai, type_id),
        Which::Skeleton => skeleton::register_goals(ai, type_id),
        Which::Cow => cow::register_goals(ai, type_id),
        Which::Chicken => chicken::register_goals(ai, type_id),
        Which::Armadillo => armadillo::register_goals(ai, type_id),
        Which::Enderman => enderman::register_goals(ai, type_id),
        Which::Slime => slime::register_goals(ai, type_id),
        Which::Creeper => creeper::register_goals(ai, type_id),
        Which::Spider => spider::register_goals(ai, type_id),
        Which::CaveSpider => cave_spider::register_goals(ai, type_id),
        Which::Cod => cod::register_goals(ai),
        Which::Salmon => salmon::register_goals(ai),
        Which::Pufferfish => pufferfish::register_goals(ai),
        Which::TropicalFish => tropical_fish::register_goals(ai),
        Which::Squid | Which::GlowSquid => squid::register_goals(ai),
        Which::Witch => witch::register_goals(ai, type_id),
        Which::Pig => pig::register_goals(ai, type_id),
        Which::Sheep => sheep::register_goals(ai, type_id),
        Which::C1(kind) => c1!(kind, register_goals(ai, type_id)),
        Which::D1(kind) => d1!(kind, register_goals(ai, type_id)),
        Which::E1(kind) => e1!(kind, register_goals(ai, type_id)),
        Which::C2(kind) => c2!(kind, register_goals(ai, type_id)),
        Which::Generic | Which::Bat => {}
    }
}

/// `customServerAiStep`: the armadillo's brain, activity and scute timer, then `Animal`'s
/// love clear.
pub fn custom_server_ai_step(cx: &mut AiCx<'_, '_>, brain: Option<&mut Brain>) {
    let which = Which::of(&cx.mob.mob().species);
    match which {
        Which::Armadillo => armadillo::custom_server_ai_step(cx, brain),
        Which::Enderman => enderman::custom_server_ai_step(cx),
        Which::Bat => bat::custom_server_ai_step(cx),
        Which::C1(kind) => c1!(kind, custom_server_ai_step(cx, brain)),
        Which::D1(kind) => d1!(kind, custom_server_ai_step(cx, brain)),
        Which::E1(kind) => e1!(kind, custom_server_ai_step(cx, brain)),
        Which::C2(kind) => c2!(kind, custom_server_ai_step(cx, brain)),
        _ => {}
    }
    if which.is_animal() {
        breeding::custom_server_ai_step(cx);
    }
}

/// `ate()`: the sheep's wool regrowth (other mobs only raise a game event, not simulated).
pub fn ate(cx: &mut MobCtx<'_>) {
    if Which::of(&cx.mob().species) == Which::Sheep {
        sheep::ate(cx);
    }
}

/// `Animal.playEatingSound` after a feeding: each kind that overrides it plays its own
/// eat sound (the other animals have none).
pub fn play_eating_sound(cx: &mut MobCtx<'_>) {
    if Which::of(&cx.mob().species) == Which::Pig {
        pig::play_eating_sound(cx);
    } else if matches!(cx.mob().species, Species::Strider(_)) {
        strider::play_eating_sound(cx);
    } else if matches!(cx.mob().species, Species::Sniffer(_)) {
        // M11d SN: `Sniffer.playEatingSound` (the eat sound, pitch from the level random).
        sniffer::play_eating_sound(cx);
    } else if matches!(cx.mob().species, Species::Goat(_)) {
        // M11d GT: `Goat.playEatingSound` (the screaming variant's eat sound).
        goat::play_eating_sound(cx);
    } else if matches!(cx.mob().species, Species::Cat(_)) {
        // M11d CT: `Cat.playEatingSound` (the sound variant's eat sound at 1.0/1.0).
        cat::play_eating_sound(cx);
    } else if matches!(cx.mob().species, Species::Frog(_)) {
        // M11d FR: `Frog.playEatingSound` (the level's sound-entity call at volume 2).
        frog::play_eating_sound(cx);
    }
}

/// `getDamageAfterMagicAbsorb`'s species part, after the living reductions: the witch's
/// resistance. `ctx` is the hurt entity's living context.
pub fn damage_after_magic(ctx: &dyn LivingCtx, source: &DamageSource, damage: f32) -> f32 {
    if ctx.entity_type() == "minecraft:witch" {
        witch::after_magic(ctx.entity_id(), source, damage)
    } else {
        damage
    }
}

/// The species part of `aiStep`: the chicken's flapping and egg, the zombie and skeleton
/// conversion trackers.
pub fn ai_step(cx: &mut MobCtx<'_>) {
    if matches!(cx.mob().species, Species::EnderDragon(_)) {
        ender_dragon::ai_step(cx);
        return;
    }
    match Which::of(&cx.mob().species) {
        Which::Zombie => zombie::ai_step(cx),
        Which::Husk => husk::ai_step(cx),
        Which::Frostbite => frostbite::ai_step(cx),
        Which::Skeleton => skeleton::ai_step(cx),
        Which::Chicken => chicken::ai_step(cx),
        Which::Slime => slime::ai_step(cx),
        Which::Pufferfish => pufferfish::ai_step(cx),
        Which::Squid => squid::ai_step(cx),
        Which::GlowSquid => glow_squid::ai_step(cx),
        Which::Generic
        | Which::Cow
        | Which::Armadillo
        | Which::Creeper
        | Which::Spider
        | Which::CaveSpider
        | Which::Enderman
        | Which::Witch
        | Which::Pig
        | Which::Sheep
        | Which::Cod
        | Which::Salmon
        | Which::TropicalFish
        | Which::Bat => {}
        Which::C1(kind) => c1!(kind, ai_step(cx)),
        Which::D1(kind) => d1!(kind, ai_step(cx)),
        Which::E1(kind) => e1!(kind, ai_step(cx)),
        Which::C2(kind) => c2!(kind, ai_step(cx)),
    }
}

/// The species part of `actuallyHurt` after a hurt: `Animal`'s love reset, then the
/// armadillo's roll-up. Both come before a killing hurt's death sequence.
pub fn on_hurt(cx: &mut MobCtx<'_>, source: &DamageSource, outcome: &HurtOutcome) {
    if matches!(cx.mob().species, Species::EnderDragon(_)) {
        ender_dragon::on_hurt(cx, source, outcome);
        return;
    }
    let which = Which::of(&cx.mob().species);
    if which.is_animal() {
        breeding::on_hurt(cx, source, outcome);
    }
    if which == Which::Armadillo {
        armadillo::on_hurt(cx, source, outcome);
    }
    if let Which::C1(kind) = which {
        c1!(kind, on_hurt(cx, source, outcome));
    }
    if let Which::D1(kind) = which {
        d1!(kind, on_hurt(cx, source, outcome));
    }
    if let Which::E1(kind) = which {
        e1!(kind, on_hurt(cx, source, outcome));
    }
    if let Which::C2(kind) = which {
        c2!(kind, on_hurt(cx, source, outcome));
    }
}

/// The species part of `hurtServer` once the living `hurtServer` returned, so after a killing
/// hurt's death sequence: the zombie's and husk's reinforcements, the squids' ink and the glow
/// squid's darkness.
pub fn after_hurt(cx: &mut MobCtx<'_>, source: &DamageSource, outcome: &HurtOutcome) {
    match Which::of(&cx.mob().species) {
        Which::Zombie => zombie::on_hurt(cx, source, outcome),
        Which::Husk => husk::on_hurt(cx, source, outcome),
        Which::Frostbite => frostbite::on_hurt(cx, source, outcome),
        Which::Enderman => enderman::after_hurt(cx, source, outcome),
        Which::Squid => squid::after_hurt(cx, source, outcome),
        Which::GlowSquid => glow_squid::after_hurt(cx, source, outcome),
        Which::C1(kind) => c1!(kind, after_hurt(cx, source, outcome)),
        Which::D1(kind) => d1!(kind, after_hurt(cx, source, outcome)),
        Which::E1(kind) => e1!(kind, after_hurt(cx, source, outcome)),
        Which::C2(kind) => c2!(kind, after_hurt(cx, source, outcome)),
        _ => {}
    }
}

/// `Entity.setCustomName`'s species part (the override): a vindicator named "Johnny"
/// becomes a Johnny, whose target goal then hunts every attackable living entity.
pub fn set_custom_name(species: &mut Species, name: &plank_types::TextComponent) {
    if let Species::Vindicator(data) = species {
        vindicator::set_custom_name(data, name);
    }
}

/// `setItemSlot`'s species part: the skeleton's `reassessWeaponGoal`.
pub fn on_equip(ai: Option<&mut MobAi>, cx: &mut MobCtx<'_>, slot: EquipmentSlot) {
    match Which::of(&cx.mob().species) {
        // `AbstractSkeleton.reassessWeaponGoal`: the skeleton and its variants (M11c1).
        Which::Skeleton | Which::C1(C1::Stray | C1::Bogged | C1::Parched | C1::WitherSkeleton) => {
            skeleton::on_equip(ai, cx, slot);
        }
        // M11c1 CU: the sulfur cube's body slot rebuilds its goals.
        Which::C1(C1::SulfurCube) => sulfur_cube::on_equip(ai, cx, slot),
        _ => {}
    }
}

/// `Shearable.shear(level, SoundSource.BLOCKS, tool)` for a dispenser: the mob `id`
/// (a sheep, mooshroom, snow golem, copper golem, bogged or sulfur cube) is sheared
/// as its species' shear does it — for the copper golem and the sulfur cube that
/// takes a worn item off (the antenna, the body item). The generic equipment
/// shearing of the player interaction is player-only and does not run here, as
/// officially. Whether anything was sheared.
pub fn shear_for_dispenser(world: &mut dyn BlockWorld, id: i32) -> bool {
    let shearable = world
        .context_ref()
        .entities
        .get(id)
        .is_some_and(|entity| match &entity.kind {
            crate::entity::EntityKind::Mob(mob) => {
                entity.base.is_alive()
                    && mob.living.health > 0.0
                    && matches!(
                        mob.species,
                        Species::Sheep(_)
                            | Species::Mooshroom(_)
                            | Species::SnowGolem(_)
                            | Species::CopperGolem(_)
                            | Species::Bogged(_)
                            | Species::SulfurCube(_)
                    )
            }
            _ => false,
        });
    if !shearable {
        return false;
    }
    let mut cx = MobCtx {
        world: &mut *world,
        players: &mut crate::entity::players::NoPlayers,
        id,
    };
    match &cx.mob().species {
        Species::Sheep(_) => sheep::shear_for_dispenser(&mut cx),
        Species::Mooshroom(_) => mooshroom::shear_for_dispenser(&mut cx),
        Species::SnowGolem(_) => snow_golem::shear_for_dispenser(&mut cx),
        Species::CopperGolem(_) => copper_golem::shear_for_dispenser(&mut cx),
        Species::Bogged(_) => bogged::shear_for_dispenser(&mut cx),
        Species::SulfurCube(_) => sulfur_cube::shear_for_dispenser(&mut cx),
        _ => false,
    }
}

/// The entity interaction with a mob: first the generic equipment-shearing path (shears
/// take a shearable worn item off, ahead of every kind's own branches), then `mobInteract`,
/// which posts `entity_interact` at a living mob when it consumes the click.
pub fn interact(cx: &mut MobCtx<'_>, player: i32, hand: Hand) -> InteractionResult {
    // The entity interaction's equipment-shearing branch, ahead of every kind's own
    // interaction (mounting included), as the official path is.
    if super::equipment_shear::interact(cx, player, hand) {
        return InteractionResult::Success(crate::interaction::use_on::SwingSource::Client);
    }
    // Read first: the interaction may take the mob out of the level (a bucketed fish).
    let position = cx
        .entity()
        .filter(|_| cx.is_alive())
        .map(|entity| entity.base.pos);
    let result = mob_interact(cx, player, hand);
    if result.consumes_action()
        && let Some(position) = position
    {
        super::leash::post_by_player(
            cx.world,
            GameEvent::ENTITY_INTERACT,
            position,
            EntityRef::Player(player),
        );
    }
    result
}

/// `mobInteract`: milking and brushing, else the breeding core for animals. A kind
/// that answers [`InteractionResult::PassNoSuper`] returned without calling its
/// super, so the breeding core is skipped and the caller sees a plain `Pass`.
fn mob_interact(cx: &mut MobCtx<'_>, player: i32, hand: Hand) -> InteractionResult {
    let which = Which::of(&cx.mob().species);
    let result = match which {
        Which::Cow => cow::interact(cx, player, hand),
        Which::Chicken => chicken::interact(cx, player, hand),
        Which::Armadillo => armadillo::interact(cx, player, hand),
        Which::Creeper => creeper::interact(cx, player, hand),
        Which::Cod | Which::Salmon | Which::Pufferfish | Which::TropicalFish => {
            fish::bucket_pickup(cx, player, hand)
        }
        Which::Pig => pig::interact(cx, player, hand),
        Which::Sheep => sheep::interact(cx, player, hand),
        Which::Generic
        | Which::Zombie
        | Which::Husk
        | Which::Frostbite
        | Which::Skeleton
        | Which::Spider
        | Which::CaveSpider
        | Which::Enderman
        | Which::Slime
        | Which::Witch
        | Which::Squid
        | Which::GlowSquid
        | Which::Bat => InteractionResult::Pass,
        Which::C1(kind) => c1!(kind, interact(cx, player, hand)),
        Which::D1(kind) => d1!(kind, interact(cx, player, hand)),
        Which::E1(kind) => e1!(kind, interact(cx, player, hand)),
        Which::C2(kind) => c2!(kind, interact(cx, player, hand)),
    };
    // A kind that answered `Pass` without calling its super (an uneaten `fedFood`, an
    // untamed skeleton horse): the caller sees a plain `Pass` and the item's own use
    // goes on, but the shared `Animal` path below never runs for it.
    if result == InteractionResult::PassNoSuper {
        return InteractionResult::Pass;
    }
    if result == InteractionResult::Pass && which.is_animal() {
        let bred = breeding::interact(cx, player, hand);
        // `interactOn` then tries the item on the mob: in 26.3 `DyeItem.interactLivingEntity`
        // dyes the sheep after its own interaction. 26.4 already did it in
        // `Sheep.mobInteract`, before the breeding path.
        if bred == InteractionResult::Pass
            && which == Which::Sheep
            && plank_data::game_data::current() != plank_data::GameVersion::V26_4
        {
            return sheep::dye(cx, player, hand);
        }
        return bred;
    }
    result
}

/// The mob's sound events (variants, babies, the scared armadillo).
pub fn sounds(mob: &Mob, type_id: i32) -> MobSoundSet {
    if matches!(mob.species, Species::EnderDragon(_)) {
        return ender_dragon::sounds(mob, type_id);
    }
    match Which::of(&mob.species) {
        Which::Zombie => zombie::sounds(mob, type_id),
        Which::Husk => husk::sounds(mob, type_id),
        Which::Frostbite => frostbite::sounds(mob, type_id),
        Which::Skeleton => skeleton::sounds(mob, type_id),
        Which::Cow => cow::sounds(mob, type_id),
        Which::Chicken => chicken::sounds(mob, type_id),
        Which::Armadillo => armadillo::sounds(mob, type_id),
        Which::Enderman => enderman::sounds(mob, type_id),
        Which::Slime => slime::sounds(mob, type_id),
        Which::Creeper => creeper::sounds(mob, type_id),
        Which::Spider => spider::sounds(mob, type_id),
        Which::CaveSpider => cave_spider::sounds(mob, type_id),
        Which::Bat => bat::sounds(mob, type_id),
        Which::Cod => cod::sounds(mob, type_id),
        Which::Salmon => salmon::sounds(mob, type_id),
        Which::Pufferfish => pufferfish::sounds(mob, type_id),
        Which::TropicalFish => tropical_fish::sounds(mob, type_id),
        Which::Witch => witch::sounds(mob, type_id),
        Which::Pig => pig::sounds(mob, type_id),
        Which::Sheep => sheep::sounds(mob, type_id),
        Which::Generic | Which::Squid | Which::GlowSquid => MobSoundSet::default(),
        Which::C1(kind) => c1!(kind, sounds(mob, type_id)),
        Which::D1(kind) => d1!(kind, sounds(mob, type_id)),
        Which::E1(kind) => e1!(kind, sounds(mob, type_id)),
        Which::C2(kind) => c2!(kind, sounds(mob, type_id)),
    }
}

/// `isFood` of one mob: the nautilus family's food depends on its tame and baby
/// state ([`abstract_nautilus::is_food_for`]); every other kind reads its tag.
pub fn is_food_for_mob(mob: &Mob, type_id: i32, item: ItemId) -> bool {
    match &mob.species {
        Species::Nautilus(_) | Species::ZombieNautilus(_) => {
            abstract_nautilus::is_food_for(mob, item)
        }
        _ => is_food(type_id, item),
    }
}

/// `isFood`: whether `item` is food for mobs of type `type_id`.
pub fn is_food(type_id: i32, item: ItemId) -> bool {
    match crate::entity::types::type_name(type_id) {
        Some("minecraft:cow") => cow::is_food(item),
        Some("minecraft:chicken") => chicken::is_food(item),
        Some("minecraft:armadillo") => armadillo::is_food(item),
        Some("minecraft:pig") => pig::is_food(item),
        Some("minecraft:sheep") => sheep::is_food(item),
        _ => match Which::of(&Species::for_type(type_id)) {
            Which::C1(kind) => c1!(kind, is_food(item)),
            Which::D1(kind) => d1!(kind, is_food(item)),
            Which::E1(kind) => e1!(kind, is_food(item)),
            Which::C2(kind) => c2!(kind, is_food(item)),
            _ => false,
        },
    }
}

/// `getBaseExperienceReward`: Monster, Animal, the baby zombie, the chicken jockey.
pub fn experience_reward(cx: &mut MobCtx<'_>) -> i32 {
    match Which::of(&cx.mob().species) {
        Which::Zombie => zombie::experience_reward(cx),
        Which::Husk => husk::experience_reward(cx),
        Which::Frostbite => frostbite::experience_reward(cx),
        Which::Skeleton => skeleton::experience_reward(cx),
        Which::Cow => cow::experience_reward(cx),
        Which::Chicken => chicken::experience_reward(cx),
        Which::Armadillo => armadillo::experience_reward(cx),
        Which::Enderman | Which::Slime => super::drops::base_experience_reward(cx),
        Which::Creeper => creeper::experience_reward(cx),
        Which::Spider => spider::experience_reward(cx),
        Which::CaveSpider => cave_spider::experience_reward(cx),
        Which::Cod | Which::Salmon | Which::Pufferfish | Which::TropicalFish => {
            super::drops::base_experience_reward(cx)
        }
        Which::Squid | Which::GlowSquid => squid::experience_reward(cx),
        Which::Witch => witch::experience_reward(cx),
        Which::Pig => pig::experience_reward(cx),
        Which::Sheep => sheep::experience_reward(cx),
        Which::Generic | Which::Bat => 0,
        Which::C1(kind) => c1!(kind, experience_reward(cx)),
        Which::D1(kind) => d1!(kind, experience_reward(cx)),
        Which::E1(kind) => e1!(kind, experience_reward(cx)),
        Which::C2(kind) => c2!(kind, experience_reward(cx)),
    }
}

/// `LivingEntity.getWaterSlowDown`'s species part: the skeleton horse swims with 0.96, every
/// other mob with vanilla's 0.8.
pub fn water_slow_down(mob: &Mob) -> f32 {
    if matches!(mob.species, Species::SkeletonHorse(_)) {
        0.96
    } else {
        0.8
    }
}

/// `AgeableMob.canAgeUp`'s species part: the skeleton horse and the zombie horse never age up.
pub fn can_age_up(mob: &Mob) -> bool {
    !matches!(
        mob.species,
        Species::SkeletonHorse(_) | Species::ZombieHorse(_)
    )
}

/// `canMate`'s breed class: the exact same species by default; the horse family accepts a
/// horse and a donkey pair (both ways), while a mule or an undead horse never mates.
pub fn breed_class_matches(own: &Species, other: &Species) -> bool {
    match own {
        Species::Horse(_) | Species::Donkey(_) => {
            matches!(other, Species::Horse(_) | Species::Donkey(_))
        }
        // The breed goal searches the initiating llama's own class: a plain llama
        // takes any `Llama` (a trader llama is one); a trader llama searches only
        // trader llamas.
        Species::Llama(_) => matches!(other, Species::Llama(_) | Species::TraderLlama(_)),
        Species::TraderLlama(_) => matches!(other, Species::TraderLlama(_)),
        Species::Mule(_) | Species::SkeletonHorse(_) | Species::ZombieHorse(_) => false,
        own => std::mem::discriminant(own) == std::mem::discriminant(other),
    }
}

/// `canMate(partner)`'s kind part after the shared checks (the sniffer's states). Neutral
/// for the other kinds.
pub fn can_mate(cx: &MobCtx<'_>, partner: i32) -> bool {
    match Which::of(&cx.mob().species) {
        // A kind-specific hook: dispatched directly, not through the shared hook macro.
        Which::D1(kind) => kind.hooks().can_mate(cx, partner),
        _ => true,
    }
}

/// `canFallInLove`: animals through the breeding core.
pub fn can_fall_in_love(mob: &Mob) -> bool {
    Which::of(&mob.species).is_animal()
        && breeding::can_fall_in_love(mob)
        && hoglin::allows_love(mob)
        // M11c1 MR: the camel husk never falls in love.
        && !matches!(mob.species, Species::CamelHusk(_))
        // `ZombieHorse.canFallInLove` and `HappyGhast.canFallInLove` are false.
        && !matches!(
            mob.species,
            Species::ZombieHorse(_) | Species::HappyGhast(_)
        )
        // M11d TT: a turtle carrying an egg cannot fall in love.
        && turtle::allows_love(mob)
}

/// `getMaxHeadYRot`: 75, the armadillo's own.
pub fn max_head_yaw(mob: &Mob) -> f32 {
    match Which::of(&mob.species) {
        Which::Armadillo => armadillo::max_head_yaw(mob),
        Which::C1(kind) => c1!(kind, max_head_yaw(mob)),
        Which::D1(kind) => d1!(kind, max_head_yaw(mob)),
        Which::E1(kind) => e1!(kind, max_head_yaw(mob)),
        Which::C2(kind) => c2!(kind, max_head_yaw(mob)),
        _ => DEFAULT_MAX_HEAD_YAW,
    }
}

/// `getMaxHeadXRot`: 180 for the guardians and the shulker (M11c1 GS), 40 otherwise.
pub fn max_head_pitch(mob: &Mob) -> f32 {
    if guardian::is_guardian(&mob.species) || shulker::is_shulker(&mob.species) {
        guardian::MAX_HEAD_X_ROT
    } else if matches!(mob.species, Species::Dolphin(_)) {
        // M11d DM: `Dolphin.getMaxHeadXRot`.
        dolphin::MAX_HEAD_ROT
    } else {
        crate::entity::ai::control::DEFAULT_MAX_HEAD_X_ROT
    }
}

/// `performRangedAttack(target, power)`: the skeleton's shot, the witch's potion; other mobs
/// do nothing.
pub fn perform_ranged_attack(cx: &mut AiCx<'_, '_>, target: EntityRef, power: f32) {
    match Which::of(&cx.mob.mob().species) {
        Which::Skeleton => skeleton::perform_ranged_attack(cx, target, power),
        Which::Frostbite => frostbite::perform_ranged_attack(cx, target, power),
        Which::Witch => {
            let _ = witch::perform_ranged_attack(cx, target, power);
        }
        Which::C1(kind) => c1!(kind, perform_ranged_attack(cx, target, power)),
        Which::D1(kind) => d1!(kind, perform_ranged_attack(cx, target, power)),
        Which::E1(kind) => e1!(kind, perform_ranged_attack(cx, target, power)),
        Which::C2(kind) => c2!(kind, perform_ranged_attack(cx, target, power)),
        _ => {}
    }
}

// =============================================================================================
// M11b species hooks into the shared mob code (one dispatch per hook point)
// =============================================================================================

/// The species of the mob in `cx`, `None` once it left the store.
fn stored_which(cx: &MobCtx<'_>) -> Option<Which> {
    match &cx.entity()?.kind {
        crate::entity::EntityKind::Mob(mob) => Some(Which::of(&mob.species)),
        _ => None,
    }
}

/// The species part of `tick` before the living tick: `Creeper.tick`'s swell and explosion,
/// `AbstractCubeMob.tick`'s squish step, the pufferfish's puff. `true` when the mob left the
/// level (the rest of its tick is skipped).
pub fn pre_tick(cx: &mut MobCtx<'_>) -> bool {
    match stored_which(cx) {
        Some(Which::Creeper) => creeper::tick(cx),
        Some(Which::Slime) => {
            slime::before_tick(cx.world, cx.id);
            false
        }
        Some(Which::Pufferfish) => {
            pufferfish::pre_tick(cx);
            false
        }
        Some(Which::C1(kind)) => c1!(kind, pre_tick(cx)),
        Some(Which::D1(kind)) => d1!(kind, pre_tick(cx)),
        Some(Which::E1(kind)) => e1!(kind, pre_tick(cx)),
        Some(Which::C2(kind)) => c2!(kind, pre_tick(cx)),
        _ => false,
    }
}

/// The species part of `tick` after the living tick: `Spider.tick`'s climbing flag,
/// `AbstractCubeMob.tick`'s landing squish, `Bat.tick`'s tail, a schooling fish's school
/// check.
pub fn post_tick(cx: &mut MobCtx<'_>) {
    match stored_which(cx) {
        Some(Which::Spider | Which::CaveSpider) => spider::tick(cx.world, cx.id),
        Some(Which::Slime) => slime::after_tick(cx.world, cx.players, cx.id),
        Some(Which::Bat) => bat::after_tick(cx.world, cx.id),
        Some(Which::Cod | Which::Salmon | Which::Pufferfish | Which::TropicalFish) => {
            fish::post_tick(cx.world, cx.id);
        }
        Some(Which::C1(kind)) => c1!(kind, post_tick(cx)),
        Some(Which::D1(kind)) => d1!(kind, post_tick(cx)),
        Some(Which::E1(kind)) => e1!(kind, post_tick(cx)),
        Some(Which::C2(kind)) => c2!(kind, post_tick(cx)),
        _ => {}
    }
}

/// The species part of `baseTick` after the mob's, with `pre_tick_air` the air before the base
/// tick and `in_water` its `wasTouchingWater`: the fish's `WaterAnimal.handleAirSupply`, the
/// squids' `AgeableWaterCreature` one.
pub fn after_base_tick(world: &mut dyn BlockWorld, id: i32, pre_tick_air: i32, in_water: bool) {
    let (fish, squid, nautilus) = match world.context_ref().entities.get(id).map(|e| &e.kind) {
        Some(crate::entity::EntityKind::Mob(mob)) => (
            fish::is_fish(&mob.species),
            // M11d DM: the dolphin overrides `handleAirSupply` to do nothing (its air never
            // drops; the moistness does).
            mob.species.is_ageable_water_creature() && !matches!(mob.species, Species::Dolphin(_)),
            mob.species.nautilus_base().is_some(),
        ),
        _ => (false, false, false),
    };
    if fish {
        fish::handle_air_supply(world, id, pre_tick_air);
    } else if squid {
        squid::handle_air_supply(world, id, pre_tick_air, in_water);
    } else if nautilus {
        // M11d NT: the nautilus's own air supply.
        abstract_nautilus::handle_air_supply(world, id, pre_tick_air, in_water);
    }
}

/// The species' part of `aiStep` before `LivingEntity.aiStep`: the enderman's, the witch's
/// drinking, particles and no-action time, the fish's flop, then `Monster.aiStep`'s
/// `updateNoActionTime` (a monster whose light-dependent value is above 0.5 idles two more
/// ticks; the witch, a raider, always adds 2 in its own step).
pub fn pre_ai_step(cx: &mut MobCtx<'_>) {
    if matches!(cx.mob().species, Species::EnderDragon(_)) {
        ender_dragon::pre_ai_step(cx);
        return;
    }
    let which = Which::of(&cx.mob().species);
    match which {
        Which::Enderman => enderman::before_ai_step(cx),
        Which::Witch => witch::ai_step_pre(cx),
        Which::C1(kind) => c1!(kind, pre_ai_step(cx)),
        Which::D1(kind) => d1!(kind, pre_ai_step(cx)),
        Which::E1(kind) => e1!(kind, pre_ai_step(cx)),
        Which::C2(kind) => c2!(kind, pre_ai_step(cx)),
        _ if fish::is_fish(&cx.mob().species) => fish::flop(cx),
        _ => {}
    }
    if cx.entity().is_none() {
        return;
    }
    // M11c1: every new `Monster` but the raiders, whose `Raider.aiStep` adds its own (IP).
    let monster = matches!(
        which,
        Which::Zombie
            | Which::Husk
            | Which::Frostbite
            | Which::Skeleton
            | Which::Creeper
            | Which::Spider
            | Which::CaveSpider
            | Which::Enderman
    ) || (matches!(which, Which::C1(_) | Which::C2(_))
        && cx.mob().species.is_monster()
        && cx.mob().species.raider().is_none());
    if monster && cx.entity().is_some() && spider::light_magic_value(cx) > 0.5 {
        let body = &mut cx.mob_mut().mob.body;
        body.no_action_time = body.no_action_time.wrapping_add(2);
    }
}

/// `LivingEntity.aiStep`'s tail for a water-sensitive mob (`isSensitiveToWater`: the
/// enderman): 1 drown damage in water or rain.
pub fn hurt_by_water(cx: &mut MobCtx<'_>) {
    match Which::of(&cx.mob().species) {
        Which::Enderman => enderman::hurt_by_water(cx),
        Which::C1(kind) => c1!(kind, hurt_by_water(cx)),
        Which::D1(kind) => d1!(kind, hurt_by_water(cx)),
        Which::E1(kind) => e1!(kind, hurt_by_water(cx)),
        Which::C2(kind) => c2!(kind, hurt_by_water(cx)),
        _ => {}
    }
}

/// The species' own move control (the slime's `CubeMobMoveControl`, the fish's, the smooth
/// swimming one), with the navigation's `isDone` before it: whether it ran instead of the
/// default one.
pub fn move_control_tick(
    cx: &mut MobCtx<'_>,
    moves: &mut MoveControl,
    jump: &mut crate::entity::ai::control::JumpControl,
    nav_done: bool,
) -> bool {
    if let Some(smooth) = smooth_swimming(&cx.mob().species) {
        smooth.tick(moves, cx, nav_done);
        return true;
    }
    if let Which::C1(kind) = Which::of(&cx.mob().species) {
        return c1!(kind, move_control_tick(cx, moves, jump, nav_done));
    }
    if let Which::D1(kind) = Which::of(&cx.mob().species) {
        return d1!(kind, move_control_tick(cx, moves, jump, nav_done));
    }
    if let Which::E1(kind) = Which::of(&cx.mob().species) {
        return e1!(kind, move_control_tick(cx, moves, jump, nav_done));
    }
    if let Which::C2(kind) = Which::of(&cx.mob().species) {
        return c2!(kind, move_control_tick(cx, moves, jump, nav_done));
    }
    let species = &cx.mob().species;
    if Which::of(species) == Which::Slime {
        slime::move_control_tick(cx, moves, jump);
        return true;
    }
    if fish::is_fish(species) {
        fish::move_control_tick(moves, cx, nav_done);
        return true;
    }
    false
}

/// The species' `JumpControl.tick`: whether it ran instead of the default one. A kind-specific
/// control override, dispatched directly like the guardian's move control.
pub fn jump_control_tick(
    cx: &mut MobCtx<'_>,
    jump: &mut crate::entity::ai::control::JumpControl,
) -> bool {
    if let Which::D1(D1::Rabbit) = Which::of(&cx.mob().species) {
        rabbit::jump_control_tick(cx, jump);
        return true;
    }
    false
}

/// The species' `jumpFromGround`: whether it replaced the living jump. Dispatched directly
/// like [`jump_control_tick`].
pub fn jump_from_ground(
    world: &mut dyn crate::world::BlockWorld,
    id: i32,
    ai: Option<&mut MobAi>,
) -> bool {
    let is_rabbit = {
        let Some(entity) = world.context_ref().entities.get(id) else {
            return false;
        };
        let crate::entity::EntityKind::Mob(mob) = &entity.kind else {
            return false;
        };
        matches!(Which::of(&mob.species), Which::D1(D1::Rabbit))
    };
    if is_rabbit {
        return rabbit::jump_from_ground(world, id, ai);
    }
    false
}

/// The smooth swimming move control of a species that has one, with vanilla's constructor
/// arguments: the frog, tadpole and dolphin share 85/10/0.02/0.1 with gravity; the nautilus
/// family 85/10/0.011/0.0 with gravity; the axolotl 85/10/0.1/0.5 without it (its own control
/// also does nothing while it plays dead, a state AX owns).
fn smooth_swimming(species: &Species) -> Option<SmoothSwimming> {
    match species {
        Species::Frog(_) | Species::Tadpole(_) | Species::Dolphin(_) => {
            Some(SmoothSwimming::new(85.0, 10.0, 0.02, 0.1, true))
        }
        Species::Nautilus(_) | Species::ZombieNautilus(_) => {
            Some(SmoothSwimming::new(85.0, 10.0, 0.011, 0.0, true))
        }
        Species::Axolotl(_) => Some(SmoothSwimming::new(85.0, 10.0, 0.1, 0.5, false)),
        _ => None,
    }
}

/// The species' `hurtServer` part before the living one (the enderman's projectile and potion
/// evasion): `Some` answers the hurt without the living pipeline.
pub fn before_hurt(
    world: &mut dyn crate::world::BlockWorld,
    id: i32,
    source: &DamageSource,
    amount: f32,
) -> Option<HurtOutcome> {
    let entity = world.context_ref().entities.get(id)?;
    match &entity.kind {
        crate::entity::EntityKind::Mob(mob) if matches!(mob.species, Species::Enderman(_)) => {
            enderman::before_hurt(world, id, source, amount)
        }
        crate::entity::EntityKind::Mob(mob) if matches!(mob.species, Species::EnderDragon(_)) => {
            ender_dragon::before_hurt(world, id, source, amount)
        }
        crate::entity::EntityKind::Mob(mob) => match Which::of(&mob.species) {
            Which::C1(kind) => c1!(kind, before_hurt(world, id, source, amount)),
            Which::D1(kind) => d1!(kind, before_hurt(world, id, source, amount)),
            Which::E1(kind) => e1!(kind, before_hurt(world, id, source, amount)),
            Which::C2(kind) => c2!(kind, before_hurt(world, id, source, amount)),
            _ => None,
        },
        _ => None,
    }
}

/// The species' part of `remove` (the dying slime's split), before the record leaves.
pub fn before_remove(world: &mut dyn crate::world::BlockWorld, id: i32) {
    let is_slime = matches!(
        world.context_ref().entities.get(id).map(|e| &e.kind),
        Some(crate::entity::EntityKind::Mob(mob)) if mob.species.cube().is_some()
    );
    if is_slime {
        slime::split_on_remove(world, id);
    }
    let which = match world.context_ref().entities.get(id).map(|e| &e.kind) {
        Some(crate::entity::EntityKind::Mob(mob)) => Which::of(&mob.species),
        _ => Which::Generic,
    };
    match which {
        Which::C1(kind) => c1!(kind, before_remove(world, id)),
        Which::C2(kind) => c2!(kind, before_remove(world, id)),
        _ => {}
    }
    if let Which::C2(kind) = which {
        c2!(kind, before_remove(world, id));
    }
    if let Which::D1(kind) = which {
        d1!(kind, before_remove(world, id));
    }
    if let Which::E1(kind) = which {
        e1!(kind, before_remove(world, id));
    }
}

/// The species' part of `setTarget` once the target changed (the enderman's).
pub fn on_target_set(cx: &mut MobCtx<'_>) {
    if cx.entity().is_none() {
        return;
    }
    match Which::of(&cx.mob().species) {
        Which::Enderman => enderman::on_target_set(cx),
        Which::C1(kind) => c1!(kind, on_target_set(cx)),
        Which::D1(kind) => d1!(kind, on_target_set(cx)),
        Which::E1(kind) => e1!(kind, on_target_set(cx)),
        Which::C2(kind) => c2!(kind, on_target_set(cx)),
        _ => {}
    }
}

/// The species part of `causeFallDamage` after the living fall damage of a landing from
/// `distance` (the creeper's fuse).
pub fn on_fall(cx: &mut MobCtx<'_>, distance: f64) {
    match stored_which(cx) {
        Some(Which::Creeper) => creeper::on_fall(cx, distance),
        Some(Which::C2(C2::Breeze)) => breeze::on_fall(cx, distance),
        _ => {}
    }
}

/// The fall rule of a species' `checkFallDamage`: a no-op for the parrot, bat, ghast, happy
/// ghast, allay, bee and phantom; the strider resets in lava; everything else is the base
/// landing.
pub fn fall_kind_of_species(species: &Species) -> crate::entity::physics::movement::FallKind {
    use crate::entity::physics::movement::FallKind;

    match species {
        Species::Parrot(_)
        | Species::Bat(_)
        | Species::Ghast(_)
        | Species::HappyGhast(_)
        | Species::Allay(_)
        | Species::Bee(_)
        | Species::Phantom(_) => FallKind::None,
        Species::Strider(_) => FallKind::Strider,
        _ => FallKind::Entity,
    }
}

/// Whether the species' `checkFallDamage` is a no-op, so a landing hurts nothing: the
/// parrot, the bat, the ghast, the happy ghast, the allay, the bee and the phantom.
pub fn ignores_fall_damage(world: &dyn BlockWorld, id: i32) -> bool {
    let species = world
        .context_ref()
        .entities
        .get(id)
        .and_then(|entity| match &entity.kind {
            crate::entity::EntityKind::Mob(mob) => Some(&mob.species),
            _ => None,
        });
    species.is_some_and(|species| {
        fall_kind_of_species(species) == crate::entity::physics::movement::FallKind::None
    })
}

/// The constructor's species draws from `E` after the goals (a schooling fish's flock follow
/// delay).
pub fn constructor_draws(species: &Species, ai: &mut MobAi, e: &mut JavaRandom) {
    if species.school().is_some() {
        fish::constructor_draws(ai, e);
    }
    match Which::of(species) {
        Which::C1(kind) => c1!(kind, constructor_draws(ai, e)),
        Which::C2(kind) => c2!(kind, constructor_draws(ai, e)),
        _ => {}
    }
    if let Which::C2(kind) = Which::of(species) {
        c2!(kind, constructor_draws(ai, e));
    }
    if let Which::D1(kind) = Which::of(species) {
        d1!(kind, constructor_draws(ai, e));
    }
    if let Which::E1(kind) = Which::of(species) {
        e1!(kind, constructor_draws(ai, e));
    }
}

/// `getMaxSpawnClusterSize`: the fish's, else the mob's 4.
pub fn max_spawn_cluster_size(species: &Species) -> i32 {
    // M11c1 IP: `Pillager.getMaxSpawnClusterSize`.
    if matches!(species, Species::Pillager(_)) {
        return 1;
    }
    fish::max_spawn_cluster_size(species).unwrap_or(4)
}

/// `isMaxGroupSizeReached(groupSize)`: a rare tropical fish's group ends; never otherwise.
pub fn is_max_group_size_reached(species: &Species, group_size: i32) -> bool {
    let _ = group_size;
    fish::is_max_group_size_reached(species)
}

/// Whether the species overrides `travel` ([`travel`]).
pub fn overrides_travel(mob: &Mob) -> bool {
    if matches!(mob.species, Species::EnderDragon(_)) {
        return ender_dragon::overrides_travel(mob);
    }
    match Which::of(&mob.species) {
        Which::Squid | Which::GlowSquid => true,
        Which::C1(kind) => c1!(kind, overrides_travel(mob)),
        Which::D1(kind) => d1!(kind, overrides_travel(mob)),
        Which::E1(kind) => e1!(kind, overrides_travel(mob)),
        Which::C2(kind) => c2!(kind, overrides_travel(mob)),
        _ => false,
    }
}

/// The species' own `travel` of the stored mob `id` (the squids': [`squid::travel`]; an
/// M11c1 kind's own); the landing with a fall it made.
pub fn travel(
    world: &mut dyn crate::world::BlockWorld,
    players: &mut dyn crate::entity::players::PlayerPort,
    id: i32,
) -> Option<crate::entity::physics::movement::Landing> {
    let is_dragon = matches!(
        world.context_ref().entities.get(id).map(|e| &e.kind),
        Some(crate::entity::EntityKind::Mob(mob)) if matches!(mob.species, Species::EnderDragon(_))
    );
    if is_dragon {
        return ender_dragon::travel(world, players, id);
    }
    let which = match world.context_ref().entities.get(id).map(|e| &e.kind) {
        Some(crate::entity::EntityKind::Mob(mob)) => Which::of(&mob.species),
        _ => return None,
    };
    match which {
        Which::C1(kind) => c1!(kind, travel(world, id)),
        Which::D1(kind) => d1!(kind, travel(world, id)),
        Which::E1(kind) => e1!(kind, travel(world, id)),
        Which::C2(kind) => c2!(kind, travel(world, id)),
        _ => squid::travel(world, id),
    }
}

// =============================================================================================
// M11d SK-R: the riding hooks (one dispatch each)
// =============================================================================================

/// `getRiddenInput(controller, selfInput)` of a player-controlled mob: the kind's steering
/// vector. The pig and the strider steer forward only, a camel through its hook; every other
/// species gets the neutral default (the rider's strafe and forward).
pub fn ridden_input(mob: &Mob, input: crate::entity::riding::RideInput, game_time: i64) -> Vec3 {
    match Which::of(&mob.species) {
        Which::Pig => pig::ridden_input(mob, input),
        Which::C1(C1::Strider) => strider::ridden_input(mob, input),
        Which::C1(C1::CamelHusk) => camel_husk::ridden_input(mob, input, game_time),
        Which::C1(C1::ZombieNautilus) => zombie_nautilus::ridden_input(mob, input, game_time),
        Which::D1(kind) => kind.hooks().ridden_input(mob, input, game_time),
        Which::E1(kind) => kind.hooks().ridden_input(mob, input, game_time),
        _ => Vec3::new(f64::from(input.xxa()), 0.0, f64::from(input.zza())),
    }
}

/// `getRiddenSpeed(controller)` of a player-controlled mob: the kind's speed. The neutral
/// default is the mob's current speed. `rider_sprinting` is the controller's sprint key.
pub fn ridden_speed(mob: &Mob, rider_sprinting: bool) -> f32 {
    match Which::of(&mob.species) {
        Which::Pig => pig::ridden_speed(mob),
        Which::C1(C1::Strider) => strider::ridden_speed(mob),
        Which::C1(C1::CamelHusk) => camel_husk::ridden_speed(mob, rider_sprinting),
        Which::C1(C1::ZombieNautilus) => zombie_nautilus::ridden_speed(mob, rider_sprinting),
        Which::D1(kind) => kind.hooks().ridden_speed(mob, rider_sprinting),
        Which::E1(kind) => kind.hooks().ridden_speed(mob, rider_sprinting),
        _ => mob.mob.body.speed,
    }
}

/// `tickRidden(controller, riddenInput)`: the kind's ridden step of the controlled mob.
pub fn tick_ridden(cx: &mut MobCtx<'_>, rider: i32, input: Vec3) {
    match Which::of(&cx.mob().species) {
        Which::Pig => pig::tick_ridden(cx, rider, input),
        Which::C1(C1::Strider) => strider::tick_ridden(cx, rider, input),
        Which::C1(C1::CamelHusk) => camel_husk::tick_ridden(cx, rider, input),
        Which::C1(C1::ZombieNautilus) => zombie_nautilus::tick_ridden(cx, rider, input),
        Which::D1(kind) => kind.hooks().tick_ridden(cx, rider, input),
        Which::E1(kind) => kind.hooks().tick_ridden(cx, rider, input),
        _ => {}
    }
}

/// `Saddleable.isSaddleable()`: whether the mob's kind can wear a saddle.
pub fn can_use_saddle(mob: &Mob) -> bool {
    match Which::of(&mob.species) {
        Which::Pig => pig::can_use_saddle(mob),
        Which::C1(C1::Strider) => strider::can_use_saddle(mob),
        Which::C1(C1::CamelHusk) => camel_husk::can_use_saddle(mob),
        Which::C1(C1::ZombieNautilus) => abstract_nautilus::can_use_saddle(mob),
        Which::D1(kind) => kind.hooks().can_use_saddle(mob),
        Which::E1(kind) => kind.hooks().can_use_saddle(mob),
        _ => false,
    }
}

/// `getControllingPassenger() instanceof Player`'s kind gate, the one copy of the rule: the
/// pig and the strider need a saddle and their steering item in hand, the horse family and
/// the nautilus a saddle, the happy ghast a harness and no still timeout, a boat any player
/// passenger (handled by the caller), and every other kind answers no (`Mob`'s method
/// returns only a mob).
pub fn player_controls(mob: &Mob, hands: &[plank_items::ItemId]) -> bool {
    match Which::of(&mob.species) {
        Which::Pig => pig::player_controls(mob, hands),
        Which::C1(C1::Strider) => strider::player_controls(mob, hands),
        Which::C1(C1::CamelHusk) => camel_husk::player_controls(mob),
        Which::C1(C1::ZombieNautilus) => zombie_nautilus::player_controls(mob),
        Which::D1(kind) => kind.hooks().player_controls(mob, hands),
        Which::E1(kind) => kind.hooks().player_controls(mob, hands),
        _ => false,
    }
}

/// `PlayerRideableJumping.canJump()`.
pub fn can_jump(mob: &Mob) -> bool {
    match Which::of(&mob.species) {
        Which::C1(C1::CamelHusk) => camel_husk::can_jump(mob),
        Which::C1(C1::ZombieNautilus) => zombie_nautilus::can_jump(mob),
        Which::D1(kind) => kind.hooks().can_jump(mob),
        Which::E1(kind) => kind.hooks().can_jump(mob),
        _ => false,
    }
}

/// `PlayerRideableJumping.onPlayerJump(jumpAmount)`.
pub fn on_player_jump(cx: &mut MobCtx<'_>, power: i32) {
    match Which::of(&cx.mob().species) {
        Which::C1(C1::CamelHusk) => camel_husk::on_player_jump(cx, power),
        Which::C1(C1::ZombieNautilus) => zombie_nautilus::on_player_jump(cx, power),
        Which::D1(kind) => kind.hooks().on_player_jump(cx, power),
        Which::E1(kind) => kind.hooks().on_player_jump(cx, power),
        _ => {}
    }
}

/// `PlayerRideableJumping.handleStartJump(jumpScale)`.
pub fn handle_start_jump(cx: &mut MobCtx<'_>, scale: f32) {
    match Which::of(&cx.mob().species) {
        Which::C1(C1::CamelHusk) => camel_husk::handle_start_jump(cx, scale),
        Which::C1(C1::ZombieNautilus) => zombie_nautilus::handle_start_jump(cx, scale),
        Which::D1(kind) => kind.hooks().handle_start_jump(cx, scale),
        Which::E1(kind) => kind.hooks().handle_start_jump(cx, scale),
        _ => {}
    }
}

/// `PlayerRideableJumping.handleStopJump()`.
pub fn handle_stop_jump(cx: &mut MobCtx<'_>) {
    match Which::of(&cx.mob().species) {
        Which::C1(C1::CamelHusk) => camel_husk::handle_stop_jump(cx),
        Which::C1(C1::ZombieNautilus) => zombie_nautilus::handle_stop_jump(cx),
        Which::D1(kind) => kind.hooks().handle_stop_jump(cx),
        Which::E1(kind) => kind.hooks().handle_stop_jump(cx),
        _ => {}
    }
}

/// `getBreedOffspring(level, partner)`: the kind's child, the core's generic one, or none
/// (an egg layer). Only the D1 family dispatches it for now; every other species gets the
/// generic child until its breeding package adds an arm.
pub fn get_breed_offspring(cx: &mut MobCtx<'_>, partner: i32) -> breeding::BreedOffspring {
    match Which::of(&cx.mob().species) {
        Which::D1(kind) => kind.hooks().get_breed_offspring(cx, partner),
        Which::E1(kind) => kind.hooks().get_breed_offspring(cx, partner),
        // M11d NT: `ZombieNautilus.getBreedOffspring` is null.
        Which::C1(C1::ZombieNautilus) => breeding::BreedOffspring::None,
        _ => breeding::BreedOffspring::Generic,
    }
}

/// The kind's own spawn after a breeding (an egg, tadpoles), after the parents' bookkeeping.
pub fn on_bred(cx: &mut MobCtx<'_>, partner: i32, child: Option<i32>) {
    if let Which::D1(kind) = Which::of(&cx.mob().species) {
        kind.hooks().on_bred(cx, partner, child);
    }
    if let Which::E1(kind) = Which::of(&cx.mob().species) {
        kind.hooks().on_bred(cx, partner, child);
    }
}

// =============================================================================================
// M11c1 SK: the new hook points (one dispatch each)
// =============================================================================================

/// Whether `species` is an M11c1 kind (its hooks live in its kind file).
pub const fn is_c1(species: &Species) -> bool {
    species.is_c1()
}

/// Whether `species` is an M11d kind of the SK-M family (its hooks live in its kind file).
pub const fn is_d1(species: &Species) -> bool {
    matches!(Which::of(species), Which::D1(_))
}

/// Whether `species` is an M11e kind of the SK-K family (its hooks live in its kind file).
pub const fn is_e1(species: &Species) -> bool {
    matches!(Which::of(species), Which::E1(_))
}

/// Whether `species` is a reserved kind whose codec is not enabled yet: it keeps the pre-seam
/// generic spawn path (no type-rule call, no standard-spawner creation) until its package
/// flips `has_runtime_codec`.
pub fn is_pre_codec(species: &Species) -> bool {
    (is_d1(species) || is_e1(species)) && !species.has_runtime_codec()
}

/// Whether [`super::spawn::sync_data`] writes the species' own synched values (the C1 and D1
/// families; every other species goes to the fish arm or writes none).
pub const fn has_species_sync_data(species: &Species) -> bool {
    is_c1(species) || is_d1(species) || is_e1(species)
}

/// Whether `species` is an M11c2 kind (its hooks live in its kind file).
pub const fn is_c2(species: &Species) -> bool {
    species.is_c2()
}

/// `finalizeSpawn` of an M11c1 kind (its kind file's), the generic one for any other mob.
pub(crate) fn finalize(
    fin: &mut Finalize<'_, '_>,
    group: &mut SpawnGroupData,
    pos: Vec3,
    yaw: f32,
) {
    match Which::of(&fin.mob.species) {
        Which::C1(kind) => c1!(kind, finalize(fin, group, pos, yaw)),
        Which::D1(kind) => d1!(kind, finalize(fin, group, pos, yaw)),
        Which::E1(kind) => e1!(kind, finalize(fin, group, pos, yaw)),
        Which::C2(kind) => c2!(kind, finalize(fin, group, pos, yaw)),
        _ => fin.generic(group),
    }
}

/// The synched values an M11c1 kind's record decides.
pub fn sync_data(type_id: i32, species: &Species, data: &mut SynchedData) {
    match species {
        Species::EnderDragon(inner) => ender_dragon::sync_data(type_id, inner, data),
        Species::Drowned(inner) => drowned::sync_data(type_id, inner, data),
        Species::ZombieVillager(inner) => zombie_villager::sync_data(type_id, inner, data),
        Species::ZombifiedPiglin(inner) => zombified_piglin::sync_data(type_id, inner, data),
        Species::Giant(inner) => giant::sync_data(type_id, inner, data),
        Species::Stray(inner) => stray::sync_data(type_id, inner, data),
        Species::Bogged(inner) => bogged::sync_data(type_id, inner, data),
        Species::Parched(inner) => parched::sync_data(type_id, inner, data),
        Species::WitherSkeleton(inner) => wither_skeleton::sync_data(type_id, inner, data),
        Species::Silverfish(inner) => silverfish::sync_data(type_id, inner, data),
        Species::Endermite(inner) => endermite::sync_data(type_id, inner, data),
        Species::MagmaCube(inner) => magma_cube::sync_data(type_id, inner, data),
        Species::SulfurCube(inner) => sulfur_cube::sync_data(type_id, inner, data),
        Species::Hoglin(inner) => hoglin::sync_data(type_id, inner, data),
        Species::Zoglin(inner) => zoglin::sync_data(type_id, inner, data),
        Species::Guardian(inner) => guardian::sync_data(type_id, inner, data),
        Species::ElderGuardian(inner) => elder_guardian::sync_data(type_id, inner, data),
        Species::Shulker(inner) => shulker::sync_data(type_id, inner, data),
        Species::CamelHusk(inner) => camel_husk::sync_data(type_id, inner, data),
        Species::ZombieNautilus(inner) => zombie_nautilus::sync_data(type_id, inner, data),
        Species::Piglin(inner) => piglin::sync_data(type_id, inner, data),
        Species::PiglinBrute(inner) => piglin_brute::sync_data(type_id, inner, data),
        Species::Blaze(inner) => blaze::sync_data(type_id, inner, data),
        Species::Ghast(inner) => ghast::sync_data(type_id, inner, data),
        Species::Strider(inner) => strider::sync_data(type_id, inner, data),
        Species::Pillager(inner) => pillager::sync_data(type_id, inner, data),
        Species::Vindicator(inner) => vindicator::sync_data(type_id, inner, data),
        Species::Ravager(inner) => ravager::sync_data(type_id, inner, data),
        Species::Evoker(inner) => evoker::sync_data(type_id, inner, data),
        Species::Vex(inner) => vex::sync_data(type_id, inner, data),
        Species::Illusioner(inner) => illusioner::sync_data(type_id, inner, data),
        Species::Phantom(inner) => phantom::sync_data(type_id, inner, data),
        Species::Horse(inner) => horse::sync_data(type_id, inner, data),
        Species::Donkey(inner) => donkey::sync_data(type_id, inner, data),
        Species::Mule(inner) => mule::sync_data(type_id, inner, data),
        Species::SkeletonHorse(inner) => skeleton_horse::sync_data(type_id, inner, data),
        Species::ZombieHorse(inner) => zombie_horse::sync_data(type_id, inner, data),
        Species::Llama(inner) => llama::sync_data(type_id, inner, data),
        Species::TraderLlama(inner) => trader_llama::sync_data(type_id, inner, data),
        Species::Wolf(inner) => wolf::sync_data(type_id, inner, data),
        Species::Cat(inner) => cat::sync_data(type_id, inner, data),
        Species::Ocelot(inner) => ocelot::sync_data(type_id, inner, data),
        Species::Camel(inner) => camel_species::sync_data(type_id, inner, data),
        Species::Fox(inner) => fox::sync_data(type_id, inner, data),
        Species::Rabbit(inner) => rabbit::sync_data(type_id, inner, data),
        Species::Turtle(inner) => turtle::sync_data(type_id, inner, data),
        Species::Frog(inner) => frog::sync_data(type_id, inner, data),
        Species::Tadpole(inner) => tadpole::sync_data(type_id, inner, data),
        Species::Parrot(inner) => parrot::sync_data(type_id, inner, data),
        Species::Axolotl(inner) => axolotl::sync_data(type_id, inner, data),
        Species::Goat(inner) => goat::sync_data(type_id, inner, data),
        Species::PolarBear(inner) => polar_bear::sync_data(type_id, inner, data),
        Species::Bee(inner) => bee::sync_data(type_id, inner, data),
        Species::Panda(inner) => panda::sync_data(type_id, inner, data),
        Species::IronGolem(inner) => iron_golem::sync_data(type_id, inner, data),
        Species::SnowGolem(inner) => snow_golem::sync_data(type_id, inner, data),
        Species::Sniffer(inner) => sniffer::sync_data(type_id, inner, data),
        Species::Allay(inner) => allay::sync_data(type_id, inner, data),
        Species::HappyGhast(inner) => happy_ghast::sync_data(type_id, inner, data),
        Species::Nautilus(inner) => nautilus::sync_data(type_id, inner, data),
        Species::Dolphin(inner) => dolphin::sync_data(type_id, inner, data),
        Species::Mooshroom(inner) => mooshroom::sync_data(type_id, inner, data),
        Species::CopperGolem(inner) => copper_golem::sync_data(type_id, inner, data),
        Species::Villager(inner) => villager::sync_data(type_id, inner, data),
        Species::WanderingTrader(inner) => wandering_trader::sync_data(type_id, inner, data),
        Species::Wither(inner) => wither::sync_data(type_id, inner, data),
        Species::Creaking(inner) => creaking::sync_data(type_id, inner, data),
        Species::Warden(inner) => warden::sync_data(type_id, inner, data),
        Species::Breeze(inner) => breeze::sync_data(type_id, inner, data),
        _ => {}
    }
}

/// The NBT keys an M11c1 kind's codec owns (none for the other species: theirs are in
/// [`super::species::SPECIES_KEYS`]).
pub fn species_keys(species: &Species) -> &'static [&'static str] {
    if matches!(species, Species::EnderDragon(_)) {
        return ender_dragon::KEYS;
    }
    match Which::of(species) {
        Which::C1(kind) => match kind {
            C1::Drowned => drowned::KEYS,
            C1::ZombieVillager => zombie_villager::KEYS,
            C1::ZombifiedPiglin => zombified_piglin::KEYS,
            C1::Giant => giant::KEYS,
            C1::Stray => stray::KEYS,
            C1::Bogged => bogged::KEYS,
            C1::Parched => parched::KEYS,
            C1::WitherSkeleton => wither_skeleton::KEYS,
            C1::Silverfish => silverfish::KEYS,
            C1::Endermite => endermite::KEYS,
            C1::MagmaCube => magma_cube::KEYS,
            C1::SulfurCube => sulfur_cube::KEYS,
            C1::Hoglin => hoglin::KEYS,
            C1::Zoglin => zoglin::KEYS,
            C1::Guardian => guardian::KEYS,
            C1::ElderGuardian => elder_guardian::KEYS,
            C1::Shulker => shulker::KEYS,
            C1::CamelHusk => camel_husk::KEYS,
            C1::ZombieNautilus => zombie_nautilus::KEYS,
            C1::Piglin => piglin::KEYS,
            C1::PiglinBrute => piglin_brute::KEYS,
            C1::Blaze => blaze::KEYS,
            C1::Ghast => ghast::KEYS,
            C1::Strider => strider::KEYS,
            C1::Pillager => pillager::KEYS,
            C1::Vindicator => vindicator::KEYS,
            C1::Ravager => ravager::KEYS,
            C1::Evoker => evoker::KEYS,
            C1::Vex => vex::KEYS,
            C1::Illusioner => illusioner::KEYS,
            C1::Phantom => phantom::KEYS,
            C1::Wither => wither::KEYS,
        },
        Which::C2(kind) => match kind {
            C2::Breeze => breeze::KEYS,
            C2::Creaking => creaking::KEYS,
            C2::Warden => warden::KEYS,
        },
        Which::D1(kind) => match kind {
            D1::Horse => horse::KEYS,
            D1::Donkey => donkey::KEYS,
            D1::Mule => mule::KEYS,
            D1::SkeletonHorse => skeleton_horse::KEYS,
            D1::ZombieHorse => zombie_horse::KEYS,
            D1::Llama => llama::KEYS,
            D1::TraderLlama => trader_llama::KEYS,
            D1::Wolf => wolf::KEYS,
            D1::Cat => cat::KEYS,
            D1::Ocelot => ocelot::KEYS,
            D1::Camel => camel_species::KEYS,
            D1::Fox => fox::KEYS,
            D1::Rabbit => rabbit::KEYS,
            D1::Turtle => turtle::KEYS,
            D1::Frog => frog::KEYS,
            D1::Tadpole => tadpole::KEYS,
            D1::Parrot => parrot::KEYS,
            D1::Axolotl => axolotl::KEYS,
            D1::Goat => goat::KEYS,
            D1::PolarBear => polar_bear::KEYS,
            D1::Bee => bee::KEYS,
            D1::Panda => panda::KEYS,
            D1::IronGolem => iron_golem::KEYS,
            D1::SnowGolem => snow_golem::KEYS,
            D1::Sniffer => sniffer::KEYS,
            D1::Allay => allay::KEYS,
            D1::HappyGhast => happy_ghast::KEYS,
            D1::Nautilus => nautilus::KEYS,
            D1::Dolphin => dolphin::KEYS,
            D1::Mooshroom => mooshroom::KEYS,
            D1::CopperGolem => copper_golem::KEYS,
        },
        Which::E1(kind) => match kind {
            E1::Villager => villager::KEYS,
            E1::WanderingTrader => wandering_trader::KEYS,
        },
        _ => &[],
    }
}

/// `Mob.canAttack(target)` with the species' override (the illagers' baby villager rule, the
/// M11c1 kinds' own).
pub fn can_attack(cx: &MobCtx<'_>, target: &LivingFacts) -> bool {
    match Which::of(&cx.mob().species) {
        Which::C1(kind) => c1!(kind, can_attack(cx, target)),
        Which::D1(kind) => d1!(kind, can_attack(cx, target)),
        Which::E1(kind) => e1!(kind, can_attack(cx, target)),
        Which::C2(kind) => c2!(kind, can_attack(cx, target)),
        _ => crate::entity::ai::targeting::can_attack(cx, target),
    }
}

/// `canUseNonMeleeWeapon(stack)`: the skeletons' bow, the pillager's and the piglin's
/// crossbow; false for any other mob.
pub fn can_use_non_melee_weapon(mob: &Mob, stack: &ItemStack) -> bool {
    match Which::of(&mob.species) {
        Which::Skeleton => skeleton::can_use_non_melee_weapon(stack),
        Which::C1(kind) => c1!(kind, can_use_non_melee_weapon(stack)),
        Which::D1(kind) => d1!(kind, can_use_non_melee_weapon(stack)),
        Which::E1(kind) => e1!(kind, can_use_non_melee_weapon(stack)),
        Which::C2(kind) => c2!(kind, can_use_non_melee_weapon(stack)),
        _ => false,
    }
}

/// `thunderHit` of the stored mob in `cx` struck by the bolt `bolt`: the species' own (the
/// creeper's charge and the pig's conversion are LT's) or [`ThunderOutcome::Base`], the base
/// `Entity.thunderHit` (LT runs it).
pub fn thunder_hit(cx: &mut MobCtx<'_>, bolt: i32) -> ThunderOutcome {
    match stored_which(cx) {
        Some(Which::Creeper) => creeper::thunder_hit(cx, bolt),
        Some(Which::Pig) => pig::thunder_hit(cx, bolt),
        Some(Which::C1(kind)) => c1!(kind, thunder_hit(cx, bolt)),
        Some(Which::D1(kind)) => d1!(kind, thunder_hit(cx, bolt)),
        Some(Which::E1(kind)) => e1!(kind, thunder_hit(cx, bolt)),
        Some(Which::C2(kind)) => c2!(kind, thunder_hit(cx, bolt)),
        _ => ThunderOutcome::Base,
    }
}

/// `killedEntity(level, victim, source)` of the stored mob `killer` (design 3.5): the killer's
/// part of a death; whether the victim's drops go on. True for every mob without its own (the
/// charged creeper's head drop is LT's).
pub fn killed_entity(
    world: &mut dyn BlockWorld,
    killer: i32,
    victim: i32,
    source: &DamageSource,
) -> bool {
    let mut players = crate::entity::players::NoPlayers;
    let mut cx = MobCtx {
        world,
        players: &mut players,
        id: killer,
    };
    // M11e VC: a zombie-family killer may infect a villager victim
    // (`Zombie.killedEntity`); the infection means its drops do not spawn.
    let perished = if is_zombie_family(stored_which(&cx)) {
        villager::zombie_killed_entity(&mut cx, victim, source)
    } else {
        true
    };
    let kind = match stored_which(&cx) {
        Some(Which::Creeper) => creeper::killed_entity(&mut cx, victim, source),
        Some(Which::C1(kind)) => c1!(kind, killed_entity(&mut cx, victim, source)),
        Some(Which::D1(kind)) => d1!(kind, killed_entity(&mut cx, victim, source)),
        Some(Which::E1(kind)) => e1!(kind, killed_entity(&mut cx, victim, source)),
        Some(Which::C2(kind)) => c2!(kind, killed_entity(&mut cx, victim, source)),
        _ => true,
    };
    perished && kind
}

/// Whether `which` is a `Zombie` (the infection's killer family): the zombie, the husk, the
/// drowned, the zombie villager and the zombified piglin.
fn is_zombie_family(which: Option<Which>) -> bool {
    matches!(
        which,
        Some(
            Which::Zombie
                | Which::Husk
                | Which::Frostbite
                | Which::C1(C1::Drowned | C1::ZombieVillager | C1::ZombifiedPiglin)
        )
    )
}

/// `canStandOnFluid(fluid)` (the strider's lava; NF wires it into the collision context).
pub fn can_stand_on_fluid(mob: &Mob, fluid_state: u16) -> bool {
    match Which::of(&mob.species) {
        Which::C1(kind) => c1!(kind, can_stand_on_fluid(mob, fluid_state)),
        Which::D1(kind) => d1!(kind, can_stand_on_fluid(mob, fluid_state)),
        Which::E1(kind) => e1!(kind, can_stand_on_fluid(mob, fluid_state)),
        Which::C2(kind) => c2!(kind, can_stand_on_fluid(mob, fluid_state)),
        _ => false,
    }
}

/// `removeWhenFarAway` of an M11c1 kind: `None` keeps the shared rule. `tick_count` is the
/// mob's `tickCount` (M11d CT: the cat and ocelot stay until 2400 ticks, and their D1 hook
/// reads it; the C1 hooks do not).
pub fn remove_when_far_away(species: &Species, named: bool, tick_count: i32) -> Option<bool> {
    if matches!(species, Species::EnderDragon(_)) {
        return ender_dragon::remove_when_far_away(species, named);
    }
    match Which::of(species) {
        Which::C1(kind) => c1!(kind, remove_when_far_away(species, named)),
        Which::C2(kind) => c2!(kind, remove_when_far_away(species, named)),
        Which::D1(kind) => d1!(kind, remove_when_far_away(species, named, tick_count)),
        Which::E1(kind) => e1!(kind, remove_when_far_away(species, named, tick_count)),
        _ => None,
    }
}

/// An M11c1 kind's registered spawn rule (false for any other species: theirs are in
/// [`super::placement`]).
pub fn check_spawn_rules(
    species: &Species,
    world: &dyn BlockWorld,
    type_id: i32,
    reason: crate::hooks::SpawnReason,
    pos: plank_types::BlockPos,
    l: &mut dyn crate::loot::random::RandomSource,
) -> bool {
    match Which::of(species) {
        Which::C1(kind) => c1!(kind, check_spawn_rules(world, type_id, reason, pos, l)),
        Which::D1(kind) => d1!(kind, check_spawn_rules(world, type_id, reason, pos, l)),
        Which::E1(kind) => e1!(kind, check_spawn_rules(world, type_id, reason, pos, l)),
        Which::C2(kind) => c2!(kind, check_spawn_rules(world, type_id, reason, pos, l)),
        _ => false,
    }
}

/// The species' own death tick (`EnderDragon.tickDeath`): `Some` when it took over, with
/// whether the mob was removed.
pub fn tick_death(world: &mut dyn BlockWorld, id: i32) -> Option<bool> {
    let is_dragon = matches!(
        world.context_ref().entities.get(id).map(|e| &e.kind),
        Some(crate::entity::EntityKind::Mob(mob)) if matches!(mob.species, Species::EnderDragon(_))
    );
    if is_dragon {
        return ender_dragon::tick_death(world, id);
    }
    None
}

/// The species' `handleKillingBlow` (`EnderDragon` keeps one health and starts dying): whether
/// it took over the death.
pub fn handle_killing_blow(cx: &mut MobCtx<'_>) -> bool {
    if matches!(cx.mob().species, Species::EnderDragon(_)) {
        return ender_dragon::handle_killing_blow(cx);
    }
    false
}
