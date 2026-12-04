//! Reader-facing names for the semantic type positions of checked API metadata.

use std::fmt;

use incan_semantics_core::{body_ir::NOMINAL_CARRIER_KEY_PREFIX, write_rust_type_with_nominal_names};

use super::CheckedApiMetadata;
use crate::library_manifest::{TypeRef, VisitTypeRefs};
use crate::symbols::diagnostic_nominal_name;
use crate::typechecker::{TypeCheckInfo, split_canonical_public_library_type_name};

/// Use the checker's diagnostic naming rule for internal nominal keys. Keep the existing API spelling of ordinary
/// names, including source aliases and the registry's collection names.
pub(super) fn api_nominal_name<'a>(name: &'a str, checked: &'a TypeCheckInfo) -> &'a str {
    if name.starts_with(NOMINAL_CARRIER_KEY_PREFIX) || split_canonical_public_library_type_name(name).is_some() {
        diagnostic_nominal_name(name, &checked.declarations.named_type_identities)
    } else {
        name
    }
}

/// Render checked nominal arguments inside a Rust type path while preserving the surrounding Rust spelling.
pub(super) fn api_rust_type_name<'a>(path: &'a str, checked: &'a TypeCheckInfo) -> impl fmt::Display + 'a {
    fmt::from_fn(move |f| write_rust_type_with_nominal_names(f, path, &|name| api_nominal_name(name, checked)))
}

/// Use declaration names throughout an API inspection report. Its type references describe signatures to readers.
/// A checked interface used for dependency admission must retain the original nominal keys.
pub fn present_checked_api_type_names(module: &mut CheckedApiMetadata, checked: &TypeCheckInfo) {
    module.visit_type_refs(&mut |ty| match ty {
        TypeRef::Named { name, .. } | TypeRef::Applied { name, .. } => {
            let presented = api_nominal_name(name, checked);
            if presented != name {
                *name = presented.to_owned();
            }
        }
        TypeRef::RustPath { path } if path.contains(NOMINAL_CARRIER_KEY_PREFIX) => {
            let presented = api_rust_type_name(path, checked).to_string();
            *path = presented;
        }
        _ => {}
    });
}
