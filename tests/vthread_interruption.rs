use std::sync::{Arc, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use ts4::runtime::host_wait::{HostWaitKind, HostWaitResource, HostWaitSite};
use ts4::runtime::sync::{VThreadConditionVariable, VThreadMutex, VThreadRwLock, VThreadSemaphore};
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

fn drain_shutdown(vthread: &VThread) {
    let shutdown = vthread.shutdown(ShutdownRequest::drain());
    shutdown.wait();
}

#[test]
fn cancel_pending_shutdown_interrupts_running_work_at_explicit_checkpoints() -> VThreadResult<()> {
    let vthread = VThread::with_name(Some("interrupt-worker".to_string()));
    let (started_tx, started_rx) = mpsc::channel();

    let running = vthread.run(move || -> VThreadResult<()> {
        started_tx
            .send(())
            .expect("running task should signal startup");
        loop {
            VThread::interruption_point()?;
            thread::sleep(Duration::from_millis(1));
        }
    })?;
    started_rx
        .recv_timeout(Duration::from_secs(1))
        .expect("running task should start");

    let pending = vthread.run_value(|| 99usize)?;
    let shutdown = vthread
        .shutdown(ShutdownRequest::cancel_pending().with_reason("interrupt requested by shutdown"));

    assert_eq!(
        running.join(),
        Err(VThreadError::Cancelled {
            reason: Some("interrupt requested by shutdown".to_string()),
        })
    );
    assert_eq!(
        pending.join(),
        Err(VThreadError::Cancelled {
            reason: Some("interrupt requested by shutdown".to_string()),
        })
    );
    shutdown.wait();
    assert_eq!(vthread.state(), VThreadState::Terminated);
    Ok(())
}

#[test]
fn mutex_lock_interruptible_exits_when_owner_shutdown_requests_interruption() -> VThreadResult<()> {
    let mutex = Arc::new(VThreadMutex::new(()));
    let holder_vthread = VThread::new();
    let waiter_vthread = VThread::new();
    let (holder_started_tx, holder_started_rx) = mpsc::channel();
    let (holder_release_tx, holder_release_rx) = mpsc::channel();

    let holder = holder_vthread.run({
        let mutex = mutex.clone();
        move || {
            let _guard = mutex.lock();
            holder_started_tx
                .send(())
                .expect("holder should signal lock acquisition");
            holder_release_rx
                .recv()
                .expect("holder should receive the release signal");
            Ok::<_, VThreadError>(())
        }
    })?;
    holder_started_rx
        .recv_timeout(Duration::from_secs(1))
        .expect("holder should acquire the mutex");

    let waiter = waiter_vthread.run({
        let mutex = mutex.clone();
        move || {
            let _guard = mutex.lock_interruptible()?;
            Ok::<_, VThreadError>(())
        }
    })?;

    wait_until(Duration::from_secs(1), || {
        mutex.snapshot().waiting.len() == 1
    });
    let waiter_shutdown = waiter_vthread
        .shutdown(ShutdownRequest::cancel_pending().with_reason("cancel waiting mutex task"));
    assert_eq!(
        waiter.join(),
        Err(VThreadError::Cancelled {
            reason: Some("cancel waiting mutex task".to_string()),
        })
    );
    wait_until(Duration::from_secs(1), || {
        mutex.snapshot().waiting.is_empty()
    });
    waiter_shutdown.wait();

    holder_release_tx
        .send(())
        .expect("holder release should send");
    holder.join()?;
    drain_shutdown(&holder_vthread);
    Ok(())
}

#[test]
fn rwlock_write_interruptible_exits_when_shutdown_interrupts_waiting_writer() -> VThreadResult<()> {
    let rwlock = Arc::new(VThreadRwLock::new(0usize));
    let reader_vthread = VThread::new();
    let writer_vthread = VThread::new();
    let (reader_started_tx, reader_started_rx) = mpsc::channel();
    let (reader_release_tx, reader_release_rx) = mpsc::channel();

    let reader = reader_vthread.run({
        let rwlock = rwlock.clone();
        move || {
            let _guard = rwlock.read();
            reader_started_tx
                .send(())
                .expect("reader should signal lock acquisition");
            reader_release_rx
                .recv()
                .expect("reader should receive the release signal");
            Ok::<_, VThreadError>(())
        }
    })?;
    reader_started_rx
        .recv_timeout(Duration::from_secs(1))
        .expect("reader should acquire the lock");

    let writer = writer_vthread.run({
        let rwlock = rwlock.clone();
        move || {
            let mut guard = rwlock.write_interruptible()?;
            *guard += 1;
            Ok::<_, VThreadError>(())
        }
    })?;

    wait_until(Duration::from_secs(1), || {
        rwlock.snapshot().waiting.len() == 1
    });
    let writer_shutdown = writer_vthread
        .shutdown(ShutdownRequest::cancel_pending().with_reason("cancel waiting writer"));
    assert_eq!(
        writer.join(),
        Err(VThreadError::Cancelled {
            reason: Some("cancel waiting writer".to_string()),
        })
    );
    wait_until(Duration::from_secs(1), || {
        rwlock.snapshot().waiting.is_empty()
    });
    writer_shutdown.wait();

    reader_release_tx
        .send(())
        .expect("reader release should send");
    reader.join()?;
    drain_shutdown(&reader_vthread);
    Ok(())
}

#[test]
fn semaphore_acquire_interruptible_exits_when_shutdown_interrupts_waiting_task() -> VThreadResult<()>
{
    let semaphore = Arc::new(VThreadSemaphore::new(0));
    let waiter_vthread = VThread::new();

    let waiter = waiter_vthread.run({
        let semaphore = semaphore.clone();
        move || {
            let _permit = semaphore.acquire_interruptible()?;
            Ok::<_, VThreadError>(())
        }
    })?;

    wait_until(Duration::from_secs(1), || {
        semaphore.snapshot().waiting.len() == 1
    });
    let waiter_shutdown = waiter_vthread
        .shutdown(ShutdownRequest::cancel_pending().with_reason("cancel waiting semaphore task"));
    assert_eq!(
        waiter.join(),
        Err(VThreadError::Cancelled {
            reason: Some("cancel waiting semaphore task".to_string()),
        })
    );
    wait_until(Duration::from_secs(1), || {
        semaphore.snapshot().waiting.is_empty()
    });
    waiter_shutdown.wait();
    Ok(())
}

#[test]
fn condition_variable_wait_interruptible_exits_when_shutdown_interrupts_waiting_task()
-> VThreadResult<()> {
    let mutex = Arc::new(VThreadMutex::new(false));
    let condition = Arc::new(VThreadConditionVariable::new());
    let waiter_vthread = VThread::new();

    let waiter = waiter_vthread.run({
        let mutex = mutex.clone();
        let condition = condition.clone();
        move || {
            let mut guard = mutex.lock();
            while !*guard {
                guard = condition.wait_interruptible(guard)?;
            }
            Ok::<_, VThreadError>(())
        }
    })?;

    wait_until(Duration::from_secs(1), || {
        condition.snapshot().waiting.len() == 1 && !mutex.snapshot().locked
    });
    let waiter_shutdown = waiter_vthread
        .shutdown(ShutdownRequest::cancel_pending().with_reason("cancel waiting condition task"));
    assert_eq!(
        waiter.join(),
        Err(VThreadError::Cancelled {
            reason: Some("cancel waiting condition task".to_string()),
        })
    );
    wait_until(Duration::from_secs(1), || {
        condition.snapshot().waiting.is_empty()
    });
    assert!(
        mutex.try_lock().is_some(),
        "condition wait interruption should leave the mutex unlocked"
    );
    waiter_shutdown.wait();
    Ok(())
}

#[test]
fn condition_variable_wait_interruptible_exits_when_shutdown_interrupts_mutex_reacquire()
-> VThreadResult<()> {
    let mutex = Arc::new(VThreadMutex::new(false));
    let condition = Arc::new(VThreadConditionVariable::new());
    let waiter_vthread = VThread::new();

    let waiter = waiter_vthread.run({
        let mutex = mutex.clone();
        let condition = condition.clone();
        move || {
            let mut guard = mutex.lock();
            while !*guard {
                guard = condition.wait_interruptible(guard)?;
            }
            Ok::<_, VThreadError>(())
        }
    })?;

    wait_until(Duration::from_secs(1), || {
        condition.snapshot().waiting.len() == 1 && !mutex.snapshot().locked
    });

    let held_guard = {
        let mut guard = mutex.lock();
        *guard = true;
        condition.notify_one();
        guard
    };

    wait_until(Duration::from_secs(1), || {
        condition.snapshot().waiting.is_empty() && mutex.snapshot().waiting.len() == 1
    });

    let waiter_shutdown = waiter_vthread.shutdown(
        ShutdownRequest::cancel_pending().with_reason("cancel condition mutex reacquire"),
    );
    assert_eq!(
        waiter.join(),
        Err(VThreadError::Cancelled {
            reason: Some("cancel condition mutex reacquire".to_string()),
        })
    );
    wait_until(Duration::from_secs(1), || {
        mutex.snapshot().waiting.is_empty()
    });
    drop(held_guard);
    waiter_shutdown.wait();
    Ok(())
}

#[test]
fn host_wait_releases_when_explicitly_notified() -> VThreadResult<()> {
    let waiter_vthread = VThread::with_name(Some("host-wait-release".to_string()));
    let wait_resource = HostWaitResource::with_vthread_owner(
        HostWaitSite::new(HostWaitKind::HostIo, "uv.poll")
            .with_native_safe(true)
            .with_interruptible(true),
        &waiter_vthread,
    );

    let waiter = waiter_vthread.run({
        let wait_resource = wait_resource.clone();
        move || {
            wait_resource.wait()?;
            Ok::<_, VThreadError>(())
        }
    })?;

    wait_until(Duration::from_secs(1), || {
        wait_resource.snapshot().waiting.len() == 1
    });
    assert!(
        wait_resource.notify_one(),
        "host wait should wake the oldest waiter"
    );
    waiter.join()?;
    wait_until(Duration::from_secs(1), || {
        wait_resource.snapshot().waiting.is_empty()
    });
    drain_shutdown(&waiter_vthread);
    Ok(())
}

#[test]
fn host_wait_interruptible_exits_when_shutdown_interrupts_waiting_task() -> VThreadResult<()> {
    let waiter_vthread = VThread::with_name(Some("host-wait-interrupt".to_string()));
    let wait_resource = HostWaitResource::with_vthread_owner(
        HostWaitSite::new(HostWaitKind::HostIo, "uv.poll")
            .with_native_safe(true)
            .with_interruptible(true),
        &waiter_vthread,
    );

    let waiter = waiter_vthread.run({
        let wait_resource = wait_resource.clone();
        move || {
            wait_resource.wait()?;
            Ok::<_, VThreadError>(())
        }
    })?;

    wait_until(Duration::from_secs(1), || {
        wait_resource.snapshot().waiting.len() == 1
    });
    let waiter_shutdown = waiter_vthread
        .shutdown(ShutdownRequest::cancel_pending().with_reason("cancel waiting host io"));
    assert_eq!(
        waiter.join(),
        Err(VThreadError::Cancelled {
            reason: Some("cancel waiting host io".to_string()),
        })
    );
    wait_until(Duration::from_secs(1), || {
        wait_resource.snapshot().waiting.is_empty()
    });
    waiter_shutdown.wait();
    Ok(())
}
