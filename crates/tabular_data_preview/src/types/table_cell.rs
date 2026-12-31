use std::ops::Range;
use ui::SharedString;

/// Byte offsets in the immutable snapshot this table was parsed from.
pub type CellContentSpan = Range<usize>;

/// A table cell with its content and position in the source buffer
#[derive(Clone, Debug)]
pub enum TableCell {
    /// Cell existing in the source data
    Real {
        /// Position of this cell in the source buffer
        position: CellContentSpan,
        /// Cached display value (for performance)
        cached_value: SharedString,
    },
    /// Display text without a source span, used for generated column headings.
    Generated(SharedString),
    /// Virtual cell, created to pad malformed row
    Virtual,
}

impl TableCell {
    pub fn from_buffer_position(content: SharedString, start: usize, end: usize) -> Self {
        Self::Real {
            position: start..end,
            cached_value: content,
        }
    }

    /// Get the display value for this cell
    pub fn display_value(&self) -> Option<&SharedString> {
        match self {
            TableCell::Real { cached_value, .. } => Some(cached_value),
            TableCell::Generated(value) => Some(value),
            TableCell::Virtual => None,
        }
    }
}
