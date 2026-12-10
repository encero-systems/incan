//! Native exports for the statics selected by the declaring Loaf's executable publication.

use std::collections::{BTreeMap, BTreeSet};

use incan_mir_plan_native::plan::static_accessor_name;
use incan_mir_plan_native::{
    Constant, ExternalFunction, Function, Local, Parameter, PlanExport, PlanType, RvalueKind, SourceSpan,
    TerminatorKind, assign, place, source_span,
};
use incan_semantics_core::body_ir::{
    Constant as CheckedConstant, GlobalPlace, GlobalWritePolicy, LinkedStaticAccessors, OwnershipFact, Place,
    StaticInitializer,
};
use incan_semantics_core::{CanonicalSymbolId, SemanticSourceTargetKind};

use crate::collections::{collection_declaration, collection_reference, is_owned_collection};
use crate::computed_statics::{module_initialization_call, module_initializer_name, static_owner};
use crate::decls::static_accessors;
use crate::frame::literal;
use crate::frame_instances::merge_externals;
use crate::frame_runtime::FrameRuntimeCall;
use crate::lowering::Inventories;
use crate::models::model_type;
use crate::program_context::ProgramContext;
use crate::static_storage::{persist_static_value, read_static};
use crate::string_input::{SyntheticFrame, synthetic_builder};

/// Publish the selected aliases and lower scalar accessors through their shared declarations.
pub(crate) fn publish_static_accessors(
    program: &ProgramContext,
    selected: &BTreeMap<CanonicalSymbolId, LinkedStaticAccessors>,
    file: &str,
    inventories: &mut Inventories,
    exports: &mut Vec<PlanExport>,
) -> Result<(), String> {
    declare_static_accessors(program, selected, file, exports, |accessor| {
        let (function, externals) = accessor.lower(program)?;
        inventories.functions.push(function.into());
        merge_externals(&mut inventories.externals, externals)
    })
}

/// Select checked aliases and declare scalar wrappers in the producer's storage order.
pub(crate) fn declare_static_accessors(
    program: &ProgramContext,
    selected: &BTreeMap<CanonicalSymbolId, LinkedStaticAccessors>,
    file: &str,
    exports: &mut Vec<PlanExport>,
    mut visit: impl FnMut(ScalarAccessor) -> Result<(), String>,
) -> Result<(), String> {
    if selected.is_empty() {
        return Ok(());
    }
    let mut emitted = 0;
    let mut initializers = BTreeSet::new();
    let span = source_span(file, 1, 1);
    for (slot, declaration) in program.statics.iter().enumerate() {
        let Some(accessors) = selected.get(&declaration.canonical) else {
            continue;
        };
        let native_slot = i64::try_from(slot).map_err(|_| "native static slot exceeds its plan representation")?;
        emitted += 1;
        if let Some(guarded) = &accessors.guarded {
            if matches!(
                declaration.canonical.kind,
                SemanticSourceTargetKind::Function | SemanticSourceTargetKind::Method
            ) {
                export(exports, &accessors.load, &static_accessor_name(native_slot, "load"));
            }
            if let Some(store) = &accessors.store {
                export(exports, store, &static_accessor_name(native_slot, "store"));
            }
            export(exports, &guarded.force, &static_accessor_name(native_slot, "force"));
            export(
                exports,
                &guarded.with_ref,
                &static_accessor_name(native_slot, "with_ref"),
            );
            if let Some(with_mut) = &guarded.with_mut {
                export(exports, with_mut, &static_accessor_name(native_slot, "with_mut"));
            }
            if let Some(initialize) = &accessors.initialize_module
                && initializers.insert(initialize)
            {
                export(
                    exports,
                    initialize,
                    &module_initializer_name(&static_owner(declaration)),
                );
            }
            continue;
        }
        let read = ScalarAccessor::declare(program, slot, native_slot, false, &span)?;
        export(exports, &accessors.load, &read.name);
        visit(read)?;
        if let Some(store) = &accessors.store {
            let write = ScalarAccessor::declare(program, slot, native_slot, true, &span)?;
            export(exports, store, &write.name);
            visit(write)?;
        }
    }
    if emitted != selected.len() {
        return Err("native plan omitted a static selected by Loaf publication".into());
    }
    Ok(())
}

/// Publish the exact recorded native name as an alias of an item declared by this unit.
fn export(exports: &mut Vec<PlanExport>, public: &str, local: &str) {
    exports.push(PlanExport {
        name: public.into(),
        path: format!("crate::{local}"),
    });
}

/// A producer's native read or replacement of a selected runtime scalar cell.
#[derive(serde::Serialize)]
pub(crate) struct ScalarAccessor {
    name: String,
    source: usize,
    span: SourceSpan,
    ty: PlanType,
    parameters: Vec<Parameter>,
    result: PlanType,
}

impl ScalarAccessor {
    /// Resolve the wrapper signature from the selected static's checked carrier.
    fn declare(
        program: &ProgramContext,
        source: usize,
        native_slot: i64,
        store: bool,
        span: &SourceSpan,
    ) -> Result<Self, String> {
        let declaration = &program.statics[source];
        let ty = model_type(&program.constructors, &program.nominals, &declaration.ty, "")?;
        let (operation, result, parameters) = if store {
            (
                "store",
                PlanType::Unit,
                vec![Parameter {
                    name: "value".into(),
                    ty: ty.clone(),
                    span: span.clone(),
                }],
            )
        } else {
            ("load", ty.clone(), Vec::new())
        };
        Ok(Self {
            name: static_accessor_name(native_slot, operation),
            source,
            span: span.clone(),
            ty,
            parameters,
            result,
        })
    }

    /// Lend the public wrapper's checked ABI without materializing its executable.
    pub(crate) fn signature(&self) -> crate::OrdinaryFrameSignature<'_> {
        crate::OrdinaryFrameSignature {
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
            future_callee: None,
        }
    }

    /// Select ABI requirements from the static's checked initializer kind and wrapper signature.
    pub(crate) fn externals(&self, program: &ProgramContext) -> Result<Vec<ExternalFunction>, String> {
        let storage = &program.statics[self.source];
        let (read, write) = static_accessors(&self.ty)?;
        let store = !self.parameters.is_empty();
        let mut externals = Vec::new();
        if store {
            if let Some(initializer) = module_initialization_call(&program.statics, &static_owner(storage)) {
                externals.extend(initializer.external(&self.span));
            }
        } else {
            match &storage.initial {
                StaticInitializer::Literal(CheckedConstant::Str(_)) => {
                    externals.push(FrameRuntimeCall::ConcatText.declare(&self.span));
                }
                StaticInitializer::Set(members) => {
                    externals.push(collection_declaration(
                        &self.ty,
                        "empty",
                        Vec::new(),
                        self.ty.clone(),
                        &self.span,
                    )?);
                    if !members.is_empty() {
                        externals.push(collection_declaration(
                            &self.ty,
                            "insert",
                            vec![collection_reference(&self.ty, true), PlanType::Int],
                            PlanType::Unit,
                            &self.span,
                        )?);
                    }
                }
                _ => {}
            }
        }
        externals.push(ExternalFunction {
            path: if store { write } else { read }.into(),
            type_arguments: Vec::new(),
            parameters: vec![PlanType::U64, PlanType::Int, self.ty.clone()],
            return_type: self.result.clone(),
            span: self.span.clone(),
        });
        Ok(externals)
    }

    /// Identify the selected wrapper by its own ABI and the storage inputs that its operation reads.
    pub(crate) fn input(&self, program: &ProgramContext) -> Result<String, String> {
        let storage = &program.statics[self.source];
        let reads_value = self.parameters.is_empty();
        let owner = static_owner(storage);
        let module = if reads_value {
            None
        } else {
            module_initialization_call(&program.statics, &owner)
        };
        incan_semantics_core::semantic_digest::semantic_digest(&(
            "incan.checked-scalar-static-accessor/1",
            self,
            &storage.canonical,
            reads_value.then_some(&storage.initial),
            module,
            program.overflow_checks,
        ))
        .map_err(|why| why.to_string())
    }

    /// Build the selected wrapper with the same checked static read and assignment used in ordinary bodies.
    pub(crate) fn lower(self, program: &ProgramContext) -> Result<(Function, Vec<ExternalFunction>), String> {
        let Self {
            name,
            source,
            span,
            ty,
            parameters,
            result,
        } = self;
        let declaration = &program.statics[source];
        let store = !parameters.is_empty();
        let global = GlobalPlace {
            identity: declaration.canonical.clone(),
            ty: declaration.ty.clone(),
            write_policy: if store {
                GlobalWritePolicy::Rebindable
            } else {
                GlobalWritePolicy::ReadOnly
            },
        };
        let mut locals = vec![Local {
            ty: result.clone(),
            span: span.clone(),
        }];
        locals.extend(parameters.iter().map(|parameter| Local {
            ty: parameter.ty.clone(),
            span: span.clone(),
        }));
        let mut builder = synthetic_builder(
            program.clone(),
            SyntheticFrame {
                locals,
                parameter_count: i64::from(store),
                file: span.file.to_string(),
                module_identity: static_owner(declaration),
                unions: Vec::new(),
                intrinsics: Vec::new(),
                name,
                owned: Vec::new(),
            },
        );
        builder.new_block(&span);
        let output = if store {
            persist_static_value(&mut builder, &global, place(1, &span), &span)?;
            literal(Constant::Unit, &span)
        } else {
            let fact = if ty == PlanType::String || is_owned_collection(&ty) {
                OwnershipFact::Clone
            } else {
                OwnershipFact::Copy
            };
            let source = Place::from_global(global.clone());
            read_static(&mut builder, &source, &global, fact, &span)?
        };
        builder.emit(assign(place(0, &span), RvalueKind::Use(output), &span));
        builder.finish(TerminatorKind::Return, &span);
        let frame = Function::new(builder.name, parameters, result, builder.locals, builder.blocks, span);
        Ok((frame, builder.externals))
    }
}
