use std::env;
use std::process::ExitCode;

use ts4::runtime::gc::aot_stack_map_registry::{
    AotImageEmitter, AotImageRegistry, EmittedAotImage, FunctionSpec, ImageSpec, Result, RootSpec,
    STACK_MAP_ROOT_FLAG_CALLEE_SAVED, SafepointSpec, StackMapError, StackMapLocationKind,
    StackMapRootKind,
};

fn register_root(reg: u16, root_kind: StackMapRootKind, flags: u32) -> RootSpec {
    RootSpec {
        location_kind: StackMapLocationKind::Register,
        root_kind,
        register_id: reg,
        offset_or_index: 0,
        flags,
    }
}

fn cfa_root(offset: i32, root_kind: StackMapRootKind, flags: u32) -> RootSpec {
    RootSpec {
        location_kind: StackMapLocationKind::CfaOffset,
        root_kind,
        register_id: 0,
        offset_or_index: offset,
        flags,
    }
}

fn make_proto_image(index: usize) -> ImageSpec {
    let base_pc = 0x800000usize + index * 0x1000;
    let base_function_id = 20000 + u32::try_from(index).unwrap() * 10;
    let base_safepoint_id = 90000 + u32::try_from(index).unwrap() * 100;
    ImageSpec {
        image_id: 5000 + u64::try_from(index).unwrap(),
        code_base: base_pc,
        functions: vec![
            FunctionSpec {
                function_id: base_function_id,
                begin_offset: 0,
                end_offset: 128,
                unwind_record_id: 7000 + u32::try_from(index).unwrap() * 10,
                safepoints: vec![
                    SafepointSpec {
                        safepoint_id: base_safepoint_id,
                        frame_size: 80,
                        code_offset: 16,
                        roots: vec![
                            cfa_root(-8, StackMapRootKind::TaggedValue, 0),
                            register_root(
                                1,
                                StackMapRootKind::HeapObject,
                                STACK_MAP_ROOT_FLAG_CALLEE_SAVED,
                            ),
                        ],
                    },
                    SafepointSpec {
                        safepoint_id: base_safepoint_id + 1,
                        frame_size: 80,
                        code_offset: 64,
                        roots: vec![cfa_root(-24, StackMapRootKind::EnvironmentObject, 0)],
                    },
                ],
            },
            FunctionSpec {
                function_id: base_function_id + 1,
                begin_offset: 160,
                end_offset: 256,
                unwind_record_id: 7001 + u32::try_from(index).unwrap() * 10,
                safepoints: vec![SafepointSpec {
                    safepoint_id: base_safepoint_id + 2,
                    frame_size: 96,
                    code_offset: 192,
                    roots: vec![
                        register_root(2, StackMapRootKind::TaggedValue, 0),
                        cfa_root(-40, StackMapRootKind::FrameHandleValue, 0),
                    ],
                }],
            },
        ],
    }
}

#[derive(Default)]
struct Metrics {
    images_published: usize,
    emitted_bytes: usize,
    exact_hits: usize,
    retirements: usize,
    blocked_sweeps: usize,
    reclaimed_images: usize,
}

fn run_proto(image_count: usize) -> Result<Metrics> {
    const ACTIVE_WINDOW: usize = 5;

    let registry = AotImageRegistry::new();
    let mut active_ids = Vec::new();
    let mut held_reader = None;
    let mut metrics = Metrics::default();

    for index in 0..image_count {
        let spec = make_proto_image(index);
        let emitted: EmittedAotImage = AotImageEmitter::emit(&spec)?;
        metrics.emitted_bytes += emitted.bytes().len();
        let image = registry.publish_emitted(&emitted)?;
        active_ids.push(image.image_id());
        metrics.images_published += 1;

        {
            let _reader = registry.acquire_read();
            for function in &spec.functions {
                for safepoint in &function.safepoints {
                    let result = registry.lookup(spec.code_base + safepoint.code_offset as usize);
                    if !result.is_hit()
                        || result.safepoint().unwrap().safepoint_id != safepoint.safepoint_id
                    {
                        return Err(StackMapError::new(
                            "prototype lookup failed to resolve a published safepoint",
                        ));
                    }
                    metrics.exact_hits += 1;
                }
            }
        }

        if index % 4 == 0 && held_reader.is_none() {
            held_reader = Some(registry.acquire_read());
        }

        if active_ids.len() > ACTIVE_WINDOW {
            let retired_id = active_ids.remove(0);
            registry.retire(retired_id)?;
            metrics.retirements += 1;

            let reclaimed_now = registry.sweep_retired();
            metrics.reclaimed_images += reclaimed_now;
            if reclaimed_now == 0 {
                metrics.blocked_sweeps += 1;
            }

            if index % 7 == 0 {
                held_reader.take();
                metrics.reclaimed_images += registry.sweep_retired();
            }
        }
    }

    held_reader.take();
    while let Some(image_id) = active_ids.pop() {
        registry.retire(image_id)?;
        metrics.retirements += 1;
    }
    metrics.reclaimed_images += registry.sweep_retired();
    if registry.active_count() != 0 || registry.retired_count() != 0 {
        return Err(StackMapError::new(
            "prototype run left registry images unreclaimed",
        ));
    }
    Ok(metrics)
}

struct Options {
    images: usize,
}

fn parse_options() -> Result<Options> {
    let mut options = Options { images: 24 };
    for arg in env::args().skip(1) {
        if let Some(value) = arg.strip_prefix("--images=") {
            let parsed: usize = value
                .parse()
                .map_err(|_| StackMapError::new("invalid --images value"))?;
            if parsed == 0 {
                return Err(StackMapError::new("invalid --images value"));
            }
            options.images = parsed;
            continue;
        }
        return Err(StackMapError::new(format!("unknown argument: {arg}")));
    }
    Ok(options)
}

fn try_main() -> Result<()> {
    let options = parse_options()?;
    let metrics = run_proto(options.images)?;

    println!(
        "PROTO images={} emitted_bytes={} exact_hits={} retirements={} blocked_sweeps={} reclaimed={}",
        metrics.images_published,
        metrics.emitted_bytes,
        metrics.exact_hits,
        metrics.retirements,
        metrics.blocked_sweeps,
        metrics.reclaimed_images
    );
    println!("stack-map registry prototype passed");
    Ok(())
}

fn main() -> ExitCode {
    match try_main() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("ERROR: {error}");
            ExitCode::from(1)
        }
    }
}
