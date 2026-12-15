/// Count the inputs registered through the supplied `cc` library without starting a compiler.
pub fn registered_input_count() -> usize {
    let mut build = cc::Build::new();
    build.file("sample.c");
    build.get_files().count()
}
