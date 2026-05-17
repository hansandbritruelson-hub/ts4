use std::sync::{Arc, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use ts4::runtime::diagnostics::{
    DiagnosticResourceKind, DiagnosticResourceSnapshot, VThreadDiagnosticKind,
    VThreadDiagnosticThresholds, analyze_vthread_diagnostics,
};
use ts4::runtime::host_wait::{HostWaitKind, HostWaitResource, HostWaitSite};
use ts4::runtime::sync::{
    SyncParticipant, SyncWaiterSnapshot, VThreadConditionVariable, VThreadMutexSnapshot,
    VThreadSemaphore,
};
use ts4::runtime::vthread::{
    ShutdownRequest, VThread, VThreadDiagnosticSnapshot, VThreadError, VThreadMailbox,
    VThreadQueueSnapshot, VThreadResult, VThreadState, VThreadTelemetry,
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

fn shutdown(vthread: &VThread) {
    let shutdown = vthread.shutdown(ShutdownRequest::drain());
    shutdown.wait();
}

#[test]
fn long_running_work_and_task_backlog_are_reported() -> VThreadResult<()> {
    let vthread = VThread::with_name(Some("diag-worker".to_string()));
    let (release_tx, release_rx) = mpsc::channel();
    let running = vthread.run(move || {
        release_rx.recv().expect("release should arrive");
        Ok::<_, VThreadError>(())
    })?;

    wait_until(Duration::from_secs(1), || {
        vthread.state() == VThreadState::Running
    });

    let queued_one = vthread.run(move || Ok::<_, VThreadError>(1usize))?;
    let queued_two = vthread.run(move || Ok::<_, VThreadError>(2usize))?;

    wait_until(Duration::from_secs(1), || {
        vthread.diagnostic_snapshot().queues.task_depth == 2
    });
    thread::sleep(Duration::from_millis(40));

    let diagnostics = analyze_vthread_diagnostics(
        [vthread.diagnostic_snapshot()],
        Vec::<DiagnosticResourceSnapshot>::new(),
        &VThreadDiagnosticThresholds {
            long_running_work: Duration::from_millis(20),
            blocked_wait: Duration::from_secs(1),
            task_queue_backlog: Duration::from_millis(20),
            task_queue_depth: 2,
            microtask_backlog: Duration::from_secs(1),
            microtask_depth: usize::MAX,
            overdue_timer: Duration::from_secs(1),
        },
    );

    assert!(diagnostics.iter().any(|diagnostic| {
        diagnostic.kind == VThreadDiagnosticKind::LongRunningWork
            && diagnostic.vthread_id == vthread.id()
            && diagnostic.queue_depths.task_depth == 2
    }));
    assert!(diagnostics.iter().any(|diagnostic| {
        diagnostic.kind == VThreadDiagnosticKind::TaskQueueBacklog
            && diagnostic.vthread_id == vthread.id()
            && diagnostic.observed_for >= Duration::from_millis(20)
    }));

    release_tx.send(()).expect("release should send");
    running.join()?;
    assert_eq!(queued_one.join()?, 1);
    assert_eq!(queued_two.join()?, 2);
    shutdown(&vthread);
    Ok(())
}

#[test]
fn microtask_and_timer_backlogs_are_reported() -> VThreadResult<()> {
    let vthread = VThread::with_name(Some("diag-microtasks".to_string()));
    let (release_tx, release_rx) = mpsc::channel();
    let running = vthread.run(move || {
        release_rx.recv().expect("release should arrive");
        Ok::<_, VThreadError>(())
    })?;

    wait_until(Duration::from_secs(1), || {
        vthread.state() == VThreadState::Running
    });

    let microtask_one = vthread.queue_microtask(move || Ok::<_, VThreadError>(1usize))?;
    let microtask_two = vthread.queue_microtask(move || Ok::<_, VThreadError>(2usize))?;
    let microtask_three = vthread.queue_microtask(move || Ok::<_, VThreadError>(3usize))?;
    let timer = vthread.set_timeout(Duration::from_millis(5), move || {
        Ok::<_, VThreadError>(4usize)
    })?;

    wait_until(Duration::from_secs(1), || {
        let snapshot = vthread.diagnostic_snapshot();
        snapshot.queues.microtask_depth == 3 && snapshot.queues.timer_depth == 1
    });
    thread::sleep(Duration::from_millis(40));

    let diagnostics = analyze_vthread_diagnostics(
        [vthread.diagnostic_snapshot()],
        Vec::<DiagnosticResourceSnapshot>::new(),
        &VThreadDiagnosticThresholds {
            long_running_work: Duration::from_secs(1),
            blocked_wait: Duration::from_secs(1),
            task_queue_backlog: Duration::from_secs(1),
            task_queue_depth: usize::MAX,
            microtask_backlog: Duration::from_millis(20),
            microtask_depth: 3,
            overdue_timer: Duration::from_millis(20),
        },
    );

    assert!(diagnostics.iter().any(|diagnostic| {
        diagnostic.kind == VThreadDiagnosticKind::MicrotaskBacklog
            && diagnostic.vthread_id == vthread.id()
            && diagnostic.queue_depths.microtask_depth == 3
    }));
    assert!(diagnostics.iter().any(|diagnostic| {
        diagnostic.kind == VThreadDiagnosticKind::TimerBacklog
            && diagnostic.vthread_id == vthread.id()
            && diagnostic.queue_depths.timer_depth == 1
    }));

    release_tx.send(()).expect("release should send");
    running.join()?;
    assert_eq!(microtask_one.join()?, 1);
    assert_eq!(microtask_two.join()?, 2);
    assert_eq!(microtask_three.join()?, 3);
    assert_eq!(timer.join()?, 4);
    shutdown(&vthread);
    Ok(())
}

#[test]
fn semaphore_and_condition_waits_are_reported() -> VThreadResult<()> {
    let semaphore = Arc::new(VThreadSemaphore::new(0));
    let condition = Arc::new(VThreadConditionVariable::new());
    let mutex = Arc::new(ts4::runtime::sync::VThreadMutex::new(false));
    let semaphore_vthread = VThread::with_name(Some("semaphore-waiter".to_string()));
    let condition_vthread = VThread::with_name(Some("condition-waiter".to_string()));

    let semaphore_task = semaphore_vthread.run({
        let semaphore = semaphore.clone();
        move || {
            let _permit = semaphore.acquire();
            Ok::<_, VThreadError>(())
        }
    })?;
    let condition_task = condition_vthread.run({
        let mutex = mutex.clone();
        let condition = condition.clone();
        move || {
            let mut guard = mutex.lock();
            while !*guard {
                guard = condition.wait(guard);
            }
            Ok::<_, VThreadError>(())
        }
    })?;

    wait_until(Duration::from_secs(1), || {
        semaphore.snapshot().waiting.len() == 1
    });
    wait_until(Duration::from_secs(1), || {
        condition.snapshot().waiting.len() == 1
    });
    thread::sleep(Duration::from_millis(30));

    let diagnostics = analyze_vthread_diagnostics(
        [
            semaphore_vthread.diagnostic_snapshot(),
            condition_vthread.diagnostic_snapshot(),
        ],
        [
            DiagnosticResourceSnapshot::from(semaphore.snapshot()),
            DiagnosticResourceSnapshot::from(condition.snapshot()),
        ],
        &VThreadDiagnosticThresholds {
            long_running_work: Duration::from_secs(1),
            blocked_wait: Duration::from_millis(20),
            task_queue_backlog: Duration::from_secs(1),
            task_queue_depth: usize::MAX,
            microtask_backlog: Duration::from_secs(1),
            microtask_depth: usize::MAX,
            overdue_timer: Duration::from_secs(1),
        },
    );

    assert!(diagnostics.iter().any(|diagnostic| {
        diagnostic.kind == VThreadDiagnosticKind::BlockedWait
            && diagnostic.vthread_id == semaphore_vthread.id()
            && diagnostic
                .blocked_on
                .is_some_and(|resource| resource.kind == DiagnosticResourceKind::Semaphore)
    }));
    assert!(diagnostics.iter().any(|diagnostic| {
        diagnostic.kind == VThreadDiagnosticKind::BlockedWait
            && diagnostic.vthread_id == condition_vthread.id()
            && diagnostic
                .blocked_on
                .is_some_and(|resource| resource.kind == DiagnosticResourceKind::ConditionVariable)
    }));

    semaphore.release(1);
    {
        let mut guard = mutex.lock();
        *guard = true;
    }
    condition.notify_all();
    semaphore_task.join()?;
    condition_task.join()?;
    shutdown(&semaphore_vthread);
    shutdown(&condition_vthread);
    Ok(())
}

#[test]
fn mailbox_receive_waits_are_reported() -> VThreadResult<()> {
    let receiver = VThread::with_name(Some("mailbox-waiter".to_string()));
    let mailbox = VThreadMailbox::<usize>::new(receiver.clone());
    let receive = mailbox.receive()?;

    wait_until(Duration::from_secs(1), || {
        mailbox.snapshot().pending_receive_waiters.len() == 1
    });
    thread::sleep(Duration::from_millis(30));

    let diagnostics = analyze_vthread_diagnostics(
        [receiver.diagnostic_snapshot()],
        [DiagnosticResourceSnapshot::from(mailbox.snapshot())],
        &VThreadDiagnosticThresholds {
            long_running_work: Duration::from_secs(1),
            blocked_wait: Duration::from_millis(20),
            task_queue_backlog: Duration::from_secs(1),
            task_queue_depth: usize::MAX,
            microtask_backlog: Duration::from_secs(1),
            microtask_depth: usize::MAX,
            overdue_timer: Duration::from_secs(1),
        },
    );

    assert!(diagnostics.iter().any(|diagnostic| {
        diagnostic.kind == VThreadDiagnosticKind::BlockedWait
            && diagnostic.vthread_id == receiver.id()
            && diagnostic.work_class == Some("mailbox-receive")
            && diagnostic
                .blocked_on
                .is_some_and(|resource| resource.kind == DiagnosticResourceKind::Mailbox)
    }));

    mailbox.send(7)?;
    assert_eq!(receive.join()?, 7);
    shutdown(&receiver);
    Ok(())
}

#[test]
fn host_waits_are_reported_and_owned_resources_are_attributed() -> VThreadResult<()> {
    let worker = VThread::with_name(Some("host-io-waiter".to_string()));
    let wait_resource = HostWaitResource::with_vthread_owner(
        HostWaitSite::new(HostWaitKind::HostIo, "uv.poll")
            .with_native_safe(true)
            .with_interruptible(true),
        &worker,
    );
    let (started_tx, started_rx) = mpsc::channel();

    let task = worker.run({
        let wait_resource = wait_resource.clone();
        move || {
            started_tx
                .send(())
                .expect("host wait should publish before blocking");
            wait_resource.wait()?;
            Ok::<_, VThreadError>(())
        }
    })?;

    started_rx
        .recv_timeout(Duration::from_secs(1))
        .expect("host wait should start");
    wait_until(Duration::from_secs(1), || {
        wait_resource.snapshot().waiting.len() == 1
    });
    thread::sleep(Duration::from_millis(30));

    let diagnostics = analyze_vthread_diagnostics(
        [worker.diagnostic_snapshot()],
        [DiagnosticResourceSnapshot::from(wait_resource.snapshot())],
        &VThreadDiagnosticThresholds {
            long_running_work: Duration::from_secs(1),
            blocked_wait: Duration::from_millis(20),
            task_queue_backlog: Duration::from_secs(1),
            task_queue_depth: usize::MAX,
            microtask_backlog: Duration::from_secs(1),
            microtask_depth: usize::MAX,
            overdue_timer: Duration::from_secs(1),
        },
    );

    assert!(diagnostics.iter().any(|diagnostic| {
        diagnostic.kind == VThreadDiagnosticKind::BlockedWait
            && diagnostic.vthread_id == worker.id()
            && diagnostic
                .blocked_on
                .is_some_and(|resource| resource.kind == DiagnosticResourceKind::HostWait)
            && diagnostic
                .owned_resources
                .iter()
                .any(|resource| resource.kind == DiagnosticResourceKind::HostWait)
    }));

    assert_eq!(wait_resource.notify_all(), 1);
    task.join()?;
    shutdown(&worker);
    Ok(())
}

#[test]
fn deadlock_cycles_include_owned_resources() {
    let first_vthread_id = 11usize;
    let second_vthread_id = 22usize;
    let first = synthetic_vthread(first_vthread_id, "first");
    let second = synthetic_vthread(second_vthread_id, "second");
    let mutex_one = VThreadMutexSnapshot {
        resource_id: 101,
        locked: true,
        owner: Some(synthetic_participant(first_vthread_id, "first")),
        owner_held_for: Some(Duration::from_millis(40)),
        waiting: vec![SyncWaiterSnapshot {
            ticket: 0,
            participant: synthetic_participant(second_vthread_id, "second"),
            waiting_for: Duration::from_millis(35),
        }],
        telemetry: Default::default(),
    };
    let mutex_two = VThreadMutexSnapshot {
        resource_id: 202,
        locked: true,
        owner: Some(synthetic_participant(second_vthread_id, "second")),
        owner_held_for: Some(Duration::from_millis(40)),
        waiting: vec![SyncWaiterSnapshot {
            ticket: 0,
            participant: synthetic_participant(first_vthread_id, "first"),
            waiting_for: Duration::from_millis(30),
        }],
        telemetry: Default::default(),
    };

    let diagnostics = analyze_vthread_diagnostics(
        [first, second],
        [
            DiagnosticResourceSnapshot::from(mutex_one),
            DiagnosticResourceSnapshot::from(mutex_two),
        ],
        &VThreadDiagnosticThresholds {
            long_running_work: Duration::from_secs(1),
            blocked_wait: Duration::from_millis(20),
            task_queue_backlog: Duration::from_secs(1),
            task_queue_depth: usize::MAX,
            microtask_backlog: Duration::from_secs(1),
            microtask_depth: usize::MAX,
            overdue_timer: Duration::from_secs(1),
        },
    );

    assert_eq!(
        diagnostics
            .iter()
            .filter(|diagnostic| diagnostic.kind == VThreadDiagnosticKind::BlockedWait)
            .count(),
        2
    );
    assert!(diagnostics.iter().any(|diagnostic| {
        diagnostic.kind == VThreadDiagnosticKind::BlockedWait
            && diagnostic.vthread_id == first_vthread_id
            && diagnostic.owned_resources.len() == 1
            && diagnostic.owned_resources[0].id == 101
    }));
    assert!(diagnostics.iter().any(|diagnostic| {
        diagnostic.kind == VThreadDiagnosticKind::BlockedWait
            && diagnostic.vthread_id == second_vthread_id
            && diagnostic.owned_resources.len() == 1
            && diagnostic.owned_resources[0].id == 202
    }));
    assert!(diagnostics.iter().any(|diagnostic| {
        diagnostic.kind == VThreadDiagnosticKind::DeadlockCycle
            && diagnostic.cycle_vthreads == vec![first_vthread_id, second_vthread_id]
            && diagnostic.owned_resources.len() == 2
    }));
}

fn synthetic_vthread(id: usize, name: &str) -> VThreadDiagnosticSnapshot {
    VThreadDiagnosticSnapshot {
        id,
        name: Some(name.to_string()),
        state: VThreadState::Running,
        current_work_class: Some("task"),
        current_work_for: Some(Duration::from_millis(40)),
        parked_for: None,
        last_progress_ago: Duration::from_millis(40),
        queues: VThreadQueueSnapshot {
            task_depth: 1,
            microtask_depth: 0,
            timer_depth: 0,
            oldest_task_wait: Some(Duration::from_millis(30)),
            oldest_microtask_wait: None,
            overdue_timer_count: 0,
            oldest_overdue_timer_wait: None,
        },
        telemetry: VThreadTelemetry::default(),
    }
}

fn synthetic_participant(vthread_id: usize, name: &str) -> SyncParticipant {
    SyncParticipant {
        vthread_id: Some(vthread_id),
        vthread_name: Some(name.to_string()),
        thread_name: Some(format!("ts4-vthread-{vthread_id}")),
        thread_id: format!("ThreadId({vthread_id})"),
        work_class: Some("task"),
    }
}
