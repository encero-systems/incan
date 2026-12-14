use caller_case_policy::caller::incan::start;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut value = start()?;
    value.0 = 0;
    Ok(())
}
