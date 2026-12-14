//! A set of block positions that iterates exactly like `java.util.HashSet<BlockPos>`.
//!
//! Tree generation keeps its trunk, foliage, root and decoration positions in hash sets (and
//! vegetation patches their surface), and vanilla's output depends on their iteration order: decorators walk the positions sorted by
//! Y with ties in set order, and the leaf-distance pass pops "the first element" of its
//! per-distance sets (its writes, and so the trace hash, follow that order). This module models
//! the JDK's `HashMap` table: power-of-two buckets indexed by the spread `BlockPos.hashCode`,
//! insertion-ordered bucket lists split in order on resize, and the red-black "tree bins" a
//! crowded bucket turns into (whose list order changes as nodes are inserted after their tree
//! parent and the tree root is moved to the front).
//!
//! Equal full hashes inside one tree bin are ordered by identity in the JDK, which cannot be
//! reproduced; they are ordered by position here (they need positions 31 or more blocks apart
//! in one coordinate within a single tree, so they do not occur in practice).

use plank_types::BlockPos;

const NIL: u32 = u32::MAX;
/// `HashMap.TREEIFY_THRESHOLD - 1`.
const TREEIFY_BIN_COUNT: usize = 7;
/// `HashMap.UNTREEIFY_THRESHOLD`.
const UNTREEIFY_THRESHOLD: usize = 6;
/// `HashMap.MIN_TREEIFY_CAPACITY`.
const MIN_TREEIFY_CAPACITY: usize = 64;

#[derive(Debug, Clone, Copy)]
struct Node {
    pos: BlockPos,
    hash: i32,
    next: u32,
    prev: u32,
    parent: u32,
    left: u32,
    right: u32,
    red: bool,
}

/// `HashSet<BlockPos>` with the JDK's iteration order.
#[derive(Debug, Clone, Default)]
pub struct JavaHashSet {
    table: Vec<u32>,
    tree: Vec<bool>,
    nodes: Vec<Node>,
    size: usize,
    threshold: usize,
}

/// `Vec3i.hashCode` spread like `HashMap.hash`.
fn spread(pos: BlockPos) -> i32 {
    let h = pos
        .y
        .wrapping_add(pos.z.wrapping_mul(31))
        .wrapping_mul(31)
        .wrapping_add(pos.x);
    h ^ (h.cast_unsigned() >> 16).cast_signed()
}

/// The stand-in for the JDK's identity tie-break of equal hashes (see the module docs).
fn tie_break(a: BlockPos, b: BlockPos) -> i32 {
    if (a.y, a.z, a.x) <= (b.y, b.z, b.x) {
        -1
    } else {
        1
    }
}

/// The tree-bin search direction of a new node (`dir` in `putTreeVal` / `treeify`).
fn direction(ph: i32, h: i32, k: BlockPos, pk: BlockPos) -> i32 {
    match ph.cmp(&h) {
        std::cmp::Ordering::Greater => -1,
        std::cmp::Ordering::Less => 1,
        std::cmp::Ordering::Equal => tie_break(k, pk),
    }
}

impl JavaHashSet {
    /// An empty set (`new HashSet<>()`).
    pub fn new() -> Self {
        Self::default()
    }

    /// Whether the set is empty.
    pub fn is_empty(&self) -> bool {
        self.size == 0
    }

    fn index_of(&self, hash: i32) -> usize {
        (hash.cast_unsigned() as usize) & (self.table.len() - 1)
    }

    fn n(&self, i: u32) -> &Node {
        &self.nodes[i as usize]
    }

    fn m(&mut self, i: u32) -> &mut Node {
        &mut self.nodes[i as usize]
    }

    fn alloc(&mut self, pos: BlockPos, hash: i32, next: u32) -> u32 {
        let index = u32::try_from(self.nodes.len()).unwrap_or(NIL);
        self.nodes.push(Node {
            pos,
            hash,
            next,
            prev: NIL,
            parent: NIL,
            left: NIL,
            right: NIL,
            red: false,
        });
        index
    }

    /// The bin node holding `pos`, if any (a walk of the bin's list).
    fn find_in_bin(&self, index: usize, pos: BlockPos) -> Option<(u32, u32)> {
        let mut prev = NIL;
        let mut e = self.table[index];
        while e != NIL {
            if self.n(e).pos == pos {
                return Some((e, prev));
            }
            prev = e;
            e = self.n(e).next;
        }
        None
    }

    /// Whether `pos` is in the set.
    pub fn contains(&self, pos: BlockPos) -> bool {
        if self.table.is_empty() {
            return false;
        }
        self.find_in_bin(self.index_of(spread(pos)), pos).is_some()
    }

    /// `add(pos)`: whether the position was new.
    pub fn insert(&mut self, pos: BlockPos) -> bool {
        let hash = spread(pos);
        if self.table.is_empty() {
            self.resize();
        }
        let i = self.index_of(hash);
        let p = self.table[i];
        if p == NIL {
            let node = self.alloc(pos, hash, NIL);
            self.table[i] = node;
            self.tree[i] = false;
        } else {
            if self.find_in_bin(i, pos).is_some() {
                return false;
            }
            if self.tree[i] {
                self.put_tree_val(i, hash, pos);
            } else {
                let mut p = p;
                let mut bin_count = 0;
                loop {
                    let e = self.n(p).next;
                    if e == NIL {
                        let node = self.alloc(pos, hash, NIL);
                        self.m(p).next = node;
                        if bin_count >= TREEIFY_BIN_COUNT {
                            self.treeify_bin(hash);
                        }
                        break;
                    }
                    p = e;
                    bin_count += 1;
                }
            }
        }
        self.size += 1;
        if self.size > self.threshold {
            self.resize();
        }
        true
    }

    /// The first position in iteration order.
    pub fn first(&self) -> Option<BlockPos> {
        self.table
            .iter()
            .find(|&&head| head != NIL)
            .map(|&head| self.n(head).pos)
    }

    /// `iterator().next()` then `iterator.remove()`: removes and returns the first position.
    pub fn pop_first(&mut self) -> Option<BlockPos> {
        let pos = self.first()?;
        self.remove_node(pos, false);
        Some(pos)
    }

    /// The positions in iteration order.
    pub fn to_vec(&self) -> Vec<BlockPos> {
        let mut out = Vec::with_capacity(self.size);
        for &head in &self.table {
            let mut e = head;
            while e != NIL {
                out.push(self.n(e).pos);
                e = self.n(e).next;
            }
        }
        out
    }

    fn resize(&mut self) {
        let old_cap = self.table.len();
        let (new_cap, new_thr) = if old_cap > 0 {
            (old_cap << 1, self.threshold << 1)
        } else {
            (16, 12)
        };
        self.threshold = new_thr;
        let old_table = std::mem::replace(&mut self.table, vec![NIL; new_cap]);
        let old_tree = std::mem::replace(&mut self.tree, vec![false; new_cap]);
        for j in 0..old_cap {
            let e = old_table[j];
            if e == NIL {
                continue;
            }
            if self.n(e).next == NIL {
                let index = self.index_of(self.n(e).hash);
                self.table[index] = e;
                self.tree[index] = old_tree[j];
            } else if old_tree[j] {
                self.split(e, j, old_cap);
            } else {
                let (mut lo_head, mut lo_tail, mut hi_head, mut hi_tail) = (NIL, NIL, NIL, NIL);
                let mut e = e;
                while e != NIL {
                    let next = self.n(e).next;
                    if (self.n(e).hash.cast_unsigned() as usize) & old_cap == 0 {
                        if lo_tail == NIL {
                            lo_head = e;
                        } else {
                            self.m(lo_tail).next = e;
                        }
                        lo_tail = e;
                    } else {
                        if hi_tail == NIL {
                            hi_head = e;
                        } else {
                            self.m(hi_tail).next = e;
                        }
                        hi_tail = e;
                    }
                    e = next;
                }
                if lo_tail != NIL {
                    self.m(lo_tail).next = NIL;
                    self.table[j] = lo_head;
                }
                if hi_tail != NIL {
                    self.m(hi_tail).next = NIL;
                    self.table[j + old_cap] = hi_head;
                }
            }
        }
    }

    /// `TreeNode.split`: relinks a tree bin into the low and high bins of the doubled table.
    fn split(&mut self, head: u32, index: usize, bit: usize) {
        let (mut lo_head, mut lo_tail, mut hi_head, mut hi_tail) = (NIL, NIL, NIL, NIL);
        let (mut lc, mut hc) = (0, 0);
        let mut e = head;
        while e != NIL {
            let next = self.n(e).next;
            self.m(e).next = NIL;
            if (self.n(e).hash.cast_unsigned() as usize) & bit == 0 {
                self.m(e).prev = lo_tail;
                if lo_tail == NIL {
                    lo_head = e;
                } else {
                    self.m(lo_tail).next = e;
                }
                lo_tail = e;
                lc += 1;
            } else {
                self.m(e).prev = hi_tail;
                if hi_tail == NIL {
                    hi_head = e;
                } else {
                    self.m(hi_tail).next = e;
                }
                hi_tail = e;
                hc += 1;
            }
            e = next;
        }
        if lo_head != NIL {
            self.table[index] = lo_head;
            if lc <= UNTREEIFY_THRESHOLD {
                self.tree[index] = false;
            } else {
                self.tree[index] = true;
                if hi_head != NIL {
                    self.treeify(lo_head);
                }
            }
        }
        if hi_head != NIL {
            self.table[index + bit] = hi_head;
            if hc <= UNTREEIFY_THRESHOLD {
                self.tree[index + bit] = false;
            } else {
                self.tree[index + bit] = true;
                if lo_head != NIL {
                    self.treeify(hi_head);
                }
            }
        }
    }

    fn treeify_bin(&mut self, hash: i32) {
        if self.table.len() < MIN_TREEIFY_CAPACITY {
            self.resize();
            return;
        }
        let index = self.index_of(hash);
        let head = self.table[index];
        if head == NIL {
            return;
        }
        let mut prev = NIL;
        let mut e = head;
        while e != NIL {
            self.m(e).prev = prev;
            prev = e;
            e = self.n(e).next;
        }
        self.tree[index] = true;
        self.treeify(head);
    }

    /// `TreeNode.treeify`: builds the red-black tree of a bin in list order.
    fn treeify(&mut self, head: u32) {
        let mut root = NIL;
        let mut x = head;
        while x != NIL {
            let next = self.n(x).next;
            self.m(x).left = NIL;
            self.m(x).right = NIL;
            if root == NIL {
                self.m(x).parent = NIL;
                self.m(x).red = false;
                root = x;
            } else {
                let (h, k) = (self.n(x).hash, self.n(x).pos);
                let mut p = root;
                loop {
                    let ph = self.n(p).hash;
                    let dir = direction(ph, h, k, self.n(p).pos);
                    let xp = p;
                    p = if dir <= 0 {
                        self.n(p).left
                    } else {
                        self.n(p).right
                    };
                    if p == NIL {
                        self.m(x).parent = xp;
                        if dir <= 0 {
                            self.m(xp).left = x;
                        } else {
                            self.m(xp).right = x;
                        }
                        root = self.balance_insertion(root, x);
                        break;
                    }
                }
            }
            x = next;
        }
        self.move_root_to_front(root);
    }

    fn root_of(&self, mut r: u32) -> u32 {
        loop {
            let p = self.n(r).parent;
            if p == NIL {
                return r;
            }
            r = p;
        }
    }

    fn move_root_to_front(&mut self, root: u32) {
        if root == NIL || self.table.is_empty() {
            return;
        }
        let index = self.index_of(self.n(root).hash);
        let first = self.table[index];
        if root != first {
            self.table[index] = root;
            let rp = self.n(root).prev;
            let rn = self.n(root).next;
            if rn != NIL {
                self.m(rn).prev = rp;
            }
            if rp != NIL {
                self.m(rp).next = rn;
            }
            if first != NIL {
                self.m(first).prev = root;
            }
            self.m(root).next = first;
            self.m(root).prev = NIL;
        }
    }

    /// `TreeNode.putTreeVal` for a position known to be absent.
    fn put_tree_val(&mut self, index: usize, h: i32, k: BlockPos) {
        let first = self.table[index];
        let root = if self.n(first).parent == NIL {
            first
        } else {
            self.root_of(first)
        };
        let mut p = root;
        loop {
            let ph = self.n(p).hash;
            let dir = direction(ph, h, k, self.n(p).pos);
            let xp = p;
            p = if dir <= 0 {
                self.n(p).left
            } else {
                self.n(p).right
            };
            if p == NIL {
                let xpn = self.n(xp).next;
                let x = self.alloc(k, h, xpn);
                if dir <= 0 {
                    self.m(xp).left = x;
                } else {
                    self.m(xp).right = x;
                }
                self.m(xp).next = x;
                self.m(x).parent = xp;
                self.m(x).prev = xp;
                if xpn != NIL {
                    self.m(xpn).prev = x;
                }
                let root = self.balance_insertion(root, x);
                self.move_root_to_front(root);
                return;
            }
        }
    }

    fn remove_node(&mut self, pos: BlockPos, movable: bool) -> bool {
        if self.table.is_empty() {
            return false;
        }
        let index = self.index_of(spread(pos));
        let Some((node, prev)) = self.find_in_bin(index, pos) else {
            return false;
        };
        if self.tree[index] {
            self.remove_tree_node(node, index, movable);
        } else if prev == NIL {
            self.table[index] = self.n(node).next;
        } else {
            let next = self.n(node).next;
            self.m(prev).next = next;
        }
        if self.table[index] == NIL {
            self.tree[index] = false;
        }
        self.size -= 1;
        true
    }

    /// `TreeNode.removeTreeNode`.
    #[allow(clippy::too_many_lines, reason = "one port of the JDK method")]
    #[allow(clippy::needless_late_init, reason = "kept in the JDK method's shape")]
    fn remove_tree_node(&mut self, this: u32, index: usize, movable: bool) {
        let mut first = self.table[index];
        let mut root = first;
        let succ = self.n(this).next;
        let pred = self.n(this).prev;
        if pred == NIL {
            self.table[index] = succ;
            first = succ;
        } else {
            self.m(pred).next = succ;
        }
        if succ != NIL {
            self.m(succ).prev = pred;
        }
        if first == NIL {
            return;
        }
        if self.n(root).parent != NIL {
            root = self.root_of(root);
        }
        if root == NIL
            || (movable && {
                let rl = self.n(root).left;
                self.n(root).right == NIL || rl == NIL || self.n(rl).left == NIL
            })
        {
            self.tree[index] = false;
            return;
        }
        let p = this;
        let pl = self.n(p).left;
        let pr = self.n(p).right;
        let replacement;
        if pl != NIL && pr != NIL {
            let mut s = pr;
            loop {
                let sl = self.n(s).left;
                if sl == NIL {
                    break;
                }
                s = sl;
            }
            let c = self.n(s).red;
            self.m(s).red = self.n(p).red;
            self.m(p).red = c;
            let sr = self.n(s).right;
            let pp = self.n(p).parent;
            if s == pr {
                self.m(p).parent = s;
                self.m(s).right = p;
            } else {
                let sp = self.n(s).parent;
                self.m(p).parent = sp;
                if sp != NIL {
                    if s == self.n(sp).left {
                        self.m(sp).left = p;
                    } else {
                        self.m(sp).right = p;
                    }
                }
                self.m(s).right = pr;
                if pr != NIL {
                    self.m(pr).parent = s;
                }
            }
            self.m(p).left = NIL;
            self.m(p).right = sr;
            if sr != NIL {
                self.m(sr).parent = p;
            }
            self.m(s).left = pl;
            if pl != NIL {
                self.m(pl).parent = s;
            }
            self.m(s).parent = pp;
            if pp == NIL {
                root = s;
            } else if p == self.n(pp).left {
                self.m(pp).left = s;
            } else {
                self.m(pp).right = s;
            }
            replacement = if sr == NIL { p } else { sr };
        } else if pl != NIL {
            replacement = pl;
        } else if pr != NIL {
            replacement = pr;
        } else {
            replacement = p;
        }
        if replacement != p {
            let pp = self.n(p).parent;
            self.m(replacement).parent = pp;
            if pp == NIL {
                root = replacement;
                self.m(root).red = false;
            } else if p == self.n(pp).left {
                self.m(pp).left = replacement;
            } else {
                self.m(pp).right = replacement;
            }
            self.m(p).left = NIL;
            self.m(p).right = NIL;
            self.m(p).parent = NIL;
        }
        let r = if self.n(p).red {
            root
        } else {
            self.balance_deletion(root, replacement)
        };
        if replacement == p {
            let pp = self.n(p).parent;
            self.m(p).parent = NIL;
            if pp != NIL {
                if p == self.n(pp).left {
                    self.m(pp).left = NIL;
                } else if p == self.n(pp).right {
                    self.m(pp).right = NIL;
                }
            }
        }
        if movable {
            self.move_root_to_front(r);
        }
    }

    fn rotate_left(&mut self, mut root: u32, p: u32) -> u32 {
        if p != NIL {
            let r = self.n(p).right;
            if r != NIL {
                let rl = self.n(r).left;
                self.m(p).right = rl;
                if rl != NIL {
                    self.m(rl).parent = p;
                }
                let pp = self.n(p).parent;
                self.m(r).parent = pp;
                if pp == NIL {
                    root = r;
                    self.m(r).red = false;
                } else if self.n(pp).left == p {
                    self.m(pp).left = r;
                } else {
                    self.m(pp).right = r;
                }
                self.m(r).left = p;
                self.m(p).parent = r;
            }
        }
        root
    }

    fn rotate_right(&mut self, mut root: u32, p: u32) -> u32 {
        if p != NIL {
            let l = self.n(p).left;
            if l != NIL {
                let lr = self.n(l).right;
                self.m(p).left = lr;
                if lr != NIL {
                    self.m(lr).parent = p;
                }
                let pp = self.n(p).parent;
                self.m(l).parent = pp;
                if pp == NIL {
                    root = l;
                    self.m(l).red = false;
                } else if self.n(pp).right == p {
                    self.m(pp).right = l;
                } else {
                    self.m(pp).left = l;
                }
                self.m(l).right = p;
                self.m(p).parent = l;
            }
        }
        root
    }

    fn red(&self, i: u32) -> bool {
        i != NIL && self.n(i).red
    }

    fn parent_of(&self, i: u32) -> u32 {
        if i == NIL { NIL } else { self.n(i).parent }
    }

    fn balance_insertion(&mut self, mut root: u32, mut x: u32) -> u32 {
        self.m(x).red = true;
        loop {
            let mut xp = self.n(x).parent;
            if xp == NIL {
                self.m(x).red = false;
                return x;
            }
            if !self.n(xp).red {
                return root;
            }
            let mut xpp = self.n(xp).parent;
            if xpp == NIL {
                return root;
            }
            let xppl = self.n(xpp).left;
            if xp == xppl {
                let xppr = self.n(xpp).right;
                if self.red(xppr) {
                    self.m(xppr).red = false;
                    self.m(xp).red = false;
                    self.m(xpp).red = true;
                    x = xpp;
                } else {
                    if x == self.n(xp).right {
                        x = xp;
                        root = self.rotate_left(root, x);
                        xp = self.n(x).parent;
                        xpp = self.parent_of(xp);
                    }
                    if xp != NIL {
                        self.m(xp).red = false;
                        if xpp != NIL {
                            self.m(xpp).red = true;
                            root = self.rotate_right(root, xpp);
                        }
                    }
                }
            } else if self.red(xppl) {
                self.m(xppl).red = false;
                self.m(xp).red = false;
                self.m(xpp).red = true;
                x = xpp;
            } else {
                if x == self.n(xp).left {
                    x = xp;
                    root = self.rotate_right(root, x);
                    xp = self.n(x).parent;
                    xpp = self.parent_of(xp);
                }
                if xp != NIL {
                    self.m(xp).red = false;
                    if xpp != NIL {
                        self.m(xpp).red = true;
                        root = self.rotate_left(root, xpp);
                    }
                }
            }
        }
    }

    fn balance_deletion(&mut self, mut root: u32, mut x: u32) -> u32 {
        loop {
            if x == NIL || x == root {
                return root;
            }
            let mut xp = self.n(x).parent;
            if xp == NIL {
                self.m(x).red = false;
                return x;
            }
            if self.n(x).red {
                self.m(x).red = false;
                return root;
            }
            let xpl = self.n(xp).left;
            if xpl == x {
                let mut xpr = self.n(xp).right;
                if self.red(xpr) {
                    self.m(xpr).red = false;
                    self.m(xp).red = true;
                    root = self.rotate_left(root, xp);
                    xp = self.n(x).parent;
                    xpr = if xp == NIL { NIL } else { self.n(xp).right };
                }
                if xpr == NIL {
                    x = xp;
                } else {
                    let sl = self.n(xpr).left;
                    let mut sr = self.n(xpr).right;
                    if !self.red(sr) && !self.red(sl) {
                        self.m(xpr).red = true;
                        x = xp;
                    } else {
                        if !self.red(sr) {
                            if sl != NIL {
                                self.m(sl).red = false;
                            }
                            self.m(xpr).red = true;
                            root = self.rotate_right(root, xpr);
                            xp = self.n(x).parent;
                            xpr = if xp == NIL { NIL } else { self.n(xp).right };
                        }
                        if xpr != NIL {
                            self.m(xpr).red = xp != NIL && self.n(xp).red;
                            sr = self.n(xpr).right;
                            if sr != NIL {
                                self.m(sr).red = false;
                            }
                        }
                        if xp != NIL {
                            self.m(xp).red = false;
                            root = self.rotate_left(root, xp);
                        }
                        x = root;
                    }
                }
            } else {
                let mut xpl = xpl;
                if self.red(xpl) {
                    self.m(xpl).red = false;
                    self.m(xp).red = true;
                    root = self.rotate_right(root, xp);
                    xp = self.n(x).parent;
                    xpl = if xp == NIL { NIL } else { self.n(xp).left };
                }
                if xpl == NIL {
                    x = xp;
                } else {
                    let mut sl = self.n(xpl).left;
                    let sr = self.n(xpl).right;
                    if !self.red(sl) && !self.red(sr) {
                        self.m(xpl).red = true;
                        x = xp;
                    } else {
                        if !self.red(sl) {
                            if sr != NIL {
                                self.m(sr).red = false;
                            }
                            self.m(xpl).red = true;
                            root = self.rotate_left(root, xpl);
                            xp = self.n(x).parent;
                            xpl = if xp == NIL { NIL } else { self.n(xp).left };
                        }
                        if xpl != NIL {
                            self.m(xpl).red = xp != NIL && self.n(xp).red;
                            sl = self.n(xpl).left;
                            if sl != NIL {
                                self.m(sl).red = false;
                            }
                        }
                        if xp != NIL {
                            self.m(xp).red = false;
                            root = self.rotate_right(root, xp);
                        }
                        x = root;
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn iterates_by_bucket_then_insertion() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let mut set = JavaHashSet::new();
        for y in (0..40).rev() {
            assert!(set.insert(BlockPos::new(3, y, -7)));
        }
        assert!(!set.insert(BlockPos::new(3, 5, -7)));
        assert_eq!(set.to_vec().len(), 40);
        let order = set.to_vec();
        let mut sorted = order.clone();
        sorted.sort_by_key(|pos| (spread(*pos).cast_unsigned() as usize) & 63);
        assert_eq!(order, sorted);
        let first = set.pop_first();
        assert_eq!(first, Some(order[0]));
        assert!(!set.contains(order[0]));
        assert_eq!(set.to_vec().len(), 39);
    }

    #[test]
    fn crowded_bins_stay_consistent() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let mut set = JavaHashSet::new();
        let mut all = Vec::new();
        for y in 0..12 {
            for x in -8..8 {
                for z in -8..8 {
                    let pos = BlockPos::new(x, y, z);
                    set.insert(pos);
                    all.push(pos);
                }
            }
        }
        assert_eq!(set.to_vec().len(), all.len());
        while let Some(pos) = set.pop_first() {
            assert!(!set.contains(pos));
        }
        assert!(set.is_empty());
    }
}
