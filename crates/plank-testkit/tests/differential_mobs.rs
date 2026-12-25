//! M11a SD: the first six mobs against a throwaway Paper 26.3 (M11 plan section 2, design D4):
//! zombie, husk, skeleton, cow, chicken and armadillo.
//!
//! Every scenario is a script run on Paper and, beside it, on an in-process Plank; both produce
//! the same kind of text (what Alpha received, normalised) and the texts must be equal. The
//! comparison is structural: entities are named by spawn order, attributes compared as a set
//! (Paper sends them in a per-start hash order), random pitches, movement, head turns and ambient
//! sounds are left out, and anything a random decides (health after a fist hit, orb counts,
//! drop positions) is masked. The packet goldens of spike X0
//! (`tests/fixtures/26.3/m11a/x0/`) describe the same sequences.
//!
//! * [`summons`]: the packets of a `/summon` of each mob, with NBT (values compared) and with
//!   an empty tag (shapes only), and the bow of a skeleton summoned without a tag, the only
//!   form that runs `finalizeSpawn`. The drawn set-ups (babies, jockeys, equipment, variants,
//!   attribute modifiers) are not covered.
//! * [`hit_death`]: a fist hit and a killing hit on each mob: `damage_event`, hurt and death
//!   sound, orbs before items, `entity_event 3`, then `entity_event 60` and the removal at the
//!   20th tick.
//! * [`breeding_cows`]: two fed cows until the baby: hearts, orb, baby, its speed.
//! * [`activation_range`]: entity activation range 2 as active/inactive classes of chickens
//!   (never tick counts: Paper's clock is the loop counter, X0 finding 1), read from saved data.
//! * [`seeded_lockstep`]: a cow and a zombie on a Paper that has the seeded-random plugin
//!   (spike X1), frozen and stepped, against plank-game's in-memory replay with the same seeds.
//! * [`fish_summons`] (M11b FI): the four fish with NBT in a closed pool.
//!
//! ```text
//! cargo nextest run -p plank-testkit --features docker --test docker --profile docker \
//!     --run-ignored all -E 'test(/^differential_mobs::/)'
//! ```

#![cfg(feature = "docker")]
// Test code: panicking on failure and printing progress are the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::print_stdout)]
// Linear scripts.
#![allow(
    clippy::too_many_lines,
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss
)]

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::future::Future;
use std::path::Path;
use std::pin::Pin;
use std::process::Command;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, ensure};
use plank_game::entity::EntityKind;
use plank_game::world::BlockWorld;
use plank_game::world::memory::MemoryWorld;
use plank_nbt::Tag;
use plank_protocol::ids_26_3::play::clientbound as cb;
use plank_protocol::packets::play::{
    AddEntity, Attack, Interact, InteractionHand, LevelParticles, PlayerInput, Punch,
    RemoveEntities, RotateHead, SetEntityLink, SetPassengers, UpdateAttributes,
};
use plank_protocol::types::{LpVec3, VarInt};
use plank_protocol::{Decode, Encode, decode_exact};
use plank_testkit::blocks_cases::OWN_QUERY_IDS;
use plank_testkit::client::Captured;
use plank_testkit::comparison_rules::{data_entries, data_line, particle_line};
use plank_testkit::fixtures::target_dir;
use plank_testkit::inventory_cases::side_by_side;
use plank_testkit::paper::RuntimeCache;
use plank_testkit::tick_cases::{
    EntityLabels, EntityRender, Kind, RenderExtras, RenderOptions, TickScript, TickServer,
    TickSetup, entity_tags, render_full,
};
use plank_types::{BlockPos, ChunkPos, Vec3};

pub(crate) const ALPHA: &str = "Alpha";
/// The second scripted player of the two-player differentials.
pub(crate) const BRAVO: &str = "Bravo";

pub(crate) fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}

pub(crate) fn setup() -> TickSetup {
    TickSetup::default().with_operators(&[ALPHA])
}

// =============================================================================================
// Rendering
// =============================================================================================

/// How a record's packets are rendered.
#[derive(Clone, Copy)]
pub(crate) struct Style {
    pub(crate) entities: EntityRender,
    /// Hide movement, head turns and ambient sounds (what a mob's own wandering decides).
    pub(crate) quiet: bool,
    /// Show data values (metadata, attribute bases and modifiers); off for the summons with
    /// an empty tag, of which only the shapes are compared.
    pub(crate) values: bool,
}

impl Style {
    /// Everything, motion included.
    pub(crate) const FULL: Self = Self {
        entities: EntityRender::PROJECTILES,
        quiet: false,
        values: true,
    };
    /// Everything deterministic: no motion values, no wandering.
    pub(crate) const QUIET: Self = Self {
        entities: EntityRender::PROJECTILES_NO_MOTION,
        quiet: true,
        values: true,
    };
    /// Packet kinds only.
    pub(crate) const SHAPE: Self = Self {
        entities: EntityRender {
            entities: true,
            motion: false,
            data: false,
            projectiles: true,
        },
        quiet: true,
        values: false,
    };
}

pub(crate) fn decode<T: Decode>(body: &[u8]) -> Option<T> {
    decode_exact::<T>(body).ok()
}

pub(crate) fn attribute_name(id: i32) -> String {
    u32::try_from(id)
        .ok()
        .and_then(|id| plank_items::registry::entry_of("minecraft:attribute", id))
        .map_or_else(
            || format!("#{id}"),
            |n| n.trim_start_matches("minecraft:").to_owned(),
        )
}

/// Packets that are never part of a mob trace.
fn is_noise(name: &str) -> bool {
    [
        "chunk",
        "light",
        "keep_alive",
        "set_time",
        "ticking_state",
        "ping",
        "player_info",
        "tab_list",
        "set_border",
        "initialize_border",
        "set_default_spawn",
        "update_tags",
        "recipe",
        "custom_payload",
        "commands",
        "system_chat",
        "set_simulation_distance",
        "set_cursor_item",
        "set_player_inventory",
        "container_set_content",
        "player_abilities",
        "set_held_slot",
    ]
    .iter()
    .any(|n| name.contains(n))
}

/// The entity ids `packets` spawned as dropped items or experience orbs.
fn drop_ids(packets: &[plank_testkit::client::Captured]) -> BTreeSet<i32> {
    let types = plank_data::registry::static_registry_for(
        plank_data::translation::canonical_version(),
        "minecraft:entity_type",
    );
    packets
        .iter()
        .filter(|p| p.state == plank_protocol::State::Play && p.id == cb::ADD_ENTITY)
        .filter_map(|p| decode::<AddEntity>(&p.body))
        .filter(|add| {
            let kind = u32::try_from(add.entity_type.0)
                .ok()
                .and_then(|id| types.and_then(|types| types.entry(id)));
            matches!(kind, Some("minecraft:item" | "minecraft:experience_orb"))
        })
        .map(|add| add.entity_id.0)
        .collect()
}

/// A `remove_entities` with every dropped item and orb as [`DROP`], so that
/// [`without_pickup`] can tell them from other entities (`None`: another packet).
fn removal_line(
    packet: &plank_testkit::client::Captured,
    labels: &EntityLabels,
    drops: &BTreeSet<i32>,
) -> Option<String> {
    if packet.state != plank_protocol::State::Play || packet.id != cb::REMOVE_ENTITIES {
        return None;
    }
    let removed = decode::<RemoveEntities>(&packet.body)?;
    let names: Vec<String> = removed
        .entity_ids
        .iter()
        .map(|id| {
            if drops.contains(&id.0) {
                DROP.to_owned()
            } else {
                labels.label(id.0)
            }
        })
        .collect();
    Some(format!("remove [{}]", names.join(", ")))
}

/// One packet as a line (`None`: not shown).
pub(crate) fn packet_line(
    packet: &plank_testkit::client::Captured,
    labels: &mut EntityLabels,
    style: Style,
) -> Option<String> {
    use plank_protocol::State;
    if packet.state != State::Play {
        return None;
    }
    let body = packet.body.as_slice();
    // The answer to the script's own data query ([`TickScript::handled`]) is no behaviour of
    // the scene. A `tag_query` with another id stays visible.
    if packet.id == cb::TAG_QUERY
        && VarInt::decode(&mut &*body).is_ok_and(|id| id.0 >= OWN_QUERY_IDS)
    {
        return None;
    }
    let own = match packet.id {
        cb::TICKING_STEP => Some("~tick~".to_owned()),
        cb::ROTATE_HEAD => {
            if style.quiet {
                return None;
            }
            decode::<RotateHead>(body).map(|r| {
                format!(
                    "head_rotation {} {}",
                    labels.label(r.entity_id.0),
                    r.head_yaw
                )
            })
        }
        cb::UPDATE_ATTRIBUTES => decode::<UpdateAttributes>(body).map(|u| {
            let mut parts: Vec<String> = u
                .attributes
                .iter()
                .map(|a| {
                    let mods: Vec<String> = a
                        .modifiers
                        .iter()
                        .map(|m| {
                            if style.values {
                                format!("{}:{}:{}", m.id, m.amount, m.operation.0)
                            } else {
                                format!("{}:op{}", m.id, m.operation.0)
                            }
                        })
                        .collect();
                    if style.values {
                        format!(
                            "{}={} [{}]",
                            attribute_name(a.attribute.0),
                            a.base,
                            mods.join(", ")
                        )
                    } else {
                        format!("{} [{}]", attribute_name(a.attribute.0), mods.join(", "))
                    }
                })
                .collect();
            // Paper's order follows a hash map and differs between starts: a set.
            parts.sort();
            format!(
                "attributes {} [{}]",
                labels.label(u.entity_id.0),
                parts.join("; ")
            )
        }),
        cb::LEVEL_PARTICLES => decode::<LevelParticles>(body).map(|p| {
            let name = u32::try_from(p.particle.type_id())
                .ok()
                .and_then(|id| plank_items::registry::entry_of("minecraft:particle_type", id))
                .map_or_else(
                    || format!("#{}", p.particle.type_id()),
                    |n| n.trim_start_matches("minecraft:").to_owned(),
                );
            particle_line(&name, &p)
        }),
        cb::SET_PASSENGERS => decode::<SetPassengers>(body).map(|set| {
            let passengers: Vec<String> =
                set.passengers.iter().map(|p| labels.label(p.0)).collect();
            format!(
                "passengers {} [{}]",
                labels.label(set.vehicle.0),
                passengers.join(", ")
            )
        }),
        cb::MAP_ITEM_DATA => {
            decode::<plank_protocol::packets::play::MapItemData>(body).map(|map| {
                let mut out = format!("map scale {} locked {}", map.scale, map.locked);
                if let Some(decorations) = &map.decorations {
                    let mut decoded: Vec<String> = decorations
                        .iter()
                        .map(|d| {
                            let name = d
                                .name
                                .as_ref()
                                .map_or_else(String::new, |n| format!(" {n:?}"));
                            format!("d{}@{},{}:{}{name}", d.kind, d.x, d.y, d.rot)
                        })
                        .collect();
                    // The decoration list is an ordered map of the server; compare it as a set.
                    decoded.sort();
                    let _ = write!(out, " decorations [{}]", decoded.join(", "));
                }
                if let Some(patch) = &map.patch {
                    // FNV-1a of the colours plus their histogram: compact, and a mismatch shows
                    // which pixels changed by colour.
                    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
                    let mut counts: BTreeMap<u8, usize> = BTreeMap::new();
                    for byte in &patch.colors {
                        hash ^= u64::from(*byte);
                        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
                        *counts.entry(*byte).or_default() += 1;
                    }
                    let palette: Vec<String> = counts
                        .iter()
                        .map(|(colour, count)| format!("{colour}:{count}"))
                        .collect();
                    let _ = write!(
                        out,
                        " patch {},{} {}x{} fnv {hash:016x} palette [{}]",
                        patch.start_x,
                        patch.start_y,
                        patch.width,
                        patch.height,
                        palette.join(", ")
                    );
                }
                out
            })
        }
        cb::SET_ENTITY_LINK => decode::<SetEntityLink>(body).map(|link| {
            let dest = if link.dest == 0 {
                "none".to_owned()
            } else {
                labels.label(link.dest)
            };
            format!("leash {} -> {dest}", labels.label(link.source))
        }),
        _ => None,
    };
    if own.is_some() {
        return own;
    }
    if style.quiet
        && matches!(
            packet.id,
            cb::MOVE_ENTITY_POS
                | cb::MOVE_ENTITY_POS_ROT
                | cb::MOVE_ENTITY_ROT
                | cb::ENTITY_POSITION_SYNC
                | cb::TELEPORT_ENTITY
                | cb::SET_ENTITY_MOTION
        )
    {
        return None;
    }
    let rendered = render_full(
        std::slice::from_ref(packet),
        RenderOptions {
            pitch: false,
            debug_events: false,
        },
        RenderExtras::default(),
        style.entities,
        labels,
    );
    if let Some(text) = rendered.into_iter().next() {
        if style.quiet && text.contains(".ambient") {
            return None;
        }
        return Some(text);
    }
    let name = packet.name();
    if is_noise(name) {
        None
    } else {
        Some(format!("other {name}"))
    }
}

#[test]
fn only_the_scripts_own_query_answer_leaves_the_lines() {
    let line = |id: i32| {
        let mut body = Vec::new();
        VarInt(id).encode(&mut body).unwrap();
        let answer = Captured {
            state: plank_protocol::State::Play,
            id: cb::TAG_QUERY,
            body,
            version: plank_data::GameVersion::V26_3,
        };
        packet_line(&answer, &mut EntityLabels::default(), Style::FULL)
    };
    assert_eq!(line(OWN_QUERY_IDS + 1), None);
    assert_eq!(line(1).as_deref(), Some("other minecraft:tag_query"));
}

// =============================================================================================
// The lab
// =============================================================================================

pub(crate) struct Lab<'a> {
    pub(crate) s: TickScript<'a>,
    /// The lines the scenario produced (what both servers must agree on).
    pub(crate) out: Vec<String>,
}

impl<'a> Lab<'a> {
    pub(crate) fn new(s: TickScript<'a>) -> Self {
        Self {
            s: s.with_entities(EntityRender::PROJECTILES),
            out: Vec::new(),
        }
    }

    pub(crate) async fn cmd(&mut self, command: &str) -> Result<String> {
        self.s.command(command).await
    }

    pub(crate) async fn cmds(&mut self, commands: &[&str]) -> Result<()> {
        for command in commands {
            self.cmd(command).await?;
        }
        Ok(())
    }

    pub(crate) async fn summon(
        &mut self,
        label: &str,
        entity: &str,
        at: [f64; 3],
        nbt: &str,
    ) -> Result<String> {
        self.s
            .summon(label, entity, at, nbt)
            .await?
            .with_context(|| format!("{label}: Alpha saw no spawn"))
    }

    pub(crate) async fn steps(&mut self, label: &str, n: u32) -> Result<()> {
        self.s.steps(label, n).await
    }

    pub(crate) fn entity_id(&self, label: &str) -> Result<i32> {
        self.s
            .labels()
            .id_of(label)
            .with_context(|| format!("no entity labelled {label}"))
    }

    /// Fails unless one of the records from `from` has a line matching `keep`: an explicit
    /// per-server check that the event a window compares really happened (two empty traces
    /// are equal but prove nothing).
    pub(crate) fn require_lines(
        &self,
        from: usize,
        what: &str,
        mut keep: impl FnMut(&str) -> bool,
    ) -> Result<()> {
        let matched = (from..self.s.records().len())
            .flat_map(|index| self.record_lines(index, Style::QUIET))
            .any(|line| keep(&line));
        anyhow::ensure!(matched, "{what}: the event did not happen on this server");
        Ok(())
    }

    /// Alpha attacks `target`, recorded as an action.
    pub(crate) async fn attack(&mut self, label: &str, target: &str) -> Result<()> {
        let id = self.entity_id(target)?;
        let marks = self.s.begin();
        let session = self.s.session(ALPHA)?;
        session
            .send(&Attack {
                entity_id: VarInt(id),
            })
            .await?;
        session.send(&Punch).await?;
        self.s.end(label, &marks).await?;
        Ok(())
    }

    /// Alpha uses its main hand on `target`, recorded as an action.
    pub(crate) async fn interact(&mut self, label: &str, target: &str) -> Result<()> {
        let id = self.entity_id(target)?;
        let marks = self.s.begin();
        self.s
            .session(ALPHA)?
            .send(&Interact {
                entity_id: VarInt(id),
                hand: InteractionHand::MainHand,
                location: LpVec3(Vec3::new(0.0, 0.5, 0.0)),
                using_secondary_action: false,
            })
            .await?;
        self.s.end(label, &marks).await?;
        Ok(())
    }

    /// Alpha sends its movement keys (the server keeps them for the ridden mob's travel).
    pub(crate) async fn input(&mut self, flags: u8) -> Result<()> {
        self.s.session(ALPHA)?.send(&PlayerInput { flags }).await?;
        Ok(())
    }

    /// Alpha uses its main hand on `target` with the packet's secondary-action (sneak) flag,
    /// recorded as an action.
    pub(crate) async fn interact_sneak(&mut self, label: &str, target: &str) -> Result<()> {
        let id = self.entity_id(target)?;
        let marks = self.s.begin();
        self.s
            .session(ALPHA)?
            .send(&Interact {
                entity_id: VarInt(id),
                hand: InteractionHand::MainHand,
                location: LpVec3(Vec3::new(0.0, 0.5, 0.0)),
                using_secondary_action: true,
            })
            .await?;
        self.s.end(label, &marks).await?;
        Ok(())
    }

    /// Alpha sends a player command (a jump-bar start or stop, an inventory open).
    pub(crate) async fn command_action(&mut self, action: i32, data: i32) -> Result<()> {
        let id = self
            .s
            .labels()
            .id_of("@Alpha")
            .context("no entity id for @Alpha")?;
        self.s
            .session(ALPHA)?
            .send(&plank_protocol::packets::play::PlayerCommand {
                entity_id: VarInt(id),
                action: VarInt(action),
                data: VarInt(data),
            })
            .await?;
        Ok(())
    }

    /// The lines of record `index` for Alpha in `style`.
    pub(crate) fn record_lines(&self, index: usize, style: Style) -> Vec<String> {
        self.record_lines_of(ALPHA, index, style)
    }

    /// [`Self::record_lines`] for the joined player `name`.
    pub(crate) fn record_lines_of(&self, name: &str, index: usize, style: Style) -> Vec<String> {
        let record = &self.s.records()[index];
        let Some(step) = record.players.iter().find(|p| p.name == name) else {
            return Vec::new();
        };
        let Some(player) = self.s.players().iter().find(|p| p.name == name) else {
            return Vec::new();
        };
        let mut labels = self.s.labels().clone();
        let trace = &player.session.trace().packets;
        let drops = drop_ids(trace.get(..step.end).unwrap_or_default());
        trace
            .get(step.start..step.end)
            .unwrap_or_default()
            .iter()
            .filter_map(|p| {
                removal_line(p, &labels, &drops).or_else(|| packet_line(p, &mut labels, style))
            })
            .collect()
    }

    /// Writes records `from..` under `title`: each record's lines (after `map`, which may drop
    /// or rewrite them) under `[label]`; records with no lines but ticks are left out.
    pub(crate) fn section(
        &mut self,
        title: &str,
        from: usize,
        style: Style,
        map: &dyn Fn(&str) -> Option<String>,
    ) {
        self.out.push(format!("## {title}"));
        self.records_of_section(from, style, map);
    }

    /// [`Self::section`] where the lines `either` accepts may stand in record `from` or in
    /// `from + 1`: they are written as one list after the two records, in the order received.
    /// Every other line stays in its own record.
    pub(crate) fn section_first_two_sharing(
        &mut self,
        title: &str,
        from: usize,
        style: Style,
        map: &dyn Fn(&str) -> Option<String>,
        either: &dyn Fn(&str) -> bool,
    ) {
        self.out.push(format!("## {title}"));
        let mut shared = Vec::new();
        for index in [from, from + 1] {
            let label = self.s.records()[index].label.clone();
            let (moving, own): (Vec<String>, Vec<String>) = self
                .record_lines(index, style)
                .iter()
                .filter_map(|l| map(l))
                .partition(|l| either(l));
            shared.extend(moving);
            if own.iter().all(|l| l == "~tick~") {
                continue;
            }
            self.out.push(format!("[{label}]"));
            self.out.extend(own.into_iter().map(|l| format!("  {l}")));
        }
        self.out.push("[either of the two]".to_owned());
        self.out
            .extend(shared.into_iter().map(|l| format!("  {l}")));
        self.records_of_section(from + 2, style, map);
    }

    fn records_of_section(
        &mut self,
        from: usize,
        style: Style,
        map: &dyn Fn(&str) -> Option<String>,
    ) {
        for index in from..self.s.records().len() {
            let label = self.s.records()[index].label.clone();
            let lines: Vec<String> = self
                .record_lines(index, style)
                .iter()
                .filter_map(|l| map(l))
                .collect();
            if lines.iter().all(|l| l == "~tick~") {
                continue;
            }
            self.out.push(format!("[{label}]"));
            self.out.extend(lines.into_iter().map(|l| format!("  {l}")));
        }
    }

    /// Writes the lines of records `from..` as one sorted set under `title` (after `map`;
    /// ticks and bundle delimiters left out): for what a server may send in the spawn action or
    /// a tick later, in any order and any number of times.
    pub(crate) fn window(
        &mut self,
        title: &str,
        from: usize,
        style: Style,
        map: &dyn Fn(&str) -> Option<String>,
    ) {
        self.window_of(ALPHA, title, from, style, map);
    }

    /// [`Self::window`] over the lines of the joined player `name`.
    pub(crate) fn window_of(
        &mut self,
        name: &str,
        title: &str,
        from: usize,
        style: Style,
        map: &dyn Fn(&str) -> Option<String>,
    ) {
        self.window_by_record(name, title, from, style, &|_, l| map(l));
    }

    /// [`Self::window_of`] with a `map` that also gets the index of the line's record.
    pub(crate) fn window_by_record(
        &mut self,
        name: &str,
        title: &str,
        from: usize,
        style: Style,
        map: &dyn Fn(usize, &str) -> Option<String>,
    ) {
        let mut lines: Vec<String> = (from..self.s.records().len())
            .flat_map(|index| {
                self.record_lines_of(name, index, style)
                    .into_iter()
                    .map(move |l| (index, l))
            })
            .filter(|(_, l)| l != "~tick~" && l != "bundle")
            .filter_map(|(index, l)| map(index, &l))
            .collect();
        lines.sort();
        lines.dedup();
        self.out.push(format!("## {title}"));
        self.out.extend(lines.into_iter().map(|l| format!("  {l}")));
    }
}

pub(crate) type Body =
    for<'l, 'a> fn(&'l mut Lab<'a>) -> Pin<Box<dyn Future<Output = Result<()>> + 'l>>;

/// Starts a server of `kind` from `setup`, joins `names` (Alpha is `names[0]`), runs
/// `body` and returns its lines.
pub(crate) fn run_with_names(
    setup: &TickSetup,
    kind: Kind,
    body: Body,
    started: Option<&dyn Fn()>,
    names: &[&str],
) -> Vec<String> {
    let server =
        TickServer::start(kind, setup).unwrap_or_else(|e| panic!("starting {kind:?}: {e:#}"));
    if let Some(started) = started {
        started();
    }
    let result = runtime().block_on(async {
        let script = TickScript::start(&server, names).await?;
        let mut lab = Lab::new(script);
        let result = body(&mut lab).await;
        let Lab { s, out } = lab;
        let _ = s.finish().await;
        result.map(|()| out)
    });
    let stopped = server.stop();
    let out = result.unwrap_or_else(|e| panic!("{kind:?} script failed: {e:#}"));
    drop(stopped.unwrap_or_else(|e| panic!("stopping {kind:?}: {e:#}")));
    out
}

/// Runs `body` on Paper and, beside it, on Plank, and fails with every differing line.
pub(crate) fn differential(test: &str, body: Body) {
    differential_with(&setup(), test, body);
}

/// [`differential`] with the servers started from `setup`.
pub(crate) fn differential_with(setup: &TickSetup, test: &str, body: Body) {
    differential_with_players(setup, test, body, &[ALPHA]);
}

/// [`differential`] joining Alpha and Bravo (`names[0]` drives the script's commands).
pub(crate) fn differential_two_players(test: &str, body: Body) {
    differential_with_players(&setup(), test, body, &[ALPHA, BRAVO]);
}

/// [`differential_with`] joining `names` instead of Alpha alone.
pub(crate) fn differential_with_players(setup: &TickSetup, test: &str, body: Body, names: &[&str]) {
    let (paper, plank) = side_by_side(
        |started| run_with_names(setup, Kind::Paper, body, Some(&|| started.now()), names),
        || run_with_names(setup, Kind::Plank, body, None, names),
    );
    let (mut paper, mut plank) = (report_notes("Paper", paper), report_notes("Plank", plank));
    let stale = without_open_lines(test, OPEN_LINES, &mut paper, &mut plank);
    let mut problems = diff(&paper, &plank);
    problems.extend(stale);
    println!(
        "{test}: Paper {} lines, Plank {} lines, {} differences",
        paper.len(),
        plank.len(),
        problems.len()
    );
    assert!(
        problems.is_empty(),
        "{test}: {} differences (first 40)\n{}\n\n--- around the first difference ---\n{}",
        problems.len(),
        problems
            .iter()
            .take(40)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n"),
        first_difference_window(&paper, &plank),
    );
}

/// Prints the lines a scenario noted ([`NOTE`]) with the server's name and leaves them out of
/// the comparison: figures that the two servers' random walks make differ.
fn report_notes(server: &str, lines: Vec<String>) -> Vec<String> {
    let (notes, lines): (Vec<String>, Vec<String>) =
        lines.into_iter().partition(|line| line.starts_with(NOTE));
    for note in notes {
        println!("{server} {note}");
    }
    lines
}

/// Marks a line of a scenario's output as a note.
pub(crate) const NOTE: &str = "note: ";

/// Both traces for the 12 lines before and the 24 lines after the first differing line, so the
/// failure message stays short enough for a log tail even when a trace has thousands of lines.
/// A second window follows for the first difference that remains when the `[label]` record
/// boundaries are ignored: a packet that moves to the neighbouring tick only shifts every later
/// line, and this one shows where the two servers first send different packets.
fn first_difference_window(paper: &[String], plank: &[String]) -> String {
    let first = (0..paper.len().max(plank.len()))
        .find(|&i| paper.get(i) != plank.get(i))
        .unwrap_or(0);
    let (from, to) = (first.saturating_sub(12), first + 24);
    let side = |name: &str, lines: &[String]| {
        let end = to.min(lines.len());
        let part = lines.get(from..end).unwrap_or(&[]);
        format!("--- {name} (lines {from}..{end}) ---\n{}", part.join("\n"))
    };
    format!(
        "{}\n\n{}\n\n{}",
        flat_first_difference(paper, plank),
        side("Paper", paper),
        side("Plank", plank),
    )
}

/// Per entity label (`E1`, `E2`, ...), the first line that differs between the two servers once
/// the record boundaries, the order between entities and repeated identical lines are ignored: a packet that moves to the
/// neighbouring tick, or one entity sent before another, shifts every later line but changes no
/// entity's own sequence. Shows the record label each side had the line in.
fn flat_first_difference(paper: &[String], plank: &[String]) -> String {
    let by_entity =
        |lines: &[String]| -> std::collections::BTreeMap<String, Vec<(String, String)>> {
            let mut label = String::new();
            let mut out: std::collections::BTreeMap<String, Vec<(String, String)>> =
                std::collections::BTreeMap::new();
            for l in lines {
                if l.starts_with('[') {
                    label.clone_from(l);
                } else if let Some(entity) = l.split_whitespace().nth(1) {
                    let lines = out.entry(entity.to_owned()).or_default();
                    // The same packet again (a resend of the tracker) is not a difference.
                    if lines.last().is_none_or(|(_, last)| last != l) {
                        lines.push((label.clone(), l.clone()));
                    }
                }
            }
            out
        };
    let (a, b) = (by_entity(paper), by_entity(plank));
    let mut text: Vec<String> = Vec::new();
    for (entity, left) in &a {
        let right = b.get(entity).map_or(&[][..], Vec::as_slice);
        let first = (0..left.len().max(right.len()))
            .find(|&i| left.get(i).map(|x| &x.1) != right.get(i).map(|x| &x.1));
        let Some(first) = first else {
            text.push(format!("--- {entity}: {} lines, equal ---", left.len()));
            continue;
        };
        text.push(format!(
            "--- {entity}: Paper {} lines, Plank {} lines, first difference at {first} ---",
            left.len(),
            right.len()
        ));
        for i in first.saturating_sub(4)..first + 6 {
            let show = |v: &[(String, String)]| {
                v.get(i)
                    .map_or("(none)".to_owned(), |(label, l)| format!("{label} {l}"))
            };
            text.push(format!(
                "{i}: Paper {} || Plank {}",
                show(left),
                show(right)
            ));
        }
    }
    for entity in b.keys().filter(|k| !a.contains_key(*k)) {
        text.push(format!("--- {entity}: only on Plank ---"));
    }
    text.join("\n")
}

/// The lines that differ, by position, with the section they are in.
pub(crate) fn diff(paper: &[String], plank: &[String]) -> Vec<String> {
    let mut problems = Vec::new();
    let mut section = String::new();
    for i in 0..paper.len().max(plank.len()) {
        let (a, b) = (paper.get(i), plank.get(i));
        if let Some(a) = a
            && a.starts_with("##")
        {
            section.clone_from(a);
        }
        if a != b {
            problems.push(format!(
                "{section} line {i}: Paper `{}` / Plank `{}`",
                a.map_or("(none)", String::as_str),
                b.map_or("(none)", String::as_str)
            ));
        }
    }
    problems
}

// ---------------------------------------------------------------------------------------------
// Line helpers
// ---------------------------------------------------------------------------------------------

/// Every entity label but `victim` replaced by `<e>`; the victim becomes `E1` (labels are
/// spawn order, which differs from scenario to scenario).
pub(crate) fn norm_labels(l: &str, victim: &str) -> String {
    let mut out = String::new();
    let mut rest = l;
    while let Some(i) = rest.find('E') {
        let digits: String = rest[i + 1..]
            .chars()
            .take_while(char::is_ascii_digit)
            .collect();
        let boundary = i == 0 || !rest[..i].ends_with(|c: char| c.is_ascii_alphanumeric());
        out.push_str(&rest[..i]);
        if boundary && !digits.is_empty() {
            if format!("E{digits}") == victim {
                out.push_str("E1");
            } else {
                out.push_str("<e>");
            }
        } else {
            out.push('E');
            out.push_str(&digits);
        }
        rest = &rest[i + 1 + digits.len()..];
    }
    out.push_str(rest);
    out
}

/// What a removal line shows for a dropped item or an experience orb (see [`Lab`]).
const DROP: &str = "drop";

/// A line without what Alpha picking up drops changes (the timing follows the drops' random
/// motion): `take`, `set_experience`, the slot and advancement packets a pickup brings, the
/// removed items and orbs of a `remove` list, and Alpha's score. Everything else stays: other
/// removals, Alpha's attributes, health, flags and arrows. `None` when nothing is left.
pub(crate) fn without_pickup(l: &str) -> Option<String> {
    if l.starts_with("take ")
        || l.starts_with("set_experience")
        || l == "other minecraft:container_set_slot"
        || l == "other minecraft:update_advancements"
    {
        return None;
    }
    if let Some(list) = l
        .strip_prefix("remove [")
        .and_then(|rest| rest.strip_suffix(']'))
    {
        let kept: Vec<&str> = list.split(", ").filter(|&entity| entity != DROP).collect();
        return (!kept.is_empty()).then(|| format!("remove [{}]", kept.join(", ")));
    }
    if let Some((label @ "@Alpha", mut entries)) = data_entries(l) {
        // Synched index 18 of a player: the score.
        entries.retain(|&(index, _)| index != "18");
        return (!entries.is_empty()).then(|| data_line(label, &entries));
    }
    Some(l.to_owned())
}

#[test]
fn a_pickup_filter_keeps_every_other_entity() {
    assert_eq!(
        without_pickup("remove [drop, E2]").as_deref(),
        Some("remove [E2]")
    );
    assert_eq!(without_pickup("remove [drop]"), None);
    assert_eq!(
        without_pickup("remove [#4]").as_deref(),
        Some("remove [#4]")
    );
    assert_eq!(without_pickup("take E2 by @Alpha 1"), None);
    assert_eq!(
        without_pickup("entity_data @Alpha [9=20f, 18=3]").as_deref(),
        Some("entity_data @Alpha [9=20f]")
    );
    assert_eq!(without_pickup("entity_data @Alpha [18=3]"), None);
    assert_eq!(
        without_pickup("attributes @Alpha [armor []]").as_deref(),
        Some("attributes @Alpha [armor []]")
    );
}

/// Replaces the text between the first `from` and the next `to` with `<mask>`.
pub(crate) fn mask(l: &str, from: &str, to: &str) -> String {
    match l.find(from) {
        Some(i) => {
            let start = i + from.len();
            match l[start..].find(to) {
                Some(j) => format!("{}<mask>{}", &l[..start], &l[start + j..]),
                None => l.to_owned(),
            }
        }
        None => l.to_owned(),
    }
}

/// The four big-endian int words of `uuid` as an NBT int-array (`[I;a, b, c, d]`, vanilla's
/// `UUIDUtil.CODEC` form).
pub(crate) fn uuid_ints(uuid: uuid::Uuid) -> String {
    let words: Vec<i32> = uuid
        .as_bytes()
        .chunks(4)
        .map(|word| i32::from_be_bytes(word.try_into().unwrap()))
        .collect();
    format!("[I;{}, {}, {}, {}]", words[0], words[1], words[2], words[3])
}

/// An `entity_data` line without the entry `index` (`19=...`): the index and its value (up to
/// the next entry or the closing bracket) are removed. A value may hold a `, ` of its own
/// (`Variant { serializer: 26, id: 3 }`), so entries end only outside braces. Other lines are
/// returned unchanged.
pub(crate) fn without_data_entry(l: &str, index: &str) -> String {
    let key = format!("{index}=");
    let Some(i) = l.find(&key) else {
        return l.to_owned();
    };
    let rest = &l[i + key.len()..];
    let mut depth = 0_i32;
    let mut end = None;
    let mut separator = 0;
    for (j, c) in rest.char_indices() {
        match c {
            '{' | '[' | '(' => depth += 1,
            '}' | ')' | ']' if depth > 0 => depth -= 1,
            ']' => {
                end = Some(i + key.len() + j);
                break;
            }
            ',' if depth == 0 && rest[j + 1..].starts_with(' ') => {
                end = Some(i + key.len() + j);
                separator = 2;
                break;
            }
            _ => {}
        }
    }
    match end {
        // The last entry: the separator before it goes too, so both servers print the list
        // alike whichever of them sent the removed entry.
        Some(end) if separator == 0 => {
            let head = &l[..i];
            format!("{}{}", head.strip_suffix(", ").unwrap_or(head), &l[end..])
        }
        Some(end) => format!("{}{}", &l[..i], &l[end + separator..]),
        None => l.to_owned(),
    }
}

/// Lines of one section of one scene that differ by an open difference of Plank: each must be
/// there, on its side and with its value, and is then left out. A line that is no longer there
/// is a problem (the pin is stale); every other difference stays.
#[derive(Clone, Copy)]
pub(crate) struct OpenLines {
    /// The scene.
    test: &'static str,
    /// The row of docs/known-differences.md.
    row: &'static str,
    /// The section's title.
    section: &'static str,
    /// The line only Paper sends.
    paper: Option<&'static str>,
    /// The line only Plank sends.
    plank: Option<&'static str>,
}

const fn open_lines(
    test: &'static str,
    row: &'static str,
    section: &'static str,
    paper: Option<&'static str>,
    plank: Option<&'static str>,
) -> OpenLines {
    OpenLines {
        test,
        row,
        section,
        paper,
        plank,
    }
}

/// Removes `test`'s lines of `open` from both sides and returns the pins that no longer hold.
pub(crate) fn without_open_lines(
    test: &str,
    open: &[OpenLines],
    paper: &mut Vec<String>,
    plank: &mut Vec<String>,
) -> Vec<String> {
    let mut problems = Vec::new();
    for pin in open.iter().filter(|pin| pin.test == test) {
        for (side, lines, value) in [
            ("Paper", &mut *paper, pin.paper),
            ("Plank", &mut *plank, pin.plank),
        ] {
            let Some(value) = value else {
                continue;
            };
            let header = format!("## {}", pin.section);
            let wanted = format!("  {value}");
            let found = lines.iter().position(|l| *l == header).and_then(|start| {
                lines
                    .iter()
                    .skip(start + 1)
                    .take_while(|l| !l.starts_with("## "))
                    .position(|l| *l == wanted)
                    .map(|i| start + 1 + i)
            });
            match found {
                Some(at) => drop(lines.remove(at)),
                None => problems.push(format!(
                    "pin no longer needed ({}): {side} has no `{value}` in `{}`",
                    pin.row, pin.section
                )),
            }
        }
    }
    problems
}

const OLD_EQUIPMENT: &str = "Equipment of a summoned mob sent again";

const OLD_MOB_EQUIPMENT: &str = "equipment E1 0=1 iron_sword 5=1 iron_helmet";

const fn old_equipment(test: &'static str) -> OpenLines {
    open_lines(
        test,
        OLD_EQUIPMENT,
        "conversion",
        None,
        Some(OLD_MOB_EQUIPMENT),
    )
}

/// The open differences of the scenes that compare lines.
pub(crate) const OPEN_LINES: &[OpenLines] = &[
    old_equipment("conversions_zombie"),
    old_equipment("conversions_zombie_26_4"),
    old_equipment("conversions_husk"),
    old_equipment("conversions_husk_26_4"),
    old_equipment("conversions_skeleton"),
    old_equipment("conversions_skeleton_26_4"),
];

#[test]
fn an_open_line_is_left_out_only_with_its_value_in_its_section() {
    let lines = |l: &[&str]| l.iter().map(|l| (*l).to_owned()).collect::<Vec<_>>();
    let open = [open_lines("t", "row", "a", Some("p"), Some("q"))];
    let mut paper = lines(&["## a", "  p", "  x", "## b", "  p"]);
    let mut plank = lines(&["## a", "  q", "  x", "## b", "  p"]);
    assert!(without_open_lines("t", &open, &mut paper, &mut plank).is_empty());
    assert_eq!(paper, plank);
    // The line in another section, another value and another scene are not covered.
    let mut paper = lines(&["## a", "  x", "## b", "  p"]);
    let mut plank = lines(&["## a", "  q2"]);
    assert_eq!(
        without_open_lines("t", &open, &mut paper, &mut plank).len(),
        2
    );
    assert_eq!(plank, lines(&["## a", "  q2"]));
    assert!(without_open_lines("u", &open, &mut paper, &mut plank).is_empty());
}

/// Every pin's row is in docs/known-differences.md with the status Open.
#[test]
fn every_open_line_has_its_row() {
    let docs = include_str!("../../../docs/known-differences.md");
    for pin in OPEN_LINES {
        let start = format!("| {} |", pin.row);
        assert!(
            docs.lines()
                .any(|l| l.starts_with(&start) && l.ends_with("| Open |")),
            "no Open row {}",
            pin.row
        );
    }
}

/// A known gap (known-differences: `Mob tracker and trace details`): an NBT zombie's or
/// husk's loaded movement speed (its `setBaby` creates the instance) goes out in its pairing
/// on both servers; Paper sends it again with the armour's modifiers in the first update after
/// the mob's first tick, where Plank's update after the pairing has already drained it. Drops
/// that entry from the armour line of the first two summons. Used on Paper's lines only, which
/// must have it ([`summons`]): a Plank that repeats the speed, or a Paper that stops, fails.
pub(crate) fn without_repeated_speed(l: &str) -> String {
    if (l.starts_with("attributes E1 [armor") || l.starts_with("attributes E2 [armor"))
        && l.ends_with("; movement_speed=0.23000000417232513 []]")
    {
        return l.replace("; movement_speed=0.23000000417232513 []]", "]");
    }
    l.to_owned()
}

#[test]
fn only_the_repeated_speed_of_the_first_two_armour_lines_is_dropped() {
    let speed = "movement_speed=0.23000000417232513 []";
    assert_eq!(
        without_repeated_speed(&format!("attributes E1 [armor=0 []; {speed}]")),
        "attributes E1 [armor=0 []]"
    );
    for kept in [
        format!("attributes E3 [armor=0 []; {speed}]"),
        format!("attributes E1 [{speed}]"),
        "attributes E2 [armor=0 []; movement_speed=0.25 []]".to_owned(),
    ] {
        assert_eq!(without_repeated_speed(&kept), kept);
    }
}

/// The standing preamble: Alpha in creative at the origin, a dark night, normal difficulty.
pub(crate) async fn preamble(lab: &mut Lab<'_>) -> Result<()> {
    lab.cmds(&[
        "gamemode creative Alpha",
        "tp Alpha 0.5 -60 0.5 0 0",
        "time set 18000",
        "difficulty normal",
    ])
    .await
}

/// The horse family: their `aiStep` may lower the head to graze when a grass block is below
/// (`AbstractHorse`, one chance in 300 per tick, also without AI), a draw of their own random
/// that the two servers cannot share.
const HORSE_FAMILY: [&str; 9] = [
    "horse",
    "donkey",
    "mule",
    "skeleton_horse",
    "zombie_horse",
    "camel",
    "camel_husk",
    "llama",
    "trader_llama",
];

/// Places a stone floor under a summon of `kind` at `pos` when it is of the horse family (3×3,
/// so a bare one cannot step off it in the few ticks): no grass below, no grazing draw.
pub(crate) async fn no_graze_floor(lab: &mut Lab<'_>, kind: &str, pos: [f64; 3]) -> Result<()> {
    if !HORSE_FAMILY.contains(&kind) {
        return Ok(());
    }
    #[allow(clippy::cast_possible_truncation, reason = "block coordinates")]
    let (x, y, z) = (
        pos[0].floor() as i32,
        pos[1].floor() as i32 - 1,
        pos[2].floor() as i32,
    );
    lab.cmd(&format!(
        "fill {} {} {} {} {} {} minecraft:stone",
        x - 1,
        y,
        z - 1,
        x + 1,
        y,
        z + 1
    ))
    .await
    .map(|_| ())
}

/// Summons one of each kind without any tag, the only form that runs `finalizeSpawn`, and
/// compares the item it holds, which is the same on every draw. Each server must show the
/// expected one, so two empty answers cannot pass.
pub(crate) async fn finalized_mainhands(lab: &mut Lab<'_>, kinds: &[(&str, &str)]) -> Result<()> {
    lab.cmd("kill @e[type=!minecraft:player]").await?;
    lab.steps("clear", 22).await?;
    lab.out
        .push("## held after a summon without a tag".to_owned());
    for (i, (kind, item)) in kinds.iter().enumerate() {
        let x = 3.5 + 2.0 * i as f64;
        // Sent as written: the lab's summon ends the line with a space when the tag is empty.
        let answer = lab
            .s
            .command_step(
                &format!("{kind} finalized"),
                &format!("summon minecraft:{kind} {x} -60 6.5"),
            )
            .await?;
        anyhow::ensure!(
            answer.to_ascii_lowercase().contains("summoned"),
            "{kind} without a tag: {answer:?}"
        );
        let answer = lab
            .cmd(&format!(
                "data get entity @e[type=minecraft:{kind},limit=1] equipment.mainhand.id"
            ))
            .await?;
        anyhow::ensure!(
            answer.contains(&format!("\"minecraft:{item}\"")),
            "{kind} summoned without a tag holds no {item}: {answer:?}"
        );
        lab.out.push(format!("  {kind} {item}"));
    }
    Ok(())
}

const SPECIES: [&str; 6] = ["zombie", "husk", "skeleton", "cow", "chicken", "armadillo"];

// =============================================================================================
// Summons
// =============================================================================================

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn summons() {
    differential("summons", |lab| Box::pin(summons_body(lab)));
}

/// The packet kinds only.
pub(crate) fn shape_only(l: &str) -> Option<String> {
    match l.split(' ').next().unwrap_or("") {
        "bundle" | "add_entity" | "~tick~" => Some(l.to_owned()),
        "entity_data" | "attributes" | "equipment" => {
            Some(l.split(" [").next().unwrap_or(l).to_owned())
        }
        _ => None,
    }
}

async fn summons_body(lab: &mut Lab<'_>) -> Result<()> {
    preamble(lab).await?;
    // With NBT the summon does not call `finalizeSpawn`: values are deterministic. Mobs
    // without AI keep still.
    let from = lab.s.records().len();
    let nbt = "{Tags:[\"m\"],Rotation:[90f,0f],PersistenceRequired:1b,NoAI:1b";
    let sword = ",equipment:{mainhand:{id:\"minecraft:iron_sword\",count:1},head:{id:\"minecraft:iron_helmet\",count:1}}";
    let bow = ",equipment:{mainhand:{id:\"minecraft:bow\",count:1}}";
    let cases: [(&str, &str, String); 9] = [
        ("zombie", "zombie", format!("{nbt}{sword}}}")),
        ("husk", "husk", format!("{nbt}{sword}}}")),
        ("skeleton", "skeleton", format!("{nbt}{bow}}}")),
        ("cow", "cow", format!("{nbt}}}")),
        ("chicken", "chicken", format!("{nbt}}}")),
        ("armadillo", "armadillo", format!("{nbt}}}")),
        ("zombie baby", "zombie", format!("{nbt},IsBaby:1b}}")),
        ("cow baby", "cow", format!("{nbt},Age:-24000}}")),
        ("chicken baby", "chicken", format!("{nbt},Age:-24000}}")),
    ];
    for (i, (label, kind, tag)) in cases.iter().enumerate() {
        let x = 3.5 + 2.0 * i as f64;
        lab.summon(&format!("{label} nbt"), kind, [x, -60.0, 0.5], tag)
            .await?;
    }
    lab.steps("nbt tick", 3).await?;
    // The spawn action and the ticks after it as one set.
    let paper = lab.s.kind() == Kind::Paper;
    let repeated = std::cell::RefCell::new(std::collections::BTreeSet::new());
    lab.window("nbt summons (no AI)", from, Style::QUIET, &|l| {
        if !paper {
            return Some(l.to_owned());
        }
        let without = without_repeated_speed(l);
        if without != l {
            repeated
                .borrow_mut()
                .insert(l.split(' ').nth(1).unwrap_or("").to_owned());
        }
        Some(without)
    });
    let repeated = repeated.into_inner();
    anyhow::ensure!(
        !paper || repeated.len() == 2,
        "pin no longer needed (Mob tracker and trace details): Paper repeats movement_speed \
         only for {repeated:?}"
    );

    // The same with AI: the packet kinds of the spawn only.
    lab.cmd("kill @e[tag=m]").await?;
    lab.steps("clear", 22).await?;
    let from_bare = lab.s.records().len();
    for (i, kind) in SPECIES.iter().enumerate() {
        let x = 3.5 + 2.0 * i as f64;
        lab.summon(&format!("{kind} bare"), kind, [x, -60.0, 3.5], "{}")
            .await?;
    }
    lab.steps("bare tick", 3).await?;
    lab.window("bare summons (shape only)", from_bare, Style::SHAPE, &|l| {
        shape_only(l)
    });
    // Of the others, nothing that `finalizeSpawn` sets is the same on every draw.
    finalized_mainhands(lab, &[("skeleton", "bow")]).await
}

// =============================================================================================
// M11b FI: fish
// =============================================================================================

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn fish_summons() {
    differential("fish_summons", |lab| Box::pin(fish_body(lab)));
}

/// The four fish summoned with NBT and no AI into a closed pool (no flow): their pairing data
/// (`FROM_BUCKET`, the salmon's size, the puff state, the tropical variant, the scaled boxes'
/// positions) and three quiet ticks in water (the air stays full, nothing flops).
async fn fish_body(lab: &mut Lab<'_>) -> Result<()> {
    preamble(lab).await?;
    lab.cmds(&[
        "fill 1 -60 -3 15 -57 3 minecraft:glass",
        "fill 2 -60 -2 14 -57 2 minecraft:water",
    ])
    .await?;
    lab.steps("pool", 5).await?;
    let from = lab.s.records().len();
    let nbt = "{Tags:[\"m\"],Rotation:[90f,0f],PersistenceRequired:1b,NoAI:1b";
    let cases: [(&str, &str, String); 5] = [
        ("cod", "cod", format!("{nbt}}}")),
        ("salmon large", "salmon", format!("{nbt},type:\"large\"}}")),
        (
            "pufferfish full",
            "pufferfish",
            format!("{nbt},PuffState:2}}"),
        ),
        (
            "tropical betty",
            "tropical_fish",
            format!("{nbt},Variant:118293505}}"),
        ),
        ("cod from bucket", "cod", format!("{nbt},FromBucket:1b}}")),
    ];
    for (i, (label, kind, tag)) in cases.iter().enumerate() {
        let x = 3.5 + 2.5 * i as f64;
        lab.summon(label, kind, [x, -59.0, 0.5], tag).await?;
    }
    lab.steps("fish ticks", 3).await?;
    lab.window("fish nbt summons (no AI)", from, Style::QUIET, &|l| {
        Some(l.to_owned())
    });
    Ok(())
}

// =============================================================================================
// Scaled summons: the `minecraft:scale` attribute on mobs
// =============================================================================================

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn scaled_summons() {
    differential("scaled_summons", |lab| Box::pin(scaled_body(lab)));
}

/// Mobs summoned with a `minecraft:scale` in their saved `Attributes` (an adult base, a
/// baby's base plus an `add_value` modifier, a baby zombie's half scale): the scale
/// instance is loaded and synced like any other. Then `/attribute` sets the adult pig's
/// scale base to 3, and the tracker sends the new value.
async fn scaled_body(lab: &mut Lab<'_>) -> Result<()> {
    preamble(lab).await?;
    let from = lab.s.records().len();
    let nbt = "{Tags:[\"m\"],Rotation:[90f,0f],PersistenceRequired:1b,NoAI:1b,Silent:1b";
    let cases: [(&str, &str, String); 3] = [
        (
            "pig scale 2",
            "pig",
            "{Tags:[\"m\",\"s1\"],Rotation:[90f,0f],PersistenceRequired:1b,NoAI:1b,Silent:1b,attributes:[{id:\"minecraft:scale\",base:2.0d}]}".to_owned(),
        ),
        (
            "piglet scale 2",
            "pig",
            format!(
                "{},Age:-24000,attributes:[{{id:\"minecraft:scale\",base:1.0d,modifiers:[{{id:\"minecraft:generic.scale_test\",amount:1.0d,operation:\"add_value\"}}]}}]}}",
                nbt.replace("\"m\"", "\"m\",\"s2\"")
            ),
        ),
        (
            "zombie baby scale half",
            "zombie",
            format!(
                "{},IsBaby:1b,attributes:[{{id:\"minecraft:scale\",base:0.5d}}]}}",
                nbt.replace("\"m\"", "\"m\",\"s3\"")
            ),
        ),
    ];
    for (i, (label, kind, tag)) in cases.iter().enumerate() {
        let x = 3.5 + 2.0 * i as f64;
        lab.summon(label, kind, [x, -60.0, 0.5], tag).await?;
    }
    lab.steps("scaled ticks", 3).await?;
    // The scale each server holds: an ignored tag would leave all three at normal size, alike.
    for (tag, scale) in [("s1", "2.0"), ("s2", "2.0"), ("s3", "0.5")] {
        let answer = lab
            .cmd(&format!(
                "attribute @e[tag={tag},limit=1] minecraft:scale get"
            ))
            .await?;
        anyhow::ensure!(
            answer.ends_with(&format!(" {scale}")),
            "{tag}: the scale is not {scale}: {answer:?}"
        );
        lab.out.push(format!("{tag} scale {scale}"));
    }
    lab.cmd("attribute @e[tag=s1] minecraft:scale base set 3")
        .await?;
    lab.steps("scaled set", 3).await?;
    lab.window(
        "scaled summons and attribute set (no AI)",
        from,
        Style::QUIET,
        &|l| Some(l.to_owned()),
    );
    Ok(())
}

// =============================================================================================
// Hit and death
// =============================================================================================

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn hit_death() {
    differential("hit_death", |lab| Box::pin(hit_death_body(lab)));
}

/// A victim in front of Alpha, without AI, with no loot but a guaranteed golden sword for the
/// kinds that wear equipment.
pub(crate) async fn victim(
    lab: &mut Lab<'_>,
    label: &str,
    kind: &str,
    health: &str,
) -> Result<String> {
    let gear = if matches!(kind, "zombie" | "husk" | "skeleton") {
        ",equipment:{mainhand:{id:\"minecraft:golden_sword\",count:1}},drop_chances:{mainhand:2.0f}"
    } else {
        ""
    };
    lab.summon(
        label,
        kind,
        [0.5, -60.0, 2.0],
        &format!(
            "{{Tags:[\"m\"],Rotation:[180f,0f],PersistenceRequired:1b,NoAI:1b,DeathLootTable:\"minecraft:empty\"{health}{gear}}}"
        ),
    )
    .await
}

/// A line of a hit or a death, normalised (see the module documentation): the victim is `E1`,
/// other entities `<e>`, every experience orb one `<orb>` line, pickups ([`without_pickup`]),
/// the attack sound's variant, the victim's tracker movement, the drops' own movement and a
/// repeated drop `entity_data` dropped.
pub(crate) fn hit_line(
    l: &str,
    victim: &str,
    seen: &std::cell::RefCell<std::collections::HashSet<String>>,
) -> Option<String> {
    if l == "bundle" {
        return None;
    }
    // Alpha's level-up sound follows when a random orb reaches it.
    if l.starts_with("sound entity.player.levelup") {
        return None;
    }
    let mut l = norm_labels(&without_pickup(l)?, victim);
    // Other entities' own movement; entities never labelled (drops of an earlier kill that
    // are still settling) show as `#id`.
    if ["motion", "sync", "move", "teleport", "rot"]
        .iter()
        .any(|p| l.starts_with(&format!("{p} <e>")) || l.starts_with(&format!("{p} #")))
    {
        return None;
    }
    // The victim's own tracker movement after the knockback: whether a tracker pass falls
    // inside the hit's action, and its `[+3t ...]` steps, follow the wall clock (spike X0), so
    // only the knockback `motion` lines of the hit are compared.
    if ["move E1 ", "sync E1 ", "rot E1 "]
        .iter()
        .any(|p| l.starts_with(p))
    {
        return None;
    }
    if l.starts_with("add_entity") && l.contains("experience_orb") {
        return seen
            .borrow_mut()
            .insert("orb".to_owned())
            .then(|| "add_entity <orb>".to_owned());
    }
    if l.starts_with("entity_data") && l.contains(" [8=") {
        // An orb's value (`[8=3]`, no item name) is random.
        let tail = l.rsplit("[8=").next().unwrap_or("");
        if tail
            .trim_end_matches(']')
            .chars()
            .all(|c| c.is_ascii_digit())
        {
            return None;
        }
        if !seen.borrow_mut().insert(l.clone()) {
            return None;
        }
    }
    // Weak, strong and sweeping attacks follow the strength scale, which follows wall time.
    if let Some(i) = l.find("entity.player.attack.") {
        let end = l[i..].find(' ').map_or(l.len(), |j| i + j);
        l.replace_range(i..end, "entity.player.attack.<s>");
    }
    if l.starts_with("entity_data E1 [9=") && !l.starts_with("entity_data E1 [9=0f") {
        return Some("entity_data E1 [9=<health>]".to_owned());
    }
    Some(l)
}

/// Kills the victims, then their drops, and empties Alpha's inventory: a dropped golden sword
/// that rolled into Alpha's pickup box (or not, as its random motion decides) would otherwise
/// be the weapon of the next hits (a chicken killed by the first hit on one server only).
pub(crate) async fn clear_victims(lab: &mut Lab<'_>) -> Result<()> {
    lab.cmds(&[
        "kill @e[tag=m]",
        "kill @e[type=minecraft:item]",
        "clear Alpha",
    ])
    .await
}

/// Alpha's attributes once he picked up the golden sword a mob dropped. Whether he does so
/// within the death's ticks is drawn: the motion of a dropped item (`ItemEntity`'s
/// constructor) decides whether it comes within reach, like the pickup lines
/// [`without_pickup`] drops.
const PICKED_SWORD: &str = "attributes @Alpha [attack_speed=4 \
    [minecraft:base_attack_speed:-2.4000000953674316:0]]";

async fn hit_death_body(lab: &mut Lab<'_>) -> Result<()> {
    preamble(lab).await?;
    for kind in SPECIES {
        // The first hit (health masked: the strength scale follows wall time).
        let v = victim(lab, &format!("{kind} a"), kind, "").await?;
        lab.steps("settle", 2).await?;
        let from = lab.s.records().len();
        lab.attack(&format!("{kind} hit"), &v).await?;
        let seen = std::cell::RefCell::new(std::collections::HashSet::new());
        lab.section(&format!("{kind}: first hit"), from, Style::FULL, &|l| {
            hit_line(l, &v, &seen)
        });
        clear_victims(lab).await?;
        lab.steps("clear", 23).await?;

        // The killing hit and the death sequence.
        let v = victim(lab, &format!("{kind} b"), kind, ",Health:0.5f").await?;
        lab.steps("settle", 2).await?;
        let from = lab.s.records().len();
        lab.attack(&format!("{kind} kill"), &v).await?;
        for i in 1..=24 {
            lab.steps(&format!("death {i}"), 1).await?;
        }
        let seen = std::cell::RefCell::new(std::collections::HashSet::new());
        lab.section(
            &format!("{kind}: killing hit and death"),
            from,
            Style::QUIET,
            &|l| hit_line(l, &v, &seen).filter(|l| l != PICKED_SWORD),
        );
        clear_victims(lab).await?;
        lab.steps("clear", 2).await?;
    }
    Ok(())
}

// =============================================================================================
// Breeding
// =============================================================================================

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn breeding_cows() {
    differential("breeding_cows", |lab| Box::pin(breeding_body(lab)));
}

async fn breeding_body(lab: &mut Lab<'_>) -> Result<()> {
    preamble(lab).await?;
    lab.cmd("give Alpha minecraft:wheat 2").await?;
    let a = lab
        .summon(
            "cow a",
            "cow",
            [2.5, -60.0, 2.5],
            "{Tags:[\"m\"],PersistenceRequired:1b}",
        )
        .await?;
    let b = lab
        .summon(
            "cow b",
            "cow",
            [4.5, -60.0, 2.5],
            "{Tags:[\"m\"],PersistenceRequired:1b}",
        )
        .await?;
    lab.steps("settle", 2).await?;
    let from = lab.s.records().len();
    lab.interact("feed a", &a).await?;
    lab.interact("feed b", &b).await?;
    let mut baby_tick = None;
    for i in 1..=400 {
        lab.steps(&format!("breed {i}"), 1).await?;
        let index = lab.s.records().len() - 1;
        if lab
            .record_lines(index, Style::QUIET)
            .iter()
            .any(|l| l.starts_with("add_entity") && l.contains(" cow "))
        {
            baby_tick = Some(i);
            break;
        }
    }
    lab.steps("after", 5).await?;
    lab.section(
        "feeding two cows until the baby (positions, orb value and the tick masked)",
        from,
        Style::QUIET,
        &|l| {
            let l = &without_pickup(l)?;
            // Which parent shows the hearts at the mating tick is a coin flip.
            let l = if l.starts_with("add_entity") {
                mask(l, " at (", ") data")
            } else if l.contains("entity_data") && l.contains("[8=") {
                mask(l, "[8=", "]")
            } else if l.starts_with("entity_event") && l.ends_with(" 18") {
                "entity_event <parent> 18".to_owned()
            } else {
                l.to_owned()
            };
            Some(l)
        },
    );
    // The tick of the baby: Paper 59 after feeding; both within a few ticks of each other.
    lab.out.push(format!(
        "baby within 40..=120 ticks: {}",
        baby_tick.is_some_and(|n| (40..=120).contains(&n))
    ));
    Ok(())
}

// =============================================================================================
// Entity activation range 2
// =============================================================================================

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn activation_range() {
    differential("activation_range", |lab| Box::pin(ear_body(lab)));
}

/// Probes: name, offset east, offset south, platform height.
const PROBES: [(&str, f64, f64, f64); 11] = [
    ("near_20", 20.0, 0.0, 0.0),
    ("corner_31_31", 31.0, 31.0, 0.0),
    ("x_30", 30.0, 2.0, 0.0),
    ("x_32", 32.0, 4.0, 0.0),
    ("x_32_5", 32.5, 6.0, 0.0),
    ("x_33", 33.0, 8.0, 0.0),
    ("x_36", 36.0, 12.0, 0.0),
    ("z_32_5", 2.0, 32.5, 0.0),
    ("out_31_45", 31.0, 45.0, 0.0),
    ("west_33_5", -33.5, -12.0, 0.0),
    ("high_20", 20.0, 10.0, 120.0),
];

/// Each chicken's `EggLayTime` counter, which only moves in a tick that runs `aiStep` (read
/// from saved data: Plank's `tellraw` resolves no NBT component).
async fn egg_times(lab: &mut Lab<'_>) -> Result<BTreeMap<String, i64>> {
    let mut chunks: Vec<ChunkPos> = PROBES
        .iter()
        .map(|&(_, dx, dz, _)| {
            ChunkPos::new(
                ((0.5 + dx) / 16.0).floor() as i32,
                ((0.5 + dz) / 16.0).floor() as i32,
            )
        })
        .collect();
    chunks.sort_unstable();
    chunks.dedup();
    let mut out = BTreeMap::new();
    for entity in lab.s.saved_entity_list(&chunks).await? {
        let tags = entity_tags(&entity);
        let Some(name) = tags.split(',').find(|t| PROBES.iter().any(|p| p.0 == *t)) else {
            continue;
        };
        let value = entity
            .get("EggLayTime")
            .and_then(Tag::as_i64)
            .unwrap_or(i64::MIN);
        out.insert(name.to_owned(), value);
    }
    Ok(out)
}

/// `A` (ticked in nearly every one of `n` ticks), `I` (at most a few times: the inactive
/// tick of the 20-tick check) or `?`.
fn class(delta: i64, n: i64) -> char {
    if delta >= n - 2 {
        'A'
    } else if delta <= n / 8 + 1 {
        'I'
    } else {
        '?'
    }
}

fn classes(
    lab: &mut Lab<'_>,
    title: &str,
    before: &BTreeMap<String, i64>,
    after: &BTreeMap<String, i64>,
    n: i64,
) {
    lab.out
        .push(format!("## {title} ({n} ticks): A active, I inactive"));
    for (name, b) in before {
        let a = after.get(name).copied().unwrap_or(i64::MIN);
        lab.out.push(format!("{name} {}", class((b - a).abs(), n)));
    }
}

async fn ear_body(lab: &mut Lab<'_>) -> Result<()> {
    preamble(lab).await?;
    lab.cmds(&[
        "fill 17 -61 4 23 59 16 stone",
        "fill 33 -61 14 39 59 26 stone",
    ])
    .await?;
    for (name, dx, dz, height) in PROBES {
        let (x, z, y) = (0.5 + dx, 0.5 + dz, -60.0 + height);
        let command = format!(
            "summon minecraft:chicken {x} {y} {z} {{Tags:[\"m\",\"{name}\"],NoAI:1b,OnGround:1b,Silent:1b,PersistenceRequired:1b,EggLayTime:100000}}"
        );
        let answer = lab.cmd(&command).await?;
        ensure!(
            answer.to_ascii_lowercase().contains("summoned"),
            "`{command}` answered {answer:?}"
        );
    }
    // Young entities are never throttled and an immunity follows: age them first.
    lab.s.run_ticks("age 400", 400).await?;
    let base = egg_times(lab).await?;
    ensure!(
        base.len() == PROBES.len(),
        "saved {} of {} probes",
        base.len(),
        PROBES.len()
    );
    lab.s.run_ticks("measure 1", 40).await?;
    let after = egg_times(lab).await?;
    classes(lab, "Alpha at the origin", &base, &after, 40);
    // Alpha 30 blocks east: what is inside the new box is active at once.
    lab.cmd("tp Alpha 30.5 -60 0.5").await?;
    lab.s.run_ticks("settle", 40).await?;
    let base = egg_times(lab).await?;
    lab.s.run_ticks("measure 2", 20).await?;
    let after = egg_times(lab).await?;
    classes(lab, "Alpha at x 30.5", &base, &after, 20);
    Ok(())
}

// =============================================================================================
// Seeded lockstep
// =============================================================================================

/// Builds the seeded-random plugin once per process and returns the jar (spike X1).
pub(crate) fn plugin_jar() -> &'static [u8] {
    static JAR: OnceLock<Vec<u8>> = OnceLock::new();
    JAR.get_or_init(|| {
        let cache = RuntimeCache::ensure().unwrap();
        let script =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docker/paper/seed-plugin/build.sh");
        let out = target_dir().join("plank-seed-plugin");
        let _ = std::fs::remove_dir_all(&out);
        let status = Command::new("bash")
            .arg(&script)
            .arg(&cache.dir)
            .arg(&out)
            .status()
            .unwrap();
        assert!(status.success(), "building the seed plugin failed");
        std::fs::read(out.join("PlankSeed.jar")).unwrap()
    })
}

const SEED: i64 = 1_137;
const STEPS: usize = 190;
const COW_AT: [f64; 3] = [3.5, -60.0, 3.5];
const ZOMBIE_AT: [f64; 3] = [-3.5, -60.0, 3.5];

/// What one mob looks like after a step: position, rotation, ground contact.
#[derive(Debug, Clone, PartialEq)]
struct Seen {
    pos: [f64; 3],
    rot: [f32; 2],
    ground: bool,
}

/// `[1.5d, -60.0d]` and the like: the numbers.
fn numbers(text: &str) -> Vec<f64> {
    text.trim()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .split(',')
        .filter_map(|n| {
            n.trim()
                .trim_end_matches(['d', 'f', 'b'])
                .parse::<f64>()
                .ok()
        })
        .collect()
}

fn game_time(rcon: &mut plank_testkit::rcon::Rcon) -> Result<i64> {
    let answer = rcon.command("time query gametime")?;
    answer
        .rsplit(|c: char| !c.is_ascii_digit())
        .find(|s| !s.is_empty())
        .and_then(|s| s.parse().ok())
        .with_context(|| format!("time query answered {answer:?}"))
}

fn paper_step(rcon: &mut plank_testkit::rcon::Rcon) -> Result<()> {
    let before = game_time(rcon)?;
    let answer = rcon.command("tick step 1")?;
    let started = Instant::now();
    while game_time(rcon)? <= before {
        ensure!(
            started.elapsed() < Duration::from_secs(10),
            "the step never ran ({answer:?})"
        );
        std::thread::sleep(Duration::from_millis(2));
    }
    Ok(())
}

fn paper_seen(rcon: &mut plank_testkit::rcon::Rcon, tag: &str) -> Result<Seen> {
    let mut get = |key: &str| -> Result<String> {
        let answer = rcon.command(&format!("data get entity @e[tag={tag},limit=1] {key}"))?;
        Ok(answer
            .split_once("data: ")
            .map_or(answer.clone(), |(_, v)| v.to_owned()))
    };
    let pos = numbers(&get("Pos")?);
    let rot = numbers(&get("Rotation")?);
    let ground = get("OnGround")?.trim().starts_with('1');
    ensure!(pos.len() == 3 && rot.len() == 2, "no entity tagged {tag}");
    Ok(Seen {
        pos: [pos[0], pos[1], pos[2]],
        rot: [rot[0] as f32, rot[1] as f32],
        ground,
    })
}

fn plank_seen(world: &MemoryWorld, id: i32) -> Seen {
    let base = &world.context_ref().entities.get(id).unwrap().base;
    Seen {
        pos: [base.pos.x, base.pos.y, base.pos.z],
        rot: [base.yaw, base.pitch],
        ground: base.on_ground,
    }
}

/// Plank's replay: a stone floor under y = -60, the shared randoms seeded like the plugin,
/// the cow and then the zombie created at the same spots with yaw 0.
fn plank_trace() -> Vec<(Seen, Seen)> {
    let mut world = MemoryWorld::new();
    let floor = plank_data::blocks::default_state("minecraft:grass_block").unwrap();
    for x in -16..16 {
        for z in -16..16 {
            world.put(BlockPos::new(x, -61, z), floor);
        }
    }
    world.context().environment.difficulty = 2;
    world.context().environment.day_time = 18_000;
    world.seed_randoms(SEED, SEED, SEED);
    let mut ids = Vec::new();
    for (name, at) in [("minecraft:cow", COW_AT), ("minecraft:zombie", ZOMBIE_AT)] {
        let id = world.add_mob(name, Vec3::new(at[0], at[1], at[2]));
        if let Some(entity) = world.context().entities.get_mut(id) {
            entity.base.yaw = 0.0;
            entity.base.old_yaw = 0.0;
            if let EntityKind::Mob(mob) = &mut entity.kind {
                mob.mob.body.head_yaw = 0.0;
                mob.mob.body.old_head_yaw = 0.0;
                mob.mob.body.body_yaw = 0.0;
                mob.mob.body.old_body_yaw = 0.0;
            }
        }
        plank_game::entity::mob::spawn::on_added(&mut world, id);
        ids.push(id);
    }
    let mut out = vec![(plank_seen(&world, ids[0]), plank_seen(&world, ids[1]))];
    for _ in 0..STEPS {
        world.step(1);
        out.push((plank_seen(&world, ids[0]), plank_seen(&world, ids[1])));
    }
    out
}

fn paper_trace() -> Result<Vec<(Seen, Seen)>> {
    let setup = setup()
        .with_paper_file("plugins/PlankSeed.jar", plugin_jar())
        .with_paper_property("pause-when-empty-seconds", "-1");
    let server = TickServer::start(Kind::Paper, &setup)?;
    let mut rcon = server.connect()?;
    for command in [
        "gamerule advance_time false",
        "time set midnight",
        "difficulty normal",
        "forceload add -16 -16 16 16",
        "kill @e[type=!minecraft:player]",
        "tick freeze",
    ] {
        println!("`{command}`: {}", rcon.command(command)?.trim());
    }
    // The killed animals play their 20-tick death.
    for _ in 0..30 {
        paper_step(&mut rcon)?;
    }
    let answer = rcon.command(&format!("plankseed {SEED} level"))?;
    ensure!(
        answer.contains("seeded"),
        "the plugin did not load: {answer:?}"
    );
    let pos = |at: [f64; 3]| format!("{} {} {}", at[0], at[1], at[2]);
    rcon.command(&format!(
        "summon minecraft:cow {} {{Tags:[\"sdc\"],Rotation:[0f,0f]}}",
        pos(COW_AT)
    ))?;
    rcon.command(&format!(
        "summon minecraft:zombie {} {{Tags:[\"sdz\"],Rotation:[0f,0f]}}",
        pos(ZOMBIE_AT)
    ))?;
    let mut out = vec![(paper_seen(&mut rcon, "sdc")?, paper_seen(&mut rcon, "sdz")?)];
    for _ in 0..STEPS {
        paper_step(&mut rcon)?;
        out.push((paper_seen(&mut rcon, "sdc")?, paper_seen(&mut rcon, "sdz")?));
    }
    drop(rcon);
    drop(server);
    Ok(out)
}

/// The first record where a mob differs, as text (`None`: identical over every record).
fn first_divergence(paper: &[(Seen, Seen)], plank: &[(Seen, Seen)]) -> Option<String> {
    for (tick, (p, k)) in paper.iter().zip(plank).enumerate() {
        if p.0 != k.0 {
            return Some(format!(
                "cow at tick {tick}: Paper {:?} / Plank {:?}",
                p.0, k.0
            ));
        }
        if p.1 != k.1 {
            return Some(format!(
                "zombie at tick {tick}: Paper {:?} / Plank {:?}",
                p.1, k.1
            ));
        }
    }
    None
}

/// A cow and a zombie, frozen and stepped from the same seeds, are at the same position with
/// the same rotation in every tick of the first 190 (no player: the activation immunity of a
/// fresh entity covers them). Exact parity needs every draw of every goal in order; when a
/// species stops being exact this test reports the first tick that differs (the notes of spike
/// X1 list the callers to count with the plugin's counting mode).
#[test]
#[ignore = "Docker: seeded Paper (plugin from spike X1) against plank-game's in-memory replay"]
fn seeded_lockstep() {
    // The in-memory Plank world reads registry data, and this integration test is not built as
    // plank-game's own test build (where MemoryWorld installs it), so install it here first.
    plank_mojang::testing::install_registries().expect("official server jar");
    let plank = plank_trace();
    let paper = paper_trace().unwrap();
    assert_eq!(paper.len(), plank.len());
    // The comparison must not be vacuous: something moved or turned.
    let first = &paper[0];
    let moved = paper
        .iter()
        .filter(|(c, z)| c != &first.0 || z != &first.1)
        .count();
    println!(
        "Paper: {moved} of {} records differ from the first",
        paper.len()
    );
    assert!(
        moved > 20,
        "the mobs hardly moved ({moved} records): the lockstep proves nothing"
    );
    if let Some(first) = first_divergence(&paper, &plank) {
        panic!("seeded lockstep diverged: {first}");
    }
}
