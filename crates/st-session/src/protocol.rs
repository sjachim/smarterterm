//! What a client and a session host say to each other over the session's socket.
//!
//! Every message is a frame: one byte for its kind, the length of what follows as a 32-bit
//! little-endian number, then that many bytes. Program output and typed input are most of the
//! traffic and travel as they are, so a frame costs five bytes and no encoding. Numbers inside
//! a frame are little-endian too; text is UTF-8 with a 16-bit length in front.
//!
//! A connection says what it is with its first message: [`ClientMessage::Attach`] makes it the
//! session's client, [`ClientMessage::Info`] only asks about the session. Both carry
//! [`VERSION`], and a host that speaks another version answers [`HostMessage::Refused`].

use std::io::{self, Read, Write};

use st_pty::PtyGeometry;

/// Changes whenever a frame's meaning or layout changes. A host outlives the program that
/// started it, so after an update an old host can meet a new client.
pub const VERSION: u8 = 1;

/// The longest payload either side accepts. Output is sent in pieces far smaller than this; a
/// longer frame means the stream is not this protocol, or is out of step.
pub const MAX_PAYLOAD: usize = 1 << 20;

/// What a client sends.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClientMessage {
    /// Become the session's client. With a size the host first resizes the program's
    /// terminal to it, so that the snapshot it answers with already has the client's width.
    Attach { size: Option<PtyGeometry> },
    /// Bytes for the program: typed text, encoded keys, the client emulator's answers.
    Input(Vec<u8>),
    Resize(PtyGeometry),
    /// Stop being the client. The program carries on.
    Detach,
    /// End the program, and with it the session.
    Kill,
    /// Ask about the session without attaching to it.
    Info,
}

/// What a host sends.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostMessage {
    /// A snapshot follows in [`SnapshotData`](HostMessage::SnapshotData) frames, `len` bytes
    /// in all, up to [`SnapshotEnd`](HostMessage::SnapshotEnd). The client is to forget what
    /// it showed and rebuild from it.
    SnapshotStart(SnapshotHeader),
    SnapshotData(Vec<u8>),
    SnapshotEnd,
    /// What the program printed since.
    Output(Vec<u8>),
    /// The program ended. Nothing follows.
    Exited { code: u32 },
    /// The connection is no longer the session's client. Nothing follows.
    Detached(DetachReason),
    Info(SessionInfo),
    /// The host will not serve this connection; the text says why.
    Refused(String),
}

/// The part of a snapshot that is not the bytes to replay.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SnapshotHeader {
    pub rows: u16,
    pub cols: u16,
    pub cursor_x: u16,
    pub cursor_y: u16,
    pub alt_screen: bool,
    pub history_rows: u32,
    /// Length of the bytes that follow, so the client can make room once.
    pub len: u64,
}

/// Why a client stopped being the session's client.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DetachReason {
    /// It asked to.
    Requested,
    /// Another client attached. A session has one client at a time, and the newest wins.
    TakenOver,
}

/// What a host tells about its session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionInfo {
    /// The session's name, which is also the name of its socket.
    pub id: String,
    /// Process id of the host itself.
    pub host_pid: u32,
    /// Process id of the program, if the system gave one.
    pub program_pid: Option<u32>,
    pub rows: u16,
    pub cols: u16,
    /// Where the host's own emulator has the cursor.
    pub cursor_x: u16,
    pub cursor_y: u16,
    pub alt_screen: bool,
    /// Whether a client is attached right now.
    pub attached: bool,
    /// The program's exit code, once it has ended and the host is only waiting to say so.
    pub exit_code: Option<u32>,
    /// The program and its arguments.
    pub command: String,
    /// The title the program set (OSC 0/2), or empty.
    pub title: String,
    /// The working directory the shell reported (OSC 7), as a URL.
    pub working_directory: Option<String>,
}

mod kind {
    pub const ATTACH: u8 = 0x01;
    pub const INPUT: u8 = 0x02;
    pub const RESIZE: u8 = 0x03;
    pub const DETACH: u8 = 0x04;
    pub const KILL: u8 = 0x05;
    pub const INFO_REQUEST: u8 = 0x06;

    pub const SNAPSHOT_START: u8 = 0x81;
    pub const SNAPSHOT_DATA: u8 = 0x82;
    pub const SNAPSHOT_END: u8 = 0x83;
    pub const OUTPUT: u8 = 0x84;
    pub const EXITED: u8 = 0x85;
    pub const DETACHED: u8 = 0x86;
    pub const INFO: u8 = 0x87;
    pub const REFUSED: u8 = 0x88;
}

fn invalid(what: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, what.into())
}

/// Write one frame with a single call, so that frames written from two threads to one socket
/// cannot interleave. `scratch` is reused between calls to spare an allocation per frame.
fn write_frame(to: &mut impl Write, scratch: &mut Vec<u8>, kind: u8, payload: &[u8]) -> io::Result<()> {
    if payload.len() > MAX_PAYLOAD {
        return Err(invalid(format!("a frame of {} bytes is too long", payload.len())));
    }
    scratch.clear();
    scratch.push(kind);
    scratch.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    scratch.extend_from_slice(payload);
    to.write_all(scratch)
}

/// Read one frame. `None` when the other side closed the connection between two frames.
fn read_frame(from: &mut impl Read) -> io::Result<Option<(u8, Vec<u8>)>> {
    let mut header = [0u8; 5];
    // Only the first byte may meet the end of the stream: after it the frame has begun.
    loop {
        match from.read(&mut header[..1]) {
            Ok(0) => return Ok(None),
            Ok(_) => break,
            Err(err) if err.kind() == io::ErrorKind::Interrupted => {}
            Err(err) => return Err(err),
        }
    }
    from.read_exact(&mut header[1..])?;
    let len = u32::from_le_bytes([header[1], header[2], header[3], header[4]]) as usize;
    if len > MAX_PAYLOAD {
        return Err(invalid(format!("a frame of {len} bytes is too long")));
    }
    let mut payload = vec![0u8; len];
    from.read_exact(&mut payload)?;
    Ok(Some((header[0], payload)))
}

/// Takes the fields of a payload apart, front to back.
struct Fields<'a>(&'a [u8]);

impl Fields<'_> {
    fn bytes(&mut self, n: usize) -> io::Result<&[u8]> {
        if self.0.len() < n {
            return Err(invalid("a frame is shorter than its kind needs"));
        }
        let (head, rest) = self.0.split_at(n);
        self.0 = rest;
        Ok(head)
    }

    fn u8(&mut self) -> io::Result<u8> {
        Ok(self.bytes(1)?[0])
    }

    fn u16(&mut self) -> io::Result<u16> {
        Ok(u16::from_le_bytes(self.bytes(2)?.try_into().unwrap()))
    }

    fn u32(&mut self) -> io::Result<u32> {
        Ok(u32::from_le_bytes(self.bytes(4)?.try_into().unwrap()))
    }

    fn u64(&mut self) -> io::Result<u64> {
        Ok(u64::from_le_bytes(self.bytes(8)?.try_into().unwrap()))
    }

    fn text(&mut self) -> io::Result<String> {
        let len = self.u16()? as usize;
        String::from_utf8(self.bytes(len)?.to_vec()).map_err(|_| invalid("text in a frame is not UTF-8"))
    }

    fn geometry(&mut self) -> io::Result<PtyGeometry> {
        Ok(PtyGeometry { rows: self.u16()?, cols: self.u16()?, pixel_width: self.u16()?, pixel_height: self.u16()? })
    }

    fn version(&mut self) -> io::Result<()> {
        match self.u8()? {
            VERSION => Ok(()),
            other => Err(io::Error::new(
                io::ErrorKind::Unsupported,
                format!("the other side speaks version {other} of the session protocol, this one version {VERSION}"),
            )),
        }
    }
}

fn push_text(out: &mut Vec<u8>, text: &str) {
    // Longer text is cut at a character boundary: titles and paths this long are not real.
    let mut end = text.len().min(u16::MAX as usize);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    out.extend_from_slice(&(end as u16).to_le_bytes());
    out.extend_from_slice(&text.as_bytes()[..end]);
}

fn push_geometry(out: &mut Vec<u8>, size: PtyGeometry) {
    for n in [size.rows, size.cols, size.pixel_width, size.pixel_height] {
        out.extend_from_slice(&n.to_le_bytes());
    }
}

impl ClientMessage {
    pub fn write(&self, to: &mut impl Write, scratch: &mut Vec<u8>) -> io::Result<()> {
        let mut fields = Vec::new();
        let kind = match self {
            ClientMessage::Attach { size } => {
                fields.push(VERSION);
                // A terminal has at least one row, so none stands for "keep the size".
                push_geometry(&mut fields, size.unwrap_or(PtyGeometry::new(0, 0)));
                kind::ATTACH
            }
            ClientMessage::Input(bytes) => return write_frame(to, scratch, kind::INPUT, bytes),
            ClientMessage::Resize(size) => {
                push_geometry(&mut fields, *size);
                kind::RESIZE
            }
            ClientMessage::Detach => kind::DETACH,
            ClientMessage::Kill => kind::KILL,
            ClientMessage::Info => {
                fields.push(VERSION);
                kind::INFO_REQUEST
            }
        };
        write_frame(to, scratch, kind, &fields)
    }

    /// Write bytes for the program as [`Input`](ClientMessage::Input) without copying them into
    /// a message first.
    pub fn write_input(to: &mut impl Write, scratch: &mut Vec<u8>, bytes: &[u8]) -> io::Result<()> {
        write_frame(to, scratch, kind::INPUT, bytes)
    }

    /// Read the next message; `None` when the client closed the connection.
    pub fn read(from: &mut impl Read) -> io::Result<Option<Self>> {
        let Some((kind, payload)) = read_frame(from)? else { return Ok(None) };
        let mut fields = Fields(&payload);
        Ok(Some(match kind {
            kind::ATTACH => {
                fields.version()?;
                let size = fields.geometry()?;
                ClientMessage::Attach { size: (size.rows > 0 && size.cols > 0).then_some(size) }
            }
            kind::INPUT => ClientMessage::Input(payload),
            kind::RESIZE => ClientMessage::Resize(fields.geometry()?),
            kind::DETACH => ClientMessage::Detach,
            kind::KILL => ClientMessage::Kill,
            kind::INFO_REQUEST => {
                fields.version()?;
                ClientMessage::Info
            }
            other => return Err(invalid(format!("a client cannot send a frame of kind {other:#04x}"))),
        }))
    }
}

impl HostMessage {
    pub fn write(&self, to: &mut impl Write, scratch: &mut Vec<u8>) -> io::Result<()> {
        let mut fields = Vec::new();
        let kind = match self {
            HostMessage::SnapshotStart(header) => {
                for n in [header.rows, header.cols, header.cursor_x, header.cursor_y] {
                    fields.extend_from_slice(&n.to_le_bytes());
                }
                fields.push(header.alt_screen as u8);
                fields.extend_from_slice(&header.history_rows.to_le_bytes());
                fields.extend_from_slice(&header.len.to_le_bytes());
                kind::SNAPSHOT_START
            }
            HostMessage::SnapshotData(bytes) => return write_frame(to, scratch, kind::SNAPSHOT_DATA, bytes),
            HostMessage::SnapshotEnd => kind::SNAPSHOT_END,
            HostMessage::Output(bytes) => return write_frame(to, scratch, kind::OUTPUT, bytes),
            HostMessage::Exited { code } => {
                fields.extend_from_slice(&code.to_le_bytes());
                kind::EXITED
            }
            HostMessage::Detached(reason) => {
                fields.push(match reason {
                    DetachReason::Requested => 1,
                    DetachReason::TakenOver => 2,
                });
                kind::DETACHED
            }
            HostMessage::Info(info) => {
                push_text(&mut fields, &info.id);
                fields.extend_from_slice(&info.host_pid.to_le_bytes());
                // Process ids start at 1, so 0 can stand for "none".
                fields.extend_from_slice(&info.program_pid.unwrap_or(0).to_le_bytes());
                for n in [info.rows, info.cols, info.cursor_x, info.cursor_y] {
                    fields.extend_from_slice(&n.to_le_bytes());
                }
                fields.push(info.alt_screen as u8);
                fields.push(info.attached as u8);
                fields.push(info.exit_code.is_some() as u8);
                fields.extend_from_slice(&info.exit_code.unwrap_or(0).to_le_bytes());
                push_text(&mut fields, &info.command);
                push_text(&mut fields, &info.title);
                fields.push(info.working_directory.is_some() as u8);
                push_text(&mut fields, info.working_directory.as_deref().unwrap_or(""));
                kind::INFO
            }
            HostMessage::Refused(why) => {
                push_text(&mut fields, why);
                kind::REFUSED
            }
        };
        write_frame(to, scratch, kind, &fields)
    }

    /// Write program output as [`Output`](HostMessage::Output) without copying it into a message
    /// first: this is the frame a host writes most.
    pub fn write_output(to: &mut impl Write, scratch: &mut Vec<u8>, bytes: &[u8]) -> io::Result<()> {
        write_frame(to, scratch, kind::OUTPUT, bytes)
    }

    /// Write one piece of a snapshot, likewise without copying.
    pub fn write_snapshot_data(to: &mut impl Write, scratch: &mut Vec<u8>, bytes: &[u8]) -> io::Result<()> {
        write_frame(to, scratch, kind::SNAPSHOT_DATA, bytes)
    }

    /// Read the next message; `None` when the host closed the connection.
    pub fn read(from: &mut impl Read) -> io::Result<Option<Self>> {
        let Some((kind, payload)) = read_frame(from)? else { return Ok(None) };
        let mut fields = Fields(&payload);
        Ok(Some(match kind {
            kind::SNAPSHOT_START => HostMessage::SnapshotStart(SnapshotHeader {
                rows: fields.u16()?,
                cols: fields.u16()?,
                cursor_x: fields.u16()?,
                cursor_y: fields.u16()?,
                alt_screen: fields.u8()? != 0,
                history_rows: fields.u32()?,
                len: fields.u64()?,
            }),
            kind::SNAPSHOT_DATA => HostMessage::SnapshotData(payload),
            kind::SNAPSHOT_END => HostMessage::SnapshotEnd,
            kind::OUTPUT => HostMessage::Output(payload),
            kind::EXITED => HostMessage::Exited { code: fields.u32()? },
            kind::DETACHED => HostMessage::Detached(match fields.u8()? {
                1 => DetachReason::Requested,
                2 => DetachReason::TakenOver,
                other => return Err(invalid(format!("unknown reason {other} for a detach"))),
            }),
            kind::INFO => {
                let id = fields.text()?;
                let host_pid = fields.u32()?;
                let program_pid = Some(fields.u32()?).filter(|&pid| pid != 0);
                let (rows, cols, cursor_x, cursor_y) = (fields.u16()?, fields.u16()?, fields.u16()?, fields.u16()?);
                let (alt_screen, attached) = (fields.u8()? != 0, fields.u8()? != 0);
                let (exited, code) = (fields.u8()? != 0, fields.u32()?);
                let (command, title) = (fields.text()?, fields.text()?);
                let (has_directory, directory) = (fields.u8()? != 0, fields.text()?);
                HostMessage::Info(SessionInfo {
                    id,
                    host_pid,
                    program_pid,
                    rows,
                    cols,
                    cursor_x,
                    cursor_y,
                    alt_screen,
                    attached,
                    exit_code: exited.then_some(code),
                    command,
                    title,
                    working_directory: has_directory.then_some(directory),
                })
            }
            kind::REFUSED => HostMessage::Refused(fields.text()?),
            other => return Err(invalid(format!("a host cannot send a frame of kind {other:#04x}"))),
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn info() -> SessionInfo {
        SessionInfo {
            id: "tab-3".into(),
            host_pid: 4242,
            program_pid: Some(4243),
            rows: 24,
            cols: 80,
            cursor_x: 7,
            cursor_y: 3,
            alt_screen: true,
            attached: true,
            exit_code: Some(3),
            command: "/bin/sh -c 'echo zażółć'".into(),
            title: "build log".into(),
            working_directory: Some("file://host/home/user".into()),
        }
    }

    #[test]
    fn every_client_message_survives_the_wire() {
        let size = PtyGeometry { rows: 30, cols: 100, pixel_width: 800, pixel_height: 480 };
        let messages = [
            ClientMessage::Attach { size: Some(size) },
            ClientMessage::Attach { size: None },
            ClientMessage::Input(b"ls -l\r".to_vec()),
            ClientMessage::Input(Vec::new()),
            ClientMessage::Resize(size),
            ClientMessage::Detach,
            ClientMessage::Kill,
            ClientMessage::Info,
        ];
        let (mut wire, mut scratch) = (Vec::new(), Vec::new());
        for message in &messages {
            message.write(&mut wire, &mut scratch).unwrap();
        }
        let mut reader = wire.as_slice();
        for message in &messages {
            assert_eq!(ClientMessage::read(&mut reader).unwrap().as_ref(), Some(message));
        }
        assert_eq!(ClientMessage::read(&mut reader).unwrap(), None, "then the stream ends cleanly");
    }

    #[test]
    fn every_host_message_survives_the_wire() {
        let header = SnapshotHeader {
            rows: 24,
            cols: 80,
            cursor_x: 79,
            cursor_y: 23,
            alt_screen: true,
            history_rows: 10_000,
            len: 5_000_000_000,
        };
        let messages = [
            HostMessage::SnapshotStart(header),
            HostMessage::SnapshotData(b"\x1bc\x1b[31mred".to_vec()),
            HostMessage::SnapshotEnd,
            HostMessage::Output(vec![0, 255, 27, 10]),
            HostMessage::Exited { code: 130 },
            HostMessage::Detached(DetachReason::Requested),
            HostMessage::Detached(DetachReason::TakenOver),
            HostMessage::Info(info()),
            HostMessage::Info(SessionInfo { program_pid: None, exit_code: None, working_directory: None, ..info() }),
            HostMessage::Refused("no".into()),
        ];
        let (mut wire, mut scratch) = (Vec::new(), Vec::new());
        for message in &messages {
            message.write(&mut wire, &mut scratch).unwrap();
        }
        HostMessage::write_output(&mut wire, &mut scratch, b"more").unwrap();
        let mut reader = wire.as_slice();
        for message in &messages {
            assert_eq!(HostMessage::read(&mut reader).unwrap().as_ref(), Some(message));
        }
        assert_eq!(HostMessage::read(&mut reader).unwrap(), Some(HostMessage::Output(b"more".to_vec())));
        assert_eq!(HostMessage::read(&mut reader).unwrap(), None);
    }

    #[test]
    fn a_frame_is_five_bytes_and_the_payload() {
        let (mut wire, mut scratch) = (Vec::new(), Vec::new());
        ClientMessage::Input(b"hi".to_vec()).write(&mut wire, &mut scratch).unwrap();
        assert_eq!(wire, [0x02, 2, 0, 0, 0, b'h', b'i']);
    }

    #[test]
    fn a_stream_that_is_not_this_protocol_is_refused_not_trusted() {
        // A length far beyond the limit: no memory is set aside for it.
        let huge = [0x84, 0xff, 0xff, 0xff, 0x7f];
        assert_eq!(HostMessage::read(&mut huge.as_slice()).unwrap_err().kind(), io::ErrorKind::InvalidData);
        // A kind only the other side may send, and one nobody sends.
        let (mut wire, mut scratch) = (Vec::new(), Vec::new());
        HostMessage::SnapshotEnd.write(&mut wire, &mut scratch).unwrap();
        assert!(ClientMessage::read(&mut wire.as_slice()).is_err());
        assert!(HostMessage::read(&mut [0x7f, 0, 0, 0, 0].as_slice()).is_err());
        // A frame cut short, in its header and in its payload.
        assert!(ClientMessage::read(&mut [0x02, 5, 0].as_slice()).is_err());
        assert!(ClientMessage::read(&mut [0x02, 5, 0, 0, 0, b'x'].as_slice()).is_err());
        // A resize with half its numbers.
        assert!(ClientMessage::read(&mut [0x03, 2, 0, 0, 0, 24, 0].as_slice()).is_err());
    }

    #[test]
    fn another_version_is_told_apart() {
        let mut wire = vec![0x01, 9, 0, 0, 0, VERSION + 1];
        wire.extend_from_slice(&[0; 8]);
        assert_eq!(ClientMessage::read(&mut wire.as_slice()).unwrap_err().kind(), io::ErrorKind::Unsupported);
    }

    #[test]
    fn text_too_long_for_its_length_field_is_cut_at_a_character() {
        let long = "ż".repeat(40_000);
        let (mut wire, mut scratch) = (Vec::new(), Vec::new());
        HostMessage::Refused(long).write(&mut wire, &mut scratch).unwrap();
        let Some(HostMessage::Refused(text)) = HostMessage::read(&mut wire.as_slice()).unwrap() else {
            panic!("not a refusal");
        };
        assert_eq!(text.chars().count(), 32_767);
    }
}
