//! Statistics: the nine vanilla stat types and the key of one statistic.
//!
//! A statistic is a stat type (`minecraft:custom`, `minecraft:mined`, ...) and a value from
//! that type's registry (a custom stat id, a block, an item or an entity type). The registry
//! ids of both are what the `award_stats` packet sends; the file stores them by name.

/// A vanilla stat type (`Stats.*`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum StatKind {
    /// `minecraft:mined` (block).
    Mined,
    /// `minecraft:crafted` (item).
    Crafted,
    /// `minecraft:used` (item).
    Used,
    /// `minecraft:broken` (item).
    Broken,
    /// `minecraft:picked_up` (item).
    PickedUp,
    /// `minecraft:dropped` (item).
    Dropped,
    /// `minecraft:killed` (entity type).
    Killed,
    /// `minecraft:killed_by` (entity type).
    KilledBy,
    /// `minecraft:custom` (custom stat).
    Custom,
}

impl StatKind {
    /// Every kind, in registry order.
    pub const ALL: [Self; 9] = [
        Self::Mined,
        Self::Crafted,
        Self::Used,
        Self::Broken,
        Self::PickedUp,
        Self::Dropped,
        Self::Killed,
        Self::KilledBy,
        Self::Custom,
    ];

    /// The stat type id, e.g. `minecraft:custom`.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Mined => "minecraft:mined",
            Self::Crafted => "minecraft:crafted",
            Self::Used => "minecraft:used",
            Self::Broken => "minecraft:broken",
            Self::PickedUp => "minecraft:picked_up",
            Self::Dropped => "minecraft:dropped",
            Self::Killed => "minecraft:killed",
            Self::KilledBy => "minecraft:killed_by",
            Self::Custom => "minecraft:custom",
        }
    }

    /// The registry its values come from.
    pub const fn value_registry(self) -> &'static str {
        match self {
            Self::Mined => "minecraft:block",
            Self::Crafted | Self::Used | Self::Broken | Self::PickedUp | Self::Dropped => {
                "minecraft:item"
            }
            Self::Killed | Self::KilledBy => "minecraft:entity_type",
            Self::Custom => "minecraft:custom_stat",
        }
    }

    /// The kind with `name`, if it is a vanilla stat type.
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.name() == name)
    }
}

/// One statistic: a kind and a value id (e.g. `minecraft:stone` for `mined`).
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct StatKey {
    /// The stat type.
    pub kind: StatKind,
    /// The value's full identifier.
    pub value: String,
}

impl StatKey {
    /// A statistic of `kind` for `value`.
    pub fn new(kind: StatKind, value: impl Into<String>) -> Self {
        Self {
            kind,
            value: value.into(),
        }
    }

    /// A custom statistic, e.g. `minecraft:play_time`.
    pub fn custom(value: impl Into<String>) -> Self {
        Self::new(StatKind::Custom, value)
    }

    /// The registry id of the value (`None` for an entry the registry does not know).
    pub fn value_id(&self) -> Option<u32> {
        plank_data::registry::static_registry(self.kind.value_registry())
            .and_then(|registry| registry.id_of(&self.value))
    }

    /// The stat type's registry id.
    pub fn kind_id(&self) -> Option<u32> {
        plank_data::registry::static_registry("minecraft:stat_type")
            .and_then(|registry| registry.id_of(self.kind.name()))
    }

    /// The scoreboard criteria name of this statistic: the stat type and value ids
    /// joined by a colon, each with its own colon written as a dot (for example
    /// `minecraft.custom:minecraft.damage_blocked_by_shield`).
    pub fn criteria_name(&self) -> String {
        format!(
            "{}:{}",
            self.kind.name().replace(':', "."),
            self.value.replace(':', ".")
        )
    }

    /// The statistic a scoreboard criteria name ([`Self::criteria_name`]) refers to,
    /// `None` when the type is no stat type or the value is no known statistic.
    pub fn from_criteria_name(name: &str) -> Option<Self> {
        let (kind_part, value_part) = name.split_once(':')?;
        let kind = StatKind::from_name(&by_separator(kind_part))?;
        let key = Self::new(kind, by_separator(value_part));
        key.value_id().is_some().then_some(key)
    }
}

/// `Identifier.bySeparator(text, '.')`: the first dot splits namespace from path, and a
/// missing (or empty) namespace is `minecraft` (`ObjectiveCriteria.byName` reads both halves
/// of a criteria name this way).
fn by_separator(text: &str) -> String {
    match text.split_once('.') {
        Some((namespace, path)) if !namespace.is_empty() => format!("{namespace}:{path}"),
        Some((_, path)) => format!("minecraft:{path}"),
        None => format!("minecraft:{text}"),
    }
}

/// Custom statistic ids the rules award, as full identifiers.
pub mod custom {
    /// `Stats.PLAY_TIME` (ticks).
    pub const PLAY_TIME: &str = "minecraft:play_time";
    /// `Stats.TOTAL_WORLD_TIME` (ticks).
    pub const TOTAL_WORLD_TIME: &str = "minecraft:total_world_time";
    /// `Stats.TIME_SINCE_DEATH` (ticks, reset on death).
    pub const TIME_SINCE_DEATH: &str = "minecraft:time_since_death";
    /// `Stats.TIME_SINCE_REST` (ticks, reset on death and when sleeping).
    pub const TIME_SINCE_REST: &str = "minecraft:time_since_rest";
    /// `Stats.SLEEP_IN_BED`.
    pub const SLEEP_IN_BED: &str = "minecraft:sleep_in_bed";
    /// `Stats.SLEEP_IN_STRAW_BED` (26.4).
    pub const SLEEP_IN_STRAW_BED: &str = "minecraft:sleep_in_straw_bed";
    /// `Stats.LEAVE_GAME`.
    pub const LEAVE_GAME: &str = "minecraft:leave_game";
    /// `Stats.DEATHS`.
    pub const DEATHS: &str = "minecraft:deaths";
    /// `Stats.MOB_KILLS`.
    pub const MOB_KILLS: &str = "minecraft:mob_kills";
    /// `Stats.PLAYER_KILLS`.
    pub const PLAYER_KILLS: &str = "minecraft:player_kills";
    /// `Stats.DAMAGE_DEALT` (tenths of a heart).
    pub const DAMAGE_DEALT: &str = "minecraft:damage_dealt";
    /// `Stats.DAMAGE_TAKEN`.
    pub const DAMAGE_TAKEN: &str = "minecraft:damage_taken";
    /// `Stats.DAMAGE_ABSORBED`.
    pub const DAMAGE_ABSORBED: &str = "minecraft:damage_absorbed";
    /// `Stats.DAMAGE_RESISTED`.
    pub const DAMAGE_RESISTED: &str = "minecraft:damage_resisted";
    /// `Stats.DAMAGE_BLOCKED_BY_SHIELD`.
    pub const DAMAGE_BLOCKED_BY_SHIELD: &str = "minecraft:damage_blocked_by_shield";
    /// `Stats.DAMAGE_DEALT_ABSORBED`.
    pub const DAMAGE_DEALT_ABSORBED: &str = "minecraft:damage_dealt_absorbed";
    /// `Stats.DAMAGE_DEALT_RESISTED`.
    pub const DAMAGE_DEALT_RESISTED: &str = "minecraft:damage_dealt_resisted";
    /// `Stats.ANIMALS_BRED`.
    pub const ANIMALS_BRED: &str = "minecraft:animals_bred";
    /// `Stats.FISH_CAUGHT`.
    pub const FISH_CAUGHT: &str = "minecraft:fish_caught";
    /// `Stats.TRADED_WITH_VILLAGER`.
    pub const TRADED_WITH_VILLAGER: &str = "minecraft:traded_with_villager";
    /// `Stats.TALKED_TO_VILLAGER`.
    pub const TALKED_TO_VILLAGER: &str = "minecraft:talked_to_villager";
    /// `Stats.EAT_CAKE_SLICE`.
    pub const EAT_CAKE_SLICE: &str = "minecraft:eat_cake_slice";
    /// `Stats.JUMP`.
    pub const JUMP: &str = "minecraft:jump";
    /// `Stats.DROP`.
    pub const DROP: &str = "minecraft:drop";
    /// `Stats.RAID_WIN`.
    pub const RAID_WIN: &str = "minecraft:raid_win";
    /// `Stats.RAID_TRIGGER`.
    pub const RAID_TRIGGER: &str = "minecraft:raid_trigger";
    /// `Stats.USE_CAULDRON`.
    pub const USE_CAULDRON: &str = "minecraft:use_cauldron";
    /// `Stats.FILL_CAULDRON`.
    pub const FILL_CAULDRON: &str = "minecraft:fill_cauldron";
    /// `Stats.CLEAN_ARMOR`.
    pub const CLEAN_ARMOR: &str = "minecraft:clean_armor";
    /// `Stats.CLEAN_BANNER`.
    pub const CLEAN_BANNER: &str = "minecraft:clean_banner";
    /// `Stats.CLEAN_SHULKER_BOX`.
    pub const CLEAN_SHULKER_BOX: &str = "minecraft:clean_shulker_box";
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kinds_name_their_registries() {
        assert_eq!(
            StatKind::from_name("minecraft:custom"),
            Some(StatKind::Custom)
        );
        assert_eq!(StatKind::from_name("minecraft:nope"), None);
        assert_eq!(StatKind::Mined.value_registry(), "minecraft:block");
        assert_eq!(StatKind::KilledBy.value_registry(), "minecraft:entity_type");
    }

    #[test]
    fn criteria_names_default_the_minecraft_namespace() {
        // `Identifier.bySeparator` gives both halves the `minecraft` namespace when it is
        // left out (`ObjectiveCriteria.byName` parses them so).
        let full = StatKey::from_criteria_name("minecraft.custom:minecraft.jump").expect("a stat");
        assert_eq!(
            StatKey::from_criteria_name("custom:minecraft.jump"),
            Some(full.clone())
        );
        assert_eq!(StatKey::from_criteria_name("custom:jump"), Some(full));
        assert_eq!(StatKey::from_criteria_name("minecraft.custom:jump"), {
            StatKey::from_criteria_name("minecraft.custom:minecraft.jump")
        });
    }

    #[test]
    fn criteria_names_round_trip() {
        let key = StatKey::custom(custom::DAMAGE_BLOCKED_BY_SHIELD);
        assert_eq!(
            key.criteria_name(),
            "minecraft.custom:minecraft.damage_blocked_by_shield"
        );
        assert_eq!(
            StatKey::from_criteria_name("minecraft.custom:minecraft.damage_blocked_by_shield"),
            Some(key)
        );
        let mined = StatKey::new(StatKind::Mined, "minecraft:stone");
        assert_eq!(mined.criteria_name(), "minecraft.mined:minecraft.stone");
        assert_eq!(
            StatKey::from_criteria_name("minecraft.mined:minecraft.stone"),
            Some(mined)
        );
        assert_eq!(StatKey::from_criteria_name("dummy"), None);
        assert_eq!(
            StatKey::from_criteria_name("minecraft.custom:minecraft.not_a_stat"),
            None
        );
        assert_eq!(
            StatKey::from_criteria_name("minecraft.nope:minecraft.jump"),
            None
        );
    }

    #[test]
    fn known_values_resolve() {
        let stone = StatKey::new(StatKind::Mined, "minecraft:stone");
        assert!(stone.value_id().is_some());
        assert!(stone.kind_id().is_some());
        let play_time = StatKey::custom(custom::PLAY_TIME);
        assert!(play_time.value_id().is_some());
        let unknown = StatKey::new(StatKind::Mined, "minecraft:not_a_block");
        assert_eq!(unknown.value_id(), None);
    }
}
