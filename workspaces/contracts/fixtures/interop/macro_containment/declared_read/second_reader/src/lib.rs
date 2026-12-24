use proc_macro::TokenStream;
use std::path::PathBuf;

/// Read the same compiler input through a separately selected procedural macro artifact.
#[proc_macro]
pub fn read_value(_: TokenStream) -> TokenStream {
    let owner = PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").unwrap_or_default());
    let path = owner.join("value.txt");
    let value = std::fs::read_to_string(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display()));
    value.parse().unwrap_or_else(|error| panic!("{error}"))
}
