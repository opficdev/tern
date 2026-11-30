//! The Effect RPC envelope the server speaks on `/ws`.
//!
//! Each WebSocket text message is one JSON-encoded message, or a JSON array of
//! them. Ported from `effect/rpc/RpcMessage.ts` as vendored by upstream.

use serde::de::Error as _;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;

/// Identifies a request on one connection. The server echoes it back unchanged.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
#[serde(transparent)]
pub struct RequestId(pub u64);

impl<'de> Deserialize<'de> for RequestId {
    // The envelope allows `string | number`. tern always sends numbers, but a
    // server may still spell one as a string.
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Raw {
            Number(u64),
            Text(String),
        }
        match Raw::deserialize(deserializer)? {
            Raw::Number(id) => Ok(Self(id)),
            Raw::Text(text) => text.parse().map(Self).map_err(D::Error::custom),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "_tag")]
pub enum ClientMessage {
    Request {
        id: RequestId,
        tag: String,
        payload: Value,
        /// Always sent, even when empty: the server concatenates it unchecked.
        headers: Vec<(String, String)>,
    },
    /// Confirms one `Chunk`. The server stops sending a stream that runs too far
    /// ahead of its acks.
    #[serde(rename_all = "camelCase")]
    Ack {
        request_id: RequestId,
    },
    #[serde(rename_all = "camelCase")]
    Interrupt {
        request_id: RequestId,
    },
    Ping,
    Eof,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(tag = "_tag")]
pub enum ServerMessage {
    /// A batch of stream items for a streaming request.
    #[serde(rename_all = "camelCase")]
    Chunk {
        request_id: RequestId,
        values: Vec<Value>,
    },
    /// The end of a request: the result of a unary call, or the end of a stream.
    #[serde(rename_all = "camelCase")]
    Exit {
        request_id: RequestId,
        exit: Exit,
    },
    Pong,
    /// A server failure that belongs to no single request.
    Defect {
        #[serde(default)]
        defect: Value,
    },
    /// Fails the listed requests, or every in-flight request when the list is absent.
    #[serde(rename_all = "camelCase")]
    ClientProtocolError {
        #[serde(default)]
        error: Value,
        #[serde(default)]
        request_ids: Option<Vec<RequestId>>,
    },
    /// A message kind this client does not know. Newer servers may add some.
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(tag = "_tag")]
pub enum Exit {
    Success {
        /// `null` for a stream that ended, and for calls that return nothing.
        #[serde(default)]
        value: Value,
    },
    Failure {
        cause: Vec<Cause>,
    },
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(tag = "_tag")]
pub enum Cause {
    /// An error the RPC declares, such as `EnvironmentAuthorizationError`.
    Fail {
        #[serde(default)]
        error: Value,
    },
    /// An unexpected server failure. An unknown method or a payload the server
    /// cannot decode also ends this way.
    Die {
        #[serde(default)]
        defect: Value,
    },
    Interrupt,
    #[serde(other)]
    Unknown,
}

/// Decodes one WebSocket text frame into the messages it carries.
pub fn decode_frame(text: &str) -> Result<Vec<ServerMessage>, serde_json::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Frame {
        Many(Vec<ServerMessage>),
        One(ServerMessage),
    }
    Ok(match serde_json::from_str(text)? {
        Frame::Many(messages) => messages,
        Frame::One(message) => vec![message],
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn request_carries_empty_headers() {
        let message = ClientMessage::Request {
            id: RequestId(1),
            tag: "orchestration.subscribeShell".into(),
            payload: json!({ "requestCompletionMarker": true }),
            headers: Vec::new(),
        };
        assert_eq!(
            serde_json::to_value(&message).unwrap(),
            json!({
                "_tag": "Request",
                "id": 1,
                "tag": "orchestration.subscribeShell",
                "payload": { "requestCompletionMarker": true },
                "headers": [],
            }),
        );
    }

    #[test]
    fn control_messages_use_camel_case_request_id() {
        assert_eq!(
            serde_json::to_value(ClientMessage::Ack {
                request_id: RequestId(7)
            })
            .unwrap(),
            json!({ "_tag": "Ack", "requestId": 7 }),
        );
        assert_eq!(
            serde_json::to_value(ClientMessage::Interrupt {
                request_id: RequestId(7)
            })
            .unwrap(),
            json!({ "_tag": "Interrupt", "requestId": 7 }),
        );
        assert_eq!(
            serde_json::to_value(ClientMessage::Ping).unwrap(),
            json!({ "_tag": "Ping" })
        );
    }

    #[test]
    fn decodes_a_single_message_and_a_batch() {
        let one = decode_frame(r#"{"_tag":"Pong"}"#).unwrap();
        assert_eq!(one, vec![ServerMessage::Pong]);

        let many = decode_frame(
			r#"[{"_tag":"Chunk","requestId":1,"values":[{"kind":"synchronized"}]},{"_tag":"Exit","requestId":"1","exit":{"_tag":"Success","value":null}}]"#,
		)
		.unwrap();
        assert_eq!(
            many,
            vec![
                ServerMessage::Chunk {
                    request_id: RequestId(1),
                    values: vec![json!({ "kind": "synchronized" })],
                },
                ServerMessage::Exit {
                    request_id: RequestId(1),
                    exit: Exit::Success { value: Value::Null },
                },
            ],
        );
    }

    #[test]
    fn decodes_failure_causes() {
        let messages = decode_frame(
			r#"{"_tag":"Exit","requestId":3,"exit":{"_tag":"Failure","cause":[{"_tag":"Fail","error":{"_tag":"EnvironmentAuthorizationError","message":"no"}},{"_tag":"Die","defect":"boom"},{"_tag":"Interrupt","fiberId":null},{"_tag":"Later"}]}}"#,
		)
		.unwrap();
        let [
            ServerMessage::Exit {
                exit: Exit::Failure { cause },
                ..
            },
        ] = messages.as_slice()
        else {
            panic!("expected one failed exit, got {messages:?}");
        };
        assert_eq!(
            cause,
            &vec![
                Cause::Fail {
                    error: json!({ "_tag": "EnvironmentAuthorizationError", "message": "no" }),
                },
                Cause::Die {
                    defect: json!("boom")
                },
                Cause::Interrupt,
                Cause::Unknown,
            ],
        );
    }

    #[test]
    fn unknown_message_kinds_do_not_fail_the_frame() {
        let messages = decode_frame(r#"[{"_tag":"Later","x":1},{"_tag":"Pong"}]"#).unwrap();
        assert_eq!(messages, vec![ServerMessage::Unknown, ServerMessage::Pong]);
    }
}
