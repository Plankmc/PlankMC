//! M11e SD: villages with a real bot player on an in-process Plank (the rules that depend on
//! a player cannot be accepted from a player-less unit test).
//!
//! * [`trade`]: a villager's merchant screen opens by right-click; `select_trade` moves the
//!   payment, a quick-move take awards xp and counts the use; the villager's saved NBT and the
//!   client's menu view are asserted.
//! * [`cure`]: a zombie villager loaded mid-conversion finishes into a villager that keeps its
//!   data, xp and a major-positive gossip for the curing player.
//! * [`poi_persistence`]: a bed, a job site and a bell claimed by a villager are saved in the
//!   `poi` region file with their tickets taken, and survive a restart.
//!
//! * [`raid`]: bad omen in a village becomes a raid omen, the raid forms when it ends, its
//!   boss bar reaches the player, the first wave spawns and the raids saved data is written.
//!
//! ```text
//! cargo nextest run -p plank-testkit --test inprocess -E 'test(/^villages_e2e::/)'
//! ```

// Test code: panicking on failure is the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::print_stdout)]
// Linear scripts.
#![allow(clippy::too_many_lines)]

use anyhow::{Context, Result, ensure};
use plank_protocol::decode_exact;
use plank_protocol::ids_26_3::play::clientbound as cb;
use plank_protocol::packets::play::inventory::ClickType;
use plank_protocol::packets::play::{
    BossBarOverlay, BossEvent, BossEventOperation, Interact, InteractionHand, OpenScreen,
    SelectTrade,
};
use plank_protocol::types::{LpVec3, VarInt};
use plank_testkit::inventory_cases::blind;
use plank_testkit::tick_cases::{Kind, TickScript, TickServer, TickSetup};
use plank_types::{ChunkPos, Vec3};

const ALPHA: &str = "Alpha";

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}

fn setup() -> TickSetup {
    TickSetup::default().with_operators(&[ALPHA])
}

fn chunks() -> Vec<ChunkPos> {
    let mut out = Vec::new();
    for x in -1..=1 {
        for z in -1..=1 {
            out.push(ChunkPos::new(x, z));
        }
    }
    out
}

/// Runs `body` against a new Plank with Alpha joined.
fn run<F>(body: F)
where
    F: for<'a, 'b> FnOnce(
        &'b mut TickScript<'a>,
    )
        -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<()>> + 'b>>,
{
    let server = TickServer::start(Kind::Plank, &setup()).unwrap();
    let result = runtime().block_on(async {
        let mut script = TickScript::start(&server, &[ALPHA]).await?;
        let result = body(&mut script).await;
        let _ = script.finish().await;
        result
    });
    drop(server.stop().unwrap());
    result.unwrap();
}

/// Right-clicks entity `label` with an empty main hand.
async fn interact(script: &mut TickScript<'_>, label: &str) -> Result<()> {
    let id = script
        .labels()
        .id_of(label)
        .with_context(|| format!("no entity labelled {label}"))?;
    let marks = script.begin();
    script
        .session(ALPHA)?
        .send(&Interact {
            entity_id: VarInt(id),
            hand: InteractionHand::MainHand,
            location: LpVec3(Vec3::new(0.0, 0.5, 0.0)),
            using_secondary_action: false,
        })
        .await?;
    script.end("interact", &marks).await?;
    Ok(())
}

/// The last container id Alpha saw opened.
fn last_open_id(script: &mut TickScript<'_>) -> Result<i32> {
    let session = script.session(ALPHA)?;
    session
        .trace()
        .packets
        .iter()
        .rev()
        .find(|packet| packet.id == cb::OPEN_SCREEN)
        .and_then(|packet| decode_exact::<OpenScreen>(packet.body.as_slice()).ok())
        .map(|open| open.container_id.0)
        .context("no open_screen")
}

/// One saved entity of `chunks` carrying `tag`.
async fn saved_with_tag(
    script: &mut TickScript<'_>,
    tag: &str,
) -> Result<Vec<plank_nbt::Compound>> {
    let entities = script.saved_entity_list(&chunks()).await?;
    Ok(entities
        .into_iter()
        .filter(|entity| {
            plank_testkit::tick_cases::entity_tags(entity)
                .split(',')
                .any(|t| t == tag)
        })
        .collect())
}

fn field(entity: &plank_nbt::Compound, path: &[&str]) -> Option<String> {
    let mut tag = entity.get(path[0])?;
    for key in &path[1..] {
        tag = tag.as_compound()?.get(key)?;
    }
    Some(plank_testkit::blocks_cases::canon(tag))
}

// =============================================================================================
// Trade
// =============================================================================================

#[test]
fn trade() {
    run(|script| {
        Box::pin(async move {
            script
                .commands(&[
                    "gamemode survival Alpha",
                    "tp Alpha 0.5 -60 0.5 0 0",
                    "time set 1000",
                    "gamerule advance_time false",
                    "give Alpha minecraft:emerald 5",
                ])
                .await?;
            let villager = script
                .summon(
                    "villager",
                    "villager",
                    [3.5, -60.0, 2.5],
                    "{Tags:[\"m\"],PersistenceRequired:1b,NoAI:1b,Silent:1b,VillagerData:{type:\"minecraft:plains\",profession:\"minecraft:farmer\",level:1},VillagerDataFinalized:1b,Xp:0,Offers:{Recipes:[{buy:{id:\"minecraft:emerald\",count:2},sell:{id:\"minecraft:bread\",count:3},maxUses:4,xp:2}]}}",
                )
                .await?
                .context("the villager was not added")?;
            script.steps("settle", 3).await?;
            interact(script, &villager).await?;
            script.steps("menu", 2).await?;
            let window = last_open_id(script)?;

            let marks = script.begin();
            script
                .session(ALPHA)?
                .send(&SelectTrade { item: VarInt(0) })
                .await?;
            script.end("select", &marks).await?;
            script.steps("selected", 2).await?;

            script
                .click_step_handled("take", ALPHA, &blind(window, 2, 0, ClickType::QuickMove))
                .await?;
            script.steps("taken", 3).await?;

            // The client's menu: Paper's quick-move loop traded twice (5 emeralds, cost 2),
            // so one emerald is left in the payment slot and both breads are in the slots.
            let view = script.session(ALPHA)?.menu_view()?;
            let emerald = plank_items::ItemId::from_name("minecraft:emerald").unwrap();
            let bread = plank_items::ItemId::from_name("minecraft:bread").unwrap();
            let payment = view.slot(window, 0);
            ensure!(
                payment.item() == emerald && payment.count() == 1,
                "payment slot after the trade: {payment:?}"
            );
            let sold: i32 = (3usize..39)
                .map(|slot| view.slot(window, slot))
                .filter(|stack| stack.item() == bread)
                .map(|stack| stack.count())
                .sum();
            ensure!(sold == 6, "bread received: {sold}, expected 6");

            let saved = saved_with_tag(script, "m").await?;
            ensure!(saved.len() == 1, "{} villagers saved", saved.len());
            let villager = &saved[0];
            ensure!(
                field(villager, &["Xp"]).as_deref() == Some("4"),
                "xp: {:?}",
                field(villager, &["Xp"])
            );
            ensure!(
                field(villager, &["Offers"]).is_some_and(|offers| offers.contains("uses: 2")),
                "offers: {:?}",
                field(villager, &["Offers"])
            );
            Ok(())
        })
    });
}

// =============================================================================================
// Cure
// =============================================================================================

#[test]
fn cure() {
    run(|script| {
        Box::pin(async move {
            let owner = plank_testkit::tick_cases::owner_snbt(ALPHA);
            script
                .commands(&[
                    "gamemode survival Alpha",
                    "tp Alpha 0.5 -60 0.5 0 0",
                    "time set 1000",
                    "gamerule advance_time false",
                ])
                .await?;
            script
                .command(&format!(
                    "summon minecraft:zombie_villager 3.5 -60 2.5 \
                     {{Tags:[\"m\"],PersistenceRequired:1b,ConversionTime:40,\
                     ConversionPlayer:{owner},\
                     VillagerData:{{type:\"minecraft:plains\",profession:\"minecraft:librarian\",level:2}},\
                     Xp:5}}"
                ))
                .await?;
            script.run_ticks("convert", 120).await?;
            let saved = saved_with_tag(script, "m").await?;
            ensure!(
                saved
                    .iter()
                    .all(|e| e.string("id") != Some("minecraft:zombie_villager")),
                "the zombie villager was not converted"
            );
            let villager = saved
                .iter()
                .find(|e| e.string("id") == Some("minecraft:villager"))
                .context("no villager after the cure")?;
            let data = field(villager, &["VillagerData"]).unwrap_or_default();
            ensure!(data.contains("librarian"), "villager data: {data}");
            ensure!(
                field(villager, &["Xp"]).as_deref() == Some("5"),
                "the xp did not transfer: {:?}",
                field(villager, &["Xp"])
            );
            let gossips = field(villager, &["Gossips"]).unwrap_or_default();
            ensure!(
                gossips.contains("major_positive"),
                "no major positive gossip for the cure: {gossips}"
            );
            Ok(())
        })
    });
}

// =============================================================================================
// POI persistence
// =============================================================================================

/// The `pos`/`type`/`free_tickets` of every POI record in a section compound.
fn poi_records(section: &plank_nbt::Compound) -> Vec<String> {
    section
        .list("Records")
        .unwrap_or_default()
        .iter()
        .filter_map(plank_nbt::Tag::as_compound)
        .map(|record| {
            format!(
                "{} {} tickets={}",
                record.string("type").unwrap_or("?"),
                record
                    .get("pos")
                    .map_or_else(|| "none".to_owned(), plank_testkit::blocks_cases::canon),
                record.int("free_tickets").unwrap_or(0)
            )
        })
        .collect()
}

/// The saved POI records of chunk `(0, 0)`, section `-4` (the villagers' section at y -60).
fn saved_poi_records(world: &std::path::Path) -> Vec<String> {
    let candidates = [
        world.join("poi/r.0.0.mca"),
        world.join("dimensions/minecraft/overworld/poi/r.0.0.mca"),
    ];
    let region = candidates
        .iter()
        .find(|path| path.is_file())
        .unwrap_or_else(|| panic!("no poi region file at {candidates:?}"));
    let records = plank_testkit::world_scan::read_region(region).unwrap();
    let record = records
        .iter()
        .find(|record| record.pos == ChunkPos::new(0, 0))
        .expect("no poi record for chunk (0, 0)");
    let root = record.nbt().expect("the poi record is not NBT");
    let sections = root.compound("Sections").expect("no Sections compound");
    let mut keys: Vec<&str> = sections.iter().map(|(key, _)| key).collect();
    keys.sort_unstable();
    let section = sections
        .compound("-4")
        .unwrap_or_else(|| panic!("no section -4; sections {keys:?}"));
    poi_records(section)
}

/// The villager's answers for its bed, job site and bell. Each memory is asked by itself:
/// like Paper, the remote console cuts a long answer, such as the whole brain, after a few
/// dozen parts.
async fn places_of(script: &mut TickScript<'_>) -> Result<Vec<String>> {
    let queries = [
        "minecraft:home",
        "minecraft:job_site",
        "minecraft:meeting_point",
    ]
    .map(|memory| {
        format!(
            "data get entity @e[type=minecraft:villager,tag=m,limit=1] \
             Brain.memories.\"{memory}\""
        )
    });
    script
        .commands(&queries.each_ref().map(String::as_str))
        .await
}

/// Runs ticks until the villager has claimed its bed, its job site (not only the potential
/// one) and the bell, at most 1200: it looks for them at random times, so a fixed number of
/// ticks is chance. Fails with the three answers.
async fn wait_for_places(script: &mut TickScript<'_>) -> Result<()> {
    let mut places = Vec::new();
    for _ in 0..60 {
        script.run_ticks("brain", 20).await?;
        places = places_of(script).await?;
        // A missing memory is answered with an error that names it too.
        if places
            .iter()
            .all(|answer| answer.contains("has the following entity data"))
        {
            return Ok(());
        }
    }
    anyhow::bail!(
        "the villager has not claimed its bed, job site and bell in 1200 ticks: {places:?}"
    )
}

#[test]
fn poi_persistence() {
    let server = TickServer::start(Kind::Plank, &setup()).unwrap();
    runtime()
        .block_on(async {
            let mut script = TickScript::start(&server, &[ALPHA]).await?;
            script
                .commands(&[
                    "gamemode creative Alpha",
                    "tp Alpha 0.5 -60 0.5 0 0",
                    "gamerule advance_time false",
                    "setblock 4 -60 0 minecraft:red_bed[part=head,facing=north]",
                    "setblock 4 -60 1 minecraft:red_bed[part=foot,facing=north]",
                    "setblock 2 -60 4 minecraft:composter",
                    "setblock 0 -60 3 minecraft:bell[attachment=floor,facing=north]",
                    "summon minecraft:villager 3.5 -60 2.5 {Tags:[\"m\"],PersistenceRequired:1b,Silent:1b}",
                ])
                .await?;
            script.steps("settle", 5).await?;
            // The work hours: a villager walks to a job site only while it is idle, works or
            // plays. It looks for a bed and the bell at any time. Then night, as it rests.
            script.command("time set 3000").await?;
            wait_for_places(&mut script).await?;
            script.command("time set 18000").await?;
            script.run_ticks("night", 40).await?;
            script.finish().await?;
            anyhow::Ok(())
        })
        .unwrap();
    let world = server.stop().unwrap();

    // The poi region file of the level: the bell's 32 tickets minus the villager's meeting
    // claim, the composter's one ticket taken and the bed's one ticket taken.
    let records = saved_poi_records(world.path());
    assert!(
        records
            .iter()
            .any(|record| record.starts_with("minecraft:meeting") && record.ends_with("tickets=31")),
        "the bell's ticket is not taken: {records:?}"
    );
    assert!(
        records
            .iter()
            .any(|record| record.starts_with("minecraft:farmer") && record.ends_with("tickets=0")),
        "the composter's ticket is not taken: {records:?}"
    );
    assert!(
        records
            .iter()
            .any(|record| record.starts_with("minecraft:home") && record.ends_with("tickets=0")),
        "the bed's ticket is not taken: {records:?}"
    );

    // The villager reloads its job-site memory from the same POI section.
    let setup = TickSetup::default()
        .with_operators(&[ALPHA])
        .with_world(world.path());
    let server = TickServer::start(Kind::Plank, &setup).unwrap();
    runtime()
        .block_on(async {
            let mut script = TickScript::start(&server, &[ALPHA]).await?;
            script.steps("load", 5).await?;
            let saved = saved_with_tag(&mut script, "m").await?;
            ensure!(
                saved.len() == 1,
                "{} villagers after the restart",
                saved.len()
            );
            let job = field(&saved[0], &["Brain", "memories", "minecraft:job_site"]);
            let places = places_of(&mut script).await?;
            ensure!(
                job.as_deref().is_some_and(|job| job.contains("2, -60, 4")),
                "job-site memory after the restart: {job:?}; places: {places:?}"
            );
            script.finish().await?;
            anyhow::Ok(())
        })
        .unwrap();
    drop(server.stop().unwrap());
}

// =============================================================================================
// Raid
// =============================================================================================

/// The `raids.dat` of the overworld in a world directory.
fn saved_raids(world: &std::path::Path) -> Option<plank_nbt::Compound> {
    [
        world.join("data/minecraft/raids.dat"),
        world.join("dimensions/minecraft/overworld/data/minecraft/raids.dat"),
    ]
    .iter()
    .find(|path| path.is_file())
    .and_then(|path| plank_anvil::nbt_file::read_gzip_nbt(path).ok().flatten())
}

#[test]
fn raid() {
    let setup = setup().with_distances(12, 12);
    let server = TickServer::start(Kind::Plank, &setup).unwrap();
    runtime()
        .block_on(async {
            let mut script = TickScript::start(&server, &[ALPHA]).await?;
            // The poi_persistence village: a bell the villager claims as its meeting point.
            script
                .commands(&[
                    "gamemode creative Alpha",
                    "difficulty hard",
                    "tp Alpha 0.5 -60 0.5 0 0",
                    "gamerule advance_time false",
                    "setblock 4 -60 0 minecraft:red_bed[part=head,facing=north]",
                    "setblock 4 -60 1 minecraft:red_bed[part=foot,facing=north]",
                    "setblock 2 -60 4 minecraft:composter",
                    "setblock 0 -60 3 minecraft:bell[attachment=floor,facing=north]",
                    "summon minecraft:villager 3.5 -60 2.5 {Tags:[\"m\"],PersistenceRequired:1b,Silent:1b}",
                ])
                .await?;
            script.steps("settle", 5).await?;
            // The work hours, in which it takes the composter, then night.
            script.command("time set 3000").await?;
            wait_for_places(&mut script).await?;
            script.command("time set 18000").await?;
            // Bad omen inside the village: it is consumed into a raid omen.
            script
                .command("effect give Alpha minecraft:bad_omen 1000000 0")
                .await?;
            script.run_ticks("omen", 5).await?;
            // The raid omen lasts 30 s; the raid forms when it ends, then its pre-raid
            // cooldown (15 s) runs before the first wave.
            for stretch in 0..6 {
                script.run_ticks(&format!("raid {stretch}"), 200).await?;
            }
            let bars: Vec<BossEvent> = script
                .session(ALPHA)?
                .trace()
                .packets
                .iter()
                .filter(|packet| packet.id == cb::BOSS_EVENT)
                .filter_map(|packet| decode_exact::<BossEvent>(packet.body.as_slice()).ok())
                .collect();
            ensure!(!bars.is_empty(), "no boss bar packet reached Alpha");
            ensure!(
                bars.iter().any(|bar| matches!(
                    &bar.operation,
                    BossEventOperation::Add {
                        overlay: BossBarOverlay::Notched10,
                        ..
                    }
                )),
                "no raid boss bar was added: {bars:?}"
            );
            let raiders = script
                .command("execute if entity @e[type=minecraft:pillager]")
                .await?;
            ensure!(
                !raiders.to_ascii_lowercase().contains("failed"),
                "no pillager of the first wave: {raiders}"
            );
            script.finish().await?;
            anyhow::Ok(())
        })
        .unwrap();
    let world = server.stop().unwrap();

    let saved = saved_raids(world.path()).expect("the raids saved data");
    let data = saved.compound("data").expect("the data compound");
    let raids = data.list("raids").expect("the raids list");
    assert_eq!(raids.len(), 1, "one raid: {saved:?}");
    let raid = raids[0].as_compound().expect("a raid compound");
    assert_eq!(raid.int("groups_spawned"), Some(1));
    assert_eq!(raid.boolean("started"), Some(true));
}
