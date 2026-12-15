/// A selected namespace whose exact companion is enough to authorize whole-module replay.
#[derive(Debug)]
struct SealedRoster(String);

impl crate::nominal_records::PlanFrameSource for SealedRoster {
    /// Name the exact companion originally used to lower the module.
    fn positioned_revision(&self) -> Option<&str> {
        Some(&self.0)
    }

    /// Refuse a scalar position read because no changed frame was requested.
    fn read_plan_frames(
        &self,
    ) -> Result<std::sync::Arc<[internal_models_native::namespace_layout_records::PlanFrameWitness]>, String> {
        Err("whole module tried to read scalar position witnesses".into())
    }

    /// Refuse executable facts because no changed frame was requested.
    fn read_nominal_frames(
        &self,
    ) -> Result<std::sync::Arc<[internal_models_native::namespace_nominal_records::NominalFrameFacts]>, String> {
        Err("whole module tried to read nominal body witnesses".into())
    }
}

/// Use the ordinary lowering entry point so the fixture exercises production and replay under the same module key.
fn lower_test_module(
    request: &mut Request,
    module: &incan_semantics_core::body_ir::BodyIrModule,
    program: &mut crate::program_context::ProgramContext,
    source: &str,
    witnesses: &std::collections::BTreeMap<incan_semantics_core::CompilerNodeId, String>,
    extern_name: Option<&str>,
) -> Result<Vec<incan_mir_plan_native::FunctionSlot>, crate::LoweringError> {
    let mut inventories = crate::lowering::Inventories::default();
    crate::program_entries::lower_ordinary_bodies(
        module,
        program,
        &["m".into()],
        &[source.to_owned()],
        &["m.incn".into()],
        0,
        "program",
        &[],
        &mut Vec::new(),
        &mut inventories,
        &mut crate::program_entries::no_emitted_frames(),
        &[],
        false,
        Some(request.products.clone()),
        witnesses,
        Some(&request.report),
        &mut request.admissions,
        &crate::plan_product_inputs::linked_crates(module),
        std::sync::Arc::new(extern_name.into_iter().map(str::to_owned).collect()),
    )?;
    Ok(inventories.functions)
}

/// Report actual emitted scalar definitions, omitting the ordinary pseudo-entry binding.
fn ordinary_events(request: &Request) -> Result<Vec<String>, String> {
    let mut names = Vec::new();
    for path in file_access::read_dir(&request.report)? {
        if path.extension().is_some_and(|suffix| suffix == "event") {
            let event = decode_lowering_event(&file_access::read_file(&path)?)?;
            if event.role != "entry" {
                names.push(event.function);
            }
        }
    }
    names.sort();
    Ok(names)
}
