//! Recognize Rust inference syntax inside opaque checked type displays without treating lifetimes as storage holes.

use syn::{GenericArgument, PathArguments, ReturnType, Type, TypeParamBound};

/// Parse only displays that can contain an underscore token. Names containing underscores, inferred lifetimes and
/// literal constants do not represent missing storage types; only Rust type/const inference positions do.
pub(super) fn display_has_placeholder(display: &str) -> bool {
    if !display
        .split(|ch: char| !ch.is_ascii_alphanumeric() && ch != '_')
        .any(|token| token == "_")
    {
        return false;
    }
    syn::parse_str::<Type>(display).is_ok_and(|ty| type_has_placeholder(&ty))
}

/// Follow type-bearing syntax, preserving authored generic names and lifetime-only inference.
fn type_has_placeholder(ty: &Type) -> bool {
    match ty {
        Type::Infer(_) => true,
        Type::Array(array) => type_has_placeholder(&array.elem) || const_has_placeholder(&array.len),
        Type::BareFn(function) => {
            function.inputs.iter().any(|input| type_has_placeholder(&input.ty))
                || output_has_placeholder(&function.output)
        }
        Type::Group(group) => type_has_placeholder(&group.elem),
        Type::Paren(parenthesized) => type_has_placeholder(&parenthesized.elem),
        Type::Path(path) => {
            path.qself
                .as_ref()
                .is_some_and(|qualified| type_has_placeholder(&qualified.ty))
                || path_has_placeholder(&path.path)
        }
        Type::Ptr(pointer) => type_has_placeholder(&pointer.elem),
        Type::Reference(reference) => type_has_placeholder(&reference.elem),
        Type::Slice(slice) => type_has_placeholder(&slice.elem),
        Type::Tuple(tuple) => tuple.elems.iter().any(type_has_placeholder),
        Type::ImplTrait(implementation) => implementation.bounds.iter().any(bound_has_placeholder),
        Type::TraitObject(object) => object.bounds.iter().any(bound_has_placeholder),
        _ => false,
    }
}

/// A callable result is a type position, whereas the omitted result is the known unit type.
fn output_has_placeholder(output: &ReturnType) -> bool {
    matches!(output, ReturnType::Type(_, ty) if type_has_placeholder(ty))
}

/// Inspect a selected path's generic applications without interpreting its nominal name.
fn path_has_placeholder(path: &syn::Path) -> bool {
    path.segments.iter().any(|segment| match &segment.arguments {
        PathArguments::AngleBracketed(arguments) => arguments.args.iter().any(argument_has_placeholder),
        PathArguments::Parenthesized(arguments) => {
            arguments.inputs.iter().any(type_has_placeholder) || output_has_placeholder(&arguments.output)
        }
        _ => false,
    })
}

/// Associated equalities and bounds contain type positions independently of ordinary generic slots.
fn argument_has_placeholder(argument: &GenericArgument) -> bool {
    match argument {
        GenericArgument::Type(ty) => type_has_placeholder(ty),
        GenericArgument::Const(value) => const_has_placeholder(value),
        GenericArgument::AssocType(binding) => {
            type_has_placeholder(&binding.ty) || generics_have_placeholder(&binding.generics)
        }
        GenericArgument::AssocConst(binding) => {
            const_has_placeholder(&binding.value) || generics_have_placeholder(&binding.generics)
        }
        GenericArgument::Constraint(constraint) => {
            constraint.bounds.iter().any(bound_has_placeholder) || generics_have_placeholder(&constraint.generics)
        }
        _ => false,
    }
}

/// Generic associated members can carry their own arguments independently of their equality or bound.
fn generics_have_placeholder(arguments: &Option<syn::AngleBracketedGenericArguments>) -> bool {
    arguments
        .as_ref()
        .is_some_and(|arguments| arguments.args.iter().any(argument_has_placeholder))
}

/// Lifetimes impose no storage inference obligation; trait paths can carry inferred associated or generic types.
fn bound_has_placeholder(bound: &TypeParamBound) -> bool {
    matches!(bound, TypeParamBound::Trait(bound) if path_has_placeholder(&bound.path))
}

/// An inferred array length or generic const argument remains open through transparent parentheses. Literal
/// constants, including the character '_', are values rather than placeholders.
fn const_has_placeholder(value: &syn::Expr) -> bool {
    match value {
        syn::Expr::Infer(_) => true,
        syn::Expr::Group(group) => const_has_placeholder(&group.expr),
        syn::Expr::Paren(parenthesized) => const_has_placeholder(&parenthesized.expr),
        _ => false,
    }
}
