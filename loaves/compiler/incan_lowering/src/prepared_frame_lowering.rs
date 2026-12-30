//! Lower each checked frame of a unit once, before the native session, and declare it from its product.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::Arc;

use incan_mir_plan_native::{EnumDeclaration, PlanType};
use incan_semantics_core::body_ir::{BodyIrModule, StaticInitializer};
use incan_semantics_core::{CompilerNodeId, IncanType};

use super::closed_instances::{
    ClosedInstanceFrame, DeclaredInstances, InstanceApplication, InstanceRole, closes_nothing,
};
use super::frame_inputs::digest_inherited;
use super::headers::{DeclaredFrame, DeclaredFunction};
use super::positioned_modules::SelectedPages;
use super::products::OrdinaryProducts;
use super::staged_products::StagedProducts;
use super::stored_headers::{HeaderKey, KeptFrame, StoredHeaders};
use super::{FrameAddress, OrdinaryRecipe, PreparedLowering};
use crate::checked_values::line_starts;
use crate::classes::body_module_identity;
use crate::computed_statics::{static_initializer_name, static_owner};
use crate::decorator_caches::DecoratorFrame;
use crate::function_frames::{FrameSelection, LoweredFrame};
use crate::instance_products::InstanceKey;
use crate::namespace_executable::NamespaceBodyDemand;
use crate::native_type_identity::ConstructorIndex;
use crate::nominal_frames::per_instantiation_binding_index;
use crate::plan_modules::PlanModuleSelection;
use crate::program_context::ProgramContext;
use crate::program_entries::{no_emitted_frames, ordinary_body};
use crate::runtime_calls::{module_original_positions, selected_runtime_requirements};
use crate::static_storage::static_source_position;
use crate::trace_channel::frame_header;
use crate::type_parameters::{Instance, InstanceQueue, enqueue_instances};
use crate::{LoweringError, RuntimeRequirement, SourceInputs};

/// Where a unit keeps the frames it lowers, and which published ones it can read. Without a staging directory their
/// products stay in memory.
#[derive(Default)]
pub struct NativeFrameStores {
    /// This build's private staging directory, which its products don't outlive.
    pub staging: Option<PathBuf>,
    /// The directory of the unit's native incremental state, which keeps its frame headers from build to build. A
    /// unit that rustc compiles from nothing has none.
    pub incremental: Option<PathBuf>,
    /// The module pages that Oven selected and staged for this unit.
    pub pages: Option<PlanModuleSelection>,
}

/// The checked declarations that a unit's frames lower against. The unit's carriers stay apart, because a frame can add
/// to them.
#[derive(Clone, Copy)]
pub(super) struct FrameScope<'a> {
    pub(super) context: &'a BodyIrModule,
    pub(super) program: &'a ProgramContext,
    pub(super) unions: &'a [IncanType],
    pub(super) files: &'a [String],
    pub(super) witnesses: &'a BTreeMap<CompilerNodeId, String>,
    /// The checked meaning of each callable that closes a dependency's receiver template, by its position.
    pub(super) inherited: &'a BTreeMap<usize, String>,
}

impl<'a> FrameScope<'a> {
    /// Lend the declaration tables of exactly this checked frame.
    pub(super) fn checked(self, address: FrameAddress, source: usize) -> Result<FrameSelection<'a>, String> {
        Ok(FrameSelection {
            module: self.context,
            program: self.program,
            body: address.body(self.context)?,
            unions: self.unions,
            file: &self.files[source],
            type_arguments: &[],
            role: match address {
                FrameAddress::Callable(_) => DecoratorFrame::Normal,
                FrameAddress::StaticInitializer(_) => DecoratorFrame::StaticInitializer,
                FrameAddress::ModuleOriginal(_) => DecoratorFrame::ModuleOriginal,
            },
        })
    }

    /// Lower one checked frame or closed instance. Declaration and a later claim both lower through here.
    pub(super) fn lower(
        self,
        recipe: &OrdinaryRecipe,
        source: usize,
        lines: Arc<[i64]>,
        demand: NamespaceBodyDemand,
        intrinsics: &mut Vec<EnumDeclaration>,
    ) -> Result<LoweredFrame, LoweringError> {
        let address = match recipe {
            OrdinaryRecipe::Checked(address) => *address,
            OrdinaryRecipe::Instance(instance) => return instance.lower(self, source, lines, intrinsics),
            _ => return Err("generated frame has no checked executable to lower".into()),
        };
        let frame = self.checked(address, source)?;
        let (name, file) = (frame.body.name.as_str(), frame.file);
        let demand = match address {
            FrameAddress::StaticInitializer(_) => NamespaceBodyDemand::StaticInitializer,
            _ => demand,
        };
        let mut product = frame
            .prepare_at(lines, intrinsics)
            .open(demand)?
            .lower(intrinsics)
            .map_err(|refusal| refusal.in_frame(name, file))?;
        match address {
            FrameAddress::Callable(_) => {}
            FrameAddress::ModuleOriginal(_) => product.0.name.push_str("__incan_original"),
            FrameAddress::StaticInitializer(slot) => {
                product.0.name = static_initializer_name(
                    &self.context.static_declarations[slot],
                    &self.program.decorated_bindings,
                );
            }
        }
        Ok(product)
    }
}

/// The unit's declaration tables on loan while its frames settle. Closed instances and lowered frames add carriers.
pub(super) struct UnitScope<'a> {
    pub(super) context: &'a BodyIrModule,
    pub(super) program: &'a ProgramContext,
    pub(super) unions: &'a [IncanType],
    pub(super) intrinsics: &'a mut Vec<EnumDeclaration>,
    pub(super) templates: (&'a BodyIrModule, &'a ConstructorIndex),
    pub(super) files: &'a [String],
    sources: &'a [String],
    witnesses: &'a BTreeMap<CompilerNodeId, String>,
    inherited: &'a BTreeMap<usize, String>,
    provenance: &'a BTreeMap<String, usize>,
}

/// What the unit's frames read beside its declaration tables, the same for every frame.
#[derive(Clone, Copy)]
struct UnitSources<'a> {
    files: &'a [String],
    sources: &'a [String],
    witnesses: &'a BTreeMap<CompilerNodeId, String>,
    inherited: &'a BTreeMap<usize, String>,
    /// The position of each source, by the identity of its module.
    provenance: &'a BTreeMap<String, usize>,
}

impl<'a> UnitScope<'a> {
    /// Lend the unit's tables until an instance has to add a layout to them.
    fn lend(prepared: &'a mut PreparedLowering, sources: UnitSources<'a>) -> Self {
        Self {
            context: &prepared.context,
            program: &prepared.program,
            unions: &prepared.unions,
            intrinsics: &mut prepared.intrinsics,
            templates: (&prepared.source_context, &prepared.template_constructors),
            files: sources.files,
            sources: sources.sources,
            witnesses: sources.witnesses,
            inherited: sources.inherited,
            provenance: sources.provenance,
        }
    }

    /// Lend the tables as the frame being lowered reads them.
    pub(super) fn frames(&self) -> FrameScope<'a> {
        FrameScope {
            context: self.context,
            program: self.program,
            unions: self.unions,
            files: self.files,
            witnesses: self.witnesses,
            inherited: self.inherited,
        }
    }
}

/// The unit's checked sources in owner order, and what this invocation selects from them.
#[derive(Clone, Copy)]
pub(super) struct UnitSelection<'a> {
    pub(super) sources: &'a [String],
    /// Owners past this count are runtime modules, whose own Loaf declares their frames.
    pub(super) owners: usize,
    pub(super) kind: &'a str,
}

/// One closed instance the unit reached.
pub(super) struct SettledInstance {
    pub(super) source: usize,
    pub(super) recipe: OrdinaryRecipe,
    pub(super) frame: DeclaredFrame,
    /// The binding a cached decorator selects, and its original and initializer closed for the same arguments.
    pub(super) decorated: Option<(usize, [(OrdinaryRecipe, DeclaredFrame); 2])>,
}

impl SettledInstance {
    /// Lend the instance's declaration, then those of its decorator roles.
    fn frames(&self) -> impl Iterator<Item = &DeclaredFrame> {
        let roles = self.decorated.iter().flat_map(|(_, roles)| roles);
        std::iter::once(&self.frame).chain(roles.map(|(_, frame)| frame))
    }
}

/// Every checked frame of a unit, each lowered once. The work survives a suspension for a runtime provider.
#[derive(Default)]
pub(super) struct SettledFrames {
    pub(super) staged: StagedProducts,
    /// The line starts of each source that declares a frame, counted when its first frame settles.
    pub(super) lines: BTreeMap<usize, Arc<[i64]>>,
    pub(super) keyed: Option<OrdinaryProducts>,
    /// The selected module pages, until the unit names its declarations and opens its keyed products.
    pages: SelectedPages,
    /// The headers an earlier build left for the frames it lowered, when this build's products can bind them.
    stored: Option<StoredHeaders>,
    /// Each ordinary callable's body position and source, in native order.
    pub(super) callables: Vec<(usize, usize)>,
    pub(super) checked: BTreeMap<FrameAddress, DeclaredFrame>,
    pub(super) declared: DeclaredInstances,
    pub(super) instances: Vec<SettledInstance>,
    /// The checker's witness of each body it could name completely.
    pub(super) witnesses: Arc<BTreeMap<CompilerNodeId, String>>,
    pub(super) inherited: Arc<BTreeMap<usize, String>>,
    requests: InstanceQueue,
}

impl SettledFrames {
    /// Open the unit's product store before its first frame lowers.
    pub(super) fn beside(
        stores: NativeFrameStores,
        witnesses: BTreeMap<CompilerNodeId, String>,
    ) -> Result<Self, String> {
        let staged = StagedProducts::beside(stores.staging.as_deref())
            .map_err(|why| format!("cannot open the frame product store: {why}"))?;
        Ok(Self {
            staged,
            stored: stores.incremental.as_deref().map(StoredHeaders::beside),
            pages: SelectedPages::new(stores.pages),
            witnesses: Arc::new(witnesses),
            ..Self::default()
        })
    }

    /// Lower the unit's ordinary frames and statics, then every instance their products request, until no product
    /// requests a new one. Return the runtime providers those products call and the unit doesn't hold yet.
    pub(super) fn settle(
        &mut self,
        prepared: &mut PreparedLowering,
        inputs: &SourceInputs,
        selection: UnitSelection<'_>,
    ) -> Result<Vec<RuntimeRequirement>, LoweringError> {
        let witnesses = Arc::clone(&self.witnesses);
        digest_inherited(&prepared.context, Arc::make_mut(&mut self.inherited))?;
        let inherited = Arc::clone(&self.inherited);
        let pages = match self.keyed.take() {
            Some(keyed) => keyed.pages,
            None => std::mem::take(&mut self.pages),
        };
        self.keyed = OrdinaryProducts::select(
            &mut prepared.program,
            &prepared.context,
            &prepared.intrinsics,
            (inputs, &witnesses),
            pages,
        );
        let provenance = prepared.owners.iter().cloned().zip(0..).collect();
        let sources = UnitSources {
            files: &inputs.files,
            sources: selection.sources,
            witnesses: &witnesses,
            inherited: &inherited,
            provenance: &provenance,
        };
        let statics = computed_statics(&prepared.context, &prepared.owners)?;
        if self.callables.is_empty() {
            self.callables = ordinary_callables(prepared, &prepared.owners[..selection.owners], selection.kind)?;
            count_readers(prepared, &self.callables, &statics)?;
        }
        let mut unit = UnitScope::lend(prepared, sources);
        for (position, source) in self.callables.clone() {
            self.declare_checked(&mut unit, FrameAddress::Callable(position), source)?;
        }
        for (slot, source, originals) in statics {
            for binding in originals {
                self.declare_checked(&mut unit, FrameAddress::ModuleOriginal(binding), source)?;
            }
            self.declare_checked(&mut unit, FrameAddress::StaticInitializer(slot), source)?;
        }
        enqueue_instances(&mut self.requests, &mut prepared.inventories.instances);
        while let Some(request) = self.requests.pending.pop_front() {
            if prepared.retain_late_layouts(&request)?
                && let Some(keyed) = &mut self.keyed
            {
                keyed.describe_models(&mut prepared.program)?;
            }
            self.declare_instance(&mut UnitScope::lend(prepared, sources), request)?;
        }
        let missing = selected_runtime_requirements(
            &prepared.context,
            &prepared.program,
            self.frames().flat_map(|frame| &frame.externals),
            &[],
        )?;
        // A runtime provider that the unit doesn't hold yet can still request an instance of an authored template.
        if missing.is_empty() {
            prepared.program.recorded.release_templates()?;
            prepared.declare_late_models(&inputs.files[prepared.entry], selection.kind)?;
        }
        Ok(missing)
    }

    /// Keep the settled frames' headers for the unit's next build. A page that can't be written costs that build its
    /// lowerings, never this one its result.
    pub(super) fn keep_headers(&mut self) {
        if let Some(stored) = self.stored.take()
            && let Err(reason) = stored.publish()
        {
            frame_header("unwritten", &reason);
        }
    }

    /// Lend the declaration of every settled frame.
    fn frames(&self) -> impl Iterator<Item = &DeclaredFrame> {
        let instances = self.instances.iter().flat_map(SettledInstance::frames);
        self.checked.values().chain(instances)
    }

    /// List each nominal the unit's products box into a callable view, with that view's signature.
    pub(super) fn boxed_adopters(&self) -> Vec<(i64, Vec<PlanType>)> {
        self.frames()
            .flat_map(|frame| std::iter::once(&frame.function).chain(&frame.helpers))
            .flat_map(|function| function.header.declaration().callable_views())
            .map(|(owner, signature)| (owner, signature.to_vec()))
            .collect()
    }

    /// Lend one source's line starts.
    fn lines(&mut self, sources: &[String], source: usize) -> Arc<[i64]> {
        let lines = self
            .lines
            .entry(source)
            .or_insert_with(|| line_starts(&sources[source]).into());
        Arc::clone(lines)
    }

    /// Declare an authored or computed-storage frame unless an earlier attempt already did.
    fn declare_checked(
        &mut self,
        unit: &mut UnitScope<'_>,
        address: FrameAddress,
        source: usize,
    ) -> Result<(), LoweringError> {
        if !self.checked.contains_key(&address) {
            let frame = self.declare(unit, &OrdinaryRecipe::Checked(address), source, None)?;
            self.checked.insert(address, frame);
        }
        Ok(())
    }

    /// Declare one frame from what an earlier build stored of it, from the product publication already holds for it, or
    /// from the product it lowers to now. A callable whose product publication holds stores only its header; every
    /// other frame's product is stored whole. A closed instance's product is found by its instance key.
    fn declare(
        &mut self,
        unit: &mut UnitScope<'_>,
        recipe: &OrdinaryRecipe,
        source: usize,
        instance: Option<&Result<InstanceKey<'_>, String>>,
    ) -> Result<DeclaredFrame, LoweringError> {
        let lines = self.lines(unit.sources, source);
        let scope = unit.frames();
        let owner = (scope.frame_body(recipe)?, source);
        let callable = match recipe {
            OrdinaryRecipe::Checked(FrameAddress::Callable(position)) => Some(*position),
            _ => None,
        };
        let mut key = None;
        if let (Some(stored), Some(keyed)) = (&mut self.stored, &mut self.keyed) {
            keyed.describe_carriers(unit.intrinsics);
            key = HeaderKey::select(scope, recipe, source, &lines, keyed.generation())?;
            if let Some(key) = &key
                && let Some((frame, record)) =
                    stored.read(scope, unit.intrinsics, keyed, key, owner, &mut self.staged)?
            {
                let (function, externals, mut requests, helpers) = frame;
                if record.is_some()
                    && let Some(position) = callable
                    && let Some(demand) = keyed.demand(scope, position, source)?
                {
                    keyed.refuse(&demand, &function.name)?;
                }
                enqueue_instances(&mut self.requests, &mut requests.instances);
                return DeclaredFrame::retained(&function, externals, &helpers, record, &requests.taken)
                    .map_err(Into::into);
            }
        }
        let demand = match (&self.keyed, callable) {
            (Some(keyed), Some(position)) => keyed.demand(scope, position, source)?,
            _ => None,
        };
        let held = match (&mut self.keyed, &demand, instance) {
            (Some(keyed), Some(demand), _) => {
                keyed.restore(scope, unit.intrinsics, demand, &mut self.staged, &|_| true)?
            }
            (Some(keyed), None, Some(Ok(instance))) => {
                keyed.restore_instance(scope, unit.intrinsics, instance, &mut self.staged)?
            }
            _ => None,
        };
        let (frame, whole, mut requests, encoded) = match held {
            Some(((function, externals, requests, helpers), record)) => {
                let frame = DeclaredFrame::retained(&function, externals, &helpers, Some(record), &requests.taken)?;
                let encoded = key.is_some().then(|| requests.encode(scope.context, scope.program));
                // Only a callable's header is settled from publication later, so an instance's header keeps it whole.
                (frame, instance.map(|_| (function, helpers)), requests, encoded)
            }
            None => {
                let read = NamespaceBodyDemand::OrdinaryFrame {
                    page_miss: "native frame declaration",
                };
                let product = scope.lower(recipe, source, lines, read, unit.intrinsics)?;
                if let Some(keyed) = &mut self.keyed {
                    keyed.describe_carriers(unit.intrinsics);
                }
                let encoded =
                    (key.is_some() || demand.is_some()).then(|| product.2.encode(scope.context, scope.program));
                let published = match (&mut self.keyed, &demand, &encoded) {
                    (Some(keyed), Some(demand), Some(requests)) => {
                        keyed.publish(unit.intrinsics, demand, &product, requests.clone())?
                    }
                    _ => false,
                };
                if let (Some(keyed), Some(instance)) = (&mut self.keyed, instance) {
                    let named = instance.as_ref().map_err(String::as_str);
                    keyed.publish_instance(scope, unit.intrinsics, named, &product)?;
                }
                let (function, externals, requests, helpers) = product;
                let frame = self
                    .staged
                    .stage_frame(&function, externals, &helpers, &requests.taken)?;
                let whole = !published || instance.is_some();
                (frame, whole.then_some((function, helpers)), requests, encoded)
            }
        };
        if let (Some(stored), Some(keyed), Some(key), Some(encoded)) = (&mut self.stored, &self.keyed, key, encoded) {
            let whole_product = whole.is_some();
            let (function, helpers) = whole.unwrap_or_else(|| {
                let helpers = frame.helpers.iter().map(DeclaredFunction::declaration).collect();
                (frame.function.declaration(), helpers)
            });
            let kept = KeptFrame {
                function,
                externals: &frame.externals,
                helpers,
                whole: whole_product,
            };
            stored.keep(keyed, key, owner, kept, &encoded)?;
        }
        enqueue_instances(&mut self.requests, &mut requests.instances);
        Ok(frame)
    }

    /// Lower the exact body one product requested with its own closed arguments, once for the whole unit.
    fn declare_instance(&mut self, unit: &mut UnitScope<'_>, request: Instance) -> Result<(), LoweringError> {
        let name = &request.body.name;
        if request.original_callable {
            return Err(format!("instance of {name} requests a decorated original without its wrapper").into());
        }
        let template = DeclaredInstances::template(unit.context, unit.program, &request)
            .ok_or_else(|| format!("instance of {name} has no checked declaration in this unit"))?;
        if closes_nothing(&request) && self.checked.contains_key(&FrameAddress::Callable(template)) {
            self.declared.admit_callable(template);
            return Ok(());
        }
        let source = *unit
            .provenance
            .get(body_module_identity(&request.body)?.as_str())
            .ok_or("unsupported Body IR instance without source provenance")?;
        let (arguments, slots) = (&request.arguments, &request.owned_callable_slots);
        if self
            .declared
            .contains_application(template, arguments, slots, &request.callable_defaults)
        {
            return Ok(());
        }
        // The request names the instance's product; its decorator's original and initializer keep none.
        let key = match &self.keyed {
            Some(keyed) => Some(keyed.instance_key(unit.frames(), &request, (source, &unit.sources[source]))?),
            None => None,
        };
        let application = InstanceApplication::from(request);
        if !self.declared.admit(template, &application) {
            return Ok(());
        }
        let binding = unit.context.bodies[template]
            .canonical
            .as_ref()
            .and_then(|identity| per_instantiation_binding_index(unit.context, identity));
        if binding.is_some() && application.owns_callables() {
            return Err("unsupported Body IR generic decorated wrapper with owned closure parameters".into());
        }
        let mut role = |role| -> Result<_, LoweringError> {
            let (closed, refusal) = ClosedInstanceFrame::close(unit, template, role, application.clone(), source)?;
            let recipe = OrdinaryRecipe::Instance(Box::new(closed));
            let keyed = matches!(role, InstanceRole::Callable).then_some(key.as_ref()).flatten();
            let frame = self.declare(unit, &recipe, source, keyed)?;
            // An ABI refusal follows the body's own, which names the refusing statement.
            refusal.map_or(Ok((recipe, frame)), |refusal| Err(refusal.into()))
        };
        let (recipe, frame) = role(InstanceRole::Callable)?;
        let decorated = binding
            .map(|binding| -> Result<_, LoweringError> {
                let original = role(InstanceRole::Original(binding))?;
                Ok((binding, [original, role(InstanceRole::Initializer(binding))?]))
            })
            .transpose()?;
        self.instances.push(SettledInstance {
            source,
            recipe,
            frame,
            decorated,
        });
        Ok(())
    }
}

/// Tell the unit's sources how many of its own frames read each body: every ordinary callable, computed static and
/// decorated original.
fn count_readers(
    unit: &PreparedLowering,
    callables: &[(usize, usize)],
    statics: &[(usize, usize, Vec<usize>)],
) -> Result<(), String> {
    let mut addresses: BTreeSet<_> = callables
        .iter()
        .map(|&(position, _)| FrameAddress::Callable(position))
        .collect();
    for (slot, _, originals) in statics {
        addresses.insert(FrameAddress::StaticInitializer(*slot));
        addresses.extend(originals.iter().map(|&binding| FrameAddress::ModuleOriginal(binding)));
    }
    let frames = addresses
        .into_iter()
        .map(|address| Ok((address.body(&unit.context)?, address.role())))
        .collect::<Result<Vec<_>, String>>()?;
    unit.program
        .recorded
        .count_readers(&unit.context, &unit.program.body_indices, frames)
}

/// List the authored callables this unit declares, each with its source, in owner and body order.
fn ordinary_callables(unit: &PreparedLowering, owners: &[String], kind: &str) -> Result<Vec<(usize, usize)>, String> {
    let positions = unit.program.body_indices.modules()?;
    let emitted = no_emitted_frames();
    Ok(owners
        .iter()
        .enumerate()
        .flat_map(|(source, owner)| {
            positions
                .get(owner)
                .into_iter()
                .flatten()
                .map(move |&body| (body, source))
        })
        .filter(|&(body, _)| ordinary_body(&unit.context, &unit.context.bodies[body], &emitted, kind))
        .collect())
}

/// List each computed static in slot order: its slot, its source and the decorated originals it reads.
pub(super) fn computed_statics(
    context: &BodyIrModule,
    owners: &[String],
) -> Result<Vec<(usize, usize, Vec<usize>)>, String> {
    let originals = module_original_positions(context);
    let mut selected = Vec::new();
    for (slot, storage) in context.static_declarations.iter().enumerate() {
        if storage.initial.has_literal_guarded_storage() || !matches!(storage.initial, StaticInitializer::Computed(_)) {
            continue;
        }
        let source = static_source_position(
            owners,
            &static_owner(storage),
            "unsupported Body IR computed static without source provenance",
        )?;
        let originals = originals.get(&storage.canonical).cloned().unwrap_or_default();
        selected.push((slot, source, originals));
    }
    Ok(selected)
}
