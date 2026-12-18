//! The typed Crumb models of a graph: one record model per graph record kind, the interned tables those records
//! reference by ordinal, the export order and the identity index.
//!
//! A record kind's model lists the wire fields it stores, each with a storage form. A form may occupy several Crumb
//! columns: an identity splits into its text and its 32-byte digest, and a source span into its file and six
//! numbers. Origins, canonical and stable identities, and string lists are stored once per graph in their own tables
//! and referenced by row ordinal. Adding a field or a record kind is a change to these tables and to the model
//! revisions they name; the column layout, its encodings and the readers follow from them.

use super::{Meta, nested::Nested};

/// Maximum number of nested owner links in a stable graph identity.
pub(in crate::artifact) const MAX_OWNER_DEPTH: usize = 64;

/// How one wire field is stored, and how many Crumb columns it occupies.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Form {
    /// UTF-8 text, dictionary coded.
    Text,
    /// UTF-8 text that other columns repeat, such as names and signatures: an ordinal into the shared text table,
    /// which stores each distinct text once.
    Shared,
    /// Text that may embed one 64-digit lowercase hex digest: its text before and after the digest, dictionary
    /// coded, and an ordinal into the digest table, which stores each distinct digest once as 32 raw bytes.
    Id,
    /// An unsigned integer, frame-of-reference packed.
    Count,
    /// A boolean, run coded.
    Flag,
    /// A list of strings: an ordinal into the string-list table.
    Strings,
    /// A canonical symbol identity: an ordinal into the canonical-identity table.
    Canonical,
    /// A stable declaration identity: an ordinal into the stable-identity table.
    Stable,
    /// A source span: its file, dictionary coded, and six packed numbers.
    Span,
    /// A nested field with a closed compiler-owned Crumb model.
    Nested(Nested),
    /// A registry value whose type comes from the checked registry owner.
    RegistryValue,
}

/// What an absent stored value means on the wire.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Presence {
    /// Always present.
    Required,
    /// Absent is written as `null`.
    Null,
    /// Absent is written by leaving the field out.
    Skip,
}

/// One wire field of a record kind: its JSON name, its four-byte column identity prefix, its form and presence.
pub(super) struct Field {
    pub(super) name: &'static str,
    pub(super) prefix: &'static [u8; 4],
    pub(super) form: Form,
    pub(super) presence: Presence,
}

/// One graph record kind: its wire tag, its Crumb selector and model path, whether it is a fact record carrying the
/// common fields, and its own fields.
pub(super) struct Kind {
    pub(super) tag: &'static str,
    pub(super) selector: &'static [u8; 7],
    pub(super) model: &'static str,
    pub(super) fact: bool,
    own: &'static [Field],
}

impl Kind {
    /// Every stored field of the kind: the common fact fields first, then its own.
    pub(super) fn fields(&self) -> impl Iterator<Item = &'static Field> {
        let common: &'static [Field] = if self.fact { COMMON } else { &[] };
        common.iter().chain(self.own)
    }
}

/// One stored Crumb column of a field: its six-byte identity, display name, storage type and absence policy.
pub(super) struct Column {
    pub(super) identity: [u8; 6],
    pub(super) name: String,
    pub(super) storage: String,
    pub(super) optional: bool,
}

/// The sub-columns of one form, by their identity suffix, name suffix and stored type.
fn parts(form: Form) -> &'static [(&'static [u8; 2], &'static str, &'static str)] {
    match form {
        Form::Text => &[(b"__", "", "string")],
        Form::Id => &[
            (b"_d", ".digest", "u32"),
            (b"_p", ".text", "string"),
            (b"_s", ".suffix", "string"),
        ],
        Form::Count => &[(b"__", "", "u64")],
        Form::Flag => &[(b"__", "", "boolean")],
        Form::Shared | Form::Strings | Form::Canonical | Form::Stable => &[(b"__", "", "u32")],
        Form::Span => &[
            (b"_0", ".start", "u64"),
            (b"_1", ".end", "u64"),
            (b"_2", ".start_line", "u64"),
            (b"_3", ".start_column", "u64"),
            (b"_4", ".end_line", "u64"),
            (b"_5", ".end_column", "u64"),
            (b"_f", ".file", "string"),
        ],
        Form::Nested(_) => &[(b"__", "", "")],
        Form::RegistryValue => &[(b"__", "", "u64")],
    }
}

/// The columns one field occupies, in identity order. An identity's digest and suffix are optional on their own: a
/// text without a digest stores neither.
pub(super) fn field_columns(field: &Field) -> Vec<Column> {
    parts(field.form)
        .iter()
        .map(|(suffix, name, storage)| {
            let mut identity = [0; 6];
            identity[..4].copy_from_slice(field.prefix);
            identity[4..].copy_from_slice(*suffix);
            let optional = field.presence != Presence::Required || (field.form == Form::Id && **suffix != *b"_p");
            Column {
                identity,
                name: format!("{}{name}", field.name),
                storage: match field.form {
                    Form::Nested(nested) => nested.storage(),
                    _ => (*storage).to_owned(),
                },
                optional,
            }
        })
        .collect()
}

/// Shorthand for a field table entry.
const fn field(name: &'static str, prefix: &'static [u8; 4], form: Form, presence: Presence) -> Field {
    Field {
        name,
        prefix,
        form,
        presence,
    }
}

use Form::{Canonical, Count, Flag, Id, Nested as Typed, RegistryValue, Shared, Span, Stable, Strings, Text};
use Presence::{Null, Required, Skip};

/// The fields every fact record carries besides its own: everything but the header.
const COMMON: &[Field] = &[
    field("id", b"id__", Id, Required),
    field("language", b"lang", Text, Required),
    field("provenance", b"prov", Text, Required),
    field("degraded", b"degr", Flag, Required),
];

/// Every graph record kind in wire order of their tags' first use; the position is the kind's ordinal in the record
/// order and identity index tables.
pub(super) const KINDS: &[Kind] = &[
    Kind {
        tag: "header",
        selector: b"cghead\0",
        model: "incan.codegraph.header/5",
        fact: false,
        own: &[
            field("schema_version", b"schm", Count, Required),
            field("compiler_version", b"comp", Text, Required),
            field("mode", b"mode", Text, Required),
            field("root_path", b"root", Text, Required),
            field("languages", b"lang", Strings, Required),
            field("package", b"pack", Typed(Nested::Package), Null),
            field("semantic_contexts", b"ctxs", Typed(Nested::Contexts), Skip),
            field("degraded", b"degr", Flag, Required),
        ],
    },
    Kind {
        tag: "file",
        selector: b"cgfile\0",
        model: "incan.codegraph.file/5",
        fact: true,
        own: &[
            field("path", b"path", Text, Required),
            field("size_bytes", b"size", Count, Required),
        ],
    },
    Kind {
        tag: "namespace",
        selector: b"cgnmsp\0",
        model: "incan.codegraph.namespace/5",
        fact: true,
        own: &[
            field("namespace_path", b"nspa", Strings, Required),
            field("name", b"name", Text, Required),
        ],
    },
    Kind {
        tag: "module",
        selector: b"cgmodu\0",
        model: "incan.codegraph.module/5",
        fact: true,
        own: &[
            field("file_id", b"file", Id, Required),
            field("module_path", b"mpat", Strings, Required),
            field("namespace_path", b"nspa", Strings, Required),
            field("internal", b"intl", Flag, Required),
            field("name", b"name", Text, Required),
            field("span", b"span", Span, Null),
        ],
    },
    Kind {
        tag: "declaration",
        selector: b"cgdecl\0",
        model: "incan.codegraph.declaration/5",
        fact: true,
        own: &[
            field("module_id", b"modu", Id, Required),
            field("kind", b"kind", Text, Required),
            field("name", b"name", Shared, Required),
            field("visibility", b"visi", Text, Required),
            field("type_params", b"tpar", Strings, Required),
            field("signature", b"sign", Shared, Null),
            field("canonical_identity", b"cano", Canonical, Null),
            field("stable_identity", b"stab", Stable, Skip),
            field("semantic_digest", b"sdig", Id, Skip),
            field("doc_digest", b"ddig", Id, Skip),
            field("span", b"span", Span, Null),
        ],
    },
    Kind {
        tag: "import",
        selector: b"cgimpt\0",
        model: "incan.codegraph.import/5",
        fact: true,
        own: &[
            field("module_id", b"modu", Id, Required),
            field("kind", b"kind", Text, Required),
            field("path", b"path", Text, Required),
            field("items", b"item", Strings, Required),
            field("bindings", b"bind", Typed(Nested::Bindings), Required),
            field("alias", b"alia", Text, Null),
            field("visibility", b"visi", Text, Required),
            field("span", b"span", Span, Null),
        ],
    },
    Kind {
        tag: "export",
        selector: b"cgexpt\0",
        model: "incan.codegraph.export/5",
        fact: true,
        own: &[
            field("module_id", b"modu", Id, Required),
            field("name", b"name", Shared, Required),
            field("kind", b"kind", Text, Required),
            field("source_id", b"srce", Id, Required),
            field("canonical_identity", b"cano", Canonical, Null),
            field("stable_identity", b"stab", Stable, Skip),
            field("span", b"span", Span, Null),
        ],
    },
    Kind {
        tag: "reference",
        selector: b"cgrefe\0",
        model: "incan.codegraph.reference/5",
        fact: true,
        own: &[
            field("module_id", b"modu", Id, Required),
            field("owner_id", b"ownr", Id, Null),
            field("name", b"name", Shared, Required),
            field("kind", b"kind", Text, Required),
            field("target_id", b"targ", Id, Null),
            field("canonical_identity", b"cano", Canonical, Null),
            field("canonical_owner", b"cown", Canonical, Skip),
            field("stable_identity", b"stab", Stable, Skip),
            field("span", b"span", Span, Null),
        ],
    },
    Kind {
        tag: "call",
        selector: b"cgcall\0",
        model: "incan.codegraph.call/5",
        fact: true,
        own: &[
            field("module_id", b"modu", Id, Required),
            field("owner_id", b"ownr", Id, Null),
            field("callee", b"cale", Shared, Required),
            field("kind", b"kind", Text, Required),
            field("argument_count", b"argc", Count, Required),
            field("type_argument_count", b"tgac", Count, Required),
            field("target_id", b"targ", Id, Null),
            field("canonical_identity", b"cano", Canonical, Null),
            field("canonical_owner", b"cown", Canonical, Skip),
            field("stable_identity", b"stab", Stable, Skip),
            field("span", b"span", Span, Null),
        ],
    },
    Kind {
        tag: "containment",
        selector: b"cgcont\0",
        model: "incan.codegraph.containment/5",
        fact: true,
        own: &[
            field("parent_id", b"prnt", Id, Required),
            field("child_id", b"chld", Id, Required),
            field("kind", b"kind", Text, Required),
            field("span", b"span", Span, Null),
        ],
    },
    Kind {
        tag: "diagnostic",
        selector: b"cgdiag\0",
        model: "incan.codegraph.diagnostic/5",
        fact: true,
        own: &[
            field("code", b"code", Text, Required),
            field("severity", b"sevr", Text, Required),
            field("phase", b"phas", Text, Required),
            field("origin", b"orig", Text, Required),
            field("message", b"mesg", Text, Required),
            field("primary_span", b"pspn", Span, Required),
            field("notes", b"note", Strings, Required),
            field("hints", b"hint", Strings, Required),
            field("expected", b"expc", Text, Skip),
            field("actual", b"actl", Text, Skip),
            field("related_spans", b"rspn", Typed(Nested::RelatedSpans), Skip),
            field(
                "related_declarations",
                b"rdec",
                Typed(Nested::RelatedDeclarations),
                Skip,
            ),
            field("explain", b"expl", Text, Required),
        ],
    },
    Kind {
        tag: "registry",
        selector: b"cgregi\0",
        model: "incan.codegraph.registry/5",
        fact: true,
        own: &[
            field("module_id", b"modu", Id, Required),
            field("registry_identity", b"rgid", Text, Required),
            field("registry_public", b"rgpb", Flag, Required),
            field("key", b"key_", RegistryValue, Required),
            field("descriptor", b"desc", RegistryValue, Required),
            field("subject_kind", b"sbkd", Text, Required),
            field("subject_identity", b"sbid", Text, Required),
            field("registration_span", b"rspn", Span, Required),
            field("subject_span", b"sspn", Span, Required),
            field("reexport_paths", b"rexp", Typed(Nested::Reexports), Skip),
        ],
    },
    Kind {
        tag: "c_binding",
        selector: b"cgbind\0",
        model: "incan.codegraph.c-binding/5",
        fact: true,
        own: &[
            field("module_id", b"modu", Id, Required),
            field("declaration_id", b"decl", Id, Required),
            field("name", b"name", Text, Required),
            field("binding_identity", b"bnid", Text, Required),
            field("header", b"hedr", Text, Required),
            field("system_library", b"slib", Text, Required),
            field("link_capability", b"lcap", Text, Required),
            field("resources", b"rsrc", Typed(Nested::Resources), Required),
            field("symbols", b"symb", Typed(Nested::Symbols), Required),
            field("enums", b"enum", Typed(Nested::Enums), Required),
            field("structs", b"strc", Typed(Nested::Structs), Required),
            field("span", b"span", Span, Required),
        ],
    },
    Kind {
        tag: "c_binding_call",
        selector: b"cgclal\0",
        model: "incan.codegraph.c-binding-call/5",
        fact: true,
        own: &[
            field("module_id", b"modu", Id, Required),
            field("call_id", b"call", Id, Null),
            field("binding_id", b"bndg", Id, Required),
            field("binding_identity", b"bnid", Text, Required),
            field("owner_declaration_id", b"odec", Id, Skip),
            field("owner_visibility", b"ovis", Text, Skip),
            field("binding", b"bdnm", Text, Required),
            field("symbol", b"symb", Text, Required),
            field("unsafe_acknowledged", b"unsf", Flag, Required),
            field("span", b"span", Span, Required),
        ],
    },
    Kind {
        tag: "c_binding_facade",
        selector: b"cgfacd\0",
        model: "incan.codegraph.c-binding-facade/5",
        fact: true,
        own: &[
            field("module_id", b"modu", Id, Required),
            field("facade_declaration_id", b"fdec", Id, Required),
            field("bridge_declaration_id", b"bdec", Id, Required),
            field("call_id", b"call", Id, Null),
            field("raw_call_ids", b"rcal", Strings, Required),
            field("span", b"span", Span, Required),
        ],
    },
    Kind {
        tag: "capability",
        selector: b"cgcapb\0",
        model: "incan.codegraph.capability/5",
        fact: true,
        own: &[
            field("module_id", b"modu", Id, Required),
            field("capability_identity", b"cpid", Canonical, Required),
            field("name", b"name", Text, Required),
            field("public", b"publ", Flag, Required),
            field("description", b"dscr", Text, Skip),
            field("scope", b"scop", Typed(Nested::Scope), Skip),
            field("requires", b"reqs", Typed(Nested::Requires), Skip),
            field("span", b"span", Span, Skip),
        ],
    },
];

/// One of the graph's own tables: interned values, the export order and the identity index.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(super) enum Table {
    /// Distinct 32-byte digests embedded in identities.
    Digests,
    /// Distinct shared texts.
    Texts,
    /// Distinct string lists as a prefix tree: a list is its last item after the list of its earlier items.
    Lists,
    /// Distinct symbol origins.
    Origins,
    /// Distinct canonical symbol identities.
    Canonicals,
    /// Distinct stable declaration identities; a nested owner is an earlier row.
    Stables,
    /// One row per record in export order: its kind's ordinal.
    Order,
    /// One row per identified record, sorted by identity text, with matches in export order.
    Index,
}

/// One table column as written in its model: identity, name, stored type and whether it is optional.
type TableColumn = (&'static [u8; 6], &'static str, &'static str, bool);

/// Every table in envelope order.
pub(super) const TABLES: [Table; 8] = [
    Table::Digests,
    Table::Texts,
    Table::Lists,
    Table::Origins,
    Table::Canonicals,
    Table::Stables,
    Table::Order,
    Table::Index,
];

impl Table {
    /// The table's Crumb selector, model path and columns, in identity order.
    pub(super) fn model(self) -> (&'static [u8; 7], &'static str, Vec<Column>) {
        let (selector, model, columns): (&[u8; 7], &str, &[TableColumn]) = match self {
            Table::Digests => (
                b"cgdgst\0",
                "incan.codegraph.digest/1",
                &[(b"digest", "digest", "binary", false)],
            ),
            Table::Texts => (
                b"cgtext\0",
                "incan.codegraph.text/1",
                &[(b"text__", "text", "string", false)],
            ),
            Table::Lists => (
                b"cglist\0",
                "incan.codegraph.string-list/1",
                &[(b"item__", "item", "string", true), (b"parent", "parent", "u32", true)],
            ),
            Table::Origins => (
                b"cgsymo\0",
                "incan.codegraph.symbol-origin/1",
                &[
                    (b"kind__", "kind", "string", false),
                    (b"librry", "library", "string", true),
                    (b"path__", "path", "u32", true),
                ],
            ),
            Table::Canonicals => (
                b"cgcano\0",
                "incan.codegraph.canonical-identity/1",
                &[
                    (b"end___", "declaration_span.end", "u64", false),
                    (b"kind__", "declaration_kind", "string", false),
                    (b"name__", "declaration_name", "u32", false),
                    (b"nspace", "namespace", "string", false),
                    (b"origin", "origin", "u32", false),
                    (b"scope_", "scope_discriminant", "u64", true),
                    (b"start_", "declaration_span.start", "u64", false),
                ],
            ),
            Table::Stables => (
                b"cgstab\0",
                "incan.codegraph.stable-identity/1",
                &[
                    (b"kind__", "declaration_kind", "string", false),
                    (b"locatn", "location.kind", "string", false),
                    (b"name__", "declaration_name", "u32", false),
                    (b"nspace", "namespace", "string", false),
                    (b"ordinl", "location.binding_ordinal", "u64", true),
                    (b"origin", "origin", "u32", false),
                    (b"owner_", "location.owner", "u32", true),
                    (b"signtr", "signature", "u32", true),
                ],
            ),
            Table::Order => (
                b"cgordr\0",
                "incan.codegraph.record-order/1",
                &[(b"kind__", "kind", "u8", false)],
            ),
            Table::Index => (
                b"cgidix\0",
                "incan.codegraph.identity-index/1",
                &[(b"kind__", "kind", "u8", false), (b"row___", "row", "u32", false)],
            ),
        };
        let columns = columns
            .iter()
            .map(|(identity, name, storage, optional)| Column {
                identity: **identity,
                name: (*name).to_owned(),
                storage: (*storage).to_owned(),
                optional: *optional,
            })
            .collect();
        (selector, model, columns)
    }
}

/// A record kind's columns in identity order, each with its field position and its position within the field.
pub(super) fn kind_columns(kind: &Kind) -> Vec<(usize, usize, Column)> {
    let mut columns: Vec<_> = kind
        .fields()
        .enumerate()
        .flat_map(|(position, field)| {
            field_columns(field)
                .into_iter()
                .enumerate()
                .map(move |(part, column)| (position, part, column))
        })
        .collect();
    columns.sort_by_key(|(_, _, column)| column.identity);
    columns
}

/// The complete Crumb description of one model: a record with its columns as required or optional fields.
pub(super) fn description(selector: &[u8], model: &str, columns: &[Column]) -> Meta {
    Meta::Map(vec![
        ("kind".to_owned(), Meta::Text("Record".to_owned())),
        ("nominal".to_owned(), Meta::Binary(selector.to_vec())),
        ("path".to_owned(), Meta::Text(model.to_owned())),
        ("properties".to_owned(), Meta::Map(Vec::new())),
        (
            "fields".to_owned(),
            Meta::List(columns.iter().map(column_description).collect()),
        ),
    ])
}

/// Describe one column: a required field of its storage type, or an optional one whose absence is `None`.
fn column_description(column: &Column) -> Meta {
    let (storage, absent) = if column.optional {
        (format!("option<{}>", column.storage), "none")
    } else {
        (column.storage.clone(), "required")
    };
    Meta::Map(vec![
        ("id".to_owned(), Meta::Binary(column.identity.to_vec())),
        ("name".to_owned(), Meta::Text(column.name.clone())),
        ("type".to_owned(), Meta::Text(storage)),
        ("canonical".to_owned(), Meta::Boolean(true)),
        ("absent".to_owned(), Meta::Text(absent.to_owned())),
        ("properties".to_owned(), Meta::Map(Vec::new())),
    ])
}
