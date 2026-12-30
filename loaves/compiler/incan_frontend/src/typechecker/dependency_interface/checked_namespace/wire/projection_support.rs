// Handwritten provenance adapters and library-contract projections beside the generated declaration shapes.

/// The member identities of a canonical identity, in projection order: namespace, origin, declaration name, kind,
/// scope discriminant and span. A decorated binding's stored application recognizes its original by them.
pub(super) const CANONICAL_FIELDS: [u64; 6] = [
    0x9359f3bb2efa,
    0x181fdd46fc4a,
    0xd63bdabe07a6,
    0x0b27c158feb3,
    0xe471ce42545e,
    0xbbf073bf62dc,
];

impl Project for CanonicalSymbolId {
    /// Project the identity's fields; a package identity inside a stored record's writing scope names its path's row
    /// in place of its span.
    fn project(&self) -> Cell {
        let [namespace, origin, name, kind, scope, span] = CANONICAL_FIELDS;
        Cell::Record(vec![
            (namespace, self.namespace.project()),
            (origin, self.origin.project()),
            (name, self.declaration_name.project()),
            (kind, self.kind.project()),
            (scope, self.scope_discriminant.project()),
            (span, super::package_rows::stored_span(self).project()),
        ])
    }

    /// Restore the identity; one whose span names a package path row becomes the identity that row resolved to.
    fn restore(value: Cell) -> Result<Self, String> {
        let Cell::Record(fields) = value else {
            return Err("expected namespace model CanonicalSymbolId".into());
        };
        let [namespace, origin, name, kind, scope, span] = read_fields(fields, CANONICAL_FIELDS)?;
        let span = restore_span(span)?;
        let stored = Self {
            namespace: Project::restore(namespace)?,
            origin: Project::restore(origin)?,
            declaration_name: Project::restore(name)?,
            kind: Project::restore(kind)?,
            scope_discriminant: Project::restore(scope)?,
            declaration_span: span,
        };
        match super::package_rows::stored_row(&span) {
            Some(row) => super::package_rows::restored_identity(stored, row),
            None => Ok(stored),
        }
    }
}

const SPAN_START: u64 = 0xa2f1bb14faae;
const SPAN_END: u64 = 0xe6b7aeff05e2;
const SPAN_EXPANSION: u64 = 0x167f448f11f3;

/// Identify the source geometry shared by checked spans and their exported canonical identities.
pub(crate) const fn source_span_field_ids() -> [u64; 3] {
    [SPAN_START, SPAN_END, SPAN_EXPANSION]
}

impl Project for HirSourceSpan {
    /// Preserve source geometry; package declaration references are projected by their canonical identity adapter.
    fn project(&self) -> Cell {
        Cell::Record(vec![
            (SPAN_START, self.start.project()),
            (SPAN_END, self.end.project()),
            (SPAN_EXPANSION, self.expansion.project()),
        ])
    }

    /// Restore a source span; a package path row is not one.
    fn restore(value: Cell) -> Result<Self, String> {
        let span = restore_span(value)?;
        match super::package_rows::stored_row(&span) {
            Some(_) => Err("a package path row is not a source span".into()),
            None => Ok(span),
        }
    }
}

/// Restore a stored span's fields, whether it is a source range or a package path row.
fn restore_span(value: Cell) -> Result<HirSourceSpan, String> {
    let Cell::Record(fields) = value else {
        return Err("expected namespace model HirSourceSpan".into());
    };
    let [start, end, expansion] = read_fields(fields, [SPAN_START, SPAN_END, SPAN_EXPANSION])?;
    Ok(HirSourceSpan {
        start: Project::restore(start)?,
        end: Project::restore(end)?,
        expansion: Project::restore(expansion)?,
    })
}

model! { PartialExport {
    name: 0x82a3537ff0db,
    target_path: 0xab801be656e0,
    target_kind: 0xc663f7f60c47,
    presets: 0x4700153d9be6,
    type_params: 0x75e7e9dead7e,
    params: 0xa20b52fae57c,
    return_type: 0x407ddf95ec74,
    is_async: 0x4e13cb86ec33,
} }

model! { ModelExport {
    name: 0x82a3537ff0db,
    type_params: 0x75e7e9dead7e,
    traits: 0x9e27940861d7,
    trait_adoptions: 0x812fff9c3cf4,
    derives: 0xa88fe6ec6115,
    stored_borrows: 0x2b5965bf7273,
    builtin_derives: 0x262727722ddd,
    derive_list_complete: 0xe26e78f29eae,
    fields: 0xbfe5d697162d,
    properties: 0x96adb9245286,
    methods: 0x3f3867313a9d,
} }

model! { ClassExport {
    name: 0x82a3537ff0db,
    type_params: 0x75e7e9dead7e,
    extends: 0x8e7ce76b88cc,
    traits: 0x9e27940861d7,
    trait_adoptions: 0x812fff9c3cf4,
    derives: 0xa88fe6ec6115,
    stored_borrows: 0x2b5965bf7273,
    builtin_derives: 0x262727722ddd,
    derive_list_complete: 0xe26e78f29eae,
    fields: 0xbfe5d697162d,
    properties: 0x96adb9245286,
    methods: 0x3f3867313a9d,
} }

model! { TraitExport {
    name: 0x82a3537ff0db,
    source_name: 0x2a12f50168c9,
    type_params: 0x75e7e9dead7e,
    supertraits: 0x4b4a86416d45,
    requires: 0xb9014eaab626,
    properties: 0x96adb9245286,
    methods: 0x3f3867313a9d,
} }

model! { FieldRequirementExport {
    name: 0x82a3537ff0db,
    ty: 0x4f9db7f8e506,
} }

model! { EnumExport {
    name: 0x82a3537ff0db,
    type_params: 0x75e7e9dead7e,
    traits: 0x9e27940861d7,
    trait_adoptions: 0x812fff9c3cf4,
    value_type: 0x21f50267a8ad,
    ordinal_type_identity: 0x6f72646b6579,
    variants: 0xdad569e101ad,
    variant_aliases: 0x39ce615db680,
    methods: 0x3f3867313a9d,
    derives: 0xa88fe6ec6115,
    stored_borrows: 0x2b5965bf7273,
    builtin_derives: 0x262727722ddd,
    derive_list_complete: 0xe26e78f29eae,
} }

model! { EnumVariantExport {
    name: 0x82a3537ff0db,
    canonical: 0x0deeb8fa1dbb,
    fields: 0xbfe5d697162d,
    value: 0xcd42404d52ad,
} }

model! { EnumVariantAliasExport {
    name: 0x82a3537ff0db,
    target: 0x34a04005bcaf,
} }

model! { NewtypeExport {
    name: 0x82a3537ff0db,
    type_params: 0x75e7e9dead7e,
    traits: 0x9e27940861d7,
    trait_adoptions: 0x812fff9c3cf4,
    derives: 0xa88fe6ec6115,
    stored_borrows: 0x2b5965bf7273,
    builtin_derives: 0x262727722ddd,
    derive_list_complete: 0xe26e78f29eae,
    automatic_derives_listed: 0x2909d5c51427,
    is_rusttype: 0x46c9039d0e71,
    underlying: 0x342c8c61e679,
    checked_constructor: 0x9843d55167fc,
    constraints: 0xe225063b944e,
    implicit_coercion_enabled: 0x49b173280631,
    methods: 0x3f3867313a9d,
} }

model! { ConstExport {
    name: 0x82a3537ff0db,
    ty: 0x4f9db7f8e506,
} }

model! { StaticExport {
    name: 0x82a3537ff0db,
    ty: 0x4f9db7f8e506,
} }

model! { MadePrivateTypeExport {
    module_path: 0x815194995bb8,
    name: 0x82a3537ff0db,
    facts: 0x66616374735f,
} }

model! { PropertyExport {
    ownership: 0x01b8016fdce4,
    name: 0x82a3537ff0db,
    canonical: 0x0deeb8fa1dbb,
    return_type: 0x407ddf95ec74,
} }

model! { MethodExport {
    read_decorators: 0xdd455b3cb6fd,
    ownership: 0x01b8016fdce4,
    name: 0x82a3537ff0db,
    canonical: 0x0deeb8fa1dbb,
    visibility: 0x7d2fb3da93a0,
    alias_of: 0x2a7e64035b19,
    type_params: 0x75e7e9dead7e,
    owner_type_param_bounds: 0xd73ae8bfc39e,
    receiver: 0x81bae876b705,
    params: 0xa20b52fae57c,
    return_type: 0x407ddf95ec74,
    is_async: 0x4e13cb86ec33,
    has_body: 0x44aa6cc35675,
    made_private: 0x745f562ac40d,
} }
