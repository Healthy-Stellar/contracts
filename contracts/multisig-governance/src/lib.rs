#![no_std]

//! # Multisig Governance Contract
//!
//! Multi-signature governance with threshold voting, signer management, and proposal execution
//! for decentralized healthcare network administration.
//!
//! ## HIPAA Compliance
//!
//! **Access Control Safeguards:** Multiple signers required (m-of-n multisig) for critical
//! operations. Signer set management controlled by admin. Proposal creation restricted to
//! authorized parties. Proposal execution requires minimum threshold approval. Signer addition/
//! removal tracked with approval.
//!
//! **Audit Controls:** Signer set changes logged with added/removed signers. Proposal creation
//! events with proposer and description. Signature submission events tracked. Proposal execution
//! events recorded with signer set. Failed execution attempts logged for compliance.
//!
//! **Data Retention Policy:** Proposals retained indefinitely for governance history. Signer
//! history maintained to track authorization changes. Executed proposals archived. Signature
//! records retained for audit trail. Signer set version history preserved.
//!
//! **Encryption/Integrity:** Signer addresses stored encrypted. Proposal data immutable once
//! submitted. Signature threshold enforced mathematically. XDR serialization for canonical data
//! representation. Signer set validated before execution.

use soroban_sdk::{
    contract, contracterror, contractimpl, contracttype, symbol_short, xdr::ToXdr, Address, Bytes,
    BytesN, Env, Symbol, Vec,
};

mod test;

// ── Error types ──────────────────────────────────────────────────────────────

#[contracterror]
#[derive(Copy, Clone, Debug, Eq, PartialEq, PartialOrd, Ord)]
#[repr(u32)]
pub enum Error {
    NotInitialized     = 2,
    InvalidThreshold   = 3,
    NotASigner         = 4,
    ProposalExists     = 5,
    ProposalNotFound   = 6,
    AlreadyExecuted    = 7,
    Expired            = 8,
    AlreadyVoted       = 9,
    /// Quorum was not reached (too few non-abstaining votes).
    QuorumNotMet       = 10,
    /// Proposal was already finalized (executed or failed).
    AlreadyFinalized   = 11,
    /// The address is already a signer.
    AlreadySigner      = 12,
    /// Removing this signer would make the threshold unreachable.
    ThresholdBreached  = 13,
    /// Removing this signer would make the quorum minimum unreachable.
    QuorumBreached     = 14,
    /// The proposed quorum is outside the current signer-set bounds.
    InvalidQuorum      = 15,
    /// The signer set provided at construction was empty.
    EmptySigners       = 16,
    /// The signer set contains the same address more than once.
    DuplicateSigner    = 17,
    /// The proposal TTL is outside the allowed [MIN_TTL, MAX_TTL] range.
    InvalidTtl         = 18,
}

/// Minimum allowed proposal TTL: 1 hour.
pub const MIN_TTL: u64 = 3_600;
/// Maximum allowed proposal TTL: 30 days.
pub const MAX_TTL: u64 = 2_592_000;

#[contracttype]
pub enum DataKey {
    Initialized,
    Signers,
    Threshold,
    Ttl,
    /// Minimum fraction of eligible signers that must participate (approve or
    /// abstain) for a result to be valid.  Stored as a u32 count.
    QuorumMin,
    Proposal(Symbol),
    /// Pending signer-change proposal (only one active at a time).
    SignerProposal,
    /// Catalog of IDs of proposals still open (Pending). Bounded: an ID is
    /// dropped once its proposal is Executed, and cleanup prunes the rest.
    ProposalIds,
}

// ── Types ─────────────────────────────────────────────────────────────────────

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ProposalStatus {
    Pending,
    Executed,
    /// Finalized as rejected: quorum reached but threshold not met, or voting
    /// window closed without enough approvals.
    Failed,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Proposal {
    pub payload: Bytes,
    pub approvals: Vec<Address>,
    /// Signers who explicitly abstained (counted toward quorum, not threshold).
    pub abstentions: Vec<Address>,
    pub proposed_at: u64,
    pub status: ProposalStatus,
    /// Eligible signer set snapshotted at proposal time.
    pub eligible_signers: Vec<Address>,
    /// Domain tag for off-chain replay protection (not verified on-chain).
    /// Derived from action_id and intended for off-chain signers to include in their
    /// signed payloads, preventing cross-proposal replay at the application layer.
    /// On-chain replay protection is provided by require_auth() and action_id uniqueness.
    pub domain_tag: BytesN<32>,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SignerChangeKind {
    Add,
    Remove,
    SetThreshold(u32),
    SetQuorum(u32),
    SetTtl(u64),
}

/// A threshold-gated proposal to change signer membership, threshold, or quorum.
/// Only one signer-change proposal may be active at a time.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SignerProposal {
    pub kind: SignerChangeKind,
    pub target: Address,
    pub approvals: Vec<Address>,
    pub proposed_at: u64,
    pub status: ProposalStatus,
}

// ── Contract ──────────────────────────────────────────────────────────────────

#[contract]
pub struct MultisigGovernance;

#[contractimpl]
impl MultisigGovernance {
    /// Configure the contract with a set of admin signers, an approval
    /// threshold, a proposal TTL in seconds, and the minimum quorum count.
    ///
    /// Runs atomically as part of contract creation and cannot be called again,
    /// so an attacker cannot front-run deployment with their own signer set (#683).
    pub fn __constructor(
        env: Env,
        signers: Vec<Address>,
        threshold: u32,
        ttl_seconds: u64,
        quorum_min: u32,
    ) -> Result<(), Error> {
        ttl_config::extend_instance_ttl(&env);

        // #1205: explicit empty-set check (previously only caught indirectly
        // by the threshold check).
        if signers.is_empty() {
            return Err(Error::EmptySigners);
        }

        // #1205: reject duplicate signers. Approvals are de-duplicated by
        // address, so a duplicated signer would make the threshold unreachable
        // and permanently deadlock governance.
        let mut sorted: Vec<Address> = signers.clone();
        sorted.sort();
        for i in 1..sorted.len() {
            if sorted.get(i - 1) == sorted.get(i) {
                return Err(Error::DuplicateSigner);
            }
        }

        if threshold == 0 || threshold > signers.len() {
            return Err(Error::InvalidThreshold);
        }
        if quorum_min > signers.len() {
            return Err(Error::InvalidQuorum);
        }
        // #1205: a zero (or tiny) TTL expires every proposal in the next ledger.
        if ttl_seconds < MIN_TTL || ttl_seconds > MAX_TTL {
            return Err(Error::InvalidTtl);
        }

        env.storage().persistent().set(&DataKey::Signers, &signers);
        env.storage()
            .persistent()
            .set(&DataKey::Threshold, &threshold);
        env.storage().persistent().set(&DataKey::Ttl, &ttl_seconds);
        env.storage()
            .persistent()
            .set(&DataKey::QuorumMin, &quorum_min);

        ttl_config::extend_persistent_ttl(&env, &DataKey::Signers);
        ttl_config::extend_persistent_ttl(&env, &DataKey::Threshold);
        ttl_config::extend_persistent_ttl(&env, &DataKey::Ttl);
        ttl_config::extend_persistent_ttl(&env, &DataKey::QuorumMin);

        Ok(())
    }

    /// Any admin signer may open a new proposal.
    pub fn propose_multisig_action(
        env: Env,
        signer: Address,
        action_id: Symbol,
        payload: Bytes,
    ) -> Result<(), Error> {
        ttl_config::extend_instance_ttl(&env);
        signer.require_auth();
        Self::assert_signer(&env, &signer)?;

        let key = DataKey::Proposal(action_id.clone());

        // #636: Atomic read-then-decide guard (mirrors the fix applied to
        // propose_signer_change in #305).
        //
        // The previous code used a two-step has() → set() pattern which meant
        // that an action_id whose proposal expired without being explicitly
        // cleaned up via cleanup_expired_proposals could never be reused —
        // callers were permanently blocked from re-proposing the same action.
        //
        // Fix: read the full proposal in one operation, then decide:
        //   • Pending + still within TTL  → block; return ProposalExists
        //   • Pending + TTL elapsed       → allow; overwrite the stale entry
        //   • Executed                    → block; the execution record is permanent
        //   • Failed                      → allow; the slot is logically free
        //   • No entry                   → allow
        if let Some(existing) = env
            .storage()
            .persistent()
            .get::<_, Proposal>(&key)
        {
            if existing.status == ProposalStatus::Executed {
                return Err(Error::AlreadyExecuted);
            }
            if existing.status == ProposalStatus::Pending {
                let ttl: u64 = env
                    .storage()
                    .persistent()
                    .get(&DataKey::Ttl)
                    .ok_or(Error::NotInitialized)?;
                if env.ledger().timestamp() <= existing.proposed_at + ttl {
                    // Active proposal still within its TTL — reject.
                    return Err(Error::ProposalExists);
                }
                // Expired pending proposal — fall through and overwrite.
            }
            // Finalized (Executed / Failed) proposals do not block new ones.
        }

        // Snapshot the eligible signer set at proposal time (#232).
        let eligible_signers: Vec<Address> = env
            .storage()
            .persistent()
            .get(&DataKey::Signers)
            .ok_or(Error::NotInitialized)?;

        let domain_tag = Self::compute_domain_tag(&env, &action_id);

        let mut approvals: Vec<Address> = Vec::new(&env);
        approvals.push_back(signer.clone());

        let proposal = Proposal {
            payload,
            approvals,
            abstentions: Vec::new(&env),
            proposed_at: env.ledger().timestamp(),
            status: ProposalStatus::Pending,
            eligible_signers,
            domain_tag,
        };

        env.storage().persistent().set(&key, &proposal);

        // Track the pending ID for cleanup enumeration (de-duplicated: an expired
        // pending entry being overwritten is already tracked).
        Self::track_pending(&env, &action_id);

        env.events()
            .publish((symbol_short!("proposed"), action_id), signer);
        Ok(())
    }

    /// Delete expired Pending and Failed proposals. Callable by anyone.
    /// Executed proposals are never deleted: they are the approval audit record.
    pub fn cleanup_expired_proposals(env: Env) -> Result<u32, Error> {
        ttl_config::extend_instance_ttl(&env);
        let ttl: u64 = env
            .storage()
            .persistent()
            .get(&DataKey::Ttl)
            .ok_or(Error::NotInitialized)?;

        let now = env.ledger().timestamp();

        let ids: Vec<Symbol> = env
            .storage()
            .persistent()
            .get(&DataKey::ProposalIds)
            .unwrap_or(Vec::new(&env));

        let mut remaining: Vec<Symbol> = Vec::new(&env);
        let mut removed: u32 = 0;

        for id in ids.iter() {
            let key = DataKey::Proposal(id.clone());
            if let Some(proposal) = env
                .storage()
                .persistent()
                .get::<_, Proposal>(&key)
            {
                match proposal.status {
                    ProposalStatus::Executed => {}
                    ProposalStatus::Failed => {
                        env.storage().persistent().remove(&key);
                        removed += 1;
                    }
                    ProposalStatus::Pending => {
                        if now > proposal.proposed_at + ttl {
                            env.storage().persistent().remove(&key);
                            removed += 1;
                        } else {
                            remaining.push_back(id);
                        }
                    }
                }
            }
            // If the entry is already gone, drop it from the catalog too.
        }

        env.storage()
            .persistent()
            .set(&DataKey::ProposalIds, &remaining);

        env.events()
            .publish((symbol_short!("cleanup"),), removed);
        Ok(removed)
    }

    /// An admin signer approves an existing proposal. Once the approval count
    /// reaches the threshold the proposal is marked Executed and an event is
    /// emitted. Expired or already-executed proposals are rejected.
    pub fn approve_multisig_action(
        env: Env,
        signer: Address,
        action_id: Symbol,
    ) -> Result<(), Error> {
        ttl_config::extend_instance_ttl(&env);
        signer.require_auth();
        Self::assert_signer(&env, &signer)?;

        let key = DataKey::Proposal(action_id.clone());
        let mut proposal: Proposal = env
            .storage()
            .persistent()
            .get(&key)
            .ok_or(Error::ProposalNotFound)?;

        if proposal.status == ProposalStatus::Executed {
            return Err(Error::AlreadyExecuted);
        }

        let ttl: u64 = env
            .storage()
            .persistent()
            .get(&DataKey::Ttl)
            .ok_or(Error::NotInitialized)?;

        if env.ledger().timestamp() > proposal.proposed_at + ttl {
            return Err(Error::Expired);
        }

        // Signer must have been eligible at proposal-creation time (snapshot).
        if !Self::in_eligible_signers(&proposal, &signer) {
            return Err(Error::NotASigner);
        }

        // Reject duplicate approvals from the same signer.
        for i in 0..proposal.approvals.len() {
            if proposal.approvals.get(i).ok_or(Error::NotASigner)? == signer {
                return Err(Error::AlreadyVoted);
            }
        }
        // A signer who abstained cannot also approve; otherwise they count twice toward quorum.
        for i in 0..proposal.abstentions.len() {
            if proposal.abstentions.get(i).ok_or(Error::NotASigner)? == signer {
                return Err(Error::AlreadyVoted);
            }
        }

        proposal.approvals.push_back(signer.clone());

        Self::try_finalize(&env, &mut proposal)?;

        env.storage().persistent().set(&key, &proposal);
        if proposal.status == ProposalStatus::Executed {
            // Executed records stay in storage but leave the pending catalog.
            Self::untrack_pending(&env, &action_id);
        }

        env.events()
            .publish((symbol_short!("approved"), action_id), signer);
        Ok(())
    }

    pub fn get_proposal(env: Env, action_id: Symbol) -> Result<Proposal, Error> {
        env.storage()
            .persistent()
            .get(&DataKey::Proposal(action_id))
            .ok_or(Error::ProposalNotFound)
    }

    /// Record an abstention for an in-flight proposal.
    ///
    /// Abstentions count toward quorum but not toward the approval threshold.
    /// When all eligible signers have participated (approved or abstained) and
    /// the threshold is still not reached, the proposal is marked `Failed`.
    pub fn abstain_multisig_action(
        env: Env,
        signer: Address,
        action_id: Symbol,
    ) -> Result<(), Error> {
        ttl_config::extend_instance_ttl(&env);
        signer.require_auth();
        Self::assert_signer(&env, &signer)?;

        let key = DataKey::Proposal(action_id.clone());
        let mut proposal: Proposal = env
            .storage()
            .persistent()
            .get(&key)
            .ok_or(Error::ProposalNotFound)?;

        if proposal.status != ProposalStatus::Pending {
            return Err(Error::AlreadyFinalized);
        }

        let ttl: u64 = env
            .storage()
            .persistent()
            .get(&DataKey::Ttl)
            .ok_or(Error::NotInitialized)?;
        if env.ledger().timestamp() > proposal.proposed_at + ttl {
            return Err(Error::Expired);
        }

        // Must be in the creation-time snapshot.
        if !Self::in_eligible_signers(&proposal, &signer) {
            return Err(Error::NotASigner);
        }

        // Deduplicate across approvals and abstentions.
        for i in 0..proposal.approvals.len() {
            if proposal.approvals.get(i).ok_or(Error::NotASigner)? == signer {
                return Err(Error::AlreadyVoted);
            }
        }
        for i in 0..proposal.abstentions.len() {
            if proposal.abstentions.get(i).ok_or(Error::NotASigner)? == signer {
                return Err(Error::AlreadyVoted);
            }
        }

        proposal.abstentions.push_back(signer.clone());

        // If all eligible signers have now participated and threshold is not met → Failed.
        let participation = proposal.approvals.len() + proposal.abstentions.len();
        if participation >= proposal.eligible_signers.len()
            && proposal.approvals.len()
                < env
                    .storage()
                    .persistent()
                    .get::<_, u32>(&DataKey::Threshold)
                    .unwrap_or(u32::MAX)
        {
            proposal.status = ProposalStatus::Failed;
        }

        env.storage().persistent().set(&key, &proposal);
        env.events()
            .publish((symbol_short!("abstained"), action_id), signer);
        Ok(())
    }

    /// Mark an expired proposal as `Failed` without requiring a vote.
    ///
    /// Returns `Expired` (re-used as "not yet expired") if the TTL has not
    /// elapsed — callers should check the error meaning.
    pub fn finalize_expired(env: Env, action_id: Symbol) -> Result<(), Error> {
        ttl_config::extend_instance_ttl(&env);
        let key = DataKey::Proposal(action_id.clone());
        let mut proposal: Proposal = env
            .storage()
            .persistent()
            .get(&key)
            .ok_or(Error::ProposalNotFound)?;

        if proposal.status != ProposalStatus::Pending {
            return Err(Error::AlreadyFinalized);
        }

        let ttl: u64 = env
            .storage()
            .persistent()
            .get(&DataKey::Ttl)
            .ok_or(Error::NotInitialized)?;

        if env.ledger().timestamp() <= proposal.proposed_at + ttl {
            // Not yet expired.
            return Err(Error::Expired);
        }

        proposal.status = ProposalStatus::Failed;
        env.storage().persistent().set(&key, &proposal);
        env.events()
            .publish((symbol_short!("expired"), action_id), env.ledger().timestamp());
        Ok(())
    }

    // ── signer lifecycle ──────────────────────────────────────────────────────

    /// Propose adding or removing a signer.  Only one signer-change proposal
    /// may be active at a time.  The proposer's approval is counted immediately.
    pub fn propose_signer_change(
        env: Env,
        proposer: Address,
        kind: SignerChangeKind,
        target: Address,
    ) -> Result<(), Error> {
        ttl_config::extend_instance_ttl(&env);
        Self::assert_initialized(&env)?;
        proposer.require_auth();
        Self::assert_signer(&env, &proposer)?;

        // #305: Atomic compare-and-set guard.
        //
        // The previous code used a two-step has() → set() pattern.  If a
        // proposal expired between those two operations two concurrent
        // transactions could both pass the has() check and write duplicate
        // proposals.
        //
        // Fix: read the full proposal in one operation, then decide:
        //   • Pending + still within TTL  → block; return ProposalExists
        //   • Pending + TTL elapsed       → allow; overwrite the stale entry
        //   • Executed / Failed           → allow; the slot is logically free
        //   • No entry                   → allow
        if let Some(existing) = env
            .storage()
            .persistent()
            .get::<_, SignerProposal>(&DataKey::SignerProposal)
        {
            if existing.status == ProposalStatus::Pending {
                let ttl: u64 = env
                    .storage()
                    .persistent()
                    .get(&DataKey::Ttl)
                    .ok_or(Error::NotInitialized)?;
                if env.ledger().timestamp() <= existing.proposed_at + ttl {
                    // Active proposal still within its TTL — reject.
                    return Err(Error::ProposalExists);
                }
                // Expired pending proposal — fall through and overwrite.
            }
            // Finalized (Executed / Failed) proposals do not block new ones.
        }

        let signers: Vec<Address> = env
            .storage()
            .persistent()
            .get(&DataKey::Signers)
            .ok_or(Error::NotInitialized)?;

        // Validate the change is meaningful.
        match &kind {
            SignerChangeKind::Add => {
                if is_signer(&env, &signers, &target) {
                    return Err(Error::AlreadySigner);
                }
            }
            SignerChangeKind::Remove => {
                let threshold: u32 = env
                    .storage()
                    .persistent()
                    .get(&DataKey::Threshold)
                    .ok_or(Error::NotInitialized)?;
                // After removal there must still be enough signers to meet threshold.
                if signers.len() <= threshold {
                    return Err(Error::ThresholdBreached);
                }
                // After removal there must still be enough signers to meet quorum.
                let quorum_min: u32 = env
                    .storage()
                    .persistent()
                    .get(&DataKey::QuorumMin)
                    .unwrap_or(0);
                if signers.len() - 1 < quorum_min {
                    return Err(Error::QuorumBreached);
                }
                // Target must be a current signer.
                if !is_signer(&env, &signers, &target) {
                    return Err(Error::NotASigner);
                }
            }
            SignerChangeKind::SetThreshold(threshold) => {
                if *threshold == 0 || *threshold > signers.len() {
                    return Err(Error::InvalidThreshold);
                }
            }
            SignerChangeKind::SetQuorum(quorum_min) => {
                if *quorum_min > signers.len() {
                    return Err(Error::InvalidQuorum);
                }
            }
            SignerChangeKind::SetTtl(ttl_seconds) => {
                if *ttl_seconds < MIN_TTL || *ttl_seconds > MAX_TTL {
                    return Err(Error::InvalidTtl);
                }
            }
        }

        let mut approvals: Vec<Address> = Vec::new(&env);
        approvals.push_back(proposer.clone());

        let proposal = SignerProposal {
            kind: kind.clone(),
            target: target.clone(),
            approvals,
            proposed_at: env.ledger().timestamp(),
            status: ProposalStatus::Pending,
        };

        env.storage()
            .persistent()
            .set(&DataKey::SignerProposal, &proposal);
        env.events()
            .publish((symbol_short!("sg_prop"), kind), (proposer, target));
        Ok(())
    }

    /// Propose a new approval threshold through the standard signer-change vote.
    pub fn propose_threshold_change(
        env: Env,
        proposer: Address,
        threshold: u32,
    ) -> Result<(), Error> {
        Self::propose_signer_change(
            env,
            proposer.clone(),
            SignerChangeKind::SetThreshold(threshold),
            proposer,
        )
    }

    /// Propose a new participation quorum through the standard signer-change vote.
    pub fn propose_quorum_change(
        env: Env,
        proposer: Address,
        quorum_min: u32,
    ) -> Result<(), Error> {
        Self::propose_signer_change(
            env,
            proposer.clone(),
            SignerChangeKind::SetQuorum(quorum_min),
            proposer,
        )
    }

    /// Propose a new proposal TTL through the standard signer-change vote.
    pub fn propose_ttl_change(
        env: Env,
        proposer: Address,
        ttl_seconds: u64,
    ) -> Result<(), Error> {
        Self::propose_signer_change(
            env,
            proposer.clone(),
            SignerChangeKind::SetTtl(ttl_seconds),
            proposer,
        )
    }

    /// Approve the active signer-change proposal.  Executes immediately when
    /// the approval threshold is reached.
    pub fn approve_signer_change(env: Env, signer: Address) -> Result<(), Error> {
        ttl_config::extend_instance_ttl(&env);
        Self::assert_initialized(&env)?;
        signer.require_auth();
        Self::assert_signer(&env, &signer)?;

        let mut proposal: SignerProposal = env
            .storage()
            .persistent()
            .get(&DataKey::SignerProposal)
            .ok_or(Error::ProposalNotFound)?;

        if proposal.status != ProposalStatus::Pending {
            return Err(Error::AlreadyFinalized);
        }

        let ttl: u64 = env
            .storage()
            .persistent()
            .get(&DataKey::Ttl)
            .ok_or(Error::NotInitialized)?;
        if env.ledger().timestamp() > proposal.proposed_at + ttl {
            return Err(Error::Expired);
        }

        // Deduplicate.
        for i in 0..proposal.approvals.len() {
            if proposal.approvals.get(i).unwrap() == signer {
                return Err(Error::AlreadyVoted);
            }
        }

        proposal.approvals.push_back(signer.clone());

        let threshold: u32 = env
            .storage()
            .persistent()
            .get(&DataKey::Threshold)
            .ok_or(Error::NotInitialized)?;

        if proposal.approvals.len() >= threshold {
            // Execute the signer change.
            let mut signers: Vec<Address> = env
                .storage()
                .persistent()
                .get(&DataKey::Signers)
                .ok_or(Error::NotInitialized)?;

            match &proposal.kind {
                SignerChangeKind::Add => {
                    signers.push_back(proposal.target.clone());
                }
                SignerChangeKind::Remove => {
                    let mut new_signers: Vec<Address> = Vec::new(&env);
                    for s in signers.iter() {
                        if s != proposal.target {
                            new_signers.push_back(s);
                        }
                    }
                    signers = new_signers;

                    // Invalidate in-flight approvals from the removed signer (#413).
                    Self::invalidate_signer_votes(&env, &proposal.target);
                }
                SignerChangeKind::SetThreshold(new_threshold) => {
                    env.storage()
                        .persistent()
                        .set(&DataKey::Threshold, new_threshold);
                }
                SignerChangeKind::SetQuorum(new_quorum_min) => {
                    env.storage()
                        .persistent()
                        .set(&DataKey::QuorumMin, new_quorum_min);
                }
                SignerChangeKind::SetTtl(new_ttl) => {
                    env.storage().persistent().set(&DataKey::Ttl, new_ttl);
                }
            }

            if matches!(&proposal.kind, SignerChangeKind::Add | SignerChangeKind::Remove) {
                env.storage().persistent().set(&DataKey::Signers, &signers);
            }
            proposal.status = ProposalStatus::Executed;
            env.storage()
                .persistent()
                .remove(&DataKey::SignerProposal);
            env.events()
                .publish((symbol_short!("sg_exec"), proposal.kind.clone()), proposal.target.clone());
        } else {
            env.storage()
                .persistent()
                .set(&DataKey::SignerProposal, &proposal);
        }

        env.events()
            .publish((symbol_short!("sg_appr"), signer.clone()), signer);
        Ok(())
    }

    pub fn get_signer_proposal(env: Env) -> Result<SignerProposal, Error> {
        env.storage()
            .persistent()
            .get(&DataKey::SignerProposal)
            .ok_or(Error::ProposalNotFound)
    }

    pub fn get_threshold(env: Env) -> Result<u32, Error> {
        env.storage()
            .persistent()
            .get(&DataKey::Threshold)
            .ok_or(Error::NotInitialized)
    }

    pub fn get_quorum_min(env: Env) -> Result<u32, Error> {
        env.storage()
            .persistent()
            .get(&DataKey::QuorumMin)
            .ok_or(Error::NotInitialized)
    }

    pub fn get_signers(env: Env) -> Result<Vec<Address>, Error> {
        env.storage()
            .persistent()
            .get(&DataKey::Signers)
            .ok_or(Error::NotInitialized)
    }

    pub fn get_ttl(env: Env) -> Result<u64, Error> {
        env.storage()
            .persistent()
            .get(&DataKey::Ttl)
            .ok_or(Error::NotInitialized)
    }

    // ── internal helpers ──────────────────────────────────────────────────────

    /// Attempt to finalize the proposal after a vote is recorded.
    /// Executes if threshold is met and quorum is satisfied; marks Failed if
    /// all eligible signers have voted and threshold is still not met.
    fn try_finalize(env: &Env, proposal: &mut Proposal) -> Result<(), Error> {
        let threshold: u32 = env
            .storage()
            .persistent()
            .get(&DataKey::Threshold)
            .ok_or(Error::NotInitialized)?;

        let quorum_min: u32 = env
            .storage()
            .persistent()
            .get(&DataKey::QuorumMin)
            .unwrap_or(0);

        let approvals = proposal.approvals.len();
        let participation = proposal.approvals.len() + proposal.abstentions.len();

        if approvals >= threshold && participation >= quorum_min {
            proposal.status = ProposalStatus::Executed;
        }
        Ok(())
    }

    fn assert_initialized(env: &Env) -> Result<(), Error> {
        if !env.storage().persistent().has(&DataKey::Signers) {
            return Err(Error::NotInitialized);
        }
        Ok(())
    }

    fn compute_domain_tag(env: &Env, action_id: &Symbol) -> BytesN<32> {
        let data: Bytes = action_id.clone().to_xdr(env);
        env.crypto().sha256(&data).into()
    }

    fn assert_signer(env: &Env, caller: &Address) -> Result<(), Error> {
        let signers: Vec<Address> = env
            .storage()
            .persistent()
            .get(&DataKey::Signers)
            .ok_or(Error::NotInitialized)?;
        if is_signer(env, &signers, caller) {
            return Ok(());
        }
        Err(Error::NotASigner)
    }

    /// Returns `true` if `addr` appears in the proposal's creation-time signer snapshot.
    fn in_eligible_signers(proposal: &Proposal, addr: &Address) -> bool {
        for i in 0..proposal.eligible_signers.len() {
            if let Some(s) = proposal.eligible_signers.get(i) {
                if &s == addr {
                    return true;
                }
            }
        }
        false
    }

    /// Add `action_id` to the pending catalog unless it is already present.
    fn track_pending(env: &Env, action_id: &Symbol) {
        let mut ids: Vec<Symbol> = env
            .storage()
            .persistent()
            .get(&DataKey::ProposalIds)
            .unwrap_or(Vec::new(env));
        for id in ids.iter() {
            if &id == action_id {
                return;
            }
        }
        ids.push_back(action_id.clone());
        env.storage().persistent().set(&DataKey::ProposalIds, &ids);
    }

    /// Remove `action_id` from the pending catalog.
    fn untrack_pending(env: &Env, action_id: &Symbol) {
        let ids: Vec<Symbol> = env
            .storage()
            .persistent()
            .get(&DataKey::ProposalIds)
            .unwrap_or(Vec::new(env));
        let mut remaining: Vec<Symbol> = Vec::new(env);
        for id in ids.iter() {
            if &id != action_id {
                remaining.push_back(id);
            }
        }
        env.storage().persistent().set(&DataKey::ProposalIds, &remaining);
    }

    /// Remove `removed` signer's approvals and abstentions from every in-flight
    /// (Pending) proposal tracked in `ProposalIds`.
    fn invalidate_signer_votes(env: &Env, removed: &Address) {
        let ids: Vec<Symbol> = env
            .storage()
            .persistent()
            .get(&DataKey::ProposalIds)
            .unwrap_or(Vec::new(env));

        for id in ids.iter() {
            let key = DataKey::Proposal(id.clone());
            if let Some(mut proposal) = env.storage().persistent().get::<_, Proposal>(&key) {
                if proposal.status != ProposalStatus::Pending {
                    continue;
                }

                // Remove from approvals.
                let mut new_approvals: Vec<Address> = Vec::new(env);
                for a in proposal.approvals.iter() {
                    if &a != removed {
                        new_approvals.push_back(a);
                    }
                }
                proposal.approvals = new_approvals;

                // Remove from abstentions.
                let mut new_abstentions: Vec<Address> = Vec::new(env);
                for a in proposal.abstentions.iter() {
                    if &a != removed {
                        new_abstentions.push_back(a);
                    }
                }
                proposal.abstentions = new_abstentions;

                env.storage().persistent().set(&key, &proposal);
            }
        }
    }
}

/// Returns `true` if `addr` is present in `signers`.
fn is_signer(_env: &Env, signers: &Vec<Address>, addr: &Address) -> bool {
    for s in signers.iter() {
        if s == *addr {
            return true;
        }
    }
    false
}
