//! Declarations enter as AST items; only MIR supplies executable bodies.

use crate::ast_build::ident;
use crate::plan::{
    Carrier, Function, ListLeaf, PlanType, SizedNumeric, list_leaf_type, range_field_types, tuple_element_type,
};
use incan_lang::lang::derives::{self, DeriveId};
use incan_semantics_core::RuntimeCarrier;
use rustc_ast as ast;
use rustc_span::{Span, Symbol};
use thin_vec::{ThinVec, thin_vec};

mod items;
mod tokens_and_enums;
mod type_asts;

use items::library_alias;
pub(crate) use items::{
    GENERATED_MODULE, PARTITION_MODULE_PREFIX, item, keyword_token, mixed_items, model_items, model_module_name,
    name_token, partition_module, serde_rename_tokens,
};
pub use items::{external_crate, function};
pub use tokens_and_enums::{derive_attribute, enum_declaration};
use tokens_and_enums::{hashed_type, numeric_ty, type_token_ty, visibility, zip_signature_ty};
pub(crate) use tokens_and_enums::{linked_zip_ty, type_tokens};
pub(crate) use type_asts::{
    borrowing_closure_ast, boxed_path, callable_object_ast, lending_closure_ast, scoped_callback_input_ast,
    standard_carrier, ty,
};
use type_asts::{carried_output_ty, placeholder};
