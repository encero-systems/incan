//! KeyError formatting for dictionary lookups. The lookup borrows the key and calls its formatter only on a miss.

use incan_lang::lang::derives::DeriveId;
use incan_mir_plan_native::{
    Callee, CalleeKind, ExternalFunction, Function, Local, Operand, Parameter, PlanType, RvalueKind, SourceSpan,
    TerminatorKind, Unwind, assign, block, is_carrier_index, list_leaf_type, place, tuple_element_type,
};

use incan_semantics_core::body_ir::{EnumDeclaration, NominalDeclaration};
use incan_semantics_core::semantic_digest::semantic_digest;

use crate::closure_evaluator::LiftedDeclaration;
use crate::decls::has_derive;
use crate::frame::{Builder, read_place, temporary, text_literal};
use crate::plan_indices::table_position;

/// Identify formatter functions when adopting the compiler-generated helpers from a lifted frame.
pub(crate) fn is_dictionary_key_formatter(frame: &str, function: &Function) -> bool {
    function
        .name
        .strip_prefix(frame)
        .is_some_and(|suffix| suffix.starts_with("__incan_dictionary_key_text_"))
}

/// The exact lookup probe and callback signature from the operation's native declaration.
struct DictionaryProbe<'a> {
    key: &'a PlanType,
    reference: &'a PlanType,
}

impl<'a> DictionaryProbe<'a> {
    /// Select only dictionary operations whose native signature explicitly requires a missing-key formatter.
    fn from_lookup(lookup: &'a ExternalFunction) -> Result<Option<Self>, String> {
        let slot = match lookup.path.as_str() {
            "incan_native_runtime::get_dict_with_key_text" | "incan_native_runtime::borrow_mut_dict_with_key_text" => 0,
            "incan_std_primitives::collections::dict_get_with_key_text" => 1,
            _ => return Ok(None),
        };
        let Some(PlanType::FunctionPointer(types)) = lookup.parameters.last() else {
            return Err("keyed dictionary operation has no formatter parameter".into());
        };
        let [reference, PlanType::String] = types.as_slice() else {
            return Err("keyed dictionary operation has an invalid formatter signature".into());
        };
        let key = lookup
            .type_arguments
            .get(slot)
            .ok_or("keyed dictionary operation has no probe type")?;
        Ok(Some(Self { key, reference }))
    }

    /// Keep a text probe on its existing Rust string-copy ABI.
    fn external(&self, span: &SourceSpan) -> Option<ExternalFunction> {
        let path = match self.reference {
            PlanType::StrRef => "incan_native_runtime::clone_text_slice",
            PlanType::StringRef => "incan_native_runtime::clone_text",
            _ => return None,
        };
        Some(ExternalFunction {
            path: path.into(),
            type_arguments: Vec::new(),
            parameters: vec![self.reference.clone()],
            return_type: PlanType::String,
            span: span.clone(),
        })
    }

    /// Name the same typed formatter in the checked declaration and executable body.
    fn name(&self, owner: &str) -> Result<String, String> {
        let digest = semantic_digest(self.reference).map_err(|why| why.to_string())?;
        Ok(format!(
            "{owner}__incan_dictionary_key_text_{}",
            digest.trim_start_matches("sha256:")
        ))
    }

    /// Choose formatting from the closed key type and retain the precise effect in the helper header.
    fn local(
        &self,
        name: String,
        nominals: &[NominalDeclaration],
        enums: &[EnumDeclaration],
        span: &SourceSpan,
    ) -> DictionaryKeyFormatter {
        let format = key_format(nominals, enums, self.key);
        let (carrier, debug) = format.map_or((PlanType::StrRef, false), |debug| (self.reference.clone(), debug));
        DictionaryKeyFormatter {
            name,
            parameters: [Parameter {
                name: "__incan_key".into(),
                ty: self.reference.clone(),
                span: span.clone(),
            }],
            span: span.clone(),
            effect: Callee {
                kind: CalleeKind::FormatValue(carrier, debug),
                span: span.clone(),
            },
            uses_probe: format.is_some(),
        }
    }
}

/// A missing-key function whose signature and effect are known before the dictionary lookup is emitted.
#[derive(serde::Serialize, serde::Deserialize)]
pub(crate) struct DictionaryKeyFormatter {
    name: String,
    parameters: [Parameter; 1],
    span: SourceSpan,
    effect: Callee,
    uses_probe: bool,
}

impl DictionaryKeyFormatter {
    /// Lend the native helper declaration without constructing its body.
    pub(crate) fn signature(&self) -> crate::OrdinaryFrameSignature<'_> {
        crate::OrdinaryFrameSignature {
            name: &self.name,
            parameters: &self.parameters,
            yield_parameter: None,
            return_type: &PlanType::String,
            span: &self.span,
            is_async: false,
            attributes: &[],
            signature_lifetimes: &[],
            generic_loans: &[],
            retained_result_source: -1,
            injected_call: None,
            native_effects: crate::NativeFrameEffects::independent(std::slice::from_ref(&self.effect)),
            rust_items: &[],
            future_callee: None,
        }
    }

    /// Emit the already selected missing-key formatting operation.
    fn lower(self) -> Function {
        let span = &self.span;
        let operand = if self.uses_probe {
            read_place(place(1, span), false, span)
        } else {
            text_literal("<key>", span)
        };
        let call = TerminatorKind::Call(self.effect, vec![operand], place(0, span), 1, Unwind::Continue);
        let locals = [PlanType::String, self.parameters[0].ty.clone()]
            .into_iter()
            .map(|ty| Local { ty, span: span.clone() })
            .collect();
        Function::new(
            self.name,
            Vec::from(self.parameters),
            PlanType::String,
            locals,
            vec![
                block(Vec::new(), call, span),
                block(Vec::new(), TerminatorKind::Return, span),
            ],
            span.clone(),
        )
    }
}

/// Add the formatter requirements of this body's already selected keyed operations.
pub(crate) fn declare_key_formatters(
    owner: &str,
    nominals: &[NominalDeclaration],
    enums: &[EnumDeclaration],
    externals: &mut Vec<ExternalFunction>,
    helpers: &mut Vec<LiftedDeclaration>,
) -> Result<(), String> {
    let mut additional = Vec::new();
    let mut names = std::collections::BTreeSet::new();
    for lookup in externals.iter() {
        let Some(probe) = DictionaryProbe::from_lookup(lookup)? else {
            continue;
        };
        if let Some(external) = probe.external(&lookup.span) {
            if names.insert(external.path.clone()) {
                additional.push(external);
            }
        } else {
            let name = probe.name(owner)?;
            if names.insert(name.clone()) {
                helpers.push(LiftedDeclaration::DictionaryKey(probe.local(
                    name,
                    nominals,
                    enums,
                    &lookup.span,
                )));
            }
        }
    }
    externals.extend(additional);
    Ok(())
}

/// Materialize the native callback for the exact selected lookup operation.
pub(crate) fn dictionary_key_text(
    builder: &mut Builder,
    lookup: &ExternalFunction,
    span: &SourceSpan,
) -> Result<Option<Operand>, String> {
    let Some(probe) = DictionaryProbe::from_lookup(lookup)? else {
        return Ok(None);
    };
    let (name, callee) = if let Some(external) = probe.external(span) {
        let name = external.path.clone();
        builder.externals.push(external);
        (name.clone(), CalleeKind::External(name))
    } else {
        let name = probe.name(&builder.name)?;
        if !builder.synthesized.iter().any(|function| function.name == name) {
            let formatter = probe.local(name.clone(), builder.nominals(), builder.enums(), span);
            builder.synthesized.push(formatter.lower());
        }
        (name.clone(), CalleeKind::Planned(name))
    };
    let signature = vec![probe.reference.clone(), PlanType::String];
    let item = temporary(builder, PlanType::FunctionItem(name, signature.clone()), span);
    builder.emit(assign(
        item.clone(),
        RvalueKind::FunctionItem(Callee {
            kind: callee,
            span: span.clone(),
        }),
        span,
    ));
    let pointer = temporary(builder, PlanType::FunctionPointer(signature), span);
    builder.emit(assign(
        pointer.clone(),
        RvalueKind::ReifyFunction(read_place(item, false, span)),
        span,
    ));
    Ok(Some(read_place(pointer, false, span)))
}

/// The missing-key callback borrows the exact checked probe and returns an owned message.
pub(crate) fn formatter_pointer(reference: PlanType) -> PlanType {
    PlanType::FunctionPointer(vec![reference, PlanType::String])
}

/// Preserve Display spellings where available, use structural Debug for tuples, and label keys with neither trait.
fn key_format(nominals: &[NominalDeclaration], enums: &[EnumDeclaration], key: &PlanType) -> Option<bool> {
    match key {
        PlanType::Model(index, _) => {
            let derives = &nominals[table_position(*index)].derives;
            if has_derive(derives, DeriveId::Display) {
                Some(false)
            } else {
                has_derive(derives, DeriveId::Debug).then_some(true)
            }
        }
        PlanType::Enum(index, _) if !is_carrier_index(*index) => {
            has_derive(&enums[table_position(*index)].derives, DeriveId::Debug).then_some(true)
        }
        PlanType::String | PlanType::NativeStr | PlanType::FrozenStr | PlanType::Decimal => Some(false),
        PlanType::Tuple(elements) => elements
            .iter()
            .all(|element| key_format(nominals, enums, &tuple_element_type(element)).is_some())
            .then_some(true),
        PlanType::List(leaf, _) => key_format(nominals, enums, &list_leaf_type(leaf))
            .is_some()
            .then_some(true),
        PlanType::Unit | PlanType::FrozenBytes => Some(true),
        _ if crate::numerics::numeric_carrier(key) || *key == PlanType::Bool => Some(false),
        _ => None,
    }
}
