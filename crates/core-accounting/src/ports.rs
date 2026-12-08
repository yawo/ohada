//! Ports d'infrastructure: file de traitement et reglages HITL par tenant.
//! Aucune dependance: les implementations (Tokio en local, Redis en prod) vivent dans d'autres crates.
//! Non compile (pas de toolchain disponible): lancer `cargo test` dans crates/core-accounting.

use crate::model::{HitlReason, HitlReasonCode, Severity, Xof};

/// Reglages HITL d'un tenant (cabinet comptable), lus dans la table `tenants`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TenantHitlSettings {
    /// 0 = controle desactive.
    pub amount_threshold_xof: i64,
    pub confidence_threshold_bp: u16,
}

impl Default for TenantHitlSettings {
    fn default() -> Self {
        // Defauts provisoires, voir migrations/0001_ledger.sql.
        Self { amount_threshold_xof: 1_000_000, confidence_threshold_bp: 8_500 }
    }
}

impl TenantHitlSettings {
    /// Raison HITL si le montant TTC depasse le seuil du tenant (strictement superieur).
    pub fn amount_reason(&self, total_ttc: Xof) -> Option<HitlReason> {
        if self.amount_threshold_xof > 0 && total_ttc.0 > self.amount_threshold_xof {
            Some(HitlReason {
                code: HitlReasonCode::AmountOverThreshold,
                severity: Severity::Blocking,
                policy_id: Some("AMOUNT_OVER_THRESHOLD".into()),
                detail: None,
            })
        } else {
            None
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Job {
    pub id: String,
    pub tenant_id: String,
    pub kind: String,
    pub payload_json: String,
}

#[derive(Debug)]
pub struct QueueError(pub String);

/// File de traitement. Local: Tokio seul. Prod: Redis.
pub trait JobQueue {
    fn enqueue(&self, job: Job) -> impl std::future::Future<Output = Result<(), QueueError>> + Send;
    fn dequeue(&self) -> impl std::future::Future<Output = Result<Option<Job>, QueueError>> + Send;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn threshold_is_strict_and_zero_disables() {
        let s = TenantHitlSettings::default();
        assert!(s.amount_reason(Xof(1_000_000)).is_none());
        assert!(s.amount_reason(Xof(1_000_001)).is_some());
        let off = TenantHitlSettings { amount_threshold_xof: 0, ..s };
        assert!(off.amount_reason(Xof(i64::MAX)).is_none());
    }
}
