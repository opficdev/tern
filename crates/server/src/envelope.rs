//! Reads just enough of the Effect RPC envelope on `/ws` to route and log
//! each message, without decoding payloads.
//!
//! A WebSocket text message holds one JSON-encoded message or a JSON array of
//! them (`crates/protocol/src/rpc.rs` has the full types). The proxy keeps
//! each message's text as it arrived, so what it forwards is what the sender
//! wrote.

use std::borrow::Cow;
use std::fmt;

use serde::Deserialize;
use serde::Deserializer;
use serde_json::value::RawValue;

/// A request id exactly as the client wrote it, quotes included: `"1"` or
/// `1`. Upstream echoes an id in the form it arrived, so the proxy keys
/// requests by that text and answers with it.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct RequestKey(pub String);

impl fmt::Display for RequestKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for RequestKey {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = <&RawValue>::deserialize(deserializer)?;
        Ok(Self(raw.get().to_owned()))
    }
}

/// One message of a frame: its kind, the request it belongs to, and its text.
#[derive(Debug)]
pub struct Message<'a> {
    pub raw: &'a RawValue,
    /// `_tag`, such as `Request`, `Ack`, `Exit` or `Pong`.
    pub kind: Cow<'a, str>,
    /// `id` on a `Request`, `requestId` on the messages that refer to one.
    pub id: Option<RequestKey>,
    /// The method a `Request` calls.
    pub method: Option<Cow<'a, str>>,
    /// How an `Exit` ended: `Success` or `Failure`.
    pub exit: Option<Cow<'a, str>>,
}

impl Message<'_> {
    pub fn is(&self, kind: &str) -> bool {
        self.kind == kind
    }
}

#[derive(Deserialize)]
struct Peek<'a> {
    #[serde(rename = "_tag", borrow)]
    kind: Cow<'a, str>,
    #[serde(default)]
    id: Option<RequestKey>,
    #[serde(default, rename = "requestId")]
    request_id: Option<RequestKey>,
    #[serde(default, rename = "tag", borrow)]
    method: Option<Cow<'a, str>>,
    #[serde(default, borrow)]
    exit: Option<ExitPeek<'a>>,
}

#[derive(Deserialize)]
struct ExitPeek<'a> {
    #[serde(rename = "_tag", borrow)]
    kind: Cow<'a, str>,
}

/// Splits a text frame into its messages. `None` when it is not an envelope
/// at all; the proxy then forwards it untouched and lets the server decide.
pub fn read_frame(text: &str) -> Option<Vec<Message<'_>>> {
    let raws: Vec<&RawValue> = if text.trim_start().starts_with('[') {
        serde_json::from_str(text).ok()?
    } else {
        vec![serde_json::from_str(text).ok()?]
    };
    raws.into_iter()
        .map(|raw| {
            let peek: Peek = serde_json::from_str(raw.get()).ok()?;
            Some(Message {
                raw,
                kind: peek.kind,
                id: peek.id.or(peek.request_id),
                method: peek.method,
                exit: peek.exit.map(|exit| exit.kind),
            })
        })
        .collect()
}

/// Joins messages back into one frame, as a single message when there is
/// one and as an array otherwise.
pub fn join<'a>(raws: impl IntoIterator<Item = &'a RawValue>) -> Option<String> {
    let raws: Vec<&RawValue> = raws.into_iter().collect();
    match raws.as_slice() {
        [] => None,
        [one] => Some(one.get().to_owned()),
        many => serde_json::to_string(many).ok(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RECORDED: &str = include_str!("../../protocol/tests/fixtures/rpc-envelope.jsonl");

    /// Frames recorded from a real upstream server, in order, with who sent each.
    fn recorded() -> Vec<(String, String)> {
        RECORDED
            .lines()
            .map(|line| {
                let line: serde_json::Value = serde_json::from_str(line).unwrap();
                (
                    line["dir"].as_str().unwrap().to_owned(),
                    line["frame"].as_str().unwrap().to_owned(),
                )
            })
            .collect()
    }

    fn frames(dir: &str) -> Vec<String> {
        recorded()
            .into_iter()
            .filter(|(from, _)| from == dir)
            .map(|(_, frame)| frame)
            .collect()
    }

    #[test]
    fn reads_each_client_message_with_its_method_and_id() {
        let read: Vec<(String, Option<String>, Option<String>)> = frames("client")
            .iter()
            .flat_map(|frame| {
                read_frame(frame)
                    .unwrap()
                    .into_iter()
                    .map(|message| {
                        (
                            message.kind.into_owned(),
                            message.id.map(|id| id.0),
                            message.method.map(Cow::into_owned),
                        )
                    })
                    .collect::<Vec<_>>()
            })
            .collect();
        let request = |id: &str, method: &str| {
            (
                "Request".to_owned(),
                Some(id.to_owned()),
                Some(method.to_owned()),
            )
        };
        assert_eq!(
            read,
            vec![
                request(r#""1""#, "server.probe"),
                request("2", "server.probe"),
                ("Ping".to_owned(), None, None),
                request(r#""3""#, "orchestration.subscribeShell"),
                ("Interrupt".to_owned(), Some(r#""3""#.to_owned()), None),
                request(r#""4""#, "server.probe"),
                request(r#""5""#, "no.such.method"),
            ]
        );
    }

    #[test]
    fn exits_carry_the_id_as_the_client_wrote_it() {
        let requests: Vec<RequestKey> = frames("client")
            .iter()
            .flat_map(|frame| read_frame(frame).unwrap())
            .filter(|message| message.is("Request"))
            .map(|message| message.id.unwrap())
            .collect();
        let exits: Vec<(RequestKey, String)> = frames("server")
            .iter()
            .flat_map(|frame| read_frame(frame).unwrap())
            .filter(|message| message.is("Exit"))
            .map(|message| (message.id.unwrap(), message.exit.unwrap().into_owned()))
            .collect();
        assert_eq!(
            exits.iter().map(|(id, _)| id).collect::<Vec<_>>(),
            requests.iter().collect::<Vec<_>>(),
        );
        assert_eq!(
            exits
                .iter()
                .map(|(_, exit)| exit.as_str())
                .collect::<Vec<_>>(),
            ["Success", "Success", "Failure", "Success", "Failure"],
        );
    }

    #[test]
    fn joining_part_of_a_batch_keeps_each_message_as_sent() {
        let batch = frames("client")
            .into_iter()
            .find(|frame| frame.starts_with('['))
            .unwrap();
        let messages = read_frame(&batch).unwrap();
        assert_eq!(
            join(messages.iter().map(|message| message.raw)).as_deref(),
            Some(batch.as_str()),
        );
        assert_eq!(
            join([messages[1].raw]).as_deref(),
            Some(r#"{"_tag":"Request","id":"5","tag":"no.such.method","payload":{},"headers":[]}"#),
        );
        assert_eq!(join([]), None);
    }

    #[test]
    fn text_that_is_not_an_envelope_is_left_to_the_server() {
        assert!(read_frame("not json").is_none());
        assert!(read_frame(r#"{"id":1}"#).is_none());
        assert!(read_frame(r#"[{"_tag":"Ping"},3]"#).is_none());
    }
}
