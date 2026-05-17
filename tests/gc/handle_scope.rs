use std::rc::Rc;

use ts4::runtime::gc::handle_scope::{
    HandleScopeFlags, NULL_VALUE, NativeFrameKind, PersistentHandleFlags, RootSource,
    RuntimeThreadRegistry, ScanSummary, ScopedNativeCall, THREAD_FLAG_NATIVE_SAFE,
    invoke_foreign_callback, invoke_no_safepoint_runtime_helper, invoke_runtime_helper,
    make_heap_ref, make_smi,
};

fn count_roots(summary: &ScanSummary, value: u64) -> usize {
    summary
        .roots
        .iter()
        .filter(|root| root.value == value)
        .count()
}

fn count_roots_from_source(summary: &ScanSummary, source: RootSource) -> usize {
    summary
        .roots
        .iter()
        .filter(|root| root.source == source)
        .count()
}

fn expect_error<T: std::fmt::Debug>(result: Result<T, String>, needle: &str) {
    let error = result.expect_err("expected an error");
    assert!(
        error.contains(needle),
        "expected error containing {needle:?}, got {error:?}"
    );
}

#[test]
fn scope_rewind_discards_inner_handles_and_reuses_segments() -> Result<(), String> {
    let mut registry = RuntimeThreadRegistry::default();
    let thread = registry.attach_managed("main", 1, 4);
    assert_eq!(thread.borrow().arena.segment_count(), 1);

    {
        let mut outer = ScopedNativeCall::new(
            thread.clone(),
            NativeFrameKind::RuntimeHelper,
            101,
            HandleScopeFlags::NONE,
        )?;
        outer.create_local(make_heap_ref(10))?;
        outer.create_local(make_heap_ref(11))?;
        outer.create_local(make_smi(7))?;

        {
            let mut inner = ScopedNativeCall::new(
                thread.clone(),
                NativeFrameKind::RuntimeHelper,
                102,
                HandleScopeFlags::NONE,
            )?;
            inner.create_local(make_heap_ref(20))?;
            inner.create_local(make_heap_ref(21))?;
            inner.create_local(make_heap_ref(22))?;
            inner.create_local(make_heap_ref(23))?;

            let during = registry.scan_all_threads();
            assert_eq!(count_roots(&during, make_heap_ref(10)), 1);
            assert_eq!(count_roots(&during, make_heap_ref(23)), 1);
            assert!(thread.borrow().arena.segment_count() >= 2);
        }

        let after_inner = registry.scan_all_threads();
        assert_eq!(count_roots(&after_inner, make_heap_ref(20)), 0);
        assert_eq!(count_roots(&after_inner, make_heap_ref(10)), 1);

        {
            let mut second_inner = ScopedNativeCall::new(
                thread.clone(),
                NativeFrameKind::RuntimeHelper,
                103,
                HandleScopeFlags::NONE,
            )?;
            second_inner.create_local(make_heap_ref(30))?;
            second_inner.create_local(make_heap_ref(31))?;
            second_inner.create_local(make_heap_ref(32))?;
        }

        assert!(thread.borrow().arena_metrics.segment_reuses > 0);
    }

    Ok(())
}

#[test]
fn parent_scope_promotion_survives_child_unwind() -> Result<(), String> {
    let mut registry = RuntimeThreadRegistry::default();
    let thread = registry.attach_managed("main", 1, 4);

    {
        let mut outer = ScopedNativeCall::new(
            thread.clone(),
            NativeFrameKind::RuntimeHelper,
            201,
            HandleScopeFlags::NONE,
        )?;
        outer.create_local(make_heap_ref(40))?;

        {
            let mut inner = ScopedNativeCall::new(
                thread.clone(),
                NativeFrameKind::RuntimeHelper,
                202,
                HandleScopeFlags::NONE,
            )?;
            let child_value = inner.create_local(make_heap_ref(41))?;
            inner.promote_to_parent(child_value)?;

            let during = registry.scan_all_threads();
            assert_eq!(count_roots(&during, make_heap_ref(41)), 2);
        }

        let after = registry.scan_all_threads();
        assert_eq!(count_roots(&after, make_heap_ref(41)), 1);
        assert_eq!(
            count_roots_from_source(&after, RootSource::PromotedHandle),
            1
        );
    }

    Ok(())
}

#[test]
fn persistent_handles_and_weak_handles_scan_correctly() -> Result<(), String> {
    let mut registry = RuntimeThreadRegistry::default();
    let thread = registry.attach_managed("main", 1, 4);

    let (strong, weak, pinned, pin_cookie) = {
        let mut frame = ScopedNativeCall::new(
            thread.clone(),
            NativeFrameKind::RuntimeHelper,
            301,
            HandleScopeFlags::NONE,
        )?;
        let local = frame.create_local(make_heap_ref(60))?;
        let strong = frame.promote_to_persistent(local, PersistentHandleFlags::NONE)?;
        let realm_id = thread.borrow().attached_realm_id;
        let weak = thread.borrow_mut().persistent_handles.create(
            make_heap_ref(61),
            realm_id,
            PersistentHandleFlags::WEAK,
        )?;
        let pinned = thread.borrow_mut().persistent_handles.create(
            make_heap_ref(62),
            realm_id,
            PersistentHandleFlags::NONE,
        )?;
        let pin_cookie = thread.borrow_mut().persistent_handles.acquire_pin(pinned)?;
        (strong, weak, pinned, pin_cookie)
    };

    let summary = registry.scan_all_threads();
    assert_eq!(count_roots(&summary, make_heap_ref(60)), 1);
    assert_eq!(count_roots(&summary, make_heap_ref(61)), 0);
    assert_eq!(count_roots(&summary, make_heap_ref(62)), 1);
    assert_eq!(
        count_roots_from_source(&summary, RootSource::PinnedPersistentHandle),
        1
    );
    assert_eq!(summary.weak_persistent_skipped, 1);

    {
        let mut thread_ref = thread.borrow_mut();
        thread_ref
            .persistent_handles
            .release_pin(pinned, pin_cookie)?;
        thread_ref.persistent_handles.destroy(pinned)?;
        thread_ref.persistent_handles.destroy(weak)?;
        thread_ref.persistent_handles.destroy(strong)?;
    }

    Ok(())
}

#[test]
fn pinning_requires_strong_handle_and_matching_cookie() -> Result<(), String> {
    let mut registry = RuntimeThreadRegistry::default();
    let thread = registry.attach_managed("main", 1, 4);
    let realm_id = thread.borrow().attached_realm_id;
    let weak = thread.borrow_mut().persistent_handles.create(
        make_heap_ref(70),
        realm_id,
        PersistentHandleFlags::WEAK,
    )?;
    expect_error(
        thread.borrow_mut().persistent_handles.acquire_pin(weak),
        "weak persistent handles cannot be pinned",
    );

    let strong = thread.borrow_mut().persistent_handles.create(
        make_heap_ref(71),
        realm_id,
        PersistentHandleFlags::NONE,
    )?;
    let pin_cookie = thread.borrow_mut().persistent_handles.acquire_pin(strong)?;
    expect_error(
        thread
            .borrow_mut()
            .persistent_handles
            .release_pin(strong, pin_cookie + 1),
        "pin cookie does not match",
    );
    {
        let mut thread_ref = thread.borrow_mut();
        thread_ref
            .persistent_handles
            .release_pin(strong, pin_cookie)?;
        thread_ref.persistent_handles.destroy(strong)?;
        thread_ref.persistent_handles.destroy(weak)?;
    }
    Ok(())
}

#[test]
fn external_thread_detach_requires_clean_state() -> Result<(), String> {
    let mut registry = RuntimeThreadRegistry::default();
    let thread = registry.attach_external("foreign-worker", 2, 4);

    {
        let mut callback = ScopedNativeCall::new(
            thread.clone(),
            NativeFrameKind::ForeignCallback,
            401,
            HandleScopeFlags::FOREIGN_ENTRY,
        )?;
        callback.create_local(make_heap_ref(80))?;
        expect_error(
            registry.detach_external(&thread),
            "cannot detach thread with active frame or scope",
        );
    }

    let leaked = {
        let mut callback = ScopedNativeCall::new(
            thread.clone(),
            NativeFrameKind::ForeignCallback,
            402,
            HandleScopeFlags::FOREIGN_ENTRY,
        )?;
        let local = callback.create_local(make_heap_ref(81))?;
        callback.promote_to_persistent(local, PersistentHandleFlags::NONE)?
    };

    expect_error(
        registry.detach_external(&thread),
        "cannot detach thread with persistent handles",
    );
    thread.borrow_mut().persistent_handles.destroy(leaked)?;
    registry.detach_external(&thread)?;
    assert_eq!(registry.attached_count(), 0);
    Ok(())
}

#[test]
fn native_safe_transition_preserves_scannable_roots() -> Result<(), String> {
    let mut registry = RuntimeThreadRegistry::default();
    let thread = registry.attach_managed("main", 1, 4);

    {
        let mut frame = ScopedNativeCall::new(
            thread.clone(),
            NativeFrameKind::RuntimeHelper,
            501,
            HandleScopeFlags::NONE,
        )?;
        let local = frame.create_local(make_heap_ref(90))?;
        let persistent = frame.promote_to_persistent(local, PersistentHandleFlags::NONE)?;

        frame.transition_to_native_safe()?;
        assert_ne!(thread.borrow().state_flags & THREAD_FLAG_NATIVE_SAFE, 0);

        let summary = registry.scan_all_threads();
        assert_eq!(count_roots(&summary, make_heap_ref(90)), 2);

        frame.restore_managed_frame_kind(NativeFrameKind::RuntimeHelper)?;
        thread.borrow_mut().persistent_handles.destroy(persistent)?;
    }

    assert_eq!(thread.borrow().state_flags & THREAD_FLAG_NATIVE_SAFE, 0);
    Ok(())
}

#[test]
fn scanner_ignores_non_heap_values() -> Result<(), String> {
    let mut registry = RuntimeThreadRegistry::default();
    let thread = registry.attach_managed("main", 1, 4);

    {
        let mut frame = ScopedNativeCall::new(
            thread.clone(),
            NativeFrameKind::RuntimeHelper,
            601,
            HandleScopeFlags::NONE,
        )?;
        frame.create_local(make_heap_ref(100))?;
        frame.create_local(0)?;
        frame.create_local(make_smi(11))?;
        frame.create_local(NULL_VALUE)?;
        let realm_id = thread.borrow().attached_realm_id;
        let persistent = thread.borrow_mut().persistent_handles.create(
            make_smi(12),
            realm_id,
            PersistentHandleFlags::NONE,
        )?;
        let summary = registry.scan_all_threads();
        assert_eq!(count_roots(&summary, make_heap_ref(100)), 1);
        assert_eq!(summary.immediate_slots_skipped, 4);
        thread.borrow_mut().persistent_handles.destroy(persistent)?;
    }

    Ok(())
}

#[test]
fn nested_native_safe_restore_tracks_parent_frame() -> Result<(), String> {
    let mut registry = RuntimeThreadRegistry::default();
    let thread = registry.attach_managed("main", 1, 4);

    {
        let mut outer = ScopedNativeCall::new(
            thread.clone(),
            NativeFrameKind::RuntimeHelper,
            701,
            HandleScopeFlags::NONE,
        )?;
        outer.transition_to_native_safe()?;
        assert_ne!(thread.borrow().state_flags & THREAD_FLAG_NATIVE_SAFE, 0);

        {
            let mut inner = ScopedNativeCall::new(
                thread.clone(),
                NativeFrameKind::RuntimeHelper,
                702,
                HandleScopeFlags::NONE,
            )?;
            assert_eq!(thread.borrow().state_flags & THREAD_FLAG_NATIVE_SAFE, 0);
            inner.transition_to_native_safe()?;
            assert_ne!(thread.borrow().state_flags & THREAD_FLAG_NATIVE_SAFE, 0);
        }

        assert_ne!(thread.borrow().state_flags & THREAD_FLAG_NATIVE_SAFE, 0);
        outer.restore_managed_frame_kind(NativeFrameKind::RuntimeHelper)?;
    }

    assert_eq!(thread.borrow().state_flags & THREAD_FLAG_NATIVE_SAFE, 0);
    Ok(())
}

#[test]
fn runtime_helper_adapter_links_and_rewinds_scope() -> Result<(), String> {
    let mut registry = RuntimeThreadRegistry::default();
    let thread = registry.attach_managed("main", 1, 4);

    let result = invoke_runtime_helper(&thread, 801, |frame| {
        assert!(!thread.borrow().native_frames.is_empty());
        assert!(!thread.borrow().scopes.is_empty());
        let local = frame.create_local(make_heap_ref(110))?;
        let during = registry.scan_all_threads();
        assert_eq!(count_roots(&during, make_heap_ref(110)), 1);
        Ok(local.read())
    })?;

    assert_eq!(result, make_heap_ref(110));
    assert!(thread.borrow().native_frames.is_empty());
    assert!(thread.borrow().scopes.is_empty());
    assert!(registry.scan_all_threads().roots.is_empty());
    Ok(())
}

#[test]
fn foreign_callback_adapter_marks_foreign_entry() -> Result<(), String> {
    let mut registry = RuntimeThreadRegistry::default();
    let thread = registry.attach_external("foreign-callback", 2, 4);

    let result = invoke_foreign_callback(&thread, 802, |callback| {
        assert!(!thread.borrow().native_frames.is_empty());
        assert!(!thread.borrow().scopes.is_empty());
        assert!(
            thread
                .borrow()
                .scopes
                .last()
                .unwrap()
                .flags
                .contains(HandleScopeFlags::FOREIGN_ENTRY)
        );
        let local = callback.create_local(make_heap_ref(111))?;
        assert_eq!(
            count_roots(&registry.scan_all_threads(), make_heap_ref(111)),
            1
        );
        Ok(local.read())
    })?;

    assert_eq!(result, make_heap_ref(111));
    assert!(registry.scan_all_threads().roots.is_empty());
    registry.detach_external(&thread)?;
    Ok(())
}

#[test]
fn no_safepoint_helper_allows_raw_heap_borrows() -> Result<(), String> {
    let mut registry = RuntimeThreadRegistry::default();
    let thread = registry.attach_managed("main", 1, 4);

    {
        let mut outer = ScopedNativeCall::new(
            thread.clone(),
            NativeFrameKind::RuntimeHelper,
            901,
            HandleScopeFlags::NONE,
        )?;
        let local = outer.create_local(make_heap_ref(120))?;
        let mut raw = outer.borrow_raw_heap_ref(local.read(), "leaf-arg")?;
        assert!(raw.is_valid());

        let top_before = thread.borrow().native_frames.len();
        let observed = invoke_no_safepoint_runtime_helper(&thread, 902, |helper_thread| {
            assert!(Rc::ptr_eq(helper_thread, &thread));
            assert_eq!(thread.borrow().native_frames.len(), top_before);
            raw.read()
        })?;
        assert_eq!(observed, make_heap_ref(120));
        raw.release();
        assert_eq!(thread.borrow().raw_reference_metrics.safepoint_failures, 0);

        let ignored = outer.borrow_raw_heap_ref(make_smi(7), "smi")?;
        assert!(!ignored.is_valid());
    }

    Ok(())
}

#[test]
fn raw_ref_verifier_blocks_nested_helper_entry() -> Result<(), String> {
    let mut registry = RuntimeThreadRegistry::default();
    let thread = registry.attach_managed("main", 1, 4);

    {
        let mut outer = ScopedNativeCall::new(
            thread.clone(),
            NativeFrameKind::RuntimeHelper,
            1001,
            HandleScopeFlags::NONE,
        )?;
        let local = outer.create_local(make_heap_ref(130))?;
        let mut raw = outer.borrow_raw_heap_ref(local.read(), "outer-local")?;

        expect_error(
            invoke_runtime_helper(&thread, 1002, |inner| {
                Ok(inner.create_local(make_heap_ref(131))?.read())
            }),
            "outer-local",
        );
        assert_eq!(thread.borrow().raw_reference_metrics.safepoint_failures, 1);

        raw.release();
        let result = invoke_runtime_helper(&thread, 1003, |inner| {
            Ok(inner.create_local(make_heap_ref(132))?.read())
        })?;
        assert_eq!(result, make_heap_ref(132));
    }

    Ok(())
}

#[test]
fn raw_ref_verifier_blocks_native_safe_transition() -> Result<(), String> {
    let mut registry = RuntimeThreadRegistry::default();
    let thread = registry.attach_managed("main", 1, 4);

    {
        let mut frame = ScopedNativeCall::new(
            thread.clone(),
            NativeFrameKind::RuntimeHelper,
            1101,
            HandleScopeFlags::NONE,
        )?;
        let mut raw = frame.borrow_raw_heap_ref(make_heap_ref(140), "pending-result")?;
        expect_error(frame.transition_to_native_safe(), "pending-result");
        assert_eq!(thread.borrow().state_flags & THREAD_FLAG_NATIVE_SAFE, 0);

        raw.release();
        frame.transition_to_native_safe()?;
        assert_ne!(thread.borrow().state_flags & THREAD_FLAG_NATIVE_SAFE, 0);
        frame.restore_managed_frame_kind(NativeFrameKind::RuntimeHelper)?;
    }

    Ok(())
}
