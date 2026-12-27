//! Whether one player may harm another.

use crate::combat::sweep::team_of;
use crate::entity::index::IndexEntry;
use crate::world::BlockWorld;

/// `ServerPlayer.canHarmPlayer`: the game rule `pvp` is on, and the two are not on one team
/// without friendly fire (`Player.canHarmPlayer`). `attacker` and `target` are players'
/// entity ids and may be the same one, which the rules treat like any other.
pub fn may_harm_player(world: &dyn BlockWorld, attacker: i32, target: i32) -> bool {
    let context = world.context_ref();
    context.rules.pvp
        && context.teams.can_hurt_ids(
            team_of(world, IndexEntry::Player(attacker)),
            team_of(world, IndexEntry::Player(target)),
        )
}

/// The settings the player-against-player rules are tested in.
#[cfg(test)]
pub(crate) mod settings {
    use crate::scoreboard::{Scoreboard, Team, TeamRules};
    use crate::world::BlockWorld;
    use crate::world::memory::MemoryWorld;

    /// The teams of the two players.
    #[derive(Debug, Clone, Copy)]
    pub(crate) enum Teams {
        /// Neither has one.
        None,
        /// Both on one, with this friendly fire.
        Same(bool),
        /// Two teams, both without friendly fire.
        Other,
    }

    /// One setting and whether the first player may harm the second in it.
    #[derive(Debug, Clone, Copy)]
    pub(crate) struct Setting {
        pub name: &'static str,
        pub pvp: bool,
        pub teams: Teams,
        pub allowed: bool,
    }

    const fn setting(name: &'static str, pvp: bool, teams: Teams, allowed: bool) -> Setting {
        Setting {
            name,
            pvp,
            teams,
            allowed,
        }
    }

    pub(crate) const SETTINGS: [Setting; 6] = [
        setting("pvp off", false, Teams::None, false),
        setting("pvp on", true, Teams::None, true),
        setting("same team", true, Teams::Same(false), false),
        setting("same team, friendly fire", true, Teams::Same(true), true),
        setting("other teams", true, Teams::Other, true),
        setting("pvp off, friendly fire", false, Teams::Same(true), false),
    ];

    /// Puts `setting` into `world` and returns the team ids the two players' facts carry.
    pub(crate) fn arrange(world: &mut MemoryWorld, setting: Setting) -> (Option<u16>, Option<u16>) {
        let team = |name: &str, friendly_fire: bool, members: &[&str]| {
            let mut team = Team::new(name);
            team.friendly_fire = friendly_fire;
            team.players
                .extend(members.iter().map(|&member| member.to_owned()));
            team
        };
        let mut board = Scoreboard::new();
        match setting.teams {
            Teams::None => {}
            Teams::Same(friendly_fire) => {
                board.add_team(team("red", friendly_fire, &["a", "b"]));
            }
            Teams::Other => {
                board.add_team(team("red", false, &["a"]));
                board.add_team(team("blue", false, &["b"]));
            }
        }
        let rules = TeamRules::from_scoreboard(&board);
        let ids = (rules.member_id("a"), rules.member_id("b"));
        world.context().rules.pvp = setting.pvp;
        world.context().teams = rules;
        ids
    }
}
