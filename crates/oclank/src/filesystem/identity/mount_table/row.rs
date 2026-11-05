//! Fixed row states validate fields without retaining arbitrary mount-table lines.

use super::{MountEntry, MountIdentity, MountPathDecoder, MountTableError};

#[derive(Clone, Copy, PartialEq)]
enum Field {
    Id,
    Parent,
    Device,
    Root,
    Point,
    Options,
    Optional,
    Filesystem,
    Source,
    SuperOptions,
}

#[derive(Clone, Copy, Default)]
enum Word {
    #[default]
    Empty,
    Dash,
    Other,
}

#[derive(Default)]
struct Token {
    word: Word,
    number: u64,
    major: Option<u32>,
    colon: bool,
    value: bool,
}

impl Token {
    const fn present(&self) -> bool {
        !matches!(self.word, Word::Empty)
    }
}

pub(super) struct Row {
    field: Field,
    token: Token,
    id: u64,
    parent: u64,
    path: MountPathDecoder,
    point: Option<Vec<u8>>,
    selected: bool,
}

impl Row {
    pub(super) fn new() -> Self {
        Self {
            field: Field::Id,
            token: Token::default(),
            id: 0,
            parent: 0,
            path: MountPathDecoder::filesystem_root(),
            point: None,
            selected: false,
        }
    }

    pub(super) fn started(&self) -> bool {
        self.field != Field::Id || self.token.present()
    }

    pub(super) fn push(&mut self, byte: u8) -> Result<(), MountTableError> {
        if byte == 0 || byte == b'\t' {
            return Err(MountTableError::Malformed);
        }
        match self.field {
            Field::Id | Field::Parent | Field::Device => self.push_number(byte)?,
            Field::Root | Field::Point => self.path.push(byte)?,
            Field::Optional => {
                if byte == b':' && !self.token.colon {
                    if !self.token.present() {
                        return Err(MountTableError::Malformed);
                    }
                    self.token.colon = true;
                } else if self.token.colon {
                    self.token.value = true;
                }
            }
            Field::Options | Field::Filesystem | Field::Source | Field::SuperOptions => {}
        }
        self.token.word = if !self.token.present() && byte == b'-' {
            Word::Dash
        } else {
            Word::Other
        };
        Ok(())
    }

    fn push_number(&mut self, byte: u8) -> Result<(), MountTableError> {
        if self.field == Field::Device && byte == b':' {
            if !self.token.present() || self.token.major.is_some() {
                return Err(MountTableError::Malformed);
            }
            self.token.major =
                Some(u32::try_from(self.token.number).map_err(|_| MountTableError::Number)?);
            self.token.number = 0;
            self.token.value = false;
            return Ok(());
        }
        if !byte.is_ascii_digit() {
            return Err(MountTableError::Malformed);
        }
        self.token.number = self
            .token
            .number
            .checked_mul(10)
            .and_then(|n| n.checked_add(u64::from(byte - b'0')))
            .ok_or(MountTableError::Number)?;
        self.token.value = true;
        Ok(())
    }

    pub(super) fn end_field(
        &mut self,
        wanted: MountIdentity,
        already_selected: bool,
        newline: bool,
    ) -> Result<(), MountTableError> {
        if !self.token.present() || newline != (self.field == Field::SuperOptions) {
            return Err(MountTableError::Malformed);
        }
        self.field = match self.field {
            Field::Id => {
                self.id = self.token.number;
                Field::Parent
            }
            Field::Parent => {
                self.parent = self.token.number;
                Field::Device
            }
            Field::Device => {
                self.check_device(wanted, already_selected)?;
                Field::Root
            }
            Field::Root => {
                let path =
                    std::mem::replace(&mut self.path, MountPathDecoder::discarding()).finish()?;
                if self.selected && !path.is_root() {
                    return Err(MountTableError::Subtree);
                }
                if self.selected {
                    self.path = MountPathDecoder::retaining();
                }
                Field::Point
            }
            Field::Point => {
                self.point = std::mem::replace(&mut self.path, MountPathDecoder::discarding())
                    .finish()?
                    .into_bytes();
                Field::Options
            }
            Field::Options => Field::Optional,
            Field::Optional if matches!(self.token.word, Word::Dash) => Field::Filesystem,
            Field::Optional => {
                if self.token.colon && !self.token.value {
                    return Err(MountTableError::Malformed);
                }
                Field::Optional
            }
            Field::Filesystem => Field::Source,
            Field::Source | Field::SuperOptions => Field::SuperOptions,
        };
        self.token = Token::default();
        Ok(())
    }

    fn check_device(
        &mut self,
        wanted: MountIdentity,
        already_selected: bool,
    ) -> Result<(), MountTableError> {
        let major = self.token.major.ok_or(MountTableError::Malformed)?;
        if !self.token.value {
            return Err(MountTableError::Malformed);
        }
        let minor = u32::try_from(self.token.number).map_err(|_| MountTableError::Number)?;
        let same_device = major == wanted.major && minor == wanted.minor;
        self.selected = self.id == wanted.id;
        if (same_device && !self.selected) || (self.selected && (!same_device || already_selected))
        {
            return Err(MountTableError::Ambiguous);
        }
        Ok(())
    }

    pub(super) fn into_entry(
        self,
        wanted: MountIdentity,
    ) -> Result<Option<MountEntry>, MountTableError> {
        if !self.selected {
            return Ok(None);
        }
        Ok(Some(MountEntry {
            mount: wanted,
            parent_id: self.parent,
            mount_point: self.point.ok_or(MountTableError::Malformed)?,
        }))
    }
}
