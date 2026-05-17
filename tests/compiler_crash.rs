use std::collections::BTreeMap;

use ts4::compiler::{
    AotFunctionLayout, AotFunctionLayoutSeed, AotImageFunction, AotSafepointLayoutSeed, BlockId,
    CallAbi, CallTarget, CapturedStackMemory, CodeLinkResolver, CodeSymbolRegistry,
    CrashRegisterContext, CrashReportTerminationReason, DebugFrame, DebugLocation,
    DebugOriginCodeOffset, DebugSite, EffectBundle, EnvironmentContract, I32BinaryOp, LirFunction,
    LoweringOrigin, MachineCodeSection, MirBlock, MirDebugRecordDerivation, MirFunction,
    MirInliningConfig, MirInstruction, MirInstructionKind, MirTerminator, MirTerminatorKind,
    SafepointBehavior, SafepointId, StackMapValueLocation, ValueId, build_aot_image_spec,
    derive_aot_function_layout, install_aot_image, install_jit_fragment,
    install_jit_fragment_with_mir_debug, lower_mir_to_lir, optimize_mir_with_managed_inlining,
};
use ts4::runtime::gc::aot_stack_map_registry::{
    AotImageBuilder, AotImageRegistry, CodeDebugFrame, CodeDebugLocation, CodeDebugRecord,
    CodeInlineFrame, StackMapLocationKind, UnwindRecord, UnwindRegisterRestore, UnwindValueRule,
};

fn minimal_lir_function(name: &str) -> LirFunction {
    lower_mir_to_lir(&MirFunction {
        name: name.to_string(),
        entry: BlockId::new(0),
        environment: EnvironmentContract::default(),
        blocks: vec![MirBlock::new(
            BlockId::new(0),
            vec![MirInstruction::new(
                Some(ValueId::new(1)),
                MirInstructionKind::LoadArgument { index: 0 },
                EffectBundle::default(),
            )],
            MirTerminator::new(
                MirTerminatorKind::Return {
                    value: Some(ValueId::new(1)),
                },
                EffectBundle::default(),
            ),
        )],
    })
    .expect("minimal MIR should lower")
}

fn debug_site(function_name: &str, debug_record_id: u32, line: u32, column: u32) -> DebugSite {
    DebugSite::new(
        DebugFrame::new(function_name).with_debug_record_id(debug_record_id),
        DebugLocation::new(line, column),
    )
}

fn debug_record(
    function_id: u32,
    debug_record_id: u32,
    begin_offset: u32,
    source_name: impl Into<String>,
    function_name: impl Into<String>,
    first_line: u32,
) -> CodeDebugRecord {
    CodeDebugRecord {
        debug_record_id,
        function_id,
        function_name: function_name.into(),
        source_name: source_name.into(),
        owner_script_id: Some(function_id % 31),
        locations: vec![
            CodeDebugLocation::new(begin_offset, first_line, 1),
            CodeDebugLocation::new(begin_offset + 8, first_line + 1, 3),
        ],
    }
}

fn unwind_record(unwind_record_id: u32) -> UnwindRecord {
    UnwindRecord {
        unwind_record_id,
        cfa_base_register: 5,
        cfa_offset: 16,
        return_address: UnwindValueRule::cfa_offset(-8),
        restored_registers: vec![UnwindRegisterRestore {
            register_id: 5,
            rule: UnwindValueRule::cfa_offset(-16),
        }],
    }
}

fn layout(
    function_id: u32,
    begin_offset: u32,
    end_offset: u32,
    unwind_record_id: u32,
    debug_record_id: u32,
    source_name: &str,
    function_name: &str,
    first_line: u32,
) -> AotFunctionLayout {
    AotFunctionLayout {
        function_id,
        begin_offset,
        end_offset,
        unwind_record_id,
        unwind: unwind_record(unwind_record_id),
        debug_record: debug_record(
            function_id,
            debug_record_id,
            begin_offset,
            source_name,
            function_name,
            first_line,
        ),
        safepoints: Vec::new(),
    }
}

fn write_word(bytes: &mut [u8], base_address: usize, address: usize, value: usize) {
    let offset = address
        .checked_sub(base_address)
        .expect("address should lie within the captured stack");
    let encoded = value.to_le_bytes();
    bytes[offset..offset + encoded.len()].copy_from_slice(&encoded);
}

#[test]
fn code_symbol_registry_resolves_debug_and_unwind_record_addresses() {
    let lowered = minimal_lir_function("aot_entry");
    let layout = layout(
        7001,
        0,
        48,
        9001,
        12001,
        "tests/compiler_crash_aot.ts",
        "aot_entry",
        10,
    );
    let registry = AotImageRegistry::new();
    let installed = install_aot_image(
        201,
        MachineCodeSection::with_alignment(vec![0x90; 64], 16)
            .expect("section alignment should validate"),
        &[AotImageFunction {
            function: &lowered,
            layout: &layout,
        }],
        &registry,
    )
    .expect("AOT image should install");
    let expected_unwind_address = installed
        .published()
        .unwind_record_address(9001)
        .expect("installed unwind image should decode")
        .expect("unwind record should expose an address");
    let expected_debug_address = installed
        .published()
        .debug_record_address(12001)
        .expect("debug record should expose an address");

    let mut symbols = CodeSymbolRegistry::default();
    symbols
        .insert_aot_image(installed)
        .expect("AOT image should register");

    assert_eq!(
        CodeLinkResolver::resolve_unwind_record(&symbols, 9001),
        Some(expected_unwind_address)
    );
    assert_eq!(
        CodeLinkResolver::resolve_debug_record(&symbols, 12001),
        Some(expected_debug_address)
    );
    assert_eq!(
        symbols
            .lookup_unwind_record(9001)
            .map(|record| record.return_address),
        Some(UnwindValueRule::cfa_offset(-8))
    );
}

#[test]
fn crash_report_unwinds_mixed_jit_and_aot_frames() {
    let caller_lowered = minimal_lir_function("caller_frame");
    let caller_layout = layout(
        7101,
        0,
        64,
        9101,
        12101,
        "tests/compiler_crash_callers.ts",
        "caller_frame",
        20,
    );
    let caller_registry = AotImageRegistry::new();
    let caller_installed = install_aot_image(
        301,
        MachineCodeSection::with_alignment(vec![0x90; 80], 16)
            .expect("section alignment should validate"),
        &[AotImageFunction {
            function: &caller_lowered,
            layout: &caller_layout,
        }],
        &caller_registry,
    )
    .expect("caller AOT image should install");
    let caller_entry = caller_installed
        .function_entry(7101)
        .expect("caller entrypoint should exist");

    let jit_lowered = minimal_lir_function("jit_leaf");
    let jit_layout = layout(8801, 16, 64, 9801, 15001, "eval://jit-leaf", "jit_leaf", 40);
    let jit_registry = AotImageRegistry::new();
    let jit_installed = install_jit_fragment(
        302,
        4301,
        MachineCodeSection::with_alignment(vec![0xCC; 80], 16)
            .expect("section alignment should validate"),
        AotImageFunction {
            function: &jit_lowered,
            layout: &jit_layout,
        },
        &jit_registry,
    )
    .expect("JIT fragment should install");
    let jit_entry = jit_installed.entry_address();

    let mut symbols = CodeSymbolRegistry::default();
    symbols
        .insert_aot_image(caller_installed)
        .expect("caller image should register");
    symbols
        .insert_jit_fragment(jit_installed)
        .expect("JIT fragment should register");

    let stack_base = 0x5000usize;
    let mut stack_bytes = vec![0u8; 0x140];
    write_word(&mut stack_bytes, stack_base, 0x5000, 0x5100);
    write_word(&mut stack_bytes, stack_base, 0x5008, caller_entry + 9);
    write_word(&mut stack_bytes, stack_base, 0x5100, 0);
    write_word(&mut stack_bytes, stack_base, 0x5108, 0);

    let report = symbols.build_crash_report(
        &CrashRegisterContext::new(
            jit_entry + 8,
            4,
            BTreeMap::from([(4, 0x4ff0usize), (5, 0x5000usize)]),
        ),
        &CapturedStackMemory::new(stack_base, stack_bytes),
        8,
    );

    assert_eq!(report.frames.len(), 2);
    assert_eq!(
        report.frames[0]
            .symbolized_frame
            .as_ref()
            .map(|frame| frame.function_name.as_str()),
        Some("jit_leaf")
    );
    assert_eq!(report.frames[0].cfa, Some(0x5010));
    assert_eq!(report.frames[0].return_address, Some(caller_entry + 9));
    assert_eq!(
        report.frames[1]
            .symbolized_frame
            .as_ref()
            .map(|frame| frame.function_name.as_str()),
        Some("caller_frame")
    );
    assert_eq!(report.frames[1].cfa, Some(0x5110));
    assert_eq!(report.frames[1].return_address, Some(0));
    assert_eq!(
        report.termination_reason,
        CrashReportTerminationReason::ZeroReturnAddress {
            pc: caller_entry + 8
        }
    );
}

#[test]
fn crash_report_preserves_inline_symbolization_for_top_frame() {
    let caller_lowered = minimal_lir_function("caller_frame");
    let caller_layout = layout(
        7101,
        0,
        64,
        9101,
        12101,
        "tests/compiler_crash_callers.ts",
        "caller_frame",
        20,
    );
    let caller_registry = AotImageRegistry::new();
    let caller_installed = install_aot_image(
        311,
        MachineCodeSection::with_alignment(vec![0x90; 80], 16)
            .expect("section alignment should validate"),
        &[AotImageFunction {
            function: &caller_lowered,
            layout: &caller_layout,
        }],
        &caller_registry,
    )
    .expect("caller AOT image should install");
    let caller_entry = caller_installed
        .function_entry(7101)
        .expect("caller entrypoint should exist");

    let jit_lowered = minimal_lir_function("jit_leaf");
    let mut jit_layout = layout(8801, 16, 64, 9801, 15001, "eval://jit-leaf", "jit_leaf", 40);
    jit_layout.debug_record.locations[1] = CodeDebugLocation::new(24, 88, 9)
        .with_frame(
            CodeDebugFrame::new("inlined_eval_helper", "eval://inline-helper")
                .with_function_id(9901)
                .with_debug_record_id(15077)
                .with_owner_script_id(Some(23)),
        )
        .with_inline_frame(CodeInlineFrame::new(
            CodeDebugFrame::new("jit_leaf", "eval://jit-leaf")
                .with_function_id(8801)
                .with_debug_record_id(15001)
                .with_owner_script_id(Some(24)),
            41,
            3,
        ));
    let jit_registry = AotImageRegistry::new();
    let jit_installed = install_jit_fragment(
        312,
        4302,
        MachineCodeSection::with_alignment(vec![0xCC; 80], 16)
            .expect("section alignment should validate"),
        AotImageFunction {
            function: &jit_lowered,
            layout: &jit_layout,
        },
        &jit_registry,
    )
    .expect("JIT fragment should install");
    let jit_entry = jit_installed.entry_address();

    let mut symbols = CodeSymbolRegistry::default();
    symbols
        .insert_aot_image(caller_installed)
        .expect("caller image should register");
    symbols
        .insert_jit_fragment(jit_installed)
        .expect("JIT fragment should register");

    let stack_base = 0x7000usize;
    let mut stack_bytes = vec![0u8; 0x140];
    write_word(&mut stack_bytes, stack_base, 0x7000, 0x7100);
    write_word(&mut stack_bytes, stack_base, 0x7008, caller_entry + 9);
    write_word(&mut stack_bytes, stack_base, 0x7100, 0);
    write_word(&mut stack_bytes, stack_base, 0x7108, 0);

    let report = symbols.build_crash_report(
        &CrashRegisterContext::new(
            jit_entry + 8,
            4,
            BTreeMap::from([(4, 0x6ff0usize), (5, 0x7000usize)]),
        ),
        &CapturedStackMemory::new(stack_base, stack_bytes),
        8,
    );

    let top_frame = report.frames[0]
        .symbolized_frame
        .as_ref()
        .expect("top frame should symbolize");
    assert_eq!(top_frame.function_id, 9901);
    assert_eq!(top_frame.containing_function_id, 8801);
    assert_eq!(top_frame.debug_record_id, 15077);
    assert_eq!(top_frame.function_name, "inlined_eval_helper");
    assert_eq!(top_frame.source_name, "eval://inline-helper");
    assert_eq!(top_frame.line, 88);
    assert_eq!(top_frame.column, 9);
    assert_eq!(top_frame.inline_frames.len(), 1);
    assert_eq!(top_frame.inline_frames[0].function_id, Some(8801));
    assert_eq!(top_frame.inline_frames[0].debug_record_id, Some(15001));
    assert_eq!(top_frame.inline_frames[0].function_name, "jit_leaf");
    assert_eq!(top_frame.inline_frames[0].source_name, "eval://jit-leaf");
    assert_eq!(top_frame.inline_frames[0].line, 41);
    assert_eq!(top_frame.inline_frames[0].column, 3);
}

#[test]
fn crash_report_uses_compiler_derived_inline_debug_metadata_for_jit_frames() {
    let caller_lowered = minimal_lir_function("caller_frame");
    let caller_layout = layout(
        7101,
        0,
        64,
        9101,
        12101,
        "tests/compiler_crash_callers.ts",
        "caller_frame",
        20,
    );
    let caller_registry = AotImageRegistry::new();
    let caller_installed = install_aot_image(
        321,
        MachineCodeSection::with_alignment(vec![0x90; 80], 16)
            .expect("section alignment should validate"),
        &[AotImageFunction {
            function: &caller_lowered,
            layout: &caller_layout,
        }],
        &caller_registry,
    )
    .expect("caller AOT image should install");
    let caller_entry = caller_installed
        .function_entry(7101)
        .expect("caller entrypoint should exist");

    let argument = ValueId::new(1);
    let call_result = ValueId::new(2);
    let callee_argument = ValueId::new(10);
    let one = ValueId::new(11);
    let sum = ValueId::new(12);
    let call_debug = debug_site("jit_inline_caller", 15001, 41, 3);

    let caller = MirFunction {
        name: "jit_inline_caller".to_string(),
        entry: BlockId::new(0),
        environment: EnvironmentContract::default(),
        blocks: vec![MirBlock::new(
            BlockId::new(0),
            vec![
                MirInstruction::new(
                    Some(argument),
                    MirInstructionKind::LoadArgument { index: 0 },
                    EffectBundle::default(),
                ),
                MirInstruction::new(
                    Some(call_result),
                    MirInstructionKind::Call {
                        target: CallTarget::ManagedFunction(71),
                        abi: CallAbi::Managed,
                        args: vec![argument],
                        host_wait: None,
                    },
                    EffectBundle::default().with_safepoint(SafepointBehavior::Call),
                )
                .with_debug_site(call_debug.clone()),
            ],
            MirTerminator::new(
                MirTerminatorKind::Return {
                    value: Some(call_result),
                },
                EffectBundle::default(),
            )
            .with_debug_site(call_debug.clone()),
        )],
    };

    let callee = MirFunction {
        name: "inlined_eval_helper".to_string(),
        entry: BlockId::new(0),
        environment: EnvironmentContract::default(),
        blocks: vec![MirBlock::new(
            BlockId::new(0),
            vec![
                MirInstruction::new(
                    Some(callee_argument),
                    MirInstructionKind::LoadArgument { index: 0 },
                    EffectBundle::default(),
                )
                .with_debug_site(debug_site("inlined_eval_helper", 15077, 87, 2)),
                MirInstruction::new(
                    Some(one),
                    MirInstructionKind::ConstantI32(1),
                    EffectBundle::default(),
                )
                .with_debug_site(debug_site("inlined_eval_helper", 15077, 88, 6)),
                MirInstruction::new(
                    Some(sum),
                    MirInstructionKind::BinaryI32 {
                        op: I32BinaryOp::Add,
                        lhs: callee_argument,
                        rhs: one,
                    },
                    EffectBundle::default(),
                )
                .with_debug_site(debug_site("inlined_eval_helper", 15077, 88, 9)),
            ],
            MirTerminator::new(
                MirTerminatorKind::Return { value: Some(sum) },
                EffectBundle::default(),
            )
            .with_debug_site(debug_site("inlined_eval_helper", 15077, 89, 3)),
        )],
    };

    let optimized = optimize_mir_with_managed_inlining(
        &caller,
        &BTreeMap::from([(71, callee)]),
        MirInliningConfig::default(),
    )
    .expect("optimizer should inline the helper");
    let lowered = lower_mir_to_lir(&optimized.function).expect("optimized MIR should lower");
    let poll_index = optimized.function.blocks[0]
        .instructions
        .iter()
        .position(|instruction| instruction.effects.safepoint == SafepointBehavior::ExplicitPoll)
        .expect("inlined call should preserve an explicit poll");
    let add_index = optimized.function.blocks[0]
        .instructions
        .iter()
        .position(|instruction| matches!(instruction.kind, MirInstructionKind::BinaryI32 { .. }))
        .expect("inlined add should remain");
    let layout = derive_aot_function_layout(
        &lowered,
        &AotFunctionLayoutSeed {
            function_id: 8801,
            begin_offset: 16,
            end_offset: 64,
            unwind_record_id: 9801,
            unwind: unwind_record(9801),
            debug_record: debug_record(8801, 15001, 16, "eval://jit-leaf", "jit_inline_caller", 40),
            safepoints: vec![AotSafepointLayoutSeed {
                id: SafepointId::new(1),
                code_offset: 16,
                frame_size: 32,
                values: vec![StackMapValueLocation {
                    value: ValueId::new(1),
                    location_kind: StackMapLocationKind::Register,
                    root_kind_override: None,
                    register_id: 3,
                    offset_or_index: 0,
                    flags: 0,
                }],
            }],
        },
    )
    .expect("layout seed should match the lowered poll");
    let known_records = vec![debug_record(
        9901,
        15077,
        16,
        "eval://inline-helper",
        "inlined_eval_helper",
        87,
    )];
    let origin_offsets = vec![
        DebugOriginCodeOffset::new(LoweringOrigin::instruction(BlockId::new(0), poll_index), 16),
        DebugOriginCodeOffset::new(LoweringOrigin::instruction(BlockId::new(0), add_index), 24),
    ];

    let jit_registry = AotImageRegistry::new();
    let jit_installed = install_jit_fragment_with_mir_debug(
        322,
        4303,
        MachineCodeSection::with_alignment(vec![0xCC; 80], 16)
            .expect("section alignment should validate"),
        AotImageFunction {
            function: &lowered,
            layout: &layout,
        },
        &[MirDebugRecordDerivation::new(
            8801,
            &optimized.function,
            origin_offsets.as_slice(),
        )],
        known_records.as_slice(),
        &jit_registry,
    )
    .expect("JIT fragment should install with derived debug metadata");
    let jit_entry = jit_installed.entry_address();

    let mut symbols = CodeSymbolRegistry::default();
    symbols
        .insert_aot_image(caller_installed)
        .expect("caller image should register");
    symbols
        .insert_jit_fragment(jit_installed)
        .expect("JIT fragment should register");

    let stack_base = 0x7200usize;
    let mut stack_bytes = vec![0u8; 0x140];
    write_word(&mut stack_bytes, stack_base, 0x7200, 0x7300);
    write_word(&mut stack_bytes, stack_base, 0x7208, caller_entry + 9);
    write_word(&mut stack_bytes, stack_base, 0x7300, 0);
    write_word(&mut stack_bytes, stack_base, 0x7308, 0);

    let report = symbols.build_crash_report(
        &CrashRegisterContext::new(
            jit_entry + 8,
            4,
            BTreeMap::from([(4, 0x71f0usize), (5, 0x7200usize)]),
        ),
        &CapturedStackMemory::new(stack_base, stack_bytes),
        8,
    );

    let top_frame = report.frames[0]
        .symbolized_frame
        .as_ref()
        .expect("top frame should symbolize");
    assert_eq!(top_frame.function_id, 9901);
    assert_eq!(top_frame.containing_function_id, 8801);
    assert_eq!(top_frame.debug_record_id, 15077);
    assert_eq!(top_frame.function_name, "inlined_eval_helper");
    assert_eq!(top_frame.source_name, "eval://inline-helper");
    assert_eq!(top_frame.line, 88);
    assert_eq!(top_frame.column, 9);
    assert_eq!(top_frame.inline_frames.len(), 1);
    assert_eq!(top_frame.inline_frames[0].function_id, Some(8801));
    assert_eq!(top_frame.inline_frames[0].debug_record_id, Some(15001));
    assert_eq!(
        top_frame.inline_frames[0].function_name,
        "jit_inline_caller"
    );
    assert_eq!(top_frame.inline_frames[0].source_name, "eval://jit-leaf");
    assert_eq!(top_frame.inline_frames[0].line, 41);
    assert_eq!(top_frame.inline_frames[0].column, 3);
}

#[test]
fn prepared_aot_images_require_complete_unwind_metadata() {
    let lowered = minimal_lir_function("missing_unwind");
    let image_spec = build_aot_image_spec(
        401,
        0x10_000,
        &[AotImageFunction {
            function: &lowered,
            layout: &layout(
                7201,
                0,
                48,
                9201,
                12201,
                "tests/compiler_crash_missing.ts",
                "missing_unwind",
                60,
            ),
        }],
    )
    .expect("image spec should build");
    let mut normalized = AotImageBuilder::normalize(&image_spec).expect("image should normalize");
    let error = normalized
        .set_unwind_records(Vec::new())
        .expect_err("published images should reject missing unwind metadata");
    assert!(
        error
            .to_string()
            .contains("must carry unwind records for every code range")
    );
}
