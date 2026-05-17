use ts4::compatibility::{CURRENT_IR_COMPATIBILITY_VERSION, CURRENT_METADATA_LAYOUT_VERSION};
use ts4::runtime::gc::aot_stack_map_registry::{
    AotImageBuilder, AotImageEmitter, AotImageRegistry, CodeDebugFrame, CodeDebugLocation,
    CodeDebugRecord, CodeInlineFrame, FunctionSpec, ImageSpec, PublishedAotImage, Result, RootSpec,
    STACK_MAP_ROOT_FLAG_CALLEE_SAVED, STACK_MAP_ROOT_FLAG_DERIVED_POINTER,
    STACK_MAP_ROOT_FLAG_SPILLED_FROM_REGISTER, SafepointSpec, StackMapLocation,
    StackMapLocationKind, StackMapRootKind, UnwindRecord, UnwindRegisterRestore, UnwindValueRule,
    decode_unwind_records,
};

const EMITTED_HEADER_METADATA_LAYOUT_VERSION_OFFSET: usize = 8;
const EMITTED_HEADER_IR_COMPATIBILITY_VERSION_OFFSET: usize = 12;
const EMITTED_HEADER_ROOT_COUNT_OFFSET: usize = 48;
const EMITTED_HEADER_SAFEPOINTS_OFFSET_FIELD: usize = 56;
const EMITTED_HEADER_ROOTS_OFFSET_FIELD: usize = 60;
const EMITTED_SAFEPOINT_FIRST_ROOT_OFFSET: usize = 16;
const EMITTED_ROOT_FLAGS_OFFSET: usize = 8;
const EMITTED_ROOT_SIZE: usize = 12;
const EMITTED_DEBUG_TRAILER_HEADER_SIZE: usize = 16;
const EMITTED_DEBUG_RECORD_SIZE: usize = 36;
const EMITTED_DEBUG_RECORD_LOCATION_COUNT_OFFSET: usize = 16;

fn expect_err_contains<T>(result: Result<T>, expected_substring: &str) {
    match result {
        Ok(_) => panic!("expected an error containing '{expected_substring}'"),
        Err(error) => assert!(
            error.to_string().contains(expected_substring),
            "expected error containing '{expected_substring}', got '{error}'"
        ),
    }
}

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

fn read_u32_le(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(
        bytes[offset..offset + 4]
            .try_into()
            .expect("test reads in bounds"),
    )
}

fn write_u32_le(bytes: &mut [u8], offset: usize, value: u32) {
    bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

fn expect_roots_equal(left: &StackMapLocation, right: &StackMapLocation) {
    assert_eq!(left.location_kind, right.location_kind);
    assert_eq!(left.root_kind, right.root_kind);
    assert_eq!(left.register_id, right.register_id);
    assert_eq!(left.offset_or_index, right.offset_or_index);
    assert_eq!(left.flags, right.flags);
}

fn expect_images_equal(left: &PublishedAotImage, right: &PublishedAotImage) {
    assert_eq!(left.image_id, right.image_id);
    assert_eq!(left.abi_version, right.abi_version);
    assert_eq!(left.metadata_layout_version, right.metadata_layout_version);
    assert_eq!(
        left.ir_compatibility_version,
        right.ir_compatibility_version
    );
    assert_eq!(left.code_base, right.code_base);
    assert_eq!(left.code_limit, right.code_limit);
    assert_eq!(left.code_ranges.len(), right.code_ranges.len());
    assert_eq!(left.safepoints.len(), right.safepoints.len());
    assert_eq!(left.debug_records, right.debug_records);
    assert_eq!(
        decode_unwind_records(left.unwind_image.as_deref()).unwrap(),
        decode_unwind_records(right.unwind_image.as_deref()).unwrap()
    );

    for (lhs, rhs) in left.code_ranges.iter().zip(&right.code_ranges) {
        assert_eq!(lhs.function_id, rhs.function_id);
        assert_eq!(lhs.begin_offset, rhs.begin_offset);
        assert_eq!(lhs.end_offset, rhs.end_offset);
        assert_eq!(lhs.unwind_record_id, rhs.unwind_record_id);
        assert_eq!(lhs.first_safepoint_index, rhs.first_safepoint_index);
        assert_eq!(lhs.safepoint_count, rhs.safepoint_count);
    }

    for (lhs, rhs) in left.safepoints.iter().zip(&right.safepoints) {
        assert_eq!(lhs.safepoint_id, rhs.safepoint_id);
        assert_eq!(lhs.frame_size, rhs.frame_size);
        assert_eq!(lhs.code_offset, rhs.code_offset);
        assert_eq!(lhs.root_count, rhs.root_count);
        assert_eq!(lhs.callee_saved_root_mask, rhs.callee_saved_root_mask);
        for (left_root, right_root) in lhs.roots.iter().zip(&rhs.roots) {
            expect_roots_equal(left_root, right_root);
        }
    }
}

fn make_sample_image(image_id: u64, base_pc: usize) -> ImageSpec {
    ImageSpec {
        image_id,
        code_base: base_pc,
        functions: vec![
            FunctionSpec {
                function_id: 2002,
                begin_offset: 96,
                end_offset: 176,
                unwind_record_id: 9202,
                safepoints: vec![
                    SafepointSpec {
                        safepoint_id: 22,
                        frame_size: 80,
                        code_offset: 120,
                        roots: vec![
                            register_root(
                                3,
                                StackMapRootKind::EnvironmentObject,
                                STACK_MAP_ROOT_FLAG_CALLEE_SAVED,
                            ),
                            cfa_root(
                                -24,
                                StackMapRootKind::TaggedValue,
                                STACK_MAP_ROOT_FLAG_SPILLED_FROM_REGISTER,
                            ),
                        ],
                    },
                    SafepointSpec {
                        safepoint_id: 23,
                        frame_size: 80,
                        code_offset: 152,
                        roots: vec![cfa_root(-16, StackMapRootKind::HeapObject, 0)],
                    },
                ],
            },
            FunctionSpec {
                function_id: 2001,
                begin_offset: 0,
                end_offset: 64,
                unwind_record_id: 9201,
                safepoints: vec![
                    SafepointSpec {
                        safepoint_id: 11,
                        frame_size: 64,
                        code_offset: 40,
                        roots: vec![
                            cfa_root(-8, StackMapRootKind::TaggedValue, 0),
                            cfa_root(-8, StackMapRootKind::TaggedValue, 0),
                            register_root(
                                1,
                                StackMapRootKind::HeapObject,
                                STACK_MAP_ROOT_FLAG_CALLEE_SAVED,
                            ),
                        ],
                    },
                    SafepointSpec {
                        safepoint_id: 10,
                        frame_size: 64,
                        code_offset: 8,
                        roots: vec![
                            cfa_root(-32, StackMapRootKind::FrameHandleValue, 0),
                            register_root(2, StackMapRootKind::TaggedValue, 0),
                        ],
                    },
                ],
            },
        ],
    }
}

fn sample_debug_records() -> Vec<CodeDebugRecord> {
    vec![
        CodeDebugRecord {
            debug_record_id: 12001,
            function_id: 2001,
            function_name: "main_entry".to_string(),
            source_name: "tests/sample_aot.ts".to_string(),
            owner_script_id: Some(7),
            locations: vec![
                CodeDebugLocation::new(0, 10, 1),
                CodeDebugLocation::new(8, 41, 7)
                    .with_frame(
                        CodeDebugFrame::new("inlined_worker", "tests/inlined_worker.ts")
                            .with_function_id(3001)
                            .with_debug_record_id(13001)
                            .with_owner_script_id(Some(17)),
                    )
                    .with_inline_frame(CodeInlineFrame::new(
                        CodeDebugFrame::new("main_entry", "tests/sample_aot.ts")
                            .with_function_id(2001)
                            .with_debug_record_id(12001)
                            .with_owner_script_id(Some(7)),
                        11,
                        3,
                    )),
                CodeDebugLocation::new(40, 12, 5),
            ],
        },
        CodeDebugRecord {
            debug_record_id: 12002,
            function_id: 2002,
            function_name: "worker_entry".to_string(),
            source_name: "tests/sample_aot.ts".to_string(),
            owner_script_id: Some(8),
            locations: vec![
                CodeDebugLocation::new(96, 20, 1),
                CodeDebugLocation::new(120, 21, 7),
                CodeDebugLocation::new(152, 22, 9),
            ],
        },
    ]
}

fn sample_unwind_records() -> Vec<UnwindRecord> {
    vec![
        UnwindRecord {
            unwind_record_id: 9201,
            cfa_base_register: 5,
            cfa_offset: 16,
            return_address: UnwindValueRule::cfa_offset(-8),
            restored_registers: vec![UnwindRegisterRestore {
                register_id: 5,
                rule: UnwindValueRule::cfa_offset(-16),
            }],
        },
        UnwindRecord {
            unwind_record_id: 9202,
            cfa_base_register: 5,
            cfa_offset: 24,
            return_address: UnwindValueRule::register(7),
            restored_registers: vec![
                UnwindRegisterRestore {
                    register_id: 5,
                    rule: UnwindValueRule::cfa_offset(-24),
                },
                UnwindRegisterRestore {
                    register_id: 7,
                    rule: UnwindValueRule::cfa_offset(-8),
                },
            ],
        },
    ]
}

#[test]
fn normalization_sorts_ranges_and_roots() {
    let image = AotImageBuilder::normalize(&make_sample_image(1, 0x1000)).unwrap();
    let published = image.image();

    assert_eq!(published.code_ranges.len(), 2);
    assert_eq!(published.code_ranges[0].function_id, 2001);
    assert_eq!(published.code_ranges[1].function_id, 2002);
    assert_eq!(published.safepoints[0].code_offset, 8);
    assert_eq!(published.safepoints[1].code_offset, 40);
    assert_eq!(published.safepoints[1].root_count, 2);
    assert_ne!(
        published.safepoints[1].callee_saved_root_mask & (1u16 << 1),
        0,
    );
    assert_eq!(
        published.metadata_layout_version,
        CURRENT_METADATA_LAYOUT_VERSION
    );
    assert_eq!(
        published.ir_compatibility_version,
        CURRENT_IR_COMPATIBILITY_VERSION
    );
}

#[test]
fn emitted_round_trip_preserves_normalized_tables() {
    let spec = make_sample_image(2, 0x2000);
    let normalized = AotImageBuilder::normalize(&spec).unwrap();
    let emitted = AotImageEmitter::emit(&spec).unwrap();
    let decoded = AotImageBuilder::decode(&emitted).unwrap();

    expect_images_equal(normalized.image(), decoded.image());
}

#[test]
fn normalize_rejects_derived_pointers() {
    let mut spec = make_sample_image(3, 0x3000);
    spec.functions[0].safepoints[0].roots.push(cfa_root(
        -40,
        StackMapRootKind::HeapObject,
        STACK_MAP_ROOT_FLAG_DERIVED_POINTER,
    ));
    expect_err_contains(
        AotImageBuilder::normalize(&spec),
        "derived pointers may not survive a safepoint",
    );
}

#[test]
fn normalize_rejects_conflicting_root_interpretations() {
    let mut spec = make_sample_image(4, 0x4000);
    spec.functions[1].safepoints[1].roots = vec![
        cfa_root(-8, StackMapRootKind::TaggedValue, 0),
        cfa_root(-8, StackMapRootKind::EnvironmentObject, 0),
    ];
    expect_err_contains(
        AotImageBuilder::normalize(&spec),
        "conflicting root interpretations",
    );
}

#[test]
fn decode_rejects_bad_magic() {
    let emitted = AotImageEmitter::emit(&make_sample_image(5, 0x5000)).unwrap();
    let mut bytes = emitted.bytes().to_vec();
    bytes[0] = 0;
    expect_err_contains(
        AotImageBuilder::decode_bytes(&bytes),
        "magic does not match",
    );
}

#[test]
fn decode_rejects_mismatched_metadata_layout_version() {
    let emitted = AotImageEmitter::emit(&make_sample_image(5, 0x5000)).unwrap();
    let mut bytes = emitted.bytes().to_vec();
    write_u32_le(
        &mut bytes,
        EMITTED_HEADER_METADATA_LAYOUT_VERSION_OFFSET,
        CURRENT_METADATA_LAYOUT_VERSION + 1,
    );
    expect_err_contains(
        AotImageBuilder::decode_bytes(&bytes),
        "metadata layout version",
    );
}

#[test]
fn decode_rejects_mismatched_ir_compatibility_version() {
    let emitted = AotImageEmitter::emit(&make_sample_image(6, 0x6000)).unwrap();
    let mut bytes = emitted.bytes().to_vec();
    write_u32_le(
        &mut bytes,
        EMITTED_HEADER_IR_COMPATIBILITY_VERSION_OFFSET,
        CURRENT_IR_COMPATIBILITY_VERSION + 1,
    );
    expect_err_contains(
        AotImageBuilder::decode_bytes(&bytes),
        "IR compatibility version",
    );
}

#[test]
fn decode_rejects_truncated_image() {
    let emitted = AotImageEmitter::emit(&make_sample_image(7, 0x7000)).unwrap();
    let mut bytes = emitted.bytes().to_vec();
    bytes.pop();
    expect_err_contains(
        AotImageBuilder::decode_bytes(&bytes),
        "size does not match section counts",
    );
}

#[test]
fn decode_rejects_out_of_bounds_root_span() {
    let emitted = AotImageEmitter::emit(&make_sample_image(8, 0x8000)).unwrap();
    let mut bytes = emitted.bytes().to_vec();
    let safepoints_offset = read_u32_le(&bytes, EMITTED_HEADER_SAFEPOINTS_OFFSET_FIELD);
    let root_count = read_u32_le(&bytes, EMITTED_HEADER_ROOT_COUNT_OFFSET);
    write_u32_le(
        &mut bytes,
        safepoints_offset as usize + EMITTED_SAFEPOINT_FIRST_ROOT_OFFSET,
        root_count,
    );
    expect_err_contains(
        AotImageBuilder::decode_bytes(&bytes),
        "root span escapes the emitted root table",
    );
}

#[test]
fn decode_rejects_derived_pointer_root_flags() {
    let emitted = AotImageEmitter::emit(&make_sample_image(9, 0x9000)).unwrap();
    let mut bytes = emitted.bytes().to_vec();
    let roots_offset = read_u32_le(&bytes, EMITTED_HEADER_ROOTS_OFFSET_FIELD);
    let flags = read_u32_le(&bytes, roots_offset as usize + EMITTED_ROOT_FLAGS_OFFSET);
    write_u32_le(
        &mut bytes,
        roots_offset as usize + EMITTED_ROOT_FLAGS_OFFSET,
        flags | STACK_MAP_ROOT_FLAG_DERIVED_POINTER,
    );
    expect_err_contains(
        AotImageBuilder::decode_bytes(&bytes),
        "derived pointers may not survive a safepoint",
    );
}

#[test]
fn registry_lookup_finds_exact_safepoints_from_emitted_images() {
    let registry = AotImageRegistry::new();
    let emitted = AotImageEmitter::emit(&make_sample_image(10, 0xa000)).unwrap();
    let image = registry.publish_emitted(&emitted).unwrap();
    let _reader = registry.acquire_read();
    let result = registry.lookup(0xa000 + 120);

    assert!(result.is_hit());
    assert_eq!(result.image.as_ref().unwrap().image_id(), image.image_id());
    assert_eq!(result.code_range().unwrap().function_id, 2002);
    assert_eq!(result.safepoint().unwrap().safepoint_id, 22);
    assert!(registry.lookup(0xa000 + 121).safepoint().is_none());
}

#[test]
fn registry_rejects_overlapping_images() {
    let registry = AotImageRegistry::new();
    registry
        .publish_emitted(&AotImageEmitter::emit(&make_sample_image(10, 0xa000)).unwrap())
        .unwrap();
    expect_err_contains(
        registry.publish_emitted(&AotImageEmitter::emit(&make_sample_image(11, 0xa040)).unwrap()),
        "overlaps an already-published active image",
    );
}

#[test]
fn registry_rejects_duplicate_ids() {
    let registry = AotImageRegistry::new();
    registry
        .publish_emitted(&AotImageEmitter::emit(&make_sample_image(12, 0xb000)).unwrap())
        .unwrap();
    expect_err_contains(
        registry.publish_emitted(&AotImageEmitter::emit(&make_sample_image(12, 0xc000)).unwrap()),
        "duplicate image id in registry",
    );
}

#[test]
fn epoch_retirement_waits_for_readers() {
    let registry = AotImageRegistry::new();
    let image = registry
        .publish_emitted(&AotImageEmitter::emit(&make_sample_image(13, 0xd000)).unwrap())
        .unwrap();
    let mut reader = Some(registry.acquire_read());
    let lookup = registry.lookup(0xd000 + 8);
    assert!(lookup.is_hit());

    registry.retire(image.image_id()).unwrap();
    assert_eq!(registry.active_count(), 0);
    assert_eq!(registry.retired_count(), 1);
    assert_eq!(registry.sweep_retired(), 0);

    reader.take();
    assert_eq!(registry.sweep_retired(), 1);
    assert_eq!(registry.retired_count(), 0);
}

#[test]
fn retire_rejects_unknown_image() {
    let registry = AotImageRegistry::new();
    expect_err_contains(registry.retire(999), "cannot retire unknown active image");
}

#[test]
fn published_images_attach_and_symbolize_debug_records() {
    let mut image = AotImageBuilder::normalize(&make_sample_image(17, 0x11_000)).unwrap();
    image
        .set_debug_records(sample_debug_records())
        .expect("debug records should validate");

    let emitted = AotImageEmitter::emit_image(&image).expect("debug image should emit");
    let decoded = AotImageBuilder::decode(&emitted).expect("debug image should decode");

    assert_eq!(decoded.debug_records().len(), 2);
    let symbolized = decoded
        .symbolize_pc(0x11_000 + 8)
        .expect("pc inside first function should symbolize");
    assert_eq!(symbolized.function_id, 3001);
    assert_eq!(symbolized.containing_function_id, 2001);
    assert_eq!(symbolized.debug_record_id, 13001);
    assert_eq!(symbolized.function_name, "inlined_worker");
    assert_eq!(symbolized.source_name, "tests/inlined_worker.ts");
    assert_eq!(symbolized.line, 41);
    assert_eq!(symbolized.column, 7);
    assert_eq!(symbolized.inline_frames.len(), 1);
    assert_eq!(symbolized.inline_frames[0].function_id, Some(2001));
    assert_eq!(symbolized.inline_frames[0].debug_record_id, Some(12001));
    assert_eq!(symbolized.inline_frames[0].function_name, "main_entry");
    assert_eq!(
        symbolized.inline_frames[0].source_name,
        "tests/sample_aot.ts"
    );
    assert_eq!(symbolized.inline_frames[0].line, 11);
    assert_eq!(symbolized.inline_frames[0].column, 3);
    assert_eq!(symbolized.function_offset, 8);
    assert_eq!(symbolized.unwind_record_id, 9201);
    assert_eq!(symbolized.safepoint_id, Some(10));

    let registry = AotImageRegistry::new();
    registry
        .publish_emitted(&emitted)
        .expect("image with serialized debug records should publish");
    let lookup = registry.lookup(0x11_000 + 120);
    assert!(lookup.is_hit());
    let frame = lookup
        .symbolized_frame()
        .expect("registry lookup should expose debug symbolization");
    assert_eq!(frame.function_id, 2002);
    assert_eq!(frame.debug_record_id, 12002);
    assert_eq!(frame.line, 21);
    assert_eq!(frame.column, 7);
}

#[test]
fn emitted_images_round_trip_serialized_unwind_records() {
    let mut image = AotImageBuilder::normalize(&make_sample_image(20, 0x14_000)).unwrap();
    image
        .set_debug_records(sample_debug_records())
        .expect("debug records should validate");
    image
        .set_unwind_records(sample_unwind_records())
        .expect("unwind records should validate");

    let emitted = AotImageEmitter::emit_image(&image).expect("image should emit");
    let decoded = AotImageBuilder::decode(&emitted).expect("image should decode");

    assert_eq!(
        decoded
            .unwind_records()
            .expect("decoded image should expose unwind records"),
        sample_unwind_records()
    );
    assert_eq!(decoded.debug_records(), sample_debug_records());

    let registry = AotImageRegistry::new();
    let published = registry
        .publish_emitted(&emitted)
        .expect("image with serialized unwind records should publish");
    assert_eq!(
        published
            .find_unwind_record(9202)
            .expect("published image should decode unwind trailer"),
        Some(sample_unwind_records()[1].clone())
    );
}

#[test]
fn decode_rejects_truncated_unwind_trailer_after_debug_records() {
    let mut image = AotImageBuilder::normalize(&make_sample_image(21, 0x15_000)).unwrap();
    image
        .set_debug_records(sample_debug_records())
        .expect("debug records should validate");
    image
        .set_unwind_records(sample_unwind_records())
        .expect("unwind records should validate");
    let emitted = AotImageEmitter::emit_image(&image).unwrap();
    let mut bytes = emitted.bytes().to_vec();
    bytes.pop();
    expect_err_contains(
        AotImageBuilder::decode_bytes(&bytes),
        "emitted image is truncated",
    );
}

#[test]
fn decode_rejects_debug_location_spans_that_escape_the_trailer_table() {
    let mut image = AotImageBuilder::normalize(&make_sample_image(19, 0x13_000)).unwrap();
    image
        .set_debug_records(sample_debug_records())
        .expect("debug records should validate");
    let emitted = AotImageEmitter::emit_image(&image).unwrap();
    let mut bytes = emitted.bytes().to_vec();
    let roots_offset = read_u32_le(&bytes, EMITTED_HEADER_ROOTS_OFFSET_FIELD) as usize;
    let root_count = read_u32_le(&bytes, EMITTED_HEADER_ROOT_COUNT_OFFSET) as usize;
    let debug_record_count_offset = roots_offset + root_count * EMITTED_ROOT_SIZE;
    let debug_record_count = read_u32_le(&bytes, debug_record_count_offset) as usize;
    assert!(
        debug_record_count > 0,
        "test image should carry serialized debug records"
    );
    let debug_records_offset = debug_record_count_offset + EMITTED_DEBUG_TRAILER_HEADER_SIZE;
    let total_location_count = read_u32_le(&bytes, debug_record_count_offset + 4);
    write_u32_le(
        &mut bytes,
        debug_records_offset
            + EMITTED_DEBUG_RECORD_SIZE
            + EMITTED_DEBUG_RECORD_LOCATION_COUNT_OFFSET,
        total_location_count + 1,
    );
    expect_err_contains(
        AotImageBuilder::decode_bytes(&bytes),
        "debug record location span escapes the emitted debug-location table",
    );
}

#[test]
fn debug_records_reject_locations_outside_function_ranges() {
    let mut image = AotImageBuilder::normalize(&make_sample_image(18, 0x12_000)).unwrap();
    let mut records = sample_debug_records();
    records[0].locations[0].code_offset = 4;
    expect_err_contains(
        image.set_debug_records(records),
        "debug records must start with the owning function entry offset",
    );
}

#[derive(Default)]
struct StressMetrics {
    images_published: usize,
    emitted_bytes: usize,
    lookups_performed: usize,
    lookups_hit: usize,
    retirements: usize,
    blocked_sweeps: usize,
    reclaimed_images: usize,
}

fn make_stress_image(index: usize) -> ImageSpec {
    let base_pc = 0x100000usize + index * 0x1000;
    let base_function_id = 10000 + u32::try_from(index).unwrap() * 10;
    let base_safepoint_id = 50000 + u32::try_from(index).unwrap() * 100;
    ImageSpec {
        image_id: 1000 + u64::try_from(index).unwrap(),
        code_base: base_pc,
        functions: vec![
            FunctionSpec {
                function_id: base_function_id,
                begin_offset: 0,
                end_offset: 96,
                unwind_record_id: 2000 + u32::try_from(index).unwrap() * 10,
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
                        code_offset: 48,
                        roots: vec![cfa_root(-24, StackMapRootKind::EnvironmentObject, 0)],
                    },
                ],
            },
            FunctionSpec {
                function_id: base_function_id + 1,
                begin_offset: 128,
                end_offset: 224,
                unwind_record_id: 2001 + u32::try_from(index).unwrap() * 10,
                safepoints: vec![
                    SafepointSpec {
                        safepoint_id: base_safepoint_id + 2,
                        frame_size: 96,
                        code_offset: 144,
                        roots: vec![
                            register_root(2, StackMapRootKind::TaggedValue, 0),
                            cfa_root(-40, StackMapRootKind::FrameHandleValue, 0),
                        ],
                    },
                    SafepointSpec {
                        safepoint_id: base_safepoint_id + 3,
                        frame_size: 96,
                        code_offset: 192,
                        roots: vec![cfa_root(-16, StackMapRootKind::HeapObject, 0)],
                    },
                ],
            },
        ],
    }
}

fn run_stress(image_count: usize) -> StressMetrics {
    const ACTIVE_WINDOW: usize = 6;

    let registry = AotImageRegistry::new();
    let mut active_ids = Vec::new();
    let mut metrics = StressMetrics::default();
    let mut held_reader = None;

    for index in 0..image_count {
        let spec = make_stress_image(index);
        let emitted = AotImageEmitter::emit(&spec).unwrap();
        metrics.emitted_bytes += emitted.bytes().len();
        let image = registry.publish_emitted(&emitted).unwrap();
        active_ids.push(image.image_id());
        metrics.images_published += 1;

        {
            let _reader = registry.acquire_read();
            for function in &spec.functions {
                for safepoint in &function.safepoints {
                    metrics.lookups_performed += 1;
                    let result = registry.lookup(spec.code_base + safepoint.code_offset as usize);
                    if result.is_hit() {
                        metrics.lookups_hit += 1;
                    }
                    assert!(result.is_hit());
                    assert_eq!(
                        result.safepoint().unwrap().safepoint_id,
                        safepoint.safepoint_id
                    );
                }
            }
        }

        if index % 5 == 0 && held_reader.is_none() {
            held_reader = Some(registry.acquire_read());
        }

        if active_ids.len() > ACTIVE_WINDOW {
            let retired_id = active_ids.remove(0);
            registry.retire(retired_id).unwrap();
            metrics.retirements += 1;

            let reclaimed_now = registry.sweep_retired();
            metrics.reclaimed_images += reclaimed_now;
            if reclaimed_now == 0 {
                metrics.blocked_sweeps += 1;
            }

            if index % 9 == 0 {
                held_reader.take();
                metrics.reclaimed_images += registry.sweep_retired();
            }
        }
    }

    held_reader.take();
    while let Some(image_id) = active_ids.pop() {
        registry.retire(image_id).unwrap();
        metrics.retirements += 1;
    }
    metrics.reclaimed_images += registry.sweep_retired();
    assert_eq!(registry.active_count(), 0);
    assert_eq!(registry.retired_count(), 0);
    metrics
}

#[test]
fn stress_registry_publish_lookup_and_retire() {
    let metrics = run_stress(24);
    assert_eq!(metrics.images_published, 24);
    assert_eq!(metrics.lookups_hit, metrics.lookups_performed);
    assert_eq!(metrics.retirements, 24);
    assert_eq!(metrics.reclaimed_images, 24);
    assert!(metrics.emitted_bytes > 0);
}
