#![no_std]

//! # ZK Eligibility Verifier Contract
//!
//! Cross-contract wrapper for zero-knowledge proof eligibility verification.
//! Acts as a pass-through to `zk-eligibility` contract for eligibility checks.
//!
//! This wrapper allows other contracts to uniformly delegate eligibility verification
//! and can be extended with caching/TTL logic in future versions (see issue #818).
//! Currently, verification results are cached by the underlying `zk-eligibility`
//! contract, which stores them with TTL enforcement (see `zk_eligibility::is_eligible`).

pub mod interface;

use soroban_sdk::{
    contract, contractclient, contracterror, contractimpl, contracttype, symbol_short, Address, Env,
};

pub use interface::{
    verify_eligibility_proof, PlaceholderZkProofVerifier, PublicInputs, RUST_INTERFACE_VERSION,
    ZKProofVerifier,
};

/// Number of public inputs the eligibility circuit expects, in order:
/// `[subject_hash, nullifier, contract_address_hash, network_passphrase_hash]`.
pub const PUBLIC_INPUT_COUNT: u32 = 4;

/// Minimum delay between proposing a new zk-eligibility oracle and applying it.
/// 48 hours, in seconds.
pub const ORACLE_CHANGE_DELAY: u64 = 48 * 60 * 60;

/// Minimal client for the `zk-eligibility` contract.
///
/// Declared locally (instead of depending on the full `zk-eligibility` contract
/// crate) so the verifier only references the single method it needs. Depending
/// on the contract crate caused both crates' `#[contractimpl]` blocks to emit an
/// `initialize` export symbol, which clashed when linking the WASM and left the
/// verifier's own `initialize` unexported while leaking zk-eligibility's full
/// API onto the verifier's storage (#990).
#[contractclient(name = "ZkEligibilityClient")]
pub trait ZkEligibilityInterface {
    fn is_eligible(env: Env, subject: Address) -> bool;

    /// Submit a proof bound to `subject` and a circuit-level `nullifier`.
    ///
    /// The underlying contract must:
    /// - require `subject.require_auth()`,
    /// - check `public_inputs[0] == H(subject)`,
    /// - check `public_inputs[1] == nullifier` and reject a reused nullifier,
    /// - check the domain-binding inputs against its own address / network.
    fn verify_eligibility(
        env: Env,
        subject: Address,
        public_inputs: PublicInputs,
        nullifier: soroban_sdk::BytesN<32>,
        proof: soroban_sdk::Bytes,
    ) -> bool;
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum DataKey {
    Admin,
    ZkEligibilityContract,
    PendingZkEligibilityContract,
    PendingZkEligibilityActivation,
    PendingAdmin,
}

#[contracterror]
#[derive(Copy, Clone, Debug, Eq, PartialEq, PartialOrd, Ord)]
#[repr(u32)]
pub enum Error {
    NotInitialized = 2,
    Unauthorized = 3,
    NoPendingChange = 4,
    DelayNotElapsed = 5,
    InvalidTarget = 6,
    NoPendingAdmin = 7,
}

#[contract]
pub struct ZkEligibilityVerifier;

#[contractimpl]
impl ZkEligibilityVerifier {
    /// Propose transferring admin to `new_admin`. The new admin must call `accept_admin` within 24 hours.
    pub fn propose_admin(env: Env, admin: Address, new_admin: Address) -> Result<(), shared::admin::AdminRotationError> {
        shared::admin::propose(&env, env.storage().persistent().get(&DataKey::Admin), &admin, &new_admin)
    }

    /// Accept a pending admin rotation. Caller must be the address named by `propose_admin`.
    pub fn accept_admin(env: Env, new_admin: Address) -> Result<(), shared::admin::AdminRotationError> {
        shared::admin::accept(&env, &new_admin)?;
        env.storage().persistent().set(&DataKey::Admin, &new_admin);
        Ok(())
    }

    /// Cancel a pending admin rotation. Only the current admin may cancel.
    pub fn cancel_admin(env: Env, admin: Address) -> Result<(), shared::admin::AdminRotationError> {
        shared::admin::cancel(&env, env.storage().persistent().get(&DataKey::Admin), &admin)
    }

    /// Runs atomically as part of contract creation, so the deployer binds the
    /// admin and verifier addresses and no front-running `initialize` call is possible.
    pub fn __constructor(
        env: Env,
        admin: Address,
        zk_eligibility_contract: Address,
    ) {
        ttl_config::extend_instance_ttl(&env);
        env.storage().persistent().set(&DataKey::Admin, &admin);
        ttl_config::extend_critical_ttl(&env, &DataKey::Admin);
        env.storage()
            .persistent()
            .set(&DataKey::ZkEligibilityContract, &zk_eligibility_contract);
        ttl_config::extend_critical_ttl(&env, &DataKey::ZkEligibilityContract);
    }

    /// Submit a proof for `subject`, forwarding the circuit public inputs
    /// (subject hash, nullifier, domain binding) to the zk-eligibility contract.
    ///
    /// The caller must supply the full `public_inputs` bundle so the underlying
    /// contract can verify the subject binding and the circuit-level nullifier.
    /// Returns `true` only if the underlying contract accepts the proof.
    pub fn verify_eligibility(
        env: Env,
        subject: Address,
        public_inputs: PublicInputs,
        nullifier: soroban_sdk::BytesN<32>,
        proof: soroban_sdk::Bytes,
    ) -> bool {
        let zk_contract: Address = match env
            .storage()
            .persistent()
            .get(&DataKey::ZkEligibilityContract)
        {
            Some(addr) => {
                ttl_config::extend_critical_ttl(&env, &DataKey::ZkEligibilityContract);
                addr
            }
            None => return false, // Not initialized; cannot verify
        };
        // Fail closed: any error from the target (missing, archived, trapping,
        // interface-incompatible, or proof rejected) answers "not verified".
        let client = ZkEligibilityClient::new(&env, &zk_contract);
        match client.try_verify_eligibility(&subject, &public_inputs, &nullifier, &proof) {
            Ok(Ok(verified)) => verified,
            _ => false,
        }
    }

    /// Check eligibility by delegating to the configured zk-eligibility contract.
    pub fn check_eligibility(env: Env, subject: Address) -> bool {
        ttl_config::extend_instance_ttl(&env);
        let zk_contract: Address = match env
            .storage()
            .persistent()
            .get(&DataKey::ZkEligibilityContract)
        {
            Some(addr) => {
                ttl_config::extend_critical_ttl(&env, &DataKey::ZkEligibilityContract);
                addr
            }
            None => return false, // Not initialized; cannot verify
        };
        // Fail closed: a missing, archived, trapping or interface-incompatible
        // target must answer "not eligible" instead of aborting the caller (#951).
        let client = ZkEligibilityClient::new(&env, &zk_contract);
        match client.try_is_eligible(&subject) {
            Ok(Ok(eligible)) => eligible,
            _ => false,
        }
    }

    /// Propose a new zk-eligibility contract address. Admin only.
    ///
    /// The change does not take effect immediately: it is recorded together with
    /// an activation timestamp (`now + ORACLE_CHANGE_DELAY`) and must be applied
    /// via `apply_zk_eligibility_contract` once the delay has elapsed.
    pub fn propose_zk_eligibility_contract(
        env: Env,
        admin: Address,
        zk_eligibility_contract: Address,
    ) -> Result<(), Error> {
        ttl_config::extend_instance_ttl(&env);
        admin.require_auth();
        let stored_admin: Address = env
            .storage()
            .persistent()
            .get(&DataKey::Admin)
            .ok_or(Error::NotInitialized)?;
        ttl_config::extend_critical_ttl(&env, &DataKey::Admin);
        if admin != stored_admin {
            return Err(Error::Unauthorized);
        }
        let old: Address = env
            .storage()
            .persistent()
            .get(&DataKey::ZkEligibilityContract)
            .ok_or(Error::NotInitialized)?;
        let activation = env.ledger().timestamp() + ORACLE_CHANGE_DELAY;
        env.storage()
            .persistent()
            .set(&DataKey::PendingZkEligibilityContract, &zk_eligibility_contract);
        env.storage()
            .persistent()
            .set(&DataKey::PendingZkEligibilityActivation, &activation);
        env.events().publish(
            (symbol_short!("zkv"), symbol_short!("oracle_proposed")),
            (old, zk_eligibility_contract, activation),
        );
        Ok(())
    }

    /// Apply a previously proposed zk-eligibility contract address. Admin only.
    ///
    /// Rejects the change if no proposal exists, if the delay has not elapsed,
    /// or if the target does not answer `is_eligible` with a `bool`.
    pub fn apply_zk_eligibility_contract(env: Env, admin: Address) -> Result<(), Error> {
        ttl_config::extend_instance_ttl(&env);
        admin.require_auth();
        let stored_admin: Address = env
            .storage()
            .persistent()
            .get(&DataKey::Admin)
            .ok_or(Error::NotInitialized)?;
        if admin != stored_admin {
            return Err(Error::Unauthorized);
        }
        let pending: Address = env
            .storage()
            .persistent()
            .get(&DataKey::PendingZkEligibilityContract)
            .ok_or(Error::NoPendingChange)?;
        let activation: u64 = env
            .storage()
            .persistent()
            .get(&DataKey::PendingZkEligibilityActivation)
            .ok_or(Error::NoPendingChange)?;
        if env.ledger().timestamp() < activation {
            return Err(Error::DelayNotElapsed);
        }
        // Probe the target with a fixed address; reject if the call traps or
        // does not return a bool (e.g. a wallet or unrelated contract).
        let probe = env.current_contract_address();
        let client = ZkEligibilityClient::new(&env, &pending);
        match client.try_is_eligible(&probe) {
            Ok(Ok(_)) => {}
            _ => return Err(Error::InvalidTarget),
        }
        let old: Address = env
            .storage()
            .persistent()
            .get(&DataKey::ZkEligibilityContract)
            .ok_or(Error::NotInitialized)?;
        env.storage()
            .persistent()
            .set(&DataKey::ZkEligibilityContract, &pending);
        env.storage()
            .persistent()
            .remove(&DataKey::PendingZkEligibilityContract);
        env.storage()
            .persistent()
            .remove(&DataKey::PendingZkEligibilityActivation);
        env.events().publish(
            (symbol_short!("zkv"), symbol_short!("oracle_set")),
            (old, pending),
        );
        Ok(())
    }

    /// Cancel a pending zk-eligibility contract change. Admin only.
    pub fn cancel_zk_eligibility_contract_change(env: Env, admin: Address) -> Result<(), Error> {
        ttl_config::extend_instance_ttl(&env);
        admin.require_auth();
        let stored_admin: Address = env
            .storage()
            .persistent()
            .get(&DataKey::Admin)
            .ok_or(Error::NotInitialized)?;
        if admin != stored_admin {
            return Err(Error::Unauthorized);
        }
        if !env
            .storage()
            .persistent()
            .has(&DataKey::PendingZkEligibilityContract)
        {
            return Err(Error::NoPendingChange);
        }
        env.storage()
            .persistent()
            .remove(&DataKey::PendingZkEligibilityContract);
        env.storage()
            .persistent()
            .remove(&DataKey::PendingZkEligibilityActivation);
        env.events().publish(
            (symbol_short!("zkv"), symbol_short!("oracle_cancelled")),
            (),
        );
        Ok(())
    }

    /// Propose a new admin. Admin only. The new admin must call `accept_admin`.
    pub fn propose_admin(env: Env, admin: Address, new_admin: Address) -> Result<(), Error> {
        ttl_config::extend_instance_ttl(&env);
        admin.require_auth();
        let stored_admin: Address = env
            .storage()
            .persistent()
            .get(&DataKey::Admin)
            .ok_or(Error::NotInitialized)?;
        if admin != stored_admin {
            return Err(Error::Unauthorized);
        }
        env.storage()
            .persistent()
            .set(&DataKey::PendingAdmin, &new_admin);
        env.events().publish(
            (symbol_short!("zkv"), symbol_short!("admin_proposed")),
            (stored_admin, new_admin),
        );
        Ok(())
    }

    /// Accept a pending admin proposal. Must be called by the proposed admin.
    pub fn accept_admin(env: Env, new_admin: Address) -> Result<(), Error> {
        ttl_config::extend_instance_ttl(&env);
        new_admin.require_auth();
        let pending: Address = env
            .storage()
            .persistent()
            .get(&DataKey::PendingAdmin)
            .ok_or(Error::NoPendingAdmin)?;
        if new_admin != pending {
            return Err(Error::Unauthorized);
        }
        let old: Address = env
            .storage()
            .persistent()
            .get(&DataKey::Admin)
            .ok_or(Error::NotInitialized)?;
        env.storage().persistent().set(&DataKey::Admin, &new_admin);
        env.storage().persistent().remove(&DataKey::PendingAdmin);
        env.events().publish(
            (symbol_short!("zkv"), symbol_short!("admin_set")),
            (old, new_admin),
        );
        Ok(())
    }

    /// Cancel a pending admin proposal. Admin only.
    pub fn cancel_admin_proposal(env: Env, admin: Address) -> Result<(), Error> {
        ttl_config::extend_instance_ttl(&env);
        admin.require_auth();
        let stored_admin: Address = env
            .storage()
            .persistent()
            .get(&DataKey::Admin)
            .ok_or(Error::NotInitialized)?;
        if admin != stored_admin {
            return Err(Error::Unauthorized);
        }
        if !env.storage().persistent().has(&DataKey::PendingAdmin) {
            return Err(Error::NoPendingAdmin);
        }
        env.storage().persistent().remove(&DataKey::PendingAdmin);
        env.events().publish(
            (symbol_short!("zkv"), symbol_short!("admin_cancelled")),
            (),
        );
        Ok(())
    }
}

#[cfg(test)]
mod test;
