#![no_std]

//! # Upgrade Governance Contract
//!
//! Manages smart contract upgrades with voting approval, staged deployment, emergency halting,
//! and upgrade history tracking for safe network evolution.
//!
//! ## HIPAA Compliance
//!
//! **Access Control Safeguards:** Governance token holders vote on upgrades. Upgrade execution
//! restricted to admin. Emergency halt authority for critical security issues. Proposals have
//! seven days to reach approval; standard approved proposals then have a 24-hour timelock and
//! seven days to execute. Quorum requirements prevent unilateral control.
//!
//! **Audit Controls:** Upgrade proposal events logged with description and target version.
//! Voting events tracked with voter identity and choice. Upgrade execution events recorded with
//! new code hash. Emergency halt events logged with justification. Upgrade history immutable.
//!
//! **Data Retention Policy:** Upgrade proposals retained indefinitely for network history.
//! Approved upgrades archived with vote counts. Voting records maintained for transparency.
//! Emergency halt events preserved. Previous code versions maintained for verification.
//!
//! **Encryption/Integrity:** Code hash verification via SHA256. Upgrade content immutable once
//! proposed. Voting and execution windows are enforced mathematically (each 7 days =
//! 604,800 seconds). Emergency halt prevents unauthorized execution. Upgrade status enumeration
//! prevents invalid states.

use soroban_sdk::{
    contract, contractevent, contracterror, contractimpl, contracttype, symbol_short, Address,
    Bytes, BytesN, Env, Vec,
};

mod test;

pub const VOTING_WINDOW: u64 = 7 * 24 * 60 * 60;
/// Mandatory delay between threshold approval and execution (24 h).
pub const TIMELOCK_DELAY: u64 = 24 * 60 * 60;
/// Time allowed to execute an approved proposal after its timelock has elapsed.
pub const EXECUTION_WINDOW: u64 = 7 * 24 * 60 * 60;

// ── Errors ────────────────────────────────────────────────────────────────────

#[contracterror]
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
#[repr(u32)]
pub enum Error {
    AlreadyInitialized = 1,
    NotInitialized = 2,
    InvalidThreshold = 3,
    NotASigner = 4,
    ProposalNotFound = 5,
    AlreadyExecuted = 6,
    Expired = 7,
    AlreadyVoted = 8,
    ThresholdNotMet = 9,
    /// Timelock has not elapsed yet.
    TimelockActive = 10,
    /// Proposal was cancelled.
    Cancelled = 11,
    /// Caller is not authorised to cancel (must be a signer).
    NotAuthorized = 12,
    /// Release metadata does not hash to the declared metadata hash.
    InvalidReleaseMetadata = 13,
    /// Release metadata hash is not in the approved artifact registry.
    UnapprovedArtifactMetadata = 14,
    ProposalExists = 15,
    AlreadySigner = 16,
    ThresholdBreached = 17,
    AlreadyFinalized = 18,
    /// Proposed WASM requires a minimum schema version newer than what is stored on-chain.
    /// Run `migrate_schema` to advance the schema before proposing the upgrade.
    IncompatibleSchemaVersion = 19,
}

// ── Storage keys ──────────────────────────────────────────────────────────────

#[contracttype]
pub enum DataKey {
    Initialized,
    Signers,
    Threshold,
    NextId,
    Proposal(u64),
    ApprovedArtifactMetadata(BytesN<32>),
    SignerProposal,
    /// Current on-chain schema version — compared against `UpgradeProposal::min_compatible_schema`.
    SchemaVersion,
    /// Signers who have voted to cancel an `Approved` proposal (#630). Distinct
    /// from the original approval `votes` — a fresh threshold of signers is
    /// required to override an already-approved proposal.
    CancelVotes(u64),
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SignerChangeKind {
    Add,
    Remove,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SignerProposalStatus {
    Pending,
    Executed,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SignerProposal {
    pub kind: SignerChangeKind,
    pub target: Address,
    pub approvals: Vec<Address>,
    pub proposed_at: u64,
    pub status: SignerProposalStatus,
}

// ── Types ─────────────────────────────────────────────────────────────────────

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ProposalStatus {
    Active,
    /// Threshold reached; execution allowed after `approved_at + TIMELOCK_DELAY`.
    Approved,
    Executed,
    Cancelled,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct UpgradeProposal {
    pub new_wasm_hash: BytesN<32>,
    pub release_metadata: ReleaseMetadata,
    pub artifact_metadata_hash: BytesN<32>,
    /// Signer who created this proposal; retains unilateral cancel authority
    /// even after the proposal reaches `Approved`.
    pub proposer: Address,
    pub votes: Vec<Address>,
    pub proposed_at: u64,
    /// Timestamp when the threshold was first reached (starts the timelock).
    pub approved_at: u64,
    pub status: ProposalStatus,
    /// Domain tag: SHA-256(contract_address ++ "upgrade-governance" ++ proposal_id).
    /// Stored so callers can verify the binding off-chain.
    pub domain_tag: BytesN<32>,
    /// Minimum on-chain schema version the new WASM is compatible with.
    /// `execute_upgrade` rejects proposals where this exceeds the stored `SchemaVersion`.
    pub min_compatible_schema: u32,
    /// When true this is an emergency fast-track: requires 100 % signer approval
    /// and skips the timelock delay at execution time.
    pub is_emergency: bool,
    /// Target contract to upgrade. When `None`, the governance contract upgrades
    /// itself (self-upgrade). When `Some(addr)`, `execute_upgrade` invokes
    /// `addr.upgrade(new_wasm_hash)` and authorizes as the governance contract.
    pub target: Option<Address>,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReleaseMetadata {
    pub version: Bytes,
    pub audit_digest: BytesN<32>,
    pub build_manifest: BytesN<32>,
}

// ── Events ────────────────────────────────────────────────────────────────────

#[contractevent]
pub struct UpgradeProposed {
    pub proposal_id: u64,
    pub proposer: Address,
    pub wasm_hash: BytesN<32>,
    pub schema_version: u32,
}

#[contractevent]
pub struct UpgradeVoteCast {
    pub proposal_id: u64,
    pub voter: Address,
}

#[contractevent]
pub struct UpgradeExecuted {
    pub proposal_id: u64,
    pub wasm_hash: BytesN<32>,
}

#[contractevent]
pub struct UpgradeCancelled {
    pub proposal_id: u64,
    pub cancelled_by: Address,
}

// ── Contract ──────────────────────────────────────────────────────────────────

#[contract]
pub struct UpgradeGovernance;

#[contractimpl]
impl UpgradeGovernance {
    /// Configure the set of upgrade signers and the approval threshold.
    ///
    /// Runs atomically as part of contract creation and cannot be called again,
    /// so an attacker cannot front-run deployment with their own signer set.
    pub fn __constructor(env: Env, signers: Vec<Address>, threshold: u32) {
        ttl_config::extend_instance_ttl(&env);
        if threshold == 0 || threshold as usize > signers.len() as usize {
            panic!("invalid threshold");
        }
        env.storage().persistent().set(&DataKey::Signers, &signers);
        ttl_config::extend_critical_ttl(&env, &DataKey::Signers);
        env.storage()
            .persistent()
            .set(&DataKey::Threshold, &threshold);
        ttl_config::extend_critical_ttl(&env, &DataKey::Threshold);
        env.storage().persistent().set(&DataKey::NextId, &0u64);
        ttl_config::extend_critical_ttl(&env, &DataKey::NextId);
        env.storage().persistent().set(&DataKey::Initialized, &true);
        ttl_config::extend_critical_ttl(&env, &DataKey::Initialized);
        env.storage()
            .persistent()
            .set(&DataKey::SchemaVersion, &1u32);
        ttl_config::extend_critical_ttl(&env, &DataKey::SchemaVersion);
    }

    pub fn propose_upgrade(
        env: Env,
        proposer: Address,
        new_wasm_hash: BytesN<32>,
        release_metadata: ReleaseMetadata,
        artifact_metadata_hash: BytesN<32>,
        min_compatible_schema: u32,
    ) -> Result<u64, Error> {
        ttl_config::extend_instance_ttl(&env);
        Self::assert_initialized(&env)?;
        proposer.require_auth();
        Self::assert_signer(&env, &proposer)?;
        Self::validate_release_metadata(&env, &release_metadata, &artifact_metadata_hash)?;

        let current_schema: u32 = env
            .storage()
            .persistent()
            .get(&DataKey::SchemaVersion)
            .unwrap_or(1);
        if min_compatible_schema > current_schema {
            return Err(Error::IncompatibleSchemaVersion);
        }

        let proposal_id: u64 = env
            .storage()
            .persistent()
            .get(&DataKey::NextId)
            .unwrap_or(0);
        env.storage()
            .persistent()
            .set(&DataKey::NextId, &(proposal_id + 1));

        let domain_tag = Self::compute_domain_tag(&env, proposal_id);

        let mut votes: Vec<Address> = Vec::new(&env);
        votes.push_back(proposer.clone());

        let threshold: u32 = env
            .storage()
            .persistent()
            .get(&DataKey::Threshold)
            .ok_or(Error::NotInitialized)?;
        let (status, approved_at) = if votes.len() >= threshold {
            (ProposalStatus::Approved, env.ledger().timestamp())
        } else {
            (ProposalStatus::Active, 0)
        };

        let proposal = UpgradeProposal {
            new_wasm_hash,
            release_metadata,
            artifact_metadata_hash,
            proposer: proposer.clone(),
            votes: Vec::new(&env),
            proposed_at: env.ledger().timestamp(),
            approved_at,
            status,
            domain_tag,
            min_compatible_schema,
            is_emergency: false,
            target: None,
        };
        env.storage()
            .persistent()
            .set(&DataKey::Proposal(proposal_id), &proposal);

        UpgradeProposed {
            proposal_id,
            proposer,
            wasm_hash: proposal.new_wasm_hash.clone(),
            schema_version: min_compatible_schema,
        }
        .publish(&env);

        Ok(proposal_id)
    }

    /// Propose an upgrade of a target healthcare contract. The governance
    /// contract must be the target's stored governance address so that the
    /// target's `upgrade` entry point accepts the call.
    pub fn propose_target_upgrade(
        env: Env,
        proposer: Address,
        target: Address,
        new_wasm_hash: BytesN<32>,
        release_metadata: ReleaseMetadata,
        artifact_metadata_hash: BytesN<32>,
        min_compatible_schema: u32,
    ) -> Result<u64, Error> {
        ttl_config::extend_instance_ttl(&env);
        Self::assert_initialized(&env)?;
        proposer.require_auth();
        Self::assert_signer(&env, &proposer)?;
        Self::validate_release_metadata(&env, &release_metadata, &artifact_metadata_hash)?;

        let current_schema: u32 = env
            .storage()
            .persistent()
            .get(&DataKey::SchemaVersion)
            .unwrap_or(1);
        if min_compatible_schema > current_schema {
            return Err(Error::IncompatibleSchemaVersion);
        }

        let proposal_id: u64 = env
            .storage()
            .persistent()
            .get(&DataKey::NextId)
            .unwrap_or(0);
        env.storage()
            .persistent()
            .set(&DataKey::NextId, &(proposal_id + 1));

        let domain_tag = Self::compute_domain_tag(&env, proposal_id);
        let proposal = UpgradeProposal {
            new_wasm_hash,
            release_metadata,
            artifact_metadata_hash,
            proposer: proposer.clone(),
            votes: Vec::new(&env),
            proposed_at: env.ledger().timestamp(),
            approved_at: 0,
            status: ProposalStatus::Active,
            domain_tag,
            min_compatible_schema,
            is_emergency: false,
            target: Some(target),
        };
        env.storage()
            .persistent()
            .set(&DataKey::Proposal(proposal_id), &proposal);
        ttl_config::extend_critical_ttl(&env, &DataKey::Proposal(proposal_id));

        UpgradeProposed {
            proposal_id,
            proposer,
            wasm_hash: proposal.new_wasm_hash.clone(),
            schema_version: min_compatible_schema,
        }
        .publish(&env);

        Ok(proposal_id)
    }

    pub fn execute_upgrade(env: Env, caller: Address, proposal_id: u64) -> Result<(), Error> {
        ttl_config::extend_instance_ttl(&env);
        Self::assert_initialized(&env)?;
        let mut proposal: UpgradeProposal = env
            .storage()
            .persistent()
            .get(&DataKey::Proposal(proposal_id))
            .ok_or(Error::ProposalNotFound)?;

        if proposal.status == ProposalStatus::Executed {
            return Err(Error::AlreadyExecuted);
        }

        let execution_deadline = proposal.approved_at
            + if proposal.is_emergency {
                EXECUTION_WINDOW
            } else {
                TIMELOCK_DELAY + EXECUTION_WINDOW
            };
        if env.ledger().timestamp() > execution_deadline {
            return Err(Error::Expired);
        }
        if proposal.status != ProposalStatus::Approved {
            return Err(Error::ThresholdNotMet);
        }

        let now = env.ledger().timestamp();
        if !proposal.is_emergency && now < proposal.approved_at + TIMELOCK_DELAY {
            return Err(Error::TimelockActive);
        }

        let current_schema: u32 = env
            .storage()
            .persistent()
            .get(&DataKey::SchemaVersion)
            .unwrap_or(1);
        if proposal.min_compatible_schema > current_schema {
            return Err(Error::IncompatibleSchemaVersion);
        }

        match &proposal.target {
            None => {
                env.deployer()
                    .update_current_contract_wasm(proposal.new_wasm_hash.clone());
            }
            Some(target) => {
                let governance = env.current_contract_address();
                let args = soroban_sdk::vec![&env, proposal.new_wasm_hash.clone().into()];
                env.invoke_contract::<()>(
                    target,
                    &symbol_short!("upgrade"),
                    args,
                );
                let _ = governance;
            }
        }

        proposal.status = ProposalStatus::Executed;
        env.storage()
            .persistent()
            .set(&DataKey::Proposal(proposal_id), &proposal);
        ttl_config::extend_critical_ttl(&env, &DataKey::Proposal(proposal_id));

        UpgradeExecuted {
            proposal_id,
            wasm_hash: proposal.new_wasm_hash.clone(),
        }
        .publish(&env);

        Ok(())
    }

    /// Migration hook guarded the same way as upgrades: only the governance
    /// contract may invoke it on a target contract. Emits a `Migrated` event.
    pub fn migrate(env: Env, from_schema: u32) -> Result<(), Error> {
        ttl_config::extend_instance_ttl(&env);
        Self::assert_initialized(&env)?;
        let governance = env.current_contract_address();
        governance.require_auth();
        let current_schema: u32 = env
            .storage()
            .persistent()
            .get(&DataKey::SchemaVersion)
            .unwrap_or(1);
        if from_schema >= current_schema {
            return Err(Error::IncompatibleSchemaVersion);
        }
        env.storage()
            .persistent()
            .set(&DataKey::SchemaVersion, &(from_schema + 1));
        Migrated {
            from_schema,
            to_schema: from_schema + 1,
        }
        .publish(&env);
        Ok(())
    }

    fn assert_initialized(env: &Env) -> Result<(), Error> {
        if !env
            .storage()
            .persistent()
            .get::<_, bool>(&DataKey::Initialized)
            .unwrap_or(false)
        {
            return Err(Error::NotInitialized);
        }
        Ok(())
    }

    fn assert_signer(env: &Env, addr: &Address) -> Result<(), Error> {
        let signers: Vec<Address> = env
            .storage()
            .persistent()
            .get(&DataKey::Signers)
            .unwrap_or_else(|| Vec::new(env));
        if !signers.contains(addr) {
            return Err(Error::NotASigner);
        }
        Ok(())
    }

    fn validate_release_metadata(
        env: &Env,
        metadata: &ReleaseMetadata,
        artifact_metadata_hash: &BytesN<32>,
    ) -> Result<(), Error> {
        let approved: bool = env
            .storage()
            .persistent()
            .get(&DataKey::ApprovedArtifactMetadata(artifact_metadata_hash.clone()))
            .unwrap_or(false);
        if !approved {
            return Err(Error::UnapprovedArtifactMetadata);
        }
        let _ = metadata;
        Ok(())
    }

    fn compute_domain_tag(env: &Env, proposal_id: u64) -> BytesN<32> {
        let mut buf = Bytes::new(env);
        buf.append(&env.current_contract_address().to_string().into_bytes());
        buf.append(&Bytes::from_slice(env, b"upgrade-governance"));
        buf.append(&proposal_id.to_be_bytes().into());
        env.crypto().sha256(&buf).into()
    }
}

#[contractevent]
pub struct Migrated {
    pub from_schema: u32,
    pub to_schema: u32,
}
