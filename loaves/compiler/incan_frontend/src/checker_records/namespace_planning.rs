//! Independently selectable declarations and preparation facts for checked namespaces.

use std::collections::HashSet;
use std::sync::Arc;

use incan_semantics_core::body_ir::{Body, BodyIrModule, LoafCallable, NominalDeclaration};
use incan_semantics_core::{CanonicalSymbolId, HirSourceSpan};

use super::{NamespacePlanningError, NamespacePreparationRecord};

/// Authority to join full nominal bindings to the independently positioned native declarations.
#[derive(Clone, Copy, Debug)]
pub enum NamespaceDeclarationUse<'a> {
    /// Validate the calling contract of an inherited receiver.
    ReceiverInheritance,
    /// Supply the native roster, adding full bindings only for the rechecked sources' exact declarations.
    NativePreparation(&'a HashSet<&'a CanonicalSymbolId>),
}

/// One authored receiver declaration requested by the inheritance checker.
#[derive(Clone, Copy, Debug)]
pub enum NamespaceReceiverDemand<'a> {
    /// Validate the program's authored free-function entry against its indexed checked declaration. The source
    /// location is a lookup selector; the returned row must carry the matching checker-owned canonical identity.
    ProgramEntry {
        /// Logical module already authenticated by namespace admission.
        module_path: &'a [String],
        /// Declared source package of this compilation, absent for standalone modules.
        package: Option<&'a str>,
        /// Exact authored `main` declaration in that module's unchanged source.
        declaration: HirSourceSpan,
    },
    /// Locate the extending class using its authored clause and containing declaration.
    Extension {
        /// Position of the authored extends clause.
        clause: HirSourceSpan,
        /// Exact class declaration containing the clause.
        declaration: HirSourceSpan,
    },
    /// Read the receiver contract of the selected implementation.
    Method(&'a CanonicalSymbolId),
    /// Read the selected callee and the parameter that receives the inherited receiver.
    Parameter(&'a CanonicalSymbolId, usize),
}

/// One checked row lent to receiver validation, or a retained predecessor projection.
pub enum NamespaceReceiverRow {
    /// Authored class that owns the selected inheritance edge.
    Extension(NominalDeclaration),
    /// Checked declaration frame supplying a receiver or parameter.
    Body(Body),
    /// Callable that has a signature independent of a module frame.
    Callable(LoafCallable),
    /// A predecessor companion whose declarations were stored as one projection.
    Legacy(BodyIrModule),
}

/// Independently authenticated namespace facts used before opening executable statements.
pub trait NamespacePlanningSource: std::fmt::Debug + Send + Sync {
    /// Return the exact positioned targets of this namespace that may need canonical rebinding.
    fn read_targets(&self) -> Result<Arc<[CanonicalSymbolId]>, NamespacePlanningError>;

    /// Restore the positioned native declarations and join only the full scopes authorized by this use.
    fn read_declarations(&self, demand: NamespaceDeclarationUse<'_>) -> Result<BodyIrModule, NamespacePlanningError>;

    /// Lend only the row that answers the receiver demand, retaining it for a subsequent native read.
    fn read_receiver_declaration(
        &self,
        demand: NamespaceReceiverDemand<'_>,
    ) -> Result<Option<Arc<NamespaceReceiverRow>>, NamespacePlanningError>;

    /// Lend the positioned calls and exact constructions proved by this namespace.
    fn read_preparation(&self) -> Result<&NamespacePreparationRecord, NamespacePlanningError>;
}
