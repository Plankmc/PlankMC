//! The species of a mob and their own fields (M11a design §3.1, MB): data and codec only,
//! the behaviour lives in [`super::kinds`].
//!
//! Keys (`addAdditionalSaveData`, research M2.1), written after the `Mob`, `AgeableMob` and
//! `Animal` keys:
//!
//! * zombie and husk: `IsBaby`, `CanBreakDoors`, the drowning tracker
//!   (`DrownedConversionTime`, `InWaterTime`), Paper's `Paper.ShouldBurnInDay`;
//! * skeleton: the freezing tracker (`StrayConversionTime`, `FreezingTime`), Paper's
//!   `Paper.ShouldBurnInDay`;
//! * cow: `variant`, `sound_variant`;
//! * chicken: `IsChickenJockey`, `EggLayTime`, `variant`, `sound_variant`;
//! * armadillo: `state`, `scute_time`;
//! * creeper: `powered`, `Fuse` (a short), `ExplosionRadius` (a byte), `ignited` (read without
//!   Paper's ignite event);
//! * bat: `BatFlags`;
//! * fish (FI): `FromBucket`, then salmon `type`, pufferfish `PuffState`, tropical fish
//!   `Variant`;
//! * squid: nothing of its own; glow squid: `DarkTicksRemaining`;
//! * witch (`PatrollingMonster`, then `Raider`): `patrol_target` (when set), `PatrolLeader`,
//!   `Patrolling`, `Wave`, `CanJoinRaid`, `RaidId` (only while in a raid);
//! * pig: `variant`, `sound_variant`;
//! * sheep: `Sheared`, `Color` (the dye id as a byte);
//! * villager and wandering trader (M11e SK-K): the merchant, villager and trader state of
//!   [`super::kinds::villager`] and [`super::kinds::wandering_trader`].
//!
//! A variant is a registry entry name (`minecraft:temperate`); a stored name the registry does
//! not know keeps the current variant, as vanilla's lookup does.

use plank_nbt::{Compound, Tag};

/// The species of a mob, with the fields of its subclasses.
#[derive(Debug, Clone, PartialEq, Default)]
pub enum Species {
    /// A mob type without species fields of its own.
    #[default]
    Generic,
    /// `minecraft:zombie`.
    Zombie(ZombieData),
    /// `minecraft:husk`.
    Husk(ZombieData),
    /// `minecraft:frostbite` (26.4).
    Frostbite(FrostbiteData),
    /// `minecraft:skeleton`.
    Skeleton(SkeletonData),
    /// `minecraft:cow`.
    Cow(CowData),
    /// `minecraft:chicken`.
    Chicken(ChickenData),
    /// `minecraft:armadillo`.
    Armadillo(ArmadilloData),
    /// `minecraft:creeper`.
    Creeper(CreeperData),
    /// `minecraft:spider`.
    Spider(SpiderData),
    /// `minecraft:cave_spider`.
    CaveSpider(CaveSpiderData),
    /// `minecraft:enderman`.
    Enderman(EndermanData),
    /// `minecraft:slime`.
    Slime(SlimeData),
    /// `minecraft:witch`.
    Witch(WitchData),
    /// `minecraft:pig`.
    Pig(PigData),
    /// `minecraft:sheep`.
    Sheep(SheepData),
    /// `minecraft:squid`.
    Squid(SquidData),
    /// `minecraft:glow_squid`.
    GlowSquid(GlowSquidData),
    /// `minecraft:cod`.
    Cod(CodData),
    /// `minecraft:salmon`.
    Salmon(SalmonData),
    /// `minecraft:pufferfish`.
    Pufferfish(PufferfishData),
    /// `minecraft:tropical_fish`.
    TropicalFish(TropicalFishData),
    /// `minecraft:bat`.
    Bat(BatData),
    /// `minecraft:drowned` (M11c1).
    Drowned(DrownedData),
    /// `minecraft:zombie_villager` (M11c1).
    ZombieVillager(ZombieVillagerData),
    /// `minecraft:zombified_piglin` (M11c1).
    ZombifiedPiglin(ZombifiedPiglinData),
    /// `minecraft:giant` (M11c1).
    Giant(GiantData),
    /// `minecraft:stray` (M11c1).
    Stray(StrayData),
    /// `minecraft:bogged` (M11c1).
    Bogged(BoggedData),
    /// `minecraft:parched` (M11c1).
    Parched(ParchedData),
    /// `minecraft:wither_skeleton` (M11c1).
    WitherSkeleton(WitherSkeletonData),
    /// `minecraft:silverfish` (M11c1).
    Silverfish(SilverfishData),
    /// `minecraft:endermite` (M11c1).
    Endermite(EndermiteData),
    /// `minecraft:magma_cube` (M11c1).
    MagmaCube(MagmaCubeData),
    /// `minecraft:sulfur_cube` (M11c1).
    SulfurCube(SulfurCubeData),
    /// `minecraft:hoglin` (M11c1).
    Hoglin(HoglinData),
    /// `minecraft:zoglin` (M11c1).
    Zoglin(ZoglinData),
    /// `minecraft:guardian` (M11c1).
    Guardian(GuardianData),
    /// `minecraft:elder_guardian` (M11c1).
    ElderGuardian(ElderGuardianData),
    /// `minecraft:shulker` (M11c1).
    Shulker(ShulkerData),
    /// `minecraft:camel_husk` (M11c1).
    CamelHusk(CamelHuskData),
    /// `minecraft:zombie_nautilus` (M11c1).
    ZombieNautilus(ZombieNautilusData),
    /// `minecraft:piglin` (M11c1).
    Piglin(PiglinData),
    /// `minecraft:piglin_brute` (M11c1).
    PiglinBrute(PiglinBruteData),
    /// `minecraft:blaze` (M11c1).
    Blaze(BlazeData),
    /// `minecraft:ghast` (M11c1).
    Ghast(GhastData),
    /// `minecraft:strider` (M11c1).
    Strider(StriderData),
    /// `minecraft:pillager` (M11c1).
    Pillager(PillagerData),
    /// `minecraft:vindicator` (M11c1).
    Vindicator(VindicatorData),
    /// `minecraft:ravager` (M11c1).
    Ravager(RavagerData),
    /// `minecraft:evoker` (M11c1).
    Evoker(EvokerData),
    /// `minecraft:vex` (M11c1).
    Vex(VexData),
    /// `minecraft:illusioner` (M11c1).
    Illusioner(IllusionerData),
    /// `minecraft:phantom` (M11c1).
    Phantom(PhantomData),
    /// `minecraft:horse` (M11d SK-M).
    Horse(HorseData),
    /// `minecraft:donkey` (M11d SK-M).
    Donkey(DonkeyData),
    /// `minecraft:mule` (M11d SK-M).
    Mule(MuleData),
    /// `minecraft:skeleton_horse` (M11d SK-M).
    SkeletonHorse(SkeletonHorseData),
    /// `minecraft:zombie_horse` (M11d SK-M).
    ZombieHorse(ZombieHorseData),
    /// `minecraft:llama` (M11d SK-M).
    Llama(LlamaData),
    /// `minecraft:trader_llama` (M11d SK-M).
    TraderLlama(TraderLlamaData),
    /// `minecraft:wolf` (M11d SK-M tranche B).
    Wolf(WolfData),
    /// `minecraft:cat` (M11d SK-M tranche B).
    Cat(CatData),
    /// `minecraft:ocelot` (M11d SK-M tranche B).
    Ocelot(OcelotData),
    /// `minecraft:camel` (M11d SK-M tranche B).
    Camel(CamelData),
    /// `minecraft:fox` (M11d SK-M tranche C).
    Fox(FoxData),
    /// `minecraft:rabbit` (M11d SK-M tranche C).
    Rabbit(RabbitData),
    /// `minecraft:turtle` (M11d SK-M tranche C).
    Turtle(TurtleData),
    /// `minecraft:frog` (M11d SK-M tranche C).
    Frog(FrogData),
    /// `minecraft:tadpole` (M11d SK-M tranche C).
    Tadpole(TadpoleData),
    /// `minecraft:parrot` (M11d SK-M tranche C).
    Parrot(ParrotData),
    /// `minecraft:axolotl` (M11d SK-M tranche D).
    Axolotl(AxolotlData),
    /// `minecraft:goat` (M11d SK-M tranche D).
    Goat(GoatData),
    /// `minecraft:polar_bear` (M11d SK-M tranche D).
    PolarBear(PolarBearData),
    /// `minecraft:bee` (M11d SK-M tranche D).
    Bee(BeeData),
    /// `minecraft:panda` (M11d SK-M tranche D).
    Panda(PandaData),
    /// `minecraft:iron_golem` (M11d SK-M tranche D).
    IronGolem(IronGolemData),
    /// `minecraft:snow_golem` (M11d SK-M tranche D).
    SnowGolem(SnowGolemData),
    /// `minecraft:sniffer` (M11d SK-M tranche E).
    Sniffer(SnifferData),
    /// `minecraft:allay` (M11d SK-M tranche E).
    Allay(AllayData),
    /// `minecraft:happy_ghast` (M11d SK-M tranche E).
    HappyGhast(HappyGhastData),
    /// `minecraft:nautilus` (M11d SK-M tranche E).
    Nautilus(NautilusData),
    /// `minecraft:dolphin` (M11d SK-M tranche E).
    Dolphin(DolphinData),
    /// `minecraft:mooshroom` (M11d SK-M tranche E).
    Mooshroom(MooshroomData),
    /// `minecraft:copper_golem` (M11d SK-M tranche E).
    CopperGolem(CopperGolemData),
    /// `minecraft:villager` (M11e SK-K).
    Villager(VillagerState),
    /// `minecraft:wandering_trader` (M11e SK-K).
    WanderingTrader(TraderState),
    /// `minecraft:ender_dragon` (M11c2 MP seam).
    EnderDragon(EnderDragonData),
    /// `minecraft:breeze` (M11c2).
    Breeze(BreezeData),
    /// `minecraft:wither` (M11c2 WS).
    Wither(WitherData),
    /// `minecraft:creaking` (M11c2 CK).
    Creaking(CreakingData),
    /// `minecraft:warden` (M11c2 WD).
    Warden(WardenData),
}

impl Species {
    /// The species of `minecraft:entity_type` id `type_id`, with fresh fields (the
    /// constructor's random fields are drawn by [`super::spawn::create`]).
    #[allow(clippy::too_many_lines, reason = "one arm per species")]
    pub fn for_type(type_id: i32) -> Self {
        match crate::entity::types::type_name(type_id) {
            Some("minecraft:zombie") => Self::Zombie(ZombieData::default()),
            Some("minecraft:husk") => Self::Husk(ZombieData::default()),
            Some("minecraft:frostbite") => Self::Frostbite(FrostbiteData::default()),
            Some("minecraft:skeleton") => Self::Skeleton(SkeletonData::default()),
            Some("minecraft:cow") => Self::Cow(CowData::default()),
            Some("minecraft:chicken") => Self::Chicken(ChickenData::default()),
            Some("minecraft:armadillo") => Self::Armadillo(ArmadilloData::default()),
            Some("minecraft:creeper") => Self::Creeper(CreeperData::default()),
            Some("minecraft:spider") => Self::Spider(SpiderData::default()),
            Some("minecraft:cave_spider") => Self::CaveSpider(CaveSpiderData::default()),
            Some("minecraft:enderman") => Self::Enderman(EndermanData::default()),
            Some("minecraft:slime") => Self::Slime(SlimeData::default()),
            Some("minecraft:witch") => Self::Witch(WitchData::default()),
            Some("minecraft:pig") => Self::Pig(PigData::default()),
            Some("minecraft:sheep") => Self::Sheep(SheepData::default()),
            Some("minecraft:squid") => Self::Squid(SquidData::default()),
            Some("minecraft:glow_squid") => Self::GlowSquid(GlowSquidData::default()),
            Some("minecraft:cod") => Self::Cod(CodData::default()),
            Some("minecraft:salmon") => Self::Salmon(SalmonData::default()),
            Some("minecraft:pufferfish") => Self::Pufferfish(PufferfishData::default()),
            Some("minecraft:tropical_fish") => Self::TropicalFish(TropicalFishData::default()),
            Some("minecraft:bat") => Self::Bat(BatData::default()),
            Some("minecraft:drowned") => Self::Drowned(DrownedData::default()),
            Some("minecraft:zombie_villager") => {
                Self::ZombieVillager(ZombieVillagerData::default())
            }
            Some("minecraft:zombified_piglin") => {
                Self::ZombifiedPiglin(ZombifiedPiglinData::default())
            }
            Some("minecraft:giant") => Self::Giant(GiantData::default()),
            Some("minecraft:stray") => Self::Stray(StrayData::default()),
            Some("minecraft:bogged") => Self::Bogged(BoggedData::default()),
            Some("minecraft:parched") => Self::Parched(ParchedData::default()),
            Some("minecraft:wither_skeleton") => {
                Self::WitherSkeleton(WitherSkeletonData::default())
            }
            Some("minecraft:silverfish") => Self::Silverfish(SilverfishData::default()),
            Some("minecraft:endermite") => Self::Endermite(EndermiteData::default()),
            Some("minecraft:magma_cube") => Self::MagmaCube(MagmaCubeData::default()),
            Some("minecraft:sulfur_cube") => Self::SulfurCube(SulfurCubeData::default()),
            Some("minecraft:hoglin") => Self::Hoglin(HoglinData::default()),
            Some("minecraft:zoglin") => Self::Zoglin(ZoglinData::default()),
            Some("minecraft:guardian") => Self::Guardian(GuardianData::default()),
            Some("minecraft:elder_guardian") => Self::ElderGuardian(ElderGuardianData::default()),
            Some("minecraft:shulker") => Self::Shulker(ShulkerData::default()),
            Some("minecraft:camel_husk") => Self::CamelHusk(CamelHuskData::default()),
            Some("minecraft:zombie_nautilus") => {
                Self::ZombieNautilus(ZombieNautilusData::default())
            }
            Some("minecraft:piglin") => Self::Piglin(PiglinData::default()),
            Some("minecraft:piglin_brute") => Self::PiglinBrute(PiglinBruteData::default()),
            Some("minecraft:blaze") => Self::Blaze(BlazeData::default()),
            Some("minecraft:ghast") => Self::Ghast(GhastData::default()),
            Some("minecraft:strider") => Self::Strider(StriderData::default()),
            Some("minecraft:pillager") => Self::Pillager(PillagerData::default()),
            Some("minecraft:vindicator") => Self::Vindicator(VindicatorData::default()),
            Some("minecraft:ravager") => Self::Ravager(RavagerData::default()),
            Some("minecraft:evoker") => Self::Evoker(EvokerData::default()),
            Some("minecraft:vex") => Self::Vex(VexData::default()),
            Some("minecraft:illusioner") => Self::Illusioner(IllusionerData::default()),
            Some("minecraft:phantom") => Self::Phantom(PhantomData::default()),
            Some("minecraft:horse") => Self::Horse(HorseData::default()),
            Some("minecraft:donkey") => Self::Donkey(DonkeyData::default()),
            Some("minecraft:mule") => Self::Mule(MuleData::default()),
            Some("minecraft:skeleton_horse") => Self::SkeletonHorse(SkeletonHorseData::default()),
            Some("minecraft:zombie_horse") => Self::ZombieHorse(ZombieHorseData::default()),
            Some("minecraft:llama") => Self::Llama(LlamaData::default()),
            Some("minecraft:trader_llama") => Self::TraderLlama(TraderLlamaData::default()),
            Some("minecraft:wolf") => Self::Wolf(WolfData::default()),
            Some("minecraft:cat") => Self::Cat(CatData::default()),
            Some("minecraft:ocelot") => Self::Ocelot(OcelotData::default()),
            Some("minecraft:camel") => Self::Camel(CamelData::default()),
            Some("minecraft:fox") => Self::Fox(FoxData::default()),
            Some("minecraft:rabbit") => Self::Rabbit(RabbitData::default()),
            Some("minecraft:turtle") => Self::Turtle(TurtleData::default()),
            Some("minecraft:frog") => Self::Frog(FrogData::default()),
            Some("minecraft:tadpole") => Self::Tadpole(TadpoleData::default()),
            Some("minecraft:parrot") => Self::Parrot(ParrotData::default()),
            Some("minecraft:axolotl") => Self::Axolotl(AxolotlData::default()),
            Some("minecraft:goat") => Self::Goat(GoatData::default()),
            Some("minecraft:polar_bear") => Self::PolarBear(PolarBearData::default()),
            Some("minecraft:bee") => Self::Bee(BeeData::default()),
            Some("minecraft:panda") => Self::Panda(PandaData::default()),
            Some("minecraft:iron_golem") => Self::IronGolem(IronGolemData::default()),
            Some("minecraft:snow_golem") => Self::SnowGolem(SnowGolemData::default()),
            Some("minecraft:sniffer") => Self::Sniffer(SnifferData::default()),
            Some("minecraft:allay") => Self::Allay(AllayData::default()),
            Some("minecraft:happy_ghast") => Self::HappyGhast(HappyGhastData::default()),
            Some("minecraft:nautilus") => Self::Nautilus(NautilusData::default()),
            Some("minecraft:dolphin") => Self::Dolphin(DolphinData::default()),
            Some("minecraft:mooshroom") => Self::Mooshroom(MooshroomData::default()),
            Some("minecraft:copper_golem") => Self::CopperGolem(CopperGolemData::default()),
            Some("minecraft:villager") => Self::Villager(VillagerState::default()),
            Some("minecraft:wandering_trader") => Self::WanderingTrader(TraderState::default()),
            Some("minecraft:ender_dragon") => Self::EnderDragon(EnderDragonData::default()),
            Some("minecraft:breeze") => Self::Breeze(BreezeData::default()),
            Some("minecraft:wither") => Self::Wither(WitherData::default()),
            Some("minecraft:creaking") => Self::Creaking(CreakingData::default()),
            Some("minecraft:warden") => Self::Warden(WardenData::default()),
            _ => Self::Generic,
        }
    }

    /// Whether this species' runtime codec is implemented. The fifteen M11b variants stay
    /// typed but opaque on disk until their owner packages supply their fields and behavior.
    pub const fn has_runtime_codec(&self) -> bool {
        matches!(
            self,
            Self::Zombie(_)
                | Self::Husk(_)
                | Self::Frostbite(_)
                | Self::Skeleton(_)
                | Self::Stray(_)
                | Self::Bogged(_)
                | Self::Parched(_)
                | Self::WitherSkeleton(_)
                | Self::Silverfish(_)
                | Self::Endermite(_)
                | Self::Cow(_)
                | Self::Chicken(_)
                | Self::Armadillo(_)
                | Self::Witch(_)
                | Self::Pig(_)
                | Self::Sheep(_)
                | Self::Enderman(_)
                | Self::Slime(_)
                | Self::Creeper(_)
                | Self::Spider(_)
                | Self::CaveSpider(_)
                | Self::Bat(_)
                | Self::Squid(_)
                | Self::GlowSquid(_)
                | Self::Cod(_)
                | Self::Salmon(_)
                | Self::Pufferfish(_)
                | Self::TropicalFish(_)
                // M11c1 HG.
                | Self::Hoglin(_)
                | Self::Zoglin(_)
                // M11c1 ZF.
                | Self::Drowned(_)
                | Self::ZombieVillager(_)
                | Self::ZombifiedPiglin(_)
                | Self::Giant(_)
                // M11c1 MR.
                | Self::CamelHusk(_)
                // M11d NT: the zombie nautilus.
                | Self::ZombieNautilus(_)
                // M11c1 PG.
                | Self::Piglin(_)
                | Self::PiglinBrute(_)
                // M11c1 CU.
                | Self::MagmaCube(_)
                | Self::SulfurCube(_)
                // M11c1 GS.
                | Self::Guardian(_)
                | Self::ElderGuardian(_)
                | Self::Shulker(_)
                // M11c1 IS.
                | Self::Evoker(_)
                | Self::Vex(_)
                | Self::Illusioner(_)
                // M11c1 IP.
                | Self::Pillager(_)
                | Self::Vindicator(_)
                | Self::Ravager(_)
                // M11c1 PH.
                | Self::Phantom(_)
                // M11c1 NF.
                | Self::Blaze(_)
                | Self::Ghast(_)
                | Self::Strider(_)
                // M11d WF.
                | Self::Wolf(_)
                // M11d CT.
                | Self::Cat(_)
                | Self::Ocelot(_)
                // M11d FR.
                | Self::Frog(_)
                | Self::Tadpole(_)
                // M11d TT.
                | Self::Turtle(_)
                // M11d RD.
                | Self::Camel(_)
                // M11d FO.
                | Self::Fox(_)
                // M11d RB.
                | Self::Rabbit(_)
                // M11d HA.
                | Self::Horse(_)
                // M11d PR.
                | Self::Parrot(_)
                // M11d HC: the chested and undead horses are `Animal`s.
                | Self::Donkey(_)
                | Self::Mule(_)
                | Self::SkeletonHorse(_)
                | Self::ZombieHorse(_)
                // M11d LL.
                | Self::Llama(_)
                | Self::TraderLlama(_)
                // M11d IG.
                | Self::IronGolem(_)
                | Self::SnowGolem(_)
                // M11d PN.
                | Self::Panda(_)
                // M11d AX.
                | Self::Axolotl(_)
                // M11d BE.
                | Self::Bee(_)
                // M11d AL.
                | Self::Allay(_)
                // M11d SN.
                | Self::Sniffer(_)
                // M11d GT.
                | Self::Goat(_)
                | Self::PolarBear(_)
                // M11c2 BR.
                | Self::Breeze(_)
                // M11c2 WS.
                | Self::Wither(_)
                // M11c2 CK.
                | Self::Creaking(_)
                // M11c2 DE.
                | Self::EnderDragon(_)
                // M11c2 WD.
                | Self::Warden(_)
                // M11d NT.
                | Self::Nautilus(_)
                // M11d HG.
                | Self::HappyGhast(_)
                // M11d DM.
                | Self::Mooshroom(_)
                | Self::Dolphin(_)
                // M11d CG.
                | Self::CopperGolem(_)
                // M11e WT.
                | Self::WanderingTrader(_)
                // M11e VC.
                | Self::Villager(_)
        )
    }

    /// `AgeableMob.canBeABaby`: false for the camel husk, the zombie nautilus and the frog
    /// (no `Age` keys, never a baby).
    pub const fn can_be_a_baby(&self) -> bool {
        !matches!(
            self,
            Self::CamelHusk(_) | Self::ZombieNautilus(_) | Self::Frog(_) | Self::Parrot(_)
        )
    }

    /// Whether the species is an `AgeableWaterCreature` (the squids): an `AgeableMob` with
    /// [`super::state::AgeableState`] that is not an `Animal`.
    pub const fn is_ageable_water_creature(&self) -> bool {
        // M11d FR: the tadpole is a `WaterAnimal` with an age; M11d DM: the dolphin is an
        // `AgeableWaterCreature`.
        matches!(
            self,
            Self::Squid(_) | Self::GlowSquid(_) | Self::Tadpole(_) | Self::Dolphin(_)
        )
    }

    /// Whether the species is a `WaterAnimal` or an `AgeableWaterCreature`: fluids do not
    /// push it and its ambient sound interval is 120.
    pub const fn is_water_creature(&self) -> bool {
        matches!(
            self,
            Self::Squid(_)
                | Self::GlowSquid(_)
                | Self::Cod(_)
                | Self::Salmon(_)
                | Self::Pufferfish(_)
                | Self::TropicalFish(_)
                // M11d FR: the tadpole is a `WaterAnimal`; M11d DM: the dolphin an
                // `AgeableWaterCreature`.
                | Self::Tadpole(_)
                | Self::Dolphin(_)
        )
    }

    /// Whether fluids push it (`Entity.isPushedByFluid`): false for the nautilus family
    /// (M11d NT), the turtle (M11d TT), the axolotl and the frog, true otherwise (the water
    /// animals are handled by their own rule).
    pub const fn is_pushed_by_fluid(&self) -> bool {
        !matches!(
            self,
            Self::Nautilus(_)
                | Self::ZombieNautilus(_)
                | Self::Turtle(_)
                | Self::Axolotl(_)
                | Self::Frog(_)
        )
    }

    /// Whether the species overrides `omnidirectionalAirMover` (the parrot and the bee fly:
    /// their vertical air friction is the 0.91 horizontal one).
    pub const fn is_omnidirectional_air_mover(&self) -> bool {
        matches!(self, Self::Parrot(_) | Self::Bee(_))
    }

    /// Whether the species is an `AgeableMob` (it has [`super::state::AgeableState`]).
    pub const fn is_ageable(&self) -> bool {
        matches!(
            self,
            Self::Cow(_)
                | Self::Chicken(_)
                | Self::Armadillo(_)
                | Self::Pig(_)
                | Self::Sheep(_)
                | Self::Slime(_)
                | Self::SulfurCube(_)
                | Self::Hoglin(_)
                | Self::Strider(_)
                | Self::CamelHusk(_)
                | Self::ZombieNautilus(_)
                // M11d WF: the wolf is an Animal.
                | Self::Wolf(_)
                // M11d CT: the cat and the ocelot are `Animal`s with `AgeableState`.
                | Self::Cat(_)
                | Self::Ocelot(_)
                // M11d FR: the frog is an `Animal`.
                | Self::Frog(_)
                // M11d TT: the turtle is an `Animal`.
                | Self::Turtle(_)
                // M11d FO: the fox is an `Animal`.
                | Self::Fox(_)
                // M11d HA: the horse is an `Animal` (the abstract horse family base).
                | Self::Horse(_)
                // M11d HC: the chested and undead horses are `Animal`s.
                | Self::Donkey(_)
                | Self::Mule(_)
                | Self::SkeletonHorse(_)
                | Self::ZombieHorse(_)
                // M11d LL: the llama and trader llama are `Animal`s.
                | Self::Llama(_)
                | Self::TraderLlama(_)
                // M11d RD: the camel is an `Animal` with `AgeableState`.
                | Self::Camel(_)
                // M11d RB: the rabbit is an `Animal`.
                | Self::Rabbit(_)
                // M11d PN: the panda is an `Animal`.
                | Self::Panda(_)
                // M11d PR: the parrot is an `Animal` (never a baby).
                | Self::Parrot(_)
                // M11d AX: the axolotl is an `Animal`.
                | Self::Axolotl(_)
                // M11d BE: the bee is an `Animal`.
                | Self::Bee(_)
                // M11d SN: the sniffer is an `Animal`.
                | Self::Sniffer(_)
                // M11d GT: the goat and the polar bear are `Animal`s.
                | Self::Goat(_)
                | Self::PolarBear(_)
                // M11d NT: the nautilus is an `Animal`.
                | Self::Nautilus(_)
                // M11d HG: the happy ghast is an `Animal`.
                | Self::HappyGhast(_)
                // M11d DM: the mooshroom is an `Animal`; the dolphin is an `AgeableMob`.
                | Self::Mooshroom(_)
                | Self::Dolphin(_)
        )
    }

    /// Whether the species is an `AgeableMob` with [`super::state::AgeableState`]: every
    /// [`is_ageable`](Self::is_ageable) animal, every water creature with an age, and the
    /// villager and the wandering trader (`AgeableMob`s that are not `Animal`s). Unlike
    /// `is_ageable` this says nothing about the `Animal` rules (love, breeding, the ambient
    /// interval).
    pub const fn has_ageable_state(&self) -> bool {
        self.is_ageable()
            || self.is_ageable_water_creature()
            || matches!(self, Self::Villager(_) | Self::WanderingTrader(_))
    }

    /// Whether the species is a `Monster` (the class). The other hostile mobs are only
    /// [`is_enemy`](Self::is_enemy).
    pub const fn is_monster(&self) -> bool {
        matches!(
            self,
            Self::Zombie(_)
                | Self::Husk(_)
                | Self::Frostbite(_)
                | Self::Skeleton(_)
                | Self::Creeper(_)
                | Self::Spider(_)
                | Self::CaveSpider(_)
                | Self::Enderman(_)
                | Self::Witch(_)
                | Self::Drowned(_)
                | Self::ZombieVillager(_)
                | Self::ZombifiedPiglin(_)
                | Self::Giant(_)
                | Self::Stray(_)
                | Self::Bogged(_)
                | Self::Parched(_)
                | Self::WitherSkeleton(_)
                | Self::Silverfish(_)
                | Self::Endermite(_)
                | Self::Zoglin(_)
                | Self::Guardian(_)
                | Self::ElderGuardian(_)
                | Self::Piglin(_)
                | Self::PiglinBrute(_)
                | Self::Blaze(_)
                | Self::Pillager(_)
                | Self::Vindicator(_)
                | Self::Ravager(_)
                | Self::Evoker(_)
                | Self::Vex(_)
                | Self::Illusioner(_)
                // M11c2 BR.
                | Self::Breeze(_)
                // M11c2 WS.
                | Self::Wither(_)
                // M11c2 CK.
                | Self::Creaking(_)
                // M11c2 WD.
                | Self::Warden(_)
        )
    }

    /// Whether the species is an `Enemy`: every `Monster`, and the slime, the magma cube,
    /// the ghast, the phantom, the shulker, the hoglin and the ender dragon.
    pub const fn is_enemy(&self) -> bool {
        self.is_monster()
            || matches!(
                self,
                Self::Slime(_)
                    | Self::MagmaCube(_)
                    | Self::Ghast(_)
                    | Self::Phantom(_)
                    | Self::Shulker(_)
                    | Self::Hoglin(_)
                    | Self::EnderDragon(_)
            )
    }

    /// [`is_enemy`](Self::is_enemy) by entity type id (`target instanceof Enemy` of a type that
    /// only its id is known of). The table is built once: target scans ask per candidate.
    pub fn type_is_enemy(type_id: i32) -> bool {
        static ENEMIES: std::sync::OnceLock<Vec<bool>> = std::sync::OnceLock::new();
        let enemies = ENEMIES.get_or_init(|| {
            (0..)
                .map_while(|id| crate::entity::types::type_name(id).map(|_| id))
                .map(|id| Self::for_type(id).is_enemy())
                .collect()
        });
        usize::try_from(type_id)
            .ok()
            .and_then(|id| enemies.get(id))
            .is_some_and(|&enemy| enemy)
    }

    /// Whether the type is removed on peaceful (`EntityType.Builder.notInPeaceful`): the
    /// monsters but the piglin, plus the slime, the magma cube, the ghast, the hoglin and the
    /// phantom.
    pub const fn despawns_in_peaceful(&self) -> bool {
        (self.is_monster() && !matches!(self, Self::Piglin(_)))
            || matches!(
                self,
                Self::Slime(_)
                    | Self::MagmaCube(_)
                    | Self::Ghast(_)
                    | Self::Hoglin(_)
                    | Self::Phantom(_)
            )
    }

    /// Whether the species is one of the M11c1 kinds (their hooks live in their kind files).
    pub const fn is_c1(&self) -> bool {
        matches!(
            self,
            Self::Drowned(_)
                | Self::ZombieVillager(_)
                | Self::ZombifiedPiglin(_)
                | Self::Giant(_)
                | Self::Stray(_)
                | Self::Bogged(_)
                | Self::Parched(_)
                | Self::WitherSkeleton(_)
                | Self::Silverfish(_)
                | Self::Endermite(_)
                | Self::MagmaCube(_)
                | Self::SulfurCube(_)
                | Self::Hoglin(_)
                | Self::Zoglin(_)
                | Self::Guardian(_)
                | Self::ElderGuardian(_)
                | Self::Shulker(_)
                | Self::CamelHusk(_)
                | Self::ZombieNautilus(_)
                | Self::Piglin(_)
                | Self::PiglinBrute(_)
                | Self::Blaze(_)
                | Self::Ghast(_)
                | Self::Strider(_)
                | Self::Pillager(_)
                | Self::Vindicator(_)
                | Self::Ravager(_)
                | Self::Evoker(_)
                | Self::Vex(_)
                | Self::Illusioner(_)
                | Self::Phantom(_)
                // M11c2 WS.
                | Self::Wither(_)
        )
    }

    /// Whether the species is one of the M11e SK-K kinds (villager, wandering trader).
    pub const fn is_e1(&self) -> bool {
        matches!(self, Self::Villager(_) | Self::WanderingTrader(_))
    }

    /// Whether the species is one of the M11c2 kinds (their hooks live in their kind files).
    pub const fn is_c2(&self) -> bool {
        matches!(self, Self::Breeze(_) | Self::Creaking(_) | Self::Warden(_))
    }

    /// The creaking's fields.
    pub const fn creaking(&self) -> Option<&CreakingData> {
        match self {
            Self::Creaking(data) => Some(data),
            _ => None,
        }
    }

    /// The creaking's fields, mutable.
    pub const fn creaking_mut(&mut self) -> Option<&mut CreakingData> {
        match self {
            Self::Creaking(data) => Some(data),
            _ => None,
        }
    }

    /// A fish's `FromBucket`, `None` for any other species.
    pub const fn from_bucket(&self) -> Option<bool> {
        match self {
            Self::Cod(data) => Some(data.from_bucket),
            Self::Salmon(data) => Some(data.from_bucket),
            Self::Pufferfish(data) => Some(data.from_bucket),
            Self::TropicalFish(data) => Some(data.from_bucket),
            _ => None,
        }
    }

    /// The school of a schooling fish (cod, salmon, tropical fish).
    pub const fn school(&self) -> Option<&School> {
        match self {
            Self::Cod(CodData { school, .. })
            | Self::Salmon(SalmonData { school, .. })
            | Self::TropicalFish(TropicalFishData { school, .. }) => Some(school),
            _ => None,
        }
    }

    /// The school of a schooling fish, mutable.
    pub const fn school_mut(&mut self) -> Option<&mut School> {
        match self {
            Self::Cod(CodData { school, .. })
            | Self::Salmon(SalmonData { school, .. })
            | Self::TropicalFish(TropicalFishData { school, .. }) => Some(school),
            _ => None,
        }
    }

    /// The zombie fields of a zombie, a husk, a drowned, a zombie villager or a zombified
    /// piglin.
    pub const fn zombie(&self) -> Option<&ZombieData> {
        match self {
            Self::Zombie(data) | Self::Husk(data) => Some(data),
            Self::Frostbite(FrostbiteData { zombie, .. })
            | Self::Drowned(DrownedData { zombie, .. })
            | Self::ZombieVillager(ZombieVillagerData { zombie, .. })
            | Self::ZombifiedPiglin(ZombifiedPiglinData { zombie, .. }) => Some(zombie),
            _ => None,
        }
    }

    /// The zombie fields of a zombie or a husk, mutable.
    pub const fn zombie_mut(&mut self) -> Option<&mut ZombieData> {
        match self {
            Self::Zombie(data) | Self::Husk(data) => Some(data),
            Self::Frostbite(FrostbiteData { zombie, .. })
            | Self::Drowned(DrownedData { zombie, .. })
            | Self::ZombieVillager(ZombieVillagerData { zombie, .. })
            | Self::ZombifiedPiglin(ZombifiedPiglinData { zombie, .. }) => Some(zombie),
            _ => None,
        }
    }

    /// The spider fields of a spider or a cave spider.
    pub const fn spider(&self) -> Option<&SpiderData> {
        match self {
            Self::Spider(data) | Self::CaveSpider(data) => Some(data),
            _ => None,
        }
    }

    /// The spider fields of a spider or a cave spider, mutable.
    pub const fn spider_mut(&mut self) -> Option<&mut SpiderData> {
        match self {
            Self::Spider(data) | Self::CaveSpider(data) => Some(data),
            _ => None,
        }
    }

    /// The `AbstractSkeleton` fields of a skeleton or a skeleton variant.
    pub const fn skeleton(&self) -> Option<&SkeletonData> {
        match self {
            Self::Skeleton(data)
            | Self::Stray(StrayData { skeleton: data })
            | Self::Bogged(BoggedData { skeleton: data, .. })
            | Self::Parched(ParchedData { skeleton: data })
            | Self::WitherSkeleton(WitherSkeletonData { skeleton: data }) => Some(data),
            _ => None,
        }
    }

    /// The `AbstractSkeleton` fields, mutable.
    pub const fn skeleton_mut(&mut self) -> Option<&mut SkeletonData> {
        match self {
            Self::Skeleton(data)
            | Self::Stray(StrayData { skeleton: data })
            | Self::Bogged(BoggedData { skeleton: data, .. })
            | Self::Parched(ParchedData { skeleton: data })
            | Self::WitherSkeleton(WitherSkeletonData { skeleton: data }) => Some(data),
            _ => None,
        }
    }

    /// The `Raider` fields of a raider (the witch, the illagers, the ravager).
    pub const fn raider(&self) -> Option<&RaiderData> {
        match self {
            Self::Witch(WitchData { raider, .. })
            | Self::Pillager(PillagerData { raider, .. })
            | Self::Vindicator(VindicatorData { raider, .. })
            | Self::Ravager(RavagerData { raider, .. })
            | Self::Evoker(EvokerData { raider, .. })
            | Self::Illusioner(IllusionerData { raider, .. }) => Some(raider),
            _ => None,
        }
    }

    /// The `Raider` fields, mutable.
    pub const fn raider_mut(&mut self) -> Option<&mut RaiderData> {
        match self {
            Self::Witch(WitchData { raider, .. })
            | Self::Pillager(PillagerData { raider, .. })
            | Self::Vindicator(VindicatorData { raider, .. })
            | Self::Ravager(RavagerData { raider, .. })
            | Self::Evoker(EvokerData { raider, .. })
            | Self::Illusioner(IllusionerData { raider, .. }) => Some(raider),
            _ => None,
        }
    }

    /// Whether the species is an `AbstractIllager`.
    pub const fn is_illager(&self) -> bool {
        matches!(
            self,
            Self::Pillager(_) | Self::Vindicator(_) | Self::Evoker(_) | Self::Illusioner(_)
        )
    }

    /// The `AbstractCubeMob` fields of a slime, a magma cube or a sulfur cube.
    pub const fn cube(&self) -> Option<&SlimeData> {
        match self {
            Self::Slime(data)
            | Self::MagmaCube(MagmaCubeData { cube: data })
            | Self::SulfurCube(SulfurCubeData { cube: data, .. }) => Some(data),
            _ => None,
        }
    }

    /// The `AbstractCubeMob` fields, mutable.
    pub const fn cube_mut(&mut self) -> Option<&mut SlimeData> {
        match self {
            Self::Slime(data)
            | Self::MagmaCube(MagmaCubeData { cube: data })
            | Self::SulfurCube(SulfurCubeData { cube: data, .. }) => Some(data),
            _ => None,
        }
    }

    /// The `AbstractNautilus` fields of the living or zombie nautilus.
    pub const fn nautilus_base(&self) -> Option<&super::kinds::abstract_nautilus::NautilusBase> {
        match self {
            Self::Nautilus(data) => Some(&data.base),
            Self::ZombieNautilus(data) => Some(&data.base),
            _ => None,
        }
    }

    /// The `AbstractNautilus` fields, mutable.
    pub fn nautilus_base_mut(
        &mut self,
    ) -> Option<&mut super::kinds::abstract_nautilus::NautilusBase> {
        match self {
            Self::Nautilus(data) => Some(&mut data.base),
            Self::ZombieNautilus(data) => Some(&mut data.base),
            _ => None,
        }
    }

    /// Reads the species keys of `nbt` into this species (`readAdditionalSaveData`).
    #[allow(clippy::too_many_lines, reason = "one arm per species")]
    pub fn load(&mut self, nbt: &Compound) {
        match self {
            Self::Generic | Self::Spider(_) | Self::CaveSpider(_) | Self::Squid(_) => {}
            Self::GlowSquid(data) => {
                data.dark_ticks = nbt.int("DarkTicksRemaining").unwrap_or(0);
            }
            Self::Enderman(data) => data.load(nbt),
            Self::Slime(data) => data.load(nbt),
            Self::Drowned(data) => data.load(nbt),
            Self::ZombieVillager(data) => data.load(nbt),
            Self::ZombifiedPiglin(data) => data.load(nbt),
            Self::Giant(data) => data.load(nbt),
            Self::Stray(data) => data.load(nbt),
            Self::Bogged(data) => data.load(nbt),
            Self::Parched(data) => data.load(nbt),
            Self::WitherSkeleton(data) => data.load(nbt),
            Self::Silverfish(data) => data.load(nbt),
            Self::Endermite(data) => data.load(nbt),
            Self::MagmaCube(data) => data.load(nbt),
            Self::SulfurCube(data) => data.load(nbt),
            Self::Hoglin(data) => data.load(nbt),
            Self::Zoglin(data) => data.load(nbt),
            Self::Guardian(data) | Self::ElderGuardian(data) => data.load(nbt),
            Self::Shulker(data) => data.load(nbt),
            Self::CamelHusk(data) => data.load(nbt),
            Self::ZombieNautilus(data) => data.load(nbt),
            Self::Piglin(data) => data.load(nbt),
            Self::PiglinBrute(data) => data.load(nbt),
            Self::Blaze(data) => data.load(nbt),
            Self::Ghast(data) => data.load(nbt),
            Self::Strider(data) => data.load(nbt),
            Self::Pillager(data) => data.load(nbt),
            Self::Vindicator(data) => data.load(nbt),
            Self::Ravager(data) => data.load(nbt),
            Self::Evoker(data) => data.load(nbt),
            Self::Vex(data) => data.load(nbt),
            Self::Illusioner(data) => data.load(nbt),
            Self::Phantom(data) => data.load(nbt),
            Self::EnderDragon(data) => data.load(nbt),
            Self::Breeze(data) => data.load(nbt),
            Self::Wither(data) => data.load(nbt),
            Self::Creaking(data) => data.load(nbt),
            Self::Warden(data) => data.load(nbt),
            Self::Bat(data) => {
                data.flags = nbt.byte("BatFlags").map_or(0, |b| b.to_ne_bytes()[0]);
            }
            Self::Cod(data) => data.from_bucket = from_bucket(nbt),
            Self::Salmon(data) => {
                data.from_bucket = from_bucket(nbt);
                data.size = nbt
                    .string("type")
                    .and_then(SalmonSize::from_name)
                    .unwrap_or_default();
            }
            Self::Pufferfish(data) => {
                data.from_bucket = from_bucket(nbt);
                data.puff_state = nbt.int("PuffState").unwrap_or(0).min(2);
            }
            Self::TropicalFish(data) => {
                data.from_bucket = from_bucket(nbt);
                data.variant = nbt.int("Variant").unwrap_or(0);
            }
            Self::Witch(data) => data.raider.load(nbt),
            Self::Pig(data) => {
                read_variant(nbt, "variant", PIG_VARIANTS, &mut data.variant);
                read_variant(
                    nbt,
                    "sound_variant",
                    PIG_SOUND_VARIANTS,
                    &mut data.sound_variant,
                );
                crate::entity::mob::steer::load(&mut data.boost, nbt);
            }
            Self::Sheep(data) => {
                data.sheared = nbt.boolean("Sheared").unwrap_or(false);
                data.color = read_dye_byte(nbt.get("Color"));
            }
            Self::Zombie(data) | Self::Husk(data) => {
                super::kinds::zombie::load_data(data, nbt);
            }
            // `Frostbite.convertsWhenFreezing` is false: only the drowning tracker is saved.
            Self::Frostbite(FrostbiteData { zombie: data, .. }) => {
                super::kinds::zombie::load_data_with(data, nbt, true, false);
            }
            Self::Skeleton(data) => {
                data.freezing
                    .load(nbt, "FreezingTime", "StrayConversionTime");
                data.should_burn_in_day = nbt.boolean("Paper.ShouldBurnInDay").unwrap_or(true);
            }
            Self::Cow(data) => {
                read_variant(nbt, "variant", COW_VARIANTS, &mut data.variant);
                read_variant(
                    nbt,
                    "sound_variant",
                    COW_SOUND_VARIANTS,
                    &mut data.sound_variant,
                );
            }
            Self::Chicken(data) => {
                data.jockey = nbt.boolean("IsChickenJockey").unwrap_or(false);
                if let Some(time) = nbt.int("EggLayTime") {
                    data.egg_time = time;
                }
                read_variant(nbt, "variant", CHICKEN_VARIANTS, &mut data.variant);
                read_variant(
                    nbt,
                    "sound_variant",
                    CHICKEN_SOUND_VARIANTS,
                    &mut data.sound_variant,
                );
            }
            Self::Creeper(data) => {
                data.powered = nbt.boolean("powered").unwrap_or(false);
                data.max_swell = nbt.short("Fuse").unwrap_or(DEFAULT_MAX_SWELL);
                data.explosion_radius = nbt
                    .byte("ExplosionRadius")
                    .unwrap_or(DEFAULT_EXPLOSION_RADIUS);
                if nbt.boolean("ignited").unwrap_or(false) {
                    data.ignited = true;
                }
            }
            Self::Armadillo(data) => {
                data.state = nbt
                    .string("state")
                    .and_then(ArmadilloState::from_name)
                    .unwrap_or_default();
                data.in_state_ticks = 0;
                if let Some(time) = nbt.int("scute_time") {
                    data.scute_time = time;
                }
            }
            Self::Horse(data) => data.load_horse(nbt),
            Self::Donkey(data) => data.load(nbt),
            Self::Mule(data) => data.load(nbt),
            Self::SkeletonHorse(data) => data.load(nbt),
            Self::ZombieHorse(data) => data.load(nbt),
            Self::Llama(data) => data.load(nbt),
            Self::TraderLlama(data) => data.load(nbt),
            Self::Wolf(data) => data.load(nbt),
            Self::Cat(data) => data.load(nbt),
            Self::Ocelot(data) => data.load(nbt),
            Self::Camel(data) => data.load(nbt),
            Self::Fox(data) => data.load(nbt),
            Self::Rabbit(data) => data.load(nbt),
            Self::Turtle(data) => data.load(nbt),
            Self::Frog(data) => data.load(nbt),
            Self::Tadpole(data) => data.load(nbt),
            Self::Parrot(data) => data.load(nbt),
            Self::Axolotl(data) => data.load(nbt),
            Self::Goat(data) => data.load(nbt),
            Self::PolarBear(data) => data.load(nbt),
            Self::Bee(data) => data.load(nbt),
            Self::Panda(data) => data.load(nbt),
            Self::IronGolem(data) => data.load(nbt),
            Self::SnowGolem(data) => data.load(nbt),
            Self::Sniffer(data) => data.load(nbt),
            Self::Allay(data) => data.load(nbt),
            Self::HappyGhast(data) => data.load(nbt),
            Self::Nautilus(data) => data.load(nbt),
            Self::Dolphin(data) => data.load(nbt),
            Self::Mooshroom(data) => data.load(nbt),
            Self::CopperGolem(data) => data.load(nbt),
            Self::Villager(data) => data.load(nbt),
            Self::WanderingTrader(data) => data.load(nbt),
        }
    }

    /// Writes the species keys into `out`, in vanilla's order (Paper's keys where Paper
    /// writes them).
    #[allow(clippy::too_many_lines, reason = "one arm per species")]
    pub fn save(&self, out: &mut Compound) {
        match self {
            Self::Generic | Self::Spider(_) | Self::CaveSpider(_) | Self::Squid(_) => {}
            Self::GlowSquid(data) => {
                out.insert("DarkTicksRemaining", data.dark_ticks);
            }
            Self::Enderman(data) => data.save(out),
            Self::Slime(data) => data.save(out),
            Self::Drowned(data) => data.save(out),
            Self::ZombieVillager(data) => data.save(out),
            Self::ZombifiedPiglin(data) => data.save(out),
            Self::Giant(data) => data.save(out),
            Self::Stray(data) => data.save(out),
            Self::Bogged(data) => data.save(out),
            Self::Parched(data) => data.save(out),
            Self::WitherSkeleton(data) => data.save(out),
            Self::Silverfish(data) => data.save(out),
            Self::Endermite(data) => data.save(out),
            Self::MagmaCube(data) => data.save(out),
            Self::SulfurCube(data) => data.save(out),
            Self::Hoglin(data) => data.save(out),
            Self::Zoglin(data) => data.save(out),
            Self::Guardian(data) | Self::ElderGuardian(data) => data.save(out),
            Self::Shulker(data) => data.save(out),
            Self::CamelHusk(data) => data.save(out),
            Self::ZombieNautilus(data) => data.save(out),
            Self::Piglin(data) => data.save(out),
            Self::PiglinBrute(data) => data.save(out),
            Self::Blaze(data) => data.save(out),
            Self::Ghast(data) => data.save(out),
            Self::Strider(data) => data.save(out),
            Self::Pillager(data) => data.save(out),
            Self::Vindicator(data) => data.save(out),
            Self::Ravager(data) => data.save(out),
            Self::Evoker(data) => data.save(out),
            Self::Vex(data) => data.save(out),
            Self::Illusioner(data) => data.save(out),
            Self::Phantom(data) => data.save(out),
            Self::EnderDragon(data) => data.save(out),
            Self::Breeze(data) => data.save(out),
            Self::Wither(data) => data.save(out),
            Self::Creaking(data) => data.save(out),
            Self::Warden(data) => data.save(out),
            Self::Bat(data) => {
                out.insert("BatFlags", i8::from_ne_bytes([data.flags]));
            }
            Self::Cod(data) => {
                out.insert("FromBucket", data.from_bucket);
            }
            Self::Salmon(data) => {
                out.insert("FromBucket", data.from_bucket);
                out.insert("type", Tag::String(data.size.name().to_owned()));
            }
            Self::Pufferfish(data) => {
                out.insert("FromBucket", data.from_bucket);
                out.insert("PuffState", data.puff_state);
            }
            Self::TropicalFish(data) => {
                out.insert("FromBucket", data.from_bucket);
                out.insert("Variant", data.variant);
            }
            Self::Witch(data) => data.raider.save(out),
            Self::Pig(data) => {
                out.insert("variant", data.variant);
                out.insert("sound_variant", data.sound_variant);
                crate::entity::mob::steer::save(&data.boost, out);
            }
            Self::Sheep(data) => {
                out.insert("Sheared", data.sheared);
                #[allow(clippy::cast_possible_wrap, reason = "a dye id below 16")]
                out.insert("Color", data.color as i8);
            }
            Self::Zombie(data) | Self::Husk(data) => {
                super::kinds::zombie::save_data(data, out);
            }
            Self::Frostbite(FrostbiteData { zombie: data, .. }) => {
                super::kinds::zombie::save_data_with(data, out, true, false);
            }
            Self::Skeleton(data) => {
                data.freezing
                    .save(out, "FreezingTime", "StrayConversionTime");
                out.insert("Paper.ShouldBurnInDay", data.should_burn_in_day);
            }
            Self::Cow(data) => {
                out.insert("variant", data.variant);
                out.insert("sound_variant", data.sound_variant);
            }
            Self::Chicken(data) => {
                out.insert("IsChickenJockey", data.jockey);
                out.insert("EggLayTime", data.egg_time);
                out.insert("variant", data.variant);
                out.insert("sound_variant", data.sound_variant);
            }
            Self::Armadillo(data) => {
                out.insert("state", Tag::String(data.state.name().to_owned()));
                out.insert("scute_time", data.scute_time);
            }
            Self::Creeper(data) => {
                out.insert("powered", data.powered);
                out.insert("Fuse", data.max_swell);
                out.insert("ExplosionRadius", data.explosion_radius);
                out.insert("ignited", data.ignited);
            }
            Self::Horse(data) => data.save_horse(out),
            Self::Donkey(data) => data.save(out),
            Self::Mule(data) => data.save(out),
            Self::SkeletonHorse(data) => data.save(out),
            Self::ZombieHorse(data) => data.save(out),
            Self::Llama(data) => data.save(out),
            Self::TraderLlama(data) => data.save(out),
            Self::Wolf(data) => data.save(out),
            Self::Cat(data) => data.save(out),
            Self::Ocelot(data) => data.save(out),
            Self::Camel(data) => data.save(out),
            Self::Fox(data) => data.save(out),
            Self::Rabbit(data) => data.save(out),
            Self::Turtle(data) => data.save(out),
            Self::Frog(data) => data.save(out),
            Self::Tadpole(data) => data.save(out),
            Self::Parrot(data) => data.save(out),
            Self::Axolotl(data) => data.save(out),
            Self::Goat(data) => data.save(out),
            Self::PolarBear(data) => data.save(out),
            Self::Bee(data) => data.save(out),
            Self::Panda(data) => data.save(out),
            Self::IronGolem(data) => data.save(out),
            Self::SnowGolem(data) => data.save(out),
            Self::Sniffer(data) => data.save(out),
            Self::Allay(data) => data.save(out),
            Self::HappyGhast(data) => data.save(out),
            Self::Nautilus(data) => data.save(out),
            Self::Dolphin(data) => data.save(out),
            Self::Mooshroom(data) => data.save(out),
            Self::CopperGolem(data) => data.save(out),
            Self::Villager(data) => data.save(out),
            Self::WanderingTrader(data) => data.save(out),
        }
    }
}

/// The species keys every species codec owns (they are not unknown keys of a loaded mob).
pub const SPECIES_KEYS: &[&str] = &[
    "IsBaby",
    "CanBreakDoors",
    "DrownedConversionTime",
    "InWaterTime",
    "StrayConversionTime",
    "FreezingTime",
    "FrostbiteConversionTime",
    "Paper.ShouldBurnInDay",
    "variant",
    "sound_variant",
    "IsChickenJockey",
    "EggLayTime",
    "state",
    "scute_time",
    // M11b ES: the enderman (`carriedBlockState`, `NeutralMob`'s anger keys and the legacy
    // `AngerTime`) and the slime (`Size`, `wasOnGround`, Paper's `Paper.canWander`).
    "carriedBlockState",
    "anger_end_time",
    "angry_at",
    "AngerTime",
    "Size",
    "wasOnGround",
    "Paper.canWander",
    // M11b CS: the creeper.
    "powered",
    "Fuse",
    "ExplosionRadius",
    "ignited",
    // M11b BJ: the bat.
    "BatFlags",
    // M11b FI: the fish.
    "FromBucket",
    "type",
    "PuffState",
    "Variant",
    // M11b AQ: the glow squid.
    "DarkTicksRemaining",
    // M11b WPS: the witch (`PatrollingMonster`, `Raider`) and the sheep.
    "patrol_target",
    "PatrolLeader",
    "Patrolling",
    "Wave",
    "CanJoinRaid",
    "RaidId",
    "Sheared",
    "Color",
    // M11c2 WD: the warden (its anger table and its vibration listener state).
    "anger",
    "listener",
];

pub use super::kinds::blaze::BlazeData;
pub use super::kinds::bogged::BoggedData;
pub use super::kinds::breeze::BreezeData;
pub use super::kinds::camel_husk::CamelHuskData;
pub use super::kinds::creaking::CreakingData;
pub use super::kinds::drowned::DrownedData;
pub use super::kinds::elder_guardian::ElderGuardianData;
pub use super::kinds::ender_dragon::EnderDragonData;
pub use super::kinds::enderman::EndermanData;
pub use super::kinds::endermite::EndermiteData;
pub use super::kinds::evoker::EvokerData;
pub use super::kinds::frostbite::FrostbiteData;
pub use super::kinds::ghast::GhastData;
pub use super::kinds::giant::GiantData;
pub use super::kinds::guardian::GuardianData;
pub use super::kinds::hoglin::HoglinData;
pub use super::kinds::illusioner::IllusionerData;
pub use super::kinds::magma_cube::MagmaCubeData;
pub use super::kinds::parched::ParchedData;
pub use super::kinds::phantom::PhantomData;
pub use super::kinds::piglin::PiglinData;
pub use super::kinds::piglin_brute::PiglinBruteData;
pub use super::kinds::pillager::PillagerData;
pub use super::kinds::ravager::RavagerData;
pub use super::kinds::shulker::ShulkerData;
pub use super::kinds::silverfish::SilverfishData;
pub use super::kinds::slime::SlimeData;
pub use super::kinds::stray::StrayData;
pub use super::kinds::strider::StriderData;
pub use super::kinds::sulfur_cube::SulfurCubeData;
pub use super::kinds::vex::VexData;
pub use super::kinds::vindicator::VindicatorData;
pub use super::kinds::warden::WardenData;
pub use super::kinds::wither::WitherData;
pub use super::kinds::wither_skeleton::WitherSkeletonData;
pub use super::kinds::zoglin::ZoglinData;
pub use super::kinds::zombie_nautilus::ZombieNautilusData;
pub use super::kinds::zombie_villager::ZombieVillagerData;
pub use super::kinds::zombified_piglin::ZombifiedPiglinData;
// M11d SK-M: the horse family and the llamas.
pub use super::kinds::abstract_chested_horse::ChestData;
pub use super::kinds::abstract_horse::HorseData;
pub use super::kinds::donkey::DonkeyData;
pub use super::kinds::llama::LlamaData;
pub use super::kinds::mule::MuleData;
pub use super::kinds::skeleton_horse::SkeletonHorseData;
pub use super::kinds::trader_llama::TraderLlamaData;
pub use super::kinds::zombie_horse::ZombieHorseData;
// M11d SK-M tranche B: the wolf, cat, ocelot and camel species.
pub use super::kinds::camel_species::CamelData;
pub use super::kinds::cat::CatData;
pub use super::kinds::ocelot::OcelotData;
pub use super::kinds::wolf::WolfData;
// M11d SK-M tranche C: the fox, rabbit, turtle, frog, tadpole and parrot.
pub use super::kinds::fox::FoxData;
pub use super::kinds::frog::FrogData;
pub use super::kinds::parrot::ParrotData;
pub use super::kinds::rabbit::RabbitData;
pub use super::kinds::tadpole::TadpoleData;
pub use super::kinds::turtle::TurtleData;
// M11d SK-M tranche D: the axolotl, goat, polar bear, bee, panda and the two golems.
pub use super::kinds::axolotl::AxolotlData;
pub use super::kinds::bee::BeeData;
pub use super::kinds::goat::GoatData;
pub use super::kinds::iron_golem::IronGolemData;
pub use super::kinds::panda::PandaData;
pub use super::kinds::polar_bear::PolarBearData;
pub use super::kinds::snow_golem::SnowGolemData;
// M11d SK-M tranche E: the sniffer, allay, happy ghast, nautilus, dolphin, mooshroom and
// copper golem.
pub use super::kinds::allay::AllayData;
pub use super::kinds::copper_golem::CopperGolemData;
pub use super::kinds::dolphin::DolphinData;
pub use super::kinds::happy_ghast::HappyGhastData;
pub use super::kinds::mooshroom::MooshroomData;
pub use super::kinds::nautilus::NautilusData;
pub use super::kinds::sniffer::SnifferData;

// M11e SK-K: the villager and the wandering trader.
pub use super::kinds::villager::VillagerState;
pub use super::kinds::wandering_trader::TraderState;

/// `Creeper.DEFAULT_MAX_SWELL`: the fuse in ticks.
pub const DEFAULT_MAX_SWELL: i16 = 30;
/// `Creeper.DEFAULT_EXPLOSION_RADIUS`.
pub const DEFAULT_EXPLOSION_RADIUS: i8 = 3;

/// `Creeper`'s fields.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreeperData {
    /// `swell`: ticks of the fuse so far (not saved).
    pub swell: i32,
    /// `oldSwell` (not saved).
    pub old_swell: i32,
    /// `maxSwell` (`Fuse`).
    pub max_swell: i16,
    /// `explosionRadius` (`ExplosionRadius`).
    pub explosion_radius: i8,
    /// The swell direction (synched `DATA_SWELL_DIR`, −1 or 1; not saved).
    pub swell_dir: i32,
    /// `powered` (synched `DATA_IS_POWERED`).
    pub powered: bool,
    /// `ignited` (synched `DATA_IS_IGNITED`).
    pub ignited: bool,
    /// `droppedSkulls` (not saved).
    pub dropped_skulls: bool,
}

impl Default for CreeperData {
    fn default() -> Self {
        Self {
            swell: 0,
            old_swell: 0,
            max_swell: DEFAULT_MAX_SWELL,
            explosion_radius: DEFAULT_EXPLOSION_RADIUS,
            swell_dir: -1,
            powered: false,
            ignited: false,
            dropped_skulls: false,
        }
    }
}

/// `Bat`'s fields.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BatData {
    /// `DATA_ID_FLAGS` (`BatFlags`): bit 0 is resting.
    pub flags: u8,
    /// `targetPosition`: where a flying bat heads (not saved).
    pub target: Option<plank_types::BlockPos>,
}

impl Default for BatData {
    /// The constructor's `setResting(true)` (a loaded bat then reads `BatFlags`, 0 when
    /// missing).
    fn default() -> Self {
        Self {
            flags: 1,
            target: None,
        }
    }
}

/// `Spider`'s fields (also the cave spider's).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SpiderData {
    /// The synched flags (`DATA_FLAGS_ID`; bit 0 climbing; not saved).
    pub flags: u8,
}

impl SpiderData {
    /// `isClimbing`.
    pub const fn climbing(self) -> bool {
        self.flags & 1 != 0
    }
}

/// `CaveSpider`'s fields: the spider's.
pub type CaveSpiderData = SpiderData;

/// `Squid`'s fields (none saved; the body angles are the client's, kept for the ink).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SquidData {
    /// `xBodyRot`: the body pitch.
    pub x_body_rot: f32,
    /// `xBodyRotO`.
    pub x_body_rot_o: f32,
    /// `zBodyRot`: the body roll.
    pub z_body_rot: f32,
    /// `zBodyRotO`.
    pub z_body_rot_o: f32,
    /// `tentacleMovement`: the stroke's phase, 0 to 2π.
    pub tentacle_movement: f32,
    /// `oldTentacleMovement`.
    pub old_tentacle_movement: f32,
    /// `tentacleAngle`.
    pub tentacle_angle: f32,
    /// `oldTentacleAngle`.
    pub old_tentacle_angle: f32,
    /// `tentacleSpeed` (drawn by the constructor).
    pub tentacle_speed: f32,
    /// `rotateSpeed`.
    pub rotate_speed: f32,
    /// `movementVector`: the motion a stroke sets.
    pub movement_vector: plank_types::Vec3,
}

/// `GlowSquid`'s fields.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct GlowSquidData {
    /// The squid's fields.
    pub squid: SquidData,
    /// `DarkTicksRemaining` (synched `DATA_DARK_TICKS_REMAINING`).
    pub dark_ticks: i32,
}

/// `minecraft:cow_variant` in registry order.
pub const COW_VARIANTS: &[&str] = &["minecraft:cold", "minecraft:temperate", "minecraft:warm"];
/// `minecraft:cow_sound_variant` in registry order.
pub const COW_SOUND_VARIANTS: &[&str] = &["minecraft:classic", "minecraft:moody"];
/// `minecraft:chicken_variant` in registry order.
pub const CHICKEN_VARIANTS: &[&str] = &["minecraft:cold", "minecraft:temperate", "minecraft:warm"];
/// `minecraft:chicken_sound_variant` in registry order.
pub const CHICKEN_SOUND_VARIANTS: &[&str] = &["minecraft:classic", "minecraft:picky"];
/// `minecraft:pig_variant` in registry order.
pub const PIG_VARIANTS: &[&str] = &["minecraft:cold", "minecraft:temperate", "minecraft:warm"];
/// `minecraft:pig_sound_variant` in registry order.
pub const PIG_SOUND_VARIANTS: &[&str] = &["minecraft:big", "minecraft:classic", "minecraft:mini"];
/// `minecraft:wolf_variant` in registry order.
pub const WOLF_VARIANTS: &[&str] = &[
    "minecraft:ashen",
    "minecraft:black",
    "minecraft:chestnut",
    "minecraft:pale",
    "minecraft:rusty",
    "minecraft:snowy",
    "minecraft:spotted",
    "minecraft:striped",
    "minecraft:woods",
];
/// `minecraft:wolf_sound_variant` in registry order.
pub const WOLF_SOUND_VARIANTS: &[&str] = &[
    "minecraft:angry",
    "minecraft:big",
    "minecraft:classic",
    "minecraft:cute",
    "minecraft:grumpy",
    "minecraft:puglin",
    "minecraft:sad",
];

/// The default farm animal variant (`TEMPERATE`).
pub const TEMPERATE: &str = "minecraft:temperate";
/// The default sound variant (`CLASSIC`).
pub const CLASSIC: &str = "minecraft:classic";
/// The fallback wolf variant (`WolfVariants.DEFAULT`, pale).
pub const PALE: &str = "minecraft:pale";
/// The default wolf collar colour: red, dye id 14 (`DyeColor.RED`).
pub const DEFAULT_COLLAR: u8 = 14;

/// Reads a variant key: a name of `known` replaces `current`, anything else keeps it.
fn read_variant(nbt: &Compound, key: &str, known: &[&'static str], current: &mut &'static str) {
    let Some(name) = nbt.string(key) else {
        return;
    };
    let name = if name.contains(':') {
        name.to_owned()
    } else {
        format!("minecraft:{name}")
    };
    if let Some(found) = known.iter().find(|entry| **entry == name) {
        *current = found;
    }
}

/// `ConversionTracker`: the affliction time (ticks in water or powder snow) and the
/// conversion countdown (research M3.1, M3.3). The conversion itself and its tick are ZS's.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ConversionTracker {
    /// `afflictionTime`.
    pub affliction_time: i32,
    /// `conversionTime` (meaningful while converting).
    pub conversion_time: i32,
    /// The converting flag (synched: the shaking metadata).
    pub converting: bool,
    /// Whether the mob was afflicted at its last tick (`isAfflicted`, the condition read when
    /// saving: not afflicted saves the affliction time as −1).
    pub afflicted: bool,
}

impl ConversionTracker {
    /// `readAdditionalSaveData`: the affliction time (0 when absent), and a conversion time
    /// other than −1 starts converting.
    pub fn load(&mut self, nbt: &Compound, affliction_key: &str, conversion_key: &str) {
        self.affliction_time = nbt.int(affliction_key).unwrap_or(0);
        let conversion = nbt.int(conversion_key).unwrap_or(-1);
        if conversion == -1 {
            self.converting = false;
        } else {
            self.conversion_time = conversion;
            self.converting = true;
        }
    }

    /// `addAdditionalSaveData`: the conversion time first (−1 when not converting), then the
    /// affliction time (−1 when not afflicted).
    pub fn save(&self, out: &mut Compound, affliction_key: &str, conversion_key: &str) {
        out.insert(
            conversion_key,
            if self.converting {
                self.conversion_time
            } else {
                -1
            },
        );
        out.insert(
            affliction_key,
            if self.afflicted {
                self.affliction_time
            } else {
                -1
            },
        );
    }
}

/// `Zombie`'s fields (also the husk's).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ZombieData {
    /// `IsBaby` (synched `DATA_BABY_ID`).
    pub baby: bool,
    /// `CanBreakDoors`.
    pub can_break_doors: bool,
    /// The drowning tracker (zombie to drowned, husk to zombie).
    pub drowning: ConversionTracker,
    /// The freezing tracker (zombie to frostbite, frostbite/husk/drowned to zombie).
    pub freezing: ConversionTracker,
    /// Paper's `shouldBurnInDay` (default true).
    pub should_burn_in_day: bool,
    /// `xpReward` multiplied in place by 2.5 at each baby experience call (research M2.6);
    /// `None` until the first call.
    pub xp_reward: Option<i32>,
}

impl Default for ZombieData {
    fn default() -> Self {
        Self {
            baby: false,
            can_break_doors: false,
            drowning: ConversionTracker::default(),
            freezing: ConversionTracker::default(),
            should_burn_in_day: true,
            xp_reward: None,
        }
    }
}

/// `AbstractSkeleton` and `Skeleton`'s fields.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkeletonData {
    /// The freezing tracker (skeleton to stray).
    pub freezing: ConversionTracker,
    /// Paper's `shouldBurnInDay` (default true).
    pub should_burn_in_day: bool,
}

impl Default for SkeletonData {
    fn default() -> Self {
        Self {
            freezing: ConversionTracker::default(),
            should_burn_in_day: true,
        }
    }
}

/// `Cow`'s fields.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CowData {
    /// The `minecraft:cow_variant` entry.
    pub variant: &'static str,
    /// The `minecraft:cow_sound_variant` entry.
    pub sound_variant: &'static str,
}

impl Default for CowData {
    fn default() -> Self {
        Self {
            variant: TEMPERATE,
            sound_variant: CLASSIC,
        }
    }
}

/// `Chicken`'s fields.
#[derive(Debug, Clone, PartialEq)]
pub struct ChickenData {
    /// `IsChickenJockey`.
    pub jockey: bool,
    /// `eggTime` (`EggLayTime`): ticks to the next egg.
    pub egg_time: i32,
    /// The `minecraft:chicken_variant` entry.
    pub variant: &'static str,
    /// The `minecraft:chicken_sound_variant` entry.
    pub sound_variant: &'static str,
    /// `flap` (wing angle; not saved).
    pub flap: f32,
    /// `flapSpeed` (not saved).
    pub flap_speed: f32,
    /// `flapping` (not saved).
    pub flapping: f32,
    /// `nextFlap`: the fly distance of the next flap sound (not saved).
    pub next_flap: f32,
}

impl Default for ChickenData {
    fn default() -> Self {
        Self {
            jockey: false,
            egg_time: 0,
            variant: TEMPERATE,
            sound_variant: CLASSIC,
            flap: 0.0,
            flap_speed: 0.0,
            flapping: 1.0,
            next_flap: 1.0,
        }
    }
}

/// `Armadillo.ArmadilloState` (synched index 18, ids 0 to 3).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ArmadilloState {
    /// `idle`.
    #[default]
    Idle,
    /// `rolling` (10 ticks).
    Rolling,
    /// `scared` (50 ticks).
    Scared,
    /// `unrolling` (30 ticks).
    Unrolling,
}

impl ArmadilloState {
    /// The serialised name.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Rolling => "rolling",
            Self::Scared => "scared",
            Self::Unrolling => "unrolling",
        }
    }

    /// The state named `name`.
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "idle" => Some(Self::Idle),
            "rolling" => Some(Self::Rolling),
            "scared" => Some(Self::Scared),
            "unrolling" => Some(Self::Unrolling),
            _ => None,
        }
    }

    /// The synched id (declaration order).
    pub const fn id(self) -> i32 {
        self as i32
    }
}

/// `Armadillo`'s fields.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ArmadilloData {
    /// The state (`state`).
    pub state: ArmadilloState,
    /// `inStateTicks` (reset on every change; not saved).
    pub in_state_ticks: i64,
    /// `scuteTime` (`scute_time`): ticks to the next shed scute.
    pub scute_time: i32,
}

/// `FromBucket` (absent: false).
fn from_bucket(nbt: &Compound) -> bool {
    nbt.boolean("FromBucket").unwrap_or(false)
}

/// `AbstractSchoolingFish`'s school (not saved): the leader it follows and the size of the
/// school it leads (itself included).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct School {
    /// `leader`: the entity id of the fish it follows.
    pub leader: Option<i32>,
    /// `schoolSize` (1: alone).
    pub size: i32,
}

impl Default for School {
    fn default() -> Self {
        Self {
            leader: None,
            size: 1,
        }
    }
}

/// `Cod`'s fields.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CodData {
    /// `FromBucket` (synched `FROM_BUCKET`).
    pub from_bucket: bool,
    /// The school.
    pub school: School,
}

/// `Salmon.Variant`: the size, saved by name and synched by id (`DATA_TYPE`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum SalmonSize {
    /// `small` (id 0, box scale 0.5).
    Small,
    /// `medium` (id 1, box scale 1; the default).
    #[default]
    Medium,
    /// `large` (id 2, box scale 1.5).
    Large,
}

impl SalmonSize {
    /// The serialised name.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Small => "small",
            Self::Medium => "medium",
            Self::Large => "large",
        }
    }

    /// The size named `name`.
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "small" => Some(Self::Small),
            "medium" => Some(Self::Medium),
            "large" => Some(Self::Large),
            _ => None,
        }
    }

    /// The synched id.
    pub const fn id(self) -> i32 {
        self as i32
    }

    /// The size of id `id` (`ByIdMap.continuous` with `CLAMP`).
    pub const fn from_id(id: i32) -> Self {
        match id {
            i32::MIN..=0 => Self::Small,
            1 => Self::Medium,
            _ => Self::Large,
        }
    }

    /// `boundingBoxScale`.
    pub const fn scale(self) -> f32 {
        match self {
            Self::Small => 0.5,
            Self::Medium => 1.0,
            Self::Large => 1.5,
        }
    }
}

/// `Salmon`'s fields.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SalmonData {
    /// `FromBucket` (synched `FROM_BUCKET`).
    pub from_bucket: bool,
    /// The school.
    pub school: School,
    /// The size (`type`).
    pub size: SalmonSize,
}

/// `Pufferfish`'s fields.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PufferfishData {
    /// `FromBucket` (synched `FROM_BUCKET`).
    pub from_bucket: bool,
    /// `PuffState` (synched `PUFF_STATE`): 0 small, 1 mid, 2 full.
    pub puff_state: i32,
    /// `inflateCounter` (not saved).
    pub inflate_counter: i32,
    /// `deflateTimer` (not saved).
    pub deflate_timer: i32,
}

/// `TropicalFish`'s fields.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TropicalFishData {
    /// `FromBucket` (synched `FROM_BUCKET`).
    pub from_bucket: bool,
    /// The school.
    pub school: School,
    /// The packed variant (`Variant`, synched `DATA_ID_TYPE_VARIANT`): the pattern's packed
    /// id in the low 16 bits, the base colour in bits 16 to 23, the pattern colour above.
    pub variant: i32,
    /// `isSchool` (not saved): false for a rare variant, whose group stops at one.
    pub is_school: bool,
}

impl Default for TropicalFishData {
    fn default() -> Self {
        Self {
            from_bucket: false,
            school: School::default(),
            variant: 0,
            is_school: true,
        }
    }
}

/// A dye id read from a `Color` byte (`DyeColor.LEGACY_ID_CODEC`): out of range reads as white
/// (`byId`'s zero strategy), as does a missing or non-numeric tag.
fn read_dye_byte(tag: Option<&Tag>) -> u8 {
    #[allow(clippy::cast_possible_truncation, reason = "the codec reads a byte")]
    let byte = match tag {
        Some(Tag::Byte(v)) => *v,
        Some(Tag::Short(v)) => *v as i8,
        Some(Tag::Int(v)) => *v as i8,
        Some(Tag::Long(v)) => *v as i8,
        _ => 0,
    };
    u8::try_from(byte).ok().filter(|id| *id < 16).unwrap_or(0)
}

/// `PatrollingMonster` and `Raider`'s saved fields.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RaiderData {
    /// `patrolTarget` (`patrol_target`, omitted when unset).
    pub patrol_target: Option<plank_types::BlockPos>,
    /// `patrolLeader` (`PatrolLeader`).
    pub patrol_leader: bool,
    /// `patrolling` (`Patrolling`).
    pub patrolling: bool,
    /// `wave` (`Wave`).
    pub wave: i32,
    /// `canJoinRaid` (`CanJoinRaid`).
    pub can_join_raid: bool,
    /// The current raid (`raid`, saved as `RaidId` only while set; a loaded raider rejoins
    /// it through the level's raids).
    pub raid: Option<i32>,
}

impl RaiderData {
    /// The fields as the raid rules read them (`ticksOutsideRaid` lives in the raid book).
    pub fn state(&self) -> crate::village::raid_raider::RaiderState {
        crate::village::raid_raider::RaiderState {
            raid: self.raid,
            wave: self.wave,
            can_join_raid: self.can_join_raid,
            patrol_leader: self.patrol_leader,
            ticks_outside_raid: 0,
            celebrating: false,
        }
    }

    /// `readAdditionalSaveData` of `PatrollingMonster` then `Raider`.
    pub fn load(&mut self, nbt: &Compound) {
        self.patrol_target = match nbt.get("patrol_target") {
            Some(Tag::IntArray(xyz)) if xyz.len() == 3 => {
                Some(plank_types::BlockPos::new(xyz[0], xyz[1], xyz[2]))
            }
            _ => None,
        };
        self.patrol_leader = nbt.boolean("PatrolLeader").unwrap_or(false);
        self.patrolling = nbt.boolean("Patrolling").unwrap_or(false);
        self.wave = nbt.int("Wave").unwrap_or(0);
        self.can_join_raid = nbt.boolean("CanJoinRaid").unwrap_or(false);
        self.raid = nbt.int("RaidId");
    }

    /// `addAdditionalSaveData` of `PatrollingMonster` then `Raider`.
    pub fn save(&self, out: &mut Compound) {
        if let Some(pos) = self.patrol_target {
            out.insert("patrol_target", Tag::IntArray(vec![pos.x, pos.y, pos.z]));
        }
        out.insert("PatrolLeader", self.patrol_leader);
        out.insert("Patrolling", self.patrolling);
        out.insert("Wave", self.wave);
        out.insert("CanJoinRaid", self.can_join_raid);
        if let Some(raid) = self.raid {
            out.insert("RaidId", raid);
        }
    }
}

/// `Witch`'s fields.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WitchData {
    /// The raider fields.
    pub raider: RaiderData,
    /// `DATA_USING_ITEM` (`isDrinkingPotion`; not saved).
    pub drinking: bool,
    /// `usingTime`: ticks left of the drink (not saved).
    pub using_time: i32,
    /// The healing goal's `cooldown` (`NearestHealableRaiderTargetGoal`; counts down every
    /// `aiStep`, below zero without a raid).
    pub heal_cooldown: i32,
    /// The player goal's `canAttack` (`NearestAttackableWitchTargetGoal`; set every `aiStep`).
    pub can_attack: bool,
}

/// `Pig`'s fields (the saddle is the `saddle` equipment slot; the on-a-stick boost, M11d RD).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PigData {
    /// The `minecraft:pig_variant` entry.
    pub variant: &'static str,
    /// The `minecraft:pig_sound_variant` entry.
    pub sound_variant: &'static str,
    /// The on-a-stick boost (`ItemBasedSteering`).
    pub boost: crate::entity::mob::steer::BoostState,
}

impl Default for PigData {
    fn default() -> Self {
        Self {
            variant: TEMPERATE,
            sound_variant: CLASSIC,
            boost: crate::entity::mob::steer::BoostState::default(),
        }
    }
}

/// `Sheep`'s fields (`DATA_WOOL_ID`: the colour in the low four bits, bit 4 sheared).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SheepData {
    /// The dye id of the wool (0 white to 15 black).
    pub color: u8,
    /// `isSheared`.
    pub sheared: bool,
}

impl SheepData {
    /// The synched `DATA_WOOL_ID` byte.
    pub const fn wool_byte(self) -> u8 {
        (self.color & 15) | if self.sheared { 16 } else { 0 }
    }
}
