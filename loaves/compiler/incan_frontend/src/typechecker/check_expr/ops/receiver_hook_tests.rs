//! Every operator hook declared `mut self` changes the value it runs on, as a `mut self` method call does: a use the
//! author wrote through a binding declared without `mut`, a parameter or a plain `self` is refused, and the refusal
//! names what the author wrote.

use crate::diagnostics::CompileError;
use crate::typechecker::diagnostic_test_support::source_errors;

/// A model with one hook of each kind, each declared with `receiver`; no hook body changes anything, so only the
/// receiver spelling decides.
fn hooks(receiver: &str) -> String {
    format!(
        "model Cursor:\n    pub at: int = 0\n\n    def __next__(mut self) -> Option[int]:\n        return None\n\n\n\
         model Bag:\n    pub size: int = 0\n\n\
         \x20   def __getitem__({receiver}, key: int) -> int:\n        return key\n\n\
         \x20   def __setitem__({receiver}, key: int, value: int) -> None:\n        pass\n\n\
         \x20   def __len__({receiver}) -> int:\n        return 0\n\n\
         \x20   def __contains__({receiver}, item: int) -> bool:\n        return false\n\n\
         \x20   def __bool__({receiver}) -> bool:\n        return true\n\n\
         \x20   def __neg__({receiver}) -> int:\n        return 0\n\n\
         \x20   def __invert__({receiver}) -> int:\n        return 0\n\n\
         \x20   def __add__({receiver}, other: int) -> int:\n        return other\n\n\
         \x20   def __iter__({receiver}) -> Cursor:\n        return Cursor()\n\n\
         \x20   def __call__({receiver}) -> int:\n        return 0\n\n\n"
    )
}

/// Each use, as a statement over the binding `frozen`, with what the refusal quotes and the hook it names.
const USES: [(&str, &str, &str); 10] = [
    ("_ = frozen[1]", "'frozen[...]'", "__getitem__"),
    ("frozen[1] = 2", "'frozen[...] = ...'", "__setitem__"),
    ("_ = len(frozen)", "'len(frozen)'", "__len__"),
    ("_ = 1 in frozen", "'... in frozen'", "__contains__"),
    ("if frozen:\n        pass", "the condition 'frozen'", "__bool__"),
    ("_ = -frozen", "'-frozen'", "__neg__"),
    ("_ = ~frozen", "'~frozen'", "__invert__"),
    ("_ = frozen + 1", "'frozen + ...'", "__add__"),
    (
        "for item in frozen:\n        println(item)",
        "'for ... in frozen'",
        "__iter__",
    ),
    ("_ = frozen()", "'frozen(...)'", "__call__"),
];

/// The errors of a module that declares the hooks with `receiver` and a `main` whose body is `body`.
fn errors_of(receiver: &str, body: &str) -> Result<Vec<CompileError>, Box<dyn std::error::Error>> {
    source_errors(&format!("{}def main() -> None:\n{body}", hooks(receiver)), false)
}

/// Each hook declared `mut self` is refused through a binding declared without `mut`, with a message that quotes the
/// use and names the hook; through a `mut` binding it is accepted, and every hook declared `self` only reads.
#[test]
fn every_mutating_operator_hook_is_refused_through_an_immutable_binding() -> Result<(), Box<dyn std::error::Error>> {
    for (statement, written, hook) in USES {
        let errors = errors_of("mut self", &format!("    frozen = Bag()\n    {statement}\n"))?;
        let expected = format!(
            "Cannot mutate 'frozen' through {written}, which calls {hook} declared 'mut self' - variable is immutable"
        );
        assert!(
            errors.iter().any(|error| error.message == expected),
            "`{statement}`: expected `{expected}`: {errors:?}"
        );
        let errors = errors_of("mut self", &format!("    mut frozen = Bag()\n    {statement}\n"))?;
        assert!(errors.is_empty(), "`{statement}` through a mut binding: {errors:?}");
        let errors = errors_of("self", &format!("    frozen = Bag()\n    {statement}\n"))?;
        assert!(errors.is_empty(), "`{statement}` with a reading hook: {errors:?}");
    }
    Ok(())
}

/// Through a parameter the refusal says how to declare the parameter mutable, and through a plain `self` it names the
/// operator the method body wrote rather than a call it never wrote.
#[test]
fn a_mutating_hook_refusal_names_what_the_author_wrote() -> Result<(), Box<dyn std::error::Error>> {
    let errors = source_errors(
        &format!("{}def peek(bag: Bag) -> int:\n    return bag[1]\n", hooks("mut self")),
        false,
    )?;
    let refusal = errors
        .iter()
        .find(|error| {
            error.message
                == "Cannot mutate 'bag' through 'bag[...]', which calls __getitem__ declared 'mut self' - parameter is \
                    immutable"
        })
        .ok_or_else(|| format!("{errors:?}"))?;
    assert_eq!(
        refusal.hints(),
        ["Declare the parameter with 'mut' to allow mutation: mut bag: ...".to_owned()]
    );
    let errors = source_errors(
        &format!(
            "{}model Holder:\n    pub bag: Bag = Bag()\n\n    def peek(self) -> int:\n        return len(self.bag)\n",
            hooks("mut self")
        ),
        false,
    )?;
    assert!(
        errors.iter().any(|error| error.message
            == "Method 'peek' uses 'len(self.bag)', which calls __len__ declared 'mut self' and changes 'self.bag', \
                but takes 'self'"),
        "{errors:?}"
    );
    Ok(())
}
