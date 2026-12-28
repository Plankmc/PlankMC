//! A player's advancement progress (`PlayerAdvancements`): the criteria obtained, the
//! visibility of the tree, the update packet, the rewards and the chat announcements.
//!
//! Vanilla keeps one `PlayerAdvancements` per online player, loaded from
//! `players/advancements/<uuid>.json` (`{advancement id: {criteria: {name: instant}, done:
//! bool}, DataVersion}`) and saved with the player. A trigger (an inventory change, a block
//! placed, a mob killed, ...) is matched against the conditions of every unfinished criterion
//! listening to it; a granted criterion can complete its advancement, which grants its rewards
//! (experience and recipes here; vanilla 26.3 has no other reward kinds) and, when its display
//! asks for it, announces it in chat.
//!
//! The update packet is incremental, like vanilla's `flushDirty`: a reset on the first packet,
//! the advancements that became visible (with their positions), the ones that became hidden,
//! and the progress of the visible ones that changed.

use std::collections::{BTreeSet, HashMap, VecDeque};
use std::sync::{Arc, Mutex};

use plank_game::advancement::listeners::{self, Table};
use plank_game::advancement::{
    AdvancementIdx, AdvancementManager, BlockSource, DisplayInfo as GameDisplay, Frame,
    TriggerContext,
};
use plank_game::award::AwardSink;
use plank_game::stat::StatKey;
use plank_items::ItemStack;
use plank_items::wire::Wire;
use plank_ports::ConnectionId;
use plank_protocol::packets::play::{
    AdvancementProgress, AdvancementUpdate, CriterionProgress, DisplayInfo, PositionedAdvancement,
    ProgressEntry, SeenAdvancementsAction, SelectAdvancementsTab, UpdateAdvancements,
};
use plank_protocol::types::EncodedStackTemplate;
use plank_types::text::{HoverEvent, NamedColor, TextColor};
use plank_types::{BlockPos, Identifier, TextComponent, Vec3};
use serde_json::{Map, Value};

use super::ServerState;
use super::player::Player;
use super::scoreboard::StatScoreChange;
use super::stats::data_version;

/// A criterion's obtained time, in milliseconds since the epoch (`Instant`).
type Obtained = Option<i64>;

/// One advancement's progress: one slot per criterion.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Progress {
    criteria: Vec<Obtained>,
}

impl Progress {
    fn has_progress(&self) -> bool {
        self.criteria.iter().any(Option::is_some)
    }
}

/// One player's advancement state.
#[derive(Debug, Clone)]
pub struct PlayerAdvancements {
    progress: Vec<Option<Progress>>,
    visible: BTreeSet<AdvancementIdx>,
    roots_to_update: BTreeSet<AdvancementIdx>,
    progress_changed: BTreeSet<AdvancementIdx>,
    first_packet: bool,
    /// The tab the client was last told to show (`PlayerAdvancements.lastSelectedTab`).
    last_selected_tab: Option<AdvancementIdx>,
    /// Vanilla's per-trigger listener maps, reduced to what their iteration order needs: the
    /// table (capacity and size) of each trigger that has listeners
    /// (see [`plank_game::advancement::listeners`]).
    listeners: HashMap<String, Table>,
    /// The insertion rank of a listener key put back after the load (a revoke): later than
    /// every key of the load, which are ranked by the manager's order.
    reinserted: HashMap<(AdvancementIdx, usize), u64>,
    next_rank: u64,
}

/// The rank of the first key put back after the load: above every manager-order rank.
const REINSERTED_RANK: u64 = 1 << 62;

impl Default for PlayerAdvancements {
    fn default() -> Self {
        Self::load(None)
    }
}

impl PlayerAdvancements {
    /// Decodes a stored advancements file (unknown advancement ids are dropped, as vanilla logs
    /// and ignores them).
    pub fn load(json: Option<&str>) -> Self {
        let manager = AdvancementManager::vanilla();
        let mut state = Self {
            progress: vec![None; manager.len()],
            visible: BTreeSet::new(),
            roots_to_update: BTreeSet::new(),
            progress_changed: BTreeSet::new(),
            first_packet: true,
            last_selected_tab: None,
            listeners: HashMap::new(),
            reinserted: HashMap::new(),
            next_rank: 0,
        };
        state.load_progress(json);
        state.rebuild_listeners();
        state
    }

    /// The progress of a stored advancements file.
    fn load_progress(&mut self, json: Option<&str>) {
        let manager = AdvancementManager::vanilla();
        let state = self;
        let Some(json) = json else {
            return;
        };
        let Ok(value) = serde_json::from_str::<Value>(json) else {
            tracing::warn!("Ignoring an unreadable advancements file: it is not valid JSON");
            return;
        };
        let Some(entries) = value.as_object() else {
            return;
        };
        for (id, raw) in entries {
            if id == "DataVersion" {
                continue;
            }
            let Some(index) = manager.by_id(id) else {
                continue;
            };
            let Some(advancement) = manager.get(index) else {
                continue;
            };
            // Vanilla's codec refuses anything but an object (a number or list is logged and
            // skipped), so a damaged entry never counts as a started advancement.
            let Some(raw) = raw.as_object() else {
                tracing::warn!("Ignoring advancement progress for {id}: it is not an object");
                continue;
            };
            let mut progress = Progress {
                criteria: vec![None; advancement.criteria.len()],
            };
            if let Some(criteria) = raw.get("criteria").and_then(Value::as_object) {
                for (name, obtained) in criteria {
                    let Some(slot) = advancement.criterion(name) else {
                        continue;
                    };
                    progress.criteria[slot] = parse_obtained(obtained);
                }
            }
            state.progress[index] = Some(progress);
            state.progress_changed.insert(index);
            state.mark_for_visibility(index);
        }
    }

    /// `PlayerAdvancements.registerListeners` over the whole manager: every unfinished
    /// criterion of every unfinished advancement is a key, inserted in the manager's order.
    fn rebuild_listeners(&mut self) {
        let manager = AdvancementManager::vanilla();
        self.listeners.clear();
        self.reinserted.clear();
        self.next_rank = 0;
        let mut tables = HashMap::new();
        for trigger in manager.triggers() {
            let table = listeners::simulate(
                manager
                    .trigger_criteria(trigger)
                    .iter()
                    .filter(|&&(a, c)| self.listening(a, c))
                    .map(|&(a, c)| manager.key_hash(a, c)),
            );
            if table.size > 0 {
                tables.insert(trigger.to_owned(), table);
            }
        }
        self.listeners = tables;
    }

    /// Whether `(a, c)` is a key of its trigger's map: the criterion is not obtained and its
    /// advancement is not done (`registerListeners` and `unregisterListeners`).
    pub(crate) fn listening(&self, a: AdvancementIdx, c: usize) -> bool {
        let Some(advancement) = AdvancementManager::vanilla().get(a) else {
            return false;
        };
        match self.progress.get(a).and_then(Option::as_ref) {
            None => true,
            Some(progress) => {
                progress.criteria.get(c).is_some_and(Option::is_none)
                    && !progress_is_done(advancement, progress)
            }
        }
    }

    /// The rank of the key `(a, c)` in the insertion order of its map.
    fn rank(&self, a: AdvancementIdx, c: usize) -> u64 {
        self.reinserted
            .get(&(a, c))
            .copied()
            .unwrap_or(((a as u64) << 24) | c as u64)
    }

    /// Puts `matched` (keys of `trigger`) in the order the trigger's map iterates them.
    fn sort_in_listener_order(&self, trigger: &str, matched: &mut [(AdvancementIdx, usize)]) {
        let manager = AdvancementManager::vanilla();
        let capacity = self
            .listeners
            .get(trigger)
            .map_or(listeners::INITIAL_CAPACITY, |table| table.capacity);
        matched.sort_by_key(|&(a, c)| {
            (
                listeners::bucket(manager.key_hash(a, c), capacity),
                self.rank(a, c),
            )
        });
    }

    /// `HashMap.remove` of the key `(a, c)`: the map is dropped when it empties.
    fn remove_listener(&mut self, a: AdvancementIdx, c: usize) {
        let Some(criterion) = AdvancementManager::vanilla().criterion(a, c) else {
            return;
        };
        if let Some(table) = self.listeners.get_mut(&criterion.trigger)
            && table.remove()
        {
            self.listeners.remove(&criterion.trigger);
        }
    }

    /// `HashMap.put` of the keys `(a, c)` for each `c` of `slots`, in order, after the
    /// criteria were already updated: each lands at the end of its bin.
    fn insert_listeners(&mut self, a: AdvancementIdx, slots: &[usize]) {
        let manager = AdvancementManager::vanilla();
        for &c in slots {
            self.reinserted
                .insert((a, c), REINSERTED_RANK + self.next_rank);
            self.next_rank += 1;
        }
        for &c in slots {
            let Some(criterion) = manager.criterion(a, c) else {
                continue;
            };
            let table = self
                .listeners
                .get(&criterion.trigger)
                .copied()
                .unwrap_or_default();
            let hash = manager.key_hash(a, c);
            let bin = listeners::bucket(hash, table.capacity);
            let rank = self.rank(a, c);
            // The keys of the map already in this bin: present ones inserted before this one.
            let in_bin = manager
                .trigger_criteria(&criterion.trigger)
                .iter()
                .filter(|&&(other_a, other_c)| {
                    (other_a, other_c) != (a, c)
                        && self.rank(other_a, other_c) < rank
                        && self.listening(other_a, other_c)
                        && listeners::bucket(manager.key_hash(other_a, other_c), table.capacity)
                            == bin
                })
                .count();
            let mut table = table;
            table.insert(in_bin);
            self.listeners.insert(criterion.trigger.clone(), table);
        }
    }

    /// The file contents: every advancement with progress, its obtained criteria, whether it is
    /// done, and the data version.
    pub fn save(&self) -> String {
        let manager = AdvancementManager::vanilla();
        let mut root = Map::new();
        for (index, progress) in self.progress.iter().enumerate() {
            let (Some(progress), Some(advancement)) = (progress, manager.get(index)) else {
                continue;
            };
            if !progress.has_progress() {
                continue;
            }
            let mut criteria = Map::new();
            for (slot, obtained) in progress.criteria.iter().enumerate() {
                if let Some(obtained) = obtained {
                    criteria.insert(
                        advancement.criteria[slot].name.clone(),
                        Value::String(format_obtained(*obtained)),
                    );
                }
            }
            let mut entry = Map::new();
            entry.insert("criteria".to_owned(), Value::Object(criteria));
            entry.insert(
                "done".to_owned(),
                Value::Bool(advancement.is_done(&done_flags(progress))),
            );
            root.insert(advancement.id.clone(), Value::Object(entry));
        }
        root.insert("DataVersion".to_owned(), Value::from(data_version()));
        let mut text =
            serde_json::to_string(&Value::Object(root)).unwrap_or_else(|_| "{}".to_owned());
        text.push('\n');
        text
    }

    /// Starts (empty) progress for `a` if it has none, like `getOrStartProgress`; returns
    /// whether `a` is a real advancement.
    fn start_progress(&mut self, a: AdvancementIdx) -> bool {
        let Some(advancement) = AdvancementManager::vanilla().get(a) else {
            return false;
        };
        if self.progress.get(a).is_some_and(Option::is_none)
            && let Some(slot) = self.progress.get_mut(a)
        {
            *slot = Some(Progress {
                criteria: vec![None; advancement.criteria.len()],
            });
        }
        true
    }

    /// `getOrStartProgress(a).isDone()`: the visibility evaluator's predicate.
    fn is_done_or_start(&mut self, a: AdvancementIdx) -> bool {
        self.start_progress(a);
        self.is_done(a)
    }

    /// The selector view of the progress (`advancements={...}`): for every advancement with
    /// progress, its id, whether it is done, and its done criterion names.
    pub fn selector_progress(&self) -> Vec<(String, bool, Vec<String>)> {
        let manager = AdvancementManager::vanilla();
        let mut out = Vec::new();
        for (index, progress) in self.progress.iter().enumerate() {
            let (Some(progress), Some(advancement)) = (progress, manager.get(index)) else {
                continue;
            };
            let done_criteria = progress
                .criteria
                .iter()
                .enumerate()
                .filter(|&(_, obtained)| obtained.is_some())
                .filter_map(|(slot, _)| advancement.criteria.get(slot))
                .map(|criterion| criterion.name.clone())
                .collect();
            out.push((
                advancement.id.clone(),
                advancement.is_done(&done_flags(progress)),
                done_criteria,
            ));
        }
        out
    }

    /// Whether the criterion `name` of the advancement `a` is obtained.
    #[cfg(test)]
    pub(in crate::game) fn has_criterion(&self, a: AdvancementIdx, name: &str) -> bool {
        let criterion = AdvancementManager::vanilla()
            .get(a)
            .and_then(|advancement| advancement.criterion(name));
        criterion.is_some_and(|c| {
            self.progress
                .get(a)
                .and_then(Option::as_ref)
                .is_some_and(|p| p.criteria.get(c).is_some_and(Option::is_some))
        })
    }

    /// Whether advancement `a` is done.
    pub fn is_done(&self, a: AdvancementIdx) -> bool {
        let Some(advancement) = AdvancementManager::vanilla().get(a) else {
            return false;
        };
        let flags = self
            .progress
            .get(a)
            .and_then(Option::as_ref)
            .map_or_else(Vec::new, done_flags);
        advancement.is_done(&flags)
    }

    /// Grants criterion `c` of `a`, returning whether it changed and whether the advancement
    /// became done.
    fn grant(&mut self, a: AdvancementIdx, c: usize, now_ms: i64) -> (bool, bool) {
        let Some(advancement) = AdvancementManager::vanilla().get(a) else {
            return (false, false);
        };
        let was_done = self.is_done(a);
        let progress = self.progress[a].get_or_insert_with(|| Progress {
            criteria: vec![None; advancement.criteria.len()],
        });
        let Some(slot) = progress.criteria.get_mut(c) else {
            return (false, false);
        };
        if slot.is_some() {
            return (false, false);
        }
        *slot = Some(now_ms);
        // `unregisterListeners`: the obtained criterion leaves its map, and so does every
        // other key of the advancement once it is done. A done advancement had no keys.
        let leaving: Vec<usize> = if was_done {
            Vec::new()
        } else {
            (0..progress.criteria.len())
                .filter(|&slot| slot == c || progress.criteria[slot].is_none())
                .collect()
        };
        self.progress_changed.insert(a);
        let now_done = self.is_done(a);
        if !was_done {
            for slot in leaving {
                if slot == c || now_done {
                    self.remove_listener(a, slot);
                }
            }
        }
        if now_done && !was_done {
            self.mark_for_visibility(a);
        }
        (true, now_done && !was_done)
    }

    /// Revokes criterion `c` of `a`, returning whether it changed.
    fn revoke(&mut self, a: AdvancementIdx, c: usize) -> bool {
        let was_done = self.is_done(a);
        let Some(progress) = self.progress.get_mut(a).and_then(Option::as_mut) else {
            return false;
        };
        let Some(slot) = progress.criteria.get_mut(c) else {
            return false;
        };
        if slot.take().is_none() {
            return false;
        }
        self.progress_changed.insert(a);
        let now_done = self.is_done(a);
        // `registerListeners`: only an unfinished advancement registers, and every unobtained
        // criterion of it that is not a key yet goes in, in criteria order.
        if !now_done {
            let entering: Vec<usize> = if was_done {
                self.progress[a].as_ref().map_or_else(Vec::new, |progress| {
                    (0..progress.criteria.len())
                        .filter(|&slot| progress.criteria[slot].is_none())
                        .collect()
                })
            } else {
                vec![c]
            };
            self.insert_listeners(a, &entering);
        }
        if was_done && !now_done {
            self.mark_for_visibility(a);
        }
        true
    }

    fn mark_for_visibility(&mut self, a: AdvancementIdx) {
        if let Some(advancement) = AdvancementManager::vanilla().get(a) {
            self.roots_to_update.insert(advancement.root);
        }
    }

    /// `setSelectedTab`: a root with a display becomes the selected tab, anything else
    /// clears it. Returns the packet to send when the selection changed.
    fn set_selected_tab(&mut self, a: AdvancementIdx) -> Option<SelectAdvancementsTab> {
        let manager = AdvancementManager::vanilla();
        let advancement = manager.get(a)?;
        let selected = if advancement.parent.is_none() && advancement.display.is_some() {
            Some(a)
        } else {
            None
        };
        if selected == self.last_selected_tab {
            return None;
        }
        self.last_selected_tab = selected;
        Some(SelectAdvancementsTab {
            tab: selected
                .and_then(|a| manager.get(a))
                .map(|advancement| identifier(&advancement.id)),
        })
    }

    /// The update packet of the pending changes, if any (`PlayerAdvancements.flushDirty`).
    pub fn flush(&mut self, show_advancements: bool) -> Option<UpdateAdvancements> {
        if !(self.first_packet
            || !self.roots_to_update.is_empty()
            || !self.progress_changed.is_empty())
        {
            return None;
        }
        let manager = AdvancementManager::vanilla();
        let mut added = BTreeSet::new();
        let mut removed = BTreeSet::new();
        for root in std::mem::take(&mut self.roots_to_update) {
            update_tree_visibility(manager, self, root, &mut added, &mut removed);
        }
        let mut progress = Vec::new();
        for a in std::mem::take(&mut self.progress_changed) {
            if !self.visible.contains(&a) {
                continue;
            }
            let Some(advancement) = manager.get(a) else {
                continue;
            };
            let Some(state) = self.progress.get(a).and_then(Option::as_ref) else {
                continue;
            };
            let criteria = advancement
                .criteria
                .iter()
                .enumerate()
                .map(
                    |(slot, criterion)| plank_protocol::packets::play::CriterionEntry {
                        name: criterion.name.clone(),
                        progress: CriterionProgress(state.criteria.get(slot).copied().flatten()),
                    },
                )
                .collect();
            progress.push(ProgressEntry {
                id: identifier(&advancement.id),
                progress: AdvancementProgress { criteria },
            });
        }
        let reset = self.first_packet;
        self.first_packet = false;
        if progress.is_empty() && added.is_empty() && removed.is_empty() {
            return None;
        }
        Some(UpdateAdvancements {
            reset,
            added: added
                .into_iter()
                .filter_map(|a| positioned(manager, a))
                .collect(),
            removed: removed
                .into_iter()
                .filter_map(|a| manager.get(a))
                .map(|a| identifier(&a.id))
                .collect(),
            progress,
            show_advancements,
        })
    }
}

/// Whether `progress` satisfies every requirement of `advancement` (`Advancement.is_done`
/// without building the flags).
fn progress_is_done(
    advancement: &plank_game::advancement::Advancement,
    progress: &Progress,
) -> bool {
    let obtained = |slot: usize| progress.criteria.get(slot).is_some_and(Option::is_some);
    !advancement.requirements.is_empty()
        && advancement
            .requirements
            .iter()
            .all(|set| set.iter().any(|&slot| obtained(slot)))
}

fn done_flags(progress: &Progress) -> Vec<bool> {
    progress.criteria.iter().map(Option::is_some).collect()
}

/// Vanilla's visibility evaluation of one root, updating the visible set.
fn update_tree_visibility(
    manager: &AdvancementManager,
    state: &mut PlayerAdvancements,
    root: AdvancementIdx,
    added: &mut BTreeSet<AdvancementIdx>,
    removed: &mut BTreeSet<AdvancementIdx>,
) {
    // The stack starts with three NO_CHANGE rules (vanilla pushes 0..=2).
    let mut stack = vec![Rule::NoChange; 3];
    evaluate(manager, state, root, &mut stack, added, removed);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Rule {
    Show,
    Hide,
    NoChange,
}

fn visibility_rule(advancement: &plank_game::advancement::Advancement, done: bool) -> Rule {
    match &advancement.display {
        None => Rule::Hide,
        Some(display) if done => Rule::Show,
        Some(display) => {
            if display.hidden {
                Rule::Hide
            } else {
                Rule::NoChange
            }
        }
    }
}

fn evaluate(
    manager: &AdvancementManager,
    state: &mut PlayerAdvancements,
    node: AdvancementIdx,
    stack: &mut Vec<Rule>,
    added: &mut BTreeSet<AdvancementIdx>,
    removed: &mut BTreeSet<AdvancementIdx>,
) -> bool {
    let Some(advancement) = manager.get(node) else {
        return false;
    };
    // `updateTreeVisibility` asks `getOrStartProgress(node).isDone()`, which starts empty
    // progress for every node it visits.
    let self_done = state.is_done_or_start(node);
    let rule = visibility_rule(advancement, self_done);
    let mut self_or_descendant_done = self_done;
    stack.push(rule);
    for child in advancement.children.clone() {
        self_or_descendant_done |= evaluate(manager, state, child, stack, added, removed);
    }
    let visibility = self_or_descendant_done || evaluate_for_unfinished(stack);
    stack.pop();
    if visibility {
        if state.visible.insert(node) {
            added.insert(node);
            // The evaluation above started progress for every visited node, so vanilla's
            // `progress.containsKey` is always true here: a newly visible advancement also
            // gets its (possibly empty) progress entry in the same packet.
            state.progress_changed.insert(node);
        }
    } else if state.visible.remove(&node) {
        removed.insert(node);
    }
    self_or_descendant_done
}

fn evaluate_for_unfinished(stack: &[Rule]) -> bool {
    for rule in stack.iter().rev().take(3) {
        match rule {
            Rule::Show => return true,
            Rule::Hide => return false,
            Rule::NoChange => {}
        }
    }
    false
}

fn positioned(manager: &AdvancementManager, a: AdvancementIdx) -> Option<PositionedAdvancement> {
    let advancement = manager.get(a)?;
    Some(PositionedAdvancement {
        id: identifier(&advancement.id),
        advancement: AdvancementUpdate {
            parent: advancement
                .parent
                .and_then(|p| manager.get(p))
                .map(|p| identifier(&p.id)),
            display: advancement.display.as_ref().map(display_info),
            requirements: advancement
                .requirements
                .iter()
                .map(|set| {
                    set.iter()
                        .filter_map(|&c| advancement.criteria.get(c).map(|c| c.name.clone()))
                        .collect()
                })
                .collect(),
            sends_telemetry_event: advancement.sends_telemetry_event,
        },
        x: advancement.x,
        y: advancement.y,
    })
}

fn display_info(display: &GameDisplay) -> DisplayInfo {
    let mut flags = 0;
    if display.background.is_some() {
        flags |= 1;
    }
    if display.show_toast {
        flags |= 2;
    }
    if display.hidden {
        flags |= 4;
    }
    DisplayInfo {
        title: display.title.clone(),
        description: display.description.clone(),
        icon: template(&display.icon),
        frame: plank_protocol::types::VarInt(display.frame.id()),
        flags,
        background: display.background.as_deref().map(identifier),
    }
}

fn template(template: &plank_items::ItemStackTemplate) -> EncodedStackTemplate {
    use plank_items::wire::Writer;
    let mut out = Vec::new();
    match template.write(&mut Writer::new(&mut out)) {
        Ok(()) => EncodedStackTemplate::from_wire(out),
        Err(_) => EncodedStackTemplate::bare(i32::from(template.item.raw()), template.count),
    }
}

fn identifier(id: &str) -> Identifier {
    Identifier::parse(id).unwrap_or_else(|_| {
        Identifier::minecraft("unknown").unwrap_or_else(|_| unreachable!("static identifier"))
    })
}

// ---------------------------------------------------------------------------------------------
// The award queue of the world rules
// ---------------------------------------------------------------------------------------------

/// What a world rule awarded: an app-side record drained after the level phases.
#[derive(Debug, Clone, PartialEq)]
enum AwardRecord {
    Stat {
        player: i32,
        key: StatKey,
        amount: i32,
    },
    Trigger {
        player: i32,
        trigger: &'static str,
    },
    PlacedBlock {
        player: i32,
        pos: BlockPos,
        state: u16,
    },
    ItemUsedOnBlock {
        player: i32,
        pos: BlockPos,
        state: u16,
        item: ItemStack,
    },
    ConsumeItem {
        player: i32,
        item: ItemStack,
    },
    TriggerItem {
        player: i32,
        trigger: &'static str,
        item: ItemStack,
    },
    TriggerEntity {
        player: i32,
        trigger: &'static str,
        entity_type: String,
    },
    TriggerLoot {
        player: i32,
        loot_table: String,
    },
    TriggerBeacon {
        player: i32,
        level: i32,
    },
    BredAnimals {
        player: i32,
        child: Option<String>,
        parent: String,
        partner: String,
    },
    TameAnimal {
        player: i32,
        animal: plank_game::award::EntityFact,
    },
    VillagerTrade {
        player: i32,
    },
    TriggerFacts {
        player: i32,
        trigger: &'static str,
        facts: Box<plank_game::award::TriggerFacts>,
    },
}

impl AwardRecord {
    /// The entity id of the player awarded.
    const fn player(&self) -> i32 {
        match self {
            Self::Stat { player, .. }
            | Self::Trigger { player, .. }
            | Self::PlacedBlock { player, .. }
            | Self::ItemUsedOnBlock { player, .. }
            | Self::ConsumeItem { player, .. }
            | Self::TriggerItem { player, .. }
            | Self::TriggerEntity { player, .. }
            | Self::TriggerLoot { player, .. }
            | Self::TriggerBeacon { player, .. }
            | Self::BredAnimals { player, .. }
            | Self::TameAnimal { player, .. }
            | Self::VillagerTrade { player }
            | Self::TriggerFacts { player, .. } => *player,
        }
    }
}

/// The [`AwardSink`] installed in the world: rules push records, the game loop drains them.
#[derive(Debug, Clone, Default)]
pub struct SharedAwards {
    records: Arc<Mutex<Vec<AwardRecord>>>,
}

impl SharedAwards {
    /// Takes the records in order, except those `keep` leaves for later.
    fn take_unless(&self, keep: impl Fn(&AwardRecord) -> bool) -> Vec<AwardRecord> {
        let mut records = self
            .records
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let (kept, taken) = std::mem::take(&mut *records).into_iter().partition(keep);
        *records = kept;
        taken
    }
}

impl AwardSink for SharedAwards {
    fn award_stat(&mut self, player: i32, stat: &'static str, amount: i32) {
        self.award(player, plank_game::stat::StatKind::Custom, stat, amount);
    }

    fn award(&mut self, player: i32, kind: plank_game::stat::StatKind, value: &str, amount: i32) {
        if let Ok(mut records) = self.records.lock() {
            records.push(AwardRecord::Stat {
                player,
                key: StatKey::new(kind, value),
                amount,
            });
        }
    }

    fn trigger(&mut self, player: i32, trigger: &'static str) {
        if let Ok(mut records) = self.records.lock() {
            records.push(AwardRecord::Trigger { player, trigger });
        }
    }

    fn placed_block(&mut self, player: i32, pos: BlockPos, state: u16) {
        if let Ok(mut records) = self.records.lock() {
            records.push(AwardRecord::PlacedBlock { player, pos, state });
        }
    }

    fn item_used_on_block(&mut self, player: i32, pos: BlockPos, state: u16, item: &ItemStack) {
        if let Ok(mut records) = self.records.lock() {
            records.push(AwardRecord::ItemUsedOnBlock {
                player,
                pos,
                state,
                item: item.clone(),
            });
        }
    }

    fn consume_item(&mut self, player: i32, item: &ItemStack) {
        if let Ok(mut records) = self.records.lock() {
            records.push(AwardRecord::Stat {
                player,
                key: StatKey::new(plank_game::stat::StatKind::Used, item.item().name()),
                amount: 1,
            });
            records.push(AwardRecord::ConsumeItem {
                player,
                item: item.clone(),
            });
        }
    }

    fn trigger_item(&mut self, player: i32, trigger: &'static str, item: &ItemStack) {
        if let Ok(mut records) = self.records.lock() {
            records.push(AwardRecord::TriggerItem {
                player,
                trigger,
                item: item.clone(),
            });
        }
    }

    fn trigger_entity(&mut self, player: i32, trigger: &'static str, entity_type: &str) {
        if let Ok(mut records) = self.records.lock() {
            records.push(AwardRecord::TriggerEntity {
                player,
                trigger,
                entity_type: entity_type.to_owned(),
            });
        }
    }

    fn trigger_loot(&mut self, player: i32, loot_table: &str) {
        if let Ok(mut records) = self.records.lock() {
            records.push(AwardRecord::TriggerLoot {
                player,
                loot_table: loot_table.to_owned(),
            });
        }
    }

    fn trigger_beacon(&mut self, player: i32, level: i32) {
        if let Ok(mut records) = self.records.lock() {
            records.push(AwardRecord::TriggerBeacon { player, level });
        }
    }

    fn bred_animals(&mut self, player: i32, child: Option<&str>, parent: &str, partner: &str) {
        if let Ok(mut records) = self.records.lock() {
            records.push(AwardRecord::BredAnimals {
                player,
                child: child.map(str::to_owned),
                parent: parent.to_owned(),
                partner: partner.to_owned(),
            });
        }
    }

    fn tamed_animal(&mut self, player: i32, animal: &plank_game::award::EntityFact) {
        if let Ok(mut records) = self.records.lock() {
            records.push(AwardRecord::TameAnimal {
                player,
                animal: animal.clone(),
            });
        }
    }

    fn villager_trade(&mut self, player: i32) {
        if let Ok(mut records) = self.records.lock() {
            records.push(AwardRecord::VillagerTrade { player });
        }
    }

    fn trigger_facts(
        &mut self,
        player: i32,
        trigger: &'static str,
        facts: plank_game::award::TriggerFacts,
    ) {
        if let Ok(mut records) = self.records.lock() {
            records.push(AwardRecord::TriggerFacts {
                player,
                trigger,
                facts: Box::new(facts),
            });
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Server tick
// ---------------------------------------------------------------------------------------------

impl ServerState {
    /// The `minecraft:entity_type` id of an entity reference (players are `minecraft:player`).
    /// `None` when the entity is gone: no type is invented for an entity that is not
    /// there (a kill credit for a removed mob must never read `minecraft:unknown`).
    pub(in crate::game) fn entity_type_name(
        &self,
        entity: plank_game::entity::EntityRef,
    ) -> Option<String> {
        if entity.is_player() {
            return Some("minecraft:player".to_owned());
        }
        self.stored_in_any_level(entity.id())
            // The killer of a queued hurt may have left the level since.
            .or_else(|| self.block_changes.context.events.entities.departed(entity.id()))
            .and_then(|entity| plank_game::entity::types::type_name(entity.base.type_id))
            .map(str::to_owned)
    }

    /// Applies what the world rules awarded this tick, then sends the advancement updates and
    /// their announcements.
    #[allow(clippy::too_many_lines)] // one block per vanilla per-tick trigger, then the flush
    pub(in crate::game) fn tick_advancements(&mut self) {
        // `ServerPlayer.onInsideBlock` (every tick) and the `location` trigger (every 20).
        let mut connections: Vec<ConnectionId> = self.players.keys().copied().collect();
        connections.sort_unstable();
        let location = self.tick_count.is_multiple_of(20);
        for connection in connections {
            let Some(pos) = self.players.get(&connection).map(Player::pos) else {
                continue;
            };
            // `Entity.checkInsideBlocks` for this tick's movement: every block the
            // bounding box (deflated by 1e-5) intersects is visited in
            // `BlockPos.betweenClosed` order (x fastest, then y, then z), air skipped,
            // and each non-air one fires `ENTER_BLOCK` from `onInsideBlock`.
            if let Some(bbox) = self.players.get(&connection).map(|p| p.pose_box(pos)) {
                const DEFLATE: f64 = 1.0e-5;
                #[allow(clippy::cast_possible_truncation)]
                let (min_x, min_y, min_z) = (
                    (bbox[0] + DEFLATE).floor() as i32,
                    (bbox[1] + DEFLATE).floor() as i32,
                    (bbox[2] + DEFLATE).floor() as i32,
                );
                #[allow(clippy::cast_possible_truncation)]
                let (max_x, max_y, max_z) = (
                    (bbox[3] - DEFLATE).floor() as i32,
                    (bbox[4] - DEFLATE).floor() as i32,
                    (bbox[5] - DEFLATE).floor() as i32,
                );
                for z in min_z..=max_z {
                    for y in min_y..=max_y {
                        for x in min_x..=max_x {
                            let block = BlockPos::new(x, y, z);
                            let state = self.world.chunks.get(block.chunk()).map_or(0, |chunk| {
                                let x = usize::try_from(block.x.rem_euclid(16)).unwrap_or(0);
                                let z = usize::try_from(block.z.rem_euclid(16)).unwrap_or(0);
                                chunk.block(x, block.y, z)
                            });
                            if !plank_data::blocks::is_air(state) {
                                self.trigger(connection, TriggerEvent::EnterBlock(state));
                            }
                        }
                    }
                }
            }
            if location {
                self.trigger(connection, TriggerEvent::Location);
            }
            // `trackEnteredOrExitedLavaOnVehicle` reads the vehicle first: whether it
            // is in lava (the block at its position) this tick.
            let vehicle_in_lava = self
                .players
                .get(&connection)
                .and_then(Player::vehicle)
                .and_then(|vehicle| {
                    self.block_changes
                        .context
                        .entities
                        .get(vehicle)
                        .map(|entity| entity.base.pos)
                })
                .is_some_and(|vehicle_pos| {
                    let vehicle_block = BlockPos::new(
                        #[allow(clippy::cast_possible_truncation)]
                        {
                            vehicle_pos.x.floor() as i32
                        },
                        #[allow(clippy::cast_possible_truncation)]
                        {
                            vehicle_pos.y.floor() as i32
                        },
                        #[allow(clippy::cast_possible_truncation)]
                        {
                            vehicle_pos.z.floor() as i32
                        },
                    );
                    let state = self
                        .world
                        .chunks
                        .get(vehicle_block.chunk())
                        .map_or(0, |chunk| {
                            let x = usize::try_from(vehicle_block.x.rem_euclid(16)).unwrap_or(0);
                            let z = usize::try_from(vehicle_block.z.rem_euclid(16)).unwrap_or(0);
                            chunk.block(x, vehicle_block.y, z)
                        });
                    plank_game::fluids::state::fluid_state(state).is_lava()
                });
            // `trackStartFallingPosition` and the levitation trigger of `doTick`.
            let mut fires: Vec<TriggerEvent> = Vec::new();
            {
                let now = self.tick_count;
                if let Some(player) = self.players.get_mut(&connection) {
                    let living = player.living_mut();
                    if living.fall_distance > 0.0 && living.starting_to_fall_position.is_none() {
                        living.starting_to_fall_position = Some(pos);
                        if let Some(impact) = living.current_explosion_impact_pos.take() {
                            let cause = living.current_explosion_cause.take();
                            if impact.y <= pos.y {
                                fires.push(TriggerEvent::Facts {
                                    trigger: plank_game::award::trigger::FALL_AFTER_EXPLOSION,
                                    facts: Box::new(plank_game::award::TriggerFacts {
                                        start_position: Some(impact),
                                        position: Some(pos),
                                        cause,
                                        ..plank_game::award::TriggerFacts::default()
                                    }),
                                });
                            }
                        } else {
                            living.current_explosion_cause = None;
                        }
                    }
                    if living.fall_distance == 0.0
                        && let Some(start) = living.starting_to_fall_position.take()
                        && living.health > 0.0
                    {
                        fires.push(TriggerEvent::Facts {
                            trigger: plank_game::award::trigger::FALL_FROM_HEIGHT,
                            facts: Box::new(plank_game::award::TriggerFacts {
                                start_position: Some(start),
                                position: Some(pos),
                                ..plank_game::award::TriggerFacts::default()
                            }),
                        });
                    }
                    // `trackEnteredOrExitedLavaOnVehicle`: entering lava on the vehicle
                    // only records the position; every later tick in it fires.
                    if vehicle_in_lava {
                        match living.entered_lava_on_vehicle_position {
                            None => living.entered_lava_on_vehicle_position = Some(pos),
                            Some(start) => {
                                fires.push(TriggerEvent::Facts {
                                    trigger: plank_game::award::trigger::RIDE_ENTITY_IN_LAVA,
                                    facts: Box::new(plank_game::award::TriggerFacts {
                                        start_position: Some(start),
                                        position: Some(pos),
                                        ..plank_game::award::TriggerFacts::default()
                                    }),
                                });
                            }
                        }
                    } else {
                        living.entered_lava_on_vehicle_position = None;
                    }
                    if let Some((start_pos, start_time)) = living.levitation_start
                        && plank_items::registry::id_of(
                            "minecraft:mob_effect",
                            "minecraft:levitation",
                        )
                        .is_some_and(|id| living.effects.has(id))
                    {
                        let duration =
                            i32::try_from(i64::try_from(now).unwrap_or(i64::MAX) - start_time)
                                .unwrap_or(i32::MAX);
                        fires.push(TriggerEvent::Facts {
                            trigger: plank_game::award::trigger::LEVITATION,
                            facts: Box::new(plank_game::award::TriggerFacts {
                                start_position: Some(start_pos),
                                position: Some(pos),
                                duration: Some(duration),
                                ..plank_game::award::TriggerFacts::default()
                            }),
                        });
                    }
                }
            }
            for event in fires {
                self.trigger(connection, event);
            }
        }
        self.flush_awards();
    }

    /// `ServerPlayer.awardStat`: the player's counter and every objective on the
    /// statistic. The only place a statistic is awarded.
    #[allow(
        clippy::needless_pass_by_value,
        reason = "the key is used twice: for the counter and for the objectives"
    )]
    pub(in crate::game) fn award_stat(
        &mut self,
        connection: ConnectionId,
        key: plank_game::stat::StatKey,
        amount: i32,
    ) {
        let holder = self.players.get_mut(&connection).map(|player| {
            player.stats_mut().award(key.clone(), amount);
            player.name().to_owned()
        });
        if let Some(holder) = holder {
            self.mirror_stat_score(&key, &holder, StatScoreChange::Add(amount));
        }
    }

    /// `ServerPlayer.resetStat`: the counter set to zero and every objective on the
    /// statistic set to zero.
    #[allow(
        clippy::needless_pass_by_value,
        reason = "the key is used twice: for the counter and for the objectives"
    )]
    pub(in crate::game) fn reset_stat(
        &mut self,
        connection: ConnectionId,
        key: plank_game::stat::StatKey,
    ) {
        let holder = self.players.get_mut(&connection).map(|player| {
            player.stats_mut().reset(key.clone());
            player.name().to_owned()
        });
        if let Some(holder) = holder {
            self.mirror_stat_score(&key, &holder, StatScoreChange::Set(0));
        }
    }

    /// `StatsCounter.setValue`: the counter and every objective on the statistic set to
    /// `value`.
    #[allow(
        clippy::needless_pass_by_value,
        reason = "the key is used twice: for the counter and for the objectives"
    )]
    pub(in crate::game) fn set_stat(
        &mut self,
        connection: ConnectionId,
        key: plank_game::stat::StatKey,
        value: i32,
    ) {
        let holder = self.players.get_mut(&connection).map(|player| {
            player.stats_mut().set(key.clone(), value);
            player.name().to_owned()
        });
        if let Some(holder) = holder {
            self.mirror_stat_score(&key, &holder, StatScoreChange::Set(value));
        }
    }

    /// Applies the awards queued so far and sends the advancement updates and their
    /// announcements: the tail of [`Self::tick_advancements`], also run at once where a
    /// rule's own point precedes the packets around it (a hurt a shield blocked in
    /// full, whose triggers fire inside the hurt). What belongs to a player of another level
    /// waits for that level's tick.
    #[allow(clippy::too_many_lines)] // one block per award record kind, then the flush
    pub(in crate::game) fn flush_awards(&mut self) {
        let levels = &self.levels;
        let records = self
            .awards
            .take_unless(|record| levels.is_away_entity(record.player()));
        for record in records {
            match record {
                AwardRecord::Stat {
                    player,
                    key,
                    amount,
                } => {
                    if let Some(connection) = self.connection_of(player) {
                        self.award_stat(connection, key, amount);
                    }
                }
                AwardRecord::Trigger { player, trigger } => {
                    if let Some(connection) = self
                        .players
                        .iter()
                        .find(|(_, p)| p.entity_id() == player)
                        .map(|(c, _)| *c)
                    {
                        self.trigger(connection, TriggerEvent::Simple(trigger));
                    }
                }
                AwardRecord::PlacedBlock { player, pos, state } => {
                    if let Some(connection) = self
                        .players
                        .iter()
                        .find(|(_, p)| p.entity_id() == player)
                        .map(|(c, _)| *c)
                    {
                        self.trigger(connection, TriggerEvent::PlacedBlock { pos, state });
                    }
                }
                AwardRecord::ItemUsedOnBlock {
                    player,
                    pos,
                    state,
                    item,
                } => {
                    if let Some(connection) = self
                        .players
                        .iter()
                        .find(|(_, p)| p.entity_id() == player)
                        .map(|(c, _)| *c)
                    {
                        self.trigger_before_block_change(connection, pos, state, &item);
                        self.trigger(
                            connection,
                            TriggerEvent::ItemUsedOnBlock { pos, state, item },
                        );
                    }
                }
                AwardRecord::ConsumeItem { player, item } => {
                    if let Some(connection) = self
                        .players
                        .iter()
                        .find(|(_, p)| p.entity_id() == player)
                        .map(|(c, _)| *c)
                    {
                        self.trigger(connection, TriggerEvent::ConsumeItem(item));
                    }
                }
                AwardRecord::TriggerItem {
                    player,
                    trigger,
                    item,
                } => {
                    if let Some(connection) = self
                        .players
                        .iter()
                        .find(|(_, p)| p.entity_id() == player)
                        .map(|(c, _)| *c)
                    {
                        self.trigger(connection, TriggerEvent::Item { trigger, item });
                    }
                }
                AwardRecord::TriggerEntity {
                    player,
                    trigger,
                    entity_type,
                } => {
                    if let Some(connection) = self
                        .players
                        .iter()
                        .find(|(_, p)| p.entity_id() == player)
                        .map(|(c, _)| *c)
                    {
                        self.trigger(
                            connection,
                            TriggerEvent::Entity {
                                trigger,
                                entity_type,
                            },
                        );
                    }
                }
                AwardRecord::TriggerLoot { player, loot_table } => {
                    if let Some(connection) = self
                        .players
                        .iter()
                        .find(|(_, p)| p.entity_id() == player)
                        .map(|(c, _)| *c)
                    {
                        self.trigger(connection, TriggerEvent::LootGenerated(loot_table));
                    }
                }
                AwardRecord::TriggerBeacon { player, level } => {
                    if let Some(connection) = self
                        .players
                        .iter()
                        .find(|(_, p)| p.entity_id() == player)
                        .map(|(c, _)| *c)
                    {
                        self.trigger(connection, TriggerEvent::BeaconLevel(level));
                    }
                }
                AwardRecord::BredAnimals {
                    player,
                    child,
                    parent,
                    partner,
                } => {
                    if let Some(connection) = self.connection_of(player) {
                        self.trigger(
                            connection,
                            TriggerEvent::BredAnimals {
                                child,
                                parent,
                                partner,
                            },
                        );
                    }
                }
                AwardRecord::TameAnimal { player, animal } => {
                    if let Some(connection) = self.connection_of(player) {
                        self.trigger(connection, TriggerEvent::TameAnimal(animal));
                    }
                }
                AwardRecord::VillagerTrade { player } => {
                    if let Some(connection) = self.connection_of(player) {
                        self.trigger(connection, TriggerEvent::VillagerTrade);
                    }
                }
                AwardRecord::TriggerFacts {
                    player,
                    trigger,
                    facts,
                } => {
                    if let Some(connection) = self.connection_of(player) {
                        self.trigger(connection, TriggerEvent::Facts { trigger, facts });
                    }
                }
            }
        }
        let mut messages = Vec::new();
        for player in self.players.values_mut() {
            if let Some(packet) = player.advancements_mut().flush(true) {
                player.send(&packet);
            }
            for message in player.take_advancement_messages() {
                messages.push(message);
            }
        }
        for message in messages {
            let message = super::scoreboard::with_team_name(&self.scoreboard.board, message);
            super::chat::broadcast_advancement(self, message);
        }
    }

    /// Runs `event` for one player with the current world facts and the `announceAdvancements`
    /// game rule.
    pub(in crate::game) fn trigger(&mut self, connection: ConnectionId, event: TriggerEvent) {
        self.trigger_over(connection, None, event);
    }

    /// A honeycomb and a block transformer (axe, hoe, shovel) fire `item_used_on_block`
    /// before they set the new block (and `useItemOn` again after): runs that first firing
    /// over the block as it was, when this use replaced it.
    fn trigger_before_block_change(
        &mut self,
        connection: ConnectionId,
        pos: BlockPos,
        state: u16,
        item: &ItemStack,
    ) {
        use plank_items::ComponentType;

        let changes_blocks = item.item().name() == "minecraft:honeycomb"
            || item.has(ComponentType::BLOCK_TRANSFORMER);
        let now = self.block_state_or_void(pos);
        if !changes_blocks
            || plank_data::blocks::block_index(now) == plank_data::blocks::block_index(state)
        {
            return;
        }
        let event = TriggerEvent::ItemUsedOnBlock {
            pos,
            state,
            item: item.clone(),
        };
        self.trigger_over(connection, Some((pos, state)), event);
    }

    /// [`ServerState::trigger`] with `before` read in place of the block now at its position.
    fn trigger_over(
        &mut self,
        connection: ConnectionId,
        before: Option<(BlockPos, u16)>,
        event: TriggerEvent,
    ) {
        let announce = self.game_rules().get_bool("show_advancement_messages");
        let watching = matches!(&event, TriggerEvent::Facts { trigger, .. } if *trigger == plank_game::award::trigger::USING_ITEM);
        let enriched = self.enriched_player_fact(connection, watching);
        let world = TriggerWorld {
            before,
            chunks: &self.world.chunks,
            zoom_seed: self.block_changes.context.environment.biome_zoom_seed,
            generator: self.world.generator(),
        };
        if let Some(player) = self.players.get_mut(&connection) {
            trigger_with_fact(player, Some(&world), announce, event, enriched.as_ref());
        }
    }

    /// The player's fact enriched with the world facts the player predicates read: the
    /// block stepped on and the vehicle with its other passenger.
    fn enriched_player_fact(
        &mut self,
        connection: ConnectionId,
        watching: bool,
    ) -> Option<plank_game::award::EntityFact> {
        let (pos, yaw, pitch, entity_id) = {
            let player = self.players.get(&connection)?;
            (
                player.pos(),
                player.yaw(),
                player.pitch(),
                player.entity_id(),
            )
        };
        let mut fact = {
            let player = self.players.get(&connection)?;
            let inventory = player.advancement_inventory();
            let mut fact = player_fact_of(player, &inventory, pos);
            let below = BlockPos::new(
                #[allow(clippy::cast_possible_truncation)]
                {
                    pos.x.floor() as i32
                },
                #[allow(clippy::cast_possible_truncation)]
                {
                    pos.y.floor() as i32 - 1
                },
                #[allow(clippy::cast_possible_truncation)]
                {
                    pos.z.floor() as i32
                },
            );
            fact.stepping_on = self.world.chunks.get(below.chunk()).map(|chunk| {
                chunk.block(
                    usize::try_from(below.x.rem_euclid(16)).unwrap_or(0),
                    below.y,
                    usize::try_from(below.z.rem_euclid(16)).unwrap_or(0),
                )
            });
            if let Some(vehicle_id) = player.vehicle() {
                fact.vehicle_type =
                    self.entity_type_name(plank_game::entity::EntityRef::Stored(vehicle_id));
                if let Some(vehicle) = self.block_changes.context.entities.get(vehicle_id) {
                    fact.passenger_type = vehicle
                        .base
                        .passenger_ids
                        .iter()
                        .copied()
                        .find(|&id| id != player.entity_id())
                        .and_then(|id| {
                            self.entity_type_name(plank_game::entity::EntityRef::Stored(id))
                        });
                }
            }
            fact
        };
        if watching {
            fact.looking_at_type = self.looking_at_type(connection, pos, yaw, pitch, entity_id);
        }
        Some(fact)
    }

    /// `PlayerPredicate.lookingAt`: the type of the nearest non-spectator entity on the
    /// player's eye ray (100 blocks), when the line of sight to it is clear.
    fn looking_at_type(
        &mut self,
        connection: ConnectionId,
        feet: Vec3,
        yaw: f32,
        pitch: f32,
        entity_id: i32,
    ) -> Option<String> {
        // The player's eye position for its pose and scale (`getEyePosition`).
        let eye_height = self
            .players
            .get(&connection)
            .map_or(1.620_000_004_768_371_6, super::player::Player::eye_height);
        let eye = Vec3::new(feet.x, feet.y + eye_height, feet.z);
        let view = plank_game::interaction::clip::view_vector(pitch, yaw);
        let to = Vec3::new(
            eye.x + view.x * 100.0,
            eye.y + view.y * 100.0,
            eye.z + view.z * 100.0,
        );
        let aabb = [
            eye.x.min(to.x) - 1.0,
            eye.y.min(to.y) - 1.0,
            eye.z.min(to.z) - 1.0,
            eye.x.max(to.x) + 1.0,
            eye.y.max(to.y) + 1.0,
            eye.z.max(to.z) + 1.0,
        ];
        let mut best: Option<(f64, String)> = None;
        let mut consider = |t: f64, entity_type: String| {
            if best.as_ref().is_none_or(|(at, _)| t < *at) {
                best = Some((t, entity_type));
            }
        };
        let store = &self.block_changes.context.entities;
        for id in store.entities_in(&aabb, |entity| entity.base.is_alive()) {
            let Some(entity) = store.get(id) else {
                continue;
            };
            if let Some(t) = ray_box(eye, view, entity.base.bounding_box()) {
                consider(
                    t,
                    plank_game::entity::types::type_name(entity.base.type_id)
                        .unwrap_or("minecraft:unknown")
                        .to_owned(),
                );
            }
        }
        for other in self.players.values() {
            if other.entity_id() == entity_id || other.is_spectator() {
                continue;
            }
            let p = other.pos();
            let b = [p.x - 0.3, p.y, p.z - 0.3, p.x + 0.3, p.y + 1.8, p.z + 0.3];
            if let Some(t) = ray_box(eye, view, b) {
                consider(t, "minecraft:player".to_owned());
            }
        }
        let (t, entity_type) = best?;
        let end = Vec3::new(eye.x + view.x * t, eye.y + view.y * t, eye.z + view.z * t);
        let world_blocks = self.level_blocks();
        if let Some(hit) =
            plank_game::interaction::clip::clip_collider(&world_blocks, eye, end, false)
        {
            let dist = (hit.location.x - eye.x).powi(2)
                + (hit.location.y - eye.y).powi(2)
                + (hit.location.z - eye.z).powi(2);
            if dist.sqrt() < t - 1e-4 {
                return None;
            }
        }
        Some(entity_type)
    }

    /// Runs `event` at the rule's call site (`awardKillScore`): rewards, the level-up sound
    /// and the chat announcements go out at once, before the event's other packets (unlike
    /// the deferred drains in [`Self::tick_advancements`]).
    pub(in crate::game) fn trigger_now(&mut self, connection: ConnectionId, event: TriggerEvent) {
        self.trigger(connection, event);
        self.play_level_up(connection);
        self.send_pending_advancement_messages(connection);
    }

    /// Sends the queued advancement chat announcements of `connection` now.
    pub(in crate::game) fn send_pending_advancement_messages(&mut self, connection: ConnectionId) {
        let Some(player) = self.players.get_mut(&connection) else {
            return;
        };
        let messages = player.take_advancement_messages();
        for message in messages {
            let message = super::scoreboard::with_team_name(&self.scoreboard.board, message);
            super::chat::broadcast_advancement(self, message);
        }
    }

    /// `ServerGamePacketListenerImpl.handleSeenAdvancements`: opening a tab tells the
    /// advancement screen which root to show (`PlayerAdvancements.setSelectedTab`); closing
    /// the screen sends nothing.
    pub(in crate::game) fn seen_advancements(
        &mut self,
        connection: ConnectionId,
        action: SeenAdvancementsAction,
        tab: Option<&Identifier>,
    ) {
        if action != SeenAdvancementsAction::OpenedTab {
            return;
        }
        let Some(id) = tab else {
            return;
        };
        let Some(a) = AdvancementManager::vanilla().by_id(id.as_str()) else {
            return;
        };
        let Some(player) = self.players.get_mut(&connection) else {
            return;
        };
        if let Some(packet) = player.advancements_mut().set_selected_tab(a) {
            player.send(&packet);
        }
    }

    /// A player killed a mob: its `killed` statistic and its `player_killed_entity`
    /// advancement trigger (`ServerPlayer.awardKillScore`).
    #[allow(
        clippy::too_many_arguments,
        reason = "one argument per fact of the kill"
    )]
    pub(in crate::game) fn player_killed_mob(
        &mut self,
        player: i32,
        victim_uuid: u128,
        entity_type: &str,
        victim_pos: Vec3,
        source: &plank_game::living::damage::DamageSource,
        direct_entity_type: Option<&str>,
        source_entity_type: Option<&str>,
        weapon: Option<&ItemStack>,
    ) {
        let Some(connection) = self.connection_of(player) else {
            return;
        };
        let entity_fact = self.players.get(&connection).map(|p| {
            let from = p.pos();
            plank_game::award::EntityFact {
                entity_type: entity_type.to_owned(),
                position: Some(victim_pos),
                distance_delta: Some(Vec3::new(
                    victim_pos.x - from.x,
                    victim_pos.y - from.y,
                    victim_pos.z - from.z,
                )),
                ..plank_game::award::EntityFact::default()
            }
        });
        // `Player.killedEntity`, asked of the entity behind the killing blow: a player who
        // only has the kill credit (a mob that withers after the hit) gets no typed stat.
        if source.causing == Some(plank_game::entity::EntityRef::Player(player)) {
            self.award_stat(
                connection,
                StatKey::new(plank_game::stat::StatKind::Killed, entity_type),
                1,
            );
        }
        // `ServerPlayer.awardKillScore`: a non-player victim also counts `mob_kills`.
        self.award_stat(
            connection,
            StatKey::custom(plank_game::stat::custom::MOB_KILLS),
            1,
        );
        // The kill-count criteria (`ServerPlayer.awardKillScore`): total kills, and a
        // team-kill when the victim's team has a color.
        let killer_name = self.players.get(&connection).map(|p| p.name().to_owned());
        if let Some(killer_name) = killer_name {
            self.increment_criteria_score("totalKillCount", &killer_name);
            let victim_holder = uuid::Uuid::from_u128(victim_uuid).to_string();
            if let Some(color) = self
                .scoreboard
                .board
                .player_team(&victim_holder)
                .and_then(|team| team.color)
            {
                self.increment_criteria_score(&format!("teamkill.{}", color.name()), &killer_name);
            }
        }
        self.trigger_now(
            connection,
            TriggerEvent::KilledEntity {
                entity_type: entity_type.to_owned(),
                entity_fact,
                killing_blow: Some(source.kind.clone()),
                direct_entity_type: direct_entity_type.map(str::to_owned),
                source_entity_type: source_entity_type.map(str::to_owned),
                is_direct: source.causing == source.direct,
                weapon: weapon.cloned(),
            },
        );
    }
}

// ---------------------------------------------------------------------------------------------
// Trigger events
// ---------------------------------------------------------------------------------------------

/// What happened, for the advancement triggers. Each variant names the trigger ids it fires.
#[allow(
    dead_code,
    reason = "the variants are fired by rules as they are implemented; the engine evaluates them all"
)]
#[derive(Debug, Clone)]
pub enum TriggerEvent {
    /// A player inventory slot changed (the changed stack).
    InventoryChanged(Option<ItemStack>),
    /// A player ticked (the `tick` trigger).
    Tick,
    /// A player stands in a block.
    EnterBlock(u16),
    /// A recipe became known.
    RecipeUnlocked(String),
    /// A recipe was crafted, with its ingredients when known.
    RecipeCrafted {
        /// The recipe id.
        recipe: String,
        /// The consumed ingredients.
        ingredients: Vec<ItemStack>,
    },
    /// An item was consumed (eaten, drunk, ...).
    ConsumeItem(ItemStack),
    /// An item was used.
    UsedItem(ItemStack),
    /// A bucket was filled.
    FilledBucket(ItemStack),
    /// An item's durability changed.
    ItemDurabilityChanged {
        /// The item after the change.
        item: ItemStack,
        /// The remaining durability.
        durability: i32,
    },
    /// A player killed an entity.
    KilledEntity {
        /// The victim's entity type.
        entity_type: String,
        /// The victim's fact (its distance from the killer), when known.
        entity_fact: Option<plank_game::award::EntityFact>,
        /// The killing blow's damage type.
        killing_blow: Option<String>,
        /// The direct entity's type (the projectile or the attacker).
        direct_entity_type: Option<String>,
        /// The causing entity's type (the shooter or the attacker).
        source_entity_type: Option<String>,
        /// Whether the causing entity is the direct entity (`DamageSource.isDirect`).
        is_direct: bool,
        /// The weapon.
        weapon: Option<ItemStack>,
    },
    /// A player was killed by an entity.
    KilledByEntity(String),
    /// A player hurt an entity.
    HurtEntity(Option<String>),
    /// A player was hurt by an entity.
    HurtByEntity(Option<String>),
    /// Two animals bred.
    BredAnimals {
        /// The child's entity type.
        child: Option<String>,
        /// The parent's entity type.
        parent: String,
        /// The partner's entity type.
        partner: String,
    },
    /// An animal was tamed.
    TameAnimal(plank_game::award::EntityFact),
    /// A villager traded.
    VillagerTrade,
    /// A block was placed.
    PlacedBlock {
        /// Where.
        pos: BlockPos,
        /// The placed state.
        state: u16,
    },
    /// An item was used on a block.
    ItemUsedOnBlock {
        /// Where.
        pos: BlockPos,
        /// The block's state.
        state: u16,
        /// The item used.
        item: ItemStack,
    },
    /// The player moved (the `location` trigger).
    Location,
    /// The player changed dimension.
    ChangedDimension {
        /// The dimension left.
        from: String,
        /// The dimension entered.
        to: String,
    },
    /// The player slept in a bed.
    SleptInBed,
    /// An entity was summoned.
    SummonedEntity(String),
    /// Container loot was generated for the player.
    LootGenerated(String),
    /// A beacon was constructed at a level.
    BeaconLevel(i32),
    /// A target block was hit with a signal strength.
    TargetHit(i32),
    /// A distance-based trigger (`levitation`, `nether_travel`, ...).
    Distance {
        /// The trigger id.
        trigger: &'static str,
        /// The distance.
        distance: f64,
    },
    /// A count-based trigger (`spear_mobs`).
    Count {
        /// The trigger id.
        trigger: &'static str,
        /// The count.
        count: i32,
    },
    /// A trigger whose condition reads the item involved (`fishing_rod_hooked`'s catch).
    Item {
        /// The trigger id.
        trigger: &'static str,
        /// The item.
        item: ItemStack,
    },
    /// A trigger whose condition reads the entity type involved (`fishing_rod_hooked`'s
    /// hooked entity).
    Entity {
        /// The trigger id.
        trigger: &'static str,
        /// The entity type.
        entity_type: String,
    },
    /// Another trigger with no conditions of its own (`hero_of_the_village`, ...).
    Simple(&'static str),
    /// A trigger whose conditions read entity, damage, distance or effect facts.
    Facts {
        /// The trigger id.
        trigger: &'static str,
        /// What the call site saw.
        facts: Box<plank_game::award::TriggerFacts>,
    },
}

/// The world facts the block predicates read.
pub struct TriggerWorld<'a> {
    /// A block read as it was before the change that fired the trigger.
    pub before: Option<(BlockPos, u16)>,
    /// The level's chunks.
    pub chunks: &'a super::chunks::ChunkManager,
    /// The level's hashed biome seed (`BiomeManager.biomeZoomSeed`).
    pub zoom_seed: i64,
    /// The level's generator, for the structures piece lookup.
    pub generator: &'a dyn plank_ports::ChunkGenerator,
}

impl TriggerWorld<'_> {
    /// Runs `read` on the level's loaded chunks as the triggers read them.
    fn with_source<R>(
        &self,
        read: impl FnOnce(&plank_game::advancement::ChunkSource<'_>) -> R,
    ) -> R {
        let chunk_at = |pos| self.chunks.get(pos);
        read(&plank_game::advancement::ChunkSource {
            chunk_at: &chunk_at,
            zoom_seed: self.zoom_seed,
        })
    }
}

impl BlockSource for TriggerWorld<'_> {
    fn block_at(&self, pos: BlockPos) -> Option<u16> {
        match self.before {
            Some((at, state)) if at == pos => Some(state),
            _ => self.with_source(|source| source.block_at(pos)),
        }
    }

    fn biome_at(&self, pos: BlockPos) -> Option<u32> {
        self.with_source(|source| source.biome_at(pos))
    }

    fn in_structure(&self, pos: BlockPos, structures: &[plank_types::Identifier]) -> Option<bool> {
        // `LocationPredicate.matches` reads structures only for a loaded chunk.
        self.chunks.get(pos.chunk())?;
        Some(
            self.generator
                .structure_has_piece_at(pos, structures, &|chunk| self.chunks.get(chunk)),
        )
    }
}

/// The trigger ids one event fires.
#[allow(clippy::match_same_arms)] // one arm per event, named like the trigger it fires
fn trigger_ids(event: &TriggerEvent) -> Vec<&'static str> {
    match event {
        TriggerEvent::InventoryChanged(_) => vec!["minecraft:inventory_changed"],
        TriggerEvent::Tick => vec!["minecraft:tick"],
        TriggerEvent::EnterBlock(_) => vec!["minecraft:enter_block"],
        TriggerEvent::RecipeUnlocked(_) => vec!["minecraft:recipe_unlocked"],
        TriggerEvent::RecipeCrafted { .. } => vec!["minecraft:recipe_crafted"],
        TriggerEvent::ConsumeItem(_) => vec!["minecraft:consume_item"],
        TriggerEvent::UsedItem(_) => vec!["minecraft:using_item"],
        TriggerEvent::FilledBucket(_) => vec!["minecraft:filled_bucket"],
        TriggerEvent::ItemDurabilityChanged { .. } => vec!["minecraft:item_durability_changed"],
        TriggerEvent::KilledEntity { .. } => vec!["minecraft:player_killed_entity"],
        TriggerEvent::KilledByEntity(_) => vec!["minecraft:entity_killed_player"],
        TriggerEvent::HurtEntity(_) => vec!["minecraft:player_hurt_entity"],
        TriggerEvent::HurtByEntity(_) => vec!["minecraft:entity_hurt_player"],
        TriggerEvent::BredAnimals { .. } => vec!["minecraft:bred_animals"],
        TriggerEvent::TameAnimal(_) => vec!["minecraft:tame_animal"],
        TriggerEvent::VillagerTrade => vec!["minecraft:villager_trade"],
        TriggerEvent::PlacedBlock { .. } => vec!["minecraft:placed_block"],
        TriggerEvent::ItemUsedOnBlock { .. } => vec!["minecraft:item_used_on_block"],
        TriggerEvent::Location => vec!["minecraft:location"],
        TriggerEvent::ChangedDimension { .. } => vec!["minecraft:changed_dimension"],
        TriggerEvent::SleptInBed => vec!["minecraft:slept_in_bed"],
        TriggerEvent::SummonedEntity(_) => vec!["minecraft:summoned_entity"],
        TriggerEvent::LootGenerated(_) => vec!["minecraft:player_generates_container_loot"],
        TriggerEvent::BeaconLevel(_) => vec!["minecraft:construct_beacon"],
        TriggerEvent::TargetHit(_) => vec!["minecraft:target_hit"],
        TriggerEvent::Distance { trigger, .. }
        | TriggerEvent::Count { trigger, .. }
        | TriggerEvent::Item { trigger, .. }
        | TriggerEvent::Entity { trigger, .. }
        | TriggerEvent::Facts { trigger, .. }
        | TriggerEvent::Simple(trigger) => vec![trigger],
    }
}

/// Runs `event` for `player`: matches its criteria, grants them, applies the rewards and
/// queues the announcements. `world` supplies block and biome reads when the predicate needs
/// them; `announce` is the `announceAdvancements` game rule.
pub(crate) fn trigger(
    player: &mut Player,
    world: Option<&TriggerWorld<'_>>,
    announce: bool,
    event: TriggerEvent,
) -> usize {
    trigger_with_fact(player, world, announce, event, None)
}

/// [`trigger`] with the player's fact supplied by the caller (the world entry enriches
/// it with the vehicle and the stepped-on block).
pub(crate) fn trigger_with_fact(
    player: &mut Player,
    world: Option<&TriggerWorld<'_>>,
    announce: bool,
    event: TriggerEvent,
    player_fact_override: Option<&plank_game::award::EntityFact>,
) -> usize {
    let mut granted_total = 0;
    let mut queue = VecDeque::from([event]);
    while let Some(event) = queue.pop_front() {
        let now = now_ms();
        let manager = AdvancementManager::vanilla();
        let ids = trigger_ids(&event);
        for id in &ids {
            let mut candidates: Vec<(AdvancementIdx, usize)> = Vec::new();
            if *id == "minecraft:inventory_changed" {
                let item = match &event {
                    TriggerEvent::InventoryChanged(stack) => stack.as_ref().map(ItemStack::item),
                    _ => None,
                };
                candidates.extend(manager.inventory_candidates(item));
            } else if *id == "minecraft:recipe_unlocked" || *id == "minecraft:recipe_crafted" {
                if let TriggerEvent::RecipeUnlocked(recipe)
                | TriggerEvent::RecipeCrafted { recipe, .. } = &event
                {
                    candidates.extend(
                        manager
                            .recipe_criteria(recipe)
                            .iter()
                            .filter(|(a, c)| {
                                manager
                                    .criterion(*a, *c)
                                    .is_some_and(|criterion| criterion.trigger == *id)
                            })
                            .copied(),
                    );
                }
            } else {
                candidates.extend(manager.trigger_criteria(id).iter().copied());
            }
            candidates.sort_unstable();
            candidates.dedup();

            // `SimpleCriterionTrigger.trigger`: first every listener that matches is
            // collected (the keys of the player's map for this trigger), in the map's order...
            let mut matched = Vec::new();
            let inventory = player.advancement_inventory();
            let dimension = player.level().name().unwrap_or("minecraft:overworld");
            let position = player.pos();
            let game_mode = player.game_mode();
            let player_fact = player_fact_override
                .cloned()
                .unwrap_or_else(|| player_fact_of(player, &inventory, position));
            for (a, c) in candidates {
                // Only a key of the map listens: not an obtained criterion, not a done
                // advancement.
                if !player.advancements().listening(a, c) {
                    continue;
                }
                let Some(criterion) = manager.criterion(a, c) else {
                    continue;
                };
                let context = context_for(
                    &inventory,
                    dimension,
                    position,
                    game_mode,
                    world,
                    &event,
                    Some(&player_fact),
                );
                if criterion.matches(&context) {
                    matched.push((a, c));
                }
            }
            player
                .advancements()
                .sort_in_listener_order(id, &mut matched);
            // ... then they are awarded one by one: each award grants its criterion and, when
            // that completes the advancement, its rewards and announcement (and whatever
            // those trigger) before the next award.
            granted_total += matched.len();
            for (a, c) in matched {
                let (changed, became_done) = player.advancements_mut().grant(a, c, now);
                if changed && became_done {
                    apply_rewards(player, announce, a);
                }
            }
        }
    }
    granted_total
}

/// The entry distance of the ray `eye + t·dir` into the box `[min, max]`, when it hits.
fn ray_box(eye: Vec3, dir: Vec3, b: [f64; 6]) -> Option<f64> {
    let mut tmin = 0.0f64;
    let mut tmax = f64::INFINITY;
    for (origin, direction, min, max) in [
        (eye.x, dir.x, b[0], b[3]),
        (eye.y, dir.y, b[1], b[4]),
        (eye.z, dir.z, b[2], b[5]),
    ] {
        if direction.abs() < 1e-12 {
            if origin < min || origin > max {
                return None;
            }
        } else {
            let mut t1 = (min - origin) / direction;
            let mut t2 = (max - origin) / direction;
            if t1 > t2 {
                std::mem::swap(&mut t1, &mut t2);
            }
            tmin = tmin.max(t1);
            tmax = tmax.min(t2);
            if tmax < tmin {
                return None;
            }
        }
    }
    (tmax >= 0.0).then_some(tmin.max(0.0))
}

/// The player's active effects as trigger facts (`EffectsChangedTrigger`).
pub(in crate::game) fn effect_facts_of(player: &Player) -> Vec<plank_game::award::EffectFact> {
    let registry = plank_data::registry::synced_registry("minecraft:mob_effect");
    player
        .living()
        .effects
        .active
        .values()
        .filter_map(|instance| {
            let name = registry
                .and_then(|registry| registry.entries.get(instance.effect as usize))
                .copied()?;
            Some(plank_game::award::EffectFact {
                effect: name.to_owned(),
                amplifier: instance.amplifier,
                duration: instance.duration,
                ambient: instance.ambient,
                visible: instance.visible,
            })
        })
        .collect()
}

/// The player's own facts for the player predicates (`equipment`, `stepping_on` is added
/// by the world's trigger entry, `vehicle` and `looking_at` likewise): the type, the
/// position and the equipment slots of the 41 inventory slots.
fn player_fact_of(
    player: &Player,
    inventory: &[ItemStack],
    position: Vec3,
) -> plank_game::award::EntityFact {
    let slot = |index: usize| inventory.get(index).cloned().unwrap_or_default();
    plank_game::award::EntityFact {
        entity_type: "minecraft:player".to_owned(),
        equipment: vec![
            ("mainhand".to_owned(), player.main_hand_stack()),
            ("offhand".to_owned(), slot(40)),
            ("feet".to_owned(), slot(36)),
            ("legs".to_owned(), slot(37)),
            ("chest".to_owned(), slot(38)),
            ("head".to_owned(), slot(39)),
        ],
        position: Some(position),
        on_ground: Some(player.on_ground()),
        ..plank_game::award::EntityFact::default()
    }
}

#[allow(
    clippy::too_many_lines,
    reason = "one arm per trigger event, like Criterion::matches"
)]
fn context_for<'a>(
    inventory: &'a [ItemStack],
    dimension: &'a str,
    position: Vec3,
    game_mode: plank_types::GameMode,
    world: Option<&'a TriggerWorld<'a>>,
    event: &'a TriggerEvent,
    player_fact: Option<&'a plank_game::award::EntityFact>,
) -> TriggerContext<'a> {
    let mut context = TriggerContext::new(dimension);
    context.inventory = inventory;
    context.slots_occupied =
        i32::try_from(inventory.iter().filter(|s| !s.is_empty()).count()).unwrap_or(i32::MAX);
    context.slots_empty =
        i32::try_from(inventory.iter().filter(|s| s.is_empty()).count()).unwrap_or(i32::MAX);
    context.slots_full = i32::try_from(
        inventory
            .iter()
            .filter(|s| !s.is_empty() && s.count() >= s.max_stack_size())
            .count(),
    )
    .unwrap_or(i32::MAX);
    context.position = position;
    context.player_fact = player_fact;
    context.game_mode = Some(game_mode);
    if let Some(world) = world {
        context.blocks = Some(world);
    }
    match event {
        TriggerEvent::InventoryChanged(stack) => context.changed_item = stack.as_ref(),
        TriggerEvent::EnterBlock(state) => context.block_state = Some(*state),
        TriggerEvent::RecipeUnlocked(recipe) => context.recipe = Some(recipe),
        TriggerEvent::RecipeCrafted {
            recipe,
            ingredients,
        } => {
            context.recipe = Some(recipe);
            context.ingredients = ingredients;
        }
        TriggerEvent::ConsumeItem(stack)
        | TriggerEvent::UsedItem(stack)
        | TriggerEvent::FilledBucket(stack) => context.item = Some(stack),
        TriggerEvent::ItemDurabilityChanged { item, durability } => {
            context.item = Some(item);
            context.durability = Some(*durability);
        }
        TriggerEvent::KilledEntity {
            entity_type,
            entity_fact,
            killing_blow,
            direct_entity_type,
            source_entity_type,
            is_direct,
            weapon,
        } => {
            context.entity_type = Some(entity_type);
            context.entity_fact = entity_fact.as_ref();
            context.damage_type = killing_blow.as_deref();
            context.direct_entity_type = direct_entity_type.as_deref();
            context.source_entity_type = source_entity_type.as_deref();
            context.damage_is_direct = Some(*is_direct);
            context.tool = weapon.as_ref();
        }
        TriggerEvent::KilledByEntity(entity_type)
        | TriggerEvent::Entity { entity_type, .. }
        | TriggerEvent::SummonedEntity(entity_type) => context.entity_type = Some(entity_type),
        TriggerEvent::TameAnimal(fact) => {
            context.entity_fact = Some(fact);
            context.entity_type = Some(&fact.entity_type);
        }
        TriggerEvent::HurtEntity(damage_type) | TriggerEvent::HurtByEntity(damage_type) => {
            context.damage_type = damage_type.as_deref();
        }
        TriggerEvent::BredAnimals {
            child,
            parent,
            partner,
        } => {
            context.child_type = child.as_deref();
            context.parent_type = Some(parent);
            context.partner_type = Some(partner);
        }
        TriggerEvent::PlacedBlock { pos, state } => {
            context.position = Vec3::new(f64::from(pos.x), f64::from(pos.y), f64::from(pos.z));
            context.block_state = Some(*state);
        }
        TriggerEvent::ItemUsedOnBlock { pos, state, item } => {
            context.position = Vec3::new(f64::from(pos.x), f64::from(pos.y), f64::from(pos.z));
            context.block_state = Some(*state);
            context.item = Some(item);
            context.tool = Some(item);
        }
        TriggerEvent::ChangedDimension { from, to } => {
            context.from_dimension = Some(from);
            context.to_dimension = Some(to);
        }
        TriggerEvent::LootGenerated(table) => context.loot_table = Some(table),
        TriggerEvent::BeaconLevel(level) => context.level = Some(*level),
        TriggerEvent::TargetHit(signal) => context.signal_strength = Some(*signal),
        TriggerEvent::Distance { distance, .. } => context.distance = Some(*distance),
        TriggerEvent::Count { count, .. } => context.count = Some(*count),
        TriggerEvent::Item { item, .. } => context.item = Some(item),
        TriggerEvent::Facts { facts, .. } => fill_trigger_facts(&mut context, facts),
        TriggerEvent::Tick
        | TriggerEvent::VillagerTrade
        | TriggerEvent::Location
        | TriggerEvent::SleptInBed
        | TriggerEvent::Simple(_) => {}
    }
    context
}

/// Copies one facts-carrying event into its context.
fn fill_trigger_facts<'a>(
    context: &mut TriggerContext<'a>,
    facts: &'a plank_game::award::TriggerFacts,
) {
    context.item = facts.item.as_ref();
    context.tool = facts.tool.as_ref().or(facts.item.as_ref());
    context.entity_fact = facts.entity.as_ref();
    if let Some(entity) = facts.entity.as_ref() {
        context.entity_type = Some(&entity.entity_type);
    }
    context.victims = &facts.victims;
    context.unique_entity_types = facts.unique_entity_types;
    context.bystander = facts.bystander.as_ref();
    context.lightning = facts.lightning.as_ref();
    context.projectile = facts.projectile.as_ref();
    context.source_fact = facts.source_entity.as_ref();
    context.cause_fact = facts.cause.as_ref();
    context.zombie_fact = facts.zombie.as_ref();
    context.villager_fact = facts.villager.as_ref();
    if let Some(damage) = facts.damage.as_ref() {
        context.damage_type = Some(&damage.damage_type);
        context.direct_fact = damage.direct.as_ref();
        context.direct_entity_type = damage.direct.as_ref().map(|d| d.entity_type.as_str());
        context.damage_source_fact = damage.source.as_ref();
        context.source_entity_type = damage.source.as_ref().map(|s| s.entity_type.as_str());
        context.damage_is_direct = Some(damage.is_direct);
        context.damage_dealt = Some(f64::from(damage.dealt));
        context.damage_taken = Some(f64::from(damage.taken));
        context.damage_blocked = Some(damage.blocked);
    }
    context.effects = &facts.effects;
    context.start_position = facts.start_position;
    if let Some(pos) = facts.position {
        context.position = pos;
    }
    context.block_state = facts.block_state;
    context.duration = facts.duration;
    context.count = facts.count;
    context.signal_strength = facts.signal_strength;
    context.num_bees = facts.num_bees;
    context.level = facts.level;
    context.recipe = facts.recipe.as_deref();
    context.ingredients = &facts.ingredients;
    context.potion = facts.potion.as_deref();
    context.enchant_levels = facts.levels;
    context.distance = facts.distance;
}

/// Grants an advancement's rewards and announces it (`AdvancementRewards.grant` and the
/// display's chat message).
fn apply_rewards(player: &mut Player, announce: bool, a: AdvancementIdx) {
    let manager = AdvancementManager::vanilla();
    let Some(advancement) = manager.get(a) else {
        return;
    };
    if advancement.rewards.experience != 0 {
        player
            .living_mut()
            .experience
            .give_points(advancement.rewards.experience);
    }
    for recipe in &advancement.rewards.recipes {
        if let Some(recipe) = plank_game::recipe::manager().by_id(recipe) {
            // `ServerPlayer.awardRecipesByKey` adds the recipe to the book and fires the
            // `recipe_unlocked` trigger of every listener.
            super::recipes::award(player, &[recipe], announce);
        }
    }
    if let Some(display) = &advancement.display
        && display.announce_to_chat
        && announce
    {
        player.push_advancement_message(TextComponent::translatable(
            format!("chat.type.advancement.{}", display.frame.name()),
            vec![
                super::chat::display_name(player.name(), player.uuid()),
                advancement_name(advancement),
            ],
        ));
    }
}

/// The advancement's decorated name (`Advancement.name`): its title in square brackets,
/// colored by frame, with a hover tooltip (title and description), or the id.
pub(crate) fn advancement_name(
    advancement: &plank_game::advancement::Advancement,
) -> TextComponent {
    let Some(display) = &advancement.display else {
        return TextComponent::text(advancement.id.clone());
    };
    let color = match display.frame {
        Frame::Task | Frame::Goal => NamedColor::Green,
        Frame::Challenge => NamedColor::DarkPurple,
    };
    // `decorateName`: the tooltip is the title in the frame's color, then a newline and the
    // description; the title carries it as its hover event.
    let mut tooltip = display.title.clone();
    tooltip.style.color = Some(TextColor::Named(color));
    tooltip.extra.push(TextComponent::text("\n"));
    tooltip.extra.push(display.description.clone());
    let mut title = display.title.clone();
    title.style.hover_event = Some(HoverEvent::ShowText(Box::new(tooltip)));
    let mut name = TextComponent::translatable("chat.square_brackets", vec![title]);
    name.style.color = Some(TextColor::Named(color));
    name
}

/// The advancements a mode selects around `a`: `a` itself, its ancestors when `parents`, and
/// its descendants when `children` (vanilla's order: ancestors nearest first, then `a`, then
/// the children depth first).
pub(crate) fn select(a: AdvancementIdx, children: bool, parents: bool) -> Vec<AdvancementIdx> {
    let manager = AdvancementManager::vanilla();
    let mut out = Vec::new();
    if parents {
        let mut node = manager.get(a).and_then(|advancement| advancement.parent);
        while let Some(parent) = node {
            out.push(parent);
            node = manager
                .get(parent)
                .and_then(|advancement| advancement.parent);
        }
    }
    out.push(a);
    if children {
        fn add(manager: &AdvancementManager, a: AdvancementIdx, out: &mut Vec<AdvancementIdx>) {
            if let Some(advancement) = manager.get(a) {
                for &child in &advancement.children {
                    out.push(child);
                    add(manager, child, out);
                }
            }
        }
        add(manager, a, &mut out);
    }
    out
}

/// Grants or revokes one criterion by name (the `/advancement ... <criterion>` command).
/// Returns whether it changed.
pub(crate) fn set_criterion(
    player: &mut Player,
    a: AdvancementIdx,
    name: &str,
    grant: bool,
    announce: bool,
) -> bool {
    let Some(advancement) = AdvancementManager::vanilla().get(a) else {
        return false;
    };
    let Some(c) = advancement.criterion(name) else {
        return false;
    };
    if grant {
        let (changed, became_done) = player.advancements_mut().grant(a, c, now_ms());
        if became_done {
            apply_rewards(player, announce, a);
        }
        changed
    } else {
        player.advancements_mut().revoke(a, c)
    }
}

/// Grants or revokes advancement `a` (the `/advancement` command), one criterion at a time.
/// Returns how many criteria changed.
pub(crate) fn set_advancement(
    player: &mut Player,
    a: AdvancementIdx,
    grant: bool,
    announce: bool,
) -> i32 {
    let manager = AdvancementManager::vanilla();
    let Some(advancement) = manager.get(a) else {
        return 0;
    };
    let count = advancement.criteria.len();
    let mut changed = 0;
    if grant {
        // `Action.GRANT.perform`: an advancement already done grants nothing at all.
        if player.advancements().is_done(a) {
            return 0;
        }
        for c in 0..count {
            let (did, became_done) = player.advancements_mut().grant(a, c, now_ms());
            if did {
                changed += 1;
                if became_done {
                    apply_rewards(player, announce, a);
                }
            }
        }
    } else {
        for c in 0..count {
            if player.advancements_mut().revoke(a, c) {
                changed += 1;
            }
        }
    }
    changed
}

// ---------------------------------------------------------------------------------------------
// JSON values
// ---------------------------------------------------------------------------------------------

/// Milliseconds since the epoch.
fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

/// Parses a stored criterion time: our own `yyyy-MM-dd HH:mm:ss +0000` form or a millisecond
/// number.
fn parse_obtained(value: &Value) -> Obtained {
    if let Some(number) = value.as_i64() {
        return Some(number);
    }
    let text = value.as_str()?;
    parse_instant(text)
}

fn parse_instant(text: &str) -> Option<i64> {
    let bytes = text.as_bytes();
    if bytes.len() < 19 {
        return None;
    }
    let number = |range: std::ops::Range<usize>| text.get(range)?.parse::<i64>().ok();
    let year = number(0..4)?;
    let month = number(5..7)?;
    let day = number(8..10)?;
    let hour = number(11..13)?;
    let minute = number(14..16)?;
    let second = number(17..19)?;
    let days = days_from_civil(year, month, day);
    let offset = text
        .get(20..)
        .and_then(|rest| {
            let rest = rest.trim();
            let sign = match rest.as_bytes().first()? {
                b'+' => 1,
                b'-' => -1,
                _ => return None,
            };
            let digits: String = rest[1..].chars().filter(char::is_ascii_digit).collect();
            if digits.len() < 4 {
                return None;
            }
            let hours = digits[0..2].parse::<i64>().ok()?;
            let minutes = digits[2..4].parse::<i64>().ok()?;
            Some(sign * (hours * 3600 + minutes * 60))
        })
        .unwrap_or(0);
    let seconds = days * 86_400 + hour * 3600 + minute * 60 + second - offset;
    Some(seconds * 1000)
}

fn format_obtained(millis: i64) -> String {
    let seconds = millis.div_euclid(1000);
    let days = seconds.div_euclid(86_400);
    let rest = seconds.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    let (hour, minute, second) = (rest / 3600, (rest % 3600) / 60, rest % 60);
    format!("{year:04}-{month:02}-{day:02} {hour:02}:{minute:02}:{second:02} +0000")
}

/// Days since the epoch to a civil date (Howard Hinnant's algorithm).
fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }, m, d)
}

/// A civil date to days since the epoch.
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = if month > 2 { month - 3 } else { month + 9 };
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::tests::{Channel, Recorder, pump, state_with};
    use crate::game::{Inbound, ServerState};
    use plank_items::ItemId;
    use plank_ports::testing::MemoryStorage;
    use plank_ports::{JoinRequest, SpawnPoint, WorldInfo};
    use plank_types::{ChunkPos, Difficulty, GameProfile};
    use std::sync::Arc;
    use std::time::Instant;

    #[test]
    fn instants_round_trip() {
        for millis in [0, 1_000, 1_763_155_301_000, 1_800_000_000_000] {
            let text = format_obtained(millis);
            assert_eq!(parse_instant(&text), Some(millis), "{text}");
        }
        // Paper's file form.
        assert_eq!(
            parse_instant("2026-11-14 20:21:41 +0000"),
            Some(1_794_687_701_000)
        );
        assert_eq!(parse_instant("nope"), None);
    }

    #[test]
    fn progress_loads_and_saves() {
        plank_mojang::testing::install_registries().expect("official server jar");
        let json = r#"{"minecraft:story/root":{"criteria":{"crafting_table":"2026-11-14 20:21:41 +0000"},"done":true},"DataVersion":5023}"#;
        let state = PlayerAdvancements::load(Some(json));
        let root = AdvancementManager::vanilla()
            .by_id("minecraft:story/root")
            .unwrap();
        assert!(state.is_done(root));
        let saved = state.save();
        assert!(saved.contains("minecraft:story/root"));
        assert!(saved.contains("\"DataVersion\":5023"));
        let reloaded = PlayerAdvancements::load(Some(&saved));
        assert!(reloaded.is_done(root));
    }

    #[test]
    fn unknown_advancements_are_dropped() {
        plank_mojang::testing::install_registries().expect("official server jar");
        let json = r#"{"minecraft:not/an_advancement":{"criteria":{}}}"#;
        let state = PlayerAdvancements::load(Some(json));
        assert!(state.progress.iter().all(Option::is_none));
    }

    #[test]
    fn a_damaged_advancements_file_loads_as_no_progress() {
        plank_mojang::testing::install_registries().expect("official server jar");
        // Not JSON at all, and entries vanilla's codec refuses: a known advancement with a
        // non-object progress is skipped, not counted as started.
        for json in [
            "not json",
            "[]",
            r#"{"minecraft:story/root": 7}"#,
            r#"{"minecraft:story/root": []}"#,
        ] {
            let state = PlayerAdvancements::load(Some(json));
            assert!(state.progress.iter().all(Option::is_none), "{json}");
        }
    }

    #[test]
    fn modes_select_around_the_advancement() {
        plank_mojang::testing::install_registries().expect("official server jar");
        let manager = AdvancementManager::vanilla();
        let root = manager.by_id("minecraft:story/root").unwrap();
        let child = manager.get(root).unwrap().children[0];
        let only = select(child, false, false);
        assert_eq!(only, [child]);
        let from = select(root, true, false);
        assert!(from.contains(&root));
        assert!(from.len() > 1);
        let until = select(child, false, true);
        assert_eq!(until, [root, child]);
        let through = select(child, true, true);
        assert!(through.starts_with(&[root, child]));
        assert!(through.len() > 2);
    }

    #[test]
    fn a_first_flush_of_a_fresh_player_sends_nothing() {
        plank_mojang::testing::install_registries().expect("official server jar");
        let mut state = PlayerAdvancements::load(None);
        assert_eq!(state.flush(true), None);
        // The first packet is consumed even when nothing was sent.
        assert_eq!(state.flush(true), None);
    }

    #[test]
    fn completing_the_root_makes_it_visible_and_sends_progress() {
        plank_mojang::testing::install_registries().expect("official server jar");
        let manager = AdvancementManager::vanilla();
        let root = manager.by_id("minecraft:story/root").unwrap();
        let advancement = manager.get(root).unwrap();
        let criterion = advancement.criterion("crafting_table").unwrap();
        let mut state = PlayerAdvancements::load(None);
        let (changed, done) = state.grant(root, criterion, 0);
        assert!(changed && done);
        let packet = state.flush(true).unwrap();
        assert!(packet.reset);
        assert!(
            packet
                .added
                .iter()
                .any(|a| a.id.as_str() == "minecraft:story/root")
        );
        assert!(
            packet
                .progress
                .iter()
                .any(|p| p.id.as_str() == "minecraft:story/root")
        );
        // Children within the visibility depth follow the root.
        assert!(packet.added.len() > 1);
        // A hidden recipe advancement never reaches the client.
        let recipe = manager
            .by_id("minecraft:recipes/decorations/crafting_table")
            .unwrap();
        let recipe_criterion = manager
            .get(recipe)
            .unwrap()
            .criterion("unlock_right_away")
            .unwrap();
        // A hidden recipe advancement is still sent once done (no display), like vanilla.
        state.grant(recipe, recipe_criterion, 0);
        let packet = state.flush(true).unwrap();
        assert!(
            packet
                .progress
                .iter()
                .any(|p| p.id.as_str() == "minecraft:recipes/decorations/crafting_table")
        );
        assert!(packet.added.iter().any(|a| a.id.as_str()
            == "minecraft:recipes/decorations/crafting_table"
            && a.advancement.display.is_none()));
    }

    /// `updateTreeVisibility` starts progress for every node it visits, so every newly
    /// visible advancement is also in `progressChanged` and gets its (empty) progress entry
    /// in the same packet.
    #[test]
    fn newly_visible_advancements_get_an_empty_progress_entry() {
        plank_mojang::testing::install_registries().expect("official server jar");
        let manager = AdvancementManager::vanilla();
        let root = manager.by_id("minecraft:story/root").unwrap();
        let criterion = manager
            .get(root)
            .unwrap()
            .criterion("crafting_table")
            .unwrap();
        let mut state = PlayerAdvancements::load(None);
        state.grant(root, criterion, 0);
        let packet = state.flush(true).unwrap();
        assert!(packet.added.len() > 1, "children became visible");
        for added in &packet.added {
            let entry = packet
                .progress
                .iter()
                .find(|p| p.id == added.id)
                .unwrap_or_else(|| panic!("no progress entry for {}", added.id));
            let advancement = manager.by_id(added.id.as_str()).unwrap();
            let advancement = manager.get(advancement).unwrap();
            assert_eq!(entry.progress.criteria.len(), advancement.criteria.len());
            assert_eq!(
                entry
                    .progress
                    .criteria
                    .iter()
                    .map(|c| c.name.clone())
                    .collect::<Vec<_>>(),
                advancement
                    .criteria
                    .iter()
                    .map(|c| c.name.clone())
                    .collect::<Vec<_>>()
            );
            if added.id.as_str() != "minecraft:story/root" {
                // Untouched: every criterion is un-obtained.
                assert!(
                    entry
                        .progress
                        .criteria
                        .iter()
                        .all(|c| c.progress.0.is_none()),
                    "{} has no obtained criterion",
                    added.id
                );
            }
        }
    }

    // ----- The order of simultaneous completions (the listener maps) -----

    const KILLED: &str = "minecraft:player_killed_entity";

    fn key(id: &str, criterion: &str) -> (AdvancementIdx, usize) {
        let manager = AdvancementManager::vanilla();
        let a = manager.by_id(id).unwrap();
        (a, manager.get(a).unwrap().criterion(criterion).unwrap())
    }

    /// The three keys a ghast kill matches.
    fn ghast_keys() -> [(AdvancementIdx, usize); 3] {
        [
            key("minecraft:adventure/kill_all_mobs", "minecraft:ghast"),
            key("minecraft:adventure/kill_a_mob", "minecraft:ghast"),
            key("minecraft:nether/return_to_sender", "killed_ghast"),
        ]
    }

    fn fire_order(state: &PlayerAdvancements) -> Vec<&'static str> {
        let mut matched = ghast_keys().to_vec();
        matched.reverse();
        state.sort_in_listener_order(KILLED, &mut matched);
        matched
            .iter()
            .map(|&(a, _)| {
                let id = AdvancementManager::vanilla().get(a).unwrap().id.as_str();
                id.rsplit('/').next().unwrap()
            })
            .collect()
    }

    /// A player whose saved progress obtained every `player_killed_entity` criterion it can
    /// without finishing `kill_a_mob` (an any-of advancement: its 41 keys all stay), the
    /// ghast's keys of `kill_all_mobs` and `return_to_sender` among them: the map holds 43
    /// keys, a table of 64.
    fn player_with_few_killed_listeners() -> PlayerAdvancements {
        let manager = AdvancementManager::vanilla();
        let kill_a_mob = manager.by_id("minecraft:adventure/kill_a_mob").unwrap();
        let keep = [ghast_keys()[0], ghast_keys()[2]];
        let mut obtained: std::collections::BTreeMap<usize, Vec<usize>> =
            std::collections::BTreeMap::new();
        for &(a, c) in manager.trigger_criteria(KILLED) {
            if a != kill_a_mob && !keep.contains(&(a, c)) {
                obtained.entry(a).or_default().push(c);
            }
        }
        let mut root = Map::new();
        for (a, slots) in obtained {
            let advancement = manager.get(a).unwrap();
            let mut criteria = Map::new();
            for c in slots {
                criteria.insert(
                    advancement.criteria[c].name.clone(),
                    Value::String("2026-01-01 00:00:00 +0000".to_owned()),
                );
            }
            let mut entry = Map::new();
            entry.insert("criteria".to_owned(), Value::Object(criteria));
            root.insert(advancement.id.clone(), Value::Object(entry));
        }
        PlayerAdvancements::load(Some(&Value::Object(root).to_string()))
    }

    #[test]
    fn a_new_player_fires_a_ghast_kill_in_the_order_of_a_table_of_128() {
        plank_mojang::testing::install_registries().expect("official server jar");
        let state = PlayerAdvancements::load(None);
        let table = state.listeners[KILLED];
        assert_eq!((table.size, table.capacity), (89, 128));
        assert_eq!(
            fire_order(&state),
            ["kill_all_mobs", "kill_a_mob", "return_to_sender"]
        );
    }

    #[test]
    fn saved_progress_leaves_a_smaller_table_and_another_order() {
        plank_mojang::testing::install_registries().expect("official server jar");
        let state = player_with_few_killed_listeners();
        let table = state.listeners[KILLED];
        assert_eq!((table.size, table.capacity), (43, 64));
        // The reference row for 64: return_to_sender before kill_a_mob.
        assert_eq!(
            fire_order(&state),
            ["kill_all_mobs", "return_to_sender", "kill_a_mob"]
        );
    }

    #[test]
    fn obtaining_keys_never_shrinks_the_table_and_an_emptied_map_is_dropped() {
        plank_mojang::testing::install_registries().expect("official server jar");
        let manager = AdvancementManager::vanilla();
        let mut state = PlayerAdvancements::load(None);
        let all = manager.trigger_criteria(KILLED).to_vec();
        for (n, &(a, c)) in all.iter().enumerate() {
            state.grant(a, c, 0);
            let Some(table) = state.listeners.get(KILLED) else {
                assert_eq!(n, all.len() - 1);
                continue;
            };
            // A done advancement takes the rest of its keys with it, so the size only falls.
            assert_eq!(table.capacity, 128);
            assert!(table.size < 89);
        }
        assert!(!state.listeners.contains_key(KILLED), "dropped when empty");
        // A revoke starts a new map at 16.
        let (a, c) = ghast_keys()[2];
        assert!(state.revoke(a, c));
        let table = state.listeners[KILLED];
        assert_eq!((table.size, table.capacity), (1, 16));
    }

    #[test]
    fn a_revoked_key_goes_to_the_end_of_its_bin() {
        plank_mojang::testing::install_registries().expect("official server jar");
        let manager = AdvancementManager::vanilla();
        // Two single-criterion keys of one trigger that share a bucket of 16.
        let all = manager.trigger_criteria(KILLED).to_vec();
        let pair = all
            .iter()
            .enumerate()
            .find_map(|(i, &x)| {
                all[i + 1..].iter().find_map(|&y| {
                    let same = listeners::bucket(manager.key_hash(x.0, x.1), 16)
                        == listeners::bucket(manager.key_hash(y.0, y.1), 16);
                    let single = |k: (usize, usize)| manager.get(k.0).unwrap().criteria.len() == 1;
                    (same && single(x) && single(y)).then_some((x, y))
                })
            })
            .expect("two single-criterion keys in one bucket");
        for (first, second) in [(pair.0, pair.1), (pair.1, pair.0)] {
            let mut state = PlayerAdvancements::load(None);
            for &(a, c) in &all {
                state.grant(a, c, 0);
            }
            assert!(state.revoke(first.0, first.1));
            assert!(state.revoke(second.0, second.1));
            let mut matched = vec![second, first];
            state.sort_in_listener_order(KILLED, &mut matched);
            assert_eq!(matched, [first, second], "insertion order within a bin");
            assert_eq!(state.listeners[KILLED].size, 2);
        }
    }

    #[test]
    fn a_reload_rebuilds_the_maps_in_the_manager_order() {
        plank_mojang::testing::install_registries().expect("official server jar");
        let manager = AdvancementManager::vanilla();
        let mut state = PlayerAdvancements::load(None);
        let (a, c) = ghast_keys()[2];
        state.grant(a, c, 0);
        assert!(state.revoke(a, c));
        assert!(state.reinserted.contains_key(&(a, c)));
        // Saving and loading again gives the same keys, ranked by the manager again.
        let reloaded = PlayerAdvancements::load(Some(&state.save()));
        assert!(reloaded.reinserted.is_empty());
        assert_eq!(
            reloaded.listeners[KILLED].size as usize,
            manager.trigger_criteria(KILLED).len()
        );
    }

    #[test]
    fn a_done_advancement_no_longer_listens() {
        plank_mojang::testing::install_registries().expect("official server jar");
        // An advancement completed by one of its criteria leaves the maps; an obtained
        // criterion of another advancement does not take its siblings with it.
        let mut state = PlayerAdvancements::load(None);
        let (a, c) = ghast_keys()[2];
        assert!(state.listening(a, c));
        state.grant(a, c, 0);
        assert!(!state.listening(a, c));
        let (a, c) = ghast_keys()[0];
        let other = key("minecraft:adventure/kill_all_mobs", "minecraft:zombie");
        state.grant(other.0, other.1, 0);
        assert!(state.listening(a, c), "the advancement is not done");
        assert!(!state.listening(other.0, other.1));
    }

    // ----- The trigger and advancement coverage guards (Part 1) -----
    //
    // Every trigger in the vanilla data of either version is either fired by a named test
    // below or listed open with the reason it is not fired yet. The open lists may only
    // shrink: each is a subset of the frozen list the package started with, so a new open
    // entry fails until the baseline itself is read again.

    struct AdvFixture {
        state: ServerState,
        storage: Arc<MemoryStorage>,
        channel: Channel,
    }

    /// A joined player on the test generator, ticked until the spawn chunk is loaded.
    fn adv_fixture() -> (AdvFixture, ConnectionId) {
        plank_mojang::testing::install_registries().expect("official server jar");
        let info = WorldInfo::transient(
            "world",
            5,
            SpawnPoint {
                pos: BlockPos::new(0, -60, 0),
                yaw: 0.0,
                pitch: 0.0,
                ..Default::default()
            },
            Difficulty::Easy,
            false,
        );
        let (mut state, storage, channel) = state_with(2, |_| {}, info);
        state.handle(
            Inbound::Join(JoinRequest {
                connection: 1,
                profile: GameProfile::offline("Alex"),
                client_info: None,
                latency_ms: 0,
                address: None,
                sink: Box::new(Recorder::default()),
            }),
            Instant::now(),
        );
        pump(&mut state, &storage, &channel);
        for _ in 0..200 {
            if state.world.chunks.get(ChunkPos::new(0, 0)).is_some() {
                break;
            }
            state.tick(Instant::now());
            pump(&mut state, &storage, &channel);
        }
        assert!(state.players.contains_key(&1), "the player joined");
        state.handle_packet(
            1,
            plank_protocol::packets::play::Serverbound::PlayerLoaded(
                plank_protocol::packets::play::PlayerLoaded,
            ),
        );
        (
            AdvFixture {
                state,
                storage,
                channel,
            },
            1,
        )
    }

    fn stack(name: &str) -> ItemStack {
        ItemStack::of(ItemId::from_name(name).unwrap(), 1)
    }

    fn block_state(name: &str) -> u16 {
        plank_data::blocks::default_state(name).unwrap()
    }

    fn adv_done(state: &ServerState, conn: ConnectionId, id: &str) -> bool {
        let manager = AdvancementManager::vanilla();
        let a = manager.by_id(id).unwrap();
        state.players[&conn].advancements().is_done(a)
    }

    fn criterion_done(state: &ServerState, conn: ConnectionId, id: &str, name: &str) -> bool {
        let manager = AdvancementManager::vanilla();
        let a = manager.by_id(id).unwrap();
        let c = manager.get(a).unwrap().criterion(name).unwrap();
        state.players[&conn]
            .advancements()
            .progress
            .get(a)
            .and_then(Option::as_ref)
            .is_some_and(|p| p.criteria.get(c).is_some_and(Option::is_some))
    }

    #[test]
    fn fires_inventory_changed() {
        let (mut fx, conn) = adv_fixture();
        fx.state.trigger_now(
            conn,
            TriggerEvent::InventoryChanged(Some(stack("minecraft:crafting_table"))),
        );
        assert!(adv_done(&fx.state, conn, "minecraft:story/root"));
    }

    #[test]
    fn fires_tick() {
        let (mut fx, conn) = adv_fixture();
        fx.state.trigger_now(conn, TriggerEvent::Tick);
        assert!(criterion_done(
            &fx.state,
            conn,
            "minecraft:recipes/decorations/crafting_table",
            "unlock_right_away"
        ));
    }

    #[test]
    fn fires_enter_block() {
        let (mut fx, conn) = adv_fixture();
        let water = block_state("minecraft:water");
        fx.state
            .world
            .chunks
            .get_mut(ChunkPos::new(0, 0))
            .unwrap()
            .set_block(0, -60, 0, water);
        fx.state.tick_advancements();
        assert!(criterion_done(
            &fx.state,
            conn,
            "minecraft:recipes/transportation/oak_boat",
            "in_water"
        ));
    }

    /// `ServerPlayer.onInsideBlock` comes from `Entity.checkInsideBlocks`, which visits every
    /// block the player's bounding box intersects: water at head height counts with the feet
    /// in air.
    #[test]
    fn enter_block_fires_for_the_whole_box() {
        let (mut fx, conn) = adv_fixture();
        let water = block_state("minecraft:water");
        fx.state
            .world
            .chunks
            .get_mut(ChunkPos::new(0, 0))
            .unwrap()
            .set_block(0, -59, 0, water);
        let feet = fx.state.players[&conn].pos().y;
        assert_eq!(
            plank_data::blocks::block_of_state(
                fx.state
                    .world
                    .chunks
                    .get(ChunkPos::new(0, 0))
                    .unwrap()
                    .block(0, -60, 0)
            )
            .map(|b| b.name),
            Some("minecraft:air"),
            "the feet are in air (feet y {feet})"
        );
        fx.state.tick_advancements();
        assert!(criterion_done(
            &fx.state,
            conn,
            "minecraft:recipes/transportation/oak_boat",
            "in_water"
        ));
    }

    #[test]
    fn fires_recipe_unlocked() {
        let (mut fx, conn) = adv_fixture();
        fx.state.trigger_now(
            conn,
            TriggerEvent::RecipeUnlocked("minecraft:stick".to_owned()),
        );
        let manager = AdvancementManager::vanilla();
        let (a, c) = manager
            .recipe_criteria("minecraft:stick")
            .iter()
            .copied()
            .find(|&(a, c)| {
                manager
                    .criterion(a, c)
                    .is_some_and(|crit| crit.trigger == "minecraft:recipe_unlocked")
            })
            .unwrap();
        let advancement = manager.get(a).unwrap();
        let id = advancement.id.clone();
        let name = advancement.criteria[c].name.clone();
        assert!(criterion_done(&fx.state, conn, &id, &name));
    }

    #[test]
    fn fires_recipe_crafted() {
        let (mut fx, conn) = adv_fixture();
        let sherd = stack("minecraft:heart_pottery_sherd");
        fx.state.trigger_now(
            conn,
            TriggerEvent::RecipeCrafted {
                recipe: "minecraft:decorated_pot".to_owned(),
                ingredients: vec![sherd.clone(), sherd.clone(), sherd.clone(), sherd],
            },
        );
        assert!(adv_done(
            &fx.state,
            conn,
            "minecraft:adventure/craft_decorated_pot_using_only_sherds"
        ));
    }

    #[test]
    fn fires_consume_item() {
        let (mut fx, conn) = adv_fixture();
        fx.state
            .trigger_now(conn, TriggerEvent::ConsumeItem(stack("minecraft:apple")));
        assert!(adv_done(&fx.state, conn, "minecraft:husbandry/root"));
    }

    #[test]
    fn fires_placed_block() {
        let (mut fx, conn) = adv_fixture();
        fx.state.trigger_now(
            conn,
            TriggerEvent::PlacedBlock {
                pos: BlockPos::new(0, -59, 0),
                state: block_state("minecraft:beetroots"),
            },
        );
        assert!(criterion_done(
            &fx.state,
            conn,
            "minecraft:husbandry/plant_seed",
            "beetroots"
        ));
    }

    #[test]
    fn fires_item_used_on_block() {
        let (mut fx, conn) = adv_fixture();
        let copper = block_state("minecraft:copper_block");
        fx.state
            .world
            .chunks
            .get_mut(ChunkPos::new(0, 0))
            .unwrap()
            .set_block(1, -59, 1, copper);
        fx.state.trigger_now(
            conn,
            TriggerEvent::ItemUsedOnBlock {
                pos: BlockPos::new(1, -59, 1),
                state: copper,
                item: stack("minecraft:honeycomb"),
            },
        );
        assert!(adv_done(&fx.state, conn, "minecraft:husbandry/wax_on"));
    }

    /// A honeycomb clicked on copper through the packet grants `husbandry/wax_on`, and an
    /// axe on the waxed block `husbandry/wax_off`: both read the block as it was.
    #[test]
    fn honeycomb_and_axe_clicks_grant_the_wax_advancements() {
        use plank_game::world::BlockWorld as _;
        use plank_protocol::packets::play::block::InteractionHand;
        use plank_protocol::packets::play::{self, UseItemOn};
        use plank_protocol::types::{BlockHitResult, VarInt};

        let (mut fx, conn) = adv_fixture();
        let feet = fx.state.players[&conn].pos();
        #[allow(clippy::cast_possible_truncation)]
        let pos = BlockPos::new(
            feet.x.floor() as i32,
            feet.y.floor() as i32,
            feet.z.floor() as i32 + 2,
        );
        assert!(fx.state.level_blocks().set_block_default(
            pos,
            block_state("minecraft:copper_block"),
            plank_game::world::flags::UpdateFlags::ALL,
        ));
        for (sequence, held, advancement) in [
            (1, "minecraft:honeycomb", "minecraft:husbandry/wax_on"),
            (2, "minecraft:iron_axe", "minecraft:husbandry/wax_off"),
        ] {
            let player = fx.state.players.get_mut(&conn).unwrap();
            assert!(player.inventory_mut().items.set_main_hand(stack(held)));
            assert!(!adv_done(&fx.state, conn, advancement));
            fx.state.handle_packet(
                conn,
                play::Serverbound::UseItemOn(UseItemOn {
                    hand: InteractionHand::MainHand,
                    hit: BlockHitResult {
                        pos,
                        face: 1,
                        cursor: [0.5, 1.0, 0.5],
                        inside: false,
                        world_border_hit: false,
                    },
                    sequence: VarInt(sequence),
                }),
            );
            fx.state.tick(Instant::now());
            pump(&mut fx.state, &fx.storage, &fx.channel);
            assert!(adv_done(&fx.state, conn, advancement), "{advancement}");
        }
    }

    #[test]
    fn fires_location() {
        let (mut fx, conn) = adv_fixture();
        for _ in 0..25 {
            fx.state.tick(Instant::now());
            pump(&mut fx.state, &fx.storage, &fx.channel);
        }
        let manager = AdvancementManager::vanilla();
        let a = manager
            .by_id("minecraft:adventure/adventuring_time")
            .unwrap();
        let progress = fx.state.players[&conn].advancements().progress[a].clone();
        assert!(
            progress.is_some_and(|p| p.criteria.iter().any(Option::is_some)),
            "a biome criterion of adventuring_time was granted"
        );
    }

    #[test]
    fn fires_changed_dimension() {
        let (mut fx, conn) = adv_fixture();
        fx.state.trigger_now(
            conn,
            TriggerEvent::ChangedDimension {
                from: "minecraft:overworld".to_owned(),
                to: "minecraft:the_nether".to_owned(),
            },
        );
        assert!(adv_done(
            &fx.state,
            conn,
            "minecraft:story/enter_the_nether"
        ));
    }

    #[test]
    fn fires_slept_in_bed() {
        let (mut fx, conn) = adv_fixture();
        fx.state.trigger_now(conn, TriggerEvent::SleptInBed);
        assert!(adv_done(
            &fx.state,
            conn,
            "minecraft:adventure/sleep_in_bed"
        ));
    }

    #[test]
    fn fires_player_killed_entity() {
        let (mut fx, conn) = adv_fixture();
        fx.state.trigger_now(
            conn,
            TriggerEvent::KilledEntity {
                entity_type: "minecraft:ghast".to_owned(),
                entity_fact: None,
                killing_blow: Some("minecraft:fireball".to_owned()),
                direct_entity_type: Some("minecraft:fireball".to_owned()),
                source_entity_type: Some("minecraft:player".to_owned()),
                is_direct: false,
                weapon: None,
            },
        );
        assert!(adv_done(
            &fx.state,
            conn,
            "minecraft:nether/return_to_sender"
        ));
    }

    #[test]
    fn fires_entity_killed_player() {
        let (mut fx, conn) = adv_fixture();
        fx.state.trigger_now(
            conn,
            TriggerEvent::KilledByEntity("minecraft:zombie".to_owned()),
        );
        assert!(criterion_done(
            &fx.state,
            conn,
            "minecraft:adventure/root",
            "killed_by_something"
        ));
    }

    #[test]
    fn fires_villager_trade() {
        let (mut fx, conn) = adv_fixture();
        fx.state.trigger_now(conn, TriggerEvent::VillagerTrade);
        assert!(adv_done(&fx.state, conn, "minecraft:adventure/trade"));
    }

    #[test]
    fn fires_fishing_rod_hooked() {
        let (mut fx, conn) = adv_fixture();
        fx.state.trigger_now(
            conn,
            TriggerEvent::Item {
                trigger: "minecraft:fishing_rod_hooked",
                item: stack("minecraft:cod"),
            },
        );
        assert!(criterion_done(
            &fx.state,
            conn,
            "minecraft:husbandry/fishy_business",
            "cod"
        ));
    }

    #[test]
    fn fires_construct_beacon() {
        let (mut fx, conn) = adv_fixture();
        fx.state.trigger_now(conn, TriggerEvent::BeaconLevel(4));
        assert!(adv_done(
            &fx.state,
            conn,
            "minecraft:nether/create_full_beacon"
        ));
    }

    #[test]
    fn fires_item_durability_changed() {
        let (mut fx, conn) = adv_fixture();
        // The advancement's player condition: riding a strider.
        let strider = summon_bare_strider(&mut fx.state, conn);
        let player = fx.state.players[&conn].entity_id();
        {
            let (mut world, mut players) = fx.state.entity_phase_parts();
            assert!(plank_game::entity::mount::mount_player(
                &mut world,
                &mut players,
                player,
                strider
            ));
        }
        fx.state.trigger_now(
            conn,
            TriggerEvent::ItemDurabilityChanged {
                item: stack("minecraft:warped_fungus_on_a_stick"),
                durability: 10,
            },
        );
        assert!(adv_done(&fx.state, conn, "minecraft:nether/ride_strider"));
    }

    /// A strider without its spawn draws, which may put a rider on it and leave the player
    /// no seat.
    fn summon_bare_strider(state: &mut ServerState, conn: ConnectionId) -> i32 {
        let at = state.players[&conn].pos();
        let bare = plank_nbt::Compound::new();
        state
            .summon_entity(
                "minecraft:strider",
                Vec3::new(at.x + 1.5, at.y, at.z),
                Some(&bare),
            )
            .unwrap()
    }

    /// Seats the player on a saddled strider holding `stick`, and uses the stick.
    fn boost_a_strider(state: &mut ServerState, conn: ConnectionId, stick: ItemStack) -> i32 {
        use plank_items::components::equippable::EquipmentSlot;

        let strider = summon_bare_strider(state, conn);
        let player = state.players[&conn].entity_id();
        assert!(
            state
                .players
                .get_mut(&conn)
                .unwrap()
                .inventory_mut()
                .items
                .set_main_hand(stick)
        );
        let entity = state
            .block_changes
            .context
            .entities
            .get_mut(strider)
            .unwrap();
        let plank_game::entity::EntityKind::Mob(mob) = &mut entity.kind else {
            panic!("a mob");
        };
        mob.mob.equipment.set(
            EquipmentSlot::Saddle,
            ItemStack::of(ItemId::from_name("minecraft:saddle").unwrap(), 1),
        );
        {
            let (mut world, mut players) = state.entity_phase_parts();
            assert!(plank_game::entity::mount::mount_player(
                &mut world,
                &mut players,
                player,
                strider
            ));
        }
        state.handle_use_item(
            conn,
            &plank_protocol::packets::play::UseItem {
                hand: plank_protocol::packets::play::InteractionHand::MainHand,
                sequence: plank_protocol::types::VarInt(1),
                yaw: 0.0,
                pitch: 0.0,
            },
        );
        strider
    }

    #[test]
    fn a_boost_on_a_strider_reports_the_stick_s_wear() {
        let (mut fx, conn) = adv_fixture();
        let stick = stack("minecraft:warped_fungus_on_a_stick");
        boost_a_strider(&mut fx.state, conn, stick);
        fx.state.tick_advancements();
        assert!(adv_done(&fx.state, conn, "minecraft:nether/ride_strider"));
    }

    #[test]
    fn a_boost_that_breaks_the_stick_counts_it_as_broken() {
        use plank_game::stat::{StatKey, StatKind};

        let (mut fx, conn) = adv_fixture();
        let mut stick = stack("minecraft:warped_fungus_on_a_stick");
        stick.set(
            plank_items::components::ComponentType::DAMAGE,
            plank_items::components::ComponentValue::Int(stick.max_damage().unwrap() - 1),
        );
        boost_a_strider(&mut fx.state, conn, stick);
        let broken = StatKey::new(StatKind::Broken, "minecraft:warped_fungus_on_a_stick");
        assert_eq!(fx.state.players[&conn].stats().get(&broken), 1);
    }

    #[test]
    fn wear_of_the_stick_off_a_strider_does_not_earn_the_ride() {
        let (mut fx, conn) = adv_fixture();
        fx.state.trigger_now(
            conn,
            TriggerEvent::ItemDurabilityChanged {
                item: stack("minecraft:warped_fungus_on_a_stick"),
                durability: 10,
            },
        );
        fx.state.tick_advancements();
        assert!(!adv_done(&fx.state, conn, "minecraft:nether/ride_strider"));
    }

    fn hold_item(state: &mut ServerState, conn: ConnectionId, name: &str, count: i32) {
        let stack = ItemStack::of(
            ItemId::from_name(&format!("minecraft:{name}")).unwrap(),
            count,
        );
        assert!(
            state
                .players
                .get_mut(&conn)
                .unwrap()
                .inventory_mut()
                .items
                .set_main_hand(stack)
        );
    }

    fn summon_near(state: &mut ServerState, conn: ConnectionId, name: &str) -> i32 {
        let at = state.players[&conn].pos();
        state
            .summon_entity(name, Vec3::new(at.x + 1.5, at.y, at.z), None)
            .unwrap()
    }

    #[test]
    fn fires_tame_animal() {
        let (mut fx, conn) = adv_fixture();
        let wolf = summon_near(&mut fx.state, conn, "minecraft:wolf");
        for _ in 0..64 {
            hold_item(&mut fx.state, conn, "bone", 64);
            fx.state
                .handle_interact(conn, wolf, 0, Vec3::new(0.0, 0.5, 0.0), false);
            fx.state.tick_advancements();
            if adv_done(&fx.state, conn, "minecraft:husbandry/tame_an_animal") {
                return;
            }
        }
        panic!("the wolf never tamed in 64 bone attempts");
    }

    #[test]
    fn fires_player_interacted_with_entity() {
        let (mut fx, conn) = adv_fixture();
        let armadillo = summon_near(&mut fx.state, conn, "minecraft:armadillo");
        hold_item(&mut fx.state, conn, "brush", 1);
        fx.state
            .handle_interact(conn, armadillo, 0, Vec3::new(0.0, 0.5, 0.0), false);
        fx.state.tick_advancements();
        assert!(adv_done(
            &fx.state,
            conn,
            "minecraft:adventure/brush_armadillo"
        ));
    }

    #[test]
    fn fires_player_sheared_equipment() {
        let (mut fx, conn) = adv_fixture();
        let wolf = summon_near(&mut fx.state, conn, "minecraft:wolf");
        let uuid = fx.state.players[&conn].uuid().as_u128();
        {
            let entity = fx
                .state
                .block_changes
                .context
                .entities
                .get_mut(wolf)
                .unwrap();
            let plank_game::entity::EntityKind::Mob(mob) = &mut entity.kind else {
                panic!("the wolf is a mob");
            };
            if let plank_game::entity::mob::species::Species::Wolf(data) = &mut mob.species {
                data.tame.set_owner(Some(uuid));
                data.tame.tame = true;
            }
            mob.mob.equipment.set(
                plank_items::components::equippable::EquipmentSlot::Body,
                stack("minecraft:wolf_armor"),
            );
        }
        hold_item(&mut fx.state, conn, "shears", 1);
        fx.state
            .handle_interact(conn, wolf, 0, Vec3::new(0.0, 0.5, 0.0), false);
        fx.state.tick_advancements();
        assert!(adv_done(
            &fx.state,
            conn,
            "minecraft:husbandry/remove_wolf_armor"
        ));
    }

    #[test]
    fn fires_started_riding() {
        let (mut fx, conn) = adv_fixture();
        let boat = summon_near(&mut fx.state, conn, "minecraft:oak_boat");
        let goat = summon_near(&mut fx.state, conn, "minecraft:goat");
        {
            let (mut world, _players) = fx.state.entity_phase_parts();
            assert!(plank_game::entity::mount::mount(&mut world, goat, boat));
        }
        fx.state
            .handle_interact(conn, boat, 0, Vec3::new(0.0, 0.0, 0.0), false);
        fx.state.tick_advancements();
        assert!(adv_done(
            &fx.state,
            conn,
            "minecraft:husbandry/ride_a_boat_with_a_goat"
        ));
    }

    fn fire_sink_facts(
        fx: &mut AdvFixture,
        conn: ConnectionId,
        trigger: &'static str,
        facts: plank_game::award::TriggerFacts,
    ) {
        let player = fx.state.players[&conn].entity_id();
        let mut shared = fx.state.awards.clone();
        shared.trigger_facts(player, trigger, facts);
        fx.state.tick_advancements();
    }

    fn fact_of_type(entity_type: &str) -> plank_game::award::EntityFact {
        plank_game::award::EntityFact::of(entity_type)
    }

    #[test]
    fn fires_player_hurt_entity() {
        let (mut fx, conn) = adv_fixture();
        fire_sink_facts(
            &mut fx,
            conn,
            plank_game::award::trigger::PLAYER_HURT_ENTITY,
            plank_game::award::TriggerFacts {
                entity: Some(fact_of_type("minecraft:cow")),
                damage: Some(plank_game::award::DamageFact {
                    damage_type: "minecraft:arrow".to_owned(),
                    direct: Some(fact_of_type("minecraft:arrow")),
                    source: Some(fact_of_type("minecraft:player")),
                    is_direct: false,
                    dealt: 10.0,
                    taken: 10.0,
                    blocked: false,
                }),
                ..plank_game::award::TriggerFacts::default()
            },
        );
        assert!(adv_done(&fx.state, conn, "minecraft:adventure/shoot_arrow"));
    }

    #[test]
    fn fires_entity_hurt_player() {
        let (mut fx, conn) = adv_fixture();
        fire_sink_facts(
            &mut fx,
            conn,
            plank_game::award::trigger::ENTITY_HURT_PLAYER,
            plank_game::award::TriggerFacts {
                damage: Some(plank_game::award::DamageFact {
                    damage_type: "minecraft:arrow".to_owned(),
                    direct: Some(fact_of_type("minecraft:arrow")),
                    source: Some(fact_of_type("minecraft:skeleton")),
                    is_direct: false,
                    dealt: 5.0,
                    taken: 0.0,
                    blocked: true,
                }),
                ..plank_game::award::TriggerFacts::default()
            },
        );
        assert!(adv_done(&fx.state, conn, "minecraft:story/deflect_arrow"));
    }

    /// A custom statistic award mirrors into every objective whose criteria is that
    /// statistic (`ServerPlayer.awardStat`'s scoreboard half): two awards of 30 leave
    /// the holder's entry at 60, as the counter itself.
    #[test]
    fn stat_awards_mirror_to_matching_objectives() {
        let (mut fx, conn) = adv_fixture();
        fx.state
            .scoreboard
            .board
            .add_objective(plank_game::scoreboard::Objective {
                name: "blockedstat".to_owned(),
                criteria: "minecraft.custom:minecraft.damage_blocked_by_shield".to_owned(),
                display_name: TextComponent::text("blockedstat"),
                render_type: plank_game::scoreboard::RenderType::Integer,
                display_auto_update: false,
                number_format: None,
            });
        let player = fx.state.players[&conn].entity_id();
        let mut shared = fx.state.awards.clone();
        shared.award_stat(
            player,
            plank_game::stat::custom::DAMAGE_BLOCKED_BY_SHIELD,
            30,
        );
        shared.award_stat(
            player,
            plank_game::stat::custom::DAMAGE_BLOCKED_BY_SHIELD,
            30,
        );
        fx.state.tick_advancements();
        assert_eq!(
            fx.state
                .scoreboard
                .board
                .score("blockedstat", "Alex")
                .map(|score| score.value),
            Some(60)
        );
    }

    #[test]
    fn fires_killed_by_arrow() {
        let (mut fx, conn) = adv_fixture();
        fire_sink_facts(
            &mut fx,
            conn,
            plank_game::award::trigger::KILLED_BY_ARROW,
            plank_game::award::TriggerFacts {
                item: Some(stack("minecraft:crossbow")),
                victims: vec![
                    fact_of_type("minecraft:phantom"),
                    fact_of_type("minecraft:phantom"),
                ],
                unique_entity_types: Some(1),
                ..plank_game::award::TriggerFacts::default()
            },
        );
        assert!(adv_done(
            &fx.state,
            conn,
            "minecraft:adventure/two_birds_one_arrow"
        ));
    }

    #[test]
    fn fires_shot_crossbow() {
        let (mut fx, conn) = adv_fixture();
        let player = fx.state.players[&conn].entity_id();
        let mut shared = fx.state.awards.clone();
        shared.trigger_item(
            player,
            plank_game::award::trigger::SHOT_CROSSBOW,
            &stack("minecraft:crossbow"),
        );
        fx.state.tick_advancements();
        assert!(adv_done(&fx.state, conn, "minecraft:adventure/ol_betsy"));
    }

    #[test]
    fn fires_spear_mobs() {
        let (mut fx, conn) = adv_fixture();
        fire_sink_facts(
            &mut fx,
            conn,
            plank_game::award::trigger::SPEAR_MOBS,
            plank_game::award::TriggerFacts {
                count: Some(5),
                ..plank_game::award::TriggerFacts::default()
            },
        );
        assert!(adv_done(
            &fx.state,
            conn,
            "minecraft:adventure/spear_many_mobs"
        ));
    }

    #[test]
    fn fires_channeled_lightning() {
        let (mut fx, conn) = adv_fixture();
        fire_sink_facts(
            &mut fx,
            conn,
            plank_game::award::trigger::CHANNELED_LIGHTNING,
            plank_game::award::TriggerFacts {
                victims: vec![fact_of_type("minecraft:villager")],
                ..plank_game::award::TriggerFacts::default()
            },
        );
        assert!(adv_done(
            &fx.state,
            conn,
            "minecraft:adventure/very_very_frightening"
        ));
    }

    #[test]
    fn fires_used_totem() {
        let (mut fx, conn) = adv_fixture();
        let player = fx.state.players[&conn].entity_id();
        let mut shared = fx.state.awards.clone();
        shared.trigger_item(
            player,
            plank_game::award::trigger::USED_TOTEM,
            &stack("minecraft:totem_of_undying"),
        );
        fx.state.tick_advancements();
        assert!(adv_done(
            &fx.state,
            conn,
            "minecraft:adventure/totem_of_undying"
        ));
    }

    #[test]
    fn fires_target_hit() {
        let (mut fx, conn) = adv_fixture();
        fire_sink_facts(
            &mut fx,
            conn,
            plank_game::award::trigger::TARGET_HIT,
            plank_game::award::TriggerFacts {
                signal_strength: Some(15),
                projectile: Some(plank_game::award::EntityFact {
                    entity_type: "minecraft:arrow".to_owned(),
                    distance_delta: Some(Vec3::new(31.0, 0.0, 0.0)),
                    ..plank_game::award::EntityFact::default()
                }),
                ..plank_game::award::TriggerFacts::default()
            },
        );
        assert!(adv_done(&fx.state, conn, "minecraft:adventure/bullseye"));
    }

    #[test]
    fn fires_filled_bucket() {
        let (mut fx, conn) = adv_fixture();
        let player = fx.state.players[&conn].entity_id();
        let mut shared = fx.state.awards.clone();
        shared.trigger_item(
            player,
            plank_game::award::trigger::FILLED_BUCKET,
            &stack("minecraft:axolotl_bucket"),
        );
        fx.state.tick_advancements();
        assert!(adv_done(
            &fx.state,
            conn,
            "minecraft:husbandry/axolotl_in_a_bucket"
        ));
    }

    #[test]
    fn fires_using_item() {
        let (mut fx, conn) = adv_fixture();
        let (pos, yaw, pitch) = {
            let player = &fx.state.players[&conn];
            (player.pos(), player.yaw(), player.pitch())
        };
        let view = plank_game::interaction::clip::view_vector(pitch, yaw);
        let at = Vec3::new(pos.x + view.x * 3.0, pos.y + 1.0, pos.z + view.z * 3.0);
        fx.state
            .summon_entity("minecraft:parrot", at, None)
            .unwrap();
        hold_item(&mut fx.state, conn, "spyglass", 1);
        assert!(fx.state.start_using(
            conn,
            plank_game::interaction::place_context::Hand::Main,
            &stack("minecraft:spyglass"),
        ));
        assert!(adv_done(
            &fx.state,
            conn,
            "minecraft:adventure/spyglass_at_parrot"
        ));
    }

    #[test]
    fn fires_brewed_potion() {
        let (mut fx, conn) = adv_fixture();
        fire_sink_facts(
            &mut fx,
            conn,
            plank_game::award::trigger::BREWED_POTION,
            plank_game::award::TriggerFacts {
                item: Some(stack("minecraft:potion")),
                ..plank_game::award::TriggerFacts::default()
            },
        );
        assert!(adv_done(&fx.state, conn, "minecraft:nether/brew_potion"));
    }

    #[test]
    fn fires_enchanted_item() {
        let (mut fx, conn) = adv_fixture();
        fire_sink_facts(
            &mut fx,
            conn,
            plank_game::award::trigger::ENCHANTED_ITEM,
            plank_game::award::TriggerFacts {
                item: Some(stack("minecraft:diamond_sword")),
                levels: Some(3),
                ..plank_game::award::TriggerFacts::default()
            },
        );
        assert!(adv_done(&fx.state, conn, "minecraft:story/enchant_item"));
    }

    #[test]
    fn fires_crafter_recipe_crafted() {
        let (mut fx, conn) = adv_fixture();
        fire_sink_facts(
            &mut fx,
            conn,
            plank_game::award::trigger::CRAFTER_RECIPE_CRAFTED,
            plank_game::award::TriggerFacts {
                recipe: Some("minecraft:crafter".to_owned()),
                ..plank_game::award::TriggerFacts::default()
            },
        );
        assert!(adv_done(
            &fx.state,
            conn,
            "minecraft:adventure/crafters_crafting_crafters"
        ));
    }

    #[test]
    fn fires_thrown_item_picked_up_by_entity() {
        let (mut fx, conn) = adv_fixture();
        fire_sink_facts(
            &mut fx,
            conn,
            plank_game::award::trigger::THROWN_ITEM_PICKED_UP_BY_ENTITY,
            plank_game::award::TriggerFacts {
                item: Some(stack("minecraft:gold_ingot")),
                entity: Some(plank_game::award::EntityFact {
                    entity_type: "minecraft:piglin".to_owned(),
                    is_baby: Some(false),
                    ..plank_game::award::EntityFact::default()
                }),
                ..plank_game::award::TriggerFacts::default()
            },
        );
        assert!(adv_done(
            &fx.state,
            conn,
            "minecraft:nether/distract_piglin"
        ));
    }

    #[test]
    fn fires_thrown_item_picked_up_by_player() {
        let (mut fx, conn) = adv_fixture();
        let allay = summon_near(&mut fx.state, conn, "minecraft:allay");
        let allay_uuid = fx
            .state
            .block_changes
            .context
            .entities
            .get(allay)
            .unwrap()
            .base
            .uuid;
        let item_pos = fx.state.players[&conn].pos();
        let spec = plank_game::entity::item::SpawnSpec {
            pos: [item_pos.x + 1.0, item_pos.y, item_pos.z],
            motion: [0.0; 3],
            pickup_delay: 0,
            thrower: Some(allay_uuid),
        };
        let next_id = fx.state.block_changes.context.entity_ids.next();
        let item_entity = plank_game::entity::item::new_entity(
            next_id,
            0x1234,
            stack("minecraft:cake"),
            &spec,
            0.0,
        );
        let (mut world, _players) = fx.state.entity_phase_parts();
        plank_game::entity::add_fresh_entity(&mut world, item_entity);
        for _ in 0..10 {
            fx.state.tick(Instant::now());
            pump(&mut fx.state, &fx.storage, &fx.channel);
            if adv_done(
                &fx.state,
                conn,
                "minecraft:husbandry/allay_deliver_item_to_player",
            ) {
                return;
            }
        }
        panic!("the player never picked up the allay's cake");
    }

    #[test]
    fn fires_nether_travel() {
        let (mut fx, conn) = adv_fixture();
        fire_sink_facts(
            &mut fx,
            conn,
            plank_game::award::trigger::NETHER_TRAVEL,
            plank_game::award::TriggerFacts {
                start_position: Some(Vec3::new(0.0, 64.0, 0.0)),
                position: Some(Vec3::new(7000.0, -60.0, 0.0)),
                ..plank_game::award::TriggerFacts::default()
            },
        );
        assert!(adv_done(&fx.state, conn, "minecraft:nether/fast_travel"));
    }

    #[test]
    fn fires_fall_from_height() {
        let (mut fx, conn) = adv_fixture();
        fire_sink_facts(
            &mut fx,
            conn,
            plank_game::award::trigger::FALL_FROM_HEIGHT,
            plank_game::award::TriggerFacts {
                start_position: Some(Vec3::new(0.5, 320.0, 0.5)),
                position: Some(Vec3::new(0.5, -60.0, 0.5)),
                ..plank_game::award::TriggerFacts::default()
            },
        );
        assert!(adv_done(
            &fx.state,
            conn,
            "minecraft:adventure/fall_from_world_height"
        ));
    }

    #[test]
    fn fires_fall_after_explosion() {
        let (mut fx, conn) = adv_fixture();
        fire_sink_facts(
            &mut fx,
            conn,
            plank_game::award::trigger::FALL_AFTER_EXPLOSION,
            plank_game::award::TriggerFacts {
                start_position: Some(Vec3::new(0.5, 64.0, 0.5)),
                position: Some(Vec3::new(0.5, 72.0, 0.5)),
                cause: Some(fact_of_type("minecraft:wind_charge")),
                ..plank_game::award::TriggerFacts::default()
            },
        );
        assert!(adv_done(
            &fx.state,
            conn,
            "minecraft:adventure/who_needs_rockets"
        ));
    }

    #[test]
    fn fires_levitation() {
        let (mut fx, conn) = adv_fixture();
        fire_sink_facts(
            &mut fx,
            conn,
            plank_game::award::trigger::LEVITATION,
            plank_game::award::TriggerFacts {
                start_position: Some(Vec3::new(0.5, 0.0, 0.5)),
                position: Some(Vec3::new(0.5, 60.0, 0.5)),
                duration: Some(100),
                ..plank_game::award::TriggerFacts::default()
            },
        );
        assert!(adv_done(&fx.state, conn, "minecraft:end/levitate"));
    }

    #[test]
    fn fires_slide_down_block() {
        let (mut fx, conn) = adv_fixture();
        fire_sink_facts(
            &mut fx,
            conn,
            plank_game::award::trigger::SLIDE_DOWN_BLOCK,
            plank_game::award::TriggerFacts {
                block_state: Some(block_state("minecraft:honey_block")),
                ..plank_game::award::TriggerFacts::default()
            },
        );
        assert!(adv_done(
            &fx.state,
            conn,
            "minecraft:adventure/honey_block_slide"
        ));
    }

    #[test]
    fn fires_lightning_strike() {
        let (mut fx, conn) = adv_fixture();
        fire_sink_facts(
            &mut fx,
            conn,
            plank_game::award::trigger::LIGHTNING_STRIKE,
            plank_game::award::TriggerFacts {
                lightning: Some(plank_game::award::EntityFact {
                    entity_type: "minecraft:lightning_bolt".to_owned(),
                    distance_delta: Some(Vec3::new(10.0, 0.0, 0.0)),
                    blocks_set_on_fire: Some(0),
                    ..plank_game::award::EntityFact::default()
                }),
                victims: vec![fact_of_type("minecraft:villager")],
                ..plank_game::award::TriggerFacts::default()
            },
        );
        assert!(adv_done(
            &fx.state,
            conn,
            "minecraft:adventure/lightning_rod_with_villager_no_fire"
        ));
    }

    #[test]
    fn fires_kill_mob_near_sculk_catalyst() {
        let (mut fx, conn) = adv_fixture();
        fire_sink_facts(
            &mut fx,
            conn,
            plank_game::award::trigger::KILL_MOB_NEAR_SCULK_CATALYST,
            plank_game::award::TriggerFacts {
                entity: Some(fact_of_type("minecraft:zombie")),
                ..plank_game::award::TriggerFacts::default()
            },
        );
        assert!(adv_done(
            &fx.state,
            conn,
            "minecraft:adventure/kill_mob_near_sculk_catalyst"
        ));
    }

    #[test]
    fn fires_bee_nest_destroyed() {
        let (mut fx, conn) = adv_fixture();
        let mut pickaxe = stack("minecraft:diamond_pickaxe");
        {
            use std::collections::BTreeMap;
            use std::sync::Arc;
            let levels = BTreeMap::from([(
                plank_items::registry::Ref::from_name("minecraft:silk_touch").unwrap(),
                1,
            )]);
            pickaxe.set(
                plank_items::ComponentType::ENCHANTMENTS,
                plank_items::ComponentValue::Enchantments(Arc::new(
                    plank_items::components::records::Enchantments { levels },
                )),
            );
        }
        fire_sink_facts(
            &mut fx,
            conn,
            plank_game::award::trigger::BEE_NEST_DESTROYED,
            plank_game::award::TriggerFacts {
                block_state: Some(block_state("minecraft:bee_nest")),
                item: Some(pickaxe),
                num_bees: Some(3),
                ..plank_game::award::TriggerFacts::default()
            },
        );
        assert!(adv_done(
            &fx.state,
            conn,
            "minecraft:husbandry/silk_touch_nest"
        ));
    }

    #[test]
    fn fires_avoid_vibration() {
        let (mut fx, conn) = adv_fixture();
        let player = fx.state.players[&conn].entity_id();
        let mut shared = fx.state.awards.clone();
        shared.trigger(player, plank_game::award::trigger::AVOID_VIBRATION);
        fx.state.tick_advancements();
        assert!(adv_done(
            &fx.state,
            conn,
            "minecraft:adventure/avoid_vibration"
        ));
    }

    #[test]
    fn fires_effects_changed() {
        let (mut fx, conn) = adv_fixture();
        let names = [
            "absorption",
            "bad_omen",
            "blindness",
            "breath_of_the_nautilus",
            "conduit_power",
            "darkness",
            "dolphins_grace",
            "fire_resistance",
            "glowing",
            "haste",
            "hero_of_the_village",
            "hunger",
            "infested",
            "invisibility",
            "jump_boost",
            "levitation",
            "mining_fatigue",
            "nausea",
            "night_vision",
            "oozing",
            "poison",
            "raid_omen",
            "regeneration",
            "resistance",
            "slow_falling",
            "slowness",
            "speed",
            "strength",
            "trial_omen",
            "water_breathing",
            "weakness",
            "weaving",
            "wind_charged",
            "wither",
        ];
        fire_sink_facts(
            &mut fx,
            conn,
            plank_game::award::trigger::EFFECTS_CHANGED,
            plank_game::award::TriggerFacts {
                effects: names
                    .iter()
                    .map(|name| plank_game::award::EffectFact {
                        effect: format!("minecraft:{name}"),
                        amplifier: 0,
                        duration: 100,
                        ambient: false,
                        visible: true,
                    })
                    .collect(),
                ..plank_game::award::TriggerFacts::default()
            },
        );
        assert!(adv_done(&fx.state, conn, "minecraft:nether/all_effects"));
    }

    #[test]
    fn fires_bred_animals() {
        let (mut fx, conn) = adv_fixture();
        let player = fx.state.players[&conn].entity_id();
        let mut shared = fx.state.awards.clone();
        shared.bred_animals(
            player,
            Some("minecraft:cow"),
            "minecraft:cow",
            "minecraft:cow",
        );
        fx.state.tick_advancements();
        assert!(adv_done(
            &fx.state,
            conn,
            "minecraft:husbandry/breed_an_animal"
        ));
    }

    /// `bred_all_animals`: every species' criterion fires — the child species with a
    /// child, and turtle, frog and sniffer with no child (their criteria read parent
    /// and partner, fired by the egg/spawn laying paths with a null offspring).
    #[test]
    fn fires_bred_all_animals() {
        let (mut fx, conn) = adv_fixture();
        let player = fx.state.players[&conn].entity_id();
        for species in [
            "minecraft:armadillo",
            "minecraft:axolotl",
            "minecraft:bee",
            "minecraft:camel",
            "minecraft:cat",
            "minecraft:chicken",
            "minecraft:cow",
            "minecraft:donkey",
            "minecraft:fox",
            "minecraft:frog",
            "minecraft:goat",
            "minecraft:hoglin",
            "minecraft:horse",
            "minecraft:llama",
            "minecraft:mooshroom",
            "minecraft:mule",
            "minecraft:nautilus",
            "minecraft:ocelot",
            "minecraft:panda",
            "minecraft:pig",
            "minecraft:rabbit",
            "minecraft:sheep",
            "minecraft:sniffer",
            "minecraft:strider",
            "minecraft:turtle",
            "minecraft:wolf",
        ] {
            // The egg/spawn layers (turtle, frog, sniffer) breed with no child.
            let child = if matches!(
                species,
                "minecraft:turtle" | "minecraft:frog" | "minecraft:sniffer"
            ) {
                None
            } else {
                Some(species)
            };
            let mut shared = fx.state.awards.clone();
            shared.bred_animals(player, child, species, species);
            fx.state.tick_advancements();
        }
        assert!(adv_done(
            &fx.state,
            conn,
            "minecraft:husbandry/bred_all_animals"
        ));
    }

    #[test]
    fn fires_summoned_entity() {
        let (mut fx, conn) = adv_fixture();
        for (entity_type, advancement) in [
            (
                "minecraft:iron_golem",
                "minecraft:adventure/summon_iron_golem",
            ),
            ("minecraft:wither", "minecraft:nether/summon_wither"),
            ("minecraft:ender_dragon", "minecraft:end/respawn_dragon"),
        ] {
            fire_sink_facts(
                &mut fx,
                conn,
                plank_game::award::trigger::SUMMONED_ENTITY,
                plank_game::award::TriggerFacts {
                    entity: Some(fact_of_type(entity_type)),
                    ..plank_game::award::TriggerFacts::default()
                },
            );
            assert!(
                adv_done(&fx.state, conn, advancement),
                "{advancement} completed by summoning {entity_type}"
            );
        }
    }

    #[test]
    fn fires_cured_zombie_villager() {
        let (mut fx, conn) = adv_fixture();
        fire_sink_facts(
            &mut fx,
            conn,
            plank_game::award::trigger::CURED_ZOMBIE_VILLAGER,
            plank_game::award::TriggerFacts {
                zombie: Some(fact_of_type("minecraft:zombie_villager")),
                villager: Some(fact_of_type("minecraft:villager")),
                ..plank_game::award::TriggerFacts::default()
            },
        );
        assert!(adv_done(
            &fx.state,
            conn,
            "minecraft:story/cure_zombie_villager"
        ));
    }

    #[test]
    fn fires_hero_of_the_village() {
        let (mut fx, conn) = adv_fixture();
        let player = plank_game::hooks::PlayerRef {
            entity_id: fx.state.players[&conn].entity_id(),
            uuid: fx.state.players[&conn].uuid().as_u128(),
        };
        fx.state
            .apply_raid_output(plank_game::village::raid_live::RaidOutput::Hero {
                player,
                omen_level: 2,
            });
        assert!(adv_done(
            &fx.state,
            conn,
            "minecraft:adventure/hero_of_the_village"
        ));
        let key = plank_game::stat::StatKey::custom(plank_game::stat::custom::RAID_WIN);
        assert_eq!(
            fx.state.players[&conn].stats().get(&key),
            1,
            "the raid win stat"
        );
    }

    #[test]
    fn fires_ride_entity_in_lava() {
        let (mut fx, conn) = adv_fixture();
        let start = fx.state.players[&conn].pos();
        let strider = summon_bare_strider(&mut fx.state, conn);
        let strider_pos = fx
            .state
            .block_changes
            .context
            .entities
            .get(strider)
            .map(|entity| entity.base.pos)
            .unwrap();
        let block = BlockPos::new(
            #[allow(clippy::cast_possible_truncation)]
            {
                strider_pos.x.floor() as i32
            },
            #[allow(clippy::cast_possible_truncation)]
            {
                strider_pos.y.floor() as i32
            },
            #[allow(clippy::cast_possible_truncation)]
            {
                strider_pos.z.floor() as i32
            },
        );
        fx.state
            .world
            .chunks
            .get_mut(block.chunk())
            .unwrap()
            .set_block(
                usize::try_from(block.x.rem_euclid(16)).unwrap(),
                block.y,
                usize::try_from(block.z.rem_euclid(16)).unwrap(),
                block_state("minecraft:lava"),
            );
        fx.state
            .players
            .get_mut(&conn)
            .unwrap()
            .set_vehicle(Some(strider));
        // The first tick in lava only records the entry position.
        fx.state.tick_advancements();
        assert!(
            !adv_done(
                &fx.state,
                conn,
                "minecraft:nether/ride_strider_in_overworld_lava"
            ),
            "entering the lava does not complete it yet"
        );
        fx.state
            .players
            .get_mut(&conn)
            .unwrap()
            .teleport_to_destination(
                Vec3::new(start.x + 60.0, start.y, start.z),
                Vec3::ZERO,
                0.0,
                0.0,
                0,
            );
        fx.state.tick_advancements();
        assert!(adv_done(
            &fx.state,
            conn,
            "minecraft:nether/ride_strider_in_overworld_lava"
        ));
    }

    #[test]
    fn fires_player_generates_container_loot() {
        let (mut fx, conn) = adv_fixture();
        fx.state.trigger_now(
            conn,
            TriggerEvent::LootGenerated("minecraft:archaeology/desert_pyramid".to_owned()),
        );
        fx.state.trigger_now(
            conn,
            TriggerEvent::InventoryChanged(Some(stack("minecraft:heart_pottery_sherd"))),
        );
        assert!(adv_done(
            &fx.state,
            conn,
            "minecraft:adventure/salvage_sherd"
        ));
        fx.state.trigger_now(
            conn,
            TriggerEvent::LootGenerated("minecraft:chests/bastion_treasure".to_owned()),
        );
        assert!(adv_done(&fx.state, conn, "minecraft:nether/loot_bastion"));
    }

    #[test]
    fn fires_voluntary_exile() {
        let (mut fx, conn) = adv_fixture();
        let mut fact = fact_of_type("minecraft:pillager");
        fact.equipment.push((
            "head".to_owned(),
            plank_game::entity::mob::kinds::illager::ominous_banner(),
        ));
        fx.state.trigger_now(
            conn,
            TriggerEvent::KilledEntity {
                entity_type: "minecraft:pillager".to_owned(),
                entity_fact: Some(fact),
                killing_blow: None,
                direct_entity_type: None,
                source_entity_type: None,
                is_direct: true,
                weapon: None,
            },
        );
        assert!(adv_done(
            &fx.state,
            conn,
            "minecraft:adventure/voluntary_exile"
        ));
    }

    #[test]
    fn fires_safely_harvest_honey() {
        let (mut fx, conn) = adv_fixture();
        let pos = fx.state.players[&conn].pos();
        #[allow(clippy::cast_possible_truncation)]
        let (hx, hy, hz) = (
            pos.x.floor() as i32 + 2,
            pos.y.floor() as i32,
            pos.z.floor() as i32,
        );
        let hive = BlockPos::new(hx, hy, hz);
        let chunk = fx.state.world.chunks.get_mut(hive.chunk()).unwrap();
        let local = (
            usize::try_from(hive.x.rem_euclid(16)).unwrap(),
            usize::try_from(hive.z.rem_euclid(16)).unwrap(),
        );
        chunk.set_block(
            local.0,
            hive.y - 1,
            local.1,
            block_state("minecraft:campfire"),
        );
        chunk.set_block(local.0, hive.y, local.1, block_state("minecraft:beehive"));
        fx.state.trigger_now(
            conn,
            TriggerEvent::ItemUsedOnBlock {
                pos: hive,
                state: block_state("minecraft:beehive"),
                item: stack("minecraft:glass_bottle"),
            },
        );
        assert!(adv_done(
            &fx.state,
            conn,
            "minecraft:husbandry/safely_harvest_honey"
        ));
    }

    #[test]
    fn player_fact_carries_stepping_and_ground_for_powder_snow() {
        let (mut fx, conn) = adv_fixture();
        let pos = fx.state.players[&conn].pos();
        #[allow(clippy::cast_possible_truncation)]
        let (bx, by, bz) = (
            pos.x.floor() as i32,
            pos.y.floor() as i32 - 1,
            pos.z.floor() as i32,
        );
        let below = BlockPos::new(bx, by, bz);
        fx.state
            .world
            .chunks
            .get_mut(below.chunk())
            .unwrap()
            .set_block(
                usize::try_from(below.x.rem_euclid(16)).unwrap(),
                below.y,
                usize::try_from(below.z.rem_euclid(16)).unwrap(),
                block_state("minecraft:powder_snow"),
            );
        fx.state
            .players
            .get_mut(&conn)
            .unwrap()
            .inventory_mut()
            .items
            .set_stack(36, stack("minecraft:leather_boots"));
        // The enriched player fact the location trigger matches against carries the
        // stepped-on block, the ground state and the boots.
        let fact = fx
            .state
            .enriched_player_fact(conn, false)
            .expect("the player fact");
        assert_eq!(fact.stepping_on, Some(block_state("minecraft:powder_snow")));
        assert_eq!(fact.on_ground, Some(fx.state.players[&conn].on_ground()));
        assert_eq!(
            fact.equipment("feet").map(plank_items::ItemStack::item),
            plank_items::ItemId::from_name("minecraft:leather_boots")
        );
    }

    #[test]
    fn fires_allay_drop_item_on_block() {
        let (mut fx, conn) = adv_fixture();
        let pos = fx.state.players[&conn].pos();
        #[allow(clippy::cast_possible_truncation)]
        let (hx, hy, hz) = (
            pos.x.floor() as i32 + 2,
            pos.y.floor() as i32,
            pos.z.floor() as i32,
        );
        let note = BlockPos::new(hx, hy, hz);
        fx.state
            .world
            .chunks
            .get_mut(note.chunk())
            .unwrap()
            .set_block(
                usize::try_from(note.x.rem_euclid(16)).unwrap(),
                note.y,
                usize::try_from(note.z.rem_euclid(16)).unwrap(),
                block_state("minecraft:note_block"),
            );
        fire_sink_facts(
            &mut fx,
            conn,
            plank_game::award::trigger::ALLAY_DROP_ITEM_ON_BLOCK,
            plank_game::award::TriggerFacts {
                item: Some(stack("minecraft:cake")),
                position: Some(Vec3::new(
                    f64::from(note.x) + 0.5,
                    f64::from(note.y) + 0.5,
                    f64::from(note.z) + 0.5,
                )),
                block_state: Some(block_state("minecraft:note_block")),
                ..plank_game::award::TriggerFacts::default()
            },
        );
        assert!(adv_done(
            &fx.state,
            conn,
            "minecraft:husbandry/allay_deliver_cake_to_note_block"
        ));
    }

    /// A death the player did not deal himself (the wither effect after his hit) counts for
    /// `mob_kills`, not for the typed killed stat.
    #[test]
    fn a_credited_kill_awards_no_typed_stat() {
        let (mut fx, conn) = adv_fixture();
        let player = fx.state.players[&conn].entity_id();
        let at = fx.state.players[&conn].pos();
        let source = plank_game::living::damage::DamageSource::of("minecraft:wither");
        fx.state
            .player_killed_mob(player, 0, "minecraft:zombie", at, &source, None, None, None);
        let stats = fx.state.players[&conn].stats();
        let custom = plank_game::stat::StatKey::custom(plank_game::stat::custom::MOB_KILLS);
        assert_eq!(stats.get(&custom), 1);
        let typed =
            plank_game::stat::StatKey::new(plank_game::stat::StatKind::Killed, "minecraft:zombie");
        assert_eq!(stats.get(&typed), 0);
    }

    /// `ServerPlayer.awardKillScore`: a mob kill awards the typed killed stat, the
    /// `mob_kills` custom stat and the killed-entity trigger.
    #[test]
    fn killing_a_mob_awards_mob_kills() {
        let (mut fx, conn) = adv_fixture();
        let player = fx.state.players[&conn].entity_id();
        let at = fx.state.players[&conn].pos();
        let source = plank_game::living::damage::DamageSource {
            kind: "minecraft:player_attack".to_owned(),
            direct: Some(plank_game::entity::EntityRef::Player(player)),
            causing: Some(plank_game::entity::EntityRef::Player(player)),
            position: None,
        };
        fx.state
            .player_killed_mob(player, 0, "minecraft:zombie", at, &source, None, None, None);
        let stats = fx.state.players[&conn].stats();
        assert_eq!(
            stats.get(&plank_game::stat::StatKey::custom(
                plank_game::stat::custom::MOB_KILLS
            )),
            1,
            "the mob_kills stat"
        );
        assert_eq!(
            stats.get(&plank_game::stat::StatKey::new(
                plank_game::stat::StatKind::Killed,
                "minecraft:zombie"
            )),
            1,
            "the typed killed stat"
        );
    }

    /// `PlayerList.remove`: leaving awards `leave_game` before the save that persists it.
    #[test]
    fn leaving_awards_leave_game_in_the_saved_stats() {
        let (mut fx, conn) = adv_fixture();
        let uuid = fx.state.players[&conn].uuid();
        fx.state
            .handle(Inbound::Leave { connection: conn }, Instant::now());
        pump(&mut fx.state, &fx.storage, &fx.channel);
        let save = fx
            .storage
            .player(uuid)
            .expect("the player was saved on leave");
        let stats = crate::game::stats::PlayerStats::load(save.fields.stats_json.as_deref());
        assert_eq!(
            stats.get(&plank_game::stat::StatKey::custom(
                plank_game::stat::custom::LEAVE_GAME
            )),
            1,
            "the saved leave_game stat"
        );
    }

    /// `kill_axolotl_target`: the axolotl's regeneration names the axolotl as the
    /// effects-changed source.
    #[test]
    fn fires_kill_axolotl_target() {
        let (mut fx, conn) = adv_fixture();
        fire_sink_facts(
            &mut fx,
            conn,
            plank_game::award::trigger::EFFECTS_CHANGED,
            plank_game::award::TriggerFacts {
                effects: vec![plank_game::award::EffectFact {
                    effect: "minecraft:regeneration".to_owned(),
                    amplifier: 0,
                    duration: 100,
                    ambient: false,
                    visible: true,
                }],
                source_entity: Some(fact_of_type("minecraft:axolotl")),
                ..plank_game::award::TriggerFacts::default()
            },
        );
        assert!(adv_done(
            &fx.state,
            conn,
            "minecraft:husbandry/kill_axolotl_target"
        ));
    }

    /// The triggers fired by the tests above, with the test that really fires each.
    const TRIGGER_FIRED: &[(&str, &str, fn())] = &[
        (
            "minecraft:inventory_changed",
            "fires_inventory_changed",
            fires_inventory_changed,
        ),
        ("minecraft:tick", "fires_tick", fires_tick),
        (
            "minecraft:enter_block",
            "fires_enter_block",
            fires_enter_block,
        ),
        (
            "minecraft:recipe_unlocked",
            "fires_recipe_unlocked",
            fires_recipe_unlocked,
        ),
        (
            "minecraft:recipe_crafted",
            "fires_recipe_crafted",
            fires_recipe_crafted,
        ),
        (
            "minecraft:consume_item",
            "fires_consume_item",
            fires_consume_item,
        ),
        (
            "minecraft:placed_block",
            "fires_placed_block",
            fires_placed_block,
        ),
        (
            "minecraft:item_used_on_block",
            "fires_item_used_on_block",
            fires_item_used_on_block,
        ),
        ("minecraft:location", "fires_location", fires_location),
        (
            "minecraft:changed_dimension",
            "fires_changed_dimension",
            fires_changed_dimension,
        ),
        (
            "minecraft:slept_in_bed",
            "fires_slept_in_bed",
            fires_slept_in_bed,
        ),
        (
            "minecraft:player_killed_entity",
            "fires_player_killed_entity",
            fires_player_killed_entity,
        ),
        (
            "minecraft:entity_killed_player",
            "fires_entity_killed_player",
            fires_entity_killed_player,
        ),
        (
            "minecraft:villager_trade",
            "fires_villager_trade",
            fires_villager_trade,
        ),
        (
            "minecraft:fishing_rod_hooked",
            "fires_fishing_rod_hooked",
            fires_fishing_rod_hooked,
        ),
        (
            "minecraft:construct_beacon",
            "fires_construct_beacon",
            fires_construct_beacon,
        ),
        (
            "minecraft:item_durability_changed",
            "fires_item_durability_changed",
            fires_item_durability_changed,
        ),
        (
            "minecraft:bred_animals",
            "fires_bred_animals",
            fires_bred_animals,
        ),
        (
            "minecraft:tame_animal",
            "fires_tame_animal",
            fires_tame_animal,
        ),
        (
            "minecraft:player_interacted_with_entity",
            "fires_player_interacted_with_entity",
            fires_player_interacted_with_entity,
        ),
        (
            "minecraft:player_sheared_equipment",
            "fires_player_sheared_equipment",
            fires_player_sheared_equipment,
        ),
        (
            "minecraft:started_riding",
            "fires_started_riding",
            fires_started_riding,
        ),
        (
            "minecraft:player_hurt_entity",
            "fires_player_hurt_entity",
            fires_player_hurt_entity,
        ),
        (
            "minecraft:entity_hurt_player",
            "fires_entity_hurt_player",
            fires_entity_hurt_player,
        ),
        (
            "minecraft:killed_by_arrow",
            "fires_killed_by_arrow",
            fires_killed_by_arrow,
        ),
        (
            "minecraft:shot_crossbow",
            "fires_shot_crossbow",
            fires_shot_crossbow,
        ),
        ("minecraft:spear_mobs", "fires_spear_mobs", fires_spear_mobs),
        (
            "minecraft:channeled_lightning",
            "fires_channeled_lightning",
            fires_channeled_lightning,
        ),
        ("minecraft:used_totem", "fires_used_totem", fires_used_totem),
        ("minecraft:target_hit", "fires_target_hit", fires_target_hit),
        (
            "minecraft:filled_bucket",
            "fires_filled_bucket",
            fires_filled_bucket,
        ),
        ("minecraft:using_item", "fires_using_item", fires_using_item),
        (
            "minecraft:brewed_potion",
            "fires_brewed_potion",
            fires_brewed_potion,
        ),
        (
            "minecraft:enchanted_item",
            "fires_enchanted_item",
            fires_enchanted_item,
        ),
        (
            "minecraft:crafter_recipe_crafted",
            "fires_crafter_recipe_crafted",
            fires_crafter_recipe_crafted,
        ),
        (
            "minecraft:thrown_item_picked_up_by_entity",
            "fires_thrown_item_picked_up_by_entity",
            fires_thrown_item_picked_up_by_entity,
        ),
        (
            "minecraft:thrown_item_picked_up_by_player",
            "fires_thrown_item_picked_up_by_player",
            fires_thrown_item_picked_up_by_player,
        ),
        (
            "minecraft:nether_travel",
            "fires_nether_travel",
            fires_nether_travel,
        ),
        (
            "minecraft:fall_from_height",
            "fires_fall_from_height",
            fires_fall_from_height,
        ),
        (
            "minecraft:fall_after_explosion",
            "fires_fall_after_explosion",
            fires_fall_after_explosion,
        ),
        ("minecraft:levitation", "fires_levitation", fires_levitation),
        (
            "minecraft:slide_down_block",
            "fires_slide_down_block",
            fires_slide_down_block,
        ),
        (
            "minecraft:lightning_strike",
            "fires_lightning_strike",
            fires_lightning_strike,
        ),
        (
            "minecraft:kill_mob_near_sculk_catalyst",
            "fires_kill_mob_near_sculk_catalyst",
            fires_kill_mob_near_sculk_catalyst,
        ),
        (
            "minecraft:bee_nest_destroyed",
            "fires_bee_nest_destroyed",
            fires_bee_nest_destroyed,
        ),
        (
            "minecraft:avoid_vibration",
            "fires_avoid_vibration",
            fires_avoid_vibration,
        ),
        (
            "minecraft:effects_changed",
            "fires_effects_changed",
            fires_effects_changed,
        ),
        (
            "minecraft:summoned_entity",
            "fires_summoned_entity",
            fires_summoned_entity,
        ),
        (
            "minecraft:cured_zombie_villager",
            "fires_cured_zombie_villager",
            fires_cured_zombie_villager,
        ),
        (
            "minecraft:hero_of_the_village",
            "fires_hero_of_the_village",
            fires_hero_of_the_village,
        ),
        (
            "minecraft:ride_entity_in_lava",
            "fires_ride_entity_in_lava",
            fires_ride_entity_in_lava,
        ),
        (
            "minecraft:player_generates_container_loot",
            "fires_player_generates_container_loot",
            fires_player_generates_container_loot,
        ),
        (
            "minecraft:allay_drop_item_on_block",
            "fires_allay_drop_item_on_block",
            fires_allay_drop_item_on_block,
        ),
    ];

    /// Triggers not fired yet, with the reason. This list may only shrink (see
    /// [`TRIGGER_OPEN_AT_START`]).
    const TRIGGER_OPEN: &[(&str, &str)] = &[(
        "minecraft:impossible",
        "vanilla never fires the impossible trigger",
    )];

    /// The open trigger list when the package started: the current open list must stay a
    /// subset of it.
    const TRIGGER_OPEN_AT_START: &[&str] = &[
        "minecraft:allay_drop_item_on_block",
        "minecraft:avoid_vibration",
        "minecraft:bee_nest_destroyed",
        "minecraft:bred_animals",
        "minecraft:brewed_potion",
        "minecraft:channeled_lightning",
        "minecraft:crafter_recipe_crafted",
        "minecraft:cured_zombie_villager",
        "minecraft:effects_changed",
        "minecraft:enchanted_item",
        "minecraft:entity_hurt_player",
        "minecraft:fall_after_explosion",
        "minecraft:fall_from_height",
        "minecraft:filled_bucket",
        "minecraft:hero_of_the_village",
        "minecraft:impossible",
        "minecraft:kill_mob_near_sculk_catalyst",
        "minecraft:killed_by_arrow",
        "minecraft:levitation",
        "minecraft:lightning_strike",
        "minecraft:nether_travel",
        "minecraft:player_generates_container_loot",
        "minecraft:player_hurt_entity",
        "minecraft:player_interacted_with_entity",
        "minecraft:player_sheared_equipment",
        "minecraft:ride_entity_in_lava",
        "minecraft:shot_crossbow",
        "minecraft:slide_down_block",
        "minecraft:spear_mobs",
        "minecraft:started_riding",
        "minecraft:summoned_entity",
        "minecraft:tame_animal",
        "minecraft:target_hit",
        "minecraft:thrown_item_picked_up_by_entity",
        "minecraft:thrown_item_picked_up_by_player",
        "minecraft:used_totem",
        "minecraft:using_item",
    ];

    #[test]
    fn every_trigger_in_the_data_has_a_firing_test_or_an_open_reason() {
        plank_mojang::testing::install_registries().expect("official server jar");
        let mut in_data = BTreeSet::new();
        for version in [
            plank_data::GameVersion::V26_3,
            plank_data::GameVersion::V26_4,
        ] {
            plank_data::game_data::with_version(version, || {
                for trigger in AdvancementManager::of(version).triggers() {
                    in_data.insert(trigger.to_owned());
                }
            });
        }
        let mut in_table = BTreeSet::new();
        for (trigger, _, _) in TRIGGER_FIRED {
            in_table.insert((*trigger).to_owned());
        }
        for (trigger, reason) in TRIGGER_OPEN {
            assert!(!reason.is_empty(), "{trigger} has no reason");
            in_table.insert((*trigger).to_owned());
        }
        assert_eq!(
            in_data, in_table,
            "every data trigger needs a firing entry or an open reason, and vice versa"
        );
        for (trigger, _) in TRIGGER_OPEN {
            assert!(
                TRIGGER_OPEN_AT_START.contains(trigger),
                "{trigger} joined the open list; the open list may only shrink"
            );
        }
        for (trigger, test, fire) in TRIGGER_FIRED {
            assert!(!test.is_empty(), "{trigger}");
            fire();
        }
    }

    /// Advancements that cannot complete yet, with the reason. This list may only shrink
    /// (see [`ADVANCEMENT_OPEN_AT_START`]).
    const ADVANCEMENT_OPEN: &[(&str, &str)] = &[];

    /// The open advancement list when the package started.
    const ADVANCEMENT_OPEN_AT_START: &[&str] = &[
        "minecraft:adventure/arbalistic",
        "minecraft:adventure/avoid_vibration",
        "minecraft:adventure/brush_armadillo",
        "minecraft:adventure/bullseye",
        "minecraft:adventure/craft_decorated_pot_using_only_sherds",
        "minecraft:adventure/crafters_crafting_crafters",
        "minecraft:adventure/fall_from_world_height",
        "minecraft:adventure/hero_of_the_village",
        "minecraft:adventure/honey_block_slide",
        "minecraft:adventure/kill_mob_near_sculk_catalyst",
        "minecraft:adventure/lightning_rod_with_villager_no_fire",
        "minecraft:adventure/minecraft_trials_edition",
        "minecraft:adventure/ol_betsy",
        "minecraft:adventure/overoverkill",
        "minecraft:adventure/play_jukebox_in_meadows",
        "minecraft:adventure/salvage_sherd",
        "minecraft:adventure/shoot_arrow",
        "minecraft:adventure/sniper_duel",
        "minecraft:adventure/spyglass_at_dragon",
        "minecraft:adventure/spyglass_at_ghast",
        "minecraft:adventure/spyglass_at_parrot",
        "minecraft:adventure/spear_many_mobs",
        "minecraft:adventure/summon_iron_golem",
        "minecraft:adventure/throw_trident",
        "minecraft:adventure/totem_of_undying",
        "minecraft:adventure/two_birds_one_arrow",
        "minecraft:adventure/very_very_frightening",
        "minecraft:adventure/voluntary_exile",
        "minecraft:adventure/walk_on_powder_snow_with_leather_boots",
        "minecraft:adventure/who_needs_rockets",
        "minecraft:adventure/whos_the_pillager_now",
        "minecraft:end/find_end_city",
        "minecraft:end/levitate",
        "minecraft:end/respawn_dragon",
        "minecraft:husbandry/allay_deliver_cake_to_note_block",
        "minecraft:husbandry/allay_deliver_item_to_player",
        "minecraft:husbandry/axolotl_in_a_bucket",
        "minecraft:husbandry/bred_all_animals",
        "minecraft:husbandry/breed_an_animal",
        "minecraft:husbandry/complete_catalogue",
        "minecraft:husbandry/feed_snifflet",
        "minecraft:husbandry/kill_axolotl_target",
        "minecraft:husbandry/leash_all_frog_variants",
        "minecraft:husbandry/remove_wolf_armor",
        "minecraft:husbandry/repair_wolf_armor",
        "minecraft:husbandry/ride_a_boat_with_a_goat",
        "minecraft:husbandry/safely_harvest_honey",
        "minecraft:husbandry/silk_touch_nest",
        "minecraft:husbandry/tactical_fishing",
        "minecraft:husbandry/tadpole_in_a_bucket",
        "minecraft:husbandry/tame_an_animal",
        "minecraft:husbandry/uh_oh",
        "minecraft:husbandry/whole_pack",
        "minecraft:nether/all_effects",
        "minecraft:nether/all_potions",
        "minecraft:nether/brew_potion",
        "minecraft:nether/distract_piglin",
        "minecraft:nether/fast_travel",
        "minecraft:nether/find_bastion",
        "minecraft:nether/find_fortress",
        "minecraft:nether/loot_bastion",
        "minecraft:nether/ride_strider",
        "minecraft:nether/ride_strider_in_overworld_lava",
        "minecraft:nether/summon_wither",
        "minecraft:story/cure_zombie_villager",
        "minecraft:story/deflect_arrow",
        "minecraft:story/enchant_item",
        "minecraft:story/follow_ender_eye",
    ];

    /// Condition keys the evaluator refuses today, by the predicate family they belong to.
    /// A completed advancement may not contain one; as each family lands, its keys leave
    /// this list (Part 3) and the advancements above leave the open list with them.
    const UNSUPPORTED_KEYS: &[&str] = &["can_see_sky", "components", "levels", "light", "nbt"];

    fn unsupported_key(value: &Value) -> Option<String> {
        match value {
            Value::Object(object) => {
                for (key, inner) in object {
                    let key = key.strip_prefix("minecraft:").unwrap_or(key);
                    // Component matchers are implemented per component: the variant
                    // components of cat, wolf and frog entities and the item damage.
                    if key == "components"
                        && let Some(components) = inner.as_object()
                    {
                        const SUPPORTED: &[&str] = &[
                            "minecraft:cat/variant",
                            "minecraft:frog/variant",
                            "minecraft:wolf/variant",
                            "minecraft:damage",
                            "minecraft:banner_patterns",
                            "minecraft:item_name",
                        ];
                        if components
                            .keys()
                            .any(|name| !SUPPORTED.contains(&name.as_str()))
                        {
                            return Some("components".to_owned());
                        }
                        continue;
                    }
                    // Item sub-predicates are implemented per sub-predicate: the
                    // enchantments matcher.
                    if key == "predicates"
                        && let Some(predicates) = inner.as_object()
                    {
                        if predicates.keys().any(|name| {
                            !matches!(
                                name.strip_prefix("minecraft:").unwrap_or(name),
                                "enchantments" | "jukebox_playable"
                            )
                        }) {
                            return Some("predicates".to_owned());
                        }
                        continue;
                    }
                    if UNSUPPORTED_KEYS.contains(&key) {
                        return Some(key.to_owned());
                    }
                    if let Some(found) = unsupported_key(inner) {
                        return Some(found);
                    }
                }
                None
            }
            Value::Array(list) => list.iter().find_map(unsupported_key),
            _ => None,
        }
    }

    #[test]
    fn every_advancement_is_completed_by_a_test_or_open_with_a_reason() {
        plank_mojang::testing::install_registries().expect("official server jar");
        let fired: BTreeSet<&str> = TRIGGER_FIRED.iter().map(|(t, _, _)| *t).collect();
        let open: std::collections::BTreeMap<&str, &str> =
            ADVANCEMENT_OPEN.iter().copied().collect();
        for (id, reason) in &open {
            assert!(!reason.is_empty(), "{id} has no reason");
            assert!(
                ADVANCEMENT_OPEN_AT_START.contains(id),
                "{id} joined the open list; the open list may only shrink"
            );
        }
        let mut listed = BTreeSet::new();
        for version in [
            plank_data::GameVersion::V26_3,
            plank_data::GameVersion::V26_4,
        ] {
            plank_data::game_data::with_version(version, || {
                let manager = AdvancementManager::of(version);
                for (_, advancement) in manager.entries() {
                    if advancement.id.starts_with("minecraft:recipes/") {
                        // Recipe advancements complete through inventory_changed and
                        // recipe_unlocked (and enter_block for boats); the recipes root
                        // alone is impossible by design.
                        for criterion in &advancement.criteria {
                            if criterion.trigger == "minecraft:impossible" {
                                assert_eq!(advancement.id, "minecraft:recipes/root");
                            } else {
                                assert!(
                                    fired.contains(criterion.trigger.as_str()),
                                    "{}: recipe criterion {} listens to unfired {}",
                                    advancement.id,
                                    criterion.name,
                                    criterion.trigger
                                );
                            }
                        }
                        continue;
                    }
                    listed.insert(advancement.id.clone());
                    if open.contains_key(advancement.id.as_str()) {
                        continue;
                    }
                    // Completed by the firing test of its criteria's trigger: every
                    // criterion's trigger fires, and no criterion needs a predicate the
                    // evaluator refuses today.
                    for criterion in &advancement.criteria {
                        assert!(
                            fired.contains(criterion.trigger.as_str()),
                            "{} is listed completed but {} is not fired (see the open list)",
                            advancement.id,
                            criterion.trigger
                        );
                        assert!(
                            unsupported_key(&criterion.conditions).is_none(),
                            "{} criterion {} needs an unsupported predicate (see the open list)",
                            advancement.id,
                            criterion.name
                        );
                    }
                }
            });
        }
        for id in open.keys() {
            assert!(listed.contains(*id), "{id} is open but not in the data");
        }
    }
}
