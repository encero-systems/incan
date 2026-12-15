use caller_case_policy::caller::incan::evaluate;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let _ = evaluate(19)?;
    Ok(())
}
