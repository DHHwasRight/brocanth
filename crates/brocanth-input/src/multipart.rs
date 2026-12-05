//! `multipart/form-data`, read into the text fields a schema checks and the
//! files a store takes.
//!
//! # Why this is a third carrier and not a second form
//!
//! A urlencoded body is text and nothing else, so one function turns it into
//! a [`zod::Input`] and the handler is done. A multipart body carries two
//! kinds of thing at once: fields, which are text and belong to the schema,
//! and files, which are bytes and belong to a store. One return value cannot
//! be both, so [`Multipart`] holds them apart: [`Multipart::input`] gives the
//! fields under the same rules a urlencoded form gets, and
//! [`Multipart::files`] gives the rest.
//!
//! ```
//! use brocanth_input::Entrance;
//!
//! let body = b"--x\r\n\
//!     Content-Disposition: form-data; name=\"title\"\r\n\r\n\
//!     A cat\r\n\
//!     --x\r\n\
//!     Content-Disposition: form-data; name=\"photo\"; filename=\"cat.png\"\r\n\
//!     Content-Type: image/png\r\n\r\n\
//!     \x89PNG\r\n\
//!     --x--\r\n";
//!
//! let at = Entrance::new(Some("multipart/form-data; boundary=x"), "", body);
//! let sent = at.multipart().unwrap();
//!
//! assert_eq!(sent.field("title"), Some("A cat"));
//! let photo = sent.file("photo").unwrap();
//! assert_eq!(photo.filename(), Some("cat.png"));
//! assert_eq!(photo.bytes(), b"\x89PNG");
//! ```
//!
//! A file goes on to `brocanth-storage` as
//! `ObjectInfo::new().with_filename(..).with_declared_type(..)`, which is why
//! [`FilePart`] keeps the name and the type the client claimed and changes
//! neither. The store sniffs the bytes and ignores the claim; this crate does
//! not sniff, because then two crates would decide the same thing and one of
//! them would be wrong.
//!
//! # Limits
//!
//! A multipart parser with no caps is a denial-of-service hole: the body is
//! held in memory, each part is an allocation, and a header block with no end
//! is a scan to the last byte. Four caps answer that, all in [`Limits`], all
//! checked before the memory they guard is taken. A body over one of them is
//! a [`Fault`] whose [`status`](Fault::status) is 413.
//!
//! # A body as it arrives
//!
//! [`Reader`] is the one grammar. It reads a body in chunks of any size and
//! answers [`Event`]s: a field, a file's head, its bytes, its end. Its memory
//! is the chunk and about one boundary, so a file of any size passes through
//! it to a store. [`Multipart::parse_with`] is a loop over it, so a test of
//! one is a test of the other.
//!
//! # Not done
//!
//! * `Content-Transfer-Encoding` is read and ignored. RFC 7578 §4.7 tells a
//!   client not to send one, and no browser does.
//! * `filename*` (RFC 5987) is not read. No browser sends it for a form part;
//!   they percent-encode the few bytes that would need it into `filename`.

use zod::{Input, Value};

/// How much of a multipart body this crate will read.
///
/// Every field is a ceiling, not a target. See [`Limits::DEFAULT`] for the
/// numbers and the reason behind each one.
///
/// A text field has no cap of its own: `total_bytes` already bounds it, and
/// a second number for the same thing is a second number to get wrong.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Limits {
    /// The whole body, before a byte of it is copied.
    pub total_bytes: usize,
    /// One file part's content.
    pub file_bytes: usize,
    /// How many parts the body may hold.
    pub parts: usize,
    /// One part's header block, including the blank line that ends it.
    pub header_bytes: usize,
}

impl Limits {
    /// What a caller gets when it does not say.
    ///
    /// * `total_bytes`, 16 MiB. The body is in memory in one piece, so this
    ///   is what one request may cost the process. The server's own cap,
    ///   `brocanth_server::Server::max_body`, is 16 MiB by default too, and
    ///   it is the first line: raise both together, or a larger limit here
    ///   is never reached.
    /// * `file_bytes`, 8 MiB. A photo from a phone or a scanned page fits. A
    ///   video does not: a video wants [`Reader`], which streams a file to a
    ///   store and never holds it whole.
    /// * `parts`, 64. A long form with a group of checkboxes and a few files
    ///   fits. Each part costs an allocation, so this is the cap that stops a
    ///   million empty parts from costing a million allocations.
    /// * `header_bytes`, 8 KiB. A part's headers are a disposition and a
    ///   type, under 300 bytes in practice. 8 KiB is what the usual front
    ///   proxies allow a whole request header block, so nothing a proxy
    ///   passes is refused here.
    pub const DEFAULT: Limits = Limits {
        total_bytes: 16 * 1024 * 1024,
        file_bytes: 8 * 1024 * 1024,
        parts: 64,
        header_bytes: 8 * 1024,
    };
}

impl Default for Limits {
    fn default() -> Limits {
        Limits::DEFAULT
    }
}

/// Why a multipart body could not be read.
///
/// Two groups, and the group decides the status. A body this parser could not
/// follow is 400: it arrived broken and no header will fix it. A body over a
/// cap is 413: it arrived whole and it is too big.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Fault {
    /// The content type says `multipart/form-data` and names no boundary.
    NoBoundary,
    /// The boundary is empty, over 70 characters, or holds a byte RFC 2046
    /// does not allow in one.
    BadBoundary,
    /// The body does not open with the boundary.
    NoFirstBoundary,
    /// The body ended before the closing boundary.
    Truncated,
    /// A part's headers never reach the blank line that ends them.
    NoHeaderEnd,
    /// A header line with no colon in it.
    BadHeader(String),
    /// A part with no `Content-Disposition: form-data; name=...`.
    Unnamed,
    /// A text field whose bytes are not UTF-8.
    NotText(String),
    /// The body is over [`Limits::total_bytes`].
    BodyTooLarge {
        /// What arrived.
        bytes: usize,
        /// What was allowed.
        limit: usize,
    },
    /// A file is over [`Limits::file_bytes`].
    FileTooLarge {
        /// The field that carried it.
        name: String,
        /// What was allowed.
        limit: usize,
    },
    /// The body holds more parts than [`Limits::parts`].
    TooManyParts {
        /// What was allowed.
        limit: usize,
    },
    /// A part's header block is over [`Limits::header_bytes`].
    HeadersTooLarge {
        /// What was allowed.
        limit: usize,
    },
}

impl Fault {
    /// The status this deserves.
    ///
    /// 413 when the body is too big, because the client can send less. 400
    /// otherwise, because the bytes are wrong and sending fewer of them will
    /// not help.
    pub const fn status(&self) -> u16 {
        match self {
            Fault::BodyTooLarge { .. }
            | Fault::FileTooLarge { .. }
            | Fault::TooManyParts { .. }
            | Fault::HeadersTooLarge { .. } => 413,
            _ => 400,
        }
    }
}

impl std::fmt::Display for Fault {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Fault::NoBoundary => f.write_str(
                "the content type names no boundary\n\
                 help: send `multipart/form-data; boundary=...`, as a form with \
                 `enctype=\"multipart/form-data\"` does",
            ),
            Fault::BadBoundary => f.write_str(
                "the boundary is not a boundary\n\
                 help: use 1 to 70 letters, digits or `'()+_,-./:=?` as the boundary",
            ),
            Fault::NoFirstBoundary => f.write_str(
                "the body does not open with the boundary\n\
                 help: start the body with `--` and the boundary the content type names",
            ),
            Fault::Truncated => f.write_str(
                "the body ended before the closing boundary\n\
                 help: send the whole body again; it ends with `--`, the boundary and `--`",
            ),
            Fault::NoHeaderEnd => f.write_str(
                "a part's headers have no end\n\
                 help: end each part's headers with an empty line",
            ),
            Fault::BadHeader(line) => write!(
                f,
                "a header line with no colon: `{line}`\n\
                 help: write each part header as `Name: value`"
            ),
            Fault::Unnamed => f.write_str(
                "a part with no name\n\
                 help: give each part `Content-Disposition: form-data; name=\"...\"`",
            ),
            Fault::NotText(name) => write!(
                f,
                "the field `{name}` is not UTF-8\n\
                 help: send `{name}` as UTF-8 text, or as a file with a filename"
            ),
            Fault::BodyTooLarge { bytes, limit } => write!(
                f,
                "the body is {bytes} bytes and the limit is {limit}\n\
                 help: send a smaller body, or raise `Limits::total_bytes` and the server's \
                 `max_body` together"
            ),
            Fault::FileTooLarge { name, limit } => write!(
                f,
                "the file `{name}` is over the limit of {limit} bytes\n\
                 help: send a smaller file, or raise `Limits::file_bytes`"
            ),
            Fault::TooManyParts { limit } => write!(
                f,
                "more than {limit} parts\n\
                 help: send fewer fields, or raise `Limits::parts`"
            ),
            Fault::HeadersTooLarge { limit } => write!(
                f,
                "a part's headers are over the limit of {limit} bytes\n\
                 help: send shorter part headers, or raise `Limits::header_bytes`"
            ),
        }
    }
}

impl std::error::Error for Fault {}

/// One part that carried a filename.
///
/// The filename and the media type are what the client said, kept and not
/// believed. `brocanth-storage` takes both as a claim and reads the real type
/// off the bytes.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct FilePart {
    name: String,
    filename: Option<String>,
    declared_type: Option<String>,
    bytes: Vec<u8>,
}

impl FilePart {
    /// The form field this arrived under.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The filename the client claimed, if it claimed one that is not empty.
    ///
    /// A file input a person left alone still sends a part, with an empty
    /// filename and no bytes. That part is still a file here, because the
    /// handler is the one that knows whether an empty upload is a mistake.
    pub fn filename(&self) -> Option<&str> {
        self.filename.as_deref()
    }

    /// The media type the client claimed, if it claimed one.
    ///
    /// Hand this to `ObjectInfo::with_declared_type` and let the store decide
    /// what the bytes really are.
    pub fn declared_type(&self) -> Option<&str> {
        self.declared_type.as_deref()
    }

    /// The content, as it arrived.
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// How many bytes arrived.
    pub fn len(&self) -> usize {
        self.bytes.len()
    }

    /// Whether no bytes arrived, which is what an untouched file input sends.
    pub fn is_empty(&self) -> bool {
        self.bytes.is_empty()
    }

    /// The content, moved out, for a store that takes ownership.
    pub fn into_bytes(self) -> Vec<u8> {
        self.bytes
    }
}

/// A `multipart/form-data` body, read.
///
/// The text fields and the files are apart, because a schema wants the first
/// and a store wants the second.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct Multipart {
    fields: Vec<(String, String)>,
    files: Vec<FilePart>,
}

impl Multipart {
    /// Read a body under [`Limits::DEFAULT`].
    ///
    /// # Errors
    ///
    /// Any [`Fault`]: a body this parser cannot follow, or one over a cap.
    pub fn parse(body: &[u8], boundary: &str) -> Result<Multipart, Fault> {
        Multipart::read(body, boundary, Limits::DEFAULT, true)
    }

    /// Read a body under caps the caller chose.
    ///
    /// # Errors
    ///
    /// Any [`Fault`]: a body this parser cannot follow, or one over a cap.
    pub fn parse_with(body: &[u8], boundary: &str, limits: Limits) -> Result<Multipart, Fault> {
        Multipart::read(body, boundary, limits, true)
    }

    /// Read the text fields and drop the files.
    ///
    /// For a handler that only wants its struct. A file is still walked and
    /// still counted against [`Limits::file_bytes`], so a body that would be
    /// refused whole is refused here too; its bytes are never copied.
    ///
    /// # Errors
    ///
    /// Any [`Fault`]: a body this parser cannot follow, or one over a cap.
    pub fn fields_only(body: &[u8], boundary: &str, limits: Limits) -> Result<Multipart, Fault> {
        Multipart::read(body, boundary, limits, false)
    }

    /// The text fields, in arrival order, with repeats kept.
    pub fn fields(&self) -> &[(String, String)] {
        &self.fields
    }

    /// The files, in arrival order, with repeats kept.
    pub fn files(&self) -> &[FilePart] {
        &self.files
    }

    /// The first text field under this name.
    pub fn field(&self, name: &str) -> Option<&str> {
        self.fields
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    }

    /// The first file under this name.
    pub fn file(&self, name: &str) -> Option<&FilePart> {
        self.files.iter().find(|f| f.name == name)
    }

    /// Every file under this name, for a `multiple` input.
    pub fn files_named<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a FilePart> {
        self.files.iter().filter(move |f| f.name == name)
    }

    /// The text fields, as input a schema reads.
    ///
    /// The same rules a urlencoded form gets, so one struct checks both: the
    /// shape is flat, so `age=36` may become a number; an empty field is
    /// [`Value::Null`], so a required field says it is missing; a name that
    /// repeats is a [`Value::List`] in arrival order, which is what a group
    /// of checkboxes sends.
    ///
    /// Files are not in here. A handler asks [`Multipart::file`] for those,
    /// because a schema has no rule that reads bytes.
    pub fn input(&self) -> Input {
        let mut map: Vec<(String, Value)> = Vec::new();
        for (name, text) in &self.fields {
            let value = if text.is_empty() {
                Value::Null
            } else {
                Value::Text(text.clone())
            };
            match map.iter_mut().find(|(k, _)| k == name) {
                Some((_, held)) => match held {
                    Value::List(items) => items.push(value),
                    other => {
                        let first = std::mem::replace(other, Value::Null);
                        *other = Value::List(vec![first, value]);
                    }
                },
                None => map.push((name.clone(), value)),
            }
        }
        Input::flat(Value::Map(map))
    }

    /// The buffered parser: a loop over [`Reader`]. `keep` says whether a
    /// file's bytes are copied.
    ///
    /// One grammar, not two that drift (`docs/object-storage.md` D81). The
    /// body is pushed in 64 KiB slices, so the reader holds one slice and a
    /// boundary at most, and a file is copied once, from the body, at its
    /// end.
    fn read(body: &[u8], boundary: &str, limits: Limits, keep: bool) -> Result<Multipart, Fault> {
        if !is_boundary(boundary) {
            return Err(Fault::BadBoundary);
        }
        // First, and before anything is allocated. A body over the cap costs
        // a length comparison, which is the whole point of having the cap.
        if body.len() > limits.total_bytes {
            return Err(Fault::BodyTooLarge {
                bytes: body.len(),
                limit: limits.total_bytes,
            });
        }

        let mut reader = Reader::new(boundary, limits)?;
        let mut slices = body.chunks(PUSH_BYTES);
        let mut out = Multipart::default();
        // The file being read: its head, where its bytes start in `body`,
        // and how many have arrived.
        let mut file: Option<(FileHead, usize, usize)> = None;
        loop {
            let event = match reader.next() {
                Ok(Some(event)) => event,
                Ok(None) => {
                    match slices.next() {
                        Some(slice) => reader.push(slice),
                        None => reader.close(),
                    }
                    continue;
                }
                Err(fault) => return Err(settle(fault, body, &reader)),
            };
            match event {
                Event::Field { name, value } => out.fields.push((name, value)),
                Event::File(head) => file = Some((head, reader.offset(), 0)),
                Event::Bytes(bytes) => {
                    if let Some((_, _, len)) = &mut file {
                        *len += bytes.len();
                    }
                }
                Event::FileEnd => {
                    let Some((head, start, len)) = file.take() else {
                        continue;
                    };
                    // When `keep` is false the reader counted the file
                    // against its cap and it is dropped here, so its bytes
                    // are never copied.
                    if keep {
                        out.files
                            .push(head.with_bytes(body[start..start + len].to_vec()));
                    }
                }
                Event::End => return Ok(out),
            }
        }
    }
}

/// How much of a whole body [`Multipart::parse_with`] pushes at a time.
const PUSH_BYTES: usize = 64 * 1024;

/// The fault the buffered parser answered before it ran on [`Reader`].
///
/// They differ in one case: a file over [`Limits::file_bytes`] in a body
/// that also stops before the file ends. The reader refuses the file at the
/// byte that passes the cap, because a stream cannot wait for an end that
/// may be gigabytes away. The buffered parser looked for the end first and
/// answered [`Fault::Truncated`]. With the whole body in hand that search is
/// cheap, so [`Multipart::parse_with`] keeps its old answer.
fn settle(fault: Fault, body: &[u8], reader: &Reader) -> Fault {
    match fault {
        Fault::FileTooLarge { .. } if find(body, &reader.delimiter, reader.offset()).is_none() => {
            Fault::Truncated
        }
        other => other,
    }
}

// ---------------------------------------------------------------------------
// The incremental reader
// ---------------------------------------------------------------------------

/// What a file part said about itself, before its bytes.
///
/// The filename and the type are the client's claims, kept and not believed,
/// as on [`FilePart`].
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct FileHead {
    name: String,
    filename: Option<String>,
    declared_type: Option<String>,
}

impl FileHead {
    /// The form field this arrives under.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The filename the client claimed, if it claimed one that is not empty.
    pub fn filename(&self) -> Option<&str> {
        self.filename.as_deref()
    }

    /// The media type the client claimed, if it claimed one.
    pub fn declared_type(&self) -> Option<&str> {
        self.declared_type.as_deref()
    }

    /// The whole file: this head and its bytes.
    pub fn with_bytes(self, bytes: Vec<u8>) -> FilePart {
        FilePart {
            name: self.name,
            filename: self.filename,
            declared_type: self.declared_type,
            bytes,
        }
    }
}

/// One thing [`Reader::next`] found, in body order.
#[derive(PartialEq, Eq, Debug)]
pub enum Event<'r> {
    /// A text field, whole. A field is text for a schema, so the reader
    /// holds it until it ends; [`Limits::total_bytes`] bounds it.
    Field {
        /// The field name.
        name: String,
        /// The text, checked as UTF-8.
        value: String,
    },
    /// A file part starts. Its bytes follow as [`Event::Bytes`], then
    /// [`Event::FileEnd`].
    File(FileHead),
    /// Bytes of the current file, lent by the reader until the next call.
    /// Never empty.
    Bytes(&'r [u8]),
    /// The current file ended.
    FileEnd,
    /// The closing boundary. Nothing follows: the reader does not read an
    /// epilogue.
    End,
}

/// What [`Reader::advance`] found, before it lends the bytes.
enum Found {
    Field { name: String, value: String },
    File(FileHead),
    Bytes(std::ops::Range<usize>),
    FileEnd,
    End,
}

/// Where the reader stands in the grammar.
enum State {
    /// Before the first boundary.
    Preamble,
    /// Just past a boundary. `padded` once a byte that is not `--` came:
    /// from there only padding and a CRLF may follow.
    AfterBoundary { padded: bool },
    /// In a part's header block.
    Headers {
        used: usize,
        headers: Vec<(String, String)>,
    },
    /// A header line that will pass the cap when its CRLF arrives. The
    /// reader drops its bytes; `cr` says the last one was a CR.
    Doomed { cr: bool },
    /// In a file's content.
    File { name: String, count: usize },
    /// A file's last bytes are out; the delimiter and [`Event::FileEnd`] are
    /// next.
    FileTail,
    /// In a text field's content.
    Text { name: String, bytes: Vec<u8> },
    /// In the content of a part with no name. The fault waits for the
    /// part's end, as the buffered parser's did.
    Unnamed,
    /// Past the closing boundary.
    Done,
}

/// A `multipart/form-data` body, read as it arrives.
///
/// Sans-IO: the caller pushes the bytes it has with [`Reader::push`], says
/// that the body ended with [`Reader::close`], and pulls [`Event`]s with
/// [`Reader::next`]. `Ok(None)` from `next` means "push more". So the reader
/// needs no runtime, and one grammar serves a whole body
/// ([`Multipart::parse_with`] is a loop over it) and a stream of any size.
///
/// ```
/// use brocanth_input::multipart::{Event, Limits, Reader};
///
/// let mut reader = Reader::new("x", Limits::DEFAULT).unwrap();
/// let (mut filename, mut file) = (None, Vec::new());
/// // Split anywhere: inside the boundary, the headers or the content.
/// let chunks: [&[u8]; 4] = [
///     b"--x\r\nContent-Disposition: form-data; na",
///     b"me=\"f\"; filename=\"a.txt\"\r\n\r\nhel",
///     b"lo\r\n--",
///     b"x--\r\n",
/// ];
/// for chunk in chunks {
///     reader.push(chunk);
///     while let Some(event) = reader.next().unwrap() {
///         match event {
///             Event::File(head) => filename = head.filename().map(str::to_string),
///             Event::Bytes(bytes) => file.extend_from_slice(bytes),
///             _ => {}
///         }
///     }
/// }
/// assert_eq!(filename.as_deref(), Some("a.txt"));
/// assert_eq!(file, b"hello");
/// ```
///
/// # Memory
///
/// The reader holds the last pushed chunk, a boundary's worth of look-behind
/// (it lends a file byte once no delimiter can start at it), one partial
/// header line under [`Limits::header_bytes`], and the text field it reads.
/// It lends a file's bytes and never gathers them.
///
/// # Faults
///
/// The same [`Limits`] and [`Fault`]s as [`Multipart::parse_with`], at the
/// first byte that breaks a rule. Two differ, because a stream has no end in
/// hand. [`Fault::BodyTooLarge`] comes at the byte that passes
/// [`Limits::total_bytes`], and its `bytes` is the count pushed so far. A
/// file is refused at the byte that passes [`Limits::file_bytes`], also when
/// the body would later prove truncated. After a fault, `next` answers the
/// same fault again.
pub struct Reader {
    /// `--` and the boundary.
    dash: Vec<u8>,
    /// CRLF, `--` and the boundary: what ends a part's content.
    delimiter: Vec<u8>,
    limits: Limits,
    /// Bytes pushed and not yet read, from `pos`.
    buf: Vec<u8>,
    pos: usize,
    /// Where `buf[0]` sits in the body.
    offset: usize,
    /// Bytes accepted, at most [`Limits::total_bytes`].
    seen: usize,
    /// The count pushed, once it passed [`Limits::total_bytes`].
    over: Option<usize>,
    closed: bool,
    parts: usize,
    state: State,
    failed: Option<Fault>,
}

impl Reader {
    /// A reader for a body that uses `boundary`, under `limits`.
    ///
    /// # Errors
    ///
    /// [`Fault::BadBoundary`] when RFC 2046 does not allow the boundary.
    pub fn new(boundary: &str, limits: Limits) -> Result<Reader, Fault> {
        if !is_boundary(boundary) {
            return Err(Fault::BadBoundary);
        }
        let mut dash = Vec::with_capacity(boundary.len() + 2);
        dash.extend_from_slice(b"--");
        dash.extend_from_slice(boundary.as_bytes());
        let mut delimiter = Vec::with_capacity(dash.len() + 2);
        delimiter.extend_from_slice(b"\r\n");
        delimiter.extend_from_slice(&dash);
        Ok(Reader {
            dash,
            delimiter,
            limits,
            buf: Vec::new(),
            pos: 0,
            offset: 0,
            seen: 0,
            over: None,
            closed: false,
            parts: 0,
            state: State::Preamble,
            failed: None,
        })
    }

    /// Adds the next bytes of the body. Any size, an empty slice included.
    ///
    /// The reader keeps no byte past [`Limits::total_bytes`]: `next` answers
    /// [`Fault::BodyTooLarge`] when it reaches that point. The reader ignores
    /// a push after [`Reader::close`].
    pub fn push(&mut self, chunk: &[u8]) {
        if self.pos > 0 {
            self.buf.drain(..self.pos);
            self.offset += self.pos;
            self.pos = 0;
        }
        if self.closed || self.over.is_some() {
            return;
        }
        let room = self.limits.total_bytes - self.seen;
        if chunk.len() > room {
            self.buf.extend_from_slice(&chunk[..room]);
            self.over = Some(self.seen + chunk.len());
            self.seen = self.limits.total_bytes;
        } else {
            self.buf.extend_from_slice(chunk);
            self.seen += chunk.len();
        }
    }

    /// Says that the body ended. `next` then answers the fault for a body
    /// that stops here, not `Ok(None)`.
    pub fn close(&mut self) {
        self.closed = true;
    }

    /// Where the next byte to read sits in the body. The reader read every
    /// byte before it.
    pub fn offset(&self) -> usize {
        self.offset + self.pos
    }

    /// The next event, or `Ok(None)` when the reader needs more bytes.
    ///
    /// After [`Event::End`] it answers `Ok(None)` for ever.
    ///
    /// # Errors
    ///
    /// The first [`Fault`] in the body, and the same one at every later
    /// call.
    #[allow(clippy::should_implement_trait)]
    pub fn next(&mut self) -> Result<Option<Event<'_>>, Fault> {
        if let Some(fault) = &self.failed {
            return Err(fault.clone());
        }
        match self.advance() {
            Ok(None) => Ok(None),
            Ok(Some(found)) => Ok(Some(match found {
                Found::Field { name, value } => Event::Field { name, value },
                Found::File(head) => Event::File(head),
                Found::Bytes(range) => Event::Bytes(&self.buf[range]),
                Found::FileEnd => Event::FileEnd,
                Found::End => Event::End,
            })),
            Err(fault) => {
                self.failed = Some(fault.clone());
                Err(fault)
            }
        }
    }

    /// What to answer when the state needs bytes that are not there.
    fn starve(&self, at_end: Fault) -> Result<Option<Found>, Fault> {
        if let Some(bytes) = self.over {
            return Err(Fault::BodyTooLarge {
                bytes,
                limit: self.limits.total_bytes,
            });
        }
        if self.closed {
            return Err(at_end);
        }
        Ok(None)
    }

    /// How many bytes from `pos` are content for sure, and whether the
    /// delimiter starts right after them.
    fn content(&self) -> (usize, bool) {
        let rest = &self.buf[self.pos..];
        match find(rest, &self.delimiter, 0) {
            Some(at) => (at, true),
            // A delimiter may start in the last few bytes and end in the
            // next push, so they stay behind.
            None => (rest.len().saturating_sub(self.delimiter.len() - 1), false),
        }
    }

    /// One step of the grammar, up to the next event, a want of bytes, or a
    /// fault. Each step moves the state out and puts the next one back.
    fn advance(&mut self) -> Result<Option<Found>, Fault> {
        loop {
            match std::mem::replace(&mut self.state, State::Done) {
                State::Done => return Ok(None),
                State::Preamble => {
                    // RFC 2046 allows a preamble before the first boundary
                    // and no client writes one. A body that does not open
                    // with the boundary is a body we are not sure of, so it
                    // is refused rather than searched.
                    let rest = &self.buf[self.pos..];
                    let take = rest.len().min(self.dash.len());
                    if rest[..take] != self.dash[..take] {
                        return Err(Fault::NoFirstBoundary);
                    }
                    if take < self.dash.len() {
                        self.state = State::Preamble;
                        return self.starve(Fault::NoFirstBoundary);
                    }
                    self.pos += self.dash.len();
                    self.state = State::AfterBoundary { padded: false };
                }
                State::AfterBoundary { mut padded } => {
                    if !padded {
                        let rest = &self.buf[self.pos..];
                        // Two dashes close the body, and whatever follows
                        // them is the epilogue, which is not ours.
                        if rest.starts_with(b"--") {
                            self.pos += 2;
                            return Ok(Some(Found::End));
                        }
                        if rest.is_empty() || rest == b"-" {
                            self.state = State::AfterBoundary { padded };
                            return self.starve(Fault::Truncated);
                        }
                        padded = true;
                    }
                    // Transport padding: spaces and tabs a gateway may add.
                    let rest = &self.buf[self.pos..];
                    self.pos += rest
                        .iter()
                        .take_while(|&&b| matches!(b, b' ' | b'\t'))
                        .count();
                    match &self.buf[self.pos..] {
                        [] | [b'\r'] => {
                            self.state = State::AfterBoundary { padded };
                            return self.starve(Fault::Truncated);
                        }
                        [b'\r', b'\n', ..] => self.pos += 2,
                        _ => return Err(Fault::Truncated),
                    }
                    if self.parts >= self.limits.parts {
                        return Err(Fault::TooManyParts {
                            limit: self.limits.parts,
                        });
                    }
                    self.parts += 1;
                    self.state = State::Headers {
                        used: 0,
                        headers: Vec::new(),
                    };
                }
                State::Headers {
                    mut used,
                    mut headers,
                } => {
                    let cap = self.limits.header_bytes;
                    let rest = &self.buf[self.pos..];
                    let Some(end) = find(rest, b"\r\n", 0) else {
                        // The line so far and the CRLF it still needs are
                        // already over the cap: the line fails when its CRLF
                        // comes, so the reader need not hold its bytes.
                        let cr = rest.ends_with(b"\r");
                        if used + rest.len() - usize::from(cr) + 2 > cap {
                            self.pos = self.buf.len();
                            self.state = State::Doomed { cr };
                            continue;
                        }
                        self.state = State::Headers { used, headers };
                        return self.starve(Fault::NoHeaderEnd);
                    };
                    // The cap is checked before the line becomes a String,
                    // so a header block that never ends costs a scan and no
                    // memory.
                    used += end + 2;
                    if used > cap {
                        return Err(Fault::HeadersTooLarge { limit: cap });
                    }
                    if end > 0 {
                        headers.push(header_line(&rest[..end])?);
                        self.pos += end + 2;
                        self.state = State::Headers { used, headers };
                        continue;
                    }
                    self.pos += 2;
                    let disposition = header(&headers, "content-disposition");
                    let Some(name) = disposition.and_then(|d| parameter(d, "name")) else {
                        self.state = State::Unnamed;
                        continue;
                    };
                    let name = name.to_string();
                    match disposition.and_then(|d| parameter(d, "filename")) {
                        Some(filename) => {
                            let head = FileHead {
                                name: name.clone(),
                                filename: (!filename.is_empty()).then(|| filename.to_string()),
                                declared_type: header(&headers, "content-type").map(str::to_string),
                            };
                            self.state = State::File { name, count: 0 };
                            return Ok(Some(Found::File(head)));
                        }
                        None => {
                            self.state = State::Text {
                                name,
                                bytes: Vec::new(),
                            };
                        }
                    }
                }
                State::Doomed { cr } => {
                    let rest = &self.buf[self.pos..];
                    if (cr && rest.first() == Some(&b'\n')) || find(rest, b"\r\n", 0).is_some() {
                        return Err(Fault::HeadersTooLarge {
                            limit: self.limits.header_bytes,
                        });
                    }
                    let cr = rest.last().map_or(cr, |&b| b == b'\r');
                    self.pos = self.buf.len();
                    self.state = State::Doomed { cr };
                    return self.starve(Fault::NoHeaderEnd);
                }
                State::File { name, mut count } => {
                    // A part ends at the CRLF that belongs to the next
                    // boundary, not at the next copy of the boundary text.
                    // That CRLF is the delimiter's and not the content's,
                    // which is why a file holding `--boundary` in the middle
                    // of a line survives.
                    let (n, found) = self.content();
                    if count + n > self.limits.file_bytes {
                        return Err(Fault::FileTooLarge {
                            name,
                            limit: self.limits.file_bytes,
                        });
                    }
                    count += n;
                    let start = self.pos;
                    self.pos += n;
                    self.state = if found {
                        State::FileTail
                    } else {
                        State::File { name, count }
                    };
                    if n > 0 {
                        return Ok(Some(Found::Bytes(start..start + n)));
                    }
                    if !found {
                        return self.starve(Fault::Truncated);
                    }
                }
                State::FileTail => {
                    self.pos += self.delimiter.len();
                    self.state = State::AfterBoundary { padded: false };
                    return Ok(Some(Found::FileEnd));
                }
                State::Text { name, mut bytes } => {
                    let (n, found) = self.content();
                    bytes.extend_from_slice(&self.buf[self.pos..self.pos + n]);
                    self.pos += n;
                    if !found {
                        self.state = State::Text { name, bytes };
                        return self.starve(Fault::Truncated);
                    }
                    self.pos += self.delimiter.len();
                    self.state = State::AfterBoundary { padded: false };
                    return match String::from_utf8(bytes) {
                        Ok(value) => Ok(Some(Found::Field { name, value })),
                        Err(_) => Err(Fault::NotText(name)),
                    };
                }
                State::Unnamed => {
                    let (n, found) = self.content();
                    self.pos += n;
                    if found {
                        return Err(Fault::Unnamed);
                    }
                    self.state = State::Unnamed;
                    return self.starve(Fault::Truncated);
                }
            }
        }
    }

    /// How many bytes the reader holds, for the memory test.
    #[cfg(test)]
    fn held(&self) -> usize {
        self.buf.len()
    }
}

/// The boundary a `multipart/form-data` content type names.
///
/// ```
/// let said = "multipart/form-data; boundary=\"a b\"";
/// assert_eq!(brocanth_input::multipart::boundary(said), Some("a b"));
/// ```
pub fn boundary(content_type: &str) -> Option<&str> {
    parameter(content_type, "boundary")
}

/// RFC 2046: 1 to 70 characters, from a short set, and never a trailing
/// space. A boundary that is not one is refused before it is searched for,
/// because an empty needle matches everywhere.
fn is_boundary(boundary: &str) -> bool {
    if boundary.is_empty() || boundary.len() > 70 || boundary.ends_with(' ') {
        return false;
    }
    boundary
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b" '()+_,-./:=? ".contains(&b))
}

/// The first header under this name. Names are already lowercase here.
fn header<'h>(headers: &'h [(String, String)], want: &str) -> Option<&'h str> {
    headers
        .iter()
        .find(|(k, _)| k == want)
        .map(|(_, v)| v.as_str())
}

/// One header line, as a lowercase name and a trimmed value.
fn header_line(line: &[u8]) -> Result<(String, String), Fault> {
    // Lossy on purpose: a filename is the client's and a panic is not a
    // validation answer.
    let text = String::from_utf8_lossy(line);
    let Some((name, value)) = text.split_once(':') else {
        let mut shown: String = text.trim().chars().take(60).collect();
        if shown.len() < text.trim().len() {
            shown.push('…');
        }
        return Err(Fault::BadHeader(shown));
    };
    Ok((name.trim().to_ascii_lowercase(), value.trim().to_string()))
}

/// One parameter out of a header value: `name="file"`, `name=file`.
///
/// A backslash is a plain character and not an escape. WHATWG HTML tells a
/// client to percent-encode the quote, the CR and the LF in a filename and
/// to leave everything else alone, so `"C:\dir\a.txt"` from an older client
/// keeps its slashes instead of losing them.
fn parameter<'v>(value: &'v str, want: &str) -> Option<&'v str> {
    let bytes = value.as_bytes();
    let mut i = value.find(';')? + 1;
    while i < bytes.len() {
        while matches!(bytes.get(i), Some(b' ' | b'\t')) {
            i += 1;
        }
        let start = i;
        while i < bytes.len() && bytes[i] != b'=' && bytes[i] != b';' {
            i += 1;
        }
        let name = value[start..i].trim();
        if i >= bytes.len() {
            return None;
        }
        if bytes[i] == b';' {
            // A parameter with no value. Not one we are looking for.
            i += 1;
            continue;
        }
        i += 1;
        while matches!(bytes.get(i), Some(b' ' | b'\t')) {
            i += 1;
        }
        let found = if bytes.get(i) == Some(&b'"') {
            i += 1;
            let from = i;
            while i < bytes.len() && bytes[i] != b'"' {
                i += 1;
            }
            let text = &value[from..i];
            // Past the closing quote, then past anything up to the next `;`,
            // so a quoted value holding a `;` does not start a parameter.
            i += 1;
            while i < bytes.len() && bytes[i] != b';' {
                i += 1;
            }
            text
        } else {
            let from = i;
            while i < bytes.len() && bytes[i] != b';' {
                i += 1;
            }
            value[from..i].trim()
        };
        i += 1;
        if name.eq_ignore_ascii_case(want) {
            return Some(found);
        }
    }
    None
}

/// Where the needle next sits in the haystack, at or after `from`.
///
/// The first byte is scanned for before the rest is compared. A boundary is
/// up to 70 bytes and a body is megabytes, and comparing all 70 at every
/// offset is work an attacker chooses the size of.
fn find(hay: &[u8], needle: &[u8], from: usize) -> Option<usize> {
    let first = *needle.first()?;
    let mut i = from;
    while i + needle.len() <= hay.len() {
        let off = hay[i..].iter().position(|&b| b == first)?;
        let at = i + off;
        if at + needle.len() > hay.len() {
            return None;
        }
        if &hay[at..at + needle.len()] == needle {
            return Some(at);
        }
        i = at + 1;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What a browser sends: long, and with characters that are legal in a
    /// boundary and awkward everywhere else.
    const B: &str = "----BrocanthFormBoundary7MA4YWxkTrZu0gW";

    /// A body out of `(headers, content)` pairs, with every CRLF where the
    /// grammar wants it and a closing boundary at the end.
    fn body(parts: &[(&str, &[u8])]) -> Vec<u8> {
        let mut out = Vec::new();
        for (headers, content) in parts {
            out.extend_from_slice(format!("--{B}\r\n{headers}\r\n\r\n").as_bytes());
            out.extend_from_slice(content);
            out.extend_from_slice(b"\r\n");
        }
        out.extend_from_slice(format!("--{B}--\r\n").as_bytes());
        out
    }

    fn field(name: &str) -> String {
        format!("Content-Disposition: form-data; name=\"{name}\"")
    }

    fn upload(name: &str, filename: &str, kind: &str) -> String {
        format!(
            "Content-Disposition: form-data; name=\"{name}\"; filename=\"{filename}\"\r\n\
             Content-Type: {kind}"
        )
    }

    fn read(body: &[u8]) -> Result<Multipart, Fault> {
        Multipart::parse(body, B)
    }

    // -- what arrives ------------------------------------------------------

    #[test]
    fn several_fields_and_a_file_come_back_apart() {
        let body = body(&[
            (&field("title"), b"A cat"),
            (&field("tags"), b"pets"),
            (
                &upload("photo", "cat.png", "image/png"),
                b"\x89PNG\r\n\x1a\n",
            ),
        ]);
        let sent = read(&body).unwrap();

        assert_eq!(sent.fields().len(), 2);
        assert_eq!(sent.field("title"), Some("A cat"));
        assert_eq!(sent.field("tags"), Some("pets"));

        assert_eq!(sent.files().len(), 1);
        let photo = sent.file("photo").unwrap();
        assert_eq!(photo.name(), "photo");
        assert_eq!(photo.filename(), Some("cat.png"));
        assert_eq!(photo.declared_type(), Some("image/png"));
        assert_eq!(photo.bytes(), b"\x89PNG\r\n\x1a\n");
    }

    #[test]
    fn a_part_with_no_filename_is_a_value_and_one_with_a_filename_is_a_file() {
        let body = body(&[
            (&field("about"), b"plain text"),
            (&upload("doc", "notes.txt", "text/plain"), b"plain text"),
        ]);
        let sent = read(&body).unwrap();

        assert_eq!(
            sent.fields(),
            [("about".to_string(), "plain text".to_string())]
        );
        assert_eq!(sent.files().len(), 1);
    }

    #[test]
    fn a_name_that_repeats_keeps_every_value_and_becomes_a_list() {
        let body = body(&[
            (&field("tag"), b"red"),
            (&field("tag"), b"green"),
            (&field("tag"), b"blue"),
        ]);
        let sent = read(&body).unwrap();

        assert_eq!(sent.fields().len(), 3);
        assert_eq!(sent.field("tag"), Some("red"));
        assert_eq!(
            sent.input(),
            Input::flat(Value::Map(vec![(
                "tag".to_string(),
                Value::List(vec![
                    Value::Text("red".into()),
                    Value::Text("green".into()),
                    Value::Text("blue".into()),
                ])
            )]))
        );
    }

    #[test]
    fn a_filename_that_repeats_keeps_every_file_in_arrival_order() {
        let body = body(&[
            (&upload("shot", "one.png", "image/png"), b"first"),
            (&upload("shot", "two.png", "image/png"), b"second"),
        ]);
        let sent = read(&body).unwrap();

        let names: Vec<_> = sent.files_named("shot").map(|f| f.filename()).collect();
        assert_eq!(names, [Some("one.png"), Some("two.png")]);
        assert_eq!(sent.file("shot").unwrap().bytes(), b"first");
    }

    #[test]
    fn an_empty_field_is_null_so_a_required_rule_still_says_it_is_missing() {
        let body = body(&[(&field("title"), b"")]);
        let sent = read(&body).unwrap();

        assert_eq!(sent.field("title"), Some(""));
        assert_eq!(
            sent.input(),
            Input::flat(Value::Map(vec![("title".to_string(), Value::Null)]))
        );
    }

    #[test]
    fn a_part_with_no_content_type_keeps_no_claim_rather_than_inventing_one() {
        let headers = "Content-Disposition: form-data; name=\"photo\"; filename=\"cat.png\"";
        let sent = read(&body(&[(headers, b"bytes")])).unwrap();
        assert_eq!(sent.file("photo").unwrap().declared_type(), None);
    }

    #[test]
    fn an_untouched_file_input_arrives_as_a_file_with_nothing_in_it() {
        // What a browser sends for a file input nobody chose a file with.
        // It is still a part, so the handler is the one that decides whether
        // an empty upload is a mistake.
        let body = body(&[(&upload("avatar", "", "application/octet-stream"), b"")]);
        let sent = read(&body).unwrap();

        let avatar = sent.file("avatar").unwrap();
        assert_eq!(avatar.filename(), None);
        assert!(avatar.is_empty());
        assert_eq!(avatar.len(), 0);
    }

    #[test]
    fn zero_parts_is_an_empty_body_and_not_an_error() {
        let sent = read(&body(&[])).unwrap();

        assert!(sent.fields().is_empty());
        assert!(sent.files().is_empty());
        assert_eq!(sent.input(), Input::flat(Value::Map(Vec::new())));
    }

    #[test]
    fn an_epilogue_after_the_closing_boundary_is_not_read() {
        let mut body = body(&[(&field("a"), b"1")]);
        body.extend_from_slice(b"anything at all\r\n");
        assert_eq!(read(&body).unwrap().field("a"), Some("1"));
    }

    #[test]
    fn a_closing_boundary_with_no_crlf_after_it_still_closes() {
        let body = format!("--{B}\r\n{}\r\n\r\n1\r\n--{B}--", field("a")).into_bytes();
        assert_eq!(read(&body).unwrap().field("a"), Some("1"));
    }

    #[test]
    fn transport_padding_after_a_boundary_is_skipped() {
        let body = format!("--{B}  \t\r\n{}\r\n\r\n1\r\n--{B}--\r\n", field("a")).into_bytes();
        assert_eq!(read(&body).unwrap().field("a"), Some("1"));
    }

    // -- the content is bytes and stays bytes ------------------------------

    #[test]
    fn a_boundary_inside_a_file_is_content_and_not_a_delimiter() {
        // The delimiter is CRLF plus the boundary. The same text in the
        // middle of a line, or at the very start of the content, is content.
        let mut content = format!("--{B} is not a delimiter here").into_bytes();
        content.extend_from_slice(b"\r\nnor --");
        content.extend_from_slice(B.as_bytes());
        content.extend_from_slice(b"x\r\nand this is the end");

        let body = body(&[(&upload("f", "a.bin", "application/octet-stream"), &content)]);
        let sent = read(&body).unwrap();

        assert_eq!(sent.file("f").unwrap().bytes(), content.as_slice());
        assert_eq!(sent.files().len(), 1);
    }

    #[test]
    fn a_file_keeps_every_byte_including_the_ones_that_are_not_utf8() {
        let content: &[u8] = &[0x00, 0xff, 0xfe, 0x0d, 0x0a, 0x42];
        let body = body(&[(&upload("f", "a.bin", "application/octet-stream"), content)]);
        assert_eq!(read(&body).unwrap().file("f").unwrap().bytes(), content);
    }

    #[test]
    fn a_declared_type_that_disagrees_with_the_bytes_is_kept_as_a_claim() {
        // This crate does not sniff. The claim and the bytes both travel, and
        // `brocanth-storage` is the one place that decides which to believe.
        let body = body(&[(
            &upload("photo", "cat.png", "image/png"),
            b"%PDF-1.7\r\nnot a png at all",
        )]);
        let photo = read(&body).unwrap();
        let photo = photo.file("photo").unwrap();

        assert_eq!(photo.declared_type(), Some("image/png"));
        assert_eq!(photo.filename(), Some("cat.png"));
        assert!(photo.bytes().starts_with(b"%PDF"));
    }

    // -- the parameters on a header ----------------------------------------

    #[test]
    fn a_parameter_reads_quoted_and_unquoted_alike() {
        let cases = [
            ("form-data; name=plain", "name", Some("plain")),
            ("form-data; name=\"plain\"", "name", Some("plain")),
            ("form-data;name=\"no space\"", "name", Some("no space")),
            ("form-data; NAME=\"upper\"", "name", Some("upper")),
            ("form-data; name = \"spaced\"", "name", Some("spaced")),
            (
                "form-data; name=\"a\"; filename=\"b;c.txt\"",
                "filename",
                Some("b;c.txt"),
            ),
            (
                "form-data; name=\"a\"; filename=\"c:\\dir\\b.txt\"",
                "filename",
                Some("c:\\dir\\b.txt"),
            ),
            ("form-data; name=\"a\"", "filename", None),
            ("form-data", "name", None),
            ("multipart/form-data; boundary=x", "boundary", Some("x")),
            (
                "multipart/form-data; charset=utf-8; boundary=x",
                "boundary",
                Some("x"),
            ),
            (
                "multipart/form-data; boundary=\"a b\"",
                "boundary",
                Some("a b"),
            ),
        ];
        for (value, want, expected) in cases {
            assert_eq!(parameter(value, want), expected, "{value} / {want}");
        }
    }

    #[test]
    fn a_filename_with_a_semicolon_in_it_does_not_start_a_parameter() {
        let headers = "Content-Disposition: form-data; name=\"f\"; filename=\"a;b.png\"";
        let sent = read(&body(&[(headers, b"x")])).unwrap();
        assert_eq!(sent.file("f").unwrap().filename(), Some("a;b.png"));
    }

    #[test]
    fn a_filename_that_is_a_path_keeps_its_bytes_for_the_store_to_defang() {
        // Path traversal is the store's problem, and `Filename` there makes
        // it impossible rather than filtered. Mangling the name here would
        // mean two crates deciding the same thing.
        let headers = "Content-Disposition: form-data; name=\"f\"; filename=\"../../etc/passwd\"";
        let sent = read(&body(&[(headers, b"x")])).unwrap();
        assert_eq!(sent.file("f").unwrap().filename(), Some("../../etc/passwd"));
    }

    // -- the adversarial half ----------------------------------------------

    #[test]
    fn a_body_this_parser_cannot_follow_says_which_way_it_broke() {
        let whole = body(&[(&field("a"), b"1"), (&field("b"), b"2")]);

        let cases: Vec<(&str, Vec<u8>, Fault)> = vec![
            (
                "a truncated body: it stops in the middle of a part",
                whole[..whole.len() - 20].to_vec(),
                Fault::Truncated,
            ),
            (
                "a truncated body: it stops in the middle of the headers",
                format!("--{B}\r\nContent-Dispo").into_bytes(),
                Fault::NoHeaderEnd,
            ),
            (
                "a truncated body: nothing after the first boundary",
                format!("--{B}").into_bytes(),
                Fault::Truncated,
            ),
            (
                "no final boundary: the last part never ends",
                format!("--{B}\r\n{}\r\n\r\n1\r\n", field("a")).into_bytes(),
                Fault::Truncated,
            ),
            (
                "no final boundary: the closing dashes are missing",
                format!("--{B}\r\n{}\r\n\r\n1\r\n--{B}", field("a")).into_bytes(),
                Fault::Truncated,
            ),
            (
                "a part with no name",
                body(&[("Content-Disposition: form-data", b"1")]),
                Fault::Unnamed,
            ),
            (
                "a part with no disposition at all",
                body(&[("Content-Type: text/plain", b"1")]),
                Fault::Unnamed,
            ),
            (
                "a part with no headers at all",
                format!("--{B}\r\n\r\n1\r\n--{B}--\r\n").into_bytes(),
                Fault::Unnamed,
            ),
            (
                "a header line with no colon",
                body(&[(&format!("{}\r\nnonsense", field("a")), b"1")]),
                Fault::BadHeader("nonsense".to_string()),
            ),
            (
                "a body that does not open with the boundary",
                format!("preamble\r\n--{B}--\r\n").into_bytes(),
                Fault::NoFirstBoundary,
            ),
            ("an empty body", Vec::new(), Fault::NoFirstBoundary),
            (
                "bare LF where the grammar wants CRLF",
                format!("--{B}\n{}\n\n1\n--{B}--\n", field("a")).into_bytes(),
                Fault::Truncated,
            ),
            (
                "a text field whose bytes are not UTF-8",
                body(&[(&field("a"), &[0xff, 0xfe])]),
                Fault::NotText("a".to_string()),
            ),
        ];

        for (what, body, expected) in cases {
            assert_eq!(read(&body), Err(expected.clone()), "{what}");
            assert_eq!(expected.status(), 400, "{what}");
        }
    }

    #[test]
    fn a_boundary_that_is_not_one_is_refused_before_anything_is_searched_for() {
        let cases = [
            "",
            " ",
            "ends with a space ",
            "a\r\nb",
            "a\"b",
            &"x".repeat(71),
        ];
        for boundary in cases {
            assert_eq!(
                Multipart::parse(b"--x--\r\n", boundary),
                Err(Fault::BadBoundary),
                "{boundary:?}"
            );
        }
        assert!(is_boundary(&"x".repeat(70)));
        assert!(is_boundary("a b"));
        assert!(is_boundary("----WebKitFormBoundary7MA4YWxkTrZu0gW"));
    }

    #[test]
    fn a_content_type_with_no_boundary_has_none_to_give() {
        assert_eq!(boundary("multipart/form-data"), None);
        assert_eq!(boundary("multipart/form-data; charset=utf-8"), None);
        assert_eq!(boundary("multipart/form-data; boundary=x"), Some("x"));
    }

    // -- every cap ---------------------------------------------------------

    /// Small enough that a test body reaches them.
    const TIGHT: Limits = Limits {
        total_bytes: 4096,
        file_bytes: 64,
        parts: 3,
        header_bytes: 200,
    };

    #[test]
    fn a_body_over_the_total_is_refused_by_its_length_alone() {
        let body = body(&[(&field("a"), &vec![b'x'; 5000])]);
        let fault = Multipart::parse_with(&body, B, TIGHT).unwrap_err();

        assert_eq!(
            fault,
            Fault::BodyTooLarge {
                bytes: body.len(),
                limit: 4096
            }
        );
        assert_eq!(fault.status(), 413);
    }

    #[test]
    fn a_file_over_its_cap_is_refused_and_never_copied() {
        let body = body(&[(
            &upload("f", "big.bin", "application/octet-stream"),
            &[b'x'; 65],
        )]);
        let fault = Multipart::parse_with(&body, B, TIGHT).unwrap_err();

        assert_eq!(
            fault,
            Fault::FileTooLarge {
                name: "f".to_string(),
                limit: 64
            }
        );
        assert_eq!(fault.status(), 413);

        // One byte under, and the same body reads.
        let fits = body2(
            &upload("f", "big.bin", "application/octet-stream"),
            &[b'x'; 64],
        );
        assert_eq!(
            Multipart::parse_with(&fits, B, TIGHT)
                .unwrap()
                .file("f")
                .unwrap()
                .len(),
            64
        );
    }

    /// One part, for the tests that compare a cap against its neighbour.
    fn body2(headers: &str, content: &[u8]) -> Vec<u8> {
        body(&[(headers, content)])
    }

    #[test]
    fn more_parts_than_the_cap_are_refused_at_the_part_that_passes_it() {
        let under = body(&[
            (&field("a"), b"1"),
            (&field("b"), b"2"),
            (&field("c"), b"3"),
        ]);
        assert_eq!(
            Multipart::parse_with(&under, B, TIGHT)
                .unwrap()
                .fields()
                .len(),
            3
        );

        let over = body(&[
            (&field("a"), b"1"),
            (&field("b"), b"2"),
            (&field("c"), b"3"),
            (&field("d"), b"4"),
        ]);
        let fault = Multipart::parse_with(&over, B, TIGHT).unwrap_err();
        assert_eq!(fault, Fault::TooManyParts { limit: 3 });
        assert_eq!(fault.status(), 413);
    }

    #[test]
    fn no_prefix_of_a_good_body_panics_and_only_the_whole_one_reads() {
        // A truncated body is the common case, not the rare one: a client
        // that hangs up mid-upload sends one. Every cut of a known-good body
        // has to answer rather than index past its end.
        let whole = body(&[
            (&field("title"), b"A cat"),
            (
                &upload("photo", "cat.png", "image/png"),
                b"\x89PNG\r\n\x1a\n",
            ),
            (&field("tag"), b""),
        ]);
        // Every cut but the last two, which only drop the CRLF after the
        // closing boundary. That CRLF is the epilogue's and the body is
        // already closed without it.
        for cut in 0..whole.len() - 2 {
            assert!(read(&whole[..cut]).is_err(), "cut at {cut}");
        }
        assert!(read(&whole[..whole.len() - 2]).is_ok());
        assert!(read(&whole).is_ok());
    }

    #[test]
    fn a_part_header_block_over_its_cap_is_refused() {
        let padded = format!("{}\r\nX-Pad: {}", field("a"), "x".repeat(300));
        let fault = Multipart::parse_with(&body2(&padded, b"1"), B, TIGHT).unwrap_err();

        assert_eq!(fault, Fault::HeadersTooLarge { limit: 200 });
        assert_eq!(fault.status(), 413);
    }

    #[test]
    fn a_header_block_with_no_end_costs_a_scan_and_not_the_memory() {
        // The cap is counted as the lines are walked, so a part that opens a
        // header block and never closes it stops at the cap rather than at
        // the end of the body.
        let mut body = format!("--{B}\r\n").into_bytes();
        for _ in 0..100 {
            body.extend_from_slice(b"X-Pad: xxxxxxxxxxxxxxxxxxxxxxxxxxxx\r\n");
        }
        assert_eq!(
            Multipart::parse_with(&body, B, TIGHT),
            Err(Fault::HeadersTooLarge { limit: 200 })
        );
    }

    #[test]
    fn the_defaults_are_the_ones_the_documentation_names() {
        assert_eq!(Limits::default(), Limits::DEFAULT);
        assert_eq!(Limits::DEFAULT.total_bytes, 16 * 1024 * 1024);
        assert_eq!(Limits::DEFAULT.file_bytes, 8 * 1024 * 1024);
        assert_eq!(Limits::DEFAULT.parts, 64);
        assert_eq!(Limits::DEFAULT.header_bytes, 8 * 1024);
        // A file cannot be capped above the body that carries it.
        const { assert!(Limits::DEFAULT.file_bytes <= Limits::DEFAULT.total_bytes) };
    }

    #[test]
    fn reading_only_the_fields_still_refuses_a_file_over_its_cap() {
        let body = body(&[(
            &upload("f", "big.bin", "application/octet-stream"),
            &[b'x'; 65],
        )]);
        assert!(Multipart::fields_only(&body, B, TIGHT).is_err());
    }

    #[test]
    fn reading_only_the_fields_keeps_the_fields_and_drops_the_bytes() {
        let body = body(&[
            (&field("title"), b"A cat"),
            (&upload("photo", "cat.png", "image/png"), b"\x89PNG"),
        ]);
        let sent = Multipart::fields_only(&body, B, Limits::DEFAULT).unwrap();

        assert_eq!(sent.field("title"), Some("A cat"));
        assert!(sent.files().is_empty());
    }

    #[test]
    fn a_dropped_file_still_took_a_part() {
        let body = body(&[
            (&upload("a", "a.bin", "application/octet-stream"), b"1"),
            (&upload("b", "b.bin", "application/octet-stream"), b"2"),
            (&upload("c", "c.bin", "application/octet-stream"), b"3"),
            (&upload("d", "d.bin", "application/octet-stream"), b"4"),
        ]);
        assert_eq!(
            Multipart::fields_only(&body, B, TIGHT),
            Err(Fault::TooManyParts { limit: 3 })
        );
    }

    // -- the incremental reader --------------------------------------------

    /// The buffered parser as it was before it ran on [`Reader`], kept as
    /// the oracle: `parse_with` and the reader, fed in any split, must
    /// answer what this answered, fault for fault.
    mod legacy {
        use super::super::*;

        pub(super) fn read(
            body: &[u8],
            boundary: &str,
            limits: Limits,
            keep: bool,
        ) -> Result<Multipart, Fault> {
            if !is_boundary(boundary) {
                return Err(Fault::BadBoundary);
            }
            if body.len() > limits.total_bytes {
                return Err(Fault::BodyTooLarge {
                    bytes: body.len(),
                    limit: limits.total_bytes,
                });
            }
            let mut dash = Vec::new();
            dash.extend_from_slice(b"--");
            dash.extend_from_slice(boundary.as_bytes());
            let mut crlf_dash = b"\r\n".to_vec();
            crlf_dash.extend_from_slice(&dash);
            if !body.starts_with(&dash) {
                return Err(Fault::NoFirstBoundary);
            }
            let mut out = Multipart::default();
            let mut pos = dash.len();
            let mut seen = 0usize;
            loop {
                if body[pos..].starts_with(b"--") {
                    return Ok(out);
                }
                while matches!(body.get(pos), Some(b' ' | b'\t')) {
                    pos += 1;
                }
                if !body[pos..].starts_with(b"\r\n") {
                    return Err(Fault::Truncated);
                }
                pos += 2;
                if seen >= limits.parts {
                    return Err(Fault::TooManyParts {
                        limit: limits.parts,
                    });
                }
                seen += 1;
                let (headers, after) = read_headers(body, pos, limits.header_bytes)?;
                pos = after;
                let end = find(body, &crlf_dash, pos).ok_or(Fault::Truncated)?;
                let content = &body[pos..end];
                pos = end + crlf_dash.len();
                let disposition = header(&headers, "content-disposition").ok_or(Fault::Unnamed)?;
                let name = parameter(disposition, "name").ok_or(Fault::Unnamed)?;
                match parameter(disposition, "filename") {
                    Some(filename) => {
                        if content.len() > limits.file_bytes {
                            return Err(Fault::FileTooLarge {
                                name: name.to_string(),
                                limit: limits.file_bytes,
                            });
                        }
                        if keep {
                            out.files.push(FilePart {
                                name: name.to_string(),
                                filename: (!filename.is_empty()).then(|| filename.to_string()),
                                declared_type: header(&headers, "content-type").map(str::to_string),
                                bytes: content.to_vec(),
                            });
                        }
                    }
                    None => {
                        let text = core::str::from_utf8(content)
                            .map_err(|_| Fault::NotText(name.to_string()))?;
                        out.fields.push((name.to_string(), text.to_string()));
                    }
                }
            }
        }

        fn read_headers(
            body: &[u8],
            mut pos: usize,
            cap: usize,
        ) -> Result<(Vec<(String, String)>, usize), Fault> {
            let mut headers = Vec::new();
            let mut used = 0usize;
            loop {
                let end = find(body, b"\r\n", pos).ok_or(Fault::NoHeaderEnd)?;
                let line = &body[pos..end];
                used += line.len() + 2;
                if used > cap {
                    return Err(Fault::HeadersTooLarge { limit: cap });
                }
                pos = end + 2;
                if line.is_empty() {
                    return Ok((headers, pos));
                }
                headers.push(header_line(line)?);
            }
        }
    }

    /// A body fed to the reader in the pieces `cuts` names (each one an
    /// offset where a piece ends), gathered from the events alone.
    ///
    /// Independent of `Multipart::read`: the file bytes come from
    /// [`Event::Bytes`], not from offsets into the body.
    fn by_reader(
        body: &[u8],
        cuts: &[usize],
        limits: Limits,
        keep: bool,
    ) -> Result<Multipart, Fault> {
        if body.len() > limits.total_bytes {
            // `parse_with` checks the whole length first; the agreement
            // test compares the reader's own total check apart.
            return Multipart::parse_with(body, B, limits);
        }
        let mut reader = Reader::new(B, limits)?;
        let mut pieces = cuts
            .iter()
            .copied()
            .chain([body.len()])
            .scan(0, |from, to| {
                let piece = &body[*from..to];
                *from = to;
                Some(piece)
            });
        let mut out = Multipart::default();
        let mut file: Option<FilePart> = None;
        loop {
            let event = match reader.next() {
                Ok(Some(event)) => event,
                Ok(None) => {
                    match pieces.next() {
                        Some(piece) => reader.push(piece),
                        None => reader.close(),
                    }
                    continue;
                }
                Err(fault) => return Err(settle(fault, body, &reader)),
            };
            match event {
                Event::Field { name, value } => out.fields.push((name, value)),
                Event::File(head) => file = Some(head.with_bytes(Vec::new())),
                Event::Bytes(bytes) => {
                    assert!(!bytes.is_empty(), "an empty Bytes event");
                    file.as_mut()
                        .expect("bytes inside a file")
                        .bytes
                        .extend_from_slice(bytes);
                }
                Event::FileEnd => {
                    let done = file.take().expect("an end inside a file");
                    if keep {
                        out.files.push(done);
                    }
                }
                Event::End => return Ok(out),
            }
        }
    }

    /// A small, fixed pseudo-random sequence, so a failure reproduces.
    struct Lcg(u64);

    impl Lcg {
        fn below(&mut self, n: usize) -> usize {
            self.0 = self
                .0
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            ((self.0 >> 33) as usize) % n.max(1)
        }
    }

    /// Every body the tests above read, the adversarial ones included, and
    /// every cut of a good one.
    fn samples() -> Vec<Vec<u8>> {
        let good = body(&[
            (&field("title"), b"A cat"),
            (
                &upload("photo", "cat.png", "image/png"),
                b"\x89PNG\r\n\x1a\n",
            ),
            (&field("tag"), b""),
        ]);
        let mut tricky = format!("--{B} is not a delimiter here").into_bytes();
        tricky.extend_from_slice(b"\r\nnor --");
        tricky.extend_from_slice(B.as_bytes());
        tricky.extend_from_slice(b"x\r\n\r\r\n-\r\n--");
        let mut out = vec![
            good.clone(),
            body(&[]),
            body(&[(&field("a"), b"1"), (&field("b"), b"2")]),
            body(&[
                (&field("tag"), b"red"),
                (&field("tag"), b"green"),
                (&field("tag"), b"blue"),
            ]),
            body(&[
                (&upload("shot", "one.png", "image/png"), b"first"),
                (&upload("shot", "two.png", "image/png"), b"second"),
            ]),
            body(&[(&upload("avatar", "", "application/octet-stream"), b"")]),
            body(&[(&upload("f", "a.bin", "application/octet-stream"), &tricky)]),
            body(&[(
                &upload("f", "a.bin", "application/octet-stream"),
                &[0x00, 0xff, 0xfe, 0x0d, 0x0a, 0x42],
            )]),
            body(&[(
                "Content-Disposition: form-data; name=\"f\"; filename=\"a;b.png\"",
                b"x",
            )]),
            body(&[(
                &upload("f", "big.bin", "application/octet-stream"),
                &[b'x'; 65],
            )]),
            body(&[(
                &upload("f", "big.bin", "application/octet-stream"),
                &[b'x'; 64],
            )]),
            body(&[(&field("a"), &vec![b'x'; 5000])]),
            body(&[
                (&field("a"), b"1"),
                (&field("b"), b"2"),
                (&field("c"), b"3"),
                (&field("d"), b"4"),
            ]),
            body(&[
                (&upload("a", "a.bin", "application/octet-stream"), b"1"),
                (&upload("b", "b.bin", "application/octet-stream"), b"2"),
                (&upload("c", "c.bin", "application/octet-stream"), b"3"),
                (&upload("d", "d.bin", "application/octet-stream"), b"4"),
            ]),
            body(&[(
                &format!("{}\r\nX-Pad: {}", field("a"), "x".repeat(300)),
                b"1",
            )]),
            body(&[(
                &format!("{}\r\nX-Pad: {}", field("a"), "x".repeat(150)),
                b"1",
            )]),
            format!("--{B}\r\n{}\r\n\r\n1\r\n--{B}--", field("a")).into_bytes(),
            format!("--{B}  \t\r\n{}\r\n\r\n1\r\n--{B}--\r\n", field("a")).into_bytes(),
            format!("--{B}\r\n{}\r\n\r\n1\r\n--{B}-x", field("a")).into_bytes(),
            format!("--{B}\r\n{}\r\n\r\n1\r\n--{B} -", field("a")).into_bytes(),
            format!("--{B}\r\n{}\r\n\r\n1\r\n--{B}\rx", field("a")).into_bytes(),
            format!("--{B}\r\nContent-Dispo").into_bytes(),
            format!("--{B}").into_bytes(),
            format!("--{B}\r\n\r\n1\r\n--{B}--\r\n").into_bytes(),
            format!("--{B}\r\n\r\nno end, no name").into_bytes(),
            format!("preamble\r\n--{B}--\r\n").into_bytes(),
            format!("--{B}\n{}\n\n1\n--{B}--\n", field("a")).into_bytes(),
            body(&[(&field("a"), &[0xff, 0xfe])]),
            body(&[("Content-Disposition: form-data", b"1")]),
            body(&[("Content-Type: text/plain", b"1")]),
            body(&[(&format!("{}\r\nnonsense", field("a")), b"1")]),
            Vec::new(),
            b"--".to_vec(),
        ];
        let mut endless = format!("--{B}\r\n").into_bytes();
        for _ in 0..100 {
            endless.extend_from_slice(b"X-Pad: xxxxxxxxxxxxxxxxxxxxxxxxxxxx\r\n");
        }
        out.push(endless);
        // One header line far past the cap, with and without its CRLF.
        out.push(format!("--{B}\r\nX-Long: {}", "y".repeat(400)).into_bytes());
        out.push(format!("--{B}\r\nX-Long: {}\r\n", "y".repeat(400)).into_bytes());
        out.push(format!("--{B}\r\nX-Long: {}\r", "y".repeat(400)).into_bytes());
        // A file over the cap in a body that stops before the file ends.
        out.push(
            format!(
                "--{B}\r\n{}\r\n\r\n{}",
                upload("f", "a", "b/c"),
                "z".repeat(90)
            )
            .into_bytes(),
        );
        for cut in 0..good.len() {
            out.push(good[..cut].to_vec());
        }
        out
    }

    #[test]
    fn the_reader_and_the_old_parser_agree_on_every_body_split_anywhere() {
        let mut lcg = Lcg(7);
        for limits in [Limits::DEFAULT, TIGHT] {
            for keep in [true, false] {
                for body in samples() {
                    let want = legacy::read(&body, B, limits, keep);
                    let parsed = Multipart::read(&body, B, limits, keep);
                    assert_eq!(
                        parsed,
                        want,
                        "parse_with: {:?}",
                        String::from_utf8_lossy(&body)
                    );

                    let mut splits: Vec<Vec<usize>> = vec![
                        Vec::new(),
                        (1..body.len()).collect(), // one byte at a time
                    ];
                    // Two pieces, split at every offset: inside the
                    // boundary, inside the headers, inside the content.
                    splits.extend((1..body.len()).map(|at| vec![at]));
                    for _ in 0..20 {
                        let mut cuts: Vec<usize> =
                            (0..lcg.below(8)).map(|_| lcg.below(body.len())).collect();
                        cuts.sort_unstable();
                        splits.push(cuts);
                    }
                    for cuts in splits {
                        assert_eq!(
                            by_reader(&body, &cuts, limits, keep),
                            want,
                            "cuts {cuts:?} of {:?}",
                            String::from_utf8_lossy(&body)
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn mutated_bodies_read_alike_whole_and_byte_by_byte() {
        // Random damage to good bodies: a byte changed, dropped or doubled.
        // Each one must answer the same, through the old parser, the new
        // one, and the reader fed one byte at a time.
        let mut lcg = Lcg(42);
        let seeds = samples();
        for _ in 0..3000 {
            let mut body = seeds[lcg.below(seeds.len())].clone();
            for _ in 0..1 + lcg.below(3) {
                if body.is_empty() {
                    break;
                }
                let at = lcg.below(body.len());
                match lcg.below(3) {
                    0 => body[at] = b"\r\n-\" ;=xB"[lcg.below(9)],
                    1 => {
                        body.remove(at);
                    }
                    _ => body.insert(at, body[at]),
                }
            }
            let one_by_one: Vec<usize> = (1..body.len()).collect();
            for limits in [Limits::DEFAULT, TIGHT] {
                let want = legacy::read(&body, B, limits, true);
                assert_eq!(Multipart::read(&body, B, limits, true), want);
                assert_eq!(
                    by_reader(&body, &one_by_one, limits, true),
                    want,
                    "{:?}",
                    String::from_utf8_lossy(&body)
                );
            }
        }
    }

    #[test]
    fn the_reader_refuses_a_body_at_the_byte_that_passes_the_total() {
        let body = body(&[(&field("a"), &vec![b'x'; 5000])]);
        let mut reader = Reader::new(B, TIGHT).unwrap();
        let mut fault = None;
        for chunk in body.chunks(1000) {
            reader.push(chunk);
            if let Err(e) = reader.next() {
                fault = Some(e);
                break;
            }
        }
        // The first push past 4096 bytes is the fifth, which ends at 5000.
        assert_eq!(
            fault,
            Some(Fault::BodyTooLarge {
                bytes: 5000,
                limit: 4096
            })
        );
        assert_eq!(fault.unwrap().status(), 413);
    }

    #[test]
    fn the_reader_refuses_a_file_at_its_cap_before_the_body_ends() {
        // A stream cannot wait for the end of a file that is too large: the
        // reader says so at the byte that passes the cap.
        let mut reader = Reader::new(B, TIGHT).unwrap();
        reader.push(format!("--{B}\r\n{}\r\n\r\n", upload("f", "a", "b/c")).as_bytes());
        assert!(matches!(reader.next(), Ok(Some(Event::File(_)))));
        let mut lent = 0;
        let fault = loop {
            reader.push(&[b'z'; 16]);
            match reader.next() {
                Ok(Some(Event::Bytes(bytes))) => lent += bytes.len(),
                Ok(None) => {}
                Ok(Some(other)) => panic!("{other:?}"),
                Err(fault) => break fault,
            }
        };
        assert_eq!(
            fault,
            Fault::FileTooLarge {
                name: "f".into(),
                limit: 64
            }
        );
        assert!(lent <= 64, "lent {lent} bytes of a 64-byte cap");
        // A fault stays.
        assert_eq!(reader.next(), Err(fault));
    }

    #[test]
    fn a_large_file_streams_through_a_reader_that_holds_one_chunk() {
        // 4 MiB in 4 KiB chunks. The reader lends every byte and holds no
        // more than the chunk and a boundary's worth of look-behind.
        let limits = Limits {
            total_bytes: 8 << 20,
            file_bytes: 8 << 20,
            ..Limits::DEFAULT
        };
        let content: Vec<u8> = (0..4u32 << 20).map(|i| (i % 251) as u8).collect();
        let body = body(&[
            (&field("title"), b"big"),
            (
                &upload("f", "big.bin", "application/octet-stream"),
                &content,
            ),
            (&field("after"), b"kept"),
        ]);
        let mut reader = Reader::new(B, limits).unwrap();
        let mut got = Vec::new();
        let mut fields = Vec::new();
        let mut most = 0;
        let mut ended = false;
        for chunk in body.chunks(4096) {
            reader.push(chunk);
            most = most.max(reader.held());
            while let Some(event) = reader.next().unwrap() {
                match event {
                    Event::Bytes(bytes) => got.extend_from_slice(bytes),
                    Event::Field { name, value } => fields.push((name, value)),
                    Event::End => ended = true,
                    _ => {}
                }
            }
        }
        assert!(ended);
        assert!(got == content, "the file came back changed");
        assert_eq!(
            fields,
            [
                ("title".into(), "big".into()),
                ("after".into(), "kept".into())
            ]
        );
        assert!(
            most <= 4096 + B.len() + 4,
            "the reader held {most} bytes for 4 KiB chunks"
        );
    }

    #[test]
    fn an_endless_header_line_costs_no_memory_in_the_reader() {
        let mut reader = Reader::new(B, TIGHT).unwrap();
        reader.push(format!("--{B}\r\nX-Long: ").as_bytes());
        for _ in 0..100 {
            reader.push(&[b'y'; 30]);
            assert_eq!(reader.next(), Ok(None));
            assert!(reader.held() <= 230, "held {}", reader.held());
        }
        reader.push(b"\r");
        assert_eq!(reader.next(), Ok(None));
        reader.push(b"\n");
        assert_eq!(reader.next(), Err(Fault::HeadersTooLarge { limit: 200 }));
    }
}
