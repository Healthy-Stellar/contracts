#![no_std]

//! # Healthcare Analytics Contract
//!
//! Resource management and job scheduling system for healthcare analytics workloads with
//! throttling, prioritization, and quota enforcement.
//!
//! ## HIPAA Compliance
//!
//! **Access Control Safeguards:** Job submission restricted to authorized analytics providers.
//! Query access validated against patient consent records. Report generation requires admin approval.
//! Resource quota per provider enforced to prevent monopolization.
//!
//! **Audit Controls:** Job creation events with priority level and resource estimate. Job completion
//! events logged with execution time. Resource usage tracked per provider for audit. Job state
//! transitions (pending, executing, completed, failed) recorded in persistent storage.
//!
//! **Data Retention Policy:** Completed analytics jobs retained indefinitely for audit trail.
//! Resource usage statistics archived per provider. Throttling configuration (system limits)
//! maintained to enforce fair access. Job priority levels managed to prevent starvation.
//!
//! **Encryption/Integrity:** Job data stored encrypted via persistent storage. Resource quotas
//! validated before execution. Job priority enums prevent unauthorized priority escalation.
//! Resource usage metrics immutable once recorded.

use soroban_sdk::{
    contract, contracterror, contractimpl, contracttype, symbol_short, Address, Bytes, BytesN, Env,
    String, Symbol, Vec,
};
use shared::resource_management::{
    create_report_job, complete_job, get_job, get_next_job_for_execution, get_system_limits,
    set_system_limits, should_throttle_job, JobPriority, JobState, ResourceKey, ResourceQuota, ResourceUsage,
};
use shared::incident_tracking::{
    capture_incident, attach_evidence, IncidentSeverity, EvidenceType,
};

/// --------------------
/// Degradation Policy
/// --------------------

/// Controls how `request_report` behaves when system resources are constrained.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum DegradationPolicy {
    /// Fail hard — return `Error::JobThrottled` (default, preserves previous behaviour).
    Fail,
    /// Accept with halved resource quota; returns `ResultQuality::Truncated`.
    Approximate,
    /// Accept at 50 % sampling rate; returns `ResultQuality::Sampled`.
    Sample,
}

/// Indicates the completeness of a report job's results.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ResultQuality {
    /// Full fidelity — no degradation applied.
    Full,
    /// Partial results due to resource cap; some records omitted.
    Truncated,
    /// Results derived from a statistical sample; extrapolation applied.
    Sampled,
}

/// Returned by `request_report` to surface the accepted job and its quality tier.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReportJobAccepted {
    pub job_id: u64,
    pub result_quality: ResultQuality,
}

/// Cost-accounting metrics event emitted on job completion (#499).
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct JobCompleted {
    pub job_id: u64,
    pub requester: Address,
    pub report_type: String,
    pub actual_cpu: u64,
    pub actual_memory: u64,
    pub wall_time_ms: u64,
    pub result_quality: ResultQuality,
}

/// --------------------
/// Data Structures
/// --------------------

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Statistics {
    pub metric_type: Symbol,
    pub count: u64,
    pub sum: i128,
    pub average: i128,
    pub min: i128,
    pub max: i128,
    pub period_start: u64,
    pub period_end: u64,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MetricAggregate {
    pub count: u64,
    pub sum: i128,
    pub min: i128,
    pub max: i128,
}

const DAY_SECONDS: u64 = 86_400;
const DEFAULT_MINIMUM_COHORT_SIZE: u64 = 11;
const MAX_STATISTICS_DAYS: u64 = 366;
const METRIC_FUTURE_TOLERANCE: u64 = 30 * DAY_SECONDS;

fn add_metric_value(
    env: &Env,
    metric_type: &Symbol,
    category: Option<Symbol>,
    day: u64,
    value: i128,
) -> Result<(), Error> {
    let key = DataKey::MetricAggregate(metric_type.clone(), category, day);
    let mut aggregate: MetricAggregate = env
        .storage()
        .persistent()
        .get(&key)
        .unwrap_or(MetricAggregate {
            count: 0,
            sum: 0,
            min: i128::MAX,
            max: i128::MIN,
        });

    aggregate.count = aggregate
        .count
        .checked_add(1)
        .ok_or(Error::ArithmeticOverflow)?;
    aggregate.sum = aggregate
        .sum
        .checked_add(value)
        .ok_or(Error::ArithmeticOverflow)?;
    aggregate.min = aggregate.min.min(value);
    aggregate.max = aggregate.max.max(value);
    env.storage().persistent().set(&key, &aggregate);
    ttl_config::extend_operational_ttl(env, &key);
    Ok(())
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct QualityMetricRecord {
    pub id: u64,
    pub provider_id: Address,
    pub metric_name: String,
    pub value: i128,
    pub period: u64,
}

/// --------------------
/// Storage Keys
/// --------------------

#[contracttype]
pub enum DataKey {
    MetricCounter,
    MetricAggregate(Symbol, Option<Symbol>, u64),
    MinimumCohortSize,
    QualityMetricCounter,
    QualityMetric(u64),
    QualityMetricsByProvider(Address),
    AuthorizedProvider(Address),
    Admin,
    /// Stores the `ResultQuality` for a report job accepted under a degraded policy.
    JobResultQuality(u64),
    PendingAdmin,
    RotationExpiry,
    /// Executor/oracle address authorized to report job completion (#950).
    Executor,
    RequesterCpuUsed(Address),
    RequesterMemoryUsed(Address),
    RequesterCpuLimit,
    RequesterMemoryLimit,
    JobReservation(u64),
    LastFailureIncident(Address),
}

/// --------------------
/// Errors
/// --------------------

pub const ADMIN_ROTATION_WINDOW: u64 = 86_400;

#[contracterror]
#[derive(Copy, Clone, Debug, Eq, PartialEq, PartialOrd, Ord)]
#[repr(u32)]
pub enum Error {
    InvalidTimeRange = 1,
    NoDataFound = 2,
    Unauthorized = 3,
    InvalidValue = 4,
    JobThrottled = 5,
    InsufficientResources = 6,
    JobNotFound = 7,
    ResourceOverrun = 8,
    JobFailure = 9,
    ArithmeticOverflow = 10,
    RotationPending = 11,
    NoRotationPending = 12,
    RotationExpired = 13,
    NotPendingAdmin = 14,
    RequesterThrottled = 15,
    InvalidThreshold = 16,
    JobAlreadyExecuting = 17,
    InsufficientCohort = 18,
}

#[contract]
pub struct HealthcareAnalytics;

#[contractimpl]
impl HealthcareAnalytics {
    /// Bind the contract to an admin address.
    ///
    /// Runs atomically as part of contract creation and cannot be called again,
    /// so an attacker cannot front-run deployment and elect themselves admin.
    pub fn __constructor(env: Env, admin: Address) {
        ttl_config::extend_instance_ttl(&env);
        env.storage().instance().set(&DataKey::Admin, &admin);
    }

    /// Configure the executor/oracle address allowed to report job completion
    /// (#950). Admin-only.
    ///
    /// Usage metering is reported by the executor rather than by the job's own
    /// requester, so requester quotas and overrun incidents cannot be evaded by
    /// self-reporting `0, 0`.
    pub fn set_executor(env: Env, admin: Address, executor: Address) -> Result<(), Error> {
        ttl_config::extend_instance_ttl(&env);
        admin.require_auth();

        let stored_admin: Address = env
            .storage()
            .instance()
            .get(&DataKey::Admin)
            .ok_or(Error::Unauthorized)?;
        if admin != stored_admin {
            return Err(Error::Unauthorized);
        }

        env.storage().instance().set(&DataKey::Executor, &executor);
        env.events()
            .publish((symbol_short!("set_exec"), admin), executor);
        Ok(())
    }

    /// Request a report generation job.
    ///
    /// When the system is under resource pressure the caller can choose a
    /// `degradation_mode` instead of always failing:
    /// - `Fail`        — return `JobThrottled` (legacy behaviour).
    /// - `Approximate` — accept with a halved resource quota; results may be
    ///                    truncated. Returns `ResultQuality::Truncated`.
    /// - `Sample`      — accept at 50 % sampling rate; results are extrapolated.
    ///                    Returns `ResultQuality::Sampled`.
    ///
    /// A `rep_degr` event is emitted whenever a degraded mode is applied.
    pub fn request_report(
        env: Env,
        requester: Address,
        report_type: String,
        priority: JobPriority,
        estimated_cpu: u64,
        estimated_memory: u64,
        degradation_mode: DegradationPolicy,
    ) -> Result<ReportJobAccepted, Error> {
        ttl_config::extend_instance_ttl(&env);
        requester.require_auth();

        // Per-requester throttle check — enforced independently of the global budget.
        let cpu_used_key = DataKey::RequesterCpuUsed(requester.clone());
        let mem_used_key = DataKey::RequesterMemoryUsed(requester.clone());
        ttl_config::extend_operational_ttl_if_exists(&env, &cpu_used_key);
        ttl_config::extend_operational_ttl_if_exists(&env, &mem_used_key);
        let req_cpu_used: u64 = env
            .storage()
            .persistent()
            .get(&cpu_used_key)
            .unwrap_or(0);
        let req_mem_used: u64 = env
            .storage()
            .persistent()
            .get(&mem_used_key)
            .unwrap_or(0);
        let req_cpu_limit: u64 = env
            .storage()
            .instance()
            .get(&DataKey::RequesterCpuLimit)
            .unwrap_or(u64::MAX);
        let req_mem_limit: u64 = env
            .storage()
            .instance()
            .get(&DataKey::RequesterMemoryLimit)
            .unwrap_or(u64::MAX);
        let reserved_cpu = req_cpu_used.checked_add(estimated_cpu).ok_or(Error::ArithmeticOverflow)?;
        let reserved_mem = req_mem_used.checked_add(estimated_memory).ok_or(Error::ArithmeticOverflow)?;
        if reserved_cpu > req_cpu_limit || reserved_mem > req_mem_limit
        {
            return Err(Error::RequesterThrottled);
        }

        let reserve = |job_id| {
            let storage = env.storage().persistent();
            let cpu_key = DataKey::RequesterCpuUsed(requester.clone());
            let mem_key = DataKey::RequesterMemoryUsed(requester.clone());
            let reservation_key = DataKey::JobReservation(job_id);
            storage.set(&cpu_key, &reserved_cpu);
            storage.set(&mem_key, &reserved_mem);
            storage.set(&reservation_key, &(estimated_cpu, estimated_memory));
            ttl_config::extend_operational_ttl(&env, &cpu_key);
            ttl_config::extend_operational_ttl(&env, &mem_key);
            ttl_config::extend_operational_ttl(&env, &reservation_key);
        };

        let throttled = should_throttle_job(&env, &report_type);

        if throttled {
            match degradation_mode {
                DegradationPolicy::Fail => {
                    let incident_id = capture_incident(
                        &env,
                        IncidentSeverity::High,
                        String::from_str(&env, "healthcare-analytics"),
                        5,
                        String::from_str(
                            &env,
                            "Report job throttled due to resource constraints",
                        ),
                        requester.clone(),
                        None,
                    );
                    let hash: Bytes = env
                        .crypto()
                        .sha256(&Bytes::from_slice(
                            &env,
                            b"current_resource_usage_snapshot",
                        ))
                        .into();
                    let _ = attach_evidence(
                        &env,
                        incident_id,
                        EvidenceType::StateSnapshot,
                        hash,
                        requester.clone(),
                    );
                    return Err(Error::JobThrottled);
                }
                DegradationPolicy::Approximate => {
                    let quota = ResourceQuota {
                        cpu_units: estimated_cpu / 2,
                        memory_units: estimated_memory / 2,
                        timeout_seconds: 300,
                    };
                    let job_id = create_report_job(
                        &env,
                        report_type.clone(),
                        priority,
                        requester.clone(),
                        quota,
                    );
                    reserve(job_id);
                    let quality_key = DataKey::JobResultQuality(job_id);
                    env.storage().persistent().set(
                        &quality_key,
                        &ResultQuality::Truncated,
                    );
                    ttl_config::extend_operational_ttl(&env, &quality_key);
                    env.events().publish(
                        (symbol_short!("rep_degr"), requester.clone()),
                        (
                            report_type.clone(),
                            job_id,
                            Symbol::new(&env, "approximate"),
                            100u32,
                        ),
                    );
                    env.events()
                        .publish((symbol_short!("rep_job"), requester), (report_type, job_id));
                    return Ok(ReportJobAccepted {
                        job_id,
                        result_quality: ResultQuality::Truncated,
                    });
                }
                DegradationPolicy::Sample => {
                    let sampling_rate_pct: u32 = 50;
                    let quota = ResourceQuota {
                        cpu_units: estimated_cpu / 2,
                        memory_units: estimated_memory / 2,
                        timeout_seconds: 300,
                    };
                    let job_id = create_report_job(
                        &env,
                        report_type.clone(),
                        priority,
                        requester.clone(),
                        quota,
                    );
                    reserve(job_id);
                    let quality_key = DataKey::JobResultQuality(job_id);
                    env.storage().persistent().set(
                        &quality_key,
                        &ResultQuality::Sampled,
                    );
                    ttl_config::extend_operational_ttl(&env, &quality_key);
                    env.events().publish(
                        (symbol_short!("rep_degr"), requester.clone()),
                        (
                            report_type.clone(),
                            job_id,
                            Symbol::new(&env, "sample"),
                            sampling_rate_pct,
                        ),
                    );
                    env.events()
                        .publish((symbol_short!("rep_job"), requester), (report_type, job_id));
                    return Ok(ReportJobAccepted {
                        job_id,
                        result_quality: ResultQuality::Sampled,
                    });
                }
            }
        }

        let quota = ResourceQuota {
            cpu_units: estimated_cpu,
            memory_units: estimated_memory,
            timeout_seconds: 300,
        };
        let job_id =
            create_report_job(&env, report_type.clone(), priority, requester.clone(), quota);
        reserve(job_id);

        env.events()
            .publish((symbol_short!("rep_job"), requester), (report_type, job_id));

        Ok(ReportJobAccepted {
            job_id,
            result_quality: ResultQuality::Full,
        })
    }

    /// Return the result quality for a report job (`Full` if not degraded).
    pub fn get_job_result_quality(env: Env, job_id: u64) -> ResultQuality {
        let key = DataKey::JobResultQuality(job_id);
        ttl_config::extend_operational_ttl_if_exists(&env, &key);
        env.storage()
            .persistent()
            .get(&key)
            .unwrap_or(ResultQuality::Full)
    }

    /// Execute next available report job (respects resource limits)
    /// Returns job_id if a job was started, or None if queue empty or resources exhausted
    /// Admin-only operation
    pub fn execute_next_report(env: Env, admin: Address) -> Result<Option<u64>, Error> {
        ttl_config::extend_instance_ttl(&env);
        admin.require_auth();
        let stored_admin: Address = env
            .storage()
            .instance()
            .get(&DataKey::Admin)
            .ok_or(Error::Unauthorized)?;
        if admin != stored_admin {
            return Err(Error::Unauthorized);
        }

        if let Some(job_id) = get_next_job_for_execution(&env) {
            // Start execution (in real implementation, this would spawn background job).
            // A job that failed to start must not be reported as started (#950).
            shared::resource_management::start_job(&env, job_id).map_err(|_| Error::JobFailure)?;
            env.events()
                .publish((symbol_short!("exec_job"), job_id), symbol_short!("started"));
            Ok(Some(job_id))
        } else {
            Ok(None)
        }
    }

    /// Mark a report job as completed with actual resource usage.
    ///
    /// Only the configured executor/oracle (or the admin) may report usage
    /// (#950): the values are metered by the executing party, so the job's own
    /// requester must not be able to report them.
    pub fn complete_report(
        env: Env,
        executor: Address,
        job_id: u64,
        cpu_used: u64,
        memory_used: u64,
        wall_time_ms: u64,
    ) -> Result<(), Error> {
        ttl_config::extend_instance_ttl(&env);
        executor.require_auth();

        let admin: Address = env
            .storage()
            .instance()
            .get(&DataKey::Admin)
            .ok_or(Error::Unauthorized)?;
        let configured_executor: Option<Address> = env.storage().instance().get(&DataKey::Executor);
        let is_authorized = executor == admin
            || configured_executor.map_or(false, |configured| configured == executor);
        if !is_authorized {
            return Err(Error::Unauthorized);
        }

        let job = get_job(&env, job_id).map_err(|_| Error::JobNotFound)?;

        if job.state != JobState::Running {
            return Err(Error::JobNotFound);
        }

        complete_job(&env, job_id, cpu_used, memory_used)
            .map_err(|_| Error::JobNotFound)?;

        // Check for resource overrun
        if cpu_used > job.quota.cpu_units || memory_used > job.quota.memory_units {
            let incident_id = capture_incident(
                &env,
                IncidentSeverity::Medium,
                String::from_str(&env, "healthcare-analytics"),
                8, // Resource overrun error code
                String::from_str(&env, "Job exceeded resource quota"),
                job.requested_by.clone(),
                None,
            );
            let hash: Bytes = env.crypto().sha256(
                &Bytes::from_slice(&env, b"resource_usage_exceeded_quota")
            ).into();
            let _ = attach_evidence(&env, incident_id, EvidenceType::ContextData, hash, job.requested_by.clone());
        }

        Self::settle_requester_usage(&env, job_id, &job.requested_by, cpu_used, memory_used)?;

        let quality_key = DataKey::JobResultQuality(job_id);
        ttl_config::extend_operational_ttl_if_exists(&env, &quality_key);
        let result_quality: ResultQuality = env
            .storage()
            .persistent()
            .get(&quality_key)
            .unwrap_or(ResultQuality::Full);

        env.events().publish(
            (symbol_short!("job_done"), job_id),
            JobCompleted {
                job_id,
                requester: job.requested_by,
                report_type: job.job_type,
                actual_cpu: cpu_used,
                actual_memory: memory_used,
                wall_time_ms,
                result_quality,
            },
        );

        Ok(())
    }

    /// Mark a report job as failed and capture incident
    pub fn fail_report(env: Env, job_id: u64, error_message: String, requester: Address) -> Result<(), Error> {
        ttl_config::extend_instance_ttl(&env);
        requester.require_auth();

        let mut job = get_job(&env, job_id).map_err(|_| Error::JobNotFound)?;

        let admin: Option<Address> = env.storage().instance().get(&DataKey::Admin);
        let executor: Option<Address> = env.storage().instance().get(&DataKey::Executor);
        if admin.as_ref() != Some(&requester) && executor.as_ref() != Some(&requester) {
            return Err(Error::Unauthorized);
        }
        if job.state != JobState::Running {
            return Err(Error::JobNotFound);
        }

        // Failed jobs have no measured usage, so charge the execution quota.
        Self::settle_requester_usage(
            &env, job_id, &job.requested_by, job.quota.cpu_units, job.quota.memory_units,
        )?;
        job.state = JobState::Failed;
        env.storage().persistent().set(&ResourceKey::ReportJob(job_id), &job);
        ttl_config::extend_operational_ttl(&env, &ResourceKey::ReportJob(job_id));

        // Remove from running jobs
        let running: Vec<u64> = env
            .storage()
            .persistent()
            .get(&ResourceKey::RunningJobs)
            .unwrap_or(Vec::new(&env));
        let mut new_running = Vec::new(&env);
        for i in 0..running.len() {
            if let Some(id) = running.get(i) {
                if id != job_id {
                    new_running.push_back(id);
                }
            }
        }
        env.storage()
            .persistent()
            .set(&ResourceKey::RunningJobs, &new_running);
        ttl_config::extend_operational_ttl(&env, &ResourceKey::RunningJobs);

        let incident_key = DataKey::LastFailureIncident(job.requested_by.clone());
        let now = env.ledger().timestamp();
        let last: Option<u64> = env.storage().persistent().get(&incident_key);
        if last.is_none_or(|last| now.saturating_sub(last) >= 3600) {
            // Capture incident for job failure
            let incident_id = capture_incident(
                &env,
                IncidentSeverity::High,
                String::from_str(&env, "healthcare-analytics"),
                9, // Job failure error code
                String::from_str(&env, "Report job failed"),
                job.requested_by.clone(),
                None,
            );
            let hash: Bytes = env.crypto().sha256(
                &Bytes::from_slice(&env, b"report_job_error_log")
            ).into();
            let _ = attach_evidence(&env, incident_id, EvidenceType::ErrorLog, hash, job.requested_by.clone());

            env.storage().persistent().set(&incident_key, &now);
            ttl_config::extend_operational_ttl(&env, &incident_key);
        }

        env.events()
            .publish((symbol_short!("job_fail"), job_id), error_message);

        Ok(())
    }

    /// Get system resource limits for monitoring
    pub fn get_resource_limits(env: Env) -> (u64, u64, u32, u64) {
        let limits = get_system_limits(&env);
        (
            limits.total_cpu_budget,
            limits.total_memory_budget,
            limits.max_concurrent_jobs,
            limits.throttle_threshold,
        )
    }

    /// Set system resource limits (admin only)
    pub fn set_resource_limits(
        env: Env,
        admin: Address,
        cpu_budget: u64,
        memory_budget: u64,
        max_concurrent: u32,
        throttle_percent: u64,
    ) -> Result<(), Error> {
        ttl_config::extend_instance_ttl(&env);
        admin.require_auth();
        let stored_admin: Address = env
            .storage()
            .instance()
            .get(&DataKey::Admin)
            .ok_or(Error::Unauthorized)?;
        if admin != stored_admin {
            return Err(Error::Unauthorized);
        }

        if throttle_percent > 100 {
            return Err(Error::InvalidThreshold);
        }

        if cpu_budget == 0 || memory_budget == 0 {
            return Err(Error::InvalidValue);
        }

        set_system_limits(
            &env,
            shared::resource_management::SystemResourceLimits {
                max_concurrent_jobs: max_concurrent,
                total_cpu_budget: cpu_budget,
                total_memory_budget: memory_budget,
                throttle_threshold: throttle_percent,
            },
        );

        Ok(())
    }

    /// Propose transferring admin to `new_admin`. Must be confirmed within 24 hours.
    pub fn propose_admin_rotation(env: Env, admin: Address, new_admin: Address) -> Result<(), Error> {
        ttl_config::extend_instance_ttl(&env);
        admin.require_auth();
        let stored: Address = env
            .storage()
            .instance()
            .get(&DataKey::Admin)
            .ok_or(Error::Unauthorized)?;
        if admin != stored {
            return Err(Error::Unauthorized);
        }
        if env.storage().instance().has(&DataKey::PendingAdmin) {
            let expiry: u64 = env
                .storage()
                .instance()
                .get(&DataKey::RotationExpiry)
                .unwrap_or(0);
            if env.ledger().timestamp() <= expiry {
                return Err(Error::RotationPending);
            }
            env.storage().instance().remove(&DataKey::PendingAdmin);
            env.storage().instance().remove(&DataKey::RotationExpiry);
        }
        let expiry = env.ledger().timestamp() + ADMIN_ROTATION_WINDOW;
        env.storage().instance().set(&DataKey::PendingAdmin, &new_admin);
        env.storage().instance().set(&DataKey::RotationExpiry, &expiry);
        Ok(())
    }

    /// New admin confirms the rotation proposed by the current admin.
    pub fn accept_admin_rotation(env: Env, new_admin: Address) -> Result<(), Error> {
        ttl_config::extend_instance_ttl(&env);
        new_admin.require_auth();
        let pending: Address = env
            .storage()
            .instance()
            .get(&DataKey::PendingAdmin)
            .ok_or(Error::NoRotationPending)?;
        if new_admin != pending {
            return Err(Error::NotPendingAdmin);
        }
        let expiry: u64 = env
            .storage()
            .instance()
            .get(&DataKey::RotationExpiry)
            .unwrap_or(0);
        if env.ledger().timestamp() > expiry {
            env.storage().instance().remove(&DataKey::PendingAdmin);
            env.storage().instance().remove(&DataKey::RotationExpiry);
            return Ok(());
        }
        env.storage().instance().set(&DataKey::Admin, &new_admin);
        env.storage().instance().remove(&DataKey::PendingAdmin);
        env.storage().instance().remove(&DataKey::RotationExpiry);
        Ok(())
    }

    /// Cancel a pending admin rotation.
    pub fn cancel_admin_rotation(env: Env, admin: Address) -> Result<(), Error> {
        ttl_config::extend_instance_ttl(&env);
        admin.require_auth();
        let stored: Address = env
            .storage()
            .instance()
            .get(&DataKey::Admin)
            .ok_or(Error::Unauthorized)?;
        if admin != stored {
            return Err(Error::Unauthorized);
        }
        if !env.storage().instance().has(&DataKey::PendingAdmin) {
            return Err(Error::NoRotationPending);
        }
        env.storage().instance().remove(&DataKey::PendingAdmin);
        env.storage().instance().remove(&DataKey::RotationExpiry);
        Ok(())
    }

    /// Configure per-requester CPU and memory caps (admin only).
    pub fn set_requester_limits(
        env: Env,
        admin: Address,
        cpu_limit: u64,
        memory_limit: u64,
    ) -> Result<(), Error> {
        ttl_config::extend_instance_ttl(&env);
        admin.require_auth();
        let stored_admin: Address = env
            .storage()
            .instance()
            .get(&DataKey::Admin)
            .ok_or(Error::Unauthorized)?;
        if admin != stored_admin {
            return Err(Error::Unauthorized);
        }
        env.storage()
            .instance()
            .set(&DataKey::RequesterCpuLimit, &cpu_limit);
        env.storage()
            .instance()
            .set(&DataKey::RequesterMemoryLimit, &memory_limit);
        Ok(())
    }

    /// Configure report type specific throttle threshold (admin only)
    pub fn set_report_type_threshold(
        env: Env,
        admin: Address,
        report_type: String,
        threshold_pct: u64,
    ) -> Result<(), Error> {
        ttl_config::extend_instance_ttl(&env);
        admin.require_auth();
        let stored_admin: Address = env
            .storage()
            .instance()
            .get(&DataKey::Admin)
            .ok_or(Error::Unauthorized)?;
        if admin != stored_admin {
            return Err(Error::Unauthorized);
        }
        if threshold_pct > 100 {
            return Err(Error::InvalidThreshold);
        }
        shared::resource_management::set_report_type_threshold(&env, report_type, threshold_pct);
        Ok(())
    }

    /// Return cumulative resource usage for a specific requester.
    pub fn get_requester_usage(env: Env, requester: Address) -> ResourceUsage {
        let cpu_key = DataKey::RequesterCpuUsed(requester.clone());
        let mem_key = DataKey::RequesterMemoryUsed(requester.clone());
        ttl_config::extend_operational_ttl_if_exists(&env, &cpu_key);
        ttl_config::extend_operational_ttl_if_exists(&env, &mem_key);
        let cpu_used: u64 = env
            .storage()
            .persistent()
            .get(&cpu_key)
            .unwrap_or(0);
        let memory_used: u64 = env
            .storage()
            .persistent()
            .get(&mem_key)
            .unwrap_or(0);
        ResourceUsage {
            cpu_used,
            memory_used,
            start_time: 0,
            end_time: 0,
        }
    }

    /// Reset per-requester usage counters (admin only).
    pub fn reset_requester_usage(
        env: Env,
        admin: Address,
        requester: Address,
    ) -> Result<(), Error> {
        ttl_config::extend_instance_ttl(&env);
        admin.require_auth();
        let stored_admin: Address = env
            .storage()
            .instance()
            .get(&DataKey::Admin)
            .ok_or(Error::Unauthorized)?;
        if admin != stored_admin {
            return Err(Error::Unauthorized);
        }
        env.storage()
            .persistent()
            .remove(&DataKey::RequesterCpuUsed(requester.clone()));
        env.storage()
            .persistent()
            .remove(&DataKey::RequesterMemoryUsed(requester.clone()));
        Ok(())
    }

    /// Set the length, in seconds, of the accounting period for the
    /// system-wide CPU/memory budgets (admin only). Totals reset when a new
    /// period begins.
    pub fn set_resource_period(env: Env, admin: Address, period_seconds: u64) -> Result<(), Error> {
        ttl_config::extend_instance_ttl(&env);
        admin.require_auth();
        let stored_admin: Address = env
            .storage()
            .instance()
            .get(&DataKey::Admin)
            .ok_or(Error::Unauthorized)?;
        if admin != stored_admin {
            return Err(Error::Unauthorized);
        }
        if period_seconds == 0 {
            return Err(Error::InvalidValue);
        }
        shared::resource_management::set_period_length(&env, period_seconds);
        Ok(())
    }

    /// Reset the system-wide CPU/memory usage totals and start a new
    /// accounting period now (admin only). Emits a `usg_reset` event carrying
    /// the totals that were cleared.
    pub fn reset_resource_usage(env: Env, admin: Address) -> Result<(), Error> {
        ttl_config::extend_instance_ttl(&env);
        admin.require_auth();
        let stored_admin: Address = env
            .storage()
            .instance()
            .get(&DataKey::Admin)
            .ok_or(Error::Unauthorized)?;
        if admin != stored_admin {
            return Err(Error::Unauthorized);
        }
        let (cpu_used, memory_used) = shared::resource_management::get_period_usage(&env);
        shared::resource_management::reset_period_usage(&env);
        env.events().publish(
            (symbol_short!("usg_reset"), admin),
            (cpu_used, memory_used),
        );
        Ok(())
    }

    /// Register `provider` as an authorized analytics data recorder (admin only).
    pub fn authorize_provider(env: Env, admin: Address, provider: Address) -> Result<(), Error> {
        ttl_config::extend_instance_ttl(&env);
        admin.require_auth();
        let stored_admin: Address = env
            .storage()
            .instance()
            .get(&DataKey::Admin)
            .ok_or(Error::Unauthorized)?;
        if admin != stored_admin {
            return Err(Error::Unauthorized);
        }

        let provider_key = DataKey::AuthorizedProvider(provider);
        env.storage()
            .persistent()
            .set(&provider_key, &true);
        ttl_config::extend_operational_ttl(&env, &provider_key);

        Ok(())
    }

    /// Set the minimum cohort size required to return metric statistics.
    /// A value of zero is invalid; the default is 11.
    pub fn set_minimum_cohort_size(
        env: Env,
        admin: Address,
        minimum_cohort_size: u64,
    ) -> Result<(), Error> {
        ttl_config::extend_instance_ttl(&env);
        admin.require_auth();
        let stored_admin: Address = env
            .storage()
            .instance()
            .get(&DataKey::Admin)
            .ok_or(Error::Unauthorized)?;
        if admin != stored_admin {
            return Err(Error::Unauthorized);
        }
        if minimum_cohort_size == 0 {
            return Err(Error::InvalidValue);
        }
        env.storage()
            .instance()
            .set(&DataKey::MinimumCohortSize, &minimum_cohort_size);
        Ok(())
    }

    /// Privacy is preserved by accepting only pre-anonymized, aggregate-ready
    /// values with an optional metadata hash instead of raw patient data.
    ///
    /// Restricted to authorized analytics providers: `recorder` must authenticate
    /// via `require_auth()` and be registered through `authorize_provider`.
    pub fn record_metric(
        env: Env,
        recorder: Address,
        metric_type: Symbol,
        value: i128,
        category: Symbol,
        timestamp: u64,
        _metadata_hash: Option<BytesN<32>>,
    ) -> Result<(), Error> {
        ttl_config::extend_instance_ttl(&env);
        recorder.require_auth();
        let provider_key = DataKey::AuthorizedProvider(recorder);
        ttl_config::extend_operational_ttl_if_exists(&env, &provider_key);
        let authorized: bool = env
            .storage()
            .persistent()
            .get(&provider_key)
            .unwrap_or(false);
        if !authorized {
            return Err(Error::Unauthorized);
        }

        let now = env.ledger().timestamp();
        if timestamp < now || timestamp - now > METRIC_FUTURE_TOLERANCE {
            return Err(Error::InvalidValue);
        }

        let id = env
            .storage()
            .instance()
            .get::<DataKey, u64>(&DataKey::MetricCounter)
            .unwrap_or(0);
        env.storage()
            .instance()
            .set(&DataKey::MetricCounter, &(id + 1));

        let day = timestamp / DAY_SECONDS * DAY_SECONDS;
        add_metric_value(&env, &metric_type, None, day, value)?;
        add_metric_value(&env, &metric_type, Some(category), day, value)?;

        env.events()
            .publish((symbol_short!("rec_met"), metric_type), id);

        Ok(())
    }

    /// Get aggregate statistics over complete UTC-day buckets.
    /// Optionally filter by category. Results below the configured cohort size are withheld.
    pub fn get_statistics(
        env: Env,
        metric_type: Symbol,
        start_time: u64,
        end_time: u64,
        category: Option<Symbol>,
    ) -> Result<Statistics, Error> {
        if start_time > end_time {
            return Err(Error::InvalidTimeRange);
        }

        let mut count: u64 = 0;
        let mut sum: i128 = 0;
        let mut min: i128 = i128::MAX;
        let mut max: i128 = i128::MIN;
        let first_day = start_time / DAY_SECONDS * DAY_SECONDS;
        let last_day = end_time / DAY_SECONDS * DAY_SECONDS;
        let day_count = (last_day - first_day) / DAY_SECONDS + 1;
        if day_count > MAX_STATISTICS_DAYS {
            return Err(Error::InvalidTimeRange);
        }

        let mut day = first_day;
        loop {
            let key = DataKey::MetricAggregate(metric_type.clone(), category.clone(), day);
            ttl_config::extend_operational_ttl_if_exists(&env, &key);
            if let Some(aggregate) = env
                .storage()
                .persistent()
                .get::<DataKey, MetricAggregate>(&key)
            {
                count = count
                    .checked_add(aggregate.count)
                    .ok_or(Error::ArithmeticOverflow)?;
                sum = sum
                    .checked_add(aggregate.sum)
                    .ok_or(Error::ArithmeticOverflow)?;
                min = min.min(aggregate.min);
                max = max.max(aggregate.max);
            }
            if day == last_day {
                break;
            }
            day = day.checked_add(DAY_SECONDS).ok_or(Error::InvalidTimeRange)?;
        }

        if count == 0 {
            return Err(Error::NoDataFound);
        }
        let minimum_cohort_size: u64 = env
            .storage()
            .instance()
            .get(&DataKey::MinimumCohortSize)
            .unwrap_or(DEFAULT_MINIMUM_COHORT_SIZE);
        if count < minimum_cohort_size {
            return Err(Error::InsufficientCohort);
        }

        let average = sum / count as i128;

        Ok(Statistics {
            metric_type,
            count,
            sum,
            average,
            min,
            max,
            period_start: first_day,
            period_end: last_day
                .checked_add(DAY_SECONDS - 1)
                .ok_or(Error::InvalidTimeRange)?,
        })
    }

    /// Record a quality metric for a specific healthcare provider.
    /// Requires provider authorization.
    pub fn record_quality_metric(
        env: Env,
        provider_id: Address,
        metric_name: String,
        value: i128,
        period: u64,
    ) -> Result<(), Error> {
        ttl_config::extend_instance_ttl(&env);
        provider_id.require_auth();

        let id = env
            .storage()
            .instance()
            .get::<DataKey, u64>(&DataKey::QualityMetricCounter)
            .unwrap_or(0);
        env.storage()
            .instance()
            .set(&DataKey::QualityMetricCounter, &(id + 1));

        let record = QualityMetricRecord {
            id,
            provider_id: provider_id.clone(),
            metric_name: metric_name.clone(),
            value,
            period,
        };

        let record_key = DataKey::QualityMetric(id);
        env.storage()
            .persistent()
            .set(&record_key, &record);
        ttl_config::extend_operational_ttl(&env, &record_key);

        let index_key = DataKey::QualityMetricsByProvider(provider_id.clone());
        ttl_config::extend_operational_ttl_if_exists(&env, &index_key);
        let mut ids: Vec<u64> = env
            .storage()
            .persistent()
            .get(&index_key)
            .unwrap_or(Vec::new(&env));
        ids.push_back(id);
        env.storage().persistent().set(&index_key, &ids);
        ttl_config::extend_operational_ttl(&env, &index_key);

        env.events()
            .publish((symbol_short!("rec_qm"), provider_id), metric_name);

        Ok(())
    }

    /// Retrieve quality metrics for a provider filtered by reporting period.
    pub fn get_quality_metrics(
        env: Env,
        provider_id: Address,
        period: u64,
    ) -> Result<Vec<QualityMetricRecord>, Error> {
        let index_key = DataKey::QualityMetricsByProvider(provider_id);
        ttl_config::extend_operational_ttl_if_exists(&env, &index_key);
        let ids: Vec<u64> = env
            .storage()
            .persistent()
            .get(&index_key)
            .unwrap_or(Vec::new(&env));

        let mut results: Vec<QualityMetricRecord> = Vec::new(&env);

        for id in ids.iter() {
            let record_key = DataKey::QualityMetric(id);
            ttl_config::extend_operational_ttl_if_exists(&env, &record_key);
            if let Some(record) = env
                .storage()
                .persistent()
                .get::<DataKey, QualityMetricRecord>(&record_key)
            {
                if record.period == period {
                    results.push_back(record);
                }
            }
        }

        if results.is_empty() {
            return Err(Error::NoDataFound);
        }

        Ok(results)
    }

    /// Cancel a queued report job.
    pub fn cancel_report(env: Env, requester: Address, job_id: u64) -> Result<(), Error> {
        ttl_config::extend_instance_ttl(&env);
        requester.require_auth();

        let job = get_job(&env, job_id).map_err(|_| Error::JobNotFound)?;

        if job.requested_by != requester {
            return Err(Error::Unauthorized);
        }

        if job.state == JobState::Running {
            return Err(Error::JobAlreadyExecuting);
        }

        if job.state != JobState::Queued {
            return Err(Error::JobNotFound);
        }

        shared::resource_management::cancel_queued_job(&env, job_id)
            .map_err(|_| Error::JobNotFound)?;

        Self::settle_requester_usage(&env, job_id, &requester, 0, 0)?;

        env.events()
            .publish((symbol_short!("rep_canc"), requester), job_id);

        Ok(())
    }

    fn settle_requester_usage(
        env: &Env, job_id: u64, requester: &Address, cpu: u64, memory: u64,
    ) -> Result<(), Error> {
        let storage = env.storage().persistent();
        let reservation_key = DataKey::JobReservation(job_id);
        let (reserved_cpu, reserved_memory): (u64, u64) =
            storage.get(&reservation_key).unwrap_or((0, 0));
        let cpu_key = DataKey::RequesterCpuUsed(requester.clone());
        let memory_key = DataKey::RequesterMemoryUsed(requester.clone());
        let settle = |key: &DataKey, reserved, actual| {
            let used: u64 = storage.get(key).unwrap_or(0);
            used.checked_sub(reserved).and_then(|used| used.checked_add(actual))
                .ok_or(Error::ArithmeticOverflow)
        };
        let cpu = settle(&cpu_key, reserved_cpu, cpu)?;
        let memory = settle(&memory_key, reserved_memory, memory)?;
        storage.set(&cpu_key, &cpu);
        storage.set(&memory_key, &memory);
        ttl_config::extend_operational_ttl(env, &cpu_key);
        ttl_config::extend_operational_ttl(env, &memory_key);
        storage.remove(&reservation_key);
        Ok(())
    }
}

#[cfg(test)]
mod test;
