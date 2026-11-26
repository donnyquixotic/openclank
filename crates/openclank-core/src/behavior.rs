//! Shared literal behavior for the current implementer role and normal style.
//! Tool availability and permission enforcement remain session boundaries.

use crate::provider::SystemBlock;

const SYSTEM: &str = include_str!("behavior/system.txt");
const IMPLEMENTER: &str =
    "Complete the user's task using focused changes and the verification contract.";
const NORMAL: &str =
    "Give brief progress when useful and a concise result with verification and limitations.";

/// Builds the model-independent behavior prefix used by both session frontends.
#[must_use]
pub fn implementer_prefix() -> Vec<SystemBlock> {
    vec![
        SystemBlock {
            text: SYSTEM.to_owned(),
            cache_boundary: false,
        },
        SystemBlock {
            text: format!("{IMPLEMENTER}\n{NORMAL}\n"),
            cache_boundary: true,
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn literal_behavior_has_one_final_lf_and_one_final_cache_boundary() {
        let prefix = implementer_prefix();
        for block in &prefix {
            assert!(block.text.ends_with('\n'));
            assert!(!block.text.ends_with("\n\n"));
            assert!(!block.text.contains('\r'));
        }
        assert_eq!(
            prefix.iter().filter(|block| block.cache_boundary).count(),
            1
        );
        assert!(prefix.last().unwrap().cache_boundary);
        insta::assert_snapshot!(
            prefix
                .iter()
                .map(|block| block.text.as_str())
                .collect::<String>()
        );
    }
}
