//! Integration-style tests for the ZK eligibility verifier scaffolding.
//!
//! Expand this module when a circuit, VK layout, and proof byte format exist.
//! See `INTERFACE.md` in this crate for the expected end-to-end pipeline.

use soroban_sdk::{
    contract, contractimpl,
    testutils::{Address as _, Events, Ledger},
    Address, Bytes, Env, IntoVal, Symbol, Vec,
};
use zk_eligibility_verifier::{
    verify_eligibility_proof, PlaceholderZkProofVerifier, RUST_INTERFACE_VERSION, ZKProofVerifier,
};

// ============================================================================
// Mock zk-eligibility oracle used by the contract-level integration tests
// ============================================================================

#[contract]
pub struct MockEligibilityOracle;

#[contractimpl]
impl MockEligibilityOracle {
    pub fn is_eligible(_env: Env, _subject: Address) -> bool {
        true
    }
}

#[contract]
pub struct RejectingEligibilityOracle;

#[contractimpl]
impl RejectingEligibilityOracle {
    pub fn is_eligible(_env: Env, _subject: Address) -> bool {
        false
    }
}

#[contract]
pub struct NonBoolEligibilityOracle;

#[contractimpl]
impl NonBoolEligibilityOracle {
    pub fn is_eligible(_env: Env, _subject: Address) -> u32 {
        1
    }
}

/// Minimum delay enforced between proposing and applying an oracle change.
const ORACLE_DELAY_SECS: u64 = 48 * 60 * 60;

fn deploy_verifier<'a>(
    env: &'a Env,
    admin: &Address,
    oracle: &Address,
) -> zk_eligibility_verifier::ZkEligibilityVerifierClient<'a> {
    let verifier_id = env.register(zk_eligibility_verifier::ZkEligibilityVerifier, ());
    let client = zk_eligibility_verifier::ZkEligibilityVerifierClient::new(env, &verifier_id);
    client.initialize(admin, oracle);
    client
}

fn oracle_set_events(env: &Env) -> Vec<(Address, soroban_sdk::Vec<soroban_sdk::Val>)> {
    let mut matching = Vec::new(env);
    for (contract, topics, _data) in env.events().all().iter() {
        if topics.len() == 2 {
            let first: Symbol = topics.get(0).unwrap().into_val(env);
            let second: Symbol = topics.get(1).unwrap().into_val(env);
            if first == Symbol::new(env, "zkv") && second == Symbol::new(env, "oracle_set") {
                matching.push_back((contract, topics));
            }
        }
    }
    matching
}

#[test]
fn oracle_change_emits_event_and_delegates_after_delay() {
    let env = Env::default();
    env.mock_all_auths();

    let admin = Address::generate(&env);
    let old_oracle_id = env.register(MockEligibilityOracle, ());
    let new_oracle_id = env.register(RejectingEligibilityOracle, ());
    let client = deploy_verifier(&env, &admin, &old_oracle_id);

    let subject = Address::generate(&env);
    assert!(client.check_eligibility(&subject));

    client.propose_zk_eligibility_contract(&new_oracle_id);

    // Not applied yet: still delegating to the old oracle.
    assert!(client.check_eligibility(&subject));

    env.ledger().with_mut(|l| {
        l.timestamp += ORACLE_DELAY_SECS + 1;
    });
    client.apply_zk_eligibility_contract();

    // Now delegating to the new (rejecting) oracle.
    assert!(!client.check_eligibility(&subject));

    let events = oracle_set_events(&env);
    assert!(!events.is_empty(), "oracle_set event must be emitted");
}

#[test]
fn oracle_change_cannot_apply_before_delay() {
    let env = Env::default();
    env.mock_all_auths();

    let admin = Address::generate(&env);
    let old_oracle_id = env.register(MockEligibilityOracle, ());
    let new_oracle_id = env.register(RejectingEligibilityOracle, ());
    let client = deploy_verifier(&env, &admin, &old_oracle_id);

    client.propose_zk_eligibility_contract(&new_oracle_id);

    env.ledger().with_mut(|l| {
        l.timestamp += ORACLE_DELAY_SECS - 1;
    });
    let result = client.try_apply_zk_eligibility_contract();
    assert!(result.is_err(), "apply must fail before the delay elapses");

    // Oracle is unchanged.
    let subject = Address::generate(&env);
    assert!(client.check_eligibility(&subject));
}

#[test]
fn oracle_change_rejects_non_contract_target() {
    let env = Env::default();
    env.mock_all_auths();

    let admin = Address::generate(&env);
    let old_oracle_id = env.register(MockEligibilityOracle, ());
    let client = deploy_verifier(&env, &admin, &old_oracle_id);

    // A plain account address is not a contract and must be rejected.
    let wallet = Address::generate(&env);
    let result = client.try_propose_zk_eligibility_contract(&wallet);
    assert!(result.is_err(), "non-contract target must be rejected");
}

#[test]
fn oracle_change_rejects_non_bool_interface() {
    let env = Env::default();
    env.mock_all_auths();

    let admin = Address::generate(&env);
    let old_oracle_id = env.register(MockEligibilityOracle, ());
    let bad_oracle_id = env.register(NonBoolEligibilityOracle, ());
    let client = deploy_verifier(&env, &admin, &old_oracle_id);

    let result = client.try_propose_zk_eligibility_contract(&bad_oracle_id);
    assert!(
        result.is_err(),
        "target whose is_eligible does not return bool must be rejected"
    );
}

#[test]
fn admin_rotation_two_step_with_cancel() {
    let env = Env::default();
    env.mock_all_auths();

    let admin = Address::generate(&env);
    let new_admin = Address::generate(&env);
    let oracle_id = env.register(MockEligibilityOracle, ());
    let client = deploy_verifier(&env, &admin, &oracle_id);

    // Propose then cancel: admin stays unchanged.
    client.propose_admin(&new_admin);
    client.cancel_admin_proposal();
    assert!(client.try_accept_admin().is_err());

    // Propose then accept: admin rotates.
    client.propose_admin(&new_admin);
    client.accept_admin();

    // Old admin can no longer propose.
    let another = Address::generate(&env);
    assert!(client.try_propose_admin(&another).is_err());

    // New admin can propose.
    client.propose_admin(&another);
    client.cancel_admin_proposal();
}

#[test]
fn rust_interface_version_is_documented_stub() {
    assert!(
        RUST_INTERFACE_VERSION.contains("stub"),
        "bump RUST_INTERFACE_VERSION when the trait API or encoding contract changes"
    );
}

#[test]
fn placeholder_verifier_returns_false_for_empty_proof() {
    let env = Env::default();
    let patient = Address::generate(&env);
    let proof = Bytes::new(&env);
    let public_inputs = Vec::new(&env);

    let verifier = PlaceholderZkProofVerifier;
    assert!(
        !verifier.verify_eligibility_proof(patient.clone(), proof.clone(), public_inputs.clone()),
        "placeholder must reject until real crypto is implemented"
    );
    assert!(
        !verify_eligibility_proof(&verifier, patient, proof, public_inputs),
        "free function must match PlaceholderZkProofVerifier"
    );
}

#[test]
fn placeholder_verifier_returns_false_with_nonempty_inputs() {
    let env = Env::default();
    let patient = Address::generate(&env);
    let proof = Bytes::from_slice(&env, &[0xde, 0xad, 0xbe, 0xef]);
    let mut public_inputs = Vec::new(&env);
    public_inputs.push_back(Bytes::from_slice(&env, &[1, 2, 3]));

    let verifier = PlaceholderZkProofVerifier;
    assert!(!verifier.verify_eligibility_proof(patient, proof, public_inputs));
}

// ============================================================================
// Skeleton — enable when ZK artifacts and test vectors are available in CI
// ============================================================================
//
// #[test]
// fn valid_proof_accepts_eligibility() {
//     let env = Env::default();
//     let patient = Address::generate(&env);
//     let (proof, public_inputs) = load_fixture(&env, "fixtures/eligibility_ok_v1.bin");
//     let verifier = ProductionVerifier::from_env(&env, VK_ID_V1);
//     assert!(verify_eligibility_proof(&verifier, patient, proof, public_inputs));
// }
//
// #[test]
// fn tampered_public_input_rejects() {
//     let env = Env::default();
//     let patient = Address::generate(&env);
//     let (mut proof, mut public_inputs) = load_fixture(&env, "fixtures/eligibility_ok_v1.bin");
//     flip_last_byte_of_first_public_input(&mut public_inputs);
//     let verifier = ProductionVerifier::from_env(&env, VK_ID_V1);
//     assert!(!verify_eligibility_proof(&verifier, patient, proof, public_inputs));
// }
//
// #[test]
// fn wrong_patient_binding_rejects() {
//     let env = Env::default();
//     let patient_a = Address::generate(&env);
//     let patient_b = Address::generate(&env);
//     let (proof, public_inputs) = load_fixture_for_patient(&env, patient_a, "...");
//     let verifier = ProductionVerifier::from_env(&env, VK_ID_V1);
//     assert!(!verify_eligibility_proof(&verifier, patient_b, proof, public_inputs));
// }
//
// #[test]
// #[ignore = "requires prover daemon + circuit release artifact"]
// fn soroban_contract_end_to_end() {
//     // deploy wrapper contract that stores VK hash and calls ZKProofVerifier impl
// }
