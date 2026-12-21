//! The native declaration of a lifted checked closure evaluator.

use std::sync::Arc;

use incan_mir_plan_native::operation_recipe::FrameOperationTable;
use incan_mir_plan_native::{BasicBlock, Callee, EnumDeclaration, Function, Local, Parameter, PlanType, SourceSpan};
use incan_semantics_core::HirSourceSpan;
use internal_models_native::namespace_nominal_records::ClosureFrameFacts;

use crate::OrdinaryFrameSignature;
use crate::callable_values::CallableArgumentMode;
use crate::checked_values::indexed_location;
use crate::closure_constructor::ClosureConstructor;
use crate::closure_lifting::lifted_closure_name;
use crate::closures::{BorrowedCallableForwarder, PointerForwarder, callable_signature, closure_arguments};
use crate::helper_sites::HelperSite;
use crate::partial_callables::with_supplied_flags;
use crate::statements::is_owned_callable;
use crate::static_field_writer::StaticFieldWriter;
use crate::static_guards::GuardedReadSignature;
use crate::static_projection_forwarder::StaticProjectionForwarder;

/// A checked helper header whose executable is produced with its enclosing frame.
#[derive(serde::Serialize, serde::Deserialize)]
pub(crate) enum LiftedDeclaration {
    Evaluator(ClosureEvaluator),
    /// The boxed future constructor issued at a checked call site.
    BoxFuture(crate::async_::BoxedFutureDeclaration),
    ItemAdapter(crate::callable_item_declarations::ItemAdapter),
    OptionalAdapter(crate::callable_optionals::OptionalAdapterHeader),
    Constructor(ClosureConstructor),
    BorrowedArgument(BorrowedCallableForwarder),
    PointerForwarder(PointerForwarder),
    StaticProjection(StaticProjectionForwarder),
    /// The forwarder that calls a standard library method on a computed static under its guard.
    StaticSdk(crate::static_sdk_forwarder::StaticSdkForwarder),
    StaticFieldWriter(StaticFieldWriter),
    StaticCollectionRead(GuardedReadSignature),
    /// A keyed lookup callback chosen by its checked probe ABI.
    DictionaryKey(crate::dictionary_key_text::DictionaryKeyFormatter),
    /// A comparison between a baked key and the borrowed source key used to probe it.
    FrozenKey(crate::frozen_key_probes::FrozenKeyPredicate),
    /// The lifted mapper of a checked generator of owned models.
    ModelMapStep(crate::generator_adapters::ModelMapStep),
}

impl LiftedDeclaration {
    /// Place the evaluator's helper references while the declaration still owns its typed table exclusively.
    pub(crate) fn scoped_operations_mut(&mut self) -> Result<Option<&mut FrameOperationTable>, String> {
        let Self::Evaluator(evaluator) = self else {
            return Ok(None);
        };
        evaluator
            .operations
            .as_mut()
            .map(|table| Arc::get_mut(table).ok_or("checked evaluator scope was shared before placement".into()))
            .transpose()
    }

    /// Declare the evaluator and any boxed constructor in emission order, together with the binding's final carrier.
    pub(crate) fn for_site(
        owner: &str,
        target: &PlanType,
        captures: &[PlanType],
        site: &ClosureFrameFacts,
        intrinsics: &[EnumDeclaration],
        pointer_storage: bool,
        file: &str,
        line_starts: &[i64],
        native_effects: Vec<Callee>,
        rust_items: Vec<String>,
    ) -> Result<(Vec<Self>, PlanType), String> {
        let mut signature = callable_signature(target)?;
        let borrowing = captures.iter().any(crate::closures::borrowed_capture);
        if borrowing && site.requires_owned_environment() {
            return Err("unsupported Body IR closure holding borrowed captures in an owned environment".into());
        }
        if site.defaults.contains(&true) {
            if captures.is_empty() {
                return Err("unsupported Body IR partial without presets".into());
            }
            signature = with_supplied_flags(intrinsics, &signature, &site.defaults)?;
        }
        let name = lifted_closure_name(owner, &HelperSite::closure_suffix(&site.branches, site.statement));
        let span = indexed_location(line_starts, &HirSourceSpan::new(site.start, site.start), file);
        let mut evaluator = ClosureEvaluator::checked(&name, captures, &signature, &site.defaults, &span)?;
        evaluator.retain_effects(native_effects, rust_items);
        let mut declarations = vec![Self::Evaluator(evaluator)];
        let carrier = if !captures.is_empty() || is_owned_callable(target) {
            closure_arguments(&signature)?;
            let constructor = ClosureConstructor::new(
                &format!("{name}_new"),
                &name,
                captures,
                &signature,
                site.consumes,
                &span,
                site.send,
                site.sync,
                false,
            );
            let carrier = constructor.signature().return_type.clone();
            declarations.push(Self::Constructor(constructor));
            carrier
        } else if pointer_storage {
            PlanType::FunctionPointer(signature)
        } else {
            PlanType::FunctionItem(name, signature)
        };
        Ok((declarations, carrier))
    }

    /// Lend the helper's declaration even if its owner has not granted executable access.
    pub(crate) fn signature(&self) -> OrdinaryFrameSignature<'_> {
        match self {
            Self::Evaluator(value) => value.signature(),
            Self::BoxFuture(value) => value.signature(),
            Self::ItemAdapter(value) => value.signature(),
            Self::OptionalAdapter(value) => value.signature(),
            Self::Constructor(value) => value.signature(),
            Self::BorrowedArgument(value) => value.signature(),
            Self::PointerForwarder(value) => value.signature(),
            Self::StaticProjection(value) => value.signature(),
            Self::StaticSdk(value) => value.signature(),
            Self::StaticFieldWriter(value) => value.signature(),
            Self::StaticCollectionRead(value) => value.signature(),
            Self::DictionaryKey(value) => value.signature(),
            Self::FrozenKey(value) => value.signature(),
            Self::ModelMapStep(value) => value.signature(),
        }
    }
}

/// A copied function pointer's exact evaluator and owning constructor.
pub(crate) struct PointerCallableFrame {
    pub(crate) evaluator: PointerForwarder,
    pub(crate) constructor: ClosureConstructor,
}

impl PointerCallableFrame {
    /// Admit each pointer conversion selected by the same typed payload layout as demand emission.
    pub(crate) fn declare_conversions(
        (owner, site, span): (&str, &str, &SourceSpan),
        source: &PlanType,
        target: &PlanType,
        intrinsics: &[incan_mir_plan_native::EnumDeclaration],
        (seen, helpers): (&mut std::collections::BTreeSet<String>, &mut Vec<LiftedDeclaration>),
    ) -> Result<(), String> {
        if let Some([before, after]) = crate::carrier_operands::carrier_conversion_layouts(source, target, intrinsics) {
            for (variant, (before, after)) in before.variants.iter().zip(&after.variants).enumerate() {
                let variant = HelperSite::Variant(variant).suffix();
                for (field, (source, target)) in before.fields.iter().zip(&after.fields).enumerate() {
                    let site = format!("{site}{variant}{}", HelperSite::Input(field).suffix());
                    Self::declare_conversions((owner, &site, span), source, target, intrinsics, (seen, helpers))?;
                }
            }
        } else if matches!(source, PlanType::FunctionPointer(_)) {
            let selected = Self::owned_conversion(source, target).or_else(|| {
                crate::callable_calls::carrier_callable_signature(source, target, intrinsics)
                    .map(|signature| (signature, false))
            });
            if let Some(selection) = selected {
                Self::declare_once((owner, site, span), selection, (seen, helpers))?;
            }
        }
        Ok(())
    }

    /// Admit one forwarding pair for repeated uses of the same checked storage and ABI.
    pub(crate) fn declare_once(
        (owner, site, span): (&str, &str, &SourceSpan),
        (signature, exclusive): (&[PlanType], bool),
        (seen, helpers): (&mut std::collections::BTreeSet<String>, &mut Vec<LiftedDeclaration>),
    ) -> Result<(), String> {
        if seen.insert(Self::name(owner, site)) {
            helpers.extend(Self::declare(owner, site, signature, exclusive, span)?.into_declarations());
        }
        Ok(())
    }

    /// Select a forwarding pair only for an exact pointer-to-owned conversion.
    pub(crate) fn owned_conversion<'a>(source: &PlanType, target: &'a PlanType) -> Option<(&'a [PlanType], bool)> {
        let PlanType::FunctionPointer(actual) = source else {
            return None;
        };
        match target {
            PlanType::Closure(signature) if signature == actual => Some((signature, false)),
            PlanType::ExclusiveClosure(signature) if signature == actual => Some((signature, true)),
            _ => None,
        }
    }

    /// Admit the evaluator and constructor together at their selected owning boundary.
    pub(crate) fn into_declarations(self) -> [LiftedDeclaration; 2] {
        [
            LiftedDeclaration::PointerForwarder(self.evaluator),
            LiftedDeclaration::Constructor(self.constructor),
        ]
    }

    /// Declare the site-bound forwarding pair with the ordinary owned callable ABI.
    pub(crate) fn declare(
        owner: &str,
        site: &str,
        signature: &[PlanType],
        exclusive: bool,
        span: &SourceSpan,
    ) -> Result<Self, String> {
        closure_arguments(signature)?;
        let name = Self::name(owner, site);
        let captures = [PlanType::FunctionPointer(signature.to_vec())];
        let constructor = ClosureConstructor::new(
            &format!("{name}_new"),
            &name,
            &captures,
            signature,
            false,
            span,
            false,
            false,
            exclusive,
        );
        let evaluator = PointerForwarder::declare(name, signature, span)?;
        Ok(Self { evaluator, constructor })
    }

    /// Identify the forwarding pair within the enclosing checked frame.
    fn name(owner: &str, site: &str) -> String {
        format!("__incan_pointer_closure_{owner}{site}")
    }
}

/// A checked argument's forwarding evaluator and call-owned lending envelope.
pub(crate) struct BorrowedArgumentFrame {
    pub(crate) evaluator: BorrowedCallableForwarder,
    pub(crate) constructor: ClosureConstructor,
}

impl BorrowedArgumentFrame {
    /// Bind the forwarding pair to the exact argument site and callable view it lends.
    pub(crate) fn declare(
        owner: &str,
        site: &str,
        capture: PlanType,
        signature: &[PlanType],
        span: &SourceSpan,
        mode: CallableArgumentMode,
    ) -> Result<Self, String> {
        let name = format!("__incan_borrowed_callable_{owner}{site}");
        let evaluator = BorrowedCallableForwarder::declare(&name, signature, capture.clone(), span)?;
        let mut constructor = ClosureConstructor::new(
            &format!("{name}_new"),
            &name,
            &[capture],
            signature,
            false,
            span,
            false,
            false,
            true,
        );
        if mode == CallableArgumentMode::Lending {
            constructor.retain_lending_result(signature);
        }
        Ok(Self { evaluator, constructor })
    }
}

/// Captures followed by the checked explicit inputs, before the evaluator opens its executable.
#[derive(serde::Serialize, serde::Deserialize)]
pub(crate) struct ClosureEvaluator {
    name: String,
    parameters: Vec<Parameter>,
    result: PlanType,
    span: SourceSpan,
    native_effects: Vec<Callee>,
    rust_items: Vec<String>,
    /// The independently addressed checked scope must be attached before this evaluator opens.
    pub(crate) scope_issued: bool,
    /// The typed extent carries this table under the evaluator's own roster position.
    #[serde(skip)]
    pub(crate) operations: Option<Arc<FrameOperationTable>>,
}

impl ClosureEvaluator {
    /// Select the evaluator's ABI from the exact capture carriers and the checked supplied-flag layout.
    pub(crate) fn checked(
        name: &str,
        captures: &[PlanType],
        signature: &[PlanType],
        flags: &[bool],
        span: &SourceSpan,
    ) -> Result<Self, String> {
        let supplied = flags.iter().filter(|flag| **flag).count();
        let Some((result, inputs)) = signature.split_last() else {
            return Err("invalid Body IR closure parameter count".into());
        };
        if flags.len() + supplied != inputs.len() {
            return Err("invalid Body IR closure parameter count".into());
        }
        let parameters = captures
            .iter()
            .chain(inputs)
            .enumerate()
            .map(|(index, ty)| Parameter {
                name: format!("__incan_argument_{index}"),
                ty: ty.clone(),
                span: span.clone(),
            })
            .collect();
        Ok(Self {
            name: name.into(),
            parameters,
            result: result.clone(),
            span: span.clone(),
            native_effects: Vec::new(),
            rust_items: Vec::new(),
            scope_issued: false,
            operations: None,
        })
    }

    /// Attach the exact effects retained by this evaluator's checked scope.
    pub(crate) fn retain_effects(&mut self, calls: Vec<Callee>, rust_items: Vec<String>) {
        self.native_effects = calls;
        self.rust_items = rust_items;
    }

    /// Close an independently reached evaluator before its root can grant access to the lifted body.
    pub(crate) fn issue_scope(&mut self, table: FrameOperationTable) -> Result<(), String> {
        crate::operation_recipes::compact_native_effects(&table, &mut self.native_effects)?;
        self.scope_issued = true;
        self.operations = Some(Arc::new(table));
        Ok(())
    }

    /// Attach the typed scope after the worker authenticates its paired header and ownership.
    pub(crate) fn restore_scope(&mut self, table: FrameOperationTable) -> Result<(), String> {
        if !self.scope_issued || self.operations.is_some() {
            return Err("unissued or duplicate checked evaluator scope".into());
        }
        crate::operation_recipes::verify_native_effects(&table, self.native_effects.len())?;
        self.operations = Some(Arc::new(table));
        Ok(())
    }

    /// Borrow the already placed evaluator scope before allocating any lifted executable storage.
    pub(crate) fn operation_cursor(&self) -> Result<Option<crate::operation_cursor::OperationCursor>, String> {
        match &self.operations {
            Some(table) => crate::operation_cursor::OperationCursor::for_evaluator(table).map(Some),
            None if self.scope_issued => Err("checked evaluator has no admitted operation scope".into()),
            None => Ok(None),
        }
    }

    /// Lend the evaluator's native declaration independently of its checked executable.
    pub(crate) fn signature(&self) -> OrdinaryFrameSignature<'_> {
        OrdinaryFrameSignature {
            name: &self.name,
            parameters: &self.parameters,
            yield_parameter: None,
            return_type: &self.result,
            span: &self.span,
            is_async: false,
            attributes: &[],
            signature_lifetimes: &[],
            generic_loans: &[],
            retained_result_source: -1,
            injected_call: None,
            native_effects: crate::NativeFrameEffects {
                legacy: &self.native_effects,
                operations: self.operations.as_deref(),
            },
            rust_items: &self.rust_items,
            future_callee: None,
        }
    }

    /// Publish the selected and lowered evaluator as one native product.
    pub(crate) fn finish(self, locals: Vec<Local>, blocks: Vec<BasicBlock>) -> Function {
        Function::new(self.name, self.parameters, self.result, locals, blocks, self.span)
    }

    /// Move the newly emitted executable into a product with the already issued evaluator ABI.
    pub(crate) fn finish_borrowed(&self, locals: Vec<Local>, blocks: Vec<BasicBlock>) -> Function {
        Function::new(
            self.name.clone(),
            self.parameters.clone(),
            self.result.clone(),
            locals,
            blocks,
            self.span.clone(),
        )
    }
}
