use std::time::Duration;

use super::tracing_descriptor::GcResult;

pub const GC_PAUSE_BUCKET_UPPER_BOUNDS_NS: [u64; 12] = [
    50_000,
    100_000,
    250_000,
    500_000,
    1_000_000,
    2_000_000,
    5_000_000,
    10_000_000,
    20_000_000,
    50_000_000,
    100_000_000,
    250_000_000,
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GcPausePhase {
    MinorStopTheWorld,
    MajorInitialMark,
    MajorRemark,
    Sweep,
    EmergencyStopTheWorld,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PauseHistogram {
    samples: u64,
    total_ns: u128,
    max_ns: u64,
    bucket_counts: [u64; GC_PAUSE_BUCKET_UPPER_BOUNDS_NS.len() + 1],
}

impl PauseHistogram {
    pub fn samples(&self) -> u64 {
        self.samples
    }

    pub fn total_ns(&self) -> u128 {
        self.total_ns
    }

    pub fn max(&self) -> Duration {
        Duration::from_nanos(self.max_ns)
    }

    pub fn bucket_counts(&self) -> &[u64; GC_PAUSE_BUCKET_UPPER_BOUNDS_NS.len() + 1] {
        &self.bucket_counts
    }

    pub fn record(&mut self, duration: Duration) -> GcResult<()> {
        let duration_ns = u64::try_from(duration.as_nanos())
            .map_err(|_| "pause duration overflowed histogram storage".to_string())?;
        self.samples = self
            .samples
            .checked_add(1)
            .ok_or_else(|| "pause histogram sample count overflowed".to_string())?;
        self.total_ns = self
            .total_ns
            .checked_add(u128::from(duration_ns))
            .ok_or_else(|| "pause histogram total duration overflowed".to_string())?;
        self.max_ns = self.max_ns.max(duration_ns);
        let bucket_index = GC_PAUSE_BUCKET_UPPER_BOUNDS_NS
            .iter()
            .position(|upper_bound| duration_ns <= *upper_bound)
            .unwrap_or(GC_PAUSE_BUCKET_UPPER_BOUNDS_NS.len());
        self.bucket_counts[bucket_index] = self.bucket_counts[bucket_index]
            .checked_add(1)
            .ok_or_else(|| "pause histogram bucket count overflowed".to_string())?;
        Ok(())
    }

    pub fn merge(&mut self, other: &Self) -> GcResult<()> {
        self.samples = self
            .samples
            .checked_add(other.samples)
            .ok_or_else(|| "pause histogram sample count overflowed".to_string())?;
        self.total_ns = self
            .total_ns
            .checked_add(other.total_ns)
            .ok_or_else(|| "pause histogram total duration overflowed".to_string())?;
        self.max_ns = self.max_ns.max(other.max_ns);
        for (slot, incoming) in self
            .bucket_counts
            .iter_mut()
            .zip(other.bucket_counts.iter())
        {
            *slot = slot
                .checked_add(*incoming)
                .ok_or_else(|| "pause histogram bucket count overflowed".to_string())?;
        }
        Ok(())
    }

    pub fn percentile_upper_bound(&self, percentile_bps: u16) -> GcResult<Option<Duration>> {
        if percentile_bps == 0 || percentile_bps > 10_000 {
            return Err("percentile basis points must be in 1..=10000".into());
        }
        if self.samples == 0 {
            return Ok(None);
        }

        let target_rank = (u128::from(self.samples) * u128::from(percentile_bps)).div_ceil(10_000);
        let mut seen = 0u128;
        for (index, count) in self.bucket_counts.iter().enumerate() {
            seen += u128::from(*count);
            if seen >= target_rank {
                let duration = if index < GC_PAUSE_BUCKET_UPPER_BOUNDS_NS.len() {
                    Duration::from_nanos(GC_PAUSE_BUCKET_UPPER_BOUNDS_NS[index])
                } else {
                    Duration::from_nanos(self.max_ns)
                };
                return Ok(Some(duration));
            }
        }

        Err("pause histogram percentile scan lost track of samples".into())
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GcPauseTelemetry {
    pub minor_stop_the_world: PauseHistogram,
    pub major_initial_mark: PauseHistogram,
    pub major_remark: PauseHistogram,
    pub sweep: PauseHistogram,
    pub emergency_stop_the_world: PauseHistogram,
}

impl GcPauseTelemetry {
    pub fn histogram(&self, phase: GcPausePhase) -> &PauseHistogram {
        match phase {
            GcPausePhase::MinorStopTheWorld => &self.minor_stop_the_world,
            GcPausePhase::MajorInitialMark => &self.major_initial_mark,
            GcPausePhase::MajorRemark => &self.major_remark,
            GcPausePhase::Sweep => &self.sweep,
            GcPausePhase::EmergencyStopTheWorld => &self.emergency_stop_the_world,
        }
    }

    pub fn histogram_mut(&mut self, phase: GcPausePhase) -> &mut PauseHistogram {
        match phase {
            GcPausePhase::MinorStopTheWorld => &mut self.minor_stop_the_world,
            GcPausePhase::MajorInitialMark => &mut self.major_initial_mark,
            GcPausePhase::MajorRemark => &mut self.major_remark,
            GcPausePhase::Sweep => &mut self.sweep,
            GcPausePhase::EmergencyStopTheWorld => &mut self.emergency_stop_the_world,
        }
    }

    pub fn record(&mut self, phase: GcPausePhase, duration: Duration) -> GcResult<()> {
        self.histogram_mut(phase).record(duration)
    }

    pub fn merge(&mut self, other: &Self) -> GcResult<()> {
        self.minor_stop_the_world
            .merge(&other.minor_stop_the_world)?;
        self.major_initial_mark.merge(&other.major_initial_mark)?;
        self.major_remark.merge(&other.major_remark)?;
        self.sweep.merge(&other.sweep)?;
        self.emergency_stop_the_world
            .merge(&other.emergency_stop_the_world)?;
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GeneratedSafepointPollKind {
    AllocationSlowPath,
    Explicit,
    LoopBackedge,
}

impl GeneratedSafepointPollKind {
    pub const fn symbol_name(self) -> &'static str {
        match self {
            Self::AllocationSlowPath => "ts4.gc.poll.allocation_slow_path",
            Self::Explicit => "ts4.gc.poll.explicit",
            Self::LoopBackedge => "ts4.gc.poll.loop_backedge",
        }
    }

    pub fn from_symbol_name(symbol: &str) -> Option<Self> {
        match symbol {
            "ts4.gc.poll.allocation_slow_path" => Some(Self::AllocationSlowPath),
            "ts4.gc.poll.explicit" => Some(Self::Explicit),
            "ts4.gc.poll.loop_backedge" => Some(Self::LoopBackedge),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GeneratedSafepointPollStats {
    pub total_polls: usize,
    pub allocation_slow_path_polls: usize,
    pub explicit_polls: usize,
    pub loop_backedge_polls: usize,
    pub acknowledged_transition_polls: usize,
    pub idle_polls: usize,
}

impl GeneratedSafepointPollStats {
    fn record(
        &mut self,
        kind: GeneratedSafepointPollKind,
        acknowledged_transition: bool,
    ) -> GcResult<()> {
        self.total_polls = self
            .total_polls
            .checked_add(1)
            .ok_or_else(|| "generated safepoint poll counter overflowed".to_string())?;
        match kind {
            GeneratedSafepointPollKind::AllocationSlowPath => {
                self.allocation_slow_path_polls = self
                    .allocation_slow_path_polls
                    .checked_add(1)
                    .ok_or_else(|| {
                        "allocation-slow-path safepoint poll counter overflowed".to_string()
                    })?;
            }
            GeneratedSafepointPollKind::Explicit => {
                self.explicit_polls = self
                    .explicit_polls
                    .checked_add(1)
                    .ok_or_else(|| "explicit safepoint poll counter overflowed".to_string())?;
            }
            GeneratedSafepointPollKind::LoopBackedge => {
                self.loop_backedge_polls = self
                    .loop_backedge_polls
                    .checked_add(1)
                    .ok_or_else(|| "loop-backedge safepoint poll counter overflowed".to_string())?;
            }
        }
        if acknowledged_transition {
            self.acknowledged_transition_polls = self
                .acknowledged_transition_polls
                .checked_add(1)
                .ok_or_else(|| "acknowledged safepoint-poll counter overflowed".to_string())?;
        } else {
            self.idle_polls = self
                .idle_polls
                .checked_add(1)
                .ok_or_else(|| "idle safepoint-poll counter overflowed".to_string())?;
        }
        Ok(())
    }

    fn merge(&mut self, other: &Self) -> GcResult<()> {
        self.total_polls = self
            .total_polls
            .checked_add(other.total_polls)
            .ok_or_else(|| "generated safepoint poll counter overflowed".to_string())?;
        self.allocation_slow_path_polls = self
            .allocation_slow_path_polls
            .checked_add(other.allocation_slow_path_polls)
            .ok_or_else(|| "allocation-slow-path safepoint poll counter overflowed".to_string())?;
        self.explicit_polls = self
            .explicit_polls
            .checked_add(other.explicit_polls)
            .ok_or_else(|| "explicit safepoint poll counter overflowed".to_string())?;
        self.loop_backedge_polls = self
            .loop_backedge_polls
            .checked_add(other.loop_backedge_polls)
            .ok_or_else(|| "loop-backedge safepoint poll counter overflowed".to_string())?;
        self.acknowledged_transition_polls = self
            .acknowledged_transition_polls
            .checked_add(other.acknowledged_transition_polls)
            .ok_or_else(|| "acknowledged safepoint-poll counter overflowed".to_string())?;
        self.idle_polls = self
            .idle_polls
            .checked_add(other.idle_polls)
            .ok_or_else(|| "idle safepoint-poll counter overflowed".to_string())?;
        Ok(())
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MutatorPauseTelemetry {
    pub handshake_waits: GcPauseTelemetry,
    pub generated_polls: GcPauseTelemetry,
    pub generated_poll_stats: GeneratedSafepointPollStats,
}

impl MutatorPauseTelemetry {
    pub fn record_handshake_wait(
        &mut self,
        phase: GcPausePhase,
        duration: Duration,
    ) -> GcResult<()> {
        self.handshake_waits.record(phase, duration)
    }

    pub fn record_generated_poll(
        &mut self,
        phase: Option<GcPausePhase>,
        kind: GeneratedSafepointPollKind,
        duration: Duration,
        acknowledged_transition: bool,
    ) -> GcResult<()> {
        self.generated_poll_stats
            .record(kind, acknowledged_transition)?;
        if let Some(phase) = phase {
            self.generated_polls.record(phase, duration)?;
        }
        Ok(())
    }

    pub fn merge(&mut self, other: &Self) -> GcResult<()> {
        self.handshake_waits.merge(&other.handshake_waits)?;
        self.generated_polls.merge(&other.generated_polls)?;
        self.generated_poll_stats
            .merge(&other.generated_poll_stats)?;
        Ok(())
    }
}
