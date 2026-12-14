#![forbid(unsafe_code)]
//! Export by explicit request only. No raw detail strings or arbitrary map
//! keys can be stored in a report. No Deserialize implementation by design.
use core_media::{Codec, DirectionStats, MediaStatsTracker};
use core_model::{NetworkKind, Platform};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};

pub const EXCLUDED_CATEGORIES: &[&str] = &[
    "raw_xml",
    "qr",
    "passwords",
    "tokens",
    "provisioning_links",
    "phone_numbers",
    "raw_sdp",
    "audio",
    "free_text",
    "keys",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Stage {
    Register,
    PushReceive,
    MediaStart,
    HistorySync,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCategory {
    Network,
    Timeout,
    Certificate,
    Authentication,
    Permission,
    Codec,
    Device,
    Protocol,
    Unavailable,
    Other,
}
#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FailureStep {
    Connect,
    Authenticate,
    Receive,
    Validate,
    Negotiate,
    OpenDevice,
    Fetch,
    Commit,
}

#[derive(Debug, Default, Serialize)]
struct Failures {
    register: Option<FailureStep>,
    push_receive: Option<FailureStep>,
    media_start: Option<FailureStep>,
    history_sync: Option<FailureStep>,
}
#[derive(Debug, Serialize)]
struct Metrics {
    packets: u64,
    lost: u64,
    jitter_ms: u32,
}
impl From<&DirectionStats> for Metrics {
    fn from(stats: &DirectionStats) -> Self {
        Self {
            packets: stats.packets,
            lost: stats.lost,
            jitter_ms: stats.jitter_ms,
        }
    }
}
#[derive(Debug, Serialize)]
struct MediaMetrics {
    tx: Metrics,
    rx: Metrics,
}

#[derive(Debug, Serialize)]
pub struct DiagnosticReport {
    schema_version: u8,
    app_build: String,
    platform: Platform,
    network_kind: NetworkKind,
    correlation_id: String,
    stage_timings_ms: BTreeMap<Stage, u32>,
    error_categories: BTreeSet<ErrorCategory>,
    negotiated_codec: Option<Codec>,
    aggregated_media_metrics: Option<MediaMetrics>,
    last_failure_stage: Failures,
    excluded_categories: &'static [&'static str],
}
#[derive(Debug, PartialEq, Eq)]
pub struct RandomUnavailable;

pub struct ReportBuilder(DiagnosticReport);
impl DiagnosticReport {
    pub fn builder(
        build: [u16; 3],
        platform: Platform,
        network_kind: NetworkKind,
    ) -> Result<ReportBuilder, RandomUnavailable> {
        let mut bytes = [0u8; 16];
        getrandom::fill(&mut bytes).map_err(|_| RandomUnavailable)?;
        // Alphabetic encoding prevents accidental phone-like identifiers.
        let correlation_id = bytes
            .into_iter()
            .flat_map(|b| [char::from(b'a' + (b >> 4)), char::from(b'a' + (b & 15))])
            .collect();
        let [major, minor, patch] = build;
        Ok(ReportBuilder(Self {
            schema_version: 1,
            app_build: format!("{major}.{minor}.{patch}"),
            platform,
            network_kind,
            correlation_id,
            stage_timings_ms: BTreeMap::new(),
            error_categories: BTreeSet::new(),
            negotiated_codec: None,
            aggregated_media_metrics: None,
            last_failure_stage: Failures::default(),
            excluded_categories: EXCLUDED_CATEGORIES,
        }))
    }
    pub fn excluded_categories(&self) -> &'static [&'static str] {
        self.excluded_categories
    }
    pub fn to_json(&self) -> serde_json::Result<String> {
        serde_json::to_string(self)
    }
}

impl ReportBuilder {
    pub fn timing(mut self, stage: Stage, ms: u32) -> Self {
        self.0.stage_timings_ms.insert(stage, ms);
        self
    }
    /// Drop the entire untrusted message, including any nested detail or URL.
    pub fn failure(
        mut self,
        stage: Stage,
        step: FailureStep,
        category: ErrorCategory,
        _untrusted_detail: &str,
    ) -> Self {
        self.0.error_categories.insert(category);
        let failures = &mut self.0.last_failure_stage;
        let slot = match stage {
            Stage::Register => &mut failures.register,
            Stage::PushReceive => &mut failures.push_receive,
            Stage::MediaStart => &mut failures.media_start,
            Stage::HistorySync => &mut failures.history_sync,
        };
        *slot = Some(step);
        self
    }
    pub fn media(mut self, codec: Codec, stats: &MediaStatsTracker) -> Self {
        self.0.negotiated_codec = Some(codec);
        self.0.aggregated_media_metrics = Some(MediaMetrics {
            tx: (&stats.tx).into(),
            rx: (&stats.rx).into(),
        });
        self
    }
    pub fn build(self) -> DiagnosticReport {
        self.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn builder() -> ReportBuilder {
        DiagnosticReport::builder([1, 2, 3], Platform::Ios, NetworkKind::Wifi).unwrap()
    }
    #[test]
    fn s01_allowlist_and_no_detail_in_json_or_debug() {
        let secrets = [
            "<Config>fixture</Config>",
            "QR:fake-qr",
            "password=mock-pw",
            "Bearer dummy-token",
            "ProvLink=https://example.invalid/mock",
            "+12025550123",
            "v=0\r\nm=audio 4000 RTP/AVP 8",
            "RIFFfakeWAVE",
        ];
        let mut stats = MediaStatsTracker::default();
        stats.rx.packet(123456789, 2, 9, Some(true));
        let report = builder()
            .timing(Stage::Register, 42)
            .failure(
                Stage::Register,
                FailureStep::Authenticate,
                ErrorCategory::Authentication,
                &secrets.join("\n"),
            )
            .media(Codec::PCMA, &stats)
            .build();
        let json = report.to_json().unwrap();
        for output in [json.clone(), format!("{report:?}")] {
            for secret in secrets.into_iter().chain([
                "m=audio",
                "123456789",
                "dummy-token",
                "mock-pw",
                "example.invalid",
            ]) {
                assert!(!output.contains(secret))
            }
        }
        let v: serde_json::Value = serde_json::from_str(&json).unwrap();
        let allowed = [
            "schema_version",
            "app_build",
            "platform",
            "network_kind",
            "correlation_id",
            "stage_timings_ms",
            "error_categories",
            "negotiated_codec",
            "aggregated_media_metrics",
            "last_failure_stage",
            "excluded_categories",
        ];
        assert_eq!(v.as_object().unwrap().len(), allowed.len());
        assert!(allowed.iter().all(|key| v.get(key).is_some()));
        assert_eq!(
            v["excluded_categories"],
            serde_json::json!(report.excluded_categories())
        );
        assert_eq!(v["aggregated_media_metrics"]["rx"]["lost"], 2);
        assert_eq!(v["stage_timings_ms"]["register"], 42);
        assert_eq!(v["negotiated_codec"], "PCMA");
        assert_ne!(report.correlation_id, builder().build().correlation_id);
    }
    #[test]
    fn last_failures_are_independent() {
        use Stage::*;
        let mut b = builder();
        for stage in [Register, PushReceive, MediaStart, HistorySync] {
            b = b.failure(stage, FailureStep::Validate, ErrorCategory::Protocol, "");
        }
        let report = b
            .failure(
                HistorySync,
                FailureStep::Commit,
                ErrorCategory::Unavailable,
                "",
            )
            .build();
        let v = serde_json::to_value(report).unwrap();
        for field in ["register", "push_receive", "media_start"] {
            assert_eq!(v["last_failure_stage"][field], "validate")
        }
        assert_eq!(v["last_failure_stage"]["history_sync"], "commit");
        assert_eq!(v["error_categories"].as_array().unwrap().len(), 2);
    }
}
