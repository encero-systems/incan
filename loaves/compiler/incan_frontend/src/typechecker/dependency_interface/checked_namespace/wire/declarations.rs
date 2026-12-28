//! Native projection of the compiler declarations in the checked editable namespace.
//! Exhaustive patterns make an added field or alternative a compiler error until its Crumb contract is assigned.

use super::super::{CheckedNamespaceInterface, NamespaceCompiledType, NamespaceMemberIdentities};
use super::{Cell, Project, read_fields};
use crate::api_metadata::{
    ApiAlias, ApiCallableMetadata, ApiClass, ApiConst, ApiDeclaration, ApiDocstring, ApiDocstringEntry,
    ApiDocstringReturn, ApiEnum, ApiEnumVariant, ApiEnumVariantAlias, ApiFunction, ApiMethod, ApiModel, ApiNewtype,
    ApiPartial, ApiProjectedFunction, ApiProperty, ApiStatic, ApiTrait, ApiTypeAlias, CheckedApiMetadata,
    DecoratorArgMetadata, DecoratorCallArgMetadata, DecoratorDictEntry, DecoratorMetadata, DecoratorValue,
    SafeMetadataValue, SourceAnchor,
};
use crate::library_manifest::{
    CanonicalIdentityExport, CanonicalIdentityNamespaceExport, CanonicalIdentityOriginExport,
    CanonicalIdentitySpanExport, ClassExport, ConstExport, EnumExport, EnumValueExport, EnumValueTypeExport,
    EnumVariantAliasExport, EnumVariantExport, FieldExport, FieldRequirementExport, ImplementationAssociatedTypeExport,
    ImplementationTraitBoundExport, ImplementationTraitBoundOriginExport, ImplementationTypeParamExport,
    MadePrivateExport, MadePrivateTypeExport, MemberVisibilityExport, MethodExport, MethodReadDecoratorExport,
    ModelExport, NativeUnionExport, NativeUnionOwnerExport, NativeUnionProjection, NewtypeConstraintExport,
    NewtypeConstraintKeyExport, NewtypeExport, NominalTypeOriginExport, OwnershipExport, ParamDefaultCallArgExport,
    ParamDefaultCallSignatureExport, ParamDefaultDictEntryExport, ParamDefaultExport, ParamExport, ParamKindExport,
    PartialExport, PartialPresetExport, PartialTargetKindExport, PresetDictEntryExport, PresetModelFieldExport,
    PresetValueExport, PropertyExport, ReceiverExport, StaticExport, TraitExport, TypeAliasExport, TypeBoundExport,
    TypeParamExport, TypeRef,
};
use crate::loaf_index::LoafIdentity;
use crate::ownership_metadata::{
    AccessMode, OwnershipContract, ResultDependency, SourceSlot, StoredBorrows, TypeComponent,
};
use crate::typechecker::ownership_contracts::defaults::DefaultValue;
use incan_lang::lang::types::ownership::OwnershipMode;
use incan_semantics_core::body_ir::LifecycleMetadata;
use incan_semantics_core::{
    CanonicalSymbolId, HirSourceSpan, IncanCallableParam, IncanCallableParamKind, IncanInputAccess, IncanPrimitiveType,
    IncanType, NumericTypeId, RuntimeBuiltinType, ScopeDiscriminant, SemanticSourceTargetKind, SymbolNamespace,
    SymbolOrigin,
};

/// Implement [`Project`] for a one-field tuple wrapper as a record of that field under one member identity.
///
/// `tuple_model!(Wrapper, 0x1)` expands to:
///
/// ```ignore
/// impl Project for Wrapper {
///     fn project(&self) -> Cell { Cell::Record(vec![(0x1, self.0.project())]) }
///     fn restore(value: Cell) -> Result<Self, String> {
///         let Cell::Record(fields) = value else { return Err("expected namespace Wrapper".into()) };
///         let [value] = read_fields(fields, [0x1])?;
///         Ok(Self(Project::restore(value)?))
///     }
/// }
/// ```
///
/// `tuple_record!` in the executable codec is the same shape with its own error text.
macro_rules! tuple_model {
    ($model:ident, $id:literal) => {
        impl Project for $model {
            fn project(&self) -> Cell {
                Cell::Record(vec![($id, self.0.project())])
            }

            fn restore(value: Cell) -> Result<Self, String> {
                let Cell::Record(fields) = value else {
                    return Err(concat!("expected namespace ", stringify!($model)).into());
                };
                let [value] = read_fields(fields, [$id])?;
                Ok(Self(Project::restore(value)?))
            }
        }
    };
}

include!("projection.rs");
include!("projection_support.rs");

impl Project for incan_semantics_core::SemanticRegistrySubjectKind {
    /// Keep a stable discriminator for each checked subject kind.
    fn project(&self) -> Cell {
        Cell::Unsigned(match self {
            Self::Function => 0,
            Self::Method => 1,
            Self::CompilationUnit => 2,
            Self::Package => 3,
        })
    }

    /// Refuse a discriminator this compiler does not recognize.
    fn restore(cell: Cell) -> Result<Self, String> {
        match cell {
            Cell::Unsigned(0) => Ok(Self::Function),
            Cell::Unsigned(1) => Ok(Self::Method),
            Cell::Unsigned(2) => Ok(Self::CompilationUnit),
            Cell::Unsigned(3) => Ok(Self::Package),
            _ => Err("unknown checked namespace registry subject".to_owned()),
        }
    }
}

impl Project for MethodReadDecoratorExport {
    /// Preserve the canonically selected target, checked arguments, and result in declaration order.
    fn project(&self) -> Cell {
        Cell::Tuple(vec![
            self.target.project(),
            self.type_arguments.project(),
            self.result.project(),
            self.result_dependency.project(),
        ])
    }

    /// Restore one application without resolving a decorator from its printed spelling.
    fn restore(value: Cell) -> Result<Self, String> {
        let Cell::Tuple(parts) = value else {
            return Err("expected checked method read decorator tuple".into());
        };
        let [target, type_arguments, result, result_dependency] = parts
            .try_into()
            .map_err(|_| "checked method read decorator needs four values")?;
        Ok(Self {
            target: Project::restore(target)?,
            type_arguments: Project::restore(type_arguments)?,
            result: Project::restore(result)?,
            result_dependency: Project::restore(result_dependency)?,
        })
    }
}
