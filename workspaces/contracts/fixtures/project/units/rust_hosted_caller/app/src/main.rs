use caller_case_policy::caller::incan::evaluate;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let decision: i64 = evaluate(19)?;
    assert_eq!(decision, 20);
    Ok(())
}
