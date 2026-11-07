//! One synchronous table read brackets its original procfs directories around fresh file checks.

use std::marker::PhantomData;
use std::rc::Rc;

use super::{MountEntry, MountIdentity, Procfs, ProcfsError, VerificationControl};

pub(super) fn read(
    owner: &Procfs,
    wanted: MountIdentity,
    control: VerificationControl<'_>,
) -> Result<MountEntry, ProcfsError> {
    owner.recheck_controlled(control)?;
    CheckedProcfs {
        owner,
        control,
        synchronous: PhantomData,
    }
    .read(wanted)
}

struct CheckedProcfs<'owner, 'operation> {
    owner: &'owner Procfs,
    control: VerificationControl<'operation>,
    synchronous: PhantomData<Rc<()>>,
}

impl CheckedProcfs<'_, '_> {
    fn read(self, wanted: MountIdentity) -> Result<MountEntry, ProcfsError> {
        let metadata = self.owner.select_evidence(self.control)?;
        let mut source = self.owner.reopen_evidence(metadata, self.control)?;
        self.owner.recheck_file(&source, self.control)?;
        let entry = super::read_complete_table_controlled(
            &mut source.readable,
            wanted,
            self.control,
            &mut || Ok(self.control.checkpoint()?),
        )?;
        self.owner.recheck_file(&source, self.control)?;
        self.owner.recheck_controlled(self.control)?;
        self.control.checkpoint()?;
        Ok(entry)
    }
}

#[cfg(test)]
mod tests;
