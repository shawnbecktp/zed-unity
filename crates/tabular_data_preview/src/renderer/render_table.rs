use crate::{table_data_engine::Cell, types::TableCell};
use gpui::{AnyElement, Entity, Hsla};
use std::ops::Range;
use ui::{ColumnWidthConfig, ResizableColumnsState, Table, UncheckedTableRow, div, prelude::*};

use crate::{
    TableView,
    settings::RowRenderMechanism,
    types::{AnyColumn, DataCellId, DisplayCellId, DisplayRow},
};

impl TableView {
    pub(crate) fn create_table(
        &self,
        current_widths: &Entity<ResizableColumnsState>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let row_count = self.engine.d2d_mapping().visible_row_count();
        let cols = current_widths.read(cx).cols();
        let mut headers = Vec::with_capacity(cols);
        let visible = current_widths.read(cx).visible_columns(
            1,
            &self
                .table_interaction_state
                .read(cx)
                .horizontal_scroll_handle,
            window,
        );

        headers.push(self.create_row_identifier_header(cx));

        for i in 0..(cols - 1) {
            let column = self.source_column(i);
            let cell = Cell { record: 0, column };
            if let Some(input) = self.sheet.as_ref().and_then(|sheet| sheet.editor(cell)) {
                headers.push(input.into_any_element());
                continue;
            }
            if !visible.contains(&i) {
                headers.push(gpui::Empty.into_any_element());
                continue;
            }
            let header_text = self
                .engine
                .value(cell)
                .cloned()
                .unwrap_or_else(|| format!("Col {}", i + 1).into());
            headers.push(self.create_header_element_with_sort_button(header_text, cx, column));
        }

        Table::new(cols)
            .interactable(&self.table_interaction_state)
            .width_config(ColumnWidthConfig::Resizable(current_widths.clone()))
            .header(headers)
            .disable_base_style()
            .pin_cols(1)
            .map(|table| {
                let row_identifier_text_color = cx.theme().colors().editor_line_number;
                match self.settings.rendering_with {
                    RowRenderMechanism::VariableList => {
                        table.variable_row_height_list(row_count, self.list_state.clone(), {
                            cx.processor(move |this, display_row: usize, _window, cx| {
                                this.performance_metrics.rendered_indices.push(display_row);
                                // The mapping may be transiently stale while a filter/sort task is in-flight. Return an empty row rather than panicking
                                Self::render_single_table_row(
                                    this,
                                    &visible,
                                    DisplayRow(display_row),
                                    row_identifier_text_color,
                                    this.row_height,
                                    cx,
                                )
                                .unwrap_or_default()
                            })
                        })
                    }
                    RowRenderMechanism::UniformList => {
                        table.uniform_list("tabular-data-table", row_count, {
                            cx.processor(move |this, range: Range<usize>, _window, cx| {
                                this.performance_metrics
                                    .rendered_indices
                                    .extend(range.clone());

                                let row_height = this.row_height;
                                range
                                    .filter_map(|display_index| {
                                        Self::render_single_table_row(
                                            this,
                                            &visible,
                                            DisplayRow(display_index),
                                            row_identifier_text_color,
                                            row_height,
                                            cx,
                                        )
                                    })
                                    .collect()
                            })
                        })
                    }
                }
            })
            .into_any_element()
    }

    /// Render a single table row
    ///
    /// Used both by UniformList and VariableRowHeightList
    fn render_single_table_row(
        this: &TableView,
        visible: &Range<usize>,
        display_row: DisplayRow,
        row_identifier_text_color: Hsla,
        row_height: Pixels,
        cx: &Context<TableView>,
    ) -> Option<UncheckedTableRow<AnyElement>> {
        // Get the actual row index from our sorted indices
        let data_row = this.engine.d2d_mapping().get_data_row(display_row)?;
        let row = this.engine.contents.get_row(data_row)?;

        let selection_bounds = this.selection.as_ref().and_then(|selection| {
            selection.display_bounds(this.engine.d2d_mapping(), |col| this.display_column(col))
        });

        let mut elements = Vec::with_capacity(this.engine.contents.number_of_cols + 1);
        elements.push(this.create_row_identifier_cell(display_row, data_row, cx)?);

        // Remaining columns: actual table data
        for display in 0..this.engine.contents.number_of_cols {
            let col = this.source_column(display);
            let table_cell = row.get(col)?;
            let cell_id = Cell::data(data_row, col);
            if let Some(input) = this.sheet.as_ref().and_then(|sheet| sheet.editor(cell_id)) {
                elements.push(
                    div()
                        .w_full()
                        .min_h(row_height)
                        .border_1()
                        .border_color(cx.theme().colors().border_focused)
                        .child(input)
                        .into_any_element(),
                );
                continue;
            }
            // Empty slots preserve scroll geometry without constructing offscreen text, handlers or tooltips.
            if !visible.contains(&display) {
                elements.push(gpui::Empty.into_any_element());
                continue;
            }
            let cell_content = this.engine.value(cell_id).cloned().unwrap_or_default();
            let display_cell_id = DisplayCellId::new(display_row, AnyColumn(display));
            let data_cell_id = DataCellId::new(data_row, col);

            let is_in_selection =
                selection_bounds
                    .as_ref()
                    .is_some_and(|(row_range, col_range)| {
                        row_range.contains(&display_row.0) && col_range.contains(&display)
                    });

            let is_focus_cell = this
                .selection
                .as_ref()
                .is_some_and(|selection| selection.focus == data_cell_id);

            let cell_bg = if is_focus_cell {
                Some(cx.theme().colors().element_selected)
            } else if is_in_selection {
                Some(cx.theme().colors().element_hover)
            } else {
                None
            };

            let cell = div()
                .size_full()
                .when(
                    !this.settings.multiline_cells_effectively_enabled(),
                    |div| {
                        div.whitespace_nowrap()
                            .text_ellipsis()
                            .h(row_height)
                            .overflow_hidden()
                    },
                )
                .child(this.create_selectable_cell(
                    display_cell_id,
                    cell_id,
                    cell_content,
                    this.settings.vertical_alignment,
                    cx,
                ));

            elements.push(
                div()
                    .size_full()
                    .when_some(cell_bg, |div, color| div.bg(color))
                    .when(this.settings.show_debug_info, |parent| {
                        parent.child(div().text_color(row_identifier_text_color).child(
                            match table_cell {
                                TableCell::Real { position: pos, .. } => {
                                    format!("Bytes {}–{}", pos.start, pos.end)
                                }
                                TableCell::Virtual => "Virtual cell".into(),
                                TableCell::Generated(_) => "Generated cell".into(),
                            },
                        ))
                    })
                    .child(cell)
                    .into_any_element(),
            );
        }

        Some(elements)
    }
}
