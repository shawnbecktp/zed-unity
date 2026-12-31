//! Table Cell Rendering

use gpui::{AnyElement, ClipboardItem, ElementId, MouseButton, StatefulInteractiveElement};
use ui::{Color, Divider, Label, LabelSize, SharedString, Tooltip, div, prelude::*};

use crate::{
    TableView, settings::VerticalAlignment, table_data_engine::Cell, types::DisplayCellId,
};

/// Adds a right-click-to-copy handler and a tooltip showing `text` plus `hint`
/// (e.g. "Right click to copy content") to a `Stateful` element.
pub(crate) fn with_copy_on_right_click<E: StatefulInteractiveElement>(
    element: E,
    text: SharedString,
    hint: &'static str,
) -> E {
    element
        .on_mouse_down(MouseButton::Right, {
            let text_to_copy = text.clone();
            move |_event, _window, cx| {
                cx.stop_propagation();
                cx.write_to_clipboard(ClipboardItem::new_string(text_to_copy.to_string()));
            }
        })
        .tooltip(Tooltip::element(move |_window, cx| {
            v_flex()
                .gap_1()
                .child(div().font_buffer(cx).child(text.clone()))
                .child(Divider::horizontal())
                .child(Label::new(hint).size(LabelSize::Small).color(Color::Muted))
                .into_any_element()
        }))
}

impl TableView {
    /// Create selectable table cell with mouse event handlers.
    pub(crate) fn create_selectable_cell(
        &self,
        display_cell_id: DisplayCellId,
        cell: Cell,
        cell_content: SharedString,
        vertical_alignment: VerticalAlignment,
        cx: &Context<TableView>,
    ) -> AnyElement {
        let hint = if self.sheet.as_ref().is_some_and(|sheet| sheet.editable()) {
            "Double-click to edit · Right-click to copy"
        } else {
            "Right-click to copy"
        };
        create_table_cell(display_cell_id, cell_content, vertical_alignment, hint, cx)
            .debug_selector(|| {
                format!(
                    "sheet-cell-{}-{}",
                    display_cell_id.row.0, display_cell_id.col.0
                )
            })
            .when(self.sheet.is_some(), |div| {
                div.on_click(
                    cx.listener(move |view, event: &gpui::ClickEvent, window, cx| {
                        view.click_cell(cell, event.click_count() > 1, window, cx);
                    }),
                )
            })
            .into_any_element()
    }
}

/// Create styled table cell div element.
fn create_table_cell(
    display_cell_id: DisplayCellId,
    cell_content: SharedString,
    vertical_alignment: VerticalAlignment,
    hint: &'static str,
    cx: &Context<'_, TableView>,
) -> gpui::Stateful<Div> {
    let cell = div()
        .id(ElementId::NamedInteger(
            format!("table-display-cell-{}", *display_cell_id.row).into(),
            *display_cell_id.col as u64,
        ))
        .flex()
        .size_full()
        .px_1()
        .border_color(cx.theme().colors().border_variant)
        .map(|div| match vertical_alignment {
            VerticalAlignment::Top => div.items_start(),
            VerticalAlignment::Center => div.items_center(),
        })
        .font_buffer(cx);
    with_copy_on_right_click(cell, cell_content.clone(), hint).child(div().child(cell_content))
}
