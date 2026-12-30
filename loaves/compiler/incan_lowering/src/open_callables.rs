//! Lower generic native items from the defining library's checked bodies.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::Arc;

use incan_mir_plan_native::{
    CalleeKind, EnumDeclaration, ExternalFunction, Function, GenericLayoutType, OpenBound, OpenForwarder, OpenOwner,
    OpenParameter, OpenTrait, PlanExport, PlanType, TerminatorKind, list_leaf_type, tuple_element_type,
};
use incan_semantics_core::body_ir::{Body, BodyIrModule, PrimitiveTraitAdapter};
use incan_semantics_core::{CanonicalSymbolId, IncanInputAccess, IncanType, encode_emitted_symbol};

use crate::decorator_caches::DecoratorFrame;
use crate::derived_methods::clone_referent_type;
use crate::function_frames::{LoweredFrame, lower_function};
use crate::lists::parameter_storage_type;
use crate::lowering::Inventories;
use crate::open_method_calls::Header;
use crate::open_source_traits::{NominalScope, OpenSourceBound};
use crate::program_context::ProgramContext;

/// Native Clone identity selected by the language's trait registry.
const CLONE_BOUND: &str = incan_lang::lang::traits::rust_paths(incan_lang::lang::traits::TraitId::Clone)[0];

/// One checked source binder with its declaration's predicates, before selecting their native argument types.
#[derive(Clone)]
pub struct OpenBinder {
    /// Name used by the source body and the native declaration.
    pub name: String,
    /// Checked trait applications in authored order.
    pub bounds: Vec<OpenSourceBound>,
}

/// One checked callable to publish in its declaring native library.
pub struct OpenDeclaration {
    /// Ordered owner binders followed by callable binders.
    pub parameters: Vec<OpenBinder>,
    /// The checked owner of an inherent method or associated function.
    pub method: Option<OpenMethod>,
    /// Self scope of a checked source trait body or implementation.
    pub source_self: OpenSelf,
}

/// Bind Self to its checked declaration, independently of the authored binder name.
pub enum OpenSelf {
    /// A free function or a method whose generic owner supplies Self.
    Inherent,
    /// The first native binder is Self of a source trait's checked default.
    TraitDefault,
    /// The exact concrete adopter and, where selected, its authenticated primitive receiver.
    Adopter {
        /// Checked concrete type that owns the implementing body.
        owner: IncanType,
        /// Registered primitive payload field and receiver contract.
        primitive: Option<PrimitiveTraitAdapter>,
    },
}

/// The selected checked nominal and receiver contract for an inherent callable.
pub struct OpenMethod {
    /// The source type that owns the inherent item.
    pub nominal: CanonicalSymbolId,
    /// Rust-visible method spelling.
    pub name: String,
    /// Leading binder slots owned by the enclosing impl.
    pub binders: usize,
    /// Whether the first parameter is the method receiver.
    pub receiver: bool,
    /// Whether this method is available to Rust callers of the type.
    pub public: bool,
}

/// Return the checked export and helper names of a callable with an emitted native identity.
pub(crate) fn item_names(body: &Body, owner: Option<&CanonicalSymbolId>) -> Option<(String, String)> {
    let exported = encode_emitted_symbol(&body.stable_callable_identity(owner)?);
    let helper = format!("__incan_open_{exported}");
    Some((exported, helper))
}

/// A checked trait body and the names already selected by its native trait layout.
pub(crate) struct OpenTraitBody {
    /// The retained checked binders and receiver contract for lowering this body.
    pub(crate) declaration: OpenDeclaration,
    /// The native names shared by the trait layout and the lowered body.
    pub(crate) names: (String, String),
}

/// Prepare source-trait declarations and their checked adoptions together before open-callable reachability starts.
/// Both phases share the same source-body index, so publication never selects a second body for an adoption.
fn prepared_source_traits(
    declarations: &BTreeMap<CanonicalSymbolId, crate::OpenSourceTrait>,
    constructors: &crate::native_type_identity::ConstructorIndex,
    templates: &Arc<BodyIrModule>,
    modules: &[BodyIrModule],
    bodies: &BTreeMap<&CanonicalSymbolId, Option<SourceBody<'_>>>,
) -> Result<crate::open_source_traits::SourceTraitItems, String> {
    let mut traits =
        crate::open_source_traits::SourceTraitItems::checked(declarations, constructors, templates, bodies)?;
    crate::open_trait_adoptions::retain(&mut traits, declarations, constructors, templates, modules, bodies)?;
    Ok(traits)
}

/// Read each selected declaration once. Missing or unsupported native shapes stay available as checked bodies
/// to Incan consumers and carry a separate refusal for the Rust projection.
#[allow(clippy::too_many_arguments)]
pub(crate) fn publish(
    declarations: &BTreeMap<CanonicalSymbolId, OpenDeclaration>,
    source_traits: &BTreeMap<CanonicalSymbolId, crate::OpenSourceTrait>,
    template_constructors: &crate::native_type_identity::ConstructorIndex,
    modules: &[BodyIrModule],
    templates: &Arc<BodyIrModule>,
    context: &BodyIrModule,
    program: &ProgramContext,
    sources: &[String],
    files: &[String],
    intrinsics: &mut Vec<EnumDeclaration>,
    inventories: &mut Inventories,
) -> Result<BTreeMap<CanonicalSymbolId, String>, String> {
    let source_bodies = checked_open_bodies(modules, sources, files);
    let mut traits = prepared_source_traits(source_traits, template_constructors, templates, modules, &source_bodies)?;
    let private = private_helpers(declarations, &source_bodies, templates);
    let required = &traits.required;
    let OpenBindings {
        names,
        callees,
        identities,
        method_headers,
        mut pending,
    } = OpenBindings::checked(declarations, &private, required, &source_bodies);
    let layouts = OpenLayouts::checked(template_constructors, templates);
    let first_frame = inventories.functions.len();
    let first_external = inventories.externals.len();
    let native_slots = Arc::new(std::mem::take(&mut traits.slots));
    let native_fields = Arc::new(std::mem::take(&mut traits.fields));
    let mut reached = BTreeSet::new();
    let mut refused = BTreeMap::new();
    while let Some(identity) = pending.pop_front() {
        if !reached.insert(identity) {
            continue;
        }
        let Some(Some((body, source, file))) = source_bodies.get(identity) else {
            refused.insert(
                identity.clone(),
                "no unique checked body of the open declaration is available".into(),
            );
            continue;
        };
        let declaration = declarations
            .get(identity)
            .or_else(|| private.get(identity))
            .or_else(|| required.get(identity).map(|body| &body.declaration))
            .ok_or("open call reach contains an unknown checked declaration")?;
        let Some((exported, helper)) = names
            .get(identity)
            .or_else(|| required.get(identity).map(|body| &body.names))
        else {
            refused.insert(identity.clone(), "open callable has no stable checked signature".into());
            continue;
        };
        let result = method_owner(helper, declaration, templates).and_then(|owner| {
            lower(
                body,
                declaration,
                owner,
                context,
                program,
                source,
                file,
                &layouts,
                &callees,
                &method_headers,
                &native_slots,
                &native_fields,
                templates,
                intrinsics,
            )
        });
        let (mut frame, externals) = match result {
            Ok((frame, externals, requests, lifted)) if requests.instances.is_empty() && lifted.is_empty() => {
                (frame, externals)
            }
            Ok(_) => {
                refused.insert(
                    identity.clone(),
                    "forwarding requires an open native callee or callable bound".into(),
                );
                continue;
            }
            Err(reason) => {
                refused.insert(identity.clone(), reason);
                continue;
            }
        };
        frame.name.clone_from(helper);
        give_inputs_by_value(&mut frame, body, helper);
        pending.extend(open_calls(&frame).filter_map(|(path, _)| identities.get(path).copied()));
        if frame.open_owner.is_none() && declarations.contains_key(identity) {
            inventories.open_exports.push(PlanExport {
                name: exported.clone(),
                path: format!("crate::{}", frame.name),
                declaration: Some(identity.clone()),
            });
        }
        inventories.functions.push(frame.into());
        inventories.externals.extend(externals);
    }
    settle_forwarding(
        &identities,
        inventories,
        first_frame,
        first_external,
        &layouts,
        &mut refused,
    )?;
    retain_supported_traits(&mut traits.traits, &identities, &refused);
    inventories.open_exports.extend(traits.exports);
    inventories.open_traits.extend(traits.traits);
    Ok(refused)
}

/// Native symbol bindings and the ordered roots of a defining Loaf's open-callable reachability.
struct OpenBindings<'a> {
    names: BTreeMap<&'a CanonicalSymbolId, (String, String)>,
    callees: Arc<BTreeMap<CanonicalSymbolId, String>>,
    identities: BTreeMap<String, &'a CanonicalSymbolId>,
    method_headers: Arc<BTreeMap<CanonicalSymbolId, Arc<Header>>>,
    pending: VecDeque<&'a CanonicalSymbolId>,
}

impl<'a> OpenBindings<'a> {
    /// Resolve symbols, receiver headers and roots from the same checked declaration roster used for emission.
    fn checked(
        declarations: &'a BTreeMap<CanonicalSymbolId, OpenDeclaration>,
        private: &'a BTreeMap<CanonicalSymbolId, OpenDeclaration>,
        required: &'a BTreeMap<CanonicalSymbolId, OpenTraitBody>,
        source_bodies: &BTreeMap<&CanonicalSymbolId, Option<SourceBody<'_>>>,
    ) -> Self {
        let names = declarations
            .keys()
            .chain(private.keys())
            .filter(|identity| !required.contains_key(*identity))
            .filter_map(|identity| {
                let (body, _, _) = source_bodies.get(identity).copied().flatten()?;
                Some((identity, item_names(body, None)?))
            })
            .collect::<BTreeMap<_, _>>();
        let bindings = names
            .iter()
            .map(|(identity, names)| (*identity, names))
            .chain(required.iter().map(|(identity, body)| (identity, &body.names)));
        let callees = Arc::new(
            bindings
                .clone()
                .map(|(identity, (_, helper))| (identity.clone(), format!("crate::{helper}")))
                .collect(),
        );
        let identities = bindings
            .map(|(identity, (_, helper))| (helper.clone(), identity))
            .collect::<BTreeMap<_, _>>();
        let method_headers = Arc::new(
            declarations
                .iter()
                .chain(private)
                .filter_map(|(identity, declaration)| {
                    let method = declaration.method.as_ref().filter(|method| method.receiver)?;
                    let (body, ..) = source_bodies.get(identity).copied().flatten()?;
                    Some((identity.clone(), Arc::new(Header::checked(body, declaration, method))))
                })
                .collect(),
        );
        let pending = declarations
            .iter()
            .filter_map(|(identity, declaration)| {
                declaration
                    .method
                    .as_ref()
                    .is_none_or(|method| method.public)
                    .then_some(identity)
            })
            .chain(required.keys())
            .collect::<VecDeque<_>>();
        Self {
            names,
            callees,
            identities,
            method_headers,
            pending,
        }
    }
}

/// Remove trait defaults and implementations whose native bodies were refused after forwarding settled.
fn retain_supported_traits(
    traits: &mut [OpenTrait],
    identities: &BTreeMap<String, &CanonicalSymbolId>,
    refused: &BTreeMap<CanonicalSymbolId, String>,
) {
    let rejected = identities
        .iter()
        .filter_map(|(name, identity)| refused.contains_key(*identity).then_some(name.as_str()))
        .collect::<BTreeSet<_>>();
    for definition in traits {
        let missing_defaults = definition
            .methods
            .iter_mut()
            .filter_map(|method| {
                if method
                    .default_body
                    .as_ref()
                    .is_some_and(|body| rejected.contains(body.as_str()))
                {
                    method.default_body = None;
                    return Some(method.name.as_str());
                }
                None
            })
            .collect::<Vec<_>>();
        definition.implementations.retain(|implementation| {
            implementation
                .methods
                .iter()
                .all(|(_, body)| !rejected.contains(body.as_str()))
                && missing_defaults
                    .iter()
                    .all(|slot| implementation.methods.iter().any(|(name, _)| name.as_str() == *slot))
        });
    }
}

/// The source-owned checked body and its own diagnostics, borrowed until its native frame is complete.
pub(crate) type SourceBody<'a> = (&'a Body, &'a str, &'a str);

/// Retain canonical body identities from the defining Loaf; an ambiguous definition grants no executable body.
fn checked_open_bodies<'a>(
    modules: &'a [BodyIrModule],
    sources: &'a [String],
    files: &'a [String],
) -> BTreeMap<&'a CanonicalSymbolId, Option<SourceBody<'a>>> {
    let mut bodies = BTreeMap::new();
    for (module, (source, file)) in modules.iter().zip(sources.iter().zip(files)) {
        for body in &module.bodies {
            if let Some(identity) = &body.canonical {
                bodies
                    .entry(identity)
                    .and_modify(|previous| *previous = None)
                    .or_insert(Some((body, source.as_str(), file.as_str())));
            }
        }
    }
    bodies
}

/// Index the exact checked private functions and inherent methods reachable from public open declarations.
fn private_helpers(
    public: &BTreeMap<CanonicalSymbolId, OpenDeclaration>,
    bodies: &BTreeMap<&CanonicalSymbolId, Option<SourceBody<'_>>>,
    templates: &BodyIrModule,
) -> BTreeMap<CanonicalSymbolId, OpenDeclaration> {
    use incan_semantics_core::{SemanticSourceTargetKind, SymbolNamespace};
    let mut owners = BTreeMap::<_, Vec<_>>::new();
    for template in &templates.nominal_declarations {
        if !template.type_parameters.is_empty() && crate::decls::library_item(template).is_empty() {
            owners.entry(&template.canonical.origin).or_default().push(template);
        }
    }
    let owner_headers = public
        .values()
        .filter_map(|declaration| {
            declaration
                .method
                .as_ref()
                .map(|method| (&method.nominal, &declaration.parameters[..method.binders]))
        })
        .collect::<BTreeMap<_, _>>();
    let mut private = BTreeMap::new();
    for (&identity, body) in bodies {
        let Some((body, _, _)) = body else { continue };
        if public.contains_key(identity) {
            continue;
        }
        let owner = match identity.kind {
            SemanticSourceTargetKind::Function if !body.type_parameters.is_empty() => None,
            SemanticSourceTargetKind::Method if identity.namespace == SymbolNamespace::Member => {
                let Some(owners) = owners.get(&identity.origin) else {
                    continue;
                };
                let mut matching = owners.iter().copied().filter(|owner| {
                    owner.canonical.declaration_span.start <= identity.declaration_span.start
                        && identity.declaration_span.end <= owner.canonical.declaration_span.end
                });
                let Some(owner) = matching.next().filter(|_| matching.next().is_none()) else {
                    continue;
                };
                Some(owner)
            }
            _ => continue,
        };
        let mut parameters = owner.map_or_else(Vec::new, |owner| {
            if let Some(header) = owner_headers.get(&owner.canonical) {
                return header.to_vec();
            }
            owner
                .type_parameters
                .iter()
                .cloned()
                .map(|name| OpenBinder {
                    name,
                    bounds: Vec::new(),
                })
                .collect()
        });
        let own = body
            .type_parameters
            .iter()
            .filter(|name| !parameters.iter().any(|binder| &binder.name == *name))
            .cloned()
            .map(|name| OpenBinder {
                name,
                bounds: Vec::new(),
            })
            .collect::<Vec<_>>();
        parameters.extend(own);
        let method = owner.map(|owner| OpenMethod {
            nominal: owner.canonical.clone(),
            name: identity.declaration_name.clone(),
            binders: owner.type_parameters.len(),
            receiver: body
                .locals
                .first()
                .is_some_and(|local| crate::classes::receiver_mode(&local.origin).is_some()),
            public: false,
        });
        private.insert(
            identity.clone(),
            OpenDeclaration {
                parameters,
                method,
                source_self: OpenSelf::Inherent,
            },
        );
    }
    private
}

/// Borrow the original checked generic layout carriers before specialization rewrites their field tables.
struct OpenLayouts {
    paths: Arc<BTreeMap<String, String>>,
    positions: Arc<BTreeMap<String, Option<usize>>>,
    clone_binders: BTreeMap<String, Vec<usize>>,
}

impl OpenLayouts {
    /// Index the checked native path and source carrier aliases in one pass for all open frames.
    fn checked(constructors: &crate::native_type_identity::ConstructorIndex, templates: &BodyIrModule) -> Self {
        let mut paths = BTreeMap::new();
        let mut positions = BTreeMap::<_, Option<_>>::new();
        let mut clone_binders = BTreeMap::new();
        for (position, nominal) in templates.nominal_declarations.iter().enumerate() {
            if nominal.type_parameters.is_empty() {
                continue;
            }
            let item = crate::decls::library_item(nominal);
            let path = if item.is_empty() {
                format!("crate::{}", nominal.name)
            } else {
                item.to_owned()
            };
            paths.insert(nominal.name.clone(), path.clone());
            paths.insert(nominal.template_carrier_name(), path.clone());
            if item.is_empty() && crate::decls::has_derive(&nominal.derives, incan_lang::lang::derives::DeriveId::Clone)
            {
                let fields = nominal
                    .field_types
                    .iter()
                    .map(|field| {
                        crate::generic_layouts::generic_field_type(
                            constructors,
                            templates,
                            field,
                            &nominal.type_parameters,
                        )
                    })
                    .collect::<Result<Vec<_>, _>>();
                if let Ok(fields) = fields {
                    let slots = nominal
                        .type_parameters
                        .iter()
                        .enumerate()
                        .filter_map(|(slot, name)| {
                            fields.iter().any(|field| field.stores_parameter(name)).then_some(slot)
                        })
                        .collect();
                    clone_binders.insert(path.clone(), slots);
                }
            }
            positions
                .entry(path)
                .and_modify(|previous| *previous = None)
                .or_insert(Some(position));
        }
        Self {
            paths: Arc::new(paths),
            positions: Arc::new(positions),
            clone_binders,
        }
    }
}

/// Find the exact native layout from the canonical declaration selected by checking.
fn method_owner(
    helper: &str,
    declaration: &OpenDeclaration,
    templates: &BodyIrModule,
) -> Result<Option<OpenOwner>, String> {
    let Some(method) = &declaration.method else {
        return Ok(None);
    };
    let nominal = templates
        .nominal_declarations
        .iter()
        .find(|nominal| nominal.canonical == method.nominal)
        .ok_or("open method has no checked native nominal")?;
    Ok(Some(OpenOwner {
        item: nominal.name.clone(),
        method: if method.public {
            method.name.clone()
        } else {
            helper.to_owned()
        },
        binders: method.binders,
        receiver: method.receiver,
        public: method.public,
        default_docs: Vec::new(),
        forwarder: None,
    }))
}

/// Give a public method whose body borrows an input that its caller gives away (RFC 164) a by-value method for Rust
/// callers. The body stays private under `helper`, where other open bodies still lend it their own values.
fn give_inputs_by_value(frame: &mut Function, body: &Body, helper: &str) {
    let owned = body
        .params
        .iter()
        .zip(&frame.parameters)
        .enumerate()
        .filter(|(_, (input, native))| {
            input.input_access == IncanInputAccess::InferredShared
                && clone_referent_type(&native.ty).is_some_and(|owned| parameter_storage_type(&owned, false) == owned)
        })
        .map(|(position, _)| position)
        .collect::<Vec<_>>();
    if owned.is_empty() || body.returned_view.is_some() {
        return;
    }
    if let Some(method) = frame.open_owner.as_mut().filter(|method| method.public) {
        method.public = false;
        method.forwarder = Some(OpenForwarder {
            method: std::mem::replace(&mut method.method, helper.to_owned()),
            owned,
        });
    }
}

/// One checked substitution from a defining item's binders to a native reader's type arguments.
struct Reader {
    caller: usize,
    arguments: Vec<PlanType>,
}

/// Propagate scoped requirements through the checked call graph and omit readers of refused declarations.
fn settle_forwarding(
    symbols: &BTreeMap<String, &CanonicalSymbolId>,
    inventories: &mut Inventories,
    first_frame: usize,
    first_external: usize,
    layouts: &OpenLayouts,
    refused: &mut BTreeMap<CanonicalSymbolId, String>,
) -> Result<(), String> {
    let frames = &mut inventories.functions[first_frame..];
    let positions = frames
        .iter()
        .enumerate()
        .map(|(index, frame)| (frame.name.clone(), index))
        .collect::<BTreeMap<_, _>>();
    let mut readers = Vec::new();
    readers.resize_with(frames.len(), Vec::<Reader>::new);
    let mut failures = BTreeMap::new();
    for (caller, frame) in frames.iter().enumerate() {
        for (path, arguments) in open_calls(frame) {
            if let Some(&callee) = positions.get(path) {
                readers[callee].push(Reader {
                    caller,
                    arguments: arguments.to_vec(),
                });
            } else {
                let reason = symbols
                    .get(path)
                    .and_then(|identity| refused.get(*identity).map(|reason| (identity, reason)))
                    .map_or_else(
                        || format!("open call requires unavailable declaration `{path}`"),
                        |(identity, reason)| format!("open call to `{}`: {reason}", identity.declaration_name),
                    );
                failures.insert(caller, reason);
            }
        }
    }
    let mut changes = (0..frames.len()).collect::<VecDeque<_>>();
    while let Some(callee) = changes.pop_front() {
        if let Some(reason) = failures.get(&callee).cloned() {
            for reader in &readers[callee] {
                if let std::collections::btree_map::Entry::Vacant(slot) = failures.entry(reader.caller) {
                    slot.insert(reason.clone());
                    changes.push_back(reader.caller);
                }
            }
            continue;
        }
        let parameters = frames[callee].open_parameters.clone();
        for reader in &readers[callee] {
            if failures.contains_key(&reader.caller) {
                continue;
            }
            let function = frames[reader.caller].make_mut();
            let before = predicate_count(function);
            for (argument, parameter) in reader.arguments.iter().zip(&parameters) {
                for bound in &parameter.bounds {
                    let bound = substitute_bound(bound, &parameters, &reader.arguments);
                    retain_bound(&mut function.open_parameters, layouts, argument, &bound);
                }
            }
            if predicate_count(function) != before {
                changes.push_back(reader.caller);
            }
        }
    }
    for (slot, reason) in failures {
        if let Some(&identity) = symbols.get(&frames[slot].name) {
            refused.insert(identity.clone(), reason);
        }
    }
    let rejected = symbols
        .iter()
        .filter_map(|(name, identity)| refused.contains_key(*identity).then_some(name.as_str()))
        .collect::<BTreeSet<_>>();
    inventories
        .functions
        .retain(|frame| !rejected.contains(frame.name.as_str()));
    inventories.open_exports.retain(|export| {
        export
            .path
            .strip_prefix("crate::")
            .is_none_or(|name| !rejected.contains(name))
    });
    let unsettled = inventories
        .external_index
        .split_off(&mut inventories.externals, first_external);
    let additions = unsettled
        .into_iter()
        .filter(|external| {
            external
                .path
                .strip_prefix("crate::")
                .is_none_or(|name| !rejected.contains(name))
        })
        .collect();
    inventories.merge_externals(additions)
}

/// Read only selected open call edges, leaving closed callee resolution independent.
fn open_calls(frame: &Function) -> impl Iterator<Item = (&str, &[PlanType])> {
    frame.blocks.iter().filter_map(|block| {
        let TerminatorKind::Call(callee, ..) = &block.terminator.kind else {
            return None;
        };
        let CalleeKind::Instantiated(path, types) = &callee.kind else {
            return None;
        };
        let name = path.strip_prefix("crate::")?;
        name.starts_with("__incan_open_").then_some((name, types.as_slice()))
    })
}

/// The requirements only grow during propagation, so their count detects whether a reader changed.
fn predicate_count(frame: &Function) -> usize {
    frame
        .open_parameters
        .iter()
        .map(|parameter| parameter.bounds.len())
        .sum()
}

/// Scope the same layout tables to one frame's checked binders and use ordinary checked MIR lowering.
#[allow(clippy::too_many_arguments)]
fn lower(
    body: &Body,
    declaration: &OpenDeclaration,
    owner: Option<OpenOwner>,
    context: &BodyIrModule,
    program: &ProgramContext,
    source: &str,
    file: &str,
    layouts: &OpenLayouts,
    callees: &Arc<BTreeMap<CanonicalSymbolId, String>>,
    method_headers: &Arc<BTreeMap<CanonicalSymbolId, Arc<crate::open_method_calls::Header>>>,
    native_slots: &Arc<BTreeMap<CanonicalSymbolId, Arc<crate::open_source_traits::NativeSourceSlot>>>,
    native_fields: &Arc<BTreeMap<CanonicalSymbolId, Arc<crate::open_source_traits::NativeSourceField>>>,
    templates: &Arc<BodyIrModule>,
    intrinsics: &mut Vec<EnumDeclaration>,
) -> Result<LoweredFrame, String> {
    let body = program
        .recorded
        .executable(body, crate::NamespaceBodyDemand::GenericInstance)?;
    let body = body.as_ref();
    // The declaration no longer holds the statements when another source supplies them.
    if matches!(declaration.source_self, OpenSelf::TraitDefault)
        && body.block.stmts.is_empty()
        && body.return_type != IncanType::Primitive(incan_semantics_core::IncanPrimitiveType::Unit)
    {
        return Err("checked source trait default has no executable body".into());
    }
    if let Some(reason) = body.first_representation_gap() {
        return Err(reason.to_owned());
    }
    if body.is_async {
        return Err("an open async declaration requires a native generic future carrier".into());
    }
    let mut open = program.clone();
    let constructors = Arc::make_mut(&mut open.constructors);
    constructors.binders = declaration
        .parameters
        .iter()
        .map(|binder| binder.name.clone())
        .collect();
    constructors.open_layouts = Arc::clone(&layouts.paths);
    constructors.open_layout_positions = Arc::clone(&layouts.positions);
    constructors.open_callees = Arc::clone(callees);
    constructors.open_method_headers = Arc::clone(method_headers);
    constructors.open_trait_slots = Arc::clone(native_slots);
    constructors.open_templates = Some(Arc::clone(templates));
    if matches!(declaration.source_self, OpenSelf::TraitDefault) {
        constructors.open_self = Some(PlanType::Parameter(0, declaration.parameters[0].name.clone()));
        constructors.open_trait_fields = Arc::clone(native_fields);
    } else if let OpenSelf::Adopter { owner, primitive } = &declaration.source_self {
        let carrier = crate::layout_types::native_source_type(
            constructors,
            &context.nominal_declarations,
            &context.enum_declarations,
            &[],
            owner,
            intrinsics,
            file,
        )?;
        constructors.open_self = Some(carrier);
        if let Some(adapter) = primitive {
            let carrier = crate::layout_types::context_free_type(&adapter.receiver_type)?;
            constructors.open_primitive_receiver = Some((adapter.payload_field.clone(), carrier));
        }
    } else if let Some(method) = &owner {
        let arguments = declaration.parameters[..method.binders]
            .iter()
            .enumerate()
            .map(|(slot, binder)| {
                Ok(PlanType::Parameter(
                    u32::try_from(slot).map_err(|error| error.to_string())?,
                    binder.name.clone(),
                ))
            })
            .collect::<Result<Vec<_>, String>>()?;
        constructors.open_self = Some(PlanType::Applied(format!("crate::{}", method.item), arguments));
    }
    let parameters = native_binders(declaration, body, constructors, templates)?;
    let previous = intrinsics.len();
    if let Err(reason) = crate::options::retain_open_frame_carriers(constructors, context, intrinsics, body, file) {
        intrinsics.truncate(previous);
        return Err(reason);
    }
    let arguments = body
        .type_parameters
        .iter()
        .cloned()
        .map(incan_semantics_core::IncanType::TypeVar)
        .collect::<Vec<_>>();
    let lowered = lower_function(
        context,
        &open,
        body,
        &[],
        source,
        file,
        intrinsics,
        &arguments,
        DecoratorFrame::Normal,
        &[],
    );
    if !matches!(&lowered, Ok((_, _, requests, lifted)) if requests.instances.is_empty() && lifted.is_empty()) {
        intrinsics.truncate(previous);
    }
    let (mut frame, externals, requests, lifted) = lowered.map_err(|reason| reason.to_string())?;
    frame.open_parameters = parameters;
    frame.open_owner = owner.map(|mut method| {
        if method.public {
            method.default_docs = crate::default_parameter_docs(body, source);
        }
        method
    });
    infer_predicates(&mut frame, layouts, &externals, native_slots);
    Ok((frame, externals, requests, lifted))
}

/// Resolve authored predicate arguments before retaining or lowering the frame's owned carrier inventory.
fn native_binders(
    declaration: &OpenDeclaration,
    body: &Body,
    constructors: &crate::native_type_identity::ConstructorIndex,
    templates: &BodyIrModule,
) -> Result<Vec<OpenParameter>, String> {
    let names = &constructors.binders;
    let has_arguments = declaration
        .parameters
        .iter()
        .flat_map(|binder| &binder.bounds)
        .any(|bound| !bound.arguments.is_empty());
    let scope = body
        .canonical
        .as_ref()
        .filter(|_| has_arguments)
        .map(|id| NominalScope::checked(id, templates));
    declaration
        .parameters
        .iter()
        .map(|binder| {
            let bounds = binder
                .bounds
                .iter()
                .map(|bound| bound.native(scope.as_ref(), constructors, templates, names))
                .collect::<Result<_, _>>()?;
            Ok(OpenParameter {
                name: binder.name.clone(),
                bounds,
            })
        })
        .collect()
}

/// Retain requirements of the exact native operations selected by lowering.
fn infer_predicates(
    frame: &mut Function,
    layouts: &OpenLayouts,
    externals: &[ExternalFunction],
    source_slots: &BTreeMap<CanonicalSymbolId, Arc<crate::open_source_traits::NativeSourceSlot>>,
) {
    let equality = crate::operators::comparison_trait_path(incan_semantics_core::body_ir::BinOp::Eq);
    let ordering = crate::operators::comparison_trait_path(incan_semantics_core::body_ir::BinOp::Lt);
    let eq_trait = equality.rsplit_once("::").map(|(owner, _)| owner);
    let ord_trait = ordering.rsplit_once("::").map(|(owner, _)| owner);
    for external in externals {
        let Some((owner, _)) = external.path.rsplit_once("::") else {
            continue;
        };
        if owner == CLONE_BOUND || Some(owner) == eq_trait || Some(owner) == ord_trait {
            for argument in &external.type_arguments {
                retain_predicate(&mut frame.open_parameters, layouts, argument, owner);
            }
        }
        if external.path == crate::slice_inputs::COPY_SLICE_PATH
            && let [element] = external.type_arguments.as_slice()
        {
            retain_predicate(&mut frame.open_parameters, layouts, element, CLONE_BOUND);
        }
        if let Some((argument, arguments)) = external.type_arguments.split_first()
            && source_slots.values().any(|slot| slot.path == external.path)
        {
            let bound = OpenBound {
                path: owner.into(),
                arguments: arguments.iter().map(bound_argument).collect(),
            };
            retain_bound(&mut frame.open_parameters, layouts, argument, &bound);
        }
        retain_runtime_predicates(&mut frame.open_parameters, layouts, external);
    }
    for block in &frame.blocks {
        if let TerminatorKind::Call(callee, ..) = &block.terminator.kind
            && let CalleeKind::FormatValue(ty, debug) = &callee.kind
        {
            let bound = if *debug {
                "core::fmt::Debug"
            } else {
                "core::fmt::Display"
            };
            retain_predicate(&mut frame.open_parameters, layouts, ty, bound);
        }
    }
}

/// Keep bare binders and applied nominal arguments in the same form as authored predicate types.
fn bound_argument(ty: &PlanType) -> GenericLayoutType {
    match ty {
        PlanType::Parameter(_, name) => GenericLayoutType::Parameter(name.clone()),
        PlanType::Applied(path, arguments) => {
            GenericLayoutType::Applied(path.clone(), arguments.iter().map(bound_argument).collect())
        }
        PlanType::Tuple(elements) => GenericLayoutType::Tuple(
            elements
                .iter()
                .map(|element| bound_argument(&tuple_element_type(element)))
                .collect(),
        ),
        PlanType::List(element, depth) => (0..*depth).fold(bound_argument(&list_leaf_type(element)), |ty, _| {
            GenericLayoutType::Applied("std::vec::Vec".into(), vec![ty])
        }),
        PlanType::ScalarRef(types) if types.len() == 1 => {
            GenericLayoutType::SharedReference(Box::new(bound_argument(&types[0])))
        }
        _ => GenericLayoutType::Concrete(ty.clone()),
    }
}

/// Rebind a reached callee's predicate arguments to the caller's checked instantiation.
fn substitute_bound(bound: &OpenBound, parameters: &[OpenParameter], arguments: &[PlanType]) -> OpenBound {
    let replace = |ty: &GenericLayoutType| substitute_bound_type(ty, parameters, arguments);
    OpenBound {
        path: bound.path.clone(),
        arguments: bound.arguments.iter().map(replace).collect(),
    }
}

/// Walk the typed predicate without reconstructing the trait name or changing its argument shape.
fn substitute_bound_type(
    ty: &GenericLayoutType,
    parameters: &[OpenParameter],
    arguments: &[PlanType],
) -> GenericLayoutType {
    let replace = |ty: &GenericLayoutType| substitute_bound_type(ty, parameters, arguments);
    match ty {
        GenericLayoutType::Parameter(name) => parameters
            .iter()
            .position(|binder| binder.name == *name)
            .and_then(|slot| arguments.get(slot))
            .map_or_else(|| ty.clone(), bound_argument),
        GenericLayoutType::Applied(path, types) => {
            GenericLayoutType::Applied(path.clone(), types.iter().map(replace).collect())
        }
        GenericLayoutType::Tuple(types) => GenericLayoutType::Tuple(types.iter().map(replace).collect()),
        GenericLayoutType::FunctionPointer(types) => {
            GenericLayoutType::FunctionPointer(types.iter().map(replace).collect())
        }
        GenericLayoutType::CallableView(types, exclusive) => {
            GenericLayoutType::CallableView(types.iter().map(replace).collect(), *exclusive)
        }
        GenericLayoutType::SharedReference(inner) => GenericLayoutType::SharedReference(Box::new(replace(inner))),
        GenericLayoutType::Concrete(_) => ty.clone(),
    }
}

/// Project the predicates of the collection operation selected by ordinary lowering.
fn retain_runtime_predicates(parameters: &mut [OpenParameter], layouts: &OpenLayouts, function: &ExternalFunction) {
    let runtime = function.path.strip_prefix("incan_native_runtime::");
    let Some(operation) = runtime.or_else(|| function.path.strip_prefix("incan_std_primitives::collections::")) else {
        return;
    };
    let Some((key, rest)) = function.type_arguments.split_first() else {
        return;
    };
    // A lookup names the borrowed form of its key before the dictionary's value.
    let value = if runtime.is_some() { rest.first() } else { rest.get(1) };
    let mut retain = |ty, bound| retain_predicate(parameters, layouts, ty, bound);
    let clone_bound = CLONE_BOUND;
    let equality = "core::cmp::PartialEq";
    let predicates = match operation {
        "get_list" | "slice_list" | "slice_list_view" | "clone_list" | "extend_list" | "concat_list"
        | "repeat_list" | "zip_lists" | "clone_zip" | "poll_zip" | "clone_dict" => (true, &[clone_bound][..]),
        "clone_set" | "keys_dict" => (false, &[clone_bound][..]),
        "equal_list" | "unequal_list" | "list_contains" | "list_count" | "list_index" => (false, &[equality][..]),
        "sorted_list" => (false, &[clone_bound, "core::cmp::Ord"][..]),
        _ => (false, &[][..]),
    };
    for bound in predicates.1 {
        retain(key, bound);
        if predicates.0 {
            for value in rest {
                retain(value, bound);
            }
        }
    }
    const HASH: &[&str] = &["core::cmp::Eq", "core::hash::Hash"];
    match operation {
        "equal_set"
        | "unequal_set"
        | "empty_set"
        | "insert_set"
        | "set_contains"
        | "equal_dict"
        | "unequal_dict"
        | "empty_dict"
        | "insert_dict"
        | "dict_contains_key"
        | "dict_get_with_key_text"
        | "dict_copy_with_key_text"
        | "dict_get_mut_with_key_text"
        | "dict_find"
        | "dict_find_or"
        | "add_set"
        | "pop_dict"
        | "pop_dict_or"
        | "setdefault_dict"
        | "setdefault_dict_probed"
        | "values_dict"
        | "items_dict"
        | "extend_list_set"
        | "extend_set"
        | "extend_dict" => {
            for bound in HASH {
                retain(key, bound);
            }
        }
        _ => {}
    }
    if crate::enumeration::COPIED_ITEM_ENTRIES.contains(&operation) {
        retain(key, clone_bound);
    }
    if matches!(operation, "values_dict" | "extend_dict") {
        retain(key, "core::fmt::Display");
    }
    if matches!(
        operation,
        "values_dict" | "items_dict" | "extend_dict" | "extend_list_set" | "extend_set" | "setdefault_dict_probed"
    ) {
        retain(key, clone_bound);
    }
    if let Some(value) = value {
        match operation {
            "dict_find" | "dict_find_or" | "dict_copy_with_key_text" | "values_dict" | "items_dict" | "extend_dict" => {
                retain(value, clone_bound);
            }
            "equal_dict" | "unequal_dict" => retain(value, equality),
            _ => {}
        }
    }
}

/// Type arguments of the admitted Rust aggregates carry the same ownership and formatting requirements.
fn retain_predicate(parameters: &mut [OpenParameter], layouts: &OpenLayouts, ty: &PlanType, bound: &str) {
    retain_bound(parameters, layouts, ty, &OpenBound::plain(bound));
}

/// Apply a checked predicate to its native binder. Only known bare aggregate predicates reach stored elements.
fn retain_bound(parameters: &mut [OpenParameter], layouts: &OpenLayouts, ty: &PlanType, bound: &OpenBound) {
    match ty {
        PlanType::Parameter(slot, _) => {
            if let Some(parameter) = parameters.get_mut(*slot as usize)
                && !parameter.bounds.contains(bound)
            {
                parameter.bounds.push(bound.clone());
            }
        }
        _ if !bound.arguments.is_empty() => {}
        PlanType::Applied(path, arguments) if bound.path == CLONE_BOUND => {
            if layouts.positions.get(path).is_some_and(Option::is_some)
                && let Some(slots) = layouts.clone_binders.get(path)
            {
                for argument in slots.iter().filter_map(|slot| arguments.get(*slot)) {
                    retain_bound(parameters, layouts, argument, bound);
                }
            }
        }
        PlanType::List(leaf, _) | PlanType::ListRef(leaf, _) | PlanType::ListMutRef(leaf, _) => {
            retain_bound(parameters, layouts, &list_leaf_type(leaf), bound)
        }
        PlanType::Tuple(elements) | PlanType::TupleRef(elements) | PlanType::TupleMutRef(elements) => {
            for element in elements {
                retain_bound(parameters, layouts, &tuple_element_type(element), bound);
            }
        }
        PlanType::Set(leaf) | PlanType::SetRef(leaf) | PlanType::SetMutRef(leaf) => {
            retain_bound(parameters, layouts, &list_leaf_type(leaf), bound)
        }
        PlanType::Dict(key, value) | PlanType::DictRef(key, value) | PlanType::DictMutRef(key, value) => {
            retain_bound(parameters, layouts, &list_leaf_type(key), bound);
            retain_bound(parameters, layouts, &list_leaf_type(value), bound);
        }
        PlanType::ScalarRef(types)
        | PlanType::ScalarMutRef(types)
        | PlanType::NativeSlice(types)
        | PlanType::SliceRef(types)
        | PlanType::SliceMutRef(types) => {
            for ty in types {
                retain_bound(parameters, layouts, ty, bound);
            }
        }
        _ => {}
    }
}

#[cfg(test)]
#[path = "open_callables/runtime_predicate_tests.rs"]
mod runtime_predicate_tests;
