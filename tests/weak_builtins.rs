use std::ffi::c_void;
use std::ptr;
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use ts4::runtime::gc::tracing_descriptor::{
    FinalizationQueueEntry, GcResult, HeapObject, ObjectHeader, Value, WeakProcessingHooks,
    WeakProcessingWorklists, collect_weak_processing_worklists, decode_heap_reference,
    encode_heap_object, is_heap_reference, resolve_weak_processing,
};
use ts4::runtime::gc::vthread_roots::VThreadRootKind;
use ts4::runtime::gc::weak_cleanup::{
    FinalizationCallback, MainThreadCleanupQueue, WeakCleanupHomeDomain, WeakCleanupScheduler,
};
use ts4::runtime::vthread::{ShutdownRequest, VThread};
use ts4::runtime::weak_refs::{FinalizationRegistry, KeptObjects, WeakMap, WeakRef, WeakSet};

#[derive(Default)]
struct MarkState {
    marked: Vec<*const HeapObject>,
}

impl MarkState {
    fn is_marked(&self, object: *const HeapObject) -> bool {
        !object.is_null() && self.marked.contains(&object)
    }

    fn mark_object(&mut self, object: *const HeapObject) {
        if object.is_null() || self.is_marked(object) {
            return;
        }
        self.marked.push(object);
    }

    fn mark_value(&mut self, value: Value) {
        if !is_heap_reference(value) {
            return;
        }
        self.mark_object(decode_heap_reference(value).cast::<HeapObject>());
    }

    fn is_marked_callback(context: *mut c_void, object: *const HeapObject) -> bool {
        unsafe { &*context.cast::<MarkState>() }.is_marked(object)
    }

    fn mark_value_callback(context: *mut c_void, value: Value) {
        unsafe { &mut *context.cast::<MarkState>() }.mark_value(value);
    }

    fn enqueue_should_not_run(_: *mut c_void, _: &FinalizationQueueEntry) {
        panic!("unexpected finalization entry for ephemeron-only test");
    }
}

fn shutdown(vthread: &VThread) {
    let shutdown = vthread.shutdown(ShutdownRequest::drain());
    shutdown.wait();
}

#[test]
fn weak_ref_deref_is_stable_within_turn_and_publishes_kept_roots() -> GcResult<()> {
    let vthread = VThread::with_name(Some("weak-ref-turn".to_string()));
    let kept = KeptObjects::for_vthread(&vthread);
    let target = Box::new(ObjectHeader::default());
    let target_ptr = ptr::from_ref(&*target);
    let weak = WeakRef::new(target_ptr, 11)?;

    assert_eq!(
        weak.deref(&kept, |object| object == target_ptr)?,
        Some(target_ptr)
    );
    let snapshot = vthread.gc_root_snapshot();
    assert_eq!(snapshot.stats.kept_object_records, 1);
    assert_eq!(
        snapshot
            .records
            .iter()
            .find(|record| record.kind == VThreadRootKind::KeptObjects)
            .map(|record| record.roots.clone()),
        Some(vec![encode_heap_object(target_ptr)])
    );

    assert_eq!(weak.deref(&kept, |_| false)?, Some(target_ptr));
    kept.clear_turn()?;
    assert!(
        vthread
            .gc_root_snapshot()
            .records
            .iter()
            .all(|record| record.kind != VThreadRootKind::KeptObjects)
    );
    assert_eq!(weak.deref(&kept, |_| false)?, None);

    shutdown(&vthread);
    Ok(())
}

#[test]
fn weak_ref_collects_and_clears_dead_targets() -> GcResult<()> {
    let live_target = Box::new(ObjectHeader::default());
    let dead_target = Box::new(ObjectHeader::default());
    let live_target_ptr = ptr::from_ref(&*live_target);
    let dead_target_ptr = ptr::from_ref(&*dead_target);
    let live = WeakRef::new(live_target_ptr, 1)?;
    let dead = WeakRef::new(dead_target_ptr, 2)?;

    let mut worklists = WeakProcessingWorklists::default();
    collect_weak_processing_worklists(live.header(), &mut worklists)?;
    collect_weak_processing_worklists(dead.header(), &mut worklists)?;

    let mut mark_state = MarkState::default();
    mark_state.mark_object(live_target_ptr);
    let stats = resolve_weak_processing(
        &mut worklists,
        &WeakProcessingHooks {
            context: ptr::from_mut(&mut mark_state).cast(),
            is_marked: Some(MarkState::is_marked_callback),
            mark_value: Some(MarkState::mark_value_callback),
            enqueue_finalization: Some(MarkState::enqueue_should_not_run),
        },
    )?;

    assert_eq!(stats.weak_slots_discovered, 2);
    assert_eq!(stats.weak_slots_cleared, 1);
    assert_eq!(live.target(), live_target_ptr);
    assert!(dead.target().is_null());
    Ok(())
}

#[test]
fn finalization_registry_unregister_removes_matching_cells() -> GcResult<()> {
    let scheduler = WeakCleanupScheduler::new();
    let queue = MainThreadCleanupQueue::new();
    let callback: Arc<FinalizationCallback> = Arc::new(|_| {});
    let mut registry = FinalizationRegistry::new(
        scheduler,
        WeakCleanupHomeDomain::MainThread(queue),
        callback,
    )?;

    let target0 = Box::new(ObjectHeader::default());
    let target1 = Box::new(ObjectHeader::default());
    let target2 = Box::new(ObjectHeader::default());
    let holdings0 = Box::new(ObjectHeader::default());
    let holdings1 = Box::new(ObjectHeader::default());
    let holdings2 = Box::new(ObjectHeader::default());
    let token_a = Box::new(ObjectHeader::default());
    let token_b = Box::new(ObjectHeader::default());

    let id0 = registry.register(
        ptr::from_ref(&*target0),
        encode_heap_object(ptr::from_ref(&*holdings0)),
        Some(ptr::from_ref(&*token_a)),
    )?;
    let id1 = registry.register(
        ptr::from_ref(&*target1),
        encode_heap_object(ptr::from_ref(&*holdings1)),
        Some(ptr::from_ref(&*token_b)),
    )?;
    let id2 = registry.register(
        ptr::from_ref(&*target2),
        encode_heap_object(ptr::from_ref(&*holdings2)),
        Some(ptr::from_ref(&*token_a)),
    )?;

    assert_eq!(registry.registration_ids(), vec![id0, id1, id2]);
    assert_eq!(registry.unregister(ptr::from_ref(&*token_a)), 2);
    assert_eq!(registry.registration_ids(), vec![id1]);
    assert_eq!(registry.cell_count(), 1);
    Ok(())
}

#[test]
fn finalization_registry_process_gc_cycle_schedules_main_thread_cleanup() -> GcResult<()> {
    let scheduler = WeakCleanupScheduler::new();
    let queue = MainThreadCleanupQueue::new();
    let seen = Arc::new(Mutex::new(Vec::<u64>::new()));
    let callback: Arc<FinalizationCallback> = {
        let seen = seen.clone();
        Arc::new(move |entries| {
            seen.lock()
                .expect("cleanup tracking mutex poisoned")
                .extend(entries.iter().map(|entry| entry.registration_id));
        })
    };
    let mut registry = FinalizationRegistry::new(
        scheduler,
        WeakCleanupHomeDomain::MainThread(queue.clone()),
        callback,
    )?;

    let live_target = Box::new(ObjectHeader::default());
    let dead_target = Box::new(ObjectHeader::default());
    let holdings_live = Box::new(ObjectHeader::default());
    let holdings_dead = Box::new(ObjectHeader::default());
    let live_token = Box::new(ObjectHeader::default());

    let dead_id = registry.register(
        ptr::from_ref(&*dead_target),
        encode_heap_object(ptr::from_ref(&*holdings_dead)),
        None,
    )?;
    let live_id = registry.register(
        ptr::from_ref(&*live_target),
        encode_heap_object(ptr::from_ref(&*holdings_live)),
        Some(ptr::from_ref(&*live_token)),
    )?;

    let report = registry.process_gc_cycle(|object| {
        object == ptr::from_ref(&*live_target) || object == ptr::from_ref(&*live_token)
    })?;
    assert_eq!(report.stats.finalization_entries_discovered, 2);
    assert_eq!(report.stats.finalization_entries_enqueued, 1);
    assert_eq!(report.cleanup.published_jobs, 1);
    assert_eq!(report.enqueued.len(), 1);
    assert_eq!(report.enqueued[0].registration_id, dead_id);
    assert_eq!(registry.registration_ids(), vec![live_id]);
    assert_eq!(queue.snapshot().pending_jobs, 1);
    assert_eq!(queue.drain_ready(), 1);
    assert_eq!(
        *seen.lock().expect("cleanup tracking mutex poisoned"),
        vec![dead_id]
    );
    Ok(())
}

#[test]
fn finalization_registry_process_gc_cycle_schedules_vthread_cleanup() -> GcResult<()> {
    let scheduler = WeakCleanupScheduler::new();
    let vthread = VThread::with_name(Some("weak-finalization".to_string()));
    let (done_tx, done_rx) = mpsc::channel();
    let callback: Arc<FinalizationCallback> = Arc::new(move |entries| {
        done_tx
            .send(
                entries
                    .iter()
                    .map(|entry| entry.registration_id)
                    .collect::<Vec<_>>(),
            )
            .expect("cleanup completion should send");
    });
    let mut registry = FinalizationRegistry::new(
        scheduler,
        WeakCleanupHomeDomain::VThread(vthread.clone()),
        callback,
    )?;

    let dead_target = Box::new(ObjectHeader::default());
    let holdings = Box::new(ObjectHeader::default());
    let registration_id = registry.register(
        ptr::from_ref(&*dead_target),
        encode_heap_object(ptr::from_ref(&*holdings)),
        None,
    )?;

    let report = registry.process_gc_cycle(|_| false)?;
    assert_eq!(report.cleanup.published_jobs, 1);
    assert_eq!(report.enqueued.len(), 1);
    assert_eq!(registry.cell_count(), 0);
    assert_eq!(
        done_rx
            .recv_timeout(Duration::from_secs(1))
            .expect("cleanup callback should run on the vthread"),
        vec![registration_id]
    );

    shutdown(&vthread);
    Ok(())
}

#[test]
fn weak_map_runs_ephemeron_fixpoint_and_compacts_dead_entries() -> GcResult<()> {
    let key0 = Box::new(ObjectHeader::default());
    let key1 = Box::new(ObjectHeader::default());
    let result = Box::new(ObjectHeader::default());
    let dead_key = Box::new(ObjectHeader::default());
    let dead_value = Box::new(ObjectHeader::default());

    let key0_ptr = ptr::from_ref(&*key0);
    let key1_ptr = ptr::from_ref(&*key1);
    let result_ptr = ptr::from_ref(&*result);
    let dead_key_ptr = ptr::from_ref(&*dead_key);
    let dead_value_ptr = ptr::from_ref(&*dead_value);

    let mut map = WeakMap::new()?;
    map.insert(key1_ptr, encode_heap_object(result_ptr))?;
    map.insert(key0_ptr, encode_heap_object(key1_ptr))?;
    map.insert(dead_key_ptr, encode_heap_object(dead_value_ptr))?;

    let mut worklists = WeakProcessingWorklists::default();
    map.collect_worklists(&mut worklists)?;

    let mut mark_state = MarkState::default();
    mark_state.mark_object(key0_ptr);
    let stats = resolve_weak_processing(
        &mut worklists,
        &WeakProcessingHooks {
            context: ptr::from_mut(&mut mark_state).cast(),
            is_marked: Some(MarkState::is_marked_callback),
            mark_value: Some(MarkState::mark_value_callback),
            enqueue_finalization: Some(MarkState::enqueue_should_not_run),
        },
    )?;

    assert_eq!(stats.ephemeron_pairs_discovered, 3);
    assert_eq!(stats.ephemeron_fixpoint_passes, 3);
    assert_eq!(stats.ephemeron_pairs_activated, 2);
    assert!(mark_state.is_marked(key1_ptr));
    assert!(mark_state.is_marked(result_ptr));
    assert_eq!(
        map.compact_dead_entries(|object| mark_state.is_marked(object)),
        1
    );
    assert_eq!(map.entry_count(), 2);
    assert_eq!(map.get(key0_ptr), Some(encode_heap_object(key1_ptr)));
    assert_eq!(map.get(key1_ptr), Some(encode_heap_object(result_ptr)));
    assert_eq!(map.get(dead_key_ptr), None);
    Ok(())
}

#[test]
fn weak_set_tracks_membership_and_compacts_dead_entries() -> GcResult<()> {
    let live_key = Box::new(ObjectHeader::default());
    let dead_key = Box::new(ObjectHeader::default());
    let live_key_ptr = ptr::from_ref(&*live_key);
    let dead_key_ptr = ptr::from_ref(&*dead_key);

    let mut set = WeakSet::new()?;
    assert!(set.insert(live_key_ptr)?);
    assert!(set.insert(dead_key_ptr)?);
    assert!(!set.insert(live_key_ptr)?);
    assert!(set.contains(live_key_ptr));
    assert!(set.contains(dead_key_ptr));

    let mut worklists = WeakProcessingWorklists::default();
    set.collect_worklists(&mut worklists)?;

    let mut mark_state = MarkState::default();
    mark_state.mark_object(live_key_ptr);
    let stats = resolve_weak_processing(
        &mut worklists,
        &WeakProcessingHooks {
            context: ptr::from_mut(&mut mark_state).cast(),
            is_marked: Some(MarkState::is_marked_callback),
            mark_value: Some(MarkState::mark_value_callback),
            enqueue_finalization: Some(MarkState::enqueue_should_not_run),
        },
    )?;

    assert_eq!(stats.ephemeron_pairs_discovered, 2);
    assert_eq!(stats.ephemeron_pairs_activated, 1);
    assert_eq!(
        set.compact_dead_entries(|object| mark_state.is_marked(object)),
        1
    );
    assert!(set.contains(live_key_ptr));
    assert!(!set.contains(dead_key_ptr));
    assert_eq!(set.entry_count(), 1);
    Ok(())
}
