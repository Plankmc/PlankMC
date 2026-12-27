//! A player who carries very large stacks, through an in-process Plank: which of them the
//! client is shown, and that the ones it is not shown come when they can.

// Test code: panicking on failure is the point.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::time::Duration;

use plank_nbt::{Compound, Tag};
use plank_protocol::Decode;
use plank_protocol::packets::play::ClickType;
use plank_protocol::types::VarInt;
use plank_testkit::client::Session;
use plank_testkit::harness::start_plank;
use plank_testkit::interaction::Click;
use plank_testkit::inventory_cases::blind;
use plank_types::offline_uuid;

const NAME: &str = "Alpha";
/// The first main inventory slot, the same number in window 0 and in the player's file.
const FIRST: i16 = 9;
/// The large boxes, in the slots from [`FIRST`].
const BOXES: i16 = 16;
/// An empty slot below the boxes and one in the hotbar.
const BELOW: i16 = 35;
const HOTBAR: i16 = 40;
const EMPTY: i16 = 41;
/// A packet longer than this carries one of the boxes.
const LARGE: usize = 4_000_000;

/// A shulker box of about 5 MB, as the player's file holds it: five items of about 1 MB,
/// each within what one NBT value may take when it is read back.
fn boxed(slot: i16) -> Tag {
    let pages: Vec<Tag> = (0..30)
        .map(|_| Tag::String("x".repeat(32 * 1024)))
        .collect();
    let paper = Compound::new()
        .with("id", "minecraft:paper")
        .with("count", 1)
        .with(
            "components",
            Compound::new().with(
                "minecraft:custom_data",
                Compound::new().with("pages", Tag::List(pages)),
            ),
        );
    let items: Vec<Tag> = (0..5)
        .map(|inner| {
            Tag::Compound(
                Compound::new()
                    .with("slot", inner)
                    .with("item", paper.clone()),
            )
        })
        .collect();
    Tag::Compound(
        Compound::new()
            .with("Slot", Tag::Byte(i8::try_from(slot).unwrap()))
            .with("id", "minecraft:shulker_box")
            .with("count", 1)
            .with(
                "components",
                Compound::new().with("minecraft:container", Tag::List(items)),
            ),
    )
}

/// The slots of the large slot packets received from packet `from` on, in order.
fn shown(session: &Session, from: usize) -> Vec<i16> {
    session.trace().packets[from..]
        .iter()
        .filter(|packet| {
            packet.name() == "minecraft:container_set_slot" && packet.body.len() > LARGE
        })
        .map(|packet| {
            let mut body: &[u8] = &packet.body;
            VarInt::decode(&mut body).unwrap();
            VarInt::decode(&mut body).unwrap();
            i16::from_be_bytes([body[0], body[1]])
        })
        .collect()
}

/// Reads until the menu packets stop: the server's periodic ones never do.
async fn settle(session: &mut Session) {
    let quiet = session
        .pump_until_signal_quiet(
            Duration::from_secs(3),
            Duration::from_secs(120),
            &mut |packet| {
                let name = packet.name();
                name.contains("container") || name.ends_with("cursor_item")
            },
        )
        .await
        .unwrap();
    assert!(quiet, "the menu packets stop");
}

/// The menu's state id, as the last slot packet told it. Read from the packet's head:
/// decoding every large stack before each click would take minutes.
fn state_id(session: &Session) -> i32 {
    let packet = session
        .trace()
        .packets
        .iter()
        .rev()
        .find(|packet| packet.name() == "minecraft:container_set_slot")
        .expect("a slot packet");
    let mut body: &[u8] = &packet.body;
    VarInt::decode(&mut body).unwrap();
    VarInt::decode(&mut body).unwrap().0
}

/// One click that predicts nothing, and the large slots it made the server send.
async fn clicked(session: &mut Session, click: Click) -> Vec<i16> {
    let click = if click.state_id.is_none() {
        let current = state_id(session);
        click.state_id(current)
    } else {
        click
    };
    let from = session.trace().packets.len();
    session.click(&click).await.unwrap();
    settle(session).await;
    shown(session, from)
}

#[test]
fn large_slots_left_out_are_the_same_every_join_and_come_later() {
    let server = start_plank(Some(256)).unwrap();
    let world = server.world_path().to_path_buf();
    let level = plank_anvil::nbt_file::read_gzip_nbt(&world.join("level.dat"))
        .unwrap()
        .unwrap();
    let data_version = level.compound("Data").unwrap().int("DataVersion").unwrap();
    let boxes: Vec<Tag> = (FIRST..FIRST + BOXES).map(boxed).collect();
    let stored = Compound::new()
        .with("DataVersion", data_version)
        .with("Inventory", Tag::List(boxes));
    let players = world.join("players").join("data");
    std::fs::create_dir_all(&players).unwrap();
    std::fs::write(
        players.join(format!("{}.dat", offline_uuid(NAME))),
        plank_anvil::nbt_file::encode_gzip_nbt(&stored).unwrap(),
    )
    .unwrap();

    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        // The first large slots go, in slot order, once: the join's second send has no
        // room for any of them.
        let mut session = Session::join(server.local_addr(), NAME).await.unwrap();
        settle(&mut session).await;
        let first = shown(&session, 0);
        let count = i16::try_from(first.len()).unwrap();
        assert!((2..BOXES - 1).contains(&count), "{first:?}");
        assert_eq!(first, (FIRST..FIRST + count).collect::<Vec<_>>());
        drop(session);
        let mut session = Session::join(server.local_addr(), NAME).await.unwrap();
        settle(&mut session).await;
        assert_eq!(shown(&session, 0), first);

        // A box that was left out comes when its stack changes: picked up, then put down.
        let unshown = FIRST + count;
        let pick = blind(0, unshown, 0, ClickType::Pickup);
        let from = session.trace().packets.len();
        clicked(&mut session, pick).await;
        assert!(
            session.trace().packets[from..].iter().any(|packet| {
                packet.name() == "minecraft:set_cursor_item" && packet.body.len() > LARGE
            }),
            "the box on the cursor"
        );
        let put = clicked(&mut session, blind(0, BELOW, 0, ClickType::Pickup)).await;
        assert!(put.contains(&BELOW), "{put:?}");

        // And when the menu is sent again with room for it: with the first box moved to the
        // hotbar, a resend reaches one box further, one never shown before.
        clicked(&mut session, blind(0, FIRST, 0, ClickType::Pickup)).await;
        clicked(&mut session, blind(0, HOTBAR, 0, ClickType::Pickup)).await;
        let stale = blind(0, EMPTY, 0, ClickType::Pickup).state_id(-1);
        let resent = clicked(&mut session, stale).await;
        assert!(resent.contains(&(unshown + 1)), "{resent:?}");
    });
}
