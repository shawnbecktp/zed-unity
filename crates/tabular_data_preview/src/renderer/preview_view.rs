use ui::{SpinnerLabel, div, prelude::*};

use crate::{CancelEdit, EditCell, NextCell, PreviousCell, TableView};
use editor::actions::{Backtab, Cancel, Newline, Redo, Tab, Undo};

use super::settings::settings_popover_menu;

impl Render for TableView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let row_height = window.pixel_snap(window.line_height());
        if row_height != self.row_height {
            self.row_height = row_height;
            // Font size (rem size, buffer font override, ...) changed since the list was last
            // measured: existing rows and unmeasured-item height hints are now the wrong size.
            // Unlike `reset_with_uniform_height`, this preserves scroll position and keeps each
            // item's prior size as a hint rather than dropping straight to a fresh guess.
            self.list_state.remeasure();
        }
        let render_prep_start = std::time::Instant::now();
        let table_with_settings = v_flex()
            .key_context(if self.sheet.is_some() {
                "TableView Spreadsheet"
            } else {
                "TableView"
            })
            .when(self.sheet.is_some(), |div| {
                div.on_action(cx.listener(|view, _: &Undo, _, cx| view.history(true, cx)))
                    .on_action(cx.listener(|view, _: &Redo, _, cx| view.history(false, cx)))
                    .on_action(cx.listener(|view, _: &EditCell, window, cx| {
                        if view.is_editing() {
                            view.end_input(true, window, cx)
                        } else {
                            view.edit_selected(window, cx)
                        }
                    }))
                    .on_action(cx.listener(|view, _: &NextCell, window, cx| {
                        view.tab_cell(false, window, cx)
                    }))
                    .on_action(cx.listener(|view, _: &PreviousCell, window, cx| {
                        view.tab_cell(true, window, cx)
                    }))
                    .on_action(cx.listener(|view, _: &CancelEdit, window, cx| {
                        if view.is_editing() {
                            view.end_input(false, window, cx)
                        } else {
                            view.clear_selection(&crate::ClearSelection, window, cx)
                        }
                    }))
            })
            .when(self.is_editing(), |div| {
                div.capture_action(cx.listener(|view, _: &Newline, window, cx| {
                    cx.stop_propagation();
                    view.end_input(true, window, cx);
                }))
                .capture_action(cx.listener(|view, _: &Tab, window, cx| {
                    cx.stop_propagation();
                    view.tab_cell(false, window, cx);
                }))
                .capture_action(cx.listener(|view, _: &Backtab, window, cx| {
                    cx.stop_propagation();
                    view.tab_cell(true, window, cx);
                }))
                .capture_action(cx.listener(|view, _: &Cancel, window, cx| {
                    cx.stop_propagation();
                    view.end_input(false, window, cx);
                }))
            })
            .size_full()
            .bg(theme.colors().editor_background)
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(Self::move_focused_cell))
            .on_action(cx.listener(Self::extend_selection))
            .on_action(cx.listener(Self::clear_selection))
            .child({
                let is_loading = self.is_loading;
                if is_loading || self.engine.contents.number_of_cols == 0 {
                    v_flex()
                        .size_full()
                        .child(
                            // Settings stay reachable even before the table (and its own
                            // header-embedded settings trigger) has anything to render.
                            h_flex()
                                .w_full()
                                .justify_end()
                                .p_1()
                                .child(settings_popover_menu(cx.entity())),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_1()
                                .items_center()
                                .justify_center()
                                .text_ui(cx)
                                .font_buffer(cx)
                                .text_color(cx.theme().colors().text_muted)
                                .when(is_loading, |div| {
                                    div.child(
                                        h_flex()
                                            .gap_2()
                                            .child(SpinnerLabel::new())
                                            .child("Loading…"),
                                    )
                                })
                                .when(!is_loading, |div| div.child("No data to display")),
                        )
                        .into_any_element()
                } else {
                    self.create_table(&self.column_widths, window, cx)
                }
            });
        self.performance_metrics.timings.insert(
            "render_prep",
            (render_prep_start.elapsed(), std::time::Instant::now()),
        );

        let div = div()
            .relative()
            .w_full()
            .h_full()
            .child(table_with_settings);

        #[cfg(feature = "dev-tools")]
        let show_perf_metrics_overlay = self.settings.show_perf_metrics_overlay;

        #[cfg(feature = "dev-tools")]
        let div = div.when(show_perf_metrics_overlay, |div| {
            div.child(self.render_performance_metrics_overlay(cx))
        });

        #[cfg(feature = "dev-tools")]
        if !show_perf_metrics_overlay {
            self.performance_metrics.rendered_indices.clear();
        }

        #[cfg(not(feature = "dev-tools"))]
        self.performance_metrics.rendered_indices.clear();

        div
    }
}
