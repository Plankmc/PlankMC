//! `CraftingInput`: a crafting grid trimmed to the bounding box of its non-empty stacks.

use plank_items::ItemStack;

/// A trimmed crafting grid (`CraftingInput.Positioned`): the stacks inside the bounding box
/// and where that box starts in the grid.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CraftingInput {
    /// Width of the box.
    pub width: usize,
    /// Height of the box.
    pub height: usize,
    /// `width × height` stacks, row by row.
    pub items: Vec<ItemStack>,
    /// Number of non-empty stacks.
    pub ingredient_count: usize,
    /// Column of the box in the grid.
    pub left: usize,
    /// Row of the box in the grid.
    pub top: usize,
    /// The scale of the filled map in the grid, when the caller knows it (map extending
    /// reads the map data of the level). `None` means the map data is unknown.
    pub map_scale: Option<i8>,
}

impl CraftingInput {
    /// `CraftingInput.ofPositioned(gridWidth, gridHeight, items)`; an empty grid gives the
    /// empty input (0×0 at 0, 0).
    pub fn of_grid(grid_width: usize, grid_height: usize, grid: &[ItemStack]) -> Self {
        let filled =
            |x: usize, y: usize| grid.get(x + y * grid_width).is_some_and(|s| !s.is_empty());
        let (mut left, mut top) = (usize::MAX, usize::MAX);
        let (mut right, mut bottom) = (0, 0);
        for y in 0..grid_height {
            for x in 0..grid_width {
                if filled(x, y) {
                    left = left.min(x);
                    right = right.max(x);
                    top = top.min(y);
                    bottom = bottom.max(y);
                }
            }
        }
        if left == usize::MAX {
            return Self::default();
        }
        let (width, height) = (right - left + 1, bottom - top + 1);
        let mut items = Vec::with_capacity(width * height);
        for y in top..=bottom {
            for x in left..=right {
                items.push(grid[x + y * grid_width].clone());
            }
        }
        let ingredient_count = items.iter().filter(|s| !s.is_empty()).count();
        Self {
            width,
            height,
            items,
            ingredient_count,
            left,
            top,
            map_scale: None,
        }
    }

    /// Whether no stack is present.
    pub fn is_empty(&self) -> bool {
        self.ingredient_count == 0
    }

    /// The stack at (x, y) of the box (`None` outside it).
    pub fn get(&self, x: usize, y: usize) -> Option<&ItemStack> {
        if x >= self.width || y >= self.height {
            return None;
        }
        self.items.get(x + y * self.width)
    }

    /// The non-empty stacks, row by row.
    pub fn stacks(&self) -> impl Iterator<Item = &ItemStack> {
        self.items.iter().filter(|s| !s.is_empty())
    }
}
