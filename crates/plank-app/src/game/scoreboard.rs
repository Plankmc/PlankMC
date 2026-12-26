//! The scoreboard on the application side: the live board, its packets, its `scoreboard.dat`
//! document and the join burst.
//!
//! The rules (objectives, scores, display slots, teams, alliances) live in
//! [`plank_game::scoreboard`]. This module owns what the domain must not know: the protocol
//! packets, the saved document and the criteria registry's stat readers.
//!
//! Persistence follows the same split as the raids: the level layer reads the root
//! `data/scoreboard.dat` into [`WorldInfo::scoreboard`](plank_ports::WorldInfo) and writes back
//! the `data` compound a save carries. Every mutation marks the board dirty, and one save
//! writes the whole document (vanilla saves the whole `ScoreboardSaveData`).

use plank_game::scoreboard::{
    CollisionRule, Criteria, DisplaySlot, NumberFormat, Objective, RenderType, Scoreboard, Team,
    TeamColor, Visibility,
};
use plank_protocol::packets::play::{
    self, ObjectiveMode, RenderType as PacketRenderType, SetDisplayObjective, SetObjective,
    SetPlayerTeam, SetScore, TeamMode, TeamParameters,
};
use plank_protocol::text::{from_nbt, to_nbt};
use plank_protocol::types::VarInt;
use plank_types::TextComponent;

use super::Player;
use super::ServerState;

/// The criteria values a player last recorded (`ServerPlayer.lastRecorded*`): a live
/// criterion writes only when its value changes, and an objective added later waits for the
/// next change (`None` is the first tick's sentinel, like vanilla's `MIN_VALUE`).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(crate) struct RecordedCriteria {
    health: Option<f32>,
    food: Option<i32>,
    air: Option<i32>,
    armor: Option<i32>,
    experience: Option<i32>,
    level: Option<i32>,
}

/// `ComponentUtils.formatList`: an empty component for an empty list, the only component
/// itself for one, or an empty root joining them with the gray `, ` separator
/// (`ComponentUtils.DEFAULT_SEPARATOR`).
pub(crate) fn format_list(components: Vec<TextComponent>) -> TextComponent {
    use plank_types::text::{NamedColor, TextColor};
    match components.as_slice() {
        [] => TextComponent::default(),
        [only] => only.clone(),
        _ => {
            let mut list = TextComponent::default();
            for (index, component) in components.into_iter().enumerate() {
                if index > 0 {
                    list.extra
                        .push(TextComponent::text(", ").color(TextColor::Named(NamedColor::Gray)));
                }
                list.extra.push(component);
            }
            list
        }
    }
}

/// The live scoreboard, its criteria registry and whether it changed since the last save.
#[derive(Debug)]
pub(crate) struct ScoreboardState {
    /// The board itself.
    pub board: Scoreboard,
    /// The criteria registry (stat criteria plug in here).
    pub criteria: Criteria,
    /// Whether the board changed since the last save.
    dirty: bool,
}

impl Default for ScoreboardState {
    fn default() -> Self {
        Self {
            board: Scoreboard::new(),
            criteria: Criteria::vanilla(),
            dirty: false,
        }
    }
}

impl ScoreboardState {
    /// Whether `criteria` is read-only (vanilla's per-tick criteria: health, food, air,
    /// armor, xp and level; statistic criteria stay writable, as vanilla's
    /// `ObjectiveCriteria` builds them not read-only).
    pub(crate) fn criteria_read_only(&self, criteria: &str) -> bool {
        self.criteria
            .get(criteria)
            .is_some_and(|criterion| criterion.read_only)
    }

    /// The board from its stored `data` compound (`None`: no file).
    pub(crate) fn from_saved(data: Option<&plank_nbt::Compound>) -> Self {
        let mut state = Self::default();
        if let Some(data) = data {
            state.board = read_board(data);
        }
        state
    }

    /// The `data` compound to save, when the board changed since the last save.
    pub(crate) fn take_changes(&mut self) -> Option<plank_nbt::Compound> {
        if !self.dirty {
            return None;
        }
        self.dirty = false;
        Some(write_board(&self.board))
    }

    /// The board a command mutates, marked dirty afterwards.
    pub(crate) fn change(&mut self) -> &mut Scoreboard {
        self.dirty = true;
        &mut self.board
    }

    /// Sends the tracked board to a joining player (`ServerScoreboard`'s start-tracking
    /// packets per tracked objective, then every team).
    pub(crate) fn send_all(&self, player: &mut Player) {
        for name in self.board.objective_names() {
            if !objective_is_tracked(&self.board, name) {
                continue;
            }
            if let Some(objective) = self.board.objective(name) {
                player.send(&set_objective_add(objective));
            }
            for slot in DisplaySlot::all() {
                if self.board.display(slot) == Some(name) {
                    player.send(&SetDisplayObjective {
                        slot: packet_slot(slot),
                        objective: name.to_owned(),
                    });
                }
            }
            for holder in self.board.score_holders(name) {
                if let Some(score) = self.board.score(name, holder) {
                    player.send(&score_packet(holder, name, score));
                }
            }
        }
        for team in self.board.team_names().filter_map(|n| self.board.team(n)) {
            player.send(&team_packet(team, TeamMode::Add));
        }
    }
}

/// The `SetScore` packet of a score as it now stands (`ServerScoreboard.onScoreChanged`
/// sends the score's current display name and number format with every change).
pub(crate) fn score_packet(
    owner: &str,
    objective: &str,
    score: &plank_game::scoreboard::Score,
) -> SetScore {
    SetScore {
        owner: owner.to_owned(),
        objective: objective.to_owned(),
        value: VarInt(score.value),
        display_name: score.display_name.clone(),
        number_format: score.number_format.as_ref().map(packet_format),
    }
}

/// `ScoreAccess.set`'s display auto-update: on an objective with `displayAutoUpdate`,
/// a score write first copies the holder's display name onto the score (when the
/// holder has one and it differs). Returns whether the display changed.
pub(crate) fn auto_update_score_display(
    score: &mut plank_game::scoreboard::Score,
    auto_update: bool,
    holder_display: Option<&TextComponent>,
) -> bool {
    if !auto_update {
        return false;
    }
    let Some(display) = holder_display else {
        return false;
    };
    if score.display_name.as_ref() == Some(display) {
        return false;
    }
    score.display_name = Some(display.clone());
    true
}

/// The packet of a newly added objective.
pub(crate) fn set_objective_add(objective: &Objective) -> SetObjective {
    SetObjective {
        name: objective.name.clone(),
        mode: ObjectiveMode::Add,
        display_name: Some(objective.display_name.clone()),
        render_type: Some(render_type(objective.render_type)),
        number_format: objective.number_format.as_ref().map(packet_format),
    }
}

/// The packet changing an objective's display name, render type and number format.
pub(crate) fn set_objective_change(objective: &Objective) -> SetObjective {
    SetObjective {
        name: objective.name.clone(),
        mode: ObjectiveMode::Change,
        display_name: Some(objective.display_name.clone()),
        render_type: Some(render_type(objective.render_type)),
        number_format: objective.number_format.as_ref().map(packet_format),
    }
}

/// The packet removing an objective.
pub(crate) fn set_objective_remove(name: &str) -> SetObjective {
    SetObjective {
        name: name.to_owned(),
        mode: ObjectiveMode::Remove,
        display_name: None,
        render_type: None,
        number_format: None,
    }
}

/// The packet of a team (create when `mode` is `Add`, otherwise the parameters or the members).
pub(crate) fn team_packet(team: &Team, mode: TeamMode) -> SetPlayerTeam {
    SetPlayerTeam {
        team: team.name.clone(),
        mode,
        parameters: mode.has_parameters().then(|| TeamParameters {
            display_name: team.display_name.clone(),
            friendly_fire: team.friendly_fire,
            see_friendly_invisibles: team.see_friendly_invisibles,
            nametag_visibility: team.nametag_visibility.name().to_owned(),
            collision_rule: team.collision_rule.name().to_owned(),
            color: team.color.map(|color| VarInt(i32::from(color.ordinal()))),
            prefix: team.prefix.clone(),
            suffix: team.suffix.clone(),
        }),
        players: mode
            .has_players()
            .then(|| team.players.iter().cloned().collect()),
    }
}

/// The team holding `holder` (a player name or an entity's scoreboard name), if any.
pub(crate) fn team_for_holder(board: &Scoreboard, holder: &str) -> Option<Team> {
    board
        .all_teams()
        .find(|team| team.players.contains(holder))
        .cloned()
}

/// A decorated display name (`Entity.getDisplayName` without its team) in its team's format.
/// The holder is the name's insertion: a player's name, another entity's UUID. Not for a
/// name already formatted.
pub(crate) fn in_team_format(board: &Scoreboard, name: &TextComponent) -> TextComponent {
    let holder = name.style.insertion.as_deref();
    let Some(team) = holder.and_then(|holder| team_for_holder(board, holder)) else {
        return name.clone();
    };
    let mut inner = name.clone();
    inner.style.insertion = None;
    inner.style.hover_event = None;
    inner.style.click_event = None;
    apply_team_format(name, inner, &team)
}

/// `PlayerTeam.getFormattedDisplayName`: the display name in square brackets, in the
/// team's colour, carrying the insertion and hover of the display style.
pub(crate) fn formatted_team_name(team: &Team) -> TextComponent {
    use plank_types::text::{HoverEvent, TextColor};
    let mut inner = team.display_name.clone();
    inner.style.insertion = Some(team.name.clone());
    inner.style.hover_event = Some(HoverEvent::ShowText(Box::new(TextComponent::text(
        team.name.clone(),
    ))));
    let mut formatted = TextComponent::translatable("chat.square_brackets", vec![inner]);
    if let Some(color) = team.color {
        formatted.style.color = Some(TextColor::Named(named_color(color)));
    }
    formatted
}

/// `Objective.getFormattedDisplayName`: the display name in square brackets, carrying a
/// hover of the objective name.
pub(crate) fn formatted_objective_name(objective: &Objective) -> TextComponent {
    use plank_types::text::HoverEvent;
    let mut inner = objective.display_name.clone();
    inner.style.hover_event = Some(HoverEvent::ShowText(Box::new(TextComponent::text(
        objective.name.clone(),
    ))));
    TextComponent::translatable("chat.square_brackets", vec![inner])
}

/// `PlayerTeam.formatNameForTeam`: `base` (a decorated display name) rebuilt as an
/// empty root carrying its style, with the team's prefix, the plain name and its suffix
/// as extras, coloured by the team.
pub(crate) fn apply_team_format(
    base: &TextComponent,
    inner_name: TextComponent,
    team: &Team,
) -> TextComponent {
    use plank_types::text::TextColor;
    let mut root = TextComponent::text("");
    root.style = base.style.clone();
    if let Some(color) = team.color {
        root.style.color = Some(TextColor::Named(named_color(color)));
    }
    root.append(team.prefix.clone())
        .append(inner_name)
        .append(team.suffix.clone())
}

/// `Player.getDisplayName()`: the decorated name in its team's format.
pub(crate) fn player_display_name(
    board: &Scoreboard,
    name: &str,
    uuid: uuid::Uuid,
) -> TextComponent {
    in_team_format(board, &super::chat::display_name(name, uuid))
}

/// A message whose first argument is such a display name, with that name in its team's
/// format.
pub(crate) fn with_team_name(board: &Scoreboard, mut message: TextComponent) -> TextComponent {
    if let plank_types::text::Content::Translatable { args, .. } = &mut message.content
        && let Some(plank_types::text::TranslationArg::Component(name)) = args.first_mut()
    {
        *name = in_team_format(board, name);
    }
    message
}

/// The named colour of a team colour (wire order).
fn named_color(color: TeamColor) -> plank_types::text::NamedColor {
    plank_types::text::NamedColor::ALL[usize::from(color.ordinal())]
}

/// `ReadOnlyScoreInfo.formatValue`: the score's own number format when it has one, else the
/// objective's default; a missing format is the plain number.
pub(crate) fn format_score_value(
    value: i32,
    score_format: Option<&NumberFormat>,
    objective_format: Option<&NumberFormat>,
) -> TextComponent {
    match score_format.or(objective_format) {
        None => TextComponent::text(value.to_string()),
        Some(NumberFormat::Blank) => TextComponent::text(""),
        Some(NumberFormat::Fixed(text)) => text.clone(),
        Some(NumberFormat::Styled(style)) => {
            let mut component = TextComponent::text(value.to_string());
            component.style = style.clone();
            component
        }
    }
}

/// How many display slots show `objective` (an objective is tracked while this is positive,
/// `ServerScoreboard.trackedObjectives`).
pub(crate) fn objective_display_count(board: &Scoreboard, objective: &str) -> usize {
    DisplaySlot::all()
        .filter(|slot| board.display(*slot) == Some(objective))
        .count()
}

/// Whether any display slot shows `objective`.
pub(crate) fn objective_is_tracked(board: &Scoreboard, objective: &str) -> bool {
    objective_display_count(board, objective) > 0
}

/// The packet adding players to a team.
pub(crate) fn team_join(team: &str, players: &[String]) -> SetPlayerTeam {
    SetPlayerTeam {
        team: team.to_owned(),
        mode: TeamMode::Join,
        parameters: None,
        players: Some(players.to_vec()),
    }
}

/// The packet removing players from a team.
pub(crate) fn team_leave(team: &str, players: &[String]) -> SetPlayerTeam {
    SetPlayerTeam {
        team: team.to_owned(),
        mode: TeamMode::Leave,
        parameters: None,
        players: Some(players.to_vec()),
    }
}

/// The packet removing a team.
pub(crate) fn team_remove(team: &str) -> SetPlayerTeam {
    SetPlayerTeam {
        team: team.to_owned(),
        mode: TeamMode::Remove,
        parameters: None,
        players: None,
    }
}

fn render_type(render_type: RenderType) -> PacketRenderType {
    match render_type {
        RenderType::Integer => PacketRenderType::Integer,
        RenderType::Hearts => PacketRenderType::Hearts,
    }
}

fn packet_slot(slot: DisplaySlot) -> play::DisplaySlot {
    match slot {
        DisplaySlot::List => play::DisplaySlot::List,
        DisplaySlot::Sidebar => play::DisplaySlot::Sidebar,
        DisplaySlot::BelowName => play::DisplaySlot::BelowName,
        DisplaySlot::Team(color) => {
            play::DisplaySlot::Team(play::SidebarTeam::ALL[usize::from(color.ordinal())])
        }
    }
}

pub(crate) fn packet_format(format: &NumberFormat) -> play::NumberFormat {
    match format {
        NumberFormat::Blank => play::NumberFormat::Blank,
        NumberFormat::Styled(style) => play::NumberFormat::Styled(style.clone()),
        NumberFormat::Fixed(text) => play::NumberFormat::Fixed(text.clone()),
    }
}

// =============================================================================================
// Persistence (scoreboard.dat)
// =============================================================================================

/// Reads a `scoreboard.dat` `data` compound in the official server's field layout
/// (`ScoreboardSaveData`, `Objective.Packed`, `Score.Packed`, `PlayerTeam.Packed`):
/// anything that does not decode is skipped, as vanilla's codecs do; the legacy Plank keys
/// are still accepted as a fallback.
pub(crate) fn read_board(data: &plank_nbt::Compound) -> Scoreboard {
    let mut board = Scoreboard::new();
    for entry in compounds(data, "Objectives") {
        let Some(name) = entry.string("Name") else {
            continue;
        };
        let objective = Objective {
            name: name.to_owned(),
            criteria: entry.string("CriteriaName").unwrap_or("dummy").to_owned(),
            display_name: component(entry.get("DisplayName")),
            render_type: entry
                .string("RenderType")
                .and_then(RenderType::parse)
                .unwrap_or_default(),
            number_format: entry
                .get("format")
                .or_else(|| entry.get("NumberFormat"))
                .and_then(read_format),
            display_auto_update: entry.boolean("display_auto_update").unwrap_or(false),
        };
        board.add_objective(objective);
    }
    for entry in compounds(data, "PlayerScores") {
        let (Some(objective), Some(name)) = (entry.string("Objective"), entry.string("Name"))
        else {
            continue;
        };
        let Some(score) = board.score_mut(objective, name) else {
            continue;
        };
        score.value = entry.int("Score").unwrap_or(0);
        // The codec's default for a missing Locked is false (a fresh in-memory score is
        // locked, but a packed one reads its field).
        score.locked = entry.boolean("Locked").unwrap_or(false);
        score.display_name = entry
            .get("display")
            .or_else(|| entry.get("DisplayName"))
            .map(|tag| component(Some(tag)));
        score.number_format = entry
            .get("format")
            .or_else(|| entry.get("NumberFormat"))
            .and_then(read_format);
    }
    if let Some(slots) = data.compound("DisplaySlots") {
        for slot in DisplaySlot::all() {
            // The slot's serialized name (`list`, `sidebar.team.red`, ...); the legacy
            // `slot_<ordinal>` keys of older Plank saves still read.
            if let Some(objective) = slots
                .string(&slot.name())
                .or_else(|| slots.string(&format!("slot_{}", slot.ordinal())))
            {
                board.set_display(slot, Some(objective.to_owned()));
            }
        }
    }
    for entry in compounds(data, "Teams") {
        let Some(name) = entry.string("Name") else {
            continue;
        };
        let mut team = Team::new(name);
        if entry.contains_key("DisplayName") {
            team.display_name = component(entry.get("DisplayName"));
        }
        team.prefix = component(
            entry
                .get("MemberNamePrefix")
                .or_else(|| entry.get("Prefix")),
        );
        team.suffix = component(
            entry
                .get("MemberNameSuffix")
                .or_else(|| entry.get("Suffix")),
        );
        team.color = entry
            .string("TeamColor")
            .or_else(|| entry.string("Color"))
            .and_then(TeamColor::parse);
        team.friendly_fire = entry
            .boolean("AllowFriendlyFire")
            .or_else(|| entry.boolean("FriendlyFire"))
            .unwrap_or(true);
        team.see_friendly_invisibles = entry.boolean("SeeFriendlyInvisibles").unwrap_or(true);
        team.nametag_visibility = entry
            .string("NameTagVisibility")
            .and_then(Visibility::parse)
            .unwrap_or_default();
        team.death_message_visibility = entry
            .string("DeathMessageVisibility")
            .and_then(Visibility::parse)
            .unwrap_or_default();
        team.collision_rule = entry
            .string("CollisionRule")
            .and_then(CollisionRule::parse)
            .unwrap_or_default();
        if let Some(players) = entry.list("Players") {
            team.players = players
                .iter()
                .filter_map(|tag| tag.as_str().map(str::to_owned))
                .collect();
        }
        board.add_team(team);
    }
    board
}

/// Writes the `data` compound of `scoreboard.dat` from the board.
pub(crate) fn write_board(board: &Scoreboard) -> plank_nbt::Compound {
    use plank_nbt::{Compound, Tag};

    /// Inserts a key only when it has a value (the codec's optional fields).
    trait WithOptional {
        fn with_optional(self, key: &str, value: Option<Tag>) -> Self;
    }

    impl WithOptional for Compound {
        fn with_optional(mut self, key: &str, value: Option<Tag>) -> Self {
            if let Some(value) = value {
                self.insert(key, value);
            }
            self
        }
    }

    let mut data = Compound::new();
    // The four collections are optional in the codec: an empty one is omitted.
    let mut insert_list = |key: &str, list: Vec<Tag>| {
        if !list.is_empty() {
            data.insert(key, Tag::List(list));
        }
    };
    insert_list(
        "Objectives",
        board
            .objective_names()
            .filter_map(|name| board.objective(name))
            .map(|objective| {
                // The codec's optional fields are omitted at their defaults.
                Tag::Compound(
                    Compound::new()
                        .with("Name", objective.name.clone())
                        .with_optional(
                            "CriteriaName",
                            (objective.criteria != "dummy")
                                .then(|| Tag::String(objective.criteria.clone())),
                        )
                        .with("DisplayName", to_nbt(&objective.display_name))
                        .with_optional(
                            "RenderType",
                            (objective.render_type != RenderType::Integer)
                                .then(|| Tag::String(objective.render_type.name().to_owned())),
                        )
                        .with_optional(
                            "display_auto_update",
                            objective.display_auto_update.then_some(Tag::Byte(1)),
                        )
                        .with_optional(
                            "format",
                            objective.number_format.as_ref().map(write_format),
                        ),
                )
            })
            .collect(),
    );
    let mut scores = Vec::new();
    for objective in board.objective_names() {
        for holder in board.score_holders(objective) {
            let Some(score) = board.score(objective, holder) else {
                continue;
            };
            scores.push(Tag::Compound(
                Compound::new()
                    .with_optional("Score", (score.value != 0).then(|| Tag::Int(score.value)))
                    .with_optional("Locked", score.locked.then_some(Tag::Byte(1)))
                    .with("Name", holder.to_owned())
                    .with("Objective", objective.to_owned())
                    .with_optional("display", score.display_name.as_ref().map(to_nbt))
                    .with_optional("format", score.number_format.as_ref().map(write_format)),
            ));
        }
    }
    insert_list("PlayerScores", scores);
    let mut slots = Compound::new();
    for slot in DisplaySlot::all() {
        if let Some(objective) = board.display(slot) {
            slots.insert(slot.name(), objective.to_owned());
        }
    }
    insert_list(
        "Teams",
        board
            .team_names()
            .filter_map(|name| board.team(name))
            .map(write_team)
            .collect(),
    );
    if !slots.is_empty() {
        data.insert("DisplaySlots", slots);
    }
    data
}

/// One team in its saved form (`PlayerTeam.Packed`): every field but the optional color.
fn write_team(team: &Team) -> plank_nbt::Tag {
    use plank_nbt::{Compound, Tag};

    /// Inserts a key only when it has a value (the codec's optional fields).
    trait WithOptional {
        fn with_optional(self, key: &str, value: Option<Tag>) -> Self;
    }

    impl WithOptional for Compound {
        fn with_optional(mut self, key: &str, value: Option<Tag>) -> Self {
            if let Some(value) = value {
                self.insert(key, value);
            }
            self
        }
    }

    // The codec's optional fields are omitted at their defaults.
    Tag::Compound(
        Compound::new()
            .with("Name", team.name.clone())
            .with("DisplayName", to_nbt(&team.display_name))
            .with_optional(
                "TeamColor",
                team.color.map(|color| Tag::String(color.name().to_owned())),
            )
            .with_optional(
                "AllowFriendlyFire",
                (!team.friendly_fire).then_some(Tag::Byte(0)),
            )
            .with_optional(
                "SeeFriendlyInvisibles",
                (!team.see_friendly_invisibles).then_some(Tag::Byte(0)),
            )
            .with_optional(
                "MemberNamePrefix",
                (team.prefix != TextComponent::default()).then(|| to_nbt(&team.prefix)),
            )
            .with_optional(
                "MemberNameSuffix",
                (team.suffix != TextComponent::default()).then(|| to_nbt(&team.suffix)),
            )
            .with_optional(
                "NameTagVisibility",
                (team.nametag_visibility != Visibility::Always)
                    .then(|| Tag::String(team.nametag_visibility.name().to_owned())),
            )
            .with_optional(
                "DeathMessageVisibility",
                (team.death_message_visibility != Visibility::Always)
                    .then(|| Tag::String(team.death_message_visibility.name().to_owned())),
            )
            .with_optional(
                "CollisionRule",
                (team.collision_rule != CollisionRule::Always)
                    .then(|| Tag::String(team.collision_rule.name().to_owned())),
            )
            .with_optional(
                "Players",
                (!team.players.is_empty()).then(|| {
                    Tag::List(
                        team.players
                            .iter()
                            .map(|p| Tag::String(p.clone()))
                            .collect(),
                    )
                }),
            ),
    )
}

fn compounds<'a>(
    data: &'a plank_nbt::Compound,
    key: &str,
) -> impl Iterator<Item = &'a plank_nbt::Compound> {
    data.list(key)
        .unwrap_or_default()
        .iter()
        .filter_map(|tag| match tag {
            plank_nbt::Tag::Compound(compound) => Some(compound),
            _ => None,
        })
}

/// A text component from its NBT form (empty text when absent or invalid).
fn component(tag: Option<&plank_nbt::Tag>) -> TextComponent {
    tag.and_then(|tag| from_nbt(tag).ok()).unwrap_or_default()
}

/// A number format from its saved form: dispatched on the `type` key (`blank`, `styled`
/// with the style fields, `fixed` with `value`), as the official `NumberFormatTypes` codec
/// reads; the legacy undispatch­ed shapes of older Plank saves still read.
fn read_format(tag: &plank_nbt::Tag) -> Option<NumberFormat> {
    match tag {
        plank_nbt::Tag::Compound(compound) => match compound
            .string("type")
            .map(|kind| kind.strip_prefix("minecraft:").unwrap_or(kind))
        {
            Some("blank") => Some(NumberFormat::Blank),
            Some("styled") => plank_protocol::text::style_from_nbt(tag)
                .ok()
                .map(NumberFormat::Styled),
            Some("fixed") => compound
                .get("value")
                .and_then(|value| from_nbt(value).ok())
                .map(NumberFormat::Fixed),
            _ if compound.is_empty() => Some(NumberFormat::Blank),
            _ if compound.contains_key("text") => from_nbt(tag).ok().map(NumberFormat::Fixed),
            _ => plank_protocol::text::style_from_nbt(tag)
                .ok()
                .map(NumberFormat::Styled),
        },
        plank_nbt::Tag::String(_) => from_nbt(tag).ok().map(NumberFormat::Fixed),
        other => plank_protocol::text::style_from_nbt(other)
            .ok()
            .map(NumberFormat::Styled),
    }
}

/// The saved form of a number format, dispatched on `type` like the official codec writes.
fn write_format(format: &NumberFormat) -> plank_nbt::Tag {
    use plank_nbt::Tag;
    match format {
        NumberFormat::Blank => {
            Tag::Compound(plank_nbt::Compound::new().with("type", "minecraft:blank"))
        }
        NumberFormat::Styled(style) => {
            let Tag::Compound(mut compound) = plank_protocol::text::style_to_nbt(style) else {
                return Tag::Compound(plank_nbt::Compound::new().with("type", "minecraft:styled"));
            };
            compound.insert("type", Tag::String("minecraft:styled".to_owned()));
            Tag::Compound(compound)
        }
        NumberFormat::Fixed(text) => Tag::Compound(
            plank_nbt::Compound::new()
                .with("type", "minecraft:fixed")
                .with("value", to_nbt(text)),
        ),
    }
}

// =============================================================================================
// The server's board
// =============================================================================================

/// What a statistic award does to a scoreboard entry (`ScoreAccess`): `awardStat` adds
/// the count, `resetStat` sets the entry to zero, a counter set writes the value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::game) enum StatScoreChange {
    /// `ScoreAccess.add(count)`.
    Add(i32),
    /// `ScoreAccess.set(value)` (a reset sets 0).
    Set(i32),
}

impl ServerState {
    /// The board, marked changed.
    pub(in crate::game) fn scoreboard_change(&mut self) -> &mut Scoreboard {
        self.scoreboard.change()
    }

    /// Copies the board's teams into every level's rules, so combat, targeting and collision
    /// see the current alliances, friendly fire, collision and visibility settings.
    /// A player whose team changed gets their waypoint connections
    /// recreated (Paper's remake on team change, so receivers see the new
    /// icon color).
    pub(in crate::game) fn sync_team_rules(&mut self) {
        let rules = plank_game::scoreboard::TeamRules::from_scoreboard(&self.scoreboard.board);
        for changes in self.all_block_changes_mut() {
            changes.context.teams = rules.clone();
        }
        let mut changed = Vec::new();
        for (connection, player) in &self.players {
            let new =
                self.scoreboard
                    .board
                    .player_team(player.name())
                    .map_or((None, None), |team| {
                        (
                            Some(team.name.clone()),
                            team.color.map(super::tracking::team_color_rgb),
                        )
                    });
            if self.tracking.team_state_of(player.name()) != new {
                changed.push(*connection);
            }
        }
        self.tracking.set_team_colors(&self.scoreboard.board);
        for connection in changed {
            self.tracking
                .refresh_waypoint(connection, &mut self.players);
        }
    }

    /// `ServerScoreboard.updatePlayerWaypoint`: remake the waypoint
    /// connections of the online player `name` (a team change recolors
    /// their icon), during the change itself.
    pub(in crate::game) fn refresh_waypoint_for_name(&mut self, name: &str) {
        let Some(connection) = self
            .players
            .values()
            .find(|player| player.name() == name)
            .map(Player::connection_id)
        else {
            return;
        };
        self.tracking.set_team_colors(&self.scoreboard.board);
        self.tracking
            .refresh_waypoint(connection, &mut self.players);
    }

    /// `ServerScoreboard.updateTeamWaypoints`: remake the waypoint
    /// connections of every online member of `team`.
    pub(in crate::game) fn refresh_team_waypoints(&mut self, team: &str) {
        let members: Vec<String> = self
            .scoreboard
            .board
            .team(team)
            .map_or_else(Vec::new, |team| team.players.iter().cloned().collect());
        for member in &members {
            self.refresh_waypoint_for_name(member);
        }
    }

    /// `ScoreHolder.getDisplayName` of the holder named `holder`, for the
    /// `displayAutoUpdate` writes that key scores by name: an online player's
    /// team-formatted display name, then a stored entity's by UUID; a name-only
    /// holder (a fake player, an offline name) has none.
    pub(in crate::game) fn holder_display_name(&mut self, holder: &str) -> Option<TextComponent> {
        if let Some(player) = self.players.values().find(|player| player.name() == holder) {
            let mut display = super::chat::display_name(player.name(), player.uuid());
            if let Some(team) = team_for_holder(&self.scoreboard.board, holder) {
                display = apply_team_format(&display, TextComponent::text(player.name()), &team);
            }
            return Some(display);
        }
        let uuid = uuid::Uuid::parse_str(holder).ok()?;
        self.command_entities()
            .into_iter()
            .find(|entity| entity.uuid == uuid)
            .map(|entity| entity.display_name)
    }

    /// The scoreboard half of a statistic award (`ServerPlayer.awardStat` /
    /// `resetStat`): `change` is applied to the holder's entry in every objective whose
    /// criteria is this statistic, and the new scores go out to everyone.
    pub(in crate::game) fn mirror_stat_score(
        &mut self,
        key: &plank_game::stat::StatKey,
        holder: &str,
        change: StatScoreChange,
    ) {
        let criteria = key.criteria_name();
        // `forAllObjectives` touches only the objectives with this criteria: with
        // none watching, no score changes and the board stays clean (a plain
        // visit must not write an empty `scoreboard.dat`).
        let names: Vec<String> = self
            .scoreboard
            .board
            .objective_names()
            .filter(|name| {
                self.scoreboard
                    .board
                    .objective(name)
                    .is_some_and(|objective| objective.criteria == criteria)
            })
            .map(str::to_owned)
            .collect();
        if names.is_empty() {
            return;
        }
        let display = self.holder_display_name(holder);
        let mut packets = Vec::new();
        {
            let board = self.scoreboard_change();
            for name in names {
                let value = match change {
                    StatScoreChange::Add(amount) => board.add_score(&name, holder, amount),
                    StatScoreChange::Set(value) => board.set_score(&name, holder, value),
                };
                if value.is_some() {
                    let auto_update = board
                        .objective(&name)
                        .is_some_and(|objective| objective.display_auto_update);
                    if let Some(score) = board.score_mut(&name, holder) {
                        auto_update_score_display(score, auto_update, display.as_ref());
                        packets.push(score_packet(holder, &name, score));
                    }
                }
            }
        }
        for packet in &packets {
            self.broadcast_score(packet);
        }
    }

    /// Adds `amount` (wrapping, like Java's int) to `holder`'s score in every objective with
    /// criterion `criteria`, broadcasting the new scores (`Scoreboard.forAllObjectives` with
    /// `ScoreAccess.add`); the death and kill counts and the team-kill criteria.
    pub(in crate::game) fn add_criteria_score(
        &mut self,
        criteria: &str,
        holder: &str,
        amount: i32,
    ) {
        let names: Vec<String> = self
            .scoreboard
            .board
            .objective_names()
            .filter(|name| {
                self.scoreboard
                    .board
                    .objective(name)
                    .is_some_and(|objective| objective.criteria == criteria)
            })
            .map(str::to_owned)
            .collect();
        if names.is_empty() {
            return;
        }
        let display = self.holder_display_name(holder);
        let mut packets = Vec::new();
        {
            let board = self.scoreboard_change();
            for name in names {
                let auto_update = board
                    .objective(&name)
                    .is_some_and(|objective| objective.display_auto_update);
                if let Some(score) = board.score_mut(&name, holder) {
                    auto_update_score_display(score, auto_update, display.as_ref());
                    score.value = score.value.wrapping_add(amount);
                    packets.push(score_packet(holder, &name, score));
                }
            }
        }
        for packet in &packets {
            self.broadcast_score(packet);
        }
    }

    /// Increments `holder`'s score in every objective with criterion `criteria` by one.
    pub(in crate::game) fn increment_criteria_score(&mut self, criteria: &str, holder: &str) {
        self.add_criteria_score(criteria, holder, 1);
    }

    /// The per-tick criteria of one player (`ServerPlayer`'s recorded health+absorption,
    /// food, air, armor, total experience and level, each `Mth.ceil`ed): objectives with
    /// those criteria are set to the current values, broadcasting only changes. Like
    /// `doTick`, each value is compared with the player's recorded one, so a value that did
    /// not change writes nothing (an objective added later waits for a change).
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_precision_loss,
        clippy::float_cmp,
        reason = "Mth.ceil narrows the float values to ints; vanilla compares the floats exactly"
    )]
    pub(in crate::game) fn update_player_criteria(
        &mut self,
        connection: plank_ports::ConnectionId,
    ) {
        let Some(player) = self.players.get_mut(&connection) else {
            return;
        };
        let name = player.name().to_owned();
        let ceil = |value: f32| value.ceil() as i32;
        let (health, food, air, armor, experience, level) = {
            let living = player.living();
            // `getArmorValue` is `Mth.floor` of the attribute, and `doTick` scores
            // `Mth.ceil` of that int: a fractional armor attribute rounds down.
            let armor = living
                .attributes
                .value(plank_game::attribute::definitions::names::ARMOR);
            (
                living.health + living.absorption,
                living.food.food_level,
                living.air,
                armor.floor() as i32,
                living.experience.total,
                living.experience.level,
            )
        };
        let recorded = player.recorded_criteria_mut();
        let health_changed = recorded.health != Some(health);
        if health_changed {
            recorded.health = Some(health);
        }
        let food_changed = recorded.food != Some(food);
        if food_changed {
            recorded.food = Some(food);
        }
        let air_changed = recorded.air != Some(air);
        if air_changed {
            recorded.air = Some(air);
        }
        let armor_changed = recorded.armor != Some(armor);
        if armor_changed {
            recorded.armor = Some(armor);
        }
        let experience_changed = recorded.experience != Some(experience);
        if experience_changed {
            recorded.experience = Some(experience);
        }
        let level_changed = recorded.level != Some(level);
        if level_changed {
            recorded.level = Some(level);
        }
        let values = [
            ("health", ceil(health), health_changed),
            ("food", food, food_changed),
            ("air", air, air_changed),
            ("armor", armor, armor_changed),
            ("xp", experience, experience_changed),
            ("level", level, level_changed),
        ];
        let display = self.holder_display_name(&name);
        let mut updates: Vec<(String, i32)> = Vec::new();
        {
            let board = &self.scoreboard.board;
            for (criteria, value, value_changed) in values {
                for objective in board
                    .objective_names()
                    .filter(|n| board.objective(n).is_some_and(|o| o.criteria == criteria))
                {
                    let entry = board.objective(objective);
                    let score = board.score(objective, &name);
                    let changed = value_changed && score.is_none_or(|s| s.value != value)
                        || entry.is_some_and(|o| o.display_auto_update)
                            && score.is_some_and(|s| {
                                display.is_some() && s.display_name.as_ref() != display.as_ref()
                            });
                    if changed {
                        updates.push((objective.to_owned(), value));
                    }
                }
            }
        }
        if updates.is_empty() {
            return;
        }
        let mut packets = Vec::new();
        {
            let board = self.scoreboard_change();
            for (objective, value) in updates {
                let auto_update = board
                    .objective(&objective)
                    .is_some_and(|o| o.display_auto_update);
                if let Some(score) = board.score_mut(&objective, &name) {
                    auto_update_score_display(score, auto_update, display.as_ref());
                    score.value = value;
                    packets.push(score_packet(&name, &objective, score));
                }
            }
        }
        for packet in &packets {
            self.broadcast_score(packet);
        }
    }

    /// Whether `objective` is tracked (shown in a display slot); only tracked objectives'
    /// changes are broadcast (`ServerScoreboard.trackedObjectives`).
    pub(in crate::game) fn objective_is_tracked(&self, objective: &str) -> bool {
        objective_is_tracked(&self.scoreboard.board, objective)
    }

    /// Whether any objective is tracked.
    pub(in crate::game) fn any_objective_tracked(&self) -> bool {
        DisplaySlot::all().any(|slot| self.scoreboard.board.display(slot).is_some())
    }

    /// Broadcasts a score change, but only for a tracked objective (`onScoreChanged`).
    pub(in crate::game) fn broadcast_score(&mut self, packet: &SetScore) {
        if self.objective_is_tracked(&packet.objective) {
            self.broadcast_scoreboard(packet);
        }
    }

    /// Broadcasts an objective change, but only for a tracked objective
    /// (`onObjectiveChanged`).
    pub(in crate::game) fn broadcast_objective_change(&mut self, objective: &Objective) {
        if self.objective_is_tracked(&objective.name) {
            self.broadcast_scoreboard(&set_objective_change(objective));
        }
    }

    /// `ServerScoreboard.startTrackingObjective`: the objective's add packet, its display
    /// packets and every score it holds, to every player.
    pub(in crate::game) fn start_tracking_objective(&mut self, name: &str) {
        let Some(objective) = self.scoreboard.board.objective(name).cloned() else {
            return;
        };
        self.broadcast_scoreboard(&set_objective_add(&objective));
        let slots: Vec<DisplaySlot> = DisplaySlot::all()
            .filter(|slot| self.scoreboard.board.display(*slot) == Some(name))
            .collect();
        for slot in slots {
            self.broadcast_scoreboard(&SetDisplayObjective {
                slot: packet_slot(slot),
                objective: name.to_owned(),
            });
        }
        let holders: Vec<String> = self
            .scoreboard
            .board
            .score_holders(name)
            .map(str::to_owned)
            .collect();
        for holder in holders {
            if let Some(score) = self.scoreboard.board.score(name, &holder) {
                let packet = score_packet(&holder, name, score);
                self.broadcast_scoreboard(&packet);
            }
        }
    }

    /// `ServerScoreboard.stopTrackingObjective`: the objective's remove packet and the
    /// display packets of the slots still showing it (none after its slots were cleared).
    pub(in crate::game) fn stop_tracking_objective(&mut self, name: &str) {
        self.broadcast_scoreboard(&set_objective_remove(name));
        let slots: Vec<DisplaySlot> = DisplaySlot::all()
            .filter(|slot| self.scoreboard.board.display(*slot) == Some(name))
            .collect();
        for slot in slots {
            self.broadcast_scoreboard(&SetDisplayObjective {
                slot: packet_slot(slot),
                objective: name.to_owned(),
            });
        }
    }

    /// Sends a scoreboard packet to every player of every level.
    pub(in crate::game) fn broadcast_scoreboard<
        P: plank_protocol::Packet + plank_protocol::Encode,
    >(
        &mut self,
        packet: &P,
    ) {
        self.send_to_everyone_if(packet, |_| true);
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "test data")]
mod tests {
    use super::*;
    use plank_game::scoreboard::Objective;

    #[test]
    fn score_packets_carry_the_display_name_and_number_format() {
        use plank_game::scoreboard::Score;
        let score = Score {
            value: 7,
            display_name: Some(TextComponent::text("Seven")),
            number_format: Some(NumberFormat::Blank),
            ..Score::default()
        };
        let packet = score_packet("Alex", "points", &score);
        assert_eq!(packet.owner, "Alex");
        assert_eq!(packet.objective, "points");
        assert_eq!(packet.value.0, 7);
        assert_eq!(packet.display_name, Some(TextComponent::text("Seven")));
        assert!(packet.number_format.is_some());
    }

    #[test]
    fn the_board_round_trips_through_its_document() {
        let mut board = Scoreboard::new();
        board.add_objective(Objective {
            name: "points".to_owned(),
            criteria: "dummy".to_owned(),
            display_name: TextComponent::text("Points"),
            render_type: RenderType::Hearts,
            display_auto_update: false,
            number_format: Some(NumberFormat::Fixed(TextComponent::text("many"))),
        });
        board.set_score("points", "Alex", 5);
        board.set_display(DisplaySlot::Sidebar, Some("points".to_owned()));
        board.set_display(DisplaySlot::Team(TeamColor::Red), Some("points".to_owned()));
        let mut team = Team::new("red");
        team.friendly_fire = false;
        team.collision_rule = CollisionRule::Never;
        team.nametag_visibility = Visibility::HideForOwnTeam;
        team.players.insert("Alex".to_owned());
        board.add_team(team);

        let data = write_board(&board);
        assert_eq!(read_board(&data), board);
        assert_eq!(read_board(&plank_nbt::Compound::new()), Scoreboard::new());
    }

    #[test]
    fn an_empty_board_writes_no_collection() {
        assert_eq!(write_board(&Scoreboard::new()), plank_nbt::Compound::new());
    }

    /// A scoreboard.dat document in the shape the official server writes.
    fn vanilla_document() -> plank_nbt::Compound {
        use plank_nbt::{Compound, Tag};

        let text = |s: &str| Tag::String(s.to_owned());
        let component = |s: &str| Tag::Compound(Compound::new().with("text", s));
        let objectives = Tag::List(vec![Tag::Compound(
            Compound::new()
                .with("Name", "points")
                .with("CriteriaName", "dummy")
                .with("DisplayName", component("Points"))
                .with("RenderType", "hearts")
                .with("display_auto_update", true)
                .with(
                    "format",
                    Tag::Compound(
                        Compound::new()
                            .with("type", "minecraft:fixed")
                            .with("value", component("pts")),
                    ),
                ),
        )]);
        let scores = Tag::List(vec![
            Tag::Compound(
                Compound::new()
                    .with("Name", "Alex")
                    .with("Objective", "points")
                    .with("Score", 5)
                    .with("Locked", false)
                    .with("display", component("Al"))
                    .with(
                        "format",
                        Tag::Compound(
                            Compound::new()
                                .with("type", "minecraft:styled")
                                .with("color", "gold"),
                        ),
                    ),
            ),
            Tag::Compound(
                Compound::new()
                    .with("Name", "Bravo")
                    .with("Objective", "points")
                    .with("Score", 2),
            ),
        ]);
        let slots = Compound::new()
            .with("sidebar", "points")
            .with("sidebar.team.red", "points");
        let teams = Tag::List(vec![Tag::Compound(
            Compound::new()
                .with("Name", "red")
                .with("DisplayName", component("Reds"))
                .with("TeamColor", "red")
                .with("AllowFriendlyFire", false)
                .with("MemberNamePrefix", component("[R] "))
                .with("MemberNameSuffix", component("!"))
                .with("NameTagVisibility", "hideForOtherTeams")
                .with("DeathMessageVisibility", "always")
                .with("CollisionRule", "never")
                .with("Players", Tag::List(vec![text("Alex")])),
        )]);
        Compound::new()
            .with("Objectives", objectives)
            .with("PlayerScores", scores)
            .with("DisplaySlots", Tag::Compound(slots))
            .with("Teams", teams)
    }

    #[test]
    fn a_vanilla_shaped_document_reads_and_writes_with_vanilla_names() {
        use plank_nbt::Tag;

        let data = vanilla_document();
        let board = read_board(&data);
        let objective = board.objective("points").unwrap();
        assert_eq!(objective.render_type, RenderType::Hearts);
        assert!(objective.display_auto_update);
        assert_eq!(
            objective.number_format,
            Some(NumberFormat::Fixed(TextComponent::text("pts")))
        );
        let alex = board.score("points", "Alex").unwrap();
        assert_eq!(alex.value, 5);
        assert!(!alex.locked);
        assert_eq!(alex.display_name, Some(TextComponent::text("Al")));
        assert!(matches!(alex.number_format, Some(NumberFormat::Styled(_))));
        let bravo = board.score("points", "Bravo").unwrap();
        assert!(!bravo.locked, "an absent Locked decodes to false");
        assert_eq!(board.display(DisplaySlot::Sidebar), Some("points"));
        assert_eq!(
            board.display(DisplaySlot::Team(TeamColor::Red)),
            Some("points")
        );
        let team = board.team("red").unwrap();
        assert_eq!(team.color, Some(TeamColor::Red));
        assert!(!team.friendly_fire);
        assert!(
            team.see_friendly_invisibles,
            "an absent SeeFriendlyInvisibles defaults to true"
        );
        assert_eq!(team.prefix, TextComponent::text("[R] "));
        assert_eq!(team.suffix, TextComponent::text("!"));
        assert_eq!(team.collision_rule, CollisionRule::Never);
        assert!(team.players.contains("Alex"));

        // Writing the board back uses the same names and round-trips.
        let written = write_board(&board);
        let written_teams = written.list("Teams").unwrap();
        let Tag::Compound(written_team) = &written_teams[0] else {
            panic!("team compound");
        };
        for legacy in ["Color", "Prefix", "Suffix", "FriendlyFire"] {
            assert!(
                !written_team.contains_key(legacy),
                "legacy key {legacy} written"
            );
        }
        assert!(written_team.contains_key("TeamColor"));
        assert!(written_team.contains_key("AllowFriendlyFire"));
        assert!(written_team.contains_key("MemberNamePrefix"));
        let written_slots = written.compound("DisplaySlots").unwrap();
        assert!(written_slots.contains_key("sidebar.team.red"));
        assert!(!written_slots.contains_key("slot_15"));
        let written_scores = written.list("PlayerScores").unwrap();
        let Tag::Compound(written_score) = &written_scores[0] else {
            panic!("score compound");
        };
        assert!(
            !written_score.contains_key("Locked"),
            "the codec omits Locked at its false default"
        );
        assert!(written_score.contains_key("display"));
        assert!(written_score.contains_key("format"));
        assert_eq!(read_board(&written), board);
    }
}
