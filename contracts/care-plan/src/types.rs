use shared::privacy::EncryptedEnvelopeRef;
use soroban_sdk::{contracterror, contracttype, Address, BytesN, Symbol, Vec};

// -----------------------------------------------------------------------
// Error types
// -----------------------------------------------------------------------

#[contracterror]
#[derive(Copy, Clone, Debug, Eq, PartialEq, PartialOrd, Ord)]
#[repr(u32)]
pub enum Error {
    Unauthorized = 1,
    CarePlanNotFound = 2,
    GoalNotFound = 3,
    InterventionNotFound = 4,
    BarrierNotFound = 5,
    ReviewNotFound = 6,
    GoalAlreadyAchieved = 7,
    GoalDiscontinued = 8,
    BarrierAlreadyResolved = 9,
    ReviewAlreadyConducted = 10,
    CarePlanClosed = 11,
    /// The care team already holds the maximum number of members.
    CareTeamFull = 12,
    /// The address is already on the plan's care team.
    AlreadyTeamMember = 13,
    /// The address is not on the plan's care team.
    TeamMemberNotFound = 14,
    /// A condition or goal reference is not a valid encrypted envelope reference.
    InvalidEncryptedRef = 15,
    /// The plan owner or the patient cannot be added as a care-team member.
    InvalidTeamMember = 16,
    /// An event date is before the plan's start date or after the current ledger time.
    InvalidDate = 17,
    /// The review frequency is zero, or the next review date overflows.
    InvalidSchedule = 18,
    /// The goal already holds the maximum number of progress entries.
    GoalProgressFull = 19,
    /// The plan already indexes the maximum number of goals, interventions, barriers or reviews.
    PlanIndexFull = 20,
}

// -----------------------------------------------------------------------
// Enums
// -----------------------------------------------------------------------

/// Lifecycle status of a care goal.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum GoalStatus {
    /// Goal is active and being worked on.
    Active,
    /// Goal is progressing as expected.
    OnTrack,
    /// Goal is at risk of not being met.
    AtRisk,
    /// Goal has been successfully achieved.
    Achieved,
    /// Goal has been discontinued.
    Discontinued,
}

/// Lifecycle status of a care plan.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum CarePlanStatus {
    /// Care plan is active.
    Active,
    /// Care plan is under review.
    UnderReview,
    /// Care plan has been completed.
    Completed,
    /// Care plan has been discontinued.
    Discontinued,
}

// -----------------------------------------------------------------------
// Core structs
// -----------------------------------------------------------------------

/// A single progress entry logged against a care goal.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProgressEntry {
    pub goal_id: u64,
    pub patient_id: Address,
    /// Encrypted reference to the patient-entered value; never plaintext.
    pub current_value: EncryptedEnvelopeRef,
    /// Encrypted reference to the patient-entered note; never plaintext.
    pub progress_note: EncryptedEnvelopeRef,
    pub recorded_date: u64,
}

/// A care goal associated with a care plan.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CareGoal {
    pub goal_id: u64,
    pub care_plan_id: u64,
    /// Encrypted reference to the goal description.
    pub description: EncryptedEnvelopeRef,
    /// Encrypted reference to the target value (e.g. an HbA1c threshold).
    pub target_value: Option<EncryptedEnvelopeRef>,
    pub target_date: u64,
    pub priority: Symbol,
    pub status: GoalStatus,
    pub achievement_date: Option<u64>,
    pub outcome_notes: Option<EncryptedEnvelopeRef>,
    pub created_by: Address,
    pub created_at: u64,
}

/// An intervention associated with a care plan.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Intervention {
    pub intervention_id: u64,
    pub care_plan_id: u64,
    pub intervention_type: Symbol,
    /// Encrypted reference to the intervention description.
    pub description: EncryptedEnvelopeRef,
    /// Encrypted reference to the intervention frequency.
    pub frequency: EncryptedEnvelopeRef,
    /// patient | provider | caregiver
    pub responsible_party: Symbol,
    pub assigned_by: Address,
    pub created_at: u64,
}

/// A barrier to care plan progress.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Barrier {
    pub barrier_id: u64,
    pub care_plan_id: u64,
    pub reporter: Address,
    pub barrier_type: Symbol,
    /// Encrypted reference to the barrier description (may describe social circumstances).
    pub description: EncryptedEnvelopeRef,
    pub identified_date: u64,
    pub resolved: bool,
    /// Encrypted reference to the resolution note.
    pub resolution: Option<EncryptedEnvelopeRef>,
    pub resolution_date: Option<u64>,
    pub resolved_by: Option<Address>,
}

/// A scheduled review of a care plan.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CareReview {
    pub review_id: u64,
    pub care_plan_id: u64,
    pub scheduled_by: Address,
    pub review_date: u64,
    pub review_type: Symbol,
    pub conducted: bool,
    pub review_notes_hash: Option<BytesN<32>>,
    /// Encrypted references to the modifications made at this review.
    pub plan_modifications: Vec<EncryptedEnvelopeRef>,
    pub continue_plan: bool,
    pub conducted_by: Option<Address>,
    pub conducted_at: Option<u64>,
}

/// A care team member assigned to a care plan.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CareTeamMember {
    pub care_plan_id: u64,
    pub team_member: Address,
    pub role: Symbol,
    /// Encrypted references to the member's responsibilities.
    pub responsibilities: Vec<EncryptedEnvelopeRef>,
    pub assigned_by: Address,
    pub assigned_at: u64,
}

/// The top-level care plan record.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CarePlan {
    pub care_plan_id: u64,
    pub patient_id: Address,
    pub provider_id: Address,
    /// chronic_disease | post_op | preventive | palliative
    pub plan_type: Symbol,
    /// Encrypted references to the plan's conditions; diagnoses are never stored in plaintext.
    pub conditions: Vec<EncryptedEnvelopeRef>,
    /// Encrypted references to the plan's initial goals.
    pub goals: Vec<EncryptedEnvelopeRef>,
    pub start_date: u64,
    pub review_frequency_days: u32,
    pub status: CarePlanStatus,
    pub next_review_date: u64,
    pub last_review_date: Option<u64>,
    pub created_at: u64,
}

/// Summary returned by get_care_plan_summary.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CarePlanSummary {
    pub care_plan_id: u64,
    pub patient_id: Address,
    pub plan_type: Symbol,
    pub active_goals: Vec<CareGoal>,
    pub interventions: Vec<Intervention>,
    pub care_team: Vec<CareTeamMember>,
    pub barriers: Vec<Barrier>,
    pub last_review_date: Option<u64>,
    pub next_review_date: u64,
}

// -----------------------------------------------------------------------
// Storage keys
// -----------------------------------------------------------------------

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum DataKey {
    /// Auto-increment counter for care plans.
    CarePlanCounter,
    /// Auto-increment counter for goals.
    GoalCounter,
    /// Auto-increment counter for interventions.
    InterventionCounter,
    /// Auto-increment counter for barriers.
    BarrierCounter,
    /// Auto-increment counter for reviews.
    ReviewCounter,
    /// care_plan_id -> CarePlan
    CarePlan(u64),
    /// goal_id -> CareGoal
    Goal(u64),
    /// goal_id -> number of progress entries recorded so far
    GoalProgressCount(u64),
    /// (goal_id, seq) -> ProgressEntry, seq ranges over 0..GoalProgressCount(goal_id)
    GoalProgress(u64, u32),
    /// intervention_id -> Intervention
    Intervention(u64),
    /// barrier_id -> Barrier
    Barrier(u64),
    /// review_id -> CareReview
    Review(u64),
    /// care_plan_id -> Vec<u64> (goal ids)
    PlanGoals(u64),
    /// care_plan_id -> Vec<u64> (intervention ids)
    PlanInterventions(u64),
    /// care_plan_id -> Vec<u64> (barrier ids)
    PlanBarriers(u64),
    /// care_plan_id -> Vec<u64> (review ids)
    PlanReviews(u64),
    /// care_plan_id -> Vec<CareTeamMember>
    PlanCareTeam(u64),
    /// patient_id -> Vec<u64> (care plan ids)
    PatientPlans(Address),
}
