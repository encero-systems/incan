//! The execution boundary of an admitted namespace's declaration projection.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::sync::Arc;

use incan_semantics_core::body_ir::{
    Block, Body, BodyIrModule, CallableParamDefault, DefaultComputation, PanicFact, ScopeInfo, SharedIdentities,
    Statement,
};
use incan_semantics_core::executable_representation::CheckedBodyRole;
use serde::Serialize;

use crate::body_index::BodyIndex;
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
    /// A guarded storage declaration selected its checked initializer body.
    StaticInitializer,
    /// A decorated callable's original, independently of its visible wrapper.
    DecoratorOriginal,
    /// The checked computation that publishes the replacement for a particular generic instance.
    DecoratorInitializer,
    /// The library's execution-closure audit and checked archive require this complete checked role.
    Publication(CheckedBodyRole),
}

impl NamespaceBodyDemand {
    /// Stable reason carried by compiler invocation evidence.
    pub fn reason(self) -> &'static str {
        match self {
            Self::OrdinaryFrame { page_miss } => page_miss,
            Self::GenericInstance => "new generic instance",
            Self::StaticInitializer => "computed static initializer",
            Self::DecoratorOriginal => "decorated original callable",
            Self::DecoratorInitializer => "generic decorator initializer",
            Self::Publication(_) => "checked library publication",
        }
    }

    /// The exact role that authenticates a demand at the executable source.
    pub fn role(self) -> CheckedBodyRole {
        match self {
            Self::OrdinaryFrame { .. } | Self::GenericInstance => CheckedBodyRole::Callable,
            Self::StaticInitializer => CheckedBodyRole::StaticInitializer,
            Self::DecoratorOriginal => CheckedBodyRole::OriginalCallable,
            Self::DecoratorInitializer => CheckedBodyRole::DecoratorInitializer,
            Self::Publication(role) => role,
        }
    }
}

/// Who can still read one body. The unit counts its frames before the first of them reads a body.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BodyReaders {
    /// The unit's own frames that have still to read it: its declaration's, and one for each class that inherits it.
    pub frames: usize,
    /// Whether an instance can still read it.
    pub instances: bool,
}

impl Default for BodyReaders {
    /// Expect any number of readers, until the unit counts them.
    fn default() -> Self {
        Self {
            frames: 0,
            instances: true,
        }
    }
}

impl BodyReaders {
    /// Count one read, and tell whether another reader still needs the body.
    pub fn read(&mut self, demand: NamespaceBodyDemand) -> bool {
        use NamespaceBodyDemand::{DecoratorInitializer, GenericInstance, Publication};
        if !matches!(demand, GenericInstance | DecoratorInitializer | Publication(_)) {
            self.frames = self.frames.saturating_sub(1);
        }
        self.instances || self.frames > 0
    }
}

/// One source's exact authenticated executable frame, kept outside the compact declaration and placement tables.
pub trait NamespaceExecutableSource: std::fmt::Debug + Send + Sync {
    /// Check the exact role and owner in the admitted catalog without reading an executable.
    fn includes(&self, frame: &Body, role: CheckedBodyRole) -> Result<bool, String>;

    /// Lend the selected frame's checked identity when it was issued by the executable authority.
    fn identity<'a>(&'a self, _frame: &Body) -> Result<Option<CheckedExecutableIdentity<'a>>, String> {
        Ok(None)
    }

    /// Identify a non-callable role when the provider has an independently sealed executable row for it.
    fn identity_for_role<'a>(
        &'a self,
        frame: &Body,
        role: CheckedBodyRole,
    ) -> Result<Option<CheckedExecutableIdentity<'a>>, String> {
        if role == CheckedBodyRole::Callable {
            self.identity(frame)
        } else {
            Ok(None)
        }
    }

    /// Learn who reads a body in this unit, before the first of them does. A source that keeps its bodies ignores it.
    fn count_readers(&self, _frame: &Body, _role: CheckedBodyRole, _readers: BodyReaders) -> Result<(), String> {
        Ok(())
    }

    /// Materialize a selected callable while keeping its current prepared signature and specialization.
    fn demand(&self, frame: &Body, demand: NamespaceBodyDemand) -> Result<Body, String>;

    /// Drop the bodies that only instances still held, once the unit declared every instance. A source whose bodies
    /// have a later reader keeps them.
    fn release_templates(&self) -> Result<(), String> {
        Ok(())
    }

    /// Restore the selected source default without requesting the callee's executable statements.
    fn source_default<'a>(&'a self, frame: &'a Body, slot: usize) -> Result<Cow<'a, DefaultComputation>, String>;
}

/// Exact checked execution identity offered under its declaration scope.
#[derive(Serialize)]
pub enum CheckedExecutableIdentity<'a> {
    /// Checked input witness from the declaring namespace's authenticated graph header.
    Namespace(&'a str),
    /// The exact checked implementation range in an independently admitted Loaf generation.
    Loaf {
        /// Digest of the producing library manifest selected by the callable.
        manifest: &'a str,
        /// Digest of the independently addressable implementation range.
        implementation: [u8; 32],
    },
}

/// Executable fields selected by a checked frame, independently of its prepared declaration and specialization.
#[derive(Clone, Debug)]
pub struct BodyExecution {
    block: Arc<Block>,
    panic_facts: Vec<PanicFact>,
    scopes: Vec<ScopeInfo>,
    defaults: Vec<CallableParamDefault>,
    named_type_identities: SharedIdentities,
}

/// A checked body's statements, while this unit still holds them. A unit build detaches every body's executable fields
/// before lowering and hands them only to the frame that lowers it, leaving the declaration with no statements, scopes
/// or panic sites. A reader that proves something from what a callee does gets `None` for such a body: its effects are
/// unknown, never empty.
pub(crate) fn held_statements(body: &Body) -> Option<&[Statement]> {
    let held = !body.block.stmts.is_empty() || !body.scopes.is_empty() || !body.panic_facts.is_empty();
    held.then_some(body.block.stmts.as_slice())
}

impl From<Body> for BodyExecution {
    /// Move the executable fields and the source defaults out of an authenticated body and release the duplicate
    /// declaration data.
    fn from(body: Body) -> Self {
        Self {
            block: body.block,
            panic_facts: body.panic_facts,
            scopes: body.scopes,
            defaults: body.params.into_iter().map(|parameter| parameter.default).collect(),
            named_type_identities: body.named_type_identities,
        }
    }
}

impl BodyExecution {
    /// Move executable storage out of a resident frame, leaving its declaration and its source defaults available.
    pub fn detach(frame: &mut Body) -> Self {
        Self {
            block: frame.take_statement_block(),
            panic_facts: std::mem::take(&mut frame.panic_facts),
            scopes: std::mem::take(&mut frame.scopes),
            defaults: Vec::new(),
            named_type_identities: Arc::clone(&frame.named_type_identities),
        }
    }

    /// Copy a frame's executable fields, sharing its statements, for a frame that stays complete.
    pub(crate) fn copy(frame: &Body) -> Self {
        Self {
            block: Arc::clone(&frame.block),
            panic_facts: frame.panic_facts.clone(),
            scopes: frame.scopes.clone(),
            defaults: Vec::new(),
            named_type_identities: Arc::clone(&frame.named_type_identities),
        }
    }

    /// Give the executable fields back to the frame that they were detached from.
    pub(crate) fn reattach(self, frame: &mut Body) {
        frame.block = self.block;
        frame.panic_facts = self.panic_facts;
        frame.scopes = self.scopes;
    }

    /// Rejoin only executable fields, keeping the prepared declaration's types and scope extensions.
    pub fn rejoin(self, frame: &Body, restore_defaults: bool) -> Body {
        let mut body = frame.clone();
        body.block = self.block;
        body.panic_facts = self.panic_facts;
        body.scopes = self.scopes;
        if restore_defaults {
            for (param, default) in body.params.iter_mut().zip(self.defaults) {
                param.default = default;
            }
        }
        if !Arc::ptr_eq(&body.named_type_identities, &self.named_type_identities) {
            let extra = std::mem::replace(&mut body.named_type_identities, self.named_type_identities);
            if extra.keys().any(|name| !body.named_type_identities.contains_key(name)) {
                let bindings = Arc::make_mut(&mut body.named_type_identities).make_mut();
                for (name, identity) in extra.iter() {
                    bindings.entry(name.clone()).or_insert_with(|| identity.clone());
                }
            }
        }
        body
    }
}

/// The published and authored contributions can share a declaration roster, with one authority per body role.
#[derive(Clone, Debug, Default)]
pub(crate) struct NamespaceExecutableSources {
    pub(crate) published: Option<Arc<dyn NamespaceExecutableSource>>,
    pub(crate) authored: Option<Arc<dyn NamespaceExecutableSource>>,
}

impl NamespaceExecutableSources {
    /// Route an exact checked address without choosing between competing authorities.
    pub(crate) fn select(
        &self,
        frame: &Body,
        role: CheckedBodyRole,
    ) -> Result<Option<&dyn NamespaceExecutableSource>, String> {
        let mut selected = None;
        for source in [self.published.as_deref(), self.authored.as_deref()]
            .into_iter()
            .flatten()
        {
            if source.includes(frame, role)? && selected.replace(source).is_some() {
                return Err(format!(
                    "multiple checked executable authorities for {}",
                    role.record_owner(&frame.direct_call_id)
                ));
            }
        }
        Ok(selected)
    }
}

impl RecordedLayouts {
    /// Select the source that lowering opens a role's body from. A body that its declaration still holds has none.
    pub(crate) fn executable_source(
        &self,
        body: &Body,
        role: CheckedBodyRole,
    ) -> Result<Option<&dyn NamespaceExecutableSource>, String> {
        match self.executable_sources(body)? {
            Some(sources) => sources.select(body, role),
            None => Ok(None),
        }
    }

    /// Tell the source of each body how many of the unit's own `frames` read it. Instances can also read a body that
    /// closes a receiver, a trait default or a type parameter in any of its declarations in `context`.
    pub(crate) fn count_readers<'a>(
        &self,
        context: &BodyIrModule,
        positions: &BodyIndex,
        frames: impl IntoIterator<Item = (&'a Body, CheckedBodyRole)>,
    ) -> Result<(), String> {
        let mut counted = BTreeMap::<_, (&Body, usize)>::new();
        for (frame, role) in frames {
            if let Some(identity) = &frame.canonical {
                counted.entry((identity, role)).or_insert((frame, 0)).1 += 1;
            }
        }
        for ((identity, role), (frame, frames)) in counted {
            let Some(source) = self.executable_source(frame, role)? else {
                continue;
            };
            let declared = positions.positions(identity);
            let closes = |&position: &usize| {
                let body = &context.bodies[position];
                body.trait_default_instantiation.is_some() || !body.nominal_instantiation.is_empty()
            };
            let instances =
                role == CheckedBodyRole::Callable && (declared.len() > frames || declared.iter().any(closes));
            source.count_readers(frame, role, BodyReaders { frames, instances })?;
        }
        Ok(())
    }

    /// Drop every selected source's instance templates once no undeclared instance is left.
    pub(crate) fn release_templates(&self) -> Result<(), String> {
        self.executables
            .values()
            .flat_map(|sources| [&sources.published, &sources.authored])
            .flatten()
            .try_for_each(|source| source.release_templates())
    }

    /// Locate the selected suppliers under this frame's checked declaration scope.
    fn executable_sources(&self, body: &Body) -> Result<Option<&NamespaceExecutableSources>, String> {
        if self.executables.is_empty() {
            return Ok(None);
        }
        Ok(self.executables.get(&body_module_identity(body)?))
    }

    /// Whether a checked frame is represented by a declaration projection in this invocation.
    pub(crate) fn is_deferred(&self, body: &Body) -> Result<bool, String> {
        self.is_deferred_role(body, CheckedBodyRole::Callable)
    }

    /// Determine whether the particular checked role will open an executable from its issued source.
    pub(crate) fn is_deferred_role(&self, body: &Body, role: CheckedBodyRole) -> Result<bool, String> {
        if body.canonical.is_none() {
            return Ok(false);
        }
        Ok(self.executable_source(body, role)?.is_some())
    }

    /// Lend a live checked body, or request exactly the selected executable contribution on a product miss.
    pub(crate) fn executable<'a>(&self, body: &'a Body, demand: NamespaceBodyDemand) -> Result<Cow<'a, Body>, String> {
        // A receiver template that the unit retained from a dependency carries its executable, and so did the computed
        // initializers of old planning records.
        let live = held_statements(body).is_some();
        let live_initializer = live && matches!(demand, NamespaceBodyDemand::StaticInitializer);
        let Some(sources) = self.executable_sources(body)? else {
            return Ok(Cow::Borrowed(body));
        };
        if live_initializer && sources.authored.is_none() {
            return Ok(Cow::Borrowed(body));
        }
        let role = demand.role();
        match sources.select(body, role)? {
            Some(source) => source.demand(body, demand).map(Cow::Owned),
            None if live => Ok(Cow::Borrowed(body)),
            None => Err(format!(
                "namespace executable omits its selected frame {}",
                role.record_owner(&body.direct_call_id)
            )),
        }
    }

    /// Demand a source default only after lowering has identified an omitted argument.
    pub(crate) fn source_default<'a>(
        &'a self,
        body: &'a Body,
        slot: usize,
        inline: &'a DefaultComputation,
    ) -> Result<Cow<'a, DefaultComputation>, String> {
        if body.canonical.is_none() {
            return Ok(Cow::Borrowed(inline));
        }
        match self.executable_source(body, CheckedBodyRole::Callable)? {
            Some(source) => source.source_default(body, slot),
            None => Ok(Cow::Borrowed(inline)),
        }
    }
}
