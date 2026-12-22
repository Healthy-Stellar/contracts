#![cfg(test)]

use super::*;
use soroban_sdk::testutils::{Address as _, Ledger as _};

#[contract]
pub struct MockZkEligibility;

#[contractimpl]
impl MockZkEligibility {
    pub fn is_eligible(_env: Env, _subject: Address) -> bool {
        true
    }
}

fn setup() -> (Env, ZkEligibilityVerifierClient<'static>, Address, Address) {
    let env = Env::default();
    env.mock_all_auths();
    let admin = Address::generate(&env);
    let zk_contract = env.register(MockZkEligibility, ());
    let contract_id = env.register(ZkEligibilityVerifier, (&admin, &zk_contract));
    let client = ZkEligibilityVerifierClient::new(&env, &contract_id);
    (env, client, admin, zk_contract)
}

#[test]
fn test_constructor_stores_admin_and_zk_contract() {
    let (env, client, admin, zk_contract) = setup();

    env.as_contract(&client.address, || {
        let stored_admin: Address = env
            .storage()
            .persistent()
            .get(&DataKey::Admin)
            .unwrap();
        let stored_zk: Address = env
            .storage()
            .persistent()
            .get(&DataKey::ZkEligibilityContract)
            .unwrap();

        assert_eq!(stored_admin, admin);
        assert_eq!(stored_zk, zk_contract);
    });
}

#[test]
fn test_propose_zk_eligibility_contract_stores_pending_and_emits_event() {
    let (env, client, admin, _zk_contract) = setup();
    let new_zk_contract = env.register(MockZkEligibility, ());

    client.propose_zk_eligibility_contract(&admin, &new_zk_contract);

    env.as_contract(&client.address, || {
        let pending: Address = env
            .storage()
            .persistent()
            .get(&DataKey::PendingZkEligibilityContract)
            .unwrap();
        assert_eq!(pending, new_zk_contract);
        let activation: u64 = env
            .storage()
            .persistent()
            .get(&DataKey::PendingZkEligibilityActivation)
            .unwrap();
        assert!(activation > env.ledger().timestamp());
    });

    let events = env.events().all();
    assert!(events.iter().any(|(_, topics, _)| {
        topics.len() == 2
            && topics.get(0) == Some(soroban_sdk::Symbol::new(&env, "zkv").into_val(&env))
            && topics.get(1) == Some(soroban_sdk::Symbol::new(&env, "oracle_proposed").into_val(&env))
    }));
}

#[test]
fn test_apply_zk_eligibility_contract_before_delay_rejected() {
    let (env, client, admin, _zk_contract) = setup();
    let new_zk_contract = env.register(MockZkEligibility, ());

    client.propose_zk_eligibility_contract(&admin, &new_zk_contract);

    let result = client.try_apply_zk_eligibility_contract(&admin);
    assert_eq!(result, Err(Ok(Error::DelayNotElapsed)));
}

#[test]
fn test_apply_zk_eligibility_contract_after_delay_success_and_emits_event() {
    let (env, client, admin, old_zk_contract) = setup();
    let new_zk_contract = env.register(MockZkEligibility, ());

    client.propose_zk_eligibility_contract(&admin, &new_zk_contract);

    env.ledger().with_mut(|li| {
        li.timestamp += 48 * 60 * 60 + 1;
    });

    client.apply_zk_eligibility_contract(&admin);

    env.as_contract(&client.address, || {
        let stored_zk: Address = env
            .storage()
            .persistent()
            .get(&DataKey::ZkEligibilityContract)
            .unwrap();
        assert_eq!(stored_zk, new_zk_contract);
        assert!(env
            .storage()
            .persistent()
            .get::<_, Address>(&DataKey::PendingZkEligibilityContract)
            .is_none());
    });

    let events = env.events().all();
    assert!(events.iter().any(|(_, topics, data)| {
        topics.len() == 2
            && topics.get(0) == Some(soroban_sdk::Symbol::new(&env, "zkv").into_val(&env))
            && topics.get(1) == Some(soroban_sdk::Symbol::new(&env, "oracle_set").into_val(&env))
            && data == (old_zk_contract.clone(), new_zk_contract.clone()).into_val(&env)
    }));
}

#[test]
fn test_apply_zk_eligibility_contract_non_contract_target_rejected() {
    let (env, client, admin, _zk_contract) = setup();
    let non_contract = Address::generate(&env);

    client.propose_zk_eligibility_contract(&admin, &non_contract);

    env.ledger().with_mut(|li| {
        li.timestamp += 48 * 60 * 60 + 1;
    });

    let result = client.try_apply_zk_eligibility_contract(&admin);
    assert_eq!(result, Err(Ok(Error::InvalidTarget)));
}

#[test]
fn test_cancel_zk_eligibility_contract_clears_pending() {
    let (env, client, admin, _zk_contract) = setup();
    let new_zk_contract = env.register(MockZkEligibility, ());

    client.propose_zk_eligibility_contract(&admin, &new_zk_contract);
    client.cancel_zk_eligibility_contract(&admin);

    env.as_contract(&client.address, || {
        assert!(env
            .storage()
            .persistent()
            .get::<_, Address>(&DataKey::PendingZkEligibilityContract)
            .is_none());
    });
}

#[test]
fn test_zk_eligibility_contract_non_admin_rejected() {
    let (env, client, _admin, _zk_contract) = setup();
    let non_admin = Address::generate(&env);
    let new_zk_contract = env.register(MockZkEligibility, ());

    let result = client.try_propose_zk_eligibility_contract(&non_admin, &new_zk_contract);
    assert_eq!(result, Err(Ok(Error::Unauthorized)));

    let result = client.try_apply_zk_eligibility_contract(&non_admin);
    assert_eq!(result, Err(Ok(Error::Unauthorized)));

    let result = client.try_cancel_zk_eligibility_contract(&non_admin);
    assert_eq!(result, Err(Ok(Error::Unauthorized)));
}

#[test]
fn test_admin_rotation_two_step() {
    let (env, client, admin, _zk_contract) = setup();
    let new_admin = Address::generate(&env);

    client.propose_admin(&admin, &new_admin);
    client.accept_admin(&new_admin);

    env.as_contract(&client.address, || {
        let stored_admin: Address = env
            .storage()
            .persistent()
            .get(&DataKey::Admin)
            .unwrap();
        assert_eq!(stored_admin, new_admin);
    });
}

#[test]
fn test_admin_rotation_cancel_clears_proposal() {
    let (env, client, admin, _zk_contract) = setup();
    let new_admin = Address::generate(&env);

    client.propose_admin(&admin, &new_admin);
    client.cancel_admin_proposal(&admin);

    env.as_contract(&client.address, || {
        assert!(env
            .storage()
            .persistent()
            .get::<_, Address>(&DataKey::PendingAdmin)
            .is_none());
    });
}

#[test]
fn test_accept_admin_by_non_proposed_address_rejected() {
    let (env, client, admin, _zk_contract) = setup();
    let new_admin = Address::generate(&env);
    let other = Address::generate(&env);

    client.propose_admin(&admin, &new_admin);

    let result = client.try_accept_admin(&other);
    assert_eq!(result, Err(Ok(Error::Unauthorized)));
}
