//! 飞控链路：连接 MAVLink、驱动心跳、聚合遥测、执行指令。
//!
//! 生命周期：`link::run` 建连后本模块启动读 / 心跳 / 遥测三个任务；gRPC 会话
//! 订阅遥测与事件并向 `execute` 提交指令；飞控读循环结束时通过 `closed`
//! 通知上层重建连接。

pub mod addr;
pub mod autopilot;
pub mod command;
pub mod frame;
pub mod mission;
pub mod shared;
pub mod shared_tcp;
pub mod state;
pub mod telemetry;

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU8, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use ::mavlink::dialects::ardupilotmega::{
    MavAutopilot, MavMessage, MavModeFlag, MavState, MavType, AUTOPILOT_VERSION_REQUEST_DATA,
    HEARTBEAT_DATA,
};
use ::mavlink::{connect_async, AsyncConnection, AsyncMavConnection, MavHeader};
use tokio::sync::{broadcast, mpsc, watch};
use tokio::time::MissedTickBehavior;

use rustcam_drone_core::telemetry::Telemetry;
use rustcam_drone_fc::components::{ComponentRole, ComponentTable, ComponentTargets};
use rustcam_drone_fc::link::LinkConfig;
use rustcam_drone_proto::common as proto;

use crate::config::AdapterConfig;
use addr::MavAddress;
use autopilot::AutopilotHint;
use command::{role_of, PendingCommands};
use frame::FrameProtocol;
use shared::SharedEndpoint;
use shared_tcp::SharedTcpEndpoint;
use state::{StateChange, VehicleState};

pub use shared::EndpointRegistry;

/// 飞控侧事件（上线 / 掉线 / STATUSTEXT / 航线进度等），由 gRPC 会话转成 `DeviceEvent`。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FcEvent {
    /// 通用通知，`event_type` 即上报的事件名。
    Notice {
        event_type: &'static str,
        detail: String,
    },
    /// 航线执行进度；`total == 0` 表示总量未知（尚未上传或已重启）。
    MissionProgress {
        seq: u16,
        total: u16,
        phase: &'static str,
    },
}

impl FcEvent {
    /// 上报给平台的 `DeviceEvent.type`。
    pub fn event_type(&self) -> &'static str {
        match self {
            FcEvent::Notice { event_type, .. } => event_type,
            FcEvent::MissionProgress { .. } => "mission_progress",
        }
    }

    /// 上报给平台的 `DeviceEvent.detail`。
    ///
    /// 航线进度用 `seq/total/phase` 编码：ReportEvent 只有一段文本，
    /// 平台侧按同一格式解析。
    pub fn detail(&self) -> String {
        match self {
            FcEvent::Notice { detail, .. } => detail.clone(),
            FcEvent::MissionProgress { seq, total, phase } => {
                format!("{seq}/{total}/{phase}")
            }
        }
    }
}

struct Shared {
    state: Mutex<VehicleState>,
    pending: PendingCommands,
    /// Mission protocol traffic between the reader task and the uploader.
    mission: mission::MissionChannel,
    online: AtomicBool,
    target_system: AtomicU8,
    target_component: AtomicU8,
    seq: AtomicU32,
    /// 上次已上抛的固件版本：飞控可能周期性重发版本消息，只在变化时才上抛事件。
    last_version: Mutex<String>,
    /// 上次已上抛的飞控唯一标识。
    last_identity: Mutex<String>,
}

impl Shared {
    fn new(hint: AutopilotHint, source_system: u8, source_component: u8) -> Shared {
        let mut state = VehicleState::new(hint);
        state.set_source_identity(source_system, source_component);
        Shared {
            state: Mutex::new(state),
            pending: PendingCommands::new(),
            mission: mission::MissionChannel::new(),
            online: AtomicBool::new(false),
            target_system: AtomicU8::new(1),
            target_component: AtomicU8::new(1),
            seq: AtomicU32::new(0),
            last_version: Mutex::new(String::new()),
            last_identity: Mutex::new(String::new()),
        }
    }

    fn lock_state(&self) -> std::sync::MutexGuard<'_, VehicleState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// 记录固件版本；返回 true 表示这是新版本（需要上抛事件）。
    fn note_version(&self, version: &str) -> bool {
        let mut guard = self.last_version.lock().unwrap_or_else(|e| e.into_inner());
        if *guard == version {
            return false;
        }
        *guard = version.to_string();
        true
    }

    /// 记录唯一标识；返回 true 表示这是新的唯一标识（需要上抛事件）。
    fn note_identity(&self, unique_id: &str) -> bool {
        let mut guard = self.last_identity.lock().unwrap_or_else(|e| e.into_inner());
        if *guard == unique_id {
            return false;
        }
        *guard = unique_id.to_string();
        true
    }
}

#[derive(Clone)]
struct Settings {
    drone_tag: String,
    header: MavHeader,
    heartbeat_timeout: Duration,
    command_timeout: Duration,
    telemetry_period: Duration,
    /// 平台分配的期望 system id；与实测不一致时告警（不阻断）。
    expected_sysid: u8,
    /// 平台分配的寻址信息：目标组件由每条命令决定，可就地更新。
    addressing: Arc<RwLock<Addressing>>,
}

/// 平台分配的寻址信息。
///
/// 目标组件写在消息体里，一条链路可以发往机上的多个组件（飞控、相机、云台），
/// 因此组件 id 不属于链路参数：平台改了组件表就地更新即可，不必重建链路。
#[derive(Debug, Clone)]
struct Addressing {
    /// 平台登记的飞控 component id（与实测不一致时告警）。
    expected_component: u8,
    /// 角色 → 组件 id。
    table: ComponentTable,
}

/// 一个共享监听端口，可以是 UDP（`udpin`）或 TCP（`tcpin`）。
#[derive(Clone)]
enum SharedBus {
    Udp(Arc<SharedEndpoint>),
    Tcp(Arc<SharedTcpEndpoint>),
}

impl SharedBus {
    fn key(&self) -> &str {
        match self {
            SharedBus::Udp(endpoint) => endpoint.key(),
            SharedBus::Tcp(endpoint) => endpoint.key(),
        }
    }

    fn subscribe(
        &self,
        sysid: u8,
        link: &LinkConfig,
    ) -> (
        mpsc::UnboundedReceiver<(MavHeader, MavMessage)>,
        mpsc::UnboundedSender<(MavHeader, MavMessage)>,
    ) {
        match self {
            SharedBus::Udp(endpoint) => endpoint.subscribe(sysid, link),
            SharedBus::Tcp(endpoint) => endpoint.subscribe(sysid, link),
        }
    }

    async fn send(&self, header: &MavHeader, msg: &MavMessage, sysid: u8) -> anyhow::Result<()> {
        match self {
            SharedBus::Udp(endpoint) => endpoint.send(header, msg, sysid).await,
            SharedBus::Tcp(endpoint) => endpoint.send(header, msg, sysid).await,
        }
    }

    fn release(&self, sysid: u8, route: &mpsc::UnboundedSender<(MavHeader, MavMessage)>) {
        match self {
            SharedBus::Udp(endpoint) => endpoint.release(sysid, route),
            SharedBus::Tcp(endpoint) => endpoint.release(sysid, route),
        }
    }

    fn update_stream_protocol(&self, sysid: u8, protocol: FrameProtocol) {
        match self {
            SharedBus::Udp(endpoint) => endpoint.update_stream_protocol(sysid, protocol),
            SharedBus::Tcp(endpoint) => endpoint.update_stream_protocol(sysid, protocol),
        }
    }
}

/// 共享端口上的单机订阅：收发都按该机的 `sysid` 寻址。
pub struct SharedLink {
    bus: SharedBus,
    sysid: u8,
    route: mpsc::UnboundedSender<(MavHeader, MavMessage)>,
    rx: tokio::sync::Mutex<mpsc::UnboundedReceiver<(MavHeader, MavMessage)>>,
}

impl SharedLink {
    /// 注销订阅，最后一个订阅者离开时关闭共享端点。
    fn release(&self) {
        self.bus.release(self.sysid, &self.route);
    }
}

/// 独占连接：传输交给 `mavlink` crate，组帧与验签由链路自己决定。
pub struct OwnedLink {
    conn: Arc<AsyncConnection<MavMessage>>,
    /// 当前协议参数（版本 / 签名）：可运行时更新。
    protocol: Arc<RwLock<FrameProtocol>>,
    /// 出站帧序号：自己编号，因为发帧不再经过 crate 的连接状态。
    sequence: AtomicU8,
}

impl OwnedLink {
    fn new(conn: AsyncConnection<MavMessage>, protocol: FrameProtocol) -> OwnedLink {
        OwnedLink {
            conn: Arc::new(conn),
            protocol: Arc::new(RwLock::new(protocol)),
            sequence: AtomicU8::new(0),
        }
    }
}

/// 飞控收发链路：独占连接（tcp / serial / udpout）或共享监听端口（udpin）。
#[derive(Clone)]
pub enum FcLink {
    Owned(Arc<OwnedLink>),
    Shared(Arc<SharedLink>),
}

impl FcLink {
    pub async fn recv(&self) -> anyhow::Result<(MavHeader, MavMessage)> {
        match self {
            FcLink::Owned(link) => loop {
                let raw = link
                    .conn
                    .recv_raw()
                    .await
                    .map_err(|e| anyhow::anyhow!("mavlink recv failed: {e}"))?;
                let bytes = frame::raw_bytes(&raw);
                let decoded = {
                    let protocol = link.protocol.read().unwrap_or_else(|e| e.into_inner());
                    protocol.decode(&bytes)
                };
                // 验签不过的帧丢掉，继续等下一帧：不能因为一帧坏数据断链。
                if let Some(decoded) = decoded {
                    break Ok(decoded);
                }
            },
            FcLink::Shared(link) => {
                let mut rx = link.rx.lock().await;
                rx.recv()
                    .await
                    .ok_or_else(|| anyhow::anyhow!("shared link route closed"))
            }
        }
    }

    pub async fn send(&self, header: &MavHeader, msg: &MavMessage) -> anyhow::Result<()> {
        match self {
            FcLink::Owned(link) => {
                let mut header = *header;
                header.sequence = link.sequence.fetch_add(1, Ordering::Relaxed);
                let raw = {
                    let protocol = link.protocol.read().unwrap_or_else(|e| e.into_inner());
                    protocol.encode(&header, msg)
                };
                link.conn
                    .send_raw(&raw)
                    .await
                    .map(|_| ())
                    .map_err(|e| anyhow::anyhow!("mavlink send failed: {e}"))
            }
            FcLink::Shared(link) => link.bus.send(header, msg, link.sysid).await,
        }
    }

    /// 就地更新链路协议参数：版本与签名逐帧决定，更新不必重建链路。
    pub fn update_protocol(&self, protocol: FrameProtocol) {
        match self {
            FcLink::Owned(link) => {
                let mut guard = link.protocol.write().unwrap_or_else(|e| e.into_inner());
                *guard = protocol;
            }
            FcLink::Shared(link) => link.bus.update_stream_protocol(link.sysid, protocol),
        }
    }
}

#[derive(Clone)]
pub struct FlightController {
    pub drone_tag: String,
    link: FcLink,
    shared: Arc<Shared>,
    telemetry_tx: broadcast::Sender<Telemetry>,
    event_tx: broadcast::Sender<FcEvent>,
    closed_tx: watch::Sender<bool>,
    shutdown_tx: watch::Sender<bool>,
    settings: Settings,
}

impl FlightController {
    /// 建立 MAVLink 连接并启动后台任务。
    /// 建立 MAVLink 连接并启动后台任务。
    ///
    /// 端点与机体标识由平台分配：`addr` 是该机的 MAVLink
    /// 端点，`drone_tag` 是平台唯一标识，`expected_sysid/expected_compid` 是
    /// 平台登记的寻址号（与实测不一致只告警）。
    pub async fn connect(
        addr: &str,
        drone_tag: &str,
        expected_sysid: u8,
        expected_compid: u8,
        link: &LinkConfig,
        components: &ComponentTable,
        cfg: &AdapterConfig,
    ) -> anyhow::Result<FlightController> {
        let address = MavAddress::parse(addr)
            .map_err(|e| anyhow::anyhow!("invalid mavlink_addr `{addr}`: {e}"))?;
        let hint = AutopilotHint::parse(&cfg.autopilot)?;

        tracing::info!(
            address = %address,
            transport = address.transport().as_str(),
            autopilot = %cfg.autopilot,
            drone_tag = %drone_tag,
            expected_sysid,
            expected_compid,
            mavlink_version = ?link.version,
            signed = link.signing.is_some(),
            "connecting to flight controller"
        );

        let mut conn = connect_async::<MavMessage>(address.as_str())
            .await
            .map_err(|e| anyhow::anyhow!("mavlink connect {address} failed: {e}"))?;
        // crate 的连接只负责传输：版本与签名逐帧决定，收帧放行任意版本，
        // 验签由链路按当前密钥自己做。
        conn.set_allow_recv_any_version(true);
        conn.setup_signing(None);

        Ok(Self::start(
            FcLink::Owned(Arc::new(OwnedLink::new(conn, FrameProtocol::new(link)))),
            hint,
            drone_tag,
            expected_sysid,
            expected_compid,
            components.clone(),
            cfg,
        ))
    }

    /// 共享 `udpin` 端口上的单机链路：同一端口按帧头 `sysid` 分派。
    pub async fn connect_shared(
        endpoint: Arc<SharedEndpoint>,
        sysid: u8,
        drone_tag: &str,
        expected_compid: u8,
        link_config: &LinkConfig,
        components: &ComponentTable,
        cfg: &AdapterConfig,
    ) -> anyhow::Result<FlightController> {
        Self::connect_shared_bus(
            SharedBus::Udp(endpoint),
            sysid,
            drone_tag,
            expected_compid,
            link_config,
            components,
            cfg,
        )
        .await
    }

    /// 共享 `tcpin` 端口上的单机链路：同一端口可服务多架飞控，按 `sysid` 分派。
    pub async fn connect_shared_tcp(
        endpoint: Arc<SharedTcpEndpoint>,
        sysid: u8,
        drone_tag: &str,
        expected_compid: u8,
        link_config: &LinkConfig,
        components: &ComponentTable,
        cfg: &AdapterConfig,
    ) -> anyhow::Result<FlightController> {
        Self::connect_shared_bus(
            SharedBus::Tcp(endpoint),
            sysid,
            drone_tag,
            expected_compid,
            link_config,
            components,
            cfg,
        )
        .await
    }

    async fn connect_shared_bus(
        bus: SharedBus,
        sysid: u8,
        drone_tag: &str,
        expected_compid: u8,
        link_config: &LinkConfig,
        components: &ComponentTable,
        cfg: &AdapterConfig,
    ) -> anyhow::Result<FlightController> {
        if sysid == 0 {
            anyhow::bail!("shared endpoint link requires a non-zero sysid");
        }
        let hint = AutopilotHint::parse(&cfg.autopilot)?;
        tracing::info!(
            address = %bus.key(),
            sysid,
            autopilot = %cfg.autopilot,
            drone_tag = %drone_tag,
            expected_compid,
            mavlink_version = ?link_config.version,
            signed = link_config.signing.is_some(),
            "subscribing to shared flight controller endpoint"
        );
        let (rx, route) = bus.subscribe(sysid, link_config);
        let link = FcLink::Shared(Arc::new(SharedLink {
            bus,
            sysid,
            route,
            rx: tokio::sync::Mutex::new(rx),
        }));
        Ok(Self::start(
            link,
            hint,
            drone_tag,
            sysid,
            expected_compid,
            components.clone(),
            cfg,
        ))
    }

    /// 构建控制器并启动读 / 心跳 / 遥测任务。
    fn start(
        link: FcLink,
        hint: AutopilotHint,
        drone_tag: &str,
        expected_sysid: u8,
        expected_compid: u8,
        components: ComponentTable,
        cfg: &AdapterConfig,
    ) -> FlightController {
        let shared = Arc::new(Shared::new(hint, cfg.source_system, cfg.source_component));
        let header = MavHeader {
            system_id: cfg.source_system as u32,
            component_id: cfg.source_component,
            sequence: 0,
        };
        let settings = Settings {
            drone_tag: drone_tag.to_string(),
            header,
            heartbeat_timeout: Duration::from_millis(cfg.heartbeat_timeout_ms),
            command_timeout: Duration::from_millis(cfg.command_timeout_ms),
            telemetry_period: cfg.telemetry_period(),
            expected_sysid,
            addressing: Arc::new(RwLock::new(Addressing {
                expected_component: expected_compid,
                table: components,
            })),
        };

        let telemetry_capacity = cfg.buffer_size.clamp(64, 65_536);
        let (telemetry_tx, _) = broadcast::channel(telemetry_capacity);
        let (event_tx, _) = broadcast::channel(256);
        let (closed_tx, _) = watch::channel(false);
        let (shutdown_tx, shutdown_rx) = watch::channel(false);

        let fc = FlightController {
            drone_tag: settings.drone_tag.clone(),
            link: link.clone(),
            shared: Arc::clone(&shared),
            telemetry_tx,
            event_tx,
            closed_tx,
            shutdown_tx,
            settings: settings.clone(),
        };

        spawn_reader(
            link.clone(),
            Arc::clone(&shared),
            fc.event_tx.clone(),
            settings.clone(),
            fc.closed_tx.clone(),
            shutdown_rx.clone(),
        );
        spawn_heartbeat(
            link,
            Arc::clone(&shared),
            fc.event_tx.clone(),
            settings.clone(),
            shutdown_rx.clone(),
        );
        spawn_telemetry(
            fc.telemetry_tx.clone(),
            Arc::clone(&shared),
            settings,
            shutdown_rx,
        );

        fc
    }

    /// 停止读 / 心跳 / 遥测任务；重连前必须调用，避免重复占用同一 UDP 端口。
    pub fn close(&self) {
        let _ = self.shutdown_tx.send(true);
    }

    pub fn subscribe_telemetry(&self) -> broadcast::Receiver<Telemetry> {
        self.telemetry_tx.subscribe()
    }

    pub fn subscribe_events(&self) -> broadcast::Receiver<FcEvent> {
        self.event_tx.subscribe()
    }

    /// 订阅关闭信号；会话结束时 forwarder 用它退出并释放底层 UDP socket。
    pub fn subscribe_shutdown(&self) -> watch::Receiver<bool> {
        self.shutdown_tx.subscribe()
    }

    /// 订阅读循环结束信号。
    ///
    /// 与 `subscribe_shutdown` 的区别：shutdown 是"上层主动关闭"，
    /// closed 是"飞控读循环结束"——链路可能已经断了，需要重建。
    pub fn subscribe_closed(&self) -> watch::Receiver<bool> {
        self.closed_tx.subscribe()
    }

    pub async fn is_online(&self) -> bool {
        let now = now_ms();
        let timeout = self.settings.heartbeat_timeout;
        let state = self.shared.lock_state();
        state.is_online(now, timeout.as_millis() as u64)
    }

    /// 飞控实测唯一标识（小写十六进制）；空 = 飞控未提供。
    ///
    /// gRPC 会话建立时飞控链路可能已经读到 uid（连接顺序：先连飞控后注册），
    /// 因此上报 IdentityReport 时直接读当前值，而不是只等事件。
    pub fn unique_id(&self) -> String {
        self.shared.lock_state().unique_id.clone()
    }

    pub fn inflight_commands(&self) -> usize {
        self.shared.pending.len()
    }

    /// 该机在平台分配时的 system id（未收到 HEARTBEAT 时用于出站寻址）。
    pub fn target_system(&self) -> u8 {
        let measured = self.shared.target_system.load(Ordering::Relaxed);
        if measured > 0 {
            measured
        } else {
            self.settings.expected_sysid
        }
    }

    /// 该机实测到的飞控 component id；未收到 HEARTBEAT 时为 0。
    pub fn measured_component(&self) -> u8 {
        self.shared.target_component.load(Ordering::Relaxed)
    }

    /// 就地更新寻址信息：目标组件是每条命令的事，更新不必重建链路。
    pub fn update_addressing(&self, expected_component: u8, table: ComponentTable) {
        let mut guard = self
            .settings
            .addressing
            .write()
            .unwrap_or_else(|e| e.into_inner());
        guard.expected_component = expected_component;
        guard.table = table;
    }

    /// 就地更新链路协议参数：版本与签名逐帧决定，更新不必重建链路。
    pub fn update_protocol(&self, link: &LinkConfig) {
        self.link.update_protocol(FrameProtocol::new(link));
    }

    /// 当前寻址信息（飞控 component id 与角色组件表）。
    fn addressing(&self) -> Addressing {
        self.settings
            .addressing
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// 执行一条下行指令；飞控离线时直接失败，不排队。
    pub async fn execute(&self, cmd: proto::Command) -> proto::CommandReply {
        let now = now_ms();
        let timeout_ms = self.settings.heartbeat_timeout.as_millis() as u64;
        let (autopilot, vehicle_type, online, home) = {
            let state = self.shared.lock_state();
            (
                state.autopilot,
                state.vehicle_type,
                state.is_online(now, timeout_ms),
                command::Home {
                    lat: state.home_lat,
                    lon: state.home_lon,
                    alt: state.home_alt,
                },
            )
        };
        if !online {
            return rejected_reply(&cmd, 503, "flight controller offline (no HEARTBEAT)");
        }

        // 寻址优先用实测 sysid/compid；尚未收到 HEARTBEAT 时回落到平台分配值。
        let target_system = self.target_system();

        // 目标组件按角色解析：飞控用实测值（未实测到时用平台登记值），
        // 相机与云台用平台分配的组件表。命令种类决定发往哪个角色。
        let measured_component = self.measured_component();
        let addressing = self.addressing();
        if let Some(assigned) = addressing.table.assigned(ComponentRole::Autopilot) {
            if measured_component > 0 && assigned != measured_component {
                tracing::warn!(
                    drone_tag = %cmd.drone_tag,
                    assigned_compid = assigned,
                    observed_compid = measured_component,
                    "[Adapter] assigned flight controller compid differs from the measured one"
                );
            }
        }
        let targets = ComponentTargets::resolve(
            &addressing.table,
            (measured_component > 0).then_some(measured_component),
        );

        tracing::info!(
            cmd_id = %cmd.cmd_id,
            kind = %cmd.r#type,
            drone_tag = %cmd.drone_tag,
            autopilot = autopilot.as_str(),
            target_system,
            target_component = targets.of(role_of(&cmd.r#type)),
            "executing command"
        );

        // A mission is its own transaction: the flight controller asks for
        // every item, so it cannot be expressed as a command plan.
        if cmd.r#type == "mission" || cmd.r#type == "mission_stop" {
            return mission::execute(
                &self.link,
                self.settings.header,
                &self.shared.mission,
                autopilot,
                vehicle_type,
                target_system,
                targets.of(ComponentRole::Autopilot),
                home,
                self.settings.command_timeout,
                &cmd,
            )
            .await;
        }

        command::execute(
            &self.link,
            self.settings.header,
            &self.shared.pending,
            autopilot,
            vehicle_type,
            target_system,
            &targets,
            home,
            self.settings.command_timeout,
            &cmd,
        )
        .await
    }
}

/// 多机连接池：一个 adapter 可同时管理多台无人机（每台一条 MAVLink 链路）。
///
/// 归属规则：**按 `drone_tag` 定位连接**——平台分配什么就是什么。
/// 飞控帧里的 sysid 只用于出站寻址，不作为归属依据（sysid 在 1..255 不唯一，
/// 多机接入时必然重复）。
#[derive(Default)]
pub struct FcPool {
    links: std::sync::RwLock<std::collections::HashMap<String, FlightController>>,
}

impl FcPool {
    /// 登记一条已建好的飞控链路。
    pub fn insert(&self, drone_tag: &str, fc: FlightController) {
        let mut guard = self.links.write().unwrap_or_else(|e| e.into_inner());
        guard.insert(drone_tag.to_string(), fc);
    }

    /// 取某台机体的连接。
    pub fn get(&self, drone_tag: &str) -> Option<FlightController> {
        let guard = self.links.read().unwrap_or_else(|e| e.into_inner());
        guard.get(drone_tag).cloned()
    }

    /// 当前已接入的机体列表。
    pub fn drone_tags(&self) -> Vec<String> {
        let guard = self.links.read().unwrap_or_else(|e| e.into_inner());
        guard.keys().cloned().collect()
    }

    pub fn len(&self) -> usize {
        self.links.read().unwrap_or_else(|e| e.into_inner()).len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// 向指定机体下发指令；目标未接入时立即失败（不排队）。
    pub async fn execute(&self, drone_tag: &str, cmd: proto::Command) -> proto::CommandReply {
        match self.get(drone_tag) {
            Some(fc) => fc.execute(cmd).await,
            None => rejected_reply(
                &cmd,
                404,
                &format!("drone `{drone_tag}` is not connected to this adapter"),
            ),
        }
    }

    /// 摘除某台机体的链路并关闭它；返回被摘除的连接。
    ///
    /// 只关**这一台**：共享 UDP 端口的 socket 由 `SharedEndpoint` 的按-sysid
    /// 订阅计数决定——最后一个订阅者离开才关端口（`fc/shared.rs`），
    /// 因此关闭一台不会误伤同端口的其它机体。
    pub fn remove(&self, drone_tag: &str) -> Option<FlightController> {
        let removed = {
            let mut guard = self.links.write().unwrap_or_else(|e| e.into_inner());
            guard.remove(drone_tag)
        };
        if let Some(fc) = &removed {
            fc.close();
        }
        removed
    }

    /// 停止全部链路的后台任务。
    pub fn close(&self) {
        let guard = self.links.read().unwrap_or_else(|e| e.into_inner());
        for fc in guard.values() {
            fc.close();
        }
    }
}

fn spawn_reader(
    link: FcLink,
    shared: Arc<Shared>,
    event_tx: broadcast::Sender<FcEvent>,
    settings: Settings,
    closed_tx: watch::Sender<bool>,
    mut shutdown_rx: watch::Receiver<bool>,
) {
    tokio::spawn(async move {
        loop {
            let received = tokio::select! {
                received = link.recv() => received,
                _ = wait_shutdown(&mut shutdown_rx) => break,
            };
            let (header, msg) = match received {
                Ok(v) => v,
                Err(e) => {
                    tracing::warn!(error = %e, "mavlink receive loop stopped");
                    break;
                }
            };

            let now = now_ms();
            let changes = {
                let mut state = shared.lock_state();
                state.apply(msg, now, header.system_id as u8, header.component_id)
            };

            for change in changes {
                match change {
                    StateChange::Heartbeat {
                        autopilot,
                        armed,
                        mode,
                    } => {
                        // HEARTBEAT 头里的 system/component 才是指令应发往的地址。
                        shared
                            .target_system
                            .store(header.system_id as u8, Ordering::Relaxed);
                        shared
                            .target_component
                            .store(header.component_id, Ordering::Relaxed);
                        let first = !shared.online.swap(true, Ordering::SeqCst);
                        if first {
                            // 实测寻址号与平台分配不一致 → 告警（可能是端点配错或飞控换了 sysid）。
                            if settings.expected_sysid > 0
                                && (header.system_id as u8) != settings.expected_sysid
                            {
                                tracing::warn!(
                                    drone_tag = %settings.drone_tag,
                                    expected_sysid = settings.expected_sysid,
                                    observed_sysid = header.system_id,
                                    "[Adapter] flight controller sysid differs from platform assignment"
                                );
                            }
                            let expected_compid = settings
                                .addressing
                                .read()
                                .unwrap_or_else(|e| e.into_inner())
                                .expected_component;
                            if expected_compid > 0 && header.component_id != expected_compid {
                                tracing::warn!(
                                    drone_tag = %settings.drone_tag,
                                    expected_compid = expected_compid,
                                    observed_compid = header.component_id,
                                    "[Adapter] flight controller compid differs from platform assignment"
                                );
                            }
                            tracing::info!(
                                autopilot = autopilot.as_str(),
                                system_id = header.system_id,
                                component_id = header.component_id,
                                mode = %mode,
                                armed,
                                "flight controller online"
                            );
                            let _ = event_tx.send(FcEvent::Notice {
                                event_type: "fc_online",
                                detail: format!("{} {} armed={}", autopilot.as_str(), mode, armed),
                            });
                            // 主动索取固件版本，便于日志与前端展示。
                            let req = MavMessage::AUTOPILOT_VERSION_REQUEST(
                                AUTOPILOT_VERSION_REQUEST_DATA {
                                    target_system: header.system_id as u8,
                                    target_component: header.component_id,
                                },
                            );
                            if let Err(e) = link.send(&settings.header, &req).await {
                                tracing::debug!(error = %e, "failed to request autopilot version");
                            }
                        }
                    }
                    StateChange::Ack { command, result } => {
                        if !shared.pending.resolve(command, result) {
                            tracing::debug!(
                                command,
                                result = ?result,
                                "received COMMAND_ACK without a pending command"
                            );
                        }
                    }
                    StateChange::MissionRequest { seq } => {
                        shared.mission.publish_request(seq);
                    }
                    StateChange::MissionAck { result } => {
                        shared.mission.publish_ack(result);
                    }
                    StateChange::MissionCurrent { seq } => {
                        let total = shared.mission.total();
                        let _ = event_tx.send(FcEvent::MissionProgress {
                            seq,
                            total,
                            phase: "waypoint",
                        });
                    }
                    StateChange::MissionItemReached { seq } => {
                        let total = shared.mission.total();
                        let phase = if total > 0 && seq + 1 >= total {
                            "completed"
                        } else {
                            "waypoint"
                        };
                        let _ = event_tx.send(FcEvent::MissionProgress { seq, total, phase });
                    }
                    StateChange::StatusText { severity, text } => {
                        tracing::info!(severity, text = %text, "flight controller status text");
                        let _ = event_tx.send(FcEvent::Notice {
                            event_type: "statustext",
                            detail: text,
                        });
                    }
                    StateChange::AutopilotVersion { version, unique_id } => {
                        tracing::info!(version = %version, unique_id = %unique_id, "autopilot firmware version");
                        // 版本与唯一标识只在变化时上抛：飞控会周期性重发版本消息。
                        if shared.note_version(&version) {
                            let _ = event_tx.send(FcEvent::Notice {
                                event_type: "autopilot_version",
                                detail: version,
                            });
                        }
                        // 唯一标识单独上抛，供 gRPC 会话上报 IdentityReport。
                        if !unique_id.is_empty() && shared.note_identity(&unique_id) {
                            let _ = event_tx.send(FcEvent::Notice {
                                event_type: "identity",
                                detail: unique_id,
                            });
                        }
                    }
                    StateChange::Landed { on_ground } => {
                        let _ = event_tx.send(FcEvent::Notice {
                            event_type: "landed_state",
                            detail: (if on_ground { "on_ground" } else { "in_air" }).to_string(),
                        });
                    }
                    StateChange::ExternalGcs {
                        system_id,
                        component_id,
                        commanding,
                    } => {
                        tracing::warn!(
                            system_id,
                            component_id,
                            commanding,
                            "[Adapter] external GCS detected on the flight controller link"
                        );
                        let _ = event_tx.send(FcEvent::Notice {
                            event_type: if commanding {
                                "external_gcs_command"
                            } else {
                                "external_gcs"
                            },
                            detail: format!(
                                "external GCS sysid={system_id} compid={component_id} commanding={commanding}"
                            ),
                        });
                    }
                }
            }
        }

        // 共享端口：注销该机订阅；最后一个订阅者离开时关闭端点，释放端口。
        if let FcLink::Shared(link) = &link {
            link.release();
        }
        // 链路结束：该机此前在线时上抛它自身的离线事件，平台据此把它标离线。
        // adapter 级别的聚合状态说明不了单机状态，只能由单机事件决定。
        if shared.online.swap(false, Ordering::SeqCst) {
            let _ = event_tx.send(FcEvent::Notice {
                event_type: "fc_offline",
                detail: "link closed".into(),
            });
        }
        let _ = closed_tx.send(true);
    });
}

fn spawn_heartbeat(
    link: FcLink,
    shared: Arc<Shared>,
    event_tx: broadcast::Sender<FcEvent>,
    settings: Settings,
    mut shutdown_rx: watch::Receiver<bool>,
) {
    tokio::spawn(async move {
        let heartbeat = MavMessage::HEARTBEAT(HEARTBEAT_DATA {
            custom_mode: 0,
            mavtype: MavType::MAV_TYPE_GCS,
            autopilot: MavAutopilot::MAV_AUTOPILOT_INVALID,
            base_mode: MavModeFlag::empty(),
            system_status: MavState::MAV_STATE_ACTIVE,
            mavlink_version: 3,
        });
        let mut ticker = tokio::time::interval(Duration::from_secs(1));
        ticker.set_missed_tick_behavior(MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                _ = ticker.tick() => {}
                _ = wait_shutdown(&mut shutdown_rx) => break,
            }
            tracing::info!(
                drone_tag = settings.drone_tag,
                sysid = settings.header.system_id,
                compid = settings.header.component_id,
                "send GCS heartbeat"
            );
            if let Err(e) = link.send(&settings.header, &heartbeat).await {
                tracing::warn!(error = %e, "failed to send GCS heartbeat");
                break;
            }

            let now = now_ms();
            let online: bool = {
                let state = shared.lock_state();
                state.is_online(now, settings.heartbeat_timeout.as_millis() as u64)
            };
            tracing::info!(
                drone_tag = settings.drone_tag,
                online = online,
                "check drone online status"
            );
            if !online && shared.online.swap(false, Ordering::SeqCst) {
                tracing::warn!(
                    timeout_ms = settings.heartbeat_timeout.as_millis() as u64,
                    "flight controller heartbeat lost"
                );
                let _ = event_tx.send(FcEvent::Notice {
                    event_type: "fc_offline",
                    detail: "heartbeat timeout".into(),
                });
            }
        }
    });
}

fn spawn_telemetry(
    telemetry_tx: broadcast::Sender<Telemetry>,
    shared: Arc<Shared>,
    settings: Settings,
    mut shutdown_rx: watch::Receiver<bool>,
) {
    tokio::spawn(async move {
        if *shutdown_rx.borrow() {
            return;
        }
        let mut ticker = tokio::time::interval(settings.telemetry_period);
        ticker.set_missed_tick_behavior(MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                _ = ticker.tick() => {}
                _ = shutdown_rx.changed() => break,
            }
            if !shared.online.load(Ordering::SeqCst) {
                continue;
            }
            let now = now_ms();
            let seq = shared.seq.fetch_add(1, Ordering::Relaxed);
            let telemetry = {
                let state = shared.lock_state();
                state.to_telemetry(
                    &settings.drone_tag,
                    seq,
                    now,
                    settings.heartbeat_timeout.as_millis() as u64,
                )
            };
            // 没有订阅者（gRPC 断线）时只是丢弃这一帧，遥测允许丢旧。
            let _ = telemetry_tx.send(telemetry);
        }
    });
}

fn rejected_reply(cmd: &proto::Command, code: i32, message: &str) -> proto::CommandReply {
    proto::CommandReply {
        cmd_id: cmd.cmd_id.clone(),
        drone_tag: cmd.drone_tag.clone(),
        status: rustcam_drone_core::command::status::REJECTED.to_string(),
        code,
        message: message.to_string(),
        ts_ms: now_ms(),
    }
}

pub(crate) async fn wait_shutdown(rx: &mut watch::Receiver<bool>) {
    if *rx.borrow() {
        return;
    }
    let _ = rx.changed().await;
}

pub fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

#[cfg(test)]
mod tests {
    use super::*;
    use ::mavlink::dialects::ardupilotmega::{
        MavCmd, MavResult, COMMAND_ACK_DATA, GLOBAL_POSITION_INT_DATA,
    };
    use ::mavlink::MAVLinkV2MessageRaw;
    use rustcam_drone_fc::link::SigningProfile;
    use std::time::Duration;

    fn free_udp_port() -> u16 {
        let socket = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        socket.local_addr().unwrap().port()
    }

    fn test_config() -> AdapterConfig {
        AdapterConfig {
            autopilot: "auto".into(),
            telemetry_hz: 20,
            heartbeat_timeout_ms: 2_000,
            command_timeout_ms: 1_000,
            ..Default::default()
        }
    }

    fn px4_heartbeat() -> MavMessage {
        MavMessage::HEARTBEAT(HEARTBEAT_DATA {
            custom_mode: rustcam_drone_fc::profile::px4_custom_mode(
                rustcam_drone_fc::profile::PX4_MAIN_MODE_AUTO,
                rustcam_drone_fc::profile::PX4_SUB_MODE_AUTO_LOITER,
            ),
            mavtype: MavType::MAV_TYPE_QUADROTOR,
            autopilot: MavAutopilot::MAV_AUTOPILOT_PX4,
            base_mode: MavModeFlag::MAV_MODE_FLAG_SAFETY_ARMED,
            system_status: MavState::MAV_STATE_ACTIVE,
            mavlink_version: 3,
        })
    }

    #[tokio::test]
    async fn real_mavlink_link_reports_telemetry_and_acks_commands() {
        let port = free_udp_port();
        let fc = FlightController::connect(
            &format!("udpin:127.0.0.1:{port}"),
            "drone-001",
            1,
            1,
            &LinkConfig::default(),
            &ComponentTable::default(),
            &test_config(),
        )
        .await
        .unwrap();
        let mut telemetry_rx = fc.subscribe_telemetry();

        let vehicle = ::mavlink::connect_async::<MavMessage>(&format!("udpout:127.0.0.1:{port}"))
            .await
            .unwrap();
        let header = MavHeader {
            system_id: 1,
            component_id: 1,
            sequence: 0,
        };
        vehicle.send(&header, &px4_heartbeat()).await.unwrap();

        // 状态与心跳并发：先等到带 PX4 标识的遥测
        let telemetry = tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                match telemetry_rx.recv().await {
                    Ok(t) if t.autopilot == "px4" => {
                        break t;
                    }
                    _ => tokio::time::sleep(Duration::from_millis(10)).await,
                }
            }
        })
        .await
        .expect("should receive telemetry over MAVLink");
        assert_eq!(telemetry.mode, "AUTO.LOITER");
        assert_eq!(telemetry.drone_tag, "drone-001");

        // 位置消息进入同一条遥测
        vehicle
            .send(
                &header,
                &MavMessage::GLOBAL_POSITION_INT(GLOBAL_POSITION_INT_DATA {
                    time_boot_ms: 1,
                    lat: 312_304_000,
                    lon: 1_214_737_000,
                    alt: 62_500,
                    relative_alt: 12_500,
                    vx: 0,
                    vy: 0,
                    vz: 0,
                    hdg: 9_000,
                }),
            )
            .await
            .unwrap();
        let telemetry = tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                match telemetry_rx.recv().await {
                    Ok(t) if t.lat > 0.0 => {
                        break t;
                    }
                    _ => tokio::time::sleep(Duration::from_millis(10)).await,
                }
            }
        })
        .await
        .expect("position should be aggregated");
        assert!((telemetry.lat - 31.2304).abs() < 1e-6);
        assert!((telemetry.lon - 121.4737).abs() < 1e-6);

        // 指令 → COMMAND_LONG → ACK → 回执
        vehicle.send(&header, &px4_heartbeat()).await.unwrap();
        let fc_handle = fc.clone();
        let command = proto::Command {
            cmd_id: "cmd-it-1".into(),
            drone_tag: "drone-001".into(),
            r#type: "rtl".into(),
            params: Default::default(),
            deadline_ms: 0,
            operator: "tester".into(),
        };
        let execution = tokio::spawn(async move { fc_handle.execute(command).await });

        let command_long = tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                let (_, msg) = vehicle.recv().await.unwrap();
                if let MavMessage::COMMAND_LONG(c) = msg {
                    break c;
                }
            }
        })
        .await
        .expect("adapter should send COMMAND_LONG");
        assert_eq!(command_long.command, MavCmd::MAV_CMD_NAV_RETURN_TO_LAUNCH);
        assert_eq!(command_long.target_system, 1);

        vehicle
            .send(
                &header,
                &MavMessage::COMMAND_ACK(COMMAND_ACK_DATA {
                    command: MavCmd::MAV_CMD_NAV_RETURN_TO_LAUNCH,
                    result: MavResult::MAV_RESULT_ACCEPTED,
                }),
            )
            .await
            .unwrap();

        let reply = tokio::time::timeout(Duration::from_secs(3), execution)
            .await
            .expect("command should complete")
            .unwrap();
        assert_eq!(reply.status, rustcam_drone_core::command::status::ACCEPTED);
        assert_eq!(reply.code, 200);

        fc.close();
    }

    #[tokio::test]
    async fn exclusive_link_uses_assigned_mavlink_version() {
        let port = free_udp_port();
        let link = LinkConfig {
            version: Some(::mavlink::MavlinkVersion::V1),
            signing: None,
            allow_unsigned: true,
        };
        let fc = FlightController::connect(
            &format!("udpin:127.0.0.1:{port}"),
            "drone-001",
            1,
            1,
            &link,
            &ComponentTable::default(),
            &test_config(),
        )
        .await
        .unwrap();
        let mut telemetry_rx = fc.subscribe_telemetry();

        // Peer that only speaks MAVLink 1: a V2-only adapter would never see this.
        let mut peer = ::mavlink::connect_async::<MavMessage>(&format!("udpout:127.0.0.1:{port}"))
            .await
            .unwrap();
        peer.set_protocol_version(::mavlink::MavlinkVersion::V1);
        let header = MavHeader {
            system_id: 1,
            component_id: 1,
            sequence: 0,
        };
        peer.send(&header, &px4_heartbeat()).await.unwrap();

        let telemetry = tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                match telemetry_rx.recv().await {
                    Ok(t) if t.autopilot == "px4" => {
                        break t;
                    }
                    _ => tokio::time::sleep(Duration::from_millis(10)).await,
                }
            }
        })
        .await
        .expect("MAVLink 1 heartbeat should be accepted");
        assert_eq!(telemetry.drone_tag, "drone-001");
        fc.close();
    }

    #[tokio::test]
    async fn exclusive_link_accepts_signed_frames() {
        let port = free_udp_port();
        let key = [9u8; 32];
        let link = LinkConfig {
            version: Some(::mavlink::MavlinkVersion::V2),
            signing: Some(SigningProfile {
                secret_key: key,
                link_id: 0,
            }),
            allow_unsigned: false,
        };
        let fc = FlightController::connect(
            &format!("udpin:127.0.0.1:{port}"),
            "drone-001",
            1,
            1,
            &link,
            &ComponentTable::default(),
            &test_config(),
        )
        .await
        .unwrap();
        let mut telemetry_rx = fc.subscribe_telemetry();

        let signing =
            ::mavlink::SigningData::from_config(::mavlink::SigningConfig::new(key, 0, true, false));
        let header = MavHeader {
            system_id: 1,
            component_id: 1,
            sequence: 0,
        };
        let mut raw = MAVLinkV2MessageRaw::new();
        raw.serialize_message_for_signing(header, &px4_heartbeat());
        signing.sign_message(&mut raw);
        // Send the signed frame straight onto the wire.
        let sock = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        sock.connect(("127.0.0.1", port)).unwrap();
        sock.send(raw.raw_bytes()).unwrap();

        let telemetry = tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                match telemetry_rx.recv().await {
                    Ok(t) if t.autopilot == "px4" => {
                        break t;
                    }
                    _ => tokio::time::sleep(Duration::from_millis(10)).await,
                }
            }
        })
        .await
        .expect("signed heartbeat should be accepted");
        assert_eq!(telemetry.drone_tag, "drone-001");
        fc.close();
    }

    /// 链路结束必须上抛该机自身的离线事件：平台据此把该机标离线，
    /// 不能依赖 adapter 级别的聚合状态（那是整个 adapter 的状态，不是单机状态）。
    #[tokio::test]
    async fn link_close_emits_fc_offline_event() {
        let port = free_udp_port();
        let fc = FlightController::connect(
            &format!("udpin:127.0.0.1:{port}"),
            "drone-001",
            1,
            1,
            &LinkConfig::default(),
            &ComponentTable::default(),
            &test_config(),
        )
        .await
        .unwrap();
        let mut events = fc.subscribe_events();

        let peer = ::mavlink::connect_async::<MavMessage>(&format!("udpout:127.0.0.1:{port}"))
            .await
            .unwrap();
        let header = MavHeader {
            system_id: 1,
            component_id: 1,
            sequence: 0,
        };
        peer.send(&header, &px4_heartbeat()).await.unwrap();

        let online = tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                match events.recv().await {
                    Ok(e) if e.event_type() == "fc_online" => break e,
                    Ok(_) => continue,
                    Err(_) => {
                        break FcEvent::Notice {
                            event_type: "closed",
                            detail: String::new(),
                        }
                    }
                }
            }
        })
        .await
        .expect("应收到该机的上线事件");
        assert_eq!(online.event_type(), "fc_online");

        fc.close();

        let offline = tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                match events.recv().await {
                    Ok(e) if e.event_type() == "fc_offline" => break e,
                    Ok(_) => continue,
                    Err(_) => {
                        break FcEvent::Notice {
                            event_type: "closed",
                            detail: String::new(),
                        }
                    }
                }
            }
        })
        .await
        .expect("应收到该机的离线事件");
        assert_eq!(offline.event_type(), "fc_offline");
    }

    /// 两架飞控共用一个 `udpin` 端口：遥测按 sysid 分流、指令只发往目标机。
    #[tokio::test]
    async fn shared_port_serves_multiple_drones_by_sysid() {
        let port = free_udp_port();
        let key = format!("udpin:127.0.0.1:{port}");
        let registry = EndpointRegistry::new();
        let endpoint = registry
            .get_or_bind(key.clone(), &format!("127.0.0.1:{port}"))
            .await
            .unwrap();

        let mut cfg = test_config();
        cfg.command_timeout_ms = 5_000;
        let fc1 = FlightController::connect_shared(
            endpoint.clone(),
            1,
            "drone-001",
            1,
            &LinkConfig::default(),
            &ComponentTable::default(),
            &cfg,
        )
        .await
        .unwrap();
        let fc2 = FlightController::connect_shared(
            endpoint.clone(),
            2,
            "drone-002",
            1,
            &LinkConfig::default(),
            &ComponentTable::default(),
            &cfg,
        )
        .await
        .unwrap();
        let mut t1 = fc1.subscribe_telemetry();
        let mut t2 = fc2.subscribe_telemetry();

        let v1 = ::mavlink::connect_async::<MavMessage>(&format!("udpout:127.0.0.1:{port}"))
            .await
            .unwrap();
        let v2 = ::mavlink::connect_async::<MavMessage>(&format!("udpout:127.0.0.1:{port}"))
            .await
            .unwrap();
        let h1 = MavHeader {
            system_id: 1,
            component_id: 1,
            sequence: 0,
        };
        let h2 = MavHeader {
            system_id: 2,
            component_id: 1,
            sequence: 0,
        };
        v1.send(&h1, &px4_heartbeat()).await.unwrap();
        v2.send(&h2, &px4_heartbeat()).await.unwrap();

        // 每架机只看到自己的位置（用不同纬度区分）。
        v1.send(
            &h1,
            &MavMessage::GLOBAL_POSITION_INT(GLOBAL_POSITION_INT_DATA {
                lat: 100_000_000,
                lon: 0,
                alt: 0,
                relative_alt: 0,
                vx: 0,
                vy: 0,
                vz: 0,
                hdg: 0,
                time_boot_ms: 1,
            }),
        )
        .await
        .unwrap();
        v2.send(
            &h2,
            &MavMessage::GLOBAL_POSITION_INT(GLOBAL_POSITION_INT_DATA {
                lat: 200_000_000,
                lon: 0,
                alt: 0,
                relative_alt: 0,
                vx: 0,
                vy: 0,
                vz: 0,
                hdg: 0,
                time_boot_ms: 1,
            }),
        )
        .await
        .unwrap();

        let tel1 = tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                if let Ok(t) = t1.recv().await {
                    if t.lat > 0.0 {
                        break t;
                    }
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("drone-001 telemetry");
        let tel2 = tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                if let Ok(t) = t2.recv().await {
                    if t.lat > 0.0 {
                        break t;
                    }
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("drone-002 telemetry");
        assert!((tel1.lat - 10.0).abs() < 1e-6, "drone-001 got {}", tel1.lat);
        assert!((tel2.lat - 20.0).abs() < 1e-6, "drone-002 got {}", tel2.lat);

        // 指令只发往 sysid=1 的对端。
        let handle = fc1.clone();
        let command = proto::Command {
            cmd_id: "cmd-shared-1".into(),
            drone_tag: "drone-001".into(),
            r#type: "rtl".into(),
            params: Default::default(),
            deadline_ms: 0,
            operator: "tester".into(),
        };
        let execution = tokio::spawn(async move { handle.execute(command).await });

        let command_long = tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                let (_, msg) = v1.recv().await.unwrap();
                if let MavMessage::COMMAND_LONG(c) = msg {
                    break c;
                }
            }
        })
        .await
        .expect("target drone should receive COMMAND_LONG");
        assert_eq!(command_long.target_system, 1);

        let leaked = tokio::time::timeout(Duration::from_millis(300), async {
            loop {
                let (_, msg) = v2.recv().await.unwrap();
                if let MavMessage::COMMAND_LONG(_) = msg {
                    break;
                }
            }
        })
        .await;
        assert!(leaked.is_err(), "other drone must not receive the command");

        v1.send(
            &h1,
            &MavMessage::COMMAND_ACK(COMMAND_ACK_DATA {
                command: MavCmd::MAV_CMD_NAV_RETURN_TO_LAUNCH,
                result: MavResult::MAV_RESULT_ACCEPTED,
            }),
        )
        .await
        .unwrap();
        let reply = tokio::time::timeout(Duration::from_secs(3), execution)
            .await
            .expect("command should complete")
            .unwrap();
        assert_eq!(reply.status, rustcam_drone_core::command::status::ACCEPTED);

        fc1.close();
        fc2.close();
        // 两架都释放后共享端点应关闭；控制器的 Arc 全部释放后端口才可重新绑定。
        tokio::time::timeout(Duration::from_secs(3), async {
            while !endpoint.is_closed() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("shared endpoint should close after all drones leave");
        drop(fc1);
        drop(fc2);
        drop(endpoint);
        let rebind = tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                if std::net::UdpSocket::bind(("127.0.0.1", port)).is_ok() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await;
        assert!(
            rebind.is_ok(),
            "port should be released after all drones drop"
        );
    }

    /// 关闭一台机不能误伤共用同一端口的其它机体：
    /// 订阅计数只少一个、端口仍被占用、另一台仍在池里。
    #[tokio::test]
    async fn removing_one_drone_keeps_shared_port_for_others() {
        let port = free_udp_port();
        let key = format!("udpin:127.0.0.1:{port}");
        let registry = EndpointRegistry::new();
        let endpoint = registry
            .get_or_bind(key.clone(), &format!("127.0.0.1:{port}"))
            .await
            .unwrap();

        let cfg = test_config();
        let fc1 = FlightController::connect_shared(
            endpoint.clone(),
            1,
            "drone-001",
            1,
            &LinkConfig::default(),
            &ComponentTable::default(),
            &cfg,
        )
        .await
        .unwrap();
        let fc2 = FlightController::connect_shared(
            endpoint.clone(),
            2,
            "drone-002",
            1,
            &LinkConfig::default(),
            &ComponentTable::default(),
            &cfg,
        )
        .await
        .unwrap();
        assert_eq!(endpoint.subscriber_count(), 2);

        let pool = FcPool::default();
        pool.insert("drone-001", fc1);
        pool.insert("drone-002", fc2);

        // 摘掉 drone-001（模拟重配时关闭旧链）。
        let removed = pool.remove("drone-001");
        assert!(removed.is_some(), "drone-001 应被摘除");
        drop(removed);

        // 订阅计数回落到 1：drone-002 仍在同一端口上。
        let mut count = endpoint.subscriber_count();
        for _ in 0..40 {
            if count == 1 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
            count = endpoint.subscriber_count();
        }
        assert_eq!(count, 1, "只应摘掉 drone-001 的订阅");
        assert!(pool.get("drone-002").is_some(), "drone-002 不应被摘除");
        // 端口仍被 drone-002 占用，不应被释放。
        assert!(
            std::net::UdpSocket::bind(("127.0.0.1", port)).is_err(),
            "共享端口不应被释放"
        );
    }
}
