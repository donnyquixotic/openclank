//! One borrowed original-selection graph brackets local verification with two iterative identity sweeps.

use std::collections::HashMap;
use std::marker::PhantomData;
use std::rc::Rc;

use super::{IdentityError, NativeDirectory, VerificationControl};
use crate::filesystem::identity::VerificationError;

/// A failed cut retains only its cause and original request provenance, never checked state.
#[derive(Debug)]
pub(in crate::filesystem::identity) enum GraphFailure<E> {
    /// The native selection query failed while serving the first original root that required it.
    Directory {
        /// From zero in the original root iterator, including repeated roots.
        root: usize,
        error: IdentityError,
    },
    /// Controls or storage failed outside an individual native selection query.
    Owner(IdentityError),
    /// The owner's local verifier failed before closing could start.
    Local(E),
}

impl<E: From<IdentityError>> GraphFailure<E> {
    fn into_owner(self) -> E {
        match self {
            Self::Directory { error, .. } | Self::Owner(error) => E::from(error),
            Self::Local(error) => error,
        }
    }
}

// Borrowing the immutable owning observations keeps every original Arc allocation alive.
struct DirectoryGraph<'observations> {
    nodes: Vec<&'observations NativeDirectory>,
    requests: Vec<usize>,
    members: HashMap<*const NativeDirectory, usize>,
    order: Vec<usize>,
}

impl<'observations> DirectoryGraph<'observations> {
    fn collect(
        roots: impl IntoIterator<Item = &'observations NativeDirectory>,
    ) -> Result<Self, VerificationError> {
        Self::collect_with(roots, |directory| directory.selection.anchor())
    }

    fn collect_with(
        roots: impl IntoIterator<Item = &'observations NativeDirectory>,
        anchor: impl Fn(&'observations NativeDirectory) -> Option<&'observations NativeDirectory>,
    ) -> Result<Self, VerificationError> {
        let mut graph = Self {
            nodes: Vec::new(),
            requests: Vec::new(),
            members: HashMap::new(),
            order: Vec::new(),
        };
        for (request, root) in roots.into_iter().enumerate() {
            let first = graph.nodes.len();
            let mut next = Some(root);
            while let Some(directory) = next {
                let key = std::ptr::from_ref(directory);
                if let Some(&index) = graph.members.get(&key) {
                    if index >= first {
                        return Err(VerificationError::Cycle);
                    }
                    break;
                }
                graph.reserve()?;
                graph.members.insert(key, graph.nodes.len());
                graph.nodes.push(directory);
                graph.requests.push(request);
                next = anchor(directory);
            }
            graph
                .order
                .try_reserve(graph.nodes.len() - first)
                .map_err(|_| VerificationError::Storage)?;
            graph.order.extend((first..graph.nodes.len()).rev());
        }
        Ok(graph)
    }

    fn reserve(&mut self) -> Result<(), VerificationError> {
        self.nodes
            .try_reserve(1)
            .map_err(|_| VerificationError::Storage)?;
        self.requests
            .try_reserve(1)
            .map_err(|_| VerificationError::Storage)?;
        self.members
            .try_reserve(1)
            .map_err(|_| VerificationError::Storage)
    }
}

struct CheckFrame<'observations> {
    graph: DirectoryGraph<'observations>,
    control: VerificationControl<'observations>,
    owner: PhantomData<Rc<()>>,
}

impl<'observations> CheckFrame<'observations> {
    #[cfg(all(test, target_os = "linux"))]
    fn run<T, E: From<IdentityError>>(
        self,
        verify: impl for<'frame> FnOnce(CheckedDirectories<'frame, 'observations>) -> Result<T, E>,
    ) -> Result<T, E> {
        self.run_with(verify, NativeDirectory::check_local)
    }

    #[cfg(all(test, target_os = "linux"))]
    fn run_with<T, E: From<IdentityError>>(
        self,
        verify: impl for<'frame> FnOnce(CheckedDirectories<'frame, 'observations>) -> Result<T, E>,
        check: impl FnMut(&NativeDirectory, VerificationControl<'_>) -> Result<(), IdentityError>,
    ) -> Result<T, E> {
        self.run_attributed_with(verify, check)
            .map_err(GraphFailure::into_owner)
    }

    fn run_attributed<T, E>(
        self,
        verify: impl for<'frame> FnOnce(CheckedDirectories<'frame, 'observations>) -> Result<T, E>,
    ) -> Result<T, GraphFailure<E>> {
        self.run_attributed_with(verify, NativeDirectory::check_local)
    }

    fn run_attributed_with<T, E>(
        self,
        verify: impl for<'frame> FnOnce(CheckedDirectories<'frame, 'observations>) -> Result<T, E>,
        check: impl FnMut(&NativeDirectory, VerificationControl<'_>) -> Result<(), IdentityError>,
    ) -> Result<T, GraphFailure<E>> {
        #[cfg(all(test, target_os = "linux"))]
        let mark = crate::filesystem::identity::directory_open::counter::FrameMark::start(
            self.graph.nodes.len(),
        );
        let result = self.sweep(verify, check);
        #[cfg(all(test, target_os = "linux"))]
        mark.finish();
        result
    }

    fn sweep<T, E>(
        &self,
        verify: impl for<'frame> FnOnce(CheckedDirectories<'frame, 'observations>) -> Result<T, E>,
        mut check: impl FnMut(&NativeDirectory, VerificationControl<'_>) -> Result<(), IdentityError>,
    ) -> Result<T, GraphFailure<E>> {
        self.control.checkpoint().map_err(GraphFailure::Owner)?;
        for &index in &self.graph.order {
            check(self.graph.nodes[index], self.control).map_err(|error| {
                GraphFailure::Directory {
                    root: self.graph.requests[index],
                    error,
                }
            })?;
        }
        let result = verify(CheckedDirectories { frame: self }).map_err(GraphFailure::Local)?;
        self.control.checkpoint().map_err(GraphFailure::Owner)?;
        for &index in self.graph.order.iter().rev() {
            check(self.graph.nodes[index], self.control).map_err(|error| {
                GraphFailure::Directory {
                    root: self.graph.requests[index],
                    error,
                }
            })?;
        }
        self.control.checkpoint().map_err(GraphFailure::Owner)?;
        Ok(result)
    }
}

/// Exact original identity dependencies opened in the current synchronous frame.
pub(in crate::filesystem::identity) struct CheckedDirectories<'frame, 'observations> {
    frame: &'frame CheckFrame<'observations>,
}

impl CheckedDirectories<'_, '_> {
    /// Checks the original controls at a local verification handoff.
    #[cfg(target_os = "linux")]
    pub(in crate::filesystem::identity) fn checkpoint(&self) -> Result<(), IdentityError> {
        self.frame.control.checkpoint()
    }

    /// Applies the frame's original controls to one local native query.
    #[cfg(target_os = "linux")]
    pub(in crate::filesystem::identity) fn query<T, E: From<IdentityError>>(
        &self,
        query: impl FnOnce() -> Result<T, E>,
    ) -> Result<T, E> {
        self.frame.control.query_owner(query)
    }

    /// Copies only the original operation inputs for a local metadata adapter.
    #[cfg(target_os = "linux")]
    pub(in crate::filesystem::identity) const fn controls(&self) -> VerificationControl<'_> {
        self.frame.control
    }

    /// Requires this exact retained selection, independently of any equal object or name.
    pub(in crate::filesystem::identity) fn require(
        &self,
        directory: &NativeDirectory,
    ) -> Result<(), IdentityError> {
        if self
            .frame
            .graph
            .members
            .contains_key(&std::ptr::from_ref(directory))
        {
            Ok(())
        } else {
            Err(VerificationError::MissingDependency.into())
        }
    }
}

/// Releases a local verification result only after both original identity sweeps succeed.
///
/// The closure performs local verification; effects and external callbacks require separate cuts.
pub(in crate::filesystem::identity) fn verify<'observations, T, E: From<IdentityError>>(
    directory: &'observations NativeDirectory,
    verify: impl for<'frame> FnOnce(CheckedDirectories<'frame, 'observations>) -> Result<T, E>,
) -> Result<T, E> {
    verify_controlled(directory, VerificationControl::unbounded(), verify)
}

/// Applies the original operation controls to one complete original-selection graph check.
pub(in crate::filesystem::identity) fn verify_controlled<
    'observations,
    T,
    E: From<IdentityError>,
>(
    directory: &'observations NativeDirectory,
    control: VerificationControl<'observations>,
    verify: impl for<'frame> FnOnce(CheckedDirectories<'frame, 'observations>) -> Result<T, E>,
) -> Result<T, E> {
    verify_roots_controlled([directory], control, verify)
}

/// Checks the union of exact original selections before and after local verification.
pub(in crate::filesystem::identity) fn verify_roots_controlled<
    'observations,
    T,
    E: From<IdentityError>,
>(
    roots: impl IntoIterator<Item = &'observations NativeDirectory>,
    control: VerificationControl<'observations>,
    verify: impl for<'frame> FnOnce(CheckedDirectories<'frame, 'observations>) -> Result<T, E>,
) -> Result<T, E> {
    verify_roots_attributed_controlled(roots, control, verify).map_err(GraphFailure::into_owner)
}

/// Checks a complete original graph while retaining the first requesting root for native failures.
///
/// Root positions describe failed requests only and carry no membership or completed-check proof.
pub(in crate::filesystem::identity) fn verify_roots_attributed_controlled<'observations, T, E>(
    roots: impl IntoIterator<Item = &'observations NativeDirectory>,
    control: VerificationControl<'observations>,
    verify: impl for<'frame> FnOnce(CheckedDirectories<'frame, 'observations>) -> Result<T, E>,
) -> Result<T, GraphFailure<E>> {
    control.checkpoint().map_err(GraphFailure::Owner)?;
    CheckFrame {
        graph: DirectoryGraph::collect(roots).map_err(|error| GraphFailure::Owner(error.into()))?,
        control,
        owner: PhantomData,
    }
    .run_attributed(verify)
}

/// Rechecks the complete original-selection identity graph without retaining a successful frame.
pub(super) fn recheck(directory: &NativeDirectory) -> Result<(), IdentityError> {
    verify(directory, |checked| checked.require(directory))
}

#[cfg(all(test, target_os = "linux"))]
mod tests;
