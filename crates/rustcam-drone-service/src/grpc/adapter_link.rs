use rustcam_drone_core::metrics::names;
use rustcam_drone_core::wire;
use rustcam_drone_proto::link::adapter_link_server::AdapterLink;
use rustcam_drone_proto::link::{
    adapter_message, service_message, AdapterMessage, RegisterAck, ServiceMessage,
};
use tokio::sync::mpsc;
use tokio_stream::wrappers::ReceiverStream;
use tokio_stream::StreamExt;
use tonic::{Request, Response, Status, Streaming};

use crate::commands;
use crate::presence;
use crate::registry::Registry;
use crate::shadow;
use crate::state::{DeviceEntry, DroneState};

pub struct AdapterLinkService {
    pub state: DroneState,
    pub registry: Registry,
}

impl AdapterLinkService {
    pub fn new(state: DroneState) -> AdapterLinkService {
        let registry = Registry::new(state.clone(), None);
        AdapterLinkService { state, registry }
    }
}

#[tonic::async_trait]
impl AdapterLink for AdapterLinkService {
    type OpenStream = std::pin::Pin<
        Box<dyn tokio_stream::Stream<Item = Result<ServiceMessage, Status>> + Send + 'static>,
    >;

    async fn open(
        &self,
        request: Request<Streaming<AdapterMessage>>,
    ) -> Result<Response<Self::OpenStream>, Status> {
        let mut inbound = request.into_inner();
        let (tx, rx) = mpsc::channel::<service_message::Payload>(1024);

        let reg = match tokio::time::timeout(std::time::Duration::from_secs(10), inbound.message())
            .await
        {
            Ok(Ok(Some(AdapterMessage {
                payload: Some(adapter_message::Payload::Register(r)),
            }))) => r,
            Ok(Ok(_)) => return Err(Status::invalid_argument("expected Register as first frame")),
            Ok(Err(e)) => return Err(e),
            Err(_) => return Err(Status::deadline_exceeded("Register frame timeout")),
        };

        let ack = self.registry.register(&reg, tx.clone()).await;
        let generation = self
            .state
            .generation_of(&reg.adapter_id)
            .unwrap_or_default();

        tx.send(service_message::Payload::RegisterAck(RegisterAck {
            accepted: ack.accepted,
            reason: ack.reason,
            assigned_drone_tags: ack.assigned_drone_tags,
            heartbeat_interval_sec: ack.heartbeat_interval_sec,
            assignments: ack.assignments,
        }))
        .await
        .map_err(|_| Status::internal("failed to send RegisterAck"))?;

        let registry = self.registry.clone();
        let state = self.state.clone();
        let adapter_id = reg.adapter_id.clone();
        tokio::spawn(async move {
            // 上行循环受监管：处理单条消息时 panic 不会连带跳过 unregister。
            crate::supervisor::guard("adapter-inbound", async {
                loop {
                    match inbound.message().await {
                        Ok(Some(msg)) => {
                            wire::recv(wire::ADAPTER, wire::SERVICE, "AdapterLink/Open", &msg);
                            if !registry.is_current(&adapter_id, generation) {
                                tracing::warn!(
                                    adapter = %adapter_id,
                                    generation,
                                    "[AdapterLink] connection superseded, closing inbound loop"
                                );
                                break;
                            }
                            dispatch(&registry, &state, &adapter_id, msg).await;
                        }
                        Ok(None) => break,
                        Err(e) => {
                            tracing::warn!(adapter = %adapter_id, error = %e, "[AdapterLink] stream error");
                            break;
                        }
                    }
                }
            })
            .await;
            registry.unregister(&adapter_id, generation).await;
        });

        let stream = ReceiverStream::new(rx).map(|p| {
            let msg = ServiceMessage { payload: Some(p) };
            wire::send(wire::SERVICE, wire::ADAPTER, "AdapterLink/Open", &msg);
            Ok(msg)
        });
        Ok(Response::new(Box::pin(stream)))
    }
}

async fn dispatch(registry: &Registry, state: &DroneState, adapter_id: &str, msg: AdapterMessage) {
    match msg.payload {
        Some(adapter_message::Payload::Telemetry(telemetry)) => {
            let core = shadow::from_proto(&telemetry);
            let drone_tag = telemetry.drone_tag.clone();
            let result = shadow::ingest(state, core);
            if !result.accepted() {
                tracing::debug!(?result, device = %drone_tag, "telemetry not applied");
            } else {
                // 遥测来自该机自身：收到即视为它在线（与 fc_online 同一条通路）。
                presence::set_device_link_state(state, &drone_tag, true, "telemetry received")
                    .await;
            }
        }
        Some(adapter_message::Payload::CommandReply(reply)) => {
            commands::on_reply(state, reply).await;
        }
        Some(adapter_message::Payload::Heartbeat(heartbeat)) => {
            let now = chrono::Utc::now().timestamp_millis();
            state.touch_adapter_heartbeat(adapter_id, now);
            // 心跳年龄：§14.2 用「> 3 个心跳周期」判断 adapter 掉线。
            if let Some(age_ms) = state.adapter_heartbeat_age_ms(adapter_id) {
                state.metrics_set_labeled(
                    names::ADAPTER_HEARTBEAT_AGE_SECONDS,
                    age_ms as f64 / 1000.0,
                    &[("adapter_id", adapter_id)],
                );
            }
            tracing::debug!(
                adapter = %adapter_id,
                device_count = heartbeat.device_count,
                inflight = heartbeat.inflight_commands,
                adapter_state = %heartbeat.adapter_state,
                "[AdapterLink] heartbeat"
            );
            // 心跳只反映 adapter 自身的存活，不能改写它名下各机的在线状态：
            // 各机的在线由该机自身的信号（fc_online / 遥测 / fc_offline）决定。
        }
        Some(adapter_message::Payload::Event(event)) => {
            handle_device_event(state, event).await;
        }
        Some(adapter_message::Payload::IdentityReport(report)) => {
            let results = registry
                .apply_identity_report(adapter_id, &report.identities)
                .await;
            for (drone_tag, ok, detail) in results {
                if ok {
                    continue;
                }
                // 置离线 + 广播告警（沿用既有事件发布方式）。
                presence::set_device_link_state(state, &drone_tag, false, &detail).await;
                let _ = state
                    .event_tx
                    .send(rustcam_drone_core::event::DroneEvent::Alert {
                        drone_tag: drone_tag.clone(),
                        rule: "unique_id_mismatch".to_string(),
                        level: "error".to_string(),
                        message: detail,
                    });
            }
        }
        Some(adapter_message::Payload::Register(reg)) => {
            tracing::warn!(
                adapter = %reg.adapter_id,
                "[AdapterLink] unexpected Register after session established"
            );
        }
        None => {}
    }
}

async fn handle_device_event(state: &DroneState, event: rustcam_drone_proto::common::DeviceEvent) {
    use rustcam_drone_core::event::DroneEvent;

    match event.r#type.as_str() {
        "fc_online" => {
            presence::set_device_link_state(state, &event.drone_tag, true, &event.detail).await;
            return;
        }
        "fc_offline" => {
            presence::set_device_link_state(state, &event.drone_tag, false, &event.detail).await;
            return;
        }
        // 首次建链失败：该机当前不可达，先标离线并告警；adapter 会在后台重试。
        "link_connect_failed" => {
            presence::set_device_link_state(state, &event.drone_tag, false, &event.detail).await;
            let _ = state.event_tx.send(DroneEvent::Alert {
                drone_tag: event.drone_tag,
                rule: "link_connect_failed".to_string(),
                level: "warning".to_string(),
                message: event.detail,
            });
            return;
        }
        // 重配失败：该机仍用旧链工作（未掉线），但配置没有生效——必须告警。
        "link_reconfig_failed" => {
            presence::set_device_link_state(state, &event.drone_tag, true, &event.detail).await;
            let _ = state.event_tx.send(DroneEvent::Alert {
                drone_tag: event.drone_tag,
                rule: "link_reconfig_failed".to_string(),
                level: "error".to_string(),
                message: event.detail,
            });
            return;
        }
        // 外部 GCS 检测：设备层排他假设失效，必须告警，且不能再用平台租约代表设备独占。
        "external_gcs" | "external_gcs_command" => {
            {
                let mut device = state
                    .devices
                    .entry(event.drone_tag.clone())
                    .or_insert_with(|| DeviceEntry::new(&event.drone_tag, "", "", event.ts_ms));
                device.device_exclusive = false;
                if !device.external_gcs.contains(&event.detail) {
                    device.external_gcs.push(event.detail.clone());
                }
            }
            let (level, rule) = match event.r#type.as_str() {
                "external_gcs_command" => ("critical", "external_gcs_command"),
                _ => ("warning", "external_gcs"),
            };
            let _ = state.event_tx.send(DroneEvent::Alert {
                drone_tag: event.drone_tag,
                rule: rule.to_string(),
                level: level.to_string(),
                message: format!(
                    "{}：设备层排他已失效，本平台控制权不构成设备级独占",
                    event.detail
                ),
            });
            return;
        }
        // 航线进度：结构化事件，不是告警。
        "mission_progress" => {
            if let Some((seq, total, phase)) = parse_mission_progress(&event.detail) {
                crate::mission::on_progress(state, &event.drone_tag, seq, total, &phase).await;
                let _ = state.event_tx.send(DroneEvent::MissionProgress {
                    drone_tag: event.drone_tag,
                    seq,
                    total,
                    phase,
                });
            }
            return;
        }
        _ => {}
    }

    let (level, rule) = match event.r#type.as_str() {
        "statustext" => ("info", "statustext"),
        "autopilot_version" => ("info", "autopilot_version"),
        "landed_state" => ("info", "landed_state"),
        _ => ("info", "device_event"),
    };

    tracing::info!(
        device = %event.drone_tag,
        event_type = %event.r#type,
        detail = %event.detail,
        "[AdapterLink] device event"
    );

    let _ = state.event_tx.send(DroneEvent::Alert {
        drone_tag: event.drone_tag,
        rule: rule.to_string(),
        level: level.to_string(),
        message: event.detail,
    });
}

/// Parse the adapter's `seq/total/phase` mission progress detail.
fn parse_mission_progress(detail: &str) -> Option<(u16, u16, String)> {
    let mut parts = detail.split('/');
    let seq = parts.next()?.parse().ok()?;
    let total = parts.next()?.parse().ok()?;
    let phase = parts.next()?.to_string();
    Some((seq, total, phase))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::DroneConfig;
    use rustcam_drone_proto::common as proto;
    use rustcam_drone_proto::link::adapter_link_client::AdapterLinkClient;
    use rustcam_drone_proto::link::adapter_link_server::AdapterLinkServer;
    use rustcam_drone_proto::link::{AdapterMessage, Heartbeat, Register};
    use tokio_stream::wrappers::TcpListenerStream;
    use tonic::transport::Server;

    #[tokio::test]
    async fn adapter_registers_streams_telemetry_and_receives_commands() {
        let state = DroneState::new(DroneConfig::default());
        // 无数据库时注册不会下发 assignment；预置归属以验证遥测与指令的传输链路。
        state
            .device_to_adapter
            .insert("drone-001".into(), "a-1".into());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let service = AdapterLinkService::new(state.clone());
        tokio::spawn(async move {
            Server::builder()
                .add_service(AdapterLinkServer::new(service))
                .serve_with_incoming(TcpListenerStream::new(listener))
                .await
                .unwrap();
        });

        let channel = tonic::transport::Endpoint::from_shared(format!("http://{addr}"))
            .unwrap()
            .connect()
            .await
            .unwrap();
        let mut client = AdapterLinkClient::new(channel);

        let (tx, rx) = mpsc::channel::<AdapterMessage>(16);
        tx.send(AdapterMessage {
            payload: Some(adapter_message::Payload::Register(Register {
                adapter_id: "a-1".into(),
                protocol: "mavlink".into(),
                version: "test".into(),
            })),
        })
        .await
        .unwrap();

        let mut inbound = client
            .open(ReceiverStream::new(rx))
            .await
            .unwrap()
            .into_inner();

        // 1) RegisterAck
        match inbound.message().await.unwrap().unwrap().payload {
            Some(service_message::Payload::RegisterAck(ack)) => {
                assert!(ack.accepted);
                assert!(
                    ack.assigned_drone_tags.is_empty(),
                    "无平台档案下发时不应分配设备"
                );
            }
            other => panic!("expected RegisterAck, got {other:?}"),
        }

        // 2) 上行遥测进入影子
        tx.send(AdapterMessage {
            payload: Some(adapter_message::Payload::Telemetry(proto::Telemetry {
                drone_tag: "drone-001".into(),
                ts_ms: 1_000,
                lat: 31.2304,
                lon: 121.4737,
                battery_pct: 88.0,
                autopilot: "px4".into(),
                armed: true,
                mode: "AUTO.LOITER".into(),
                seq: 1,
                ..Default::default()
            })),
        })
        .await
        .unwrap();

        let entry = tokio::time::timeout(std::time::Duration::from_secs(2), async {
            loop {
                if let Some(entry) = state.devices.get("drone-001") {
                    if entry.last_telemetry.is_some() {
                        break entry.clone();
                    }
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("telemetry should be ingested");
        assert!(entry.online);
        assert_eq!(entry.last_seq, 1);

        // 3) 下行指令：先拿控制权，再 service → adapter
        crate::control::acquire(&state, "drone-001", "flight", "tester", 10, 30, true)
            .await
            .unwrap();
        let reply = commands::submit(
            &state,
            proto::Command {
                cmd_id: "cmd-1".into(),
                drone_tag: "drone-001".into(),
                r#type: "rtl".into(),
                params: Default::default(),
                deadline_ms: 0,
                operator: "tester".into(),
            },
        )
        .await;
        assert_eq!(reply.status, rustcam_drone_core::command::status::SENT);

        match inbound.message().await.unwrap().unwrap().payload {
            Some(service_message::Payload::Command(cmd)) => {
                assert_eq!(cmd.cmd_id, "cmd-1");
                assert_eq!(cmd.r#type, "rtl");
            }
            other => panic!("expected Command, got {other:?}"),
        }

        // 4) 回执闭环
        tx.send(AdapterMessage {
            payload: Some(adapter_message::Payload::CommandReply(
                proto::CommandReply {
                    cmd_id: "cmd-1".into(),
                    drone_tag: "drone-001".into(),
                    status: "accepted".into(),
                    code: 200,
                    message: "COMMAND_ACK accepted".into(),
                    ts_ms: 2_000,
                },
            )),
        })
        .await
        .unwrap();

        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            loop {
                let status = state.commands.get("cmd-1").map(|r| r.status.clone());
                if status.as_deref() == Some("accepted") {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("command reply should be applied");
    }

    /// adapter 重启（同一 adapter_id 重新注册）后，新会话接管旧会话，
    /// 旧会话被判定为 superseded，不再影响新会话的设备归属。
    #[tokio::test]
    async fn re_register_supersedes_previous_session() {
        let state = DroneState::new(DroneConfig::default());
        state
            .device_to_adapter
            .insert("drone-001".into(), "a-1".into());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let service = AdapterLinkService::new(state.clone());
        tokio::spawn(async move {
            Server::builder()
                .add_service(AdapterLinkServer::new(service))
                .serve_with_incoming(TcpListenerStream::new(listener))
                .await
                .unwrap();
        });

        let endpoint = tonic::transport::Endpoint::from_shared(format!("http://{addr}")).unwrap();

        // 第一个会话（旧）
        let channel = endpoint.connect().await.unwrap();
        let mut old_client = AdapterLinkClient::new(channel);
        let (old_tx, old_rx) = mpsc::channel::<AdapterMessage>(16);
        old_tx
            .send(AdapterMessage {
                payload: Some(adapter_message::Payload::Register(Register {
                    adapter_id: "a-1".into(),
                    protocol: "mavlink".into(),
                    version: "test".into(),
                })),
            })
            .await
            .unwrap();
        let mut old_inbound = old_client
            .open(ReceiverStream::new(old_rx))
            .await
            .unwrap()
            .into_inner();
        assert!(matches!(
            old_inbound.message().await.unwrap().unwrap().payload,
            Some(service_message::Payload::RegisterAck(_))
        ));
        let old_generation = state.generation_of("a-1").unwrap();

        // 第二个会话（新）：同一 adapter_id 重新注册
        let channel = endpoint.connect().await.unwrap();
        let mut new_client = AdapterLinkClient::new(channel);
        let (new_tx, new_rx) = mpsc::channel::<AdapterMessage>(16);
        new_tx
            .send(AdapterMessage {
                payload: Some(adapter_message::Payload::Register(Register {
                    adapter_id: "a-1".into(),
                    protocol: "mavlink".into(),
                    version: "test".into(),
                })),
            })
            .await
            .unwrap();
        let mut new_inbound = new_client
            .open(ReceiverStream::new(new_rx))
            .await
            .unwrap()
            .into_inner();
        assert!(matches!(
            new_inbound.message().await.unwrap().unwrap().payload,
            Some(service_message::Payload::RegisterAck(_))
        ));

        let new_generation = state.generation_of("a-1").unwrap();
        assert!(
            new_generation > old_generation,
            "重新注册必须推进 generation（{old_generation} -> {new_generation}）"
        );
        assert_eq!(state.generation_of("a-1"), Some(new_generation));
        assert_ne!(
            state.generation_of("a-1"),
            Some(old_generation),
            "旧会话必须被判定为过期"
        );
    }

    /// adapter 心跳是 adapter 自身的存活信号：不能改写它名下各机的在线状态。
    #[tokio::test]
    async fn adapter_heartbeat_does_not_mark_devices_online() {
        let state = DroneState::new(DroneConfig::default());
        state
            .device_to_adapter
            .insert("drone-001".into(), "a-1".into());
        state.devices.insert(
            "drone-001".into(),
            DeviceEntry::new("drone-001", "mavlink", "a-1", 1),
        );
        let registry = Registry::new(state.clone(), None);

        dispatch(
            &registry,
            &state,
            "a-1",
            AdapterMessage {
                payload: Some(adapter_message::Payload::Heartbeat(Heartbeat {
                    ts_ms: 1,
                    device_count: 1,
                    inflight_commands: 0,
                    adapter_state: "ok".into(),
                })),
            },
        )
        .await;

        assert!(
            !state.devices.get("drone-001").unwrap().online,
            "adapter 的 online 事件不能标识该 drone tag 在线"
        );
    }

    /// 无人机自身的在线事件（fc_online）才能把该机标为在线。
    #[tokio::test]
    async fn fc_online_event_marks_device_online() {
        let state = DroneState::new(DroneConfig::default());
        state.devices.insert(
            "drone-001".into(),
            DeviceEntry::new("drone-001", "mavlink", "a-1", 1),
        );

        handle_device_event(
            &state,
            proto::DeviceEvent {
                drone_tag: "drone-001".into(),
                r#type: "fc_online".into(),
                detail: "px4 AUTO.LOITER armed=false".into(),
                ts_ms: 1,
            },
        )
        .await;

        assert!(
            state.devices.get("drone-001").unwrap().online,
            "该机自身的在线事件必须标识它在线"
        );
    }

    /// 遥测来自无人机自身：收到即视为该机在线，并留下 device_online 记录。
    #[tokio::test]
    async fn telemetry_marks_device_online() {
        let state = DroneState::new(DroneConfig::default());
        let registry = Registry::new(state.clone(), None);
        let mut events = state.event_tx.subscribe();

        dispatch(
            &registry,
            &state,
            "a-1",
            AdapterMessage {
                payload: Some(adapter_message::Payload::Telemetry(proto::Telemetry {
                    drone_tag: "drone-001".into(),
                    ts_ms: 1_000,
                    lat: 31.2304,
                    lon: 121.4737,
                    battery_pct: 88.0,
                    autopilot: "px4".into(),
                    armed: false,
                    mode: "AUTO.LOITER".into(),
                    seq: 1,
                    ..Default::default()
                })),
            },
        )
        .await;

        assert!(
            state.devices.get("drone-001").unwrap().online,
            "遥测到达即视为该机在线"
        );

        let alerted = tokio::time::timeout(std::time::Duration::from_secs(2), async {
            loop {
                match events.recv().await {
                    Ok(rustcam_drone_core::event::DroneEvent::Alert { rule, .. })
                        if rule == "device_online" =>
                    {
                        break true;
                    }
                    Ok(_) => continue,
                    Err(_) => break false,
                }
            }
        })
        .await
        .expect("应产生 device_online 告警");
        assert!(alerted, "上线状态变化必须留痕");
    }

    /// 重配失败事件要变成平台告警。
    #[tokio::test]
    async fn link_reconfig_failed_becomes_platform_alert() {
        let state = DroneState::new(DroneConfig::default());
        let mut events = state.event_tx.subscribe();

        handle_device_event(
            &state,
            proto::DeviceEvent {
                drone_tag: "drone-001".into(),
                r#type: "link_reconfig_failed".into(),
                detail: "reconnect failed: bind failed".into(),
                ts_ms: 1,
            },
        )
        .await;

        let alert = tokio::time::timeout(std::time::Duration::from_secs(2), events.recv())
            .await
            .expect("应产生告警")
            .expect("事件通道");
        match alert {
            rustcam_drone_core::event::DroneEvent::Alert { rule, level, .. } => {
                assert_eq!(rule, "link_reconfig_failed");
                assert_eq!(level, "error");
            }
            other => panic!("expected Alert, got {other:?}"),
        }
    }

    /// 航线进度事件要变成结构化的 MissionProgress，而不是告警。
    #[tokio::test]
    async fn mission_progress_becomes_a_structured_event() {
        let state = DroneState::new(DroneConfig::default());
        let mut events = state.event_tx.subscribe();

        handle_device_event(
            &state,
            proto::DeviceEvent {
                drone_tag: "drone-001".into(),
                r#type: "mission_progress".into(),
                detail: "2/5/waypoint".into(),
                ts_ms: 1,
            },
        )
        .await;

        let event = tokio::time::timeout(std::time::Duration::from_secs(2), events.recv())
            .await
            .expect("应产生进度事件")
            .expect("事件通道");
        match event {
            rustcam_drone_core::event::DroneEvent::MissionProgress {
                drone_tag,
                seq,
                total,
                phase,
            } => {
                assert_eq!(drone_tag, "drone-001");
                assert_eq!(seq, 2);
                assert_eq!(total, 5);
                assert_eq!(phase, "waypoint");
            }
            other => panic!("expected MissionProgress, got {other:?}"),
        }
    }

    /// 首次建链失败事件要标离线并产生 warning 告警。
    #[tokio::test]
    async fn link_connect_failed_becomes_warning_alert() {
        let state = DroneState::new(DroneConfig::default());
        let mut events = state.event_tx.subscribe();

        handle_device_event(
            &state,
            proto::DeviceEvent {
                drone_tag: "drone-001".into(),
                r#type: "link_connect_failed".into(),
                detail: "connect timed out after 5000 ms".into(),
                ts_ms: 1,
            },
        )
        .await;

        let alert = tokio::time::timeout(std::time::Duration::from_secs(2), events.recv())
            .await
            .expect("应产生告警")
            .expect("事件通道");
        match alert {
            rustcam_drone_core::event::DroneEvent::Alert { rule, level, .. } => {
                assert_eq!(rule, "link_connect_failed");
                assert_eq!(level, "warning");
            }
            other => panic!("expected Alert, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn external_gcs_event_clears_device_exclusive() {
        let state = crate::state::DroneState::new(Default::default());
        assert!(
            !crate::control::device_exclusive(&state, "d1"),
            "未知设备不应视为独占"
        );
        state.devices.insert(
            "d1".into(),
            crate::state::DeviceEntry::new("d1", "mavlink", "a-1", 1),
        );
        assert!(
            crate::control::device_exclusive(&state, "d1"),
            "未检测到外部 GCS 时应视为独占"
        );

        handle_device_event(
            &state,
            proto::DeviceEvent {
                drone_tag: "d1".into(),
                r#type: "external_gcs".into(),
                detail: "external GCS sysid=99 compid=1".into(),
                ts_ms: 1,
            },
        )
        .await;

        assert!(
            !crate::control::device_exclusive(&state, "d1"),
            "检测到外部 GCS 后必须置为非独占"
        );
        let entry = state.devices.get("d1").unwrap();
        assert_eq!(entry.external_gcs, vec!["external GCS sysid=99 compid=1"]);
    }

    #[tokio::test]
    async fn external_gcs_command_event_also_clears_device_exclusive() {
        let state = crate::state::DroneState::new(Default::default());
        let mut events = state.event_tx.subscribe();

        handle_device_event(
            &state,
            proto::DeviceEvent {
                drone_tag: "d1".into(),
                r#type: "external_gcs_command".into(),
                detail: "external GCS sysid=99 commanding=true".into(),
                ts_ms: 1,
            },
        )
        .await;

        assert!(
            !crate::control::device_exclusive(&state, "d1"),
            "外部 GCS 下发指令后必须置为非独占"
        );
        let alert = tokio::time::timeout(std::time::Duration::from_secs(2), events.recv())
            .await
            .expect("应产生告警")
            .expect("事件通道");
        match alert {
            rustcam_drone_core::event::DroneEvent::Alert { rule, level, .. } => {
                assert_eq!(rule, "external_gcs_command");
                assert_eq!(level, "critical");
            }
            other => panic!("expected Alert, got {other:?}"),
        }
    }
}
