use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

use super::{Cell, Edits, value};
use ui::SharedString;

use crate::{
    table_data_engine::TableDataEngine,
    types::{AnyColumn, DataRow, TableLikeContent},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum FilterEntryState {
    Available {
        is_applied: bool,
    },
    /// Selecting this value would leave zero rows given every other active column's
    /// filter. Still carries `is_applied`: a value can be both currently checked
    /// *and* blocked (another column's filter was applied afterward), and the UI
    /// needs to keep showing it checked so the user can uncheck it.
    Unavailable {
        blocked_by: AnyColumn,
        is_applied: bool,
    },
}

#[derive(Debug, Clone)]
pub struct FilterEntry {
    /// Content to display. None if cell is virtual
    pub content: Option<SharedString>,
    /// List of rows in which this value occurs
    pub rows: Vec<DataRow>,
}

impl FilterEntry {
    pub(crate) fn occurred_times(&self) -> usize {
        self.rows.len()
    }
}

#[derive(Debug, Default, Clone)]
pub(crate) struct FilterStack {
    /// Which cell values are currently allowed for each filtered column
    retention_config: HashMap<AnyColumn, HashSet<Option<SharedString>>>,
}

impl FilterStack {
    pub fn is_empty(&self) -> bool {
        self.retention_config.is_empty()
    }

    pub(super) fn matches(
        &self,
        contents: &TableLikeContent,
        edits: &Edits,
        row: DataRow,
        exclude: Option<AnyColumn>,
    ) -> bool {
        self.retention_config.iter().all(|(&column, allowed)| {
            Some(column) == exclude
                || allowed.contains(&value(contents, edits, Cell::data(row, column)).cloned())
        })
    }
}

impl TableDataEngine {
    pub(crate) fn has_active_filters(&self, col: AnyColumn) -> bool {
        self.filter_stack.retention_config.contains_key(&col)
    }

    /// Marks an entry unavailable if choosing it would leave zero rows, so users
    /// aren't offered filter values that lead to an empty table. Every other
    /// active column's filter counts toward this, regardless of activation
    /// order: `column`'s own filter is excluded (so its own current selection
    /// doesn't block its other values), but a column filtered after `column`
    /// blocks exactly as much as one filtered before it.
    pub(crate) fn get_filters_for_column(
        &self,
        column: AnyColumn,
    ) -> anyhow::Result<Arc<Vec<(FilterEntry, FilterEntryState)>>> {
        anyhow::ensure!(
            column.0 < self.contents.number_of_cols,
            "Invalid filter column"
        );
        let filters = &self.filter_stack.retention_config;
        let active = filters.get(&column);
        let blocking = filters.keys().find(|&&other| other != column).copied();
        // Build only the requested column. An edit never has to re-index the entire grid.
        let mut groups = HashMap::<Option<SharedString>, Vec<DataRow>>::new();
        for row in (0..self.contents.rows.len()).map(DataRow) {
            let content = self.value(Cell::data(row, column)).cloned();
            let group = groups.entry(content).or_default();
            if self
                .filter_stack
                .matches(&self.contents, &self.edits, row, Some(column))
            {
                group.push(row);
            }
        }
        let mut entries = Vec::with_capacity(groups.len());
        for (content, rows) in groups {
            let is_applied = active.is_some_and(|values| values.contains(&content));
            let state = if rows.is_empty() {
                let blocked_by =
                    blocking.ok_or_else(|| anyhow::anyhow!("Missing blocking filter"))?;
                FilterEntryState::Unavailable {
                    blocked_by,
                    is_applied,
                }
            } else {
                FilterEntryState::Available { is_applied }
            };
            entries.push((FilterEntry { content, rows }, state));
        }
        Ok(Arc::new(entries))
    }

    pub(crate) fn clear_filters_for_col(&mut self, col: AnyColumn) {
        self.filter_stack.retention_config.remove(&col);
    }

    /// Toggle a filter value for a column. Returns `true` if the filter was
    /// added, `false` if it was removed.
    pub(crate) fn toggle_filter(
        &mut self,
        column: AnyColumn,
        value: Option<SharedString>,
    ) -> anyhow::Result<bool> {
        let is_currently_applied = self
            .filter_stack
            .retention_config
            .get(&column)
            .is_some_and(|filters| filters.contains(&value));

        if is_currently_applied {
            self.remove_filter(column, value)?;
            Ok(false)
        } else {
            self.apply_filter(column, value);
            Ok(true)
        }
    }

    fn remove_filter(
        &mut self,
        column: AnyColumn,
        value: Option<SharedString>,
    ) -> anyhow::Result<()> {
        let entries = self
            .filter_stack
            .retention_config
            .get_mut(&column)
            .ok_or_else(|| {
                anyhow::anyhow!("Expected {column:?} to be present in active filters")
            })?;

        debug_assert!(
            entries.contains(&value),
            "Expected value to be present in {column:?} active filters"
        );

        if entries.len() == 1 {
            self.filter_stack.retention_config.remove(&column);
        } else {
            entries.remove(&value);
        }
        Ok(())
    }

    fn apply_filter(&mut self, column: AnyColumn, value: Option<SharedString>) {
        self.filter_stack
            .retention_config
            .entry(column)
            .or_default()
            .insert(value);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn small_value() -> impl Strategy<Value = &'static str> {
        prop::sample::select(&["a", "b", "c"])
    }

    /// Generates a small rectangular table (header + data rows) built
    /// from a tiny value alphabet, so duplicate values across rows/columns
    /// are frequent enough to exercise cross-column blocking. Returns the
    /// column count alongside the table text since callers need it to bound
    /// generated column indices.
    fn table_text_strategy() -> impl Strategy<Value = (usize, String)> {
        (2usize..=6, 2usize..=3).prop_flat_map(|(rows, cols)| {
            prop::collection::vec(prop::collection::vec(small_value(), cols), rows).prop_map(
                move |grid| {
                    let header = (0..cols)
                        .map(|c| format!("c{c}"))
                        .collect::<Vec<_>>()
                        .join(",");
                    let mut lines = vec![header];
                    lines.extend(grid.into_iter().map(|row| row.join(",")));
                    (cols, lines.join("\n"))
                },
            )
        })
    }

    fn build_engine(table_text: &str) -> TableDataEngine {
        let mut engine = TableDataEngine::default();
        engine.contents = Arc::new(TableLikeContent::from_str(table_text.to_string()));
        engine
    }

    /// Resolves raw `(column_index, value_index)` pairs (generated modulo
    /// nothing in particular, so out of range in general) into concrete,
    /// deduplicated `(AnyColumn, value)` toggles by reading each column's
    /// entries from an untouched engine and wrapping indices to valid ranges.
    fn resolve_toggles(
        engine: &TableDataEngine,
        cols: usize,
        raw: &[(usize, usize)],
    ) -> Vec<(AnyColumn, Option<SharedString>)> {
        let mut toggles = Vec::new();
        for &(col_idx, value_idx) in raw {
            let column = AnyColumn::new(col_idx % cols);
            let entries = engine.get_filters_for_column(column).unwrap();
            if entries.is_empty() {
                continue;
            }
            let value = entries[value_idx % entries.len()].0.content.clone();
            let pair = (column, value);
            if !toggles.contains(&pair) {
                toggles.push(pair);
            }
        }
        toggles
    }

    /// Per-column `(value, is_available, is_applied)` triples, flattening
    /// `FilterEntryState` for comparison while dropping `blocked_by`: any
    /// other currently active column is an equally valid blocker, so its
    /// *identity* legitimately differs across activation orders, but
    /// availability and applied-ness must not.
    type StateSnapshot = Vec<(AnyColumn, Vec<(Option<SharedString>, bool, bool)>)>;

    fn apply_and_snapshot(
        engine: &mut TableDataEngine,
        cols: usize,
        toggles: &[(AnyColumn, Option<SharedString>)],
    ) -> StateSnapshot {
        for (column, value) in toggles {
            engine.toggle_filter(*column, value.clone()).unwrap();
        }

        (0..cols)
            .map(|col_idx| {
                let column = AnyColumn::new(col_idx);
                let entries = engine.get_filters_for_column(column).unwrap();
                let mut column_snapshot: Vec<(Option<SharedString>, bool, bool)> = entries
                    .iter()
                    .map(|(entry, state)| match *state {
                        FilterEntryState::Available { is_applied } => {
                            (entry.content.clone(), true, is_applied)
                        }
                        FilterEntryState::Unavailable { is_applied, .. } => {
                            (entry.content.clone(), false, is_applied)
                        }
                    })
                    .collect();
                // `all_column_entries` comes from a `HashMap`, so its iteration
                // order isn't stable across engine instances built from the
                // same data; sort so that's not mistaken for a real divergence.
                column_snapshot.sort();
                (column, column_snapshot)
            })
            .collect()
    }

    proptest! {
        #[test]
        fn filter_states_are_order_independent(
            (cols, table_text) in table_text_strategy(),
            raw_toggles in prop::collection::vec((0usize..3, 0usize..3), 0..8),
        ) {
            let toggles = resolve_toggles(&build_engine(&table_text), cols, &raw_toggles);

            let mut forward_engine = build_engine(&table_text);
            let forward = apply_and_snapshot(&mut forward_engine, cols, &toggles);

            let mut reversed = toggles.clone();
            reversed.reverse();
            let mut backward_engine = build_engine(&table_text);
            let backward = apply_and_snapshot(&mut backward_engine, cols, &reversed);

            prop_assert_eq!(forward, backward);
        }
    }
}
