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
//! * witch (`PatrollingMonster`, then `Raider`): `patrol_target` (when set), `PatrolLeader`,
//!   `Patrolling`, `Wave`, `CanJoinRaid` (`RaidId` stays an unknown key: raids are not
//!   simulated);
//! * pig: `variant`, `sound_variant`;
//! * sheep: `Sheared`, `Color` (the dye id as a byte).
//!
//! A variant is a registry entry name (`minecraft:temperate`); a stored name the registry does
//! not know keeps the current variant, as vanilla's lookup does.

use plank_nbt::{Compound, Tag};

/// The species of a mob, with the fields of its subclasses.
#[derive(Debug, Clone, PartialEq, Default)]
pub enum Species {
    /// A mob type without species fields of its own (or not simulated yet).
    #[default]
    Generic,
    /// `minecraft:zombie`.
    Zombie(ZombieData),
    /// `minecraft:husk`.
    Husk(ZombieData),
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
}

impl Species {
    /// The species of `minecraft:entity_type` id `type_id`, with fresh fields (the
    /// constructor's random fields are drawn by [`super::spawn::create`]).
    pub fn for_type(type_id: i32) -> Self {
        match crate::entity::types::type_name(type_id) {
            Some("minecraft:zombie") => Self::Zombie(ZombieData::default()),
            Some("minecraft:husk") => Self::Husk(ZombieData::default()),
            Some("minecraft:skeleton") => Self::Skeleton(SkeletonData::default()),
            Some("minecraft:cow") => Self::Cow(CowData::default()),
            Some("minecraft:chicken") => Self::Chicken(ChickenData::default()),
            Some("minecraft:armadillo") => Self::Armadillo(ArmadilloData::default()),
            Some("minecraft:creeper") => Self::Creeper(CreeperData),
            Some("minecraft:spider") => Self::Spider(SpiderData),
            Some("minecraft:cave_spider") => Self::CaveSpider(CaveSpiderData),
            Some("minecraft:enderman") => Self::Enderman(EndermanData),
            Some("minecraft:slime") => Self::Slime(SlimeData),
            Some("minecraft:witch") => Self::Witch(WitchData::default()),
            Some("minecraft:pig") => Self::Pig(PigData::default()),
            Some("minecraft:sheep") => Self::Sheep(SheepData::default()),
            Some("minecraft:squid") => Self::Squid(SquidData),
            Some("minecraft:glow_squid") => Self::GlowSquid(GlowSquidData),
            Some("minecraft:cod") => Self::Cod(CodData),
            Some("minecraft:salmon") => Self::Salmon(SalmonData),
            Some("minecraft:pufferfish") => Self::Pufferfish(PufferfishData),
            Some("minecraft:tropical_fish") => Self::TropicalFish(TropicalFishData),
            Some("minecraft:bat") => Self::Bat(BatData),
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
                | Self::Skeleton(_)
                | Self::Cow(_)
                | Self::Chicken(_)
                | Self::Armadillo(_)
                | Self::Witch(_)
                | Self::Pig(_)
                | Self::Sheep(_)
        )
    }

    /// Whether the species is an `AgeableMob` (it has [`super::state::AgeableState`]).
    pub const fn is_ageable(&self) -> bool {
        matches!(
            self,
            Self::Cow(_) | Self::Chicken(_) | Self::Armadillo(_) | Self::Pig(_) | Self::Sheep(_)
        )
    }

    /// Whether the species is a `Monster`.
    pub const fn is_monster(&self) -> bool {
        matches!(
            self,
            Self::Zombie(_)
                | Self::Husk(_)
                | Self::Skeleton(_)
                | Self::Creeper(_)
                | Self::Spider(_)
                | Self::CaveSpider(_)
                | Self::Enderman(_)
                | Self::Slime(_)
                | Self::Witch(_)
        )
    }

    /// The zombie fields of a zombie or a husk.
    pub const fn zombie(&self) -> Option<&ZombieData> {
        match self {
            Self::Zombie(data) | Self::Husk(data) => Some(data),
            _ => None,
        }
    }

    /// The zombie fields of a zombie or a husk, mutable.
    pub const fn zombie_mut(&mut self) -> Option<&mut ZombieData> {
        match self {
            Self::Zombie(data) | Self::Husk(data) => Some(data),
            _ => None,
        }
    }

    /// Reads the species keys of `nbt` into this species (`readAdditionalSaveData`).
    pub fn load(&mut self, nbt: &Compound) {
        match self {
            Self::Generic
            | Self::Creeper(_)
            | Self::Spider(_)
            | Self::CaveSpider(_)
            | Self::Enderman(_)
            | Self::Slime(_)
            | Self::Squid(_)
            | Self::GlowSquid(_)
            | Self::Cod(_)
            | Self::Salmon(_)
            | Self::Pufferfish(_)
            | Self::TropicalFish(_)
            | Self::Bat(_) => {}
            Self::Witch(data) => data.raider.load(nbt),
            Self::Pig(data) => {
                read_variant(nbt, "variant", PIG_VARIANTS, &mut data.variant);
                read_variant(
                    nbt,
                    "sound_variant",
                    PIG_SOUND_VARIANTS,
                    &mut data.sound_variant,
                );
            }
            Self::Sheep(data) => {
                data.sheared = nbt.boolean("Sheared").unwrap_or(false);
                data.color = read_dye_byte(nbt.get("Color"));
            }
            Self::Zombie(data) | Self::Husk(data) => {
                data.baby = nbt.boolean("IsBaby").unwrap_or(false);
                data.can_break_doors = nbt.boolean("CanBreakDoors").unwrap_or(false);
                data.drowning
                    .load(nbt, "InWaterTime", "DrownedConversionTime");
                data.should_burn_in_day = nbt.boolean("Paper.ShouldBurnInDay").unwrap_or(true);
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
        }
    }

    /// Writes the species keys into `out`, in vanilla's order (Paper's keys where Paper
    /// writes them).
    pub fn save(&self, out: &mut Compound) {
        match self {
            Self::Generic
            | Self::Creeper(_)
            | Self::Spider(_)
            | Self::CaveSpider(_)
            | Self::Enderman(_)
            | Self::Slime(_)
            | Self::Squid(_)
            | Self::GlowSquid(_)
            | Self::Cod(_)
            | Self::Salmon(_)
            | Self::Pufferfish(_)
            | Self::TropicalFish(_)
            | Self::Bat(_) => {}
            Self::Witch(data) => data.raider.save(out),
            Self::Pig(data) => {
                out.insert("variant", data.variant);
                out.insert("sound_variant", data.sound_variant);
            }
            Self::Sheep(data) => {
                out.insert("Sheared", data.sheared);
                #[allow(clippy::cast_possible_wrap, reason = "a dye id below 16")]
                out.insert("Color", data.color as i8);
            }
            Self::Zombie(data) | Self::Husk(data) => {
                out.insert("IsBaby", data.baby);
                out.insert("CanBreakDoors", data.can_break_doors);
                data.drowning
                    .save(out, "InWaterTime", "DrownedConversionTime");
                out.insert("Paper.ShouldBurnInDay", data.should_burn_in_day);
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
    "Paper.ShouldBurnInDay",
    "variant",
    "sound_variant",
    "IsChickenJockey",
    "EggLayTime",
    "state",
    "scute_time",
    "patrol_target",
    "PatrolLeader",
    "Patrolling",
    "Wave",
    "CanJoinRaid",
    "Sheared",
    "Color",
];

macro_rules! neutral_species_data {
    ($($name:ident),+ $(,)?) => {
        $(
            #[doc = concat!("Neutral seam state for `", stringify!($name), "`.")]
            #[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
            pub struct $name;
        )+
    };
}

neutral_species_data!(
    CreeperData,
    SpiderData,
    CaveSpiderData,
    EndermanData,
    SlimeData,
    SquidData,
    GlowSquidData,
    CodData,
    SalmonData,
    PufferfishData,
    TropicalFishData,
    BatData,
);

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

/// The default farm animal variant (`TEMPERATE`).
pub const TEMPERATE: &str = "minecraft:temperate";
/// The default sound variant (`CLASSIC`).
pub const CLASSIC: &str = "minecraft:classic";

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

/// `PatrollingMonster` and `Raider`'s saved fields (raids themselves are not simulated).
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
}

impl RaiderData {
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

/// `Pig`'s fields (the saddle is the `saddle` equipment slot; riding and the boost are M11d).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PigData {
    /// The `minecraft:pig_variant` entry.
    pub variant: &'static str,
    /// The `minecraft:pig_sound_variant` entry.
    pub sound_variant: &'static str,
}

impl Default for PigData {
    fn default() -> Self {
        Self {
            variant: TEMPERATE,
            sound_variant: CLASSIC,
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
