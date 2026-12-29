//! Adapt compiler-owned native paths at the source-built typed record boundary.

use std::path::{Path, PathBuf};

use super::{DriverError, Inputs, InstalledNative, Recipe, refusal};

/// Refuse unrepresentable paths rather than changing the file selected by native authority.
pub(crate) fn path(path: &Path) -> Result<String, DriverError> {
    path.to_str()
        .map(str::to_owned)
        .ok_or_else(|| refusal("native handoff path is not UTF-8"))
}

/// Convert one optional native location without manufacturing an empty path.
pub(crate) fn optional(path: Option<&Path>) -> Result<Option<String>, DriverError> {
    path.map(self::path).transpose()
}

/// Move an owned typed path back into the compiler's native path representation.
pub(crate) fn paths(paths: Vec<String>) -> Vec<PathBuf> {
    paths.into_iter().map(PathBuf::from).collect()
}

/// Project each selected path once at the native boundary.
pub(crate) fn path_list<'a>(paths: impl IntoIterator<Item = &'a PathBuf>) -> Result<Vec<String>, DriverError> {
    paths.into_iter().map(|item| path(item)).collect()
}

/// Preserve ordered extern names and their exact selected native paths.
pub(crate) fn bindings(bindings: &[(String, PathBuf)]) -> Result<Vec<(String, String)>, DriverError> {
    bindings
        .iter()
        .map(|(name, file)| Ok((name.clone(), path(file)?)))
        .collect()
}

/// Preserve each input's path and independently observed generation.
pub(crate) fn inputs(inputs: &Inputs) -> Result<Vec<(String, String)>, DriverError> {
    inputs
        .iter()
        .map(|(file, stamp)| Ok((path(file)?, stamp.clone())))
        .collect()
}

/// Restore selected native bindings without rereading or decoding their records.
pub(crate) fn native_bindings(bindings: Vec<(String, String)>) -> Vec<(String, PathBuf)> {
    bindings
        .into_iter()
        .map(|(name, file)| (name, PathBuf::from(file)))
        .collect()
}

/// Restore the producer's observations for the unchanged selected-input admission.
pub(crate) fn native_inputs(inputs: Vec<(String, String)>) -> Inputs {
    inputs
        .into_iter()
        .map(|(file, stamp)| (PathBuf::from(file), stamp))
        .collect()
}

/// Record the installation selected by Oven, preserving the native set's deterministic order.
pub(super) fn installed(value: &InstalledNative) -> Result<internal_models::CarrierInstalled, DriverError> {
    Ok(internal_models::CarrierInstalled {
        store: optional(value.store.as_deref())?,
        home: optional(value.home.as_deref())?,
        externs: value.externs.iter().cloned().collect(),
        tools: path_list(&value.tools)?,
    })
}

/// Restore the installation facts without granting any new path or executable.
pub(super) fn native_installed(value: internal_models::CarrierInstalled) -> InstalledNative {
    InstalledNative {
        store: value.store.map(PathBuf::from),
        home: value.home.map(PathBuf::from),
        externs: value.externs.into_iter().collect(),
        tools: paths(value.tools),
    }
}

/// Carry the independently selected recipe directly in the production request.
pub(super) fn recipe(value: &Recipe) -> Result<internal_models::CarrierRecipe, DriverError> {
    Ok(internal_models::CarrierRecipe {
        key: value.key.clone(),
        inputs: inputs(&value.inputs)?,
        linker: optional(value.linker.as_deref())?,
    })
}

/// Reopen a recipe already admitted by the current record codec.
pub(super) fn native_recipe(value: internal_models::CarrierRecipe) -> Recipe {
    Recipe {
        key: value.key,
        inputs: native_inputs(value.inputs),
        linker: value.linker.map(PathBuf::from),
    }
}
