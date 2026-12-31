use editor::{Editor, EditorEvent};
use gpui::{Action, AppContext, Entity, EventEmitter, FocusHandle, Focusable, Task, actions};

use project::{Project, ProjectPath};
use schemars::JsonSchema;
use serde::Deserialize;
use spreadsheet::Spreadsheet;
use ui::{SharedString, prelude::*};
use workspace::{
    Item, Pane, Workspace,
    item::{ItemBufferKind, ItemEvent, SaveOptions},
};

use crate::parser::EditorState;

pub use crate::table_view::{CellSelection, PerformanceMetrics, TableView};

mod csv_save;
mod parser;
mod renderer;
mod settings;
mod spreadsheet;
mod table_data_engine;
mod table_view;
pub mod types;

pub use zed_actions::preview::tabular_data::{OpenPreview, OpenPreviewToTheSide};

actions!(
    tabular_data,
    [ClearSelection, EditCell, NextCell, PreviousCell, CancelEdit]
);

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum NavigationDirection {
    #[default]
    Up,
    Down,
    Left,
    Right,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum MoveUnit {
    /// Move one cell. Default when `unit` is omitted in JSON keybindings.
    #[default]
    Cell,
    /// Move by one visible page (vertical only; horizontal degrades to `Cell`).
    Page,
    /// Jump to the first or last cell on the axis.
    Edge,
}

#[derive(Clone, Deserialize, PartialEq, JsonSchema, Action)]
#[action(namespace = tabular_data)]
pub struct MoveFocusedCell {
    pub direction: NavigationDirection,
    #[serde(default)]
    pub unit: MoveUnit,
}

#[derive(Clone, Deserialize, PartialEq, JsonSchema, Action)]
#[action(namespace = tabular_data)]
pub struct ExtendSelection {
    pub direction: NavigationDirection,
    #[serde(default)]
    pub unit: MoveUnit,
}

/// Editor-backed adapter: watches an [`Editor`], parses its buffer into a [`crate::types::TableLikeContent`],
/// and feeds the result to an embedded [`TableView`] that owns all grid rendering.
pub struct TabularDataPreviewPane {
    /// The reusable tabular viewer this adapter drives.
    pub(crate) table: Entity<TableView>,
    active_editor_state: EditorState,
    pub(crate) parsing_task: Option<Task<anyhow::Result<()>>>,
    pub(crate) is_parsing: bool,
    pub(crate) parse_error: Option<SharedString>,
    /// Time when the last parsing operation ended, used for smart debouncing
    pub(crate) last_parse_end_time: Option<std::time::Instant>,
    /// Forwards the table's notifications so observers of this pane (e.g. `cx.condition` in
    /// tests, or anything watching for the mapping/list-state to settle) see them too.
    _table_subscription: gpui::Subscription,
    was_dirty: bool,
}

pub fn init(cx: &mut App) {
    cx.observe_new(|workspace: &mut Workspace, _, _| {
        TabularDataPreviewPane::register(workspace);
    })
    .detach()
}

impl TabularDataPreviewPane {
    pub fn register(workspace: &mut Workspace) {
        workspace.register_action(|workspace, _: &OpenPreview, window, cx| {
            if let Some(item) = workspace.item_for_action(window, cx)
                && let Some(editor) = item.act_as::<Editor>(cx)
                && Self::is_tabular_data_file(&editor, cx)
                && let Some(pane) = workspace.pane_for_item_id(item.item_id())
            {
                Self::open_preview_in_pane(editor, pane, window, cx);
            }
        });

        workspace.register_action(|workspace, _: &OpenPreviewToTheSide, window, cx| {
            if let Some(editor) = Self::resolve_active_item_as_tabular_data_editor(workspace, cx) {
                let pane = workspace.active_pane().clone();
                Self::open_preview_to_the_side_of_pane(workspace, editor, pane, window, cx);
            }
        });
    }

    pub fn open_preview_in_pane(
        editor: Entity<Editor>,
        pane: Entity<Pane>,
        window: &mut Window,
        cx: &mut Context<Workspace>,
    ) {
        Self::activate_or_add_preview(editor, pane, true, window, cx);
    }

    pub fn open_preview_to_the_side_of_pane(
        workspace: &mut Workspace,
        editor: Entity<Editor>,
        origin_pane: Entity<Pane>,
        window: &mut Window,
        cx: &mut Context<Workspace>,
    ) {
        let target_pane = workspace.adjacent_pane_of(&origin_pane, window, cx);
        Self::activate_or_add_preview(editor.clone(), target_pane, false, window, cx);
        editor.focus_handle(cx).focus(window, cx);
    }

    fn activate_or_add_preview(
        editor: Entity<Editor>,
        pane: Entity<Pane>,
        focus: bool,
        window: &mut Window,
        cx: &mut Context<Workspace>,
    ) {
        let existing_view_idx = Self::find_existing_preview_item_idx(pane.read(cx), &editor, cx);
        if let Some(existing_view_idx) = existing_view_idx {
            pane.update(cx, |pane, cx| {
                pane.activate_item(existing_view_idx, focus, focus, window, cx);
            });
        } else {
            let preview_pane = Self::new(&editor, window, cx);
            pane.update(cx, |pane, cx| {
                pane.add_item(Box::new(preview_pane), focus, focus, None, window, cx);
            });
        }
        cx.notify();
    }

    fn find_existing_preview_item_idx(
        pane: &Pane,
        editor: &Entity<Editor>,
        cx: &App,
    ) -> Option<usize> {
        pane.items_of_type::<TabularDataPreviewPane>()
            .find(|view| &view.read(cx).active_editor_state.editor == editor)
            .and_then(|view| pane.index_for_item(&view))
    }

    fn new(editor: &Entity<Editor>, window: &Window, cx: &mut Context<Workspace>) -> Entity<Self> {
        cx.new(|cx| {
            let subscription = cx.subscribe(
                editor,
                |this: &mut TabularDataPreviewPane, _editor, event: &EditorEvent, cx| {
                    match event {
                        EditorEvent::Edited { .. }
                        | EditorEvent::BufferEdited
                        | EditorEvent::CapabilityChanged => {
                            this.source_changed(cx);
                        }
                        EditorEvent::TitleChanged | EditorEvent::Saved => {
                            cx.emit(ItemEvent::UpdateTab)
                        }
                        _ => {}
                    };
                },
            );

            let table = cx.new(|cx| TableView::new(window, cx));
            cx.subscribe(
                &table,
                |_: &mut Self, _, _: &spreadsheet::SheetEdited, cx| {
                    cx.emit(ItemEvent::Edit);
                },
            )
            .detach();
            let table_subscription = cx.observe(&table, |view: &mut Self, table, cx| {
                let dirty = view.is_dirty(cx);
                if dirty != view.was_dirty {
                    view.was_dirty = dirty;
                    cx.emit(ItemEvent::UpdateTab);
                }
                if !dirty
                    && !table.read(cx).is_editing()
                    && table
                        .read(cx)
                        .sheet
                        .as_ref()
                        .is_some_and(|sheet| sheet.stale)
                    && !view.is_parsing
                {
                    view.parse_from_active_editor(false, cx);
                }
                cx.notify();
            });

            let mut view = TabularDataPreviewPane {
                active_editor_state: EditorState {
                    editor: editor.clone(),
                    _subscription: subscription,
                },
                table,
                parsing_task: None,
                is_parsing: false,
                parse_error: None,
                last_parse_end_time: None,
                _table_subscription: table_subscription,
                was_dirty: false,
            };

            view.parse_from_active_editor(false, cx);
            view
        })
    }

    fn source_changed(&mut self, cx: &mut Context<Self>) {
        let editor = &self.editor_state().editor;
        let snapshot = csv_save::snapshot(editor, cx);
        let should_parse = self.table.update(cx, |table, cx| {
            let editing = table.is_editing();
            if let Some(sheet) = &mut table.sheet {
                sheet.read_only = editor.read(cx).read_only(cx);
                cx.notify();
                if sheet.saving
                    || snapshot
                        .as_ref()
                        .is_some_and(|current| csv_save::same_version(current, &sheet.current))
                {
                    return false;
                }
                if sheet.is_dirty() || editing {
                    sheet.stale = true;
                    return false;
                }
            }
            true
        });
        if should_parse {
            self.parse_from_active_editor(true, cx);
        }
    }

    pub(crate) fn editor_state(&self) -> &EditorState {
        &self.active_editor_state
    }

    pub fn resolve_active_item_as_tabular_data_editor(
        workspace: &Workspace,
        cx: &mut Context<Workspace>,
    ) -> Option<Entity<Editor>> {
        let editor = workspace
            .active_item(cx)
            .and_then(|item| item.act_as::<Editor>(cx))?;
        Self::is_tabular_data_file(&editor, cx).then_some(editor)
    }

    pub fn is_tabular_data_file(editor: &Entity<Editor>, cx: &App) -> bool {
        parser::TabularFormat::from_editor(editor, cx).is_some()
    }
}

impl Focusable for TabularDataPreviewPane {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.table.read(cx).focus_handle(cx)
    }
}

impl Render for TabularDataPreviewPane {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let stale = self
            .table
            .read(cx)
            .sheet
            .as_ref()
            .is_some_and(|sheet| sheet.stale);
        v_flex()
            .size_full()
            .when(stale, |view| {
                view.child(
                    h_flex()
                        .w_full()
                        .p_2()
                        .gap_2()
                        .bg(cx.theme().colors().panel_background)
                        .child(Label::new(
                            "CSV source changed. Saving is paused to protect your edits.",
                        ))
                        .child(
                            Button::new("discard-sheet", "Discard Spreadsheet Edits").on_click(
                                cx.listener(|view, _, _, cx| {
                                    view.table.update(cx, |table, cx| {
                                        table.sheet = None;
                                        cx.notify();
                                    });
                                    view.parse_from_active_editor(false, cx);
                                }),
                            ),
                        ),
                )
            })
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .child(match &self.parse_error {
                        Some(error) => div()
                            .size_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .p_4()
                            .text_color(cx.theme().status().error)
                            .child(error.clone())
                            .into_any_element(),
                        None => self.table.clone().into_any_element(),
                    }),
            )
    }
}

impl EventEmitter<ItemEvent> for TabularDataPreviewPane {}

impl Item for TabularDataPreviewPane {
    type Event = ItemEvent;

    fn to_item_events(event: &Self::Event, f: &mut dyn FnMut(ItemEvent)) {
        f(*event);
    }

    fn buffer_kind(&self, cx: &App) -> ItemBufferKind {
        if self.table.read(cx).sheet.is_some() {
            ItemBufferKind::Singleton
        } else {
            ItemBufferKind::None
        }
    }

    fn is_dirty(&self, cx: &App) -> bool {
        self.table
            .read(cx)
            .sheet
            .as_ref()
            .is_some_and(Spreadsheet::is_dirty)
    }

    fn can_save(&self, cx: &App) -> bool {
        self.table.read(cx).sheet.is_some() && self.editor_state().editor.read(cx).can_save(cx)
    }

    fn can_save_as(&self, cx: &App) -> bool {
        self.table
            .read(cx)
            .sheet
            .as_ref()
            .is_some_and(|sheet| !sheet.read_only)
            && self.editor_state().editor.read(cx).can_save_as(cx)
    }

    fn active_project_path(&self, cx: &App) -> Option<ProjectPath> {
        self.table.read(cx).sheet.as_ref()?;
        self.editor_state().editor.read(cx).active_project_path(cx)
    }

    fn suggested_filename(&self, cx: &App) -> SharedString {
        let editor = self.editor_state().editor.read(cx);
        if editor.can_save(cx) {
            editor.suggested_filename(cx)
        } else {
            "Spreadsheet.csv".into()
        }
    }

    fn has_conflict(&self, cx: &App) -> bool {
        self.editor_state().editor.read(cx).has_conflict(cx)
    }

    fn has_deleted_file(&self, cx: &App) -> bool {
        self.editor_state().editor.read(cx).has_deleted_file(cx)
    }

    fn save(
        &mut self,
        options: SaveOptions,
        project: Entity<Project>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Task<anyhow::Result<()>> {
        self.save_csv(options, project, None, window, cx)
    }

    fn save_as(
        &mut self,
        project: Entity<Project>,
        path: ProjectPath,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Task<anyhow::Result<()>> {
        self.save_csv(SaveOptions::default(), project, Some(path), window, cx)
    }

    fn reload(
        &mut self,
        _project: Entity<Project>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Task<anyhow::Result<()>> {
        // Discard only the spreadsheet draft, never unsaved edits in the source tab.
        self.table.update(cx, |table, cx| {
            table.sheet = None;
            cx.notify();
        });
        self.parse_from_active_editor(false, cx);
        Task::ready(Ok(()))
    }

    fn tab_icon(&self, _window: &Window, _cx: &App) -> Option<Icon> {
        Some(Icon::new(IconName::Table))
    }

    fn tab_content_text(&self, detail: usize, cx: &App) -> SharedString {
        if self.table.read(cx).sheet.is_some() {
            return format!(
                "Spreadsheet {}",
                self.editor_state()
                    .editor
                    .read(cx)
                    .tab_content_text(detail, cx)
            )
            .into();
        }
        self.editor_state()
            .editor
            .read(cx)
            .buffer()
            .read(cx)
            .as_singleton()
            .and_then(|b| {
                let file = b.read(cx).file()?;
                let local_file = file.as_local()?;
                local_file
                    .abs_path(cx)
                    .file_name()
                    .map(|name| format!("Preview {}", name.to_string_lossy()).into())
            })
            .unwrap_or_else(|| SharedString::from("Tabular Data Preview"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::TestAppContext;
    use project::{FakeFs, Project};
    use serde_json::json;
    use std::path::Path;
    use util::path;
    use workspace::AppState;

    #[gpui::test]
    async fn test_detects_tabular_files_outside_the_project(cx: &mut TestAppContext) {
        init_test(cx);

        let fs = FakeFs::new(cx.executor());
        fs.insert_tree(
            path!("/project"),
            json!({
                "inside.csv": "a,b\n1,2\n",
                "inside.jsonl": "{}\n",
                "inside.txt": "plain",
                "data.txt": "name,count\npen,3",
            }),
        )
        .await;
        fs.insert_tree(
            path!("/elsewhere"),
            json!({ "outside.csv": "a,b\n1,2\n", "outside.NDJSON": "{}\n", "outside.txt": "plain" }),
        )
        .await;

        let project = Project::test(fs, [Path::new(path!("/project"))], cx).await;

        for (abs_path, expected) in [
            (path!("/project/inside.csv"), true),
            (path!("/project/inside.jsonl"), true),
            (path!("/project/inside.txt"), false),
            (path!("/project/data.txt"), true),
            (path!("/elsewhere/outside.csv"), true),
            (path!("/elsewhere/outside.NDJSON"), true),
            (path!("/elsewhere/outside.txt"), false),
        ] {
            let buffer = project
                .update(cx, |project, cx| project.open_local_buffer(abs_path, cx))
                .await
                .unwrap();
            let (editor, _) = cx.add_window_view(|window, cx| {
                Editor::for_buffer(buffer, Some(project.clone()), window, cx)
            });
            let is_tabular =
                cx.update(|cx| TabularDataPreviewPane::is_tabular_data_file(&editor, cx));
            assert_eq!(is_tabular, expected, "{abs_path}");
        }
    }

    #[gpui::test]
    fn spreadsheet_action_for_pasted_csv(cx: &mut TestAppContext) {
        init_test(cx);
        let (editor, cx) = cx.add_window_view(Editor::multi_line);
        for (text, expected) in [
            ("ordinary text", false),
            ("a,b\nnotes", false),
            ("\"one,two\"\n\"three,four\"", false),
            ("name,id\n\"Lee,\nSam\",7", true),
            ("a,b,c\n1,,3\n", true),
        ] {
            let offered = editor.update_in(cx, |editor, window, cx| {
                editor.set_text(text, window, cx);
                editor
                    .tab_extra_context_menu_actions(window, cx)
                    .iter()
                    .any(|(label, _)| label.as_ref() == "Open Spreadsheet")
            });
            assert_eq!(offered, expected, "{text}");
            assert_eq!(
                cx.update(|_, cx| TabularDataPreviewPane::is_tabular_data_file(&editor, cx)),
                expected,
                "{text}"
            );
        }
    }

    #[gpui::test]
    async fn open_spreadsheet_from_inactive_csv_tab(cx: &mut TestAppContext) {
        use gpui::{Modifiers, MouseButton, VisualTestContext};

        init_test(cx);
        cx.update(crate::init);
        let fs = FakeFs::new(cx.executor());
        fs.insert_tree(
            path!("/project"),
            json!({ "people.CSV": "name,id\n\"Lee, Sam\",7\n", "notes.txt": "Notes" }),
        )
        .await;
        let project = Project::test(fs, [Path::new(path!("/project"))], cx).await;
        let (multi_workspace, cx) = cx
            .add_window_view(|window, cx| workspace::MultiWorkspace::test_new(project, window, cx));
        let workspace = multi_workspace.read_with(cx, |root, _| root.workspace().clone());

        for path in [path!("/project/people.CSV"), path!("/project/notes.txt")] {
            workspace
                .update_in(cx, |workspace, window, cx| {
                    workspace.open_abs_path(path.into(), Default::default(), window, cx)
                })
                .await
                .expect("open source tab");
        }
        cx.run_until_parked();

        let open_spreadsheet = |cx: &mut VisualTestContext| {
            let tab = cx.debug_bounds("TAB-0").expect("CSV tab").center();
            cx.simulate_mouse_down(tab, MouseButton::Right, Modifiers::default());
            cx.simulate_mouse_up(tab, MouseButton::Right, Modifiers::default());
            cx.run_until_parked();
            let entry = cx
                .debug_bounds("MENU_ITEM-Open Spreadsheet")
                .expect("spreadsheet action")
                .center();
            cx.simulate_click(entry, Modifiers::default());
            cx.run_until_parked();

            workspace
                .read_with(cx, |workspace, cx| {
                    workspace.active_item_as::<TabularDataPreviewPane>(cx)
                })
                .expect("active spreadsheet")
        };

        let preview = open_spreadsheet(cx);
        preview.read_with(cx, |preview, cx| {
            let contents = &preview.table.read(cx).engine.contents;
            assert_eq!(contents.number_of_cols, 2);
            assert_eq!(contents.rows.len(), 1);
            let name = contents
                .rows
                .first()
                .and_then(|row| row.get(0usize))
                .and_then(|cell| cell.display_value());
            assert_eq!(name.map(|value| value.as_ref()), Some("Lee, Sam"));
        });
        assert_eq!(open_spreadsheet(cx), preview);
    }

    #[gpui::test(iterations = 20)]
    async fn test_csv_preview_mapping_stays_valid_after_deleting_multiline_rows(
        cx: &mut TestAppContext,
    ) {
        use types::DisplayRow;

        init_test(cx);
        let result: anyhow::Result<()> = async {
            let fs = FakeFs::new(cx.executor());
            fs.insert_tree(
                path!("/project"),
                json!({ "records.csv": "id,note\n1,first\n2,\"two\nlines\"\n" }),
            )
            .await;
            let project = Project::test(fs, [Path::new(path!("/project"))], cx).await;
            let buffer = project
                .update(cx, |project, cx| {
                    project.open_local_buffer(path!("/project/records.csv"), cx)
                })
                .await?;
            let (workspace, cx) =
                cx.add_window_view(|window, cx| Workspace::test_new(project.clone(), window, cx));
            let editor = cx.update(|window, cx| {
                cx.new(|cx| Editor::for_buffer(buffer, Some(project), window, cx))
            });
            let preview = workspace.update_in(cx, |workspace, window, cx| {
                let pane = workspace.active_pane().clone();
                TabularDataPreviewPane::open_preview_in_pane(
                    editor.clone(),
                    pane.clone(),
                    window,
                    cx,
                );
                pane.read(cx)
                    .items_of_type::<TabularDataPreviewPane>()
                    .next()
            });
            let Some(preview) = preview else {
                anyhow::bail!("preview did not open");
            };
            cx.condition(&preview, |preview, cx| {
                !preview.is_parsing
                    && preview
                        .table
                        .read(cx)
                        .engine
                        .d2d_mapping()
                        .visible_row_count()
                        == 2
            })
            .await;

            let _subscription = cx.update(|_, cx| {
                cx.observe(&preview, |preview, cx| {
                    let preview = preview.read(cx);
                    if !preview.is_parsing && preview.parse_error.is_none() {
                        let table = preview.table.read(cx);
                        let mapping = table.engine.d2d_mapping();
                        assert_eq!(table.list_state.item_count(), mapping.visible_row_count());
                        for display_row in 0..mapping.visible_row_count() {
                            assert!(
                                mapping
                                    .get_data_row(DisplayRow(display_row))
                                    .and_then(|data_row| table.engine.contents.get_row(data_row))
                                    .is_some(),
                                "display mapping points to a deleted row"
                            );
                        }
                    }
                })
            });

            for (text, expected_rows) in [
                (
                    "id,note\n1,first\n2,\"two\nlines\"\n3,\"pasted\ntext\"\n",
                    3,
                ),
                ("id,note\n1,first\n", 1),
                ("id,note\n", 0),
                ("id,note\n1,\"restored\ntext\"\n", 1),
            ] {
                editor.update_in(cx, |editor, window, cx| {
                    editor.set_text(text, window, cx);
                });
                cx.condition(&preview, |preview, cx| {
                    let table = preview.table.read(cx);
                    !preview.is_parsing
                        && table.engine.contents.rows.len() == expected_rows
                        && table.engine.d2d_mapping().visible_row_count() == expected_rows
                })
                .await;
            }
            Ok(())
        }
        .await;
        assert!(result.is_ok(), "{result:?}");
    }

    #[gpui::test]
    async fn test_json_lines_preview_recovers_after_edits(cx: &mut TestAppContext) {
        use table_data_engine::sorting_by_column::{AppliedSorting, SortDirection};
        use types::{AnyColumn, DataRow, DisplayRow};

        init_test(cx);
        let result: anyhow::Result<()> = async {
            let fs = FakeFs::new(cx.executor());
            fs.insert_tree(
                path!("/project"),
                json!({ "records.jsonl": "{\"name\":\"Grace\"}\n{\"name\":\"Ada\"}\n" }),
            )
            .await;
            let project = Project::test(fs, [Path::new(path!("/project"))], cx).await;
            let buffer = project
                .update(cx, |project, cx| {
                    project.open_local_buffer(path!("/project/records.jsonl"), cx)
                })
                .await?;
            let (workspace, cx) =
                cx.add_window_view(|window, cx| Workspace::test_new(project.clone(), window, cx));
            let editor = cx.update(|window, cx| {
                cx.new(|cx| Editor::for_buffer(buffer, Some(project), window, cx))
            });
            let preview = workspace.update_in(cx, |workspace, window, cx| {
                let pane = workspace.active_pane().clone();
                TabularDataPreviewPane::open_preview_in_pane(
                    editor.clone(),
                    pane.clone(),
                    window,
                    cx,
                );
                pane.read(cx)
                    .items_of_type::<TabularDataPreviewPane>()
                    .next()
            });
            let Some(preview) = preview else {
                anyhow::bail!("preview did not open");
            };
            cx.condition(&preview, |preview, cx| {
                !preview.is_parsing
                    && preview
                        .table
                        .read(cx)
                        .engine
                        .d2d_mapping()
                        .visible_row_count()
                        == 2
            })
            .await;

            preview.update(cx, |preview, cx| {
                preview.table.update(cx, |table, cx| {
                    table.engine.applied_sorting = Some(AppliedSorting {
                        col_idx: AnyColumn(0),
                        direction: SortDirection::Asc,
                    });
                    table.toggle_filter(AnyColumn(0), Some(r#""Ada""#.into()), cx);
                });
            });
            cx.condition(&preview, |preview, cx| {
                preview
                    .table
                    .read(cx)
                    .engine
                    .d2d_mapping()
                    .visible_row_count()
                    == 1
            })
            .await;
            preview.read_with(cx, |preview, cx| {
                assert_eq!(
                    preview
                        .table
                        .read(cx)
                        .engine
                        .d2d_mapping()
                        .get_data_row(DisplayRow(0)),
                    Some(DataRow(1))
                );
            });

            editor.update_in(cx, |editor, window, cx| {
                editor.set_text("{\"name\":\"Ada\"}\n{", window, cx);
            });
            cx.condition(&preview, |preview, _| {
                !preview.is_parsing && preview.parse_error.is_some()
            })
            .await;
            preview.read_with(cx, |preview, _| {
                assert!(
                    preview
                        .parse_error
                        .as_ref()
                        .is_some_and(|error| error.contains("line 2"))
                );
            });

            editor.update_in(cx, |editor, window, cx| {
                editor.set_text("{\"name\":\"Ada\"}\n{\"name\":\"Grace\"}", window, cx);
            });
            cx.condition(&preview, |preview, cx| {
                !preview.is_parsing
                    && preview.parse_error.is_none()
                    && preview
                        .table
                        .read(cx)
                        .engine
                        .d2d_mapping()
                        .get_data_row(DisplayRow(0))
                        == Some(DataRow(0))
            })
            .await;
            preview.read_with(cx, |preview, cx| {
                let table = preview.table.read(cx);
                assert!(table.engine.has_active_filters(AnyColumn(0)));
                assert!(table.engine.applied_sorting.is_some());
            });

            editor.update_in(cx, |editor, window, cx| {
                editor.set_text(
                    "{\"age\":36,\"name\":\"Ada\"}\n{\"name\":\"Grace\"}",
                    window,
                    cx,
                );
            });
            cx.condition(&preview, |preview, cx| {
                let table = preview.table.read(cx);
                !preview.is_parsing
                    && table.engine.contents.number_of_cols == 2
                    && table.engine.d2d_mapping().visible_row_count() == 2
            })
            .await;
            preview.read_with(cx, |preview, cx| {
                let table = preview.table.read(cx);
                assert!(!table.engine.has_active_filters(AnyColumn(0)));
                assert!(table.engine.applied_sorting.is_none());
                assert!(preview.parse_error.is_none());
            });
            Ok(())
        }
        .await;
        assert!(result.is_ok(), "{result:?}");
    }

    fn init_test(cx: &mut TestAppContext) {
        cx.update(|cx| {
            AppState::test(cx);
            editor::init(cx);
        });
    }
}
