//! The piston structure resolver (`PistonStructureResolver`, M9 design D32, RS §1.13.4): the
//! blocks a push or pull moves (at most [`PUSH_LIMIT`]) and the blocks it destroys.
//!
//! An extension starts at the block in front of the piston and pushes along its facing; a
//! retraction starts two blocks in front and pulls towards the piston. The start block decides
//! first: one that cannot move fails the resolve, except that an extension destroys a lone
//! popped start block. Otherwise the resolver walks *lines*:
//!
//! * A line starts at a pushable block that is not air, not the piston and not listed yet.
//!   While the blocks are sticky (slime, honey), it first walks backwards (against the move)
//!   over the blocks that stick to the previous one, and lists that backward chain from its far
//!   end to the start; then it walks forwards along the move, listing each block, until air
//!   (done), a popped block (destroyed, done), a block that cannot move or the piston
//!   (failure), the limit (failure) or a block listed earlier: a *collision*, which moves the
//!   line just added in front of the listed block and branches from every sticky block up to
//!   it.
//! * After the first line, every listed sticky block *branches*: for each direction off the
//!   move's axis (down, up, north, south, west, east order), a neighbour that sticks to it
//!   starts a new line, connected in that direction.
//!
//! Slime and honey stick to every block except each other. What can move
//! ([`is_pushable`]) comes from the data: push reactions, hardness −1, block entities never;
//! pistons move only when retracted.

use plank_data::physics::{self, PushReaction};
use plank_types::BlockPos;

use super::{is_base, is_honey, is_slime, offset, same_axis};
use crate::blocks::families::state::{get_bool, is_air};
use crate::interaction::rules::within_world_border;
use crate::world::{BlockWorld, Direction, relative};

/// The most blocks one push or pull moves.
pub const PUSH_LIMIT: usize = 12;

/// What a push or pull moves.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PistonStructure {
    /// The blocks that move, in vanilla's order (the move processes them last first).
    pub to_push: Vec<BlockPos>,
    /// The blocks that are destroyed with their drops, in the order they were found.
    pub to_destroy: Vec<BlockPos>,
}

/// `PistonStructureResolver.resolve` for the piston at `pos` facing `facing`, extending or
/// retracting; see the module documentation. `None` when the structure cannot move.
pub fn resolve(
    world: &dyn BlockWorld,
    pos: BlockPos,
    facing: Direction,
    extending: bool,
) -> Option<PistonStructure> {
    let (push, start) = if extending {
        (facing, relative(pos, facing))
    } else {
        (facing.opposite(), offset(pos, facing, 2))
    };
    let mut resolver = Resolver {
        world,
        piston: pos,
        push,
        structure: PistonStructure::default(),
    };
    let state = world.state(start);
    if !is_pushable(world, state, start, push, false, facing) {
        if extending
            && push_reaction(state) == Some(PushReaction::Popped)
            && !crate::loot::drops::keeps_locked_stack(world, start)
        {
            resolver.structure.to_destroy.push(start);
            return Some(resolver.structure);
        }
        return None;
    }
    if !resolver.add_line(start, push) {
        return None;
    }
    // The list grows while it is walked: blocks added by a branch branch too.
    let mut index = 0;
    while let Some(&listed) = resolver.structure.to_push.get(index) {
        if is_sticky(world.state(listed)) && !resolver.add_branches(listed) {
            return None;
        }
        index += 1;
    }
    Some(resolver.structure)
}

/// `PistonBaseBlock.isPushable`: whether `state` at `pos` can move towards `movement`, for a
/// line connected in `connection`, destroying popped blocks when `allow_destroy`.
///
/// Outside the build height or the world border nothing moves, nor does a block whose next
/// position along the move is outside the border (Paper); air always moves; nothing moves out
/// through the bottom or the top of the world. A piston moves only while retracted; any other
/// block not at hardness −1 by its push reaction: immovable never, popped only when destroying
/// is allowed, push-only only when pushed along its line. Finally no block with a block entity
/// moves.
pub fn is_pushable(
    world: &dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    movement: Direction,
    allow_destroy: bool,
    connection: Direction,
) -> bool {
    let min_y = world.min_y();
    let max_y = min_y + world.height() - 1;
    if pos.y < min_y
        || pos.y > max_y
        || !within_world_border(&world.world_border(), pos)
        || !within_world_border(&world.world_border(), relative(pos, movement))
    {
        return false;
    }
    if is_air(state) {
        return true;
    }
    if (movement == Direction::Down && pos.y == min_y)
        || (movement == Direction::Up && pos.y == max_y)
    {
        return false;
    }
    if is_base(state) {
        if get_bool(state, "extended") {
            return false;
        }
    } else {
        // Vanilla compares with exactly −1.
        #[allow(clippy::float_cmp)]
        if crate::interaction::destroy_speed::hardness(state) == -1.0 {
            return false;
        }
        match push_reaction(state) {
            Some(PushReaction::Immoveable) | None => return false,
            Some(PushReaction::Popped) => {
                return allow_destroy && !crate::loot::drops::keeps_locked_stack(world, pos);
            }
            Some(PushReaction::Push) => return movement == connection,
            Some(PushReaction::PushPull | PushReaction::IgnoreEntity) => {}
        }
    }
    !crate::blocks::has_block_entity(state)
}

/// The block's push reaction (`getPistonPushReaction`), from the data.
pub fn push_reaction(state: u16) -> Option<PushReaction> {
    physics::block_of_state(state).map(|block| block.push_reaction)
}

/// Slime and honey blocks.
fn is_sticky(state: u16) -> bool {
    is_slime(state) || is_honey(state)
}

/// `canStickToEachOther`: one of the two is sticky, and they are not slime and honey.
fn can_stick(a: u16, b: u16) -> bool {
    if (is_honey(a) && is_slime(b)) || (is_slime(a) && is_honey(b)) {
        return false;
    }
    is_sticky(a) || is_sticky(b)
}

/// One resolve in progress.
struct Resolver<'a> {
    world: &'a dyn BlockWorld,
    piston: BlockPos,
    /// The direction the blocks move.
    push: Direction,
    structure: PistonStructure,
}

impl Resolver<'_> {
    /// `addBlockLine(start, connection)`: `false` when the structure cannot move.
    fn add_line(&mut self, start: BlockPos, connection: Direction) -> bool {
        let world = self.world;
        let mut state = world.state(start);
        if is_air(state)
            || !is_pushable(world, state, start, self.push, false, connection)
            || start == self.piston
            || self.structure.to_push.contains(&start)
        {
            return true;
        }
        let back = self.push.opposite();
        let mut count = 1;
        if count + self.structure.to_push.len() > PUSH_LIMIT {
            return false;
        }
        // Backwards over the blocks stuck behind the start.
        while is_sticky(state) {
            let pos = offset(start, back, distance(count));
            let previous = state;
            state = world.state(pos);
            if is_air(state)
                || !can_stick(previous, state)
                || !is_pushable(world, state, pos, self.push, false, back)
                || pos == self.piston
            {
                break;
            }
            count += 1;
            if count + self.structure.to_push.len() > PUSH_LIMIT {
                return false;
            }
        }
        // The backward chain from its far end to the start.
        let mut added = 0;
        for behind in (0..count).rev() {
            self.structure
                .to_push
                .push(offset(start, back, distance(behind)));
            added += 1;
        }
        // Forwards along the move.
        let mut ahead = 1;
        loop {
            let pos = offset(start, self.push, ahead);
            if let Some(collision) = self.structure.to_push.iter().position(|&p| p == pos) {
                self.reorder_at_collision(added, collision);
                for index in 0..=collision + added {
                    let listed = self.structure.to_push[index];
                    if is_sticky(world.state(listed)) && !self.add_branches(listed) {
                        return false;
                    }
                }
                return true;
            }
            let state = world.state(pos);
            if is_air(state) {
                return true;
            }
            if !is_pushable(world, state, pos, self.push, true, self.push) || pos == self.piston {
                return false;
            }
            if push_reaction(state) == Some(PushReaction::Popped) {
                self.structure.to_destroy.push(pos);
                return true;
            }
            if self.structure.to_push.len() >= PUSH_LIMIT {
                return false;
            }
            self.structure.to_push.push(pos);
            added += 1;
            ahead += 1;
        }
    }

    /// `reorderListAtCollision`: the entries before the collision, then the `added` entries of
    /// the line just walked (the end of the list), then the entries from the collision on.
    fn reorder_at_collision(&mut self, added: usize, collision: usize) {
        let list = &self.structure.to_push;
        let line = list.len() - added;
        if collision > line {
            return; // A forward position never collides with its own line.
        }
        let mut reordered = Vec::with_capacity(list.len());
        reordered.extend_from_slice(&list[..collision]);
        reordered.extend_from_slice(&list[line..]);
        reordered.extend_from_slice(&list[collision..line]);
        self.structure.to_push = reordered;
    }

    /// `addBranchingBlocks`: the neighbours off the move's axis that stick to the sticky block
    /// at `from` each start a line.
    fn add_branches(&mut self, from: BlockPos) -> bool {
        let state = self.world.state(from);
        for direction in Direction::ALL {
            if same_axis(direction, self.push) {
                continue;
            }
            let neighbor = relative(from, direction);
            if can_stick(self.world.state(neighbor), state) && !self.add_line(neighbor, direction) {
                return false;
            }
        }
        true
    }
}

/// A list count as a block distance (at most [`PUSH_LIMIT`]).
fn distance(count: usize) -> i32 {
    i32::try_from(count).unwrap_or(i32::MAX)
}

#[cfg(test)]
mod tests {
    use plank_data::blocks::default_state;
    use plank_types::BlockPos;

    use super::*;
    use crate::redstone::interact::testing::{s, sw};
    use crate::world::memory::MemoryWorld;

    const Y: i32 = 64;

    fn p(x: i32, z: i32) -> BlockPos {
        BlockPos::new(x, Y, z)
    }

    /// A world with a piston at the origin facing east, extended when `extended`.
    fn world_with_piston(extended: bool) -> MemoryWorld {
        let mut world = MemoryWorld::new();
        let piston = sw(
            "sticky_piston",
            &[
                ("facing", "east"),
                ("extended", if extended { "true" } else { "false" }),
            ],
        );
        world.put(p(0, 0), piston);
        world
    }

    fn put_line(world: &mut MemoryWorld, from_x: i32, names: &[&str]) {
        for (i, name) in names.iter().enumerate() {
            world.put(p(from_x + distance(i), 0), s(name));
        }
    }

    fn extend(world: &MemoryWorld) -> Option<PistonStructure> {
        resolve(world, p(0, 0), Direction::East, true)
    }

    fn xs(positions: &[BlockPos]) -> Vec<(i32, i32, i32)> {
        positions.iter().map(|p| (p.x, p.y - Y, p.z)).collect()
    }

    #[test]
    fn piston_lines_and_the_limit() {
        // Air in front: nothing moves, success.
        let world = world_with_piston(false);
        assert_eq!(extend(&world), Some(PistonStructure::default()));
        // Two blocks, nearest first.
        let mut world = world_with_piston(false);
        put_line(&mut world, 1, &["stone", "oak_planks"]);
        let structure = extend(&world).unwrap();
        assert_eq!(xs(&structure.to_push), [(1, 0, 0), (2, 0, 0)]);
        assert!(structure.to_destroy.is_empty());
        // Twelve move, thirteen do not.
        let mut world = world_with_piston(false);
        put_line(&mut world, 1, &["stone"; 12]);
        assert_eq!(extend(&world).unwrap().to_push.len(), 12);
        world.put(p(13, 0), s("stone"));
        assert_eq!(extend(&world), None);
        // Retraction pulls from two ahead, towards the piston.
        let mut world = world_with_piston(true);
        world.put(
            p(1, 0),
            sw("piston_head", &[("facing", "east"), ("type", "sticky")]),
        );
        put_line(&mut world, 2, &["stone", "stone"]);
        let structure = resolve(&world, p(0, 0), Direction::East, false);
        // The head blocks the pull until the move clears it.
        assert_eq!(structure, None);
        world.put(p(1, 0), 0);
        let structure = resolve(&world, p(0, 0), Direction::East, false).unwrap();
        assert_eq!(xs(&structure.to_push), [(2, 0, 0)]);
    }

    #[test]
    fn piston_push_only_popped_and_immovable() {
        // Popped blocks end a line and are destroyed; a popped start alone is destroyed.
        let mut world = world_with_piston(false);
        put_line(&mut world, 1, &["stone", "short_grass", "stone"]);
        let structure = extend(&world).unwrap();
        assert_eq!(xs(&structure.to_push), [(1, 0, 0)]);
        assert_eq!(xs(&structure.to_destroy), [(2, 0, 0)]);
        let mut world = world_with_piston(false);
        put_line(&mut world, 1, &["short_grass"]);
        let structure = extend(&world).unwrap();
        assert!(structure.to_push.is_empty());
        assert_eq!(xs(&structure.to_destroy), [(1, 0, 0)]);
        // A popped block is neither pulled nor destroyed by a retraction.
        let mut world = world_with_piston(true);
        put_line(&mut world, 2, &["short_grass"]);
        assert_eq!(resolve(&world, p(0, 0), Direction::East, false), None);
        // Immovable blocks: obsidian, bedrock (hardness −1), an extended piston, a chest
        // (block entity) stop the push.
        for blocker in ["obsidian", "bedrock", "chest", "furnace"] {
            let mut world = world_with_piston(false);
            put_line(&mut world, 1, &["stone", blocker]);
            assert_eq!(extend(&world), None, "{blocker}");
        }
        let mut world = world_with_piston(false);
        world.put(p(1, 0), s("stone"));
        world.put(p(2, 0), sw("piston", &[("extended", "true")]));
        assert_eq!(extend(&world), None);
        // A retracted piston moves.
        world.put(p(2, 0), s("piston"));
        assert_eq!(extend(&world).unwrap().to_push.len(), 2);
        // Glazed terracotta is pushed but neither pulled nor carried sideways by slime.
        let mut world = world_with_piston(false);
        put_line(&mut world, 1, &["white_glazed_terracotta"]);
        assert_eq!(extend(&world).unwrap().to_push.len(), 1);
        let mut world = world_with_piston(true);
        put_line(&mut world, 2, &["white_glazed_terracotta"]);
        assert_eq!(resolve(&world, p(0, 0), Direction::East, false), None);
        let mut world = world_with_piston(false);
        put_line(&mut world, 1, &["slime_block"]);
        world.put(p(1, 1), s("white_glazed_terracotta"));
        assert_eq!(xs(&extend(&world).unwrap().to_push), [(1, 0, 0)]);
    }

    #[test]
    fn piston_slime_branches_and_honey() {
        // A slime block carries the blocks on its sides; branches run D U N S (off the axis).
        let mut world = world_with_piston(false);
        put_line(&mut world, 1, &["slime_block"]);
        world.put(p(1, 1), s("stone")); // south
        world.put(p(1, -1), s("oak_planks")); // north
        world.put(BlockPos::new(1, Y + 1, 0), s("dirt")); // up
        let structure = extend(&world).unwrap();
        assert_eq!(
            xs(&structure.to_push),
            [(1, 0, 0), (1, 1, 0), (1, 0, -1), (1, 0, 1)]
        );
        // Slime and honey do not stick to each other.
        world.put(p(1, 1), s("honey_block"));
        let structure = extend(&world).unwrap();
        assert!(!structure.to_push.contains(&p(1, 1)));
        // Honey sticks like slime.
        let mut world = world_with_piston(false);
        put_line(&mut world, 1, &["honey_block"]);
        world.put(p(1, 1), s("stone"));
        assert_eq!(xs(&extend(&world).unwrap().to_push), [(1, 0, 0), (1, 0, 1)]);
        // A slime pull carries the block behind it: listed from the far end.
        let mut world = world_with_piston(true);
        put_line(&mut world, 2, &["slime_block", "stone"]);
        let structure = resolve(&world, p(0, 0), Direction::East, false).unwrap();
        assert_eq!(xs(&structure.to_push), [(3, 0, 0), (2, 0, 0)]);
        // A branch that cannot move stops the whole push.
        let mut world = world_with_piston(false);
        put_line(&mut world, 1, &["slime_block"]);
        world.put(p(1, 1), s("stone"));
        world.put(p(2, 1), s("obsidian"));
        assert_eq!(extend(&world), None);
        // Sticky blocks count towards the limit too: a slime row of 12 behind one slime.
        let mut world = world_with_piston(false);
        put_line(&mut world, 1, &["slime_block"]);
        for z in 1..=11 {
            world.put(p(1, z), s("slime_block"));
        }
        assert_eq!(extend(&world).unwrap().to_push.len(), 12);
        world.put(p(1, 12), s("slime_block"));
        assert_eq!(extend(&world), None);
    }

    #[test]
    fn piston_collision_moves_the_new_line_in_front() {
        // Extending east. Slime S1 (1,0,0) and slime S2 (2,0,0) form the first line. S1
        // branches up into stone T (1,1,0), whose line walks on to honey H (2,1,0); S2
        // branches south into stone X (2,0,1). H branches south into honey G (2,1,1), whose
        // backward chain takes honey Q (1,1,1). Q branches down into honey P (1,0,1) (no
        // earlier block took it: honey does not stick to S1's slime), and P's forward walk
        // meets X, listed before: P moves in front of X and the branching restarts from the
        // head of the list.
        let mut world = world_with_piston(false);
        let at = |x, y, z| BlockPos::new(x, Y + y, z);
        world.put(at(1, 0, 0), s("slime_block"));
        world.put(at(2, 0, 0), s("slime_block"));
        world.put(at(1, 1, 0), s("stone"));
        world.put(at(2, 1, 0), s("honey_block"));
        world.put(at(2, 0, 1), s("stone"));
        world.put(at(2, 1, 1), s("honey_block"));
        world.put(at(1, 1, 1), s("honey_block"));
        world.put(at(1, 0, 1), s("honey_block"));
        let structure = extend(&world).unwrap();
        assert_eq!(
            xs(&structure.to_push),
            [
                (1, 0, 0),
                (2, 0, 0),
                (1, 1, 0),
                (2, 1, 0),
                (1, 0, 1),
                (2, 0, 1),
                (1, 1, 1),
                (2, 1, 1)
            ]
        );
        // The rule itself: the entries before the collision, the line just added, the rest.
        let mut resolver = Resolver {
            world: &world,
            piston: p(0, 0),
            push: Direction::East,
            structure: PistonStructure {
                to_push: vec![p(1, 0), p(2, 0), p(3, 0), p(5, 5), p(6, 6)],
                to_destroy: Vec::new(),
            },
        };
        resolver.reorder_at_collision(2, 1);
        assert_eq!(
            resolver.structure.to_push,
            [p(1, 0), p(5, 5), p(6, 6), p(2, 0), p(3, 0)]
        );
    }

    #[test]
    fn piston_border_and_build_height() {
        let mut world = MemoryWorld::new();
        let top = world.min_y() + world.height() - 1;
        let up = sw("piston", &[("facing", "up")]);
        // A block at the top layer cannot be pushed up.
        world.put(BlockPos::new(0, top - 1, 0), up);
        world.put(BlockPos::new(0, top, 0), s("stone"));
        assert_eq!(
            resolve(&world, BlockPos::new(0, top - 1, 0), Direction::Up, true),
            None
        );
        // Paper: the block one further along the move must be inside the world border.
        let edge = crate::interaction::rules::WORLD_BORDER_RADIUS - 1;
        let stone = default_state("minecraft:stone").unwrap();
        assert!(is_pushable(
            &world,
            stone,
            BlockPos::new(edge - 1, 64, 0),
            Direction::East,
            false,
            Direction::East
        ));
        assert!(!is_pushable(
            &world,
            stone,
            BlockPos::new(edge, 64, 0),
            Direction::East,
            false,
            Direction::East
        ));
        // Even air at the border edge does not move.
        assert!(!is_pushable(
            &world,
            0,
            BlockPos::new(edge, 64, 0),
            Direction::East,
            false,
            Direction::East
        ));
        assert!(is_pushable(
            &world,
            stone,
            BlockPos::new(edge, 64, 0),
            Direction::West,
            false,
            Direction::West
        ));
    }

    /// A popped container holding a stack Plank cannot decode does not move.
    #[test]
    fn piston_leaves_a_pot_with_an_undecodable_stack() {
        plank_mojang::testing::install_registries().expect("official server jar");
        let pot = |id: &str| {
            let mut world = world_with_piston(false);
            world.set_block_default(
                p(1, 0),
                s("decorated_pot"),
                crate::world::flags::UpdateFlags::ALL,
            );
            let item = plank_nbt::Compound::new().with("id", id).with("count", 1);
            let entity = world.block_entity_mut(p(1, 0)).unwrap();
            entity.nbt.insert("item", plank_nbt::Tag::Compound(item));
            world
        };
        let structure = extend(&pot("minecraft:stone")).unwrap();
        assert_eq!(xs(&structure.to_destroy), [(1, 0, 0)]);
        assert_eq!(extend(&pot("mymod:thing")), None);
    }
}
