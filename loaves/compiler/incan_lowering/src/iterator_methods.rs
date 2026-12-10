//! Checked source polling authority for ordinary SDK iterator storage bounds.

use incan_lang::lang::surface::iterator_methods;
use incan_mir_plan_native::{EnumDeclaration, IteratorMethods, Place, PlanType, Projection};
use incan_semantics_core::body_ir::{Body, BodyIrModule, MethodTarget, Operand, OwnershipFact, Rvalue};
use incan_semantics_core::{
    CanonicalSymbolId, IncanType, SemanticSourceTargetKind, SymbolNamespace, SymbolOrigin, generic,
};

use crate::classes::{frame_type, function_name, parameter_local_index};
use crate::decls::library_item;
use crate::frame::{Builder, place_type};
use crate::layout_types::native_source_type;
use crate::native_type_identity::ConstructorIndex;
use crate::plan_indices::{plan_index, table_position};
use crate::trait_links::contains;
use crate::unions::collect_unions;

/// Authenticate an adapter by its canonical standard trait slot and the iterator method registry.
pub fn is_iterator_adapter(module: &BodyIrModule, target: &MethodTarget) -> bool {
    let Some(slot) = &target.canonical else {
        return false;
    };
    slot.kind == SemanticSourceTargetKind::Method
        && slot.namespace == SymbolNamespace::Member
        && iterator_methods::from_str(&slot.declaration_name)
            .is_some_and(|method| !iterator_methods::is_terminal(method))
        && module
            .trait_declarations
            .iter()
            .any(|protocol| standard_protocol(protocol) && protocol.origin == slot.origin && contains(protocol, slot))
}

/// Keep the concrete result of the selected adapter in its whole result slot. The surface Iterator type has no
/// native coercion from an arbitrary model. Its checked factory retains the cursor's actual polling receiver.
pub fn retain_adapter_result(builder: &mut Builder, output: &Place, result: &PlanType) {
    let PlanType::Model(owner, _) = result else {
        return;
    };
    if output.projection == Projection::Whole
        && matches!(
            place_type(&builder.locals, output),
            PlanType::ZipIterator(..) | PlanType::Generator(..)
        )
        && builder
            .nominals()
            .get(table_position(*owner))
            .is_some_and(|model| !library_item(model).is_empty())
    {
        builder.locals[table_position(output.local)].ty = result.clone();
    }
}

/// Transfer an already specialized iterator between whole slots of the same checked source type.
/// The physical cursor stays the same through a local binding and the move into a loop.
pub fn retain_adapter_move(builder: &mut Builder, output: &Place, value: &Rvalue) {
    if output.projection != Projection::Whole
        || output.local <= builder.local_offset
        || !matches!(
            builder.locals[table_position(output.local)].ty,
            PlanType::ZipIterator(..) | PlanType::Generator(..)
        )
    {
        return;
    }
    let Rvalue::Use(Operand::Place(read)) = value else {
        return;
    };
    if read.fact != OwnershipFact::Move || !read.place.projection.is_empty() {
        return;
    }
    let Some(source) = read.place.local_id() else {
        return;
    };
    let target_index = table_position(output.local - builder.local_offset - 1);
    let types = &builder.checked_local_types;
    if types
        .get(source.index())
        .zip(types.get(target_index))
        .is_some_and(|(source, target)| source == target)
    {
        let carrier = builder.locals[table_position(builder.plan_local(source))].ty.clone();
        retain_adapter_result(builder, output, &carrier);
    }
}

/// Authorize only a concrete source adopter actually retained as an SDK storage argument.
pub fn iterator_methods(
    constructors: &ConstructorIndex,
    module: &BodyIrModule,
    owner: usize,
    native_names: &[String],
    intrinsics: &[EnumDeclaration],
) -> Result<Option<IteratorMethods>, String> {
    let declaration = &module.nominal_declarations[owner];
    if !native_names.contains(&declaration.name) || !library_item(declaration).is_empty() {
        return Ok(None);
    }
    let mut selected: Option<IteratorMethods> = None;
    for protocol in &module.trait_declarations {
        if !standard_protocol(protocol) {
            continue;
        }
        let mut arguments: Vec<IncanType> = Vec::new();
        let mut next: Option<CanonicalSymbolId> = None;
        let mut slots: Vec<String> = Vec::new();
        for implementation in &module.trait_implementations {
            if implementation.owner != declaration.canonical
                || implementation.method.origin != protocol.origin
                || !contains(protocol, &implementation.method)
            {
                continue;
            }
            let name = implementation.method.declaration_name.clone();
            if slots.contains(&name) {
                return Err("unsupported Body IR ambiguous native iterator slot".into());
            }
            slots.push(name.clone());
            if name == "__next__" {
                let identity = &implementation.implementation;
                if *identity == implementation.method
                    || identity.origin != declaration.canonical.origin
                    || !contains(&declaration.canonical, identity)
                {
                    return Err("unsupported Body IR native iterator without source poll".into());
                }
                next = Some(identity.clone());
                continue;
            }
            // The native SDK trait owns its sum default. An override must not be silently replaced by that default.
            if name == "sum" && implementation.implementation != implementation.method {
                return Err("unsupported Body IR native iterator sum override".into());
            }
            if implementation.implementation != implementation.method {
                continue;
            }
            let current: Vec<IncanType> = implementation
                .type_arguments
                .iter()
                .map(|binding| binding.argument.clone())
                .collect();
            if current.len() != 1 {
                return Err("unsupported Body IR native iterator default arguments".into());
            }
            if arguments.is_empty() {
                arguments = current;
            } else if arguments != current {
                return Err("unsupported Body IR inconsistent native iterator arguments".into());
            }
        }
        if slots.is_empty() {
            continue;
        }
        if arguments.len() != 1 || !slots.iter().any(|slot| slot == "sum") {
            return Err("unsupported Body IR incomplete native iterator contract".into());
        }
        let Some(identity) = next else {
            return Err("unsupported Body IR native iterator without checked poll".into());
        };
        let bodies: Vec<&Body> = module
            .bodies
            .iter()
            .filter(|body| body.canonical.as_ref() == Some(&identity))
            .collect();
        if bodies.len() != 1 || !poll_abi(constructors, module, bodies[0], owner, &arguments[0], intrinsics)? {
            return Err("unsupported Body IR unavailable or invalid native iterator poll body".into());
        }
        if selected.is_some() {
            return Err("unsupported Body IR ambiguous native iterator declaration".into());
        }
        let unions = collect_unions(module);
        selected = Some(IteratorMethods {
            item: native_source_type(
                constructors,
                &module.nominal_declarations,
                &module.enum_declarations,
                &unions,
                &arguments[0],
                intrinsics,
                "",
            )?,
            next: function_name(module, bodies[0]),
        });
    }
    Ok(selected)
}

/// Authenticate the standard declaring trait rather than a source trait with the same spelling.
pub fn standard_protocol(identity: &CanonicalSymbolId) -> bool {
    if identity.kind != SemanticSourceTargetKind::Trait
        || identity.namespace != SymbolNamespace::OrdinaryLexical
        || identity.declaration_name != "Iterator"
    {
        return false;
    }
    match &identity.origin {
        SymbolOrigin::Package { library, module_path } => {
            library == "incan_stdlib_primitives" && module_path == &["derives", "collection"]
        }
        SymbolOrigin::Module(path) => path == &["std", "derives", "collection"],
        _ => false,
    }
}

/// Require the unique concrete mutable receiver, exact `Option[item]` result, and a fully retained poll body.
fn poll_abi(
    constructors: &ConstructorIndex,
    module: &BodyIrModule,
    body: &Body,
    owner: usize,
    item: &IncanType,
    intrinsics: &[EnumDeclaration],
) -> Result<bool, String> {
    if !body.type_parameters.is_empty() || body.params.len() != 1 || body.first_representation_gap().is_some() {
        return Ok(false);
    }
    let reference = PlanType::ModelMutRef(plan_index(owner), module.nominal_declarations[owner].name.clone());
    let local = &body.locals[parameter_local_index(body, 0)];
    if frame_type(
        constructors,
        &module.nominal_declarations,
        &module.enum_declarations,
        local,
        intrinsics,
        "",
    )? != reference
    {
        return Ok(false);
    }
    Ok(body.return_type == generic("Option".into(), vec![item.clone()]))
}
