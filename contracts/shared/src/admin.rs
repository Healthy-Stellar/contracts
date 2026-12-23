//! Two-step admin rotation for single-admin contracts.
//!
//! Flow:
//! 1. The current admin calls [`propose`] with the new admin's address.
//! 2. The proposed admin calls [`accept`] within [`ROTATION_WINDOW_SECS`].
//!    The contract then stores the new admin in its own admin slot.
//! 3. The current admin may call [`cancel`] at any time while a proposal is pending.
//!
//! An expired proposal does not block a new [`propose`]; it is overwritten.
//!
//! Pending state lives in instance storage under fixed symbol keys. Those keys
//! are not variants of any contract's `DataKey`, so they cannot collide with it.
//! The helpers never write the admin slot themselves: each contract stores the
//! new admin after [`accept`] returns `Ok`, within the same invocation.

use soroban_sdk::{contracterror, contractevent, symbol_short, Address, Env};

/// Time the proposed admin has to accept a rotation (24 hours, matching governance-voting).
pub const ROTATION_WINDOW_SECS: u64 = 86_400;

#[contracterror]
#[derive(Copy, Clone, Debug, Eq, PartialEq, PartialOrd, Ord)]
#[repr(u32)]
pub enum AdminRotationError {
    /// No admin has been stored by the contract.
    NotInitialized = 1,
    /// Caller is not the stored admin.
    Unauthorized = 2,
    /// A non-expired rotation is already pending.
    RotationPending = 3,
    /// No rotation is pending.
    NoRotationPending = 4,
    /// The pending rotation was not accepted within the window.
    RotationExpired = 5,
    /// Caller is not the address named in the pending rotation.
    NotPendingAdmin = 6,
}

#[contractevent]
pub struct AdminRotationProposed {
    pub proposer: Address,
    pub new_admin: Address,
    pub expiry: u64,
}

#[contractevent]
pub struct AdminRotationAccepted {
    pub new_admin: Address,
}

#[contractevent]
pub struct AdminRotationCancelled {
    pub cancelled_by: Address,
}

fn check_admin(stored: Option<Address>, caller: &Address) -> Result<(), AdminRotationError> {
    let stored = stored.ok_or(AdminRotationError::NotInitialized)?;
    if *caller != stored {
        return Err(AdminRotationError::Unauthorized);
    }
    Ok(())
}

/// Record `new_admin` as the pending admin. `stored` is the contract's current admin.
pub fn propose(
    env: &Env,
    stored: Option<Address>,
    caller: &Address,
    new_admin: &Address,
) -> Result<(), AdminRotationError> {
    caller.require_auth();
    check_admin(stored, caller)?;

    let instance = env.storage().instance();
    let now = env.ledger().timestamp();
    if instance.has(&symbol_short!("pend_adm")) {
        let expiry: u64 = instance.get(&symbol_short!("adm_exp")).unwrap_or(0);
        if now <= expiry {
            return Err(AdminRotationError::RotationPending);
        }
    }

    let expiry = now + ROTATION_WINDOW_SECS;
    instance.set(&symbol_short!("pend_adm"), new_admin);
    instance.set(&symbol_short!("adm_exp"), &expiry);
    AdminRotationProposed {
        proposer: caller.clone(),
        new_admin: new_admin.clone(),
        expiry,
    }
    .publish(env);
    Ok(())
}

/// Confirm a pending rotation as `new_admin`. The caller must store `new_admin` as admin on `Ok`.
pub fn accept(env: &Env, new_admin: &Address) -> Result<(), AdminRotationError> {
    new_admin.require_auth();

    let instance = env.storage().instance();
    let pending: Address = instance
        .get(&symbol_short!("pend_adm"))
        .ok_or(AdminRotationError::NoRotationPending)?;
    if *new_admin != pending {
        return Err(AdminRotationError::NotPendingAdmin);
    }
    let expiry: u64 = instance.get(&symbol_short!("adm_exp")).unwrap_or(0);
    if env.ledger().timestamp() > expiry {
        return Err(AdminRotationError::RotationExpired);
    }

    instance.remove(&symbol_short!("pend_adm"));
    instance.remove(&symbol_short!("adm_exp"));
    AdminRotationAccepted {
        new_admin: new_admin.clone(),
    }
    .publish(env);
    Ok(())
}

/// Clear a pending rotation. Only the current admin may cancel.
pub fn cancel(
    env: &Env,
    stored: Option<Address>,
    caller: &Address,
) -> Result<(), AdminRotationError> {
    caller.require_auth();
    check_admin(stored, caller)?;

    let instance = env.storage().instance();
    if !instance.has(&symbol_short!("pend_adm")) {
        return Err(AdminRotationError::NoRotationPending);
    }
    instance.remove(&symbol_short!("pend_adm"));
    instance.remove(&symbol_short!("adm_exp"));
    AdminRotationCancelled {
        cancelled_by: caller.clone(),
    }
    .publish(env);
    Ok(())
}
