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
    pub fn of_grid(columns: usize, rows: usize, cells: &[ItemStack]) -> Self {
        let occupied = |column: usize, row: usize| {
            cells
                .get(column + row * columns)
                .is_some_and(|stack| !stack.is_empty())
        };
        let (mut first_column, mut first_row) = (usize::MAX, usize::MAX);
        let (mut last_column, mut last_row) = (0, 0);
        for row in 0..rows {
            for column in 0..columns {
                if occupied(column, row) {
                    first_column = first_column.min(column);
                    last_column = last_column.max(column);
                    first_row = first_row.min(row);
                    last_row = last_row.max(row);
                }
            }
        }
        if first_column == usize::MAX {
            return Self::default();
        }
        let (box_width, box_height) = (last_column - first_column + 1, last_row - first_row + 1);
        let mut trimmed = Vec::with_capacity(box_width * box_height);
        for row in first_row..=last_row {
            for column in first_column..=last_column {
                trimmed.push(cells[column + row * columns].clone());
            }
        }
        let filled_count = trimmed.iter().filter(|stack| !stack.is_empty()).count();
        Self {
            width: box_width,
            height: box_height,
            items: trimmed,
            ingredient_count: filled_count,
            left: first_column,
            top: first_row,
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
