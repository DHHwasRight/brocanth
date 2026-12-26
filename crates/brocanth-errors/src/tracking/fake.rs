//! A Sentry endpoint on the loopback, for tests: it keeps every post and
//! answers with the status a test chose.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

/// One post the fake endpoint received.
#[derive(Clone, Debug)]
pub struct Received {
    /// The request target: `/api/1/envelope/`.
    pub path: String,
    /// Every header, names in lower case.
    pub headers: Vec<(String, String)>,
    /// The body, as it arrived.
    pub body: Vec<u8>,
}

impl Received {
    /// The value of header `name`, if it was sent.
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    /// The event: the third line of the envelope.
    ///
    /// # Panics
    /// When the body is not an envelope with an event, which is what a
    /// test wants to hear about.
    pub fn event(&self) -> serde_json::Value {
        let text = std::str::from_utf8(&self.body).expect("an envelope is UTF-8");
        let line = text.lines().nth(2).expect("an envelope has three lines");
        serde_json::from_str(line).expect("the event is JSON")
    }

    /// The whole post as text: headers and body, to assert that something
    /// was never sent.
    pub fn text(&self) -> String {
        let mut out = format!("POST {}\n", self.path);
        for (name, value) in &self.headers {
            out.push_str(&format!("{name}: {value}\n"));
        }
        out.push_str(&String::from_utf8_lossy(&self.body));
        out
    }
}

struct Shared {
    received: Mutex<Vec<Received>>,
    arrived: Condvar,
    /// The status line and headers of the answer.
    answer: Mutex<(u16, Vec<(String, String)>)>,
    stop: AtomicBool,
}

/// A Sentry endpoint on `127.0.0.1`, on a port of its own.
///
/// One thread, one connection at a time, `connection: close` on every
/// answer. Dropped, it stops.
pub struct FakeSentry {
    port: u16,
    shared: Arc<Shared>,
}

impl FakeSentry {
    /// Listens, and answers every post with a 200.
    ///
    /// # Panics
    /// When no loopback port is free.
    pub fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("a loopback port");
        let port = listener.local_addr().expect("an address").port();
        let shared = Arc::new(Shared {
            received: Mutex::new(Vec::new()),
            arrived: Condvar::new(),
            answer: Mutex::new((200, Vec::new())),
            stop: AtomicBool::new(false),
        });
        let serving = Arc::clone(&shared);
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                if serving.stop.load(Ordering::Acquire) {
                    break;
                }
                if let Ok(stream) = stream {
                    serve(stream, &serving);
                }
            }
        });
        Self { port, shared }
    }

    /// A DSN that points here, for project `1` with key `public`.
    pub fn dsn(&self) -> String {
        format!("http://public@127.0.0.1:{}/1", self.port)
    }

    /// Answers every later post with `status` and `headers`: a 429 with a
    /// `retry-after`, for one.
    pub fn answer(&self, status: u16, headers: &[(&str, &str)]) {
        if let Ok(mut answer) = self.shared.answer.lock() {
            *answer = (
                status,
                headers
                    .iter()
                    .map(|(n, v)| (n.to_string(), v.to_string()))
                    .collect(),
            );
        }
    }

    /// Every post so far.
    pub fn received(&self) -> Vec<Received> {
        self.shared
            .received
            .lock()
            .map(|r| r.clone())
            .unwrap_or_default()
    }

    /// Waits until `count` posts arrived, for at most `within`, and returns
    /// every post so far.
    pub fn wait_for(&self, count: usize, within: Duration) -> Vec<Received> {
        let deadline = Instant::now() + within;
        let Ok(mut received) = self.shared.received.lock() else {
            return Vec::new();
        };
        while received.len() < count {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            received = match self.shared.arrived.wait_timeout(received, left) {
                Ok((guard, _)) => guard,
                Err(_) => return Vec::new(),
            };
        }
        received.clone()
    }
}

impl Drop for FakeSentry {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Release);
        // Wakes the accept, which then sees the flag.
        let _ = TcpStream::connect(("127.0.0.1", self.port));
    }
}

fn serve(stream: TcpStream, shared: &Shared) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let Ok(mut writer) = stream.try_clone() else {
        return;
    };
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    if reader.read_line(&mut line).is_err() || line.is_empty() {
        return;
    }
    let path = line.split_whitespace().nth(1).unwrap_or("").to_string();
    let mut headers = Vec::new();
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).is_err() {
            return;
        }
        let line = line.trim_end();
        if line.is_empty() {
            break;
        }
        if let Some((name, value)) = line.split_once(':') {
            headers.push((name.trim().to_ascii_lowercase(), value.trim().to_string()));
        }
    }
    let length = headers
        .iter()
        .find(|(n, _)| n == "content-length")
        .and_then(|(_, v)| v.parse::<usize>().ok())
        .unwrap_or(0);
    let mut body = vec![0; length];
    if reader.read_exact(&mut body).is_err() {
        return;
    }
    let (status, extra) = shared
        .answer
        .lock()
        .map(|a| a.clone())
        .unwrap_or((200, Vec::new()));
    let mut answer = format!("HTTP/1.1 {status} X\r\ncontent-length: 2\r\nconnection: close\r\n");
    for (name, value) in extra {
        answer.push_str(&format!("{name}: {value}\r\n"));
    }
    answer.push_str("\r\n{}");
    let _ = writer.write_all(answer.as_bytes());
    let _ = writer.flush();
    if let Ok(mut received) = shared.received.lock() {
        received.push(Received {
            path,
            headers,
            body,
        });
        shared.arrived.notify_all();
    }
}
