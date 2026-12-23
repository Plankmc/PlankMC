//! Every item that puts something into the world or takes it out, used by hand: one scene
//! per item, through the packets, under both versions. All cases run and the ones that
//! differ are reported together.

use plank_data::GameVersion;
use plank_game::blocks::families::state;
use plank_game::entity::EntityKind;
use plank_game::world::BlockWorld;
use plank_items::components::{ComponentType, ComponentValue};
use plank_protocol::packets::play::{self, PlayerActionKind};
use plank_protocol::types::{LpVec3, VarInt};
use plank_types::{BlockPos, GameMode, Vec3};

use super::{FLOOR, SENSOR, Scene, block, in_both_versions, stack};

/// The floor block the cases click.
const TARGET: BlockPos = BlockPos::new(0, FLOOR, 2);
/// The cell on top of it.
const ABOVE: BlockPos = BlockPos::new(0, FLOOR + 1, 2);
/// Where the mobs of the cases stand.
const BESIDE: Vec3 = Vec3::new(0.5, -59.0, 2.5);

/// What a case expects after the use.
enum Expect {
    /// The number of entities of a type.
    Entities(&'static str, usize),
    /// The block at a position.
    Block(BlockPos, &'static str),
    /// A property of the block at a position.
    Property(BlockPos, &'static str, &'static str),
    /// The stack in the first slot (an empty name for an empty slot).
    Held(&'static str, i32),
    /// The item's use statistic.
    Used(i32),
    /// The sculk sensor heard the use.
    Heard,
    /// The held compass is locked to a lodestone.
    Locked,
    /// The suspicious block has been brushed.
    Brushed(BlockPos),
    /// The player is using the held item.
    Using,
}

use Expect::{Block, Brushed, Entities, Heard, Held, Locked, Property, Used, Using};

struct Case {
    item: &'static str,
    prepare: fn(&mut Scene),
    act: fn(&mut Scene),
    expect: &'static [Expect],
}

fn nothing(_: &mut Scene) {}

/// A right click on the top of the floor at the target.
fn click_target(scene: &mut Scene) {
    scene.use_item_on(TARGET, 1, [0.5, 1.0, 0.5]);
}

/// A right click on the block standing on the target.
fn click_above(scene: &mut Scene) {
    scene.use_item_on(ABOVE, 1, [0.5, 0.5, 0.5]);
}

/// A right click on the near face of the wall.
fn click_wall(scene: &mut Scene) {
    scene.use_item_on(BlockPos::new(0, -58, 3), 2, [0.5, 0.5, 0.0]);
}

fn click_and_use(scene: &mut Scene) {
    scene.click_floor(0.0, 35.0);
}

fn look_and_use(scene: &mut Scene) {
    scene.use_item(0.0, 35.0);
}

fn throw(scene: &mut Scene) {
    scene.use_item(0.0, 0.0);
}

fn draw_and_release(scene: &mut Scene) {
    scene.use_item(0.0, 0.0);
    scene.ticks(30);
    scene.release();
}

fn load_and_shoot(scene: &mut Scene) {
    scene.use_item(0.0, 0.0);
    scene.ticks(30);
    scene.release();
    scene.ticks(1);
    scene.use_item(0.0, 0.0);
}

fn rail(scene: &mut Scene) {
    scene.set(ABOVE, "minecraft:rail");
}

fn slope(scene: &mut Scene) {
    scene.set(BlockPos::new(0, -59, 3), "minecraft:stone");
    let rail = state::with(block("minecraft:rail"), "shape", "ascending_south");
    scene.set_state(ABOVE, rail);
}

fn wall(scene: &mut Scene) {
    for x in -2..=2 {
        for y in -59..=-55 {
            scene.set(BlockPos::new(x, y, 3), "minecraft:stone");
        }
    }
}

fn pool(scene: &mut Scene) {
    for x in -3..=3 {
        for z in 1..=5 {
            scene.set(BlockPos::new(x, FLOOR - 1, z), "minecraft:stone");
            scene.set(BlockPos::new(x, FLOOR, z), "minecraft:water");
        }
    }
}

fn source_in_floor(scene: &mut Scene, fluid: &str) {
    scene.set(BlockPos::new(0, FLOOR - 1, 2), "minecraft:stone");
    scene.set(TARGET, fluid);
}

fn water_hole(scene: &mut Scene) {
    source_in_floor(scene, "minecraft:water");
}

fn lava_hole(scene: &mut Scene) {
    source_in_floor(scene, "minecraft:lava");
}

fn snow_hole(scene: &mut Scene) {
    source_in_floor(scene, "minecraft:powder_snow");
}

fn mob(scene: &mut Scene, name: &str) -> i32 {
    let mut nbt = plank_nbt::Compound::new();
    nbt.insert("NoAI", true);
    scene
        .state
        .summon_entity(name, BESIDE, Some(&nbt))
        .expect("summoned")
}

fn cow(scene: &mut Scene) {
    mob(scene, "minecraft:cow");
}

fn sheep(scene: &mut Scene) {
    mob(scene, "minecraft:sheep");
}

fn pig(scene: &mut Scene) {
    mob(scene, "minecraft:pig");
}

fn cod(scene: &mut Scene) {
    mob(scene, "minecraft:cod");
}

/// A right click on the mob of the case.
fn interact_mob(scene: &mut Scene) {
    let id = scene
        .state
        .block_changes
        .context
        .entities
        .iter()
        .find(|entity| matches!(entity.kind, EntityKind::Mob(_)))
        .expect("a mob")
        .base
        .id;
    scene.interact(id);
}

fn leash_then_click_the_fence(scene: &mut Scene) {
    interact_mob(scene);
    scene.ticks(1);
    scene.use_item_on(BlockPos::new(1, -59, 2), 1, [0.5, 0.5, 0.5]);
}

fn cow_and_fence(scene: &mut Scene) {
    cow(scene);
    scene.set(BlockPos::new(1, -59, 2), "minecraft:oak_fence");
}

fn drink(scene: &mut Scene) {
    scene.use_item(0.0, 0.0);
    scene.ticks(45);
}

const CART: &[Expect] = &[Held("", 0), Used(1), Heard];

/// The blocks and entities items put down on a block.
#[allow(clippy::too_many_lines, reason = "a table of cases")]
fn placing_cases() -> Vec<Case> {
    let case = |item, prepare: fn(&mut Scene), act: fn(&mut Scene), expect| Case {
        item,
        prepare,
        act,
        expect,
    };
    let cases = vec![
        case("minecart", rail, click_above, CART),
        case(
            "minecart",
            rail,
            click_above,
            &[Entities("minecraft:minecart", 1)],
        ),
        case(
            "chest_minecart",
            rail,
            click_above,
            &[Entities("minecraft:chest_minecart", 1), Used(1), Heard],
        ),
        case(
            "furnace_minecart",
            rail,
            click_above,
            &[Entities("minecraft:furnace_minecart", 1), Used(1)],
        ),
        case(
            "hopper_minecart",
            rail,
            click_above,
            &[Entities("minecraft:hopper_minecart", 1), Used(1)],
        ),
        case(
            "tnt_minecart",
            rail,
            click_above,
            &[Entities("minecraft:tnt_minecart", 1), Used(1)],
        ),
        case(
            "command_block_minecart",
            rail,
            click_above,
            &[Entities("minecraft:command_block_minecart", 1), Used(1)],
        ),
        case(
            "spawner_minecart",
            rail,
            click_above,
            &[Entities("minecraft:spawner_minecart", 1), Used(1)],
        ),
        case(
            "minecart",
            slope,
            click_above,
            &[Entities("minecraft:minecart", 1), Held("", 0)],
        ),
        case(
            "armor_stand",
            nothing,
            click_target,
            &[
                Entities("minecraft:armor_stand", 1),
                Held("", 0),
                Used(1),
                Heard,
            ],
        ),
        case(
            "item_frame",
            wall,
            click_wall,
            &[
                Entities("minecraft:item_frame", 1),
                Held("", 0),
                Used(1),
                Heard,
            ],
        ),
        case(
            "glow_item_frame",
            wall,
            click_wall,
            &[
                Entities("minecraft:glow_item_frame", 1),
                Held("", 0),
                Used(1),
                Heard,
            ],
        ),
        case(
            "painting",
            wall,
            click_wall,
            &[
                Entities("minecraft:painting", 1),
                Held("", 0),
                Used(1),
                Heard,
            ],
        ),
        case(
            "end_crystal",
            |scene| scene.set(TARGET, "minecraft:obsidian"),
            click_target,
            &[
                Entities("minecraft:end_crystal", 1),
                Held("", 0),
                Used(1),
                Heard,
            ],
        ),
        case(
            "cow_spawn_egg",
            nothing,
            click_target,
            &[Entities("minecraft:cow", 1), Held("", 0), Used(1), Heard],
        ),
        case(
            "cow_spawn_egg",
            |scene| scene.set(ABOVE, "minecraft:spawner"),
            click_above,
            &[Entities("minecraft:cow", 0), Held("", 0), Used(1)],
        ),
        case(
            "cow_spawn_egg",
            cow,
            interact_mob,
            &[Entities("minecraft:cow", 2), Held("", 0)],
        ),
        case(
            "cow_spawn_egg",
            pool,
            look_and_use,
            &[Entities("minecraft:cow", 1), Held("", 0), Used(1), Heard],
        ),
        case(
            "lead",
            cow_and_fence,
            leash_then_click_the_fence,
            &[Entities("minecraft:leash_knot", 1), Held("", 0)],
        ),
        case(
            "firework_rocket",
            nothing,
            click_target,
            &[
                Entities("minecraft:firework_rocket", 1),
                Held("", 0),
                Used(1),
            ],
        ),
        case(
            "bone_meal",
            |scene| {
                scene.set(TARGET, "minecraft:farmland");
                scene.set(ABOVE, "minecraft:wheat");
            },
            click_above,
            &[Held("", 0), Used(1)],
        ),
        case(
            "flint_and_steel",
            nothing,
            click_target,
            &[
                Block(ABOVE, "minecraft:fire"),
                Held("minecraft:flint_and_steel", 1),
                Used(1),
            ],
        ),
        case(
            "fire_charge",
            nothing,
            click_target,
            &[Block(ABOVE, "minecraft:fire"), Held("", 0), Used(1)],
        ),
        case(
            "shears",
            |scene| scene.set(ABOVE, "minecraft:pumpkin"),
            |scene| scene.use_item_on(ABOVE, 2, [0.5, 0.5, 0.0]),
            &[Block(ABOVE, "minecraft:carved_pumpkin"), Used(1)],
        ),
        case(
            "honeycomb",
            |scene| scene.set(ABOVE, "minecraft:copper_block"),
            click_above,
            &[
                Block(ABOVE, "minecraft:waxed_copper_block"),
                Held("", 0),
                Used(1),
            ],
        ),
        case(
            "iron_axe",
            |scene| scene.set(ABOVE, "minecraft:oak_log"),
            click_above,
            &[Block(ABOVE, "minecraft:stripped_oak_log"), Used(1)],
        ),
        case(
            "iron_shovel",
            |scene| scene.set(TARGET, "minecraft:grass_block"),
            click_target,
            &[Block(TARGET, "minecraft:dirt_path"), Used(1)],
        ),
        case(
            "iron_hoe",
            |scene| scene.set(TARGET, "minecraft:dirt"),
            click_target,
            &[Block(TARGET, "minecraft:farmland"), Used(1)],
        ),
        case(
            "music_disc_cat",
            |scene| scene.set(ABOVE, "minecraft:jukebox"),
            click_above,
            // `Stats.PLAY_RECORD` is awarded, not the disc's use.
            &[Property(ABOVE, "has_record", "true"), Held("", 0), Used(0)],
        ),
        case(
            "ender_eye",
            |scene| scene.set(ABOVE, "minecraft:end_portal_frame"),
            click_above,
            &[Property(ABOVE, "eye", "true"), Held("", 0), Used(1)],
        ),
    ];
    cases
}

/// Buckets, bottles and what lies on water.
#[allow(clippy::too_many_lines, reason = "a table of cases")]
fn fluid_cases() -> Vec<Case> {
    let case = |item, prepare: fn(&mut Scene), act: fn(&mut Scene), expect| Case {
        item,
        prepare,
        act,
        expect,
    };
    vec![
        case(
            "water_bucket",
            nothing,
            click_and_use,
            &[
                Block(ABOVE, "minecraft:water"),
                Held("minecraft:bucket", 1),
                Used(1),
                Heard,
            ],
        ),
        case(
            "lava_bucket",
            nothing,
            click_and_use,
            &[
                Block(ABOVE, "minecraft:lava"),
                Held("minecraft:bucket", 1),
                Used(1),
            ],
        ),
        case(
            "powder_snow_bucket",
            nothing,
            click_target,
            &[
                Block(ABOVE, "minecraft:powder_snow"),
                Held("minecraft:bucket", 1),
                Used(1),
            ],
        ),
        case(
            "cod_bucket",
            nothing,
            click_and_use,
            &[
                Entities("minecraft:cod", 1),
                Held("minecraft:bucket", 1),
                Used(1),
            ],
        ),
        case(
            "salmon_bucket",
            nothing,
            click_and_use,
            &[
                Entities("minecraft:salmon", 1),
                Held("minecraft:bucket", 1),
                Used(1),
            ],
        ),
        case(
            "pufferfish_bucket",
            nothing,
            click_and_use,
            &[
                Entities("minecraft:pufferfish", 1),
                Held("minecraft:bucket", 1),
                Used(1),
            ],
        ),
        case(
            "tropical_fish_bucket",
            nothing,
            click_and_use,
            &[
                Entities("minecraft:tropical_fish", 1),
                Held("minecraft:bucket", 1),
                Used(1),
            ],
        ),
        case(
            "axolotl_bucket",
            nothing,
            click_and_use,
            &[
                Entities("minecraft:axolotl", 1),
                Held("minecraft:bucket", 1),
                Used(1),
            ],
        ),
        case(
            "tadpole_bucket",
            nothing,
            click_and_use,
            &[
                Entities("minecraft:tadpole", 1),
                Held("minecraft:bucket", 1),
                Used(1),
            ],
        ),
        case(
            "sulfur_cube_bucket",
            nothing,
            click_and_use,
            &[
                Entities("minecraft:sulfur_cube", 1),
                Held("minecraft:bucket", 1),
                Used(1),
            ],
        ),
        case(
            "milk_bucket",
            nothing,
            drink,
            &[Held("minecraft:bucket", 1), Used(1)],
        ),
        case(
            "bucket",
            water_hole,
            look_and_use,
            &[
                Block(TARGET, "minecraft:air"),
                Held("minecraft:water_bucket", 1),
                Used(1),
            ],
        ),
        case(
            "bucket",
            lava_hole,
            look_and_use,
            &[
                Block(TARGET, "minecraft:air"),
                Held("minecraft:lava_bucket", 1),
                Used(1),
            ],
        ),
        case(
            "bucket",
            snow_hole,
            look_and_use,
            &[
                Block(TARGET, "minecraft:air"),
                Held("minecraft:powder_snow_bucket", 1),
                Used(1),
            ],
        ),
        case(
            "bucket",
            cow,
            interact_mob,
            &[Held("minecraft:milk_bucket", 1)],
        ),
        case(
            "water_bucket",
            cod,
            interact_mob,
            &[
                Entities("minecraft:cod", 0),
                Held("minecraft:cod_bucket", 1),
            ],
        ),
        case(
            "glass_bottle",
            pool,
            look_and_use,
            &[Held("minecraft:potion", 1), Used(1)],
        ),
        case("lily_pad", pool, look_and_use, &[Held("", 0)]),
        case("frogspawn", pool, look_and_use, &[Held("", 0)]),
    ]
}

/// What is thrown, shot, cast or used on a mob.
#[allow(clippy::too_many_lines, reason = "a table of cases")]
fn shooting_cases() -> Vec<Case> {
    let case = |item, prepare: fn(&mut Scene), act: fn(&mut Scene), expect| Case {
        item,
        prepare,
        act,
        expect,
    };
    vec![
        case(
            "ender_pearl",
            nothing,
            throw,
            &[Entities("minecraft:ender_pearl", 1), Held("", 0), Used(1)],
        ),
        case(
            "snowball",
            nothing,
            throw,
            &[Entities("minecraft:snowball", 1), Held("", 0), Used(1)],
        ),
        case(
            "egg",
            nothing,
            throw,
            &[Entities("minecraft:egg", 1), Held("", 0), Used(1)],
        ),
        case(
            "blue_egg",
            nothing,
            throw,
            &[Entities("minecraft:egg", 1), Used(1)],
        ),
        case(
            "experience_bottle",
            nothing,
            throw,
            &[
                Entities("minecraft:experience_bottle", 1),
                Held("", 0),
                Used(1),
            ],
        ),
        case(
            "splash_potion",
            nothing,
            throw,
            &[Entities("minecraft:splash_potion", 1), Held("", 0), Used(1)],
        ),
        case(
            "lingering_potion",
            nothing,
            throw,
            &[
                Entities("minecraft:lingering_potion", 1),
                Held("", 0),
                Used(1),
            ],
        ),
        case(
            "wind_charge",
            nothing,
            throw,
            &[Entities("minecraft:wind_charge", 1), Held("", 0), Used(1)],
        ),
        case(
            "fishing_rod",
            nothing,
            throw,
            &[Entities("minecraft:fishing_bobber", 1), Used(1)],
        ),
        case(
            "trident",
            nothing,
            draw_and_release,
            &[Entities("minecraft:trident", 1), Held("", 0), Used(1)],
        ),
        case(
            "bow",
            |scene| scene.give(1, "minecraft:arrow"),
            draw_and_release,
            &[Entities("minecraft:arrow", 1), Used(1)],
        ),
        case(
            "crossbow",
            |scene| scene.give(1, "minecraft:arrow"),
            load_and_shoot,
            &[Entities("minecraft:arrow", 1), Used(1)],
        ),
        case(
            "ice_ball",
            nothing,
            throw,
            &[Entities("minecraft:ice_ball", 1), Held("", 0), Used(1)],
        ),
        case(
            "compass",
            |scene| scene.set(ABOVE, "minecraft:lodestone"),
            click_above,
            &[Locked],
        ),
        case(
            "brush",
            |scene| {
                // Sand falls without a support.
                scene.set(BlockPos::new(0, FLOOR - 1, 2), "minecraft:stone");
                scene.set(TARGET, "minecraft:suspicious_sand");
                scene.look(0.0, 35.0);
            },
            |scene| {
                click_target(scene);
                scene.ticks(25);
            },
            &[Brushed(TARGET)],
        ),
        case("shield", nothing, throw, &[Using]),
        case("bundle", nothing, throw, &[Using]),
        case("spyglass", nothing, throw, &[Used(1)]),
        case("goat_horn", nothing, throw, &[Used(1)]),
        case("name_tag", cow, interact_mob, &[Held("", 0)]),
        case("saddle", pig, interact_mob, &[Held("", 0)]),
        case(
            "shears",
            sheep,
            interact_mob,
            &[Entities("minecraft:item", 1)],
        ),
        case("lead", cow, interact_mob, &[Held("", 0)]),
    ]
}

fn check(scene: &mut Scene, item: &str, expect: &Expect) -> Option<String> {
    match *expect {
        Entities(name, count) => {
            let found = scene.entities(name).len();
            // A sheared sheep drops one to three items.
            let fine = if name == "minecraft:item" {
                found >= count
            } else {
                found == count
            };
            (!fine).then(|| format!("{found} {name}, expected {count}"))
        }
        Block(pos, name) => {
            let found = scene.state.level_blocks().state(pos);
            let found = plank_data::blocks::block_of_state(found).map(|block| block.name);
            (found != Some(name)).then(|| format!("block {found:?}, expected {name}"))
        }
        Property(pos, name, value) => {
            let found = scene.state.level_blocks().state(pos);
            let found = state::get(found, name);
            (found != Some(value)).then(|| format!("{name} {found:?}, expected {value}"))
        }
        Held(name, count) => {
            let held = scene.state.players[&1].inventory().items.stack(0);
            let held = held.filter(|stack| !stack.is_empty());
            let found = held
                .as_ref()
                .map_or(("", 0), |stack| (stack.item().name(), stack.count()));
            (found != (name, count))
                .then(|| format!("holds {found:?}, expected {:?}", (name, count)))
        }
        Used(count) => {
            let found = scene.used(item);
            (found != count).then(|| format!("used {found}, expected {count}"))
        }
        Heard => (!scene.sensor_heard()).then(|| "no game event".to_owned()),
        Locked => {
            let held = scene.state.players[&1].inventory().items.stack(0);
            held.is_none_or(|stack| stack.get(ComponentType::LODESTONE_TRACKER).is_none())
                .then(|| "compass not locked".to_owned())
        }
        Brushed(pos) => {
            let found = scene.state.level_blocks().state(pos);
            let dusted = state::get(found, "dusted");
            (dusted == Some("0") || dusted.is_none()).then(|| format!("dusted {dusted:?}"))
        }
        Using => (!scene.state.players[&1].living().use_state.is_using())
            .then(|| "not in use".to_owned()),
    }
}

fn run(cases: &[Case], version: GameVersion, failures: &mut Vec<String>) {
    plank_mojang::testing::install_registries().expect("official server jar");
    for (number, case) in cases.iter().enumerate() {
        let item = format!("minecraft:{}", case.item);
        // An item this version does not have.
        if plank_items::ItemId::from_name(&item).is_none() {
            continue;
        }
        let mut scene = Scene::new(&item, 1, GameMode::Survival);
        (case.prepare)(&mut scene);
        if case.item == "name_tag" {
            let mut tag = stack(&item, 1);
            tag.set(
                ComponentType::CUSTOM_NAME,
                ComponentValue::Text(std::sync::Arc::new(
                    plank_items::components::text::Text::literal("Bo"),
                )),
            );
            scene.hold_stack(0, tag);
        }
        if case.item == "bundle" {
            let mut bundle = stack(&item, 1);
            bundle.set(
                ComponentType::BUNDLE_CONTENTS,
                ComponentValue::BundleContents(std::sync::Arc::new(
                    plank_items::components::container::BundleContents::new(
                        plank_items::ItemStackTemplate::from_stack(&stack("minecraft:dirt", 1))
                            .into_iter()
                            .collect(),
                    ),
                )),
            );
            scene.hold_stack(0, bundle);
        }
        let listens = case.expect.iter().any(|expect| matches!(expect, Heard));
        if listens {
            scene.set(SENSOR, "minecraft:sculk_sensor");
        }
        scene.ticks(if listens { 60 } else { 2 });
        (case.act)(&mut scene);
        for expect in case.expect {
            if let Some(failure) = check(&mut scene, &item, expect) {
                failures.push(format!("{version} #{number} {}: {failure}", case.item));
            }
        }
    }
}

fn all(cases: fn() -> Vec<Case>) {
    let failures = std::cell::RefCell::new(Vec::new());
    in_both_versions(|version| run(&cases(), version, &mut failures.borrow_mut()));
    let failures = failures.into_inner();
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn items_that_put_something_on_a_block() {
    all(placing_cases);
}

#[test]
fn buckets_bottles_and_water_plants() {
    all(fluid_cases);
}

#[test]
fn items_that_are_thrown_shot_or_used_on_a_mob() {
    all(shooting_cases);
}

impl Scene {
    fn set_state(&mut self, pos: BlockPos, state: u16) {
        self.state.level_blocks().set_block_default(
            pos,
            state,
            plank_game::world::flags::UpdateFlags::ALL,
        );
    }

    fn give(&mut self, slot: usize, item: &str) {
        self.state
            .players
            .get_mut(&1)
            .unwrap()
            .inventory_mut()
            .items
            .set_stack(slot, stack(item, 16));
    }

    fn look(&mut self, yaw: f32, pitch: f32) {
        self.state
            .players
            .get_mut(&1)
            .unwrap()
            .snap_rotation(yaw, pitch);
    }

    fn release(&mut self) {
        let sequence = self.next_sequence();
        self.send(play::Serverbound::PlayerAction(play::PlayerAction {
            action: PlayerActionKind::ReleaseUseItem,
            pos: BlockPos::new(0, 0, 0),
            face: 0,
            sequence,
        }));
    }

    fn interact(&mut self, entity: i32) {
        self.send(play::Serverbound::Interact(play::Interact {
            entity_id: VarInt(entity),
            hand: play::InteractionHand::MainHand,
            location: LpVec3::ZERO,
            using_secondary_action: false,
        }));
    }
}
