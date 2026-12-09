//! 单个 `tcpin` 监听端口共享给多架飞控。
//!
//! `mavlink` crate 的 `tcpin` 只接受一个连接，且 `accept` 会阻塞调用方。
//! 这里自己接管监听：一个端口接受多个客户端，按首个帧头里的 `system_id`
//! 记住每条连接并分派给订阅者；出站帧按 `sysid` 发回对应连接。

use std::collections::{HashMap, HashSet};
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;

use ::mavlink::dialects::ardupilotmega::MavMessage;
use ::mavlink::MavHeader;
use rustcam_drone_fc::link::LinkConfig;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, watch};

use super::frame::{self, FrameProtocol};
use super::shared::{parse_frame, ParseOutcome, RouteSender, SharedStreams};

const RECV_BUF: usize = 2048;
const MAX_PEER_BUFFER: usize = 4 * 1024;

/// 一个共享 TCP 监听端口。
pub struct SharedTcpEndpoint {
    key: String,
    local_addr: SocketAddr,
    streams: SharedStreams,
    /// `sysid` → 该连接专用的出站通道；最后一条认领该 `sysid` 的连接生效。
    writers: StdMutex<HashMap<u8, mpsc::UnboundedSender<Vec<u8>>>>,
    shutdown: watch::Sender<bool>,
    closed: AtomicBool,
}

impl SharedTcpEndpoint {
    /// 绑定 `target`（如 `0.0.0.0:5760`）并启动接受连接的任务。
    pub async fn bind(key: String, target: &str) -> anyhow::Result<Arc<SharedTcpEndpoint>> {
        let listener = TcpListener::bind(target).await?;
        let local_addr = listener.local_addr()?;
        let (shutdown, _) = watch::channel(false);
        let endpoint = Arc::new(SharedTcpEndpoint {
            key,
            local_addr,
            streams: SharedStreams::default(),
            writers: StdMutex::new(HashMap::new()),
            shutdown,
            closed: AtomicBool::new(false),
        });
        let shutdown_rx = endpoint.shutdown.subscribe();
        tokio::spawn(accept_loop(endpoint.clone(), listener, shutdown_rx));
        Ok(endpoint)
    }

    pub fn key(&self) -> &str {
        &self.key
    }

    #[allow(dead_code)]
    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    /// 该端点是否已因无订阅者而关闭。
    pub fn is_closed(&self) -> bool {
        self.closed.load(Ordering::SeqCst)
    }

    /// 订阅某个飞控 `sysid` 的入站帧。返回接收端与用于注销的句柄。
    pub fn subscribe(
        &self,
        sysid: u8,
        link: &LinkConfig,
    ) -> (
        mpsc::UnboundedReceiver<(MavHeader, MavMessage)>,
        RouteSender,
    ) {
        self.streams.subscribe(sysid, link)
    }

    /// 就地更新一条流的协议参数：版本与签名逐帧决定，更新不必重建端口。
    pub fn update_stream_protocol(&self, sysid: u8, protocol: FrameProtocol) {
        self.streams.update_protocol(sysid, protocol);
    }

    /// 注销订阅；最后一个订阅者离开时关闭监听端口。
    pub fn release(&self, sysid: u8, sender: &RouteSender) {
        if self.streams.release(sysid, sender) && !self.closed.swap(true, Ordering::SeqCst) {
            let _ = self.shutdown.send(true);
        }
    }

    #[allow(dead_code)]
    pub fn subscriber_count(&self) -> usize {
        self.streams.subscriber_count()
    }

    /// 向 `sysid` 当前对应的连接发送一帧。
    pub async fn send(
        &self,
        header: &MavHeader,
        msg: &MavMessage,
        sysid: u8,
    ) -> anyhow::Result<()> {
        let writer = self
            .writers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&sysid)
            .cloned();
        // 该飞控还没有连上来（或已断开）时没有可发送的对象；丢弃即可，
        // 不能返回错误，否则会打断心跳任务。
        let Some(writer) = writer else {
            tracing::debug!(
                key = %self.key,
                sysid,
                "shared tcp endpoint has no connection yet; dropping outbound frame"
            );
            return Ok(());
        };

        let mut frame_header = *header;
        frame_header.sequence = self.streams.next_sequence(sysid);
        let raw = match self.streams.protocol_for(sysid) {
            Some(protocol) => protocol.encode(&frame_header, msg),
            None => FrameProtocol::default().encode(&frame_header, msg),
        };
        let _ = writer.send(frame::raw_bytes(&raw));
        Ok(())
    }
}

/// 接受循环：并发处理每个客户端，绝不阻塞订阅方。
async fn accept_loop(
    endpoint: Arc<SharedTcpEndpoint>,
    listener: TcpListener,
    mut shutdown_rx: watch::Receiver<bool>,
) {
    loop {
        let accepted = tokio::select! {
            _ = super::wait_shutdown(&mut shutdown_rx) => break,
            accepted = listener.accept() => accepted,
        };
        match accepted {
            Ok((stream, _peer)) => {
                tokio::spawn(handle_connection(endpoint.clone(), stream));
            }
            Err(e) => {
                tracing::debug!(error = %e, key = %endpoint.key, "shared tcp accept failed");
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        }
    }
}

/// 单条 TCP 连接：增量解析入站帧、按 `sysid` 登记回包通道并分派。
async fn handle_connection(endpoint: Arc<SharedTcpEndpoint>, stream: TcpStream) {
    let (mut reader, mut writer) = stream.into_split();
    let (tx, mut rx) = mpsc::unbounded_channel::<Vec<u8>>();
    let writer_task = tokio::spawn(async move {
        while let Some(bytes) = rx.recv().await {
            if writer.write_all(&bytes).await.is_err() {
                break;
            }
        }
        let _ = writer.shutdown().await;
    });

    let mut shutdown_rx = endpoint.shutdown.subscribe();
    let mut owned_sysids: HashSet<u8> = HashSet::new();
    let mut pending: Vec<u8> = Vec::new();
    let mut buf = [0u8; RECV_BUF];

    loop {
        let n = tokio::select! {
            _ = super::wait_shutdown(&mut shutdown_rx) => break,
            read = reader.read(&mut buf) => match read {
                Ok(0) => break,
                Ok(n) => n,
                Err(_) => break,
            },
        };
        pending.extend_from_slice(&buf[..n]);

        let mut consumed = 0;
        while consumed < pending.len() {
            match parse_frame(&pending[consumed..], &endpoint.streams) {
                ParseOutcome::NeedMore => break,
                ParseOutcome::Consume(count) => {
                    consumed += count.min(pending.len() - consumed).max(1);
                }
                ParseOutcome::Frame { header, msg, len } => {
                    consumed += len;
                    register_writer(&endpoint, header.system_id as u8, &tx, &mut owned_sysids);
                    if !endpoint.streams.route(header, msg) {
                        tracing::debug!(
                            key = %endpoint.key,
                            sysid = header.system_id,
                            "no subscriber for shared tcp frame"
                        );
                    }
                }
            }
        }
        pending.drain(..consumed);
        if pending.len() > MAX_PEER_BUFFER {
            pending.clear();
        }
    }

    {
        let mut writers = endpoint.writers.lock().unwrap_or_else(|e| e.into_inner());
        for sysid in owned_sysids {
            if writers
                .get(&sysid)
                .is_some_and(|current| current.same_channel(&tx))
            {
                writers.remove(&sysid);
            }
        }
    }
    drop(tx);
    let _ = writer_task.await;
}

/// 记住“该 `sysid` 从这条连接来”，供出站帧选择回包通道。
fn register_writer(
    endpoint: &SharedTcpEndpoint,
    sysid: u8,
    tx: &mpsc::UnboundedSender<Vec<u8>>,
    owned: &mut HashSet<u8>,
) {
    let mut writers = endpoint.writers.lock().unwrap_or_else(|e| e.into_inner());
    let replaced = writers
        .get(&sysid)
        .is_some_and(|current| !current.same_channel(tx));
    if replaced {
        tracing::warn!(
            key = %endpoint.key,
            sysid,
            "another tcp connection claimed this system id; routing to the newest one"
        );
    }
    writers.insert(sysid, tx.clone());
    drop(writers);
    owned.insert(sysid);
}

#[cfg(test)]
mod tests {
    use super::*;
    use ::mavlink::dialects::ardupilotmega::{MavAutopilot, MavModeFlag, MavType, HEARTBEAT_DATA};
    use ::mavlink::MAVLinkV2MessageRaw;

    fn heartbeat() -> MavMessage {
        MavMessage::HEARTBEAT(HEARTBEAT_DATA {
            custom_mode: 0,
            mavtype: MavType::MAV_TYPE_QUADROTOR,
            autopilot: MavAutopilot::MAV_AUTOPILOT_ARDUPILOTMEGA,
            base_mode: MavModeFlag::empty(),
            system_status: ::mavlink::dialects::ardupilotmega::MavState::MAV_STATE_ACTIVE,
            mavlink_version: 3,
        })
    }

    fn header(sysid: u32) -> MavHeader {
        MavHeader {
            system_id: sysid,
            component_id: 1,
            sequence: 0,
        }
    }

    fn encode(sysid: u32) -> Vec<u8> {
        let mut raw = MAVLinkV2MessageRaw::new();
        raw.serialize_message(header(sysid), &heartbeat());
        raw.raw_bytes().to_vec()
    }

    async fn client(addr: SocketAddr) -> TcpStream {
        TcpStream::connect(addr).await.unwrap()
    }

    #[tokio::test]
    async fn routes_connections_by_system_id() {
        let endpoint = SharedTcpEndpoint::bind("test".into(), "127.0.0.1:0")
            .await
            .unwrap();
        let addr = endpoint.local_addr();
        let (mut rx1, _h1) = endpoint.subscribe(1, &LinkConfig::default());
        let (mut rx2, _h2) = endpoint.subscribe(2, &LinkConfig::default());

        let mut c1 = client(addr).await;
        let mut c2 = client(addr).await;
        c1.write_all(&encode(1)).await.unwrap();
        c2.write_all(&encode(2)).await.unwrap();

        let (h1, _) = tokio::time::timeout(Duration::from_secs(2), rx1.recv())
            .await
            .expect("sysid 1 frame timed out")
            .expect("sysid 1 channel closed");
        let (h2, _) = tokio::time::timeout(Duration::from_secs(2), rx2.recv())
            .await
            .expect("sysid 2 frame timed out")
            .expect("sysid 2 channel closed");
        assert_eq!(h1.system_id, 1);
        assert_eq!(h2.system_id, 2);
    }

    #[tokio::test]
    async fn sends_outbound_only_to_the_matching_connection() {
        let endpoint = SharedTcpEndpoint::bind("test".into(), "127.0.0.1:0")
            .await
            .unwrap();
        let addr = endpoint.local_addr();
        let (mut rx1, _h1) = endpoint.subscribe(1, &LinkConfig::default());
        let (mut rx2, _h2) = endpoint.subscribe(2, &LinkConfig::default());

        let mut c1 = client(addr).await;
        let mut c2 = client(addr).await;
        c1.write_all(&encode(1)).await.unwrap();
        c2.write_all(&encode(2)).await.unwrap();
        let _ = tokio::time::timeout(Duration::from_secs(2), rx1.recv()).await;
        let _ = tokio::time::timeout(Duration::from_secs(2), rx2.recv()).await;

        endpoint.send(&header(255), &heartbeat(), 1).await.unwrap();

        let mut buf = [0u8; RECV_BUF];
        let len = tokio::time::timeout(Duration::from_secs(2), c1.read(&mut buf))
            .await
            .expect("client 1 should receive the command")
            .unwrap();
        let (frame_header, _) = frame::decode_unsigned(&buf[..len]).expect("valid frame");
        assert_eq!(frame_header.system_id, 255);

        let other = tokio::time::timeout(Duration::from_millis(300), c2.read(&mut buf)).await;
        assert!(
            matches!(other, Err(_) | Ok(Ok(0))),
            "client 2 must not receive client 1's command"
        );
    }

    #[tokio::test]
    async fn endpoint_closes_when_last_subscriber_leaves() {
        let endpoint = SharedTcpEndpoint::bind("test".into(), "127.0.0.1:0")
            .await
            .unwrap();
        let (_rx, handle) = endpoint.subscribe(7, &LinkConfig::default());
        assert_eq!(endpoint.subscriber_count(), 1);
        endpoint.release(7, &handle);
        assert_eq!(endpoint.subscriber_count(), 0);
        assert!(endpoint.is_closed());
    }
}
