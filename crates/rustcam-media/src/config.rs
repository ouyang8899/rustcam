use anyhow::Context;
use serde::Deserialize;
use std::path::Path;

use crate::auth::config::{AuthConfig, JwtConfig};

#[derive(Debug, Clone, Deserialize, serde::Serialize)]
pub struct LogConfig {
    pub level: String,
    #[serde(default = "default_log_dir")]
    pub dir: String,
    #[serde(default)]
    pub sql: bool,
    #[serde(default)]
    pub http: bool,
    #[serde(default)]
    pub media_server: bool,
    /// Dump every SIP message with its full content.
    #[serde(default)]
    pub sip: bool,
}

fn default_log_dir() -> String {
    "./logs".to_string()
}

impl Default for LogConfig {
    fn default() -> Self {
        Self {
            level: "info".to_string(),
            dir: default_log_dir(),
            sql: false,
            http: false,
            media_server: false,
            sip: false,
        }
    }
}

#[derive(Debug, Clone, Deserialize, serde::Serialize)]
pub struct AppConfig {
    pub server: ServerConfig,
    pub database: DatabaseConfig,
    pub redis: RedisConfig,
    pub media_servers: MediaServersConfig,
    pub cluster: ClusterConfig,
    pub session: SessionConfig,
    pub onvif: OnvifConfig,
    pub rtsp_auth: RtspAuthConfig,
    pub signaling_server: SignalingServerConfig,
    pub jwt: JwtConfig,
    #[serde(default)]
    pub auth: AuthConfig,
    #[serde(default)]
    pub log: LogConfig,
    #[serde(default)]
    pub recovery: RecoveryConfig,
    #[serde(default)]
    pub rtsp_server: TcpRtpServerConfig,
    #[serde(default)]
    pub drone: DroneClientConfig,
    #[serde(default)]
    pub vision: crate::vision::config::VisionConfig,
}

/// 主服务侧只需要 drone-service 的 gRPC 地址（控制面参数在 drone-service 自己的 drone.toml）。
///
/// 连接采用惰性建连：drone-service 未启动或中途重启都不影响本服务启动，
/// 由 tonic 的 Channel 按需重连；这里只配置超时与退避边界。
#[derive(Debug, Clone, Deserialize, serde::Serialize)]
pub struct DroneClientConfig {
    #[serde(default = "default_drone_service_addr")]
    pub service_addr: String,
    /// 单次建连超时（秒）
    #[serde(default = "default_drone_connect_timeout_secs")]
    pub connect_timeout_secs: u64,
    /// 单次请求超时（秒）
    #[serde(default = "default_drone_request_timeout_secs")]
    pub request_timeout_secs: u64,
    /// 事件流重订阅的退避下限（秒）
    #[serde(default = "default_drone_reconnect_min_secs")]
    pub reconnect_min_secs: u64,
    /// 事件流重订阅的退避上限（秒）
    #[serde(default = "default_drone_reconnect_max_secs")]
    pub reconnect_max_secs: u64,
}

fn default_drone_service_addr() -> String {
    "http://127.0.0.1:50051".into()
}

fn default_drone_connect_timeout_secs() -> u64 {
    3
}

fn default_drone_request_timeout_secs() -> u64 {
    30
}

fn default_drone_reconnect_min_secs() -> u64 {
    1
}

fn default_drone_reconnect_max_secs() -> u64 {
    30
}

impl Default for DroneClientConfig {
    fn default() -> Self {
        Self {
            service_addr: default_drone_service_addr(),
            connect_timeout_secs: default_drone_connect_timeout_secs(),
            request_timeout_secs: default_drone_request_timeout_secs(),
            reconnect_min_secs: default_drone_reconnect_min_secs(),
            reconnect_max_secs: default_drone_reconnect_max_secs(),
        }
    }
}

#[derive(Debug, Clone, Deserialize, serde::Serialize)]
pub struct ServerConfig {
    pub host: String,
    pub port: u16,
    pub tls_enabled: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tls_cert: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tls_key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_username: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_password: Option<String>,
}

#[derive(Debug, Clone, Deserialize, serde::Serialize)]
pub struct DatabaseConfig {
    pub url: String,
    pub max_connections: u32,
    pub debug_sql: Option<bool>,
}

#[derive(Debug, Clone, Deserialize, serde::Serialize)]
pub struct RedisConfig {
    pub url: String,
    pub pool_size: u32,
}

#[derive(Debug, Clone, Deserialize, serde::Serialize)]
pub struct MediaServersConfig {
    pub servers: Vec<MediaServerConfig>,
}

#[derive(Debug, Clone, Deserialize, serde::Serialize)]
pub struct MediaServerConfig {
    pub name: String,
    pub url: String,
    pub api_key: String,
    pub server_type: String,
    pub weight: u32,
    pub enabled: bool,
    #[serde(default)]
    pub server_tag: String,
    #[serde(default)]
    pub protocol_ports: crate::domain::server::ServerProtocolPorts,
}

#[derive(Debug, Clone, Deserialize, serde::Serialize)]
pub struct MediaPortsConfig {
    pub rtsp_signaling: u16,
    pub rtsp_media: u16,
    pub rtmp: u16,
    pub http_flv: u16,
    pub ws_flv: u16,
}

#[derive(Debug, Clone, Deserialize, serde::Serialize)]
pub struct TcpRtpServerConfig {
    pub bind_addr: String,
    pub max_connections: usize,
    pub connection_timeout: u64,
    pub keepalive_interval_secs: u64,
}

impl Default for TcpRtpServerConfig {
    fn default() -> Self {
        Self {
            bind_addr: "0.0.0.0:554".to_string(),
            max_connections: 1000,
            connection_timeout: 60,
            keepalive_interval_secs: 30,
        }
    }
}

impl MediaPortsConfig {
    pub fn from_config(config: &MediaPortsConfig) -> Self {
        config.clone()
    }
}

impl Default for MediaPortsConfig {
    fn default() -> Self {
        Self {
            rtsp_signaling: 8554,
            rtsp_media: 8555,
            rtmp: 1935,
            http_flv: 8080,
            ws_flv: 8080,
        }
    }
}

#[derive(Debug, Clone, Deserialize, serde::Serialize)]
pub struct ClusterConfig {
    pub strategy: String,
    pub health_check_interval_secs: u64,
    pub max_session_per_server: u32,
}

#[derive(Debug, Clone, Deserialize, serde::Serialize)]
pub struct RecoveryConfig {
    pub check_interval_secs: u64,

    pub base_backoff_secs: u64,

    pub max_backoff_secs: u64,

    pub max_retries: u8,

    pub max_concurrent_recoveries: u32,
}

impl Default for RecoveryConfig {
    fn default() -> Self {
        Self {
            check_interval_secs: 30,
            base_backoff_secs: 5,
            max_backoff_secs: 300,
            max_retries: 20,
            max_concurrent_recoveries: 10,
        }
    }
}

#[derive(Debug, Clone, Deserialize, serde::Serialize)]
pub struct SessionConfig {
    pub expiration_secs: i64,
    pub max_per_user: u32,
}

impl Default for SessionConfig {
    fn default() -> Self {
        Self {
            expiration_secs: 300,
            max_per_user: 10,
        }
    }
}

#[derive(Debug, Clone, Deserialize, serde::Serialize)]
pub struct OnvifConfig {
    pub discovery_enabled: bool,
    pub scopes: Vec<String>,
}

impl Default for OnvifConfig {
    fn default() -> Self {
        Self {
            discovery_enabled: true,
            scopes: vec![
                "onvif://www.onvif.org/Profile/Streaming".to_string(),
                "onvif://www.onvif.org/Profile/PTZ".to_string(),
                "onvif://www.onvif.org/Profile/Events".to_string(),
            ],
        }
    }
}

#[derive(Debug, Clone, Deserialize, serde::Serialize)]
pub struct RtspAuthConfig {
    pub enabled: bool,
    pub realm: String,
}

impl Default for RtspAuthConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            realm: "RustCam".to_string(),
        }
    }
}

#[derive(Debug, Clone, Deserialize, serde::Serialize)]
pub struct SignalingServerConfig {
    pub server_gb_id: String,
    pub server_gb_domain: String,
    pub bind_ip: String,
    pub external_ip: Option<String>,
    pub tcp_signaling_port: u16,
    pub udp_signaling_port: u16,
    #[serde(default = "default_tcp_max_connections")]
    pub tcp_max_connections: usize,
    #[serde(default = "default_tcp_read_buffer_size")]
    pub tcp_read_buffer_size: usize,
    #[serde(default = "default_tcp_connection_timeout")]
    pub tcp_connection_timeout: u64,
    #[serde(default = "default_tcp_keepalive_interval_secs")]
    pub tcp_keepalive_interval_secs: u64,
    #[serde(default = "default_tcp_read_timeout_secs")]
    pub tcp_read_timeout_secs: u64,
    #[serde(default = "default_udp_max_packet_size")]
    pub udp_max_packet_size: usize,
    #[serde(default = "default_udp_adapter_timeout_secs")]
    pub udp_adapter_timeout_secs: u64,
    #[serde(default = "default_udp_max_adapters")]
    pub udp_max_adapters: usize,
    #[serde(default = "default_rtp_port_start")]
    pub rtp_port_start: u16,
    #[serde(default = "default_rtp_port_end")]
    pub rtp_port_end: u16,
    #[serde(default = "default_rtp_idle_timeout_secs")]
    pub rtp_idle_timeout_secs: u64,
    #[serde(default = "default_rtp_bind_addr")]
    pub rtp_bind_addr: String,
}

fn default_tcp_max_connections() -> usize {
    1000
}
fn default_tcp_read_buffer_size() -> usize {
    65536
}
fn default_tcp_connection_timeout() -> u64 {
    60
}
fn default_tcp_keepalive_interval_secs() -> u64 {
    30
}
fn default_tcp_read_timeout_secs() -> u64 {
    300
}
fn default_udp_max_packet_size() -> usize {
    65536
}
fn default_udp_adapter_timeout_secs() -> u64 {
    300
}
fn default_udp_max_adapters() -> usize {
    10000
}
fn default_rtp_port_start() -> u16 {
    15000
}
fn default_rtp_port_end() -> u16 {
    15100
}
fn default_rtp_idle_timeout_secs() -> u64 {
    30
}
fn default_rtp_bind_addr() -> String {
    "0.0.0.0".to_string()
}

impl Default for SignalingServerConfig {
    fn default() -> Self {
        Self {
            server_gb_id: "31011500001000000001".to_string(),
            server_gb_domain: "3101150000".to_string(),
            bind_ip: "0.0.0.0".to_string(),
            external_ip: None,
            tcp_signaling_port: 5060,
            udp_signaling_port: 5061,
            tcp_max_connections: default_tcp_max_connections(),
            tcp_read_buffer_size: default_tcp_read_buffer_size(),
            tcp_connection_timeout: default_tcp_connection_timeout(),
            tcp_keepalive_interval_secs: default_tcp_keepalive_interval_secs(),
            tcp_read_timeout_secs: default_tcp_read_timeout_secs(),
            udp_max_packet_size: default_udp_max_packet_size(),
            udp_adapter_timeout_secs: default_udp_adapter_timeout_secs(),
            udp_max_adapters: default_udp_max_adapters(),
            rtp_port_start: default_rtp_port_start(),
            rtp_port_end: default_rtp_port_end(),
            rtp_idle_timeout_secs: default_rtp_idle_timeout_secs(),
            rtp_bind_addr: default_rtp_bind_addr(),
        }
    }
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            host: "0.0.0.0".to_string(),
            port: 8080,
            tls_enabled: false,
            tls_cert: None,
            tls_key: None,
            default_username: Some("admin".to_string()),
            default_password: Some("admin".to_string()),
        }
    }
}

impl Default for DatabaseConfig {
    fn default() -> Self {
        Self {
            url: "postgres://postgres:123456@127.0.0.1:5435/rustcam".to_string(),
            max_connections: 10,
            debug_sql: Some(false),
        }
    }
}

impl Default for RedisConfig {
    fn default() -> Self {
        Self {
            url: "redis://localhost:6379".to_string(),
            pool_size: 10,
        }
    }
}

impl Default for MediaServersConfig {
    fn default() -> Self {
        Self {
            servers: vec![MediaServerConfig {
                name: "zlmediakit-1".to_string(),
                url: "http://localhost:8081".to_string(),
                api_key: "0123456789abcdef".to_string(),
                server_type: "zlmediakit".to_string(),
                weight: 100,
                enabled: true,
                server_tag: String::new(),
                protocol_ports: crate::domain::server::ServerProtocolPorts::default(),
            }],
        }
    }
}

impl Default for ClusterConfig {
    fn default() -> Self {
        Self {
            strategy: "round_robin".to_string(),
            health_check_interval_secs: 30,
            max_session_per_server: 1000,
        }
    }
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            server: ServerConfig::default(),
            database: DatabaseConfig::default(),
            redis: RedisConfig::default(),
            media_servers: MediaServersConfig::default(),
            cluster: ClusterConfig::default(),
            session: SessionConfig::default(),
            onvif: OnvifConfig::default(),
            rtsp_auth: RtspAuthConfig::default(),
            signaling_server: SignalingServerConfig::default(),
            jwt: JwtConfig::default(),
            auth: AuthConfig::default(),
            log: LogConfig::default(),
            recovery: RecoveryConfig::default(),
            rtsp_server: TcpRtpServerConfig::default(),
            drone: DroneClientConfig::default(),
            vision: crate::vision::config::VisionConfig::default(),
        }
    }
}

impl AppConfig {
    pub fn load() -> anyhow::Result<Self> {
        Self::load_from_file("config.toml")
    }

    pub fn load_from_file<P: AsRef<Path>>(path: P) -> anyhow::Result<Self> {
        let path = path.as_ref();
        if !path.exists() {
            let mut default_config = AppConfig::default();
            default_config.vision.apply_env();
            default_config.vision.validate()?;
            default_config.save_to_file(path)?;
            return Ok(default_config);
        }

        let settings = config::Config::builder()
            .add_source(config::File::from(path))
            .build()
            .with_context(|| format!("Failed to load config from {:?}", path))?;

        let mut config: AppConfig = settings
            .try_deserialize()
            .context("Failed to deserialize config")?;
        config.vision.apply_env();
        config.vision.validate()?;
        Ok(config)
    }

    pub fn save_to_file<P: AsRef<Path>>(&self, path: P) -> anyhow::Result<()> {
        let path = path.as_ref();
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let toml = toml::to_string_pretty(self)?;
        std::fs::write(path, toml)?;
        Ok(())
    }
}
