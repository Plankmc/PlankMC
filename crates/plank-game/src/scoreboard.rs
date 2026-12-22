//! Scoreboards, teams and their display slots (the domain half of vanilla's
//! `Scoreboard`/`ServerScoreboard`).
//!
//! A [`Scoreboard`] owns the objectives, the scores they hold, the display slots and the
//! teams. Objectives name a criterion; the [`Criteria`] registry decides whether a criterion
//! is read-only and, for the stat-based ones, reads a holder's value through a
//! [`CriterionContext`]. The statistics module (added by its own worker) plugs its criteria in
//! with [`Criteria::register_reader`], so no stat name is hard-coded here.
//!
//! Teams answer the questions combat and mob targeting ask: [`Scoreboard::is_allied`]
//! (members of one team are allies), [`Team::friendly_fire`] (allies may still hurt each
//! other), [`Team::collision_rule`] (who pushes whom) and the two visibility rules (name tags
//! and death messages).
//!
//! This module is pure domain: persistence, packets and commands live in the application.

use std::collections::{BTreeMap, BTreeSet};

use plank_types::TextComponent;
use plank_types::text::Style;

/// How an objective draws its scores (`ObjectiveCriteria.RenderType`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum RenderType {
    /// The score as a number.
    #[default]
    Integer,
    /// The score as hearts.
    Hearts,
}

impl RenderType {
    /// The wire/registry name.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Integer => "integer",
            Self::Hearts => "hearts",
        }
    }

    /// Parses the command argument.
    pub fn parse(name: &str) -> Option<Self> {
        match name {
            "integer" => Some(Self::Integer),
            "hearts" => Some(Self::Hearts),
            _ => None,
        }
    }
}

/// A number format (`NumberFormat`): how a score is drawn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NumberFormat {
    /// Nothing.
    Blank,
    /// The number with a style.
    Styled(Style),
    /// A fixed text.
    Fixed(TextComponent),
}

/// A display slot (`DisplaySlot`), in wire order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum DisplaySlot {
    /// The tab list.
    #[default]
    List,
    /// The right sidebar.
    Sidebar,
    /// Below the player name.
    BelowName,
    /// A team-colored sidebar.
    Team(TeamColor),
}

impl DisplaySlot {
    /// The slot id (the `DisplaySlot` ordinal).
    pub const fn ordinal(self) -> usize {
        match self {
            Self::List => 0,
            Self::Sidebar => 1,
            Self::BelowName => 2,
            Self::Team(color) => 3 + color.index(),
        }
    }

    /// The slot of id `ordinal`, `None` when out of range.
    pub fn from_ordinal(ordinal: usize) -> Option<Self> {
        match ordinal {
            0 => Some(Self::List),
            1 => Some(Self::Sidebar),
            2 => Some(Self::BelowName),
            other => TeamColor::ALL
                .get(other.checked_sub(3)?)
                .copied()
                .map(Self::Team),
        }
    }

    /// Parses a command slot name (`list`, `sidebar`, `below_name`, `sidebar.team.<color>`).
    pub fn parse(name: &str) -> Option<Self> {
        match name {
            "list" => Some(Self::List),
            "sidebar" => Some(Self::Sidebar),
            "below_name" => Some(Self::BelowName),
            other => other
                .strip_prefix("sidebar.team.")
                .and_then(TeamColor::parse)
                .map(Self::Team),
        }
    }

    /// The command slot name.
    pub fn name(self) -> String {
        match self {
            Self::List => "list".to_owned(),
            Self::Sidebar => "sidebar".to_owned(),
            Self::BelowName => "below_name".to_owned(),
            Self::Team(color) => format!("sidebar.team.{}", color.name()),
        }
    }

    /// Every slot, in wire order.
    pub fn all() -> impl Iterator<Item = Self> {
        std::iter::once(Self::List)
            .chain(std::iter::once(Self::Sidebar))
            .chain(std::iter::once(Self::BelowName))
            .chain(TeamColor::ALL.into_iter().map(Self::Team))
    }
}

/// A team color (`ChatFormatting`), in wire order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum TeamColor {
    /// Black (`§0`).
    #[default]
    Black,
    /// Dark blue (`§1`).
    DarkBlue,
    /// Dark green (`§2`).
    DarkGreen,
    /// Dark aqua (`§3`).
    DarkAqua,
    /// Dark red (`§4`).
    DarkRed,
    /// Dark purple (`§5`).
    DarkPurple,
    /// Gold (`§6`).
    Gold,
    /// Gray (`§7`).
    Gray,
    /// Dark gray (`§8`).
    DarkGray,
    /// Blue (`§9`).
    Blue,
    /// Green (`§a`).
    Green,
    /// Aqua (`§b`).
    Aqua,
    /// Red (`§c`).
    Red,
    /// Light purple (`§d`).
    LightPurple,
    /// Yellow (`§e`).
    Yellow,
    /// White (`§f`).
    White,
}

impl TeamColor {
    /// Every color, in wire order.
    pub const ALL: [Self; 16] = [
        Self::Black,
        Self::DarkBlue,
        Self::DarkGreen,
        Self::DarkAqua,
        Self::DarkRed,
        Self::DarkPurple,
        Self::Gold,
        Self::Gray,
        Self::DarkGray,
        Self::Blue,
        Self::Green,
        Self::Aqua,
        Self::Red,
        Self::LightPurple,
        Self::Yellow,
        Self::White,
    ];

    /// The `ChatFormatting` ordinal (also the team color wire value).
    pub const fn ordinal(self) -> u8 {
        match self {
            Self::Black => 0,
            Self::DarkBlue => 1,
            Self::DarkGreen => 2,
            Self::DarkAqua => 3,
            Self::DarkRed => 4,
            Self::DarkPurple => 5,
            Self::Gold => 6,
            Self::Gray => 7,
            Self::DarkGray => 8,
            Self::Blue => 9,
            Self::Green => 10,
            Self::Aqua => 11,
            Self::Red => 12,
            Self::LightPurple => 13,
            Self::Yellow => 14,
            Self::White => 15,
        }
    }

    /// The index in [`Self::ALL`].
    #[allow(clippy::cast_lossless, reason = "u8 to usize in a const fn")]
    const fn index(self) -> usize {
        self.ordinal() as usize
    }

    /// The color of `ordinal` when it is one of the sixteen colors.
    pub fn from_ordinal(ordinal: u8) -> Option<Self> {
        Self::ALL.get(usize::from(ordinal)).copied()
    }

    /// The command/registry name (`black`, `dark_blue`, ...).
    pub const fn name(self) -> &'static str {
        match self {
            Self::Black => "black",
            Self::DarkBlue => "dark_blue",
            Self::DarkGreen => "dark_green",
            Self::DarkAqua => "dark_aqua",
            Self::DarkRed => "dark_red",
            Self::DarkPurple => "dark_purple",
            Self::Gold => "gold",
            Self::Gray => "gray",
            Self::DarkGray => "dark_gray",
            Self::Blue => "blue",
            Self::Green => "green",
            Self::Aqua => "aqua",
            Self::Red => "red",
            Self::LightPurple => "light_purple",
            Self::Yellow => "yellow",
            Self::White => "white",
        }
    }

    /// Parses a color name.
    pub fn parse(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|color| color.name() == name)
    }

    /// The color's RGB value (`TeamColor.rgb()`, its `TextColor` value).
    pub const fn rgb(self) -> u32 {
        match self {
            Self::Black => 0x00_0000,
            Self::DarkBlue => 0x00_00AA,
            Self::DarkGreen => 0x00_AA00,
            Self::DarkAqua => 0x00_AAAA,
            Self::DarkRed => 0xAA_0000,
            Self::DarkPurple => 0xAA_00AA,
            Self::Gold => 0xFF_AA00,
            Self::Gray => 0xAA_AAAA,
            Self::DarkGray => 0x55_5555,
            Self::Blue => 0x55_55FF,
            Self::Green => 0x55_FF55,
            Self::Aqua => 0x55_FFFF,
            Self::Red => 0xFF_5555,
            Self::LightPurple => 0xFF_55FF,
            Self::Yellow => 0xFF_FF55,
            Self::White => 0xFF_FFFF,
        }
    }
}

/// A team visibility rule (`NameTagVisibility`/`DeathMessageVisibility`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Visibility {
    /// Always shown.
    #[default]
    Always,
    /// Hidden from players of other teams.
    HideForOtherTeams,
    /// Hidden from the player's own team.
    HideForOwnTeam,
    /// Never shown.
    Never,
}

impl Visibility {
    /// Every rule, in vanilla's command order.
    pub const ALL: [Self; 4] = [
        Self::Always,
        Self::HideForOtherTeams,
        Self::HideForOwnTeam,
        Self::Never,
    ];

    /// The command/registry name.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Always => "always",
            Self::HideForOtherTeams => "hideForOtherTeams",
            Self::HideForOwnTeam => "hideForOwnTeam",
            Self::Never => "never",
        }
    }

    /// Parses a rule name.
    pub fn parse(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|rule| rule.name() == name)
    }

    /// Whether `viewer` may see `subject`'s name tag or death message, given both teams
    /// (`None` when a player has no team).
    pub fn visible(self, viewer: Option<&str>, subject: Option<&str>) -> bool {
        match self {
            Self::Always => true,
            Self::Never => false,
            Self::HideForOtherTeams => viewer == subject,
            Self::HideForOwnTeam => viewer != subject,
        }
    }
}

/// A collision rule (`CollisionRule`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum CollisionRule {
    /// Everyone pushes everyone.
    #[default]
    Always,
    /// Only players of other teams push.
    PushOtherTeams,
    /// Only the player's own team pushes.
    PushOwnTeam,
    /// Nobody pushes.
    Never,
}

impl CollisionRule {
    /// Every rule, in vanilla's command order.
    pub const ALL: [Self; 4] = [
        Self::Always,
        Self::PushOtherTeams,
        Self::PushOwnTeam,
        Self::Never,
    ];

    /// The command/registry name.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Always => "always",
            Self::PushOtherTeams => "pushOtherTeams",
            Self::PushOwnTeam => "pushOwnTeam",
            Self::Never => "never",
        }
    }

    /// Parses a rule name.
    pub fn parse(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|rule| rule.name() == name)
    }

    /// Whether `pusher` may push `pushed`, given both teams (`None` when a player has no
    /// team): `CollisionRule.canCollide`.
    pub fn can_collide(self, pusher: Option<&str>, pushed: Option<&str>) -> bool {
        match self {
            Self::Always => true,
            Self::Never => false,
            Self::PushOtherTeams => pusher != pushed,
            Self::PushOwnTeam => pusher == pushed,
        }
    }
}

/// A score and its optional per-score display name and number format.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Score {
    /// The value.
    pub value: i32,
    /// Whether the score is locked (a trigger objective's score starts locked, and only an
    /// unlock by `/scoreboard players enable` lets the holder `/trigger` it).
    pub locked: bool,
    /// The display name shown instead of the holder's.
    pub display_name: Option<TextComponent>,
    /// The number format of this score.
    pub number_format: Option<NumberFormat>,
}

impl Default for Score {
    /// A fresh score: 0, locked, no display name or number format (vanilla's `Score`).
    fn default() -> Self {
        Self {
            value: 0,
            locked: true,
            display_name: None,
            number_format: None,
        }
    }
}

/// A scoreboard objective.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Objective {
    /// The objective name.
    pub name: String,
    /// The criterion name it reads.
    pub criteria: String,
    /// The name shown in the sidebar.
    pub display_name: TextComponent,
    /// How scores are drawn.
    pub render_type: RenderType,
    /// Whether the display name follows the score (vanilla's `displayAutoUpdate`).
    pub display_auto_update: bool,
    /// The default number format.
    pub number_format: Option<NumberFormat>,
}

/// Reads a criterion's value for a score holder. The statistics module provides these.
pub type CriterionReader = fn(&dyn CriterionContext, &str) -> Option<i32>;

/// A criterion's registration.
#[derive(Debug, Clone, Copy)]
pub struct Criterion {
    /// Whether its scores may only be changed by the server (`ObjectiveCriteria.readOnly`).
    pub read_only: bool,
    /// The stat reader, when the criterion reads a value from the server.
    pub reader: Option<CriterionReader>,
}

/// What a stat-based criterion reads from. The statistics module implements it.
pub trait CriterionContext {
    /// The value of `criterion` for the score holder `holder`, `None` when unknown.
    fn read(&self, criterion: &str, holder: &str) -> Option<i32>;
}

/// The criteria registry (`Criteria`): names, their read-only flag and their stat readers.
#[derive(Debug, Clone, Default)]
pub struct Criteria {
    entries: BTreeMap<String, Criterion>,
}

impl Criteria {
    /// The vanilla criteria Plank knows without statistics: `dummy`, `trigger`, the death
    /// and kill counts and the per-team kill criteria are writable; `health`, `food`, `air`,
    /// `armor`, `xp` and `level` are read-only (the server updates them from the player).
    pub fn vanilla() -> Self {
        let mut criteria = Self::default();
        for name in [
            "dummy",
            "trigger",
            "deathCount",
            "playerKillCount",
            "totalKillCount",
        ] {
            criteria.register(
                name,
                Criterion {
                    read_only: false,
                    reader: None,
                },
            );
        }
        for name in ["health", "food", "air", "armor", "xp", "level"] {
            criteria.register(
                name,
                Criterion {
                    read_only: true,
                    reader: None,
                },
            );
        }
        for color in TeamColor::ALL {
            for prefix in ["teamkill.", "killedByTeam."] {
                criteria.register(
                    &format!("{prefix}{}", color.name()),
                    Criterion {
                        read_only: false,
                        reader: None,
                    },
                );
            }
        }
        criteria
    }

    /// Registers (or replaces) a criterion.
    pub fn register(&mut self, name: &str, criterion: Criterion) {
        self.entries.insert(name.to_owned(), criterion);
    }

    /// Registers a stat-based criterion: its name, whether it is read-only, and the reader
    /// that resolves its value from a [`CriterionContext`]. This is the hook the statistics
    /// module uses.
    pub fn register_reader(&mut self, name: &str, read_only: bool, reader: CriterionReader) {
        self.register(
            name,
            Criterion {
                read_only,
                reader: Some(reader),
            },
        );
    }

    /// The criterion `name`, `None` when unknown.
    pub fn get(&self, name: &str) -> Option<&Criterion> {
        self.entries.get(name)
    }

    /// Whether `name` is a known criterion.
    pub fn contains(&self, name: &str) -> bool {
        self.entries.contains_key(name)
    }

    /// Every criterion name, sorted.
    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.entries.keys().map(String::as_str)
    }
}

/// A team.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Team {
    /// The team name.
    pub name: String,
    /// The name shown in the tab list.
    pub display_name: TextComponent,
    /// The team color (`None` is vanilla's reset).
    pub color: Option<TeamColor>,
    /// The prefix before member names.
    pub prefix: TextComponent,
    /// The suffix after member names.
    pub suffix: TextComponent,
    /// Whether members may hurt each other.
    pub friendly_fire: bool,
    /// Whether invisible allies stay visible.
    pub see_friendly_invisibles: bool,
    /// The name tag rule.
    pub nametag_visibility: Visibility,
    /// The death message rule.
    pub death_message_visibility: Visibility,
    /// The collision rule.
    pub collision_rule: CollisionRule,
    /// The members (entity names; players by name).
    pub players: BTreeSet<String>,
}

impl Team {
    /// A team with vanilla's defaults: white, no prefix or suffix, friendly fire allowed,
    /// invisible allies visible, always visible and colliding.
    pub fn new(name: &str) -> Self {
        Self {
            name: name.to_owned(),
            display_name: TextComponent::text(name),
            color: None,
            prefix: TextComponent::default(),
            suffix: TextComponent::default(),
            friendly_fire: true,
            see_friendly_invisibles: true,
            nametag_visibility: Visibility::Always,
            death_message_visibility: Visibility::Always,
            collision_rule: CollisionRule::Always,
            players: BTreeSet::new(),
        }
    }
}

/// A queued team move of a conversion (`ConversionType.convertCommon`): the new mob's
/// UUID string joins `team` on the application's board and the old mob's leaves it. The
/// game queues these because the board lives with the application (the snapshot in
/// [`TeamRules`] moves at once); the application drains them after the tick.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TeamTransfer {
    /// The old mob's UUID string.
    pub from: String,
    /// The new mob's UUID string.
    pub to: String,
    /// The team name captured from the old mob.
    pub team: String,
}

/// The team rules a running level consults: a snapshot of the scoreboard's teams, by member
/// name, so the game layer answers the questions combat, targeting and collision ask without
/// reaching into the application's board.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TeamRules {
    members: BTreeMap<String, MemberTeam>,
    /// Per-team settings indexed by the id [`PlayerFacts`](crate::world::PlayerFacts)
    /// carries.
    settings: Vec<TeamSettings>,
    /// The member name to team id.
    member_ids: BTreeMap<String, u16>,
}

/// The Copy-able per-team settings a player's facts refer to by id.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TeamSettings {
    /// Members may hurt each other.
    pub friendly_fire: bool,
    /// Invisible allies stay visible.
    pub see_friendly_invisibles: bool,
    /// The name tag rule.
    pub nametag_visibility: Visibility,
    /// The death message rule.
    pub death_message_visibility: Visibility,
    /// The collision rule.
    pub collision_rule: CollisionRule,
}

/// One member's team settings.
#[derive(Debug, Clone, PartialEq, Eq)]
struct MemberTeam {
    team: String,
    friendly_fire: bool,
    see_friendly_invisibles: bool,
    nametag_visibility: Visibility,
    death_message_visibility: Visibility,
    collision_rule: CollisionRule,
}

impl TeamRules {
    /// The rules of `board`.
    pub fn from_scoreboard(board: &Scoreboard) -> Self {
        let mut members = BTreeMap::new();
        let mut settings = Vec::new();
        let mut member_ids = BTreeMap::new();
        for team in board.all_teams() {
            let id = u16::try_from(settings.len()).unwrap_or(u16::MAX);
            settings.push(TeamSettings {
                friendly_fire: team.friendly_fire,
                see_friendly_invisibles: team.see_friendly_invisibles,
                nametag_visibility: team.nametag_visibility,
                death_message_visibility: team.death_message_visibility,
                collision_rule: team.collision_rule,
            });
            for player in &team.players {
                member_ids.insert(player.clone(), id);
                members.insert(
                    player.clone(),
                    MemberTeam {
                        team: team.name.clone(),
                        friendly_fire: team.friendly_fire,
                        see_friendly_invisibles: team.see_friendly_invisibles,
                        nametag_visibility: team.nametag_visibility,
                        death_message_visibility: team.death_message_visibility,
                        collision_rule: team.collision_rule,
                    },
                );
            }
        }
        Self {
            members,
            settings,
            member_ids,
        }
    }

    /// The team id of a member name (what `PlayerFacts` carries), `None` when teamless.
    pub fn member_id(&self, name: &str) -> Option<u16> {
        self.member_ids.get(name).copied()
    }

    /// The team name of a member (`Scoreboard.getPlayersTeam`), `None` when teamless.
    pub fn member_team(&self, name: &str) -> Option<&str> {
        self.of(name).map(|member| member.team.as_str())
    }

    /// `Scoreboard.addPlayerToTeam(to, team)` then the removal of `from` from the same
    /// team (`ConversionType.convertCommon`): `to` joins `team` with its rules and
    /// settings, and `from` leaves it when it was a member. Nothing when no member
    /// carries the team in this snapshot (an empty team has no settings to copy; the
    /// board stays authoritative and the next snapshot rebuild carries the member).
    pub fn transfer_member(&mut self, from: &str, to: &str, team: &str) {
        let mut template = None;
        let mut team_id = None;
        for (name, member) in &self.members {
            if member.team == team {
                template = Some(member.clone());
                team_id = self.member_ids.get(name).copied();
                break;
            }
        }
        let (Some(template), Some(team_id)) = (template, team_id) else {
            return;
        };
        self.members.insert(to.to_owned(), template);
        self.member_ids.insert(to.to_owned(), team_id);
        if self
            .members
            .get(from)
            .is_some_and(|member| member.team == team)
        {
            self.members.remove(from);
            self.member_ids.remove(from);
        }
    }

    /// The settings of team id `id`.
    fn settings_of(&self, id: Option<u16>) -> Option<&TeamSettings> {
        id.and_then(|id| self.settings.get(usize::from(id)))
    }

    /// Whether two team ids are allies (both on the same team).
    pub fn is_allied_ids(&self, first: Option<u16>, second: Option<u16>) -> bool {
        first.is_some() && first == second
    }

    /// Whether an attacker of team `attacker` may hurt a target of team `target`.
    pub fn can_hurt_ids(&self, attacker: Option<u16>, target: Option<u16>) -> bool {
        if attacker.is_some() && attacker == target {
            self.settings_of(target)
                .is_none_or(|settings| settings.friendly_fire)
        } else {
            true
        }
    }

    /// Whether a pusher of team `pusher` may push a pushed entity of team `pushed`:
    /// `EntitySelector.pushableBy` refuses when either side's collision rule is `never`,
    /// and the pushed one's rule decides the `push_own_team`/`push_other_teams` cases.
    pub fn can_collide_ids(&self, pusher: Option<u16>, pushed: Option<u16>) -> bool {
        let pusher_rule = self
            .settings_of(pusher)
            .map_or(CollisionRule::Always, |settings| settings.collision_rule);
        if pusher_rule == CollisionRule::Never {
            return false;
        }
        let rule = self
            .settings_of(pushed)
            .map_or(CollisionRule::Always, |settings| settings.collision_rule);
        match rule {
            CollisionRule::Always => true,
            CollisionRule::Never => false,
            CollisionRule::PushOtherTeams => pusher != pushed,
            CollisionRule::PushOwnTeam => pusher == pushed,
        }
    }

    /// Whether a viewer of team `viewer` sees the name tag of a subject of team `subject`.
    pub fn nametag_visible_ids(&self, viewer: Option<u16>, subject: Option<u16>) -> bool {
        let rule = self
            .settings_of(subject)
            .map_or(Visibility::Always, |settings| settings.nametag_visibility);
        match rule {
            Visibility::Always => true,
            Visibility::Never => false,
            Visibility::HideForOtherTeams => viewer == subject,
            Visibility::HideForOwnTeam => viewer != subject,
        }
    }

    /// Whether a viewer of team `viewer` sees the death message of a subject of team
    /// `subject`.
    pub fn death_message_visible_ids(&self, viewer: Option<u16>, subject: Option<u16>) -> bool {
        let rule = self
            .settings_of(subject)
            .map_or(Visibility::Always, |settings| {
                settings.death_message_visibility
            });
        match rule {
            Visibility::Always => true,
            Visibility::Never => false,
            Visibility::HideForOtherTeams => viewer == subject,
            Visibility::HideForOwnTeam => viewer != subject,
        }
    }

    /// The member's team settings.
    fn of(&self, name: &str) -> Option<&MemberTeam> {
        self.members.get(name)
    }

    /// Whether two names are on the same team (`isAlliedTo` for players).
    pub fn is_allied(&self, first: &str, second: &str) -> bool {
        match (self.of(first), self.of(second)) {
            (Some(a), Some(b)) => a.team == b.team,
            _ => false,
        }
    }

    /// Whether `attacker` may hurt `target`: allies only with friendly fire.
    pub fn can_hurt(&self, attacker: &str, target: &str) -> bool {
        match (self.of(attacker), self.of(target)) {
            (Some(a), Some(b)) if a.team == b.team => a.friendly_fire,
            _ => true,
        }
    }

    /// Whether `pusher` may push `pushed` under the pushed one's collision rule.
    pub fn can_collide(&self, pusher: &str, pushed: &str) -> bool {
        let rule = self
            .of(pushed)
            .map_or(CollisionRule::Always, |m| m.collision_rule);
        rule.can_collide(
            self.of(pusher).map(|m| m.team.as_str()),
            self.of(pushed).map(|m| m.team.as_str()),
        )
    }

    /// Whether `viewer` sees `subject`'s name tag.
    pub fn nametag_visible(&self, viewer: &str, subject: &str) -> bool {
        let rule = self
            .of(subject)
            .map_or(Visibility::Always, |m| m.nametag_visibility);
        rule.visible(
            self.of(viewer).map(|m| m.team.as_str()),
            self.of(subject).map(|m| m.team.as_str()),
        )
    }

    /// Whether `viewer` sees `subject`'s death message.
    pub fn death_message_visible(&self, viewer: &str, subject: &str) -> bool {
        let rule = self
            .of(subject)
            .map_or(Visibility::Always, |m| m.death_message_visibility);
        if viewer == subject {
            // The victim always gets the death screen; its chat copy goes out under
            // `ALWAYS` only (`ServerPlayer.die`; `broadcastSystemToTeam` skips the dying
            // player and the all-except-team branch never reaches its own team).
            return rule == Visibility::Always;
        }
        rule.visible(
            self.of(viewer).map(|m| m.team.as_str()),
            self.of(subject).map(|m| m.team.as_str()),
        )
    }

    /// Whether `viewer` sees `subject` even while invisible (allies of a team that can see
    /// friendly invisibles).
    pub fn sees_friendly_invisibles(&self, viewer: &str, subject: &str) -> bool {
        match (self.of(viewer), self.of(subject)) {
            (Some(a), Some(b)) => a.team == b.team && a.see_friendly_invisibles,
            _ => false,
        }
    }
}
/// A scoreboard: objectives, scores, display slots and teams.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Scoreboard {
    objectives: BTreeMap<String, Objective>,
    /// objective name -> score holder -> score.
    scores: BTreeMap<String, BTreeMap<String, Score>>,
    /// The objective shown in each slot.
    display_slots: [Option<String>; 19],
    teams: BTreeMap<String, Team>,
}

impl Scoreboard {
    /// An empty scoreboard.
    pub fn new() -> Self {
        Self::default()
    }

    /// The objective `name`.
    pub fn objective(&self, name: &str) -> Option<&Objective> {
        self.objectives.get(name)
    }

    /// The objective `name`, mutably.
    pub fn objective_mut(&mut self, name: &str) -> Option<&mut Objective> {
        self.objectives.get_mut(name)
    }

    /// Adds an objective (`Scoreboard.addObjective`); an existing one is returned unchanged.
    pub fn add_objective(&mut self, objective: Objective) -> Option<&Objective> {
        let name = objective.name.clone();
        self.objectives.entry(name.clone()).or_insert(objective);
        self.objectives.get(&name)
    }

    /// Removes an objective and every score it holds (`Scoreboard.removeObjective`).
    pub fn remove_objective(&mut self, name: &str) -> Option<Objective> {
        let removed = self.objectives.remove(name)?;
        self.scores.remove(name);
        for slot in &mut self.display_slots {
            if slot.as_deref() == Some(name) {
                *slot = None;
            }
        }
        Some(removed)
    }

    /// How many objectives there are.
    pub fn objectives_count(&self) -> usize {
        self.objectives.len()
    }

    /// Every objective name, sorted.
    pub fn objective_names(&self) -> impl Iterator<Item = &str> {
        self.objectives.keys().map(String::as_str)
    }

    /// The score of `holder` in `objective`.
    pub fn score(&self, objective: &str, holder: &str) -> Option<&Score> {
        self.scores.get(objective)?.get(holder)
    }

    /// The score of `holder` in `objective`, mutably (created on demand).
    pub fn score_mut(&mut self, objective: &str, holder: &str) -> Option<&mut Score> {
        if !self.objectives.contains_key(objective) {
            return None;
        }
        Some(
            self.scores
                .entry(objective.to_owned())
                .or_default()
                .entry(holder.to_owned())
                .or_default(),
        )
    }

    /// Sets a score, returning the previous value (`Scoreboard.getOrCreatePlayerScore`).
    pub fn set_score(&mut self, objective: &str, holder: &str, value: i32) -> Option<i32> {
        self.score_mut(objective, holder).map(|score| {
            let old = score.value;
            score.value = value;
            old
        })
    }

    /// Adds to a score, returning the new value.
    pub fn add_score(&mut self, objective: &str, holder: &str, delta: i32) -> Option<i32> {
        self.score_mut(objective, holder).map(|score| {
            score.value = score.value.saturating_add(delta);
            score.value
        })
    }

    /// Removes one score (`Scoreboard.removePlayerScore`), returning it.
    pub fn remove_score(&mut self, objective: &str, holder: &str) -> Option<Score> {
        let scores = self.scores.get_mut(objective)?;
        let removed = scores.remove(holder);
        if scores.is_empty() {
            self.scores.remove(objective);
        }
        removed
    }

    /// Removes every score of `holder` (`Scoreboard.resetAllPlayerScores`), returning the
    /// objective names that held one.
    pub fn reset_scores(&mut self, holder: &str) -> Vec<String> {
        let mut reset = Vec::new();
        for (objective, scores) in &mut self.scores {
            if scores.remove(holder).is_some() {
                reset.push(objective.clone());
            }
        }
        self.scores.retain(|_, scores| !scores.is_empty());
        reset
    }

    /// The scores of `holder` by objective (only the objectives holding one).
    pub fn scores_of(&self, holder: &str) -> BTreeMap<String, i32> {
        let mut scores = BTreeMap::new();
        for (objective, holders) in &self.scores {
            if let Some(score) = holders.get(holder) {
                scores.insert(objective.clone(), score.value);
            }
        }
        scores
    }

    /// Every tracked holder (`Scoreboard.getTrackedPlayers`): any name with a score in some
    /// objective, sorted.
    pub fn tracked_holders(&self) -> Vec<String> {
        let mut holders = BTreeSet::new();
        for scores in self.scores.values() {
            holders.extend(scores.keys().cloned());
        }
        holders.into_iter().collect()
    }

    /// Every holder with a score in `objective`.
    pub fn score_holders(&self, objective: &str) -> impl Iterator<Item = &str> {
        self.scores
            .get(objective)
            .into_iter()
            .flat_map(|scores| scores.keys().map(String::as_str))
    }

    /// The objective shown in `slot`.
    pub fn display(&self, slot: DisplaySlot) -> Option<&str> {
        self.display_slots[slot.ordinal()].as_deref()
    }

    /// Sets (or clears, with `None`) the objective shown in `slot`, returning the previous
    /// one.
    pub fn set_display(&mut self, slot: DisplaySlot, objective: Option<String>) -> Option<String> {
        std::mem::replace(&mut self.display_slots[slot.ordinal()], objective)
    }

    /// The team `name`.
    pub fn team(&self, name: &str) -> Option<&Team> {
        self.teams.get(name)
    }

    /// The team `name`, mutably.
    pub fn team_mut(&mut self, name: &str) -> Option<&mut Team> {
        self.teams.get_mut(name)
    }

    /// Adds a team (`Scoreboard.addPlayerTeam`); an existing one is returned unchanged.
    pub fn add_team(&mut self, team: Team) -> Option<&Team> {
        let name = team.name.clone();
        self.teams.entry(name.clone()).or_insert(team);
        self.teams.get(&name)
    }

    /// Removes a team (`Scoreboard.removePlayerTeam`).
    pub fn remove_team(&mut self, name: &str) -> Option<Team> {
        self.teams.remove(name)
    }

    /// Every team name, sorted.
    pub fn team_names(&self) -> impl Iterator<Item = &str> {
        self.teams.keys().map(String::as_str)
    }

    /// Every team, sorted by name.
    pub fn all_teams(&self) -> impl Iterator<Item = &Team> {
        self.teams.values()
    }

    /// The team `player` belongs to (`Scoreboard.getPlayersTeam`).
    pub fn player_team(&self, player: &str) -> Option<&Team> {
        self.teams
            .values()
            .find(|team| team.players.contains(player))
    }

    /// Adds `player` to `team` (`Scoreboard.addPlayerToTeam`), removing it from its previous
    /// team first. Returns the previous team name.
    pub fn join_team(&mut self, player: &str, team: &str) -> Option<String> {
        let previous = self.player_team(player).map(|team| team.name.clone());
        if let Some(previous) = &previous
            && let Some(team) = self.teams.get_mut(previous)
        {
            team.players.remove(player);
        }
        self.teams.get_mut(team)?.players.insert(player.to_owned());
        previous
    }

    /// Removes `player` from `team` (`Scoreboard.removePlayerFromTeam`), returning whether it
    /// was a member.
    pub fn leave_team(&mut self, player: &str, team: &str) -> bool {
        self.teams
            .get_mut(team)
            .is_some_and(|team| team.players.remove(player))
    }

    /// Whether two players are allies: members of the same team.
    pub fn is_allied(&self, first: &str, second: &str) -> bool {
        match (self.player_team(first), self.player_team(second)) {
            (Some(a), Some(b)) => a.name == b.name,
            _ => false,
        }
    }

    /// Whether `attacker` may hurt `target`: allies hurt each other only with friendly fire.
    pub fn can_hurt(&self, attacker: &str, target: &str) -> bool {
        match (self.player_team(attacker), self.player_team(target)) {
            (Some(a), Some(b)) if a.name == b.name => a.friendly_fire,
            _ => true,
        }
    }

    /// Whether `pusher` may push `pushed`: a `never` rule on either side refuses, and the
    /// pushed player's rule decides the `push_own_team`/`push_other_teams` cases.
    pub fn can_collide(&self, pusher: &str, pushed: &str) -> bool {
        if self
            .player_team(pusher)
            .is_some_and(|team| team.collision_rule == CollisionRule::Never)
        {
            return false;
        }
        let rule = self
            .player_team(pushed)
            .map_or(CollisionRule::Always, |team| team.collision_rule);
        let pusher_team = self.player_team(pusher).map(|team| team.name.as_str());
        let pushed_team = self.player_team(pushed).map(|team| team.name.as_str());
        rule.can_collide(pusher_team, pushed_team)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "test data")]
mod tests {
    use super::*;

    fn objective(name: &str) -> Objective {
        Objective {
            name: name.to_owned(),
            criteria: "dummy".to_owned(),
            display_name: TextComponent::text(name),
            render_type: RenderType::Integer,
            display_auto_update: false,
            number_format: None,
        }
    }

    #[test]
    fn objectives_and_scores() {
        let mut board = Scoreboard::new();
        board.add_objective(objective("points"));
        assert_eq!(board.set_score("points", "Alex", 5), Some(0));
        assert_eq!(board.add_score("points", "Alex", 3), Some(8));
        assert_eq!(board.score("points", "Alex").unwrap().value, 8);
        assert_eq!(board.score_holders("points").collect::<Vec<_>>(), ["Alex"]);
        assert!(board.score_mut("missing", "Alex").is_none());
        assert_eq!(board.remove_score("points", "Alex").unwrap().value, 8);
        assert!(board.score("points", "Alex").is_none());
        // Removing the objective drops its scores.
        board.set_score("points", "Alex", 1);
        board.remove_objective("points");
        assert!(board.score("points", "Alex").is_none());
    }

    #[test]
    fn display_slots_round_trip() {
        let mut board = Scoreboard::new();
        board.add_objective(objective("points"));
        for slot in DisplaySlot::all() {
            assert_eq!(DisplaySlot::from_ordinal(slot.ordinal()), Some(slot));
            assert_eq!(DisplaySlot::parse(&slot.name()), Some(slot));
            board.set_display(slot, Some("points".to_owned()));
            assert_eq!(board.display(slot), Some("points"));
        }
        assert_eq!(DisplaySlot::from_ordinal(19), None);
        // Removing the objective clears its slots.
        board.remove_objective("points");
        for slot in DisplaySlot::all() {
            assert_eq!(board.display(slot), None);
        }
    }

    #[test]
    fn teams_join_leave_and_alliances() {
        let mut board = Scoreboard::new();
        board.add_team(Team::new("red"));
        board.add_team(Team::new("blue"));
        assert_eq!(board.join_team("Alex", "red"), None);
        assert_eq!(board.join_team("Steve", "red"), None);
        assert_eq!(board.join_team("Herobrine", "blue"), None);
        assert!(board.is_allied("Alex", "Steve"));
        assert!(!board.is_allied("Alex", "Herobrine"));
        assert!(!board.is_allied("Alex", "Nobody"));
        // Moving a member leaves the old team.
        assert_eq!(board.join_team("Steve", "blue"), Some("red".to_owned()));
        assert!(!board.is_allied("Alex", "Steve"));
        assert!(board.leave_team("Alex", "red"));
        assert!(!board.leave_team("Alex", "red"));
    }

    #[test]
    fn friendly_fire_gates_damage_between_allies() {
        let mut board = Scoreboard::new();
        board.add_team(Team::new("red"));
        board.join_team("Alex", "red");
        board.join_team("Steve", "red");
        assert!(
            board.can_hurt("Alex", "Steve"),
            "friendly fire is on by default"
        );
        board.team_mut("red").unwrap().friendly_fire = false;
        assert!(!board.can_hurt("Alex", "Steve"));
        assert!(board.can_hurt("Alex", "Herobrine"));
    }

    #[test]
    fn collision_rules() {
        let mut board = Scoreboard::new();
        board.add_team(Team::new("red"));
        board.add_team(Team::new("blue"));
        board.join_team("Alex", "red");
        board.join_team("Steve", "red");
        board.join_team("Herobrine", "blue");
        assert!(board.can_collide("Alex", "Steve"));
        board.team_mut("red").unwrap().collision_rule = CollisionRule::PushOtherTeams;
        assert!(!board.can_collide("Alex", "Steve"));
        assert!(board.can_collide("Herobrine", "Alex"));
        board.team_mut("red").unwrap().collision_rule = CollisionRule::Never;
        assert!(!board.can_collide("Herobrine", "Alex"));
    }

    #[test]
    fn a_death_message_chat_copy_skips_the_dying_player() {
        // `ServerPlayer.die` sends the death screen to the victim and
        // `PlayerList.broadcastSystemToTeam` copies the chat message only to the other team
        // members; the other visibility rules never copy it to the victim either.
        let mut board = Scoreboard::new();
        board.add_team(Team::new("red"));
        board.join_team("Alex", "red");
        board.join_team("Steve", "red");
        board.team_mut("red").unwrap().death_message_visibility = Visibility::HideForOtherTeams;
        let rules = TeamRules::from_scoreboard(&board);
        assert!(
            !rules.death_message_visible("Alex", "Alex"),
            "the victim reads the death screen, not the chat copy"
        );
        assert!(rules.death_message_visible("Steve", "Alex"));
        assert!(!rules.death_message_visible("Herobrine", "Alex"));
        // Under `always` the chat copy goes to everyone, the victim included.
        board.team_mut("red").unwrap().death_message_visibility = Visibility::Always;
        let rules = TeamRules::from_scoreboard(&board);
        assert!(rules.death_message_visible("Alex", "Alex"));
    }

    #[test]
    fn a_never_collision_rule_stops_the_pusher_too() {
        // Official `EntitySelector.pushableBy` reads the pusher's rule first: a pusher on
        // a `never` team pushes nothing, whatever the pushed entity's team says.
        let mut board = Scoreboard::new();
        board.add_team(Team::new("red"));
        board.add_team(Team::new("blue"));
        board.join_team("Alex", "red");
        board.join_team("Herobrine", "blue");
        board.team_mut("red").unwrap().collision_rule = CollisionRule::Never;
        assert!(!board.can_collide("Alex", "Herobrine"));
        assert!(!board.can_collide("Alex", "Nobody"));
        let rules = TeamRules::from_scoreboard(&board);
        let alex = rules.member_id("Alex");
        assert!(!rules.can_collide_ids(alex, None));
        assert!(!rules.can_collide_ids(alex, rules.member_id("Herobrine")));
        // The other side's rule still decides when the pusher is teamless.
        board.team_mut("blue").unwrap().collision_rule = CollisionRule::Never;
        let rules = TeamRules::from_scoreboard(&board);
        assert!(!rules.can_collide_ids(None, rules.member_id("Herobrine")));
    }

    #[test]
    fn criteria_registry_exposes_the_stat_hook() {
        let mut criteria = Criteria::vanilla();
        assert!(criteria.contains("dummy"));
        assert!(criteria.contains("trigger"));
        assert!(criteria.contains("health"));
        assert!(!criteria.get("dummy").unwrap().read_only);
        assert!(criteria.get("health").unwrap().read_only);
        assert!(criteria.get("health").unwrap().reader.is_none());
        criteria.register_reader("stat.jumps", true, |_, _| Some(42));
        let criterion = criteria.get("stat.jumps").unwrap();
        assert!(criterion.read_only);
        assert!(criterion.reader.is_some());
        assert!(!criteria.get("deathCount").unwrap().read_only);
        assert!(criteria.contains("teamkill.red"));
        assert!(criteria.contains("killedByTeam.dark_blue"));
        assert_eq!(criteria.names().count(), 44);
    }

    #[test]
    fn visibility_rules() {
        assert!(Visibility::Always.visible(Some("a"), Some("b")));
        assert!(!Visibility::Never.visible(Some("a"), None));
        assert!(!Visibility::HideForOtherTeams.visible(Some("a"), Some("b")));
        assert!(Visibility::HideForOtherTeams.visible(Some("a"), Some("a")));
        assert!(Visibility::HideForOwnTeam.visible(Some("a"), Some("b")));
        assert!(!Visibility::HideForOwnTeam.visible(Some("a"), Some("a")));
        for rule in Visibility::ALL {
            assert_eq!(Visibility::parse(rule.name()), Some(rule));
        }
        for rule in CollisionRule::ALL {
            assert_eq!(CollisionRule::parse(rule.name()), Some(rule));
        }
        for color in TeamColor::ALL {
            assert_eq!(TeamColor::parse(color.name()), Some(color));
            assert_eq!(TeamColor::from_ordinal(color.ordinal()), Some(color));
        }
        assert_eq!(TeamColor::from_ordinal(16), None);
    }

    #[test]
    fn team_rules_snapshot_answers_combat_and_collision() {
        let mut board = Scoreboard::new();
        let mut red = Team::new("red");
        red.friendly_fire = false;
        red.collision_rule = CollisionRule::PushOtherTeams;
        red.players.insert("Alex".to_owned());
        red.players.insert("Steve".to_owned());
        board.add_team(red);
        let mut blue = Team::new("blue");
        blue.players.insert("Herobrine".to_owned());
        board.add_team(blue);

        let rules = TeamRules::from_scoreboard(&board);
        assert!(rules.is_allied("Alex", "Steve"));
        assert!(!rules.is_allied("Alex", "Herobrine"));
        assert!(!rules.is_allied("Alex", "Nobody"));
        assert!(!rules.can_hurt("Alex", "Steve"), "friendly fire is off");
        assert!(rules.can_hurt("Alex", "Herobrine"));
        // The pushed player's rule decides.
        assert!(!rules.can_collide("Alex", "Steve"));
        assert!(rules.can_collide("Herobrine", "Alex"));
        assert!(rules.nametag_visible("Herobrine", "Alex"));
        assert!(rules.death_message_visible("Herobrine", "Alex"));
        // The id-based form used by the running levels.
        let alex = rules.member_id("Alex");
        let steve = rules.member_id("Steve");
        let herobrine = rules.member_id("Herobrine");
        assert!(rules.is_allied_ids(alex, steve));
        assert!(!rules.is_allied_ids(alex, herobrine));
        assert!(
            !rules.can_collide_ids(steve, alex),
            "same team, PushOtherTeams"
        );
        assert!(rules.can_collide_ids(herobrine, alex), "another team");
        assert!(rules.can_collide_ids(None, alex), "a teamless pusher");
        assert_eq!(rules.member_id("Nobody"), None);
        assert_eq!(
            TeamRules::default(),
            TeamRules::from_scoreboard(&Scoreboard::new())
        );
    }
}
