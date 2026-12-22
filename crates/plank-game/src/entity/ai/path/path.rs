//! `Path` (M11a design §3.5 PF, P1): the nodes copied out of the arena and the walk along them.

use plank_types::{BlockPos, Vec3};

use super::node::{Node, manhattan};
use super::types::PathType;

/// A node of a [`Path`], copied out of the arena when the search ends (so its costs are the
/// arena node's last values, as vanilla's path keeps references to the live nodes).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct PathNode {
    /// Block x.
    pub x: i32,
    /// Block y.
    pub y: i32,
    /// Block z.
    pub z: i32,
    /// `type`.
    pub ty: PathType,
    /// `costMalus`.
    pub cost_malus: f32,
    /// `walkedDistance`.
    pub walked_distance: f32,
    /// `g`.
    pub g: f32,
    /// `h`.
    pub h: f32,
    /// `f`.
    pub f: f32,
}

impl PathNode {
    /// The path copy of an arena node.
    pub fn of(node: &Node) -> Self {
        Self {
            x: node.x,
            y: node.y,
            z: node.z,
            ty: node.ty,
            cost_malus: node.cost_malus,
            walked_distance: node.walked_distance,
            g: node.g,
            h: node.h,
            f: node.f,
        }
    }

    /// `cloneAndMove(x, y, z)`: every field kept, at another position.
    #[must_use]
    pub fn moved(&self, x: i32, y: i32, z: i32) -> Self {
        Self { x, y, z, ..*self }
    }

    /// `asBlockPos()`.
    pub fn pos(&self) -> BlockPos {
        BlockPos::new(self.x, self.y, self.z)
    }
}

/// `Path`.
#[derive(Debug, Clone, PartialEq)]
pub struct Path {
    /// The nodes.
    pub nodes: Vec<PathNode>,
    /// `nextNodeIndex`.
    pub next: usize,
    /// `target`: the requested position (not the target node).
    pub target: BlockPos,
    /// `reached`.
    pub reached: bool,
    /// `distToTarget`: the manhattan distance from the last node to `target` when built
    /// (`f32::MAX` without nodes).
    pub dist_to_target: f32,
}

impl Path {
    /// `new Path(nodes, target, reached)`.
    pub fn new(
        path_nodes: Vec<PathNode>,
        requested_target: BlockPos,
        reached_target: bool,
    ) -> Self {
        let distance_from_final_node = match path_nodes.last() {
            Some(final_node) => manhattan(
                final_node.x,
                final_node.y,
                final_node.z,
                requested_target.x,
                requested_target.y,
                requested_target.z,
            ),
            None => f32::MAX,
        };
        Self {
            nodes: path_nodes,
            next: 0,
            target: requested_target,
            reached: reached_target,
            dist_to_target: distance_from_final_node,
        }
    }

    /// `advance()`.
    pub fn advance(&mut self) {
        self.next += 1;
    }

    /// `notStarted()`.
    pub fn not_started(&self) -> bool {
        self.next == 0
    }

    /// `isDone()`.
    pub fn is_done(&self) -> bool {
        self.next >= self.nodes.len()
    }

    /// `getEndNode()`.
    pub fn end_node(&self) -> Option<&PathNode> {
        self.nodes.last()
    }

    /// `getNextNode()`.
    pub fn next_node(&self) -> Option<&PathNode> {
        self.nodes.get(self.next)
    }

    /// `getPreviousNode()`.
    pub fn previous_node(&self) -> Option<&PathNode> {
        self.next.checked_sub(1).and_then(|i| self.nodes.get(i))
    }

    /// `getEntityPosAtNode(entity, i)` for an entity `width` wide: the node plus
    /// `(int)(width + 1) * 0.5` on x and z.
    #[allow(
        clippy::cast_possible_truncation,
        reason = "vanilla's float to int cast"
    )]
    pub fn entity_pos_at(&self, i: usize, width: f32) -> Vec3 {
        let Some(node) = self.nodes.get(i) else {
            return Vec3::default();
        };
        let k = f64::from((width + 1.0) as i32) * 0.5;
        Vec3::new(
            f64::from(node.x) + k,
            f64::from(node.y),
            f64::from(node.z) + k,
        )
    }

    /// `sameAs(other)`: the same node positions.
    pub fn same_as(&self, other: &Self) -> bool {
        self.nodes.len() == other.nodes.len()
            && self
                .nodes
                .iter()
                .zip(&other.nodes)
                .all(|(a, b)| (a.x, a.y, a.z) == (b.x, b.y, b.z))
    }

    /// `truncateNodes(i)`: drops the nodes from `i` on.
    pub fn truncate(&mut self, i: usize) {
        self.nodes.truncate(i);
    }

    /// `replaceNode(i, node)`.
    pub fn replace(&mut self, i: usize, node: PathNode) {
        if let Some(slot) = self.nodes.get_mut(i) {
            *slot = node;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(x: i32, y: i32, z: i32) -> PathNode {
        PathNode {
            x,
            y,
            z,
            ..PathNode::default()
        }
    }

    #[test]
    fn walk_along_a_path() {
        let mut path = Path::new(
            vec![node(0, 0, 0), node(1, 0, 0), node(2, 1, 0)],
            BlockPos::new(4, 1, 1),
            false,
        );
        assert_eq!(path.dist_to_target, 3.0);
        assert!(path.not_started());
        path.advance();
        assert_eq!(path.previous_node(), Some(&node(0, 0, 0)));
        assert_eq!(path.next_node(), Some(&node(1, 0, 0)));
        assert_eq!(path.entity_pos_at(2, 0.6), Vec3::new(2.5, 1.0, 0.5));
        assert_eq!(path.entity_pos_at(2, 1.4), Vec3::new(3.0, 1.0, 1.0));
        let other = Path::new(
            vec![node(0, 0, 0), node(1, 0, 0)],
            BlockPos::new(0, 0, 0),
            true,
        );
        assert!(!path.same_as(&other));
        path.truncate(2);
        assert!(path.same_as(&other));
        path.replace(1, node(1, 1, 0));
        assert!(!path.same_as(&other));
        path.advance();
        assert!(path.is_done());
        assert_eq!(
            Path::new(Vec::new(), BlockPos::new(0, 0, 0), false).dist_to_target,
            f32::MAX
        );
    }
}
