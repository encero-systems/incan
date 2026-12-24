//! Families and logical addresses shared by the library publisher and record readers.

use sha2::{Digest, Sha256};

use crate::hex_text::hexlify;
use crate::library_declaration_rows::LibraryDeclarationKind;

/// The archive's executable range header family.
pub const EXECUTABLE_RANGE_SET: &str = "executable-range-set";
/// The archive's individually selected executable range family.
pub const EXECUTABLE_RANGE: &str = "executable-range";

/// The record identity and value schema every installed compiler record follows.
pub const COMPILER_RECORD_PROFILE: &str = "incan.compiler-records/2";

/// The closed record families of one Loaf's installed compiler records.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecordFamily {
    Metadata,
    Alias,
    Partial,
    Model,
    Class,
    Function,
    Trait,
    Enum,
    TypeAlias,
    Newtype,
    Const,
    Static,
    MadePrivateType,
    /// A Rust trait implementation reached from a type or trait declaration.
    TraitImplementation,
    Vocabulary,
    SoftKeyword,
    ContractMetadata,
    Documentation,
    /// Source geometry retained with the Loaf for presenting native positions.
    SourcePosition,
    /// The executable descriptor executable resolution checks a reached Loaf against.
    ExecutableDescriptor,
    /// Physical authority over a library's executable declaration ranges.
    ExecutableRangeSet,
    /// Exact byte extent and authorization of one executable declaration.
    ExecutableRange,
    /// The public executable identities a Loaf declares itself.
    PublicIdentities,
    /// The runtime callables native lowering binds by their public path.
    RuntimeBindings,
    /// One authenticated public runtime facade, addressed by the path selected by lowering.
    RuntimeBinding,
    /// Addresses of the existing declarations authored under a name, in declaration order.
    DeclarationSource,
    /// One public namespace of the checked API: its members, child modules and the identities of its public paths, and
    /// what its parent namespace publishes under its name.
    PublicNamespace,
    /// One name an exported enum publishes at the package root beside its own: a variant or a variant alias.
    EnumVariant,
    /// One module's type scope: the type or trait declaration each spelling among its declarations names.
    TypeScope,
    /// The checked interface installed before a consumer asks for any individual layout.
    InstallRecord,
}

impl RecordFamily {
    /// Families selected by a published compiler record directory.
    pub const ALL: [Self; 30] = [
        Self::Metadata,
        Self::Alias,
        Self::Partial,
        Self::Model,
        Self::Class,
        Self::Function,
        Self::Trait,
        Self::Enum,
        Self::TypeAlias,
        Self::Newtype,
        Self::Const,
        Self::Static,
        Self::MadePrivateType,
        Self::TraitImplementation,
        Self::Vocabulary,
        Self::SoftKeyword,
        Self::ContractMetadata,
        Self::Documentation,
        Self::SourcePosition,
        Self::ExecutableDescriptor,
        Self::ExecutableRangeSet,
        Self::ExecutableRange,
        Self::PublicIdentities,
        Self::RuntimeBindings,
        Self::RuntimeBinding,
        Self::DeclarationSource,
        Self::PublicNamespace,
        Self::EnumVariant,
        Self::TypeScope,
        Self::InstallRecord,
    ];

    /// The family's spelling in record keys.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Metadata => "metadata",
            Self::Alias => "alias",
            Self::Partial => "partial",
            Self::Model => "model",
            Self::Class => "class",
            Self::Function => "function",
            Self::Trait => "trait",
            Self::Enum => "enum",
            Self::TypeAlias => "type-alias",
            Self::Newtype => "newtype",
            Self::Const => "const",
            Self::Static => "static",
            Self::MadePrivateType => "made-private-type",
            Self::TraitImplementation => LibraryDeclarationKind::TraitImplementation.name(),
            Self::Vocabulary => "vocabulary",
            Self::SoftKeyword => "soft-keyword",
            Self::ContractMetadata => "contract-metadata",
            Self::Documentation => "documentation",
            Self::SourcePosition => "source-position",
            Self::ExecutableDescriptor => "executable-descriptor",
            Self::ExecutableRangeSet => EXECUTABLE_RANGE_SET,
            Self::ExecutableRange => EXECUTABLE_RANGE,
            Self::PublicIdentities => "public-identities",
            Self::RuntimeBindings => "runtime-bindings",
            Self::RuntimeBinding => "runtime-binding",
            Self::DeclarationSource => "declaration-source",
            Self::PublicNamespace => "public-namespace",
            Self::EnumVariant => "enum-variant",
            Self::TypeScope => "type-scope",
            Self::InstallRecord => "install-record",
        }
    }

    /// The hash of the family's value model: its schema within the record profile.
    pub fn model_description_hash(self) -> String {
        sha256_hex(format!("{COMPILER_RECORD_PROFILE}/{}/crumb-value/1", self.as_str()).as_bytes())
    }
}

/// One installed compiler record of a Loaf.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompilerRecord {
    /// Schema family that owns the encoded value.
    pub family: RecordFamily,
    /// The record's position among its family's records.
    pub index: usize,
    /// The declaration or Loaf name the record is addressed by.
    pub name: String,
    /// The record's encoded value.
    pub value: Vec<u8>,
}

impl CompilerRecord {
    /// The record's key below its Loaf: family, ordinal and the digest of its name.
    pub fn key(&self) -> String {
        record_address(self.family, self.index, &self.name)
    }
}

/// Construct the archive address for a selected family and declared name.
pub fn record_address(family: RecordFamily, index: usize, name: &str) -> String {
    address(family.as_str(), index, name)
}

/// Encode the common archive coordinate for a selected kind, name and publisher order.
pub fn address(kind: &str, index: usize, name: &str) -> String {
    format!("{kind}/{index:08}/{}", sha256_hex(name.as_bytes()))
}

/// Auxiliary named views use ordinary ordinals. Higher ordinals address closure-only declarations in the same
/// record families, without making them direct package-root imports.
pub const REACHABLE_DECLARATION_ORDINAL: usize = 1 << 31;

/// Hash the canonical family or subject bytes for an archive address.
fn sha256_hex(bytes: &[u8]) -> String {
    hexlify(&Sha256::digest(bytes))
}
