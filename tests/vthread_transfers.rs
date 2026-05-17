use ts4::runtime::vthread::{
    ShutdownRequest, VThread, VThreadError, VThreadImmutable, VThreadMailbox, VThreadOwned,
    VThreadOwnedState, VThreadOwnedTransfer, VThreadResult, VThreadShared, VThreadSharedReadWrite,
    VThreadTransferError,
};

fn shutdown(vthread: &VThread) {
    let shutdown = vthread.shutdown(ShutdownRequest::drain());
    shutdown.wait();
}

#[test]
fn mailbox_immutable_copy_captures_a_snapshot_without_sharing_mutation() -> VThreadResult<()> {
    let receiver = VThread::new();
    let mailbox: VThreadMailbox<VThreadImmutable<Vec<usize>>> =
        VThreadMailbox::new(receiver.clone());
    let mut source = vec![1usize, 2, 3];

    mailbox.send_immutable_copy(&source)?;
    source.push(4);

    let received = mailbox.receive()?.join()?;
    assert_eq!(received.as_ref(), &[1, 2, 3]);
    assert_eq!(source, vec![1, 2, 3, 4]);

    shutdown(&receiver);
    Ok(())
}

#[test]
fn ownership_transfer_detaches_sender_aliases_and_reattaches_on_receive() -> VThreadResult<()> {
    let receiver = VThread::new();
    let mailbox: VThreadMailbox<VThreadOwnedTransfer<Vec<usize>>> =
        VThreadMailbox::new(receiver.clone());
    let owned = VThreadOwned::new(vec![1usize, 2, 3]);
    let alias = owned.clone();

    owned.with_mut(|values| values.push(4))?;
    let transfer = alias.detach_for_transfer()?;

    assert_eq!(owned.state(), VThreadOwnedState::Detached);
    assert_eq!(alias.state(), VThreadOwnedState::Detached);
    assert_eq!(
        owned.with(|values| values.len()),
        Err(VThreadTransferError::Detached)
    );
    assert_eq!(
        alias.with_mut(|values| values.push(9)),
        Err(VThreadTransferError::Detached)
    );

    mailbox.send(transfer)?;
    let received = mailbox.receive_map(|transfer| {
        let owned = transfer.into_owned();
        owned.with_mut(|values| values.push(5))?;
        let snapshot = owned.with(|values| values.clone())?;
        Ok(snapshot)
    })?;

    assert_eq!(received.join()?, vec![1, 2, 3, 4, 5]);

    shutdown(&receiver);
    Ok(())
}

#[test]
fn shared_mutex_handle_keeps_updates_visible_across_mailbox_delivery() -> VThreadResult<()> {
    let receiver = VThread::new();
    let mailbox: VThreadMailbox<VThreadShared<Vec<usize>>> = VThreadMailbox::new(receiver.clone());
    let shared = VThreadShared::new(Vec::<usize>::new());

    {
        let mut values = shared.lock();
        values.push(1);
    }

    mailbox.send(shared.clone())?;
    let received = mailbox.receive_map(|shared_handle| {
        {
            let mut values = shared_handle.lock();
            values.push(2);
        }
        Ok::<_, VThreadError>(shared_handle.snapshot().telemetry.acquisitions)
    })?;

    assert_eq!(received.join()?, 2);
    let snapshot = shared.snapshot();
    assert_eq!(snapshot.telemetry.acquisitions, 2);
    assert_eq!(&*shared.lock(), &vec![1, 2]);

    shutdown(&receiver);
    Ok(())
}

#[test]
fn shared_rwlock_handle_supports_cross_vthread_write_then_read() -> VThreadResult<()> {
    let receiver = VThread::new();
    let mailbox: VThreadMailbox<VThreadSharedReadWrite<Vec<usize>>> =
        VThreadMailbox::new(receiver.clone());
    let shared = VThreadSharedReadWrite::new(vec![1usize]);

    mailbox.send(shared.clone())?;
    let received = mailbox.receive_map(|shared_handle| {
        {
            let mut values = shared_handle.write();
            values.push(2);
        }
        let snapshot = {
            let values = shared_handle.read();
            values.clone()
        };
        Ok::<_, VThreadError>(snapshot)
    })?;

    assert_eq!(received.join()?, vec![1, 2]);
    let snapshot = shared.snapshot();
    assert_eq!(snapshot.telemetry.write_acquisitions, 1);
    assert_eq!(snapshot.telemetry.read_acquisitions, 1);
    assert_eq!(&*shared.read(), &vec![1, 2]);

    shutdown(&receiver);
    Ok(())
}
