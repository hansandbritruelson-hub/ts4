use ts4::runtime::gc::sweep::{
    AllocationPlacement, EXTERNAL_FRAGMENTATION_GATE_BPS, MEDIUM_OBJECT_MAX_BYTES,
    PINNED_PRESSURE_GATE_BPS, SMALL_OBJECT_MAX_BYTES, SweepAllocationOptions, SweepHeap,
};
use ts4::runtime::gc::write_barrier::{GC_HEAP_PAGE_SIZE, HeapSpace};

fn expect_error<T: std::fmt::Debug>(result: Result<T, String>, needle: &str) {
    let error = result.expect_err("expected an error");
    assert!(
        error.contains(needle),
        "expected error containing {needle:?}, got {error:?}"
    );
}

#[test]
fn small_run_reuse_prefers_fullest_partial_run() -> Result<(), String> {
    let mut heap = SweepHeap::default();
    let mut allocations = Vec::new();
    for _ in 0..17 {
        allocations.push(heap.allocate(HeapSpace::Old, SMALL_OBJECT_MAX_BYTES)?);
    }

    let run_one = match allocations[0].placement {
        AllocationPlacement::SmallRun { run_id, .. } => run_id,
        _ => panic!("expected small-run placement"),
    };
    let run_two = match allocations[16].placement {
        AllocationPlacement::SmallRun { run_id, .. } => run_id,
        _ => panic!("expected small-run placement"),
    };
    assert_ne!(run_one, run_two);

    heap.mark_all(allocations[1..16].iter().map(|snapshot| snapshot.id))?;
    let first_sweep = heap.sweep()?;
    assert_eq!(first_sweep.reclaimed_allocations, 2);
    assert_eq!(first_sweep.reclaimed_small_runs, 1);

    let reused = heap.allocate(HeapSpace::Old, SMALL_OBJECT_MAX_BYTES)?;
    let reused_run = match reused.placement {
        AllocationPlacement::SmallRun {
            run_id, live_slots, ..
        } => {
            assert_eq!(live_slots, 16);
            run_id
        }
        _ => panic!("expected small-run placement"),
    };
    assert_eq!(reused_run, run_one);
    Ok(())
}

#[test]
fn medium_spans_reuse_best_fit_free_pages() -> Result<(), String> {
    let mut heap = SweepHeap::default();
    let a = heap.allocate(HeapSpace::Old, SMALL_OBJECT_MAX_BYTES + 1)?;
    let b = heap.allocate(HeapSpace::Old, GC_HEAP_PAGE_SIZE + 1)?;

    let a_start = match a.placement {
        AllocationPlacement::MediumSpan {
            page_start,
            page_count,
        } => {
            assert_eq!(page_count, 1);
            page_start
        }
        _ => panic!("expected medium span"),
    };
    match b.placement {
        AllocationPlacement::MediumSpan { page_count, .. } => assert_eq!(page_count, 2),
        _ => panic!("expected medium span"),
    }

    heap.mark_live(b.id)?;
    let first_sweep = heap.sweep()?;
    assert_eq!(first_sweep.reclaimed_medium_spans, 1);

    let reused = heap.allocate(HeapSpace::Old, SMALL_OBJECT_MAX_BYTES + 128)?;
    match reused.placement {
        AllocationPlacement::MediumSpan {
            page_start,
            page_count,
        } => {
            assert_eq!(page_count, 1);
            assert_eq!(page_start, a_start);
        }
        _ => panic!("expected medium span"),
    }
    Ok(())
}

#[test]
fn large_object_reclamation_coalesces_adjacent_free_spans() -> Result<(), String> {
    let mut heap = SweepHeap::default();
    let first = heap.allocate(HeapSpace::LargeObject, MEDIUM_OBJECT_MAX_BYTES + 70_000)?;
    let second = heap.allocate(HeapSpace::LargeObject, MEDIUM_OBJECT_MAX_BYTES + 70_000)?;
    let third = heap.allocate(HeapSpace::LargeObject, MEDIUM_OBJECT_MAX_BYTES + 70_000)?;

    let first_start = match first.placement {
        AllocationPlacement::LargeObjectSpan {
            page_start,
            page_count,
            ..
        } => {
            assert_eq!(page_count, 4);
            page_start
        }
        _ => panic!("expected large-object span"),
    };
    let second_start = match second.placement {
        AllocationPlacement::LargeObjectSpan { page_start, .. } => page_start,
        _ => panic!("expected large-object span"),
    };
    assert!(second_start > first_start);

    heap.mark_live(third.id)?;
    let sweep = heap.sweep()?;
    assert_eq!(sweep.reclaimed_large_objects, 2);
    assert!(sweep.los_coalescing_events >= 1);

    let merged = heap.allocate(HeapSpace::LargeObject, MEDIUM_OBJECT_MAX_BYTES + 250_000)?;
    match merged.placement {
        AllocationPlacement::LargeObjectSpan {
            page_start,
            page_count,
            ..
        } => {
            assert_eq!(page_count, 6);
            assert_eq!(page_start, first_start);
        }
        _ => panic!("expected large-object span"),
    }
    Ok(())
}

#[test]
fn decommit_waits_one_quiescent_sweep_and_releases_empty_extent() -> Result<(), String> {
    let mut heap = SweepHeap::default();
    let medium = heap.allocate(HeapSpace::Old, SMALL_OBJECT_MAX_BYTES + 1)?;

    let first = heap.sweep()?;
    assert_eq!(first.reclaimed_medium_spans, 1);
    assert_eq!(first.pages_decommitted, 0);
    assert_eq!(first.extents_released, 0);

    let after_first = heap.telemetry();
    assert_eq!(after_first.old.extent_count, 1);
    assert_eq!(after_first.old.committed_bytes, GC_HEAP_PAGE_SIZE);
    assert_eq!(after_first.old.decommittable_bytes, 0);

    let second = heap.sweep()?;
    assert_eq!(second.pages_decommitted, 1);
    assert_eq!(second.extents_released, 1);

    let after_second = heap.telemetry();
    assert_eq!(after_second.old.extent_count, 0);
    assert!(!heap.contains(medium.id));
    Ok(())
}

#[test]
fn pinned_pressure_counts_pinned_space_and_externally_pinned_los() -> Result<(), String> {
    let mut heap = SweepHeap::default();
    let old = heap.allocate(HeapSpace::Old, SMALL_OBJECT_MAX_BYTES + 1)?;
    let pinned = heap.allocate(HeapSpace::Pinned, SMALL_OBJECT_MAX_BYTES + 1)?;
    let los = heap.allocate_with_options(
        HeapSpace::LargeObject,
        MEDIUM_OBJECT_MAX_BYTES + 260_000,
        SweepAllocationOptions {
            externally_pinned: true,
        },
    )?;

    heap.mark_all([old.id, pinned.id, los.id])?;
    heap.sweep()?;

    let telemetry = heap.telemetry();
    assert!(telemetry.externally_pinned_los_bytes > 0);
    assert!(telemetry.pinned_committed_share_bps > PINNED_PRESSURE_GATE_BPS);
    assert!(telemetry.pinned_pressure);
    Ok(())
}

#[test]
fn telemetry_reports_fragmentation_pressure_for_non_moving_los() -> Result<(), String> {
    let mut heap = SweepHeap::default();
    let a = heap.allocate(HeapSpace::LargeObject, MEDIUM_OBJECT_MAX_BYTES + 1)?;
    let b = heap.allocate(HeapSpace::LargeObject, MEDIUM_OBJECT_MAX_BYTES + 1)?;
    let c = heap.allocate(HeapSpace::LargeObject, MEDIUM_OBJECT_MAX_BYTES + 1)?;
    let d = heap.allocate(HeapSpace::LargeObject, MEDIUM_OBJECT_MAX_BYTES + 1)?;
    let e = heap.allocate(HeapSpace::LargeObject, MEDIUM_OBJECT_MAX_BYTES + 1)?;

    heap.mark_all([b.id, d.id])?;
    heap.sweep()?;
    heap.mark_all([b.id, d.id])?;
    let second = heap.sweep()?;
    let telemetry = heap.telemetry();
    assert!(telemetry.large_object.external_fragmentation_bps > EXTERNAL_FRAGMENTATION_GATE_BPS);
    assert!(second.fragmentation_pressure);

    assert!(!heap.contains(a.id));
    assert!(heap.contains(b.id));
    assert!(!heap.contains(c.id));
    assert!(heap.contains(d.id));
    assert!(!heap.contains(e.id));
    Ok(())
}

#[test]
fn invalid_allocation_requests_are_rejected() {
    let mut heap = SweepHeap::default();
    expect_error(heap.allocate(HeapSpace::Young, 32), "only handles old");
    expect_error(
        heap.allocate(HeapSpace::LargeObject, MEDIUM_OBJECT_MAX_BYTES),
        "reserved for allocations above",
    );
    expect_error(
        heap.allocate(HeapSpace::Old, MEDIUM_OBJECT_MAX_BYTES + 1),
        "must use the large-object space",
    );
    expect_error(
        heap.allocate_with_options(
            HeapSpace::Old,
            SMALL_OBJECT_MAX_BYTES,
            SweepAllocationOptions {
                externally_pinned: true,
            },
        ),
        "must use pinned or large-object space",
    );
}

#[test]
fn verification_mode_accepts_consistent_heap_state() -> Result<(), String> {
    let mut heap = SweepHeap::default();
    heap.enable_verification(true);

    let a = heap.allocate(HeapSpace::Old, SMALL_OBJECT_MAX_BYTES)?;
    let b = heap.allocate(HeapSpace::Old, SMALL_OBJECT_MAX_BYTES + 1)?;
    let c = heap.allocate(HeapSpace::LargeObject, MEDIUM_OBJECT_MAX_BYTES + 1)?;

    heap.mark_all([a.id, c.id])?;
    let summary = heap.sweep()?;
    assert_eq!(summary.reclaimed_allocations, 1);
    assert!(heap.contains(a.id));
    assert!(!heap.contains(b.id));
    assert!(heap.contains(c.id));
    heap.verify_integrity()?;
    heap.assert_verified_clean()?;
    Ok(())
}
