//! Admission and reconstruction of a single source module's private callable products.
//! Checker records and executable owners stay in their ordinary compiler-owned durable representations.

use super::{
    BodyProduct, CallableBodyProducts, CheckedCallableInterface, CheckedCallableModule, CheckedCallableRead,
    CheckedDeclarationFingerprints, LibraryManifestError, ReadGuard,
};
use crate::declaration_interface::callable_module::{CallableEntry, CallableLookupWitness};
use crate::library_manifest::CheckedExportReplay;
use crate::typechecker::callable_projection::{CallableHeader, CallableInventory, CallableOwner, CallableRead};
use crate::typechecker::executable_frames::{encode_inline_executable_owner, open_inline_executable_owner};
use crate::typechecker::{CheckedCellProjection, NamespaceCell};
use incan_semantics_core::CompilerNodeId;
use internal_models_native::CheckerFields;

#[cfg(test)]
#[path = "wire/test_fixtures.rs"]
pub(crate) mod test_fixtures;

/// The driver supplies the ordinary Incan checker row codec to the already checked frontend.
pub trait CallableCheckerRows {
    /// Encode the checked fields of one row family as a checker record.
    fn write(&self, family: CallableRowFamily, fields: &CheckerFields) -> Result<Vec<u8>, String>;
    /// Decode the checker record of the callable `owner` back into its fields, refusing a record of another family.
    fn read(&self, family: CallableRowFamily, value: &[u8], owner: &str) -> Result<CheckerFields, String>;
}

#[derive(Clone, Copy)]
pub enum CallableRowFamily {
    Declaration,
    Local,
    Final,
}

/// Why a module's callable products cannot be projected into, or restored from, their namespace cell.
#[derive(Debug, thiserror::Error)]
pub enum CallableProductsError {
    /// The products fail the callable module's own validation.
    #[error("{0}")]
    Invalid(#[from] LibraryManifestError),
    /// The products' callable module schema is not 1.
    #[error("unsupported checked callable module schema")]
    Schema,
    /// The namespace cell does not restore to a callable inventory.
    #[error("{0}")]
    Restore(String),
    /// One callable's header, checker rows or inline executable owner cannot be projected or restored; the text is
    /// that callable's own refusal.
    #[error("{0}")]
    Callable(String),
}

impl From<CallableProductsError> for String {
    /// Render a callable products failure as the message a String-reporting compiler stage carries.
    fn from(error: CallableProductsError) -> Self {
        error.to_string()
    }
}

impl CallableHeader {
    /// Copy a checked callable header into its transport form, splitting its replay into package, version, source path,
    /// replay identity and function. Refuses any schema but 1.
    fn from_header(header: &CheckedCallableInterface) -> Result<Self, String> {
        let CheckedCallableInterface {
            schema,
            identity,
            canonical,
            is_public,
            mutation,
            replay,
        } = header;
        if *schema != 1 {
            return Err("unsupported callable header schema".into());
        }
        let (package, version, source_path, replay_identity, function) =
            replay.callable_transport().map_err(|e| e.to_string())?;
        Ok(Self {
            identity: identity.clone(),
            canonical: canonical.clone(),
            is_public: *is_public,
            mutation: mutation.clone(),
            package,
            version,
            source_path,
            replay_identity,
            function,
        })
    }

    /// Rebuild the schema 1 checked callable header from its transport form and validate it.
    fn into_header(self) -> Result<CheckedCallableInterface, String> {
        let Self {
            identity,
            canonical,
            is_public,
            mutation,
            package,
            version,
            source_path,
            replay_identity,
            function,
        } = self;
        let replay =
            CheckedExportReplay::from_callable_transport(&package, &version, source_path, replay_identity, function)
                .map_err(|e| e.to_string())?;
        let header = CheckedCallableInterface {
            schema: 1,
            identity,
            canonical,
            is_public,
            mutation,
            replay,
        };
        header.validate().map_err(|e| e.to_string())?;
        Ok(header)
    }
}

impl CallableRead {
    /// Copy a checked read guard into its transport form. Refuses a guard whose name differs from its lookup witness's.
    fn from_guard(guard: &ReadGuard) -> Result<Self, String> {
        let ReadGuard {
            name,
            checked: CheckedCallableRead { witness, signatures },
            inputs,
        } = guard;
        if name != &witness.name {
            return Err("callable input and lookup name differ".into());
        }
        Ok(Self {
            name: name.clone(),
            origin: witness.origin.clone(),
            candidates: witness.candidates.clone(),
            signatures: signatures.clone(),
            inputs: inputs.clone(),
        })
    }

    /// Rebuild the read guard, with a lookup witness under the read's own name.
    fn into_guard(self) -> ReadGuard {
        let Self {
            name,
            origin,
            candidates,
            signatures,
            inputs,
        } = self;
        let witness = CallableLookupWitness {
            name: name.clone(),
            origin,
            candidates,
        };
        ReadGuard {
            name,
            checked: CheckedCallableRead { witness, signatures },
            inputs,
        }
    }
}

impl CallableOwner {
    /// Encode one checked callable and its inline executable owner under the current module and source.
    fn from_owner(
        entry: &BodyProduct,
        module: &CompilerNodeId,
        source_path: &str,
        rows: &impl CallableCheckerRows,
    ) -> Result<Self, String> {
        let BodyProduct {
            header,
            fingerprints,
            header_source,
            source,
            reads,
            declaration,
            local,
            final_value,
            contexts,
            body,
        } = entry;
        if fingerprints.identity != header.identity {
            return Err("callable fingerprint belongs to a different header".into());
        }
        let identity = header.identity.render_compact();
        Ok(Self {
            header: CallableHeader::from_header(header)?,
            signature: fingerprints.signature.clone(),
            meaning: fingerprints.body.clone(),
            header_source: header_source.clone(),
            source: source.clone(),
            reads: reads.iter().map(CallableRead::from_guard).collect::<Result<_, _>>()?,
            declaration: rows.write(CallableRowFamily::Declaration, declaration)?,
            local: rows.write(CallableRowFamily::Local, local)?,
            final_value: rows.write(CallableRowFamily::Final, final_value)?,
            contexts: contexts
                .iter()
                .map(|(item, owner, ordinal)| ((item.clone(), owner.clone()), *ordinal))
                .collect(),
            body: encode_inline_executable_owner(module, source_path, &identity, body)?,
        })
    }

    /// Restore one checked callable after its inline executable frame agrees with the module, source and header.
    fn into_owner(
        self,
        module: &CompilerNodeId,
        source_path: &str,
        rows: &impl CallableCheckerRows,
    ) -> Result<BodyProduct, String> {
        let Self {
            header,
            signature,
            meaning,
            header_source,
            source,
            reads,
            declaration,
            local,
            final_value,
            contexts,
            body,
        } = self;
        let header = header.into_header()?;
        let identity = header.identity.render_compact();
        let executable = open_inline_executable_owner(&body)?;
        if executable.identity != identity
            || &executable.module != module
            || executable.source != source_path
            || executable.body.canonical.as_ref() != Some(&header.canonical)
        {
            return Err("callable owner frame, module, source and header disagree".into());
        }
        Ok(BodyProduct {
            fingerprints: CheckedDeclarationFingerprints {
                identity: header.identity.clone(),
                signature,
                body: meaning,
            },
            header,
            header_source,
            source,
            reads: reads.into_iter().map(CallableRead::into_guard).collect(),
            declaration: rows.read(CallableRowFamily::Declaration, &declaration, &identity)?,
            local: rows.read(CallableRowFamily::Local, &local, &identity)?,
            final_value: rows.read(CallableRowFamily::Final, &final_value, &identity)?,
            contexts: contexts
                .into_iter()
                .map(|((item, owner), ordinal)| (item, owner, ordinal))
                .collect(),
            body: executable.body,
        })
    }
}

impl CallableBodyProducts {
    /// Project the admitted immutable callable products into one namespace cell: each header with its
    /// signature, and each owner encoded with its checker rows and inline executable frame.
    pub fn crumb_fields(
        &self,
        module: &CompilerNodeId,
        source_path: &str,
        rows: &impl CallableCheckerRows,
    ) -> Result<NamespaceCell, CallableProductsError> {
        let Self {
            namespace,
            environment,
            interface,
            entries,
        } = self;
        if interface.schema != 1 {
            return Err(CallableProductsError::Schema);
        }
        let callables = interface
            .callables
            .iter()
            .map(|entry| Ok((CallableHeader::from_header(&entry.header)?, entry.signature.clone())))
            .collect::<Result<_, String>>()
            .map_err(CallableProductsError::Callable)?;
        Ok(CallableInventory {
            namespace: namespace.clone(),
            environment: environment.clone(),
            origin: interface.origin.clone(),
            callables,
            entries: entries
                .iter()
                .map(|e| CallableOwner::from_owner(e, module, source_path, rows))
                .collect::<Result<_, _>>()
                .map_err(CallableProductsError::Callable)?,
        }
        .project())
    }

    /// Restore the typed callable inventory and bind every owner to the caller-provided module and source.
    pub fn from_crumb_fields(
        root: NamespaceCell,
        module: &CompilerNodeId,
        source_path: &str,
        rows: &impl CallableCheckerRows,
    ) -> Result<Self, CallableProductsError> {
        let CallableInventory {
            namespace,
            environment,
            origin,
            callables,
            entries,
        } = CallableInventory::restore(root).map_err(CallableProductsError::Restore)?;
        let callables = callables
            .into_iter()
            .map(|(header, signature)| {
                Ok(CallableEntry {
                    header: header.into_header()?,
                    signature,
                })
            })
            .collect::<Result<_, String>>()
            .map_err(CallableProductsError::Callable)?;
        let result = Self {
            namespace,
            environment,
            interface: CheckedCallableModule {
                schema: 1,
                origin,
                callables,
            },
            entries: entries
                .into_iter()
                .map(|entry| entry.into_owner(module, source_path, rows))
                .collect::<Result<_, _>>()
                .map_err(CallableProductsError::Callable)?,
        };
        result.validate()?;
        Ok(result)
    }
}
