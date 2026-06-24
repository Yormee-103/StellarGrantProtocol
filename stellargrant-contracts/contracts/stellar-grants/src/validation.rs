use soroban_sdk::{Address, Env, String, Vec};

use crate::errors::ContractError;
use crate::types::{Grant, GrantStatus};

/// Ensure amount is strictly positive.
pub fn require_positive_amount(amount: i128) -> Result<(), ContractError> {
    if amount <= 0 {
        return Err(ContractError::ZeroAmount);
    }
    Ok(())
}

/// Ensure a string field is non-empty and within max_len bytes.
pub fn require_non_empty_string(s: &String, max_len: u32) -> Result<(), ContractError> {
    if s.is_empty() || s.len() > max_len {
        return Err(ContractError::InvalidInput);
    }
    Ok(())
}

/// Ensure reviewers list is non-empty and has no duplicates.
pub fn require_valid_reviewers(_env: &Env, reviewers: &Vec<Address>) -> Result<(), ContractError> {
    if reviewers.is_empty() {
        return Err(ContractError::InvalidInput);
    }
    let len = reviewers.len();
    for i in 0..len {
        let a = reviewers.get(i).unwrap();
        for j in (i + 1)..len {
            let b = reviewers.get(j).unwrap();
            if a == b {
                return Err(ContractError::InvalidInput);
            }
        }
    }
    Ok(())
}

/// Ensure a grant is in Active status.
pub fn require_grant_active(grant: &Grant) -> Result<(), ContractError> {
    if grant.status != GrantStatus::Active {
        return Err(ContractError::InvalidState);
    }
    Ok(())
}

/// Ensure milestone index is within bounds.
pub fn require_milestone_in_bounds(idx: u32, total: u32) -> Result<(), ContractError> {
    if idx >= total {
        return Err(ContractError::MilestoneIndexOutOfBounds);
    }
    Ok(())
}

/// Ensure a deadline (ledger timestamp) has not already passed.
pub fn require_deadline_not_passed(env: &Env, deadline: u64) -> Result<(), ContractError> {
    if env.ledger().timestamp() > deadline {
        return Err(ContractError::DeadlinePassed);
    }
    Ok(())
}

/// Ensure caller is the grant owner.
pub fn require_is_owner(caller: &Address, grant: &Grant) -> Result<(), ContractError> {
    if grant.owner != *caller {
        return Err(ContractError::Unauthorized);
    }
    Ok(())
}

/// Ensure caller is a registered reviewer for the grant.
pub fn require_is_reviewer(caller: &Address, grant: &Grant) -> Result<(), ContractError> {
    if !grant.reviewers.contains(caller.clone()) {
        return Err(ContractError::Unauthorized);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use soroban_sdk::{
        testutils::{Address as _, Ledger},
        Env,
    };

    #[test]
    fn test_require_positive_amount_ok() {
        assert!(require_positive_amount(1).is_ok());
    }

    #[test]
    fn test_require_positive_amount_zero_fails() {
        assert_eq!(require_positive_amount(0), Err(ContractError::ZeroAmount));
    }

    #[test]
    fn test_require_positive_amount_negative_fails() {
        assert_eq!(require_positive_amount(-1), Err(ContractError::ZeroAmount));
    }

    #[test]
    fn test_require_non_empty_string_ok() {
        let env = Env::default();
        let s = String::from_str(&env, "hello");
        assert!(require_non_empty_string(&s, 128).is_ok());
    }

    #[test]
    fn test_require_non_empty_string_empty_fails() {
        let env = Env::default();
        let s = String::from_str(&env, "");
        assert_eq!(
            require_non_empty_string(&s, 128),
            Err(ContractError::InvalidInput)
        );
    }

    #[test]
    fn test_require_non_empty_string_too_long_fails() {
        let env = Env::default();
        let s = String::from_str(&env, "abcdef");
        assert_eq!(
            require_non_empty_string(&s, 3),
            Err(ContractError::InvalidInput)
        );
    }

    #[test]
    fn test_require_valid_reviewers_ok() {
        let env = Env::default();
        let mut reviewers = Vec::new(&env);
        reviewers.push_back(Address::generate(&env));
        reviewers.push_back(Address::generate(&env));
        assert!(require_valid_reviewers(&env, &reviewers).is_ok());
    }

    #[test]
    fn test_require_valid_reviewers_empty_fails() {
        let env = Env::default();
        let reviewers = Vec::new(&env);
        assert_eq!(
            require_valid_reviewers(&env, &reviewers),
            Err(ContractError::InvalidInput)
        );
    }

    #[test]
    fn test_require_valid_reviewers_duplicate_fails() {
        let env = Env::default();
        let addr = Address::generate(&env);
        let mut reviewers = Vec::new(&env);
        reviewers.push_back(addr.clone());
        reviewers.push_back(addr);
        assert_eq!(
            require_valid_reviewers(&env, &reviewers),
            Err(ContractError::InvalidInput)
        );
    }

    fn sample_grant(env: &Env, status: GrantStatus) -> Grant {
        let owner = Address::generate(env);
        let mut reviewers = Vec::new(env);
        reviewers.push_back(Address::generate(env));
        Grant {
            id: 1,
            owner,
            title: String::from_str(env, "Title"),
            description: String::from_str(env, "Description"),
            token: Address::generate(env),
            status,
            total_amount: 1000,
            milestone_amount: 100,
            reviewers,
            total_milestones: 3,
            milestones_paid_out: 0,
            escrow_balance: 0,
            funders: Vec::new(env),
            reason: None,
            timestamp: 0,
        }
    }

    #[test]
    fn test_require_grant_active_ok() {
        let env = Env::default();
        let grant = sample_grant(&env, GrantStatus::Active);
        assert!(require_grant_active(&grant).is_ok());
    }

    #[test]
    fn test_require_grant_active_inactive_fails() {
        let env = Env::default();
        let grant = sample_grant(&env, GrantStatus::Cancelled);
        assert_eq!(
            require_grant_active(&grant),
            Err(ContractError::InvalidState)
        );
    }

    #[test]
    fn test_require_milestone_in_bounds_ok() {
        assert!(require_milestone_in_bounds(0, 3).is_ok());
        assert!(require_milestone_in_bounds(2, 3).is_ok());
    }

    #[test]
    fn test_require_milestone_in_bounds_out_of_range_fails() {
        assert_eq!(
            require_milestone_in_bounds(3, 3),
            Err(ContractError::MilestoneIndexOutOfBounds)
        );
    }

    #[test]
    fn test_require_deadline_not_passed_ok() {
        let env = Env::default();
        env.ledger().set_timestamp(100);
        assert!(require_deadline_not_passed(&env, 200).is_ok());
        assert!(require_deadline_not_passed(&env, 100).is_ok());
    }

    #[test]
    fn test_require_deadline_not_passed_expired_fails() {
        let env = Env::default();
        env.ledger().set_timestamp(101);
        assert_eq!(
            require_deadline_not_passed(&env, 100),
            Err(ContractError::DeadlinePassed)
        );
    }

    #[test]
    fn test_require_is_owner_ok() {
        let env = Env::default();
        let grant = sample_grant(&env, GrantStatus::Active);
        assert!(require_is_owner(&grant.owner, &grant).is_ok());
    }

    #[test]
    fn test_require_is_owner_wrong_caller_fails() {
        let env = Env::default();
        let grant = sample_grant(&env, GrantStatus::Active);
        let other = Address::generate(&env);
        assert_eq!(
            require_is_owner(&other, &grant),
            Err(ContractError::Unauthorized)
        );
    }

    #[test]
    fn test_require_is_reviewer_ok() {
        let env = Env::default();
        let grant = sample_grant(&env, GrantStatus::Active);
        let reviewer = grant.reviewers.get(0).unwrap();
        assert!(require_is_reviewer(&reviewer, &grant).is_ok());
    }

    #[test]
    fn test_require_is_reviewer_not_registered_fails() {
        let env = Env::default();
        let grant = sample_grant(&env, GrantStatus::Active);
        let other = Address::generate(&env);
        assert_eq!(
            require_is_reviewer(&other, &grant),
            Err(ContractError::Unauthorized)
        );
    }
}
