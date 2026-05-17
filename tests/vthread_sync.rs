use std::sync::{Arc, Mutex as StdMutex, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use ts4::runtime::sync::{
    VThreadConditionVariable, VThreadMutex, VThreadRwLock, VThreadRwLockWaitKind, VThreadSemaphore,
};
use ts4::runtime::vthread::{ShutdownRequest, VThread, VThreadError, VThreadResult};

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
fn mutex_preserves_fifo_lock_acquisition_order_and_attributes_waiters() -> VThreadResult<()> {
    let mutex = Arc::new(VThreadMutex::new(Vec::<usize>::new()));
    let first_vthread = VThread::new();
    let second_vthread = VThread::new();
    let third_vthread = VThread::new();

    let (first_entered_tx, first_entered_rx) = mpsc::channel();
    let (first_release_tx, first_release_rx) = mpsc::channel();
    let first = first_vthread.run({
        let mutex = mutex.clone();
        move || {
            let mut guard = mutex.lock();
            guard.push(1);
            first_entered_tx
                .send(())
                .expect("first task should signal lock acquisition");
            first_release_rx
                .recv()
                .expect("first task release should arrive");
            Ok::<_, VThreadError>(())
        }
    })?;
    first_entered_rx
        .recv_timeout(Duration::from_secs(1))
        .expect("first task should acquire the mutex");

    let second = second_vthread.run({
        let mutex = mutex.clone();
        move || {
            let mut guard = mutex.lock();
            guard.push(2);
            Ok::<_, VThreadError>(())
        }
    })?;

    wait_until(Duration::from_secs(1), || {
        mutex
            .snapshot()
            .waiting
            .iter()
            .map(|waiter| waiter.participant.vthread_id)
            .eq([Some(second_vthread.id())])
    });

    let third = third_vthread.run({
        let mutex = mutex.clone();
        move || {
            let mut guard = mutex.lock();
            guard.push(3);
            Ok::<_, VThreadError>(())
        }
    })?;

    wait_until(Duration::from_secs(1), || {
        mutex.snapshot().waiting.len() == 2
    });

    let snapshot = mutex.snapshot();
    assert_eq!(
        snapshot.owner.as_ref().and_then(|owner| owner.vthread_id),
        Some(first_vthread.id())
    );
    assert_eq!(
        snapshot
            .waiting
            .iter()
            .map(|waiter| waiter.participant.vthread_id)
            .collect::<Vec<_>>(),
        vec![Some(second_vthread.id()), Some(third_vthread.id())]
    );

    first_release_tx
        .send(())
        .expect("first task release should send");
    first.join()?;
    second.join()?;
    third.join()?;

    assert_eq!(&*mutex.lock(), &vec![1, 2, 3]);
    let telemetry = mutex.telemetry();
    assert_eq!(telemetry.acquisitions, 4);
    assert_eq!(telemetry.contended_acquisitions, 2);

    shutdown(&first_vthread);
    shutdown(&second_vthread);
    shutdown(&third_vthread);
    Ok(())
}

#[test]
fn rwlock_prevents_reader_barging_past_a_waiting_writer() -> VThreadResult<()> {
    let rwlock = Arc::new(VThreadRwLock::new(0usize));
    let events = Arc::new(StdMutex::new(Vec::new()));
    let first_vthread = VThread::new();
    let writer_vthread = VThread::new();
    let reader_vthread = VThread::new();

    let (first_entered_tx, first_entered_rx) = mpsc::channel();
    let (first_release_tx, first_release_rx) = mpsc::channel();
    let first = first_vthread.run({
        let rwlock = rwlock.clone();
        move || {
            let _guard = rwlock.read();
            first_entered_tx
                .send(())
                .expect("first reader should signal acquisition");
            first_release_rx
                .recv()
                .expect("first reader release should arrive");
            Ok::<_, VThreadError>(())
        }
    })?;
    first_entered_rx
        .recv_timeout(Duration::from_secs(1))
        .expect("first reader should acquire the lock");

    let (writer_started_tx, writer_started_rx) = mpsc::channel();
    let (writer_release_tx, writer_release_rx) = mpsc::channel();
    let writer = writer_vthread.run({
        let rwlock = rwlock.clone();
        let events = events.clone();
        move || {
            let mut guard = rwlock.write();
            *guard += 1;
            events.lock().expect("events mutex poisoned").push("writer");
            writer_started_tx
                .send(())
                .expect("writer should signal acquisition");
            writer_release_rx
                .recv()
                .expect("writer release should arrive");
            Ok::<_, VThreadError>(())
        }
    })?;

    wait_until(Duration::from_secs(1), || {
        rwlock.snapshot().waiting.len() == 1
    });

    let (reader_started_tx, reader_started_rx) = mpsc::channel();
    let reader = reader_vthread.run({
        let rwlock = rwlock.clone();
        let events = events.clone();
        move || {
            let _guard = rwlock.read();
            events.lock().expect("events mutex poisoned").push("reader");
            reader_started_tx
                .send(())
                .expect("second reader should signal acquisition");
            Ok::<_, VThreadError>(())
        }
    })?;

    wait_until(Duration::from_secs(1), || {
        rwlock.snapshot().waiting.len() == 2
    });

    let snapshot = rwlock.snapshot();
    assert_eq!(snapshot.active_readers, 1);
    assert_eq!(snapshot.readers.len(), 1);
    assert_eq!(
        snapshot
            .waiting
            .iter()
            .map(|waiter| (waiter.kind, waiter.participant.vthread_id))
            .collect::<Vec<_>>(),
        vec![
            (VThreadRwLockWaitKind::Write, Some(writer_vthread.id())),
            (VThreadRwLockWaitKind::Read, Some(reader_vthread.id()))
        ]
    );

    first_release_tx
        .send(())
        .expect("first reader release should send");
    first.join()?;
    writer_started_rx
        .recv_timeout(Duration::from_secs(1))
        .expect("writer should acquire before the later reader");
    assert!(
        reader_started_rx
            .recv_timeout(Duration::from_millis(50))
            .is_err(),
        "later reader should not barge ahead of the waiting writer"
    );

    writer_release_tx
        .send(())
        .expect("writer release should send");
    writer.join()?;
    reader_started_rx
        .recv_timeout(Duration::from_secs(1))
        .expect("reader should acquire after the writer releases");
    reader.join()?;

    assert_eq!(
        *events.lock().expect("events mutex poisoned"),
        vec!["writer", "reader"]
    );
    let telemetry = rwlock.telemetry();
    assert_eq!(telemetry.read_acquisitions, 2);
    assert_eq!(telemetry.write_acquisitions, 1);
    assert_eq!(telemetry.contended_reads, 1);
    assert_eq!(telemetry.contended_writes, 1);

    shutdown(&first_vthread);
    shutdown(&writer_vthread);
    shutdown(&reader_vthread);
    Ok(())
}

#[test]
fn condition_variable_wait_releases_and_reacquires_the_mutex() -> VThreadResult<()> {
    let mutex = Arc::new(VThreadMutex::new(false));
    let condition = Arc::new(VThreadConditionVariable::new());
    let waiter_vthread = VThread::new();
    let (resumed_tx, resumed_rx) = mpsc::channel();

    let waiter = waiter_vthread.run({
        let mutex = mutex.clone();
        let condition = condition.clone();
        move || {
            let mut guard = mutex.lock();
            while !*guard {
                guard = condition.wait(guard);
            }
            *guard = false;
            resumed_tx
                .send(())
                .expect("waiter should signal after being notified");
            Ok::<_, VThreadError>(())
        }
    })?;

    wait_until(Duration::from_secs(1), || {
        condition.snapshot().waiting.len() == 1
    });

    let snapshot = condition.snapshot();
    assert_eq!(snapshot.waiting.len(), 1);
    assert_eq!(
        snapshot.waiting[0].participant.vthread_id,
        Some(waiter_vthread.id())
    );

    {
        let mut guard = mutex.lock();
        *guard = true;
    }
    condition.notify_one();

    resumed_rx
        .recv_timeout(Duration::from_secs(1))
        .expect("waiter should wake after notify_one");
    waiter.join()?;
    assert!(!*mutex.lock());
    let telemetry = condition.telemetry();
    assert_eq!(telemetry.waits, 1);
    assert_eq!(telemetry.notify_one_calls, 1);

    shutdown(&waiter_vthread);
    Ok(())
}

#[test]
fn condition_variable_wait_interruptible_releases_and_reacquires_the_mutex() -> VThreadResult<()> {
    let mutex = Arc::new(VThreadMutex::new(false));
    let condition = Arc::new(VThreadConditionVariable::new());
    let waiter_vthread = VThread::new();
    let (resumed_tx, resumed_rx) = mpsc::channel();

    let waiter = waiter_vthread.run({
        let mutex = mutex.clone();
        let condition = condition.clone();
        move || {
            let mut guard = mutex.lock();
            while !*guard {
                guard = condition.wait_interruptible(guard)?;
            }
            *guard = false;
            resumed_tx
                .send(())
                .expect("waiter should signal after being notified");
            Ok::<_, VThreadError>(())
        }
    })?;

    wait_until(Duration::from_secs(1), || {
        condition.snapshot().waiting.len() == 1
    });

    {
        let mut guard = mutex.lock();
        *guard = true;
    }
    condition.notify_one();

    resumed_rx
        .recv_timeout(Duration::from_secs(1))
        .expect("waiter should wake after notify_one");
    waiter.join()?;
    assert!(!*mutex.lock());
    let telemetry = condition.telemetry();
    assert_eq!(telemetry.waits, 1);
    assert_eq!(telemetry.notify_one_calls, 1);

    shutdown(&waiter_vthread);
    Ok(())
}

#[test]
fn semaphore_grants_permits_in_fifo_waiter_order() -> VThreadResult<()> {
    let semaphore = Arc::new(VThreadSemaphore::new(0));
    let order = Arc::new(StdMutex::new(Vec::new()));
    let first_vthread = VThread::new();
    let second_vthread = VThread::new();

    let (first_acquired_tx, first_acquired_rx) = mpsc::channel();
    let (first_release_tx, first_release_rx) = mpsc::channel();
    let first = first_vthread.run({
        let semaphore = semaphore.clone();
        let order = order.clone();
        move || {
            let _permit = semaphore.acquire();
            order.lock().expect("order mutex poisoned").push(1);
            first_acquired_tx
                .send(())
                .expect("first waiter should signal acquisition");
            first_release_rx
                .recv()
                .expect("first waiter release should arrive");
            Ok::<_, VThreadError>(())
        }
    })?;

    wait_until(Duration::from_secs(1), || {
        semaphore.snapshot().waiting.len() == 1
    });

    let (second_acquired_tx, second_acquired_rx) = mpsc::channel();
    let second = second_vthread.run({
        let semaphore = semaphore.clone();
        let order = order.clone();
        move || {
            let _permit = semaphore.acquire();
            order.lock().expect("order mutex poisoned").push(2);
            second_acquired_tx
                .send(())
                .expect("second waiter should signal acquisition");
            Ok::<_, VThreadError>(())
        }
    })?;

    wait_until(Duration::from_secs(1), || {
        semaphore.snapshot().waiting.len() == 2
    });

    let snapshot = semaphore.snapshot();
    assert_eq!(
        snapshot
            .waiting
            .iter()
            .map(|waiter| waiter.participant.vthread_id)
            .collect::<Vec<_>>(),
        vec![Some(first_vthread.id()), Some(second_vthread.id())]
    );

    semaphore.release(1);
    first_acquired_rx
        .recv_timeout(Duration::from_secs(1))
        .expect("first waiter should acquire the released permit");
    assert!(
        second_acquired_rx
            .recv_timeout(Duration::from_millis(50))
            .is_err(),
        "second waiter should remain blocked until the first permit is returned"
    );

    first_release_tx
        .send(())
        .expect("first waiter release should send");
    first.join()?;
    second_acquired_rx
        .recv_timeout(Duration::from_secs(1))
        .expect("second waiter should acquire after the first drops its permit");
    second.join()?;

    assert_eq!(*order.lock().expect("order mutex poisoned"), vec![1, 2]);
    let telemetry = semaphore.telemetry();
    assert_eq!(telemetry.acquisitions, 2);
    assert_eq!(telemetry.contended_acquisitions, 2);
    assert_eq!(semaphore.available_permits(), 1);

    shutdown(&first_vthread);
    shutdown(&second_vthread);
    Ok(())
}
