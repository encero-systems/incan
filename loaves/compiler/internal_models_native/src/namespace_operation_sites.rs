//! Structural addresses shared by checked operation facts and closed native recipes.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use internal_models_bindings::Description;

use super::namespace_nominal_records::{ClosureBranch, ClosureRegion, FrameDemandFacts};
use crate::crumb_rows::{ModelField, model_description};
use crate::plan_wire_rows::{enum_schema, variant_schema};

/// A frame-local position in the lexical site directory.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct SiteOrdinal(pub usize);

/// One child of an already selected site. The implicit frame root is the only site without an ordinal.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum LexicalComponent {
    /// Generated entry work runs before the first authored statement.
    Entry,
    /// Original position in a checked statement list.
    Statement(usize),
    /// Then branch of a conditional.
    Then,
    /// Else branch of a conditional.
    Else,
    /// Statement list nested in a loop or an unsafe region.
    Block,
    /// Original match arm position.
    MatchArm(usize),
    /// Guard within the selected match arm.
    Guard,
    /// Result evaluated after the match arm body falls through.
    ArmResult,
    /// Original race arm position.
    RaceArm(usize),
    /// Evaluator with a declaration-issued owner.
    Evaluator,
    /// Generator input expression.
    GeneratorSource,
    /// Generator result expression.
    GeneratorResult,
    /// Compiler-owned default for a checked slot.
    Default(usize),
}

impl LexicalComponent {
    /// Expand the existing checked branch format without changing it or native helper symbol spelling.
    pub fn from_closure_region(region: ClosureRegion) -> (Self, Option<Self>) {
        match region {
            ClosureRegion::Then => (Self::Then, None),
            ClosureRegion::Else => (Self::Else, None),
            ClosureRegion::Block => (Self::Block, None),
            ClosureRegion::Match { arm, body } => (Self::MatchArm(arm), (!body).then_some(Self::Guard)),
        }
    }
}

/// The immediate parent and the original local component identify one lexical prefix.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct LexicalSite {
    /// None selects the implicit frame root. Otherwise the parent must precede this entry.
    pub parent: Option<SiteOrdinal>,
    /// Position or synthetic role within that parent.
    pub component: LexicalComponent,
}

/// The checked input or operation role within a lexical site.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum OperationInput {
    /// The enclosing statement's own operation.
    Primary,
    /// The checked callee target and its native invocation contract.
    Callee,
    /// The checked receiver of a member operation.
    Receiver,
    /// An operand in written evaluation order.
    WrittenArgument(usize),
    /// A parameter slot in the selected signature.
    BoundParameter(usize),
    /// A member default's original field position.
    MemberDefault(usize),
    /// Original formatting part, including literal and skipped parts.
    FormatPart(usize),
    /// Key in a checked keyed entry.
    EntryKey(usize),
    /// Value in a checked keyed entry.
    EntryValue(usize),
    /// Original tuple, variant, or sequence element.
    Element(usize),
    /// Operation on the selected site's checked result.
    Result,
}

/// The exact structural location of one native selection within its checked frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct OperationAddress {
    /// The last prefix in the frame's lexical directory.
    pub site: SiteOrdinal,
    /// Original checked role and input position at that site.
    pub input: OperationInput,
}

/// An existing checked fact list that can supply an operation's native closure.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum OperationFactKind {
    /// Checked primitive runtime facade.
    Runtime,
    /// Checked external declaration.
    Foreign,
    /// Checked type-level field-table read.
    FieldTable,
    /// Checked capture layout and evaluator.
    Closure,
    /// Checked callable argument supply.
    CallableArgument,
    /// Checked callable adapter demand.
    CallableItem,
    /// Checked target and operands of a native call.
    NativeCall,
    /// Checked collection route, including the checked race fact.
    Collection,
    /// Checked clone receiver and its projection.
    Clone,
    /// Checked formatting operand.
    Format,
    /// Checked owned value boundary.
    OwnedClone,
    /// Checked method on a static receiver.
    StaticMethod,
    /// Checked whole-static observation.
    StaticAccess,
    /// Checked exclusive static write.
    StaticWrite,
    /// Checked collection operation under a static guard.
    StaticCollection,
    /// Checked named Rust constant.
    RustItem,
}

impl OperationFactKind {
    /// Count the checked rows this type can select. A reference never crosses a frame boundary.
    pub fn fact_count(self, demands: &FrameDemandFacts) -> usize {
        match self {
            Self::Runtime => demands.runtime_calls.len(),
            Self::Foreign => demands.foreign_calls.len(),
            Self::FieldTable => demands.field_tables.len(),
            Self::Closure => demands.closures.len(),
            Self::CallableArgument => demands.callable_arguments.len(),
            Self::CallableItem => demands.callable_items.len(),
            Self::NativeCall => demands.native_calls.len(),
            Self::Collection => demands.collection_calls.len(),
            Self::Clone => demands.clone_calls.len(),
            Self::Format => demands.formats.len(),
            Self::OwnedClone => demands.owned_clones.len(),
            Self::StaticMethod => demands.static_methods.len(),
            Self::StaticAccess => demands.static_accesses.len(),
            Self::StaticWrite => demands.static_writes.len(),
            Self::StaticCollection => demands.static_collections.len(),
            Self::RustItem => demands.rust_items.len(),
        }
    }
}

/// Borrow one operation input from its original checked fact list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OperationFact {
    /// Authority that owns the fact's checked payload.
    pub kind: OperationFactKind,
    /// Original index in that authority's ordered list.
    pub position: usize,
}

/// One governed checked operation, recorded in declaration selection order.
#[derive(Debug, PartialEq, Eq)]
pub struct CheckedOperation {
    /// Stable frame-local address, independent of spans or native MIR positions.
    pub address: OperationAddress,
    /// Ordered references into existing checked demand lists.
    pub facts: Vec<OperationFact>,
}

/// Prefix-compressed lexical sites and their checked operation facts.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct CheckedOperationSites {
    /// Lexical prefixes in parent-before-child order, with children shared by all their references.
    pub sites: Arc<[LexicalSite]>,
    /// Each governed operation occurs once in checked declaration order.
    pub operations: Vec<CheckedOperation>,
}

impl CheckedOperationSites {
    /// Refuse malformed lexical prefixes and operation references before using any checked input.
    pub fn validate(&self, demands: &FrameDemandFacts) -> Result<(), &'static str> {
        validate_lexical_sites(&self.sites)?;
        let mut positions = BTreeSet::new();
        for operation in &self.operations {
            if operation.address.site.0 >= self.sites.len() || !positions.insert(operation.address) {
                return Err("invalid or duplicate checked operation address");
            }
            if operation.facts.is_empty() && !matches!(operation.address.input, OperationInput::FormatPart(_)) {
                return Err("checked operation has no declared facts for its input");
            }
            if operation
                .facts
                .iter()
                .any(|fact| fact.position >= fact.kind.fact_count(demands))
            {
                return Err("checked operation names an absent fact");
            }
        }
        Ok(())
    }
}

// Each variant has one selector shared by the schema and by both directions of the codec.
/// A checked position alternative shared by the checked namespace and native Plan codecs.
pub struct PositionWireCase {
    /// Stable six-byte member identity of the alternative.
    pub selector: &'static [u8; 6],
    /// Description's alternative name.
    pub name: &'static str,
    /// Whether this alternative has the original structural ordinal field.
    pub indexed: bool,
}

macro_rules! positioned_variants {
    ($name:ident, $selector:literal, $path:literal;
     $($unit:ident => $unit_tag:literal),+;
     $($indexed:ident => $index_tag:literal),*) => {
        impl $name {
            /// Alternative dictionary shared by both checked and closed position records.
            pub const WIRE_CASES: &'static [PositionWireCase] = &[
                $(PositionWireCase { selector: $unit_tag, name: stringify!($unit), indexed: false },)+
                $(PositionWireCase { selector: $index_tag, name: stringify!($indexed), indexed: true },)*
            ];

            /// Split this typed alternative into its exact Crumb selector and optional ordinal.
            pub fn wire_case(self) -> (&'static [u8; 6], Option<usize>) {
                match self {
                    $(Self::$unit => ($unit_tag, None),)+
                    $(Self::$indexed(index) => ($index_tag, Some(index)),)*
                }
            }

            /// Restore only the payload dictated by this alternative.
            pub fn from_wire_case(selector: &[u8; 6], index: Option<usize>) -> Result<Self, &'static str> {
                match (selector, index) {
                    $(($unit_tag, None) => Ok(Self::$unit),)+
                    $(($index_tag, Some(index)) => Ok(Self::$indexed(index)),)*
                    _ => Err(concat!("invalid ", stringify!($name), " alternative")),
                }
            }

            /// Describe the alternatives without duplicating their physical selectors.
            fn schema() -> Description {
                enum_schema(
                    $selector,
                    $path,
                    Self::WIRE_CASES
                        .iter()
                        .map(|case| {
                            let index = [ModelField::new(b"index_", "index", "u64")];
                            variant_schema(
                                case.selector,
                                case.name,
                                if case.indexed { &index } else { &[] },
                            )
                        })
                        .collect(),
                )
            }
        }
    };
}

positioned_variants! {
    LexicalComponent, b"opsite\0", "incan.compiler.operation-lexical-component/1";
    Entry => b"entry_", Then => b"then__", Else => b"else__", Block => b"block_",
    Guard => b"guard_", ArmResult => b"armres", Evaluator => b"eval__",
    GeneratorSource => b"gensrc", GeneratorResult => b"genres";
    Statement => b"stmt__", MatchArm => b"match_", RaceArm => b"race__", Default => b"deflt_"
}

positioned_variants! {
    OperationInput, b"opinpt\0", "incan.compiler.operation-input/1";
    Primary => b"primry", Callee => b"callee", Receiver => b"recv__", Result => b"result";
    WrittenArgument => b"wrtarg", BoundParameter => b"bndpar", MemberDefault => b"memdef",
    FormatPart => b"format", EntryKey => b"entkey", EntryValue => b"entval", Element => b"elem__"
}

positioned_variants! {
    OperationFactKind, b"opfact\0", "incan.compiler.operation-fact-kind/1";
    Runtime => b"runtim", Foreign => b"frgn__", FieldTable => b"fldtbl", Closure => b"clsure",
    CallableArgument => b"cllarg", CallableItem => b"cllitm", NativeCall => b"natcal",
    Collection => b"collct", Clone => b"clone_", Format => b"fmt___", OwnedClone => b"owncln",
    StaticMethod => b"stcmth", StaticAccess => b"stcacc", StaticWrite => b"stcwrt",
    StaticCollection => b"stccll", RustItem => b"rstite";
}

/// Shape of the checked frame-local directory that references existing demand rows.
pub(crate) fn checked_operation_descriptions() -> [Description; 4] {
    [
        LexicalComponent::schema(),
        OperationInput::schema(),
        OperationFactKind::schema(),
        model_description(
            b"nopsit\0",
            "incan.compiler.namespace-operation-sites/1",
            &[
                ModelField::new(b"sites_", "sites", "list<tuple<option<u64>,enum@6f7073697465>>"),
                ModelField::new(
                    b"ops___",
                    "operations",
                    "list<tuple<u64,enum@6f70696e7074,list<tuple<enum@6f7066616374,u64>>>>",
                ),
            ],
        ),
    ]
}

/// Compact checked prefix rows shared by the separate and enclosing directory schemas.
pub(crate) const COMPACT_SITE_FIELDS: &str = "list<tuple<option<u64>,tuple<u64,option<u64>>>>";

/// Compact checked operation references shared by the separate and enclosing directory schemas.
pub(crate) const COMPACT_OPERATION_FIELDS: &str = "list<tuple<u64,tuple<u64,option<u64>>,list<tuple<u64,u64>>>>";

/// Reuse registry selectors directly where a shard needs only a few of the lexical and fact alternatives.
pub(crate) fn compact_operation_description() -> Description {
    model_description(
        b"nopsit\0",
        "incan.compiler.namespace-operation-sites/2",
        &[
            ModelField::new(b"sites_", "sites", COMPACT_SITE_FIELDS),
            ModelField::new(b"ops___", "operations", COMPACT_OPERATION_FIELDS),
        ],
    )
}

/// Check the topology without reading operation, target, or type payloads.
pub fn validate_lexical_sites(sites: &[LexicalSite]) -> Result<(), &'static str> {
    let mut prefixes = BTreeSet::new();
    for (ordinal, &site) in sites.iter().enumerate() {
        if site.parent.is_some_and(|parent| parent.0 >= ordinal) || !prefixes.insert(site) {
            return Err("invalid or duplicate checked lexical prefix");
        }
    }
    Ok(())
}

/// While projecting a frame, keep one insertion position per distinct lexical prefix.
#[derive(Default)]
pub struct OperationSiteBuilder {
    sites: Vec<LexicalSite>,
    positions: BTreeMap<LexicalSite, SiteOrdinal>,
}

impl OperationSiteBuilder {
    /// Intern the reached checked statement under its already selected enclosing branches.
    pub fn statement(&mut self, branches: &[ClosureBranch], statement: usize) -> SiteOrdinal {
        let mut parent = None;
        for branch in branches {
            let statement = self.intern(parent, LexicalComponent::Statement(branch.statement));
            let (region, nested) = LexicalComponent::from_closure_region(branch.region);
            let region = self.intern(Some(statement), region);
            parent = Some(nested.map_or(region, |component| self.intern(Some(region), component)));
        }
        self.intern(parent, LexicalComponent::Statement(statement))
    }

    /// Reuse a known prefix or append its child once, under a parent already produced by this builder.
    pub fn intern(&mut self, parent: Option<SiteOrdinal>, component: LexicalComponent) -> SiteOrdinal {
        let site = LexicalSite { parent, component };
        *self.positions.entry(site).or_insert_with(|| {
            let position = SiteOrdinal(self.sites.len());
            self.sites.push(site);
            position
        })
    }

    /// Move the ordered prefixes to their frame owner and release the projection index.
    pub fn finish(self) -> Vec<LexicalSite> {
        self.sites
    }
}
