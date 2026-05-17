#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CodeCompatibilityStamp {
    pub metadata_layout_version: u32,
    pub ir_compatibility_version: u32,
}

pub const CURRENT_METADATA_LAYOUT_VERSION: u32 = 7;
pub const CURRENT_IR_COMPATIBILITY_VERSION: u32 = 1;
pub const CURRENT_CODE_COMPATIBILITY_STAMP: CodeCompatibilityStamp = CodeCompatibilityStamp {
    metadata_layout_version: CURRENT_METADATA_LAYOUT_VERSION,
    ir_compatibility_version: CURRENT_IR_COMPATIBILITY_VERSION,
};

pub const fn current_code_compatibility_stamp() -> CodeCompatibilityStamp {
    CURRENT_CODE_COMPATIBILITY_STAMP
}

impl Default for CodeCompatibilityStamp {
    fn default() -> Self {
        CURRENT_CODE_COMPATIBILITY_STAMP
    }
}
