//! Private verification closes every original namespace facet before routing failed native requests.

use super::{
    CheckedPrivateDirectory, OutsideDirectory, PrivateDirectory, PrivateError, VerificationControl,
};
use crate::filesystem::identity::native::graph;
use crate::filesystem::identity::{IdentityError, VerificationError};

enum FrameError<E> {
    Directory(PrivateError),
    Local(E),
}

impl<E> From<IdentityError> for FrameError<E> {
    fn from(error: IdentityError) -> Self {
        Self::Directory(error.into())
    }
}

impl PrivateDirectory {
    pub(super) fn verify_native<'owner, E: From<PrivateError>>(
        &'owner self,
        additional: &[&'owner OutsideDirectory],
        native: impl Iterator<Item = &'owner super::super::NativeDirectory>,
        control: VerificationControl<'owner>,
        local: impl for<'frame, 'observations> FnOnce(
            &CheckedPrivateDirectory<'frame, 'observations>,
        ) -> Result<(), E>,
    ) -> Result<(), E> {
        self.verify_native_routed(additional, native, control, local, |_, error| {
            E::from(PrivateError::from(error))
        })
    }

    pub(super) fn verify_native_routed<'owner, E: From<PrivateError>>(
        &'owner self,
        additional: &[&'owner OutsideDirectory],
        native: impl Iterator<Item = &'owner super::super::NativeDirectory>,
        control: VerificationControl<'owner>,
        local: impl for<'frame, 'observations> FnOnce(
            &CheckedPrivateDirectory<'frame, 'observations>,
        ) -> Result<(), E>,
        route: impl FnOnce(Option<usize>, IdentityError) -> E,
    ) -> Result<(), E> {
        let mut namespaces = Vec::new();
        let mut next = Some(self);
        while let Some(namespace) = next {
            namespaces.try_reserve(1).map_err(|_| {
                E::from(PrivateError::from(IdentityError::from(
                    VerificationError::Storage,
                )))
            })?;
            namespaces.push(namespace);
            next = namespace.parent.as_deref();
        }
        let roots = namespaces
            .iter()
            .flat_map(|namespace| namespace.outside.dependencies())
            .chain(additional.iter().flat_map(|outside| outside.dependencies()));
        let native_start = roots.clone().count();
        graph::verify_roots_attributed_controlled(roots.chain(native), control, |checked| {
            for outside in additional {
                outside
                    .recheck_within(&checked)
                    .map_err(PrivateError::from)
                    .map_err(FrameError::Directory)?;
            }
            for namespace in &namespaces {
                namespace
                    .outside
                    .recheck_within(&checked)
                    .map_err(PrivateError::from)
                    .map_err(FrameError::Directory)?;
                namespace
                    .user
                    .check_directory_within(&namespace.outside.native, &checked)
                    .map_err(PrivateError::from)
                    .map_err(FrameError::Directory)?;
            }
            let private = CheckedPrivateDirectory::new(self, &checked);
            local(&private).map_err(FrameError::Local)?;
            for namespace in namespaces.iter().rev() {
                namespace
                    .user
                    .check_directory_within(&namespace.outside.native, private.native())
                    .map_err(PrivateError::from)
                    .map_err(FrameError::Directory)?;
                namespace
                    .outside
                    .recheck_within(private.native())
                    .map_err(PrivateError::from)
                    .map_err(FrameError::Directory)?;
            }
            for outside in additional.iter().rev() {
                outside
                    .recheck_within(&checked)
                    .map_err(PrivateError::from)
                    .map_err(FrameError::Directory)?;
            }
            Ok(())
        })
        .map_err(|failure| match failure {
            graph::GraphFailure::Directory { root, error } => {
                route(root.checked_sub(native_start), error)
            }
            graph::GraphFailure::Owner(error) => E::from(PrivateError::from(error)),
            graph::GraphFailure::Local(FrameError::Directory(error)) => E::from(error),
            graph::GraphFailure::Local(FrameError::Local(error)) => error,
        })
    }
}
