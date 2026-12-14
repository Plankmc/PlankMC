//! Scoreboard and team packets of the play state: `set_objective`, `set_score`,
//! `reset_score`, `set_display_objective` and `set_player_team`.
//!
//! The layout follows vanilla's codecs: names are plain strings, the display slots and the
//! objective render types are enum ordinals, and the optional display name and number format
//! of a score are written as presence flags. A number format is dispatched by its
//! `number_format_type` registry id ([`number_format_type`]).

use plank_types::TextComponent;
use plank_types::text::Style;

use crate::ids::play::clientbound as cb;
use crate::text::{style_from_nbt, style_to_nbt};
use crate::types::{Nbt, VarInt};
use crate::{Decode, DecodeError, Encode, EncodeError, Packet};

/// The `number_format_type` registry ids (`NumberFormat.Type`).
pub mod number_format_type {
    /// No number (`BlankFormat`).
    pub const BLANK: i32 = 0;
    /// A style applied to the number (`StyledFormat`).
    pub const STYLED: i32 = 1;
    /// A fixed text (`FixedFormat`).
    pub const FIXED: i32 = 2;
}

/// The `set_objective` operation (`ClientboundSetObjectivePacket`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum ObjectiveMode {
    /// Create the objective (`ADD`).
    #[default]
    Add,
    /// Delete the objective (`REMOVE`).
    Remove,
    /// Change its display name, render type or number format (`CHANGE`).
    Change,
}

impl ObjectiveMode {
    /// The wire value.
    pub const fn ordinal(self) -> i32 {
        match self {
            Self::Add => 0,
            Self::Remove => 1,
            Self::Change => 2,
        }
    }
}

impl Encode for ObjectiveMode {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), EncodeError> {
        i8::try_from(self.ordinal()).unwrap_or_default().encode(out)
    }
}

impl Decode for ObjectiveMode {
    fn decode(input: &mut &[u8]) -> Result<Self, DecodeError> {
        match i8::decode(input)? {
            0 => Ok(Self::Add),
            1 => Ok(Self::Remove),
            2 => Ok(Self::Change),
            other => Err(DecodeError::InvalidValue {
                what: "objective mode",
                value: i64::from(other),
            }),
        }
    }
}

/// `ObjectiveCriteria.RenderType`, in wire order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum RenderType {
    /// The score as a number.
    #[default]
    Integer,
    /// The score as hearts.
    Hearts,
}

impl RenderType {
    /// The wire value.
    pub const fn ordinal(self) -> i32 {
        match self {
            Self::Integer => 0,
            Self::Hearts => 1,
        }
    }
}

impl Encode for RenderType {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), EncodeError> {
        VarInt(self.ordinal()).encode(out)
    }
}

impl Decode for RenderType {
    fn decode(input: &mut &[u8]) -> Result<Self, DecodeError> {
        match VarInt::decode(input)?.0 {
            0 => Ok(Self::Integer),
            1 => Ok(Self::Hearts),
            other => Err(DecodeError::InvalidValue {
                what: "render type",
                value: other.into(),
            }),
        }
    }
}

/// A scoreboard display slot (`DisplaySlot`), in wire order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum DisplaySlot {
    /// The tab list (`list`).
    #[default]
    List,
    /// The right sidebar (`sidebar`).
    Sidebar,
    /// Below the player name (`below_name`).
    BelowName,
    /// The sidebar for a team color (`sidebar.team.<color>`, 16 slots).
    Team(SidebarTeam),
}

/// A team-colored sidebar slot (`sidebar.team.<color>`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SidebarTeam {
    /// Black.
    Black,
    /// Dark blue.
    DarkBlue,
    /// Dark green.
    DarkGreen,
    /// Dark aqua.
    DarkAqua,
    /// Dark red.
    DarkRed,
    /// Dark purple.
    DarkPurple,
    /// Gold.
    Gold,
    /// Gray.
    Gray,
    /// Dark gray.
    DarkGray,
    /// Blue.
    Blue,
    /// Green.
    Green,
    /// Aqua.
    Aqua,
    /// Red.
    Red,
    /// Light purple.
    LightPurple,
    /// Yellow.
    Yellow,
    /// White.
    White,
}

impl SidebarTeam {
    /// Every team color, in wire order.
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

    /// The slot id (3 + the color index).
    pub const fn ordinal(self) -> i32 {
        match self {
            Self::Black => 3,
            Self::DarkBlue => 4,
            Self::DarkGreen => 5,
            Self::DarkAqua => 6,
            Self::DarkRed => 7,
            Self::DarkPurple => 8,
            Self::Gold => 9,
            Self::Gray => 10,
            Self::DarkGray => 11,
            Self::Blue => 12,
            Self::Green => 13,
            Self::Aqua => 14,
            Self::Red => 15,
            Self::LightPurple => 16,
            Self::Yellow => 17,
            Self::White => 18,
        }
    }
}

impl DisplaySlot {
    /// The wire value (the `DisplaySlot` ordinal).
    pub const fn ordinal(self) -> i32 {
        match self {
            Self::List => 0,
            Self::Sidebar => 1,
            Self::BelowName => 2,
            Self::Team(team) => team.ordinal(),
        }
    }
}

impl Encode for DisplaySlot {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), EncodeError> {
        VarInt(self.ordinal()).encode(out)
    }
}

impl Decode for DisplaySlot {
    fn decode(input: &mut &[u8]) -> Result<Self, DecodeError> {
        match VarInt::decode(input)?.0 {
            0 => Ok(Self::List),
            1 => Ok(Self::Sidebar),
            2 => Ok(Self::BelowName),
            other @ 3..=18 => SidebarTeam::ALL
                .get(usize::try_from(other - 3).unwrap_or(0))
                .copied()
                .map(Self::Team)
                .ok_or(DecodeError::InvalidValue {
                    what: "display slot",
                    value: other.into(),
                }),
            other => Err(DecodeError::InvalidValue {
                what: "display slot",
                value: other.into(),
            }),
        }
    }
}

/// A number format (`NumberFormat`): how a score is drawn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NumberFormat {
    /// Nothing (`BlankFormat`).
    Blank,
    /// The number with a style (`StyledFormat`).
    Styled(Style),
    /// A fixed text (`FixedFormat`).
    Fixed(TextComponent),
}

impl Encode for NumberFormat {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), EncodeError> {
        match self {
            Self::Blank => VarInt(number_format_type::BLANK).encode(out),
            Self::Styled(style) => {
                VarInt(number_format_type::STYLED).encode(out)?;
                Nbt(Some(style_to_nbt(style))).encode(out)
            }
            Self::Fixed(text) => {
                VarInt(number_format_type::FIXED).encode(out)?;
                text.encode(out)
            }
        }
    }
}

impl Decode for NumberFormat {
    fn decode(input: &mut &[u8]) -> Result<Self, DecodeError> {
        match VarInt::decode(input)?.0 {
            number_format_type::BLANK => Ok(Self::Blank),
            number_format_type::STYLED => Ok(Self::Styled(style_from_network(input)?)),
            number_format_type::FIXED => Ok(Self::Fixed(TextComponent::decode(input)?)),
            other => Err(DecodeError::InvalidValue {
                what: "number format type",
                value: other.into(),
            }),
        }
    }
}

fn style_from_network(input: &mut &[u8]) -> Result<Style, DecodeError> {
    let tag = Nbt::decode(input)?.0.ok_or(DecodeError::InvalidValue {
        what: "number format style",
        value: 0,
    })?;
    style_from_nbt(&tag)
}

/// `minecraft:set_objective`.
///
/// The fields after the mode are not optionals on the wire: vanilla writes the display name and
/// render type only when the mode is add or change, and the number format as a presence flag
/// inside that branch.
#[derive(Debug, Clone, PartialEq, Eq, Packet)]
#[packet(id = cb::SET_OBJECTIVE)]
pub struct SetObjective {
    /// The objective name.
    pub name: String,
    /// What the packet does.
    pub mode: ObjectiveMode,
    /// The display name (add and change; an empty text when absent).
    pub display_name: Option<TextComponent>,
    /// How scores are drawn (add and change; integer when absent).
    pub render_type: Option<RenderType>,
    /// The default number format (add and change); `None` is vanilla's absent format.
    pub number_format: Option<NumberFormat>,
}

impl Encode for SetObjective {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), EncodeError> {
        self.name.encode(out)?;
        self.mode.encode(out)?;
        if matches!(self.mode, ObjectiveMode::Add | ObjectiveMode::Change) {
            self.display_name
                .clone()
                .unwrap_or_else(|| TextComponent::text(""))
                .encode(out)?;
            self.render_type.unwrap_or_default().encode(out)?;
            self.number_format.encode(out)?;
        }
        Ok(())
    }
}

impl Decode for SetObjective {
    fn decode(input: &mut &[u8]) -> Result<Self, DecodeError> {
        let name = String::decode(input)?;
        let mode = ObjectiveMode::decode(input)?;
        let (display_name, render_type, number_format) =
            if matches!(mode, ObjectiveMode::Add | ObjectiveMode::Change) {
                (
                    Some(TextComponent::decode(input)?),
                    Some(RenderType::decode(input)?),
                    Option::decode(input)?,
                )
            } else {
                (None, None, None)
            };
        Ok(Self {
            name,
            mode,
            display_name,
            render_type,
            number_format,
        })
    }
}

/// `minecraft:set_score`.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode, Packet)]
#[packet(id = cb::SET_SCORE)]
pub struct SetScore {
    /// The score holder (an entity name).
    pub owner: String,
    /// The objective name.
    pub objective: String,
    /// The score value.
    pub value: VarInt,
    /// An optional per-score display name.
    pub display_name: Option<TextComponent>,
    /// An optional per-score number format.
    pub number_format: Option<NumberFormat>,
}

/// `minecraft:reset_score`.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode, Packet)]
#[packet(id = cb::RESET_SCORE)]
pub struct ResetScore {
    /// The score holder.
    pub owner: String,
    /// The objective to reset, or every objective when absent.
    pub objective: Option<String>,
}

/// `minecraft:set_display_objective`.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode, Packet)]
#[packet(id = cb::SET_DISPLAY_OBJECTIVE)]
pub struct SetDisplayObjective {
    /// The slot.
    pub slot: DisplaySlot,
    /// The objective shown there.
    pub objective: String,
}

/// The `set_player_team` operation (`ClientboundSetPlayerTeamPacket`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum TeamMode {
    /// Create the team (`ADD`).
    #[default]
    Add,
    /// Delete the team (`REMOVE`).
    Remove,
    /// Change its parameters (`CHANGE`).
    Change,
    /// Add players (`JOIN`).
    Join,
    /// Remove players (`LEAVE`).
    Leave,
}

impl TeamMode {
    /// The wire value.
    pub const fn ordinal(self) -> i32 {
        match self {
            Self::Add => 0,
            Self::Remove => 1,
            Self::Change => 2,
            Self::Join => 3,
            Self::Leave => 4,
        }
    }

    /// Whether the parameters are written.
    pub const fn has_parameters(self) -> bool {
        matches!(self, Self::Add | Self::Change)
    }

    /// Whether the player list is written.
    pub const fn has_players(self) -> bool {
        matches!(self, Self::Add | Self::Join | Self::Leave)
    }
}

impl Encode for TeamMode {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), EncodeError> {
        i8::try_from(self.ordinal()).unwrap_or_default().encode(out)
    }
}

impl Decode for TeamMode {
    fn decode(input: &mut &[u8]) -> Result<Self, DecodeError> {
        match i8::decode(input)? {
            0 => Ok(Self::Add),
            1 => Ok(Self::Remove),
            2 => Ok(Self::Change),
            3 => Ok(Self::Join),
            4 => Ok(Self::Leave),
            other => Err(DecodeError::InvalidValue {
                what: "team mode",
                value: i64::from(other),
            }),
        }
    }
}

/// The parameters of a team (`ClientboundSetPlayerTeamPacket.Parameters`).
///
/// The wire order is display name, prefix, suffix, name-tag visibility id, collision-rule id,
/// optional color and the options byte (bit 0 friendly fire, bit 1 see friendly invisibles).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TeamParameters {
    /// The display name.
    pub display_name: TextComponent,
    /// Friendly fire is allowed.
    pub friendly_fire: bool,
    /// Allies are shown even when invisible.
    pub see_friendly_invisibles: bool,
    /// The name tag visibility rule (`always`, `hideForOtherTeams`, `hideForOwnTeam`, `never`).
    pub nametag_visibility: String,
    /// The collision rule (`always`, `pushOtherTeams`, `pushOwnTeam`, `never`).
    pub collision_rule: String,
    /// The team color id, if the team has one.
    pub color: Option<VarInt>,
    /// The prefix shown before player names.
    pub prefix: TextComponent,
    /// The suffix shown after player names.
    pub suffix: TextComponent,
}

/// Wire id of a name-tag visibility rule (`Team.Visibility`).
fn visibility_id(name: &str) -> i32 {
    match name {
        "never" => 1,
        "hideForOtherTeams" => 2,
        "hideForOwnTeam" => 3,
        _ => 0,
    }
}

/// The name of a wire visibility id (unknown ids are `always`, like vanilla's id map).
fn visibility_name(id: i32) -> &'static str {
    match id {
        1 => "never",
        2 => "hideForOtherTeams",
        3 => "hideForOwnTeam",
        _ => "always",
    }
}

/// Wire id of a collision rule (`Team.CollisionRule`).
fn collision_id(name: &str) -> i32 {
    match name {
        "never" => 1,
        "pushOtherTeams" => 2,
        "pushOwnTeam" => 3,
        _ => 0,
    }
}

/// The name of a wire collision-rule id (unknown ids are `always`).
fn collision_name(id: i32) -> &'static str {
    match id {
        1 => "never",
        2 => "pushOtherTeams",
        3 => "pushOwnTeam",
        _ => "always",
    }
}

impl Encode for TeamParameters {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), EncodeError> {
        self.display_name.encode(out)?;
        self.prefix.encode(out)?;
        self.suffix.encode(out)?;
        VarInt(visibility_id(&self.nametag_visibility)).encode(out)?;
        VarInt(collision_id(&self.collision_rule)).encode(out)?;
        self.color.encode(out)?;
        let mut flags = 0u8;
        if self.friendly_fire {
            flags |= 1;
        }
        if self.see_friendly_invisibles {
            flags |= 2;
        }
        flags.encode(out)
    }
}

impl Decode for TeamParameters {
    fn decode(input: &mut &[u8]) -> Result<Self, DecodeError> {
        let display_name = TextComponent::decode(input)?;
        let prefix = TextComponent::decode(input)?;
        let suffix = TextComponent::decode(input)?;
        let nametag_visibility = visibility_name(VarInt::decode(input)?.0).to_owned();
        let collision_rule = collision_name(VarInt::decode(input)?.0).to_owned();
        let color = Option::<VarInt>::decode(input)?;
        let flags = u8::decode(input)?;
        Ok(Self {
            display_name,
            friendly_fire: flags & 1 != 0,
            see_friendly_invisibles: flags & 2 != 0,
            nametag_visibility,
            collision_rule,
            color,
            prefix,
            suffix,
        })
    }
}

/// `minecraft:set_player_team`.
///
/// The parameters and the player list are flag-gated by the mode, not optionals with a presence
/// byte: parameters follow for create and change, the player list for create, join and leave.
#[derive(Debug, Clone, PartialEq, Eq, Packet)]
#[packet(id = cb::SET_PLAYER_TEAM)]
pub struct SetPlayerTeam {
    /// The team name.
    pub team: String,
    /// What the packet does.
    pub mode: TeamMode,
    /// The team parameters (create and change).
    pub parameters: Option<TeamParameters>,
    /// The players added or removed (create, join and leave).
    pub players: Option<Vec<String>>,
}

impl Encode for SetPlayerTeam {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), EncodeError> {
        self.team.encode(out)?;
        self.mode.encode(out)?;
        if self.mode.has_parameters() {
            self.parameters
                .as_ref()
                .ok_or(EncodeError::InvalidValue("team parameters missing"))?
                .encode(out)?;
        }
        if self.mode.has_players() {
            self.players.as_deref().unwrap_or_default().encode(out)?;
        }
        Ok(())
    }
}

impl Decode for SetPlayerTeam {
    fn decode(input: &mut &[u8]) -> Result<Self, DecodeError> {
        let team = String::decode(input)?;
        let mode = TeamMode::decode(input)?;
        let parameters = if mode.has_parameters() {
            Some(TeamParameters::decode(input)?)
        } else {
            None
        };
        let players = if mode.has_players() {
            Some(Vec::<String>::decode(input)?)
        } else {
            None
        };
        Ok(Self {
            team,
            mode,
            parameters,
            players,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{decode_exact, encode_packet};
    use plank_types::text::TextColor;

    #[test]
    fn display_slots_are_in_wire_order() {
        assert_eq!(DisplaySlot::List.ordinal(), 0);
        assert_eq!(DisplaySlot::Sidebar.ordinal(), 1);
        assert_eq!(DisplaySlot::BelowName.ordinal(), 2);
        for (index, team) in SidebarTeam::ALL.into_iter().enumerate() {
            assert_eq!(team.ordinal(), i32::try_from(index).unwrap() + 3);
            let slot = DisplaySlot::Team(team);
            let bytes = {
                let mut out = Vec::new();
                slot.encode(&mut out).unwrap();
                out
            };
            assert_eq!(decode_exact::<DisplaySlot>(&bytes).unwrap(), slot);
        }
        assert!(decode_exact::<DisplaySlot>(&[19]).is_err());
    }

    #[test]
    fn objective_layout() {
        let packet = SetObjective {
            name: "obj".into(),
            mode: ObjectiveMode::Add,
            display_name: Some(TextComponent::text("Obj")),
            render_type: Some(RenderType::Hearts),
            number_format: None,
        };
        let bytes = encode_packet(&packet).unwrap();
        let mut expected = vec![u8::try_from(cb::SET_OBJECTIVE).unwrap(), 3];
        expected.extend_from_slice(b"obj");
        // Mode 0, then the display name (no presence byte), the render type (hearts) and the
        // optional number format (absent).
        expected.extend_from_slice(&[0, 8, 0, 3, b'O', b'b', b'j', 1, 0]);
        assert_eq!(bytes, expected);
        assert_eq!(decode_exact::<SetObjective>(&bytes[1..]).unwrap(), packet);

        // Remove carries only the name and the mode.
        let remove = SetObjective {
            name: "obj".into(),
            mode: ObjectiveMode::Remove,
            display_name: None,
            render_type: None,
            number_format: None,
        };
        let bytes = encode_packet(&remove).unwrap();
        assert_eq!(
            bytes,
            [
                u8::try_from(cb::SET_OBJECTIVE).unwrap(),
                3,
                b'o',
                b'b',
                b'j',
                1
            ]
        );
        assert_eq!(decode_exact::<SetObjective>(&bytes[1..]).unwrap(), remove);
    }

    #[test]
    fn objective_remove_writes_nothing_after_the_mode() {
        let packet = SetObjective {
            name: "obj".into(),
            mode: ObjectiveMode::Remove,
            display_name: None,
            render_type: None,
            number_format: None,
        };
        let bytes = encode_packet(&packet).unwrap();
        assert_eq!(
            bytes,
            [
                u8::try_from(cb::SET_OBJECTIVE).unwrap(),
                3,
                b'o',
                b'b',
                b'j',
                1
            ]
        );
        assert_eq!(decode_exact::<SetObjective>(&bytes[1..]).unwrap(), packet);
    }

    #[test]
    fn score_layout_and_round_trip() {
        let packet = SetScore {
            owner: "Alex".into(),
            objective: "obj".into(),
            value: VarInt(7),
            display_name: Some(TextComponent::text("Seven")),
            number_format: Some(NumberFormat::Blank),
        };
        let bytes = encode_packet(&packet).unwrap();
        assert_eq!(decode_exact::<SetScore>(&bytes[1..]).unwrap(), packet);
        let reset = ResetScore {
            owner: "Alex".into(),
            objective: None,
        };
        let bytes = encode_packet(&reset).unwrap();
        assert_eq!(
            bytes,
            [
                u8::try_from(cb::RESET_SCORE).unwrap(),
                4,
                b'A',
                b'l',
                b'e',
                b'x',
                0
            ]
        );
        assert_eq!(decode_exact::<ResetScore>(&bytes[1..]).unwrap(), reset);
    }

    #[test]
    fn display_objective_layout() {
        let packet = SetDisplayObjective {
            slot: DisplaySlot::Sidebar,
            objective: "obj".into(),
        };
        let bytes = encode_packet(&packet).unwrap();
        assert_eq!(
            bytes,
            [
                u8::try_from(cb::SET_DISPLAY_OBJECTIVE).unwrap(),
                1,
                3,
                b'o',
                b'b',
                b'j'
            ]
        );
        assert_eq!(
            decode_exact::<SetDisplayObjective>(&bytes[1..]).unwrap(),
            packet
        );
    }

    #[test]
    fn team_layouts_round_trip() {
        let parameters = TeamParameters {
            display_name: TextComponent::text("Red")
                .color(TextColor::Named(plank_types::text::NamedColor::Red)),
            friendly_fire: true,
            see_friendly_invisibles: false,
            nametag_visibility: "hideForOtherTeams".into(),
            collision_rule: "pushOwnTeam".into(),
            color: Some(VarInt(12)),
            prefix: TextComponent::text("["),
            suffix: TextComponent::text("]"),
        };
        for packet in [
            SetPlayerTeam {
                team: "red".into(),
                mode: TeamMode::Add,
                parameters: Some(parameters.clone()),
                players: Some(vec!["Alex".into()]),
            },
            SetPlayerTeam {
                team: "red".into(),
                mode: TeamMode::Change,
                parameters: Some(parameters),
                players: None,
            },
            SetPlayerTeam {
                team: "red".into(),
                mode: TeamMode::Join,
                parameters: None,
                players: Some(vec!["Alex".into(), "Steve".into()]),
            },
            SetPlayerTeam {
                team: "red".into(),
                mode: TeamMode::Leave,
                parameters: None,
                players: Some(vec!["Alex".into()]),
            },
            SetPlayerTeam {
                team: "red".into(),
                mode: TeamMode::Remove,
                parameters: None,
                players: None,
            },
        ] {
            let bytes = encode_packet(&packet).unwrap();
            assert_eq!(
                decode_exact::<SetPlayerTeam>(&bytes[1..]).unwrap(),
                packet,
                "{:?}",
                packet.mode
            );
        }
    }

    #[test]
    fn team_parameters_wire_order_and_mode_gates() {
        let parameters = TeamParameters {
            display_name: TextComponent::text("d"),
            friendly_fire: true,
            see_friendly_invisibles: true,
            nametag_visibility: "never".into(),
            collision_rule: "pushOtherTeams".into(),
            color: Some(VarInt(7)),
            prefix: TextComponent::text("p"),
            suffix: TextComponent::text("s"),
        };
        // display name, prefix, suffix, visibility id, collision id, optional color, options.
        let mut expected = vec![8, 0, 1, b'd', 8, 0, 1, b'p', 8, 0, 1, b's', 1, 2, 1, 7, 3];
        let mut out = Vec::new();
        parameters.encode(&mut out).unwrap();
        assert_eq!(out, expected);

        // Change: team, mode 2, then the parameters and no player list.
        let change = SetPlayerTeam {
            team: "t".into(),
            mode: TeamMode::Change,
            parameters: Some(parameters),
            players: None,
        };
        let bytes = encode_packet(&change).unwrap();
        let mut change_expected = vec![u8::try_from(cb::SET_PLAYER_TEAM).unwrap(), 1, b't', 2];
        change_expected.append(&mut expected);
        assert_eq!(bytes, change_expected);
        assert_eq!(decode_exact::<SetPlayerTeam>(&bytes[1..]).unwrap(), change);

        // Remove: only the team and the mode.
        let remove = SetPlayerTeam {
            team: "t".into(),
            mode: TeamMode::Remove,
            parameters: None,
            players: None,
        };
        let bytes = encode_packet(&remove).unwrap();
        assert_eq!(
            bytes,
            [u8::try_from(cb::SET_PLAYER_TEAM).unwrap(), 1, b't', 1]
        );
        assert_eq!(decode_exact::<SetPlayerTeam>(&bytes[1..]).unwrap(), remove);

        // Join: only the team, the mode and the player list.
        let join = SetPlayerTeam {
            team: "t".into(),
            mode: TeamMode::Join,
            parameters: None,
            players: Some(vec!["a".into()]),
        };
        let bytes = encode_packet(&join).unwrap();
        assert_eq!(
            bytes,
            [
                u8::try_from(cb::SET_PLAYER_TEAM).unwrap(),
                1,
                b't',
                3,
                1,
                1,
                b'a'
            ]
        );
        assert_eq!(decode_exact::<SetPlayerTeam>(&bytes[1..]).unwrap(), join);
    }

    #[test]
    fn number_formats_round_trip() {
        for format in [
            NumberFormat::Blank,
            NumberFormat::Fixed(TextComponent::text("many")),
            NumberFormat::Styled(Style {
                bold: Some(true),
                ..Style::default()
            }),
        ] {
            let mut out = Vec::new();
            format.encode(&mut out).unwrap();
            assert_eq!(decode_exact::<NumberFormat>(&out).unwrap(), format);
        }
    }
}
