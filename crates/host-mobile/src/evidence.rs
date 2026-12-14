//! Export has no arbitrary text fields. Use anonymous lab inventory and evidence
//! numbers, never device serials, free-form notes, provider payloads or URLs.
use crate::{PushChannel, Verdict};
use core_model::{NetworkKind, Platform};
use serde::Serialize;
use std::num::NonZeroU32;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum CaseId {
    M0,
    M1,
    M2,
    M3,
    M4,
    A01,
    A02,
    T01,
    T02,
    C01,
    C02,
    C03,
    P01,
    P02,
    P03,
    H01,
    H02,
    S01,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct OsAndDevice {
    pub os: Platform,
    pub version: [u16; 3],
    pub lab_model: NonZeroU32,
}

#[derive(Clone, Copy, Debug, Serialize)]
pub struct TestContext {
    pub case_id: CaseId,
    pub os_and_device: OsAndDevice,
    pub app_build: NonZeroU32,
    pub pbx_version: [u16; 4],
    pub official_baseline_version: [u16; 4],
    pub network: NetworkKind,
    pub push_channel: Option<PushChannel>,
}

#[derive(Clone, Copy, Default, Debug, Serialize)]
pub struct P95Metrics {
    pub locked_attempts: u32,
    pub displayed_before_cancel: u32,
    pub incoming_ms: Option<u32>,
    pub answer_to_two_way_ms: Option<u32>,
    pub online_history_ms: Option<u32>,
    pub catchup_50_ms: Option<u32>,
    pub duplicates: u32,
    pub false_missed: u32,
}
impl P95Metrics {
    pub fn meets_review_targets(&self) -> bool {
        self.locked_attempts >= 50
            && self.displayed_before_cancel <= self.locked_attempts
            && u64::from(self.displayed_before_cancel) * 50 >= u64::from(self.locked_attempts) * 49
            && self.incoming_ms.is_some_and(|v| v <= 5000)
            && self.answer_to_two_way_ms.is_some_and(|v| v <= 2000)
            && self.online_history_ms.is_some_and(|v| v <= 10000)
            && self.catchup_50_ms.is_some_and(|v| v <= 30000)
            && self.duplicates == 0
            && self.false_missed == 0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum Observation {
    Untested,
    MetCriteria,
    AllTargetChannelsVerified,
    JointRegressionVerified,
    Failed,
    OfficialBaselineBlocked,
    UnsupportedBinding,
    UnsupportedDelivery,
    LockedCall {
        idle_minutes: u16,
        system_reclaimed_tested: bool,
        system_reported: bool,
        answered: bool,
        bidirectional: bool,
        timestamps_recorded: bool,
    },
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum ResultVerdict {
    Untested,
    Passed,
    Failed,
    Blocked,
}

/// Attestations by the authorized tester. Synthetic and manual push trials
/// cannot supply a real PBX delivery attestation.
#[derive(Clone, Copy, Debug)]
pub struct Trial {
    pub evidence_id: NonZeroU32,
    pub verified: bool,
    pub physical_device: bool,
    pub own_signed_app: bool,
    pub real_pbx_call: bool,
    pub official_compared: bool,
    pub actual: Observation,
    pub p95_metrics: Option<P95Metrics>,
}

#[derive(Debug, Serialize)]
pub struct EvidenceRecord {
    #[serde(skip)]
    binding: Option<crate::BindingId>,
    #[serde(flatten)]
    context: TestContext,
    expected: &'static str,
    actual: Observation,
    evidence_id: Option<NonZeroU32>,
    verdict: ResultVerdict,
    p95_metrics: Option<P95Metrics>,
}
impl EvidenceRecord {
    pub(crate) fn applies_to(&self, id: crate::BindingId) -> bool {
        self.binding == Some(id)
    }
    pub fn verdict(&self) -> ResultVerdict {
        self.verdict
    }
    pub fn channel_result(&self) -> Option<(PushChannel, Verdict)> {
        if self.context.case_id != CaseId::P01 {
            return None;
        }
        let channel = self.context.push_channel?;
        let verdict = match (self.verdict, self.actual) {
            (ResultVerdict::Passed, _) => Verdict::Passed,
            (ResultVerdict::Blocked, Observation::OfficialBaselineBlocked) => {
                Verdict::EnvironmentBlocked
            }
            (
                ResultVerdict::Blocked,
                Observation::UnsupportedBinding | Observation::UnsupportedDelivery,
            ) => Verdict::ConfirmedUnsupported,
            _ => Verdict::InsufficientEvidence,
        };
        Some((channel, verdict))
    }
}
impl CaseId {
    fn expected(self) -> &'static str {
        use CaseId::*;
        match self {
            M0 => "Protocol, identity, media path and permissions verified",
            M1 => "Official provisioning, renewal, logout and two-way calls",
            M2 => "Both desktops pass applicable cases and upgrades",
            M3 => "Native calls, audio, push and history on every target channel",
            M4 => "Four signed packages and joint regression accepted",
            A01 => "Single account across both import paths",
            A02 => "Safe import failure",
            T01 => "Two renewals and device logout",
            T02 => "Accurate recovery status",
            C01 => "Two-way calls and single release",
            C02 => "Audio controls and DTMF",
            C03 => "Transfer and rollback",
            P01 => "30 min locked and OS reclaim, timed system call and two-way audio",
            P02 => "One ring, stop on desktop answer, zero false missed",
            P03 => "New binding reachable, retired bindings silent",
            H01 => "Official history matches after offline pagination",
            H02 => "Distinct calls and complete resumed history",
            S01 => "No secrets or cross-account data",
        }
    }
}

#[derive(Default, Debug, Serialize)]
pub struct AcceptanceEvidenceRecorder(Vec<EvidenceRecord>);
impl AcceptanceEvidenceRecorder {
    pub fn record(
        &mut self,
        context: TestContext,
        binding: Option<crate::BindingId>,
        trial: Option<Trial>,
    ) -> &EvidenceRecord {
        use Observation::*;
        let mut row = EvidenceRecord {
            binding,
            context,
            expected: context.case_id.expected(),
            actual: Untested,
            evidence_id: None,
            verdict: ResultVerdict::Untested,
            p95_metrics: None,
        };
        let push = matches!(
            context.case_id,
            CaseId::P01 | CaseId::P02 | CaseId::P03 | CaseId::M3
        );
        if let Some(t) = trial.filter(|t| {
            t.verified
                && t.actual != Untested
                && context.pbx_version[0] > 0
                && context.official_baseline_version[0] > 0
                && context.os_and_device.version[0] > 0
                && t.p95_metrics
                    .is_none_or(|m| m.displayed_before_cancel <= m.locked_attempts)
                && binding.is_none_or(|b| Some(b.channel) == context.push_channel)
                && (!matches!(context.case_id, CaseId::M4 | CaseId::H01 | CaseId::H02)
                    || t.official_compared)
                && (!push
                    || (t.physical_device
                        && t.own_signed_app
                        && t.official_compared
                        && context
                            .push_channel
                            .is_some_and(|c| c.platform() == context.os_and_device.os)
                        && (t.real_pbx_call
                            || matches!(
                                t.actual,
                                OfficialBaselineBlocked | UnsupportedBinding | UnsupportedDelivery
                            ))))
        }) {
            row.actual = t.actual;
            row.evidence_id = Some(t.evidence_id);
            row.p95_metrics = t.p95_metrics;
            row.verdict = match t.actual {
                OfficialBaselineBlocked | UnsupportedBinding | UnsupportedDelivery => {
                    ResultVerdict::Blocked
                }
                LockedCall {
                    idle_minutes: 30..,
                    system_reclaimed_tested: true,
                    system_reported: true,
                    answered: true,
                    bidirectional: true,
                    timestamps_recorded: true,
                } if context.case_id == CaseId::P01 => ResultVerdict::Passed,
                AllTargetChannelsVerified if context.case_id == CaseId::M3 => ResultVerdict::Passed,
                JointRegressionVerified
                    if context.case_id == CaseId::M4
                        && t.physical_device
                        && t.own_signed_app
                        && t.real_pbx_call =>
                {
                    ResultVerdict::Passed
                }
                MetCriteria
                    if !matches!(context.case_id, CaseId::P01 | CaseId::M3 | CaseId::M4) =>
                {
                    ResultVerdict::Passed
                }
                Failed | LockedCall { .. } => ResultVerdict::Failed,
                _ => ResultVerdict::Untested,
            };
        }
        // One recorder represents a single acceptance campaign. An unresolved
        // unsupported target blocks that channel and joint sign-off.
        if row.verdict == ResultVerdict::Passed
            && self.0.iter().any(|previous| {
                matches!(previous.channel_result(),Some((channel,Verdict::ConfirmedUnsupported))
                if matches!(context.case_id,CaseId::M3|CaseId::M4)
                || (push && context.push_channel==Some(channel)))
            })
        {
            row.verdict = ResultVerdict::Blocked;
        }
        self.0.push(row);
        self.0.last().unwrap()
    }
    pub fn export(&self) -> serde_json::Result<String> {
        serde_json::to_string(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn metrics_keep_misses_separate_from_successful_sample_latency() {
        let mut m = P95Metrics {
            locked_attempts: 50,
            displayed_before_cancel: 49,
            incoming_ms: Some(5000),
            answer_to_two_way_ms: Some(2000),
            online_history_ms: Some(10000),
            catchup_50_ms: Some(30000),
            ..Default::default()
        };
        assert!(m.meets_review_targets());
        m.displayed_before_cancel = 48;
        assert!(!m.meets_review_targets());
        m.displayed_before_cancel = 50;
        m.false_missed = 1;
        assert!(!m.meets_review_targets());
        assert!(!P95Metrics::default().meets_review_targets());
    }
    #[test]
    fn no_evidence_never_implies_completion() {
        let mut log = AcceptanceEvidenceRecorder::default();
        use CaseId::*;
        for case_id in [M0, M1, M2, M3, M4, P01, P02, P03, H01, H02, S01] {
            let ctx = TestContext {
                case_id,
                os_and_device: OsAndDevice {
                    os: Platform::Android,
                    version: [15, 0, 0],
                    lab_model: NonZeroU32::MIN,
                },
                app_build: NonZeroU32::MIN,
                pbx_version: [20, 0, 0, 0],
                official_baseline_version: [20, 0, 0, 0],
                network: NetworkKind::Wifi,
                push_channel: None,
            };
            assert_eq!(
                log.record(ctx, None, None).verdict(),
                ResultVerdict::Untested
            );
        }
        let rows: serde_json::Value = serde_json::from_str(&log.export().unwrap()).unwrap();
        assert_eq!(rows.as_array().unwrap().len(), 11);
        assert_eq!(rows[0].as_object().unwrap().len(), 12);
        assert!(rows[0]["evidence_id"].is_null());
    }
}
