use std::collections::{HashMap, HashSet};
use std::error::Error;
use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard, Weak};

use crate::compatibility::{CURRENT_CODE_COMPATIBILITY_STAMP, CodeCompatibilityStamp};

pub const AOT_STACK_MAP_ABI_VERSION: u32 = 2;
pub const AOT_STACK_MAP_IMAGE_MAGIC: u32 = 0x5453_344d;
pub const STACK_MAP_ROOT_FLAG_CALLEE_SAVED: u32 = 1 << 0;
pub const STACK_MAP_ROOT_FLAG_SPILLED_FROM_REGISTER: u32 = 1 << 1;
pub const STACK_MAP_ROOT_FLAG_DERIVED_POINTER: u32 = 1 << 2;

const EMITTED_HEADER_SIZE: usize = 64;
const EMITTED_CODE_RANGE_SIZE: usize = 24;
const EMITTED_SAFEPOINT_SIZE: usize = 20;
const EMITTED_ROOT_SIZE: usize = 12;
const EMITTED_DEBUG_TRAILER_HEADER_SIZE: usize = 16;
const EMITTED_DEBUG_RECORD_SIZE: usize = 36;
const EMITTED_DEBUG_LOCATION_SIZE: usize = 48;
const EMITTED_DEBUG_INLINE_FRAME_SIZE: usize = 36;
const EMITTED_DEBUG_NO_OWNER_SCRIPT_ID: u32 = u32::MAX;
const EMITTED_DEBUG_NO_FUNCTION_ID: u32 = u32::MAX;
const EMITTED_DEBUG_NO_RECORD_ID: u32 = u32::MAX;
const UNWIND_IMAGE_MAGIC: u32 = 0x5453_3455;
const UNWIND_IMAGE_ABI_VERSION: u32 = 1;
const UNWIND_IMAGE_HEADER_SIZE: usize = 12;
const UNWIND_IMAGE_RECORD_HEADER_SIZE: usize = 20;
const UNWIND_IMAGE_RESTORE_SIZE: usize = 12;

pub type Result<T> = std::result::Result<T, StackMapError>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StackMapError {
    message: String,
}

impl StackMapError {
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

impl fmt::Display for StackMapError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl Error for StackMapError {}

fn invalid<T>(message: impl Into<String>) -> Result<T> {
    Err(StackMapError::new(message))
}

fn validate_runtime_compatibility(
    metadata_layout_version: u32,
    ir_compatibility_version: u32,
) -> Result<()> {
    if metadata_layout_version != CURRENT_CODE_COMPATIBILITY_STAMP.metadata_layout_version {
        return invalid(format!(
            "metadata layout version {} does not match the runtime's {}",
            metadata_layout_version, CURRENT_CODE_COMPATIBILITY_STAMP.metadata_layout_version
        ));
    }
    if ir_compatibility_version != CURRENT_CODE_COMPATIBILITY_STAMP.ir_compatibility_version {
        return invalid(format!(
            "IR compatibility version {} does not match the runtime's {}",
            ir_compatibility_version, CURRENT_CODE_COMPATIBILITY_STAMP.ir_compatibility_version
        ));
    }
    Ok(())
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
#[repr(u8)]
pub enum StackMapLocationKind {
    CfaOffset = 0,
    FrameBaseOffset = 1,
    Register = 2,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
#[repr(u8)]
pub enum StackMapRootKind {
    TaggedValue = 0,
    HeapObject = 1,
    EnvironmentObject = 2,
    FrameHandleValue = 3,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct StackMapLocation {
    pub location_kind: StackMapLocationKind,
    pub root_kind: StackMapRootKind,
    pub register_id: u16,
    pub offset_or_index: i32,
    pub flags: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SafepointRecord {
    pub safepoint_id: u32,
    pub frame_size: u32,
    pub code_offset: u32,
    pub root_count: u16,
    pub callee_saved_root_mask: u16,
    pub roots: Vec<StackMapLocation>,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct AotCodeRangeRecord {
    pub function_id: u32,
    pub begin_offset: u32,
    pub end_offset: u32,
    pub unwind_record_id: u32,
    pub first_safepoint_index: u32,
    pub safepoint_count: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CodeDebugLocation {
    pub code_offset: u32,
    pub line: u32,
    pub column: u32,
    pub frame: Option<CodeDebugFrame>,
    pub inline_frames: Vec<CodeInlineFrame>,
}

impl CodeDebugLocation {
    pub fn new(code_offset: u32, line: u32, column: u32) -> Self {
        Self {
            code_offset,
            line,
            column,
            frame: None,
            inline_frames: Vec::new(),
        }
    }

    pub fn with_frame(mut self, frame: CodeDebugFrame) -> Self {
        self.frame = Some(frame);
        self
    }

    pub fn with_inline_frame(mut self, frame: CodeInlineFrame) -> Self {
        self.inline_frames.push(frame);
        self
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CodeDebugFrame {
    pub function_id: Option<u32>,
    pub debug_record_id: Option<u32>,
    pub function_name: String,
    pub source_name: String,
    pub owner_script_id: Option<u32>,
}

impl CodeDebugFrame {
    pub fn new(function_name: impl Into<String>, source_name: impl Into<String>) -> Self {
        Self {
            function_id: None,
            debug_record_id: None,
            function_name: function_name.into(),
            source_name: source_name.into(),
            owner_script_id: None,
        }
    }

    pub fn with_function_id(mut self, function_id: u32) -> Self {
        self.function_id = Some(function_id);
        self
    }

    pub fn with_debug_record_id(mut self, debug_record_id: u32) -> Self {
        self.debug_record_id = Some(debug_record_id);
        self
    }

    pub fn with_owner_script_id(mut self, owner_script_id: Option<u32>) -> Self {
        self.owner_script_id = owner_script_id;
        self
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CodeInlineFrame {
    pub frame: CodeDebugFrame,
    pub line: u32,
    pub column: u32,
}

impl CodeInlineFrame {
    pub fn new(frame: CodeDebugFrame, line: u32, column: u32) -> Self {
        Self {
            frame,
            line,
            column,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CodeDebugRecord {
    pub debug_record_id: u32,
    pub function_id: u32,
    pub function_name: String,
    pub source_name: String,
    pub owner_script_id: Option<u32>,
    pub locations: Vec<CodeDebugLocation>,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum UnwindValueRuleKind {
    Register = 0,
    CfaOffset = 1,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct UnwindValueRule {
    pub kind: UnwindValueRuleKind,
    pub register_id: u16,
    pub offset: i32,
}

impl UnwindValueRule {
    pub const fn register(register_id: u16) -> Self {
        Self {
            kind: UnwindValueRuleKind::Register,
            register_id,
            offset: 0,
        }
    }

    pub const fn cfa_offset(offset: i32) -> Self {
        Self {
            kind: UnwindValueRuleKind::CfaOffset,
            register_id: 0,
            offset,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnwindRegisterRestore {
    pub register_id: u16,
    pub rule: UnwindValueRule,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnwindRecord {
    pub unwind_record_id: u32,
    pub cfa_base_register: u16,
    pub cfa_offset: i32,
    pub return_address: UnwindValueRule,
    pub restored_registers: Vec<UnwindRegisterRestore>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SymbolizedFrame {
    pub image_id: u64,
    pub function_id: u32,
    pub containing_function_id: u32,
    pub debug_record_id: u32,
    pub function_name: String,
    pub source_name: String,
    pub owner_script_id: Option<u32>,
    pub line: u32,
    pub column: u32,
    pub code_offset: u32,
    pub function_offset: u32,
    pub unwind_record_id: u32,
    pub safepoint_id: Option<u32>,
    pub inline_frames: Vec<SymbolizedInlineFrame>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SymbolizedInlineFrame {
    pub function_id: Option<u32>,
    pub debug_record_id: Option<u32>,
    pub function_name: String,
    pub source_name: String,
    pub owner_script_id: Option<u32>,
    pub line: u32,
    pub column: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PublishedAotImage {
    pub image_id: u64,
    pub abi_version: u32,
    pub metadata_layout_version: u32,
    pub ir_compatibility_version: u32,
    pub code_epoch: u32,
    pub code_base: usize,
    pub code_limit: usize,
    pub code_ranges: Vec<AotCodeRangeRecord>,
    pub safepoints: Vec<SafepointRecord>,
    pub debug_records: Vec<CodeDebugRecord>,
    pub unwind_image: Option<Vec<u8>>,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct RootSpec {
    pub location_kind: StackMapLocationKind,
    pub root_kind: StackMapRootKind,
    pub register_id: u16,
    pub offset_or_index: i32,
    pub flags: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SafepointSpec {
    pub safepoint_id: u32,
    pub frame_size: u32,
    pub code_offset: u32,
    pub roots: Vec<RootSpec>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FunctionSpec {
    pub function_id: u32,
    pub begin_offset: u32,
    pub end_offset: u32,
    pub unwind_record_id: u32,
    pub safepoints: Vec<SafepointSpec>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImageSpec {
    pub image_id: u64,
    pub code_base: usize,
    pub functions: Vec<FunctionSpec>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EmittedAotImage {
    bytes: Vec<u8>,
}

impl EmittedAotImage {
    pub fn new(bytes: Vec<u8>) -> Self {
        Self { bytes }
    }

    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    pub fn view(&self) -> &[u8] {
        &self.bytes
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OwnedPublishedAotImage {
    image: PublishedAotImage,
}

impl OwnedPublishedAotImage {
    fn new(image: PublishedAotImage) -> Self {
        Self { image }
    }

    pub fn image(&self) -> &PublishedAotImage {
        &self.image
    }

    pub fn compatibility_stamp(&self) -> CodeCompatibilityStamp {
        CodeCompatibilityStamp {
            metadata_layout_version: self.image.metadata_layout_version,
            ir_compatibility_version: self.image.ir_compatibility_version,
        }
    }

    pub fn debug_records(&self) -> &[CodeDebugRecord] {
        &self.image.debug_records
    }

    pub fn set_code_epoch(&mut self, code_epoch: u32) {
        self.image.code_epoch = code_epoch;
    }

    pub fn set_debug_records(&mut self, debug_records: Vec<CodeDebugRecord>) -> Result<()> {
        self.image.debug_records = normalize_debug_records(&self.image, debug_records)?;
        Ok(())
    }

    pub fn set_unwind_records(&mut self, unwind_records: Vec<UnwindRecord>) -> Result<()> {
        let unwind_records = normalize_unwind_records(&self.image, unwind_records)?;
        self.image.unwind_image = Some(encode_unwind_records(&unwind_records)?);
        Ok(())
    }

    pub fn image_id(&self) -> u64 {
        self.image.image_id
    }

    pub fn code_base(&self) -> usize {
        self.image.code_base
    }

    pub fn code_limit(&self) -> usize {
        self.image.code_limit
    }

    pub fn contains_pc(&self, pc: usize) -> bool {
        pc >= self.image.code_base && pc < self.image.code_limit
    }

    pub fn find_range(&self, pc: usize) -> Option<&AotCodeRangeRecord> {
        self.find_range_index(pc)
            .map(|index| &self.image.code_ranges[index])
    }

    pub fn find_safepoint(
        &self,
        range: &AotCodeRangeRecord,
        pc: usize,
    ) -> Option<&SafepointRecord> {
        self.find_safepoint_index(range, pc)
            .map(|index| &self.image.safepoints[index])
    }

    pub fn find_debug_record(&self, function_id: u32) -> Option<&CodeDebugRecord> {
        self.image
            .debug_records
            .iter()
            .find(|record| record.function_id == function_id)
    }

    pub fn find_debug_record_by_id(&self, debug_record_id: u32) -> Option<&CodeDebugRecord> {
        self.image
            .debug_records
            .iter()
            .find(|record| record.debug_record_id == debug_record_id)
    }

    pub fn debug_record_address(&self, debug_record_id: u32) -> Option<usize> {
        self.find_debug_record_by_id(debug_record_id)
            .map(|record| record as *const CodeDebugRecord as usize)
    }

    pub fn unwind_records(&self) -> Result<Vec<UnwindRecord>> {
        decode_unwind_records(self.image.unwind_image.as_deref())
    }

    pub fn find_unwind_record(&self, unwind_record_id: u32) -> Result<Option<UnwindRecord>> {
        Ok(self
            .unwind_records()?
            .into_iter()
            .find(|record| record.unwind_record_id == unwind_record_id))
    }

    pub fn unwind_record_address(&self, unwind_record_id: u32) -> Result<Option<usize>> {
        find_unwind_record_address(self.image.unwind_image.as_deref(), unwind_record_id)
    }

    pub fn symbolize_pc(&self, pc: usize) -> Option<SymbolizedFrame> {
        let range = self.find_range(pc)?;
        let record = self.find_debug_record(range.function_id)?;
        let code_offset = u32::try_from(pc.checked_sub(self.image.code_base)?).ok()?;
        let location_index = record
            .locations
            .partition_point(|location| location.code_offset <= code_offset);
        let location = record.locations.get(location_index.checked_sub(1)?)?;
        let frame = location
            .frame
            .as_ref()
            .cloned()
            .unwrap_or_else(|| code_debug_frame_from_record(record));
        Some(SymbolizedFrame {
            image_id: self.image.image_id,
            function_id: frame.function_id.unwrap_or(record.function_id),
            containing_function_id: record.function_id,
            debug_record_id: frame.debug_record_id.unwrap_or(record.debug_record_id),
            function_name: frame.function_name,
            source_name: frame.source_name,
            owner_script_id: frame.owner_script_id,
            line: location.line,
            column: location.column,
            code_offset,
            function_offset: code_offset.checked_sub(range.begin_offset)?,
            unwind_record_id: range.unwind_record_id,
            safepoint_id: self
                .find_safepoint(range, pc)
                .map(|safepoint| safepoint.safepoint_id),
            inline_frames: location
                .inline_frames
                .iter()
                .cloned()
                .map(symbolize_inline_frame)
                .collect(),
        })
    }

    fn find_range_index(&self, pc: usize) -> Option<usize> {
        if !self.contains_pc(pc) {
            return None;
        }

        let code_offset = u32::try_from(pc - self.image.code_base).ok()?;
        let index = self
            .image
            .code_ranges
            .partition_point(|record| record.begin_offset <= code_offset);
        if index == 0 {
            return None;
        }

        let index = index - 1;
        let record = &self.image.code_ranges[index];
        if code_offset < record.begin_offset || code_offset >= record.end_offset {
            return None;
        }
        Some(index)
    }

    fn find_safepoint_index(&self, range: &AotCodeRangeRecord, pc: usize) -> Option<usize> {
        let code_offset = u32::try_from(pc - self.image.code_base).ok()?;
        let start = usize::try_from(range.first_safepoint_index).ok()?;
        let count = usize::try_from(range.safepoint_count).ok()?;
        let safepoints = self.image.safepoints.get(start..start + count)?;
        let index = safepoints.partition_point(|record| record.code_offset < code_offset);
        let record = safepoints.get(index)?;
        if record.code_offset != code_offset {
            return None;
        }
        Some(start + index)
    }
}

fn code_debug_frame_from_record(record: &CodeDebugRecord) -> CodeDebugFrame {
    CodeDebugFrame {
        function_id: Some(record.function_id),
        debug_record_id: Some(record.debug_record_id),
        function_name: record.function_name.clone(),
        source_name: record.source_name.clone(),
        owner_script_id: record.owner_script_id,
    }
}

fn symbolize_inline_frame(frame: CodeInlineFrame) -> SymbolizedInlineFrame {
    SymbolizedInlineFrame {
        function_id: frame.frame.function_id,
        debug_record_id: frame.frame.debug_record_id,
        function_name: frame.frame.function_name,
        source_name: frame.frame.source_name,
        owner_script_id: frame.frame.owner_script_id,
        line: frame.line,
        column: frame.column,
    }
}

pub struct AotImageBuilder;

impl AotImageBuilder {
    pub fn normalize(spec: &ImageSpec) -> Result<OwnedPublishedAotImage> {
        if spec.functions.is_empty() {
            return invalid("image must contain at least one function");
        }

        let mut functions = spec.functions.clone();
        functions.sort_by_key(|function| (function.begin_offset, function.function_id));

        let mut code_ranges = Vec::with_capacity(functions.len());
        let mut safepoints = Vec::new();
        let mut image_limit = 0u32;
        let mut previous_end = 0u32;
        let mut first_range = true;

        for function in functions {
            if function.end_offset <= function.begin_offset {
                return invalid("function range must be non-empty");
            }
            if !first_range && function.begin_offset < previous_end {
                return invalid("function ranges overlap inside one image");
            }
            first_range = false;
            previous_end = function.end_offset;
            image_limit = image_limit.max(function.end_offset);

            let mut function_safepoints = function.safepoints.clone();
            function_safepoints
                .sort_by_key(|safepoint| (safepoint.code_offset, safepoint.safepoint_id));

            let first_safepoint_index = safepoints.len();
            let mut previous_safepoint_offset = 0u32;
            let mut first_safepoint = true;
            for safepoint in function_safepoints {
                if safepoint.code_offset < function.begin_offset
                    || safepoint.code_offset >= function.end_offset
                {
                    return invalid("safepoint offset lies outside owning function range");
                }
                if !first_safepoint && safepoint.code_offset == previous_safepoint_offset {
                    return invalid("duplicate safepoint code offset inside one function");
                }
                first_safepoint = false;
                previous_safepoint_offset = safepoint.code_offset;

                let mut normalized_roots = Vec::with_capacity(safepoint.roots.len());
                for root in &safepoint.roots {
                    let normalized = StackMapLocation {
                        location_kind: root.location_kind,
                        root_kind: root.root_kind,
                        register_id: root.register_id,
                        offset_or_index: root.offset_or_index,
                        flags: root.flags,
                    };
                    validate_root_location(&normalized)?;
                    normalized_roots.push(normalized);
                }
                normalized_roots.sort_by_key(root_sort_key);

                let mut deduped_roots = Vec::with_capacity(normalized_roots.len());
                for root in normalized_roots {
                    if let Some(previous) = deduped_roots.last() {
                        let same_location = roots_share_location(previous, &root);
                        if same_location
                            && (previous.root_kind != root.root_kind
                                || previous.flags != root.flags)
                        {
                            return invalid(
                                "conflicting root interpretations for one stack location",
                            );
                        }
                        if same_location
                            && previous.root_kind == root.root_kind
                            && previous.flags == root.flags
                        {
                            continue;
                        }
                    }
                    deduped_roots.push(root);
                }

                let root_count = u16::try_from(deduped_roots.len())
                    .map_err(|_| StackMapError::new("too many roots in one safepoint"))?;

                let mut callee_saved_root_mask = 0u16;
                for root in &deduped_roots {
                    if (root.flags & STACK_MAP_ROOT_FLAG_CALLEE_SAVED) == 0 {
                        continue;
                    }
                    if root.location_kind != StackMapLocationKind::Register {
                        return invalid("callee-saved flag requires a register root");
                    }
                    if root.register_id >= 16 {
                        return invalid("prototype only summarizes callee-saved registers 0-15");
                    }
                    callee_saved_root_mask |= 1u16 << root.register_id;
                }

                safepoints.push(SafepointRecord {
                    safepoint_id: safepoint.safepoint_id,
                    frame_size: safepoint.frame_size,
                    code_offset: safepoint.code_offset,
                    root_count,
                    callee_saved_root_mask,
                    roots: deduped_roots,
                });
            }

            code_ranges.push(AotCodeRangeRecord {
                function_id: function.function_id,
                begin_offset: function.begin_offset,
                end_offset: function.end_offset,
                unwind_record_id: function.unwind_record_id,
                first_safepoint_index: checked_u32(first_safepoint_index, "first safepoint index")?,
                safepoint_count: checked_u32(
                    safepoints.len() - first_safepoint_index,
                    "safepoint count",
                )?,
            });
        }

        let code_limit = spec
            .code_base
            .checked_add(usize::try_from(image_limit).expect("u32 always fits into usize"))
            .ok_or_else(|| StackMapError::new("normalized code limit overflows usize"))?;

        Ok(OwnedPublishedAotImage::new(PublishedAotImage {
            image_id: spec.image_id,
            abi_version: AOT_STACK_MAP_ABI_VERSION,
            metadata_layout_version: CURRENT_CODE_COMPATIBILITY_STAMP.metadata_layout_version,
            ir_compatibility_version: CURRENT_CODE_COMPATIBILITY_STAMP.ir_compatibility_version,
            code_epoch: 0,
            code_base: spec.code_base,
            code_limit,
            code_ranges,
            safepoints,
            debug_records: Vec::new(),
            unwind_image: None,
        }))
    }

    pub fn decode(emitted: &EmittedAotImage) -> Result<OwnedPublishedAotImage> {
        Self::decode_bytes(emitted.view())
    }

    pub fn decode_bytes(emitted_bytes: &[u8]) -> Result<OwnedPublishedAotImage> {
        let header = decode_header(emitted_bytes)?;

        let mut code_ranges =
            Vec::with_capacity(usize::try_from(header.code_range_count).unwrap_or(0));
        for index in 0..header.code_range_count {
            let offset =
                EMITTED_HEADER_SIZE + usize::try_from(index).unwrap_or(0) * EMITTED_CODE_RANGE_SIZE;
            code_ranges.push(AotCodeRangeRecord {
                function_id: read_u32(emitted_bytes, offset)?,
                begin_offset: read_u32(emitted_bytes, offset + 4)?,
                end_offset: read_u32(emitted_bytes, offset + 8)?,
                unwind_record_id: read_u32(emitted_bytes, offset + 12)?,
                first_safepoint_index: read_u32(emitted_bytes, offset + 16)?,
                safepoint_count: read_u32(emitted_bytes, offset + 20)?,
            });
        }

        let mut safepoints =
            Vec::with_capacity(usize::try_from(header.safepoint_count).unwrap_or(0));
        let safepoints_base = EMITTED_HEADER_SIZE
            + usize::try_from(header.code_range_count).unwrap_or(0) * EMITTED_CODE_RANGE_SIZE;
        for index in 0..header.safepoint_count {
            let offset =
                safepoints_base + usize::try_from(index).unwrap_or(0) * EMITTED_SAFEPOINT_SIZE;
            let first_root_index = read_u32(emitted_bytes, offset + 16)?;
            let root_count = read_u16(emitted_bytes, offset + 12)?;
            if u64::from(first_root_index) + u64::from(root_count) > u64::from(header.root_count) {
                return invalid("safepoint root span escapes the emitted root table");
            }
            safepoints.push(DecodedSafepointRecord {
                safepoint_id: read_u32(emitted_bytes, offset)?,
                frame_size: read_u32(emitted_bytes, offset + 4)?,
                code_offset: read_u32(emitted_bytes, offset + 8)?,
                root_count,
                callee_saved_root_mask: read_u16(emitted_bytes, offset + 14)?,
                root_begin: usize::try_from(first_root_index).expect("u32 fits into usize"),
            });
        }

        let mut roots = Vec::with_capacity(usize::try_from(header.root_count).unwrap_or(0));
        let roots_base = safepoints_base
            + usize::try_from(header.safepoint_count).unwrap_or(0) * EMITTED_SAFEPOINT_SIZE;
        for index in 0..header.root_count {
            let offset = roots_base + usize::try_from(index).unwrap_or(0) * EMITTED_ROOT_SIZE;
            let root = StackMapLocation {
                location_kind: decode_location_kind(
                    *emitted_bytes
                        .get(offset)
                        .ok_or_else(|| StackMapError::new("emitted image is truncated"))?,
                )?,
                root_kind: decode_root_kind(
                    *emitted_bytes
                        .get(offset + 1)
                        .ok_or_else(|| StackMapError::new("emitted image is truncated"))?,
                )?,
                register_id: read_u16(emitted_bytes, offset + 2)?,
                offset_or_index: read_i32(emitted_bytes, offset + 4)?,
                flags: read_u32(emitted_bytes, offset + 8)?,
            };
            validate_root_location(&root)?;
            roots.push(root);
        }

        let mut expected_first_root = 0usize;
        for safepoint in &safepoints {
            if safepoint.root_begin != expected_first_root {
                return invalid("emitted safepoints must use contiguous root spans");
            }
            expected_first_root += usize::from(safepoint.root_count);
        }
        if expected_first_root != roots.len() {
            return invalid("emitted image leaves orphaned roots outside safepoint spans");
        }

        let (debug_records, debug_trailer_end) =
            decode_debug_records(emitted_bytes, roots_base + roots.len() * EMITTED_ROOT_SIZE)?;

        let mut image_limit = 0u32;
        let mut previous_end = 0u32;
        let mut first_range = true;
        let mut expected_first_safepoint = 0usize;
        for code_range in &code_ranges {
            if code_range.end_offset <= code_range.begin_offset {
                return invalid("emitted code range must be non-empty");
            }
            if !first_range && code_range.begin_offset < previous_end {
                return invalid("emitted code ranges overlap");
            }
            if usize::try_from(code_range.first_safepoint_index).ok()
                != Some(expected_first_safepoint)
            {
                return invalid("emitted code ranges must use contiguous safepoint spans");
            }
            if u64::from(code_range.first_safepoint_index) + u64::from(code_range.safepoint_count)
                > u64::try_from(safepoints.len()).unwrap_or(u64::MAX)
            {
                return invalid(
                    "emitted code range references safepoints beyond the published table",
                );
            }

            first_range = false;
            previous_end = code_range.end_offset;
            image_limit = image_limit.max(code_range.end_offset);
            expected_first_safepoint +=
                usize::try_from(code_range.safepoint_count).unwrap_or(usize::MAX);

            let safepoint_begin =
                usize::try_from(code_range.first_safepoint_index).unwrap_or(usize::MAX);
            let safepoint_end =
                safepoint_begin + usize::try_from(code_range.safepoint_count).unwrap_or(usize::MAX);
            let mut previous_safepoint_offset = 0u32;
            let mut first_safepoint = true;
            for safepoint_index in safepoint_begin..safepoint_end {
                let safepoint = &safepoints[safepoint_index];
                if safepoint.code_offset < code_range.begin_offset
                    || safepoint.code_offset >= code_range.end_offset
                {
                    return invalid("emitted safepoint lies outside its owning code range");
                }
                if !first_safepoint && safepoint.code_offset <= previous_safepoint_offset {
                    return invalid("emitted safepoints must be sorted strictly by code offset");
                }
                previous_safepoint_offset = safepoint.code_offset;
                first_safepoint = false;

                let root_begin = safepoint.root_begin;
                let root_end = root_begin + usize::from(safepoint.root_count);
                let mut expected_callee_saved_mask = 0u16;
                let mut previous_root = None::<StackMapLocation>;
                for root in &roots[root_begin..root_end] {
                    if (root.flags & STACK_MAP_ROOT_FLAG_CALLEE_SAVED) != 0 {
                        if root.location_kind != StackMapLocationKind::Register {
                            return invalid("callee-saved flag requires a register root");
                        }
                        if root.register_id >= 16 {
                            return invalid(
                                "prototype only summarizes callee-saved registers 0-15",
                            );
                        }
                        expected_callee_saved_mask |= 1u16 << root.register_id;
                    }

                    if let Some(previous) = previous_root {
                        if roots_share_location(&previous, root)
                            && (previous.root_kind != root.root_kind
                                || previous.flags != root.flags)
                        {
                            return invalid(
                                "conflicting root interpretations for one stack location",
                            );
                        }
                        if roots_share_location(&previous, root)
                            && previous.root_kind == root.root_kind
                            && previous.flags == root.flags
                        {
                            return invalid("duplicate root record inside emitted safepoint");
                        }
                        if !root_less(&previous, root) {
                            return invalid("emitted roots must stay in normalized order");
                        }
                    }
                    previous_root = Some(*root);
                }
                if safepoint.callee_saved_root_mask != expected_callee_saved_mask {
                    return invalid(
                        "emitted callee-saved register summary does not match root flags",
                    );
                }
            }
        }
        if expected_first_safepoint != safepoints.len() {
            return invalid("emitted image leaves orphaned safepoints outside code ranges");
        }

        let expected_code_limit = header
            .code_base
            .checked_add(usize::try_from(image_limit).expect("u32 always fits into usize"))
            .ok_or_else(|| StackMapError::new("emitted code limit overflows uintptr_t"))?;
        if expected_code_limit != header.code_limit {
            return invalid("emitted code limit does not match the published code ranges");
        }

        let published_safepoints = safepoints
            .into_iter()
            .map(|safepoint| SafepointRecord {
                safepoint_id: safepoint.safepoint_id,
                frame_size: safepoint.frame_size,
                code_offset: safepoint.code_offset,
                root_count: safepoint.root_count,
                callee_saved_root_mask: safepoint.callee_saved_root_mask,
                roots: roots[safepoint.root_begin
                    ..safepoint.root_begin + usize::from(safepoint.root_count)]
                    .to_vec(),
            })
            .collect();

        let mut image = OwnedPublishedAotImage::new(PublishedAotImage {
            image_id: header.image_id,
            abi_version: header.abi_version,
            metadata_layout_version: header.metadata_layout_version,
            ir_compatibility_version: header.ir_compatibility_version,
            code_epoch: 0,
            code_base: header.code_base,
            code_limit: header.code_limit,
            code_ranges,
            safepoints: published_safepoints,
            debug_records: Vec::new(),
            unwind_image: None,
        });
        if !debug_records.is_empty() {
            image.set_debug_records(debug_records)?;
        }
        if debug_trailer_end < emitted_bytes.len() {
            image.set_unwind_records(decode_unwind_records(Some(
                &emitted_bytes[debug_trailer_end..],
            ))?)?;
        }
        Ok(image)
    }
}

pub struct AotImageEmitter;

impl AotImageEmitter {
    pub fn emit(spec: &ImageSpec) -> Result<EmittedAotImage> {
        let normalized = AotImageBuilder::normalize(spec)?;
        Self::emit_image(&normalized)
    }

    pub fn emit_image(image: &OwnedPublishedAotImage) -> Result<EmittedAotImage> {
        let published = image.image();

        let mut root_count = 0u32;
        for safepoint in &published.safepoints {
            root_count = root_count
                .checked_add(u32::from(safepoint.root_count))
                .ok_or_else(|| StackMapError::new("root count overflows emitted image size"))?;
        }

        let mut debug_location_count = 0u32;
        let mut debug_inline_frame_count = 0u32;
        let mut debug_string_bytes = 0usize;
        for record in &published.debug_records {
            debug_location_count = debug_location_count
                .checked_add(checked_u32(record.locations.len(), "debug locations")?)
                .ok_or_else(|| {
                    StackMapError::new("debug location count overflows emitted image size")
                })?;
            for location in &record.locations {
                debug_inline_frame_count = debug_inline_frame_count
                    .checked_add(checked_u32(
                        location.inline_frames.len(),
                        "debug inline frames",
                    )?)
                    .ok_or_else(|| {
                        StackMapError::new("debug inline-frame count overflows emitted image size")
                    })?;
                if let Some(frame) = &location.frame {
                    debug_string_bytes = checked_add(
                        checked_add(
                            debug_string_bytes,
                            frame.function_name.len(),
                            "debug string table",
                        )?,
                        frame.source_name.len(),
                        "debug string table",
                    )?;
                }
                for frame in &location.inline_frames {
                    debug_string_bytes = checked_add(
                        checked_add(
                            debug_string_bytes,
                            frame.frame.function_name.len(),
                            "debug string table",
                        )?,
                        frame.frame.source_name.len(),
                        "debug string table",
                    )?;
                }
            }
            debug_string_bytes = checked_add(
                checked_add(
                    debug_string_bytes,
                    record.function_name.len(),
                    "debug string table",
                )?,
                record.source_name.len(),
                "debug string table",
            )?;
        }
        let debug_trailer_size = if published.debug_records.is_empty() {
            0
        } else {
            checked_add(
                EMITTED_DEBUG_TRAILER_HEADER_SIZE,
                checked_add(
                    checked_multiply(
                        checked_u32(published.debug_records.len(), "debug records")?,
                        EMITTED_DEBUG_RECORD_SIZE,
                        "debug records",
                    )?,
                    checked_add(
                        checked_add(
                            checked_multiply(
                                debug_location_count,
                                EMITTED_DEBUG_LOCATION_SIZE,
                                "debug locations",
                            )?,
                            checked_multiply(
                                debug_inline_frame_count,
                                EMITTED_DEBUG_INLINE_FRAME_SIZE,
                                "debug inline frames",
                            )?,
                            "debug inline frames",
                        )?,
                        debug_string_bytes,
                        "debug string table",
                    )?,
                    "debug trailer payload",
                )?,
                "debug trailer",
            )?
        };

        let unwind_trailer_size = published
            .unwind_image
            .as_ref()
            .map(|bytes| bytes.len())
            .unwrap_or(0);
        let total_size = checked_add(
            checked_add(
                checked_add(
                    EMITTED_HEADER_SIZE,
                    checked_multiply(
                        checked_u32(published.code_ranges.len(), "code ranges")?,
                        EMITTED_CODE_RANGE_SIZE,
                        "code ranges",
                    )?,
                    "safepoint section",
                )?,
                checked_add(
                    checked_multiply(
                        checked_u32(published.safepoints.len(), "safepoints")?,
                        EMITTED_SAFEPOINT_SIZE,
                        "safepoints",
                    )?,
                    checked_multiply(root_count, EMITTED_ROOT_SIZE, "roots")?,
                    "root section",
                )?,
                "emitted image size",
            )?,
            debug_trailer_size,
            "emitted image size",
        )?;
        let total_size = checked_add(total_size, unwind_trailer_size, "emitted image size")?;

        let code_ranges_offset = checked_u32(EMITTED_HEADER_SIZE, "code-ranges offset")?;
        let safepoints_offset = checked_u32(
            checked_add(
                usize::try_from(code_ranges_offset).expect("u32 fits into usize"),
                checked_multiply(
                    checked_u32(published.code_ranges.len(), "code ranges")?,
                    EMITTED_CODE_RANGE_SIZE,
                    "code ranges",
                )?,
                "safepoint offset",
            )?,
            "safepoints offset",
        )?;
        let roots_offset = checked_u32(
            checked_add(
                usize::try_from(safepoints_offset).expect("u32 fits into usize"),
                checked_multiply(
                    checked_u32(published.safepoints.len(), "safepoints")?,
                    EMITTED_SAFEPOINT_SIZE,
                    "safepoints",
                )?,
                "root offset",
            )?,
            "roots offset",
        )?;

        let mut bytes = Vec::with_capacity(total_size);
        append_u32(&mut bytes, AOT_STACK_MAP_IMAGE_MAGIC);
        append_u32(&mut bytes, published.abi_version);
        append_u32(&mut bytes, published.metadata_layout_version);
        append_u32(&mut bytes, published.ir_compatibility_version);
        append_u64(&mut bytes, published.image_id);
        append_u64(
            &mut bytes,
            u64::try_from(published.code_base).map_err(|_| {
                StackMapError::new("published code base does not fit into emitted image")
            })?,
        );
        append_u64(
            &mut bytes,
            u64::try_from(published.code_limit).map_err(|_| {
                StackMapError::new("published code limit does not fit into emitted image")
            })?,
        );
        append_u32(
            &mut bytes,
            checked_u32(published.code_ranges.len(), "code ranges")?,
        );
        append_u32(
            &mut bytes,
            checked_u32(published.safepoints.len(), "safepoints")?,
        );
        append_u32(&mut bytes, root_count);
        append_u32(&mut bytes, code_ranges_offset);
        append_u32(&mut bytes, safepoints_offset);
        append_u32(&mut bytes, roots_offset);

        for code_range in &published.code_ranges {
            append_u32(&mut bytes, code_range.function_id);
            append_u32(&mut bytes, code_range.begin_offset);
            append_u32(&mut bytes, code_range.end_offset);
            append_u32(&mut bytes, code_range.unwind_record_id);
            append_u32(&mut bytes, code_range.first_safepoint_index);
            append_u32(&mut bytes, code_range.safepoint_count);
        }

        let mut first_root_index = 0u32;
        for safepoint in &published.safepoints {
            append_u32(&mut bytes, safepoint.safepoint_id);
            append_u32(&mut bytes, safepoint.frame_size);
            append_u32(&mut bytes, safepoint.code_offset);
            append_u16(&mut bytes, safepoint.root_count);
            append_u16(&mut bytes, safepoint.callee_saved_root_mask);
            append_u32(&mut bytes, first_root_index);
            first_root_index = first_root_index
                .checked_add(u32::from(safepoint.root_count))
                .ok_or_else(|| StackMapError::new("root count overflows emitted image size"))?;
        }

        for safepoint in &published.safepoints {
            for root in &safepoint.roots {
                let packed_kind = ((root.root_kind as u16) << 8) | (root.location_kind as u16);
                append_u16(&mut bytes, packed_kind);
                append_u16(&mut bytes, root.register_id);
                append_i32(&mut bytes, root.offset_or_index);
                append_u32(&mut bytes, root.flags);
            }
        }

        if !published.debug_records.is_empty() {
            append_u32(
                &mut bytes,
                checked_u32(published.debug_records.len(), "debug records")?,
            );
            append_u32(&mut bytes, debug_location_count);
            append_u32(&mut bytes, debug_inline_frame_count);
            append_u32(
                &mut bytes,
                checked_u32(debug_string_bytes, "debug string table")?,
            );

            let mut encoded_records = Vec::with_capacity(published.debug_records.len());
            let mut string_table = Vec::with_capacity(debug_string_bytes);
            let mut first_location_index = 0u32;
            for record in &published.debug_records {
                let function_name_offset = checked_u32(string_table.len(), "debug string table")?;
                string_table.extend_from_slice(record.function_name.as_bytes());
                let source_name_offset = checked_u32(string_table.len(), "debug string table")?;
                string_table.extend_from_slice(record.source_name.as_bytes());
                encoded_records.push((
                    record,
                    first_location_index,
                    function_name_offset,
                    checked_u32(record.function_name.len(), "debug function name length")?,
                    source_name_offset,
                    checked_u32(record.source_name.len(), "debug source name length")?,
                ));
                first_location_index = first_location_index
                    .checked_add(checked_u32(record.locations.len(), "debug locations")?)
                    .ok_or_else(|| {
                        StackMapError::new("debug location count overflows emitted image size")
                    })?;
            }
            let mut encoded_locations = Vec::with_capacity(debug_location_count as usize);
            let mut encoded_inline_frames = Vec::with_capacity(debug_inline_frame_count as usize);
            let mut first_inline_frame_index = 0u32;
            for record in &published.debug_records {
                for location in &record.locations {
                    let encoded_location = if let Some(frame) = &location.frame {
                        let function_name_offset =
                            checked_u32(string_table.len(), "debug string table")?;
                        string_table.extend_from_slice(frame.function_name.as_bytes());
                        let source_name_offset =
                            checked_u32(string_table.len(), "debug string table")?;
                        string_table.extend_from_slice(frame.source_name.as_bytes());
                        (
                            location,
                            frame.function_id.unwrap_or(EMITTED_DEBUG_NO_FUNCTION_ID),
                            frame.debug_record_id.unwrap_or(EMITTED_DEBUG_NO_RECORD_ID),
                            frame
                                .owner_script_id
                                .unwrap_or(EMITTED_DEBUG_NO_OWNER_SCRIPT_ID),
                            function_name_offset,
                            checked_u32(
                                frame.function_name.len(),
                                "debug frame function name length",
                            )?,
                            source_name_offset,
                            checked_u32(frame.source_name.len(), "debug frame source name length")?,
                            first_inline_frame_index,
                        )
                    } else {
                        (
                            location,
                            EMITTED_DEBUG_NO_FUNCTION_ID,
                            EMITTED_DEBUG_NO_RECORD_ID,
                            EMITTED_DEBUG_NO_OWNER_SCRIPT_ID,
                            0,
                            0,
                            0,
                            0,
                            first_inline_frame_index,
                        )
                    };
                    for frame in &location.inline_frames {
                        let function_name_offset =
                            checked_u32(string_table.len(), "debug string table")?;
                        string_table.extend_from_slice(frame.frame.function_name.as_bytes());
                        let source_name_offset =
                            checked_u32(string_table.len(), "debug string table")?;
                        string_table.extend_from_slice(frame.frame.source_name.as_bytes());
                        encoded_inline_frames.push((
                            frame,
                            frame
                                .frame
                                .function_id
                                .unwrap_or(EMITTED_DEBUG_NO_FUNCTION_ID),
                            frame
                                .frame
                                .debug_record_id
                                .unwrap_or(EMITTED_DEBUG_NO_RECORD_ID),
                            frame
                                .frame
                                .owner_script_id
                                .unwrap_or(EMITTED_DEBUG_NO_OWNER_SCRIPT_ID),
                            function_name_offset,
                            checked_u32(
                                frame.frame.function_name.len(),
                                "debug inline-frame function name length",
                            )?,
                            source_name_offset,
                            checked_u32(
                                frame.frame.source_name.len(),
                                "debug inline-frame source name length",
                            )?,
                        ));
                    }
                    first_inline_frame_index = first_inline_frame_index
                        .checked_add(checked_u32(
                            location.inline_frames.len(),
                            "debug inline frames",
                        )?)
                        .ok_or_else(|| {
                            StackMapError::new(
                                "debug inline-frame count overflows emitted image size",
                            )
                        })?;
                    encoded_locations.push(encoded_location);
                }
            }

            for (
                record,
                first_location_index,
                function_name_offset,
                function_name_len,
                source_name_offset,
                source_name_len,
            ) in &encoded_records
            {
                append_u32(&mut bytes, record.debug_record_id);
                append_u32(&mut bytes, record.function_id);
                append_u32(
                    &mut bytes,
                    record
                        .owner_script_id
                        .unwrap_or(EMITTED_DEBUG_NO_OWNER_SCRIPT_ID),
                );
                append_u32(&mut bytes, *first_location_index);
                append_u32(
                    &mut bytes,
                    checked_u32(record.locations.len(), "debug locations")?,
                );
                append_u32(&mut bytes, *function_name_offset);
                append_u32(&mut bytes, *function_name_len);
                append_u32(&mut bytes, *source_name_offset);
                append_u32(&mut bytes, *source_name_len);
            }

            for (
                location,
                function_id,
                debug_record_id,
                owner_script_id,
                function_name_offset,
                function_name_len,
                source_name_offset,
                source_name_len,
                inline_frame_begin,
            ) in &encoded_locations
            {
                append_u32(&mut bytes, location.code_offset);
                append_u32(&mut bytes, location.line);
                append_u32(&mut bytes, location.column);
                append_u32(&mut bytes, *function_id);
                append_u32(&mut bytes, *debug_record_id);
                append_u32(&mut bytes, *owner_script_id);
                append_u32(&mut bytes, *function_name_offset);
                append_u32(&mut bytes, *function_name_len);
                append_u32(&mut bytes, *source_name_offset);
                append_u32(&mut bytes, *source_name_len);
                append_u32(&mut bytes, *inline_frame_begin);
                append_u32(
                    &mut bytes,
                    checked_u32(location.inline_frames.len(), "debug inline frames")?,
                );
            }

            for (
                frame,
                function_id,
                debug_record_id,
                owner_script_id,
                function_name_offset,
                function_name_len,
                source_name_offset,
                source_name_len,
            ) in &encoded_inline_frames
            {
                append_u32(&mut bytes, *function_id);
                append_u32(&mut bytes, *debug_record_id);
                append_u32(&mut bytes, *owner_script_id);
                append_u32(&mut bytes, frame.line);
                append_u32(&mut bytes, frame.column);
                append_u32(&mut bytes, *function_name_offset);
                append_u32(&mut bytes, *function_name_len);
                append_u32(&mut bytes, *source_name_offset);
                append_u32(&mut bytes, *source_name_len);
            }

            bytes.extend_from_slice(&string_table);
        }
        if let Some(unwind_image) = &published.unwind_image {
            bytes.extend_from_slice(unwind_image);
        }

        if bytes.len() != total_size {
            return invalid("emitted image size does not match section counts");
        }

        Ok(EmittedAotImage::new(bytes))
    }
}

#[derive(Clone, Debug)]
pub struct AotImageRegistry {
    inner: Arc<Mutex<RegistryInner>>,
}

impl Default for AotImageRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl AotImageRegistry {
    pub fn new() -> Self {
        Self {
            inner: Arc::new(Mutex::new(RegistryInner::new())),
        }
    }

    pub fn publish(&self, spec: &ImageSpec) -> Result<Arc<OwnedPublishedAotImage>> {
        self.publish_owned(AotImageBuilder::normalize(spec)?)
    }

    pub fn publish_emitted(
        &self,
        emitted: &EmittedAotImage,
    ) -> Result<Arc<OwnedPublishedAotImage>> {
        self.publish_owned(AotImageBuilder::decode(emitted)?)
    }

    pub fn acquire_read(&self) -> ReaderTicket {
        let mut inner = self.lock_inner();
        let reader_id = inner.next_reader_id;
        inner.next_reader_id = inner.next_reader_id.saturating_add(1);
        let epoch = inner.current_epoch;
        inner.readers.insert(reader_id, epoch);
        ReaderTicket {
            registry: Arc::downgrade(&self.inner),
            reader_id,
        }
    }

    pub fn lookup(&self, pc: usize) -> LookupResult {
        let image = {
            let inner = self.lock_inner();
            let index = inner
                .active_images
                .partition_point(|image| image.code_limit() <= pc);
            let Some(image) = inner.active_images.get(index) else {
                return LookupResult::default();
            };
            if !image.contains_pc(pc) {
                return LookupResult::default();
            }
            Arc::clone(image)
        };

        let Some(code_range_index) = image.find_range_index(pc) else {
            return LookupResult::default();
        };
        let Some(safepoint_index) =
            image.find_safepoint_index(&image.image().code_ranges[code_range_index], pc)
        else {
            return LookupResult::default();
        };

        LookupResult {
            image: Some(image),
            pc: Some(pc),
            code_range_index: Some(code_range_index),
            safepoint_index: Some(safepoint_index),
        }
    }

    pub fn retire(&self, image_id: u64) -> Result<u32> {
        let mut inner = self.lock_inner();
        let Some(index) = inner
            .active_images
            .iter()
            .position(|image| image.image_id() == image_id)
        else {
            return invalid("cannot retire unknown active image");
        };

        inner.current_epoch = inner
            .current_epoch
            .checked_add(1)
            .ok_or_else(|| StackMapError::new("registry epoch overflow"))?;
        let image = inner.active_images.remove(index);
        let retired_epoch = inner.current_epoch;
        inner.retired_images.push(RetiredImage {
            image,
            retired_epoch,
        });
        Ok(inner.current_epoch)
    }

    pub fn sweep_retired(&self) -> usize {
        let mut inner = self.lock_inner();
        let reclaim_before_epoch = inner.minimum_reader_epoch().unwrap_or(u32::MAX);
        let before = inner.retired_images.len();
        inner
            .retired_images
            .retain(|retired| retired.retired_epoch >= reclaim_before_epoch);
        before - inner.retired_images.len()
    }

    pub fn active_count(&self) -> usize {
        self.lock_inner().active_images.len()
    }

    pub fn retired_count(&self) -> usize {
        self.lock_inner().retired_images.len()
    }

    pub fn publish_owned(
        &self,
        mut image: OwnedPublishedAotImage,
    ) -> Result<Arc<OwnedPublishedAotImage>> {
        if image.image().abi_version != AOT_STACK_MAP_ABI_VERSION {
            return invalid("unexpected stack-map ABI version");
        }
        validate_runtime_compatibility(
            image.image().metadata_layout_version,
            image.image().ir_compatibility_version,
        )?;

        let mut inner = self.lock_inner();
        if inner
            .active_images
            .iter()
            .any(|candidate| candidate.image_id() == image.image_id())
        {
            return invalid("duplicate image id in registry");
        }

        let insert_index = inner
            .active_images
            .partition_point(|candidate| candidate.code_base() < image.code_base());
        if insert_index > 0 {
            let previous = &inner.active_images[insert_index - 1];
            if previous.code_limit() > image.code_base() {
                return invalid("new image overlaps an already-published active image");
            }
        }
        if let Some(next) = inner.active_images.get(insert_index)
            && image.code_limit() > next.code_base()
        {
            return invalid("new image overlaps an already-published active image");
        }

        image.set_code_epoch(inner.current_epoch);
        let image = Arc::new(image);
        inner.active_images.insert(insert_index, Arc::clone(&image));
        Ok(image)
    }

    fn lock_inner(&self) -> MutexGuard<'_, RegistryInner> {
        match self.inner.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct LookupResult {
    pub image: Option<Arc<OwnedPublishedAotImage>>,
    pc: Option<usize>,
    code_range_index: Option<usize>,
    safepoint_index: Option<usize>,
}

impl LookupResult {
    pub fn is_hit(&self) -> bool {
        self.image.is_some() && self.safepoint_index.is_some()
    }

    pub fn code_range(&self) -> Option<&AotCodeRangeRecord> {
        let image = self.image.as_ref()?;
        let index = self.code_range_index?;
        image.image().code_ranges.get(index)
    }

    pub fn safepoint(&self) -> Option<&SafepointRecord> {
        let image = self.image.as_ref()?;
        let index = self.safepoint_index?;
        image.image().safepoints.get(index)
    }

    pub fn symbolized_frame(&self) -> Option<SymbolizedFrame> {
        let image = self.image.as_ref()?;
        let pc = self.pc?;
        image.symbolize_pc(pc)
    }
}

pub struct ReaderTicket {
    registry: Weak<Mutex<RegistryInner>>,
    reader_id: u64,
}

impl Default for ReaderTicket {
    fn default() -> Self {
        Self {
            registry: Weak::new(),
            reader_id: 0,
        }
    }
}

impl Drop for ReaderTicket {
    fn drop(&mut self) {
        if self.reader_id == 0 {
            return;
        }
        if let Some(registry) = self.registry.upgrade() {
            match registry.lock() {
                Ok(mut inner) => {
                    inner.readers.remove(&self.reader_id);
                }
                Err(poisoned) => {
                    poisoned.into_inner().readers.remove(&self.reader_id);
                }
            }
        }
        self.reader_id = 0;
        self.registry = Weak::new();
    }
}

#[derive(Debug)]
struct RegistryInner {
    active_images: Vec<Arc<OwnedPublishedAotImage>>,
    retired_images: Vec<RetiredImage>,
    readers: HashMap<u64, u32>,
    current_epoch: u32,
    next_reader_id: u64,
}

impl RegistryInner {
    fn new() -> Self {
        Self {
            active_images: Vec::new(),
            retired_images: Vec::new(),
            readers: HashMap::new(),
            current_epoch: 1,
            next_reader_id: 1,
        }
    }

    fn minimum_reader_epoch(&self) -> Option<u32> {
        self.readers.values().copied().min()
    }
}

#[derive(Debug)]
struct RetiredImage {
    #[allow(dead_code)]
    image: Arc<OwnedPublishedAotImage>,
    retired_epoch: u32,
}

#[derive(Debug)]
struct DecodedSafepointRecord {
    safepoint_id: u32,
    frame_size: u32,
    code_offset: u32,
    root_count: u16,
    callee_saved_root_mask: u16,
    root_begin: usize,
}

#[derive(Debug)]
struct DecodedDebugRecord {
    debug_record_id: u32,
    function_id: u32,
    owner_script_id: Option<u32>,
    location_begin: usize,
    location_count: usize,
    function_name_offset: usize,
    function_name_len: usize,
    source_name_offset: usize,
    source_name_len: usize,
}

#[derive(Debug)]
struct DecodedEmittedHeader {
    image_id: u64,
    abi_version: u32,
    metadata_layout_version: u32,
    ir_compatibility_version: u32,
    code_base: usize,
    code_limit: usize,
    code_range_count: u32,
    safepoint_count: u32,
    root_count: u32,
}

fn normalize_debug_records(
    image: &PublishedAotImage,
    mut debug_records: Vec<CodeDebugRecord>,
) -> Result<Vec<CodeDebugRecord>> {
    let function_ranges = image
        .code_ranges
        .iter()
        .map(|range| (range.function_id, (range.begin_offset, range.end_offset)))
        .collect::<HashMap<_, _>>();
    let mut seen_function_ids = HashSet::new();
    let mut seen_record_ids = HashSet::new();

    debug_records.sort_by_key(|record| (record.function_id, record.debug_record_id));
    for record in &mut debug_records {
        if !seen_function_ids.insert(record.function_id) {
            return invalid("debug records may not define one function more than once");
        }
        if !seen_record_ids.insert(record.debug_record_id) {
            return invalid("debug record ids must be unique within one published image");
        }
        if record.function_name.is_empty() {
            return invalid("debug records must carry a non-empty function name");
        }
        if record.source_name.is_empty() {
            return invalid("debug records must carry a non-empty source name");
        }
        let Some((begin_offset, end_offset)) = function_ranges.get(&record.function_id).copied()
        else {
            return invalid("debug record references unknown function id");
        };
        if record.locations.is_empty() {
            return invalid("debug records must carry at least one code location");
        }

        record
            .locations
            .sort_by_key(|location| location.code_offset);
        let mut deduped_locations: Vec<CodeDebugLocation> =
            Vec::with_capacity(record.locations.len());
        for location in &mut record.locations {
            if location.code_offset < begin_offset || location.code_offset >= end_offset {
                return invalid("debug location lies outside its owning function range");
            }
            if let Some(frame) = &mut location.frame {
                normalize_code_debug_frame(frame)?;
            }
            for frame in &mut location.inline_frames {
                normalize_code_debug_frame(&mut frame.frame)?;
            }
            if let Some(previous) = deduped_locations.last() {
                if previous.code_offset == location.code_offset {
                    if previous != location {
                        return invalid("conflicting debug locations share one code offset");
                    }
                    continue;
                }
            }
            deduped_locations.push(location.clone());
        }
        if deduped_locations
            .first()
            .map(|location| location.code_offset != begin_offset)
            .unwrap_or(true)
        {
            return invalid("debug records must start with the owning function entry offset");
        }
        record.locations = deduped_locations;
    }

    Ok(debug_records)
}

fn normalize_code_debug_frame(frame: &mut CodeDebugFrame) -> Result<()> {
    if frame.function_name.is_empty() {
        return invalid("debug frames must carry a non-empty function name");
    }
    if frame.source_name.is_empty() {
        return invalid("debug frames must carry a non-empty source name");
    }
    Ok(())
}

fn normalize_unwind_records(
    image: &PublishedAotImage,
    mut unwind_records: Vec<UnwindRecord>,
) -> Result<Vec<UnwindRecord>> {
    let expected_ids = image
        .code_ranges
        .iter()
        .map(|range| range.unwind_record_id)
        .collect::<HashSet<_>>();
    if expected_ids.is_empty() {
        return invalid("published image must define at least one unwind record id");
    }
    if unwind_records.is_empty() {
        return invalid("published image must carry unwind records for every code range");
    }

    unwind_records.sort_by_key(|record| record.unwind_record_id);
    let mut seen_ids = HashSet::new();
    for record in &mut unwind_records {
        if !expected_ids.contains(&record.unwind_record_id) {
            return invalid("unwind record references an unknown code range id");
        }
        if !seen_ids.insert(record.unwind_record_id) {
            return invalid("unwind record ids must be unique within one published image");
        }
        normalize_unwind_rule(&record.return_address)?;
        record
            .restored_registers
            .sort_by_key(|restore| restore.register_id);
        let mut seen_restores = HashSet::new();
        for restore in &record.restored_registers {
            if !seen_restores.insert(restore.register_id) {
                return invalid("unwind records may not restore one register more than once");
            }
            normalize_unwind_rule(&restore.rule)?;
        }
    }

    let missing = expected_ids
        .iter()
        .filter(|record_id| !seen_ids.contains(record_id))
        .copied()
        .collect::<Vec<_>>();
    if !missing.is_empty() {
        return invalid("published image is missing unwind metadata for one or more code ranges");
    }

    Ok(unwind_records)
}

fn normalize_unwind_rule(rule: &UnwindValueRule) -> Result<()> {
    match rule.kind {
        UnwindValueRuleKind::Register => {
            if rule.offset != 0 {
                return invalid("register-based unwind rules must not carry a stack offset");
            }
        }
        UnwindValueRuleKind::CfaOffset => {
            if rule.register_id != 0 {
                return invalid("CFA-relative unwind rules must not encode a register id");
            }
        }
    }
    Ok(())
}

fn encode_unwind_records(unwind_records: &[UnwindRecord]) -> Result<Vec<u8>> {
    let restore_count = unwind_records
        .iter()
        .map(|record| record.restored_registers.len())
        .sum::<usize>();
    let mut bytes = Vec::with_capacity(
        UNWIND_IMAGE_HEADER_SIZE
            + unwind_records.len() * UNWIND_IMAGE_RECORD_HEADER_SIZE
            + restore_count * UNWIND_IMAGE_RESTORE_SIZE,
    );
    append_u32(&mut bytes, UNWIND_IMAGE_MAGIC);
    append_u32(&mut bytes, UNWIND_IMAGE_ABI_VERSION);
    append_u32(
        &mut bytes,
        checked_u32(unwind_records.len(), "unwind records")?,
    );
    for record in unwind_records {
        append_u32(&mut bytes, record.unwind_record_id);
        append_u16(&mut bytes, record.cfa_base_register);
        append_u16(
            &mut bytes,
            u16::try_from(record.restored_registers.len()).map_err(|_| {
                StackMapError::new("too many restored registers in one unwind record")
            })?,
        );
        append_i32(&mut bytes, record.cfa_offset);
        encode_unwind_value_rule(&mut bytes, record.return_address);
        for restore in &record.restored_registers {
            append_u16(&mut bytes, restore.register_id);
            bytes.push(restore.rule.kind as u8);
            bytes.push(0);
            append_u16(&mut bytes, restore.rule.register_id);
            append_u16(&mut bytes, 0);
            append_i32(&mut bytes, restore.rule.offset);
        }
    }
    Ok(bytes)
}

pub fn decode_unwind_records(bytes: Option<&[u8]>) -> Result<Vec<UnwindRecord>> {
    let Some(bytes) = bytes else {
        return Ok(Vec::new());
    };
    if bytes.len() < UNWIND_IMAGE_HEADER_SIZE {
        return invalid("unwind image is smaller than the required header");
    }
    let magic = read_u32(bytes, 0)?;
    if magic != UNWIND_IMAGE_MAGIC {
        return invalid("unwind image magic does not match the ts4 unwind format");
    }
    let abi_version = read_u32(bytes, 4)?;
    if abi_version != UNWIND_IMAGE_ABI_VERSION {
        return invalid("unexpected unwind image ABI version");
    }
    let record_count = usize::try_from(read_u32(bytes, 8)?)
        .map_err(|_| StackMapError::new("unwind record count exceeds usize"))?;
    let mut offset = UNWIND_IMAGE_HEADER_SIZE;
    let mut records = Vec::with_capacity(record_count);
    for _ in 0..record_count {
        let record_offset = offset;
        let restore_count = usize::from(read_u16(bytes, record_offset + 6)?);
        let mut restored_registers = Vec::with_capacity(restore_count);
        let return_address = decode_unwind_value_rule(bytes, record_offset + 12)?;
        offset = offset
            .checked_add(UNWIND_IMAGE_RECORD_HEADER_SIZE)
            .ok_or_else(|| StackMapError::new("unwind image offset overflow"))?;
        for _ in 0..restore_count {
            restored_registers.push(UnwindRegisterRestore {
                register_id: read_u16(bytes, offset)?,
                rule: UnwindValueRule {
                    kind: decode_unwind_value_rule_kind(*bytes.get(offset + 2).ok_or_else(
                        || StackMapError::new("unwind image restore table is truncated"),
                    )?)?,
                    register_id: read_u16(bytes, offset + 4)?,
                    offset: read_i32(bytes, offset + 8)?,
                },
            });
            offset = offset
                .checked_add(UNWIND_IMAGE_RESTORE_SIZE)
                .ok_or_else(|| StackMapError::new("unwind image offset overflow"))?;
        }
        records.push(UnwindRecord {
            unwind_record_id: read_u32(bytes, record_offset)?,
            cfa_base_register: read_u16(bytes, record_offset + 4)?,
            cfa_offset: read_i32(bytes, record_offset + 8)?,
            return_address,
            restored_registers,
        });
    }
    if offset != bytes.len() {
        return invalid("unwind image leaves trailing bytes outside the decoded record table");
    }
    Ok(records)
}

fn find_unwind_record_address(
    bytes: Option<&[u8]>,
    unwind_record_id: u32,
) -> Result<Option<usize>> {
    let Some(bytes) = bytes else {
        return Ok(None);
    };
    let _ = decode_unwind_records(Some(bytes))?;
    let record_count = usize::try_from(read_u32(bytes, 8)?)
        .map_err(|_| StackMapError::new("unwind record count exceeds usize"))?;
    let mut offset = UNWIND_IMAGE_HEADER_SIZE;
    for _ in 0..record_count {
        let record_offset = offset;
        let record_id = read_u32(bytes, record_offset)?;
        let restore_count = usize::from(read_u16(bytes, record_offset + 6)?);
        if record_id == unwind_record_id {
            return Ok(Some(bytes.as_ptr() as usize + record_offset));
        }
        offset = offset
            .checked_add(UNWIND_IMAGE_RECORD_HEADER_SIZE)
            .and_then(|next| {
                next.checked_add(
                    restore_count
                        .checked_mul(UNWIND_IMAGE_RESTORE_SIZE)
                        .expect("validated unwind image restore span should fit"),
                )
            })
            .ok_or_else(|| StackMapError::new("unwind image offset overflow"))?;
    }
    Ok(None)
}

fn encode_unwind_value_rule(bytes: &mut Vec<u8>, rule: UnwindValueRule) {
    bytes.push(rule.kind as u8);
    bytes.push(0);
    append_u16(bytes, rule.register_id);
    append_i32(bytes, rule.offset);
}

fn decode_unwind_value_rule(bytes: &[u8], offset: usize) -> Result<UnwindValueRule> {
    Ok(UnwindValueRule {
        kind: decode_unwind_value_rule_kind(
            *bytes
                .get(offset)
                .ok_or_else(|| StackMapError::new("unwind image value rule is truncated"))?,
        )?,
        register_id: read_u16(bytes, offset + 2)?,
        offset: read_i32(bytes, offset + 4)?,
    })
}

fn decode_unwind_value_rule_kind(raw: u8) -> Result<UnwindValueRuleKind> {
    match raw {
        0 => Ok(UnwindValueRuleKind::Register),
        1 => Ok(UnwindValueRuleKind::CfaOffset),
        _ => invalid("unwind image contains an unknown unwind value-rule kind"),
    }
}

fn checked_multiply(count: u32, width: usize, field_name: &str) -> Result<usize> {
    usize::try_from(count)
        .ok()
        .and_then(|count| count.checked_mul(width))
        .ok_or_else(|| StackMapError::new(format!("{field_name} overflows emitted image size")))
}

fn checked_add(left: usize, right: usize, field_name: &str) -> Result<usize> {
    left.checked_add(right)
        .ok_or_else(|| StackMapError::new(format!("{field_name} overflows emitted image size")))
}

fn checked_u32(value: usize, field_name: &str) -> Result<u32> {
    u32::try_from(value).map_err(|_| StackMapError::new(format!("{field_name} exceeds u32 range")))
}

fn narrow_usize(value: u64, field_name: &str) -> Result<usize> {
    usize::try_from(value)
        .map_err(|_| StackMapError::new(format!("{field_name} does not fit into uintptr_t")))
}

fn append_u16(bytes: &mut Vec<u8>, value: u16) {
    bytes.extend_from_slice(&value.to_le_bytes());
}

fn append_u32(bytes: &mut Vec<u8>, value: u32) {
    bytes.extend_from_slice(&value.to_le_bytes());
}

fn append_i32(bytes: &mut Vec<u8>, value: i32) {
    bytes.extend_from_slice(&value.to_le_bytes());
}

fn append_u64(bytes: &mut Vec<u8>, value: u64) {
    bytes.extend_from_slice(&value.to_le_bytes());
}

fn read_u16(bytes: &[u8], offset: usize) -> Result<u16> {
    let end = offset
        .checked_add(2)
        .ok_or_else(|| StackMapError::new("emitted image is truncated"))?;
    let slice = bytes
        .get(offset..end)
        .ok_or_else(|| StackMapError::new("emitted image is truncated"))?;
    Ok(u16::from_le_bytes([slice[0], slice[1]]))
}

fn read_u32(bytes: &[u8], offset: usize) -> Result<u32> {
    let end = offset
        .checked_add(4)
        .ok_or_else(|| StackMapError::new("emitted image is truncated"))?;
    let slice = bytes
        .get(offset..end)
        .ok_or_else(|| StackMapError::new("emitted image is truncated"))?;
    Ok(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn read_i32(bytes: &[u8], offset: usize) -> Result<i32> {
    Ok(i32::from_le_bytes(read_u32(bytes, offset)?.to_le_bytes()))
}

fn read_u64(bytes: &[u8], offset: usize) -> Result<u64> {
    let end = offset
        .checked_add(8)
        .ok_or_else(|| StackMapError::new("emitted image is truncated"))?;
    let slice = bytes
        .get(offset..end)
        .ok_or_else(|| StackMapError::new("emitted image is truncated"))?;
    Ok(u64::from_le_bytes([
        slice[0], slice[1], slice[2], slice[3], slice[4], slice[5], slice[6], slice[7],
    ]))
}

fn decode_header(bytes: &[u8]) -> Result<DecodedEmittedHeader> {
    if bytes.len() < EMITTED_HEADER_SIZE {
        return invalid("emitted image is smaller than the required header");
    }

    let magic = read_u32(bytes, 0)?;
    if magic != AOT_STACK_MAP_IMAGE_MAGIC {
        return invalid("emitted image magic does not match the ts4 stack-map format");
    }

    let header = DecodedEmittedHeader {
        metadata_layout_version: read_u32(bytes, 8)?,
        ir_compatibility_version: read_u32(bytes, 12)?,
        image_id: read_u64(bytes, 16)?,
        abi_version: read_u32(bytes, 4)?,
        code_base: narrow_usize(read_u64(bytes, 24)?, "emitted code base")?,
        code_limit: narrow_usize(read_u64(bytes, 32)?, "emitted code limit")?,
        code_range_count: read_u32(bytes, 40)?,
        safepoint_count: read_u32(bytes, 44)?,
        root_count: read_u32(bytes, 48)?,
    };

    if header.abi_version != AOT_STACK_MAP_ABI_VERSION {
        return invalid("emitted image ABI version does not match the runtime");
    }
    validate_runtime_compatibility(
        header.metadata_layout_version,
        header.ir_compatibility_version,
    )?;
    if header.code_range_count == 0 {
        return invalid("emitted image must contain at least one code range");
    }
    if header.code_limit <= header.code_base {
        return invalid("emitted image must publish a non-empty code span");
    }

    let code_ranges_offset = read_u32(bytes, 52)?;
    let safepoints_offset = read_u32(bytes, 56)?;
    let roots_offset = read_u32(bytes, 60)?;

    let expected_code_ranges_offset = EMITTED_HEADER_SIZE;
    let expected_safepoints_offset = checked_add(
        expected_code_ranges_offset,
        checked_multiply(
            header.code_range_count,
            EMITTED_CODE_RANGE_SIZE,
            "code ranges",
        )?,
        "safepoint offset",
    )?;
    let expected_roots_offset = checked_add(
        expected_safepoints_offset,
        checked_multiply(header.safepoint_count, EMITTED_SAFEPOINT_SIZE, "safepoints")?,
        "root offset",
    )?;
    let expected_root_table_end = checked_add(
        expected_roots_offset,
        checked_multiply(header.root_count, EMITTED_ROOT_SIZE, "roots")?,
        "emitted image size",
    )?;

    if usize::try_from(code_ranges_offset).ok() != Some(expected_code_ranges_offset)
        || usize::try_from(safepoints_offset).ok() != Some(expected_safepoints_offset)
        || usize::try_from(roots_offset).ok() != Some(expected_roots_offset)
    {
        return invalid("emitted image uses unexpected section offsets");
    }
    if bytes.len() < expected_root_table_end {
        return invalid("emitted image size does not match section counts");
    }

    Ok(header)
}

fn decode_debug_records(bytes: &[u8], roots_end: usize) -> Result<(Vec<CodeDebugRecord>, usize)> {
    if bytes.len() == roots_end {
        return Ok((Vec::new(), roots_end));
    }
    if read_u32(bytes, roots_end)? == UNWIND_IMAGE_MAGIC {
        return Ok((Vec::new(), roots_end));
    }
    if bytes.len() < roots_end + EMITTED_DEBUG_TRAILER_HEADER_SIZE {
        return invalid("emitted debug-record trailer is truncated");
    }

    let debug_record_count = read_u32(bytes, roots_end)?;
    let debug_location_count = read_u32(bytes, roots_end + 4)?;
    let debug_inline_frame_count = read_u32(bytes, roots_end + 8)?;
    let string_table_size = usize::try_from(read_u32(bytes, roots_end + 12)?)
        .map_err(|_| StackMapError::new("debug string table exceeds usize"))?;
    let records_base = roots_end + EMITTED_DEBUG_TRAILER_HEADER_SIZE;
    let locations_base = checked_add(
        records_base,
        checked_multiply(
            debug_record_count,
            EMITTED_DEBUG_RECORD_SIZE,
            "debug records",
        )?,
        "debug locations offset",
    )?;
    let inline_frames_base = checked_add(
        locations_base,
        checked_multiply(
            debug_location_count,
            EMITTED_DEBUG_LOCATION_SIZE,
            "debug locations",
        )?,
        "debug inline-frame offset",
    )?;
    let strings_base = checked_add(
        inline_frames_base,
        checked_multiply(
            debug_inline_frame_count,
            EMITTED_DEBUG_INLINE_FRAME_SIZE,
            "debug inline frames",
        )?,
        "debug string-table offset",
    )?;
    let expected_total_size = checked_add(strings_base, string_table_size, "debug string table")?;
    if bytes.len() < expected_total_size {
        return invalid("emitted debug-record trailer size does not match section counts");
    }

    let mut locations = Vec::with_capacity(usize::try_from(debug_location_count).unwrap_or(0));
    let mut expected_first_inline_frame = 0usize;
    for index in 0..debug_location_count {
        let offset =
            locations_base + usize::try_from(index).unwrap_or(0) * EMITTED_DEBUG_LOCATION_SIZE;
        let function_id = read_u32(bytes, offset + 12)?;
        let debug_record_id = read_u32(bytes, offset + 16)?;
        let owner_script_id = read_u32(bytes, offset + 20)?;
        let function_name_offset = usize::try_from(read_u32(bytes, offset + 24)?)
            .map_err(|_| StackMapError::new("debug string offset exceeds usize"))?;
        let function_name_len = usize::try_from(read_u32(bytes, offset + 28)?)
            .map_err(|_| StackMapError::new("debug string length exceeds usize"))?;
        let source_name_offset = usize::try_from(read_u32(bytes, offset + 32)?)
            .map_err(|_| StackMapError::new("debug string offset exceeds usize"))?;
        let source_name_len = usize::try_from(read_u32(bytes, offset + 36)?)
            .map_err(|_| StackMapError::new("debug string length exceeds usize"))?;
        let inline_frame_begin = usize::try_from(read_u32(bytes, offset + 40)?)
            .map_err(|_| StackMapError::new("debug inline-frame span exceeds usize"))?;
        let inline_frame_count = usize::try_from(read_u32(bytes, offset + 44)?)
            .map_err(|_| StackMapError::new("debug inline-frame span exceeds usize"))?;
        let inline_frame_end = inline_frame_begin
            .checked_add(inline_frame_count)
            .ok_or_else(|| StackMapError::new("debug inline-frame span overflows"))?;
        if inline_frame_end > usize::try_from(debug_inline_frame_count).unwrap_or(0) {
            return invalid("debug inline-frame span escapes the emitted inline-frame table");
        }
        if inline_frame_begin != expected_first_inline_frame {
            return invalid("emitted debug locations must use contiguous inline-frame spans");
        }
        let frame = if function_id == EMITTED_DEBUG_NO_FUNCTION_ID
            && debug_record_id == EMITTED_DEBUG_NO_RECORD_ID
            && owner_script_id == EMITTED_DEBUG_NO_OWNER_SCRIPT_ID
            && function_name_len == 0
            && source_name_len == 0
        {
            None
        } else {
            Some(CodeDebugFrame {
                function_id: decode_optional_function_id(function_id),
                debug_record_id: decode_optional_record_id(debug_record_id),
                function_name: decode_debug_string(
                    bytes,
                    strings_base,
                    string_table_size,
                    function_name_offset,
                    function_name_len,
                )?,
                source_name: decode_debug_string(
                    bytes,
                    strings_base,
                    string_table_size,
                    source_name_offset,
                    source_name_len,
                )?,
                owner_script_id: decode_optional_owner_script_id(owner_script_id),
            })
        };
        let inline_frames = decode_inline_frames(
            bytes,
            inline_frames_base,
            strings_base,
            string_table_size,
            inline_frame_begin,
            inline_frame_count,
        )?;
        locations.push(CodeDebugLocation {
            code_offset: read_u32(bytes, offset)?,
            line: read_u32(bytes, offset + 4)?,
            column: read_u32(bytes, offset + 8)?,
            frame,
            inline_frames,
        });
        expected_first_inline_frame = inline_frame_end;
    }
    if expected_first_inline_frame != usize::try_from(debug_inline_frame_count).unwrap_or(0) {
        return invalid("emitted image leaves orphaned inline frames outside location spans");
    }

    let mut decoded_records = Vec::with_capacity(usize::try_from(debug_record_count).unwrap_or(0));
    for index in 0..debug_record_count {
        let offset = records_base + usize::try_from(index).unwrap_or(0) * EMITTED_DEBUG_RECORD_SIZE;
        let owner_script_id = read_u32(bytes, offset + 8)?;
        decoded_records.push(DecodedDebugRecord {
            debug_record_id: read_u32(bytes, offset)?,
            function_id: read_u32(bytes, offset + 4)?,
            owner_script_id: if owner_script_id == EMITTED_DEBUG_NO_OWNER_SCRIPT_ID {
                None
            } else {
                Some(owner_script_id)
            },
            location_begin: usize::try_from(read_u32(bytes, offset + 12)?)
                .map_err(|_| StackMapError::new("debug location span exceeds usize"))?,
            location_count: usize::try_from(read_u32(bytes, offset + 16)?)
                .map_err(|_| StackMapError::new("debug location span exceeds usize"))?,
            function_name_offset: usize::try_from(read_u32(bytes, offset + 20)?)
                .map_err(|_| StackMapError::new("debug string offset exceeds usize"))?,
            function_name_len: usize::try_from(read_u32(bytes, offset + 24)?)
                .map_err(|_| StackMapError::new("debug string length exceeds usize"))?,
            source_name_offset: usize::try_from(read_u32(bytes, offset + 28)?)
                .map_err(|_| StackMapError::new("debug string offset exceeds usize"))?,
            source_name_len: usize::try_from(read_u32(bytes, offset + 32)?)
                .map_err(|_| StackMapError::new("debug string length exceeds usize"))?,
        });
    }

    let mut expected_first_location = 0usize;
    let mut debug_records = Vec::with_capacity(decoded_records.len());
    for record in decoded_records {
        if record.location_begin != expected_first_location {
            return invalid("emitted debug records must use contiguous location spans");
        }
        let location_end = record
            .location_begin
            .checked_add(record.location_count)
            .ok_or_else(|| StackMapError::new("debug location span overflows"))?;
        if location_end > locations.len() {
            return invalid("debug record location span escapes the emitted debug-location table");
        }
        debug_records.push(CodeDebugRecord {
            debug_record_id: record.debug_record_id,
            function_id: record.function_id,
            function_name: decode_debug_string(
                bytes,
                strings_base,
                string_table_size,
                record.function_name_offset,
                record.function_name_len,
            )?,
            source_name: decode_debug_string(
                bytes,
                strings_base,
                string_table_size,
                record.source_name_offset,
                record.source_name_len,
            )?,
            owner_script_id: record.owner_script_id,
            locations: locations[record.location_begin..location_end].to_vec(),
        });
        expected_first_location = location_end;
    }
    if expected_first_location != locations.len() {
        return invalid("emitted image leaves orphaned debug locations outside debug-record spans");
    }

    Ok((debug_records, expected_total_size))
}

fn decode_debug_string(
    bytes: &[u8],
    strings_base: usize,
    string_table_size: usize,
    offset: usize,
    len: usize,
) -> Result<String> {
    let end = offset
        .checked_add(len)
        .ok_or_else(|| StackMapError::new("debug string range overflows"))?;
    if end > string_table_size {
        return invalid("debug string range escapes the emitted string table");
    }

    let begin = strings_base
        .checked_add(offset)
        .ok_or_else(|| StackMapError::new("debug string offset overflows"))?;
    let end = strings_base
        .checked_add(end)
        .ok_or_else(|| StackMapError::new("debug string end overflows"))?;
    let slice = bytes
        .get(begin..end)
        .ok_or_else(|| StackMapError::new("debug string range is truncated"))?;
    std::str::from_utf8(slice)
        .map(str::to_owned)
        .map_err(|_| StackMapError::new("debug strings must be valid UTF-8"))
}

fn decode_inline_frames(
    bytes: &[u8],
    inline_frames_base: usize,
    strings_base: usize,
    string_table_size: usize,
    begin: usize,
    count: usize,
) -> Result<Vec<CodeInlineFrame>> {
    let mut frames = Vec::with_capacity(count);
    for index in begin..begin + count {
        let offset = inline_frames_base + index * EMITTED_DEBUG_INLINE_FRAME_SIZE;
        let function_id = read_u32(bytes, offset)?;
        let debug_record_id = read_u32(bytes, offset + 4)?;
        let owner_script_id = read_u32(bytes, offset + 8)?;
        let line = read_u32(bytes, offset + 12)?;
        let column = read_u32(bytes, offset + 16)?;
        let function_name_offset = usize::try_from(read_u32(bytes, offset + 20)?)
            .map_err(|_| StackMapError::new("debug string offset exceeds usize"))?;
        let function_name_len = usize::try_from(read_u32(bytes, offset + 24)?)
            .map_err(|_| StackMapError::new("debug string length exceeds usize"))?;
        let source_name_offset = usize::try_from(read_u32(bytes, offset + 28)?)
            .map_err(|_| StackMapError::new("debug string offset exceeds usize"))?;
        let source_name_len = usize::try_from(read_u32(bytes, offset + 32)?)
            .map_err(|_| StackMapError::new("debug string length exceeds usize"))?;
        frames.push(CodeInlineFrame {
            frame: CodeDebugFrame {
                function_id: decode_optional_function_id(function_id),
                debug_record_id: decode_optional_record_id(debug_record_id),
                function_name: decode_debug_string(
                    bytes,
                    strings_base,
                    string_table_size,
                    function_name_offset,
                    function_name_len,
                )?,
                source_name: decode_debug_string(
                    bytes,
                    strings_base,
                    string_table_size,
                    source_name_offset,
                    source_name_len,
                )?,
                owner_script_id: decode_optional_owner_script_id(owner_script_id),
            },
            line,
            column,
        });
    }
    Ok(frames)
}

fn decode_optional_function_id(value: u32) -> Option<u32> {
    (value != EMITTED_DEBUG_NO_FUNCTION_ID).then_some(value)
}

fn decode_optional_record_id(value: u32) -> Option<u32> {
    (value != EMITTED_DEBUG_NO_RECORD_ID).then_some(value)
}

fn decode_optional_owner_script_id(value: u32) -> Option<u32> {
    (value != EMITTED_DEBUG_NO_OWNER_SCRIPT_ID).then_some(value)
}

fn validate_root_location(root: &StackMapLocation) -> Result<()> {
    if (root.flags & STACK_MAP_ROOT_FLAG_DERIVED_POINTER) != 0 {
        return invalid("derived pointers may not survive a safepoint");
    }
    if root.location_kind != StackMapLocationKind::Register && root.register_id != 0 {
        return invalid("non-register roots must not encode a register id");
    }
    Ok(())
}

fn roots_share_location(left: &StackMapLocation, right: &StackMapLocation) -> bool {
    left.location_kind == right.location_kind
        && left.register_id == right.register_id
        && left.offset_or_index == right.offset_or_index
}

fn root_sort_key(root: &StackMapLocation) -> (u8, u16, i32, u8, u32) {
    (
        root.location_kind as u8,
        root.register_id,
        root.offset_or_index,
        root.root_kind as u8,
        root.flags,
    )
}

fn root_less(left: &StackMapLocation, right: &StackMapLocation) -> bool {
    root_sort_key(left) < root_sort_key(right)
}

fn decode_location_kind(raw: u8) -> Result<StackMapLocationKind> {
    match raw {
        0 => Ok(StackMapLocationKind::CfaOffset),
        1 => Ok(StackMapLocationKind::FrameBaseOffset),
        2 => Ok(StackMapLocationKind::Register),
        _ => invalid("emitted image contains an unknown stack-map location kind"),
    }
}

fn decode_root_kind(raw: u8) -> Result<StackMapRootKind> {
    match raw {
        0 => Ok(StackMapRootKind::TaggedValue),
        1 => Ok(StackMapRootKind::HeapObject),
        2 => Ok(StackMapRootKind::EnvironmentObject),
        3 => Ok(StackMapRootKind::FrameHandleValue),
        _ => invalid("emitted image contains an unknown stack-map root kind"),
    }
}
