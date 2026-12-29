//! Prepared codecs for independently selected namespace warnings and stored-callable evidence.

use std::sync::LazyLock;

use incan_frontend::diagnostics::CompileError;
use incan_frontend::typechecker::{StoredCallableEvidence, namespace_auxiliary as projection, to_atom, to_cell};
use internal_models_native::namespace_rows::encode_prepared_checked_item;
use internal_models_native::{NamespaceAtom, PreparedWireReader, decode_prepared_checked_item};

const WARNINGS_ROOT: &[u8] = b"nswarn\0";
const CALLABLE_ROOT: &[u8] = b"nscall\0";

/// One immutable model and its standard bare-item form identity, prepared once for this driver generation.
struct Model {
    reader: PreparedWireReader,
    form: Vec<u8>,
}

static WARNINGS: LazyLock<Result<Model, String>> = LazyLock::new(|| {
    Model::prepare(
        internal_models::prepare_namespace_warnings()?,
        WARNINGS_ROOT,
        to_atom(projection::warnings_value(&[])?),
    )
});
static CALLABLES: LazyLock<Result<Model, String>> = LazyLock::new(|| {
    Model::prepare(
        internal_models::prepare_namespace_callable_evidence()?,
        CALLABLE_ROOT,
        to_atom(projection::callable_value(&StoredCallableEvidence::default())),
    )
});

impl Model {
    /// Derive the standard form header from the model's valid empty row, without inspecting any request payload.
    fn prepare(reader: PreparedWireReader, root: &[u8], empty: NamespaceAtom) -> Result<Self, String> {
        let encoded = encode_prepared_checked_item(&reader, root, &empty)?;
        Ok(Self {
            reader,
            form: item_form(&encoded)?.to_vec(),
        })
    }

    /// Check only the bounded standard form header before the single typed admission traverses selected fields.
    fn read(&self, root: &[u8], kind: &str, bytes: &[u8]) -> Result<NamespaceAtom, String> {
        let form = item_form(bytes).map_err(|error| format!("{kind}: {error}"))?;
        if form != self.form {
            return Err(format!(
                "{kind} selected form {} differs from supported form {}",
                hex::encode(form),
                hex::encode(&self.form)
            ));
        }
        decode_prepared_checked_item(&self.reader, root, bytes)
    }
}

/// Select the standard bare-item format, root selector and closure digest without reading any value cells.
fn item_form(bytes: &[u8]) -> Result<&[u8], String> {
    // These compiler-owned roots have a seven-byte K and therefore a one-byte, shortest length prefix.
    if bytes.get(..2) != Some(&[1, 7]) {
        return Err("expected a standard typed compiler item (format 1, seven-byte root)".into());
    }
    bytes
        .get(..41)
        .ok_or_else(|| "truncated typed compiler item form".into())
}

/// The immutable schema and closure cache belong to this driver generation, never to a stored record.
fn model(value: &'static LazyLock<Result<Model, String>>) -> Result<&'static Model, String> {
    value.as_ref().map_err(Clone::clone)
}

/// Encode the selected diagnostic group once under its fixed Incan model, without repeating the dictionary.
pub(super) fn write_warnings(value: &[CompileError]) -> Result<Vec<u8>, String> {
    encode_prepared_checked_item(
        &model(&WARNINGS)?.reader,
        WARNINGS_ROOT,
        &to_atom(projection::warnings_value(value)?),
    )
}

/// Decode only the selected diagnostic group; the owning namespace's interface and bodies remain unopened.
pub(super) fn read_warnings(bytes: &[u8]) -> Result<Vec<CompileError>, String> {
    projection::restore_warnings(
        to_cell(model(&WARNINGS)?.read(WARNINGS_ROOT, "namespace warnings", bytes)?).map_err(String::from)?,
    )
}

/// Encode exactly the checked callable facts witnessed by the positioned namespace.
pub(super) fn write_callable(value: &StoredCallableEvidence) -> Result<Vec<u8>, String> {
    encode_prepared_checked_item(
        &model(&CALLABLES)?.reader,
        CALLABLE_ROOT,
        &to_atom(projection::callable_value(value)),
    )
}

/// Admit the selected callable model before restoring its four typed row groups.
pub(super) fn read_callable(bytes: &[u8]) -> Result<StoredCallableEvidence, String> {
    projection::restore_callable(
        to_cell(model(&CALLABLES)?.read(CALLABLE_ROOT, "namespace callable evidence", bytes)?).map_err(String::from)?,
    )
}
