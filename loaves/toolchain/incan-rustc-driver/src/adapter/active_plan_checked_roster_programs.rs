//! Programs whose operations were selected outside the declared native roster, compiled and run end to end.

use super::program_tests::verify_checked_program;

/// A tuple-keyed dictionary probes, inserts and reads through its declared key helpers.
const TUPLE_KEYS: &str = concat!(
    "def main() -> int:\n",
    "    mut contexts: Dict[tuple[str, str], int] = {}\n",
    "    key = (\"compiler\", \"project\")\n",
    "    if key not in contexts:\n",
    "        contexts[key] = 1\n",
    "    assert contexts[key] == 1\n",
    "    return 0\n",
);

/// A tuple key reaches its probe, insert and read helpers through the declared roster.
#[test]
fn checked_tuple_keys_use_their_declared_helpers() -> Result<(), Box<dyn std::error::Error>> {
    verify_checked_program(TUPLE_KEYS, "tuple-keys")
}
