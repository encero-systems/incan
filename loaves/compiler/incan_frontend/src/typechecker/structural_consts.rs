//! Producer-owned structural constant facts, shared by local descriptions and stored namespaces.

use std::{collections::HashSet, sync::Arc};

use incan_semantics_core::SemanticRegistryValue;

use super::{ConstDecl, TypeChecker, Visibility, const_eval::ConstEvalResult};

/// A checked value shares its payload across the checker, namespace row and installed dependency interface.
pub(crate) type StructuralConstValue = Result<Arc<SemanticRegistryValue>, String>;

/// Expansion belongs to one declaring module; unchecked source collection cannot read a consumer's scalar facts.
pub(super) struct StructuralConstContext {
    pub(super) expanding: HashSet<String>,
    pub(super) checked: bool,
}

impl StructuralConstContext {
    /// Begin one structural projection with explicit authority to read this module's evaluated numeric facts.
    pub(super) fn new(checked: bool) -> Self {
        Self {
            expanding: HashSet::new(),
            checked,
        }
    }
}

impl TypeChecker {
    /// Retain each public constant's structural result once after its ordinary const check. Nonstructural constants
    /// keep their type and refusal; an oversized structural value is refused here, at the producer declaration.
    pub(super) fn retain_structural_const(&mut self, konst: &ConstDecl) {
        if konst.visibility != Visibility::Public {
            return;
        }
        let value = self.build_structural_const(konst, &mut StructuralConstContext::new(true));
        let value = match value {
            Ok(value) => match structural_value_fits(&value) {
                Ok(()) => Ok(value),
                Err(()) => {
                    let message = self.structural_const_refusal(
                        &konst.name,
                        &format!(
                            "structural value exceeds the {} byte record budget",
                            internal_models_native::MAX_CHECKER_ROW_BYTES,
                        ),
                    );
                    self.errors.push(crate::diagnostics::CompileError::type_error(
                        message.clone(),
                        konst.value.span,
                    ));
                    Err(message)
                }
            },
            Err(reason) => Err(reason),
        };
        self.type_info
            .consts
            .structural_values
            .insert(konst.name.clone(), value);
    }

    /// Read a checked producer fact or classify the initializer through the checker's one structural grammar. Only a
    /// checked current provider may supply evaluated numeric facts; source collection uses parsed constants.
    pub(super) fn registry_const_value(&self, konst: &ConstDecl, checked: bool) -> StructuralConstValue {
        self.build_structural_const(konst, &mut StructuralConstContext::new(checked))
    }

    /// Expand one constant with its declaring scope and cycle set. Shared checked facts avoid rebuilding a snapshot
    /// when a namespace is sealed or another local descriptor names the same public constant.
    pub(super) fn build_structural_const(
        &self,
        konst: &ConstDecl,
        context: &mut StructuralConstContext,
    ) -> StructuralConstValue {
        // ---- A completed public constant already owns its checked snapshot ----
        if context.checked
            && let Some(value) = self.type_info.consts.structural_values.get(&konst.name)
        {
            return value.clone();
        }
        if !context.expanding.insert(konst.name.clone()) {
            return Err(self.structural_const_refusal(&konst.name, "registry descriptor const is cyclic"));
        }
        // ---- Initializers use only facts authorized by this declaring scope ----
        let value = if context.checked {
            self.type_info
                .evaluated_const_scalar(&konst.name)
                .or_else(|| {
                    self.const_eval_cache
                        .get(&konst.name)
                        .and_then(ConstEvalResult::published_scalar)
                })
                .and_then(super::ConstValue::registry_numeric_value)
        } else {
            None
        };
        let result = value.map_or_else(|| self.registry_structural_value_with_consts(&konst.value, context), Ok);
        context.expanding.remove(&konst.name);
        result
            .map(Arc::new)
            .map_err(|why| self.structural_const_refusal(&konst.name, &why))
    }

    /// Keep the original declaration's name and module in the same refusal for local and imported uses.
    fn structural_const_refusal(&self, name: &str, reason: &str) -> String {
        let module = self
            .current_module_path
            .as_ref()
            .map(|path| path.join("."))
            .unwrap_or_else(|| "<module>".into());
        format!("const `{name}` in module `{module}` is not a structural value: {reason}")
    }
}

/// Bound the complete retained value, including repeated nested payloads, with the existing checked-row budget.
/// Thirty-two bytes per node cover its tag, field and collection framing; text, bytes, names and map keys add their
/// actual byte lengths. The traversal borrows the value and stops on exhaustion, without encoding or copying it.
fn structural_value_fits(value: &SemanticRegistryValue) -> Result<(), ()> {
    let mut remaining = usize::try_from(internal_models_native::MAX_CHECKER_ROW_BYTES).map_err(|_| ())?;
    structural_value_budget(value, &mut remaining)
}

/// Charge one semantic node and its children to the producer's remaining record budget.
fn structural_value_budget(value: &SemanticRegistryValue, remaining: &mut usize) -> Result<(), ()> {
    use SemanticRegistryValue as Value;
    *remaining = remaining.checked_sub(32).ok_or(())?;
    let bytes = match value {
        Value::Int(_) | Value::Bool(_) | Value::None => 0,
        Value::Float(text) | Value::String(text) | Value::Type(text) => text.len(),
        Value::Bytes(bytes) => bytes.len(),
        Value::ConstRef(path) => {
            for name in path {
                *remaining = remaining.checked_sub(name.len().checked_add(8).ok_or(())?).ok_or(())?;
            }
            0
        }
        Value::Option(inner) => {
            structural_value_budget(inner, remaining)?;
            0
        }
        Value::List(items) => {
            for item in items {
                structural_value_budget(item, remaining)?;
            }
            0
        }
        Value::Dict(items) => {
            for (key, value) in items {
                structural_value_budget(key, remaining)?;
                structural_value_budget(value, remaining)?;
            }
            0
        }
        Value::Newtype { name, value } => {
            structural_value_budget(value, remaining)?;
            name.len()
        }
        Value::Model { name, fields } => {
            for (name, value) in fields {
                *remaining = remaining.checked_sub(name.len().checked_add(8).ok_or(())?).ok_or(())?;
                structural_value_budget(value, remaining)?;
            }
            name.len()
        }
    };
    *remaining = remaining.checked_sub(bytes).ok_or(())?;
    Ok(())
}
