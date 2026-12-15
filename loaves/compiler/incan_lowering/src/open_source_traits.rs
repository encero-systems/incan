//! Lower checked source-trait declarations and their open dispatch signatures.

use std::collections::BTreeMap;
use std::sync::Arc;

use incan_mir_plan_native::{OpenBound, OpenTrait, OpenTraitField, OpenTraitMethod, PlanExport};
use incan_semantics_core::body_ir::{BodyIrModule, TraitTypeArgument};
use incan_semantics_core::{CanonicalSymbolId, IncanCallableParam, IncanType, encode_emitted_symbol};

use crate::generic_layouts::{generic_callable_input, generic_field_type};
use crate::native_type_identity::ConstructorIndex;
use crate::open_callables::{OpenBinder, OpenDeclaration, OpenSelf, OpenTraitBody, SourceBody, item_names};
use crate::traits::instantiate_type;

/// A source trait whose checked signature defines the native contract.
#[derive(Debug)]
pub struct OpenSourceTrait {
    /// Ordered trait binders after Self.
    pub parameters: Vec<String>,
    /// Exact native identities of the directly extended traits.
    pub supertraits: Vec<OpenSourceBound>,
    /// Checked associated functions and methods in declaration order.
    pub slots: Vec<OpenSourceSlot>,
    /// Checked storage requirements in declaration order.
    pub fields: Vec<OpenSourceField>,
}

/// One storage requirement whose identity is derived by the checker from the declaring trait.
#[derive(Debug)]
pub struct OpenSourceField {
    /// The exact checked selection used by the default body and adopter records.
    pub canonical: CanonicalSymbolId,
    /// The checked required storage type.
    pub ty: IncanType,
}

/// One checked trait bound before its argument types are placed in the native binder scope.
#[derive(Clone, Debug)]
pub struct OpenSourceBound {
    /// The canonical native trait destination.
    pub path: String,
    /// Explicit arguments from the checked source contract.
    pub arguments: Vec<IncanType>,
}

impl OpenSourceBound {
    /// Qualify nominal arguments in their authored module and project the checked native type terms.
    pub(crate) fn native(
        &self,
        scope: Option<&NominalScope<'_>>,
        constructors: &ConstructorIndex,
        module: &BodyIrModule,
        names: &[String],
    ) -> Result<OpenBound, String> {
        let arguments = self
            .arguments
            .iter()
            .map(|argument| {
                let mut argument = argument.clone();
                if let Some(scope) = scope {
                    scope.qualify(&mut argument);
                }
                generic_field_type(constructors, module, &argument, names)
            })
            .collect::<Result<_, _>>()?;
        Ok(OpenBound {
            path: self.path.clone(),
            arguments,
        })
    }
}

/// A checked associated callable before its native layout is selected.
#[derive(Debug)]
pub struct OpenSourceSlot {
    /// The checker-selected slot identity, shared by declarations and call sites.
    pub canonical: CanonicalSymbolId,
    /// The Rust-visible associated item name.
    pub name: String,
    /// Shared or exclusive receiver, or no receiver for an associated function.
    pub receiver: Option<bool>,
    /// Checked parameter types and passing modes.
    pub inputs: Vec<IncanCallableParam>,
    /// Checked result, potentially containing Self.
    pub output: IncanType,
    /// The defining trait supplies a checked default body.
    pub default: bool,
}

/// Derive a trait's native path from its declaration identity, independent of any public alias.
pub fn open_native_trait_path(identity: &CanonicalSymbolId) -> String {
    format!("crate::{}", open_trait_name(identity))
}

/// Name the physical trait independently of the canonical alias used by Loaf dependencies.
pub(crate) fn open_trait_name(identity: &CanonicalSymbolId) -> String {
    use incan_semantics_core::stable_identity::{StableDeclarationId, StableDeclarationLocation};
    // Source traits are declared in a package module, never inside a callable.
    let stable = StableDeclarationId {
        namespace: identity.namespace,
        origin: identity.origin.clone(),
        declaration_name: identity.declaration_name.clone(),
        kind: identity.kind.clone(),
        location: StableDeclarationLocation::ModuleLevel,
        signature: None,
    };
    format!("__incan_source_trait_{}", encode_emitted_symbol(&stable))
}

/// Build one native trait alongside the checked bodies that implement its slots.
pub(crate) struct SourceTraitItems {
    pub(crate) traits: Vec<OpenTrait>,
    /// Original checked trait bindings for publication alongside the emitted native definitions.
    pub(crate) exports: Vec<PlanExport>,
    pub(crate) required: BTreeMap<CanonicalSymbolId, OpenTraitBody>,
    pub(crate) slots: BTreeMap<CanonicalSymbolId, Arc<NativeSourceSlot>>,
    pub(crate) fields: BTreeMap<CanonicalSymbolId, Arc<NativeSourceField>>,
}

/// Exact source field selection available to a trait default's checked body.
#[derive(Debug)]
pub(crate) struct NativeSourceField {
    pub(crate) trait_path: String,
    pub(crate) name: String,
    pub(crate) binders: Vec<String>,
    pub(crate) ty: IncanType,
}

/// The emitter and the call planner use this same checked signature for a selected slot.
#[derive(Debug)]
pub(crate) struct NativeSourceSlot {
    pub(crate) path: String,
    pub(crate) receiver: Option<bool>,
    pub(crate) binders: Vec<String>,
    pub(crate) inputs: Vec<IncanCallableParam>,
    pub(crate) output: IncanType,
}

impl SourceTraitItems {
    /// Keep a complete trait or report its missing native signature before using it as a bound.
    pub(crate) fn checked(
        declarations: &BTreeMap<CanonicalSymbolId, OpenSourceTrait>,
        constructors: &ConstructorIndex,
        module: &BodyIrModule,
        bodies: &BTreeMap<&CanonicalSymbolId, Option<SourceBody<'_>>>,
    ) -> Result<Self, String> {
        let mut result = Self {
            traits: Vec::new(),
            exports: Vec::new(),
            required: BTreeMap::new(),
            slots: BTreeMap::new(),
            fields: BTreeMap::new(),
        };
        for (identity, declaration) in declarations {
            let path = open_native_trait_path(identity);
            let name = open_trait_name(identity);
            let scope = NominalScope::checked(identity, module);
            let mut parameters = vec!["Self".to_owned()];
            parameters.extend(declaration.parameters.iter().cloned());
            let mut methods = Vec::new();
            for slot in &declaration.slots {
                let mut inputs = slot.inputs.clone();
                for input in &mut inputs {
                    scope.qualify(&mut input.ty);
                }
                let mut output = slot.output.clone();
                scope.qualify(&mut output);
                // A checked value placeholder contributes a slot without an executable default.
                let default = default_names(identity, slot, bodies)?;
                let helper = default.as_ref().map(|(_, helper)| helper.clone());
                let method = layout(slot, &inputs, &output, &parameters, constructors, module, helper)
                    .map_err(|error| format!("source trait {}.{}: {error}", identity.declaration_name, slot.name))?;
                result.slots.insert(
                    slot.canonical.clone(),
                    Arc::new(NativeSourceSlot {
                        path: format!("{path}::{}", slot.name),
                        receiver: slot.receiver,
                        binders: declaration.parameters.clone(),
                        inputs,
                        output,
                    }),
                );
                if let Some(names) = default {
                    let mut binders = vec![OpenBinder {
                        name: "__IncanSelf".into(),
                        bounds: vec![OpenSourceBound {
                            path: path.clone(),
                            arguments: declaration.parameters.iter().cloned().map(IncanType::TypeVar).collect(),
                        }],
                    }];
                    binders.extend(declaration.parameters.iter().cloned().map(|name| OpenBinder {
                        name,
                        bounds: Vec::new(),
                    }));
                    result.required.insert(
                        slot.canonical.clone(),
                        OpenTraitBody {
                            declaration: OpenDeclaration {
                                parameters: binders,
                                method: None,
                                source_self: OpenSelf::TraitDefault,
                            },
                            names,
                        },
                    );
                }
                methods.push(method);
            }
            let mut fields = Vec::new();
            for requirement in &declaration.fields {
                let mut ty = requirement.ty.clone();
                scope.qualify(&mut ty);
                let name = &requirement.canonical.declaration_name;
                let layout = generic_field_type(constructors, module, &ty, &parameters)?;
                fields.push(OpenTraitField {
                    name: name.clone(),
                    ty: layout,
                });
                result.fields.insert(
                    requirement.canonical.clone(),
                    Arc::new(NativeSourceField {
                        trait_path: path.clone(),
                        name: name.clone(),
                        binders: declaration.parameters.clone(),
                        ty,
                    }),
                );
            }
            result.exports.push(PlanExport {
                name: name.trim_start_matches("__incan_source_trait_").to_owned(),
                path,
                declaration: Some(identity.clone()),
            });
            result.traits.push(OpenTrait {
                name,
                parameters: declaration.parameters.clone(),
                supertraits: declaration
                    .supertraits
                    .iter()
                    .map(|bound| bound.native(Some(&scope), constructors, module, &parameters))
                    .collect::<Result<_, _>>()?,
                methods,
                fields,
                implementations: Vec::new(),
            });
        }
        Ok(result)
    }
}

/// Name a default against its declaring trait. A Self receiver alone has no concrete nominal owner.
fn default_names(
    owner: &CanonicalSymbolId,
    slot: &OpenSourceSlot,
    bodies: &BTreeMap<&CanonicalSymbolId, Option<SourceBody<'_>>>,
) -> Result<Option<(String, String)>, String> {
    let Some((body, _, _)) = bodies.get(&slot.canonical).copied().flatten().filter(|_| slot.default) else {
        return Ok(None);
    };
    if body.block.stmts.is_empty()
        && body.return_type != IncanType::Primitive(incan_semantics_core::IncanPrimitiveType::Unit)
    {
        return Ok(None);
    }
    item_names(body, Some(owner)).map(Some).ok_or_else(|| {
        format!(
            "source trait {}.{} has no stable checked default identity",
            owner.declaration_name, slot.name
        )
    })
}

/// Source-local API type spellings resolve in the owning trait's checked module.
pub(crate) struct NominalScope<'a> {
    keys: BTreeMap<&'a str, Option<String>>,
}

impl<'a> NominalScope<'a> {
    /// Bind source names to the exact stable carrier from that module. Collisions grant no native type.
    pub(crate) fn checked(owner: &CanonicalSymbolId, module: &'a BodyIrModule) -> Self {
        let mut keys = BTreeMap::<_, Option<_>>::new();
        let entries = module
            .nominal_declarations
            .iter()
            .map(|declaration| (&declaration.canonical, declaration.carrier_name()))
            .chain(
                module
                    .enum_declarations
                    .iter()
                    .map(|declaration| (&declaration.canonical, declaration.carrier_name())),
            );
        for (identity, carrier) in entries {
            if identity.origin == owner.origin {
                keys.entry(identity.declaration_name.as_str())
                    .and_modify(|previous| {
                        if previous.as_deref() != Some(carrier.as_str()) {
                            *previous = None;
                        }
                    })
                    .or_insert(Some(carrier));
            }
        }
        Self { keys }
    }

    /// Qualify local named leaves while preserving already-resolved native/imported identities.
    fn qualify(&self, ty: &mut IncanType) {
        match ty {
            IncanType::Named(name) => self.name(name),
            IncanType::Generic { base, args } => {
                self.name(base);
                for argument in args {
                    self.qualify(argument);
                }
            }
            IncanType::Tuple(elements) => {
                for element in elements {
                    self.qualify(element);
                }
            }
            IncanType::Ref(inner) | IncanType::RefMut(inner) => self.qualify(inner),
            IncanType::Function { params, return_type } => {
                for parameter in params {
                    self.qualify(&mut parameter.ty);
                }
                self.qualify(return_type);
            }
            _ => {}
        }
    }

    /// Leave nonlocal and compound spellings for their existing native type resolver.
    fn name(&self, name: &mut String) {
        if let Some(Some(carrier)) = self.keys.get(name.as_str()) {
            name.clone_from(carrier);
        }
    }
}

/// Project the source slot's signatures, including Self inside applied result types.
fn layout(
    slot: &OpenSourceSlot,
    inputs: &[IncanCallableParam],
    output: &IncanType,
    parameters: &[String],
    constructors: &ConstructorIndex,
    module: &BodyIrModule,
    default_body: Option<String>,
) -> Result<OpenTraitMethod, String> {
    let receiver = &IncanType::TypeVar("Self".into());
    let inputs = inputs
        .iter()
        .map(|input| {
            let mut input = input.clone();
            input.ty = instantiate_type(&input.ty, receiver, &[]);
            generic_callable_input(constructors, module, &input, parameters)
        })
        .collect::<Result<_, _>>()?;
    let output = instantiate_type(output, receiver, &[]);
    let output = generic_field_type(constructors, module, &output, parameters)?;
    Ok(OpenTraitMethod {
        name: slot.name.clone(),
        receiver: slot.receiver,
        inputs,
        output,
        default_body,
    })
}

impl NativeSourceSlot {
    /// Close a slot in the checked trait scope before selecting its native ABI.
    pub(crate) fn arguments(&self, arguments: &[IncanType]) -> Result<Vec<TraitTypeArgument>, String> {
        if self.binders.len() != arguments.len() {
            return Err(format!("wrong checked trait argument count for {}", self.path));
        }
        Ok(self
            .binders
            .iter()
            .cloned()
            .zip(arguments.iter().cloned())
            .map(|(parameter, argument)| TraitTypeArgument { parameter, argument })
            .collect())
    }
}
