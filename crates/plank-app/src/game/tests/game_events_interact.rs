//! Game events posted for interactions, containers and leashes.

use std::sync::Arc;

use plank_game::entity::ai::brain::Brain;
use plank_game::entity::ai::brain::memory::{MemoryId, MemoryValue, NearestVisible};
use plank_game::entity::{EntityKind, EntityRef, RemovalReason};
use plank_game::hooks::HookId;
use plank_game::hooks::recording::{Answer, RecordingHooks};
use plank_game::world::BlockWorld;
use plank_game::world::game_event::GameEvent;
use plank_game::world::memory::GameEventPost;
use plank_items::components::equippable::EquipmentSlot;
use plank_items::components::text::Text;
use plank_items::components::{ComponentType, ComponentValue};
use plank_items::{ItemId, ItemStack};
use plank_nbt::{Compound, Tag};
use plank_protocol::packets::play;
use plank_protocol::packets::play::inventory::ServerboundContainerClose;
use plank_protocol::types::VarInt;
use plank_types::{GameMode, Vec3};

use super::game_events_helpers::ready;
use super::*;

/// Player 1 (Alex) in a level with a game event listener beside them.
struct Scene {
    state: ServerState,
    storage: Arc<MemoryStorage>,
    channel: Channel,
    _recorder: Recorder,
    feet: Vec3,
}

impl Scene {
    fn new() -> Self {
        let (mut state, storage, channel, recorder) = ready();
        let feet = state.players[&1].pos();
        state.capture_game_events(feet);
        Self {
            state,
            storage,
            channel,
            _recorder: recorder,
            feet,
        }
    }

    fn alex(&self) -> EntityRef {
        EntityRef::Player(self.state.players[&1].entity_id())
    }

    /// An entity of `name` within reach, and where it is.
    fn summon(&mut self, name: &str, nbt: Option<&Compound>) -> (i32, Vec3) {
        let at = Vec3::new(self.feet.x + 1.5, self.feet.y, self.feet.z);
        let id = self
            .state
            .summon_entity(name, at, nbt)
            .expect("summoned entity");
        (id, at)
    }

    fn hold(&mut self, stack: ItemStack) {
        let player = self.state.players.get_mut(&1).expect("player");
        let selected = usize::from(player.inventory().items.selected());
        player.inventory_mut().items.set_stack(selected, stack);
    }

    fn click(&mut self, target: i32, sneaking: bool) {
        self.state
            .handle_interact(1, target, 0, Vec3::default(), sneaking);
    }

    fn window(&self) -> Option<i32> {
        self.state.players[&1]
            .inventory()
            .menus
            .open_menu()
            .map(plank_game::menu::Menu::container_id)
    }

    fn close_menu(&mut self) {
        let container_id = VarInt(self.window().expect("an open menu"));
        self.state.handle_packet(
            1,
            play::Serverbound::ContainerClose(ServerboundContainerClose { container_id }),
        );
    }

    fn press_inventory_key(&mut self) {
        let entity_id = VarInt(self.state.players[&1].entity_id());
        self.state.handle_packet(
            1,
            play::Serverbound::PlayerCommand(play::PlayerCommand {
                entity_id,
                action: VarInt(play::player_command_action::OPEN_INVENTORY),
                data: VarInt(0),
            }),
        );
    }

    fn tick(&mut self) {
        self.state.tick(Instant::now());
        pump(&mut self.state, &self.storage, &self.channel);
    }

    /// The captured posts of the given events, in order; the capture is emptied.
    fn posts(&mut self, events: &[GameEvent]) -> Vec<GameEventPost> {
        let mut posts = self.state.take_captured_game_events();
        posts.retain(|post| events.contains(&post.event));
        posts
    }

    fn events(&mut self, events: &[GameEvent]) -> Vec<GameEvent> {
        self.posts(events).iter().map(|post| post.event).collect()
    }

    /// Asserts that exactly one `event` was captured, at `at` and caused by Alex.
    #[track_caller]
    fn assert_one(&mut self, event: GameEvent, at: Vec3, what: &str) {
        let source = Some(self.alex());
        let posts = self.posts(&[event]);
        assert_eq!(posts.len(), 1, "{what}: {posts:?}");
        assert_eq!(posts[0].origin, at, "{what}");
        assert_eq!(posts[0].context.source, source, "{what}");
    }

    #[track_caller]
    fn assert_none(&mut self, event: GameEvent, what: &str) {
        let posts = self.posts(&[event]);
        assert!(posts.is_empty(), "{what}: {posts:?}");
    }

    fn equip(&mut self, mob: i32, slot: EquipmentSlot, stack: ItemStack) {
        let entity = self
            .state
            .block_changes
            .context
            .entities
            .get_mut(mob)
            .expect("mob");
        let EntityKind::Mob(mob) = &mut entity.kind else {
            panic!("not a mob");
        };
        mob.mob.equipment.set(slot, stack);
    }
}

fn item(name: &str) -> ItemStack {
    ItemStack::of(ItemId::from_name(name).expect("item"), 1)
}

fn named_tag() -> ItemStack {
    let mut tag = item("minecraft:name_tag");
    tag.set(
        ComponentType::CUSTOM_NAME,
        ComponentValue::Text(Arc::new(Text::literal("Rex"))),
    );
    tag
}

/// An item the mob takes by name or by egg posts `entity_interact` once; a click nothing
/// takes posts nothing.
#[test]
fn a_name_tag_or_spawn_egg_on_a_mob_posts_entity_interact() {
    let mut scene = Scene::new();
    let (cow, at) = scene.summon("minecraft:cow", None);
    scene.click(cow, false);
    scene.assert_none(GameEvent::ENTITY_INTERACT, "an empty hand");

    scene.hold(item("minecraft:name_tag"));
    scene.click(cow, false);
    scene.assert_none(GameEvent::ENTITY_INTERACT, "a tag without a name");

    scene.hold(named_tag());
    scene.click(cow, false);
    scene.assert_one(GameEvent::ENTITY_INTERACT, at, "a named tag");

    scene.hold(item("minecraft:cow_spawn_egg"));
    scene.click(cow, false);
    scene.assert_one(GameEvent::ENTITY_INTERACT, at, "the cow's own egg");
}

/// The mob's own interaction posts `entity_interact` once when it consumes the click, also
/// when it takes the mob out of the level.
#[test]
fn a_consumed_mob_interaction_posts_entity_interact() {
    let mut scene = Scene::new();
    let (cow, at) = scene.summon("minecraft:cow", None);
    scene.hold(item("minecraft:bucket"));
    scene.click(cow, false);
    scene.assert_one(GameEvent::ENTITY_INTERACT, at, "milking");

    let (cod, at) = scene.summon("minecraft:cod", None);
    scene.hold(item("minecraft:water_bucket"));
    scene.click(cod, false);
    assert!(
        scene
            .state
            .block_changes
            .context
            .entities
            .get(cod)
            .is_none_or(|entity| !entity.base.is_alive()),
        "the cod was caught"
    );
    scene.assert_one(GameEvent::ENTITY_INTERACT, at, "bucketing a fish");
}

/// Shears taking worn equipment off are not the mob's interaction.
#[test]
fn shearing_worn_equipment_posts_no_entity_interact() {
    let mut scene = Scene::new();
    let (pig, _) = scene.summon("minecraft:pig", None);
    scene.equip(pig, EquipmentSlot::Saddle, item("minecraft:saddle"));
    scene.hold(item("minecraft:shears"));
    scene.click(pig, false);
    let entity = scene
        .state
        .block_changes
        .context
        .entities
        .get(pig)
        .expect("pig");
    let EntityKind::Mob(mob) = &entity.kind else {
        panic!("not a mob");
    };
    assert!(mob.mob.equipment.get(EquipmentSlot::Saddle).is_empty());
    scene.assert_none(GameEvent::ENTITY_INTERACT, "equipment shears");
}

/// A sneaking use of a tame horse opens its screen, which is a consumed interaction.
#[test]
fn opening_a_mount_screen_posts_entity_interact() {
    let mut scene = Scene::new();
    let nbt = Compound::new().with("Tame", Tag::Byte(1));
    let (horse, at) = scene.summon("minecraft:horse", Some(&nbt));
    scene.click(horse, true);
    assert!(scene.window().is_some(), "the horse screen");
    scene.assert_one(GameEvent::ENTITY_INTERACT, at, "a mount screen");
}

/// The dye a sheep takes is one interaction in both versions.
#[test]
fn dyeing_a_sheep_posts_one_entity_interact() {
    for version in [
        plank_data::GameVersion::V26_3,
        plank_data::GameVersion::V26_4,
    ] {
        plank_data::game_data::with_version(version, || {
            let mut scene = Scene::new();
            let (sheep, at) = scene.summon("minecraft:sheep", None);
            let dye = if version == plank_data::GameVersion::V26_3 {
                "minecraft:red_dye"
            } else {
                "minecraft:blue_dye"
            };
            scene.hold(item(dye));
            scene.click(sheep, false);
            scene.assert_one(GameEvent::ENTITY_INTERACT, at, &format!("{version:?}"));
        });
    }
}

/// An armor stand named by a tag is the item's own interaction.
#[test]
fn naming_an_armor_stand_posts_entity_interact() {
    let mut scene = Scene::new();
    let (stand, at) = scene.summon("minecraft:armor_stand", None);
    scene.hold(named_tag());
    scene.click(stand, false);
    scene.assert_one(GameEvent::ENTITY_INTERACT, at, "a named stand");
}

/// Taking a leash off posts from the leash rules alone.
#[test]
fn a_leash_click_posts_entity_interact_once() {
    let mut scene = Scene::new();
    let (cow, at) = scene.summon("minecraft:cow", None);
    scene.hold(item("minecraft:lead"));
    scene.click(cow, false);
    scene.assert_none(GameEvent::ENTITY_INTERACT, "tying the lead");

    scene.hold(ItemStack::EMPTY);
    scene.click(cow, false);
    scene.assert_one(GameEvent::ENTITY_INTERACT, at, "untying");
}

/// A chest minecart and a chest boat tell the game when their menu opens and closes; a
/// hopper minecart does not.
#[test]
fn chest_vehicle_menus_post_container_open_and_close() {
    const BOTH: [GameEvent; 2] = [GameEvent::CONTAINER_OPEN, GameEvent::CONTAINER_CLOSE];
    for (name, sneaking) in [
        ("minecraft:chest_minecart", false),
        ("minecraft:oak_chest_boat", true),
        ("minecraft:bamboo_chest_raft", true),
    ] {
        let mut scene = Scene::new();
        let (vehicle, at) = scene.summon(name, None);
        scene.click(vehicle, sneaking);
        scene.assert_one(GameEvent::CONTAINER_OPEN, at, name);
        scene.close_menu();
        scene.assert_one(GameEvent::CONTAINER_CLOSE, at, name);
    }

    let mut scene = Scene::new();
    let (hopper, _) = scene.summon("minecraft:hopper_minecart", None);
    scene.click(hopper, false);
    assert!(scene.window().is_some(), "the hopper menu");
    scene.close_menu();
    assert_eq!(scene.events(&BOTH), [], "a hopper minecart");
}

/// Another menu replacing a chest minecart's closes it for the game too.
#[test]
fn replacing_a_chest_vehicle_menu_posts_container_close() {
    let mut scene = Scene::new();
    let (cart, at) = scene.summon("minecraft:chest_minecart", None);
    let (hopper, _) = scene.summon("minecraft:hopper_minecart", None);
    scene.click(cart, false);
    scene.assert_one(GameEvent::CONTAINER_OPEN, at, "the cart");
    scene.click(hopper, false);
    scene.assert_one(GameEvent::CONTAINER_CLOSE, at, "the hopper took over");
}

/// A spectator's menu opens silently and still closes with a post carrying the flag.
#[test]
fn a_spectator_only_posts_the_close() {
    let mut scene = Scene::new();
    let (cart, at) = scene.summon("minecraft:chest_minecart", None);
    scene
        .state
        .players
        .get_mut(&1)
        .expect("player")
        .change_game_mode(GameMode::Spectator);
    scene.click(cart, false);
    assert!(scene.window().is_some(), "the spectator's menu");
    scene.assert_none(GameEvent::CONTAINER_OPEN, "a spectator opens");
    scene.close_menu();
    let posts = scene.posts(&[GameEvent::CONTAINER_CLOSE]);
    assert_eq!(posts.len(), 1, "{posts:?}");
    assert_eq!(posts[0].origin, at);
    assert!(posts[0].context.source_flags.spectator);
}

/// A refused inventory open opens nothing and still closes the vehicle's container.
#[test]
fn a_cancelled_inventory_open_posts_only_container_close() {
    let mut scene = Scene::new();
    let (cart, cart_at) = scene.summon("minecraft:chest_minecart", None);
    let (boat, boat_at) = scene.summon("minecraft:oak_chest_boat", None);
    let hooks = Arc::new(RecordingHooks::new());
    hooks.answer(HookId::InventoryOpen, Answer::Cancel);
    scene.state.block_changes.context.hooks = hooks;
    let source = Some(scene.alex());
    for (vehicle, at, sneaking) in [(cart, cart_at, false), (boat, boat_at, true)] {
        scene.click(vehicle, sneaking);
        assert_eq!(scene.window(), None);
        let posts = scene.posts(&[GameEvent::CONTAINER_OPEN, GameEvent::CONTAINER_CLOSE]);
        assert_eq!(posts.len(), 1, "{posts:?}");
        assert_eq!(posts[0].event, GameEvent::CONTAINER_CLOSE);
        assert_eq!(posts[0].origin, at);
        assert_eq!(posts[0].context.source, source);
    }
}

/// A chest minecart destroyed under an open menu closes where it was.
#[test]
fn a_removed_chest_minecart_posts_container_close() {
    let mut scene = Scene::new();
    let (cart, _) = scene.summon("minecraft:chest_minecart", None);
    scene.click(cart, false);
    scene.tick();
    let at = scene
        .state
        .block_changes
        .context
        .entities
        .get(cart)
        .expect("cart")
        .base
        .pos;
    let _ = scene
        .state
        .block_changes
        .context
        .entities
        .remove(cart, RemovalReason::Discarded);
    scene.tick();
    assert_eq!(scene.window(), None);
    scene.assert_one(GameEvent::CONTAINER_CLOSE, at, "a removed cart");
}

/// The inventory key opens the chest of the boat the player rides.
#[test]
fn the_inventory_key_opens_a_ridden_chest_boat() {
    let mut scene = Scene::new();
    let (boat, at) = scene.summon("minecraft:oak_chest_boat", None);
    scene.click(boat, false);
    assert_eq!(scene.state.players[&1].vehicle(), Some(boat), "boarded");
    scene.assert_none(GameEvent::CONTAINER_OPEN, "boarding");
    scene.press_inventory_key();
    assert!(scene.window().is_some(), "the chest boat menu");
    scene.assert_one(GameEvent::CONTAINER_OPEN, at, "the inventory key");
}

impl Scene {
    /// Lets the piglin `id` see Alex.
    fn sees_alex(&mut self, id: i32) {
        let alex = self.alex();
        let brain = self.brain(id);
        brain.memories.set(
            MemoryId::NearestVisibleLivingEntities,
            MemoryValue::Visible(NearestVisible::new(vec![alex])),
        );
    }

    fn brain(&mut self, id: i32) -> &mut Brain {
        let EntityKind::Mob(mob) = &mut self
            .state
            .block_changes
            .context
            .entities
            .get_mut(id)
            .expect("mob")
            .kind
        else {
            panic!("not a mob");
        };
        mob.ai
            .as_mut()
            .and_then(|ai| ai.brain.as_deref_mut())
            .expect("a brain")
    }

    fn leashed(&self, id: i32) -> bool {
        let entity = self.state.block_changes.context.entities.get(id);
        entity.is_some_and(|entity| match &entity.kind {
            EntityKind::Mob(mob) => mob.mob.leash.is_some(),
            _ => false,
        })
    }
}

/// A chest minecart or chest boat opened by a click or the inventory key angers the piglins
/// that see the player.
#[test]
fn opening_a_chest_vehicle_angers_the_piglins_that_see_it() {
    for (name, sneaking, key) in [
        ("minecraft:chest_minecart", false, false),
        ("minecraft:oak_chest_boat", true, false),
        ("minecraft:oak_chest_boat", false, true),
    ] {
        let mut scene = Scene::new();
        let (vehicle, _) = scene.summon(name, None);
        let beside = Vec3::new(scene.feet.x, scene.feet.y, scene.feet.z + 3.0);
        let piglin = scene
            .state
            .summon_entity("minecraft:piglin", beside, None)
            .expect("piglin");
        if key {
            scene.click(vehicle, false);
        }
        scene.sees_alex(piglin);
        assert!(
            !scene.brain(piglin).memories.has(MemoryId::AngryAt),
            "{name}"
        );
        if key {
            scene.press_inventory_key();
        } else {
            scene.click(vehicle, sneaking);
        }
        assert!(scene.window().is_some(), "{name}");
        assert!(
            scene.brain(piglin).memories.has(MemoryId::AngryAt),
            "{name} {key}"
        );
    }
}

/// A spectator looks into a chest boat as into any container vehicle.
#[test]
fn a_spectator_opens_a_chest_boat() {
    let mut scene = Scene::new();
    let (boat, _) = scene.summon("minecraft:oak_chest_boat", None);
    scene
        .state
        .players
        .get_mut(&1)
        .expect("player")
        .change_game_mode(GameMode::Spectator);
    scene.click(boat, false);
    assert!(scene.window().is_some(), "the spectator's menu");
    scene.assert_none(GameEvent::CONTAINER_OPEN, "a spectator opens");
}

/// A named tag names the mob before the leash rules and the mob's own interaction.
#[test]
fn a_named_tag_comes_before_the_leash_and_the_mount_screen() {
    let mut scene = Scene::new();
    let (cow, at) = scene.summon("minecraft:cow", None);
    scene.hold(item("minecraft:lead"));
    scene.click(cow, false);
    assert!(scene.leashed(cow));
    scene.posts(&[GameEvent::ENTITY_INTERACT]);
    scene.hold(named_tag());
    scene.click(cow, false);
    assert!(scene.leashed(cow), "the leash stays");
    let entity = scene.state.block_changes.context.entities.get(cow);
    assert!(entity.is_some_and(|entity| entity.base.custom_name.is_some()));
    scene.assert_one(GameEvent::ENTITY_INTERACT, at, "the name");

    let nbt = Compound::new().with("Tame", Tag::Byte(1));
    let (horse, _) = scene.summon("minecraft:horse", Some(&nbt));
    scene.hold(named_tag());
    scene.click(horse, true);
    assert_eq!(scene.window(), None, "no screen");
    let entity = scene.state.block_changes.context.entities.get(horse);
    assert!(entity.is_some_and(|entity| entity.base.custom_name.is_some()));
}

/// The mob's own spawn egg makes a baby before the leash rules.
#[test]
fn a_spawn_egg_comes_before_the_leash() {
    let mut scene = Scene::new();
    let (cow, at) = scene.summon("minecraft:cow", None);
    scene.hold(item("minecraft:lead"));
    scene.click(cow, false);
    scene.posts(&[GameEvent::ENTITY_INTERACT]);
    scene.hold(item("minecraft:cow_spawn_egg"));
    scene.click(cow, false);
    assert!(scene.leashed(cow), "the leash stays");
    scene.assert_one(GameEvent::ENTITY_INTERACT, at, "the egg");
}

/// Mining a block the piglins guard angers the ones near the digger.
#[test]
fn mining_a_guarded_block_angers_the_piglins() {
    let mut scene = Scene::new();
    #[allow(clippy::cast_possible_truncation)]
    let chest = plank_types::BlockPos::new(
        scene.feet.x.floor() as i32,
        scene.feet.y.floor() as i32,
        scene.feet.z.floor() as i32 + 2,
    );
    let block = plank_data::blocks::default_state("minecraft:chest").expect("chest");
    assert!(scene.state.level_blocks().set_block_default(
        chest,
        block,
        plank_game::world::flags::UpdateFlags::ALL
    ));
    let beside = Vec3::new(scene.feet.x + 2.0, scene.feet.y, scene.feet.z);
    // No AI: the tick between starting and stopping the dig must not let the
    // piglin start attacking Alex and leave IDLE, which depends on when its
    // sensors happen to fire; only idle piglins are angered by the break.
    let nbt = Compound::new().with("NoAI", Tag::Byte(1));
    let piglin = scene
        .state
        .summon_entity("minecraft:piglin", beside, Some(&nbt))
        .expect("piglin");
    scene.sees_alex(piglin);
    let dig = |scene: &mut Scene, action, sequence| {
        scene.state.handle_packet(
            1,
            play::Serverbound::PlayerAction(play::PlayerAction {
                action,
                pos: chest,
                face: 1,
                sequence: VarInt(sequence),
            }),
        );
    };
    dig(&mut scene, play::PlayerActionKind::StartDestroyBlock, 1);
    scene.state.started = scene
        .state
        .started
        .checked_sub(std::time::Duration::from_secs(60))
        .expect("clock");
    scene.state.tick(Instant::now());
    scene.sees_alex(piglin);
    assert!(!scene.brain(piglin).memories.has(MemoryId::AngryAt));
    dig(&mut scene, play::PlayerActionKind::StopDestroyBlock, 2);
    assert_eq!(scene.state.level_blocks().state(chest), 0, "broken");
    assert!(scene.brain(piglin).memories.has(MemoryId::AngryAt));
}
