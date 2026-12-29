//! Shared traversal of typed API leaves for publication and admitted-provider projection.

use std::collections::BTreeMap;

use super::model::{
    AliasExport, ClassExport, ConstExport, EnumExport, EnumVariantExport, FieldExport, FieldRequirementExport,
    FunctionExport, ImplementationAssociatedTypeExport, ImplementationTraitBoundExport, ImplementationTypeParamExport,
    LibraryContractMetadata, LibraryExports, LibraryManifest, MethodExport, MethodReadDecoratorExport, ModelExport,
    NewtypeExport, NominalTypeOriginExport, ParamDefaultCallArgExport, ParamDefaultCallSignatureExport,
    ParamDefaultDictEntryExport, ParamDefaultExport, ParamExport, PartialExport, PartialPresetExport, PropertyExport,
    StaticExport, TraitExport, TypeAliasExport, TypeBoundExport, TypeParamExport, TypeRef,
};
use crate::api_metadata::{
    ApiAlias, ApiCallableMetadata, ApiClass, ApiConst, ApiDeclaration, ApiEnum, ApiEnumVariant, ApiFunction, ApiMethod,
    ApiModel, ApiNewtype, ApiPartial, ApiProjectedFunction, ApiProperty, ApiStatic, ApiTrait, ApiTypeAlias,
    CheckedApiMetadata, CheckedApiMetadataPackage, DecoratorArgMetadata, DecoratorCallArgMetadata, DecoratorDictEntry,
    DecoratorMetadata, DecoratorValue,
};

/// Traverse every semantic type position, including generic heads, bounds, defaults and callable binders.
///
/// Publication and provider admission share this traversal so a type position cannot silently lose origin metadata
/// in one projection while retaining it in another. Presentation-only strings are deliberately outside this API.
pub trait VisitTypeRefs {
    /// Visit this value and every nested semantic type position.
    fn visit_type_refs(&mut self, visit: &mut impl FnMut(&mut TypeRef));
}

impl<T: VisitTypeRefs> VisitTypeRefs for Vec<T> {
    /// Apply the shared semantic type visitor to this container and its nested values.
    fn visit_type_refs(&mut self, visit: &mut impl FnMut(&mut TypeRef)) {
        for value in self {
            value.visit_type_refs(visit);
        }
    }
}
impl<T: VisitTypeRefs> VisitTypeRefs for Option<T> {
    /// Apply the shared semantic type visitor to this container and its nested values.
    fn visit_type_refs(&mut self, visit: &mut impl FnMut(&mut TypeRef)) {
        if let Some(value) = self {
            value.visit_type_refs(visit);
        }
    }
}
impl<T: VisitTypeRefs> VisitTypeRefs for Box<T> {
    /// Apply the shared semantic type visitor to this container and its nested values.
    fn visit_type_refs(&mut self, visit: &mut impl FnMut(&mut TypeRef)) {
        (**self).visit_type_refs(visit);
    }
}
impl VisitTypeRefs for TypeRef {
    /// Apply the shared semantic type visitor to this container and its nested values.
    fn visit_type_refs(&mut self, visit: &mut impl FnMut(&mut TypeRef)) {
        visit(self);
        match self {
            Self::Applied { args, .. } => args.visit_type_refs(visit),
            Self::NativeUnion(native) => native.members.visit_type_refs(visit),
            Self::Function { params, return_type } => {
                params.visit_type_refs(visit);
                return_type.visit_type_refs(visit);
            }
            Self::Ownership { inner, .. }
            | Self::TypeToken { inner }
            | Self::Ref { inner }
            | Self::SignatureParam { inner, .. }
            | Self::MutParam { inner } => inner.visit_type_refs(visit),
            Self::Tuple { elements } => elements.visit_type_refs(visit),
            Self::Named { .. }
            | Self::Trait { .. }
            | Self::TypeParam { .. }
            | Self::SelfType
            | Self::RustPath { .. }
            | Self::Unknown => {}
        }
    }
}

// A deliberate exception to the repository's rule against `macro_rules!` outside `incan_derive`, and worth
// stating rather than leaving as drift. This generates the `VisitTypeRefs` implementation for roughly fifty
// manifest types whose only difference is which fields they forward to. Hand-writing them would not make the
// visitor clearer; it would make adding a field a silent omission in whichever of fifty impls was forgotten,
// which is the failure this exists to prevent. `semantic_digest.rs`'s `digest_primitive!` and `digest_sequence!`
// are the same exception for the same reason, and `incan_vocab`'s runtime macros predate both.
//
// The cost is real and belongs here too: a grep for `impl VisitTypeRefs` does not find these, so the list below
// is the only inventory of what the visitor reaches.
macro_rules! type_fields {
    ($($ty:ty => [$($field:ident),*];)*) => { $(
        impl VisitTypeRefs for $ty {
            /// Apply the shared semantic type visitor to this container and its nested values.
            fn visit_type_refs(&mut self, visit: &mut impl FnMut(&mut TypeRef)) {
                $(self.$field.visit_type_refs(visit);)*
            }
        }
    )* };
}

impl VisitTypeRefs for LibraryManifest {
    /// Apply the shared semantic type visitor to the manifest's typed parts.
    fn visit_type_refs(&mut self, visit: &mut impl FnMut(&mut TypeRef)) {
        visit_manifest_type_parts(&mut self.exports, &mut self.contract_metadata, visit);
    }
}

/// Visit every semantic type position of a copy of `manifest`'s typed parts, in the order
/// [`VisitTypeRefs::visit_type_refs`] visits the manifest, without copying the parts that hold no type position, such
/// as its Rust ABI.
pub fn visit_copied_type_refs(manifest: &LibraryManifest, visit: &mut impl FnMut(&mut TypeRef)) {
    let mut exports = manifest.exports.clone();
    let mut contract_metadata = manifest.contract_metadata.clone();
    visit_manifest_type_parts(&mut exports, &mut contract_metadata, visit);
}

/// The typed parts of a manifest, in visiting order.
fn visit_manifest_type_parts(
    exports: &mut LibraryExports,
    contract_metadata: &mut LibraryContractMetadata,
    visit: &mut impl FnMut(&mut TypeRef),
) {
    exports.visit_type_refs(visit);
    contract_metadata.visit_type_refs(visit);
}

type_fields! {
    LibraryContractMetadata => [api];
    LibraryExports => [aliases, partials, models, classes, functions, traits, enums, type_aliases, newtypes, consts, statics];
    TypeParamExport => [bounds];
    TypeBoundExport => [type_args, implementation_type_params];
    ImplementationTypeParamExport => [bounds];
    ImplementationTraitBoundExport => [type_args, associated_types];
    ImplementationAssociatedTypeExport => [ty];
    ParamExport => [ty, default];
    ParamDefaultCallSignatureExport => [params, return_type];
    ParamDefaultCallArgExport => [value];
    ParamDefaultDictEntryExport => [key, value];
    FunctionExport => [type_params, params, return_type, ownership];
    MethodExport => [type_params, params, return_type, ownership, read_decorators];
    MethodReadDecoratorExport => [type_arguments, result];
    FieldExport => [ty, default];
    PropertyExport => [return_type, ownership];
    FieldRequirementExport => [ty];
    PartialPresetExport => [ty];
    PartialExport => [presets, type_params, params, return_type];
    AliasExport => [projected_function, projected_type];
    TypeAliasExport => [type_params, target];
    ModelExport => [type_params, trait_adoptions, fields, properties, methods];
    ClassExport => [type_params, trait_adoptions, fields, properties, methods];
    TraitExport => [type_params, supertraits, requires, properties, methods];
    EnumExport => [type_params, trait_adoptions, variants, methods];
    EnumVariantExport => [fields];
    NewtypeExport => [type_params, trait_adoptions, underlying, methods];
    ConstExport => [ty];
    StaticExport => [ty];
    CheckedApiMetadataPackage => [modules];
    CheckedApiMetadata => [declarations];
    ApiFunction => [decorators, type_params, params, return_type, ownership];
    ApiMethod => [decorators, type_params, params, return_type, ownership, read_decorators];
    ApiCallableMetadata => [type_params, params, return_type, ownership];
    ApiProjectedFunction => [callable, decorators];
    ApiModel => [decorators, type_params, trait_adoptions, fields, properties, methods];
    ApiClass => [decorators, type_params, trait_adoptions, fields, properties, methods];
    ApiProperty => [return_type, ownership];
    ApiTrait => [decorators, type_params, supertraits, requires, properties, methods];
    ApiEnum => [decorators, type_params, trait_adoptions, variants, methods];
    ApiEnumVariant => [fields];
    ApiNewtype => [decorators, type_params, trait_adoptions, underlying, methods];
    ApiTypeAlias => [type_alias];
    ApiConst => [ty];
    ApiStatic => [ty];
    ApiAlias => [projected_function, projected_type];
    ApiPartial => [presets, type_params, params, return_type];
    DecoratorMetadata => [type_args, args, decorated_callable];
    DecoratorDictEntry => [key, value];
}

impl VisitTypeRefs for ApiDeclaration {
    /// Apply the shared semantic type visitor to this container and its nested values.
    fn visit_type_refs(&mut self, visit: &mut impl FnMut(&mut TypeRef)) {
        match self {
            Self::Function(value) => value.visit_type_refs(visit),
            Self::Model(value) => value.visit_type_refs(visit),
            Self::Class(value) => value.visit_type_refs(visit),
            Self::Trait(value) => value.visit_type_refs(visit),
            Self::Enum(value) => value.visit_type_refs(visit),
            Self::Newtype(value) => value.visit_type_refs(visit),
            Self::TypeAlias(value) => value.visit_type_refs(visit),
            Self::Const(value) => value.visit_type_refs(visit),
            Self::Static(value) => value.visit_type_refs(visit),
            Self::Alias(value) => value.visit_type_refs(visit),
            Self::Partial(value) => value.visit_type_refs(visit),
        }
    }
}

impl VisitTypeRefs for ParamDefaultExport {
    /// Apply the shared semantic type visitor to this container and its nested values.
    fn visit_type_refs(&mut self, visit: &mut impl FnMut(&mut TypeRef)) {
        match self {
            Self::List(values) => values.visit_type_refs(visit),
            Self::Dict(values) => values.visit_type_refs(visit),
            Self::Call { args, signature, .. } => {
                args.visit_type_refs(visit);
                signature.visit_type_refs(visit);
            }
            Self::MethodCall { args, .. } => args.visit_type_refs(visit),
            Self::Int(_)
            | Self::Float(_)
            | Self::Bool(_)
            | Self::String(_)
            | Self::Bytes(_)
            | Self::None
            | Self::ConstRef(_)
            | Self::Unsupported => {}
        }
    }
}

/// Project an emitter-owned metadata copy through routes retained by the successful checker.
///
/// Origin-bearing names never double as physical paths. Absolute Rust paths preserve the importing crate root
/// through provider-local union normalization; an absent route produces an unsupported type, never a guessed name.
pub fn with_checked_type_routes<T: VisitTypeRefs>(
    mut value: T,
    routes: Option<&std::collections::HashMap<String, String>>,
) -> T {
    let mut native_members = Vec::new();
    value.visit_type_refs(&mut |ty| {
        if let TypeRef::NativeUnion(native) = ty {
            native_members.push((native.owner.clone(), native.rust_name.clone(), native.members.clone()));
        }
    });
    value.visit_type_refs(&mut |leaf| {
        if let TypeRef::Named { name, origin } | TypeRef::Applied { name, origin, .. } = leaf
            && let Some(identity) = origin.take()
        {
            if let Some(route) = routes
                .and_then(|routes| routes.get(&identity.binding_key()))
                .and_then(|route| route.strip_prefix("pub::"))
            {
                *name = format!("::{route}");
            } else {
                *leaf = TypeRef::Unknown;
            }
        }
    });
    // Native wire members remain semantic evidence. The admitted projection already carries its separately routed
    // member copy, so this general nominal rewrite must not replace the producer's immutable member identities.
    value.visit_type_refs(&mut |ty| {
        if let TypeRef::NativeUnion(native) = ty
            && let Some((_, _, members)) = native_members
                .iter()
                .find(|(owner, name, _)| owner == &native.owner && name == &native.rust_name)
        {
            native.members = members.clone();
        }
    });
    value
}

/// The exact accepted origin a public type leaf retains, independent of how its module stores import bindings.
pub trait TypeOriginLookup {
    /// Materialize only this spelling's origin; an absent or unadmitted binding contributes no origin.
    fn type_origin(&self, name: &str) -> Option<NominalTypeOriginExport>;
}

impl TypeOriginLookup for BTreeMap<String, NominalTypeOriginExport> {
    /// Copy an already decoded origin only when its public leaf needs an owned record.
    fn type_origin(&self, name: &str) -> Option<NominalTypeOriginExport> {
        self.get(name).cloned()
    }
}

impl<T: TypeOriginLookup + ?Sized> TypeOriginLookup for std::sync::Arc<T> {
    /// Read the immutable module view through its shared owner.
    fn type_origin(&self, name: &str) -> Option<NominalTypeOriginExport> {
        self.as_ref().type_origin(name)
    }
}

/// Attach origins selected by the declaring checker to their exact named or generic type positions.
///
/// The view contains accepted bindings from this declaration's module. It is never serialized or used to resolve a
/// consumer name: the resulting leaf carries the exact artifact and declaration identity through later projections.
pub fn with_checked_type_origins<T: VisitTypeRefs>(mut value: T, origins: &(impl TypeOriginLookup + ?Sized)) -> T {
    value.visit_type_refs(&mut |ty| {
        if let TypeRef::Named { name, origin } | TypeRef::Applied { name, origin, .. } = ty
            && origin.is_none()
        {
            *origin = origins.type_origin(name);
        }
    });
    value
}

impl VisitTypeRefs for DecoratorArgMetadata {
    /// Preserve typed decorator arguments through both positional and named metadata projections.
    fn visit_type_refs(&mut self, visit: &mut impl FnMut(&mut TypeRef)) {
        match self {
            Self::Positional { value } | Self::Named { value, .. } => value.visit_type_refs(visit),
        }
    }
}
impl VisitTypeRefs for DecoratorCallArgMetadata {
    /// Traverse ordinary and unpacked symbolic call arguments without interpreting their values.
    fn visit_type_refs(&mut self, visit: &mut impl FnMut(&mut TypeRef)) {
        match self {
            Self::Positional { value }
            | Self::Named { value, .. }
            | Self::PositionalUnpack { value }
            | Self::KeywordUnpack { value } => value.visit_type_refs(visit),
        }
    }
}
impl VisitTypeRefs for DecoratorValue {
    /// Retain nominal origins inside every structured decorator value that contains a semantic type.
    fn visit_type_refs(&mut self, visit: &mut impl FnMut(&mut TypeRef)) {
        match self {
            Self::List { items } => items.visit_type_refs(visit),
            Self::Dict { entries } => entries.visit_type_refs(visit),
            Self::Call { type_args, args, .. } => {
                type_args.visit_type_refs(visit);
                args.visit_type_refs(visit);
            }
            Self::Type { ty } => ty.visit_type_refs(visit),
            Self::Literal { .. } | Self::ConstRef { .. } | Self::SymbolRef { .. } | Self::Unsupported { .. } => {}
        }
    }
}

/// Return whether any type reference inside a value is an anonymous native union.
///
/// This is the single implementation. `TypeRef::has_native_union` is the same question asked of one type
/// reference, and delegates here; nothing else should re-fold the visitor to answer it, because a second fold is
/// how the two spellings drifted apart in the first place.
pub fn contains_native_union(value: &(impl VisitTypeRefs + Clone)) -> bool {
    let mut found = false;
    value
        .clone()
        .visit_type_refs(&mut |ty| found |= matches!(ty, crate::library_manifest::TypeRef::NativeUnion(_)));
    found
}

/// Route one union's producer-local nominal leaves under the Rust owner already selected for it, and attach the
/// resulting physical projection.
///
/// The leaf rewriting is the delicate half and it is written once here: a producer-local nominal is a name in the
/// owner's crate, while a collection head, the union wrapper itself, `decimal`, and anything already absolute are
/// not, so prefixing those would name a type that does not exist. Both owner-resolution strategies — the admitted
/// provider graph, and a provider that owns its own unions — end here rather than each keeping a copy.
fn attach_owner_projection(
    bound: &mut crate::library_manifest::NativeUnionExport,
    dependency_root: &str,
    rust_owner: String,
    mut members: Vec<TypeRef>,
) {
    members.visit_type_refs(&mut |member| match member {
        TypeRef::Named { name, origin: None } if !name.starts_with("::") => {
            if matches!(
                super::resolved_type_from_manifest_type_ref(&TypeRef::Named {
                    name: name.clone(),
                    origin: None
                }),
                crate::symbols::ResolvedType::Named(_)
            ) {
                *name = format!("{rust_owner}::{name}");
            }
        }
        TypeRef::Applied { name, origin: None, .. }
            if !name.starts_with("::")
                && incan_lang::lang::types::collections::from_str(name).is_none()
                && name != incan_lang::lang::types::UNION_TYPE_NAME
                && name != "decimal" =>
        {
            *name = format!("{rust_owner}::{name}");
        }
        _ => {}
    });
    bound.checked_projection = Some(Box::new(super::model::NativeUnionProjection {
        dependency_root: dependency_root.to_string(),
        rust_owner,
        members,
        nominal_origins: BTreeMap::new(),
    }));
}

/// Bind the native unions a compiled SDK provider owns itself, whose physical owner is the provider's own crate.
///
/// [`with_checked_native_unions`] resolves an owner through the admitted public-artifact graph, and an SDK provider
/// is not in it: that graph is built from project-dependency records, so looking one up fails with "union import
/// container is unavailable". The lookup exists to answer *which* artifact owns a union that a consumer merely
/// names. An SDK provider seeding its own manifest already knows: it is the owner, its crate is the physical route,
/// and there is no second representation to reconcile against.
///
/// Unprojected unions are the only ones touched, so a manifest that has already been through the plan-based path is
/// unchanged. A `SelectedArtifact` union names some *other* owner and is left alone here, because answering that is
/// exactly what the artifact graph is for.
pub fn with_self_owned_native_unions<T: VisitTypeRefs>(mut value: T, provider_crate: &str) -> T {
    use crate::library_manifest::NativeUnionOwnerExport;
    let rust_owner = format!("::{provider_crate}");
    value.visit_type_refs(&mut |ty| {
        let TypeRef::NativeUnion(native) = ty else {
            return;
        };
        if native.checked_projection.is_some() || native.owner != NativeUnionOwnerExport::ContainingArtifact {
            return;
        }
        let mut bound = native.for_publication();
        let members = with_self_owned_native_unions(bound.members.clone(), provider_crate);
        attach_owner_projection(&mut bound, provider_crate, rust_owner.clone(), members);
        *native = bound;
    });
    value
}

/// Attach one source module's checked nominal bindings to its consumer-only native conversion projections.
pub fn with_native_nominal_origins<T: VisitTypeRefs>(
    mut value: T,
    origins: &BTreeMap<String, NominalTypeOriginExport>,
) -> T {
    /// Include nested physical carriers while preserving the ordinary semantic visitor's immutable wire walk.
    fn attach(ty: &mut TypeRef, origins: &BTreeMap<String, NominalTypeOriginExport>) {
        if let TypeRef::NativeUnion(native) = ty
            && let Some(projection) = &mut native.checked_projection
        {
            projection.nominal_origins = origins.clone();
            projection.members.visit_type_refs(&mut |ty| attach(ty, origins));
        }
    }
    value.visit_type_refs(&mut |ty| attach(ty, origins));
    value
}

impl VisitTypeRefs for super::ownership::OwnershipExport {
    /// Ownership metadata uses the same nominal origin and route visitor as the callable signature.
    fn visit_type_refs(&mut self, visit: &mut impl FnMut(&mut TypeRef)) {
        if let Self::Checked(contract) = self {
            for mode in &mut contract.modes {
                mode.underlying.visit_type_refs(visit);
            }
        }
    }
}
