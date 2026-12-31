use super::{Cell, Edits, value};

use crate::types::{AnyColumn, DataRow, TableLikeContent};

#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum SortDirection {
    Asc,
    Desc,
}

/// Config or currently active sorting
#[derive(Debug, Clone, Copy)]
pub struct AppliedSorting {
    /// 0-based column index
    pub col_idx: AnyColumn,
    /// Direction of sorting (asc/desc)
    pub direction: SortDirection,
}

pub(super) fn sort_data_rows(
    contents: &TableLikeContent,
    edits: &Edits,
    rows: &mut [DataRow],
    sorting: AppliedSorting,
) {
    let key = |row| {
        value(contents, edits, Cell::data(row, sorting.col_idx))
            .map(|text| text.as_str())
            .unwrap_or_default()
    };
    rows.sort_by(|&a, &b| match sorting.direction {
        SortDirection::Asc => key(a).cmp(key(b)),
        SortDirection::Desc => key(b).cmp(key(a)),
    });
}
