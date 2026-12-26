//! Checked executable Body IR uses the same explicit typed projection as declaration rows.

use super::{Cell, CheckedNamespaceError, NamespaceCell, Project, read_fields};
use crate::body_ir::DecoratorApplication;
use incan_lang::errors::ErrorKind;
use incan_lang::lang::builtins::{BuiltinFnId, BuiltinMethodId};
use incan_lang::lang::surface::methods::bytes_methods::BytesMethodId;
use incan_lang::lang::surface::methods::clone_methods::CloneMethodId;
use incan_lang::lang::surface::methods::dict_methods::DictMethodId;
use incan_lang::lang::surface::methods::float_methods::FloatMethodId;
use incan_lang::lang::surface::methods::frozen_bytes_methods::FrozenBytesMethodId;
use incan_lang::lang::surface::methods::frozen_dict_methods::FrozenDictMethodId;
use incan_lang::lang::surface::methods::frozen_list_methods::FrozenListMethodId;
use incan_lang::lang::surface::methods::frozen_set_methods::FrozenSetMethodId;
use incan_lang::lang::surface::methods::iterator_methods::IteratorMethodId;
use incan_lang::lang::surface::methods::list_methods::ListMethodId;
use incan_lang::lang::surface::methods::option_methods::OptionMethodId;
use incan_lang::lang::surface::methods::result_methods::ResultMethodId;
use incan_lang::lang::surface::methods::set_methods::SetMethodId;
use incan_lang::lang::surface::methods::string_methods::StringMethodId;
use incan_lang::lang::types::numerics::{IntegerHelperFamily, IntegerHelperOperation, NumericResizeMethodId};
use incan_semantics_core::CompilerNodeId;
use incan_semantics_core::body_ir::{
    AggregateKind, ArgumentBinding, ArgumentElement, AssertionKind, BinOp, Block, Body, BodyIrModule, BoundArgument,
    CallableParam, CallableParamDefault, CallableRepresentation, CallableTarget, Callee, CheckedBridgeCall,
    CheckedBridgeOperation, CheckedForeignCall, CheckedInputParameter, CheckedInputProfile, CheckedOwnedInitializer,
    ClassInheritance, ClassMethodImplementation, ClosureBody, Constant, ConstantDeclaration, ConstructorTarget,
    DefaultComputation, DictEntry, EntrypointEffect, EnumDeclaration, EnumVariantDeclaration, EnumVariantTarget,
    ExplicitInputBinding, FieldMetadata, FieldlessEnumDeclaration, FieldlessEnumVariantDeclaration,
    FieldlessEnumVariantTarget, FormatPart, FormatStyle, GeneratorBody, GlobalPlace, GlobalWritePolicy, HelperOp,
    ImplementedTrait, IsInstanceRvalue, IsInstanceTarget, IterProtocol, LinkedStaticAccessors,
    LinkedStaticGuardAccessors, LoafCallable, LoafTraitCall, LocalCallableTarget, LocalDecl, LocalId, LocalOrigin,
    MatchArm, MethodPartialDefaults, MethodTarget, NamedCallableTarget, NativeCallableParameter, NativeClosureStorage,
    NativeUnionDeclaration, NewtypeDeserialize, NewtypePredicate, NewtypeStringConversion, NominalDeclaration,
    NominalPatternTarget, NumericNewtypeConstant, Operand, OwnershipFact, PanicFact, PanicReason, Pattern,
    PatternBinding, Place, PlaceElem, PlaceOperand, PlaceRoot, PrimitiveTraitAdapter, ProviderActivation,
    ProviderActivationState, ProviderOperationInput, ProviderOperationPlan, RaceArm, ReflectionOperation,
    ResultVariant, ResultVariantKind, ReturnedView, Rvalue, ScopeId, ScopeInfo, SpreadElement, SpreadKind, Statement,
    StatementKind, StaticDeclaration, StaticInitializer, StringConversionContract, StringConversionSelection,
    TraitAdoption, TraitFieldImplementation, TraitImplementation, TraitTypeArgument, TryErrorRouting,
    TypeAliasDeclaration, TypeMetadataOperation, TypeMetadataTarget, TypedNumericConstant, UnOp, UnsafeAcknowledgment,
    ValidatedConstructor, ValueEnumBacking, ValueEnumDeclaration, ValueEnumVariantDeclaration, ValueEnumVariantTarget,
};
use incan_semantics_core::record_identity::{CheckedRename, RecordIdentityAbsence, RecordPackageIdentity};
use incan_semantics_core::{AbiV0RuntimeRequirement, CompilerNodeKind};

mod declaration_ids;
pub(super) mod decorated;
use decorated::{DecoratedBindingRow, DecoratedLayout, DecoratedRows};

/// Implement [`Project`] for a model that persists only some of its fields: the listed fields travel under their
/// member identities, and the `default [...]` fields are not written and restored as `Default::default()`.
///
/// `model_with_omissions!(Frame { name: 0x1 } default [cache])` expands to:
///
/// ```ignore
/// impl Project for Frame {
///     fn project(&self) -> Cell {
///         let Self { name, cache: _ } = self;
///         Cell::Record(vec![(0x1, name.project())])
///     }
///     fn restore(value: Cell) -> Result<Self, String> {
///         let Cell::Record(fields) = value else { return Err("expected checked executable Frame".into()) };
///         let [name] = read_fields(fields, [0x1])?;
///         Ok(Self { name: Project::restore(name)?, cache: Default::default() })
///     }
/// }
/// ```
macro_rules! model_with_omissions {
    ($ty:ty { $($field:ident : $id:literal),* $(,)? } default [$($omitted:ident),+]) => {
        impl Project for $ty {
            /// Project every persisted field while ignoring the named invocation-only fields.
            fn project(&self) -> Cell {
                let Self { $($field),*, $($omitted: _),+ } = self;
                Cell::Record(vec![$(($id, $field.project())),*])
            }

            /// Restore the persisted fields and initialize the named invocation-only fields to their defaults.
            fn restore(value: Cell) -> Result<Self, String> {
                let Cell::Record(fields) = value else {
                    return Err(concat!("expected checked executable ", stringify!($ty)).into());
                };
                let [$($field),*] = read_fields(fields, [$($id),*])?;
                Ok(Self { $($field: Project::restore($field)?),*, $($omitted: Default::default()),+ })
            }
        }
    };
}

/// Project a module with its decorated bindings as [`DecoratedBindingRow`]s, and keep the selective module
/// reader on the same field identities as the complete projection.
///
/// Each binding's original travels at its wrapper's position in `bodies`, and its module storage is left out of
/// `static_declarations`; [`decorated::expand`] rebuilds both when the module is restored. The schema lists
/// `decorated_bindings` first and the distinct applications they point at, `decorator_applications`, second.
macro_rules! module_projection {
    (BodyIrModule {
        decorated_bindings : $decorated:literal,
        decorator_applications : $applications:literal,
        $($field:ident : $id:literal),* $(,)?
    } default [$($omitted:ident),+]) => {
        /// Project every persisted field, taking the frames, storage and binding rows from the decorated layout.
        fn project_module(module: &BodyIrModule, layout: &DecoratedLayout) -> Cell {
            let BodyIrModule { decorated_bindings: _, $($field),*, $($omitted: _),+ } = module;
            let mut fields = vec![($decorated, layout.rows()), ($applications, layout.applications())];
            $(fields.push(($id, match stringify!($field) {
                "bodies" => layout.bodies(module),
                "static_declarations" => layout.statics(module),
                _ => $field.project(),
            }));)*
            Cell::Record(fields)
        }

        /// Restore the persisted fields and return the binding rows that complete the frames and storage.
        fn restore_module(value: Cell) -> Result<(BodyIrModule, DecoratedRows), String> {
            let Cell::Record(fields) = value else {
                return Err("expected checked executable BodyIrModule".into());
            };
            let [decorated, applications, $($field),*] = read_fields(fields, [$decorated, $applications, $($id),*])?;
            let module = BodyIrModule {
                decorated_bindings: Vec::new(),
                $($field: Project::restore($field)?,)*
                $($omitted: Default::default(),)+
            };
            let rows = DecoratedRows { rows: Vec::restore(decorated)?, applications: Vec::restore(applications)? };
            Ok((module, rows))
        }

        /// Read the module shell without the three declaration lists supplied by indexed row selection.
        pub(super) fn restore_module_shell(
            mut read: impl FnMut(&[u8]) -> Result<Cell, String>,
        ) -> Result<(BodyIrModule, DecoratedRows), String> {
            let fields: [(&str, u64); 17] = [
                ("decorated_bindings", $decorated),
                ("decorator_applications", $applications),
                $( (stringify!($field), $id), )*
            ];
            let cells = fields.into_iter().map(|(name, identity)| {
                let cell = match name {
                    "bodies" | "nominal_declarations" | "loaf_callables" => Cell::List(Vec::new()),
                    _ => read(&identity.to_be_bytes()[2..])?,
                };
                Ok((identity, cell))
            }).collect::<Result<_, String>>()?;
            restore_module(Cell::Record(cells))
        }
    };
}

/// Implement [`Project`] for a one-field tuple wrapper as a record of that field under one member identity, keeping
/// the wrapper distinct from its field's own storage type.
///
/// `tuple_record!(Handle, 0x1)` expands to:
///
/// ```ignore
/// impl Project for Handle {
///     fn project(&self) -> Cell { Cell::Record(vec![(0x1, self.0.project())]) }
///     fn restore(value: Cell) -> Result<Self, String> {
///         let Cell::Record(fields) = value else { return Err("expected checked executable Handle".into()) };
///         let [inner] = read_fields(fields, [0x1])?;
///         Ok(Self(Project::restore(inner)?))
///     }
/// }
/// ```
///
/// Same shape as `tuple_model!` in the declarations codec; only the refusal text differs.
macro_rules! tuple_record {
    ($ty:ident, $id:literal) => {
        impl Project for $ty {
            /// Keep a nominal wrapper distinct from its sole field's storage type.
            fn project(&self) -> Cell {
                Cell::Record(vec![($id, self.0.project())])
            }

            /// Restore the tagged wrapper from its one exact field.
            fn restore(value: Cell) -> Result<Self, String> {
                let Cell::Record(fields) = value else {
                    return Err(concat!("expected checked executable ", stringify!($ty)).into());
                };
                let [inner] = read_fields(fields, [$id])?;
                Ok(Self(Project::restore(inner)?))
            }
        }
    };
}

impl Project for CompilerNodeId {
    /// Preserve the node kind and complete semantic path, including generated anchors.
    fn project(&self) -> Cell {
        Cell::Record(vec![
            (0x0b27c158feb3, self.kind().project()),
            (0xa0af9f865bf6, Cell::Text(self.path().to_owned())),
        ])
    }

    /// Recreate the original node identity without inferring its kind from path spelling.
    fn restore(value: Cell) -> Result<Self, String> {
        let Cell::Record(fields) = value else {
            return Err("expected checked executable node identity".into());
        };
        let [kind, path] = read_fields(fields, [0x0b27c158feb3, 0xa0af9f865bf6])?;
        Ok(Self::new(Project::restore(kind)?, String::restore(path)?))
    }
}

include!("executable_projection.rs");

/// Project one checked body under the shared graph Body IR contract.
pub fn executable_body_value(body: &Body) -> NamespaceCell {
    body.project()
}

/// Restore one admitted executable body before binding its selected physical provenance.
pub fn restore_executable_body_value(value: NamespaceCell) -> Result<Body, CheckedNamespaceError> {
    Body::restore(value).map_err(CheckedNamespaceError::Restore)
}

/// Project the completed module's executable fields under the graph Body IR contract.
///
/// A decorated binding that its original and application do not rebuild exactly is refused.
pub fn executable_module_value(module: &BodyIrModule) -> Result<NamespaceCell, CheckedNamespaceError> {
    let layout = DecoratedLayout::of(module).map_err(CheckedNamespaceError::Invalid)?;
    Ok(project_module(module, &layout))
}

/// Restore an admitted checked module with fresh defaults for invocation-only state.
pub fn restore_executable_module_value(value: NamespaceCell) -> Result<BodyIrModule, CheckedNamespaceError> {
    let (mut module, rows) = restore_module(value).map_err(CheckedNamespaceError::Restore)?;
    decorated::expand(&mut module, rows).map_err(CheckedNamespaceError::Restore)?;
    for nominal in &module.nominal_declarations {
        for adoption in &nominal.trait_adoptions {
            incan_semantics_core::executable_representation::validate_required_trait_fields(nominal, &adoption.fields)?;
        }
    }
    Ok(module)
}

/// Check the graph-only body and module round trips against actual checked facts and portable admission.
#[cfg(test)]
pub(crate) fn verify_executable_codec(mut expected: BodyIrModule) -> Result<(), String> {
    use super::{to_atom, to_cell};
    let adoption = expected
        .nominal_declarations
        .iter()
        .find_map(|nominal| nominal.trait_adoptions.first())
        .ok_or("missing checked adoption")?;
    assert_eq!(adoption.fields.len(), 1);
    let bytes = internal_models::encode_executable_module(&to_atom(executable_module_value(&expected)?))?;
    assert!(bytes.starts_with(b"CRMB"));
    let reopened = restore_executable_module_value(to_cell(internal_models::decode_executable_module(&bytes)?)?)?;
    let reopened_adoption = reopened
        .nominal_declarations
        .iter()
        .find_map(|nominal| nominal.trait_adoptions.first())
        .ok_or("missing restored adoption")?;
    assert_eq!(reopened_adoption.fields, adoption.fields);
    expected.published_callables.clear();
    assert_eq!(reopened, expected);
    assert_eq!(
        internal_models::encode_executable_module(&to_atom(executable_module_value(&reopened)?))?,
        bytes
    );
    assert!(internal_models::decode_executable_body(&bytes).is_err());
    let body = expected
        .bodies
        .first()
        .ok_or("missing checked body in executable codec fixture")?;
    let owner = internal_models::encode_executable_body(&to_atom(executable_body_value(body)))?;
    assert_eq!(
        restore_executable_body_value(to_cell(internal_models::decode_executable_body(&owner)?)?)?,
        *body
    );
    assert!(internal_models::decode_executable_module(&owner).is_err());
    let package =
        incan_semantics_core::executable_representation::encode_module(&expected).map_err(|error| error.to_string())?;
    assert!(internal_models::decode_executable_module(&package).is_err());
    let portable =
        incan_semantics_core::executable_representation::decode_module(&package).map_err(|error| error.to_string())?;
    assert_eq!(portable, reopened);
    let mut invalid = reopened;
    let invalid_field = invalid
        .nominal_declarations
        .iter_mut()
        .flat_map(|nominal| &mut nominal.trait_adoptions)
        .find_map(|adoption| adoption.fields.first_mut())
        .ok_or("missing required-field witness to damage")?;
    invalid_field.implementation.declaration_name = "unrelated".into();
    let rejected = internal_models::encode_executable_module(&to_atom(executable_module_value(&invalid)?))?;
    let decoded = to_cell(internal_models::decode_executable_module(&rejected)?)?;
    assert_eq!(
        restore_executable_module_value(decoded)
            .map(|_| ())
            .map_err(String::from),
        Err(
            "executable representation could not be decoded: required-field witness differs from the checked layout"
                .into()
        )
    );
    super::executable_frames::verify_executable_frames(expected)
}
