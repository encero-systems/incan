//! Checked bodies that left their declarations, held in memory for the frames that lower them.

use std::borrow::Cow;
use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};

use incan_semantics_core::body_ir::{Body, BodyIrModule, CallableParamDefault, DefaultComputation, Operand};
use incan_semantics_core::executable_representation::CheckedBodyRole;
use incan_semantics_core::{CanonicalSymbolId, CompilerNodeId, IncanPrimitiveType, IncanType};
use internal_models_native::namespace_layout_records::PlanFrameWitness;

use crate::checked_values::line_starts;
use crate::classes::body_module_identity;
use crate::namespace_executable::{BodyExecution, BodyReaders, NamespaceBodyDemand, NamespaceExecutableSource};
use crate::nominal_records::RecordedLayouts;
use crate::plan_product_inputs::{FrameDigests, plan_frame};

/// Who still reads a body after lowering.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BodyCustody {
    /// Nobody, so each body goes to the frame that lowers it.
    Lowering,
    /// The Loaf's checked archive encodes the body from [`ResidentExecutables::restore`], so a frame reads a copy that
    /// shares its statements.
    Publication,
}

/// One body and who still reads it.
#[derive(Debug)]
struct Held {
    /// Absent once the last reader or the Loaf's archive took it.
    execution: Option<BodyExecution>,
    readers: BodyReaders,
}

impl Held {
    /// Give the last reader the body, and every earlier one a copy that shares its statements.
    fn lend(&mut self, demand: NamespaceBodyDemand, custody: BodyCustody) -> Option<BodyExecution> {
        let execution = self.execution.take()?;
        if self.readers.read(demand) || custody == BodyCustody::Publication {
            self.execution = Some(execution.clone());
        }
        Some(execution)
    }
}

/// One body's direct-call owner, which every reader must name, and its executable fields.
#[derive(Debug)]
struct ResidentExecutable {
    owner: CompilerNodeId,
    held: Mutex<Held>,
}

/// The executable fields of checked bodies, each under its declaration's identity and its role there.
#[derive(Debug)]
pub struct ResidentExecutables {
    bodies: BTreeMap<CanonicalSymbolId, BTreeMap<CheckedBodyRole, ResidentExecutable>>,
    custody: BodyCustody,
}

impl ResidentExecutables {
    /// Begin without a body.
    fn new(custody: BodyCustody) -> Self {
        Self {
            bodies: BTreeMap::new(),
            custody,
        }
    }

    /// Move the executable fields out of checked frames, which keep their declarations.
    pub fn detach<'a>(
        frames: impl IntoIterator<Item = (&'a mut Body, CheckedBodyRole)>,
        custody: BodyCustody,
    ) -> Result<Self, String> {
        let mut resident = Self::new(custody);
        for (frame, role) in frames {
            let execution = BodyExecution::detach(frame);
            resident.hold(frame, role, execution)?;
        }
        Ok(resident)
    }

    /// Hold one frame's executable fields under the frame's identity and role.
    fn hold(&mut self, frame: &Body, role: CheckedBodyRole, execution: BodyExecution) -> Result<(), String> {
        let identity = frame.canonical.clone().ok_or("checked body has no canonical owner")?;
        match self.bodies.entry(identity).or_default().entry(role) {
            Entry::Vacant(slot) => {
                slot.insert(ResidentExecutable {
                    owner: frame.direct_call_id.clone(),
                    held: Mutex::new(Held {
                        execution: Some(execution),
                        readers: BodyReaders::default(),
                    }),
                });
                Ok(())
            }
            Entry::Occupied(_) => {
                let owner = role.record_owner(&frame.direct_call_id);
                Err(format!("two checked bodies claim {owner}"))
            }
        }
    }

    /// Find the body of one role, at the direct-call owner that it left.
    fn select(&self, frame: &Body, role: CheckedBodyRole) -> Result<Option<&ResidentExecutable>, String> {
        let identity = frame.canonical.as_ref().ok_or("checked body has no canonical owner")?;
        let Some(selected) = self.bodies.get(identity).and_then(|roles| roles.get(&role)) else {
            return Ok(None);
        };
        if selected.owner != frame.direct_call_id {
            return Err(format!(
                "checked body {} differs from its selected owner {}",
                role.record_owner(&frame.direct_call_id),
                selected.owner
            ));
        }
        Ok(Some(selected))
    }

    /// Give every frame its executable fields back, once lowering has read them, for the Loaf's checked archive to
    /// encode. A frame whose body another authority holds stays as it is.
    pub fn restore<'a>(&self, frames: impl IntoIterator<Item = (&'a mut Body, CheckedBodyRole)>) -> Result<(), String> {
        for (frame, role) in frames {
            let Some(selected) = self.select(frame, role)? else {
                continue;
            };
            let mut held = selected.held.lock().map_err(|why| why.to_string())?;
            let execution = held.execution.take().ok_or_else(|| taken(frame, role))?;
            execution.reattach(frame);
        }
        Ok(())
    }
}

impl NamespaceExecutableSource for ResidentExecutables {
    /// Tell whether a body of this role left the frame.
    fn includes(&self, frame: &Body, role: CheckedBodyRole) -> Result<bool, String> {
        self.select(frame, role).map(|selected| selected.is_some())
    }

    /// Keep the count with the body. A body that another authority holds has none here.
    fn count_readers(&self, frame: &Body, role: CheckedBodyRole, readers: BodyReaders) -> Result<(), String> {
        if let Some(selected) = self.select(frame, role)? {
            selected.held.lock().map_err(|why| why.to_string())?.readers = readers;
        }
        Ok(())
    }

    /// Join the body to the prepared frame.
    fn demand(&self, frame: &Body, demand: NamespaceBodyDemand) -> Result<Body, String> {
        let role = demand.role();
        let selected = self
            .select(frame, role)?
            .ok_or_else(|| format!("no checked body for {}", role.record_owner(&frame.direct_call_id)))?;
        let execution = selected
            .held
            .lock()
            .map_err(|why| why.to_string())?
            .lend(demand, self.custody)
            .ok_or_else(|| taken(frame, role))?;
        Ok(execution.rejoin(frame, false))
    }

    /// Drop the bodies that no frame of the unit has still to read, unless the Loaf's archive encodes them.
    fn release_templates(&self) -> Result<(), String> {
        if self.custody == BodyCustody::Publication {
            return Ok(());
        }
        for resident in self.bodies.values().flat_map(BTreeMap::values) {
            let mut held = resident.held.lock().map_err(|why| why.to_string())?;
            held.readers.instances = false;
            if held.readers.frames == 0 {
                held.execution = None;
            }
        }
        Ok(())
    }

    /// Lend a source default from the declaration, which keeps it.
    fn source_default<'a>(&'a self, frame: &'a Body, slot: usize) -> Result<Cow<'a, DefaultComputation>, String> {
        match frame.params.get(slot).map(|param| &param.default) {
            Some(CallableParamDefault::Source(default)) => Ok(Cow::Borrowed(default)),
            _ => Err("retained frame has no source default".into()),
        }
    }
}

/// Explain that a second reader asked for a body that only one may have.
fn taken(frame: &Body, role: CheckedBodyRole) -> String {
    let owner = role.record_owner(&frame.direct_call_id);
    format!("checked body {owner} was already taken")
}

/// One of the unit's own modules, whose bodies lowering reads from memory.
pub struct AuthoredModule<'a> {
    /// The checked declarations, with their bodies until the unit admits them.
    pub module: &'a mut BodyIrModule,
    /// The module's source text, which places its bodies' nodes.
    pub source: &'a str,
    /// Whether a resident caller keeps the module, bodies included, after this unit.
    pub keep_resident: bool,
    /// Meanings held by this exact authenticated resident namespace, never another source revision.
    pub retained_meanings: Option<Arc<AuthoredFrameMeanings>>,
}

/// One immutable nominal scope shared by all frames that prepared it. The address-keyed admission map retains this
/// owner until its frames have been visited; resident meanings then keep it for their exact source revision.
#[derive(Debug)]
struct PreparedScopeMeaning {
    scope: incan_semantics_core::body_ir::SharedIdentities,
}

/// The meanings produced at native preparation, held with their unchanged resident namespace and exact prepared
/// nominal scopes. Runtime preparation can extend a scope differently on another request, which then computes a new
/// meaning rather than reusing one for different inputs. No body or payload bytes are copied into this owner.
#[derive(Debug)]
pub struct AuthoredFrameMeanings {
    pub(crate) frames: Vec<PlanFrameWitness>,
    scopes: Vec<Arc<PreparedScopeMeaning>>,
}

impl AuthoredFrameMeanings {
    /// Lend the producer's positioned frame witnesses to a namespace companion published after native admission.
    /// The caller selects its admitted owners and copies only these compact witnesses, never the retired body payload.
    pub fn frame_witnesses(&self) -> &[PlanFrameWitness] {
        &self.frames
    }

    /// Match the exact prepared scopes of every role in the unchanged authenticated source owner. One comparison per
    /// distinct immutable scope pair is enough; both source modules keep the pointer identities alive throughout it.
    fn matches_module(&self, module: &BodyIrModule) -> bool {
        let mut compared = HashMap::new();
        let mut count = 0;
        let same = module.executable_roles().all(|(frame, role)| {
            count += 1;
            let owner = role.record_node(&frame.direct_call_id);
            let Ok(index) = self
                .frames
                .binary_search_by(|prior| prior.owner.as_str().cmp(owner.path()))
            else {
                return false;
            };
            let Some(previous) = self.scopes.get(index).map(|meaning| &meaning.scope) else {
                return false;
            };
            let current = &frame.named_type_identities;
            *compared
                .entry((Arc::as_ptr(current).addr(), Arc::as_ptr(previous).addr()))
                .or_insert_with(|| Arc::ptr_eq(current, previous) || current == previous)
        });
        same && count == self.frames.len()
    }
}

/// Whether a source default reads a value that none of its statements computes. A default is a closed computation: it
/// cannot read its callable's locals, so a local it returns without any statement was never given a value. A planning
/// roster keeps an ordinary callable's default in this form until its computation is read.
fn lacks_statements(default: &CallableParamDefault) -> bool {
    let CallableParamDefault::Source(computation) = default else {
        return false;
    };
    computation.stmts.is_empty()
        && matches!(&computation.result, Operand::Place(read) if read.place.local_id().is_some())
}

impl RecordedLayouts {
    /// Acquire exactly the authored roles read by the library's publication audit and checked archive, before
    /// fragment projection. Ordinary callables are archived regardless of visibility; static and decorator roles
    /// participate in the execution-closure audit. Fresh bodies are already complete. Restored bodies borrow their
    /// existing authority and transfer their execution into private publication custody after projection. Refuse an
    /// incomplete non-unit body or parameter default here, before a producer could authenticate it for a consumer.
    pub fn prepare_publication_bodies(&self, modules: &mut [BodyIrModule]) -> Result<(), String> {
        for (frame, role) in modules.iter_mut().flat_map(BodyIrModule::executable_roles_mut) {
            if let Some(source) = self.executable_source(frame, role)? {
                *frame = source.demand(frame, NamespaceBodyDemand::Publication(role))?;
            }
            if frame.return_type != IncanType::Primitive(IncanPrimitiveType::Unit) && frame.block.stmts.is_empty() {
                return Err(format!(
                    "error[INCAN-I0105]: cannot publish incomplete non-unit checked body `{}` at {}; \
                     report this compiler failure with the producer's source and retained-body records",
                    frame.name,
                    role.record_owner(&frame.direct_call_id),
                ));
            }
            if let Some(parameter) = frame.params.iter().find(|param| lacks_statements(&param.default)) {
                return Err(format!(
                    "error[INCAN-I0105]: cannot publish the incomplete default of `{}` in `{}` at {}; \
                     report this compiler failure with the producer's source and retained-body records",
                    parameter.name,
                    frame.name,
                    role.record_owner(&frame.direct_call_id),
                ));
            }
        }
        Ok(())
    }

    /// Move restored publication execution out after fragment projection, so lowering sees the same declaration-only
    /// bodies as a cold compilation. This holder is never registered as an executable authority; the existing selected
    /// source still supplies native frames. Restore the holder only when encoding the checked archive.
    pub fn detach_publication_bodies(&self, modules: &mut [BodyIrModule]) -> Result<ResidentExecutables, String> {
        let mut publication = ResidentExecutables::new(BodyCustody::Publication);
        for (frame, role) in modules.iter_mut().flat_map(BodyIrModule::executable_roles_mut) {
            if self.executable_source(frame, role)?.is_some() {
                let execution = BodyExecution::detach(frame);
                publication.hold(frame, role, execution)?;
            }
        }
        Ok(publication)
    }

    /// Take the bodies out of the unit's own modules and answer for them in this invocation.
    ///
    /// Each body leaves its declaration's layout facts, its checked meaning and its node placements, by which lowering,
    /// rustc and the products know it without opening it. The facts of a graph reader that already admitted a module or
    /// a frame stay selected, and so does the implementation that another source published for a role. Return `None`
    /// when no role needs a body from memory.
    pub fn admit_authored_modules<'a>(
        &mut self,
        modules: impl IntoIterator<Item = AuthoredModule<'a>>,
        custody: BodyCustody,
    ) -> Result<Option<Arc<ResidentExecutables>>, String> {
        let modules: Vec<_> = modules.into_iter().collect();
        for authored in &modules {
            self.admit_authored_frames(authored.module);
        }
        let mut resident = ResidentExecutables::new(custody);
        let mut plan_frames = BTreeMap::<String, Vec<(PlanFrameWitness, Arc<PreparedScopeMeaning>)>>::new();
        let mut retained_frames = BTreeMap::new();
        let mut scopes = HashMap::<usize, Arc<PreparedScopeMeaning>>::new();
        for authored in modules {
            let mut lines = None;
            let mut digests = FrameDigests::default();
            let retained = authored
                .retained_meanings
                .as_ref()
                .filter(|_| authored.keep_resident)
                .filter(|meanings| meanings.matches_module(authored.module));
            for (frame, role) in authored.module.executable_roles_mut() {
                let module = body_module_identity(frame)?;
                let sources = self.executables.get(&module);
                if sources
                    .map_or(Ok(None), |sources| sources.select(frame, role))?
                    .is_some()
                {
                    if !authored.keep_resident {
                        drop(BodyExecution::detach(frame));
                    }
                    continue;
                }
                if sources.is_some_and(|sources| sources.authored.is_some()) {
                    return Err("the unit's own bodies were already admitted".into());
                }
                if self.namespace_role(frame, role)?.is_none() {
                    let owner = role.record_owner(&frame.direct_call_id);
                    return Err(format!("cannot admit {owner} without its checked declaration"));
                }
                let owner = role.record_node(&frame.direct_call_id);
                let known = self.plan_frame(&module, owner.as_ref())?.is_some();
                if let Some(meanings) = retained {
                    retained_frames.insert(module.clone(), Arc::clone(meanings));
                }
                let plan_frames = plan_frames.entry(module).or_default();
                if !known {
                    if retained.is_none() {
                        let lines = lines.get_or_insert_with(|| line_starts(authored.source));
                        let scope = Arc::clone(
                            scopes
                                .entry(Arc::as_ptr(&frame.named_type_identities).addr())
                                .or_insert_with(|| {
                                    Arc::new(PreparedScopeMeaning {
                                        scope: Arc::clone(&frame.named_type_identities),
                                    })
                                }),
                        );
                        if let Some(witness) = plan_frame(frame, owner.path(), lines, &mut digests) {
                            plan_frames.push((witness, scope));
                        }
                    }
                }
                let execution = if authored.keep_resident {
                    BodyExecution::copy(frame)
                } else {
                    BodyExecution::detach(frame)
                };
                resident.hold(frame, role, execution)?;
            }
        }
        if plan_frames.is_empty() {
            return Ok(None);
        }
        for (module, mut frames) in plan_frames {
            let meanings = retained_frames.remove(&module).unwrap_or_else(|| {
                frames.sort_unstable_by(|left, right| left.0.owner.cmp(&right.0.owner));
                let mut witnesses = Vec::with_capacity(frames.len());
                let mut scopes = Vec::with_capacity(frames.len());
                for (frame, scope) in frames {
                    witnesses.push(frame);
                    scopes.push(scope);
                }
                Arc::new(AuthoredFrameMeanings {
                    frames: witnesses,
                    scopes,
                })
            });
            Arc::make_mut(&mut self.authored_plan_frames).insert(module, meanings);
        }
        let resident = Arc::new(resident);
        self.supply_authored(resident.clone());
        Ok(Some(resident))
    }

    /// Share the completed preparation facts with the exact namespace owner that will keep its source bodies.
    pub fn authored_frame_meanings(&self, module: &str) -> Option<Arc<AuthoredFrameMeanings>> {
        self.authored_plan_frames.get(module).map(Arc::clone)
    }

    /// Answer for the unit's own bodies from `source`, in every module whose bodies the unit admitted.
    pub fn supply_authored(&mut self, source: Arc<dyn NamespaceExecutableSource>) {
        for module in self.authored_plan_frames.keys() {
            self.executables.entry(module.clone()).or_default().authored = Some(Arc::clone(&source));
        }
    }
}
