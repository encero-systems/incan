//! Class receiver frames and canonical source method admission.

use incan_mir_plan_native::{EnumDeclaration, PlanType};
use incan_semantics_core::body_ir::{
    Body, BodyIrModule, EnumDeclaration as SourceEnumDeclaration, ImplementedTrait, LocalDecl, LocalOrigin,
    NominalDeclaration,
};
use incan_semantics_core::{
    CanonicalSymbolId, IncanType, SemanticSourceTargetKind, SymbolNamespace, SymbolOrigin, canonical_module_identity,
};

use crate::layout_types::native_source_type;
use crate::native_type_identity::ConstructorIndex;
use crate::plan_indices::plan_index;
use crate::ranges::range_value_local;
use crate::symbols::{symbol_component, type_component};

/// A parameter's retained local identity.
pub fn parameter_local_index(body: &Body, index: usize) -> usize {
    body.params[index].local.index()
}

/// Map checked receiver origins and retained types to native slots through borrowed declaration tables.
///
/// Source model and enum receivers borrow their retained layout with the exclusivity of the checked declaration.
/// Unions resolve from retained intrinsic layouts.
pub fn frame_type(
    constructors: &ConstructorIndex,
    nominals: &[NominalDeclaration],
    enums: &[SourceEnumDeclaration],
    local: &LocalDecl,
    intrinsics: &[EnumDeclaration],
    source_file: &str,
) -> Result<PlanType, String> {
    if range_value_local(&local.ty, &local.origin) {
        return Ok(PlanType::RangeValue);
    }
    if let Some(mutable) = receiver_mode(&local.origin)
        && let Some((_, carrier)) = &constructors.open_primitive_receiver
    {
        return if mutable {
            crate::layout_types::mutable_receiver_type(carrier.clone())
        } else {
            crate::layout_types::shared_receiver_type(carrier.clone())
        };
    }
    let ty = native_source_type(constructors, nominals, enums, &[], &local.ty, intrinsics, source_file)?;
    match receiver_mode(&local.origin) {
        Some(mutable) => {
            match &ty {
                PlanType::Model(index, name) => {
                    if mutable {
                        return Ok(PlanType::ModelMutRef(*index, name.clone()));
                    }
                    return Ok(PlanType::ModelRef(*index, name.clone()));
                }
                PlanType::Enum(index, name) if *index < plan_index(enums.len()) => {
                    if mutable {
                        return Ok(PlanType::EnumMutRef(*index, name.clone()));
                    }
                    return Ok(PlanType::EnumRef(*index, name.clone()));
                }
                PlanType::Applied(..) | PlanType::Parameter(..) => {
                    if mutable {
                        return Ok(PlanType::ScalarMutRef(vec![ty]));
                    }
                    return Ok(PlanType::ScalarRef(vec![ty]));
                }
                _ => {}
            }
            Err("unsupported Body IR nonnominal receiver".into())
        }
        None => Ok(ty),
    }
}

/// A frame's native name. Plans and machine code carry it past the compilation, so a declared callable is named by its
/// declaration, never by its place in the file: a plan kept because its caller's text is unchanged still names the
/// frame after an edit moves it. A frame the compiler generated, or one without a checked declaration, keeps its
/// host's naming.
pub fn function_name(module: &BodyIrModule, body: &Body) -> String {
    function_name_with_overloads(module, body, |identity| has_overloaded_name(module, identity))
}

/// Resolve the same native name with an overload lookup already prepared by a batch caller.
pub(crate) fn function_name_with_overloads(
    module: &BodyIrModule,
    body: &Body,
    overloaded: impl FnOnce(&CanonicalSymbolId) -> bool,
) -> String {
    match declared_frame_name(module, body, overloaded) {
        Some(name) => name,
        None => host_frame_name(module, body),
    }
}

/// Lend a callable's symbol component even when its visible entry keeps an unqualified source name.
pub(crate) fn callable_binding_component(body: &Body, identity: &CanonicalSymbolId) -> String {
    match identity.kind {
        SemanticSourceTargetKind::Method | SemanticSourceTargetKind::Property => {
            method_frame_name(String::new(), body, identity)
        }
        _ => signature(body, identity),
    }
}

/// Name a declared function, partial, method or property by the unit's view of its module, its kind, its declaring
/// owner with that owner's type arguments, the adopter it runs for, its source name, its parameter types and its own
/// type arguments. Parameter types are spelled for a single definition too, so adding or removing an overload renames
/// no other frame. In its own module a function that shares its name with no other function keeps its source name, by
/// which entries and tests are called; a partial is called as the function it presets.
fn declared_frame_name(
    module: &BodyIrModule,
    body: &Body,
    overloaded: impl FnOnce(&CanonicalSymbolId) -> bool,
) -> Option<String> {
    let identity = body.canonical.as_ref()?;
    if body.span.is_generated() {
        return None;
    }
    let owner = canonical_module_identity(identity)?;
    let local = owner == module.module_id.path();
    let prefix = if local {
        "__incan_body".to_owned()
    } else {
        module_prefix(&owner)
    };
    match &identity.kind {
        SemanticSourceTargetKind::Function | SemanticSourceTargetKind::Partial => {
            free_frame_name(&body.name, identity, local, &prefix, overloaded, || {
                signature(body, identity)
            })
        }
        SemanticSourceTargetKind::Method | SemanticSourceTargetKind::Property => {
            Some(method_frame_name(prefix, body, identity))
        }
        _ => None,
    }
}

/// Bind a free function's instance symbol without rebuilding any locals or executable statements.
pub(crate) fn positioned_instance_name<'a>(
    module: &BodyIrModule,
    body: &Body,
    arguments: &[IncanType],
    parameters: (usize, impl Iterator<Item = &'a IncanType>),
    result: &IncanType,
) -> Result<String, String> {
    let identity = body
        .canonical
        .as_ref()
        .ok_or("checked instance has no canonical owner")?;
    let owner = canonical_module_identity(identity).ok_or("checked instance has no source module")?;
    let local = owner == module.module_id.path();
    let prefix = if local {
        "__incan_body".to_owned()
    } else {
        module_prefix(&owner)
    };
    let name = crate::type_parameters::instance_name(&body.name, arguments, &[]);
    free_frame_name(
        &name,
        identity,
        local,
        &prefix,
        |identity| has_overloaded_name(module, identity),
        || signature_parts(&name, identity, parameters, result),
    )
    .ok_or_else(|| "checked instance has no visible native free function".into())
}

/// Choose the native scope and spelling shared by a free function and each application of its checked signature.
fn free_frame_name(
    name: &str,
    identity: &CanonicalSymbolId,
    local: bool,
    prefix: &str,
    overloaded: impl FnOnce(&CanonicalSymbolId) -> bool,
    signature: impl FnOnce() -> String,
) -> Option<String> {
    if local {
        return Some(if overloaded(identity) {
            format!("{prefix}_overload{}", signature())
        } else {
            name.to_owned()
        });
    }
    // A function scoped inside another is called only from its host's plan.
    (identity.namespace == SymbolNamespace::OrdinaryLexical && identity.scope_discriminant.is_none())
        .then(|| format!("{prefix}_named{}", signature()))
}

/// Name a method or property frame by its kind, its declaring owner, the adopter it runs for, the trait instantiations
/// it implements and its signature. A trait default runs once per adopter, and two traits a type adopts can each
/// declare a method of one name and signature, so both the trait and the adopter are spelled. Two methods of one name
/// and signature can implement two instantiations of one generic trait, so the implemented instantiations are spelled.
fn method_frame_name(prefix: String, body: &Body, identity: &CanonicalSymbolId) -> String {
    let receiver = body
        .locals
        .first()
        .filter(|first| receiver_mode(&first.origin).is_some())
        .map(|first| &first.ty);
    let kind = match (&identity.kind, receiver) {
        (SemanticSourceTargetKind::Property, _) => "_property",
        (_, Some(_)) => "_receiver",
        (_, None) => "_static",
    };
    let mut name = format!("{prefix}{kind}{}", declaring_owner(body, identity));
    let default = body.trait_default_instantiation.as_ref();
    for binding in default.map(|default| default.arguments.as_slice()).unwrap_or_default() {
        name.push_str(&type_component(&binding.argument));
    }
    for binding in &body.nominal_instantiation {
        name.push_str(&type_component(&binding.argument));
    }
    if let Some(adopter) = receiver.or(default.map(|default| &default.receiver_type)) {
        name.push_str("_adopter");
        name.push_str(&type_component(adopter));
    }
    for implemented in &body.implements {
        name.push_str(&implemented_component(implemented));
    }
    name.push_str("_method");
    name.push_str(&signature(body, identity));
    name
}

/// The type or trait declaring a method, as its declaration identity spells it: the owner's name and the method's,
/// joined under the module. Should that spelling not hold, every such method is named unowned, and two of one name and
/// signature meet as a frame name collision rather than being told apart by place.
fn declaring_owner(body: &Body, identity: &CanonicalSymbolId) -> String {
    let owner = body
        .decl_id
        .path()
        .strip_suffix(identity.declaration_name.as_str())
        .and_then(|qualified| qualified.strip_suffix("::"))
        .and_then(|qualified| qualified.rsplit("::").next())
        .filter(|owner| !owner.is_empty());
    match owner {
        Some(owner) => symbol_component(owner),
        None => "_unowned".to_owned(),
    }
}

/// One trait instantiation a method implements: the trait's module path and name, then its type arguments. The path
/// reads the same whether the trait is spelled by its own module or by the package that published it.
fn implemented_component(implemented: &ImplementedTrait) -> String {
    let identity = &implemented.trait_identity;
    let path = match &identity.origin {
        SymbolOrigin::Module(path)
        | SymbolOrigin::Package { module_path: path, .. }
        | SymbolOrigin::RustCrate(path) => path.as_slice(),
        SymbolOrigin::Builtin => &[],
    };
    let mut name = "_implements".to_owned();
    for segment in path {
        name.push_str(&symbol_component(segment));
    }
    name.push_str(&symbol_component(&identity.declaration_name));
    name.push_str(&format!("_args_{}", implemented.arguments.len()));
    for argument in &implemented.arguments {
        name.push_str(&type_component(argument));
    }
    name
}

/// A callable's source name, its parameter types, its return type and its own type arguments, which tell one
/// declaration of a name from another, except two methods that differ only in the trait instantiation they implement:
/// a method frame spells that apart. Types use the generic-instance encoding; an instance's name already extends the
/// source name with its type arguments in that encoding.
fn signature(body: &Body, identity: &CanonicalSymbolId) -> String {
    signature_parts(
        &body.name,
        identity,
        (body.params.len(), body.params.iter().map(|parameter| &parameter.ty)),
        &body.return_type,
    )
}

/// Spell the selected signature independently of how its declaration acquired concrete parameters.
fn signature_parts<'a>(
    selected_name: &str,
    identity: &CanonicalSymbolId,
    (arity, parameters): (usize, impl Iterator<Item = &'a IncanType>),
    result: &IncanType,
) -> String {
    let source = identity.declaration_name.as_str();
    let mut name = format!("{}_params_{}", symbol_component(source), arity);
    for parameter in parameters {
        name.push_str(&type_component(parameter));
    }
    name.push_str("_returns");
    name.push_str(&type_component(result));
    match selected_name.strip_prefix(source) {
        Some(arguments) => name.push_str(arguments),
        None => {
            name.push_str("_as");
            name.push_str(&symbol_component(selected_name));
        }
    }
    name
}

/// A dependency module's prefix: its identity, one identifier-safe component per segment.
fn module_prefix(owner: &str) -> String {
    let mut prefix = "__incan_module".to_owned();
    for segment in owner.split("::") {
        prefix.push_str(&symbol_component(segment));
    }
    prefix
}

/// Name a compiler-generated or internal frame by its checked declaration, signature and receiver specialization.
fn host_frame_name(module: &BodyIrModule, body: &Body) -> String {
    let owner = body.canonical.as_ref().and_then(canonical_module_identity);
    let mut name = module_prefix(owner.as_deref().unwrap_or_else(|| module.module_id.path()));
    let receiver = body
        .locals
        .first()
        .filter(|first| receiver_mode(&first.origin).is_some());
    if let Some(receiver) = receiver {
        name.push_str("_receiver");
        name.push_str(&type_component(&receiver.ty));
    }
    if let Some(identity) = &body.canonical {
        name.push_str(&symbol_component(identity.kind.as_str()));
        name.push_str(&signature(body, identity));
    } else {
        name.push_str("_helper");
        name.push_str(&symbol_component(&body.name));
        for parameter in &body.params {
            name.push_str(&type_component(&parameter.ty));
        }
        name.push_str(&type_component(&body.return_type));
    }
    name
}

/// Read explicit checked entry identities; an ordinary imported main keeps ordinary function semantics.
pub fn is_program_entry(module: &BodyIrModule, body: &Body) -> bool {
    body.name == "main" && is_named_program_entry(module, body, &function_name(module, body))
}

/// Determine program entry membership when the caller already selected the native frame name.
pub(crate) fn is_named_program_entry(module: &BodyIrModule, body: &Body, name: &str) -> bool {
    if body.name != "main" {
        return false;
    }
    if name == "main" {
        return true;
    }
    match &body.canonical {
        Some(identity) => module.program_entrypoints.iter().any(|selected| selected == identity),
        None => false,
    }
}

/// Whether another function declared in this module shares the declaration's source name, as overloads do. A module's
/// own unit holds every function it declares, so the answer does not depend on which instances a build requested.
fn has_overloaded_name(module: &BodyIrModule, identity: &CanonicalSymbolId) -> bool {
    let owner = canonical_module_identity(identity);
    module
        .bodies
        .iter()
        .filter_map(|other| other.canonical.as_ref())
        .any(|other| {
            other.kind == SemanticSourceTargetKind::Function
                && other.declaration_name == identity.declaration_name
                && other.declaration_span != identity.declaration_span
                && canonical_module_identity(other) == owner
        })
}

/// The validated body's declaring module, independently of the project entry module.
pub fn body_module_identity(body: &Body) -> Result<String, String> {
    match &body.canonical {
        Some(identity) => canonical_module_identity(identity)
            .ok_or_else(|| "invalid Body IR body without source module owner".to_owned()),
        None => Err("invalid Body IR body without canonical identity".into()),
    }
}

/// Retain the scheduled method's checked class bindings alongside its own ordered call arguments.
pub fn body_type_bindings(
    module: &BodyIrModule,
    body: &Body,
    arguments: &[IncanType],
) -> Result<(Vec<String>, Vec<IncanType>), String> {
    let names = body.type_parameters.clone();
    if names.len() != arguments.len() {
        return Err(format!(
            "unsupported Body IR active type argument arity on {}",
            body.name
        ));
    }
    if !body.nominal_instantiation.is_empty() {
        let mut owner_names = Vec::new();
        let mut owner_arguments = Vec::new();
        for binding in &body.nominal_instantiation {
            if names.contains(&binding.parameter) {
                return Err(format!(
                    "unsupported Body IR shadowed class and method type parameter {}",
                    binding.parameter
                ));
            }
            owner_names.push(binding.parameter.clone());
            owner_arguments.push(binding.argument.clone());
        }
        owner_arguments.extend(arguments.iter().cloned());
        owner_names.extend(names);
        return Ok((owner_names, owner_arguments));
    }
    let Some(first) = body.locals.first() else {
        return Ok((names, arguments.to_vec()));
    };
    if receiver_mode(&first.origin).is_none() {
        return Ok((names, arguments.to_vec()));
    }
    if let IncanType::Generic {
        base,
        args: owner_arguments,
    } = &first.ty
    {
        for declaration in &module.nominal_declarations {
            if declaration.template_carrier_name() != *base {
                continue;
            }
            if declaration.type_parameters.len() != owner_arguments.len() {
                return Err(format!(
                    "unsupported Body IR active class type argument arity on {base}"
                ));
            }
            for name in &declaration.type_parameters {
                if names.contains(name) {
                    return Err(format!(
                        "unsupported Body IR shadowed class and method type parameter {name}"
                    ));
                }
            }
            let mut bindings = owner_arguments.clone();
            bindings.extend(arguments.iter().cloned());
            let mut all = declaration.type_parameters.clone();
            all.extend(names);
            return Ok((all, bindings));
        }
    }
    Ok((names, arguments.to_vec()))
}

/// Read receiver origins through the typed enum boundary.
pub fn receiver_mode(value: &LocalOrigin) -> Option<bool> {
    match value {
        LocalOrigin::Receiver { mutable } => Some(*mutable),
        _ => None,
    }
}
