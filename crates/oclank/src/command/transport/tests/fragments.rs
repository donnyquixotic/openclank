use super::*;

struct Fragmented<'a> {
    input: &'a [u8],
    output: Vec<u8>,
    interrupt: bool,
}

impl Read for Fragmented<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if std::mem::take(&mut self.interrupt) {
            return Err(io::ErrorKind::Interrupted.into());
        }
        let count = usize::from(!self.input.is_empty() && !buffer.is_empty());
        buffer[..count].copy_from_slice(&self.input[..count]);
        self.input = &self.input[count..];
        self.interrupt = true;
        Ok(count)
    }
}

impl Write for Fragmented<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if std::mem::take(&mut self.interrupt) {
            return Err(io::ErrorKind::Interrupted.into());
        }
        let count = usize::from(!bytes.is_empty());
        self.output.extend_from_slice(&bytes[..count]);
        self.interrupt = true;
        Ok(count)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[test]
fn fragmented_spec_control_and_raw_io_retries_interruptions() {
    let literal = [3, 0, 0, 0, 3, 0, 255];
    let mut writer = Fragmented {
        input: &[],
        output: Vec::new(),
        interrupt: true,
    };
    wire::write(&mut writer, 3, &[0, 255]).unwrap();
    assert_eq!(writer.output, literal);
    let reader = Fragmented {
        input: &literal,
        output: Vec::new(),
        interrupt: true,
    };
    assert_eq!(wire::read(reader).unwrap(), Some((3, vec![0, 255])));
    let mut writer = Fragmented {
        input: &[],
        output: Vec::new(),
        interrupt: true,
    };
    write_control(&mut writer, Control::Cancel).unwrap();
    assert_eq!(writer.output, [1, 0, 0, 0, 1]);
    let reader = Fragmented {
        input: &writer.output,
        output: Vec::new(),
        interrupt: true,
    };
    assert_eq!(read_control(reader).unwrap(), Some(Control::Cancel));
    let argv = ["original".to_owned()];
    let environment = BTreeMap::new();
    let input = spec(&argv, &environment);
    let mut writer = Fragmented {
        input: &[],
        output: Vec::new(),
        interrupt: true,
    };
    write_spec(&mut writer, &input).unwrap();
    let reader = Fragmented {
        input: &writer.output,
        output: Vec::new(),
        interrupt: true,
    };
    assert_eq!(&*read_spec(reader).unwrap().argv, argv);
}
struct Failure<'a> {
    input: &'a [u8],
    output: Vec<u8>,
    remaining: usize,
    kind: io::ErrorKind,
    zero: bool,
}

impl<'a> Failure<'a> {
    fn new(input: &'a [u8], remaining: usize, zero: bool) -> Self {
        Self {
            input,
            output: Vec::new(),
            remaining,
            kind: io::ErrorKind::Other,
            zero,
        }
    }
}

impl Read for Failure<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if self.remaining == 0 {
            return Err(io::Error::new(self.kind, "private-transport-fixture"));
        }
        let count = buffer.len().min(self.input.len()).min(self.remaining);
        buffer[..count].copy_from_slice(&self.input[..count]);
        self.input = &self.input[count..];
        self.remaining -= count;
        Ok(count)
    }
}

impl Write for Failure<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if self.remaining == 0 {
            return if self.zero {
                Ok(0)
            } else {
                Err(io::Error::new(self.kind, "private-transport-fixture"))
            };
        }
        let count = bytes.len().min(self.remaining);
        self.output.extend_from_slice(&bytes[..count]);
        self.remaining -= count;
        Ok(count)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn assert_private_io(error: TransportError, kind: io::ErrorKind) {
    assert_eq!(error, TransportError::Io(kind));
    assert!(!error.to_string().contains("private-transport-fixture"));
    assert!(!format!("{error:?}").contains("private-transport-fixture"));
}

#[test]
fn spec_control_and_raw_failures_after_progress_keep_kind_without_underlying_text() {
    let argv = ["original".to_owned()];
    let environment = BTreeMap::new();
    let input = spec(&argv, &environment);
    let mut encoded = Vec::new();
    write_spec(&mut encoded, &input).unwrap();
    assert_private_io(
        read_spec(Failure::new(&encoded, encoded.len(), false))
            .err()
            .unwrap(),
        io::ErrorKind::Other,
    );
    for progress in 0..encoded.len() {
        assert_private_io(
            read_spec(Failure::new(&encoded, progress, false))
                .err()
                .unwrap(),
            io::ErrorKind::Other,
        );
        for zero in [false, true] {
            let mut writer = Failure::new(&[], progress, zero);
            assert_private_io(
                write_spec(&mut writer, &input).err().unwrap(),
                if zero {
                    io::ErrorKind::WriteZero
                } else {
                    io::ErrorKind::Other
                },
            );
            assert_eq!(writer.output, encoded[..progress]);
        }
    }
    for progress in 0..5 {
        assert_private_io(
            read_control(Failure::new(&[1, 0, 0, 0, 1], progress, false))
                .err()
                .unwrap(),
            io::ErrorKind::Other,
        );
        for zero in [false, true] {
            let mut writer = Failure::new(&[], progress, zero);
            assert_private_io(
                write_control(&mut writer, Control::Cancel).err().unwrap(),
                if zero {
                    io::ErrorKind::WriteZero
                } else {
                    io::ErrorKind::Other
                },
            );
            assert_eq!(writer.output, [1, 0, 0, 0, 1][..progress]);
        }
    }
    let raw = [3, 0, 0, 0, 3, 0, 255];
    for progress in 0..raw.len() {
        assert_private_io(
            wire::read(Failure::new(&raw, progress, false))
                .err()
                .unwrap(),
            io::ErrorKind::Other,
        );
        for zero in [false, true] {
            let mut writer = Failure::new(&[], progress, zero);
            assert_private_io(
                wire::write(&mut writer, 3, &[0, 255]).err().unwrap(),
                if zero {
                    io::ErrorKind::WriteZero
                } else {
                    io::ErrorKind::Other
                },
            );
            assert_eq!(writer.output, raw[..progress]);
        }
    }
}

#[test]
fn fragmented_report_io_retries_interruptions() {
    for (frame, header, payload) in fixtures() {
        let expected = [header.as_slice(), payload].concat();
        let mut writer = Fragmented {
            input: &[],
            output: Vec::new(),
            interrupt: true,
        };
        write_report(&mut writer, &frame).unwrap();
        assert_eq!(writer.output, expected);
        let reader = Fragmented {
            input: &expected,
            output: Vec::new(),
            interrupt: true,
        };
        assert_fixture(header[4], read_report(reader).unwrap().unwrap());
    }
}

#[test]
fn report_failures_after_header_tag_and_payload_progress_remain_io_errors() {
    for (frame, header, payload) in fixtures() {
        let expected = [header.as_slice(), payload].concat();
        for progress in 0..expected.len() {
            let reader = Failure::new(&expected, progress, false);
            assert_private_io(read_report(reader).err().unwrap(), io::ErrorKind::Other);
            for zero in [false, true] {
                let mut writer = Failure::new(&[], progress, zero);
                assert_private_io(
                    write_report(&mut writer, &frame).err().unwrap(),
                    if zero {
                        io::ErrorKind::WriteZero
                    } else {
                        io::ErrorKind::Other
                    },
                );
                assert_eq!(writer.output, expected[..progress]);
            }
        }
    }
}

#[test]
fn noninterrupted_io_kinds_are_preserved_after_progress() {
    let argv = ["original".to_owned()];
    let environment = BTreeMap::new();
    let input = spec(&argv, &environment);
    let mut encoded = Vec::new();
    write_spec(&mut encoded, &input).unwrap();
    for kind in [
        io::ErrorKind::PermissionDenied,
        io::ErrorKind::ConnectionReset,
    ] {
        let mut reader = Failure::new(&encoded, 3, false);
        reader.kind = kind;
        assert_private_io(read_spec(reader).err().unwrap(), kind);
        let mut writer = Failure::new(&[], 3, false);
        writer.kind = kind;
        assert_private_io(write_spec(&mut writer, &input).err().unwrap(), kind);
        let mut reader = Failure::new(&[1, 0, 0, 0, 1], 2, false);
        reader.kind = kind;
        assert_private_io(read_control(reader).err().unwrap(), kind);
        let mut writer = Failure::new(&[], 2, false);
        writer.kind = kind;
        assert_private_io(
            write_control(&mut writer, Control::Cancel).err().unwrap(),
            kind,
        );
    }
}
