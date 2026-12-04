//! Native Linux D-Bus binary wire codec, address resolution, and SASL EXTERNAL
//! authentication over `tokio::net::UnixStream`.

use std::io;
use std::path::PathBuf;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;

pub(super) const MSG_METHOD_CALL: u8 = 1;
pub(super) const MSG_METHOD_RETURN: u8 = 2;
pub(super) const MSG_ERROR: u8 = 3;
pub(super) const MSG_SIGNAL: u8 = 4;
pub(super) const FLAG_NO_REPLY_EXPECTED: u8 = 1;

const HDR_PATH: u8 = 1;
const HDR_INTERFACE: u8 = 2;
const HDR_MEMBER: u8 = 3;
const HDR_ERROR_NAME: u8 = 4;
const HDR_REPLY_SERIAL: u8 = 5;
const HDR_DESTINATION: u8 = 6;
const HDR_SENDER: u8 = 7;
const HDR_SIGNATURE: u8 = 8;

const MAX_HEADER_FIELDS_BYTES: usize = 1024 * 1024;
const MAX_BODY_BYTES: usize = 16 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum BusAddress {
    UnixPath(PathBuf),
    UnixAbstract(Vec<u8>),
}

pub(super) fn session_bus_address() -> Option<BusAddress> {
    if let Ok(raw) = std::env::var("DBUS_SESSION_BUS_ADDRESS")
        && !raw.is_empty()
    {
        return parse_bus_address(&raw);
    }
    let runtime_dir = std::env::var_os("XDG_RUNTIME_DIR")?;
    let path = PathBuf::from(runtime_dir).join("bus");
    path.exists().then_some(BusAddress::UnixPath(path))
}

pub(super) fn parse_bus_address(raw: &str) -> Option<BusAddress> {
    for entry in raw.split(';') {
        let Some(params) = entry.strip_prefix("unix:") else {
            continue;
        };
        for pair in params.split(',') {
            if let Some(value) = pair.strip_prefix("path=")
                && let Some(decoded) = percent_decode(value)
                && let Ok(text) = String::from_utf8(decoded)
            {
                return Some(BusAddress::UnixPath(PathBuf::from(text)));
            }
            if let Some(value) = pair.strip_prefix("abstract=")
                && let Some(decoded) = percent_decode(value)
            {
                return Some(BusAddress::UnixAbstract(decoded));
            }
        }
    }
    None
}

fn percent_decode(input: &str) -> Option<Vec<u8>> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hi = hex_nibble(*bytes.get(i + 1)?)?;
            let lo = hex_nibble(*bytes.get(i + 2)?)?;
            out.push((hi << 4) | lo);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    Some(out)
}

fn hex_nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

pub(super) async fn connect(address: &BusAddress) -> io::Result<UnixStream> {
    match address {
        BusAddress::UnixPath(path) => UnixStream::connect(path).await,
        BusAddress::UnixAbstract(name) => {
            use std::os::linux::net::SocketAddrExt;
            let addr = std::os::unix::net::SocketAddr::from_abstract_name(name)?;
            let stream = std::os::unix::net::UnixStream::connect_addr(&addr)?;
            stream.set_nonblocking(true)?;
            UnixStream::from_std(stream)
        }
    }
}

pub(super) async fn authenticate<R, W>(
    reader: &mut BufReader<R>,
    writer: &mut W,
    euid: u32,
) -> io::Result<()>
where
    R: tokio::io::AsyncRead + Unpin,
    W: tokio::io::AsyncWrite + Unpin,
{
    let uid_str = euid.to_string();
    let mut auth = Vec::with_capacity(18 + uid_str.len() * 2);
    auth.push(0);
    auth.extend_from_slice(b"AUTH EXTERNAL ");
    for byte in uid_str.as_bytes() {
        const HEX: &[u8; 16] = b"0123456789abcdef";
        auth.push(HEX[usize::from(byte >> 4)]);
        auth.push(HEX[usize::from(byte & 0x0F)]);
    }
    auth.extend_from_slice(b"\r\n");
    writer.write_all(&auth).await?;
    writer.flush().await?;

    let mut line = String::new();
    let n = reader.read_line(&mut line).await?;
    if n == 0 || !line.starts_with("OK ") {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "D-Bus SASL EXTERNAL authentication rejected",
        ));
    }
    writer.write_all(b"BEGIN\r\n").await?;
    writer.flush().await?;
    Ok(())
}

pub(super) struct Message {
    pub(super) msg_type: u8,
    pub(super) flags: u8,
    pub(super) serial: u32,
    pub(super) path: Option<String>,
    pub(super) interface: Option<String>,
    pub(super) member: Option<String>,
    pub(super) error_name: Option<String>,
    pub(super) reply_serial: Option<u32>,
    pub(super) sender: Option<String>,
    pub(super) body: Vec<u8>,
    pub(super) little_endian: bool,
}

pub(super) async fn read_message<R: tokio::io::AsyncRead + Unpin>(
    reader: &mut BufReader<R>,
) -> io::Result<Message> {
    let mut fixed = [0_u8; 16];
    reader.read_exact(&mut fixed).await?;
    let little_endian = match fixed[0] {
        b'l' => true,
        b'B' => false,
        _ => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid D-Bus endianness",
            ));
        }
    };
    if fixed[3] != 1 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "unsupported D-Bus protocol version",
        ));
    }
    let body_len = decode_u32(&fixed[4..8], little_endian) as usize;
    let serial = decode_u32(&fixed[8..12], little_endian);
    let fields_len = decode_u32(&fixed[12..16], little_endian) as usize;
    if fields_len > MAX_HEADER_FIELDS_BYTES || body_len > MAX_BODY_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "D-Bus message exceeds size limit",
        ));
    }
    let padded_fields = (fields_len + 7) & !7;
    let mut fields_buf = vec![0_u8; padded_fields];
    reader.read_exact(&mut fields_buf).await?;
    let mut body = vec![0_u8; body_len];
    reader.read_exact(&mut body).await?;

    let mut path = None;
    let mut interface = None;
    let mut member = None;
    let mut error_name = None;
    let mut reply_serial = None;
    let mut sender = None;

    let mut dec = Decoder::new(&fields_buf[..fields_len], little_endian);
    while dec.pos < fields_len {
        dec.pad(8).map_err(invalid_data)?;
        let code = dec.read_u8().map_err(invalid_data)?;
        let sig = dec.read_signature().map_err(invalid_data)?;
        match (code, sig.as_str()) {
            (HDR_PATH, "o") => path = Some(dec.read_string().map_err(invalid_data)?),
            (HDR_INTERFACE, "s") => interface = Some(dec.read_string().map_err(invalid_data)?),
            (HDR_MEMBER, "s") => member = Some(dec.read_string().map_err(invalid_data)?),
            (HDR_ERROR_NAME, "s") => error_name = Some(dec.read_string().map_err(invalid_data)?),
            (HDR_REPLY_SERIAL, "u") => reply_serial = Some(dec.read_u32().map_err(invalid_data)?),
            (HDR_SENDER, "s") => sender = Some(dec.read_string().map_err(invalid_data)?),
            _ => dec.skip_by_signature(&sig).map_err(invalid_data)?,
        }
    }

    Ok(Message {
        msg_type: fixed[1],
        flags: fixed[2],
        serial,
        path,
        interface,
        member,
        error_name,
        reply_serial,
        sender,
        body,
        little_endian,
    })
}

fn invalid_data(msg: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, msg)
}

fn decode_u32(bytes: &[u8], little_endian: bool) -> u32 {
    let raw = [bytes[0], bytes[1], bytes[2], bytes[3]];
    if little_endian {
        u32::from_le_bytes(raw)
    } else {
        u32::from_be_bytes(raw)
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "D-Bus method call header fields mirror the wire header layout directly"
)]
pub(super) fn build_method_call(
    serial: u32,
    flags: u8,
    destination: &str,
    path: &str,
    interface: &str,
    member: &str,
    signature: &str,
    body: &[u8],
) -> Vec<u8> {
    let mut enc = Encoder::new();
    enc.buf
        .extend_from_slice(&[b'l', MSG_METHOD_CALL, flags, 1]);
    enc.write_u32(body.len() as u32);
    enc.write_u32(serial);
    enc.write_array(8, |fields| {
        write_hdr_field(fields, HDR_PATH, "o", |v| v.write_object_path(path));
        write_hdr_field(fields, HDR_INTERFACE, "s", |v| v.write_string(interface));
        write_hdr_field(fields, HDR_MEMBER, "s", |v| v.write_string(member));
        write_hdr_field(fields, HDR_DESTINATION, "s", |v| {
            v.write_string(destination)
        });
        if !signature.is_empty() {
            write_hdr_field(fields, HDR_SIGNATURE, "g", |v| v.write_signature(signature));
        }
    });
    enc.pad(8);
    enc.buf.extend_from_slice(body);
    enc.buf
}

pub(super) fn build_signal(serial: u32, path: &str, interface: &str, member: &str) -> Vec<u8> {
    let mut enc = Encoder::new();
    enc.buf.extend_from_slice(&[b'l', MSG_SIGNAL, 0, 1]);
    enc.write_u32(0);
    enc.write_u32(serial);
    enc.write_array(8, |fields| {
        write_hdr_field(fields, HDR_PATH, "o", |v| v.write_object_path(path));
        write_hdr_field(fields, HDR_INTERFACE, "s", |v| v.write_string(interface));
        write_hdr_field(fields, HDR_MEMBER, "s", |v| v.write_string(member));
    });
    enc.pad(8);
    enc.buf
}

pub(super) fn build_method_return(
    serial: u32,
    reply_serial: u32,
    destination: Option<&str>,
    signature: &str,
    body: &[u8],
) -> Vec<u8> {
    let mut enc = Encoder::new();
    enc.buf.extend_from_slice(&[b'l', MSG_METHOD_RETURN, 0, 1]);
    enc.write_u32(body.len() as u32);
    enc.write_u32(serial);
    enc.write_array(8, |fields| {
        write_hdr_field(fields, HDR_REPLY_SERIAL, "u", |v| v.write_u32(reply_serial));
        if let Some(dest) = destination {
            write_hdr_field(fields, HDR_DESTINATION, "s", |v| v.write_string(dest));
        }
        if !signature.is_empty() {
            write_hdr_field(fields, HDR_SIGNATURE, "g", |v| v.write_signature(signature));
        }
    });
    enc.pad(8);
    enc.buf.extend_from_slice(body);
    enc.buf
}

pub(super) fn build_error_reply(
    serial: u32,
    reply_serial: u32,
    destination: Option<&str>,
    error_name: &str,
    detail: &str,
) -> Vec<u8> {
    let mut body = Encoder::new();
    body.write_string(detail);
    let mut enc = Encoder::new();
    enc.buf.extend_from_slice(&[b'l', MSG_ERROR, 0, 1]);
    enc.write_u32(body.buf.len() as u32);
    enc.write_u32(serial);
    enc.write_array(8, |fields| {
        write_hdr_field(fields, HDR_ERROR_NAME, "s", |v| v.write_string(error_name));
        write_hdr_field(fields, HDR_REPLY_SERIAL, "u", |v| v.write_u32(reply_serial));
        if let Some(dest) = destination {
            write_hdr_field(fields, HDR_DESTINATION, "s", |v| v.write_string(dest));
        }
        write_hdr_field(fields, HDR_SIGNATURE, "g", |v| v.write_signature("s"));
    });
    enc.pad(8);
    enc.buf.extend_from_slice(&body.buf);
    enc.buf
}

fn write_hdr_field(enc: &mut Encoder, code: u8, sig: &str, value: impl FnOnce(&mut Encoder)) {
    enc.write_struct(|s| {
        s.write_u8(code);
        s.write_variant(sig, value);
    });
}

pub(super) struct Encoder {
    pub(super) buf: Vec<u8>,
}

impl Encoder {
    pub(super) fn new() -> Self {
        Self { buf: Vec::new() }
    }

    pub(super) fn pad(&mut self, align: usize) {
        let rem = self.buf.len() % align;
        if rem != 0 {
            self.buf.resize(self.buf.len() + (align - rem), 0);
        }
    }

    pub(super) fn write_u8(&mut self, value: u8) {
        self.buf.push(value);
    }

    pub(super) fn write_bool(&mut self, value: bool) {
        self.write_u32(u32::from(value));
    }

    pub(super) fn write_i32(&mut self, value: i32) {
        self.pad(4);
        self.buf.extend_from_slice(&value.to_le_bytes());
    }

    pub(super) fn write_u32(&mut self, value: u32) {
        self.pad(4);
        self.buf.extend_from_slice(&value.to_le_bytes());
    }

    pub(super) fn write_string(&mut self, value: &str) {
        self.write_u32(value.len() as u32);
        self.buf.extend_from_slice(value.as_bytes());
        self.buf.push(0);
    }

    pub(super) fn write_object_path(&mut self, value: &str) {
        self.write_string(value);
    }

    pub(super) fn write_signature(&mut self, value: &str) {
        self.write_u8(value.len() as u8);
        self.buf.extend_from_slice(value.as_bytes());
        self.buf.push(0);
    }

    pub(super) fn write_array(&mut self, elem_align: usize, f: impl FnOnce(&mut Self)) {
        self.pad(4);
        let len_pos = self.buf.len();
        self.buf.extend_from_slice(&[0; 4]);
        self.pad(elem_align);
        let start = self.buf.len();
        f(self);
        let byte_len = (self.buf.len() - start) as u32;
        self.buf[len_pos..len_pos + 4].copy_from_slice(&byte_len.to_le_bytes());
    }

    pub(super) fn write_struct(&mut self, f: impl FnOnce(&mut Self)) {
        self.pad(8);
        f(self);
    }

    pub(super) fn write_dict_entry(&mut self, f: impl FnOnce(&mut Self)) {
        self.pad(8);
        f(self);
    }

    pub(super) fn write_variant(&mut self, sig: &str, f: impl FnOnce(&mut Self)) {
        self.write_signature(sig);
        f(self);
    }
}

pub(super) struct Decoder<'a> {
    pub(super) data: &'a [u8],
    pub(super) pos: usize,
    little_endian: bool,
}

impl<'a> Decoder<'a> {
    pub(super) fn new(data: &'a [u8], little_endian: bool) -> Self {
        Self {
            data,
            pos: 0,
            little_endian,
        }
    }

    pub(super) fn pad(&mut self, align: usize) -> Result<(), &'static str> {
        let rem = self.pos % align;
        if rem != 0 {
            let next = self
                .pos
                .checked_add(align - rem)
                .ok_or("D-Bus padding overflow")?;
            if next > self.data.len() {
                return Err("truncated D-Bus padding");
            }
            self.pos = next;
        }
        Ok(())
    }

    pub(super) fn read_u8(&mut self) -> Result<u8, &'static str> {
        let byte = *self.data.get(self.pos).ok_or("truncated D-Bus byte")?;
        self.pos += 1;
        Ok(byte)
    }

    pub(super) fn read_u32(&mut self) -> Result<u32, &'static str> {
        self.pad(4)?;
        let end = self.pos.checked_add(4).ok_or("truncated D-Bus u32")?;
        let slice = self.data.get(self.pos..end).ok_or("truncated D-Bus u32")?;
        self.pos = end;
        Ok(decode_u32(slice, self.little_endian))
    }

    pub(super) fn read_i32(&mut self) -> Result<i32, &'static str> {
        self.read_u32().map(|v| v as i32)
    }

    pub(super) fn read_string(&mut self) -> Result<String, &'static str> {
        let len = self.read_u32()? as usize;
        let end = self.pos.checked_add(len).ok_or("truncated D-Bus string")?;
        let slice = self
            .data
            .get(self.pos..end)
            .ok_or("truncated D-Bus string")?;
        let nul = *self.data.get(end).ok_or("missing D-Bus NUL terminator")?;
        if nul != 0 {
            return Err("non-NUL-terminated D-Bus string");
        }
        self.pos = end + 1;
        String::from_utf8(slice.to_vec()).map_err(|_| "non-UTF-8 D-Bus string")
    }

    pub(super) fn read_signature(&mut self) -> Result<String, &'static str> {
        let len = usize::from(self.read_u8()?);
        let end = self
            .pos
            .checked_add(len)
            .ok_or("truncated D-Bus signature")?;
        let slice = self
            .data
            .get(self.pos..end)
            .ok_or("truncated D-Bus signature")?;
        let nul = *self.data.get(end).ok_or("missing D-Bus signature NUL")?;
        if nul != 0 {
            return Err("non-NUL-terminated D-Bus signature");
        }
        self.pos = end + 1;
        String::from_utf8(slice.to_vec()).map_err(|_| "non-UTF-8 D-Bus signature")
    }

    pub(super) fn read_i32_array(&mut self) -> Result<Vec<i32>, &'static str> {
        let byte_len = self.read_u32()? as usize;
        self.pad(4)?;
        let end = self
            .pos
            .checked_add(byte_len)
            .ok_or("truncated D-Bus array")?;
        if end > self.data.len() || !byte_len.is_multiple_of(4) {
            return Err("invalid D-Bus i32 array");
        }
        let mut out = Vec::with_capacity(byte_len / 4);
        while self.pos < end {
            out.push(self.read_i32()?);
        }
        Ok(out)
    }

    pub(super) fn skip_variant(&mut self) -> Result<(), &'static str> {
        let sig = self.read_signature()?;
        self.skip_by_signature(&sig)
    }

    fn skip_by_signature(&mut self, sig: &str) -> Result<(), &'static str> {
        let mut rest = sig.as_bytes();
        while !rest.is_empty() {
            rest = self.skip_one_type(rest)?;
        }
        Ok(())
    }

    fn skip_one_type<'s>(&mut self, sig: &'s [u8]) -> Result<&'s [u8], &'static str> {
        let (&first, tail) = sig.split_first().ok_or("empty D-Bus type")?;
        match first {
            b'y' => {
                self.read_u8()?;
                Ok(tail)
            }
            b'n' | b'q' => {
                self.pad(2)?;
                self.advance(2)?;
                Ok(tail)
            }
            b'b' | b'i' | b'u' | b'h' => {
                self.pad(4)?;
                self.advance(4)?;
                Ok(tail)
            }
            b'x' | b't' | b'd' => {
                self.pad(8)?;
                self.advance(8)?;
                Ok(tail)
            }
            b's' | b'o' => {
                let len = self.read_u32()? as usize;
                self.advance(len + 1)?;
                Ok(tail)
            }
            b'g' => {
                let len = usize::from(self.read_u8()?);
                self.advance(len + 1)?;
                Ok(tail)
            }
            b'v' => {
                self.skip_variant()?;
                Ok(tail)
            }
            b'a' => {
                let elem_align = type_alignment(*tail.first().ok_or("truncated array signature")?)?;
                let byte_len = self.read_u32()? as usize;
                self.pad(elem_align)?;
                self.advance(byte_len)?;
                skip_signature_type(tail)
            }
            b'(' | b'{' => {
                let close = if first == b'(' { b')' } else { b'}' };
                self.pad(8)?;
                let mut cur = tail;
                while let Some(&b) = cur.first() {
                    if b == close {
                        return Ok(&cur[1..]);
                    }
                    cur = self.skip_one_type(cur)?;
                }
                Err("unclosed D-Bus container signature")
            }
            _ => Err("unsupported D-Bus type"),
        }
    }

    fn advance(&mut self, len: usize) -> Result<(), &'static str> {
        let end = self.pos.checked_add(len).ok_or("D-Bus offset overflow")?;
        if end > self.data.len() {
            return Err("truncated D-Bus value");
        }
        self.pos = end;
        Ok(())
    }
}

fn type_alignment(code: u8) -> Result<usize, &'static str> {
    match code {
        b'y' | b'g' | b'v' => Ok(1),
        b'n' | b'q' => Ok(2),
        b'b' | b'i' | b'u' | b's' | b'o' | b'h' | b'a' => Ok(4),
        b'x' | b't' | b'd' | b'(' | b'{' => Ok(8),
        _ => Err("unsupported D-Bus type"),
    }
}

fn skip_signature_type(sig: &[u8]) -> Result<&[u8], &'static str> {
    let (&first, tail) = sig.split_first().ok_or("empty D-Bus signature")?;
    match first {
        b'a' => skip_signature_type(tail),
        b'(' | b'{' => {
            let close = if first == b'(' { b')' } else { b'}' };
            let mut cur = tail;
            while let Some(&b) = cur.first() {
                if b == close {
                    return Ok(&cur[1..]);
                }
                cur = skip_signature_type(cur)?;
            }
            Err("unclosed D-Bus container signature")
        }
        _ => Ok(tail),
    }
}
