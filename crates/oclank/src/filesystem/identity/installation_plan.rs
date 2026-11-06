//! Binary installation recipes select finite lookup slots without establishing native or policy authority.

use oclank_core::permissions::{CommandSelectorError, LiteralCommandSelector};

/// The additional metadata restriction required by a program's code-owned templates.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum MetadataClass {
    /// Set-ID bits must both be clear because the program has read templates.
    Read,
    /// Set-ID executables remain supported for these deny-only programs.
    DenyOnly,
}

/// One fixed lookup, not a native observation or a credential-screening exemption.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct InstallationSlot {
    program: Program,
    literal: &'static str,
}

impl InstallationSlot {
    /// Returns the binary recipe identity, never a caller-provided program label.
    pub(crate) const fn program(self) -> Program {
        self.program
    }

    /// Validates the static lookup for the current literal-selector grammar.
    ///
    /// # Errors
    ///
    /// Refuses a code-owned lookup if it no longer satisfies the selector contract.
    pub(crate) fn literal(self) -> Result<LiteralCommandSelector<'static>, CommandSelectorError> {
        LiteralCommandSelector::compile(self.literal)
    }
}

macro_rules! installation_programs {
    ($($program:ident => $name:literal, $class:ident;)*) => {
        /// Binary program recipes, without an ABI association or current installation proof.
        #[derive(Clone, Copy, Debug, Eq, PartialEq)]
        pub(crate) enum Program { $($program,)* }

        impl Program {
            /// Returns the exact required dispatch name for this recipe.
            pub(crate) const fn name(self) -> &'static str {
                match self { $(Self::$program => $name,)* }
            }

            /// Returns the recipe's required metadata class, not a permission decision.
            pub(crate) const fn metadata_class(self) -> MetadataClass {
                match self { $(Self::$program => MetadataClass::$class,)* }
            }

            const fn slots(self) -> [InstallationSlot; 3] {
                let literals = match self {
                    $(Self::$program => [
                        concat!("/usr/local/bin/", $name),
                        concat!("/usr/bin/", $name),
                        concat!("/bin/", $name),
                    ],)*
                };
                [
                    InstallationSlot { program: self, literal: literals[0] },
                    InstallationSlot { program: self, literal: literals[1] },
                    InstallationSlot { program: self, literal: literals[2] },
                ]
            }
        }

        const PROGRAMS: [Program; 23] = [$(Program::$program,)*];
    };
}

installation_programs! {
    Git => "git", Read;
    Ls => "ls", Read;
    Rg => "rg", Read;
    Grep => "grep", Read;
    Find => "find", Read;
    Wc => "wc", Read;
    Head => "head", Read;
    Tail => "tail", Read;
    Cat => "cat", Read;
    File => "file", Read;
    Pwd => "pwd", Read;
    Uname => "uname", Read;
    Which => "which", Read;
    Env => "env", Read;
    Cargo => "cargo", Read;
    Rm => "rm", DenyOnly;
    Sudo => "sudo", DenyOnly;
    Su => "su", DenyOnly;
    Doas => "doas", DenyOnly;
    Chmod => "chmod", DenyOnly;
    Chown => "chown", DenyOnly;
    Curl => "curl", DenyOnly;
    Wget => "wget", DenyOnly;
}

/// Visits every program and all three fixed lookup slots in their code-owned order.
///
/// Slot cardinality is catalog data, not an input budget. No environment, configured root,
/// filesystem, current installation, program association or built-in factory is consulted.
pub(crate) fn slots() -> impl Iterator<Item = InstallationSlot> {
    PROGRAMS.into_iter().flat_map(Program::slots)
}

#[cfg(test)]
mod tests;
