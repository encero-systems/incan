//! Project the checked erased-callback ABI with its native access and capture obligations.

use incan_frontend::library_manifest::{ParamKindExport, TypeRef};
use incan_semantics_core::{MUTABLE_CALLABLE_STORAGE, OWNED_CALLABLE_STORAGE};

/// A checked argument's callable inputs and output, excluding its storage wrapper.
pub(crate) struct Callback<'a> {
    inputs: &'a [TypeRef],
    result: &'a TypeRef,
}

impl<'a> Callback<'a> {
    /// Accept only an authored callable argument or its checked native owning storage.
    pub(crate) fn checked(ty: &'a TypeRef) -> Option<Self> {
        let callable = match ty {
            TypeRef::Applied {
                name,
                args,
                origin: None,
            } if matches!(name.as_str(), OWNED_CALLABLE_STORAGE | MUTABLE_CALLABLE_STORAGE) => {
                let [callable] = args.as_slice() else { return None };
                callable
            }
            other => other,
        };
        let TypeRef::Function { params, return_type } = callable else {
            return None;
        };
        Some(Self {
            inputs: params,
            result: return_type,
        })
    }

    /// Spell callback slots through the provider's ordinary checked Rust type projection.
    pub(crate) fn signature(
        &self,
        render: impl Fn(&TypeRef) -> Result<String, String>,
    ) -> Result<(Vec<String>, String), String> {
        let inputs = self
            .inputs
            .iter()
            .map(|input| match input {
                TypeRef::SignatureParam {
                    kind: ParamKindExport::Normal,
                    has_default: false,
                    is_mut: false,
                    inner,
                    ..
                } => render(inner),
                TypeRef::MutParam { inner } => render(inner).map(|name| format!("&mut {name}")),
                TypeRef::SignatureParam { .. } => {
                    Err("callable invocation requires fixed, checked Rust Fn argument slots".into())
                }
                other => render(other),
            })
            .collect::<Result<_, _>>()?;
        Ok((inputs, render(self.result)?))
    }

    /// Use the native item's checked owning callback view. The generated wrapper coerces the host value to its exact
    /// Rust trait object, so metadata alone does not grant an unsupported call.
    pub(crate) fn argument_type(
        &self,
        native: &str,
        render: impl Fn(&TypeRef) -> Result<String, String>,
    ) -> Result<String, String> {
        let (outer, object) = native.split_once('<').ok_or_else(missing_contract)?;
        if outer.rsplit("::").next() != Some("View") {
            return Err(missing_contract());
        }
        let (access, capture) = if object.contains("Shared<") || object.contains("Shared(") {
            ("Fn", " + Clone + Send + Sync + 'static")
        } else if object.contains("Mutable<") || object.contains("Mutable(") {
            ("FnMut", " + Send")
        } else if object.contains("FnMut<") || object.contains("FnMut(") {
            ("FnMut", "")
        } else {
            return Err(missing_contract());
        };
        let (inputs, output) = self.signature(render)?;
        Ok(format!("impl {access}({}) -> {output}{capture}", inputs.join(", ")))
    }
}

/// Diagnose the missing checked invocation boundary without guessing the callback's access mode.
fn missing_contract() -> String {
    "callable invocation requires the native parameter's checked Fn, FnMut, or FnOnce contract".into()
}

/// Transfer the host environment to the same owning view as the defining native function.
pub(crate) fn argument(binding: &str) -> String {
    let view = crate::cloneable_closures::sdk_name("View");
    format!("::{view}(::std::boxed::Box::new({binding}))")
}
