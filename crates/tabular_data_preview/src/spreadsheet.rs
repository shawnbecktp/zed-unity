use std::sync::Arc;

use editor::{Editor, EditorEvent, actions::SelectAll};
use gpui::{AppContext, Entity, Focusable, Subscription};
use text::BufferSnapshot;
use ui::{SharedString, prelude::*};

use crate::{
    CellSelection, NavigationDirection, TableView,
    table_data_engine::{Cell, Edits},
    types::{AnyColumn, DataCellId, DisplayRow, LineNumber},
};

pub(crate) struct SheetEdited;
impl gpui::EventEmitter<SheetEdited> for TableView {}

struct CellEditor {
    cell: Cell,
    input: Entity<Editor>,
    modified: bool,
    _subscriptions: [Subscription; 2],
}

#[derive(Clone)]
enum Change {
    Value {
        cell: Cell,
        before: SharedString,
        after: SharedString,
    },
    Move {
        from: usize,
        to: usize,
    },
}

pub(crate) struct Spreadsheet {
    // Spans and cell IDs always refer to this immutable parse, even after Save.
    // Keeping the last write separately allows undo across saves.
    pub base: BufferSnapshot,
    pub current: BufferSnapshot,
    pub order: Vec<AnyColumn>,
    pub saved_order: Vec<AnyColumn>,
    pub saved_edits: Arc<Edits>,
    pub saving: bool,
    pub read_only: bool,
    pub stale: bool,
    pub pending_write: bool,
    pub line_offsets: Vec<(usize, isize)>,
    changed: bool,
    active: Option<CellEditor>,
    undo: Vec<Change>,
    redo: Vec<Change>,
}

impl Spreadsheet {
    pub fn new(snapshot: BufferSnapshot, columns: usize, read_only: bool) -> Self {
        let order: Vec<_> = (0..columns).map(AnyColumn).collect();
        Self {
            current: snapshot.clone(),
            base: snapshot,
            saved_order: order.clone(),
            order,
            saved_edits: Arc::default(),
            saving: false,
            read_only,
            stale: false,
            pending_write: false,
            line_offsets: Vec::new(),
            changed: false,
            active: None,
            undo: Vec::new(),
            redo: Vec::new(),
        }
    }

    pub fn is_dirty(&self) -> bool {
        self.changed
            || self.pending_write
            || self.active.as_ref().is_some_and(|input| input.modified)
    }

    pub fn source_lines(&self, record: usize, line: LineNumber) -> LineNumber {
        let shift = |index| {
            let count = self.line_offsets.partition_point(|&(row, _)| row <= index);
            count
                .checked_sub(1)
                .and_then(|i| self.line_offsets.get(i))
                .map_or(0, |&(_, offset)| offset)
        };
        let (start, end) = match line {
            LineNumber::Line(n) => (n, n),
            LineNumber::LineRange(start, end) => (start, end),
        };
        let start = start.saturating_add_signed(shift(record.saturating_sub(1)));
        let end = end.saturating_add_signed(shift(record));
        if start == end {
            LineNumber::Line(start)
        } else {
            LineNumber::LineRange(start, end)
        }
    }

    pub fn record_write(
        &mut self,
        edits: Arc<Edits>,
        snapshot: BufferSnapshot,
        line_offsets: Vec<(usize, isize)>,
    ) {
        self.current = snapshot;
        self.line_offsets = line_offsets;
        self.saved_order.clone_from(&self.order);
        self.saved_edits = edits;
        self.pending_write = true;
        self.changed = false;
    }

    pub fn editable(&self) -> bool {
        !self.saving && !self.read_only && !self.stale
    }

    pub fn editor(&self, cell: Cell) -> Option<Entity<Editor>> {
        self.active
            .as_ref()
            .filter(|active| active.cell == cell)
            .map(|active| active.input.clone())
    }

    fn display_column(&self, column: AnyColumn) -> Option<usize> {
        self.order.iter().position(|&value| value == column)
    }
}

impl TableView {
    pub(crate) fn is_editing(&self) -> bool {
        self.sheet.as_ref().is_some_and(|s| s.active.is_some())
    }

    pub(crate) fn source_column(&self, display: usize) -> AnyColumn {
        self.sheet
            .as_ref()
            .and_then(|sheet| sheet.order.get(display).copied())
            .unwrap_or(AnyColumn(display))
    }

    pub(crate) fn display_column(&self, source: AnyColumn) -> usize {
        self.sheet
            .as_ref()
            .and_then(|sheet| sheet.display_column(source))
            .unwrap_or(source.0)
    }

    pub(crate) fn click_cell(
        &mut self,
        cell: Cell,
        double: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.finish_edit(true, cx);
        self.focus_handle.focus(window, cx);
        if let Some(row) = cell.record.checked_sub(1) {
            self.selection = Some(CellSelection::single_cell(DataCellId::new(
                row,
                cell.column,
            )));
        }
        if double {
            self.begin_edit(cell, window, cx);
        }
        cx.notify();
    }

    pub(crate) fn edit_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(selection) = self.selection {
            let focus = selection.focus;
            if self
                .engine
                .d2d_mapping()
                .get_display_row(focus.row)
                .is_some()
            {
                self.begin_edit(Cell::data(focus.row, focus.col), window, cx);
            }
        }
    }

    pub(crate) fn begin_edit(&mut self, cell: Cell, window: &mut Window, cx: &mut Context<Self>) {
        let Some(sheet) = self.sheet.as_mut() else {
            return;
        };
        if !sheet.editable()
            || sheet.active.is_some()
            || cell.original(&self.engine.contents).is_none()
        {
            return;
        }
        let value = self.engine.value(cell).cloned().unwrap_or_default();
        let input = cx.new(|cx| {
            let mut editor = Editor::auto_height(1, 4, window, cx);
            editor.set_use_modal_editing(false);
            editor.set_text(value.as_str(), window, cx);
            editor.finalize_last_transaction(cx);
            editor.select_all(&SelectAll, window, cx);
            editor
        });
        let edit = cx.subscribe(&input, |view, input, event, cx| {
            if matches!(
                event,
                EditorEvent::Edited { .. } | EditorEvent::BufferEdited
            ) && let Some(active) = view.sheet.as_mut().and_then(|sheet| sheet.active.as_mut())
                && active.input == input
            {
                active.modified = input.read(cx).text(cx)
                    != view
                        .engine
                        .value(active.cell)
                        .map(|s| s.as_str())
                        .unwrap_or_default();
                cx.notify();
            }
        });
        let focus = input.focus_handle(cx);
        let blur = cx.on_blur(&focus, window, |view, _, cx| view.finish_edit(true, cx));
        sheet.active = Some(CellEditor {
            cell,
            input,
            modified: false,
            _subscriptions: [edit, blur],
        });
        focus.focus(window, cx);
        cx.notify();
    }

    pub(crate) fn finish_edit(&mut self, commit: bool, cx: &mut Context<Self>) {
        let Some(active) = self.sheet.as_mut().and_then(|s| s.active.take()) else {
            return;
        };
        if commit {
            let cell = active.cell;
            let before = self.engine.value(cell).cloned().unwrap_or_default();
            let after = SharedString::from(active.input.read(cx).text(cx));
            if before != after {
                self.record(
                    Change::Value {
                        cell,
                        before,
                        after,
                    },
                    cx,
                );
            }
        }
        cx.notify();
    }

    pub(crate) fn end_input(&mut self, commit: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.finish_edit(commit, cx);
        self.focus_handle.focus(window, cx);
    }

    pub(crate) fn tab_cell(
        &mut self,
        backwards: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let active = self
            .sheet
            .as_ref()
            .and_then(|s| s.active.as_ref())
            .map(|a| a.cell);
        self.end_input(true, window, cx);
        let Some(sheet) = self.sheet.as_ref() else {
            return;
        };
        let width = sheet.order.len();
        if width == 0 {
            return;
        }
        let (row, column) = if let Some(cell) = active.filter(|c| c.record == 0) {
            let column = self.display_column(cell.column);
            if backwards || column + 1 < width {
                let column = if backwards {
                    column.saturating_sub(1)
                } else {
                    column + 1
                };
                self.scroll_to_reveal_column(column, window, cx);
                self.begin_edit(
                    Cell {
                        record: 0,
                        column: self.source_column(column),
                    },
                    window,
                    cx,
                );
                return;
            }
            (0, 0)
        } else if let Some(selection) = self.selection {
            let Some(row) = self
                .engine
                .d2d_mapping()
                .get_display_row(selection.focus.row)
            else {
                return;
            };
            let index = row.0 * width + self.display_column(selection.focus.col);
            let next = if backwards {
                index.saturating_sub(1)
            } else {
                index + 1
            };
            (next / width, next % width)
        } else {
            (0, 0)
        };
        let Some(data_row) = self.engine.d2d_mapping().get_data_row(DisplayRow(row)) else {
            return;
        };
        self.selection = Some(CellSelection::single_cell(DataCellId::new(
            data_row,
            self.source_column(column),
        )));
        self.scroll_to_reveal_row(row, NavigationDirection::Right);
        self.scroll_to_reveal_column(column, window, cx);
        if active.is_some() {
            self.edit_selected(window, cx);
        }
        cx.notify();
    }

    pub(crate) fn move_column(
        &mut self,
        source: AnyColumn,
        target: AnyColumn,
        cx: &mut Context<Self>,
    ) {
        self.finish_edit(true, cx);
        let Some(sheet) = self.sheet.as_ref().filter(|s| s.editable()) else {
            return;
        };
        if let (Some(from), Some(to)) = (sheet.display_column(source), sheet.display_column(target))
            && from != to
        {
            self.record(Change::Move { from, to }, cx);
        }
    }

    fn record(&mut self, change: Change, cx: &mut Context<Self>) {
        if let Some(sheet) = &mut self.sheet {
            sheet.redo.clear();
            sheet.undo.push(change.clone());
            self.apply_change(change, false, cx);
        }
    }

    pub(crate) fn history(&mut self, undo: bool, cx: &mut Context<Self>) {
        let Some(sheet) = self.sheet.as_mut().filter(|s| !s.saving && !s.read_only) else {
            return;
        };
        let (from, to) = if undo {
            (&mut sheet.undo, &mut sheet.redo)
        } else {
            (&mut sheet.redo, &mut sheet.undo)
        };
        if let Some(change) = from.pop() {
            to.push(change.clone());
            self.apply_change(change, undo, cx);
        }
    }

    fn apply_change(&mut self, change: Change, undo: bool, cx: &mut Context<Self>) {
        let Some(sheet) = &mut self.sheet else { return };
        let mut refresh = false;
        match change {
            Change::Value {
                cell,
                before,
                after,
            } => {
                let value = if undo { before } else { after };
                let edits = Arc::make_mut(&mut self.engine.edits);
                if cell
                    .original(&self.engine.contents)
                    .and_then(|c| c.display_value())
                    .map(|v| v.as_str())
                    .unwrap_or_default()
                    == value.as_str()
                {
                    edits.remove(&cell);
                } else {
                    edits.insert(cell, value);
                }
                refresh = cell.record > 0
                    && (self.engine.has_active_filters(cell.column)
                        || self
                            .engine
                            .applied_sorting
                            .is_some_and(|sort| sort.col_idx == cell.column));
            }
            Change::Move { from, to } => {
                let (from, to) = if undo { (to, from) } else { (from, to) };
                let column = sheet.order.remove(from);
                sheet.order.insert(to, column);
                self.column_widths.update(cx, |widths, cx| {
                    widths.move_column(from + 1, to + 1);
                    cx.notify();
                });
            }
        }
        sheet.changed = sheet.order != sheet.saved_order || self.engine.edits != sheet.saved_edits;
        if refresh {
            self.apply_filter_sort(cx);
        }
        cx.emit(SheetEdited);
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        CancelEdit, EditCell, NextCell, OpenPreview, TabularDataPreviewPane,
        table_data_engine::sorting_by_column::{AppliedSorting, SortDirection},
    };
    use editor::actions::{Cancel, Newline, Redo, Tab, Undo};
    use gpui::{
        KeyBinding, Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, TestAppContext,
        VisualTestContext,
    };
    use project::{FakeFs, Fs, Project};
    use serde_json::json;
    use std::path::Path;
    use util::path;
    use workspace::{Item, MultiWorkspace, Workspace, pane::SaveIntent};

    async fn setup(
        cx: &mut TestAppContext,
    ) -> (
        Entity<Workspace>,
        Entity<TabularDataPreviewPane>,
        Arc<FakeFs>,
        &mut VisualTestContext,
    ) {
        cx.update(|cx| {
            workspace::AppState::test(cx);
            editor::init(cx);
            crate::init(cx);
            cx.bind_keys([
                KeyBinding::new("cmd-s", workspace::Save { save_intent: None }, None),
                KeyBinding::new("enter", Newline, Some("Editor")),
                KeyBinding::new("tab", Tab, Some("Editor")),
                KeyBinding::new("escape", Cancel, Some("Editor")),
                KeyBinding::new("enter", EditCell, Some("Spreadsheet")),
                KeyBinding::new("tab", NextCell, Some("Spreadsheet")),
                KeyBinding::new("escape", CancelEdit, Some("Spreadsheet")),
                KeyBinding::new("cmd-z", Undo, Some("Spreadsheet")),
                KeyBinding::new("cmd-shift-z", Redo, Some("Spreadsheet")),
            ]);
        });
        let fs = FakeFs::new(cx.executor());
        fs.insert_tree(
            path!("/project"),
            json!({"people.csv":"name,id,team\n\"Lee, Sam\",7,A\nAda,3,B\n"}),
        )
        .await;
        let project = Project::test(fs.clone(), [Path::new(path!("/project"))], cx).await;
        let (root, cx) =
            cx.add_window_view(|window, cx| MultiWorkspace::test_new(project, window, cx));
        let workspace = root.read_with(cx, |root, _| root.workspace().clone());
        workspace
            .update_in(cx, |workspace, window, cx| {
                workspace.open_abs_path(
                    path!("/project/people.csv").into(),
                    Default::default(),
                    window,
                    cx,
                )
            })
            .await
            .expect("source");
        cx.run_until_parked();
        cx.dispatch_action(OpenPreview);
        cx.run_until_parked();
        let sheet = workspace
            .read_with(cx, |workspace, cx| {
                workspace.active_item_as::<TabularDataPreviewPane>(cx)
            })
            .expect("spreadsheet");
        (workspace, sheet, fs, cx)
    }

    fn double_click(cx: &mut VisualTestContext, selector: &'static str) {
        let position = cx.debug_bounds(selector).expect("click target").center();
        cx.simulate_event(MouseDownEvent {
            position,
            button: MouseButton::Left,
            modifiers: Modifiers::default(),
            click_count: 2,
            first_mouse: false,
        });
        cx.simulate_event(MouseUpEvent {
            position,
            button: MouseButton::Left,
            modifiers: Modifiers::default(),
            click_count: 2,
        });
        cx.run_until_parked();
    }

    #[gpui::test]
    async fn inline_edit_drag_undo_save_and_close(cx: &mut TestAppContext) {
        let (workspace, sheet, fs, cx) = setup(cx).await;
        let table = sheet.read_with(cx, |sheet, _| sheet.table.clone());
        let dirty = |cx: &VisualTestContext| sheet.read_with(cx, |sheet, cx| sheet.is_dirty(cx));
        double_click(cx, "sheet-cell-0-0");
        assert!(table.read_with(cx, |table, _| table.is_editing()));
        cx.simulate_input("Grace");
        assert!(dirty(cx));
        cx.simulate_keystrokes("tab");
        assert_eq!(
            table.read_with(cx, |table, _| table
                .engine
                .value(Cell::data(crate::types::DataRow(0), AnyColumn(0)))
                .cloned()),
            Some("Grace".into())
        );
        cx.simulate_input("20");
        cx.simulate_keystrokes("escape");
        assert!(!table.read_with(cx, |table, _| table.is_editing()));
        cx.simulate_keystrokes("cmd-z");
        assert!(!dirty(cx));
        cx.simulate_keystrokes("cmd-shift-z");
        assert!(dirty(cx));
        let from = cx
            .debug_bounds("sheet-header-0")
            .expect("first header")
            .center();
        let to = cx
            .debug_bounds("sheet-header-2")
            .expect("third header")
            .center();
        cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::default());
        cx.run_until_parked();
        cx.simulate_mouse_move(to, MouseButton::Left, Modifiers::default());
        cx.run_until_parked();
        cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::default());
        cx.run_until_parked();
        let first = |cx: &VisualTestContext| table.read_with(cx, |table, _| table.source_column(0));
        assert_eq!(first(cx), AnyColumn(1));
        cx.simulate_keystrokes("cmd-z");
        assert_eq!(first(cx), AnyColumn(0));
        cx.simulate_keystrokes("cmd-shift-z");
        assert_eq!(first(cx), AnyColumn(1));
        let path = Path::new(path!("/project/people.csv"));
        assert_eq!(
            fs.load(path).await.expect("original"),
            "name,id,team\n\"Lee, Sam\",7,A\nAda,3,B\n"
        );
        workspace
            .update_in(cx, |workspace, window, cx| {
                workspace.save_active_item(SaveIntent::Save, window, cx)
            })
            .await
            .expect("save");
        cx.run_until_parked();
        let saved = "id,team,name\n7,A,Grace\n3,B,Ada\n";
        assert_eq!(fs.load(path).await.expect("saved file"), saved);
        assert_eq!(
            sheet.read_with(cx, |sheet, cx| sheet
                .editor_state()
                .editor
                .read(cx)
                .text(cx)),
            saved
        );
        assert!(!dirty(cx));
        cx.simulate_keystrokes("cmd-z");
        assert!(dirty(cx));
        let pane = workspace.read_with(cx, |workspace, _| workspace.active_pane().clone());
        let close = pane.update_in(cx, |pane, window, cx| {
            pane.close_item_by_id(sheet.entity_id(), SaveIntent::Close, window, cx)
        });
        cx.run_until_parked();
        assert!(cx.has_pending_prompt());
        cx.simulate_prompt_answer("Don't Save");
        close.await.expect("close");
        assert_eq!(fs.load(path).await.expect("saved file"), saved);
        assert_eq!(
            sheet.read_with(cx, |sheet, cx| sheet
                .editor_state()
                .editor
                .read(cx)
                .text(cx)),
            saved
        );
    }

    #[gpui::test]
    async fn sorted_filtered_edits_save_to_original_records(cx: &mut TestAppContext) {
        let (workspace, sheet, fs, cx) = setup(cx).await;
        let table = sheet.read_with(cx, |sheet, _| sheet.table.clone());
        table.update(cx, |table, cx| {
            table.engine.applied_sorting = Some(AppliedSorting {
                col_idx: AnyColumn(1),
                direction: SortDirection::Asc,
            });
            table.toggle_filter(AnyColumn(2), Some("B".into()), cx);
        });
        cx.run_until_parked();
        assert!(!sheet.read_with(cx, |sheet, cx| sheet.is_dirty(cx)));
        double_click(cx, "sheet-cell-0-0");
        let input = table
            .read_with(cx, |table, _| {
                table.sheet.as_ref()?.editor(Cell {
                    record: 2,
                    column: AnyColumn(0),
                })
            })
            .expect("second source row");
        input.update_in(cx, |input, window, cx| {
            input.set_text("A, \"B\"\nC", window, cx)
        });
        cx.simulate_keystrokes("cmd-s");
        cx.run_until_parked();
        let path = Path::new(path!("/project/people.csv"));
        assert_eq!(
            fs.load(path).await.expect("saved"),
            "name,id,team\n\"Lee, Sam\",7,A\n\"A, \"\"B\"\"\nC\",3,B\n"
        );
        table.read_with(cx, |table, _| {
            let sheet = table.sheet.as_ref().expect("spreadsheet");
            assert!(matches!(
                sheet.source_lines(2, LineNumber::Line(3)),
                LineNumber::LineRange(3, 4)
            ));
        });
        double_click(cx, "sheet-cell-0-1");
        cx.simulate_input("99");
        cx.simulate_keystrokes("enter");
        workspace
            .update_in(cx, |workspace, window, cx| {
                workspace.save_active_item(SaveIntent::Save, window, cx)
            })
            .await
            .expect("save again");
        assert_eq!(
            fs.load(path).await.expect("saved"),
            "name,id,team\n\"Lee, Sam\",7,A\n\"A, \"\"B\"\"\nC\",99,B\n"
        );
    }

    #[gpui::test]
    async fn scroll_wide_table_and_edit_header(cx: &mut TestAppContext) {
        let (_, sheet, fs, cx) = setup(cx).await;
        let (table, editor) = sheet.read_with(cx, |sheet, _| {
            (sheet.table.clone(), sheet.editor_state().editor.clone())
        });
        let row = (0..100)
            .map(|n| format!("c{n}"))
            .collect::<Vec<_>>()
            .join(",");
        editor.update_in(cx, |editor, window, cx| {
            editor.set_text(format!("{row}\n{row}"), window, cx)
        });
        cx.run_until_parked();
        cx.condition(&table, |table, _| {
            table.engine.contents.number_of_cols == 100
                && table.engine.d2d_mapping().visible_row_count() == 1
        })
        .await;
        cx.run_until_parked();
        assert!(cx.debug_bounds("sheet-cell-0-99").is_none());
        table.update_in(cx, |table, window, cx| {
            assert_eq!(table.engine.contents.number_of_cols, 100);
            table.scroll_to_reveal_column(99, window, cx);
            cx.notify();
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("sheet-cell-0-99").is_some());
        assert!(cx.debug_bounds("sheet-cell-0-0").is_none());
        double_click(cx, "sheet-header-99");
        cx.simulate_input("last");
        cx.simulate_keystrokes("enter cmd-s");
        cx.run_until_parked();
        let saved = fs
            .load(Path::new(path!("/project/people.csv")))
            .await
            .expect("saved");
        assert_eq!(saved, format!("{}\n{row}", row.replace("c99", "last")));
    }

    #[gpui::test]
    async fn save_pasted_csv_uses_the_source_file_prompt(cx: &mut TestAppContext) {
        let (workspace, _, fs, cx) = setup(cx).await;
        let editor = workspace
            .update_in(cx, Editor::new_in_workspace)
            .await
            .expect("untitled editor");
        editor.update_in(cx, |editor, window, cx| {
            editor.set_text("item,qty\npencil,1", window, cx)
        });
        cx.run_until_parked();
        cx.dispatch_action(OpenPreview);
        cx.run_until_parked();
        let position = cx
            .debug_bounds("sheet-cell-0-1")
            .expect("quantity")
            .center();
        cx.simulate_click(position, Modifiers::default());
        cx.run_until_parked();
        cx.simulate_keystrokes("enter");
        cx.simulate_input("8");
        cx.simulate_keystrokes("cmd-s");
        cx.run_until_parked();
        assert!(cx.did_prompt_for_new_path());
        let path = Path::new(path!("/project/supplies.csv"));
        cx.simulate_new_path_selection(|_| Some(path.into()));
        cx.run_until_parked();
        assert_eq!(fs.load(path).await.expect("saved"), "item,qty\npencil,8");
        assert_eq!(
            editor.read_with(cx, |editor, cx| editor.text(cx)),
            "item,qty\npencil,8"
        );
    }

    #[gpui::test]
    async fn read_only_sheet_blocks_edits_and_moves(cx: &mut TestAppContext) {
        let (_, sheet, _, cx) = setup(cx).await;
        let (table, editor) = sheet.read_with(cx, |sheet, _| {
            (sheet.table.clone(), sheet.editor_state().editor.clone())
        });
        editor.update(cx, |editor, cx| {
            editor.set_read_only(true);
            cx.emit(EditorEvent::CapabilityChanged);
        });
        cx.run_until_parked();
        double_click(cx, "sheet-cell-0-0");
        table.update(cx, |table, cx| {
            assert!(!table.is_editing());
            table.move_column(AnyColumn(0), AnyColumn(1), cx);
            assert_eq!(table.source_column(0), AnyColumn(0));
        });
        assert!(!sheet.read_with(cx, |sheet, cx| sheet.is_dirty(cx)));
    }

    #[gpui::test]
    async fn stale_spreadsheet_cannot_overwrite_source(cx: &mut TestAppContext) {
        let (workspace, sheet, _, cx) = setup(cx).await;
        let (table, editor) = sheet.read_with(cx, |view, _| {
            (view.table.clone(), view.editor_state().editor.clone())
        });
        table.update(cx, |table, cx| {
            table.move_column(AnyColumn(0), AnyColumn(1), cx)
        });
        editor.update_in(cx, |editor, window, cx| {
            editor.set_text("new,source\n1,2", window, cx)
        });
        cx.run_until_parked();
        let result = workspace
            .update_in(cx, |workspace, window, cx| {
                workspace.save_active_item(SaveIntent::Save, window, cx)
            })
            .await;
        assert!(result.is_err());
        assert!(sheet.read_with(cx, |view, cx| view.is_dirty(cx)));
        assert_eq!(
            editor.read_with(cx, |editor, cx| editor.text(cx)),
            "new,source\n1,2"
        );
    }
}
