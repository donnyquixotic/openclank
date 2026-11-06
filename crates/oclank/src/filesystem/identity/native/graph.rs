//! One borrowed original-selection graph brackets local verification with two iterative identity sweeps.

use std::collections::HashMap;
use std::marker::PhantomData;
use std::rc::Rc;

use super::{IdentityError, NativeDirectory};
use crate::filesystem::identity::VerificationError;

// Borrowing the immutable owning observations keeps every original Arc allocation alive.
struct DirectoryGraph<'observations> {
    nodes: Vec<&'observations NativeDirectory>,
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
            members: HashMap::new(),
            order: Vec::new(),
        };
        for root in roots {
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
        self.members
            .try_reserve(1)
            .map_err(|_| VerificationError::Storage)
    }
}

struct CheckFrame<'observations> {
    graph: DirectoryGraph<'observations>,
    owner: PhantomData<Rc<()>>,
}

impl<'observations> CheckFrame<'observations> {
    fn run<T>(
        self,
        verify: impl for<'frame> FnOnce(
            CheckedDirectories<'frame, 'observations>,
        ) -> Result<T, IdentityError>,
    ) -> Result<T, IdentityError> {
        self.run_with(verify, NativeDirectory::check_local)
    }

    fn run_with<T>(
        self,
        verify: impl for<'frame> FnOnce(
            CheckedDirectories<'frame, 'observations>,
        ) -> Result<T, IdentityError>,
        mut check: impl FnMut(&NativeDirectory) -> Result<(), IdentityError>,
    ) -> Result<T, IdentityError> {
        for &index in &self.graph.order {
            check(self.graph.nodes[index])?;
        }
        let result = verify(CheckedDirectories { frame: &self })?;
        for &index in self.graph.order.iter().rev() {
            check(self.graph.nodes[index])?;
        }
        Ok(result)
    }
}

struct CheckedDirectories<'frame, 'observations> {
    frame: &'frame CheckFrame<'observations>,
}

impl CheckedDirectories<'_, '_> {
    fn require(&self, directory: &NativeDirectory) -> Result<(), IdentityError> {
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

pub(super) fn recheck(directory: &NativeDirectory) -> Result<(), IdentityError> {
    CheckFrame {
        graph: DirectoryGraph::collect([directory])?,
        owner: PhantomData,
    }
    .run(|checked| checked.require(directory))
}

#[cfg(all(test, target_os = "linux"))]
mod tests;
