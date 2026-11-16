//! Complete remote Git approval text uses only audited operation metadata and screened URL projections.

use std::borrow::Cow;

use crate::record::MAX_INLINE_BYTES;
use crate::redact::{Redactor, hides_credential, presentation_withheld};

/// The validated structured remote operation, never shell text or arbitrary options.
pub(in crate::session) enum RemoteOperation<'a> {
    Fetch {
        remote: &'a str,
    },
    Pull {
        remote: &'a str,
        branch: &'a str,
    },
    Push {
        remote: &'a str,
        local: &'a str,
        destination: &'a str,
    },
}

/// Complete configured URLs from a successful bound, audited native query.
pub(in crate::session) struct EffectiveRemoteUrls<'a>(&'a [String]);

impl<'a> EffectiveRemoteUrls<'a> {
    /// Checks presentation bounds; the caller must supply the bound planner's validated URL list.
    /// Range checks establish neither provenance nor transport permission.
    ///
    /// # Errors
    /// Refuses empty, over-bound, whitespace-bearing or control-bearing lists.
    pub(in crate::session) fn new(urls: &'a [String]) -> Result<Self, DisplayError> {
        if urls.is_empty()
            || urls.len() > 32
            || urls.iter().map(String::len).sum::<usize>() > 64 * 1024
            || urls.iter().any(|url| {
                url.is_empty()
                    || url.len() > 8192
                    || url
                        .chars()
                        .any(|character| character.is_whitespace() || character.is_control())
            })
        {
            return Err(DisplayError::Urls);
        }
        Ok(Self(urls))
    }
}

/// Operation and configured URL evidence from the same successfully audited structured plan.
pub(in crate::session) struct RemoteDescription<'a> {
    pub(in crate::session) operation: RemoteOperation<'a>,
    pub(in crate::session) urls: EffectiveRemoteUrls<'a>,
}

/// Why no complete safe approval can be presented.
#[derive(Debug, thiserror::Error)]
pub(in crate::session) enum DisplayError {
    #[error("Git approval requires the complete validated URL list")]
    Urls,
    #[error("The complete Git approval could not be shown safely")]
    Withheld,
    #[error("Git approval exceeds its presentation limit")]
    TooLarge,
    #[error("Git approval could not be encoded")]
    Encoding(#[from] serde_json::Error),
}

impl RemoteDescription<'_> {
    /// Screens original URLs and raw HTTPS userinfo before any presentation transformation.
    pub(in crate::session) fn carries_credential(&self, redactor: &Redactor) -> bool {
        self.urls.0.iter().any(|url| {
            hides_credential(redactor, url)
                || https_userinfo(url)
                    .is_some_and(|(userinfo, _)| hides_credential(redactor, userinfo))
        })
    }

    /// Builds the whole display; userinfo masking never replaces credential screening.
    ///
    /// # Errors
    /// Refuses credentials in original URLs or presentation, over-bound displays and JSON
    /// encoding failure.
    pub(in crate::session) fn display(&self, redactor: &Redactor) -> Result<String, DisplayError> {
        if self.carries_credential(redactor) {
            return Err(DisplayError::Withheld);
        }
        let operation = match self.operation {
            RemoteOperation::Fetch { remote } => format!("Fetch from `{remote}`?"),
            RemoteOperation::Pull { remote, branch } => format!("Pull `{branch}` from `{remote}`?"),
            RemoteOperation::Push {
                remote,
                local,
                destination,
            } => format!("Push `{local}` to `{remote}` as `{destination}`?"),
        };
        let mut lines = vec![operation];
        lines.extend(
            self.urls
                .0
                .iter()
                .map(|url| mask_userinfo(url).into_owned()),
        );
        lines.push(String::new());
        lines.push("Git runs with your network access and saved logins.".into());
        lines.push(if self.urls.0.len() == 1 {
            "This server can send Git on to other addresses, including ones inside your network, and your saved logins may be used there."
        } else {
            "These servers can send Git on to other addresses, including ones inside your network, and your saved logins may be used there."
        }.into());
        lines.push("Git will not ask for a password in OpenClank's terminal. A credential manager, SSH agent or SSH program you installed may open its own sign-in window or browser, including for those other addresses.".into());
        match self.operation {
            RemoteOperation::Fetch { .. } => {}
            RemoteOperation::Pull { .. } => lines.push("Pull also updates your files. Filters you have installed, such as Git LFS, may then contact addresses chosen by files in the repository.".into()),
            RemoteOperation::Push { .. } => lines.push("What you push may be delivered to those addresses.".into()),
        }
        lines.push(
            if self.urls.0.len() == 1 {
                "Approve only if you trust this server."
            } else {
                "Approve only if you trust these servers."
            }
            .into(),
        );
        let display = lines.join("\n");
        if presentation_withheld(redactor, &display) {
            return Err(DisplayError::Withheld);
        }
        if display.len() > MAX_INLINE_BYTES
            || serde_json::to_vec(&display)?.len().saturating_sub(2) > MAX_INLINE_BYTES
        {
            return Err(DisplayError::TooLarge);
        }
        Ok(display)
    }
}

fn mask_userinfo(url: &str) -> Cow<'_, str> {
    if let Some((_, destination)) = https_userinfo(url) {
        return Cow::Owned(format!("https://***@{destination}"));
    }
    Cow::Borrowed(url)
}

fn https_userinfo(url: &str) -> Option<(&str, &str)> {
    let rest = url.strip_prefix("https://")?;
    let authority = rest.split('/').next().unwrap_or_default();
    let at = authority.rfind('@')?;
    Some((&rest[..at], &rest[at + 1..]))
}

#[cfg(test)]
mod tests;
