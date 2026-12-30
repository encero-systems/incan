//! Move exact settled runtime metadata across the native receipt boundary without rerunning inference.

use super::{RuntimeRedirect, RuntimeRedirects};
use crate::runtime_requirements::RuntimeRequirement;
use incan_mir_plan_native::{
    capture_native_callee_kind, capture_native_identity, capture_native_type, restore_native_callee_kind,
    restore_native_identity, restore_native_type, source_span,
};
use internal_models::{NativeRuntimeRedirect, NativeRuntimeRedirects, NativeRuntimeRequirement};
use std::collections::BTreeMap;

impl RuntimeRedirects {
    /// Capture only request-local signature/index metadata; no native function or runtime body is visited.
    pub(crate) fn capture_receipt(&self) -> Result<NativeRuntimeRedirects, String> {
        let Self {
            entries,
            bindings,
            native,
            deferred,
            missing,
            externals_checked,
            futures_checked,
        } = self;
        Ok(NativeRuntimeRedirects {
            entries: entries
                .iter()
                .map(|(key, values)| {
                    Ok((
                        key.clone(),
                        values
                            .iter()
                            .map(|value| u64::try_from(*value).map_err(|why| why.to_string()))
                            .collect::<Result<_, String>>()?,
                    ))
                })
                .collect::<Result<_, String>>()?,
            bindings: bindings
                .iter()
                .map(|value| {
                    let RuntimeRedirect {
                        type_arguments,
                        replacement,
                        original,
                        path,
                    } = value;
                    Ok(NativeRuntimeRedirect {
                        type_arguments: type_arguments
                            .iter()
                            .map(capture_native_type)
                            .collect::<Result<_, _>>()?,
                        replacement: capture_native_callee_kind(replacement)?,
                        original: original.clone(),
                        path: path.clone(),
                    })
                })
                .collect::<Result<_, String>>()?,
            native: native.iter().map(|(key, value)| (key.clone(), *value)).collect(),
            deferred: deferred.iter().map(|(key, value)| (key.clone(), *value)).collect(),
            missing: missing
                .iter()
                .map(|value| {
                    let RuntimeRequirement {
                        canonical,
                        path,
                        span: incan_mir_plan_native::SourceSpan { file, line, column },
                    } = value;
                    Ok(NativeRuntimeRequirement {
                        canonical: canonical.as_ref().map(capture_native_identity).transpose()?,
                        path: path.clone(),
                        file: file.to_string(),
                        line: *line,
                        column: *column,
                    })
                })
                .collect::<Result<_, String>>()?,
            externals_checked: u64::try_from(*externals_checked).map_err(|why| why.to_string())?,
            futures_checked: u64::try_from(*futures_checked).map_err(|why| why.to_string())?,
        })
    }

    /// Restore settled decisions and their exact indexes, rejecting duplicate keys and out-of-range binding slots.
    pub(crate) fn restore_receipt(value: NativeRuntimeRedirects) -> Result<Self, String> {
        let bindings = value
            .bindings
            .into_iter()
            .map(|value| {
                Ok(RuntimeRedirect {
                    type_arguments: value
                        .type_arguments
                        .into_iter()
                        .map(restore_native_type)
                        .collect::<Result<_, _>>()?,
                    replacement: restore_native_callee_kind(value.replacement)?,
                    original: value.original,
                    path: value.path,
                })
            })
            .collect::<Result<Vec<_>, String>>()?;
        let mut entries = BTreeMap::new();
        for (key, values) in value.entries {
            let values = values
                .into_iter()
                .map(|value| usize::try_from(value).map_err(|why| why.to_string()))
                .collect::<Result<Vec<_>, _>>()?;
            if values.iter().any(|slot| *slot >= bindings.len()) || entries.insert(key, values).is_some() {
                return Err(
                    "native runtime index has duplicate keys or missing bindings; rebuild the native request".into(),
                );
            }
        }
        Ok(Self {
            entries,
            bindings,
            native: flags(value.native)?,
            deferred: flags(value.deferred)?,
            missing: value
                .missing
                .into_iter()
                .map(|value| {
                    Ok(RuntimeRequirement {
                        canonical: value.canonical.map(restore_native_identity).transpose()?,
                        path: value.path,
                        span: source_span(&value.file, value.line, value.column),
                    })
                })
                .collect::<Result<_, String>>()?,
            externals_checked: usize::try_from(value.externals_checked).map_err(|why| why.to_string())?,
            futures_checked: usize::try_from(value.futures_checked).map_err(|why| why.to_string())?,
        })
    }
}

/// Rebuild one settled flag index without silently merging duplicate names in a selected receipt.
fn flags(values: Vec<(String, bool)>) -> Result<BTreeMap<String, bool>, String> {
    let mut result = BTreeMap::new();
    for (key, value) in values {
        if result.insert(key, value).is_some() {
            return Err("native runtime flags contain a duplicate name; rebuild the native request".into());
        }
    }
    Ok(result)
}
