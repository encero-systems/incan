//! Retain metadata-selected native struct layouts and construction bindings for Body IR.

use internal_models_native::NativeLayoutKind;
use std::collections::HashMap;

use incan_lang::interop::{RustItemKind, RustItemMetadata, RustTypeInfo};
use incan_semantics_core::{CanonicalSymbolId, SemanticSourceTargetKind, body_ir};

use super::TypeChecker;
use crate::ast::{CallArg, Expr, ParamKind, Span, Spanned};
use crate::symbols::{CallableParam, ResolvedType, SymbolKind};
use crate::typechecker::helpers::render_resolved_type_as_rust_arg;
use crate::typechecker::type_info::{ConstructorFieldBinding, RustCheckedCall, RustCheckedEnum, RustCheckedLayout};

impl TypeChecker {
    /// Select the shared public carrier for native signatures, constructors, patterns and coverage. Lexical imports
    /// first select their admitted Rust path, then use the same definition-based binding as qualified spellings;
    /// collected public reexports reuse one carrier for the same native definition.
    pub(in crate::typechecker) fn rust_public_type_path(&self, path: &str) -> String {
        let path = self
            .lookup_symbol(path)
            .and_then(|symbol| match &symbol.kind {
                SymbolKind::RustItem(info) => Some(info.path.as_str()),
                _ => None,
            })
            .unwrap_or(path);
        let path = Self::normalize_rust_namespace_path(path);
        self.type_info
            .rust
            .item_public_paths
            .get(path)
            .cloned()
            .or_else(|| self.loaves.projected_rust_type_name(path))
            .unwrap_or_else(|| path.to_owned())
    }

    /// Name a Rust item by its public carrier, so that every spelling of one item selects one retained layout.
    pub(in crate::typechecker) fn rust_public_item_identity(&self, path: &str) -> Option<CanonicalSymbolId> {
        body_ir::rust_item_identity(&self.rust_public_type_path(path))
    }

    /// Read a complete native enum template for both construction and matching. Exact field displays retain Box and
    /// reference storage; named slots follow metadata order. Neither caller may invent a partial executable layout.
    /// Unconditional Copy capability remains a separate checked fact from the open payload templates.
    pub(in crate::typechecker) fn checked_rust_enum_layout(
        &self,
        path: &str,
        info: &RustTypeInfo,
    ) -> Option<RustCheckedEnum> {
        if info.variants.is_empty()
            || info.variants.iter().any(|variant| {
                variant.fields.len() != variant.field_type_displays.len()
                    || (!variant.field_names.is_empty() && variant.fields.len() != variant.field_names.len())
            })
        {
            return None;
        }
        Some(RustCheckedEnum {
            is_copy: self.derive_support(
                &ResolvedType::RustPath(path.into()),
                incan_lang::lang::derives::DeriveId::Copy,
            ) == crate::typechecker::derive_requirements::DeriveSupport::Supported,
            type_parameters: info.type_params.clone(),
            variants: info
                .variants
                .iter()
                .map(|variant| {
                    (
                        variant.name.clone(),
                        variant
                            .field_type_displays
                            .iter()
                            .map(|field| {
                                self.rust_inference_type(
                                    &self.native_rust_signature_type(field, path),
                                    &info.type_params,
                                )
                            })
                            .collect(),
                        variant.field_names.clone(),
                    )
                })
                .collect(),
        })
    }

    /// Whether a checked enum is Rust's Option or Result, including aliases that reach the same definition.
    /// Construction and matching both use the same intrinsic tags for these exact native layouts.
    pub(in crate::typechecker) fn rust_enum_has_builtin_tags(&self, path: &str, item: &RustItemMetadata) -> bool {
        use incan_lang::lang::types::collections::CollectionTypeId;

        let origin = self.loaves.attached_rust_origin(path, item);
        let definition = origin
            .as_deref()
            .map(crate::rust_abi_cache::NativeDeclaration::definition_path)
            .or(item.definition_path.as_deref())
            .unwrap_or(&item.canonical_path);
        matches!(
            Self::rust_collection_id_from_display_base(definition),
            Some(CollectionTypeId::Option | CollectionTypeId::Result)
        )
    }

    /// Retain a metadata-selected native variant and its storage adaptations. Named arguments select the same
    /// declaration slots as ordinary callable binding, independently of written order. Boxed fields carry an explicit
    /// owned Box construction into Body IR's argument boundary while the source signature stays semantic.
    pub(in crate::typechecker::check_expr) fn retain_rust_variant_construction(
        &mut self,
        path: &str,
        variant: &str,
        args: &[CallArg],
        params: &[CallableParam],
        span: Span,
    ) {
        // ---- Complete native layout ----
        let Some(metadata) = self.rust_item_metadata_for_complete_type(path) else {
            return;
        };
        let incan_lang::interop::RustItemKind::Type(info) = &metadata.kind else {
            return;
        };
        let Some(layout) = self.checked_rust_enum_layout(path, info) else {
            return;
        };

        // ---- Variant identity ----
        if self.rust_enum_has_builtin_tags(path, &metadata) {
            let Some(constructor) = incan_lang::lang::surface::constructors::from_str(variant) else {
                return;
            };
            self.type_info.record_resolved_identity(
                span,
                crate::symbols::canonical_builtin_constructor_identity(constructor),
            );
        } else {
            let public_path = self.rust_public_type_path(path);
            let Some((identity, _)) = body_ir::native_enum_variant(&public_path, variant) else {
                return;
            };
            self.type_info.record_resolved_identity(span, identity);
            self.candidate_map_write(|checker| &mut checker.type_info.rust.checked_enums, &public_path);
            self.record_native_layout_demand(&public_path, NativeLayoutKind::Enum);
            self.type_info.rust.checked_enums.insert(public_path, layout);
        }

        // ---- Written payload adjustments ----
        let Some(carriers) = self.rust_variant_payload_carriers(path, variant) else {
            return;
        };
        for (position, arg) in args.iter().enumerate() {
            let (slot, value) = match arg {
                CallArg::Positional(value) => (position, value),
                CallArg::Named(name, value) => {
                    let Some(slot) = params
                        .iter()
                        .position(|param| param.name.as_deref() == Some(name.node.as_str()))
                    else {
                        continue;
                    };
                    (slot, value)
                }
                _ => continue,
            };
            if carriers.get(slot) != Some(&incan_lang::interop::RustPayloadCarrier::Boxed) {
                continue;
            }
            let Some(param) = params.get(slot) else {
                continue;
            };
            let storage = self.native_signature_storage_owner(ResolvedType::Generic(
                "std::boxed::Box".into(),
                vec![param.ty.clone()],
            ));
            self.type_info.rust.argument_adjustments.insert(
                value.span,
                vec![RustCheckedCall {
                    storage: None,
                    source_type_parameters: self.native_call_type_parameters(),
                    signature_loans: Vec::new(),
                    receiver_adjustments: Vec::new(),
                    path: "std::boxed::Box::new".into(),
                    type_arguments: vec![param.ty.clone()],
                    parameters: vec![CallableParam::positional(param.ty.clone())],
                    return_type: storage,
                    result_item_path: Some("std::boxed::Box".into()),
                    has_receiver: false,
                }],
            );
        }
    }

    /// Close a native enum constructor's owner from its destination, payloads and declared defaults. The retained
    /// Body IR carrier is additive: source checking keeps its public constructor result, while lowering receives every
    /// owner argument needed to specialize the selected enum layout. Authored caller parameters remain valid owner
    /// arguments; foreign native binders and inference holes cannot cross this boundary.
    pub(in crate::typechecker::check_expr) fn retain_rust_variant_owner(
        &mut self,
        path: &str,
        args: &[CallArg],
        params: &[CallableParam],
        expected: Option<&ResolvedType>,
        span: Span,
    ) {
        let Some(metadata) = self.rust_item_metadata_for_complete_type(path) else {
            return;
        };
        let RustItemKind::Type(info) = &metadata.kind else {
            return;
        };
        let mut bindings = HashMap::new();
        if let Some(expected) = expected
            && let Some(mut arguments) = self.rust_owner_type_args(expected, path)
            && self.complete_rust_owner_arguments(info, &mut arguments)
        {
            bindings.extend(info.type_params.iter().cloned().zip(arguments));
        }
        for (position, argument) in args.iter().enumerate() {
            let (slot, value) = match argument {
                CallArg::Positional(value) => (position, value),
                CallArg::Named(name, value) => {
                    let Some(slot) = params
                        .iter()
                        .position(|parameter| parameter.name.as_deref() == Some(name.node.as_str()))
                    else {
                        return;
                    };
                    (slot, value)
                }
                _ => return,
            };
            let (Some(parameter), Some(actual)) = (params.get(slot), self.type_info.expr_type(value.span).cloned())
            else {
                return;
            };
            self.infer_type_param_bindings(&parameter.ty, &actual, &mut bindings);
        }
        let mut arguments = Vec::with_capacity(info.type_params.len());
        for (index, parameter) in info.type_params.iter().enumerate() {
            let argument = bindings
                .get(parameter)
                .cloned()
                .or_else(|| self.owner_default(info, index, &arguments, path));
            let argument = argument
                .filter(|argument| !self.rust_inference_value_has_open_native_binder(argument))
                .unwrap_or(ResolvedType::Unknown);
            arguments.push(argument);
        }
        let public = self.rust_public_type_path(path);
        let owner = if arguments.is_empty() {
            ResolvedType::RustPath(public)
        } else {
            ResolvedType::Generic(public, arguments)
        };
        self.type_info.calls.body_ir_constructor_types.insert(span, owner);
    }

    /// Retain a half-open integer range literal as the metadata-validated public native constructor selected by its
    /// argument slot. Source-only ranges keep their four-field layout; Body IR consumes these ordinary constructor
    /// facts without native lookup.
    pub(in crate::typechecker) fn retain_rust_range_argument(
        &mut self,
        expression: &Spanned<Expr>,
        target: &ResolvedType,
    ) -> bool {
        if let Expr::Paren(inner) = &expression.node {
            return self.retain_rust_range_argument(inner, target);
        }
        let Expr::Range {
            start,
            end,
            inclusive: false,
        } = &expression.node
        else {
            return false;
        };
        let Some(native) = self.rust_argument_native_type(expression) else {
            return false;
        };
        let path = "std::ops::Range";
        let Some(arguments) = self.rust_owner_type_args(target, path) else {
            return false;
        };
        let [element] = arguments.as_slice() else { return false };
        if !self.rust_trait_carriers_match(&native, target)
            && !(super::super::ops::is_unsuffixed_integer_literal(start)
                && super::super::ops::is_unsuffixed_integer_literal(end))
        {
            return false;
        }
        self.check_expr_with_expected(start, Some(element));
        self.check_expr_with_expected(end, Some(element));
        let Some(metadata) = self.rust_item_metadata_for_path(path) else {
            return false;
        };
        let RustItemKind::Type(info) = &metadata.kind else {
            return false;
        };
        let arguments = [
            CallArg::Positional(start.as_ref().clone()),
            CallArg::Positional(end.as_ref().clone()),
        ];
        let fields = ["start".to_owned(), "end".to_owned()];
        self.retain_rust_construction(path, info, &arguments, &fields, &[], expression.span)
            .is_some()
    }

    /// Retain one canonical Copy layout across modules. Enums use the same variant layout as construction and
    /// matching. Structs keep their readable fields or an opaque layout when none are public.
    pub(in crate::typechecker) fn retain_rust_copy_owner(&mut self, path: &str, info: &RustTypeInfo) {
        if !info.variants.is_empty() {
            let owner = self.rust_public_type_path(path);
            self.record_native_layout_demand(&owner, NativeLayoutKind::Enum);
            if !self.type_info.rust.checked_enums.contains_key(&owner)
                && let Some(layout) = self.checked_rust_enum_layout(path, info)
            {
                self.candidate_map_write(|checker| &mut checker.type_info.rust.checked_enums, &owner);
                self.type_info.rust.checked_enums.insert(owner, layout);
            }
            return;
        }
        if info
            .fields
            .iter()
            .any(|field| info.metadata_completeness.field_is_public(&field.name))
        {
            self.retain_rust_layout(path, info);
            return;
        }
        let path = Self::rust_generic_base_and_args(path).map_or(path, |(base, _)| base);
        let owner = self.rust_public_type_path(path);
        // This body needs only the opaque carrier, whatever layout a sibling body already left in the module table:
        // its record must not depend on which bodies were checked before it.
        self.record_native_layout_demand(&owner, NativeLayoutKind::OpaqueCopy);
        self.type_info
            .rust
            .checked_layouts
            .entry(owner)
            .or_insert_with(|| RustCheckedLayout {
                field_public: Vec::new(),
                is_copy: true,
                type_parameters: info.type_params.clone(),
                fields: Vec::new(),
                field_identities: Vec::new(),
            });
    }

    /// Retain exact native field templates once, keyed by their public native owner. Private slots retain order and
    /// storage for adapter validation; source reads and construction require their own metadata authority.
    pub(in crate::typechecker::check_expr) fn retain_rust_layout(&mut self, path: &str, info: &RustTypeInfo) {
        let path = Self::rust_generic_base_and_args(path).map_or(path, |(base, _)| base);
        let owner = self.rust_public_type_path(path);
        self.record_native_layout_demand(&owner, NativeLayoutKind::Struct);
        let existing = self.type_info.rust.checked_layouts.get(&owner);
        if let Some(layout) = self.rust_layout_from_metadata(path, info, existing) {
            self.candidate_map_write(|checker| &mut checker.type_info.rust.checked_layouts, &owner);
            self.type_info.rust.checked_layouts.insert(owner, layout);
        }
    }

    /// Keep a body-owned demand even when the module already holds the storage. Speculative overloads journal the
    /// write with their other facts, and a complete struct demand supersedes an earlier opaque Copy demand.
    pub(in crate::typechecker) fn record_native_layout_demand(&mut self, owner: &str, kind: NativeLayoutKind) {
        if self.type_info.rust.layout_demands.get(owner) == Some(&NativeLayoutKind::Struct) {
            return;
        }
        self.candidate_map_write(|checker| &mut checker.type_info.rust.layout_demands, owner);
        self.type_info.rust.layout_demands.insert(owner.to_owned(), kind);
    }

    /// Build a shared native layout from admitted metadata when the retained definition needs its fields.
    pub(in crate::typechecker) fn rust_layout_from_metadata(
        &self,
        path: &str,
        info: &RustTypeInfo,
        existing: Option<&RustCheckedLayout>,
    ) -> Option<RustCheckedLayout> {
        // An opaque Copy layout can be upgraded when a later field access admits the complete definition.
        if existing.is_some_and(|layout| {
            layout.fields.len() == info.fields.len() && layout.type_parameters == info.type_params
        }) {
            return None;
        }
        let owner = self.rust_public_item_identity(path)?;
        let fields = info
            .fields
            .iter()
            .map(|field| {
                CallableParam::named(
                    &field.name,
                    self.rust_inference_type(
                        &self.native_rust_signature_type(&field.type_display, path),
                        &info.type_params,
                    ),
                    ParamKind::Normal,
                )
            })
            .collect();
        let field_identities = info
            .fields
            .iter()
            .map(|field| Self::synthetic_member_identity(&owner, &field.name, SemanticSourceTargetKind::Field))
            .collect();
        Some(RustCheckedLayout {
            field_public: info
                .fields
                .iter()
                .map(|field| info.metadata_completeness.field_is_public(&field.name))
                .collect(),
            is_copy: self.derive_support(
                &ResolvedType::RustPath(path.into()),
                incan_lang::lang::derives::DeriveId::Copy,
            ) == crate::typechecker::derive_requirements::DeriveSupport::Supported,
            type_parameters: info.type_params.clone(),
            fields,
            field_identities,
        })
    }

    /// Close the native owner from the already checked field arguments and retain the ordinary constructor slots.
    /// A field left out grants an executable construction only through the default its record publishes; its slot is
    /// retained as defaulted. A field filled through `Default` or an unresolved type binder grants none. A nongeneric
    /// declaration retains its bare owner identity rather than acquiring an empty generic application.
    pub(super) fn retain_rust_construction(
        &mut self,
        path: &str,
        info: &RustTypeInfo,
        args: &[CallArg],
        selected: &[String],
        defaulted: &[usize],
        span: Span,
    ) -> Option<ResolvedType> {
        if args.len() + defaulted.len() != info.fields.len() || selected.len() != args.len() {
            return None;
        }
        self.retain_rust_layout(path, info);
        let base = Self::rust_generic_base_and_args(path).map_or(path, |(base, _)| base);
        let owner = self.rust_public_type_path(base);
        let layout = self.type_info.rust.checked_layouts.get(&owner)?;
        let mut bindings = HashMap::new();
        let mut slots = Vec::with_capacity(args.len());
        for (arg, selected) in args.iter().zip(selected) {
            let expression = match arg {
                CallArg::Positional(expr) | CallArg::Named(_, expr) => expr,
                _ => return None,
            };
            let slot = layout
                .fields
                .iter()
                .position(|field| field.name.as_ref() == Some(selected))?;
            let actual = self.type_info.expr_type(expression.span)?;
            self.infer_type_param_bindings(&layout.fields[slot].ty, actual, &mut bindings);
            slots.push(slot);
        }
        let arguments = layout
            .type_parameters
            .iter()
            .map(|name| bindings.get(name).cloned())
            .collect::<Option<Vec<_>>>()?;
        if arguments
            .iter()
            .any(|argument| matches!(argument, ResolvedType::Unknown | ResolvedType::CallSiteInfer))
        {
            return None;
        }
        let result = if arguments.is_empty() {
            ResolvedType::RustPath(base.to_owned())
        } else {
            ResolvedType::Generic(base.to_owned(), arguments)
        };
        self.type_info
            .calls
            .body_ir_constructor_types
            .insert(span, result.clone());
        self.type_info.calls.body_ir_native_constructor_bindings.insert(
            span,
            (
                body_ir::rust_item_identity(&owner)?,
                ConstructorFieldBinding {
                    argument_slots: slots,
                    defaulted_slots: defaulted.to_vec(),
                    field_count: info.fields.len(),
                },
            ),
        );
        Some(ResolvedType::RustPath(render_resolved_type_as_rust_arg(&result)))
    }
}

#[cfg(test)]
mod copy_owner_tests {
    use incan_lang::interop::{RustFieldInfo, RustTypeMetadataCompleteness, RustTypeShape};

    use super::*;

    /// A Copy owner whose only field is private, as metadata describes it.
    fn private_copy_owner() -> RustTypeInfo {
        RustTypeInfo {
            fields: vec![RustFieldInfo {
                name: "secret".into(),
                type_display: "i64".into(),
                type_shape: RustTypeShape::Int,
            }],
            metadata_completeness: RustTypeMetadataCompleteness::CompleteWithPrivateFields(vec!["secret".into()]),
            ..RustTypeInfo::default()
        }
    }

    /// A body's copy of a private Copy owner demands the opaque layout, whether or not a sibling body already left
    /// the owner's complete layout in the module, so its record never depends on what other bodies checked first.
    #[test]
    fn a_private_copy_owner_demands_its_opaque_layout_whatever_the_module_holds() {
        let info = private_copy_owner();
        let mut alone = TypeChecker::new();
        alone.retain_rust_copy_owner("demo::Token", &info);
        let mut beside = TypeChecker::new();
        let complete = RustCheckedLayout {
            field_public: vec![false],
            is_copy: true,
            type_parameters: Vec::new(),
            fields: vec![CallableParam::named("secret", ResolvedType::Int, ParamKind::Normal)],
            field_identities: Vec::new(),
        };
        beside
            .type_info
            .rust
            .checked_layouts
            .insert("demo::Token".into(), complete);
        beside.retain_rust_copy_owner("demo::Token", &info);
        for checker in [&alone, &beside] {
            assert_eq!(
                checker.type_info.rust.layout_demands.get("demo::Token"),
                Some(&NativeLayoutKind::OpaqueCopy)
            );
        }
        assert!(
            beside
                .type_info
                .rust
                .checked_layouts
                .get("demo::Token")
                .is_some_and(|layout| layout.fields.len() == 1),
            "the module keeps the complete layout another body admitted"
        );
    }
}
