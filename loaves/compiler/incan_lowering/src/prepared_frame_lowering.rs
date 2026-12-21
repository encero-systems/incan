//! Lower each checked frame of a unit once, before the native session, and declare it from its product.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use incan_mir_plan_native::{EnumDeclaration, PlanType};
use incan_semantics_core::body_ir::{BodyIrModule, StaticInitializer};
use incan_semantics_core::{CompilerNodeId, IncanType};

use super::closed_instances::{
    ClosedInstanceFrame, DeclaredInstances, InstanceApplication, InstanceRole, closes_nothing,
};
use super::headers::{DeclaredFrame, DeclaredFunction, StagedProducts};
use super::products::OrdinaryProducts;
use super::stored_headers::{HeaderKey, KeptFrame, StoredHeaders};
use super::{FrameAddress, OrdinaryRecipe, PreparedLowering};
use crate::checked_values::line_starts;
use crate::classes::body_module_identity;
use crate::computed_statics::{static_initializer_name, static_owner};
use crate::decorator_caches::DecoratorFrame;
use crate::function_frames::{FrameSelection, LoweredFrame};
use crate::instance_products::encode_requests;
use crate::namespace_executable::NamespaceBodyDemand;
use crate::native_type_identity::ConstructorIndex;
use crate::nominal_frames::per_instantiation_binding_index;
use crate::program_context::ProgramContext;
use crate::program_entries::{no_emitted_frames, ordinary_body};
use crate::runtime_calls::{module_original_positions, selected_runtime_requirements};
use crate::static_storage::static_source_position;
use crate::trace_channel::frame_header;
use crate::type_parameters::{Instance, InstanceQueue, enqueue_instances};
use crate::{LoweringError, RuntimeRequirement, SourceInputs};

/// Where a unit keeps the frames it lowers. Without a staging directory their products stay in memory.
#[derive(Clone, Debug, Default)]
pub struct NativeFrameStores {
    /// This build's private staging directory, which its products don't outlive.
    pub staging: Option<PathBuf>,
    /// The directory of the unit's native incremental state, which keeps its frame headers from build to build. A
    /// unit that rustc compiles from nothing has none.
    pub incremental: Option<PathBuf>,
}

/// One source's line starts, shared by every frame it declares.
#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub(super) struct SourceLines(#[serde(with = "crate::receipt_fields")] pub(super) Arc<[i64]>);

/// The checked declarations and settled layouts that a unit's frames lower against.
#[derive(Clone, Copy)]
pub(super) struct FrameScope<'a> {
    pub(super) context: &'a BodyIrModule,
    pub(super) program: &'a ProgramContext,
    pub(super) intrinsics: &'a [EnumDeclaration],
    pub(super) unions: &'a [IncanType],
    pub(super) files: &'a [String],
    pub(super) witnesses: &'a BTreeMap<CompilerNodeId, String>,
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
    ) -> Result<LoweredFrame, LoweringError> {
        let address = match recipe {
            OrdinaryRecipe::Checked(address) => *address,
            OrdinaryRecipe::Instance(instance) => return instance.lower(self, source, lines),
            _ => return Err("generated frame has no checked executable to lower".into()),
        };
        let frame = self.checked(address, source)?;
        let (name, file) = (frame.body.name.as_str(), frame.file);
        let demand = match address {
            FrameAddress::StaticInitializer(_) => NamespaceBodyDemand::StaticInitializer,
            _ => demand,
        };
        let mut product = frame
            .prepare_at(lines, self.intrinsics)
            .open(demand)?
            .lower()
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

/// The unit's declaration tables on loan while its frames settle. Closed instances add their carriers.
pub(super) struct UnitScope<'a> {
    pub(super) context: &'a BodyIrModule,
    pub(super) program: &'a ProgramContext,
    pub(super) unions: &'a [IncanType],
    pub(super) intrinsics: &'a mut Vec<EnumDeclaration>,
    pub(super) templates: (&'a BodyIrModule, &'a ConstructorIndex),
    pub(super) files: &'a [String],
    sources: &'a [String],
    witnesses: &'a BTreeMap<CompilerNodeId, String>,
    provenance: BTreeMap<&'a str, usize>,
}

impl UnitScope<'_> {
    /// Lend the tables as the frame being lowered reads them.
    pub(super) fn frames(&self) -> FrameScope<'_> {
        FrameScope {
            context: self.context,
            program: self.program,
            intrinsics: self.intrinsics,
            unions: self.unions,
            files: self.files,
            witnesses: self.witnesses,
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
    pub(super) lines: BTreeMap<usize, SourceLines>,
    pub(super) keyed: Option<OrdinaryProducts>,
    /// The headers an earlier build left for the frames it lowered, when this build's products can bind them.
    stored: Option<StoredHeaders>,
    /// Each ordinary callable's body position and source, in native order.
    pub(super) callables: Vec<(usize, usize)>,
    pub(super) checked: BTreeMap<FrameAddress, DeclaredFrame>,
    pub(super) declared: DeclaredInstances,
    pub(super) instances: Vec<SettledInstance>,
    /// The checker's witness of each body it could name completely.
    pub(super) witnesses: Arc<BTreeMap<CompilerNodeId, String>>,
    requests: InstanceQueue,
}

impl SettledFrames {
    /// Open the unit's product store before its first frame lowers.
    pub(super) fn beside(
        stores: &NativeFrameStores,
        witnesses: BTreeMap<CompilerNodeId, String>,
    ) -> Result<Self, String> {
        let staged = StagedProducts::beside(stores.staging.as_deref())
            .map_err(|why| format!("cannot open the frame product store: {why}"))?;
        Ok(Self {
            staged,
            stored: stores.incremental.as_deref().map(StoredHeaders::beside),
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
        self.keyed = OrdinaryProducts::select(&mut prepared.program, &prepared.context, &prepared.intrinsics, inputs);
        let mut unit = UnitScope {
            context: &prepared.context,
            program: &prepared.program,
            unions: &prepared.unions,
            intrinsics: &mut prepared.intrinsics,
            templates: (&prepared.source_context, &prepared.template_constructors),
            files: &inputs.files,
            sources: selection.sources,
            witnesses: &witnesses,
            provenance: prepared.owners.iter().map(String::as_str).zip(0..).collect(),
        };
        if self.callables.is_empty() {
            self.callables = ordinary_callables(&unit, &prepared.owners[..selection.owners], selection.kind)?;
        }
        for (position, source) in self.callables.clone() {
            self.declare_checked(&unit, FrameAddress::Callable(position), source)?;
        }
        for (slot, source, originals) in computed_statics(unit.context, &prepared.owners)? {
            for binding in originals {
                self.declare_checked(&unit, FrameAddress::ModuleOriginal(binding), source)?;
            }
            self.declare_checked(&unit, FrameAddress::StaticInitializer(slot), source)?;
        }
        enqueue_instances(&mut self.requests, &mut prepared.inventories.instances);
        while let Some(request) = self.requests.pending.pop_front() {
            self.declare_instance(&mut unit, request)?;
        }
        prepared.program.recorded.release_templates()?;
        selected_runtime_requirements(
            &prepared.context,
            &prepared.program,
            self.frames().flat_map(|frame| &frame.externals),
            &[],
        )
        .map_err(Into::into)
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

    /// Lend one source's line starts, counted when its first frame settles.
    fn lines(&mut self, sources: &[String], source: usize) -> Arc<[i64]> {
        let lines = self
            .lines
            .entry(source)
            .or_insert_with(|| SourceLines(line_starts(&sources[source]).into()));
        Arc::clone(&lines.0)
    }

    /// Declare an authored or computed-storage frame unless an earlier attempt already did.
    fn declare_checked(
        &mut self,
        unit: &UnitScope<'_>,
        address: FrameAddress,
        source: usize,
    ) -> Result<(), LoweringError> {
        if !self.checked.contains_key(&address) {
            let frame = self.declare(unit, &OrdinaryRecipe::Checked(address), source)?;
            self.checked.insert(address, frame);
        }
        Ok(())
    }

    /// Declare one frame from what an earlier build stored of it, from the product publication already holds for it, or
    /// from the product it lowers to now. Publication records an ordinary callable's product, so only its header is
    /// stored; every other frame's product is stored whole.
    fn declare(
        &mut self,
        unit: &UnitScope<'_>,
        recipe: &OrdinaryRecipe,
        source: usize,
    ) -> Result<DeclaredFrame, LoweringError> {
        let lines = self.lines(unit.sources, source);
        let scope = unit.frames();
        let owner = (scope.frame_body(recipe)?, source);
        let recorded = matches!(recipe, OrdinaryRecipe::Checked(FrameAddress::Callable(_))) && self.keyed.is_some();
        let mut key = None;
        if let (Some(stored), Some(keyed)) = (&mut self.stored, &mut self.keyed) {
            keyed.describe_carriers(scope.intrinsics);
            key = HeaderKey::select(scope, recipe, source, &lines, keyed.generation())?;
            if let Some(key) = &key
                && let Some(((function, externals, helpers), mut requests)) = stored.read(scope, keyed, key, owner)?
            {
                enqueue_instances(&mut self.requests, &mut requests);
                return if recorded {
                    Ok(DeclaredFrame::unstaged(&function, externals, &helpers))
                } else {
                    self.staged
                        .stage_frame(&function, externals, &helpers, None)
                        .map_err(Into::into)
                };
            }
        }
        let published = match (&mut self.keyed, recipe) {
            (Some(keyed), OrdinaryRecipe::Checked(FrameAddress::Callable(position))) => {
                keyed.published(scope, *position, source)?
            }
            _ => None,
        };
        let staged = published.is_none();
        let (function, externals, mut requests, helpers) = match published {
            Some(product) => product,
            None => {
                let demand = NamespaceBodyDemand::OrdinaryFrame {
                    page_miss: "native frame declaration",
                };
                scope.lower(recipe, source, lines, demand)?
            }
        };
        let encoded =
            (key.is_some() || (staged && recorded)).then(|| encode_requests(&requests, scope.context, scope.program));
        let frame = if staged {
            let published = encoded.clone().filter(|_| recorded);
            self.staged.stage_frame(&function, externals, &helpers, published)?
        } else {
            DeclaredFrame::unstaged(&function, externals, &helpers)
        };
        if let (Some(stored), Some(keyed), Some(key), Some(encoded)) = (&mut self.stored, &self.keyed, key, encoded) {
            let kept = KeptFrame {
                function: if recorded {
                    frame.function.declaration()
                } else {
                    function
                },
                externals: &frame.externals,
                helpers: match recorded {
                    true => frame.helpers.iter().map(DeclaredFunction::declaration).collect(),
                    false => helpers,
                },
            };
            stored.keep(keyed, key, owner, kept, &encoded)?;
        }
        enqueue_instances(&mut self.requests, &mut requests);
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
            let frame = self.declare(unit, &recipe, source)?;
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

/// List the authored callables this unit declares, each with its source, in owner and body order.
fn ordinary_callables(unit: &UnitScope<'_>, owners: &[String], kind: &str) -> Result<Vec<(usize, usize)>, String> {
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
        .filter(|&(body, _)| ordinary_body(unit.context, &unit.context.bodies[body], &emitted, kind))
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
        if storage.initial.is_literal_collection() || !matches!(storage.initial, StaticInitializer::Computed(_)) {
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
