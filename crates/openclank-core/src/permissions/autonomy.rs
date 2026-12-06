//! The autonomy switches in `/permissions`, for full-auto left to run on its
//! own. Each is the ordinary rules it adds to your global `rules.toml`, as
//! "don't ask again" adds them, so it's on exactly while the file holds
//! them all, and turning it off takes them out. A project can't turn one
//! on: its configuration adds no allow rule and no host.

use serde::{Deserialize, Serialize};

/// One switch.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Autonomy {
    /// Git's everyday commands run outside the sandbox without asking.
    Git,
    /// `git push origin …` runs without asking.
    PushOrigin,
    /// In full-auto, `web_fetch` reaches any site without asking.
    FetchAny,
}

/// The host entry that lets full-auto fetch any site.
pub const ANY_HOST: &str = "*";

impl Autonomy {
    /// Every switch, in the order `/permissions` shows them.
    pub const ALL: [Self; 3] = [Self::Git, Self::PushOrigin, Self::FetchAny];

    /// Its name in `/permissions`.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Git => "Git without asking",
            Self::PushOrigin => "Push to origin without asking",
            Self::FetchAny => "Fetch any site without asking in full-auto",
        }
    }

    /// What turning it on risks, in one line.
    #[must_use]
    pub const fn warning(self) -> &'static str {
        match self {
            Self::Git => {
                "A convenience, not a boundary: these run as you, outside the sandbox, with the repository's hooks. A command in the sandbox can plant a hook, or a nested repository a later fetch or pull runs, and fetch and pull reach any address. A Git option that names a program still asks."
            }
            Self::PushOrigin => {
                "Your commits leave this computer for origin unasked, and a push can delete a branch or tag there. Includes force pushes, which can rewrite a branch's history. Protect branches you never want rewritten in your Git host's settings. Another address still asks, and so does `--mirror`."
            }
            Self::FetchAny => {
                "A page can steer the model, and a fetch's address can carry data out."
            }
        }
    }

    /// The command prefixes it allows. `git remote` and `git config` aren't
    /// among them, so `origin` can't be repointed unasked.
    #[must_use]
    pub const fn allow(self) -> &'static [&'static str] {
        match self {
            Self::Git => &[
                "git add",
                "git commit",
                "git merge",
                "git switch",
                "git checkout",
                "git branch",
                "git stash",
                "git fetch",
                "git pull",
            ],
            Self::PushOrigin => &["git push origin"],
            Self::FetchAny => &[],
        }
    }

    /// The `web_fetch` host entries it adds.
    #[must_use]
    pub const fn fetch(self) -> &'static [&'static str] {
        match self {
            Self::FetchAny => &[ANY_HOST],
            Self::Git | Self::PushOrigin => &[],
        }
    }
}
