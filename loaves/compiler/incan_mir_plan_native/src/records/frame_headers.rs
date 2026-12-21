//! One source's retained frame headers, each row lent from its page only when a build asks for that frame.
//!
//! A row is a plan-function record whose function holds what the frame declares, as
//! [`Function::declaration`](crate::Function::declaration) selects it. The page adds the key each row is read by.

use std::collections::BTreeMap;

use internal_models_bindings::{MappedView, complete_view, take_mapped_bytes};
use internal_models_native::record_lengths::record_length;

use crate::wire::{
    Schema, Shape, ShapeBody, Wire, admit_root_view, encode_graph_row, field, read_list, required, text,
};

/// The root selector of one source's frame headers.
const FRAME_HEADERS_ROOT: &[u8] = b"frmhds\x00";
static FRAME_HEADERS: Shape = Shape {
    selector: FRAME_HEADERS_ROOT,
    path: "incan.native-frame-headers/1",
    body: ShapeBody::Record(&[
        field(b"header", "headers", "list<binary>"),
        field(b"keys__", "keys", "list<string>"),
    ]),
};
static FRAME_HEADERS_SCHEMA: Schema = Schema::new(&[&FRAME_HEADERS]);

/// Encode one source's headers under their keys.
pub fn encode_frame_headers<'a>(headers: impl Iterator<Item = (&'a str, &'a [u8])>) -> Result<Vec<u8>, String> {
    let (keys, rows) = headers
        .map(|(key, row)| (Wire::Text(key.to_owned()), Wire::Binary(row.to_vec())))
        .unzip();
    encode_graph_row(
        FRAME_HEADERS_ROOT,
        &FRAME_HEADERS_SCHEMA,
        vec![
            required(b"header", Wire::List(rows)),
            required(b"keys__", Wire::List(keys)),
        ],
    )
}

/// Index one source's headers by key without reading any row.
pub fn read_frame_headers(mut encoded: Vec<u8>) -> Result<BTreeMap<String, MappedView>, String> {
    let owner = take_mapped_bytes(&mut encoded)?;
    let view = complete_view(&owner).ok_or("frame header page has no complete view")?;
    let mut page = admit_root_view(&view, FRAME_HEADERS_ROOT, &FRAME_HEADERS_SCHEMA, "frame header page")?;
    let keys = read_list(&page.row.read_field(b"keys__")?, text)?;
    let rows = page.binary_list_views(b"header", record_length(keys.len()))?;
    let count = keys.len();
    let headers: BTreeMap<_, _> = keys.into_iter().zip(rows).collect();
    if headers.len() != count {
        return Err("frame header page repeats a key".into());
    }
    Ok(headers)
}
