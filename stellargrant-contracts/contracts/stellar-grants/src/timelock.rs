use soroban_sdk::{Address, Env, String};

use crate::config;
use crate::emergency;
use crate::errors::ContractError;
use crate::events::Events;
use crate::storage::Storage;
use crate::types::{PauseRecord, ProtocolConfig, TimelockAction, TimelockProposal};

fn require_global_admin(env: &Env, admin: &Address) -> Result<(), ContractError> {
    let global_admin = Storage::get_global_admin(env).ok_or(ContractError::Unauthorized)?;
    if global_admin != *admin {
        return Err(ContractError::Unauthorized);
    }
    Ok(())
}

fn resolve_delay_ledgers(env: &Env, delay_ledgers: u32) -> u32 {
    if delay_ledgers > 0 {
        return delay_ledgers;
    }
    config::get_config(env).dispute_window_ledgers
}

/// Propose a time-locked action. Stores proposal in storage. Admin only.
pub fn propose(
    env: &Env,
    admin: &Address,
    action: TimelockAction,
    delay_ledgers: u32,
) -> Result<u32, ContractError> {
    admin.require_auth();
    require_global_admin(env, admin)?;

    let delay = resolve_delay_ledgers(env, delay_ledgers);
    if delay == 0 {
        return Err(ContractError::InvalidInput);
    }

    let proposal_id = Storage::next_timelock_proposal_id(env);
    let proposed_at = env.ledger().timestamp();
    let executable_after = env.ledger().sequence() as u64 + delay as u64;

    let proposal = TimelockProposal {
        id: proposal_id,
        action: action.clone(),
        proposed_by: admin.clone(),
        proposed_at,
        executable_after,
        executed: false,
        cancelled: false,
    };

    Storage::set_proposal(env, proposal_id, &proposal);
    Events::emit_timelock_proposed(
        env,
        proposal_id,
        action,
        admin.clone(),
        executable_after,
    );

    Ok(proposal_id)
}

/// Store config payload for a pending UpdateConfig proposal.
pub fn attach_config_payload(
    env: &Env,
    admin: &Address,
    proposal_id: u32,
    new_config: &ProtocolConfig,
) -> Result<(), ContractError> {
    admin.require_auth();
    require_global_admin(env, admin)?;

    let proposal = Storage::get_proposal(env, proposal_id).ok_or(ContractError::InvalidState)?;
    if proposal.action != TimelockAction::UpdateConfig {
        return Err(ContractError::InvalidInput);
    }
    if proposal.executed || proposal.cancelled {
        return Err(ContractError::InvalidState);
    }

    config::validate_config(new_config)?;
    Storage::set_timelock_proposal_config(env, proposal_id, new_config);
    Ok(())
}

/// Check whether a proposal is ready to execute.
pub fn is_ready(env: &Env, proposal: &TimelockProposal) -> bool {
    !proposal.executed
        && !proposal.cancelled
        && env.ledger().sequence() as u64 >= proposal.executable_after
}

/// Fetch a proposal by id.
pub fn get_proposal(env: &Env, proposal_id: u32) -> Result<TimelockProposal, ContractError> {
    Storage::get_proposal(env, proposal_id).ok_or(ContractError::InvalidState)
}

fn apply_action(env: &Env, proposal: &TimelockProposal) -> Result<(), ContractError> {
    match &proposal.action {
        TimelockAction::UpdateAdmin(new_admin) => {
            Storage::set_global_admin(env, new_admin);
            Ok(())
        }
        TimelockAction::UpdateConfig => {
            let new_config = Storage::get_timelock_proposal_config(env, proposal.id)
                .ok_or(ContractError::InvalidState)?;
            config::validate_config(&new_config)?;
            Storage::set_protocol_config(env, &new_config);
            Ok(())
        }
        TimelockAction::PauseContract => {
            if emergency::is_paused(env) {
                return Err(ContractError::InvalidState);
            }
            Storage::set_is_paused(env, true);
            let reason = String::from_str(env, "timelock");
            let record = PauseRecord {
                paused_by: proposal.proposed_by.clone(),
                paused_at: env.ledger().timestamp(),
                unpaused_at: None,
                reason: reason.clone(),
            };
            Storage::append_pause_record(env, &record);
            Events::emit_contract_paused(env, proposal.proposed_by.clone(), reason);
            Ok(())
        }
        TimelockAction::UnpauseContract => {
            if !emergency::is_paused(env) {
                return Err(ContractError::InvalidState);
            }
            Storage::set_is_paused(env, false);
            Storage::set_latest_pause_unpaused_at(env, env.ledger().timestamp());
            Events::emit_contract_unpaused(env, proposal.proposed_by.clone());
            Ok(())
        }
        TimelockAction::UpdateTreasury(treasury) => {
            Storage::set_treasury(env, treasury);
            Ok(())
        }
    }
}

/// Execute a proposal whose delay window has passed.
pub fn execute(
    env: &Env,
    caller: &Address,
    proposal_id: u32,
) -> Result<TimelockAction, ContractError> {
    let mut proposal = get_proposal(env, proposal_id)?;

    if proposal.executed {
        return Err(ContractError::InvalidState);
    }
    if proposal.cancelled {
        return Err(ContractError::InvalidState);
    }
    if !is_ready(env, &proposal) {
        return Err(ContractError::InvalidState);
    }

    apply_action(env, &proposal)?;

    proposal.executed = true;
    Storage::set_proposal(env, proposal_id, &proposal);
    Events::emit_timelock_executed(
        env,
        proposal_id,
        proposal.action.clone(),
        caller.clone(),
    );

    Ok(proposal.action)
}

/// Cancel a pending proposal. Admin only.
pub fn cancel(env: &Env, admin: &Address, proposal_id: u32) -> Result<(), ContractError> {
    admin.require_auth();
    require_global_admin(env, admin)?;

    let mut proposal = get_proposal(env, proposal_id)?;
    if proposal.executed {
        return Err(ContractError::InvalidState);
    }
    if proposal.cancelled {
        return Err(ContractError::InvalidState);
    }

    proposal.cancelled = true;
    Storage::set_proposal(env, proposal_id, &proposal);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use soroban_sdk::testutils::{Address as _, Ledger};

    fn setup_admin(env: &Env) -> Address {
        let admin = Address::generate(env);
        Storage::set_global_admin(env, &admin);
        admin
    }

    #[test]
    fn test_execute_fails_before_delay() {
        let env = Env::default();
        env.mock_all_auths();
        let admin = setup_admin(&env);
        let new_admin = Address::generate(&env);
        let caller = Address::generate(&env);

        let delay = 100u32;
        let proposal_id = propose(
            &env,
            &admin,
            TimelockAction::UpdateAdmin(new_admin.clone()),
            delay,
        )
        .unwrap();

        assert_eq!(
            execute(&env, &caller, proposal_id),
            Err(ContractError::InvalidState)
        );
        assert_ne!(Storage::get_global_admin(&env), Some(new_admin));
    }

    #[test]
    fn test_execute_succeeds_after_delay() {
        let env = Env::default();
        env.mock_all_auths();
        let admin = setup_admin(&env);
        let new_admin = Address::generate(&env);
        let caller = Address::generate(&env);

        let delay = 100u32;
        let proposal_id = propose(
            &env,
            &admin,
            TimelockAction::UpdateAdmin(new_admin.clone()),
            delay,
        )
        .unwrap();

        env.ledger()
            .set_sequence(env.ledger().sequence() + delay + 1);

        let action = execute(&env, &caller, proposal_id).unwrap();
        assert_eq!(action, TimelockAction::UpdateAdmin(new_admin.clone()));
        assert_eq!(Storage::get_global_admin(&env), Some(new_admin));

        let stored = get_proposal(&env, proposal_id).unwrap();
        assert!(stored.executed);
    }

    #[test]
    fn test_cancelled_proposal_cannot_execute() {
        let env = Env::default();
        env.mock_all_auths();
        let admin = setup_admin(&env);
        let new_admin = Address::generate(&env);
        let caller = Address::generate(&env);

        let delay = 10u32;
        let proposal_id = propose(
            &env,
            &admin,
            TimelockAction::UpdateAdmin(new_admin),
            delay,
        )
        .unwrap();

        cancel(&env, &admin, proposal_id).unwrap();
        env.ledger()
            .set_sequence(env.ledger().sequence() + delay + 1);

        assert_eq!(
            execute(&env, &caller, proposal_id),
            Err(ContractError::InvalidState)
        );
    }

    #[test]
    fn test_execute_cannot_run_twice() {
        let env = Env::default();
        env.mock_all_auths();
        let admin = setup_admin(&env);
        let new_admin = Address::generate(&env);
        let caller = Address::generate(&env);

        let delay = 5u32;
        let proposal_id = propose(
            &env,
            &admin,
            TimelockAction::UpdateAdmin(new_admin),
            delay,
        )
        .unwrap();

        env.ledger()
            .set_sequence(env.ledger().sequence() + delay + 1);
        execute(&env, &caller, proposal_id).unwrap();

        assert_eq!(
            execute(&env, &caller, proposal_id),
            Err(ContractError::InvalidState)
        );
    }
}
