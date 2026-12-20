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

use std::collections::BTreeSet;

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
    /// The trigger objectives players enabled for `/trigger`, as (player name, objective).
    pub enabled_triggers: BTreeSet<(String, String)>,
    /// Whether the board changed since the last save.
    dirty: bool,
}

impl Default for ScoreboardState {
    fn default() -> Self {
        Self {
            board: Scoreboard::new(),
            criteria: Criteria::vanilla(),
            enabled_triggers: BTreeSet::new(),
            dirty: false,
        }
    }
}

impl ScoreboardState {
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

    /// Sends the whole board to a joining player, in vanilla's order: objectives, scores,
    /// display slots, then teams.
    pub(crate) fn send_all(&self, player: &mut Player) {
        for objective in self
            .board
            .objective_names()
            .filter_map(|n| self.board.objective(n))
        {
            player.send(&set_objective_add(objective));
        }
        for objective in self.board.objective_names() {
            for holder in self.board.score_holders(objective) {
                if let Some(score) = self.board.score(objective, holder) {
                    player.send(&SetScore {
                        owner: holder.to_owned(),
                        objective: objective.to_owned(),
                        value: VarInt(score.value),
                        display_name: score.display_name.clone(),
                        number_format: score.number_format.as_ref().map(packet_format),
                    });
                }
            }
        }
        for slot in DisplaySlot::all() {
            if let Some(objective) = self.board.display(slot) {
                player.send(&SetDisplayObjective {
                    slot: packet_slot(slot),
                    objective: objective.to_owned(),
                });
            }
        }
        for team in self.board.team_names().filter_map(|n| self.board.team(n)) {
            player.send(&team_packet(team, TeamMode::Add));
        }
    }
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

/// The named colour of a team colour (wire order).
fn named_color(color: TeamColor) -> plank_types::text::NamedColor {
    plank_types::text::NamedColor::ALL[usize::from(color.ordinal())]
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

/// Reads a `scoreboard.dat` `data` compound. Anything that does not decode is skipped, as
/// vanilla's codecs do.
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
            number_format: entry.get("NumberFormat").and_then(read_format),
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
        score.display_name = entry.get("DisplayName").map(|tag| component(Some(tag)));
        score.number_format = entry.get("NumberFormat").and_then(read_format);
    }
    if let Some(slots) = data.compound("DisplaySlots") {
        for slot in DisplaySlot::all() {
            if let Some(objective) = slots.string(&format!("slot_{}", slot.ordinal())) {
                board.set_display(slot, Some(objective.to_owned()));
            }
        }
    }
    for entry in compounds(data, "Teams") {
        let Some(name) = entry.string("Name") else {
            continue;
        };
        let mut team = Team::new(name);
        team.display_name = component(entry.get("DisplayName"));
        team.prefix = component(entry.get("Prefix"));
        team.suffix = component(entry.get("Suffix"));
        team.color = entry.string("Color").and_then(TeamColor::parse);
        team.friendly_fire = entry.boolean("FriendlyFire").unwrap_or(true);
        team.see_friendly_invisibles = entry.boolean("SeeFriendlyInvisibles").unwrap_or(false);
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
    data.insert(
        "Objectives",
        Tag::List(
            board
                .objective_names()
                .filter_map(|name| board.objective(name))
                .map(|objective| {
                    Tag::Compound(
                        Compound::new()
                            .with("Name", objective.name.clone())
                            .with("CriteriaName", objective.criteria.clone())
                            .with("DisplayName", to_nbt(&objective.display_name))
                            .with("RenderType", objective.render_type.name())
                            .with("display_auto_update", objective.display_auto_update)
                            .with_optional(
                                "NumberFormat",
                                objective.number_format.as_ref().map(write_format),
                            ),
                    )
                })
                .collect(),
        ),
    );
    let mut scores = Vec::new();
    for objective in board.objective_names() {
        for holder in board.score_holders(objective) {
            let Some(score) = board.score(objective, holder) else {
                continue;
            };
            scores.push(Tag::Compound(
                Compound::new()
                    .with("Score", score.value)
                    .with("Name", holder.to_owned())
                    .with("Objective", objective.to_owned())
                    .with_optional("DisplayName", score.display_name.as_ref().map(to_nbt))
                    .with_optional(
                        "NumberFormat",
                        score.number_format.as_ref().map(write_format),
                    ),
            ));
        }
    }
    data.insert("PlayerScores", Tag::List(scores));
    let mut slots = Compound::new();
    for slot in DisplaySlot::all() {
        if let Some(objective) = board.display(slot) {
            slots.insert(format!("slot_{}", slot.ordinal()), objective.to_owned());
        }
    }
    data.insert("DisplaySlots", slots);
    data.insert(
        "Teams",
        Tag::List(
            board
                .team_names()
                .filter_map(|name| board.team(name))
                .map(|team| {
                    Tag::Compound(
                        Compound::new()
                            .with("Name", team.name.clone())
                            .with("DisplayName", to_nbt(&team.display_name))
                            .with("Prefix", to_nbt(&team.prefix))
                            .with("Suffix", to_nbt(&team.suffix))
                            .with("Color", team.color.map_or("reset", TeamColor::name))
                            .with("FriendlyFire", team.friendly_fire)
                            .with("SeeFriendlyInvisibles", team.see_friendly_invisibles)
                            .with("NameTagVisibility", team.nametag_visibility.name())
                            .with(
                                "DeathMessageVisibility",
                                team.death_message_visibility.name(),
                            )
                            .with("CollisionRule", team.collision_rule.name())
                            .with(
                                "Players",
                                Tag::List(
                                    team.players
                                        .iter()
                                        .map(|p| Tag::String(p.clone()))
                                        .collect(),
                                ),
                            ),
                    )
                })
                .collect(),
        ),
    );
    data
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

fn read_format(tag: &plank_nbt::Tag) -> Option<NumberFormat> {
    match tag {
        plank_nbt::Tag::String(_) => from_nbt(tag).ok().map(NumberFormat::Fixed),
        plank_nbt::Tag::Compound(compound) if compound.is_empty() => Some(NumberFormat::Blank),
        plank_nbt::Tag::Compound(compound) if compound.contains_key("text") => {
            from_nbt(tag).ok().map(NumberFormat::Fixed)
        }
        other => plank_protocol::text::style_from_nbt(other)
            .ok()
            .map(NumberFormat::Styled),
    }
}

fn write_format(format: &NumberFormat) -> plank_nbt::Tag {
    match format {
        NumberFormat::Blank => plank_nbt::Tag::Compound(plank_nbt::Compound::new()),
        NumberFormat::Styled(style) => plank_protocol::text::style_to_nbt(style),
        NumberFormat::Fixed(text) => to_nbt(text),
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
        let mut packets = Vec::new();
        {
            let board = self.scoreboard_change();
            let names: Vec<String> = board
                .objective_names()
                .filter(|name| {
                    board
                        .objective(name)
                        .is_some_and(|objective| objective.criteria == criteria)
                })
                .map(str::to_owned)
                .collect();
            for name in names {
                let value = match change {
                    StatScoreChange::Add(amount) => board.add_score(&name, holder, amount),
                    StatScoreChange::Set(value) => board.set_score(&name, holder, value),
                };
                if let Some(value) = value
                    && let Some(score) = board.score(&name, holder)
                {
                    packets.push(SetScore {
                        owner: holder.to_owned(),
                        objective: name,
                        value: VarInt(value),
                        display_name: score.display_name.clone(),
                        number_format: score.number_format.as_ref().map(packet_format),
                    });
                }
            }
        }
        for packet in &packets {
            self.broadcast_scoreboard(packet);
        }
    }

    /// Sends a scoreboard packet to every player.
    pub(in crate::game) fn broadcast_scoreboard<
        P: plank_protocol::Packet + plank_protocol::Encode,
    >(
        &mut self,
        packet: &P,
    ) {
        for player in self.players.values_mut() {
            player.send(packet);
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "test data")]
mod tests {
    use super::*;
    use plank_game::scoreboard::Objective;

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
}
