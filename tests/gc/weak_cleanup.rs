use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use ts4::runtime::gc::tracing_descriptor::{
    FinalizationQueueEntry, GcResult, HeapObject, ObjectHeader, encode_heap_object,
};
use ts4::runtime::gc::weak_cleanup::{
    FinalizationCallback, MainThreadCleanupQueue, WeakCleanupHomeDomain, WeakCleanupScheduler,
};
use ts4::runtime::vthread::{ShutdownRequest, VThread, VThreadError, VThreadResult, VThreadState};

fn wait_until(timeout: Duration, mut predicate: impl FnMut() -> bool) {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if predicate() {
            return;
        }
        thread::sleep(Duration::from_millis(1));
    }
    assert!(
        predicate(),
        "predicate did not become true within {:?}",
        timeout
    );
}

fn shutdown(vthread: &VThread) {
    let shutdown = vthread.shutdown(ShutdownRequest::drain());
    shutdown.wait();
}

fn cleanup_entry(
    registry: *const HeapObject,
    registration_id: u64,
    pair_index: u16,
    holdings: u64,
) -> FinalizationQueueEntry {
    FinalizationQueueEntry {
        owner: std::ptr::null(),
        pair_index,
        registry,
        registration_id,
        holdings,
    }
}

#[test]
fn main_thread_cleanup_queue_orders_entries_and_publishes_heap_roots() -> GcResult<()> {
    let scheduler = WeakCleanupScheduler::new();
    let queue = MainThreadCleanupQueue::new();
    let registry = Box::new(ObjectHeader::default());
    let holdings = Box::new(ObjectHeader::default());
    let registry_ptr = (&*registry as *const ObjectHeader).cast::<HeapObject>();
    let holdings_value =
        encode_heap_object((&*holdings as *const ObjectHeader).cast::<HeapObject>());
    let seen_batches = Arc::new(Mutex::new(Vec::<Vec<u64>>::new()));

    let callback: Arc<FinalizationCallback> = {
        let seen_batches = seen_batches.clone();
        Arc::new(move |entries| {
            seen_batches
                .lock()
                .expect("seen batch mutex poisoned")
                .push(
                    entries
                        .iter()
                        .map(|entry| entry.registration_id)
                        .collect::<Vec<_>>(),
                );
        })
    };

    scheduler.register_registry(
        registry_ptr,
        WeakCleanupHomeDomain::MainThread(queue.clone()),
        callback,
    )?;

    let report = scheduler.publish([
        cleanup_entry(registry_ptr, 9, 2, holdings_value),
        cleanup_entry(registry_ptr, 3, 1, 0xA),
        cleanup_entry(registry_ptr, 5, 1, holdings_value),
    ])?;
    assert_eq!(report.published_jobs, 1);
    assert_eq!(report.published_entries, 3);
    assert_eq!(report.dropped_jobs, 0);

    let snapshot = queue.snapshot();
    assert_eq!(snapshot.pending_jobs, 1);
    assert_eq!(snapshot.pending_entries, 3);
    assert_eq!(snapshot.telemetry.published_jobs, 1);
    assert_eq!(snapshot.telemetry.published_entries, 3);

    let mut visited = Vec::new();
    let stats = queue.scan_heap_roots(|slot| {
        visited.push((slot.job_id, slot.slot_index, slot.value));
        Ok(())
    })?;
    assert_eq!(stats.pending_jobs, 1);
    assert_eq!(stats.total_slots, 4);
    assert_eq!(stats.heap_slots, 3);
    assert_eq!(
        visited
            .iter()
            .map(|(_, slot_index, value)| (*slot_index, *value))
            .collect::<Vec<_>>(),
        vec![
            (0, encode_heap_object(registry_ptr)),
            (2, holdings_value),
            (3, holdings_value)
        ]
    );

    assert_eq!(queue.drain_ready(), 1);
    assert_eq!(
        *seen_batches.lock().expect("seen batch mutex poisoned"),
        vec![vec![3, 5, 9]]
    );
    assert_eq!(queue.snapshot().pending_jobs, 0);
    assert!(queue.root_snapshot().records.is_empty());
    Ok(())
}

#[test]
fn vthread_cleanup_jobs_follow_microtasks_and_publish_gc_roots() -> VThreadResult<()> {
    let scheduler = WeakCleanupScheduler::new();
    let vthread = VThread::with_name(Some("weak-cleanup-worker".to_string()));
    let registry = Box::new(ObjectHeader::default());
    let holdings = Box::new(ObjectHeader::default());
    let registry_ptr = (&*registry as *const ObjectHeader).cast::<HeapObject>();
    let holdings_value =
        encode_heap_object((&*holdings as *const ObjectHeader).cast::<HeapObject>());
    let events = Arc::new(Mutex::new(Vec::<&'static str>::new()));
    let (cleanup_done_tx, cleanup_done_rx) = mpsc::channel();

    let callback: Arc<FinalizationCallback> = {
        let events = events.clone();
        Arc::new(move |entries| {
            assert_eq!(entries.len(), 1);
            events
                .lock()
                .expect("events mutex poisoned")
                .push("cleanup");
            cleanup_done_tx
                .send(entries[0].registration_id)
                .expect("cleanup completion should send");
        })
    };

    scheduler.register_registry(
        registry_ptr,
        WeakCleanupHomeDomain::VThread(vthread.clone()),
        callback,
    )?;

    let (release_tx, release_rx) = mpsc::channel();
    let blocker = vthread.run({
        let events = events.clone();
        move || {
            events
                .lock()
                .expect("events mutex poisoned")
                .push("task-start");
            release_rx.recv().expect("release should arrive");
            events
                .lock()
                .expect("events mutex poisoned")
                .push("task-end");
            Ok::<_, VThreadError>(())
        }
    })?;

    wait_until(Duration::from_secs(1), || {
        vthread.state() == VThreadState::Running
    });

    let microtask = vthread.queue_microtask({
        let events = events.clone();
        move || {
            events
                .lock()
                .expect("events mutex poisoned")
                .push("microtask");
            Ok::<_, VThreadError>(())
        }
    })?;

    let report = scheduler.publish([cleanup_entry(registry_ptr, 41, 1, holdings_value)])?;
    assert_eq!(report.published_jobs, 1);
    assert_eq!(report.published_entries, 1);

    let root_snapshot = vthread.gc_root_snapshot();
    assert_eq!(root_snapshot.stats.pending_task_records, 1);
    assert_eq!(root_snapshot.stats.heap_slots, 2);
    assert_eq!(
        root_snapshot
            .records
            .iter()
            .find(|record| record.kind
                == ts4::runtime::gc::vthread_roots::VThreadRootKind::PendingTask)
            .map(|record| record.roots.clone()),
        Some(vec![encode_heap_object(registry_ptr), holdings_value])
    );

    release_tx.send(()).expect("release should send");
    blocker.join()?;
    microtask.join()?;
    let delivered_registration = cleanup_done_rx
        .recv_timeout(Duration::from_secs(1))
        .expect("cleanup callback should run on the vthread");
    assert_eq!(delivered_registration, 41);
    wait_until(Duration::from_secs(1), || {
        vthread.gc_root_snapshot().records.is_empty()
    });
    assert_eq!(
        *events.lock().expect("events mutex poisoned"),
        vec!["task-start", "task-end", "microtask", "cleanup"]
    );

    shutdown(&vthread);
    Ok(())
}

#[test]
fn terminated_vthread_domains_drop_cleanup_jobs_without_running_callbacks() -> VThreadResult<()> {
    let scheduler = WeakCleanupScheduler::new();
    let vthread = VThread::new();
    shutdown(&vthread);

    let registry = Box::new(ObjectHeader::default());
    let registry_ptr = (&*registry as *const ObjectHeader).cast::<HeapObject>();
    let callback_count = Arc::new(Mutex::new(0usize));
    let callback: Arc<FinalizationCallback> = {
        let callback_count = callback_count.clone();
        Arc::new(move |_| {
            *callback_count
                .lock()
                .expect("callback count mutex poisoned") += 1;
        })
    };

    scheduler.register_registry(
        registry_ptr,
        WeakCleanupHomeDomain::VThread(vthread.clone()),
        callback,
    )?;

    let report = scheduler.publish([cleanup_entry(registry_ptr, 7, 1, 0xA)])?;
    assert_eq!(report.published_jobs, 0);
    assert_eq!(report.dropped_jobs, 1);
    assert_eq!(
        *callback_count
            .lock()
            .expect("callback count mutex poisoned"),
        0
    );

    let telemetry = scheduler.telemetry();
    assert_eq!(telemetry.dropped_jobs, 1);
    assert_eq!(telemetry.dropped_entries, 1);
    Ok(())
}

#[test]
fn shutting_down_main_thread_cleanup_queue_drops_pending_work() -> GcResult<()> {
    let scheduler = WeakCleanupScheduler::new();
    let queue = MainThreadCleanupQueue::new();
    let registry = Box::new(ObjectHeader::default());
    let registry_ptr = (&*registry as *const ObjectHeader).cast::<HeapObject>();
    let callback_count = Arc::new(Mutex::new(0usize));
    let callback: Arc<FinalizationCallback> = {
        let callback_count = callback_count.clone();
        Arc::new(move |_| {
            *callback_count
                .lock()
                .expect("callback count mutex poisoned") += 1;
        })
    };

    scheduler.register_registry(
        registry_ptr,
        WeakCleanupHomeDomain::MainThread(queue.clone()),
        callback,
    )?;

    let report = scheduler.publish([cleanup_entry(registry_ptr, 13, 1, 0xA)])?;
    assert_eq!(report.published_jobs, 1);
    assert_eq!(queue.snapshot().pending_jobs, 1);

    queue.shutdown(Some("main thread terminated".to_string()));
    assert_eq!(
        queue.snapshot().closed_reason.as_deref(),
        Some("main thread terminated")
    );
    assert_eq!(queue.snapshot().pending_jobs, 0);
    assert_eq!(queue.snapshot().telemetry.dropped_jobs, 1);
    assert_eq!(queue.drain_ready(), 0);
    assert_eq!(
        *callback_count
            .lock()
            .expect("callback count mutex poisoned"),
        0
    );
    Ok(())
}
