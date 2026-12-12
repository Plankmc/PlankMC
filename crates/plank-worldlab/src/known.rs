//! Known differences: categories listed in `docs/known-differences.md` are labelled "known"
//! instead of failing a comparison.
//!
//! The file gains a `## World lab` section with one table:
//!
//! ```markdown
//! | Scope | Category | Reason | Status |
//! |---|---|---|---|
//! | net | `chunk.only_left` | Paper sends more chunks (Moonrise loader) | To revisit (M3) |
//! ```
//!
//! `Scope` is `disk`, `net` or `*`; `Category` is a [`crate::diff::Category`] token in
//! backticks. Rows of other sections are ignored.
//!
//! Parsing is tolerant: the section ends at the next `#` or `##` heading; cells are trimmed
//! and backticks around the scope and category are dropped; the header row (recognized by
//! its `Scope` and `Category` cells, which also fix the column order) and the separator row
//! are skipped; `\|` is a literal pipe inside a cell; rows with too few cells are ignored.
//!
//! **Light pins (M8).** Three light differences are pinned here rather than in the document,
//! because they follow from the design and from how a run was set up (design §4, §5, D35,
//! D36):
//!
//! * [`LIGHT_TIMING`]: Plank sends an edit's `light_update` one tick after its block updates,
//!   Paper in the same tick before them (spike S6) or later when its light worker lags;
//! * [`LIGHT_BY_CONTENT`]: `light_update`s are compared by content (the light a client holds
//!   once every update is applied), never per packet or per tick;
//! * [`WRITE_TRUSTED_DEFAULT`]: with `[light] write-trusted` turned off (it is on by default
//!   since the M7+M8 close, D36) Plank's own Anvil worlds carry no trusted light, so their
//!   light reads as unknown on disk;
//!   [`KnownDifferences::for_light_trust`] adds the row for such runs and drops every
//!   `light.unknown` row for runs with `write-trusted` on.
//!
//! **Tick pin (M9).** [`STALE_LAVA`] is D23's one rule for the saved tick lists, which are
//! otherwise compared exactly (`ticks.block`, `ticks.fluid`): a `flowing_lava` tick left on a
//! cell that its own fluid tick raised and whose `onPlace` then converted it (to cobblestone,
//! obsidian or basalt) keeps the delay the level random drew, 30 or 120 (spike SP1). Only that
//! delay is excused: such an entry is counted as `ticks.fluid.stale_lava` instead of
//! `ticks.fluid` when everything else about it (type, position, priority, list position) is
//! equal. The category is known through the document's row when it has one, else through
//! the pin itself ([`KnownDifferences::lookup_or_pin`]). The document may name the rule either
//! by its own token (`ticks.fluid.stale_lava`) or by the list it applies to (`ticks.fluid`, the
//! D23 row): both rows only explain the stale-lava entries. A row for a whole tick list
//! (`ticks.block`, `ticks.fluid`) never makes that list's category known
//! ([`KnownDifferences::lookup`] skips them): every other difference in the lists fails.
//!
//! **Random-delay pin (M9b).** [`RANDOM_DELAY`] is D3's rule for the block ticks whose delay
//! the unseeded level random draws (fire and soul fire 30..39, coral 60..99, frosted ice
//! 60..120 and 20..40, the eyeblossom cascade 5..46): two entries of such a type at the same
//! position and priority whose saved delays differ are counted as `ticks.block.random_delay`
//! instead of `ticks.block` when both delays lie in `0..=` the type's longest delay (a saved
//! delay is what is left of the drawn one, and a re-scheduling tick such as fire's draws again
//! at another time on each side). A chunk's `block_ticks` list holding any such entry is
//! compared as a multiset (see [`crate::diff`]): different draws reorder the saved queue.
//! Known like the stale-lava rule: the document's row for the token or for `ticks.block`, else
//! the pin.
//!
//! **Entity pins (M10).** The world lab's entity scenarios (`worldlab entities`,
//! [`crate::entities`]) compare what unseeded randoms decide by window or statistically, and
//! count what the window excuses under its own category, known through the document's row
//! for the token or else through the pin: [`ANVIL_DAMAGE`] (`blocks.anvil_damage`, the chip
//! of a landing anvil), [`SCATTER`] (`entities.scatter`, item and TNT spawn motion),
//! [`RANDOM_COUNT`] (`entities.count.random`, explosion drops), [`CRATER`]
//! (`craters.ring.random`, crater rings within the statistical bound) and [`LIVING_TIMING`]
//! (`living.timing`, real-time sampling of a player's health and food). The categories beyond
//! the windows (`entities.count`, `entities.position`, `entities.data`, `entities.anvil_item`,
//! `craters.ring`, `living.health`, `living.food`) have no pin: they fail unless the document
//! lists them. (`entities.anvil_item` was pinned for a Plank bug the `drop` scenario found, a
//! broken falling anvil dropping the stage its landing chipped, fixed in the M10 W5 fix batch.)
//!
//! **Owner: WP-B** (this file and the `## World lab` section of the document); the light pins
//! belong to M8 W5-S, the tick pins to M9 W4-TL and M9b W4-TL.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::diff::Scope;
use crate::model::SavedTickEntry;

/// The heading of the section that holds the table.
pub const SECTION: &str = "World lab";

/// The `light.unknown` category token.
const LIGHT_UNKNOWN: &str = "light.unknown";

/// A built-in known difference (a row that does not come from the document).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pin {
    /// `disk`, `net` or `*`.
    pub scope: &'static str,
    /// Category token, or the name of the check it applies to.
    pub category: &'static str,
    /// Why it differs.
    pub reason: &'static str,
    /// Intentional / scheduled milestone.
    pub status: &'static str,
}

impl Pin {
    /// The pin as a table row.
    pub fn row(&self) -> KnownDifference {
        KnownDifference {
            scope: self.scope.to_owned(),
            category: self.category.to_owned(),
            reason: self.reason.to_owned(),
            status: self.status.to_owned(),
        }
    }
}

/// D36: Plank's computed light is saved untrusted when `[light] write-trusted` is turned off.
pub const WRITE_TRUSTED_DEFAULT: Pin = Pin {
    scope: "disk",
    category: LIGHT_UNKNOWN,
    reason: "`[light] write-trusted` is off (it is on by default, D36): Plank writes the light \
             it computed without `isLightOn` / `starlight.light_version`, so Paper relights \
             such chunks and their light reads as unknown",
    status: "By design for runs with write-trusted off (D36)",
};

/// Design §4: `light_update`s are compared by content.
pub const LIGHT_BY_CONTENT: Pin = Pin {
    scope: "net",
    category: "light_update.packets",
    reason: "`light_update`s are compared by content: the light a client holds once every \
             update is applied to its chunk packets. How many packets carry it and in which \
             tick differ, because Paper lights on worker threads (design §4, R2)",
    status: "By design (M8)",
};

/// When the `light_update`s of one edit arrived at a border player, relative to the block
/// updates of the same edit (the first packet of each kind in the edit's window).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LightTiming {
    /// The first `light_update` came before the first block update (Paper, spike S6).
    BeforeBlocks,
    /// The first `light_update` came after the first block update.
    AfterBlocks,
    /// `light_update`s but no block update (the edited chunk was not sent to the player).
    LightOnly,
    /// No `light_update` in the edit's window.
    NoLight,
}

impl LightTiming {
    /// A short name for reports.
    pub const fn name(self) -> &'static str {
        match self {
            Self::BeforeBlocks => "light before blocks",
            Self::AfterBlocks => "light after blocks",
            Self::LightOnly => "light only",
            Self::NoLight => "no light",
        }
    }
}

/// A pinned timing difference: which observations each side may show when they differ.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TimingPin {
    /// What Paper may show.
    pub paper: &'static [LightTiming],
    /// What Plank may show.
    pub plank: &'static [LightTiming],
    /// The row reported for it.
    pub pin: Pin,
}

impl TimingPin {
    /// Whether a step where Paper showed `paper` and Plank `plank` is fine: equal
    /// observations always are, different ones only as pinned.
    pub fn accepts(&self, paper: LightTiming, plank: LightTiming) -> bool {
        paper == plank || (self.paper.contains(&paper) && self.plank.contains(&plank))
    }
}

/// D35 / design §5 "Light timing": light follows block updates by exactly one tick in Plank.
pub const LIGHT_TIMING: TimingPin = TimingPin {
    paper: &[LightTiming::BeforeBlocks, LightTiming::AfterBlocks],
    plank: &[LightTiming::AfterBlocks],
    pin: Pin {
        scope: "net",
        category: "light_update.timing",
        reason: "Plank runs the light pass after the tick's block broadcast, so an edit's \
                 `light_update` follows its block updates by exactly one tick (D35); Paper sends \
                 it in the same tick before them (spike S6), or later when its light worker lags",
        status: "By design (M8 D35)",
    },
};

/// The `ticks.fluid.stale_lava` category token.
pub const STALE_LAVA_CATEGORY: &str = "ticks.fluid.stale_lava";

/// D23 (amended after spike SP1): which saved fluid tick may differ in its delay only.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StaleLavaRule {
    /// The tick type: `minecraft:flowing_lava`.
    pub fluid: &'static str,
    /// The delays the level random gives the stale tick.
    pub delays: &'static [i32],
    /// What `onPlace` converts a raised lava cell into (water at UP, N, S, W or E): the block
    /// names (any properties) the stale tick may sit on.
    pub blocks: &'static [&'static str],
    /// The row reported for it.
    pub pin: Pin,
}

impl StaleLavaRule {
    /// Whether the saved entries `paper` and `plank` at the same list position differ only in
    /// the excused delay: both of [`StaleLavaRule::fluid`], same position and priority,
    /// different delays both in [`StaleLavaRule::delays`], and on each side the block at the
    /// position (canonical state name) is a conversion product.
    pub fn excuses(
        &self,
        paper: &SavedTickEntry,
        plank: &SavedTickEntry,
        paper_block: Option<&str>,
        plank_block: Option<&str>,
    ) -> bool {
        let converted = |block: Option<&str>| {
            block.is_some_and(|block| {
                let name = block.split('[').next().unwrap_or(block);
                self.blocks.contains(&name)
            })
        };
        paper.id == self.fluid
            && plank.id == self.fluid
            && paper.pos == plank.pos
            && paper.priority == plank.priority
            && paper.delay != plank.delay
            && self.delays.contains(&paper.delay)
            && self.delays.contains(&plank.delay)
            && converted(paper_block)
            && converted(plank_block)
    }
}

/// D23: the stale `flowing_lava` tick's delay (30 or 120, spike SP1) is excused, nothing else.
pub const STALE_LAVA: StaleLavaRule = StaleLavaRule {
    fluid: "minecraft:flowing_lava",
    delays: &[30, 120],
    blocks: &[
        "minecraft:cobblestone",
        "minecraft:obsidian",
        "minecraft:basalt",
    ],
    pin: Pin {
        scope: "disk",
        category: STALE_LAVA_CATEGORY,
        reason: "A flowing-lava cell whose own fluid tick raised it and whose `onPlace` then \
                 converted it (water at UP, N, S, W or E) keeps the tick's schedule on the new \
                 block with a delay drawn from the level random, 30 or 120 (D23, spike SP1: \
                 Paper and vanilla draw differently too); type, position, priority and list \
                 position are still compared",
        status: "By design (M9 D23)",
    },
};

/// The `ticks.block.random_delay` category token.
pub const RANDOM_DELAY_CATEGORY: &str = "ticks.block.random_delay";

/// One random-delay tick type of D3 / D19: the blocks it is scheduled for and the delays the
/// level random draws for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DelayWindow {
    /// The tick types (block ids as saved).
    pub blocks: &'static [&'static str],
    /// The shortest delay drawn.
    pub min: i32,
    /// The longest delay drawn.
    pub max: i32,
    /// Where it comes from, for reports.
    pub what: &'static str,
}

/// D3: the saved delays of random-delay block ticks are compared by window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RandomDelayRule {
    /// The tick types and their windows.
    pub windows: &'static [DelayWindow],
    /// The row reported for it.
    pub pin: Pin,
}

impl RandomDelayRule {
    /// The window of the tick type `id`, if it is a random-delay type.
    pub fn window(&self, id: &str) -> Option<&DelayWindow> {
        self.windows.iter().find(|w| w.blocks.contains(&id))
    }

    /// Whether `id` is a random-delay tick type.
    pub fn applies_to(&self, id: &str) -> bool {
        self.window(id).is_some()
    }

    /// Whether the saved entries `paper` and `plank` differ only in an excused delay: the same
    /// random-delay type, position and priority, different delays both in `0..=max` of the
    /// type's window (what is left of a drawn delay at the save).
    pub fn excuses(&self, paper: &SavedTickEntry, plank: &SavedTickEntry) -> bool {
        let Some(window) = self.window(&paper.id) else {
            return false;
        };
        let fits = |delay: i32| (0..=window.max).contains(&delay);
        paper.id == plank.id
            && paper.pos == plank.pos
            && paper.priority == plank.priority
            && paper.delay != plank.delay
            && fits(paper.delay)
            && fits(plank.delay)
    }
}

/// D3 / D19's random-delay block ticks (the level random, unseeded on both servers).
pub const RANDOM_DELAY: RandomDelayRule = RandomDelayRule {
    windows: &[
        DelayWindow {
            blocks: &["minecraft:fire", "minecraft:soul_fire"],
            min: 30,
            max: 39,
            what: "fire: 30 + nextInt(10) on placement and again in each of its ticks",
        },
        DelayWindow {
            blocks: &[
                "minecraft:tube_coral_block",
                "minecraft:brain_coral_block",
                "minecraft:bubble_coral_block",
                "minecraft:fire_coral_block",
                "minecraft:horn_coral_block",
                "minecraft:tube_coral",
                "minecraft:brain_coral",
                "minecraft:bubble_coral",
                "minecraft:fire_coral",
                "minecraft:horn_coral",
                "minecraft:tube_coral_fan",
                "minecraft:brain_coral_fan",
                "minecraft:bubble_coral_fan",
                "minecraft:fire_coral_fan",
                "minecraft:horn_coral_fan",
                "minecraft:tube_coral_wall_fan",
                "minecraft:brain_coral_wall_fan",
                "minecraft:bubble_coral_wall_fan",
                "minecraft:fire_coral_wall_fan",
                "minecraft:horn_coral_wall_fan",
            ],
            min: 60,
            max: 99,
            what: "coral out of water: 60 + nextInt(40)",
        },
        DelayWindow {
            blocks: &["minecraft:frosted_ice"],
            min: 20,
            max: 120,
            what: "frosted ice: 60..=120 when placed, 20..=40 from its own tick",
        },
        DelayWindow {
            blocks: &[
                "minecraft:open_eyeblossom",
                "minecraft:closed_eyeblossom",
                "minecraft:potted_open_eyeblossom",
                "minecraft:potted_closed_eyeblossom",
            ],
            min: 5,
            max: 46,
            what: "eyeblossom cascade: floor(5d)..=floor(10d), d up to the 7x5x7 box's corner",
        },
    ],
    pin: Pin {
        scope: "disk",
        category: RANDOM_DELAY_CATEGORY,
        reason: "Fire, coral, frosted ice and eyeblossom ticks take their delay from the \
                 unseeded level random on both servers (D3, D19): such entries are compared by \
                 type, position and priority, their delays only by window, and a list holding \
                 them as a multiset (different draws reorder the saved queue)",
        status: "By design (M9b D3)",
    },
};

/// The `blocks.anvil_damage` category token (M10).
pub const ANVIL_DAMAGE_CATEGORY: &str = "blocks.anvil_damage";

/// M10 D3: a falling anvil's chip on landing is drawn from the unseeded entity random.
pub const ANVIL_DAMAGE: Pin = Pin {
    scope: "disk",
    category: ANVIL_DAMAGE_CATEGORY,
    reason: "A landing anvil chips one stage with probability 0.05 + 0.05 per block fallen \
             beyond the first, drawn from the unseeded entity random on both servers (M10 D3): \
             anvils whose saved states differ only in the damage stage (`anvil`, \
             `chipped_anvil`, `damaged_anvil`, same facing) are counted here, and the chip rate \
             of each server is checked against the analytic expectation in a note",
    status: "By design (M10 D3)",
};

/// The `entities.count.random` category token (M10).
pub const RANDOM_COUNT_CATEGORY: &str = "entities.count.random";

/// M10 D3: how many items an explosion drops is a draw per destroyed block; M10b: how many
/// projectiles a dispenser group shoots into a zone follows the same unseeded spreads.
pub const RANDOM_COUNT: Pin = Pin {
    scope: "disk",
    category: RANDOM_COUNT_CATEGORY,
    reason: "Explosion drops follow a random crater (and, with `tnt_explosion_drop_decay` \
             on, a draw per destroyed block), from unseeded randoms on both servers (M10 D3), and projectile spreads (arrows and \
              other shots landing in a zone) draw from them as well (M10b): in a statistical \
             scenario the item totals per item are compared within 3 standard deviations of \
             a Poisson difference (3 √(a + b)) plus 2; a larger difference is \
             `entities.count`",
    status: "By design (M10 D3)",
};

/// The `entities.scatter` category token (M10).
pub const SCATTER_CATEGORY: &str = "entities.scatter";

/// M10 D3: items spawn with a random motion, primed TNT with a random lateral push.
pub const SCATTER: Pin = Pin {
    scope: "disk",
    category: SCATTER_CATEGORY,
    reason: "Items dropped by blocks start with a random motion (±0.1 sideways) and primed TNT \
             with a random lateral push, both from unseeded randoms (M10 D3): an entity is \
             matched to the nearest unmatched counterpart of the same census group within the \
             scenario's `tolerance`; when that counterpart lies elsewhere it is counted here \
             (its compared keys are still checked), farther away it is `entities.position`",
    status: "By design (M10 D3)",
};

/// The `craters.ring.random` category token (M10).
pub const CRATER_CATEGORY: &str = "craters.ring.random";

/// M10 D3, design §4: explosion shapes come from unseeded randoms.
pub const CRATER: Pin = Pin {
    scope: "disk",
    category: CRATER_CATEGORY,
    reason: "Explosion rays draw their strength from unseeded randoms (M10 D3): craters are \
             compared per ring of distance from each site as removed-block counts, the mean \
             over the sites within three pooled standard deviations plus one block (design \
             §4); a ring outside that bound is `craters.ring`. Inside the crater spheres the \
             blocks, light, heightmaps and section counts are not compared exactly",
    status: "By design (M10 D3)",
};

/// The `living.timing` category token (M10).
pub const LIVING_TIMING_CATEGORY: &str = "living.timing";

/// M10 §4: players are never frozen, so a living scenario runs at real time.
pub const LIVING_TIMING: Pin = Pin {
    scope: "*",
    category: LIVING_TIMING_CATEGORY,
    reason: "Players are never frozen by `/tick freeze` (M10 DM §1.1): a living scenario runs \
             at 20 ticks per second and samples each player's last `set_health` once per \
             second of wall-clock time, so a tick of jitter shifts the samples; health and food \
             that differ within the scenario's tolerances are counted here, beyond them as \
             `living.health` / `living.food`",
    status: "By design (M10 §4)",
};

/// The `entities.anvil_item` category token (M10).
pub const ANVIL_ITEM_CATEGORY: &str = "entities.anvil_item";

/// The built-in rows [`KnownDifferences::lookup_or_pin`] falls back to.
const PINS: [Pin; 7] = [
    STALE_LAVA.pin,
    RANDOM_DELAY.pin,
    ANVIL_DAMAGE,
    RANDOM_COUNT,
    SCATTER,
    CRATER,
    LIVING_TIMING,
];

/// The saved tick list categories, compared exactly: a document row naming one never excuses
/// the whole list (D23). A `ticks.fluid` row is read as the stale-lava rule's row.
pub const EXACT_TICK_LISTS: [&str; 2] = ["ticks.block", "ticks.fluid"];

/// The list D23's stale-lava rule applies to: a document row for it explains
/// [`STALE_LAVA_CATEGORY`].
const STALE_LAVA_LIST: &str = "ticks.fluid";

/// The list D3's random-delay rule applies to: a document row for it explains
/// [`RANDOM_DELAY_CATEGORY`].
const RANDOM_DELAY_LIST: &str = "ticks.block";

/// The scenario kinds whose metrics a row can excuse (the row's scope, optionally followed by
/// `:scenario`).
const METRIC_KINDS: [&str; 2] = ["mobs", "spawning"];

/// One row of the `## World lab` table.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KnownDifference {
    /// `disk`, `net` or `*`.
    pub scope: String,
    /// Category token.
    pub category: String,
    /// Why it differs.
    pub reason: String,
    /// Intentional / scheduled milestone.
    pub status: String,
}

/// The parsed table.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct KnownDifferences {
    /// Rows.
    pub entries: Vec<KnownDifference>,
    /// The file they were read from.
    pub source: Option<PathBuf>,
}

/// Column positions of the table.
#[derive(Debug, Clone, Copy)]
struct Columns {
    scope: usize,
    category: usize,
    reason: usize,
    status: usize,
}

impl Default for Columns {
    fn default() -> Self {
        Self {
            scope: 0,
            category: 1,
            reason: 2,
            status: 3,
        }
    }
}

impl KnownDifferences {
    /// Reads and parses a file. A missing file is an error (callers decide to continue with
    /// [`KnownDifferences::default`]).
    pub fn load(path: &Path) -> Result<Self> {
        let text = std::fs::read_to_string(path)
            .with_context(|| format!("reading known differences {}", path.display()))?;
        let mut known = Self::parse(&text);
        known.source = Some(path.to_path_buf());
        Ok(known)
    }

    /// Parses the `## World lab` table of a Markdown document.
    pub fn parse(markdown: &str) -> Self {
        let mut entries = Vec::new();
        let mut in_section = false;
        let mut columns = Columns::default();
        for line in markdown.lines() {
            let trimmed = line.trim();
            if let Some(level) = heading_level(trimmed) {
                if level <= 2 {
                    in_section =
                        level == 2 && trimmed[level..].trim().eq_ignore_ascii_case(SECTION);
                    columns = Columns::default();
                }
                continue;
            }
            if !in_section || !trimmed.starts_with('|') {
                continue;
            }
            let cells = split_row(trimmed);
            if cells.iter().all(|c| is_separator(c)) {
                continue;
            }
            if let Some(header) = header_columns(&cells) {
                columns = header;
                continue;
            }
            let cell = |i: usize| cells.get(i).map(String::as_str);
            let (Some(scope), Some(category), Some(reason)) = (
                cell(columns.scope),
                cell(columns.category),
                cell(columns.reason),
            ) else {
                continue;
            };
            let scope = strip_ticks(scope);
            let category = strip_ticks(category);
            if scope.is_empty() || category.is_empty() {
                continue;
            }
            entries.push(KnownDifference {
                scope: scope.to_ascii_lowercase(),
                category: category.to_owned(),
                reason: reason.to_owned(),
                status: cell(columns.status).unwrap_or_default().to_owned(),
            });
        }
        Self {
            entries,
            source: None,
        }
    }

    /// The row for `token` in `scope` (or scope `*`). The exact tick lists
    /// ([`EXACT_TICK_LISTS`]) have none: their rows never excuse a whole list.
    pub fn lookup(&self, scope: Scope, token: &str) -> Option<&KnownDifference> {
        if EXACT_TICK_LISTS.contains(&token) {
            return None;
        }
        self.row(scope, token)
    }

    /// The row that excuses one metric of a statistical comparison (`worldlab mobs` or
    /// `worldlab spawning`): its scope is the scenario kind (`spawning`), alone or narrowed to
    /// one scenario (`spawning:forest_day`), and its category is the metric's exact name.
    /// A category with a `*` never matches: a row excuses one metric, not a family.
    pub fn metric(&self, kind: &str, scenario: &str, metric: &str) -> Option<&KnownDifference> {
        if metric.contains('*') {
            return None;
        }
        self.entries.iter().find(|e| {
            e.category == metric
                && match e.scope.split_once(':') {
                    Some((k, s)) => k == kind && s.trim().eq_ignore_ascii_case(scenario),
                    None => e.scope == kind && METRIC_KINDS.contains(&kind),
                }
        })
    }

    /// The document's row for `token` in `scope` (or scope `*`), whatever the token.
    fn row(&self, scope: Scope, token: &str) -> Option<&KnownDifference> {
        self.entries
            .iter()
            .find(|e| e.category == token && (e.scope == "*" || e.scope == scope.token()))
    }

    /// The row for `token` in `scope` from the document, else the built-in pin for it
    /// ([`STALE_LAVA`]'s `ticks.fluid.stale_lava` and [`RANDOM_DELAY`]'s
    /// `ticks.block.random_delay`, both on disk). For these two categories the document's row
    /// for their list (`ticks.fluid`, D23's rule; `ticks.block`, D3's) counts too, relabelled
    /// with the category it explains.
    pub fn lookup_or_pin(&self, scope: Scope, token: &str) -> Option<KnownDifference> {
        if let Some(row) = self.lookup(scope, token) {
            return Some(row.clone());
        }
        for (category, list) in [
            (STALE_LAVA_CATEGORY, STALE_LAVA_LIST),
            (RANDOM_DELAY_CATEGORY, RANDOM_DELAY_LIST),
        ] {
            if token == category
                && let Some(row) = self.row(scope, list)
            {
                return Some(KnownDifference {
                    category: category.to_owned(),
                    ..row.clone()
                });
            }
        }
        PINS.iter()
            .find(|pin| pin.category == token && (pin.scope == "*" || pin.scope == scope.token()))
            .map(Pin::row)
    }

    /// The table for a comparison against light Plank saved itself, under `[light]
    /// write-trusted = write_trusted` (D36). Off: [`WRITE_TRUSTED_DEFAULT`] is added unless a
    /// disk `light.unknown` row exists. On: Plank writes trusted light, so every
    /// `light.unknown` row is dropped and light Plank's side lacks fails the comparison.
    #[must_use]
    pub fn for_light_trust(mut self, write_trusted: bool) -> Self {
        if write_trusted {
            self.entries.retain(|e| e.category != LIGHT_UNKNOWN);
        } else if self.lookup(Scope::Disk, LIGHT_UNKNOWN).is_none() {
            self.entries.push(WRITE_TRUSTED_DEFAULT.row());
        }
        self
    }
}

/// `Some(level)` for an ATX heading (`#`, `##`, ...).
fn heading_level(line: &str) -> Option<usize> {
    let level = line.bytes().take_while(|&b| b == b'#').count();
    (level > 0 && line[level..].starts_with([' ', '\t'])).then_some(level)
}

/// The cells of a table row (outer pipes removed, `\|` kept as a pipe, cells trimmed).
fn split_row(line: &str) -> Vec<String> {
    let mut cells = Vec::new();
    let mut current = String::new();
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\\' if chars.peek() == Some(&'|') => {
                current.push('|');
                chars.next();
            }
            '|' => cells.push(std::mem::take(&mut current)),
            _ => current.push(c),
        }
    }
    cells.push(current);
    // A row starts (and normally ends) with a pipe: drop the empty outer cells.
    if cells.first().is_some_and(|c| c.trim().is_empty()) {
        cells.remove(0);
    }
    if cells.len() > 1 && cells.last().is_some_and(|c| c.trim().is_empty()) {
        cells.pop();
    }
    cells.into_iter().map(|c| c.trim().to_owned()).collect()
}

fn is_separator(cell: &str) -> bool {
    !cell.is_empty() && cell.chars().all(|c| matches!(c, '-' | ':' | ' '))
}

/// Column positions if `cells` is the header row.
fn header_columns(cells: &[String]) -> Option<Columns> {
    let find = |name: &str| cells.iter().position(|c| c.eq_ignore_ascii_case(name));
    let scope = find("scope")?;
    let category = find("category")?;
    let defaults = Columns::default();
    Some(Columns {
        scope,
        category,
        reason: find("reason").unwrap_or(defaults.reason),
        status: find("status").unwrap_or(defaults.status),
    })
}

fn strip_ticks(cell: &str) -> &str {
    cell.trim().trim_matches('`').trim()
}

#[cfg(test)]
mod tests {
    use super::*;

    const DOC: &str = "\
# Known differences from Paper

| Area | Paper | Plank | Status |
|---|---|---|---|
| net | `chunk.only_left` | ignored: not in the section | x |

## World lab

Some text.

| Scope | Category | Reason | Status |
|:---|---|---|---:|
| net | `chunk.only_left` | Paper sends more chunks \\| Moonrise | To revisit (M3) |
|  `disk`  |  light.sky.state  | Starlight | Intentional |
| * | `light.block.level` | Relight |
| broken |
| net | | no category | x |

### Notes inside the section

| disk | `biomes.biome` | Biome blending | M12 |

## Other section

| net | `blocks.state` | not world lab | x |
";

    #[test]
    fn parses_only_the_world_lab_section() {
        let known = KnownDifferences::parse(DOC);
        let rows: Vec<(&str, &str)> = known
            .entries
            .iter()
            .map(|e| (e.scope.as_str(), e.category.as_str()))
            .collect();
        assert_eq!(
            rows,
            [
                ("net", "chunk.only_left"),
                ("disk", "light.sky.state"),
                ("*", "light.block.level"),
                ("disk", "biomes.biome"),
            ]
        );
        assert_eq!(
            known.entries[0].reason,
            "Paper sends more chunks | Moonrise"
        );
        assert_eq!(known.entries[0].status, "To revisit (M3)");
        assert_eq!(known.entries[2].status, "");
    }

    #[test]
    fn lookup_honours_scope_and_wildcard() {
        let known = KnownDifferences::parse(DOC);
        assert!(known.lookup(Scope::Net, "chunk.only_left").is_some());
        assert!(known.lookup(Scope::Disk, "chunk.only_left").is_none());
        assert!(known.lookup(Scope::Disk, "light.sky.state").is_some());
        assert!(known.lookup(Scope::Disk, "light.block.level").is_some());
        assert!(known.lookup(Scope::Net, "light.block.level").is_some());
        assert!(known.lookup(Scope::Net, "blocks.state").is_none());
    }

    #[test]
    fn header_fixes_column_order() {
        let doc = "## World lab\n| Category | Scope | Status | Reason |\n|-|-|-|-|\n\
                   | `blocks.state` | disk | M12 | noise |\n";
        let known = KnownDifferences::parse(doc);
        assert_eq!(known.entries.len(), 1);
        let row = &known.entries[0];
        assert_eq!(
            (
                row.scope.as_str(),
                row.category.as_str(),
                row.reason.as_str()
            ),
            ("disk", "blocks.state", "noise")
        );
        assert_eq!(row.status, "M12");
    }

    #[test]
    fn missing_section_and_file() {
        assert!(
            KnownDifferences::parse("# Title\n| a | b | c | d |\n")
                .entries
                .is_empty()
        );
        assert!(KnownDifferences::load(Path::new("does/not/exist.md")).is_err());
    }

    #[test]
    fn light_pins_follow_write_trusted() {
        // Off: the D36 pin is added when the document has no disk row, kept otherwise.
        let empty = KnownDifferences::default().for_light_trust(false);
        let row = empty.lookup(Scope::Disk, "light.unknown").unwrap();
        assert_eq!(row, &WRITE_TRUSTED_DEFAULT.row());
        assert!(empty.lookup(Scope::Net, "light.unknown").is_none());
        let doc = "## World lab\n| Scope | Category | Reason | Status |\n|-|-|-|-|\n\
                   | disk | `light.unknown` | from the doc | x |\n| * | `light.unknown` | any | y |\n\
                   | disk | `blocks.state` | other | z |\n";
        let off = KnownDifferences::parse(doc).for_light_trust(false);
        assert_eq!(off.entries.len(), 3);
        assert_eq!(
            off.lookup(Scope::Disk, "light.unknown").unwrap().reason,
            "from the doc"
        );
        // On: no light.unknown row of any scope survives; other rows do.
        let on = KnownDifferences::parse(doc).for_light_trust(true);
        assert!(on.lookup(Scope::Disk, "light.unknown").is_none());
        assert!(on.lookup(Scope::Net, "light.unknown").is_none());
        assert!(on.lookup(Scope::Disk, "blocks.state").is_some());
    }

    #[test]
    fn light_timing_pin() {
        use LightTiming::{AfterBlocks, BeforeBlocks, LightOnly, NoLight};
        // Equal observations always pass.
        for timing in [BeforeBlocks, AfterBlocks, LightOnly, NoLight] {
            assert!(LIGHT_TIMING.accepts(timing, timing));
        }
        // Paper in the same tick (S6) or late, Plank one tick later (D35).
        assert!(LIGHT_TIMING.accepts(BeforeBlocks, AfterBlocks));
        // Anything else is a real difference.
        assert!(!LIGHT_TIMING.accepts(AfterBlocks, BeforeBlocks));
        assert!(!LIGHT_TIMING.accepts(BeforeBlocks, NoLight));
        assert!(!LIGHT_TIMING.accepts(NoLight, AfterBlocks));
        assert!(!LIGHT_TIMING.accepts(LightOnly, AfterBlocks));
        assert_eq!(LIGHT_TIMING.pin.row().scope, "net");
        assert!(!LIGHT_BY_CONTENT.reason.is_empty());
    }

    fn tick(id: &str, delay: i32) -> SavedTickEntry {
        SavedTickEntry {
            id: id.to_owned(),
            pos: [31, -60, 30],
            delay,
            priority: 0,
        }
    }

    #[test]
    fn stale_lava_excuses_only_the_delay() {
        let lava = "minecraft:flowing_lava";
        let cobble = Some("minecraft:cobblestone");
        // SP1: Paper 120, Plank 30 on the converted cell (either way round).
        assert!(STALE_LAVA.excuses(&tick(lava, 120), &tick(lava, 30), cobble, cobble));
        assert!(STALE_LAVA.excuses(&tick(lava, 30), &tick(lava, 120), cobble, cobble));
        let basalt = Some("minecraft:basalt[axis=y]");
        assert!(STALE_LAVA.excuses(&tick(lava, 30), &tick(lava, 120), basalt, basalt));
        // Equal delays are not a difference; other delays, fluids, blocks, positions and
        // priorities are not excused.
        assert!(!STALE_LAVA.excuses(&tick(lava, 30), &tick(lava, 30), cobble, cobble));
        assert!(!STALE_LAVA.excuses(&tick(lava, 30), &tick(lava, 10), cobble, cobble));
        let water = "minecraft:flowing_water";
        assert!(!STALE_LAVA.excuses(&tick(water, 30), &tick(water, 120), cobble, cobble));
        let lava_block = Some("minecraft:lava[level=4]");
        assert!(!STALE_LAVA.excuses(&tick(lava, 30), &tick(lava, 120), lava_block, cobble));
        assert!(!STALE_LAVA.excuses(&tick(lava, 30), &tick(lava, 120), cobble, None));
        let mut moved = tick(lava, 120);
        moved.pos[0] += 1;
        assert!(!STALE_LAVA.excuses(&tick(lava, 30), &moved, cobble, cobble));
        let mut urgent = tick(lava, 120);
        urgent.priority = -1;
        assert!(!STALE_LAVA.excuses(&tick(lava, 30), &urgent, cobble, cobble));
    }

    #[test]
    fn stale_lava_pin_backs_a_missing_row() {
        let empty = KnownDifferences::default();
        let row = empty
            .lookup_or_pin(Scope::Disk, STALE_LAVA_CATEGORY)
            .unwrap();
        assert_eq!(row, STALE_LAVA.pin.row());
        assert!(
            empty
                .lookup_or_pin(Scope::Net, STALE_LAVA_CATEGORY)
                .is_none()
        );
        assert!(empty.lookup_or_pin(Scope::Disk, "ticks.fluid").is_none());
        // The document's row wins, under the rule's own token or under the list's (the D23
        // row); a list row never excuses the whole list.
        for token in ["ticks.fluid.stale_lava", "ticks.fluid"] {
            let doc = format!(
                "## World lab\n| Scope | Category | Reason | Status |\n|-|-|-|-|\n\
                 | disk | `{token}` | from the doc | x |\n| disk | `ticks.block` | no | y |\n"
            );
            let known = KnownDifferences::parse(&doc);
            let row = known
                .lookup_or_pin(Scope::Disk, STALE_LAVA_CATEGORY)
                .unwrap();
            assert_eq!(
                (row.category.as_str(), row.reason.as_str()),
                (STALE_LAVA_CATEGORY, "from the doc"),
                "{token}"
            );
            for list in EXACT_TICK_LISTS {
                assert!(known.lookup(Scope::Disk, list).is_none(), "{list}");
                assert!(known.lookup_or_pin(Scope::Disk, list).is_none(), "{list}");
            }
        }
    }

    #[test]
    fn random_delays_are_excused_by_window_only() {
        let fire = "minecraft:fire";
        // Fire draws 30..39: what is left of two draws differs.
        assert!(RANDOM_DELAY.excuses(&tick(fire, 31), &tick(fire, 38)));
        assert!(RANDOM_DELAY.excuses(&tick(fire, 3), &tick(fire, 39)));
        // Equal delays are no difference; past the window, a negative delay, another type,
        // position or priority is not excused.
        assert!(!RANDOM_DELAY.excuses(&tick(fire, 31), &tick(fire, 31)));
        assert!(!RANDOM_DELAY.excuses(&tick(fire, 31), &tick(fire, 40)));
        assert!(!RANDOM_DELAY.excuses(&tick(fire, -1), &tick(fire, 3)));
        assert!(!RANDOM_DELAY.excuses(&tick(fire, 31), &tick("minecraft:soul_fire", 33)));
        let mut moved = tick(fire, 33);
        moved.pos[1] += 1;
        assert!(!RANDOM_DELAY.excuses(&tick(fire, 31), &moved));
        let mut urgent = tick(fire, 33);
        urgent.priority = -1;
        assert!(!RANDOM_DELAY.excuses(&tick(fire, 31), &urgent));
        let repeater = "minecraft:repeater";
        assert!(!RANDOM_DELAY.excuses(&tick(repeater, 2), &tick(repeater, 4)));
        // The other windows.
        for (id, max) in [
            ("minecraft:horn_coral_wall_fan", 99),
            ("minecraft:tube_coral_block", 99),
            ("minecraft:frosted_ice", 120),
            ("minecraft:potted_closed_eyeblossom", 46),
        ] {
            assert!(RANDOM_DELAY.excuses(&tick(id, 0), &tick(id, max)), "{id}");
            assert!(
                !RANDOM_DELAY.excuses(&tick(id, 0), &tick(id, max + 1)),
                "{id}"
            );
        }
        assert!(RANDOM_DELAY.applies_to("minecraft:soul_fire"));
        assert!(!RANDOM_DELAY.applies_to("minecraft:dead_tube_coral"));
        for window in RANDOM_DELAY.windows {
            assert!(0 < window.min && window.min < window.max, "{}", window.what);
        }
    }

    #[test]
    fn random_delay_pin_backs_a_missing_row() {
        let empty = KnownDifferences::default();
        let row = empty
            .lookup_or_pin(Scope::Disk, RANDOM_DELAY_CATEGORY)
            .unwrap();
        assert_eq!(row, RANDOM_DELAY.pin.row());
        assert!(empty.lookup_or_pin(Scope::Disk, "ticks.block").is_none());
        let doc = "## World lab\n| Scope | Category | Reason | Status |\n|-|-|-|-|\n\
                   | disk | `ticks.block` | D3 from the doc | x |\n";
        let known = KnownDifferences::parse(doc);
        let row = known
            .lookup_or_pin(Scope::Disk, RANDOM_DELAY_CATEGORY)
            .unwrap();
        assert_eq!(
            (row.category.as_str(), row.reason.as_str()),
            (RANDOM_DELAY_CATEGORY, "D3 from the doc")
        );
        assert!(known.lookup_or_pin(Scope::Disk, "ticks.block").is_none());
        // The stale-lava rule does not borrow the block list's row.
        assert_eq!(
            known
                .lookup_or_pin(Scope::Disk, STALE_LAVA_CATEGORY)
                .unwrap(),
            STALE_LAVA.pin.row()
        );
    }

    #[test]
    fn the_repository_document_parses() {
        let path = crate::util::default_known_differences();
        let known = KnownDifferences::load(&path).unwrap();
        assert_eq!(known.source.as_deref(), Some(path.as_path()));
        // Plank sends vanilla's chunk set since M3: chunk-set differences are known on the
        // network only (chunks outside the awaited squares arrive by streaming speed), never
        // on disk.
        for side in ["chunk.only_left", "chunk.only_right"] {
            assert!(known.lookup(Scope::Net, side).is_some(), "{side}");
            assert!(known.lookup(Scope::Disk, side).is_none(), "{side}");
        }
        // Every row is a disk, net or any-scope category row, or a metric row of a statistical
        // comparison (`spawning:forest_day`) naming one exact metric.
        assert!(known.entries.iter().all(|e| {
            let kind = e.scope.split(':').next().unwrap_or_default();
            let plain = ["disk", "net", "*"].contains(&e.scope.as_str());
            let metric = METRIC_KINDS.contains(&kind) && !e.category.contains('*');
            (plain || metric) && !e.reason.is_empty()
        }));
        // M11d removed the forest_day water_creature excuses (the dolphin and the nautilus are
        // simulated now): those metrics are judged again.
        for (scenario, metric) in [
            ("forest_day", "spawn.water_creature.mean_dist"),
            ("forest_day", "spawn_dist.water_creature"),
        ] {
            assert!(
                known.metric("spawning", scenario, metric).is_none(),
                "{metric}"
            );
        }
        // The saved tick lists are compared exactly (D23): no row excuses a whole list. Only
        // the stale-lava delays are known (the document's D23 row, or the pin).
        for list in EXACT_TICK_LISTS {
            for scope in [Scope::Disk, Scope::Net] {
                assert!(known.lookup(scope, list).is_none(), "{list}");
            }
        }
        assert!(
            known
                .lookup_or_pin(Scope::Disk, STALE_LAVA_CATEGORY)
                .is_some()
        );
        // D3's random-delay row names the category the comparison reports.
        assert!(known.lookup(Scope::Disk, RANDOM_DELAY_CATEGORY).is_some());
    }

    #[test]
    fn metric_rows() {
        let known = KnownDifferences::parse(
            "## World lab\n| Scope | Category | Reason | Status |\n|---|---|---|---|\n\
             | spawning:Forest_Day | `spawn.water_creature.mean_dist` | nautiluses | M11d |\n\
             | mobs | `alive` | any mobs scenario | x |\n\
             | spawning | `spawn.*` | wildcard | x |\n\
             | net | `spawn.cat.mean_dist` | not a metric scope | x |\n",
        );
        assert_eq!(known.entries.len(), 4);
        let m = |kind, scenario, name| {
            known
                .metric(kind, scenario, name)
                .map(|r| r.reason.as_str())
        };
        let name = "spawn.water_creature.mean_dist";
        assert_eq!(m("spawning", "forest_day", name), Some("nautiluses"));
        assert_eq!(m("spawning", "despawn", name), None);
        assert_eq!(m("mobs", "forest_day", name), None);
        assert_eq!(m("mobs", "pasture", "alive"), Some("any mobs scenario"));
        assert_eq!(m("spawning", "pasture", "alive"), None);
        assert_eq!(m("spawning", "forest_day", "spawn.*"), None);
        assert_eq!(m("spawning", "forest_day", "spawn.monster.mean_dist"), None);
        assert_eq!(m("net", "x", "spawn.cat.mean_dist"), None);
    }

    /// M10: the entity pins label their own categories only.
    #[test]
    fn entity_pins() {
        let known = KnownDifferences::default();
        for token in [
            ANVIL_DAMAGE_CATEGORY,
            RANDOM_COUNT_CATEGORY,
            SCATTER_CATEGORY,
            CRATER_CATEGORY,
        ] {
            assert!(known.lookup_or_pin(Scope::Disk, token).is_some(), "{token}");
            assert!(known.lookup_or_pin(Scope::Net, token).is_none(), "{token}");
        }
        for scope in [Scope::Disk, Scope::Net] {
            assert!(known.lookup_or_pin(scope, LIVING_TIMING_CATEGORY).is_some());
        }
        for token in [
            "entities.count",
            "entities.position",
            "entities.data",
            "craters.ring",
            "living.health",
            "living.food",
        ] {
            assert!(known.lookup_or_pin(Scope::Disk, token).is_none(), "{token}");
        }
    }
}
