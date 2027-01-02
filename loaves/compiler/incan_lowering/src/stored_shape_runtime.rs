//! Retain the Incan-owned text renderer through the ordinary declared runtime facade and planned forwarding body.

use incan_lang::lang::types::collections::{self, CollectionTypeId};
use incan_mir_plan_native::shape_metadata::SHAPE_TEXT_RENDERER;
use incan_mir_plan_native::{
    Callee, CalleeKind, ExternalFunction, Function, Local, Parameter, PlanType, TerminatorKind, Unwind, block, place,
    source_span,
};

use crate::frame::{Builder, read_place};

/// The package whose public facade the helpers forward to. They are compiler-made, so no source file holds them: a
/// package identity as the file gives their frames no native source position instead of naming a file to open.
const HELPER_SOURCE: &str = "pub::incan_stdlib_primitives";

/// Retain one identical helper per unit; ordinary synthesized-frame deduplication merges each caller's demand.
///
/// The helper's external signature participates in the same facade authentication and runtime redirect as UTF-8
/// primitives. Native static initializers call this local frame, never an assumed published Rust symbol. The graph
/// renderer remains Incan-authored and is not executed when the accessor returns its frozen handles.
pub(super) fn retain_renderer(builder: &mut Builder) -> Result<(), String> {
    if builder
        .synthesized
        .iter()
        .any(|function| function.name == SHAPE_TEXT_RENDERER)
    {
        return Ok(());
    }
    let types = [
        frozen_list(PlanType::FrozenStr),
        frozen_list(frozen_list(PlanType::Int)),
        PlanType::Int,
        PlanType::FrozenStr,
    ];
    retain_forwarder(
        builder,
        SHAPE_TEXT_RENDERER.into(),
        "render_stored_spelling",
        types,
        PlanType::String,
    )
}

/// Retain the checked reflection carrier through the ordinary Incan closure factory, once per carrier layout.
pub(super) fn retain_factory(builder: &mut Builder, output: &PlanType) -> Result<(), String> {
    let PlanType::Model(carrier, _) = output else {
        return Err("stored shape factory requires its checked ShapeInfo carrier".into());
    };
    let name = format!("__incan_shape_from_graph_{carrier}");
    if builder.synthesized.iter().any(|function| function.name == name) {
        return Ok(());
    }
    let types = [
        frozen_list(output.clone()),
        frozen_list(frozen_list(PlanType::Int)),
        PlanType::Int,
    ];
    retain_forwarder(builder, name, "shape_from_graph", types, output.clone())
}

/// Retain a field-only view helper without selecting a ShapeInfo carrier or any shape graph.
pub(super) fn retain_field_view(builder: &mut Builder, output: &PlanType) -> Result<(), String> {
    let PlanType::FrozenCollection(_, elements) = output else {
        return Err("field view requires its checked frozen-list carrier".into());
    };
    let [PlanType::Model(carrier, _)] = elements.as_slice() else {
        return Err("field view requires its checked FieldInfo carrier".into());
    };
    let name = format!("__incan_shape_field_view_{carrier}");
    if builder.synthesized.iter().any(|function| function.name == name) {
        return Ok(());
    }
    let types = [output.clone(), frozen_list(PlanType::Int)];
    retain_forwarder(builder, name, "shape_field_view", types, output.clone())
}

/// Give runtime helpers the same authenticated external-call lowering and stable synthetic source identity.
fn retain_forwarder<const N: usize>(
    builder: &mut Builder,
    name: String,
    facade: &str,
    types: [PlanType; N],
    output: PlanType,
) -> Result<(), String> {
    let span = source_span(HELPER_SOURCE, 1, 1);
    let declaration = ExternalFunction {
        loan_contract: Default::default(),
        path: format!("incan_stdlib_primitives::{facade}"),
        type_arguments: Vec::new(),
        parameters: types.to_vec(),
        return_type: output.clone(),
        span: span.clone(),
    };
    let parameters = types
        .iter()
        .enumerate()
        .map(|(index, ty)| Parameter {
            name: format!("argument_{index}"),
            ty: ty.clone(),
            span: span.clone(),
        })
        .collect();
    let locals = std::iter::once(&output)
        .chain(types.iter())
        .map(|ty| Local {
            ty: ty.clone(),
            span: span.clone(),
        })
        .collect();
    let count = i64::try_from(N).map_err(|_| "stored metadata helper argument limit")?;
    let arguments = (1..=count)
        .map(|local| read_place(place(local, &span), false, &span))
        .collect();
    let call = TerminatorKind::Call(
        Callee {
            kind: CalleeKind::External(declaration.path.clone()),
            span: span.clone(),
        },
        arguments,
        place(0, &span),
        1,
        Unwind::Continue,
    );
    let blocks = vec![
        block(Vec::new(), call, &span),
        block(Vec::new(), TerminatorKind::Return, &span),
    ];
    builder.externals.push(declaration);
    builder
        .synthesized
        .push(Function::new(name, parameters, output, locals, blocks, span));
    Ok(())
}

/// Preserve the public frozen list carrier instead of inventing a native runtime ABI.
fn frozen_list(element: PlanType) -> PlanType {
    PlanType::FrozenCollection(collections::as_str(CollectionTypeId::FrozenList).into(), vec![element])
}
