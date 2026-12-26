//! One failure as an event, and the event as a Sentry envelope.
//!
//! The envelope is three lines of JSON: a header with the event id, an item
//! header with the length, and the event. Sentry and GlitchTip both read it
//! at `/api/<project>/envelope/`.

use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{json, Map, Value};

use crate::{Origin, Report};

/// The longest message or cause sent, in bytes. A longer one is cut at a
/// character boundary.
const MAX_TEXT: usize = 8 * 1024;
/// The most causes sent. The innermost ones are kept: they name the root.
const MAX_CAUSES: usize = 16;

/// What leaves the process for one failure: owned, so it outlives the
/// request.
///
/// Only these fields. Not the path (it holds ids), not the query, not a
/// header, not a cookie, not the body, not the client address.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Event {
    pub status: u16,
    pub origin: Origin,
    pub message: String,
    pub causes: Vec<String>,
    pub method: String,
    pub route: String,
    pub request_id: String,
    /// Seconds since the epoch, when the reporter heard it.
    pub timestamp: f64,
}

impl Event {
    pub fn from_report(report: &Report<'_>) -> Self {
        let skip = report.causes.len().saturating_sub(MAX_CAUSES);
        Self {
            status: report.status,
            origin: report.origin,
            message: cut(report.message),
            causes: report.causes[skip..].iter().map(|c| cut(c)).collect(),
            method: report.method.to_string(),
            route: report.route.to_string(),
            request_id: cut(report.request_id),
            timestamp: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0.0, |d| d.as_secs_f64()),
        }
    }

    /// The event as Sentry's JSON.
    pub fn json(&self, event_id: &str, environment: &str, release: &str) -> Value {
        let mut tags = Map::new();
        tags.insert("origin".into(), self.origin.as_str().into());
        tags.insert("status".into(), self.status.to_string().into());
        let mut event = Map::new();
        event.insert("event_id".into(), event_id.into());
        event.insert("timestamp".into(), self.timestamp.into());
        event.insert("platform".into(), "other".into());
        event.insert("logger".into(), "brocanth".into());
        let level = if self.origin == Origin::Panic {
            "fatal"
        } else {
            "error"
        };
        event.insert("level".into(), level.into());
        if !environment.is_empty() {
            event.insert("environment".into(), environment.into());
        }
        if !release.is_empty() {
            event.insert("release".into(), release.into());
        }
        if !self.method.is_empty() {
            tags.insert("method".into(), self.method.clone().into());
            // The method and nothing else of the request.
            event.insert("request".into(), json!({ "method": self.method }));
        }
        if !self.route.is_empty() {
            tags.insert("route".into(), self.route.clone().into());
            let transaction = if self.method.is_empty() {
                self.route.clone()
            } else {
                format!("{} {}", self.method, self.route)
            };
            event.insert("transaction".into(), transaction.into());
        }
        if !self.request_id.is_empty() {
            tags.insert("request_id".into(), self.request_id.clone().into());
        }
        event.insert("tags".into(), Value::Object(tags));
        // Sentry reads the list oldest first: the innermost cause leads,
        // and the failure itself is last.
        let kind = match self.origin {
            Origin::Page => "page error",
            Origin::Hook => "hook error",
            Origin::Panic => "panic",
        };
        let mut values: Vec<Value> = self
            .causes
            .iter()
            .rev()
            .map(|cause| json!({ "type": "caused by", "value": cause }))
            .collect();
        values.push(json!({ "type": kind, "value": self.message }));
        event.insert("exception".into(), json!({ "values": values }));
        event.insert(
            "sdk".into(),
            json!({ "name": "brocanth-errors", "version": env!("CARGO_PKG_VERSION") }),
        );
        Value::Object(event)
    }

    /// What a dedupe compares: the same failure at the same place.
    pub fn fingerprint(report: &Report<'_>) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        report.status.hash(&mut hasher);
        report.origin.as_str().hash(&mut hasher);
        report.method.hash(&mut hasher);
        report.route.hash(&mut hasher);
        report.message.hash(&mut hasher);
        hasher.finish()
    }
}

/// The envelope for one event: three lines.
pub(crate) fn envelope(event: &Value, event_id: &str) -> Vec<u8> {
    let body = serde_json::to_vec(event).unwrap_or_default();
    let mut out = serde_json::to_vec(&json!({ "event_id": event_id })).unwrap_or_default();
    out.push(b'\n');
    out.extend(
        serde_json::to_vec(&json!({
            "type": "event",
            "length": body.len(),
            "content_type": "application/json",
        }))
        .unwrap_or_default(),
    );
    out.push(b'\n');
    out.extend(body);
    out.push(b'\n');
    out
}

/// A fresh event id: 32 lower-case hex digits, from the OS.
pub(crate) fn event_id() -> String {
    let mut bytes = [0u8; 16];
    if getrandom::fill(&mut bytes).is_err() {
        // No randomness: the clock is unique enough for an id Sentry
        // only uses to tell two events apart.
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        bytes = nanos.to_le_bytes();
    }
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// `text`, at most [`MAX_TEXT`] bytes, cut at a character boundary.
fn cut(text: &str) -> String {
    if text.len() <= MAX_TEXT {
        return text.to_string();
    }
    let mut end = MAX_TEXT;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…", &text[..end])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_envelope_is_three_lines_and_the_length_is_the_events() {
        let causes = vec!["pool timed out".to_string(), "connect refused".to_string()];
        let report = Report::new(500, "the cache is down", Origin::Hook)
            .causes(&causes)
            .method("POST")
            .path("/orders/7")
            .route("/orders/{id}")
            .request_id("req-1");
        let event = Event::from_report(&report).json("ab".repeat(16).as_str(), "staging", "app@1");
        let bytes = envelope(&event, &"ab".repeat(16));
        let text = String::from_utf8(bytes).expect("utf-8");
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 3, "{text}");
        let item: Value = serde_json::from_str(lines[1]).expect("json");
        assert_eq!(item["type"], "event");
        assert_eq!(item["length"], lines[2].len());
        let event: Value = serde_json::from_str(lines[2]).expect("json");
        assert_eq!(event["transaction"], "POST /orders/{id}");
        assert_eq!(event["tags"]["request_id"], "req-1");
        assert_eq!(event["environment"], "staging");
        assert_eq!(event["release"], "app@1");
        let values = event["exception"]["values"].as_array().expect("values");
        assert_eq!(values.len(), 3);
        assert_eq!(values[0]["value"], "connect refused", "innermost first");
        assert_eq!(values[2]["value"], "the cache is down");
        assert_eq!(values[2]["type"], "hook error");
        assert!(!text.contains("/orders/7"), "the raw path never leaves");
    }

    #[test]
    fn a_panic_is_fatal_and_an_unknown_route_sends_no_transaction() {
        let report = Report::new(500, "boom", Origin::Panic);
        let event = Event::from_report(&report).json("x", "", "");
        assert_eq!(event["level"], "fatal");
        assert!(event.get("transaction").is_none());
        assert!(event.get("request").is_none());
        assert!(event.get("release").is_none());
    }

    #[test]
    fn a_long_message_is_cut_at_a_character() {
        let long = "é".repeat(MAX_TEXT);
        let event = Event::from_report(&Report::new(500, &long, Origin::Page));
        assert!(event.message.len() <= MAX_TEXT + '…'.len_utf8());
        assert!(event.message.ends_with('…'));
    }

    #[test]
    fn an_event_id_is_32_hex_digits_and_fresh() {
        let (a, b) = (event_id(), event_id());
        assert_eq!(a.len(), 32);
        assert!(a.chars().all(|c| c.is_ascii_hexdigit()));
        assert_ne!(a, b);
    }
}
