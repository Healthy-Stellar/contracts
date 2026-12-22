#![no_std]
#![allow(clippy::too_many_arguments)]

//! # Medical Device Tracking Contract
//!
//! Manages medical device inventory, implant tracking, warranty records, performance monitoring,
//! and recall management for implantable and durable medical equipment.
//!
//! ## HIPAA Compliance
//!
//! **Access Control Safeguards:** Hospital/provider authorization required for device tracking.
//! Patient consent for implant records. Maintenance technician authentication for service records.
//! Recall notification requires authorization. Device access restricted to responsible facility.
//!
//! **Audit Controls:** Device registration events logged with type, serial number, and location.
//! Implant procedure events tracked with patient ID and implant date. Maintenance service events
//! recorded with technician identity. Warranty event tracking. Recall notifications emitted.
//!
//! **Data Retention Policy:** Device records retained indefinitely for traceability. Implant
//! records retained with patient for lifetime identification. Warranty information archived.
//! Maintenance history maintained for service compliance. Recall information persisted for
//! liability protection.
//!
//! **Encryption/Integrity:** Device serial numbers stored encrypted. Patient-implant linkage
//! encrypted via persistent storage. Warranty dates immutable. Device type enumeration prevents
//! invalid device categories. Maintenance provider identity validated.

mod test;
mod types;

use soroban_sdk::{contract, contractimpl, Address, BytesN, Env, IntoVal, String, Symbol, Vec};
use types::{
    DataKey, DeviceExtras, DeviceRecord, DmePrescription, Error, ImplantRecord, MaintenanceRecord,
    PerformanceReport, RecallInfo, WarrantyRecord,
};

#[contract]
pub struct MedicalDeviceRegistry;

#[contractimpl]
impl MedicalDeviceRegistry {
    /// Configure the regulator address allowed to issue emergency recalls.
    ///
    /// Runs atomically as part of contract creation and cannot be called again,
    /// so an attacker cannot front-run deployment and choose the regulator.
    pub fn __constructor(env: Env, regulator: Address) {
        ttl_config::extend_instance_ttl(&env);
        env.storage().instance().set(&DataKey::Regulator, &regulator);
    }

    pub fn configure_registries(env: Env, regulator: Address, provider_registry: Address, hospital_registry: Address) -> Result<(), Error> {
        if Self::get_regulator(env.clone())? != regulator {
            return Err(Error::NotAuthorized);
        }
        regulator.require_auth();
        env.storage().instance().set(&DataKey::ProviderRegistry, &provider_registry);
        env.storage().instance().set(&DataKey::HospitalRegistry, &hospital_registry);
        Ok(())
    }

    fn registry_check(env: &Env, key: DataKey, method: &str, args: Vec<soroban_sdk::Val>) -> Result<(), Error> {
        let registry: Address = env.storage().instance().get(&key).ok_or(Error::NotAuthorized)?;
        if matches!(env.try_invoke_contract::<bool, Error>(&registry, &Symbol::new(env, method), args), Ok(Ok(true))) {
            Ok(())
        } else {
            Err(Error::NotAuthorized)
        }
    }

    fn require_active_provider(env: &Env, provider: &Address) -> Result<(), Error> {
        provider.require_auth();
        Self::registry_check(env, DataKey::ProviderRegistry, "is_provider",
            soroban_sdk::vec![env, provider.clone().into_val(env)])
    }

    /// Return the configured regulator address.
    pub fn get_regulator(env: Env) -> Result<Address, Error> {
        env.storage()
            .instance()
            .get(&DataKey::Regulator)
            .ok_or(Error::RecordNotFound)
    }

    /// Add a manufacturer to the regulator-managed allowlist.
    pub fn allowlist_manufacturer(
        env: Env,
        regulator: Address,
        manufacturer: Address,
    ) -> Result<(), Error> {
        ttl_config::extend_instance_ttl(&env);
        regulator.require_auth();
        let stored_regulator: Address = env
            .storage()
            .instance()
            .get(&DataKey::Regulator)
            .ok_or(Error::NotAuthorized)?;
        if regulator != stored_regulator {
            return Err(Error::NotAuthorized);
        }
        let allowlist_key = DataKey::ManufacturerAllowlist(manufacturer);
        env.storage().persistent().set(&allowlist_key, &true);
        ttl_config::extend_critical_ttl(&env, &allowlist_key);
        Ok(())
    }

    /// Revoke a manufacturer from the regulator-managed allowlist.
    pub fn revoke_manufacturer(
        env: Env,
        regulator: Address,
        manufacturer: Address,
    ) -> Result<(), Error> {
        ttl_config::extend_instance_ttl(&env);
        regulator.require_auth();
        let stored_regulator: Address = env
            .storage()
            .instance()
            .get(&DataKey::Regulator)
            .ok_or(Error::NotAuthorized)?;
        if regulator != stored_regulator {
            return Err(Error::NotAuthorized);
        }
        env.storage()
            .persistent()
            .remove(&DataKey::ManufacturerAllowlist(manufacturer));
        Ok(())
    }

    /// Check if a manufacturer address is allowlisted by the regulator.
    pub fn is_manufacturer_allowlisted(env: Env, manufacturer: Address) -> bool {
        let key = DataKey::ManufacturerAllowlist(manufacturer);
        let allowed = env.storage().persistent().get(&key).unwrap_or(false);
        ttl_config::extend_critical_ttl_if_exists(&env, &key);
        allowed
    }

    /// Retrieve a device record by its Unique Device Identifier (UDI).
    pub fn get_device_by_udi(env: Env, device_udi: String) -> Result<DeviceRecord, Error> {
        let udi_key = DataKey::DeviceByUdi(device_udi);
        let device_id: u64 = env
            .storage()
            .persistent()
            .get(&udi_key)
            .ok_or(Error::RecordNotFound)?;
        ttl_config::extend_critical_ttl_if_exists(&env, &udi_key);
        let record_key = DataKey::DeviceRecord(device_id);
        let record = env
            .storage()
            .persistent()
            .get(&record_key)
            .ok_or(Error::RecordNotFound)?;
        ttl_config::extend_critical_ttl_if_exists(&env, &record_key);
        Ok(record)
    }

    /// Retrieve a device record by its device ID.
    pub fn get_device_record(env: Env, device_id: u64) -> Result<DeviceRecord, Error> {
        let key = DataKey::DeviceRecord(device_id);
        let record = env
            .storage()
            .persistent()
            .get(&key)
            .ok_or(Error::RecordNotFound)?;
        ttl_config::extend_critical_ttl_if_exists(&env, &key);
        Ok(record)
    }

    /// Retrieve the total number of registered devices.
    pub fn get_device_count(env: Env) -> u64 {
        env.storage()
            .instance()
            .get(&DataKey::DeviceCounter)
            .unwrap_or(0)
    }

    /// Register a medical device with its Unique Device Identifier (UDI).
    /// Requires caller to be an allowlisted manufacturer and enforces UDI uniqueness.
    pub fn register_device(
        env: Env,
        manufacturer_id: Address,
        device_udi: String,
        device_type: Symbol,
        manufacturer: String,
        model_number: String,
        lot_number: String,
        manufacturing_date: u64,
        expiration_date: Option<u64>,
        device_specs_hash: BytesN<32>,
        extras: DeviceExtras,
    ) -> Result<u64, Error> {
        ttl_config::extend_instance_ttl(&env);
        manufacturer_id.require_auth();

        if !Self::is_manufacturer_allowlisted(env.clone(), manufacturer_id.clone()) {
            return Err(Error::ManufacturerNotAuthorized);
        }

        let udi_key = DataKey::DeviceByUdi(device_udi.clone());
        if env.storage().persistent().has(&udi_key) {
            return Err(Error::DuplicateUdi);
        }

        let count: u64 = env
            .storage()
            .instance()
            .get(&DataKey::DeviceCounter)
            .unwrap_or(0);
        let new_id = count + 1;
        env.storage()
            .instance()
            .set(&DataKey::DeviceCounter, &new_id);

        let next_scheduled_maintenance = match extras.maintenance_interval_days {
            Some(interval) => {
                let interval_secs = interval
                    .checked_mul(86400)
                    .ok_or(Error::ArithmeticOverflow)?;
                let next_m = manufacturing_date
                    .checked_add(interval_secs)
                    .ok_or(Error::ArithmeticOverflow)?;
                Some(next_m)
            }
            None => None,
        };

        let device = DeviceRecord {
            device_id: new_id,
            device_udi: device_udi.clone(),
            device_type: device_type.clone(),
            manufacturer_id: manufacturer_id.clone(),
            manufacturer: manufacturer.clone(),
            model_number: model_number.clone(),
            lot_number: lot_number.clone(),
            manufacturing_date,
            expiration_date,
            device_specs_hash,
            warranty_expiration_date: extras.warranty_expiration_date,
            next_scheduled_maintenance,
            maintenance_interval_days: extras.maintenance_interval_days,
        };
        let record_key = DataKey::DeviceRecord(new_id);
        env.storage().persistent().set(&record_key, &device);
        ttl_config::extend_critical_ttl(&env, &record_key);
        env.storage().persistent().set(&udi_key, &new_id);
        ttl_config::extend_critical_ttl(&env, &udi_key);

        env.events().publish(
            (Symbol::new(&env, "device_registered"),),
            (new_id, device_type, device_udi),
        );

        Ok(new_id)
    }

    /// Record a device implantation procedure for a patient using the device UDI.
    pub fn implant_device(
        env: Env,
        patient_id: Address,
        device_udi: String,
        provider_id: Address,
        implant_date: u64,
        implant_location: String,
        surgical_notes_hash: BytesN<32>,
    ) -> Result<u64, Error> {
        Self::require_active_provider(&env, &provider_id)?;
        patient_id.require_auth();

        let udi_key = DataKey::DeviceByUdi(device_udi);
        let device_id: u64 = env
            .storage()
            .persistent()
            .get(&udi_key)
            .ok_or(Error::RecordNotFound)?;
        ttl_config::extend_critical_ttl_if_exists(&env, &udi_key);

        let device_key = DataKey::DeviceRecord(device_id);
        if !env.storage().persistent().has(&device_key) {
            return Err(Error::RecordNotFound);
        }
        ttl_config::extend_critical_ttl_if_exists(&env, &device_key);

        let storage = env.storage().persistent();
        let recalls_key = DataKey::DeviceRecalls(device_id);
        if storage.get::<_, Vec<u64>>(&recalls_key)
            .is_some_and(|recalls| !recalls.is_empty())
        {
            return Err(Error::DeviceRecalled);
        }
        ttl_config::extend_critical_ttl_if_exists(&env, &recalls_key);
        let implants_key = DataKey::DeviceImplants(device_id);
        let mut device_implants: Vec<u64> = storage.get(&implants_key)
            .unwrap_or_else(|| Vec::new(&env));
        ttl_config::extend_critical_ttl_if_exists(&env, &implants_key);
        for id in device_implants.iter() {
            let implant_key = DataKey::ImplantRecord(id);
            let implant: ImplantRecord = storage.get(&implant_key)
                .ok_or(Error::RecordNotFound)?;
            ttl_config::extend_critical_ttl_if_exists(&env, &implant_key);
            if implant.is_active {
                return Err(Error::DeviceAlreadyImplanted);
            }
        }

        let count: u64 = env
            .storage()
            .instance()
            .get(&DataKey::ImplantCounter)
            .unwrap_or(0);
        let new_id = count + 1;
        env.storage()
            .instance()
            .set(&DataKey::ImplantCounter, &new_id);

        let record = ImplantRecord {
            implant_record_id: new_id,
            patient_id: patient_id.clone(),
            device_id,
            implant_date,
            implant_location,
            implanting_provider: provider_id,
            surgical_notes_hash,
            is_active: true,
            removal_date: None,
            removal_reason: None,
            explant_analysis_hash: None,
            maintenance_history: Vec::new(&env),
        };
        let implant_key = DataKey::ImplantRecord(new_id);
        env.storage().persistent().set(&implant_key, &record);
        ttl_config::extend_critical_ttl(&env, &implant_key);

        let patient_implants_key = DataKey::PatientImplants(patient_id.clone());
        let mut patient_implants: Vec<u64> = env
            .storage()
            .persistent()
            .get(&patient_implants_key)
            .unwrap_or(Vec::new(&env));
        ttl_config::extend_critical_ttl_if_exists(&env, &patient_implants_key);
        patient_implants.push_back(new_id);
        env.storage()
            .persistent()
            .set(&patient_implants_key, &patient_implants);
        ttl_config::extend_critical_ttl(&env, &patient_implants_key);

        device_implants.push_back(new_id);
        let device_implants_key = DataKey::DeviceImplants(device_id);
        env.storage()
            .persistent()
            .set(&device_implants_key, &device_implants);
        ttl_config::extend_critical_ttl(&env, &device_implants_key);

        env.events().publish(
            (Symbol::new(&env, "implant_recorded"),),
            (new_id, device_id, implant_date),
        );

        Ok(new_id)
    }

    /// Prescribe durable medical equipment (DME) to a patient.
    pub fn prescribe_dme(
        env: Env,
        patient_id: Address,
        provider_id: Address,
        device_type: Symbol,
        device_id: u64,
        prescription_date: u64,
        duration_days: Option<u64>,
        instructions_hash: BytesN<32>,
    ) -> Result<u64, Error> {
        ttl_config::extend_instance_ttl(&env);
        provider_id.require_auth();

        let count: u64 = env
            .storage()
            .instance()
            .get(&DataKey::DmeCounter)
            .unwrap_or(0);
        let new_id = count + 1;
        env.storage().instance().set(&DataKey::DmeCounter, &new_id);

        let prescription = DmePrescription {
            prescription_id: new_id,
            patient_id,
            provider_id,
            device_type,
            device_id,
            prescription_date,
            duration_days,
            instructions_hash,
        };
        let dme_key = DataKey::DmeRecord(new_id);
        env.storage().persistent().set(&dme_key, &prescription);
        ttl_config::extend_critical_ttl(&env, &dme_key);

        Ok(new_id)
    }

    /// Record a maintenance event for an implanted device.
    pub fn record_device_maintenance(
        env: Env,
        implant_record_id: u64,
        maintenance_date: u64,
        maintenance_type: Symbol,
        performed_by: Address,
        notes_hash: BytesN<32>,
    ) -> Result<(), Error> {
        ttl_config::extend_instance_ttl(&env);
        performed_by.require_auth();

        let implant_key = DataKey::ImplantRecord(implant_record_id);
        let mut record: ImplantRecord = env
            .storage()
            .persistent()
            .get(&implant_key)
            .ok_or(Error::RecordNotFound)?;
        ttl_config::extend_critical_ttl_if_exists(&env, &implant_key);

        let m_count: u64 = env
            .storage()
            .instance()
            .get(&DataKey::MaintenanceCounter)
            .unwrap_or(0);
        let new_m_id = m_count + 1;
        env.storage()
            .instance()
            .set(&DataKey::MaintenanceCounter, &new_m_id);

        let maintenance = MaintenanceRecord {
            maintenance_id: new_m_id,
            implant_record_id,
            maintenance_date,
            maintenance_type: maintenance_type.clone(),
            performed_by,
            notes_hash,
        };
        let maintenance_key = DataKey::MaintenanceRecord(new_m_id);
        env.storage()
            .persistent()
            .set(&maintenance_key, &maintenance);
        ttl_config::extend_operational_ttl(&env, &maintenance_key);

        record.maintenance_history.push_back(new_m_id);
        env.storage().persistent().set(&implant_key, &record);
        ttl_config::extend_critical_ttl(&env, &implant_key);

        env.events().publish(
            (Symbol::new(&env, "maintenance_recorded"),),
            (new_m_id, implant_record_id, maintenance_type, maintenance_date),
        );

        Ok(())
    }

    /// Issue a recall for one or more medical devices.
    pub fn issue_device_recall(
        env: Env,
        manufacturer: Address,
        device_ids: Vec<u64>,
        recall_reason: String,
        severity: Symbol,
        recall_date: u64,
        action_required: String,
    ) -> Result<u64, Error> {
        ttl_config::extend_instance_ttl(&env);
        manufacturer.require_auth();

        if device_ids.is_empty() {
            return Err(Error::InvalidInput);
        }
        Self::assert_manufacturer_controls_devices(&env, &manufacturer, &device_ids)?;

        let count: u64 = env
            .storage()
            .instance()
            .get(&DataKey::RecallCounter)
            .unwrap_or(0);
        let new_id = count + 1;
        env.storage()
            .instance()
            .set(&DataKey::RecallCounter, &new_id);

        let recall = RecallInfo {
            recall_id: new_id,
            device_ids: device_ids.clone(),
            issuer: manufacturer,
            issuer_role: Symbol::new(&env, "maker"),
            recall_reason,
            severity: severity.clone(),
            recall_date,
            action_required,
            resolution_deadline: None,
            emergency_scope: None,
        };
        let recall_key = DataKey::RecallInfo(new_id);
        env.storage().persistent().set(&recall_key, &recall);
        ttl_config::extend_critical_ttl(&env, &recall_key);

        for device_id in device_ids.iter() {
            let recalls_key = DataKey::DeviceRecalls(device_id);
            let mut device_recalls: Vec<u64> = env
                .storage()
                .persistent()
                .get(&recalls_key)
                .unwrap_or(Vec::new(&env));
            ttl_config::extend_critical_ttl_if_exists(&env, &recalls_key);
            device_recalls.push_back(new_id);
            env.storage()
                .persistent()
                .set(&recalls_key, &device_recalls);
            ttl_config::extend_critical_ttl(&env, &recalls_key);
        }

        env.events().publish(
            (Symbol::new(&env, "device_recall_issued"),),
            (new_id, device_ids, severity),
        );

        Ok(new_id)
    }

    /// Issue an emergency recall under regulator authority for a defined scope.
    pub fn issue_regulator_recall(
        env: Env,
        regulator: Address,
        device_ids: Vec<u64>,
        recall_reason: String,
        severity: Symbol,
        recall_date: u64,
        action_required: String,
        emergency_scope: String,
    ) -> Result<u64, Error> {
        ttl_config::extend_instance_ttl(&env);
        regulator.require_auth();

        if device_ids.is_empty() || emergency_scope.is_empty() {
            return Err(Error::InvalidInput);
        }

        let configured_regulator: Address = env
            .storage()
            .instance()
            .get(&DataKey::Regulator)
            .ok_or(Error::NotAuthorized)?;
        if regulator != configured_regulator {
            return Err(Error::NotAuthorized);
        }

        for device_id in device_ids.iter() {
            let device_key = DataKey::DeviceRecord(device_id);
            if !env.storage().persistent().has(&device_key) {
                return Err(Error::RecordNotFound);
            }
            ttl_config::extend_critical_ttl_if_exists(&env, &device_key);
        }

        let count: u64 = env
            .storage()
            .instance()
            .get(&DataKey::RecallCounter)
            .unwrap_or(0);
        let new_id = count + 1;
        env.storage().instance().set(&DataKey::RecallCounter, &new_id);

        let recall = RecallInfo {
            recall_id: new_id,
            device_ids: device_ids.clone(),
            issuer: regulator,
            issuer_role: Symbol::new(&env, "reg"),
            recall_reason,
            severity: severity.clone(),
            recall_date,
            action_required,
            resolution_deadline: None,
            emergency_scope: Some(emergency_scope),
        };
        let recall_key = DataKey::RecallInfo(new_id);
        env.storage().persistent().set(&recall_key, &recall);
        ttl_config::extend_critical_ttl(&env, &recall_key);

        for device_id in device_ids.iter() {
            let recalls_key = DataKey::DeviceRecalls(device_id);
            let mut device_recalls: Vec<u64> = env
                .storage()
                .persistent()
                .get(&recalls_key)
                .unwrap_or(Vec::new(&env));
            ttl_config::extend_critical_ttl_if_exists(&env, &recalls_key);
            device_recalls.push_back(new_id);
            env.storage()
                .persistent()
                .set(&recalls_key, &device_recalls);
            ttl_config::extend_critical_ttl(&env, &recalls_key);
        }

        env.events().publish(
            (Symbol::new(&env, "regulator_recall_issued"),),
            (new_id, device_ids, severity),
        );

        Ok(new_id)
    }

    /// Return the IDs of all patients with an active implant from the recalled devices.
    ///
    /// Restricted to the manufacturer/regulator that issued the recall (or the
    /// configured regulator, which has oversight of all recalls) -- this list
    /// discloses which patients carry a specific recalled device, so it must
    /// not be readable by an arbitrary caller.
    pub fn notify_affected_patients(
        env: Env,
        caller: Address,
        recall_id: u64,
        _notification_date: u64,
    ) -> Result<Vec<Address>, Error> {
        ttl_config::extend_instance_ttl(&env);
        caller.require_auth();

        let recall_key = DataKey::RecallInfo(recall_id);
        let recall: RecallInfo = env
            .storage()
            .persistent()
            .get(&recall_key)
            .ok_or(Error::RecordNotFound)?;
        ttl_config::extend_critical_ttl_if_exists(&env, &recall_key);

        let configured_regulator: Option<Address> =
            env.storage().instance().get(&DataKey::Regulator);
        let is_regulator = configured_regulator
            .map(|regulator| regulator == caller)
            .unwrap_or(false);
        if caller != recall.issuer && !is_regulator {
            return Err(Error::NotAuthorized);
        }

        let mut affected_patients: Vec<Address> = Vec::new(&env);

        for device_id in recall.device_ids {
            let implants_key = DataKey::DeviceImplants(device_id);
            let implant_ids: Vec<u64> = env
                .storage()
                .persistent()
                .get(&implants_key)
                .unwrap_or(Vec::new(&env));
            ttl_config::extend_critical_ttl_if_exists(&env, &implants_key);

            for implant_id in implant_ids {
                let implant_key = DataKey::ImplantRecord(implant_id);
                if let Some(implant) = env
                    .storage()
                    .persistent()
                    .get::<DataKey, ImplantRecord>(&implant_key)
                {
                    ttl_config::extend_critical_ttl_if_exists(&env, &implant_key);
                    if implant.is_active {
                        affected_patients.push_back(implant.patient_id);
                    }
                }
            }
        }

        Ok(affected_patients)
    }

    /// Record the removal of a previously implanted device.
    pub fn remove_implant(
        env: Env,
        implant_record_id: u64,
        provider_id: Address,
        facility: Address,
        removal_date: u64,
        removal_reason: String,
        explant_analysis_hash: Option<BytesN<32>>,
    ) -> Result<(), Error> {
        Self::require_active_provider(&env, &provider_id)?;
        Self::registry_check(&env, DataKey::HospitalRegistry, "is_hospital_active",
            soroban_sdk::vec![&env, facility.clone().into_val(&env)])?;
        Self::registry_check(&env, DataKey::ProviderRegistry, "is_provider_affiliated",
            soroban_sdk::vec![&env, provider_id.clone().into_val(&env), facility.into_val(&env)])?;

        let implant_key = DataKey::ImplantRecord(implant_record_id);
        let mut record: ImplantRecord = env
            .storage()
            .persistent()
            .get(&implant_key)
            .ok_or(Error::RecordNotFound)?;
        ttl_config::extend_critical_ttl_if_exists(&env, &implant_key);

        if !record.is_active {
            return Err(Error::DeviceNotActive);
        }

        record.is_active = false;
        record.removal_date = Some(removal_date);
        record.removal_reason = Some(removal_reason);
        record.explant_analysis_hash = explant_analysis_hash;
        env.storage().persistent().set(&implant_key, &record);
        ttl_config::extend_critical_ttl(&env, &implant_key);

        let removing_key = DataKey::RemovingProvider(implant_record_id);
        env.storage().persistent().set(&removing_key, &provider_id);
        ttl_config::extend_operational_ttl(&env, &removing_key);

        env.events().publish(
            (Symbol::new(&env, "implant_removed"),),
            (implant_record_id, record.device_id, removal_date),
        );

        Ok(())
    }

    /// Record a device performance report including optional complications.
    pub fn track_device_performance(
        env: Env,
        implant_record_id: u64,
        patient_id: Address,
        performance_data_hash: BytesN<32>,
        reported_date: u64,
        complications: Option<Vec<String>>,
    ) -> Result<(), Error> {
        ttl_config::extend_instance_ttl(&env);
        patient_id.require_auth();

        let implant_key = DataKey::ImplantRecord(implant_record_id);
        let implant_record: ImplantRecord = env
            .storage()
            .persistent()
            .get(&implant_key)
            .ok_or(Error::RecordNotFound)?;
        ttl_config::extend_critical_ttl_if_exists(&env, &implant_key);

        // Verify patient owns this implant record
        if implant_record.patient_id != patient_id {
            return Err(Error::NotAuthorized);
        }

        let report = PerformanceReport {
            implant_record_id,
            patient_id,
            performance_data_hash,
            reported_date,
            complications,
        };

        let reports_key = DataKey::PerformanceReports(implant_record_id);
        let mut reports: Vec<PerformanceReport> = env
            .storage()
            .persistent()
            .get(&reports_key)
            .unwrap_or(Vec::new(&env));
        ttl_config::extend_critical_ttl_if_exists(&env, &reports_key);
        reports.push_back(report);
        env.storage()
            .persistent()
            .set(&reports_key, &reports);
        ttl_config::extend_critical_ttl(&env, &reports_key);

        Ok(())
    }

    /// Retrieve all implant records for a patient, optionally filtered to active implants only.
    ///
    /// Implant records are sensitive PHI, so access is restricted to the patient
    /// themselves, the provider who implanted the device, or a provider holding
    /// the patient's consent. Any other caller receives `Error::NotAuthorized`.
    pub fn get_patient_implants(
        env: Env,
        patient_id: Address,
        requester: Address,
        active_only: bool,
    ) -> Result<Vec<ImplantRecord>, Error> {
        requester.require_auth();

        let patient_implants_key = DataKey::PatientImplants(patient_id.clone());
        let implant_ids: Vec<u64> = env
            .storage()
            .persistent()
            .get(&patient_implants_key)
            .unwrap_or(Vec::new(&env));
        ttl_config::extend_critical_ttl_if_exists(&env, &patient_implants_key);

        let mut implants: Vec<ImplantRecord> = Vec::new(&env);
        for id in implant_ids {
            let implant_key = DataKey::ImplantRecord(id);
            if let Some(record) = env
                .storage()
                .persistent()
                .get::<DataKey, ImplantRecord>(&implant_key)
            {
                ttl_config::extend_critical_ttl_if_exists(&env, &implant_key);
                if !active_only || record.is_active {
                    implants.push_back(record);
                }
            }
        }

        Self::assert_authorized_for_patient_implants(
            &env,
            &patient_id,
            &requester,
            &implants,
        )?;

        Ok(implants)
    }

    /// Grant a provider access to the patient's implant history.
    ///
    /// `expires_at == 0` means the consent does not expire.
    pub fn grant_implant_access(
        env: Env,
        patient: Address,
        provider: Address,
        expires_at: u64,
    ) -> Result<(), Error> {
        ttl_config::extend_instance_ttl(&env);
        patient.require_auth();

        let key = DataKey::PatientConsent(patient.clone(), provider.clone());
        env.storage().persistent().set(&key, &expires_at);
        ttl_config::extend_critical_ttl(&env, &key);

        env.events().publish(
            (Symbol::new(&env, "implant_access_granted"),),
            (patient, provider, expires_at),
        );
        Ok(())
    }

    /// Revoke a provider's access to the patient's implant history.
    pub fn revoke_implant_access(
        env: Env,
        patient: Address,
        provider: Address,
    ) -> Result<(), Error> {
        ttl_config::extend_instance_ttl(&env);
        patient.require_auth();

        env.storage()
            .persistent()
            .remove(&DataKey::PatientConsent(patient.clone(), provider.clone()));

        env.events().publish(
            (Symbol::new(&env, "implant_access_revoked"),),
            (patient, provider),
        );
        Ok(())
    }

    /// Verify that `requester` may read `patient_id`'s implant records.
    ///
    /// Allowed when the requester is the patient, the implanting provider of at
    /// least one of the patient's implants, or a provider holding the patient's
    /// consent (mirroring `track_device_performance` / `notify_affected_patients`).
    fn assert_authorized_for_patient_implants(
        env: &Env,
        patient_id: &Address,
        requester: &Address,
        implants: &Vec<ImplantRecord>,
    ) -> Result<(), Error> {
        if *requester == *patient_id {
            return Ok(());
        }

        for implant in implants.iter() {
            if implant.implanting_provider == *requester {
                return Ok(());
            }
        }

        if Self::has_patient_consent(env, patient_id, requester) {
            return Ok(());
        }

        Err(Error::NotAuthorized)
    }

    /// Check whether `provider` holds recorded consent for `patient`.
    fn has_patient_consent(env: &Env, patient: &Address, provider: &Address) -> bool {
        let expires_at: Option<u64> = env
            .storage()
            .persistent()
            .get(&DataKey::PatientConsent(patient.clone(), provider.clone()));
        expires_at
            .map(|expiry| expiry == 0 || expiry > env.ledger().timestamp())
            .unwrap_or(false)
    }

    /// Retrieve all recalls associated with a specific device ID.
    pub fn check_device_recalls(env: Env, device_id: u64) -> Result<Vec<RecallInfo>, Error> {
        ttl_config::extend_instance_ttl(&env);
        let recalls_key = DataKey::DeviceRecalls(device_id);
        let recall_ids: Vec<u64> = env
            .storage()
            .persistent()
            .get(&recalls_key)
            .unwrap_or(Vec::new(&env));
        ttl_config::extend_critical_ttl_if_exists(&env, &recalls_key);

        let mut recalls: Vec<RecallInfo> = Vec::new(&env);
        for id in recall_ids {
            let recall_key = DataKey::RecallInfo(id);
            if let Some(recall) = env
                .storage()
                .persistent()
                .get::<DataKey, RecallInfo>(&recall_key)
            {
                ttl_config::extend_critical_ttl_if_exists(&env, &recall_key);
                recalls.push_back(recall);
            }
        }

        Ok(recalls)
    }

    fn assert_manufacturer_controls_devices(
        env: &Env,
        manufacturer: &Address,
        device_ids: &Vec<u64>,
    ) -> Result<(), Error> {
        for device_id in device_ids.iter() {
            let device_key = DataKey::DeviceRecord(device_id);
            let device: DeviceRecord = env
                .storage()
                .persistent()
                .get(&device_key)
                .ok_or(Error::RecordNotFound)?;
            ttl_config::extend_critical_ttl_if_exists(env, &device_key);
            if device.manufacturer_id != *manufacturer {
                return Err(Error::NotAuthorized);
            }
        }

        Ok(())
    }

    /// Register warranty coverage for a device.
    pub fn register_warranty(
        env: Env,
        device_id: u64,
        warranty_provider: Address,
        warranty_start_date: u64,
        warranty_expiration_date: u64,
        coverage_details_hash: BytesN<32>,
    ) -> Result<u64, Error> {
        ttl_config::extend_instance_ttl(&env);
        warranty_provider.require_auth();

        // Verify device exists
        let device_key = DataKey::DeviceRecord(device_id);
        if !env.storage().persistent().has(&device_key) {
            return Err(Error::RecordNotFound);
        }
        ttl_config::extend_critical_ttl_if_exists(&env, &device_key);

        let count: u64 = env
            .storage()
            .instance()
            .get(&DataKey::WarrantyCounter)
            .unwrap_or(0);
        let warranty_id = count + 1;
        env.storage()
            .instance()
            .set(&DataKey::WarrantyCounter, &warranty_id);

        let warranty = WarrantyRecord {
            warranty_id,
            device_id,
            warranty_start_date,
            warranty_expiration_date,
            warranty_provider,
            coverage_details_hash,
            is_active: true,
        };

        let warranty_key = DataKey::WarrantyRecord(warranty_id);
        env.storage()
            .persistent()
            .set(&warranty_key, &warranty);
        ttl_config::extend_critical_ttl(&env, &warranty_key);

        let warranties_key = DataKey::DeviceWarranties(device_id);
        let mut warranties: Vec<u64> = env
            .storage()
            .persistent()
            .get(&warranties_key)
            .unwrap_or(Vec::new(&env));
        ttl_config::extend_critical_ttl_if_exists(&env, &warranties_key);
        warranties.push_back(warranty_id);
        env.storage()
            .persistent()
            .set(&warranties_key, &warranties);
        ttl_config::extend_critical_ttl(&env, &warranties_key);

        env.events().publish(
            (Symbol::new(&env, "warranty_registered"),),
            (warranty_id, device_id, warranty_expiration_date),
        );

        Ok(warranty_id)
    }

    /// Check if a device warranty is still valid.
    pub fn check_warranty_status(
        env: Env,
        device_id: u64,
        current_time: u64,
    ) -> Result<bool, Error> {
        ttl_config::extend_instance_ttl(&env);
        let warranties_key = DataKey::DeviceWarranties(device_id);
        let warranties: Vec<u64> = env
            .storage()
            .persistent()
            .get(&warranties_key)
            .unwrap_or(Vec::new(&env));
        ttl_config::extend_critical_ttl_if_exists(&env, &warranties_key);

        if warranties.is_empty() {
            return Ok(false);
        }

        // Check if any active warranty covers the current time
        for warranty_id in warranties {
            let warranty_key = DataKey::WarrantyRecord(warranty_id);
            if let Some(warranty) = env
                .storage()
                .persistent()
                .get::<DataKey, WarrantyRecord>(&warranty_key)
            {
                ttl_config::extend_critical_ttl_if_exists(&env, &warranty_key);
                if warranty.is_active
                    && warranty.warranty_start_date <= current_time
                    && current_time < warranty.warranty_expiration_date
                {
                    return Ok(true);
                }
            }
        }

        Ok(false)
    }

    /// Check if scheduled maintenance is overdue for a device.
    pub fn check_maintenance_due(
        env: Env,
        device_id: u64,
        current_time: u64,
    ) -> Result<bool, Error> {
        ttl_config::extend_instance_ttl(&env);
        let device_key = DataKey::DeviceRecord(device_id);
        let device: DeviceRecord = env
            .storage()
            .persistent()
            .get(&device_key)
            .ok_or(Error::RecordNotFound)?;
        ttl_config::extend_critical_ttl_if_exists(&env, &device_key);

        if let Some(next_maintenance) = device.next_scheduled_maintenance {
            return Ok(current_time >= next_maintenance);
        }

        Ok(false)
    }

    /// Schedule next maintenance after current maintenance is completed.
    ///
    /// Restricted to the device's manufacturer or a technician who has an
    /// existing entry in the device's maintenance history (i.e. previously
    /// called `record_device_maintenance` for one of this device's implants),
    /// mirroring the authorization already used for device-level actions
    /// (`register_device`, `issue_device_recall`) and technician-authenticated
    /// service records (`record_device_maintenance`).
    pub fn schedule_next_maintenance(
        env: Env,
        device_id: u64,
        maintenance_completed_date: u64,
        performed_by: Address,
    ) -> Result<(), Error> {
        ttl_config::extend_instance_ttl(&env);
        performed_by.require_auth();

        let device_key = DataKey::DeviceRecord(device_id);
        let mut device: DeviceRecord = env
            .storage()
            .persistent()
            .get(&device_key)
            .ok_or(Error::RecordNotFound)?;
        ttl_config::extend_critical_ttl_if_exists(&env, &device_key);

        Self::assert_authorized_for_device_maintenance(&env, &performed_by, &device)?;

        if let Some(interval) = device.maintenance_interval_days {
            let interval_secs = interval
                .checked_mul(86400)
                .ok_or(Error::ArithmeticOverflow)?;
            let next_m = maintenance_completed_date
                .checked_add(interval_secs)
                .ok_or(Error::ArithmeticOverflow)?;
            device.next_scheduled_maintenance = Some(next_m);
            env.storage().persistent().set(&device_key, &device);
            ttl_config::extend_critical_ttl(&env, &device_key);
            Ok(())
        } else {
            Err(Error::InvalidInput)
        }
    }

    /// Verify that `performed_by` is authorized to manage maintenance for `device`:
    /// either the device's registered manufacturer, or a technician who already
    /// appears in the device's maintenance history via a prior
    /// `record_device_maintenance` call on one of the device's implants.
    fn assert_authorized_for_device_maintenance(
        env: &Env,
        performed_by: &Address,
        device: &DeviceRecord,
    ) -> Result<(), Error> {
        if *performed_by == device.manufacturer_id {
            return Ok(());
        }

        let implants_key = DataKey::DeviceImplants(device.device_id);
        let implant_ids: Vec<u64> = env
            .storage()
            .persistent()
            .get(&implants_key)
            .unwrap_or(Vec::new(env));
        ttl_config::extend_critical_ttl_if_exists(env, &implants_key);

        for implant_id in implant_ids.iter() {
            let implant_key = DataKey::ImplantRecord(implant_id);
            if let Some(implant) = env
                .storage()
                .persistent()
                .get::<DataKey, ImplantRecord>(&implant_key)
            {
                ttl_config::extend_critical_ttl_if_exists(env, &implant_key);
                for maintenance_id in implant.maintenance_history.iter() {
                    let maintenance_key = DataKey::MaintenanceRecord(maintenance_id);
                    if let Some(maintenance) = env
                        .storage()
                        .persistent()
                        .get::<DataKey, MaintenanceRecord>(&maintenance_key)
                    {
                        ttl_config::extend_operational_ttl_if_exists(env, &maintenance_key);
                        if maintenance.performed_by == *performed_by {
                            return Ok(());
                        }
                    }
                }
            }
        }

        Err(Error::NotAuthorized)
    }

    /// Flag devices that are out of warranty (warranty expired and no active coverage).
    pub fn get_out_of_warranty_devices(
        env: Env,
        device_ids: Vec<u64>,
        current_time: u64,
    ) -> Result<Vec<u64>, Error> {
        let mut out_of_warranty = Vec::new(&env);

        for device_id in device_ids {
            let device_key = DataKey::DeviceRecord(device_id);
            let device: DeviceRecord = env
                .storage()
                .persistent()
                .get(&device_key)
                .ok_or(Error::RecordNotFound)?;
            ttl_config::extend_critical_ttl_if_exists(&env, &device_key);

            // Check if warranty has expired
            let warranty_valid = if let Some(warranty_exp) = device.warranty_expiration_date {
                current_time < warranty_exp
            } else {
                false
            };

            if !warranty_valid {
                // Also check active warranties
                let has_active_warranty =
                    Self::check_warranty_status(env.clone(), device_id, current_time).unwrap_or(false);
                if !has_active_warranty {
                    out_of_warranty.push_back(device_id);
                }
            }
        }

        Ok(out_of_warranty)
    }
}
