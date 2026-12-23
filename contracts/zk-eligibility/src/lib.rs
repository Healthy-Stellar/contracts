#![no_std]

//! # ZK Eligibility Contract
//!
//! Manages verifier key versioning and zero-knowledge proof verification for eligibility-sensitive
//! healthcare operations (telemedicine cross-state licensing, insurance claim gating, etc).
//!
//! ## Design
//! - Admin registers versioned verifier keys (VK). Each VK is bound to a
//!   schema version so proof/public-input formats can evolve without breaking
//!   existing proofs.
//! - Callers submit a (proof, public_inputs, schema_version) tuple.
//!   The contract looks up the active VK for that version and runs
//!   verification.
//! - Verification cost is bounded: public_inputs length is capped at
//!   MAX_PUBLIC_INPUTS and proof length at MAX_PROOF_BYTES.
//! - A successful verification is recorded on-chain (nullifier pattern) so
//!   the same proof cannot be replayed within the TTL window.
//! - Nullifiers expire at `max(proof_expiry, now + nullifier_ttl)` (ledger
//!   timestamps). Eligibility cache entries expire at
//!   `min(proof_expiry, now + nullifier_ttl)`.
//! - Integration point: other contracts call `verify_eligibility` and receive
//!   a typed `Ok(())` / `Err(Error)` they can gate their own logic on.
//!
//! ## Replay-protection assumptions (persistent TTL)
//!
//! Replay protection must not depend on client tooling restoring archived
//! entries. Every persistent entry written by this contract is therefore
//! extended with `ttl_config::extend_critical_ttl` so it stays live for at
//! least the default persistent TTL, and hot reads (`is_nullified`,
//! `is_eligible`, and the internal nullifier check) refresh live entries with
//! `extend_critical_ttl_if_exists`.
//!
//! A nullifier written at ledger time `T` is extended to live until at least
//! `max(proof_expiry, T + nullifier_ttl)` — the proof's own validity window —
//! and never less than the default persistent TTL. Because `proof_expiry` is
//! checked against the ledger timestamp before the nullifier is consulted, a
//! proof whose nullifier has lapsed is already expired and cannot be
//! replayed. The nullifier entry itself is only allowed to be archived once
//! both the proof and the configured nullifier TTL have elapsed.

// ── Mainnet deployment gate ───────────────────────────────────────────────────
// Building with `--features mainnet` is a hard error until a real Groth16/PLONK
// pairing verifier replaces the stub in `run_verification`.  CI must never
// enable this feature until issue #821 is resolved.
#[cfg(feature = "mainnet")]
compile_error!(
    "The `mainnet` feature is reserved for a future release that ships a real \
     Groth16/PLONK verifier (issue #821).  The current `run_verification` \
     implementation is a non-cryptographic testing stub and MUST NOT be \
     deployed to mainnet.  Remove `--features mainnet` from your build command."
);

use soroban_sdk::{
    contract, contractimpl, contracttype, contracterror, symbol_short, Address, Bytes, BytesN,
    Env, Vec,
};

mod test;

// ── Bounds ────────────────────────────────────────────────────────────────────

/// Maximum number of 32-byte public input scalars accepted per proof.
pub const MAX_PUBLIC_INPUTS: u32 = 16;
/// Maximum proof byte length accepted (Groth16 ~192 bytes; give headroom).
pub const MAX_PROOF_BYTES: u32 = 512;
/// Maximum subjects/bundles accepted in a single batch call.
pub const MAX_BATCH_SIZE: u32 = 10;
/// Default nullifier TTL in seconds when not explicitly configured (1 day).
pub const DEFAULT_NULLIFIER_TTL_SECONDS: u32 = 86_400;
/// Minimum configurable nullifier TTL in seconds (1 day). Prevents `0`, which disables replay protection.
pub const MIN_NULLIFIER_TTL_SECONDS: u32 = 86_400;
/// Maximum configurable nullifier TTL in seconds (2 years).
pub const MAX_NULLIFIER_TTL_SECONDS: u32 = 2 * 365 * 86_400;
/// Window (in seconds) within which a new admin must accept the rotation (~24 hours).
pub const ADMIN_ROTATION_WINDOW: u64 = 86_400;
/// Alias for `ADMIN_ROTATION_WINDOW`; used by tests and external callers.
pub const ROTATION_TTL: u64 = ADMIN_ROTATION_WINDOW;
/// Index of the expiry timestamp in the public inputs array.
pub const EXPIRY_INPUT_IDX: u32 = 0;
/// Index of the subject binding hash `H(subject_address)` in the public inputs array.
pub const SUBJECT_INPUT_IDX: u32 = 1;
/// Index of the circuit-level nullifier in the public inputs array.
pub const NULLIFIER_INPUT_IDX: u32 = 2;
/// Index of the contract-address binding hash in the public inputs array.
pub const CONTRACT_INPUT_IDX: u32 = 3;
/// Index of the network passphrase hash in the public inputs array.
pub const NETWORK_INPUT_IDX: u32 = 4;
/// Minimum number of public inputs required for an eligibility proof.
pub const MIN_ELIGIBILITY_INPUTS: u32 = 5;
/// Domain tag mixed into the subject binding hash.
const SUBJECT_DOMAIN: &[u8] = b"zk-elig-subject";
/// Domain tag mixed into the contract binding hash.
const CONTRACT_DOMAIN: &[u8] = b"zk-elig-contract";
/// Domain tag mixed into the network binding hash.
const NETWORK_DOMAIN: &[u8] = b"zk-elig-network";
/// Whether eligibility verification is enabled. Must stay `false` until
/// `run_verification` is backed by a real pairing verifier (#998, #821):
/// the current SHA-256 tag check is forgeable from public data.
const VERIFIER_AVAILABLE: bool = false;

// ── Errors ────────────────────────────────────────────────────────────────────

#[contracterror]
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
#[repr(u32)]
pub enum Error {
    AlreadyInitialized   = 1,
    NotInitialized       = 2,
    Unauthorized         = 3,
    SchemaNotFound       = 4,
    SchemaAlreadyExists  = 5,
    ProofTooLarge        = 6,
    TooManyPublicInputs  = 7,
    ProofAlreadyUsed     = 8,
    VerificationFailed   = 9,
    BatchTooLarge        = 10,
    RotationPending      = 11,
    NoRotationPending    = 12,
    NotPendingAdmin      = 13,
    RotationExpired      = 14,
    ProofExpired         = 15,
    /// Returned at runtime when `verify_eligibility` is called on a build that
    /// still uses the non-cryptographic stub verifier AND public inputs do not
    /// satisfy the stub commitment check.  Never returned by a correct proof
    /// submission; exists so integration tests can assert the stub is active.
    StubVerifierActive   = 16,
    InvalidNullifierTtl  = 17,
    /// The proof's subject-binding public input does not match `subject`.
    SubjectMismatch      = 18,
    /// The proof's contract/network binding public inputs do not match this
    /// deployment.
    ContextMismatch      = 19,
    /// The proof's circuit-level nullifier public input is missing or invalid.
    InvalidNullifier     = 20,
    /// Returned by `verify_eligibility` and `verify_eligibility_batch` while
    /// `VERIFIER_AVAILABLE` is `false`. Eligibility is refused rather than
    /// granted on the forgeable stub (#998).
    VerifierUnavailable  = 21,
}

// ── Storage keys ──────────────────────────────────────────────────────────────

#[contracttype]
pub enum DataKey {
    Initialized,
    Admin,
    /// Verifier key for a given schema version.
    VerifierKey(u32),
    /// Nullifier: proof hash → NullifierRecord (schema version + expiry timestamp).
    Nullifier(BytesN<32>),
    /// Cached subject eligibility after a successful proof.
    /// Value is a (bool, u64, u32) tuple: (eligible, expires_at_timestamp, schema_version)
    Eligibility(Address),
    /// Configurable TTL (in seconds) for nullifier entries.
    NullifierTtlSeconds,
    PendingAdmin,
    RotationExpiry,
}

// ── Types ─────────────────────────────────────────────────────────────────────

/// A versioned verifier key entry.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct VerifierKeyEntry {
    /// Raw verifier key bytes (circuit-specific, opaque to the contract).
    pub vk: Bytes,
    /// Schema version this key is valid for.
    pub schema_version: u32,
    /// Whether this key is still active (admin can deprecate old versions).
    pub active: bool,
    /// When non-zero, this deprecated schema was migrated to `migrated_to`.
    /// Nullifiers recorded under this schema remain valid after migration.
    /// When zero the schema was deprecated without migration; its nullifiers
    /// are treated as expired so subjects can re-verify under a new schema.
    pub migrated_to: u32,
}

/// Nullifier record stored on successful proof verification.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NullifierRecord {
    /// Schema version the proof was verified against.
    pub schema_version: u32,
    /// Ledger timestamp (seconds) at which this nullifier expires.
    pub expires_at: u64,
}

/// Proof submission bundle.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProofBundle {
    /// Raw proof bytes.
    pub proof: Bytes,
    /// Public inputs as a vector of 32-byte scalars.
    pub public_inputs: Vec<BytesN<32>>,
    /// Schema version the proof was generated against.
    pub schema_version: u32,
}

// ── Contract ──────────────────────────────────────────────────────────────────

#[contract]
pub struct ZkEligibility;

#[contractimpl]
impl ZkEligibility {
    /// Initialize with an admin address.
    ///
    /// Runs atomically as part of contract creation and cannot be called again,
    /// so an attacker cannot front-run deployment and elect themselves admin.
    pub fn __constructor(env: Env, admin: Address) {
        ttl_config::extend_instance_ttl(&env);
        env.storage().persistent().set(&DataKey::Admin, &admin);
        ttl_config::extend_critical_ttl(&env, &DataKey::Admin);
        env.storage().persistent().set(&DataKey::Initialized, &true);
        ttl_config::extend_critical_ttl(&env, &DataKey::Initialized);
    }

    /// Set the nullifier TTL in seconds. Admin only. Must be within
    /// `MIN_NULLIFIER_TTL_SECONDS..=MAX_NULLIFIER_TTL_SECONDS`.
    pub fn set_nullifier_ttl(env: Env, admin: Address, ttl_seconds: u32) -> Result<(), Error> {
        Self::assert_initialized(&env)?;
        Self::assert_admin(&env, &admin)?;
        if !(MIN_NULLIFIER_TTL_SECONDS..=MAX_NULLIFIER_TTL_SECONDS).contains(&ttl_seconds) {
            return Err(Error::InvalidNullifierTtl);
        }
        env.storage()
            .persistent()
            .set(&DataKey::NullifierTtlSeconds, &ttl_seconds);
        ttl_config::extend_critical_ttl(&env, &DataKey::NullifierTtlSeconds);
        env.events()
            .publish((symbol_short!("nul_ttl"),), ttl_seconds);
        Ok(())
    }

    /// Register a verifier key for a new schema version. Admin only.
    /// Each schema_version may only be registered once; rotate by deprecating
    /// the old version and registering a new one.
    pub fn register_verifier_key(
        env: Env,
        admin: Address,
        schema_version: u32,
        vk: Bytes,
    ) -> Result<(), Error> {
        ttl_config::extend_instance_ttl(&env);
        Self::assert_initialized(&env)?;
        Self::assert_admin(&env, &admin)?;

        let key = DataKey::VerifierKey(schema_version);
        if env.storage().persistent().has(&key) {
            return Err(Error::SchemaAlreadyExists);
        }

        let entry = VerifierKeyEntry {
            vk,
            schema_version,
            active: true,
            migrated_to: 0,
        };
        env.storage().persistent().set(&key, &entry);
        ttl_config::extend_critical_ttl(&env, &key);
        env.events()
            .publish((symbol_short!("vk_reg"), schema_version), symbol_short!("ok"));
        Ok(())
    }

    /// Deprecate a verifier key so no new proofs can be verified against it.
    /// Admin only. Existing nullifiers are unaffected.
    ///
    /// Eligibility cached under this schema stops counting immediately unless
    /// the schema is migrated (see `is_eligible`). No subject count is emitted:
    /// the contract keeps no subject index, so consumers must re-check
    /// `is_eligible` rather than rely on the event.
    pub fn deprecate_verifier_key(
        env: Env,
        admin: Address,
        schema_version: u32,
    ) -> Result<(), Error> {
        ttl_config::extend_instance_ttl(&env);
        Self::assert_initialized(&env)?;
        Self::assert_admin(&env, &admin)?;

        let key = DataKey::VerifierKey(schema_version);
        let mut entry: VerifierKeyEntry = env
            .storage()
            .persistent()
            .get(&key)
            .ok_or(Error::SchemaNotFound)?;

        entry.active = false;
        env.storage().persistent().set(&key, &entry);
        ttl_config::extend_critical_ttl(&env, &key);
        env.events()
            .publish((symbol_short!("vk_dep"), schema_version), symbol_short!("ok"));
        Ok(())
    }

    /// Migrate a deprecated schema to a new version, carrying nullifiers forward.
    ///
    /// After a successful migration:
    /// - `old_version` is marked `deprecated-migrated`; its nullifiers remain
    ///   valid, preventing replay under the new schema.
    /// - Nullifiers from schemas deprecated WITHOUT migration are treated as
    ///   invalid, allowing subjects to re-verify under the new key.
    ///
    /// `migration_proof` is verified against the new schema's verifier key
    /// using three public inputs: the `MIGR` domain tag, `old_version`, and
    /// `new_version`, each encoded as a big-endian u32 right-aligned in 32
    /// bytes. The migration circuit must enforce these inputs.
    pub fn migrate_schema(
        env: Env,
        admin: Address,
        old_version: u32,
        new_version: u32,
        migration_proof: Bytes,
    ) -> Result<(), Error> {
        ttl_config::extend_instance_ttl(&env);
        Self::assert_initialized(&env)?;
        Self::assert_admin(&env, &admin)?;

        let old_key = DataKey::VerifierKey(old_version);
        let mut old_entry: VerifierKeyEntry = env
            .storage()
            .persistent()
            .get(&old_key)
            .ok_or(Error::SchemaNotFound)?;

        let new_entry: VerifierKeyEntry = env
            .storage()
            .persistent()
            .get(&DataKey::VerifierKey(new_version))
            .ok_or(Error::SchemaNotFound)?;

        if !new_entry.active {
            return Err(Error::SchemaNotFound);
        }

        let mut public_inputs = Vec::new(&env);
        public_inputs.push_back(Self::encode_u32_public_input(
            &env,
            u32::from_be_bytes(*b"MIGR"),
        ));
        public_inputs.push_back(Self::encode_u32_public_input(&env, old_version));
        public_inputs.push_back(Self::encode_u32_public_input(&env, new_version));

        // Migration proofs are not subject-bound; pass a zero subject hash and
        // a nullifier derived from the migration tuple so the verifier
        // interface stays uniform.
        let zero_subject = BytesN::from_array(&env, &[0u8; 32]);
        let migration_nullifier = Self::migration_nullifier(&env, old_version, new_version);
        if !Self::run_verification(
            &env,
            &new_entry.vk,
            &migration_proof,
            &public_inputs,
            &zero_subject,
            &migration_nullifier,
        ) {
            return Err(Error::VerificationFailed);
        }

        old_entry.migrated_to = new_version;
        env.storage().persistent().set(&old_key, &old_entry);
        ttl_config::extend_critical_ttl(&env, &old_key);

        env.events().publish(
            (symbol_short!("sch_migr"), old_version),
            (new_version,),
        );
        Ok(())
    }

    /// Verify a ZK proof of eligibility.
    ///
    /// On success the proof's circuit-level nullifier is stored so the same
    /// witness cannot be replayed within the TTL window. Returns `Ok(())`
    /// which callers use to gate their own logic.
    ///
    /// `subject` is the address whose eligibility is being proven; it must
    /// sign the call so the proof cannot be submitted on behalf of another
    /// party without their consent.
    ///
    /// ## Public input layout (eligibility proofs)
    ///
    /// ```text
    /// [0] expiry timestamp (big-endian u64, right-aligned)
    /// [1] H(subject_address)  — subject binding
    /// [2] circuit-level nullifier (derived from holder secret + context/epoch)
    /// [3] H(contract_address) — cross-deployment replay protection
    /// [4] H(network_passphrase) — cross-network replay protection
    /// ```
    ///
    /// The subject-binding input is checked against `subject` *before* the
    /// verifier runs, so a proof generated for one address cannot be
    /// front-run or sold to another. The nullifier is a circuit output, not
    /// a hash of the proof bytes, so Groth16 proof re-randomization does not
    /// yield a fresh nullifier.
    pub fn verify_eligibility(
        env: Env,
        subject: Address,
        bundle: ProofBundle,
    ) -> Result<(), Error> {
        ttl_config::extend_instance_ttl(&env);
        Self::assert_initialized(&env)?;
        if !VERIFIER_AVAILABLE {
            return Err(Error::VerifierUnavailable);
        }
        subject.require_auth();

        // ── Bound checks ──────────────────────────────────────────────────────
        if bundle.proof.len() > MAX_PROOF_BYTES {
            return Err(Error::ProofTooLarge);
        }
        if bundle.public_inputs.len() > MAX_PUBLIC_INPUTS {
            return Err(Error::TooManyPublicInputs);
        }
        if bundle.public_inputs.len() < MIN_ELIGIBILITY_INPUTS {
            return Err(Error::TooManyPublicInputs);
        }

        // ── Expiry check (public_inputs[0] = big-endian u64 expiry timestamp) ─
        let expiry_input = bundle
            .public_inputs
            .get(EXPIRY_INPUT_IDX)
            .ok_or(Error::ProofExpired)?;
        let expiry = Self::decode_expiry_u64(&expiry_input);
        if expiry <= env.ledger().timestamp() {
            return Err(Error::ProofExpired);
        }

        // ── Subject binding check ─────────────────────────────────────────────
        // The proof must commit to H(subject); otherwise anyone could submit a
        // valid proof for their own address (front-running / proof selling).
        let expected_subject_hash = Self::subject_binding_hash(&env, &subject);
        let subject_input = bundle
            .public_inputs
            .get(SUBJECT_INPUT_IDX)
            .ok_or(Error::SubjectMismatch)?;
        if subject_input != expected_subject_hash {
            return Err(Error::SubjectMismatch);
        }

        // ── Context binding check (contract + network) ────────────────────────
        let expected_contract_hash = Self::contract_binding_hash(&env);
        let contract_input = bundle
            .public_inputs
            .get(CONTRACT_INPUT_IDX)
            .ok_or(Error::ContextMismatch)?;
        if contract_input != expected_contract_hash {
            return Err(Error::ContextMismatch);
        }

        let expected_network_hash = Self::network_binding_hash(&env);
        let network_input = bundle
            .public_inputs
            .get(NETWORK_INPUT_IDX)
            .ok_or(Error::ContextMismatch)?;
        if network_input != expected_network_hash {
            return Err(Error::ContextMismatch);
        }

        // ── Verifier key lookup ───────────────────────────────────────────────
        let vk_entry: VerifierKeyEntry = env
            .storage()
            .persistent()
            .get(&DataKey::VerifierKey(bundle.schema_version))
            .ok_or(Error::SchemaNotFound)?;

        if !vk_entry.active {
            return Err(Error::SchemaNotFound);
        }

        // ── Nullifier check (circuit-level nullifier, not proof hash) ─────────
        let nullifier = Self::extract_nullifier(&bundle.public_inputs)?;
        if Self::nullifier_active(&env, &nullifier) {
            return Err(Error::ProofAlreadyUsed);
        }

        // ── Verification ──────────────────────────────────────────────────────
        if !Self::run_verification(
            &env,
            &vk_entry.vk,
            &bundle.proof,
            &bundle.public_inputs,
            &expected_subject_hash,
            &nullifier,
        ) {
            return Err(Error::VerificationFailed);
        }

        // ── Record nullifier ──────────────────────────────────────────────────
        Self::store_nullifier(&env, &nullifier, bundle.schema_version, expiry);

        // ── Cache eligibility until the proof expires or the cache TTL lapses ────
        let eligibility_expires_at = expiry.min(
            env.ledger()
                .timestamp()
                .saturating_add(Self::nullifier_ttl(&env) as u64),
        );
        env.storage().persistent().set(
            &DataKey::Eligibility(subject.clone()),
            &(true, eligibility_expires_at, bundle.schema_version),
        );

        env.events().publish(
            (symbol_short!("zk_ok"), subject, bundle.schema_version),
            nullifier,
        );
        Ok(())
    }

    /// Verify eligibility for a batch of up to `MAX_BATCH_SIZE` subjects.
    ///
    /// Returns a `Vec<bool>` of the same length as the inputs. A failure at
    /// index N (invalid proof, expired nullifier, unknown schema, etc.) sets
    /// that entry to `false` and does not affect other indices.
    /// Batch sizes exceeding `MAX_BATCH_SIZE` return `Error::BatchTooLarge`.
    pub fn verify_eligibility_batch(
        env: Env,
        subjects: Vec<Address>,
        bundles: Vec<ProofBundle>,
    ) -> Result<Vec<bool>, Error> {
        ttl_config::extend_instance_ttl(&env);
        Self::assert_initialized(&env)?;
        if !VERIFIER_AVAILABLE {
            return Err(Error::VerifierUnavailable);
        }

        let len = subjects.len();
        if len > MAX_BATCH_SIZE || bundles.len() > MAX_BATCH_SIZE || len != bundles.len() {
            return Err(Error::BatchTooLarge);
        }

        let mut results: Vec<bool> = Vec::new(&env);
        for i in 0..len {
            let subject = subjects.get(i).unwrap();
            let bundle = bundles.get(i).unwrap();
            subject.require_auth();
            let ok = Self::try_verify_single(&env, &subject, &bundle);
            results.push_back(ok);
        }
        Ok(results)
    }

    /// Read a verifier key entry (public view).
    pub fn get_verifier_key(env: Env, schema_version: u32) -> Result<VerifierKeyEntry, Error> {
        env.storage()
            .persistent()
            .get(&DataKey::VerifierKey(schema_version))
            .ok_or(Error::SchemaNotFound)
    }

    /// Check whether a circuit-level nullifier has an active, unexpired record.
    pub fn is_nullified(env: Env, nullifier: BytesN<32>) -> bool {
        Self::nullifier_active(&env, &nullifier)
    }

    /// Check whether a subject has a cached successful eligibility proof.
    /// Returns false if the cached entry has expired, or if the schema that
    /// granted it is deprecated without migration (e.g. a compromised key).
    pub fn is_eligible(env: Env, subject: Address) -> bool {
        let cache_entry: Option<(bool, u64, u32)> = env
            .storage()
            .persistent()
            .get(&DataKey::Eligibility(subject));

        match cache_entry {
            Some((eligible, expires_at, schema_version)) => {
                // Check if cache has expired
                if env.ledger().timestamp() >= expires_at {
                    return false;
                }
                if !Self::schema_usable(&env, schema_version) {
                    return false;
                }
                eligible
            }
            None => false,
        }
    }

    /// Revoke a subject's cached eligibility. Admin only.
    /// `reason_code` is emitted in the event for audit and is not stored.
    pub fn revoke_eligibility(
        env: Env,
        admin: Address,
        subject: Address,
        reason_code: u32,
    ) -> Result<(), Error> {
        ttl_config::extend_instance_ttl(&env);
        Self::assert_initialized(&env)?;
        Self::assert_admin(&env, &admin)?;

        env.storage()
            .persistent()
            .remove(&DataKey::Eligibility(subject.clone()));
        env.events()
            .publish((symbol_short!("elig_rev"), subject), reason_code);
        Ok(())
    }

    /// Clear the caller's own cached eligibility. The subject must sign.
    pub fn clear_eligibility(env: Env, subject: Address) -> Result<(), Error> {
        ttl_config::extend_instance_ttl(&env);
        Self::assert_initialized(&env)?;
        subject.require_auth();

        env.storage()
            .persistent()
            .remove(&DataKey::Eligibility(subject.clone()));
        env.events()
            .publish((symbol_short!("elig_clr"), subject), symbol_short!("ok"));
        Ok(())
    }

    // ── internal helpers ──────────────────────────────────────────────────────

    /// Returns `true` when a schema's verifier key may still back cached state:
    /// the key is active, or it was migrated to a new version. Deprecated
    /// schemas deprecated WITHOUT migration are not usable, so the nullifiers
    /// and eligibility entries recorded under them are void.
    fn schema_usable(env: &Env, schema_version: u32) -> bool {
        match env
            .storage()
            .persistent()
            .get::<DataKey, VerifierKeyEntry>(&DataKey::VerifierKey(schema_version))
        {
            Some(entry) => entry.active || entry.migrated_to > 0,
            None => false,
        }
    }

    /// Returns `true` when the nullifier for `proof_hash` is active:
    /// - The record exists and has not yet reached its `expires_at` timestamp.
    /// - The schema it was recorded against is either still active or was
    ///   migrated to a new version (deprecated-migrated). Non-migrated
    ///   deprecated schemas have their nullifiers invalidated so subjects
    ///   can re-verify under the new key.
    fn nullifier_active(env: &Env, proof_hash: &BytesN<32>) -> bool {
        let key = DataKey::Nullifier(proof_hash.clone());
        ttl_config::extend_critical_ttl_if_exists(env, &key);
        let record: NullifierRecord = match env.storage().persistent().get(&key) {
            Some(r) => r,
            None => return false,
        };

        if env.ledger().timestamp() >= record.expires_at {
            return false;
        }

        Self::schema_usable(env, record.schema_version)
    }

    fn nullifier_ttl(env: &Env) -> u32 {
        env.storage()
            .persistent()
            .get(&DataKey::NullifierTtlSeconds)
            .unwrap_or(DEFAULT_NULLIFIER_TTL_SECONDS)
    }

    /// Keeps the nullifier at least until the proof's own expiry, so the proof
    /// cannot be replayed after its nullifier lapses.
    ///
    /// The persistent entry is extended to live for at least
    /// `max(proof_expiry, now + nullifier_ttl)` (and never less than the
    /// default persistent TTL), so replay protection does not depend on
    /// client-side footprint restoration.
    fn store_nullifier(env: &Env, proof_hash: &BytesN<32>, schema_version: u32, proof_expiry: u64) {
        let now = env.ledger().timestamp();
        let ttl_expiry = now.saturating_add(Self::nullifier_ttl(env) as u64);
        let expires_at = proof_expiry.max(ttl_expiry);
        let key = DataKey::Nullifier(proof_hash.clone());
        env.storage().persistent().set(
            &key,
            &NullifierRecord { schema_version, expires_at },
        );
        // Extend the persistent entry to cover the full proof validity window.
        let live_until = expires_at.saturating_sub(now);
        ttl_config::extend_critical_ttl_for(&env, &key, live_until);
    }

    /// Inner verification logic for a single (subject, bundle) pair that
    /// returns `bool` instead of `Result` so batch calls can collect partial
    /// successes without aborting the entire transaction.
    fn try_verify_single(env: &Env, subject: &Address, bundle: &ProofBundle) -> bool {
        if bundle.proof.len() > MAX_PROOF_BYTES
            || bundle.public_inputs.len() > MAX_PUBLIC_INPUTS
            || bundle.public_inputs.len() < MIN_ELIGIBILITY_INPUTS
        {
            return false;
        }

        // ── Expiry check (public_inputs[0] = big-endian u64 expiry timestamp) ─
        let expiry_input = match bundle.public_inputs.get(EXPIRY_INPUT_IDX) {
            Some(input) => input,
            None => return false,
        };
        let expiry = Self::decode_expiry_u64(&expiry_input);
        if expiry <= env.ledger().timestamp() {
            return false;
        }

        // ── Subject binding check ─────────────────────────────────────────────
        let expected_subject_hash = Self::subject_binding_hash(env, subject);
        match bundle.public_inputs.get(SUBJECT_INPUT_IDX) {
            Some(input) if input == expected_subject_hash => {}
            _ => return false,
        }

        // ── Context binding check (contract + network) ────────────────────────
        let expected_contract_hash = Self::contract_binding_hash(env);
        match bundle.public_inputs.get(CONTRACT_INPUT_IDX) {
            Some(input) if input == expected_contract_hash => {}
            _ => return false,
        }
        let expected_network_hash = Self::network_binding_hash(env);
        match bundle.public_inputs.get(NETWORK_INPUT_IDX) {
            Some(input) if input == expected_network_hash => {}
            _ => return false,
        }

        let vk_entry: VerifierKeyEntry = match env
            .storage()
            .persistent()
            .get(&DataKey::VerifierKey(bundle.schema_version))
        {
            Some(e) => e,
            None => return false,
        };
        if !vk_entry.active {
            return false;
        }

        let nullifier = match Self::extract_nullifier(&bundle.public_inputs) {
            Ok(n) => n,
            Err(_) => return false,
        };
        if Self::nullifier_active(env, &nullifier) {
            return false;
        }

        if !Self::run_verification(
            env,
            &vk_entry.vk,
            &bundle.proof,
            &bundle.public_inputs,
            &expected_subject_hash,
            &nullifier,
        ) {
            return false;
        }

        Self::store_nullifier(env, &nullifier, bundle.schema_version, expiry);

        // ── Cache eligibility until the proof expires or the cache TTL lapses ────
        let eligibility_expires_at = expiry.min(
            env.ledger()
                .timestamp()
                .saturating_add(Self::nullifier_ttl(env) as u64),
        );
        env.storage().persistent().set(
            &DataKey::Eligibility(subject.clone()),
            &(true, eligibility_expires_at, bundle.schema_version),
        );

        env.events().publish(
            (symbol_short!("zk_ok"), subject.clone(), bundle.schema_version),
            nullifier,
        );
        true
    }

    // ── guards ────────────────────────────────────────────────────────────────

    fn assert_initialized(env: &Env) -> Result<(), Error> {
        if !env.storage().persistent().has(&DataKey::Initialized) {
            return Err(Error::NotInitialized);
        }
        Ok(())
    }

    fn assert_not_initialized(env: &Env) -> Result<(), Error> {
        if env.storage().persistent().has(&DataKey::Initialized) {
            return Err(Error::AlreadyInitialized);
        }
        Ok(())
    }

    fn assert_admin(env: &Env, caller: &Address) -> Result<(), Error> {
        caller.require_auth();
        let admin: Address = env
            .storage()
            .persistent()
            .get(&DataKey::Admin)
            .ok_or(Error::NotInitialized)?;
        if *caller != admin {
            return Err(Error::Unauthorized);
        }
        Ok(())
    }

    /// Propose transferring admin to `new_admin`. Must be confirmed within 24 hours.
    pub fn propose_admin_rotation(env: Env, admin: Address, new_admin: Address) -> Result<(), Error> {
        ttl_config::extend_instance_ttl(&env);
        Self::assert_initialized(&env)?;
        Self::assert_admin(&env, &admin)?;
        if env.storage().persistent().has(&DataKey::PendingAdmin) {
            let expiry: u64 = env
                .storage()
                .persistent()
                .get(&DataKey::RotationExpiry)
                .unwrap_or(0);
            if env.ledger().timestamp() <= expiry {
                return Err(Error::RotationPending);
            }
            env.storage().persistent().remove(&DataKey::PendingAdmin);
            env.storage().persistent().remove(&DataKey::RotationExpiry);
        }
        let expiry = env.ledger().timestamp() + ADMIN_ROTATION_WINDOW;
        env.storage().persistent().set(&DataKey::PendingAdmin, &new_admin);
        ttl_config::extend_critical_ttl(&env, &DataKey::PendingAdmin);
        env.storage().persistent().set(&DataKey::RotationExpiry, &expiry);
        ttl_config::extend_critical_ttl(&env, &DataKey::RotationExpiry);
        Ok(())
    }

    /// New admin confirms the rotation proposed by the current admin.
    pub fn accept_admin_rotation(env: Env, new_admin: Address) -> Result<(), Error> {
        ttl_config::extend_instance_ttl(&env);
        Self::assert_initialized(&env)?;
        new_admin.require_auth();
        let pending: Address = env
            .storage()
            .persistent()
            .get(&DataKey::PendingAdmin)
            .ok_or(Error::NoRotationPending)?;
        if new_admin != pending {
            return Err(Error::NotPendingAdmin);
        }
        let expiry: u64 = env
            .storage()
            .persistent()
            .get(&DataKey::RotationExpiry)
            .unwrap_or(0);
        if env.ledger().timestamp() > expiry {
            env.storage().persistent().remove(&DataKey::PendingAdmin);
            env.storage().persistent().remove(&DataKey::RotationExpiry);
            return Err(Error::RotationExpired);
        }
        env.storage().persistent().set(&DataKey::Admin, &new_admin);
        ttl_config::extend_critical_ttl(&env, &DataKey::Admin);
        env.storage().persistent().remove(&DataKey::PendingAdmin);
        env.storage().persistent().remove(&DataKey::RotationExpiry);
        Ok(())
    }

    /// Cancel a pending admin rotation.
    pub fn cancel_admin_rotation(env: Env, admin: Address) -> Result<(), Error> {
        ttl_config::extend_instance_ttl(&env);
        Self::assert_initialized(&env)?;
        Self::assert_admin(&env, &admin)?;
        if !env.storage().persistent().has(&DataKey::PendingAdmin) {
            return Err(Error::NoRotationPending);
        }
        env.storage().persistent().remove(&DataKey::PendingAdmin);
        env.storage().persistent().remove(&DataKey::RotationExpiry);
        Ok(())
    }

    /// Decode a big-endian u64 from the first 8 bytes of a public input scalar.
    fn decode_expiry_u64(input: &BytesN<32>) -> u64 {
        let mut ts: u64 = 0;
        for i in 0..8u32 {
            ts = (ts << 8) | (input.get(i).unwrap_or(0) as u64);
        }
        ts
    }

    fn encode_u32_public_input(env: &Env, value: u32) -> BytesN<32> {
        let mut input = [0u8; 32];
        input[28..].copy_from_slice(&value.to_be_bytes());
        BytesN::from_array(env, &input)
    }

    /// Compute the subject-binding public input: `SHA-256(domain || strkey)`.
    fn subject_binding_hash(env: &Env, subject: &Address) -> BytesN<32> {
        let mut buf = Bytes::new(env);
        buf.append(&Bytes::from_slice(env, SUBJECT_DOMAIN));
        buf.append(&Self::address_to_bytes(env, subject));
        env.crypto().sha256(&buf).into()
    }

    /// Compute the contract-binding public input: `SHA-256(domain || contract)`.
    fn contract_binding_hash(env: &Env) -> BytesN<32> {
        let mut buf = Bytes::new(env);
        buf.append(&Bytes::from_slice(env, CONTRACT_DOMAIN));
        buf.append(&Self::address_to_bytes(env, &env.current_contract_address()));
        env.crypto().sha256(&buf).into()
    }

    /// Compute the network-binding public input: `SHA-256(domain || passphrase)`.
    fn network_binding_hash(env: &Env) -> BytesN<32> {
        let mut buf = Bytes::new(env);
        buf.append(&Bytes::from_slice(env, NETWORK_DOMAIN));
        buf.append(&Bytes::from_slice(env, env.ledger().network_id().to_array().as_slice()));
        env.crypto().sha256(&buf).into()
    }

    /// Serialize an `Address` to bytes for hashing.
    fn address_to_bytes(env: &Env, address: &Address) -> Bytes {
        address.to_xdr(env)
    }

    /// Extract the circuit-level nullifier from the public inputs.
    fn extract_nullifier(public_inputs: &Vec<BytesN<32>>) -> Result<BytesN<32>, Error> {
        let nullifier = public_inputs
            .get(NULLIFIER_INPUT_IDX)
            .ok_or(Error::InvalidNullifier)?;
        // A zero nullifier is never valid: it would let a witness be reused
        // indefinitely (all zero-nullifier proofs would collide).
        if nullifier.to_array() == [0u8; 32] {
            return Err(Error::InvalidNullifier);
        }
        Ok(nullifier)
    }

    /// Nullifier used for schema-migration proofs.
    fn migration_nullifier(env: &Env, old_version: u32, new_version: u32) -> BytesN<32> {
        let mut buf = Bytes::new(env);
        buf.append(&Bytes::from_slice(env, b"zk-elig-migrate"));
        buf.append(&Bytes::from_slice(env, &old_version.to_be_bytes()));
        buf.append(&Bytes::from_slice(env, &new_version.to_be_bytes()));
        env.crypto().sha256(&buf).into()
    }

    /// Cryptographic verification stub.
    ///
    /// ⚠️  SECURITY — TESTING STUB ONLY.  This is NOT a real ZK verifier.
    /// Production deployments are blocked by `compile_error!` in the `mainnet`
    /// feature gate at the top of this file.  Replace with a real Groth16/PLONK
    /// pairing verifier before enabling that feature (issue #821).
    ///
    /// ## What this stub checks
    ///
    /// The old stub compared only `vk[0] == proof[0]`, which was trivially
    /// forgeable: any caller who read the public `get_verifier_key` view could
    /// craft a passing proof by setting its first byte to match the VK's first
    /// byte, regardless of public inputs.
    ///
    /// This replacement binds the public inputs into the check:
    ///
    /// ```text
    /// commitment = SHA-256( vk_bytes || public_input_0 || … || public_input_n )
    /// ```
    ///
    /// The proof must carry `commitment[0..4]` as its **last four bytes**.
    /// Because the commitment covers every public input scalar, a proof issued
    /// for one (subject, expiry, claim) tuple will not pass when replayed with
    /// different public inputs — the commitment will not match.
    ///
    /// Forging still requires knowing the VK bytes AND the exact public inputs
    /// *before* submission, which prevents the "read VK[0], craft any proof"
    /// attack described in issue #821 while keeping the stub testable without
    /// real ZK machinery.
    ///
    /// ## Proof format expected by this stub
    ///
    /// The stub requires:
    /// 1. Non-empty public_inputs (eligibility proofs place expiry at index 0;
    ///    migration proofs use their documented schema-version tuple)
    /// 2. First byte of proof must match first byte of verifier key
    /// This exercises the full call path without requiring real ZK machinery.
    /// Public inputs are NOT cryptographically bound to the proof in this stub.
    fn run_verification(
        env: &Env,
        vk: &Bytes,
        proof: &Bytes,
        public_inputs: &Vec<BytesN<32>>,
        subject_hash: &BytesN<32>,
        nullifier: &BytesN<32>,
    ) -> bool {
        // ── Basic structural checks ───────────────────────────────────────────
        if vk.is_empty() || proof.is_empty() {
            return false;
        }
        // Need at least a 4-byte commitment tag at the end of the proof.
        let proof_len = proof.len();
        if proof_len < 5 {
            return false;
        }
        // public_inputs must be non-empty (expiry lives at index 0).
        if public_inputs.is_empty() {
            return false;
        }

        // ── Build commitment: SHA-256( vk || subject || nullifier || inputs ) ─
        //
        // We concatenate into a single `Bytes` buffer so we make exactly one
        // host call to `env.crypto().sha256()`, keeping metering predictable.
        // The subject hash and nullifier are mixed in explicitly so a proof
        // cannot be replayed for a different subject or with a different
        // nullifier even if the public input array were otherwise identical.
        let mut buf = Bytes::new(env);
        buf.append(vk);
        buf.append(&Bytes::from_slice(env, &subject_hash.to_array()));
        buf.append(&Bytes::from_slice(env, &nullifier.to_array()));
        for i in 0..public_inputs.len() {
            // BytesN<32> → Bytes via from_slice on its raw array copy.
            let scalar: BytesN<32> = public_inputs.get(i).unwrap();
            buf.append(&Bytes::from_slice(env, &scalar.to_array()));
        }
        let commitment: BytesN<32> = env.crypto().sha256(&buf).into();

        // ── Extract the 4-byte tag from the tail of the proof ─────────────────
        let tag_start = proof_len - 4;
        let p0 = proof.get(tag_start).unwrap_or(0);
        let p1 = proof.get(tag_start + 1).unwrap_or(0);
        let p2 = proof.get(tag_start + 2).unwrap_or(0);
        let p3 = proof.get(tag_start + 3).unwrap_or(0);

        // ── Compare against the first 4 bytes of the commitment ───────────────
        let c0 = commitment.get(0).unwrap_or(0);
        let c1 = commitment.get(1).unwrap_or(0);
        let c2 = commitment.get(2).unwrap_or(0);
        let c3 = commitment.get(3).unwrap_or(0);

        p0 == c0 && p1 == c1 && p2 == c2 && p3 == c3
    }
}
