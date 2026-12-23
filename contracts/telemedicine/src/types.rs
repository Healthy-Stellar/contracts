use soroban_sdk::{contracterror, contracttype, Address, BytesN, String, Symbol};

#[contracterror]
#[derive(Copy, Clone, Debug, Eq, PartialEq, PartialOrd, Ord)]
#[repr(u32)]
pub enum Error {
    NotAuthorized = 1,
    VisitNotFound = 2,
    InvalidStatusTransition = 3,
    IneligibleLocation = 4,
    SessionExpired = 5,
    InvalidSessionToken = 6,
    SessionAlreadyUsed = 7,
    ProviderNotLicensed = 8,
    PolicyNotFound = 9,
    LicenseExpired = 10,
    CrossStateNotPermitted = 11,
    /// Recording metadata cannot be stored without explicit patient consent
    RecordingConsentRequired = 12,
    /// Prescribing is only allowed during an active (InProgress) session
    SessionNotActive = 13,
    /// Provider lacks a valid license in the patient's jurisdiction for prescribing
    ProviderNotLicensedInPatientState = 14,
    /// Controlled substance requires in-person visit per jurisdiction policy
    ControlledSubstanceRequiresInPerson = 15,
    /// Provider has exceeded the allowed session-creation rate limit
    RateLimitExceeded = 16,
    /// Provider is not registered in the provider registry
    ProviderNotRegistered = 17,
    /// Caller is not a credentialed/verified provider; admin co-signature required
    ProviderNotVerified = 18,
    /// Patient has not attested their location for this visit
    PatientLocationNotConfirmed = 19,
    /// Session start is outside the allowed window around the scheduled time
    OutsideScheduledWindow = 20,
    /// There is no session record to consume for this visit
    SessionRecordNotFound = 21,
}

/// On-chain record of a provider's license in a given jurisdiction (state/region).
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProviderLicense {
    pub provider_id: Address,
    /// ISO 3166-2 subdivision code, e.g. "US-NY"
    pub jurisdiction: String,
    pub license_number: String,
    /// Unix timestamp; 0 = no expiry
    pub valid_until: u64,
    pub active: bool,
}

/// Jurisdiction policy: whether cross-state practice is permitted and which
/// compact memberships apply.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct JurisdictionPolicy {
    /// The patient's jurisdiction
    pub jurisdiction: String,
    /// If true, providers licensed in any compact-member state may practice here
    pub allows_compact: bool,
    /// Comma-separated list of compact-member state codes, e.g. "US-NY,US-CA"
    pub compact_members: String,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum VisitStatus {
    Scheduled,
    InProgress,
    Completed,
    Cancelled,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct VirtualVisit {
    pub visit_id: u64,
    pub patient_id: Address,
    pub provider_id: Address,
    pub scheduled_time: u64,
    pub visit_type: Symbol,
    pub platform: Symbol,
    pub status: VisitStatus,
    pub session_start: Option<u64>,
    pub session_end: Option<u64>,
    /// Patient-attested location. Empty until the patient confirms via
    /// `confirm_location`; never set from provider-supplied arguments.
    pub patient_location: String,
    /// True once the patient has attested `patient_location` on-chain.
    pub location_confirmed: bool,
    pub consent_documented: bool,
    /// Explicit per-session recording consent (HIPAA). None = not yet decided.
    pub recording_consent: Option<bool>,
}

impl VirtualVisit {
    /// Returns true when the patient has attested their location and a
    /// session may be started (subject to licensure checks).
    pub fn is_location_confirmed(&self) -> bool {
        self.location_confirmed
    }
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EligibilityResult {
    pub is_eligible: bool,
    pub reason: String,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PrescriptionRequest {
    pub medication_name: String,
    pub dosage: String,
    pub frequency: String,
    pub duration_days: u32,
    /// Whether this is a controlled substance (DEA schedule I–V).
    /// When true, stricter in-person requirements apply per jurisdiction policy.
    pub is_controlled_substance: bool,
}

/// Stored prescription record. Keeps the patient and prescriber so that
/// reads can be authorized to those parties (and authorized pharmacies).
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Prescription {
    pub rx_id: u64,
    pub patient_id: Address,
    pub prescriber_id: Address,
    pub medication_name: String,
    pub dosage: String,
    pub frequency: String,
    pub duration_days: u32,
    pub is_controlled_substance: bool,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SessionRecord {
    pub visit_id: u64,
    pub caller: Address,
    pub expires_at: u64,
    pub used: bool,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProviderSessionWindow {
    /// Number of sessions created in current window
    pub session_count: u32,
    /// Timestamp when the current window started
    pub window_start: u64,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RateLimitConfig {
    /// Maximum sessions per provider per window (in seconds)
    pub max_sessions_per_window: u32,
    /// Window duration in seconds (default: 86400 = 24 hours)
    pub window_duration_secs: u64,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum DataKey {
    VirtualVisit(u64),
    VisitCount,
    Session(u64),
    /// (provider_id, jurisdiction) -> ProviderLicense
    LicenseRegistry(Address, String),
    /// jurisdiction -> JurisdictionPolicy
    JurisdictionPolicy(String),
    /// jurisdiction -> bool (true = requires in-person for controlled substances)
    ControlledSubstancePolicy(String),
    /// Global rate-limit configuration for session creation
    RateLimitConfig,
    /// provider_id -> current rate-limit window state
    ProviderSessionWindow(Address),
    /// Address of the external provider registry contract
    ProviderRegistryAddress,
    /// Address of the stored admin
    Admin,
    /// rx_id -> Prescription
    Prescription(u64),
    /// Running counter for prescription IDs
    PrescriptionCount,
    /// pharmacy address -> bool (true = authorized to read prescriptions)
    AuthorizedPharmacy(Address),
}
