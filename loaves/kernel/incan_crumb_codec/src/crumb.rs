//! Native Crumb encoders and semantic row operations shared across Loaves.

#[path = "crumb/encoders.rs"]
mod encoders;

#[path = "crumb/semantic_blocks.rs"]
pub mod blocks;
#[path = "crumb/semantic_column_access.rs"]
pub mod column_access;
#[path = "crumb/semantic_columns.rs"]
pub mod columns;
#[path = "crumb/semantic_envelope.rs"]
mod envelope;
#[path = "crumb/semantic_hash.rs"]
pub mod hash;
#[path = "crumb/semantic_row_cells.rs"]
pub mod row_cells;
#[path = "crumb/semantic_row_cursor.rs"]
pub mod row_cursor;
#[path = "crumb/semantic_row_items.rs"]
pub mod row_items;
#[path = "crumb/semantic_row_list.rs"]
pub mod row_list;
#[path = "crumb/semantic_row_lookup.rs"]
mod row_lookup;
#[path = "crumb/semantic_row_write.rs"]
pub mod row_write;
#[path = "crumb/semantic_rows.rs"]
pub mod rows;

pub use encoders::{
    Encoded, encode_integer_unsigned, encode_native_signed, encode_native_unsigned, frame, recorded_length, wide_count,
};
