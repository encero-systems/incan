//! Preserve invocation-only declaration facts outside the published Body IR wire.

use std::sync::Arc;

use incan_semantics_core::body_ir::{
    Body, BodyIrModule, ConstantDeclaration, DecoratedBinding, EntrypointEffect, EnumDeclaration,
    FieldlessEnumDeclaration, LoafCallable, NativeAttribute, NativeUnionDeclaration, NominalDeclaration,
    RuntimeCallableBinding, StaticDeclaration, StringConversionContract, TraitDefaultInstantiation,
    TraitFieldImplementation, TraitImplementation, TraitTypeArgument, TypeAliasDeclaration, ValueEnumDeclaration,
};
use incan_semantics_core::executable_representation::{decode_native_declaration, encode_native_declaration};
use incan_semantics_core::{CanonicalSymbolId, CompilerNodeId};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// Encode the selected module and invocation authority that ordinary Loaf publication omits.
pub(crate) fn serialize<S: Serializer>(module: &Arc<BodyIrModule>, serializer: S) -> Result<S::Ok, S::Error> {
    let bodies = module
        .executable_roles()
        .map(|(body, _)| BorrowedBodyAuthority::from(body))
        .collect::<Vec<_>>();
    let nominal = module
        .nominal_declarations
        .iter()
        .map(BorrowedNominalAuthority::from)
        .collect::<Vec<_>>();
    let enumerations = module
        .enum_declarations
        .iter()
        .map(|declaration| declaration.linked_layout_witness.as_deref())
        .collect::<Vec<_>>();
    let callables = module
        .loaf_callables
        .iter()
        .map(|callable| {
            callable
                .declaration_frame
                .as_ref()
                .map(|body| (Named(body.as_ref()), BorrowedBodyAuthority::from(body.as_ref())))
        })
        .collect::<Vec<_>>();
    let inherited = module
        .inherited_receiver_bodies
        .iter()
        .map(|body| (Named(body.as_ref()), BorrowedBodyAuthority::from(body.as_ref())))
        .collect::<Vec<_>>();
    (
        BorrowedModule(module.as_ref()),
        &module.runtime_callable_bindings,
        &module.runtime_binding_scopes,
        &module.program_entrypoints,
        &module.published_callables,
        bodies,
        nominal,
        enumerations,
        callables,
        inherited,
    )
        .serialize(serializer)
}

/// Restore the same owned declaration scope, including the facts that only this invocation may use.
pub(crate) fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Arc<BodyIrModule>, D::Error> {
    let context = RecipeContext::deserialize(deserializer)?;
    let mut module = context.module.0;
    module.runtime_callable_bindings = context.bindings;
    module.runtime_binding_scopes = context.scopes;
    module.program_entrypoints = context.entries;
    module.published_callables = context.published;
    if context.bodies.len() != module.executable_roles().count()
        || context.nominals.len() != module.nominal_declarations.len()
        || context.enums.len() != module.enum_declarations.len()
        || context.callables.len() != module.loaf_callables.len()
    {
        return Err(serde::de::Error::custom(
            "checked recipe context differs from its authority tables",
        ));
    }
    for ((body, _), authority) in module.executable_roles_mut().zip(context.bodies) {
        authority.restore(body);
    }
    for (nominal, authority) in module.nominal_declarations.iter_mut().zip(context.nominals) {
        authority.restore(nominal).map_err(serde::de::Error::custom)?;
    }
    for (enumeration, witness) in module.enum_declarations.iter_mut().zip(context.enums) {
        enumeration.linked_layout_witness = witness.map(Arc::new);
    }
    for (callable, frame) in module.loaf_callables.iter_mut().zip(context.callables) {
        callable.declaration_frame = frame.map(|(Named(mut body), authority)| {
            authority.restore(&mut body);
            Box::new(body)
        });
    }
    module.inherited_receiver_bodies = context
        .inherited
        .into_iter()
        .map(|(Named(mut body), authority)| {
            authority.restore(&mut body);
            Arc::new(body)
        })
        .collect();
    Ok(Arc::new(module))
}

/// Retain the checked stored shape that frames share through the program's layout inventory.
pub(crate) mod nominals {
    use super::{
        Arc, BorrowedNominalAuthority, Deserialize, Deserializer, NominalAuthority, NominalDeclaration, Serialize,
        Serializer, records,
    };

    /// Encode exact selected layout witnesses with the program-owned nominal table.
    pub(crate) fn serialize<S: Serializer>(
        models: &Arc<Vec<NominalDeclaration>>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        let authority = models.iter().map(BorrowedNominalAuthority::from).collect::<Vec<_>>();
        (records::Records(models.as_slice()), authority).serialize(serializer)
    }

    /// Rejoin only the nominal slots already selected by the preparing compiler.
    pub(crate) fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Arc<Vec<NominalDeclaration>>, D::Error> {
        let (records::OwnedRecords(mut models), authority): (_, Vec<NominalAuthority>) =
            Deserialize::deserialize(deserializer)?;
        if models.len() != authority.len() {
            return Err(serde::de::Error::custom(
                "native recipe has a different stored layout roster",
            ));
        }
        for (model, authority) in models.iter_mut().zip(authority) {
            authority.restore(model).map_err(serde::de::Error::custom)?;
        }
        Ok(Arc::new(models))
    }
}

/// Keep linked enum witnesses with the program-owned declaration inventory.
pub(crate) mod enums {
    use super::{Arc, Deserialize, Deserializer, EnumDeclaration, Serialize, Serializer};

    /// Encode each enum's checked declaration with its linked layout witness.
    pub(crate) fn serialize<S: Serializer>(
        enums: &Arc<Vec<EnumDeclaration>>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(
            enums
                .iter()
                .map(|declaration| (declaration, declaration.linked_layout_witness.as_deref())),
        )
    }

    /// Restore the witnesses in their original declaration positions.
    pub(crate) fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Arc<Vec<EnumDeclaration>>, D::Error> {
        let enums = Vec::<(EnumDeclaration, Option<(String, String)>)>::deserialize(deserializer)?;
        Ok(Arc::new(
            enums
                .into_iter()
                .map(|(mut declaration, witness)| {
                    declaration.linked_layout_witness = witness.map(Arc::new);
                    declaration
                })
                .collect(),
        ))
    }
}

/// Keep the invocation authority of a single checked closed instance that is held outside the module.
pub(crate) mod body {
    use super::{Body, BodyAuthority, BorrowedBodyAuthority, Deserialize, Deserializer, Named, Serialize, Serializer};

    /// Encode the checked closed declaration with its already selected authority.
    pub(crate) fn serialize<S: Serializer>(body: &Body, serializer: S) -> Result<S::Ok, S::Error> {
        (Named(body), BorrowedBodyAuthority::from(body)).serialize(serializer)
    }

    /// Recover the same closed declaration, including its adopted trait bindings.
    pub(crate) fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Body, D::Error> {
        let (Named(mut body), authority) = <(Named<Body>, BodyAuthority)>::deserialize(deserializer)?;
        authority.restore(&mut body);
        Ok(body)
    }
}

/// Retain computed storage headers under the same named Body IR contract as callable headers.
pub(crate) mod statics {
    use super::{Arc, Deserialize, Deserializer, Serialize, Serializer, records};
    use incan_semantics_core::body_ir::StaticDeclaration;

    /// Encode the shared storage roster without cloning a callable initializer header.
    pub(crate) fn serialize<S: Serializer>(
        value: &Arc<Vec<StaticDeclaration>>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        records::Records(value.as_slice()).serialize(serializer)
    }

    /// Restore the same storage positions under their shared request owner.
    pub(crate) fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Arc<Vec<StaticDeclaration>>, D::Error> {
        records::OwnedRecords::deserialize(deserializer).map(|records| Arc::new(records.0))
    }
}

/// A checked module keeps positional declaration tables. Each body-bearing record has its own named wire budget.
#[derive(Serialize, Deserialize)]
#[serde(remote = "BodyIrModule")]
struct ModuleDeclarations {
    #[serde(skip)]
    runtime_callable_bindings: Vec<RuntimeCallableBinding>,
    #[serde(skip)]
    runtime_binding_scopes: Vec<(String, Vec<String>)>,
    #[serde(with = "records")]
    decorated_bindings: Vec<DecoratedBinding>,
    entrypoint_effects: Vec<EntrypointEffect>,
    #[serde(skip)]
    program_entrypoints: Vec<CanonicalSymbolId>,
    string_conversion_contract: StringConversionContract,
    constant_declarations: Vec<ConstantDeclaration>,
    type_alias_declarations: Vec<TypeAliasDeclaration>,
    enum_declarations: Vec<EnumDeclaration>,
    loaf_callables: Vec<LoafCallable>,
    native_union_declarations: Vec<NativeUnionDeclaration>,
    #[serde(with = "records")]
    static_declarations: Vec<StaticDeclaration>,
    module_id: CompilerNodeId,
    #[serde(with = "records")]
    nominal_declarations: Vec<NominalDeclaration>,
    fieldless_enum_declarations: Vec<FieldlessEnumDeclaration>,
    value_enum_declarations: Vec<ValueEnumDeclaration>,
    trait_declarations: Vec<CanonicalSymbolId>,
    trait_implementations: Vec<TraitImplementation>,
    #[serde(skip)]
    published_callables: Vec<CanonicalSymbolId>,
    #[serde(with = "records")]
    bodies: Vec<Body>,
    #[serde(skip)]
    inherited_receiver_bodies: Vec<Arc<Body>>,
}

#[derive(Serialize)]
struct BorrowedModule<'a>(#[serde(with = "ModuleDeclarations")] &'a BodyIrModule);

#[derive(Deserialize)]
struct ReceivedModule(#[serde(with = "ModuleDeclarations")] BodyIrModule);

mod records {
    use super::{Deserialize, Deserializer, Named, Serialize, Serializer};

    pub(super) struct Records<'a, T>(pub(super) &'a [T]);

    impl<T: Serialize> Serialize for Records<'_, T> {
        /// Encode each declaration within its own bounded Crumb row in the original table's order.
        fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            serializer.collect_seq(self.0.iter().map(Named))
        }
    }

    pub(super) struct OwnedRecords<T>(pub(super) Vec<T>);

    impl<'de, T: serde::de::DeserializeOwned> Deserialize<'de> for OwnedRecords<T> {
        /// Decode each receipt row into the same declaration position.
        fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
            Vec::<Named<T>>::deserialize(deserializer).map(|rows| Self(rows.into_iter().map(|row| row.0).collect()))
        }
    }

    /// Borrow the declaration table while writing its rows.
    pub(super) fn serialize<T: Serialize, S: Serializer>(value: &[T], serializer: S) -> Result<S::Ok, S::Error> {
        Records(value).serialize(serializer)
    }

    /// Restore the same declaration table in source order.
    pub(super) fn deserialize<'de, T: serde::de::DeserializeOwned, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Vec<T>, D::Error> {
        OwnedRecords::deserialize(deserializer).map(|records| records.0)
    }
}

/// Checked types with omitted fields use their named Crumb projection inside the positional receipt.
struct Named<T>(T);

impl<T: Serialize> Serialize for Named<T> {
    /// Keep a declared default field distinguishable from the next positional recipe value.
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let bytes = encode_native_declaration(&self.0).map_err(|why| {
            eprintln!("checked native declaration {}: {why}", std::any::type_name::<T>());
            serde::ser::Error::custom(why)
        })?;
        serializer.serialize_bytes(&bytes)
    }
}

impl<'de, T: serde::de::DeserializeOwned> Deserialize<'de> for Named<T> {
    /// Decode the bounded field through the same checked declaration codec.
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let bytes = <&[u8]>::deserialize(deserializer)?;
        decode_native_declaration(bytes)
            .map(Self)
            .map_err(serde::de::Error::custom)
    }
}

#[derive(Deserialize)]
struct RecipeContext {
    module: ReceivedModule,
    bindings: Vec<RuntimeCallableBinding>,
    scopes: Vec<(String, Vec<String>)>,
    entries: Vec<CanonicalSymbolId>,
    published: Vec<CanonicalSymbolId>,
    bodies: Vec<BodyAuthority>,
    nominals: Vec<NominalAuthority>,
    enums: Vec<Option<(String, String)>>,
    callables: Vec<Option<(Named<Body>, BodyAuthority)>>,
    inherited: Vec<(Named<Body>, BodyAuthority)>,
}

#[derive(Serialize)]
struct BorrowedBodyAuthority<'a> {
    nominal: &'a [TraitTypeArgument],
    adopted: Option<&'a TraitDefaultInstantiation>,
    macros: &'a [NativeAttribute],
}

impl<'a> From<&'a Body> for BorrowedBodyAuthority<'a> {
    /// Borrow the invocation-only fields of an existing body declaration.
    fn from(body: &'a Body) -> Self {
        Self {
            nominal: &body.nominal_instantiation,
            adopted: body.trait_default_instantiation.as_ref(),
            macros: &body.native_attributes,
        }
    }
}

#[derive(Deserialize)]
struct BodyAuthority {
    nominal: Vec<TraitTypeArgument>,
    adopted: Option<TraitDefaultInstantiation>,
    macros: Vec<NativeAttribute>,
}

impl BodyAuthority {
    /// Return the original invocation authority to the same declaration position.
    fn restore(self, body: &mut Body) {
        body.nominal_instantiation = self.nominal;
        body.trait_default_instantiation = self.adopted;
        body.native_attributes = self.macros;
    }
}

#[derive(Serialize)]
struct BorrowedNominalAuthority<'a> {
    callable_fields: &'a [usize],
    linked: Option<&'a (String, String)>,
    adopted: Vec<&'a [TraitFieldImplementation]>,
}

impl<'a> From<&'a NominalDeclaration> for BorrowedNominalAuthority<'a> {
    /// Borrow the selected native storage and required fields of an exact nominal layout.
    fn from(model: &'a NominalDeclaration) -> Self {
        Self {
            callable_fields: &model.owned_callable_fields,
            linked: model.linked_layout_witness.as_deref(),
            adopted: model
                .trait_adoptions
                .iter()
                .map(|adoption| adoption.fields.as_slice())
                .collect(),
        }
    }
}

#[derive(Deserialize)]
struct NominalAuthority {
    callable_fields: Vec<usize>,
    linked: Option<(String, String)>,
    adopted: Vec<Vec<TraitFieldImplementation>>,
}

impl NominalAuthority {
    /// Restore the field bindings and linked layout witness at their checked declaration positions.
    fn restore(self, model: &mut NominalDeclaration) -> Result<(), String> {
        if self.adopted.len() != model.trait_adoptions.len() {
            return Err("native recipe has a different adopted trait layout".into());
        }
        model.owned_callable_fields = self.callable_fields;
        model.linked_layout_witness = self.linked.map(Arc::new);
        for (adoption, fields) in model.trait_adoptions.iter_mut().zip(self.adopted) {
            adoption.fields = fields;
        }
        Ok(())
    }
}
