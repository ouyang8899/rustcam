//! Protocol-level wire logging helpers.
//!
//! Sender and receiver of a gRPC message both log it under the same `A->B`
//! label (the travel direction), so the three process log files can be
//! correlated line by line.

use std::fmt::Debug;

pub const MEDIA: &str = "mediaserver";
pub const SERVICE: &str = "drone-service";
pub const ADAPTER: &str = "adapter";

/// Log a message leaving `from` towards `to`.
pub fn send(from: &str, to: &str, rpc: &str, msg: &impl Debug) {
    tracing::debug!("{}->{} {} send: {:?}", from, to, rpc, msg);
}

/// Log a message arriving at `to` from `from`.
pub fn recv(from: &str, to: &str, rpc: &str, msg: &impl Debug) {
    tracing::debug!("{}->{} {} recv: {:?}", from, to, rpc, msg);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    #[derive(Clone)]
    struct SharedBuf(Arc<Mutex<Vec<u8>>>);

    impl std::io::Write for SharedBuf {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for SharedBuf {
        type Writer = SharedBuf;
        fn make_writer(&'a self) -> Self::Writer {
            self.clone()
        }
    }

    fn capture<F: FnOnce()>(f: F) -> String {
        let buf = Arc::new(Mutex::new(Vec::new()));
        let subscriber = tracing_subscriber::fmt()
            .with_max_level(tracing::Level::DEBUG)
            .with_ansi(false)
            .with_target(false)
            .with_writer(SharedBuf(buf.clone()))
            .finish();
        tracing::subscriber::with_default(subscriber, f);
        let bytes = buf.lock().unwrap().clone();
        String::from_utf8(bytes).unwrap()
    }

    #[derive(Debug)]
    struct Msg {
        drone_tag: String,
    }

    #[test]
    fn send_line_carries_direction_rpc_and_content() {
        let out = capture(|| {
            send(
                MEDIA,
                SERVICE,
                "ControlService/SendCommand",
                &Msg {
                    drone_tag: "d1".into(),
                },
            );
        });
        assert!(
            out.contains("mediaserver->drone-service ControlService/SendCommand send: "),
            "missing direction/rpc/verb: {out}"
        );
        assert!(out.contains("d1"), "missing message content: {out}");
    }

    #[test]
    fn recv_line_uses_same_direction_label() {
        let out = capture(|| {
            recv(
                ADAPTER,
                SERVICE,
                "AdapterLink/Open",
                &Msg {
                    drone_tag: "d2".into(),
                },
            );
        });
        assert!(
            out.contains("adapter->drone-service AdapterLink/Open recv: "),
            "missing direction/rpc/verb: {out}"
        );
        assert!(out.contains("d2"), "missing message content: {out}");
    }

    #[test]
    fn nothing_is_emitted_when_debug_is_disabled() {
        let buf = Arc::new(Mutex::new(Vec::new()));
        let subscriber = tracing_subscriber::fmt()
            .with_max_level(tracing::Level::INFO)
            .with_ansi(false)
            .with_writer(SharedBuf(buf.clone()))
            .finish();
        tracing::subscriber::with_default(subscriber, || {
            send(MEDIA, SERVICE, "X/Y", &Msg { drone_tag: "d".into() });
        });
        let bytes = buf.lock().unwrap().clone();
        assert!(bytes.is_empty(), "debug line leaked at info level");
    }
}
