use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};

pub const BENCHMARK_REPORT_PATH_ENV: &str = "TS4_BENCH_REPORT_PATH";
const BENCHMARK_REPORT_FORMAT_VERSION: u32 = 1;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct BenchmarkReport {
    pub format_version: u32,
    pub suite_id: String,
    pub suite_description: String,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub config: BTreeMap<String, String>,
    pub metrics: Vec<BenchmarkMetric>,
}

impl BenchmarkReport {
    pub fn new(
        suite_id: impl Into<String>,
        suite_description: impl Into<String>,
        metrics: Vec<BenchmarkMetric>,
    ) -> Self {
        Self {
            format_version: BENCHMARK_REPORT_FORMAT_VERSION,
            suite_id: suite_id.into(),
            suite_description: suite_description.into(),
            config: BTreeMap::new(),
            metrics,
        }
    }

    pub fn with_config(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.config.insert(key.into(), value.into());
        self
    }

    pub fn maybe_write_json(&self) -> Result<Option<PathBuf>, String> {
        let Some(path) = env::var_os(BENCHMARK_REPORT_PATH_ENV) else {
            return Ok(None);
        };
        let path = PathBuf::from(path);
        self.write_json(&path)?;
        Ok(Some(path))
    }

    pub fn write_json(&self, path: &Path) -> Result<(), String> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|error| {
                format!(
                    "failed to create benchmark report directory {}: {error}",
                    parent.display()
                )
            })?;
        }
        let serialized = serde_json::to_vec_pretty(self)
            .map_err(|error| format!("failed to serialize benchmark report: {error}"))?;
        fs::write(path, serialized).map_err(|error| {
            format!(
                "failed to write benchmark report to {}: {error}",
                path.display()
            )
        })
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct BenchmarkMetric {
    pub metric_id: String,
    pub value: f64,
    pub unit: String,
    pub goal: BenchmarkMetricGoal,
    #[serde(default)]
    pub track_regression: bool,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub labels: BTreeMap<String, String>,
}

impl BenchmarkMetric {
    pub fn new(
        metric_id: impl Into<String>,
        value: f64,
        unit: impl Into<String>,
        goal: BenchmarkMetricGoal,
    ) -> Self {
        Self {
            metric_id: metric_id.into(),
            value,
            unit: unit.into(),
            goal,
            track_regression: false,
            labels: BTreeMap::new(),
        }
    }

    pub fn tracked(mut self) -> Self {
        self.track_regression = true;
        self
    }

    pub fn with_label(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.labels.insert(key.into(), value.into());
        self
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "kebab-case")]
pub enum BenchmarkMetricGoal {
    HigherIsBetter,
    LowerIsBetter,
}
