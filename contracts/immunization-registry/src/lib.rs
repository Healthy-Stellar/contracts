#![no_std]

//! # Immunization Registry Contract
//!
//! Manages vaccine records, vaccination series tracking, adverse events, and immunization history
//! for population health management and outbreak response.
//!
//! ## HIPAA Compliance
//!
//! **Access Control Safeguards:** Immunization provider authentication required for record updates.
//! Patient consent for vaccine record access. Public health authority access for epidemiological
//! queries. Adverse event reporting and reads restricted to the patient, the administering
//! provider and the regulator; per-lot adverse event queries are regulator-only. Registry data
//! access controlled per role.
//!
//! **Audit Controls:** Vaccine administration events logged with vaccine type, date, and provider.
//! Series completion events tracked. Adverse event reports captured with severity. Population
//! immunization coverage calculated from records. Audit trail enables vaccine safety monitoring.
//!
//! **Data Retention Policy:** Vaccine records retained indefinitely for lifetime immunity tracking.
//! Series status tracked with completion date. Adverse events retained for pharmacovigilance.
//! Exemptions and contraindications documented. Deregistration marks patient records as deleted
//! without removal.
//!
//! **Encryption/Integrity:** Vaccine type enumerations prevent invalid vaccines. Series status
//! tracking prevents duplicate administrations. Adverse event records store only a hash of the
//! encrypted off-chain description, a severity from a fixed set and a validated onset date.
//! Patient identity validated via address. Timestamps immutable once recorded.

#[cfg(test)]
mod test;
mod types;

use soroban_sdk::{
    contract, contractimpl, symbol_short, Address, BytesN, Env, IntoVal, String, Symbol, Vec,
};
use types::{
    AdverseEvent, DataKey, Error, LastDose, LotAdverseEvent, VaccineRecord, VaccineSeries,
};

/// Maximum length of a lot number, in bytes.
const MAX_LOT_LEN: usize = 64;

/// Maximum number of patients returned by one `get_patients_by_lot` page.
pub const MAX_LOT_PAGE: u32 = 100;

/// Maximum number of adverse events that can be recorded per immunization.
pub const MAX_ADVERSE_EVENTS: u32 = 20;

/// Adverse-event severities accepted by `record_adverse_event`.
pub const ADVERSE_EVENT_SEVERITIES: [&str; 4] = ["MILD", "MODERATE", "SEVERE", "LIFE_THREATENING"];

fn is_valid_severity(env: &Env, severity: &Symbol) -> bool {
    ADVERSE_EVENT_SEVERITIES
        .iter()
        .any(|s| *severity == Symbol::new(env, s))
}

/// Normalize a lot number so that `"EL9261"`, `"el9261 "` and `" El9261"`
/// map to the same lot: trims surrounding ASCII whitespace and upper-cases
/// ASCII letters.
fn normalize_lot(env: &Env, lot_number: &String) -> Result<String, Error> {
    let len = lot_number.len() as usize;
    if len == 0 || len > MAX_LOT_LEN {
        return Err(Error::InvalidLotNumber);
    }
    let mut buf = [0u8; MAX_LOT_LEN];
    lot_number.copy_into_slice(&mut buf[..len]);

    let mut start = 0;
    let mut end = len;
    while start < end && buf[start].is_ascii_whitespace() {
        start += 1;
    }
    while end > start && buf[end - 1].is_ascii_whitespace() {
        end -= 1;
    }
    if start == end {
        return Err(Error::InvalidLotNumber);
    }
    buf[start..end].make_ascii_uppercase();
    Ok(String::from_bytes(env, &buf[start..end]))
}

#[contract]
pub struct ImmunizationRegistry;

#[contractimpl]
impl ImmunizationRegistry {
    /// Configure the regulator/public-health authority and provider-registry
    /// contract address.
    ///
    /// Runs atomically as part of contract creation and cannot be called again,
    /// so an attacker cannot front-run deployment and choose the regulator.
    pub fn __constructor(env: Env, regulator: Address, provider_registry: Address) {
        ttl_config::extend_instance_ttl(&env);
        env.storage().instance().set(&DataKey::Regulator, &regulator);
        env.storage().instance().set(&DataKey::ProviderRegistry, &provider_registry);
    }

    /// Record an administered dose.
    ///
    /// - The same `(patient, cvx_code, dose_number)` can only be recorded once.
    /// - `dose_number` must be the previous dose for that `cvx_code` + 1, and
    ///   the administration date must be after the previous dose. Doses given
    ///   outside this registry (or catch-up schedules) can be recorded out of
    ///   sequence by passing a non-empty `override_reason`.
    /// - The lot number is normalized (trimmed, upper-cased) before storage.
    pub fn record_immunization(
        env: Env,
        record: VaccineRecord,
        override_reason: Option<String>,
    ) -> Result<u64, Error> {
        record.provider_id.require_auth();
        record.patient_id.require_auth();

        // Verify caller is a registered provider.
        let provider_registry: Address = env
            .storage()
            .instance()
            .get(&DataKey::ProviderRegistry)
            .ok_or(Error::NotInitialized)?;
        let is_registered: bool = env.invoke_contract(
            &provider_registry,
            &Symbol::new(&env, "is_provider"),
            soroban_sdk::vec![&env, record.provider_id.clone().into_val(&env)],
        );
        if !is_registered {
            return Err(Error::NotAuthorized);
        }

        // Validate dose_number is not zero
        if record.dose_number == 0 {
            return Err(Error::InvalidDoseNumber);
        }

        // Validate administration_date is not in the future
        let current_time = env.ledger().timestamp();
        if record.administration_date > current_time {
            return Err(Error::InvalidAdministrationDate);
        }

        // Validate vaccine is not expired at administration
        if record.administration_date > record.expiration_date {
            return Err(Error::VaccineExpired);
        }

        let mut record = record;
        record.lot_number = normalize_lot(&env, &record.lot_number)?;

        // Reject duplicate doses.
        let dose_key = DataKey::PatientDose(
            record.patient_id.clone(),
            record.cvx_code.clone(),
            record.dose_number,
        );
        if env.storage().persistent().has(&dose_key) {
            return Err(Error::DuplicateDose);
        }

        // Enforce dose sequence unless an override reason is supplied.
        let last_key = DataKey::PatientLastDose(record.patient_id.clone(), record.cvx_code.clone());
        let last: Option<LastDose> = env.storage().persistent().get(&last_key);
        let has_override = override_reason.as_ref().map_or(false, |r| !r.is_empty());
        if !has_override {
            let expected = last.as_ref().map_or(1, |l| l.dose_number.saturating_add(1));
            if record.dose_number != expected {
                return Err(Error::OutOfSequenceDose);
            }
            if let Some(ref l) = last {
                if record.administration_date <= l.administration_date {
                    return Err(Error::OutOfSequenceDose);
                }
            }
        }

        let count: u64 = env
            .storage()
            .instance()
            .get(&DataKey::ImmunizationCounter)
            .unwrap_or(0);
        let new_id = count + 1;
        env.storage()
            .instance()
            .set(&DataKey::ImmunizationCounter, &new_id);

        let record_key = DataKey::ImmunizationRecord(new_id);
        env.storage().persistent().set(&record_key, &record);
        ttl_config::extend_critical_ttl(&env, &record_key);

        let patient_records_key = DataKey::PatientImmunizations(record.patient_id.clone());
        let mut patient_records: Vec<u64> = env
            .storage()
            .persistent()
            .get(&patient_records_key)
            .unwrap_or(Vec::new(&env));
        patient_records.push_back(new_id);
        env.storage()
            .persistent()
            .set(&patient_records_key, &patient_records);
        ttl_config::extend_critical_ttl(&env, &patient_records_key);

        env.storage().persistent().set(&dose_key, &new_id);
        ttl_config::extend_critical_ttl(&env, &dose_key);
        if has_override {
            // Audit trail for out-of-sequence doses (ids only).
            env.events()
                .publish((symbol_short!("dose_ovr"), new_id), record.dose_number);
        }
        if last.as_ref().map_or(true, |l| record.dose_number > l.dose_number) {
            env.storage().persistent().set(
                &last_key,
                &LastDose {
                    dose_number: record.dose_number,
                    administration_date: record.administration_date,
                },
            );
            ttl_config::extend_critical_ttl(&env, &last_key);
        }

        // Per-lot index: one entry per dose plus a distinct-patient index, so
        // each write touches a constant number of ledger entries regardless
        // of lot size.
        let lot = record.lot_number.clone();
        let lot_count_key = DataKey::LotCount(lot.clone());
        let lot_count: u64 = env
            .storage()
            .persistent()
            .get(&lot_count_key)
            .unwrap_or(0);
        let lot_dose_key = DataKey::LotDose(lot.clone(), lot_count);
        env.storage().persistent().set(&lot_dose_key, &new_id);
        ttl_config::extend_critical_ttl(&env, &lot_dose_key);
        env.storage()
            .persistent()
            .set(&lot_count_key, &(lot_count + 1));
        ttl_config::extend_critical_ttl(&env, &lot_count_key);

        let lot_patient_key = DataKey::LotPatient(lot.clone(), record.patient_id.clone());
        if !env.storage().persistent().has(&lot_patient_key) {
            env.storage().persistent().set(&lot_patient_key, &true);
            ttl_config::extend_critical_ttl(&env, &lot_patient_key);
            let lot_patient_count_key = DataKey::LotPatientCount(lot.clone());
            let patient_count: u64 = env
                .storage()
                .persistent()
                .get(&lot_patient_count_key)
                .unwrap_or(0);
            let lot_patient_at_key = DataKey::LotPatientAt(lot.clone(), patient_count);
            env.storage()
                .persistent()
                .set(&lot_patient_at_key, &record.patient_id);
            ttl_config::extend_critical_ttl(&env, &lot_patient_at_key);
            env.storage()
                .persistent()
                .set(&lot_patient_count_key, &(patient_count + 1));
            ttl_config::extend_critical_ttl(&env, &lot_patient_count_key);
        }

        env.events().publish(
            (
                symbol_short!("immunize"),
                record.patient_id.clone(),
                record.provider_id.clone(),
            ),
            (new_id, record.vaccine_name.clone(), record.cvx_code.clone()),
        );

        Ok(new_id)
    }

    /// Return a page of the distinct patients who received a dose from
    /// `lot_number`, for recall tracing. Patients are returned in the order
    /// they were first vaccinated from the lot, starting at index `cursor`;
    /// `limit` is capped at `MAX_LOT_PAGE`. Use `get_lot_patient_count` to
    /// know when to stop. Restricted to the configured regulator/public-health
    /// authority.
    pub fn get_patients_by_lot(
        env: Env,
        lot_number: String,
        requester: Address,
        cursor: u64,
        limit: u32,
    ) -> Result<Vec<Address>, Error> {
        Self::require_regulator(&env, &requester)?;
        let lot = normalize_lot(&env, &lot_number)?;

        let lot_patient_count_key = DataKey::LotPatientCount(lot.clone());
        let total: u64 = env
            .storage()
            .persistent()
            .get(&lot_patient_count_key)
            .unwrap_or(0);
        ttl_config::extend_critical_ttl_if_exists(&env, &lot_patient_count_key);
        let limit = if limit == 0 || limit > MAX_LOT_PAGE {
            MAX_LOT_PAGE
        } else {
            limit
        };
        let end = total.min(cursor.saturating_add(limit as u64));

        let mut patients: Vec<Address> = Vec::new(&env);
        let mut i = cursor;
        while i < end {
            let lot_patient_at_key = DataKey::LotPatientAt(lot.clone(), i);
            if let Some(patient) = env
                .storage()
                .persistent()
                .get::<DataKey, Address>(&lot_patient_at_key)
            {
                ttl_config::extend_critical_ttl_if_exists(&env, &lot_patient_at_key);
                patients.push_back(patient);
            }
            i += 1;
        }

        Ok(patients)
    }

    /// Number of distinct patients vaccinated from `lot_number`. Regulator only.
    pub fn get_lot_patient_count(
        env: Env,
        lot_number: String,
        requester: Address,
    ) -> Result<u64, Error> {
        Self::require_regulator(&env, &requester)?;
        let lot = normalize_lot(&env, &lot_number)?;
        let key = DataKey::LotPatientCount(lot);
        let count: u64 = env.storage().persistent().get(&key).unwrap_or(0);
        ttl_config::extend_critical_ttl_if_exists(&env, &key);
        Ok(count)
    }

    /// Number of doses administered from `lot_number`. Regulator only.
    pub fn get_lot_dose_count(
        env: Env,
        lot_number: String,
        requester: Address,
    ) -> Result<u64, Error> {
        Self::require_regulator(&env, &requester)?;
        let lot = normalize_lot(&env, &lot_number)?;
        let key = DataKey::LotCount(lot);
        let count: u64 = env.storage().persistent().get(&key).unwrap_or(0);
        ttl_config::extend_critical_ttl_if_exists(&env, &key);
        Ok(count)
    }

    fn require_regulator(env: &Env, requester: &Address) -> Result<(), Error> {
        requester.require_auth();
        let regulator: Address = env
            .storage()
            .instance()
            .get(&DataKey::Regulator)
            .ok_or(Error::NotInitialized)?;
        if *requester != regulator {
            return Err(Error::NotAuthorized);
        }
        Ok(())
    }

    /// Record an adverse event following immunization `immunization_id`.
    ///
    /// - `reporter` must be the patient, the administering provider or the
    ///   regulator.
    /// - `description_hash` is the hash of (or reference to) the encrypted
    ///   off-chain description; no free text is stored.
    /// - `severity` must be one of `ADVERSE_EVENT_SEVERITIES`.
    /// - `onset_date` must satisfy `administration_date <= onset_date <= now`.
    /// - At most `MAX_ADVERSE_EVENTS` events can be recorded per immunization.
    pub fn record_adverse_event(
        env: Env,
        immunization_id: u64,
        reporter: Address,
        description_hash: BytesN<32>,
        severity: Symbol,
        onset_date: u64,
    ) -> Result<(), Error> {
        ttl_config::extend_instance_ttl(&env);
        reporter.require_auth();

        let record = Self::load_record(&env, immunization_id)?;
        if !Self::is_record_party(&env, &record, &reporter) {
            return Err(Error::NotAuthorized);
        }

        if onset_date < record.administration_date || onset_date > env.ledger().timestamp() {
            return Err(Error::InvalidOnsetDate);
        }
        if !is_valid_severity(&env, &severity) {
            return Err(Error::InvalidSeverity);
        }

        let adverse_events_key = DataKey::AdverseEvents(immunization_id);
        let mut events: Vec<AdverseEvent> = env
            .storage()
            .persistent()
            .get(&adverse_events_key)
            .unwrap_or(Vec::new(&env));
        if events.len() >= MAX_ADVERSE_EVENTS {
            return Err(Error::TooManyAdverseEvents);
        }

        let event = AdverseEvent {
            reporter: reporter.clone(),
            description_hash,
            severity: severity.clone(),
            onset_date,
        };
        events.push_back(event.clone());
        env.storage()
            .persistent()
            .set(&adverse_events_key, &events);
        ttl_config::extend_critical_ttl(&env, &adverse_events_key);

        // Per-lot index so the regulator can review reactions during a recall.
        let lot = record.lot_number;
        let lot_count_key = DataKey::LotAdverseEventCount(lot.clone());
        let lot_count: u64 = env
            .storage()
            .persistent()
            .get(&lot_count_key)
            .unwrap_or(0);
        let lot_event_key = DataKey::LotAdverseEventAt(lot, lot_count);
        env.storage().persistent().set(
            &lot_event_key,
            &LotAdverseEvent {
                immunization_id,
                event,
            },
        );
        ttl_config::extend_critical_ttl(&env, &lot_event_key);
        env.storage()
            .persistent()
            .set(&lot_count_key, &(lot_count + 1));
        ttl_config::extend_critical_ttl(&env, &lot_count_key);

        env.events().publish(
            (symbol_short!("adv_event"), immunization_id, reporter),
            (severity, onset_date),
        );

        Ok(())
    }

    /// Return the adverse events recorded for `immunization_id`. Restricted to
    /// the patient, the administering provider and the regulator.
    pub fn get_adverse_events(
        env: Env,
        immunization_id: u64,
        requester: Address,
    ) -> Result<Vec<AdverseEvent>, Error> {
        requester.require_auth();

        let record = Self::load_record(&env, immunization_id)?;
        if !Self::is_record_party(&env, &record, &requester) {
            return Err(Error::NotAuthorized);
        }

        let adverse_events_key = DataKey::AdverseEvents(immunization_id);
        let events: Vec<AdverseEvent> = env
            .storage()
            .persistent()
            .get(&adverse_events_key)
            .unwrap_or(Vec::new(&env));
        ttl_config::extend_critical_ttl_if_exists(&env, &adverse_events_key);
        Ok(events)
    }

    /// Return a page of the adverse events reported against doses from
    /// `lot_number`, in the order they were recorded, starting at index
    /// `cursor`. `limit` is capped at `MAX_LOT_PAGE`; use
    /// `get_lot_adverse_event_count` to know when to stop. Regulator only.
    pub fn get_adverse_events_by_lot(
        env: Env,
        lot_number: String,
        requester: Address,
        cursor: u64,
        limit: u32,
    ) -> Result<Vec<LotAdverseEvent>, Error> {
        Self::require_regulator(&env, &requester)?;
        let lot = normalize_lot(&env, &lot_number)?;

        let lot_count_key = DataKey::LotAdverseEventCount(lot.clone());
        let total: u64 = env
            .storage()
            .persistent()
            .get(&lot_count_key)
            .unwrap_or(0);
        ttl_config::extend_critical_ttl_if_exists(&env, &lot_count_key);
        let limit = if limit == 0 || limit > MAX_LOT_PAGE {
            MAX_LOT_PAGE
        } else {
            limit
        };
        let end = total.min(cursor.saturating_add(limit as u64));

        let mut events: Vec<LotAdverseEvent> = Vec::new(&env);
        let mut i = cursor;
        while i < end {
            let lot_event_key = DataKey::LotAdverseEventAt(lot.clone(), i);
            if let Some(event) = env
                .storage()
                .persistent()
                .get::<DataKey, LotAdverseEvent>(&lot_event_key)
            {
                ttl_config::extend_critical_ttl_if_exists(&env, &lot_event_key);
                events.push_back(event);
            }
            i += 1;
        }

        Ok(events)
    }

    /// Number of adverse events reported against doses from `lot_number`.
    /// Regulator only.
    pub fn get_lot_adverse_event_count(
        env: Env,
        lot_number: String,
        requester: Address,
    ) -> Result<u64, Error> {
        Self::require_regulator(&env, &requester)?;
        let lot = normalize_lot(&env, &lot_number)?;
        let key = DataKey::LotAdverseEventCount(lot);
        let count: u64 = env.storage().persistent().get(&key).unwrap_or(0);
        ttl_config::extend_critical_ttl_if_exists(&env, &key);
        Ok(count)
    }

    fn load_record(env: &Env, immunization_id: u64) -> Result<VaccineRecord, Error> {
        let record_key = DataKey::ImmunizationRecord(immunization_id);
        let record: VaccineRecord = env
            .storage()
            .persistent()
            .get(&record_key)
            .ok_or(Error::RecordNotFound)?;
        ttl_config::extend_critical_ttl_if_exists(env, &record_key);
        Ok(record)
    }

    /// True if `addr` is the record's patient, its provider or the regulator.
    fn is_record_party(env: &Env, record: &VaccineRecord, addr: &Address) -> bool {
        let regulator: Option<Address> = env.storage().instance().get(&DataKey::Regulator);
        *addr == record.provider_id
            || *addr == record.patient_id
            || regulator.map(|r| *addr == r).unwrap_or(false)
    }

    pub fn get_immunization_history(
        env: Env,
        patient_id: Address,
        requester: Address,
    ) -> Result<Vec<VaccineRecord>, Error> {
        requester.require_auth();
        if requester != patient_id {
            return Err(Error::NotAuthorized);
        }

        let patient_immunizations_key = DataKey::PatientImmunizations(patient_id);
        let record_ids: Vec<u64> = env
            .storage()
            .persistent()
            .get(&patient_immunizations_key)
            .unwrap_or(Vec::new(&env));
        ttl_config::extend_critical_ttl_if_exists(&env, &patient_immunizations_key);

        let mut history: Vec<VaccineRecord> = Vec::new(&env);
        for id in record_ids {
            let record_key = DataKey::ImmunizationRecord(id);
            if let Some(record) = env.storage().persistent().get(&record_key) {
                ttl_config::extend_critical_ttl_if_exists(&env, &record_key);
                history.push_back(record);
            }
        }

        Ok(history)
    }

    pub fn register_vaccine_series(
        env: Env,
        patient_id: Address,
        series_name: String,
        cvx_code: String,
        doses_required: u32,
        schedule_hash: BytesN<32>,
    ) -> Result<(), Error> {
        patient_id.require_auth();

        let series = VaccineSeries {
            series_name: series_name.clone(),
            cvx_code: cvx_code.clone(),
            doses_required,
            schedule_hash,
        };

        let series_key = DataKey::PatientVaccineSeries(patient_id.clone());
        let mut series_list: Vec<VaccineSeries> = env
            .storage()
            .persistent()
            .get(&series_key)
            .unwrap_or(Vec::new(&env));
        series_list.push_back(series);
        env.storage().persistent().set(&series_key, &series_list);
        ttl_config::extend_critical_ttl(&env, &series_key);

        env.events().publish(
            (symbol_short!("vac_ser"), patient_id, cvx_code),
            (series_name, doses_required),
        );

        Ok(())
    }

    pub fn check_due_vaccines(
        env: Env,
        patient_id: Address,
        requester: Address,
        _current_date: u64,
    ) -> Result<Vec<VaccineSeries>, Error> {
        requester.require_auth();
        if requester != patient_id {
            return Err(Error::NotAuthorized);
        }
        // For the sake of this functionality without complex date logic in the smart contract,
        // we determine if a series is due by counting the number of records a patient has
        // for that series (matched by a heuristic, like cvx_code or sequence counting).
        // A simple approach is returning series that have doses_required > currently administered doses.

        let series_key = DataKey::PatientVaccineSeries(patient_id.clone());
        let series_list: Vec<VaccineSeries> = env
            .storage()
            .persistent()
            .get(&series_key)
            .unwrap_or(Vec::new(&env));
        ttl_config::extend_critical_ttl_if_exists(&env, &series_key);

        let patient_immunizations_key = DataKey::PatientImmunizations(patient_id.clone());
        let record_ids: Vec<u64> = env
            .storage()
            .persistent()
            .get(&patient_immunizations_key)
            .unwrap_or(Vec::new(&env));
        ttl_config::extend_critical_ttl_if_exists(&env, &patient_immunizations_key);

        let mut due_series: Vec<VaccineSeries> = Vec::new(&env);

        for series in series_list {
            // Match administered doses to the series by CVX code, not vaccine name, so
            // brand names and combination vaccines administered under the same CVX code
            // are counted correctly.
            let mut administered_doses = 0;
            for id in record_ids.clone() {
                let record_key = DataKey::ImmunizationRecord(id);
                if let Some(record) = env
                    .storage()
                    .persistent()
                    .get::<DataKey, VaccineRecord>(&record_key)
                {
                    ttl_config::extend_critical_ttl_if_exists(&env, &record_key);
                    if record.cvx_code == series.cvx_code {
                        administered_doses += 1;
                    }
                }
            }

            if administered_doses < series.doses_required {
                due_series.push_back(series);
            }
        }

        Ok(due_series)
    }
}
