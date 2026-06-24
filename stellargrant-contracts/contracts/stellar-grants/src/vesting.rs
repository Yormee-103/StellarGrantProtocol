use soroban_sdk::{token, Address, Env};

use crate::constants::BASIS_POINTS_SCALE;
use crate::errors::ContractError;
use crate::events::Events;
use crate::storage::Storage;
use crate::types::{GrantStatus, VestingSchedule};

mod math {
    use crate::errors::ContractError;

    pub fn safe_sub(a: i128, b: i128) -> Result<i128, ContractError> {
        a.checked_sub(b).ok_or(ContractError::InvalidInput)
    }
}

fn validate_cliffs(schedule: &VestingSchedule) -> Result<(), ContractError> {
    if schedule.cliffs.is_empty() {
        return Err(ContractError::InvalidInput);
    }

    let mut total_bps: u32 = 0;
    for cliff in schedule.cliffs.iter() {
        if cliff.unlock_pct_bps == 0 || cliff.unlock_pct_bps > BASIS_POINTS_SCALE {
            return Err(ContractError::InvalidInput);
        }
        total_bps = total_bps
            .checked_add(cliff.unlock_pct_bps)
            .ok_or(ContractError::InvalidInput)?;
    }

    if total_bps > BASIS_POINTS_SCALE {
        return Err(ContractError::InvalidInput);
    }

    Ok(())
}

fn vested_total(env: &Env, schedule: &VestingSchedule) -> Result<i128, ContractError> {
    let now = env.ledger().timestamp();
    let mut total_bps: u32 = 0;

    for cliff in schedule.cliffs.iter() {
        if cliff.unlock_timestamp <= now {
            total_bps = total_bps
                .checked_add(cliff.unlock_pct_bps)
                .ok_or(ContractError::InvalidInput)?;
        }
    }

    if total_bps > BASIS_POINTS_SCALE {
        total_bps = BASIS_POINTS_SCALE;
    }

    schedule
        .total_amount
        .checked_mul(total_bps as i128)
        .ok_or(ContractError::InvalidInput)?
        .checked_div(BASIS_POINTS_SCALE as i128)
        .ok_or(ContractError::InvalidInput)
}

/// Compute how much is currently claimable (vested but not yet claimed).
pub fn claimable_amount(env: &Env, schedule: &VestingSchedule) -> i128 {
    if schedule.revoked {
        return 0;
    }

    let vested = vested_total(env, schedule).unwrap_or(0);
    math::safe_sub(vested, schedule.claimed_amount).unwrap_or(0)
}

/// Get the full vesting schedule for a grant.
pub fn get_schedule(env: &Env, grant_id: u64) -> Result<VestingSchedule, ContractError> {
    Storage::get_vesting_schedule(env, grant_id).ok_or(ContractError::InvalidState)
}

/// Attach a vesting schedule to a grant. Grant owner only.
pub fn attach_vesting(
    env: &Env,
    owner: &Address,
    schedule: VestingSchedule,
) -> Result<(), ContractError> {
    owner.require_auth();

    let grant =
        Storage::get_grant(env, schedule.grant_id).ok_or(ContractError::GrantNotFound)?;
    if grant.owner != *owner {
        return Err(ContractError::Unauthorized);
    }
    if grant.status != GrantStatus::Active {
        return Err(ContractError::InvalidState);
    }
    if Storage::get_vesting_schedule(env, schedule.grant_id).is_some() {
        return Err(ContractError::InvalidState);
    }
    if schedule.total_amount <= 0 {
        return Err(ContractError::ZeroAmount);
    }
    if grant.token != schedule.token {
        return Err(ContractError::InvalidInput);
    }
    if grant.escrow_balance < schedule.total_amount {
        return Err(ContractError::InvalidInput);
    }

    validate_cliffs(&schedule)?;

    let mut grant = grant;
    grant.escrow_balance = math::safe_sub(grant.escrow_balance, schedule.total_amount)?;
    Storage::set_grant(env, schedule.grant_id, &grant);

    let stored = VestingSchedule {
        grant_id: schedule.grant_id,
        beneficiary: schedule.beneficiary,
        total_amount: schedule.total_amount,
        token: schedule.token,
        cliffs: schedule.cliffs,
        claimed_amount: 0,
        created_at: env.ledger().timestamp(),
        is_revocable: schedule.is_revocable,
        revoked: false,
    };

    Storage::set_vesting_schedule(env, schedule.grant_id, &stored);
    Ok(())
}

/// Claim all vested-but-unclaimed tokens for the caller.
/// Returns the amount transferred.
pub fn claim_vested(env: &Env, beneficiary: &Address, grant_id: u64) -> Result<i128, ContractError> {
    beneficiary.require_auth();

    let mut schedule = get_schedule(env, grant_id)?;
    if schedule.revoked {
        return Err(ContractError::InvalidState);
    }
    if schedule.beneficiary != *beneficiary {
        return Err(ContractError::Unauthorized);
    }

    let amount = claimable_amount(env, &schedule);
    if amount <= 0 {
        return Ok(0);
    }

    let token_client = token::Client::new(env, &schedule.token);
    token_client.transfer(&env.current_contract_address(), beneficiary, &amount);

    schedule.claimed_amount = schedule
        .claimed_amount
        .checked_add(amount)
        .ok_or(ContractError::InvalidInput)?;
    Storage::set_vesting_schedule(env, grant_id, &schedule);

    Events::emit_vesting_claimed(env, grant_id, beneficiary.clone(), amount);
    Ok(amount)
}

/// Revoke an unvested schedule. Only callable by grant owner if `is_revocable`.
/// Unvested portion is returned to grant escrow.
pub fn revoke_vesting(env: &Env, owner: &Address, grant_id: u64) -> Result<i128, ContractError> {
    owner.require_auth();

    let mut grant = Storage::get_grant(env, grant_id).ok_or(ContractError::GrantNotFound)?;
    if grant.owner != *owner {
        return Err(ContractError::Unauthorized);
    }

    let mut schedule = get_schedule(env, grant_id)?;
    if !schedule.is_revocable {
        return Err(ContractError::InvalidState);
    }
    if schedule.revoked {
        return Err(ContractError::InvalidState);
    }

    let vested = vested_total(env, &schedule)?;
    let unvested = math::safe_sub(schedule.total_amount, vested)?;

    schedule.revoked = true;
    Storage::set_vesting_schedule(env, grant_id, &schedule);

    grant.escrow_balance = grant
        .escrow_balance
        .checked_add(unvested)
        .ok_or(ContractError::InvalidInput)?;
    Storage::set_grant(env, grant_id, &grant);

    Events::emit_vesting_revoked(env, grant_id, owner.clone(), unvested);
    Ok(unvested)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{Grant, GrantFund, GrantStatus, VestingCliff};
    use soroban_sdk::{testutils::{Address as _, Ledger}, token, Address, Env, String, Vec};

    fn setup_grant(env: &Env, grant_id: u64, owner: &Address, token_addr: &Address, escrow: i128) {
        let grant = Grant {
            id: grant_id,
            owner: owner.clone(),
            title: String::from_str(env, "Grant"),
            description: String::from_str(env, "Desc"),
            token: token_addr.clone(),
            status: GrantStatus::Active,
            total_amount: escrow,
            milestone_amount: escrow,
            reviewers: Vec::new(env),
            total_milestones: 1,
            milestones_paid_out: 0,
            escrow_balance: escrow,
            funders: Vec::new(env),
            reason: None,
            timestamp: env.ledger().timestamp(),
        };
        Storage::set_grant(env, grant_id, &grant);
    }

    fn build_schedule(
        env: &Env,
        grant_id: u64,
        beneficiary: Address,
        token_addr: Address,
        total: i128,
        cliff_ts: u64,
        bps: u32,
    ) -> VestingSchedule {
        let mut cliffs = Vec::new(env);
        cliffs.push_back(VestingCliff {
            unlock_timestamp: cliff_ts,
            unlock_pct_bps: bps,
        });
        VestingSchedule {
            grant_id,
            beneficiary,
            total_amount: total,
            token: token_addr,
            cliffs,
            claimed_amount: 0,
            created_at: 0,
            is_revocable: true,
            revoked: false,
        }
    }

    fn fund_contract(env: &Env, token_addr: &Address, amount: i128) {
        let admin = Address::generate(env);
        let contract = env.current_contract_address();
        let stellar = token::StellarAssetClient::new(env, token_addr);
        stellar.mint(&admin, &amount);
        let client = token::Client::new(env, token_addr);
        client.transfer(&admin, &contract, &amount);
    }

    #[test]
    fn test_claimable_zero_before_cliff() {
        let env = Env::default();
        env.mock_all_auths();
        let owner = Address::generate(&env);
        let beneficiary = Address::generate(&env);
        let token_addr = env.register_stellar_asset_contract_v2(owner.clone()).address();

        setup_grant(&env, 1, &owner, &token_addr, 1_000);
        let schedule = build_schedule(&env, 1, beneficiary, token_addr, 1_000, 1_000, 5_000);
        attach_vesting(&env, &owner, schedule).unwrap();

        env.ledger().set_timestamp(500);
        let stored = get_schedule(&env, 1).unwrap();
        assert_eq!(claimable_amount(&env, &stored), 0);
    }

    #[test]
    fn test_claimable_correct_amount_after_cliff() {
        let env = Env::default();
        env.mock_all_auths();
        let owner = Address::generate(&env);
        let beneficiary = Address::generate(&env);
        let token_addr = env.register_stellar_asset_contract_v2(owner.clone()).address();

        setup_grant(&env, 1, &owner, &token_addr, 10_000);
        let schedule = build_schedule(&env, 1, beneficiary, token_addr, 10_000, 1_000, 2_500);
        attach_vesting(&env, &owner, schedule).unwrap();

        env.ledger().set_timestamp(1_000);
        let stored = get_schedule(&env, 1).unwrap();
        assert_eq!(claimable_amount(&env, &stored), 2_500);
    }

    #[test]
    fn test_double_claim_returns_zero_second_time() {
        let env = Env::default();
        env.mock_all_auths();
        let owner = Address::generate(&env);
        let beneficiary = Address::generate(&env);
        let token_addr = env.register_stellar_asset_contract_v2(owner.clone()).address();
        fund_contract(&env, &token_addr, 10_000);

        setup_grant(&env, 1, &owner, &token_addr, 10_000);
        let schedule = build_schedule(&env, 1, beneficiary.clone(), token_addr, 10_000, 100, 10_000);
        attach_vesting(&env, &owner, schedule).unwrap();

        env.ledger().set_timestamp(100);
        assert_eq!(claim_vested(&env, &beneficiary, 1).unwrap(), 10_000);
        assert_eq!(claim_vested(&env, &beneficiary, 1).unwrap(), 0);
    }

    #[test]
    fn test_revocation_returns_unvested_balance() {
        let env = Env::default();
        env.mock_all_auths();
        let owner = Address::generate(&env);
        let beneficiary = Address::generate(&env);
        let token_addr = env.register_stellar_asset_contract_v2(owner.clone()).address();

        setup_grant(&env, 1, &owner, &token_addr, 5_000);
        let schedule = build_schedule(&env, 1, beneficiary, token_addr, 5_000, 2_000, 4_000);
        attach_vesting(&env, &owner, schedule).unwrap();

        env.ledger().set_timestamp(100);
        let returned = revoke_vesting(&env, &owner, 1).unwrap();
        assert_eq!(returned, 5_000);

        let stored = get_schedule(&env, 1).unwrap();
        assert!(stored.revoked);
        assert_eq!(claimable_amount(&env, &stored), 0);
    }
}
