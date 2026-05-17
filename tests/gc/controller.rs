use std::time::Duration;

use ts4::runtime::gc::controller::{GcController, GcCycleTrigger, GcPausePhase, GcStressMode};
use ts4::runtime::gc::sweep::{AllocationPlacement, YoungGenerationRole};
use ts4::runtime::gc::tracing_descriptor::{HeapObject, UNDEFINED_VALUE, encode_heap_object};
use ts4::runtime::gc::write_barrier::{
    CollectorPhase, DirtyCardSnapshot, GC_REGION_SIZE, GeneratedSafepointPollKind, HeapSpace,
    MutatorWriteBarrier, WriteBarrierSet,
};

fn expect_error<T: std::fmt::Debug>(result: Result<T, String>, needle: &str) {
    let error = result.expect_err("expected an error");
    assert!(
        error.contains(needle),
        "expected error containing {needle:?}, got {error:?}"
    );
}

fn empty_minor_snapshots() -> std::iter::Empty<DirtyCardSnapshot> {
    std::iter::empty()
}

fn remembered_set_snapshot() -> Result<DirtyCardSnapshot, String> {
    let barriers = WriteBarrierSet::default();
    let young_base = GC_REGION_SIZE;
    let old_base = GC_REGION_SIZE * 2;
    barriers.register_region(young_base, HeapSpace::Young, true)?;
    let old_region = barriers.register_region(old_base, HeapSpace::Old, true)?;

    let mut mutator = MutatorWriteBarrier::new(7, 4);
    barriers.record_write(
        &mut mutator,
        old_base as *const u8,
        UNDEFINED_VALUE,
        encode_heap_object((young_base + 128) as *const HeapObject),
    )?;
    assert_eq!(mutator.flush_all(&barriers)?, 1);

    let mut snapshots = barriers.snapshot_all_dirty_cards()?;
    assert_eq!(snapshots.len(), 1);
    let snapshot = snapshots
        .pop()
        .expect("dirty old-region card should publish");
    assert_eq!(snapshot.region, old_region.id);
    assert_eq!(snapshot.cards.len(), 1);
    Ok(snapshot)
}

#[test]
fn allocation_budget_stress_requests_collection_at_next_poll() -> Result<(), String> {
    let stress_mode = GcStressMode::new(Some(2), None)?;
    let mut controller = GcController::with_stress_mode(stress_mode);

    let first = controller.allocate(HeapSpace::Old, 128)?;
    assert_eq!(controller.pending_trigger(), None);

    let second = controller.allocate(HeapSpace::Old, 256)?;
    assert_eq!(
        controller.pending_trigger(),
        Some(GcCycleTrigger::StressAllocationBudget)
    );

    controller.mark_live(second.id)?;
    let report = controller
        .collect_if_requested()?
        .expect("stress mode should request a collection");
    assert_eq!(report.trigger, GcCycleTrigger::StressAllocationBudget);
    assert_eq!(report.summary.reclaimed_allocations, 1);
    assert!(!controller.contains(first.id));
    assert!(controller.contains(second.id));
    assert_eq!(controller.pending_trigger(), None);

    let telemetry = controller.telemetry();
    assert_eq!(telemetry.stress_requests, 1);
    assert_eq!(telemetry.stress_cycles, 1);
    assert_eq!(telemetry.total_cycles, 1);
    assert_eq!(telemetry.reclaimed_allocations, 1);
    assert_eq!(telemetry.pauses.sweep.samples(), 1);
    assert_eq!(
        telemetry.last_trigger,
        Some(GcCycleTrigger::StressAllocationBudget)
    );
    Ok(())
}

#[test]
fn byte_budget_stress_tracks_allocated_bytes() -> Result<(), String> {
    let stress_mode = GcStressMode::new(None, Some(1_024))?;
    let mut controller = GcController::with_stress_mode(stress_mode);

    let first = controller.allocate(HeapSpace::Old, 512)?;
    assert_eq!(controller.pending_trigger(), None);

    let second = controller.allocate(HeapSpace::Old, 640)?;
    assert_eq!(
        controller.pending_trigger(),
        Some(GcCycleTrigger::StressByteBudget)
    );

    controller.mark_live(second.id)?;
    let report = controller
        .collect_if_requested()?
        .expect("byte-budget stress mode should request a collection");
    assert_eq!(report.trigger, GcCycleTrigger::StressByteBudget);
    assert_eq!(report.summary.reclaimed_allocations, 1);
    assert!(!controller.contains(first.id));
    assert!(controller.contains(second.id));
    assert_eq!(controller.telemetry().allocated_bytes, 1_152);
    Ok(())
}

#[test]
fn pause_histograms_bucket_samples_and_report_percentiles() -> Result<(), String> {
    let mut controller = GcController::default();
    controller.record_pause(GcPausePhase::MinorStopTheWorld, Duration::from_micros(80))?;
    controller.record_pause(
        GcPausePhase::MinorStopTheWorld,
        Duration::from_micros(1_200),
    )?;
    controller.record_pause(GcPausePhase::MinorStopTheWorld, Duration::from_millis(9))?;

    let histogram = controller
        .telemetry()
        .pauses
        .histogram(GcPausePhase::MinorStopTheWorld);
    assert_eq!(histogram.samples(), 3);
    assert_eq!(histogram.max(), Duration::from_millis(9));
    assert_eq!(
        histogram.percentile_upper_bound(5_000)?,
        Some(Duration::from_millis(2))
    );
    assert_eq!(
        histogram.percentile_upper_bound(9_900)?,
        Some(Duration::from_millis(10))
    );
    assert_eq!(histogram.bucket_counts().iter().sum::<u64>(), 3);
    Ok(())
}

#[test]
fn explicit_and_emergency_cycles_update_independent_telemetry() -> Result<(), String> {
    let mut controller = GcController::default();
    controller.allocate(HeapSpace::Old, 256)?;
    let explicit = controller.collect_now(GcCycleTrigger::Explicit)?;
    assert_eq!(explicit.trigger, GcCycleTrigger::Explicit);

    controller.allocate(HeapSpace::Old, 512)?;
    let emergency = controller.collect_now(GcCycleTrigger::Emergency)?;
    assert_eq!(emergency.trigger, GcCycleTrigger::Emergency);

    let telemetry = controller.telemetry();
    assert_eq!(telemetry.total_cycles, 2);
    assert_eq!(telemetry.explicit_cycles, 1);
    assert_eq!(telemetry.emergency_cycles, 1);
    assert_eq!(telemetry.pauses.sweep.samples(), 2);
    assert_eq!(telemetry.pauses.emergency_stop_the_world.samples(), 1);
    assert_eq!(telemetry.last_trigger, Some(GcCycleTrigger::Emergency));
    Ok(())
}

#[test]
fn controller_merges_runtime_mutator_pause_telemetry() -> Result<(), String> {
    let barriers = WriteBarrierSet::default();
    barriers.register_mutator(3)?;

    let request = barriers.request_stop_the_world_phase(CollectorPhase::MinorPreparing)?;
    let poll = barriers.execute_generated_safepoint_poll_symbol(
        3,
        GeneratedSafepointPollKind::LoopBackedge.symbol_name(),
        false,
    )?;
    assert_eq!(poll.requested_phase, Some(CollectorPhase::MinorPreparing));
    assert_eq!(
        barriers.finish_phase_transition(request.epoch)?,
        CollectorPhase::MinorPreparing
    );

    let runtime_telemetry = barriers.mutator_pause_telemetry()?;
    let mut controller = GcController::default();
    controller.merge_mutator_pause_telemetry(&runtime_telemetry)?;

    let telemetry = controller.telemetry();
    assert_eq!(
        telemetry
            .mutator_pauses
            .handshake_waits
            .minor_stop_the_world
            .samples(),
        1
    );
    assert_eq!(
        telemetry
            .mutator_pauses
            .generated_polls
            .minor_stop_the_world
            .samples(),
        1
    );
    assert_eq!(
        telemetry
            .mutator_pauses
            .generated_poll_stats
            .loop_backedge_polls,
        1
    );
    Ok(())
}

#[test]
fn stress_mode_rejects_zero_intervals() {
    expect_error(
        GcStressMode::new(Some(0), None),
        "allocation interval must be non-zero",
    );
    expect_error(
        GcStressMode::new(None, Some(0)),
        "byte interval must be non-zero",
    );
}

#[test]
fn young_allocations_start_in_eden_and_update_telemetry() -> Result<(), String> {
    let mut controller = GcController::default();
    let first = controller.allocate(HeapSpace::Young, 24)?;
    let second = controller.allocate(HeapSpace::Young, 40)?;

    match first.placement {
        AllocationPlacement::YoungLab { role, age, .. } => {
            assert_eq!(role, YoungGenerationRole::Eden);
            assert_eq!(age, 0);
        }
        _ => panic!("young allocation should use nursery placement"),
    }
    match second.placement {
        AllocationPlacement::YoungLab { role, age, .. } => {
            assert_eq!(role, YoungGenerationRole::Eden);
            assert_eq!(age, 0);
        }
        _ => panic!("young allocation should use nursery placement"),
    }

    let telemetry = controller.telemetry();
    assert_eq!(telemetry.young_allocations, 2);
    assert_eq!(telemetry.young_allocated_bytes, 64);
    let young = controller.young_telemetry();
    assert_eq!(young.extent_count, 1);
    assert_eq!(young.eden_extent_count, 1);
    assert_eq!(young.survivor_extent_count, 0);
    assert_eq!(young.live_bytes, 64);
    Ok(())
}

#[test]
fn minor_collection_copies_live_young_objects_into_survivor_space() -> Result<(), String> {
    let mut controller = GcController::default();
    let live_a = controller.allocate(HeapSpace::Young, 24)?;
    let dead = controller.allocate(HeapSpace::Young, 32)?;
    let live_b = controller.allocate(HeapSpace::Young, 48)?;

    let published = controller.publish_young_pressure_roots([live_a.id, live_b.id]);
    let report = controller.collect_minor(empty_minor_snapshots())?;
    assert_eq!(report.summary.reclaimed_allocations, 1);
    assert_eq!(report.summary.reclaimed_bytes, dead.size_bytes);
    assert_eq!(report.summary.forwarded_allocations, 2);
    assert_eq!(report.summary.survivor_allocations, 2);
    assert_eq!(report.summary.promoted_allocations, 0);
    assert_eq!(report.forwarding.len(), 2);
    assert!(report.forwarding.iter().all(|entry| !entry.promoted));
    assert!(controller.contains(live_a.id));
    assert!(controller.contains(live_b.id));
    assert!(!controller.contains(dead.id));
    assert_eq!(report.roots.published_root_records, 1);
    assert_eq!(report.roots.published_root_slots, 2);
    assert_eq!(report.roots.remembered_set_snapshots, 0);
    assert_eq!(report.roots.discovered_young_roots, 2);

    for live in [live_a.id, live_b.id] {
        match controller.snapshot(live)?.placement {
            AllocationPlacement::YoungLab { role, age, .. } => {
                assert_eq!(role, YoungGenerationRole::Survivor);
                assert_eq!(age, 1);
            }
            _ => panic!("live young object should survive in survivor space"),
        }
    }

    let telemetry = controller.telemetry();
    assert_eq!(telemetry.total_cycles, 1);
    assert_eq!(telemetry.minor_cycles, 1);
    assert_eq!(telemetry.minor_reclaimed_allocations, 1);
    assert_eq!(telemetry.forwarded_allocations, 2);
    assert_eq!(telemetry.pauses.minor_stop_the_world.samples(), 1);
    let young = controller.young_telemetry();
    assert_eq!(young.eden_extent_count, 0);
    assert_eq!(young.survivor_extent_count, 1);
    assert_eq!(young.live_bytes, live_a.size_bytes + live_b.size_bytes);
    published.retire()?;
    Ok(())
}

#[test]
fn second_minor_collection_promotes_aged_survivors_into_old_space() -> Result<(), String> {
    let mut controller = GcController::default();
    let live = controller.allocate(HeapSpace::Young, 56)?;
    let published = controller.publish_young_pressure_roots([live.id]);

    let first = controller.collect_minor(empty_minor_snapshots())?;
    assert_eq!(first.summary.promoted_allocations, 0);

    let second = controller.collect_minor(empty_minor_snapshots())?;
    assert_eq!(second.summary.promoted_allocations, 1);
    assert_eq!(second.summary.promoted_bytes, live.size_bytes);
    assert_eq!(second.forwarding.len(), 1);
    assert!(second.forwarding[0].promoted);
    assert_eq!(second.forwarding[0].to.space, HeapSpace::Old);
    assert!(controller.contains(live.id));

    match controller.snapshot(live.id)?.placement {
        AllocationPlacement::YoungLab { .. } => panic!("promotion should leave nursery"),
        AllocationPlacement::SmallRun { .. } | AllocationPlacement::MediumSpan { .. } => {}
        AllocationPlacement::LargeObjectSpan { .. } => {
            panic!("promoted medium object should not use LOS")
        }
    }

    let telemetry = controller.telemetry();
    assert_eq!(telemetry.minor_cycles, 2);
    assert_eq!(telemetry.promoted_allocations, 1);
    assert_eq!(telemetry.promoted_bytes, live.size_bytes);
    assert_eq!(telemetry.last_heap.old.live_bytes, live.size_bytes);
    assert_eq!(controller.young_telemetry().live_bytes, 0);
    published.retire()?;
    Ok(())
}

#[test]
fn minor_collection_combines_published_roots_with_remembered_set_snapshots() -> Result<(), String> {
    let mut controller = GcController::default();
    let published_live = controller.allocate(HeapSpace::Young, 24)?;
    let remembered_live = controller.allocate(HeapSpace::Young, 32)?;
    let dead = controller.allocate(HeapSpace::Young, 40)?;
    controller.allocate(HeapSpace::Old, 96)?;

    let published = controller.publish_young_pressure_roots([published_live.id]);
    let snapshot = remembered_set_snapshot()?;
    controller.replace_remembered_card_roots(
        snapshot.region,
        snapshot.cards[0],
        [remembered_live.id],
    )?;

    let report = controller.collect_minor([snapshot])?;
    assert_eq!(report.summary.reclaimed_allocations, 1);
    assert_eq!(report.summary.forwarded_allocations, 2);
    assert_eq!(report.roots.published_root_records, 1);
    assert_eq!(report.roots.published_root_slots, 1);
    assert_eq!(report.roots.remembered_set_snapshots, 1);
    assert_eq!(report.roots.remembered_set_cards, 1);
    assert_eq!(report.roots.remembered_young_edges, 1);
    assert_eq!(report.roots.discovered_young_roots, 2);
    assert!(controller.contains(published_live.id));
    assert!(controller.contains(remembered_live.id));
    assert!(!controller.contains(dead.id));
    published.retire()?;
    Ok(())
}
