use super::*;
use core_diag::{ErrorCategory, FailureStep, Stage};
use core_media::{Codec, MediaStatsTracker};
use std::collections::BTreeMap;

#[derive(Default)]
pub(super) struct Diagnostics {
    timings: BTreeMap<Stage, u32>,
    failures: BTreeMap<Stage, (FailureStep, ErrorCategory)>,
    media: Option<(Codec, MediaStatsTracker)>,
    preview: Option<DiagnosticReport>,
}

impl SoftphoneEngine {
    /// Native instrumentation accepts only typed, aggregate measurements.
    pub fn record_timing(&mut self, stage: Stage, ms: u32) {
        self.diagnostics.timings.insert(stage, ms);
    }
    pub fn record_failure(&mut self, stage: Stage, step: FailureStep, category: ErrorCategory) {
        self.diagnostics.failures.insert(stage, (step, category));
    }
    pub fn record_media(&mut self, codec: Codec, stats: MediaStatsTracker) {
        self.diagnostics.media = Some((codec, stats));
    }
    pub(super) fn preview_diagnostics(&mut self) -> Outcome<UiResponse> {
        let mut builder = DiagnosticReport::builder([0, 1, 0], self.platform, self.health.network)
            .map_err(|_| unavailable())?;
        for (&stage, &ms) in &self.diagnostics.timings {
            builder = builder.timing(stage, ms);
        }
        for (&stage, &(step, category)) in &self.diagnostics.failures {
            builder = builder.failure(stage, step, category, "");
        }
        if let Some((codec, stats)) = &self.diagnostics.media {
            builder = builder.media(*codec, stats);
        }
        let report = builder.build();
        let fields = serde_json::to_value(&report).map_err(|_| unavailable())?;
        let included = fields
            .as_object()
            .ok_or_else(unavailable)?
            .keys()
            .filter(|k| *k != "excluded_categories")
            .cloned()
            .collect();
        let excluded = report
            .excluded_categories()
            .iter()
            .map(|s| s.to_string())
            .collect();
        self.diagnostics.preview = Some(report);
        Ok(UiResponse::DiagnosticScopePreview {
            scope: DiagnosticScopePreview { included, excluded },
        })
    }
    pub(super) fn export_diagnostics(&mut self) -> Outcome<UiResponse> {
        let report = self.diagnostics.preview.take().ok_or_else(|| {
            error(
                "preview_required",
                false,
                "Preview the diagnostic scope first",
            )
        })?;
        Ok(UiResponse::Diagnostics {
            json: report.to_json().map_err(|_| unavailable())?,
        })
    }
}
