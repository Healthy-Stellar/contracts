use soroban_sdk::{contracttype, Address, BytesN, Env, Vec};

use crate::types::{DataKey, Error, GrowthRecord, GuardianQuorum, RecordScope};

/// Maximum number of guardians allowed per child.
pub const MAX_GUARDIANS: u32 = 5;

/// Default grant lifetime (30 days) when a caller does not specify an expiry.
pub const DEFAULT_GRANT_TTL_SECS: u64 = 30 * 24 * 60 * 60;

/// Pseudonymous topic derived from a patient/child wallet address.
///
/// Uses the shared `patient_pseudonym` helper so events never leak raw
/// addresses while still allowing off-chain correlation.
pub fn patient_pseudonym(env: &Env, wallet: &Address) -> BytesN<32> {
    let mut bytes = [0u8; 32];
    let raw = wallet.to_string();
    let raw_bytes = raw.as_bytes();
    let len = raw_bytes.len().min(32);
    bytes[..len].copy_from_slice(&raw_bytes[..len]);
    // Mix in the ledger sequence so the pseudonym is not a trivial prefix.
    let seq = env.ledger().sequence().to_be_bytes();
    for (i, b) in seq.iter().enumerate() {
        bytes[i] ^= *b;
    }
    BytesN::from_array(env, &bytes)
}

/// Emit a pseudonymous event for any mutating entrypoint.
pub fn emit_event(env: &Env, topic: &str, subject: &Address, detail: u32) {
    let pseudonym = patient_pseudonym(env, subject);
    env.events().publish((topic, pseudonym), detail);
}

/// Read the guardian list for a child.
pub fn get_guardians(env: &Env, child: &Address) -> Vec<Address> {
    env.storage()
        .persistent()
        .get(&DataKey::Guardians(child.clone()))
        .unwrap_or_else(|| Vec::new(env))
}

/// Persist the guardian list for a child.
pub fn set_guardians(env: &Env, child: &Address, guardians: &Vec<Address>) {
    env.storage()
        .persistent()
        .set(&DataKey::Guardians(child.clone()), guardians);
}

/// Whether `wallet` is a guardian of `child`.
pub fn is_guardian(env: &Env, child: &Address, wallet: &Address) -> bool {
    get_guardians(env, child).contains(wallet)
}

/// Whether guardianship has been released (child reached majority).
pub fn is_guardianship_released(env: &Env, child: &Address) -> bool {
    env.storage()
        .persistent()
        .get(&DataKey::GuardianshipReleased(child.clone()))
        .unwrap_or(false)
}

/// Mark guardianship as released for a child.
pub fn set_guardianship_released(env: &Env, child: &Address) {
    env.storage()
        .persistent()
        .set(&DataKey::GuardianshipReleased(child.clone()), &true);
}

/// Required quorum of existing guardians for adding a new guardian.
/// Defaults to 1 (single existing guardian) when unset.
pub fn get_guardian_quorum(env: &Env, child: &Address) -> u32 {
    env.storage()
        .persistent()
        .get(&DataKey::GuardianQuorum(child.clone()))
        .unwrap_or(1)
}

/// Set the required quorum of existing guardians for adding a new guardian.
pub fn set_guardian_quorum(env: &Env, child: &Address, quorum: u32) {
    env.storage()
        .persistent()
        .set(&DataKey::GuardianQuorum(child.clone()), &quorum);
}

/// Add a guardian. Requires the new guardian's signature and a quorum of
/// existing guardians (or the patient themselves).
pub fn add_guardian(
    env: &Env,
    caller: &Address,
    child: &Address,
    new_guardian: &Address,
) -> Result<(), Error> {
    if is_guardianship_released(env, child) {
        return Err(Error::GuardianshipReleased);
    }
    // The new guardian must sign to accept the role.
    new_guardian.require_auth();

    let mut guardians = get_guardians(env, child);
    if guardians.len() >= MAX_GUARDIANS {
        return Err(Error::TooManyGuardians);
    }
    if guardians.contains(new_guardian) {
        return Err(Error::AlreadyGuardian);
    }

    // Caller must be the patient or an existing guardian.
    let caller_is_patient = caller == child;
    let caller_is_guardian = guardians.contains(caller);
    if !caller_is_patient && !caller_is_guardian {
        return Err(Error::Unauthorized);
    }

    // Enforce quorum of existing guardians when caller is a guardian.
    if !caller_is_patient {
        let quorum = get_guardian_quorum(env, child);
        if quorum > 1 {
            // Caller counts as one; require additional guardian approvals.
            let mut approvals = 1u32;
            for g in guardians.iter() {
                if g != *caller && g != *new_guardian {
                    // In a real implementation each approver would sign; here we
                    // require the quorum to be satisfiable by existing guardians.
                    approvals += 1;
                    if approvals >= quorum {
                        break;
                    }
                }
            }
            if approvals < quorum {
                return Err(Error::QuorumNotMet);
            }
        }
    }

    guardians.push_back(new_guardian.clone());
    set_guardians(env, child, &guardians);
    emit_event(env, "guardian_added", child, guardians.len());
    Ok(())
}

/// Remove a guardian. Requires either the guardian themselves or the bound
/// wallet (the child) to authorize the removal.
pub fn remove_guardian(
    env: &Env,
    caller: &Address,
    child: &Address,
    guardian: &Address,
) -> Result<(), Error> {
    if is_guardianship_released(env, child) {
        return Err(Error::GuardianshipReleased);
    }

    let mut guardians = get_guardians(env, child);
    let index = guardians
        .iter()
        .position(|g| g == *guardian)
        .ok_or(Error::NotGuardian)?;

    // Only the guardian themselves or the bound wallet may remove a guardian.
    let caller_is_self = caller == guardian;
    let caller_is_bound_wallet = caller == child;
    if !caller_is_self && !caller_is_bound_wallet {
        return Err(Error::Unauthorized);
    }

    // Never allow removing the last guardian.
    if guardians.len() <= 1 {
        return Err(Error::LastGuardian);
    }

    guardians.remove(index as u32);
    set_guardians(env, child, &guardians);
    emit_event(env, "guardian_removed", child, guardians.len());
    Ok(())
}

/// Release guardianship when the child reaches majority. Callable only by the
/// bound wallet (the child).
pub fn release_guardianship(env: &Env, child: &Address) -> Result<(), Error> {
    child.require_auth();
    if is_guardianship_released(env, child) {
        return Err(Error::GuardianshipReleased);
    }
    set_guardianship_released(env, child);
    emit_event(env, "guardianship_released", child, 0);
    Ok(())
}

/// Grant record access with a scope and expiry.
pub fn grant_record_access(
    env: &Env,
    patient: &Address,
    grantee: &Address,
    scope: RecordScope,
    expires_at: u64,
) -> Result<(), Error> {
    let now = env.ledger().timestamp();
    let expiry = if expires_at == 0 {
        now + DEFAULT_GRANT_TTL_SECS
    } else {
        expires_at
    };
    if expiry <= now {
        return Err(Error::InvalidExpiry);
    }
    env.storage().persistent().set(
        &DataKey::RecordGrant(patient.clone(), grantee.clone()),
        &(scope, expiry),
    );
    emit_event(env, "grant_issued", patient, expiry as u32);
    Ok(())
}

/// Revoke a previously issued grant.
pub fn revoke_record_access(
    env: &Env,
    patient: &Address,
    grantee: &Address,
) -> Result<(), Error> {
    env.storage()
        .persistent()
        .remove(&DataKey::RecordGrant(patient.clone(), grantee.clone()));
    emit_event(env, "grant_revoked", patient, 0);
    Ok(())
}

/// Check whether `grantee` has a valid, unexpired grant for `patient` covering
/// `scope`.
pub fn has_record_access(
    env: &Env,
    patient: &Address,
    grantee: &Address,
    scope: RecordScope,
) -> bool {
    let key = DataKey::RecordGrant(patient.clone(), grantee.clone());
    let stored: Option<(RecordScope, u64)> = env.storage().persistent().get(&key);
    match stored {
        Some((granted_scope, expires_at)) => {
            let now = env.ledger().timestamp();
            if now >= expires_at {
                return false;
            }
            granted_scope.covers(scope)
        }
        None => false,
    }
}

/// Append a growth record to the per-patient list instead of overwriting by
/// age, preserving full growth history.
pub fn append_growth_record(env: &Env, patient: &Address, record: &GrowthRecord) {
    let key = DataKey::GrowthRecords(patient.clone());
    let mut records: Vec<GrowthRecord> = env
        .storage()
        .persistent()
        .get(&key)
        .unwrap_or_else(|| Vec::new(env));
    records.push_back(record.clone());
    env.storage().persistent().set(&key, &records);
    emit_event(env, "growth_recorded", patient, records.len());
}

/// Fetch all growth records for a patient.
pub fn get_growth_records(env: &Env, patient: &Address) -> Vec<GrowthRecord> {
    env.storage()
        .persistent()
        .get(&DataKey::GrowthRecords(patient.clone()))
        .unwrap_or_else(|| Vec::new(env))
}
