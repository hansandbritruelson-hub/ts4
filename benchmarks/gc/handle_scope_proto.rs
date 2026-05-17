use ts4::runtime::gc::handle_scope::{
    HandleScopeFlags, NativeFrameKind, RuntimeThreadRegistry, ScopedNativeCall,
    invoke_foreign_callback, invoke_no_safepoint_runtime_helper, invoke_runtime_helper,
    make_heap_ref, make_smi,
};

#[derive(Default)]
struct StressMetrics {
    scopes_entered: usize,
    locals_allocated: usize,
    promotions: usize,
    persistent_handles: usize,
    pins: usize,
    scans: usize,
    detachments: usize,
    peak_root_count: usize,
    peak_segments: usize,
    raw_borrows: usize,
}

struct Options {
    run_stress: bool,
    stress_iterations: usize,
}

fn parse_options() -> Result<Options, String> {
    let mut options = Options {
        run_stress: true,
        stress_iterations: 40,
    };
    for arg in std::env::args().skip(1) {
        if arg == "--smoke-only" {
            options.run_stress = false;
            continue;
        }
        if let Some(value) = arg.strip_prefix("--stress-iterations=") {
            options.stress_iterations = value
                .parse::<usize>()
                .map_err(|_| "invalid --stress-iterations value".to_string())?;
            if options.stress_iterations == 0 {
                return Err("invalid --stress-iterations value".into());
            }
            continue;
        }
        return Err(format!("unknown argument: {arg}"));
    }
    Ok(options)
}

fn run_smoke() -> Result<(), String> {
    let mut registry = RuntimeThreadRegistry::default();
    let thread = registry.attach_managed("main", 1, 4);

    let persistent = invoke_runtime_helper(&thread, 1001, |frame| {
        let local = frame.create_local(make_heap_ref(10))?;
        frame.create_local(make_smi(11))?;
        let mut raw = frame.borrow_raw_heap_ref(local.read(), "smoke-local")?;
        let observed = invoke_no_safepoint_runtime_helper(&thread, 1002, |_| raw.read())?;
        if observed != make_heap_ref(10) {
            return Err("no-safepoint helper should observe the borrowed ref".into());
        }
        raw.release();
        let persistent = frame.promote_to_persistent(local, Default::default())?;
        frame.transition_to_native_safe()?;
        let during = registry.scan_all_threads();
        if during.roots.len() != 2 {
            return Err("smoke run should observe local and persistent roots".into());
        }
        Ok(persistent)
    })?;

    let after = registry.scan_all_threads();
    if after.roots.len() != 1 {
        return Err("scope exit should leave only the persistent root".into());
    }
    thread.borrow_mut().persistent_handles.destroy(persistent)?;
    if !registry.scan_all_threads().roots.is_empty() {
        return Err("smoke run should clean up all roots".into());
    }
    Ok(())
}

fn run_stress(iterations: usize) -> Result<StressMetrics, String> {
    let mut registry = RuntimeThreadRegistry::default();
    let main_thread = registry.attach_managed("main", 1, 4);
    let mut retained = Vec::new();
    let mut metrics = StressMetrics::default();

    for index in 0..iterations {
        invoke_runtime_helper(&main_thread, 700 + index as u32, |outer| {
            metrics.scopes_entered += 1;
            let outer_local = outer.create_local(make_heap_ref(1000 + index as u64))?;
            metrics.locals_allocated += 1;
            outer.create_local(make_smi(index as i64))?;
            metrics.locals_allocated += 1;

            if index % 4 == 0 {
                let mut raw = outer.borrow_raw_heap_ref(outer_local.read(), "stress-outer")?;
                metrics.raw_borrows += 1;
                let observed =
                    invoke_no_safepoint_runtime_helper(&main_thread, 750 + index as u32, |_| {
                        raw.read()
                    })?;
                if observed != outer_local.read() {
                    return Err(
                        "no-safepoint stress helper should preserve the borrowed raw ref".into(),
                    );
                }
                raw.release();
            }

            if index % 2 == 0 {
                let mut inner = ScopedNativeCall::new(
                    main_thread.clone(),
                    NativeFrameKind::RuntimeHelper,
                    800 + index as u32,
                    HandleScopeFlags::NONE,
                )?;
                metrics.scopes_entered += 1;
                let inner_local = inner.create_local(make_heap_ref(2000 + index as u64))?;
                metrics.locals_allocated += 1;
                if index % 4 == 0 {
                    inner.promote_to_parent(inner_local)?;
                    metrics.promotions += 1;
                }
            }

            if index % 3 == 0 {
                retained.push(outer.promote_to_persistent(outer_local, Default::default())?);
                metrics.persistent_handles += 1;
                if index % 6 == 0 {
                    let pin_cookie = main_thread
                        .borrow_mut()
                        .persistent_handles
                        .acquire_pin(*retained.last().unwrap())?;
                    metrics.pins += 1;
                    main_thread
                        .borrow_mut()
                        .persistent_handles
                        .release_pin(*retained.last().unwrap(), pin_cookie)?;
                }
            }

            if retained.len() > 4 {
                let handle = retained.remove(0);
                main_thread
                    .borrow_mut()
                    .persistent_handles
                    .destroy(handle)?;
            }

            Ok(())
        })?;

        if index % 5 == 0 {
            let external = registry.attach_external(format!("foreign-{index}"), 2, 2);
            invoke_foreign_callback(&external, 900 + index as u32, |callback| {
                let local = callback.create_local(make_heap_ref(3000 + index as u64))?;
                metrics.locals_allocated += 1;
                let persistent = callback.promote_to_persistent(local, Default::default())?;
                metrics.persistent_handles += 1;
                external
                    .borrow_mut()
                    .persistent_handles
                    .destroy(persistent)?;
                Ok(())
            })?;
            registry.detach_external(&external)?;
            metrics.detachments += 1;
        }

        let summary = registry.scan_all_threads();
        metrics.scans += 1;
        metrics.peak_root_count = metrics.peak_root_count.max(summary.roots.len());
        metrics.peak_segments = metrics
            .peak_segments
            .max(main_thread.borrow().arena.segment_count());
    }

    for handle in retained {
        main_thread
            .borrow_mut()
            .persistent_handles
            .destroy(handle)?;
    }

    let final_summary = registry.scan_all_threads();
    if !final_summary.roots.is_empty() {
        return Err("stress run should end with no lingering local or persistent roots".into());
    }
    if main_thread
        .borrow()
        .raw_reference_metrics
        .safepoint_failures
        != 0
    {
        return Err("stress run should not leave raw refs across safepoints".into());
    }
    Ok(metrics)
}

fn main() {
    match parse_options().and_then(|options| {
        run_smoke()?;
        println!("SMOKE passed");
        if options.run_stress {
            let metrics = run_stress(options.stress_iterations)?;
            println!(
                "STRESS iterations={} scopes={} locals={} promotions={} persistent={} pins={} scans={} detachments={} raw_borrows={} peak_roots={} peak_segments={}",
                options.stress_iterations,
                metrics.scopes_entered,
                metrics.locals_allocated,
                metrics.promotions,
                metrics.persistent_handles,
                metrics.pins,
                metrics.scans,
                metrics.detachments,
                metrics.raw_borrows,
                metrics.peak_root_count,
                metrics.peak_segments
            );
        }
        println!("handle-scope runtime harness passed");
        Ok(())
    }) {
        Ok(()) => {}
        Err(error) => {
            eprintln!("ERROR: {error}");
            std::process::exit(1);
        }
    }
}
