//! The mode as you choose it, which tells auto in the sandbox from auto
//! without it.

use crate::record::PermissionMode;

/// What you can switch to: a mode, auto's commands running in the sandbox,
/// or auto without it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModeChoice {
    /// The mode, with the sandbox on.
    Mode(PermissionMode),
    /// `auto (no sandbox)`: auto runs commands as you, without asking.
    AutoWithoutSandbox,
}

impl ModeChoice {
    /// The mode calls are decided in.
    #[must_use]
    pub const fn mode(self) -> PermissionMode {
        match self {
            Self::Mode(mode) => mode,
            Self::AutoWithoutSandbox => PermissionMode::Auto,
        }
    }
}

impl From<PermissionMode> for ModeChoice {
    fn from(mode: PermissionMode) -> Self {
        Self::Mode(mode)
    }
}
