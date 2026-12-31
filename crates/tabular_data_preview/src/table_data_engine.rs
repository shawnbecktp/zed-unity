use std::{collections::HashMap, sync::Arc};

use ui::SharedString;

use crate::{
    table_data_engine::{
        filtering_by_column::FilterStack,
        sorting_by_column::{AppliedSorting, sort_data_rows},
    },
    types::{AnyColumn, DataRow, DisplayRow, TableCell, TableLikeContent},
};

pub mod filtering_by_column;
pub mod sorting_by_column;

/// Both coordinates refer to the original CSV, including the header as record zero.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct Cell {
    pub record: usize,
    pub column: AnyColumn,
}

impl Cell {
    pub fn data(row: DataRow, column: AnyColumn) -> Self {
        Self {
            record: row.0 + 1,
            column,
        }
    }

    pub fn original(self, contents: &TableLikeContent) -> Option<&TableCell> {
        let row = if self.record == 0 {
            &contents.headers
        } else {
            contents.rows.get(self.record - 1)?
        };
        row.get(self.column)
    }
}

pub(crate) type Edits = HashMap<Cell, SharedString>;

pub(crate) fn value<'a>(
    contents: &'a TableLikeContent,
    edits: &'a Edits,
    cell: Cell,
) -> Option<&'a SharedString> {
    edits
        .get(&cell)
        .or_else(|| cell.original(contents)?.display_value())
}

#[derive(Default)]
pub(crate) struct TableDataEngine {
    pub filter_stack: FilterStack,
    pub applied_sorting: Option<AppliedSorting>,
    d2d_mapping: DisplayToDataMapping,
    pub contents: Arc<TableLikeContent>,
    pub edits: Arc<Edits>,
}

impl TableDataEngine {
    pub(crate) fn set_contents(&mut self, contents: TableLikeContent) {
        if self
            .contents
            .headers
            .as_slice()
            .iter()
            .map(TableCell::display_value)
            .ne(contents
                .headers
                .as_slice()
                .iter()
                .map(TableCell::display_value))
        {
            self.filter_stack = FilterStack::default();
            self.applied_sorting = None;
        }
        self.contents = Arc::new(contents);
        self.edits = Arc::default();
        self.d2d_mapping = DisplayToDataMapping::default();
    }

    pub fn value(&self, cell: Cell) -> Option<&SharedString> {
        value(&self.contents, &self.edits, cell)
    }

    pub(crate) fn d2d_mapping(&self) -> &DisplayToDataMapping {
        &self.d2d_mapping
    }

    pub(crate) fn set_d2d_mapping(&mut self, mapping: DisplayToDataMapping) {
        self.d2d_mapping = mapping;
    }
}

#[derive(Debug, Default)]
pub struct DisplayToDataMapping {
    row_count: usize,
    // No per-row allocation for the common unsorted, unfiltered case.
    transformed: Option<(Vec<DataRow>, Vec<Option<DisplayRow>>)>,
}

impl DisplayToDataMapping {
    pub(crate) fn compute(
        contents: &TableLikeContent,
        edits: &Edits,
        filter_stack: &FilterStack,
        sorting: Option<AppliedSorting>,
    ) -> Self {
        let row_count = contents.rows.len();
        if sorting.is_none() && filter_stack.is_empty() {
            return Self {
                row_count,
                transformed: None,
            };
        }
        let mut rows: Vec<_> = (0..row_count)
            .map(DataRow)
            .filter(|&row| filter_stack.matches(contents, edits, row, None))
            .collect();
        if let Some(sorting) = sorting {
            sort_data_rows(contents, edits, &mut rows, sorting);
        }
        Self::from_rows(row_count, rows)
    }

    pub(crate) fn from_rows(row_count: usize, rows: Vec<DataRow>) -> Self {
        let mut reverse = vec![None; row_count];
        for (index, row) in rows.iter().enumerate() {
            if let Some(slot) = reverse.get_mut(row.0) {
                *slot = Some(DisplayRow(index));
            }
        }
        Self {
            row_count,
            transformed: Some((rows, reverse)),
        }
    }

    pub fn get_data_row(&self, display_row: DisplayRow) -> Option<DataRow> {
        match &self.transformed {
            Some((rows, _)) => rows.get(display_row.0).copied(),
            None => (display_row.0 < self.row_count).then_some(DataRow(display_row.0)),
        }
    }

    pub fn get_display_row(&self, data_row: DataRow) -> Option<DisplayRow> {
        match &self.transformed {
            Some((_, reverse)) => reverse.get(data_row.0).copied().flatten(),
            None => (data_row.0 < self.row_count).then_some(DisplayRow(data_row.0)),
        }
    }

    pub fn visible_row_count(&self) -> usize {
        self.transformed
            .as_ref()
            .map_or(self.row_count, |(rows, _)| rows.len())
    }
}
