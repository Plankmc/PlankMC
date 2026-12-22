//! Game events posted for interactions and leashes.

use std::sync::Arc;

use plank_game::entity::{EntityKind, EntityRef};
use plank_game::world::game_event::GameEvent;
use plank_game::world::memory::GameEventPost;
use plank_items::components::equippable::EquipmentSlot;
use plank_items::components::text::Text;
use plank_items::components::{ComponentType, ComponentValue};
use plank_items::{ItemId, ItemStack};
use plank_nbt::{Compound, Tag};
use plank_types::Vec3;

use super::game_events_helpers::ready;
use super::*;

/// Player 1 (Alex) in a level with a game event listener beside them.
struct Scene {
    state: ServerState,
    _storage: Arc<MemoryStorage>,
    _channel: Channel,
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
            _storage: storage,
            _channel: channel,
            _recorder: recorder,
            feet,
        }
    }

    fn alex(&self) -> Option<EntityRef> {
        Some(EntityRef::Player(self.state.players[&1].entity_id()))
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

    /// The captured posts of the given events, in order; the capture is emptied.
    fn posts(&mut self, events: &[GameEvent]) -> Vec<GameEventPost> {
        let mut posts = self.state.take_captured_game_events();
        posts.retain(|post| events.contains(&post.event));
        posts
    }

    /// Asserts that exactly one `event` was captured, at `at` and caused by Alex.
    #[track_caller]
    fn assert_one(&mut self, event: GameEvent, at: Vec3, what: &str) {
        let source = self.alex();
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
    let menus = &scene.state.players[&1].inventory().menus;
    assert!(menus.open_menu().is_some(), "the horse screen");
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
