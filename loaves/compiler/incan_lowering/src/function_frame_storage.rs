//! Select native storage for a checked frame's source parameters and locals.

use incan_mir_plan_native::{EnumDeclaration, Parameter, PlanType};
use incan_semantics_core::body_ir::{
    Block, Body, BodyIrModule, CallableParam, EnumDeclaration as SourceEnumDeclaration, LocalDecl, NominalDeclaration,
};
use incan_semantics_core::{HirSourceSpan, IncanInputAccess};
use internal_models_native::namespace_nominal_records::FrameStorageFacts;

use crate::async_::future_type;
use crate::call_arguments::{lacks_exclusive_parameter, stored_parameter_type_for_frame};
use crate::checked_values::{indexed_location, line_starts};
use crate::classes::frame_type;
use crate::closures::{local_representation, parameter_representation};
use crate::generators::generator_shape;
use crate::lists::list_parameter_type;
use crate::native_type_identity::ConstructorIndex;
use crate::pair_generators::pair_generator_type;
use crate::tuple_iterators::zip_shape;

/// The frame's checked local carriers in slot order, excluding the native generator handle and later temporaries.
#[allow(clippy::too_many_arguments)]
pub(super) fn frame_local_storage<T>(
    constructors: &ConstructorIndex,
    module: &BodyIrModule,
    body: &Body,
    return_type: &PlanType,
    file: &str,
    intrinsics: &[EnumDeclaration],
    generator: bool,
    storage: &FrameStorageFacts,
    mut finish: impl FnMut(PlanType, &HirSourceSpan) -> T,
) -> Result<Vec<T>, String> {
    let FrameStorageFacts {
        polls: iterators,
        taking,
        pairs,
        ..
    } = storage;
    let mut locals = Vec::with_capacity(body.locals.len() + 1);
    locals.push(finish(return_type.clone(), &body.span));
    // Borrow each local and parameter: every frame types every local, so copied declarations cost per frame.
    for local in &body.locals {
        if local.id.index() + 1 != locals.len() {
            return Err("Body IR local order disagrees with LocalId".into());
        }
        let index = i64::from(local.id.0) + 1;
        let checked = match future_type(constructors, module, &local.ty, intrinsics)? {
            Some(carrier) => carrier,
            None => body_frame_type(
                constructors,
                &module.nominal_declarations,
                &module.enum_declarations,
                (body, &body.block),
                local,
                intrinsics,
                file,
            )?,
        };
        let mut ty = local_representation(body, local.id.index(), checked);
        for parameter in &body.params {
            if parameter.local == local.id
                && parameter.input_access != IncanInputAccess::Inferred
                && (taking.contains(&index) || iterators.contains(&index) || pairs.contains(&index))
            {
                return Err("unsupported Body IR explicit input iteration storage".into());
            }
        }
        if pairs.contains(&index) {
            ty = pair_generator_type(ty);
        }
        if taking.contains(&index) {
            // A checked move preserves an admitted generator or zip carrier's existing ownership. Only an owned list
            // needs the consuming list cursor representation; borrowed or unsupported carriers cannot supply it.
            ty = match ty {
                PlanType::List(leaf, depth) => PlanType::ListIntoIter(leaf, depth),
                PlanType::Generator(..) | PlanType::ZipIterator(..) => ty,
                _ => return Err("unsupported Body IR consuming iteration outside an owned list".into()),
            };
        } else if iterators.contains(&index) {
            ty = iterator_storage(ty)?;
        }
        for parameter in &body.params {
            if parameter.local == local.id {
                let represented = parameter_representation(body, local.id.index(), ty)?;
                ty = stored_parameter_type_for_frame(body, parameter, represented, generator)?;
            }
        }
        locals.push(finish(ty, &local.span));
    }
    Ok(locals)
}

/// A builtin cursor keeps a copyable frozen handle, a zip or generator poll reference, or a list view.
fn iterator_storage(ty: PlanType) -> Result<PlanType, String> {
    if let PlanType::FrozenCollectionRef(name, arguments) = ty {
        return Ok(PlanType::FrozenCollection(name, arguments));
    }
    let ty = zip_shape(&ty).map_or(ty, |(left, right)| PlanType::ZipIteratorMutRef(left, right));
    match generator_shape(&ty) {
        Some((leaf, depth)) => Ok(PlanType::GeneratorMutRef(leaf, depth)),
        None => Ok(list_parameter_type(&ty, false)),
    }
}

/// Resolve a frame local, retaining its location and Body IR's own unsupported-construct explanation on failure.
fn body_frame_type(
    constructors: &ConstructorIndex,
    nominals: &[NominalDeclaration],
    enums: &[SourceEnumDeclaration],
    (body, executable): (&Body, &Block),
    local: &LocalDecl,
    intrinsics: &[EnumDeclaration],
    file: &str,
) -> Result<PlanType, String> {
    match frame_type(constructors, nominals, enums, local, intrinsics, file) {
        Ok(ty) => Ok(ty),
        Err(reason) => {
            let mut context = format!("{reason} in {} frame local {} in {file}", body.name, local.id.index());
            if let Some((gap, _)) = body.first_representation_gap_with(executable) {
                context = format!("{context}; unsupported source construct: {gap}");
            }
            Err(format!(
                "{context} at source bytes {}..{}",
                local.span.start, local.span.end
            ))
        }
    }
}

/// Read a declared frame slot's checked representation for its definition and generated runtime forwarders.
pub fn frame_parameter_type(
    constructors: &ConstructorIndex,
    nominals: &[NominalDeclaration],
    enums: &[SourceEnumDeclaration],
    body: &Body,
    parameter: &CallableParam,
    intrinsics: &[EnumDeclaration],
    file: &str,
) -> Result<PlanType, String> {
    frame_parameter_type_for_frame(
        constructors,
        nominals,
        enums,
        body,
        parameter,
        intrinsics,
        file,
        (body.is_generator(), &body.block),
    )
}

/// Convert an exact checked parameter using the selected callable's deferred flag. Statement diagnostics can
/// borrow the original template even when the effective declaration owns no executable fields.
#[allow(clippy::too_many_arguments)]
pub(crate) fn frame_parameter_type_for_frame(
    constructors: &ConstructorIndex,
    nominals: &[NominalDeclaration],
    enums: &[SourceEnumDeclaration],
    body: &Body,
    parameter: &CallableParam,
    intrinsics: &[EnumDeclaration],
    file: &str,
    (generator, executable): (bool, &Block),
) -> Result<PlanType, String> {
    let local = &body.locals[parameter.local.index()];
    let ty = parameter_representation(
        body,
        parameter.local.index(),
        body_frame_type(
            constructors,
            nominals,
            enums,
            (body, executable),
            local,
            intrinsics,
            file,
        )?,
    )?;
    if parameter.input_access == IncanInputAccess::Inferred && parameter.mutable && lacks_exclusive_parameter(&ty) {
        return Err("unsupported Body IR mutable tuple or iterator parameter".into());
    }
    if parameter.input_access == IncanInputAccess::Inferred && ty == PlanType::FrozenStr && parameter.mutable {
        return Err("unsupported Body IR mutable FrozenStr parameter: mutable scalar parameter representation".into());
    }
    crate::call_arguments::stored_parameter_type_for_frame(body, parameter, ty, generator)
}

/// Build declaration-ordered parameters from their checked frame storage and source locations.
pub fn frame_parameters(
    constructors: &ConstructorIndex,
    module: &BodyIrModule,
    body: &Body,
    source: &str,
    file: &str,
    intrinsics: &[EnumDeclaration],
    generator: bool,
) -> Result<Vec<Parameter>, String> {
    frame_parameters_at(
        constructors,
        module,
        body,
        &line_starts(source),
        file,
        intrinsics,
        generator,
    )
}

/// Build parameters and their positions using the checked frame's existing line offsets.
pub(super) fn frame_parameters_at(
    constructors: &ConstructorIndex,
    module: &BodyIrModule,
    body: &Body,
    starts: &[i64],
    file: &str,
    intrinsics: &[EnumDeclaration],
    generator: bool,
) -> Result<Vec<Parameter>, String> {
    let mut parameters: Vec<Parameter> = Vec::new();
    let nominals = &module.nominal_declarations;
    let enums = &module.enum_declarations;
    for parameter in &body.params {
        let ty = frame_parameter_type_for_frame(
            constructors,
            nominals,
            enums,
            body,
            parameter,
            intrinsics,
            file,
            (generator, &body.block),
        )?;
        if parameter.local.index() != parameters.len() {
            return Err("Body IR parameter order disagrees with scalar frame".into());
        }
        let name = if parameter.name == "self" {
            "__incan_self".to_string()
        } else {
            parameter.name.clone()
        };
        parameters.push(Parameter {
            name,
            ty,
            span: indexed_location(starts, &parameter.span, file),
        });
    }
    Ok(parameters)
}
