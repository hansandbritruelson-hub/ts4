use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use ts4::runtime::async_context::{AsyncContextDomain, AsyncContextRuntime, AsyncResourceKind};
use ts4::runtime::gc::vthread_roots::VThreadRootKind;
use ts4::runtime::host_timer::{HostTimerRuntime, HostTimerTaskState};
use ts4::runtime::vthread::{
    ShutdownRequest, VThread, VThreadError, VThreadGcTaskRoots, VThreadMailbox, VThreadResult,
    VThreadState, VThreadTaskState,
};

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

#[test]
fn published_task_roots_follow_pending_running_and_task_handle_states() -> VThreadResult<()> {
    let vthread = VThread::new();
    let (first_release_tx, first_release_rx) = mpsc::channel();
    let first = vthread.run(move || {
        first_release_rx.recv().expect("release should arrive");
        Ok::<_, VThreadError>(())
    })?;

    wait_until(Duration::from_secs(1), || {
        vthread.state() == VThreadState::Running
    });

    let (second_started_tx, second_started_rx) = mpsc::channel();
    let (second_release_tx, second_release_rx) = mpsc::channel();
    let second = vthread.run_with_gc_roots(
        VThreadGcTaskRoots::new([0x1000, 0x1003, 0x2000]).with_task_handle_roots([0x3000]),
        move || {
            second_started_tx
                .send(())
                .expect("second task start notification should send");
            second_release_rx
                .recv()
                .expect("second release should arrive");
            Ok::<_, VThreadError>(11usize)
        },
    )?;

    let pending_snapshot = vthread.gc_root_snapshot();
    assert_eq!(pending_snapshot.stats.pending_task_records, 1);
    assert_eq!(pending_snapshot.stats.heap_slots, 2);
    assert_eq!(
        pending_snapshot
            .records
            .iter()
            .find(|record| record.kind == VThreadRootKind::PendingTask)
            .map(|record| record.roots.clone()),
        Some(vec![0x1000, 0x1003, 0x2000])
    );

    first_release_tx
        .send(())
        .expect("first release should send");
    first.join()?;
    second_started_rx
        .recv_timeout(Duration::from_secs(1))
        .expect("second task should start once it reaches the head of the queue");
    wait_until(Duration::from_secs(1), || {
        second.state() == VThreadTaskState::Running
    });

    let running_snapshot = vthread.gc_root_snapshot();
    assert_eq!(running_snapshot.stats.running_task_records, 1);
    assert_eq!(
        running_snapshot
            .records
            .iter()
            .find(|record| record.kind == VThreadRootKind::RunningTask)
            .map(|record| record.roots.clone()),
        Some(vec![0x1000, 0x1003, 0x2000])
    );

    second_release_tx
        .send(())
        .expect("second release should send");
    wait_until(Duration::from_secs(1), || {
        second.state() == VThreadTaskState::Fulfilled
    });

    let handle_snapshot = vthread.gc_root_snapshot();
    assert_eq!(handle_snapshot.stats.task_handle_records, 1);
    assert_eq!(
        handle_snapshot
            .records
            .iter()
            .find(|record| record.kind == VThreadRootKind::TaskHandle)
            .map(|record| record.roots.clone()),
        Some(vec![0x3000])
    );

    assert_eq!(second.join()?, 11);
    assert!(vthread.gc_root_snapshot().records.is_empty());

    let shutdown = vthread.shutdown(ShutdownRequest::drain());
    shutdown.wait();
    Ok(())
}

#[test]
fn cancelling_pending_tasks_drops_published_queue_roots() -> VThreadResult<()> {
    let vthread = VThread::new();
    let (release_tx, release_rx) = mpsc::channel();
    let first = vthread.run(move || {
        release_rx.recv().expect("release should arrive");
        Ok::<_, VThreadError>(())
    })?;

    wait_until(Duration::from_secs(1), || {
        vthread.state() == VThreadState::Running
    });

    let second = vthread.run_with_gc_roots(VThreadGcTaskRoots::new([0x4000, 0xA]), move || {
        Ok::<_, VThreadError>(())
    })?;
    assert_eq!(vthread.gc_root_snapshot().stats.pending_task_records, 1);

    assert!(second.cancel(Some("drop pending roots".to_string())));
    assert_eq!(second.state(), VThreadTaskState::Cancelled);
    assert!(vthread.gc_root_snapshot().records.is_empty());

    release_tx.send(()).expect("release should send");
    first.join()?;
    Ok(())
}

#[test]
fn heap_root_scans_filter_non_heap_slots() -> Result<(), String> {
    let vthread = VThread::new();
    let record = vthread
        .gc_root_registry()
        .publish_record(VThreadRootKind::Microtask, [0x5000, 0x5003, 0x6000, 0xA]);

    let mut visited = Vec::new();
    let stats = vthread.gc_root_registry().scan_heap_roots(|slot| {
        visited.push((slot.kind, slot.slot_index, slot.value));
        Ok(())
    })?;

    assert_eq!(stats.microtask_records, 1);
    assert_eq!(stats.total_slots, 4);
    assert_eq!(stats.heap_slots, 2);
    assert_eq!(
        visited,
        vec![
            (VThreadRootKind::Microtask, 0, 0x5000),
            (VThreadRootKind::Microtask, 2, 0x6000),
        ]
    );

    record.retire()?;
    assert!(vthread.gc_root_snapshot().records.is_empty());
    Ok(())
}

#[test]
fn published_microtask_and_promise_continuation_roots_stay_visible_until_execution()
-> VThreadResult<()> {
    let vthread = VThread::new();
    let (release_tx, release_rx) = mpsc::channel();
    let first = vthread.run(move || {
        release_rx.recv().expect("release should arrive");
        Ok::<_, VThreadError>(())
    })?;

    wait_until(Duration::from_secs(1), || {
        vthread.state() == VThreadState::Running
    });

    let microtask = vthread.queue_microtask_with_gc_roots([0x7000, 0x7003, 0x8000], move || {
        Ok::<_, VThreadError>(())
    })?;
    let reaction = vthread
        .queue_promise_reaction_with_gc_roots([0x9000, 0xA, 0xA000], move || {
            Ok::<_, VThreadError>(())
        })?;
    let continuation = vthread
        .queue_await_continuation_with_gc_roots([0xB000, 0xB003], move || {
            Ok::<_, VThreadError>(())
        })?;

    let snapshot = vthread.gc_root_snapshot();
    assert_eq!(snapshot.stats.microtask_records, 1);
    assert_eq!(snapshot.stats.promise_continuation_records, 2);
    assert_eq!(snapshot.stats.heap_slots, 5);
    assert!(
        snapshot
            .records
            .iter()
            .any(|record| record.kind == VThreadRootKind::Microtask
                && record.roots == vec![0x7000, 0x7003, 0x8000])
    );
    assert!(
        snapshot
            .records
            .iter()
            .filter(|record| record.kind == VThreadRootKind::PromiseContinuation)
            .any(|record| record.roots == vec![0x9000, 0xA, 0xA000])
    );
    assert!(
        snapshot
            .records
            .iter()
            .filter(|record| record.kind == VThreadRootKind::PromiseContinuation)
            .any(|record| record.roots == vec![0xB000, 0xB003])
    );

    release_tx.send(()).expect("release should send");
    first.join()?;
    microtask.join()?;
    reaction.join()?;
    continuation.join()?;
    assert!(vthread.gc_root_snapshot().records.is_empty());
    Ok(())
}

#[test]
fn published_timer_roots_transition_to_task_handle_roots_after_firing() -> VThreadResult<()> {
    let vthread = VThread::new();
    let (release_tx, release_rx) = mpsc::channel();
    let first = vthread.run(move || {
        release_rx.recv().expect("release should arrive");
        Ok::<_, VThreadError>(())
    })?;

    wait_until(Duration::from_secs(1), || {
        vthread.state() == VThreadState::Running
    });

    let timer = vthread.set_timeout_with_gc_roots(
        Duration::from_millis(5),
        VThreadGcTaskRoots::new([0xC000, 0xC003, 0xD000]).with_task_handle_roots([0xE000]),
        move || Ok::<_, VThreadError>(23usize),
    )?;

    let pending_snapshot = vthread.gc_root_snapshot();
    assert_eq!(pending_snapshot.stats.timer_records, 1);
    assert_eq!(
        pending_snapshot
            .records
            .iter()
            .find(|record| record.kind == VThreadRootKind::Timer)
            .map(|record| record.roots.clone()),
        Some(vec![0xC000, 0xC003, 0xD000])
    );

    release_tx.send(()).expect("release should send");
    first.join()?;
    wait_until(Duration::from_secs(1), || {
        timer.state() == VThreadTaskState::Fulfilled
    });

    let handle_snapshot = vthread.gc_root_snapshot();
    assert_eq!(handle_snapshot.stats.timer_records, 0);
    assert_eq!(handle_snapshot.stats.task_handle_records, 1);
    assert_eq!(
        handle_snapshot
            .records
            .iter()
            .find(|record| record.kind == VThreadRootKind::TaskHandle)
            .map(|record| record.roots.clone()),
        Some(vec![0xE000])
    );

    assert_eq!(timer.join()?, 23);
    assert!(vthread.gc_root_snapshot().records.is_empty());
    Ok(())
}

#[test]
fn host_timer_roots_transition_from_timer_to_task_handle_roots_after_firing() -> VThreadResult<()> {
    let vthread = VThread::new();
    let runtime = HostTimerRuntime::new().expect("host timer runtime should initialize");
    let timer = runtime
        .set_timeout_with_gc_roots(
            &vthread,
            Duration::from_millis(5),
            VThreadGcTaskRoots::new([0xE100, 0xE103, 0xF000]).with_task_handle_roots([0xF100]),
            move || Ok::<_, VThreadError>(17usize),
        )
        .expect("host timer should submit");

    let pending_snapshot = vthread.gc_root_snapshot();
    assert_eq!(pending_snapshot.stats.timer_records, 1);
    assert_eq!(
        pending_snapshot
            .records
            .iter()
            .find(|record| record.kind == VThreadRootKind::Timer)
            .map(|record| record.roots.clone()),
        Some(vec![0xE100, 0xE103, 0xF000])
    );

    wait_until(Duration::from_secs(1), || {
        timer.state() == HostTimerTaskState::Fulfilled
    });

    let handle_snapshot = vthread.gc_root_snapshot();
    assert_eq!(handle_snapshot.stats.timer_records, 0);
    assert_eq!(handle_snapshot.stats.task_handle_records, 1);
    assert_eq!(
        handle_snapshot
            .records
            .iter()
            .find(|record| record.kind == VThreadRootKind::TaskHandle)
            .map(|record| record.roots.clone()),
        Some(vec![0xF100])
    );

    assert_eq!(timer.join()?, 17);
    assert!(vthread.gc_root_snapshot().records.is_empty());
    Ok(())
}

#[test]
fn published_async_callback_roots_transition_to_task_handle_roots_after_execution()
-> VThreadResult<()> {
    let async_context = AsyncContextRuntime::new();
    let vthread = VThread::with_name_and_async_context(
        Some("gc-async-callback-worker".to_string()),
        async_context.clone(),
    );
    let worker_domain = AsyncContextDomain::VThread(vthread.id());
    let (release_tx, release_rx) = mpsc::channel();
    let first = vthread.run(move || {
        release_rx.recv().expect("release should arrive");
        Ok::<_, VThreadError>(())
    })?;

    wait_until(Duration::from_secs(1), || {
        vthread.state() == VThreadState::Running
    });

    async_context.enter_bootstrap_scope(AsyncContextDomain::MainThread, || {
        let resource =
            async_context.create_resource(AsyncResourceKind::NativeAsyncResource, worker_domain);
        let callback = vthread.queue_async_callback_with_gc_roots(
            resource,
            VThreadGcTaskRoots::new([0x11000, 0x11003]).with_task_handle_roots([0x12000]),
            move || Ok::<_, VThreadError>(31usize),
        )?;

        let pending_snapshot = vthread.gc_root_snapshot();
        assert_eq!(pending_snapshot.stats.async_handle_records, 1);
        assert_eq!(
            pending_snapshot
                .records
                .iter()
                .find(|record| record.kind == VThreadRootKind::AsyncHandle)
                .map(|record| record.roots.clone()),
            Some(vec![0x11000, 0x11003])
        );

        release_tx.send(()).expect("release should send");
        first.join()?;
        wait_until(Duration::from_secs(1), || {
            callback.state() == VThreadTaskState::Fulfilled
        });

        let handle_snapshot = vthread.gc_root_snapshot();
        assert_eq!(handle_snapshot.stats.async_handle_records, 0);
        assert_eq!(handle_snapshot.stats.task_handle_records, 1);
        assert_eq!(
            handle_snapshot
                .records
                .iter()
                .find(|record| record.kind == VThreadRootKind::TaskHandle)
                .map(|record| record.roots.clone()),
            Some(vec![0x12000])
        );

        assert_eq!(callback.join()?, 31);
        assert!(vthread.gc_root_snapshot().records.is_empty());
        Ok::<_, VThreadError>(())
    })?;

    Ok(())
}

#[test]
fn cancelling_pending_timers_drops_published_timer_roots() -> VThreadResult<()> {
    let vthread = VThread::new();
    let timer = vthread.set_timeout_with_gc_roots(
        Duration::from_secs(30),
        VThreadGcTaskRoots::new([0x13000, 0x13003]),
        move || Ok::<_, VThreadError>(()),
    )?;
    assert_eq!(vthread.gc_root_snapshot().stats.timer_records, 1);

    assert!(timer.cancel(Some("cancel timer roots".to_string())));
    assert_eq!(timer.state(), VThreadTaskState::Cancelled);
    assert!(vthread.gc_root_snapshot().records.is_empty());

    let shutdown = vthread.shutdown(ShutdownRequest::drain());
    shutdown.wait();
    Ok(())
}

#[test]
fn interval_roots_stay_published_across_rearms_and_retire_on_clear() -> VThreadResult<()> {
    let vthread = VThread::new();
    let fire_count = AtomicUsize::new(0);
    let (second_started_tx, second_started_rx) = mpsc::channel();
    let (second_release_tx, second_release_rx) = mpsc::channel();

    let interval = vthread.set_interval_with_gc_roots(
        Duration::from_millis(10),
        VThreadGcTaskRoots::new([0x14000, 0x14003, 0x15000]).with_task_handle_roots([0x16000]),
        move || {
            let fire = fire_count.fetch_add(1, Ordering::AcqRel) + 1;
            if fire == 2 {
                second_started_tx
                    .send(())
                    .expect("second interval fire should signal");
                second_release_rx
                    .recv()
                    .expect("second interval release should arrive");
            }
            Ok::<_, VThreadError>(())
        },
    )?;

    let pending_snapshot = vthread.gc_root_snapshot();
    assert_eq!(pending_snapshot.stats.timer_records, 1);
    assert_eq!(pending_snapshot.stats.interval_handle_records, 1);
    assert_eq!(
        pending_snapshot
            .records
            .iter()
            .find(|record| record.kind == VThreadRootKind::Timer)
            .map(|record| record.roots.clone()),
        Some(vec![0x14000, 0x14003, 0x15000])
    );
    assert_eq!(
        pending_snapshot
            .records
            .iter()
            .find(|record| record.kind == VThreadRootKind::IntervalHandle)
            .map(|record| record.roots.clone()),
        Some(vec![0x16000])
    );

    second_started_rx
        .recv_timeout(Duration::from_secs(1))
        .expect("interval should begin its second firing");
    let running_snapshot = vthread.gc_root_snapshot();
    assert_eq!(running_snapshot.stats.running_task_records, 1);
    assert_eq!(running_snapshot.stats.interval_handle_records, 1);
    assert_eq!(
        running_snapshot
            .records
            .iter()
            .find(|record| record.kind == VThreadRootKind::RunningTask)
            .map(|record| record.roots.clone()),
        Some(vec![0x14000, 0x14003, 0x15000])
    );
    assert_eq!(
        running_snapshot
            .records
            .iter()
            .find(|record| record.kind == VThreadRootKind::IntervalHandle)
            .map(|record| record.roots.clone()),
        Some(vec![0x16000])
    );

    assert!(interval.clear(Some("stop interval roots".to_string())));
    second_release_tx
        .send(())
        .expect("second interval release should send");
    assert_eq!(
        interval.wait(),
        Err(VThreadError::Cancelled {
            reason: Some("stop interval roots".to_string()),
        })
    );
    assert!(vthread.gc_root_snapshot().records.is_empty());
    Ok(())
}

#[test]
fn mailbox_message_roots_transition_from_buffered_messages_to_running_and_task_handle_states()
-> VThreadResult<()> {
    let vthread = VThread::new();
    let mailbox = VThreadMailbox::new(vthread.clone());
    let (first_release_tx, first_release_rx) = mpsc::channel();
    let first = vthread.run(move || {
        first_release_rx.recv().expect("release should arrive");
        Ok::<_, VThreadError>(())
    })?;

    wait_until(Duration::from_secs(1), || {
        vthread.state() == VThreadState::Running
    });

    mailbox.send_with_gc_roots(41usize, [0x17000, 0x17003, 0x18000])?;
    let buffered_snapshot = vthread.gc_root_snapshot();
    assert_eq!(buffered_snapshot.stats.mailbox_message_records, 1);
    assert_eq!(
        buffered_snapshot
            .records
            .iter()
            .find(|record| record.kind == VThreadRootKind::MailboxMessage)
            .map(|record| record.roots.clone()),
        Some(vec![0x17000, 0x17003, 0x18000])
    );

    let (receive_started_tx, receive_started_rx) = mpsc::channel();
    let (receive_release_tx, receive_release_rx) = mpsc::channel();
    let receive = mailbox.receive_map_with_gc_roots([0x19000], move |message| {
        receive_started_tx
            .send(())
            .expect("mailbox receive should signal start");
        receive_release_rx
            .recv()
            .expect("mailbox receive release should arrive");
        Ok::<_, VThreadError>(message)
    })?;

    let pending_snapshot = vthread.gc_root_snapshot();
    assert_eq!(pending_snapshot.stats.pending_task_records, 1);
    assert_eq!(pending_snapshot.stats.mailbox_message_records, 0);
    assert_eq!(
        pending_snapshot
            .records
            .iter()
            .find(|record| record.kind == VThreadRootKind::PendingTask)
            .map(|record| record.roots.clone()),
        Some(vec![0x17000, 0x17003, 0x18000])
    );

    first_release_tx.send(()).expect("release should send");
    first.join()?;
    receive_started_rx
        .recv_timeout(Duration::from_secs(1))
        .expect("mailbox receive should start after the head task completes");
    wait_until(Duration::from_secs(1), || {
        receive.state() == VThreadTaskState::Running
    });

    let running_snapshot = vthread.gc_root_snapshot();
    assert_eq!(running_snapshot.stats.running_task_records, 1);
    assert_eq!(
        running_snapshot
            .records
            .iter()
            .find(|record| record.kind == VThreadRootKind::RunningTask)
            .map(|record| record.roots.clone()),
        Some(vec![0x17000, 0x17003, 0x18000])
    );

    receive_release_tx
        .send(())
        .expect("mailbox receive release should send");
    wait_until(Duration::from_secs(1), || {
        receive.state() == VThreadTaskState::Fulfilled
    });

    let handle_snapshot = vthread.gc_root_snapshot();
    assert_eq!(handle_snapshot.stats.task_handle_records, 1);
    assert_eq!(
        handle_snapshot
            .records
            .iter()
            .find(|record| record.kind == VThreadRootKind::TaskHandle)
            .map(|record| record.roots.clone()),
        Some(vec![0x19000])
    );

    assert_eq!(receive.join()?, 41);
    assert!(vthread.gc_root_snapshot().records.is_empty());
    Ok(())
}
