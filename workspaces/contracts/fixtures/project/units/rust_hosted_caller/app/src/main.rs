use caller_case_policy::caller::incan::{Grant, Status, evaluate};
use std::collections::HashSet;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let decision: i64 = evaluate(19)?;
    assert_eq!(decision, 20);
    let grants = HashSet::from([Grant { score: 20 }]);
    assert!(grants.contains(&Grant { score: 20 }));
    let statuses = HashSet::from([Status::Accepted, Status::Refused]);
    assert!(statuses.contains(&Status::Accepted));
    Ok(())
}
