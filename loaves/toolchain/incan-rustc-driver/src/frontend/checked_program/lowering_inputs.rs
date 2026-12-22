//! Lowering witnesses reuse meanings owned by authenticated selected bodies and namespaces.

use super::{
    BTreeMap, BodyIrModule, CompilationAnalysis, callable_products, canonical_lowering_inputs,
    settle_lowering_witnesses,
};

/// The lowering input witnesses: published callable products, namespace inputs, and every remaining own body, storage
/// computation and decorated original.
pub(super) fn lowering_inputs(
    callable_products: callable_products::CallableProducts,
    modules: &[incan_frontend::ParsedModule],
    own_bodies: &[BodyIrModule],
    analysis: &CompilationAnalysis,
    reads_by_module: &BTreeMap<String, Vec<incan_frontend::body_ir::SettledCallRead>>,
    retained_meanings: Vec<(incan_semantics_core::CompilerNodeId, String)>,
) -> Result<Vec<(incan_semantics_core::CompilerNodeId, String)>, String> {
    let _lowering_witnesses =
        tracing::trace_span!(target: "incan::invocation", "incan_rustc_driver::prepare_lowering_input_witnesses")
            .entered();
    let mut cacheable_bodies = callable_products.publish(modules, own_bodies);
    let witnessed = cacheable_bodies
        .iter()
        .chain(analysis.namespace_lowering_inputs())
        .map(|(identity, _)| std::borrow::Cow::Borrowed(identity))
        .collect::<std::collections::HashSet<_>>();
    cacheable_bodies.extend(additional_inputs(own_bodies, witnessed, retained_meanings)?);
    let settled = settle_lowering_witnesses(&mut cacheable_bodies, reads_by_module.values().flatten())?;
    let carried = cacheable_bodies.len();
    cacheable_bodies.extend(analysis.namespace_lowering_inputs().cloned());
    tracing::trace!(target: "incan::invocation", fresh_settled = settled, namespace_witnesses = cacheable_bodies.len() - carried,
        "prepared lowering inputs");
    canonical_lowering_inputs(cacheable_bodies)
}

#[cfg(test)]
thread_local! {
    static BODY_DIGESTS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Complete the input roster from authenticated selected-body meanings, then hash only bodies with no producer
/// witness. The same source owner that admitted a selected frame supplies its digest; current call reads are settled
/// by the caller afterward, and independently recorded namespace witnesses keep precedence.
fn additional_inputs<'a>(
    own_bodies: &'a [BodyIrModule],
    mut witnessed: std::collections::HashSet<std::borrow::Cow<'a, incan_semantics_core::CompilerNodeId>>,
    retained_meanings: Vec<(incan_semantics_core::CompilerNodeId, String)>,
) -> Result<Vec<(incan_semantics_core::CompilerNodeId, String)>, String> {
    let mut additional = Vec::new();
    for (owner, meaning) in retained_meanings {
        if witnessed.insert(std::borrow::Cow::Owned(owner.clone())) {
            additional.push((owner, meaning));
        }
    }
    for (body, role) in own_bodies.iter().flat_map(BodyIrModule::executable_roles) {
        let owner = role.record_node(&body.direct_call_id);
        if witnessed.insert(owner.clone()) {
            #[cfg(test)]
            BODY_DIGESTS.with(|count| count.set(count.get() + 1));
            let mut unwitnessed = body.clone();
            let witness = incan_semantics_core::semantic_digest::body_semantic_digest(&mut unwitnessed)
                .map_err(|error| format!("cannot witness namespace Body IR for lowering: {error}"))?;
            additional.push((owner.into_owned(), format!("namespace-body:{witness}")));
        }
    }
    Ok(additional)
}

#[cfg(test)]
mod tests {
    use super::{BODY_DIGESTS, BodyIrModule, additional_inputs};

    /// Check a scalar source through the ordinary frontend, without any prebuilt body or fabricated digest.
    fn module(source: &str) -> Result<BodyIrModule, String> {
        let tokens = incan_frontend::lexer::lex(source).map_err(|errors| format!("{errors:?}"))?;
        let program = incan_frontend::parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?;
        let mut checker = incan_frontend::typechecker::TypeChecker::new();
        checker.set_current_module_path(Some(vec!["app".into()]));
        checker.set_loaves(crate::adapter::fixture_prelude::selected_debug().map_err(|error| error.to_string())?);
        checker
            .check_program(&program)
            .map_err(|errors| format!("{errors:?}"))?;
        let providers = incan_frontend::body_ir::ProviderOperationCatalog::new();
        Ok(incan_frontend::body_ir::build_body_ir_module(
            &program,
            &["app".into()],
            checker.type_info(),
            &incan_frontend::body_ir::BodyIrContext {
                modules: incan_frontend::body_ir::ContextModules::default(),
                provider_operations: &providers,
                registry_package: None,
                library_package: None,
                include_inline_tests: false,
                stored_callable_contracts: None,
            },
        ))
    }

    /// Authenticated selected owners retain byte-identical lowering inputs without recomputing body meanings.
    #[test]
    fn selected_body_meanings_keep_inputs_without_hashing() -> Result<(), String> {
        let modules = [module("def read(value: int) -> int:\n    return value\n")?];
        let before = BODY_DIGESTS.with(std::cell::Cell::get);
        let fresh = additional_inputs(&modules, Default::default(), Vec::new())?;
        assert_eq!(BODY_DIGESTS.with(std::cell::Cell::get) - before, 1);
        let retained = additional_inputs(&modules, Default::default(), fresh.clone())?;
        assert_eq!(retained, fresh);
        assert_eq!(
            BODY_DIGESTS.with(std::cell::Cell::get) - before,
            1,
            "retained owners must not hash again"
        );
        let edited = [module("def read(value: int) -> int:\n    return value + 1\n")?];
        assert_ne!(additional_inputs(&edited, Default::default(), Vec::new())?, fresh);
        assert_eq!(BODY_DIGESTS.with(std::cell::Cell::get) - before, 2);
        Ok(())
    }
}
