/// Current event schema version emitted in every event's `version` field.
///
/// Bump this constant when the shape of any event changes in a breaking way so
/// that indexers can gate on the version tag instead of guessing the schema.
pub const EVENT_VERSION: u32 = 1;

/// Naming convention for contract event topics
/// ─────────────────────────────────────────────
///
/// All contracts MUST follow this layout for the four Soroban event topics:
///
///   topic[0]  – `Symbol` – snake_case module / domain name  (e.g. "allergy", "imaging")
///   topic[1]  – `Symbol` – snake_case action name           (e.g. "recorded", "scheduled")
///   topic[2]  – `u32`    – schema version == `EVENT_VERSION`
///   topic[3]  – `u64`    – primary entity ID (record_id, order_id, claim_id, …)
///                          or `0` when no numeric entity ID applies
///
/// The event data payload MUST NOT contain PII:
///   * No raw names, diagnosis codes, procedure details, or free-text fields.
///   * Address fields are allowed (they are already public on-chain).
///   * All clinical content MUST be represented as a `BytesN<32>` hash.
///
/// Using `#[contractevent]` structs is the required form.  Raw
/// `env.events().publish()` calls are deprecated and MUST be replaced.
///
/// Example struct:
/// ```
/// #[contractevent]
/// pub struct AllergyRecorded {
///     pub version:    u32,       // always EVENT_VERSION
///     pub allergy_id: u64,
///     pub patient_id: Address,   // public identity, not PII
/// }
/// ```
pub const _NAMING_CONVENTION_DOC: &str = "";

/// Redaction rule for clinical events
/// ───────────────────────────────────
///
/// Events are public, indexed by every RPC and indexer, and cannot be
/// deleted.  A patient address MUST NOT be published together with a
/// clinical value, nor with an event name that is itself a diagnosis
/// (e.g. mental-health `session_recorded`, `symptom_tracked`).
///
/// Event payloads and topics therefore contain only:
///   * record ids / content hashes,
///   * actor roles (provider, admin, …),
///   * a per-contract salted pseudonym when a patient correlator is needed.
///
/// Use [`emit_redacted`] to publish such events.  Its parameters are typed
/// (`u64`, `BytesN<32>`, `Symbol`, `Option<BytesN<32>>`), so an `Address` or
/// any other free-form value cannot be passed as event data, and it refuses
/// the condition-revealing topic names in [`FORBIDDEN_TOPICS`].  The rule is
/// therefore enforced at a single choke point.

use soroban_sdk::{xdr::ToXdr, Address, Bytes, BytesN, Env, Symbol};

/// Topic names that reveal a diagnosis on their own and must never be
/// published, whatever the payload (see `EVENTS.md`).
pub const FORBIDDEN_TOPICS: [&str; 3] = ["session_recorded", "symptom_tracked", "outcomes_tracked"];

/// Emit a redacted clinical event.
///
/// * `topic`        – event discriminator (topic[0]); must not be a diagnosis
/// * `record_id`    – primary record identifier (topic[2])
/// * `content_hash` – commitment to the clinical content of the event
/// * `actor_role`   – role of the caller (e.g. `provider`, `patient`, `system`)
/// * `pseudonym`    – optional per-contract salted patient correlator
///
/// Published shape:
///
/// ```text
/// topics: (topic: Symbol, EVENT_VERSION: u32, record_id: u64)
/// data:   (content_hash: BytesN<32>, actor_role: Symbol, pseudonym: Option<BytesN<32>>)
/// ```
///
/// Panics if `topic` is one of [`FORBIDDEN_TOPICS`].
pub fn emit_redacted(
    env: &Env,
    topic: Symbol,
    record_id: u64,
    content_hash: BytesN<32>,
    actor_role: Symbol,
    pseudonym: Option<BytesN<32>>,
) {
    for forbidden in FORBIDDEN_TOPICS.iter() {
        if topic == Symbol::new(env, forbidden) {
            panic!("emit_redacted: condition-revealing event topic is not allowed");
        }
    }

    let topics = (topic, EVENT_VERSION, record_id);
    #[allow(deprecated)]
    env.events()
        .publish(topics, (content_hash, actor_role, pseudonym));
}

/// Derive a per-contract salted pseudonym for a patient address.
///
/// The salt is contract-specific so the same patient cannot be correlated
/// across contracts.  The result is a `BytesN<32>` suitable for the
/// `pseudonym` argument of [`emit_redacted`].  The salt must not be emitted
/// or recoverable from public on-chain data, otherwise the pseudonym can be
/// recomputed for any known address.
pub fn patient_pseudonym(env: &Env, contract_salt: &Symbol, patient: &Address) -> BytesN<32> {
    let mut data = Bytes::new(env);
    data.append(&contract_salt.clone().to_xdr(env));
    data.append(&patient.clone().to_xdr(env));
    env.crypto().sha256(&data).into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use soroban_sdk::{
        contract, contractimpl, testutils::Address as _, testutils::Events as _, vec, IntoVal,
    };

    /// Minimal contract so events can be published from a contract context.
    #[contract]
    struct EventsTestContract;

    #[contractimpl]
    impl EventsTestContract {
        pub fn noop() {}
    }

    #[test]
    fn emit_redacted_publishes_exact_topics_and_data() {
        let env = Env::default();
        let contract = env.register(EventsTestContract, ());
        let content_hash = BytesN::from_array(&env, &[7; 32]);
        let pseudonym = BytesN::from_array(&env, &[9; 32]);

        env.as_contract(&contract, || {
            emit_redacted(
                &env,
                Symbol::new(&env, "referral_created"),
                42,
                content_hash.clone(),
                Symbol::new(&env, "provider"),
                Some(pseudonym.clone()),
            );
        });

        assert_eq!(
            env.events().all(),
            vec![
                &env,
                (
                    contract.clone(),
                    (Symbol::new(&env, "referral_created"), EVENT_VERSION, 42u64).into_val(&env),
                    (
                        content_hash,
                        Symbol::new(&env, "provider"),
                        Some(pseudonym),
                    )
                        .into_val(&env),
                ),
            ]
        );
    }

    #[test]
    fn emit_redacted_publishes_none_pseudonym() {
        let env = Env::default();
        let contract = env.register(EventsTestContract, ());
        let content_hash = BytesN::from_array(&env, &[1; 32]);

        env.as_contract(&contract, || {
            emit_redacted(
                &env,
                Symbol::new(&env, "referral_accepted"),
                1,
                content_hash.clone(),
                Symbol::new(&env, "provider"),
                None,
            );
        });

        let none: Option<BytesN<32>> = None;
        assert_eq!(
            env.events().all(),
            vec![
                &env,
                (
                    contract.clone(),
                    (Symbol::new(&env, "referral_accepted"), EVENT_VERSION, 1u64).into_val(&env),
                    (content_hash, Symbol::new(&env, "provider"), none).into_val(&env),
                ),
            ]
        );
    }

    #[test]
    #[should_panic(expected = "condition-revealing event topic")]
    fn emit_redacted_rejects_condition_revealing_topic() {
        let env = Env::default();
        let contract = env.register(EventsTestContract, ());
        env.as_contract(&contract, || {
            emit_redacted(
                &env,
                Symbol::new(&env, "session_recorded"),
                1,
                BytesN::from_array(&env, &[0; 32]),
                Symbol::new(&env, "provider"),
                None,
            );
        });
    }

    #[test]
    fn patient_pseudonym_depends_on_salt_and_patient() {
        let env = Env::default();
        let patient = Address::generate(&env);
        let other = Address::generate(&env);
        let salt_a = Symbol::new(&env, "referral");
        let salt_b = Symbol::new(&env, "telemedicine");

        let p1 = patient_pseudonym(&env, &salt_a, &patient);
        assert_eq!(p1, patient_pseudonym(&env, &salt_a, &patient));
        assert_ne!(p1, patient_pseudonym(&env, &salt_b, &patient));
        assert_ne!(p1, patient_pseudonym(&env, &salt_a, &other));
    }
}
