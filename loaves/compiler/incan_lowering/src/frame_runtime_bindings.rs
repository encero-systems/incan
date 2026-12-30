//! Select the compiled implementation of a runtime facade from its authenticated declaration, during declaration
//! preparation.
//!
//! Each selection settles one entry of the unit's redirect table, keyed by the facade's native path and type
//! arguments. Executable lowering emits the facade's declared call, and the same table rebinds it once per emitted
//! body, so neither side selects the implementation a second time.

use std::collections::BTreeMap;

use incan_mir_plan_native::{CalleeKind, EnumDeclaration, ExternalFunction, FunctionSlot};
use incan_semantics_core::IncanType;
use incan_semantics_core::body_ir::BodyIrModule;

use crate::classes::function_name;
use crate::frame_instances::ExternalBatch;
use crate::function_frames::frame_parameter_type;
use crate::layout_types::native_source_type;
use crate::native_type_identity::ConstructorIndex;
use crate::program_context::ProgramContext;
use crate::runtime_calls::{RuntimeRedirects, runtime_redirects};
use crate::runtime_frames::RuntimeAdapter;

/// The checked tables a runtime frame call reads its declared storage from.
pub(crate) struct RuntimeFrameCall<'a> {
    pub(crate) constructors: &'a ConstructorIndex,
    pub(crate) module: &'a BodyIrModule,
    pub(crate) program: &'a ProgramContext,
    pub(crate) intrinsics: &'a [EnumDeclaration],
    pub(crate) unions: &'a [IncanType],
}

/// A compiled runtime implementation selected entirely from its declaration and permitted external ABI.
struct CompiledRuntimeBinding {
    symbol: String,
    target: CalleeKind,
    adapter: Option<RuntimeAdapter>,
    external: ExternalFunction,
}

/// Attach one compiled runtime implementation and share the same declaration with either body publisher.
pub(crate) fn retain_runtime_frame_call(
    tables: &RuntimeFrameCall<'_>,
    functions: &mut Vec<FunctionSlot>,
    externals: &mut ExternalBatch<'_>,
    external: &ExternalFunction,
    redirects: &mut RuntimeRedirects,
) -> Result<bool, String> {
    let Some(binding) = declare_runtime_frame_call(tables, external)? else {
        return Ok(false);
    };
    if let Some(adapter) = binding.adapter {
        retain_runtime_adapter(functions, adapter)?;
    }
    redirects.retain(external, binding.target, &binding.symbol)?;
    externals.merge(vec![binding.external])?;
    Ok(true)
}

/// Resolve the public facade, forwarding ABI and compiled callee without materializing a body.
fn declare_runtime_frame_call(
    tables: &RuntimeFrameCall<'_>,
    external: &ExternalFunction,
) -> Result<Option<CompiledRuntimeBinding>, String> {
    // 1. Read the governed frame selected by the public facade's canonical identity.
    let module = tables.module;
    let Some((frame, native)) = tables.program.runtime.compiled_frame(module, &external.path)? else {
        return Ok(None);
    };
    let nominals = &module.nominal_declarations;
    let enums = &module.enum_declarations;
    let file = external.span.file.to_string();
    let mut parameters = Vec::with_capacity(frame.params.len());
    for parameter in &frame.params {
        parameters.push(frame_parameter_type(
            tables.constructors,
            nominals,
            enums,
            frame,
            parameter,
            tables.intrinsics,
            &file,
        )?);
    }
    let result = native_source_type(
        tables.constructors,
        nominals,
        enums,
        tables.unions,
        &frame.return_type,
        tables.intrinsics,
        "",
    )?;
    let symbol = function_name(module, frame);
    // 2. The compiled callee itself owns the checked ABI rustc must verify; its callee is that declaration's.
    let compiled = ExternalFunction {
        loan_contract: Default::default(),
        path: native,
        type_arguments: Vec::new(),
        parameters,
        return_type: result,
        span: external.span.clone(),
    };
    let callee = crate::frame::declared_callee(&compiled);
    // 3. Adapt declared storage; an exact ABI calls the compiled item directly.
    let adapter = RuntimeAdapter::declare(
        module,
        external,
        &compiled.parameters,
        &compiled.return_type,
        &symbol,
        || crate::runtime_frames::ForwardedFrame::Native(compiled.clone()),
    )?;
    let target = adapter.as_ref().map_or_else(
        || callee.clone(),
        |adapter| CalleeKind::Planned(adapter.signature().name.to_owned()),
    );
    Ok(Some(CompiledRuntimeBinding {
        symbol,
        target,
        adapter,
        external: compiled,
    }))
}

/// Settle compiled facades in selected external order, producing adapter recipes and the actual native ABI table.
pub(crate) fn declare_compiled_runtime_frames(
    module: &BodyIrModule,
    program: &ProgramContext,
    intrinsics: &[EnumDeclaration],
    unions: &[IncanType],
    externals: &mut ExternalBatch<'_>,
) -> Result<(RuntimeRedirects, Vec<RuntimeAdapter>), String> {
    let mut redirects = runtime_redirects();
    let mut adapters = Vec::new();
    if !program.runtime.has_compiled() {
        return Ok((redirects, adapters));
    }
    let tables = RuntimeFrameCall {
        constructors: &program.constructors,
        module,
        program,
        intrinsics,
        unions,
    };
    let mut linked = Vec::new();
    let mut positions = BTreeMap::<String, usize>::new();
    // Every decision keys on the path and the type arguments, so it is taken once per declared row. A kept row keeps
    // the call sites folded into it, and a row bound away takes them along.
    for declared in externals.take_rows() {
        let external = &declared.row;
        if program
            .runtime
            .body_position(module, &program.body_indices, &external.path)?
            .is_some()
        {
            externals.merge(declared.with_sites().collect())?;
            continue;
        }
        if redirects.binds(external) {
            continue;
        }
        let Some(binding) = declare_runtime_frame_call(&tables, external)? else {
            externals.merge(declared.with_sites().collect())?;
            continue;
        };
        if let Some(adapter) = binding.adapter {
            let signature = adapter.signature();
            if let Some(&previous) = positions.get(signature.name) {
                let previous: &RuntimeAdapter = &adapters[previous];
                let previous = previous.signature();
                verify_runtime_adapter(previous.parameters, previous.return_type, signature)?;
            } else {
                positions.insert(signature.name.to_owned(), adapters.len());
                adapters.push(adapter);
            }
        }
        redirects.retain(external, binding.target, &binding.symbol)?;
        linked.push(binding.external);
    }
    externals.merge(linked)?;
    Ok((redirects, adapters))
}

/// Reuse one canonical forwarder across call-site spans, refusing conflicting parameter or result storage.
pub(crate) fn retain_runtime_adapter(functions: &mut Vec<FunctionSlot>, adapter: RuntimeAdapter) -> Result<(), String> {
    let signature = adapter.signature();
    for function in functions.iter() {
        if function.name != signature.name {
            continue;
        }
        return verify_runtime_adapter(&function.parameters, &function.return_type, signature);
    }
    functions.push(adapter.lower()?.into());
    Ok(())
}

/// Permit reuse only when the canonical adapter's parameter and result carriers agree.
fn verify_runtime_adapter(
    parameters: &[incan_mir_plan_native::Parameter],
    result: &incan_mir_plan_native::PlanType,
    signature: crate::OrdinaryFrameSignature<'_>,
) -> Result<(), String> {
    if parameters.len() != signature.parameters.len() || result != signature.return_type {
        return Err(format!(
            "invalid governed runtime adapter signature for {}",
            signature.name
        ));
    }
    for (retained, added) in parameters.iter().zip(signature.parameters) {
        if retained.ty != added.ty {
            return Err(format!(
                "invalid governed runtime adapter parameter for {}",
                signature.name
            ));
        }
    }
    Ok(())
}
