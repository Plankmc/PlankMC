//! `CompassItem.useOn` and `CompassItem.inventoryTick`: a compass binds to a lodestone and a
//! bound compass forgets a lodestone that is gone.

use std::sync::Arc;

use plank_items::ItemStack;
use plank_items::components::records::{GlobalPos, LodestoneTracker, Pos};
use plank_items::components::{ComponentType, ComponentValue};
use plank_types::Identifier;

use super::place_context::Hit;
use super::use_on::{InteractionResult, SwingSource, UseContext, UseOutcome, UseReply};
use crate::blocks::families::state::name;
use crate::redstone::interact::play_sound;
use crate::stat::StatKind;
use crate::village::poi::PoiKind;
use crate::world::BlockWorld;
use crate::world::events::SoundSource;

/// The item's `useOn`: a compass clicked on a lodestone locks onto it. One compass is bound
/// in place; a larger stack (or a creative player's) keeps its stack and the bound compass
/// goes to the inventory. `None` for another item or another block.
pub fn use_on(
    world: &mut dyn BlockWorld,
    context: &mut UseContext<'_, '_>,
    stack: &mut ItemStack,
    hit: Hit,
) -> Option<UseOutcome> {
    if stack.item().name() != "minecraft:compass"
        || name(world.state(hit.pos)) != "minecraft:lodestone"
    {
        return None;
    }
    let placer = context.placer;
    // 26.3 passes the volume and pitch explicitly, 26.4 leaves them to the defaults: both
    // play 1.0 at pitch 1.0.
    play_sound(
        world,
        hit.pos,
        "minecraft:item.lodestone_compass.lock",
        SoundSource::Players,
        1.0,
        1.0,
        None,
    );
    let target = LodestoneTracker {
        target: Some(GlobalPos {
            dimension: Identifier::parse(world.context_ref().environment.level_id)
                .unwrap_or_else(|_| unreachable!("a valid level dimension id")),
            pos: Pos {
                x: hit.pos.x,
                y: hit.pos.y,
                z: hit.pos.z,
            },
        }),
        tracked: true,
    };
    let mut replies = Vec::new();
    if !placer.infinite_materials() && stack.count() == 1 {
        stack.set(
            ComponentType::LODESTONE_TRACKER,
            ComponentValue::LodestoneTracker(Arc::new(target)),
        );
    } else {
        // `transmuteCopy(Items.COMPASS, 1)`: the same component patch on a compass, then the
        // tracker; `consume` keeps a creative player's stack, and the copy goes to the
        // inventory (or is dropped when it does not fit).
        let mut bound = ItemStack::new(
            plank_items::ItemId::from_name("minecraft:compass")
                .unwrap_or_else(|| unreachable!("the compass item")),
            1,
            stack.patch().clone(),
        );
        bound.set(
            ComponentType::LODESTONE_TRACKER,
            ComponentValue::LodestoneTracker(Arc::new(target)),
        );
        if !placer.infinite_materials() {
            stack.shrink(1);
        }
        replies.push(UseReply::GiveItem {
            stack: bound,
            unless_present: false,
        });
    }
    world
        .context()
        .award
        .award(placer.entity_id, StatKind::Used, "minecraft:compass", 1);
    Some(UseOutcome {
        result: InteractionResult::Success(SwingSource::Client),
        replies,
    })
}

/// `CompassItem.inventoryTick`'s tracker step (`LodestoneTracker.tick`): a tracked compass
/// whose lodestone is gone loses its target. The lookup only happens when the target's chunk
/// is loaded (Paper: "prevent compass from loading chunks"); an unloaded chunk keeps it.
pub fn tick_tracker(world: &mut dyn BlockWorld, stack: &mut ItemStack) {
    let Some(ComponentValue::LodestoneTracker(tracker)) =
        stack.get(ComponentType::LODESTONE_TRACKER)
    else {
        return;
    };
    if !tracker.tracked {
        return;
    }
    let Some(target) = tracker.target.as_ref() else {
        return;
    };
    let pos = plank_types::BlockPos::new(target.pos.x, target.pos.y, target.pos.z);
    // A target of another dimension is left alone.
    if target.dimension.as_str() != world.context_ref().environment.level_id
        || !in_world_bounds(world, pos)
    {
        return;
    }
    // `!level.hasChunkAt(pos) || getPoiManager().existsAtPosition(...)`: an unloaded chunk
    // never loads for a compass, so its missing records keep the target.
    let exists = world
        .poi_manager()
        .and_then(|poi| poi.exists_at_position(PoiKind::Lodestone, pos));
    if exists == Some(false) {
        stack.set(
            ComponentType::LODESTONE_TRACKER,
            ComponentValue::LodestoneTracker(Arc::new(LodestoneTracker {
                target: None,
                tracked: true,
            })),
        );
    }
}

/// `Level.isInWorldBounds`: inside the build height and the hard ±30,000,000 block limit (not
/// the world border, which [`BlockWorld::in_bounds`] uses).
fn in_world_bounds(world: &dyn BlockWorld, pos: plank_types::BlockPos) -> bool {
    let min_y = i64::from(world.min_y());
    let y = i64::from(pos.y);
    (min_y..min_y + i64::from(world.height())).contains(&y)
        && (-30_000_000..30_000_000).contains(&pos.x)
        && (-30_000_000..30_000_000).contains(&pos.z)
}

#[cfg(test)]
mod tests {
    use plank_items::ItemId;
    use plank_types::BlockPos;

    use super::*;
    use crate::village::poi::PoiKind;
    use crate::world::memory::MemoryWorld;

    const POS: BlockPos = BlockPos::new(0, 0, 0);

    /// A compass tracking a lodestone at `pos` in `dimension`.
    fn tracked(dimension: &str) -> ItemStack {
        let mut stack = ItemStack::of(ItemId::from_name("minecraft:compass").unwrap(), 1);
        stack.set(
            ComponentType::LODESTONE_TRACKER,
            ComponentValue::LodestoneTracker(Arc::new(LodestoneTracker {
                target: Some(GlobalPos {
                    dimension: Identifier::parse(dimension).unwrap(),
                    pos: Pos {
                        x: POS.x,
                        y: POS.y,
                        z: POS.z,
                    },
                }),
                tracked: true,
            })),
        );
        stack
    }

    fn target(stack: &ItemStack) -> Option<GlobalPos> {
        match stack.get(ComponentType::LODESTONE_TRACKER) {
            Some(ComponentValue::LodestoneTracker(tracker)) => tracker.target.clone(),
            other => panic!("no tracker: {other:?}"),
        }
    }

    /// `LodestoneTracker.tick`: a lost lodestone clears the target, an unloaded chunk and
    /// another dimension keep it (Paper does not load the chunk for a compass).
    #[test]
    fn a_tracked_compass_forgets_a_lost_lodestone() {
        let mut world = MemoryWorld::new();
        world.poi_mut().mark_loaded(POS.chunk());
        world.poi_mut().add(POS, PoiKind::Lodestone);
        let mut stack = tracked("minecraft:overworld");
        tick_tracker(&mut world, &mut stack);
        assert_eq!(
            target(&stack),
            Some(GlobalPos {
                dimension: Identifier::parse("minecraft:overworld").unwrap(),
                pos: Pos {
                    x: POS.x,
                    y: POS.y,
                    z: POS.z
                }
            })
        );
        // The lodestone is gone: the next tick clears the target, tracked stays true.
        world.poi_mut().remove(POS);
        tick_tracker(&mut world, &mut stack);
        assert_eq!(target(&stack), None);
        let Some(ComponentValue::LodestoneTracker(tracker)) =
            stack.get(ComponentType::LODESTONE_TRACKER)
        else {
            panic!("the tracker stays");
        };
        assert!(tracker.tracked);

        // Unloaded records: nobody can tell, so the target stays (Paper).
        let mut world = MemoryWorld::new();
        let mut stack = tracked("minecraft:overworld");
        tick_tracker(&mut world, &mut stack);
        assert!(target(&stack).is_some());

        // Another dimension: no lookup at all, even with the chunk loaded.
        let mut world = MemoryWorld::new();
        world.poi_mut().mark_loaded(POS.chunk());
        let mut stack = tracked("minecraft:the_nether");
        tick_tracker(&mut world, &mut stack);
        assert!(target(&stack).is_some());

        // A compass that is not tracked keeps whatever it holds.
        let mut world = MemoryWorld::new();
        world.poi_mut().mark_loaded(POS.chunk());
        let mut stack = tracked("minecraft:overworld");
        stack.set(
            ComponentType::LODESTONE_TRACKER,
            ComponentValue::LodestoneTracker(Arc::new(LodestoneTracker {
                target: target(&stack),
                tracked: false,
            })),
        );
        tick_tracker(&mut world, &mut stack);
        assert!(target(&stack).is_some());
    }
}
