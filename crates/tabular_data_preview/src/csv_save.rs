use std::{ops::Range, sync::Arc};

use anyhow::{Context as _, Result, ensure};
use editor::{Editor, MultiBufferOffset};
use gpui::{App, AppContext, Context, Entity, Task, Window};
use project::{Project, ProjectPath};
use text::BufferSnapshot;
use workspace::{Item, item::SaveOptions};

use crate::{
    TableView, TabularDataPreviewPane,
    table_data_engine::{Cell, Edits},
    types::{AnyColumn, TableCell, TableLikeContent},
};

fn encode(value: &str) -> String {
    if value.trim().is_empty() || value.contains([',', '"', '\r', '\n']) {
        format!("\"{}\"", value.replace('"', "\"\""))
    } else {
        value.to_owned()
    }
}

type Replacements = Vec<(Range<usize>, String)>;

struct SavePlan {
    contents: Arc<TableLikeContent>,
    base: BufferSnapshot,
    current: BufferSnapshot,
    order: Vec<AnyColumn>,
    previous_order: Vec<AnyColumn>,
    edits: Arc<Edits>,
    previous_edits: Arc<Edits>,
}

impl SavePlan {
    fn capture(table: &mut TableView, cx: &mut Context<TableView>) -> Result<Self> {
        table.finish_edit(true, cx);
        let sheet = table.sheet.as_mut().context("CSV is still loading")?;
        ensure!(
            !sheet.stale,
            "CSV source changed. Review the source before saving the spreadsheet."
        );
        ensure!(!sheet.saving, "The spreadsheet is already saving");
        ensure!(!sheet.read_only, "CSV is read-only");
        sheet.saving = true;
        cx.notify();
        Ok(Self {
            contents: table.engine.contents.clone(),
            base: sheet.base.clone(),
            current: sheet.current.clone(),
            order: sheet.order.clone(),
            previous_order: sheet.saved_order.clone(),
            edits: table.engine.edits.clone(),
            previous_edits: sheet.saved_edits.clone(),
        })
    }

    // Only records with a changed line count need a new offset. Keeping a
    // prefix sum avoids rebuilding the entire gutter for one multiline edit.
    fn line_offsets(&self) -> Vec<(usize, isize)> {
        let mut shifts = std::collections::BTreeMap::new();
        for (&cell, value) in self.edits.iter() {
            let old = cell
                .original(&self.contents)
                .and_then(TableCell::display_value)
                .map(|text| text.as_str())
                .unwrap_or_default();
            let delta = value.matches('\n').count() as isize - old.matches('\n').count() as isize;
            if delta != 0 {
                *shifts.entry(cell.record).or_insert(0isize) += delta;
            }
        }
        let mut offset = 0;
        shifts
            .into_iter()
            .map(|(record, delta)| {
                offset += delta;
                (record, offset)
            })
            .collect()
    }

    fn replacements(&self) -> Result<Replacements> {
        if self.order == self.previous_order && self.edits == self.previous_edits {
            return Ok(Vec::new());
        }
        if self.order == self.previous_order
            && let Some(edits) = self.sparse_edits()
        {
            return Ok(edits);
        }
        Ok(vec![(0..self.current.len(), self.reordered_csv()?)])
    }

    // Previous edits shift the original spans. Accumulate that delta in source
    // order so a cell-only save touches just changed fields, even after undo.
    fn sparse_edits(&self) -> Option<Replacements> {
        let mut cells: Vec<_> = self
            .edits
            .keys()
            .chain(self.previous_edits.keys())
            .copied()
            .collect();
        let mut display = vec![0; self.order.len()];
        for (index, &column) in self.order.iter().enumerate() {
            *display.get_mut(column.0)? = index;
        }
        cells.sort_unstable_by_key(|cell| (cell.record, display.get(cell.column.0).copied()));
        cells.dedup();
        let mut delta = 0isize;
        let mut changes = Vec::new();
        for cell in cells {
            let TableCell::Real { position, .. } = cell.original(&self.contents)? else {
                return None;
            };
            let old = self.previous_edits.get(&cell);
            let new = self.edits.get(&cell);
            // A permutation preserves record length in rectangular files, but
            // the field can have a different byte offset within its record.
            let first = Cell {
                record: cell.record,
                column: AnyColumn(0),
            };
            let TableCell::Real {
                position: initial, ..
            } = first.original(&self.contents)?
            else {
                return None;
            };
            let mut start = initial.start.checked_add_signed(delta)?;
            for &column in self
                .order
                .iter()
                .take_while(|&&column| column != cell.column)
            {
                let TableCell::Real { position, .. } =
                    (Cell { column, ..cell }).original(&self.contents)?
                else {
                    return None;
                };
                start += position.len() + 1;
            }
            let len = old.map_or_else(|| position.len(), |value| encode(value).len());
            if old != new {
                let text = new.map_or_else(
                    || {
                        self.base
                            .text_for_range(position.clone())
                            .collect::<String>()
                    },
                    |value| encode(value),
                );
                changes.push((start..start + len, text));
            }
            delta += len as isize - position.len() as isize;
        }
        // A previous reorder may have filled missing fields in ragged
        // records. In that case recompute from the original spans.
        (self.base.len().checked_add_signed(delta)? == self.current.len()).then_some(changes)
    }

    fn reordered_csv(&self) -> Result<String> {
        let original = self.base.text();
        let mut output = String::with_capacity(original.len());
        let mut cursor = 0;
        let reordered = self
            .order
            .iter()
            .enumerate()
            .any(|(index, column)| index != column.0);
        // Work in physical record order, never the sorted or filtered display order.
        for (record, row) in std::iter::once(&self.contents.headers)
            .chain(&self.contents.rows)
            .enumerate()
        {
            let mut spans = row.as_slice().iter().filter_map(|field| match field {
                TableCell::Real { position, .. } => Some(position),
                _ => None,
            });
            let first = spans.next().context("Missing CSV record")?;
            output.push_str(
                original
                    .get(cursor..first.start)
                    .context("Invalid CSV record boundary")?,
            );
            cursor = spans.next_back().unwrap_or(first).end;
            let mut end = output.len();
            for (index, &column) in self.order.iter().enumerate() {
                if index > 0 {
                    output.push(',');
                }
                if let Some(value) = self.edits.get(&Cell { record, column }) {
                    output.push_str(&encode(value));
                } else if let Some(TableCell::Real { position, .. }) = row.get(column) {
                    output.push_str(
                        original
                            .get(position.clone())
                            .context("Invalid CSV field boundary")?,
                    );
                } else if !reordered {
                    continue;
                }
                end = output.len();
            }
            // Leave short records short unless a column was moved or filled.
            output.truncate(end);
        }
        output.push_str(original.get(cursor..).context("Invalid CSV end")?);
        Ok(output)
    }
}

pub(crate) fn snapshot(editor: &Entity<Editor>, cx: &App) -> Option<BufferSnapshot> {
    Some(
        editor
            .read(cx)
            .buffer()
            .read(cx)
            .as_singleton()?
            .read(cx)
            .text_snapshot(),
    )
}

pub(crate) fn same_version(a: &BufferSnapshot, b: &BufferSnapshot) -> bool {
    a.remote_id() == b.remote_id() && a.version() == b.version()
}

impl TabularDataPreviewPane {
    pub(crate) fn save_csv(
        &mut self,
        options: SaveOptions,
        project: Entity<Project>,
        path: Option<ProjectPath>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Task<Result<()>> {
        let editor = self.editor_state().editor.clone();
        if options.autosave && self.table.read(cx).is_editing() {
            return Task::ready(Ok(()));
        }
        let plan = match self.table.update(cx, |table, cx| {
            if table.is_editing() && table.focus_handle.contains_focused(window, cx) {
                table.focus_handle.focus(window, cx);
            }
            SavePlan::capture(table, cx)
        }) {
            Ok(plan) => plan,
            Err(error) => return Task::ready(Err(error)),
        };
        let expected = plan.current.clone();
        let task = cx.background_spawn(async move { (plan.replacements(), plan.line_offsets()) });
        cx.spawn_in(window, async move |this, cx| {
            let result = async {
                let (replacements, line_offsets) = task.await;
                let replacements = replacements?;
                let save = this.update_in(cx, |view, window, cx| {
                    let current = snapshot(&editor, cx).context("Missing CSV source")?;
                    ensure!(
                        same_version(&expected, &current),
                        "CSV changed while saving. Spreadsheet edits were kept."
                    );
                    ensure!(!editor.read(cx).read_only(cx), "CSV is read-only");
                    if !replacements.is_empty() {
                        editor.update(cx, |editor, cx| {
                            editor.finalize_last_transaction(cx);
                            editor.transact(window, cx, |editor, _, cx| {
                                editor.edit(
                                    replacements.into_iter().map(|(range, text)| {
                                        (
                                            MultiBufferOffset(range.start)
                                                ..MultiBufferOffset(range.end),
                                            text,
                                        )
                                    }),
                                    cx,
                                )
                            });
                            editor.finalize_last_transaction(cx);
                        });
                    }
                    let updated = snapshot(&editor, cx).context("Missing CSV source")?;
                    view.table.update(cx, |table, _| {
                        if let Some(sheet) = &mut table.sheet {
                            sheet.record_write(table.engine.edits.clone(), updated, line_offsets);
                        }
                    });
                    Ok::<_, anyhow::Error>(editor.update(cx, |editor, cx| {
                        if let Some(path) = path {
                            editor.save_as(project, path, window, cx)
                        } else {
                            // Text formatters can strip meaningful trailing CSV whitespace.
                            editor.save(
                                SaveOptions {
                                    format: false,
                                    ..options
                                },
                                project,
                                window,
                                cx,
                            )
                        }
                    }))
                })??;
                save.await
            }
            .await;
            this.update(cx, |view, cx| {
                view.table.update(cx, |table, cx| {
                    if let Some(sheet) = &mut table.sheet {
                        sheet.saving = false;
                        if result.is_ok() {
                            sheet.pending_write = false;
                        }
                        cx.notify();
                    }
                });
                view.source_changed(cx);
            })?;
            result
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        parser::from_buffer_with_delimiter,
        table_data_engine::{DisplayToDataMapping, filtering_by_column::FilterStack},
        types::{DataRow, DisplayRow},
    };
    use text::{Buffer, BufferId, ReplicaId};

    fn plan(input: &str) -> Result<SavePlan> {
        let buffer = Buffer::new(
            ReplicaId::LOCAL,
            BufferId::new(1).context("test buffer")?,
            input,
        );
        let base = buffer.snapshot().clone();
        let contents = Arc::new(from_buffer_with_delimiter(&base, ','));
        let order: Vec<_> = (0..contents.number_of_cols).map(AnyColumn).collect();
        Ok(SavePlan {
            contents,
            current: base.clone(),
            base,
            previous_order: order.clone(),
            order,
            edits: Arc::default(),
            previous_edits: Arc::default(),
        })
    }

    #[test]
    fn preserves_raw_csv_spelling_and_record_boundaries() -> Result<()> {
        let mut save =
            plan("\u{feff}\"hi\",b,c\n\n\"\",,é\n1,\"hello\nworld\"\n,,\n\"a\"\"b\",end,")?;
        save.order.rotate_left(1);
        assert_eq!(
            save.reordered_csv()?,
            "\u{feff}b,c,\"hi\"\n\n,é,\"\"\n\"hello\nworld\",,1\n,,\nend,,\"a\"\"b\""
        );
        save.order.rotate_right(1);
        Arc::make_mut(&mut save.edits).insert(
            Cell {
                record: 2,
                column: AnyColumn(2),
            },
            "a,b".into(),
        );
        assert_eq!(
            save.reordered_csv()?,
            "\u{feff}\"hi\",b,c\n\n\"\",,é\n1,\"hello\nworld\",\"a,b\"\n,,\n\"a\"\"b\",end,"
        );
        Ok(())
    }

    #[test]
    fn edits_empty_and_utf8_fields_without_touching_other_text() -> Result<()> {
        let mut save = plan("a,b,c\n\"\",,é")?;
        for (idx, value) in ["x", "y", "z"].into_iter().enumerate() {
            Arc::make_mut(&mut save.edits).insert(
                Cell {
                    record: 1,
                    column: AnyColumn(idx),
                },
                value.into(),
            );
        }
        assert_eq!(
            save.replacements()?,
            vec![(6..8, "x".into()), (9..9, "y".into()), (10..12, "z".into())]
        );
        Ok(())
    }

    #[test]
    fn edits_after_saved_move_only_patch_the_changed_cell() -> Result<()> {
        let mut save = plan("first,b,c\nAlice,2,three\n")?;
        save.order.rotate_left(1);
        save.previous_order.clone_from(&save.order);
        save.current = plan("b,c,first\n2,three,Alice\n")?.base;
        Arc::make_mut(&mut save.edits).insert(
            Cell {
                record: 1,
                column: AnyColumn(0),
            },
            "Anne".into(),
        );
        assert_eq!(save.replacements()?, vec![(18..23, "Anne".into())]);
        Ok(())
    }

    #[test]
    #[ignore = "manual large CSV benchmark"]
    fn benchmark_spreadsheet() -> Result<()> {
        use std::{hint::black_box, time::Instant};
        for rows in [10_000, 100_000, 1_000_000] {
            let input = format!(
                "id,name,team,score\n{}",
                "42,\"Lee, Sam\",Blue,9\n".repeat(rows)
            );
            let start = Instant::now();
            let mut save = plan(&input)?;
            let mapping = DisplayToDataMapping::compute(
                &save.contents,
                &save.edits,
                &FilterStack::default(),
                None,
            );
            assert_eq!(mapping.visible_row_count(), rows);
            let parse = start.elapsed();
            let start = Instant::now();
            for index in 0..10_000 {
                let row = DataRow((index * 997) % rows);
                assert_eq!(mapping.get_display_row(row), Some(DisplayRow(row.0)));
                let first = save.order.remove(0);
                save.order.push(first);
                black_box(&save.order);
            }
            let moves = start.elapsed();
            let start = Instant::now();
            Arc::make_mut(&mut save.edits)
                .insert(Cell::data(DataRow(rows - 1), AnyColumn(3)), "456".into());
            assert_eq!(save.replacements()?.len(), 1);
            let patch = start.elapsed();
            save.order.rotate_left(1);
            let start = Instant::now();
            let reordered = save.reordered_csv()?;
            let rewrite = start.elapsed();
            assert!(reordered.ends_with("\"Lee, Sam\",Blue,456,42\n"));
            eprintln!(
                "{rows} rows: load {parse:?}, 10k row lookups and column moves {moves:?}, prepare one field {patch:?}, serialize reorder {rewrite:?}"
            );
        }
        Ok(())
    }
}
