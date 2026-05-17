use std::fmt;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum TargetArch {
    X86_64,
    Aarch64,
    RiscV64,
}

impl TargetArch {
    pub const fn rust_component(self) -> &'static str {
        match self {
            Self::X86_64 => "x86_64",
            Self::Aarch64 => "aarch64",
            Self::RiscV64 => "riscv64gc",
        }
    }

    pub const fn requires_explicit_instruction_cache_flush(self) -> bool {
        matches!(self, Self::Aarch64)
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "x86_64" | "amd64" => Some(Self::X86_64),
            "aarch64" | "arm64" => Some(Self::Aarch64),
            "riscv64" | "riscv64gc" | "risc-v64" => Some(Self::RiscV64),
            _ => None,
        }
    }
}

impl fmt::Display for TargetArch {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.rust_component())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum TargetOs {
    MacOs,
    Linux,
    Windows,
}

impl TargetOs {
    pub const fn display_name(self) -> &'static str {
        match self {
            Self::MacOs => "macOS",
            Self::Linux => "Linux",
            Self::Windows => "Windows",
        }
    }

    pub const fn rust_triple_suffix(self) -> &'static str {
        match self {
            Self::MacOs => "apple-darwin",
            Self::Linux => "unknown-linux-gnu",
            Self::Windows => "pc-windows-msvc",
        }
    }

    pub const fn host_event_backend(self) -> &'static str {
        match self {
            Self::MacOs => "kqueue",
            Self::Linux => "epoll",
            Self::Windows => "IOCP",
        }
    }

    pub fn parse_host_name(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "macos" => Some(Self::MacOs),
            "linux" => Some(Self::Linux),
            "windows" => Some(Self::Windows),
            _ => None,
        }
    }
}

impl fmt::Display for TargetOs {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.display_name())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InstalledCodeSupport {
    Ready,
    ReadyWithExplicitInstructionCacheFlush,
    Planned(&'static str),
}

impl InstalledCodeSupport {
    pub const fn summary(self) -> &'static str {
        match self {
            Self::Ready => "ready",
            Self::ReadyWithExplicitInstructionCacheFlush => "ready; explicit icache flush",
            Self::Planned(reason) => reason,
        }
    }

    pub const fn is_ready(self) -> bool {
        !matches!(self, Self::Planned(_))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct CompilerTarget {
    arch: TargetArch,
    os: TargetOs,
}

impl CompilerTarget {
    pub const fn new(arch: TargetArch, os: TargetOs) -> Self {
        Self { arch, os }
    }

    pub const fn arch(self) -> TargetArch {
        self.arch
    }

    pub const fn os(self) -> TargetOs {
        self.os
    }

    pub const fn rust_triple(self) -> &'static str {
        match (self.arch, self.os) {
            (TargetArch::X86_64, TargetOs::MacOs) => "x86_64-apple-darwin",
            (TargetArch::Aarch64, TargetOs::MacOs) => "aarch64-apple-darwin",
            (TargetArch::RiscV64, TargetOs::MacOs) => "riscv64-apple-darwin",
            (TargetArch::X86_64, TargetOs::Linux) => "x86_64-unknown-linux-gnu",
            (TargetArch::Aarch64, TargetOs::Linux) => "aarch64-unknown-linux-gnu",
            (TargetArch::RiscV64, TargetOs::Linux) => "riscv64gc-unknown-linux-gnu",
            (TargetArch::X86_64, TargetOs::Windows) => "x86_64-pc-windows-msvc",
            (TargetArch::Aarch64, TargetOs::Windows) => "aarch64-pc-windows-msvc",
            (TargetArch::RiscV64, TargetOs::Windows) => "riscv64-pc-windows-msvc",
        }
    }

    pub const fn host_event_backend(self) -> &'static str {
        self.os.host_event_backend()
    }

    pub const fn installed_code_support(self) -> InstalledCodeSupport {
        if matches!(self.arch, TargetArch::RiscV64) {
            return InstalledCodeSupport::Planned(
                "planned; riscv64 installed-code support is not implemented",
            );
        }
        if self.arch.requires_explicit_instruction_cache_flush() {
            return InstalledCodeSupport::ReadyWithExplicitInstructionCacheFlush;
        }
        InstalledCodeSupport::Ready
    }

    pub const fn requires_explicit_instruction_cache_flush(self) -> bool {
        matches!(
            self.installed_code_support(),
            InstalledCodeSupport::ReadyWithExplicitInstructionCacheFlush
        )
    }

    pub fn parse_rust_triple(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "x86_64-apple-darwin" => Some(Self::new(TargetArch::X86_64, TargetOs::MacOs)),
            "aarch64-apple-darwin" => Some(Self::new(TargetArch::Aarch64, TargetOs::MacOs)),
            "riscv64-apple-darwin" => Some(Self::new(TargetArch::RiscV64, TargetOs::MacOs)),
            "x86_64-unknown-linux-gnu" => Some(Self::new(TargetArch::X86_64, TargetOs::Linux)),
            "aarch64-unknown-linux-gnu" => Some(Self::new(TargetArch::Aarch64, TargetOs::Linux)),
            "riscv64gc-unknown-linux-gnu" => {
                Some(Self::new(TargetArch::RiscV64, TargetOs::Linux))
            }
            "x86_64-pc-windows-msvc" => Some(Self::new(TargetArch::X86_64, TargetOs::Windows)),
            "aarch64-pc-windows-msvc" => Some(Self::new(TargetArch::Aarch64, TargetOs::Windows)),
            "riscv64-pc-windows-msvc" => {
                Some(Self::new(TargetArch::RiscV64, TargetOs::Windows))
            }
            _ => None,
        }
    }

    pub fn from_host_components(arch: &str, os: &str) -> Option<Self> {
        let arch = TargetArch::parse(arch)?;
        let os = TargetOs::parse_host_name(os)?;
        Some(Self::new(arch, os))
    }
}

impl fmt::Display for CompilerTarget {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.rust_triple())
    }
}

const FIRST_CLASS_COMPILER_TARGETS: [CompilerTarget; 6] = [
    CompilerTarget::new(TargetArch::X86_64, TargetOs::MacOs),
    CompilerTarget::new(TargetArch::Aarch64, TargetOs::MacOs),
    CompilerTarget::new(TargetArch::X86_64, TargetOs::Linux),
    CompilerTarget::new(TargetArch::Aarch64, TargetOs::Linux),
    CompilerTarget::new(TargetArch::X86_64, TargetOs::Windows),
    CompilerTarget::new(TargetArch::Aarch64, TargetOs::Windows),
];

pub fn supported_compiler_targets() -> &'static [CompilerTarget] {
    &FIRST_CLASS_COMPILER_TARGETS
}

pub fn host_compiler_target() -> Option<CompilerTarget> {
    CompilerTarget::from_host_components(std::env::consts::ARCH, std::env::consts::OS)
}

pub fn host_target_display_triple() -> String {
    match host_compiler_target() {
        Some(target) => target.rust_triple().to_string(),
        None => format!(
            "{}-unknown-{}",
            std::env::consts::ARCH,
            std::env::consts::OS
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::{
        CompilerTarget, InstalledCodeSupport, TargetArch, TargetOs, host_compiler_target,
        supported_compiler_targets,
    };

    #[test]
    fn supported_targets_cover_first_class_matrix() {
        let supported = supported_compiler_targets();
        assert_eq!(supported.len(), 6);
        assert_eq!(
            supported[0],
            CompilerTarget::new(TargetArch::X86_64, TargetOs::MacOs)
        );
        assert_eq!(
            supported[5],
            CompilerTarget::new(TargetArch::Aarch64, TargetOs::Windows)
        );
    }

    #[test]
    fn target_triples_round_trip() {
        for &target in supported_compiler_targets() {
            assert_eq!(
                CompilerTarget::parse_rust_triple(target.rust_triple()),
                Some(target)
            );
        }
    }

    #[test]
    fn installed_code_support_tracks_ready_matrix() {
        let aarch64_macos = CompilerTarget::new(TargetArch::Aarch64, TargetOs::MacOs);
        assert_eq!(
            aarch64_macos.installed_code_support(),
            InstalledCodeSupport::ReadyWithExplicitInstructionCacheFlush
        );
        let x64_linux = CompilerTarget::new(TargetArch::X86_64, TargetOs::Linux);
        assert_eq!(
            x64_linux.installed_code_support(),
            InstalledCodeSupport::Ready
        );
        let x64_windows = CompilerTarget::new(TargetArch::X86_64, TargetOs::Windows);
        assert_eq!(
            x64_windows.installed_code_support(),
            InstalledCodeSupport::Ready
        );
        assert!(
            supported_compiler_targets()
                .iter()
                .all(|target| target.installed_code_support().is_ready())
        );
    }

    #[test]
    fn host_target_is_first_class_when_recognized() {
        if let Some(host) = host_compiler_target() {
            if matches!(host.arch(), TargetArch::RiscV64) {
                assert!(!supported_compiler_targets().contains(&host));
            } else {
                assert!(supported_compiler_targets().contains(&host));
            }
        }
    }

    #[test]
    fn riscv64_targets_round_trip_but_stay_non_first_class() {
        let linux = CompilerTarget::new(TargetArch::RiscV64, TargetOs::Linux);
        assert_eq!(linux.rust_triple(), "riscv64gc-unknown-linux-gnu");
        assert_eq!(CompilerTarget::parse_rust_triple(linux.rust_triple()), Some(linux));
        assert_eq!(
            linux.installed_code_support(),
            InstalledCodeSupport::Planned("planned; riscv64 installed-code support is not implemented")
        );
        assert!(!supported_compiler_targets().contains(&linux));
    }
}
