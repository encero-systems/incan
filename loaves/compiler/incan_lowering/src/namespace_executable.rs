//! The execution boundary of an admitted namespace's declaration projection.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::io::{Read, Seek, Write};
use std::sync::{Arc, Mutex, OnceLock};

use incan_semantics_core::CanonicalSymbolId;
use incan_semantics_core::body_ir::{
    Block, Body, BodyIrModule, CallableParamDefault, DefaultComputation, PanicFact, ScopeInfo, SharedIdentities,
};
use incan_semantics_core::executable_representation::{
    CheckedBodyRole, CheckedBodySpool, CheckedBodySpoolLease, SpooledBody, write_checked_body_roles,
};
use serde::{Deserialize, Serialize};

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
        }
    }

    /// The exact role that authenticates a demand at the executable source.
    pub fn role(self) -> CheckedBodyRole {
        match self {
            Self::OrdinaryFrame { .. } | Self::GenericInstance => CheckedBodyRole::Callable,
            Self::StaticInitializer => CheckedBodyRole::StaticInitializer,
            Self::DecoratorOriginal => CheckedBodyRole::OriginalCallable,
            Self::DecoratorInitializer => CheckedBodyRole::DecoratorInitializer,
        }
    }

    /// Keep the original executable for independent callable or owner instantiations that share its checked role.
    pub fn shares_template(self, frame: &Body) -> bool {
        match self {
            Self::GenericInstance | Self::DecoratorInitializer => true,
            Self::DecoratorOriginal => !frame.type_parameters.is_empty(),
            Self::OrdinaryFrame { .. } => {
                frame.trait_default_instantiation.is_some() || !frame.nominal_instantiation.is_empty()
            }
            Self::StaticInitializer => false,
        }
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

    /// Materialize a selected callable while keeping its current prepared signature and specialization.
    fn demand(&self, frame: &Body, demand: NamespaceBodyDemand) -> Result<Body, String>;

    /// Drop the decoded templates that generic instances share, once the unit declared every instance. A source that
    /// can read each implementation only once keeps them.
    fn release_templates(&self) -> Result<(), String> {
        Ok(())
    }

    /// Restore the selected source default without requesting the callee's executable statements.
    fn source_default<'a>(&'a self, frame: &'a Body, slot: usize) -> Result<Cow<'a, DefaultComputation>, String>;
}

/// Exact checked execution identity offered under its declaration scope.
#[derive(Serialize)]
pub enum CheckedExecutableIdentity<'a> {
    /// Authenticated member position in the unit's checked spool.
    Spool([u8; 32]),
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

impl From<Body> for BodyExecution {
    /// Move the executable fields out of an authenticated body and release the duplicate declaration data.
    fn from(body: Body) -> Self {
        Self::take(body, true)
    }
}

impl BodyExecution {
    /// Move the selected executable fields, retaining source defaults only when the declaration did not already own
    /// them.
    fn take(body: Body, retain_defaults: bool) -> Self {
        Self {
            block: body.block,
            panic_facts: body.panic_facts,
            scopes: body.scopes,
            defaults: if retain_defaults {
                body.params.into_iter().map(|parameter| parameter.default).collect()
            } else {
                Vec::new()
            },
            named_type_identities: body.named_type_identities,
        }
    }

    /// Rejoin a shared spool template at the point a consumer needs its owned Body IR slots.
    fn rejoin_template(&self, frame: &Body) -> Body {
        Self {
            block: Arc::clone(&self.block),
            panic_facts: self.panic_facts.clone(),
            scopes: self.scopes.clone(),
            defaults: Vec::new(),
            named_type_identities: Arc::clone(&self.named_type_identities),
        }
        .rejoin(frame, false)
    }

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

/// A checked template is decoded once per archive, independently of other templates' demands.
type SpooledTemplate = Arc<OnceLock<Result<BodyExecution, String>>>;

/// One transferred checked archive, admitted against the unit's independently issued authority.
pub struct SpooledExecutables<R> {
    spool: CheckedBodySpool<R>,
    templates: Mutex<BTreeMap<CheckedBodyRole, BTreeMap<CanonicalSymbolId, SpooledTemplate>>>,
}

impl<R> fmt::Debug for SpooledExecutables<R> {
    /// Name the source without opening checked records.
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.debug_struct("SpooledExecutables").finish_non_exhaustive()
    }
}

impl<R: Read + Seek> SpooledExecutables<R> {
    /// Reopen the unit's immutable archive without decoding any executable frames.
    pub fn open(backing: R, lease: CheckedBodySpoolLease) -> Result<Self, String> {
        Ok(Self {
            spool: CheckedBodySpool::open(backing, lease).map_err(|why| why.to_string())?,
            templates: Mutex::default(),
        })
    }

    /// Authorize exactly one checked owner and lend its digest ahead of executable decoding.
    pub fn select<'a>(&'a self, frame: &'a Body) -> Result<SpooledBody<'a, R>, String> {
        self.spool
            .select(frame)
            .map_err(|why| why.to_string())?
            .ok_or_else(|| format!("checked spool omits its selected frame {}", frame.direct_call_id))
    }

    /// Read the verified original encoding of one compiled callable for the Loaf archive.
    pub fn encoded_callable(
        &self,
        frame: &Body,
    ) -> Result<Option<Vec<u8>>, incan_semantics_core::executable_representation::ExecutableRepresentationError> {
        self.spool.select(frame)?.map(|selected| selected.encoded()).transpose()
    }

    /// Admit a non-callable role by its original source identity and a separate archive address.
    fn select_role<'a>(&'a self, frame: &'a Body, role: CheckedBodyRole) -> Result<SpooledBody<'a, R>, String> {
        if role == CheckedBodyRole::Callable {
            return self.select(frame);
        }
        self.spool
            .select_role(frame, role)
            .map_err(|why| why.to_string())?
            .ok_or_else(|| {
                format!(
                    "checked spool omits its selected role {}",
                    role.record_owner(&frame.direct_call_id)
                )
            })
    }

    /// Share a selected template's own cache cell and release the roster lock before decoding or assembling a body.
    fn template(&self, role: CheckedBodyRole, owner: &CanonicalSymbolId) -> Result<SpooledTemplate, String> {
        let mut roles = self.templates.lock().map_err(|why| why.to_string())?;
        let templates = roles.entry(role).or_default();
        if let Some(cell) = templates.get(owner) {
            return Ok(Arc::clone(cell));
        }
        Ok(Arc::clone(templates.entry(owner.clone()).or_default()))
    }
}

impl<R: Read + Seek + Send> NamespaceExecutableSource for SpooledExecutables<R> {
    /// An admitted catalog can supply only the exact owner and role it recorded.
    fn includes(&self, frame: &Body, role: CheckedBodyRole) -> Result<bool, String> {
        self.spool
            .select_role(frame, role)
            .map(|body| body.is_some())
            .map_err(|why| why.to_string())
    }

    /// Bind an input digest to the selected spool declaration without decoding the frame.
    fn identity(&self, frame: &Body) -> Result<Option<CheckedExecutableIdentity<'_>>, String> {
        Ok(Some(CheckedExecutableIdentity::Spool(*self.select(frame)?.digest())))
    }

    /// Lend the exact selected role's archive digest ahead of executable decoding.
    fn identity_for_role<'a>(
        &'a self,
        frame: &Body,
        role: CheckedBodyRole,
    ) -> Result<Option<CheckedExecutableIdentity<'a>>, String> {
        Ok(Some(CheckedExecutableIdentity::Spool(
            *self.select_role(frame, role)?.digest(),
        )))
    }

    /// Restore the selected executable against the prepared declaration. Repeated generic instance consumers
    /// share the decoded template; an ordinary frame retains no checked executable after lowering.
    fn demand(&self, frame: &Body, demand: NamespaceBodyDemand) -> Result<Body, String> {
        let role = demand.role();
        let selected = self.select_role(frame, role)?;
        let read = || {
            selected
                .read()
                .map(|body| BodyExecution::take(body, false))
                .map_err(|why| why.to_string())
        };
        if !demand.shares_template(frame) {
            return Ok(read()?.rejoin(frame, false));
        }
        let owner = frame
            .canonical
            .as_ref()
            .ok_or("checked spool template has no canonical owner")?;
        let template = self.template(role, owner)?;
        let executable = template.get_or_init(read).as_ref().map_err(Clone::clone)?;
        Ok(executable.rejoin_template(frame))
    }

    /// The archive can decode a template again, so none outlives the instances that share it.
    fn release_templates(&self) -> Result<(), String> {
        self.templates.lock().map_err(|why| why.to_string())?.clear();
        Ok(())
    }

    /// A spool's declaration roster retains all source default computations independently of body demand.
    fn source_default<'a>(&'a self, frame: &'a Body, slot: usize) -> Result<Cow<'a, DefaultComputation>, String> {
        match frame.params.get(slot).map(|param| &param.default) {
            Some(CallableParamDefault::Source(default)) => Ok(Cow::Borrowed(default)),
            _ => Err("retained frame has no source default".into()),
        }
    }
}

/// The published and authored contributions can share a declaration roster, with one authority per body role.
#[derive(Clone, Debug, Default)]
pub(crate) struct NamespaceExecutableSources {
    pub(crate) published: Option<Arc<dyn NamespaceExecutableSource>>,
    spool: Option<Arc<dyn NamespaceExecutableSource>>,
}

impl NamespaceExecutableSources {
    /// Route an exact checked address without choosing between competing authorities.
    fn select(&self, frame: &Body, role: CheckedBodyRole) -> Result<Option<&dyn NamespaceExecutableSource>, String> {
        let mut selected = None;
        for source in [self.published.as_deref(), self.spool.as_deref()].into_iter().flatten() {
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

/// One checked unit's spool authority and the declaration rosters that select it.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct UnitBodySpool {
    #[serde(with = "crate::receipt_fields")]
    modules: Arc<BTreeSet<String>>,
    lease: CheckedBodySpoolLease,
}

/// Exact unpublished checked bodies selected under one unit's declaration rosters.
pub struct UnitBodySpoolInputs<'a> {
    modules: BTreeSet<String>,
    selected: Vec<(&'a Body, CheckedBodyRole)>,
}

impl UnitBodySpoolInputs<'_> {
    /// Write one immutable checked archive after every selected role has been authorized.
    pub fn write(self, writer: impl Write) -> Result<UnitBodySpool, String> {
        let lease = write_checked_body_roles(writer, self.selected)
            .map_err(|why| why.to_string())?
            .ok_or("checked spool selection contains no executable roles")?;
        Ok(UnitBodySpool {
            modules: Arc::new(self.modules),
            lease,
        })
    }
}

impl UnitBodySpool {
    /// Lend the original checked encoding to the library publisher before the native process admits its lease.
    pub fn publication_reader<R: Read + Seek>(&self, backing: R) -> Result<SpooledExecutables<R>, String> {
        SpooledExecutables::open(backing, self.lease.clone())
    }

    /// Open the exact checked spool while retaining its independent module admission.
    fn open<R: Read + Seek>(self, backing: R) -> Result<(Arc<BTreeSet<String>>, SpooledExecutables<R>), String> {
        Ok((self.modules, SpooledExecutables::open(backing, self.lease)?))
    }

    /// Admit the same archive for each selected module, rejecting conflicts before replacing any supplier.
    pub fn install<R: Read + Seek + Send + 'static>(
        self,
        layouts: &mut RecordedLayouts,
        backing: R,
    ) -> Result<Arc<SpooledExecutables<R>>, String> {
        if layouts.spool_installed || !self.modules.iter().all(|module| layouts.has_source_roster(module)) {
            return Err("checked spool has no unique selected planning roster".into());
        }
        let (modules, source) = self.open(backing)?;
        let source = Arc::new(source);
        for module in modules.iter() {
            layouts.executables.entry(module.clone()).or_default().spool = Some(source.clone());
        }
        layouts.spool_installed = true;
        Ok(source)
    }
}

impl RecordedLayouts {
    /// Lend the selected body's independently authenticated input when its declarations have an executable lease.
    pub(crate) fn executable_identity<'a>(
        &'a self,
        body: &Body,
        role: CheckedBodyRole,
    ) -> Result<Option<CheckedExecutableIdentity<'a>>, String> {
        let Some(sources) = self.executable_sources(body)? else {
            return Ok(None);
        };
        match sources.select(body, role)? {
            Some(source) => source.identity_for_role(body, role),
            None => Ok(None),
        }
    }

    /// Drop every selected source's shared templates once no undeclared instance is left.
    pub(crate) fn release_templates(&self) -> Result<(), String> {
        self.executables
            .values()
            .flat_map(|sources| [&sources.published, &sources.spool])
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

    /// Issue one spool lease for selected authored bodies without an installed executable source.
    ///
    /// The caller lends only the original authored bodies for this unit. Loaf implementations and already
    /// selected namespace executables keep their own published addresses.
    pub fn spool_selected_authored<'a>(
        &self,
        writer: impl Write,
        bodies: impl IntoIterator<Item = &'a Body>,
    ) -> Result<Option<UnitBodySpool>, String> {
        self.select_spool_roles(bodies.into_iter().map(|body| (body, CheckedBodyRole::Callable)))?
            .map(|selected| selected.write(writer))
            .transpose()
    }

    /// Issue the unit's authored callable, decorator, and computed storage bodies under the same module selection.
    pub fn spool_selected_modules<'a>(
        &self,
        writer: impl Write,
        modules: impl IntoIterator<Item = &'a BodyIrModule>,
    ) -> Result<Option<UnitBodySpool>, String> {
        self.select_authored_spool(modules)?
            .map(|selected| selected.write(writer))
            .transpose()
    }

    /// Select only the unit's authored bodies without an authenticated published executable address.
    /// The caller can acquire storage after verifying that at least one frame requires a spool.
    pub fn select_authored_spool<'a>(
        &self,
        modules: impl IntoIterator<Item = &'a BodyIrModule>,
    ) -> Result<Option<UnitBodySpoolInputs<'a>>, String> {
        self.select_spool_roles(modules.into_iter().flat_map(BodyIrModule::executable_roles))
    }

    /// Select each exact checked role before writing any file bytes. Published executables retain their own lease.
    fn select_spool_roles<'a>(
        &self,
        bodies: impl IntoIterator<Item = (&'a Body, CheckedBodyRole)>,
    ) -> Result<Option<UnitBodySpoolInputs<'a>>, String> {
        let mut modules = BTreeSet::new();
        let mut selected = Vec::new();
        for (body, role) in bodies {
            let module = body_module_identity(body)?;
            if let Some(sources) = self.executables.get(&module)
                && sources.select(body, role)?.is_some()
            {
                continue;
            }
            if self.spool_installed {
                return Err("checked unit already has an authored spool".into());
            }
            if !self.has_source_roster(&module) || self.namespace_role(body, role)?.is_none() {
                return Err(format!(
                    "cannot spool {} without its checked declaration",
                    body.direct_call_id
                ));
            }
            modules.insert(module);
            selected.push((body, role));
        }
        Ok((!selected.is_empty()).then_some(UnitBodySpoolInputs { modules, selected }))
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
        let Some(sources) = self.executable_sources(body)? else {
            return Ok(false);
        };
        Ok(sources.select(body, role)?.is_some())
    }

    /// Lend a live checked body, or request exactly the selected executable contribution on a product miss.
    pub(crate) fn executable<'a>(&self, body: &'a Body, demand: NamespaceBodyDemand) -> Result<Cow<'a, Body>, String> {
        // A receiver template that the unit retained from a dependency carries its executable, and so did the computed
        // initializers of old planning records.
        let live = !body.block.stmts.is_empty() || !body.scopes.is_empty() || !body.panic_facts.is_empty();
        let live_initializer = live && matches!(demand, NamespaceBodyDemand::StaticInitializer);
        let Some(sources) = self.executable_sources(body)? else {
            return Ok(Cow::Borrowed(body));
        };
        if live_initializer && sources.spool.is_none() {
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
        let Some(sources) = self.executable_sources(body)? else {
            return Ok(Cow::Borrowed(inline));
        };
        match sources.select(body, CheckedBodyRole::Callable)? {
            Some(source) => source.source_default(body, slot),
            None => Ok(Cow::Borrowed(inline)),
        }
    }
}
