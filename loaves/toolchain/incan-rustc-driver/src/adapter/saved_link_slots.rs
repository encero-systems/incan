//! Local placement of selected ordinary-link products under the compiler's incremental holder.

use std::{
    collections::BTreeMap,
    fs::File,
    io::{Read, Write},
    path::{Component, Path, PathBuf},
};

use internal_models_bindings::{RowRecord, Value};
use internal_models_native::crumb_rows::{ModelField, decode_rows, encode_rows, model_description, required_value};

pub(super) const LOCATOR: &str = ".incan-saved-link-slots.crumb";
const SELECTOR: &[u8] = b"linksr\0";
const FIELD: &[u8] = b"slots_";
const MAX_BYTES: i64 = 4 * 1024 * 1024;

/// At most one collection of placed products travels with the local incremental root.
#[derive(Default)]
pub(super) struct SavedSlots(BTreeMap<String, BTreeMap<String, PathBuf>>);

impl SavedSlots {
    /// Read optional local placements without assuming they belong to the independently selected link.
    pub(super) fn read(root: &Path) -> Option<Self> {
        let mut bytes = Vec::new();
        File::open(root.join(LOCATOR))
            .ok()?
            .take(u64::try_from(MAX_BYTES).ok()? + 1)
            .read_to_end(&mut bytes)
            .ok()?;
        let mut rows = decode_rows(&bytes, &vec![description()], MAX_BYTES).ok()?;
        let row = rows.pop().filter(|row| row.key == SELECTOR && rows.is_empty())?;
        let Value::Record(mut fields) = row.value else {
            return None;
        };
        let field = fields
            .pop()
            .filter(|field| field.identity == FIELD && fields.is_empty())?;
        let Value::List(entries) = field.value else { return None };
        let mut slots = Self::default();
        for entry in entries {
            let Value::Tuple(items) = entry else { return None };
            let [Value::Text(name), Value::Text(digest), Value::Text(session)] = <[Value; 3]>::try_from(items).ok()?
            else {
                return None;
            };
            let session = PathBuf::from(session);
            if !session_path(&session) || slots.0.entry(name).or_default().insert(digest, session).is_some() {
                return None;
            }
        }
        Some(slots)
    }

    /// Find a candidate session only for the selected logical product.
    pub(super) fn session(&self, name: &str, digest: &str) -> Option<&Path> {
        self.0.get(name)?.get(digest).map(PathBuf::as_path)
    }

    /// Keep a relative finalized session for this exact name and selected content digest.
    pub(super) fn insert(&mut self, name: &str, digest: &str, session: &Path) {
        if session_path(session) {
            self.0
                .entry(name.to_owned())
                .or_default()
                .insert(digest.to_owned(), session.to_owned());
        }
    }

    /// Replace the previous local selection under the same incremental holder after its new placement is known.
    pub(super) fn publish(self, root: &Path) -> Result<(), String> {
        let entries = self
            .0
            .into_iter()
            .flat_map(|(name, digests)| {
                digests.into_iter().map(move |(digest, session)| {
                    let session = session
                        .into_os_string()
                        .into_string()
                        .map_err(|_| "saved slot path is not UTF-8")?;
                    Ok(Value::Tuple(vec![
                        Value::Text(name.clone()),
                        Value::Text(digest),
                        Value::Text(session),
                    ]))
                })
            })
            .collect::<Result<Vec<_>, String>>()?;
        let row = RowRecord {
            key: SELECTOR.to_vec(),
            value: Value::Record(vec![required_value(FIELD, Value::List(entries))]),
        };
        let bytes = encode_rows(&description(), vec![row], MAX_BYTES)?;
        let mut pending = tempfile::NamedTempFile::new_in(root).map_err(|error| error.to_string())?;
        pending.write_all(&bytes).map_err(|error| error.to_string())?;
        crate::adapter::publish_staged(pending, &root.join(LOCATOR)).map_err(|error| error.to_string())?;
        Ok(())
    }
}

/// A stored placement has exactly the crate and finalized-session components of a rustc incremental directory.
fn session_path(path: &Path) -> bool {
    let mut parts = path.components();
    matches!(
        (parts.next(), parts.next(), parts.next()),
        (Some(Component::Normal(_)), Some(Component::Normal(_)), None)
    ) && super::finalized_name(path)
}

/// The local codec describes exact product identities and their relative placement.
fn description() -> internal_models_bindings::Description {
    model_description(
        SELECTOR,
        "compiler.native.saved-link-slots/1",
        &[ModelField::new(FIELD, "slots", "list<tuple<string,string,string>>")],
    )
}
