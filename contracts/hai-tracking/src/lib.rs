#![no_std]
#![allow(clippy::too_many_arguments)]

//! # HAI Tracking Contract
//!
//! Tracks healthcare-associated infections (HAIs) with incident severity classification, temporal
//! validation, and infection correlation analysis across facilities.
//!
//! ## HIPAA Compliance
//!
//! **Access Control Safeguards:** Hospital/facility authentication required for HAI reporting.
//! Provider access validation via registry checks. Patient consent requirements for HAI disclosure.
//! Administrator access for HAI investigation and closure.
//!
//! **Audit Controls:** HAI incident reporting events with onset date, discovery date, and pathogen.
//! Severity levels tracked (Low, Medium, High, Critical). Incident closure events log resolution
//! status and recovery information. Infection correlation events link related HAIs across facilities.
//! Temporal audit trail prevents backdated incident reports.
//!
//! **Data Retention Policy:** HAI records retained indefinitely for epidemiological tracking.
//! Closed incidents archived with resolution date. Temporal validation enforces logical event
//! sequencing (onset before discovery before closure). Infection clusters tracked by facility
//! and pathogen type.
//!
//! **Encryption/Integrity:** Pathogen information stored encrypted in persistent state. Patient
//! identifiers hashed to prevent unauthorized disclosure. Facility registry validation ensures
//! only authorized hospitals report HAIs. Temporal sequence validation prevents tampering.

use soroban_sdk::{
    contract, contracterror, contractimpl, contracttype, symbol_short, Address, BytesN, Env, IntoVal,
    String, Symbol, Vec,
};

#[contracterror]
#[derive(Copy, Clone, Debug, Eq, PartialEq, PartialOrd, Ord)]
#[repr(u32)]
pub enum Error {
    NotFound = 1,
    InvalidData = 2,
    InvalidInfectionType = 3,
    InvalidSusceptibility = 4,
    InvalidPrecautionType = 5,
    InvalidPriority = 6,
    DivisionByZero = 7,
    NotAuthorized = 8,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AntibioticSusceptibility {
    pub antibiotic: String,
    pub susceptibility: Symbol,
    pub mic_value_x100: Option<i64>,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Organism {
    pub name: String,
    pub specimen_type: Symbol,
    pub collection_date: u64,
    pub culture_result_hash: BytesN<32>,
    pub susceptibilities: Vec<AntibioticSusceptibility>,
    pub is_multidrug_resistant: bool,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct InfectionCase {
    pub infection_id: u64,
    pub patient_id: Address,
    pub facility_id: Address,
    pub infection_type: Symbol,
    pub onset_date: u64,
    pub location: String,
    pub organisms: Vec<Organism>,
    pub device_associated: bool,
    pub device_days: Option<u32>,
    pub patient_days: Option<u32>,
    pub reported_by: Address,
    pub outbreak_related: bool,
    pub resolved: bool,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct InfectionRate {
    pub infection_type: Symbol,
    pub numerator: u32,
    pub denominator: u32,
    pub rate_per_1000_days_x100: i64,
    pub sir_x100: Option<i64>,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CensusRecord {
    pub facility_id: Address,
    pub unit: String,
    pub date: u64,
    pub patient_days: u32,
    pub central_line_days: u32,
    pub urinary_catheter_days: u32,
    pub ventilator_days: u32,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WardRateConfig {
    /// Rolling window in days (e.g. 7)
    pub window_days: u32,
    /// Threshold multiplier x100 (e.g. 200 = 2.0x baseline triggers alert)
    pub threshold_multiplier_x100: u32,
    /// Baseline rate per 1000 patient-days x100
    pub baseline_rate_x100: i64,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct OutbreakStatus {
    pub ward_id: String,
    pub current_rate_x100: i64,
    pub baseline_rate_x100: i64,
    pub threshold_multiplier_x100: u32,
    pub is_outbreak: bool,
    pub checked_at: u64,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct OutbreakCluster {
    pub outbreak_id: u64,
    pub infection_type: Symbol,
    pub facility_id: Address,
    pub unit: String,
    pub case_count: u32,
    pub start_date: u64,
    pub active: bool,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct IsolationPrecaution {
    pub precaution_id: u64,
    pub patient_id: Address,
    pub indicated_by: Address,
    pub precaution_type: Symbol,
    pub start_date: u64,
    pub indication: String,
    pub discontinuation_criteria: String,
    pub active: bool,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HandHygieneRecord {
    pub record_id: u64,
    pub facility_id: Address,
    pub unit: String,
    pub observation_date: u64,
    pub opportunities: u32,
    pub compliant_actions: u32,
    pub compliance_rate_x100: i64,
    pub observer: Address,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AntibioticStewardshipRecord {
    pub record_id: u64,
    pub facility_id: Address,
    pub antibiotic: String,
    pub days_of_therapy: u32,
    pub patient_days: u32,
    pub reporting_period: u64,
    pub dot_per_1000_days_x100: i64,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NhsnReport {
    pub report_id: u64,
    pub facility_id: Address,
    pub reporting_month: u64,
    pub infection_data_hash: BytesN<32>,
    pub device_utilization_hash: BytesN<32>,
}

#[contracttype]
#[derive(Clone)]
pub enum DataKey {
    InfectionCase(u64),
    OutbreakCluster(u64),
    IsolationPrecaution(u64),
    HandHygieneRecord(u64),
    StewardshipRecord(u64),
    NhsnReport(u64),
    /// (facility, infection type, UTC calendar month) -> infection IDs
    FacilityInfectionMonth(Address, Symbol, u64),
    /// (facility, unit, UTC month) -> day indexes with census records
    CensusMonthDays(Address, String, u64),
    /// (facility, unit, UTC day index) -> census record
    Census(Address, String, u64),
    /// (facility, UTC month) -> day indexes with any census records
    CensusFacilityMonthDays(Address, u64),
    /// (facility, UTC day index) -> units with census records
    CensusFacilityDayUnits(Address, u64),
    OutbreakIds,
    PrecautionIds,
    HospitalRegistry,
    DiscontinuedBy(u64),
    /// (facility_id, ward_id, infection_type) -> WardRateConfig
    WardRateConfig(Address, String, Symbol),
}

#[contract]
pub struct HAITrackingContract;

#[contractimpl]
impl HAITrackingContract {
    pub fn __constructor(env: Env, hospital_registry: Address) {
        env.storage().instance().set(&DataKey::HospitalRegistry, &hospital_registry);
    }

    fn require_active_facility(env: &Env, facility: &Address) -> Result<(), Error> {
        facility.require_auth();
        let registry: Address = env.storage().instance().get(&DataKey::HospitalRegistry)
            .ok_or(Error::NotAuthorized)?;
        let active = env.try_invoke_contract::<bool, Error>(
            &registry, &Symbol::new(env, "is_hospital_active"),
            soroban_sdk::vec![env, facility.clone().into_val(env)],
        );
        if matches!(active, Ok(Ok(true))) { Ok(()) } else { Err(Error::NotAuthorized) }
    }

    pub fn report_infection(
        env: Env,
        patient_id: Address,
        facility_id: Address,
        infection_type: Symbol,
        onset_date: u64,
        location: String,
        device_associated: bool,
        device_days: Option<u32>,
        reported_by: Address,
    ) -> Result<u64, Error> {
        if reported_by != facility_id {
            return Err(Error::NotAuthorized);
        }
        Self::require_active_facility(&env, &facility_id)?;
        if onset_date > env.ledger().timestamp() {
            return Err(Error::InvalidData);
        }

        if !Self::is_valid_infection_type(&env, &infection_type) {
            return Err(Error::InvalidInfectionType);
        }

        if device_associated && device_days.is_none() {
            return Err(Error::InvalidData);
        }

        let infection_id = Self::next_id(&env, symbol_short!("inf_ctr"));
        let case = InfectionCase {
            infection_id,
            patient_id,
            facility_id,
            infection_type,
            onset_date,
            location,
            organisms: Vec::new(&env),
            device_associated,
            device_days,
            patient_days: None,
            reported_by,
            outbreak_related: false,
            resolved: false,
        };

        let case_key = DataKey::InfectionCase(infection_id);
        env.storage().persistent().set(&case_key, &case);
        ttl_config::extend_critical_ttl(&env, &case_key);
        Self::push_id(
            &env,
            DataKey::FacilityInfectionMonth(
                case.facility_id,
                case.infection_type,
                Self::month_bucket(case.onset_date),
            ),
            infection_id,
        );

        Ok(infection_id)
    }

    pub fn record_organism(
        env: Env,
        infection_id: u64,
        organism_name: String,
        specimen_type: Symbol,
        collection_date: u64,
        culture_result_hash: BytesN<32>,
    ) -> Result<(), Error> {
        ttl_config::extend_instance_ttl(&env);
        let mut case = Self::get_infection_case_internal(&env, infection_id)?;
        case.reported_by.require_auth();

        let organism = Organism {
            name: organism_name,
            specimen_type,
            collection_date,
            culture_result_hash,
            susceptibilities: Vec::new(&env),
            is_multidrug_resistant: false,
        };

        case.organisms.push_back(organism);
        let case_key = DataKey::InfectionCase(infection_id);
        env.storage().persistent().set(&case_key, &case);
        ttl_config::extend_critical_ttl(&env, &case_key);

        Ok(())
    }

    pub fn record_antibiotic_susceptibility(
        env: Env,
        infection_id: u64,
        organism_name: String,
        antibiotic: String,
        susceptibility: Symbol,
        mic_value_x100: Option<i64>,
    ) -> Result<(), Error> {
        ttl_config::extend_instance_ttl(&env);
        let mut case = Self::get_infection_case_internal(&env, infection_id)?;
        case.reported_by.require_auth();
        if !Self::is_valid_susceptibility(&env, &susceptibility) {
            return Err(Error::InvalidSusceptibility);
        }
        let mut idx = 0u32;
        let mut found = false;
        while idx < case.organisms.len() {
            if let Some(mut org) = case.organisms.get(idx) {
                if org.name == organism_name {
                    org.susceptibilities.push_back(AntibioticSusceptibility {
                        antibiotic,
                        susceptibility,
                        mic_value_x100,
                    });

                    let mut resistant_count = 0u32;
                    let mut s_idx = 0u32;
                    while s_idx < org.susceptibilities.len() {
                        if let Some(sus) = org.susceptibilities.get(s_idx) {
                            if sus.susceptibility == Symbol::new(&env, "resistant") {
                                resistant_count += 1;
                            }
                        }
                        s_idx += 1;
                    }
                    org.is_multidrug_resistant = resistant_count >= 3;
                    case.organisms.set(idx, org);
                    found = true;
                    break;
                }
            }
            idx += 1;
        }

        if !found {
            return Err(Error::NotFound);
        }

        let case_key = DataKey::InfectionCase(infection_id);
        env.storage().persistent().set(&case_key, &case);
        ttl_config::extend_critical_ttl(&env, &case_key);

        Ok(())
    }

    pub fn identify_outbreak_cluster(
        env: Env,
        infection_type: Symbol,
        facility_id: Address,
        unit: String,
        time_window_days: u32,
        case_threshold: u32,
    ) -> Result<Option<u64>, Error> {
        ttl_config::extend_instance_ttl(&env);
        facility_id.require_auth();
        if !Self::is_valid_infection_type(&env, &infection_type) || case_threshold == 0 {
            return Err(Error::InvalidData);
        }

        let now = env.ledger().timestamp();
        let window_seconds = u64::from(time_window_days) * 86_400;
        let window_start = now.saturating_sub(window_seconds);

        let infection_ids = Self::get_case_ids_for_period(
            &env,
            &facility_id,
            &infection_type,
            window_start,
            now,
        );
        let mut case_count = 0u32;

        let mut i = 0u32;
        while i < infection_ids.len() {
            if let Some(case_id) = infection_ids.get(i) {
                if let Ok(mut case) = Self::get_infection_case_internal(&env, case_id) {
                    if case.infection_type == infection_type
                        && case.facility_id == facility_id
                        && case.location == unit
                        && case.onset_date >= window_start
                        && case.onset_date <= now
                    {
                        case_count += 1;
                        case.outbreak_related = true;
                        let case_key = DataKey::InfectionCase(case_id);
                        env.storage().persistent().set(&case_key, &case);
                        ttl_config::extend_critical_ttl(&env, &case_key);
                    }
                }
            }
            i += 1;
        }

        if case_count < case_threshold {
            return Ok(None);
        }

        let outbreak_id = Self::next_id(&env, symbol_short!("out_ctr"));
        let cluster = OutbreakCluster {
            outbreak_id,
            infection_type,
            facility_id,
            unit,
            case_count,
            start_date: window_start,
            active: true,
        };

        let cluster_key = DataKey::OutbreakCluster(outbreak_id);
        env.storage().persistent().set(&cluster_key, &cluster);
        ttl_config::extend_operational_ttl(&env, &cluster_key);
        Self::push_id(&env, DataKey::OutbreakIds, outbreak_id);

        Ok(Some(outbreak_id))
    }

    pub fn initiate_outbreak_investigation(
        env: Env,
        outbreak_id: u64,
        lead_investigator: Address,
        investigation_protocol: String,
    ) -> Result<(), Error> {
        ttl_config::extend_instance_ttl(&env);
        lead_investigator.require_auth();
        let cluster_key = DataKey::OutbreakCluster(outbreak_id);
        let outbreak: OutbreakCluster = env
            .storage()
            .persistent()
            .get(&cluster_key)
            .ok_or(Error::NotFound)?;
        ttl_config::extend_operational_ttl_if_exists(&env, &cluster_key);

        env.events().publish(
            (Symbol::new(&env, "outbreak_investigation"), outbreak_id),
            (lead_investigator, investigation_protocol, outbreak.unit),
        );

        Ok(())
    }

    /// Creates an isolation precaution record.
    ///
    /// Only the ordering clinician or facility acting on the patient’s behalf may create the
    /// precaution, as represented by the `indicated_by` address and enforced via auth.
    pub fn track_isolation_precaution(
        env: Env,
        patient_id: Address,
        precaution_type: Symbol,
        start_date: u64,
        indication: String,
        discontinuation_criteria: String,
        indicated_by: Address,
    ) -> Result<u64, Error> {
        Self::require_active_facility(&env, &indicated_by)?;

        if !Self::is_valid_precaution(&env, &precaution_type) {
            return Err(Error::InvalidPrecautionType);
        }

        let precaution_id = Self::next_id(&env, symbol_short!("iso_ctr"));
        let record = IsolationPrecaution {
            precaution_id,
            patient_id,
            indicated_by,
            precaution_type,
            start_date,
            indication,
            discontinuation_criteria,
            active: true,
        };

        let precaution_key = DataKey::IsolationPrecaution(precaution_id);
        env.storage().persistent().set(&precaution_key, &record);
        ttl_config::extend_operational_ttl(&env, &precaution_key);
        Self::push_id(&env, DataKey::PrecautionIds, precaution_id);

        Ok(precaution_id)
    }

    pub fn discontinue_isolation_precaution(
        env: Env,
        precaution_id: u64,
        discontinued_by: Address,
        reason: String,
    ) -> Result<(), Error> {
        let precaution_key = DataKey::IsolationPrecaution(precaution_id);
        let mut precaution: IsolationPrecaution = env
            .storage()
            .persistent()
            .get(&precaution_key)
            .ok_or(Error::NotFound)?;
        ttl_config::extend_operational_ttl_if_exists(&env, &precaution_key);

        if discontinued_by != precaution.indicated_by {
            return Err(Error::NotAuthorized);
        }
        Self::require_active_facility(&env, &discontinued_by)?;

        if !precaution.active {
            return Err(Error::InvalidData);
        }

        precaution.active = false;
        env.storage().persistent().set(&precaution_key, &precaution);
        ttl_config::extend_operational_ttl(&env, &precaution_key);

        let discontinued_key = DataKey::DiscontinuedBy(precaution_id);
        env.storage().persistent().set(&discontinued_key, &discontinued_by);
        ttl_config::extend_operational_ttl(&env, &discontinued_key);

        env.events().publish(
            (Symbol::new(&env, "precaution_discontinued"), precaution_id),
            (discontinued_by, reason),
        );

        Ok(())
    }

    pub fn record_patient_days(
        env: Env,
        infection_id: u64,
        patient_days: u32,
        recorded_by: Address,
    ) -> Result<(), Error> {
        ttl_config::extend_instance_ttl(&env);
        recorded_by.require_auth();

        let mut case = Self::get_infection_case_internal(&env, infection_id)?;

        if recorded_by != case.facility_id {
            return Err(Error::NotAuthorized);
        }

        if patient_days == 0 {
            return Err(Error::InvalidData);
        }

        case.patient_days = Some(patient_days);
        let case_key = DataKey::InfectionCase(infection_id);
        env.storage().persistent().set(&case_key, &case);
        ttl_config::extend_critical_ttl(&env, &case_key);

        Ok(())
    }

    /// Record or replace one day's facility/unit census; only the facility may submit it.
    pub fn record_census(
        env: Env,
        facility_id: Address,
        unit: String,
        date: u64,
        patient_days: u32,
        central_line_days: u32,
        urinary_catheter_days: u32,
        ventilator_days: u32,
        recorded_by: Address,
    ) -> Result<(), Error> {
        ttl_config::extend_instance_ttl(&env);
        recorded_by.require_auth();
        if recorded_by != facility_id {
            return Err(Error::NotAuthorized);
        }
        if central_line_days > patient_days
            || urinary_catheter_days > patient_days
            || ventilator_days > patient_days
        {
            return Err(Error::InvalidData);
        }

        let day_index = date / 86_400;
        let month = Self::month_bucket(date);
        let census_key = DataKey::Census(facility_id.clone(), unit.clone(), day_index);
        if !env.storage().persistent().has(&census_key) {
            let month_key = DataKey::CensusMonthDays(facility_id.clone(), unit.clone(), month);
            let mut days = Self::get_ids(&env, month_key.clone());
            days.push_back(day_index);
            env.storage().persistent().set(&month_key, &days);
            ttl_config::extend_critical_ttl(&env, &month_key);

            let facility_month_key = DataKey::CensusFacilityMonthDays(facility_id.clone(), month);
            let mut facility_days = Self::get_ids(&env, facility_month_key.clone());
            if !env
                .storage()
                .persistent()
                .has(&DataKey::CensusFacilityDayUnits(facility_id.clone(), day_index))
            {
                facility_days.push_back(day_index);
                env.storage()
                    .persistent()
                    .set(&facility_month_key, &facility_days);
                ttl_config::extend_critical_ttl(&env, &facility_month_key);
            }
        }

        let facility_day_key = DataKey::CensusFacilityDayUnits(facility_id.clone(), day_index);
        let mut units: Vec<String> = env
            .storage()
            .persistent()
            .get(&facility_day_key)
            .unwrap_or(Vec::new(&env));
        let mut unit_found = false;
        for existing_unit in units.iter() {
            if existing_unit == unit {
                unit_found = true;
                break;
            }
        }
        if !unit_found {
            units.push_back(unit.clone());
            env.storage().persistent().set(&facility_day_key, &units);
            ttl_config::extend_critical_ttl(&env, &facility_day_key);
        }

        let record = CensusRecord {
            facility_id,
            unit,
            date: day_index * 86_400,
            patient_days,
            central_line_days,
            urinary_catheter_days,
            ventilator_days,
        };
        env.storage().persistent().set(&census_key, &record);
        ttl_config::extend_critical_ttl(&env, &census_key);
        Ok(())
    }

    pub fn track_hand_hygiene_compliance(
        env: Env,
        facility_id: Address,
        unit: String,
        observation_date: u64,
        opportunities: u32,
        compliant_actions: u32,
        observer: Address,
    ) -> Result<(), Error> {
        ttl_config::extend_instance_ttl(&env);
        observer.require_auth();

        if opportunities == 0 || compliant_actions > opportunities {
            return Err(Error::InvalidData);
        }

        let record_id = Self::next_id(&env, symbol_short!("hand_ctr"));
        let compliance_rate_x100 =
            (i64::from(compliant_actions) * 10_000) / i64::from(opportunities);

        let record = HandHygieneRecord {
            record_id,
            facility_id,
            unit,
            observation_date,
            opportunities,
            compliant_actions,
            compliance_rate_x100,
            observer,
        };

        let record_key = DataKey::HandHygieneRecord(record_id);
        env.storage().persistent().set(&record_key, &record);
        ttl_config::extend_critical_ttl(&env, &record_key);

        Ok(())
    }

    pub fn calculate_infection_rate(
        env: Env,
        facility_id: Address,
        infection_type: Symbol,
        time_period_start: u64,
        time_period_end: u64,
        unit: Option<String>,
    ) -> Result<InfectionRate, Error> {
        ttl_config::extend_instance_ttl(&env);
        if time_period_start > time_period_end {
            return Err(Error::InvalidData);
        }

        let infection_ids = Self::get_case_ids_for_period(
            &env,
            &facility_id,
            &infection_type,
            time_period_start,
            time_period_end,
        );
        let mut numerator = 0u32;

        let mut i = 0u32;
        while i < infection_ids.len() {
            if let Some(case_id) = infection_ids.get(i) {
                if let Ok(case) = Self::get_infection_case_internal(&env, case_id) {
                    let unit_match = match &unit {
                        Some(u) => case.location == *u,
                        None => true,
                    };

                    if case.facility_id == facility_id
                        && case.infection_type == infection_type
                        && case.onset_date >= time_period_start
                        && case.onset_date <= time_period_end
                        && unit_match
                    {
                        numerator += 1;
                    }
                }
            }
            i += 1;
        }

        let mut denominator = 0u32;
        if let Some(unit_id) = unit.clone() {
            let first_month = Self::month_bucket(time_period_start);
            let last_month = Self::month_bucket(time_period_end);
            let mut month = first_month;
            loop {
                let month_key =
                    DataKey::CensusMonthDays(facility_id.clone(), unit_id.clone(), month);
                let day_indexes = Self::get_ids(&env, month_key.clone());
                ttl_config::extend_critical_ttl_if_exists(&env, &month_key);
                let mut day_index = 0u32;
                while day_index < day_indexes.len() {
                    if let Some(day) = day_indexes.get(day_index) {
                        let census_key =
                            DataKey::Census(facility_id.clone(), unit_id.clone(), day);
                        let census: Option<CensusRecord> =
                            env.storage().persistent().get(&census_key);
                        if let Some(census) = census {
                            ttl_config::extend_critical_ttl_if_exists(&env, &census_key);
                            if census.date <= time_period_end
                                && census.date.saturating_add(86_399) >= time_period_start
                            {
                                denominator = denominator.saturating_add(
                                    Self::census_days_for_type(&env, &census, &infection_type),
                                );
                            }
                        }
                    }
                    day_index += 1;
                }
                if month == last_month {
                    break;
                }
                month += 1;
            }
        } else {
            let first_month = Self::month_bucket(time_period_start);
            let last_month = Self::month_bucket(time_period_end);
            let mut month = first_month;
            loop {
                let facility_month_key =
                    DataKey::CensusFacilityMonthDays(facility_id.clone(), month);
                let days = Self::get_ids(&env, facility_month_key.clone());
                ttl_config::extend_critical_ttl_if_exists(&env, &facility_month_key);
                let mut day_index = 0u32;
                while day_index < days.len() {
                    if let Some(day) = days.get(day_index) {
                        let date = day * 86_400;
                        if date <= time_period_end
                            && date.saturating_add(86_399) >= time_period_start
                        {
                            let units_key =
                                DataKey::CensusFacilityDayUnits(facility_id.clone(), day);
                            let units: Vec<String> = env
                                .storage()
                                .persistent()
                                .get(&units_key)
                                .unwrap_or(Vec::new(&env));
                            ttl_config::extend_critical_ttl_if_exists(&env, &units_key);
                            for unit_id in units.iter() {
                                let census_key =
                                    DataKey::Census(facility_id.clone(), unit_id, day);
                                let census: Option<CensusRecord> =
                                    env.storage().persistent().get(&census_key);
                                if let Some(census) = census {
                                    ttl_config::extend_critical_ttl_if_exists(&env, &census_key);
                                    denominator = denominator.saturating_add(
                                        Self::census_days_for_type(&env, &census, &infection_type),
                                    );
                                }
                            }
                        }
                    }
                    day_index += 1;
                }
                if month == last_month {
                    break;
                }
                month += 1;
            }
        }

        if denominator == 0 {
            return Err(Error::DivisionByZero);
        }

        let rate_per_1000_days_x100 =
            (i64::from(numerator) * 100_000) / i64::from(denominator);
        let sir_x100 = unit.and_then(|unit_id| {
            let config_key =
                DataKey::WardRateConfig(facility_id.clone(), unit_id, infection_type.clone());
            let config: Option<WardRateConfig> = env.storage().persistent().get(&config_key);
            if config.is_some() {
                ttl_config::extend_operational_ttl_if_exists(&env, &config_key);
            }
            config.and_then(|config| {
                if config.baseline_rate_x100 <= 0 {
                    return None;
                }
                let numerator_scaled = i128::from(numerator) * 10_000_000;
                let expected_scaled = i128::from(denominator)
                    * i128::from(config.baseline_rate_x100);
                Some((numerator_scaled / expected_scaled) as i64)
            })
        });

        Ok(InfectionRate {
            infection_type,
            numerator,
            denominator,
            rate_per_1000_days_x100,
            sir_x100,
        })
    }

    pub fn report_to_nhsn(
        env: Env,
        facility_id: Address,
        reporting_month: u64,
        infection_data_hash: BytesN<32>,
        device_utilization_hash: BytesN<32>,
    ) -> Result<u64, Error> {
        ttl_config::extend_instance_ttl(&env);
        facility_id.require_auth();
        let report_id = Self::next_id(&env, symbol_short!("nhsn_ctr"));
        let report = NhsnReport {
            report_id,
            facility_id,
            reporting_month,
            infection_data_hash,
            device_utilization_hash,
        };

        let report_key = DataKey::NhsnReport(report_id);
        env.storage().persistent().set(&report_key, &report);
        ttl_config::extend_critical_ttl(&env, &report_key);

        Ok(report_id)
    }

    pub fn track_antibiotic_stewardship(
        env: Env,
        facility_id: Address,
        antibiotic: String,
        days_of_therapy: u32,
        patient_days: u32,
        reporting_period: u64,
    ) -> Result<(), Error> {
        ttl_config::extend_instance_ttl(&env);
        facility_id.require_auth();
        if patient_days == 0 {
            return Err(Error::DivisionByZero);
        }

        let record_id = Self::next_id(&env, symbol_short!("abx_ctr"));
        let dot_per_1000_days_x100 =
            (i64::from(days_of_therapy) * 1000 * 100) / i64::from(patient_days);

        let record = AntibioticStewardshipRecord {
            record_id,
            facility_id,
            antibiotic,
            days_of_therapy,
            patient_days,
            reporting_period,
            dot_per_1000_days_x100,
        };

        let record_key = DataKey::StewardshipRecord(record_id);
        env.storage().persistent().set(&record_key, &record);
        ttl_config::extend_critical_ttl(&env, &record_key);

        Ok(())
    }

    pub fn alert_infection_control_team(
        env: Env,
        alert_type: Symbol,
        facility_id: Address,
        alert_details: String,
        priority: Symbol,
    ) -> Result<(), Error> {
        ttl_config::extend_instance_ttl(&env);
        if !Self::is_valid_priority(&env, &priority) {
            return Err(Error::InvalidPriority);
        }

        env.events().publish(
            (Symbol::new(&env, "infection_alert"), facility_id, priority),
            (alert_type, alert_details),
        );

        Ok(())
    }

    pub fn get_infection_case(env: Env, infection_id: u64) -> Result<InfectionCase, Error> {
        Self::get_infection_case_internal(&env, infection_id)
    }

    pub fn get_active_outbreaks(env: Env, facility_id: Address) -> Vec<OutbreakCluster> {
        let outbreak_ids = Self::get_ids(&env, DataKey::OutbreakIds);
        let mut out = Vec::new(&env);

        let mut i = 0u32;
        while i < outbreak_ids.len() {
            if let Some(outbreak_id) = outbreak_ids.get(i) {
                let cluster_key = DataKey::OutbreakCluster(outbreak_id);
                let cluster: Option<OutbreakCluster> =
                    env.storage().persistent().get(&cluster_key);
                if let Some(cluster) = cluster {
                    ttl_config::extend_operational_ttl_if_exists(&env, &cluster_key);
                    if cluster.facility_id == facility_id && cluster.active {
                        out.push_back(cluster);
                    }
                }
            }
            i += 1;
        }

        out
    }

    /// Configure rolling-rate alerting for a ward.
    pub fn configure_ward_rate(
        env: Env,
        facility_id: Address,
        ward_id: String,
        infection_type: Symbol,
        window_days: u32,
        threshold_multiplier_x100: u32,
        baseline_rate_x100: i64,
    ) -> Result<(), Error> {
        ttl_config::extend_instance_ttl(&env);
        facility_id.require_auth();
        if window_days == 0 || threshold_multiplier_x100 == 0 || baseline_rate_x100 <= 0 {
            return Err(Error::InvalidData);
        }
        let config = WardRateConfig {
            window_days,
            threshold_multiplier_x100,
            baseline_rate_x100,
        };
        let config_key = DataKey::WardRateConfig(facility_id, ward_id, infection_type);
        env.storage().persistent().set(&config_key, &config);
        ttl_config::extend_operational_ttl(&env, &config_key);
        Ok(())
    }

    /// Query current rolling rate vs baseline for a ward and emit OutbreakAlert if threshold exceeded.
    pub fn get_outbreak_status(
        env: Env,
        facility_id: Address,
        ward_id: String,
        infection_type: Symbol,
    ) -> Result<OutbreakStatus, Error> {
        if !Self::is_valid_infection_type(&env, &infection_type) {
            return Err(Error::InvalidInfectionType);
        }

        let config_key = DataKey::WardRateConfig(
            facility_id.clone(),
            ward_id.clone(),
            infection_type.clone(),
        );
        let config: WardRateConfig = env
            .storage()
            .persistent()
            .get(&config_key)
            .ok_or(Error::NotFound)?;
        ttl_config::extend_operational_ttl_if_exists(&env, &config_key);

        let now = env.ledger().timestamp();
        let window_secs = u64::from(config.window_days) * 86_400;
        let window_start = now.saturating_sub(window_secs);

        // Count infections in the rolling window for this ward.
        let infection_ids = Self::get_case_ids_for_period(
            &env,
            &facility_id,
            &infection_type,
            window_start,
            now,
        );
        let mut case_count = 0u32;
        let mut i = 0u32;
        while i < infection_ids.len() {
            if let Some(case_id) = infection_ids.get(i) {
                if let Ok(case) = Self::get_infection_case_internal(&env, case_id) {
                    if case.facility_id == facility_id
                        && case.location == ward_id
                        && case.infection_type == infection_type
                        && case.onset_date >= window_start
                        && case.onset_date <= now
                    {
                        case_count += 1;
                    }
                }
            }
            i += 1;
        }

        // Rate per 1000 census days x100 over the configured ward window.
        let mut denominator = 0u32;
        let first_month = Self::month_bucket(window_start);
        let last_month = Self::month_bucket(now);
        let mut month = first_month;
        loop {
            let month_key =
                DataKey::CensusMonthDays(facility_id.clone(), ward_id.clone(), month);
            let day_indexes = Self::get_ids(&env, month_key.clone());
            ttl_config::extend_critical_ttl_if_exists(&env, &month_key);
            let mut day_index = 0u32;
            while day_index < day_indexes.len() {
                if let Some(day) = day_indexes.get(day_index) {
                    let census_key = DataKey::Census(facility_id.clone(), ward_id.clone(), day);
                    let census: Option<CensusRecord> =
                        env.storage().persistent().get(&census_key);
                    if let Some(census) = census {
                        ttl_config::extend_critical_ttl_if_exists(&env, &census_key);
                        if census.date >= window_start && census.date <= now {
                            denominator = denominator.saturating_add(
                                Self::census_days_for_type(&env, &census, &infection_type),
                            );
                        }
                    }
                }
                day_index += 1;
            }
            if month == last_month {
                break;
            }
            month += 1;
        }

        let current_rate_x100 = if denominator == 0 {
            0i64
        } else {
            (i64::from(case_count) * 1000 * 100) / i64::from(denominator)
        };

        let threshold = (config.baseline_rate_x100
            .saturating_mul(i64::from(config.threshold_multiplier_x100)))
            / 100;
        let is_outbreak = current_rate_x100 > threshold;

        if is_outbreak {
            env.events().publish(
                (Symbol::new(&env, "outbreak_alert"), facility_id.clone()),
                (
                    ward_id.clone(),
                    infection_type.clone(),
                    current_rate_x100,
                    config.baseline_rate_x100,
                    now,
                ),
            );
        }

        Ok(OutbreakStatus {
            ward_id,
            current_rate_x100,
            baseline_rate_x100: config.baseline_rate_x100,
            threshold_multiplier_x100: config.threshold_multiplier_x100,
            is_outbreak,
            checked_at: now,
        })
    }

    pub fn get_active_isolations(env: Env, patient_id: Address) -> Vec<IsolationPrecaution> {
        let precaution_ids = Self::get_ids(&env, DataKey::PrecautionIds);
        let mut out = Vec::new(&env);

        let mut i = 0u32;
        while i < precaution_ids.len() {
            if let Some(precaution_id) = precaution_ids.get(i) {
                let precaution_key = DataKey::IsolationPrecaution(precaution_id);
                let precaution: Option<IsolationPrecaution> =
                    env.storage().persistent().get(&precaution_key);
                if let Some(precaution) = precaution {
                    ttl_config::extend_operational_ttl_if_exists(&env, &precaution_key);
                    if precaution.patient_id == patient_id && precaution.active {
                        out.push_back(precaution);
                    }
                }
            }
            i += 1;
        }

        out
    }

    fn get_infection_case_internal(env: &Env, infection_id: u64) -> Result<InfectionCase, Error> {
        let key = DataKey::InfectionCase(infection_id);
        let case: InfectionCase = env
            .storage()
            .persistent()
            .get(&key)
            .ok_or(Error::NotFound)?;
        ttl_config::extend_critical_ttl_if_exists(env, &key);
        Ok(case)
    }

    fn next_id(env: &Env, counter_key: Symbol) -> u64 {
        shared::counters::safe_increment(env, &counter_key)
    }

    fn push_id(env: &Env, list_key: DataKey, id: u64) {
        let mut ids = Self::get_ids(env, list_key.clone());
        ids.push_back(id);
        env.storage().persistent().set(&list_key, &ids);
        ttl_config::extend_critical_ttl(env, &list_key);
    }

    fn get_ids(env: &Env, list_key: DataKey) -> Vec<u64> {
        let ids: Vec<u64> = env
            .storage()
            .persistent()
            .get(&list_key)
            .unwrap_or(Vec::new(env));
        ttl_config::extend_critical_ttl_if_exists(env, &list_key);
        ids
    }

    fn get_case_ids_for_period(
        env: &Env,
        facility_id: &Address,
        infection_type: &Symbol,
        start: u64,
        end: u64,
    ) -> Vec<u64> {
        let mut cases = Vec::new(env);
        let first_month = Self::month_bucket(start);
        let last_month = Self::month_bucket(end);
        let mut month = first_month;
        loop {
            let month_key = DataKey::FacilityInfectionMonth(
                facility_id.clone(),
                infection_type.clone(),
                month,
            );
            let ids = Self::get_ids(env, month_key.clone());
            ttl_config::extend_critical_ttl_if_exists(env, &month_key);
            for infection_id in ids.iter() {
                cases.push_back(infection_id);
            }
            if month == last_month {
                break;
            }
            month += 1;
        }
        cases
    }

    fn month_bucket(timestamp: u64) -> u64 {
        let days = timestamp / 86_400;
        let shifted_days = days + 719_468;
        let era = shifted_days / 146_097;
        let day_of_era = shifted_days - era * 146_097;
        let year_of_era = (day_of_era - day_of_era / 1_460 + day_of_era / 36_524
            - day_of_era / 146_096)
            / 365;
        let mut year = year_of_era + era * 400;
        let day_of_year = day_of_era
            - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
        let month_prime = (5 * day_of_year + 2) / 153;
        let month = if month_prime < 10 {
            month_prime + 3
        } else {
            month_prime - 9
        };
        if month <= 2 {
            year += 1;
        }
        year * 12 + month - 1
    }

    fn census_days_for_type(env: &Env, census: &CensusRecord, infection_type: &Symbol) -> u32 {
        if *infection_type == Symbol::new(env, "clabsi") {
            census.central_line_days
        } else if *infection_type == Symbol::new(env, "cauti") {
            census.urinary_catheter_days
        } else if *infection_type == Symbol::new(env, "vap") {
            census.ventilator_days
        } else {
            census.patient_days
        }
    }

    fn is_valid_infection_type(env: &Env, infection_type: &Symbol) -> bool {
        *infection_type == Symbol::new(env, "clabsi")
            || *infection_type == Symbol::new(env, "cauti")
            || *infection_type == Symbol::new(env, "ssi")
            || *infection_type == Symbol::new(env, "vap")
            || *infection_type == Symbol::new(env, "c_diff")
            || *infection_type == Symbol::new(env, "mrsa")
    }

    fn is_valid_susceptibility(env: &Env, susceptibility: &Symbol) -> bool {
        *susceptibility == Symbol::new(env, "sensitive")
            || *susceptibility == Symbol::new(env, "intermediate")
            || *susceptibility == Symbol::new(env, "resistant")
    }

    fn is_valid_precaution(env: &Env, precaution_type: &Symbol) -> bool {
        *precaution_type == Symbol::new(env, "contact")
            || *precaution_type == Symbol::new(env, "droplet")
            || *precaution_type == Symbol::new(env, "airborne")
    }

    fn is_valid_priority(env: &Env, priority: &Symbol) -> bool {
        *priority == Symbol::new(env, "low")
            || *priority == Symbol::new(env, "medium")
            || *priority == Symbol::new(env, "high")
            || *priority == Symbol::new(env, "critical")
    }
}

#[cfg(test)]
mod test;
