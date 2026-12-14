use caller_case_policy::caller::incan::evaluate;

fn main() {
    let decision: i64 = evaluate(19);
    assert_eq!(decision, 20);
}
