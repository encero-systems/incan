//! The execution boundary of an admitted namespace's declaration projection.

use std::borrow::Cow;

use incan_semantics_core::body_ir::{Body, CallableParamDefault, DefaultComputation};

use crate::classes::body_module_identity;
use crate::nominal_records::RecordedLayouts;

/// Identify the product decision that requires an authored executable body.
#[derive(Clone, Copy)]
pub enum NamespaceBodyDemand {
    /// Neither the selected module Plan nor its individual keyed function supplies this ordinary frame.
    OrdinaryFrame {
        /// Why the selected whole-module Plan could not supply this member.
        page_miss: &'static str,
    },
    /// The selected template is closing an instance whose individual Plan product is unavailable.
    GenericInstance,
}

impl NamespaceBodyDemand {
    /// Stable reason carried by compiler invocation evidence.
    pub fn reason(self) -> &'static str {
        match self {
            Self::OrdinaryFrame { page_miss } => page_miss,
            Self::GenericInstance => "new generic instance",
        }
    }
}

/// One source's exact authenticated executable frame, kept outside the compact declaration and placement tables.
pub trait NamespaceExecutableSource: std::fmt::Debug + Send + Sync {
    /// Materialize a selected callable while keeping its current prepared signature and specialization.
    fn demand(&self, frame: &Body, demand: NamespaceBodyDemand) -> Result<Body, String>;

    /// Restore the selected source default without requesting the callee's executable statements.
    fn source_default<'a>(&'a self, frame: &'a Body, slot: usize) -> Result<Cow<'a, DefaultComputation>, String>;
}

impl RecordedLayouts {
    /// Whether a checked frame is represented by a declaration projection in this invocation.
    pub(crate) fn is_deferred(&self, body: &Body) -> bool {
        body_module_identity(body).is_ok_and(|owner| self.executables.contains_key(&owner))
    }

    /// Lend a live checked body, or request exactly the selected executable contribution on a product miss.
    pub(crate) fn executable<'a>(&self, body: &'a Body, demand: NamespaceBodyDemand) -> Result<Cow<'a, Body>, String> {
        if self.executables.is_empty() {
            return Ok(Cow::Borrowed(body));
        }
        let owner = body_module_identity(body)?;
        match self.executables.get(&owner) {
            Some(source) => source.demand(body, demand).map(Cow::Owned),
            None => Ok(Cow::Borrowed(body)),
        }
    }

    /// Demand a source default only after lowering has identified an omitted argument.
    pub(crate) fn source_default<'a>(
        &'a self,
        body: &'a Body,
        slot: usize,
        inline: &'a DefaultComputation,
    ) -> Result<Cow<'a, DefaultComputation>, String> {
        if self.executables.is_empty() || body.canonical.is_none() {
            return Ok(Cow::Borrowed(inline));
        }
        let owner = body_module_identity(body)?;
        match self.executables.get(&owner) {
            Some(source) => source.source_default(body, slot),
            None => Ok(Cow::Borrowed(inline)),
        }
    }
}
