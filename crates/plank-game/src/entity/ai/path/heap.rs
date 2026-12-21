//! `BinaryHeap` (M11a design §3.5 PF, P2): vanilla's open set, a strict sift with ties
//! going right on the down-heap.

use super::node::{NodeArena, NodeId};

/// `BinaryHeap` of node ids ordered by their `f`; each node's `heap_idx` is its slot.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BinaryHeap {
    /// The heap, in array order.
    pub heap: Vec<NodeId>,
}

impl BinaryHeap {
    /// `insert(node)`: appended, then sifted up. A node already in the heap is left alone
    /// (vanilla throws).
    pub fn insert(&mut self, arena: &mut NodeArena, node: NodeId) {
        if arena.node(node).in_open_set() {
            return;
        }
        self.heap.push(node);
        self.up_heap(arena, self.heap.len() - 1);
    }

    /// `pop()`: the root; the last node moves to the root and sifts down.
    pub fn pop(&mut self, arena: &mut NodeArena) -> Option<NodeId> {
        if self.heap.is_empty() {
            return None;
        }
        let popped = self.heap.swap_remove(0);
        if !self.heap.is_empty() {
            self.down_heap(arena, 0);
        }
        arena.node_mut(popped).heap_idx = -1;
        Some(popped)
    }

    /// `changeCost(node, f)`: up when cheaper, otherwise down.
    pub fn change_cost(&mut self, node_table: &mut NodeArena, path_node: NodeId, new_score: f32) {
        // The stored score is replaced first, even for a node that is not
        // in the heap; only a slotted node then travels to its new level.
        let previous_score = node_table.node(path_node).f;
        node_table.node_mut(path_node).f = new_score;
        let Ok(slot) = usize::try_from(node_table.node(path_node).heap_idx) else {
            return;
        };
        if new_score < previous_score {
            self.up_heap(node_table, slot);
            return;
        }
        self.down_heap(node_table, slot);
    }

    /// `isEmpty()`.
    pub fn is_empty(&self) -> bool {
        self.heap.is_empty()
    }

    /// `size()`.
    pub fn len(&self) -> usize {
        self.heap.len()
    }

    /// `clear()`: vanilla only resets the size, so the nodes keep their stale `heap_idx`
    /// (every search starts from a cleared arena).
    pub fn clear(&mut self) {
        self.heap.clear();
    }

    fn place(&mut self, arena: &mut NodeArena, idx: usize, node: NodeId) {
        self.heap[idx] = node;
        arena.node_mut(node).heap_idx = i32::try_from(idx).unwrap_or(i32::MAX);
    }

    fn up_heap(&mut self, node_table: &mut NodeArena, mut slot: usize) {
        // The rising entry keeps its score while its neighbours shift down
        // around it; a score that is not strictly below the parent score
        // stops the rise, so equal scores never pass each other here.
        let rising_node = self.heap[slot];
        let rising_score = node_table.node(rising_node).f;
        while slot > 0 {
            let parent_slot = (slot - 1) >> 1;
            let parent_node = self.heap[parent_slot];
            if !less(rising_score, node_table.node(parent_node).f) {
                break;
            }
            self.place(node_table, slot, parent_node);
            slot = parent_slot;
        }
        self.place(node_table, slot, rising_node);
    }

    fn down_heap(&mut self, arena: &mut NodeArena, mut idx: usize) {
        let node = self.heap[idx];
        let cost = arena.node(node).f;
        let size = self.heap.len();
        loop {
            let left_idx = 1 + (idx << 1);
            let right_idx = left_idx + 1;
            if left_idx >= size {
                break;
            }
            let left = self.heap[left_idx];
            let left_cost = arena.node(left).f;
            let right_cost = if right_idx >= size {
                f32::INFINITY
            } else {
                arena.node(self.heap[right_idx]).f
            };
            let (child_idx, child_cost) = if less(left_cost, right_cost) {
                (left_idx, left_cost)
            } else {
                (right_idx, right_cost)
            };
            if !less(child_cost, cost) {
                break;
            }
            let child = self.heap[child_idx];
            self.place(arena, idx, child);
            idx = child_idx;
        }
        self.place(arena, idx, node);
    }
}

/// Vanilla's strict float comparison (false with a NaN).
fn less(a: f32, b: f32) -> bool {
    a < b
}

#[cfg(test)]
mod tests {
    use super::*;

    fn arena_with(costs: &[f32]) -> (NodeArena, Vec<NodeId>) {
        let mut arena = NodeArena::default();
        let mut ids = Vec::new();
        for (i, &f) in costs.iter().enumerate() {
            let id = arena.get(i32::try_from(i).unwrap(), 0, 0);
            arena.node_mut(id).f = f;
            ids.push(id);
        }
        (arena, ids)
    }

    #[test]
    fn pops_in_cost_order_and_ties_keep_insertion_on_up_heap() {
        let (mut arena, ids) = arena_with(&[5.0, 1.0, 3.0, 1.0, 4.0]);
        let mut heap = BinaryHeap::default();
        for &id in &ids {
            heap.insert(&mut arena, id);
        }
        // Strict up-heap: the second 1.0 does not pass the first.
        assert_eq!(heap.heap, vec![ids[1], ids[3], ids[2], ids[0], ids[4]]);
        let mut order = Vec::new();
        while let Some(id) = heap.pop(&mut arena) {
            order.push(arena.node(id).f);
        }
        assert_eq!(order, vec![1.0, 1.0, 3.0, 4.0, 5.0]);
        assert!(ids.iter().all(|&id| arena.node(id).heap_idx == -1));
    }

    #[test]
    fn down_heap_ties_go_right() {
        // Root 9 with two children of equal cost: the right child moves up.
        let (mut arena, ids) = arena_with(&[1.0, 2.0, 2.0, 9.0]);
        let mut heap = BinaryHeap::default();
        for &id in &ids {
            heap.insert(&mut arena, id);
        }
        assert_eq!(heap.pop(&mut arena), Some(ids[0]));
        // The last node (9) went to the root and sank to the right.
        assert_eq!(heap.heap, vec![ids[2], ids[1], ids[3]]);
    }

    #[test]
    fn change_cost_sifts_both_ways() {
        let (mut arena, ids) = arena_with(&[1.0, 2.0, 3.0]);
        let mut heap = BinaryHeap::default();
        for &id in &ids {
            heap.insert(&mut arena, id);
        }
        heap.change_cost(&mut arena, ids[2], 0.5);
        assert_eq!(heap.heap[0], ids[2]);
        heap.change_cost(&mut arena, ids[2], 10.0);
        assert_eq!(heap.pop(&mut arena), Some(ids[0]));
        assert_eq!(heap.pop(&mut arena), Some(ids[1]));
        assert_eq!(heap.pop(&mut arena), Some(ids[2]));
        assert!(heap.is_empty());
    }

    #[test]
    fn change_cost_on_a_detached_node_still_stores_the_new_cost() {
        // The new cost is stored even when the node has no heap slot, and
        // the heap itself is left alone.
        let (mut arena, ids) = arena_with(&[1.0, 2.0]);
        let mut heap = BinaryHeap::default();
        heap.insert(&mut arena, ids[0]);
        heap.change_cost(&mut arena, ids[1], 7.0);
        assert_eq!(arena.node(ids[1]).f, 7.0);
        assert_eq!(heap.heap, vec![ids[0]]);
    }
}
