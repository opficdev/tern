//! RPC methods answered in Rust. `routes` decides which requests come here.

use std::future::Future;

use jiff::Timestamp;
use serde_json::Value;
use serde_json::value::RawValue;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Handler {
    /// `server.probe`: the server time, once upstream answers a ping.
    ServerProbe,
}

/// What Rust does with a request it was routed.
#[derive(Debug, PartialEq)]
pub enum Answer {
    /// The value its `Exit` succeeds with.
    Value(Value),
    /// Let upstream answer it after all, such as for a payload upstream would
    /// refuse, so the refusal reads exactly as upstream words it.
    Forward,
}

/// The socket to upstream, as a handler sees it.
pub trait UpstreamLink {
    /// Resolves once upstream answers a `Ping`. `false` when the socket closed
    /// first.
    fn ping(&self) -> impl Future<Output = bool> + Send;
}

pub async fn answer(
    handler: Handler,
    payload: Option<&RawValue>,
    link: &impl UpstreamLink,
) -> Answer {
    match handler {
        Handler::ServerProbe => {
            // Upstream decodes `Schema.Struct({})`, which takes any object.
            if !payload.is_some_and(|payload| payload.get().trim_start().starts_with('{')) {
                return Answer::Forward;
            }
            // Clients probe a socket to learn whether it still works. Waiting
            // for upstream keeps a stalled upstream failing the probe, so the
            // client still replaces the socket.
            if !link.ping().await {
                return Answer::Forward;
            }
            Answer::Value(probe(Timestamp::now()))
        }
    }
}

/// `server.probe`'s answer, with the time as JavaScript's `toISOString`
/// writes it: UTC with milliseconds, as upstream's `DateTime.formatIso`.
pub fn probe(now: Timestamp) -> Value {
    serde_json::json!({ "serverTime": now.strftime("%Y-%m-%dT%H:%M:%S%.3fZ").to_string() })
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Link(bool);

    impl UpstreamLink for Link {
        async fn ping(&self) -> bool {
            self.0
        }
    }

    fn payload(json: &str) -> Box<RawValue> {
        RawValue::from_string(json.to_owned()).unwrap()
    }

    fn block_on<F: Future>(future: F) -> F::Output {
        tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap()
            .block_on(future)
    }

    #[test]
    fn probe_writes_the_time_as_upstream_does() {
        let at = |text: &str| probe(text.parse().unwrap())["serverTime"].clone();
        assert_eq!(at("2026-12-01T06:31:58.866Z"), "2026-12-01T06:31:58.866Z");
        assert_eq!(at("2026-12-01T06:31:58Z"), "2026-12-01T06:31:58.000Z");
        assert_eq!(at("2026-12-01T06:31:58.8669Z"), "2026-12-01T06:31:58.866Z");
        assert_eq!(at("2026-12-01T15:31:58+09:00"), "2026-12-01T06:31:58.000Z");
    }

    #[test]
    fn probe_answers_once_upstream_answers_a_ping() {
        let Answer::Value(value) = block_on(answer(
            Handler::ServerProbe,
            Some(&payload("{}")),
            &Link(true),
        )) else {
            panic!("expected a value");
        };
        let time: Timestamp = value["serverTime"].as_str().unwrap().parse().unwrap();
        assert!((Timestamp::now() - time).as_secs().abs() < 60);
    }

    #[test]
    fn probe_leaves_the_answer_to_upstream_when_it_cannot_answer() {
        let probe = |payload: Option<&RawValue>, link| {
            block_on(answer(Handler::ServerProbe, payload, &link))
        };
        assert_eq!(probe(Some(&payload("{}")), Link(false)), Answer::Forward);
        assert_eq!(probe(Some(&payload("[]")), Link(true)), Answer::Forward);
        assert_eq!(probe(Some(&payload("null")), Link(true)), Answer::Forward);
        assert_eq!(probe(None, Link(true)), Answer::Forward);
    }
}
