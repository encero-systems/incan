//! A frame that passes a registered Loaf function by name keeps its plan product: lowering names the item by its
//! native path and lists its declaration among the frame's calls, and the product holds both.

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::Arc;

use incan_mir_plan_native::{
    CalleeKind, ExternalFunction, Function, Local, PlanType, RvalueKind, SourceSpan, TerminatorKind, assign, place,
    source_span, unit_nominals,
};
use incan_semantics_core::body_ir::BodyIrModule;

use crate::file_access;
use crate::function_items::function_item_callee;
use crate::program_context::synthetic_program_context;
use crate::scalar_store::{retain_scalar, retained_scalar, scalar_inputs};
use crate::string_input::{SyntheticFrame, synthetic_builder};

/// The Rust-facet function a Loaf registers, at the path its crate exports it.
const ITEM: &str = "internal_models_native::encode_record_key";

/// A fresh private product directory for one test.
fn products(test: &str) -> Result<PathBuf, String> {
    let directory = std::env::temp_dir().join(format!("incan-lowering-items-{test}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&directory);
    file_access::create_dir(&directory)?;
    Ok(directory)
}

/// Lower `pass_by_name`, which holds the registered item as a value, and return its frame and declared calls.
fn item_frame(span: &SourceSpan) -> Result<(Function, Vec<ExternalFunction>), String> {
    let module = BodyIrModule::declarations_only("app".into());
    let signature = vec![PlanType::Int, PlanType::Unit];
    let locals = vec![
        Local {
            ty: PlanType::Unit,
            span: span.clone(),
        },
        Local {
            ty: PlanType::FunctionItem(ITEM.to_owned(), signature),
            span: span.clone(),
        },
    ];
    let mut builder = synthetic_builder(
        synthetic_program_context(&module, Arc::default()),
        SyntheticFrame {
            locals,
            parameter_count: 0,
            file: span.file.to_string(),
            module_identity: "app".into(),
            unions: Vec::new(),
            intrinsics: Vec::new(),
            name: "pass_by_name".into(),
            owned: Vec::new(),
        },
    );
    builder.new_block(span);
    // The item's signature registers its declaration, as a Loaf item's signature does when it is named.
    let declaration = ExternalFunction {
        loan_contract: Default::default(),
        path: ITEM.to_owned(),
        type_arguments: Vec::new(),
        parameters: vec![PlanType::Int],
        return_type: PlanType::Unit,
        span: span.clone(),
    };
    builder.claim_declared(declaration, span)?.callee(&mut builder);
    let callee = function_item_callee(&builder, ITEM, span);
    assert!(
        matches!(&callee.kind, CalleeKind::External(path) if path == ITEM),
        "a registered Loaf item was not named by its native path"
    );
    builder.emit(assign(place(1, span), RvalueKind::FunctionItem(callee), span));
    builder.finish(TerminatorKind::Return, span);
    let function = Function::new(
        "pass_by_name".to_owned(),
        Vec::new(),
        PlanType::Unit,
        builder.locals,
        builder.blocks,
        span.clone(),
    );
    Ok((function, builder.externals))
}

/// The frame's product is stored and restored whole in a unit that links the item's crate, and only there.
#[test]
fn a_frame_passing_a_loaf_function_by_name_keeps_its_product() -> Result<(), String> {
    let directory = products("by-name")?;
    let text = directory.to_string_lossy().into_owned();
    let owner = source_span("items.incn", 3, 1);
    let (function, runtime) = item_frame(&owner)?;
    assert!(
        runtime.iter().any(|declaration| declaration.path == ITEM),
        "the frame's calls do not declare the item"
    );
    let inputs = scalar_inputs("sha256:checked", &function.name, &owner, false, "reads");
    retain_scalar(&text, &inputs, &function, &runtime, &[], &[], &[], &[])?;
    let unit = unit_nominals(Vec::new(), Vec::new(), Vec::new(), Vec::new());
    let linked: BTreeSet<String> = ["internal_models_native".to_owned()].into_iter().collect();
    let Some((restored, restored_runtime, _, _, _)) =
        retained_scalar(&text, &inputs, &unit, &linked, None, Some(&owner), &[])
    else {
        return Err("a frame passing a Loaf function by name kept no product".into());
    };
    assert!(restored == function, "the restored frame differs from its lowering");
    assert!(
        restored_runtime == runtime,
        "the restored frame lost the item's declaration"
    );
    assert!(
        retained_scalar(&text, &inputs, &unit, &BTreeSet::new(), None, Some(&owner), &[]).is_none(),
        "the product restored in a unit that does not link the item's crate"
    );
    let _ = std::fs::remove_dir_all(&directory);
    Ok(())
}
